//! The in-game menus' gate.
//!
//! **Headless, and not behind `--features render`.** Every function under
//! `client::ui` is pure, so this runs in the code tier beside the other
//! walls rather than in the renderer tier where nobody looks at it. That is
//! the whole reason the arithmetic was put outside the Bevy systems: a menu
//! bug is an arithmetic bug, and arithmetic that needs a window to run needs
//! a window to test.
//!
//! What it covers, and why each one is here rather than trusted:
//!
//! - **§A the move verb.** `CLAUDE.md`'s trap list names it as the most
//!   bug-prone thing in the reference, failing as a *disconnect*, and as a
//!   positional payload no byte-golden can see. Every refusal is probed with
//!   a value that would be wrong in a distinguishable way.
//! - **§B the split gestures**, because half-of-one is the rounding a player
//!   notices.
//! - **§C the craft panel's numbers** — affordability, the ingredient table,
//!   time, and the search — because each is a number a player will act on.
//! - **§D the wheel's angles.** Off by half a segment is invisible in code
//!   and obvious in the hand.
//! - **§E the loading screen's two waits**, because the first of them —
//!   "has the server said where?" — has no natural symptom. An unplaced
//!   predictor reports the world origin rather than nothing, so the failure
//!   is a client that builds the wrong neighbourhood confidently and a bar
//!   that fills while it does.
//! - **§F one owner for the face.** The only gate here that is a grep, and
//!   for the reason `tests/sound.rs` states about the feed drain: **the
//!   defect is a call site, not a value.** A `TextFont` literal compiles,
//!   passes clippy, and draws in Bevy's debug mono next to forty words that
//!   are not — which is exactly how all forty of them got there.
//! - **§T the right-click**, because a quick-move is a destination slot
//!   and a count — the panel doing what a player would otherwise drag —
//!   and both are refusable arithmetic the moment a stack is partly full.
//!
//! (§G onward are titled where they start; this list is the reading order
//! for the four that are not obvious from a test name, not an index.)

use client::ui::build::{self, Rings, MATERIALS, SHAPES};
use client::ui::craft::{self, Cat};
use client::ui::load::Progress;
use client::ui::slots::{self, Grab};
use sim_core::build::{
    BuildContent, MAT_METAL, MAT_STONE, MAT_TWIG, MAT_WOOD, SHAPE_FOUNDATION, SHAPE_WALL,
};
use sim_core::combat;
use sim_core::craft::CraftContent;
use sim_core::deploy::{box_slots, DeployContent, ARCH_BOX, ARCH_BOX_LARGE};
use sim_core::gather::ItemStack;
use sim_core::inventory::{CONT_BAG, CONT_BOX, CONT_SELF, CONT_WEAR, CONT_WORLD};
use sim_core::limits::{BOX_SLOTS, INV_SLOTS, WEAR_SLOTS};

fn empty() -> [ItemStack; INV_SLOTS] {
    [ItemStack::default(); INV_SLOTS]
}

fn stocked() -> [ItemStack; INV_SLOTS] {
    let mut inv = empty();
    inv[0] = ItemStack {
        item: 7,
        count: 9,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    inv[1] = ItemStack {
        item: 3,
        count: 100,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    inv[2] = ItemStack {
        item: 7,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    inv
}

/// An empty body — the third view `move_args` reads since the wear
/// container moved off the ground subscription (`NOW.md` §0eq item 4).
/// Two slots wide, which is the width the panel and the wire now agree
/// on; passing `empty()` here would still compile and would hide a
/// source-side read of the wrong container behind a 30-long array.
fn bare() -> [ItemStack; WEAR_SLOTS] {
    [ItemStack::default(); WEAR_SLOTS]
}

/// A real handle: large, distinct, and not confusable with a kind or a slot.
/// The browser client learned this the hard way — while `bag`, `from_kind`
/// and `to_kind` were all 0 on every legal call, transposing two of them was
/// a green mutant.
const HANDLE: u32 = 0x0031_0004;

// ---- §A · the move verb -------------------------------------------------

#[test]
fn move_marshals_every_field_to_its_own_name() {
    let inv = stocked();
    let cont = empty();
    let m = slots::move_args(
        0,
        CONT_SELF,
        0,
        CONT_SELF,
        5,
        Grab::All,
        &inv,
        &cont,
        &bare(),
    )
    .expect("a self move of a real stack");
    assert_eq!(m.from_slot, 0);
    assert_eq!(m.to_slot, 5);
    assert_eq!(m.from_kind, CONT_SELF);
    assert_eq!(m.to_kind, CONT_SELF);
    // The count comes off the INVENTORY's count word, never off the item id
    // in the even neighbour — the fixture's item (7) and count (9) differ so
    // reading the wrong one is visible.
    assert_eq!(m.count, 9);
    // Self→self normalizes the handle away rather than passing one through:
    // `world.rs` never reads the field for such a move and the encoder does
    // not range-check it, so a stray value would enter the WAL unvalidated.
    assert_eq!(m.bag, 0);
}

/// **A wear move carries no handle, and the old rule sent nothing at all.**
///
/// `move_args` required a non-zero handle for every kind that was not
/// `CONT_SELF`, which was right while every other container stood in the
/// world. `CONT_WEAR` is on the body and has none, so under the old rule
/// this returned `None` — and `None` here is not a refusal: it is the
/// drag snapping back with nothing sent, no `EV_MOVE_REFUSED`, no toast
/// and no line in any log. The feature would have read as a dead panel.
///
/// The second half is worse and is why the fixture passes a live handle:
/// with a box open, `bag` is that box's `box_key`, and a rule that only
/// asked "is it non-zero" would have shipped it as a **wear** move's
/// handle. So the assertion is `m.bag == 0` — normalized away, not
/// passed through — for the reason the self-to-self case gives one test
/// up: `world.rs` never reads the field for an own move and the encoder
/// does not range-check it, so a stray value enters the WAL unvalidated.
#[test]
fn a_wear_move_needs_no_handle_and_carries_none() {
    let mut inv = empty();
    inv[3] = ItemStack {
        item: 5,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let cont = empty();

    let m = slots::move_args(
        HANDLE,
        CONT_SELF,
        3,
        CONT_WEAR,
        1,
        Grab::All,
        &inv,
        &cont,
        &bare(),
    )
    .expect("putting armor on is a move the client can address");
    assert_eq!((m.from_kind, m.from_slot), (CONT_SELF, 3));
    assert_eq!((m.to_kind, m.to_slot), (CONT_WEAR, 1));
    assert_eq!(m.count, 1);
    assert_eq!(
        m.bag, 0,
        "a body has no address; an open box's handle must not ride along"
    );

    // And back off again, with the wear container on the source side.
    //
    // The body is its own view now, so this reads it out of `worn` and
    // not out of `cont` — it used to pass `&worn` for *both* the pack and
    // the ground container, which was the only way to make the source
    // read land while the two shared one array. `inv` and `cont` are
    // deliberately empty here: if the source pick regressed to either,
    // the count is 0 and the call refuses.
    let mut worn = bare();
    worn[1] = ItemStack {
        item: 5,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let m = slots::move_args(
        HANDLE,
        CONT_WEAR,
        1,
        CONT_SELF,
        8,
        Grab::All,
        &empty(),
        &empty(),
        &worn,
    )
    .expect("taking it off is the same verb");
    assert_eq!((m.from_kind, m.to_kind), (CONT_WEAR, CONT_SELF));
    assert_eq!(m.bag, 0);
}

/// A wear move and a ground container in one drag is still two handles,
/// and still refused here.
///
/// `is_own` widened what counts as "on the player"; it must not have
/// widened what counts as one handle. Box-to-wear is legal (one ground
/// side) and is gated in `sim-core`; bag-to-box was and stays illegal.
#[test]
fn widening_own_did_not_legalise_two_ground_containers() {
    let inv = empty();
    let mut cont = empty();
    cont[0] = ItemStack {
        item: 5,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    // One ground side plus the body: addressable.
    assert!(
        slots::move_args(
            HANDLE,
            CONT_BOX,
            0,
            CONT_WEAR,
            1,
            Grab::All,
            &inv,
            &cont,
            &bare()
        )
        .is_some(),
        "putting on what you just looted is one handle"
    );
    // Two ground sides: still not.
    assert!(
        slots::move_args(
            HANDLE,
            CONT_BAG,
            0,
            CONT_BOX,
            1,
            Grab::All,
            &inv,
            &cont,
            &bare()
        )
        .is_none(),
        "two ground containers name one handle between them"
    );
}

/// The container grid's width is the sim's width, for every kind.
///
/// `container_cols` used to name `CONT_BOX` and answer `GRID_COLS` for
/// everything else — a hand-kept mirror of `slots_in`, which would have
/// drawn a two-slot wear container as six cells with four of them lies.
/// It is derived now, and this is the gate that says the derivation
/// agrees with the sim on every live kind rather than only on the new one.
#[test]
fn every_container_draws_at_the_sims_own_width() {
    // The property, and it is the bug class rather than the formula: a
    // panel may never draw a cell the sim has no slot for. Asserted
    // against `slots_in` — the sim's own answer — and NOT against
    // `container_cols`' body, which would be the naive rebuild that
    // shares a code path with the thing it checks.
    for kind in [CONT_SELF, CONT_BAG, CONT_BOX, CONT_WORLD, CONT_WEAR] {
        let cols = slots::container_cols(kind);
        assert!(
            cols <= slots::slots_in(kind),
            "kind {kind} draws {cols} cells over {} slots",
            slots::slots_in(kind)
        );
        assert!(cols > 0, "kind {kind} draws nothing");
    }
    // The four kinds that predate the derivation are unchanged — this is
    // the regression half, and without it the property above is satisfied
    // by returning 1 for everything.
    for kind in [CONT_SELF, CONT_BAG, CONT_BOX, CONT_WORLD] {
        assert_eq!(
            slots::container_cols(kind),
            slots::GRID_COLS,
            "kind {kind} changed width when the derivation landed"
        );
    }
    // Seven since clothing v1, past a grid row; the paperdoll draws them in
    // two columns of its own (`inv.rs` `WEAR_LEFT`/`WEAR_RIGHT`).
    assert_eq!(
        slots::container_cols(CONT_WEAR),
        WEAR_SLOTS.min(slots::GRID_COLS)
    );
}

/// Every live kind has a title of its own, and none of them falls through.
///
/// The fallback is `"BAG"`, which was a real answer for one kind and a
/// lie about the next two — the comment in `container_title` was written
/// after `CONT_WORLD` nearly shipped as "BAG". This is that comment as a
/// test, so the next kind fails here instead of being discovered on
/// screen.
#[test]
fn no_live_container_kind_is_titled_bag_by_accident() {
    assert_eq!(slots::container_title(CONT_BAG), "BAG");
    for kind in [CONT_SELF, CONT_BOX, CONT_WORLD, CONT_WEAR] {
        assert_ne!(
            slots::container_title(kind),
            "BAG",
            "kind {kind} fell through to the bag fallback"
        );
    }
}

#[test]
fn a_ground_move_carries_the_handle_and_the_containers_own_count() {
    let inv = empty();
    let mut cont = empty();
    cont[4] = ItemStack {
        item: 2,
        count: 6,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let m = slots::move_args(
        HANDLE,
        CONT_BOX,
        4,
        CONT_SELF,
        0,
        Grab::All,
        &inv,
        &cont,
        &bare(),
    )
    .expect("box to self");
    assert_eq!(m.bag, HANDLE);
    assert_eq!(m.from_kind, CONT_BOX);
    // Read from the CONTAINER's view. Reading `inv` here is the label bug
    // one array over: same shape, different container, and the sim would be
    // handed a count the client never drew.
    assert_eq!(m.count, 6);
}

#[test]
fn refusals_in_order() {
    let inv = stocked();
    let mut cont = empty();
    cont[0] = ItemStack {
        item: 2,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };

    // 1 · a kind past CONT_MAX.
    assert!(
        slots::move_args(HANDLE, 9, 0, CONT_SELF, 1, Grab::All, &inv, &cont, &bare()).is_none()
    );

    // 2 · two DIFFERENT ground containers — the command carries one handle.
    assert!(slots::move_args(
        HANDLE,
        CONT_BAG,
        0,
        CONT_BOX,
        1,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_none());
    // ...but the same kind on both ends is rearranging one open container.
    assert!(slots::move_args(
        HANDLE,
        CONT_BOX,
        0,
        CONT_BOX,
        1,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_some());

    // 3 · a slot past its OWN container's width. The encoder would carry
    //     slot 18 of a small box — `cont` is as long as the box that is open
    //     (`ClientCore::open_slots`), and that is why the panel does not
    //     send it.
    assert_eq!(slots::slots_in(CONT_BOX), BOX_SLOTS);
    let into = |to, width: usize| {
        slots::move_args(
            HANDLE,
            CONT_BOX,
            0,
            CONT_BOX,
            to,
            Grab::All,
            &inv,
            &cont[..width],
            &bare(),
        )
    };
    let small = box_slots(ARCH_BOX);
    assert!(into(small - 1, small).is_some());
    assert!(into(small, small).is_none());
    assert!(into(small, box_slots(ARCH_BOX_LARGE)).is_some());
    assert!(into(BOX_SLOTS, BOX_SLOTS).is_none());
    // The same slot number in your own inventory is fine: the bound is
    // per-kind, not one flat INV_SLOTS for everything.
    assert!(slots::move_args(
        0,
        CONT_SELF,
        0,
        CONT_SELF,
        small,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_some());

    // 4 · the same address twice.
    assert!(slots::move_args(
        0,
        CONT_SELF,
        3,
        CONT_SELF,
        3,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_none());
    // Same slot NUMBER across two kinds is a different address.
    assert!(slots::move_args(
        HANDLE,
        CONT_BOX,
        0,
        CONT_SELF,
        0,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_some());

    // 5 · a ground end with a zero handle. `box_key(0, 0, 0, 0) == 0` addresses a
    //     real box, so sending 0 for "no container known" would move items
    //     in a stranger's box rather than being refused.
    assert!(slots::move_args(
        0,
        CONT_BOX,
        0,
        CONT_SELF,
        5,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_none());

    // 6 · an empty source. The sim does not clamp a count, so neither does
    //     this: a stack of nothing yields nothing to send.
    assert!(slots::move_args(
        0,
        CONT_SELF,
        20,
        CONT_SELF,
        21,
        Grab::All,
        &inv,
        &cont,
        &bare()
    )
    .is_none());
}

#[test]
fn a_validated_move_encodes() {
    let inv = stocked();
    let cont = empty();
    let m = slots::move_args(
        0,
        CONT_SELF,
        0,
        CONT_SELF,
        5,
        Grab::All,
        &inv,
        &cont,
        &bare(),
    )
    .unwrap();
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    let len = m
        .encode(&mut buf)
        .expect("the wire carries a validated move");
    assert!(len > 0 && len <= buf.len());
}

// ---- §B · the split gestures --------------------------------------------

#[test]
fn grabs_round_the_way_a_hand_expects() {
    assert_eq!(Grab::All.units(9), 9);
    // Rounded UP, so a stack of one still moves rather than becoming a drag
    // that silently does nothing.
    assert_eq!(Grab::Half.units(9), 5);
    assert_eq!(Grab::Half.units(1), 1);
    assert_eq!(Grab::One.units(9), 1);
    // Nothing in, nothing out — an empty slot is refused by `move_args`
    // rather than clamped here.
    assert_eq!(Grab::All.units(0), 0);
    assert_eq!(Grab::Half.units(0), 0);
    assert_eq!(Grab::One.units(0), 0);
}

#[test]
fn a_half_drag_sends_half() {
    let inv = stocked();
    let cont = empty();
    let m = slots::move_args(
        0,
        CONT_SELF,
        0,
        CONT_SELF,
        6,
        Grab::Half,
        &inv,
        &cont,
        &bare(),
    )
    .unwrap();
    assert_eq!(m.count, 5);
    let m = slots::move_args(
        0,
        CONT_SELF,
        0,
        CONT_SELF,
        6,
        Grab::One,
        &inv,
        &cont,
        &bare(),
    )
    .unwrap();
    assert_eq!(m.count, 1);
}

/// A right-click into a box aims at its own free slots and stops when they
/// are gone: the twelve cells a small box does not have are not free slots.
#[test]
fn a_quick_move_fills_a_box_to_its_own_width() {
    for arch in [ARCH_BOX, ARCH_BOX_LARGE] {
        let width = box_slots(arch);
        let (mut inv, mut cont, mut worn) = (
            [ItemStack::default(); INV_SLOTS],
            [ItemStack::default(); INV_SLOTS],
            bare(),
        );
        cont[..width - 1].fill(ItemStack {
            item: 9,
            count: 1,
            ..ItemStack::EMPTY
        });
        let mut aim = |cont: &mut [ItemStack]| {
            inv[8] = ItemStack {
                item: 4,
                count: 1,
                ..ItemStack::EMPTY
            };
            let mut out = Vec::new();
            slots::quick_move_stack(
                CONT_BOX,
                HANDLE,
                CONT_SELF,
                8,
                &protocol::event::ItemCatalog::EMPTY,
                &mut inv,
                &mut cont[..width],
                &mut worn,
                &mut out,
            );
            out.iter().map(|m| m.to_slot as usize).collect::<Vec<_>>()
        };
        assert_eq!(aim(&mut cont), [width - 1], "arch {arch}: the last slot");
        assert!(
            aim(&mut cont).is_empty(),
            "arch {arch}: and then it is full"
        );
    }
}

#[test]
fn the_grid_geometry_covers_every_slot_once() {
    let mut seen = std::collections::BTreeSet::new();
    for slot in 0..INV_SLOTS {
        let c = slots::cell_of(CONT_SELF, slot).expect("inside the inventory");
        assert!(seen.insert((c.col, c.row)), "slot {slot} shares a cell");
        assert!(c.col < slots::GRID_COLS);
    }
    assert_eq!(seen.len(), INV_SLOTS);
    assert!(slots::cell_of(CONT_BOX, BOX_SLOTS).is_none());
}

// ---- §C · the craft panel -----------------------------------------------

fn craft_fixture() -> CraftContent {
    // Row 0: 3 of item 0 → 2 of item 2, no station.
    // Row 1: 2 of item 1 + 1 of item 2 → 1 of item 3.
    // Row 2: 1 of item 0 → 1 of item 4, workbench.
    CraftContent::probe_fixture()
}

#[test]
fn affordability_is_the_tightest_input() {
    let recipes = craft_fixture();
    let mut inv = empty();
    inv[0] = ItemStack {
        item: 0,
        count: 7,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    // Row 0 costs 3 of item 0, so seven pays for two and leaves one over.
    assert_eq!(
        craft::affordable(
            &recipes.recipes[0],
            &inv,
            &protocol::event::ItemCatalog::EMPTY
        ),
        2
    );

    // Row 1 needs two items and the SCARCER one is the ceiling.
    inv[1] = ItemStack {
        item: 1,
        count: 10,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    inv[2] = ItemStack {
        item: 2,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    assert_eq!(
        craft::affordable(
            &recipes.recipes[1],
            &inv,
            &protocol::event::ItemCatalog::EMPTY
        ),
        1
    );

    // Nothing in the bag pays for nothing.
    assert_eq!(
        craft::affordable(
            &recipes.recipes[0],
            &empty(),
            &protocol::event::ItemCatalog::EMPTY
        ),
        0
    );
}

#[test]
fn the_ingredient_table_scales_with_the_stepper() {
    let recipes = craft_fixture();
    let mut inv = empty();
    inv[0] = ItemStack {
        item: 0,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let (lines, n) = craft::ingredients(
        &recipes.recipes[0],
        3,
        &inv,
        &protocol::event::ItemCatalog::EMPTY,
    );
    assert_eq!(n, 1);
    // AMOUNT is per craft and does NOT scale; TOTAL is what three cost.
    assert_eq!(lines[0].amount, 3);
    assert_eq!(lines[0].total, 9);
    assert_eq!(lines[0].have, 5);
    // Five of nine is short, which is what the reference paints red.
    assert!(lines[0].short());

    let (lines, _) = craft::ingredients(
        &recipes.recipes[0],
        1,
        &inv,
        &protocol::event::ItemCatalog::EMPTY,
    );
    assert_eq!(lines[0].total, 3);
    assert!(!lines[0].short());
}

#[test]
fn craft_time_counts_the_sims_own_ticks() {
    let recipes = craft_fixture();
    // Row 0 is 2 ticks at 30 Hz.
    let one = craft::seconds(&recipes.recipes[0], 1);
    assert!((one - 2.0 / 30.0).abs() < 1e-6, "one craft: {one}");
    let four = craft::seconds(&recipes.recipes[0], 4);
    assert!((four - one * 4.0).abs() < 1e-6);
}

#[test]
fn the_station_badge_is_absent_rather_than_empty() {
    let recipes = craft_fixture();
    assert!(craft::station_label(recipes.recipes[0].station).is_none());
    assert!(craft::station_label(recipes.recipes[2].station).is_some());
}

#[test]
fn search_is_case_insensitive_and_an_empty_query_matches() {
    assert!(craft::name_matches(b"Metal Fragments", ""));
    assert!(craft::name_matches(b"Metal Fragments", "metal"));
    assert!(craft::name_matches(b"Metal Fragments", "FRAG"));
    assert!(craft::name_matches(b"Metal Fragments", " frag "));
    assert!(!craft::name_matches(b"Wood", "stone"));
    // A query longer than the name cannot be inside it.
    assert!(!craft::name_matches(b"Wood", "woodwork"));
}

/// The fixture's three outputs, classed: row 0 makes a resource (item 2),
/// row 1 a tool (item 3), row 2 a weapon (item 4).
fn classed_catalog() -> protocol::event::ItemCatalog {
    use sim_core::craft::{CLASS_RESOURCES, CLASS_TOOLS, CLASS_WEAPONS};
    let mut catalog = protocol::event::ItemCatalog::EMPTY;
    catalog.count = 5;
    for (item, name, class) in [
        (2, &b"Rope"[..], CLASS_RESOURCES),
        (3, b"Hatchet", CLASS_TOOLS),
        (4, b"Spear", CLASS_WEAPONS),
    ] {
        let row = protocol::ItemRow {
            class,
            ..protocol::ItemRow::EMPTY
        };
        catalog.set(item, name, row).unwrap();
    }
    catalog
}

#[test]
fn the_rail_is_the_wires_classes_and_not_a_guess() {
    use sim_core::craft::{CLASS_CONSTRUCTION, CLASS_MAX, CLASS_OTHER, CLASS_TOOLS, CLASS_WEAPONS};
    let recipes = craft_fixture();
    let catalog = classed_catalog();
    let r = &recipes.recipes;

    // A class bucket is the output's class off the catalog, nothing else:
    // the hatchet is a tool and not a weapon, the spear the other way round.
    let tools = Cat::Class(CLASS_TOOLS);
    let weapons = Cat::Class(CLASS_WEAPONS);
    assert!(craft::in_category(tools, 1, &r[1], &catalog, &[]));
    assert!(!craft::in_category(weapons, 1, &r[1], &catalog, &[]));
    assert!(craft::in_category(weapons, 2, &r[2], &catalog, &[]));
    assert!(!craft::in_category(tools, 2, &r[2], &catalog, &[]));
    // A row that has not dripped in yet reads OTHER, so its recipe is
    // somewhere on the rail rather than nowhere.
    let bare = protocol::event::ItemCatalog::EMPTY;
    assert!(craft::in_category(
        Cat::Class(CLASS_OTHER),
        1,
        &r[1],
        &bare,
        &[]
    ));

    // FAVOURITE is the local latch and nothing else.
    assert!(!craft::in_category(Cat::Favourite, 0, &r[0], &catalog, &[]));
    assert!(craft::in_category(Cat::Favourite, 0, &r[0], &catalog, &[0]));
    // ALL takes everything, which is what makes it the safe default.
    assert!(craft::in_category(Cat::All, 2, &r[2], &catalog, &[]));

    // The rail: FAVOURITE, ALL, then every class exactly once, each with
    // its own word.
    assert_eq!(&craft::RAIL[..2], &[Cat::Favourite, Cat::All]);
    for class in 0..=CLASS_MAX {
        let n = craft::RAIL
            .iter()
            .filter(|c| **c == Cat::Class(class))
            .count();
        assert_eq!(n, 1, "class {class} is on the rail {n} times");
    }
    assert_eq!(craft::RAIL.len(), 2 + CLASS_MAX as usize + 1);
    let mut labels: Vec<_> = craft::RAIL.iter().map(|c| c.label()).collect();
    labels.sort_unstable();
    labels.dedup();
    assert_eq!(labels.len(), craft::RAIL.len(), "two buckets share a word");
    assert_eq!(Cat::Class(CLASS_CONSTRUCTION).label(), "CONSTRUCTION");
}

/// The rail's counts are the reference's: a class's size, which the search
/// box narrows the grid under and leaves alone, and none on FAVOURITE or
/// ALL (`reference/CRAFTING.md` §3).
#[test]
fn a_class_count_is_its_size_and_the_search_does_not_move_it() {
    use sim_core::craft::{CLASS_CONSTRUCTION, CLASS_TOOLS};
    let recipes = craft_fixture();
    let catalog = classed_catalog();
    let tools = Cat::Class(CLASS_TOOLS);
    assert_eq!(craft::class_count(tools, &recipes, &catalog), Some(1));
    assert_eq!(
        craft::class_count(Cat::Class(CLASS_CONSTRUCTION), &recipes, &catalog),
        Some(0)
    );
    assert_eq!(craft::class_count(Cat::All, &recipes, &catalog), None);
    assert_eq!(craft::class_count(Cat::Favourite, &recipes, &catalog), None);

    let mut out = Vec::new();
    craft::rows(&recipes, &empty(), &catalog, &[], 0, tools, "", &mut out);
    assert_eq!(out.iter().map(|r| r.recipe).collect::<Vec<_>>(), [1]);
    craft::rows(
        &recipes,
        &empty(),
        &catalog,
        &[],
        0,
        tools,
        "spear",
        &mut out,
    );
    assert!(out.is_empty(), "the search narrows the grid");
    assert_eq!(
        craft::class_count(tools, &recipes, &catalog),
        Some(1),
        "and leaves the rail alone"
    );
    // Every live recipe is in exactly one class.
    let classes: usize = craft::RAIL
        .iter()
        .filter_map(|c| craft::class_count(*c, &recipes, &catalog))
        .sum();
    assert_eq!(classes, 3);
}

#[test]
fn the_browser_skips_inert_rows() {
    let recipes = craft_fixture();
    let catalog = protocol::event::ItemCatalog::EMPTY;
    let mut out = Vec::new();
    craft::rows(&recipes, &empty(), &catalog, &[], 0, Cat::All, "", &mut out);
    // The fixture declares three; the rest of the table is `INERT`
    // (`out_count == 0`) and an inert row is not a recipe.
    assert_eq!(out.len(), 3);
    assert!(out.iter().all(|r| r.out_count > 0));

    // An empty table is empty rather than full of blanks.
    let mut out2 = Vec::new();
    craft::rows(
        &CraftContent::EMPTY,
        &empty(),
        &catalog,
        &[],
        0,
        Cat::All,
        "",
        &mut out2,
    );
    assert!(out2.is_empty());
}

#[test]
fn an_unnamed_item_prints_its_index_rather_than_nothing() {
    let mut catalog = protocol::event::ItemCatalog::EMPTY;
    catalog.set(4, b"Wood", protocol::ItemRow::EMPTY).unwrap();
    assert_eq!(craft::item_name(&catalog, 4), Some("Wood"));
    assert_eq!(craft::item_name(&catalog, 9), None);
    assert_eq!(craft::item_label(&catalog, 4), "Wood");
    assert_eq!(craft::item_label(&catalog, 9), "#9");
}

// ---- §D · the build wheel -----------------------------------------------

#[test]
fn segment_zero_is_centred_on_up() {
    let n = SHAPES.len();
    // Straight up is segment 0, and so is a nudge to either side of it —
    // "centred" is the claim, and a ring whose first segment STARTS at up
    // would fail the second of these.
    assert_eq!(build::segment(0.0, 1.0, n), 0);
    assert_eq!(build::segment(0.10, 1.0, n), 0);
    assert_eq!(build::segment(-0.10, 1.0, n), 0);
}

#[test]
fn segments_increase_clockwise() {
    let n = SHAPES.len();
    // The nearest centre to a quarter turn is round(n/4), including
    // catalogues with 4k+1 wedges. Ceil incorrectly selects the next wedge
    // for the 21-shape catalogue; clockwise order is still the contract.
    let right = build::segment(1.0, 0.0, n);
    assert_eq!(right, (n + 2) / 4, "90 deg right: {right}");
    let left = build::segment(-1.0, 0.0, n);
    assert!(
        left > n / 2,
        "90 deg left should be late in the ring: {left}"
    );
    // Straight down is opposite 0. An even ring has one opposite segment;
    // an odd ring (11 since triangles v0) has two straddling it, and
    // either is the correct answer — what would be wrong is anything else.
    let down = build::segment(0.0, -1.0, n);
    assert!(
        down == n / 2 || down == n.div_ceil(2),
        "straight down gave {down} in a ring of {n}"
    );
}

#[test]
fn every_direction_lands_in_exactly_one_segment() {
    // 4 is the hammer wheel's count (§K rides this arithmetic).
    for n in [3usize, 4, 6] {
        let mut hits = vec![0u32; n];
        // A full sweep at a degree a step: no direction may fall outside the
        // ring, and every segment must be reachable.
        for deg in 0..360 {
            let t = (deg as f32).to_radians();
            let seg = build::segment(t.sin(), t.cos(), n);
            assert!(seg < n, "{deg} deg fell outside a ring of {n}");
            hits[seg] += 1;
        }
        assert!(
            hits.iter().all(|h| *h > 0),
            "a segment of {n} was unreachable"
        );
    }
}

#[test]
fn the_labels_sit_in_the_segments_they_name() {
    // The drawing code places a chip at `segment_angle` and the pointer is
    // resolved by `segment`. If those two ever disagree the wheel highlights
    // one thing and selects another, so they are checked against each other
    // rather than each against a constant.
    for n in [3usize, 4, 6] {
        for i in 0..n {
            let a = build::segment_angle(i, n);
            assert_eq!(build::segment(a.sin(), a.cos(), n), i);
        }
    }
}

#[test]
fn the_ring_and_the_dead_centre() {
    let r = Rings::default();
    assert!(r.dead < r.rim);
    // Dead centre: a release here keeps what was chosen and picks nothing.
    assert_eq!(build::pick(0.0, 0.0, r), None);
    assert_eq!(build::pick(0.0, r.dead - 1.0, r), None);
    // Past the rim the pointer has left the wheel.
    assert_eq!(build::pick(0.0, r.rim + 1.0, r), None);
    // **One ring, and it is the shapes.** The material ring was cut on
    // 2026-08-07: the reference's blueprint places one rung and its hammer
    // climbs the ladder, so picking a material at placement time was a verb
    // the reference does not have. Anywhere in the band is a shape.
    let mid = (r.dead + r.rim) * 0.5;
    assert_eq!(build::pick(0.0, mid, r), Some(0));
    assert_eq!(build::pick(0.0, r.dead + 1.0, r), Some(0));
    assert_eq!(build::pick(0.0, r.rim - 1.0, r), Some(0));
}

/// The band matches the reference's proportion.
///
/// Not decoration: the ring texture is baked from these same radii
/// (`render/panels/ring.rs`), so a change here silently moves what is drawn
/// as well as what is picked, and the two staying equal is the wheel's
/// oldest rule.
#[test]
fn the_band_is_the_references_proportion() {
    let r = Rings::default();
    let ratio = r.dead / r.rim;
    assert!(
        (ratio - 0.66).abs() < 0.02,
        "inner/outer is {ratio:.3}, measured off building.jpeg as 0.66"
    );
}

/// A blueprint places one material and it is the bottom rung — and since
/// twig v0 the sim agrees, which is the half that used to be missing.
#[test]
fn the_blueprint_places_the_first_rung() {
    assert_eq!(build::PLACE_MATERIAL, MATERIALS[0]);
    assert_eq!(build::PLACE_MATERIAL, MAT_TWIG);
    // The ladder above it is reachable, or pinning the placement would have
    // made every grade unbuildable rather than upgrade-only.
    assert!(MATERIALS.len() > 1, "there is a ladder to climb");
    // The pin is no longer the client being polite. Offering any other rung
    // would draw a wheel segment the server refuses with REFUSE_B_TIER, so
    // this is the client and the sim saying one thing.
    assert!(
        MATERIALS[1..].iter().all(|&m| m != build::PLACE_MATERIAL),
        "the placed rung appears once and is the bottom of the ladder"
    );
}

#[test]
fn a_piece_row_is_searched_for_and_never_computed() {
    let content = BuildContent::probe_fixture();
    // The fixture is deliberately NOT a full shape × material grid, which is
    // the case `shape * 3 + material` would get wrong — and getting it wrong
    // means placing a different piece than the wheel drew.
    let twig_foundation = build::row_for(&content, SHAPE_FOUNDATION, MAT_TWIG);
    assert_eq!(twig_foundation, Some(0));
    let twig_wall = build::row_for(&content, SHAPE_WALL, MAT_TWIG);
    assert_eq!(twig_wall, Some(1));
    let _ = MAT_WOOD;
    // A pair the content has no piece for is `None`, which the wheel draws
    // as a dead segment rather than a live one over the wrong row.
    assert_eq!(build::row_for(&content, SHAPE_FOUNDATION, MAT_METAL), None);
    // And an empty table has nothing at all.
    assert_eq!(
        build::row_for(&BuildContent::EMPTY, SHAPE_FOUNDATION, MAT_TWIG),
        None
    );
    let _ = MAT_STONE;
}

#[test]
fn the_wheel_prices_a_piece_against_the_bag() {
    let content = BuildContent::probe_fixture();
    let row = build::row_for(&content, SHAPE_FOUNDATION, MAT_TWIG).unwrap();
    let mut inv = empty();
    inv[0] = ItemStack {
        item: 0,
        count: 4,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let (lines, n) = build::costs(&content, row, &inv);
    assert_eq!(n, 1);
    // The fixture's foundation costs 5 of item 0; four is short by one.
    assert_eq!(lines[0].units, 5);
    assert_eq!(lines[0].have, 4);
    assert!(lines[0].short());
    assert!(!build::affordable(&content, row, &inv));

    inv[0] = ItemStack {
        item: 0,
        count: 5,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    assert!(build::affordable(&content, row, &inv));
}

#[test]
fn every_ring_entry_has_a_label() {
    // A blank chip is the dark-panel defect at wheel scale.
    for s in SHAPES {
        assert!(!build::shape_label(s).is_empty());
        assert!(!build::shape_blurb(s).is_empty());
    }
    for m in MATERIALS {
        assert!(!build::material_label(m).is_empty());
    }
}

// ===========================================================================
// §E · The loading screen: nothing is loaded until the server says what
// ===========================================================================
//
// The welcome carries `player_id`, `seed` and `tick` — and no position. Where
// the player stands arrives one snapshot later, when the first packet
// carrying our own entity lets `Predictor::adopt` take the authoritative
// spawn. The bug this section pins is that the interval between those two is
// not visibly a wait: `Predictor::body` before its first snapshot is
// `Body::default()`, whose position is the **world origin**, and the world
// origin is a real place on this island. Every ring builder reads that
// position; handed it, none of them faults. They build a good neighbourhood
// of the wrong place, report themselves full, and the bar reaches 100%.
//
// So the assertions below are all about the same thing from different sides:
// an unplaced `Progress` is not progress, whatever its counters say.

/// A ring set that is entirely, unambiguously finished. The only thing left
/// to vary is whether the server ever said where to build it.
fn built(placed: bool) -> Progress {
    Progress {
        placed,
        ground: (25, 25),
        scatter: (25, 25),
        clutter: (81, 81),
        far: true,
        town: true,
        pipelines: 0,
    }
}

#[test]
fn a_world_built_around_an_unplaced_eye_is_not_a_loaded_world() {
    // The exact shape of the bug: every counter full, the far mesh up, and
    // the client still has no idea whether any of it is where the player is.
    // `done()` is what puts a player into `Screen::InWorld`, so this single
    // assertion is the difference between a loading screen and a spawn at
    // the wrong end of the island.
    assert!(!built(false).done());
    assert!(built(true).done());
}

#[test]
fn the_bar_does_not_move_before_the_server_places_you() {
    // Not cosmetic. A bar that climbs while the rings fill around the origin
    // is a bar reporting real work toward the wrong answer, and it would
    // reach full — the player would watch it finish and then wait again.
    assert_eq!(built(false).fraction(), 0.0);
    assert_eq!(built(true).fraction(), 1.0);

    // Partial fills too: the gate is in front of the mean, not one term of it.
    let half = Progress {
        placed: false,
        ground: (25, 25),
        scatter: (0, 25),
        clutter: (0, 81),
        far: false,
        town: false,
        pipelines: 0,
    };
    assert_eq!(half.fraction(), 0.0);

    // The same counters, placed: now the mean is the mean.
    let mut placed = half;
    placed.placed = true;
    assert_eq!(placed.fraction(), 0.25);
}

#[test]
fn the_counts_line_names_which_wait_it_is_in() {
    // Three honest zeroes would be a lie of framing: no ring has been ASKED
    // for anything yet, so "GROUND 0/25" describes work that is not late,
    // it describes work that has not been ordered.
    let waiting = Progress::waiting();
    assert!(!waiting.placed);
    assert_eq!(waiting.fraction(), 0.0);
    assert!(!waiting.done());
    assert!(waiting.line().contains("WAITING FOR THE SERVER"));
    assert!(!waiting.line().contains("GROUND"));

    assert!(built(true).line().contains("GROUND 25/25"));
}

#[test]
fn a_built_world_waits_for_its_pipelines() {
    // The rings are full but the sky's pipeline is still compiling: entering
    // now draws the clear colour where the sky should be.
    let mut p = built(true);
    p.pipelines = 3;
    assert!(p.built());
    assert!(!p.done());
    assert_eq!(p.fraction(), 1.0);
    assert!(p.line().contains("SHADERS 3"));
    assert_eq!(p.stage(), "Preparing shaders");
    p.pipelines = 0;
    assert!(p.done());
}

#[test]
fn a_built_island_still_waits_for_the_gate_and_says_so() {
    // The town is one 9 MB download, and the last to land on an ordinary
    // line: the bar used to stand at 100% over "Entering" for all of it.
    let mut p = built(true);
    p.town = false;
    p.pipelines = 3;
    assert!(
        !p.built(),
        "a stalled pipeline count must not skip the town"
    );
    assert!(!p.done());
    assert_eq!(p.fraction(), 0.75);
    assert_eq!(p.stage(), "Fetching THE GATE");
    // While there is island left to build, that is what it says.
    p.clutter.0 = 0;
    assert_eq!(p.stage(), "Building the island");
}

#[test]
fn a_loading_tip_turns_over_and_the_first_hour_leads() {
    use client::ui::load::{tip, FIRST_HOUR, TIPS, TIP_S};

    for visit in [0, 3, 7, 1_798_163_201] {
        let seen: Vec<_> = (0..TIPS.len())
            .map(|n| tip(visit, n as f32 * TIP_S + 0.1))
            .collect();
        for (n, line) in seen.iter().enumerate() {
            let first = TIPS[..FIRST_HOUR].contains(line);
            assert_eq!(first, n < FIRST_HOUR, "visit {visit}, tip {n}: {line}");
        }
        let mut all = seen.clone();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), TIPS.len(), "visit {visit} repeats a tip");
        assert_eq!(tip(visit, TIP_S * TIPS.len() as f32 + 0.1), seen[0]);
    }
    // A short wait still shows the next visit something else.
    assert_ne!(tip(7, 0.0), tip(8, 0.0));
}

// ---------------------------------------------------------------------------
// The swing resolver. These assertions are the ones `ci/ui_smoke.mjs` used to
// make about `resolveSwing` before the browser client was deleted; they were
// re-earned in Rust against a 3×3 planar walk (`NOW.md` §0y), and since melee
// aim v1 (2026-09-05) they hold against the sim's own cast: `resolve_swing`
// IS `sim_core::melee::node_cast` over the client's memo, so what is gated
// here is that the prompt is handed the right eye and the right look — and,
// in `the_prompt_and_the_swing_agree`, that a real `World` fed the same look
// reaches the node exactly when the prompt names one.

use client::look::{pitch_u8, yaw_u16};
use client::ui::interact::{resolve_swing, swing_label, Island, SwingAim, SwingPick};
use sim_core::gather::REACH_M as SWING_REACH_M;
use sim_core::melee::swing_volume;
use sim_core::occupy::{Harvested, Pristine, SlotCache};
use sim_core::terrain::{scatter, Occupant, ScatterTable, CELL_SIZE};

/// The eye over the feet, metres — the sim's own (`ranged::ARROW_EYE_MM`),
/// which is where `melee::ray` starts every swing.
const EYE_M: f32 = sim_core::ranged::ARROW_EYE_MM as f32 / 1000.0;
/// Wire pitch for a level look (`InputFrame::pitch`: 0 straight down, 255
/// straight up).
const LEVEL: u8 = 128;
/// Wire yaw due +x, and its opposite (`yaw_dir`: index 0 is +z, 64 << 8 +x).
const YAW_PLUS_X: u16 = 64 << 8;
const YAW_MINUS_X: u16 = 192 << 8;
/// How far short of a node's SKIN the tests stand. Skin rather than axis,
/// because that is what the ray measures reach to: an ore node is 0.91 m
/// across and a trunk 0.24, and "a metre from the centre" is inside the one
/// and a stride from the other.
const SHORT_M: f32 = 0.6;

/// A harvested set naming exactly one cell, so "the sim already took it" is
/// testable without standing a server up.
struct OneHarvested(u16, u16);
impl Harvested for OneHarvested {
    fn is_harvested(&self, cx: u16, cz: u16) -> bool {
        cx == self.0 && cz == self.1
    }
}

/// Walk the island for a seed/cell that actually holds each swingable kind,
/// so the test aims at real worldgen instead of a fixture that agrees with it.
fn find_slot(seed: u64, want: Occupant) -> Option<(i32, i32, f32, f32, f32)> {
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    for cz in -160..160 {
        for cx in -160..160 {
            let s = scatter(seed, &table, &haven, cx, cz);
            if s.occupant == want {
                return Some((cx, cz, s.x, s.y, s.z));
            }
        }
    }
    None
}

/// The first ore node the island offers — the three kinds share one volume
/// (`terrain::occupant_volume`), and the pitch tests below only need a node
/// shorter than the eye.
fn find_short_node(seed: u64) -> (Occupant, f32, f32, f32) {
    for want in [
        Occupant::StoneNode,
        Occupant::MetalNode,
        Occupant::SulfurNode,
    ] {
        if let Some((_, _, x, y, z)) = find_slot(seed, want) {
            return (want, x, y, z);
        }
    }
    panic!(
        "seed {seed} has no ore node inside the scan — the scatter table changed under this gate"
    );
}

/// An aim from feet `(px, py, pz)` at the point `(tx, ty, tz)`, through the
/// same two conversions the input frame uses (`look::{yaw_u16, pitch_u8}`) —
/// so a test aims the way a player does, by looking at the thing.
fn aim_at(px: f32, py: f32, pz: f32, tx: f32, ty: f32, tz: f32) -> SwingAim {
    let (dx, dy, dz) = (tx - px, ty - (py + EYE_M), tz - pz);
    SwingAim {
        x: px,
        y: py,
        z: pz,
        yaw: yaw_u16(dx.atan2(dz)),
        pitch: pitch_u8(dy.atan2((dx * dx + dz * dz).sqrt())),
        crouched: false,
    }
}

/// A level look along the wire yaw from feet `(px, py, pz)`.
fn level(px: f32, py: f32, pz: f32, yaw: u16) -> SwingAim {
    SwingAim {
        x: px,
        y: py,
        z: pz,
        yaw,
        pitch: LEVEL,
        crouched: false,
    }
}

/// Where a test stands to swing at a node whose axis is at `sx` and whose
/// radius is `r`: `SHORT_M` west of the skin, on the node's own z.
fn stance(sx: f32, r: f32) -> f32 {
    sx - (r + SHORT_M)
}

/// Standing short of a node and looking at it names it; the label is the
/// kind. The look is aimed at each kind's own middle — level at a trunk
/// taller than you, down at the belly of a knee-high node — because that is
/// what a swing is: a ray, not a radius.
#[test]
fn a_swing_names_what_it_would_hit() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let mut named = 0;
    let mut kinds = Vec::new();
    for want in [
        Occupant::Tree,
        Occupant::StoneNode,
        Occupant::MetalNode,
        Occupant::SulfurNode,
    ] {
        let Some((cx, cz, sx, sy, sz)) = find_slot(seed, want) else {
            continue;
        };
        let (r, top) = swing_volume(want);
        let aim_y = sy + (top * 0.5).min(EYE_M);
        let pick = resolve_swing(
            aim_at(stance(sx, r), sy, sz, sx, aim_y, sz),
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
        );
        assert_eq!(
            pick.occupant, want as u8,
            "{want:?} at cell ({cx},{cz}) was not picked from {SHORT_M} m in front of its skin"
        );
        assert_eq!((pick.cx, pick.cz), (cx as u16, cz as u16));
        assert!(
            !swing_label(pick.occupant).is_empty(),
            "{want:?} has no label"
        );
        named += 1;
        kinds.push(want);
    }
    // A test that silently found nothing to aim at would pass every
    // assertion above it. Name what was covered so a shrinking scatter
    // table shows up as a smaller list rather than as continued green.
    assert!(
        named >= 3,
        "worldgen offered only {named} swingable kinds to aim at: {kinds:?}"
    );
    println!("swing prompt covered {named} kinds: {kinds:?}");
}

/// A rock is scenery. The sim never harvests one, so the crosshair must not
/// offer a swing at it — `gather::target_index` makes the same split.
#[test]
fn a_rock_is_not_a_target() {
    assert_eq!(swing_label(Occupant::Rock as u8), "");
    assert_eq!(swing_label(Occupant::None as u8), "");
    // 8 is the stump — a consequence of a harvest, never a target.
    assert_eq!(swing_label(8), "");
    // A berry bush and hemp are picked with `E`, never swung at, and a
    // shrub is scenery.
    for o in [
        Occupant::BerryBush,
        Occupant::Hemp,
        Occupant::Shrub,
        Occupant::WildCorn,
        Occupant::WildPumpkin,
    ] {
        assert_eq!(swing_label(o as u8), "", "{o:?}");
    }
}

/// The pick prompt says what the plant pays: a berry bush's berries, or
/// hemp. It said BUSH while every bush paid cloth and berries both.
#[test]
fn the_pick_prompt_names_the_plant() {
    let prompt = |o: Occupant| {
        pick_mod::Pick {
            verb: pick_mod::Verb::Pick,
            occupant: o as u8,
            ..Default::default()
        }
        .prompt(&protocol::ItemCatalog::EMPTY)
    };
    assert_eq!(prompt(Occupant::BerryBush), "[E] PICK BERRIES");
    assert_eq!(prompt(Occupant::Hemp), "[E] PICK HEMP");
    assert_eq!(prompt(Occupant::WildCorn), "[E] PICK WILD CORN");
    assert_eq!(prompt(Occupant::WildPumpkin), "[E] PICK PUMPKIN");
}

/// **A bush is `E`, not the left button** (operator, 2026-10-02). Looking at
/// one in reach, the swing resolver passes through it and the pick resolver
/// names it — and the sim, handed the pick's own cell key from where the
/// prompt stands, takes it.
#[test]
fn a_bush_is_picked_with_e_and_never_swung() {
    use client::ui::interact::resolve_pick;
    use sim_core::gather::{cell_key, GatherContent};
    use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
    use sim_core::world::{Command, World, EV_SLOT_HARVESTED};

    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (cx, cz, sx, sy, sz) = find_slot(seed, Occupant::BerryBush).expect("seed 7 has a bush");
    let (r, top) = swing_volume(Occupant::BerryBush);

    let mut w = Box::new(World::new(seed));
    w.gather = GatherContent::probe_fixture();
    w.dev_spawn = Some((stance(sx, r), sz));
    w.tick(&[Command::Join { id: 1 }]);
    for _ in 0..8 {
        w.tick(&[]);
    }
    let b = w.players[0].body;
    let (x, y, z) = (
        b.qx as f32 * POS_XZ_Q,
        b.qy as f32 * POS_Y_Q,
        b.qz as f32 * POS_XZ_Q,
    );
    let aim = aim_at(x, y, z, sx, sy + top * 0.5, sz);
    let mut cache = SlotCache::new();
    let mut island = Island {
        doors: 0,
        seed,
        table: &table,
        haven: &haven,
        harvested: &Pristine,
        cache: &mut cache,
    };
    let swing = resolve_swing(aim, &mut island);
    assert_ne!(
        swing.occupant,
        Occupant::BerryBush as u8,
        "a swing still lands on a bush"
    );
    let pick = resolve_pick(aim, &mut island, w.pieces.cols());
    assert_eq!(
        pick.occupant,
        Occupant::BerryBush as u8,
        "E does not name the bush"
    );
    assert_eq!((pick.cx, pick.cz), (cx as u16, cz as u16));

    w.tick(&[Command::Pick {
        id: 1,
        cell: cell_key(pick.cx, pick.cz),
    }]);
    assert!(
        w.events
            .entries()
            .iter()
            .any(|e| e.code == EV_SLOT_HARVESTED && e.a == cell_key(pick.cx, pick.cz)),
        "the sim refused the pick its own prompt offered"
    );
}

/// Looking away from a node in reach must whiff: the look is the aim, and a
/// prompt that ignored it would name a thing behind the player.
#[test]
fn the_look_is_the_aim() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let (_, _, sx, sy, sz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (r, _) = swing_volume(Occupant::Tree);
    let px = stance(sx, r);

    let toward = resolve_swing(
        level(px, sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(toward.occupant, Occupant::Tree as u8);

    let away = resolve_swing(
        level(px, sy, sz, YAW_MINUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        away.occupant, 0,
        "a tree behind the player was offered as a swing"
    );
}

/// **Pitch is part of the aim.** An ore node is 1.13 m tall and the eye is
/// 1.6 m up, so a level look from in front of it passes clean over the top —
/// the prompt must whiff there and name the node once the look drops onto it.
/// Until melee aim v1 the sim ignored pitch and so did this prompt, and a
/// swing drawn at the sky landed on the rock in front of you; the sky case
/// is here too, against a trunk that a level look does take.
#[test]
fn the_pitch_is_the_aim_too() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let (kind, sx, sy, sz) = find_short_node(seed);
    let (r, top) = swing_volume(kind);
    assert!(
        top < EYE_M,
        "fixture: {kind:?} outgrew the eye ({top} m) — this test needs a node shorter than 1.6 m"
    );
    let px = stance(sx, r);

    let over = resolve_swing(
        level(px, sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        over.occupant, 0,
        "a level look from a {EYE_M} m eye passes over a {top} m {kind:?}, and the prompt named it anyway"
    );
    let onto = resolve_swing(
        aim_at(px, sy, sz, sx, sy + top * 0.5, sz),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        onto.occupant, kind as u8,
        "looking down at the {kind:?} must name it"
    );

    let (_, _, tx, ty, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (tr, _) = swing_volume(Occupant::Tree);
    let sky = resolve_swing(
        SwingAim {
            x: stance(tx, tr),
            y: ty,
            z: tz,
            yaw: YAW_PLUS_X,
            pitch: 255,
            crouched: false,
        },
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        sky.occupant, 0,
        "a swing at the sky named the tree under it"
    );
}

/// Past `REACH_M` is a whiff however well aimed — the reach is a wall, and a
/// prompt that outran the sim's own cast would invite a swing that refuses.
/// Measured to the trunk's SKIN along the ray, which is where the sim measures
/// it: the arm reaches what it touches, not the axis behind it.
#[test]
fn reach_bounds_the_prompt() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let (_, _, sx, sy, sz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (r, _) = swing_volume(Occupant::Tree);

    let inside = resolve_swing(
        level(sx - (r + SWING_REACH_M * 0.9), sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        inside.occupant,
        Occupant::Tree as u8,
        "skin at 0.9 x reach must hit"
    );

    let outside = resolve_swing(
        level(sx - (r + SWING_REACH_M * 1.1), sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(outside.occupant, 0, "skin at 1.1 x reach must whiff");
}

/// A harvested cell is not a target. The browser needed `hidden || fellAt`
/// because it animated the fall over 93 ticks; this client swaps the mesh on
/// the event, so the harvested set is the whole truth — and if that ever stops
/// being so, this test is where it shows.
#[test]
fn the_sim_having_taken_it_ends_the_prompt() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let (cx, cz, sx, sy, sz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (r, _) = swing_volume(Occupant::Tree);
    let px = stance(sx, r);

    let standing = resolve_swing(
        level(px, sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(standing.occupant, Occupant::Tree as u8);

    let taken = OneHarvested(cx as u16, cz as u16);
    let gone = resolve_swing(
        level(px, sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &taken,
            cache: &mut cache,
        },
    );
    assert_eq!(
        gone.occupant, 0,
        "a harvested cell was still offered as a swing"
    );
}

/// The pick is a pure function of its inputs: the prompt drawn on one frame
/// and the verb run on the click cannot differ while the world stands still.
#[test]
fn the_swing_pick_is_stable() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let (_, _, sx, sy, sz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (r, _) = swing_volume(Occupant::Tree);
    let a = resolve_swing(
        level(stance(sx, r), sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    let b = resolve_swing(
        level(stance(sx, r), sy, sz, YAW_PLUS_X),
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(a, b);
    assert_eq!(SwingPick::default().occupant, 0);
}

/// The numbers this file still names are the sim's own, not copies. If the
/// sim moves one, this fails rather than a test above quietly measuring a
/// different arm than the one the crosshair invites.
#[test]
fn the_prompt_reads_the_sims_own_bounds() {
    assert_eq!(SWING_REACH_M, 2.0);
    assert_eq!(EYE_M, 1.5);
    assert_eq!(CELL_SIZE, 8.0);
}

/// **The prompt and the swing agree, proven against a running sim.** The
/// resolver is `melee::node_cast` by construction, so this does not compare
/// two mirrors — it checks the half construction cannot: that the prompt is
/// handed the same eye and the same look the shard resolves the swing from.
/// A `World` seats a player where the prompt stands, holds the button with
/// the prompt's own yaw and pitch, and the swing must reach a node exactly
/// when the prompt named one — four aims, two of each answer, and the two
/// whiffs are the two the planar pick used to get wrong (a look away, and a
/// level look over a knee-high node).
///
/// "Reached" is the node arm's own word — `EV_GATHER` or `EV_GATHER_REFUSED`
/// — and not `EV_IMPACT`, which a whiff can push when the ray meets the
/// ground instead.
#[test]
fn the_prompt_and_the_swing_agree() {
    use sim_core::gather::{GatherContent, SWING_INTERVAL_TICKS};
    use sim_core::input::{InputFrame, BTN_PRIMARY};
    use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
    use sim_core::world::{Command, World, EV_GATHER, EV_GATHER_REFUSED, EV_SWING};

    enum Look {
        Level(u16),
        At(f32, f32, f32),
    }

    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, tx, ty, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (tr, _) = swing_volume(Occupant::Tree);
    let (kind, nx, ny, nz) = find_short_node(seed);
    let (nr, ntop) = swing_volume(kind);
    let _ = ty;

    let cases = [
        (
            "tree, level, in front of it",
            stance(tx, tr),
            tz,
            Look::Level(YAW_PLUS_X),
        ),
        (
            "tree, facing away",
            stance(tx, tr),
            tz,
            Look::Level(YAW_MINUS_X),
        ),
        (
            "ore node, level — the ray passes over it",
            stance(nx, nr),
            nz,
            Look::Level(YAW_PLUS_X),
        ),
        (
            "ore node, looked down at",
            stance(nx, nr),
            nz,
            Look::At(nx, ny + ntop * 0.5, nz),
        ),
    ];
    let mut named = 0;
    for (name, px, pz, look) in cases {
        let mut w = Box::new(World::new(seed));
        w.gather = GatherContent::probe_fixture();
        w.dev_spawn = Some((px, pz));
        w.tick(&[Command::Join { id: 1 }]);
        // Settle onto the ground before the eye is read off the body.
        for _ in 0..8 {
            w.tick(&[]);
        }
        let b = w.players[0].body;
        let (x, y, z) = (
            b.qx as f32 * POS_XZ_Q,
            b.qy as f32 * POS_Y_Q,
            b.qz as f32 * POS_XZ_Q,
        );
        let aim = match look {
            Look::Level(yaw) => level(x, y, z, yaw),
            Look::At(ax, ay, az) => aim_at(x, y, z, ax, ay, az),
        };
        let mut cache = SlotCache::new();
        let prompt = resolve_swing(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
        );

        let (mut swung, mut reached) = (false, false);
        let mut seq = 0u16;
        for _ in 0..SWING_INTERVAL_TICKS * 2 {
            seq = seq.wrapping_add(1);
            w.tick(&[Command::Input {
                id: 1,
                frame: InputFrame {
                    seq,
                    buttons: BTN_PRIMARY,
                    yaw: aim.yaw,
                    pitch: aim.pitch,
                    move_x: 0,
                    move_z: 0,
                    sel: 0,
                    pitch_fine: 0,
                },
                favour: 0,
            }]);
            for e in w.events.entries() {
                swung |= e.code == EV_SWING;
                reached |= e.code == EV_GATHER || e.code == EV_GATHER_REFUSED;
            }
        }
        assert!(
            swung,
            "{name}: the sim never took a swing — the fixture, not the mechanic"
        );
        assert_eq!(
            prompt.occupant != 0,
            reached,
            "{name}: the prompt said {:?} and the sim's swing {} a node",
            swing_label(prompt.occupant),
            if reached { "reached" } else { "did not reach" }
        );
        named += !reached as usize;
    }
    assert_eq!(named, 2, "two of the four aims are meant to whiff");
}

// ---------------------------------------------------------------------------
// §0ray 2: the prompt weighs what the swing would meet first. `melee::cast`
// ranks the node against bodies, animals and the world along the same ray,
// so a man standing in front of a tree eats the blow — and the prompt that
// said CHOP TREE over his shoulder was naming a swing that never lands.

use client::ui::interact::{resolve_swing_shadowed, Shadows, MOB_SWING_BODY_CM};

/// A snapshot record of a standing body at `body`'s quanta.
fn standing(body: sim_core::movement::Body) -> protocol::EntityState {
    protocol::EntityState {
        qx: body.qx,
        qy: body.qy,
        qz: body.qz,
        ..Default::default()
    }
}

/// **A man between you and the tree takes the prompt as he takes the
/// swing**, proven against a running sim: the same stance and the same look
/// at the trunk, once with the second player off to the side and once with
/// him standing in the line. The sim must gather in the first and land
/// `EV_HIT` (and no gather) in the second, and the shadowed prompt must name
/// the tree exactly when the sim gathered. The swinger's own record rides
/// the snapshot too, so a prompt that forgot to skip itself would blank on
/// every swing.
#[test]
fn a_man_in_front_of_the_tree_takes_the_prompt() {
    use sim_core::combat::CombatContent;
    use sim_core::gather::{GatherContent, ItemStack, SWING_INTERVAL_TICKS};
    use sim_core::input::{InputFrame, BTN_PRIMARY};
    use sim_core::movement::{Body, POS_XZ_Q, POS_Y_Q};
    use sim_core::world::{Command, World, EV_GATHER, EV_GATHER_REFUSED, EV_HIT};

    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, tx, _, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (tr, _) = swing_volume(Occupant::Tree);
    // Further back than `stance`, so a body fits in the gap: 1.6 m short of
    // the bark is still inside the 2 m arm, and the man stands 0.8 m out.
    let px = tx - (tr + 1.6);
    for between in [false, true] {
        let mut w = Box::new(World::new(seed));
        w.gather = GatherContent::probe_fixture();
        // Item 0 is a 2 m melee row, so the man in the line is a hit and
        // not a whiff — the swing reaching him is the sim's half of the claim.
        w.combat = CombatContent::probe_fixture();
        w.dev_spawn = Some((px, tz));
        w.tick(&[Command::Join { id: 1 }, Command::Join { id: 2 }]);
        let (bx, bz) = if between {
            (px + 0.8, tz)
        } else {
            (px, tz + 6.0)
        };
        w.players[1].body = Body::at(seed, &haven, bx, bz);
        w.players[0].inv[0] = ItemStack {
            item: 0,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        for _ in 0..8 {
            w.tick(&[]);
        }
        let b = w.players[0].body;
        let (x, y, z) = (
            b.qx as f32 * POS_XZ_Q,
            b.qy as f32 * POS_Y_Q,
            b.qz as f32 * POS_XZ_Q,
        );
        // At the trunk a metre up: through the man's chest when he is there.
        let aim = aim_at(x, y, z, tx, y + 1.0, tz);
        let entities = [
            (1, standing(w.players[0].body)),
            (2, standing(w.players[1].body)),
        ];
        let mut cache = SlotCache::new();
        let prompt = resolve_swing_shadowed(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
            &Shadows {
                own: 1,
                entities: &entities,
                cols: w.pieces.cols(),
                bags: &[],
                butchers: false,
            },
        );

        let (mut hit, mut gathered) = (false, false);
        let mut seq = 0u16;
        for _ in 0..SWING_INTERVAL_TICKS * 2 {
            seq = seq.wrapping_add(1);
            w.tick(&[Command::Input {
                id: 1,
                frame: InputFrame {
                    seq,
                    buttons: BTN_PRIMARY,
                    yaw: aim.yaw,
                    pitch: aim.pitch,
                    move_x: 0,
                    move_z: 0,
                    sel: 0,
                    pitch_fine: 0,
                },
                favour: 0,
            }]);
            for e in w.events.entries() {
                hit |= e.code == EV_HIT;
                gathered |= e.code == EV_GATHER || e.code == EV_GATHER_REFUSED;
            }
        }
        let name = if between { "in the line" } else { "aside" };
        assert_eq!(
            (hit, gathered),
            (between, !between),
            "the man {name}: the sim's swing hit={hit} gathered={gathered}"
        );
        assert_eq!(
            prompt.occupant,
            if between { 0 } else { Occupant::Tree as u8 },
            "the man {name}: the prompt said {:?}",
            swing_label(prompt.occupant)
        );
    }
}

/// An animal the ray enters before the trunk shadows it; one the ray passes
/// over does not, and neither does a dead one. A stag stands 1.3 m and a pig
/// 0.78 (`content/mobs.toml`), so a look dropping from a 1.6 m eye toward the
/// foot of a tree crosses the one's back and clears the other's — the
/// animal half of the cast is client arithmetic over the snapshot, so it is
/// held here without a `World`.
#[test]
fn a_stag_in_the_line_takes_the_prompt_and_a_pig_under_it_does_not() {
    use sim_core::limits::MOB_ID_TAG;
    use sim_core::mob::{kind_of, MOB_PIG, MOB_STAG};
    use sim_core::movement::Body;

    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, tx, _, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (tr, _) = swing_volume(Occupant::Tree);
    let px = tx - (tr + 1.6);
    let me = Body::at(seed, &haven, px, tz);
    let y = me.qy as f32 * sim_core::movement::POS_Y_Q;
    // At the trunk 0.6 m up: the ray is at ~1.0 m over the pig's far flank
    // and drops through a stag's back.
    let aim = aim_at(px, y, tz, tx, y + 0.6, tz);
    let tag = |kind: u8| {
        let slot = (0..sim_core::limits::MAX_MOBS)
            .find(|&s| kind_of(s) == kind)
            .expect("every species has a slot");
        MOB_ID_TAG | slot as u32
    };
    let stag = standing(Body::at(seed, &haven, px + 0.8, tz));
    let pig = standing(Body::at(seed, &haven, px + 0.5, tz));
    let cols = sim_core::collide::ColIndex::default();
    let mut cache = SlotCache::new();
    let mut pick = |entities: &[(u32, protocol::EntityState)]| {
        resolve_swing_shadowed(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
            &Shadows {
                own: 1,
                entities,
                cols: &cols,
                bags: &[],
                butchers: false,
            },
        )
        .occupant
    };
    let tree = Occupant::Tree as u8;
    assert_eq!(pick(&[]), tree, "nothing in the way must name the tree");
    assert_eq!(
        pick(&[(tag(MOB_STAG), stag)]),
        0,
        "a stag in the line eats the swing"
    );
    assert_eq!(
        pick(&[(tag(MOB_PIG), pig)]),
        tree,
        "the look passes over a pig's back"
    );
    let dead = protocol::EntityState { dead: true, ..stag };
    assert_eq!(
        pick(&[(tag(MOB_STAG), dead)]),
        tree,
        "a dead stag is a carcass, and a blunt swing passes it"
    );
}

/// The prompt's animal volumes are the ones the shard bakes from
/// `content/mobs.toml`, read through the real loader — the client links no
/// content, so this copy is the only one it has and a resized species must
/// go red here rather than shadow a tree at the wrong height.
#[test]
fn the_prompts_animal_volumes_are_contents() {
    let content = content::Content::load_dir(std::path::Path::new("../../content"))
        .unwrap_or_else(|e| panic!("content/ does not load: {e}"));
    let mc = content
        .bake_mobs()
        .unwrap_or_else(|e| panic!("bake_mobs: {e}"));
    for (kind, &want) in MOB_SWING_BODY_CM.iter().enumerate() {
        let def = mc.def(kind as u8);
        assert_eq!(
            (def.body_r_cm, def.body_h_cm),
            want,
            "species {kind}: content/mobs.toml's body_r_cm/body_h_cm moved — \
             update ui::interact::MOB_SWING_BODY_CM"
        );
    }
}

// A carcass in the line, and a wall the core was sent (§0ray 2's follow-up).
// The shard's cast weighs a carcass for a hand that butchers, so a blade at a
// wolf lying at the foot of a tree cuts the wolf, and the prompt must say
// BUTCHER there rather than CHOP TREE. And the wall half of the shadow is
// read off the core's own piece index, through the wiring the frame uses.

use client::ui::interact::{butchers, butchers_in_hand, swing_island, BUTCHER_STEMS};

/// **A blade at a carcass in front of the tree cuts the carcass, and the
/// prompt names the cut**, proven against a running sim: the same stance,
/// the same tool and the same look down through a wolf's carcass at the foot
/// of a trunk, once with a `[butcher]` row for the tool and once without.
/// With the row the shard cuts the carcass and leaves the tree alone, and
/// the prompt says BUTCHER WOLF and carries the carcass's bag; without it
/// the swing passes through to the tree, and the prompt names the tree.
#[test]
fn a_blade_at_a_carcass_before_the_tree_names_the_cut() {
    use sim_core::backpack::BackpackContent;
    use sim_core::combat::CombatContent;
    use sim_core::gather::{GatherContent, ItemStack};
    use sim_core::input::{InputFrame, BTN_PRIMARY};
    use sim_core::limits::{INV_SLOTS, MAX_MOBS};
    use sim_core::mob::{self, ButcherRow, MobContent, MOB_WOLF};
    use sim_core::movement::{Body, POS_XZ_Q, POS_Y_Q};
    use sim_core::world::{Command, World, EV_GATHER, EV_GATHER_REFUSED, EV_SWING};

    /// What the carcass holds: an item past every fixture row, so a cut is
    /// told from the tree's payout by the item alone.
    const MEAT: u16 = 82;

    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, tx, _, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    let (tr, _) = swing_volume(Occupant::Tree);
    // A metre short of the bark, so a look at its foot is inside the arm,
    // and the carcass lies across the gap.
    let px = tx - (tr + 1.0);
    for blade in [false, true] {
        let mut w = Box::new(World::new(seed));
        w.gather = GatherContent::probe_fixture();
        w.combat = CombatContent::probe_fixture();
        w.backpack = BackpackContent::probe_fixture();
        w.mob = MobContent::probe_fixture();
        // Sized, so a carcass has a volume, but never hatched: no live
        // animal wanders into the line.
        for d in w.mob.defs.iter_mut() {
            d.hp = 0;
        }
        w.gather.stack_max[MEAT as usize] = 1000;
        w.gather.item_count = w.gather.item_count.max(MEAT + 1);
        if blade {
            w.mob.butcher[0] = ButcherRow {
                tool: 0,
                pct: 100,
                wear: 0,
            };
        }
        // The wolf is born holding the meat: a cut pays only a species' own
        // rows, so a carcass is no multiplier for what was put in it.
        w.mob.defs[MOB_WOLF as usize].loot[0] = ItemStack {
            item: MEAT,
            count: 4,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        w.dev_spawn = Some((px, tz));
        w.tick(&[Command::Join { id: 1 }]);
        // At full condition: a broken tool is refused at a carcass as at a
        // node, which would prove nothing about the cast.
        w.players[0].inv[0] = ItemStack {
            item: 0,
            count: 1,
            cond: w.gather.cond_max_of(0),
            skin: 0,
            ..ItemStack::EMPTY
        };
        for _ in 0..8 {
            w.tick(&[]);
        }
        let b = w.players[0].body;
        let (x, y, z) = (
            b.qx as f32 * POS_XZ_Q,
            b.qy as f32 * POS_Y_Q,
            b.qz as f32 * POS_XZ_Q,
        );
        let wolf = (0..MAX_MOBS)
            .find(|&s| mob::kind_of(s) == MOB_WOLF)
            .expect("a wolf slot");
        let lie = Body::at(seed, &haven, x + 0.6, z);
        let mut items = [ItemStack::default(); INV_SLOTS];
        items[0] = ItemStack {
            item: MEAT,
            count: 4,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let tick = w.tick;
        let id = w
            .backpacks
            .stand_up(
                &w.backpack,
                lie.qx,
                lie.qy,
                lie.qz,
                mob::mob_id(wolf),
                &items,
                tick,
                &mut w.events,
            )
            .expect("the carcass stood up");
        let bag = protocol::event::WireBag::of(
            w.backpacks
                .entries()
                .iter()
                .find(|b| b.id == id)
                .expect("the carcass"),
        );
        assert_eq!(bag.species(), Some(MOB_WOLF), "the wire calls it a wolf");
        // At the bark's foot, 0.15 m up: down through the carcass's back
        // (a 0.42 m wolf lying down) before the trunk, and still inside the
        // arm when nothing is lying there.
        let aim = aim_at(x, y, z, tx - tr, y + 0.15, tz);
        let mut cache = SlotCache::new();
        let prompt = resolve_swing_shadowed(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
            &Shadows {
                own: 1,
                entities: &[],
                cols: w.pieces.cols(),
                bags: &[bag],
                butchers: w.mob.butcher_for(0).is_some(),
            },
        );

        // One swing, and what it reached: the tree's payout or refusal, or
        // meat out of the carcass.
        let mut tree = false;
        let mut seq = 0u16;
        for _ in 0..60 {
            seq = seq.wrapping_add(1);
            w.tick(&[Command::Input {
                id: 1,
                frame: InputFrame {
                    seq,
                    buttons: BTN_PRIMARY,
                    yaw: aim.yaw,
                    pitch: aim.pitch,
                    move_x: 0,
                    move_z: 0,
                    sel: 0,
                    pitch_fine: 0,
                },
                favour: 0,
            }]);
            let ev = w.events.entries();
            for e in ev.iter().filter(|e| e.a == 1) {
                tree |= e.code == EV_GATHER_REFUSED
                    || (e.code == EV_GATHER && e.b >> 16 != u32::from(MEAT));
            }
            if ev.iter().any(|e| e.code == EV_SWING && e.a == 1) {
                break;
            }
        }
        // The blow lands `STRIKE_DELAY_TICKS` after the swing is taken.
        for _ in 0..=sim_core::gather::STRIKE_DELAY_TICKS {
            w.tick(&[]);
            for e in w.events.entries().iter().filter(|e| e.a == 1) {
                tree |= e.code == EV_GATHER_REFUSED
                    || (e.code == EV_GATHER && e.b >> 16 != u32::from(MEAT));
            }
        }
        let cut = w
            .backpacks
            .entries()
            .iter()
            .find(|b| b.id == id)
            .is_none_or(|b| b.items[0].count < 4);
        let name = if blade { "a blade" } else { "a blunt hand" };
        assert_eq!(
            (cut, tree),
            (blade, !blade),
            "{name}: the sim's swing cut={cut} reached the tree={tree}"
        );
        if blade {
            assert_eq!(
                (prompt.occupant, prompt.carcass, prompt.bag),
                (0, Some(MOB_WOLF), id),
                "{name}: the prompt said {:?}",
                prompt.label()
            );
            assert_eq!(prompt.label(), "BUTCHER WOLF");
        } else {
            assert_eq!(
                (prompt.occupant, prompt.carcass),
                (Occupant::Tree as u8, None),
                "{name}: the prompt said {:?}",
                prompt.label()
            );
        }
    }
}

/// The prompt's butchering hands are the shard's, read through the real
/// loader: every item `content/` defines, named the way the catalog names it
/// (`ItemCatalog::name`, the display name), butchers on [`BUTCHER_STEMS`]
/// exactly when `MobContent::butcher_for` gives it a row. The client links
/// no content, so a new blade row must go red here rather than leave the
/// prompt calling a carcass the shard cuts a tree.
#[test]
fn the_prompts_butchering_hands_are_contents() {
    use protocol::event::ItemCatalog;
    use sim_core::gather::ItemStack;

    let content = content::Content::load_dir(std::path::Path::new("../../content"))
        .unwrap_or_else(|e| panic!("content/ does not load: {e}"));
    let mc = content
        .bake_mobs()
        .unwrap_or_else(|e| panic!("bake_mobs: {e}"));
    let mut cat = Box::new(ItemCatalog::EMPTY);
    for item in &content.items {
        let idx = content.item_index(&item.id).expect("own id resolves");
        cat.set(
            idx as usize,
            item.name.as_bytes(),
            protocol::ItemRow::default(),
        )
        .unwrap_or_else(|e| panic!("{}: {e:?}", item.id));
    }
    let one = |item: u16| ItemStack {
        item,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let mut cutting = Vec::new();
    for item in &content.items {
        let idx = content.item_index(&item.id).expect("own id resolves");
        let shard = mc.butcher_for(idx).is_some();
        assert_eq!(
            butchers(&cat, one(idx)),
            shard,
            "{} (\"{}\"): the shard {} with it — update \
             ui::interact::BUTCHER_STEMS to content/mobs.toml's [butcher.yield_pct]",
            item.id,
            item.name,
            if shard {
                "butchers"
            } else {
                "does not butcher"
            }
        );
        if shard {
            cutting.push(idx);
        }
    }
    assert_eq!(
        cutting.len(),
        BUTCHER_STEMS.len(),
        "every stem names exactly one loaded item"
    );
    // The selected slot is the hand; an empty stack is a bare hand.
    let hatchet = cutting[0];
    let inv = [ItemStack::default(), one(hatchet)];
    assert!(!butchers_in_hand(&cat, &inv, 0), "a bare hand cuts nothing");
    assert!(butchers_in_hand(&cat, &inv, 1), "the selected blade cuts");
    assert!(!butchers(&cat, ItemStack::default()));
}

/// **A wall the core was sent shadows the tree behind it, through the
/// wiring the frame uses.** `swing_island` is what `render/verbs.rs` hands
/// the prompt every frame — the core's own collision index, fed by the piece
/// stream, beside the snapshot and the bags — so this drives it rather than
/// a fixture `ColIndex`: a wall placed across the look through
/// `ClientCore::on_stream` must blank the prompt, and the same stance in a
/// core that never heard of the wall must name the tree.
#[test]
fn a_wall_the_core_was_sent_shadows_the_tree() {
    use client_core::core::ClientCore;
    use protocol::{encode_event_piece_defs, encode_event_piece_placed, MAX_EVENT_MSG_BYTES};
    use sim_core::build::{BuildContent, PieceRec, BUILD_CELL_M, LOC_EDGE_XLO, SHAPE_WALL};
    use sim_core::movement::{Body, POS_Y_Q};

    let seed = 7;
    let haven = sim_core::terrain::haven(seed);
    let (_, _, tx, _, tz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");
    // The x cell edge nearer the trunk, and a stance just the far side of
    // it, looking level across it at the tree: at most half a cell plus the
    // gap from the bark, which is inside the arm.
    let k = (tx / BUILD_CELL_M + 0.5).floor();
    let edge = k * BUILD_CELL_M;
    let (px, yaw) = if edge <= tx {
        (edge - 0.4, YAW_PLUS_X)
    } else {
        (edge + 0.4, YAW_MINUS_X)
    };
    let py = Body::at(seed, &haven, px, tz).qy as f32 * POS_Y_Q;
    let aim = level(px, py, tz, yaw);
    let bc = BuildContent::probe_fixture();
    assert_eq!(bc.pieces[1].shape, SHAPE_WALL, "fixture row 1 is a wall");
    let wall = PieceRec {
        cx: k as u16,
        cz: (tz / BUILD_CELL_M).floor() as u16,
        level: 0,
        loc: LOC_EDGE_XLO,
        row: 1,
        hp: bc.pieces[1].hp,
        ..PieceRec::default()
    };
    let pick = |with_wall: bool| {
        let mut core = Box::new(ClientCore::new(seed, 1, 0));
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, _) = encode_event_piece_defs(&bc, 0, &mut buf).expect("encode defs");
        core.on_stream(&buf[..len]).expect("defs apply");
        if with_wall {
            let len = encode_event_piece_placed(
                &wall,
                &sim_core::build::grid_frame(seed, &haven, wall.cx, wall.cz),
                &mut buf,
            )
            .expect("encode piece");
            core.on_stream(&buf[..len]).expect("piece applies");
            assert_eq!(core.pieces.len(), 1, "the core holds the wall");
        }
        let (mut island, shadows) = swing_island(&mut core, 0);
        resolve_swing_shadowed(aim, &mut island, &shadows).occupant
    };
    assert_eq!(
        pick(false),
        Occupant::Tree as u8,
        "no wall: the stance must reach the tree"
    );
    assert_eq!(pick(true), 0, "a wall across the look takes the swing");
}

/// **Nor is `E` offered on a bush through a wall**: the shard's
/// `Command::Pick` asks for sight (`reach::clear_from`) and drops a pick
/// through one without a word, so the prompt asks the same. The tree test's
/// wiring above, aimed at a bush across a cell edge.
#[test]
fn a_wall_the_core_was_sent_shadows_the_bush() {
    use client::ui::interact::resolve_pick;
    use client_core::core::ClientCore;
    use protocol::{encode_event_piece_defs, encode_event_piece_placed, MAX_EVENT_MSG_BYTES};
    use sim_core::build::{BuildContent, PieceRec, BUILD_CELL_M, LOC_EDGE_XLO};
    use sim_core::movement::{Body, POS_Y_Q};

    let seed = 7;
    let haven = sim_core::terrain::haven(seed);
    let (_, _, bx, by, bz) = find_slot(seed, Occupant::BerryBush).expect("seed 7 has a bush");
    let (_, top) = swing_volume(Occupant::BerryBush);
    let k = (bx / BUILD_CELL_M + 0.5).floor();
    let edge = k * BUILD_CELL_M;
    let px = if edge <= bx { edge - 0.4 } else { edge + 0.4 };
    let py = Body::at(seed, &haven, px, bz).qy as f32 * POS_Y_Q;
    let aim = aim_at(px, py, bz, bx, by + top * 0.5, bz);
    let bc = BuildContent::probe_fixture();
    let wall = PieceRec {
        cx: k as u16,
        cz: (bz / BUILD_CELL_M).floor() as u16,
        level: 0,
        loc: LOC_EDGE_XLO,
        row: 1,
        hp: bc.pieces[1].hp,
        ..PieceRec::default()
    };
    let pick = |with_wall: bool| {
        let mut core = Box::new(ClientCore::new(seed, 1, 0));
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, _) = encode_event_piece_defs(&bc, 0, &mut buf).expect("encode defs");
        core.on_stream(&buf[..len]).expect("defs apply");
        if with_wall {
            let len = encode_event_piece_placed(
                &wall,
                &sim_core::build::grid_frame(seed, &haven, wall.cx, wall.cz),
                &mut buf,
            )
            .expect("encode piece");
            core.on_stream(&buf[..len]).expect("piece applies");
        }
        let (mut island, shadows) = swing_island(&mut core, 0);
        resolve_pick(aim, &mut island, shadows.cols).occupant
    };
    assert_eq!(
        pick(false),
        Occupant::BerryBush as u8,
        "no wall: the stance must reach the bush"
    );
    assert_eq!(pick(true), 0, "E was offered on a bush through a wall");
}

// ---------------------------------------------------------------------------
// The weak spot. These mirror `gather::swing`'s sector test; if the sim moves
// `WEAK_COS`, the LUT, or the point-blank exemption, these go red rather than
// the HUD quietly promising a bonus the server refuses.

use client::ui::interact::{in_weak_sector, mark_is_for};
use sim_core::gather::{
    cell_key, first_mark, mark8_of, next_mark, NO_CELL, POINT_BLANK_M2 as PB, WEAK_COS,
};
use sim_core::yaw_dir;

/// Standing exactly on the announced bearing is inside; the opposite side is
/// out. The offset is node->player, so mark 0 (north) means stand north.
#[test]
fn the_weak_sector_is_the_sims_own() {
    for mark8 in [0u8, 32, 64, 96, 128, 160, 192, 224] {
        let (wx, wz) = yaw_dir((mark8 as u16) << 8);
        // Two metres out along the mark's own bearing.
        assert!(
            in_weak_sector(wx * 2.0, wz * 2.0, 0.0, 0.0, mark8),
            "mark {mark8}: standing on the bearing must be inside"
        );
        // And directly opposite.
        assert!(
            !in_weak_sector(-wx * 2.0, -wz * 2.0, 0.0, 0.0, mark8),
            "mark {mark8}: the far side must be outside"
        );
    }
}

/// The half-angle is `WEAK_COS`, not a number of our own. Just inside passes
/// and just outside fails, both measured against the sim's constant.
#[test]
fn the_sector_half_angle_is_weak_cos() {
    let mark8 = 0u8;
    let (wx, wz) = yaw_dir(0);
    let r = 3.0f32;
    let half = WEAK_COS.acos();
    for (delta, want) in [(half * 0.9, true), (half * 1.1, false)] {
        // Rotate the stand point by `delta` about the node.
        let (s, c) = (delta.sin(), delta.cos());
        let (px, pz) = ((wx * c - wz * s) * r, (wx * s + wz * c) * r);
        assert_eq!(
            in_weak_sector(px, pz, 0.0, 0.0, mark8),
            want,
            "at {delta} rad from the bearing (half-angle {half}) expected {want}"
        );
    }
}

/// Point blank has no bearing to judge and the sim never bonuses it, so the
/// cue must not light up there either — a prompt promising a bonus the server
/// refuses is worse than no prompt.
#[test]
fn point_blank_never_promises_a_bonus() {
    let inside = PB.sqrt() * 0.5;
    for mark8 in [0u8, 64, 128, 192] {
        assert!(
            !in_weak_sector(inside, 0.0, 0.0, 0.0, mark8),
            "mark {mark8}: point blank must never read as a weak spot"
        );
    }
}

/// The mark belongs to one node. A mark for another cell, or no chase at all,
/// must not decorate the prompt for the thing actually aimed at.
#[test]
fn the_mark_belongs_to_one_node() {
    let pick = SwingPick {
        occupant: 1,
        cx: 40,
        cz: 90,
        d2: 1.0,
        // The world position the pick now carries for `render::impact`. Not
        // what this gate is about, and left at the default on purpose: the
        // mark is keyed on the CELL, and a position agreeing with it would
        // make the test read as though it were not.
        ..SwingPick::default()
    };
    assert!(
        mark_is_for(cell_key(40, 90), &pick),
        "its own cell must match"
    );
    assert!(
        !mark_is_for(cell_key(41, 90), &pick),
        "a neighbour must not"
    );
    assert!(!mark_is_for(NO_CELL, &pick), "no chase must not");
    // And a whiff is never decorated, whatever the mark says.
    let whiff = SwingPick::default();
    assert!(!mark_is_for(cell_key(0, 0), &whiff));
}

/// The mark the server announces moves on each hit that lands on it — a
/// player who found it once cannot stand still and farm it.
#[test]
fn the_mark_moves_with_the_chase() {
    let (seed, cx, cz, pid) = (11u64, 40u16, 90u16, 7u32);
    let marks: Vec<u8> = std::iter::successors(Some(first_mark(seed, cx, cz, pid, 0)), |&ws| {
        Some(next_mark(seed, cx, cz, pid, ws))
    })
    .take(8)
    .map(mark8_of)
    .collect();
    assert!(
        marks.iter().collect::<std::collections::HashSet<_>>().len() > 1,
        "the weak mark never moved across 8 hits: {marks:?}"
    );
}

// ---------------------------------------------------------------------------
// §F · one owner for the face
//
// `render/ui.rs` owns the palette because three screens that are supposed to
// read as one product had three copies of the same six colours. It owns the
// FACE for a harder version of the same reason, and the harder version is
// what actually happened: until 2026-08-07 nothing owned it, all forty-two
// `TextFont` sites in the render path were `..default()`, and every screen
// this client has drew in Bevy's embedded debug mono.
//
// A grep rather than a value, exactly as `tests/sound.rs`'s feed-drain gate
// is: a `TextFont { font_size: 12.0, ..default() }` is legal Rust, survives
// `clippy -D warnings`, and is invisible in review because it looks like
// every other bundle field. The only place it shows up is on the screen, and
// nothing in this repo photographs a panel.

/// Every `.rs` under `src/render`, path and text.
fn render_sources() -> Vec<(String, String)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).expect("src/render must exist") {
            let p = e.expect("readable entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push((
                    p.display().to_string(),
                    std::fs::read_to_string(&p).expect("readable source"),
                ));
            }
        }
    }
    let mut files = Vec::new();
    walk(std::path::Path::new("src/render"), &mut files);
    assert!(
        files.len() > 10,
        "only found {} render sources",
        files.len()
    );
    files
}

/// No `TextFont` literal outside the file that owns the face.
///
/// The escape hatch is deliberately not a comment marker: a site that needs
/// something `ui::font`/`ui::font_bold` cannot express should widen the
/// vocabulary, because the next screen will want it too.
#[test]
fn only_ui_rs_builds_a_textfont() {
    let mut offenders = Vec::new();
    for (path, text) in render_sources() {
        if path.ends_with("render/ui.rs") {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            let code = line.trim_start();
            // Comments may name the type freely — the rule is about
            // construction, and every comment about it says so.
            if code.starts_with("//") || code.starts_with("*") {
                continue;
            }
            if code.contains("TextFont {") {
                offenders.push(format!("{path}:{}: {}", n + 1, code));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "a TextFont built outside render/ui.rs draws in a different typeface \
         from the rest of the screen — use ui::font (prose) or ui::font_bold \
         (labels, the reference's own default weight):\n{}",
        offenders.join("\n")
    );
}

/// Both faces, and the notice that lets us ship them.
///
/// Apache-2.0 is a *notice* licence: the fonts may be redistributed and the
/// licence text has to travel with them. `include_bytes!` makes a missing
/// `.ttf` a build error, which is why this only has to check the third file
/// — the one nothing links against and everything depends on legally.
#[test]
fn the_faces_ship_with_their_licence() {
    for name in [
        "RobotoCondensed-Regular.ttf",
        "RobotoCondensed-Bold.ttf",
        "LICENSE-ROBOTO.txt",
    ] {
        let p = std::path::Path::new("fonts").join(name);
        let n = std::fs::metadata(&p)
            .unwrap_or_else(|e| panic!("{} is missing: {e}", p.display()))
            .len();
        assert!(
            n > 1024,
            "{} is {n} bytes, which is not a file",
            p.display()
        );
    }
    let licence = std::fs::read_to_string("fonts/LICENSE-ROBOTO.txt").expect("readable licence");
    assert!(
        licence.contains("Apache License") && licence.contains("Version 2.0"),
        "fonts/LICENSE-ROBOTO.txt is not the Apache 2.0 text the fonts are under"
    );
}

/// The vocabulary is two functions and both are used.
///
/// A weight nobody asks for is a weight that rots: if `ui::font` loses its
/// last call site, prose has quietly become bold everywhere and the
/// hierarchy the reference actually has is gone. Counted rather than
/// asserted-nonzero so the number moving is visible in a diff.
#[test]
fn both_weights_are_in_use() {
    let (mut prose, mut label) = (0usize, 0usize);
    for (path, text) in render_sources() {
        if path.ends_with("render/ui.rs") {
            continue;
        }
        for line in text.lines() {
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            // Disjoint needles: `font_bold(` does not contain `font(`.
            label += code.matches("font_bold(").count();
            prose += code.matches("font(").count();
        }
    }
    // 14 and 26 as this landed. The floors are loose on purpose — this
    // catches a *collapse* (one weight losing its last call sites), not the
    // ordinary drift of a screen gaining or losing a line, which would make
    // it a gate that cries wolf at every UI commit.
    assert!(
        prose >= 5 && label >= 15,
        "the weight hierarchy has collapsed: {prose} prose sites, {label} label sites"
    );
}

// ---------------------------------------------------------------------------
// §G · the icons ship, and the two lists agree
//
// The icons are CC BY 3.0 from game-icons.net. That licence is a *notice*
// licence: the files may be redistributed and the credit has to travel with
// them. The credit lives in `assets/icons/CREDITS.md`, which nothing links
// against and nothing would notice the loss of — the same shape as the font
// licence in §F, and the same reason for a gate.
//
// The second half is the drift that would actually bite: `icons::STEMS` is a
// const list the render path reads, and `assets/icons/` is what ships. A stem
// with no file draws an empty cell; a file with no stem is dead weight in the
// depot. Neither is visible without opening the game.

/// Where the client's assets live, from the crate root this test runs in.
fn icon_dir() -> std::path::PathBuf {
    std::path::Path::new("../../assets/icons").to_path_buf()
}

#[test]
fn the_icons_ship_with_their_credit() {
    let credits = icon_dir().join("CREDITS.md");
    let text = std::fs::read_to_string(&credits)
        .unwrap_or_else(|e| panic!("{} is missing: {e}", credits.display()));
    // The three things CC BY 3.0 actually asks for: the work, the licence,
    // and the authors.
    assert!(
        text.contains("game-icons.net"),
        "the credit does not name the source"
    );
    assert!(
        text.contains("Attribution 3.0") || text.contains("CC BY 3.0"),
        "the credit does not name the licence"
    );
    for author in ["lorc", "delapouite"] {
        assert!(
            text.contains(author),
            "the credit does not name {author}, whose icons ship"
        );
    }
}

#[test]
fn every_stem_has_a_file_and_every_file_has_a_stem() {
    let dir = icon_dir();
    let on_disk: std::collections::BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{} is missing: {e}", dir.display()))
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "png").then(|| p.file_stem()?.to_str().map(str::to_string))?
        })
        .collect();
    let declared: std::collections::BTreeSet<String> = client::ui::icons::STEMS
        .iter()
        .map(|s| s.to_string())
        .collect();

    let missing: Vec<_> = declared.difference(&on_disk).collect();
    let orphan: Vec<_> = on_disk.difference(&declared).collect();
    assert!(
        missing.is_empty(),
        "declared in icons::STEMS but not in assets/icons — these draw an \
         empty cell: {missing:?}"
    );
    assert!(
        orphan.is_empty(),
        "in assets/icons but not declared — dead weight in the depot: {orphan:?}"
    );
    assert_eq!(
        declared.len(),
        client::ui::icons::STEMS.len(),
        "icons::STEMS has a duplicate"
    );
}

/// Every wedge on both wheels has a picture.
///
/// The item half below reads `content/items.toml` because content grows; this
/// half reads the two verb/shape maps because *code* grows, and the failure
/// is the same one from the other end. Add a seventh shape or a fifth verb,
/// forget the bake, and nothing breaks loudly: `Icons::shape`/`verb` return
/// `None`, `glyph` falls back to the label, and the wheel quietly goes back
/// to being the text wheel these icons replaced.
#[test]
fn every_wedge_on_both_wheels_has_an_icon() {
    let declared: std::collections::BTreeSet<&str> =
        client::ui::icons::STEMS.iter().copied().collect();

    let mut missing = Vec::new();
    for shape in client::ui::build::SHAPES {
        let stem = client::ui::build::shape_icon(shape);
        if !declared.contains(stem) {
            missing.push(format!("shape {shape} -> {stem}"));
        }
    }
    for verb in client::ui::hammer::VERBS {
        let stem = client::ui::hammer::verb_icon(verb);
        if !declared.contains(stem) {
            missing.push(format!("{} -> {stem}", client::ui::hammer::label(verb)));
        }
    }
    assert!(
        missing.is_empty(),
        "wheel segments whose icon stem is not in icons::STEMS — these draw \
         their label instead of a glyph:\n{}",
        missing.join("\n")
    );
}

/// Every item the shard can send has a picture.
///
/// Reads `content/items.toml` directly rather than trusting a list: the whole
/// failure this prevents is content growing an item that the client then
/// draws as a clipped word in a 44 px cell.
#[test]
fn every_item_in_the_content_has_an_icon() {
    let toml = std::fs::read_to_string("../../content/items.toml").expect("content/items.toml");
    let declared: std::collections::BTreeSet<&str> =
        client::ui::icons::STEMS.iter().copied().collect();

    let mut missing = Vec::new();
    for line in toml.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("name = \"") else {
            continue;
        };
        let Some(name) = rest.strip_suffix('"') else {
            continue;
        };
        let stem = client::ui::icons::stem(name);
        if !declared.contains(stem.as_str()) {
            missing.push(format!("{name} -> {stem}"));
        }
    }
    assert!(
        missing.is_empty(),
        "content items with no icon (bake them into assets/icons and add the \
         stem to icons::STEMS):\n{}",
        missing.join("\n")
    );
}

// ---------------------------------------------------------------------------
// §H · the two items the mouse is modal on must exist
//
// `crate::ui::hold` decides what left and right click mean by normalising the
// held item's DISPLAY NAME, because it is the only IDENTITY on the wire —
// `protocol::ItemCatalog` carries names plus numeric columns (a condition
// ceiling since v46, armor since v52) and no id. That works, and it
// has one failure mode worth a gate: rename the item in `content/items.toml`
// and nothing breaks loudly. `held` simply returns `Other` forever, the ghost
// stops appearing, right-click stops opening the wheel, and left click goes
// back to swinging. Every one of those is a silent revert to the old
// behaviour, which is the worst shape a regression can have.

#[test]
fn the_content_still_names_the_plan_and_the_hammer() {
    let toml = std::fs::read_to_string("../../content/items.toml").expect("content/items.toml");
    let stems: std::collections::BTreeSet<String> = toml
        .lines()
        .filter_map(|l| l.trim().strip_prefix("name = \"")?.strip_suffix('"'))
        .map(client::ui::icons::stem)
        .collect();

    for want in [client::ui::hold::PLAN_STEM, client::ui::hold::HAMMER_STEM] {
        assert!(
            stems.contains(want),
            "no item in the content normalises to `{want}` — `ui::hold` would \
             decide nothing is ever held, and the mouse would silently revert \
             to a swing. Rename the constant with the item, in one commit."
        );
    }
}

// ---------------------------------------------------------------------------
// §I · the 44 px cell's fallback label
//
// A cell with no baked icon prints the item's name (the dark-panel rule: an
// empty cell says nothing). The cell clips, so nothing bleeds over borders —
// but a clip cuts mid-glyph and `Gunpowde` reads as a typo, which is the
// operator-found half of `NOW.md` §0p2 item 3. `cell_abbrev` cuts on purpose
// instead: within budget passes through, over budget is cut with a trailing
// `.` that says the cut was chosen. Pure arithmetic, so it is gated here in
// the code tier rather than trusted behind a window.

#[test]
fn a_name_that_fits_the_cell_is_left_alone() {
    for name in ["Wood", "Stone", "Torch", "#12", "#65535"] {
        assert_eq!(
            craft::cell_abbrev(name, craft::CELL_LINE_CHARS),
            name,
            "a fitting name must pass through untouched"
        );
    }
}

#[test]
fn the_operators_three_names_read_as_abbreviations_not_typos() {
    // The three names the first look found bleeding (`NOW.md` §0p2 item 3).
    // Each cut ends in `.`, so the cell reads as deliberate.
    assert_eq!(craft::cell_abbrev("Gunpowder", 7), "Gunpow.");
    assert_eq!(craft::cell_abbrev("Workbench", 7), "Workbe.");
    assert_eq!(craft::cell_abbrev("Metal Fragments", 7), "Metal Fragme.");
}

#[test]
fn no_emitted_word_exceeds_the_line_budget() {
    // Names off the content's own shape: multi-word, long single words, and
    // the degenerate budgets. Every word of every result fits its line, so
    // the clip never gets to cut mid-glyph. Budget 1 is in the sweep since
    // the guard landed: it used to emit a 2-char `X.`, and the sweep used
    // to start at 2 — the contract and its gate had the same blind spot.
    for name in [
        "Metal Fragments",
        "Low Grade Fuel",
        "Sheet Metal Door",
        "Antidisestablishmentarianism",
        "a",
    ] {
        for budget in [1usize, 2, 4, 7, 12] {
            let out = craft::cell_abbrev(name, budget);
            for word in out.split(' ') {
                assert!(
                    word.chars().count() <= budget,
                    "`{word}` (of `{out}`, budget {budget}) still overflows the line"
                );
            }
        }
    }
}

#[test]
fn a_one_character_budget_keeps_the_glyph_and_drops_the_marker() {
    // No room for `.`: the first glyph alone is the only emission that
    // holds the budget, and it beats a lone `.` that says nothing.
    assert_eq!(craft::cell_abbrev("Gunpowder", 1), "G");
    assert_eq!(craft::cell_abbrev("Metal Fragments", 1), "M F");
    // Chars, not bytes, in the degenerate case too.
    assert_eq!(craft::cell_abbrev("Ébénisterie", 1), "É");
    // A word that fits a budget of one still passes through untouched.
    assert_eq!(craft::cell_abbrev("a", 1), "a");
}

// ---------------------------------------------------------------------------
// §J · the L verb's target — a lock bolts where the SIM says it bolts
//
// Locks-on-boxes landed in the sim (`DOORS.md` §9.8) while the client's `L`
// kept targeting doors alone. The fix is deliberately not a second list: the
// pick carries the archetype the deploy sync named (`Pick::arch`), and
// `keypad::lock_target` asks `sim_core::deploy::lockable` — the predicate
// the sim's own lock verb gates on. So the load-bearing test here is the
// agreement sweep, not the box case: a lockable set restated in the client
// would pass a box test today and drift silently on the next archetype.

use client::ui::interact as pick_mod;
use client::ui::keypad::{lock_target, LockTarget};
use sim_core::deploy::{DeployDef, DeployRec, ARCH_DOOR, ARCH_LOCK};

/// A pick as `resolve` would fill it for a deploy record: address, sync'd
/// archetype, and the wire's lock mirror bit.
fn lock_pick(arch: u8, has_lock: bool) -> pick_mod::Pick {
    pick_mod::Pick {
        arch,
        has_lock,
        cx: 3,
        cz: 4,
        level: 1,
        loc: 2,
        ..Default::default()
    }
}

#[test]
fn the_resolver_hands_l_the_arch_the_sync_named() {
    // One box record, aimed at. `resolve` must stamp the pick with the
    // archetype from the def table — the fact `lock_target` runs on.
    let mut defs = DeployContent::EMPTY;
    defs.defs[0] = DeployDef {
        arch: ARCH_BOX,
        ..DeployDef::INERT
    };
    defs.def_count = 1;
    let recs = [DeployRec {
        cx: 2,
        cz: 2,
        row: 0,
        owner: 1,
        hp: 100,
        has_lock: true,
        locked: true,
        ..DeployRec::default()
    }];
    let cell = 2.0 * sim_core::build::BUILD_CELL_M + sim_core::build::BUILD_CELL_M * 0.5;
    let p = pick_mod::resolve(
        pick_mod::Aim::new(cell, cell - 2.0, 0.0, 1.0),
        &recs,
        &defs,
        1,
        &[],
    );
    assert_eq!(p.verb, pick_mod::Verb::Box);
    assert_eq!(p.arch, ARCH_BOX, "the sync's archetype rides the pick");
    assert!(p.has_lock && p.locked, "the wire's mirror bits ride it too");
    // And the whole chain: this pick opens the keypad at the box's own
    // plane address, exactly as a door's would at its edge.
    assert_eq!(lock_target(&p), LockTarget::Pad(2, 2, 0, 0));
}

#[test]
fn a_box_with_a_lock_opens_the_keypad_where_a_door_does() {
    // Same flow, both archetypes, addresses preserved verbatim — the sim
    // answers refusals at the address the record carries, so the client
    // must not normalize it.
    assert_eq!(
        lock_target(&lock_pick(ARCH_DOOR, true)),
        LockTarget::Pad(3, 4, 1, 2)
    );
    assert_eq!(
        lock_target(&lock_pick(ARCH_BOX, true)),
        LockTarget::Pad(3, 4, 1, 2)
    );
    // Bare lockables prompt for a lock rather than opening an empty pad.
    assert_eq!(lock_target(&lock_pick(ARCH_DOOR, false)), LockTarget::Bare);
    assert_eq!(lock_target(&lock_pick(ARCH_BOX, false)), LockTarget::Bare);
    // A default pick (nothing in reach) offers nothing, lock bit or not.
    assert_eq!(lock_target(&pick_mod::Pick::default()), LockTarget::None);
}

#[test]
fn the_lockable_set_is_the_sims_not_a_second_list() {
    // The agreement sweep, over every archetype the schema could name
    // (`ARCH_LOCK` is the highest today; the headroom past it costs
    // nothing and catches an addition that skips a number). If the sim
    // grows or shrinks `lockable`, this fails HERE rather than shipping a
    // keypad the sim refuses — the mirror property itself is the gate.
    for arch in 0..=(ARCH_LOCK + 8) {
        let opens = lock_target(&lock_pick(arch, true)) == LockTarget::Pad(3, 4, 1, 2);
        assert_eq!(
            opens,
            sim_core::deploy::lockable(arch),
            "arch {arch}: the client and `deploy::lockable` disagree"
        );
        // And nothing bare ever opens a pad, lockable or not.
        assert!(
            !matches!(lock_target(&lock_pick(arch, false)), LockTarget::Pad(..)),
            "arch {arch}: an empty pad opened with no lock bolted on"
        );
    }
}

/// Hearth lock v0: a bare hearth offers the crew's join; one with a lock
/// bolted on names its keypad in that key's place, because there the code
/// IS the join. `K` stays the leave either way, and the keypad address is
/// the hearth's own plane — the sweep above already proves `lock_target`
/// agrees with `deploy::lockable` for every archetype, the hearth included.
#[test]
fn a_hearth_prompt_trades_join_for_its_keypad_once_a_lock_is_on() {
    let mut p = pick_mod::Pick {
        verb: pick_mod::Verb::Hearth,
        arch: sim_core::deploy::ARCH_HEARTH,
        ..Default::default()
    };
    let bare = p.prompt(&protocol::ItemCatalog::EMPTY);
    assert!(
        bare.contains("[L] JOIN CREW")
            && bare.contains("[K] LEAVE")
            && bare.contains("[SHIFT+K] CLEAR CREW"),
        "{bare}"
    );
    assert_eq!(lock_target(&p), LockTarget::Bare);
    p.has_lock = true;
    let locked = p.prompt(&protocol::ItemCatalog::EMPTY);
    assert!(
        locked.contains("[L] KEYPAD") && locked.contains("[K] LEAVE"),
        "{locked}"
    );
    assert!(
        !locked.contains("JOIN"),
        "the pad is the join now: {locked}"
    );
    assert!(matches!(lock_target(&p), LockTarget::Pad(..)));
}

#[test]
fn a_box_prompt_advertises_its_keypad_like_a_door() {
    let mut p = pick_mod::Pick {
        verb: pick_mod::Verb::Box,
        arch: ARCH_BOX,
        ..Default::default()
    };
    // Bare: the verb alone — no keypad to name (lock v1's door rule).
    assert_eq!(p.prompt(&protocol::ItemCatalog::EMPTY), "[E] OPEN BOX");
    // Bolted but not armed: the keypad is named, LOCKED is not claimed.
    p.has_lock = true;
    assert!(
        p.prompt(&protocol::ItemCatalog::EMPTY)
            .contains("[L] KEYPAD"),
        "{}",
        p.prompt(&protocol::ItemCatalog::EMPTY)
    );
    assert!(
        !p.prompt(&protocol::ItemCatalog::EMPTY).contains("LOCKED"),
        "an unarmed lock is not a locked box: {}",
        p.prompt(&protocol::ItemCatalog::EMPTY)
    );
    // Armed: both, and `E` still offers the open — whether it succeeds is
    // the sim's verdict, not the prompt's.
    p.locked = true;
    assert!(
        p.prompt(&protocol::ItemCatalog::EMPTY).contains("LOCKED"),
        "{}",
        p.prompt(&protocol::ItemCatalog::EMPTY)
    );
    assert!(
        p.prompt(&protocol::ItemCatalog::EMPTY)
            .contains("[L] KEYPAD"),
        "{}",
        p.prompt(&protocol::ItemCatalog::EMPTY)
    );
    assert!(
        p.prompt(&protocol::ItemCatalog::EMPTY)
            .starts_with("[E] OPEN BOX"),
        "{}",
        p.prompt(&protocol::ItemCatalog::EMPTY)
    );
}

#[test]
fn a_cut_is_marked_and_a_multibyte_name_is_cut_on_chars_not_bytes() {
    let out = craft::cell_abbrev("Gunpowder", 7);
    assert!(out.ends_with('.'), "a cut word must end in `.`");
    // chars, not bytes: a name with multibyte glyphs must not split one.
    let out = craft::cell_abbrev("Ébénisterie", 7);
    assert_eq!(out, "Ébénis.");
}

// ---------------------------------------------------------------------------
// §K · the hammer's wheel — live verbs, firing on release
//
// The second radial (`NOW.md` §0p2 item 1). What is gated here is what could
// be silently wrong: the segment set (a missing verb is a mechanic no wheel
// reaches), the pick arithmetic
// (§D's, at this ring's own count), and `hammer::act` — the store filters
// that keep a release named PICK UP from felling a wall, since pick-up and
// demolish are ONE wire verb split by the store bit (`ACT_DEMOLISH`), which
// is exactly the positional-payload class `CLAUDE.md` warns about.

use client::ui::hammer::{self, Act, Verb as HVerb};
use client::ui::structure::{Store, Target};
use sim_core::build::PieceDef;
use sim_core::limits::MAX_PIECE_COSTS;

/// A wood→stone→metal ladder, one shape — enough for the rung question.
fn hammer_piece_defs() -> (BuildContent, u16) {
    let mut c = BuildContent::EMPTY;
    for (i, material) in [MAT_WOOD, MAT_STONE, MAT_METAL].into_iter().enumerate() {
        c.pieces[i] = PieceDef {
            shape: SHAPE_WALL,
            material,
            hp: 500,
            n_costs: 0,
            costs: [(0, 0); MAX_PIECE_COSTS],
        };
    }
    c.piece_count = 3;
    (c, 3)
}

/// A target stated in hp, banded the way the SERVER bands it — and since
/// wire v102 carrying that hp too, as the record does.
///
/// The signature deliberately did not change with wire v44: these cases mean
/// "half a wall" and "an intact wall", and saying that in bands would be
/// restating `damage_band`'s arithmetic in the test that depends on it.
/// Running the real function here is also the only place the client side
/// exercises it against the hp values the content actually ships.
fn target(store: Store, row: u8, hp: u16, hp_max: u16) -> Target {
    Target {
        store,
        cx: 7,
        cz: 9,
        level: 1,
        loc: 2,
        row,
        dmg: sim_core::build::damage_band(hp, hp_max),
        hp,
        hp_max,
        side: None,
    }
}

#[test]
fn the_ring_has_each_live_verb_once_including_rotate() {
    assert_eq!(hammer::VERBS.len(), 7);
    for v in [
        HVerb::Grade(MAT_WOOD),
        HVerb::Grade(MAT_STONE),
        HVerb::Grade(MAT_METAL),
        HVerb::Repair,
        HVerb::Demolish,
        HVerb::PickUp,
        HVerb::Rotate,
    ] {
        assert_eq!(
            hammer::VERBS.iter().filter(|w| **w == v).count(),
            1,
            "{v:?} must appear exactly once"
        );
        assert!(
            !hammer::label(v).is_empty(),
            "a blank wedge is the dark-panel defect"
        );
        assert!(!hammer::blurb(v).is_empty());
    }
    // A slip off a grade must not take the wall down.
    let n = hammer::VERBS.len();
    let down = hammer::VERBS
        .iter()
        .position(|v| *v == HVerb::Demolish)
        .unwrap();
    for i in [(down + 1) % n, (down + n - 1) % n] {
        assert!(!matches!(hammer::VERBS[i], HVerb::Grade(_)));
    }
}

#[test]
fn the_hammer_pick_tracks_every_drawn_verb() {
    let r = Rings::default();
    // Dead centre and past the rim release without firing.
    assert_eq!(hammer::pick(0.0, 0.0, r), None);
    assert_eq!(hammer::pick(0.0, r.dead - 1.0, r), None);
    assert_eq!(hammer::pick(0.0, r.rim + 1.0, r), None);
    // Every segment's drawn centre must select the same verb.
    let mid = (r.dead + r.rim) * 0.5;
    for i in 0..hammer::VERBS.len() {
        let a = build::segment_angle(i, hammer::VERBS.len());
        assert_eq!(hammer::pick(a.sin() * mid, a.cos() * mid, r), Some(i));
    }
}

#[test]
fn each_verb_acts_only_through_its_own_store() {
    let (defs, have) = hammer_piece_defs();
    let piece = target(Store::Piece, 0, 250, 500);
    let deploy = target(Store::Deploy, 0, 250, 500);

    // Demolish fells a PIECE (deploy bit false) and refuses a deployable —
    // the same four numbers with the bit flipped would silently pick the
    // box up instead, which is the whole reason the filter exists.
    assert_eq!(
        hammer::act(HVerb::Demolish, Some(&piece), &defs, have),
        Act::Demolish {
            deploy: false,
            cx: 7,
            cz: 9,
            level: 1,
            loc: 2
        }
    );
    assert!(matches!(
        hammer::act(HVerb::Demolish, Some(&deploy), &defs, have),
        Act::Say(_)
    ));

    // Pick-up lifts a DEPLOYABLE (deploy bit true) and refuses a piece.
    assert_eq!(
        hammer::act(HVerb::PickUp, Some(&deploy), &defs, have),
        Act::Demolish {
            deploy: true,
            cx: 7,
            cz: 9,
            level: 1,
            loc: 2
        }
    );
    assert!(matches!(
        hammer::act(HVerb::PickUp, Some(&piece), &defs, have),
        Act::Say(_)
    ));

    // Repair addresses both stores, and the bit follows the store.
    assert_eq!(
        hammer::act(HVerb::Repair, Some(&piece), &defs, have),
        Act::Repair {
            deploy: false,
            cx: 7,
            cz: 9,
            level: 1,
            loc: 2
        }
    );
    assert_eq!(
        hammer::act(HVerb::Repair, Some(&deploy), &defs, have),
        Act::Repair {
            deploy: true,
            cx: 7,
            cz: 9,
            level: 1,
            loc: 2
        }
    );
}

#[test]
fn a_grade_wedge_sends_its_own_grade_from_any_lower_one() {
    let (mut defs, _) = hammer_piece_defs();
    defs.pieces[3] = PieceDef {
        material: MAT_TWIG,
        ..defs.pieces[0]
    };
    // A shape with no metal row.
    defs.pieces[4] = PieceDef {
        shape: SHAPE_FOUNDATION,
        ..defs.pieces[0]
    };
    defs.piece_count = 5;
    let act = |m, store, row, have| {
        hammer::act(
            HVerb::Grade(m),
            Some(&target(store, row, 500, 500)),
            &defs,
            have,
        )
    };
    let up = |material| Act::Upgrade {
        cx: 7,
        cz: 9,
        level: 1,
        loc: 2,
        material,
    };
    // Twig goes straight to any grade, and a grade is one upgrade.
    for m in [MAT_WOOD, MAT_STONE, MAT_METAL] {
        assert_eq!(act(m, Store::Piece, 3, 5), up(m));
    }
    assert_eq!(act(MAT_METAL, Store::Piece, 0, 5), up(MAT_METAL));
    // Sideways and down say why, and send nothing.
    for m in [MAT_WOOD, MAT_STONE] {
        assert_eq!(
            act(m, Store::Piece, 1, 5),
            Act::Say("already that grade or better")
        );
    }
    assert_eq!(
        act(MAT_METAL, Store::Piece, 4, 5),
        Act::Say("no such grade for this piece")
    );
    // The metal row is still on its way.
    assert_eq!(
        act(MAT_METAL, Store::Piece, 0, 2),
        Act::Say("waiting for building details")
    );
    // A deployable has no ladder — `upgrade_near`'s own sentence.
    assert_eq!(
        act(MAT_METAL, Store::Deploy, 0, 5),
        Act::Say("that is not a building piece")
    );
}

#[test]
fn rotate_sends_the_exact_stair_or_edge_address_and_refuses_other_targets() {
    let (mut defs, have) = hammer_piece_defs();
    let piece = target(Store::Piece, 0, 500, 500);
    for shape in [
        SHAPE_WALL,
        sim_core::build::SHAPE_DOORWAY,
        sim_core::build::SHAPE_WINDOW,
        sim_core::build::SHAPE_FRAME,
        sim_core::build::SHAPE_STAIRS,
    ] {
        defs.pieces[0].shape = shape;
        for loc in [
            sim_core::build::LOC_EDGE_XLO,
            sim_core::build::LOC_EDGE_ZLO,
            sim_core::build::LOC_DIAG_A,
            sim_core::build::LOC_DIAG_B,
            sim_core::build::LOC_RISER_XLO,
        ] {
            let aimed = Target { loc, ..piece };
            assert_eq!(
                hammer::act(HVerb::Rotate, Some(&aimed), &defs, have),
                Act::Rotate {
                    cx: 7,
                    cz: 9,
                    level: 1,
                    loc
                }
            );
        }
    }
    defs.pieces[0].shape = SHAPE_FOUNDATION;
    assert!(matches!(
        hammer::act(HVerb::Rotate, Some(&piece), &defs, have),
        Act::Say(_)
    ));
    defs.pieces[0].shape = SHAPE_WALL;
    assert!(matches!(
        hammer::act(HVerb::Rotate, Some(&piece), &defs, 0),
        Act::Say(_)
    ));
    assert!(matches!(
        hammer::act(
            HVerb::Rotate,
            Some(&Target {
                store: Store::Deploy,
                ..piece
            }),
            &defs,
            have
        ),
        Act::Say(_)
    ));
}

/// `U` repeats a grade the wheel really bought. A refused wedge used to be
/// remembered too, and every press of `U` after it asked for stone.
#[test]
fn u_remembers_only_a_grade_the_wheel_bought_and_names_what_is_short() {
    let (mut defs, _) = hammer_piece_defs();
    defs.pieces[1].n_costs = 1;
    defs.pieces[1].costs = [(2, 1300), (0, 0)];
    let wood = target(Store::Piece, 0, 500, 500);
    let stone = target(Store::Piece, 1, 500, 500);
    let holding = |count| {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        inv[0] = ItemStack {
            item: 2,
            count,
            ..ItemStack::default()
        };
        inv
    };
    let grade = HVerb::Grade(MAT_STONE);
    let picked = |v, near, n| hammer::picked(v, near, &defs, 3, &holding(n));
    assert_eq!(picked(grade, Some(&wood), 1300), Some(MAT_STONE));
    assert_eq!(picked(grade, Some(&wood), 1299), None, "a dimmed wedge");
    assert_eq!(picked(grade, None, 1300), None, "no wall in reach");
    assert_eq!(picked(grade, Some(&stone), 1300), None, "already stone");
    assert_eq!(picked(HVerb::Rotate, Some(&wood), 1300), None);

    let short = |n| {
        let c = protocol::ItemCatalog::EMPTY;
        hammer::short_of(&wood, &defs, 3, MAT_STONE, &c, &holding(n))
    };
    let why = short(40).expect("short of it");
    assert!(
        why.starts_with("Stone takes 1,300 #2, you have 40"),
        "{why}"
    );
    assert_eq!(short(1300), None);
}

#[test]
fn hammer_upgrade_quote_uses_the_received_matching_shape_and_inventory() {
    let (mut defs, _) = hammer_piece_defs();
    let piece = target(Store::Piece, 0, 500, 500);
    // A different shape sits at the expected rung's old index. The actual
    // wall price is later in the table, so index arithmetic would lie.
    defs.pieces[3] = PieceDef {
        n_costs: 1,
        costs: [(2, 37), (0, 0)],
        ..defs.pieces[1]
    };
    defs.pieces[1].shape = SHAPE_FOUNDATION;
    defs.piece_count = 4;
    assert_eq!(hammer::upgrade_row(&piece, &defs, 3, MAT_STONE), None);
    assert_eq!(hammer::upgrade_row(&piece, &defs, 4, MAT_STONE), Some(3));
    let mut inv = [ItemStack::default(); INV_SLOTS];
    inv[0] = ItemStack {
        item: 2,
        count: 30,
        ..ItemStack::default()
    };
    let (quote, n) = build::costs(
        &defs,
        hammer::upgrade_row(&piece, &defs, 4, MAT_STONE).unwrap(),
        &inv,
    );
    assert_eq!(n, 1);
    assert_eq!((quote[0].item, quote[0].units, quote[0].have), (2, 37, 30));
    assert!(quote[0].short());
    assert_eq!(
        hammer::target_name(
            Some(&piece),
            &defs,
            4,
            &DeployContent::EMPTY,
            0,
            &protocol::ItemCatalog::EMPTY
        ),
        "Wood Wall"
    );
    assert_eq!(
        hammer::target_name(
            None,
            &defs,
            4,
            &DeployContent::EMPTY,
            0,
            &protocol::ItemCatalog::EMPTY
        ),
        "Nothing in reach"
    );
}

/// The repair is quoted exactly (wire v102): the target's own rows, pro rata
/// to the hp it is missing, at the table's percent — `build::repair_quote`,
/// which is what `build::repair` charges — for a wall and for a door. It
/// waits rather than guessing while the row, the percent or the hp is not
/// known, and an intact piece quotes nothing rather than waiting.
#[test]
fn hammer_repair_quote_is_the_bill_for_either_store() {
    let (mut defs, have) = hammer_piece_defs();
    defs.pieces[0].n_costs = 2;
    defs.pieces[0].costs = [(2, 300), (5, 7)];
    defs.repair_pct = 50;
    let mut inv = [ItemStack::default(); INV_SLOTS];
    inv[0] = ItemStack {
        item: 2,
        count: 40,
        ..ItemStack::default()
    };
    let none = DeployContent::EMPTY;
    // 200 of 500 hp missing at 50 %: 300 × 2/5 × ½ = 60, more than the 40
    // held; 7 × 2/5 × ½ = 1.4, charged as 2.
    let wall = target(Store::Piece, 0, 300, 500);
    let (rows, n) = hammer::repair_rows(&wall, &defs, have, &none, 0, &inv).unwrap();
    assert_eq!(n, 2);
    assert_eq!((rows[0].item, rows[0].units, rows[0].have), (2, 60, 40));
    assert!(rows[0].short());
    assert_eq!((rows[1].item, rows[1].units, rows[1].have), (5, 2, 0));

    // A door prices off the deploy table's rows, at the piece table's
    // percent (there is one percent, `BuildContent::repair_pct`).
    let mut dc = DeployContent::EMPTY;
    dc.def_count = 1;
    dc.defs[0].hp = 200;
    dc.defs[0].n_costs = 1;
    dc.defs[0].costs[0] = (2, 20);
    let door = target(Store::Deploy, 0, 50, 200);
    let (rows, n) = hammer::repair_rows(&door, &defs, have, &dc, 1, &inv).unwrap();
    // 150 of 200 missing: 20 × ¾ × ½ = 7.5, charged as 8.
    assert_eq!((n, rows[0].item, rows[0].units), (1, 2, 8));

    // Nothing to name yet: an undripped row, an unknown percent or hp.
    assert!(hammer::repair_rows(&wall, &defs, 0, &none, 0, &inv).is_none());
    assert!(hammer::repair_rows(&door, &defs, have, &dc, 0, &inv).is_none());
    let mut unbaked = defs;
    unbaked.repair_pct = 0;
    assert!(hammer::repair_rows(&wall, &unbaked, have, &none, 0, &inv).is_none());
    let unknown = Target { hp: 0, ..wall };
    assert!(hammer::repair_rows(&unknown, &defs, have, &none, 0, &inv).is_none());
    // Intact: an answer (no rows), not a wait.
    let intact = target(Store::Piece, 0, 500, 500);
    assert_eq!(
        hammer::repair_rows(&intact, &defs, have, &none, 0, &inv).map(|(_, n)| n),
        Some(0)
    );
}

/// The headline says what the quote is: a floor. Decay lowers the store's hp
/// with no event, so the mirror can stand above it and the server's bill can
/// only be these rows or more (`build::repair_quote` never falls as the hp
/// missing grows) — "costs at least", never an exact price the server may
/// raise. It waits while the rows do, and a row with no price says so.
#[test]
fn hammer_repair_line_names_the_quote_as_a_floor() {
    let wall = target(Store::Piece, 0, 300, 500);
    assert_eq!(
        hammer::repair_line(Some(&wall), Some(2)),
        "Restores 200+ HP to 500 · costs at least"
    );
    assert_eq!(
        hammer::repair_line(Some(&wall), None),
        "Waiting for repair details"
    );
    assert_eq!(
        hammer::repair_line(None, None),
        "Waiting for repair details"
    );
    assert_eq!(
        hammer::repair_line(Some(&wall), Some(0)),
        "cannot be repaired"
    );
}

#[test]
fn refusals_before_the_round_trip_match_the_key_paths() {
    let (defs, have) = hammer_piece_defs();
    // Nothing in reach: every verb says so instead of sending.
    for v in hammer::VERBS {
        assert!(
            matches!(hammer::act(v, None, &defs, have), Act::Say(_)),
            "{v:?} with no target must refuse, not send"
        );
    }
    // An intact piece has nothing to mend — `repair_near`'s guard.
    assert_eq!(
        hammer::act(
            HVerb::Repair,
            Some(&target(Store::Piece, 0, 500, 500)),
            &defs,
            have
        ),
        Act::Say("not damaged")
    );
    // An undripped row (max 0) sends and lets the sim answer, because the
    // client does not know the maximum — also `repair_near`'s rule.
    assert!(matches!(
        hammer::act(
            HVerb::Repair,
            Some(&target(Store::Piece, 0, 100, 0)),
            &defs,
            have
        ),
        Act::Repair { .. }
    ));
}

// ---------------------------------------------------------------------------
// §L · the front door — the splash's handoff, and the browser's filters
//
// Two screens' arithmetic, both of it new, and both of it the kind that has
// no natural symptom.
//
// The splash's is one bit wide and decides which screen a launch opens on. It
// used to be a branch in `main` before any window existed, where the only way
// to check it was to launch the game two ways and watch. Get it wrong in the
// `chosen` direction and a launcher join asks the player to pick a shard they
// already picked; get it wrong the other way and a bare `gates` connects to
// whatever default address was compiled in, with no menu ever shown.
//
// The browser's is worse, because every one of its failures LOOKS like data.
// A sort that puts unknown counts first reads as a shard with nobody on it
// being the busiest. A filter that hides the Direct row reads as a fetch
// failure. A favourite keyed on an empty id lights up several rows at once.
// None of those crash, none of them warn, and all of them are a screenshot
// away from looking correct.

use client::ui::boot::{Boot, Next};
// `Cat` is aliased because `ui::craft` has one too and this file already
// imports it — two rails, two vocabularies, one module namespace.
use client::ui::servers::{self, Cat as SCat, Favourites, Filter, Listing, MAX_FAVOURITES};
use client::ui::MAX_QUERY_CHARS;

#[test]
fn only_hosts_under_the_official_domain_are_official() {
    for addr in [
        "game.elopros.com:61234",
        "GAME.Elopros.com:61234",
        "game.elopros.com.:61234",
        "elopros.com:4433",
        "eu.game.elopros.com:4433",
    ] {
        assert!(servers::is_official_addr(addr), "{addr}");
    }
    for addr in [
        "evilelopros.com:61234",
        "elopros.com.evil.net:61234",
        "evil.example/.elopros.com:61234",
        "evil.example:4433/.elopros.com:1",
        ".elopros.com:61234",
        "game.elopros.com",
        "127.0.0.1:4433",
        "[::1]:4433",
        "",
    ] {
        assert!(!servers::is_official_addr(addr), "{addr}");
    }
}

fn shard(name: &str, players: Option<u32>) -> Listing {
    Listing {
        id: format!("id-{name}"),
        name: name.to_string(),
        addr: format!("{name}.example:4433"),
        map: None,
        players,
        max_players: Some(100),
        ping_ms: Some(20),
        ping_samples: [None; servers::PING_SAMPLES],
        status_url: None,
        alt_addrs: Vec::new(),
        proto: None,
        next_wipe: None,
        agents: None,
        live: Default::default(),
        direct: false,
    }
}

/// The details pane says what the shard's status said, and nothing it did
/// not: no progression line before a status names an act.
#[test]
fn server_details_show_what_the_status_said() {
    let mut row = shard("eu", None);
    let labels = |r: &Listing| -> Vec<&'static str> {
        r.details(1_000_000).into_iter().map(|(k, _)| k).collect()
    };
    assert_eq!(labels(&row), ["ADDRESS", "PLAYERS", "VERSION"]);
    let st = client::shardlist::parse_status(
        br#"{"players":5,"agents":2,"spectators":1,"max_players":100,"tick":324000,
             "next_wipe":1172800,"wipe":3,"act":2,"works_lit":9,"works_total":4}"#,
    )
    .unwrap();
    assert!(row.apply_status(&st));
    let d = row.details(1_000_000);
    let get = |k: &str| d.iter().find(|(l, _)| *l == k).map(|(_, v)| v.as_str());
    assert_eq!(get("PLAYERS"), Some("3 people, 2 agents"));
    assert_eq!(get("WATCHING"), Some("1"));
    assert_eq!(get("WIPE"), Some("wipe 3 · wipes in 2d"));
    assert_eq!(
        get("ISLAND"),
        Some("ACT II · POWER · 4 of 4 works lit"),
        "lit is clamped to the works there are"
    );
    assert_eq!(get("WORLD AGE"), Some("3 h played"));
    // The tick moves every poll; the pane only redraws when the hour does.
    let later = client::shardlist::parse_status(
        br#"{"players":5,"agents":2,"spectators":1,"max_players":100,"tick":324030,
             "next_wipe":1172800,"wipe":3,"act":2,"works_lit":9,"works_total":4}"#,
    )
    .unwrap();
    assert!(!row.apply_status(&later));
}

/// The Direct row plus three shards at three populations.
fn listing() -> Vec<Listing> {
    vec![
        Listing::direct("127.0.0.1:4433"),
        shard("quiet", Some(0)),
        shard("busy", Some(90)),
        shard("full", Some(100)),
        shard("unknown", None),
    ]
}

fn names(rows: &[Listing], picked: &[usize]) -> Vec<String> {
    picked.iter().map(|i| rows[*i].name.clone()).collect()
}

// ---- the splash ----------------------------------------------------------

#[test]
fn the_splash_lifts_on_both_waits_and_not_on_either() {
    // The asset server and the launcher socket know nothing about each other
    // and finish in either order, which is why this is an `&&` and not a
    // sequence — and why both orders are driven here.
    for (first, second) in [(true, false), (false, true)] {
        let mut b = Boot::new(false);
        b.warm = first;
        b.greeted = second;
        assert!(b.next().is_none(), "one wait answered is not ready");
        assert_eq!(b.fraction(), 0.5, "and the bar says exactly that");
    }
    let mut b = Boot::new(false);
    b.warm = true;
    b.greeted = true;
    assert_eq!(b.fraction(), 1.0);
    assert_eq!(b.next(), Some(Next::Menu));
}

#[test]
fn a_launcher_join_is_never_asked_to_choose_twice() {
    // `chosen` is `args::server_given`: the launcher's Servers window already
    // picked, so the splash hands to the connect screen and the menu is never
    // drawn. The inverse matters just as much — a bare `gates` must NOT
    // connect to its default address without ever showing a list.
    let ready = |chosen| {
        let mut b = Boot::new(chosen);
        b.warm = true;
        b.greeted = true;
        b
    };
    assert_eq!(ready(true).next(), Some(Next::Connect));
    assert_eq!(ready(false).next(), Some(Next::Menu));
    // And the bit does not leak into readiness: a chosen start still waits.
    assert!(Boot::new(true).next().is_none());
}

#[test]
fn the_splash_names_the_wait_it_is_actually_in() {
    // A stage that reports nothing is a stage nobody can diagnose from a
    // screenshot — `Progress::line`'s rule, one screen earlier. The four
    // states must be four distinct sentences.
    let line = |warm, greeted| {
        Boot {
            warm,
            greeted,
            chosen: false,
        }
        .line()
    };
    let all = [
        line(false, false),
        line(false, true),
        line(true, false),
        line(true, true),
    ];
    for (i, a) in all.iter().enumerate() {
        for b in all.iter().skip(i + 1) {
            assert_ne!(a, b, "two boot stages say the same thing");
        }
    }
}

// ---- the browser ---------------------------------------------------------

#[test]
fn the_list_is_sorted_busy_first_with_unknown_last() {
    // The reference's own order (its list reads 145, 110, 101, 54, …) and the
    // question the screen answers: where is there a game happening. The
    // failure this pins is `Option`'s natural ordering, which puts `None`
    // FIRST — a shard nobody could poll would head the list as if it were the
    // busiest thing on it.
    let rows = listing();
    let shown = servers::visible(&rows, &Filter::default(), &Favourites::default(), &[]);
    assert_eq!(
        names(&rows, &shown),
        ["Direct", "full", "busy", "quiet", "unknown"],
        "busy first, unknown last, Direct pinned above all of it"
    );
}

#[test]
fn the_direct_row_survives_every_filter_except_the_search_box() {
    // The invariant the intro screen has carried since it existed: a shard
    // list that fails to load must never leave nothing to click. "Hide empty"
    // alone would take the Direct row away, because it has no population —
    // an artefact of it not being a published shard, not a fact about it.
    let rows = listing();
    let favs = Favourites::default();
    for filter in [
        Filter {
            hide_empty: true,
            ..default_filter()
        },
        Filter {
            hide_full: true,
            ..default_filter()
        },
        Filter {
            cat: SCat::Favourites,
            ..default_filter()
        },
    ] {
        let shown = servers::visible(&rows, &filter, &favs, &[]);
        assert_eq!(
            rows[shown[0]].name, "Direct",
            "{filter:?} hid the direct row"
        );
    }

    // The query is the deliberate exception: a row that survived every search
    // reads as a broken search box. The safety net is one keystroke away and
    // `empty_reason` is what says so.
    let typed = Filter {
        query: "busy".into(),
        ..default_filter()
    };
    let shown = servers::visible(&rows, &typed, &favs, &[]);
    assert_eq!(names(&rows, &shown), ["busy"]);
    assert!(servers::empty_reason(&typed, rows.len(), shown.len()).is_none());
}

fn default_filter() -> Filter {
    Filter::default()
}

#[test]
fn empty_and_unknown_are_not_the_same_thing() {
    // The honesty rule `shardlist` states, applied to a filter: a shard that
    // failed its status poll has `None`, not zero, and "hide empty" must not
    // treat the two alike — that would hide every shard the network happened
    // to miss and read as them all being deserted.
    let rows = listing();
    let favs = Favourites::default();
    let shown = servers::visible(
        &rows,
        &Filter {
            hide_empty: true,
            ..Filter::default()
        },
        &favs,
        &[],
    );
    assert_eq!(names(&rows, &shown), ["Direct", "full", "busy", "unknown"]);

    let shown = servers::visible(
        &rows,
        &Filter {
            hide_full: true,
            ..Filter::default()
        },
        &favs,
        &[],
    );
    assert_eq!(names(&rows, &shown), ["Direct", "busy", "quiet", "unknown"]);
}

#[test]
fn a_search_reads_only_what_the_row_prints() {
    // A search that matched on a hidden field would hide rows on evidence the
    // player cannot see. Name, address and map — the three things drawn.
    let mut rows = listing();
    rows[2].map = Some("island 20260731".into());
    let favs = Favourites::default();
    let hits = |q: &str| {
        let f = Filter {
            query: q.into(),
            ..Filter::default()
        };
        names(&rows, &servers::visible(&rows, &f, &favs, &[]))
    };
    assert_eq!(hits("BUSY"), ["busy"], "case-insensitive");
    assert_eq!(hits("island"), ["busy"], "the map is searched");
    assert_eq!(hits("example:4433").len(), 4, "the address is searched");
    assert!(hits("nothing-here").is_empty());
}

#[test]
fn a_star_binds_to_a_row_and_survives_a_round_trip() {
    let rows = listing();
    let mut favs = Favourites::default();
    assert!(favs.toggle(&rows[2].id));
    assert!(favs.has("id-busy") && !favs.has("id-quiet"));

    // The category is a filter like any other, and the Direct row is still
    // exempt from it.
    let f = Filter {
        cat: SCat::Favourites,
        ..Filter::default()
    };
    assert_eq!(
        names(&rows, &servers::visible(&rows, &f, &favs, &[])),
        ["Direct", "busy"]
    );
    // The rail counts the whole list, never the filtered one: a tab that read
    // `0` beside the thing you have to click to see anything is the opposite
    // of what a count on a tab is for.
    assert_eq!(servers::counts(&rows, &favs, &[]), [5, 1, 0]);

    // Off the disk and back, which is the shape `config::parse` hands over.
    let round = Favourites::from_disk(favs.ids().to_vec());
    assert_eq!(round, favs);
    // Un-starring sticks, including down to empty — the case that needs the
    // writer to emit `favourites = ""` rather than omit the key.
    assert!(favs.toggle("id-busy"));
    assert!(favs.is_empty());
}

#[test]
fn the_friends_rail_keeps_the_rows_a_friend_is_on() {
    // `friends::shard_ids` names row ids; the rail keeps exactly those rows,
    // the Direct row stays as it does under every category, and a friend on a
    // shard this list does not carry lights nothing.
    let rows = listing();
    let favs = Favourites::default();
    let ids = vec!["id-quiet".to_string(), "not-listed".to_string()];
    let f = Filter {
        cat: SCat::Friends,
        ..Filter::default()
    };
    assert_eq!(
        names(&rows, &servers::visible(&rows, &f, &favs, &ids)),
        ["Direct", "quiet"]
    );
    assert_eq!(servers::counts(&rows, &favs, &ids), [5, 0, 1]);
    // Nobody on a listed shard: the pane says where to look instead.
    let only_direct = servers::visible(&rows[1..], &f, &favs, &[]);
    assert!(only_direct.is_empty());
    assert!(servers::empty_reason(&f, 4, 0).unwrap().contains("FRIENDS"));
    assert_eq!(servers::friends_here(0), None);
    assert_eq!(servers::friends_here(1).as_deref(), Some("1 friend here"));
    assert_eq!(servers::friends_here(3).as_deref(), Some("3 friends here"));
}

#[test]
fn an_agents_only_shard_says_watch_before_the_click() {
    let mut row = Listing::from_shard(&shardlist_shard("h:1"));
    assert!(!row.agents_only());
    let st =
        client::shardlist::parse_status(br#"{"players":3,"max_players":100,"agents_only":true}"#)
            .unwrap();
    assert!(row.apply_status(&st), "the mode is drawn, so it redraws");
    assert!(row.agents_only());
    assert!(
        row.sub_line(0).contains(servers::AGENTS_ONLY),
        "{}",
        row.sub_line(0)
    );
    assert!(row
        .details(0)
        .iter()
        .any(|(_, v)| v == servers::AGENTS_ONLY));
    // A poll that leaves it out keeps it; the shard list can say it too.
    row.apply_status(
        &client::shardlist::parse_status(br#"{"players":3,"max_players":100}"#).unwrap(),
    );
    assert!(row.agents_only());
    let mut s = shardlist_shard("h:2");
    s.agents_only = Some(true);
    assert!(Listing::from_shard(&s).agents_only());
}

#[test]
fn a_hand_edited_favourites_list_cannot_reach_a_state_a_click_cannot() {
    // `config::parse` deliberately does no range work (its header says so),
    // so this is where the bound and the deduplication live. A file with a
    // thousand ids, blanks and repeats must load as something the star could
    // have produced.
    let junk: Vec<String> = std::iter::repeat_n("dup".to_string(), 5)
        .chain((0..MAX_FAVOURITES * 2).map(|i| format!("id{i}")))
        .chain(["".to_string(), "".to_string()])
        .collect();
    let favs = Favourites::from_disk(junk);
    assert_eq!(favs.len(), MAX_FAVOURITES);
    assert!(!favs.has(""), "a blank id would light up every unnamed row");
    assert_eq!(
        favs.ids().iter().filter(|k| *k == "dup").count(),
        1,
        "a duplicate would need two clicks to un-star"
    );
}

#[test]
fn a_row_with_no_id_keys_its_star_on_its_address() {
    // The failure this prevents is one star lighting several rows: a document
    // that omits `id` would otherwise give every such row the SAME empty key.
    let mut s = shardlist_shard("a.example:4433");
    s.id = String::new();
    let row = Listing::from_shard(&s);
    assert_eq!(row.id, "a.example:4433");

    let mut favs = Favourites::default();
    favs.toggle(&row.id);
    let mut other = shardlist_shard("b.example:4433");
    other.id = String::new();
    assert!(!favs.has(&Listing::from_shard(&other).id));
}

fn shardlist_shard(addr: &str) -> client::shardlist::Shard {
    client::shardlist::Shard {
        id: "x".into(),
        name: "X".into(),
        addr: addr.into(),
        players: None,
        max_players: None,
        map: None,
        ping_ms: None,
        status_url: None,
        agents_only: None,
        alt_addrs: Vec::new(),
    }
}

#[test]
fn a_poll_rewrites_the_count_and_the_direct_row_takes_none() {
    // Carried over from the row type this replaced, because the property is
    // the one that decides a redraw: the same count twice must not rebuild
    // the screen, and the Direct row has no published count to accept.
    let mut row = Listing::from_shard(&shardlist_shard("h:1"));
    let st = client::shardlist::parse_status(br#"{"players":3,"max_players":100}"#).unwrap();
    assert!(row.apply_status(&st), "the line changed and must redraw");
    assert_eq!(row.population(), "3/100");
    assert!(!row.apply_status(&st), "an unchanged line must not redraw");

    let mut direct = Listing::direct("127.0.0.1:4433");
    assert!(!direct.apply_status(&st));
    assert_eq!(direct.population(), "?", "never a count nobody published");
    assert_eq!(direct.ping(), "?");
}

#[test]
fn ping_is_the_least_of_the_last_three_round_trips() {
    let mut row = Listing::from_shard(&shardlist_shard("h:1"));
    assert_eq!(row.ping(), "?", "nothing measured is never a number");
    assert!(row.apply_ping(40), "the first sample is news");
    assert_eq!(row.ping(), "40");
    assert!(row.apply_ping(30));
    assert!(
        !row.apply_ping(90),
        "a spike under a lower sample is not shown"
    );
    assert_eq!(row.ping(), "30");
    assert!(!row.apply_ping(35));
    // 30 is now three samples old and drops out: 90, 35, 50 leave 35.
    assert!(
        row.apply_ping(50),
        "the floor rose once its sample aged out"
    );
    assert_eq!(row.ping(), "35");

    let mut direct = Listing::direct("127.0.0.1:4433");
    assert!(!direct.apply_ping(5), "the Direct row times nothing");
    assert_eq!(direct.ping(), "?");
}

#[test]
fn a_ping_is_timed_only_on_the_games_own_host() {
    let t = servers::ping_target;
    let at = |h: &str, p: u16| Some((h.to_string(), p));
    // The status endpoint on the game's host, the port from the scheme or the
    // url; the game's own port never has to match.
    assert_eq!(
        t(
            "https://game.elopros.com/gates/status.json",
            "game.elopros.com:61234"
        ),
        at("game.elopros.com", 443)
    );
    assert_eq!(
        t("http://Game.Example.:8431/status.json", "game.example:4433"),
        at("game.example", 8431)
    );
    assert_eq!(
        t("http://10.0.0.7/status.json?x=1", "10.0.0.7:4433"),
        at("10.0.0.7", 80)
    );
    // IPv6 literals by value, handed back unbracketed for the resolver.
    assert_eq!(
        t("http://[::1]:8431/status.json", "[0:0::1]:4433"),
        at("::1", 8431)
    );
    // Another machine would time that machine: `?` stays.
    for (url, addr) in [
        ("https://status.example/s.json", "game.example:4433"),
        ("https://game.example.evil/s.json", "game.example:4433"),
        ("http://[::2]:8431/status.json", "[::1]:4433"),
        ("http://127.0.0.1:8431/status.json", "localhost:4433"),
        // Garbage on either side.
        ("ftp://game.example/s.json", "game.example:4433"),
        ("game.example/status.json", "game.example:4433"),
        ("https:///status.json", "game.example:4433"),
        ("http://game.example:99999/s.json", "game.example:4433"),
        ("http://game.example:x/s.json", "game.example:4433"),
        ("http://u@game.example/s.json", "game.example:4433"),
        ("https://game.example/s.json", "game.example/x:4433"),
        ("https://game.example/s.json", ""),
    ] {
        assert_eq!(t(url, addr), None, "{url} against {addr}");
    }
}

#[test]
fn among_equal_counts_the_nearer_shard_goes_first() {
    let mut rows = vec![
        shard("a", Some(5)),
        shard("b", Some(5)),
        shard("c", Some(5)),
    ];
    rows[0].ping_ms = None;
    rows[1].ping_ms = Some(80);
    rows[2].ping_ms = Some(12);
    rows.push(shard("busy", Some(9)));
    rows[3].ping_ms = Some(300);
    let shown = servers::visible(&rows, &Filter::default(), &Favourites::default(), &[]);
    assert_eq!(
        names(&rows, &shown),
        ["busy", "c", "b", "a"],
        "the count first, then the ping, unmeasured last"
    );
}

#[test]
fn a_row_says_its_wire_its_wipe_and_who_is_on_it() {
    let mut row = Listing::from_shard(&shardlist_shard("h:1"));
    // A shard that says none of it is marked with none of it.
    let bare = client::shardlist::parse_status(br#"{"players":3,"max_players":100}"#).unwrap();
    row.apply_status(&bare);
    assert!(!row.needs_update(), "unknown is not a mismatch");
    assert_eq!(row.crowd(), None);
    assert_eq!(row.wipe_in(0), None);
    assert_eq!(row.sub_line(0), "h:1");

    // A newer wire is "update needed"; an older one is the shard catching
    // up, which no update of ours fixes; this build's is neither.
    let doc = |proto: u16| {
        format!(
            r#"{{"players":3,"agents":1,"max_players":100,"proto":{proto},"next_wipe":1000000}}"#
        )
    };
    let other = client::shardlist::parse_status(doc(protocol::PROTO_VER + 1).as_bytes()).unwrap();
    assert!(row.apply_status(&other), "a new wire must redraw");
    assert!(row.needs_update() && !row.server_updating());
    let older = client::shardlist::parse_status(doc(protocol::PROTO_VER - 1).as_bytes()).unwrap();
    row.apply_status(&older);
    assert!(!row.needs_update() && row.server_updating());
    let same = client::shardlist::parse_status(doc(protocol::PROTO_VER).as_bytes()).unwrap();
    row.apply_status(&same);
    assert!(!row.needs_update() && !row.server_updating());

    // People and agents apart, and the total still in the PLAYERS column.
    assert_eq!(row.crowd().as_deref(), Some("2 people, 1 agent"));
    assert_eq!(row.population(), "3/100");

    // The wipe, counted down from now and floored, as the browser page
    // does: `3d` is at least three whole days.
    assert_eq!(
        row.wipe_in(1_000_000 - 3 * 86_400).as_deref(),
        Some("wipes in 3d")
    );
    assert_eq!(
        row.wipe_in(1_000_000 - 4 * 86_400 + 1).as_deref(),
        Some("wipes in 3d")
    );
    assert_eq!(
        row.wipe_in(1_000_000 - 5 * 3_600).as_deref(),
        Some("wipes in 5h")
    );
    assert_eq!(
        row.wipe_in(1_000_000 - 5 * 3_600 + 1).as_deref(),
        Some("wipes in 4h")
    );
    assert_eq!(
        row.wipe_in(1_000_000 - 3_599).as_deref(),
        Some("wipes within the hour")
    );
    assert_eq!(row.wipe_in(1_000_000).as_deref(), Some("wipe due"));
    assert_eq!(
        row.sub_line(1_000_000 - 3 * 86_400),
        "h:1   2 people, 1 agent   wipes in 3d"
    );
    // 0 is "none scheduled", not "wipe due".
    let none = client::shardlist::parse_status(br#"{"players":3,"max_players":100,"next_wipe":0}"#)
        .unwrap();
    row.apply_status(&none);
    assert_eq!(row.wipe_in(0), None);
    // A poll that leaves a field out keeps what the row had.
    assert!(!row.needs_update() && row.crowd().is_some());

    // The Direct row is nobody's published shard and takes none of it.
    let mut direct = Listing::direct("127.0.0.1:4433");
    assert!(!direct.apply_status(&other));
    assert!(!direct.needs_update());
}

#[test]
fn a_typed_query_is_bounded_and_clearable() {
    // Wall 4 applied to a field a player types into — the same cap the craft
    // panel's search box has, and for the same reason.
    let mut f = Filter::default();
    for _ in 0..MAX_QUERY_CHARS * 2 {
        f.push('x');
    }
    assert_eq!(f.query.chars().count(), MAX_QUERY_CHARS);
    assert!(
        !f.push('x'),
        "a full box reports no change and must not redraw"
    );
    assert!(!f.push('\n'), "a control character is not a search term");

    assert!(f.narrowed());
    f.clear();
    assert!(!f.narrowed() && f.query.is_empty() && f.cat == SCat::All);
    assert!(!f.backspace(), "an empty box reports no change");
}

#[test]
fn an_empty_list_says_which_kind_of_empty_it_is() {
    // A player who cannot tell a failed fetch from an over-narrow filter is
    // stuck. The fetch's own status line owns the first; this owns the rest.
    // A fetch that returned nothing: the status line owns that sentence.
    assert_eq!(servers::empty_reason(&Filter::default(), 0, 0), None);
    // Nothing narrowed, so an empty list is not the filter's doing.
    assert_eq!(servers::empty_reason(&Filter::default(), 5, 0), None);
    // ...and a list with rows on it is never described as empty, whatever
    // the filter says. The guard used to live in the one caller.
    let narrowed = Filter {
        query: "zz".into(),
        ..Filter::default()
    };
    assert_eq!(servers::empty_reason(&narrowed, 5, 3), None);
    let starred = Filter {
        cat: SCat::Favourites,
        ..Filter::default()
    };
    assert!(servers::empty_reason(&starred, 5, 0)
        .unwrap()
        .contains("star"));
    let typed = Filter {
        query: "zz".into(),
        ..Filter::default()
    };
    assert!(servers::empty_reason(&typed, 5, 0).unwrap().contains("zz"));
}

/// The claimed address must not depend on which door the client came through.
///
/// This is the regression the boot split introduced and it is exactly the
/// class `CLAUDE.md` warns about: a *field* that is right on one path and
/// silently default on another, with nothing failing. `Connecting::address`
/// was declared, documented, and written by nothing — the pre-window connect
/// passed `args::address()` straight to the session, so every join that went
/// through the menu sent `Address::GUEST` however the player had identified
/// themselves. Moving the launcher join onto that screen would have made a
/// menu-only bug the launcher's bug too, with a successful join either way.
///
/// `render/menu.rs::begin_connect` now resolves it from `Who`, which is one
/// call and covers both provenances. This pins the VALUE half — that the two
/// resolvers agree — and `the_connect_screen_still_claims_an_identity` below
/// pins the CALL SITE half, because the defect was never a wrong value. It
/// was a field nobody assigned.
#[test]
fn a_declared_identity_reaches_the_wire_by_either_route() {
    const ID: &str = "0x1111111111111111111111111111111111111111";
    let args = match client::args::parse(["--identity", ID].iter().map(|s| s.to_string())) {
        client::args::Parsed::Run(a) => *a,
        other => panic!("expected Run, got {other:?}"),
    };
    // The command-line half, which is what the pre-window connect used.
    let from_args = args.address().expect("a well-formed identity parses");
    // The `Who` half, which is what every screen-driven connect uses now.
    let player = client::elo::Player::Declared(ID.to_string());
    let from_who =
        protocol::Address::from_hex(player.address().expect("declared carries one").as_bytes())
            .expect("the same string parses the same way");
    assert_eq!(from_args, from_who, "two doors, two different players");
    assert_ne!(
        from_args,
        protocol::Address::GUEST,
        "an identity that resolves to GUEST is the bug this pins"
    );

    // And no identity is a guest on both halves, rather than a parse failure.
    let bare = match client::args::parse(std::iter::empty()) {
        client::args::Parsed::Run(a) => *a,
        other => panic!("expected Run, got {other:?}"),
    };
    assert_eq!(bare.address().unwrap(), protocol::Address::GUEST);
    assert_eq!(client::elo::Player::Anonymous.address(), None);
}

/// The other half, and a grep — because the defect is a call site.
///
/// The same instrument `tests/sound.rs` uses for the feed drain and §F uses
/// for the face, for the same stated reason: `connecting.address` compiles,
/// passes clippy and joins a shard successfully whether or not anything ever
/// writes it, and the only place a `GUEST` that should have been a player
/// shows up is on a shard's own records. A value test cannot see an
/// assignment that stopped happening; this can.
#[test]
fn the_connect_screen_still_claims_an_identity() {
    let src = std::fs::read_to_string("src/render/menu.rs").expect("readable menu source");
    let start = src
        .find("pub fn begin_connect")
        .expect("begin_connect must exist - it is the one connect the screens make");
    // To the end of the function: the next item at column zero.
    let body = &src[start..];
    let end = body[1..]
        .find("\npub fn ")
        .map(|i| i + 1)
        .unwrap_or(body.len());
    let body = &body[..end];
    assert!(
        body.contains("connecting.address = "),
        "begin_connect no longer sets the address it sends. It compiles, it \
         joins, and every player on this path becomes a guest - which is \
         exactly how the field went unwritten the first time:\n{body}"
    );
    assert!(
        body.contains("who.0.address()"),
        "the address must come from `Who`, which carries BOTH provenances - \
         a declared `--identity` and a launcher-reported one. Reading the \
         flag alone is what left a signed-in player anonymous"
    );
}

// ---------------------------------------------------------------------------
// The crosshair's memo (`NOW.md` §0sp, client half).
//
// `resolve_swing` runs on the crosshair EVERY FRAME — `render/verbs.rs`'s
// `resolve` writes `Swung` per frame so the prompt is there before the click.
// It walks a 3×3 cell window, and `terrain::scatter` is ~60 `noise2` taps a
// cell, so a cold scan is ~540 taps at 60 Hz against the server's once per 38
// ticks for the same nine cells. `gather::swing` had the identical defect and
// fixed it the identical way on 2026-08-11 (a hundred aligned swing cooldowns
// cost 1.9 ms in one `World::tick`); this is that fix on the hotter side.
//
// The three things a memo has to earn, and one gate each:
//   1. it returns what the pure function returns (`the_memo_is_the_function`)
//   2. sharing it across calls changes no pick (`a_shared_cache_picks_the_same`)
//   3. it actually saves the work (`standing_still_costs_nothing_after_the_first`)
// Plus a call-site scan, because a future edit re-opens this by writing
// `scatter(` rather than by changing a value — `tls_callsite.rs`'s reasoning.

use sim_core::terrain::CELLS_PER_SIDE;

/// A slot of the wanted kind whose whole 3×3 window is inside the island, so
/// the resolve count below is exactly nine rather than nine-minus-the-sea.
fn find_interior_slot(seed: u64, want: Occupant) -> Option<(i32, i32, f32, f32, f32)> {
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    for cz in 1..CELLS_PER_SIDE - 1 {
        for cx in 1..CELLS_PER_SIDE - 1 {
            let s = scatter(seed, &table, &haven, cx, cz);
            if s.occupant == want {
                return Some((cx, cz, s.x, s.y, s.z));
            }
        }
    }
    None
}

/// **The memo returns the function's own bits.** `Island::slot` is only sound
/// because `scatter` is pure in `(seed, cell)`; the cache is direct-mapped and
/// evicts silently, so a line that answered for the wrong cell would be a
/// wrong prompt rather than a slow one. Walked over enough cells to force
/// collisions — `SLOT_CACHE_SLOTS` is 1,024 and this visits ~10,000.
#[test]
fn the_memo_is_the_function() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let mut cache = SlotCache::new();
    let mut island = Island {
        doors: 0,
        seed,
        table: &table,
        haven: &haven,
        harvested: &Pristine,
        cache: &mut cache,
    };
    let mut occupied = 0;
    for cz in 40..140 {
        for cx in 40..140 {
            let memo = island.slot(cx, cz);
            let cold = scatter(seed, &table, &haven, cx, cz);
            assert_eq!(
                (memo.occupant, memo.x, memo.y, memo.z, memo.yaw, memo.scale),
                (cold.occupant, cold.x, cold.y, cold.z, cold.yaw, cold.scale),
                "the memo disagreed with `scatter` at cell ({cx},{cz})"
            );
            if memo.occupant != Occupant::None {
                occupied += 1;
            }
        }
    }
    // A walk that found nothing would agree with `scatter` about ten thousand
    // empty cells and prove nothing about a slot's fields.
    assert!(
        occupied > 100,
        "only {occupied} of 10,000 cells held a slot - this walk is not \
         exercising the fields it claims to compare"
    );
    println!("memo agreed with scatter over 10,000 cells, {occupied} occupied");
}

/// **A cache carried across calls picks what a fresh one picks.** This is the
/// defect the shared cache could actually introduce: `ClientCore`'s cache is
/// filled by the predictor's movement step and then read by the crosshair, so
/// its lines are never fresh in the game. A pick that depended on which lines
/// happened to be resident would be a prompt that changed while the world
/// stood still.
#[test]
fn a_shared_cache_picks_the_same() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, sx, sy, sz) = find_slot(seed, Occupant::Tree).expect("seed 7 has a tree");

    // One cache, walked over the whole approach - the game's shape.
    let mut shared = SlotCache::new();
    let mut carried = Vec::new();
    // A second cache, thrown away between calls - the old cold path.
    let mut fresh = Vec::new();

    let mut step = 0;
    while step <= 20 {
        let aim = SwingAim {
            x: sx - 4.0 + step as f32 * 0.4,
            y: sy,
            z: sz,
            yaw: YAW_PLUS_X,
            pitch: LEVEL,
            crouched: false,
        };
        carried.push(resolve_swing(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut shared,
            },
        ));
        let mut once = SlotCache::new();
        fresh.push(resolve_swing(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut once,
            },
        ));
        step += 1;
    }
    assert_eq!(
        carried, fresh,
        "the pick depended on which cache lines were resident"
    );
    // And the walk actually crossed the reach boundary, so the equality above
    // covers a pick appearing rather than twenty-one identical whiffs.
    assert!(
        carried.iter().any(|p| p.occupant != 0) && carried.iter().any(|p| p.occupant == 0),
        "the approach never crossed from whiff to pick: {carried:?}"
    );
}

/// **The saving, as a count.** A cold 3×3 window is nine `scatter` calls; the
/// next frame at the same position is none. A count rather than a duration on
/// purpose — this box is shared and cannot quote a timing (`GOAL.md`), while a
/// resolve count is identical here and on the reference VPS.
#[test]
fn standing_still_costs_nothing_after_the_first() {
    let seed = 7;
    let table = ScatterTable::alpha_default();
    let haven = sim_core::terrain::haven(seed);
    let (_, _, sx, sy, sz) =
        find_interior_slot(seed, Occupant::Tree).expect("seed 7 has an interior tree");
    let aim = SwingAim {
        x: sx - 1.0,
        y: sy,
        z: sz,
        yaw: YAW_PLUS_X,
        pitch: LEVEL,
        crouched: false,
    };
    let mut cache = SlotCache::new();
    assert_eq!(cache.resolves(), 0);

    let first = resolve_swing(
        aim,
        &mut Island {
            doors: 0,
            seed,
            table: &table,
            haven: &haven,
            harvested: &Pristine,
            cache: &mut cache,
        },
    );
    assert_eq!(
        cache.resolves(),
        9,
        "a cold 3x3 window is nine cells - if this is not nine the scan moved \
         and the cost claim below is about a different loop"
    );
    assert_eq!(first.occupant, Occupant::Tree as u8);

    // Sixty more frames of the player not moving: the crosshair re-resolves
    // every one of them and the island is not consulted again.
    let mut frame = 0;
    while frame < 60 {
        let again = resolve_swing(
            aim,
            &mut Island {
                doors: 0,
                seed,
                table: &table,
                haven: &haven,
                harvested: &Pristine,
                cache: &mut cache,
            },
        );
        assert_eq!(again, first, "the pick moved while the player did not");
        frame += 1;
    }
    assert_eq!(
        cache.resolves(),
        9,
        "60 frames standing still cost {} scatter calls - the crosshair is \
         resolving cold again",
        cache.resolves() - 9
    );
    println!("61 frames of crosshair on one node: 9 scatter calls, not 549");
}

/// **And nothing on this path may call `scatter` directly.** The memo is only
/// worth having if every read goes through it, and that is a property of call
/// sites rather than of values — so a source scan is the instrument, the same
/// reasoning as `tests/tls_callsite.rs` and `tests/sound.rs`'s drain gate.
///
/// `render/props.rs` is deliberately NOT listed: the chunk builder resolves 64
/// *distinct* cells once per chunk and never revisits them, so a memo there is
/// pure overhead. This names the two files that read the same cells every
/// frame.
#[test]
fn the_swing_path_reads_the_island_through_the_memo() {
    const SITES: [&str; 2] = ["src/ui/interact.rs", "src/render/verbs.rs"];
    for site in SITES {
        let src = std::fs::read_to_string(site).unwrap_or_else(|e| panic!("{site}: {e}"));
        // Comments may name the call freely - every one of them is *about*
        // this rule. `tls_callsite.rs`'s `code_of`, inlined for two files.
        let code: String = src
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        for needle in ["scatter(", "terrain::scatter"] {
            assert!(
                !code.contains(needle),
                "{site} calls `{needle}` directly. Every read on the swing \
                 path goes through `Island::slot` so it lands in the cache \
                 the predictor already filled - a direct call is ~60 `noise2` \
                 taps, every frame, per cell (`NOW.md` §0sp)."
            );
        }
        assert!(
            code.contains("island.slot(") || code.contains("Island<'_>"),
            "{site} no longer touches the island at all - this gate is \
             watching a ghost, so drop it from SITES in the same commit"
        );
    }
}

// ---------------------------------------------------------------------------
// §M · the tech tree model (tech tree v0) — `ui::techtree`, headless
//
// The panel's arithmetic: node states off the mask and the pockets, tier
// grouping off the same `node_tier` the sim gates with, and the path total
// the reference prints on an item page. The fixture pair is the sim's own —
// `ResearchContent::probe_fixture` (row 0 a root, row 1 requiring it) over
// `CraftContent::probe_fixture` — so the model is tested against exactly
// the tables the gates run.

mod techtree_model {
    use client::ui::techtree::{
        bench_glyph, bench_in_reach, path_total, rows, state_label, tabs, tier_label, NodeState,
    };
    use sim_core::craft::{CraftContent, STATION_WORKBENCH2};
    use sim_core::deploy::{cell_center, DeployContent, DeployRec};
    use sim_core::gather::ItemStack;
    use sim_core::limits::INV_SLOTS;
    use sim_core::research::{ResearchContent, NO_RECIPE, TABLE_RADIUS_M};

    fn inv_with_coin(count: u16) -> [ItemStack; INV_SLOTS] {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        // The fixture's coin is item 3.
        inv[0] = ItemStack {
            item: 3,
            count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        inv
    }

    fn fixture() -> (ResearchContent, CraftContent) {
        (
            ResearchContent::probe_fixture(),
            CraftContent::probe_fixture(),
        )
    }

    /// Every live row is drawn once, tiers ascend, and the four states
    /// come out of (mask, pockets) exactly as the sim would rule them.
    #[test]
    fn states_follow_the_mask_and_the_pockets() {
        let (rc, cc) = fixture();
        let mut out = Vec::new();

        // Broke and knowing nothing: the root is Short, the child Blocked.
        rows(&rc, &cc, &inv_with_coin(0), 0, 1, &mut out);
        assert_eq!(out.len(), 2, "both fixture rows draw");
        let root = out.iter().find(|n| n.recipe == 2).unwrap();
        let child = out.iter().find(|n| n.recipe == 1).unwrap();
        assert_eq!(root.state, NodeState::Short);
        assert_eq!(child.state, NodeState::Blocked, "parent outranks coin");
        assert_eq!(root.requires, NO_RECIPE);
        assert_eq!(child.requires, 2);

        // Funded: the root is Ready, the child still Blocked.
        rows(&rc, &cc, &inv_with_coin(20), 0, 1, &mut out);
        assert_eq!(
            out.iter().find(|n| n.recipe == 2).unwrap().state,
            NodeState::Ready
        );
        assert_eq!(
            out.iter().find(|n| n.recipe == 1).unwrap().state,
            NodeState::Blocked
        );

        // Parent learned: the child opens; the parent reads Known.
        rows(&rc, &cc, &inv_with_coin(20), 1 << 2, 1, &mut out);
        assert_eq!(
            out.iter().find(|n| n.recipe == 2).unwrap().state,
            NodeState::Known
        );
        assert_eq!(
            out.iter().find(|n| n.recipe == 1).unwrap().state,
            NodeState::Ready
        );

        // And every node on the tab is the tab's tier.
        assert!(out.iter().all(|n| n.tier == 1), "a tab draws one tier");
    }

    /// **A tab draws its own tier and nothing else** (operator, 2026-09-22:
    /// the bench's own tree, lower tiers as tabs). The fixture's root is
    /// re-gated to the second rung, so tier 1 holds only the child and
    /// tier 2 only the root — and the child, whose parent is now in another
    /// tab, still reads Blocked, because the sim still asks for that parent.
    #[test]
    fn a_tab_draws_its_own_tier_and_nothing_else() {
        let (rc, mut cc) = fixture();
        cc.recipes[2].station = STATION_WORKBENCH2;
        let mut out = Vec::new();

        rows(&rc, &cc, &inv_with_coin(20), 0, 1, &mut out);
        assert_eq!(out.len(), 1, "tier 1 holds the child alone");
        assert_eq!(out[0].recipe, 1);
        assert_eq!(out[0].state, NodeState::Blocked, "its parent is unlearned");

        rows(&rc, &cc, &inv_with_coin(20), 0, 2, &mut out);
        assert_eq!(out.len(), 1, "tier 2 holds the root alone");
        assert_eq!(out[0].recipe, 2);
        assert_eq!(out[0].tier, 2);

        rows(&rc, &cc, &inv_with_coin(20), 0, 3, &mut out);
        assert!(out.is_empty(), "nothing is tier 3 here");
    }

    /// The tabs a bench offers stop at the bench: its own tier and every one
    /// under it, never a higher tree — the reference's "each level of
    /// workbench has its own tech tree", with the sim's ≥ making the lower
    /// ones reachable.
    #[test]
    fn the_tabs_stop_at_the_bench_it_was_opened_at() {
        assert_eq!(tabs(1), 1..=1);
        assert_eq!(tabs(2), 1..=2);
        assert_eq!(tabs(3), 1..=3);
        // Out-of-range rungs clamp rather than opening an empty or a
        // fourth tree.
        assert_eq!(tabs(0), 1..=1);
        assert_eq!(tabs(9), 1..=3);
        assert_eq!(bench_glyph(1), "workbench");
        assert_eq!(bench_glyph(2), "workbench_2");
        assert_eq!(bench_glyph(3), "workbench_3");
    }

    /// The panel closes when no bench of its rung is in reach — on the sim's
    /// own scan at the sim's own radius, so it never offers a button
    /// `research::unlock` would refuse with `REFUSE_R_BENCH`.
    /// `DeployContent::probe_fixture` row 1 is the tier-1 workbench.
    #[test]
    fn the_tree_closes_when_no_bench_of_its_tier_is_in_reach() {
        let dc = DeployContent::probe_fixture();
        let bench = DeployRec {
            cx: 100,
            cz: 100,
            row: 1,
            ..DeployRec::default()
        };
        let (x, z) = cell_center(100, 100);
        let at = [x, 0.0, z];
        assert!(bench_in_reach(&[bench], &dc, at, 1), "standing at it");
        assert!(
            !bench_in_reach(&[bench], &dc, at, 2),
            "a tier-1 bench is not a tier-2 bench"
        );
        let edge = [x + TABLE_RADIUS_M - 0.01, 0.0, z];
        assert!(bench_in_reach(&[bench], &dc, edge, 1), "just inside");
        let past = [x + TABLE_RADIUS_M + 0.01, 0.0, z];
        assert!(!bench_in_reach(&[bench], &dc, past, 1), "just outside");
        assert!(!bench_in_reach(&[], &dc, at, 1), "no bench at all");
        // A record whose def has not dripped is no bench — and not a panic.
        let undripped = DeployRec { row: 200, ..bench };
        assert!(!bench_in_reach(&[undripped], &dc, at, 1));
    }

    /// The path total is the unlearned chain's sum, shrinking as the
    /// mask grows — the number an item page prints, and 0 once known.
    #[test]
    fn the_path_total_charges_only_the_unlearned() {
        let (rc, _cc) = fixture();
        // Nothing known: the child costs its parent (5) plus itself (4).
        assert_eq!(path_total(&rc, 0, 1), 9);
        assert_eq!(path_total(&rc, 0, 2), 5);
        // Parent learned: only the child remains.
        assert_eq!(path_total(&rc, 1 << 2, 1), 4);
        // Both learned: nothing left to pay.
        assert_eq!(path_total(&rc, (1 << 2) | (1 << 1), 1), 0);
        // Not a node at all: nothing to charge.
        assert_eq!(path_total(&rc, 0, 0), 0);
    }

    /// A locked recipe's detail pane names where it is learned — its bench
    /// tree and the node's price, off the same `node_tier` and the same row
    /// the tree panel draws — and says nothing for a recipe that needs no
    /// blueprint or is already known.
    #[test]
    fn a_locked_recipe_names_its_bench_and_its_price() {
        let (rc, cc) = fixture();
        assert_eq!(
            client::ui::craft::unlock_hint(&rc, 0, 2, &cc.recipes[2]).as_deref(),
            Some("BLUEPRINT — UNLOCK AT WORKBENCH LEVEL 1 · 5 JUNK")
        );
        assert_eq!(
            client::ui::craft::unlock_hint(&rc, 1 << 2, 2, &cc.recipes[2]),
            None,
            "a known recipe asks for nothing"
        );
        assert_eq!(
            client::ui::craft::unlock_hint(&rc, 0, 1, &cc.recipes[1]),
            None,
            "an ungated recipe asks for nothing"
        );
    }

    /// The detail pane quotes the time the queue will take where the player
    /// stands — the sim's own rebate (craft rebate v0): full with no bench,
    /// half one rung above the recipe, a quarter two up and no further.
    #[test]
    fn the_detail_pane_quotes_the_rebated_time() {
        use client::ui::craft::{seconds, seconds_at};
        let mut def = CraftContent::probe_fixture().recipes[1];
        def.ticks = 900; // 30 s, no station — their Workbench's own row
        assert_eq!(seconds_at(&def, 1, 0), seconds(&def, 1));
        assert_eq!(seconds_at(&def, 1, 0), 30.0);
        assert_eq!(seconds_at(&def, 1, 1), 15.0);
        assert_eq!(seconds_at(&def, 1, 2), 7.5);
        assert_eq!(seconds_at(&def, 1, 3), 7.5, "the quarter is the floor");
        assert_eq!(
            seconds_at(&def, 2, 1),
            30.0,
            "a count multiplies the rebated unit"
        );
    }

    /// The words the panel draws — pinned so the badge and the craft
    /// panel's phrasing stay one voice.
    #[test]
    fn the_labels_speak_the_craft_panels_language() {
        assert_eq!(tier_label(1), "WORKBENCH LEVEL 1");
        assert_eq!(tier_label(3), "WORKBENCH LEVEL 3");
        assert_eq!(state_label(NodeState::Blocked), "LOCKED");
        assert_eq!(state_label(NodeState::Ready), "UNLOCK");
    }
}

/// The tidy-tree layout (tech tree v0's board): children sit exactly one
/// row under their parent in distinct columns, subtree blocks never
/// overlap, and every edge names a real parent-child pair — the
/// invariants that keep the drawn graph a picture of the table.
mod techtree_layout {
    use client::ui::techtree::{layout, BENCH};
    use sim_core::craft::{CraftContent, STATION_WORKBENCH2};
    use sim_core::gather::ItemStack;
    use sim_core::limits::INV_SLOTS;
    use sim_core::research::{ResearchContent, ResearchRow, NO_RECIPE};

    fn table() -> ResearchContent {
        // Two trees: recipe 2 -> 1, and recipe 3 -> {4, 5}.
        let mut rc = ResearchContent::EMPTY;
        rc.coin = 3;
        rc.row_count = 5;
        let rows = [
            (10, 2, 5, NO_RECIPE),
            (11, 1, 4, 2),
            (12, 3, 6, NO_RECIPE),
            (13, 4, 7, 3),
            (14, 5, 8, 3),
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

    #[test]
    fn the_grid_is_a_picture_of_the_table() {
        let rc = table();
        let cc = CraftContent::probe_fixture();
        let inv = [ItemStack::default(); INV_SLOTS];
        let (mut placed, mut edges) = (Vec::new(), Vec::new());
        let bench_col = layout(&rc, &cc, &inv, 0, 1, &mut placed, &mut edges);

        assert_eq!(placed.len(), 5, "every live row is placed");
        let real: Vec<_> = edges.iter().filter(|e| e.parent != BENCH).collect();
        assert_eq!(real.len(), 3, "every requires is an edge");
        assert_eq!(
            edges.len() - real.len(),
            2,
            "and each of the two roots hangs off the bench"
        );
        assert!(bench_col <= placed.iter().map(|p| p.col).max().unwrap());

        // No two nodes share a cell.
        for a in 0..placed.len() {
            for b in a + 1..placed.len() {
                assert!(
                    (placed[a].col, placed[a].row) != (placed[b].col, placed[b].row),
                    "two nodes on one cell"
                );
            }
        }
        // A child is exactly one row under its parent.
        for e in real {
            assert_eq!(
                placed[e.child].row,
                placed[e.parent].row + 1,
                "an edge spans exactly one row"
            );
            assert_eq!(
                placed[e.child].node.requires, placed[e.parent].node.recipe,
                "an edge follows requires"
            );
        }
        // The two-child parent's children get distinct columns and the
        // parent sits inside their span.
        let by_recipe = |r: u16| placed.iter().find(|p| p.node.recipe == r).unwrap();
        let (p, c1, c2) = (by_recipe(3), by_recipe(4), by_recipe(5));
        assert_ne!(c1.col, c2.col, "siblings spread");
        let (lo, hi) = (c1.col.min(c2.col), c1.col.max(c2.col));
        assert!(
            (lo..=hi).contains(&p.col),
            "a parent stands over its children's span"
        );
        // And the two trees do not interleave columns.
        let (a1, a2) = (by_recipe(2), by_recipe(1));
        assert!(
            a1.col.max(a2.col) < lo || a1.col.min(a2.col) > hi,
            "subtree blocks stay whole"
        );
    }

    /// Every tree grows out of the bench that owns it: row 0 is the bench's
    /// alone, every root sits on row 1 with an edge from [`BENCH`], and
    /// nothing else starts at the bench.
    #[test]
    fn every_root_hangs_off_the_bench() {
        let rc = table();
        let cc = CraftContent::probe_fixture();
        let inv = [ItemStack::default(); INV_SLOTS];
        let (mut placed, mut edges) = (Vec::new(), Vec::new());
        layout(&rc, &cc, &inv, 0, 1, &mut placed, &mut edges);
        assert!(placed.iter().all(|p| p.row >= 1), "row 0 is the bench's");
        for (i, p) in placed.iter().enumerate() {
            let from_bench = edges.iter().any(|e| e.parent == BENCH && e.child == i);
            assert_eq!(
                from_bench,
                p.node.requires == NO_RECIPE,
                "a root and only a root hangs off the bench"
            );
            if from_bench {
                assert_eq!(p.row, 1, "a root sits right under the bench");
            }
        }
    }

    /// A row whose parent lives in another tab is drawn as a root of this
    /// one — no line to a node that is not on the board — while its
    /// `requires` still names the real parent, so the state and the sidebar
    /// keep telling the truth.
    #[test]
    fn a_parent_outside_the_tab_reads_as_a_root() {
        let rc = table();
        let mut cc = CraftContent::probe_fixture();
        // Recipe 1's parent (recipe 2) moves to tier 2.
        cc.recipes[2].station = STATION_WORKBENCH2;
        let inv = [ItemStack::default(); INV_SLOTS];
        let (mut placed, mut edges) = (Vec::new(), Vec::new());
        layout(&rc, &cc, &inv, 0, 1, &mut placed, &mut edges);
        let i = placed.iter().position(|p| p.node.recipe == 1).unwrap();
        assert_eq!(placed[i].node.requires, 2, "the real parent is kept");
        assert_eq!(placed[i].row, 1, "drawn as a root");
        assert!(
            edges.iter().any(|e| e.parent == BENCH && e.child == i),
            "hanging off the bench"
        );
        assert!(
            placed.iter().all(|p| p.node.recipe != 2),
            "the tier-2 parent is not on the tier-1 board"
        );
    }
}

// ---------------------------------------------------------------------------
// §H · the consume verbs are not dead buttons (`NOW.md` §0eat)
//
// The eat (`G`) and the drink (`H`) were both dead buttons and the defect was
// not a wrong value anywhere: `ClientCore` decoded `EventMsg::Consumed`,
// `ConsumeRefused` and `Drank` into `last_eat`, `last_eat_refused` and
// `last_drink`, raised `APPLIED_CONSUME` / `APPLIED_DRANK`, and **nothing in
// the client read any of it**. A refused eat was silent and a landed one was
// four seconds of hp bar. Every gate in the repo was green, because a field
// written and never read is not a wrong number — it is a missing call site,
// and only a grep can see one (`tests/sound.rs`'s feed-drain gate says the
// same thing about the same class).
//
// Two rules, and a reason each is a grep and runs HERE:
//
//   1. **Every `Refused` variant reaches a sentence.** `Refused` is declared
//      in `render/feed.rs` and its one exhaustive `match` is in
//      `render/hud.rs` — both behind `--features render`. So a variant with
//      no arm is green on `cargo test --workspace`, twice, and red only at
//      the Bevy gate, which is `CLAUDE.md`'s feature-line trap exactly. Read
//      as text, the rule holds in the code tier where it costs seconds. The
//      converse half is checked too: a variant nothing ever *pushes* is a
//      sentence for a fact that cannot happen.
//
//   2. **The latched consume readout has a reader.** `last_drink` is a field,
//      not a ring, so nothing drains it and nothing notices its absence.
//      (`last_eat` / `last_eat_refused` were this list's other two rows until
//      2026-08-15, when both became rings — `tests/sound.rs` derives those
//      into the one-drain rule, the wiring gate below holds the refusal's
//      sentence, and `the_landed_eat_reaches_a_sentence` holds the landing's.)
//
// Both predicates are factored out of their tests so the tests below them can
// prove them RED against a doctored copy of the tree, on every run. A gate
// nobody has seen fail is not a gate, and a grep is the easiest kind to write
// so that it can never fail.

/// The variants `render/feed.rs` declares on `Refused`.
fn refusal_variants(feed_src: &str) -> Vec<String> {
    let start = feed_src
        .find("pub enum Refused {")
        .expect("render/feed.rs must declare `pub enum Refused`");
    let body = &feed_src[start..];
    let end = body.find("\n}").expect("the enum must be closed");
    let mut out = Vec::new();
    for line in body[..end].lines().skip(1) {
        let t = line.trim();
        // Doc lines, ordinary comments and `#[default]` are not variants.
        if t.is_empty() || t.starts_with("//") || t.starts_with('#') {
            continue;
        }
        // A trailing `// …` on the variant's own line is idiomatic and
        // rustfmt keeps it verbatim, so it must be stripped BEFORE the shape
        // test below. Until 2026-08-15 it was not: `Loot, // the container
        // verb` failed the all-alphanumeric test, was skipped in silence, and
        // the floor had exactly one slot of slack — so the dropped variant
        // was always the newest one, which is the only variant this gate is
        // ever really about. Proved both ways: `Loot,` reddens the gate,
        // `Loot, // …` did not.
        let name = match t.find("//") {
            Some(i) => t[..i].trim_end(),
            None => t,
        }
        .trim_end_matches(',');
        if name.is_empty() {
            continue;
        }
        // **And anything else is a loud failure, not a skip.** A slack floor
        // cannot see one dropped line; refusing to classify can. A tuple
        // variant (`Foo(u8)`) lands here on purpose — it means the enum grew
        // a shape this parser does not read, and the gate must say so rather
        // than quietly check one variant fewer.
        assert!(
            name.starts_with(|c: char| c.is_ascii_uppercase())
                && name.chars().all(|c| c.is_ascii_alphanumeric()),
            "cannot classify `{t}` inside `pub enum Refused` - the parser has lost \
             the shape of the enum and would silently check one variant fewer"
        );
        out.push(name.to_string());
    }
    assert!(
        out.len() >= 4,
        "only parsed {out:?} out of `enum Refused` - the parser has lost the shape \
         of the enum and this gate would pass by checking nothing"
    );
    out
}

/// Which declared `Refused` variants are unwired, and how.
fn unwired_refusals(feed_src: &str, hud_src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for v in refusal_variants(feed_src) {
        if !hud_src.contains(&format!("Refused::{v} =>")) {
            out.push(format!(
                "Refused::{v} has no arm in render/hud.rs - nothing turns it into a sentence"
            ));
        }
        if !feed_src.contains(&format!("push_refusal(Refused::{v}")) {
            out.push(format!(
                "Refused::{v} is never pushed in render/feed.rs - nothing ever fills it"
            ));
        }
    }
    out
}

/// `(feed.rs, hud.rs)` as text.
fn feed_and_hud() -> (String, String) {
    let read = |p: &str| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p}: {e}"));
    (read("src/render/feed.rs"), read("src/render/hud.rs"))
}

/// Every refusal the feed can carry becomes a sentence a player reads.
#[test]
fn every_refusal_verb_reaches_a_sentence() {
    let (feed, hud) = feed_and_hud();
    let bad = unwired_refusals(&feed, &hud);
    assert!(
        bad.is_empty(),
        "a refusal with no sentence is the dead-button defect §0eat found, and \
         the compiler only says so behind --features render:\n  {}",
        bad.join("\n  ")
    );
}

/// The gate above, proven red on the defect it defends — every run.
#[test]
fn the_wiring_gate_can_see_an_unwired_variant() {
    let (feed, hud) = feed_and_hud();

    // Delete the arm: the exact shape of the bug, since `Refused::Consume`
    // had no arm because it had no existence.
    let no_arm = hud.replace("Refused::Consume =>", "Refused::Gone =>");
    assert_ne!(
        no_arm, hud,
        "nothing in hud.rs matches `Refused::Consume =>` - this proof is \
         scanning for text that is not there, so it proves nothing"
    );
    assert!(
        !unwired_refusals(&feed, &no_arm).is_empty(),
        "the wiring gate cannot see a deleted match arm, so it is not a gate"
    );

    // And the other half: a variant nothing fills.
    let no_push = feed.replace(
        "push_refusal(Refused::Consume",
        "push_refusal(Refused::Gone",
    );
    assert_ne!(
        no_push, feed,
        "nothing in feed.rs pushes `Refused::Consume` - this proof is scanning \
         for text that is not there"
    );
    assert!(
        !unwired_refusals(&no_push, &hud).is_empty(),
        "the wiring gate cannot see a variant nothing pushes, so it is not a gate"
    );
}

/// The landed half of the consume rework: `Feed::consumed` replaced the
/// `last_eat` latch on 2026-08-15, and a ring nobody reads is §0eat's dead
/// button over again. `tests/sound.rs`'s derived rule proves the drain
/// FILLS it (`pop_consume_toast` must appear in feed.rs); this is the half
/// that says a player reads it.
#[test]
fn the_landed_eat_reaches_a_sentence() {
    let (_, hud) = feed_and_hud();
    assert!(
        hud.contains("feed.consumed()"),
        "nothing in render/hud.rs reads `feed.consumed()` - a landed eat or \
         bandage is a dead fact again, and only this grep can say so"
    );
}

/// The gate above, proven red on its defect — every run.
#[test]
fn the_landed_eat_gate_can_see_the_reader_go_away() {
    let (_, hud) = feed_and_hud();
    let doctored = hud.replace("feed.consumed()", "feed.consumed_gone()");
    assert_ne!(
        doctored, hud,
        "nothing in hud.rs matches `feed.consumed()` - this proof is scanning \
         for text that is not there, so it proves nothing"
    );
    assert!(
        !doctored.contains("feed.consumed()"),
        "the landed-eat gate cannot see the reader go away, so it is not a gate"
    );
}

/// Being hurt reaches the screen — the whole chain, in one grep.
///
/// `EV_HURT` lands in `ClientCore`'s ring, `render/feed.rs` drains it (which
/// `tests/sound.rs` enforces, from the other end), and this is the link
/// neither of those can see: that something in `render/hud.rs` actually
/// *reads* it. A direction the client receives and never draws is exactly
/// §0eat's dead button — worse here, because the wire carries a packet per
/// landed blow to pay for it.
#[test]
fn the_direction_a_blow_came_from_reaches_the_screen() {
    let (feed, hud) = feed_and_hud();
    assert!(
        feed.contains("pop_hurt()"),
        "render/feed.rs is not draining the hurt ring - either the drain \
         moved (which tests/sound.rs would also be shouting about) or the \
         mark is now fed from somewhere that is not the one drain"
    );
    assert!(
        names_field(&hud, "hurt_from"),
        "nothing in render/hud.rs reads `hurt_from` - a player is being told \
         which way to turn by a packet nobody draws"
    );
    assert!(
        hud.contains("hurt_arc_px("),
        "render/hud.rs no longer places the arc - the sector reaches the HUD \
         and stops at a number"
    );
}

/// The gate above, proven red on its defect — every run.
#[test]
fn the_hurt_gate_can_see_the_reader_go_away() {
    let (_, hud) = feed_and_hud();
    let doctored = hud
        .replace("hurt_from", "hurt_gone")
        .replace("hurt_arc_px(", "gone(");
    assert_ne!(
        doctored, hud,
        "nothing in hud.rs matches the hurt reader - this proof is scanning \
         for text that is not there, so it proves nothing"
    );
    assert!(
        !names_field(&doctored, "hurt_from") && !doctored.contains("hurt_arc_px("),
        "the hurt gate cannot see its reader go away, so it is not a gate"
    );
}

/// Does `code` name `field` as a whole word, rather than as a prefix?
///
/// Kept even with one row left: `last_eat` was a prefix of
/// `last_eat_refused` while both fields existed (until 2026-08-15), and a
/// plain `contains` reported the eat readout as read by the line that read
/// the refusal — the false green this helper exists to refuse, and the next
/// latched field pair would reopen it.
fn names_field(code: &str, field: &str) -> bool {
    let mut from = 0;
    while let Some(i) = code[from..].find(field) {
        let at = from + i;
        let after = code[at + field.len()..].chars().next();
        if !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            return true;
        }
        from = at + field.len();
    }
    false
}

/// The consume readouts `client-core` still latches, and what each is worth
/// saying. One row since 2026-08-15: the eat's answer and the refusal became
/// rings (`pop_consume_toast` / `pop_consume_refusal`), which `tests/
/// sound.rs`'s derived one-drain rule watches instead.
const CONSUME_READOUTS: [(&str, &str); 1] = [(
    "last_drink",
    "how much water the drink restored and what it cost in hp",
)];

/// Which of those nothing under `src/render` reads. Comment lines are
/// skipped: naming a field in prose is not reading it, and this gate exists
/// because the four `client-core` doc lines that named a reader for these
/// were pointing at a bridge that had been deleted.
fn unread_consume_readouts(sources: &[(String, String)]) -> Vec<&'static str> {
    CONSUME_READOUTS
        .iter()
        .filter(|(field, _)| {
            !sources.iter().any(|(_, text)| {
                text.lines().any(|l| {
                    let code = l.trim_start();
                    !code.starts_with("//") && !code.starts_with('*') && names_field(code, field)
                })
            })
        })
        .map(|(field, _)| *field)
        .collect()
}

/// Every latched consume readout has a reader in the render path.
#[test]
fn the_consume_readouts_are_read() {
    let missing = unread_consume_readouts(&render_sources());
    assert!(
        missing.is_empty(),
        "these are written by client-core every time you press G or H and read \
         by nobody, which is the whole of §0eat - {}",
        missing
            .iter()
            .map(|f| {
                let (_, why) = CONSUME_READOUTS.iter().find(|(n, _)| n == f).unwrap();
                format!("`{f}` ({why})")
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
}

/// The gate above, proven red per field — every run.
#[test]
fn the_readout_gate_can_see_a_reader_go_away() {
    let sources = render_sources();
    for (field, _) in CONSUME_READOUTS {
        // Rename the field everywhere it is named: `last_drink` becomes
        // `last_drink_gone`, which `names_field` refuses as a prefix match.
        let doctored: Vec<(String, String)> = sources
            .iter()
            .map(|(p, t)| (p.clone(), t.replace(field, &format!("{field}_gone"))))
            .collect();
        assert!(
            unread_consume_readouts(&doctored).contains(&field),
            "the readout gate cannot see `{field}` lose its last reader, so it is \
             not a gate for it"
        );
    }
}

// §N · the bind list: `render/binds.rs` holds the actions, their defaults
// and the KEYBINDS tab's rows, and its own tests gate them.

// §O · the wheel walks the hotbar

/// A notch moves exactly one slot, and away-from-the-player walks toward
/// slot 1 — the direction that is invisible in a screenshot and wrong in
/// exactly one of two ways.
#[test]
fn one_notch_is_one_slot_and_up_walks_toward_slot_one() {
    use client::ui::slots::hotbar_scrolled;
    assert_eq!(hotbar_scrolled(3, -1), 2, "a wheel pushed away walks down");
    assert_eq!(hotbar_scrolled(3, 1), 4, "a wheel pulled back walks up");
}

/// It wraps at both ends, because six slots under a wheel is a ring — a
/// saturating hotbar could not reach slot 6 from slot 1 without a full sweep.
#[test]
fn the_hotbar_wheel_wraps_at_both_ends() {
    use client::ui::slots::hotbar_scrolled;
    use sim_core::limits::HOTBAR_SLOTS;
    let last = HOTBAR_SLOTS as u8 - 1;
    assert_eq!(hotbar_scrolled(0, -1), last, "slot 1 wraps back to the end");
    assert_eq!(hotbar_scrolled(last, 1), 0, "the end wraps round to slot 1");
}

/// Whatever is thrown at it, the result is a slot that exists. `set_input`
/// clamps too, but a client that computed an out-of-range slot and leaned on
/// the clamp would be sending a different slot than it drew.
#[test]
fn the_scrolled_slot_is_always_in_range() {
    use client::ui::slots::hotbar_scrolled;
    use sim_core::limits::HOTBAR_SLOTS;
    for sel in 0..=8u8 {
        for notches in [-1000i32, -7, -1, 0, 1, 7, 1000, i32::MAX, i32::MIN] {
            let got = hotbar_scrolled(sel, notches);
            assert!(
                (got as usize) < HOTBAR_SLOTS,
                "sel {sel} notches {notches} left the bar at {got}"
            );
        }
    }
}

// §P · the loot panel — the name bar, the stack badge, and the tile under
// the cursor
//
// Three things the reference loot frame does that ours did not, and all
// three are arithmetic rather than colour, which is why they are here and
// not in `render::panels::inv`. The name bar is the interesting one: it is
// derived from the deploy sync the client already draws, so the gate that
// matters is that it refuses to guess — a def row that has not arrived, an
// item the catalog cannot name, and a hearth sharing the box's cell are all
// ways to put a confident wrong word on a heading.

mod loot {
    use client::ui::slots::{container_name, count_badge, ghost_origin};
    use protocol::event::ItemCatalog;
    use sim_core::deploy::{box_key, DeployContent, DeployDef, DeployRec, ARCH_BOX, ARCH_HEARTH};
    use sim_core::inventory::{CONT_BAG, CONT_BOX, CONT_WORLD};

    const CX: u16 = 40;
    const CZ: u16 = 77;
    const LEVEL: u8 = 1;
    /// The item index the fixtures name; nothing depends on the value.
    const LARGE_BOX: u16 = 4;

    fn handle() -> u32 {
        box_key(CX, CZ, LEVEL, 0)
    }

    /// One def table with `arch`/`item` on row 0 and nothing else live.
    fn defs(arch: u8, item: u16) -> DeployContent {
        let mut dc = DeployContent::EMPTY;
        dc.defs[0] = DeployDef {
            arch,
            item,
            ..DeployDef::INERT
        };
        dc.def_count = 1;
        dc
    }

    fn rec(row: u8, loc: u8) -> DeployRec {
        DeployRec {
            cx: CX,
            cz: CZ,
            level: LEVEL,
            loc,
            row,
            ..DeployRec::default()
        }
    }

    fn named() -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        c.set(LARGE_BOX as usize, b"Large Box", protocol::ItemRow::EMPTY)
            .unwrap();
        c
    }

    /// The bar says what was opened, in the frame's caps — the whole point
    /// of it, and the thing `BOX` could not say about two boxes.
    #[test]
    fn the_loot_bar_names_the_box_that_was_opened() {
        assert_eq!(
            container_name(
                CONT_BOX,
                handle(),
                &[rec(0, 0)],
                &defs(ARCH_BOX, LARGE_BOX),
                1,
                &named()
            ),
            "LARGE BOX"
        );
    }

    /// The def table drips in over the first seconds of a session, and a row
    /// past the watermark is a row of zeroes whose `arch` reads as
    /// `ARCH_BAG`. Reading it anyway would name the box after item 0.
    #[test]
    fn a_def_row_that_has_not_arrived_is_not_read() {
        assert_eq!(
            container_name(
                CONT_BOX,
                handle(),
                &[rec(0, 0)],
                &defs(ARCH_BOX, LARGE_BOX),
                0,
                &named()
            ),
            "BOX",
            "a heading is allowed to be generic and is not allowed to guess"
        );
    }

    /// A hearth and a box share a cell under different slots (free
    /// placement); the handle names the slot, and the arch filter keeps the
    /// hearth's slot from naming anything.
    #[test]
    fn the_bar_reads_the_box_at_the_handle_not_the_hearth_beside_it() {
        let mut dc = defs(ARCH_HEARTH, 9);
        dc.defs[1] = DeployDef {
            arch: ARCH_BOX,
            item: LARGE_BOX,
            ..DeployDef::INERT
        };
        dc.def_count = 2;
        let both = [rec(0, 0), rec(1, 3)];
        assert_eq!(
            container_name(CONT_BOX, box_key(CX, CZ, LEVEL, 3), &both, &dc, 2, &named()),
            "LARGE BOX"
        );
        assert_eq!(
            container_name(CONT_BOX, handle(), &both, &dc, 2, &named()),
            "BOX",
            "the hearth's slot named the box beside it"
        );
    }

    /// A box somewhere else does not name this one.
    #[test]
    fn a_box_at_another_address_is_not_this_box() {
        let elsewhere = DeployRec {
            cz: CZ + 1,
            ..rec(0, 0)
        };
        assert_eq!(
            container_name(
                CONT_BOX,
                handle(),
                &[elsewhere],
                &defs(ARCH_BOX, LARGE_BOX),
                1,
                &named()
            ),
            "BOX"
        );
    }

    /// The catalog drips in too, and `item_label`'s answer for a name it does
    /// not have is `#4` — which in 12 px caps on a heading reads as a defect.
    #[test]
    fn an_unnamed_item_falls_back_rather_than_printing_a_hash() {
        let got = container_name(
            CONT_BOX,
            handle(),
            &[rec(0, 0)],
            &defs(ARCH_BOX, LARGE_BOX),
            1,
            &ItemCatalog::EMPTY,
        );
        assert!(
            !got.contains('#'),
            "the bar printed a raw item index: {got}"
        );
        assert_eq!(got, "BOX");
    }

    /// A bag's handle is an id and a crate's is a cell key for a container
    /// terrain places — neither resolves through the deploy set, so both keep
    /// the generic title rather than being named after whatever box happens
    /// to sit at the same number.
    #[test]
    fn a_bag_and_a_crate_keep_their_generic_titles() {
        let dc = defs(ARCH_BOX, LARGE_BOX);
        let recs = [rec(0, 0)];
        assert_eq!(
            container_name(CONT_BAG, handle(), &recs, &dc, 1, &named()),
            "BAG"
        );
        assert_eq!(
            container_name(CONT_WORLD, handle(), &recs, &dc, 1, &named()),
            "CRATE"
        );
    }

    /// **And a bar that would only repeat the head is not drawn at all.**
    /// The test above is the reason this one exists: two of the three
    /// ground kinds have no instance name to give, so `container_name`
    /// answers with the generic title and the panel drew it twice — `BAG`
    /// as the section head, `BAG` again in the bar under it, which is in
    /// the operator's own 2026-09-16 frame. A box whose def row has not
    /// dripped in yet falls back the same way and is covered here too,
    /// because that one is a *timing* case and the only one nobody would
    /// reproduce by hand.
    #[test]
    fn a_bar_that_only_repeats_the_head_is_not_drawn() {
        use client::ui::slots::container_bar;
        assert_eq!(container_bar(CONT_BAG, "BAG"), None);
        assert_eq!(container_bar(CONT_WORLD, "CRATE"), None);
        assert_eq!(
            container_bar(CONT_BOX, "BOX"),
            None,
            "a box with no def row yet"
        );
        assert_eq!(
            container_bar(CONT_BOX, "LARGE BOX"),
            Some("LARGE BOX"),
            "the one case the bar exists for stopped being drawn"
        );
    }

    /// The badge carries its `x`, and a single is not drawn — a bare `3` in
    /// the corner of a picture of an arrow is ambiguous with a tier, and a
    /// screen of tools each labelled `1` reads as a screen of numbers.
    #[test]
    fn the_stack_badge_carries_its_x_and_a_single_is_not_drawn() {
        assert_eq!(count_badge(0), None);
        assert_eq!(count_badge(1), None);
        assert_eq!(count_badge(3).as_deref(), Some("x3"));
        assert_eq!(count_badge(100).as_deref(), Some("x100"));
        assert_eq!(count_badge(u16::MAX).as_deref(), Some("x65535"));
    }

    /// The tile is centred on the pointer, not hung off it: the cell under
    /// the cursor is the cell the drop addresses, so the cargo is drawn
    /// there and nowhere else.
    #[test]
    fn the_ghost_is_centred_on_the_cursor() {
        let size = 44.0;
        for (x, y) in [(0.0, 0.0), (100.0, 200.0), (1279.0, 719.0)] {
            let (left, top) = ghost_origin(x, y, size);
            assert_eq!(left + size * 0.5, x, "the tile's centre left the cursor");
            assert_eq!(top + size * 0.5, y, "the tile's centre left the cursor");
        }
    }

    /// And it is genuinely centred rather than merely offset — the bug it
    /// replaced was a fixed nudge to the lower right, which passes any test
    /// that only checks the tile moved with the pointer.
    #[test]
    fn the_ghost_is_not_hung_off_the_cursor() {
        let (left, top) = ghost_origin(500.0, 500.0, 44.0);
        assert_eq!((left, top), (478.0, 478.0));
    }
}

// ---------------------------------------------------------------------------
// §Q · the durability pip's visibility contract (`NOW.md` §0dur item 1)
//
// `pip_fraction` is the pure half of the pip. When these were written it
// was also the only half that COULD land — the client held `cond` per
// stack and no `condition_max` to divide by. The ceiling ships on the
// catalog drip since wire v46 (`ClientCore::catalog.cond_max`), so what
// remains is the panels drawing the bar; these pin the reference's rule so
// that drawing lands against a fixed contract rather than re-deciding it
// in a panel.
mod q_durability_pip {
    use client::ui::slots::pip_fraction;

    /// A worn tool draws, and draws its own fraction — the whole point of
    /// the pip is a warning BEFORE the `REFUSE_G_BROKEN` toast at zero.
    #[test]
    fn a_worn_tool_draws_its_fraction() {
        assert_eq!(pip_fraction(5_000, 10_000), Some(0.5));
        assert_eq!(pip_fraction(9_999, 10_000), Some(0.9999));
    }

    /// A pristine tool draws nothing — a full bar under every fresh tool
    /// is a screen of bars, and the reference hides it. Above the ceiling
    /// (only a smuggled save can mint it — `NOW.md` §0dur item 4) is
    /// pristine too, not a >100% bar.
    #[test]
    fn a_pristine_tool_draws_nothing() {
        assert_eq!(pip_fraction(10_000, 10_000), None);
        assert_eq!(pip_fraction(10_001, 10_000), None);
    }

    /// A dead tool draws the bar EMPTY — zero is a state the player must
    /// see, because the tool stays in the hand and stops being a tool.
    #[test]
    fn a_dead_tool_draws_an_empty_bar() {
        assert_eq!(pip_fraction(0, 10_000), Some(0.0));
    }

    /// An item that carries no condition never draws a pip — wood at
    /// `cond == 0` is not a dead tool, it is a stack of wood.
    #[test]
    fn an_item_with_no_ceiling_never_draws() {
        assert_eq!(pip_fraction(0, 0), None);
    }

    /// **And every cell that draws a stack draws the pip.** The contract
    /// above is a pure function, and a pure function nobody calls is exactly
    /// what this feature was from wire v42 to v46 — `cond` shipped on every
    /// slot, then its ceiling beside every name, and no panel divided one by
    /// the other, so a player farming with a rock could not see it wear out.
    /// That is a property of call sites rather than of a value, so a source
    /// scan is the instrument (`tests/sound.rs`'s drain gate and
    /// `the_swing_path_reads_the_island_through_the_memo` are the same
    /// shape).
    ///
    /// Both files, because the two must never disagree: the bar under the
    /// thing in your hand and the bar under that same stack in the bag are
    /// one decision drawn twice. `inv.rs` covers three of the four cells
    /// (your grid, the container's, the drag ghost) through one `pip`
    /// helper; `hud.rs` is the hotbar.
    #[test]
    fn every_cell_that_holds_a_stack_draws_the_pip() {
        const SITES: [&str; 2] = ["src/render/panels/inv.rs", "src/render/hud.rs"];
        for site in SITES {
            let src = std::fs::read_to_string(site).unwrap_or_else(|e| panic!("{site}: {e}"));
            // Comments may name it freely — every one of them is *about* this
            // rule. `tls_callsite.rs`'s `code_of`, inlined.
            let code: String = src
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .filter(|l| !l.trim_start().starts_with("///"))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                code.contains("pip_fraction("),
                "{site} draws item cells and never calls `pip_fraction` — the \
                 condition is on the wire (v42) with its ceiling beside it \
                 (v46) and this panel is throwing both away, which is the \
                 state `NOW.md` §0dur item 1 exists to end"
            );
            assert!(
                code.contains("cond_max("),
                "{site} calls `pip_fraction` with something that is not the \
                 catalog's ceiling. A session-learned or hardcoded maximum is \
                 refused by name in `ui::slots::pip_fraction`'s own doc: a \
                 tool looted half-worn would read pristine"
            );
            assert!(
                code.contains("PIP_FILL") && code.contains("PIP_TROUGH"),
                "{site} draws a pip in colours of its own. Both bars are \
                 `render::panels::{{PIP_FILL, PIP_TROUGH}}` so the hotbar and \
                 the bag cannot drift into two different-looking bars"
            );
        }
    }

    /// **And the panel redraws when a condition moves.** The inventory screen
    /// is rebuilt from a key of what it last drew, and a bar drawn off a
    /// field that is not in that key is a bar that can go stale — it would
    /// keep claiming a condition the stack no longer has, with every gate in
    /// this repo green, because nothing else on the screen changed.
    ///
    /// Unreachable in v0 (you cannot swing with the screen open, and repair
    /// is v1 by decision), which is the whole reason to gate it now: the day
    /// a repair bench or wear-on-hit lands, this is a defect nobody would
    /// think to look for.
    ///
    /// Since skins v0 the key is the **whole stack** (`let inv = core.inv;`),
    /// so condition and skin are in it by construction rather than by a
    /// field someone remembered to copy; either form passes, a key that
    /// names neither fails.
    #[test]
    fn the_panel_redraws_when_a_condition_moves() {
        let src = std::fs::read_to_string("src/render/panels/mod.rs").expect("panels/mod.rs");
        let fields = src.contains("core.inv[i].cond") && src.contains("core.cont[i].cond");
        let whole = src.contains("let inv = core.inv;") && src.contains("let cont = core.cont;");
        assert!(
            fields || whole,
            "`panels::rebuild`'s change key dropped `cond` — the durability \
             pip is drawn from it, so both grids would draw a stale bar until \
             an item or a count happened to move (`NOW.md` §0dur item 1)"
        );
    }
}

// ---------------------------------------------------------------------------
// §R · the wear panel's arithmetic (`NOW.md` §0eq items 1 and 2)
//
// The client links no content crate, so until wire v52 it held the worn
// items and no number to put beside them: `combat::worn_pct` was read on
// every hit and carried by nothing. The catalog drip carries the two
// columns now, and this section is the half that cannot be checked by
// looking at the panel — that the client's read of them is the sim's.
//
// **`slots::worn_pct` is a second implementation of `combat::worn_pct`**,
// which is the shape `CLAUDE.md`'s trap list warns about twice. What makes
// it safe is below: the gate drives *both* functions over the same worn
// sets and compares, off a `CombatContent` and the `ItemCatalog` the boot
// path would derive from it. Neither side rebuilds the other's body.
// ---------------------------------------------------------------------------

/// The catalog a shard would drip for `cc`, built the way `net::bake_catalog`
/// builds it — one row per item, armor columns read off the baked combat
/// table rather than re-derived. Names are placeholders; this section is
/// about the numeric columns.
fn catalog_for(cc: &combat::CombatContent) -> protocol::ItemCatalog {
    let mut cat = protocol::ItemCatalog::EMPTY;
    cat.count = 8;
    for idx in 0..8usize {
        let a = cc.armor[idx];
        cat.set(
            idx,
            format!("Item {idx}").as_bytes(),
            protocol::ItemRow {
                cond_max: 0,
                armor_pct: a.reduction_pct,
                wear_slot: a.slot,
                stack_max: 1,
                ..protocol::ItemRow::EMPTY
            },
        )
        .expect("a fixture row the sim already validated is coherent");
    }
    cat
}

/// **The panel's number is the number the server will subtract.**
///
/// Every worn set the two slots can hold, over the probe fixture's items,
/// through both implementations. A disagreement here is the worst shape
/// this feature has: the player reads a protection total, plays a fight
/// priced on it, and takes damage off a different one — with the wire, the
/// goldens and the sim's own armor suite all green, because none of them
/// looks at both sides at once.
#[test]
fn the_panels_protection_is_the_sims_protection() {
    let cc = combat::CombatContent::probe_fixture();
    let cat = catalog_for(&cc);

    let mut agreed = 0usize;
    let mut nonzero = 0usize;
    for head in 0..8u16 {
        for body in 0..8u16 {
            for count in [0u16, 1] {
                let mut p = sim_core::world::Player::default();
                let mut worn = empty();
                for (i, item) in [head, body].into_iter().enumerate() {
                    let s = ItemStack {
                        item,
                        count,
                        cond: 0,
                        skin: 0,
                        ..ItemStack::EMPTY
                    };
                    p.worn[i] = s;
                    worn[i] = s;
                }
                let sim = combat::worn_pct(&cc, &p);
                let ours = slots::worn_pct(&cat, &worn);
                assert_eq!(
                    sim, ours,
                    "head {head} body {body} count {count}: the sim charges \
                     {sim} % and the panel would print {ours} %"
                );
                agreed += 1;
                if sim > 0 {
                    nonzero += 1;
                }
            }
        }
    }
    assert_eq!(agreed, 128, "the sweep stopped covering the pairs");
    assert!(
        nonzero >= 8,
        "only {nonzero} of {agreed} cases carried any protection at all — \
         the fixture stopped containing armor and this gate is agreeing \
         about zero, which every implementation does"
    );
}

/// **The cap is the one line of `worn_pct` the sweep above cannot reach.**
///
/// The judge's first ranked fix on pass `-07`. `probe_fixture` ships 10 %
/// head and 20 % body, so the sweep's largest possible total is **30**
/// against an `ARMOR_MAX_PCT` of **90** — deleting `.min(ARMOR_MAX_PCT)`
/// from either copy passes all 128 cases. That is `lattice.rs`'s shape in
/// the trap list: a gate that agrees for a reason that has nothing to do
/// with the branch it was written for.
///
/// So this drives the same pair over a fixture priced to *exceed* the cap
/// — 60 head + 50 body, both inside what `ItemRow::coherent` admits — and
/// asserts three things the sweep above cannot: that the two agree, that
/// the answer is the cap and not the sum, and (the effect, not only the
/// correctness) that some case actually saturated. Run the mutant: drop
/// the `.min` from `slots::worn_pct` and the full set reads 110 against
/// the sim's 90; drop it from `combat::worn_pct` and the mismatch is the
/// other way round. Neither is visible above.
#[test]
fn the_protection_total_stops_at_the_cap_on_both_sides() {
    let mut cc = combat::CombatContent::probe_fixture();
    cc.armor[4] = sim_core::combat::ArmorDef {
        reduction_pct: 60,
        slot: combat::WEAR_HEAD,
        fills: 0,
    };
    cc.armor[5] = sim_core::combat::ArmorDef {
        reduction_pct: 50,
        slot: combat::WEAR_BODY,
        fills: 0,
    };
    let cat = catalog_for(&cc);

    let mut saturated = 0usize;
    let mut biggest = 0u32;
    for head in 0..8u16 {
        for body in 0..8u16 {
            let mut p = sim_core::world::Player::default();
            let mut worn = empty();
            for (i, item) in [head, body].into_iter().enumerate() {
                let s = ItemStack {
                    item,
                    count: 1,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                };
                p.worn[i] = s;
                worn[i] = s;
            }
            let sim = combat::worn_pct(&cc, &p);
            let ours = slots::worn_pct(&cat, &worn);
            assert_eq!(
                sim, ours,
                "head {head} body {body}: the sim charges {sim} % and the \
                 panel would print {ours} %"
            );
            assert!(
                sim <= combat::ARMOR_MAX_PCT,
                "head {head} body {body}: {sim} % is over the cap of {} %",
                combat::ARMOR_MAX_PCT
            );
            biggest = biggest.max(sim);
            if sim == combat::ARMOR_MAX_PCT {
                saturated += 1;
            }
        }
    }
    // The full set is 60 + 50 = 110, which is 20 over the cap. If this
    // stops being true the sweep has quietly gone back to agreeing about
    // a sum that never needed clamping.
    assert_eq!(
        biggest,
        combat::ARMOR_MAX_PCT,
        "no worn set in this sweep reached the cap, so neither `.min` ran"
    );
    assert_eq!(
        saturated, 1,
        "exactly one of the 64 pairs (head 4, body 5) wears both rows and \
         so exceeds the cap; {saturated} did"
    );
}

/// **A tail slot protects nobody, and the loop bound is what says so.**
/// The wire ships `INV_SLOTS` slots whatever container is open and the
/// wear container is two wide, so `cont[2..30]` is a region the server
/// never writes.
///
/// **The forged row is the point, and it was found by running the
/// mutant.** With a *shipped* catalog this case is held up twice over —
/// the loop stops at `WEAR_SLOTS`, and the `slot == i + 1` check could not
/// match at index 2 anyway, because no row may carry slot 3
/// (`ItemRow::coherent`). So `take(WEAR_SLOTS)` → `take(INV_SLOTS)` passed
/// the first version of this test: it asserted a property two independent
/// guards hold and credited the wrong one. What makes the bound
/// load-bearing is the value `coherent` refuses and `WEAR_SLOT_BITS`
/// carries — two bits hold 3, one more than the ledger has, which is
/// exactly the spare pattern the `wire_domains` row for `WEAR_SLOT_BITS`
/// exists to guard. Written straight into the table here, past `set`,
/// because that is the state a decoder bug would leave.
#[test]
fn a_stack_past_the_last_wear_slot_is_worth_nothing() {
    let cc = combat::CombatContent::probe_fixture();
    let mut cat = catalog_for(&cc);

    // Find an item the fixture treats as real armor, so the case is not
    // vacuous — a tail slot full of nothing proves nothing.
    let armor = (0..8u16)
        .find(|i| cc.armor[*i as usize].slot != combat::WEAR_NONE)
        .expect("the probe fixture ships armor");
    assert!(
        cat.armor_pct(armor as usize) > 0,
        "the fixture's armor reduces nothing, so the tail case cannot fail"
    );

    let mut worn = empty();
    worn[WEAR_SLOTS] = ItemStack {
        item: armor,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    assert_eq!(
        slots::worn_pct(&cat, &worn),
        0,
        "a stack past the last wear slot was added to the total"
    );

    // The forged row: a slot one past the ledger, aimed at the first index
    // the loop must not reach. `slot == i + 1` is satisfied here, so the
    // bound is the only thing left.
    let ghost = 7u16;
    cat.rows[ghost as usize] = protocol::ItemRow {
        cond_max: 0,
        armor_pct: 25,
        wear_slot: WEAR_SLOTS as u8 + 1,
        stack_max: 1,
        ..protocol::ItemRow::EMPTY
    };
    assert!(
        !cat.rows[ghost as usize].coherent(),
        "the forged row is one `set` would have taken, so it forges nothing"
    );
    let mut worn = empty();
    worn[WEAR_SLOTS] = ItemStack {
        item: ghost,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    assert_eq!(
        slots::worn_pct(&cat, &worn),
        0,
        "a row naming a slot the body does not have paid into the total \
         from the container's tail"
    );

    // And in the slot it belongs in, real armor does pay — otherwise every
    // assertion above is satisfied by a function that always says 0.
    let mut worn = empty();
    let s = (cc.armor[armor as usize].slot - 1) as usize;
    worn[s] = ItemStack {
        item: armor,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    assert!(slots::worn_pct(&cat, &worn) > 0);
}

/// **`wearable_here` is the sim's predicate, including at the slot index
/// that used to wrap.** `combat::wearable_in` takes a `u8` and computed
/// `s + 1`, which panics in debug and wraps to `WEAR_NONE` in release — so
/// a release build asked about slot 255 answered *true* for every item
/// that is not armor. Both copies bound the slot now; this drives both.
#[test]
fn nothing_is_wearable_in_a_slot_the_body_does_not_have() {
    let cc = combat::CombatContent::probe_fixture();
    let mut cat = catalog_for(&cc);

    for item in 0..8u16 {
        for s in 0..WEAR_SLOTS {
            assert_eq!(
                slots::wearable_here(&cat, item, s),
                combat::wearable_in(&cc, item, s as u8),
                "item {item} slot {s}: the client and the sim disagree about \
                 what goes where, which is a drag the client draws and the \
                 server refuses"
            );
        }
        // The wrap the merge-gate judge named: `255u8 + 1` panics in debug
        // and is `WEAR_NONE` in release, and `WEAR_NONE` is what every
        // non-armor row carries — so an unbounded release build answered
        // *true* here for everything that is not armor.
        assert!(
            !slots::wearable_here(&cat, item, 255),
            "item {item} is wearable in slot 255"
        );
        assert!(
            !combat::wearable_in(&cc, item, 255),
            "item {item} is wearable in slot 255 (sim side)"
        );
    }

    // And the slot one past the ledger, which no wrap is involved in. The
    // forged row is the same one `a_stack_past_the_last_wear_slot_is_worth_nothing`
    // uses and for the same reason found the same way: without it, `s + 1`
    // at `s == WEAR_SLOTS` is 3 and no shipped row carries 3, so the bound
    // is redundant and dropping it survives the test.
    let ghost = 7u16;
    cat.rows[ghost as usize] = protocol::ItemRow {
        cond_max: 0,
        armor_pct: 25,
        wear_slot: WEAR_SLOTS as u8 + 1,
        stack_max: 1,
        ..protocol::ItemRow::EMPTY
    };
    assert!(
        !slots::wearable_here(&cat, ghost, WEAR_SLOTS),
        "a row naming a slot the body does not have was accepted into it"
    );
    assert!(
        !combat::wearable_in(&cc, ghost, WEAR_SLOTS as u8),
        "the sim accepted a slot the body does not have"
    );
}

/// **The captions are the sim's slot order, not a guess.** `Player::worn`
/// is zero-based and `ArmorDef::slot` is one-based; a paperdoll that
/// captioned container slot 0 "BODY" would be a wrong label over a cell
/// that still worked, which nothing else in this suite could see.
#[test]
fn the_paperdoll_captions_the_slots_the_sim_names() {
    assert_eq!(
        slots::wear_slot_label(combat::WEAR_HEAD as usize - 1),
        "HEAD"
    );
    assert_eq!(
        slots::wear_slot_label(combat::WEAR_BODY as usize - 1),
        "BODY"
    );
    for s in 0..WEAR_SLOTS {
        assert_ne!(
            slots::wear_slot_label(s),
            "-",
            "wear slot {s} is drawn by the panel and has no caption"
        );
    }
    assert_eq!(
        slots::wear_slot_label(WEAR_SLOTS),
        "-",
        "a slot the body does not have was given a name"
    );
    // The judge's second ranked fix on pass `-07`: `WEAR_SLOTS` is 2 and
    // cannot overflow `s + 1`, so the case above proved the fallback and
    // not the bound. 255 is the value the `u8` cast admits and the one
    // that panics in debug / wraps to `WEAR_NONE` in release.
    assert_eq!(
        slots::wear_slot_label(255),
        "-",
        "the caption's u8 cast was reached with an out-of-range slot"
    );
    assert_eq!(
        slots::wear_slot_label(usize::MAX),
        "-",
        "a slot index no cast can hold was given a name"
    );
}

/// **The wear refusal reaches a sentence.** `REFUSE_M_WEAR` was minted by
/// armor v1 and had no arm here, so dragging a helmet onto the body slot
/// printed the generic word — the one refusal in the ledger that is about
/// *what* rather than *where*, reading as if the move had been malformed.
#[test]
fn every_move_refusal_including_the_wear_one_says_something() {
    use sim_core::inventory::{REFUSE_M_MAX, REFUSE_M_WEAR};
    let generic = slots::refusal_text(u8::MAX);
    for r in 1..=REFUSE_M_MAX {
        let t = slots::refusal_text(r as u8);
        assert_ne!(
            t, generic,
            "move refusal {r} falls through to `{generic}` — the sim has a \
             reason and the panel prints the fallback"
        );
    }
    assert!(
        slots::refusal_text(REFUSE_M_WEAR as u8).contains("slot"),
        "the wear refusal should name the slot it is about"
    );
}

// ---------------------------------------------------------------------------
// §S · the wear panel's readers are called (`NOW.md` §0eq items 1 and 2)
//
// §R above proves the arithmetic. This is the other half and the one that
// actually failed before: from wire v42 to v46 `cond` shipped on every
// slot with nothing dividing it, and the fix was a call site rather than a
// value. v52 puts two more columns on the same drip, and a correct
// `worn_pct` that no panel calls is that state again — the wear container
// drawn as a two-cell grid under the heading LOOT, with a protection total
// the client can compute and does not print.
//
// A source scan, for the reason `tests/sound.rs` states about the feed
// drain: the defect is a call site, not a value.
// ---------------------------------------------------------------------------

/// `inv.rs` with its comments stripped — a rule may be *named* freely in
/// prose without satisfying itself. `tls_callsite.rs`'s `code_of`, inlined
/// the way §Q inlines it.
fn inv_code() -> String {
    let src = std::fs::read_to_string("src/render/panels/inv.rs").expect("panels/inv.rs");
    src.lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// **The worn container is drawn as a body, and the body says what it is
/// worth.** Three readers, each guarding a different way the panel could
/// be correct and useless.
#[test]
fn the_wear_panel_draws_what_the_wire_now_carries() {
    let code = inv_code();
    assert!(
        code.contains("worn_pct("),
        "`inv.rs` draws the wear container and never calls `worn_pct` — the \
         armor columns are on the wire (v52), the client holds them, and \
         the panel is throwing them away, which is the v42→v46 condition \
         defect arriving on the next column"
    );
    assert!(
        code.contains("wear_slot_label("),
        "`inv.rs` draws the wear cells with no caption from `wear_slot_label` \
         — the slot names would be a second mapping of one-based \
         `ArmorDef::slot` onto a zero-based array, which is the one thing \
         about this container that is easy to get backwards"
    );
    assert!(
        code.contains("wearable_here("),
        "`inv.rs` never asks whether a wear slot takes what is being dragged. \
         The answer is on the wire now, so a wrong-slot drag can be told \
         before the release instead of coming back as `REFUSE_M_WEAR` after \
         the prediction has already drawn the piece into the slot"
    );
}

/// **The body is drawn whether or not a box is open, and it is drawn from
/// the body's own view.**
///
/// `NOW.md` §0eq item 4. The wear panel used to be a branch inside
/// `container_grid`, which is called only when `cont_kind != CONT_SELF` —
/// so the paperdoll appeared exactly when a ground container did *not*,
/// and the move the feature exists for (helmet out of a raided box, onto
/// a head) was the one route the panel could not draw.
///
/// Two claims, and the second is the one a value test cannot make. That
/// `wear_panel` is called from the unconditional row rather than from
/// `container_grid` is a *call site*, which is `tests/sound.rs`'s reason
/// for scraping: it is not a number anywhere and nothing about the panel
/// is wrong when it is missing — the panel is simply absent, which is
/// what it was before.
#[test]
fn the_body_is_drawn_beside_the_container_and_not_instead_of_it() {
    let code = inv_code();
    assert!(
        !code.contains("wear_panel(row, core, icons, portrait);\n        return;"),
        "`container_grid` still short-circuits into `wear_panel` — the body \
         is drawn only when it IS the open container, which is never now \
         and was a box's eviction before"
    );
    // The call sits in `build_screen`'s row, ungated: the body, then the
    // pack (Rust's order since the pages split, 2026-09-25), then the
    // container *if* one is open. Matched on the pack call's head: its own
    // arguments (the belt slot in hand) are not this test's. The window is
    // wide enough for the middle column's head, where the item card sits
    // over the pack.
    let row = code
        .split("wear_panel(row, core, icons, portrait);")
        .nth(1)
        .expect("`build_screen` must draw the body");
    let head = &row[..row.len().min(800)];
    assert!(
        head.contains("own_grid(row, core, icons"),
        "the body is not drawn beside the pack: {head}"
    );
    let before = code
        .split("wear_panel(row, core, icons, portrait);")
        .next()
        .expect("there is text before the call");
    let tail = &before[before.len().saturating_sub(300)..];
    assert!(
        !tail.contains("looting(core.cont_kind)") && !tail.contains("if core.cont_kind"),
        "the body is drawn inside the open-container branch — it must be \
         unconditional, which is the whole of §0eq item 4: {tail}"
    );
    // And from `core.worn`, not `core.cont`. The two were one array until
    // 2026-08-28; a panel left reading `cont` draws the open box's first
    // two slots as the armor a player is wearing, which is a *plausible*
    // picture and would have shipped.
    assert!(
        code.contains("&core.worn") && code.contains("CONT_WEAR => &core.worn"),
        "`inv.rs` does not read the body's own view — the wear cells and \
         the protection total would come off whatever container is open"
    );
}

/// **The heading is the container's own, not the literal `LOOT`.** Every
/// kind was titled LOOT with the name bar underneath carrying the
/// difference — which reads as "someone else's loot" over your own body,
/// and would read the same way over the next own-kind container.
/// `container_title` is the sim-keyed answer and it already exists.
#[test]
fn no_container_is_headed_with_a_literal() {
    let code = inv_code();
    assert!(
        !code.contains("\"LOOT\""),
        "`inv.rs` still hardcodes a container heading. `container_title(kind)` \
         is the one place a kind gets a name, and a literal beside it is the \
         hand-kept mirror that gave `CONT_WORLD` the title BAG"
    );
    assert!(
        code.contains("container_title("),
        "`inv.rs` heads its container panels with nothing the sim named"
    );
}

/// **The paperdoll walks the sim's slot count.** A panel that drew a
/// literal two cells would be right today and silently short the day
/// `WEAR_SLOTS` grows — the same defect `container_cols` was rewritten to
/// avoid, one panel over.
#[test]
fn the_paperdoll_is_as_wide_as_the_body_is() {
    let code = inv_code();
    // Since clothing v1 the row walks the slots in the body's order, an
    // array the sim's count sizes.
    assert!(
        code.contains("WEAR_ROW: [u8; WEAR_SLOTS]"),
        "the wear panel does not walk `WEAR_SLOTS` — a hardcoded pair of \
         cells draws two slots of however many the sim has, and \
         `reference/ARMOR.md` §9.3 has three more queued"
    );
}

// §T · the right-click — where a quick-move lands, and what the screen is
// called while it can happen
//
// The operator's two inventory calls of 2026-09-16 (*"we shouldnt show
// crafting"*, *"right clicking should put it into ur inventory u dont have
// to drag"*), and both of them are arithmetic wearing a gesture's clothes.
//
// The interesting half is the DESTINATION. `plan_move` refuses a merge it
// cannot complete rather than clamping it, so a panel that picks its own
// target has to measure the room first — which is why the catalog carries
// `stack_max` since wire v64, and why the cases below are about slots and
// counts rather than about a click.
mod quick {
    use client::ui::slots::{looting, quick_move, quick_move_stack, MoveArgs, Quick, Sweep};
    use protocol::event::ItemCatalog;
    use sim_core::gather::ItemStack;
    use sim_core::inventory::{CONT_BAG, CONT_BOX, CONT_SELF, CONT_WEAR, CONT_WORLD};
    use sim_core::limits::{HOTBAR_SLOTS, INV_SLOTS, WEAR_SLOTS};

    const BAG: u32 = 0x00BA_6666;
    /// A resource: stacks to a thousand, carries no condition.
    const WOOD: u16 = 3;
    /// A tool: one per slot, and a condition, so V7 holds on its row.
    const HATCHET: u16 = 9;
    /// An item the catalog has not dripped yet — every column reads zero.
    const UNKNOWN: u16 = 11;

    fn catalog() -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        c.set(
            WOOD as usize,
            b"Wood",
            protocol::ItemRow {
                cond_max: 0,
                armor_pct: 0,
                wear_slot: 0,
                stack_max: 1000,
                ..protocol::ItemRow::EMPTY
            },
        )
        .expect("a resource row is coherent");
        c.set(
            HATCHET as usize,
            b"Hatchet",
            protocol::ItemRow {
                cond_max: 10_000,
                armor_pct: 0,
                wear_slot: 0,
                stack_max: 1,
                ..protocol::ItemRow::EMPTY
            },
        )
        .expect("V7: a condition item stacks to one");
        c.count = HATCHET + 1;
        c
    }

    fn empty() -> [ItemStack; INV_SLOTS] {
        [ItemStack::default(); INV_SLOTS]
    }

    fn stack(item: u16, count: u16) -> ItemStack {
        ItemStack {
            item,
            count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }
    }

    /// A quick-move out of an open bag's slot 0.
    fn from_bag(inv: &[ItemStack; INV_SLOTS], cont: &[ItemStack; INV_SLOTS], slot: usize) -> Quick {
        quick_move(
            CONT_BAG,
            BAG,
            CONT_BAG,
            slot,
            &catalog(),
            inv,
            cont,
            &[ItemStack::default(); WEAR_SLOTS],
        )
    }

    /// A quick-move out of the player's own slot, with `cont_kind` open.
    fn from_pack(
        cont_kind: u8,
        inv: &[ItemStack; INV_SLOTS],
        cont: &[ItemStack; INV_SLOTS],
        slot: usize,
    ) -> Quick {
        quick_move(
            cont_kind,
            BAG,
            CONT_SELF,
            slot,
            &catalog(),
            inv,
            cont,
            &[ItemStack::default(); WEAR_SLOTS],
        )
    }

    fn sent(q: Quick) -> MoveArgs {
        match q {
            Quick::Send(args) => args,
            other => panic!("expected a move, got {other:?}"),
        }
    }

    /// Looting is a ground container open, which is what swaps quick craft
    /// out for the container on the inventory page.
    #[test]
    fn only_a_ground_container_is_looting() {
        assert!(!looting(CONT_SELF), "nothing open is not looting");
        // The body is a container the player carries, so it is not loot —
        // and `is_own` is what says so rather than a `!= CONT_SELF` that
        // was true until armor v1.
        assert!(!looting(CONT_WEAR), "your own body is not a loot panel");
        for open in [CONT_BAG, sim_core::inventory::CONT_BOX, CONT_WORLD] {
            assert!(looting(open), "kind {open} is a ground container");
        }
    }

    /// With nothing open the gesture keeps the only meaning it had.
    #[test]
    fn a_right_click_with_nothing_open_still_uses_the_item() {
        let mut inv = empty();
        inv[4] = stack(WOOD, 5);
        assert_eq!(from_pack(CONT_SELF, &inv, &empty(), 4), Quick::Use(4));
        // And off the body it takes the piece off into the first empty
        // slot of the pack (the reference's right-click).
        assert!(matches!(
            quick_move(
                CONT_SELF,
                0,
                CONT_WEAR,
                0,
                &catalog(),
                &inv,
                &empty(),
                &[stack(HATCHET, 1), ItemStack::default()],
            ),
            Quick::Send(a) if a.from_kind == CONT_WEAR && a.to_kind == CONT_SELF && a.to_slot == 0
        ));
    }

    /// The operator's ask, in its simplest shape: a stack in a bag, a
    /// right-click, and it is in the pack without a drag.
    ///
    /// **Slot `HOTBAR_SLOTS`, not slot 0** — the first free slot of the
    /// main grid rather than of the whole array. Our belt is the array's
    /// first six slots and the reference's is a separate container
    /// (`reference/LOOT.md` §5), so a quick-move that took slot 0 would
    /// fill the row the scroll wheel cycles with looted junk — a bug the
    /// reference cannot have, because a quick-move there addresses
    /// `containerMain` and cannot reach `containerBelt` at all.
    #[test]
    fn a_right_click_in_a_bag_sends_the_stack_to_the_pack() {
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let args = sent(from_bag(&empty(), &cont, 0));
        assert_eq!(
            args,
            MoveArgs {
                bag: BAG,
                from_kind: CONT_BAG,
                from_slot: 0,
                to_kind: CONT_SELF,
                to_slot: HOTBAR_SLOTS as u8,
                count: 40,
            },
            "a quick-move out of a bag did not aim at the first free slot \
             of the grid — slot 0 is a belt slot"
        );
    }

    /// **And the belt is a fallback, not a refusal.** With the grid full
    /// the gesture still has to be able to move something, or a nearly
    /// full pack would make right-clicking silently useless — so the belt
    /// is last rather than excluded.
    #[test]
    fn the_belt_takes_it_when_the_grid_is_full() {
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let mut inv = empty();
        // Every grid slot full of something that cannot merge; belt slot 3
        // is the only hole.
        for slot in inv.iter_mut() {
            *slot = stack(HATCHET, 1);
        }
        inv[3] = ItemStack::default();
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_kind, args.to_slot),
            (CONT_SELF, 3),
            "a full grid made the quick-move refuse instead of using the belt"
        );
    }

    /// **The merge, which is the whole reason `stack_max` is on the wire.**
    /// The pack already holds wood with room for ten more; the right-click
    /// must top that slot up rather than open a second wood stack beside
    /// it — and it must ask for the room, not for the stack, because
    /// `plan_move` refuses the whole 40 with `REFUSE_M_NO_ROOM`.
    #[test]
    fn a_quick_move_tops_up_the_pile_it_belongs_in() {
        let mut inv = empty();
        inv[HOTBAR_SLOTS] = stack(HATCHET, 1); // taken by something else
        inv[HOTBAR_SLOTS + 3] = stack(WOOD, 990);
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_slot as usize, args.count),
            (HOTBAR_SLOTS + 3, 10),
            "the quick-move ignored 10 units of room in the pile and \
             either scattered a second stack or asked for a count the sim \
             refuses"
        );
    }

    /// **A match on the belt loses to the grid** (the reference, Nov 2026:
    /// quick-moved loot goes to the main inventory "even if there is a
    /// matching item on the belt"). Arrows in hand stay the arrows in hand;
    /// the looted ones go in the pack — and onto the belt's pile only when
    /// the grid has no room at all.
    #[test]
    fn a_quick_move_passes_a_belt_pile_for_the_grid() {
        let mut inv = empty();
        inv[2] = stack(WOOD, 100);
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_slot as usize, args.count),
            (HOTBAR_SLOTS, 40),
            "the looted stack was merged onto the belt's pile"
        );
        // A grid full of other things: now the belt's pile takes it.
        for slot in inv[HOTBAR_SLOTS..].iter_mut() {
            *slot = stack(HATCHET, 1);
        }
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_slot, args.count),
            (2, 40),
            "with the grid full, the belt's pile should take the top-up"
        );
    }

    /// **Two skins of one item do not merge** (`plan_move` swaps them
    /// rather than stacking), so the pile of a different skin is passed
    /// over and the whole stack lands in the first free grid slot — and a
    /// pile of the same skin further on still takes the top-up.
    #[test]
    fn a_quick_move_passes_a_pile_of_another_skin_for_an_empty_slot() {
        let skinned = |count, skin| ItemStack {
            skin,
            ..stack(WOOD, count)
        };
        let mut inv = empty();
        inv[HOTBAR_SLOTS] = skinned(500, 2);
        let mut cont = empty();
        cont[0] = skinned(40, 0);
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_slot as usize, args.count),
            (HOTBAR_SLOTS + 1, 40),
            "a top-up was aimed across skins: the sim swaps those, it does \
             not merge them"
        );

        inv[HOTBAR_SLOTS + 3] = skinned(900, 0);
        let args = sent(from_bag(&inv, &cont, 0));
        assert_eq!(
            (args.to_slot as usize, args.count),
            (HOTBAR_SLOTS + 3, 40),
            "the pile of the same skin was not topped up"
        );
    }

    /// A ceiling of zero is *unknown*, not *unstackable* — an undelivered
    /// catalog row reads the same as one with no ladder, and only one of
    /// the two readings is safe. Unknown skips the merge and lands on an
    /// empty slot, where no ceiling is needed.
    #[test]
    fn an_undripped_row_lands_in_an_empty_slot_rather_than_refusing() {
        let mut inv = empty();
        inv[0] = stack(UNKNOWN, 3);
        let mut cont = empty();
        cont[0] = stack(UNKNOWN, 4);
        let args = sent(from_bag(&inv, &cont, 0));
        assert_ne!(
            args.to_slot, 0,
            "a merge was aimed with a ceiling nobody has sent yet"
        );
        assert_eq!(args.count, 4, "the whole stack goes to an empty slot");
        assert_eq!(
            inv[args.to_slot as usize].count, 0,
            "the slot it picked was not empty"
        );
    }

    /// The count is bounded by the stack as well as by the room: 5 units
    /// into a slot with 995 of room is a move of 5, and `Grab::Fit` is
    /// what makes that true without a second clamp.
    #[test]
    fn the_count_never_exceeds_what_the_source_holds() {
        let mut inv = empty();
        inv[2] = stack(WOOD, 5);
        let mut cont = empty();
        cont[7] = stack(WOOD, 5);
        let args = sent(from_pack(CONT_BAG, &inv, &cont, 2));
        assert_eq!(
            (args.to_kind, args.to_slot, args.count),
            (CONT_BAG, 7, 5),
            "a top-up asked for the room rather than for the stack"
        );
    }

    /// TAKE ALL plans against its own copy: two stacks of wood and a
    /// hatchet out of a bag never aim at the same empty slot, the wood
    /// tops up the pack's pile first, and a full pack stops the plan.
    #[test]
    fn take_all_plans_every_stack_into_distinct_room() {
        let mut inv = empty();
        inv[HOTBAR_SLOTS] = stack(WOOD, 990);
        let mut cont = empty();
        cont[0] = stack(WOOD, 30);
        cont[1] = stack(HATCHET, 1);
        cont[2] = stack(HATCHET, 1);
        let moves = client::ui::slots::take_all(
            CONT_BAG,
            BAG,
            &catalog(),
            &inv,
            &cont,
            &[ItemStack::default(); WEAR_SLOTS],
        );
        let wood: Vec<_> = moves.iter().filter(|m| m.from_slot == 0).collect();
        assert_eq!(
            wood.len(),
            2,
            "a top-up of 10, then the rest to a free slot"
        );
        assert_eq!(
            (wood[0].to_slot as usize, wood[0].count),
            (HOTBAR_SLOTS, 10)
        );
        assert_eq!(wood[1].count, 20);
        let mut targets: Vec<u8> = moves.iter().map(|m| m.to_slot).collect();
        targets.sort_unstable();
        let n = targets.len();
        targets.dedup();
        assert_eq!(targets.len(), n, "two moves aimed at one slot");
        assert_eq!(moves.len(), 4);

        let full = [stack(HATCHET, 1); INV_SLOTS];
        assert!(client::ui::slots::take_all(
            CONT_BAG,
            BAG,
            &catalog(),
            &full,
            &cont,
            &[ItemStack::default(); WEAR_SLOTS],
        )
        .is_empty());
    }

    /// Nowhere to put it is a sentence, never silence.
    #[test]
    fn a_full_other_side_says_so() {
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        // Every inventory slot full of something that cannot merge.
        let inv = [stack(HATCHET, 1); INV_SLOTS];
        match from_bag(&inv, &cont, 0) {
            Quick::Refused(why) => assert!(
                why.contains("room"),
                "the line does not say what is wrong: {why}"
            ),
            other => panic!("a full pack accepted a quick-move: {other:?}"),
        }
    }

    /// A crate gives loot and takes none, and the panel says the sim's own
    /// sentence rather than crossing the wire to be told.
    #[test]
    fn a_quick_move_into_a_crate_is_refused_here_in_the_crates_own_words() {
        let mut inv = empty();
        inv[1] = stack(WOOD, 12);
        match from_pack(CONT_WORLD, &inv, &empty(), 1) {
            Quick::Refused(why) => assert_eq!(
                why,
                client::ui::slots::refusal_text(sim_core::inventory::REFUSE_M_NO_INPUT as u8),
                "the panel invented its own words for the sim's refusal"
            ),
            other => panic!("a deposit into a crate was sent: {other:?}"),
        }
    }

    /// And out of one still works, which is the half a rule about crates
    /// could break by being written one direction too wide.
    #[test]
    fn a_quick_move_out_of_a_crate_still_pays() {
        let mut cont = empty();
        cont[5] = stack(WOOD, 60);
        let args = sent(quick_move(
            CONT_WORLD,
            BAG,
            CONT_WORLD,
            5,
            &catalog(),
            &empty(),
            &cont,
            &[ItemStack::default(); WEAR_SLOTS],
        ));
        assert_eq!(
            (args.from_kind, args.to_kind, args.count, args.bag),
            (CONT_WORLD, CONT_SELF, 60, BAG),
            "taking out of a crate stopped working, or lost its handle"
        );
    }

    /// `3` over a slot: what it does with belt slot 3.
    fn key(
        kind: u8,
        slot: usize,
        inv: &[ItemStack; INV_SLOTS],
        cont: &[ItemStack; INV_SLOTS],
        worn: &[ItemStack],
    ) -> Option<Quick> {
        client::ui::slots::to_belt(BAG, false, kind, slot, 2, &catalog(), inv, cont, worn)
    }

    #[test]
    fn a_belt_key_sends_the_stack_under_the_pointer_to_its_slot() {
        let bare = [ItemStack::default(); WEAR_SLOTS];
        let mut inv = empty();
        inv[10] = stack(WOOD, 40);
        // Into an empty belt slot, whole.
        let args = sent(key(CONT_SELF, 10, &inv, &empty(), &bare).unwrap());
        assert_eq!((args.to_kind, args.to_slot, args.count), (CONT_SELF, 2, 40));
        // Onto its like: the room that is there, and a line when there is none.
        inv[2] = stack(WOOD, 975);
        let args = sent(key(CONT_SELF, 10, &inv, &empty(), &bare).unwrap());
        assert_eq!(args.count, 25);
        inv[2] = stack(WOOD, 1000);
        assert_eq!(
            key(CONT_SELF, 10, &inv, &empty(), &bare),
            Some(Quick::Refused("that stack is full"))
        );
        // Onto something else: the whole stack, which the sim trades.
        inv[2] = stack(HATCHET, 1);
        let args = sent(key(CONT_SELF, 10, &inv, &empty(), &bare).unwrap());
        assert_eq!(args.count, 40);
        // Off the body.
        let mut worn = bare;
        worn[1] = stack(HATCHET, 1);
        inv[2] = ItemStack::default();
        let args = sent(key(CONT_WEAR, 1, &inv, &empty(), &worn).unwrap());
        assert_eq!((args.from_kind, args.bag), (CONT_WEAR, 0));
        // An empty slot says so, and the belt slot itself does nothing.
        assert!(matches!(
            key(CONT_SELF, 11, &inv, &empty(), &bare),
            Some(Quick::Refused(_))
        ));
        assert_eq!(key(CONT_SELF, 2, &inv, &empty(), &bare), None);
    }

    /// Trading places puts the belt's stack into the container, which a crate
    /// and a carcass do not take.
    #[test]
    fn a_belt_key_never_swaps_into_what_takes_nothing() {
        use client::ui::slots::{refusal_text_in, to_belt};
        let bare = [ItemStack::default(); WEAR_SLOTS];
        let no_input = sim_core::inventory::REFUSE_M_NO_INPUT as u8;
        let (mut inv, mut cont) = (empty(), empty());
        cont[4] = stack(WOOD, 60);
        assert_eq!(
            sent(key(CONT_WORLD, 4, &inv, &cont, &bare).unwrap()).count,
            60
        );
        inv[2] = stack(HATCHET, 1);
        assert_eq!(
            key(CONT_WORLD, 4, &inv, &cont, &bare),
            Some(Quick::Refused(refusal_text_in(no_input, CONT_WORLD)))
        );
        // Your own bag trades; a carcass, the same kind, does not.
        let bag = |take_only| {
            to_belt(
                BAG,
                take_only,
                CONT_BAG,
                4,
                2,
                &catalog(),
                &inv,
                &cont,
                &bare,
            )
            .unwrap()
        };
        assert_eq!(sent(bag(false)).count, 60);
        assert_eq!(
            bag(true),
            Quick::Refused(refusal_text_in(no_input, CONT_BAG))
        );
    }

    /// **A carcass or a body is take-only too** (`World::move_item`'s
    /// mob-tagged bag): the panel knows one by its look (`WireBag::kind`),
    /// refuses a deposit, or a take that would swap the occupant in, by the
    /// sim's own `deposits_into`, and says a carcass's sentence rather than
    /// the crate's.
    #[test]
    fn a_carcass_takes_nothing_and_says_so_in_its_own_words() {
        use client::ui::slots::spoken_kind;
        use client::ui::slots::{refusal_text, refusal_text_in, take_only_bag, take_only_refused};
        use protocol::event::{WireBag, BAG_KIND_BODY, BAG_KIND_CRATE, BAG_KIND_PACK};
        let bag = |kind| WireBag {
            id: BAG,
            kind,
            ..WireBag::default()
        };
        assert!(
            take_only_bag(CONT_BAG, BAG, &[bag(1)]),
            "an animal's carcass"
        );
        assert!(
            take_only_bag(CONT_BAG, BAG, &[bag(BAG_KIND_BODY)]),
            "a body"
        );
        assert!(
            !take_only_bag(CONT_BAG, BAG, &[bag(BAG_KIND_PACK)]),
            "a pack takes"
        );
        assert!(
            !take_only_bag(CONT_BAG, BAG + 1, &[bag(1)]),
            "another bag's look"
        );
        assert!(!take_only_bag(CONT_BOX, BAG, &[bag(1)]), "only an open bag");

        let (wood, axe, none) = (stack(WOOD, 5), stack(HATCHET, 1), ItemStack::default());
        assert!(
            take_only_refused(true, CONT_SELF, CONT_BAG, wood, none),
            "a drop in"
        );
        assert!(
            take_only_refused(true, CONT_BAG, CONT_SELF, wood, axe),
            "a take onto the axe swaps the axe in"
        );
        assert!(
            !take_only_refused(true, CONT_BAG, CONT_SELF, wood, none),
            "a take"
        );
        assert!(
            !take_only_refused(false, CONT_SELF, CONT_BAG, wood, none),
            "a pack"
        );

        let no_input = sim_core::inventory::REFUSE_M_NO_INPUT as u8;
        assert!(refusal_text_in(no_input, CONT_BAG).contains("carcass"));
        // A supply crate is a bag to the sim, and no carcass to the player.
        let crate_bag = [bag(BAG_KIND_CRATE)];
        assert!(take_only_bag(CONT_BAG, BAG, &crate_bag));
        assert!(
            refusal_text_in(no_input, spoken_kind(CONT_BAG, BAG, &crate_bag)).contains("crate")
        );
        assert_eq!(spoken_kind(CONT_BAG, BAG, &[bag(1)]), CONT_BAG);
        assert_eq!(
            refusal_text_in(no_input, CONT_WORLD),
            refusal_text(no_input)
        );
    }

    /// The body is a source like any other: a right-click on a worn piece
    /// with a container open puts it in the container, which is the
    /// reference's rule (wearing is a container move, so unwearing is one
    /// too) and costs nothing here because `is_own` already groups them.
    #[test]
    fn a_right_click_on_a_worn_piece_sends_it_to_the_open_container() {
        let args = sent(quick_move(
            CONT_BAG,
            BAG,
            CONT_WEAR,
            0,
            &catalog(),
            &empty(),
            &empty(),
            &[stack(HATCHET, 1), ItemStack::default()],
        ));
        assert_eq!(
            (args.from_kind, args.to_kind, args.count),
            (CONT_WEAR, CONT_BAG, 1),
            "the body is not a source the quick-move reads"
        );
    }

    /// **The second right-click on a crate**, which is the case that broke
    /// for a day (2026-09-16, `sim_core::inventory::deposit_refused`'s
    /// backward arm). The first click lands a stack in an empty slot; the
    /// second aims at that same slot, because a quick-move merges first —
    /// and a merge *out of* a loot-only crate moves nothing into it, so it
    /// must go through. It came back `REFUSE_M_NO_INPUT` instead: *that
    /// crate gives loot and takes none*, said about a stack leaving the
    /// crate.
    ///
    /// The gate lives here as well as in `sim-core` because the panel
    /// asks the same predicate before the wire (`move_args` step 6), so
    /// the bug had two independent copies of itself and one fix. A crate
    /// is the only kind that can show it: a bag and a box take deposits,
    /// so the arm is never reached for them.
    #[test]
    fn a_second_right_click_on_a_crate_merges_instead_of_being_refused() {
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let mut inv = empty();
        // What the first right-click left: a stack of wood in the pack
        // (the grid's first slot — a quick-move never starts on the belt).
        inv[HOTBAR_SLOTS] = stack(WOOD, 20);
        let args = sent(quick_move(
            CONT_WORLD,
            BAG,
            CONT_WORLD,
            0,
            &catalog(),
            &inv,
            &cont,
            &[ItemStack::default(); WEAR_SLOTS],
        ));
        assert_eq!(
            (args.to_kind, args.to_slot as usize, args.count),
            (CONT_SELF, HOTBAR_SLOTS, 40),
            "the second take out of a crate did not merge into the pile \
             the first one made"
        );
    }

    /// An empty slot is not a gesture. Right-clicking nothing must not
    /// send a move the sim would answer `REFUSE_M_EMPTY` to.
    #[test]
    fn a_right_click_on_an_empty_slot_sends_nothing() {
        assert!(matches!(from_bag(&empty(), &empty(), 0), Quick::Refused(_)));
    }

    /// The whole stack, both ways round (NOW §0p2 4c), planned on copies of
    /// the views — the right-click's own plumbing.
    fn scatter(
        cont_kind: u8,
        from_kind: u8,
        slot: usize,
        inv: &[ItemStack; INV_SLOTS],
        cont: &[ItemStack; INV_SLOTS],
    ) -> (Quick, Vec<MoveArgs>) {
        let (mut inv, mut cont) = (*inv, *cont);
        let mut worn = [ItemStack::default(); WEAR_SLOTS];
        let mut out = Vec::new();
        let q = quick_move_stack(
            cont_kind,
            BAG,
            from_kind,
            slot,
            &catalog(),
            &mut inv,
            &mut cont,
            &mut worn,
            &mut out,
        );
        (q, out)
    }

    /// A lane with room: every move handed to it goes, into `out`.
    fn lane(out: &mut Vec<MoveArgs>) -> impl FnMut(MoveArgs) -> bool + '_ {
        |a| {
            out.push(a);
            true
        }
    }

    /// **A stack that half fits still goes across whole**: 40 wood out of a
    /// bag into a pack holding 990 tops the pile up by ten and lands the
    /// other thirty in a free grid slot — two moves from one right-click,
    /// the second planned against what the first did, so it never asks the
    /// full pile for room it no longer has.
    #[test]
    fn a_right_click_scatters_a_stack_that_half_fits() {
        let mut inv = empty();
        inv[HOTBAR_SLOTS + 2] = stack(WOOD, 990);
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let (q, moves) = scatter(CONT_BAG, CONT_BAG, 0, &inv, &cont);
        assert!(matches!(q, Quick::Send(a) if a == moves[0]));
        let got: Vec<_> = moves
            .iter()
            .map(|m| (m.to_kind, m.to_slot as usize, m.count))
            .collect();
        assert_eq!(
            got,
            vec![
                (CONT_SELF, HOTBAR_SLOTS + 2, 10),
                (CONT_SELF, HOTBAR_SLOTS, 30)
            ],
            "the rest of a half-fitting stack did not land in the first free grid slot"
        );
        assert_eq!(
            moves.iter().map(|m| m.count).sum::<u16>(),
            40,
            "the stack did not all go"
        );
    }

    /// The deposit direction is the same walk: pack wood into a box with
    /// two part-stacks and holes tops both up in slot order, then the hole.
    #[test]
    fn a_deposit_scatters_across_part_stacks_then_an_empty_slot() {
        let mut inv = empty();
        inv[HOTBAR_SLOTS] = stack(WOOD, 900);
        let mut cont = empty();
        cont[0] = stack(HATCHET, 1);
        cont[1] = stack(WOOD, 700);
        cont[3] = stack(WOOD, 950);
        let (_, moves) = scatter(CONT_BOX, CONT_SELF, HOTBAR_SLOTS, &inv, &cont);
        let got: Vec<_> = moves
            .iter()
            .map(|m| (m.to_kind, m.to_slot, m.count))
            .collect();
        assert_eq!(
            got,
            vec![(CONT_BOX, 1, 300), (CONT_BOX, 3, 50), (CONT_BOX, 2, 550)],
            "a deposit did not fill the box's piles before opening a hole"
        );
        assert!(moves
            .iter()
            .all(|m| m.from_kind == CONT_SELF && m.bag == BAG));
    }

    /// Nothing open is still one gesture, not a scatter: a use is a use,
    /// and the plan stays empty.
    #[test]
    fn a_scatter_with_nothing_open_is_the_old_gesture() {
        let mut inv = empty();
        inv[4] = stack(WOOD, 5);
        let (q, moves) = scatter(CONT_SELF, CONT_SELF, 4, &inv, &empty());
        assert_eq!(q, Quick::Use(4));
        assert!(moves.is_empty());
    }

    /// A full other side plans nothing and says why, as one right-click
    /// did.
    #[test]
    fn a_scatter_into_a_full_side_plans_nothing() {
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let full = [stack(HATCHET, 1); INV_SLOTS];
        let (q, moves) = scatter(CONT_BAG, CONT_BAG, 0, &full, &cont);
        assert!(matches!(q, Quick::Refused(_)), "got {q:?}");
        assert!(moves.is_empty());
    }

    /// **Hover-loot plans each cell against what the cells before it
    /// took.** One free grid slot (and a part pile): the first stack takes
    /// the hole, the second may only top up what is now there rather than
    /// aim at the hole again, which is the over-ask a sweep would make
    /// fifteen times a second against the client's lagging view. Only the
    /// container's own cells fire, a cell fires once on the way in, and a
    /// full pack is a sentence.
    #[test]
    fn a_sweep_plans_each_cell_against_the_last() {
        let cat = catalog();
        let mut inv = [stack(HATCHET, 1); INV_SLOTS];
        inv[HOTBAR_SLOTS + 4] = ItemStack::default();
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        cont[1] = stack(WOOD, 990);
        cont[2] = stack(HATCHET, 1);
        let worn = [ItemStack::default(); WEAR_SLOTS];
        let mut s = Sweep::arm(None, CONT_BAG, BAG, 7, &inv, &cont, &worn);
        let mut out = Vec::new();

        assert_eq!(s.over(CONT_BAG, 0, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 1);
        assert_eq!(
            (out[0].to_slot as usize, out[0].count),
            (HOTBAR_SLOTS + 4, 40)
        );

        // Resting on it, or coming back to it, sends nothing more.
        assert_eq!(s.over(CONT_BAG, 0, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 1, "a cell fired twice");

        // The second stack tops up the pile the first made: 960, not 990.
        assert_eq!(s.over(CONT_BAG, 1, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[1].to_slot as usize, out[1].count),
            (HOTBAR_SLOTS + 4, 960),
            "the second cell was planned against the stale view"
        );

        // The pack's own cells never fire: take, never give.
        assert_eq!(s.over(CONT_SELF, 0, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 2, "a sweep deposited out of the pack");

        // Nowhere left for the hatchet: said, not sent.
        assert!(s.over(CONT_BAG, 2, &cat, lane(&mut out)).is_some());
        assert_eq!(out.len(), 2);

        // Back over the first cell: empty by the copy, so silent.
        assert_eq!(s.over(CONT_BAG, 0, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 2);

        // **A new hold while two moves are unanswered keeps the plan**: the
        // views handed in are the stale ones, and a fresh copy of them
        // would aim at the hole the first move is about to fill.
        let mut again = Sweep::arm(Some(s.clone()), CONT_BAG, BAG, 8, &inv, &cont, &worn);
        let mut out2 = Vec::new();
        assert_eq!(again.over(CONT_BAG, 0, &cat, lane(&mut out2)), None);
        assert!(
            out2.is_empty(),
            "a carried-on sweep took a stack it already took"
        );

        // Once both are answered, a new hold reads the views afresh, and a
        // different container never inherits a plan.
        let mut fresh = Sweep::arm(Some(s.clone()), CONT_BAG, BAG, 9, &inv, &cont, &worn);
        assert_eq!(fresh.over(CONT_BAG, 0, &cat, lane(&mut out2)), None);
        assert_eq!(out2.len(), 1, "an answered sweep did not re-read the views");
        let other = Sweep::arm(Some(s), CONT_BOX, BAG, 8, &inv, &cont, &worn);
        assert_eq!(other.open(), (CONT_BOX, BAG));
    }

    /// **A full lane plays nothing it did not send.** The action lane
    /// holds eight and refuses the ninth; a sweep that played the refused
    /// move onto its copy anyway would think the stack gone (the cell
    /// silent for good) and owe an answer that never comes (the copy never
    /// re-read). So the moves that went are played, and the first refusal
    /// ends the cell: the move after it is neither offered nor played, even
    /// to a lane that would take it, because it was planned against a copy
    /// the refused move had already changed. What did not go is planned
    /// again when the pointer is next over the cell — the next frame, if it
    /// rests there — and the count owed is only what went.
    #[test]
    fn a_sweep_plays_only_the_moves_that_went() {
        let cat = catalog();
        let mut inv = empty();
        inv[HOTBAR_SLOTS + 2] = stack(WOOD, 990);
        inv[HOTBAR_SLOTS + 3] = stack(WOOD, 980);
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        let worn = [ItemStack::default(); WEAR_SLOTS];
        let mut s = Sweep::arm(None, CONT_BAG, BAG, 7, &inv, &cont, &worn);

        // Three moves (top up both piles, then a hole) and a lane that
        // refuses only the second: the first goes, the third is never asked.
        let (mut went, mut tried) = (Vec::new(), 0);
        let quiet = s.over(CONT_BAG, 0, &cat, |a| {
            tried += 1;
            let room = tried != 2;
            if room {
                went.push(a);
            }
            room
        });
        assert_eq!(quiet, None);
        assert_eq!(tried, 2, "the sweep kept sending past a refused move");
        assert_eq!(
            went.iter()
                .map(|m| (m.to_slot as usize, m.count))
                .collect::<Vec<_>>(),
            vec![(HOTBAR_SLOTS + 2, 10)],
            "a move after the refused one went"
        );

        // Still over the cell, the lane drained: the two that did not go
        // are asked for, and only they — a third move played onto the copy
        // would have left 20 to top up the second pile and no hole to fill.
        let mut out = Vec::new();
        assert_eq!(s.over(CONT_BAG, 0, &cat, lane(&mut out)), None);
        assert_eq!(
            out.iter()
                .map(|m| (m.to_slot as usize, m.count))
                .collect::<Vec<_>>(),
            vec![(HOTBAR_SLOTS + 3, 20), (HOTBAR_SLOTS, 10)],
            "a move the lane never took was played onto the copy, or the \
             stack was re-planned whole"
        );

        // Three went, so three answers re-read the views: a fourth owed
        // (the refused one counted) would pin this copy for the whole hold.
        let mut seen = Sweep::arm(Some(s), CONT_BAG, BAG, 10, &inv, &cont, &worn);
        let mut again = Vec::new();
        assert_eq!(seen.over(CONT_BAG, 0, &cat, lane(&mut again)), None);
        assert_eq!(
            again.len(),
            3,
            "three answers did not re-read the views: the sweep counted a \
             move the lane refused"
        );
    }

    /// **The copy is re-read once every move is answered**, not held for
    /// the whole hold: another looter takes most of a stack mid-sweep, and
    /// the next cell is asked for what is there, not for what the hold
    /// began over. While an answer is owed the copy stands, because the
    /// views are then behind the lane.
    #[test]
    fn a_sweep_rereads_the_views_once_its_moves_are_answered() {
        let cat = catalog();
        let mut inv = empty();
        let mut cont = empty();
        cont[0] = stack(WOOD, 40);
        cont[1] = stack(WOOD, 300);
        let worn = [ItemStack::default(); WEAR_SLOTS];
        let mut s = Sweep::arm(None, CONT_BAG, BAG, 7, &inv, &cont, &worn);
        let mut out = Vec::new();
        assert_eq!(s.over(CONT_BAG, 0, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 1);

        // The move landed, and someone else took 200 of the second stack.
        inv[HOTBAR_SLOTS] = stack(WOOD, 40);
        cont[0] = ItemStack::default();
        cont[1] = stack(WOOD, 100);

        // Unanswered: the copy stands (and asks for the 300 it saw).
        let mut owed = s.clone();
        owed.refresh(7, &inv, &cont, &worn);
        let mut stale = Vec::new();
        assert_eq!(owed.over(CONT_BAG, 1, &cat, lane(&mut stale)), None);
        assert_eq!(stale.iter().map(|m| m.count).collect::<Vec<_>>(), vec![300]);

        // Answered: the views are read again, and the 100 is what is asked.
        s.refresh(8, &inv, &cont, &worn);
        assert_eq!(s.over(CONT_BAG, 1, &cat, lane(&mut out)), None);
        assert_eq!(
            (out[1].to_slot as usize, out[1].count),
            (HOTBAR_SLOTS, 100),
            "the sweep over-asked from the copy it took when the hold began"
        );
        // The re-read keeps the cell it last fired: resting there is quiet.
        s.refresh(9, &inv, &cont, &worn);
        assert_eq!(s.over(CONT_BAG, 1, &cat, lane(&mut out)), None);
        assert_eq!(out.len(), 2, "a re-read made the rested-on cell fire again");
    }
}

/// **No crafting is drawn beside a container.** The recipe browser has its
/// own page now (2026-09-25), so the inventory page must not draw it at
/// all, and its quick-craft column must give way to the container (the
/// operator, 2026-09-16: *"we shouldnt show crafting"*). Both are draws, so
/// the gate is a grep for the call site — `tests/sound.rs`'s rule, and §F's:
/// the defect is a call site and not a value, and no headless test can open
/// a panel.
#[test]
fn the_craft_browser_is_behind_the_looting_check() {
    let code = inv_code();
    assert!(
        !code.contains("craft::build_browser("),
        "`inv.rs` draws the recipe browser again — it is the crafting \
         page's (`craft::build_screen`), not the inventory's"
    );
    let quick = code
        .split("craft::build_quick(")
        .next()
        .expect("the inventory page offers quick craft");
    assert!(
        quick.contains("} else if looting(core.cont_kind) {"),
        "quick craft is not behind the looting check — it would be drawn \
         beside the container the player opened"
    );
    assert!(
        !code.contains("Text::new(\"CRAFTING\")"),
        "the old constant title is still in `inv.rs`"
    );
    assert!(
        code.contains("quick_move_stack("),
        "`inv.rs` does not call the quick-move — the whole gesture is in \
         `ui::slots` and this file is the only thing that can fire it"
    );
}

// §U · the loose stack's prompt (ground items v0)
//
// Two rules. The stack the crosshair is on wins, else the nearest — and the
// take sends the pick's id (v109), so the key lifts the stack the prompt
// names. And the line names the ITEM: the sack on the ground is one generic
// mesh whatever is inside it, so the words are the only thing that says
// whether to stop.
mod take {
    use client::ui::interact::{resolve_take, resolve_take_aimed, Verb};
    use protocol::event::WireGItem;
    use sim_core::backpack::LOOT_REACH_M;
    use sim_core::movement::{quant_xz, POS_XZ_Q};

    fn at(x: f32, z: f32, id: u32, item: u16, count: u16) -> WireGItem {
        WireGItem {
            id,
            qx: quant_xz(x),
            qy: 0,
            qz: quant_xz(z),
            item,
            count,
            dir: [0; 3],
            cond: 0,
            skin: 0,
            toss: None,
        }
    }

    /// Nothing on the ground is no prompt — not an empty one.
    #[test]
    fn an_empty_island_offers_nothing() {
        let p = resolve_take(100.0, 100.0, &[]);
        assert_eq!(p.verb, Verb::None);
        assert_eq!(
            p.prompt(&protocol::ItemCatalog::EMPTY),
            "",
            "a prompt for nothing is worse than silence"
        );
    }

    /// **With no look, nearest wins.**
    #[test]
    fn the_nearest_stack_wins_without_a_look() {
        let items = [at(103.0, 100.0, 11, 3, 20), at(100.5, 100.0, 22, 5, 7)];
        let p = resolve_take(100.0, 100.0, &items);
        assert_eq!(p.verb, Verb::Take);
        assert_eq!(
            p.handle, 22,
            "the pick is not the nearest stack — the prompt would name one \
             stack and the sim's `take_nearest` would hand over another"
        );
        assert_eq!((p.item, p.count), (5, 7), "and it carries that stack");
    }

    /// **The crosshair picks between two stacks out of one barrel**: the
    /// far one when the look is on it, the near one when the look is on
    /// that, and the nearest when the look is on neither.
    #[test]
    fn the_stack_under_the_crosshair_wins() {
        let items = [at(101.0, 100.0, 1, 3, 1), at(102.0, 100.6, 2, 5, 1)];
        let eye = [100.0, 1.6, 100.0];
        let look_at = |x: f32, y: f32, z: f32| {
            let v = [x - eye[0], y - eye[1], z - eye[2]];
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            Some((eye, [v[0] / l, v[1] / l, v[2] / l]))
        };
        let far = resolve_take_aimed(100.0, 100.0, look_at(102.0, 0.15, 100.6), &items);
        assert_eq!(
            (far.handle, far.aimed),
            (2, true),
            "the far sack is aimed at"
        );
        let near = resolve_take_aimed(100.0, 100.0, look_at(101.0, 0.15, 100.0), &items);
        assert_eq!(
            (near.handle, near.aimed),
            (1, true),
            "the near sack is aimed at"
        );
        let sky = resolve_take_aimed(100.0, 100.0, Some((eye, [0.0, 1.0, 0.0])), &items);
        assert_eq!((sky.handle, sky.aimed), (1, false), "no look: the nearest");
        let behind = resolve_take_aimed(100.0, 100.0, Some((eye, [-1.0, 0.0, 0.0])), &items);
        assert_eq!(behind.handle, 1, "a stack behind the eye is never aimed at");
    }

    /// The reach is the sim's, so the prompt cannot promise a take the sim
    /// refuses for distance.
    #[test]
    fn a_stack_past_the_sims_own_arm_offers_nothing() {
        let just_in = at(100.0 + LOOT_REACH_M - 0.2, 100.0, 1, 3, 1);
        let just_out = at(100.0 + LOOT_REACH_M + 0.5, 100.0, 2, 3, 1);
        assert_eq!(
            resolve_take(100.0, 100.0, &[just_in]).verb,
            Verb::Take,
            "a stack inside the arm is takeable"
        );
        assert_eq!(
            resolve_take(100.0, 100.0, &[just_out]).verb,
            Verb::None,
            "a stack past the arm is not"
        );
    }

    /// Ties go to the lower index — `GroundItems::nearest`'s rule, so the
    /// two agree about which of two stacks on one point is picked.
    #[test]
    fn a_tie_goes_to_the_lower_index() {
        let items = [at(101.0, 100.0, 7, 1, 1), at(101.0, 100.0, 8, 1, 1)];
        assert_eq!(resolve_take(100.0, 100.0, &items).handle, 7);
    }

    /// **The line names the item and the count.** A sack holding 4 cloth
    /// and a sack holding 300 metal are the same picture, so the words are
    /// the whole of what a player acts on.
    #[test]
    fn the_prompt_names_what_is_in_the_sack() {
        let mut cat = protocol::ItemCatalog::EMPTY;
        cat.set(
            9,
            b"Metal Fragments",
            protocol::ItemRow {
                cond_max: 0,
                armor_pct: 0,
                wear_slot: 0,
                stack_max: 1000,
                ..protocol::ItemRow::EMPTY
            },
        )
        .unwrap();
        let p = resolve_take(100.0, 100.0, &[at(100.2, 100.0, 1, 9, 300)]);
        let line = p.prompt(&cat);
        assert!(line.starts_with("[E] TAKE"), "{line}");
        assert!(
            line.contains("METAL FRAGMENTS"),
            "the prompt does not name the item: {line}"
        );
        assert!(
            line.contains("×300"),
            "the prompt does not say how many: {line}"
        );
    }

    /// A name that has not dripped in yet reads as `#id` — the inventory
    /// panel's own fallback — rather than making the prompt disappear.
    #[test]
    fn an_unnamed_item_still_offers_the_take() {
        let p = resolve_take(100.0, 100.0, &[at(100.2, 100.0, 1, 42, 2)]);
        let line = p.prompt(&protocol::ItemCatalog::EMPTY);
        assert!(line.starts_with("[E] TAKE"), "{line}");
        assert!(line.contains("×2"), "{line}");
    }

    /// The quantum is the sim's: a stack's wire position is in body quanta,
    /// so the distance the prompt measures is the distance the sim measures.
    #[test]
    fn the_prompt_measures_in_the_sims_own_quanta() {
        // One quantum east: inside any arm, and proves the conversion is
        // applied rather than the raw integer being compared to metres.
        let one_q = WireGItem {
            id: 5,
            qx: quant_xz(100.0) + 1,
            qy: 0,
            qz: quant_xz(100.0),
            item: 1,
            count: 1,
            dir: [0; 3],
            cond: 0,
            skin: 0,
            toss: None,
        };
        let p = resolve_take(100.0, 100.0, &[one_q]);
        assert_eq!(p.verb, Verb::Take);
        // And the same integer read as metres would be ~3,334 m away.
        assert!(
            (one_q.qx as f32 * POS_XZ_Q - 100.0).abs() < 0.05,
            "the fixture is not one quantum away"
        );
    }
}

/// **The loose stacks are drawn, and `E` sends the pickup.** Both are
/// draws and dispatches, so the gate is a grep for the call site — §F's
/// rule: the defect is a call site, not a value.
#[test]
fn the_loose_stacks_reach_the_renderer_and_the_key() {
    let structures =
        std::fs::read_to_string("src/render/structures.rs").expect("render/structures.rs");
    assert!(
        structures.contains("core.ground_items()"),
        "`structures.rs` does not stream the loose stacks — a scattered \
         barrel would be invisible, which is the whole slice"
    );
    assert!(
        structures.contains("gitem_mesh"),
        "the loose stacks have no mesh of their own — sharing the bag's \
         would make a one-stack sack and a body's whole inventory the same \
         silhouette"
    );
    let verbs = std::fs::read_to_string("src/render/verbs.rs").expect("render/verbs.rs");
    assert!(
        verbs.contains("resolve_take_or_pull("),
        "`verbs.rs` never resolves the take pick, so the prompt can never \
         name a stack — or an arrow standing in a body"
    );
    assert!(
        verbs.contains("Verb::Take => {"),
        "`E` has no arm for a loose stack — and this is the match the \
         `--features render` gate is the only thing that compiles"
    );
}

// ---------------------------------------------------------------------------
// §V · the research table and its paper (research table v1) —
// `ui::research`, headless
//
// The table is a container, so the move verb every box takes does most of
// the work and is gated in §A. What is new is the table's opinion: which
// slot takes what, one unit into the item slot whatever the gesture, the
// line that says the sim's start refusal before the press, what a sheet is
// called and drawn as, what using one sends, and a wait bar that refuses to
// guess a start it did not see.

mod research_table {
    use client::ui::interact::{Pick, Verb};
    use client::ui::research::{
        icon_name, is_paper, stack_label, table_address, table_drop_refusal, table_grab,
        table_line, table_open, table_quick_move, table_text, use_as, TableClock, TableLine, UseAs,
    };
    use client::ui::slots::{container_name, refusal_text, Grab, Quick};
    use protocol::event::ItemCatalog;
    use protocol::ItemRow;
    use sim_core::deploy::{box_key, DeployContent, DeployDef, DeployRec, ARCH_BOX, ARCH_RESEARCH};
    use sim_core::gather::ItemStack;
    use sim_core::inventory::{CONT_BOX, CONT_SELF, REFUSE_M_BUSY, REFUSE_M_TABLE};
    use sim_core::limits::{INV_SLOTS, TICK_HZ};
    use sim_core::research::{blueprint_of, ResearchContent};

    /// The research fixture: item 4 researches for 5 of item 3, and the
    /// paper is item 11.
    const SAMPLE: u16 = 4;
    const COIN: u16 = 3;
    const PAPER: u16 = 11;
    const TABLE_ITEM: u16 = 10;
    const CX: u16 = 21;
    const CZ: u16 = 34;

    fn rc() -> ResearchContent {
        ResearchContent::probe_fixture()
    }

    fn catalog() -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        let row = |stack_max| ItemRow {
            stack_max,
            ..ItemRow::EMPTY
        };
        c.set(COIN as usize, b"Junk", row(1000)).unwrap();
        c.set(SAMPLE as usize, b"Revolver", row(1)).unwrap();
        c.set(7, b"Wood", row(1000)).unwrap();
        c.set(TABLE_ITEM as usize, b"Research Table", row(1))
            .unwrap();
        c.set(PAPER as usize, b"Blueprint", row(1)).unwrap();
        c
    }

    fn stack(item: u16, count: u16) -> ItemStack {
        ItemStack {
            item,
            count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }
    }

    fn defs(arch: u8) -> DeployContent {
        let mut dc = DeployContent::EMPTY;
        dc.defs[0] = DeployDef {
            arch,
            item: TABLE_ITEM,
            ..DeployDef::INERT
        };
        dc.def_count = 1;
        dc
    }

    fn rec() -> DeployRec {
        DeployRec {
            cx: CX,
            cz: CZ,
            level: 0,
            row: 0,
            ..DeployRec::default()
        }
    }

    fn empty() -> [ItemStack; INV_SLOTS] {
        [ItemStack::default(); INV_SLOTS]
    }

    /// A table is recognised by the deploy standing at the handle — and a
    /// box there is not one, nor is a table whose def row has not dripped.
    #[test]
    fn the_open_container_is_a_table_only_when_a_table_stands_there() {
        let h = box_key(CX, CZ, 0, 0);
        assert!(table_open(CONT_BOX, h, &[rec()], &defs(ARCH_RESEARCH), 1));
        assert!(!table_open(CONT_BOX, h, &[rec()], &defs(ARCH_BOX), 1));
        assert!(
            !table_open(CONT_BOX, h, &[rec()], &defs(ARCH_RESEARCH), 0),
            "a def past the watermark is zeroes and is not read"
        );
        assert!(!table_open(CONT_SELF, h, &[rec()], &defs(ARCH_RESEARCH), 1));
        assert_eq!(table_address(h), (CX, CZ, 0, 0), "the handle unpacks");
        assert_eq!(
            table_address(box_key(2047, 2047, 7, 15)),
            (2047, 2047, 7, 15),
            "at the grid's far corner and the last slot too"
        );
        assert_eq!(
            container_name(CONT_BOX, h, &[rec()], &defs(ARCH_RESEARCH), 1, &catalog()),
            "RESEARCH TABLE",
            "and the name bar says what it is, not BOX"
        );
    }

    /// A sheet on the GROUND names what it teaches too (v102): the wire
    /// carries the stack's `cond`, `resolve_take` copies it onto the pick,
    /// and `stamp_teaches` (what `render::verbs::take_or_pull` calls) reads
    /// it with the research table. Before, the prompt said "Blueprint" for
    /// every sheet. A blank, and anything else, keeps its own name.
    #[test]
    fn a_sheet_on_the_ground_says_which_blueprint_it_is() {
        use client::ui::interact::resolve_take;
        use protocol::event::WireGItem;
        use sim_core::movement::quant_xz;
        let (rc, cat) = (rc(), catalog());
        let take = |s: ItemStack| {
            let rec = WireGItem {
                id: 1,
                qx: quant_xz(100.0),
                qz: quant_xz(100.0),
                item: s.item,
                count: s.count,
                cond: s.cond,
                ..WireGItem::default()
            };
            let mut p = resolve_take(100.0, 100.0, &[rec]);
            p.stamp_teaches(&rc);
            p
        };
        let sheet = take(blueprint_of(&rc, SAMPLE));
        assert_eq!(sheet.teaches, Some(SAMPLE));
        assert_eq!(sheet.prompt(&cat), "[E] TAKE REVOLVER BLUEPRINT ×1");
        let blank = take(stack(PAPER, 1));
        assert_eq!(blank.teaches, None);
        assert_eq!(blank.prompt(&cat), "[E] TAKE BLUEPRINT ×1");
        assert_eq!(take(stack(7, 30)).prompt(&cat), "[E] TAKE WOOD ×30");
        // Another verb is never a sheet, whatever its fields say.
        let mut door = Pick {
            verb: Verb::Door,
            ..sheet
        };
        door.stamp_teaches(&rc);
        assert_eq!(door.teaches, None);
    }

    /// A sheet is named and drawn as what it teaches; a blank is honestly
    /// just a blueprint; anything else is itself.
    #[test]
    fn a_sheet_is_named_and_drawn_by_what_it_teaches() {
        let (rc, cat) = (rc(), catalog());
        let sheet = blueprint_of(&rc, SAMPLE);
        assert!(is_paper(&rc, sheet));
        assert_eq!(stack_label(&cat, &rc, sheet), "Revolver Blueprint");
        assert_eq!(icon_name(&cat, &rc, sheet), "Revolver");
        let blank = stack(PAPER, 1);
        assert!(is_paper(&rc, blank), "a blank is still paper");
        assert_eq!(stack_label(&cat, &rc, blank), "Blueprint");
        assert_eq!(stack_label(&cat, &rc, stack(7, 3)), "Wood");
        assert!(!is_paper(&rc, stack(7, 3)));
        assert!(
            !is_paper(&ResearchContent::EMPTY, sheet),
            "before the rows drip, nothing is paper"
        );
    }

    /// Using a slot reads paper and eats everything else — a blank
    /// included, so its refusal is the table's sentence and not food's.
    #[test]
    fn paper_is_read_and_everything_else_is_eaten() {
        let rc = rc();
        assert_eq!(use_as(&rc, blueprint_of(&rc, SAMPLE)), UseAs::Read);
        assert_eq!(use_as(&rc, stack(PAPER, 1)), UseAs::Read);
        assert_eq!(use_as(&rc, stack(7, 3)), UseAs::Consume);
        assert_eq!(use_as(&rc, ItemStack::default()), UseAs::Consume);
    }

    /// Into the item slot is one unit, whatever the button.
    #[test]
    fn a_drag_into_the_item_slot_carries_one() {
        for g in [Grab::All, Grab::Half, Grab::One, Grab::Fit(9)] {
            assert_eq!(table_grab(true, g), Grab::One);
            assert_eq!(table_grab(false, g), g, "and anywhere else is untouched");
        }
    }

    /// The drops the table refuses whatever the arithmetic, in the sim's
    /// own words — and the ones only the sim can judge are left to it.
    #[test]
    fn the_table_says_its_refusals_before_the_round_trip() {
        let rc = rc();
        let table = refusal_text(REFUSE_M_TABLE as u8);
        let busy = refusal_text(REFUSE_M_BUSY as u8);
        assert_ne!(table, "refused", "the table's refusal has a sentence");
        assert_ne!(busy, "refused", "and so does its lock");
        assert_eq!(table_drop_refusal(&rc, false, 0, SAMPLE), None);
        assert_eq!(table_drop_refusal(&rc, false, 1, COIN), None);
        assert_eq!(table_drop_refusal(&rc, false, 0, COIN), Some(table));
        assert_eq!(table_drop_refusal(&rc, false, 1, SAMPLE), Some(table));
        assert_eq!(table_drop_refusal(&rc, false, 2, COIN), Some(table));
        assert_eq!(
            table_drop_refusal(&rc, false, 0, PAPER),
            Some(table),
            "paper goes out of the table, never in"
        );
        assert_eq!(table_drop_refusal(&rc, true, 0, SAMPLE), Some(busy));
    }

    /// A right-click into a table picks the slot by what the stack is.
    #[test]
    fn a_right_click_into_the_table_picks_its_slot() {
        let (rc, cat) = (rc(), catalog());
        let h = box_key(CX, CZ, 0, 0);
        let mut inv = empty();
        inv[6] = stack(SAMPLE, 3);
        inv[7] = stack(COIN, 40);
        inv[8] = stack(7, 5);
        let mut cont = empty();
        let quick = |inv: &[ItemStack; INV_SLOTS], cont: &[ItemStack; INV_SLOTS], slot, running| {
            table_quick_move(h, running, CONT_SELF, slot, &cat, &rc, inv, cont, &[])
        };
        match quick(&inv, &cont, 6, false) {
            Quick::Send(a) => assert_eq!(
                (a.to_kind, a.to_slot, a.count),
                (CONT_BOX, 0, 1),
                "one sample, into the item slot"
            ),
            other => panic!("the sample did not go in: {other:?}"),
        }
        match quick(&inv, &cont, 7, false) {
            Quick::Send(a) => assert_eq!((a.to_slot, a.count), (1, 40), "all the coin"),
            other => panic!("the coin did not go in: {other:?}"),
        }
        cont[1] = stack(COIN, 990);
        match quick(&inv, &cont, 7, false) {
            Quick::Send(a) => assert_eq!(a.count, 10, "topped up to the room there is"),
            other => panic!("the coin did not top up: {other:?}"),
        }
        assert!(
            matches!(quick(&inv, &cont, 8, false), Quick::Refused(_)),
            "wood is neither a sample nor the coin"
        );
        cont[0] = stack(SAMPLE, 1);
        assert!(
            matches!(quick(&inv, &cont, 6, false), Quick::Refused(_)),
            "the item slot holds one thing"
        );
        assert!(
            matches!(quick(&inv, &cont, 7, true), Quick::Refused(_)),
            "and nothing moves while it runs"
        );
        // Out of the table is the ordinary quick-move, into the pack.
        match table_quick_move(h, false, CONT_BOX, 0, &cat, &rc, &inv, &cont, &[]) {
            Quick::Send(a) => assert_eq!((a.from_kind, a.to_kind), (CONT_BOX, CONT_SELF)),
            other => panic!("the sample did not come out: {other:?}"),
        }
    }

    /// The line is the sim's start check, in order, read on this side.
    #[test]
    fn the_line_under_the_slots_is_the_start_check() {
        let rc = rc();
        let mut cont = empty();
        assert_eq!(table_line(&rc, &cont, false), TableLine::Empty);
        cont[0] = stack(7, 1);
        assert_eq!(table_line(&rc, &cont, false), TableLine::NotResearchable);
        cont[0] = stack(SAMPLE, 1);
        assert_eq!(
            table_line(&rc, &cont, false),
            TableLine::Short { cost: 5, have: 0 }
        );
        cont[1] = stack(COIN, 4);
        assert_eq!(
            table_line(&rc, &cont, false),
            TableLine::Short { cost: 5, have: 4 }
        );
        cont[1] = stack(COIN, 5);
        assert_eq!(table_line(&rc, &cont, false), TableLine::Ready { cost: 5 });
        assert_eq!(table_line(&rc, &cont, true), TableLine::Running);
        cont[0] = blueprint_of(&rc, SAMPLE);
        assert_eq!(
            table_line(&rc, &cont, false),
            TableLine::Done { target: SAMPLE }
        );
        assert_eq!(
            table_text(&catalog(), TableLine::Done { target: SAMPLE }, "Junk"),
            "DONE - TAKE THE REVOLVER BLUEPRINT"
        );
        assert_eq!(
            table_text(&catalog(), TableLine::Ready { cost: 5 }, "Junk"),
            "COSTS 5 JUNK - PRESS BEGIN"
        );
    }

    /// The wait bar times only a start it saw: a table opened mid-research
    /// has no bar, one seen idle and then running does, and a different
    /// table or a finish starts the clock over.
    #[test]
    fn the_wait_is_timed_only_from_a_start_this_client_saw() {
        let ticks = 10 * TICK_HZ as u16;
        let h = box_key(CX, CZ, 0, 0);

        let mut late = TableClock::default();
        late.observe(h, true, 3.0);
        late.observe(h, true, 4.0);
        assert_eq!(
            late.fraction(4.0, ticks),
            None,
            "opened mid-research: no bar"
        );
        assert!(!late.timed());

        let mut seen = TableClock::default();
        seen.observe(h, false, 1.0);
        seen.observe(h, true, 2.0);
        assert!(seen.timed());
        assert_eq!(seen.fraction(2.0, ticks), Some(0.0));
        assert_eq!(seen.fraction(7.0, ticks), Some(0.5));
        assert_eq!(
            seen.fraction(30.0, ticks),
            Some(1.0),
            "and it stops at done"
        );

        seen.observe(h, false, 12.0);
        assert_eq!(seen.fraction(12.0, ticks), None, "a finish clears it");
        seen.observe(box_key(CX + 1, CZ, 0, 0), true, 13.0);
        assert_eq!(
            seen.fraction(13.0, ticks),
            None,
            "another table is another clock"
        );
    }

    /// The prompt names the table's two keys, and says RESEARCHING rather
    /// than offering a press the sim would refuse.
    #[test]
    fn the_table_prompt_names_its_two_keys() {
        let mut p = Pick {
            verb: Verb::Research,
            arch: ARCH_RESEARCH,
            ..Default::default()
        };
        let idle = p.prompt(&ItemCatalog::EMPTY);
        assert!(idle.contains("[E] OPEN RESEARCH TABLE"), "{idle}");
        assert!(idle.contains("[C] BEGIN"), "{idle}");
        p.lit = true;
        let busy = p.prompt(&ItemCatalog::EMPTY);
        assert!(busy.contains("[C] RESEARCHING"), "{busy}");
    }
}

/// A work's terminal says what its burn does in plain words, and which
/// items its unlock opens, once each.
#[test]
fn the_work_terminal_says_what_it_unlocks() {
    use client::ui::arc::{boost_line, quota_left, step, times, unlocked_items};
    use client_core::arc::WorkView;
    use sim_core::works::{KNOB_GATHER_PCT, KNOB_SMELT_PCT, WORK_LIT, WORK_OPEN, WORK_SEALED};
    assert_eq!(times(200), "2x");
    assert_eq!(times(150), "1.5x");
    assert_eq!(times(125), "1.25x");
    let mut w = WorkView {
        boost_knob: protocol::NO_BOOST,
        boost_pct: 100,
        ..WorkView::default()
    };
    assert_eq!(boost_line(&w), None, "no boost, no line");
    w.boost_knob = KNOB_SMELT_PCT;
    w.boost_pct = 200;
    assert_eq!(boost_line(&w).as_deref(), Some("furnaces smelt 2x as fast"));
    w.boost_knob = KNOB_GATHER_PCT;
    w.boost_pct = 150;
    assert_eq!(
        boost_line(&w).as_deref(),
        Some("every swing gathers 1.5x as much")
    );

    w.state = WORK_SEALED;
    assert_eq!(
        step(&w, 0.0),
        (0, "OPEN"),
        "a work with no tank is open or not"
    );
    w.def.fuel_max = 100;
    assert_eq!(step(&w, 0.0), (0, "BURNING"));
    w.state = WORK_OPEN;
    assert_eq!(step(&w, 0.0).0, 1);
    w.state = sim_core::works::WORK_COUNTDOWN;
    assert_eq!(step(&w, 0.0), (2, "COUNTING"));
    w.state = WORK_LIT;
    assert_eq!(step(&w, 0.0), (2, "EMBERS"), "a dry tank");
    w.fuel = 5;
    assert_eq!(step(&w, 0.0), (2, "BURNING"));
    assert_eq!(quota_left(41_200, 60_000), "18,800 more");
    assert_eq!(quota_left(60_000, 60_000), "DONE");

    let mut recipes = sim_core::craft::CraftContent::EMPTY;
    recipes.recipe_count = 3;
    for (i, (out, unlock)) in [(7u16, 2u8), (8, 0), (7, 2)].into_iter().enumerate() {
        recipes.recipes[i].output = out;
        recipes.recipes[i].unlock = unlock;
    }
    let mut vend = sim_core::vend::VendContent::EMPTY;
    vend.count = 2;
    vend.offers[0].get = 9;
    vend.offers[0].unlock = 2;
    vend.offers[1].get = 7;
    vend.offers[1].unlock = 2;
    assert_eq!(unlocked_items(2, &recipes, &vend), [7, 9]);
    assert!(
        unlocked_items(0, &recipes, &vend).is_empty(),
        "no unlock opens nothing"
    );
}

/// The STANDINGS page's words: a board's score reads as points or kills,
/// and "you" says where you stand or how to get on the board.
#[test]
fn standings_words_read_like_a_scoreboard() {
    use client::ui::arc::{board_score, standing_you, thousands};
    assert_eq!(thousands(0), "0");
    assert_eq!(thousands(98_765), "98,765");
    assert_eq!(thousands(1_000_000), "1,000,000");
    assert_eq!(board_score(1, 1_240), "1,240");
    assert_eq!(board_score(3, 1), "1 kill");
    assert_eq!(board_score(3, 12), "12 kills");
    let mut b = protocol::StandingBoard {
        board: 1,
        wipe: 7,
        ranked: 41,
        ..protocol::StandingBoard::EMPTY
    };
    assert!(standing_you(&b).contains("feed a work"));
    b.my_rank = 3;
    b.my_score = 1_240;
    assert_eq!(standing_you(&b), "YOU  stand #3 of 41 · 1,240");
    b.board = 4;
    assert_eq!(standing_you(&b), "YOU  finished #3 of 41 · 1,240");
}

/// The purse reads as what each place pays, and tells this player what it
/// means for them: the minutes still owed, what they would take, or what
/// they won.
#[test]
fn the_purse_says_what_it_pays_and_what_it_means_for_you() {
    use client::ui::arc::{prize_you, purse_line};
    let mut b = protocol::StandingBoard {
        board: 0,
        ..protocol::StandingBoard::EMPTY
    };
    assert_eq!(purse_line(&b), None, "no purse, no line");
    assert_eq!(prize_you(&b), None);
    b.set_purse("ORBS", &[500, 300, 1_000]);
    assert_eq!(
        purse_line(&b).as_deref(),
        Some("PURSE  #1 500 · #2 300 · #3 1,000 ORBS")
    );
    b.min_minutes = 120;
    b.my_minutes = 119;
    assert_eq!(
        prize_you(&b).as_deref(),
        Some("play 1 more minute this wipe to be paid")
    );
    b.my_minutes = 120;
    assert_eq!(
        prize_you(&b).as_deref(),
        Some("climb into the top 3 to be paid")
    );
    b.my_prize = 300;
    assert_eq!(
        prize_you(&b).as_deref(),
        Some("if the wipe ended now: 300 ORBS to your wallet")
    );
    let mut last = protocol::StandingBoard {
        board: 4,
        my_prize: 350,
        ..protocol::StandingBoard::EMPTY
    };
    last.set_purse("ORBS", &[]);
    assert_eq!(
        prize_you(&last).as_deref(),
        Some("YOU WON 350 ORBS — it goes to your wallet")
    );
}

/// THE EXCHANGE's way out: shut, unarmed, room left, the limit reached; and
/// EXTRACT lights only when something can actually leave.
#[test]
fn the_way_out_says_whether_anything_can_leave() {
    use client::ui::arc::{can_extract, exit_lines, exit_room};
    let mut b = protocol::BankView {
        work: 4,
        fee_pct: 2,
        cap: 1_500,
        ..protocol::BankView::default()
    };
    assert_eq!(exit_lines(&b).0, "NOTHING LEAVES UNTIL IT IS LIT");
    assert!(!can_extract(&b, 10), "shut");
    b.open = true;
    assert_eq!(exit_lines(&b).0, "0 / 1,500 JUNK OUT THIS WIPE · FEE 2%");
    assert_eq!(exit_room(&b), "1,500 more may leave");
    assert!(can_extract(&b, 10));
    assert!(!can_extract(&b, 0), "nothing carried");
    b.taken = 1_500;
    b.credited = 1_470;
    assert_eq!(exit_room(&b), "your limit is reached");
    assert!(!can_extract(&b, 10));
    assert_eq!(
        exit_lines(&b).1,
        "1,470 JUNK credited — paid to your wallet after the wipe"
    );
    b.cap = 0;
    b.taken = 0;
    assert_eq!(exit_lines(&b).0, "THIS ISLAND PAYS NOTHING OUT");
    b.pays = true;
    assert_eq!(
        exit_lines(&b).0,
        "SIGN IN WITH A WALLET TO TAKE JUNK OUT",
        "an island that pays, seen by a guest"
    );
}

// ---------------------------------------------------------------------------
// §W · the surge toast — "THE VERDIGRIS SURGES" when a live work climbs the
// island's fel tier, and never for the climb a join's drip reads.

mod surge {
    use client::ui::arc::SurgeWatch;
    use client_core::arc::ArcView;
    use sim_core::works::{WORK_LIT, WORK_OPEN, WORK_SEALED};

    /// An island of one act-I and two act-II works, every row arrived, each
    /// in `states`, and `synced` as given.
    fn arc(states: [u8; 3], synced: bool) -> ArcView {
        let mut a = ArcView {
            count: 3,
            ..ArcView::default()
        };
        for (i, (w, s)) in a.works.iter_mut().zip(states).enumerate() {
            w.known = true;
            w.def.act = if i == 0 { 1 } else { 2 };
            w.state = s;
            w.synced = synced;
        }
        a
    }

    const A: [u8; 3] = [WORK_SEALED, WORK_SEALED, WORK_SEALED];
    const B: [u8; 3] = [WORK_LIT, WORK_OPEN, WORK_SEALED];
    const C: [u8; 3] = [WORK_LIT, WORK_LIT, WORK_LIT];

    #[test]
    fn a_join_never_surges() {
        let mut w = SurgeWatch::default();
        // The rows drip in sealed, an event lands mid-drip, the states land
        // at tier B: the island was already there.
        assert!(!w.step(&arc(A, false), false));
        assert!(!w.step(&arc(B, false), true));
        assert!(!w.step(&arc(B, true), true));
        assert!(!w.step(&arc(B, true), false));
    }

    #[test]
    fn a_live_work_surges_once() {
        let mut w = SurgeWatch::default();
        assert!(!w.step(&arc(A, true), false), "the baseline is silent");
        assert!(w.step(&arc(B, true), true), "A to B on a work event");
        assert!(!w.step(&arc(B, true), false), "once");
        assert!(w.step(&arc(C, true), true), "B to C surges again");
    }

    #[test]
    fn the_event_may_land_a_frame_before_the_state() {
        let mut w = SurgeWatch::default();
        assert!(!w.step(&arc(A, true), false));
        assert!(
            !w.step(&arc(A, true), true),
            "the event, the tier not yet moved"
        );
        assert!(w.step(&arc(B, true), false), "the state a frame later");
    }

    #[test]
    fn a_rise_with_no_event_is_adopted_silently() {
        let mut w = SurgeWatch::default();
        assert!(!w.step(&arc(A, true), false));
        assert!(!w.step(&arc(B, true), false), "no work event behind it");
        assert!(!w.step(&arc(B, true), true), "an event with no rise");
    }

    /// An event long past does not arm a later climb.
    #[test]
    fn an_old_event_does_not_arm_a_later_climb() {
        let mut w = SurgeWatch::default();
        assert!(!w.step(&arc(A, true), false));
        assert!(!w.step(&arc(A, true), true));
        for _ in 0..client::ui::arc::SURGE_ARM_FRAMES {
            assert!(!w.step(&arc(A, true), false));
        }
        assert!(!w.step(&arc(B, true), false), "the arm had run out");
    }

    #[test]
    fn a_rejoin_takes_a_fresh_baseline() {
        let mut w = SurgeWatch::default();
        assert!(!w.step(&arc(A, true), false));
        // Disconnected: the arc is gone, then a new shard syncs at tier C.
        assert!(!w.step(&ArcView::default(), false));
        assert!(!w.step(&arc(C, false), true));
        assert!(!w.step(&arc(C, true), true));
    }
}

// ---------------------------------------------------------------------------
// Run conditions and the main thread.
//
// Bevy 0.18 evaluates a run condition on whichever thread the executor is on,
// and a condition that takes `NonSend` aborts the client the first time it is
// evaluated off the main one. `structures::structures_changed` took
// `Option<NonSend<Net>>` and every desktop join panicked as the world started
// building (2026-10-21) — invisible to clippy, to every headless test (no
// session, so the `Option` was always `None`) and to the loot suites that
// drive the same condition. A grep, because the defect is a signature.

/// No named run condition in the render path takes a non-send resource.
#[test]
fn no_run_condition_takes_a_non_send_resource() {
    let files = render_sources();
    let all: String = files.iter().map(|(_, t)| t.as_str()).collect();
    let mut names: Vec<&str> = Vec::new();
    for (_, text) in &files {
        for (i, _) in text.match_indices(".run_if(") {
            let rest = &text[i + ".run_if(".len()..];
            let path: &str = rest
                .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
                .next()
                .unwrap_or("");
            // Only a bare name: `in_state(..)`, `a.or(b)` and closures are
            // Bevy's own or inline, and inline ones are read in review.
            if path.is_empty() || !rest[path.len()..].starts_with(')') {
                continue;
            }
            let name = path.rsplit("::").next().unwrap_or(path);
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    assert!(
        names.contains(&"structures_changed") && names.len() >= 3,
        "the scan found too few conditions to mean anything: {names:?}"
    );
    for name in &names {
        let needle = format!("fn {name}(");
        for (at, _) in all.match_indices(&needle) {
            let sig = &all[at..];
            let sig = &sig[..sig.find('{').unwrap_or(sig.len())];
            assert!(
                !sig.contains("NonSend"),
                "run condition `{name}` takes a non-send resource, and Bevy runs \
                 conditions off the main thread: copy what it needs into a `Send` \
                 resource (`feed::drain` does this for `Feed`) and read that\n{sig}"
            );
        }
    }
}

/// A work counting down leads the banner over an open one, its bar runs
/// with the clock, and its lines say when it opens and that nothing more
/// goes in (THE SEVERED GATE, wire v156).
#[test]
fn a_counting_work_leads_the_banner_and_says_when_it_opens() {
    use client::ui::arc::{banner, countdown_pm, event_line, state_line, todo_line};
    use client_core::arc::ArcView;
    use sim_core::limits::TICK_HZ;
    use sim_core::works::{WorkInput, WORK_COUNTDOWN, WORK_EV_COUNTDOWN, WORK_EV_LIT, WORK_OPEN};
    let hour = 3600 * TICK_HZ as u64;
    let mut a = ArcView {
        count: 2,
        ..ArcView::default()
    };
    for w in a.works.iter_mut().take(2) {
        w.known = true;
        w.synced = true;
        w.def.n_inputs = 1;
        w.def.inputs[0] = WorkInput { item: 1, need: 10 };
    }
    a.works[0].state = WORK_OPEN;
    a.works[0].got[0] = 9;
    let gate = &mut a.works[1];
    gate.def.act = 3;
    gate.def.countdown = 12 * hour;
    gate.def.fuel_max = 0;
    gate.state = WORK_COUNTDOWN;
    gate.got[0] = 10;
    gate.lights_at = (20 * hour) as u32;
    let name = b"THE SEVERED GATE";
    gate.name[..name.len()].copy_from_slice(name);
    gate.name_len = name.len() as u8;

    let now = 14.0 * hour as f64;
    let b = banner(&a, now).expect("a banner");
    assert_eq!(b.title, "ACT III · THE GATE");
    assert_eq!(b.line, "THE SEVERED GATE · COUNTING DOWN · opens in 6 h");
    assert_eq!(b.pm, Some(500), "half the countdown has run");
    assert_eq!(countdown_pm(&a.works[0], now), None);
    assert_eq!(state_line(&a.works[1], now), "COUNTING DOWN · opens in 6 h");
    assert!(
        todo_line(&a.works[1], now).contains("nothing more goes in"),
        "{}",
        todo_line(&a.works[1], now)
    );
    assert_eq!(
        event_line(&a, 1, WORK_EV_COUNTDOWN as u8, None).as_deref(),
        Some("THE SEVERED GATE IS COUNTING DOWN — it opens on its own hour")
    );
    assert_eq!(
        event_line(&a, 1, WORK_EV_LIT as u8, None).as_deref(),
        Some("THE SEVERED GATE HAS OPENED — the landmarks' vaults are unsealed"),
        "a work with no tank opens rather than burns"
    );
    // A convoy's `by` is its code, never a player's name.
    use client::ui::arc::feed_line;
    use sim_core::works::{CONVOY_IN, CONVOY_OUT, WORK_EV_CONVOY};
    let convoy = WORK_EV_CONVOY as u8;
    // One setting out names its road, by the sim's own compass.
    for (dx, dz, road) in [
        (3.0, 90.0, "NORTH"),
        (-60.0, 70.0, "NORTH-EAST"),
        (0.0, -90.0, "SOUTH"),
        (50.0, 9.0, "WEST"),
    ] {
        let by = CONVOY_OUT | sim_core::convoy::point(dx, dz) << 8;
        assert_eq!(
            feed_line(&a, 1, convoy, by, None, false),
            Some(format!(
                "A CONVOY IS ON THE {road} ROAD TO THE SEVERED GATE — see it in, or take what it \
                 carries"
            ))
        );
    }
    assert_eq!(
        feed_line(&a, 1, convoy, CONVOY_IN, None, false).as_deref(),
        Some("THE CONVOY IS IN AT THE SEVERED GATE")
    );
}

/// The panel counts down to the tick the next convoy sets out on, while one
/// will: not for a work none feeds, a shut one, or one whose own hour comes
/// first.
#[test]
fn the_panel_says_when_the_next_convoy_sets_out() {
    use client::ui::arc::next_convoy;
    use sim_core::works::{WORK_COUNTDOWN, WORK_OPEN};
    let hour = 3600 * u64::from(sim_core::limits::TICK_HZ);
    let mut w = client_core::arc::WorkView {
        known: true,
        state: WORK_OPEN,
        convoy_every: (2 * hour) as u32,
        ..Default::default()
    };
    w.def.opens_at = 48 * hour;
    w.def.fallback_at = 96 * hour;
    w.def.countdown = 6 * hour;
    let at = |w: &client_core::arc::WorkView, h: f64| next_convoy(w, h * hour as f64);
    let says = |h| at(&w, h).unwrap_or_default();
    assert_eq!(says(48.0), "NEXT CONVOY IN 2 h");
    assert_eq!(says(48.0 + 2.0 / 3.0), "NEXT CONVOY IN 1 h 20 m");
    assert_eq!(says(49.99), "NEXT CONVOY IN 1 m");
    assert_eq!(says(50.0), "NEXT CONVOY IN 2 h", "it has just gone");
    assert_eq!(says(88.5), "", "at 90 it is counting down");
    let none = client_core::arc::WorkView {
        convoy_every: 0,
        ..w
    };
    assert_eq!(at(&none, 49.0), None);
    w.state = WORK_COUNTDOWN;
    assert_eq!(at(&w, 49.0), None);
}

/// THE BROKEN CROWN's words, phase by phase, off its row and the clock
/// alone; the last hour is the island's, by the wipe the finale hangs on.
#[test]
fn the_crown_says_what_hour_it_is() {
    use client::ui::arc::{banner, feed_line, finale, focus, state_line, step, todo_line, Finale};
    use client_core::arc::ArcView;
    use sim_core::limits::TICK_HZ;
    use sim_core::works::{
        WorkInput, LAST_LEAD_TICKS, WORK_COUNTDOWN, WORK_EV_COUNTDOWN, WORK_EV_EMBERS, WORK_EV_LIT,
        WORK_LIT, WORK_OPEN, WORK_SEALED,
    };
    let sec = TICK_HZ as f64;
    let hour = 3600.0 * sec;
    let mut a = ArcView {
        count: 2,
        ..ArcView::default()
    };
    for (w, name) in a
        .works
        .iter_mut()
        .zip([&b"THE CRUCIBLE"[..], b"THE BROKEN CROWN"])
    {
        w.known = true;
        w.synced = true;
        w.name[..name.len()].copy_from_slice(name);
        w.name_len = name.len() as u8;
    }
    // A lit work with a dry tank, which the sleeping crown must not hide.
    a.works[0].state = WORK_LIT;
    a.works[0].def.act = 2;
    a.works[0].def.fuel_max = 1000;
    let c = &mut a.works[1];
    c.def.act = 4;
    c.def.n_inputs = 1;
    c.def.inputs[0] = WorkInput { item: 1, need: 10 };
    c.def.opens_at = (144.0 * hour) as u64;
    c.def.fallback_at = (168.0 * hour) as u64;
    c.def.countdown = (24.0 * hour) as u64;
    c.def.ends = true;
    let at = 168.0 * hour;
    let end = at + LAST_LEAD_TICKS as f64;

    let line = |a: &ArcView, now: f64| {
        let b = banner(a, now).expect("a banner");
        (b.title, b.line, b.pm)
    };
    assert_eq!(focus(&a, 100.0 * hour).map(|(k, _)| k), Some(0));
    assert_eq!(focus(&a, 121.0 * hour).map(|(k, _)| k), Some(1));
    assert_eq!(
        state_line(&a.works[1], 90.0 * hour),
        "SEALED · wakes in 2 d 6 h"
    );
    assert_eq!(step(&a.works[1], 90.0 * hour), (0, "FED"));

    a.works[1].state = WORK_OPEN;
    a.works[1].got[0] = 4;
    assert_eq!(finale(&a.works[1], at - hour), Some(Finale::Feeding));
    assert_eq!(
        line(&a, at - 5.0 * hour).1,
        "THE BROKEN CROWN · 40% · its hour is in 5 h"
    );
    assert_eq!(
        line(&a, end - 2_467.0 * sec),
        (
            "THE ISLAND ENDS IN 41:07".into(),
            "THE BROKEN CROWN · 40% · its hour is in 39:52".into(),
            Some(400)
        )
    );
    assert!(todo_line(&a.works[1], at - 5.0 * hour).contains("Leave one short"));
    // Its hour, unfed: over at once, whatever state the server last sent.
    for state in [WORK_OPEN, WORK_SEALED] {
        a.works[1].state = state;
        assert_eq!(finale(&a.works[1], at), Some(Finale::Failed));
        assert_eq!(step(&a.works[1], at), (2, "DARK"));
        assert_eq!(
            line(&a, end - 60.0 * sec),
            (
                "THE ISLAND ENDS IN 1:00".into(),
                "THE BROKEN CROWN · NOTHING WENT · it was not fed".into(),
                (state == WORK_OPEN).then_some(400)
            )
        );
    }
    a.works[1].got[0] = 10;
    a.works[1].state = WORK_COUNTDOWN;
    a.works[1].lights_at = at as u32;
    assert_eq!(step(&a.works[1], at - hour), (2, "FED"));
    assert_eq!(
        line(&a, at - 12.0 * hour),
        (
            "ACT IV · DESCENT".into(),
            "THE BROKEN CROWN · FED · goes in 12 h".into(),
            Some(500)
        )
    );
    for state in [WORK_COUNTDOWN, WORK_LIT] {
        a.works[1].state = state;
        assert_eq!(finale(&a.works[1], at), Some(Finale::Went));
        assert_eq!(step(&a.works[1], at), (2, "WENT"));
        assert_eq!(state_line(&a.works[1], at), "IT WENT");
    }
    assert_eq!(line(&a, end + sec).0, "THE ISLAND ENDS NOW");
    assert_eq!(line(&a, end + 90.0 * sec).0, "ACT IV · DESCENT");

    let said = |a: &ArcView, what: u32, who, aboard| {
        feed_line(a, 1, what as u8, 7, who, aboard).expect("a line")
    };
    assert_eq!(
        said(&a, WORK_EV_COUNTDOWN, Some("HAZEL"), false),
        "THE BROKEN CROWN IS COUNTING DOWN — HAZEL put the last in"
    );
    assert_eq!(said(&a, WORK_EV_LIT, None, true), "IT TOOK YOU");
    assert_eq!(said(&a, WORK_EV_LIT, None, false), "IT WENT WITHOUT YOU");
    assert!(said(&a, WORK_EV_EMBERS, None, true).starts_with("NOTHING WENT"));

    // No wipe posted: nothing ends and nobody is taken.
    a.works[1].def.ends = false;
    assert_eq!(line(&a, at - 60.0 * sec).0, "ACT IV · DESCENT");
    assert_eq!(said(&a, WORK_EV_LIT, None, true), "THE BROKEN CROWN WENT");
}

/// Every act-II work lit and the Gate open: the banner follows the tank
/// burning lowest, not the Gate (whose tankless 0% would hold it for the
/// rest of the wipe). The Gate leads only when nothing else is lit.
#[test]
fn the_open_gate_gives_the_banner_back_to_the_lowest_tank() {
    use client::ui::arc::{banner, focus};
    use client_core::arc::ArcView;
    use sim_core::works::{WORK_LIT, WORK_SEALED};
    let mut a = ArcView {
        count: 4,
        ..ArcView::default()
    };
    let rows: [(&[u8], u8, u32, u32); 4] = [
        (b"THE FORGE", 2, 1000, 500),
        (b"THE CRUCIBLE", 2, 1000, 100),
        (b"THE LANTERN", 2, 1000, 800),
        (b"THE SEVERED GATE", 3, 0, 0),
    ];
    for (w, (name, act, fuel_max, fuel)) in a.works.iter_mut().zip(rows) {
        w.known = true;
        w.synced = true;
        w.state = WORK_LIT;
        w.def.act = act;
        w.def.fuel_max = fuel_max;
        w.fuel = fuel;
        w.name[..name.len()].copy_from_slice(name);
        w.name_len = name.len() as u8;
    }
    let b = banner(&a, 0.0).expect("a banner");
    assert_eq!(b.title, "ACT IV · DESCENT");
    assert_eq!(b.line, "THE CRUCIBLE · BURNING · tank 10%");
    assert_eq!(b.pm, Some(100));

    // A tank run dry is the lowest of all.
    a.works[2].fuel = 0;
    assert_eq!(focus(&a, 0.0).map(|(i, _)| i), Some(2));
    assert_eq!(
        banner(&a, 0.0).expect("a banner").line,
        "THE LANTERN · EMBERS · its tank is dry"
    );

    // With nothing else lit, the open Gate has it.
    for w in a.works.iter_mut().take(3) {
        w.state = WORK_SEALED;
        w.known = false;
    }
    assert_eq!(focus(&a, 0.0).map(|(i, _)| i), Some(3));
    assert_eq!(
        banner(&a, 0.0).expect("a banner").line,
        "THE SEVERED GATE · OPEN · for the rest of the wipe"
    );
}

/// The Gate opening, by quota or on its own hour, says the vaults are
/// unsealed; a tankless work before act III and a tanked one do not.
#[test]
fn the_gate_opening_says_the_vaults_are_unsealed() {
    use client::ui::arc::{event_line, VAULTS_CLAUSE};
    use client_core::arc::ArcView;
    use sim_core::works::{WORK_EV_FALLBACK, WORK_EV_LIT};
    let mut a = ArcView {
        count: 3,
        ..ArcView::default()
    };
    let rows: [(&[u8], u8, u32); 3] = [
        (b"THE SEVERED GATE", 3, 0),
        (b"THE DOOR", 2, 0),
        (b"THE CRUCIBLE", 2, 1000),
    ];
    for (w, (name, act, fuel_max)) in a.works.iter_mut().zip(rows) {
        w.known = true;
        w.def.act = act;
        w.def.fuel_max = fuel_max;
        w.name[..name.len()].copy_from_slice(name);
        w.name_len = name.len() as u8;
    }
    assert_eq!(
        event_line(&a, 0, WORK_EV_LIT as u8, Some("ana")).as_deref(),
        Some("THE SEVERED GATE HAS OPENED — the landmarks' vaults are unsealed")
    );
    assert_eq!(
        event_line(&a, 0, WORK_EV_FALLBACK as u8, None).as_deref(),
        Some("THE SEVERED GATE HAS OPENED ON ITS OWN — the landmarks' vaults are unsealed")
    );
    assert_eq!(
        event_line(&a, 1, WORK_EV_LIT as u8, None).as_deref(),
        Some("THE DOOR HAS OPENED")
    );
    let tanked = event_line(&a, 2, WORK_EV_LIT as u8, None).expect("a line");
    assert!(!tanked.contains(VAULTS_CLAUSE), "{tanked}");
}

/// An opened world container is titled by what stands at its cell: a
/// landmark's vault says VAULT, not CRATE.
#[test]
fn a_world_container_is_titled_by_what_stands_there() {
    use client::ui::slots::{container_title, world_container_title};
    use sim_core::inventory::CONT_WORLD;
    use sim_core::terrain::Occupant;
    assert_eq!(world_container_title(Occupant::Vault), "VAULT");
    assert_eq!(world_container_title(Occupant::EliteCrate), "ELITE CRATE");
    assert_eq!(world_container_title(Occupant::FoodCrate), "FOOD BOX");
    assert_eq!(world_container_title(Occupant::CacheSlot), "CACHE");
    assert_eq!(world_container_title(Occupant::GreenCrate), "GREEN CRATE");
    assert_eq!(world_container_title(Occupant::BlueCrate), "BLUE CRATE");
    for o in [Occupant::CrateSlot, Occupant::None] {
        assert_eq!(world_container_title(o), container_title(CONT_WORLD));
        assert_eq!(world_container_title(o), "CRATE");
    }
}

/// The `[E] OPEN` prompt names a world container by the panel's own title,
/// for every occupant that opens one: the prompt said OPEN CRATE over a
/// panel titled CACHE, FOOD BOX or VAULT until both read one function.
#[test]
fn a_world_containers_prompt_names_what_its_panel_says() {
    use client::ui::interact::{Pick, Verb};
    use client::ui::slots::world_container_title;
    use protocol::event::ItemCatalog;
    use sim_core::limits::MAX_LOOT_TABLES;
    use sim_core::terrain::Occupant;
    use sim_core::worldcont::{occupant_of, table_of};
    let mut seen = 0;
    for table in 0..MAX_LOOT_TABLES {
        let o = occupant_of(table);
        if o == Occupant::None {
            continue;
        }
        assert_eq!(table_of(o), Some(table), "{o:?}");
        let p = Pick {
            verb: Verb::Crate,
            occupant: o as u8,
            // The Gate is open, so a vault opens rather than saying SEALED.
            lit: true,
            ..Default::default()
        };
        assert_eq!(
            p.prompt(&ItemCatalog::EMPTY),
            format!("[E] OPEN {}", world_container_title(o)),
            "{o:?}"
        );
        seen += 1;
    }
    // Crate, cache, green, blue, elite, food box, vault.
    assert_eq!(seen, 7);
}

/// A landmark's vault says SEALED until THE SEVERED GATE is open, and then
/// opens like a crate; every other crate's prompt is unmoved.
#[test]
fn a_vault_says_sealed_until_the_gate_opens() {
    use client::ui::interact::{Pick, Verb, VAULT_SEALED_LINE};
    use protocol::event::ItemCatalog;
    use sim_core::terrain::Occupant;
    let mut p = Pick {
        verb: Verb::Crate,
        occupant: Occupant::Vault as u8,
        ..Default::default()
    };
    assert_eq!(p.prompt(&ItemCatalog::EMPTY), VAULT_SEALED_LINE);
    p.lit = true;
    assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] OPEN VAULT");
    p.occupant = Occupant::CrateSlot as u8;
    p.lit = false;
    assert_eq!(p.prompt(&ItemCatalog::EMPTY), "[E] OPEN CRATE");
}
