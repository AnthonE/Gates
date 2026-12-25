//! `test_protocol_golden` (DESIGN.md §12, CLAUDE.md wall 6): every packet
//! type's encoding is byte-stable against checked-in fixtures, decodes
//! back to exactly what was encoded, and the decoder is total — arbitrary
//! corruption never panics it. Changed the wire on purpose? Bump
//! `PROTO_VER` and run `cargo run -p protocol --example gen_goldens`.

use protocol::goldens::{
    action_access, action_access_crew, action_cancel, action_consume, action_container,
    action_container_close, action_container_wear, action_container_world, action_craft,
    action_demolish, action_deploy, action_feed, action_move, action_move_box, action_move_wear,
    action_move_world, action_place, action_repair_deploy, action_repair_piece, action_research,
    action_respawn, action_throw_deploy, action_throw_piece, action_unlock, action_upgrade,
    action_use, auth, challenge, chat, event_auth, event_bag_dropped, event_bag_removed,
    event_bag_sync, event_bags, event_build_refused, event_catalog, event_charge_placed_deploy,
    event_charge_placed_piece, event_chat, event_consume_refused, event_consumed, event_cont_close,
    event_cont_sync, event_cont_sync_wear, event_cont_sync_world, event_craft_done, event_craft_q,
    event_craft_refused, event_death, event_deploy_defs, event_deploy_defs_heat_cm,
    event_deploy_placed, event_deploy_refused, event_deploy_sync, event_door, event_drank,
    event_gather, event_gather_refused, event_gitem_sync, event_health, event_hit, event_hurt,
    event_impact, event_inv, event_knock, event_known, event_move_refused, event_move_refused_wear,
    event_moved, event_oven_lit, event_oven_out, event_piece_defs, event_piece_placed,
    event_piece_repaired_deploy, event_piece_repaired_piece, event_piece_sync, event_recipes,
    event_recovered, event_reload, event_reload_refused, event_removed, event_research,
    event_research_refused, event_research_rows, event_respawn, event_shot, event_slot_change,
    event_slot_sync, event_stock, event_struct_hit_deploy, event_struct_hit_piece, event_swing,
    event_vitals, event_weak_mark, event_wounded, hello, hello_spectate, input_acks_only,
    input_full, refuse_full, snapshot_cap, snapshot_delta, snapshot_keyframe, watch, welcome,
    SnapshotCase, FIXTURES,
};
use protocol::{
    decode_action, decode_auth, decode_challenge, decode_chat, decode_event, decode_hello,
    decode_input, decode_refuse, decode_snapshot, decode_welcome, encode_action_access,
    encode_action_cancel, encode_action_consume, encode_action_container, encode_action_craft,
    encode_action_demolish, encode_action_deploy, encode_action_drink, encode_action_feed,
    encode_action_loot, encode_action_move, encode_action_pickup, encode_action_place,
    encode_action_reload, encode_action_repair, encode_action_research, encode_action_respawn,
    encode_action_throw, encode_action_unlock, encode_action_upgrade, encode_action_use,
    encode_auth, encode_challenge, encode_chat, encode_event_auth, encode_event_bag_dropped,
    encode_event_bag_removed, encode_event_bag_sync, encode_event_bags, encode_event_build_refused,
    encode_event_catalog, encode_event_charge_placed, encode_event_chat,
    encode_event_consume_refused, encode_event_consumed, encode_event_cont_sync,
    encode_event_craft_done, encode_event_craft_q, encode_event_craft_refused, encode_event_death,
    encode_event_deploy_defs, encode_event_deploy_placed, encode_event_deploy_refused,
    encode_event_deploy_sync, encode_event_door, encode_event_drank, encode_event_gather,
    encode_event_gather_refused, encode_event_gitem_sync, encode_event_health, encode_event_hit,
    encode_event_hurt, encode_event_impact, encode_event_inv, encode_event_knock,
    encode_event_known, encode_event_move_refused, encode_event_moved, encode_event_oven,
    encode_event_piece_defs, encode_event_piece_placed, encode_event_piece_repaired,
    encode_event_piece_sync, encode_event_recipes, encode_event_recovered, encode_event_reload,
    encode_event_reload_refused, encode_event_removed, encode_event_research,
    encode_event_research_refused, encode_event_research_rows, encode_event_respawn,
    encode_event_shot, encode_event_slot_change, encode_event_slot_sync, encode_event_stock,
    encode_event_struct_hit, encode_event_swing, encode_event_vitals, encode_event_weak_mark,
    encode_event_wounded, encode_hello, encode_input, encode_refuse, encode_snapshot,
    encode_welcome, peek_kind, ActionMsg, ChatMsg, EventMsg, InputDatagram, InvSlot, WireError,
    BAG_SYNC_BATCH, CATALOG_BATCH, CONT_SYNC_BATCH, DEPLOY_SYNC_BATCH, GITEM_SYNC_BATCH,
    KIND_ACTION, KIND_AUTH, KIND_BITS, KIND_CHALLENGE, KIND_CHAT, KIND_EVENT, KIND_HELLO,
    KIND_INPUT, KIND_REFUSE, KIND_SNAPSHOT, KIND_WELCOME, MAX_EVENT_MSG_BYTES, PIECE_DEFS_BATCH,
    PIECE_SYNC_BATCH, RECIPE_BATCH, RESEARCH_BATCH, SLOT_SYNC_BATCH,
};
use sim_core::input::InputFrame;
use sim_core::limits::DATAGRAM_BUDGET_BYTES;
use sim_core::rng::Pcg32;

const GOLDEN: [&[u8]; 208] = [
    include_bytes!("golden/input_acks_only.bin"),
    include_bytes!("golden/input_full.bin"),
    include_bytes!("golden/snapshot_keyframe.bin"),
    include_bytes!("golden/snapshot_delta.bin"),
    include_bytes!("golden/snapshot_cap.bin"),
    include_bytes!("golden/hello.bin"),
    include_bytes!("golden/welcome.bin"),
    include_bytes!("golden/refuse_full.bin"),
    include_bytes!("golden/event_gather.bin"),
    include_bytes!("golden/event_inv.bin"),
    include_bytes!("golden/event_slot_harvested.bin"),
    include_bytes!("golden/event_slot_respawned.bin"),
    include_bytes!("golden/event_slot_sync.bin"),
    include_bytes!("golden/event_catalog.bin"),
    include_bytes!("golden/event_weak_mark.bin"),
    include_bytes!("golden/event_craft_q.bin"),
    include_bytes!("golden/event_craft_done.bin"),
    include_bytes!("golden/event_craft_refused.bin"),
    include_bytes!("golden/event_recipes.bin"),
    include_bytes!("golden/action_craft.bin"),
    include_bytes!("golden/action_cancel.bin"),
    include_bytes!("golden/action_place.bin"),
    include_bytes!("golden/event_piece_placed.bin"),
    include_bytes!("golden/event_piece_sync.bin"),
    include_bytes!("golden/event_build_refused.bin"),
    include_bytes!("golden/event_piece_defs.bin"),
    include_bytes!("golden/action_deploy.bin"),
    include_bytes!("golden/action_feed.bin"),
    include_bytes!("golden/event_deploy_placed.bin"),
    include_bytes!("golden/event_deploy_sync.bin"),
    include_bytes!("golden/event_deploy_refused.bin"),
    include_bytes!("golden/event_deploy_defs.bin"),
    include_bytes!("golden/event_piece_removed.bin"),
    include_bytes!("golden/event_deploy_removed.bin"),
    include_bytes!("golden/event_stock.bin"),
    include_bytes!("golden/action_use.bin"),
    include_bytes!("golden/action_access.bin"),
    include_bytes!("golden/event_door.bin"),
    include_bytes!("golden/action_upgrade.bin"),
    include_bytes!("golden/chat.bin"),
    include_bytes!("golden/event_chat.bin"),
    include_bytes!("golden/event_hit.bin"),
    include_bytes!("golden/event_health.bin"),
    include_bytes!("golden/event_death.bin"),
    include_bytes!("golden/action_loot.bin"),
    include_bytes!("golden/event_bag_dropped.bin"),
    include_bytes!("golden/event_bag_sync.bin"),
    include_bytes!("golden/event_bag_removed.bin"),
    include_bytes!("golden/event_struct_hit_piece.bin"),
    include_bytes!("golden/event_struct_hit_deploy.bin"),
    include_bytes!("golden/event_vitals.bin"),
    include_bytes!("golden/event_consumed.bin"),
    include_bytes!("golden/event_consume_refused.bin"),
    include_bytes!("golden/action_consume.bin"),
    include_bytes!("golden/event_drank.bin"),
    include_bytes!("golden/action_drink.bin"),
    include_bytes!("golden/event_respawn.bin"),
    include_bytes!("golden/action_respawn.bin"),
    include_bytes!("golden/action_move.bin"),
    include_bytes!("golden/event_moved.bin"),
    include_bytes!("golden/event_move_refused.bin"),
    include_bytes!("golden/action_move_box.bin"),
    include_bytes!("golden/action_container.bin"),
    include_bytes!("golden/action_container_close.bin"),
    include_bytes!("golden/event_cont_sync.bin"),
    include_bytes!("golden/event_cont_close.bin"),
    include_bytes!("golden/action_repair_piece.bin"),
    include_bytes!("golden/action_repair_deploy.bin"),
    include_bytes!("golden/event_piece_repaired_piece.bin"),
    include_bytes!("golden/event_piece_repaired_deploy.bin"),
    include_bytes!("golden/action_throw_piece.bin"),
    include_bytes!("golden/action_throw_deploy.bin"),
    include_bytes!("golden/event_charge_placed_piece.bin"),
    include_bytes!("golden/event_charge_placed_deploy.bin"),
    include_bytes!("golden/challenge.bin"),
    include_bytes!("golden/auth.bin"),
    include_bytes!("golden/event_oven_lit.bin"),
    include_bytes!("golden/event_oven_out.bin"),
    include_bytes!("golden/event_knock.bin"),
    include_bytes!("golden/event_auth.bin"),
    include_bytes!("golden/action_access_crew.bin"),
    include_bytes!("golden/action_demolish.bin"),
    include_bytes!("golden/event_shot.bin"),
    include_bytes!("golden/action_container_world.bin"),
    include_bytes!("golden/action_move_world.bin"),
    include_bytes!("golden/event_cont_sync_world.bin"),
    include_bytes!("golden/action_unlock.bin"),
    include_bytes!("golden/event_research_rows.bin"),
    include_bytes!("golden/event_research.bin"),
    include_bytes!("golden/event_research_refused.bin"),
    include_bytes!("golden/event_known.bin"),
    include_bytes!("golden/action_research.bin"),
    include_bytes!("golden/event_gather_refused.bin"),
    include_bytes!("golden/event_bags.bin"),
    include_bytes!("golden/event_impact.bin"),
    include_bytes!("golden/event_swing.bin"),
    include_bytes!("golden/action_container_wear.bin"),
    include_bytes!("golden/action_move_wear.bin"),
    include_bytes!("golden/event_cont_sync_wear.bin"),
    include_bytes!("golden/event_move_refused_wear.bin"),
    include_bytes!("golden/action_pickup.bin"),
    include_bytes!("golden/event_hurt.bin"),
    include_bytes!("golden/action_reload.bin"),
    include_bytes!("golden/event_reload.bin"),
    include_bytes!("golden/event_reload_refused.bin"),
    include_bytes!("golden/event_wounded.bin"),
    include_bytes!("golden/event_recovered.bin"),
    include_bytes!("golden/event_gitem_sync.bin"),
    include_bytes!("golden/action_assist.bin"),
    include_bytes!("golden/event_assist.bin"),
    include_bytes!("golden/action_rotate.bin"),
    include_bytes!("golden/event_env.bin"),
    include_bytes!("golden/event_exposure.bin"),
    include_bytes!("golden/event_slot_grow_sync.bin"),
    include_bytes!("golden/event_howl.bin"),
    include_bytes!("golden/event_skins.bin"),
    include_bytes!("golden/event_skins_owned.bin"),
    include_bytes!("golden/action_reskin.bin"),
    include_bytes!("golden/action_skins_refresh.bin"),
    include_bytes!("golden/hello_spectate.bin"),
    include_bytes!("golden/watch.bin"),
    include_bytes!("golden/event_tag.bin"),
    include_bytes!("golden/event_vend_offers.bin"),
    include_bytes!("golden/event_vend.bin"),
    include_bytes!("golden/event_vend_refused.bin"),
    include_bytes!("golden/action_vend.bin"),
    include_bytes!("golden/event_card_doors.bin"),
    include_bytes!("golden/event_swipe_refused.bin"),
    include_bytes!("golden/action_swipe.bin"),
    include_bytes!("golden/event_hostile.bin"),
    include_bytes!("golden/action_pick.bin"),
    include_bytes!("golden/event_sentry_lock.bin"),
    include_bytes!("golden/event_gate_spawn.bin"),
    include_bytes!("golden/action_respawn_gate.bin"),
    include_bytes!("golden/event_heard.bin"),
    include_bytes!("golden/event_lodged_sync.bin"),
    include_bytes!("golden/event_ammo.bin"),
    include_bytes!("golden/event_fire.bin"),
    include_bytes!("golden/event_work_def.bin"),
    include_bytes!("golden/event_work_state.bin"),
    include_bytes!("golden/event_work.bin"),
    include_bytes!("golden/event_arc_refused.bin"),
    include_bytes!("golden/action_arc.bin"),
    include_bytes!("golden/event_arc_place.bin"),
    include_bytes!("golden/event_arc_text.bin"),
    include_bytes!("golden/event_arc_dials.bin"),
    include_bytes!("golden/event_glyphs.bin"),
    include_bytes!("golden/event_mech_solved.bin"),
    include_bytes!("golden/event_alphabet.bin"),
    include_bytes!("golden/action_drop.bin"),
    include_bytes!("golden/action_respawn_at.bin"),
    include_bytes!("golden/event_worn.bin"),
    include_bytes!("golden/action_treat.bin"),
    include_bytes!("golden/event_plant.bin"),
    include_bytes!("golden/event_stump_grubbed.bin"),
    include_bytes!("golden/action_take_stock.bin"),
    include_bytes!("golden/action_give.bin"),
    include_bytes!("golden/action_unload.bin"),
    include_bytes!("golden/event_item_desc.bin"),
    include_bytes!("golden/action_fasttrack.bin"),
    include_bytes!("golden/event_standing.bin"),
    include_bytes!("golden/event_bank.bin"),
    include_bytes!("golden/event_node_stage.bin"),
    include_bytes!("golden/event_agent.bin"),
    include_bytes!("golden/action_team.bin"),
    include_bytes!("golden/event_team.bin"),
    include_bytes!("golden/voice_up.bin"),
    include_bytes!("golden/voice.bin"),
    include_bytes!("golden/event_report.bin"),
    include_bytes!("golden/event_dead.bin"),
    include_bytes!("golden/event_death_mark.bin"),
    include_bytes!("golden/action_shop.bin"),
    include_bytes!("golden/event_shop.bin"),
    include_bytes!("golden/event_shop_result.bin"),
    include_bytes!("golden/event_achievement.bin"),
    include_bytes!("golden/action_wheel.bin"),
    include_bytes!("golden/action_slots.bin"),
    include_bytes!("golden/event_wheel_spin.bin"),
    include_bytes!("golden/event_wheel_bet.bin"),
    include_bytes!("golden/event_wheel_paid.bin"),
    include_bytes!("golden/event_slots.bin"),
    include_bytes!("golden/action_sit.bin"),
    include_bytes!("golden/action_place_at.bin"),
    include_bytes!("golden/action_place_free.bin"),
    include_bytes!("golden/event_plant_gone.bin"),
    include_bytes!("golden/event_plant_sync.bin"),
    include_bytes!("golden/action_plant_bed.bin"),
    include_bytes!("golden/action_plant_ground.bin"),
    include_bytes!("golden/action_tend.bin"),
    include_bytes!("golden/event_vessel.bin"),
    include_bytes!("golden/event_caption.bin"),
    include_bytes!("golden/action_attach.bin"),
    include_bytes!("golden/action_detach.bin"),
    include_bytes!("golden/event_turret.bin"),
    include_bytes!("golden/action_wire.bin"),
    include_bytes!("golden/action_unwire.bin"),
    include_bytes!("golden/event_wire.bin"),
    include_bytes!("golden/hello_commander.bin"),
    include_bytes!("golden/event_crew.bin"),
    include_bytes!("golden/event_healed.bin"),
    include_bytes!("golden/action_repair_item.bin"),
    include_bytes!("golden/action_bag_give.bin"),
    include_bytes!("golden/action_pins.bin"),
    include_bytes!("golden/event_team_pins.bin"),
    include_bytes!("golden/event_bag_given.bin"),
    include_bytes!("golden/event_beacon.bin"),
    include_bytes!("golden/event_beacon_gone.bin"),
    include_bytes!("golden/event_claim.bin"),
];

fn encode_case(case: &SnapshotCase) -> ([u8; DATAGRAM_BUDGET_BYTES], usize) {
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    let len = encode_snapshot(
        &case.header,
        case.removed,
        case.entities(),
        case.baseline(),
        &mut buf,
    )
    .expect("golden case encodes");
    (buf, len)
}

fn golden_input(dg: &InputDatagram, fixture: &[u8], name: &str) {
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    let len = encode_input(dg, &mut buf).expect("golden case encodes");
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
    assert_eq!(peek_kind(fixture).unwrap(), KIND_INPUT);
    let back = decode_input(fixture).expect("fixture decodes");
    assert_eq!(&back, dg, "{name}: decode mismatch");
}

fn golden_snapshot(case: &SnapshotCase, fixture: &[u8], name: &str) {
    let (buf, len) = encode_case(case);
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
    assert_eq!(peek_kind(fixture).unwrap(), KIND_SNAPSHOT);
    let back = decode_snapshot(fixture, case.baseline()).expect("fixture decodes");
    assert_eq!(back.header, case.header, "{name}: header mismatch");
    assert_eq!(back.removed(), case.removed, "{name}: removals mismatch");
    assert_eq!(back.entities(), case.entities(), "{name}: entity mismatch");
}

/// Dispatch fixture `$i` and record that it was dispatched.
///
/// **The recording is the whole point.** `golden_action(GOLDEN[n],
/// FIXTURES[n])` written out by hand is a line that can simply be
/// missing, and a missing line looks like nothing at all — which is how
/// the four v51 wear goldens sat in the manifest unchecked. Routing every
/// dispatcher through one marker turns "did anybody look at this fixture"
/// into an assertion instead of a reading of the ladder.
macro_rules! g {
    ($seen:ident, $f:ident, $i:expr) => {{
        $seen[$i] = true;
        $f(GOLDEN[$i], FIXTURES[$i]);
    }};
}

/// `g!` for the two dispatchers that take the decoded payload as well —
/// the input and snapshot lanes, which compare against a constructed
/// case rather than re-encoding from the fixture's own bytes.
macro_rules! gp {
    ($seen:ident, $f:ident, $case:expr, $i:expr) => {{
        $seen[$i] = true;
        $f($case, GOLDEN[$i], FIXTURES[$i]);
    }};
}

#[test]
fn test_protocol_golden() {
    // Which fixtures the ladder below actually reached. Hand-written
    // dispatch lines can simply be absent, and an absent line looks like
    // nothing — see the coverage loop at the end for the four that were.
    let mut seen = [false; FIXTURES.len()];
    gp!(seen, golden_input, &input_acks_only(), 0);
    gp!(seen, golden_input, &input_full(), 1);
    gp!(seen, golden_snapshot, &snapshot_keyframe(), 2);
    gp!(seen, golden_snapshot, &snapshot_delta(), 3);
    gp!(seen, golden_snapshot, &snapshot_cap(), 4);
    g!(seen, golden_stream, 5);
    g!(seen, golden_stream, 6);
    g!(seen, golden_stream, 7);
    for i in 8..19 {
        g!(seen, golden_event, i);
    }
    g!(seen, golden_action, 19);
    g!(seen, golden_action, 20);
    g!(seen, golden_action, 21);
    for i in 22..26 {
        g!(seen, golden_event, i);
    }
    g!(seen, golden_action, 26);
    g!(seen, golden_action, 27);
    for i in 28..35 {
        g!(seen, golden_event, i);
    }
    g!(seen, golden_action, 35);
    g!(seen, golden_action, 36);
    g!(seen, golden_event, 37);
    g!(seen, golden_action, 38);
    g!(seen, golden_chat, 39);
    for i in 40..44 {
        g!(seen, golden_event, i);
    }
    g!(seen, golden_action, 44);
    for i in 45..53 {
        g!(seen, golden_event, i);
    }
    g!(seen, golden_action, 53);
    g!(seen, golden_event, 54);
    g!(seen, golden_action, 55);
    g!(seen, golden_event, 56);
    g!(seen, golden_action, 57);
    g!(seen, golden_action, 58);
    g!(seen, golden_event, 59);
    g!(seen, golden_event, 60);
    g!(seen, golden_action, 61);
    g!(seen, golden_action, 62);
    g!(seen, golden_action, 63);
    g!(seen, golden_event, 64);
    g!(seen, golden_event, 65);
    g!(seen, golden_action, 66);
    g!(seen, golden_action, 67);
    g!(seen, golden_event, 68);
    g!(seen, golden_event, 69);
    g!(seen, golden_action, 70);
    g!(seen, golden_action, 71);
    g!(seen, golden_event, 72);
    g!(seen, golden_event, 73);
    // The handshake's two new messages (v27). Byte-stable and decode-exact
    // like every other, and they matter more than most: a signature is
    // computed over a nonce that arrived in one of them.
    g!(seen, golden_challenge, 74);
    g!(seen, golden_auth, 75);
    // The oven's two (v28), lit by a hand and out by itself — the actor is
    // what separates them and both bytes are pinned.
    g!(seen, golden_event, 76);
    g!(seen, golden_event, 77);
    // Lock v1's two new S→C lanes (v30), appended for the reason
    // `goldens::FIXTURES` states: the manifest is positional.
    g!(seen, golden_event, 78);
    g!(seen, golden_event, 79);
    // The crew half of `ACT_ACCESS` (v30): its own fixture, because the
    // op field picks which store the address means.
    g!(seen, golden_action, 80);
    // The seventeenth action (v30), the one that widened the lane.
    g!(seen, golden_action, 81);
    // The arrow becomes visible (v33): one broadcast carrying the shooter,
    // the aim and the round's ballistics.
    g!(seen, golden_event, 82);
    // World containers v0 (v37): the fourth container kind on its open,
    // its move and its sync. The value `3` was `Malformed` at both ends
    // through v36, so these three are the fixtures that spent the last of
    // the two bits. (This comment ended "there is no forgeable kind left
    // to test for" until v51 widened the field to three; there are three
    // again, and `lib.rs`'s restored decode case tests all of them.)
    g!(seen, golden_action, 83);
    g!(seen, golden_action, 84);
    g!(seen, golden_event, 85);
    // The bench ladder + tech tree (v38): the unlock action, the
    // research-rows drip, and the research lane's three events pinned
    // for the first time since they landed at v32.
    g!(seen, golden_action, 86);
    for i in 87..91 {
        g!(seen, golden_event, i);
    }
    // Every fixture in the manifest was dispatched above: the loop bounds
    // are hand-written, so a fixture added to `FIXTURES` and forgotten
    // here would be a golden nobody checks. This is the count that makes
    // that impossible to miss quietly.
    // The table verb's own action, kept through the 2026-08-15 integration:
    // the tree verb replaced this lane's other four fixtures and not this
    // one, and `encode_action_research` is still called by the client.
    g!(seen, golden_action, 91);
    // The gather refusal (v42) — item durability's wire window.
    g!(seen, golden_event, 92);
    // Bag choice v0 (v43): the own-fact bag list.
    g!(seen, golden_event, 93);
    // Surface marks v0 (v44): where an arrow stopped, and on what.
    g!(seen, golden_event, 94);
    g!(seen, golden_event, 95);
    // Armor v1 (v51): the four wear fixtures. **They were in the manifest
    // and nothing dispatched them** — added to `FIXTURES` and `GOLDEN`
    // together, so the length assert below was satisfied and the ladder
    // simply stopped at 95. Found by the coverage loop this pass added.
    g!(seen, golden_action, 96);
    g!(seen, golden_action, 97);
    g!(seen, golden_event, 98);
    g!(seen, golden_event, 99);
    // Arrow recovery v1 (v53): the pickup verb.
    g!(seen, golden_action, 100);
    g!(seen, golden_event, 101);
    // Reload v1 (v59): the verb and its two events.
    g!(seen, golden_action, 102);
    g!(seen, golden_event, 103);
    g!(seen, golden_event, 104);
    // Wounded v0 (v63): the fall and the getting up.
    g!(seen, golden_event, 105);
    g!(seen, golden_event, 106);
    g!(seen, golden_event, 107);
    g!(seen, golden_action, 108);
    g!(seen, golden_event, 109);
    g!(seen, golden_action, 110);
    g!(seen, golden_event, 111);
    g!(seen, golden_event, 112);
    g!(seen, golden_event, 113);
    // The pack call (v76).
    g!(seen, golden_event, 114);
    // Skins v0 (v77): the catalog drip, the owner's set, the two verbs.
    g!(seen, golden_event, 115);
    g!(seen, golden_event, 116);
    g!(seen, golden_action, 117);
    g!(seen, golden_action, 118);
    // Spectators (v79): the watcher's hello and the watch message.
    g!(seen, golden_stream, 119);
    g!(seen, golden_stream, 120);
    // Who a player id is (v85).
    g!(seen, golden_event, 121);
    // THE GATE's vendors (v86).
    g!(seen, golden_event, 122);
    g!(seen, golden_event, 123);
    g!(seen, golden_event, 124);
    g!(seen, golden_action, 125);
    // The ziggurat's card doors (v87).
    g!(seen, golden_event, 126);
    g!(seen, golden_event, 127);
    g!(seen, golden_action, 128);
    // Until when you are hostile (v89).
    g!(seen, golden_event, 129);
    // The bush pick (v91).
    g!(seen, golden_action, 130);
    // THE GATE as Rust's safe zone (v92): a sentry's lock, the respawn
    // point, and the verb that wakes there.
    g!(seen, golden_event, 131);
    g!(seen, golden_event, 132);
    g!(seen, golden_action, 133);
    // Another body's hands, heard (v93).
    g!(seen, golden_event, 134);
    // The arrows standing in bodies (v94), and which arrow a bow looses.
    g!(seen, golden_event, 135);
    g!(seen, golden_event, 136);
    // Where a fire arrow's fire burns (v94).
    g!(seen, golden_event, 137);
    // The arc (v95).
    g!(seen, golden_event, 138);
    g!(seen, golden_event, 139);
    g!(seen, golden_event, 140);
    g!(seen, golden_event, 141);
    g!(seen, golden_action, 142);
    // Speakers, stones and locks (v96).
    g!(seen, golden_event, 143);
    g!(seen, golden_event, 144);
    g!(seen, golden_event, 145);
    g!(seen, golden_event, 146);
    g!(seen, golden_event, 147);
    g!(seen, golden_event, 148);
    // Drop an item (v97).
    g!(seen, golden_action, 149);
    g!(seen, golden_action, 150);
    // What a body wears (v98).
    g!(seen, golden_event, 151);
    // A syringe on a downed body (v99).
    g!(seen, golden_action, 152);
    // One plant (v135), in v100's planter-beds slot.
    g!(seen, golden_event, 153);
    // A grubbed stump (v101).
    g!(seen, golden_event, 154);
    // Stock taken back out of a hearth (v101).
    g!(seen, golden_action, 155);
    // A stack handed to another player (v102).
    g!(seen, golden_action, 156);
    // A magazine emptied into the pack (v103).
    g!(seen, golden_action, 157);
    // An item's description line (v103).
    g!(seen, golden_event, 158);
    // A queued craft pulled to the head (v103).
    g!(seen, golden_action, 159);
    // One standings board (v104).
    g!(seen, golden_event, 160);
    // The way out through the exchange (v105).
    g!(seen, golden_event, 161);
    // Ore nodes crumbled past a stage (v106).
    g!(seen, golden_event, 162);
    // A declared agent's mark (v107).
    g!(seen, golden_event, 163);
    // A team verb and the receiver's team (v108).
    g!(seen, golden_action, 164);
    g!(seen, golden_event, 165);
    // Proximity voice (v113).
    g!(seen, golden_voice_up, 166);
    g!(seen, golden_voice, 167);
    // A far report (v113).
    g!(seen, golden_event, 168);
    // The death screen on the server (v116).
    g!(seen, golden_event, 169);
    g!(seen, golden_event, 170);
    // The compound shop (v118).
    g!(seen, golden_action, 171);
    g!(seen, golden_event, 172);
    g!(seen, golden_event, 173);
    // Achievements (v119).
    g!(seen, golden_event, 174);
    // THE GATE's casino (v123).
    g!(seen, golden_action, 175);
    g!(seen, golden_action, 176);
    g!(seen, golden_event, 177);
    g!(seen, golden_event, 178);
    g!(seen, golden_event, 179);
    g!(seen, golden_event, 180);
    // The casino's seats (v130).
    g!(seen, golden_action, 181);
    // The lattice placement verbs (v134).
    g!(seen, golden_action, 182);
    g!(seen, golden_action, 183);
    // Farming v2 (v135).
    g!(seen, golden_event, 184);
    g!(seen, golden_event, 185);
    g!(seen, golden_action, 186);
    g!(seen, golden_action, 187);
    g!(seen, golden_action, 188);
    // The water pass (v137).
    g!(seen, golden_event, 189);
    // Captions (v138).
    g!(seen, golden_event, 190);
    // Weapon attachments (v144).
    g!(seen, golden_action, 191);
    g!(seen, golden_action, 192);
    // The turret's own list (v146).
    g!(seen, golden_event, 193);
    // Electricity (v150).
    g!(seen, golden_action, 194);
    g!(seen, golden_action, 195);
    g!(seen, golden_event, 196);
    // An agent's commander (v154).
    g!(seen, golden_stream, 197);
    g!(seen, golden_event, 198);
    // A heal by another player (v157).
    g!(seen, golden_event, 199);
    // A worn item mended at a bench (v157).
    g!(seen, golden_action, 200);
    // A sleeping bag given to a teammate (v157).
    g!(seen, golden_action, 201);
    // A player's map marks, and the same relayed to a teammate (v157).
    g!(seen, golden_action, 202);
    g!(seen, golden_event, 203);
    // A sleeping bag given, told to its receiver (v157).
    g!(seen, golden_event, 204);
    // An announced thing, and its slot told empty (v159).
    g!(seen, golden_event, 205);
    g!(seen, golden_event, 206);
    // Whose ground you stand on (v159).
    g!(seen, golden_event, 207);
    assert_eq!(GOLDEN.len(), FIXTURES.len());
    assert_eq!(GOLDEN.len(), 208, "a new fixture must be dispatched above");
    // **The count above cannot see the failure it claims to.** Its comment
    // said a fixture added to `FIXTURES` and forgotten here "would be a
    // golden nobody checks" and that the count makes that impossible to
    // miss quietly — but a fixture added to BOTH arrays and never
    // dispatched keeps the lengths equal, which is exactly how the four
    // wear goldens went unchecked from v51 to v53. A count is a claim
    // about the manifest; this is the claim about the ladder.
    for (i, hit) in seen.iter().enumerate() {
        assert!(
            hit,
            "fixture {i} ({}) is in the manifest and no line above dispatched it",
            FIXTURES[i]
        );
    }
}

/// S→C challenge: byte-stable, kind-peekable, decode-exact.
fn golden_challenge(fixture: &[u8], name: &str) {
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    let want = challenge();
    assert_eq!(peek_kind(fixture).unwrap(), KIND_CHALLENGE, "{name}");
    let len = encode_challenge(&want, &mut buf).expect("encodes");
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
    assert_eq!(decode_challenge(fixture).unwrap(), want, "{name}: decode");
}

/// C→S auth: byte-stable, kind-peekable, decode-exact.
fn golden_auth(fixture: &[u8], name: &str) {
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    let want = auth();
    assert_eq!(peek_kind(fixture).unwrap(), KIND_AUTH, "{name}");
    let len = encode_auth(&want, &mut buf).expect("encodes");
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
    assert_eq!(decode_auth(fixture).unwrap(), want, "{name}: decode");
}

/// The talker's voice frame (v113): its own kind, byte-stable, decode-exact.
fn golden_voice_up(fixture: &[u8], name: &str) {
    let mut buf = [0u8; protocol::VOICE_DATAGRAM_MAX];
    assert_eq!(peek_kind(fixture).unwrap(), protocol::KIND_VOICE, "{name}");
    let want = protocol::goldens::voice_up();
    assert_eq!(protocol::decode_voice_up(fixture).unwrap(), want, "{name}");
    let len = protocol::encode_voice_up(&want, &mut buf).unwrap();
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
}

/// The relayed voice frame (v113), the talker's id in front.
fn golden_voice(fixture: &[u8], name: &str) {
    let mut buf = [0u8; protocol::VOICE_DATAGRAM_MAX];
    assert_eq!(peek_kind(fixture).unwrap(), protocol::KIND_VOICE, "{name}");
    let want = protocol::goldens::voice();
    assert_eq!(protocol::decode_voice(fixture).unwrap(), want, "{name}");
    let len = protocol::encode_voice(&want, &mut buf).unwrap();
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
}

/// The C→S chat frame: its own kind, byte-stable, decode-exact.
fn golden_chat(fixture: &[u8], name: &str) {
    let mut buf = [0u8; 64];
    assert_eq!(peek_kind(fixture).unwrap(), KIND_CHAT, "{name}");
    let (text, channel) = chat();
    assert_eq!(
        decode_chat(fixture).unwrap(),
        ChatMsg { channel, text },
        "{name}: decode mismatch"
    );
    let len = encode_chat(text.as_bytes(), channel, &mut buf).unwrap();
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
}

/// C→S action frames: byte-stable, kind-peekable, decode-exact.
fn golden_action(fixture: &[u8], name: &str) {
    let mut buf = [0u8; 64];
    assert_eq!(peek_kind(fixture).unwrap(), KIND_ACTION, "{name}");
    let len = match name {
        "action_unlock.bin" => {
            let recipe = action_unlock();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Unlock { recipe },
                "{name}: decode mismatch"
            );
            encode_action_unlock(recipe, &mut buf).unwrap()
        }
        "action_craft.bin" => {
            let (recipe, count, skin) = action_craft();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Craft {
                    recipe,
                    count,
                    skin
                },
                "{name}: decode mismatch"
            );
            encode_action_craft(recipe, count, skin, &mut buf).unwrap()
        }
        "action_reskin.bin" => {
            let (slot, skin) = protocol::goldens::action_reskin();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Reskin { slot, skin },
                "{name}: decode mismatch"
            );
            protocol::encode_action_reskin(slot, skin, &mut buf).unwrap()
        }
        "action_respawn_gate.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::RespawnGate,
                "{name}: decode mismatch"
            );
            protocol::encode_action_respawn_gate(&mut buf).unwrap()
        }
        "action_respawn_at.bin" => {
            let (cx, cz, level) = protocol::goldens::action_respawn_at();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::RespawnAt { cx, cz, level },
                "{name}: decode mismatch"
            );
            protocol::encode_action_respawn_at(cx, cz, level, &mut buf).unwrap()
        }
        "action_treat.bin" => {
            let (slot, target) = protocol::goldens::action_treat();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Treat { slot, target },
                "{name}: decode mismatch"
            );
            protocol::encode_action_treat(slot, target, &mut buf).unwrap()
        }
        "action_wheel.bin" => {
            let (colour, stake) = protocol::goldens::action_wheel();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Wheel { colour, stake },
                "{name}: decode mismatch"
            );
            protocol::encode_action_wheel(colour, stake, &mut buf).unwrap()
        }
        "action_slots.bin" => {
            let (machine, mult) = protocol::goldens::action_slots();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Slots { machine, mult },
                "{name}: decode mismatch"
            );
            protocol::encode_action_slots(machine, mult, &mut buf).unwrap()
        }
        "action_sit.bin" => {
            let seat = protocol::goldens::action_sit();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Sit { seat },
                "{name}: decode mismatch"
            );
            protocol::encode_action_sit(seat, &mut buf).unwrap()
        }
        "action_shop.bin" => {
            let (key, act) = protocol::goldens::action_shop();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Shop { key, act },
                "{name}: decode mismatch"
            );
            protocol::encode_action_shop(key, act, &mut buf).unwrap()
        }
        "action_team.bin" => {
            let (op, target) = protocol::goldens::action_team();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Team { op, target },
                "{name}: decode mismatch"
            );
            protocol::encode_action_team(op, target, &mut buf).unwrap()
        }
        "action_give.bin" => {
            let (slot, count, target) = protocol::goldens::action_give();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Give {
                    slot,
                    count,
                    target
                },
                "{name}: decode mismatch"
            );
            protocol::encode_action_give(slot, count, target, &mut buf).unwrap()
        }
        "action_drop.bin" => {
            let (slot, count) = protocol::goldens::action_drop();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Drop { slot, count },
                "{name}: decode mismatch"
            );
            protocol::encode_action_drop(slot, count, &mut buf).unwrap()
        }
        "action_plant_bed.bin" => {
            let (slot, target) = protocol::goldens::action_plant_bed();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Plant { slot, target },
                "{name}: decode mismatch"
            );
            protocol::encode_action_plant(slot, target, &mut buf).unwrap()
        }
        "action_plant_ground.bin" => {
            let (slot, target) = protocol::goldens::action_plant_ground();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Plant { slot, target },
                "{name}: decode mismatch"
            );
            protocol::encode_action_plant(slot, target, &mut buf).unwrap()
        }
        "action_tend.bin" => {
            let (plant, act) = protocol::goldens::action_tend();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Tend { plant, act },
                "{name}: decode mismatch"
            );
            protocol::encode_action_tend(plant, act, &mut buf).unwrap()
        }
        "action_pick.bin" => {
            let cell = protocol::goldens::action_pick();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Pick { cell },
                "{name}: decode mismatch"
            );
            protocol::encode_action_pick(cell, &mut buf).unwrap()
        }
        "action_arc.bin" => {
            let (op, target, arg) = protocol::goldens::action_arc();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Arc { op, target, arg },
                "{name}: decode mismatch"
            );
            protocol::encode_action_arc(op, target, arg, &mut buf).unwrap()
        }
        "action_swipe.bin" => {
            let door = protocol::goldens::action_swipe();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Swipe { door },
                "{name}: decode mismatch"
            );
            protocol::encode_action_swipe(door, &mut buf).unwrap()
        }
        "action_vend.bin" => {
            let (offer, times) = protocol::goldens::action_vend();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Vend { offer, times },
                "{name}: decode mismatch"
            );
            protocol::encode_action_vend(offer, times, &mut buf).unwrap()
        }
        "action_skins_refresh.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::SkinsRefresh,
                "{name}: decode mismatch"
            );
            protocol::encode_action_skins_refresh(&mut buf).unwrap()
        }
        "action_cancel.bin" => {
            let (index, recipe) = action_cancel();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::CraftCancel { index, recipe },
                "{name}: decode mismatch"
            );
            encode_action_cancel(index, recipe, &mut buf).unwrap()
        }
        "action_place.bin" => {
            let (row, cx, cz, level, loc, freehand, plate) = action_place();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Place {
                    row,
                    cx,
                    cz,
                    level,
                    loc,
                    freehand,
                    plate,
                },
                "{name}: decode mismatch"
            );
            encode_action_place(row, cx, cz, level, loc, freehand, plate, &mut buf).unwrap()
        }
        "action_deploy.bin" => {
            let (row, cx, cz, level, loc, pose) = action_deploy();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Deploy {
                    row,
                    cx,
                    cz,
                    level,
                    loc,
                    pose,
                },
                "{name}: decode mismatch"
            );
            encode_action_deploy(row, cx, cz, level, loc, pose, &mut buf).unwrap()
        }
        "action_feed.bin" => {
            let (cx, cz, level) = action_feed();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Feed { cx, cz, level },
                "{name}: decode mismatch"
            );
            encode_action_feed(cx, cz, level, &mut buf).unwrap()
        }
        "action_take_stock.bin" => {
            let (cx, cz, level, row) = protocol::goldens::action_take_stock();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::TakeStock { cx, cz, level, row },
                "{name}: decode mismatch"
            );
            protocol::encode_action_take_stock(cx, cz, level, row, &mut buf).unwrap()
        }
        "action_use.bin" => {
            let (cx, cz, level, loc) = action_use();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Use { cx, cz, level, loc },
                "{name}: decode mismatch"
            );
            encode_action_use(cx, cz, level, loc, &mut buf).unwrap()
        }
        "action_rotate.bin" => {
            let (cx, cz, level, loc) = protocol::goldens::action_rotate();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Rotate { cx, cz, level, loc },
                "{name}: decode mismatch"
            );
            protocol::encode_action_rotate(cx, cz, level, loc, &mut buf).unwrap()
        }
        "action_demolish.bin" => {
            let (deploy, cx, cz, level, loc) = action_demolish();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Demolish {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc,
                },
                "{name}: decode mismatch"
            );
            encode_action_demolish(deploy, cx, cz, level, loc, &mut buf).unwrap()
        }
        "action_access_crew.bin" => {
            let (cx, cz, level, loc, op, code) = action_access_crew();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Access {
                    cx,
                    cz,
                    level,
                    loc,
                    op,
                    code,
                },
                "{name}: decode mismatch"
            );
            encode_action_access(cx, cz, level, loc, op, code, &mut buf).unwrap()
        }
        "action_access.bin" => {
            let (cx, cz, level, loc, op, code) = action_access();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Access {
                    cx,
                    cz,
                    level,
                    loc,
                    op,
                    code,
                },
                "{name}: decode mismatch"
            );
            encode_action_access(cx, cz, level, loc, op, code, &mut buf).unwrap()
        }
        "action_upgrade.bin" => {
            let (cx, cz, level, loc, material) = action_upgrade();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Upgrade {
                    cx,
                    cz,
                    level,
                    loc,
                    material,
                },
                "{name}: decode mismatch"
            );
            encode_action_upgrade(cx, cz, level, loc, material, &mut buf).unwrap()
        }
        "action_loot.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Loot,
                "{name}: decode mismatch"
            );
            encode_action_loot(&mut buf).unwrap()
        }
        "action_pickup.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Pickup {
                    target: protocol::goldens::action_pickup()
                },
                "{name}: decode mismatch"
            );
            encode_action_pickup(protocol::goldens::action_pickup(), &mut buf).unwrap()
        }
        "action_consume.bin" => {
            let slot = action_consume();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Consume { slot },
                "{name}: decode mismatch"
            );
            encode_action_consume(slot, &mut buf).unwrap()
        }
        "action_assist.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Assist { target: 0x12345678 }
            );
            protocol::encode_action_assist(0x12345678, &mut buf).unwrap()
        }
        "action_reload.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Reload,
                "{name}: decode mismatch"
            );
            encode_action_reload(&mut buf).unwrap()
        }
        "action_fasttrack.bin" => {
            let (index, recipe) = protocol::goldens::action_fasttrack();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::CraftFastTrack { index, recipe },
                "{name}: decode mismatch"
            );
            protocol::encode_action_fasttrack(index, recipe, &mut buf).unwrap()
        }
        "action_repair_item.bin" => {
            let slot = protocol::goldens::action_repair_item();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::RepairItem { slot },
                "{name}: decode mismatch"
            );
            protocol::encode_action_repair_item(slot, &mut buf).unwrap()
        }
        "action_pins.bin" => {
            let set = protocol::goldens::action_pins();
            assert_eq!(set.n as usize, protocol::PINS_MAX, "{name}: a full set");
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Pins(set),
                "{name}: decode mismatch"
            );
            protocol::encode_action_pins(&set, &mut buf).unwrap()
        }
        "action_bag_give.bin" => {
            let (cx, cz, level, target) = protocol::goldens::action_bag_give();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::BagGive {
                    cx,
                    cz,
                    level,
                    target
                },
                "{name}: decode mismatch"
            );
            protocol::encode_action_bag_give(cx, cz, level, target, &mut buf).unwrap()
        }
        "action_attach.bin" => {
            let slot = protocol::goldens::action_attach();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Attach { slot },
                "{name}: decode mismatch"
            );
            protocol::encode_action_attach(slot, &mut buf).unwrap()
        }
        "action_wire.bin" => {
            let (from, out, to, inp) = protocol::goldens::action_wire();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Wire { from, out, to, inp },
                "{name}: decode mismatch"
            );
            protocol::encode_action_wire(from, out, to, inp, &mut buf).unwrap()
        }
        "action_unwire.bin" => {
            let key = protocol::goldens::action_unwire();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Unwire { key },
                "{name}: decode mismatch"
            );
            protocol::encode_action_unwire(key, &mut buf).unwrap()
        }
        "action_detach.bin" => {
            let bit = protocol::goldens::action_detach();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Detach { bit },
                "{name}: decode mismatch"
            );
            protocol::encode_action_detach(bit, &mut buf).unwrap()
        }
        "action_unload.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Unload,
                "{name}: decode mismatch"
            );
            protocol::encode_action_unload(&mut buf).unwrap()
        }
        "action_drink.bin" => {
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Drink,
                "{name}: decode mismatch"
            );
            encode_action_drink(&mut buf).unwrap()
        }
        "action_respawn.bin" => {
            let on_bag = action_respawn();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Respawn { on_bag },
                "{name}: decode mismatch"
            );
            encode_action_respawn(on_bag, &mut buf).unwrap()
        }
        "action_move.bin" => {
            let (cont, from_kind, from_slot, to_kind, to_slot, count) = action_move();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Move {
                    cont,
                    from_kind,
                    from_slot,
                    to_kind,
                    to_slot,
                    count,
                },
                "{name}: decode mismatch"
            );
            encode_action_move(
                cont, from_kind, from_slot, to_kind, to_slot, count, &mut buf,
            )
            .unwrap()
        }
        "action_move_box.bin" | "action_move_world.bin" | "action_move_wear.bin" => {
            let (cont, from_kind, from_slot, to_kind, to_slot, count) = match name {
                "action_move_box.bin" => action_move_box(),
                "action_move_world.bin" => action_move_world(),
                _ => action_move_wear(),
            };
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Move {
                    cont,
                    from_kind,
                    from_slot,
                    to_kind,
                    to_slot,
                    count,
                },
                "{name}: decode mismatch"
            );
            encode_action_move(
                cont, from_kind, from_slot, to_kind, to_slot, count, &mut buf,
            )
            .unwrap()
        }
        "action_repair_piece.bin" | "action_repair_deploy.bin" => {
            let (deploy, cx, cz, level, loc) = if name == "action_repair_piece.bin" {
                action_repair_piece()
            } else {
                action_repair_deploy()
            };
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Repair {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc
                },
                "{name}: decode mismatch"
            );
            encode_action_repair(deploy, cx, cz, level, loc, &mut buf).unwrap()
        }
        "action_throw_piece.bin" | "action_throw_deploy.bin" => {
            let (deploy, cx, cz, level, loc) = if name == "action_throw_piece.bin" {
                action_throw_piece()
            } else {
                action_throw_deploy()
            };
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Throw {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc
                },
                "{name}: decode mismatch"
            );
            encode_action_throw(deploy, cx, cz, level, loc, &mut buf).unwrap()
        }
        "action_container.bin"
        | "action_container_close.bin"
        | "action_container_world.bin"
        | "action_container_wear.bin" => {
            let (kind, cont) = match name {
                "action_container.bin" => action_container(),
                "action_container_world.bin" => action_container_world(),
                "action_container_wear.bin" => action_container_wear(),
                _ => action_container_close(),
            };
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Container { kind, cont },
                "{name}: decode mismatch"
            );
            encode_action_container(kind, cont, &mut buf).unwrap()
        }
        // Research (v32), pinned at v37.
        "action_research.bin" => {
            let slot = action_research();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::Research { slot },
                "{name}: decode mismatch"
            );
            encode_action_research(slot, &mut buf).unwrap()
        }
        "action_place_at.bin" => {
            let (row, bld, level, sock) = protocol::goldens::action_place_at();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::PlaceAt {
                    row,
                    bld,
                    level,
                    sock
                },
                "{name}"
            );
            protocol::encode_action_place_at(row, bld, level, &sock, &mut buf).unwrap()
        }
        "action_place_free.bin" => {
            let (row, x_cm, z_cm, yaw, tri, plate) = protocol::goldens::action_place_free();
            assert_eq!(
                decode_action(fixture).unwrap(),
                ActionMsg::PlaceFree {
                    row,
                    x_cm,
                    z_cm,
                    yaw,
                    tri,
                    plate
                },
                "{name}"
            );
            protocol::encode_action_place_free(row, x_cm, z_cm, yaw, tri, plate, &mut buf).unwrap()
        }
        other => panic!("unknown action fixture {other}"),
    };
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
}

/// The handshake trio: byte-stable, kind-peekable, decode-exact.
fn golden_stream(fixture: &[u8], name: &str) {
    let mut buf = [0u8; 64];
    match name {
        "hello.bin" => {
            let len = encode_hello(&hello(), &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), KIND_HELLO);
            assert_eq!(decode_hello(fixture).unwrap(), hello());
        }
        "welcome.bin" => {
            let len = encode_welcome(&welcome(), &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), KIND_WELCOME);
            assert_eq!(decode_welcome(fixture).unwrap(), welcome());
        }
        "refuse_full.bin" => {
            let len = encode_refuse(&refuse_full(), &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), KIND_REFUSE);
            assert_eq!(decode_refuse(fixture).unwrap(), refuse_full());
        }
        "hello_spectate.bin" => {
            let len = encode_hello(&hello_spectate(), &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), KIND_HELLO);
            assert_eq!(decode_hello(fixture).unwrap(), hello_spectate());
        }
        "hello_commander.bin" => {
            let msg = protocol::goldens::hello_commander();
            let len = encode_hello(&msg, &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), KIND_HELLO);
            assert_eq!(decode_hello(fixture).unwrap(), msg);
            assert_eq!(msg.commander(), Some(msg.target));
        }
        "watch.bin" => {
            let len = protocol::encode_watch(&watch(), &mut buf).unwrap();
            assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
            assert_eq!(peek_kind(fixture).unwrap(), protocol::KIND_WATCH);
            assert_eq!(protocol::decode_watch(fixture).unwrap(), watch());
        }
        other => panic!("unknown stream fixture {other}"),
    }
}

/// Event-lane messages: byte-stable, kind-peekable, decode-exact.
fn golden_event(fixture: &[u8], name: &str) {
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    assert_eq!(peek_kind(fixture).unwrap(), KIND_EVENT, "{name}");
    let len = match name {
        "event_research_rows.bin" => {
            let rc = event_research_rows();
            match decode_event(fixture).unwrap() {
                EventMsg::ResearchRows {
                    total,
                    first,
                    count,
                    coin,
                    blueprint,
                    table_ticks,
                    rows,
                } => {
                    assert_eq!(total as usize, rc.row_count as usize, "{name}: total");
                    assert_eq!(first, 0, "{name}: first");
                    assert_eq!(count as usize, RESEARCH_BATCH, "{name}: count");
                    assert_eq!(coin, rc.coin, "{name}: coin");
                    assert_eq!(blueprint, rc.blueprint, "{name}: blueprint");
                    assert_eq!(table_ticks, rc.table_ticks, "{name}: table_ticks");
                    assert_eq!(rows[..], rc.rows[..RESEARCH_BATCH], "{name}: rows");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            let (len, took) = encode_event_research_rows(&rc, 0, &mut buf).unwrap();
            assert_eq!(took, RESEARCH_BATCH, "{name}: batch size");
            len
        }
        "event_research.bin" => {
            let (recipe, cost) = event_research();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Research { recipe, cost },
                "{name}: decode mismatch"
            );
            encode_event_research(recipe, cost, &mut buf).unwrap()
        }
        "event_research_refused.bin" => {
            let reason = event_research_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ResearchRefused { reason },
                "{name}: decode mismatch"
            );
            encode_event_research_refused(reason, &mut buf).unwrap()
        }
        "event_known.bin" => {
            let (word, bits) = event_known();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Known { word, bits },
                "{name}: decode mismatch"
            );
            encode_event_known(word, bits, &mut buf).unwrap()
        }
        "event_bags.bin" => {
            let (bags, n) = event_bags();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Bags {
                    bags,
                    count: n as u8
                },
                "{name}: decode mismatch"
            );
            encode_event_bags(&bags[..n], &mut buf).unwrap()
        }
        "event_gather.bin" => {
            let (item, added, dropped) = event_gather();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Gather {
                    item,
                    added,
                    dropped
                },
                "{name}: decode mismatch"
            );
            encode_event_gather(item, added, dropped, &mut buf).unwrap()
        }
        "event_reload.bin" => {
            let (loaded, ceiling, took) = event_reload();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Reload {
                    loaded,
                    ceiling,
                    took
                },
                "{name}: decode mismatch"
            );
            encode_event_reload(loaded, ceiling, took, &mut buf).unwrap()
        }
        "event_reload_refused.bin" => {
            let (item, reason, loaded, ceiling) = event_reload_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ReloadRefused {
                    item,
                    reason,
                    loaded,
                    ceiling
                },
                "{name}: decode mismatch"
            );
            encode_event_reload_refused(item, reason, loaded, ceiling, &mut buf).unwrap()
        }
        "event_gather_refused.bin" => {
            let (item, reason) = event_gather_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::GatherRefused { item, reason },
                "{name}: decode mismatch"
            );
            encode_event_gather_refused(item, reason, &mut buf).unwrap()
        }
        "event_inv.bin" => {
            let (slots, count) = event_inv();
            match decode_event(fixture).unwrap() {
                EventMsg::Inv {
                    slots: got,
                    count: got_n,
                } => {
                    assert_eq!(got_n as usize, count, "{name}: count mismatch");
                    assert_eq!(got[..count], slots[..count], "{name}: decode mismatch");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_inv(&slots[..count], &mut buf).unwrap()
        }
        "event_slot_harvested.bin" => {
            let (cx, cz) = event_slot_change();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SlotHarvested { cx, cz },
                "{name}"
            );
            encode_event_slot_change(true, cx, cz, &mut buf).unwrap()
        }
        "event_slot_respawned.bin" => {
            let (cx, cz) = event_slot_change();
            let grown_at = Some(protocol::goldens::EVENT_SLOT_GROWN_AT);
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SlotRespawned { cx, cz, grown_at },
                "{name}"
            );
            protocol::encode_event_slot_respawned(cx, cz, grown_at, &mut buf).unwrap()
        }
        "event_slot_grow_sync.bin" => {
            let cells = protocol::goldens::event_slot_grow_sync();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SlotGrowSync {
                    cells,
                    count: protocol::GROW_SYNC_BATCH as u8
                },
                "{name}"
            );
            protocol::encode_event_slot_grow_sync(&cells, &mut buf).unwrap()
        }
        "event_slot_sync.bin" => {
            let (reset, cells, grubbed) = event_slot_sync();
            match decode_event(fixture).unwrap() {
                EventMsg::SlotSync {
                    reset: got_r,
                    cells: got,
                    grubbed: got_g,
                    count,
                } => {
                    assert_eq!(got_r, reset, "{name}: reset mismatch");
                    assert_eq!(count as usize, SLOT_SYNC_BATCH);
                    assert_eq!(got, cells, "{name}: decode mismatch");
                    assert_eq!(got_g, grubbed, "{name}: grubbed mismatch");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_slot_sync(reset, &cells, grubbed, &mut buf).unwrap()
        }
        "event_team.bin" => {
            let view = protocol::goldens::event_team();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Team(view),
                "{name}"
            );
            protocol::encode_event_team(&view, &mut buf).unwrap()
        }
        "event_report.bin" => {
            let (kind, x, y, z) = protocol::goldens::event_report();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Report { kind, x, y, z },
                "{name}"
            );
            protocol::encode_event_report(kind, x, y, z, &mut buf).unwrap()
        }
        "event_dead.bin" => {
            let (killer, cause, item, range_cm, alive_s) = protocol::goldens::event_dead();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Dead {
                    killer,
                    cause,
                    item,
                    range_cm,
                    alive_s
                },
                "{name}"
            );
            protocol::encode_event_dead(killer, cause, item, range_cm, alive_s, &mut buf).unwrap()
        }
        "event_shop.bin" => {
            let view = protocol::goldens::event_shop();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Shop(view),
                "{name}"
            );
            protocol::encode_event_shop(&view, &mut buf).unwrap()
        }
        "event_wire.bin" => {
            let (from, to, out, inp) = protocol::goldens::event_wire();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Wire {
                    from,
                    to,
                    out,
                    inp,
                    set: true
                },
                "{name}"
            );
            protocol::encode_event_wire(from, to, out, inp, true, &mut buf).unwrap()
        }
        "event_turret.bin" => {
            let view = protocol::goldens::event_turret();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Turret(view),
                "{name}"
            );
            protocol::encode_event_turret(&view, &mut buf).unwrap()
        }
        "event_shop_result.bin" => {
            let (key, op, row, times, code) = protocol::goldens::event_shop_result();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ShopResult {
                    key,
                    op,
                    row,
                    times,
                    code
                },
                "{name}"
            );
            protocol::encode_event_shop_result(key, op, row, times, code, &mut buf).unwrap()
        }
        "event_wheel_spin.bin" => {
            let (round, segment) = protocol::goldens::event_wheel_spin();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::WheelSpin { round, segment },
                "{name}"
            );
            protocol::encode_event_wheel_spin(round, segment, &mut buf).unwrap()
        }
        "event_wheel_bet.bin" => {
            let (colour, stake, code) = protocol::goldens::event_wheel_bet();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::WheelBet {
                    colour,
                    stake,
                    code
                },
                "{name}"
            );
            protocol::encode_event_wheel_bet(colour, stake, code, &mut buf).unwrap()
        }
        "event_wheel_paid.bin" => {
            let (staked, paid) = protocol::goldens::event_wheel_paid();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::WheelPaid { staked, paid },
                "{name}"
            );
            protocol::encode_event_wheel_paid(staked, paid, &mut buf).unwrap()
        }
        "event_caption.bin" => {
            let c = protocol::goldens::event_caption();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Caption(c),
                "{name}"
            );
            protocol::encode_event_caption(&c, &mut buf).unwrap()
        }
        "event_slots.bin" => {
            let (machine, mult, code, reels, pay) = protocol::goldens::event_slots();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Slots {
                    machine,
                    mult,
                    code,
                    reels,
                    pay
                },
                "{name}"
            );
            protocol::encode_event_slots(machine, mult, code, reels, pay, &mut buf).unwrap()
        }
        "event_achievement.bin" => {
            let a = protocol::goldens::event_achievement();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Achievement(a),
                "{name}"
            );
            protocol::encode_event_achievement(&a, &mut buf).unwrap()
        }
        "event_death_mark.bin" => {
            let at = protocol::goldens::event_death_mark();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::DeathMark { at },
                "{name}"
            );
            protocol::encode_event_death_mark(at, &mut buf).unwrap()
        }
        "event_agent.bin" => {
            let id = protocol::goldens::event_agent();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Agent { id },
                "{name}"
            );
            protocol::encode_event_agent(id, &mut buf).unwrap()
        }
        "event_node_stage.bin" => {
            let cells = protocol::goldens::event_node_stage();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::NodeStage {
                    live: true,
                    cells,
                    count: protocol::NODE_STAGE_BATCH as u8
                },
                "{name}"
            );
            protocol::encode_event_node_stage(true, &cells, &mut buf).unwrap()
        }
        "event_bank.bin" => {
            let want = protocol::goldens::event_bank();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Bank(want),
                "{name}: decode mismatch"
            );
            protocol::encode_event_bank(&want, &mut buf).unwrap()
        }
        "event_standing.bin" => {
            let want = protocol::goldens::event_standing();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Standing(want),
                "{name}: decode mismatch"
            );
            protocol::encode_event_standing(&want, &mut buf).unwrap()
        }
        "event_item_desc.bin" => {
            let (item, want) = protocol::goldens::event_item_desc();
            match decode_event(fixture).unwrap() {
                EventMsg::ItemDesc { item: i, len, text } => {
                    assert_eq!(
                        (i, &text[..len as usize]),
                        (item, want),
                        "{name}: decode mismatch"
                    );
                }
                other => panic!("{name}: decoded as {other:?}"),
            }
            protocol::encode_event_item_desc(item, want, &mut buf).unwrap()
        }
        "event_stump_grubbed.bin" => {
            let (cx, cz) = protocol::goldens::event_stump_grubbed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::StumpGrubbed { cx, cz },
                "{name}: decode mismatch"
            );
            protocol::encode_event_stump_grubbed(cx, cz, &mut buf).unwrap()
        }
        "event_catalog.bin" => {
            let cat = event_catalog();
            match decode_event(fixture).unwrap() {
                EventMsg::Catalog {
                    total,
                    first,
                    count,
                    names,
                    lens,
                    rows,
                } => {
                    assert_eq!(
                        (total, first, count),
                        (cat.count as u8, 0, CATALOG_BATCH as u8),
                        "{name}: header mismatch"
                    );
                    for i in 0..count as usize {
                        assert_eq!(
                            &names[i][..lens[i] as usize],
                            cat.name(i),
                            "{name}: name {i} mismatch"
                        );
                        // Field by field rather than one struct compare, so
                        // a swapped pair names which column moved instead
                        // of printing two structs to diff by eye.
                        assert_eq!(
                            rows[i].cond_max,
                            cat.cond_max(i),
                            "{name}: condition ceiling {i} mismatch (v46 column)"
                        );
                        assert_eq!(
                            rows[i].armor_pct,
                            cat.armor_pct(i),
                            "{name}: armor reduction {i} mismatch (v52 column)"
                        );
                        assert_eq!(
                            rows[i].wear_slot,
                            cat.wear_slot(i),
                            "{name}: wear slot {i} mismatch (v52 column)"
                        );
                        assert_eq!(
                            rows[i].class,
                            cat.class(i),
                            "{name}: class {i} mismatch (v102 column)"
                        );
                        assert_eq!(rows[i], cat.row(i), "{name}: row {i} mismatch");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            let (len, took) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
            assert_eq!(took, CATALOG_BATCH, "{name}: batch shrank");
            len
        }
        "event_weak_mark.bin" => {
            let (cx, cz, mark8, weak_hit) = event_weak_mark();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::WeakMark {
                    cx,
                    cz,
                    mark8,
                    weak_hit,
                },
                "{name}: decode mismatch"
            );
            encode_event_weak_mark(cx, cz, mark8, weak_hit, &mut buf).unwrap()
        }
        "event_craft_q.bin" => {
            let (jobs, eta) = event_craft_q();
            match decode_event(fixture).unwrap() {
                EventMsg::CraftQ {
                    jobs: got,
                    count,
                    eta_ticks,
                } => {
                    assert_eq!(count as usize, jobs.len(), "{name}: count mismatch");
                    assert_eq!(eta_ticks, eta, "{name}: eta mismatch");
                    for (i, j) in jobs.iter().enumerate() {
                        assert_eq!(
                            got[i],
                            (j.recipe as u8, j.remaining as u8),
                            "{name}: job {i} mismatch"
                        );
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_craft_q(&jobs, eta, &mut buf).unwrap()
        }
        "event_craft_done.bin" => {
            let (item, added, dropped) = event_craft_done();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::CraftDone {
                    item,
                    added,
                    dropped
                },
                "{name}: decode mismatch"
            );
            encode_event_craft_done(item, added, dropped, &mut buf).unwrap()
        }
        "event_craft_refused.bin" => {
            let reason = event_craft_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::CraftRefused { reason },
                "{name}: decode mismatch"
            );
            encode_event_craft_refused(reason, &mut buf).unwrap()
        }
        "event_recipes.bin" => {
            let cc = event_recipes();
            match decode_event(fixture).unwrap() {
                EventMsg::Recipes {
                    total,
                    first,
                    count,
                    repair_pct,
                    rows,
                } => {
                    assert_eq!(
                        (total, first, count, repair_pct),
                        (cc.recipe_count as u8, 0, RECIPE_BATCH as u8, cc.repair_pct),
                        "{name}: header mismatch"
                    );
                    for (i, row) in rows.iter().enumerate().take(count as usize) {
                        assert_eq!(*row, cc.recipes[i], "{name}: row {i} mismatch");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            let (len, took) = encode_event_recipes(&cc, 0, &mut buf).unwrap();
            assert_eq!(took, RECIPE_BATCH, "{name}: batch shrank");
            len
        }
        "event_piece_placed.bin" => {
            let (rec, frame) = event_piece_placed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::PiecePlaced { rec, frame },
                "{name}: decode mismatch"
            );
            encode_event_piece_placed(&rec, &frame, &mut buf).unwrap()
        }
        "event_piece_sync.bin" => {
            let (reset, recs) = event_piece_sync();
            match decode_event(fixture).unwrap() {
                EventMsg::PieceSync {
                    reset: got_r,
                    recs: got,
                    frames,
                    count,
                } => {
                    assert_eq!(got_r, reset, "{name}: reset mismatch");
                    assert_eq!(count as usize, PIECE_SYNC_BATCH);
                    for (i, want) in recs.iter().enumerate() {
                        assert_eq!((got[i], frames[i]), *want, "{name}: record {i} mismatch");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_piece_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_build_refused.bin" => {
            let reason = event_build_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::BuildRefused { reason },
                "{name}: decode mismatch"
            );
            encode_event_build_refused(reason, &mut buf).unwrap()
        }
        "event_piece_defs.bin" => {
            let bc = event_piece_defs();
            match decode_event(fixture).unwrap() {
                EventMsg::PieceDefs {
                    total,
                    first,
                    count,
                    repair_pct,
                    rows,
                } => {
                    assert_eq!(
                        (total, first, count),
                        (bc.piece_count as u8, 0, PIECE_DEFS_BATCH as u8),
                        "{name}: header mismatch"
                    );
                    assert_eq!(repair_pct, bc.repair_pct, "{name}: repair percent mismatch");
                    for (i, row) in rows.iter().enumerate().take(count as usize) {
                        assert_eq!(*row, bc.pieces[i], "{name}: row {i} mismatch");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            let (len, took) = encode_event_piece_defs(&bc, 0, &mut buf).unwrap();
            assert_eq!(took, PIECE_DEFS_BATCH, "{name}: batch shrank");
            len
        }
        "event_deploy_placed.bin" => {
            let rec = event_deploy_placed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::DeployPlaced { rec },
                "{name}: decode mismatch"
            );
            encode_event_deploy_placed(&rec, &mut buf).unwrap()
        }
        "event_deploy_sync.bin" => {
            let (reset, recs) = event_deploy_sync();
            match decode_event(fixture).unwrap() {
                EventMsg::DeploySync {
                    reset: got_r,
                    recs: got,
                    count,
                } => {
                    assert_eq!(got_r, reset, "{name}: reset mismatch");
                    assert_eq!(count as usize, DEPLOY_SYNC_BATCH);
                    assert_eq!(got, recs, "{name}: decode mismatch");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_deploy_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_deploy_refused.bin" => {
            let reason = event_deploy_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::DeployRefused { reason },
                "{name}: decode mismatch"
            );
            encode_event_deploy_refused(reason, &mut buf).unwrap()
        }
        "event_deploy_defs.bin" => {
            let dc = event_deploy_defs();
            let heat = event_deploy_defs_heat_cm();
            match decode_event(fixture).unwrap() {
                EventMsg::DeployDefs {
                    total,
                    first,
                    count,
                    heat_radius_cm,
                    rows,
                } => {
                    assert_eq!(
                        (total, first, count),
                        (dc.def_count as u8, 0, dc.def_count as u8),
                        "{name}: header mismatch"
                    );
                    assert_eq!(heat_radius_cm, heat, "{name}: heat reach mismatch");
                    for (i, row) in rows.iter().enumerate().take(count as usize) {
                        assert_eq!(*row, dc.defs[i], "{name}: row {i} mismatch");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            let (len, took) = encode_event_deploy_defs(&dc, heat, 0, &mut buf).unwrap();
            assert_eq!(took, dc.def_count as usize, "{name}: batch shrank");
            len
        }
        "event_piece_removed.bin" | "event_deploy_removed.bin" => {
            let piece = name == "event_piece_removed.bin";
            let (cx, cz, level, loc) = event_removed();
            let want = if piece {
                EventMsg::PieceRemoved { cx, cz, level, loc }
            } else {
                EventMsg::DeployRemoved { cx, cz, level, loc }
            };
            assert_eq!(decode_event(fixture).unwrap(), want, "{name}");
            encode_event_removed(piece, cx, cz, level, loc, &mut buf).unwrap()
        }
        "event_stock.bin" => {
            let (cx, cz, level, rows) = event_stock();
            match decode_event(fixture).unwrap() {
                EventMsg::Stock {
                    cx: gx,
                    cz: gz,
                    level: gl,
                    rows: got,
                    count,
                } => {
                    assert_eq!((gx, gz, gl), (cx, cz, level), "{name}: address");
                    assert_eq!(count as usize, rows.len(), "{name}: count");
                    assert_eq!(&got[..rows.len()], &rows, "{name}: rows mismatch");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            encode_event_stock(cx, cz, level, &rows, &mut buf).unwrap()
        }
        "event_door.bin" => {
            let (cx, cz, level, loc, open, locked, has_lock, keyed) = event_door();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Door {
                    cx,
                    cz,
                    level,
                    loc,
                    open,
                    locked,
                    has_lock,
                    keyed,
                },
                "{name}: decode mismatch"
            );
            encode_event_door(cx, cz, level, loc, open, locked, has_lock, keyed, &mut buf).unwrap()
        }
        "event_knock.bin" => {
            let (cx, cz, level, loc, by) = event_knock();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Knock {
                    cx,
                    cz,
                    level,
                    loc,
                    by,
                },
                "{name}: decode mismatch"
            );
            encode_event_knock(cx, cz, level, loc, by, &mut buf).unwrap()
        }
        "event_auth.bin" => {
            let (cx, cz, level, loc, grant) = event_auth();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Auth {
                    cx,
                    cz,
                    level,
                    loc,
                    grant,
                },
                "{name}: decode mismatch"
            );
            encode_event_auth(cx, cz, level, loc, grant, &mut buf).unwrap()
        }
        "event_chat.bin" => {
            let (from, channel, text) = event_chat();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Chat {
                    from,
                    channel,
                    text
                },
                "{name}: decode mismatch"
            );
            encode_event_chat(from, channel, &text, &mut buf).unwrap()
        }
        "event_wounded.bin" => {
            let (ticks, chance_pm) = event_wounded();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Wounded { ticks, chance_pm },
                "{name}: decode mismatch"
            );
            encode_event_wounded(ticks, chance_pm, &mut buf).unwrap()
        }
        "event_recovered.bin" => {
            let (chance_pm, hp) = event_recovered();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Recovered { chance_pm, hp },
                "{name}: decode mismatch"
            );
            encode_event_recovered(chance_pm, hp, &mut buf).unwrap()
        }
        "event_hurt.bin" => {
            let (sector, damage, head) = event_hurt();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Hurt {
                    sector,
                    damage,
                    head
                },
                "{name}: decode mismatch"
            );
            encode_event_hurt(sector, damage, head, &mut buf).unwrap()
        }
        "event_hit.bin" => {
            let (victim, part, damage) = event_hit();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Hit {
                    victim,
                    part,
                    damage
                },
                "{name}: decode mismatch"
            );
            encode_event_hit(victim, part, damage, &mut buf).unwrap()
        }
        "event_health.bin" => {
            let (hp, max) = event_health();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Health { hp, max },
                "{name}: decode mismatch"
            );
            encode_event_health(hp, max, &mut buf).unwrap()
        }
        "event_death.bin" => {
            let (victim, killer, cause, item, range_cm, alive_s) = event_death();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Death {
                    victim,
                    killer,
                    cause,
                    item,
                    range_cm,
                    alive_s,
                },
                "{name}: decode mismatch"
            );
            encode_event_death(victim, killer, cause, item, range_cm, alive_s, &mut buf).unwrap()
        }
        "event_respawn.bin" => {
            let on_bag = event_respawn();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Respawn { on_bag },
                "{name}: decode mismatch"
            );
            encode_event_respawn(on_bag, &mut buf).unwrap()
        }
        "event_moved.bin" => {
            let (from_kind, from_slot, to_kind, to_slot, count, item) = event_moved();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Moved {
                    from_kind,
                    from_slot,
                    to_kind,
                    to_slot,
                    count,
                    item,
                },
                "{name}: decode mismatch"
            );
            encode_event_moved(
                from_kind, from_slot, to_kind, to_slot, count, item, &mut buf,
            )
            .unwrap()
        }
        "event_move_refused.bin" | "event_move_refused_wear.bin" => {
            let (reason, from_kind, from_slot, to_kind, to_slot) =
                if name == "event_move_refused.bin" {
                    event_move_refused()
                } else {
                    event_move_refused_wear()
                };
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::MoveRefused {
                    reason,
                    from_kind,
                    from_slot,
                    to_kind,
                    to_slot,
                },
                "{name}: decode mismatch"
            );
            encode_event_move_refused(reason, from_kind, from_slot, to_kind, to_slot, &mut buf)
                .unwrap()
        }
        "event_bag_dropped.bin" => {
            let b = event_bag_dropped();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::BagDropped {
                    id: b.id,
                    qx: b.qx,
                    qy: b.qy,
                    qz: b.qz,
                    kind: b.kind,
                },
                "{name}: decode mismatch"
            );
            encode_event_bag_dropped(&b, &mut buf).unwrap()
        }
        "event_exposure.bin" => {
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Exposure {
                    wet_pct: 64,
                    cold_pct: 100,
                    heat_pct: 0,
                    hurting: true,
                    comfort_pct: 50,
                    air_c: -7,
                    fel_pct: 40,
                    fel_hurting: false,
                    bleed: 27,
                    breath_pct: 30,
                    drowning: true,
                    brew_min: [18, 0, 0],
                }
            );
            protocol::encode_event_exposure(&protocol::goldens::exposure(), &mut buf).unwrap()
        }
        "event_env.bin" => {
            let env = protocol::goldens::event_env();
            assert_eq!(decode_event(fixture).unwrap(), EventMsg::Env(env));
            protocol::encode_event_env(&env, &mut buf).unwrap()
        }
        "event_assist.bin" => {
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Assist {
                    helper: 0x10203040,
                    target: 0x12345678,
                    ticks: 83
                }
            );
            protocol::encode_event_assist(0x10203040, 0x12345678, 83, &mut buf).unwrap()
        }
        "event_gitem_sync.bin" => {
            let (reset, recs) = event_gitem_sync();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::GItemSync {
                    reset,
                    recs,
                    count: GITEM_SYNC_BATCH as u8,
                },
                "the loose-stack batch did not round-trip"
            );
            encode_event_gitem_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_bag_sync.bin" => {
            let (reset, recs) = event_bag_sync();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::BagSync {
                    reset,
                    recs,
                    count: BAG_SYNC_BATCH as u8,
                },
                "{name}: decode mismatch"
            );
            encode_event_bag_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_bag_removed.bin" => {
            let (id, why) = event_bag_removed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::BagRemoved { id, why },
                "{name}: decode mismatch"
            );
            encode_event_bag_removed(id, why, &mut buf).unwrap()
        }
        n @ ("event_struct_hit_piece.bin" | "event_struct_hit_deploy.bin") => {
            let (deploy, cx, cz, level, loc, row, damage, left) = if n.ends_with("piece.bin") {
                event_struct_hit_piece()
            } else {
                event_struct_hit_deploy()
            };
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::StructHit {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc,
                    damage,
                    left,
                },
                "{name}: decode mismatch"
            );
            encode_event_struct_hit(deploy, cx, cz, level, loc, row, damage, left, &mut buf)
                .unwrap()
        }
        "event_vitals.bin" => {
            let (food, water, max_food, max_water) = event_vitals();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Vitals {
                    food,
                    water,
                    max_food,
                    max_water
                },
                "{name}: decode mismatch"
            );
            encode_event_vitals(food, water, max_food, max_water, &mut buf).unwrap()
        }
        "event_consumed.bin" => {
            let (item, slot) = event_consumed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Consumed { item, slot },
                "{name}: decode mismatch"
            );
            encode_event_consumed(item, slot, &mut buf).unwrap()
        }
        "event_consume_refused.bin" => {
            let reason = event_consume_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ConsumeRefused { reason },
                "{name}: decode mismatch"
            );
            encode_event_consume_refused(reason, &mut buf).unwrap()
        }
        "event_vessel.bin" => {
            let (poured, salt, doused, watered) = protocol::goldens::event_vessel();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Vessel {
                    poured,
                    salt,
                    doused,
                    watered
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_vessel(poured, salt, doused, watered, &mut buf).unwrap()
        }
        "event_drank.bin" => {
            let (water, hp_cost) = event_drank();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Drank { water, hp_cost },
                "{name}: decode mismatch"
            );
            encode_event_drank(water, hp_cost, &mut buf).unwrap()
        }
        "event_cont_sync.bin" | "event_cont_sync_world.bin" => {
            let (kind, cont, reset, rows) = if name == "event_cont_sync.bin" {
                event_cont_sync()
            } else {
                event_cont_sync_world()
            };
            let mut slots = [InvSlot::default(); CONT_SYNC_BATCH];
            slots[..rows.len()].copy_from_slice(&rows);
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ContSync {
                    kind,
                    cont,
                    reset,
                    slots,
                    count: rows.len() as u8,
                },
                "{name}: decode mismatch"
            );
            encode_event_cont_sync(kind, cont, reset, &rows, &mut buf).unwrap()
        }
        // Its own arm rather than a third name on the one above, because
        // a wear container is `WEAR_SLOTS` wide and the two branches of
        // that `if` have to be one array type. Widening the fixture to
        // three rows to share the arm would have pinned a slot index the
        // sim refuses.
        "event_cont_sync_wear.bin" => {
            let (kind, cont, reset, rows) = event_cont_sync_wear();
            let mut slots = [InvSlot::default(); CONT_SYNC_BATCH];
            slots[..rows.len()].copy_from_slice(&rows);
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ContSync {
                    kind,
                    cont,
                    reset,
                    slots,
                    count: rows.len() as u8,
                },
                "{name}: decode mismatch"
            );
            encode_event_cont_sync(kind, cont, reset, &rows, &mut buf).unwrap()
        }
        "event_piece_repaired_piece.bin" | "event_piece_repaired_deploy.bin" => {
            let (deploy, cx, cz, level, loc, row, healed, hp) =
                if name == "event_piece_repaired_piece.bin" {
                    event_piece_repaired_piece()
                } else {
                    event_piece_repaired_deploy()
                };
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::PieceRepaired {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc,
                    row,
                    healed,
                    hp,
                },
                "{name}: decode mismatch"
            );
            encode_event_piece_repaired(deploy, cx, cz, level, loc, row, healed, hp, &mut buf)
                .unwrap()
        }
        "event_charge_placed_piece.bin" | "event_charge_placed_deploy.bin" => {
            let (deploy, cx, cz, level, loc, row, fuse) = if name == "event_charge_placed_piece.bin"
            {
                event_charge_placed_piece()
            } else {
                event_charge_placed_deploy()
            };
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ChargePlaced {
                    deploy,
                    cx,
                    cz,
                    level,
                    loc,
                    row,
                    fuse,
                },
                "{name}: decode mismatch"
            );
            encode_event_charge_placed(deploy, cx, cz, level, loc, row, fuse, &mut buf).unwrap()
        }
        "event_cont_close.bin" => {
            let (kind, cont, reset) = event_cont_close();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ContSync {
                    kind,
                    cont,
                    reset,
                    slots: [InvSlot::default(); CONT_SYNC_BATCH],
                    count: 0,
                },
                "{name}: decode mismatch"
            );
            encode_event_cont_sync(kind, cont, reset, &[], &mut buf).unwrap()
        }
        "event_oven_lit.bin" | "event_oven_out.bin" => {
            let (cx, cz, level, loc, lit, by) = if name == "event_oven_lit.bin" {
                event_oven_lit()
            } else {
                event_oven_out()
            };
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Oven {
                    cx,
                    cz,
                    level,
                    loc,
                    lit,
                    by,
                },
                "{name}: decode mismatch"
            );
            encode_event_oven(cx, cz, level, loc, lit, by, &mut buf).unwrap()
        }
        "event_shot.bin" => {
            let (shooter, yaw, pitch, speed_mmpt, drop_mmpt2) = event_shot();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Shot {
                    shooter,
                    yaw,
                    pitch,
                    pitch_fine: -37,
                    speed_mmpt,
                    drop_mmpt2,
                },
                "{name}: decode mismatch"
            );
            encode_event_shot(shooter, yaw, pitch, -37, speed_mmpt, drop_mmpt2, &mut buf).unwrap()
        }
        "event_impact.bin" => {
            let (qx, qy, qz, surf, kind) = event_impact();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Impact {
                    qx,
                    qy,
                    qz,
                    surf,
                    kind
                },
                "{name}: decode mismatch"
            );
            encode_event_impact(qx, qy, qz, surf, kind, &mut buf).unwrap()
        }
        "event_swing.bin" => {
            let swinger = event_swing();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Swing { swinger },
                "{name}: decode mismatch"
            );
            encode_event_swing(swinger, &mut buf).unwrap()
        }
        "event_howl.bin" => {
            let mob = protocol::goldens::event_howl();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Howl { mob },
                "{name}: decode mismatch"
            );
            protocol::encode_event_howl(mob, &mut buf).unwrap()
        }
        "event_skins.bin" => {
            let cat = protocol::goldens::event_skins();
            match decode_event(fixture).unwrap() {
                EventMsg::Skins {
                    total,
                    first,
                    count,
                    names,
                    lens,
                    rows,
                } => {
                    assert_eq!((total, first, count), (3, 0, 3), "{name}");
                    for i in 0..3 {
                        assert_eq!(rows[i], cat.rows[i], "{name}: row {i}");
                        assert_eq!(&names[i][..lens[i] as usize], cat.name(i), "{name}");
                    }
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            protocol::encode_event_skins(&cat, 0, &mut buf).unwrap().0
        }
        "event_vend_offers.bin" => {
            let (vc, names) = protocol::goldens::event_vend_offers();
            match decode_event(fixture).unwrap() {
                EventMsg::VendOffers {
                    total,
                    first,
                    count,
                    rows,
                    lens,
                    ..
                } => {
                    assert_eq!((total, first, count), (3, 0, 3), "{name}");
                    assert_eq!(&rows[..3], &vc.offers[..3], "{name}");
                    assert_eq!(&lens[..3], &[7, 0, 4], "{name}");
                }
                other => panic!("{name}: wrong variant {other:?}"),
            }
            protocol::encode_event_vend_offers(&vc, &names, 0, &mut buf)
                .unwrap()
                .0
        }
        "event_sentry_lock.bin" => {
            let (sentry, target) = protocol::goldens::event_sentry_lock();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SentryLock { sentry, target },
                "{name}: decode mismatch"
            );
            protocol::encode_event_sentry_lock(sentry, target, &mut buf).unwrap()
        }
        "event_work_def.bin" => {
            let (wc, name, floor, ceiling) = protocol::goldens::event_work_def();
            match decode_event(fixture).unwrap() {
                EventMsg::WorkDef {
                    total,
                    index,
                    def,
                    name: n,
                    name_len,
                    floor_name,
                    floor_len,
                    ceiling_name,
                    ceiling_len,
                    boost_knob,
                    boost_pct,
                    convoy_every,
                } => {
                    assert_eq!(convoy_every, 2 * 3600 * 30, "work def: its convoys");
                    assert_eq!((total, index), (2, 1), "{name:?}: index");
                    assert_eq!(def, wc.defs[1], "work def: decode mismatch");
                    assert_eq!(&n[..name_len as usize], name);
                    assert_eq!(&floor_name[..floor_len as usize], floor);
                    assert_eq!(&ceiling_name[..ceiling_len as usize], ceiling);
                    assert_eq!(
                        (boost_knob, boost_pct),
                        (sim_core::works::KNOB_SMELT_PCT, 200),
                        "work def: its ceiling's boost"
                    );
                }
                other => panic!("work def: decoded {other:?}"),
            }
            protocol::encode_event_work_def(&wc, 1, name, floor, ceiling, &mut buf).unwrap()
        }
        "event_work_state.bin" => {
            let (index, work, n, mine, unlocks) = protocol::goldens::event_work_state();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::WorkState {
                    index,
                    state: work.state,
                    lights_at: work.lit_at as u32,
                    fuel: work.fuel,
                    n,
                    got: work.got,
                    mine,
                    unlocks,
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_work_state(index, &work, n, mine, unlocks, &mut buf).unwrap()
        }
        "event_arc_place.bin" => {
            let (kind, index, total, spot, name, topics, offers) =
                protocol::goldens::event_arc_place();
            match decode_event(fixture).unwrap() {
                EventMsg::ArcPlace {
                    kind: k,
                    index: i,
                    total: t,
                    spot: sp,
                    name: n,
                    name_len,
                    n_topics,
                    topics: tt,
                    topic_lens,
                    offers: oo,
                    ..
                } => {
                    assert_eq!((k, i, t, sp), (kind, index, total, spot));
                    assert_eq!(&n[..name_len as usize], name);
                    assert_eq!(n_topics, 3);
                    for j in 0..3 {
                        assert_eq!(&tt[j][..topic_lens[j] as usize], topics[j]);
                        assert_eq!(oo[j], offers[j]);
                    }
                }
                other => panic!("arc place: decoded {other:?}"),
            }
            protocol::encode_event_arc_place(
                kind, index, total, &spot, name, &topics, &offers, 0, 0, &mut buf,
            )
            .unwrap()
        }
        "event_arc_text.bin" => {
            let (kind, index, topic, gift, text) = protocol::goldens::event_arc_text();
            match decode_event(fixture).unwrap() {
                EventMsg::ArcText {
                    kind: k,
                    index: i,
                    topic: t,
                    gift: g,
                    text: x,
                    len,
                } => {
                    assert_eq!((k, i, t, g), (kind, index, topic, gift));
                    assert_eq!(&x[..len as usize], text);
                }
                other => panic!("arc text: decoded {other:?}"),
            }
            protocol::encode_event_arc_text(kind, index, topic, gift, text, &mut buf).unwrap()
        }
        "event_arc_dials.bin" => {
            let (mech, dials, resting) = protocol::goldens::event_arc_dials();
            let mut all = [0u8; sim_core::limits::MAX_DIALS];
            all[..3].copy_from_slice(&dials);
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ArcDials {
                    mech,
                    n: 3,
                    dials: all,
                    resting
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_arc_dials(mech, &dials, resting, &mut buf).unwrap()
        }
        "event_glyphs.bin" => {
            let mask = protocol::goldens::event_glyphs();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Glyphs { mask },
                "{name}: decode mismatch"
            );
            protocol::encode_event_glyphs(mask, &mut buf).unwrap()
        }
        "event_mech_solved.bin" => {
            let (mech, by) = protocol::goldens::event_mech_solved();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::MechSolved { mech, by },
                "{name}: decode mismatch"
            );
            protocol::encode_event_mech_solved(mech, by, &mut buf).unwrap()
        }
        "event_alphabet.bin" => {
            let text = protocol::goldens::event_alphabet();
            match decode_event(fixture).unwrap() {
                EventMsg::Alphabet { text: t, len } => assert_eq!(&t[..len as usize], text),
                other => panic!("alphabet: decoded {other:?}"),
            }
            protocol::encode_event_alphabet(text, &mut buf).unwrap()
        }
        "event_work.bin" => {
            let (index, what, by) = protocol::goldens::event_work();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Work { index, what, by },
                "{name}: decode mismatch"
            );
            protocol::encode_event_work(index, what, by, &mut buf).unwrap()
        }
        "event_arc_refused.bin" => {
            let (code, op, target) = protocol::goldens::event_arc_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::ArcRefused { code, op, target },
                "{name}: decode mismatch"
            );
            protocol::encode_event_arc_refused(code, op, target, &mut buf).unwrap()
        }
        "event_fire.bin" => {
            let (qx, qy, qz, until) = protocol::goldens::event_fire();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Fire { qx, qy, qz, until },
                "{name}: decode mismatch"
            );
            protocol::encode_event_fire(qx, qy, qz, until, &mut buf).unwrap()
        }
        "event_ammo.bin" => {
            let (weapon, round) = protocol::goldens::event_ammo();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Ammo { weapon, round },
                "{name}: decode mismatch"
            );
            protocol::encode_event_ammo(weapon, round, &mut buf).unwrap()
        }
        "event_lodged_sync.bin" => {
            let (reset, recs) = protocol::goldens::event_lodged_sync();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::LodgedSync {
                    reset,
                    recs,
                    count: recs.len() as u8,
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_lodged_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_heard.bin" => {
            let (body, deed, item) = protocol::goldens::event_heard();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Heard { body, deed, item },
                "{name}: decode mismatch"
            );
            protocol::encode_event_heard(body, deed, item, &mut buf).unwrap()
        }
        "event_gate_spawn.bin" => {
            let ready_at = protocol::goldens::event_gate_spawn();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::GateSpawn { ready_at },
                "{name}: decode mismatch"
            );
            protocol::encode_event_gate_spawn(ready_at, &mut buf).unwrap()
        }
        "event_hostile.bin" => {
            let until = protocol::goldens::event_hostile();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Hostile { until },
                "{name}: decode mismatch"
            );
            protocol::encode_event_hostile(until, &mut buf).unwrap()
        }
        "event_card_doors.bin" => {
            let bits = protocol::goldens::event_card_doors();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::CardDoors { bits },
                "{name}: decode mismatch"
            );
            protocol::encode_event_card_doors(bits, &mut buf).unwrap()
        }
        "event_swipe_refused.bin" => {
            let (code, door) = protocol::goldens::event_swipe_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SwipeRefused { code, door },
                "{name}: decode mismatch"
            );
            protocol::encode_event_swipe_refused(code, door, &mut buf).unwrap()
        }
        "event_vend.bin" => {
            let (offer, times) = protocol::goldens::event_vend();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Vend { offer, times },
                "{name}: decode mismatch"
            );
            protocol::encode_event_vend(offer, times, &mut buf).unwrap()
        }
        "event_vend_refused.bin" => {
            let (code, offer) = protocol::goldens::event_vend_refused();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::VendRefused { code, offer },
                "{name}: decode mismatch"
            );
            protocol::encode_event_vend_refused(code, offer, &mut buf).unwrap()
        }
        "event_skins_owned.bin" => {
            let owned = protocol::goldens::event_skins_owned();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::SkinsOwned { owned },
                "{name}: decode mismatch"
            );
            protocol::encode_event_skins_owned(&owned, &mut buf).unwrap()
        }
        "event_plant.bin" => {
            let p = protocol::goldens::event_plant();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Plant(p),
                "{name}: decode mismatch"
            );
            protocol::encode_event_plant(&p, &mut buf).unwrap()
        }
        "event_plant_gone.bin" => {
            let (id, reason) = protocol::goldens::event_plant_gone();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::PlantGone { id, reason },
                "{name}: decode mismatch"
            );
            protocol::encode_event_plant_gone(id, reason, &mut buf).unwrap()
        }
        "event_plant_sync.bin" => {
            let (reset, recs) = protocol::goldens::event_plant_sync();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::PlantSync {
                    reset,
                    recs,
                    count: protocol::PLANT_SYNC_BATCH as u8,
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_plant_sync(reset, &recs, &mut buf).unwrap()
        }
        "event_worn.bin" => {
            let (id, items, skins) = protocol::goldens::event_worn();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Worn { id, items, skins },
                "{name}: decode mismatch"
            );
            protocol::encode_event_worn(id, &items, &skins, &mut buf).unwrap()
        }
        "event_tag.bin" => {
            let (id, address, label, pic, guild) = protocol::goldens::event_tag();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Tag {
                    id,
                    address,
                    name: label,
                    pic,
                    guild
                },
                "{name}: decode mismatch"
            );
            protocol::encode_event_tag(id, &address, &label, pic, &guild, &mut buf).unwrap()
        }
        "event_crew.bin" => {
            let (id, of) = protocol::goldens::event_crew();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Crew { id, of },
                "{name}"
            );
            protocol::encode_event_crew(id, of, &mut buf).unwrap()
        }
        "event_team_pins.bin" => {
            let (from, pins) = protocol::goldens::event_team_pins();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::TeamPins { from, pins },
                "{name}"
            );
            protocol::encode_event_team_pins(from, &pins, &mut buf).unwrap()
        }
        "event_healed.bin" => {
            let (by, to, item) = protocol::goldens::event_healed();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Healed { by, to, item },
                "{name}"
            );
            protocol::encode_event_healed(by, to, item, &mut buf).unwrap()
        }
        "event_bag_given.bin" => {
            let by = protocol::goldens::event_bag_given();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::BagGiven { by },
                "{name}"
            );
            protocol::encode_event_bag_given(by, &mut buf).unwrap()
        }
        "event_beacon.bin" => {
            let (index, beacon) = protocol::goldens::event_beacon();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Beacon {
                    index,
                    beacon: Some(beacon),
                    cold: 0
                },
                "{name}"
            );
            protocol::encode_event_beacon(index, Some(&beacon), 0, &mut buf).unwrap()
        }
        "event_beacon_gone.bin" => {
            let (index, cold) = protocol::goldens::EVENT_BEACON_GONE;
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Beacon {
                    index,
                    beacon: None,
                    cold
                },
                "{name}"
            );
            protocol::encode_event_beacon(index, None, cold, &mut buf).unwrap()
        }
        "event_claim.bin" => {
            let (yours, blocked) = protocol::goldens::event_claim();
            assert_eq!(
                decode_event(fixture).unwrap(),
                EventMsg::Claim { yours, blocked },
                "{name}"
            );
            protocol::encode_event_claim(yours, blocked, &mut buf).unwrap()
        }
        other => panic!("unknown event fixture {other}"),
    };
    assert_eq!(&buf[..len], fixture, "{name}: bytes drifted");
}

/// The hotbar selector's wire domain is 0–5: the encoder refuses 6+ and
/// the decoder refuses a 6 or 7 someone forges into the 3-bit field.
#[test]
fn test_input_sel_domain_is_enforced() {
    let mut dg = InputDatagram::new(1, 0, 9);
    dg.push(InputFrame {
        seq: 3,
        sel: 6,
        ..InputFrame::default()
    })
    .unwrap();
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    assert_eq!(encode_input(&dg, &mut buf), Err(WireError::Range));

    // Forge sel = 7 on the wire: a one-frame datagram's sel field is its
    // last 3 payload bits. Encode a valid frame, then read the layout
    // back with the sel bits forced high via a re-encoded bit image.
    let mut ok = InputDatagram::new(1, 0, 9);
    ok.push(InputFrame {
        seq: 3,
        sel: 5,
        ..InputFrame::default()
    })
    .unwrap();
    let len = encode_input(&ok, &mut buf).unwrap();
    assert_eq!(decode_input(&buf[..len]).unwrap(), ok);
    // sel is the last 3 bits of the one frame (header: kind + ack:16 +
    // ack_bits:32 + playout:4 + frame_count:4, then first_seq:16 and 56
    // frame bits before it; the writer is LSB-first within each byte):
    // force all three high — sel 7 — and decode must refuse.
    // Offsets derived from `KIND_BITS`, never typed: v27 widened it 3 → 4
    // and a literal here silently moved every field this test pokes —
    // and v61 shrank `first_client_tick:32` to `playout_ticks:4`, which
    // moved it again. v127's `pitch_fine` is eight more frame bits.
    let sel_bit = KIND_BITS as usize + 16 + 32 + 4 + 4 + 16 + 56;
    for b in 0..3 {
        let bit = sel_bit + b;
        buf[bit / 8] |= 1 << (bit % 8);
    }
    assert_eq!(decode_input(&buf[..len]), Err(WireError::Malformed));
}

/// The upgrade action's material domain is **saturated** since wire v34,
/// and that is a fact about this field worth stating rather than a test
/// that got easier. Twig took code 0 and pushed wood/stone/metal to 1/2/3
/// (`build.rs` `MAT_TWIG`), so all four values a 2-bit field can hold now
/// name a real rung — which means **the wire can no longer refuse a bad
/// material, because there is no longer such a thing as a bad one here.**
///
/// Before v34 this test forged a 3 into the field and watched the decoder
/// reject it. There is nothing left to forge. What replaces it is the two
/// checks that still have teeth:
///
/// 1. The **encoder** refuses 4+, which is the value that would not fit
///    the field at all and would otherwise be written truncated — the
///    same silent-wrong-value class the forge test was aimed at.
/// 2. **Every one of the four rungs round-trips to itself**, which is
///    what pins the field's position and width now that no illegal
///    pattern can do it. Get the offset wrong and at least one rung comes
///    back as another.
///
/// The thing that watches the saturation is
/// `event::wire_domains::every_domain_fits_its_wire_field`: a fifth grade
/// would fail it on capacity rather than reaching a decoder that has no
/// room left to complain. That test is the guard this one used to be.
#[test]
fn test_upgrade_material_domain_is_enforced() {
    let (cx, cz, level, loc, _) = action_upgrade();
    let mut buf = [0u8; 64];
    // Over the field's capacity: refused before a byte is written.
    for over in [4u8, 5, 255] {
        assert_eq!(
            encode_action_upgrade(cx, cz, level, loc, over, &mut buf),
            Err(WireError::Range),
            "encoder accepted material {over}, which does not fit 2 bits"
        );
    }

    // And every live rung survives the round trip as itself.
    for rung in [
        sim_core::build::MAT_TWIG,
        sim_core::build::MAT_WOOD,
        sim_core::build::MAT_STONE,
        sim_core::build::MAT_METAL,
    ] {
        let len = encode_action_upgrade(cx, cz, level, loc, rung, &mut buf).unwrap();
        match decode_action(&buf[..len]).unwrap() {
            ActionMsg::Upgrade { material, .. } => {
                assert_eq!(material, rung, "rung {rung} decoded as {material}")
            }
            other => panic!("material {rung}: wrong variant {other:?}"),
        }
    }
}

/// Chat is the one field a player authors, so it is the one field a
/// player can forge. Both edges hold the same rule: the encoder refuses
/// to build a line the decoder would refuse, and the decoder refuses a
/// hand-built frame that skipped the encoder — including a line that is
/// merely *non-canonical* (untrimmed), so one line has exactly one
/// encoding and this fixture means what it says.
#[test]
fn test_chat_text_domain_is_enforced() {
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    // Encoder side.
    for bad in [
        &b""[..],
        &b"   "[..],
        &b"line\nbreak"[..],
        &b"esc\x1b"[..],
        &[0xff, 0xfe][..],
        &[b'a'; protocol::CHAT_MAX_BYTES + 1][..],
    ] {
        assert_eq!(
            encode_chat(bad, protocol::Channel::Local, &mut buf),
            Err(WireError::Range),
            "encoder accepted {bad:?}"
        );
    }
    assert!(encode_chat(
        &[b'a'; protocol::CHAT_MAX_BYTES],
        protocol::Channel::Global,
        &mut buf
    )
    .is_ok());

    // Decoder side: hand-built frames the encoder cannot produce.
    let forge = |channel: u32, raw: &[u8], claim_len: u32, out: &mut [u8]| -> usize {
        let mut w = protocol::bits::BitWriter::new(out);
        w.write(KIND_CHAT, KIND_BITS).unwrap();
        w.write(channel, 2).unwrap();
        w.write(claim_len, 7).unwrap();
        for &b in raw {
            w.write(b as u32, 8).unwrap();
        }
        w.finish()
    };
    let mut wide = [0u8; 160];
    for (raw, claim) in [
        (&b" untrimmed"[..], 10u32), // non-canonical
        (&b"nul\0byte"[..], 8),      // control char
        (&[0xc3, 0x28][..], 2),      // invalid UTF-8
        (&[b'a'; 127][..], 127),     // length past CHAT_MAX_BYTES
        (&b""[..], 0),               // empty
    ] {
        let n = forge(0, raw, claim, &mut wide);
        assert_eq!(
            decode_chat(&wide[..n]),
            Err(WireError::Malformed),
            "decoder accepted a forged {raw:?}"
        );
    }
    // And the same rule on the relay: a forged S→C line is refused too —
    // the same message the encoder produces, rebuilt with a bell where
    // its first letter was.
    let (from, channel, text) = event_chat();
    let n = encode_event_chat(from, channel, &text, &mut wide).unwrap();
    let mut broken = wide;
    let mut w = protocol::bits::BitWriter::new(&mut broken[..n]);
    w.write(protocol::KIND_EVENT, KIND_BITS).unwrap();
    w.write(23, 5).unwrap();
    w.write(from, 32).unwrap();
    w.write(2, 2).unwrap(); // the fixture's team channel
    w.write(text.len() as u32, 7).unwrap();
    w.write(0x07, 8).unwrap(); // a bell where the first letter was
    for &b in &text.as_bytes()[1..] {
        w.write(b as u32, 8).unwrap();
    }
    let m = w.finish();
    assert_eq!(decode_event(&broken[..m]), Err(WireError::Malformed));
}

/// The delta packet earns its keep: the same content absolute-encoded
/// must be strictly bigger, or delta encoding silently stopped engaging.
#[test]
fn test_delta_actually_compresses() {
    let case = snapshot_delta();
    let (_, delta_len) = encode_case(&case);
    let mut absolute = snapshot_delta();
    absolute.baseline_len = 0;
    absolute.header.baseline_age = 0;
    let (_, abs_len) = encode_case(&absolute);
    assert!(
        delta_len < abs_len,
        "delta ({delta_len} B) not smaller than absolute ({abs_len} B)"
    );
}

/// The welcome's `dev` bit survives a roundtrip BOTH ways. The golden
/// fixture pins the true case (a false bit is indistinguishable from the
/// zero padding it sits in); this pins the false case, and that the two
/// encodings actually differ — a `dev` the encoder dropped on the floor
/// would ship every public shard the dev affordances.
#[test]
fn test_welcome_dev_bit_roundtrips() {
    let mut on = [0u8; 64];
    let mut off = [0u8; 64];
    let dev_on = welcome();
    assert!(dev_on.dev, "the golden welcome must pin the true case");
    let dev_off = protocol::Welcome {
        dev: false,
        ..dev_on
    };
    let n_on = encode_welcome(&dev_on, &mut on).unwrap();
    let n_off = encode_welcome(&dev_off, &mut off).unwrap();
    assert_eq!(decode_welcome(&on[..n_on]).unwrap(), dev_on);
    assert_eq!(decode_welcome(&off[..n_off]).unwrap(), dev_off);
    assert_ne!(
        &on[..n_on],
        &off[..n_off],
        "dev true and false encode identically — the bit is not on the wire"
    );
}

/// Worst-case shape at the interest-set cap fits the datagram budget
/// (DESIGN.md §5.3/§5.5: 1100 B, shed-not-fragment).
#[test]
fn test_snapshot_cap_within_budget() {
    let case = snapshot_cap();
    let (_, len) = encode_case(&case);
    assert!(
        len <= DATAGRAM_BUDGET_BYTES,
        "cap snapshot {len} B blows the {DATAGRAM_BUDGET_BYTES} B budget"
    );
    // And the worst input datagram is nowhere near the budget either.
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
    let len = encode_input(&input_full(), &mut buf).unwrap();
    assert!(len <= DATAGRAM_BUDGET_BYTES);
}

/// Decode is total: every single-bit corruption of every fixture, every
/// truncation, several-byte corruptions of every fixture, 10k pseudorandom
/// buffers, and 10k more that start with a real kind must return — Ok or
/// Err, never a panic (the server decodes client-driven bytes; a panic is a
/// remote crash). Every decoder and peek a peer's bytes reach is asked,
/// the handshake's included. The decoded value on corruption is
/// unspecified; not panicking and not unbounded work is the contract.
#[test]
fn test_decode_is_total() {
    let delta_case = snapshot_delta();
    let try_both = |bytes: &[u8]| {
        let _ = decode_input(bytes);
        let _ = decode_snapshot(bytes, &[]);
        let _ = decode_snapshot(bytes, delta_case.baseline());
        let _ = decode_hello(bytes);
        let _ = decode_welcome(bytes);
        let _ = decode_refuse(bytes);
        let _ = decode_event(bytes);
        let _ = decode_action(bytes);
        let _ = decode_chat(bytes);
        let _ = protocol::decode_voice_up(bytes);
        let _ = protocol::decode_voice(bytes);
        let _ = decode_auth(bytes);
        let _ = decode_challenge(bytes);
        let _ = protocol::decode_watch(bytes);
        let _ = protocol::peek_kind(bytes);
        let _ = protocol::peek_hello_version(bytes);
        let _ = protocol::peek_snapshot_header(bytes);
    };
    let mut scratch = [0u8; DATAGRAM_BUDGET_BYTES];
    for fixture in GOLDEN {
        for cut in 0..fixture.len() {
            try_both(&fixture[..cut]);
        }
        for bit in 0..fixture.len() * 8 {
            let s = &mut scratch[..fixture.len()];
            s.copy_from_slice(fixture);
            s[bit / 8] ^= 1 << (bit % 8);
            try_both(s);
        }
    }
    let mut rng = Pcg32::new(0x0047_4154_4553, 15);
    for _ in 0..10_000 {
        let len = rng.next_bounded(DATAGRAM_BUDGET_BYTES as u32 + 1) as usize;
        let s = &mut scratch[..len];
        for b in s.iter_mut() {
            *b = rng.next_bounded(256) as u8;
        }
        try_both(s);
    }
    // Random bytes behind a real kind. The kind is the first field every
    // decoder reads (its low bits, LSB first), so uniform bytes stop there
    // nearly always; with the kind forced, each decoder's body gets the
    // garbage instead.
    let mut rng = Pcg32::new(0x0047_4154_4553, 16);
    for _ in 0..10_000 {
        let len = 1 + rng.next_bounded(DATAGRAM_BUDGET_BYTES as u32) as usize;
        let s = &mut scratch[..len];
        for b in s.iter_mut() {
            *b = rng.next_bounded(256) as u8;
        }
        s[0] = (s[0] & !((1 << KIND_BITS) - 1)) | rng.next_bounded(1 << KIND_BITS) as u8;
        try_both(s);
    }
    // Several bytes of a real message overwritten at once, kind kept, and the
    // length sometimes changed: the counts and sub-tags a single flipped bit
    // reaches only one at a time.
    let mut rng = Pcg32::new(0x0047_4154_4553, 17);
    for fixture in GOLDEN {
        if fixture.is_empty() {
            continue;
        }
        for _ in 0..32 {
            let len = match rng.next_bounded(4) {
                0 => 1 + rng.next_bounded(DATAGRAM_BUDGET_BYTES as u32) as usize,
                _ => fixture.len().min(DATAGRAM_BUDGET_BYTES),
            };
            let s = &mut scratch[..len];
            for (i, b) in s.iter_mut().enumerate() {
                *b = fixture.get(i).copied().unwrap_or(0);
            }
            for _ in 0..1 + rng.next_bounded(4) {
                let at = rng.next_bounded(len as u32) as usize;
                s[at] = rng.next_bounded(256) as u8;
            }
            s[0] = (s[0] & !((1 << KIND_BITS) - 1)) | (fixture[0] & ((1 << KIND_BITS) - 1));
            try_both(s);
        }
    }
}

/// The module header at the top of `lib.rs` is the only place either
/// datagram's layout is spelled out end to end, so it is what a reader
/// (or a reviewer costing a worst-case packet) reasons from — and the
/// byte-goldens above are structurally incapable of noticing when it goes
/// stale, because they compare bytes the same encoder produced. Nothing in
/// a fixture disagrees with a comment. This gate closes that: the header
/// must state the kind width the code actually writes.
///
/// Two assertions, and neither counts occurrences — a later lane adding a
/// third layout line must not turn this red for the wrong reason.
///
/// 1. Every `kind:<n>` the header spells equals [`KIND_BITS`], and the
///    header names `KIND_BITS` itself, so the prose points at the constant
///    rather than restating a number that can drift away from it. It
///    caught exactly that: the header said `kind:3` from v0 through v30,
///    four bits wrong since the v27 widening.
/// 2. The present-tense phrase "3-bit kind space" appears nowhere in
///    lib.rs. Past-tense siblings are deliberately untouched and must stay
///    ("the last code the 3-bit kind field had left", on `KIND_CHAT`):
///    CLAUDE.md is explicit that a historical citation is history and
///    stays, while a present-tense claim about what the wire *is* is a
///    statement this gate is entitled to check. `KIND_CHALLENGE = 8`
///    falsifies the present-tense reading twenty lines below where it was
///    written.
#[test]
fn test_module_header_states_the_real_kind_width() {
    const SRC: &str = include_str!("../src/lib.rs");
    // Every `//!` line in the file, not the leading run: a blank line or an
    // inner attribute inserted mid-header would truncate a `take_while` and
    // leave the second schema's width silently unchecked while the vacuity
    // guard below still saw one. `clippy.toml` disallows `String` in this
    // crate, so the lines are walked as borrowed slices, never joined.
    let header = || SRC.lines().filter(|l| l.starts_with("//!"));
    assert!(
        header().next().is_some(),
        "lib.rs has no `//!` module header to check"
    );

    let mut widths_seen = 0usize;
    let mut names_the_constant = false;
    for line in header() {
        names_the_constant |= line.contains("KIND_BITS");
        let mut rest = line;
        while let Some(at) = rest.find("kind:") {
            rest = &rest[at + "kind:".len()..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let Ok(n) = rest[..end].parse::<u32>() else {
                continue;
            };
            widths_seen += 1;
            assert_eq!(
                n, KIND_BITS,
                "module header says the wire's kind field is {n} bits; \
                 KIND_BITS is {KIND_BITS} and that is what every encoder writes"
            );
        }
    }
    assert!(
        widths_seen > 0,
        "the module header no longer spells a `kind:<n>` width — the layout \
         statement this gate checks has gone missing, which is not a fix"
    );
    assert!(
        names_the_constant,
        "the module header states a kind width without naming KIND_BITS — \
         point the prose at the constant so the next widening cannot leave \
         it behind, as v27's did"
    );

    assert!(
        !SRC.contains("3-bit kind space"),
        "lib.rs still claims a 3-bit kind space in the present tense; \
         KIND_CHALLENGE = 8 does not fit in three bits"
    );
}

/// **Every encoder this crate exports has a byte pin.**
///
/// The gate that was missing, found by asking a question nobody had asked:
/// `ACT_RESEARCH`, `SUB_RESEARCH`, `SUB_RESEARCH_REFUSED` and `SUB_KNOWN`
/// landed at v32 and crossed **five versions** — v33, v34, v35, v36, v37 —
/// with no fixture. `test_protocol_golden` was green the whole way, because
/// it checks the fixtures that exist and had no opinion about the ones that
/// do not. `FIXTURES` is a hand-written manifest and a hand-written manifest
/// is only as complete as the last person to remember it.
///
/// That is the third time this exact shape has been found in the research
/// lane alone: `bake_research` had no caller (so a live shard installed an
/// empty table), the three event subtypes had no `decode_event` arm (so
/// every frame decoded `Malformed`), and now the whole lane had no golden.
/// Each time the sim was correct and gated, and each time the thing that
/// was wrong was a *seam nothing enumerated*. So this gate does not check a
/// value — it checks a **set**, which is the class of defect that keeps
/// getting through (`CLAUDE.md`: a build step that enumerates by walking is
/// only as correct as the tidiness of the box it runs on).
///
/// Deliberately no exemption list. Every one of the 64 encoders is pinned
/// as of this commit, so an exemption would only ever be a place to hide
/// the next one.
#[test]
fn every_encoder_has_a_golden() {
    const EVENT_SRC: &str = include_str!("../src/event.rs");
    const LIB_SRC: &str = include_str!("../src/lib.rs");
    const GEN_SRC: &str = include_str!("../examples/gen_goldens.rs");

    let mut encoders: Vec<&str> = Vec::new();
    for (src, prefix) in [
        (EVENT_SRC, "pub fn encode_event_"),
        (LIB_SRC, "pub fn encode_action_"),
    ] {
        for line in src.lines() {
            let line = line.trim();
            if line.starts_with("//") {
                continue;
            }
            let Some(rest) = line.strip_prefix(prefix) else {
                continue;
            };
            let Some((tail, _)) = rest.split_once('(') else {
                continue;
            };
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_lowercase() || c == '_') {
                // `prefix` minus the `pub fn `, plus the name's tail.
                let full = &line["pub fn ".len()..line.find('(').unwrap()];
                if !encoders.contains(&full) {
                    encoders.push(full);
                }
            }
        }
    }

    assert!(
        encoders.len() > 50,
        "the encoder scan found only {} — the `pub fn encode_…` shape \
         changed and this gate is now checking nothing",
        encoders.len()
    );

    /// Does `src` contain a **call** to `name` — the name followed
    /// immediately by `(`?
    ///
    /// The call site, not the `use` list: `gen_goldens` imports by bare
    /// name, so matching the name alone would count an import as a pin. The
    /// paren is also what separates `encode_event_research` from
    /// `encode_event_research_refused`, which is a real pair here. Written
    /// as a scan rather than `contains(&format!(…))` because `format!` is
    /// clippy-walled in this workspace and one allocation is not worth an
    /// `#[allow]`.
    fn calls(src: &str, name: &str) -> bool {
        let mut from = 0;
        while let Some(i) = src[from..].find(name) {
            let at = from + i;
            if src[at + name.len()..].starts_with('(') {
                return true;
            }
            from = at + name.len();
        }
        false
    }

    let mut unpinned: Vec<&str> = Vec::new();
    for name in &encoders {
        if !calls(GEN_SRC, name) {
            unpinned.push(name);
        }
    }

    assert!(
        unpinned.is_empty(),
        "{} encoder(s) produce bytes that no golden fixture pins, so their \
         layout can drift with `test_protocol_golden` green: {:?}. Add a \
         constructor to `goldens.rs`, a name to `FIXTURES`, a writer to \
         `gen_goldens.rs` and a dispatch line to this file — the research \
         lane crossed five versions unpinned because nothing asked.",
        unpinned.len(),
        unpinned
    );
}

/// The fixture whose name ends in `suffix`, by index into `GOLDEN`.
///
/// By name rather than by index: `FIXTURES` is positional, so an index
/// re-points at another message the moment a name is inserted rather than
/// appended — and a lookup that finds nothing is one `unwrap_or` away from a
/// gate that checks nothing.
fn fixture_index(name: &str) -> usize {
    FIXTURES
        .iter()
        .position(|n| *n == name)
        .unwrap_or_else(|| panic!("no fixture named `{name}` — this gate is aimed at nothing"))
}

/// **The input golden exercises all eight button bits, both ways.**
///
/// `input_full` drew `buttons` from `next_bounded(4)` from v0 to v46, so
/// the one fixture that carries a button pinned bits 0–1 and nothing else:
/// `BTN_PRIMARY`, `BTN_JUMP` and every unmeant bit were outside the draw
/// (NOW.md §5c, found while landing jump). No byte on the wire was wrong —
/// the field is eight bits wide either way — but under that draw an
/// encoder that masked or reordered the high nibble would have regenerated
/// a green fixture, and `decode_input`'s doc names a silently narrowed
/// octet as the one wrong answer this codec must never give.
///
/// **What this gate is actually for, measured rather than assumed.** With
/// the draw wide, a masking encoder reddens `golden_input`'s round-trip on
/// its own (proven: mask `& BTN_MASK` at `encode_input`, regenerate — that
/// gate fails too). What nothing else catches is the *coverage* narrowing
/// back: narrow the draw and regenerate and `test_protocol_golden` is
/// green, because the fixture agrees with the constructor that produced
/// it — this gate is the only red one (also proven). So its job is to keep
/// the fixture wide enough for the other gates to have something to see.
///
/// It reads the **fixture bytes** rather than `input_full()` because that
/// costs nothing and is strictly more: a constructor scan would say the
/// draw is wide even if the bytes on disk were written by an older,
/// narrower one.
///
/// Both directions: every bit set somewhere (a mask) and every bit clear
/// somewhere (an encoder that jams a bit high, and the reason a fixture of
/// all-`0xFF` frames would not do).
#[test]
fn the_input_golden_fuzzes_the_whole_button_octet() {
    let dg = decode_input(GOLDEN[fixture_index("input_full.bin")]).expect("the fixture decodes");
    let frames = dg.frames();
    assert!(
        frames.len() > 1,
        "the input fixture carries {} frame(s) — a one-frame fixture cannot \
         cover an octet and this gate would be asserting on a coin flip",
        frames.len()
    );

    let mut ones: u8 = 0;
    let mut zeros: u8 = 0;
    for f in frames {
        ones |= f.buttons;
        zeros |= !f.buttons;
    }
    assert_eq!(
        ones, 0xFF,
        "button bits {:#04x} are set in no frame of the input golden, so \
         nothing pins that the encoder writes them: widen `input_full`'s \
         draw, or set the missing bits on a named frame the way \
         `rng_entity` sets `sleeping`. The wire width is the target, not \
         `BTN_MASK` — bit 7 names no button and crosses whole on purpose \
         (`decode_input`'s doc).",
        !ones
    );
    assert_eq!(
        zeros, 0xFF,
        "button bits {:#04x} are set in EVERY frame of the input golden — \
         an encoder that jams a bit high would read as covered",
        !zeros
    );
}

/// **Each build store's `loc` fuzz covers that store's whole domain.**
///
/// The question §5c's button hole raised about every other fuzzed field:
/// `event_deploy_sync` draws `loc` from `next_bounded(4)`, which looks
/// identical to the button defect and is not one. A deployable lives on
/// the plane and the two straight edges — `loc_max(true)` — so four IS the
/// domain and a wider draw would make the fixture unencodable. The piece
/// store gained six more locs at v40 and its fixture draws all ten.
///
/// Written as coverage of a domain **derived from `sim_core::build`**
/// rather than as a bound copied from the generator, so it stays true if a
/// store gains a loc: the day `LOC_RISER_XLO` is not the top, this goes red
/// on the fixture that no longer reaches it rather than on the constant.
/// The piece goldens carry a LIVE plate — both signs in the batch, a negative
/// one in the single placement (build plate v1, wire v49).
///
/// `the_loc_fuzz_covers_each_stores_whole_domain`'s argument, applied to the
/// record's only signed field. `plate` is written biased, and every way of
/// getting a bias wrong — the wrong constant, an unsigned read, a width one
/// bit short — produces bytes identical to a correct encoder's **on zero**.
/// A fixture set that only ever carried 0 would pin the field's existence and
/// nothing about its meaning, which is the byte-golden hole this whole file's
/// header is about.
#[test]
fn the_piece_goldens_carry_a_live_plate() {
    use sim_core::build::{PLATE_RISE_MAX_BANDS, PLATE_SINK_MAX_BANDS};

    match decode_event(GOLDEN[fixture_index("event_piece_placed.bin")])
        .expect("piece placed decodes")
    {
        EventMsg::PiecePlaced { rec, .. } => assert!(
            rec.plate < 0,
            "the placed golden carries plate {}, so its bytes cannot tell a              dropped sign from a correct one",
            rec.plate
        ),
        other => panic!("the piece-placed fixture decoded as {other:?}"),
    }

    // The batch covers the FIELD's range, not the sim's knobs — `PLATE_BITS`
    // is deliberately wider, and a golden keyed on a balance knob moves every
    // time balance does (`goldens.rs` says so where the fixture is built).
    let width = 1usize << protocol::PLATE_BITS;
    let mut seen = vec![false; width];
    match decode_event(GOLDEN[fixture_index("event_piece_sync.bin")]).expect("piece sync decodes") {
        EventMsg::PieceSync { recs, count, .. } => {
            for rec in recs.iter().take(count as usize) {
                seen[(rec.plate as i32 + protocol::PLATE_BIAS) as usize] = true;
            }
        }
        other => panic!("the piece-sync fixture decoded as {other:?}"),
    }
    // Both ends of the field and both signs (v134's batch of eleven holds
    // fewer records than the field has values): a width one short loses an
    // end, a lost bias a sign.
    for band in [-protocol::PLATE_BIAS, protocol::PLATE_BIAS - 1, -1, 1] {
        assert!(
            seen[(band + protocol::PLATE_BIAS) as usize],
            "no piece in the sync golden carries plate {band}, so that value's \
             bytes are pinned by nothing — the field is {width} values wide"
        );
    }
    // ...and the field is wider than what the sim can produce. Narrower would
    // be a plate a base can latch and the wire cannot carry.
    assert!(
        (width as i32) > PLATE_RISE_MAX_BANDS + PLATE_SINK_MAX_BANDS,
        "the wire is narrower than the plates the sim can produce"
    );
}

#[test]
fn the_loc_fuzz_covers_each_stores_whole_domain() {
    use protocol::goldens::PIECE_SYNC_LOCS;
    use sim_core::build::LOC_EDGE_ZLO;

    let mut seen = [false; 16];
    match decode_event(GOLDEN[fixture_index("event_piece_sync.bin")]).expect("piece sync decodes") {
        EventMsg::PieceSync { recs, count, .. } => {
            for rec in recs.iter().take(count as usize) {
                seen[rec.loc as usize] = true;
            }
        }
        other => panic!("the piece-sync fixture decoded as {other:?}"),
    }
    // Since freeform W3 the piece store holds squares, edges and the four
    // flights on the grid, and `LOC_NONE` for what only a footprint names.
    for (loc, hit) in seen.iter().enumerate() {
        let legal = PIECE_SYNC_LOCS.contains(&(loc as u8));
        assert_eq!(
            *hit, legal,
            "loc {loc}: the piece-sync golden must carry exactly the locs the \
             store holds — one missing is pinned by nothing, one extra is a \
             forgery pinned as if it were legal"
        );
    }

    let mut seen = [false; 16];
    match decode_event(GOLDEN[fixture_index("event_deploy_sync.bin")]).expect("deploy sync decodes")
    {
        EventMsg::DeploySync { recs, count, .. } => {
            for rec in recs.iter().take(count as usize) {
                seen[rec.loc as usize] = true;
            }
        }
        other => panic!("the deploy-sync fixture decoded as {other:?}"),
    }
    // Since wire v89 the deploy store addresses the whole four bits: the two
    // straight edges hold inserts and every other value is a body slot
    // (`sim_core::deploy::BODY_LOCS`), so all sixteen must reach the bytes.
    for (loc, hit) in seen.iter().enumerate() {
        assert!(
            *hit,
            "no deployable in the sync golden sits at loc {loc} — the \
             deploy store addresses every four-bit loc and each one should \
             reach the bytes"
        );
    }
    assert!(sim_core::deploy::is_edge_loc(LOC_EDGE_ZLO));
}

/// A player turret's lock-on (v143) round-trips as a town sentry's does,
/// at both ends of the turret range, and an animal's slot is refused.
#[test]
fn a_turret_lock_round_trips_and_an_animal_is_refused() {
    let mut buf = [0u8; 64];
    let last = sim_core::turret::TURRET_SLOT0 + sim_core::limits::MAX_TURRETS - 1;
    for slot in [
        sim_core::sentry::SENTRY_SLOT0,
        sim_core::turret::TURRET_SLOT0,
        last,
    ] {
        let id = sim_core::mob::mob_id(slot);
        let len = protocol::encode_event_sentry_lock(id, 7, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::SentryLock {
                sentry: id,
                target: 7
            },
            "slot {slot}"
        );
    }
    assert!(protocol::encode_event_sentry_lock(sim_core::mob::mob_id(0), 7, &mut buf).is_err());
}
