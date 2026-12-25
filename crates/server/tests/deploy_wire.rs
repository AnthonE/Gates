//! The deployables-on-the-wire gate (M1): `ShardCore` ↔ `ClientCore`
//! through real encoded bytes — the deploy-def table drips to a joiner, a
//! deploy action consumes its item and broadcasts the record, the hearth
//! claim refuses a stranger's placement with its reason, feed moves
//! materials and acks the stock, a late joiner receives the placed set by
//! the sync walk, a decay removal broadcasts, a removal *storm* leaves the
//! piece walk and the deployable walk of every client standing, a decay
//! *cliff* cannot run a fresh walk's cursor off the end of the store, and
//! the deployable walk is aimed with the owner exempt. Deterministic, no
//! sockets; asserts are structural and exact (the build_wire shape).

use client_core::core::{
    ClientCore, APPLIED_DEPLOYS, APPLIED_DEPLOY_DEFS, APPLIED_DEPLOY_REFUSED, APPLIED_DEPLOY_RESET,
    APPLIED_PIECE_REMOVED, APPLIED_PIECE_RESET, APPLIED_STOCK,
};
use protocol::{ActionMsg, ItemCatalog, PIECE_SYNC_BATCH};
use server::core::{Lane, ShardCore};
use server::stats::ShardStats;
use sim_core::build::{BuildContent, LOC_EDGE_XLO, LOC_PLANE};
use sim_core::deploy::{DeployContent, CREW_VITAL_TICKS, REFUSE_D_CLAIM, UPKEEP_PERIOD_TICKS};
use sim_core::gather::{GatherContent, ItemStack};

/// The solved authored sites for `seed` — what `terrain::ground` needs in order
/// to know where the carve is.
///
/// Memoized per seed, and that is not premature: `terrain::haven` is a few
/// thousand `height` taps (a shoreline march, a bisect and a rosette per
/// candidate bearing), these suites call it from inside assertion loops, and
/// the first draft of this helper resolved it per call and took the workspace
/// test run past five minutes. It is a pure function of the seed, so caching
/// cannot change a result.
fn hv(seed: u64) -> &'static sim_core::terrain::Haven {
    use std::cell::RefCell;
    // A thread-local rather than a `Mutex`: `std::sync::Mutex` is on
    // `sim-core/clippy.toml`'s disallowed list (wall 3), and that list is
    // crate-scoped, so it binds this suite too. Per-thread is the right shape
    // anyway — the cache exists to stop a per-assertion recompute, not to be
    // shared.
    thread_local! {
        static CACHE: RefCell<Vec<(u64, &'static sim_core::terrain::Haven)>> =
            const { RefCell::new(Vec::new()) };
    }
    let hit = CACHE.with(|c| c.borrow().iter().find(|(s, _)| *s == seed).map(|&(_, h)| h));
    if let Some(h) = hit {
        return h;
    }
    let h: &'static sim_core::terrain::Haven = Box::leak(Box::new(sim_core::terrain::haven(seed)));
    CACHE.with(|c| c.borrow_mut().push((seed, h)));
    h
}

const SEED: u64 = 20_260_731;
/// The canonical dev spawn point, guarded walkable in sim-core
/// `world::tests` — walkable terrain also takes ground-class deploys.
const SPAWN: (f32, f32) = (2048.0, 2048.0);
const CX: u16 = 682;
const CZ: u16 = 682;

/// The nearest origin to `(cx0, cz0)` whose whole `w x h` block of build
/// cells takes a foundation AND lies inside one plate window. Panics rather
/// than returning a partial answer: a fixture that silently laid fewer pieces
/// than it asked for is the defect this exists to prevent.
///
/// **Two rules, because `place` has two.** `foundation_terrain_ok` is the
/// per-cell one; the other is the plate latch (`build::plate_for`), which
/// refuses a foundation whose neighbours' plates sit more than
/// `PLATE_RISE_MAX_BANDS` over its own terrain band. A slab 24 cells long
/// crosses 72 m of ground, so screening cell by cell is not enough — the
/// three refusals world structure v1 produced here were all
/// `REFUSE_B_PLATE_HIGH` on the slab's far column, not terrain failures.
/// Holding the whole block's band SPREAD inside the window is the condition
/// that makes "lay 192 in a row" a fact about the fixture rather than a hope
/// about the landscape.
fn buildable_block(seed: u64, cx0: u16, cz0: u16, w: u16, h: u16) -> (u16, u16) {
    let hv = hv(seed);
    let ok = |cx: u16, cz: u16| {
        let (ax, az) = sim_core::build::anchor(cx, cz, LOC_PLANE);
        sim_core::build::foundation_terrain_ok(seed, hv, ax, az)
    };
    let flat = |bx: u16, bz: u16| {
        let mut lo = i32::MAX;
        let mut hi = i32::MIN;
        for i in 0..w {
            for j in 0..h {
                let b = sim_core::build::terrain_band(seed, hv, bx + i, bz + j);
                lo = lo.min(b);
                hi = hi.max(b);
            }
        }
        hi - lo <= sim_core::build::PLATE_RISE_MAX_BANDS.min(sim_core::build::PLATE_SINK_MAX_BANDS)
    };
    for r in 0..96i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dz.abs() != r {
                    continue; // ring, not disc
                }
                let bx = (i32::from(cx0) + dx).clamp(0, 1900) as u16;
                let bz = (i32::from(cz0) + dz).clamp(0, 1900) as u16;
                if (0..w).all(|i| (0..h).all(|j| ok(bx + i, bz + j))) && flat(bx, bz) {
                    return (bx, bz);
                }
            }
        }
    }
    panic!("no {w}x{h} buildable block within 96 cells of ({cx0},{cz0})");
}

fn id_of(slot: usize) -> u32 {
    protocol::player_id(1, slot)
}

/// One lockstep pump (the build_wire shape). Returns per-slot APPLIED flags.
fn pump(core: &mut ShardCore, stats: &ShardStats, clients: &mut [(usize, ClientCore)]) -> [u32; 4] {
    pump_seen(core, stats, clients, &mut Vec::new())
}

/// The same pump, keeping every event message the server sent this tick,
/// decoded from the bytes it actually put on the lane. A client mirror
/// can agree with the world for reasons the *encoder* never earned (the
/// sync walk re-sends what a broadcast got wrong), so anything the wire
/// alone is responsible for gets asserted here, on `seen`.
fn pump_seen(
    core: &mut ShardCore,
    stats: &ShardStats,
    clients: &mut [(usize, ClientCore)],
    seen: &mut Vec<(usize, protocol::EventMsg)>,
) -> [u32; 4] {
    let mut buf = [0u8; 1100];
    for (slot, c) in clients.iter_mut() {
        c.advance(1000.0 / 30.0);
        let n = c.poll_input(&mut buf);
        if n > 0 {
            let dg = protocol::decode_input(&buf[..n]).expect("client encodes valid input");
            core.push_input(*slot, &dg);
        }
    }
    let mut snaps: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut events: Vec<(usize, Vec<u8>)> = Vec::new();
    core.tick_bare(stats, |lane, slot, bytes| {
        match lane {
            Lane::Snapshot => snaps.push((slot, bytes.to_vec())),
            Lane::Event => events.push((slot, bytes.to_vec())),
        }
        true
    });
    let mut flags = [0u32; 4];
    for (slot, bytes) in events {
        seen.push((
            slot,
            protocol::decode_event(&bytes).expect("server events decode"),
        ));
        if let Some(c) = clients.iter_mut().find(|(s, _)| *s == slot).map(|(_, c)| c) {
            flags[slot] |= c.on_stream(&bytes).expect("server events decode");
        }
    }
    for (slot, bytes) in snaps {
        if let Some(c) = clients.iter_mut().find(|(s, _)| *s == slot).map(|(_, c)| c) {
            c.on_datagram(&bytes);
        }
    }
    flags
}

fn world_slot(core: &ShardCore, id: u32) -> usize {
    core.world
        .players
        .iter()
        .position(|p| p.active && p.id == id)
        .expect("player in world")
}

fn act(core: &mut ShardCore, slot: usize, a: ActionMsg) {
    assert!(core.wants_action(slot), "hand should be open");
    // These lockstep tests act once a tick, faster than a person: the
    // pace is its own gate (`server/src/pace.rs`), so it is reset here and
    // every action lands on the tick that follows it.
    core.clients[slot].pace = server::pace::Pace::default();
    core.push_action(slot, a);
}

#[test]
fn deployables_ride_the_wire() {
    let fixture = DeployContent::probe_fixture();
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = fixture;
    // A fire's reach rides the drip (wire v102). Only the reach: exposure
    // stays disarmed, so nobody in this test gets cold.
    core.world.survival.exposure.heat_radius_cm = 450;
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
    ];

    // Join drip: the deploy-def table reaches both clients row-exact.
    let mut defs_flags = 0u32;
    for _ in 0..4 {
        defs_flags |= pump(&mut core, &stats, &mut clients)[0];
    }
    assert_ne!(
        defs_flags & APPLIED_DEPLOY_DEFS,
        0,
        "deploy defs never dripped"
    );
    for (_, c) in &clients {
        assert_eq!(c.deploy_defs.def_count, fixture.def_count);
        assert_eq!(c.deploy_defs_have, fixture.def_count);
        for i in 0..fixture.def_count as usize {
            assert_eq!(c.deploy_defs.defs[i], fixture.defs[i], "row {i} drifted");
        }
        assert_eq!(c.heat_radius_cm, 450, "the fire's reach rides the drip");
    }

    // Grant the owner a kit server-side (gather_wire covers earning).
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[1] = ItemStack {
        item: 1,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[2] = ItemStack {
        item: 2,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };

    // Foundation + hearth at the spawn cell: both broadcast; the hearth
    // consumes its item.
    act(
        &mut core,
        0,
        ActionMsg::Place {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
    );
    pump(&mut core, &stats, &mut clients);
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(flags[0] & APPLIED_DEPLOYS, 0, "owner never saw the hearth");
    assert_ne!(flags[1] & APPLIED_DEPLOYS, 0, "broadcast missed bystander");
    for (_, c) in &clients {
        assert_eq!(c.deploys.len(), 1);
        let rec = c.deploys.entries()[0];
        assert_eq!(
            (rec.cx, rec.cz, rec.level, rec.loc, rec.row),
            (CX, CZ, 0, LOC_PLANE, 0)
        );
    }
    assert_eq!(
        sim_core::craft::inv_count(&core.world.players[w0].inv, 2),
        4,
        "hearth item unconsumed"
    );

    // The bystander (same spawn cell, inside the radius, not the owner)
    // is refused by the claim, with the reason delivered to them only.
    let w1 = world_slot(&core, id_of(1));
    core.world.players[w1].inv[0] = ItemStack {
        item: 0,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        1,
        ActionMsg::Place {
            row: 0,
            cx: CX + 1,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(
        flags[1] & client_core::core::APPLIED_BUILD_REFUSED,
        0,
        "claim refusal never arrived"
    );
    assert_eq!(
        clients[1].1.pop_build_refusal(),
        Some(sim_core::build::REFUSE_B_CLAIM as u8)
    );
    // And the deploy lane refuses the stranger too, with its own reason.
    act(
        &mut core,
        1,
        ActionMsg::Deploy {
            row: 3,
            cx: CX + 1,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(flags[1] & APPLIED_DEPLOY_REFUSED, 0);
    assert_eq!(
        clients[1].1.pop_deploy_refusal(),
        Some(REFUSE_D_CLAIM as u8)
    );
    assert_eq!(clients[0].1.pop_deploy_refusal(), None, "refusal leaked");

    // Feed: materials leave the feeder's inventory, the stock ack carries
    // the hearth's rows (mats are the build fixture's items 0 and 1).
    act(
        &mut core,
        0,
        ActionMsg::Feed {
            cx: CX,
            cz: CZ,
            level: 0,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(flags[0] & APPLIED_STOCK, 0, "stock ack never arrived");
    let c0 = &clients[0].1;
    assert_eq!(c0.stock_addr, (CX, CZ, 0));
    assert_eq!(c0.stock_count, 2);
    // 50 − 5 foundation cost = 45 of item 0 fed; all 50 of item 1. The
    // third column is the bill (upkeep v2): the one foundation is twig,
    // which pays rent like any grade, in its one cost item.
    assert_eq!(c0.stock[0], (0, 45, 1));
    assert_eq!(c0.stock[1], (1, 50, 0));
    assert_eq!(
        sim_core::craft::inv_count(&core.world.players[w0].inv, 0),
        0,
        "feed left materials behind"
    );

    // A late joiner receives the placed set by the sync walk.
    assert!(core.connect(2, id_of(2)));
    clients.push((2usize, ClientCore::new(SEED, id_of(2), 0)));
    let mut late_flags = 0u32;
    for _ in 0..4 {
        late_flags |= pump(&mut core, &stats, &mut clients)[2];
    }
    assert_ne!(late_flags & APPLIED_DEPLOY_RESET, 0, "no reset batch");
    assert_eq!(
        clients[2].1.deploys.len(),
        1,
        "late joiner missed the deploy set"
    );

    // Commit the spawn foundation: a twig piece is never upkept, so the
    // "hearth-paid piece survives" half of the decay check below needs a
    // graded one to be about anything (twig v0, `build::upgrade`).
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 10,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Upgrade {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            material: sim_core::build::MAT_STONE,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert_eq!(
        core.world.pieces.entries()[0].row,
        5,
        "the spawn foundation never climbed to its stone rung"
    );

    // Graded now, the foundation pays rent, and the feed ack carries the
    // bill (upkeep v2's readout, wire v74) — the sim's own reading of the
    // world, read off the claim cache the tick refreshed, not a client's
    // guess at it.
    act(
        &mut core,
        0,
        ActionMsg::Feed {
            cx: CX,
            cz: CZ,
            level: 0,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(
        flags[0] & APPLIED_STOCK,
        0,
        "the second stock ack never arrived"
    );
    let want = sim_core::upkeep::bill(
        &core.world.deploy,
        &core.world.build,
        &core.world.pieces,
        &core.world.deploys,
        0,
    );
    let c0 = &clients[0].1;
    assert!(c0.stock[0].2 > 0, "a graded piece on the claim is billed");
    assert_eq!(
        (c0.stock[0].2, c0.stock[1].2),
        (want[0], want[1]),
        "the wire's bill is the sim's"
    );

    // Decay: unpaid pieces vanish and the removal broadcast reaches every
    // client. Leap the sim clock far enough that the far foundation
    // (placed outside any hearth radius) decays to zero. First place one
    // far away, walk the owner there via a direct teleport (the pump's
    // inputs would take minutes of ticks).
    let far_cx = CX + 20;
    let far_x = (far_cx as f32 + 0.5) * sim_core::build::BUILD_CELL_M;
    core.world.players[w0].body = sim_core::movement::Body::at(SEED, hv(SEED), far_x, SPAWN.1);
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 10,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Place {
            row: 0,
            cx: far_cx,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert_eq!(core.world.pieces.len(), 2);
    // One upkeep period per pump: the far foundation (100 hp, 5%/period)
    // is gone by period 20; the loop bound leaves headroom.
    let mut decayed = false;
    for _ in 1..=25u64 {
        core.world.tick += UPKEEP_PERIOD_TICKS;
        let flags = pump(&mut core, &stats, &mut clients);
        for f in flags {
            if f & APPLIED_PIECE_REMOVED != 0 {
                decayed = true;
            }
        }
        if decayed {
            break;
        }
    }
    assert!(decayed, "the far foundation never decayed on the wire");
    // The spawn foundation is hearth-paid and survives; every client's
    // mirror agrees with the world. **It only survives because it was
    // upgraded above twig** (twig v0): the sweep never charges a scaffold
    // upkeep and therefore never protects one, so had it been left as
    // placed it would have rotted under a full hearth exactly like the far
    // one — which is the rule, not a defect, and this is the gate that
    // says so from the wire's side.
    assert_eq!(core.world.pieces.len(), 1);
    for (_, c) in &clients {
        assert_eq!(c.pieces.len(), core.world.pieces.len(), "mirror drifted");
    }

    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// The crew HUD vital (NOW §0up 3): a crew member standing in the claim is
/// re-told the hearth's stock once every `CREW_VITAL_TICKS` without a press,
/// a stranger on the same floor never is, and walking out of the claim stops
/// it. A push re-sends rows the client already holds, so `stock_grew` stays
/// down for it and comes up for a feed — what keeps the feed's toast off the
/// push.
#[test]
fn the_crew_in_their_claim_hear_the_stock_unasked() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
    ];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[2] = ItemStack {
        item: 2,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Place {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
    );
    pump(&mut core, &stats, &mut clients);
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert_eq!(core.world.deploys.hearths().len(), 1, "no hearth stood");

    let stocks = |seen: &[(usize, protocol::EventMsg)], slot: usize| -> Vec<(u16, u16, u8)> {
        seen.iter()
            .filter_map(|(s, m)| match *m {
                protocol::EventMsg::Stock { cx, cz, level, .. } if *s == slot => {
                    Some((cx, cz, level))
                }
                _ => None,
            })
            .collect()
    };

    // A period with no press: one push to the crew, none to the stranger
    // standing beside them.
    let mut seen = Vec::new();
    for _ in 0..CREW_VITAL_TICKS {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    assert_eq!(stocks(&seen, 0), vec![(CX, CZ, 0)], "one push a period");
    // The stranger's feet really are in the claim (a crew member standing
    // there would be pushed), so the silence below is the crew check and
    // not the stranger standing off the base.
    let b1 = core.world.players[world_slot(&core, id_of(1))].body;
    let (x1, z1) = (
        b1.qx as f32 * sim_core::movement::POS_XZ_Q,
        b1.qz as f32 * sim_core::movement::POS_XZ_Q,
    );
    assert_eq!(
        core.world.deploys.crew_hearth_at(x1, z1, id_of(0), None),
        Some(0),
        "slot 1 stands outside the claim, so its silence proves nothing"
    );
    assert!(
        stocks(&seen, 1).is_empty(),
        "a stranger read the decay clock"
    );
    let c0 = &clients[0].1;
    assert_eq!(c0.stock_addr, (CX, CZ, 0));
    assert!(c0.stock_count > 0);
    assert!(
        (c0.stock_age() as u64) < CREW_VITAL_TICKS,
        "the push did not stamp its arrival"
    );

    // The next push names the same hearth with the same rows: no growth.
    seen.clear();
    for _ in 0..CREW_VITAL_TICKS {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    assert_eq!(stocks(&seen, 0).len(), 1);
    assert!(!clients[0].1.stock_grew, "a push read as a feed");

    // A feed grows the stock and its ack says so. Kept off slot 0's push
    // tick (phase 0), whose push would land behind the ack and re-latch it.
    while !(3..=CREW_VITAL_TICKS - 3).contains(&(core.world.tick % CREW_VITAL_TICKS)) {
        pump(&mut core, &stats, &mut clients);
    }
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 20,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Feed {
            cx: CX,
            cz: CZ,
            level: 0,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(flags[0] & APPLIED_STOCK, 0, "the feed was not acked");
    assert!(clients[0].1.stock_grew, "a feed's ack did not read as one");

    // Out of the claim (60 m off a one-foundation base), the pushes stop.
    let far_x = ((CX + 20) as f32 + 0.5) * sim_core::build::BUILD_CELL_M;
    core.world.players[w0].body = sim_core::movement::Body::at(SEED, hv(SEED), far_x, SPAWN.1);
    seen.clear();
    for _ in 0..CREW_VITAL_TICKS {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    assert!(stocks(&seen, 0).is_empty(), "pushed outside the claim");
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);

    // Whose ground (wire v159): each crossing says so once, and standing
    // still says nothing. The owner has just walked off; the stranger has
    // stood in the claim throughout.
    let claims = |seen: &[(usize, protocol::EventMsg)], slot: usize| -> Vec<(bool, bool)> {
        seen.iter()
            .filter_map(|(s, m)| match *m {
                protocol::EventMsg::Claim { yours, blocked } if *s == slot => {
                    Some((yours, blocked))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        claims(&seen, 0),
        [(false, false)],
        "the owner's one crossing"
    );
    assert!(claims(&seen, 1).is_empty(), "re-told while standing still");
    assert_eq!(clients[1].1.claim, (false, true), "a stranger is blocked");
    let w1 = world_slot(&core, id_of(1));
    for (x, want) in [(far_x, (false, false)), (SPAWN.0, (false, true))] {
        core.world.players[w1].body = sim_core::movement::Body::at(SEED, hv(SEED), x, SPAWN.1);
        seen.clear();
        for _ in 0..30 {
            pump_seen(&mut core, &stats, &mut clients, &mut seen);
        }
        assert_eq!(claims(&seen, 1), [want], "one message a crossing");
        assert_eq!(clients[1].1.claim, want);
    }
    core.world.players[w0].body = sim_core::movement::Body::at(SEED, hv(SEED), SPAWN.0, SPAWN.1);
    for _ in 0..6 {
        pump(&mut core, &stats, &mut clients);
    }
    assert_eq!(clients[0].1.claim, (true, false), "the crew's own ground");

    // The stranger joins the crew by the hearth's code, then comes back from
    // a disconnect 400 m off. They did not place it, so no walk sends them
    // its record: they are told the hearth once, by address, for the map.
    core.world.players[w0].inv[5] = ItemStack {
        item: 7,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let loc = core.world.deploys.hearths()[0].loc;
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 5,
            cx: CX,
            cz: CZ,
            level: 0,
            loc,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    pump(&mut core, &stats, &mut clients);
    let access = |op, code| ActionMsg::Access {
        cx: CX,
        cz: CZ,
        level: 0,
        loc,
        op,
        code,
    };
    for (slot, a) in [
        (0, access(sim_core::deploy::ACCESS_OP_SET_CODE, 1234)),
        (1, access(sim_core::deploy::ACCESS_OP_ENTER, 1234)),
        (1, access(sim_core::deploy::ACCESS_OP_CREW_JOIN, 0)),
    ] {
        act(&mut core, slot, a);
        pump(&mut core, &stats, &mut clients);
    }
    assert!(core.world.deploys.hearths()[0].crew.contains(id_of(1)));
    core.disconnect(1);
    pump(&mut core, &stats, &mut clients);
    assert!(core.connect(1, id_of(1)));
    clients[1].1 = ClientCore::new(SEED, id_of(1), 0);
    pump(&mut core, &stats, &mut clients);
    let w1 = world_slot(&core, id_of(1));
    core.world.players[w1].body =
        sim_core::movement::Body::at(SEED, hv(SEED), SPAWN.0 + 400.0, SPAWN.1);
    // The join walk ran at the spawn, beside the hearth: resync out here.
    pump(&mut core, &stats, &mut clients);
    core.clients[1].ev_resync();
    seen.clear();
    for _ in 0..2 * CREW_VITAL_TICKS {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    assert_eq!(stocks(&seen, 1), [(CX, CZ, 0)], "its crew's hearth, once");
    assert_eq!(clients[1].1.stock_addr, (CX, CZ, 0));
    assert!(clients[1].1.stock_count > 0);
    assert_eq!(clients[1].1.deploys.len(), 0, "no record out here");

    // Another hand clears the crew: whoever it dropped is told the hearth is
    // not theirs, once, wherever they stand.
    act(
        &mut core,
        0,
        access(sim_core::deploy::ACCESS_OP_CREW_CLEAR, 0),
    );
    seen.clear();
    for _ in 0..30 {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    assert_eq!(stocks(&seen, 1).len(), 1, "taken back once");
    assert_eq!(clients[1].1.stock_count, 0, "still marks a lost hearth");
    assert!(clients[0].1.stock_count > 0, "the clearer keeps theirs");

    // And when it comes down, so is the last of the crew.
    let di = (0..core.world.deploys.len())
        .find(|&i| core.world.deploys.entries()[i].row == 0)
        .unwrap();
    assert!(sim_core::deploy::damage_deploy(
        &core.world.deploy,
        &mut core.world.pieces,
        &mut core.world.deploys,
        di,
        u16::MAX,
        &mut core.world.events,
    ));
    for _ in 0..30 {
        pump(&mut core, &stats, &mut clients);
    }
    assert_eq!(clients[0].1.stock_count, 0, "still marks a fallen hearth");
}

/// The door lane end to end (lock v1): a door places **bare** and closed
/// and anyone in reach may work it, a code lock bolted on and armed makes
/// it answer only to who it remembers, a refused press **knocks** to the
/// whole shard while the refusal itself stays with its sender, the right
/// code grants — to that sender alone — every nearby client's mirror and
/// its predictor collision index follow, a client 400 m off is never told
/// the door exists, a late joiner learns all three bits from the sync walk
/// (not from having been there), and a use aimed at something that isn't
/// a door bounces with its reason.
#[test]
fn doors_toggle_across_the_wire() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    // A third client, a long way off. It is here for the aim: the door's
    // placement must not reach it (class-S interest, `NOW.md` §0n1 item
    // 2), so it holds no record of the door, and nor must the knock or the
    // door's state events (`EV_DOOR` takes the placement's aim; `core.rs`
    // says why that is safe). Slot 3, not 2: this test adds a late joiner at
    // slot 2 further down.
    assert!(core.connect(3, id_of(3)));
    const FAR: usize = 3;
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
        (3usize, ClientCore::new(SEED, id_of(3), 0)),
    ];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    // 400 m out — comfortably past `PIECE_INTEREST_CM` (208 m), and past
    // it by more than a body can walk back inside one tick.
    {
        let w3 = world_slot(&core, id_of(3));
        core.world.players[w3].body.qx = ((SPAWN.0 + 400.0) / 0.03) as i32;
    }
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }

    // The kit: wood for the foundation and the doorway, one door, and a
    // code lock to bolt onto it.
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[1] = ItemStack {
        item: 4,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[2] = ItemStack {
        item: 7,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };

    for a in [
        ActionMsg::Place {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
        ActionMsg::Place {
            row: 3,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            freehand: false,
            plate: 0,
        },
    ] {
        act(&mut core, 0, a);
        pump(&mut core, &stats, &mut clients);
    }
    assert_eq!(core.world.pieces.len(), 2, "foundation + doorway");
    for (_, c) in &clients {
        assert_eq!(
            c.pieces.cols().get(CX, CZ).shut_xlo & 1,
            0,
            "an empty doorway must not be sealed"
        );
    }

    // The door lands closed, on both mirrors and in both predictors.
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 2,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    let mut seen = Vec::new();
    let flags = pump_seen(&mut core, &stats, &mut clients, &mut seen);
    // The *broadcast* itself must carry the lock. Since the deploy walk
    // went tail-down (`NOW.md` §0n1 item 2) no walk rides behind a
    // placement to repair a wrong record, so the broadcast is the only
    // path this record has to a client that already walked.
    let placed: Vec<_> = seen
        .iter()
        .filter_map(|(slot, m)| match m {
            protocol::EventMsg::DeployPlaced { rec } if rec.loc == LOC_EDGE_XLO => {
                Some((slot, rec))
            }
            _ => None,
        })
        .collect();
    // Two, not three: the client 400 m away is outside the door's class-S
    // interest, and the deployable placement is aimed like a piece's now.
    assert_eq!(
        placed.len(),
        2,
        "the placement must reach the two clients at the door and not the far one"
    );
    assert!(
        placed.iter().all(|(slot, _)| **slot != FAR),
        "the placement reached the client 400 m away"
    );
    for (slot, rec) in placed {
        assert!(
            !rec.locked && !rec.has_lock,
            "the placed-door broadcast to {slot} says it is secured, and a \
             door places BARE (lock v1) — the security is what costs"
        );
        assert!(!rec.open, "and it must announce the leaf shut");
    }
    assert_ne!(flags[0] & APPLIED_DEPLOYS, 0, "owner never saw the door");
    assert_ne!(flags[1] & APPLIED_DEPLOYS, 0, "broadcast missed bystander");
    for (_, c) in clients.iter().filter(|(s, _)| *s != FAR) {
        let rec = c
            .deploys
            .entries()
            .iter()
            .find(|r| r.loc == LOC_EDGE_XLO)
            .expect("door in the mirror");
        assert!(!rec.open, "doors place closed");
        assert!(!rec.has_lock, "and bare (lock v1), and say so");
        assert_eq!(
            c.pieces.cols().get(CX, CZ).shut_xlo & 1,
            1,
            "a closed door must seal the doorway the predictor walks"
        );
    }

    // Bare, the bystander's hand works it — that is the whole reason a
    // lock costs anything (`reference/DOORS.md` §5).
    act(
        &mut core,
        1,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_eq!(flags[1] & APPLIED_DEPLOY_REFUSED, 0, "a bare door refused");
    assert!(
        core.world
            .deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("door in the world")
            .open,
        "a door nobody has secured is anyone's"
    );
    // Shut it again so the arc below starts where it did before.
    act(
        &mut core,
        1,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
        },
    );
    pump(&mut core, &stats, &mut clients);

    // The owner bolts a code lock on. No deploy record is minted — a lock
    // is a record *about* one — so what crosses is the door's own
    // announcement, carrying the new bit.
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 5,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    let deploys_before = core.world.deploys.len();
    seen.clear();
    pump_seen(&mut core, &stats, &mut clients, &mut seen);
    assert_eq!(
        core.world.deploys.len(),
        deploys_before,
        "a lock must not mint a deployable record"
    );
    assert_eq!(core.world.deploys.locks().len(), 1, "it minted a lock");
    assert_eq!(
        seen.iter()
            .filter(|(_, m)| matches!(
                m,
                protocol::EventMsg::Door {
                    has_lock: true,
                    locked: false,
                    ..
                }
            ))
            .count(),
        2,
        "bolting a lock on must announce has_lock to the two clients at the \
         door and not the one 400 m away, which holds no record of it: \
         `EV_DOOR` is aimed like the placement, and a client that walks back \
         re-arms its walk and reads the door's bits off the record before it \
         is near. And it must not announce it as locked — an unarmed lock is \
         not a locked door"
    );
    assert!(
        seen.iter()
            .all(|(slot, m)| *slot != FAR || !matches!(m, protocol::EventMsg::Door { .. })),
        "a door's state reached the client 400 m away"
    );

    // ...and arms it with a code. Now it is shut to everyone else.
    act(
        &mut core,
        0,
        ActionMsg::Access {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            op: sim_core::deploy::ACCESS_OP_SET_CODE,
            code: 1234,
        },
    );
    pump(&mut core, &stats, &mut clients);
    for (_, c) in clients.iter().filter(|(s, _)| *s != FAR) {
        let rec = c
            .deploys
            .entries()
            .iter()
            .find(|r| r.loc == LOC_EDGE_XLO)
            .expect("door in the mirror");
        assert!(rec.locked && rec.has_lock, "the arming never crossed");
    }

    // The bystander's hand bounces off it — and KNOCKS. The refusal is
    // the sender's alone; the knock is everyone's, which is the point of
    // having one at all.
    act(
        &mut core,
        1,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
        },
    );
    seen.clear();
    let flags = pump_seen(&mut core, &stats, &mut clients, &mut seen);
    assert_ne!(flags[1] & APPLIED_DEPLOY_REFUSED, 0);
    assert_eq!(
        clients[1].1.pop_deploy_refusal(),
        Some(sim_core::deploy::REFUSE_D_OWNER as u8)
    );
    assert_eq!(clients[0].1.pop_deploy_refusal(), None, "refusal leaked");
    assert_eq!(
        seen.iter()
            .filter(|(_, m)| matches!(m, protocol::EventMsg::Knock { .. }))
            .count(),
        2,
        "a knock must reach the NEIGHBOURHOOD, not only the hand that \
         knocked and not the whole island — it is the one channel a \
         locked-out player has to the person inside, and the two clients \
         at the door are exactly who that is. The third is 400 m away; \
         before this was filtered it got one too, and so would all 99 \
         strangers on a full shard"
    );
    assert!(
        clients[0].1.pop_knock().is_some(),
        "the OWNER is who a knock is for"
    );
    assert!(
        clients[2].1.pop_knock().is_none(),
        "a client 400 m from the door heard somebody knock on it"
    );
    // And the far client holds no record of the door at all: neither the
    // aimed placement, the aimed walk nor the aimed door events told it.
    assert!(
        !clients[2]
            .1
            .deploys
            .entries()
            .iter()
            .any(|r| r.loc == LOC_EDGE_XLO),
        "a client 400 m from the door holds its record — the deploy walk or \
         its placement broadcast is not aimed"
    );
    assert!(
        !core
            .world
            .deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("door in the world")
            .open,
        "a refused use must not swing the door"
    );

    // The bystander enters the code. The grant is an own-fact: it reaches
    // them and nobody else, because a broadcast here would publish the
    // base's access list to the shard.
    act(
        &mut core,
        1,
        ActionMsg::Access {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            op: sim_core::deploy::ACCESS_OP_ENTER,
            code: 1234,
        },
    );
    seen.clear();
    pump_seen(&mut core, &stats, &mut clients, &mut seen);
    let auths: Vec<_> = seen
        .iter()
        .filter(|(_, m)| matches!(m, protocol::EventMsg::Auth { .. }))
        .collect();
    assert_eq!(auths.len(), 1, "a grant is unicast, not broadcast");
    assert_eq!(auths[0].0, 1usize, "and it went to the wrong client");
    assert_eq!(
        clients[1].1.pop_auth().map(|a| a.4),
        Some(sim_core::lock::GRANT_FULL),
        "the main code grants full rights"
    );
    assert!(
        !core
            .world
            .deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("door in the world")
            .open,
        "entering a code is not opening a door — it is being remembered"
    );

    // The use action opens it — for everyone, including the bystander.
    act(
        &mut core,
        0,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
        },
    );
    seen.clear();
    let flags = pump_seen(&mut core, &stats, &mut clients, &mut seen);
    assert_ne!(flags[0] & APPLIED_DEPLOYS, 0, "toggler never heard back");
    assert_ne!(flags[1] & APPLIED_DEPLOYS, 0, "door state is a broadcast");
    // Absolute, and the whole door: the announcement carries the leaf it
    // just swung AND the lock it did not touch.
    assert_eq!(
        seen.iter()
            .filter(|(_, m)| matches!(
                m,
                protocol::EventMsg::Door {
                    open: true,
                    locked: true,
                    ..
                }
            ))
            .count(),
        2,
        "the door announcement must reach both clients at the door open and \
         still locked, and not the far one (see above)"
    );
    assert!(
        core.world
            .deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("door in the world")
            .open
    );
    for (_, c) in clients.iter().filter(|(s, _)| *s != FAR) {
        let rec = c
            .deploys
            .entries()
            .iter()
            .find(|r| r.loc == LOC_EDGE_XLO)
            .expect("door in the mirror");
        assert!(rec.open, "the open state never crossed");
        assert_eq!(
            c.pieces.cols().get(CX, CZ).shut_xlo & 1,
            0,
            "an open door must stop sealing the predictor's doorway"
        );
    }

    // A late joiner reads the open door off the sync walk.
    assert!(core.connect(2, id_of(2)));
    clients.push((2usize, ClientCore::new(SEED, id_of(2), 0)));
    seen.clear();
    for _ in 0..5 {
        pump_seen(&mut core, &stats, &mut clients, &mut seen);
    }
    // The walk's own bytes, not just what the mirror settled on.
    assert!(
        seen.iter().any(|(slot, m)| matches!(
            m,
            protocol::EventMsg::DeploySync { recs, count, .. }
                if *slot == 2
                    && recs[..*count as usize]
                        .iter()
                        .any(|r| r.loc == LOC_EDGE_XLO && r.open && r.locked && r.has_lock)
        )),
        "the sync walk must carry all three of the door's bits"
    );
    // By slot: index 2 of the vec is the far client at slot 3.
    let late = &clients.iter().find(|(s, _)| *s == 2).expect("slot 2").1;
    let rec = late
        .deploys
        .entries()
        .iter()
        .find(|r| r.loc == LOC_EDGE_XLO)
        .expect("late joiner missed the door");
    assert!(rec.open, "the walk carried the door shut");
    assert!(rec.locked, "the walk lost the door's lock bit");
    assert_eq!(
        late.pieces.cols().get(CX, CZ).shut_xlo & 1,
        0,
        "late joiner's predictor sealed a door that stands open"
    );

    // The owner unlocks it: everyone hears, and the leaf does not move.
    act(
        &mut core,
        0,
        ActionMsg::Access {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
            op: sim_core::deploy::ACCESS_OP_UNLOCK,
            code: 0,
        },
    );
    seen.clear();
    let flags = pump_seen(&mut core, &stats, &mut clients, &mut seen);
    // By SLOT, not by position: the vec is no longer in slot order once a
    // late joiner takes slot 2 behind a client seated at 3. The far client
    // holds no record to change.
    for (slot, _) in clients.iter().filter(|(s, _)| *s != FAR) {
        assert_ne!(
            flags[*slot] & APPLIED_DEPLOYS,
            0,
            "client {slot} missed the lock change"
        );
    }
    assert_eq!(
        seen.iter()
            .filter(|(_, m)| matches!(
                m,
                protocol::EventMsg::Door {
                    open: true,
                    locked: false,
                    ..
                }
            ))
            .count(),
        3,
        "the unlock must cross to the three clients at the door with the \
         leaf untouched — the fourth is 400 m off and holds no record of it"
    );
    for (_, c) in clients.iter().filter(|(s, _)| *s != FAR) {
        let rec = c
            .deploys
            .entries()
            .iter()
            .find(|r| r.loc == LOC_EDGE_XLO)
            .expect("door in the mirror");
        assert!(!rec.locked, "the unlock never crossed");
        assert!(rec.open, "unlocking must not move the leaf");
    }

    // And now any hand in reach shuts it — door v0's behavior, kept for
    // the doors their owners choose to leave public.
    act(
        &mut core,
        1,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_EDGE_XLO,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert!(
        !core
            .world
            .deploys
            .find(CX, CZ, 0, LOC_EDGE_XLO)
            .expect("door in the world")
            .open,
        "an unlocked door takes any hand in reach"
    );
    assert_eq!(clients[1].1.pop_deploy_refusal(), None, "a use was refused");

    // Using something that is not a door bounces, and only at the sender.
    act(
        &mut core,
        0,
        ActionMsg::Use {
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
        },
    );
    let flags = pump(&mut core, &stats, &mut clients);
    assert_ne!(flags[0] & APPLIED_DEPLOY_REFUSED, 0);
    assert_eq!(
        clients[0].1.pop_deploy_refusal(),
        Some(sim_core::deploy::REFUSE_D_DOOR as u8)
    );
    assert_eq!(clients[1].1.pop_deploy_refusal(), None, "refusal leaked");

    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// The addresses a piece store holds, sorted — the only thing the wire
/// carries about a piece besides its row, so it is what "the mirror agrees
/// with the world" can honestly mean here (hp and the upkeep clock are
/// sim-only).
fn addrs(recs: &[sim_core::build::PieceRec]) -> Vec<(u16, u16, u8, u8, u8)> {
    let mut v: Vec<_> = recs
        .iter()
        .map(|r| (r.cx, r.cz, r.level, r.loc, r.row))
        .collect();
    v.sort_unstable();
    v
}

/// **A removal storm must not walk a joining client back to the start.**
///
/// The piece store swap-removes: taking entry `i` out moves the store's
/// *last* entry into the hole. A sync walk reading upward cannot trust its
/// cursor across that — the entry that moved can land below the cursor,
/// where the walk will never look again — and the wire layer's answer was
/// to zero the cursor and re-send the world from scratch. Correct, and
/// unbounded: a full walk is `len / PIECE_SYNC_BATCH` ticks, and a raid
/// removes pieces faster than that, so every client with a walk in flight
/// is restarted every tick and **no client ever converges**
/// (`reference/NETWORK.md` §9.2.1). The walk goes downward now, so the
/// entry that moves is always one already sent and the cursor survives.
///
/// The fixture is an 86-piece base whose upkeep clocks are staggered an
/// hour apart, so decay takes it down over consecutive ticks — peaking at
/// a tick that removes a whole sync batch, which is the condition that
/// makes the amplifier bite — instead of in one cliff. It
/// stops with pieces still standing, so the convergence asserted at the
/// end is convergence on a world with something in it.
///
/// Asserted on client state and on counters, never on the mechanism: no
/// client sees a reset batch after its first (a restart's own mark), no
/// client ever loses mirror ground it had gained, both walks report
/// completing, and both mirrors end address-exact with the world.
#[test]
fn a_removal_storm_leaves_every_walk_standing() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.catalog = ItemCatalog::EMPTY;
    // The slab is FOUND (the sibling test's reason), one column wider than
    // it is laid: the spare column is where the late placement lands, and
    // the players join standing on it.
    const PIECES: u16 = 64 + 11 * 12;
    let (bx, bz) = buildable_block(SEED, CX, CZ, PIECES.div_ceil(24) + 1, 24);
    let (late_x, late_z) = (bx, bz);
    let (bx, bz) = (bx + 1, bz);
    core.world.dev_spawn = Some(sim_core::build::anchor(late_x + 1, late_z, LOC_PLANE));

    // The base, built before anyone is connected so that every client in
    // this test is a joiner meeting a world that is already there. It is
    // laid by `build::place` against a spare world record rather than by
    // the action lane, because 196 placements are 196 ticks that way and
    // the verb's rules are somebody else's gate (`build_wire.rs`).
    //
    // `place` stamps the piece's upkeep hour from the tick it is handed,
    // and that is the whole fixture: a piece with no hearth over it rots
    // at a fixed rate from the hour it was placed, so staggering the hour
    // staggers the death. The first 64 share hour 0 and go together (the
    // cliff a raid's first breach looks like); the rest follow an hour
    // apart (the long tail a raid actually is).
    let builder = sim_core::limits::MAX_PLAYERS - 1;
    let mut n = 0u16;
    let mut place = |core: &mut ShardCore, hour: u64| {
        let (cx, cz) = (bx + n / 24, bz + n % 24);
        n += 1;
        let (ax, az) = sim_core::build::anchor(cx, cz, LOC_PLANE);
        let p = &mut core.world.players[builder];
        p.body = sim_core::movement::Body::at(SEED, hv(SEED), ax, az);
        p.inv[0] = ItemStack {
            item: 0,
            count: 10,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        sim_core::build::place(
            SEED,
            hv(SEED),
            &core.world.build,
            &core.world.deploys,
            &mut core.world.pieces,
            &mut core.world.players[builder],
            hour * UPKEEP_PERIOD_TICKS,
            0,
            cx,
            cz,
            0,
            LOC_PLANE,
            false,
            0,
            &mut core.world.events,
        );
    };
    for _ in 0..64 {
        place(&mut core, 0);
    }
    // Two an hour after it (v134's batch of eleven is a smaller walk step,
    // so the storm has to outlast a walk with fewer pieces behind it).
    for hour in 1..=11u64 {
        for _ in 0..2 {
            place(&mut core, hour);
        }
    }
    let built = core.world.pieces.len();
    assert!(
        built > 6 * PIECE_SYNC_BATCH,
        "the fixture must outlast several batches to have a mid-walk to interrupt: {built}"
    );

    assert!(core.connect(0, id_of(0)));
    let mut clients = vec![(0usize, ClientCore::new(SEED, id_of(0), 0))];
    // The second client joins one tick in, so its walk is still in flight
    // when the storm starts — the case the whole gate is about.
    const JOIN_AT: u64 = 1;
    const STORM_LAST: u64 = 10;
    const TICKS: u64 = 20;
    let joined_at = [0u64, JOIN_AT];

    let mut storm_ticks = 0usize;
    let mut peak_removed = 0usize;
    let mut mirror_was = [0usize; 2];
    for t in 0..TICKS {
        if t == JOIN_AT {
            assert!(core.connect(1, id_of(1)));
            clients.push((1usize, ClientCore::new(SEED, id_of(1), 0)));
        }
        // One upkeep hour per tick while the storm runs, then the clock
        // stands still and what is left stops rotting.
        if t <= STORM_LAST {
            core.world.tick += UPKEEP_PERIOD_TICKS;
        }
        // The seam a tail-down walk leans on, driven where it is hardest:
        // a piece placed after **both** walks have finished lands above
        // every cursor, so nothing will ever re-derive it and the
        // EV_PIECE_PLACED broadcast is the only way it can reach a client.
        // Placed on the storm's last hour so the clock stops before its own
        // upkeep comes due, and it is standing at the end to be compared.
        if t == STORM_LAST {
            let w0 = world_slot(&core, id_of(0));
            core.world.players[w0].inv[0] = ItemStack {
                item: 0,
                count: 10,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
            act(
                &mut core,
                0,
                ActionMsg::Place {
                    row: 0,
                    cx: late_x,
                    cz: late_z,
                    level: 0,
                    loc: LOC_PLANE,
                    freehand: false,
                    plate: 0,
                },
            );
        }
        let before = core.world.pieces.len();
        let flags = pump(&mut core, &stats, &mut clients);
        let removed = before.saturating_sub(core.world.pieces.len());
        if removed > 0 {
            storm_ticks += 1;
            peak_removed = peak_removed.max(removed);
        }
        for (i, (slot, c)) in clients.iter().enumerate() {
            let now = c.pieces.len();
            // The one thing a restart cannot do without being seen: a
            // client's mirror may only shrink by removals it was told
            // about, never by the server deciding to start again.
            assert!(
                now + removed >= mirror_was[i],
                "client {slot} lost mirror ground at t={t}: {} → {now} with {removed} removed",
                mirror_was[i]
            );
            mirror_was[i] = now;
            if t > joined_at[i] {
                assert_eq!(
                    flags[*slot] & APPLIED_PIECE_RESET,
                    0,
                    "client {slot} was sent a second reset batch at t={t}"
                );
            }
        }
    }

    // The storm was real: it ran long enough to outlast a full walk of the
    // base, and it peaked at a tick removing a whole batch's worth — the
    // rate at which the old restart rule could never be outrun.
    assert!(
        storm_ticks >= built.div_ceil(PIECE_SYNC_BATCH),
        "the storm ({storm_ticks} ticks) was shorter than a walk of {built} pieces"
    );
    assert!(
        peak_removed >= PIECE_SYNC_BATCH,
        "the storm never removed a whole batch in one tick: {peak_removed}"
    );

    // It stopped with a world still standing, so nothing below is the
    // agreement of two empty sets.
    let world = addrs(core.world.pieces.entries());
    assert!(!world.is_empty(), "the storm took the whole base");
    assert!(world.len() < built, "the storm removed nothing");
    assert!(
        world.contains(&(late_x, late_z, 0, LOC_PLANE, 0)),
        "the late placement never landed, so the mirrors below prove nothing about it"
    );
    for (slot, c) in &clients {
        assert_eq!(
            addrs(c.pieces.entries()),
            world,
            "client {slot}'s mirror is not the world"
        );
    }

    assert_eq!(
        ShardStats::get(&stats.piece_walk_completes),
        clients.len() as u64,
        "not every client's walk reached the end"
    );
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// **A cliff must not run the piece cursor off the end of the store.**
///
/// The walk above reads its store from the tail down and no longer
/// restarts on a removal, so `piece_sync_cursor` is now a count of entries
/// still *owed* against a store that shrinks under it. That leaves exactly
/// one arithmetic that can go wrong, and it lands as a slice panic on the
/// sim thread: a client one batch into its walk owes
/// `len − PIECE_SYNC_BATCH`, and a tick removing more than a batch leaves
/// that count past the end of what is there. `drip_client`'s
/// `.min(pieces.len())` is the whole defence, and the decay sweep clears
/// the bar without trying — `UPKEEP_SWEEP_PER_TICK` visits 64 entries a
/// tick against a batch of 32.
///
/// `a_removal_storm_leaves_every_walk_standing` never reaches it, and that
/// is not a fault in it: its hour-staggered base removes at most one whole
/// batch in a tick, which is exactly the rate the cursor descends at, and
/// its widest tick falls while its clients are still being handed their
/// first batches. This fixture swaps those two things out. The doomed half
/// is due in a single hour, so the sweep takes it 64 at a time instead of
/// 32; and a joiner arrives on each of the three ticks the sweep is
/// removing on, so a walk exactly one batch old meets the widest of them.
///
/// The *condition* is asserted alongside the outcome. `outran` counts the
/// ticks on which a client owed more than the store held, and zero fails
/// the test: a gate that stops reaching its own bug passes for the wrong
/// reason, which is the one failure this test exists to answer.
#[test]
fn a_cliff_cannot_run_the_piece_cursor_off_the_store() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;

    /// Upkeep hours the clock is walked through, one per tick, before it
    /// stops. A piece stamped at this hour is never overdue afterwards.
    const HOURS: u64 = 3;
    /// The half that rots, all of it due in hour 0 so the sweep meets a
    /// whole tick's worth of overdue entries at once.
    /// Two sweeps' worth (`UPKEEP_SWEEP_PER_TICK`), so the removals span
    /// the joins below.
    const DOOMED: usize = 128;
    /// The half that does not, and the reason the agreement at the end is
    /// not the agreement of two empty sets.
    const STANDING: usize = 64;

    // Laid before anyone connects, by `build::place` against a spare world
    // record for the sibling test's reason: 192 placements through the
    // action lane are 192 ticks, and the verb's rules are `build_wire.rs`'s
    // gate. The upkeep hour `place` stamps from the tick it is handed is
    // the only thing telling the two halves apart.
    let builder = sim_core::limits::MAX_PLAYERS - 1;
    // **The block is FOUND, not written down.** This lays a solid
    // `ceil(n/24) x 24` slab of foundations and then asserts it laid every
    // one, so it needs that many buildable cells in a row — and `(CX, CZ)`
    // is the spawn cell, which is a guarantee about ONE cell. World
    // structure v1 moved the ground under this slab and three of its 192
    // cells failed `foundation_terrain_ok`; nothing about the piece store or
    // the cursor was involved, the fixture had just outgrown the flat it was
    // standing on. Scanning for an origin whose whole slab is buildable is
    // the same fix `alloc_zero`'s `buildable_cell` and `client/tests/ground.rs`'s
    // coast chunk carry: a fixture that needs a property of the world should
    // look for it.
    let rows = (DOOMED + STANDING).div_ceil(24) as u16;
    let (bx, bz) = buildable_block(SEED, CX, CZ, rows, 24);
    for k in 0..DOOMED + STANDING {
        let (cx, cz) = (bx + (k as u16) / 24, bz + (k as u16) % 24);
        let (ax, az) = sim_core::build::anchor(cx, cz, LOC_PLANE);
        let p = &mut core.world.players[builder];
        p.body = sim_core::movement::Body::at(SEED, hv(SEED), ax, az);
        p.inv[0] = ItemStack {
            item: 0,
            count: 10,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let hour = if k < DOOMED { 0 } else { HOURS };
        sim_core::build::place(
            SEED,
            hv(SEED),
            &core.world.build,
            &core.world.deploys,
            &mut core.world.pieces,
            &mut core.world.players[builder],
            hour * UPKEEP_PERIOD_TICKS,
            0,
            cx,
            cz,
            0,
            LOC_PLANE,
            false,
            0,
            &mut core.world.events,
        );
    }
    assert_eq!(
        core.world.pieces.len(),
        DOOMED + STANDING,
        "the fixture must lay every piece it asks for"
    );

    // Slot 0 is here from the start. The other three arrive on consecutive
    // ticks while the sweep is working, so one of them is always exactly
    // one batch into its walk when the widest removal lands.
    const JOINS: [u64; 3] = [3, 4, 5];
    const TICKS: u64 = 12;
    assert!(core.connect(0, id_of(0)));
    let mut clients = vec![(0usize, ClientCore::new(SEED, id_of(0), 0))];
    let joined_at = [0u64, JOINS[0], JOINS[1], JOINS[2]];

    let mut outran = 0usize;
    let mut widest = 0usize;
    let mut mirror_was = [0usize; 4];
    for t in 0..TICKS {
        if let Some(i) = JOINS.iter().position(|&j| j == t) {
            let slot = i + 1;
            assert!(core.connect(slot, id_of(slot)));
            clients.push((slot, ClientCore::new(SEED, id_of(slot), 0)));
        }
        // One upkeep hour per tick, then the clock stops and what is left
        // of the base stops rotting.
        if t < HOURS {
            core.world.tick += UPKEEP_PERIOD_TICKS;
        }
        let before = core.world.pieces.len();
        // What each walk owes going in, read where `drip_client` reads it:
        // the comparison this test is about is exactly this number against
        // the store the drip finds after the sweep has run.
        let owed: Vec<usize> = clients
            .iter()
            .map(|(slot, _)| core.clients[*slot].piece_sync_cursor)
            .collect();
        let flags = pump(&mut core, &stats, &mut clients);
        let now = core.world.pieces.len();
        let removed = before - now;
        widest = widest.max(removed);
        outran += owed.iter().filter(|&&o| o > now).count();
        for (i, (slot, c)) in clients.iter().enumerate() {
            let mirror = c.pieces.len();
            // The sibling test's rule, and it is the one a clamp could
            // quietly break: a mirror may only shrink by removals it was
            // told about.
            assert!(
                mirror + removed >= mirror_was[i],
                "client {slot} lost mirror ground at t={t}: {} → {mirror} with {removed} removed",
                mirror_was[i]
            );
            mirror_was[i] = mirror;
            if t > joined_at[i] {
                assert_eq!(
                    flags[*slot] & APPLIED_PIECE_RESET,
                    0,
                    "client {slot} was sent a second reset batch at t={t}"
                );
            }
        }
    }

    // The condition, before the outcome: a tick really did remove more
    // than one batch, and a walk really did owe more than the store held.
    assert!(
        widest > PIECE_SYNC_BATCH,
        "no tick removed more than a batch ({widest}), so no cursor could outrun the store"
    );
    assert!(
        outran > 0,
        "no walk ever owed more than the store held — the clamp was never asked anything"
    );

    // And the outcome: the clamp costs nobody an entry. Every walk finished
    // and every mirror is the world, on a world with something in it.
    let world = addrs(core.world.pieces.entries());
    assert_eq!(world.len(), STANDING, "the sweep took the wrong half");
    for (slot, c) in &clients {
        assert_eq!(
            addrs(c.pieces.entries()),
            world,
            "client {slot}'s mirror is not the world"
        );
    }
    assert_eq!(
        ShardStats::get(&stats.piece_walk_completes),
        clients.len() as u64,
        "not every client's walk reached the end"
    );
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// The addresses a deploy store holds, sorted — `addrs` for deployables.
fn daddrs(recs: &[sim_core::deploy::DeployRec]) -> Vec<(u16, u16, u8, u8, u8)> {
    let mut v: Vec<_> = recs
        .iter()
        .map(|r| (r.cx, r.cz, r.level, r.loc, r.row))
        .collect();
    v.sort_unstable();
    v
}

/// **A decay storm must not walk a joiner's deployable walk back to the
/// start** (`NOW.md` §0n1 item 2) — `a_removal_storm_leaves_every_walk_
/// standing`, one store over.
///
/// The deployable walk used to read upward and restart with a reset batch
/// on every removal that landed mid-walk, so a base rotting faster than
/// `len / DEPLOY_SYNC_BATCH` ticks could hold a joiner at zero for as long
/// as it rotted. It reads tail-down now, like the piece walk.
///
/// The fixture is six batches of workbenches laid before anyone connects,
/// their upkeep hours staggered so decay takes them over ten ticks, with
/// one batch stamped far in the future so the world ends with something in
/// it. The workbench row's hp is cut to 1 so one unpaid period kills it:
/// the subject is the walk, not the decay curve. The second client joins
/// one tick in, so its walk is in flight while the storm runs, and that is
/// asserted rather than assumed.
#[test]
fn a_decay_storm_leaves_every_deploy_walk_standing() {
    use protocol::DEPLOY_SYNC_BATCH;
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.catalog = ItemCatalog::EMPTY;
    const WORKBENCH: u16 = 1;
    assert_eq!(
        core.world.deploy.defs[WORKBENCH as usize].arch,
        sim_core::deploy::ARCH_WORKBENCH
    );
    core.world.deploy.defs[WORKBENCH as usize].hp = 1;

    const HOURS: u64 = 10;
    const PER_HOUR: usize = 12;
    const STANDING: usize = DEPLOY_SYNC_BATCH;
    const STAND_HOUR: u64 = 1000;
    let total = HOURS as usize * PER_HOUR + STANDING;
    // A block with room to spare: a workbench is refused on a cell whose
    // ground tilts too far for a solid, and the fixture counts what stood.
    let (bx, bz) = buildable_block(SEED, CX, CZ, (total as u16).div_ceil(24) + 2, 24);
    core.world.dev_spawn = Some(sim_core::build::anchor(bx, bz, LOC_PLANE));

    let builder = sim_core::limits::MAX_PLAYERS - 1;
    let mut cell = 0u16;
    let mut place = |core: &mut ShardCore, hour: u64| -> bool {
        while cell < ((total as u16).div_ceil(24) + 2) * 24 {
            let (cx, cz) = (bx + cell / 24, bz + cell % 24);
            cell += 1;
            let (ax, az) = sim_core::build::anchor(cx, cz, LOC_PLANE);
            let w = &mut core.world;
            let p = &mut w.players[builder];
            p.body = sim_core::movement::Body::at(SEED, hv(SEED), ax, az);
            p.id = 0x00ab_cdef;
            p.inv[0] = ItemStack {
                item: w.deploy.defs[WORKBENCH as usize].item,
                count: 10,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
            let before = w.deploys.len();
            sim_core::deploy::place_deploy(
                SEED,
                hv(SEED),
                &w.deploy,
                &w.build,
                &mut w.pieces,
                &mut w.deploys,
                &mut w.players[builder],
                hour * UPKEEP_PERIOD_TICKS,
                WORKBENCH,
                cx,
                cz,
                0,
                LOC_PLANE,
                sim_core::footprint::Pose::CENTRE,
                &mut w.events,
            );
            if w.deploys.len() > before {
                return true;
            }
        }
        false
    };
    for hour in 1..=HOURS {
        for _ in 0..PER_HOUR {
            assert!(place(&mut core, hour), "the block ran out of cells");
        }
    }
    for _ in 0..STANDING {
        assert!(place(&mut core, STAND_HOUR), "the block ran out of cells");
    }
    core.world.players[builder] = sim_core::world::Player::default();
    let built = core.world.deploys.len();
    assert_eq!(built, total);

    assert!(core.connect(0, id_of(0)));
    let mut clients = vec![(0usize, ClientCore::new(SEED, id_of(0), 0))];
    const JOIN_AT: u64 = 1;
    const TICKS: u64 = 24;
    let joined_at = [0u64, JOIN_AT];
    let mut mid_walk = 0usize;
    let mut mirror_was = [0usize; 2];
    for t in 0..TICKS {
        if t == JOIN_AT {
            assert!(core.connect(1, id_of(1)));
            clients.push((1usize, ClientCore::new(SEED, id_of(1), 0)));
        }
        // One upkeep hour per tick through the storm, then the clock
        // stands still and the standing batch is never due.
        if t <= HOURS + 2 {
            core.world.tick += UPKEEP_PERIOD_TICKS;
        }
        let walking = t > JOIN_AT && {
            let c = &core.clients[1];
            c.deploy_sync_reset || c.deploy_sync_cursor > 0
        };
        let before = core.world.deploys.len();
        let flags = pump(&mut core, &stats, &mut clients);
        let removed = before.saturating_sub(core.world.deploys.len());
        if walking && removed > 0 {
            mid_walk += 1;
        }
        for (i, (slot, c)) in clients.iter().enumerate() {
            let now = c.deploys.len();
            assert!(
                now + removed >= mirror_was[i],
                "client {slot} lost mirror ground at t={t}: {} → {now} with {removed} removed",
                mirror_was[i]
            );
            mirror_was[i] = now;
            if t > joined_at[i] {
                assert_eq!(
                    flags[*slot] & APPLIED_DEPLOY_RESET,
                    0,
                    "client {slot} was sent a second deploy reset batch at t={t}"
                );
            }
        }
    }

    // The condition, before the outcome: removals really did land while
    // the joiner's walk was in flight.
    assert!(
        mid_walk >= 2,
        "only {mid_walk} removal ticks met the joiner mid-walk"
    );
    let world = daddrs(core.world.deploys.entries());
    assert_eq!(
        world.len(),
        STANDING,
        "the storm took the wrong deployables"
    );
    for (slot, c) in &clients {
        assert_eq!(
            daddrs(c.deploys.entries()),
            world,
            "client {slot}'s deploy mirror is not the world"
        );
    }
    assert_eq!(
        ShardStats::get(&stats.deploy_walk_completes),
        clients.len() as u64,
        "not every client's deploy walk reached the end"
    );
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// **The deploy walk is aimed, and a client's own records are exempt**
/// (`NOW.md` §0n1 item 2).
///
/// Slot 0 builds a hearth at spawn; slot 1 is a stranger beside it. Both
/// then stand 400 m off — the same spot, so the only difference left
/// between them is ownership — and resync, which clears their mirrors and
/// re-walks the store from the new anchor. The owner's walk must bring the
/// hearth back (its map draws it), the stranger's must skip it, and the
/// skip must be the walk's own filter at work.
#[test]
fn a_far_resync_keeps_your_own_hearth_and_not_a_strangers() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
    ];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[1] = ItemStack {
        item: 2,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    for a in [
        ActionMsg::Place {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        },
        ActionMsg::Deploy {
            row: 0,
            cx: CX,
            cz: CZ,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    ] {
        act(&mut core, 0, a);
        pump(&mut core, &stats, &mut clients);
    }
    assert_eq!(core.world.deploys.len(), 1, "the hearth stands");
    for (slot, c) in &clients {
        assert_eq!(c.deploys.len(), 1, "client {slot} never saw the hearth");
    }

    for id in [id_of(0), id_of(1)] {
        let w = world_slot(&core, id);
        core.world.players[w].body =
            sim_core::movement::Body::at(SEED, hv(SEED), SPAWN.0 + 400.0, SPAWN.1);
    }
    // One tick to re-arm at the far spot; the re-arm keeps what each
    // mirror holds (no reset), which is why the resync is the test.
    pump(&mut core, &stats, &mut clients);
    let skipped_before = ShardStats::get(&stats.deploy_sync_skipped);
    core.clients[0].ev_resync();
    core.clients[1].ev_resync();
    let mut resets = [0u32; 2];
    for _ in 0..6 {
        let flags = pump(&mut core, &stats, &mut clients);
        for (s, r) in resets.iter_mut().enumerate() {
            *r += u32::from(flags[s] & APPLIED_DEPLOY_RESET != 0);
        }
    }
    assert_eq!(resets, [1, 1], "each resync is one reset batch");
    assert_eq!(
        clients[0].1.deploys.len(),
        1,
        "the owner's far resync dropped its own hearth"
    );
    assert_eq!(
        clients[1].1.deploys.len(),
        0,
        "a stranger 400 m off was walked a hearth outside its interest"
    );
    assert_eq!(
        ShardStats::get(&stats.deploy_sync_skipped),
        skipped_before + 1,
        "the stranger's walk did not skip the hearth by its filter"
    );
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// A fire lit before a client joined burns on that client's screen too.
/// The lit bit is broadcast only when it changes (`EV_OVEN`), so the deploy
/// walk sends it after the batch carrying the fire; before it did, a late
/// joiner saw a cold, dark fire that the sim was warming them by.
#[test]
fn a_late_joiner_sees_a_fire_burning() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.cook = sim_core::oven::CookContent::probe_fixture();
    let (cx, cz) = buildable_block(SEED, CX, CZ, 1, 1);
    let m = sim_core::build::BUILD_CELL_M;
    core.world.dev_spawn = Some(((cx as f32 + 0.5) * m, (cz as f32 + 0.5) * m));
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    let mut clients = vec![(0usize, ClientCore::new(SEED, id_of(0), 0))];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    // `DeployContent::probe_fixture` row 4 is the fire, placed with item 6;
    // `CookContent::probe_fixture` burns item 0.
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 6,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 4,
            cx,
            cz,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert_eq!(core.world.deploys.len(), 1, "the fire was not placed");
    let d = core.world.deploys.entries()[0];
    let i = core
        .world
        .deploys
        .box_index(sim_core::deploy::box_key(d.cx, d.cz, d.level, d.loc))
        .expect("a fire is a container");
    core.world.deploys.set_box_slot(
        i,
        0,
        ItemStack {
            item: 0,
            count: 40,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );
    act(
        &mut core,
        0,
        ActionMsg::Use {
            cx: d.cx,
            cz: d.cz,
            level: d.level,
            loc: d.loc,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert!(
        core.world.deploys.oven_states()[i].lit,
        "the fire did not light"
    );
    assert!(clients[0].1.ovens().is_lit(d.cx, d.cz, d.level, d.loc));

    assert!(core.connect(1, id_of(1)));
    clients.push((1usize, ClientCore::new(SEED, id_of(1), 0)));
    for _ in 0..6 {
        pump(&mut core, &stats, &mut clients);
    }
    assert_eq!(clients[1].1.deploys.len(), 1, "late joiner missed the fire");
    assert!(
        clients[1].1.ovens().is_lit(d.cx, d.cz, d.level, d.loc),
        "late joiner sees the burning fire cold"
    );
}

/// **A fire's lit bit is aimed, names its striker to the striker alone, and
/// a walk back restates it.** `EV_OVEN` used to reach every client on the
/// island with the presser's id. Now a client 500 m off is not told the
/// fire went out — so it still holds it lit — and when it walks back, the
/// re-armed deploy walk restates every converter in range, the cold ones
/// too, and the fire is out on its screen as well.
#[test]
fn a_fire_is_told_in_range_and_a_walk_back_restates_it_out() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.cook = sim_core::oven::CookContent::probe_fixture();
    let (cx, cz) = buildable_block(SEED, CX, CZ, 1, 1);
    let m = sim_core::build::BUILD_CELL_M;
    let base = ((cx as f32 + 0.5) * m, (cz as f32 + 0.5) * m);
    core.world.dev_spawn = Some(base);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
    ];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    // The fire, filled and struck: `a_late_joiner_sees_a_fire_burning`'s.
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 6,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    act(
        &mut core,
        0,
        ActionMsg::Deploy {
            row: 4,
            cx,
            cz,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose::CENTRE,
        },
    );
    pump(&mut core, &stats, &mut clients);
    assert_eq!(core.world.deploys.len(), 1, "the fire was not placed");
    let d = core.world.deploys.entries()[0];
    let i = core
        .world
        .deploys
        .box_index(sim_core::deploy::box_key(d.cx, d.cz, d.level, d.loc))
        .expect("a fire is a container");
    core.world.deploys.set_box_slot(
        i,
        0,
        ItemStack {
            item: 0,
            count: 40,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );
    let strike = ActionMsg::Use {
        cx: d.cx,
        cz: d.cz,
        level: d.level,
        loc: d.loc,
    };
    act(&mut core, 0, strike);
    let mut seen = Vec::new();
    pump_seen(&mut core, &stats, &mut clients, &mut seen);
    assert!(
        core.world.deploys.oven_states()[i].lit,
        "the fire did not light"
    );
    let by = |slot: usize, seen: &[(usize, protocol::EventMsg)]| -> Vec<u32> {
        seen.iter()
            .filter_map(|(s, m)| match m {
                protocol::EventMsg::Oven { by, .. } if *s == slot => Some(*by),
                _ => None,
            })
            .collect()
    };
    assert_eq!(by(0, &seen), [id_of(0)], "the striker hears its own id");
    let other = by(1, &seen);
    assert_eq!(other.len(), 1, "the client beside it hears it struck");
    assert!(
        other[0] != 0 && other[0] != id_of(0),
        "and by a hand, not whose"
    );
    for (slot, c) in &clients {
        assert!(
            c.ovens().is_lit(d.cx, d.cz, d.level, d.loc),
            "client {slot} sees it cold"
        );
    }

    // Slot 1 walks 500 m off (its walks re-arm there), and the fire is put
    // out behind it.
    let w1 = world_slot(&core, id_of(1));
    core.world.players[w1].body =
        sim_core::movement::Body::at(SEED, hv(SEED), base.0 + 500.0, base.1);
    for _ in 0..3 {
        pump(&mut core, &stats, &mut clients);
    }
    act(&mut core, 0, strike);
    let mut seen = Vec::new();
    pump_seen(&mut core, &stats, &mut clients, &mut seen);
    assert!(
        !core.world.deploys.oven_states()[i].lit,
        "the fire did not go out"
    );
    assert!(!clients[0].1.ovens().is_lit(d.cx, d.cz, d.level, d.loc));
    assert!(
        by(1, &seen).is_empty(),
        "a client 500 m off was told the fire went out"
    );
    assert!(
        clients[1].1.ovens().is_lit(d.cx, d.cz, d.level, d.loc),
        "the far client was meant to hold the stale state the walk back repairs"
    );

    // Back to the fire: the re-arm's walk says it is out.
    core.world.players[w1].body = sim_core::movement::Body::at(SEED, hv(SEED), base.0, base.1);
    for _ in 0..6 {
        pump(&mut core, &stats, &mut clients);
    }
    assert!(
        !clients[1].1.ovens().is_lit(d.cx, d.cz, d.level, d.loc),
        "walking back left a fire burning that went out while it was away"
    );
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
}

/// Encode an action as a client does, and hand the server what it decodes:
/// the wire's half of a verb, which `act` alone skips.
fn act_wire(
    core: &mut ShardCore,
    slot: usize,
    enc: impl FnOnce(&mut [u8]) -> Result<usize, protocol::WireError>,
) {
    let mut buf = [0u8; 256];
    let n = enc(&mut buf).expect("the action encodes");
    act(
        core,
        slot,
        protocol::decode_action(&buf[..n]).expect("and decodes"),
    );
}

/// A door hung in a doorway the grid cannot name — a turned base's — works
/// across the wire end to end (freeform W4): the foundation, the doorway
/// and the door placed by the lattice verbs, the bystander's use encoded as
/// a client encodes it, its swing heard by both clients beside it, and both
/// predictors sealed and unsealed with it.
#[test]
fn a_posed_door_swings_across_the_wire() {
    use sim_core::build::LOC_NONE;
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    core.world.gather = GatherContent::probe_fixture();
    core.world.build = BuildContent::probe_fixture();
    core.world.deploy = DeployContent::probe_fixture();
    core.world.dev_spawn = Some(SPAWN);
    core.catalog = ItemCatalog::EMPTY;
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    let mut clients = vec![
        (0usize, ClientCore::new(SEED, id_of(0), 0)),
        (1usize, ClientCore::new(SEED, id_of(1), 0)),
    ];
    for _ in 0..4 {
        pump(&mut core, &stats, &mut clients);
    }
    let w0 = world_slot(&core, id_of(0));
    core.world.players[w0].inv[0] = ItemStack {
        item: 0,
        count: 200,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    core.world.players[w0].inv[1] = ItemStack {
        item: 4,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };

    // A square foundation turned off the grid, its middle three metres off.
    let yaw = 13_000u16;
    let probe = sim_core::frame::Frame::new((0, 0), 0, yaw);
    let (ox, oz) =
        probe.to_world(sim_core::sock::Sock::square_from(sim_core::lattice::LPt::ZERO, 0).at);
    let (mx, mz) = (SPAWN.0 + 3.0, SPAWN.1);
    let (x_cm, z_cm) = (((mx - ox) * 100.0) as i32, ((mz - oz) * 100.0) as i32);
    act_wire(&mut core, 0, |b| {
        protocol::encode_action_place_free(0, x_cm, z_cm, yaw, false, 0, b)
    });
    pump(&mut core, &stats, &mut clients);
    let base = *core.world.pieces.entries().first().expect("the foundation");
    assert!(!base.on_grid(), "a turned foundation is posed");

    // A doorway on its side nearest the spawn.
    let frame = *core.world.pieces.frame(base.bld).unwrap();
    let (sides, n) = base.sock.sides();
    let d2 = |s: &sim_core::sock::Sock| {
        let (x, z) = frame.to_world(s.at);
        (x - SPAWN.0) * (x - SPAWN.0) + (z - SPAWN.1) * (z - SPAWN.1)
    };
    let side = *sides[..n]
        .iter()
        .min_by(|a, b| d2(a).total_cmp(&d2(b)))
        .unwrap();
    act_wire(&mut core, 0, |b| {
        protocol::encode_action_place_at(3, base.bld, 0, &side, b)
    });
    pump(&mut core, &stats, &mut clients);
    let doorway = *core
        .world
        .pieces
        .entries()
        .iter()
        .find(|r| r.sock == side)
        .expect("the doorway");
    let (cx, cz, level, loc) = doorway.target();
    assert_eq!(loc, LOC_NONE);

    // The door, at the doorway's spelled address.
    act_wire(&mut core, 0, |b| {
        protocol::encode_action_deploy(2, cx, cz, level, loc, sim_core::footprint::Pose::CENTRE, b)
    });
    for _ in 0..3 {
        pump(&mut core, &stats, &mut clients);
    }
    assert!(
        core.world
            .deploys
            .find(cx, cz, level, loc)
            .is_some_and(|d| !d.open),
        "the door hangs shut"
    );
    let shut = |c: &ClientCore| {
        c.pieces
            .cols()
            .hulls()
            .find(sim_core::build::hull_key(doorway.id))
            .is_some_and(|h| h.shut)
    };
    let open_in = |c: &ClientCore| {
        c.deploys
            .entries()
            .iter()
            .find(|d| (d.cx, d.cz, d.level, d.loc) == (cx, cz, level, loc))
            .map(|d| d.open)
    };
    for (slot, c) in &clients {
        assert_eq!(open_in(c), Some(false), "client {slot} holds the shut door");
        assert!(shut(c), "client {slot}'s predictor walks into it");
    }

    // The bystander swings it, and swings it back.
    for want in [true, false] {
        act_wire(&mut core, 1, |b| {
            protocol::encode_action_use(cx, cz, level, loc, b)
        });
        for _ in 0..2 {
            pump(&mut core, &stats, &mut clients);
        }
        assert_eq!(
            core.world.deploys.find(cx, cz, level, loc).map(|d| d.open),
            Some(want),
            "the sim swung it"
        );
        for (slot, c) in &clients {
            assert_eq!(open_in(c), Some(want), "client {slot} heard the swing");
            assert_eq!(shut(c), !want, "client {slot}'s predictor followed it");
        }
    }
}
