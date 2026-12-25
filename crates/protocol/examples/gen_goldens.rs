//! Regenerate the golden fixtures from `protocol::goldens` — run only
//! alongside a `PROTO_VER` bump, and commit the new bytes with it
//! (CLAUDE.md wall 6): `cargo run -p protocol --example gen_goldens`.

// Host-side fixture writer: printing and fs are its job. The walls ban
// them in hot-path code; an example binary is not hot-path code.
#![allow(clippy::disallowed_macros)]

use protocol::{
    encode_action_access, encode_action_cancel, encode_action_craft, encode_action_demolish,
    encode_action_deploy, encode_action_feed, encode_action_loot, encode_action_place,
    encode_action_repair, encode_action_upgrade, encode_action_use, encode_chat, encode_event_auth,
    encode_event_bag_dropped, encode_event_bag_removed, encode_event_bag_sync,
    encode_event_build_refused, encode_event_catalog, encode_event_chat,
    encode_event_consume_refused, encode_event_consumed, encode_event_craft_done,
    encode_event_craft_q, encode_event_craft_refused, encode_event_death, encode_event_deploy_defs,
    encode_event_deploy_placed, encode_event_deploy_refused, encode_event_deploy_sync,
    encode_event_door, encode_event_gather, encode_event_gitem_sync, encode_event_health,
    encode_event_hit, encode_event_hurt, encode_event_inv, encode_event_knock,
    encode_event_piece_defs, encode_event_piece_placed, encode_event_piece_repaired,
    encode_event_piece_sync, encode_event_recipes, encode_event_removed, encode_event_slot_change,
    encode_event_slot_sync, encode_event_stock, encode_event_struct_hit, encode_event_vitals,
    encode_event_weak_mark, encode_hello, encode_input, encode_refuse, encode_snapshot,
    encode_welcome, goldens,
};
use protocol::{
    encode_action_consume, encode_action_container, encode_action_drink, encode_action_move,
    encode_action_research, encode_action_respawn, encode_action_throw, encode_event_charge_placed,
    encode_event_cont_sync, encode_event_drank, encode_event_move_refused, encode_event_moved,
    encode_event_oven, encode_event_recovered, encode_event_respawn, encode_event_shot,
    encode_event_wounded,
};
use sim_core::limits::DATAGRAM_BUDGET_BYTES;

fn write_fixture(name: &str, bytes: &[u8]) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden");
    std::fs::create_dir_all(dir).expect("create tests/golden");
    let path = std::format!("{dir}/{name}");
    std::fs::write(&path, bytes).expect("write fixture");
    println!("wrote {path} ({} B)", bytes.len());
}

fn main() {
    let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];

    let len = encode_input(&goldens::input_acks_only(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[0], &buf[..len]);

    let len = encode_input(&goldens::input_full(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[1], &buf[..len]);

    for (case, name) in [
        (goldens::snapshot_keyframe(), goldens::FIXTURES[2]),
        (goldens::snapshot_delta(), goldens::FIXTURES[3]),
        (goldens::snapshot_cap(), goldens::FIXTURES[4]),
    ] {
        let len = encode_snapshot(
            &case.header,
            case.removed,
            case.entities(),
            case.baseline(),
            &mut buf,
        )
        .unwrap();
        write_fixture(name, &buf[..len]);
    }

    let len = encode_hello(&goldens::hello(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[5], &buf[..len]);
    let len = encode_welcome(&goldens::welcome(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[6], &buf[..len]);
    let len = encode_refuse(&goldens::refuse_full(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[7], &buf[..len]);
    // Spectators (v79): the watcher's hello and the watch message, the
    // last two in the positional manifest.
    let len = encode_hello(&goldens::hello_spectate(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[119], &buf[..len]);
    let len = protocol::encode_watch(&goldens::watch(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[120], &buf[..len]);
    let (id, address, name, pic, guild) = goldens::event_tag();
    let len = protocol::encode_event_tag(id, &address, &name, pic, &guild, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[121], &buf[..len]);
    // THE GATE's vendors (v86).
    let (vc, names) = goldens::event_vend_offers();
    let (len, took) = protocol::encode_event_vend_offers(&vc, &names, 0, &mut buf).unwrap();
    assert_eq!(took, 3);
    write_fixture(goldens::FIXTURES[122], &buf[..len]);
    let (offer, times) = goldens::event_vend();
    let len = protocol::encode_event_vend(offer, times, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[123], &buf[..len]);
    let (code, offer) = goldens::event_vend_refused();
    let len = protocol::encode_event_vend_refused(code, offer, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[124], &buf[..len]);
    let (offer, times) = goldens::action_vend();
    let len = protocol::encode_action_vend(offer, times, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[125], &buf[..len]);
    // The ziggurat's card doors (v87).
    let len = protocol::encode_event_card_doors(goldens::event_card_doors(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[126], &buf[..len]);
    let (code, door) = goldens::event_swipe_refused();
    let len = protocol::encode_event_swipe_refused(code, door, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[127], &buf[..len]);
    let len = protocol::encode_action_swipe(goldens::action_swipe(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[128], &buf[..len]);
    // Until when you are hostile (v89).
    let len = protocol::encode_event_hostile(goldens::event_hostile(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[129], &buf[..len]);
    // The bush pick (v91).
    let len = protocol::encode_action_pick(goldens::action_pick(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[130], &buf[..len]);
    // THE GATE as Rust's safe zone (v92).
    let (sentry, target) = goldens::event_sentry_lock();
    let len = protocol::encode_event_sentry_lock(sentry, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[131], &buf[..len]);
    let len = protocol::encode_event_gate_spawn(goldens::event_gate_spawn(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[132], &buf[..len]);
    let len = protocol::encode_action_respawn_gate(&mut buf).unwrap();
    write_fixture(goldens::FIXTURES[133], &buf[..len]);
    // Another body's hands, heard (v93).
    let (body, deed, item) = goldens::event_heard();
    let len = protocol::encode_event_heard(body, deed, item, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[134], &buf[..len]);
    // The arrows standing in bodies (v94).
    let (reset, recs) = goldens::event_lodged_sync();
    let len = protocol::encode_event_lodged_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[135], &buf[..len]);
    let (weapon, round) = goldens::event_ammo();
    let len = protocol::encode_event_ammo(weapon, round, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[136], &buf[..len]);
    let (qx, qy, qz, until) = goldens::event_fire();
    let len = protocol::encode_event_fire(qx, qy, qz, until, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[137], &buf[..len]);
    // The arc (v95).
    let (wc, name, floor, ceiling) = goldens::event_work_def();
    let len = protocol::encode_event_work_def(&wc, 1, name, floor, ceiling, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[138], &buf[..len]);
    let (index, work, n, mine, unlocks) = goldens::event_work_state();
    let len = protocol::encode_event_work_state(index, &work, n, mine, unlocks, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[139], &buf[..len]);
    let (index, what, by) = goldens::event_work();
    let len = protocol::encode_event_work(index, what, by, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[140], &buf[..len]);
    let (code, op, target) = goldens::event_arc_refused();
    let len = protocol::encode_event_arc_refused(code, op, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[141], &buf[..len]);
    let (op, target, arg) = goldens::action_arc();
    let len = protocol::encode_action_arc(op, target, arg, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[142], &buf[..len]);
    // Speakers, stones and locks (v96).
    let (kind, index, total, spot, name, topics, offers) = goldens::event_arc_place();
    let len = protocol::encode_event_arc_place(
        kind, index, total, &spot, name, &topics, &offers, 0, 0, &mut buf,
    )
    .unwrap();
    write_fixture(goldens::FIXTURES[143], &buf[..len]);
    let (kind, index, topic, gift, text) = goldens::event_arc_text();
    let len = protocol::encode_event_arc_text(kind, index, topic, gift, text, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[144], &buf[..len]);
    let (mech, dials, resting) = goldens::event_arc_dials();
    let len = protocol::encode_event_arc_dials(mech, &dials, resting, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[145], &buf[..len]);
    let len = protocol::encode_event_glyphs(goldens::event_glyphs(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[146], &buf[..len]);
    let (mech, by) = goldens::event_mech_solved();
    let len = protocol::encode_event_mech_solved(mech, by, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[147], &buf[..len]);
    let len = protocol::encode_event_alphabet(goldens::event_alphabet(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[148], &buf[..len]);
    // Drop an item (v97).
    let (slot, count) = goldens::action_drop();
    let len = protocol::encode_action_drop(slot, count, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[149], &buf[..len]);
    let (cx, cz, level) = goldens::action_respawn_at();
    let len = protocol::encode_action_respawn_at(cx, cz, level, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[150], &buf[..len]);
    // What a body wears (v98).
    let (id, items, skins) = goldens::event_worn();
    let len = protocol::encode_event_worn(id, &items, &skins, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[151], &buf[..len]);
    // A syringe on a downed body (v99).
    let (slot, target) = goldens::action_treat();
    let len = protocol::encode_action_treat(slot, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[152], &buf[..len]);
    // One plant (v135), in v100's planter-beds slot.
    let len = protocol::encode_event_plant(&goldens::event_plant(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[153], &buf[..len]);
    // A grubbed stump (v101).
    let (cx, cz) = goldens::event_stump_grubbed();
    let len = protocol::encode_event_stump_grubbed(cx, cz, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[154], &buf[..len]);
    // Stock taken back out of a hearth (v101).
    let (cx, cz, level, row) = goldens::action_take_stock();
    let len = protocol::encode_action_take_stock(cx, cz, level, row, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[155], &buf[..len]);
    // A stack handed to another player (v102).
    let (slot, count, target) = goldens::action_give();
    let len = protocol::encode_action_give(slot, count, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[156], &buf[..len]);
    // A magazine emptied into the pack (v103).
    let len = protocol::encode_action_unload(&mut buf).unwrap();
    write_fixture(goldens::FIXTURES[157], &buf[..len]);
    // An item's description line (v103).
    let (item, text) = goldens::event_item_desc();
    let len = protocol::encode_event_item_desc(item, text, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[158], &buf[..len]);
    // A queued craft pulled to the head (v103).
    let (index, recipe) = goldens::action_fasttrack();
    let len = protocol::encode_action_fasttrack(index, recipe, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[159], &buf[..len]);
    // One standings board (v104).
    let len = protocol::encode_event_standing(&goldens::event_standing(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[160], &buf[..len]);
    // The way out through the exchange (v105).
    let len = protocol::encode_event_bank(&goldens::event_bank(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[161], &buf[..len]);
    // Ore nodes crumbled past a stage (v106).
    let len =
        protocol::encode_event_node_stage(true, &goldens::event_node_stage(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[162], &buf[..len]);
    // A declared agent's mark (v107).
    let len = protocol::encode_event_agent(goldens::event_agent(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[163], &buf[..len]);
    // A team verb (v108).
    let (op, target) = goldens::action_team();
    let len = protocol::encode_action_team(op, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[164], &buf[..len]);
    // The receiver's team (v108).
    let len = protocol::encode_event_team(&goldens::event_team(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[165], &buf[..len]);
    // Proximity voice (v113): the talker's frame and its relay.
    let len = protocol::encode_voice_up(&goldens::voice_up(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[166], &buf[..len]);
    let len = protocol::encode_voice(&goldens::voice(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[167], &buf[..len]);
    // A far report (v113).
    let (kind, x, y, z) = goldens::event_report();
    let len = protocol::encode_event_report(kind, x, y, z, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[168], &buf[..len]);
    // The death screen on the server (v116).
    let (killer, cause, item, range_cm, alive_s) = goldens::event_dead();
    let len =
        protocol::encode_event_dead(killer, cause, item, range_cm, alive_s, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[169], &buf[..len]);
    let len = protocol::encode_event_death_mark(goldens::event_death_mark(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[170], &buf[..len]);
    // The compound shop (v118).
    let (key, act) = goldens::action_shop();
    let len = protocol::encode_action_shop(key, act, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[171], &buf[..len]);
    let len = protocol::encode_event_shop(&goldens::event_shop(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[172], &buf[..len]);
    let (key, op, row, times, code) = goldens::event_shop_result();
    let len = protocol::encode_event_shop_result(key, op, row, times, code, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[173], &buf[..len]);
    // Achievements (v119).
    let len = protocol::encode_event_achievement(&goldens::event_achievement(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[174], &buf[..len]);
    // THE GATE's casino (v123).
    let (colour, stake) = goldens::action_wheel();
    let len = protocol::encode_action_wheel(colour, stake, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[175], &buf[..len]);
    let (machine, mult) = goldens::action_slots();
    let len = protocol::encode_action_slots(machine, mult, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[176], &buf[..len]);
    let (round, segment) = goldens::event_wheel_spin();
    let len = protocol::encode_event_wheel_spin(round, segment, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[177], &buf[..len]);
    let (colour, stake, code) = goldens::event_wheel_bet();
    let len = protocol::encode_event_wheel_bet(colour, stake, code, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[178], &buf[..len]);
    let (staked, paid) = goldens::event_wheel_paid();
    let len = protocol::encode_event_wheel_paid(staked, paid, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[179], &buf[..len]);
    let (machine, mult, code, reels, pay) = goldens::event_slots();
    let len = protocol::encode_event_slots(machine, mult, code, reels, pay, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[180], &buf[..len]);
    let len = protocol::encode_action_sit(goldens::action_sit(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[181], &buf[..len]);
    // The lattice placement verbs (v134).
    let (row, bld, level, sock) = goldens::action_place_at();
    let len = protocol::encode_action_place_at(row, bld, level, &sock, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[182], &buf[..len]);
    let (row, x_cm, z_cm, yaw, tri, plate) = goldens::action_place_free();
    let len =
        protocol::encode_action_place_free(row, x_cm, z_cm, yaw, tri, plate, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[183], &buf[..len]);
    // Farming v2 (v135).
    let (id, reason) = goldens::event_plant_gone();
    let len = protocol::encode_event_plant_gone(id, reason, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[184], &buf[..len]);
    let (reset, recs) = goldens::event_plant_sync();
    let len = protocol::encode_event_plant_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[185], &buf[..len]);
    let (slot, target) = goldens::action_plant_bed();
    let len = protocol::encode_action_plant(slot, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[186], &buf[..len]);
    let (slot, target) = goldens::action_plant_ground();
    let len = protocol::encode_action_plant(slot, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[187], &buf[..len]);
    let (plant, act) = goldens::action_tend();
    let len = protocol::encode_action_tend(plant, act, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[188], &buf[..len]);
    // The water pass (v137).
    let (poured, salt, doused, watered) = goldens::event_vessel();
    let len = protocol::encode_event_vessel(poured, salt, doused, watered, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[189], &buf[..len]);
    // Captions (v138).
    let len = protocol::encode_event_caption(&goldens::event_caption(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[190], &buf[..len]);
    // Weapon attachments (v144).
    let len = protocol::encode_action_attach(goldens::action_attach(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[191], &buf[..len]);
    let len = protocol::encode_action_detach(goldens::action_detach(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[192], &buf[..len]);
    // The turret's own list (v146).
    let len = protocol::encode_event_turret(&goldens::event_turret(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[193], &buf[..len]);
    // Electricity (v150).
    let (from, out, to, inp) = goldens::action_wire();
    let len = protocol::encode_action_wire(from, out, to, inp, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[194], &buf[..len]);
    let len = protocol::encode_action_unwire(goldens::action_unwire(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[195], &buf[..len]);
    let (from, to, out, inp) = goldens::event_wire();
    let len = protocol::encode_event_wire(from, to, out, inp, true, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[196], &buf[..len]);
    // An agent's commander (v154).
    let len = protocol::encode_hello(&goldens::hello_commander(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[197], &buf[..len]);
    let (id, of) = goldens::event_crew();
    let len = protocol::encode_event_crew(id, of, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[198], &buf[..len]);
    // A heal by another player (v157).
    let (by, to, item) = goldens::event_healed();
    let len = protocol::encode_event_healed(by, to, item, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[199], &buf[..len]);
    // A worn item mended at a bench (v157).
    let len = protocol::encode_action_repair_item(goldens::action_repair_item(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[200], &buf[..len]);
    // A sleeping bag given to a teammate (v157).
    let (cx, cz, level, target) = goldens::action_bag_give();
    let len = protocol::encode_action_bag_give(cx, cz, level, target, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[201], &buf[..len]);
    // A player's map marks, and the same relayed to a teammate (v157).
    let len = protocol::encode_action_pins(&goldens::action_pins(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[202], &buf[..len]);
    let (from, pins) = goldens::event_team_pins();
    let len = protocol::encode_event_team_pins(from, &pins, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[203], &buf[..len]);
    // A sleeping bag given, told to its receiver (v157).
    let len = protocol::encode_event_bag_given(goldens::event_bag_given(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[204], &buf[..len]);
    // An announced thing, and its slot told empty (v159).
    let (index, beacon) = goldens::event_beacon();
    let len = protocol::encode_event_beacon(index, Some(&beacon), 0, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[205], &buf[..len]);
    let (index, cold) = goldens::EVENT_BEACON_GONE;
    let len = protocol::encode_event_beacon(index, None, cold, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[206], &buf[..len]);
    // Whose ground you stand on (v159).
    let (yours, blocked) = goldens::event_claim();
    let len = protocol::encode_event_claim(yours, blocked, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[207], &buf[..len]);
    // The handshake's identity pair (v27), written last because they were
    // added last and the manifest is index-ordered.
    let len = protocol::encode_challenge(&goldens::challenge(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[74], &buf[..len]);
    let len = protocol::encode_auth(&goldens::auth(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[75], &buf[..len]);

    let (item, added, dropped) = goldens::event_gather();
    let len = encode_event_gather(item, added, dropped, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[8], &buf[..len]);

    let (slots, count) = goldens::event_inv();
    let len = encode_event_inv(&slots[..count], &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[9], &buf[..len]);

    let (cx, cz) = goldens::event_slot_change();
    let len = encode_event_slot_change(true, cx, cz, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[10], &buf[..len]);
    // A tree standing back up as a sapling (tree growth v0).
    let len =
        protocol::encode_event_slot_respawned(cx, cz, Some(goldens::EVENT_SLOT_GROWN_AT), &mut buf)
            .unwrap();
    write_fixture(goldens::FIXTURES[11], &buf[..len]);

    let (reset, cells, grubbed) = goldens::event_slot_sync();
    let len = encode_event_slot_sync(reset, &cells, grubbed, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[12], &buf[..len]);

    let (len, took) = encode_event_catalog(&goldens::event_catalog(), 0, &mut buf).unwrap();
    assert_eq!(took, protocol::CATALOG_BATCH);
    write_fixture(goldens::FIXTURES[13], &buf[..len]);

    let (cx, cz, mark8, weak_hit) = goldens::event_weak_mark();
    let len = encode_event_weak_mark(cx, cz, mark8, weak_hit, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[14], &buf[..len]);

    let (jobs, eta) = goldens::event_craft_q();
    let len = encode_event_craft_q(&jobs, eta, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[15], &buf[..len]);

    let (item, added, dropped) = goldens::event_craft_done();
    let len = encode_event_craft_done(item, added, dropped, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[16], &buf[..len]);

    let len = encode_event_craft_refused(goldens::event_craft_refused(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[17], &buf[..len]);

    let (len, took) = encode_event_recipes(&goldens::event_recipes(), 0, &mut buf).unwrap();
    assert_eq!(took, protocol::RECIPE_BATCH);
    write_fixture(goldens::FIXTURES[18], &buf[..len]);

    let (recipe, count, skin) = goldens::action_craft();
    let len = encode_action_craft(recipe, count, skin, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[19], &buf[..len]);

    let (index, recipe) = goldens::action_cancel();
    let len = encode_action_cancel(index, recipe, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[20], &buf[..len]);

    let (row, cx, cz, level, loc, freehand, plate) = goldens::action_place();
    let len = encode_action_place(row, cx, cz, level, loc, freehand, plate, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[21], &buf[..len]);

    let (rec, frame) = goldens::event_piece_placed();
    let len = encode_event_piece_placed(&rec, &frame, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[22], &buf[..len]);

    let (reset, recs) = goldens::event_piece_sync();
    let len = encode_event_piece_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[23], &buf[..len]);

    let len = encode_event_build_refused(goldens::event_build_refused(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[24], &buf[..len]);

    let (len, took) = encode_event_piece_defs(&goldens::event_piece_defs(), 0, &mut buf).unwrap();
    assert_eq!(took, protocol::PIECE_DEFS_BATCH);
    write_fixture(goldens::FIXTURES[25], &buf[..len]);

    let (row, cx, cz, level, loc, pose) = goldens::action_deploy();
    let len = encode_action_deploy(row, cx, cz, level, loc, pose, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[26], &buf[..len]);

    let (cx, cz, level) = goldens::action_feed();
    let len = encode_action_feed(cx, cz, level, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[27], &buf[..len]);

    let len = encode_event_deploy_placed(&goldens::event_deploy_placed(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[28], &buf[..len]);

    let (reset, recs) = goldens::event_deploy_sync();
    let len = encode_event_deploy_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[29], &buf[..len]);

    let len = encode_event_deploy_refused(goldens::event_deploy_refused(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[30], &buf[..len]);

    let dc = goldens::event_deploy_defs();
    let heat = goldens::event_deploy_defs_heat_cm();
    let (len, took) = encode_event_deploy_defs(&dc, heat, 0, &mut buf).unwrap();
    assert_eq!(took, dc.def_count as usize);
    write_fixture(goldens::FIXTURES[31], &buf[..len]);

    let (cx, cz, level, loc) = goldens::event_removed();
    let len = encode_event_removed(true, cx, cz, level, loc, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[32], &buf[..len]);
    let len = encode_event_removed(false, cx, cz, level, loc, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[33], &buf[..len]);

    let (cx, cz, level, rows) = goldens::event_stock();
    let len = encode_event_stock(cx, cz, level, &rows, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[34], &buf[..len]);

    let (cx, cz, level, loc) = goldens::action_use();
    let len = encode_action_use(cx, cz, level, loc, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[35], &buf[..len]);

    let (cx, cz, level, loc, op, code) = goldens::action_access();
    let len = encode_action_access(cx, cz, level, loc, op, code, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[36], &buf[..len]);

    let (cx, cz, level, loc, open, locked, has_lock, keyed) = goldens::event_door();
    let len =
        encode_event_door(cx, cz, level, loc, open, locked, has_lock, keyed, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[37], &buf[..len]);

    // Lock v1's two new lanes, written at the tail of the list for the
    // reason `goldens::FIXTURES` states there.
    let (cx, cz, level, loc, by) = goldens::event_knock();
    let len = encode_event_knock(cx, cz, level, loc, by, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[78], &buf[..len]);

    let (cx, cz, level, loc, grant) = goldens::event_auth();
    let len = encode_event_auth(cx, cz, level, loc, grant, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[79], &buf[..len]);

    let (cx, cz, level, loc, op, code) = goldens::action_access_crew();
    let len = encode_action_access(cx, cz, level, loc, op, code, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[80], &buf[..len]);

    let (cx, cz, level, loc) = goldens::action_rotate();
    let len = protocol::encode_action_rotate(cx, cz, level, loc, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[110], &buf[..len]);

    let (deploy, cx, cz, level, loc) = goldens::action_demolish();
    let len = encode_action_demolish(deploy, cx, cz, level, loc, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[81], &buf[..len]);

    let (cx, cz, level, loc, material) = goldens::action_upgrade();
    let len = encode_action_upgrade(cx, cz, level, loc, material, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[38], &buf[..len]);

    let (text, channel) = goldens::chat();
    let len = encode_chat(text.as_bytes(), channel, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[39], &buf[..len]);

    let (from, channel, text) = goldens::event_chat();
    let len = encode_event_chat(from, channel, &text, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[40], &buf[..len]);

    let (victim, part, damage) = goldens::event_hit();
    let len = encode_event_hit(victim, part, damage, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[41], &buf[..len]);

    let (hp, max) = goldens::event_health();
    let len = encode_event_health(hp, max, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[42], &buf[..len]);

    let (victim, killer, cause, item, range_cm, alive_s) = goldens::event_death();
    let len = encode_event_death(victim, killer, cause, item, range_cm, alive_s, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[43], &buf[..len]);

    let len = encode_action_loot(&mut buf).unwrap();
    write_fixture(goldens::FIXTURES[44], &buf[..len]);

    let bag = goldens::event_bag_dropped();
    let len = encode_event_bag_dropped(&bag, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[45], &buf[..len]);

    let (reset, recs) = goldens::event_bag_sync();
    let len = encode_event_bag_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[46], &buf[..len]);
    // 107: the loose-stack batch (ground items v0). The index is the last
    // in `FIXTURES` because that array is appended to and never inserted
    // into — see its own note.
    let (reset, recs) = goldens::event_gitem_sync();
    let len = encode_event_gitem_sync(reset, &recs, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[107], &buf[..len]);
    let len = protocol::encode_action_assist(0x12345678, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[108], &buf[..len]);
    let len = protocol::encode_event_assist(0x10203040, 0x12345678, 83, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[109], &buf[..len]);
    let len = protocol::encode_event_env(&goldens::event_env(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[111], &buf[..len]);
    let len = protocol::encode_event_exposure(&goldens::exposure(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[112], &buf[..len]);
    let len =
        protocol::encode_event_slot_grow_sync(&goldens::event_slot_grow_sync(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[113], &buf[..len]);

    let (id, why) = goldens::event_bag_removed();
    let len = encode_event_bag_removed(id, why, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[47], &buf[..len]);

    for (i, case) in [
        goldens::event_struct_hit_piece(),
        goldens::event_struct_hit_deploy(),
    ]
    .into_iter()
    .enumerate()
    {
        let (deploy, cx, cz, level, loc, row, damage, left) = case;
        let len = encode_event_struct_hit(deploy, cx, cz, level, loc, row, damage, left, &mut buf)
            .unwrap();
        write_fixture(goldens::FIXTURES[48 + i], &buf[..len]);
    }

    let (food, water, max_food, max_water) = goldens::event_vitals();
    let len = encode_event_vitals(food, water, max_food, max_water, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[50], &buf[..len]);

    let (item, slot) = goldens::event_consumed();
    let len = encode_event_consumed(item, slot, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[51], &buf[..len]);

    let len = encode_event_consume_refused(goldens::event_consume_refused(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[52], &buf[..len]);

    let len = encode_action_consume(goldens::action_consume(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[53], &buf[..len]);

    let (water, hp_cost) = goldens::event_drank();
    let len = encode_event_drank(water, hp_cost, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[54], &buf[..len]);

    let len = encode_action_drink(&mut buf).unwrap();
    write_fixture(goldens::FIXTURES[55], &buf[..len]);

    let len = encode_event_respawn(goldens::event_respawn(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[56], &buf[..len]);

    let len = encode_action_respawn(goldens::action_respawn(), &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[57], &buf[..len]);

    let (bag, fk, fs, tk, ts, count) = goldens::action_move();
    let len = encode_action_move(bag, fk, fs, tk, ts, count, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[58], &buf[..len]);

    let (fk, fs, tk, ts, count, item) = goldens::event_moved();
    let len = encode_event_moved(fk, fs, tk, ts, count, item, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[59], &buf[..len]);

    let (reason, fk, fs, tk, ts) = goldens::event_move_refused();
    let len = encode_event_move_refused(reason, fk, fs, tk, ts, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[60], &buf[..len]);

    let (cont, fk, fs, tk, ts, count) = goldens::action_move_box();
    let len = encode_action_move(cont, fk, fs, tk, ts, count, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[61], &buf[..len]);

    let (kind, cont) = goldens::action_container();
    let len = encode_action_container(kind, cont, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[62], &buf[..len]);

    let (kind, cont) = goldens::action_container_close();
    let len = encode_action_container(kind, cont, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[63], &buf[..len]);

    let (kind, cont, reset, slots) = goldens::event_cont_sync();
    let len = encode_event_cont_sync(kind, cont, reset, &slots, &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[64], &buf[..len]);

    let (kind, cont, reset) = goldens::event_cont_close();
    let len = encode_event_cont_sync(kind, cont, reset, &[], &mut buf).unwrap();
    write_fixture(goldens::FIXTURES[65], &buf[..len]);

    for (n, (deploy, cx, cz, level, loc)) in [
        goldens::action_repair_piece(),
        goldens::action_repair_deploy(),
    ]
    .into_iter()
    .enumerate()
    {
        let len = encode_action_repair(deploy, cx, cz, level, loc, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[66 + n], &buf[..len]);
    }

    for (n, (deploy, cx, cz, level, loc, row, healed, hp)) in [
        goldens::event_piece_repaired_piece(),
        goldens::event_piece_repaired_deploy(),
    ]
    .into_iter()
    .enumerate()
    {
        let len =
            encode_event_piece_repaired(deploy, cx, cz, level, loc, row, healed, hp, &mut buf)
                .unwrap();
        write_fixture(goldens::FIXTURES[68 + n], &buf[..len]);
    }

    for (n, (deploy, cx, cz, level, loc)) in [
        goldens::action_throw_piece(),
        goldens::action_throw_deploy(),
    ]
    .into_iter()
    .enumerate()
    {
        let len = encode_action_throw(deploy, cx, cz, level, loc, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[70 + n], &buf[..len]);
    }

    for (n, (deploy, cx, cz, level, loc, row, fuse)) in [
        goldens::event_charge_placed_piece(),
        goldens::event_charge_placed_deploy(),
    ]
    .into_iter()
    .enumerate()
    {
        let len =
            encode_event_charge_placed(deploy, cx, cz, level, loc, row, fuse, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[72 + n], &buf[..len]);
    }

    for (n, (cx, cz, level, loc, lit, by)) in [goldens::event_oven_lit(), goldens::event_oven_out()]
        .into_iter()
        .enumerate()
    {
        let len = encode_event_oven(cx, cz, level, loc, lit, by, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[76 + n], &buf[..len]);
    }

    {
        let (shooter, yaw, pitch, speed, drop) = goldens::event_shot();
        let len = encode_event_shot(shooter, yaw, pitch, -37, speed, drop, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[82], &buf[..len]);
    }

    // World containers v0 (v37): the fourth container kind, on all three
    // of the lanes it travels.
    {
        let (kind, cont) = goldens::action_container_world();
        let len = encode_action_container(kind, cont, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[83], &buf[..len]);

        let (cont, fk, fs, tk, ts, count) = goldens::action_move_world();
        let len = encode_action_move(cont, fk, fs, tk, ts, count, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[84], &buf[..len]);

        let (kind, cont, reset, slots) = goldens::event_cont_sync_world();
        let len = encode_event_cont_sync(kind, cont, reset, &slots, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[85], &buf[..len]);
    }

    // The bench ladder + tech tree (v38): the unlock action, the
    // research-rows drip, and the three research-lane events pinned for
    // the first time.
    {
        let len = protocol::encode_action_unlock(goldens::action_unlock(), &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[86], &buf[..len]);

        let rc = goldens::event_research_rows();
        let (len, took) = protocol::encode_event_research_rows(&rc, 0, &mut buf).unwrap();
        assert_eq!(took, protocol::RESEARCH_BATCH);
        write_fixture(goldens::FIXTURES[87], &buf[..len]);

        let (recipe, cost) = goldens::event_research();
        let len = protocol::encode_event_research(recipe, cost, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[88], &buf[..len]);

        let len =
            protocol::encode_event_research_refused(goldens::event_research_refused(), &mut buf)
                .unwrap();
        write_fixture(goldens::FIXTURES[89], &buf[..len]);

        let (word, bits) = goldens::event_known();
        let len = protocol::encode_event_known(word, bits, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[90], &buf[..len]);

        // The table verb's action, carried through the 2026-08-15
        // integration. The tree verb replaced this lane's other four
        // fixtures and not this one, and `encode_action_research` is still
        // called by the client — an encoder whose bytes nothing pins is
        // what `every_encoder_has_a_golden` exists to refuse.
        let len = encode_action_research(goldens::action_research(), &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[91], &buf[..len]);
    }

    // The gather refusal (v42, item durability's wire window).
    {
        let (item, reason) = goldens::event_gather_refused();
        let len = protocol::encode_event_gather_refused(item, reason, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[92], &buf[..len]);
    }

    // Bag choice v0 (v43). **93 and not 92**: the manifest is positional
    // and the gather refusal above was appended first on the trunk, so
    // the index moved under this writer in the merge. Both wrote 92 for a
    // moment, which is one fixture silently never generated — the exact
    // renumbering the manifest's own comments keep warning about.
    {
        let (bags, n) = goldens::event_bags();
        let len = protocol::encode_event_bags(&bags[..n], &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[93], &buf[..len]);
    }

    // Surface marks v0 (v44): where an arrow stopped.
    {
        let (qx, qy, qz, surf, kind) = goldens::event_impact();
        let len = protocol::encode_event_impact(qx, qy, qz, surf, kind, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[94], &buf[..len]);
    }

    // Remote swing fact v0 (v47): a body swung, hit or miss.
    {
        let s = goldens::event_swing();
        let len = protocol::encode_event_swing(s, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[95], &buf[..len]);
    }

    // The pack call (v76): an animal howled for its pack.
    {
        let len = protocol::encode_event_howl(goldens::event_howl(), &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[114], &buf[..len]);
    }

    // Skins v0 (v77): the catalog drip, the owner's set, the two verbs.
    {
        let (len, took) =
            protocol::encode_event_skins(&goldens::event_skins(), 0, &mut buf).unwrap();
        assert_eq!(took, 3);
        write_fixture(goldens::FIXTURES[115], &buf[..len]);
        let len =
            protocol::encode_event_skins_owned(&goldens::event_skins_owned(), &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[116], &buf[..len]);
        let (slot, skin) = goldens::action_reskin();
        let len = protocol::encode_action_reskin(slot, skin, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[117], &buf[..len]);
        let len = protocol::encode_action_skins_refresh(&mut buf).unwrap();
        write_fixture(goldens::FIXTURES[118], &buf[..len]);
    }

    // Armor v1 (v51): the fifth container kind — the one worn rather
    // than stood in — on all three lanes it travels, plus the refusal
    // that is the only place a kind rides inside an address.
    {
        let (kind, cont) = goldens::action_container_wear();
        let len = encode_action_container(kind, cont, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[96], &buf[..len]);

        let (cont, fk, fs, tk, ts, count) = goldens::action_move_wear();
        let len = encode_action_move(cont, fk, fs, tk, ts, count, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[97], &buf[..len]);

        let (kind, cont, reset, slots) = goldens::event_cont_sync_wear();
        let len = encode_event_cont_sync(kind, cont, reset, &slots, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[98], &buf[..len]);

        let (reason, fk, fs, tk, ts) = goldens::event_move_refused_wear();
        let len = encode_event_move_refused(reason, fk, fs, tk, ts, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[99], &buf[..len]);
    }

    // Arrow recovery v1 (v53): the pickup verb, aimed at a stack id (v109).
    {
        let len = protocol::encode_action_pickup(goldens::action_pickup(), &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[100], &buf[..len]);
    }

    // The victim's half of a landed blow (v57): a bearing sector and the
    // damage, unicast to the person it happened to.
    {
        let (sector, damage, head) = goldens::event_hurt();
        let len = encode_event_hurt(sector, damage, head, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[101], &buf[..len]);
    }

    // Reload v1 (v59). The verb is payload-free like `action_pickup` above
    // — a kind and a subtype — and the two events carry the magazine pair
    // that lets a client with no content tables draw `5/8`.
    {
        let len = protocol::encode_action_reload(&mut buf).unwrap();
        write_fixture(goldens::FIXTURES[102], &buf[..len]);

        let (loaded, ceiling, took) = goldens::event_reload();
        let len = protocol::encode_event_reload(loaded, ceiling, took, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[103], &buf[..len]);

        let (item, reason, loaded, ceiling) = goldens::event_reload_refused();
        let len =
            protocol::encode_event_reload_refused(item, reason, loaded, ceiling, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[104], &buf[..len]);

        // Wounded v0 (v63).
        let (ticks, chance_pm) = goldens::event_wounded();
        let len = encode_event_wounded(ticks, chance_pm, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[105], &buf[..len]);

        let (chance_pm, hp) = goldens::event_recovered();
        let len = encode_event_recovered(chance_pm, hp, &mut buf).unwrap();
        write_fixture(goldens::FIXTURES[106], &buf[..len]);
    }
}
