//! `test_snapshot_budget` (DESIGN.md §12): the worst-case scene — the
//! full shard cap clustered inside one AOI cell — and per-client snapshots
//! must hold the 1100 B budget, keep every interest entity inside the
//! staleness ceiling, always carry the client's own entity, and
//! reconstruct byte-exact through the client view once acks flow. All
//! counted/structural asserts: identical on this box and the reference
//! VPS.

use protocol::{ActionMsg, InputDatagram};
use server::core::{Lane, ShardCore};
use server::stats::ShardStats;
use server::view::{Applied, ClientView};
use sim_core::combat::NO_MAG;
use sim_core::combat::{AmmoDef, CombatContent, RangedDef};
use sim_core::gather::{ItemStack, NO_ITEM, SWING_INTERVAL_TICKS};
use sim_core::input::{InputFrame, BTN_PRIMARY};
use sim_core::limits::{
    AOI_ENTER_CM, AOI_EXIT_CM, AOI_RANK_ENTER, AOI_RANK_EXIT, DATAGRAM_BUDGET_BYTES,
    EVENT_RING_CAP, MAX_EVENTS_PER_TICK, MAX_MOBS, MAX_PLAYERS, MAX_SNAPSHOT_ENTITIES,
    SNAPSHOT_INTERVAL_TICKS, STALENESS_CEILING,
};
use std::collections::BTreeSet;

const SEED: u64 = 0xB1D_6E75;

/// The south-west corner of the herd: dry, rock-free island interior on
/// `SEED` (the 4096 m island put the old 900 m corner in the sea).
const INTERIOR_M: f32 = 1700.0;

/// Player id for connection slot `s` as `install` mints them (generation 1).
fn id_of(slot: usize) -> u32 {
    protocol::player_id(1, slot)
}

/// A core with the full cap connected and every body herded into a 60 m
/// square (well inside the 176 m enter radius of everyone).
/// **Boxed, and `chat_wire.rs` says why from the other side**: `ShardCore`
/// is far too big to hand back by value, and a factory that does it
/// overflows a test thread's 2 MiB stack — measured, in release, on a
/// clean tree. Every direct construction below is boxed for the same
/// reason.
fn clustered_core(stats: &ShardStats) -> Box<ShardCore> {
    let mut core = Box::new(ShardCore::new(SEED));
    for slot in 0..MAX_PLAYERS {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        if (slot + 1) % 32 == 0 || slot + 1 == MAX_PLAYERS {
            // Command budget reserves headroom; land joins in batches.
            core.tick_bare(stats, |_, _, _| true);
        }
    }
    for (i, p) in core.world.players.iter_mut().enumerate() {
        if !p.active {
            continue;
        }
        // 10×10 grid, 6 m pitch, island interior.
        p.body.qx = ((INTERIOR_M + (i % 10) as f32 * 6.0) / 0.03) as i32;
        p.body.qz = ((INTERIOR_M + (i / 10) as f32 * 6.0) / 0.03) as i32;
    }
    core
}

/// Stands the roster's first `n` animal slots up among the clustered
/// players, still: no content is baked here, so no slot is homed and an
/// unhomed slot never steps (`mob::step`). Since wire v121 the rank band is
/// three snapshots' worth, `AOI_RANK_EXIT` = 192, and the hundred players
/// `MAX_PLAYERS` allows cannot fill it on their own — this is the rest of
/// the crowd.
fn herd_in_cluster(core: &mut ShardCore, n: usize) {
    assert!(n < sim_core::turret::TURRET_SLOT0, "past the animal slots");
    let q = |m: f32| (m / 0.03) as i32;
    for (s, m) in core.world.mobs.m.iter_mut().enumerate() {
        m.alive = s < n;
        m.respawn_at = u64::MAX;
        if s < n {
            // Between the players' 6 m grid points, in rows of ten.
            m.body.qx = q(INTERIOR_M + 3.0 + (s % 10) as f32 * 6.0);
            m.body.qz = q(INTERIOR_M + 3.0 + (s / 10) as f32 * 6.0);
        }
    }
}

/// The herd the forced-interest scenes stand up beside the players: 99
/// peers and this many animals are past `AOI_RANK_EXIT`, so the exit rank
/// has something to evict and the fill something to refuse.
const FORCED_HERD: usize = 120;

/// Only the snapshots of a round, one per client per cadence tick — not
/// the overflow datagrams that follow one (wire v121).
fn snapshots_only(sent: Vec<(usize, Vec<u8>)>) -> Vec<(usize, Vec<u8>)> {
    sent.into_iter()
        .filter(|(_, b)| protocol::peek_kind(b) == Ok(protocol::KIND_SNAPSHOT))
        .collect()
}

/// Every entity id connection `slot` currently holds interest in — the
/// server-side set the snapshot fill ranks, read off the two flag arrays
/// that *are* that set (`ClientNetState::interest` / `m_interest`).
/// Structural, not a wire count: what a datagram carried is the budget's
/// business, and this is the set the budget draws from.
fn interest_of(core: &ShardCore, slot: usize) -> std::collections::BTreeSet<u32> {
    let c = &core.clients[slot];
    let players = (0..MAX_PLAYERS)
        .filter(|&w| c.interest[w] && core.world.players[w].active)
        .map(|w| core.world.players[w].id);
    let mobs = (0..MAX_MOBS)
        .filter(|&s| c.m_interest[s] && core.world.mobs.m[s].alive)
        .map(sim_core::mob::mob_id);
    players.chain(mobs).collect()
}

/// Run until the next snapshot cadence tick, collecting (slot, bytes).
fn snapshot_round(core: &mut ShardCore, stats: &ShardStats) -> Vec<(usize, Vec<u8>)> {
    let mut out = Vec::new();
    loop {
        let mut sent = Vec::new();
        core.tick_bare(stats, |lane, slot, bytes| {
            if lane == Lane::Snapshot {
                sent.push((slot, bytes.to_vec()));
            }
            true
        });
        if core.world.tick.is_multiple_of(SNAPSHOT_INTERVAL_TICKS) {
            out.extend(sent);
            return out;
        }
    }
}

#[test]
fn test_snapshot_budget() {
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    let mut views: Vec<ClientView> = (0..MAX_PLAYERS).map(|_| ClientView::new()).collect();

    // Phase 1 — no acks: every snapshot is zero-state absolute, the
    // hardest byte shape.
    let rounds: usize = 12;
    for round in 0..rounds {
        let sent = snapshot_round(&mut core, &stats);
        assert_eq!(
            snapshots_only(sent.clone()).len(),
            MAX_PLAYERS,
            "round {round}: every connected client gets a snapshot"
        );
        for (slot, bytes) in &sent {
            assert!(
                bytes.len() <= DATAGRAM_BUDGET_BYTES,
                "round {round} slot {slot}: {} B blows the budget",
                bytes.len()
            );
            let view = &mut views[*slot];
            match view.apply(bytes).expect("server datagram decodes") {
                Applied::Ok { .. } | Applied::More => {}
                other => panic!("round {round} slot {slot}: {other:?}"),
            }
            // Own entity rides every snapshot (reconciliation needs it).
            assert!(
                view.get(id_of(*slot)).is_some(),
                "round {round} slot {slot}: own entity missing"
            );
            // Reconstructed states match the world exactly — quantize
            // both sides means equality, not tolerance.
            for (eid, state) in view.entities.iter() {
                let p = core
                    .world
                    .players
                    .iter()
                    .find(|p| p.active && p.id == *eid)
                    .unwrap_or_else(|| panic!("unknown entity {eid} in view"));
                assert_eq!(state.qx, p.body.qx, "qx of {eid}");
                assert_eq!(state.qy, p.body.qy, "qy of {eid}");
                assert_eq!(state.qz, p.body.qz, "qz of {eid}");
            }
        }
    }
    // The staleness ceiling (NETCODE.md §3): no **offered** entity may go
    // more than STALENESS_CEILING snapshots unsent, so the union over any
    // CEILING consecutive snapshots must cover everything the client is
    // subscribed to. During this ack-free phase a snapshot's applied set IS
    // its content (a zero-state apply rebuilds the map), so the union is
    // readable straight off the views.
    //
    // The offered set is the **interest set**, not the shard. Until the
    // rank band existed this line read `MAX_PLAYERS`, and that was the same
    // false premise the band was added to remove: a radius alone let all 99
    // clustered peers be marked interesting, so the ceiling looked like a
    // promise about every player on the shard. It never was one — the
    // accumulator can only rotate what AOI subscribed — and asserting it
    // against the shard would now silently re-assert that a set bounded by
    // `MAX_PLAYERS + MAX_MOBS` fits a wire count of 64.
    let ceiling = STALENESS_CEILING as usize;
    let mut union: Vec<std::collections::BTreeSet<u32>> = vec![Default::default(); MAX_PLAYERS];
    let mut zero_len = 0usize;
    let mut zero_count = 0usize;
    for _ in 0..ceiling {
        let sent = snapshot_round(&mut core, &stats);
        for (slot, bytes) in &sent {
            zero_len += bytes.len();
            zero_count += 1;
            views[*slot].apply(bytes).expect("decodes");
            union[*slot].extend(views[*slot].entities.iter().map(|(id, _)| *id));
        }
    }
    for (slot, seen) in union.iter().enumerate() {
        let mut owed = interest_of(&core, slot);
        owed.insert(id_of(slot)); // own entity rides every snapshot
        assert_eq!(
            seen,
            &owed,
            "slot {slot}: staleness ceiling broken — {} of {} subscribed \
             entities inside {ceiling} snapshots",
            seen.len(),
            owed.len()
        );
        // And the set is a real one, not an empty promise the assert above
        // would satisfy: more than one datagram can name, so the overflow
        // (wire v121) carried part of it.
        assert!(
            owed.len() > MAX_SNAPSHOT_ENTITIES,
            "slot {slot}: only {} entities subscribed in the clustered \
             scene — the ceiling is being asserted over nothing",
            owed.len()
        );
    }

    // Phase 2 — acks flow: deltas engage and shrink the wire.
    let mut delta_len = 0usize;
    let mut delta_rounds = 0usize;
    for _round in 0..8 {
        // Every client acks its newest applied snapshot.
        for (slot, view) in views.iter().enumerate() {
            let (ack, bits) = view.ack_fields();
            let dg = InputDatagram::new(ack, bits, 4);
            core.push_input(slot, &dg);
        }
        let sent = snapshot_round(&mut core, &stats);
        for (slot, bytes) in &sent {
            assert!(bytes.len() <= DATAGRAM_BUDGET_BYTES);
            let applied = views[*slot].apply(bytes).expect("decodes");
            if let Applied::Ok { delta: true } = applied {
                delta_len += bytes.len();
                delta_rounds += 1;
            }
            for (eid, state) in views[*slot].entities.iter() {
                let p = core
                    .world
                    .players
                    .iter()
                    .find(|p| p.active && p.id == *eid)
                    .expect("entity exists");
                assert_eq!(
                    (state.qx, state.qy, state.qz),
                    (p.body.qx, p.body.qy, p.body.qz),
                    "delta reconstruction of {eid}"
                );
            }
        }
    }
    assert!(
        delta_rounds >= MAX_PLAYERS * 4,
        "deltas engaged on {delta_rounds} snapshots only"
    );
    let avg_zero = zero_len / zero_count;
    let avg_delta = delta_len / delta_rounds;
    assert!(
        avg_delta < avg_zero,
        "delta snapshots ({avg_delta} B avg) not smaller than absolute ({avg_zero} B avg)"
    );

    // The encoder never met an out-of-range body or refused a begin.
    assert_eq!(ShardStats::get(&stats.encode_range_errors), 0);
    assert_eq!(ShardStats::get(&stats.forced_resyncs), 0);
}

/// Shedding is the designed degradation and it must be **visible**
/// (`reference/NETWORK.md` §9.2.3 · §3). A snapshot that cannot carry every
/// ranked entity drops the tail rather than fragmenting — correct, and until
/// `snap_entities_shed` existed it was the only path in the pipeline by
/// which quality falls under load with nothing recording it.
///
/// Two-sided on purpose, which is the whole point of the test: a counter
/// that only ever goes up proves nothing, because a `bump` on the wrong line
/// would pass a one-sided assert. So the same core shape is driven twice —
/// a set at its ceiling, where the fill must refuse; and sparse, where
/// nothing is offered that does not fit and the counter must not move at
/// all.
///
/// **What "cannot fit" means here changed with the rank band**, and saying
/// so is the point. This scene used to be the clustered shard as it stood:
/// a radius-only AOI marked all 99 peers interesting, and the fill refused
/// the 65th record — so what was measured was the *wire's* record cap, not
/// the 1,100 B budget (49 absolute records measured 671 B at v55 and 720 B
/// at v56, which added the hand; the byte budget would hold ~75). With the
/// interest set now rank-capped it fits its own
/// snapshot by construction, which is the slice's whole claim, and the
/// clustered shard sheds nothing. The reachable worst case left is a set
/// **at the eviction rank** — `AOI_RANK_EXIT` entities plus the client's
/// own, one record over what the wire can name — and that is what is
/// staged.
#[test]
fn the_shed_counter_sees_the_budget_refuse() {
    // The full cap inside one AOI cell, then every interest bit forced on:
    // the state a client reaches when it subscribed while the field was
    // sparse and the field then filled in around it. Staged directly rather
    // than walked in tick by tick, because a staged crowd would be testing
    // the admission order (which `a_rank_boundary_entity_does_not_flap`
    // owns) instead of the counter. `update_interest` evicts it back to
    // `AOI_RANK_EXIT` on the next tick — which is itself the assertion that
    // the rank band's exit side runs at all.
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    core.tick_bare(&stats, |_, _, _| true); // populate `tracked_id`
    let ids: Vec<(usize, u32)> = (0..MAX_PLAYERS)
        .filter(|&w| core.world.players[w].active)
        .map(|w| (w, core.world.players[w].id))
        .collect();
    for c in core.clients.iter_mut() {
        for &(w, id) in &ids {
            if id != c.id {
                c.interest[w] = true;
            }
        }
    }
    // And a herd, forced in the same way: a hundred players are under the
    // 192-body band (wire v121), so the set at the eviction rank needs them.
    herd_in_cluster(&mut core, FORCED_HERD);
    for c in core.clients.iter_mut() {
        c.m_interest[..FORCED_HERD].fill(true);
    }
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    for slot in 0..MAX_PLAYERS {
        assert_eq!(
            interest_of(&core, slot).len(),
            AOI_RANK_EXIT,
            "slot {slot}: the exit rank did not evict the forced set back to \
             the cap"
        );
    }
    let shed = ShardStats::get(&stats.snap_entities_shed);
    assert!(
        shed > 0,
        "the worst-case scene shed nothing — either the fill stopped \
         refusing or the counter is not wired to it"
    );
    // Sanity on the magnitude, not a pinned number: each of the 100 clients
    // is offered a full band and can carry one fewer beside its own body,
    // so four snapshot rounds shed hundreds at minimum. A counter reading 1 would
    // satisfy `> 0` and mean the bump landed inside a branch it should not.
    assert!(
        shed > MAX_PLAYERS as u64,
        "shed {shed} across 4 rounds of {MAX_PLAYERS} clients is too low to \
         be the tail of a refused fill"
    );

    // Sparse: two players 500 m apart — well past the 208 m exit — and no
    // animals, so every client's candidate list is empty and the only
    // record in a snapshot is its own entity. Nothing is offered that does
    // not fit, so nothing may be counted as shed.
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    core.tick_bare(&stats, |_, _, _| true);
    for m in core.world.mobs.m.iter_mut() {
        // The roster is worldgen's, not this test's: an animal that happens
        // to stand near a player is a candidate, and this assertion is about
        // the counter rather than about where the pigs spawned.
        m.alive = false;
    }
    let q = |m: f32| (m / 0.03) as i32;
    for (i, p) in core
        .world
        .players
        .iter_mut()
        .filter(|p| p.active)
        .enumerate()
    {
        p.body.qx = q(700.0 + i as f32 * 500.0);
        p.body.qz = q(700.0);
    }
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    assert_eq!(
        ShardStats::get(&stats.snap_entities_shed),
        0,
        "nothing was offered that did not fit, so nothing may read as shed"
    );
}

/// The three numbers the fill produces, read together: what it was
/// **offered**, what it **carried**, and what it **shed**.
///
/// `snap_entities_shed` alone cannot answer the question a soak is run to
/// answer. A shard reporting a million shed entities is either fine (it
/// offered ten million) or on fire (it offered a million and one), and the
/// counter that separates those two is the denominator. So the fill counts
/// its candidate list and the part of that list it managed to name, and
/// those two plus the existing shed counter are the whole degradation
/// picture at 15 Hz per client.
///
/// Neither new counter includes the client's own entity. It rides every
/// snapshot ahead of the ranked list, is never a candidate, and is not
/// something the budget is allowed to refuse — folding it in would add a
/// constant `snapshots × 1` to both halves and make the carried/offered
/// ratio read better than the fill actually did.
///
/// **The assertion that does the work is the identity
/// `offered == carried + shed`**, and it is here because the three numbers
/// are only comparable if they come from one pass over one list. `core.rs`
/// counts shed once at the end of the fill rather than at the three ways
/// out of the loop, and says why: an entity refused by the budget and then
/// passed over again by the break is one shed entity, not two. Move that
/// accounting into the `Err(WireError::Overflow)` arm and every one-sided
/// assert about shedding still passes — `the_shed_counter_sees_the_budget_
/// refuse` included — while the three counters stop describing the same
/// pass. The identity is the only thing that notices.
///
/// Delta-based on both sides. `clustered_core` ticks four times landing its
/// joins in batches and those ticks encode snapshots, so the absolute
/// counters are not the counts of the rounds this test drives. It also
/// never reconstructs a view, which is how it avoids the reconstruction
/// loop in `test_snapshot_budget` that panics on an entity id it cannot
/// find in `world.players`.
#[test]
fn the_fill_counts_what_it_offered_and_what_it_carried() {
    // (offered, carried, shed) — always read as a triple, because any two
    // of them differenced against a third taken a tick later is a lie.
    fn fill_counters(stats: &ShardStats) -> (u64, u64, u64) {
        (
            ShardStats::get(&stats.snap_candidates),
            ShardStats::get(&stats.snap_entities_sent),
            ShardStats::get(&stats.snap_entities_shed),
        )
    }

    // The budget binding: the full cap in one AOI cell with every interest
    // bit forced on, exactly as the shed counter's own test stages it, so
    // the shed term of the identity is a real number instead of zero.
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    core.tick_bare(&stats, |_, _, _| true); // populate `tracked_id`
    let ids: Vec<(usize, u32)> = (0..MAX_PLAYERS)
        .filter(|&w| core.world.players[w].active)
        .map(|w| (w, core.world.players[w].id))
        .collect();
    for c in core.clients.iter_mut() {
        for &(w, id) in &ids {
            if id != c.id {
                c.interest[w] = true;
            }
        }
    }
    // And a herd, forced in the same way: a hundred players are under the
    // 192-body band (wire v121), so the set at the eviction rank needs them.
    herd_in_cluster(&mut core, FORCED_HERD);
    for c in core.clients.iter_mut() {
        c.m_interest[..FORCED_HERD].fill(true);
    }
    let before = fill_counters(&stats);
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    let after = fill_counters(&stats);
    let (offered, carried, shed) = (after.0 - before.0, after.1 - before.1, after.2 - before.2);

    // Each of the 100 clients is offered its whole rank-capped set on every
    // snapshot of four rounds, so the offered count is in the thousands. A
    // magnitude sanity check, not a pinned number: a counter reading 1 would
    // satisfy `> 0` and mean the bump landed inside a branch.
    assert!(
        offered > MAX_PLAYERS as u64,
        "the clustered worst case offered {offered} candidates across 4 \
         rounds of {MAX_PLAYERS} clients — too few to be a ranked interest \
         list"
    );
    assert!(
        carried > 0,
        "{offered} candidates offered and nothing counted as carried — the \
         carried counter is not wired to the fill"
    );
    assert!(
        shed > 0,
        "the worst-case scene shed nothing, so the identity below is being \
         checked where it cannot fail"
    );
    assert_eq!(
        offered,
        carried + shed,
        "offered {offered} ≠ carried {carried} + shed {shed}: the three \
         counters are not describing the same pass over the same candidate \
         list, so no ratio taken from a soak line means anything"
    );

    // The other end, where the budget never binds: two bodies inside the
    // enter radius and nothing else alive, so the fill is offered exactly
    // one peer per snapshot and carries it. This is what proves the carried
    // counter is not a copy of the offered one taken before the fill ran —
    // there `shed == 0` is load-bearing rather than incidental — and that
    // neither counts the own entity, which is present in every one of these
    // snapshots and must appear in neither number.
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    core.tick_bare(&stats, |_, _, _| true);
    for m in core.world.mobs.m.iter_mut() {
        // `alive = false` on its own is a state the roster undoes: a dead
        // slot hatches again on `respawn_at`, and a pig that walks inside
        // 176 m of the pair is a candidate like any other body. That would
        // make these counts a fact about where this seed put its animals.
        // `u64::MAX` is the off switch — the roster never comes back.
        m.alive = false;
        m.respawn_at = u64::MAX;
    }
    let q = |m: f32| (m / 0.03) as i32;
    for (i, p) in core
        .world
        .players
        .iter_mut()
        .filter(|p| p.active)
        .enumerate()
    {
        p.body.qx = q(700.0 + i as f32 * 100.0);
        p.body.qz = q(700.0);
    }
    let before = fill_counters(&stats);
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    let after = fill_counters(&stats);
    let (offered, carried, shed) = (after.0 - before.0, after.1 - before.1, after.2 - before.2);
    assert!(
        offered > 0,
        "100 m apart is inside the enter radius: each client owes the other \
         as a candidate and nothing was offered"
    );
    assert_eq!(
        carried, offered,
        "one peer per snapshot fits any budget — {carried} of {offered} \
         carried"
    );
    assert_eq!(
        shed, 0,
        "nothing was offered that did not fit, so nothing may read as shed"
    );
}

/// `snap_candidates`, pinned against a count taken from **outside** the
/// fill — the two things the counter block argues for and that the
/// identity above cannot see.
///
/// `offered == carried + shed` is a statement about three numbers agreeing
/// with each other, and three numbers can agree while all three are wrong
/// in the same direction. It is blind in exactly the two directions the
/// comment over the bumps spends its paragraphs on:
///
/// - **The own entity is not a candidate.** Fold it into `offered` and into
///   `carried` at the same time — drop the two `- 1`s together — and the
///   identity still balances, `carried == offered` in the sparse phase
///   still holds, every magnitude assert still passes, and the ratio a soak
///   is run to read is flattered by a constant `snapshots × 1`.
/// - **Where the bumps sit.** `n_cand` is final at the sort, several lines
///   above a `return None` for an own entity the encoder refuses. Count
///   there and a snapshot that never went out is in the denominator.
///
/// One assertion closes both: sum `interest_of` — the flag arrays that *are*
/// the candidate set, and which never contain the client itself — over the
/// snapshots that actually went out, and require the counter to equal that
/// sum. A fold-in makes the counter exceed it by the snapshot count; a bump
/// above the refusal makes it exceed it by the refused client's set.
///
/// `interest_of` is read after each round because the fill ranks the set
/// exactly as `update_interest` left it earlier in that same tick — nothing
/// between the two touches an interest flag. Delta-based on the counter,
/// for `clustered_core`'s four connect-batch ticks.
#[test]
fn the_offered_counter_is_the_interest_set_and_nothing_else() {
    // --- the clustered worst case, where the sets are at the rank cap and
    // the fill is shedding, so the sum is a large number rather than a
    // handful the identity would also have caught.
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    // Admission settles over ticks; a set still walking in would make the
    // sum below a fact about the ramp rather than about the cap.
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    let before = ShardStats::get(&stats.snap_candidates);
    let mut independent = 0u64;
    let mut snapshots = 0u64;
    for _ in 0..4 {
        for (slot, _) in snapshots_only(snapshot_round(&mut core, &stats)) {
            independent += interest_of(&core, slot).len() as u64;
            snapshots += 1;
        }
    }
    let offered = ShardStats::get(&stats.snap_candidates) - before;
    assert_eq!(
        snapshots,
        4 * MAX_PLAYERS as u64,
        "every connected client owes a snapshot on every cadence tick — \
         {snapshots} of them went out over 4 rounds of {MAX_PLAYERS}"
    );
    assert!(
        independent > snapshots,
        "{independent} candidates over {snapshots} snapshots: the sets are \
         one entity each or emptier, and a fold-in of the own entity is a \
         difference of exactly one per snapshot, so this scene could not \
         tell one from a real candidate"
    );
    assert_eq!(
        offered, independent,
        "the fill counted {offered} candidates where the interest sets it \
         ranked held {independent} — `snap_candidates` is counting something \
         other than the set, and the own entity is the near-certain suspect \
         (it rides every snapshot and is never a candidate)"
    );

    // --- the other half: a snapshot that never goes out. `n_cand` is final
    // at the sort and the own entity is encoded after it, so a client whose
    // own body the wire cannot name reaches that `return None` holding a
    // full candidate list — the one case that tells a bump above the return
    // apart from a bump below it.
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    for m in core.world.mobs.m.iter_mut() {
        // `alive = false` alone is undone by `respawn_at`, and a hatched pig
        // is a candidate like any body (`a_near_animal_outranks_a_far_player`
        // pays for this one).
        m.alive = false;
        m.respawn_at = u64::MAX;
    }
    const PEERS: usize = 6;
    for slot in 0..=PEERS {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        core.tick_bare(&stats, |_, _, _| true);
    }
    let q = |m: f32| (m / 0.03) as i32;
    // Slot 0 stands a kilometre up. `POS_Y_BITS`/`POS_Y_BIAS` window the
    // wire's y at 430 m, so `check_ranges` refuses that body and
    // `encode_snapshot` returns None on the own entity — a *sim bug* staged
    // on purpose, which is the only thing that reaches that arm. Its peers
    // stand 3–18 m away in xz, where AOI reads them, and AOI never reads y:
    // slot 0 holds a full interest set right up to the refusal.
    //
    // Re-placed every round because gravity is still running on it. Eight
    // ticks at terminal velocity is ~13 m against 570 m of clearance, so the
    // re-place is belt and braces — and the per-round assert below is what
    // would say so if it were ever not.
    let place = |core: &mut ShardCore| {
        for p in core.world.players.iter_mut() {
            if !p.active {
                continue;
            }
            let Some(slot) = (0..=PEERS).find(|&s| id_of(s) == p.id) else {
                continue;
            };
            p.body.qx = q(900.0 + 3.0 * slot as f32);
            p.body.qz = q(900.0);
            if slot == 0 {
                p.body.qy = q(1000.0);
            }
        }
    };
    let before = ShardStats::get(&stats.snap_candidates);
    let mut independent = 0u64;
    let mut refused = 0u64;
    for round in 0..4 {
        place(&mut core);
        let sent = snapshot_round(&mut core, &stats);
        assert!(
            !sent.iter().any(|(slot, _)| *slot == 0),
            "round {round}: slot 0's snapshot went out, so the encoder is \
             naming a body outside the wire's y window and this half of the \
             test is staged on nothing"
        );
        for (slot, _) in &sent {
            independent += interest_of(&core, *slot).len() as u64;
        }
        refused += interest_of(&core, 0).len() as u64;
    }
    let offered = ShardStats::get(&stats.snap_candidates) - before;
    assert!(
        ShardStats::get(&stats.encode_range_errors) > 0,
        "nothing was refused on range: slot 0 is absent from the sends for \
         some other reason and the refusal arm was never reached"
    );
    assert!(
        refused > 0,
        "the refused client held no candidates, so counting above the \
         `return None` would add nothing here and this assert would pass on \
         a broken fill"
    );
    assert_eq!(
        offered, independent,
        "the fill counted {offered} candidates against {independent} in the \
         sets it actually shipped — the {refused} a refused snapshot ranked \
         and threw away are in the denominator, and every ratio taken off a \
         soak line is that much too kind"
    );
}

/// Wall 4 on the interest set itself. `MAX_SNAPSHOT_ENTITIES` is a
/// per-datagram wire count, and until the rank band existed the interest
/// set was bounded only by a **radius** — so the worst-case scene here, the
/// full shard cap inside one AOI cell, marked all 99 peers interesting on
/// every client and the constant that claims to cap the set was simply
/// false of it.
///
/// Two-sided, for the reason the shed counter's test is: an assert that the
/// count is under the cap passes trivially on a shard where nothing is in
/// range. So the same scene must also prove the cap is what is binding —
/// the set has to be *at* the rank band, not merely under 64.
#[test]
fn the_interest_set_is_capped_at_what_a_snapshot_can_carry() {
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    // The hundred players plus a herd: 249 candidates against a band of 192.
    herd_in_cluster(&mut core, 150);
    // Several rounds: the set is settled by admission over ticks, and a cap
    // that only holds on the first tick is not a cap.
    for _ in 0..6 {
        snapshot_round(&mut core, &stats);
    }
    for slot in 0..MAX_PLAYERS {
        let n = interest_of(&core, slot).len();
        assert!(
            n <= AOI_RANK_EXIT,
            "slot {slot}: {n} entities in the interest set — a tick's \
             snapshot and its overflow carry {AOI_RANK_EXIT}"
        );
        assert!(
            n >= AOI_RANK_ENTER,
            "slot {slot}: only {n} of 249 candidates in range are \
             interesting — the cap bound harder than the rank band says it may"
        );
    }
}

/// The rank band, from the side that made it an operator call: clearing an
/// interest bit is welded to a wire removal, which destroys the client's
/// interpolation history for that entity and rebuilds its mannequin. An
/// entity that keeps crossing a single rank threshold therefore does not
/// merely churn bandwidth — it freezes and respawns a body on every
/// snapshot, at 15 Hz.
///
/// So: a field dense enough for the rank cap to bind, with the two bodies
/// straddling the admission rank **swapping places every round**. Once a
/// body is in the set, nothing here may take it out — it is nowhere near
/// the exit rank, and rank hysteresis is exactly the claim that the
/// admission rank is not also the eviction rank.
#[test]
fn a_rank_boundary_entity_does_not_flap() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    // Two more than the admission rank, so ranks either side of it exist
    // and the two we jitter are the pair that straddles it. A hundred
    // players cannot make 139 ranks (wire v121's band is 192), so the pair
    // are players and every other rank is a still animal (`herd_in_cluster`
    // says why they hold still).
    let n_peers = AOI_RANK_ENTER + 2;
    for slot in 0..3 {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        core.tick_bare(&stats, |_, _, _| true);
    }
    for m in core.world.mobs.m.iter_mut() {
        m.alive = false;
        m.respawn_at = u64::MAX;
    }

    let q = |m: f32| (m / 0.03) as i32;
    // Slot 0's player at the origin of the ranking; every peer on a ray
    // east of it at 20 m + 1 m per rank, so the peer at rank `r` is `r`th
    // nearest and the whole field sits inside the 176 m enter radius.
    let place = |core: &mut ShardCore, swap: bool| {
        let at = |rank: usize| q(1000.0 + 20.0 + rank as f32);
        // The pair straddling the admission rank trade places each round.
        let (a, b) = if swap {
            (AOI_RANK_ENTER + 1, AOI_RANK_ENTER)
        } else {
            (AOI_RANK_ENTER, AOI_RANK_ENTER + 1)
        };
        for p in core.world.players.iter_mut() {
            if !p.active {
                continue;
            }
            p.body.qz = q(1000.0);
            p.body.qx = match (0..3).find(|&s| id_of(s) == p.id) {
                Some(1) => at(a),
                Some(2) => at(b),
                _ => q(1000.0),
            };
        }
        let ranks = (1..=n_peers).filter(|r| *r != AOI_RANK_ENTER && *r != AOI_RANK_ENTER + 1);
        for (slot, rank) in ranks.enumerate() {
            let m = &mut core.world.mobs.m[slot];
            m.alive = true;
            m.body.qx = at(rank);
            m.body.qz = q(1000.0);
        }
    };

    place(&mut core, false);
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    let settled = interest_of(&core, 0);
    assert!(
        settled.len() < n_peers,
        "the field is not dense enough for the rank cap to bind: {} of {} \
         peers interesting",
        settled.len(),
        n_peers
    );

    // Now jitter the boundary pair for a while and watch for a body being
    // taken out of the set.
    let mut swap = true;
    for round in 0..8 {
        place(&mut core, swap);
        swap = !swap;
        snapshot_round(&mut core, &stats);
        let now = interest_of(&core, 0);
        let lost: Vec<u32> = settled.difference(&now).copied().collect();
        assert!(
            lost.is_empty(),
            "round {round}: {lost:?} left slot 0's interest set at the \
             admission rank — a rank threshold that both admits and evicts \
             flaps, and every flap is a destroyed interpolation history"
        );
        assert!(
            now.len() <= AOI_RANK_EXIT,
            "round {round}: {} entities — the eviction rank is the hard cap",
            now.len()
        );
    }
    // Nothing here may cost a resync: the pending-removal set is only
    // touched by an entity actually leaving, and none did.
    assert_eq!(ShardStats::get(&stats.forced_resyncs), 0);
}

/// The band's headline claim, which is the half nothing was watching:
/// players and animals are ranked in **one** field because they compete for
/// the same `MAX_SNAPSHOT_ENTITIES` records. Every other test in this file
/// stands the roster down before it measures anything — twice with a
/// comment saying why — so exempting animals from the rank band entirely
/// left all five green. A rule whose case never runs is a mood, whatever
/// the constant is called.
///
/// Driven from both sides of the joint field, because "one field" is two
/// claims and each fails on its own line:
///
/// **Displacement.** Twenty peers stand at 152–171 m — inside the 176 m
/// enter radius, subscribed, and well under the rank cap while the roster
/// is down. Then sixty-four animals walk in at 30–93 m. No player moved
/// and no radius changed, so the only thing that can take a far peer out
/// of the set is animals holding the ranks. The peer at 12 m stays: rank
/// is distance, and it is still the nearest candidate on the shard.
///
/// **The converse.** Forty-nine peers inside 58 m fill the rank first, and
/// then the whole roster parks at 140–172 m — still inside the enter
/// radius, so a radius-only AOI would carry every animal. None may enter.
/// The exemption is refused in both directions or it is not one field.
///
/// Two things this is careful about, both learned rather than guessed:
///
/// - A dead slot hatches again on `respawn_at`, so the phases that need an
///   empty roster set `respawn_at = u64::MAX` and not merely
///   `alive = false`. Otherwise which pigs are standing is a fact about
///   the seed and the tick count, and the test starts flaking a month
///   later for a reason nobody will connect to this line.
/// - It never reconstructs a `ClientView`. `test_snapshot_budget`'s
///   reconstruction loop looks every id in a view up in `world.players`
///   and panics when it cannot find one, so a live animal reads there as a
///   snapshot bug. This reads the interest flags instead, which is where
///   the ranking decision actually lands.
#[test]
fn a_near_animal_outranks_a_far_player() {
    // The herd: every animal slot but one (wire v121's band is 192, so the
    // displacement needs nearly the whole roster between the near peer and
    // the far ones), and the converse's far herd.
    const HERD: usize = sim_core::turret::TURRET_SLOT0 - 1;
    const FAR_HERD: usize = 64;
    /// Planar distance² in cm², the AOI convention (`core.rs`: 3 cm quanta
    /// widened into centimetres, in i64). Here to prove the scene rather
    /// than to re-check the server's arithmetic — "the far peer is not in
    /// the set" means nothing unless the far peer was in range to begin
    /// with.
    fn d2_cm(a: (i32, i32), b: (i32, i32)) -> i64 {
        let dx = (a.0 - b.0) as i64 * 3;
        let dz = (a.1 - b.1) as i64 * 3;
        dx * dx + dz * dz
    }
    let pos_of = |core: &ShardCore, id: u32| -> (i32, i32) {
        let p = core
            .world
            .players
            .iter()
            .find(|p| p.active && p.id == id)
            .expect("staged player is in the world");
        (p.body.qx, p.body.qz)
    };
    let q = |m: f32| (m / 0.03) as i32;

    // --- displacement: the herd walks in and the far peers lose the ranks.
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    for m in core.world.mobs.m.iter_mut() {
        // Down for the staging phase and unable to hatch back into it.
        m.alive = false;
        m.respawn_at = u64::MAX;
    }
    const FAR: usize = 20;
    let n_ray = 2 + FAR;
    for slot in 0..n_ray {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        core.tick_bare(&stats, |_, _, _| true);
    }
    // Slot 0 observes from the origin of the ranking; slot 1 at 12 m, nearer
    // than anything this scene will ever contain; the other twenty at
    // 152–171 m, inside the enter radius by 5 m at worst. `herd` stands the
    // roster up on the same ray at 30–93 m — every animal nearer than every
    // far peer and farther than the near one, so the joint order is the one
    // the doc comment describes and not an accident of where the pigs were
    // born.
    let place_ray = |core: &mut ShardCore, herd: bool| {
        for p in core.world.players.iter_mut() {
            if !p.active {
                continue;
            }
            p.body.qz = q(1000.0);
            let Some(slot) = (0..n_ray).find(|&s| id_of(s) == p.id) else {
                continue;
            };
            p.body.qx = match slot {
                0 => q(1000.0),
                1 => q(1012.0),
                s => q(1150.0 + s as f32),
            };
        }
        for (s, m) in core.world.mobs.m.iter_mut().enumerate() {
            m.alive = herd && s < HERD;
            if !m.alive {
                continue;
            }
            // 30–141 m, 0.6 m apart: every animal nearer than every far peer.
            m.body.qx = q(1030.0 + s as f32 * 0.6);
            m.body.qz = q(1000.0);
            // Home moves with the body: the leash pulls a grazing pig back
            // to where the scene put it instead of across the island.
            m.home_qx = m.body.qx;
            m.home_qz = m.body.qz;
        }
    };
    for _ in 0..4 {
        place_ray(&mut core, false);
        snapshot_round(&mut core, &stats);
    }
    let peers: std::collections::BTreeSet<u32> = (1..n_ray).map(id_of).collect();
    assert_eq!(
        interest_of(&core, 0),
        peers,
        "with the roster down, {} peers is under the admission rank and every \
         one of them is inside the enter radius — the set is all of them or \
         the scene is not staged",
        n_ray - 1
    );

    for _ in 0..4 {
        place_ray(&mut core, true);
        snapshot_round(&mut core, &stats);
    }
    let set = interest_of(&core, 0);
    let own = pos_of(&core, id_of(0));
    let mobs_in = (0..MAX_MOBS)
        .filter(|&s| set.contains(&sim_core::mob::mob_id(s)))
        .count();
    // The near peer and the herd hold ranks 1 to 1 + HERD, so of the far
    // peers only those inside the exit rank may stay — the nearest few — and
    // the rest are evicted by animals.
    let kept = AOI_RANK_EXIT - 1 - HERD;
    for slot in 2..n_ray {
        let id = id_of(slot);
        assert!(
            d2_cm(pos_of(&core, id), own) <= AOI_ENTER_CM * AOI_ENTER_CM,
            "peer {id} is outside the enter radius, so the assert below would \
             pass on the distance band alone"
        );
        assert_eq!(
            set.contains(&id),
            slot < 2 + kept,
            "peer {id} (rank {}) against {HERD} nearer animals — they are not \
             competing for the same {AOI_RANK_EXIT} ranks, so the rank cap is \
             a cap on players only",
            HERD + slot
        );
    }
    assert!(
        set.contains(&id_of(1)),
        "the nearest candidate on the shard was evicted: the herd takes the \
         ranks behind it, not the one in front of it"
    );
    assert!(
        mobs_in >= AOI_RANK_ENTER - 1,
        "only {mobs_in} animals in the set — the far peers left it for some \
         reason other than the herd taking their ranks"
    );
    assert!(
        set.len() <= AOI_RANK_EXIT,
        "{} entities in the joint field — the eviction rank is the hard cap \
         over both kinds",
        set.len()
    );

    // --- the converse: the animals are the ones out of rank, and get no
    // exemption for being animals.
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    for m in core.world.mobs.m.iter_mut() {
        m.alive = false;
        m.respawn_at = u64::MAX;
    }
    // A hundred players and enough animals beside them to fill the
    // admission rank exactly before the far herd stands up: a hundred
    // players alone cannot (wire v121's enter rank is 137).
    const PEERS: usize = 100;
    let near_herd = AOI_RANK_ENTER - (PEERS - 1);
    for slot in 0..PEERS {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        if (slot + 1) % 32 == 0 || slot + 1 == PEERS {
            core.tick_bare(&stats, |_, _, _| true);
        }
    }
    let place_dense = |core: &mut ShardCore, herd: bool| {
        for p in core.world.players.iter_mut() {
            if !p.active {
                continue;
            }
            p.body.qz = q(1000.0);
            let Some(slot) = (0..PEERS).find(|&s| id_of(s) == p.id) else {
                continue;
            };
            p.body.qx = if slot == 0 {
                q(1000.0)
            } else {
                q(1010.0 + slot as f32)
            };
        }
        for (s, m) in core.world.mobs.m.iter_mut().enumerate() {
            m.alive = s < near_herd || (herd && s < near_herd + FAR_HERD);
            if !m.alive {
                continue;
            }
            m.body.qx = if s < near_herd {
                // 110–147 m: past every player, ahead of the far herd.
                q(1110.0 + s as f32)
            } else {
                // 150–172 m: past every peer and the near herd in the
                // ranking, inside the enter radius by 4 m at worst.
                q(1150.0 + (s - near_herd) as f32 * 0.35)
            };
            m.body.qz = q(1000.0);
            m.home_qx = m.body.qx;
            m.home_qz = m.body.qz;
        }
    };
    for _ in 0..4 {
        place_dense(&mut core, false);
        snapshot_round(&mut core, &stats);
    }
    assert_eq!(
        interest_of(&core, 0).len(),
        AOI_RANK_ENTER,
        "the peers and the near herd must fill the admission rank before the \
         far herd stands up, or nothing is refusing the animals"
    );

    for _ in 0..4 {
        place_dense(&mut core, true);
        snapshot_round(&mut core, &stats);
    }
    let set = interest_of(&core, 0);
    let own = pos_of(&core, id_of(0));
    for s in near_herd..near_herd + FAR_HERD {
        let m = &core.world.mobs.m[s];
        assert!(
            m.alive && d2_cm((m.body.qx, m.body.qz), own) <= AOI_ENTER_CM * AOI_ENTER_CM,
            "animal {s} is not standing inside the enter radius, so the \
             assert below would pass on the distance band alone"
        );
        assert!(
            !set.contains(&sim_core::mob::mob_id(s)),
            "animal {s} entered a field already full of nearer players — the \
             rank band admits animals where it refuses players, and the set \
             is {} entities against a band of {AOI_RANK_EXIT}",
            set.len()
        );
    }
    assert!(
        set.len() >= AOI_RANK_ENTER && set.len() <= AOI_RANK_EXIT,
        "{} entities — the players' own field went slack while the animals \
         were being refused",
        set.len()
    );
}

/// AOI hysteresis (DESIGN.md §5.5): enter under 176 m, leave over 208 m,
/// and the band between flaps neither way. Structural, two players.
#[test]
fn test_aoi_hysteresis() {
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SEED));
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    core.tick_bare(&stats, |_, _, _| true);

    let q = |m: f32| (m / 0.03) as i32;
    let place = |core: &mut ShardCore, x0: f32, x1: f32| {
        for p in core.world.players.iter_mut() {
            if !p.active {
                continue;
            }
            p.body.qz = q(1000.0);
            p.body.qx = if p.id == id_of(0) { q(x0) } else { q(x1) };
        }
    };
    let saw_peer = |sent: &[(usize, Vec<u8>)]| {
        let bytes = &sent.iter().find(|(s, _)| *s == 0).expect("slot 0 sent").1;
        let snap = protocol::decode_snapshot(bytes, &[]).expect("zero-state decodes");
        snap.entities().iter().any(|e| e.id == id_of(1))
    };

    // 190 m apart: outside enter radius, never subscribed.
    place(&mut core, 1000.0, 1190.0);
    let sent = snapshot_round(&mut core, &stats);
    assert!(!saw_peer(&sent), "190 m: must not enter");

    // 170 m: inside enter radius — subscribed.
    place(&mut core, 1000.0, 1170.0);
    let sent = snapshot_round(&mut core, &stats);
    assert!(saw_peer(&sent), "170 m: must enter");

    // Back to 190 m: inside the hysteresis band — stays subscribed.
    place(&mut core, 1000.0, 1190.0);
    let sent = snapshot_round(&mut core, &stats);
    assert!(saw_peer(&sent), "190 m after enter: hysteresis holds");

    // 215 m: past exit — unsubscribed.
    place(&mut core, 1000.0, 1215.0);
    let sent = snapshot_round(&mut core, &stats);
    assert!(!saw_peer(&sent), "215 m: must leave");
}

/// **Rock hides what is under it.** One body on the court over a lab and one
/// in its hall, eight metres apart: neither is in the other's set, nor is the
/// hall's dweller in the upper one's. At the stair's foot the lower one is in
/// sight again; back in the hall it leaves through the removals, which is the
/// only way out of a client's world.
#[test]
fn a_body_down_a_lab_is_not_sent_to_the_island_over_it() {
    use sim_core::{lab, landmark, mob};
    const SHIPPED: u64 = 20_260_731;
    let stats = ShardStats::default();
    let mut core = Box::new(ShardCore::new(SHIPPED));
    assert!(core.connect(0, id_of(0)));
    assert!(core.connect(1, id_of(1)));
    core.tick_bare(&stats, |_, _, _| true);
    let m = *lab::host(&core.world.haven.marks, 0).expect("the first lab");
    let body = |lx: f32, ly: f32, lz: f32| {
        let (x, z) = landmark::to_world(&m, lx, lz);
        let mut b = sim_core::movement::Body::at(SHIPPED, &sim_core::terrain::haven(SHIPPED), x, z);
        b.qy = sim_core::movement::quant_y(m.y + ly);
        b
    };
    let (court, hall) = (body(-2.0, 0.06, -4.0), body(2.0, lab::FLOOR_Y, -4.0));
    // The strip of court by the blockhouse's back wall, over the stair's foot.
    let strip = body(5.0, 0.06, -8.2);
    let stair = body(lab::LABS[0].door.0, -7.0, lab::LABS[0].door.1 + 9.0);
    let dweller = mob::LAB_SLOT0;
    let mut sees = |upper: sim_core::movement::Body, lower: sim_core::movement::Body| {
        for _ in 0..4 {
            for p in core.world.players.iter_mut().filter(|p| p.active) {
                p.body = if p.id == id_of(0) { upper } else { lower };
            }
            let d = &mut core.world.mobs.m[dweller];
            (d.alive, d.body) = (true, hall);
            core.tick_bare(&stats, |_, _, _| true);
        }
        let owed = core.clients[0].pending().contains(&id_of(1));
        (interest_of(&core, 0), interest_of(&core, 1), owed)
    };
    let beast = mob::mob_id(dweller);

    for over in [court, strip] {
        let (up, down, _) = sees(over, hall);
        assert!(!up.contains(&id_of(1)), "sent to the court through the lid");
        assert!(!up.contains(&beast), "the dweller sent to the court");
        assert!(!down.contains(&id_of(0)), "the court sent to the hall");
        assert!(down.contains(&beast), "nothing is sent in the hall");
    }

    let (up, down, _) = sees(court, stair);
    assert!(up.contains(&id_of(1)) && down.contains(&id_of(0)));
    assert!(down.contains(&beast), "the stair does not see the hall");

    let (up, _, owed) = sees(court, hall);
    assert!(!up.contains(&id_of(1)));
    assert!(owed, "gone from the set and never removed");
}

/// The rank band's two thresholds are **selected**, not sorted for
/// (`core.rs` pass 2, 2026-08-11): `select_nth_unstable` over the present
/// candidates replaced a full sort of the whole packed index, because that
/// sort was the largest single item in the shard profile. This is the gate
/// on it, and it is a gate on the *rule* rather than on the code — it
/// re-derives the true ordering here, with a full sort, from the same
/// positions the server ranked, and requires the interest set to be exactly
/// the `AOI_RANK_ENTER` nearest.
///
/// **Both** thresholds, which is what makes it a gate and not a spot check:
/// the enter rank says every candidate below it is in the set, the exit
/// rank says nothing at or above it is, and the two are the two selections.
/// Equality with the 45 nearest is deliberately *not* asserted — the herd
/// happens after the joins land, so bodies admitted at their spawn
/// positions are still held by hysteresis, and that is the band working
/// rather than the ordering failing. What cannot be true either way is a
/// near candidate outside the set or a far one inside it.
///
/// Two ways for the selection to fail and be caught here: take the wrong
/// order statistic, and the admitted set is the wrong size at the wrong
/// distance; drop the absent-padding argument, and a slot with no body in
/// it ranks ahead of a real one, which shows up as a near candidate the
/// enter threshold refused.
#[test]
fn the_rank_band_agrees_with_a_full_sort_of_the_same_field() {
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    // A hundred players cannot make the admission rank bind (137 since wire
    // v121), so a still herd stands among them. No content is baked here,
    // so no roster slot is homed and none steps (`mob.rs`). Asserted rather
    // than assumed: one wandering animal would re-rank the field between
    // the settle and the check, and the failure would read as an ordering
    // bug.
    herd_in_cluster(&mut core, 150);
    assert!(
        core.world.mobs.m.iter().all(|m| !m.homed),
        "a homed animal makes this scene non-static — the rank would move \
         under the check and this test would be measuring the roster"
    );
    for _ in 0..6 {
        snapshot_round(&mut core, &stats);
    }

    for slot in 0..MAX_PLAYERS {
        let me = core.world.players[core.clients[slot].own_wslot].body;
        let own_id = core.clients[slot].id;
        // The true order under the server's own key: planar centimetres
        // squared, ties broken by the packed candidate index.
        let key = |b: sim_core::movement::Body| {
            let dx = (b.qx - me.qx) as i64 * 3;
            let dz = (b.qz - me.qz) as i64 * 3;
            dx * dx + dz * dz
        };
        // Players and animals in one field, packed the server's way: a
        // world slot, then `MAX_PLAYERS` + the roster slot.
        let mut field: Vec<(i64, u16, u32)> = (0..MAX_PLAYERS)
            .filter(|&w| core.world.players[w].active && core.world.players[w].id != own_id)
            .map(|w| {
                let p = &core.world.players[w];
                (key(p.body), w as u16, p.id)
            })
            .chain(
                (0..MAX_MOBS)
                    .filter(|&m| core.world.mobs.m[m].alive)
                    .map(|m| {
                        (
                            key(core.world.mobs.m[m].body),
                            (MAX_PLAYERS + m) as u16,
                            sim_core::mob::mob_id(m),
                        )
                    }),
            )
            .collect();
        assert!(
            field.len() > AOI_RANK_EXIT,
            "slot {slot}: {} candidates cannot make either rank bind",
            field.len()
        );
        field.sort_unstable();
        let ids = |n: usize| -> std::collections::BTreeSet<u32> {
            field.iter().take(n).map(|&(_, _, id)| id).collect()
        };
        let got = interest_of(&core, slot);
        let admits = ids(AOI_RANK_ENTER);
        let holds = ids(AOI_RANK_EXIT);
        let missed: Vec<u32> = admits.difference(&got).copied().collect();
        assert!(
            missed.is_empty(),
            "slot {slot}: candidates {missed:?} rank inside AOI_RANK_ENTER \
             ({AOI_RANK_ENTER}) by a full sort of the same field and are NOT \
             in the interest set — the enter threshold is not the \
             {AOI_RANK_ENTER}th smallest key"
        );
        let kept: Vec<u32> = got.difference(&holds).copied().collect();
        assert!(
            kept.is_empty(),
            "slot {slot}: candidates {kept:?} rank at or past AOI_RANK_EXIT \
             ({AOI_RANK_EXIT}) by a full sort of the same field and are still \
             in the interest set — the exit threshold is not the \
             {AOI_RANK_EXIT}th smallest key"
        );
        assert!(
            got.len() <= AOI_RANK_EXIT,
            "slot {slot}: {} entities in the interest set — the exit rank \
             bounds it at {AOI_RANK_EXIT}",
            got.len()
        );
    }
}

// ---------------------------------------------------------------------------
// The event lane's fan-out. `test_snapshot_budget` above bounds what the
// *snapshot* lane costs a clustered shard; nothing bounded what the **event**
// lane costs a dispersed one, and `EV_SWING` was the arm that showed it: a
// broadcast to `0..MAX_PLAYERS` with no filter, for a fact whose entire
// meaning is "this body's arm moved" — which a client that cannot see the
// body throws away silently (`client-core/src/core.rs`: the id is stored
// unvalidated and both readers iterate *bodies*, so an unmatchable swing
// matches nothing).
//
// These four gates hold the filter from both ends, and the split is the
// point: the **clustered** fixture proves it does not over-filter, and the
// **sparse** one proves it filters at all. A correctness-only suite here
// would be satisfied by a filter that never fires, which is the
// `client/tests/water_carry.rs` lesson written into a different lane.
// ---------------------------------------------------------------------------

/// Sparse grid pitch. Comfortably past `AOI_EXIT_CM` (208 m) rather than
/// barely past it: 100 bodies cannot be mutually un-interested on a 2048 m
/// island — that is the hexagonal packing limit almost exactly — so this
/// fixture trades population for a margin no tick can erode, and
/// `sparse_core` asserts the resulting interest sets are empty rather than
/// trusting the arithmetic.
const SPARSE_PITCH_M: f32 = 320.0;
const SPARSE_SIDE: usize = 6;
const SPARSE_N: usize = SPARSE_SIDE * SPARSE_SIDE;

/// A core with `SPARSE_N` connections whose bodies are far enough apart that
/// no two are ever in each other's class-D interest.
fn sparse_core(stats: &ShardStats) -> Box<ShardCore> {
    assert!(
        (SPARSE_PITCH_M as i64) * 100 > AOI_EXIT_CM,
        "the pitch must exceed the leave radius or this fixture measures nothing"
    );
    let mut core = Box::new(ShardCore::new(SEED));
    for slot in 0..SPARSE_N {
        assert!(core.connect(slot, id_of(slot)), "connect {slot}");
        if (slot + 1) % 32 == 0 || slot + 1 == SPARSE_N {
            core.tick_bare(stats, |_, _, _| true);
        }
    }
    for (i, p) in core.world.players.iter_mut().enumerate() {
        if !p.active {
            continue;
        }
        p.body.qx = ((224.0 + (i % SPARSE_SIDE) as f32 * SPARSE_PITCH_M) / 0.03) as i32;
        p.body.qz = ((224.0 + (i / SPARSE_SIDE) as f32 * SPARSE_PITCH_M) / 0.03) as i32;
    }
    settle_interest(&mut core, stats);
    for slot in 0..SPARSE_N {
        let seen: BTreeSet<u32> = interest_of(&core, slot)
            .into_iter()
            .filter(|id| (0..SPARSE_N).any(|s| id_of(s) == *id))
            .collect();
        assert!(
            seen.is_empty(),
            "slot {slot} can see {seen:?} — the sparse fixture is not sparse, \
             so anything it measures about filtering is measuring nothing"
        );
    }
    core
}

/// Run the interest bands to a fixed point against whatever positions were
/// just written into the world.
///
/// `clustered_core` and `sparse_core` both poke `body.qx/qz` directly and
/// neither ticks afterwards, so on the tick they return, `interest` still
/// describes the spawn positions. `test_snapshot_budget` never noticed
/// because its first act is twelve snapshot rounds; a gate that reads the
/// arrays immediately gets 12 of 99 and a false story about the bands.
/// Found by `the_filter_buys_nothing_on_a_clustered_shard` failing on its
/// own fixture.
fn settle_interest(core: &mut ShardCore, stats: &ShardStats) {
    for _ in 0..8 {
        core.tick_bare(stats, |_, _, _| true);
    }
}

/// Hold `BTN_PRIMARY` on each of `slots` for one tick of input, aiming at
/// `pitch`.
///
/// **Pitch is explicit because the default is not level.** `InputFrame::
/// default()` is pitch 0, and the wire's pitch 0 is straight *down*
/// (`pitch_lut`: `ch` 0, `sv` −1); level is 128. A fixture that leaves it
/// defaulted fires every shot into the ground at the shooter's own feet,
/// which is a perfectly good routing test and a useless combat one — and
/// it looks identical in the event counts until you go looking.
fn press_primary(core: &mut ShardCore, slots: &[usize], seq: &mut u16, pitch: u8) {
    for &slot in slots {
        let mut dg = InputDatagram::new(0, 0, 4);
        dg.push(InputFrame {
            seq: *seq,
            buttons: BTN_PRIMARY,
            pitch,
            ..InputFrame::default()
        })
        .expect("one frame fits");
        core.push_input(slot, &dg);
    }
    *seq = seq.wrapping_add(1);
}

/// One tick, returning the `(slot, swinger)` pairs the event lane carried.
/// Every other lane is accepted and dropped — this is the event-lane twin
/// of `snapshot_round`, which drops everything that is not a snapshot.
/// [`swing_round`], plus how many Event-lane frames the round put on the wire
/// in total — swings and everything else.
///
/// The filter's skip counter does not know what an event MEANS: it bumps once
/// per connection that did not get a frame, whatever that frame was. So a
/// claim of the form "skips = swings x (N-1)" is only true while a swing is
/// the only thing announced, and `the_swing_filter_counts_what_it_skipped`
/// said so in a comment ("a level swing on an empty grid reaches nothing").
/// World structure v1 put ground inside one swinger's ray and the round
/// started carrying two `Impact` frames as well — 2,590 skips against the
/// 2,520 the swings alone owed, which is the fixture's premise failing and
/// not the filter. Counting frames is the claim that was always meant.
fn swing_round_frames(core: &mut ShardCore, stats: &ShardStats) -> (Vec<(usize, u32)>, usize) {
    let mut ev: Vec<(usize, Vec<u8>)> = Vec::new();
    core.tick_bare(stats, |lane, slot, bytes| {
        if lane == Lane::Event {
            ev.push((slot, bytes.to_vec()));
        }
        true
    });
    let swings = ev
        .iter()
        .filter_map(|(slot, bytes)| match protocol::decode_event(bytes) {
            Ok(protocol::EventMsg::Swing { swinger }) => Some((*slot, swinger)),
            _ => None,
        })
        .collect();
    (swings, ev.len())
}

fn swing_round(core: &mut ShardCore, stats: &ShardStats) -> Vec<(usize, u32)> {
    let mut ev: Vec<(usize, Vec<u8>)> = Vec::new();
    core.tick_bare(stats, |lane, slot, bytes| {
        if lane == Lane::Event {
            ev.push((slot, bytes.to_vec()));
        }
        true
    });
    ev.iter()
        .filter_map(|(slot, bytes)| match protocol::decode_event(bytes) {
            Ok(protocol::EventMsg::Swing { swinger }) => Some((*slot, swinger)),
            _ => None,
        })
        .collect()
}

/// **A swing nobody can see costs one message, not one per connection.**
///
/// The effect gate. Correctness assertions alone are satisfied by a filter
/// that never fires; this one fails the moment the filter is deleted,
/// because the fan-out goes from 1 to `SPARSE_N` per swing.
///
/// Mutant: delete the `body_event_visible` guard in the `EV_SWING` arm →
/// every swing reaches all 36 → red on the stranger assertion.
#[test]
fn a_swing_nobody_can_see_costs_one_message() {
    let stats = ShardStats::default();
    let mut core = sparse_core(&stats);
    let mut seq = 1u16;
    let mut swings: Vec<(usize, u32)> = Vec::new();
    let all: Vec<usize> = (0..SPARSE_N).collect();
    for _ in 0..SWING_INTERVAL_TICKS + 4 {
        press_primary(&mut core, &all, &mut seq, 0);
        swings.extend(swing_round(&mut core, &stats));
    }

    assert!(
        !swings.is_empty(),
        "nobody swung at all — the fixture never reached the cadence gate, \
         so the filter below is being asserted over an empty set"
    );
    let strangers: Vec<(usize, u32)> = swings
        .iter()
        .copied()
        .filter(|(slot, swinger)| id_of(*slot) != *swinger)
        .collect();
    assert!(
        strangers.is_empty(),
        "{} of {} swing frames went to a client that cannot see the body \
         that swung — e.g. {:?}. On a dispersed shard that is the whole \
         fan-out, and the client discards every one of them.",
        strangers.len(),
        swings.len(),
        &strangers[..strangers.len().min(4)]
    );
}

/// **The filter counts what it skipped**, once per connection and not once
/// per event.
///
/// Mutants: skip without bumping (0 vs positive), bump without skipping
/// (the gate above goes red instead), or bump once per event rather than
/// per client (`n` vs `n × (SPARSE_N − 1)`).
#[test]
fn the_swing_filter_counts_what_it_skipped() {
    let stats = ShardStats::default();
    let mut core = sparse_core(&stats);
    let before = ShardStats::get(&stats.ev_interest_skipped);
    let mut seq = 1u16;
    let mut swings: Vec<(usize, u32)> = Vec::new();
    let mut frames = 0usize;
    let all: Vec<usize> = (0..SPARSE_N).collect();
    for _ in 0..SWING_INTERVAL_TICKS + 4 {
        // Level, and the arithmetic below is why. A swing is a ray since
        // melee aim v1 (2026-09-05), so pitch 0 drives it into the ground
        // at the swinger's own feet — which lands an `EV_IMPACT` mark
        // beside every `EV_SWING`, and this gate's whole claim is that a
        // frame on the wire costs a skip at every other connection. A level
        // swing on mostly empty ground reaches nothing and announces only
        // itself — mostly, and `swing_round_frames` is why that word is
        // there.
        press_primary(&mut core, &all, &mut seq, PITCH_LEVEL);
        let (round, n) = swing_round_frames(&mut core, &stats);
        swings.extend(round);
        frames += n;
    }
    let skipped = ShardStats::get(&stats.ev_interest_skipped) - before;

    assert!(!swings.is_empty(), "nothing swung");
    // Under the filter each event frame reaches exactly the one connection
    // that can see it, so every frame owed a skip to every OTHER connection.
    // Counted over frames rather than over swings: the skip counter cannot
    // tell a swing from an impact, so neither may the arithmetic — see
    // `swing_round_frames`.
    assert_eq!(
        skipped,
        frames as u64 * (SPARSE_N as u64 - 1),
        "{frames} event frames ({} of them swings) should have skipped {} \
         connections each",
        swings.len(),
        SPARSE_N - 1
    );
}

/// **A swing reaches exactly the clients that can see the body, and the
/// hand that swung.**
///
/// The correctness end, on the fixture where the filter is *least* of a
/// no-op it can be: 100 bodies in a 60 m square are all inside each other's
/// 176 m enter radius, so the distance band admits everyone and only the
/// **rank** band (`AOI_RANK_ENTER` 45 / `AOI_RANK_EXIT` 64) trims the set.
/// The recipients must be that trimmed set exactly — read here off the
/// interest arrays by a different route (`interest_of`) than the filter
/// reads them, because a test that asks the code under test what the answer
/// is has asked nothing.
///
/// Mutants: filter on `m_interest` (the mob array) → recipients collapse;
/// invert the predicate → the complement appears; drop the own-copy
/// pass-through → slot 0 vanishes from its own swing.
#[test]
fn a_swing_reaches_exactly_the_clients_that_can_see_it() {
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    settle_interest(&mut core, &stats);
    let mut seq = 1u16;
    let mut got: Vec<usize> = Vec::new();
    for _ in 0..SWING_INTERVAL_TICKS + 4 {
        press_primary(&mut core, &[0], &mut seq, 0);
        let round = swing_round(&mut core, &stats);
        if !round.is_empty() {
            for (slot, swinger) in &round {
                assert_eq!(*swinger, id_of(0), "only slot 0 was told to swing");
                got.push(*slot);
            }
            break; // one tick's audience, against that tick's interest
        }
    }
    assert!(!got.is_empty(), "slot 0 never swung");

    let actual: BTreeSet<usize> = got.into_iter().collect();
    let mut expected: BTreeSet<usize> = (0..MAX_PLAYERS)
        .filter(|&slot| interest_of(&core, slot).contains(&id_of(0)))
        .collect();
    expected.insert(0); // the swinger's own copy

    assert!(
        actual.len() > 1,
        "only the swinger heard it — the filter ate a clustered shard, \
         which is the case it must never touch"
    );
    assert!(
        actual.contains(&0),
        "the swinger was not told about its own arm: `interest[own]` is \
         false by construction, so a filter without the own-copy \
         pass-through drops it silently"
    );
    assert_eq!(
        actual, expected,
        "the audience is not the interest set — left is who got the swing, \
         right is who can see the body"
    );
}

/// **A connection whose body is not in the world still hears the shard.**
///
/// The fail-open, and it is here because the mutant survived without it:
/// deleting `!self.interest_settled(slot) ||` from `body_event_visible`
/// left all thirteen other gates green. `update_interest` *returns* before
/// pass 1 for a connection whose body it cannot find, without touching
/// `interest`, so that array is not "empty", it is **unmeasured** — and a
/// filter that reads it anyway reads "interested in nobody" and mutes the
/// connection for as long as the state lasts.
///
/// **The state is constructed here, and that is worth saying plainly.**
/// The obvious route — queue more joins than one tick can land — does not
/// reach it: `MAX_COMMANDS_PER_TICK` is 256 against a 100-slot world, so
/// every queued `Join` drains in the same `world.tick` that precedes
/// `update_interest`, and this test asserted the opposite until it was
/// run. What does reach it in production is a connection outliving its
/// body in the world — the window two-phase eviction opens (`slots_short`)
/// and the one a sleeper-occupied slot table will open when a join has to
/// wait for a seat. Neither is cheap to stand up in this fixture, so the
/// body is removed directly, which is the same poke the fixtures above use
/// on `body.qx`. What is gated is the routing decision, honestly; what is
/// **not** gated is that any caller ever produces this state.
///
/// Mutant: drop the `interest_settled` disjunct → the bodyless connection
/// is filtered out of a swing it is owed → red.
#[test]
fn a_connection_whose_body_is_gone_still_hears_the_shard() {
    let stats = ShardStats::default();
    let mut core = sparse_core(&stats);
    // Slot 1 keeps its connection and loses its body.
    let gone = 1usize;
    let w = core
        .world
        .players
        .iter()
        .position(|p| p.active && p.id == id_of(gone))
        .expect("slot 1 has a body to remove");
    core.world.players[w].active = false;
    assert!(
        core.clients[gone].connected,
        "the connection must outlive the body or this tests nothing"
    );

    let mut seq = 1u16;
    press_primary(&mut core, &[0], &mut seq, 0);
    let round = swing_round(&mut core, &stats);
    let got: BTreeSet<usize> = round.iter().map(|(slot, _)| *slot).collect();

    assert!(
        got.contains(&0),
        "slot 0 never swung, so nothing was routed at all"
    );
    assert!(
        got.contains(&gone),
        "a connection whose interest was never measured was filtered out \
         of the shard's events — it is sparse, so its `interest` array is \
         all false, and reading that as a verdict mutes it"
    );
}

/// **The clustered shard is exactly where the filter buys nothing**, and
/// this pins that honestly rather than letting the commit imply otherwise.
///
/// Fighters are co-located by construction, so every one of them is inside
/// everyone else's enter radius and the only trimming is the rank band.
/// The recorded consequence: post-filter peak fan-in per client is
/// `AOI_RANK_EXIT` **per broadcast arm**, and `EVENT_RING_CAP` is sized as
/// exactly that band times the number of such arms. If a later pass widens
/// the rank band, or bumps `BODY_BROADCAST_ARMS` without resizing the ring,
/// this goes red — the ring would then be smaller than its own worst case
/// with nothing saying so.
///
/// ⚠ **The other direction — an arm added and never counted — is NOT this
/// assertion's, and believing it was is what failed pass
/// `20260829-153230-02`.** Nothing here reads `core.rs`, so a third arm
/// silently leaves `BODY_BROADCAST_ARMS` at 2 and every term of this
/// equality unchanged. `every_body_broadcast_arm_is_counted` below is the
/// gate for that half, and the two are a chain: the scrape holds the count
/// against the source, this holds the ring against the count.
///
/// ⚠ **And it was `assert_eq!(AOI_RANK_EXIT, EVENT_RING_CAP)` until wire
/// v54, then briefly a tautology.** For one commit `EVENT_RING_CAP` was
/// *defined* as `BODY_BROADCAST_ARMS * AOI_RANK_EXIT` while this line
/// asserted that product, so it read `X == X` and passed for every value of
/// both terms — including the two failures its own doc named. The cap is an
/// authored literal again (`limits.rs`), which is the whole of what makes
/// this an assertion rather than a restatement. Do not re-derive it.
#[test]
fn the_filter_buys_nothing_on_a_clustered_shard() {
    assert_eq!(
        AOI_RANK_EXIT * sim_core::limits::BODY_BROADCAST_ARMS,
        sim_core::limits::EVENT_RING_CAP,
        "the post-filter fan-in bound and the ring that receives it have \
         drifted apart; whichever is now smaller is the real cap and \
         `limits.rs` should say so"
    );
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    settle_interest(&mut core, &stats);
    let seen = interest_of(&core, 0);
    let players = seen
        .iter()
        .filter(|id| (0..MAX_PLAYERS).any(|s| id_of(s) == **id))
        .count();
    // At the 512-player cap the cluster is denser than the rank band, so the
    // band is what binds: slot 0 sees a full band of its neighbours.
    assert!(
        players >= (MAX_PLAYERS - 1).min(AOI_RANK_ENTER) && players <= AOI_RANK_EXIT,
        "slot 0 can see only {players} of the bodies stood on top of it — \
         the clustered fixture is not clustered, so the no-op claim is untested"
    );
}

/// **`BODY_BROADCAST_ARMS` is a count of code sites, so it is READ off the
/// code rather than remembered.**
///
/// This is the link the constant's own doc says it needs and did not have.
/// `the_filter_buys_nothing_on_a_clustered_shard` holds the ring against the
/// count; nothing held the count against the source, so the failure the whole
/// chain exists to catch — a third `pump_events` arm broadcasting a body's
/// fact to the interest set, added without touching `limits.rs` — left every
/// assertion in the tree green while the ring became smaller than its worst
/// case. That is `CLAUDE.md`'s hand-kept-mirror trap, and its answer is the
/// one `client/tests/sound.rs` uses for the `pop_*` rings: scrape the
/// surface, and make a site you cannot classify a loud failure rather than a
/// skip.
///
/// **What is counted.** `ShardCore::body_event_visible` is the class-D filter
/// every body-addressed broadcast passes each connected client through, so a
/// call to it inside `pump_events` *is* a broadcast arm. Each such arm calls
/// it exactly once, which is what makes a call-site count an arm count — and
/// an arm that called it twice would read high, which is red here too, not
/// silently absorbed. Over-counting is the safe direction anyway: it sizes
/// the ring up.
///
/// **Deliberately not counted:** the `fn` that defines the filter, and the
/// comments that name it (the needle carries its opening paren, and a comment
/// line is skipped before the shape check). A call written any other way —
/// `let ok = self.body_event_visible(…)`, a helper, a closure — fails here
/// with the line quoted, which is the point: the next author decides whether
/// it is an arm, in the commit that writes it.
///
/// Mutant: delete either `if !self.body_event_visible(…)` arm in
/// `pump_events` → count 1 against `BODY_BROADCAST_ARMS` 2 → red. Add a third
/// → 3 against 2 → red.
#[test]
fn every_body_broadcast_arm_is_counted() {
    const SRC: &str = include_str!("../src/core.rs");
    /// The filter's call shape. The paren is load-bearing: without it this
    /// matches the prose that names the function.
    const NEEDLE: &str = "body_event_visible(";
    /// The one shape a broadcast arm is written in.
    const CALL: &str = "if !self.body_event_visible(";

    let mut arms = 0usize;
    for (n, line) in SRC.lines().enumerate() {
        let t = line.trim_start();
        if !t.contains(NEEDLE) {
            continue;
        }
        // Prose naming the filter, and the filter's own definition. Both are
        // matched by name and neither is a broadcast.
        if t.starts_with("//") || t.contains("fn body_event_visible(") {
            continue;
        }
        assert!(
            t.starts_with(CALL),
            "core.rs:{} calls `body_event_visible` in a shape this scrape \
             cannot classify, so `BODY_BROADCAST_ARMS` would be gated on one \
             arm fewer and `EVENT_RING_CAP` sized for a fan-in nobody counted. \
             Widen this gate in the commit that widens the call: {}",
            n + 1,
            t
        );
        arms += 1;
    }

    // Anti-vacuity first: a scrape that matched nothing agrees with a
    // constant of zero and disagrees with nothing else.
    assert!(
        arms > 0,
        "the scrape found no broadcast arm at all in core.rs — it has lost \
         the shape of the source and is gating nothing"
    );
    assert_eq!(
        arms,
        sim_core::limits::BODY_BROADCAST_ARMS,
        "`pump_events` filters {arms} whole-population broadcasts through \
         `body_event_visible` and `BODY_BROADCAST_ARMS` says {}. Whichever is \
         right, `EVENT_RING_CAP` is sized from the constant — fix the count \
         and the ring together, or the next firefight overflows a ring that \
         no longer knows how many arms fill it",
        sim_core::limits::BODY_BROADCAST_ARMS
    );
}

// ---------------------------------------------------------------------------
// The other two body/point-addressed arms. One bow shot exercises both:
// loosing it pushes `EV_SHOT`, and its landing pushes `EV_IMPACT`.
// ---------------------------------------------------------------------------

/// Item indices for the shot fixture, `sim-core/tests/shoot.rs`'s values.
const BOW: u16 = 3;
const ARROW: u16 = 4;

/// The real bow's numbers as `bake_ranged` converts them, written out
/// rather than loaded — `shoot.rs`'s rule, for its reason: this suite
/// gates the **routing**, and a content edit must not be able to turn a
/// red here into a green.
fn bow_fixture() -> CombatContent {
    let mut c = CombatContent::EMPTY;
    c.player_hp = 100;
    c.ranged[BOW as usize] = RangedDef {
        damage: 30,
        ammo: [ARROW, NO_ITEM, NO_ITEM, NO_ITEM],
        rate_ticks: 60,
        rate_sub: 0,
        hitscan: false,
        range_mm: 60_000,
        structure: 0,
        head_pct: 200,
        limb_pct: 50,
        // No magazine: a bow spends straight out of the quiver
        // (`RangedDef::magazine`), so the arrow path is unchanged by
        // reload v1 and this fixture is what says so.
        magazine: 0,
        reload_ticks: 0,
        mag_slot: NO_MAG,
        draw_ticks: 0,
        gun: Default::default(),
    };
    c.ammo[ARROW as usize] = AmmoDef {
        speed_mmpt: 1333,
        drop_mmpt2: 22,
        damage_pct: 100,
        fire_ticks: [0; 2],
        blast: Default::default(),
        ..Default::default()
    };
    c
}

/// Put a drawn bow in the hands of the player at world slot `w`.
fn arm_archer(core: &mut ShardCore, w: usize) {
    let p = &mut core.world.players[w];
    p.inv[0] = ItemStack {
        item: BOW,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    p.inv[7] = ItemStack {
        item: ARROW,
        count: 32,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
}

/// One tick, returning every `(slot, EventMsg)` the event lane carried.
fn event_round(core: &mut ShardCore, stats: &ShardStats) -> Vec<(usize, protocol::EventMsg)> {
    let mut ev: Vec<(usize, Vec<u8>)> = Vec::new();
    core.tick_bare(stats, |lane, slot, bytes| {
        if lane == Lane::Event {
            ev.push((slot, bytes.to_vec()));
        }
        true
    });
    ev.iter()
        .filter_map(|(slot, bytes)| protocol::decode_event(bytes).ok().map(|m| (*slot, m)))
        .collect()
}

/// What one bow's volley put on the event lane.
#[derive(Default)]
struct Volley {
    /// `(recipient slot, shooter id)`, one entry per `EV_SHOT` frame.
    shots: Vec<(usize, u32)>,
    /// `(recipient slot, qx, qz)`, one entry per `EV_IMPACT` frame.
    marks: Vec<(usize, i32, i32)>,
}

/// Fire slot 0's bow and collect what the lane carried while it flew.
fn fire_and_collect(core: &mut ShardCore, stats: &ShardStats) -> Volley {
    let mut seq = 1u16;
    let mut v = Volley::default();
    for _ in 0..90 {
        press_primary(core, &[0], &mut seq, 0);
        for (slot, m) in event_round(core, stats) {
            match m {
                protocol::EventMsg::Shot { shooter, .. } => v.shots.push((slot, shooter)),
                protocol::EventMsg::Impact { qx, qz, .. } => v.marks.push((slot, qx, qz)),
                _ => {}
            }
        }
    }
    v
}

/// **A shot nobody can see costs one message, and its mark costs none.**
///
/// The effect gate for both arms at once. `EV_SHOT` is body-addressed, so
/// the shooter keeps its own copy; `EV_IMPACT` is point-addressed and has
/// no owner at all, so on a sparse shard the only client near the mark is
/// the archer — 60 m of bow against a 320 m pitch.
///
/// Mutants: delete either filter → 36 frames per event instead of 1 → red.
#[test]
fn a_shot_nobody_can_see_costs_one_message() {
    let stats = ShardStats::default();
    let mut core = sparse_core(&stats);
    core.world.combat = bow_fixture();
    let w = core
        .world
        .players
        .iter()
        .position(|p| p.active && p.id == id_of(0))
        .expect("slot 0 has a body");
    arm_archer(&mut core, w);
    let Volley { shots, marks } = fire_and_collect(&mut core, &stats);

    assert!(
        !shots.is_empty(),
        "nothing was loosed — the bow fixture never reached `ranged::draw`, \
         so both filters below are asserted over an empty set"
    );
    let stray: Vec<(usize, u32)> = shots
        .iter()
        .copied()
        .filter(|(slot, shooter)| id_of(*slot) != *shooter)
        .collect();
    assert!(
        stray.is_empty(),
        "{} of {} shot frames reached a client that cannot see the archer — \
         e.g. {:?}",
        stray.len(),
        shots.len(),
        &stray[..stray.len().min(4)]
    );
    // The archer is the only body within a bow's reach of its own arrow.
    assert!(
        !marks.is_empty(),
        "no arrow ever landed, so the impact assertion below is vacuous —          a filter that dropped every mark would satisfy it too"
    );
    let far: Vec<(usize, i32, i32)> = marks.iter().copied().filter(|(s, _, _)| *s != 0).collect();
    assert!(
        far.is_empty(),
        "{} impact frames reached a client {} m from the mark — a decal \
         pool is fixed and evicts, so those take a slot from a mark at \
         somebody's feet. e.g. {:?}",
        far.len(),
        SPARSE_PITCH_M,
        &far[..far.len().min(4)]
    );
}

/// **A shot and its mark still reach a shard standing on top of itself.**
///
/// The correctness end, and the anti-vacuity partner of the gate above:
/// a filter that never delivers anything satisfies every assertion there.
///
/// Mutant: invert either predicate → the clustered audience empties → red.
#[test]
fn a_shot_reaches_the_clients_that_can_see_it() {
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    settle_interest(&mut core, &stats);
    core.world.combat = bow_fixture();
    let w = core
        .world
        .players
        .iter()
        .position(|p| p.active && p.id == id_of(0))
        .expect("slot 0 has a body");
    arm_archer(&mut core, w);
    let Volley { shots, marks } = fire_and_collect(&mut core, &stats);

    let shot_audience: BTreeSet<usize> = shots.iter().map(|(slot, _)| *slot).collect();
    let mark_audience: BTreeSet<usize> = marks.iter().map(|(slot, _, _)| *slot).collect();
    assert!(
        shot_audience.len() > 1,
        "only the archer was told it fired, on a shard where 100 bodies \
         stand in a 60 m square — the filter ate the clustered case"
    );
    assert!(
        mark_audience.len() > 1,
        "the arrow's mark reached only one client in a 60 m square"
    );
    for slot in &shot_audience {
        assert!(
            *slot == 0 || interest_of(&core, *slot).contains(&id_of(0)),
            "slot {slot} was told about a shot by a body it cannot see"
        );
    }
}

/// Level aim. Wire pitch 0 is straight **down**; 128 is the horizon.
const PITCH_LEVEL: u8 = 128;

/// A hundred bodies at arm's length on one plane, every one of them firing
/// a lethal hitscan round at the horizon every tick.
///
/// **Deliberately not survivable and deliberately not realistic** — it is a
/// worst case for the *event lane*, not a scenario. Three properties were
/// each measured into it rather than chosen, and each one cost a run:
///
/// - **One plane.** On `clustered_core`'s 6 m grid over real terrain only
///   32 of 100 level shots connected: the slope tilts a 6 m ray off a
///   capsule. Flattening `qy` and closing to 0.6 m is what makes most
///   shots land.
/// - **Lethal.** A hit is two events (`EV_HIT`, `EV_HEALTH`); a *kill* is
///   three, and the third is the only broadcast of the set.
/// - **Hitscan, at a reach the sampler can walk.** `ranged::hitscan`
///   silently refuses a `range_mm` needing more than `MAX_HITSCAN_SAMPLES`
///   taps at `ARROW_STEP_MM` — a backstop whose comment says `bake_combat`
///   makes it unreachable, which is true of *shipped* content and not of a
///   fixture. An 80 m gun here fires nothing at all and reads as a bug in
///   the routing.
fn storm_core(stats: &ShardStats) -> Box<ShardCore> {
    let mut core = clustered_core(stats);
    settle_interest(&mut core, stats);
    let y0 = core.world.players[0].body.qy;
    for i in 0..MAX_PLAYERS {
        if !core.world.players[i].active {
            continue;
        }
        let p = &mut core.world.players[i];
        p.body.qx = ((INTERIOR_M + (i % 4) as f32 * 0.6) / 0.03) as i32;
        p.body.qz = ((INTERIOR_M + (i / 4) as f32 * 0.6) / 0.03) as i32;
        p.body.qy = y0;
        // Spawned before any combat content existed, so `player_hp` was 0
        // and `hitscan` — which checks `hp == 0` where `draw` does not —
        // refused every shot in silence.
        p.hp = 100;
        p.hp_max = 100;
        p.inv[0] = ItemStack {
            item: BOW,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        p.inv[7] = ItemStack {
            item: ARROW,
            count: 60_000,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        // The magazine, filled to its ceiling (reload v1). Without this
        // the storm stops after eight shots per body and the anti-vacuity
        // assert below catches it — which is the mechanic working, and not
        // what this test is for: it measures the EVENT LANE under load, so
        // the fixture has to keep firing.
        //
        // **This test is why the shot raises no `EV_RELOAD`.** It did for
        // one build; at a hundred bodies that doubled the lane to 256
        // events in a tick against a 256 cap, and the assert below said so
        // in those words. The client counts its own shots instead
        // (`ranged::hitscan` carries the whole finding).
        p.set_gun(|g| {
            g.loaded = sim_core::combat::GUN_LOADED_MAX;
            g.round = ARROW;
        });
    }
    let mut c = CombatContent::EMPTY;
    c.player_hp = 100;
    c.ranged[BOW as usize] = RangedDef {
        damage: 100,
        ammo: [ARROW, NO_ITEM, NO_ITEM, NO_ITEM],
        rate_ticks: 1,
        rate_sub: 0,
        hitscan: true,
        range_mm: 50_000,
        structure: 0,
        head_pct: 200,
        limb_pct: 50,
        // A magazine that cannot run out inside forty ticks, so the storm
        // storms. The gun's data's ceiling and not zero: a hitscan row with
        // no magazine is a shape `content/validate.rs` refuses at boot, and
        // a load fixture that could not ship is one that stops measuring the
        // thing that ships. `mag_slot` 0 — this fixture bakes no other.
        magazine: sim_core::combat::GUN_LOADED_MAX,
        reload_ticks: 1,
        mag_slot: 0,
        draw_ticks: 0,
        gun: Default::default(),
    };
    core.world.combat = c;
    core
}

/// **The event lane holds at population, and this says by how much.**
///
/// `NOW.md` §0fan asked for an event storm because nothing had ever run
/// one: wall 4's per-tick and per-connection event caps were argued from
/// their doc comments and never met a hundred clients. This is that run,
/// and it is the first test in the tree to **model the per-connection ring
/// at its real cap** — `EVENT_RING_CAP` lives in `net.rs` as an `rtrb`, so
/// every other suite hands `tick_bare` a closure returning `true` and can
/// therefore never see a refusal. The closure's bool *is* the ring's
/// verdict (`tick_bare`'s own doc says so), so counting pushes per slot per
/// tick and refusing past `EVENT_RING_CAP` is the ring, not a model of it.
///
/// Re-measured 2026-08-29 on the fixture above, at wire v54 — every number
/// here moved when the firearm became the second broadcast arm, and the
/// table said 144/50 for one commit after it did:
///
/// | cap | what it bounds | peak | headroom |
/// |---|---|---|---|
/// | `MAX_EVENTS_PER_TICK` 256 | sim events in one tick | **196** | 1.31× |
///
/// (2026-10-17: the same storm peaked at **264**, past the 256 cap, and the
/// cap went to 500 — `limits.rs` has the arithmetic.)
/// | `EVENT_RING_CAP` 128 | pushes to one client in one tick | **81** | 1.58× |
///
/// (2026-08-24, one broadcast arm: 144 and 50 against a 64-slot ring.)
///
/// So the per-connection ring is still the binding cap and the sim's own
/// queue is not close, but the margin narrowed rather than widened: the
/// second arm cost the events row a third of its headroom. That is the
/// evidence for `DECISIONS.md` §open "event-lane fan-out v0" — the number
/// to argue about is `EVENT_RING_CAP`, 50 of 64 was what "zero headroom for
/// the other arms" looked like when the other arm arrived, and 81 of 128 is
/// what buying that headroom bought.
///
/// **`ev_interest_skipped` is 0 here and that is the point of the
/// fixture, not a defect.** Bodies at arm's length are inside each other's
/// interest by construction, so the three filters landed today contribute
/// exactly nothing — the third independent confirmation of the caveat the
/// commit that added them leads with.
///
/// The assertions are the law and an anti-vacuity floor, never the
/// measured value: pinning 50 would go red on any content edit and teach
/// the next reader to re-baseline rather than think.
#[test]
fn the_event_lane_holds_at_population() {
    let stats = ShardStats::default();
    let mut core = storm_core(&stats);
    let all: Vec<usize> = (0..MAX_PLAYERS).collect();
    let mut seq = 1u16;
    let mut peak_events = 0usize;
    let mut peak_push = 0usize;

    for _ in 0..40 {
        press_primary(&mut core, &all, &mut seq, PITCH_LEVEL);
        let mut per_slot = [0usize; MAX_PLAYERS];
        core.tick_bare(&stats, |lane, slot, _| {
            if lane != Lane::Event {
                return true;
            }
            per_slot[slot] += 1;
            per_slot[slot] <= EVENT_RING_CAP
        });
        peak_events = peak_events.max(core.world.events.len());
        peak_push = peak_push.max(per_slot.iter().copied().max().unwrap_or(0));
    }

    println!("peak {peak_events} sim events in a tick, {peak_push} pushes to one client");
    // Anti-vacuity first: a fixture that fired nothing satisfies every
    // bound below, and three separate mistakes made exactly that happen
    // while the counts looked plausible.
    assert!(
        peak_events > MAX_EVENTS_PER_TICK / 4,
        "peak {peak_events} sim events in a tick — a hundred bodies at \
         arm's length firing lethal rounds should be well past that, so \
         the fixture is not storming and the bounds below prove nothing"
    );
    // Against the players, not the ring: since wire v121 the ring is sized
    // for a band of 192 bodies, and a hundred players cannot fill it.
    assert!(
        peak_push > MAX_PLAYERS / 2,
        "peak {peak_push} pushes to one client in a tick — same problem"
    );

    assert!(
        peak_events < MAX_EVENTS_PER_TICK,
        "the sim produced {peak_events} events in one tick against a \
         {MAX_EVENTS_PER_TICK} cap; past it `EventQueue` drops newest and \
         `pump_events` resyncs EVERY connected client at once"
    );
    assert!(
        peak_push < EVENT_RING_CAP,
        "one client was offered {peak_push} event messages in one tick \
         against a {EVENT_RING_CAP}-slot ring. Past it the push is refused, \
         which calls `ev_resync`, whose recovery drip pushes MORE messages \
         into the ring that just refused — the self-amplifying case in \
         `DECISIONS.md` §open. Raising the cap is one answer and batching \
         a tick's events is the other; do not delete this assertion."
    );
    assert_eq!(
        ShardStats::get(&stats.ev_sim_dropped),
        0,
        "the per-tick event queue overflowed"
    );
    assert_eq!(
        ShardStats::get(&stats.ev_resyncs),
        0,
        "a client's event ring refused a push at population"
    );
}

/// **The reload lane at population: a hundred clients holding R.**
///
/// `NOW.md` §0mag, and the judge's ranked fix 2 of pass -19. The fixture
/// above deletes the per-shot `EV_RELOAD` because at a hundred bodies it
/// doubled the lane to 256/256 (`ranged.rs` carries that finding, and
/// `storm_core`'s `p.set_gun(|g| g.loaded = GUN_LOADED_MAX` is the line it left behind). What
/// replaced it is the same order of magnitude from the other side —
/// `EV_RELOAD_REFUSED` is one own-fact event per client per press, and a
/// press is one action per client per tick, which is the server's own
/// ceiling and therefore reachable by **any** client simply holding R.
/// Nothing drove it. `sim-core/tests/reload.rs` proves the path with one
/// player and `probe_combat` rotates it across three bots); neither is a
/// budget.
///
/// It is also no longer hypothetical: `bot_smoke::test_bots_reload_over_
/// the_wire` landed a bot that answers its own dry click and re-asks on
/// every BUSY, so a fleet now generates this traffic without a human
/// holding a key down.
///
/// Measured here, 100 clients, 40 ticks:
///
/// | cap | what it bounds | peak | headroom |
/// |---|---|---|---|
/// | `MAX_EVENTS_PER_TICK` 256 | sim events in one tick | **100** | 2.56x |
/// | `EVENT_RING_CAP` 128 | pushes to one client in one tick | **2** | 64x |
///
/// So the reload lane costs **exactly one event per client per tick** and
/// the fan-out is genuinely own-fact: 100 events reach 100 clients one
/// each, where a broadcast would put 100 in every ring and blow the cap on
/// the first tick. That is the thing asserted below, and it is asserted as
/// a *ratio* rather than as `== 100` — pinning the measured value is what
/// the test above warns teaches the next reader to re-baseline instead of
/// think.
///
/// ⚠ **What this does NOT say, and it is the more important half.** The
/// trigger is not pulled here, and that is a deliberate separation rather
/// than an easier fixture: this suite's other storm already owns the
/// firing claim at 196/256. Driving **both at once** — a hundred bodies
/// firing lethal rounds *and* holding R — was measured on 2026-08-30 and
/// **overflows**: 256/256 sim events, 88 dropped, and `ev_resyncs` 100,
/// i.e. every connected client resynced at the same instant, which is the
/// self-amplifying case `DECISIONS.md` §open names. The two costs are
/// simply additive (196 + 100 = 296 against a 256 cap) and neither half
/// is bounded by the other. That is a real finding and it is NOT gated
/// here, because the answer is a knob nobody has spoken — `NOW.md` §0mag
/// and `findings/note-20260830-two-storms-are-additive.md` carry it. Do
/// not "fix" this test by adding the trigger and relaxing a bound.
#[test]
fn the_reload_lane_holds_when_everyone_holds_reload() {
    let stats = ShardStats::default();
    let mut core = storm_core(&stats);
    let all: Vec<usize> = (0..MAX_PLAYERS).collect();
    let active = core.world.players.iter().filter(|p| p.active).count();
    assert!(active > MAX_PLAYERS / 2, "only {active} bodies seated");

    let mut peak_events = 0usize;
    let mut peak_push = 0usize;
    for _ in 0..40 {
        // One press per client per tick — `push_action` takes one and only
        // one (`pending_action.is_none()`), so this is not an exaggerated
        // rate: it is the exact ceiling the net path already enforces, and
        // a client holding the key reaches it.
        for &slot in &all {
            core.push_action(slot, ActionMsg::Reload);
        }
        let mut per_slot = [0usize; MAX_PLAYERS];
        core.tick_bare(&stats, |lane, slot, _| {
            if lane != Lane::Event {
                return true;
            }
            per_slot[slot] += 1;
            per_slot[slot] <= EVENT_RING_CAP
        });
        peak_events = peak_events.max(core.world.events.len());
        peak_push = peak_push.max(per_slot.iter().copied().max().unwrap_or(0));
    }

    // Anti-vacuity first, and it has bitten this file three times: a
    // fixture that refused nothing satisfies every bound below. Every
    // seated body pressed and every press was answered, so the floor is
    // the population itself — `storm_core` seats each magazine full, so
    // the answer is `REFUSE_RL_FULL` and there is exactly one per press.
    assert!(
        peak_events >= active,
        "peak {peak_events} sim events against {active} bodies each pressing \
         reload every tick — presses are being dropped before the sim, so \
         the bounds below prove nothing"
    );

    // **Own-fact, and this is what says so.** A reload refusal goes to one
    // client (`core.rs` routes it through `client_slot_of`). If it ever
    // became a broadcast, every ring would take the whole fleet's traffic
    // and this ratio would collapse to 1 — which is also the shape a
    // wallhack takes, since a round count is not another player's business.
    assert!(
        peak_push * 8 < peak_events,
        "one client was offered {peak_push} of the {peak_events} events the \
         fleet produced in a tick: a refusal that should reach one client is \
         reaching many, which is both a blown ring and a disclosure"
    );

    assert!(
        peak_events < MAX_EVENTS_PER_TICK,
        "a hundred clients holding R produced {peak_events} events in one \
         tick against a {MAX_EVENTS_PER_TICK} cap; past it `EventQueue` \
         drops newest and `pump_events` resyncs EVERY connected client"
    );
    assert!(
        peak_push < EVENT_RING_CAP,
        "one client was offered {peak_push} event messages in one tick \
         against a {EVENT_RING_CAP}-slot ring"
    );
    assert_eq!(
        ShardStats::get(&stats.ev_sim_dropped),
        0,
        "the per-tick event queue overflowed under reload traffic alone"
    );
    assert_eq!(
        ShardStats::get(&stats.ev_resyncs),
        0,
        "a client's event ring refused a push under reload traffic alone"
    );
}

/// The heli is on everyone's map, so it is in every client's set wherever
/// it is and however crowded the client is: a full shard herded into one
/// square fills every rank, and a heli 2.9 km off still takes a seat
/// without the set growing past the cap.
#[test]
fn the_heli_holds_its_seat_in_a_crowd() {
    use sim_core::heli::HELI_SLOT;
    let stats = ShardStats::default();
    let mut core = clustered_core(&stats);
    for m in core.world.mobs.m.iter_mut() {
        m.alive = false;
        m.respawn_at = u64::MAX;
    }
    let heli = &mut core.world.mobs.m[HELI_SLOT];
    heli.alive = true;
    heli.body.qx = (4000.0 / 0.03) as i32;
    heli.body.qz = (3500.0 / 0.03) as i32;
    for _ in 0..4 {
        snapshot_round(&mut core, &stats);
    }
    let id = sim_core::mob::mob_id(HELI_SLOT);
    for slot in 0..MAX_PLAYERS {
        let set = interest_of(&core, slot);
        assert!(
            set.contains(&id),
            "client {slot} lost the heli to the crowd"
        );
        assert!(
            set.len() <= AOI_RANK_EXIT,
            "client {slot} holds {} entities: the heli's seat broke the cap",
            set.len()
        );
    }
}
