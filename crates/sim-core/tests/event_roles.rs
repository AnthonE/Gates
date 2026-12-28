//! `test_event_roles` — the gate for what an event's fields *mean*.
//!
//! Wall 6 says the wire never drifts by accident, and
//! `test_protocol_golden` enforces it — for the encoder. It cannot see
//! this: every event is `push(code, a, b, c)` over three untyped `u32`s,
//! and the doc comments in `world.rs` ("`EV_DEATH`: a = the player who
//! died, b = the player who killed them") are the only statement of which
//! is which. Swap two at an emit site and every gate stays green. The
//! golden pins the *encoder's* bytes and an emit site is not the encoder;
//! `state_hash` deliberately excludes the event ring (`world.rs` — derived
//! output, not sim state, and rightly so); and every field is a `u32`, so
//! the swap type-checks. The result is silent and permanent: a kill feed
//! that names the wrong killer, forever.
//!
//! That is not hypothetical. It is the single largest identifiable bug
//! class in the reference ecosystem's own history — 49 commits in
//! `OxideMod/Oxide.Rust` touch a hook's arguments and about 27 correct a
//! payload that had already shipped wrong, four of them more than once.
//! Their patcher pinned an MSIL hash per patched method, which is the
//! exact analogue of our byte-golden, and it caught none of them, because
//! a hash over the *shape* of a payload is blind to the meaning of the
//! fields inside it. `reference/FINDINGS.md` §1 has the receipts.
//!
//! So this file asserts roles, not bytes: drive one known cause through
//! the real `World`, then check each field against the sentence in
//! `world.rs`. Four disciplines make it able to fail —
//!
//! 1. **Every field in a checked event must be mutually distinguishable.**
//!    A check where the attacker id, the victim id and the damage all
//!    happened to be 1 would pass under any permutation. `distinct3`
//!    asserts the fixture keeps them apart, so a later fixture edit that
//!    blinds a check fails loudly instead of quietly passing.
//! 2. **And distinguishable *inside* a packed field.** Half this lane's
//!    payloads are `hi << 16 | lo`, or `level << 16 | loc << 8 | row`, and
//!    a check against one is blind to the pack being reversed whenever two
//!    parts carry the same number. `distinct_halves` and `distinct_triple`
//!    refuse that outright. This is not hypothetical either:
//!    `SurvivalContent::probe_fixture` sets `max_food` and `max_water` both
//!    to 100, so `EV_VITALS.c` reads identically reversed under the stock
//!    fixture — the arrangement here moves them apart, and the assertion
//!    fails loudly if a later edit moves them back.
//! 3. **Exactly one event per code on the tick it lands.** `only` refuses
//!    zero and refuses two, which makes this a double-emit gate as
//!    well — `Removed duplicate OnBonusItemDrop hook` and two rounds of
//!    `Fixed double deprecated hook call with OnActiveItemChange/d` are
//!    the same family of defect over there.
//! 4. **Find the tick, never assume it.** The first cut of this file
//!    asserted on the tick it sent the swing and read an empty ring twice.
//!    The sim auto-repeats a held button, so every swing after the first
//!    resolves *inside* the cooldown, on a tick the test never sent an
//!    input for. `until` steps until the code appears rather than
//!    predicting when. The bound is in sim ticks, which is deterministic
//!    state and not a clock — `CLAUDE.md`'s wall-clock rule is untouched.
//!
//! Coverage is stated, never implied: `coverage_is_stated_not_implied`
//! pins how many of the lane's `EV_MAX` codes are checked by role, so the
//! gate can never read as "the event lane is covered" while covering
//! thirteen, and a new `EV_*` cannot land without someone classifying it.
//!
//! There are three arrangements. `duel_world` is `combat.rs`'s duel —
//! `dev_spawn` pins both players to the ring's own spawn for id 1, which
//! the spawn selector guarantees is clear of scatter for 4 m, so a swing
//! lands on a person and never on a tree; id 1 is `players[0]` and
//! attacks, id 2 is `players[1]` and dies. `lone_world` is one body under
//! the survival clock. `builder_world` is one body on a cell the sim's own
//! `foundation_terrain_ok` accepts, paid up for the whole structure.
//!
//! Every *content* number here comes from a fixture — damages, spans, the
//! drink, the consumable row, the piece and deploy tables. What this file
//! chooses for itself is only ever **which seat a value sits in**, and
//! always for discipline 2: two maxima that differ, an item index and a
//! slot that are not both zero, two doorways on different edges so
//! `level`/`loc`/`row` are three different numbers. Those are stated at
//! each constant with the blindness they exist to remove. None of them is
//! a knob — no shipping code reads one.

use sim_core::backpack::{BackpackContent, BAG_GONE_DESPAWN, BAG_GONE_EMPTIED};
use sim_core::build::{
    foundation_terrain_ok, BuildContent, BUILD_CELL_M, LOC_EDGE_XLO, LOC_EDGE_ZLO, LOC_PLANE,
    REFUSE_B_COST, REFUSE_B_PIECE,
};
use sim_core::combat::NO_MAG;
use sim_core::combat::{AmmoDef, CombatContent, RangedDef};
use sim_core::craft::{CraftContent, REFUSE_CR_INPUTS, REFUSE_CR_RECIPE};
use sim_core::deploy::{box_key, DeployContent, REFUSE_D_KIND, REFUSE_D_SPOT};
use sim_core::gather::{self, cell_key, mark8_of, next_mark, GatherContent, ItemStack, NO_ITEM};
use sim_core::input::{InputFrame, BTN_PRIMARY};
use sim_core::inventory::{self, CONT_SELF, REFUSE_M_EMPTY};
use sim_core::limits::{INV_SLOTS, TICK_HZ};
use sim_core::loot::LootContent;
use sim_core::movement::{Body, POS_XZ_Q, POS_Y_Q};
use sim_core::oven::CookContent;
use sim_core::ranged::SURF_GROUND;
use sim_core::survival::{SurvivalContent, DRINK_REACH_M, REFUSE_C_NOT_FOOD, REFUSE_C_NO_WATER};
use sim_core::terrain;
use sim_core::trust::TrustRow;
use sim_core::world::{
    Command, SimEvent, World, DEATH_BY_MAX, EV_AMMO, EV_ASSIST, EV_AUTH, EV_BAG_DROPPED,
    EV_BAG_GIVEN, EV_BAG_REMOVED, EV_BUILD_REFUSED, EV_CHARGE_PLACED, EV_CONSUMED,
    EV_CONSUME_REFUSED, EV_CRAFT_DONE, EV_CRAFT_REFUSED, EV_DEATH, EV_DEPLOY_PLACED,
    EV_DEPLOY_REFUSED, EV_DEPLOY_REMOVED, EV_DOOR, EV_DRANK, EV_FIRE, EV_GATHER, EV_GATHER_REFUSED,
    EV_HEALED, EV_HEALTH, EV_HIT, EV_HOWL, EV_HURT, EV_IMPACT, EV_KNOCK, EV_KNOWN, EV_KNOWN_HI,
    EV_MAX, EV_MOVED, EV_MOVE_REFUSED, EV_OVEN, EV_PIECE_PLACED, EV_PIECE_REMOVED,
    EV_PIECE_REPAIRED, EV_PLANT, EV_PLANT_GONE, EV_RECOVERED, EV_RELOAD, EV_RELOAD_REFUSED,
    EV_RESEARCH, EV_RESEARCH_REFUSED, EV_RESPAWN, EV_SENTRY_LOCK, EV_SHOT, EV_SLOT_HARVESTED,
    EV_SLOT_RESPAWNED, EV_STOCK, EV_STRUCT_HIT, EV_SWING, EV_SWIPE, EV_SWIPE_REFUSED, EV_TRUST,
    EV_VEND, EV_VEND_REFUSED, EV_VITALS, EV_WEAK_MARK, EV_WIRE, EV_WOUNDED, PRESENCE_ASLEEP,
    PRESENCE_AWAKE, PRESENCE_GONE, PRESENCE_MAX, STRUCT_DEPLOY_BIT, TRUST_AUTH, TRUST_CONT,
    TRUST_DOOR, TRUST_GIVE, TRUST_VERB_MAX,
};
use sim_core::world::{
    EV_ARC_DID, EV_ARC_REFUSED, EV_EXTRACTED, EV_GAVE, EV_MECH_SOLVED, EV_NODE_STAGE, EV_PAID,
    EV_SHOP, EV_SHOP_REFUSED, EV_SLOTS, EV_SLOTS_REFUSED, EV_STUMP_GRUBBED, EV_WHEEL_BET,
    EV_WHEEL_PAID, EV_WHEEL_REFUSED, EV_WHEEL_SPIN, EV_WORK, PAID_DONE, PAID_NO_BODY, PAID_SHORT,
};
use sim_core::wound::{recover_chance_pm, recovers, WOUNDED_HP, WOUND_MAX_TICKS, WOUND_MIN_TICKS};
use sim_core::yaw_dir;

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

const SEED: u64 = 20260802;
/// The fixture's item 0: 34 damage, 2 m reach — three swings to kill.
const SPEAR: u16 = 0;
const DAMAGE: u32 = 34;
const FIXTURE_HP: u32 = 100;
/// A fixture item with no weapon row, used where a stack must be
/// distinguishable from a player id and from its own count.
const FILLER: u16 = 7;
const JUNK_COUNT: u16 = 3;

/// The attacker and the victim, by id. Kept apart on purpose — an event
/// carrying two player ids cannot be checked with one player.
const ATTACKER: u32 = 1;
const VICTIM: u32 = 2;

/// Which way the attacker faces, and how far in front the victim stands
/// (inside the fixture spear's 2 m reach).
const YAW: u16 = 0;
const REACH_M: f32 = 1.0;

/// Deterministic step bound: three swings at the fixture's swing interval
/// is well under this, and a cause that has not fired by here is broken
/// rather than slow. Sim ticks, not milliseconds.
const MAX_STEPS: u32 = 600;

/// The survival arrangement's lone body — the same id `duel_world` gives
/// the attacker, because `spawn_pos(1)` is the ring position both pin to.
/// One body on purpose: the join door announces vitals per player, so a
/// second one would put two `EV_VITALS` on the same tick and `only` would
/// (correctly) refuse them both.
const BODY: u32 = ATTACKER;

/// The two maxima the survival fixtures run under.
///
/// `SurvivalContent::probe_fixture` sets `max_food` and `max_water` both to
/// 100, which packs the *same number into both halves* of `EV_VITALS.c` —
/// a check against it would read identically if the two were reversed at
/// the emit site. These keep them apart. This is `distinct3`'s discipline
/// carried inside a packed field, and nothing else about the fixture moves:
/// the spans, the drink and the consumable row are all still its own.
const MAX_FOOD: u16 = 90;
const MAX_WATER: u16 = 70;

/// Meter readings put on the body before a vitals check, chosen distinct
/// from each other, from both maxima and from the player id, so all four
/// halves of the two packed fields are individually identifiable.
const FOOD_NOW: u16 = 45;
const WATER_NOW: u16 = 23;

/// The fixture's consumable row, re-indexed off zero and placed off slot
/// zero. `EV_CONSUMED.b` is `item << 16 | slot`, and an item 0 in slot 0
/// packs to 0 — the one value that survives every possible mis-pack. The
/// *row itself* is still the fixture's; only its index moves.
const FOOD_ITEM: u16 = 5;
const FOOD_SLOT: u8 = 3;

/// The build/deploy fixture's rows, by name rather than by digit.
/// `BuildContent::probe_fixture`: row 0 is the foundation, row 1 a wood
/// wall, row 2 a stone floor, row 3 the doorway.
/// `DeployContent::probe_fixture`: row 0 is the hearth, row 2 the door.
const PIECE_FOUNDATION: u16 = 0;
const PIECE_WALL: u16 = 1;
const PIECE_FLOOR: u16 = 2;
const PIECE_DOORWAY: u16 = 3;
const DEPLOY_HEARTH: u16 = 0;
const DEPLOY_DOOR: u16 = 2;
/// Row 4 is the fire (oven v0). Ground placement, so it stands on the
/// `GROUND` level the storey is built from — and that is what makes the
/// level field of `EV_OVEN.b` worth asserting: it is checked against a
/// level the door's own event does *not* use.
const DEPLOY_FIRE: u16 = 4;
/// Row 5 is the code lock (lock v1), item 7, placement class `door`.
const DEPLOY_LOCK: u16 = 5;

/// The fixture's hp, and what the fixture spear takes off in one swing.
/// `CombatContent::probe_fixture` item 0 deals 34 to a structure;
/// `BuildContent::probe_fixture`'s wood wall has 100 hp and
/// `DeployContent::probe_fixture`'s door has 60. Both first swings
/// therefore leave a `damage << 16 | hp left` whose halves differ, which is
/// what `EV_STRUCT_HIT.c` has to be read against.
const STRUCT_DAMAGE: u32 = 34;
const WALL_HP: u32 = 100;
const DOOR_HP: u32 = 60;

/// The two build levels this file uses, and why there are two.
///
/// Everything used to sit on level 0, so the `level` field of all four
/// addressed payloads — `EV_PIECE_PLACED.b`, `EV_DEPLOY_PLACED.b`,
/// `EV_DOOR.b` and `EV_STOCK.c` — was checked against a value that never
/// varied. A field pinned at its own zero is `distinct3`'s blindness in one
/// dimension: a `level` seat that some future edit stopped writing reads
/// identically. So the arrangement stands a storey. `GROUND` carries the
/// foundation that supports it (and the raid checks, which have to be
/// reachable from the ground); `UPPER` carries the doorways, the door, and
/// the hearth, and is the level every addressed check now asserts.
const GROUND: u8 = 0;
const UPPER: u8 = 1;

/// The builder's own id, distinct from `BODY`/`ATTACKER` for one payload's
/// sake: `EV_STOCK` is `a = feeder, b = cell key, c = level`, and with the
/// hearth on `UPPER` a builder numbered 1 would put 1 in both `a` and `c`
/// and `distinct3` would (correctly) refuse the check. Moving the id is the
/// smaller move than flattening the storey back down.
const BUILDER: u32 = 4;

/// A table row no baked table has, for the refusal family's first cause.
///
/// Every one of the three refusal codes checked below leads its validation
/// chain with a range test on the row it was handed — `row >= piece_count`,
/// `row >= def_count`, `recipe >= recipe_count` — so one out-of-range value
/// drives the first refusal in all three without depending on terrain, on
/// reach, or on what the fixture happens to hold. It is deliberately far
/// past every fixture's count rather than one past it: a table that grows
/// must not quietly turn this cause into a *successful* placement, which
/// would leave the test asserting on an event that never fired.
const NO_SUCH_ROW: u16 = 9999;

/// Which edges carry which check, and why they differ.
///
/// `EV_PIECE_PLACED` and `EV_DEPLOY_PLACED` both pack `level << 16 | loc
/// << 8 | row`, and a check is blind to any pair of those three being
/// swapped when two of them hold the same number. The doorway *piece* is
/// row 3, so it goes on the low-x edge (`LOC_EDGE_XLO` = 2) to read 0/2/3;
/// the door *deployable* is row 2, so it goes on the low-z edge
/// (`LOC_EDGE_ZLO` = 3) to read 0/3/2. Same discipline as `distinct_halves`,
/// one field wider — and it is why there are two doorways here rather
/// than one.
///
/// With the arrangement standing a storey (`UPPER`) the two triples read
/// 1/2/3 and 1/3/2: three different numbers each, and no longer a level
/// that is only ever its own zero.
const PIECE_EDGE: u8 = LOC_EDGE_XLO;
const DOOR_EDGE: u8 = LOC_EDGE_ZLO;

/// Where a raider stands to swing at the arrangement, and which way it
/// faces. One build cell at −x of the target column, looking back +x —
/// `combat.rs`'s own raid rig in the same posture, because the target scan
/// picks the nearest anchor it is aimed at, and the low-x edge of the cell
/// is what that resolves to from here. Yaw 64/256 of a turn is +x over the
/// 256-entry LUT.
const RAID_YAW: u16 = 64 << 8;
const RAID_OFFSET_CELLS: f32 = 1.0;

/// How many events of `code` are in the tick just run.
fn count(w: &World, code: u8) -> u32 {
    let mut n = 0;
    for e in w.events.entries() {
        if e.code == code {
            n += 1;
        }
    }
    n
}

/// Exactly one event of `code` in the tick just run. Zero means the cause
/// never fired and every role check below it would be vacuous; two means
/// something emits it twice, which is its own defect class.
///
/// Reads the live ring rather than a snapshot, deliberately: `until` stops
/// *on* the tick its code landed and ticks no further, so two calls after
/// one `until` are two reads of the same tick — and nothing here copies a
/// `World`-sized value into the frame.
fn only(w: &World, code: u8) -> SimEvent {
    let n = count(w, code);
    assert_eq!(
        n, 1,
        "expected exactly one event code {code} on this tick, saw {n} \
         (zero = the cause never fired, so the role checks are vacuous; \
         two = something emits it twice)"
    );
    for e in w.events.entries() {
        if e.code == code {
            return *e;
        }
    }
    unreachable!()
}

/// Two players on one point, the attacker armed with the fixture spear.
///
/// One `World` per test and never a second one in the frame: it is a large
/// fixed-capacity value and an unoptimized build puts a construction
/// temporary beside every live one, so a wrapper struct holding it
/// overflows a test thread's stack (`combat.rs` says the same, and this
/// file learned it the hard way).
fn duel_world() -> World {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.combat = CombatContent::probe_fixture();
    w.backpack = BackpackContent::probe_fixture();
    w.dev_spawn = Some(w.spawn_pos(ATTACKER));
    w.tick(&[Command::Join { id: ATTACKER }, Command::Join { id: VICTIM }]);
    w.players[0].inv[0] = ItemStack {
        item: SPEAR,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let (fx, fz) = yaw_dir(YAW);
    let a = w.players[0].body;
    let (ax, az) = (a.qx as f32 * POS_XZ_Q, a.qz as f32 * POS_XZ_Q);
    w.players[1].body = Body::at(SEED, hv(SEED), ax + fx * REACH_M, az + fz * REACH_M);
    w
}

/// Give the victim exactly one distinguishable stack, so the bag it leaves
/// is worth dropping and the loot announces one thing.
fn arm_victim_with_junk(w: &mut World) {
    for s in w.players[1].inv.iter_mut() {
        *s = ItemStack::default();
    }
    w.players[1].inv[0] = ItemStack {
        item: FILLER,
        count: JUNK_COUNT,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
}

/// One tick with the swing held — which is what a player holding the
/// button actually sends, and what makes the sim repeat the swing.
fn step(w: &mut World, seq: &mut u16) {
    // At the victim's chest when one stands within the arm, level otherwise
    // — a swing is a ray since melee aim v1, and the victim `Body::at`
    // seats two metres out is on ground of its own.
    let pitch = if w.players[1].active && planar_m(w, 0, 1) <= 3.0 {
        aim_at(w, 0, 1)
    } else {
        128
    };
    step_looking(w, seq, pitch);
}

/// One tick with the swing held at an explicit `pitch` — the fixtures that
/// stand ON a short slot look straight down at it.
fn step_looking(w: &mut World, seq: &mut u16, pitch: u8) {
    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: *seq,
            buttons: BTN_PRIMARY,
            yaw: YAW,
            pitch,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    *seq = seq.wrapping_add(1);
}

/// Planar distance between two seated bodies, metres.
fn planar_m(w: &World, a: usize, b: usize) -> f32 {
    let (pa, pb) = (w.players[a].body, w.players[b].body);
    let (dx, dz) = (
        (pb.qx - pa.qx) as f32 * POS_XZ_Q,
        (pb.qz - pa.qz) as f32 * POS_XZ_Q,
    );
    (dx * dx + dz * dz).sqrt()
}

/// The eye above the feet, `ranged::ARROW_EYE_MM` in metres — where a
/// swing's ray leaves from since melee aim v1 (2026-09-05).
const EYE_M: f32 = sim_core::ranged::ARROW_EYE_MM as f32 / 1000.0;
/// Where the fixtures aim on a body: the chest, a metre up. Not the head,
/// so every hit here pays the identity rung and the counts below stay the
/// content's; `tests/melee_aim.rs` is where the ladder is asserted.
const CHEST_M: f32 = 1.0;

/// The pitch byte that looks from `attacker`'s eye at `victim`'s chest — a
/// scan of the sim's own LUT, because the crate's clippy walls bind this
/// suite and there is no `atan2` to be had. A swing is a ray now, and a
/// victim `Body::at` seated on lower ground is under a level one.
fn aim_at(w: &World, attacker: usize, victim: usize) -> u8 {
    aim_at_body(w, attacker, &w.players[victim].body)
}

/// [`aim_at`] toward an arbitrary body — the lag tests aim at where the
/// victim WAS, which is a body the world no longer holds.
fn aim_at_body(w: &World, attacker: usize, target: &Body) -> u8 {
    let a = w.players[attacker].body;
    let (dx, dz) = (
        (target.qx - a.qx) as f32 * POS_XZ_Q,
        (target.qz - a.qz) as f32 * POS_XZ_Q,
    );
    let run = (dx * dx + dz * dz).sqrt();
    let rise = (target.qy - a.qy) as f32 * POS_Y_Q + CHEST_M - EYE_M;
    let len = (rise * rise + run * run).sqrt();
    let mut best = 128u8;
    let mut best_dot = f32::MIN;
    for b in 0..=255u8 {
        let (ch, sv) = sim_core::pitch_dir(b);
        let dot = (ch * run + sv * rise) / len;
        if dot > best_dot {
            best_dot = dot;
            best = b;
        }
    }
    best
}

/// Step until `code` lands, leaving the world standing on that tick.
fn until(w: &mut World, code: u8) {
    let mut seq = 0u16;
    for _ in 0..MAX_STEPS {
        step(w, &mut seq);
        if count(w, code) > 0 {
            return;
        }
    }
    panic!("event code {code} never landed in {MAX_STEPS} sim ticks");
}

/// [`until`] with the swing pitched at `pitch` rather than at the victim.
fn until_looking(w: &mut World, code: u8, pitch: u8) {
    let mut seq = 0u16;
    for _ in 0..MAX_STEPS {
        step_looking(w, &mut seq, pitch);
        if count(w, code) > 0 {
            return;
        }
    }
    panic!("event code {code} never landed in {MAX_STEPS} sim ticks looking at {pitch}");
}

/// `distinct3`, carried inside a packed field.
///
/// Half of this lane's payloads are `hi << 16 | lo`, and a check against
/// one is blind to the pack being reversed whenever the two halves happen
/// to carry the same number — `EV_VITALS.c` under the stock fixture is
/// exactly that, `max_food` and `max_water` both 100. Assert the halves
/// differ and the reversal becomes visible; leave it out and the
/// assertion below it is decoration.
fn distinct_halves(packed: u32, what: &str) {
    assert!(
        packed >> 16 != packed & 0xffff,
        "{what} packs {} into both halves, so this check cannot see the \
         pack reversed. Move the fixture, not the assertion.",
        packed >> 16
    );
}

/// `distinct_halves`, one field wider: the addressed events pack
/// `level << 16 | loc << 8 | row` into `b`, and a check against that is
/// blind to any two of the three being swapped whenever they carry the
/// same number. The fixture must keep all three apart.
fn distinct_triple(level: u32, loc: u32, row: u32, what: &str) {
    assert!(
        level != loc && loc != row && level != row,
        "{what} packs level {level}, loc {loc}, row {row} — two are equal, \
         so this check cannot see them swapped. Move the fixture, not the \
         assertion."
    );
}

/// The fixture must keep a checked event's three fields apart, or a
/// permutation of them would satisfy every assertion. This is the check
/// that keeps the checks honest.
fn distinct3(e: SimEvent, what: &str) {
    assert!(
        e.a != e.b && e.b != e.c && e.a != e.c,
        "{what} carries {}, {}, {} — two fields are equal, so this check \
         cannot see a swap. Move the fixture, not this assertion.",
        e.a,
        e.b,
        e.c
    );
}

/// `EV_SHOT: a = shooter id, b = yaw << 8 | pitch, c = speed << 16 | drop`.
///
/// The two packed fields are the exposure here. `b` and `c` are each two
/// numbers in one word, so a check that only asserted "b is nonzero" would
/// survive the halves being swapped inside the word — which is the byte-
/// golden hole this file exists for, one level inside a field. Both are
/// unpacked and asserted by half, with a fixture whose halves cannot be
/// mistaken for each other (a yaw that does not fit in a byte, a pitch that
/// is not the level default, a speed and a drop two orders apart).
///
/// The ballistics come from the **round**, not the bow — `PROJECTILES.md`
/// §9.3 — so arming the bow alone must leave the shot unfired, and the
/// fixture below would fail loudly rather than quietly if `ammo_def` ever
/// started answering for the weapon.
#[test]
fn shot_names_the_shooter_then_the_aim_then_the_ballistics() {
    /// Deliberately past a byte, so a swap of the halves of `b` cannot
    /// produce a value that still looks like a plausible yaw.
    const SHOT_YAW: u16 = 4_097;
    /// Not 128 (the level default), so a zeroed pitch fails the check.
    const SHOT_PITCH: u8 = 200;
    const BOW: u16 = 5;
    const ARROW: u16 = 6;
    const SPEED_MMPT: u16 = 1_333;
    const DROP_MMPT2: u16 = 22;

    let mut w = duel_world();
    w.combat.ranged[BOW as usize] = RangedDef {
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
    w.combat.ammo[ARROW as usize] = AmmoDef {
        speed_mmpt: SPEED_MMPT,
        drop_mmpt2: DROP_MMPT2,
        damage_pct: 100,
        fire_ticks: [0; 2],
        blast: Default::default(),
        ..Default::default()
    };
    w.players[0].inv[0] = ItemStack {
        item: BOW,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: ARROW,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: 1,
            buttons: BTN_PRIMARY,
            yaw: SHOT_YAW,
            pitch: SHOT_PITCH,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);

    let shot = only(&w, EV_SHOT);
    distinct3(shot, "EV_SHOT");
    assert_eq!(
        shot.a, ATTACKER,
        "EV_SHOT.a is who fired, not who was aimed at"
    );
    assert_eq!(
        shot.b >> 8,
        SHOT_YAW as u32,
        "EV_SHOT.b's high half is yaw — the halves are the wrong way round"
    );
    assert_eq!(
        shot.b & 0xff,
        SHOT_PITCH as u32,
        "EV_SHOT.b's low byte is pitch"
    );
    assert_eq!(
        shot.c >> 16,
        SPEED_MMPT as u32,
        "EV_SHOT.c's high half is speed — a tracer flown at the drop would \
         cross the island in a tick"
    );
    assert_eq!(
        shot.c & 0xffff,
        DROP_MMPT2 as u32,
        "EV_SHOT.c's low half is drop"
    );
}

/// The same event from a **firearm**: `c`'s high half is zero and its low
/// half stops being a drop and becomes a reach in decimetres (wire v54).
///
/// This is the role gate for the spare-bit reading, and it is the half a
/// byte-golden is blindest to — the field is the same `u32` in the same
/// position carrying a different quantity, so nothing about the layout
/// moved and nothing about the encoder can notice. The fixture picks a
/// range whose decimetre value **cannot be mistaken for a speed or a
/// drop**: 50 m is 500 dm, which is three times the largest drop the bow
/// fixture above uses and far under any muzzle speed in mm/tick, so a
/// half-swap inside the word lands somewhere obviously wrong rather than
/// somewhere plausible.
/// A gun and its rounds, in a world where nothing else has a magazine.
///
/// `mag_slot` 0 and a `magazine` past one, so a swapped `loaded`/`ceiling`
/// moves bytes; `RELOAD_TICKS` past `rate_ticks` so the beat a reload costs
/// is distinguishable from the beat a shot costs.
#[cfg(test)]
fn gun_world() -> World {
    let mut w = duel_world();
    w.combat.ranged[RL_GUN as usize] = RangedDef {
        damage: 20,
        ammo: [RL_ROUND, NO_ITEM, NO_ITEM, NO_ITEM],
        rate_ticks: 4,
        rate_sub: 0,
        hitscan: true,
        range_mm: 50_000,
        structure: 0,
        head_pct: 200,
        limb_pct: 50,
        magazine: RL_MAG,
        reload_ticks: RL_RELOAD_TICKS,
        mag_slot: 0,
        draw_ticks: 0,
        gun: Default::default(),
    };
    w.players[0].inv[0] = ItemStack {
        item: RL_GUN,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: RL_ROUND,
        count: RL_PACK,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w
}

/// The gun this world's magazine belongs to. Its own constants rather than
/// the shot suite's, because these two suites disagree on purpose about
/// cadence and reach.
const RL_GUN: u16 = 5;
const RL_ROUND: u16 = 6;
/// Six, not eight: distinct from `RL_PACK` and from every slot index, so a
/// field that ended up carrying the wrong one of them is visible.
const RL_MAG: u16 = 6;
/// More than one magazine's worth, so a fill can be partial or full
/// depending on what is already loaded.
const RL_PACK: u16 = 10;
/// Past `rate_ticks`, so "the arm is busy for a reload" is a different
/// number from "the arm is busy for a shot".
const RL_RELOAD_TICKS: u16 = 20;

/// **EV_AMMO names the archer, then the bow and the arrow it now looses.**
///
/// A bow with two kinds in the pack: holding it states the first kind, and
/// `R` moves it to the second. Bow and arrow are distinct item ids in the
/// two halves of `b`, so the halves cannot swap unseen.
#[test]
fn ammo_names_the_archer_then_the_bow_and_its_arrow() {
    const BOW: u16 = 5;
    const WOOD: u16 = 6;
    const HV: u16 = 7;
    let mut w = duel_world();
    w.combat.ranged[BOW as usize] = RangedDef {
        damage: 30,
        ammo: [WOOD, HV, NO_ITEM, NO_ITEM],
        rate_ticks: 37,
        rate_sub: 0,
        hitscan: false,
        range_mm: 60_000,
        structure: 0,
        head_pct: 150,
        limb_pct: 50,
        magazine: 0,
        reload_ticks: 0,
        // A bow's slot holds the kind it looses, with no magazine in it.
        mag_slot: 0,
        draw_ticks: 30,
        gun: Default::default(),
    };
    for round in [WOOD, HV] {
        w.combat.ammo[round as usize] = AmmoDef {
            speed_mmpt: 1_666,
            drop_mmpt2: 8,
            damage_pct: 100,
            fire_ticks: [0; 2],
            blast: Default::default(),
            ..Default::default()
        };
    }
    for (i, item) in [(0, BOW), (1, WOOD), (2, HV)] {
        w.players[0].inv[i] = ItemStack {
            item,
            count: if item == BOW { 1 } else { 5 },
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
    }
    w.tick(&[]);
    let ev = only(&w, EV_AMMO);
    assert_eq!(ev.a, ATTACKER, "EV_AMMO.a is whose bow it is");
    assert_eq!(
        ev.b,
        (BOW as u32) << 16 | WOOD as u32,
        "EV_AMMO.b is the bow above the arrow it looses — the first kind \
         carried, before any pick"
    );
    assert_eq!(ev.c, 0);

    w.tick(&[Command::Reload { id: ATTACKER }]);
    let ev = only(&w, EV_AMMO);
    assert_eq!(
        ev.b,
        (BOW as u32) << 16 | HV as u32,
        "`R` moves the bow to the next kind carried"
    );
}

/// **EV_RELOAD names the filler, the magazine's new state and what the
/// fill cost the pack.**
///
/// The three are deliberately distinct here — 6 loaded of 6, taken 6 out of
/// a pack of 10 — no. Six and six would hide a swap of `loaded` and `took`,
/// which is exactly the positional-payload defect this file exists for
/// (`reference/FINDINGS.md` §1), so the fill is driven from a **partly
/// loaded** cylinder: two already in, four taken, six loaded. Three values,
/// none equal to another.
#[test]
fn a_reload_names_the_magazine_and_what_it_cost() {
    let mut w = gun_world();
    w.players[0].set_gun(|g| g.loaded = 2);
    w.players[0].set_gun(|g| g.round = RL_ROUND);
    w.tick(&[Command::Reload { id: ATTACKER }]);

    let ev = only(&w, EV_RELOAD);
    assert_eq!(ev.a, ATTACKER, "EV_RELOAD.a is whose magazine it is");
    assert_eq!(
        sim_core::ranged::mag_loaded(ev.b),
        RL_MAG,
        "EV_RELOAD.b's high half is the rounds now loaded"
    );
    assert_eq!(
        sim_core::ranged::mag_ceiling(ev.b),
        RL_MAG,
        "EV_RELOAD.b's low half is the magazine's ceiling"
    );
    assert_eq!(
        ev.c,
        (RL_MAG - 2) as u32,
        "EV_RELOAD.c is what left the PACK, not what is in the magazine"
    );
    distinct3(ev, "EV_RELOAD");

    // And the pack really paid it — the event is a report of a mutation,
    // not a claim about one.
    assert_eq!(
        sim_core::craft::inv_count(&w.players[0].inv, RL_ROUND),
        (RL_PACK - (RL_MAG - 2)) as u32,
        "the rounds EV_RELOAD.c named came out of the inventory"
    );
    assert_eq!(
        w.players[0].gun().loaded,
        RL_MAG,
        "and went into the magazine"
    );
}

/// **EV_RELOAD_REFUSED names the hand, the reason and the count.**
///
/// Driven by the dry click rather than by a refused reload, because that is
/// the path the count exists for: the trigger is pulled on an empty
/// cylinder, no `EV_SHOT` is raised, and this event is the only statement
/// the client gets that the magazine is at zero.
#[test]
fn a_dry_click_names_the_hand_the_reason_and_the_count() {
    let mut w = gun_world();
    // Empty on purpose. `gun_world` loads nothing, so this is the state a
    // freshly crafted revolver is in.
    assert_eq!(w.players[0].gun().loaded, 0);
    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: 1,
            buttons: BTN_PRIMARY,
            yaw: 4_097,
            pitch: 128,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);

    let ev = only(&w, EV_RELOAD_REFUSED);
    assert_eq!(ev.a, ATTACKER, "EV_RELOAD_REFUSED.a is whose hand it is");
    assert_eq!(
        (ev.b >> 16) as u16,
        RL_GUN,
        "EV_RELOAD_REFUSED.b's high half is the HELD ITEM, not the round"
    );
    assert_eq!(
        ev.b & 0xFFFF,
        sim_core::ranged::REFUSE_RL_EMPTY,
        "EV_RELOAD_REFUSED.b's low half is the reason"
    );
    assert_eq!(
        sim_core::ranged::mag_loaded(ev.c),
        0,
        "EV_RELOAD_REFUSED.c's high half is the rounds loaded — zero is the \
         whole point of the dry click"
    );
    assert_eq!(
        sim_core::ranged::mag_ceiling(ev.c),
        RL_MAG,
        "EV_RELOAD_REFUSED.c's low half is the ceiling, so the client can \
         draw 0/6 rather than blanking the readout"
    );
    // The two halves of `b` must not be confusable, which is the whole of
    // what a packed field can get wrong.
    assert_ne!(ev.b >> 16, ev.b & 0xFFFF);
    // And no shot was raised: a dry click is a refusal, not a round.
    assert_eq!(
        count(&w, EV_SHOT),
        0,
        "an empty magazine must not also announce a shot"
    );
}

#[test]
fn an_instant_shot_reads_zero_speed_and_a_reach() {
    /// Past a byte, for the same reason the bow fixture's is.
    const SHOT_YAW: u16 = 4_097;
    /// Not the level default.
    const SHOT_PITCH: u8 = 200;
    const GUN: u16 = 5;
    const ROUND: u16 = 6;
    /// 50 m, so the reach reads 500 dm.
    const RANGE_MM: u32 = 50_000;

    let mut w = duel_world();
    w.combat.ranged[GUN as usize] = RangedDef {
        damage: 20,
        ammo: [ROUND, NO_ITEM, NO_ITEM, NO_ITEM],
        rate_ticks: 60,
        rate_sub: 0,
        hitscan: true,
        range_mm: RANGE_MM,
        structure: 0,
        head_pct: 200,
        limb_pct: 50,
        // The shipped revolver's magazine (`content/weapons.toml`): eight
        // rounds and 3.4 s, which is 102 ticks at 30 Hz. Slot 0 — this
        // fixture bakes no other magazine.
        magazine: 8,
        reload_ticks: 102,
        mag_slot: 0,
        draw_ticks: 0,
        gun: Default::default(),
    };
    w.players[0].inv[0] = ItemStack {
        item: GUN,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: ROUND,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    // Loaded (reload v1). A gun with an empty cylinder raises
    // `EV_RELOAD_REFUSED` and no `EV_SHOT`, which `only` reports as "the
    // cause never fired" — this suite is about the shot's payload, so the
    // magazine is filled here rather than reloaded in the middle of it.
    w.players[0].set_gun(|g| g.loaded = 8);
    w.players[0].set_gun(|g| g.round = ROUND);
    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: 1,
            buttons: BTN_PRIMARY,
            yaw: SHOT_YAW,
            pitch: SHOT_PITCH,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);

    let shot = only(&w, EV_SHOT);
    assert_eq!(
        shot.a, ATTACKER,
        "EV_SHOT.a is who fired, whichever weapon fired it"
    );
    assert_eq!(
        shot.b >> 8,
        SHOT_YAW as u32,
        "EV_SHOT.b's high half is yaw on the hitscan path too"
    );
    assert_eq!(
        shot.b & 0xff,
        SHOT_PITCH as u32,
        "EV_SHOT.b's low byte is pitch on the hitscan path too"
    );
    assert_eq!(
        shot.c >> 16,
        0,
        "a hitscan's muzzle speed is zero — that zero IS the instant reading, \
         and a nonzero here makes the client fly a phantom arrow"
    );
    assert_eq!(
        shot.c & 0xffff,
        RANGE_MM / 100,
        "EV_SHOT.c's low half is the reach in decimetres when speed is zero"
    );
}

/// `EV_IMPACT: a = SURF_* << 24 | x, b = z, c = y` — all three in the
/// entity lane's quanta, `c` signed.
///
/// **The sharpest positional payload in the lane, and the reason this
/// file exists.** `a`'s low half and `b` are the same kind of number in
/// the same units — two axes of one point — so a transposition at the
/// `events.push` site produces a mark somewhere else on the island with
/// every other gate green: the encoder is untouched (golden green), the
/// event queue is not in `state_hash` (replay green), and both are `u32`
/// (clippy green). That is `reference/FINDINGS.md` §1's trap exactly, and
/// the only thing that can see it is an assertion that knows which axis
/// is which.
///
/// So the fixture stands the shooter somewhere x and z **cannot be
/// confused**, and asserts it: `distinct_axes` below fails loudly rather
/// than letting the checks pass vacuously if the spawn ever moves to a
/// diagonal.
///
/// Straight down (`pitch` 0) for the surface: an arrow dropped from the
/// eye meets the ground under the shooter's own feet, which is a
/// `SURF_GROUND` this test can predict without re-implementing the stop
/// ladder. The other two kinds are `ranged.rs`'s to decide and the
/// wire-domain table's to bound; what is checked here is the *roles*.
#[test]
fn impact_names_the_surface_then_x_then_z_then_y() {
    /// Straight down. `pitch_dir(0)` is the bottom of the 256-entry table
    /// — planar scale ~0, vertical −1 — so the arrow falls from the eye
    /// rather than flying, and what it meets is the ground below.
    const DOWN: u8 = 0;
    const BOW: u16 = 5;
    const ARROW: u16 = 6;

    let mut w = duel_world();
    w.combat.ranged[BOW as usize] = RangedDef {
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
    w.combat.ammo[ARROW as usize] = AmmoDef {
        speed_mmpt: 1_333,
        drop_mmpt2: 22,
        damage_pct: 100,
        fire_ticks: [0; 2],
        blast: Default::default(),
        ..Default::default()
    };
    w.players[0].inv[0] = ItemStack {
        item: BOW,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: ARROW,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    // The victim would be under the falling arrow otherwise, and a body
    // resolves before the world does — `EV_HIT`, not this.
    w.players[1].dead = true;
    w.players[1].active = false;

    let (want_x, want_z) = (w.players[0].body.qx, w.players[0].body.qz);
    assert_ne!(
        want_x, want_z,
        "the shooter stands on a diagonal, so x and z carry the same \
         number and every axis check below is blind to a swap. Move the \
         fixture, not the assertion."
    );

    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: 1,
            buttons: BTN_PRIMARY,
            yaw: YAW,
            pitch: DOWN,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    until(&mut w, EV_IMPACT);
    let im = only(&w, EV_IMPACT);

    assert_eq!(
        im.a >> 24,
        SURF_GROUND as u32,
        "EV_IMPACT.a's high byte is the surface kind, and an arrow dropped \
         onto open ground met the ground"
    );
    // One quantum of slack an axis: the stop point is the sample the loop
    // broke on, not the shooter's own cell, so it may land a quantum
    // either side. Slack this tight still cannot absorb a swap — the two
    // axes are thousands of quanta apart.
    let (got_x, got_z) = ((im.a & 0x000F_FFFF) as i32, im.b as i32);
    assert!(
        (got_x - want_x).abs() <= 1,
        "EV_IMPACT.a's low 24 bits are the impact's X ({want_x}), got \
         {got_x} — if this reads as the Z ({want_z}), the axes are \
         transposed at the push site"
    );
    assert!(
        (got_z - want_z).abs() <= 1,
        "EV_IMPACT.b is the impact's Z ({want_z}), got {got_z} — if this \
         reads as the X ({want_x}), the axes are transposed at the push site"
    );

    // `c` signed, which no other field on this lane is: the ground under
    // the shooter may be below datum, and the whole point of carrying the
    // two's-complement pattern is that such a mark still lands there.
    let ground_q = (terrain::height(SEED, want_x as f32 * POS_XZ_Q, want_z as f32 * POS_XZ_Q)
        / POS_Y_Q) as i32;
    let got_y = im.c as i32;
    assert!(
        (got_y - ground_q).abs() <= ARROW_STEP_Q,
        "EV_IMPACT.c is the impact's Y in POS_Y_Q quanta ({ground_q} is \
         the ground here), got {got_y}. A y read off the wrong axis, or \
         read unsigned where the ground is below datum, lands here."
    );
}

/// **EV_FIRE names how long the fire burns and its x, then z, then y** —
/// `EV_IMPACT`'s point, at the foot of a fire arrow dropped straight down.
#[test]
fn fire_names_its_burn_and_x_then_z_then_y() {
    const DOWN: u8 = 0;
    const BOW: u16 = 5;
    const FIRE_ARROW: u16 = 6;
    /// Fifteen seconds, both ends, a number no coordinate here can be.
    const BURN: u16 = 450;

    let mut w = duel_world();
    w.combat.ranged[BOW as usize] = RangedDef {
        damage: 30,
        ammo: [FIRE_ARROW, NO_ITEM, NO_ITEM, NO_ITEM],
        rate_ticks: 60,
        rate_sub: 0,
        hitscan: false,
        range_mm: 60_000,
        structure: 0,
        head_pct: 150,
        limb_pct: 50,
        magazine: 0,
        reload_ticks: 0,
        mag_slot: NO_MAG,
        draw_ticks: 0,
        gun: Default::default(),
    };
    w.combat.ammo[FIRE_ARROW as usize] = AmmoDef {
        speed_mmpt: 1_333,
        drop_mmpt2: 22,
        damage_pct: 80,
        fire_ticks: [BURN, BURN],
        blast: Default::default(),
        ..Default::default()
    };
    w.players[0].inv[0] = ItemStack {
        item: BOW,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: FIRE_ARROW,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[1].dead = true;
    w.players[1].active = false;
    let (want_x, want_z) = (w.players[0].body.qx, w.players[0].body.qz);
    assert_ne!(want_x, want_z, "a diagonal would hide a swap");

    w.tick(&[Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq: 1,
            buttons: BTN_PRIMARY,
            yaw: YAW,
            pitch: DOWN,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    until(&mut w, EV_FIRE);
    let ev = only(&w, EV_FIRE);
    let (burn, got_x) = sim_core::world::fire_parts(ev.a);
    assert_eq!(burn, BURN, "EV_FIRE.a's high bits are the ticks it burns");
    assert!(
        (got_x - want_x).abs() <= 1,
        "EV_FIRE.a's low 20 bits are the fire's X ({want_x}), got {got_x}"
    );
    assert!(
        (ev.b as i32 - want_z).abs() <= 1,
        "EV_FIRE.b is the fire's Z ({want_z}), got {}",
        ev.b as i32
    );
    let feet_y = w.players[0].body.qy;
    assert!(
        (ev.c as i32 - feet_y).abs() <= 3,
        "EV_FIRE.c is the fire's Y, on the ground the archer stands on \
         ({feet_y}), got {}",
        ev.c as i32
    );
}

/// One tick of a falling arrow, in `POS_Y_Q` quanta — the slack the Y
/// check above allows, stated as the sample spacing rather than guessed.
/// The stop point is the first sample *under* the surface, so it may sit
/// up to one segment below it.
const ARROW_STEP_Q: i32 = 200;

/// `EV_HIT: a = attacker player id, b = victim player id, c = the rung
/// packed over the damage` (v58).
///
/// The sharpest case in the lane: `a` and `b` are the same kind of thing,
/// so nothing but the values distinguishes them.
#[test]
fn hit_names_the_attacker_then_the_victim_then_the_damage() {
    let mut w = duel_world();
    until(&mut w, EV_HIT);
    let hit = only(&w, EV_HIT);
    distinct3(hit, "EV_HIT");
    assert_eq!(hit.a, ATTACKER, "EV_HIT.a is the ATTACKER, not the victim");
    assert_eq!(hit.b, VICTIM, "EV_HIT.b is the VICTIM, not the attacker");
    // `c` is packed since v58, so it is read through the same accessors
    // the server uses. Asserting on the raw `c` would pin the layout in
    // two places and let them disagree.
    assert_eq!(
        sim_core::world::hit_damage(hit.c),
        DAMAGE as u16,
        "EV_HIT.c's low half is the damage dealt"
    );
    // A swing has no line to cross, so the identity rung is the truth here
    // rather than a default that happens to look right — `part_damage`'s
    // own doc says melee never asks the ladder.
    assert_eq!(
        sim_core::world::hit_part(hit.c),
        sim_core::collide::Part::Chest,
        "a swing pays the identity rung"
    );
    // And the pack is not degenerate: `DAMAGE` must not itself be a value
    // that could be mistaken for the part half. Same discipline as
    // `distinct_halves`, one field narrower.
    assert!(
        hit.c >> sim_core::world::HIT_PART_SHIFT != hit.c & 0xffff,
        "EV_HIT.c carries the same number in both halves, so this check \
         cannot see the pack reversed. Move the fixture, not the assertion."
    );
}

/// `EV_HURT: a = victim id, b = bearing sector toward the attacker,
/// c = damage`.
///
/// `EV_HIT`'s mirror, and the transposition to fear is between the two
/// events rather than inside one: `EV_HIT.a` is the attacker and this one's
/// is the victim, so a copy-paste of the emit line one row up sends the
/// arrow marker to the person who fired it and leaves the person who was
/// shot with nothing. That swap is invisible to the golden (both are `u32`
/// ids), invisible to the replay (the queue is out of `state_hash`) and
/// invisible to clippy.
///
/// The sector is asserted as a **number**, not as a re-run of
/// `bearing_sector`: the fixture stands the victim one metre along the
/// attacker's facing at `YAW = 0`, which is `+Z`, so the attacker is due
/// SOUTH of the body that was hit and south is sector 8 of 16. A flipped
/// axis, a swapped quadrant, or a delta taken attacker-minus-victim where
/// it should be the other way all land somewhere else.
#[test]
fn hurt_names_the_victim_then_the_bearing_then_the_damage() {
    let mut w = duel_world();
    until(&mut w, EV_HURT);
    let hurt = only(&w, EV_HURT);
    distinct3(hurt, "EV_HURT");
    assert_eq!(
        hurt.a, VICTIM,
        "EV_HURT.a is the VICTIM — this is the half of the blow addressed \
         to the person it happened to. `EV_HIT.a` is the attacker; if this \
         is too, the server unicasts the direction back to the shooter."
    );
    assert_eq!(
        hurt.b,
        8,
        "EV_HURT.b is the bearing sector from the victim TOWARD the \
         attacker, clockwise from north out of {} sectors. The fixture \
         puts the attacker due south of the victim, which is 8.",
        sim_core::combat::HURT_SECTORS
    );
    assert_eq!(hurt.c, DAMAGE, "EV_HURT.c is the damage dealt");
}

/// `EV_HEALTH: a = player id, b = hp after the change, c = max hp`.
///
/// `b` and `c` are both hp readings, and a swap would draw a full bar on a
/// wounded body — so the check must run on a tick where they differ.
#[test]
fn health_names_the_player_then_hp_then_max() {
    let mut w = duel_world();
    until(&mut w, EV_HEALTH);
    let health = only(&w, EV_HEALTH);
    distinct3(health, "EV_HEALTH");
    assert_eq!(health.a, VICTIM, "EV_HEALTH.a is whose body this is");
    assert_eq!(
        health.b,
        FIXTURE_HP - DAMAGE,
        "EV_HEALTH.b is hp AFTER the change, not the max"
    );
    assert_eq!(health.c, FIXTURE_HP, "EV_HEALTH.c is max hp, not current");
}

/// `EV_HIT` and `EV_HEALTH` ride the same strike, and the pair is where a
/// cross-event swap would hide: both carry a player id in `a`, and they
/// are deliberately *different* players — attacker for the hitmarker,
/// victim for the bar.
#[test]
fn the_hit_and_the_health_name_opposite_players() {
    let mut w = duel_world();
    until(&mut w, EV_HIT);
    let hit = only(&w, EV_HIT);
    let health = only(&w, EV_HEALTH);
    assert_eq!(hit.a, ATTACKER);
    assert_eq!(health.a, VICTIM);
    assert_ne!(
        hit.a, health.a,
        "EV_HIT is the attacker's fact and EV_HEALTH is the victim's — if \
         they ever name the same player, one of them is emitting the wrong id"
    );
}

/// `EV_WOUNDED: a = player id, b = ticks until the roll, c = chance of
/// getting up, per mille` (wounded v0).
///
/// Three fields, three different magnitudes: an id under 256 here, a clock
/// in the 1,200–1,500 band, odds in the 200–450 band. A swap of any pair
/// puts a number outside its band, and the check below asks each field for
/// its own.
#[test]
fn wounded_names_the_body_then_the_clock_then_the_odds() {
    let mut w = duel_world();
    // One blow from the floor: the fixture spear is not a one-hit kill on
    // a full body, and the event under test is the one on the LETHAL blow.
    w.players[1].hp = 1;
    until(&mut w, EV_WOUNDED);
    let e = only(&w, EV_WOUNDED);
    distinct3(e, "EV_WOUNDED");
    assert_eq!(e.a, VICTIM, "EV_WOUNDED.a is the body that went down");
    assert!(
        (WOUND_MIN_TICKS..=WOUND_MAX_TICKS).contains(&e.b),
        "EV_WOUNDED.b is the clock, in ticks: {}",
        e.b
    );
    let v = &w.players[1];
    assert_eq!(
        e.c,
        recover_chance_pm(v.food, v.water, w.survival.max_food, w.survival.max_water),
        "EV_WOUNDED.c is the chance, per mille, read off the meters"
    );
    assert!(v.wounded && !v.dead, "the body is down and not dead");
    assert_eq!(v.hp, WOUNDED_HP, "with the crawl's hp");
    assert_eq!(v.deaths, 0, "and it has not died");
    assert_eq!(
        count(&w, EV_DEATH),
        0,
        "a wound is not a death, so no feed line"
    );
    assert_eq!(
        w.players[1].wound_until,
        w.tick - 1 + e.b as u64,
        "b names the roll's tick"
    );
}

/// `EV_RECOVERED: a = player id, b = the chance the roll was made against,
/// per mille, c = the hp the body stands up with`.
///
/// The roll is a hash the test cannot rig, so the clock is moved to a tick
/// the hash is known to favour — the field is `pub` for exactly this kind
/// of test — and the attacker stands down while it runs.
#[test]
fn recovered_names_the_body_then_the_odds_then_the_hp() {
    let mut w = duel_world();
    w.players[1].hp = 1;
    until(&mut w, EV_WOUNDED);
    let v = w.players[1];
    let chance = recover_chance_pm(v.food, v.water, w.survival.max_food, w.survival.max_water);
    // The next tick to run is `w.tick`; find one soon after it that rolls
    // a recovery and aim the clock at it.
    let lucky = (w.tick..w.tick + 200)
        .find(|&t| recovers(SEED, VICTIM, t, chance))
        .expect("a 20%+ roll lands inside 200 tries");
    w.players[1].wound_until = lucky;
    // The attacker stands down: a bare `tick(&[])` re-applies the stored
    // frame, and a spear that keeps swinging finishes a crawl at 10 hp
    // long before any roll.
    w.players[0].frame = InputFrame::default();
    while w.tick <= lucky {
        w.tick(&[]);
    }
    let e = only(&w, EV_RECOVERED);
    distinct3(e, "EV_RECOVERED");
    assert_eq!(e.a, VICTIM, "EV_RECOVERED.a is the body that got up");
    assert_eq!(
        e.b, chance,
        "EV_RECOVERED.b is the chance it was rolled against"
    );
    assert_eq!(
        e.c, WOUNDED_HP as u32,
        "EV_RECOVERED.c is the hp it stands with"
    );
    let v = &w.players[1];
    assert!(!v.wounded && !v.dead, "the body is standing");
    assert_eq!(
        v.rewound_until,
        lucky + sim_core::wound::REWOUND_TICKS,
        "and owes the minute"
    );
    assert_eq!(count(&w, EV_DEATH), 0);
}

/// `EV_DEATH: a = the player who died, b = the player who killed them`.
///
/// Both fields are player ids. Swap them and every kill feed credits the
/// corpse.
#[test]
fn death_names_the_dead_then_the_killer() {
    let mut w = duel_world();
    until(&mut w, EV_DEATH);
    let death = only(&w, EV_DEATH);
    assert_ne!(
        death.a, death.b,
        "EV_DEATH carries the same id twice, so this check cannot see a swap"
    );
    assert_eq!(death.a, VICTIM, "EV_DEATH.a is the player who DIED");
    assert_eq!(death.b, ATTACKER, "EV_DEATH.b is the player who KILLED");
    assert_eq!(w.players[1].deaths, 1, "and the body actually died");
}

/// The first cell holding `kind`, scanned off `terrain::scatter` rather
/// than typed in: a cell that held a barrel at one seed and one weight
/// table is a fixture that silently stops meaning what it says. Returns
/// the slot's world position and its cell, because the swinger is stood
/// exactly on it — a ray that starts inside an occupant's volume enters it
/// at once (`melee::cylinder_span`), so the swing lands without this fixture
/// also having to reproduce a yaw. A slot shorter than the eye needs the
/// swing pitched down onto it (`until_looking`).
fn scanned_slot(w: &World, kind: terrain::Occupant) -> (f32, f32, u16, u16) {
    let span = (terrain::ISLAND_SIZE / terrain::CELL_SIZE) as i32;
    for cz in 0..span {
        for cx in 0..span {
            let s = terrain::scatter(SEED, &w.scatter, &w.haven, cx, cz);
            // A tree grown at the wipe (tree ages v0): a young one stands
            // at a sapling's size, which is a different swing.
            let grown = kind != terrain::Occupant::Tree
                || gather::wild_grown_at(SEED, cx as u16, cz as u16) == 0;
            if s.occupant == kind && grown {
                return (s.x, s.z, cx as u16, cz as u16);
            }
        }
    }
    panic!("no {kind:?} on this island — the scatter table changed under this gate");
}

/// `EV_SLOT_HARVESTED: a = cell key, b = terrain occupant ordinal`, on a
/// barrel.
///
/// The barrel is the reason the field had to be named rather than
/// counted: it has no row in the gather table at all, so the old
/// "gatherable index" reading had no value it could honestly carry.
#[test]
fn slot_harvested_on_a_barrel_names_the_cell_then_the_occupant() {
    let mut w = duel_world();
    w.loot = LootContent::probe_fixture();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::BarrelSlot);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    // Standing on a barrel 0.96 m tall with a 1.5 m eye: the swing has to
    // look straight down to enter it (pitch 0 is the LUT's bottom).
    until_looking(&mut w, EV_SLOT_HARVESTED, 0);
    let ev = only(&w, EV_SLOT_HARVESTED);
    assert_ne!(
        ev.a, ev.b,
        "EV_SLOT_HARVESTED carries the same value twice, so this check \
         cannot see a swap"
    );
    assert_eq!(
        ev.b,
        terrain::Occupant::BarrelSlot as u32,
        "EV_SLOT_HARVESTED.b is the occupant ordinal, not the cell"
    );
    assert_eq!(
        ev.a,
        cell_key(cx, cz),
        "EV_SLOT_HARVESTED.a is the cell key, not the occupant"
    );
}

/// The same event on a node, and the reason this test is not redundant
/// with the barrel above: a tree is occupant **1** and gather-table row
/// **0**. The two readings of field `b` differ by exactly one, which is
/// the quietest possible wrong value — every `u32` check passes, the
/// encoder is untouched so `test_protocol_golden` is green, and the ring
/// is outside `state_hash` so `test_replay` is green. Only a fixture that
/// knows which number it wants can see it.
#[test]
fn slot_harvested_on_a_node_names_the_occupant_not_the_table_row() {
    let mut w = duel_world();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::Tree);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    until(&mut w, EV_SLOT_HARVESTED);
    let ev = only(&w, EV_SLOT_HARVESTED);
    assert_eq!(
        ev.b,
        terrain::Occupant::Tree as u32,
        "EV_SLOT_HARVESTED.b is the occupant ordinal (Tree = 1), not the \
         gather-table row (Tree = 0)"
    );
    assert_ne!(ev.b, 0, "the table row and the ordinal have been confused");
    assert_eq!(
        ev.a,
        cell_key(cx, cz),
        "EV_SLOT_HARVESTED.a is the cell key"
    );
}

/// `EV_STUMP_GRUBBED: a = cell key, b = c = 0`, on the stump a fell left.
#[test]
fn stump_grubbed_names_the_cell() {
    let mut w = duel_world();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::Tree);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    until(&mut w, EV_SLOT_HARVESTED);
    let (tool, _) = w.gather.nodes[gather::STUMP_NODE].tools[0];
    w.players[0].inv[0] = ItemStack {
        item: tool,
        count: 1,
        cond: w.gather.cond_max_of(tool),
        skin: 0,
        ..ItemStack::EMPTY
    };
    // The stump is shin-high under the swinger's feet: look straight down.
    until_looking(&mut w, EV_STUMP_GRUBBED, 0);
    let ev = only(&w, EV_STUMP_GRUBBED);
    assert_eq!(ev.a, cell_key(cx, cz), "EV_STUMP_GRUBBED.a is the cell key");
    assert_eq!(ev.b, 0, "EV_STUMP_GRUBBED.b is reserved and must stay zero");
    assert_eq!(ev.c, 0, "EV_STUMP_GRUBBED.c is reserved and must stay zero");
    assert_eq!(
        count(&w, EV_SLOT_HARVESTED),
        0,
        "a grub is not a second fell"
    );
}

/// `EV_NODE_STAGE: a = cell key, b = stage, c = terrain occupant ordinal`, on
/// a stone node's first crumble. Three different numbers from three spaces,
/// so a swap of any two shows.
#[test]
fn node_stage_names_the_cell_then_the_stage_then_the_occupant() {
    let mut w = duel_world();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::StoneNode);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    until_looking(&mut w, EV_NODE_STAGE, 0);
    let ev = only(&w, EV_NODE_STAGE);
    assert_eq!(ev.a, cell_key(cx, cz), "EV_NODE_STAGE.a is the cell key");
    assert_eq!(
        ev.b, 1,
        "EV_NODE_STAGE.b is the stage: the first crumble is 1"
    );
    assert_eq!(
        ev.c,
        terrain::Occupant::StoneNode as u32,
        "EV_NODE_STAGE.c is the occupant ordinal"
    );
    assert_eq!(count(&w, EV_SLOT_HARVESTED), 0, "a crumble is not a break");
}

/// `EV_BAG_DROPPED: a = backpack id, b = the player whose body it came off`.
///
/// Two small integers from different spaces — bag ids and player ids both
/// start at 1, which is exactly the shape that hides a swap.
#[test]
fn bag_dropped_names_the_bag_then_the_body() {
    let mut w = duel_world();
    arm_victim_with_junk(&mut w);
    until(&mut w, EV_BAG_DROPPED);
    let bag = only(&w, EV_BAG_DROPPED);
    assert_ne!(
        bag.a, bag.b,
        "EV_BAG_DROPPED carries the same value twice, so this check cannot \
         see a swap"
    );
    assert_eq!(
        bag.b, VICTIM,
        "EV_BAG_DROPPED.b is the body the bag came off, not the bag id"
    );
    assert_eq!(
        bag.a,
        w.backpacks.next_id() - 1,
        "EV_BAG_DROPPED.a is the backpack id, not the body"
    );
}

/// `EV_GATHER: a = player id, b = item index << 16 | units actually added`.
///
/// The packed field is the risk rather than a swap of two roles: high half
/// is the item, low half is the count, and nothing but this says which way
/// round.
#[test]
fn gather_names_the_player_then_item_over_count() {
    let mut w = duel_world();
    arm_victim_with_junk(&mut w);
    until(&mut w, EV_BAG_DROPPED);
    // The attacker is standing on the bag it just made.
    w.tick(&[Command::Loot { id: ATTACKER }]);

    let got = only(&w, EV_GATHER);
    assert_eq!(got.a, ATTACKER, "EV_GATHER.a is who gained the items");
    assert_eq!(
        got.b >> 16,
        FILLER as u32,
        "EV_GATHER.b's HIGH half is the item index"
    );
    assert_eq!(
        got.b & 0xffff,
        JUNK_COUNT as u32,
        "EV_GATHER.b's LOW half is the count actually added"
    );
    assert_ne!(
        got.b >> 16,
        got.b & 0xffff,
        "the fixture packs the same value into both halves, so this check \
         cannot see a swapped pack"
    );
}

/// `EV_GATHER_REFUSED: a = player id, b = held item index << 16 |
/// gather::REFUSE_G_* reason` (wire v42).
///
/// Driven through the dead-tool cause rather than the wrong-tool one, and
/// that is discipline 2 at work: `REFUSE_G_TOOL` is 1 and the swinger's id
/// is 1, so the wrong-tool arrangement packs the same number into `a` and
/// `b`'s low half and is blind to that exchange. The broken cause puts
/// (1, 7, 2) in the three seats — all pairwise distinct.
///
/// The arrangement mutates the fixture the way every arrangement here
/// does: the filler item is given a condition ceiling so a zero-condition
/// stack of it reads as DEAD (`gather::swing`'s Q4 guard), and the tree's
/// hand row is zeroed so the fallback pays nothing — the shipped content's
/// own shape since 2026-08-15.
#[test]
fn gather_refused_names_the_player_then_item_over_reason() {
    use sim_core::gather::{REFUSE_G_BROKEN, SWING_INTERVAL_TICKS};

    // A tree with a clear stand point, found the way `tests/gather.rs`
    // finds one: scan the scatter for an isolated one.
    let table = sim_core::terrain::ScatterTable::alpha_default();
    let haven = terrain::haven(SEED);
    let mut found = None;
    // Its box first, then the island: mild ground wherever it lies.
    let hint = (40..216i32).flat_map(|cz| (40..216i32).map(move |cx| (cx, cz)));
    'scan: for (cx, cz) in sim_core::find::mild_cells(SEED, hint) {
        let s = terrain::scatter(SEED, &table, &haven, cx, cz);
        if s.occupant != sim_core::terrain::Occupant::Tree {
            continue;
        }
        let (px, pz) = (s.x - 1.2, s.z);
        let py = terrain::height(SEED, px, pz);
        if (s.y - py).max(py - s.y) > 1.0 || py < 1.0 {
            continue;
        }
        let pcx = (px / sim_core::terrain::CELL_SIZE) as i32;
        let pcz = (pz / sim_core::terrain::CELL_SIZE) as i32;
        let mut rivals = 0;
        for ddz in -1..=1i32 {
            for ddx in -1..=1i32 {
                let n = terrain::scatter(SEED, &table, &haven, pcx + ddx, pcz + ddz);
                let aims = sim_core::gather::node_index(n.occupant).is_some()
                    || n.occupant == sim_core::terrain::Occupant::BarrelSlot;
                if aims && (n.x != s.x || n.z != s.z) {
                    let d2 = (n.x - px) * (n.x - px) + (n.z - pz) * (n.z - pz);
                    if d2 <= 6.25 {
                        rivals += 1;
                    }
                }
            }
        }
        if rivals > 0 {
            continue;
        }
        let (dx, dz) = (s.x - px, s.z - pz);
        let mut best_yaw = 0u16;
        let mut best_dot = f32::MIN;
        for hi in 0..=255u16 {
            let (fx, fz) = yaw_dir(hi << 8);
            let dot = fx * dx + fz * dz;
            if dot > best_dot {
                best_dot = dot;
                best_yaw = hi << 8;
            }
        }
        found = Some(((px, pz), best_yaw));
        break 'scan;
    }
    let ((px, pz), yaw) = found.expect("the seed offers an isolated tree");

    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    for n in w.gather.nodes.iter_mut() {
        n.weak_pct = 0;
        n.hand_yield = 0;
    }
    // The filler item gains a ceiling so a zero-condition stack of it is a
    // DEAD tool rather than a mere non-tool. 123 is distinct from every
    // other value in the check.
    w.gather.cond_max[FILLER as usize] = 123;
    w.dev_spawn = Some((px, pz));
    w.tick(&[Command::Join { id: BODY }]);
    w.players[0].inv[0] = ItemStack {
        item: FILLER,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };

    let mut seq = 1u16;
    let mut steps = 0u32;
    loop {
        w.tick(&[Command::Input {
            id: BODY,
            frame: InputFrame {
                seq,
                buttons: BTN_PRIMARY,
                yaw,
                pitch: 128,
                move_x: 0,
                move_z: 0,
                sel: 0,
                pitch_fine: 0,
            },
            favour: 0,
        }]);
        seq = seq.wrapping_add(1);
        if w.events
            .entries()
            .iter()
            .any(|e| e.code == EV_GATHER_REFUSED)
        {
            break;
        }
        steps += 1;
        assert!(
            steps < SWING_INTERVAL_TICKS as u32 * 4,
            "no EV_GATHER_REFUSED within four swing windows — the cause is \
             broken, not slow"
        );
    }

    let got = only(&w, EV_GATHER_REFUSED);
    distinct3(got, "EV_GATHER_REFUSED");
    distinct_halves(got.b, "EV_GATHER_REFUSED.b (item over reason)");
    assert_eq!(got.a, BODY, "EV_GATHER_REFUSED.a is who swung");
    assert_eq!(
        got.b >> 16,
        FILLER as u32,
        "EV_GATHER_REFUSED.b's HIGH half is the HELD item — the sentence \
         names the torch, never bare hands"
    );
    assert_eq!(
        got.b & 0xffff,
        REFUSE_G_BROKEN,
        "EV_GATHER_REFUSED.b's LOW half is the reason, and a dead tool is \
         REFUSE_G_BROKEN"
    );
}

// ---------------------------------------------------------------------
// The survival lane: EV_VITALS, EV_CONSUMED, EV_DRANK, EV_CONSUME_REFUSED.
//
// `NOW.md` orders the remaining codes by *swap silence* rather than by
// code order, and this is the head of that order. `EV_DRANK` carries two
// small integers that are both plausible in either position (25 units of
// water restored, 20 hp paid for it); `EV_VITALS` carries two packed
// fields of the same shape, meter over ceiling, where a reversal draws a
// full bar on a starving body.
// ---------------------------------------------------------------------

/// One body, under a fixture whose two maxima are distinguishable.
///
/// The maxima are set *before* the join tick because `survival::grant`
/// reads them there — a body is granted its meters at the ceiling, so a
/// fixture edited afterwards would leave the player above its own max.
fn lone_world() -> World {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    // Without the combat fixture `hp_max` is zero, which makes the hp half
    // of every announcement meaningless — `survival.rs`'s own `lone_world`
    // installs it for the same reason.
    w.combat = CombatContent::probe_fixture();
    w.survival = SurvivalContent::probe_fixture();
    w.survival.max_food = MAX_FOOD;
    w.survival.max_water = MAX_WATER;
    // The fixture's own consumable row, at an index and a slot that are
    // not zero. See `FOOD_ITEM`.
    w.survival.consumable[FOOD_ITEM as usize] = w.survival.consumable[0];
    w.dev_spawn = Some(w.spawn_pos(BODY));
    w.tick(&[Command::Join { id: BODY }]);
    w
}

/// Step with no command at all until `code` lands.
///
/// The clock is the cause here, not a held button, and a quiet tick is
/// what keeps `only` meaningful: `survival::step` announces vitals when a
/// meter moved, and a swing on the same tick would add a second event
/// from a second cause. Bounded in sim ticks, like `until`.
fn until_quiet(w: &mut World, code: u8) {
    for _ in 0..MAX_STEPS {
        w.tick(&[]);
        if count(w, code) > 0 {
            return;
        }
    }
    panic!("event code {code} never landed in {MAX_STEPS} quiet sim ticks");
}

/// Land the body somewhere it can drink: above the waterline with sea
/// inside `DRINK_REACH_M`. The same scan `survival.rs`'s own tests use —
/// a *shore*, deliberately, because standing on the sea floor is not the
/// case the verb is for.
fn stand_at_the_shore(w: &mut World) {
    let r = DRINK_REACH_M;
    let mut x = 0.0f32;
    while x < terrain::ISLAND_SIZE {
        let mut z = 0.0f32;
        while z < terrain::ISLAND_SIZE {
            let h = terrain::height(SEED, x, z);
            if (terrain::SEA_LEVEL..terrain::BEACH_MAX_H).contains(&h)
                && (terrain::height(SEED, x + r, z) < terrain::SEA_LEVEL
                    || terrain::height(SEED, x - r, z) < terrain::SEA_LEVEL
                    || terrain::height(SEED, x, z + r) < terrain::SEA_LEVEL
                    || terrain::height(SEED, x, z - r) < terrain::SEA_LEVEL)
            {
                w.players[0].body = Body::at(SEED, hv(SEED), x, z);
                return;
            }
            z += 4.0;
        }
        x += 4.0;
    }
    panic!("this island has no coast — the generator changed under this test");
}

/// Land the body where no water is in reach in any direction: the same
/// scan, the other verdict, so the dry refusal is driven against real
/// ground rather than against a disarmed table.
fn stand_inland(w: &mut World) {
    let r = DRINK_REACH_M;
    let mut x = 0.0f32;
    while x < terrain::ISLAND_SIZE {
        let mut z = 0.0f32;
        while z < terrain::ISLAND_SIZE {
            let dry = [(0.0, 0.0), (r, 0.0), (-r, 0.0), (0.0, r), (0.0, -r)]
                .into_iter()
                .all(|(dx, dz)| terrain::height(SEED, x + dx, z + dz) >= terrain::BEACH_MAX_H);
            if dry {
                w.players[0].body = Body::at(SEED, hv(SEED), x, z);
                return;
            }
            z += 4.0;
        }
        x += 4.0;
    }
    panic!("this island is all coast — the generator changed under this test");
}

/// `EV_VITALS: a = player id, b = food << 16 | water, c = max food << 16 |
/// max water`.
///
/// Two packed fields of identical shape, and the reversal that matters is
/// not `b` against `c` but the halves *inside* each: swap them and a
/// starving body draws a full bar, or a full one draws empty. The meters
/// are read back off the world on the tick the event landed rather than
/// pinned to a constant — the clock is still draining, so the only honest
/// statement is that the event agrees with the sim it came from.
#[test]
fn vitals_names_the_player_then_the_meters_then_their_maxima() {
    let mut w = lone_world();
    // The join grants both meters at their ceiling, which would make
    // `b == c` and blind the whole check. Move them apart first.
    w.players[0].food = FOOD_NOW;
    w.players[0].water = WATER_NOW;
    until_quiet(&mut w, EV_VITALS);
    let v = only(&w, EV_VITALS);
    distinct3(v, "EV_VITALS");
    distinct_halves(v.b, "EV_VITALS.b");
    distinct_halves(v.c, "EV_VITALS.c");
    assert_eq!(v.a, BODY, "EV_VITALS.a is whose meters these are");
    assert_eq!(
        v.b >> 16,
        w.players[0].food as u32,
        "EV_VITALS.b's HIGH half is FOOD, and it must agree with the sim"
    );
    assert_eq!(
        v.b & 0xffff,
        w.players[0].water as u32,
        "EV_VITALS.b's LOW half is WATER, and it must agree with the sim"
    );
    assert_eq!(
        v.c >> 16,
        MAX_FOOD as u32,
        "EV_VITALS.c's HIGH half is MAX food, not max water"
    );
    assert_eq!(
        v.c & 0xffff,
        MAX_WATER as u32,
        "EV_VITALS.c's LOW half is MAX water, not max food"
    );
}

/// `EV_DRANK: a = player id, b = water units restored, c = hp the drink
/// cost`.
///
/// Two small integers, either of which is plausible in the other's place —
/// swap them and the client thanks the sea for the twenty points it just
/// took. Both come from the fixture, never from this file.
#[test]
fn drank_names_the_player_then_the_water_then_the_hp_it_cost() {
    let mut w = lone_world();
    let sc = SurvivalContent::probe_fixture();
    stand_at_the_shore(&mut w);
    // A full meter refuses rather than paying hp, so drain it first.
    w.players[0].water = WATER_NOW;
    w.tick(&[Command::Drink { id: BODY }]);
    let d = only(&w, EV_DRANK);
    distinct3(d, "EV_DRANK");
    assert_eq!(d.a, BODY, "EV_DRANK.a is who drank");
    assert_eq!(
        d.b, sc.drink_water as u32,
        "EV_DRANK.b is the WATER restored, not the hp it cost"
    );
    assert_eq!(
        d.c, sc.drink_hp_cost as u32,
        "EV_DRANK.c is the HP the drink cost, not the water it gave"
    );
}

/// `EV_CONSUMED: a = player id, b = item index << 16 | inventory slot`.
///
/// The packed field is the risk: high half is what was eaten, low half is
/// where it was eaten from, and nothing but this says which way round.
#[test]
fn consumed_names_the_player_then_item_over_slot() {
    let mut w = lone_world();
    w.players[0].food = FOOD_NOW;
    w.players[0].water = WATER_NOW;
    w.players[0].inv[FOOD_SLOT as usize] = ItemStack {
        item: FOOD_ITEM,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Consume {
        id: BODY,
        slot: FOOD_SLOT,
    }]);
    let c = only(&w, EV_CONSUMED);
    distinct3(c, "EV_CONSUMED");
    distinct_halves(c.b, "EV_CONSUMED.b");
    assert_eq!(c.a, BODY, "EV_CONSUMED.a is who ate");
    assert_eq!(
        c.b >> 16,
        FOOD_ITEM as u32,
        "EV_CONSUMED.b's HIGH half is the ITEM index"
    );
    assert_eq!(
        c.b & 0xffff,
        FOOD_SLOT as u32,
        "EV_CONSUMED.b's LOW half is the inventory SLOT"
    );
}

/// `EV_CONSUME_REFUSED: a = player id, b = survival::REFUSE_C_*`.
///
/// `c` is always zero here, so `distinct3` cannot apply and a different
/// discipline has to: drive *two different causes* and require `b` to
/// move between them. A field pinned against one reason code would pass
/// just as well if the emit site hard-coded it; requiring two proves `b`
/// is the reason channel rather than a constant, and that `a` is the
/// player in both.
#[test]
fn consume_refused_names_the_player_then_why() {
    let mut w = lone_world();

    // Cause one: an empty slot is not food.
    w.players[0].inv[FOOD_SLOT as usize] = ItemStack::default();
    w.tick(&[Command::Consume {
        id: BODY,
        slot: FOOD_SLOT,
    }]);
    let not_food = only(&w, EV_CONSUME_REFUSED);
    assert_eq!(not_food.a, BODY, "EV_CONSUME_REFUSED.a is who was refused");
    assert_eq!(
        not_food.b, REFUSE_C_NOT_FOOD,
        "EV_CONSUME_REFUSED.b is the reason, and an empty hand is NOT_FOOD"
    );

    // Cause two: dry ground has nothing to drink.
    stand_inland(&mut w);
    w.players[0].water = WATER_NOW;
    w.tick(&[Command::Drink { id: BODY }]);
    let no_water = only(&w, EV_CONSUME_REFUSED);
    assert_eq!(no_water.a, BODY, "EV_CONSUME_REFUSED.a is who was refused");
    assert_eq!(
        no_water.b, REFUSE_C_NO_WATER,
        "EV_CONSUME_REFUSED.b is the reason, and dry ground is NO_WATER"
    );

    assert_ne!(
        not_food.b, no_water.b,
        "two different refusals reported the same reason code — `b` is not \
         carrying the cause, so pinning it against one constant proves nothing"
    );
}

// ---------------------------------------------------------------------
// The refusal family: EV_CRAFT_REFUSED, EV_BUILD_REFUSED,
// EV_DEPLOY_REFUSED.
//
// Three codes, one sentence between them — `a = player id, b = the reason
// ordinal, c = 0` — and together they are the largest emit population in
// the lane by a wide margin: 31 sites for `EV_BUILD_REFUSED`, 18 for
// `EV_DEPLOY_REFUSED`, 6 for `EV_CRAFT_REFUSED`, against 103 pushes in all
// of `sim-core`. Until this section they had no role check of any kind,
// which is the wrong way round: a family this repetitive is exactly where
// a copied-and-edited emit line goes in with its two arguments the wrong
// way round, and every wall stays green when it does.
//
// `EV_CONSUME_REFUSED` above already carries the discipline these three
// need, because `c` is always zero here and `distinct3` therefore cannot
// apply: drive **two different causes** and require `b` to move between
// them. A field pinned against one reason constant would pass just as well
// if the emit site hard-coded it; two causes prove `b` is the reason
// channel and `a` is the player in both.
//
// What is new here is the second half of that discipline, and this lane
// needs it in a way the consume lane did not — see `refused`.
// ---------------------------------------------------------------------

/// One refusal, checked in the seat the sentence gives it.
///
/// The `a != b` guard is not decoration and it is not automatic. This
/// file's fixture builder is player id 4, and `REFUSE_B_REACH` and
/// `REFUSE_D_REACH` are both the ordinal **4** — so "place it out of
/// reach", the most obvious refusal in either table to drive, is precisely
/// the one cause where a swapped `a` and `b` satisfy every assertion below
/// and the check reads green over the bug it exists to find. Discipline 1
/// of this file's header, met by choosing a different cause rather than by
/// weakening the assertion.
///
/// The `c == 0` check is the family's third field stated rather than
/// ignored: `world.rs` gives the refusal codes no role for `c`, and a
/// future emit site that starts smuggling the address into it should have
/// to say so here first.
fn refused(e: SimEvent, who: u32, why: u32, what: &str) {
    assert_ne!(
        who, why,
        "{what}: the reason ordinal and the player id are both {who}, so a \
         swapped `a` and `b` would satisfy every check below. Drive a \
         different cause; do not relax the assertion."
    );
    assert_eq!(e.a, who, "{what}: `a` is who was refused");
    assert_eq!(e.b, why, "{what}: `b` is why");
    assert_eq!(
        e.c, 0,
        "{what}: the refusal family states no role for `c` in world.rs, so \
         it must stay zero — a value here is an undocumented field"
    );
}

/// `EV_CRAFT_REFUSED: a = player id, b = craft::REFUSE_*`.
#[test]
fn craft_refused_names_the_player_then_why() {
    let mut w = lone_world();
    w.craft = CraftContent::probe_fixture();
    // Both causes want an empty hand, and the join must not be trusted to
    // have left one: cause two is "you cannot pay the inputs", which a
    // granted stack would turn into a successful enqueue and a vacuous
    // `only`.
    for s in w.players[0].inv.iter_mut() {
        *s = ItemStack::default();
    }

    // Cause one: a recipe row the table does not have.
    w.tick(&[Command::Craft {
        id: BODY,
        recipe: NO_SUCH_ROW,
        count: 1,
        skin: 0,
    }]);
    let bad_row = only(&w, EV_CRAFT_REFUSED);
    refused(
        bad_row,
        BODY,
        REFUSE_CR_RECIPE,
        "EV_CRAFT_REFUSED (no such recipe)",
    );

    // Cause two: a real recipe, and nothing in hand to pay it with. The
    // fixture's row 0 is station-free and takes three of item 0, so the
    // chain reaches the input test rather than stopping at a station or a
    // full queue.
    w.tick(&[Command::Craft {
        id: BODY,
        recipe: 0,
        count: 1,
        skin: 0,
    }]);
    let broke = only(&w, EV_CRAFT_REFUSED);
    refused(
        broke,
        BODY,
        REFUSE_CR_INPUTS,
        "EV_CRAFT_REFUSED (cannot pay the inputs)",
    );

    assert_ne!(
        bad_row.b, broke.b,
        "two different craft refusals reported the same reason code — `b` \
         is not carrying the cause, so pinning it against one constant \
         proves nothing"
    );
    assert!(
        w.players[0].jobs.iter().all(|j| j.remaining == 0),
        "a refused craft queued a job anyway — the event under test is not \
         announcing a refusal at all"
    );
}

/// `EV_BUILD_REFUSED: a = player id, b = build::REFUSE_B_*`.
///
/// Neither cause may be the reach test: `REFUSE_B_REACH` is 4 and so is
/// `BUILDER`. See `refused`.
#[test]
fn build_refused_names_the_player_then_why() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);

    // Cause one: a piece row the table does not have.
    w.tick(&[Command::Place {
        id: BUILDER,
        row: NO_SUCH_ROW,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
        freehand: false,
        plate: 0,
    }]);
    let bad_row = only(&w, EV_BUILD_REFUSED);
    refused(
        bad_row,
        BUILDER,
        REFUSE_B_PIECE,
        "EV_BUILD_REFUSED (no such piece row)",
    );

    // Cause two: the placement `builder_world` was arranged to make legal
    // in every other respect — the cell is one `foundation_terrain_ok`
    // accepted and the body is standing on it — with the payment taken
    // away. `REFUSE_B_COST` is the last test in the chain, so reaching it
    // is also a statement that the seven before it passed.
    for s in w.players[0].inv.iter_mut() {
        *s = ItemStack::default();
    }
    w.tick(&[Command::Place {
        id: BUILDER,
        row: PIECE_FOUNDATION,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
        freehand: false,
        plate: 0,
    }]);
    let broke = only(&w, EV_BUILD_REFUSED);
    refused(
        broke,
        BUILDER,
        REFUSE_B_COST,
        "EV_BUILD_REFUSED (cannot pay)",
    );

    assert_ne!(
        bad_row.b, broke.b,
        "two different build refusals reported the same reason code — `b` \
         is not carrying the cause, so pinning it against one constant \
         proves nothing"
    );
    assert_eq!(
        w.pieces.len(),
        0,
        "a refused placement put a piece in the world — the event under \
         test is not announcing a refusal at all"
    );
}

/// `EV_DEPLOY_REFUSED: a = player id, b = deploy::REFUSE_D_*`.
///
/// Neither cause may be the reach test here either: `REFUSE_D_REACH` is
/// also 4. See `refused`.
#[test]
fn deploy_refused_names_the_player_then_why() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);

    // Cause one: a deployable row the table does not have.
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: NO_SUCH_ROW,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    let bad_row = only(&w, EV_DEPLOY_REFUSED);
    refused(
        bad_row,
        BUILDER,
        REFUSE_D_KIND,
        "EV_DEPLOY_REFUSED (no such deployable row)",
    );

    // Cause two: a real hearth at an address off the top of the build
    // stack. A level past `MAX_BUILD_LEVELS` is a client-driven value the
    // sim must refuse by event rather than by index, which is the half of
    // wall 4 this lane carries.
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: DEPLOY_HEARTH,
        cx,
        cz,
        level: u8::MAX,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    let no_spot = only(&w, EV_DEPLOY_REFUSED);
    refused(
        no_spot,
        BUILDER,
        REFUSE_D_SPOT,
        "EV_DEPLOY_REFUSED (no such address)",
    );

    assert_ne!(
        bad_row.b, no_spot.b,
        "two different deploy refusals reported the same reason code — `b` \
         is not carrying the cause, so pinning it against one constant \
         proves nothing"
    );
    assert_eq!(
        w.deploys.len(),
        0,
        "a refused deployment put a deployable in the world — the event \
         under test is not announcing a refusal at all"
    );
}

// ---------------------------------------------------------------------
// The build/deploy lane: EV_PIECE_PLACED, EV_DEPLOY_PLACED, EV_STOCK,
// EV_DOOR.
//
// This is where the reference's own history is loudest. `EV_STOCK` is the
// one code in the lane whose `a`/`b` convention is *inverted* relative to
// every addressed neighbour — the player is `a` and the cell key is `b`,
// where `EV_PIECE_PLACED`, `EV_DEPLOY_PLACED`, `EV_DOOR` and
// `EV_STRUCT_HIT` all put the cell key in `a`. A reader tidying the doc
// comments into consistency would "correct" it into a bug, and nothing
// downstream would object: both fields are `u32`, the encoder's bytes do
// not move, and the ring is not in `state_hash`.
// ---------------------------------------------------------------------

/// A cell whose center takes a foundation, found by asking the sim's own
/// rule rather than by typing a coordinate that held at one seed. Skips
/// cells where `cx == cz`, because the cell key is `cx << 16 | cz` and a
/// key with equal halves cannot show the pack reversed.
fn buildable_cell(seed: u64) -> (u16, u16) {
    let (hx, hz) = sim_core::find::build_hint(seed, 500, 500);
    for r in 0..64i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dz.abs() != r {
                    continue;
                }
                let cx = (hx + dx).clamp(0, 2047) as u16;
                let cz = (hz + dz).clamp(0, 2047) as u16;
                if cx == cz {
                    continue;
                }
                let (x, z) = (
                    (cx as f32 + 0.5) * BUILD_CELL_M,
                    (cz as f32 + 0.5) * BUILD_CELL_M,
                );
                if foundation_terrain_ok(seed, hv(seed), x, z) {
                    return (cx, cz);
                }
            }
        }
    }
    panic!("no buildable cell within 64 cells — the generator changed under this test");
}

/// One builder, standing on a buildable cell with the fixture's build and
/// deploy tables installed and enough of every input item to pay for the
/// whole arrangement. Returns the cell it is standing on.
///
/// Takes the `World` by `&mut` and never returns one. It used to return
/// `(World, u16, u16)`, and a `World` inside a returned tuple is a second
/// one in the frame: an unoptimized build cannot elide the move out of the
/// tuple, so every test here overflowed its thread stack under a plain
/// `cargo test` while `--release` — what `ci/gates.sh` runs — quietly
/// elided the copy and stayed green on an unmeasured margin. `duel_world`
/// returns a bare `World`, which is constructible in place; a tuple is not.
/// Same discipline `combat.rs` states, and this file has now learned it
/// twice.
fn builder_world(w: &mut World) -> (u16, u16) {
    w.gather = GatherContent::probe_fixture();
    w.combat = CombatContent::probe_fixture();
    w.build = BuildContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.tick(&[Command::Join { id: BUILDER }]);
    let (cx, cz) = buildable_cell(SEED);
    let (x, z) = (
        (cx as f32 + 0.5) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    // The fixture's costs: the wood pieces are paid in item 0, the stone
    // ones (the floor this arrangement's second storey stands on) in item
    // 1, the hearth in item 2, the door in item 4, the code lock in item 7.
    // Generous on purpose — a refusal for want of wood would be this
    // fixture's bug, not the sim's. Slot 4 is left free on purpose: the
    // oven test below stocks the fire's own item there.
    for (slot, item) in [(0usize, 0u16), (1, 1), (2, 2), (3, 4), (5, 7)] {
        w.players[0].inv[slot] = ItemStack {
            item,
            count: 200,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
    }
    (cx, cz)
}

/// The storey the addressed checks read: a foundation on the ground, a wall
/// on its low-x edge, and a floor on top of the wall — so `UPPER` is a real,
/// supported level rather than a number the test asserts about an empty
/// column. The wall is not decoration: `build.rs`'s support rule v0 carries
/// a floor on *an edge piece under one of the cell's four sides*, so a
/// foundation alone refuses the storey with `REFUSE_B_SPOT`'s neighbour,
/// `REFUSE_B_SUPPORT`. Leaves the world standing on the tick the floor
/// landed.
fn stand_a_storey(w: &mut World, cx: u16, cz: u16) {
    place_piece(w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(w, PIECE_WALL, cx, cz, GROUND, LOC_EDGE_XLO);
    place_piece(w, PIECE_FLOOR, cx, cz, UPPER, LOC_PLANE);
}

/// Stand everyone on `UPPER`'s floor (the one the door at `(cx, cz, UPPER,
/// DOOR_EDGE)` hangs from): what stands on a storey is put there and worked
/// from that storey (`reach.rs`), never from the ground under its floor.
fn up_a_storey(w: &mut World, cx: u16, cz: u16) {
    let rec = sim_core::deploy::DeployRec {
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        ..Default::default()
    };
    let (x, z) = sim_core::build::anchor(cx, cz, DOOR_EDGE);
    let floor =
        sim_core::reach::Target::door(SEED, hv(SEED), w.pieces.cols(), &rec, (x, z + 1.0)).base_y;
    for p in w.players.iter_mut().filter(|p| p.active) {
        p.body.qy = sim_core::movement::quant_y(floor);
    }
}

/// Place a piece and leave the world standing on the tick it landed.
fn place_piece(w: &mut World, row: u16, cx: u16, cz: u16, level: u8, loc: u8) {
    let before = w.pieces.len();
    w.tick(&[Command::Place {
        id: BUILDER,
        row,
        cx,
        cz,
        level,
        loc,
        freehand: false,
        plate: 0,
    }]);
    assert_eq!(
        w.pieces.len(),
        before + 1,
        "piece row {row} did not place at ({cx}, {cz}) level {level} loc \
         {loc} — the fixture, not the mechanic"
    );
}

/// Stand everyone on the floor of `level` in the column: a deployable goes
/// where its placer can see (`World::deploy_seen`), never through the
/// floor of the storey it goes on.
fn stand_on_level(w: &mut World, cx: u16, cz: u16, level: u8) {
    let plate = w.pieces.cols().plate(cx, cz).unwrap_or(0);
    let floor = sim_core::build::column_floor_y(SEED, hv(SEED), cx, cz, plate)
        + sim_core::build::level_y(level);
    for p in w.players.iter_mut().filter(|p| p.active) {
        p.body.qy = sim_core::movement::quant_y(floor);
    }
}

/// Bolt the code lock onto the door at the address. Its own helper
/// because a lock mints **no** deploy record — it is a record about one
/// (`lock.rs`) — so `place_deploy`'s "the store grew by one" assertion is
/// the wrong check for it, and the right one is that the lock store grew.
fn bolt_lock(w: &mut World, cx: u16, cz: u16, level: u8, loc: u8) {
    if level != GROUND {
        stand_on_level(w, cx, cz, level);
    }
    let before = w.deploys.locks().len();
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: DEPLOY_LOCK,
        cx,
        cz,
        level,
        loc,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(
        w.deploys.locks().len(),
        before + 1,
        "the code lock did not bolt onto the door at ({cx}, {cz}) level \
         {level} loc {loc} — the fixture, not the mechanic"
    );
}

/// Place a deployable and leave the world standing on the tick it landed.
fn place_deploy(w: &mut World, row: u16, cx: u16, cz: u16, level: u8, loc: u8) {
    if level != GROUND {
        stand_on_level(w, cx, cz, level);
    }
    let before = w.deploys.len();
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row,
        cx,
        cz,
        level,
        loc,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(
        w.deploys.len(),
        before + 1,
        "deploy row {row} did not place at ({cx}, {cz}) level {level} loc \
         {loc} — the fixture, not the mechanic"
    );
}

/// The raid stance: one cell west of the target column. Split out of
/// [`raid_until`] so a fixture can also PLACE from it — a wall's soft side
/// faces its placer (hard/soft v0), and a payload test that wants full
/// damage landing must build the wall from where it will swing.
fn stand_at_raid_stance(w: &mut World, cx: u16, cz: u16) {
    let (x, z) = (
        (cx as f32 + 0.5 - RAID_OFFSET_CELLS) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
}

/// Move the builder one cell west of the target column and face it, then
/// swing until `code` lands. The raid posture: the target scan wants an
/// anchor it is aimed at, and a body standing *inside* its own cell is not
/// aiming at that cell's edges.
fn raid_until(w: &mut World, cx: u16, cz: u16, code: u8) {
    stand_at_raid_stance(w, cx, cz);
    let mut seq = 0u16;
    for _ in 0..MAX_STEPS {
        w.tick(&[Command::Input {
            id: BUILDER,
            frame: InputFrame {
                seq,
                buttons: BTN_PRIMARY,
                yaw: RAID_YAW,
                pitch: 128,
                move_x: 0,
                move_z: 0,
                sel: 0,
                pitch_fine: 0,
            },
            favour: 0,
        }]);
        seq = seq.wrapping_add(1);
        if count(w, code) > 0 {
            return;
        }
    }
    panic!("event code {code} never landed in {MAX_STEPS} sim ticks of raiding");
}

/// `EV_PLANT` and `EV_PLANT_GONE` — farming v2's two events. The fixture's
/// fire row is made a planter and three plants go in, so the one read is
/// plant 3 at store index 2: its id, its stage word and its index are three
/// different numbers. It is read as it grows from seed to seedling, and as
/// the builder (id 4) clears it dead (`GONE_CLEARED` = 2).
#[test]
fn plant_names_the_plant_then_its_stage_then_its_index() {
    use sim_core::farm::{FarmContent, GONE_CLEARED, STAGE_DYING, STAGE_SEEDLING, TEND_CLEAR};
    let mut w = World::new(SEED);
    w.cook = CookContent::probe_fixture();
    w.cook.farm = FarmContent::probe_fixture();
    w.cook.farm.crops[0].grow_ticks = 3_000;
    w.cook.farm.ripe_ticks = 30;
    let (cx, cz) = builder_world(&mut w);
    w.deploy.defs[DEPLOY_FIRE as usize].arch = sim_core::deploy::ARCH_PLANTER;
    w.players[0].inv[4] = ItemStack {
        item: 6,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    place_deploy(&mut w, DEPLOY_FIRE, cx, cz, GROUND, LOC_PLANE);
    let host = box_key(cx, cz, GROUND, 0);
    let i = w
        .deploys
        .box_index(host)
        .expect("the planter is a container");
    // A full skin (fixture item 2) in the water slot.
    w.deploys.set_box_slot(
        i,
        0,
        ItemStack {
            item: w.cook.farm.water_vessel,
            count: 1,
            data: sim_core::survival::Water {
                ml: w.cook.farm.water_ml,
                salt: false,
            }
            .data(),
            ..ItemStack::EMPTY
        },
    );
    // Slot 1 holds the fixture's seed (item 1).
    for spot in 0..3 {
        w.tick(&[Command::Plant {
            id: BUILDER,
            slot: 1,
            host,
            spot,
            qx: 0,
            qz: 0,
        }]);
    }
    assert_eq!(w.farm.len(), 3, "three plants went in");
    let third = w.farm.entries()[2].id;
    assert_eq!(third, 3);
    let mut landed = false;
    for _ in 0..600 {
        w.tick(&[]);
        if w.events
            .entries()
            .iter()
            .any(|e| e.code == EV_PLANT && e.a == third)
        {
            landed = true;
            break;
        }
    }
    assert!(landed, "plant 3 never grew past its seed");
    let g = only(&w, EV_PLANT);
    assert_eq!(g.a, third, "EV_PLANT.a is the PLANT ID");
    assert_eq!(
        g.b,
        (STAGE_SEEDLING as u32) << 8,
        "EV_PLANT.b is stage << 8 | flags"
    );
    assert_eq!(g.c, 2, "EV_PLANT.c is the STORE INDEX");

    let mut dying = false;
    for _ in 0..6_000 {
        w.tick(&[]);
        if w.farm.entries()[2].stage == STAGE_DYING {
            dying = true;
            break;
        }
    }
    assert!(dying, "plant 3 never ripened and died");
    w.tick(&[Command::Tend {
        id: BUILDER,
        plant: third,
        act: TEND_CLEAR,
    }]);
    let gone = only(&w, EV_PLANT_GONE);
    assert_eq!(gone.a, third, "EV_PLANT_GONE.a is the PLANT ID");
    assert_eq!(gone.b, GONE_CLEARED as u32, "EV_PLANT_GONE.b is the reason");
    assert_eq!(
        gone.c, BUILDER,
        "EV_PLANT_GONE.c is the hand that cleared it"
    );
}

/// `EV_OVEN` — the fire at the address went in or out, and who did it.
///
/// Three fields and all three are forgeable by transposition: the cell key
/// and the actor are both `u32` and both plausible in `a`, and the level
/// and the lit bit share `b`. So the fixture separates every one of them —
/// the fire stands on `GROUND` while the builder is id 4, and the two
/// presses are read one after the other so the lit bit is seen set AND
/// clear at the same address.
#[test]
fn oven_names_the_cell_then_its_state_then_who_lit_it() {
    let mut w = World::new(SEED);
    w.cook = CookContent::probe_fixture();
    let (cx, cz) = builder_world(&mut w);
    // The fixture's fire costs item 0 to place and item 6 to hold; the
    // builder's kit above carries neither, so stock both here rather than
    // widening a fixture four other tests read.
    w.players[0].inv[4] = ItemStack {
        item: 6,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    place_deploy(&mut w, DEPLOY_FIRE, cx, cz, GROUND, LOC_PLANE);

    // Fuel goes in through the container the oven IS: one unit of item 0,
    // which `CookContent::probe_fixture` burns. Without it the press is a
    // refusal, not an announcement — which is itself asserted below.
    let key = box_key(cx, cz, GROUND, 0);
    let i = w.deploys.box_index(key).expect("the fire is a container");
    w.deploys.set_box_slot(
        i,
        0,
        ItemStack {
            item: 0,
            count: 2,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );

    w.tick(&[Command::Use {
        id: BUILDER,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
    }]);
    let lit = only(&w, EV_OVEN);
    w.tick(&[Command::Use {
        id: BUILDER,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
    }]);
    let out = only(&w, EV_OVEN);

    assert_eq!(
        lit.a,
        cell_key(cx, cz),
        "EV_OVEN.a is the CELL KEY, not the player who struck the match"
    );
    assert_eq!(
        lit.b >> 16,
        GROUND as u32,
        "EV_OVEN.b's high field is LEVEL"
    );
    assert_eq!(
        lit.b & 1,
        1,
        "EV_OVEN.b bit 0 is LIT, and this press lit it"
    );
    assert_eq!(
        lit.c, BUILDER,
        "EV_OVEN.c is the hand that pressed, not the cell"
    );
    assert_ne!(
        lit.a, lit.c,
        "the fixture has the cell key and the actor holding the same value,          so this check cannot see them swapped. Move the fixture, not the          assertion."
    );
    // The same address, the other way: one bit moved and nothing else did,
    // which a swapped or constant field could not reproduce.
    assert_eq!(out.a, lit.a, "the second press is the same fire");
    assert_eq!(out.b & 1, 0, "and it put it out");
    assert_eq!(out.b >> 16, GROUND as u32, "at the same level");
    assert_eq!(out.c, BUILDER, "by the same hand");
}

/// The three sub-fields of an addressed event's packed `b`.
fn unpack(b: u32) -> (u32, u32, u32) {
    (b >> 16, (b >> 8) & 0xff, b & 0xff)
}

/// `EV_PIECE_PLACED: a = build cell key (cx << 16 | cz), b = level << 16 |
/// loc << 8 | piece row`.
///
/// The cell key is `a` here — the convention every addressed event in this
/// lane keeps except `EV_STOCK`.
#[test]
fn piece_placed_names_the_cell_then_level_over_loc_over_row() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, PIECE_EDGE);

    let p = only(&w, EV_PIECE_PLACED);
    let (level, loc, row) = unpack(p.b);
    distinct_triple(level, loc, row, "EV_PIECE_PLACED.b");
    distinct_halves(p.a, "EV_PIECE_PLACED.a (the cell key)");
    assert_eq!(
        p.a,
        cell_key(cx, cz),
        "EV_PIECE_PLACED.a is the CELL KEY, not the builder"
    );
    assert_eq!(p.a >> 16, cx as u32, "the cell key's HIGH half is cx");
    assert_eq!(p.a & 0xffff, cz as u32, "the cell key's LOW half is cz");
    assert_eq!(
        level, UPPER as u32,
        "EV_PIECE_PLACED.b's high field is LEVEL, and this doorway is on \
         the second storey — a check that reads 0 here is reading a field \
         nobody wrote"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_PIECE_PLACED.b's middle field is LOC"
    );
    assert_eq!(
        row, PIECE_DOORWAY as u32,
        "EV_PIECE_PLACED.b's low field is the piece ROW"
    );
}

/// `EV_DEPLOY_PLACED: a = build cell key, b = level << 16 | loc << 8 |
/// row, c = owner player id`.
///
/// Same address shape as the piece, plus an owner in `c` — and the owner
/// is the field that makes this event worth checking, because `a` and `c`
/// are both small integers and a swap puts a cell key where a player id
/// belongs.
#[test]
fn deploy_placed_names_the_cell_then_the_address_then_the_owner() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);

    let d = only(&w, EV_DEPLOY_PLACED);
    distinct3(d, "EV_DEPLOY_PLACED");
    let (level, loc, row) = unpack(d.b);
    distinct_triple(level, loc, row, "EV_DEPLOY_PLACED.b");
    assert_eq!(
        d.a,
        cell_key(cx, cz),
        "EV_DEPLOY_PLACED.a is the CELL KEY, not the owner"
    );
    assert_eq!(
        level, UPPER as u32,
        "EV_DEPLOY_PLACED.b's high field is LEVEL, and this door hangs on \
         the second storey"
    );
    assert_eq!(
        loc, DOOR_EDGE as u32,
        "EV_DEPLOY_PLACED.b's middle field is LOC"
    );
    assert_eq!(
        row, DEPLOY_DOOR as u32,
        "EV_DEPLOY_PLACED.b's low field is the deploy ROW"
    );
    assert_eq!(
        d.c, BUILDER,
        "EV_DEPLOY_PLACED.c is the OWNER player id, not part of the address"
    );
}

/// `EV_KNOCK: a = build cell key, b = level << 16 | loc << 8, c = the
/// player who knocked` and `EV_AUTH: a = build cell key, b = level << 16 |
/// loc << 8 | grant, c = the player now remembered`.
///
/// Driven together because one cause produces both in sequence — a hand
/// the lock does not know presses (knock), then enters the code (auth) —
/// and because the pair is exactly the swap a byte-golden cannot see:
/// both carry a cell key in `a`, an address in `b` and a player in `c`,
/// so a crossed `a`/`c` at either emit site would encode green
/// (`reference/FINDINGS.md` §1 is this bug class).
#[test]
fn knock_and_auth_name_the_door_then_the_player() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);
    bolt_lock(&mut w, cx, cz, UPPER, DOOR_EDGE);
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_SET_CODE,
        code: 1234,
    }]);

    // A second body at the same door, which the lock has never heard of.
    const STRANGER: u32 = BUILDER + 1;
    w.tick(&[Command::Join { id: STRANGER }]);
    let slot = (0..8)
        .find(|&i| w.players[i].active && w.players[i].id == STRANGER)
        .expect("the stranger joined");
    w.players[slot].body = w.players[0].body;

    w.tick(&[Command::Use {
        id: STRANGER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
    }]);
    let k = only(&w, EV_KNOCK);
    distinct_halves(k.a, "EV_KNOCK.a (the cell key)");
    assert_eq!(
        k.a,
        cell_key(cx, cz),
        "EV_KNOCK.a is the CELL KEY of the door, not the knocker"
    );
    let (level, loc, rest) = unpack(k.b);
    assert_eq!(level, UPPER as u32, "EV_KNOCK.b's high field is LEVEL");
    assert_eq!(loc, DOOR_EDGE as u32, "EV_KNOCK.b's middle field is LOC");
    assert_eq!(
        rest, 0,
        "EV_KNOCK carries no state — a knock says somebody is at the door \
         and deliberately not who is allowed through it"
    );
    assert_eq!(k.c, STRANGER, "EV_KNOCK.c is the KNOCKER, not the owner");
    assert_ne!(k.a, k.c, "and the cell key is not the knocker's id");

    w.tick(&[Command::Access {
        id: STRANGER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_ENTER,
        code: 1234,
    }]);
    let a = only(&w, EV_AUTH);
    assert_eq!(
        a.a,
        cell_key(cx, cz),
        "EV_AUTH.a is the CELL KEY of the lock, not the player it remembers"
    );
    let (level, loc, grant) = unpack(a.b);
    assert_eq!(level, UPPER as u32, "EV_AUTH.b's high field is LEVEL");
    assert_eq!(loc, DOOR_EDGE as u32, "EV_AUTH.b's middle field is LOC");
    assert_eq!(
        grant,
        sim_core::lock::GRANT_FULL as u32,
        "EV_AUTH.b's low field is the GRANT, and the main code grants full"
    );
    assert_eq!(
        a.c, STRANGER,
        "EV_AUTH.c is the player now remembered — the SENDER, since this \
         is an own-fact and nobody learns anybody else's rights"
    );
    assert_ne!(
        a.b, a.c,
        "the address and the player are not the same field"
    );
}

/// `EV_DOOR: a = build cell key, b = level << 16 | loc << 8 | has_lock << 2
/// | locked << 1 | open, c = the player whose action changed it`.
///
/// The door's whole state, absolute. `locked` and `open` are two adjacent
/// bits in the same byte and are exactly the pair a swap would hide — so
/// this drives the toggle and requires the two bits to disagree, which is
/// the one-bit form of `distinct_halves`.
#[test]
fn door_names_the_cell_then_its_whole_state_then_who_moved_it() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);

    // A door places bare and closed (lock v1), so the three bits all read
    // 0 and a check taken here could not tell any of them apart. Drive
    // them one verb at a time: bolt the lock on and arm it (has_lock and
    // locked, leaf still shut), then toggle (open, the other two held).
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: DEPLOY_LOCK,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    let bolted = only(&w, EV_DOOR);
    let (_, _, bolted_state) = unpack(bolted.b);
    assert_eq!(
        bolted_state, 4,
        "bolting a lock on sets has_lock ALONE — the leaf did not move and \
         an unarmed lock is not a locked door; it read {bolted_state}"
    );
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_SET_CODE,
        code: 1234,
    }]);
    let armed = only(&w, EV_DOOR);
    let (_, _, armed_state) = unpack(armed.b);
    assert_eq!(
        armed_state,
        4 | 2,
        "arming it sets locked over has_lock, leaf still shut; it read \
         {armed_state}"
    );
    // Unlock again before the toggle, so the reading below has all three
    // bits at different values (1, 0, 1) and no pair of them can be
    // swapped without this test seeing it.
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_UNLOCK,
        code: 0,
    }]);

    w.tick(&[Command::Use {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
    }]);
    let d = only(&w, EV_DOOR);
    let (level, loc, state) = unpack(d.b);
    let (has_lock, locked, open) = ((state >> 2) & 1, (state >> 1) & 1, state & 1);

    assert_ne!(
        locked, open,
        "the fixture has locked and open holding the same bit, so this \
         check cannot see them swapped. Move the fixture, not the assertion."
    );
    assert_eq!(
        has_lock, 1,
        "EV_DOOR.b bit 2 is HAS_LOCK, and the lock is still bolted on"
    );
    assert_eq!(
        d.a,
        cell_key(cx, cz),
        "EV_DOOR.a is the CELL KEY, not the player who moved it"
    );
    assert_eq!(level, UPPER as u32, "EV_DOOR.b's high field is LEVEL");
    assert_eq!(loc, DOOR_EDGE as u32, "EV_DOOR.b's middle field is LOC");
    assert_eq!(open, 1, "EV_DOOR.b bit 0 is OPEN, and the toggle opened it");
    assert_eq!(
        locked, 0,
        "EV_DOOR.b bit 1 is LOCKED, and the unlock before this cleared it \
         — while bit 2 stayed set, because the lock is still bolted on"
    );
    assert_eq!(
        d.c, BUILDER,
        "EV_DOOR.c is the player whose action changed it, not the cell"
    );

    // The three bits moved independently, one verb each: bolt, arm,
    // toggle. Crossing any two of them at the emit site cannot produce
    // this sequence of three readings.
    assert_eq!(
        state,
        4 | 1,
        "and the toggle should add the open bit alone, leaving {state} = 5"
    );
}

/// `EV_STOCK: a = feeder player id, b = hearth cell key, c = level`.
///
/// **The inverted one.** Every other addressed event in this lane puts the
/// cell key in `a`; this puts the player there. It is documented that way
/// (`world.rs`) and the server decodes it that way, so the asymmetry is
/// correct — but it is the single likeliest field in the sim to be
/// "tidied" into consistency by someone reading the doc comments in a
/// block, which is precisely how the reference ecosystem shipped ~27 of
/// these.
///
/// `c` is the level, and it used to be unfalsifiable: a hearth is
/// `PLACE_FOUNDATION`, the whole arrangement sat on level 0, so this seat
/// could only ever read its own zero and a `c` nobody wrote would have
/// passed. `PLACE_FOUNDATION` wants *a plane piece at that level*, and a
/// floor is one — so the hearth now stands on `UPPER` and `c` has a value
/// to be wrong about.
#[test]
fn stock_names_the_feeder_first_and_the_cell_second() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_HEARTH, cx, cz, UPPER, LOC_PLANE);
    w.tick(&[Command::Feed {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
    }]);

    let s = only(&w, EV_STOCK);
    distinct3(s, "EV_STOCK");
    distinct_halves(s.b, "EV_STOCK.b (the cell key)");
    assert_eq!(
        s.a, BUILDER,
        "EV_STOCK.a is the FEEDER — this event is the lane's one inversion, \
         and a cell key here means someone made it match its neighbours"
    );
    assert_eq!(
        s.b,
        cell_key(cx, cz),
        "EV_STOCK.b is the hearth's CELL KEY, not the feeder"
    );
    assert_eq!(
        s.c, UPPER as u32,
        "EV_STOCK.c is the LEVEL fed, and this hearth is upstairs"
    );
}

/// The inversion, asserted as a relationship rather than left implicit in
/// two separate tests.
///
/// `EV_DEPLOY_PLACED` and `EV_STOCK` describe the *same hearth on the same
/// cell*, and they disagree about which field holds what on purpose. If a
/// later edit makes them agree, both of the tests above still pass
/// individually — one of them would simply be asserting the wrong
/// convention. This is the pair check that catches that, and it is
/// `the_hit_and_the_health_name_opposite_players` applied one lane over.
#[test]
fn the_placement_and_the_feed_disagree_about_field_a_on_purpose() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_HEARTH, cx, cz, UPPER, LOC_PLANE);
    let placed = only(&w, EV_DEPLOY_PLACED);
    w.tick(&[Command::Feed {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
    }]);
    let stocked = only(&w, EV_STOCK);

    assert_eq!(
        placed.a,
        cell_key(cx, cz),
        "the placement leads with the cell"
    );
    assert_eq!(stocked.a, BUILDER, "the feed leads with the player");
    assert_ne!(
        placed.a, stocked.a,
        "EV_DEPLOY_PLACED.a and EV_STOCK.a now hold the same kind of thing \
         for one hearth on one cell. One of them has been changed to match \
         the other, and `world.rs` says they differ."
    );
    // And the mirror: the cell key and the player id appear in both
    // events, in opposite seats.
    assert_eq!(
        placed.c, stocked.a,
        "the owner and the feeder are one player"
    );
    assert_eq!(placed.a, stocked.b, "and both name one cell");
}

/// `EV_STRUCT_HIT: a = build cell key, b = STRUCT_DEPLOY_BIT | level << 16
/// | loc << 8 | row, c = damage dealt << 16 | hp left`.
///
/// The raid's progress bar, and the widest payload in the lane: four
/// distinct meanings over three fields, two of them packed. `c` is the pair
/// a swap would hide most expensively — `damage << 16 | left` reversed
/// draws a wall gaining health as it is beaten, and the fixture keeps the
/// halves apart (34 dealt, 66 left) so this check can see it.
///
/// The target is a wood wall on the *low-x edge* of the ground storey, which
/// is what makes `b` readable: a foundation would address 0/0/0 and a check
/// against three zeroes is blind to every permutation of them.
#[test]
fn struct_hit_names_the_cell_then_the_address_then_damage_over_hp_left() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    // Place the wall FROM the raid stance (hard/soft v0): a placement's
    // soft side faces the placer, and this fixture's whole point is the
    // full `STRUCT_DAMAGE` landing — the hard side pays 1 and would make
    // the c-half assertion a test of the side rule instead of the payload.
    stand_at_raid_stance(&mut w, cx, cz);
    place_piece(&mut w, PIECE_WALL, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_STRUCT_HIT);

    let h = only(&w, EV_STRUCT_HIT);
    distinct3(h, "EV_STRUCT_HIT");
    let (level, loc, row) = unpack(h.b & !STRUCT_DEPLOY_BIT);
    distinct_triple(level, loc, row, "EV_STRUCT_HIT.b");
    distinct_halves(h.c, "EV_STRUCT_HIT.c (damage over hp left)");
    distinct_halves(h.a, "EV_STRUCT_HIT.a (the cell key)");

    assert_eq!(
        h.a,
        cell_key(cx, cz),
        "EV_STRUCT_HIT.a is the CELL KEY, not the raider"
    );
    assert_eq!(
        h.b & STRUCT_DEPLOY_BIT,
        0,
        "a PIECE was hit, so STRUCT_DEPLOY_BIT is clear — set it here and \
         the client looks the address up in the wrong store"
    );
    assert_eq!(
        level, GROUND as u32,
        "EV_STRUCT_HIT.b's high field is LEVEL"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_STRUCT_HIT.b's middle field is LOC"
    );
    assert_eq!(
        row, PIECE_WALL as u32,
        "EV_STRUCT_HIT.b's low field is the piece ROW"
    );
    assert_eq!(
        h.c >> 16,
        STRUCT_DAMAGE,
        "EV_STRUCT_HIT.c's HIGH half is the damage DEALT, not the hp left"
    );
    assert_eq!(
        h.c & 0xffff,
        WALL_HP - STRUCT_DAMAGE,
        "EV_STRUCT_HIT.c's LOW half is the hp LEFT, not the damage dealt — \
         reversed, a raided wall appears to heal under the swing"
    );
}

/// `EV_PIECE_REPAIRED: a = build cell key, b = level << 16 | loc << 8 |
/// row, c = healed << 16 | hp now`.
///
/// `EV_STRUCT_HIT` read backwards, and checked against the same wall for
/// exactly that reason: the two events describe one number moving in two
/// directions, and if their `c` halves ever disagreed on which end is
/// which, a client would draw a repaired wall as a damaged one. So this
/// asserts the *shape agreement* as well as the positions — `healed` sits
/// where `damage` sits, `hp now` where `left` does.
///
/// The reversal is the expensive swap here. `healed << 16 | hp` flipped
/// draws a wall dropping to the size of its own repair the moment it is
/// paid for, which reads as a bug in the repair verb rather than in the
/// event, and would be chased in the wrong file.
///
/// The wall is damaged by a real raid rather than a poked store, and the
/// hp before the repair is read out of the store rather than assumed, so
/// however many swings the raid took to land the fixture still knows what
/// the payment was owed to buy back.
#[test]
fn piece_repaired_names_the_cell_then_the_address_then_healed_over_hp() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(&mut w, PIECE_WALL, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_STRUCT_HIT);

    // Let go of the swing first. Held, the button lands another hit on the
    // same tick the repair is applied, and the fixture would be arguing
    // with itself over what the wall's hp was when it was paid for.
    w.tick(&[Command::Input {
        id: BUILDER,
        frame: InputFrame {
            seq: u16::MAX,
            buttons: 0,
            yaw: RAID_YAW,
            pitch: 128,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    let hurt = w
        .pieces
        .find(cx, cz, GROUND, PIECE_EDGE)
        .expect("the raided wall still stands")
        .hp as u32;
    assert!(
        hurt > 0 && hurt < WALL_HP,
        "the fixture must hand the repair a wall that is damaged and \
         standing, not one at {hurt} of {WALL_HP}"
    );
    w.tick(&[Command::Repair {
        id: BUILDER,
        deploy: false,
        cx,
        cz,
        level: GROUND,
        loc: PIECE_EDGE,
    }]);

    let r = only(&w, EV_PIECE_REPAIRED);
    distinct3(r, "EV_PIECE_REPAIRED");
    assert_eq!(
        r.b & STRUCT_DEPLOY_BIT,
        0,
        "a PIECE was mended, so STRUCT_DEPLOY_BIT is clear — set it here \
         and the client mends the door hanging at the same address"
    );
    let (level, loc, row) = unpack(r.b & !STRUCT_DEPLOY_BIT);
    distinct_triple(level, loc, row, "EV_PIECE_REPAIRED.b");
    distinct_halves(r.c, "EV_PIECE_REPAIRED.c (healed over hp now)");
    distinct_halves(r.a, "EV_PIECE_REPAIRED.a (the cell key)");

    assert_eq!(
        r.a,
        cell_key(cx, cz),
        "EV_PIECE_REPAIRED.a is the CELL KEY, not the payer — it is \
         broadcast, and the id of whoever paid is not what an onlooker \
         needs to redraw a wall"
    );
    assert_eq!(
        level, GROUND as u32,
        "EV_PIECE_REPAIRED.b's high field is LEVEL"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_PIECE_REPAIRED.b's middle field is LOC"
    );
    assert_eq!(
        row, PIECE_WALL as u32,
        "EV_PIECE_REPAIRED.b's low field is the piece ROW"
    );
    assert_eq!(
        r.c >> 16,
        WALL_HP - hurt,
        "EV_PIECE_REPAIRED.c's HIGH half is what the payment HEALED, the \
         same seat EV_STRUCT_HIT.c gives the damage dealt"
    );
    assert_eq!(
        r.c & 0xffff,
        WALL_HP,
        "EV_PIECE_REPAIRED.c's LOW half is the hp the piece stands at NOW, \
         the same seat EV_STRUCT_HIT.c gives the hp left — reversed, a \
         repaired wall appears to shrink to the size of its own repair"
    );
}

/// The deployable half of the same code, and the bit that tells the two
/// apart.
///
/// `damage_deploy` sets `STRUCT_DEPLOY_BIT` and `damage_piece` does not,
/// and that single bit is the whole of how a client knows which store the
/// address names. A door and a doorway sit at the *same* address, so
/// dropping the bit does not merely mislabel the hit — it points the client
/// at the piece the door hangs in. Nothing else in the payload could
/// disambiguate them.
#[test]
fn struct_hit_on_a_deployable_sets_the_deploy_bit() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, GROUND, PIECE_EDGE);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_STRUCT_HIT);

    let h = only(&w, EV_STRUCT_HIT);
    distinct3(h, "EV_STRUCT_HIT (deployable)");
    distinct_halves(h.c, "EV_STRUCT_HIT.c (damage over hp left)");
    let (level, loc, row) = unpack(h.b & !STRUCT_DEPLOY_BIT);

    assert_eq!(
        h.b & STRUCT_DEPLOY_BIT,
        STRUCT_DEPLOY_BIT,
        "the DOOR takes the swing, not the doorway it hangs in, so \
         STRUCT_DEPLOY_BIT is set — clear it and the client charges the \
         damage to the piece at the same address"
    );
    assert_eq!(h.a, cell_key(cx, cz), "EV_STRUCT_HIT.a is the CELL KEY");
    assert_eq!(level, GROUND as u32, "the level, under the bit");
    assert_eq!(loc, PIECE_EDGE as u32, "the loc, under the bit");
    assert_eq!(
        row, DEPLOY_DOOR as u32,
        "the low field is the DEPLOY row, read against the deploy table"
    );
    assert_eq!(
        h.c >> 16,
        STRUCT_DAMAGE,
        "the damage DEALT is the high half here too"
    );
    assert_eq!(
        h.c & 0xffff,
        DOOR_HP - STRUCT_DAMAGE,
        "and the hp LEFT the low half — the door's 60, not the wall's 100"
    );
}

/// The deployable half of the repair code, and the same bit doing the same
/// job on the way back up.
///
/// This is the pair `struct_hit_on_a_deployable_sets_the_deploy_bit` makes
/// on the way down, and it has to exist separately because the emit site is
/// a different one: `build::repair`'s, not `damage_deploy`'s. A door and its
/// doorway share one address exactly, so a repair that dropped the bit would
/// not mislabel anything — it would tell every client to redraw the *piece*
/// at full hp while the door it hangs in is the thing that was actually paid
/// for, and the two disagree until something else resyncs the address.
///
/// The row is checked against the deploy table on purpose: `DEPLOY_DOOR` and
/// `PIECE_DOORWAY` are indices into different tables, so a payload carrying
/// the right number from the wrong one is exactly the class of bug the
/// positional gates exist for.
#[test]
fn repairing_a_deployable_sets_the_deploy_bit() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, GROUND, PIECE_EDGE);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_STRUCT_HIT);

    // Let go of the swing, for the piece fixture's reason: held, the next
    // tick lands another hit and the fixture argues with itself about what
    // the door's hp was when it was paid for.
    w.tick(&[Command::Input {
        id: BUILDER,
        frame: InputFrame {
            seq: u16::MAX,
            buttons: 0,
            yaw: RAID_YAW,
            pitch: 128,
            move_x: 0,
            move_z: 0,
            sel: 0,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    let hurt = w
        .deploys
        .find(cx, cz, GROUND, PIECE_EDGE)
        .expect("the raided door still stands")
        .hp as u32;
    assert!(
        hurt > 0 && hurt < DOOR_HP,
        "the fixture must hand the repair a door that is damaged and \
         standing, not one at {hurt} of {DOOR_HP}"
    );
    w.tick(&[Command::Repair {
        id: BUILDER,
        deploy: true,
        cx,
        cz,
        level: GROUND,
        loc: PIECE_EDGE,
    }]);

    let r = only(&w, EV_PIECE_REPAIRED);
    distinct3(r, "EV_PIECE_REPAIRED (deployable)");
    distinct_halves(r.c, "EV_PIECE_REPAIRED.c (healed over hp now)");
    let (level, loc, row) = unpack(r.b & !STRUCT_DEPLOY_BIT);

    assert_eq!(
        r.b & STRUCT_DEPLOY_BIT,
        STRUCT_DEPLOY_BIT,
        "the DOOR was mended, not the doorway it hangs in, so \
         STRUCT_DEPLOY_BIT is set — clear it and every client redraws the \
         piece at the same address as though it had been paid for"
    );
    assert_eq!(r.a, cell_key(cx, cz), "EV_PIECE_REPAIRED.a is the CELL KEY");
    assert_eq!(level, GROUND as u32, "the level, under the bit");
    assert_eq!(loc, PIECE_EDGE as u32, "the loc, under the bit");
    assert_eq!(
        row, DEPLOY_DOOR as u32,
        "the low field is the DEPLOY row, read against the deploy table"
    );
    assert_eq!(
        r.c >> 16,
        DOOR_HP - hurt,
        "the HIGH half is what the payment HEALED, the door's missing hp"
    );
    assert_eq!(
        r.c & 0xffff,
        DOOR_HP,
        "and the LOW half the hp it stands at NOW — the door's 60, not the \
         doorway's 100"
    );
    assert_eq!(
        w.deploys
            .find(cx, cz, GROUND, PIECE_EDGE)
            .expect("the door still stands")
            .hp as u32,
        DOOR_HP,
        "and the store agrees with the event it just broadcast"
    );
}

/// `EV_PIECE_REMOVED: a = build cell key, b = level << 16 | loc << 8 | row`.
///
/// The same address the hit carried, one swing later. Worth checking as its
/// own event rather than trusting the hit: this is a *different* emit site
/// (`drop_piece`, which decay also reaches), and the pair is where the two
/// could drift apart — a removal that named a different cell than the hits
/// that caused it would leave the piece drawn forever on every client that
/// saw the raid.
#[test]
fn piece_removed_names_the_cell_then_the_address_it_was_hit_at() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    // From the raid stance, so the swings meet the SOFT side and the wall
    // actually falls inside the step budget (hard/soft v0 — the hard side
    // pays 1 a swing, and this test is about the removal payload).
    stand_at_raid_stance(&mut w, cx, cz);
    place_piece(&mut w, PIECE_WALL, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_STRUCT_HIT);
    let hit = only(&w, EV_STRUCT_HIT);
    raid_until(&mut w, cx, cz, EV_PIECE_REMOVED);

    let r = only(&w, EV_PIECE_REMOVED);
    let (level, loc, row) = unpack(r.b);
    distinct_triple(level, loc, row, "EV_PIECE_REMOVED.b");
    distinct_halves(r.a, "EV_PIECE_REMOVED.a (the cell key)");

    assert_eq!(
        r.a,
        cell_key(cx, cz),
        "EV_PIECE_REMOVED.a is the CELL KEY, not the raider who felled it"
    );
    assert_eq!(
        level, GROUND as u32,
        "EV_PIECE_REMOVED.b's high field is LEVEL"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_PIECE_REMOVED.b's middle field is LOC"
    );
    assert_eq!(
        row, PIECE_WALL as u32,
        "EV_PIECE_REMOVED.b's low field is the piece ROW"
    );
    assert_eq!(
        r.c, 0,
        "EV_PIECE_REMOVED states no role for c, and the emit site passes 0"
    );

    // The address the removal names is the address the hits named. Checked
    // as a relationship, because each test above passes on its own while
    // the two sites disagree.
    assert_eq!(r.a, hit.a, "the removal and the hits name one cell");
    assert_eq!(
        r.b,
        hit.b & !STRUCT_DEPLOY_BIT,
        "and one address — the removal carries no store bit, the hit does"
    );
    assert!(
        w.pieces
            .entries()
            .iter()
            .take(w.pieces.len())
            .all(|p| !(p.cx == cx && p.cz == cz && p.level == GROUND && p.loc == PIECE_EDGE)),
        "the wall is announced gone but still in the store"
    );
}

/// `EV_DEPLOY_REMOVED: a = build cell key, b = level << 16 | loc << 8 |
/// row, c = owner player id`.
///
/// Byte-for-byte the same shape as `EV_PIECE_REMOVED` and a different code,
/// which is exactly the pair most worth checking together: the two removals
/// address two different stores, they are one line apart in `world.rs`, and
/// nothing in a payload distinguishes them but the code itself. A door
/// removed under its own doorway's code deletes the doorway on every client
/// that hears it.
#[test]
fn deploy_removed_names_the_cell_and_the_deploy_row_not_the_piece_under_it() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, GROUND, PIECE_EDGE);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, GROUND, PIECE_EDGE);
    raid_until(&mut w, cx, cz, EV_DEPLOY_REMOVED);

    let r = only(&w, EV_DEPLOY_REMOVED);
    let (level, loc, row) = unpack(r.b);
    distinct_halves(r.a, "EV_DEPLOY_REMOVED.a (the cell key)");

    assert_eq!(
        r.a,
        cell_key(cx, cz),
        "EV_DEPLOY_REMOVED.a is the CELL KEY, not the raider"
    );
    assert_eq!(
        level, GROUND as u32,
        "EV_DEPLOY_REMOVED.b's high field is LEVEL"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_DEPLOY_REMOVED.b's middle field is LOC"
    );
    assert_eq!(
        row, DEPLOY_DOOR as u32,
        "EV_DEPLOY_REMOVED.b's low field is the DEPLOY row — read against \
         the piece table it would name the doorway"
    );
    assert_eq!(
        r.b & STRUCT_DEPLOY_BIT,
        0,
        "the removal carries no store bit: its own code already says which \
         store this is, and setting it here would corrupt the level field"
    );
    assert_eq!(
        r.c, BUILDER,
        "EV_DEPLOY_REMOVED.c is the OWNER player id, as EV_DEPLOY_PLACED's \
         is — the server re-sends a bag owner's list off it"
    );

    // The doorway is still standing. The two removals are separate codes
    // over separate stores, and the door falling must not take its frame.
    assert_eq!(w.deploys.len(), 0, "the door fell");
    assert!(
        w.pieces
            .entries()
            .iter()
            .take(w.pieces.len())
            .any(|p| p.cx == cx && p.cz == cz && p.level == GROUND && p.loc == PIECE_EDGE),
        "the doorway the door hung in went with it — that is the two \
         removals crossed, and the piece store is the one that lost"
    );
    assert_eq!(
        count(&w, EV_PIECE_REMOVED),
        0,
        "a deployable fell and the PIECE removal code was emitted for it"
    );
}

/// `EV_MOVED`: a = player id, b = the move's address, c = count << 16 |
/// the item that left the source slot.
///
/// The address is four parts in one field — from kind, from slot, to kind,
/// to slot — which is precisely the shape `reference/FINDINGS.md` §1 counts
/// ~27 corrections of over there: the right value in the wrong position.
/// So all four are held apart in the fixture, and so are the two halves of
/// `c`. A transposed pair fails here rather than shipping a panel that
/// rolls back the wrong slot forever.
#[test]
fn moved_names_the_address_and_what_moved() {
    let mut w = duel_world();
    w.players[0].inv[0] = ItemStack {
        item: FILLER,
        count: 30,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[9] = ItemStack::default();

    const FROM_SLOT: u8 = 0;
    const TO_SLOT: u8 = 9;
    const COUNT: u16 = 12;
    assert_ne!(FROM_SLOT, TO_SLOT, "the two slots must be distinguishable");
    w.tick(&[Command::Move {
        id: ATTACKER,
        cont: 0,
        from_kind: CONT_SELF,
        from_slot: FROM_SLOT,
        to_kind: CONT_SELF,
        to_slot: TO_SLOT,
        count: COUNT,
    }]);

    let e = only(&w, EV_MOVED);
    assert_eq!(e.a, ATTACKER, "a is the player who moved it");
    assert_eq!(
        e.b,
        inventory::addr(CONT_SELF, FROM_SLOT, CONT_SELF, TO_SLOT),
        "b is the address, from before to"
    );
    // The pack, read back part by part — an assertion against the whole
    // word alone would agree with `addr` even if both were reversed.
    assert_eq!(e.b >> 24, CONT_SELF as u32, "b[31:24] is the from kind");
    assert_eq!(
        (e.b >> 16) & 0xff,
        FROM_SLOT as u32,
        "b[23:16] is the from slot"
    );
    assert_eq!(
        (e.b >> 8) & 0xff,
        CONT_SELF as u32,
        "b[15:8] is the to kind"
    );
    assert_eq!(e.b & 0xff, TO_SLOT as u32, "b[7:0] is the to slot");
    distinct_halves(e.c, "EV_MOVED.c");
    assert_eq!(e.c >> 16, COUNT as u32, "c's high half is the count");
    assert_eq!(e.c & 0xffff, FILLER as u32, "c's low half is the item");
    // And the world actually did it — a role check against an event whose
    // cause did nothing is a check on a lie.
    assert_eq!(w.players[0].inv[TO_SLOT as usize].count, COUNT);
}

/// `EV_MOVE_REFUSED`: a = player id, b = the reason, c = the address.
///
/// **Reason in `b`, address in `c`** — the opposite order from `EV_MOVED`,
/// and deliberately so: every refusal in this lane puts its reason in `b`
/// (`EV_DEPLOY_REFUSED`, `EV_CONSUME_REFUSED`, `EV_BUILD_REFUSED`), so the
/// field a reader reaches for first means the same thing lane-wide. That
/// consistency is exactly the kind of thing a transposition breaks
/// silently, so it is asserted rather than assumed.
#[test]
fn move_refused_names_the_reason_then_the_address() {
    let mut w = duel_world();
    w.players[0].inv[3] = ItemStack::default(); // empty source: a known cause

    const FROM_SLOT: u8 = 3;
    const TO_SLOT: u8 = 14;
    w.tick(&[Command::Move {
        id: ATTACKER,
        cont: 0,
        from_kind: CONT_SELF,
        from_slot: FROM_SLOT,
        to_kind: CONT_SELF,
        to_slot: TO_SLOT,
        count: 1,
    }]);

    let e = only(&w, EV_MOVE_REFUSED);
    distinct3(e, "EV_MOVE_REFUSED");
    assert_eq!(e.a, ATTACKER, "a is the player refused");
    assert_eq!(
        e.b, REFUSE_M_EMPTY,
        "b is the reason — an empty source slot, not the address"
    );
    assert_eq!(
        e.c,
        inventory::addr(CONT_SELF, FROM_SLOT, CONT_SELF, TO_SLOT),
        "c is the address that was asked for, so the client can roll it back"
    );
    assert_eq!(e.c & 0xff, TO_SLOT as u32, "c[7:0] is the to slot");
    assert_eq!(
        (e.c >> 16) & 0xff,
        FROM_SLOT as u32,
        "c[23:16] is the from slot"
    );
}

/// The probe table's throwable: item 3, `structure` 100 and a 4-tick fuse
/// (`CombatContent::probe_fixture`). Its structure damage is exactly
/// `WALL_HP`, so one charge is one wall and the blast lands as a single
/// event rather than a sum this test would have to carry.
const CHARGE_ITEM: u16 = 3;
const CHARGE_SLOT: u8 = 4;
const CHARGE_FUSE: u32 = 4;

/// `EV_CHARGE_PLACED` says where and how long — and then the fuse actually
/// runs out.
///
/// The second half is not decoration on a role check. Every other event in
/// this file is emitted on the tick its cause was commanded; this one
/// announces something that has *not happened yet*, and the only way to
/// know the announcement was true is to keep ticking until the wall falls.
/// A charge that announced a fuse and then never blew would pass a pure
/// field-role assert and be a dead verb.
#[test]
fn charge_placed_names_the_cell_then_the_address_then_the_fuse() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    place_piece(&mut w, PIECE_FOUNDATION, cx, cz, GROUND, LOC_PLANE);
    place_piece(&mut w, PIECE_WALL, cx, cz, GROUND, PIECE_EDGE);
    w.players[0].inv[CHARGE_SLOT as usize] = ItemStack {
        item: CHARGE_ITEM,
        count: 3,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    // Select the charge on its own tick. Buttons stay at zero throughout:
    // item 3 is also a melee row in this fixture, and a held primary would
    // put a swing on the same wall and leave the test arguing with itself
    // about which cause took the hp.
    w.tick(&[Command::Input {
        id: BUILDER,
        frame: InputFrame {
            seq: 1,
            buttons: 0,
            yaw: RAID_YAW,
            pitch: 128,
            move_x: 0,
            move_z: 0,
            sel: CHARGE_SLOT,
            pitch_fine: 0,
        },
        favour: 0,
    }]);
    w.tick(&[Command::Throw {
        id: BUILDER,
        deploy: false,
        cx,
        cz,
        level: GROUND,
        loc: PIECE_EDGE,
    }]);

    let r = only(&w, EV_CHARGE_PLACED);
    distinct3(r, "EV_CHARGE_PLACED");
    assert_eq!(
        r.b & STRUCT_DEPLOY_BIT,
        0,
        "a PIECE was charged, so STRUCT_DEPLOY_BIT is clear — set it here \
         and the client sticks the fuse on the door hanging at the same \
         address instead of on the wall that is coming down"
    );
    let (level, loc, row) = unpack(r.b & !STRUCT_DEPLOY_BIT);
    distinct_triple(level, loc, row, "EV_CHARGE_PLACED.b");
    distinct_halves(r.a, "EV_CHARGE_PLACED.a (the cell key)");
    assert_eq!(
        r.a,
        cell_key(cx, cz),
        "EV_CHARGE_PLACED.a is the CELL KEY, not the planter — it is \
         broadcast because the defender needs it more than the raider does"
    );
    assert_eq!(
        level, GROUND as u32,
        "EV_CHARGE_PLACED.b's high field is LEVEL"
    );
    assert_eq!(
        loc, PIECE_EDGE as u32,
        "EV_CHARGE_PLACED.b's middle field is LOC"
    );
    assert_eq!(
        row, PIECE_WALL as u32,
        "EV_CHARGE_PLACED.b's low field is the piece ROW"
    );
    assert_eq!(
        r.c, CHARGE_FUSE,
        "EV_CHARGE_PLACED.c is the FUSE IN TICKS — not the tick it fires \
         on, which a client joining mid-fuse could not subtract from"
    );
    assert_ne!(
        r.c, 0,
        "a zero fuse is refused at bake and at both ends of the wire; one \
         reaching the ring means the field is carrying something else"
    );

    // The charge was paid for out of the hand that planted it.
    assert_eq!(
        w.players[0].inv[CHARGE_SLOT as usize].count, 2,
        "planting spends exactly one charge from the held stack"
    );
    assert_eq!(w.charges.len(), 1, "one charge planted, one charge burning");

    // Now let it burn. The wall must actually fall — this is the assert
    // that makes `balance.toml`'s raid ratio a number a player can spend.
    let standing = |w: &World| w.pieces.find(cx, cz, GROUND, PIECE_EDGE).is_some();
    assert!(standing(&w), "the wall stands while the fuse is burning");
    let mut blast = None;
    for _ in 0..=CHARGE_FUSE + 2 {
        w.tick(&[]);
        if let Some(e) = w.events.entries().iter().find(|e| e.code == EV_STRUCT_HIT) {
            blast = Some(*e);
            break;
        }
    }
    let blast = blast.expect("the fuse ran out and the charge went off");
    assert_eq!(
        blast.c >> 16,
        WALL_HP,
        "the blast deals the THROWABLE's structure column, not a melee row's"
    );
    assert!(
        !standing(&w),
        "a wall at exactly one charge's damage comes down"
    );
    assert!(
        w.charges.is_empty(),
        "a detonated charge leaves the store — a fuse that re-armed would \
         raid the same address forever"
    );
}

// ---------------------------------------------------------------------
// The last five: EV_WEAK_MARK, EV_SLOT_RESPAWNED, EV_CRAFT_DONE,
// EV_BAG_REMOVED, EV_RESPAWN — the codes the ledger carried as a stated
// debt (`NOW.md` §4). None of them needed new machinery, only their causes
// driven to the end: a respawn timer leapt to the way `bag_respawn.rs`
// leaps a cooldown, a death answered twice, a bag watched out of the world
// by two different exits.
// ---------------------------------------------------------------------

/// Where the second weak-spot swing stands: on the mark's own heading,
/// 1 m out from the node — inside the fixture spear's 2 m reach, outside
/// `POINT_BLANK_M2` (point blank has no bearing to judge and never
/// bonuses, so a swing from here is the one that can set the bit).
const WEAK_STAND_M: f32 = 1.0;

/// `until`, facing a chosen yaw. For the one cause where where you stand
/// AND where you look are both the fixture: the weak-spot sector compares
/// the swinger's bearing against the mark's heading, and `until`'s fixed
/// north-facing frame cannot stand in an arbitrary sector.
fn until_facing(w: &mut World, yaw: u16, code: u8) {
    let mut seq = 0u16;
    for _ in 0..MAX_STEPS {
        w.tick(&[Command::Input {
            id: ATTACKER,
            frame: InputFrame {
                seq,
                buttons: BTN_PRIMARY,
                yaw,
                pitch: 128,
                move_x: 0,
                move_z: 0,
                sel: 0,
                pitch_fine: 0,
            },
            favour: 0,
        }]);
        seq = seq.wrapping_add(1);
        if count(w, code) > 0 {
            return;
        }
    }
    panic!("event code {code} never landed in {MAX_STEPS} sim ticks");
}

/// `EV_WEAK_MARK: a = player id, b = cell key, c = weak-hit bit << 8 |
/// next mark heading`.
///
/// The packed `c` is the risk: bit 8 says the hit that just landed stood
/// in the mark's sector, the low byte says where the NEXT mark points.
/// Read on two consecutive hits — the first from point blank, which never
/// bonuses and whose mark is only being announced now, then a second from
/// inside the sector that announcement named — so the bit is seen clear
/// AND set at one node while the heading matches the swinger's own chase
/// state, and then `next_mark`'s step on from it. A reversed pack cannot reproduce the sequence:
/// bit 8 as the heading would put the first mark's whole value in one
/// flag, and the second event's low byte would stop tracking the chase.
#[test]
fn weak_mark_names_the_swinger_then_the_cell_then_bit_over_heading() {
    let mut w = duel_world();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::Tree);
    let ck = cell_key(cx, cz);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    until(&mut w, EV_WEAK_MARK);
    let first = only(&w, EV_WEAK_MARK);
    assert_eq!(first.a, ATTACKER, "EV_WEAK_MARK.a is the SWINGER");
    assert_eq!(
        first.b, ck,
        "EV_WEAK_MARK.b is the CELL KEY of the node being chased"
    );
    assert_eq!(
        first.c >> 8,
        0,
        "the first hit cannot be a weak hit — the mark it would have had \
         to stand in is only being announced by this event"
    );
    let ws1 = w.players[0].ws_mark;
    let mark = mark8_of(ws1);
    assert_eq!(
        first.c & 0xff,
        mark as u32,
        "EV_WEAK_MARK.c's low byte is the NEXT mark heading, \
         the chase the first landed hit started"
    );

    // Stand where that heading points and face back at the node — the
    // sector the sim itself just named — then land the second hit.
    let (mx, mz) = yaw_dir((mark as u16) << 8);
    w.players[0].body = Body::at(SEED, hv(SEED), x + mx * WEAK_STAND_M, z + mz * WEAK_STAND_M);
    let back = (((mark as u16) + 128) & 0xff) << 8;
    until_facing(&mut w, back, EV_WEAK_MARK);
    let second = only(&w, EV_WEAK_MARK);
    distinct3(second, "EV_WEAK_MARK");
    assert_eq!(second.a, ATTACKER, "EV_WEAK_MARK.a is still the swinger");
    assert_eq!(second.b, ck, "EV_WEAK_MARK.b is still the same node");
    assert_eq!(
        second.c >> 8,
        1,
        "EV_WEAK_MARK.c's bit 8 is the WEAK-HIT bit, and this swing stood \
         in the sector the previous event named"
    );
    assert_eq!(
        second.c & 0xff,
        mark8_of(next_mark(SEED, cx, cz, ATTACKER, ws1)) as u32,
        "and the low byte is the heading for hit three — the chase moved on"
    );
}

/// `EV_SLOT_RESPAWNED: a = cell key, b = the sapling's grown-by tick,
/// c = 1 for a sapling.`
///
/// The one code that needed a timer to elapse: the window is 20–45 min of
/// sim ticks, so the clock is leapt to one tick short of the store's own
/// `respawn_at` — `bag_respawn.rs`'s cooldown leap, the same arithmetic
/// the minutes would have done — and the event must then land on exactly
/// the tick the timer names. A tree comes back as a sapling, so its life
/// record stays behind holding the clock `b` names.
#[test]
fn slot_respawned_names_the_cell_that_stood_back_up() {
    let mut w = duel_world();
    let (x, z, cx, cz) = scanned_slot(&w, terrain::Occupant::Tree);
    assert_ne!(
        cx, cz,
        "the scanned cell packs the same value into both halves of its \
         key, so this check cannot see the key pack reversed"
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    until(&mut w, EV_SLOT_HARVESTED);
    let due = w
        .slot_lives
        .find(cx, cz)
        .expect("the felled tree holds a life record")
        .respawn_at;
    assert!(due > w.tick, "the harvested slot must carry a future timer");

    w.tick = due - 1;
    until_quiet(&mut w, EV_SLOT_RESPAWNED);
    assert_eq!(
        w.tick,
        due + 1,
        "the release landed on some other tick than the one the timer \
         names — respawn_at is on the wire's side of a doc comment too"
    );
    let ev = only(&w, EV_SLOT_RESPAWNED);
    assert_ne!(
        ev.a, 0,
        "the cell key is zero, so this check cannot see a swap against the \
         documented-zero b. Scan a different slot, not the assertion."
    );
    assert_eq!(
        ev.a,
        cell_key(cx, cz),
        "EV_SLOT_RESPAWNED.a is the CELL KEY of the slot that stood up"
    );
    let life = w
        .slot_lives
        .find(cx, cz)
        .expect("a tree comes back as a sapling, and a sapling keeps its record");
    assert_eq!(
        (life.respawn_at, life.hits),
        (0, 0),
        "the stump's timer and its hits went with the stump"
    );
    assert_eq!(
        life.grown_at,
        due + gather::TREE_GROW_TICKS,
        "the sapling is grown an hour after it sprouts"
    );
    assert_eq!(
        ev.b, life.grown_at as u32,
        "EV_SLOT_RESPAWNED.b is the sapling's grown-by tick"
    );
    assert_eq!(ev.c, 1, "and c says it is a sapling");
}

/// The craft fixture's two-input recipe (row 1): 2 × item 1 + 1 × item 2
/// pay one unit of item 3 over 3 ticks. Row 1 rather than row 0 because
/// row 0 pays **2 × item 2** — the same number in both halves of
/// `EV_CRAFT_DONE.b`, which `distinct_halves` rightly refuses.
const RECIPE_PAYS_ONE: u16 = 1;
/// Row 0, used for the other cause: its output can be denied a slot while
/// its inputs still pay, which is what drives the announced-loss zero.
const RECIPE_OVERFLOWS: u16 = 0;

/// `EV_CRAFT_DONE: a = player id, b = item index << 16 | units actually
/// added (0 = full inventory; the loss is announced, never silent)`.
///
/// Two causes because the low half has two meanings to prove: the units
/// that landed when they fit, and the announced zero when nothing did. A
/// reversed pack survives neither — the first reads `1 << 16 | 3`, the
/// second reads `0 << 16 | 2`, and both are checked whole against the
/// fixture's own row.
#[test]
fn craft_done_names_the_crafter_then_item_over_units() {
    let mut w = lone_world();
    w.craft = CraftContent::probe_fixture();
    let def = w.craft.recipes[RECIPE_PAYS_ONE as usize];
    assert_ne!(
        def.output as u32, def.out_count as u32,
        "the recipe pays its own row number of units, so this check cannot \
         see the pack reversed. Use a different row, not a weaker assertion."
    );
    for s in w.players[0].inv.iter_mut() {
        *s = ItemStack::default();
    }
    w.players[0].inv[0] = ItemStack {
        item: 1,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: 2,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Craft {
        id: BODY,
        recipe: RECIPE_PAYS_ONE,
        count: 1,
        skin: 0,
    }]);
    assert_eq!(
        count(&w, EV_CRAFT_REFUSED),
        0,
        "the enqueue was refused — the fixture, not the mechanic"
    );
    until_quiet(&mut w, EV_CRAFT_DONE);
    let done = only(&w, EV_CRAFT_DONE);
    distinct3(done, "EV_CRAFT_DONE");
    distinct_halves(done.b, "EV_CRAFT_DONE.b");
    assert_eq!(done.a, BODY, "EV_CRAFT_DONE.a is who crafted");
    assert_eq!(
        done.b >> 16,
        def.output as u32,
        "EV_CRAFT_DONE.b's HIGH half is the ITEM index"
    );
    assert_eq!(
        done.b & 0xffff,
        def.out_count as u32,
        "EV_CRAFT_DONE.b's LOW half is the units actually added"
    );
    assert_eq!(
        w.players[0].inv[0],
        ItemStack {
            item: def.output,
            count: def.out_count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
        "and the inventory holds what the event announced"
    );

    // Cause two: the output has nowhere to land. The inputs sit in a
    // stack the batch does not empty, every other slot is full of the
    // output at its own ceiling, and the doc's parenthetical is the law
    // under test: the loss is announced, never silent.
    w.players[0].inv[0] = ItemStack {
        item: 0,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    for s in w.players[0].inv.iter_mut().skip(1) {
        *s = ItemStack {
            item: 2,
            count: 100,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
    }
    w.tick(&[Command::Craft {
        id: BODY,
        recipe: RECIPE_OVERFLOWS,
        count: 1,
        skin: 0,
    }]);
    until_quiet(&mut w, EV_CRAFT_DONE);
    let lost = only(&w, EV_CRAFT_DONE);
    assert_eq!(
        lost.a, BODY,
        "EV_CRAFT_DONE.a is who crafted, paid and lost"
    );
    assert_eq!(
        lost.b >> 16,
        w.craft.recipes[RECIPE_OVERFLOWS as usize].output as u32,
        "the HIGH half still names the item that was owed"
    );
    assert_eq!(
        lost.b & 0xffff,
        0,
        "EV_CRAFT_DONE.b's LOW half is 0 — a full inventory's loss is \
         announced, never silent"
    );
    assert!(
        w.players[0]
            .inv
            .iter()
            .skip(1)
            .all(|s| s.item == 2 && s.count == 100),
        "the overflow leaked into a stack that was already at its ceiling"
    );
}

/// `EV_BAG_REMOVED: a = backpack id, b = backpack::BAG_GONE_* (despawn,
/// emptied, evicted)`.
///
/// Two of the three exits, driven on two different bags: the first bag
/// times out (`BAG_GONE_DESPAWN`), the second is emptied by a loot
/// (`BAG_GONE_EMPTIED`). Two bags is not decoration — the first bag's id
/// is 1 and so is `BAG_GONE_EMPTIED`, so emptying bag 1 is the one case a
/// swapped `a` and `b` read green; letting it despawn instead (0 against
/// 1) and emptying bag 2 (2 against 1) keeps every pair apart.
#[test]
fn bag_removed_names_the_bag_then_why() {
    let mut w = duel_world();
    arm_victim_with_junk(&mut w);
    until(&mut w, EV_BAG_DROPPED);
    let first_bag = w.backpacks.next_id() - 1;

    // Cause one: the timer. FILLER is item 7, the fixture ladder's
    // short-lived half, so the despawn fits the quiet-step bound.
    until_quiet(&mut w, EV_BAG_REMOVED);
    let gone = only(&w, EV_BAG_REMOVED);
    assert_ne!(
        gone.a, gone.b,
        "EV_BAG_REMOVED carries the same value twice, so this check cannot \
         see a swap"
    );
    assert_eq!(gone.a, first_bag, "EV_BAG_REMOVED.a is the BAG id");
    assert_eq!(
        gone.b, BAG_GONE_DESPAWN,
        "EV_BAG_REMOVED.b is why, and a timer running out is DESPAWN"
    );
    assert_eq!(gone.c, 0, "EV_BAG_REMOVED states no role for c");
    assert!(
        w.backpacks.find(first_bag).is_none(),
        "the bag is announced gone but still in the store"
    );

    // Cause two: emptied. The victim wakes, is re-armed and dies again,
    // so the loot opens a second bag whose id cannot alias the reason.
    w.tick(&[
        Command::Input {
            id: ATTACKER,
            frame: InputFrame {
                seq: u16::MAX,
                buttons: 0,
                yaw: YAW,
                pitch: 128,
                move_x: 0,
                move_z: 0,
                sel: 0,
                pitch_fine: 0,
            },
            favour: 0,
        },
        Command::Respawn {
            id: VICTIM,
            on_bag: false,
        },
    ]);
    let (fx, fz) = yaw_dir(YAW);
    let a = w.players[0].body;
    let (ax, az) = (a.qx as f32 * POS_XZ_Q, a.qz as f32 * POS_XZ_Q);
    w.players[1].body = Body::at(SEED, hv(SEED), ax + fx * REACH_M, az + fz * REACH_M);
    arm_victim_with_junk(&mut w);
    until(&mut w, EV_BAG_DROPPED);
    let second_bag = w.backpacks.next_id() - 1;

    w.tick(&[Command::Loot { id: ATTACKER }]);
    let emptied = only(&w, EV_BAG_REMOVED);
    assert_ne!(
        emptied.a, emptied.b,
        "the second bag's id equals the reason ordinal, so this check \
         cannot see a swap. Drive another death; do not relax the assertion."
    );
    assert_eq!(emptied.a, second_bag, "EV_BAG_REMOVED.a is the looted bag");
    assert_eq!(
        emptied.b, BAG_GONE_EMPTIED,
        "EV_BAG_REMOVED.b is why, and a loot that takes everything is \
         EMPTIED"
    );
    assert_eq!(emptied.c, 0, "EV_BAG_REMOVED states no role for c");
    assert!(
        w.backpacks.find(second_bag).is_none(),
        "the emptied bag is announced gone but still standing"
    );
    assert_ne!(
        gone.b, emptied.b,
        "two different exits reported the same reason code — `b` is not \
         carrying the cause, so pinning it against one constant proves \
         nothing"
    );
}

/// Row 3 of `DeployContent::probe_fixture` is the ground-class sleeping
/// bag; placing one consumes one unit of its own item 5.
const DEPLOY_BAG: u16 = 3;
const BAG_PLACE_ITEM: u16 = 5;

/// Empty both meters and run until the clock takes the body —
/// `bag_respawn.rs`'s own `die`, restated here because that file's helper
/// is not importable. Bounded in sim ticks, never milliseconds.
fn starve(w: &mut World) {
    let before = w.players[0].deaths;
    w.players[0].food = 0;
    w.players[0].water = 0;
    for _ in 0..120 * TICK_HZ {
        w.tick(&[]);
        if w.players[0].deaths > before {
            return;
        }
    }
    panic!("the clock never killed the body — the survival fixture changed under this test");
}

/// `EV_RESPAWN: a = player id, b = 1 if the body woke on its own sleeping
/// bag, 0 if the spawn ring answered instead`.
///
/// One death answered each way. The body is id 6, and not for variety:
/// `b` is 1 on the bag path, so a player id of 1 — every other test's
/// favourite — is exactly the id where a swapped `a` and `b` read green
/// on the path most worth checking. Each answer is also held against the
/// position the body actually woke at, so `b` is proven to name the
/// anchor that really answered rather than whatever the emit site claims.
#[test]
fn respawn_names_the_player_then_which_anchor_answered() {
    const SLEEPER: u32 = 6;
    let mut w = World::new(SEED);
    w.combat = CombatContent::probe_fixture();
    w.survival = SurvivalContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.tick(&[Command::Join { id: SLEEPER }]);
    let (cx, cz) = buildable_cell(SEED);
    let (x, z) = (
        (cx as f32 + 0.5) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);

    // Cause one: the beach button. No bag exists yet either, so both
    // reasons the ring can answer agree about what `b` must say.
    starve(&mut w);
    w.tick(&[Command::Respawn {
        id: SLEEPER,
        on_bag: false,
    }]);
    let beach = only(&w, EV_RESPAWN);
    assert_eq!(beach.a, SLEEPER, "EV_RESPAWN.a is who woke");
    assert_eq!(
        beach.b, 0,
        "EV_RESPAWN.b is 0 when the spawn ring answered — the beach \
         button never claims a bag"
    );
    assert_eq!(beach.c, 0, "EV_RESPAWN states no role for c");
    let (rx, rz) = w.spawn_pos_n(SLEEPER, 1);
    let ring = Body::at(SEED, hv(SEED), rx, rz);
    assert_eq!(
        (w.players[0].body.qx, w.players[0].body.qz),
        (ring.qx, ring.qz),
        "b said the ring answered, so the body must be standing on the ring"
    );

    // Cause two: a bag of the body's own, placed through the real verb,
    // asked for by the button that wants one.
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.players[0].inv[0] = ItemStack {
        item: BAG_PLACE_ITEM,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let before = w.deploys.len();
    w.tick(&[Command::PlaceDeploy {
        id: SLEEPER,
        row: DEPLOY_BAG,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(
        w.deploys.len(),
        before + 1,
        "the bag did not place at ({cx}, {cz}) — the fixture, not the mechanic"
    );
    starve(&mut w);
    w.tick(&[Command::Respawn {
        id: SLEEPER,
        on_bag: true,
    }]);
    let bagged = only(&w, EV_RESPAWN);
    assert_ne!(
        bagged.a, bagged.b,
        "the sleeper's id equals the bag answer, so this check cannot see \
         a swap. Join a different id; do not relax the assertion."
    );
    assert_eq!(bagged.a, SLEEPER, "EV_RESPAWN.a is still who woke");
    assert_eq!(
        bagged.b, 1,
        "EV_RESPAWN.b is 1 when the body woke on its OWN bag"
    );
    assert_eq!(bagged.c, 0, "EV_RESPAWN states no role for c");
    let on_bag = Body::at(SEED, hv(SEED), x, z);
    assert_eq!(
        (w.players[0].body.qx, w.players[0].body.qz),
        (on_bag.qx, on_bag.qz),
        "b said the bag answered, so the body must be standing on the bag"
    );
    assert_ne!(
        beach.b, bagged.b,
        "two different anchors reported the same answer — `b` is not \
         carrying which one woke you, so pinning it against one constant \
         proves nothing"
    );
}

/// `EV_BAG_GIVEN: a = the giver, b = the receiver, c = the bag's address`
/// (`deploy::box_key`). Ids 6 and 7 and a packed address off both keep
/// the three apart, and `c` is held against the record the bag stands at.
#[test]
fn bag_given_names_the_giver_then_the_receiver_then_the_bag() {
    const GIVER: u32 = 6;
    const TAKER: u32 = 7;
    let mut w = World::new(SEED);
    w.combat = CombatContent::probe_fixture();
    w.survival = SurvivalContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.tick(&[Command::Join { id: GIVER }, Command::Join { id: TAKER }]);
    let (cx, cz) = buildable_cell(SEED);
    let (x, z) = (
        (cx as f32 + 0.5) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.players[0].inv[0] = ItemStack {
        item: BAG_PLACE_ITEM,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::PlaceDeploy {
        id: GIVER,
        row: DEPLOY_BAG,
        cx,
        cz,
        level: GROUND,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(w.deploys.len(), 1, "the bag did not place — the fixture");
    w.tick(&[Command::GiveBag {
        id: GIVER,
        cx,
        cz,
        level: GROUND,
        target: TAKER,
    }]);
    let e = only(&w, EV_BAG_GIVEN);
    distinct3(e, "EV_BAG_GIVEN");
    assert_eq!(e.a, GIVER, "EV_BAG_GIVEN.a is the GIVER");
    assert_eq!(e.b, TAKER, "EV_BAG_GIVEN.b is the RECEIVER");
    let d = w.deploys.entries()[0];
    assert_eq!(
        e.c,
        sim_core::deploy::box_key(d.cx, d.cz, d.level, d.loc),
        "EV_BAG_GIVEN.c is the BAG's address"
    );
    assert_eq!(d.owner, TAKER, "and the bag is the receiver's now");
}

/// Is `name` read by an `only(&w, …)` call anywhere in this file?
///
/// `only` is this file's universal idiom for "I drove a real cause and
/// exactly one event of this code landed", so a code that appears in one
/// is a code that was actually put through the world — which is precisely
/// the claim the ledger below makes on its behalf. Nothing else in the
/// file is a reliable witness: a bare mention of `EV_FOO` proves only that
/// someone imported it.
///
/// Matches on the line rather than on a built pattern because wall 3
/// disallows `String` and `format!` in this crate and it is right to bind
/// a test too. The trailing `)` is load-bearing: without it `EV_DEPLOY`
/// would match `only(&w, EV_DEPLOY_PLACED)` and a prefix of any code name
/// would inherit its neighbour's coverage.
///
/// One consequence worth stating, because it is a way to make this gate
/// lie: writing `only(&w, EV_FOO)` inside a *doc comment* counts. Do not.
fn read_by_only(src: &str, name: &str) -> bool {
    for line in src.lines() {
        let Some((_, rest)) = line.split_once("only(&w, ") else {
            continue;
        };
        if let Some(tail) = rest.strip_prefix(name) {
            if tail.starts_with(')') {
                return true;
            }
        }
    }
    false
}

/// Every `pub const EV_*: u8 = <literal>;` in `world.rs`, name and value.
///
/// Parsing a source file in a test is not a habit worth spreading, and it
/// is right twice here: the fact under assertion is *what the constant
/// block contains*, and no amount of importing can see a constant the
/// importer was never told about — nor catch a ledger entry that pairs one
/// code's name with another code's value, which is the same
/// right-value-wrong-seat defect this whole file exists for, committed
/// against the gate instead of against the sim.
fn declared_event_codes() -> Vec<(&'static str, u8)> {
    const SRC: &str = include_str!("../src/world.rs");

    // Borrowed out of `SRC`, never built: wall 3 disallows `String` and
    // `format!` in this crate, and it is right to bind a test too — the
    // names here are `'static` slices of the source and copying them would
    // buy nothing but a wall violation.
    let mut seen: Vec<(&str, u8)> = Vec::new();
    for line in SRC.lines() {
        let line = line.trim();
        if !line.starts_with("pub const EV_") {
            continue;
        }
        let rest = &line["pub const ".len()..];
        let Some((name, value)) = rest.split_once(": u8 = ") else {
            continue;
        };
        // `EV_MAX` is the bound itself, and it is defined as `EV_RESPAWN`
        // rather than a digit — it is not one of the codes being bounded.
        if name == "EV_MAX" {
            continue;
        }
        let value = value.trim_end_matches(';');
        let code: u8 = value.parse().unwrap_or_else(|_| {
            panic!(
                "{name} is declared as `{value}`, which is not a literal \
                 code — this parser reads the constant block in `world.rs` \
                 and a non-literal there makes the ledger's range unknowable"
            )
        });
        seen.push((name, code));
    }
    seen
}

/// **A swing is a swing whether or not it hit anything.** `EV_SWING` is
/// pushed from `gather::swing`'s cadence gate, the only line in the tree
/// that runs exactly once per swing regardless of outcome, so the case
/// this drives is the hard one: a body swinging at empty air.
///
/// `EV_HIT` cannot stand in for it, and this test says so by construction —
/// nothing is struck here, so a fact keyed on a hit would produce zero
/// events and `only` would fail on the vacuity rather than on the role.
///
/// Two mutants, both proven: moving the push below the target scan (so
/// only a landed swing announces) reddens this with zero events, and
/// putting `p.id` in `b` reddens the `a` assertion. `b` and `c` are
/// asserted zero rather than ignored — they are the room this fact has for
/// a held item later, and a stray value in one now is the positional
/// payload trap this whole suite exists to catch.
#[test]
fn swing_names_the_swinger_and_nothing_else() {
    use sim_core::gather::SWING_INTERVAL_TICKS;
    assert_ne!(BODY, 0, "a zero swinger id makes the role check vacuous");
    let mut w = lone_world();
    let mut seq = 1u16;
    let mut steps = 0u32;
    loop {
        w.tick(&[Command::Input {
            id: BODY,
            frame: InputFrame {
                seq,
                buttons: BTN_PRIMARY,
                yaw: 0,
                pitch: 0,
                move_x: 0,
                move_z: 0,
                sel: 0,
                pitch_fine: 0,
            },
            favour: 0,
        }]);
        seq = seq.wrapping_add(1);
        if count(&w, EV_SWING) > 0 {
            break;
        }
        steps += 1;
        assert!(
            steps < SWING_INTERVAL_TICKS as u32 * 4,
            "no EV_SWING within four swing windows — the cause is broken, \
             not slow"
        );
    }

    let got = only(&w, EV_SWING);
    assert_eq!(got.a, BODY, "EV_SWING.a is who swung");
    assert_eq!(got.b, 0, "EV_SWING.b is reserved and must stay zero");
    assert_eq!(got.c, 0, "EV_SWING.c is reserved and must stay zero");
}

/// **A pack call names the animal that howled, and nothing else.** A free
/// wolf — a pack's leader, so it has a pack to call — alone with a player
/// ten metres off notices them on its first think and howls. `a` is its
/// tagged roster id (never a player's: the tag bit is asserted), and `b`
/// and `c` are zero, the room the fact has for more later.
#[test]
fn howl_names_the_animal_that_called_its_pack() {
    use sim_core::limits::{MAX_MOBS, MOB_ID_TAG, MOB_THINK_TICKS};
    use sim_core::mob::{self, MobContent};
    use sim_core::movement::{Body, POS_XZ_Q};
    let mut w = lone_world();
    w.mob = MobContent::probe_fixture();
    w.tick(&[]);
    let slot = (0..MAX_MOBS)
        .find(|&s| mob::pack_leader_of(s) == Some(s) && w.mobs.m[s].alive)
        .expect("a free wolf leads a pack");
    for (i, m) in w.mobs.m.iter_mut().enumerate() {
        if i != slot {
            m.alive = false;
        }
    }
    let p = w
        .players
        .iter()
        .find(|p| p.active && p.id == BODY)
        .expect("the body joined")
        .body;
    let (px, pz) = (p.qx as f32 * POS_XZ_Q, p.qz as f32 * POS_XZ_Q);
    let haven = w.haven;
    let m = &mut w.mobs.m[slot];
    m.body = Body::at(SEED, &haven, px + 10.0, pz);
    m.home_qx = m.body.qx;
    m.home_qz = m.body.qz;

    let mut steps = 0u64;
    loop {
        w.tick(&[]);
        if count(&w, EV_HOWL) > 0 {
            break;
        }
        steps += 1;
        assert!(
            steps <= 2 * MOB_THINK_TICKS,
            "no EV_HOWL within two think cycles of a wolf ten metres from a \
             player — the call is broken, not slow"
        );
    }
    let got = only(&w, EV_HOWL);
    assert_eq!(
        got.a,
        mob::mob_id(slot),
        "EV_HOWL.a is the animal that howled"
    );
    assert_ne!(
        got.a & MOB_ID_TAG,
        0,
        "EV_HOWL.a is a roster id, never a player's"
    );
    assert_eq!(got.b, 0, "EV_HOWL.b is reserved and must stay zero");
    assert_eq!(got.c, 0, "EV_HOWL.c is reserved and must stay zero");
}

/// Coverage, stated rather than implied — and now earned rather than
/// asserted.
///
/// A gate that checks a third of the codes and says nothing about the rest
/// reads, to the next person, as "the event lane is covered." It is not.
/// This pins the ledger so the number cannot drift silently and a new
/// `EV_*` cannot land without someone deciding whether it needs a role
/// check.
///
/// The ledger used to be a bare list of values, and it could lie in two
/// directions that its own arithmetic could not see. Adding `EV_FOO` to
/// `COVERED` bought the claim of coverage without a test behind it —
/// nothing checked that a listed code had ever been driven — and writing a
/// role check *without* listing it left the gate reporting the lane as
/// less covered than it was, which is the milder fault but the same
/// unearned-arithmetic shape. Both are closed here: every code is named as
/// well as numbered, the name and the number are both checked against
/// `world.rs`'s own declaration, and each side of the ledger is checked
/// against whether an `only(&w, …)` call for it actually exists in this
/// file.
///
/// Every code in the lane now carries a role check; `NOT_COVERED` is
/// empty and stays as the seat the next `EV_*` must be classified into.
/// The stronger form — a payload-role table both the emit site and the
/// check read, so a swap is a compile error (`reference/FINDINGS.md` §1)
/// — is still open, and it is a different shape of work than this ledger.
#[test]
fn coverage_is_stated_not_implied() {
    /// Driven through a real cause and asserted field by field above.
    const COVERED: [(&str, u8); 77] = [
        ("EV_GATHER", EV_GATHER),
        ("EV_PAID", EV_PAID),
        ("EV_WHEEL_BET", EV_WHEEL_BET),
        ("EV_WHEEL_REFUSED", EV_WHEEL_REFUSED),
        ("EV_WHEEL_SPIN", EV_WHEEL_SPIN),
        ("EV_WHEEL_PAID", EV_WHEEL_PAID),
        ("EV_SLOTS", EV_SLOTS),
        ("EV_SLOTS_REFUSED", EV_SLOTS_REFUSED),
        ("EV_SHOP", EV_SHOP),
        ("EV_SHOP_REFUSED", EV_SHOP_REFUSED),
        ("EV_NODE_STAGE", EV_NODE_STAGE),
        ("EV_EXTRACTED", EV_EXTRACTED),
        ("EV_GAVE", EV_GAVE),
        ("EV_GATHER_REFUSED", EV_GATHER_REFUSED),
        ("EV_WORK", EV_WORK),
        ("EV_ARC_REFUSED", EV_ARC_REFUSED),
        ("EV_ARC_DID", EV_ARC_DID),
        ("EV_MECH_SOLVED", EV_MECH_SOLVED),
        ("EV_PLANT", EV_PLANT),
        ("EV_PLANT_GONE", EV_PLANT_GONE),
        ("EV_STUMP_GRUBBED", EV_STUMP_GRUBBED),
        ("EV_SLOT_HARVESTED", EV_SLOT_HARVESTED),
        ("EV_CRAFT_REFUSED", EV_CRAFT_REFUSED),
        ("EV_PIECE_PLACED", EV_PIECE_PLACED),
        ("EV_BUILD_REFUSED", EV_BUILD_REFUSED),
        ("EV_DEPLOY_PLACED", EV_DEPLOY_PLACED),
        ("EV_DEPLOY_REFUSED", EV_DEPLOY_REFUSED),
        ("EV_PIECE_REMOVED", EV_PIECE_REMOVED),
        ("EV_DEPLOY_REMOVED", EV_DEPLOY_REMOVED),
        ("EV_STOCK", EV_STOCK),
        ("EV_DOOR", EV_DOOR),
        ("EV_HIT", EV_HIT),
        ("EV_HEALTH", EV_HEALTH),
        ("EV_DEATH", EV_DEATH),
        ("EV_BAG_DROPPED", EV_BAG_DROPPED),
        ("EV_STRUCT_HIT", EV_STRUCT_HIT),
        ("EV_VITALS", EV_VITALS),
        ("EV_CONSUMED", EV_CONSUMED),
        ("EV_CONSUME_REFUSED", EV_CONSUME_REFUSED),
        ("EV_DRANK", EV_DRANK),
        ("EV_MOVED", EV_MOVED),
        ("EV_MOVE_REFUSED", EV_MOVE_REFUSED),
        ("EV_PIECE_REPAIRED", EV_PIECE_REPAIRED),
        ("EV_CHARGE_PLACED", EV_CHARGE_PLACED),
        ("EV_OVEN", EV_OVEN),
        ("EV_KNOCK", EV_KNOCK),
        ("EV_AUTH", EV_AUTH),
        ("EV_SLOT_RESPAWNED", EV_SLOT_RESPAWNED),
        ("EV_WEAK_MARK", EV_WEAK_MARK),
        ("EV_CRAFT_DONE", EV_CRAFT_DONE),
        ("EV_BAG_REMOVED", EV_BAG_REMOVED),
        ("EV_RESPAWN", EV_RESPAWN),
        ("EV_RESEARCH", EV_RESEARCH),
        ("EV_RESEARCH_REFUSED", EV_RESEARCH_REFUSED),
        ("EV_SHOT", EV_SHOT),
        ("EV_KNOWN", EV_KNOWN),
        ("EV_KNOWN_HI", EV_KNOWN_HI),
        ("EV_IMPACT", EV_IMPACT),
        ("EV_TRUST", EV_TRUST),
        ("EV_SWING", EV_SWING),
        ("EV_HURT", EV_HURT),
        ("EV_RELOAD", EV_RELOAD),
        ("EV_RELOAD_REFUSED", EV_RELOAD_REFUSED),
        ("EV_WOUNDED", EV_WOUNDED),
        ("EV_RECOVERED", EV_RECOVERED),
        ("EV_ASSIST", EV_ASSIST),
        ("EV_HOWL", EV_HOWL),
        ("EV_VEND", EV_VEND),
        ("EV_VEND_REFUSED", EV_VEND_REFUSED),
        ("EV_SWIPE", EV_SWIPE),
        ("EV_SWIPE_REFUSED", EV_SWIPE_REFUSED),
        ("EV_SENTRY_LOCK", EV_SENTRY_LOCK),
        ("EV_AMMO", EV_AMMO),
        ("EV_FIRE", EV_FIRE),
        ("EV_WIRE", EV_WIRE),
        ("EV_HEALED", EV_HEALED),
        ("EV_BAG_GIVEN", EV_BAG_GIVEN),
    ];
    /// What is knowingly still byte-golden only: nothing, since the last
    /// five landed. The seat stays — named, not just counted — so the next
    /// `EV_*` has somewhere to be classified while its check is written,
    /// and the arithmetic below still refuses a code that lands in neither
    /// list.
    const NOT_COVERED: [(&str, u8); 0] = [];
    /// Change this number in the same commit that changes `NOT_COVERED`,
    /// never on its own.
    const UNCOVERED: usize = 0;

    const SELF_SRC: &str = include_str!("event_roles.rs");

    assert_eq!(
        NOT_COVERED.len(),
        UNCOVERED,
        "the uncovered ledger lists {} codes but claims {UNCOVERED}",
        NOT_COVERED.len()
    );
    assert_eq!(
        COVERED.len() + UNCOVERED,
        EV_MAX as usize,
        "the ledger does not add up to the code range"
    );

    // Every code in 1..=EV_MAX is classified exactly once.
    for code in 1..=EV_MAX {
        let in_covered = COVERED.iter().filter(|(_, c)| *c == code).count();
        let in_open = NOT_COVERED.iter().filter(|(_, c)| *c == code).count();
        assert_eq!(
            in_covered + in_open,
            1,
            "event code {code} is classified {} times by the ledger — a new \
             EV_* landed unclassified, or one is listed on both sides",
            in_covered + in_open
        );
    }

    // The names and the numbers both come from `world.rs`, so a ledger
    // entry cannot pair one code's name with another's value.
    let declared = declared_event_codes();
    for (name, code) in COVERED.iter().chain(NOT_COVERED.iter()) {
        let found = declared.iter().find(|(n, _)| n == name);
        let Some((_, real)) = found else {
            panic!(
                "the ledger names {name}, which world.rs does not declare — \
                 a code was renamed or removed without the ledger moving"
            )
        };
        assert_eq!(
            real, code,
            "the ledger pairs {name} with {code}, but world.rs declares it \
             as {real} — the ledger has the right value in the wrong seat, \
             which is the defect this whole file exists to catch"
        );
    }

    // The claim of coverage is earned by a real `only(&w, …)` call.
    for (name, _) in COVERED.iter() {
        assert!(
            read_by_only(SELF_SRC, name),
            "the ledger claims {name} is covered, but no `only(&w, {name})` \
             call exists in this file — nothing ever drove that code through \
             a world, so the claim is arithmetic and not a check"
        );
    }

    // And the admission of no coverage is checked the same way, so a role
    // check cannot land without the ledger moving with it.
    for (name, _) in NOT_COVERED.iter() {
        assert!(
            !read_by_only(SELF_SRC, name),
            "{name} is read by an `only(&w, …)` call, so it has a role check \
             — move it to COVERED and drop UNCOVERED by one in the same \
             commit"
        );
    }
}

/// The ledger's own range is derived, not asserted.
///
/// `coverage_is_stated_not_implied` scans `1..=EV_MAX` and claims that a new
/// `EV_*` cannot land without someone classifying it. That claim was false
/// while `EV_MAX` was a literal `25` in this file: `EV_FOO: u8 = 26` landed
/// with the ledger green and the new code outside the range it scanned, so
/// the gate would have reported full knowledge of a lane it had not looked
/// at. `EV_MAX` now lives in `world.rs` next to the codes — which halves the
/// problem, because it is at least in the file being edited — and this
/// closes the other half by reading the declarations themselves.
///
/// Parsing a source file in a test is not a habit worth spreading, and it is
/// right here: the fact under assertion is *what the constant block
/// contains*, and no amount of importing can see a constant that the
/// importer was never told about.
#[test]
fn every_event_code_is_in_range() {
    // Shared with `coverage_is_stated_not_implied`, which needs the same
    // declarations to check the ledger's names as well as its values.
    let seen = declared_event_codes();

    assert!(
        seen.len() >= 25,
        "only {} event codes parsed out of world.rs — the constant block's \
         shape changed and this gate is now reading nothing, which is worse \
         than failing",
        seen.len()
    );

    let highest = seen.iter().map(|(_, c)| *c).max().unwrap();
    assert_eq!(
        highest, EV_MAX,
        "world.rs declares an event code {highest} but EV_MAX is {EV_MAX}. \
         The coverage ledger scans 1..=EV_MAX, so the codes past it are \
         unclassified while the gate reads green. Move EV_MAX in the same \
         commit as the new code."
    );
    assert_eq!(
        seen.len(),
        EV_MAX as usize,
        "world.rs declares {} event codes but EV_MAX is {EV_MAX} — the \
         range 1..=EV_MAX has a gap or a duplicate in it, and the ledger's \
         arithmetic assumes neither.",
        seen.len()
    );

    let mut sorted: Vec<u8> = seen.iter().map(|(_, c)| *c).collect();
    sorted.sort_unstable();
    for (i, code) in sorted.iter().enumerate() {
        assert_eq!(
            *code,
            i as u8 + 1,
            "the event codes are not 1..=EV_MAX with no gaps: {:?}",
            seen
        );
    }
}

/// The same ledger discipline, applied to a **value domain** rather than a
/// code space — and it is the half the byte-golden provably cannot cover.
///
/// `every_event_code_is_in_range` above protects *which events exist*. This
/// protects *which values a live event's field may carry*, and the two fail
/// differently. A new `EV_*` at least changes a subtype the decoder has
/// never seen. A new `DEATH_BY_*` changes nothing the wire can see at all:
/// `EV_DEATH`'s layout is untouched, so `test_protocol_golden` is green;
/// the event ring is not in `state_hash`, so `test_replay` is green; every
/// cause is a `u8`, so clippy is green. The only witness is a runtime
/// `Err(Range)` inside the encoder, on the one path nobody runs twice — a
/// death.
///
/// That gap shipped. On 2026-08-05 a branch added `DEATH_BY_ARROW = 3`
/// against a wire whose `DEATH_CAUSE_MAX` was 2; every arrow kill failed to
/// encode, the server counted the range error and sent nothing, and the
/// victim's client never learned it had died — a corpse parked behind a
/// death screen that never opened. The judge reproduced it as
/// `DEATH_BY_HAND -> Ok(14 bytes)` / `DEATH_BY_ARROW -> Err(Range)` and
/// failed the pass on it. `DEATH_CAUSE_MAX` is now *derived* from
/// `DEATH_BY_MAX` rather than restated, which makes the two ends unable to
/// disagree — but a derived bound is only as honest as the constant it is
/// derived from, and nothing yet stopped `DEATH_BY_MAX` from being left
/// behind by a fourth cause. That is what this parses the file to check.
///
/// Parsing source in a test is the same deliberate choice `SRC` is used for
/// above, and for the same reason stated there: the fact under assertion is
/// *what the constant block contains*, and no amount of importing can see a
/// constant the importer was never told about. `use sim_core::world::*` in
/// a hundred tests would not notice `DEATH_BY_ARROW`; reading the block
/// does.
///
/// This reads `world.rs` alone. A `DEATH_BY_*` declared in any other module
/// is protocol's catch: its `every_domain_fits_its_wire_field` scrapes the
/// whole crate and names the stray file against the domain's `home`.
#[test]
fn death_causes_are_a_closed_ledger() {
    const SRC: &str = include_str!("../src/world.rs");

    // Borrowed out of `SRC`, never built — wall 3's `String`/`format!` ban
    // binds a test too, and the names here are `'static` slices already.
    let mut seen: Vec<(&str, u8)> = Vec::new();
    for line in SRC.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("pub const DEATH_BY_") else {
            continue;
        };
        let Some((name, value)) = rest.split_once(": u8 = ") else {
            continue;
        };
        // `DEATH_BY_MAX` is the bound itself, written as `DEATH_BY_SALT`
        // rather than a digit — it names the ledger, it is not in it.
        if name == "MAX" {
            continue;
        }
        let value = value.trim_end_matches(';');
        let cause: u8 = value.parse().unwrap_or_else(|_| {
            panic!(
                "DEATH_BY_{name} is declared as `{value}`, which is not a \
                 literal cause — this parser reads the constant block in \
                 `world.rs`, and a non-literal there makes the domain's \
                 range unknowable to the wire that has to bound it"
            )
        });
        seen.push((name, cause));
    }

    // The `>= 3` guard is the parser's own liveness. If the block's shape
    // changes — a doc comment reflowed onto the declaration, a type that
    // stops being `u8` — every `strip_prefix` above misses and this test
    // passes while reading nothing at all. A gate that silently stops
    // looking is worse than one that fails.
    assert!(
        seen.len() >= 3,
        "only {} death causes parsed out of world.rs — the constant block's \
         shape changed and this gate is now reading nothing, which is worse \
         than failing",
        seen.len()
    );

    let highest = seen.iter().map(|(_, c)| *c).max().unwrap();
    assert_eq!(
        highest, DEATH_BY_MAX,
        "world.rs declares a death cause {highest} but DEATH_BY_MAX is \
         {DEATH_BY_MAX}. protocol derives DEATH_CAUSE_MAX from DEATH_BY_MAX, \
         so this gap is not cosmetic: `encode_event_death` refuses cause \
         {highest} with Err(Range), the server drops the packet, and a body \
         killed that way never learns it died. Move DEATH_BY_MAX in the same \
         commit as the new cause."
    );
    assert_eq!(
        seen.len(),
        DEATH_BY_MAX as usize + 1,
        "world.rs declares {} death causes but DEATH_BY_MAX is \
         {DEATH_BY_MAX} — the causes are 0..=DEATH_BY_MAX with no gaps and \
         no duplicates, and the wire's range check assumes exactly that.",
        seen.len()
    );

    let mut sorted: Vec<u8> = seen.iter().map(|(_, c)| *c).collect();
    sorted.sort_unstable();
    for (i, cause) in sorted.iter().enumerate() {
        assert_eq!(
            *cause, i as u8,
            "the death causes are not 0..=DEATH_BY_MAX with no gaps: {:?}",
            seen
        );
    }
}

// ---------------------------------------------------------------------------
// Research (research v0; research table v1) — `EV_RESEARCH`,
// `EV_RESEARCH_REFUSED`, and the table's use of `EV_OVEN`.
//
// Both research events are own-facts keyed on `a = the player`, which is
// what lets the server route them with `client_slot_of`. `EV_RESEARCH` then
// carries two small integers in `b` and `c` — the recipe and the coin THIS
// verb burned — which is exactly the positional payload a byte-golden
// cannot see swapped, since each fits the other's field. The coin half is
// driven through the tree verb, which burns the node's price: the fixture's
// recipe is 2 and its cost is 5, so the swap is visible. Reading paper
// burns nothing and is checked for exactly that.

/// A world with a placed research table (fixture row 7) and a player
/// holding the sample (item 4) and the coin (item 3).
fn table_world(w: &mut World) {
    w.gather = GatherContent::probe_fixture();
    w.build = BuildContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.craft = sim_core::craft::CraftContent::probe_fixture();
    w.research = sim_core::research::ResearchContent::probe_fixture();
    w.tick(&[Command::Join { id: BUILDER }]);
    let (cx, cz) = buildable_cell(SEED);
    let (x, z) = (
        (cx as f32 + 0.5) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    );
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.players[0].inv[0] = ItemStack {
        item: 10,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: 7,
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(
        w.deploys.len(),
        1,
        "the table has to stand or nothing fires"
    );
    w.players[0].inv[0] = ItemStack {
        item: 4,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: 3,
        count: 20,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
}

/// `EV_RESEARCH: a = player, b = recipe, c = coin burned` — through the
/// tree verb, which burns the node's price. The fixture workbench (deploy
/// row 1) stands a cell over from the table, and the coin is restocked
/// after placing it because the bench's own carrier item is the coin.
#[test]
fn research_names_the_player_then_the_recipe_then_the_price() {
    let mut w = World::new(SEED);
    table_world(&mut w);
    let (cx, cz) = buildable_cell(SEED);
    w.players[0].inv[2] = ItemStack {
        item: 3,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::PlaceDeploy {
        id: BUILDER,
        row: 1,
        cx: cx + 1,
        cz,
        level: 0,
        loc: LOC_PLANE,
        pose: sim_core::footprint::Pose::CENTRE,
    }]);
    assert_eq!(
        w.deploys.len(),
        2,
        "the bench has to stand or nothing fires"
    );
    w.players[0].inv[1] = ItemStack {
        item: 3,
        count: 20,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Unlock {
        id: BUILDER,
        recipe: 2,
    }]);
    let ev = only(&w, EV_RESEARCH);
    assert_eq!(ev.a, BUILDER, "EV_RESEARCH.a is the LEARNER");
    assert_eq!(ev.b, 2, "EV_RESEARCH.b is the RECIPE, not the cost");
    assert_eq!(ev.c, 5, "EV_RESEARCH.c is the COST, not the recipe");
    assert_ne!(
        ev.b, ev.c,
        "the fixture's two fields must differ or this check proves nothing"
    );
}

/// `EV_RESEARCH` again, from the other road (research table v1): reading
/// paper names the reader and the recipe, and burns nothing — the table
/// was paid when the paper was made. The zero is asserted, not assumed,
/// because a read that re-stated the row's price would tell the reader
/// they were charged for something somebody else paid for.
#[test]
fn a_read_names_the_reader_then_the_recipe_and_burns_nothing() {
    let mut w = World::new(SEED);
    table_world(&mut w);
    w.players[0].inv[5] = sim_core::research::blueprint_of(&w.research, 4);
    w.tick(&[Command::Research {
        id: BUILDER,
        slot: 5,
    }]);
    let ev = only(&w, EV_RESEARCH);
    assert_eq!(ev.a, BUILDER, "EV_RESEARCH.a is the READER");
    assert_eq!(ev.b, 2, "EV_RESEARCH.b is the RECIPE the paper names");
    assert_eq!(ev.c, 0, "EV_RESEARCH.c is the coin THIS verb burned: none");
}

/// `EV_OVEN`, from a research table (research table v1): the start is
/// `lit` by the hand that pressed, and the landing is the snuff with no
/// actor — the table's clock ran out, nobody pressed anything. The table
/// stands on the ground here and the builder is id 4, so the cell key, the
/// level and the actor are three different numbers.
#[test]
fn a_research_table_names_its_cell_then_its_state_then_who_started_it() {
    let mut w = World::new(SEED);
    table_world(&mut w);
    let (cx, cz) = buildable_cell(SEED);
    let i = w
        .deploys
        .table_index(box_key(cx, cz, 0, 0))
        .expect("the table is a container since research table v1");
    w.deploys.set_box_slot(
        i,
        0,
        ItemStack {
            item: 4,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );
    w.deploys.set_box_slot(
        i,
        1,
        ItemStack {
            item: 3,
            count: 20,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );
    w.tick(&[Command::Use {
        id: BUILDER,
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
    }]);
    let start = only(&w, EV_OVEN);
    assert_eq!(start.a, cell_key(cx, cz), "EV_OVEN.a is the CELL KEY");
    assert_eq!(start.b >> 16, 0, "EV_OVEN.b's high field is LEVEL");
    assert_eq!(
        start.b & 1,
        1,
        "EV_OVEN.b bit 0 is LIT: the research started"
    );
    assert_eq!(start.c, BUILDER, "EV_OVEN.c is the hand that pressed");
    assert_ne!(start.a, start.c, "and the cell and the hand differ");

    let mut landed = None;
    for _ in 0..(w.research.table_ticks as u64 + 2 * sim_core::oven::OVEN_PERIOD_TICKS) {
        w.tick(&[]);
        if count(&w, EV_OVEN) > 0 {
            landed = Some(only(&w, EV_OVEN));
            break;
        }
    }
    let landed = landed.expect("the research never landed");
    assert_eq!(
        landed.a,
        cell_key(cx, cz),
        "the landing names the same cell"
    );
    assert_eq!(landed.b & 1, 0, "and it is out: the research is done");
    assert_eq!(
        landed.c, 0,
        "with no actor — the clock ran out, nobody pressed"
    );
}

/// `EV_RESEARCH_REFUSED: a = player, b = reason`.
#[test]
fn research_refused_names_the_player_then_why() {
    let mut w = World::new(SEED);
    table_world(&mut w);
    // An empty slot: a refusal that needs nothing else arranged.
    w.tick(&[Command::Research {
        id: BUILDER,
        slot: 9,
    }]);
    let ev = only(&w, EV_RESEARCH_REFUSED);
    assert_eq!(ev.a, BUILDER, "EV_RESEARCH_REFUSED.a is the ASKER");
    assert_eq!(
        ev.b,
        sim_core::research::REFUSE_R_SLOT,
        "EV_RESEARCH_REFUSED.b is the REASON"
    );
    assert_ne!(
        ev.a, ev.b,
        "and they differ, so a swap shows here rather than passing"
    );
}

/// `EV_KNOWN: a = the player who holds it, b = the mask's low 32 bits,
/// c = its high 32 bits`.
///
/// A `u64` through two `u32` fields, which is this file's packed-field
/// exposure at its widest: a check made with a small mask is blind to `b`
/// and `c` being swapped, because the high half would be 0 either way and
/// zero survives any permutation with itself. The fixture sets bit 3 and
/// bit 40, so the halves are 8 and 256 — different from each other and
/// from the player id, which is what makes the three assertions below able
/// to fail.
///
/// **The cause is a real death, not a hand-set flag**, and that is the
/// second thing this checks. `wake` rebuilds the record from
/// `Player::default()` and names what a body carries through; until
/// 2026-08-15 `known` was not on that list, so every death deleted every
/// blueprint the player had bought with FILLER. The clock kills the body
/// here — `starve` is the same real cause `respawn_names_the_player…`
/// uses — and the mask has to come back out the other side intact.
#[test]
fn known_names_the_holder_then_the_mask_low_half_first() {
    const HOLDER: u32 = 6;
    // Bits 3, 40, 70 and 105: `KNOWN_MASK_BITS` is 128, so every 32-bit
    // quarter is reachable, and these put 8 and 256 in `EV_KNOWN`'s `b` and
    // `c`, 64 and 512 in `EV_KNOWN_HI`'s.
    const WIDE: u128 = 1 << 3 | 1 << 40 | 1 << 70 | 1 << 105;

    let mut w = World::new(SEED);
    w.combat = CombatContent::probe_fixture();
    w.survival = SurvivalContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.tick(&[Command::Join { id: HOLDER }]);
    // The join stated an empty mask, which is a fact and is checked in
    // `research.rs`. Set the blueprints the body is about to die holding.
    w.players[0].known = WIDE;

    starve(&mut w);
    w.tick(&[Command::Respawn {
        id: HOLDER,
        on_bag: false,
    }]);

    let ev = only(&w, EV_KNOWN);
    distinct3(ev, "EV_KNOWN");
    assert_eq!(ev.a, HOLDER, "EV_KNOWN.a is who holds the blueprints");
    assert_eq!(
        ev.b, WIDE as u32,
        "EV_KNOWN.b is the LOW 32 bits — `encode_event_known` reassembles \
         `b | c << 32`, so the halves reversed here would hand the client \
         a mask naming recipes nobody bought"
    );
    assert_eq!(ev.c, (WIDE >> 32) as u32, "EV_KNOWN.c is the high 32 bits");
    let hi = only(&w, EV_KNOWN_HI);
    distinct3(hi, "EV_KNOWN_HI");
    assert_eq!(hi.a, HOLDER, "EV_KNOWN_HI.a is who holds the blueprints");
    assert_eq!(hi.b, (WIDE >> 64) as u32, "EV_KNOWN_HI.b is bits 64..96");
    assert_eq!(hi.c, (WIDE >> 96) as u32, "EV_KNOWN_HI.c is bits 96..128");
    assert_eq!(
        ev.b as u128 | (ev.c as u128) << 32 | (hi.b as u128) << 64 | (hi.c as u128) << 96,
        WIDE,
        "the four quarters do not reassemble into the mask the body held"
    );

    // And the sim agrees with what it just announced: a death that dropped
    // the mask but announced the old one would satisfy every check above.
    assert_eq!(
        w.players[0].known, WIDE,
        "a real death erased blueprints bought with FILLER — `wake` is not \
         carrying `known` across"
    );
}

// ---------------------------------------------------------------------------
// The trust ledger (`EV_TRUST`) — `PLAYERS.md` wall 3.
//
// The one event in this lane whose subject is a *pair of people*, and the
// only one carrying whether the counterparty was online. Everything this
// file's header says about role checks applies harder here: `a` and `b`
// are both player ids, so a swap at an emit site turns "the stranger
// worked the owner's door" into "the owner worked the stranger's" and no
// other gate in this repo can see it — the encoder cannot, because nothing
// encodes this event at all. `distinct3` refuses a fixture where the two
// ids are the same number, and every cause below drives a *stranger*
// against a *builder* so they never can be.
//
// `c` is two packed fields, which takes `distinct_halves`' discipline one
// pack narrower: `verb << 8 | presence`, and a reading where the verb and
// the presence carry the same number is blind to the pack reversed. The
// three causes are paired as a derangement — door/asleep, auth/gone,
// container/awake — so every value in both domains is driven, no reading
// has verb == presence, and neither byte can be a constant across the
// file. `distinct_pack8` fails loudly if a later edit lines a pair up.

/// A stranger — a second body, joined into the builder's world and stood
/// at the builder's feet so every reach check the verbs make is paid.
///
/// `BUILDER + 1` rather than a small number: `EV_TRUST` carries two player
/// ids side by side and the whole point of this suite is that swapping
/// them is visible, so the two must differ and neither may be 0 or 1 —
/// which is what half the packed fields in this lane read as.
const OUTSIDER: u32 = BUILDER + 1;

fn stand_an_outsider(w: &mut World) {
    assert_ne!(
        OUTSIDER, BUILDER,
        "the two bodies must be distinguishable or a swapped a/b reads green"
    );
    w.tick(&[Command::Join { id: OUTSIDER }]);
    let slot = outsider_slot(w);
    w.players[slot].body = w.players[0].body;
}

fn outsider_slot(w: &World) -> usize {
    (0..8)
        .find(|&i| w.players[i].active && w.players[i].id == OUTSIDER)
        .expect("the outsider joined")
}

/// Put the builder's body to sleep through the real verb, and prove it — a
/// `Leave` that silently did nothing would leave every presence assertion
/// below reading `AWAKE` and passing for the wrong reason.
fn put_the_builder_to_sleep(w: &mut World) {
    w.tick(&[Command::Leave { id: BUILDER }]);
    assert!(
        w.players[0].sleeping,
        "the builder is still awake after Leave — the fixture, not the \
         mechanic"
    );
    assert!(
        w.players[0].active,
        "a sleeper keeps its slot (`Player::sleeping`). If it stopped doing \
         so, the ASLEEP cause below is measuring GONE and naming it ASLEEP"
    );
}

/// Take the sleeping builder's body out of the world through the real
/// verb. `Command::Evict` is the second phase of the server's two-phase
/// eviction and the only way a body ever vacates its slot (`world.rs`), so
/// `PRESENCE_GONE` is proven against a cause the sim can actually produce
/// rather than against a poked `active` flag.
fn evict_the_builder(w: &mut World) {
    put_the_builder_to_sleep(w);
    w.tick(&[Command::Evict { id: BUILDER }]);
    assert!(
        !w.players.iter().any(|p| p.active && p.id == BUILDER),
        "the eviction left the builder's body in the world — this cause is \
         measuring ASLEEP and naming it GONE"
    );
}

/// `distinct_halves`, one pack narrower: `EV_TRUST.c` is `verb << 8 |
/// presence`, two byte fields rather than two halfwords, and a reading
/// where they carry the same number cannot see the pack reversed.
fn distinct_pack8(packed: u32, what: &str) {
    assert!(
        packed >> 8 != packed & 0xff,
        "{what} packs {} into both bytes, so this check cannot see the pack \
         reversed. Move the fixture, not the assertion.",
        packed >> 8
    );
}

/// The ledger copy of this tick's one trust row (`sim_core::trust`, trust
/// ledger v1): the same row, in the ring the shard drains and logs.
///
/// Checked field for field against the event the role checks have just
/// read, so every role assertion in a cause covers the ledger as well. A row
/// that reached the ledger swapped, or with its bytes reversed, while the
/// event stayed right is a record that is wrong with this whole file green.
/// The shard reads only the ledger.
fn ledger_mirrors(w: &World, t: SimEvent) {
    let want = TrustRow {
        actor: t.a,
        counterparty: t.b,
        verb: (t.c >> 8) as u8,
        presence: (t.c & 0xff) as u8,
    };
    assert_eq!(
        w.trust.rows(),
        &[want],
        "the trust ledger must hold exactly the row EV_TRUST announced, field \
         for field. The event is the lossy copy; the ledger is the record"
    );
    assert_eq!(
        w.trust.tick() + 1,
        w.tick,
        "a ledger row names the tick it was applied in, which is one behind \
         `world.tick` once the tick has run"
    );
}

/// The silence half of [`ledger_mirrors`]: no event, and no ledger row.
fn ledger_silent(w: &World) {
    assert!(
        w.trust.is_empty(),
        "EV_TRUST was silent but the ledger kept {:?}. The two copies are \
         built on one line and must fall silent together",
        w.trust.rows()
    );
}

/// `EV_TRUST: a = the player who acted, b = the counterparty, c = verb << 8
/// | presence` — cause one: **a door, against an owner who is asleep.**
///
/// The offline raid, which is the row the whole ledger exists for. The
/// leaf is bare on purpose: a door with no lock is anyone's
/// (`reference/DOORS.md` §1), so nothing here is about a grant — it is a
/// hand working a leaf somebody else placed, which is exactly the fact a
/// raid record wants and exactly the fact no other event in this lane
/// carries. `EV_DOOR` announces the leaf on the same tick and is asserted
/// here, because the trust row deliberately carries no address and a
/// reader joins the two by tick.
#[test]
fn trust_names_the_actor_the_owner_and_a_door_worked_while_they_slept() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);
    stand_an_outsider(&mut w);
    put_the_builder_to_sleep(&mut w);

    w.tick(&[Command::Use {
        id: OUTSIDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
    }]);

    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    distinct3(t, "EV_TRUST");
    distinct_pack8(t.c, "EV_TRUST.c");
    assert_eq!(
        t.a, OUTSIDER,
        "EV_TRUST.a is the hand that ACTED, not whose door it was"
    );
    assert_eq!(
        t.b, BUILDER,
        "EV_TRUST.b is the COUNTERPARTY — the player whose record the verb \
         answered to. Reading the actor here is the a/b swap this whole \
         file exists to catch, committed on the one event where it rewrites \
         who betrayed whom"
    );
    assert_eq!(
        t.c >> 8,
        TRUST_DOOR as u32,
        "EV_TRUST.c's high byte is the VERB"
    );
    assert_eq!(
        t.c & 0xff,
        PRESENCE_ASLEEP as u32,
        "EV_TRUST.c's low byte is the PRESENCE, and the owner is a sleeper"
    );
    // The address is not on this event and is not lost: the verb's own
    // addressed announcement rides the same tick.
    assert_eq!(
        count(&w, EV_DOOR),
        1,
        "the trust row carries no address, so it is only readable joined to \
         the verb's own event on the same tick — and there is no EV_DOOR here"
    );
    // And the verb actually happened. A role check against a cause that did
    // nothing is a check on a lie.
    assert!(
        w.deploys
            .entries()
            .iter()
            .any(|d| d.cx == cx && d.cz == cz && d.level == UPPER && d.open),
        "the leaf never moved, so this row is about nothing"
    );
}

/// Cause two: **a grant, against an owner whose body is gone.**
///
/// `knock_and_auth_name_the_door_then_the_player`'s fixture — a lock the
/// outsider has never been on, a correct code — with the owner evicted
/// first. Two things ride on the pairing. `PRESENCE_GONE` is its own value
/// and not a shade of `ASLEEP`, so it needs its own cause; and this reading
/// must differ from cause one's in *both* bytes, or neither byte is proven
/// to be a channel.
#[test]
fn trust_names_a_grant_taken_on_the_lock_of_a_body_that_is_gone() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);
    bolt_lock(&mut w, cx, cz, UPPER, DOOR_EDGE);
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_SET_CODE,
        code: 1234,
    }]);
    stand_an_outsider(&mut w);
    evict_the_builder(&mut w);

    w.tick(&[Command::Access {
        id: OUTSIDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_ENTER,
        code: 1234,
    }]);

    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    distinct3(t, "EV_TRUST");
    distinct_pack8(t.c, "EV_TRUST.c");
    assert_eq!(t.a, OUTSIDER, "EV_TRUST.a is the hand that ACTED");
    assert_eq!(
        t.b, BUILDER,
        "EV_TRUST.b is the lock's OWNER, not the hand it just remembered — \
         and an evicted body is still a counterparty, which is the whole \
         reason GONE is a value rather than a silence"
    );
    assert_eq!(
        t.c >> 8,
        TRUST_AUTH as u32,
        "a code entered on a lock is TRUST_AUTH, not TRUST_DOOR — the two \
         readings in this file must differ in this byte or it is a constant"
    );
    assert_eq!(
        t.c & 0xff,
        PRESENCE_GONE as u32,
        "the owner's body left its slot, so the presence byte is GONE — not \
         ASLEEP, which would claim a body was standing there to be raided"
    );
    assert_eq!(
        count(&w, EV_AUTH),
        1,
        "the grant's own addressed event rides the same tick as its trust row"
    );
}

/// Cause three: **a container, against an owner who is watching.**
///
/// The third verb and the third presence, and the one reading in this file
/// taken while the counterparty is standing right there — which is the
/// control the other two are measured against: the same act, logged
/// differently only because somebody was home.
///
/// The container is the fixture's fire, which is a box as far as the move
/// verb is concerned (`deploy::holds_items`): the probe fixture carries no
/// plain box row, and the branch under test is `boxes()[ci].owner`, the
/// same field for both.
#[test]
fn trust_names_a_container_opened_while_its_owner_watches() {
    let mut w = World::new(SEED);
    w.cook = CookContent::probe_fixture();
    let (cx, cz) = builder_world(&mut w);
    // The fixture's fire holds item 6 and costs item 0 to place; the
    // builder's kit carries neither, and slot 4 is the one `builder_world`
    // leaves free for exactly this.
    w.players[0].inv[4] = ItemStack {
        item: 6,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    place_deploy(&mut w, DEPLOY_FIRE, cx, cz, GROUND, LOC_PLANE);
    let key = box_key(cx, cz, GROUND, 0);
    let bi = w.deploys.box_index(key).expect("the fire is a container");
    w.deploys.set_box_slot(
        bi,
        0,
        ItemStack {
            item: FILLER,
            count: JUNK_COUNT,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        },
    );
    stand_an_outsider(&mut w);
    let os = outsider_slot(&w);
    w.players[os].inv[0] = ItemStack::default();
    assert!(
        !w.players[0].sleeping,
        "this cause wants the owner AWAKE; a sleeping one here would leave \
         the presence byte with only two of its three values driven"
    );

    w.tick(&[Command::Move {
        id: OUTSIDER,
        cont: key,
        from_kind: inventory::CONT_BOX,
        from_slot: 0,
        to_kind: CONT_SELF,
        to_slot: 0,
        count: JUNK_COUNT,
    }]);

    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    distinct3(t, "EV_TRUST");
    distinct_pack8(t.c, "EV_TRUST.c");
    assert_eq!(t.a, OUTSIDER, "EV_TRUST.a is the hand that ACTED");
    assert_eq!(t.b, BUILDER, "EV_TRUST.b is the container's OWNER");
    assert_eq!(
        t.c >> 8,
        TRUST_CONT as u32,
        "a hand in somebody's box is TRUST_CONT"
    );
    assert_eq!(
        t.c & 0xff,
        PRESENCE_AWAKE as u32,
        "the owner is standing there, so the presence byte is AWAKE"
    );
    assert_eq!(
        count(&w, EV_MOVED),
        1,
        "the move's own addressed event rides the same tick as its trust row"
    );
    assert_eq!(
        w.players[os].inv[0].count, JUNK_COUNT,
        "the withdrawal never landed, so this row is about nothing"
    );
}

/// Cause three by the other verb: **a bag emptied with `Loot`.** Taking
/// one stack with `Move` logs `TRUST_CONT`, so taking all of it with the
/// take-all button must too, or the record depends on which button was
/// pressed. Your own bag stays silent.
#[test]
fn trust_names_a_bag_emptied_with_loot() {
    let mut w = World::new(SEED);
    builder_world(&mut w);
    w.backpack = BackpackContent::probe_fixture();
    stand_an_outsider(&mut w);
    let os = outsider_slot(&w);
    let mut items = [ItemStack::default(); INV_SLOTS];
    items[0] = ItemStack {
        item: FILLER,
        count: JUNK_COUNT,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let bag_of = |w: &mut World, owner: u32| {
        let b = w.players[0].body;
        let tick = w.tick;
        w.backpacks
            .stand_up(
                &w.backpack,
                b.qx,
                b.qy,
                b.qz,
                owner,
                &items,
                tick,
                &mut w.events,
            )
            .expect("the bag stood up");
    };

    bag_of(&mut w, BUILDER);
    w.players[os].inv[0] = ItemStack::default();
    w.tick(&[Command::Loot { id: OUTSIDER }]);
    assert_eq!(
        w.players[os].inv[0].count, JUNK_COUNT,
        "the loot never landed, so this row is about nothing"
    );
    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    assert_eq!(t.a, OUTSIDER, "EV_TRUST.a is the hand that ACTED");
    assert_eq!(t.b, BUILDER, "EV_TRUST.b is the bag's OWNER");
    assert_eq!(t.c >> 8, TRUST_CONT as u32, "a bag is a container");

    bag_of(&mut w, OUTSIDER);
    w.players[os].inv[0] = ItemStack::default();
    w.tick(&[Command::Loot { id: OUTSIDER }]);
    assert_eq!(
        w.players[os].inv[0].count, JUNK_COUNT,
        "the loot refused, so the silence below proves nothing"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "looting your own bag logged a trust row against yourself"
    );
    ledger_silent(&w);
}

/// The two ids that are **not** counterparties, and the silence is the
/// assertion.
///
/// A ledger that logs your own door buries its signal under ordinary play,
/// and one that logs a boar carries rows about a player number that does
/// not exist — `EV_BAG_DROPPED` puts a dead animal's tagged `mob::mob_id`
/// where a player's id goes, so every skinned carcass would mint one. Both
/// filters live in `World::log_trust` and both are driven here, because a
/// filter with no cause is a claim.
#[test]
fn trust_is_silent_for_your_own_door_and_for_an_animals_bag() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    place_piece(&mut w, PIECE_DOORWAY, cx, cz, UPPER, DOOR_EDGE);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_DOOR, cx, cz, UPPER, DOOR_EDGE);

    // Your own door, worked by your own hand: the leaf moves, `EV_DOOR`
    // announces it, and no trust relationship was exercised.
    w.tick(&[Command::Use {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
    }]);
    assert_eq!(
        count(&w, EV_DOOR),
        1,
        "the verb refused, so the silence below proves nothing"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "opening your own door logged a trust row against yourself"
    );
    ledger_silent(&w);

    // A locked door, pressed by a hand the lock does not know. The row is
    // a record of access *exercised*, never of access asked for — the
    // knock is already the event for that, and a ledger that logged the
    // ask would count every rattled handle as a betrayal.
    bolt_lock(&mut w, cx, cz, UPPER, DOOR_EDGE);
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
        op: sim_core::deploy::ACCESS_OP_SET_CODE,
        code: 1234,
    }]);
    stand_an_outsider(&mut w);
    w.tick(&[Command::Use {
        id: OUTSIDER,
        cx,
        cz,
        level: UPPER,
        loc: DOOR_EDGE,
    }]);
    assert_eq!(
        count(&w, EV_KNOCK),
        1,
        "the press never reached the lock, so the silence below proves \
         nothing"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "a refused door logged a trust row — the leaf never moved and \
         nothing was exercised"
    );
    ledger_silent(&w);

    // A bag a dead animal left. `stand_up` is the call `mob.rs` reaches
    // through when a carcass drops one, with the same tagged id in `owner`;
    // standing it here rather than hunting a pig keeps the cause to the one
    // field under test.
    w.backpack = BackpackContent::probe_fixture();
    let carcass = {
        let b = w.players[0].body;
        let mut items = [ItemStack::default(); INV_SLOTS];
        items[0] = ItemStack {
            item: FILLER,
            count: JUNK_COUNT,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let tick = w.tick;
        w.backpacks
            .stand_up(
                &w.backpack,
                b.qx,
                b.qy,
                b.qz,
                sim_core::mob::mob_id(0),
                &items,
                tick,
                &mut w.events,
            )
            .expect("the carcass bag stood up")
    };
    w.players[0].inv[6] = ItemStack::default();
    w.tick(&[Command::Move {
        id: BUILDER,
        cont: carcass,
        from_kind: inventory::CONT_BAG,
        from_slot: 0,
        to_kind: CONT_SELF,
        to_slot: 6,
        count: JUNK_COUNT,
    }]);
    assert_eq!(
        count(&w, EV_MOVED),
        1,
        "the loot refused, so the silence below proves nothing"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "looting an animal's carcass logged a trust row against a mob id \
         sitting in a player id's seat"
    );
    ledger_silent(&w);
}

/// Cause four: **the same `TRUST_AUTH`, through the other store.**
///
/// `EV_AUTH` is one event for two rosters — a lock's remembered list and a
/// hearth's crew — because "who may do this here" is one question
/// (`reference/BUILDING.md` §1 fact 1), and `TRUST_AUTH` follows it for
/// the same reason. Which means the verb has two emit sites, and a cause
/// that only ever drives one of them leaves the other exactly as
/// unwatched as it was before this file existed.
///
/// The path an outsider legitimately takes onto somebody else's crew is
/// the one the rules already allow: the crew empties when its last member
/// leaves, and an empty-crewed hearth is anyone's in reach
/// (`deploy::crew_op`). So the builder steps off their own hearth and the
/// outsider steps on — which is the moment a stranger acquires the right
/// to build, upgrade and deploy inside another player's claim, with the
/// owner standing right there.
///
/// The second half is the half the trust row exists for: a `CREW_LEAVE`
/// pressed by a hand that was never on the list is a deliberate no-op
/// (refusing it would tell a stranger whether the crew knew them), and it
/// still announces. A row there would say a relationship moved when
/// nothing did.
#[test]
fn trust_names_a_crew_seat_taken_on_someone_elses_hearth() {
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    stand_a_storey(&mut w, cx, cz);
    up_a_storey(&mut w, cx, cz);
    place_deploy(&mut w, DEPLOY_HEARTH, cx, cz, UPPER, LOC_PLANE);
    stand_an_outsider(&mut w);

    // The no-op first, while the crew still holds only its owner: the
    // outsider is not on it, so leaving it changes nothing.
    w.tick(&[Command::Access {
        id: OUTSIDER,
        cx,
        cz,
        level: UPPER,
        loc: LOC_PLANE,
        op: sim_core::deploy::ACCESS_OP_CREW_LEAVE,
        code: 0,
    }]);
    assert_eq!(
        count(&w, EV_AUTH),
        1,
        "the op never reached the hearth, so the silence below proves nothing"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "a crew op that moved no membership logged a trust row"
    );
    ledger_silent(&w);

    // The owner steps off their own hearth, which empties the crew.
    w.tick(&[Command::Access {
        id: BUILDER,
        cx,
        cz,
        level: UPPER,
        loc: LOC_PLANE,
        op: sim_core::deploy::ACCESS_OP_CREW_LEAVE,
        code: 0,
    }]);
    assert!(
        w.deploys.hearths()[0].crew.is_empty(),
        "the owner is still on the crew, so the join below is a refusal \
         rather than the seat this cause is about"
    );
    assert_eq!(
        count(&w, EV_TRUST),
        0,
        "leaving your OWN hearth's crew logged a trust row against yourself"
    );
    ledger_silent(&w);

    // And the outsider takes the seat.
    w.tick(&[Command::Access {
        id: OUTSIDER,
        cx,
        cz,
        level: UPPER,
        loc: LOC_PLANE,
        op: sim_core::deploy::ACCESS_OP_CREW_JOIN,
        code: 0,
    }]);

    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    distinct3(t, "EV_TRUST");
    distinct_pack8(t.c, "EV_TRUST.c");
    assert_eq!(t.a, OUTSIDER, "EV_TRUST.a is the hand that ACTED");
    assert_eq!(
        t.b, BUILDER,
        "EV_TRUST.b is the hearth's OWNER — the field `HearthRec` keeps for \
         exactly this, and deliberately not the crew, which is now the \
         actor alone"
    );
    assert_eq!(
        t.c >> 8,
        TRUST_AUTH as u32,
        "a crew seat is TRUST_AUTH, the same value the lock's grant carries"
    );
    assert_eq!(
        t.c & 0xff,
        PRESENCE_AWAKE as u32,
        "the owner is standing there watching it happen"
    );
    assert_eq!(
        count(&w, EV_AUTH),
        1,
        "the crew op's own addressed event rides the same tick as its trust \
         row — the trust row carries no address and is only readable joined \
         to it"
    );
    assert!(
        w.deploys.hearths()[0].crew.contains(OUTSIDER),
        "the seat was never taken, so this row is about nothing"
    );
}

/// Cause five: **a give** (`Command::Give`). The actor is the hand that
/// gave and the counterparty is the RECEIVER — the pack the verb filled —
/// who is standing there, so the presence is awake. The verb's own event
/// is the receiver's `EV_GATHER` on the same tick.
#[test]
fn trust_names_the_giver_the_receiver_and_a_give() {
    let mut w = duel_world();
    for s in w.players[1].inv.iter_mut() {
        *s = ItemStack::default();
    }
    w.players[0].inv[2] = ItemStack {
        item: FILLER,
        count: JUNK_COUNT,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let frame = InputFrame {
        seq: 1,
        yaw: YAW,
        pitch: aim_at(&w, 0, 1),
        ..Default::default()
    };
    w.tick(&[
        Command::Input {
            id: ATTACKER,
            frame,
            favour: 0,
        },
        Command::Give {
            id: ATTACKER,
            slot: 2,
            count: JUNK_COUNT,
            target: VICTIM,
        },
    ]);

    let t = only(&w, EV_TRUST);
    ledger_mirrors(&w, t);
    distinct3(t, "EV_TRUST");
    distinct_pack8(t.c, "EV_TRUST.c");
    assert_eq!(t.a, ATTACKER, "EV_TRUST.a is the hand that GAVE");
    assert_eq!(
        t.b, VICTIM,
        "EV_TRUST.b is the RECEIVER, whose pack the give filled"
    );
    assert_eq!(t.c >> 8, TRUST_GIVE as u32, "a hand-over is TRUST_GIVE");
    assert_eq!(
        t.c & 0xff,
        PRESENCE_AWAKE as u32,
        "a give needs a standing body, so the receiver is awake"
    );
    let g = only(&w, EV_GATHER);
    assert_eq!(
        (g.a, g.b, g.c),
        (VICTIM, (FILLER as u32) << 16 | JUNK_COUNT as u32, 0),
        "the give's own event is the receiver's EV_GATHER on the same tick"
    );
    assert_eq!(
        sim_core::craft::inv_count(&w.players[1].inv, FILLER),
        JUNK_COUNT as u32,
        "the stack never arrived, so this row is about nothing"
    );
}

/// `death_causes_are_a_closed_ledger`'s discipline, applied to `EV_TRUST`'s
/// two value domains — and it is here for the *weaker* of the two reasons,
/// which is worth being explicit about.
///
/// A stray `DEATH_BY_*` is caught eventually, by an encoder returning
/// `Err(Range)` on a real death. Nothing encodes `EV_TRUST`, so a stray
/// `TRUST_*` or `PRESENCE_*` is caught by nothing at all: it would ride the
/// ring, reach whatever sink reads it, and become a column in the record
/// with no name anywhere. This parse is the only thing between that and a
/// silently widened log.
#[test]
fn trust_verbs_and_presences_are_closed_ledgers() {
    const SRC: &str = include_str!("../src/world.rs");

    for (prefix, bound) in [
        ("pub const TRUST_", TRUST_VERB_MAX),
        ("pub const PRESENCE_", PRESENCE_MAX),
    ] {
        // Borrowed out of `SRC`, never built — wall 3's `String` ban binds
        // a test too, and the names here are `'static` slices already.
        let mut seen: Vec<(&str, u8)> = Vec::new();
        for line in SRC.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix(prefix) else {
                continue;
            };
            let Some((name, value)) = rest.split_once(": u8 = ") else {
                continue;
            };
            // The bound names the ledger; it is not in it. `VERB_MAX`
            // rather than a bare `MAX` on the verb side because the two
            // domains would otherwise share a stem the day a third lands.
            if name == "VERB_MAX" || name == "MAX" {
                continue;
            }
            let value = value.trim_end_matches(';');
            let v: u8 = value.parse().unwrap_or_else(|_| {
                panic!(
                    "{prefix}{name} is declared as `{value}`, which is not a \
                     literal — this parser reads the constant block in \
                     `world.rs`, and a non-literal there makes the domain's \
                     range unknowable"
                )
            });
            seen.push((name, v));
        }

        // The parser's own liveness. Reflow the block and every
        // `strip_prefix` misses, which passes while reading nothing — a
        // gate that silently stops looking is worse than one that fails.
        assert!(
            seen.len() >= 3,
            "only {} values parsed for {prefix}* out of world.rs — the \
             constant block's shape changed and this gate is now reading \
             nothing, which is worse than failing",
            seen.len()
        );

        let highest = seen.iter().map(|(_, v)| *v).max().unwrap();
        assert_eq!(
            highest, bound,
            "world.rs declares a {prefix}* value {highest} against a bound \
             of {bound}. Nothing encodes EV_TRUST, so no wire check will \
             ever notice: move the bound in the same commit as the value, \
             and give the value a cause in this file."
        );
        // 1..=bound with no gaps. Zero is deliberately not a value in
        // either domain (`world.rs` says why): `c` packs two bytes, and a
        // zero in either reads the same as a byte nobody wrote.
        let mut sorted: Vec<u8> = seen.iter().map(|(_, v)| *v).collect();
        sorted.sort_unstable();
        assert_eq!(
            sorted.len(),
            bound as usize,
            "{prefix}* declares {} values against a bound of {bound} — the \
             domain is 1..={bound} with no gaps and no duplicates",
            sorted.len()
        );
        for (i, v) in sorted.iter().enumerate() {
            assert_eq!(
                *v,
                i as u8 + 1,
                "the {prefix}* values are not 1..={bound} with no gaps: {:?}",
                seen
            );
        }
    }
}

#[test]
fn assist_fields_name_the_helper_target_and_elapsed_ticks() {
    let mut w = duel_world();
    w.players[1].wounded = true;
    w.players[1].hp = sim_core::wound::WOUNDED_HP;
    w.players[1].wound_until = w.tick + 100;
    for n in 0..4 {
        w.tick(&[
            Command::Assist {
                id: ATTACKER,
                target: VICTIM,
            },
            Command::Input {
                id: ATTACKER,
                frame: InputFrame {
                    seq: n,
                    buttons: sim_core::input::BTN_ASSIST,
                    yaw: 0,
                    pitch: aim_at(&w, 0, 1),
                    ..Default::default()
                },
                favour: 0,
            },
        ]);
    }
    let e = only(&w, EV_ASSIST);
    distinct3(e, "EV_ASSIST");
    assert_eq!(e.a, ATTACKER);
    assert_eq!(e.b, VICTIM);
    assert_eq!(e.c, 4);
}

/// `EV_HEALED: a = the player healed, b = who healed them, c = the item`
/// — a syringe from the attacker's pack on the hurt victim in front of
/// them. Ids 2 and 1 and an item index off both keep the three apart.
#[test]
fn healed_names_the_healed_then_the_healer_then_the_item() {
    use sim_core::survival::{ConsumableDef, SurvivalContent};
    const SYRINGE: u16 = 40;
    let mut w = duel_world();
    let mut sc = SurvivalContent::EMPTY;
    sc.max_food = MAX_FOOD;
    sc.max_water = MAX_WATER;
    sc.food_span_ticks = 1 << 30;
    sc.water_span_ticks = 1 << 30;
    sc.consumable[SYRINGE as usize] = ConsumableDef {
        health: 15,
        seconds: 2,
        ..ConsumableDef::NONE
    };
    sc.revive[SYRINGE as usize] = true;
    w.survival = sc;
    w.players[0].inv[3] = ItemStack {
        item: SYRINGE,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[1].hp = FIXTURE_HP as u16 / 2;
    let look = |w: &World, seq| Command::Input {
        id: ATTACKER,
        frame: InputFrame {
            seq,
            yaw: YAW,
            pitch: aim_at(w, 0, 1),
            ..Default::default()
        },
        favour: 0,
    };
    let a = look(&w, 0);
    w.tick(&[a]);
    let a = look(&w, 1);
    w.tick(&[
        a,
        Command::Treat {
            id: ATTACKER,
            slot: 3,
            target: VICTIM,
        },
    ]);
    let e = only(&w, EV_HEALED);
    distinct3(e, "EV_HEALED");
    assert_eq!(e.a, VICTIM, "EV_HEALED.a is the player HEALED");
    assert_eq!(e.b, ATTACKER, "EV_HEALED.b is the HEALER");
    assert_eq!(e.c, SYRINGE as u32, "EV_HEALED.c is the ITEM");
}

/// `EV_VEND_REFUSED: a = player, b = reason, c = offer`, then
/// `EV_VEND: a = player, b = offer, c = times` — out of reach first, then
/// at the kiosk with the price in the pack.
#[test]
fn a_vend_names_the_player_the_offer_and_the_times() {
    use sim_core::vend::{VendOffer, REFUSE_V_REACH};
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.vend.offers[0] = VendOffer {
        vendor: 1,
        pay: 1,
        pay_n: 3,
        get: 2,
        get_n: 4,
        unlock: 0,
    };
    w.vend.count = 1;
    w.tick(&[Command::Join { id: BUILDER }]);
    let t = w.haven.town;
    assert!(t.live, "the fixture seed has a town");
    w.players[0].inv[0] = ItemStack {
        item: 1,
        count: 6,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let (x, z) = sim_core::town::kiosk_world(&t, 1).unwrap();
    w.players[0].body = Body::at(SEED, hv(SEED), x + 40.0, z);
    w.tick(&[Command::Vend {
        id: BUILDER,
        offer: 0,
        times: 2,
    }]);
    let ev = only(&w, EV_VEND_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_V_REACH, 0));

    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.tick(&[Command::Vend {
        id: BUILDER,
        offer: 0,
        times: 2,
    }]);
    let ev = only(&w, EV_VEND);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 0, 2));
    let inv = &w.players[0].inv;
    assert_eq!(sim_core::craft::inv_count(inv, 1), 0, "paid 3 × 2");
    assert_eq!(sim_core::craft::inv_count(inv, 2), 8, "got 4 × 2");
}

/// `EV_SHOP: a = player, b = box key, c = op << 16 | row << 8 | times`, then
/// `EV_SHOP_REFUSED: a = player, b = box key, c = reason << 24 | op << 16 |
/// row << 8 | times` — the fixture's fire row made a vending machine, an
/// offer set on row 2, then a buy of one lot from the empty machine.
#[test]
fn a_shop_press_names_the_presser_the_machine_then_the_press() {
    use sim_core::shop::{ShopAct, REFUSE_SH_STOCK, SHOP_OP_BUY, SHOP_OP_SET};
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    w.deploy.defs[DEPLOY_FIRE as usize].arch = sim_core::deploy::ARCH_VENDING;
    w.deploy.shop_coin = FILLER;
    w.players[0].inv[4] = ItemStack {
        item: 6,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    place_deploy(&mut w, DEPLOY_FIRE, cx, cz, GROUND, LOC_PLANE);
    let b = w.deploys.boxes()[0];
    let key = box_key(b.cx, b.cz, b.level, b.loc);
    assert!(w.deploys.vending_index(key).is_some());

    w.tick(&[Command::Shop {
        id: BUILDER,
        key,
        act: ShopAct::Set {
            row: 2,
            item: 3,
            lot: 2,
            price: 5,
        },
    }]);
    let ev = only(&w, EV_SHOP);
    distinct3(ev, "EV_SHOP");
    assert_eq!(ev.a, BUILDER, "EV_SHOP.a is the presser");
    assert_eq!(ev.b, key, "EV_SHOP.b is the machine's box key");
    assert_eq!(
        ev.c,
        (SHOP_OP_SET as u32) << 16 | 2 << 8,
        "EV_SHOP.c is the press"
    );

    w.tick(&[Command::Shop {
        id: BUILDER,
        key,
        act: ShopAct::Buy {
            row: 2,
            times: 1,
            terms: sim_core::shop::ShopOffer {
                item: 3,
                lot: 2,
                price: 5,
            },
        },
    }]);
    let ev = only(&w, EV_SHOP_REFUSED);
    assert_eq!(ev.a, BUILDER, "EV_SHOP_REFUSED.a is the presser");
    assert_eq!(ev.b, key, "EV_SHOP_REFUSED.b is the machine's box key");
    assert_eq!(
        ev.c,
        REFUSE_SH_STOCK << 24 | (SHOP_OP_BUY as u32) << 16 | 2 << 8 | 1,
        "EV_SHOP_REFUSED.c is the reason over the press"
    );
}

/// A world at THE GATE with the fixture's item 1 as the casino's coin, 50 of
/// it in the pack, and a salt.
fn casino_world() -> World {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.deploy.shop_coin = 1;
    w.arc.salt = 0x5A17_0000_0000_00C3;
    w.tick(&[Command::Join { id: BUILDER }]);
    assert!(w.haven.town.live, "the fixture seed has a town");
    w.players[0].inv[0] = ItemStack {
        item: 1,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w
}

/// `EV_WHEEL_REFUSED: a = player, b = reason, c = colour << 16 | stake`,
/// `EV_WHEEL_BET: a = player, b = colour, c = stake on it`, `EV_WHEEL_SPIN:
/// a = round, b = segment` and `EV_WHEEL_PAID: a = player, b = staked, c =
/// paid` — a bet out of reach, two on purple at a terminal, then the spin and
/// the payout.
#[test]
fn a_wheel_round_names_the_bettor_the_colour_the_landing_and_the_pay() {
    use sim_core::casino::{
        wheel_segment, REFUSE_CA_REACH, WHEEL, WHEEL_OPEN_TICKS, WHEEL_PAYS, WHEEL_ROUND_TICKS,
    };
    let mut w = casino_world();
    let (x, z) = sim_core::town::wheel_terminal_world(&w.haven.town, 2).unwrap();
    w.players[0].body = Body::at(SEED, hv(SEED), x + 40.0, z);
    let bet = |stake| Command::Wheel {
        id: BUILDER,
        colour: 3,
        stake,
    };
    w.tick(&[bet(7)]);
    let ev = only(&w, EV_WHEEL_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_CA_REACH, 3 << 16 | 7));

    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.tick(&[bet(7)]);
    let ev = only(&w, EV_WHEEL_BET);
    distinct3(ev, "EV_WHEEL_BET");
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 3, 7));
    w.tick(&[bet(5)]);
    let ev = only(&w, EV_WHEEL_BET);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 3, 12), "c is the whole stake");

    let round = w.tick / WHEEL_ROUND_TICKS + 3;
    w.tick = round * WHEEL_ROUND_TICKS + WHEEL_OPEN_TICKS;
    w.tick(&[]);
    let seg = wheel_segment(SEED, w.arc.salt, round);
    let ev = only(&w, EV_WHEEL_SPIN);
    assert_eq!((ev.a, ev.b, ev.c), (round as u32, seg as u32, 0));

    w.tick = (round + 1) * WHEEL_ROUND_TICKS - 1;
    w.tick(&[]);
    let paid = if WHEEL[seg as usize] == 3 {
        12 * (WHEEL_PAYS[3] + 1)
    } else {
        0
    };
    let ev = only(&w, EV_WHEEL_PAID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 12, paid));
    assert_eq!(
        sim_core::craft::inv_count(&w.players[0].inv, 1),
        50 - 12 + paid
    );
}

/// `EV_SLOTS_REFUSED: a = player, b = reason, c = machine << 8 | mult` and
/// `EV_SLOTS: a = player, b = machine << 8 | mult, c = reels | pay << 12` —
/// a multiplier past the lever's, a spin at ×3, a second pull while the reels
/// turn, then the pay as they stop.
#[test]
fn a_slot_spin_names_the_player_the_machine_and_the_reels() {
    use sim_core::casino::{
        pack_reels, slot_pay, slot_reels, REFUSE_CA_BUSY, REFUSE_CA_KIND, SLOT_COST,
        SLOT_SPIN_TICKS,
    };
    let mut w = casino_world();
    let (x, z) = sim_core::town::slot_world(&w.haven.town, 1).unwrap();
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    let pull = |mult| Command::Slots {
        id: BUILDER,
        machine: 1,
        mult,
    };
    w.tick(&[pull(6)]);
    let ev = only(&w, EV_SLOTS_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_CA_KIND, 1 << 8 | 6));

    let at = w.tick;
    w.tick(&[pull(3)]);
    let reels = slot_reels(SEED, w.arc.salt, at, 1, BUILDER);
    let pay = slot_pay(reels) * 3;
    let ev = only(&w, EV_SLOTS);
    assert_eq!((ev.a, ev.b), (BUILDER, 1 << 8 | 3));
    assert_eq!(
        ev.c,
        pack_reels(reels) | pay << 12,
        "c is the reels and the pay"
    );
    let left = 50 - 3 * SLOT_COST;
    assert_eq!(sim_core::craft::inv_count(&w.players[0].inv, 1), left);

    w.tick(&[pull(1)]);
    let ev = only(&w, EV_SLOTS_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_CA_BUSY, 1 << 8 | 1));
    for _ in 0..SLOT_SPIN_TICKS {
        w.tick(&[]);
    }
    assert_eq!(sim_core::craft::inv_count(&w.players[0].inv, 1), left + pay);
}

/// `EV_ARC_REFUSED: a = player, b = reason, c = op << 8 | target`,
/// `EV_WORK: a = work, b = what, c = who`, and `EV_GAVE: a = player,
/// b = item << 16 | work, c = units` — a deposit while the work is sealed,
/// its opening (nobody did it), a deposit out of reach, one line, then the
/// rest of the quota at the terminal, which lights it in the depositor's
/// name.
#[test]
fn a_work_names_itself_what_happened_and_who() {
    use sim_core::works::{
        WorksContent, ARG_ALL, OP_DEPOSIT, REFUSE_A_REACH, REFUSE_A_SEALED, WORKS_PERIOD_TICKS,
        WORK_EV_LIT, WORK_EV_OPENED, WORK_LIT, WORK_OPEN,
    };
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.works_def = WorksContent::probe_fixture();
    w.tick(&[Command::Join { id: BUILDER }]);
    let spot = w.works_def.defs[0].spot;
    let (x, _, z) = sim_core::spot::world(&w.haven, &spot).expect("the fixture seed has a town");
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.players[0].inv[0] = ItemStack {
        item: 0,
        count: 6,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: 1,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let deposit = Command::Arc {
        id: BUILDER,
        op: OP_DEPOSIT,
        target: 0,
        arg: ARG_ALL,
    };
    if w.works.w[0].state != WORK_OPEN {
        w.tick(&[deposit]);
        let ev = only(&w, EV_ARC_REFUSED);
        assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_A_SEALED, 0));
    }
    let mut opened = false;
    for _ in 0..WORKS_PERIOD_TICKS {
        if w.works.w[0].state == WORK_OPEN {
            break;
        }
        w.tick(&[]);
        if count(&w, EV_WORK) > 0 {
            let ev = only(&w, EV_WORK);
            assert_eq!((ev.a, ev.b, ev.c), (0, WORK_EV_OPENED, 0));
            opened = true;
        }
    }
    assert!(opened, "the work opened within a period");

    w.players[0].body = Body::at(SEED, hv(SEED), x + 40.0, z);
    w.tick(&[deposit]);
    let ev = only(&w, EV_ARC_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_A_REACH, 0));

    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.tick(&[Command::Arc {
        id: BUILDER,
        op: OP_DEPOSIT,
        target: 0,
        arg: 1,
    }]);
    let ev = only(&w, EV_GAVE);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 1 << 16, 2), "two of item 1");
    assert_eq!(count(&w, EV_WORK), 0, "half a quota lights nothing");

    w.tick(&[deposit]);
    let ev = only(&w, EV_GAVE);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 0, 6), "six of item 0");
    let ev = only(&w, EV_WORK);
    assert_eq!((ev.a, ev.b, ev.c), (0, WORK_EV_LIT, BUILDER));
    assert_eq!(w.works.w[0].state, WORK_LIT);
    assert_eq!(w.works.unlocks, 0b11, "floor and ceiling both held");
    assert_eq!(w.works.w[0].points_of(BUILDER), 20_000, "two whole lines");
}

/// A convoy's `EV_WORK`: `c` is what it did, and over the low byte which
/// way out of town its road runs, never a player; and its load's `EV_GAVE`
/// is the one who walked it in, theirs as if they had put it in.
#[test]
fn a_convoy_names_its_road_and_pays_who_walked_it_in() {
    use sim_core::convoy;
    use sim_core::mob::CARRIER_SLOT0;
    use sim_core::works::{WorksContent, CONVOY_IN, CONVOY_OUT, WORK_EV_CONVOY, WORK_OPEN};
    let mut w = World::new(SEED);
    w.mob = sim_core::mob::MobContent::probe_fixture();
    w.works_def = WorksContent::probe_fixture();
    w.works_def.defs[0].inputs[0].need = 900;
    w.works_def.defs[0].inputs[1].need = 900;
    w.works_def.defs[0].fallback_at = 1 << 40;
    (w.works_def.convoy_work, w.works_def.convoy_carriers) = (0, 1);
    w.works_def.convoy_every = 100_000;
    w.works.w[0].state = WORK_OPEN;
    w.tick(&[Command::Join { id: BUILDER }]);
    w.tick = 100_000;
    w.tick(&[]);
    let ev = only(&w, EV_WORK);
    let road = w.haven.roads[convoy::road_of(SEED, &w.haven, 1).expect("a town road")];
    assert_eq!((ev.a, ev.b), (0, WORK_EV_CONVOY));
    assert_eq!(ev.c, CONVOY_OUT | convoy::road_point(&road) << 8);
    while count(&w, EV_WORK) == 0 || only(&w, EV_WORK).c & 0xff == CONVOY_OUT {
        assert!(w.tick < 190_000, "it never came in");
        w.players[0].body = w.mobs.m[CARRIER_SLOT0].body;
        w.tick(&[]);
    }
    let ev = only(&w, EV_WORK);
    assert_eq!((ev.a, ev.b, ev.c), (0, WORK_EV_CONVOY, CONVOY_IN));
    let gave = w.events.entries().iter().filter(|e| e.code == EV_GAVE);
    let gave: Vec<_> = gave.map(|e| (e.a, e.b, e.c)).collect();
    assert_eq!(gave, [(BUILDER, 0, 3), (BUILDER, 1 << 16, 1)]);
}

/// A dry tank relights only on a tenth of a full one: less is refused and
/// stays in the pack, so one unit cannot switch a ceiling on (and earn the
/// rekindle) again and again. A tank still burning takes any amount.
#[test]
fn a_dry_tank_takes_a_real_refill_to_relight() {
    use sim_core::works::{
        rekindle_min, WorksContent, ARG_ALL, OP_DEPOSIT, OP_FUEL, REFUSE_A_NOTHING,
        WORKS_PERIOD_TICKS, WORK_EV_REKINDLED, WORK_LIT, WORK_OPEN,
    };
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    let mut wc = WorksContent::probe_fixture();
    wc.defs[0].fuel_max = 100;
    w.works_def = wc;
    assert_eq!(rekindle_min(&w.works_def.defs[0]), 10);
    w.tick(&[Command::Join { id: BUILDER }]);
    let spot = w.works_def.defs[0].spot;
    let (x, _, z) = sim_core::spot::world(&w.haven, &spot).expect("the fixture seed has a town");
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    let stack = |item, count| ItemStack {
        item,
        count,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[0] = stack(0, 6);
    w.players[0].inv[1] = stack(1, 2);
    for _ in 0..WORKS_PERIOD_TICKS {
        if w.works.w[0].state == WORK_OPEN {
            break;
        }
        w.tick(&[]);
    }
    w.tick(&[Command::Arc {
        id: BUILDER,
        op: OP_DEPOSIT,
        target: 0,
        arg: ARG_ALL,
    }]);
    assert_eq!(w.works.w[0].state, WORK_LIT);
    // Burnt dry (the fixture's ceiling is unlock 2).
    w.works.w[0].fuel = 0;
    w.works.refresh(&w.works_def);
    assert_eq!(w.works.unlocks, 0b01);
    let fuel = Command::Arc {
        id: BUILDER,
        op: OP_FUEL,
        target: 0,
        arg: 0,
    };
    w.players[0].inv[1] = stack(1, 9);
    w.tick(&[fuel]);
    let ev = only(&w, EV_ARC_REFUSED);
    assert_eq!((ev.a, ev.b), (BUILDER, REFUSE_A_NOTHING));
    assert_eq!(count(&w, EV_WORK), 0);
    assert_eq!(sim_core::craft::inv_count(&w.players[0].inv, 1), 9, "kept");
    assert_eq!((w.works.w[0].fuel, w.works.unlocks), (0, 0b01));

    w.players[0].inv[1] = stack(1, 10);
    w.tick(&[fuel]);
    let ev = only(&w, EV_WORK);
    assert_eq!((ev.a, ev.b, ev.c), (0, WORK_EV_REKINDLED, BUILDER));
    assert_eq!((w.works.w[0].fuel, w.works.unlocks), (10, 0b11));

    // Burning: one unit tops it up, and nothing is rekindled.
    w.players[0].inv[1] = stack(1, 1);
    w.tick(&[fuel]);
    assert_eq!(count(&w, EV_WORK), 0);
    assert_eq!(w.works.w[0].fuel, 11);
}

/// `EV_EXTRACTED: a = player, b = the exchange, c = units` — coin through the
/// exchange: refused while it is shut, refused at a zero allowance, then
/// taken up to the allowance the command carries and no further.
#[test]
fn extraction_names_the_player_the_exchange_and_what_left() {
    use sim_core::works::{
        WorksContent, ARG_ALL, OP_DEPOSIT, OP_EXTRACT, REFUSE_A_CAP, REFUSE_A_SHUT,
        WORKS_PERIOD_TICKS, WORK_OPEN,
    };
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    let mut wc = WorksContent::probe_fixture();
    // The fixture work's floor (unlock 1) opens extraction; item 2 is coin.
    wc.extract_unlock = 1;
    wc.coin = 2;
    w.works_def = wc;
    w.tick(&[Command::Join { id: BUILDER }]);
    let spot = w.works_def.defs[0].spot;
    let (x, _, z) = sim_core::spot::world(&w.haven, &spot).expect("the fixture seed has a town");
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    let stack = |item, count| ItemStack {
        item,
        count,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[0] = stack(0, 6);
    w.players[0].inv[1] = stack(1, 2);
    w.players[0].inv[2] = stack(2, 50);
    let extract = |max| Command::Extract {
        id: BUILDER,
        target: 0,
        max,
    };
    w.tick(&[extract(10)]);
    let ev = only(&w, EV_ARC_REFUSED);
    assert_eq!(
        (ev.a, ev.b, ev.c),
        (BUILDER, REFUSE_A_SHUT, (OP_EXTRACT as u32) << 8),
        "nothing leaves before the exchange is lit"
    );
    for _ in 0..WORKS_PERIOD_TICKS {
        if w.works.w[0].state == WORK_OPEN {
            break;
        }
        w.tick(&[]);
    }
    w.tick(&[Command::Arc {
        id: BUILDER,
        op: OP_DEPOSIT,
        target: 0,
        arg: ARG_ALL,
    }]);
    w.tick(&[extract(0)]);
    let ev = only(&w, EV_ARC_REFUSED);
    assert_eq!(ev.b, REFUSE_A_CAP, "a spent allowance takes nothing");
    w.tick(&[extract(30)]);
    let ev = only(&w, EV_EXTRACTED);
    assert_eq!(
        (ev.a, ev.b, ev.c),
        (BUILDER, 0, 30),
        "taken up to the allowance"
    );
    assert_eq!(sim_core::craft::inv_count(&w.players[0].inv, 2), 20);
}

/// `EV_PAID: a = player, b = PAID_*, c = the server's tag`: the price
/// leaves the pack all at once or not at all, and a body that is not there
/// is still answered.
#[test]
fn a_payment_names_the_payer_the_outcome_and_the_tag() {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.tick(&[Command::Join { id: BUILDER }]);
    for s in w.players[0].inv.iter_mut() {
        *s = ItemStack::default();
    }
    w.players[0].inv[0] = ItemStack {
        item: FILLER,
        count: 60,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: FILLER,
        count: 50,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let pay = |id, count| Command::Pay {
        id,
        item: FILLER,
        count,
        tag: 0x0102,
    };
    w.tick(&[pay(BUILDER, 200)]);
    let ev = only(&w, EV_PAID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, PAID_SHORT, 0x0102));
    assert_eq!(
        sim_core::craft::inv_count(&w.players[0].inv, FILLER),
        110,
        "nothing moved"
    );
    w.tick(&[pay(BUILDER, 100)]);
    let ev = only(&w, EV_PAID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, PAID_DONE, 0x0102));
    assert_eq!(
        sim_core::craft::inv_count(&w.players[0].inv, FILLER),
        10,
        "across stacks"
    );
    w.tick(&[pay(VICTIM, 1)]);
    let ev = only(&w, EV_PAID);
    assert_eq!((ev.a, ev.b, ev.c), (VICTIM, PAID_NO_BODY, 0x0102));
}

/// The coffer's two (`beacon::crack`): `EV_ARC_REFUSED` with its own code,
/// then `EV_ARC_DID` naming who forced it.
#[test]
fn the_coffer_names_who_forced_it() {
    use sim_core::beacon::{COFFER_SPOT, OP_CRACK};
    use sim_core::works::{REFUSE_A_COFFER, WORK_OPEN};
    let mut w = World::new(SEED);
    w.works_def.count = 1;
    w.works_def.defs[0].act = 2;
    w.works_def.defs[0].fallback_at = u64::MAX;
    w.beacon_def.coffer.count = 900;
    w.tick(&[Command::Join { id: BUILDER }]);
    let (x, y, z) = sim_core::spot::world(&w.haven, &COFFER_SPOT).expect("a ziggurat");
    let mut up = Body::at(SEED, hv(SEED), x, z);
    up.qy = sim_core::movement::quant_y(y);
    let force = Command::Arc {
        id: BUILDER,
        op: OP_CRACK,
        target: 0,
        arg: 0,
    };
    w.players[0].body = up;
    w.tick(&[force]);
    let ev = only(&w, EV_ARC_REFUSED);
    let c = (OP_CRACK as u32) << 8;
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_A_COFFER, c));
    w.works.w[0].state = WORK_OPEN;
    w.players[0].body = up;
    w.tick(&[force]);
    let ev = only(&w, EV_ARC_DID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, OP_CRACK as u32, 0));
}

/// `EV_ARC_DID: a = player, b = op, c = target << 8 | arg` for a word and a
/// read (which teaches the stone's glyphs), then for each turn of a dial;
/// and `EV_MECH_SOLVED: a = mechanism, b = solver` on the turn that shows
/// this world's answer, which pays the solver and rests the lock.
#[test]
fn lore_and_locks_name_the_player_the_op_and_the_solver() {
    use sim_core::lore::{LoreContent, OP_READ, OP_TALK};
    use sim_core::mech::{answers, dial_spot, MechContent, OP_TURN};
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.lore_def = LoreContent::probe_fixture();
    w.mech_def = MechContent::probe_fixture();
    w.arc.salt = 0xFEED;
    w.tick(&[Command::Join { id: BUILDER }]);
    let (x, _, z) = sim_core::spot::world(&w.haven, &w.lore_def.speakers[0].spot)
        .expect("the fixture seed has a town");
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    let arc = |op, target, arg| Command::Arc {
        id: BUILDER,
        op,
        target,
        arg,
    };
    w.tick(&[arc(OP_TALK, 0, 1)]);
    let ev = only(&w, EV_ARC_DID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, OP_TALK as u32, 1));
    w.tick(&[arc(OP_READ, 0, 0)]);
    let ev = only(&w, EV_ARC_DID);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, OP_READ as u32, 0));
    assert_eq!(w.players[0].glyphs, 0b1_0001, "the stone taught its glyphs");

    let def = w.mech_def.defs[0];
    let want = answers(w.arc.salt, w.seed, 0, &def);
    let mut solved = false;
    for (d, &goal) in want.iter().enumerate().take(def.dials as usize) {
        let (dx, _, dz) = sim_core::spot::world(&w.haven, &dial_spot(&def, d)).unwrap();
        w.players[0].body = Body::at(SEED, hv(SEED), dx, dz);
        while w.arc.mechs[0].dials[d] != goal && !solved {
            w.tick(&[arc(OP_TURN, 0, d as u8)]);
            let ev = only(&w, EV_ARC_DID);
            assert_eq!((ev.a, ev.b, ev.c), (BUILDER, OP_TURN as u32, d as u32));
            if count(&w, EV_MECH_SOLVED) > 0 {
                let ev = only(&w, EV_MECH_SOLVED);
                assert_eq!((ev.a, ev.b), (0, BUILDER));
                solved = true;
            }
        }
    }
    if !solved {
        // Every dial already read its answer before the last turn landed:
        // nudge the last one round once more to land the solve on a turn.
        let d = def.dials as usize - 1;
        for _ in 0..def.values {
            w.tick(&[arc(OP_TURN, 0, d as u8)]);
            if count(&w, EV_MECH_SOLVED) > 0 {
                solved = true;
                break;
            }
        }
    }
    assert!(solved, "the answer opened the lock");
    assert!(w.arc.mechs[0].rest_until > w.tick, "the lock rests");
    // Every client is sent the dials, so the resting lock's scramble must
    // name no dial's answer and must not be a fixed function of it (it was
    // `want + 1 + j`, which read the wipe's answer to the whole shard).
    let n = def.dials as usize;
    let rest = w.arc.mechs[0].dials;
    assert!(
        (0..n).all(|j| rest[j] != want[j]),
        "the lock rests on its answer"
    );
    assert!(
        (0..n).any(|j| rest[j] != (want[j] + 1 + j as u8) % def.values),
        "the resting dials are the answer, shifted"
    );
    assert_eq!(
        sim_core::craft::inv_count(&w.players[0].inv, def.reward),
        def.reward_n as u32,
        "the solver was paid"
    );
}

/// `EV_SWIPE_REFUSED: a = player, b = reason, c = door`, then `EV_SWIPE:
/// a = player, b = door, c = lever` — at the green reader without the card,
/// with it (one swipe's wear off it, the door open), then from inside by
/// the lever with no card at all.
#[test]
fn a_swipe_names_the_player_the_door_and_how() {
    use sim_core::monument::{self, REFUSE_S_CARD, SWIPE_WEAR};
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.cards = [9, 10, 11];
    w.tick(&[Command::Join { id: BUILDER }]);
    let z = w.haven.ziggurat;
    assert!(z.live, "the fixture seed has a ziggurat");
    let (x, _, wz) = monument::reader_world(&z, 0, false).unwrap();
    w.players[0].body = Body::at(SEED, hv(SEED), x, wz);
    w.tick(&[Command::Swipe {
        id: BUILDER,
        door: 0,
    }]);
    let ev = only(&w, EV_SWIPE_REFUSED);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, REFUSE_S_CARD, 0));
    assert_eq!(w.card_door_bits, 0);

    w.players[0].inv[3] = ItemStack {
        item: 9,
        count: 1,
        cond: 400,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Swipe {
        id: BUILDER,
        door: 0,
    }]);
    let ev = only(&w, EV_SWIPE);
    assert_eq!((ev.a, ev.b, ev.c), (BUILDER, 0, 0));
    assert_eq!(w.players[0].inv[3].cond, 400 - SWIPE_WEAR);
    assert_eq!(w.card_door_bits, 1, "the green door stands open");

    let (x, _, wz) = monument::reader_world(&z, 0, true).unwrap();
    w.players[0].body = Body::at(SEED, hv(SEED), x, wz);
    w.players[0].inv[3] = ItemStack::default();
    w.tick(&[Command::Swipe {
        id: BUILDER,
        door: 0,
    }]);
    let ev = only(&w, EV_SWIPE);
    assert_eq!(
        (ev.a, ev.b, ev.c),
        (BUILDER, 0, 1),
        "the lever needs no card"
    );
}

/// `EV_SENTRY_LOCK: a = the gun's roster id, b = the player, c = 0` — a
/// hostile body in the town, in reach of one sentry alone.
#[test]
fn a_sentry_lock_names_the_gun_and_the_target() {
    use sim_core::sentry::{SentryDef, SENTRY_SLOT0};
    let mut w = World::new(SEED);
    w.combat = CombatContent::probe_fixture();
    w.tick(&[Command::Join { id: BUILDER }]);
    let t = w.haven.town;
    assert!(t.live, "the fixture seed has a town");
    // Eleven metres from the north-west tower's gun, sixty and more from
    // the others, and a 40 m reach: one gun can answer.
    let (x, z) = sim_core::kit::to_world(&t.placed(), -25.0, 30.0);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    w.players[0].hostile = sim_core::combat::HOSTILE_TICKS;
    w.sentry_def = SentryDef {
        range_mm: 40_000,
        damage: 10,
        burst: 1,
        rate_ticks: 3,
        gap_ticks: 30,
        lock_ticks: 45,
        lose_ticks: 90,
        spread_pm: 0,
    };
    let mut ticks = 0;
    while count(&w, EV_SENTRY_LOCK) == 0 {
        w.tick(&[]);
        ticks += 1;
        assert!(ticks < 60, "no sentry locked on within two seconds");
    }
    let ev = only(&w, EV_SENTRY_LOCK);
    assert_eq!(
        ev.a,
        sim_core::mob::mob_id(SENTRY_SLOT0 + 2),
        "the north-west gun"
    );
    assert_eq!(ev.b, BUILDER);
    assert_eq!(ev.c, 0, "EV_SENTRY_LOCK.c is reserved and must stay zero");
}

/// `EV_WIRE` (electricity, `power.rs`): a wire run from output 2 of one
/// splitter to input 0 of another is `a` = the part it leaves, `b` = the part
/// it reaches, `c` = `1 << 16 | out << 8 | inp`; taking the first part's
/// wires up is `a` = that part and `b` = `c` = 0.
#[test]
fn wire_names_from_then_to_then_its_ports() {
    use sim_core::deploy::ARCH_SPLITTER;
    let mut w = World::new(SEED);
    let (cx, cz) = builder_world(&mut w);
    w.deploy.defs[DEPLOY_FIRE as usize].arch = ARCH_SPLITTER;
    w.players[0].inv[4] = ItemStack {
        item: w.deploy.defs[DEPLOY_FIRE as usize].item,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    place_deploy(&mut w, DEPLOY_FIRE, cx, cz, GROUND, LOC_PLANE);
    place_deploy(&mut w, DEPLOY_FIRE, cx + 1, cz, GROUND, LOC_PLANE);
    let (from, to) = (box_key(cx, cz, GROUND, 0), box_key(cx + 1, cz, GROUND, 0));
    // The wire tool: item 3, in the selected slot.
    w.power_def.wire_tool = 3;
    w.power_def.wire_max_mm = 30_000;
    w.players[0].inv[6] = ItemStack {
        item: 3,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].frame.sel = 6;
    w.tick(&[Command::Wire {
        id: BUILDER,
        wire: sim_core::power::WireRec {
            from,
            out: 2,
            to,
            inp: 0,
        },
    }]);
    let e = only(&w, EV_WIRE);
    assert_eq!(e.a, from, "EV_WIRE.a is the part the wire LEAVES");
    assert_eq!(e.b, to, "EV_WIRE.b is the part it REACHES");
    assert_eq!(
        e.c,
        1 << 16 | 2 << 8,
        "EV_WIRE.c is set << 16 | out << 8 | inp"
    );
    w.tick(&[Command::Unwire {
        id: BUILDER,
        key: from,
    }]);
    let e = only(&w, EV_WIRE);
    assert_eq!(
        (e.a, e.b, e.c),
        (from, 0, 0),
        "taken up: the part, then zeros"
    );
}
