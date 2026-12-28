//! The canonical packets behind `test_protocol_golden` (DESIGN.md §12):
//! one construction, two consumers — `examples/gen_goldens.rs` writes the
//! fixture bytes, `tests/protocol_golden.rs` asserts today's encoder still
//! produces them byte-for-byte. Content is deterministic (sim-core Pcg32,
//! fixed seeds), so "regenerate" is reproducible on any box.
//!
//! Regenerating fixtures is legitimate for exactly two reasons, the diff
//! looks the same either way, and that is why each takes its own commit.
//! **The encoder moved** — a layout or a meaning change — takes a
//! `PROTO_VER` bump in the same commit (CLAUDE.md wall 6); a diff here
//! without one is the wire drifting by accident, the exact thing the gate
//! exists to catch. **The fixture's INPUT moved** — a fuzz draw widened, a
//! deliberate value pinned — takes no bump, because a constructor in this
//! module is the test's coverage and not a fact about the wire
//! (`PROTO_VER`'s own doc carries that rule, decided 2026-08-18 under
//! NOW.md §5c). Never both at once: the bytes would then move for two
//! reasons and no reader afterwards can tell which byte answers to which.

use crate::event::{SkinCatalog, SkinRow};
use crate::{
    ChatText, EntityState, Hello, InputDatagram, InvSlot, ItemCatalog, ItemRow, Nudge, PlantTarget,
    Refuse, SnapshotHeader, Welcome, WireBag, WireGItem, WireLodged, WirePlant, WireToss,
    BAG_SYNC_BATCH, DEPLOY_SYNC_BATCH, GITEM_SYNC_BATCH, LODGED_SYNC_BATCH, PIECE_SYNC_BATCH,
    PLANT_SYNC_BATCH, SLOT_SYNC_BATCH,
};
use sim_core::build::{BuildContent, PieceDef, PieceRec};
use sim_core::collide::Part;
use sim_core::combat::{ARMOR_MAX_PCT, WEAR_FACE, WEAR_HEAD, WEAR_NONE};
use sim_core::craft::{
    CraftContent, CraftJob, RecipeDef, CLASS_CLOTHING, CLASS_FOOD, CLASS_MEDICAL, CLASS_RESOURCES,
    CLASS_WEAPONS, STATION_FURNACE, STATION_NONE, STATION_WORKBENCH1, STATION_WORKBENCH2,
    STATION_WORKBENCH3,
};
use sim_core::deploy::{BagAnchor, DeployContent, DeployRec, BAG_CAP};
use sim_core::frame::Frame;
use sim_core::gather::ItemStack;
use sim_core::input::InputFrame;
use sim_core::limits::{
    INV_SLOTS, MAX_INPUT_FRAMES, MAX_ITEM_DEFS, MAX_PIECE_COSTS, MAX_RECIPE_INPUTS,
    MAX_SNAPSHOT_ENTITIES,
};
use sim_core::research::{ResearchContent, ResearchRow, NO_RECIPE};
use sim_core::rng::Pcg32;

/// Fixture file names. Not versioned: a wire change regenerates only the
/// fixtures whose bytes moved, so a diff shows what changed and nothing else.
pub const FIXTURES: [&str; 208] = [
    "input_acks_only.bin",
    "input_full.bin",
    "snapshot_keyframe.bin",
    "snapshot_delta.bin",
    "snapshot_cap.bin",
    "hello.bin",
    "welcome.bin",
    "refuse_full.bin",
    "event_gather.bin",
    "event_inv.bin",
    "event_slot_harvested.bin",
    "event_slot_respawned.bin",
    "event_slot_sync.bin",
    "event_catalog.bin",
    "event_weak_mark.bin",
    "event_craft_q.bin",
    "event_craft_done.bin",
    "event_craft_refused.bin",
    "event_recipes.bin",
    "action_craft.bin",
    "action_cancel.bin",
    "action_place.bin",
    "event_piece_placed.bin",
    "event_piece_sync.bin",
    "event_build_refused.bin",
    "event_piece_defs.bin",
    "action_deploy.bin",
    "action_feed.bin",
    "event_deploy_placed.bin",
    "event_deploy_sync.bin",
    "event_deploy_refused.bin",
    "event_deploy_defs.bin",
    "event_piece_removed.bin",
    "event_deploy_removed.bin",
    "event_stock.bin",
    "action_use.bin",
    "action_access.bin",
    "event_door.bin",
    "action_upgrade.bin",
    "chat.bin",
    "event_chat.bin",
    "event_hit.bin",
    "event_health.bin",
    "event_death.bin",
    "action_loot.bin",
    "event_bag_dropped.bin",
    "event_bag_sync.bin",
    "event_bag_removed.bin",
    "event_struct_hit_piece.bin",
    "event_struct_hit_deploy.bin",
    "event_vitals.bin",
    "event_consumed.bin",
    "event_consume_refused.bin",
    "action_consume.bin",
    "event_drank.bin",
    "action_drink.bin",
    "event_respawn.bin",
    "action_respawn.bin",
    "action_move.bin",
    "event_moved.bin",
    "event_move_refused.bin",
    "action_move_box.bin",
    "action_container.bin",
    "action_container_close.bin",
    "event_cont_sync.bin",
    "event_cont_close.bin",
    "action_repair_piece.bin",
    "action_repair_deploy.bin",
    "event_piece_repaired_piece.bin",
    "event_piece_repaired_deploy.bin",
    "action_throw_piece.bin",
    "action_throw_deploy.bin",
    "event_charge_placed_piece.bin",
    "event_charge_placed_deploy.bin",
    "challenge.bin",
    "auth.bin",
    "event_oven_lit.bin",
    "event_oven_out.bin",
    // Appended rather than slotted beside `v30_event_door`: the
    // fixture list is positional (`gen_goldens` indexes it), so a new
    // name in the middle silently renumbers every writer after it.
    "event_knock.bin",
    "event_auth.bin",
    "action_access_crew.bin",
    "action_demolish.bin",
    "event_shot.bin",
    // World containers v0 (v37): the fourth container kind. Three
    // fixtures and not one, because `action_move_box`'s own doc records
    // what happens otherwise — the third kind crossed the wire for a
    // whole version with only the *open* pinned, so the bytes that mean
    // "take it out of the box" were checked by nothing. Kind 3 gets its
    // open, its move and its sync in the commit that legalises it.
    "action_container_world.bin",
    "action_move_world.bin",
    "event_cont_sync_world.bin",
    // The bench ladder + tech tree (v38): the unlock action and the
    // research-rows drip, plus the three research-lane events that had
    // ridden unpinned since v32 — the role gate checked their payloads
    // and nothing checked their bytes, which is the exact seat the v37
    // world-container note called out as empty.
    "action_unlock.bin",
    "event_research_rows.bin",
    "event_research.bin",
    "event_research_refused.bin",
    "event_known.bin",
    // The table verb's own action, pinned by the local branch and kept
    // through the 2026-08-15 integration: `encode_action_research` is
    // still live (the client sends it to read a blueprint since research
    // table v1), so `every_encoder_has_a_golden` requires these bytes.
    "action_research.bin",
    // The gather refusal (v42) — appended, because the manifest is
    // positional and a name in the middle silently renumbers every
    // writer after it.
    "event_gather_refused.bin",
    // Bag choice v0 (v43): the own-fact bag list the death screen shapes
    // itself around. Appended for the same positional reason.
    "event_bags.bin",
    // Surface marks v0 (v45): where an arrow stopped, and on what.
    // Appended, like the two above — `gen_goldens` writes this list by
    // INDEX, so inserting anywhere but the end silently re-points every
    // fixture after the insertion at another message's bytes.
    "event_impact.bin",
    "event_swing.bin",
    // Armor v1 (v51): the fifth container kind, and the first that is
    // carried on the player rather than standing in the world. Four
    // fixtures on the v37 precedent above — its open, its move and its
    // sync in the commit that legalises it — plus the refusal, because
    // `REFUSE_M_WEAR` is a reason no fixture has ever carried and the
    // refusal message is the only one that pins a container kind inside
    // an *address* rather than as a field of its own.
    "action_container_wear.bin",
    "action_move_wear.bin",
    "event_cont_sync_wear.bin",
    "event_move_refused_wear.bin",
    // Appended, never inserted: `protocol_golden.rs` and `gen_goldens.rs`
    // address this array by literal index, so a name landing in the middle
    // would silently re-point ~14 existing fixtures at each other's bytes.
    "action_pickup.bin",
    "event_hurt.bin",
    // Reload v1 (v59): the verb, the magazine's new state, and the refusal
    // that carries the count — the dry click's authoritative "you are at
    // zero".
    //
    // **At the END, and it took a wrong build to put them here.** These
    // three were first written in after `event_research_refused`, which
    // reads like the tail of the research block and is index 96 — so
    // `action_pickup` and `event_hurt` slid from 100/101 to 103/104 while
    // `gen_goldens.rs` kept writing 100/101, and the generator filled
    // three fixtures with the wrong messages. Same shape as the v43 merge
    // this file already records two blocks up, arrived at alone rather
    // than in a merge: **this list is positional, so a new name appends
    // and never inserts.**
    "action_reload.bin",
    "event_reload.bin",
    "event_reload_refused.bin",
    // Wounded v0 (v63). Appended, per the rule three lines up.
    "event_wounded.bin",
    "event_recovered.bin",
    // **Appended, never inserted.** `examples/gen_goldens.rs` writes by
    // INDEX into this array, so a name added in the middle silently
    // re-points every fixture after it — 60 files written under their
    // neighbours' names, with the golden test green because it compares
    // each name against what the same index produced.
    "event_gitem_sync.bin",
    "action_assist.bin",
    "event_assist.bin",
    "action_rotate.bin",
    // Weather v0 (v75). Appended.
    "event_env.bin",
    "event_exposure.bin",
    "event_slot_grow_sync.bin",
    // The pack call (v76). Appended.
    "event_howl.bin",
    // Skins v0 (v77): the skin catalog, the owner's set, and the two new
    // verbs. Appended, positional like every row above.
    "event_skins.bin",
    "event_skins_owned.bin",
    "action_reskin.bin",
    "action_skins_refresh.bin",
    // Spectators (v79): the watcher's hello, with its target, and the
    // one message only a watcher receives. Appended, positional as ever.
    "hello_spectate.bin",
    "watch.bin",
    // Who a player id is (v85). Appended, positional as ever.
    "event_tag.bin",
    // THE GATE's vendors (v86): the offer drip, the two answers, the verb.
    "event_vend_offers.bin",
    "event_vend.bin",
    "event_vend_refused.bin",
    "action_vend.bin",
    // The Black Ziggurat's card doors (v87): the mirror, the refusal, the verb.
    "event_card_doors.bin",
    "event_swipe_refused.bin",
    "action_swipe.bin",
    // Until when you are hostile (v89).
    "event_hostile.bin",
    // The bush pick (v91).
    "action_pick.bin",
    // THE GATE as Rust's safe zone (v92): a sentry's lock, the respawn
    // point's state, and the verb that wakes there.
    "event_sentry_lock.bin",
    "event_gate_spawn.bin",
    "action_respawn_gate.bin",
    // Another body's hands, heard (v93).
    "event_heard.bin",
    // The arrows standing in bodies (v94), and which arrow a bow looses.
    "event_lodged_sync.bin",
    "event_ammo.bin",
    "event_fire.bin",
    // The arc (v95): a work's row, its state, a work changing, a refused
    // verb, and the verb.
    "event_work_def.bin",
    "event_work_state.bin",
    "event_work.bin",
    "event_arc_refused.bin",
    "action_arc.bin",
    // Speakers, stones and locks (v96).
    "event_arc_place.bin",
    "event_arc_text.bin",
    "event_arc_dials.bin",
    "event_glyphs.bin",
    "event_mech_solved.bin",
    "event_alphabet.bin",
    // Drop an item (v97).
    "action_drop.bin",
    // Wake on a named bag (v97).
    "action_respawn_at.bin",
    // What a body wears (v98).
    "event_worn.bin",
    // A syringe on a downed body (v99).
    "action_treat.bin",
    // One plant (v135; this slot held v100's planter beds, the same
    // subtype code, so the positional list keeps its shape).
    "event_plant.bin",
    // A grubbed stump (v101).
    "event_stump_grubbed.bin",
    // Stock taken back out of a hearth (v101).
    "action_take_stock.bin",
    // A stack handed to another player (v102).
    "action_give.bin",
    // A magazine emptied into the pack (v103).
    "action_unload.bin",
    // An item's description line (v103).
    "event_item_desc.bin",
    // A queued craft pulled to the head (v103).
    "action_fasttrack.bin",
    // One standings board (v104).
    "event_standing.bin",
    // The way out through the exchange (v105).
    "event_bank.bin",
    // Ore nodes crumbled past a stage (v106).
    "event_node_stage.bin",
    // A declared agent's mark (v107).
    "event_agent.bin",
    // A team verb: leadership handed on (v108).
    "action_team.bin",
    // The receiver's team, three members and an invite (v108).
    "event_team.bin",
    // Proximity voice (v113): the talker's frame, and its relay.
    "voice_up.bin",
    "voice.bin",
    // A far report (v113): a blast, below sea level and far from the origin.
    "event_report.bin",
    // The death screen on the server (v116): said again to an owner who
    // comes back to a corpse, and where they fell.
    "event_dead.bin",
    "event_death_mark.bin",
    // The compound shop (v118): an offer set, a machine's view, a refusal.
    "action_shop.bin",
    "event_shop.bin",
    "event_shop_result.bin",
    // An achievement earned (v119): every optional field present.
    "event_achievement.bin",
    // THE GATE's casino (v123): a bet, a lever, the spin, a bet's answer,
    // the pay and a spin's answer.
    "action_wheel.bin",
    "action_slots.bin",
    "event_wheel_spin.bin",
    "event_wheel_bet.bin",
    "event_wheel_paid.bin",
    "event_slots.bin",
    // The casino's seats (v130): a seat past 8 bits' half.
    "action_sit.bin",
    // The lattice placement verbs (v134): a site on a standing building,
    // and a foundation placed free.
    "action_place_at.bin",
    "action_place_free.bin",
    // Farming v2 (v135): a plant leaving, the join walk, the plant verb
    // both ways, and the tend verb.
    "event_plant_gone.bin",
    "event_plant_sync.bin",
    "action_plant_bed.bin",
    "action_plant_ground.bin",
    "action_tend.bin",
    // The water pass (v137): a vessel poured out — salt, two fires put out,
    // one planter's tank emptied.
    "event_vessel.bin",
    // Captions (v138): a translated transcript's second piece.
    "event_caption.bin",
    // Weapon attachments (v144): the two verbs at their widths' last values.
    "action_attach.bin",
    "action_detach.bin",
    // The turret's own list (v146): editable, three listed.
    "event_turret.bin",
    // Electricity (v150): a wire run at its ports' last values, a part's
    // wires taken up, and a wire laid as the event tells it.
    "action_wire.bin",
    "action_unwire.bin",
    "event_wire.bin",
    // An agent's commander (v154): an agent's hello naming it, and its
    // crew mark.
    "hello_commander.bin",
    "event_crew.bin",
    // A heal by another player (v157): the healer, the healed and the item.
    "event_healed.bin",
    // A worn item mended at a bench (v157), on the pack's last slot.
    "action_repair_item.bin",
    // A sleeping bag given to a teammate (v157): the far corner of the grid
    // on the top storey, to a receiver with every id bit high.
    "action_bag_give.bin",
    // A player's map marks to the shard, and on to a teammate (v157): a
    // full set with every field at its width's edge.
    "action_pins.bin",
    "event_team_pins.bin",
    // A sleeping bag given (v157): the giver, told to the receiver.
    "event_bag_given.bin",
    "event_beacon.bin",
    "event_beacon_gone.bin",
    // Whose ground you stand on (v159).
    "event_claim.bin",
];

/// Work 1 of 2 (wire v95): at the second anvil rock, a negative offset in
/// every axis, three inputs, floor and ceiling unlocks with names.
pub fn event_work_def() -> (
    sim_core::works::WorksContent,
    &'static [u8],
    &'static [u8],
    &'static [u8],
) {
    let mut wc = sim_core::works::WorksContent::probe_fixture();
    wc.count = 2;
    wc.defs[1] = sim_core::works::WorkDef {
        spot: sim_core::spot::Spot {
            site: sim_core::spot::SITE_LANDMARK0 + 5,
            nth: 1,
            x_cm: -300,
            y_cm: -50,
            z_cm: 800,
        },
        act: 3,
        opens_at: 12 * 3600 * 30,
        fallback_at: 0xFFFF_FFFF,
        countdown: 12 * 3600 * 30,
        ends: true,
        floor: 1,
        ceiling: 32,
        fuel: (MAX_ITEM_DEFS - 1) as u16,
        fuel_max: 5000,
        burn_per_hour: (1 << 20) - 1,
        n_inputs: 3,
        inputs: [
            sim_core::works::WorkInput {
                item: 9,
                need: 60_000,
            },
            sim_core::works::WorkInput {
                item: (MAX_ITEM_DEFS - 2) as u16,
                need: (1 << 24) - 1,
            },
            sim_core::works::WorkInput { item: 3, need: 1 },
            sim_core::works::WorkInput::default(),
        ],
    };
    // A column for it every two hours (v159).
    wc.convoy_work = 1;
    wc.convoy_carriers = 3;
    wc.convoy_every = 2 * 3600 * 30;
    // Its ceiling runs the furnaces at 200% (wire v132).
    wc.effects[wc.n_effects as usize] = sim_core::works::ArcEffect {
        unlock: 32,
        knob: sim_core::works::KNOB_SMELT_PCT,
        pct: 200,
    };
    wc.n_effects += 1;
    (wc, b"THE CRUCIBLE", b"GUNPOWDER", b"SMELTING")
}

/// Work 1, counting down to tick 0xFEDC_BA98 (v156), half its first line in,
/// a tank of 77, a share of 1234 and
/// two unlocks held.
pub fn event_work_state() -> (u8, sim_core::works::Work, u8, u32, u32) {
    let w = sim_core::works::Work {
        state: sim_core::works::WORK_COUNTDOWN,
        lit_at: 0xFEDC_BA98,
        fuel: 77,
        got: [30_000, 0, (1 << 24) - 1, 0],
        ..Default::default()
    };
    (1, w, 3, 1234, 0x8000_0001)
}

/// Work 5 lit by player 0x0102_0304.
pub fn event_work() -> (u8, u8, u32) {
    (5, sim_core::works::WORK_EV_LIT as u8, 0x0102_0304)
}

/// Fuel into work 7 refused: the tank is full.
pub fn event_arc_refused() -> (u8, u8, u8) {
    (
        sim_core::works::REFUSE_A_FULL as u8,
        sim_core::works::OP_FUEL,
        7,
    )
}

/// Speaker 3 of 5 at the third stone ring, with three topics (wire v96):
/// small talk, a free gift of two skins and a priced one (v130).
#[allow(clippy::type_complexity)]
pub fn event_arc_place() -> (
    u8,
    u8,
    u8,
    sim_core::spot::Spot,
    &'static [u8],
    [&'static [u8]; 3],
    [crate::TopicOffer; 3],
) {
    (
        protocol_arc_speaker(),
        3,
        5,
        sim_core::spot::Spot {
            site: sim_core::spot::SITE_LANDMARK0 + 3,
            nth: 2,
            x_cm: -450,
            y_cm: 30,
            z_cm: 1200,
        },
        b"THE GATEKEEPER",
        [b"WHO ARE YOU", b"THE FOUNDER'S GIFT", b"THE ABYSS RUG"],
        [
            crate::TopicOffer::default(),
            crate::TopicOffer {
                gift: true,
                n: 2,
                catalogs: [7, 8, 0, 0],
                item: 0,
                count: 0,
            },
            crate::TopicOffer {
                gift: true,
                n: 1,
                catalogs: [10, 0, 0, 0],
                item: 41,
                count: 100,
            },
        ],
    )
}

fn protocol_arc_speaker() -> u8 {
    crate::ARC_SPEAKER
}

/// Inscription 7's text.
pub fn event_arc_text() -> (u8, u8, u8, u8, &'static [u8]) {
    (
        crate::ARC_INSCRIPTION,
        7,
        0,
        crate::ARC_GIFT_NONE,
        b"TURN THE THREE TO 5 2 7",
    )
}

/// Mechanism 2's three dials, resting.
pub fn event_arc_dials() -> (u8, [u8; 3], bool) {
    (2, [5, 0, 7], true)
}

/// A glyph mask with bits in both halves.
pub fn event_glyphs() -> u64 {
    0x8000_0001_0000_0013
}

/// Mechanism 4 solved by player 0x0A0B_0C0D.
pub fn event_mech_solved() -> (u8, u32) {
    (4, 0x0A0B_0C0D)
}

/// The shipped alphabet.
pub fn event_alphabet() -> &'static [u8] {
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
}

/// Deposit everything work 2 takes.
pub fn action_arc() -> (u8, u8, u8) {
    (sim_core::works::OP_DEPOSIT, 2, sim_core::works::ARG_ALL)
}

/// The exposure event: soaked, freezing past hurt, half comfort by a fire,
/// a hard frost, and under water past half a breath.
pub fn exposure() -> sim_core::exposure::Readout {
    sim_core::exposure::Readout {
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
        // A warming tea with 18 minutes left (v139).
        brew_min: [18, 0, 0],
    }
}

/// A supply crate mid-announcement, every field distinct.
pub fn event_beacon() -> (u8, crate::WireBeacon) {
    (
        2,
        crate::WireBeacon {
            at: 0x0012_3456,
            opens_at: 0x0012_6789,
            qx: 61_234,
            qy: 4_321,
            qz: 101_010,
            yaw: 0xA5,
            open: true,
        },
    )
}

/// A slot told empty, and the tick until which it is cold.
pub const EVENT_BEACON_GONE: (u8, u32) = (3, 0x0015_9ABC);

/// The sky/clock event: a storm forced mid-fade, the clock pushed to dusk.
pub fn event_env() -> sim_core::weather::Env {
    sim_core::weather::Env {
        mode: sim_core::weather::STORM,
        fade_end: 0x0123_4567,
        from: sim_core::weather::Wx {
            cloud: 350,
            dark: 17,
            rain: 1000,
            fog: 0,
            wind: 999,
            thunder: 512,
            wind_dir: 0xA5,
        },
        day_offset: 123_457,
    }
}

/// The move action: container handle (a bag id, or a packed
/// `box_key(cx, cz, level, 0)` — the kinds say which), from (kind, slot), to
/// (kind, slot), count.
///
/// Every part is distinguishable from every other, which on this message
/// is not decoration — it is the entire defence. `reference/FINDINGS.md`
/// §1 counts ~27 payloads in the reference ecosystem that shipped with
/// the right value in the wrong position, and a positional message with
/// two `(kind, slot)` pairs in it is the exact shape that goes wrong. So:
/// the two kinds differ (self→bag, not self→self), the two slots differ
/// and neither is near the other, and the count matches nothing else in
/// the message. A transposed pair moves bytes, and moved bytes fail
/// `test_protocol_golden`.
pub fn action_move() -> (u32, u8, u8, u8, u8, u16) {
    (0x0BA6_1D01, 0, 3, 1, 17, 42)
}

/// The move acknowledgement. The kinds run the *other* way from
/// `action_move` (bag→self, a withdrawal) so a copy-paste between the two
/// lanes shows up as drifted bytes rather than as a fixture that happens
/// to agree with itself.
pub fn event_moved() -> (u8, u8, u8, u8, u16, u16) {
    (1, 9, 0, 22, 7, 5)
}

/// A refused move: `REFUSE_M_NO_ROOM`, carrying the address that was
/// asked for. The reason is deliberately neither the first nor the last
/// of the seven — a fixture pinned to 1 would pass while the field was
/// being written as a bool.
pub fn event_move_refused() -> (u8, u8, u8, u8, u8) {
    (4, 0, 11, 1, 26)
}

/// A move into a **box** — the meaning wire v18 added and never pinned.
///
/// `action_move` above encodes a `CONT_SELF`→`CONT_BAG` move and is
/// byte-identical to the fixture v17 shipped, so the third container kind
/// crossed the wire for a whole version with no fixture exercising it: the
/// bytes that decode as "put it in the box at this address" were checked
/// by nothing. This is that case.
///
/// The handle is a real `deploy::box_key(291, 744, 5, 0)` — `cx << 16 |
/// cz << 4 | level` — and not a round number, because the whole risk on a
/// packed address is a field sliding within it, and three parts that are
/// each distinguishable from the other two is what makes a slide move
/// bytes. It is also nothing like `action_move`'s bag id, so a fixture
/// copied from that one shows up as drifted bytes rather than as two
/// fixtures agreeing with each other.
///
/// The destination slot is inside `BOX_SLOTS`, so this is a move the sim
/// would also accept — a fixture that only the wire would take is a
/// weaker statement about the same bytes.
pub fn action_move_box() -> (u32, u8, u8, u8, u8, u16) {
    (0x0123_2E85, 0, 6, 2, 9, 13)
}

/// Opening a box (wire v19). The kind is the packed-address one on
/// purpose: the bag case is the easy one, and an address that loses a
/// field is the failure this lane actually has.
///
/// A different `box_key` from `action_move_box` — `box_key(88, 1001, 3, 0)`
/// — for the same reason its handle differs from `action_move`'s: two
/// fixtures that share a constant cannot catch a copy-paste between them.
pub fn action_container() -> (u8, u32) {
    (2, 0x0058_3E93)
}

/// Closing whatever is open. The one legal shape of a close, pinned
/// because "one field, three meanings" is a design a later reader could
/// reasonably talk themselves into widening: the day someone adds a
/// handle to a close, or an `open` bit beside the kind, these bytes move.
pub fn action_container_close() -> (u8, u32) {
    (0, 0)
}

/// An open container's contents, as a **diff** (`reset` false) over a
/// bag — the kind with thirty addressable slots, so the widest slot index
/// on this message is exercised.
///
/// `reset` is deliberately false here and true in `event_cont_close`, so
/// the bit is pinned in both states across the fixture set. A bool that
/// only ever crosses as `true` is a bool no golden has actually checked.
///
/// Three rows, and no two of them share a value in any position: a
/// transposed pair of rows, or a slot that swapped with an item, moves
/// bytes. The slots are spread to the ends of the range rather than
/// bunched, because an off-by-one in the slot field is invisible between
/// 3 and 4 and obvious between 2 and 28.
pub fn event_cont_sync() -> (u8, u32, bool, [InvSlot; 3]) {
    (
        1,
        0x0BA6_2C07,
        false,
        [
            InvSlot {
                slot: 2,
                stack: ItemStack {
                    item: 5,
                    count: 40,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 17,
                stack: ItemStack {
                    item: 31,
                    count: 3,
                    // A worn tool in a container: nonzero, distinct from
                    // every other field in the batch, so a codec that
                    // wrote the halves in the wrong order moves bytes.
                    cond: 4_321,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 28,
                stack: ItemStack {
                    item: 12,
                    count: 77,
                    cond: 9_876,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
        ],
    )
}

/// The server shutting a panel: nothing is open, no handle, no slots, and
/// `reset` set. Its own fixture and not a variant of the one above,
/// because this is the message that carries the security property — a
/// client walking out of reach is told, and told in bytes that cannot
/// drift into "here are some contents" without failing here first.
pub fn event_cont_close() -> (u8, u32, bool) {
    (0, 0, true)
}

/// The drink acknowledgement: water restored and the hp it cost. Both
/// nonzero and different from each other, so a transposed pair cannot
/// pass — and the cost nonzero specifically, because a zero there is the
/// wire saying "the sea is fresh", which is the one claim this fixture
/// exists to pin.
pub fn event_drank() -> (u16, u16) {
    (37, 2)
}

/// A salt pour that put out two fires and reached one planter:
/// (poured, salt, doused, watered).
pub fn event_vessel() -> (bool, bool, u16, u16) {
    (true, true, 2, 1)
}

fn rng_entity(rng: &mut Pcg32, id: u32) -> EntityState {
    EntityState {
        id,
        // Island interior in quanta (3 cm): ~300 m .. ~1800 m.
        qx: 10_000 + rng.next_bounded(50_000) as i32,
        qy: -1_200 + rng.next_bounded(7_000) as i32,
        qz: 10_000 + rng.next_bounded(50_000) as i32,
        qvy: rng.next_bounded(10_000) as i32 - 5_000,
        grounded: rng.next_bounded(2) == 0,
        // Awake, and drawn from no `rng` call on purpose. A random sleeper
        // would pin whichever value the generator happened to produce,
        // which is a fixture that documents nothing; the cases below set
        // the bit deliberately and say what each one covers. It also keeps
        // the draw sequence where it was, so this field alone does not
        // reshuffle every other field of every later entity.
        sleeping: false,
        // Alive, and drawn from no `rng` call for `sleeping`'s reason
        // exactly: the cases below set this bit deliberately and say which
        // encoder path each one covers, and a random draw here would both
        // document nothing and reshuffle every later field.
        dead: false,
        // Standing, from no `rng` call, for `dead`'s reason one line up
        // (wounded v0, v63): the bit is pinned deliberately or not at all.
        wounded: false,
        // Upright, from no `rng` call, for the same reason (crouch, v83).
        crouched: false,
        // Standing, from no `rng` call, for the same reason (seats, v130).
        seated: false,
        yaw: rng.next_bounded(0x1_0000) as u16,
        pitch: rng.next_bounded(0x100) as u8,
        // Empty-handed and unlit, from no `rng` call, for the reason
        // `sleeping` and `dead` are: a random hand pins whichever id the
        // generator happened to produce and documents nothing, and a draw
        // here would reshuffle every later field of every later entity.
        // The cases below fill the hand deliberately and say what each
        // one covers — including that `snapshot_cap` walks every code
        // point the field has.
        held: None,
        lit: false,
        held_skin: 0,
        held_mods: 0,
        beam: false,
    }
}

/// Acks-only input datagram (tab-backgrounded client heartbeat): zero
/// frames, header fields still live.
pub fn input_acks_only() -> InputDatagram {
    // Playout mid-range; the full fixture below pins the saturating rail.
    InputDatagram::new(0xBEEF, 0xA5A5_5A5A, 5)
}

/// A full input datagram: `MAX_INPUT_FRAMES` consecutive frames with
/// varied field content, seq run crossing the u16 wrap.
///
/// **`buttons` is drawn across the whole octet, and it was drawn from
/// `next_bounded(4)` until 2026-08-18** — so from v0 to v46 the only
/// fixture that carries a button pinned bits 0–1 and nothing else.
/// `BTN_PRIMARY` and `BTN_JUMP` were outside the draw, and so was every
/// unmeant bit. Nothing on the wire was wrong: the field is eight bits
/// wide either way and the layout was pinned. What no fixture could see is
/// an encoder that masks or reorders the high nibble on its way out —
/// `decode_input`'s doc calls a silently narrowed octet the one wrong
/// answer, and the golden was blind to precisely that.
///
/// The draw is the **wire width**, not `BTN_MASK`: bit 7 names no button
/// and the codec carries them whole on purpose, so a fixture that stopped
/// at the mask would re-open half the hole. The seed happens to cover all
/// eight bits set and all eight clear across the ten frames — happens to,
/// so `the_input_golden_fuzzes_the_whole_button_octet` checks it off the
/// fixture bytes rather than trusting it. If a future draw change loses a
/// bit, set it deliberately on a named frame (`rng_entity`'s `sleeping`
/// precedent) rather than rerolling until it comes back.
///
/// Widening it changed this fixture's bytes and **turned no `PROTO_VER`**:
/// what a test feeds an encoder is the test's coverage, not the wire's
/// meaning (`PROTO_VER`'s narrowing-rule section, third clause).
pub fn input_full() -> InputDatagram {
    let mut rng = Pcg32::new(0x0047_4154_4553, 11);
    // Playout past the 4-bit rail: the constructor's saturation is part
    // of the pinned bytes (15 on the wire, whatever the caller claimed).
    let mut dg = InputDatagram::new(0x0102, 0xFFFF_FFFF, 0xFF);
    for i in 0..MAX_INPUT_FRAMES as u16 {
        let f = InputFrame {
            seq: 0xFFFC_u16.wrapping_add(i),
            buttons: rng.next_bounded(0x100) as u8,
            yaw: rng.next_bounded(0x1_0000) as u16,
            pitch: rng.next_bounded(0x100) as u8,
            move_x: rng.next_bounded(255) as i32 as i8,
            move_z: (rng.next_bounded(255) as i32 - 127) as i8,
            // 6 is `HOTBAR_SLOTS`, i.e. the whole encodable domain and not
            // a narrowed one: `encode_input` refuses 6–7 and `decode_input`
            // refuses them back, so a wider draw here would make the
            // fixture unencodable rather than better covered. Read that
            // beside `buttons` above, where the same-looking bound WAS the
            // defect — the two differ because the codec is total over
            // `sel` and deliberately not over `buttons`.
            sel: rng.next_bounded(6) as u8,
            pitch_fine: 0,
        };
        dg.push(f).expect("golden construction is in-cap by design");
    }
    dg
}

/// A snapshot case: header + what the server would feed the encoder. The
/// expected decode is `entities` verbatim (the decoder reconstructs
/// absolutes), so tests compare against these fields directly.
pub struct SnapshotCase {
    pub header: SnapshotHeader,
    pub removed: &'static [u32],
    pub baseline: [EntityState; MAX_SNAPSHOT_ENTITIES],
    pub baseline_len: usize,
    pub entities: [EntityState; MAX_SNAPSHOT_ENTITIES],
    pub entity_len: usize,
}

impl SnapshotCase {
    pub fn baseline(&self) -> &[EntityState] {
        &self.baseline[..self.baseline_len]
    }
    pub fn entities(&self) -> &[EntityState] {
        &self.entities[..self.entity_len]
    }
}

/// Zero-state keyframe (join / ack-gap recovery): three absolute records,
/// no baseline, no removals.
pub fn snapshot_keyframe() -> SnapshotCase {
    let mut rng = Pcg32::new(0x0047_4154_4553, 12);
    let mut entities = [EntityState::default(); MAX_SNAPSHOT_ENTITIES];
    for (i, slot) in entities.iter_mut().take(3).enumerate() {
        *slot = rng_entity(&mut rng, 100 + i as u32);
    }
    // One at-rest body so the elision bit is pinned too.
    entities[1].qvy = 0;
    // One sleeper, so the absolute encoder's sleeping bit is pinned at
    // **true** by some fixture. Without this every entity in every golden
    // carries a zero there and the bit is indistinguishable from padding —
    // which is the positional-payload trap in `CLAUDE.md` wearing its other
    // face: a byte-golden pins bytes, not meanings, and a field that is
    // only ever zero has no byte to pin.
    entities[2].sleeping = true;
    // One corpse, so the absolute encoder's `dead` bit is pinned at **true**
    // by some fixture — the same argument the sleeper above is here for, and
    // a different entity so the two bits are never on together and a swap
    // between them cannot pass. A body still falling at the moment it is
    // killed is the case: the record keeps the position and the velocity it
    // had, which is exactly why the bit has to be carried rather than
    // inferred from any of the others.
    entities[0].dead = true;
    // One crouch (v83), so the absolute encoder's `crouched` bit is pinned at
    // **true** — on the at-rest body, a third entity, so no two state bits
    // share a record and a swap between any pair cannot pass.
    entities[1].crouched = true;
    // One sitter (v130), so the absolute encoder's `seated` bit is pinned at
    // **true** — a fourth entity, drawn after the other three so none of
    // their fields reshuffle, no state bit beside it, and at rest, where
    // the absolute record carries the bit.
    entities[3] = rng_entity(&mut rng, 103);
    entities[3].qvy = 0;
    entities[3].seated = true;
    // Two hands on the absolute path, and they are two different pins.
    // id 101 carries an item id with the flame OFF and id 100 an id with
    // the flame ON, so neither the field nor the bit can be read as the
    // other, and neither is the sentinel: a `held` that were only ever
    // `None` would spend seven bits on a constant, which is exactly the
    // byte-golden hole the sleeper above is here to close. The two ids
    // differ in more than one bit (41 is 0b0101001, 6 is 0b0000110) so a
    // rotation or a truncation cannot land on the other.
    entities[1].held = Some(41);
    entities[0].held = Some(6);
    entities[0].lit = true;
    SnapshotCase {
        header: SnapshotHeader {
            tick: 96,
            baseline_age: 0,
            last_executed_seq: 0x0203,
            nudge: Nudge::HardResync,
            // The v60 gauges take three distinct value-pairs across the
            // three snapshot cases (nudge's own discipline, one row up):
            // mid-range here, the saturating rails on the other two, so a
            // swapped read or a truncated width cannot survive all three.
            buffered_depth: 5,
            repeat_count: 2,
        },
        removed: &[],
        baseline: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
        baseline_len: 0,
        entities,
        entity_len: 4,
    }
}

/// The delta paths, all of them in one packet: an unchanged entity, a
/// small move + look change, a velocity-only change, a teleport that falls
/// back to absolute, a brand-new entity, and two removals.
pub fn snapshot_delta() -> SnapshotCase {
    let mut rng = Pcg32::new(0x0047_4154_4553, 13);
    let mut baseline = [EntityState::default(); MAX_SNAPSHOT_ENTITIES];
    for (i, slot) in baseline.iter_mut().take(4).enumerate() {
        *slot = rng_entity(&mut rng, 1 + i as u32);
    }
    let mut entities = [EntityState::default(); MAX_SNAPSHOT_ENTITIES];
    // id 1: unchanged — the minimal record. 40 bits: it was 37, then v26
    // added the sleeping bit beside `grounded`, v48 the dead bit beside
    // that — neither delta-gated, so the floor rises by one each time —
    // and v56 the `hand_changed` flag, which IS a gate and still costs the
    // floor a bit. It buys eight back on every record that does not flip
    // it, which is why it is a gate and the other two are not.
    entities[0] = baseline[0];
    // id 2: one snapshot interval of sprint + a look turn.
    entities[1] = baseline[1];
    entities[1].qx += 12;
    entities[1].qy -= 3;
    entities[1].qz += 7;
    entities[1].yaw = entities[1].yaw.wrapping_add(0x0400);
    entities[1].pitch = entities[1].pitch.wrapping_add(3);
    // …and switched hotbar slots on the way — `hand_changed` with the
    // ITEM moving and the flame off in both, which is the ordinary case
    // (a player reaching for a weapon). Set on the baseline as well so
    // the transition is a change and not an arrival.
    baseline[1].held = Some(6);
    entities[1].held = Some(41);
    // …and was killed on the way — the delta encoder's `dead` bit at
    // **true**, as a TRANSITION (baseline alive → record dead) rather than a
    // body that was already a corpse in both. That is the case a
    // change-gated bit would have got wrong, and it is the ordinary one: a
    // player dies mid-stride and the body keeps moving for the ticks it
    // takes to settle (`sim-core/world.rs` — a corpse still falls, it just
    // does not act).
    entities[1].dead = true;
    // id 3: starts falling, and its owner disconnected on the same
    // snapshot — the delta encoder's sleeping bit at **true**, and the
    // transition (baseline awake → record asleep) rather than a body that
    // was already asleep in both. That is the case a change-gated bit would
    // have got wrong, and it is a real one: a player who logs off in the
    // air keeps falling.
    entities[2] = baseline[2];
    entities[2].qvy = -450;
    entities[2].grounded = false;
    entities[2].sleeping = true;
    // …carrying a lit torch when they went. `hand_changed` with the item
    // UNCHANGED and only the flame moving — the case a per-field flag
    // would encode differently and a single flag must still get right,
    // and a true one: `light::is_lit` refuses a body nobody is driving,
    // so the flame dies on the same record the sleeper bit arrives.
    baseline[2].held = Some(41);
    baseline[2].lit = true;
    entities[2].held = Some(41);
    entities[2].lit = false;
    // id 4: teleported beyond the delta window — absolute fallback, and
    // asleep in both baseline and record, so the absolute path is pinned
    // carrying a true it did not have to change to.
    baseline[3].sleeping = true;
    // Holding a lit torch in baseline and record both, so the absolute
    // FALLBACK path is pinned carrying a hand it did not have to change
    // to — `sleeping`'s argument one field over. (A sleeper is never lit
    // in the sim; this record exists to pin an encoder path, and the
    // encoder does not consult `light.rs`.)
    baseline[3].held = Some(6);
    baseline[3].lit = true;
    entities[3] = baseline[3];
    entities[3].qx += 600;
    entities[3].qz -= 600;
    // id 5: entered the interest set this snapshot.
    entities[4] = rng_entity(&mut rng, 5);
    // id 6: crouched this snapshot — the delta encoder's `crouched` bit at
    // **true** as a TRANSITION (baseline upright → record crouched), on a
    // body carrying no other state bit. Drawn after id 5 so no earlier
    // field reshuffles.
    baseline[4] = rng_entity(&mut rng, 6);
    entities[5] = baseline[4];
    entities[5].crouched = true;
    // id 7: sat down this snapshot (v130) — the delta encoder's `seated` bit
    // at **true** as a transition, on a body carrying no other state bit.
    baseline[5] = rng_entity(&mut rng, 7);
    baseline[5].qvy = 0;
    entities[6] = baseline[5];
    entities[6].seated = true;
    SnapshotCase {
        header: SnapshotHeader {
            tick: 3_000,
            baseline_age: 4,
            last_executed_seq: 0x7788,
            nudge: Nudge::Faster,
            // Zero depth beside a saturated repeat: the starved shape.
            buffered_depth: 0,
            repeat_count: 7,
        },
        removed: &[90, 91],
        baseline,
        baseline_len: 6,
        entities,
        entity_len: 7,
    }
}

/// The bidi-lane handshake trio (DESIGN.md §5.9), fixed values so the
/// stream lane is golden-pinned like the datagrams.
pub fn hello() -> Hello {
    Hello {
        proto_ver: crate::PROTO_VER,
        // **Literals, not `version::VER`/`version::BUILD`.** A fixture keyed
        // on this build's own version would change bytes on every release and
        // on every commit, so the golden would need regenerating for reasons
        // that have nothing to do with the wire — which is the one thing a
        // byte-golden must never do. These are stand-ins whose only job is to
        // exercise the field widths: 1_002_003 is 1.2.3 packed, and the digest
        // is a fixed pattern that is asymmetric across its two halves so a
        // swapped-halves encoder cannot pass.
        ver: 1_002_003,
        build: 0x0123_4567_89ab_cdef,
        // **Set, not zero** (v73): a flag field that is only ever zero has no
        // byte to pin, so the canonical hello is an agent that opted in and
        // carries a name — every new field reaches the fixture.
        flags: crate::HELLO_AGENT | crate::HELLO_WATCHABLE,
        target: crate::Address::GUEST,
        name: match crate::Name::new("jev-7") {
            Some(n) => n,
            None => crate::Name::EMPTY,
        },
    }
}

/// A spectator's hello (v73): the only shape that carries a target. Every
/// target byte is distinct so a transposition moves a value.
pub fn hello_spectate() -> Hello {
    let mut t = [0u8; crate::ADDRESS_BYTES];
    for (i, b) in t.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(13).wrapping_add(5);
    }
    Hello {
        proto_ver: crate::PROTO_VER,
        ver: 1_002_003,
        build: 0x0123_4567_89ab_cdef,
        flags: crate::HELLO_SPECTATE,
        target: crate::Address(t),
        name: crate::Name::EMPTY,
    }
}

/// What a spectator is told about its target (v73). `agent` is set — the
/// false bit is the padding's value and pins nothing.
pub fn watch() -> crate::Watch {
    crate::Watch {
        address: crate::Address::from_hex(b"0x7e5f4552091a69125d5dfcb7b8c2659029395bdf")
            .unwrap_or_default(),
        agent: true,
        name: match crate::Name::new("jev-7") {
            Some(n) => n,
            None => crate::Name::EMPTY,
        },
    }
}

/// Who a player id is (wire v85): a slot/generation id with bits in both
/// halves, the `watch` address, a name with a space in it, and a `pic`
/// whose four bytes all differ so a byte-order slip cannot pass.
pub fn event_tag() -> (u32, crate::Address, crate::Name, u32, crate::Guild) {
    (
        (0x51 << 8) | 7,
        watch().address,
        match crate::Name::new("Ash Walker") {
            Some(n) => n,
            None => crate::Name::EMPTY,
        },
        0x1a2b_3c4d,
        match crate::Guild::new("OWL", Some("teal")) {
            Some(g) => g,
            None => crate::Guild::NONE,
        },
    )
}

/// The server's challenge. Every nonce byte is distinct so a transposition
/// in either direction of the codec shows as a wrong value rather than a
/// coincidence — the positional-payload rule, applied to the one message
/// whose bytes a signature is computed over.
pub fn challenge() -> crate::Challenge {
    let mut nonce = [0u8; crate::NONCE_BYTES];
    for (i, b) in nonce.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(7).wrapping_add(3);
    }
    crate::Challenge {
        nonce,
        issued_at: 1_770_000_123,
    }
}

/// The client's answer. A real-shaped address and a signature whose bytes
/// are all distinct — **not** `Signature::NONE`, because a fixture of zeros
/// would ship green past any defect that dropped the field entirely, which
/// is the same lesson the old token fixture was written for.
pub fn auth() -> crate::Auth {
    let mut sig = [0u8; crate::SIGNATURE_BYTES];
    for (i, b) in sig.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(5).wrapping_add(11);
    }
    crate::Auth {
        address: crate::Address::from_hex(b"0x7e5f4552091a69125d5dfcb7b8c2659029395bdf")
            .expect("a known-good address"),
        signature: crate::Signature(sig),
        solana: None,
        pass: None,
        handoff: None,
    }
}

/// `dev` is pinned TRUE here on purpose: a false bit is byte-identical to
/// the zero padding it sits in, so only the set bit actually locks the
/// field's position in the fixture. The false case is covered by the
/// roundtrip in `tests/protocol_golden.rs`.
pub fn welcome() -> Welcome {
    Welcome {
        player_id: 0x0000_0107,
        seed: 0x0047_4154_4553_2121,
        tick: 654_321,
        dev: true,
        blight_salt: 0x5EED_B11D,
    }
}

pub fn refuse_full() -> Refuse {
    Refuse {
        code: crate::REFUSE_FULL,
    }
}

// ---------------------------------------------------------------------------
// Event-lane cases (v1): fixed values so the reliable lane is golden-pinned
// like everything else. Encoders live in `event.rs`; the tests encode from
// these and compare bytes and decodes.
// ---------------------------------------------------------------------------

/// (item, added, dropped): all three distinct and nonzero so a transposed
/// field moves bytes — a partial spill (wire v102).
pub fn event_gather() -> (u16, u16, u16) {
    (7, 13, 5)
}

/// The gather refusal (wire v42): the held item and the reason, both
/// nonzero and distinct so a transposed pair moves bytes — and the item
/// deliberately NOT `NO_ITEM`, because the whole point of the field is
/// naming the torch rather than saying "bare hands".
pub fn event_gather_refused() -> (u16, u8) {
    (23, 2)
}

/// A magazine's new state (wire v59): loaded, the ceiling, and what the
/// fill took out of the pack. Three distinct values, none of them zero and
/// none a multiple of another, so a transposed pair moves bytes — and
/// `took < loaded < ceiling`, which is the partial-reload shape rather
/// than the full one, because a full reload makes `took` and `loaded`
/// equal and hides a swap of exactly those two.
pub fn event_reload() -> (u16, u16, u16) {
    (5, 8, 3)
}

/// The reload refusal (wire v59): the held item, the reason, and the count
/// it did nothing to. The item is deliberately not `NO_ITEM` for
/// `event_gather_refused`'s reason, and `loaded` is deliberately **zero**
/// — this fixture pins the dry click, which is the path the count exists
/// for, and zero is a legal value here where it is not on the reason.
pub fn event_reload_refused() -> (u16, u8, u16, u16) {
    (23, 4, 0, 8)
}

/// Going down (wire v63): the clock in ticks and the odds per mille. The
/// clock is inside the sim's own window (`wound::WOUND_MIN_TICKS..=MAX`)
/// and the odds are strictly between the two published endpoints (200 and
/// 450), so a fixture that pinned an endpoint by accident would not pass
/// for a general one; neither is a multiple of the other, so a swap of the
/// two sixteen-bit-shaped fields moves bytes.
pub fn event_wounded() -> (u16, u16) {
    (1_337, 325)
}

/// Getting up (wire v63): the odds beaten and the hp stood up with. The
/// odds differ from `event_wounded`'s on purpose — the two fixtures are
/// written by two encoders and a generator that wrote both from one tuple
/// would be caught by the bytes — and the hp is the shipped
/// `wound::WOUNDED_HP`, which is what the sim sends today.
pub fn event_recovered() -> (u16, u16) {
    (287, 10)
}

/// A worst-shape inventory update: every slot changed.
pub fn event_inv() -> ([InvSlot; INV_SLOTS], usize) {
    let mut rng = Pcg32::new(0x0047_4154_4553, 16);
    let mut slots = [InvSlot::default(); INV_SLOTS];
    for (i, s) in slots.iter_mut().enumerate() {
        *s = InvSlot {
            slot: i as u8,
            stack: ItemStack {
                item: rng.next_bounded(64) as u16,
                count: rng.next_bounded(1000) as u16,
                // The condition field (wire v42), drawn from the same
                // stream so the fixture pins it in thirty different
                // states rather than one.
                cond: rng.next_bounded(40_001) as u16,
                // The skin (wire v77), from the same stream: a third of the
                // slots skinned, the rest plain, so both states are pinned.
                skin: match rng.next_bounded(3) {
                    0 => 1 + rng.next_bounded(900) as u16,
                    _ => 0,
                },
                ..ItemStack::EMPTY
            },
        };
    }
    (slots, INV_SLOTS)
}

pub fn event_slot_change() -> (u16, u16) {
    (0x0102, 0x0304)
}

/// The tick a golden sapling is full-grown by (tree growth v0).
pub const EVENT_SLOT_GROWN_AT: u32 = 0x0A0B_0C0D;

/// A full batch of worn ore nodes, at the cap, every stage among them.
pub fn event_node_stage() -> [(u16, u16, u8); crate::NODE_STAGE_BATCH] {
    let mut rng = Pcg32::new(0x004e_4f44_4553, 23);
    core::array::from_fn(|i| {
        (
            rng.next_bounded(256) as u16,
            rng.next_bounded(256) as u16,
            (i % sim_core::gather::ORE_STAGES as usize) as u8,
        )
    })
}

/// A declared agent's mark (wire v107): a slot/generation id with bits in
/// both halves, the shape a guest's id has.
pub fn event_agent() -> u32 {
    (0x0123 << 8) | 9
}

/// A team verb (wire v108): promote, the op with its outer bits set, naming
/// a guest-shaped id.
pub fn action_team() -> (u8, u32) {
    (crate::TEAM_OP_PROMOTE, (0x0123 << 8) | 9)
}

/// The receiver's team (wire v108): three members, one in each state, the
/// leader second so the order is the shard's and not sorted, a coordinate
/// at the island's far edge, and an invite waiting.
pub fn event_team() -> crate::TeamView {
    let mut v = crate::TeamView::NONE;
    v.leader = (0x0042 << 8) | 3;
    v.invite = (0x0007 << 8) | 61;
    v.count = 3;
    v.members[0] = crate::TeamMember {
        id: (0x0123 << 8) | 9,
        state: crate::TEAM_DEAD,
        x_m: crate::TEAM_POS_MAX_M,
        z_m: 1,
    };
    v.members[1] = crate::TeamMember {
        id: v.leader,
        state: crate::TEAM_AWAKE,
        x_m: 2048,
        z_m: 1777,
    };
    v.members[2] = crate::TeamMember {
        id: (0x0aaa << 8) | 99,
        state: crate::TEAM_ASLEEP,
        x_m: 300,
        z_m: crate::TEAM_POS_MAX_M,
    };
    v
}

/// A full batch of regrowing trees, at the cap.
pub fn event_slot_grow_sync() -> [(u16, u16, u32); crate::GROW_SYNC_BATCH] {
    let mut rng = Pcg32::new(0x0047_524f_5753, 19);
    core::array::from_fn(|_| {
        (
            rng.next_bounded(256) as u16,
            rng.next_bounded(256) as u16,
            rng.next_u32(),
        )
    })
}

/// A full sync batch with the reset bit set — the join-sync first message
/// at its cap — and a scatter of grubbed stumps (v101), the top cell's
/// among them so the mask's last bit is read.
pub fn event_slot_sync() -> (bool, [(u16, u16); SLOT_SYNC_BATCH], u64) {
    let mut rng = Pcg32::new(0x0047_4154_4553, 17);
    let cells =
        core::array::from_fn(|_| (rng.next_bounded(256) as u16, rng.next_bounded(256) as u16));
    (true, cells, 0x8000_0400_0021_0005)
}

/// A grubbed stump (v101): (cx, cz), distinct halves.
pub fn event_stump_grubbed() -> (u16, u16) {
    (0x00A1, 0x00B2)
}

/// Fast-track queue job 3, seen as recipe 41 (wire v103).
pub fn action_fasttrack() -> (u16, u16) {
    (3, 41)
}

/// THE WORKS in wipe 7 (wire v104): two rows, the first with its wallet
/// (v132), the receiver third of 41, a three-place ORBS purse, 90 of 120
/// minutes played.
pub fn event_standing() -> crate::StandingBoard {
    let mut b = crate::StandingBoard {
        board: 1,
        wipe: 7,
        ranked: 41,
        my_rank: 3,
        my_score: 1_240,
        ..crate::StandingBoard::EMPTY
    };
    // ALICE's wallet rides with her row (wire v132); a guest's row has none.
    let mut alice = [0u8; crate::ADDRESS_BYTES];
    alice[0] = 0xA1;
    alice[19] = 0xCE;
    b.push_wallet("ALICE", 98_765, crate::Address(alice));
    b.push("0x12ab..cdef", 4_321);
    b.set_purse("ORBS", &[500, 300, 100]);
    b.my_prize = 100;
    b.my_minutes = 90;
    b.min_minutes = 120;
    b
}

/// The exchange is work 4, open, paying, a 2% fee on item 9; 1,500 a wipe,
/// 900 put through, 882 credited (wire v105).
pub fn event_bank() -> crate::BankView {
    crate::BankView {
        work: 4,
        open: true,
        pays: true,
        fee_pct: 2,
        coin: 9,
        cap: 1_500,
        taken: 900,
        credited: 882,
    }
}

/// Item 17's description line (wire v103).
pub fn event_item_desc() -> (u16, &'static [u8]) {
    (17, b"A plain wooden club.")
}

/// A weak-mark message with the weak-hit bit set: (cx, cz, mark8, weak_hit).
pub fn event_weak_mark() -> (u16, u16, u8, bool) {
    (0x0102, 0x0304, 0xA7, true)
}

/// A catalog whose first batch is exactly `CATALOG_BATCH` names of mixed
/// length — the fixture encodes the batch at `first = 0`, rows 0..7 since
/// v102 cut the batch to seven, and **only those rows are pinned in
/// bytes**: a column's coverage belongs in rows 0..7 or it is asserted and
/// never encoded. The ceilings (v46) mix 0 (no condition) with real values
/// and the u16 corner so the golden pins the column's width and order, not
/// just its presence; the armor columns (v52) do the same across both
/// slots, the cap and the not-armor row. Every row names its class (v102),
/// and the food rows carry the ledger's top.
pub fn event_catalog() -> ItemCatalog {
    let mut cat = ItemCatalog::EMPTY;
    cat.count = 11;
    let rows: [(&[u8], ItemRow); 11] = [
        // The oven column's coverage (v89), both rows in the first batch so
        // two distinct values pin the column's order and width: wood is
        // fuel at both burners (the fire's bit and the furnace's), and low
        // grade fuel carries the width's corner, every role at every
        // converter.
        (
            b"Wood",
            ItemRow {
                oven: 0b001_001,
                class: CLASS_RESOURCES,
                ..row(0, 0, WEAR_NONE, 1000)
            },
        ),
        // It also carries the `stack_max` column's corner (v64). The
        // column's three values sit in the first batch: a real ladder
        // (1,000, the resources), the V7 floor a condition item is pinned
        // to by `coherent` (1, row 6 — so the invariant is *pinned in
        // bytes* and not only asserted), and the width's own corner, here.
        (
            b"Low Grade Fuel",
            ItemRow {
                oven: (1 << sim_core::oven::PACKED_ROLE_BITS) - 1,
                class: CLASS_RESOURCES,
                ..row(0, 0, WEAR_NONE, u16::MAX)
            },
        ),
        // The draw columns' coverage (v82), at the byte's corner, and the
        // damage column's (v131) at its own. The throw's windup (v157) sits
        // here too, beside the draw it mirrors, a byte short of its corner so
        // a swap with `draw_ticks` shows (content throws no bow).
        (
            b"Hunting Bow",
            ItemRow {
                draw_ticks: u8::MAX,
                nock_ticks: u8::MAX - 1,
                class: CLASS_WEAPONS,
                damage: u16::MAX,
                hurl_ticks: u8::MAX - 2,
                ..row(0, 0, WEAR_NONE, 1)
            },
        ),
        // The eat columns' coverage (v81): a heal with only hp, and a food
        // with all three at the width's corner on each column.
        (
            b"Bandage",
            ItemRow {
                class: CLASS_MEDICAL,
                ..food(3, 0, 0, 20)
            },
        ),
        (b"Corn", food(1000, u16::MAX, 1, u16::MAX - 1)),
        // Rows 5 and 6 are the armor columns' coverage (v52): a head piece
        // and a body piece at the cap, the latter with the widest name and
        // the ceiling's u16 corner.
        (
            b"Burlap Headwrap",
            ItemRow {
                class: CLASS_CLOTHING,
                // The warmth and the ward (v130).
                warmth_pct: 6,
                ward_pct: 25,
                ..row(0, 10, WEAR_HEAD, 1)
            },
        ),
        (
            b"Fixture Name Of Width 24",
            ItemRow {
                class: CLASS_CLOTHING,
                // A draw, so the sign bit is pinned (v130).
                warmth_pct: -34,
                ..row(u16::MAX, ARMOR_MAX_PCT as u8, WEAR_FACE, 1)
            },
        ),
        // Past the first batch: a plain food, charcoal what both burners
        // make, a slot named with no reduction behind it (legal), and the
        // rest.
        (b"Mushrooms", food(10, 15, 5, 3)),
        (
            b"Charcoal",
            ItemRow {
                oven: 0b100_100,
                class: CLASS_RESOURCES,
                ..row(40_000, 0, WEAR_NONE, 1)
            },
        ),
        (b"Bare Slot", row(0, 0, WEAR_HEAD, 1)),
        (
            b"Gunpowder",
            ItemRow {
                class: CLASS_RESOURCES,
                ..row(1, 0, WEAR_NONE, 1)
            },
        ),
    ];
    for (i, (n, r)) in rows.iter().enumerate() {
        cat.set(i, n, *r)
            .expect("golden rows are in-cap and coherent by design");
    }
    cat
}

/// The four catalog columns in their declared order, so the table above
/// reads as a table. Positional by necessity here and named at the type —
/// the point of [`ItemRow`] is that the *setter* cannot be got wrong.
fn row(cond_max: u16, armor_pct: u8, wear_slot: u8, stack_max: u16) -> ItemRow {
    ItemRow {
        cond_max,
        armor_pct,
        wear_slot,
        stack_max,
        ..ItemRow::EMPTY
    }
}

/// A food row: the eat columns (v81) on top of a plain stacking row, in
/// the food class (v102, the ledger's top).
fn food(stack_max: u16, food: u16, water: u16, health: u16) -> ItemRow {
    ItemRow {
        food,
        water,
        health,
        class: CLASS_FOOD,
        ..row(0, 0, WEAR_NONE, stack_max)
    }
}

/// A part-full craft queue (head mid-batch) with a live head timer.
pub fn event_craft_q() -> ([CraftJob; 3], u16) {
    (
        [
            CraftJob {
                recipe: 5,
                remaining: 2,
                skin: 0,
            },
            CraftJob {
                recipe: 0,
                remaining: 99,
                skin: 0,
            },
            CraftJob {
                recipe: 63,
                remaining: 1,
                skin: 0,
            },
        ],
        777,
    )
}

/// One completed unit: (item index, units that actually landed, units
/// that went to the feet — wire v102).
pub fn event_craft_done() -> (u16, u16, u16) {
    (12, 3, 1)
}

/// A refusal carrying `sim_core::craft::REFUSE_CR_INPUTS`.
pub fn event_craft_refused() -> u8 {
    sim_core::craft::REFUSE_CR_INPUTS as u8
}

/// A six-row recipe table whose first batch is exactly `RECIPE_BATCH`
/// rows of mixed station / input-count shapes.
pub fn event_recipes() -> CraftContent {
    /// (output, out_count, ticks, station, inputs) — fixture shorthand.
    type Row = (u16, u16, u32, u8, &'static [(u16, u16)]);
    let mut cc = CraftContent::EMPTY;
    cc.recipe_count = 6;
    // The item repair price (v157) at its ceiling, every bit of it live.
    cc.repair_pct = 100;
    let rows: [Row; 6] = [
        (4, 1, 15 * 30, STATION_NONE, &[(0, 100), (1, 50)]),
        (9, 3, 5 * 30, STATION_NONE, &[(0, 25), (1, 10)]),
        // The two ladder rungs v38 minted, in the first batch so the
        // widened station field is pinned at values a v37 decoder never
        // accepted (bench ladder v0).
        (20, 10, 5 * 30, STATION_WORKBENCH2, &[(6, 20), (8, 10)]),
        (
            31,
            1,
            30 * 30,
            STATION_WORKBENCH3,
            &[(20, 240), (12, 2), (13, 1), (5, 4)],
        ),
        (7, 1, 2 * 30, STATION_FURNACE, &[(2, 1)]),
        (63, 255, 65_535 * 30, STATION_WORKBENCH1, &[(62, 65_535)]),
    ];
    for (i, &(output, out_count, ticks, station, inputs)) in rows.iter().enumerate() {
        let mut def = RecipeDef {
            output,
            out_count,
            ticks,
            station,
            // Alternating, so the golden pins the bit in BOTH positions:
            // a fixture where every row agreed would be byte-identical
            // under an encoder that wrote a constant (research v0).
            blueprint: i % 2 == 1,
            // A world gate on every third row, the top code on one of them
            // (wire v95).
            unlock: if i % 3 == 2 { (i as u8 % 32) + 1 } else { 0 },
            n_inputs: inputs.len() as u8,
            inputs: [(0, 0); MAX_RECIPE_INPUTS],
        };
        def.inputs[..inputs.len()].copy_from_slice(inputs);
        cc.recipes[i] = def;
    }
    cc
}

/// A craft request: (recipe index, count).
pub fn action_craft() -> (u16, u16, u16) {
    // A skin id sharing no byte with the recipe or the count (wire v77), so
    // a transposed field cannot pass.
    (33, 5, 0x0A61)
}

/// A pickup aimed at loose stack 0x0102_0304 (v109): four distinct bytes,
/// so a byte-swapped id cannot decode as itself.
pub fn action_pickup() -> u32 {
    0x0102_0304
}

/// A tech-tree unlock request naming recipe 21 (tech tree v0) — a value
/// sharing no byte with `action_craft`'s, so a transposed encoder cannot
/// pass both.
pub fn action_unlock() -> u16 {
    21
}

/// A five-row research table whose first batch is exactly
/// `RESEARCH_BATCH` rows: a free root, a priced root, and two chained
/// nodes — so the wire's `0xFF`-means-no-parent spelling is pinned in
/// both positions, exactly as the recipes fixture alternates its
/// blueprint bit.
pub fn event_research_rows() -> ResearchContent {
    let mut rc = ResearchContent::EMPTY;
    rc.coin = 9;
    // The table's two numbers (v73), distinct from the coin, from each
    // other and from every row field below, so a transposed header shows.
    rc.blueprint = 58;
    rc.table_ticks = 1_234;
    rc.row_count = 5;
    let rows: [(u16, u16, u16, u16); 5] = [
        (11, 3, 0, NO_RECIPE),
        (23, 21, 20, NO_RECIPE),
        (31, 33, 40, 21),
        (47, 55, 120, 33),
        (60, 63, 65_535, 55),
    ];
    for (i, &(item, recipe, cost, requires)) in rows.iter().enumerate() {
        rc.rows[i] = ResearchRow {
            item,
            recipe,
            cost,
            requires,
        };
    }
    rc
}

/// A blueprint learned: (recipe, cost burned).
pub fn event_research() -> (u16, u16) {
    (33, 40)
}

/// A research refusal carrying `REFUSE_R_PARENT` — a reason v38 minted,
/// so the fixture pins a byte no earlier version could produce.
pub fn event_research_refused() -> u8 {
    sim_core::research::REFUSE_R_PARENT as u8
}

/// A known-mask restate. Bits 0, 4, 21, 33 and 63: both ends of the
/// field and the two recipes the fixtures above unlock, so a halved or
/// byte-swapped mask cannot reproduce it.
/// The second word, so the word index is pinned as a set bit.
pub fn event_known() -> (u8, u64) {
    (1, (1 << 0) | (1 << 4) | (1 << 21) | (1 << 33) | (1 << 63))
}

/// Your own bags: a **partial** rack, so the count is pinned as something
/// other than zero and other than `BAG_CAP`, and a **mixed** one, so the
/// ready bit is pinned in both states.
///
/// Every field is distinguishable from every other for `action_move`'s
/// reason — this is a positional payload with three numbers per entry, the
/// shape `reference/FINDINGS.md` §1 counts ~27 shipped transpositions of.
/// So no two entries share a `cx`, no `cx` equals its own `cz`, the levels
/// differ, and the ready bits alternate: a swapped pair moves bytes.
pub fn event_bags() -> ([BagAnchor; BAG_CAP], usize) {
    let mut bags = [BagAnchor::default(); BAG_CAP];
    bags[0] = BagAnchor {
        cx: 341,
        cz: 682,
        level: 0,
        ready: true,
        wait_s: 0,
    };
    // Cooling, with a wait past eight bits (v115), so a decoder that read
    // the field narrower would not round-trip it.
    bags[1] = BagAnchor {
        cx: 17,
        cz: 900,
        level: 3,
        ready: false,
        wait_s: 287,
    };
    bags[2] = BagAnchor {
        cx: 1023,
        cz: 4,
        level: 7,
        ready: true,
        wait_s: 0,
    };
    (bags, 3)
}

/// A cancel of queue job 2, seen as recipe 37 (wire v157).
pub fn action_cancel() -> (u16, u16) {
    (2, 37)
}

/// A place request: (row, cx, cz, level, loc, freehand, plate) — a stone
/// wall on a cell's low-z edge, one storey up.
/// The freehand bit is pinned **true** here, not defaulted false: a fixture
/// whose new field carries the zero value is a fixture that cannot tell a
/// live bit from a dropped one, which is the positional-payload trap
/// (CLAUDE.md) one field over. Proven by deleting the `w.write` in
/// `encode_action_place` — with `false` the bytes are unchanged.
/// The asked band (v62) is pinned **negative and nonzero** for the same
/// reason twice over: zero would not see a dropped write, and a positive
/// value would not see a lost bias.
pub fn action_place() -> (u16, u16, u16, u8, u8, bool, i8) {
    (13, 341, 682, 1, sim_core::build::LOC_EDGE_ZLO, true, -2)
}

/// The piece record behind the placed broadcast, and its building's frame:
/// a grid building, whose origin is a cell's corner and which faces +x.
pub fn event_piece_placed() -> (PieceRec, Frame) {
    let frame = Frame::new((300 * 330, 300 * 677), -37, 0);
    let rec = PieceRec {
        cx: 341,
        cz: 682,
        level: 1,
        loc: sim_core::build::LOC_EDGE_ZLO,
        row: 13,
        // Set, not defaulted: the fixture pins the facing bit's live value
        // (wire v39) the way the defs fixture pins shape 7 — a bit that
        // never carries a 1 is a bit nothing gates.
        facing: 1,
        // And the plate NEGATIVE (build plate v1, wire v49), for the same
        // rule one line up and one turn sharper: `plate` is the only signed
        // field on this record, it is written biased, and every way of
        // getting a bias wrong — the wrong constant, an unsigned read, a
        // width one short — agrees with a correct encoder on zero. A fixture
        // carrying 0 would pin bytes that cannot tell the two apart.
        plate: -1,
        // Nonzero with bits in both bytes (v102): an hp of 0 pins bytes an
        // encoder that never wrote the field would match.
        hp: 0x9C35,
        // Every bit-field of v134's own nonzero: the id, the building.
        id: 0x2A_5A5A,
        bld: 0xA5C,
        sock: sim_core::sock::from_grid(330, 677, 341, 682, sim_core::build::LOC_EDGE_ZLO)
            .expect("a grid footprint"),
        ..PieceRec::default()
    };
    (rec, frame)
}

/// The piece locs the sync batch walks round: every grid address the store
/// holds since freeform W3 (squares, edges and the four flights), and
/// `LOC_NONE` — a piece only a footprint names.
pub const PIECE_SYNC_LOCS: [u8; 8] = [
    sim_core::build::LOC_PLANE,
    sim_core::build::LOC_RISER,
    sim_core::build::LOC_EDGE_XLO,
    sim_core::build::LOC_EDGE_ZLO,
    sim_core::build::LOC_RISER_XHI,
    sim_core::build::LOC_RISER_ZLO,
    sim_core::build::LOC_RISER_XLO,
    sim_core::build::LOC_NONE,
];

/// A full piece-sync batch with the reset bit set — the join-sync first
/// message at its cap. Records walk [`PIECE_SYNC_LOCS`] off the index; the
/// ones the grid names stand in grid buildings, the rest in buildings
/// turned off it, as triangles.
pub fn event_piece_sync() -> (bool, [(PieceRec, Frame); PIECE_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x0047_4154_4553, 18);
    // The plate's whole FIELD, both ends and both signs — the wire's range,
    // not the sim's knobs (`PLATE_BITS` says why it is wider), and off the
    // index rather than `rng` so a draw added later shifts nothing.
    const PLATES: [i8; 11] = [-8, 7, -1, 0, 1, -7, 6, 3, -4, 5, -2];
    let recs = core::array::from_fn(|i| {
        let loc = PIECE_SYNC_LOCS[i % PIECE_SYNC_LOCS.len()];
        let level = rng.next_bounded(sim_core::limits::MAX_BUILD_SOCKETS as u32) as u8;
        let row = rng.next_bounded(32) as u8;
        let facing = rng.next_bounded(2) as u8;
        let id = rng.next_u32() >> 6;
        let bld = rng.next_bounded(sim_core::limits::MAX_BUILDINGS as u32) as u16;
        let (rec, frame) = if loc == sim_core::build::LOC_NONE {
            let frame = Frame::new(
                (
                    rng.next_bounded(409_600) as i32,
                    rng.next_bounded(409_600) as i32,
                ),
                rng.next_bounded(400) as i32 - 200,
                rng.next_u32() as u16,
            );
            let at = sim_core::lattice::LPt::new(
                6 * (rng.next_bounded(200) as i32 - 100),
                6 * (rng.next_bounded(200) as i32 - 100),
                6 * (rng.next_bounded(200) as i32 - 100),
                6 * (rng.next_bounded(200) as i32 - 100),
            );
            let sock = sim_core::sock::Sock::tri_from(at, rng.next_bounded(4) as u8);
            let (cx, cz) = sim_core::build::anchor_cell(&frame, &sock);
            (
                PieceRec {
                    cx,
                    cz,
                    loc,
                    sock,
                    ..PieceRec::default()
                },
                frame,
            )
        } else {
            let (ox, oz) = (rng.next_bounded(1024) as u16, rng.next_bounded(1024) as u16);
            let (cx, cz) = (
                ox + rng.next_bounded(64) as u16,
                oz + rng.next_bounded(64) as u16,
            );
            let frame = Frame::new(
                (300 * ox as i32, 300 * oz as i32),
                rng.next_bounded(400) as i32 - 200,
                0,
            );
            (
                PieceRec {
                    cx,
                    cz,
                    loc,
                    sock: sim_core::sock::from_grid(ox, oz, cx, cz, loc).expect("a grid footprint"),
                    ..PieceRec::default()
                },
                frame,
            )
        };
        let rec = PieceRec {
            level,
            row,
            facing,
            id,
            bld,
            plate: PLATES[i],
            // The hp (v102) down the field from its top, off the index for
            // the plate's reason.
            hp: u16::MAX - i as u16 * 2047,
            ..rec
        };
        (rec, frame)
    });
    (true, recs)
}

/// A refusal carrying `sim_core::build::REFUSE_B_SUPPORT`.
pub fn event_build_refused() -> u8 {
    sim_core::build::REFUSE_B_SUPPORT as u8
}

/// A seven-row piece table whose first batch is exactly
/// `PIECE_DEFS_BATCH` rows of mixed shape/material/cost-count shapes.
pub fn event_piece_defs() -> BuildContent {
    /// (shape, material, hp, costs) — fixture shorthand.
    type Row = (u8, u8, u16, &'static [(u16, u16)]);
    let mut bc = BuildContent::EMPTY;
    bc.piece_count = 7;
    // The top of the percent's range (v102), so the field is not all zeros.
    bc.repair_pct = 100;
    let rows: [Row; 7] = [
        (sim_core::build::SHAPE_FOUNDATION, 0, 750, &[(0, 350)]),
        (sim_core::build::SHAPE_WALL, 1, 1750, &[(1, 350)]),
        (sim_core::build::SHAPE_DOORWAY, 2, 3000, &[(7, 160)]),
        // The window keeps this row's two costs: the 2-bit n_costs field
        // stays pinned at its top by the same row that now pins a
        // catalogue-v1 shape code.
        (sim_core::build::SHAPE_WINDOW, 0, 750, &[(0, 350), (4, 10)]),
        // The low wall pins the highest shape code (wire v71).
        (sim_core::build::SHAPE_TRI_FLOOR_FRAME, 1, 1750, &[(1, 200)]),
        // The max-everything row, and the one that pins the TOP of the
        // 2-bit material field: metal is 3 since twig v0, and a fixture
        // that never wrote a 3 would leave the widest rung ungated.
        (sim_core::build::SHAPE_ROOF, 3, 65_535, &[(65_535, 65_535)]),
        (sim_core::build::SHAPE_WALL, 0, 750, &[(0, 350)]),
    ];
    for (i, &(shape, material, hp, costs)) in rows.iter().enumerate() {
        let mut def = PieceDef {
            shape,
            material,
            hp,
            n_costs: costs.len() as u8,
            costs: [(0, 0); MAX_PIECE_COSTS],
        };
        def.costs[..costs.len()].copy_from_slice(costs);
        bc.pieces[i] = def;
    }
    bc
}

/// A deploy-place request: (row, cx, cz, level, loc) — a door into a
/// doorway on a cell's low-x edge.
///
/// The pose (wire v89) is three distinct, lopsided values — a negative
/// offset, a positive one and a yaw past the half turn — so a decoder that
/// swapped the offsets or read one at the wrong signedness cannot round-trip
/// it.
pub fn action_deploy() -> (u16, u16, u16, u8, u8, sim_core::footprint::Pose) {
    (
        9,
        341,
        682,
        0,
        sim_core::build::LOC_PLANE,
        sim_core::footprint::Pose {
            ox: -37,
            oz: 91,
            yaw: 201,
        },
    )
}

/// A feed of the hearth at (cx, cz, level).
pub fn action_feed() -> (u16, u16, u8) {
    (341, 682, 0)
}

/// Stock taken back out of a hearth (v101): (cx, cz, level, row), the last
/// row so the field's top bit is read.
pub fn action_take_stock() -> (u16, u16, u8, u8) {
    (341, 682, 2, (sim_core::limits::HEARTH_STOCK_ROWS - 1) as u8)
}

/// The deployable record behind the placed broadcast (owner/hp/uh are
/// sim-side and never cross — the fixture keeps their defaults). All
/// three door bits are set so the wire's newest ones are pinned at 1
/// somewhere, and set independently below so their order is pinned too.
pub fn event_deploy_placed() -> DeployRec {
    DeployRec {
        cx: 341,
        cz: 682,
        level: 1,
        loc: 6,
        pose: sim_core::footprint::Pose {
            ox: -37,
            oz: 91,
            yaw: 201,
        },
        row: 9,
        open: true,
        locked: true,
        has_lock: true,
        keyed: true,
        // `event_piece_placed`'s rule for the hp (v102).
        hp: 0x5AC3,
        // Every one of the skin's sixteen bits set somewhere (v143).
        skin: 0xA5C3,
        ..DeployRec::default()
    }
}

/// A full deploy-sync batch with the reset bit set.
///
/// `loc`'s `next_bounded(4)` **looks like `input_full`'s old button draw
/// and is not the same thing** (checked 2026-08-18, NOW.md §5c). The
/// deployable store lives on the plane and the two straight edges, so its
/// whole domain is `0..=LOC_EDGE_ZLO` — `loc_max(true)`, which
/// `encode_event_deploy_sync` enforces — and a wider draw would make this
/// fixture *unencodable*, not better covered. The field's own width is
/// four bits since v40 and its top two are pinned elsewhere:
/// `event_piece_sync` draws `next_bounded(10)`, the piece store's whole
/// domain including the diagonals. So the octet-shaped hole does not exist
/// here; every value either store can send appears in some fixture, and
/// `the_loc_fuzz_covers_each_stores_whole_domain` is what says so.
pub fn event_deploy_sync() -> (bool, [DeployRec; DEPLOY_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x0047_4154_4553, 19);
    // The loc walks the store's whole four-bit domain (wire v89: two edges
    // and fourteen body slots; v134: slot 13 an edge the grid cannot name),
    // so every value reaches the bytes.
    let recs = core::array::from_fn(|i| {
        let mut rec = DeployRec {
            cx: rng.next_bounded(1024) as u16,
            cz: rng.next_bounded(1024) as u16,
            level: rng.next_bounded(sim_core::limits::MAX_BUILD_SOCKETS as u32) as u8,
            loc: (i % 16) as u8,
            row: rng.next_bounded(16) as u8,
            open: rng.next_bounded(2) == 0,
            locked: rng.next_bounded(2) == 0,
            has_lock: rng.next_bounded(2) == 0,
            // Off the index, not `rng` (v102): `event_piece_sync`'s rule.
            hp: u16::MAX - i as u16 * 2731,
            // Off the index too (v120), so the draws above keep their order.
            keyed: i % 3 == 0,
            // And the skin (v143): some placed bare, some skinned.
            skin: if i % 4 == 0 { 0x5A3C ^ i as u16 } else { 0 },
            ..DeployRec::default()
        };
        // A body slot stands anywhere; an insert hangs at the centre.
        let pose = sim_core::footprint::Pose {
            ox: rng.next_bounded(256) as u8 as i8,
            oz: rng.next_bounded(256) as u8 as i8,
            yaw: rng.next_bounded(256) as u8,
        };
        if !sim_core::deploy::is_edge_loc(rec.loc) {
            rec.pose = pose;
        }
        rec
    });
    (true, recs)
}

/// A use request: the address of a door on a cell's low-x edge.
pub fn action_use() -> (u16, u16, u8, u8) {
    (341, 682, 0, sim_core::build::LOC_EDGE_XLO)
}

/// A lock request: the same address, setting a code. Both payload fields
/// are **nonzero** on purpose, and it is the same reason wire v8's single
/// bit was 1 — at 0 the frame is byte-identical to one whose encoder never
/// wrote the field at all (the padding absorbs the width), so a new C→S
/// field would cross the golden gate ungated. The op is `SET_CODE` rather
/// than the numerically larger `TAKE` because the code only *means*
/// something on an op that carries one, and a golden whose two fields are
/// mutually incoherent teaches a reader the wrong shape.
pub fn action_access() -> (u16, u16, u8, u8, u8, u16) {
    (
        341,
        682,
        0,
        sim_core::build::LOC_EDGE_XLO,
        sim_core::deploy::ACCESS_OP_SET_CODE,
        4207,
    )
}

/// A demolish request: `action_repair`'s address and its store bit, on
/// purpose — the two verbs address the same pair of stores the same way,
/// so a golden that used a different address would hide a divergence
/// between them rather than pin it. The bit is **1** (the deployable
/// half) for `action_lock`'s reason: at 0 the frame is byte-identical to
/// one whose encoder never wrote the field.
pub fn action_demolish() -> (bool, u16, u16, u8, u8) {
    (true, 341, 682, 0, sim_core::build::LOC_EDGE_XLO)
}

/// Hammer rotation at an oriented stair socket, with a nonzero storey.
pub fn action_rotate() -> (u16, u16, u8, u8) {
    (341, 682, 3, sim_core::build::LOC_RISER_XLO)
}

/// A crew op: the same cell, on the **body** rather than an edge, joining
/// a hearth's crew (hearth crew v1). Its own fixture beside the lock's
/// because the two halves of `ACT_ACCESS` differ in exactly the field a
/// byte-golden is blind to — the op picks which *store* the address means,
/// so a swap there encodes clean and acts on the wrong thing
/// (`reference/FINDINGS.md` §1's bug class, on our newest verb).
///
/// The code rides as `CODE_NONE`: a crew op carries no code, and pinning
/// the sentinel is what stops the encoder quietly sending a real one.
pub fn action_access_crew() -> (u16, u16, u8, u8, u8, u16) {
    (
        341,
        682,
        0,
        sim_core::build::LOC_PLANE,
        sim_core::deploy::ACCESS_OP_CREW_JOIN,
        sim_core::lock::CODE_NONE,
    )
}

/// An upgrade request: the same address again, climbing to metal. The
/// material is **nonzero** on purpose — at 0 the frame would be
/// byte-identical to one whose encoder never wrote the field (the padding
/// absorbs the width), so wire v9's only new C→S field would cross the
/// golden gate ungated. It reads 3 since twig v0 took code 0 and pushed
/// the ladder up, which is one of the two reasons v34's bytes moved.
pub fn action_upgrade() -> (u16, u16, u8, u8, u8) {
    (
        341,
        682,
        0,
        sim_core::build::LOC_EDGE_XLO,
        sim_core::build::MAT_METAL,
    )
}

/// A door announcement: the same address, now open, still locked and
/// still carrying its keypad — the state its owner sees after swinging
/// their own door. All three bits are **1** for `action_access`'s reason.
pub fn event_door() -> (u16, u16, u8, u8, bool, bool, bool, bool) {
    (
        341,
        682,
        0,
        sim_core::build::LOC_EDGE_XLO,
        true,
        true,
        true,
        true,
    )
}

/// A knock: the same door, and player 9 outside it. The knocker is
/// nonzero for `action_access`'s reason, and is deliberately *not* the
/// player id any other fixture uses, so a crossed `a`/`c` at the emit
/// site shows up as a changed golden rather than as a coincidence
/// (`reference/FINDINGS.md` §1).
pub fn event_knock() -> (u16, u16, u8, u8, u32) {
    (341, 682, 0, sim_core::build::LOC_EDGE_XLO, 9)
}

/// A grant: the same door, at full rights. `GRANT_FULL` is 2, so the
/// two-bit field is nonzero in both of its bits — the strongest form of
/// `action_access`'s rule for a field this narrow.
pub fn event_auth() -> (u16, u16, u8, u8, u8) {
    (
        341,
        682,
        0,
        sim_core::build::LOC_EDGE_XLO,
        sim_core::lock::GRANT_FULL,
    )
}

/// A chat line the sanitizer keeps whole: multi-byte UTF-8 (an em dash
/// and an apostrophe) and interior spaces, so the golden pins that the
/// wire carries bytes and not ASCII.
pub fn chat_line() -> ChatText {
    ChatText::sanitize("wall's at 4 — bring stone".as_bytes()).expect("a clean line")
}

/// The C→S frame: local channel (the default one a player speaks on).
pub fn chat() -> (ChatText, crate::Channel) {
    (chat_line(), crate::Channel::Local)
}

/// The S→C relay of that line, on the team channel (v108) from player 7:
/// the channel code with its high bit set.
pub fn event_chat() -> (u32, crate::Channel, ChatText) {
    (7, crate::Channel::Team, chat_line())
}

/// A caption (v138): the second piece of utterance 0xBEEF from player 7,
/// said out loud and translated from Spanish, so every field is non-zero.
pub fn event_caption() -> crate::Caption {
    crate::Caption {
        from: 7,
        line: 0xBEEF,
        voice: true,
        more: true,
        channel: crate::Channel::Global,
        lang: crate::lang_of("es").expect("a listed language"),
        text: chat_line(),
    }
}

/// The talker's last frame of a push (v113): the end flag set and a
/// payload of bytes no Opus packet would make, so the golden pins that the
/// wire carries the payload untouched.
pub fn voice_up() -> crate::VoiceFrame {
    crate::VoiceFrame::new(
        40_961,
        crate::VOICE_END,
        &[0xf8, 0xff, 0xfe, 0x00, 0x01, 0x80],
    )
    .expect("a frame")
}

/// That frame relayed from player 0x0102_0307 (generation 0x10203, slot 7).
pub fn voice() -> crate::VoiceFrame {
    let mut f = voice_up();
    f.from = 0x0102_0307;
    f
}

/// A blast heard from far off (v113): the kind that is not zero, an x near
/// the top of its field, a y under the bias's zero, so a narrowed field or a
/// dropped bias moves a byte.
pub fn event_report() -> (u8, u16, i16, u16) {
    (crate::REPORT_BLAST, 4_095, -12, 1_337)
}

/// A landed shot: 25 on another player, on the **head** (v58).
///
/// `Part::Head` and not the spear hit this used to be, because melee only
/// ever sends `Chest` and the rung is the new half of this fixture. Head
/// is the one of the three that neither failure mode can counterfeit: a
/// zeroed field reads as `Limb` (bits 0) and `world::hit_part`'s fallback
/// is `Chest` (bits 1), so a golden pinned on either would pass while the
/// part never travelled at all.
pub fn event_hit() -> (u32, Part, u16) {
    (4_242, Part::Head, 25)
}

/// The same blow from the other side (v57): the spear's 25, arriving from
/// sector 11 — west-north-west, a bearing that is on none of the four axes
/// and in none of the four quadrant seams, so a transposed sign or a
/// swapped quadrant in `bearing_sector` cannot land on it by accident.
/// To the head (v121), so the bit is set and a dropped one shows.
pub fn event_hurt() -> (u8, u16, bool) {
    (11, 25, true)
}

/// A health readout partway down the shipped 100-hp bar — three spear
/// hits taken, one left before the fourth ends it.
pub fn event_health() -> (u16, u16) {
    (25, 100)
}

/// A kill: victim and killer, both real ids, neither zero (a zero would
/// let a decoder's default pass for a value) — and, since v16, the three
/// fields the death screen is made of. `DEATH_BY_HAND` is deliberately
/// *not* the cause here: it is code 0, and a fixture that pinned the
/// default could not tell an encoder that dropped the field from one that
/// wrote it. `DEATH_BY_SALT` (2) is the top of the two-bit range, so the
/// same fixture also pins the width. The weapon is a real row and the
/// range is a real reach, both nonzero and different from each other and
/// from every other number in the tuple.
pub fn event_death() -> (u32, u32, u8, u16, u16, u32) {
    // `alive_s` past 16 bits (v113): a life of a day and change, so a
    // decoder that read the field narrower would not round-trip it.
    (4_242, 7, 2, 13, 187, 93_784)
}

/// The death screen said again (v116): a bullet from 41.3 m after a life of
/// an hour and change. Every field nonzero and none equal to `event_death`'s,
/// and the life present, so a decoder that skipped its bit cannot
/// round-trip it.
pub fn event_dead() -> (u32, u8, u16, u16, Option<u32>) {
    (
        9_001,
        sim_core::world::DEATH_BY_BULLET,
        21,
        4_130,
        Some(3_725),
    )
}

/// An achievement earned (v119): a set's line, both optionals present and
/// `done` and `total` different, so a dropped or transposed field moves a
/// byte. `set` is true for `event_respawn`'s reason: a one-bit field pinned
/// at its default is a fixture an encoder that never wrote it would pass.
pub fn event_achievement() -> crate::event::Achieved {
    let t = |s: &str| crate::ChatText::sanitize(s.as_bytes()).expect("fixture text");
    crate::event::Achieved {
        set: true,
        name: t("Collect 300 Metal Ore"),
        desc: Some(t("Collect 300 Metal Ore")),
        icon: Some(t("metal_ore")),
        done: 12,
        total: 40,
    }
}

/// A wheel bet (v123): red, the top colour, at the top stake, so a narrowed
/// field drops a bit.
pub fn action_wheel() -> (u8, u16) {
    (4, sim_core::casino::WHEEL_STAKE_MAX as u16)
}

/// A lever (v123): the last machine at the top multiplier.
pub fn action_slots() -> (u8, u8) {
    (3, sim_core::casino::SLOT_MULT_MAX)
}

/// A seat (v130): the last one, so a narrowed field drops a bit.
pub fn action_sit() -> u8 {
    (sim_core::town::SEATS.len() - 1) as u8
}

/// The wheel turns (v123): a round past 16 bits, the last segment.
pub fn event_wheel_spin() -> (u32, u8) {
    (0x0003_A1C5, 24)
}

/// A refused bet (v123): blue, the stake asked, the cap.
pub fn event_wheel_bet() -> (u8, u16, u8) {
    (2, 0x0061, sim_core::casino::REFUSE_CA_CAP as u8)
}

/// The wheel paid (v123): 12 staked, 132 back.
pub fn event_wheel_paid() -> (u32, u32) {
    (12, 132)
}

/// A spin (v123): machine 2 at ×3, three different reels, and a pay past 16
/// bits so a narrowed field moves a byte.
pub fn event_slots() -> (u8, u8, u8, u16, u32) {
    (
        2,
        3,
        0,
        sim_core::casino::pack_reels([15, 3, 9]) as u16,
        0x0001_3A07,
    )
}

/// Where you fell (v116): x and z different and x past 17 bits, so a
/// transposed pair or a narrowed field moves a byte.
pub fn event_death_mark() -> Option<(i32, i32)> {
    Some((0x0002_7A1C, 0x0000_C35B))
}

/// A shop press (v118): set row 5 (all three row bits) to 7 of item 0x4D for
/// 0x1234 junk, at a key with every byte distinct.
pub fn action_shop() -> (u32, sim_core::shop::ShopAct) {
    (
        0x1A2B_3C4D,
        sim_core::shop::ShopAct::Set {
            row: 5,
            item: 0x4D,
            lot: 7,
            price: 0x1234,
        },
    )
}

/// A turret's view (v146): editable, three listed ids that differ in every
/// byte, so a dropped or reordered id moves the fixture; (v147) keeping the
/// peace.
pub fn event_turret() -> crate::TurretView {
    let mut v = crate::TurretView {
        key: 0x0A0B_0C0D,
        may_edit: true,
        peacekeeper: true,
        n: 3,
        ..Default::default()
    };
    v.auth[..3].copy_from_slice(&[0x0102_0304, 0x1122_3344, 0xA1B2_C3D4]);
    v.gun = 0x0055;
    v.ammo = 0x0066;
    v.rounds = 0x0300;
    v.powered = true;
    v.power_in = 0x0A0B;
    v
}

/// A wire run (v150): every field distinct, its ports at their last values.
pub fn action_wire() -> (u32, u8, u32, u8) {
    (
        0x1122_3344,
        (sim_core::power::MAX_OUTS - 1) as u8,
        0x5566_7788,
        (sim_core::power::MAX_INS - 1) as u8,
    )
}

/// An agent's hello naming its commander (v154): a wallet with every byte
/// distinct.
pub fn hello_commander() -> Hello {
    let mut a = [0u8; crate::ADDRESS_BYTES];
    for (i, b) in a.iter_mut().enumerate() {
        *b = 0x40 + i as u8;
    }
    Hello {
        flags: crate::HELLO_AGENT | crate::HELLO_COMMANDER,
        target: crate::Address(a),
        ..hello()
    }
}

/// An agent's crew mark (v154): the agent and its commander, ids with bits
/// in both halves.
pub fn event_crew() -> (u32, u32) {
    ((0x0123 << 8) | 9, (0x0045 << 8) | 3)
}

/// A heal by another player (v157): the healer and the one healed, ids
/// with bits in both halves, and an item whose two bytes differ.
pub fn event_healed() -> (u32, u32, u16) {
    ((0x0067 << 8) | 5, (0x0103 << 8) | 11, 0x0129)
}

/// A sleeping bag given (v157): the giver, an id with every bit a player
/// id may hold high.
pub fn event_bag_given() -> u32 {
    sim_core::limits::MOB_ID_TAG - 1
}

/// Somebody else's ground (v159): the two bits differ, so a swap shows.
pub fn event_claim() -> (bool, bool) {
    (false, true)
}

/// A part's wires taken up (v150).
pub fn action_unwire() -> u32 {
    0x0A0B_0C0D
}

/// A wire laid, as the event tells it (v150).
pub fn event_wire() -> (u32, u32, u8, u8) {
    (0x0102_0304, 0x0506_0708, 2, 1)
}

/// A machine's view (v118): editable, two live rows apart (0 and 4) with
/// every field different, so a shifted row or a transposed field moves a
/// byte.
pub fn event_shop() -> crate::ShopView {
    let mut v = crate::ShopView {
        key: 0x0A0B_0C0D,
        coin: 0x0042,
        may_edit: true,
        ..Default::default()
    };
    v.rows[0] = crate::ShopRow {
        item: 0x11,
        lot: 3,
        price: 0x0105,
        have: 0x0208,
    };
    v.rows[4] = crate::ShopRow {
        item: 0x5E,
        lot: 0x0101,
        price: 0,
        have: 0xFFFF,
    };
    v
}

/// A refused buy (v118): row 3, 20 lots, funds (`REFUSE_SH_FUNDS`).
pub fn event_shop_result() -> (u32, u8, u8, u8, u8) {
    (
        0x7F00_00A1,
        sim_core::shop::SHOP_OP_BUY,
        3,
        sim_core::shop::SHOP_TIMES_MAX,
        sim_core::shop::REFUSE_SH_FUNDS as u8,
    )
}

/// A wake on the player's own bag. `true` and not `false` for the reason
/// the cause above is not zero: a one-bit field pinned at its default is a
/// fixture an encoder that never wrote the bit would still pass.
pub fn event_respawn() -> bool {
    true
}

/// The beach half of the choice — `false`, so the action fixture and the
/// event fixture pin opposite values of the two one-bit fields v16 adds
/// and neither can be satisfied by a stuck encoder.
pub fn action_respawn() -> bool {
    false
}

/// A meter pair partway down the shipped 100/100 ceilings, with food and
/// water at *different* values and both below their maxima — four distinct
/// numbers, so a codec that transposed a pair or echoed a ceiling could
/// not produce these bytes.
pub fn event_vitals() -> (u16, u16, u16, u16) {
    (62, 38, 100, 100)
}

/// An eat: a real item index out of a hotbar slot that is neither 0 nor
/// the last, so an off-by-one on either end shows.
pub fn event_consumed() -> (u16, u8) {
    (11, 3)
}

/// A refusal carrying `survival::REFUSE_C_FULL` — the nonzero reason the
/// codec insists on.
pub fn event_consume_refused() -> u8 {
    2
}

/// The eat verb aimed at a backpack slot rather than the belt, so the
/// five-bit width is exercised past the six hotbar slots.
pub fn action_consume() -> u8 {
    19
}

/// A death backpack standing in the island interior, in the same quanta
/// an entity's position uses. Nonzero on every axis and a nonzero id: a
/// zero anywhere would let a decoder's default pass for a value.
pub fn event_bag_dropped() -> WireBag {
    WireBag {
        id: 9_001,
        qx: 34_133,
        qy: 512,
        qz: 22_050,
        // A wolf's carcass (v84): nonzero, and not the pig's 1, so a kind
        // read off by one bit cannot pass.
        kind: 2,
    }
}

/// A full standing-bag batch: `BAG_SYNC_BATCH` bags spread across the
/// island, `reset` set — the shape a join walk's first message takes,
/// and the widest this subtype gets.
pub fn event_bag_sync() -> (bool, [WireBag; BAG_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x0042_4147_5359, 21);
    let mut recs = [WireBag::default(); BAG_SYNC_BATCH];
    for (i, r) in recs.iter_mut().enumerate() {
        *r = WireBag {
            id: 500 + i as u32,
            qx: 10_000 + rng.next_bounded(50_000) as i32,
            qy: -1_200 + rng.next_bounded(7_000) as i32,
            qz: 10_000 + rng.next_bounded(50_000) as i32,
            // Every look in turn, drawn from no `rng` call so no later
            // field reshuffles: pack, pig, wolf.
            kind: (i % 3) as u8,
        };
    }
    (true, recs)
}

/// A full loose-stack batch: `GITEM_SYNC_BATCH` stacks spread across the
/// island with `reset` set — the shape a join walk's first message takes,
/// and the widest this subtype gets (ground items v0, wire v65).
///
/// The item ids and counts are **drawn** rather than constant, and both
/// matter: a fixture where every stack held one of item 1 would pin the
/// layout and be blind to the two fields transposed, which is the
/// positional-payload trap this whole file is built against. `count`
/// reaches past a byte on purpose — 1,000 is a real stack of wood — so a
/// field narrowed to 8 bits would redden here rather than in play.
pub fn event_gitem_sync() -> (bool, [WireGItem; GITEM_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x0047_4954_454D, 23);
    let mut recs = [WireGItem::default(); GITEM_SYNC_BATCH];
    for (i, r) in recs.iter_mut().enumerate() {
        *r = WireGItem {
            id: 7_000 + i as u32,
            qx: 10_000 + rng.next_bounded(50_000) as i32,
            qy: -1_200 + rng.next_bounded(7_000) as i32,
            qz: 10_000 + rng.next_bounded(50_000) as i32,
            item: 1 + rng.next_bounded(MAX_ITEM_DEFS as u32 - 1) as u16,
            count: 1 + rng.next_bounded(1_000) as u16,
            // Every third one is an arrow stuck where it went in (v94),
            // its direction drawn so the three bytes cannot transpose
            // unseen; the rest lie on the ground and cost one bit.
            dir: if i % 3 == 0 {
                [
                    (rng.next_bounded(255) as i32 - 127) as i8,
                    -(1 + rng.next_bounded(127) as i32) as i8,
                    127,
                ]
            } else {
                [0; 3]
            },
            // Every fourth carries a condition (v102), past a byte so a
            // narrowed field reddens; two of them (0 and 12) are stuck too,
            // so the two optional fields are seen side by side.
            cond: if i % 4 == 0 {
                256 + rng.next_bounded(60_000) as u16
            } else {
                0
            },
            // Every fifth from the third wears a skin (v102), past a byte
            // too; record 12 is stuck, conditioned and skinned, so all
            // three optional fields are seen side by side.
            skin: if i % 5 == 2 {
                256 + rng.next_bounded(60_000) as u16
            } else {
                0
            },
            // Every third from the second is still flying (v114): never a
            // stuck one, every offset drawn across its sign so a lost sign
            // or two transposed axes redden; record 7 also wears a skin.
            toss: if i % 3 == 1 {
                Some(WireToss {
                    born_lo: rng.next_bounded(256) as u8,
                    from: [
                        (rng.next_bounded(1_023) as i32 - 511) as i16,
                        (rng.next_bounded(4_095) as i32 - 2_047) as i16,
                        (rng.next_bounded(1_023) as i32 - 511) as i16,
                    ],
                })
            } else {
                None
            },
        };
    }
    (true, recs)
}

/// A fire: a point below datum (a riverbank), x and z far apart so a swap
/// reddens, and a deadline past 16 bits.
pub fn event_fire() -> (i32, i32, i32, u32) {
    (0x0000_9C41, -207, 0x0000_3A17, 0x0012_D687)
}

/// Which arrow a bow looses: two item ids in two 16-bit fields, distinct
/// so a swap reddens.
pub fn event_ammo() -> (u16, u16) {
    (3, 260)
}

/// The attach verb (v144) on the pack's last slot.
pub fn action_attach() -> u8 {
    (sim_core::limits::INV_SLOTS - 1) as u8
}

/// The bench repair (v157) on the pack's last slot.
pub fn action_repair_item() -> u8 {
    (sim_core::limits::INV_SLOTS - 1) as u8
}

/// The bag give (v157): `(cx, cz, level, target)` at the grid's far
/// corner and top storey, to a receiver whose id has its top bit set, so
/// every field is filled to its width.
pub fn action_bag_give() -> (u16, u16, u8, u32) {
    (
        (sim_core::limits::MAX_BUILD_COORD - 1) as u16,
        (sim_core::limits::MAX_BUILD_COORD - 2) as u16,
        (sim_core::limits::MAX_BUILD_SOCKETS - 1) as u8,
        0x8000_0403,
    )
}

/// A full set of map marks (v157): the island's far corner and its origin,
/// the last colour and picture, a label of every length up to the longest,
/// and the printable range's two ends inside them.
pub fn action_pins() -> crate::PinSet {
    let labels = ["", "~", "RAID ME", "!", "LOOT~HERE!"];
    let mut set = crate::PinSet::NONE;
    for (i, label) in labels.iter().enumerate() {
        let i = i as u16;
        let pin = crate::WirePin::new(
            crate::PIN_POS_MAX_M - i,
            i * 811,
            (crate::PIN_COLOURS - 1).min(i as u8 + 1),
            i as u8 % crate::PIN_ICONS,
            label,
        )
        .expect("a golden label is a label");
        set.push(pin);
    }
    set
}

/// [`action_pins`]' set relayed from a teammate with bits in both halves
/// of their id.
pub fn event_team_pins() -> (u32, crate::PinSet) {
    ((0x0089 << 8) | 6, action_pins())
}

/// The detach verb (v144) on the last attachment bit.
pub fn action_detach() -> u8 {
    (sim_core::limits::MAX_MODS - 1) as u8
}

/// A full batch of arrows in bodies with `reset` set: players and animals
/// (the high bit), every offset and direction drawn — negative ones too,
/// so a sign lost on either axis reddens here.
pub fn event_lodged_sync() -> (bool, [WireLodged; LODGED_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x004C_4F44_4745, 24);
    let mut recs = [WireLodged::default(); LODGED_SYNC_BATCH];
    for (i, r) in recs.iter_mut().enumerate() {
        let mut d = || rng.next_bounded(255) as i32 - 127;
        let dir = [d() as i8, d() as i8, 127];
        let mut o = || rng.next_bounded(400) as i32 - 200;
        *r = WireLodged {
            host: if i % 4 == 0 {
                sim_core::mob::mob_id(i)
            } else {
                300 + i as u32
            },
            item: 1 + (i as u16 * 37) % (MAX_ITEM_DEFS as u16 - 1),
            off: [o() as i16, 40 + o() as i16, o() as i16],
            dir,
        };
    }
    (true, recs)
}

/// A bag that someone else emptied before you got there — the reason
/// that is not "it timed out", so the fixture pins the field that tells
/// them apart.
pub fn event_bag_removed() -> (u32, u8) {
    (9_001, sim_core::backpack::BAG_GONE_EMPTIED as u8)
}

/// A raid swing landing on a wall that is still standing. Two fixtures,
/// one per store, because the row field is a different width in each
/// (`PIECE_ROW_BITS` vs `DEPLOY_ROW_BITS`) — a single-store fixture would
/// pin only half the layout. Every field is nonzero and distinct: a zero
/// or a repeat anywhere would let a decoder reading the wrong field pass.
/// `(deploy, cx, cz, level, loc, row, damage, left)`.
pub fn event_struct_hit_piece() -> (bool, u16, u16, u8, u8, u8, u16, u16) {
    (
        false,
        341,
        347,
        3,
        sim_core::build::LOC_EDGE_ZLO,
        7,
        4,
        1_746,
    )
}

pub fn event_struct_hit_deploy() -> (bool, u16, u16, u8, u8, u8, u16, u16) {
    (true, 512, 128, 1, sim_core::build::LOC_EDGE_XLO, 5, 3, 197)
}

/// A refusal carrying `sim_core::deploy::REFUSE_D_CLAIM`.
pub fn event_deploy_refused() -> u8 {
    sim_core::deploy::REFUSE_D_CLAIM as u8
}

/// The deploy-def table (the sim's probe fixture is already the mixed
/// shape the drip needs: four archetypes over four placements).
pub fn event_deploy_defs() -> DeployContent {
    let mut dc = DeployContent::probe_fixture();
    for (row, arch, matter) in [
        (
            3,
            sim_core::deploy::ARCH_WINDOW_GLASS,
            sim_core::deploy::MATTER_STONE,
        ),
        (
            4,
            sim_core::deploy::ARCH_WINDOW_SHUTTER,
            sim_core::deploy::MATTER_WOOD,
        ),
    ] {
        dc.defs[row] = sim_core::deploy::DeployDef {
            arch,
            placement: sim_core::deploy::PLACE_WINDOW,
            hp: 350 + row as u16,
            matter,
            item: 30 + row as u16,
            ..sim_core::deploy::DeployDef::INERT
        };
    }
    dc.def_count = 5;
    dc
}

/// The fire's warmth reach the deploy-def golden carries (wire v102):
/// the shipped 4.5 m, so the field is neither zero nor all ones.
pub fn event_deploy_defs_heat_cm() -> u16 {
    450
}

/// The removed-piece address: (cx, cz, level, loc).
pub fn event_removed() -> (u16, u16, u8, u8) {
    (341, 682, 0, sim_core::build::LOC_EDGE_ZLO)
}

/// A feed ack: hearth address + three stock rows, each with its bill —
/// one row short of its own bill (protected for no period), one with none
/// billed, one covered for days, so every reading `upkeep::lasts` makes
/// crosses the wire.
pub fn event_stock() -> (u16, u16, u8, [(u16, u32, u32); 3]) {
    (
        341,
        682,
        0,
        [(44, 1_900, 2_345), (38, 0, 0), (25, 123_456, 17)],
    )
}

/// The worst-case shape (DESIGN.md §12 `test_snapshot_budget` at the
/// protocol layer): a zero-state snapshot at the interest-set cap, every
/// record absolute and every body moving, so nothing is elided. This must
/// fit `DATAGRAM_BUDGET_BYTES` — the budget test asserts it.
pub fn snapshot_cap() -> SnapshotCase {
    let mut rng = Pcg32::new(0x0047_4154_4553, 14);
    let mut entities = [EntityState::default(); MAX_SNAPSHOT_ENTITIES];
    for (i, slot) in entities.iter_mut().enumerate() {
        let mut e = rng_entity(&mut rng, 1_000 + i as u32);
        if e.qvy == 0 {
            e.qvy = -1; // keep every velocity on the wire
        }
        // **The held field's low code points, once each.**
        // `MAX_SNAPSHOT_ENTITIES` is 64 and `MAX_ITEM_DEFS` 160, so this
        // walks 0..=63 across the 64 records and the sentinel is pinned
        // by the two fixtures above. It costs nothing in bytes — an
        // absolute record spends `HELD_BITS` whatever the value is — and
        // it means a decoder that mis-shifted this field by a bit lands
        // on a different id in 63 records rather than passing on a zero.
        e.held = Some((i % MAX_ITEM_DEFS) as u16);
        e.lit = i % 3 == 0;
        *slot = e;
    }
    SnapshotCase {
        header: SnapshotHeader {
            tick: 0xFFFF_FFFF,
            baseline_age: 0,
            last_executed_seq: 0xFFFF,
            nudge: Nudge::Slower,
            // The cap case pins the other rail: a saturated depth gauge.
            buffered_depth: 15,
            repeat_count: 1,
        },
        removed: &[],
        baseline: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
        baseline_len: 0,
        entities,
        entity_len: MAX_SNAPSHOT_ENTITIES,
    }
}

/// The repair request: `action_use`'s address, deliberately — the two
/// verbs address a structure the same way, so a fixture that differed
/// would prove only that two constants differ. `loc` is an edge rather
/// than 0 so a dropped `loc` field cannot pass as a zero.
///
/// Two fixtures, one per store, for `event_struct_hit_*`'s reason: the
/// leading bit is the whole point of v21 and a single-store fixture would
/// pin only one of its two values. The deploy one carries a different
/// address as well, so a decoder that read the bit but then took the
/// wrong branch cannot land on the same bytes.
/// `(deploy, cx, cz, level, loc)`.
pub fn action_repair_piece() -> (bool, u16, u16, u8, u8) {
    (false, 341, 682, 2, sim_core::build::LOC_EDGE_ZLO)
}

pub fn action_repair_deploy() -> (bool, u16, u16, u8, u8) {
    (true, 512, 128, 1, sim_core::build::LOC_EDGE_XLO)
}

/// A repair landing: the address, what the payment bought back, and where
/// the structure now stands.
///
/// `healed` and `hp` are different, both nonzero, and `healed < hp` — the
/// three things a transposed or dropped pair could not survive. `row` is
/// nonzero for the same reason `action_access`'s bit is 1: a zero there is
/// byte-identical to a field the encoder never wrote.
///
/// Two fixtures again, and here the bit also *sizes* the row field
/// (`PIECE_ROW_BITS` vs `DEPLOY_ROW_BITS`), so the deploy row is chosen
/// inside four bits — a row of 4 would encode identically at both widths
/// and prove nothing about the branch.
/// `(deploy, cx, cz, level, loc, row, healed, hp)`.
pub fn event_piece_repaired_piece() -> (bool, u16, u16, u8, u8, u8, u16, u16) {
    (
        false,
        341,
        682,
        2,
        sim_core::build::LOC_EDGE_ZLO,
        200,
        610,
        1750,
    )
}

pub fn event_piece_repaired_deploy() -> (bool, u16, u16, u8, u8, u8, u16, u16) {
    (true, 512, 128, 1, sim_core::build::LOC_EDGE_XLO, 11, 37, 60)
}

/// The plant request. `action_repair_*`'s layout to the bit, which is
/// exactly why these addresses are **different** from the repair
/// fixtures': the two encoders write identical field sequences and differ
/// only in the subtype, so sharing an address would let a decoder arm
/// wired to the wrong verb produce bytes that still matched. Two fixtures,
/// one per store value, for `action_repair_*`'s reason.
/// `(deploy, cx, cz, level, loc)`.
pub fn action_throw_piece() -> (bool, u16, u16, u8, u8) {
    (false, 733, 91, 5, sim_core::build::LOC_RISER)
}

pub fn action_throw_deploy() -> (bool, u16, u16, u8, u8) {
    (true, 64, 900, 3, sim_core::build::LOC_PLANE)
}

/// A fuse burning at an address: the address, and how long is left.
///
/// `fuse` is nonzero (a zero is refused at both ends) and is deliberately
/// not a round number of seconds at any plausible tick rate, so a fixture
/// that had quietly become "seconds" rather than "ticks" would not still
/// look right. `row` is nonzero for `event_piece_repaired_*`'s reason, and
/// the deploy row is again chosen inside four bits so the width the store
/// bit selects is actually pinned.
/// `(deploy, cx, cz, level, loc, row, fuse)`.
pub fn event_charge_placed_piece() -> (bool, u16, u16, u8, u8, u8, u16) {
    (false, 733, 91, 5, sim_core::build::LOC_RISER, 173, 307)
}

pub fn event_charge_placed_deploy() -> (bool, u16, u16, u8, u8, u8, u16) {
    (true, 64, 900, 3, sim_core::build::LOC_PLANE, 9, 44)
}

/// An oven announcement: the same body address a deployable sync uses, lit
/// by a hand — and the same address gone out with **no** hand, which is
/// what a fire that ran dry looks like on the wire. Two fixtures because
/// the actor is the field that separates them and a single one would pin
/// only half of it.
///
/// `(cx, cz, level, lit, by)`.
/// The slot (wire v89) is 5, distinct from the level beside it so a swap
/// of the two shows.
/// A ripe pumpkin in bed spot 4 (wire v135): every field nonzero and
/// distinct from its neighbours, the genome GGYHWX, dry, at band 8.
pub fn event_plant() -> WirePlant {
    WirePlant {
        id: 0x0102_0304,
        look: sim_core::farm::LOOK_PUMPKIN,
        stage: sim_core::farm::STAGE_RIPE,
        spot: 4,
        genes: 2 + 2 * 5 + 3 * 25 + 4 * 125 + 625,
        band: 8,
        dry: true,
        qx: 123_457,
        qy: -1_203,
        qz: 98_765,
    }
}

/// Plant 0x0BAD_F00D withered away (wire v135).
pub fn event_plant_gone() -> (u32, u8) {
    (0x0BAD_F00D, sim_core::farm::GONE_WITHERED)
}

/// A full plant-sync batch with the reset bit set: every look, stage and
/// bed spot, the ground spot, both dry states and the band's ends.
pub fn event_plant_sync() -> (bool, [WirePlant; PLANT_SYNC_BATCH]) {
    let mut rng = Pcg32::new(0x0050_4C41_4E54, 23);
    let recs = core::array::from_fn(|i| WirePlant {
        id: 1 + i as u32 * 7_919,
        look: (i % sim_core::farm::LOOK_COUNT as usize) as u8,
        stage: (i % 8) as u8,
        spot: if i % 7 == 6 {
            sim_core::farm::SPOT_GROUND
        } else {
            (i % 6) as u8
        },
        genes: rng.next_bounded(sim_core::farm::GENOME_VALUES) as u16,
        band: (i % 11) as u8,
        dry: i % 2 == 1,
        qx: rng.next_bounded(1 << 18) as i32,
        qy: rng.next_bounded(1 << 14) as i32 - 2048,
        qz: rng.next_bounded(1 << 18) as i32,
    });
    (true, recs)
}

/// Plant from inventory slot 13 into bed spot 5 of the planter at box key
/// 0x0012_3456 (wire v135).
pub fn action_plant_bed() -> (u8, PlantTarget) {
    (
        13,
        PlantTarget::Bed {
            host: 0x0012_3456,
            spot: 5,
        },
    )
}

/// Plant from slot 29 on the ground at (200_001, 3) (wire v135).
pub fn action_plant_ground() -> (u8, PlantTarget) {
    (29, PlantTarget::Ground { qx: 200_001, qz: 3 })
}

/// Water plant 0x00C0_FFEE (wire v135): `TEND_WATER`, the widest verb.
pub fn action_tend() -> (u32, u8) {
    (0x00C0_FFEE, sim_core::farm::TEND_WATER)
}

pub fn event_oven_lit() -> (u16, u16, u8, u8, bool, u32) {
    (64, 900, 3, 5, true, 0x0000_1F07)
}

pub fn event_oven_out() -> (u16, u16, u8, u8, bool, u32) {
    (64, 900, 3, 5, false, 0)
}

/// An arrow leaving a bow (wire v33): shooter, yaw, pitch, speed, drop.
///
/// **Every field is a distinct value and none is a round number**, which
/// is the positional-payload rule (`reference/FINDINGS.md` §1) applied to
/// a message with two pairs of same-typed neighbours. `yaw`/`pitch` and
/// `speed`/`drop` are each two integers side by side, so a fixture that
/// used 0 for the pitch or shared a value between the pair would encode
/// identically under a transposition and the golden would bless the swap.
/// The yaw also deliberately exceeds a byte, so a decoder that read it at
/// the pitch's width would truncate visibly rather than plausibly.
pub fn event_shot() -> (u32, u16, u8, u16, u16) {
    (0x0000_2B17, 41_234, 203, 1_333, 22)
}

/// Where an arrow stopped (wire v44): x, y, z in the entity lane's quanta
/// and a `ranged::SURF_*`.
///
/// **Three same-typed neighbours, so the positional rule bites hardest
/// here** (`reference/FINDINGS.md` §1, and it is the trap `event_roles.rs`
/// exists for on the sim side). `qx` and `qz` are the pair a transposition
/// would silently swap, so they differ in both halves and neither is a
/// round number; `qy` is **negative**, which is this fixture's real job —
/// it is the only signed field on the event lane, it rides a bias, and a
/// decoder that forgot either would produce a plausible positive altitude
/// rather than a visibly wrong one. −312 is 3.12 m under datum: a shot
/// into a riverbed, well inside the window and nowhere near its edge, so
/// the fixture proves the bias rather than the clamp.
///
/// `surf` is `SURF_WORLD` — the middle of the three, so a decoder that
/// read the field one bit narrow or wide lands on a different live kind
/// instead of on a value the refusal would have caught for free.
pub fn event_impact() -> (i32, i32, i32, u8, u8) {
    (
        0x0000_A179,
        -312,
        0x0000_58A3,
        1,
        sim_core::ranged::IMPACT_MELEE,
    )
}

/// The swinger of the broadcast swing fact (wire v47).
///
/// Distinguishable in **both** 16-bit halves and in all four bytes, and
/// neither zero nor a small index: a field read one bit narrow or wide, or
/// a decoder that swapped the halves, cannot coincide with the right
/// answer. The same reasoning `event_shot`'s shooter is picked under —
/// this lane's failures are positional, not arithmetic.
pub fn event_swing() -> u32 {
    0x5A3C_91E7
}

/// A howl from roster slot 37 — a tagged id, so the fixture carries the
/// tag bit the decoder insists on.
pub fn event_howl() -> u32 {
    sim_core::limits::MOB_ID_TAG | 37
}

/// The skin catalog (wire v77): three rows — one unpriced, one in ELO, one
/// in ORBS — so the coin field and the optional price are each pinned in
/// every state. The drip sends all three in one batch.
pub fn event_skins() -> SkinCatalog {
    let mut c = SkinCatalog::EMPTY;
    let rows = [
        (
            b"Obsidian Rock".as_slice(),
            1u16,
            7u16,
            [70u8, 62, 84],
            0u8,
            0u32,
        ),
        (b"Ember Hatchet".as_slice(), 2, 12, [214, 118, 70], 1, 350),
        (
            b"Gilded Revolver".as_slice(),
            0x0A61,
            40,
            [232, 192, 96],
            2,
            9,
        ),
    ];
    for (i, (name, catalog, covers, tint, coin, price)) in rows.into_iter().enumerate() {
        c.set(
            i,
            name,
            SkinRow {
                catalog,
                covers,
                tint,
                coin,
                price,
                // The second row painted (v110), so the hash's bits and
                // the flag before them are in the golden too.
                texture: if i == 1 {
                    [0xC0, 0xFF, 0xEE, 0x00, 0x5E, 0xED, 0x00, 0x01]
                } else {
                    [0; 8]
                },
                // The third an unlock (v128), so its bit is in the golden.
                unlock: i == 2,
            },
        )
        .expect("a legal row");
    }
    c.count = 3;
    c
}

/// The owner's set (wire v77): bits in the first word, across the word
/// boundary and in the last word, so a codec that wrote the halves of a
/// word, or the words, in the wrong order cannot pass.
pub fn event_skins_owned() -> sim_core::skin::SkinSet {
    let mut s = sim_core::skin::SkinSet::EMPTY;
    for row in [0, 5, 63, 64, 130, 255] {
        s.insert(row);
    }
    s
}

/// Three offers at two vendors (wire v86): a buy and a sell at vendor 0,
/// which carries its name on its first row only, and a buy at vendor 5.
pub fn event_vend_offers() -> (sim_core::vend::VendContent, [&'static [u8]; 6]) {
    let mut vc = sim_core::vend::VendContent::EMPTY;
    vc.offers[0] = sim_core::vend::VendOffer {
        vendor: 0,
        pay: 17,
        pay_n: 3,
        get: 42,
        get_n: 500,
        unlock: 0,
    };
    vc.offers[1] = sim_core::vend::VendOffer {
        vendor: 0,
        pay: 8,
        pay_n: 1000,
        get: 17,
        get_n: 4,
        unlock: 0,
    };
    vc.offers[2] = sim_core::vend::VendOffer {
        vendor: 5,
        pay: 17,
        pay_n: 200,
        get: 55,
        get_n: 1,
        unlock: 32,
    };
    vc.count = 3;
    (vc, [b"RATIONS", b"", b"", b"", b"", b"ARMS"])
}

/// A trade of offer 9, twenty times over.
pub fn event_vend() -> (u8, u8) {
    (9, 20)
}

/// Offer 41 refused for want of funds.
pub fn event_vend_refused() -> (u8, u8) {
    (sim_core::vend::REFUSE_V_FUNDS as u8, 41)
}

/// Trade offer 37 five times.
pub fn action_vend() -> (u8, u8) {
    (37, 5)
}

/// Hostile until tick 0xDEAD_BEEF.
pub fn event_hostile() -> u32 {
    0xDEAD_BEEF
}

/// The third sentry locks on to player 0x0102_0304.
pub fn event_sentry_lock() -> (u32, u32) {
    (
        sim_core::mob::mob_id(sim_core::sentry::SENTRY_SLOT0 + 2),
        0x0102_0304,
    )
}

/// Player 0x0102_0304 ate item 7.
pub fn event_heard() -> (u32, u8, u16) {
    (0x0102_0304, crate::DEED_MEAL, 7)
}

/// The town's respawn point is free again at tick 0x00C0_FFEE.
pub fn event_gate_spawn() -> u32 {
    0x00C0_FFEE
}

/// The green and red doors open, the blue shut.
pub fn event_card_doors() -> u8 {
    0b1101
}

/// A swipe at the red door without its card.
pub fn event_swipe_refused() -> (u8, u8) {
    (sim_core::monument::REFUSE_S_CARD as u8, 2)
}

/// Swipe at the blue door.
pub fn action_swipe() -> u8 {
    1
}

/// Wake on the bag at cell (300, 211), level 2 (wire v97).
pub fn action_respawn_at() -> (u16, u16, u8) {
    (300, 211, 2)
}

/// Player 0x0100_0007 in a bone helmet (item 41), a hide poncho (item
/// 40) (wire v98) and boots (item 42, wire v123), the poncho skinned
/// (catalog id 0x0B72, wire v102) and the rest plain, so both shapes of a
/// slot are pinned. Pants (item 43) and a bandana (item 44) since clothing
/// v1 (wire v130); the hands and the shirt empty.
#[allow(clippy::type_complexity)]
pub fn event_worn() -> (
    u32,
    [u16; sim_core::limits::WEAR_SLOTS],
    [u16; sim_core::limits::WEAR_SLOTS],
) {
    use sim_core::gather::NO_ITEM;
    (
        0x0100_0007,
        [41, 40, 42, 43, NO_ITEM, NO_ITEM, 44],
        [0, 0x0B72, 0, 0, 0, 0, 0],
    )
}

/// Inject inventory slot 6 into downed player 0x0100_0009 (wire v99).
pub fn action_treat() -> (u8, u32) {
    (6, 0x0100_0009)
}

/// Hand 37 of inventory slot 4 to player 0x0100_000B (wire v102).
pub fn action_give() -> (u8, u16, u32) {
    (4, 37, 0x0100_000B)
}

/// Drop 250 of inventory slot 9 (wire v97).
pub fn action_drop() -> (u8, u16) {
    (9, 250)
}

/// Pick the bush at cell (130, 77) (wire v91).
pub fn action_pick() -> u32 {
    sim_core::gather::cell_key(130, 77)
}

/// Put catalog id 0x0B72 on the item in slot 17 (wire v77).
pub fn action_reskin() -> (u8, u16) {
    (17, 0x0B72)
}

/// Opening a **world container** (wire v37) — the fourth kind, and the
/// first whose open reaches the sim rather than only the subscription.
///
/// The handle is a real `gather::cell_key(147, 92)` — `cx << 16 | cz` on
/// a 256×256 grid — and both halves are chosen to be distinguishable from
/// each other and from every other handle in this file: a `cell_key`
/// whose two 8-bit cells were transposed, or read at the wrong width,
/// moves bytes here. It is deliberately unlike `action_container`'s
/// `box_key`, which packs three fields into the same 32 bits; two
/// different packings sharing a constant is how a decoder that used the
/// wrong one would still pass.
pub fn action_container_world() -> (u8, u32) {
    (3, 0x0093_005C)
}

/// Taking something **out of** a world container (wire v37).
///
/// Withdrawal rather than deposit, so the direction that actually matters
/// for a crate is the one pinned — and the reverse of `action_move_box`'s
/// deposit, so a copy-paste between the two shows as drifted bytes. The
/// handle is a third distinct `cell_key`, `(31, 208)`, for the reason
/// `action_move_box` gives about sharing a constant.
///
/// The source slot is 23: inside `INV_SLOTS` and past a small box, which
/// a world container accepts, so a decoder that resolved kind 3's width
/// against a narrower kind's would refuse this fixture rather than quietly
/// narrow the container.
pub fn action_move_world() -> (u32, u8, u8, u8, u8, u16) {
    (0x001F_00D0, 3, 23, 0, 4, 9)
}

/// A world container's contents arriving as an opening `reset`
/// (wire v37) — the shape a crate always sends first, since the roll is
/// what the open produced and the client has nothing to diff against.
///
/// `reset` is true here where `event_cont_sync`'s is false, so the fourth
/// kind is pinned in the state the third one is not. The slot indices
/// again reach up to 29 — the last addressable slot
/// of the widest container — because the ceiling is exactly what a
/// per-kind width check gets wrong.
pub fn event_cont_sync_world() -> (u8, u32, bool, [InvSlot; 3]) {
    (
        3,
        0x0093_005C,
        true,
        [
            InvSlot {
                slot: 0,
                stack: ItemStack {
                    item: 19,
                    count: 64,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 14,
                stack: ItemStack {
                    item: 7,
                    count: 2,
                    cond: 12_345,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 29,
                stack: ItemStack {
                    item: 44,
                    count: 11,
                    cond: 40_000,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
        ],
    )
}

// ---------------------------------------------------------------------
// Research (wire v32), pinned at v37 — five versions late.
//
// `ACT_RESEARCH`, `SUB_RESEARCH`, `SUB_RESEARCH_REFUSED` and `SUB_KNOWN`
// all landed in v32 and crossed v33–v37 with **no fixture**, so the only
// thing asserting their bytes was the absence of a complaint. That is the
// same shape `action_move_box`'s doc records for the third container kind
// and the same shape twice more in the research lane itself (a bake with
// no caller, then three encoders with no `decode_event` arm) — a verb
// proven correct in the sim and unchecked on the wire. Pinning them does
// not move a byte, so no `PROTO_VER` bump is owed: these are the bytes
// v32 through v37 already sent. `every_encoder_has_a_golden` is the gate
// that makes the next one impossible to forget.

/// Learning at a table: the inventory slot holding the sample.
///
/// `23` rather than a small index — it is `0b10111`, so it fills all five
/// of `ACTION_SLOT_BITS` and a field narrowed to four would truncate it to
/// `7` instead of staying plausible. Under `INV_SLOTS` (30) and clear of
/// both ends.
pub fn action_research() -> u8 {
    23
}

// `event_research`, `event_research_refused` and `event_known` were
// declared a second time here by the local branch that pinned this lane on
// 2026-08-15. The integrated branch declares all three above (with the same
// intent and its own reasoning), so the duplicates are gone and the
// survivors are the ones `FIXTURES` names. `action_research` above has no
// counterpart there and stays: it is the fifth encoder of this lane, and
// `every_encoder_has_a_golden` is why it may not quietly lose its bytes.

/// Opening the **wear** container (wire v51, armor v1).
///
/// Kind 4 with handle **zero**, and the zero is the fixture's whole
/// point: `CONT_WEAR` is an own container (`inventory::is_own`), so
/// unlike the box and the crate above it there is no address to name —
/// the body is wherever the sender is. Every other container fixture in
/// this file carries a deliberately distinctive handle so a transposition
/// moves bytes; this one carries the absence of a handle, which is the
/// thing a decoder that treated kind 4 as ground would get wrong first.
///
/// Note what this pins about the *encoder's* one handle rule: it refuses
/// a nonzero handle on `CONT_SELF` only, so kind 4 is legal here purely
/// because it is a kind and not because anything special-cases it.
pub fn action_container_wear() -> (u8, u32) {
    (4, 0)
}

/// **Putting armor on** (wire v51) — the verb equipment actually is.
///
/// `CONT_SELF` slot 19 → `CONT_WEAR` slot 1, one piece. There is no
/// `ACT_EQUIP` to pin because there is no `ACT_EQUIP`: these are the
/// bytes that make a body wear something, and they are `ACT_MOVE`'s
/// (`reference/ARMOR.md` §9.2).
///
/// The count is **1 and honestly 1** — a wear slot holds one piece and
/// `stack_max` says so — rather than a number picked to differ from
/// everything else the way `action_move`'s 42 is. So the transposition
/// defence here rests on the other three fields instead, and they carry
/// it: the kinds differ (0 → 4, the two ends of the widened field), the
/// slots differ and are far apart (19 → 1), and swapping either
/// `(kind, slot)` pair for the other yields `(4, 1, 0, 19)`, which is
/// different bytes. The handle is zero for the reason above.
///
/// Slot 19 is also past `WEAR_SLOTS`, so a decoder resolving the source
/// width against the destination's table refuses this fixture.
pub fn action_move_wear() -> (u32, u8, u8, u8, u8, u16) {
    (0, 0, 19, 4, 1, 1)
}

/// What a body is wearing, arriving as an opening `reset` (wire v51).
///
/// Two slots, which is all `WEAR_SLOTS` has, and they are **both filled
/// and both non-zero items** so the head/body pair cannot be read in
/// either order without moving bytes: slot 0 carries item 4 and slot 1
/// carries item 5, which are `combat.rs`'s two probe armor rows, in the
/// one arrangement `worn_pct` scores as a full set.
///
/// `reset` is true, matching `event_cont_sync_world` and unlike
/// `event_cont_sync`, because a wear container has no incremental state
/// to diff against on open either.
pub fn event_cont_sync_wear() -> (u8, u32, bool, [InvSlot; 2]) {
    (
        4,
        0,
        true,
        [
            InvSlot {
                slot: 0,
                stack: ItemStack {
                    item: 4,
                    count: 1,
                    cond: 9_100,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 1,
                stack: ItemStack {
                    item: 5,
                    count: 1,
                    cond: 10_000,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
        ],
    )
}

/// A move refused because **that is not where that goes** (wire v51):
/// `REFUSE_M_WEAR`, carrying the address that was asked for.
///
/// Two firsts in five bytes, which is why it is pinned separately from
/// `event_move_refused`. The reason is **9** — the first value to need
/// `REFUSE_M_BITS`' fourth bit for a reason rather than for headroom, so
/// a field narrowed back to three bits truncates it into
/// `REFUSE_M_SLOT`'s neighbourhood and says "resync" where the sim said
/// "wrong slot". And the destination kind is 4 *inside an address*: the
/// refusal packs two `(kind, slot)` pairs, so this is the message where a
/// container kind travels without a `cont` handle beside it to make the
/// width obvious.
///
/// The address is `action_move_wear`'s with the destination slot changed
/// from 1 to 0 — the body piece offered to the head slot, which is
/// exactly what `combat::wearable_in` refuses — so the two fixtures read
/// as the same drag succeeding and failing.
pub fn event_move_refused_wear() -> (u8, u8, u8, u8, u8) {
    (9, 0, 19, 4, 0)
}

/// A lattice placement (v134): a triangle flight on the top storey of a
/// building past the first byte of ids, its centre's coefficients mixed in
/// sign so a lost bias or a swapped pair moves the bytes, and a turn that
/// needs every direction bit.
pub fn action_place_at() -> (u16, u16, u8, sim_core::sock::Sock) {
    let body = sim_core::sock::Sock::tri_from(sim_core::lattice::LPt::new(-42, 18, 6, -30), 3);
    (
        13,
        3_001,
        (sim_core::limits::MAX_BUILD_SOCKETS - 1) as u8,
        sim_core::sock::Sock::tri_riser(body.at, 3 + 4 * 2),
    )
}

/// A free foundation (v134): the triangle, its origin west and north of
/// the world's zero so both signs are live, a yaw past 32 768 and an asked
/// band negative and nonzero (`action_place`'s reasons).
pub fn action_place_free() -> (u16, i32, i32, u16, bool, i8) {
    (13, -123_457, 98_765, 40_961, true, -2)
}
