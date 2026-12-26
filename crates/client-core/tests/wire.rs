//! Wire in, core state out — what `ci/client_smoke.mjs` used to assert
//! through a browser's C ABI, asserted here against the `ClientCore` the
//! desktop client actually runs.
//!
//! ## Why this file exists, and what it is NOT a port of
//!
//! The deleted gate loaded `client_wasm.wasm` and drove 199 `extern "C"`
//! exports, and its own header said its job was proving *"the wasm
//! artifact actually exposes and runs"* logic owned elsewhere. Half of it
//! was therefore about a door — export presence, pointer arithmetic into
//! `memory.buffer`, argument order across the ABI — and that half died
//! with the door (operator, 2026-08-08: *"we use desktop build no more
//! web"*). The desktop client calls `ClientCore` directly; there is no
//! ABI between them to get wrong.
//!
//! The other half was real and is here: **a wire message arrives and the
//! core's state has to be exactly what that message said.** Those checks
//! had drifted into being the only place several of them lived —
//! containers, the move verdict, the kill feed, the death screen, the bag
//! set, the struct-hit readout — so deleting the gate without this file
//! would have deleted coverage, which is not what cutting a web build is
//! supposed to cost.
//!
//! ## One difference from the original, and it is an improvement
//!
//! The JS built every frame by hand from the field widths `event.rs`
//! declares, because it could not link the encoder. This links it, so
//! every frame below comes from `protocol::encode_event_*`. That is
//! strictly better for what is being tested — a hand-framed bit pattern
//! tests the decoder against the test author's reading of the layout,
//! while the encoder tests it against the layout the server will actually
//! send. What the hand-framing bought (catching a width change) is
//! `test_protocol_golden`'s job and always was.
//!
//! The discipline that carries across intact: **every number in a payload
//! is distinct from every other one in it.** These messages are mostly
//! (kind, slot) pairs and (item, count) pairs, which is the exact shape
//! ~27 of the reference's positional-payload corrections landed on
//! (`CLAUDE.md` traps, `reference/FINDINGS.md` §1). A rotation has to
//! fail, so no two fields may share a value.

use client_core::core::{
    ClientCore, Fire, HitFact, Impact, APPLIED2_CONT, APPLIED2_MOVE, APPLIED2_OWN_STRUCT_HIT,
    APPLIED_BAGS, APPLIED_DEATH, APPLIED_HIT, NO_VICTIM,
};
use protocol::{
    encode_event_bag_dropped, encode_event_bag_removed, encode_event_bag_sync,
    encode_event_cont_sync, encode_event_dead, encode_event_death, encode_event_death_mark,
    encode_event_deploy_sync, encode_event_fire, encode_event_hit, encode_event_impact,
    encode_event_move_refused, encode_event_moved, encode_event_piece_defs,
    encode_event_piece_repaired, encode_event_piece_sync, encode_event_respawn, encode_event_shot,
    encode_event_struct_hit, encode_event_swing, encode_event_vitals, InvSlot, WireBag,
    MAX_EVENT_MSG_BYTES,
};
use sim_core::backpack::{BAG_GONE_DESPAWN, BAG_GONE_EMPTIED};
use sim_core::build::{BuildContent, PieceRec, LOC_EDGE_XLO};
use sim_core::collide::Part;
use sim_core::deploy::DeployRec;
use sim_core::gather::ItemStack;
use sim_core::inventory::{addr, CONT_BAG, CONT_BOX, CONT_SELF, REFUSE_M_NO_ROOM};
use sim_core::ranged::{
    IMPACT_ARROW, IMPACT_BLAST, IMPACT_BULLET, SURF_BUILT, SURF_GROUND, SURF_WORLD,
};
use sim_core::world::{DEATH_BY_ARROW, DEATH_BY_BULLET, DEATH_BY_HAND};

/// The player this core is. Distinct from every other id below, because
/// "is this death mine" is a comparison against exactly this number.
const ME: u32 = 0x107;
/// A packed `box_key`, the same one the deleted gate used.
const BOX: u32 = 0x0155_d450;

fn core() -> ClientCore {
    ClientCore::new(1, ME, 0)
}

/// Feed one encoded event and return the word-0 flags, failing loudly on a
/// decode error — the sentinel the browser path used to report as bit 31.
fn feed(c: &mut ClientCore, bytes: &[u8]) -> u32 {
    c.on_stream(bytes).expect("a well-formed event must decode")
}

/// The container view, both directions.
///
/// The claim that matters is the **echo**: a batch names the container it
/// belongs to, and a batch naming a different one is dropped whole.
/// Without that, a diff for a box the player already closed lands in
/// whatever panel is open — right values, wrong destination, which is the
/// positional-payload defect one level up.
#[test]
fn a_container_sync_opens_diffs_and_closes_and_a_foreign_batch_is_dropped() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    assert_eq!(c.cont_kind, CONT_SELF, "nothing is open before a sync");
    assert_eq!(c.cont_handle, 0, "a closed panel names no container");

    // The open: CONT_BOX, reset, two rows. Slot 0 / item 5 / count 40 and
    // slot 11 / item 31 / count 3 — six distinct numbers, so a (slot,
    // item, count) rotation cannot pass.
    let rows = [
        InvSlot {
            slot: 0,
            stack: ItemStack {
                item: 5,
                count: 40,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        },
        InvSlot {
            slot: 11,
            stack: ItemStack {
                item: 31,
                count: 3,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        },
    ];
    let len = encode_event_cont_sync(CONT_BOX, BOX, true, &rows, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.applied2(), APPLIED2_CONT, "an open applies the CONT flag");
    assert_eq!(c.cont_kind, CONT_BOX, "the open panel names CONT_BOX");
    assert_eq!(
        c.cont_handle, BOX,
        "the open panel lost its handle — a move typed against the wrong \
         address is the container divergence the reference answered by \
         disconnecting the client"
    );
    assert_eq!(
        c.cont[0],
        ItemStack {
            item: 5,
            count: 40,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }
    );
    assert_eq!(
        c.cont[11],
        ItemStack {
            item: 31,
            count: 3,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }
    );
    assert_eq!(
        c.cont[2],
        ItemStack::default(),
        "a reset leaves the untouched slots empty"
    );

    // A diff for the SAME container, emptying slot 0. An item 0 of count 0
    // is a real change and not a no-op: "that is gone" has to be sayable.
    let gone = [InvSlot {
        slot: 0,
        stack: ItemStack::default(),
    }];
    let len = encode_event_cont_sync(CONT_BOX, BOX, false, &gone, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.applied2(), APPLIED2_CONT, "a diff applies the CONT flag");
    assert_eq!(c.cont[0], ItemStack::default(), "an emptied slot clears");
    assert_eq!(
        c.cont[11],
        ItemStack {
            item: 31,
            count: 3,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
        "a diff must not disturb the slots it did not name"
    );

    // A diff for a container this client does NOT have open, dropped
    // whole. Same kind, one bit of the handle different — the cheapest
    // thing an echo check can get wrong.
    let foreign = [InvSlot {
        slot: 11,
        stack: ItemStack {
            item: 7,
            count: 99,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    }];
    let len = encode_event_cont_sync(CONT_BOX, BOX ^ 1, false, &foreign, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.applied2(),
        0,
        "a diff for another container applies nothing"
    );
    assert_eq!(
        c.cont[11],
        ItemStack {
            item: 31,
            count: 3,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
        "a foreign diff reached this panel's slots"
    );

    // The server's close: kind 0, no handle, no slots, reset set.
    let len = encode_event_cont_sync(CONT_SELF, 0, true, &[], &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.applied2(), APPLIED2_CONT, "a close applies the CONT flag");
    assert_eq!(c.cont_kind, CONT_SELF, "a close shuts the panel");
    assert_eq!(c.cont_handle, 0, "a close forgets the handle");
}

/// The move verdict, both outcomes.
///
/// The verdict rides word 1 rather than word 0, and that is not a layout
/// preference: `APPLIED_MOVE` was once `1 << 31`, which is the decode-error
/// sentinel's own value, so the first move of a session read as an error.
/// `core.rs`'s ledger test proves no constant can reach that bit; this one
/// proves the path a panel actually reads reports a verdict and not an
/// error.
#[test]
fn a_move_and_its_refusal_land_in_word_one_with_the_address_intact() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    // from (CONT_BAG, slot 9) → to (CONT_SELF, slot 22), 7 of item 5.
    // Every part distinct from every other.
    let a = addr(CONT_BAG, 9, CONT_SELF, 22);
    let len = encode_event_moved(CONT_BAG, 9, CONT_SELF, 22, 7, 5, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.applied2(), APPLIED2_MOVE, "a move applies the MOVE flag");
    assert_eq!(c.last_move, a, "the move readout lost its address");
    assert_eq!(c.last_move_refused, 0, "an accepted move has no reason");
    assert_eq!(
        c.last_move_count,
        (7 << 16) | 5,
        "move payload mismatch: count 7 of item 5"
    );

    // The refusal: a different address, so a readout that kept the last
    // one would fail here rather than pass by coincidence.
    let b = addr(CONT_SELF, 11, CONT_BAG, 26);
    let len = encode_event_move_refused(
        REFUSE_M_NO_ROOM as u8,
        CONT_SELF,
        11,
        CONT_BAG,
        26,
        &mut buf,
    )
    .unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.applied2(),
        APPLIED2_MOVE,
        "a refusal applies the MOVE flag"
    );
    assert_eq!(
        c.last_move_refused as u32, REFUSE_M_NO_ROOM,
        "move refusal reason mismatch"
    );
    assert_eq!(
        c.last_move, b,
        "a refusal must still carry the address, or the panel cannot roll \
         back the drag it drew"
    );
    assert_eq!(c.last_move_count, 0, "a refusal moved nothing");

    // Word 1 describes ONE message. A verdict that outlived its message
    // would be read as the answer to a drag the server has not answered
    // yet, and the panel would roll back a live move.
    let len = encode_event_vitals(50, 50, 100, 100, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.applied2(), 0, "a stale move verdict outlived its message");
}

/// The hitmarker ring: own landed hits, oldest first, drained by the
/// reader.
#[test]
fn the_hit_ring_fills_and_drains() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert_eq!(c.pop_hit(), None, "the hit ring starts empty");

    // `Part::Head` and not `Chest`: the identity rung is what
    // `world::hit_part` falls back to and what a wall reports, so a ring
    // that dropped the part entirely would still satisfy a `Chest` fixture.
    let len = encode_event_hit(9, Part::Head, 37, &mut buf).unwrap();
    assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_HIT, APPLIED_HIT);
    // **The victim rides with the damage since 2026-08-18** and the two are
    // distinct numbers here on purpose: the arm used to write `let _ =
    // victim` and a ring that carried the damage twice would look identical
    // to one that carried both.
    assert_eq!(
        c.pop_hit(),
        Some(HitFact {
            victim: 9,
            part: Some(Part::Head),
            damage: 37
        }),
        "hitmarker fact mismatch"
    );
    assert_eq!(c.pop_hit(), None, "the hit ring must drain");
}

/// Each rung reaches the ring as itself (v58).
///
/// The gate the marker's whole point rests on: three shots, three rungs, and
/// the reader must be able to tell them apart. A wire that dropped the two
/// bits, or a decoder that folded them onto the identity, passes
/// `the_hit_ring_fills_and_drains` with a single-rung fixture and fails here.
#[test]
fn every_rung_survives_the_wire_and_the_ring() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    // Distinct damages as well as distinct parts, so a ring that paired the
    // wrong part with the wrong blow is visible rather than symmetric.
    for (i, (part, dmg)) in [(Part::Limb, 11u16), (Part::Chest, 22), (Part::Head, 44)]
        .into_iter()
        .enumerate()
    {
        let len = encode_event_hit(70 + i as u32, part, dmg, &mut buf).unwrap();
        assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_HIT, APPLIED_HIT);
    }
    for (i, (part, dmg)) in [(Part::Limb, 11u16), (Part::Chest, 22), (Part::Head, 44)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(
            c.pop_hit(),
            Some(HitFact {
                victim: 70 + i as u32,
                part: Some(part),
                damage: dmg
            }),
            "rung {part:?} did not survive the wire"
        );
    }
    assert_eq!(c.pop_hit(), None, "the hit ring must drain");
}

/// A shot crosses whole and drains once (wire v33).
///
/// **The five fields are the test.** `EV_SHOT` carries two pairs of
/// same-typed neighbours — (yaw, pitch) and (speed, drop) — and the tracer
/// flies the arc they describe, so a transposition inside either pair is an
/// arrow that leaves at the wrong angle or falls at its own muzzle speed.
/// The fixture picks values no two of which could be mistaken for each
/// other, and asserts each by name rather than asserting the tuple is
/// non-default.
///
/// It also pins the ring's contract: drained exactly once. `render::feed`
/// is the single consumer, and CLAUDE.md's clean-merge trap is what a
/// second one costs.
#[test]
fn a_shot_crosses_whole_and_drains_once() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert_eq!(c.pop_shot(), None, "the shot ring starts empty");

    // A yaw past a byte, a pitch that is not the level default, and a
    // speed two orders off the drop: every field distinguishable from
    // every other.
    let (shooter, yaw, pitch, speed, drop) = (0x2B17u32, 41_234u16, 203u8, 1_333u16, 22u16);
    let len = encode_event_shot(shooter, yaw, pitch, 5, speed, drop, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.pop_shot(),
        Some((shooter, yaw, pitch, speed, drop, 5)),
        "the shot arrived with a field in the wrong seat"
    );
    assert_eq!(c.pop_shot(), None, "the shot ring must drain");
}

/// An impact crosses whole, keeps its axes and its sign, and drains once.
///
/// **The fixture is chosen against a transposition, not against zero.**
/// `qx` and `qz` are the same kind of number in the same units — two axes
/// of one point — so the only thing that can catch them swapped is a
/// fixture where they differ in both halves and an assertion that names
/// which is which. `EV_SHOT` above makes the same argument about its two
/// pairs; this is the same trap with the pair spread across two fields.
///
/// **The negative `qy` is the other half of the test.** This is the only
/// signed coordinate on the event lane: it rides `POS_Y_BIAS` across the
/// wire and comes back through an `i32` cast on both sides. A decoder that
/// forgot the bias, or read the field unsigned, produces a *plausible*
/// altitude rather than an obviously broken one — which is exactly the
/// class of bug a byte-golden cannot see.
#[test]
fn an_impact_crosses_whole_and_drains_once() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert_eq!(c.pop_impact(), None, "the impact ring starts empty");

    // Two axes distinguishable in both halves, and a Y below datum.
    let want = Impact {
        qx: 0xA179,
        qy: -312,
        qz: 0x58A3,
        surf: SURF_WORLD,
        kind: IMPACT_BULLET,
    };
    let len =
        encode_event_impact(want.qx, want.qy, want.qz, want.surf, want.kind, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.pop_impact(),
        Some(want),
        "the impact arrived with an axis in the wrong seat, or a Y that \
         lost its sign"
    );
    assert_eq!(c.pop_impact(), None, "the impact ring must drain");
}

/// Wire v77: the weapon that struck crosses beside the surface without
/// disturbing it — a blast on a wall, a bullet in the ground.
#[test]
fn an_impacts_weapon_crosses_whole() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    for (surf, kind) in [(SURF_BUILT, IMPACT_BLAST), (SURF_GROUND, IMPACT_BULLET)] {
        let len = encode_event_impact(1000, 250, 2000, surf, kind, &mut buf).unwrap();
        feed(&mut c, &buf[..len]);
        let got = c.pop_impact().expect("the impact reaches the ring");
        assert_eq!((got.surf, got.kind), (surf, kind));
    }
}

/// A surface kind this build does not know is refused, not guessed at.
///
/// `SURF_BITS` is two, the sim makes three kinds, and the fourth value is
/// dead. Dead is not the same as spare: a decoder that accepted it would
/// turn a forged byte into a fact, and the mark it produced would be
/// whatever the renderer's fallback happens to be. Both ends refuse —
/// `encode_event_impact` returns `Range`, and this is the decoder's half.
///
/// **The forge is bit-exact and paired with a control**, `a_shot_with_no_
/// speed_is_malformed`'s discipline: the header is 11 bits and the writer
/// packs LSB-first, so the fields land at bit 11 (qx, 18), 29 (qy, 14), 43
/// (qz, 18), **61 (surf, 2)** and 63 (kind, 2). Setting both surf bits
/// makes 3; the control sets only the low one, which is `SURF_WORLD` and
/// must still decode.
#[test]
fn an_unknown_impact_surface_is_malformed() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let len =
        encode_event_impact(0xA179, -312, 0x58A3, SURF_GROUND, IMPACT_ARROW, &mut buf).unwrap();

    // Control: bit 61 is byte 7, offset 5 — set it alone and the surface
    // reads as `SURF_WORLD`, a kind this build knows.
    let mut control = buf[..len].to_vec();
    control[7] |= 0b0010_0000;
    assert!(
        c.on_stream(&control).is_ok(),
        "the control must decode, or the forge below proves nothing"
    );
    assert_eq!(c.pop_impact().map(|i| i.surf), Some(SURF_WORLD));

    let mut forged = buf[..len].to_vec();
    forged[7] |= 0b0110_0000;
    assert!(
        c.on_stream(&forged).is_err(),
        "a surface kind past SURF_BUILT must be refused, not drawn"
    );
    assert_eq!(c.pop_impact(), None, "and nothing may reach the ring");
}

/// A round with no muzzle speed is refused rather than drawn.
///
/// Zero speed is a tracer that hangs at the shooter's eye forever, and
/// **Narrowed at wire v54, and this test grew a positive half rather than
/// shrinking.** A zero muzzle speed used to be refused outright, because a
/// round that never leaves the bow is not a round. It now *means* something
/// — the shot was instantaneous, and the second `u16` is a reach in
/// decimetres rather than a drop — so what stays malformed is the pattern
/// that is still nonsense in the new reading: a beam of no length. Both
/// ends narrowed together (`protocol::encode_event_shot` returns `Range`,
/// and this is the decoder's half), and a weapon with no reach is refused
/// at boot by `content::validate`, so the value can still only arrive from
/// a forged or corrupted datagram.
///
/// **The forge is bit-exact and paired with a control**, because a test that
/// corrupted the frame at large would be refused for any number of reasons
/// and prove nothing about this one. The event header is 11 bits
/// (`KIND_BITS` 4 + `SUB_BITS` 7) and the writer packs LSB-first, so the
/// fields land at bit 11 (shooter, 32), 43 (yaw, 16), 59 (pitch, 8), 67
/// (speed, 16), 83 (drop, 16). Three frames come out of one encode: a
/// control that leaves the speed nonzero, an *instant* forge that clears
/// only the speed, and a malformed forge that clears the speed and the
/// reach together. If the control ever starts failing, this test has
/// stopped isolating anything.
#[test]
fn a_shot_with_no_speed_is_instant_and_one_with_no_reach_either_is_malformed() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    // speed = 1, so the field's only set bit is its bit 0, at wire
    // position 67 — byte 8, offset 3.
    let len = encode_event_shot(0x2B17, 41_234, 203, 0, 1, 22, &mut buf).unwrap();

    // Control: clear the speed's middle byte only. Speed stays 1, and the
    // whole frame must still decode — which is what proves the assertion
    // below is about the zero and not about the tampering.
    let mut control = buf[..len].to_vec();
    control[9] = 0;
    assert!(
        c.on_stream(&control).is_ok(),
        "the control must decode, or the forge below proves nothing"
    );
    assert!(c.pop_shot().is_some(), "and it must reach the ring");

    // Instant: clear exactly bits 67..=82, leaving `drop` (the reach) at
    // 22. Byte 8 keeps its low three bits (the top of `pitch`), byte 10
    // keeps everything above its low three (the bottom of `drop`). This is
    // what a firearm actually sends, and it must arrive.
    let mut instant = buf[..len].to_vec();
    instant[8] &= 0b0000_0111;
    instant[9] = 0;
    instant[10] &= 0b1111_1000;
    assert!(
        c.on_stream(&instant).is_ok(),
        "a zero-speed shot is the instant reading now, not a malformed frame"
    );
    let shot = c.pop_shot().expect("and it must reach the ring");
    assert_eq!(
        shot.3, 0,
        "the speed the client sees is the zero that was sent"
    );
    assert_eq!(shot.4, 22, "and the low field is the reach, untouched");
    // And the pitch beside it: a mask one bit off (a header widened under
    // it) clips pitch's top bit and still passes every line above.
    assert_eq!(shot.2, 203, "the forge must not reach into the pitch");

    // Malformed: clear the speed AND the reach — bits 67..=98, which is
    // byte 8's top five, bytes 9 through 11, and byte 12's low three. A
    // beam of no length is the one pattern left with no meaning.
    let mut forged = buf[..len].to_vec();
    forged[8] &= 0b0000_0111;
    forged[9] = 0;
    forged[10] = 0;
    forged[11] = 0;
    forged[12] &= 0b1111_1000;
    assert!(
        c.on_stream(&forged).is_err(),
        "an instant shot with no reach must be refused, not drawn"
    );
    assert_eq!(c.pop_shot(), None, "and nothing may reach the ring");
}

/// The kill feed and the death screen are two different things, and the
/// difference is whose body fell. A stranger's death is a feed line; the
/// screen is own-body only, and the respawn that answers it is what
/// closes it.
#[test]
fn a_death_feeds_everyone_and_only_our_own_raises_the_screen() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert!(!c.dead, "the screen starts closed");
    assert_eq!(c.death_marker, None, "no death, no marker");

    // A stranger's, with four values all distinct from ours.
    let len = encode_event_death(0x2A, 0x3B, DEATH_BY_HAND, 4, 250, 30, &mut buf).unwrap();
    assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_DEATH, APPLIED_DEATH);
    assert!(!c.dead, "a stranger's death opened our screen");
    assert_eq!(c.death_marker, None, "a stranger's death is not our marker");
    assert_eq!(c.pop_death(), Some(0x2A), "the feed lost the stranger");
    assert_eq!(c.last_death_killer, 0x3B, "the feed lost the killer");
    assert_eq!(c.pop_death(), None, "the death ring must drain");

    // Ours, by an arrow — the cause that has to decode rather than error,
    // and the range and weapon the screen says. The server sends where it
    // happened first, to us alone (v116).
    let len = encode_event_death_mark(Some((40_000, 25_000)), &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let len = encode_event_death(ME, 0x4C, DEATH_BY_ARROW, 6, 1_337, 4_321, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert!(c.dead, "our own death must raise the screen");
    assert_eq!(c.own_death_killer, 0x4C, "the screen lost who shot us");
    assert_eq!(
        c.own_death_cause, DEATH_BY_ARROW,
        "the arrow cause must decode"
    );
    assert_eq!(c.own_death_item, 6, "the screen lost the weapon");
    assert_eq!(c.own_death_range_cm, 1_337, "the screen lost the range");
    assert_eq!(c.own_death_alive_s, Some(4_321), "the screen lost the life");
    let q = sim_core::movement::POS_XZ_Q;
    let fell = (40_000.0 * q, 25_000.0 * q);
    assert_eq!(c.death_marker, Some(fell), "the server's marker is ours");

    // A stranger's death while we are down must not rewrite our screen.
    let len = encode_event_death(0x5D, 0x6E, DEATH_BY_HAND, 1, 100, 9, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert!(c.dead, "a stranger's death closed our screen");
    assert_eq!(
        c.own_death_killer, 0x4C,
        "a stranger's death rewrote our death screen"
    );
    assert_eq!(
        c.own_death_alive_s,
        Some(4_321),
        "a stranger's life rewrote ours"
    );

    // The wake answers it. A beach wake leaves `woke_on_bag` false, and
    // that outlives the screen on purpose — it is the only moment the
    // fact is worth anything to a player who asked for a bag.
    let len = encode_event_respawn(false, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert!(!c.dead, "the wake must close the screen");
    assert!(!c.woke_on_bag, "a beach wake is not a bag wake");
    // The marker outlives the wake (Rust's: until the next death).
    assert_eq!(
        c.death_marker,
        Some(fell),
        "the respawn took the death marker"
    );
}

/// **Coming back to a body that is already dead** (v116): logged off on the
/// death screen, or killed asleep. The server says the screen again to us
/// alone — the screen opens with its facts and the feed stays quiet, since
/// nobody just died — and a marker of `None` clears a stale one.
#[test]
fn a_join_onto_a_corpse_opens_the_screen_without_a_feed_line() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let len = encode_event_dead(0x4C, DEATH_BY_BULLET, 21, 4_130, None, &mut buf).unwrap();
    let flags = feed(&mut c, &buf[..len]);
    assert!(c.dead, "the screen did not open");
    assert_eq!(flags & APPLIED_DEATH, 0, "a join is not a kill");
    assert_eq!(c.pop_death(), None, "a join put a line in the kill feed");
    assert_eq!(c.own_death_killer, 0x4C);
    assert_eq!(c.own_death_cause, DEATH_BY_BULLET);
    assert_eq!(c.own_death_item, 21);
    assert_eq!(c.own_death_range_cm, 4_130);
    assert_eq!(c.own_death_alive_s, None, "an untimed life read as timed");

    let len = encode_event_death_mark(Some((1, 2)), &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert!(c.death_marker.is_some());
    let len = encode_event_death_mark(None, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.death_marker, None, "the server said no marker");
}

/// The bag set: dropped, repeated, replaced by a sync walk, removed, and
/// an unknown removal that must disturb nothing.
#[test]
fn the_bag_set_adds_syncs_and_removes() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert!(c.bags.entries().is_empty(), "no bag has been announced yet");

    let bag = WireBag {
        id: 77,
        qx: 1_000,
        qy: 2_000,
        qz: 3_000,
        kind: 0,
    };
    let len = encode_event_bag_dropped(&bag, &mut buf).unwrap();
    assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_BAGS, APPLIED_BAGS);
    assert_eq!(c.bags.entries().len(), 1, "the bag set must hold it");
    assert_eq!(c.bags.entries()[0].id, 77, "bag id mismatch");

    // The same bag again is not a second bag.
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.bags.entries().len(),
        1,
        "a repeat must not double the set"
    );

    // A sync walk with reset replaces whatever the client believed.
    let synced = [
        WireBag {
            id: 91,
            qx: 4,
            qy: 5,
            qz: 6,
            kind: 0,
        },
        WireBag {
            id: 92,
            qx: 7,
            qy: 8,
            qz: 9,
            kind: 0,
        },
    ];
    let len = encode_event_bag_sync(true, &synced, &mut buf).unwrap();
    assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_BAGS, APPLIED_BAGS);
    let ids: Vec<u32> = c.bags.entries().iter().map(|b| b.id).collect();
    assert_eq!(ids, vec![91, 92], "the walk replaces the set it resets");

    let len = encode_event_bag_removed(91, BAG_GONE_EMPTIED as u8, &mut buf).unwrap();
    assert_eq!(feed(&mut c, &buf[..len]) & APPLIED_BAGS, APPLIED_BAGS);
    let ids: Vec<u32> = c.bags.entries().iter().map(|b| b.id).collect();
    assert_eq!(ids, vec![92], "the wrong bag was removed");

    // A removal for a bag this client never heard of changes nothing.
    let len = encode_event_bag_removed(9_999, BAG_GONE_DESPAWN as u8, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let ids: Vec<u32> = c.bags.entries().iter().map(|b| b.id).collect();
    assert_eq!(ids, vec![92], "an unknown removal disturbed the set");
}

/// The decode-side narrowing (NOW.md §5b): a `why` or `reason` the sim's
/// ledger has no name for is refused at the pump — counted
/// (`event_errors`), dropped, applied to nothing, never a panic. The wire
/// widths hold values past both ledgers (`BAG_GONE_*` tops at 2 in 2 bits,
/// `REFUSE_C_*` at 3 in 4), so the patterns are forgeable; until
/// 2026-08-17 they decoded intact and reached the HUD as values no rule
/// owns.
///
/// **The forge is bit-exact and paired with a control**, because a frame
/// corrupted at large would be refused for any number of reasons and
/// prove nothing about this one. The event header is 11 bits (`KIND_BITS`
/// 4 + `SUB_BITS` 7, LSB-first). Bag removal: `id` at bits 11..42, `why`
/// at 43..44 — byte 5, offsets 3–4. Consume refusal: `reason` at bits
/// 11..14 — byte 1, offsets 3–6.
#[test]
fn a_forged_refusal_reason_is_counted_and_dropped_at_the_pump() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    // A bag this client knows about, so a removal has something to lose.
    let bag = WireBag {
        id: 11,
        qx: 1_000,
        qy: 2_000,
        qz: 3_000,
        kind: 0,
    };
    let len = encode_event_bag_dropped(&bag, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.bags.entries().len(), 1);

    let len = encode_event_bag_removed(11, BAG_GONE_EMPTIED as u8, &mut buf).unwrap();
    // Control: flip why 1 → 2 (`BAG_GONE_EVICTED`), a value this build
    // knows. It must decode and remove the bag, which is what proves the
    // forge below is refused for its value and not for the tampering.
    let mut control = buf[..len].to_vec();
    control[5] = (control[5] & !0b0000_1000) | 0b0001_0000;
    assert!(
        c.on_stream(&control).is_ok(),
        "the control must decode, or the forge below proves nothing"
    );
    assert!(c.bags.entries().is_empty(), "and it must remove the bag");

    // Re-announce, then forge: both why bits set — the fourth value,
    // which no BAG_GONE_* names.
    let len2 = encode_event_bag_dropped(&bag, &mut buf).unwrap();
    feed(&mut c, &buf[..len2]);
    let errors_before = c.event_errors;
    let len = encode_event_bag_removed(11, BAG_GONE_EMPTIED as u8, &mut buf).unwrap();
    let mut forged = buf[..len].to_vec();
    forged[5] |= 0b0001_1000;
    assert!(
        c.on_stream(&forged).is_err(),
        "why == 3 names no BAG_GONE_* and must be refused, not applied"
    );
    assert_eq!(
        c.event_errors,
        errors_before + 1,
        "the drop must be counted"
    );
    assert_eq!(c.bags.entries().len(), 1, "and the bag must survive it");

    // The consume refusal: one past the highest live code, inside the 4-bit
    // width, against a control at that code.
    const TOP: u8 = sim_core::survival::REFUSE_C_MAX as u8;
    const { assert!(TOP + 1 < 16, "a forged reason must still fit the field") };
    let len = protocol::encode_event_consume_refused(2, &mut buf).unwrap();
    let mut control = buf[..len].to_vec();
    control[1] = (control[1] & !0b0111_1000) | (TOP << 3);
    assert!(
        c.on_stream(&control).is_ok(),
        "the control must decode, or the forge below proves nothing"
    );
    assert_eq!(c.pop_consume_refusal(), Some(TOP), "and reach the ring");

    let errors_before = c.event_errors;
    let mut forged = buf[..len].to_vec();
    forged[1] = (forged[1] & !0b0111_1000) | ((TOP + 1) << 3);
    assert!(
        c.on_stream(&forged).is_err(),
        "a reason that names no REFUSE_C_* must be refused, not toasted"
    );
    assert_eq!(
        c.event_errors,
        errors_before + 1,
        "the drop must be counted"
    );
    assert_eq!(
        c.pop_consume_refusal(),
        None,
        "and nothing may reach the ring"
    );
}

/// The struct-hit readout, including the one field the wire does not
/// carry: `max` is resolved from the def table this client holds, and a
/// row it has not received yet reports 0 rather than a guess.
#[test]
fn a_struct_hit_carries_its_address_and_never_guesses_a_maximum() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    // Address and payload all distinct: cell (12, 34), level 5, loc 1,
    // row 9, 40 damage, 60 left.
    let len = encode_event_struct_hit(false, 12, 34, 5, 1, 9, 40, 60, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let (cx, cz, level, loc, left, max) = c.struct_hit;
    assert_eq!(
        (cx, cz, level, loc),
        (12, 34, 5, 1),
        "struct-hit address mismatch"
    );
    assert_eq!(left, 60, "struct-hit hp-left mismatch");
    assert_eq!(
        max, 0,
        "a row whose defs have not arrived must report max 0, never a guess"
    );
    // Broadcast to the island (wire v77), so it is nobody's hitmarker.
    assert_eq!(
        c.pop_hit(),
        None,
        "anyone's raid must not light this crosshair"
    );
}

/// The raider's own hitmarker is the `EV_HIT` with no victim sent to them
/// alone — no rung, because a wall is not a body — and the island's
/// `StructHit` behind it is then latched as their own wall for the HUD.
#[test]
fn an_own_raid_hit_marks_and_latches_the_wall() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let len = encode_event_hit(NO_VICTIM, Part::Chest, 40, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let len = encode_event_struct_hit(false, 12, 34, 5, 1, 9, 40, 60, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_ne!(
        c.applied2() & APPLIED2_OWN_STRUCT_HIT,
        0,
        "the wall is this player's"
    );
    assert_eq!(
        c.pop_hit(),
        Some(HitFact {
            victim: NO_VICTIM,
            part: None,
            damage: 40
        }),
        "the raider's hitmarker has no rung"
    );
    assert_eq!(c.own_struct_hit.0, 12);
    assert_eq!(c.own_struct_hit.4, 60);
}

/// A structure's exact hp (wire v102) reaches the mirror with its record,
/// a blow moves it to `left`, and a repair writes it back on the store its
/// bit names only — a door and its doorway share one address, and the
/// hammer quotes a repair off this hp and the defs drip's percent.
#[test]
fn structure_hp_crosses_and_follows_hits_and_repairs() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let (len, _) = encode_event_piece_defs(&BuildContent::probe_fixture(), 0, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.piece_defs.repair_pct, 100,
        "the price rides the defs drip"
    );

    let at = (12u16, 34u16, 0u8, LOC_EDGE_XLO);
    let wall = PieceRec {
        cx: at.0,
        cz: at.1,
        level: at.2,
        loc: at.3,
        row: 3,
        hp: 80,
        ..PieceRec::default()
    };
    let door = DeployRec {
        cx: at.0,
        cz: at.1,
        level: at.2,
        loc: at.3,
        row: 0,
        hp: 200,
        ..DeployRec::default()
    };
    let len =
        encode_event_piece_sync(true, &[(wall, sim_core::frame::Frame::ZERO)], &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let len = encode_event_deploy_sync(true, &[door], &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    let hps = |c: &ClientCore| (c.pieces.entries()[0].hp, c.deploys.entries()[0].hp);
    assert_eq!(hps(&c), (80, 200), "each record's hp crossed");

    let len = encode_event_struct_hit(false, at.0, at.1, at.2, at.3, 3, 20, 60, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        hps(&c),
        (60, 200),
        "the doorway took the blow, not the door"
    );

    let len =
        encode_event_piece_repaired(true, at.0, at.1, at.2, at.3, 0, 40, 240, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        hps(&c),
        (60, 240),
        "mending the door leaves the doorway hurt"
    );
    assert!(c.pieces.entries()[0].dmg > 0, "and still drawn hurt");

    let len =
        encode_event_piece_repaired(false, at.0, at.1, at.2, at.3, 3, 40, 100, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(hps(&c), (100, 240));
    assert_eq!(c.pieces.entries()[0].dmg, 0);
}

/// Vitals, and the reading that must be refused rather than clamped: the
/// meters are absolute and a value past its own maximum is a frame this
/// client cannot have been sent.
#[test]
fn vitals_apply_and_an_impossible_reading_is_refused() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    // Four distinct numbers, so a food/water or value/max transposition
    // cannot pass.
    let len = encode_event_vitals(30, 45, 90, 120, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.food, 30, "food mismatch");
    assert_eq!(c.water, 45, "water mismatch");
    assert_eq!(c.max_food, 90, "max food mismatch");
    assert_eq!(c.max_water, 120, "max water mismatch");

    // Past its own maximum: refused at the encoder, so the frame cannot be
    // built at all. The decoder's half of the same rule is `decode_event`'s
    // and is exercised by `test_decode_is_total`.
    assert!(
        encode_event_vitals(200, 45, 90, 120, &mut buf).is_err(),
        "a meter past its own maximum must not encode"
    );
}

/// Garbage in, refusal out — never a panic and never a silent apply. The
/// browser path reported this as bit 31; the desktop path reads the
/// `Result`, which is the same fact with a type on it.
#[test]
fn garbage_is_refused_rather_than_applied() {
    let mut c = core();
    assert!(c.on_stream(&[0xff; 12]).is_err(), "garbage must not decode");
    assert!(
        c.on_stream(&[]).is_err(),
        "an empty message must not decode"
    );
    // And the state is untouched: a refused frame is not a partial apply.
    assert_eq!(c.cont_kind, CONT_SELF);
    assert_eq!(c.pop_hit(), None);
    assert!(!c.dead);
}

/// A swing crosses whole and drains exactly once.
///
/// The payload is one `u32` and the failure it can have is positional in a
/// different way from the packed events: a field read one bit narrow halves
/// the id, one bit wide doubles it, and either way the arc plays on the
/// wrong body or on none. The fixture id is chosen with bits in all four
/// bytes for exactly that (`goldens::event_swing`).
///
/// Mutants: `w.read(32)` → `w.read(31)` in the decoder and the id comes
/// back halved; drop `swing_len -= 1` in `pop_swing` and the drains-once
/// half fails.
#[test]
fn a_swing_crosses_whole_and_drains_once() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert_eq!(c.pop_swing(), None, "the swing ring starts empty");

    let swinger = protocol::goldens::event_swing();
    let len = encode_event_swing(swinger, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(
        c.pop_swing(),
        Some(swinger),
        "the swinger arrived at the wrong width or in the wrong seat"
    );
    assert_eq!(c.pop_swing(), None, "the swing ring must drain");
}

/// **The swing ring is bounded and says so** (wall 4).
///
/// A broadcast lane has no upper bound on how many bodies swing in the
/// window between two frames, so the ring's overflow policy is load-bearing
/// rather than theoretical. It is drop-OLDEST, and the assertion is about
/// IDENTITY and not merely count: a ring that kept the oldest would also
/// return `SWING_RING` entries and would draw the arcs that already
/// finished instead of the ones that just started.
///
/// Red-proof: swap the drop-oldest block for an early `continue` (drop
/// newest) and the identity assert fails while the count assert still
/// passes — which is exactly why counting alone is not the gate.
#[test]
fn the_swing_ring_is_bounded_and_says_so() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let n = client_core::core::SWING_RING + 3;
    for i in 0..n {
        let len = encode_event_swing(1000 + i as u32, &mut buf).unwrap();
        feed(&mut c, &buf[..len]);
    }
    let mut got = Vec::new();
    while let Some(s) = c.pop_swing() {
        got.push(s);
    }
    assert_eq!(
        got.len(),
        client_core::core::SWING_RING,
        "the ring must hold exactly its cap, never grow"
    );
    let want: Vec<u32> = (n - client_core::core::SWING_RING..n)
        .map(|i| 1000 + i as u32)
        .collect();
    assert_eq!(
        got, want,
        "drop-oldest: the ring must keep the NEWEST swings, in order"
    );
}

/// Wire v94: a fire arrow's fire crosses whole, the same fire restated (a
/// join, a resync) stays one fire, and one already out is not listed.
#[test]
fn a_fire_crosses_whole_and_a_restated_one_stays_one() {
    let mut c = core();
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let want = Fire {
        qx: 0x9C41,
        qy: -207,
        qz: 0x3A17,
        until: 5_000,
    };
    let len = encode_event_fire(want.qx, want.qy, want.qz, want.until, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    feed(&mut c, &buf[..len]);
    assert_eq!(c.fires().copied().collect::<Vec<_>>(), vec![want]);

    // Its deadline is the server tick this core starts at: out already.
    let len = encode_event_fire(100, 0, 200, 0, &mut buf).unwrap();
    feed(&mut c, &buf[..len]);
    assert_eq!(c.fires().count(), 1, "a burnt-out fire is not drawn");
}
