//! `test_content` (CLAUDE.md wall 7, CONTENT.md §0): the repo's shipped
//! `content/` loads, validates, holds every balance band, and hashes
//! stably — and the validator provably refuses the bug classes it claims
//! to: orphan refs, duplicate ids, unknown fields (the never-table at the
//! schema layer), and band breaks.

use content::schema::WeaponKind;
use content::Content;
use std::path::Path;

fn content_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../content")
}

/// The shipped set, as owned (name, text) pairs tests can mutate.
fn sources() -> Vec<(&'static str, String)> {
    content::FILES
        .iter()
        .map(|f| {
            let text = std::fs::read_to_string(content_dir().join(f))
                .unwrap_or_else(|e| panic!("read {f}: {e}"));
            (*f, text)
        })
        .collect()
}

fn build(sources: &[(&'static str, String)]) -> Result<Content, String> {
    let borrowed: Vec<(&str, &str)> = sources.iter().map(|(n, t)| (*n, t.as_str())).collect();
    Content::from_sources(&borrowed)
}

/// Mutate one file's text and expect the set to be refused with `phrase`
/// in the error — a green here is the validator catching it, loudly.
fn refuses(file: &str, from: &str, to: &str, phrase: &str) {
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == file).expect(file);
    assert!(
        entry.1.contains(from),
        "test fixture rot: `{from}` not in {file}"
    );
    entry.1 = entry.1.replace(from, to);
    let err = build(&srcs).expect_err(&format!("{file}: `{to}` was accepted"));
    assert!(
        err.contains(phrase),
        "{file}: expected error containing `{phrase}`, got: {err}"
    );
}

/// The same, one stage later: content the *validator* is happy with and the
/// **bake** refuses. Its own helper because the two stages answer different
/// questions — `validate` asks whether the data is coherent, `bake` asks
/// whether the sim can represent it, and a limit that belongs to the sim's
/// machinery (a table width, a sampler's step) has no business being a
/// validation rule.
fn refuses_bake(file: &str, from: &str, to: &str, phrase: &str) {
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == file).expect(file);
    assert!(
        entry.1.contains(from),
        "test fixture rot: `{from}` not in {file}"
    );
    entry.1 = entry.1.replace(from, to);
    let c = build(&srcs)
        .unwrap_or_else(|e| panic!("{file}: `{to}` should reach the bake, but validate said: {e}"));
    let err = c
        .bake_combat()
        .expect_err(&format!("{file}: `{to}` was baked"));
    assert!(
        err.contains(phrase),
        "{file}: expected bake error containing `{phrase}`, got: {err}"
    );
}

/// The two recovery globals reach the sim, which is the disease this row
/// was written to avoid — a column nothing bakes is a number that looks
/// tuned and does nothing.
///
/// It used to cite `headshot_pct` as the live instance of that. **It is
/// not one any more** (headshot v0): `bake_ranged` carries it and
/// `the_headshot_column_reaches_the_sim` below is its own version of this
/// check. The example moved, the rule did not.
///
/// It pins the *wiring* and not the values — asserting 15 and 10 here
/// would make a balance pass red for no reason, and `CONTENT.md` §4's
/// bands are what decide whether a value may land.
#[test]
fn the_arrow_recovery_globals_reach_the_sim() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped content must bake");
    assert_eq!(
        u32::from(cc.arrow_break_pct),
        c.balance.globals.arrow_break_pct,
        "the break chance the sim rolls is not the one the file declares"
    );
    assert_eq!(
        cc.arrow_lodge_ticks,
        c.balance.globals.arrow_lodge_s * sim_core::limits::TICK_HZ,
        "the lodge the sim waits out is not the file's seconds at TICK_HZ"
    );
}

/// **The headshot column reaches the sim**, which it did not for the whole
/// life of this crate: `headshot_pct` was parsed, pinned to exactly the
/// band and folded into the content hash while `bake_ranged` dropped it one
/// line before `RangedDef` could hold it (`reference/PROJECTILES.md` §9.4).
/// A number that is validated, banded and hashed *looks* enforced from
/// every direction except the only one that matters.
///
/// It pins the **wiring** and not the value — asserting `2` here would turn
/// a balance pass red for no reason, and `CONTENT.md` §4's bands plus
/// `balance.rs`'s exact-equality check are what decide whether a value may
/// land. What it asserts is that every ranged row the file declares arrives
/// in the sim's table carrying the file's own number, whatever that is.
///
/// The bow, the crossbow and the revolver — every `WeaponKind` that bakes
/// through `bake_ranged`. Melee is deliberately absent: `MeleeDef` has no
/// such field and `sim-core`'s `tests/headshot.rs` is where that decision
/// is written down and gated.
///
/// Mutant watched red: `head_pct: 100` hard-coded at the bake.
#[test]
fn the_headshot_column_reaches_the_sim() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped content must bake");
    let mut checked = 0;
    for w in &c.weapons {
        let idx = c.item_index(&w.id).expect("own id resolves") as usize;
        if cc.ranged[idx].damage == 0 {
            continue; // melee or a throwable: no ranged row to carry it
        }
        assert_eq!(
            u32::from(cc.ranged[idx].head_pct),
            w.headshot_pct,
            "`{}` declares headshot_pct {} and the sim's table says {}",
            w.id,
            w.headshot_pct,
            cc.ranged[idx].head_pct
        );
        assert_eq!(
            u32::from(cc.ranged[idx].limb_pct),
            w.limb_pct,
            "`{}` declares limb_pct {} and the sim's table says {}",
            w.id,
            w.limb_pct,
            cc.ranged[idx].limb_pct
        );
        checked += 1;
    }
    assert!(
        checked >= 3,
        "the file ships a bow, a crossbow and a revolver: only {checked} \
         ranged rows reached the table, so this passed by finding nothing"
    );
}

/// Both ends of the ladder are pinned to a band, and the band is what
/// stops a data edit from moving the shape of a fight.
///
/// **The TTK band says nothing about either end**, which is why this
/// exists as a second check rather than a comment: `hits_to_kill` is
/// measured on *body* hits, so `[bands] ttk_firearm` is green whether a
/// leg is worth 100% or 1% of the column. `balance.rs` refuses a row that
/// disagrees with `[bands] headshot_pct` / `limb_pct`, and this asserts
/// the two the shipped file actually carries — so the values are here in
/// one place rather than spread over eleven rows nobody diffs.
///
/// The throwable is skipped by `balance.rs` (a blast has no anatomy) and
/// carries the identities at both ends; that is asserted too, because
/// "skipped by the band" and "unset" look identical in a TOML file.
///
/// **This check cannot see a weakened predicate**, and that is measured
/// rather than assumed: `balance.rs`'s `!=` mutated to `<` survived it and
/// every other gate in the workspace. Asserting that the data agrees with
/// the band says nothing about what happens when it disagrees, so
/// `the_body_part_ladder_refuses_what_it_names` is the other half and the
/// two are only useful together.
///
/// Mutant watched red: the shipped `[bands] limb_pct` moved off 50.
#[test]
fn the_body_part_ladder_is_the_band_on_every_row() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let b = &c.balance.bands;
    assert_eq!(
        b.headshot_pct,
        [150, 200],
        "the head is Rust's: x1.5 for an arrow, x2 for the rest"
    );
    assert_eq!(b.limb_pct, 50, "and the leg its x0.5, as a percent");
    let mut banded = 0;
    let mut opted_out = 0;
    for w in &c.weapons {
        if matches!(w.kind, WeaponKind::Throwable) {
            assert_eq!(
                (w.headshot_pct, w.limb_pct),
                (100, 100),
                "`{}` is a throwable and must carry both identities",
                w.id
            );
            opted_out += 1;
            continue;
        }
        // Rust's arrows are x1.5 on every bow; everything else is x2.
        let head = if matches!(w.kind, WeaponKind::Bow) {
            150
        } else {
            200
        };
        assert_eq!(
            (w.headshot_pct, w.limb_pct),
            (head, b.limb_pct),
            "`{}` is off the ladder",
            w.id
        );
        banded += 1;
    }
    assert!(banded >= 10, "only {banded} banded rows: the file shrank");
    assert_eq!(
        opted_out, 4,
        "four throwables ship: the satchel, the beancan, the F1 and C4"
    );
}

/// The ladder's refusals, driven from the file rather than from the
/// predicate — because the check above **cannot see a weakened one.**
///
/// Measured, and it is the reason this test exists: `balance.rs`'s
/// `w.limb_pct != bands.limb_pct` mutated to `<` was run and stayed
/// **green** through every gate in the workspace. Every shipped row
/// carries exactly the band, so a comparison that only fires *below* it
/// never fires at all — a row-by-row assertion proves the data agrees with
/// the band and says nothing about whether disagreeing would be caught.
/// The only way to ask is to hand the loader a row that disagrees.
///
/// Both directions, because they fail for different reasons: 100 is a leg
/// worth a chest (`Part`'s ordering inverted in data) and 25 is a leg the
/// band never priced.
///
/// Mutants watched red: `!=` → `<` and `!=` → `>` in `balance.rs`, and
/// each of `validate.rs`'s two bounds dropped.
#[test]
fn the_body_part_ladder_refuses_what_it_names() {
    // The rock is the first weapon row in the file and the only one whose
    // `damage = 20` line is unique, so it is where every bait below goes.
    const ROCK: &str = "id = \"item.bat\"\nkind = \"melee\"\ndamage = 20\nstructure = 1\nheadshot_pct = 200\nlimb_pct = 50";
    let bait = |limb: &str| ROCK.replace("limb_pct = 50", &format!("limb_pct = {limb}"));

    // Above the band: a leg worth as much as the chest above it.
    refuses("weapons.toml", ROCK, &bait("100"), "band break: limb pct");
    // Below it: a leg the band never priced.
    refuses("weapons.toml", ROCK, &bait("25"), "band break: limb pct");
    // Past the ordering entirely — `validate` refuses this before
    // `balance` ever sees it, which is the bound that stops a leg from
    // being worth more than the chest `part_crossed` would have scored.
    refuses("weapons.toml", ROCK, &bait("101"), "outside 1..=100");
    // And a leg hit that costs the body nothing.
    refuses("weapons.toml", ROCK, &bait("0"), "outside 1..=100");
    // The head's twin, which had no refusal test of its own either: past
    // the band, under the identity, and a head that kills a naked body in
    // one blow while still inside the band.
    refuses(
        "weapons.toml",
        ROCK,
        &ROCK.replace("headshot_pct = 200", "headshot_pct = 300"),
        "band break: headshot pct",
    );
    refuses(
        "weapons.toml",
        ROCK,
        &ROCK.replace("headshot_pct = 200", "headshot_pct = 90"),
        "under the identity 100",
    );
    refuses(
        "weapons.toml",
        "damage = 50\nstructure = 1\nheadshot_pct = 150",
        "damage = 70\nstructure = 1\nheadshot_pct = 150",
        "kills a naked",
    );
}

#[test]
fn test_content() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");

    // Preserve the core alpha budget and account for the two new fittings
    // explicitly; a missing fitting must not hide inside a loose count range.
    let fittings = [
        "item.window_glass",
        "item.window_shutters",
        "item.keycard_green",
        "item.keycard_blue",
        "item.keycard_red",
        // Rust's other arrows and the bone that points one.
        "item.arrow_hv",
        "item.arrow_bone",
        "item.arrow_fire",
        "item.bone_frags",
    ];
    for id in fittings {
        assert!(c.items.iter().any(|item| item.id == id), "missing {id}");
    }
    assert!(
        // 70 → 80 for crops v0's seeds and planter; → 92 for Rust's twelve
        // components (2026-10-13); → 106 for Rust's tree items (2026-10-17/18);
        // → 130 for Rust's guns, their rounds, the rocket and C4 (guns v1);
        // → the catalog cap for farming v2 (`MAX_ITEM_DEFS` 160).
        (40..=sim_core::limits::MAX_ITEM_DEFS).contains(&(c.items.len() - fittings.len())),
        "alpha core plus the window fittings, keycards and arrow kinds, got {} items",
        c.items.len()
    );
    // The catalog ships looks (skins v0); what is for sale is the price,
    // and a priced row is the operator's act (BUSINESS.md).
    assert!(
        c.skins.len() <= sim_core::limits::MAX_SKINS,
        "the catalog fits the sim's owned set"
    );
    let baked = c.bake_skins().expect("the shipped catalog bakes");
    assert_eq!(baked.count as usize, c.skins.len());

    // Hash: nonzero, stable across an independent reload (formatting and
    // comments don't move it — same parse, same digest).
    let h = c.hash();
    assert_ne!(h, 0);
    assert_eq!(h, Content::load_dir(&content_dir()).unwrap().hash());

    // The anchors came out of the banded range (or load_dir would have
    // refused); pin the shape of the v0 story so a drastic re-cut is a
    // conscious edit here too.
    let a = c.anchors();
    assert!(a.raid_ratio[1] >= 1.0 && a.raid_ratio[1] <= 3.0);
    assert!(a.raid_ratio[0] < a.raid_ratio[1] && a.raid_ratio[1] < a.raid_ratio[2]);
    assert!(a.upkeep_daily_minutes <= 15.0);
    assert!(!a.ttk.is_empty());
    // The raid lane by hand: the door is breachable, every wall is not,
    // and the ladder rises. Same shape-pinning as the ratio above.
    assert!(a.door_breach_swings >= 30 && a.door_breach_swings <= 80);
    assert!(a.wall_breach_swings[0] >= 60);
    assert!(
        a.wall_breach_swings[0] < a.wall_breach_swings[1]
            && a.wall_breach_swings[1] < a.wall_breach_swings[2]
    );
    assert!(
        a.door_breach_swings < a.wall_breach_swings[0],
        "the door must stay the cheapest way in"
    );
}

/// A save pins the layout, not the hash (`store.rs`, `worldfile.rs`): a
/// balance edit moves the hash and must leave the layout alone, or every
/// tuning pass mid-wipe discards everyone's inventory. A new item row moves
/// every rank after it, and a reordered work input moves where its progress
/// is filed, so both must move the layout.
#[test]
fn layout_holds_through_a_balance_edit_and_moves_with_a_row() {
    let base = build(&sources()).unwrap();
    let edit = |file: &str, from: &str, to: &str| {
        let mut srcs = sources();
        let e = srcs.iter_mut().find(|(n, _)| *n == file).unwrap();
        assert!(e.1.contains(from), "fixture rot: `{from}` not in {file}");
        e.1 = e.1.replacen(from, to, 1);
        build(&srcs).unwrap()
    };

    let tuned = edit("items.toml", "stack = 1000", "stack = 999");
    assert_ne!(base.hash(), tuned.hash());
    assert_eq!(
        base.layout_hash(),
        tuned.layout_hash(),
        "a stack size is balance"
    );
    // The craft rail's class is presentation and walks the hash like the
    // name beside it, and like a stack size it is not layout.
    let tuned = edit("items.toml", "class = \"resources\"", "class = \"other\"");
    assert_ne!(base.hash(), tuned.hash());
    assert_eq!(
        base.layout_hash(),
        tuned.layout_hash(),
        "a class is presentation"
    );
    let tuned = edit("arc.toml", "count = 30000", "count = 40000");
    assert_ne!(base.hash(), tuned.hash());
    assert_eq!(
        base.layout_hash(),
        tuned.layout_hash(),
        "a quota is balance"
    );

    let grown = edit(
        "items.toml",
        "[[item]]\nid = \"item.wood\"",
        "[[item]]\nid = \"item.aaa_new\"\nname = \"New\"\nstack = 1\ntier = 0\n\
         rarity = \"common\"\nslot = \"none\"\nclass = \"other\"\n\n[[item]]\nid = \"item.wood\"",
    );
    assert_ne!(
        base.layout_hash(),
        grown.layout_hash(),
        "a new item moves every rank"
    );
    let swapped = edit(
        "arc.toml",
        "    { item = \"item.stone\", count = 30000 },\n    { item = \"item.metal_ore\", count = 7500 },",
        "    { item = \"item.metal_ore\", count = 7500 },\n    { item = \"item.stone\", count = 30000 },",
    );
    assert_ne!(
        base.layout_hash(),
        swapped.layout_hash(),
        "a work's progress is filed per input slot"
    );
}

#[test]
fn hash_moves_with_values() {
    let base = build(&sources()).unwrap().hash();
    let mut srcs = sources();
    let items = srcs.iter_mut().find(|(n, _)| *n == "items.toml").unwrap();
    items.1 = items.1.replace("stack = 1000", "stack = 999");
    let moved = build(&srcs).unwrap().hash();
    assert_ne!(base, moved, "a value change must move the content hash");

    // Every value the sim reads, including the ones added last: a field
    // that reaches the sim and not the hash lets two contents that play
    // differently canonicalise identically, and a replay is then handed a
    // WAL header claiming a match it does not have.
    let mut srcs = sources();
    let g = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    // Hemp's seed, since the tree stopped paying mushrooms (2026-10-17).
    assert!(g.1.contains("output = \"item.hemp_seed\"\nper_hit = 1"));
    g.1 = g.1.replace(
        "output = \"item.hemp_seed\"\nper_hit = 1",
        "output = \"item.hemp_seed\"\nper_hit = 2",
    );
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the side payout's rate must move the content hash"
    );

    // `hits` decides how long a barrel takes to open, so two contents that
    // disagree about it play differently and must not canonicalise the
    // same. It reaches the sim through `bake_loot`.
    // A certain payout reaches the sim through `bake_loot` too, so two
    // contents that disagree about one must not canonicalise the same.
    let mut srcs = sources();
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    l.1 = l.1.replace(
        "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }]",
        "guaranteed = [{ item = \"item.junk\", count_min = 3, count_max = 3 }]",
    );
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "a guaranteed row's count must move the content hash"
    );

    let mut srcs = sources();
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    l.1 = l.1.replace("hits = 3", "hits = 4");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the barrel's hits-to-open must move the content hash"
    );

    // The repair price. It reaches the sim through `bake_building` into
    // `BuildContent::repair_pct`, so two shards disagreeing about it play
    // a materially different raid — one where a wall costs its own worth
    // to mend and one where it costs a fraction. A replay handed a WAL
    // header that matched across that difference would resim a base back
    // to full on materials the recorded session never had.
    let mut srcs = sources();
    let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    b.1 = b.1.replace("repair_cost_pct = 100", "repair_cost_pct = 60");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the repair price must move the content hash"
    );

    // The decay ladder. It reaches the sim through `bake_deployables` into
    // `DeployContent::decay_pct` and sat outside the canonical walk from
    // upkeep/decay v1 until upkeep v2 found it: a stone base rotting in
    // five hours and one rotting in fifty canonicalised identically.
    let mut srcs = sources();
    let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    b.1 = b.1.replace("stone = 20, metal", "stone = 19, metal");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the decay ladder must move the content hash"
    );

    // Upkeep v2's three knobs, each read by the sweep (`bake_deployables`).
    for (from, to, what) in [
        ("[190, 333]", "[190, 334]", "the rent ladder"),
        (
            "inside_decay_pct = 10",
            "inside_decay_pct = 11",
            "the inside rate",
        ),
        (
            "grief_protection_h = 24",
            "grief_protection_h = 23",
            "the grief window",
        ),
    ] {
        let mut srcs = sources();
        let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
        assert!(b.1.contains(from), "{what}: the probe's anchor text moved");
        b.1 = b.1.replace(from, to);
        assert_ne!(
            base,
            build(&srcs).unwrap().hash(),
            "{what} must move the content hash"
        );
    }

    // The satchel's fuse. It reaches the sim through `bake_combat` into
    // `ThrowDef::fuse_ticks`, and it is the newest field on the newest
    // path, which is exactly the shape `canon.rs` has been caught by twice
    // before: a field added to `schema.rs` and to `bake.rs` and not to the
    // canonical walk. Two shards disagreeing about how long a charge burns
    // play a materially different raid — the defender's seconds to answer
    // are the whole mechanic — so this is checked here rather than left to
    // whoever notices.
    let mut srcs = sources();
    let w = srcs.iter_mut().find(|(n, _)| *n == "weapons.toml").unwrap();
    w.1 = w.1.replace("fuse_s = 10", "fuse_s = 11");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the satchel's fuse must move the content hash"
    );

    // The declared farm rate. `canon.rs` walks it, but no probe proved the
    // walk until the farm-rate agreement check landed on top of it — and a
    // rate the anchors price everything with, canonicalising identically
    // across a disagreement, is the exact defect class this test exists
    // for.
    let mut srcs = sources();
    let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    b.1 = b.1.replace("\"item.wood\" = 50", "\"item.wood\" = 49");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the declared farm rate must move the content hash"
    );

    // The night notice radius — now the newest field on this path, and the
    // one with the sharpest reason to be here: it is the only content
    // number the *hour* selects, so two sets differing only in it produce
    // shards that hunt differently for a third of every cycle while
    // agreeing about every other byte. Exactly the "plays differently,
    // canonicalises the same" defect above, with a clock in front of it.
    let mut srcs = sources();
    let m = srcs.iter_mut().find(|(n, _)| *n == "mobs.toml").unwrap();
    m.1 = m.1.replace("night_spook_m = 15", "night_spook_m = 16");
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the night notice radius must move the content hash"
    );

    // The tree edge (tech tree v0): `requires` reaches the sim through
    // `bake_research`, and two contents that disagree about a parent
    // charge different path totals for the same node — the same "plays
    // differently, canonicalises the same" defect, priced in coin.
    let mut srcs = sources();
    let r = srcs
        .iter_mut()
        .find(|(n, _)| *n == "research.toml")
        .unwrap();
    // Anchored on the revolver's whole block. The new parent is legal —
    // the roadsign plate unlocks at the same bench, and authoring an edge
    // the recipes do not imply is a design call — so the build succeeds
    // and only the hash can tell the two trees apart.
    r.1 = r.1.replace(
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.pistol_ammo\"",
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.armor_roadsign_body\"",
    );
    assert_ne!(
        base,
        build(&srcs).unwrap().hash(),
        "the tree edge must move the content hash"
    );
}

/// The raid tool reaches the sim, and the raid ratio is arithmetic a
/// player can actually spend.
///
/// `content/balance.toml`'s anchor 1 divides a wall's hp by the throwable's
/// `structure` column, and for every version up to this one that division
/// had no verb behind it: `bake_combat` dropped every non-melee row, so the
/// number the whole economy is balanced around reached the sim as a zero.
/// A content file can state a raid ratio and a sim can be unable to raid,
/// and nothing between them would notice — which is what this asserts
/// against.
#[test]
fn the_raid_tool_crosses_into_the_sim() {
    let c = build(&sources()).expect("shipped content bakes");
    let cc = c.bake_combat().expect("combat bakes");
    let idx = c
        .item_index("item.satchel_charge")
        .expect("the satchel is an item") as usize;
    let def = cc.throw[idx];
    assert!(
        def.structure > 0,
        "the satchel baked with no structure damage — the raid ratio \
         divides wall hp by this number and would be dividing by nothing"
    );
    assert!(
        def.fuse_ticks > 0,
        "the satchel baked with no fuse — a charge that never blows is a \
         priced item with no verb, which is the gap this landed to close"
    );
    assert!(
        cc.held_throw(idx as u16).is_some(),
        "the sim cannot recognise the shipped raid tool in a hand"
    );

    // And it must actually get through a wall. Stone is the tier the
    // anchor names; the assert is that a finite number of charges breaches
    // it, not what that number is — the count itself is `balance.toml`'s
    // to tune and `balance.rs`'s to band.
    let bc = c.bake_building().expect("building bakes");
    let stone_wall = (0..bc.piece_count as usize)
        .map(|i| bc.pieces[i].hp)
        .max()
        .expect("the piece table is not empty");
    assert!(
        stone_wall > 0 && def.structure > 0,
        "a zero on either side makes the division below meaningless"
    );
    let charges = stone_wall.div_ceil(def.structure);
    assert!(
        (1..=64).contains(&charges),
        "the toughest piece takes {charges} charges — below 1 is a wall \
         that falls to nothing, and past `MAX_LIVE_CHARGES` no single \
         raider can carry the breach"
    );
}

/// A deployable's repair price is its recipe, joined at bake time.
///
/// Placement charges one crafted item, and a repair cannot be priced that
/// way: a fraction of one item rounds up to the whole thing, so mending a
/// scratched door would cost a whole door and nobody would ever do it. The
/// bake therefore copies the recipe's inputs onto the deployable row, and
/// this is the gate that the join actually happened and landed the right
/// numbers — a `n_costs` of 0 here reads as "unpriced" at runtime and
/// refuses the verb outright (`build::REFUSE_B_UNPRICED`), so a silent
/// failure of this join would look exactly like a door that cannot be
/// repaired at all.
#[test]
fn a_deployable_is_priced_for_repair_by_its_own_recipe() {
    let c = build(&sources()).expect("shipped content bakes");
    let dc = c.bake_deployables().expect("deploy table bakes");
    let mut checked = 0;
    for d in &c.deployables {
        let row = c.deploy_index(&d.id).expect("own id resolves") as usize;
        let def = dc.defs[row];
        let recipe = c
            .recipe_for(&d.id)
            .unwrap_or_else(|| panic!("`{}` has no recipe to price a repair against", d.id));
        assert_eq!(
            def.n_costs as usize,
            recipe.inputs.len(),
            "`{}` must carry every one of its recipe's inputs as a repair \
             cost row, or the price is quoted against half the materials",
            d.id
        );
        for (n, input) in recipe.inputs.iter().enumerate() {
            let item = c.item_index(&input.item).expect("input resolves");
            assert_eq!(
                def.costs[n],
                (item, input.count as u16),
                "`{}` repair cost row {n} must be its recipe's input, item \
                 and units in that order",
                d.id
            );
        }
        assert!(
            def.n_costs > 0,
            "`{}` bakes unpriced, so it could never be repaired",
            d.id
        );
        checked += 1;
    }
    assert!(
        checked >= 9,
        "the alpha set is 9 deployables; only {checked} were priced"
    );
}

/// The repair price's two live edges, refused at boot rather than played.
///
/// Both ends are a defect and neither is a taste. At `0` a wall heals for
/// nothing and no raid on the shard can ever land; over `100` a mend costs
/// more than the damage destroyed, which is a rebuild with extra steps and
/// makes the verb dead weight. `100` itself is the ceiling and must stay
/// legal — it is the shipped default (`DECISIONS.md` §open, repair v0).
#[test]
fn repair_price_bands_refused() {
    for bad in ["0", "101", "1000"] {
        refuses(
            "balance.toml",
            "repair_cost_pct = 100",
            &format!("repair_cost_pct = {bad}"),
            "repair_cost_pct",
        );
    }
    let mut srcs = sources();
    let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    b.1 = b.1.replace("repair_cost_pct = 100", "repair_cost_pct = 1");
    build(&srcs).expect("1% is legal — cheap is the operator's call to make");
    // An item's bench repair: free and dearer than a new one are refused.
    for bad in ["0", "101"] {
        refuses(
            "balance.toml",
            "item_repair_cost_pct = 20",
            &format!("item_repair_cost_pct = {bad}"),
            "item_repair_cost_pct",
        );
    }
}

#[test]
fn unknown_field_refused() {
    // The never-table at the schema layer (CONTENT §6): a stat field that
    // can't be written can't be sold. Injection on an item...
    refuses(
        "items.toml",
        "id = \"item.wood\"",
        "id = \"item.wood\"\nloot_odds_mult = 2",
        "unknown field",
    );
}

#[test]
fn skin_stat_field_refused() {
    // ...and on a skin row: a valid row parses, the same row carrying a
    // stat field does not.
    let mut srcs = sources();
    let skins = srcs.iter_mut().find(|(n, _)| *n == "skins.toml").unwrap();
    skins.1 = String::from(SKIN_ROW);
    build(&srcs).expect("a plain appearance row must parse");
    let skins = srcs.iter_mut().find(|(n, _)| *n == "skins.toml").unwrap();
    skins.1.push_str("damage_bonus = 1\n");
    let err = build(&srcs).expect_err("a stat field on a skin was accepted");
    assert!(err.contains("unknown field"), "got: {err}");
}

#[test]
fn dollar_ticker_refused() {
    // Tickers are bare (CLAUDE.md wall 8): `$ELO` is not a coin.
    let mut srcs = sources();
    let skins = srcs.iter_mut().find(|(n, _)| *n == "skins.toml").unwrap();
    skins.1 = SKIN_ROW.replace("coin = \"ELO\"", "coin = \"$ELO\"");
    let err = build(&srcs).expect_err("$-prefixed ticker was accepted");
    assert!(err.contains("unknown variant"), "got: {err}");
}

/// One legal skin row: every required field, priced.
const SKIN_ROW: &str = "[[skin]]\nid = \"skin.wood_gilt\"\ncatalog = 90\nname = \"Gilt Hatchet\"\n\
     covers = \"item.hatchet_stone\"\ntint = [200, 170, 60]\ncoin = \"ELO\"\nprice = 10\n\
     season = \"alpha\"\n";

fn skins_with(row: &str) -> Result<content::Content, String> {
    let mut srcs = sources();
    let skins = srcs.iter_mut().find(|(n, _)| *n == "skins.toml").unwrap();
    skins.1 = row.to_string();
    build(&srcs)
}

#[test]
fn an_unpriced_skin_is_legal_and_half_a_price_is_not() {
    // A look can ship before it is priced (skins v0)...
    let unpriced = SKIN_ROW
        .replace("coin = \"ELO\"\n", "")
        .replace("price = 10\n", "");
    skins_with(&unpriced).expect("an unpriced row is a look, not an error");
    // ...but a coin with no price, or a price in no coin, is not a price.
    let err = skins_with(&SKIN_ROW.replace("price = 10\n", "")).expect_err("coin alone");
    assert!(err.contains("go together"), "got: {err}");
    let err = skins_with(&SKIN_ROW.replace("coin = \"ELO\"\n", "")).expect_err("price alone");
    assert!(err.contains("go together"), "got: {err}");
    let err = skins_with(&SKIN_ROW.replace("price = 10", "price = 0")).expect_err("zero");
    assert!(err.contains("zero price"), "got: {err}");
}

#[test]
fn a_skin_catalog_id_is_nonzero_and_unique() {
    let err = skins_with(&SKIN_ROW.replace("catalog = 90", "catalog = 0")).expect_err("zero id");
    assert!(err.contains("catalog 0"), "got: {err}");
    let twice = format!(
        "{SKIN_ROW}{}",
        SKIN_ROW.replace("skin.wood_gilt", "skin.wood_gilt_two")
    );
    let err = skins_with(&twice).expect_err("two rows on one catalog id");
    assert!(err.contains("is taken"), "got: {err}");
}

#[test]
fn a_painted_skin_is_a_whole_hash_on_a_canvas() {
    let hash = "ab".repeat(32);
    let tunic = SKIN_ROW
        .replace("item.hatchet_stone", "item.armor_burlap_body")
        .replace(
            "season = \"alpha\"\n",
            &format!("season = \"alpha\"\ntexture = \"{hash}\"\n"),
        );
    skins_with(&tunic).expect("a painted tunic");
    let err = skins_with(&tunic.replace(&hash, &"AB".repeat(32))).expect_err("upper hex");
    assert!(err.contains("64 lowercase hex"), "got: {err}");
    let err = skins_with(&tunic.replace(&hash, "abcd")).expect_err("short");
    assert!(err.contains("64 lowercase hex"), "got: {err}");
    // The hatchet's Meshy unwrap is not a canvas: nobody promised its UVs.
    let err = skins_with(&tunic.replace("item.armor_burlap_body", "item.hatchet_stone"))
        .expect_err("not a canvas");
    assert!(err.contains("cannot be painted"), "got: {err}");
}

#[test]
fn a_skin_fits_one_carried_item() {
    // Not a stack: a skin is on one item.
    let err = skins_with(&SKIN_ROW.replace("item.hatchet_stone", "item.wood"))
        .expect_err("a skin on a stackable");
    assert!(err.contains("a skin fits one item"), "got: {err}");
    // A placed thing is fine: the deploy record carries its skin (v143).
    skins_with(&SKIN_ROW.replace("item.hatchet_stone", "item.box_small"))
        .expect("a skin on a deployable");
    // And a name the wire can carry.
    let err =
        skins_with(&SKIN_ROW.replace("Gilt Hatchet", &"x".repeat(25))).expect_err("a 25-byte name");
    assert!(err.contains("printable"), "got: {err}");
}

#[test]
fn an_unlock_may_cover_a_deployable_but_never_a_picture_or_an_uncrafted_item() {
    // Rust's Frog Boots: the row gates a recipe, so a placed thing is fine.
    let unlock = SKIN_ROW.replace("item.hatchet_stone", "item.box_small") + "unlock = true\n";
    skins_with(&unlock).expect("an unlock may cover a deployable");
    // It is never worn, so it has no picture.
    let painted = format!("{unlock}texture = \"{}\"\n", "a".repeat(64));
    let err = skins_with(&painted).expect_err("a painted unlock");
    assert!(err.contains("no picture"), "got: {err}");
    // And it gates making, so something has to make its item.
    let uncrafted = SKIN_ROW.replace("item.hatchet_stone", "item.junk") + "unlock = true\n";
    let err = skins_with(&uncrafted).expect_err("an unlock on an item nobody crafts");
    assert!(err.contains("no recipe makes"), "got: {err}");
}

#[test]
fn orphan_refs_refused() {
    refuses(
        "recipes.toml",
        "inputs = [{ item = \"item.wood\", count = 10 }]",
        "inputs = [{ item = \"item.unobtanium\", count = 15 }]",
        "not an item",
    );
    refuses(
        "loot.toml",
        "{ item = \"item.rope\", weight = 189",
        "{ item = \"item.ghost\", weight = 189",
        "not an item",
    );
    refuses(
        "gatherables.toml",
        "output = \"item.wood\"",
        "output = \"item.timber\"",
        "not an item",
    );
}

/// Every item names its class (the craft rail's bucket): a row without one
/// is refused at parse rather than landing in no bucket, and so is a class
/// the ledger does not hold.
#[test]
fn an_item_without_a_class_is_refused() {
    refuses(
        "items.toml",
        "slot = \"none\"\nclass = \"resources\"\n",
        "slot = \"none\"\n",
        "missing field `class`",
    );
    refuses(
        "items.toml",
        "class = \"medical\"",
        "class = \"traps\"",
        "unknown variant",
    );
    // The armor rows are CLOTHING, which is the one class the wire could
    // already half-say (`wear_slot`): the two must not disagree.
    let c = build(&sources()).unwrap();
    for i in &c.items {
        let worn = !matches!(
            i.slot,
            content::schema::EquipSlot::Hand | content::schema::EquipSlot::None
        );
        assert_eq!(
            worn,
            i.class == content::schema::ItemClass::Clothing,
            "`{}` is worn but not clothing, or clothing but not worn",
            i.id
        );
    }
}

#[test]
fn duplicate_id_refused() {
    let mut srcs = sources();
    let items = srcs.iter_mut().find(|(n, _)| *n == "items.toml").unwrap();
    items.1.push_str(
        "\n[[item]]\nid = \"item.wood\"\nname = \"Wood Again\"\nstack = 1\n\
         tier = 0\nrarity = \"common\"\nslot = \"none\"\nclass = \"resources\"\n",
    );
    let err = build(&srcs).expect_err("duplicate id accepted");
    assert!(err.contains("duplicate id"), "got: {err}");
}

#[test]
fn missing_file_refused() {
    let srcs: Vec<(&str, String)> = sources()
        .into_iter()
        .filter(|(n, _)| *n != "skins.toml")
        .collect();
    let borrowed: Vec<(&str, &str)> = srcs.iter().map(|(n, t)| (*n, t.as_str())).collect();
    let err = Content::from_sources(&borrowed).expect_err("missing file accepted");
    assert!(err.contains("missing"), "got: {err}");
}

#[test]
fn band_breaks_refused() {
    // TTK: a 5-damage melee row is 20 hits to kill — far out of melee 3–5.
    // Keyed off the stone hatchet's 25, the first `melee` row in the file.
    refuses(
        "weapons.toml",
        "kind = \"melee\"\ndamage = 25",
        "kind = \"melee\"\ndamage = 5",
        "band break: ttk",
    );
    // Raid ratio: the satchel's own column, and the fixture is the value
    // this file shipped BEFORE the reference alignment (2026-08-08). At
    // 500 a satchel opens a 500-hp stone wall in one throw, so raiding
    // costs a third of what building does — 0.35× against a [1.0, 3.0]
    // band. The ratio divides by `structure`, not `damage`.
    refuses(
        "weapons.toml",
        "structure = 125",
        "structure = 500",
        "band break: stone raid ratio",
    );
    // A weapon better against a wall than a person is refused outright,
    // no band consulted: what kills in 25 cannot chip 99.
    refuses(
        "weapons.toml",
        "damage = 25\nstructure = 2",
        "damage = 25\nstructure = 99",
        "exceeds its own body damage",
    );
    // Door breach: a 20-structure spear opens the wood door in 10 swings,
    // under the band's 30 — the breach point stops being a raid.
    refuses(
        "weapons.toml",
        "damage = 30\nstructure = 4",
        "damage = 30\nstructure = 20",
        "band break: door breach swings",
    );
    // Wall floor: at 6 the door still lands in band (34 swings) but the
    // wood wall falls in 125, under the 150 floor — a spear undercutting
    // the satchel is exactly what the floor is for.
    refuses(
        "weapons.toml",
        "damage = 30\nstructure = 4",
        "damage = 30\nstructure = 6",
        "melee swings",
    );
    // Farm rate: a 3-per-hit tier-1 hatchet starves the tree band.
    refuses(
        "gatherables.toml",
        "\"item.hatchet_metal\" = 87",
        "\"item.hatchet_metal\" = 3",
        "band break: node yield",
    );
    // The declared effective rate may never beat standing at the node:
    // wood's at-node ceiling is 5887/min (870 over the 7 marked swings
    // that exhaust a 10-hit node, at the 38-tick cadence), and a
    // declaration above it prices walking as a bonus. The mutation has to
    // clear the ceiling to be refused, so it moved with the yields —
    // 3000 was over the old 2030 and sits comfortably under this one.
    refuses(
        "balance.toml",
        "\"item.wood\" = 50",
        "\"item.wood\" = 9000",
        "farm rate break",
    );
    // Armor: 60% reduction turns 4 hits into 10 — over the +2 cap.
    refuses(
        "armor.toml",
        "reduction_pct = 25",
        "reduction_pct = 60",
        "band break: `item.armor_roadsign_body`",
    );
    // Headshot: ×5 would one-tap past the TTK band; [×1.5, ×2], banded.
    refuses(
        "weapons.toml",
        "headshot_pct = 200",
        "headshot_pct = 500",
        "band break: headshot",
    );
    // A break chance is a percentage, and BOTH ends of it are legal — 0 is
    // an arrow that lasts forever and 100 is the game that existed before
    // arrow recovery v0. So the only refusable value is one that is not a
    // percentage at all, and 101 is the smallest of those.
    refuses(
        "balance.toml",
        "arrow_break_pct = 10",
        "arrow_break_pct = 101",
        "arrow_break_pct 101 is not a percentage",
    );
}

/// The declared farm rate is now compared against the sim's own arithmetic
/// — the latent defect `reference/BALANCE.md` §4.3 named ("nothing checks
/// that it agrees with `yield_per_hit`") is closed as a ceiling: an
/// effective travel-included rate can never beat standing at the node.
/// The values here are the shipped set's derivation, pinned so the
/// at-node side is hand-checkable. Since the mark buys speed and not
/// yield (2026-08-09), a node's payout is invariant at `hits × per-hit`
/// and the ceiling is that total over the FEWEST swings that exhaust it
/// — every swing marked, `ceil(hits × 100 / (100 + weak))`. A yield,
/// mark or cadence move re-pins these numbers in the same commit — that
/// is fixture discipline, not rot.
#[test]
fn the_declared_farm_rate_cannot_beat_standing_at_the_node() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let rates = &c.anchors().farm_rates;
    // (item, declared, at-node). Every node empties in the same
    // ceil(1000/150) = 7 marked swings, so the ceiling is just the node's
    // total × 1800 / (7 × 38 = 266): wood 870 → 5887, stone 1000 → 6766,
    // metal 600 → 4060. Sulfur is its pickup's 50 in one unmarked pick →
    // 50 × 1800 / 38 = 2368, over the node's 300 → 2030 since the ore
    // pickups pay Rust's 50 (2026-10-17). Cloth is the bush's hand 10 over
    // one unmarked hit → 10 × 1800 / 38 = 473.
    //
    // **The ceilings tripled on 2026-08-10 and the declared rates did
    // not**, so the gap widened from ~24–68× to ~24–135× (cloth 23.7×,
    // sulfur 67.7×, wood 117.7×, stone and metal 135.3×). That is not a
    // regression being pinned quietly: `farm_per_min` is a number the
    // reference has no equivalent for (`reference/RIPLIST.md` §3), its
    // semantics are the open operator knob, and the node take deliberately
    // left it alone rather than tune one unmeasured number against
    // another. The widening is the visible cost of that choice and it
    // belongs in a fixture where the next pass cannot miss it.
    for (item, declared, at_node) in [
        ("item.wood", 50, 5887),
        ("item.stone", 50, 6766),
        ("item.metal_ore", 30, 4060),
        ("item.sulfur_ore", 30, 2368),
        ("item.cloth", 20, 473),
    ] {
        let row = rates
            .iter()
            .find(|(id, _, _)| id == item)
            .unwrap_or_else(|| panic!("no farm-rate anchor row for `{item}`"));
        assert_eq!(
            (row.1, row.2),
            (declared, at_node),
            "`{item}`: declared/at-node moved — re-pin alongside the data \
             (and re-read the DECISIONS.md §open farm rate row)"
        );
    }
    assert_eq!(
        rates.len(),
        5,
        "a new farm_per_min row landed without extending this pin"
    );
}

/// The upgrade ladder is whole: every shape that has a stone or metal rung
/// has the rung below it (sim-core build.rs climbs shape by shape, so a
/// hole is a piece nothing can ever be upgraded into). Take the wood roof
/// out and the set must refuse to load.
#[test]
fn upgrade_ladder_must_be_whole() {
    refuses(
        "building.toml",
        "[[piece]]\nid = \"build.roof_wood\"\nshape = \"roof\"\nmaterial = \"wood\"\nhp = 250\ncost = [{ item = \"item.wood\", count = 100 }]\n",
        "",
        "upgrade ladder must be whole",
    );
}

#[test]
fn door_must_stay_weaker_than_wall() {
    refuses(
        "deployables.toml",
        "material = \"wood\"\nhp = 200",
        "material = \"wood\"\nhp = 4000",
        "must stay under",
    );
}

/// A door names what it is made of twice (`material` for its wall,
/// `matter` for the client's dust and sound), and the two must agree.
#[test]
fn a_door_whose_matter_disagrees_with_its_material_is_refused() {
    refuses(
        "deployables.toml",
        "matter = \"wood\"\nmaterial = \"wood\"",
        "matter = \"metal\"\nmaterial = \"wood\"",
        "disagrees with material",
    );
    refuses(
        "deployables.toml",
        "placement = \"any\"\nmatter = \"cloth\"",
        "placement = \"any\"\nmatter = \"felt\"",
        "unknown variant",
    );
}

/// The shipped set bakes into the sim's fixed tables, and the baked rows
/// say what the TOML says — the bridge across wall 7 carries the data
/// unchanged.
#[test]
fn bake_carries_the_shipped_numbers() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let gc = c.bake_gather().expect("shipped content must bake");

    let wood = c.item_index("item.wood").unwrap();
    let hatchet = c.item_index("item.hatchet_stone").unwrap();
    assert_eq!(gc.item_count as usize, c.items.len());
    assert_eq!(gc.stack_max[wood as usize], 1000, "items.toml wood stack");

    // gatherables.toml gather.tree: output wood, 10 hits, **no hand row**,
    // rock 50, stone hatchet 81, weak-spot +50% — read back from the baked
    // table. The tool yields are the reference's large-tree totals over our
    // own 10 hits (810 ÷ 10 at the stone hatchet); they moved 2026-08-10
    // with the rest of the node take.
    //
    // **The hand yield was 25 and is now 0** (DECISIONS.md 2026-08-15:
    // bare hands gather nothing). It is pinned by VALUE rather than left
    // unasserted because the zero is the whole decision and because it is
    // expressed by an ABSENT row: `bake.rs` initialises `hand_yield: 0`,
    // so a `hand` line silently re-added to gatherables.toml reddens here
    // and nowhere else. `yield_for` falls back to the hand yield for any
    // item not in the tool table, so this also pins what a torch or a
    // hammer draws off a tree, which `gather::swing` now refuses on.
    let tree = &gc.nodes[0];
    let rock = c.item_index("item.bat").unwrap();
    assert_eq!(tree.output, wood);
    assert_eq!(tree.hits, 10);
    assert_eq!(
        tree.yield_for(sim_core::gather::NO_ITEM),
        0,
        "bare hands pay something on a tree — the `hand` row is back"
    );
    assert_eq!(tree.yield_for(rock), 50, "the bootstrap tool pays nothing");
    assert_eq!(tree.yield_for(hatchet), 81);
    assert_eq!(tree.weak_pct, 50, "gatherables.toml weak_spot_bonus_pct");
    assert_eq!(gc.nodes[4].weak_pct, 0, "the bush carries no mark");

    // Index mapping is a bijection into 0..len.
    let mut seen = vec![false; c.items.len()];
    for item in &c.items {
        let i = c.item_index(&item.id).unwrap() as usize;
        assert!(!seen[i], "index {i} assigned twice");
        seen[i] = true;
    }
}

/// Two gatherable rows for one archetype cannot bake — the sim holds one
/// def per node kind.
#[test]
fn bake_refuses_duplicate_archetype() {
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    entry.1.push_str(
        "\n[[gatherable]]\nid = \"gather.bush2\"\narchetype = \"berry_bush\"\n\
         output = \"item.cloth\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
         [gatherable.yield_per_hit]\nhand = 10\n",
    );
    let c = build(&srcs).expect("duplicate archetype is a bake error, not a schema error");
    let err = c.bake_gather().expect_err("duplicate archetype baked");
    assert!(err.contains("duplicate gatherable"), "{err}");
}

/// The shipped recipe ladder bakes into the sim's craft table, and the
/// baked rows say what recipes.toml says.
#[test]
fn bake_craft_carries_the_shipped_numbers() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_craft().expect("shipped recipes must bake");
    assert_eq!(cc.recipe_count as usize, c.recipes.len());
    assert_eq!(
        cc.repair_pct as u32, c.balance.globals.item_repair_cost_pct,
        "the bench repair's share rides the table"
    );

    // recipes.toml recipe.hatchet_stone: 100 wood + 50 stone → 1 hatchet,
    // 15 s at station none — read back from the baked row.
    let idx = c.recipe_index("recipe.hatchet_stone").unwrap() as usize;
    let def = &cc.recipes[idx];
    assert_eq!(def.output, c.item_index("item.hatchet_stone").unwrap());
    assert_eq!(def.out_count, 1);
    assert_eq!(def.ticks, 15 * sim_core::limits::TICK_HZ);
    assert_eq!(def.station, sim_core::craft::STATION_NONE);
    assert_eq!(def.n_inputs, 2);
    let wood = c.item_index("item.wood").unwrap();
    let stone = c.item_index("item.stone").unwrap();
    assert!(def.inputs[..2].contains(&(wood, 200)));
    assert!(def.inputs[..2].contains(&(stone, 100)));

    // Station codes map in schema order.
    let bench = c.recipe_index("recipe.lock_code").unwrap() as usize;
    assert_eq!(cc.recipes[bench].station, sim_core::craft::STATION_NONE);
    let wb2 = c.recipe_index("recipe.workbench2").unwrap() as usize;
    assert_eq!(cc.recipes[wb2].station, sim_core::craft::STATION_WORKBENCH1);
    let frags = c.recipe_index("recipe.metal_frags").unwrap() as usize;
    assert_eq!(cc.recipes[frags].station, sim_core::craft::STATION_FURNACE);

    // Index mapping is a bijection into 0..len.
    let mut seen = vec![false; c.recipes.len()];
    for r in &c.recipes {
        let i = c.recipe_index(&r.id).unwrap() as usize;
        assert!(!seen[i], "recipe index {i} assigned twice");
        seen[i] = true;
    }
}

/// The craft bake refuses what the sim's capacities or the wire's field
/// widths can't hold — a refused bake is a refused boot.
#[test]
fn bake_craft_refuses_out_of_cap_rows() {
    // seconds 0 can't arm a timer.
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == "recipes.toml").unwrap();
    entry.1 = entry.1.replace("seconds = 3\n", "seconds = 0\n");
    let c = build(&srcs).expect("zero seconds is a bake error, not a schema error");
    let err = c.bake_craft().expect_err("zero-second recipe baked");
    assert!(err.contains("seconds"), "{err}");

    // A fifth input exceeds MAX_RECIPE_INPUTS.
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == "recipes.toml").unwrap();
    entry.1 = entry.1.replace(
        "inputs = [{ item = \"item.wood\", count = 10 }]",
        "inputs = [\n    { item = \"item.wood\", count = 10 },\n    { item = \"item.stone\", count = 1 },\n    { item = \"item.cloth\", count = 1 },\n    { item = \"item.fat\", count = 1 },\n    { item = \"item.charcoal\", count = 1 },\n]",
    );
    let c = build(&srcs).expect("five inputs is a bake error, not a schema error");
    let err = c.bake_craft().expect_err("five-input recipe baked");
    assert!(err.contains("inputs"), "{err}");
}

/// The shipped building set bakes into the sim's piece table, and the
/// baked rows say what building.toml says.
#[test]
fn bake_building_carries_the_shipped_numbers() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let bc = c.bake_building().expect("shipped building set must bake");
    assert_eq!(bc.piece_count as usize, c.pieces.len());

    // building.toml build.wall_stone: shape wall, stone, hp 500,
    // 300 stone — read back from the baked row.
    let idx = c.piece_index("build.wall_stone").unwrap() as usize;
    let def = &bc.pieces[idx];
    assert_eq!(def.shape, sim_core::build::SHAPE_WALL);
    assert_eq!(def.material, sim_core::build::MAT_STONE);
    assert_eq!(def.hp, 500);
    assert_eq!(def.n_costs, 1);
    let stone = c.item_index("item.stone").unwrap();
    assert_eq!(def.costs[0], (stone, 300));

    // Index mapping is a bijection into 0..len.
    let mut seen = vec![false; c.pieces.len()];
    for p in &c.pieces {
        let i = c.piece_index(&p.id).unwrap() as usize;
        assert!(!seen[i], "piece index {i} assigned twice");
        seen[i] = true;
    }
}

/// The building bake refuses what the sim's capacities or the wire's
/// field widths can't hold.
#[test]
fn bake_building_refuses_out_of_cap_rows() {
    // hp past u16 can't cross the wire's width.
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "building.toml")
        .unwrap();
    entry.1 = entry.1.replacen("hp = 1000\n", "hp = 70000\n", 1);
    let c = build(&srcs).expect("oversize hp is a bake error, not a schema error");
    let err = c.bake_building().expect_err("70000-hp piece baked");
    assert!(err.contains("overflows u16"), "{err}");

    // A third cost row exceeds MAX_PIECE_COSTS.
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "building.toml")
        .unwrap();
    entry.1 = entry.1.replacen(
        "cost = [{ item = \"item.wood\", count = 50 }]",
        "cost = [\n    { item = \"item.wood\", count = 50 },\n    { item = \"item.stone\", count = 1 },\n    { item = \"item.cloth\", count = 1 },\n]",
        1,
    );
    let c = build(&srcs).expect("three costs is a bake error, not a schema error");
    let err = c.bake_building().expect_err("three-cost piece baked");
    assert!(err.contains("cost rows"), "{err}");

    // Two cost rows naming the same item: the sim checks each row's
    // affordability independently, so a double-listed item would pass
    // the check yet under-collect — refuse at bake.
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "building.toml")
        .unwrap();
    entry.1 = entry.1.replacen(
        "cost = [{ item = \"item.wood\", count = 50 }]",
        "cost = [\n    { item = \"item.wood\", count = 50 },\n    { item = \"item.wood\", count = 1 },\n]",
        1,
    );
    let c = build(&srcs).expect("a duplicate cost item is a bake error, not a schema error");
    let err = c
        .bake_building()
        .expect_err("double-listed cost item baked");
    assert!(err.contains("twice"), "{err}");
}

/// The deployable bake carries the shipped rows + the upkeep globals.
#[test]
fn bake_deployables_carries_the_shipped_numbers() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let dc = c.bake_deployables().expect("shipped deployables must bake");
    assert_eq!(dc.def_count as usize, c.deployables.len());

    // deployables.toml item.hearth: hearth archetype, foundation
    // placement, hp 1000 — read back from the baked row.
    let idx = c.deploy_index("item.hearth").unwrap() as usize;
    let def = &dc.defs[idx];
    assert_eq!(def.arch, sim_core::deploy::ARCH_HEARTH);
    assert_eq!(def.placement, sim_core::deploy::PLACE_FOUNDATION);
    assert_eq!(def.hp, 1000);
    assert_eq!(def.item, c.item_index("item.hearth").unwrap());

    // The doors keep their doorway placement and material pairing.
    let idx = c.deploy_index("item.door_wood").unwrap() as usize;
    assert_eq!(dc.defs[idx].arch, sim_core::deploy::ARCH_DOOR);
    assert_eq!(dc.defs[idx].placement, sim_core::deploy::PLACE_DOORWAY);

    // What each is made of reaches the row the wire carries: the two
    // doors differ by it, which the client once told apart by hp.
    for (id, matter) in [
        ("item.door_wood", sim_core::deploy::MATTER_WOOD),
        ("item.door_metal", sim_core::deploy::MATTER_METAL),
        ("item.furnace", sim_core::deploy::MATTER_STONE),
        ("item.sleeping_bag", sim_core::deploy::MATTER_CLOTH),
    ] {
        let idx = c.deploy_index(id).unwrap() as usize;
        assert_eq!(dc.defs[idx].matter, matter, "{id}");
    }

    // Upkeep materials are exactly the distinct build-cost items,
    // ascending, and the pct is balance.toml's global.
    let wood = c.item_index("item.wood").unwrap();
    let stone = c.item_index("item.stone").unwrap();
    let frags = c.item_index("item.metal_frags").unwrap();
    let mut want = [wood, stone, frags];
    want.sort_unstable();
    assert_eq!(dc.mat_count, 3);
    assert_eq!(&dc.mats[..3], &want);
    assert_eq!(
        dc.upkeep_pct_per_day as u32,
        c.balance.globals.upkeep_pct_per_day
    );

    // Index mapping is a bijection into 0..len.
    let mut seen = vec![false; c.deployables.len()];
    for d in &c.deployables {
        let i = c.deploy_index(&d.id).unwrap() as usize;
        assert!(!seen[i], "deploy index {i} assigned twice");
        seen[i] = true;
    }
}

/// Upkeep v2's three knobs reach the table the sweep reads, read back off
/// the shipped file rather than restated, and the ladder the sweep walks
/// prices the reference's own worked example.
#[test]
fn bake_deployables_carries_upkeep_v2() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let dc = c.bake_deployables().expect("shipped deployables must bake");
    let g = &c.balance.globals;
    assert_eq!(dc.upkeep_step_count as usize, g.upkeep_steps.len());
    for (n, [after, permille]) in g.upkeep_steps.iter().enumerate() {
        assert_eq!(dc.upkeep_steps[n], (*after as u16, *permille as u16));
    }
    assert_eq!(dc.inside_decay_pct as u32, g.inside_decay_pct.unwrap());
    assert_eq!(dc.grief_periods as u32, g.grief_protection_h);
    // (15 × 10 % + 5 × 15 %) / 20 = 11.25 % — the guides' worked example,
    // off the shipped ladder.
    let t = sim_core::upkeep::tax(&dc, 20);
    assert_eq!(t.num * 10_000 / t.den, 1125);
}

/// A `balance.toml` older than upkeep v2 plays the game it played: no
/// ladder (the flat rate), no inside rate (the full one), no receipt.
#[test]
fn a_balance_without_upkeep_v2_plays_v1() {
    let mut srcs = sources();
    let b = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    let kept: Vec<&str> =
        b.1.lines()
            .filter(|l| {
                !l.starts_with("upkeep_steps")
                    && !l.starts_with("inside_decay_pct")
                    && !l.starts_with("grief_protection_h")
            })
            .collect();
    assert_eq!(
        b.1.lines().count() - kept.len(),
        3,
        "the three knobs were found"
    );
    b.1 = kept.join("\n");
    let dc = build(&srcs)
        .expect("an older balance.toml still loads")
        .bake_deployables()
        .expect("and bakes");
    assert_eq!(dc.upkeep_step_count, 0);
    assert_eq!(dc.inside_decay_pct, 0);
    assert_eq!(dc.grief_periods, 0);
    assert_eq!(sim_core::upkeep::scale(&dc, true), 100);
}

#[test]
fn an_upkeep_ladder_that_does_not_climb_is_refused() {
    refuses(
        "balance.toml",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333]]",
        "upkeep_steps = [[15, 150], [15, 200], [190, 333]]",
        "does not climb",
    );
    refuses(
        "balance.toml",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333]]",
        "upkeep_steps = [[15, 150], [65, 120], [190, 333]]",
        "must not fall below",
    );
    refuses(
        "balance.toml",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333]]",
        "upkeep_steps = [[15, 50], [65, 200], [190, 333]]",
        "must not fall below",
    );
    refuses(
        "balance.toml",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333]]",
        "upkeep_steps = [[15, 150], [65, 200], [190, 1001]]",
        "nor pass 1000",
    );
    refuses(
        "balance.toml",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333]]",
        "upkeep_steps = [[15, 150], [65, 200], [190, 333], [300, 400], [400, 500]]",
        "upkeep steps",
    );
    refuses(
        "balance.toml",
        "inside_decay_pct = 10",
        "inside_decay_pct = 0",
        "a live percent",
    );
    refuses(
        "balance.toml",
        "inside_decay_pct = 10",
        "inside_decay_pct = 101",
        "a live percent",
    );
}

/// The deployable bake refuses what the sim's capacities can't hold.
#[test]
fn bake_deployables_refuses_out_of_cap_rows() {
    // hp past u16 can't cross the wire's width.
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "deployables.toml")
        .unwrap();
    entry.1 = entry.1.replacen("hp = 500\n", "hp = 70000\n", 1);
    let c = build(&srcs).expect("oversize hp is a bake error, not a schema error");
    let err = c.bake_deployables().expect_err("70000-hp deployable baked");
    assert!(err.contains("overflows u16"), "{err}");
}

/// The combat table bakes from the shipped weapons, and — the point of
/// the test — **the band the data declares is the band the sim plays.**
/// `anchors()` asserts TTK from `weapons.toml` ÷ `balance.toml`; this
/// re-derives the same hits-to-kill from the *baked* rows the sim will
/// actually run on, so a bake that silently rounded, truncated, or keyed
/// a row to the wrong item would show up here rather than as a fight that
/// takes one more hit than the doc says.
#[test]
fn bake_combat_plays_the_band_the_data_declares() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped weapons must bake");
    assert_eq!(
        cc.player_hp as u32, c.balance.globals.player_hp,
        "max hp is balance.toml's, not a code constant"
    );

    let mut melee_rows = 0;
    for w in &c.weapons {
        let idx = c.item_index(&w.id).expect("weapon arms an item") as usize;
        let baked = cc.melee[idx];
        // A light that hits (the torch) answers to its own band.
        let light = c.item(&w.id).is_some_and(|i| i.light_burn > 0);
        let [lo, hi] = if light {
            c.balance.bands.ttk_light
        } else {
            c.balance.bands.ttk_melee
        };
        if w.kind != content::schema::WeaponKind::Melee {
            assert_eq!(
                baked.damage, 0,
                "`{}` is not melee and must not be armed in v0",
                w.id
            );
            continue;
        }
        melee_rows += 1;
        assert_eq!(baked.damage as u32, w.damage, "`{}` damage", w.id);
        assert_eq!(baked.reach_cm as u32, w.reach_cm, "`{}` reach in cm", w.id);
        // Hits to kill, computed the way the sim computes it: whole
        // swings, each removing `damage` from `player_hp`.
        let mut hp = cc.player_hp;
        let mut hits = 0u32;
        while hp > 0 {
            hp -= baked.damage.min(hp);
            hits += 1;
        }
        assert!(
            (lo..=hi).contains(&hits),
            "`{}` kills in {hits} swings, outside the declared melee TTK band {lo}..={hi}",
            w.id
        );
        assert_eq!(
            baked.lit_bonus as u32,
            w.lit_damage.unwrap_or(0),
            "`{}` burning bonus",
            w.id
        );
    }
    assert!(
        melee_rows >= 2,
        "the shipped set must arm more than one melee weapon or this test proves nothing"
    );
}

/// A melee row that deals nothing or reaches nowhere never reaches the
/// sim: it is refused, and it does not matter to this test whether the
/// refusal comes from validation or from the bake — what matters is that
/// no boot path exists that hands the world a weapon which cannot work.
/// Asserting the *stage* would gate the plumbing; asserting the outcome
/// gates the rule.
#[test]
fn a_melee_row_that_cannot_work_never_reaches_the_sim() {
    for patch in ["damage = 0", "range_m = 0"] {
        let mut srcs = sources();
        let entry = srcs.iter_mut().find(|(n, _)| *n == "weapons.toml").unwrap();
        let field = patch.split(' ').next().unwrap();
        // Rewrite the first matching field rather than appending a row:
        // an appended row would be a second definition, not a broken one.
        let mut out = String::new();
        let mut patched = false;
        for line in entry.1.lines() {
            if !patched && line.starts_with(&format!("{field} = ")) {
                out.push_str(patch);
                patched = true;
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        assert!(patched, "weapons.toml has no `{field}` line to break");
        entry.1 = out;
        let refused = match build(&srcs) {
            Err(e) => e,
            Ok(c) => c
                .bake_combat()
                .err()
                .unwrap_or_else(|| panic!("`{patch}` armed the sim anyway")),
        };
        assert!(
            !refused.is_empty(),
            "`{patch}` was refused without saying why"
        );
    }
}

/// The backpack despawn ladder bakes from the shipped balance table and
/// the rarity column `items.toml` has always declared drives it — and,
/// the point of the test, **the sim's lifetime is content's arithmetic,
/// never a code constant.** A bake that dropped the multiplier, keyed a
/// row to the wrong item, or read minutes as ticks would show up here as
/// a bag that outlives or undercuts what the file says.
#[test]
fn bake_backpack_walks_the_rarity_ladder_the_data_declares() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let bc = c.bake_backpack().expect("shipped balance must bake");
    let bp = &c.balance.backpack;
    let tick_hz = sim_core::limits::TICK_HZ;

    assert_eq!(
        bc.base_ticks,
        bp.despawn_base_min * 60 * tick_hz,
        "the floor is balance.toml's minutes at the sim's rate"
    );
    let mults = bp.mults();
    let mut seen = [false; 4];
    for item in &c.items {
        let idx = c.item_index(&item.id).expect("own id") as usize;
        let r = item.rarity.canon() as usize;
        seen[r] = true;
        assert_eq!(
            bc.despawn_ticks[idx],
            bc.base_ticks * mults[r],
            "`{}` ({:?}) must live base × its own multiplier",
            item.id,
            item.rarity
        );
    }
    assert!(seen[0], "the shipped set must exercise at least `common`");

    // A bag holding the rarest thing the set ships lives longest, and a
    // bag of nothing but the commonest rides the floor — the two ends of
    // `lifetime_ticks`, computed from the shipped table, not a fixture.
    let rarest = c
        .items
        .iter()
        .max_by_key(|i| i.rarity.canon())
        .expect("the set is non-empty");
    let commonest = c
        .items
        .iter()
        .min_by_key(|i| i.rarity.canon())
        .expect("the set is non-empty");
    let mut inv = [sim_core::gather::ItemStack::default(); sim_core::limits::INV_SLOTS];
    inv[0] = sim_core::gather::ItemStack {
        item: c.item_index(&commonest.id).unwrap(),
        count: 1,
        cond: 0,
        skin: 0,
        ..sim_core::gather::ItemStack::EMPTY
    };
    assert_eq!(bc.lifetime_ticks(&inv), bc.base_ticks);
    inv[1] = sim_core::gather::ItemStack {
        item: c.item_index(&rarest.id).unwrap(),
        count: 1,
        cond: 0,
        skin: 0,
        ..sim_core::gather::ItemStack::EMPTY
    };
    assert_eq!(
        bc.lifetime_ticks(&inv),
        bc.base_ticks * mults[rarest.rarity.canon() as usize],
        "one rare thing raises the whole bag"
    );
}

/// **The magazine column refuses what it names** (reload v1).
///
/// Written because the column is the whole mechanic: a firearm that lost
/// its `magazine` does not fail — it silently goes back to spending
/// straight out of the pack, which is a firefight with no rhythm and every
/// gate green. `RangedDef`'s own doc comments record three columns that
/// arrived armed and unread; this is what stops a fourth.
///
/// The magnitudes are deliberately NOT here. `magazine = 8` and
/// `reload_ms = 3400` are the reference's published figures for the
/// revolver (`DECISIONS.md` §open) and a knob's registry must not be argued
/// with by its own gate — what is pinned is the column's *shape*.
#[test]
fn the_magazine_rules_refuse_what_they_name() {
    // A firearm needs one. Dropping it is the silent regression above.
    refuses(
        "weapons.toml",
        "magazine = 8\nreload_ms = 3400",
        "reload_ms = 3400",
        "firearms need a nonzero magazine",
    );
    // …and a nonzero one. Zero is the value that MEANS "no magazine", so a
    // firearm carrying it reads as opting out in data rather than as a
    // mistake, which is exactly why it has to be refused at the door.
    refuses(
        "weapons.toml",
        "magazine = 8\nreload_ms = 3400",
        "magazine = 0\nreload_ms = 3400",
        "firearms need a nonzero magazine",
    );
    // A magazine needs a reload time, both ways round: a fill that costs
    // nothing is the beat the whole mechanic is, absent.
    refuses(
        "weapons.toml",
        "magazine = 8\nreload_ms = 3400",
        "magazine = 8",
        "a magazine needs a nonzero reload_ms",
    );
    // And a reload that rounds to zero ticks at `TICK_HZ` is the same
    // absence spelled as a number — 33 ms is one tick, so 16 is none.
    refuses(
        "weapons.toml",
        "magazine = 8\nreload_ms = 3400",
        "magazine = 8\nreload_ms = 16",
        "rounds to zero ticks",
    );
    // Only a firearm carries either. A bow's magazine would be a second
    // cadence to keep in step with the nock it already has, and a hatchet's
    // would be a number nothing reads — the shape `fuse_s` is refused in.
    refuses(
        "weapons.toml",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]\nmagazine = 4",
        "only firearms carry a magazine",
    );
    refuses(
        "weapons.toml",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]\nreload_ms = 1000",
        "only a weapon with a magazine carries a reload_ms",
    );
}

/// **The ninth magazine is refused at the bake — and this is the first thing
/// that ever ran that refusal.**
///
/// `bake.rs`'s own comment says why the arm exists: a weapon that lost its
/// `mag_slot` falls back to spending straight out of the pack, which is *the
/// mechanic silently gone with every gate green*. Nothing drove it.
/// `the_magazine_rules_refuse_what_they_name` above gates the six **validate**
/// rules and stops at the crate boundary; `reload.rs`'s store test checks the
/// array widths and `NO_MAG`'s range, not the bake.
///
/// The evidence it had never run is that **the message it prints was
/// malformed** — a hand-broken string literal missing its `\`, so twenty-two
/// literal spaces and no noun sat between the count and `` `Player::mag` ``.
/// Nobody had ever seen the sentence. That is what the last assertion here is
/// for, and it is not pedantry: a refusal is a thing a *person* reads at boot
/// while the shard will not start, so a garbled one costs an outage's worth of
/// confusion at exactly the wrong moment.
///
/// It cannot go through `refuses_bake`, and that is a fact about the two
/// layers rather than an inconvenience: `validate.rs` refuses nine magazine
/// rows in the *source*, so no `weapons.toml` text reaches this arm. The two
/// checks are deliberately doubled at the same threshold (validate's comment
/// says so), which leaves the bake's copy reachable only by handing it rows
/// the validator has already passed — a built `Content`, mutated. So this test
/// is also the demonstration that the second of the two is real and not
/// decoration.
#[test]
fn the_ninth_magazine_is_refused_at_the_bake() {
    // The shipped firearm, cloned. Cloning rather than hand-building keeps
    // every other column at a shape the bake already accepts, so the only
    // thing under test is the slot count — a hand-built row that tripped
    // `range_m` or a missing round would go red here and read as this
    // refusal firing when it was a different one.
    let shipped = build(&sources()).expect("the shipped set validates");
    let proto = shipped
        .weapons
        .iter()
        .find(|w| w.magazine.unwrap_or(0) > 0)
        .expect("the shipped set carries a weapon with a magazine")
        .clone();
    // A bow takes a slot too: the kind of arrow it looses (`R`).
    let already = shipped
        .weapons
        .iter()
        .filter(|w| w.magazine.unwrap_or(0) > 0 || w.kind == WeaponKind::Bow)
        .count();

    // Item ids that exist and carry no weapon row today — a duplicate row
    // trips `bake: duplicate weapon row` and would pass an assertion looking
    // only for "refused".
    let spare = [
        "item.wood",
        "item.stone",
        "item.metal_ore",
        "item.sulfur_ore",
        "item.cloth",
        "item.fat",
        "item.charcoal",
        "item.metal_frags",
    ];
    assert!(
        already + spare.len() > sim_core::limits::MAX_MAGS,
        "fixture rot: {already} shipped magazines plus {} spares \
         cannot reach MAX_MAGS ({})",
        spare.len(),
        sim_core::limits::MAX_MAGS
    );
    let armed = |n: usize| {
        let mut c = build(&sources()).expect("the shipped set validates");
        for id in spare.iter().take(n) {
            let mut w = proto.clone();
            w.id = (*id).to_string();
            c.weapons.push(w);
        }
        c
    };

    // Anti-vacuity, and it is the load-bearing half: the cap must be the
    // thing refusing. A bake that refused the *first* clone — because the
    // rows were malformed, or because `MAX_MAGS` moved to 1 — satisfies the
    // refusal below while proving nothing, and it is the shape a mutant
    // takes. Exactly `MAX_MAGS` magazine rows must still bake.
    let fits = sim_core::limits::MAX_MAGS - already;
    armed(fits).bake_combat().unwrap_or_else(|e| {
        panic!(
            "{} magazine rows is the cap, not past it: {e}",
            already + fits
        )
    });

    let err = armed(fits + 1)
        .bake_combat()
        .expect_err("a weapon past MAX_MAGS was handed a magazine slot");
    assert!(
        err.contains("weapon with a magazine"),
        "the ninth magazine was refused for the wrong reason: {err}"
    );
    assert!(
        err.contains(&format!("{}th", sim_core::limits::MAX_MAGS + 1)),
        "the refusal must name which row it is refusing, got: {err}"
    );
    // The message is a sentence a person reads at a shard that will not
    // boot. `"  "` is what a hand-broken literal leaves behind, and it is
    // the exact defect that proved this arm had never executed.
    assert!(
        !err.contains("  "),
        "the refusal is malformed — a run of spaces from a broken string \
         literal: {err:?}"
    );
}

/// **Every loaded round the shipped set can put in a body fits the bag
/// that body sheds into.**
///
/// `World::die` shed the magazine into the death spill from 2026-08-30
/// (`NOW.md` §0mag item 1), through `gather::inv_add` into the same
/// `[ItemStack; INV_SLOTS]` buffer that already carries `worn`. `inv_add`
/// is the cap — it returns what fit and destroys the rest — so the
/// overflow policy is stated and bounded, and this is the check that the
/// *shipped* set cannot reach it. Wall 4's shape: the bound is a number,
/// not a hope.
///
/// The arithmetic is per firearm `ceil(magazine / stack_max(round))` slots,
/// summed over every row with a magazine, against `INV_SLOTS - WEAR_SLOTS`
/// — the two plates are already in the buffer when the rounds arrive.
/// A set that broke this would be one where eight firearms each carry a
/// magazine several full stacks of their own ammunition deep; today it is
/// one revolver, eight rounds, a round that stacks 128, so **one slot
/// against 28**. The headroom is printed rather than asserted blind,
/// because the number moving is the interesting event.
#[test]
fn the_shed_magazines_fit_the_bag_they_shed_into() {
    let c = build(&sources()).expect("the shipped set validates");
    let cc = c.bake_combat().expect("shipped weapons must bake");
    let gc = c.bake_gather().expect("shipped gather table must bake");

    let free = sim_core::limits::INV_SLOTS - sim_core::limits::WEAR_SLOTS;
    let mut want = 0usize;
    let mut armed_rows = 0usize;
    for (item, def) in cc.ranged.iter().enumerate() {
        if def.magazine == 0 {
            continue;
        }
        armed_rows += 1;
        // The round a full magazine holds is the first ammo the weapon
        // accepts — `reload`'s own preference order — and a ceiling of
        // zero means the item cannot be carried at all, which `inv_add`
        // reads as "adds nothing" rather than as an overflow.
        let round = def.ammo[0];
        let ceiling = gc.stack_max_of(round) as usize;
        assert!(
            ceiling > 0,
            "item {item} loads a magazine of {} but its round ({round}) has no \
             stack ceiling, so a shed magazine would silently add nothing",
            def.magazine
        );
        let slots = (def.magazine as usize).div_ceil(ceiling);
        eprintln!(
            "  weapon {item}: magazine {} of round {round} (stacks {ceiling}) = {slots} slot(s)",
            def.magazine
        );
        want += slots;
    }

    // Anti-vacuity, and it is the whole of what makes the sum mean
    // anything: a bake that dropped every magazine row — which is exactly
    // what `bake_combat` did to every non-melee row until 2026-08-19 —
    // sums to zero and satisfies the bound while proving nothing.
    assert!(
        armed_rows > 0,
        "no shipped weapon carries a magazine: the sum below is vacuous"
    );
    eprintln!("shed magazines: {armed_rows} armed row(s), {want} slot(s) of {free} free");
    assert!(
        want <= free,
        "{armed_rows} shipped magazine(s) want {want} spill slots and a death bag \
         has {free} once the two worn plates are in it — the excess would be \
         destroyed by `inv_add`"
    );
}

/// The seven durability rules (item durability v0), each proven against
/// the shipped set with one edit. V7 and V4 are the two the slice's gates
/// name — the stack law everything else leans on, and the set check this
/// repo keeps getting bitten by — and the other five are the dead-row and
/// width refusals between them.
#[test]
fn the_durability_rules_refuse_what_they_name() {
    // V7: a condition-carrying item must stack to 1. The rock keeps its
    // 10 000 hundredths and grows a stack of 3 — refused, because
    // condition is per-stack state and `plan_move`/`inv_add` keep their
    // arithmetic only while no merge can ever meet two conditions.
    refuses(
        "items.toml",
        "name = \"Bat\"\nstack = 1",
        "name = \"Bat\"\nstack = 3",
        "(V7)",
    );
    // V4, the set check: a condition-carrying tool that pays on a node
    // must have a loss row there. Dropping the stone hatchet's tree row
    // leaves a tool that farms the forest free forever.
    refuses(
        "gatherables.toml",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.hatchet_stone\" = 30\n\"item.hatchet_metal\" = 30",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.hatchet_metal\" = 30",
        "(V4)",
    );
    // V1: the ceiling must fit the sim's u16 hundredths.
    refuses(
        "items.toml",
        "condition_max = 40000\n\n[[item]]\nid = \"item.pickaxe_metal\"",
        "condition_max = 90000\n\n[[item]]\nid = \"item.pickaxe_metal\"",
        "(V1)",
    );
    // V2: bare hands do not wear — a `hand` loss row is refused. The
    // bush is the one node with a hand row, so it is where the bait goes.
    refuses(
        "gatherables.toml",
        "[gatherable.yield_per_hit]\nhand = 10",
        "[gatherable.yield_per_hit]\nhand = 10\n\n[gatherable.condition_loss]\nhand = 30",
        "(V2)",
    );
    // V3: a loss row must name a tool with a yield row on the same node —
    // wear lands only on a paying hit, so a row for a non-paying tool is
    // unreachable coverage. The torch carries condition and pays nowhere.
    refuses(
        "gatherables.toml",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.hatchet_stone\" = 30\n\"item.hatchet_metal\" = 30",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.hatchet_stone\" = 30\n\"item.hatchet_metal\" = 30\n\"item.torch\" = 30",
        "(V3)",
    );
    // V5: a zero loss is an inert row, not a statement.
    refuses(
        "gatherables.toml",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.pickaxe_stone\" = 30\n\"item.pickaxe_metal\" = 30\n\"item.hammer_salvaged\" = 30\n\"item.icepick_salvaged\" = 30\n\n# Bush",
        "[gatherable.condition_loss]\n\"item.bat\" = 30\n\"item.pickaxe_stone\" = 0\n\"item.pickaxe_metal\" = 30\n\"item.hammer_salvaged\" = 30\n\"item.icepick_salvaged\" = 30\n\n# Bush",
        "(V5)",
    );
    // V6: a loss row's tool must declare a condition to lose. Strip the
    // stone hatchet's ceiling while its tree loss row still names it.
    refuses(
        "items.toml",
        "# 100 pts / 0.3 per hit (wiki-confirmed) = 333 hits, ~33 trees.\ncondition_max = 10000",
        "# 100 pts / 0.3 per hit (wiki-confirmed) = 333 hits, ~33 trees.\ncondition_max = 0",
        "(V6)",
    );
}

/// The two torch-fuel rules (torch fuel v0), each proven against the
/// shipped set with one edit.
///
/// Both exist because `light_burn` is a **predicate as well as a price** —
/// nonzero is what makes an item a light at all (`sim_core::light::is_lit`
/// fact 2) — so the two ways to write a nonsense light are a light that
/// cannot pay and a light that pays impossibly fast.
#[test]
fn the_torch_fuel_rules_refuse_what_they_name() {
    // V8: a light must have condition to spend. Strip the torch's ceiling
    // and leave its burn rate, and the shard ships a flame that burns
    // forever for nothing — the free light the field exists to forbid.
    refuses(
        "items.toml",
        "condition_max = 5000
# Hundredths of condition per minute",
        "condition_max = 0
# Hundredths of condition per minute",
        "(V8)",
    );
    // V9: the rate fits `u16`, which is what bounds the sim's per-tick
    // debit to one point without a clamp anywhere (wall 4).
    refuses(
        "items.toml",
        "light_burn = 1000",
        "light_burn = 200000",
        "(V9)",
    );
}

/// The shipped torch is **five minutes**, asserted off the two shipped
/// numbers rather than off either one.
///
/// `condition_max` and `light_burn` are each individually plausible at any
/// value and neither states the duration, which is the thing taken from
/// the reference (`reference/BALANCE.md` §6: 1/6 of a point a second off a
/// max of 50). A balance pass that moved one and not the other would leave
/// both bands green and quietly hand the player a 30-second torch.
#[test]
fn the_shipped_torch_is_five_minutes_of_light() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let torch = c
        .items
        .iter()
        .find(|i| i.id == "item.torch")
        .expect("content/items.toml no longer ships a torch");
    assert!(torch.light_burn > 0, "the torch stopped being a light");
    // Hundredths / (hundredths per minute) = minutes, exactly — and the
    // exactness is the point: the reference's rate divides its ceiling
    // whole, so a remainder here would mean one of the two moved off it.
    assert_eq!(
        torch.condition_max % torch.light_burn,
        0,
        "the torch's ceiling is no longer a whole number of minutes at \
         its own burn rate"
    );
    assert_eq!(
        torch.condition_max / torch.light_burn,
        5,
        "the shipped torch is no longer the reference's five minutes"
    );
}

/// **A torch blow wears the torch** (NOW §0tl 3): the shipped row's
/// `condition_loss` reaches the sim's melee row and the content hash, and
/// the rules that keep it honest refuse what they name.
#[test]
fn the_torch_wears_by_the_blow() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let row = c
        .weapons
        .iter()
        .find(|w| w.id == "item.torch")
        .expect("content/weapons.toml no longer arms the torch");
    assert_eq!(
        row.condition_loss,
        Some(700),
        "the torch's ~7 points a blow (the reference's) moved"
    );
    let cc = c.bake_combat().expect("shipped content must bake");
    let torch = c.item_index("item.torch").unwrap();
    assert_eq!(
        cc.wear_of(torch),
        700,
        "the blow's wear never reached the sim"
    );
    // The tools wear a point a landed blow too (the reference's base 1,
    // `BaseMelee.UpdateItemCondition`; NOW §0dur 2); the spears carry no
    // condition. And a shot wears the gun a quarter point.
    let hatchet = c.item_index("item.hatchet_stone").unwrap();
    assert_eq!(cc.wear_of(hatchet), 100);
    let revolver = c.item_index("item.revolver").unwrap();
    assert_eq!(cc.shot_wear[revolver as usize], 25);
    assert_eq!(cc.cond_max[revolver as usize], 10_000);

    let mut srcs = sources();
    let w = srcs.iter_mut().find(|(n, _)| *n == "weapons.toml").unwrap();
    w.1 = w.1.replace("condition_loss = 700", "condition_loss = 600");
    assert_ne!(
        c.hash(),
        build(&srcs).unwrap().hash(),
        "a blow's wear must move the content hash"
    );

    refuses(
        "weapons.toml",
        "condition_loss = 700",
        "condition_loss = 0",
        "(V5)",
    );
    refuses(
        "weapons.toml",
        "condition_loss = 700",
        "condition_loss = 70000",
        "(V1)",
    );
    // A spear carries no condition, so a blow has nothing to wear.
    refuses(
        "weapons.toml",
        "id = \"item.spear_stone\"\nkind = \"melee\"",
        "id = \"item.spear_stone\"\nkind = \"melee\"\ncondition_loss = 30",
        "(V6)",
    );
    // A charge is spent whole: nothing is left to wear.
    refuses(
        "weapons.toml",
        "id = \"item.satchel_charge\"\nkind = \"throwable\"",
        "id = \"item.satchel_charge\"\nkind = \"throwable\"\ncondition_loss = 30",
        "throwable",
    );
}

/// The ladder's two failure modes are refused at the boot edge: a base
/// nobody set, and a ladder that does not rise. A falling ladder would
/// make a rarer bag despawn *sooner* than a common one — the exact
/// inversion NETCODE.md §6.4's tier shape exists to prevent.
#[test]
fn a_backpack_ladder_that_does_not_rise_is_refused() {
    refuses(
        "balance.toml",
        "mult_uncommon = 4",
        "mult_uncommon = 1",
        "rise strictly",
    );
    refuses(
        "balance.toml",
        "despawn_base_min = 5",
        "despawn_base_min = 0",
        "≥ 1 minute",
    );
    refuses(
        "balance.toml",
        "mult_common = 1",
        "mult_common = 0",
        "mult_common must be ≥ 1",
    );
}

/// The survival clock, computed from the shipped data rather than
/// restated: the spans the sim plays are `balance.toml`'s minutes at the
/// sim's tick rate, every authored consumable reaches the table it is
/// keyed into, and the meters cannot be drained by a rate that empties
/// them faster than the design says.
#[test]
fn bake_survival_plays_the_clock_the_data_declares() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let sc = c.bake_survival().expect("shipped survival clock must bake");
    let s = &c.balance.survival;
    let tick_hz = sim_core::limits::TICK_HZ;

    assert_eq!(sc.max_food as u32, s.max_food);
    assert_eq!(sc.max_water as u32, s.max_water);
    assert_eq!(
        sc.food_span_ticks,
        s.food_minutes_to_empty * 60 * tick_hz,
        "the span the sim plays is balance.toml's minutes at the sim's rate"
    );
    assert_eq!(sc.water_span_ticks, s.water_minutes_to_empty * 60 * tick_hz);
    assert!(
        sc.water_span_ticks < sc.food_span_ticks,
        "thirst is the shorter fuse (DESIGN §2, and every game in the tradition)"
    );

    // Every authored row reaches the sim, keyed to its own item, and
    // nothing else in the table is food. A row that silently failed to
    // bake would be exactly the defect this whole slice exists to fix.
    let mut armed = 0;
    for con in &c.consumables {
        let idx = c
            .item_index(&con.id)
            .expect("a validated consumable names a real item") as usize;
        let row = sc.consumable[idx];
        assert_eq!(row.health as u32, con.health, "`{}` health", con.id);
        assert_eq!(row.food as u32, con.food, "`{}` food", con.id);
        assert_eq!(row.water as u32, con.water, "`{}` water", con.id);
        assert_eq!(row.seconds as u32, con.seconds, "`{}` seconds", con.id);
        assert!(row.is_food(), "`{}` must read as food", con.id);
        armed += 1;
    }
    assert!(armed >= 3, "the shipped set must author real food");
    let table_food = sc.consumable.iter().filter(|r| r.is_food()).count();
    assert_eq!(
        table_food, armed,
        "no item may be food the content did not author"
    );

    // The clock must not kill faster than the design's floor, computed
    // against the same `player_hp` the TTK anchor divides by — so the
    // survival band and the combat band cannot drift apart.
    let hp = c.balance.globals.player_hp;
    let worst = s.starve_hp_per_min + s.dehydrate_hp_per_min;
    assert!(
        hp / worst >= 5,
        "both meters empty must leave at least 5 minutes of {hp} hp at {worst} hp/min"
    );

    // And an untended fresh spawn must survive long enough that the
    // session is gathering and building, not eating: the first point of
    // damage lands no sooner than the shorter span.
    assert!(
        s.water_minutes_to_empty >= 30,
        "a fresh spawn gets at least half an hour before the clock bites"
    );

    // **The answer, priced in the clock's own units.** A validator refuses
    // content with no food source at all; this is the arithmetic that says
    // the source is worth walking to. One harvest must buy back a
    // meaningful share of a span, or the loop is a treadmill that happens
    // to pass a boolean.
    //
    // **A harvest is no longer only a bush.** This scanned nodes alone
    // until 2026-08-08, when the reference alignment moved the meters to
    // 500/250 and forage to the reference's own calorie-poor values — at
    // which point a bush bought 6 minutes and this assertion failed,
    // correctly, on a rule that had gone stale rather than on a bad number.
    // The reference's food economy is **meat-centric**: forage hydrates,
    // meat feeds, and a player who eats only berries starves. So the source
    // set is nodes AND what an animal drops, and the bar is unchanged —
    // *something* in the world has to be worth walking to, and now the
    // thing that is, is the pig.
    let gc = c.bake_gather().expect("shipped gather table must bake");
    let mc = c.bake_mobs().expect("shipped animals must bake");
    let mut best_food_min = 0u32;
    let mut best_water_min = 0u32;
    // What a kill pays, run through the fire: raw meat is not edible, so
    // the food a mob is worth is its cooked output's row.
    let cooks = c.bake_cooking().expect("shipped cooking must bake");
    for def in mc.defs.iter() {
        for drop in def.loot.iter() {
            if drop.item == sim_core::gather::NO_ITEM || drop.count == 0 {
                continue;
            }
            let eaten = cooks
                .row_for(sim_core::deploy::ARCH_FIRE, drop.item)
                .map(|r| r.output)
                .unwrap_or(drop.item);
            let row = sc.consumable[eaten as usize];
            best_food_min = best_food_min
                .max((row.food as u32 * drop.count as u32 * s.food_minutes_to_empty) / s.max_food);
            best_water_min = best_water_min.max(
                (row.water as u32 * drop.count as u32 * s.water_minutes_to_empty) / s.max_water,
            );
        }
    }
    for node in gc.nodes.iter() {
        for (item, per_hit) in [
            (node.output, node.hand_yield),
            (node.secondary.0, node.secondary.1),
        ] {
            if item == sim_core::gather::NO_ITEM || per_hit == 0 {
                continue;
            }
            let row = sc.consumable[item as usize];
            // Units of meter one pickup pays, over units the meter loses
            // in a minute — the ratio is minutes bought, and both sides
            // are the file's own numbers.
            best_food_min = best_food_min
                .max((row.food as u32 * per_hit as u32 * s.food_minutes_to_empty) / s.max_food);
            best_water_min = best_water_min
                .max((row.water as u32 * per_hit as u32 * s.water_minutes_to_empty) / s.max_water);
        }
    }
    assert!(
        best_food_min >= 20,
        "the best food in the world buys {best_food_min} min of a \
         {}-min hunger span — a source nobody would cross the island for",
        s.food_minutes_to_empty
    );
    assert!(
        best_water_min >= 5,
        "the best water a node pays buys {best_water_min} min of a \
         {}-min thirst span",
        s.water_minutes_to_empty
    );
}

/// The bush's side payout reaches the sim: the shipped table's berries,
/// keyed to the berry item, at the file's rate — and no other archetype
/// grew one by accident.
#[test]
fn bake_gather_carries_the_side_payout() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let gc = c.bake_gather().expect("shipped gather table must bake");
    let mut declared = 0;
    for g in &c.gatherables {
        let Some(s) = &g.secondary else { continue };
        declared += 1;
        let idx = c.item_index(&s.output).expect("validated secondary");
        let node = gc
            .nodes
            .iter()
            .find(|n| n.secondary.0 == idx)
            .unwrap_or_else(|| panic!("`{}` secondary never reached the sim", g.id));
        assert_eq!(
            node.secondary.1 as u32, s.per_hit,
            "`{}` secondary pays the file's rate",
            g.id
        );
        assert_ne!(node.secondary.0, node.output, "two payouts, two items");
    }
    assert_eq!(
        declared,
        gc.nodes
            .iter()
            .filter(|n| n.secondary.0 != sim_core::gather::NO_ITEM)
            .count(),
        "the sim has exactly as many side payouts as the files declare"
    );
}

/// Every shape that would make the clock silently inert is refused at
/// load. Silence is the failure mode that matters here: a zero span or a
/// zero rate does not crash, it just quietly gives back the game where
/// standing still is free — which is the gap this slice closes.
#[test]
fn a_clock_that_would_not_tick_is_refused() {
    refuses(
        "balance.toml",
        "max_water = 250",
        "max_water = 0",
        "must be ≥ 1",
    );
    refuses(
        "balance.toml",
        "water_minutes_to_empty = 120",
        "water_minutes_to_empty = 0",
        "must be ≥ 1",
    );
    refuses(
        "balance.toml",
        "dehydrate_hp_per_min = 5",
        "dehydrate_hp_per_min = 0",
        "must be ≥ 1",
    );
    // Thirst before hunger is the shape, not a tuning choice.
    refuses(
        "balance.toml",
        "water_minutes_to_empty = 120",
        "water_minutes_to_empty = 200",
        "must empty before food",
    );
    // A clock that kills a full-hp body faster than it takes to notice.
    refuses(
        "balance.toml",
        "starve_hp_per_min = 3",
        "starve_hp_per_min = 40",
        "under 5 min",
    );
    // A heal needs a span to arrive over — the sim's ramp divides by it.
    refuses(
        "consumables.toml",
        "health = 20\nfood = 0\nwater = 0\nseconds = 4",
        "health = 20\nfood = 0\nwater = 0\nseconds = 0",
        "health needs a span",
    );
}

/// The other way a clock fails silently: it ticks perfectly and the island
/// has nothing to answer it with. That shipped — five consumable rows
/// parsed, validated and hashed while `gather.bush` paid cloth and nothing
/// else in the world paid a unit of food (`findings/archive-prestamp/
/// pass-20260803-041958-02-judge.md`, ranked gap 1). Both halves are
/// refused now, and the refusals are read off the same bush the shipped
/// content answers them with.
#[test]
fn a_clock_with_no_answer_is_refused() {
    // Take the berries off the bush: hunger drains, nothing pays food.
    refuses(
        "gatherables.toml",
        "archetype = \"berry_bush\"\noutput = \"item.berries\"",
        "archetype = \"berry_bush\"\noutput = \"item.cloth_UNUSED\"",
        "is not an item",
    );
    // The honest version of the same defect — the rows simply absent: the
    // bush, the mushroom patch and the cactus's flesh, the island's forage
    // (the tree stopped paying mushrooms 2026-10-17).
    let mut srcs = sources();
    let g = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    for row in [
        "\n[[gatherable]]\nid = \"gather.bush\"\narchetype = \"berry_bush\"\n\
         output = \"item.berries\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
         [gatherable.yield_per_hit]\nhand = 5\n",
        "\n[[gatherable]]\nid = \"gather.mushroom_patch\"\narchetype = \"mushroom_patch\"\n\
         output = \"item.mushrooms\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
         [gatherable.yield_per_hit]\nhand = 3\n",
        "\n[gatherable.secondary]\noutput = \"item.cactus_flesh\"\nper_hit = 1\n",
        // And the wild crops by the lakes, which feed as well.
        "\n[[gatherable]]\nid = \"gather.wild_corn\"\narchetype = \"wild_corn\"\n\
         output = \"item.corn\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
         [gatherable.yield_per_hit]\nhand = 2\n\n\
         [gatherable.secondary]\noutput = \"item.corn_seed\"\nper_hit = 1\n",
        "\n[[gatherable]]\nid = \"gather.wild_pumpkin\"\narchetype = \"wild_pumpkin\"\n\
         output = \"item.pumpkin\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
         [gatherable.yield_per_hit]\nhand = 1\n\n\
         [gatherable.secondary]\noutput = \"item.pumpkin_seed\"\nper_hit = 1\n",
    ] {
        assert!(
            g.1.contains(row),
            "test fixture rot: `{row}` not in gatherables.toml"
        );
        g.1 = g.1.replace(row, "\n");
    }
    // Positive control for world containers v0 (2026-08-17): with the forage
    // gone the roadside food box is the island's only food, and it counts
    // because a verb opens every shipped container.
    build(&srcs).expect("the food box answers hunger since world containers v0");
    strip_food_box(&mut srcs);
    let err = build(&srcs).expect_err("a foodless island must be refused");
    assert!(
        err.contains("the clock has no answer"),
        "expected the unanswerable-clock refusal, got: {err}"
    );
    // And the thirst half. It takes **both** answers off the island now:
    // the drink verb (wire v15) is the second way to answer thirst, so
    // berries that feed but do not water are no longer enough on their own
    // to leave the shorter fuse unanswerable — which is the widening, and
    // the case below is what pins it.
    let mut srcs = sources();
    for (name, text) in srcs.iter_mut() {
        if *name == "consumables.toml" {
            // **Every node-reachable water source, not just the bush.** This
            // zeroed berries alone until 2026-08-08, when the tree grew a
            // mushroom secondary in one lane while the other moved forage to
            // the reference's hydrate-don't-feed split — so after the merge
            // the "dry island" still had a drink in it and the refusal this
            // asserts never fired. A fixture that names one row is a fixture
            // that goes stale the moment the world grows a second.
            *text = text.replace(
                "id = \"item.berries\"\nhealth = 0\nfood = 10\nwater = 20",
                "id = \"item.berries\"\nhealth = 0\nfood = 10\nwater = 0",
            );
            *text = text.replace(
                "id = \"item.mushrooms\"\nhealth = 3\nfood = 15\nwater = 5",
                "id = \"item.mushrooms\"\nhealth = 3\nfood = 15\nwater = 0",
            );
            // Corn counts toward the clock wherever a container pays it
            // (world containers v0), so the dry island dries it out too.
            *text = text.replace(
                "id = \"item.corn\"\nhealth = 0\nfood = 40\nwater = 20",
                "id = \"item.corn\"\nhealth = 0\nfood = 40\nwater = 0",
            );
            // And the cactus's flesh, the desert's drink.
            *text = text.replace(
                "id = \"item.cactus_flesh\"\nhealth = 3\nfood = 5\nwater = 20",
                "id = \"item.cactus_flesh\"\nhealth = 3\nfood = 5\nwater = 0",
            );
            // And the teas, every one of which waters (clothing v1): their
            // rows close the file, so the dry island has none.
            let teas = text
                .find("\n# Teas (Rust's tea modifiers")
                .expect("fixture rot: the teas moved");
            text.truncate(teas);
            // And the pumpkin, which grows wild by the lakes.
            *text = text.replace(
                "id = \"item.pumpkin\"\nhealth = 0\nfood = 80\nwater = 30",
                "id = \"item.pumpkin\"\nhealth = 0\nfood = 80\nwater = 0",
            );
        }
    }
    build(&srcs).expect(
        "a bush that pays no water but an armed drink verb answers thirst — \
         that is exactly what wire v15 widened the wall for",
    );
    // Disarm the drink as well and the island is dry: no gatherable pays
    // water and no verb draws it, so the clock has no answer again.
    for (name, text) in srcs.iter_mut() {
        if *name == "balance.toml" {
            // Both to zero: a cost with no water is its own refusal one
            // check earlier, and it would answer for the wrong reason.
            *text = text.replace(
                "drink_water = 30\ndrink_hp_cost = 3\ndrink_water_salt = 15",
                "drink_water = 0\ndrink_hp_cost = 0\ndrink_water_salt = 0",
            );
        }
    }
    // The food box's cooked meat waters too.
    strip_food_box(&mut srcs);
    let err = build(&srcs).expect_err("a dry island with a disarmed drink must be refused");
    assert!(
        err.contains("the clock has no answer"),
        "expected the unanswerable-clock refusal, got: {err}"
    );
}

/// The drink's own bounds. Both would ship a verb that is worse than not
/// having one — a cost with no purchase, and a mouthful that kills.
#[test]
fn a_drink_that_is_not_a_trade_is_refused() {
    refuses(
        "balance.toml",
        "drink_water = 30\ndrink_hp_cost = 3",
        "drink_water = 0\ndrink_hp_cost = 3",
        "restores no water",
    );
    refuses(
        "balance.toml",
        "drink_water = 30\ndrink_hp_cost = 3",
        "drink_water = 30\ndrink_hp_cost = 100",
        "the sea is salt, not lethal",
    );
}

/// A side payout has to be a payout: no zero, no repeat of the primary,
/// and no item that does not exist.
#[test]
fn a_secondary_that_pays_nothing_is_refused() {
    refuses(
        "gatherables.toml",
        "output = \"item.hemp_seed\"\nper_hit = 1",
        "output = \"item.hemp_seed\"\nper_hit = 0",
        "pays nothing",
    );
    refuses(
        "gatherables.toml",
        "[gatherable.secondary]\noutput = \"item.hemp_seed\"",
        "[gatherable.secondary]\noutput = \"item.cloth\"",
        "repeats the primary output",
    );
}

/// The shipped loot tables reach the sim, and reach it intact.
///
/// A table that parses, validates and hashes but never bakes is what
/// `content/loot.toml` was until this slice: eight authored rows and a
/// revolver that nothing could drop. The assertions below are the ones a
/// silent mis-bake would break — the rare row surviving at weight 1, the
/// weight sum matching what the rows say, and the container name
/// resolving to the index the sim's verb uses.
#[test]
fn the_shipped_loot_tables_bake() {
    let c = build(&sources()).unwrap();
    let lc = c.bake_loot().expect("shipped loot tables must bake");

    let t = lc
        .table(sim_core::loot::LOOT_BARREL)
        .expect("the barrel table is armed");
    // 19 → 12 when the barrel became Rust's: its twelve parts and nothing
    // else, one a barrel (2026-10-17); 16 with their tree's tank top and
    // three deployables (2026-10-18); 23 with clothing v1's seven pieces;
    // 24 with the ladder.
    assert_eq!(t.len, 24, "the barrel table lost or gained a row");
    assert_eq!((t.rolls_min, t.rolls_max), (1, 1));
    assert_eq!(t.hits, 3, "the barrel's hits came from content");

    let summed: u32 = t.entries[..t.len as usize]
        .iter()
        .map(|e| e.weight as u32)
        .sum();
    assert_eq!(
        t.total_weight, summed,
        "the baked weight sum disagrees with the rows it was summed from — \
         the roll would pick past the end of the table"
    );

    // The rarest thing on the island survived the bake at its authored
    // weight. A revolver quietly baked to weight 0 is unreachable loot
    // that every other gate would call fine.
    let w = lc
        .table(sim_core::loot::LOOT_CACHE)
        .expect("the cache table is armed");
    let revolver = c.item_index("item.revolver").expect("shipped item");
    let row = w.entries[..w.len as usize]
        .iter()
        .find(|e| e.item == revolver)
        .expect("the revolver is a waystation drop");
    // Its chance per cache, in tenths of a per mille: mean rolls × weight ÷
    // total. Their brown crate's 0.44 % since 2026-10-17, when it left the
    // barrel (16 ‰ there; theirs carries no gun).
    let per_10k = u32::from(w.rolls_min + w.rolls_max) * u32::from(row.weight) * 10_000
        / (2 * w.total_weight);
    assert_eq!(per_10k, 45, "the revolver's rarity moved");
    assert_eq!((row.count_min, row.count_max), (1, 1));

    // Every row names a real item and a sane band.
    for e in &t.entries[..t.len as usize] {
        assert!(e.weight > 0, "a zero-weight row baked");
        assert!(e.count_min > 0 && e.count_min <= e.count_max, "bad band");
        assert!(
            (e.item as usize) < sim_core::limits::MAX_ITEM_DEFS,
            "a row baked an item index past the sim's table"
        );
    }

    // The crate table is authored and armed even though nothing spawns one
    // yet; the world lane's monument is what will reach it.
    let k = lc
        .table(sim_core::loot::LOOT_CRATE)
        .expect("the crate table is armed");
    // 10 → 11: Rust's military crate components replaced gears, rope and
    // tarp (2026-10-13); still 11 once its raw materials went (2026-10-17);
    // 17 with their tree's armour and blades (2026-10-18), 18 with the F1.
    assert_eq!(k.len, 18);
    assert_eq!(k.hits, 5);
}

/// A container the sim has no verb for is a bake refusal, not a row that
/// is silently dropped — a crate table that never spawns and never says so
/// is the failure this catches.
#[test]
fn an_unknown_container_is_refused_at_bake() {
    let mut srcs = sources();
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    l.1 =
        l.1.replace("container = \"crate\"", "container = \"lockbox\"");
    let err = build(&srcs)
        .unwrap()
        .bake_loot()
        .expect_err("`lockbox` was accepted");
    assert!(err.contains("no verb for"), "got: {err}");
}

/// Wall 4 on the roll loop: `rolls_max` is per-tick work chosen by
/// content, so a table past `MAX_LOOT_ROLLS` must not boot.
///
/// The number here is not a strawman. `rolls_max` is read as a `u32` and
/// narrowed by the bake's `small()`, whose only bound is `u16::MAX` — so
/// before this cap existed, `65_535` was valid content, and one smash then
/// walked a 16-row weight table 65_535 times inside a single tick. Nothing
/// else would have caught it: the arithmetic is integer, the store is
/// fixed-capacity, and the allocator never moves.
#[test]
fn a_roll_count_past_the_cap_is_refused_at_bake() {
    let mut srcs = sources();
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    l.1 = l.1.replacen("rolls_max = 3", "rolls_max = 65535", 1);
    let err = build(&srcs)
        .unwrap()
        .bake_loot()
        .expect_err("a 65_535-roll table baked");
    assert!(err.contains("per smash"), "got: {err}");

    // And the cap itself is the container's slot count, so the shipped
    // tables sit well under it rather than against it.
    let lc = build(&sources())
        .unwrap()
        .bake_loot()
        .expect("shipped loot must bake");
    for which in [sim_core::loot::LOOT_BARREL, sim_core::loot::LOOT_CRATE] {
        let t = lc.table(which).expect("shipped table is live");
        assert!(
            t.rolls_max as usize <= sim_core::limits::MAX_LOOT_ROLLS,
            "table {which} rolls {} past the {} cap",
            t.rolls_max,
            sim_core::limits::MAX_LOOT_ROLLS
        );
    }
}

/// A container nothing can open never pays, so zero hits is content that
/// disarms itself — refused at validate, before the bake ever sees it.
#[test]
fn a_container_that_cannot_be_opened_is_refused() {
    refuses(
        "loot.toml",
        "rolls_max = 1\nhits = 3",
        "rolls_max = 1\nhits = 0",
        "would never open",
    );
}

/// **Every container pays guaranteed junk, climbing with the walk** (loot
/// guaranteed column v0, operator 2026-09-22): the reference prices its
/// whole ladder in a certain scrap payout, and our three stops take the
/// three of theirs a road walk passes — barrel 2, tools crate 5, military
/// crate 8. Baked as a CERTAIN row, not a weight, and junk is never also a
/// weighted row, which would make it neither price. The barrel's gear row
/// sits at their 1.4 % of barrels, like every metal part they put there
/// (2026-10-13).
#[test]
fn the_shipped_containers_pay_guaranteed_junk() {
    use sim_core::loot::{LOOT_BARREL, LOOT_CACHE, LOOT_CRATE};
    let c = build(&sources()).unwrap();
    let lc = c.bake_loot().expect("shipped loot must bake");
    let junk = c.item_index("item.junk").expect("junk is an item");
    let mut last = 0u16;
    for (which, want) in [(LOOT_BARREL, 2u16), (LOOT_CACHE, 5), (LOOT_CRATE, 8)] {
        let t = lc.table(which).expect("shipped table is live");
        let sure: Vec<_> = t.guaranteed[..t.guaranteed_len as usize]
            .iter()
            .filter(|g| g.item == junk)
            .collect();
        assert_eq!(sure.len(), 1, "table {which} guarantees junk exactly once");
        assert_eq!(
            (sure[0].count_min, sure[0].count_max),
            (want, want),
            "table {which}'s certain junk moved"
        );
        assert!(want > last, "the certain junk climbs with the walk");
        last = want;
        assert!(
            t.entries[..t.len as usize].iter().all(|e| e.item != junk),
            "table {which} rolls junk as well as guaranteeing it"
        );
    }
    let t = lc.table(LOOT_BARREL).expect("barrel");
    let gears = c.item_index("item.gears").expect("gears are an item");
    let row = t.entries[..t.len as usize]
        .iter()
        .find(|e| e.item == gears)
        .expect("barrels still pay gears");
    let per_mille =
        u32::from(t.rolls_min + t.rolls_max) * u32::from(row.weight) * 1000 / (2 * t.total_weight);
    assert_eq!(per_mille, 14, "the barrel's gear rate is theirs: 1.4 %");
}

/// Wall 4 on the guaranteed walk: a table past `MAX_LOOT_GUARANTEED` rows
/// does not boot — refused, never clamped, because a table that silently
/// dropped a certain payout would read as paying it.
#[test]
fn a_guaranteed_row_past_the_cap_is_refused() {
    let mut srcs = sources();
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    let from = "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }]";
    assert!(
        l.1.contains(from),
        "test fixture rot: the barrel's junk row moved"
    );
    let rows: Vec<String> = [
        "item.junk",
        "item.cloth",
        "item.fat",
        "item.rope",
        "item.tarp",
    ]
    .iter()
    .map(|i| format!("{{ item = \"{i}\", count_min = 1, count_max = 1 }}"))
    .collect();
    assert!(rows.len() > sim_core::limits::MAX_LOOT_GUARANTEED);
    l.1 =
        l.1.replacen(from, &format!("guaranteed = [{}]", rows.join(", ")), 1);
    let err = build(&srcs)
        .unwrap()
        .bake_loot()
        .expect_err("five guaranteed rows baked");
    assert!(err.contains("guaranteed rows"), "got: {err}");
}

/// A guaranteed row is validated like a weighted one, plus the one rule a
/// certain row needs: each item once.
#[test]
fn a_bad_guaranteed_row_is_refused() {
    let from = "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }]";
    refuses(
        "loot.toml",
        from,
        "guaranteed = [{ item = \"item.nonesuch\", count_min = 2, count_max = 2 }]",
        "`item.nonesuch` is not an item",
    );
    refuses(
        "loot.toml",
        from,
        "guaranteed = [{ item = \"item.junk\", count_min = 0, count_max = 2 }]",
        "bad guaranteed count range",
    );
    refuses(
        "loot.toml",
        from,
        "guaranteed = [{ item = \"item.junk\", count_min = 3, count_max = 2 }]",
        "bad guaranteed count range",
    );
    refuses(
        "loot.toml",
        from,
        "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }, \
         { item = \"item.junk\", count_min = 1, count_max = 1 }]",
        "guaranteed twice",
    );
}

/// The decay ladder must not invert.
///
/// The four numbers look like taste and one relationship in them is
/// not: if metal rots faster than wood, an upgrade spends materials to
/// *shorten* a base's life, and nothing downstream would ever say so —
/// the sweep would just quietly eat the expensive walls first. Twig
/// leads the ladder and is the same rule at the bottom: a scaffold that
/// outlasted a wooden wall would be a base, not a draft.
#[test]
fn an_inverted_decay_ladder_is_refused() {
    refuses(
        "balance.toml",
        "decay_pct_per_period = { twig = 100, wood = 34, stone = 20, metal = 13 }",
        "decay_pct_per_period = { twig = 100, wood = 13, stone = 20, metal = 34 }",
        "not monotone",
    );
    refuses(
        "balance.toml",
        "decay_pct_per_period = { twig = 100, wood = 34, stone = 20, metal = 13 }",
        "decay_pct_per_period = { twig = 20, wood = 34, stone = 20, metal = 13 }",
        "not monotone",
    );
    refuses(
        "balance.toml",
        "decay_pct_per_period = { twig = 100, wood = 34, stone = 20, metal = 13 }",
        "decay_pct_per_period = { twig = 100, wood = 34, stone = 20, metal = 0 }",
        "never rots",
    );
}

/// The ladder the sim plays is the ladder the file wrote, keyed by the
/// sim's own material codes — the conversion boundary, gated like the
/// bow's (`bows_bake_to_per_tick_integers_the_sim_can_integrate`).
#[test]
fn the_decay_ladder_reaches_the_sim_keyed_by_material() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let dc = c.bake_deployables().expect("shipped deployables must bake");
    let d = &c.balance.globals.decay_pct_per_period;
    for (m, code) in [
        (
            content::schema::Material::Wood,
            sim_core::build::MAT_WOOD as usize,
        ),
        (
            content::schema::Material::Stone,
            sim_core::build::MAT_STONE as usize,
        ),
        (
            content::schema::Material::Metal,
            sim_core::build::MAT_METAL as usize,
        ),
    ] {
        assert_eq!(
            dc.decay_pct[code] as u32, d[&m],
            "{m:?} reached the sim at the wrong index — the ladder is keyed \
             by material and a crossed pair would rot the wrong walls"
        );
    }
}

/// The code lock's row and its placement class are one thing said twice,
/// and the sim indexes on both (lock v1, `reference/DOORS.md` §9.1).
///
/// `place_deploy` picks the lock branch off the **archetype** and picks
/// "the address must hold a door" off the **placement**. A row carrying
/// one without the other is not a validation nicety: `lock` + `doorway`
/// is a lock that mints a deploy record standing in an empty doorway, and
/// `box` + `door` is a chest a player is invited to hang on a door.
/// Neither crashes anything, which is exactly why it needs a gate.
#[test]
fn a_lock_and_its_placement_class_are_refused_apart() {
    refuses(
        "deployables.toml",
        "archetype = \"lock\"\nplacement = \"door\"",
        "archetype = \"lock\"\nplacement = \"doorway\"",
        "a lock is placement `door`",
    );
    refuses(
        "deployables.toml",
        "archetype = \"box\"\nplacement = \"any\"",
        "archetype = \"box\"\nplacement = \"door\"",
        "placement `door` is the lock's alone",
    );
}

/// One lock row, or none.
///
/// `deploy::lock_row` resolves the item a taken-off lock hands back by
/// scanning the baked table for the archetype. With two rows that scan
/// picks the first and returns the wrong item — silently, only on the
/// take verb, and only for whoever bolted the second kind on.
#[test]
fn a_second_lock_row_is_refused() {
    refuses(
        "deployables.toml",
        "id = \"item.lock_code\"\narchetype = \"lock\"",
        "id = \"item.hammer\"\narchetype = \"lock\"\nplacement = \"door\"\nmatter = \"metal\"\nhp = 100\n\n[[deployable]]\nid = \"item.lock_code\"\narchetype = \"lock\"",
        "the sim can only name one",
    );
}

/// The lock reaches the sim as a real baked row the placement path can
/// find, and it is the only one wearing `PLACE_DOOR`.
#[test]
fn the_code_lock_bakes_to_the_archetype_the_sim_branches_on() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let dc = c.bake_deployables().expect("shipped deployables must bake");
    let rows: Vec<_> = dc.defs[..dc.def_count as usize]
        .iter()
        .filter(|d| d.arch == sim_core::deploy::ARCH_LOCK)
        .collect();
    assert_eq!(
        rows.len(),
        2,
        "the code lock and the key lock reach the sim"
    );
    for r in &rows {
        assert_eq!(
            r.placement,
            sim_core::deploy::PLACE_DOOR,
            "the lock's placement class is the one that wants an occupied address"
        );
    }
    assert_eq!(
        dc.key_lock_item,
        c.item_index("item.lock_key")
            .expect("the key lock is an item"),
        "the keyed row must resolve to the item the take verb hands back"
    );
    assert!(rows
        .iter()
        .any(|r| r.item == c.item_index("item.lock_code").unwrap()));
    for d in dc.defs[..dc.def_count as usize].iter() {
        assert!(
            d.arch == sim_core::deploy::ARCH_LOCK || d.placement != sim_core::deploy::PLACE_DOOR,
            "a non-lock wears the lock's placement class"
        );
    }
}

/// The bow's ballistics reach the sim as **per-tick integers**, and the
/// numbers are the data's own converted once.
///
/// This is the gate on the conversion boundary that ranged v0 opened. Every
/// number `ranged.rs` integrates with is produced here and nowhere else, so
/// a wrong divisor is a projectile that flies at the right speed in the
/// wrong units — which looks like a balance problem rather than a bug, and
/// is the reason the arithmetic is asserted against `weapons.toml` rather
/// than against a remembered constant.
#[test]
fn bows_bake_to_per_tick_integers_the_sim_can_integrate() {
    use sim_core::gather::NO_ITEM;
    use sim_core::limits::{ARROW_STEP_MM, MAX_ARROW_LIFE_TICKS, MAX_ARROW_SUBSTEPS, TICK_HZ};

    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped weapons must bake");

    let mut bows = 0;
    for w in &c.weapons {
        let idx = c.item_index(&w.id).expect("weapon arms an item") as usize;
        let baked = cc.ranged[idx];
        if w.kind != content::schema::WeaponKind::Bow {
            // A firearm shares this table and is the one row in it that is
            // NOT a projectile: `hitscan` is what separates them, and it is
            // asserted both ways here so a bake that set the flag on
            // everything would fail rather than read as covered.
            if w.kind == content::schema::WeaponKind::Firearm {
                assert!(
                    baked.hitscan,
                    "`{}` is a firearm and must bake as hitscan",
                    w.id
                );
                continue;
            }
            assert_eq!(
                baked.damage, 0,
                "`{}` is neither a bow nor a firearm and must not be armed in the ranged table",
                w.id
            );
            continue;
        }
        bows += 1;
        assert!(
            !baked.hitscan,
            "`{}` is a bow — its arrow flies, so it must not bake as hitscan",
            w.id
        );
        assert_eq!(baked.damage as u32, w.damage, "`{}` damage", w.id);
        assert_eq!(
            baked.rate_ticks as u32,
            TICK_HZ * 60 / w.rate_per_min,
            "`{}` ticks between shots",
            w.id
        );
        assert_eq!(
            baked.range_mm,
            w.range_m * 1000,
            "`{}` reach in millimetres",
            w.id
        );

        // The round list bakes in **declared order** — order is the whole
        // ammo policy until a switch verb exists (`PROJECTILES.md` §9.3),
        // so a bake that sorted or deduped it would silently change which
        // arrow a bow reaches for first.
        let rounds = w.ammo.as_ref().expect("validate refuses a bow without one");
        for (slot, id) in rounds.iter().enumerate() {
            assert_eq!(
                baked.ammo[slot],
                c.item_index(id).expect("round is an item"),
                "`{}` round {slot} is the one it names",
                w.id
            );
        }
        for slot in rounds.len()..baked.ammo.len() {
            assert_eq!(
                baked.ammo[slot], NO_ITEM,
                "`{}` pads unused round slots rather than repeating one",
                w.id
            );
        }

        // Every round the bow lists must fly, and must come down: an arrow
        // flies until something stops it (`ranged::draw`), so its reach is
        // its own speed and drop. This asserts the sim's arithmetic against
        // the data for each round in turn.
        for id in rounds {
            let a = c
                .ammo
                .iter()
                .find(|a| &a.id == id)
                .expect("validate refuses a round with no [[ammo]] row");
            let ball = cc
                .ammo_def(c.item_index(id).expect("round is an item"))
                .expect("a listed round is armed");
            assert_eq!(
                ball.speed_mmpt as u32,
                a.speed_mps * 1000 / TICK_HZ,
                "`{id}` muzzle speed in mm/tick"
            );
            let rate2 = TICK_HZ * TICK_HZ;
            assert_eq!(
                ball.drop_mmpt2 as u32,
                (a.drop_mps2 * 1000 + rate2 / 2) / rate2,
                "`{id}` drop in mm/tick^2, to the nearest"
            );

            // Every shot aimed at something lands before the backstop. A
            // 45° lob outlives it, as Rust's does its own eight seconds
            // (`MAX_ARROW_LIFE_TICKS`), but the low arc onto flat ground
            // 200 m out — past any body a bow is loosed at — comes down
            // inside it. A round that cannot reach 200 m (the fire arrow's
            // is about 160) is held to nine tenths of its own reach, and
            // none may fall short of 100 m.
            let (v, g) = (f64::from(ball.speed_mmpt), f64::from(ball.drop_mmpt2));
            let life = f64::from(MAX_ARROW_LIFE_TICKS);
            assert!(
                g > 0.0 && v * v / g > 100_000.0,
                "`{}` firing `{id}` cannot reach 100 m",
                w.id
            );
            let target = (0.9 * v * v / g).min(200_000.0);
            let sin_2t = target * g / (v * v);
            let flight = 2.0 * v * (0.5 * sin_2t.asin()).sin() / g;
            assert!(
                flight < life,
                "`{}` firing `{id}`: a shot at {:.0} m is still in the air at the backstop \
                 ({flight:.0} ticks)",
                w.id,
                target / 1000.0
            );

            // And the sampler wall, checked on the shipped rows rather than
            // only on the refusal path below — a round that sits exactly on
            // the ceiling would be traced honestly by one sample per step
            // and nothing would say so.
            assert!(
                ball.speed_mmpt as usize <= ARROW_STEP_MM as usize * MAX_ARROW_SUBSTEPS,
                "`{id}` outruns the collision sampler at {} mm/tick",
                ball.speed_mmpt
            );
        }
    }
    assert_eq!(bows, 3, "a bow, a crossbow and the rocket launcher");
}

/// The revolver reaches the sim, armed, and kills inside the band
/// `balance.toml` declares for a firearm.
///
/// **This is the gate on a charged dead end rather than on a number.**
/// Until 2026-08-19 `bake_combat` dropped every row that was not melee,
/// throwable or bow, and the revolver was not inert data while it sat
/// there: it is a barrel drop at weight 1 (`the_shipped_loot_tables_bake`),
/// it has a recipe, it is on the research ladder behind pistol rounds, and its
/// round both drops and crafts. So a player could spend scrap on the
/// research, materials on the gun and more on ammo, and pull the trigger on
/// nothing. What this asserts is the whole chain out of that: the row bakes,
/// it bakes as hitscan, its round is the one it names, its reach is
/// traceable at the sampler's spacing, and the hits it takes to kill is the
/// number the band already gates.
#[test]
fn the_firearm_reaches_the_sim_and_kills_in_the_band_it_declares() {
    use sim_core::gather::NO_ITEM;
    use sim_core::limits::{ARROW_STEP_MM, MAX_BULLET_SUBSTEPS, TICK_HZ};

    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped weapons must bake");
    let [lo, hi] = c.balance.bands.ttk_firearm;

    let mut guns = 0;
    for w in &c.weapons {
        if w.kind != content::schema::WeaponKind::Firearm {
            continue;
        }
        guns += 1;
        let idx = c.item_index(&w.id).expect("weapon arms an item") as usize;
        let baked = cc.ranged[idx];
        assert!(baked.hitscan, "`{}` must bake as hitscan", w.id);
        assert_eq!(baked.damage as u32, w.damage, "`{}` damage", w.id);
        assert_eq!(
            baked.rate_ticks as u32,
            TICK_HZ * 60 / w.rate_per_min,
            "`{}` ticks between shots",
            w.id
        );
        assert_eq!(
            baked.range_mm,
            w.range_m * 1000,
            "`{}` reach in millimetres",
            w.id
        );

        // The rounds, in declared order and `NO_ITEM`-padded — the bow's
        // rule, because it is the same field and the same policy.
        let rounds = w
            .ammo
            .as_ref()
            .expect("validate refuses a firearm without one");
        for (slot, id) in rounds.iter().enumerate() {
            assert_eq!(
                baked.ammo[slot],
                c.item_index(id).expect("round is an item"),
                "`{}` round {slot} is the one it names",
                w.id
            );
            // And it is a round that flies (`sim_core::bullet`): Rust's
            // rounds have travel time and drop, and every shipped one does.
            let flies = cc
                .ammo_def(c.item_index(id).expect("round is an item"))
                .unwrap_or_else(|| panic!("`{}` round `{id}` carries no ballistics", w.id));
            // Its fastest tick, out of this barrel, is one the bullet's
            // sampler traces at a trunk's spacing.
            let speed = baked.gun.muzzle(flies.speed_mmpt);
            let taps = speed as usize / ARROW_STEP_MM as usize + 1;
            assert!(
                taps <= MAX_BULLET_SUBSTEPS,
                "`{}` round `{id}` needs {taps} samples a tick, past {MAX_BULLET_SUBSTEPS}",
                w.id
            );
        }
        for slot in rounds.len()..baked.ammo.len() {
            assert_eq!(
                baked.ammo[slot], NO_ITEM,
                "`{}` pads unused round slots rather than repeating one",
                w.id
            );
        }

        // The exact cadence, to the 256th of a tick (`ranged::cadence`).
        assert_eq!(
            baked.rate_sub,
            (TICK_HZ * 60 * 256 + w.rate_per_min / 2) / w.rate_per_min,
            "`{}` sub-tick cadence",
            w.id
        );

        // Hits to kill, computed the way the sim computes it — the melee
        // test's arithmetic against the firearm band.
        // A shotgun's shell lands as one blow, its pellets summed.
        let blow = baked.damage * u16::from(baked.gun.pellets.max(1));
        let mut hp = cc.player_hp;
        let mut hits = 0u32;
        while hp > 0 {
            hp -= blow.min(hp);
            hits += 1;
        }
        assert!(
            (lo..=hi).contains(&hits),
            "`{}` kills in {hits} shots, outside the declared firearm TTK band {lo}..={hi}",
            w.id
        );
    }
    assert_eq!(guns, 9, "the revolver and Rust's eight (guns v1)");
}

/// A firearm reaching further than one shot can be sampled is refused at
/// boot, not clamped at tick time — the round's sampler wall, one clock
/// over. A clamped reach is a gun that shoots through cover past some
/// distance the data never admits to.
#[test]
fn a_firearm_that_outreaches_the_collision_sampler_is_refused() {
    // Only an instant round is traced over the whole reach at once, so the
    // pistol round loses its ballistics first.
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == "weapons.toml").unwrap();
    let row = "[[ammo]]\nid = \"item.pistol_ammo\"\nspeed_mps = 300\ndrop_mps2 = 10\n";
    assert!(
        entry.1.contains(row),
        "test fixture rot: the pistol round's row"
    );
    entry.1 = entry
        .1
        .replace(row, "")
        .replacen("range_m = 150", "range_m = 500", 1);
    let err = build(&srcs)
        .expect("validates")
        .bake_combat()
        .expect_err("a 500 m instant pistol was baked");
    assert!(err.contains("shoot through cover"), "{err}");
}

/// A barrel that sends its round out faster than a bullet's sampler can
/// trace is refused at boot — the round's own wall, through the barrel's
/// `velocity_pct`. The bolt's 175 % of 5.56 is 656 m/s; 400 % is 1 500.
#[test]
fn a_barrel_that_outruns_the_bullet_sampler_is_refused() {
    refuses_bake(
        "weapons.toml",
        "velocity_pct = 175",
        "velocity_pct = 400",
        "collision sampler",
    );
}

/// A muzzle speed the collision sampler cannot trace is refused at boot,
/// not clamped at tick time. A clamped projectile is a weapon whose reach
/// is a lie the data never admits to, and it would first be noticed as an
/// arrow passing through a wall.
///
/// **The refusal belongs to the round, not to the bow, and that is the
/// point of where it now lives** (`reference/PROJECTILES.md` §9.3). While
/// the speed sat on the weapon, an untraceably fast arrow was only refused
/// if some weapon declared that speed; with the speed on the ammo, the
/// arrow is refused whichever bow picks it up — including a bow added later
/// that lists it as a second round.
#[test]
fn a_round_that_outruns_the_collision_sampler_is_refused() {
    refuses_bake(
        "weapons.toml",
        "speed_mps = 50",
        "speed_mps = 400",
        "collision sampler",
    );
}

/// A bow naming a round with no `[[ammo]]` row is refused at boot.
///
/// This is the check the schema move exists for. A bow used to carry its own
/// ballistics and could not be missing them; now it names rounds that have
/// to supply them, and the failure mode without this refusal is quiet — the
/// round bakes to a zero-speed `AmmoDef`, `ammo_def` filters it out, and the
/// bow silently refuses to fire with a full quiver.
#[test]
fn a_bow_whose_round_has_no_ballistics_is_refused() {
    refuses(
        "weapons.toml",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]",
        "ammo = [\"item.cloth\"]",
        "no [[ammo]] row",
    );
}

/// A weapon may not list the same round twice.
///
/// Order is the whole of the ammo policy until a switch verb exists, so a
/// duplicate is not harmless padding — it is an entry that can never be
/// reached, in the one field whose meaning is its ordering.
#[test]
fn a_weapon_that_lists_a_round_twice_is_refused() {
    refuses(
        "weapons.toml",
        "ammo = [\"item.arrow_wood\", \"item.arrow_hv\", \"item.arrow_bone\", \"item.arrow_fire\"]",
        "ammo = [\"item.arrow_wood\", \"item.arrow_wood\"]",
        "listed twice",
    );
}

/// A round with no muzzle speed is refused rather than defaulted.
///
/// Zero is a division at the shot (`range_mm / speed`), and it is also the
/// inert value the whole table starts at, so a shipped zero would be
/// indistinguishable from an unarmed slot.
#[test]
fn a_round_that_cannot_fly_is_refused() {
    refuses(
        "weapons.toml",
        "speed_mps = 50",
        "speed_mps = 0",
        "muzzle speed",
    );
}

/// Ballistics live on the round, and the whole point is that a second round
/// on one bow flies by its own numbers.
///
/// The shipped bow lists Rust's four kinds a hunting bow fires — wooden,
/// high velocity, bone, fire — and the bake keeps all four, in order, each
/// with its own speed, drop and share of the bow's damage (§9.3's capacity,
/// now shipped rather than asserted by a fixture), and only the fire arrow
/// lights a fire.
#[test]
fn one_bow_carries_several_rounds_each_with_its_own_ballistics() {
    let c = build(&sources()).expect("shipped content builds");
    let cc = c.bake_combat().expect("and it bakes");

    let bow = c.item_index("item.bow").expect("the bow is an item");
    let ids = [
        "item.arrow_wood",
        "item.arrow_hv",
        "item.arrow_bone",
        "item.arrow_fire",
    ]
    .map(|id| c.item_index(id).expect("a listed round is an item"));
    let baked = cc.ranged[bow as usize];
    assert_eq!(
        baked.ammo, ids,
        "the bow keeps its rounds in declared order"
    );
    let [wood, hv, bone, fire] = ids.map(|i| cc.ammo_def(i).expect("each round is armed"));
    // And they fly differently: an arrow flies until something stops it,
    // so its reach is the round's (`v²/g` on flat ground) — the reason
    // neither a flight time nor a range could stay on the weapon.
    let reach = |d: sim_core::combat::AmmoDef| {
        u32::from(d.speed_mmpt) * u32::from(d.speed_mmpt) / u32::from(d.drop_mmpt2).max(1)
    };
    assert!(
        reach(hv) > reach(wood) && reach(wood) > reach(bone) && reach(bone) > reach(fire),
        "high velocity outflies wood, which outflies bone, which outflies fire"
    );
    assert_eq!(
        (
            wood.damage_pct,
            hv.damage_pct,
            bone.damage_pct,
            fire.damage_pct
        ),
        (100, 80, 80, 80),
        "Rust's 50 / 40 / 40 / 40 off one bow"
    );
    let tick_hz = sim_core::limits::TICK_HZ as u16;
    assert_eq!(fire.fire_ticks, [20 * tick_hz, 40 * tick_hz]);
    assert!([wood, hv, bone].iter().all(|r| r.fire_ticks == [0, 0]));
}

// ---------------------------------------------------------------------------
// The spawn kit
//
// **It is on every player's critical path now**, which is a change of kind and
// not of degree. Until 2026-08-15 it was testing scaffolding — nine entries
// whose own comment called them that — and this block existed so a kit that
// silently granted nothing would be found by a gate rather than by somebody
// wondering why their hands were empty. It is now the reference's naked spawn
// (a rock and a torch, DECISIONS.md 2026-08-15), it is granted again on every
// respawn (`World::wake`), and with bare hands paying nothing on any swung
// node it is the ONLY thing standing between a fresh body and a world it
// cannot touch. So the assertions below pin the decision, not the plumbing.

/// The kit is exactly the rock and the torch, on the belt, and the rock is a
/// live tool on every node the game is farmed from.
///
/// Three claims, each of which was true of the old kit for a different reason
/// and would be a different bug if it broke:
///
/// - **Exactly two entries, in order.** The spoken kit is "a rock and a
///   torch"; a third entry is content nobody spoke.
/// - **Both on the belt.** `grant_kit` writes slots in order, so this is
///   free today — but it is the property that makes the kit usable without a
///   trip to the inventory, and it was load-bearing when the kit was nine
///   deep and could push a tool past `HOTBAR_SLOTS`.
/// - **Every entry is a single hand item, never a stack of material.** This
///   is what makes the kit safe to re-grant on death: the old kit could not
///   be, because 900 wood on every respawn is an item printer, and that
///   arithmetic is the whole of `world.rs::wake`'s argument. A material row
///   added back here re-opens it silently — nothing in `sim-core` can see
///   the difference between a tool and a stack of wood.
#[test]
fn the_spawn_kit_bakes_and_seats() {
    let c = build(&sources()).expect("content builds");
    let kit = c.bake_spawn_kit().expect("the kit bakes");

    let rock = c.item_index("item.bat").expect("the rock is an item");
    let torch = c.item_index("item.torch").expect("the torch is an item");
    let granted: Vec<(u16, u16)> = kit.stacks[..kit.count as usize]
        .iter()
        .map(|s| (s.item, s.count))
        .collect();
    assert_eq!(
        granted,
        vec![(rock, 1), (torch, 1)],
        "the naked spawn is a rock and a torch, in that order \
         (DECISIONS.md 2026-08-15) — this kit is something else"
    );
    assert!(
        kit.count as usize <= sim_core::limits::HOTBAR_SLOTS,
        "the kit runs past the belt: {} entries",
        kit.count
    );

    // Tools, not materials — the re-grant safety property, read off the
    // shipped item rows rather than off the two ids above.
    for e in &c.balance.spawn_kit {
        let item = c.item(&e.item).expect("kit names a shipped item");
        assert_eq!(
            item.slot,
            content::schema::EquipSlot::Hand,
            "`{}` is not a hand item — a kit of materials cannot be \
             re-granted on death (world.rs::wake)",
            e.item
        );
        assert_eq!(
            e.count, 1,
            "`{}` grants {} — a kit entry above 1 is a stack of goods, \
             which is the item printer `wake` is priced against",
            e.item, e.count
        );
    }

    // And the rock actually works: with no `hand` row on any swung node,
    // a kit whose tool paid nothing would be a naked spawn wearing a kit.
    let gc = c.bake_gather().expect("gather bakes");
    let mut swung = 0;
    for node in gc.nodes.iter() {
        if node.output == sim_core::gather::NO_ITEM || node.hits < 2 {
            continue; // the bush is a one-hit pickup, not a swung node
        }
        swung += 1;
        assert!(
            node.yield_for(rock) > 0,
            "a swung node pays the spawn kit's rock nothing — the loop \
             cannot start from the beach"
        );
        assert_eq!(
            node.yield_for(sim_core::gather::NO_ITEM),
            0,
            "a swung node still pays bare hands — DECISIONS.md 2026-08-15"
        );
    }
    assert!(swung >= 4, "only {swung} swung nodes — this gate got thin");
}

/// Absent is legal, and it means naked — **while bare hands can start the
/// loop.** The default matters more than the alpha kit does: a public shard
/// wants a beach spawn, and `#[serde(default)]` is what lets that be
/// expressed by deleting a table rather than by editing code.
///
/// The fixture restores a `hand` row on the tree first, because over the
/// SHIPPED gatherables (no swung node pays bare hands, DECISIONS.md
/// 2026-08-15) an absent kit is an unwinnable world and the boot rule
/// refuses it — that half is `a_kit_that_cannot_start_the_loop_is_refused`.
#[test]
fn no_spawn_kit_is_a_naked_spawn() {
    let mut srcs = sources();
    let g = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    let anchor = "[gatherable.yield_per_hit]\n\"item.bat\" = 50";
    assert!(
        g.1.contains(anchor),
        "fixture rot: the tree's rock row moved"
    );
    g.1 = g.1.replace(
        anchor,
        "[gatherable.yield_per_hit]\nhand = 25\n\"item.bat\" = 50",
    );
    let entry = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    let cut = entry
        .1
        .find("[[spawn_kit]]")
        .expect("the alpha kit is there");
    entry.1.truncate(cut);
    let c = build(&srcs).expect("with a hand row back, content without a spawn kit validates");
    let kit = c.bake_spawn_kit().expect("an absent kit bakes");
    assert_eq!(kit.count, 0, "an absent kit granted something");
}

/// The boot rule (NOW.md §0kit remainder 2, landed 2026-08-17): with no
/// `hand` row on any swung node, a kit that grants no paying tool boots a
/// world where every swing is refused forever — unwinnable, and until this
/// rule it validated green. Three cases: the empty kit, the kit of
/// non-tools, and the coupling itself (a restored hand row makes the empty
/// kit a legal naked spawn again, so the rule fires on the pair of tables
/// and never on the kit alone).
#[test]
fn a_kit_that_cannot_start_the_loop_is_refused() {
    // An empty kit over handless nodes: delete the whole table.
    let mut srcs = sources();
    let entry = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    let cut = entry
        .1
        .find("[[spawn_kit]]")
        .expect("the alpha kit is there");
    entry.1.truncate(cut);
    let err = build(&srcs).expect_err("an empty kit over handless swung nodes booted");
    assert!(
        err.contains("no tool any swung node pays"),
        "expected the unwinnable-spawn refusal, got: {err}"
    );

    // A kit of only the torch: an item, a hand item even, and a tool no
    // swung node has a yield row for.
    refuses(
        "balance.toml",
        "[[spawn_kit]]\nitem = \"item.bat\"\ncount = 1\n\n",
        "",
        "no tool any swung node pays",
    );

    // The coupling: restore a hand row on one swung node and the same
    // empty kit is a naked beach spawn again, not a refusal.
    let mut srcs = sources();
    let g = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    let anchor = "[gatherable.yield_per_hit]\n\"item.bat\" = 50";
    assert!(
        g.1.contains(anchor),
        "fixture rot: the tree's rock row moved"
    );
    g.1 = g.1.replace(
        anchor,
        "[gatherable.yield_per_hit]\nhand = 25\n\"item.bat\" = 50",
    );
    let entry = srcs.iter_mut().find(|(n, _)| *n == "balance.toml").unwrap();
    let cut = entry
        .1
        .find("[[spawn_kit]]")
        .expect("the alpha kit is there");
    entry.1.truncate(cut);
    build(&srcs).expect("a hand row on the tree makes the empty kit legal again");
}

/// The four refusals, re-anchored on the rock when the kit became a rock
/// and a torch (2026-08-15). They read the same because the rules did not
/// move — only the row they are spelled against.
#[test]
fn spawn_kit_refusals() {
    // An item the tables do not have.
    refuses(
        "balance.toml",
        "[[spawn_kit]]\nitem = \"item.bat\"",
        "[[spawn_kit]]\nitem = \"item.jetpack\"",
        "no such item",
    );
    // A count of zero — a slot that would draw empty.
    refuses(
        "balance.toml",
        "item = \"item.bat\"\ncount = 1",
        "item = \"item.bat\"\ncount = 0",
        "grants 0",
    );
    // Past the item's own stack size, which for the rock is 1 — so this
    // case is now tighter than it was against the hammer, not looser.
    refuses(
        "balance.toml",
        "item = \"item.bat\"\ncount = 1",
        "item = \"item.bat\"\ncount = 99",
        "past its own stack size",
    );
    // The same item twice — `grant_kit` writes slots and never merges, so
    // this is a typo that halves what the author meant.
    refuses(
        "balance.toml",
        "[[spawn_kit]]\nitem = \"item.bat\"\ncount = 1",
        "[[spawn_kit]]\nitem = \"item.bat\"\ncount = 1\n\n[[spawn_kit]]\nitem = \"item.bat\"\ncount = 1",
        "granted twice",
    );
}

/// The shipped pig crosses wall 7 intact: content says seconds, metres and
/// percentages, and the sim receives ticks, centimetres and a move axis.
#[test]
fn the_shipped_pig_bakes() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let mc = c.bake_mobs().expect("the pig must bake");
    let pig = mc.def(sim_core::mob::MOB_PIG);

    assert_eq!(pig.hp, 150);
    // 50% and 80% of the −127..=127 axis, floored.
    assert_eq!(pig.gait, 63);
    assert_eq!(pig.flee_gait, 101);
    // **The catchability relation, and it is gameplay rather than balance.**
    // The flight rides the sprint button, so the pig's top speed is
    // `run_pct` of `SPRINT_SPEED`. Since 2026-10-24 a sprint beats it
    // (operator: animals "not overpowered"): a charge can be run from and a
    // hurt pig run down. What it may never do is outrun the player, or a
    // hurt pig is simply gone.
    assert_eq!(pig.run_pct, 80);
    let wolf = mc.def(sim_core::mob::MOB_WOLF);
    assert!(
        wolf.run_pct > 100,
        "a wolf at {}% of the sprint can be outrun, and the reference's cannot",
        wolf.run_pct
    );
    // Seconds → ticks at the sim's own rate, so this asserts the
    // conversion and not the number: 3 s and 300 s at 30 Hz.
    assert_eq!(pig.flee_ticks as u32, 3 * sim_core::limits::TICK_HZ);
    assert_eq!(pig.respawn_ticks, 300 * sim_core::limits::TICK_HZ);
    // Metres → centimetres, the unit the sim compares distances in.
    assert_eq!(pig.roam_cm, 6_000);
    assert_eq!(pig.spook_cm, 800);
    // Prey's flinch is not clock-keyed. Asserted rather than assumed
    // because the field is required on every row, so "the pig's night
    // radius" is a number somebody chose and not one the schema defaulted:
    // equal is the choice, and this is where changing it costs a test.
    assert_eq!(pig.night_spook_cm, pig.spook_cm);
    // The leash must be wider than the fright radius or a pig spends its
    // life being turned around — validate refuses it, assert it here too
    // because this is the pair that produces the behaviour.
    assert!(pig.roam_cm > pig.spook_cm);

    // Drops resolve to real item indices, in file order — meat, fat, cloth,
    // bone and leather, and the spare row stays empty.
    assert_eq!(pig.loot.len(), sim_core::mob::MOB_LOOT_ROWS);
    assert_eq!(pig.loot[5].item, sim_core::gather::NO_ITEM);
    for i in 0..5 {
        assert_ne!(pig.loot[i].item, sim_core::gather::NO_ITEM);
        assert!(pig.loot[i].count > 0);
    }
    assert_ne!(pig.loot[0].item, pig.loot[1].item);
}

/// **The shipped wolf hunts a narrower circle after dusk, and the sim asks
/// the right question to find that out.**
///
/// Two halves, deliberately in one test because either alone passes for the
/// wrong reason: the *table* (30 m by day, 15 m by night, through the same
/// metres→centimetres crossing every other radius makes) and the *selector*
/// (`spook_at` returns the day number in daylight and the night number
/// after dusk). A table with no selector is a field nothing reads; a
/// selector over equal numbers is a branch nothing distinguishes.
///
/// The direction is asserted as an inequality rather than as `15`, so a
/// balance pass may retune the number without touching this file — but it
/// may not quietly invert the design, which is the part that has a source
/// (`content/mobs.toml`'s comment, and `DECISIONS.md` §open "nocturnal
/// senses").
#[test]
fn the_shipped_wolf_hunts_a_narrower_circle_after_dusk() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let mc = c.bake_mobs().expect("the wolf must bake");
    let wolf = mc.def(sim_core::mob::MOB_WOLF);

    assert_eq!(wolf.spook_cm, 3_000);
    assert_eq!(wolf.night_spook_cm, 1_500);
    assert!(
        wolf.night_spook_cm < wolf.spook_cm,
        "the predator's night radius must not be the wider one: the \
         reference game shipped wider-at-night and removed it"
    );
    // The leash still clears the widest radius in force at any hour.
    assert!(wolf.roam_cm > wolf.spook_cm.max(wolf.night_spook_cm));
    // And the bite is reachable at the tighter hour, or it is a bite on
    // something the animal never noticed.
    assert!(wolf.attack_range_cm <= wolf.night_spook_cm);

    // The selector, against the shipped table.
    let day = (0..sim_core::limits::DAY_TICKS)
        .find(|&t| !sim_core::world::is_night(t))
        .expect("the cycle must contain a day");
    let night = (0..sim_core::limits::DAY_TICKS)
        .find(|&t| sim_core::world::is_night(t))
        .expect("the cycle must contain a night");
    assert_eq!(wolf.spook_at(day), wolf.spook_cm);
    assert_eq!(wolf.spook_at(night), wolf.night_spook_cm);
}

/// **The brain's numbers came out of code unchanged** (`NOW.md` §0m item 7).
/// They were constants in `brain.rs` and `noise.rs` that every species
/// shared; the shipped rows carry them now, and the bake must hand the sim
/// what the constants were, units converted, or every animal on the island
/// changed behaviour the day they moved. The sim's tests run on
/// `MobContent::probe_fixture`, whose rows are those constants, so the
/// shipped rows are held to it: a balance pass that retunes one moves the
/// fixture with it.
#[test]
fn the_brain_numbers_bake_to_what_the_code_had() {
    use sim_core::mob::{
        MobContent, MOB_CARRIER, MOB_LURCHER, MOB_PIG, MOB_STAG, MOB_STRAY, MOB_WARDEN, MOB_WOLF,
    };
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let mc = c.bake_mobs().expect("shipped animals must bake");
    let fx = MobContent::probe_fixture();
    let brain = |d: sim_core::mob::MobDef| {
        (
            d.pack_biters,
            d.give_up_tries,
            d.heal_after_ticks,
            d.heal_parts,
            d.howl_ticks,
            d.orbit_cm,
            d.sleep_pct,
            d.ear,
            d.hear,
        )
    };
    // The fixture has no stag; a stag's brain is the pig's.
    for (kind, like) in [
        (MOB_PIG, MOB_PIG),
        (MOB_WOLF, MOB_WOLF),
        (MOB_STAG, MOB_PIG),
        (MOB_STRAY, MOB_STRAY),
        (MOB_CARRIER, MOB_CARRIER),
        (MOB_LURCHER, MOB_LURCHER),
        (MOB_WARDEN, MOB_WARDEN),
    ] {
        assert_eq!(
            brain(mc.def(kind)),
            brain(fx.def(like)),
            "species {kind}: the shipped brain numbers and the sim's fixture disagree"
        );
    }
    // The units, once, against the constants they replaced: a minute and
    // twenty seconds at 30 Hz, a twenty-second heal in half-second thinks.
    let pig = mc.def(MOB_PIG);
    assert_eq!(
        (pig.heal_after_ticks, pig.heal_parts, pig.howl_ticks),
        (1_800, 40, 600)
    );
    assert_eq!(
        (pig.orbit_cm, pig.hear.gun_cm, pig.hear.blast_cm),
        (700, 10_000, 20_000)
    );
}

/// **The war effort's convoy** (`sim_core::convoy`): it feeds THE SEVERED
/// GATE, a column fits the roster's block, the carrier is a real species
/// nobody enrols, and every stack it carries is one the Gate's quota takes,
/// so a load that gets in is never thrown away.
#[test]
fn the_convoy_feeds_the_gate_with_what_its_quota_takes() {
    use sim_core::mob::MOB_CARRIER;
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let wc = c.bake_arc().expect("shipped arc must bake");
    let mc = c.bake_mobs().expect("shipped animals must bake");
    let k = wc.convoy_work as usize;
    assert_eq!(c.works[k].id, "work.gate", "convoys feed the Gate");
    assert!(wc.defs[k].act > 2);
    assert!((1..=sim_core::limits::MAX_CONVOY).contains(&(wc.convoy_carriers as usize)));
    assert!(wc.convoy_every > 0);
    let carrier = mc.def(MOB_CARRIER);
    assert!(carrier.hp > 0 && carrier.attack == 0 && carrier.per_km2_milli == 0);
    let wants = &wc.defs[k].inputs[..wc.defs[k].n_inputs as usize];
    let load: Vec<_> = carrier
        .loot
        .iter()
        .filter(|s| s.item != sim_core::gather::NO_ITEM && s.count > 0)
        .collect();
    assert!(!load.is_empty(), "a carrier with nothing on its back");
    for s in load {
        assert!(
            wants.iter().any(|i| i.item == s.item),
            "a carrier hauls item {} the Gate does not take",
            s.item
        );
    }
}

/// **The loop, across three content files that cannot see each other.**
///
/// The pig pays a raw food, the campfire is the only station that turns it
/// into a cooked one, and the cooked one is the only half of the pair the
/// eat verb accepts. Each of those is one row in a different file, none of
/// them references the others by anything but an item id, and any one of
/// them dropping out leaves the other two validating perfectly while the
/// player is left holding an item with no use — which is exactly the state
/// both halves shipped in for a day (`content/cooking.toml`'s own header).
#[test]
fn the_kill_the_fire_and_the_meal_are_one_loop() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let mc = c.bake_mobs().expect("the pig bakes");
    let pig = mc.def(sim_core::mob::MOB_PIG);
    let raw = c.item_index("item.raw_meat").expect("raw meat is an item");
    let cooked = c
        .item_index("item.cooked_meat")
        .expect("cooked meat is an item");

    // 1 — something in the world pays the raw half.
    assert!(
        pig.loot.iter().any(|s| s.item == raw && s.count > 0),
        "nothing on the island drops raw meat, so the fire has no job again"
    );

    // 2 — a fire, and only a fire, turns it into the cooked half.
    let row = c
        .cooks
        .iter()
        .find(|k| k.input == "item.raw_meat")
        .expect("no cook row consumes raw meat");
    assert_eq!(row.output, "item.cooked_meat");
    assert_eq!(row.station, content::schema::CookStation::Fire);

    // 3 — the cooked half is food and the raw half is not. That asymmetry
    // IS the verb: without it the fire is optional and the walk is not a
    // loop, it is a detour.
    assert!(
        c.consumables.iter().any(|k| k.id == "item.cooked_meat"),
        "cooked meat is not food, so cooking pays nothing"
    );
    assert!(
        !c.consumables.iter().any(|k| k.id == "item.raw_meat"),
        "raw meat is edible, so the campfire is decoration again"
    );

    // 4 — and the two BAKED tables agree on the index, not just the two
    // toml files on the string. The rows above are matched by item id; the
    // sim never sees an id, only a `u16` rank, and the pig's table and the
    // oven's are baked by different functions. A drop the fire would refuse
    // is the one way this loop can break with every row present.
    let cooked_row = c
        .bake_cooking()
        .expect("cooking bakes")
        .row_for(sim_core::deploy::ARCH_FIRE, raw)
        .copied()
        .expect("a fire does not accept the index the pig actually pays");
    assert_eq!(cooked_row.output, cooked);
    assert_eq!(
        pig.loot
            .iter()
            .filter(|s| s.item != sim_core::gather::NO_ITEM && s.count > 0)
            .filter(|s| s.item == raw)
            .count(),
        1,
        "the pig pays raw meat more than once"
    );
}

/// **The burnt link — the loop's fourth row, and the fire's own clock.**
///
/// A meal left on a lit fire keeps cooking: the burnt row's INPUT is the
/// cooked row's OUTPUT, which is the whole mechanic (the oven advances
/// whatever row matches what its slots hold, so overcooking is content and
/// not code — `sim-core/oven.rs`'s header predicted exactly this shape).
/// Delete just the burnt cook row and every other row still validates
/// while the fire silently stops being able to ruin anything — this test
/// is what notices.
#[test]
fn the_meal_left_on_the_fire_burns() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let burnt = c
        .item_index("item.burnt_meat")
        .expect("burnt meat is an item");
    let cooked = c
        .item_index("item.cooked_meat")
        .expect("cooked meat is an item");

    // 1 — the chain links: the burnt row consumes what the cooked row
    // produces, at the same station. Matched through the cooked row rather
    // than by literal id so the link itself is what is asserted.
    let cooked_row = c
        .cooks
        .iter()
        .find(|k| k.input == "item.raw_meat")
        .expect("no cook row consumes raw meat");
    let burnt_row = c
        .cooks
        .iter()
        .find(|k| k.input == cooked_row.output)
        .expect("nothing overcooks the cooked meat — the burnt state is gone");
    assert_eq!(burnt_row.output, "item.burnt_meat");
    assert_eq!(burnt_row.station, cooked_row.station);

    // 2 — burnt is barely edible: the conservative call (the repo's
    // reference notes give the burnt state's shape and no numbers) is the
    // worst food in the set. STRICTLY worst — tying a real meal would make
    // overcooking free — and it never heals, because a meal you ruined is
    // not a bandage.
    let row = c
        .consumables
        .iter()
        .find(|k| k.id == "item.burnt_meat")
        .expect("burnt meat is not food at all — the reference's burnt is barely edible");
    assert!(row.food > 0, "burnt meat must be worth more than nothing");
    assert_eq!(row.health, 0, "a ruined meal must not heal");
    for other in c.consumables.iter().filter(|k| k.id != "item.burnt_meat") {
        if other.food > 0 {
            assert!(
                row.food < other.food,
                "burnt meat ({} food) must be strictly the worst food in the \
                 set, but `{}` pays {}",
                row.food,
                other.id,
                other.food
            );
        }
    }

    // 3 — the BAKED table carries the link too: the index the fire's
    // finished cook pays into its own slots is an index the fire accepts
    // again. Same argument as the loop test's step 4 — the sim never sees
    // an id, only a rank.
    let baked = c.bake_cooking().expect("cooking bakes");
    let b = baked
        .row_for(sim_core::deploy::ARCH_FIRE, cooked)
        .copied()
        .expect("a fire does not accept the cooked meat it just produced");
    assert_eq!(b.output, burnt);

    // 4 — the chain terminates: burnt meat is the end state, not a fuel
    // and not a further input. A burnt→X row would put the fire on a
    // treadmill nothing in the design asked for.
    assert!(
        !c.cooks.iter().any(|k| k.input == "item.burnt_meat"),
        "burnt meat cooks into something — the overcook chain must end"
    );
}

/// Every consumable id in `c` with no producer, walked from the live verbs.
///
/// The seed set is what the world pays DIRECTLY, one entry per verb the sim
/// actually runs: a swing on a node (gather primary + secondary), a kill
/// (mob drops), an opened container — every table `bake::container_index`
/// knows, because a barrel is smashed (`gather::smash`) and a crate or a
/// cache is opened (`worldcont::open`, world containers v0, 2026-08-14),
/// while a table naming any other container is refused at bake and seeds
/// nothing (this walk counted barrels alone until 2026-08-17, on the
/// then-true reason "no verb opens a cache or a crate yet") — and the
/// spawn kit. The closure then walks the transformations: the oven's burn
/// (fuel → byproduct), cook rows, and recipes whose inputs — and whose
/// station, itself an item that must be produced — are all reachable, to a
/// fixpoint.
fn unreachable_consumables(c: &Content) -> Vec<String> {
    let mut have = std::collections::BTreeSet::new();
    for g in &c.gatherables {
        have.insert(g.output.as_str());
        if let Some(s) = &g.secondary {
            have.insert(s.output.as_str());
        }
    }
    for m in &c.mobs {
        for d in &m.drops {
            have.insert(d.item.as_str());
        }
    }
    for l in &c.loot_tables {
        if content::bake::container_index(&l.container).is_some() {
            for e in &l.entries {
                have.insert(e.item.as_str());
            }
            for g in &l.guaranteed {
                have.insert(g.item.as_str());
            }
        }
    }
    for s in &c.balance.spawn_kit {
        have.insert(s.item.as_str());
    }
    loop {
        let mut grew = false;
        if have.contains(c.fuel.item.as_str()) {
            grew |= have.insert(c.fuel.byproduct.as_str());
        }
        for k in &c.cooks {
            if have.contains(k.input.as_str()) {
                grew |= have.insert(k.output.as_str());
            }
        }
        // A planted seed pays its crop's yield.
        for k in &c.crops {
            if have.contains(k.seed.as_str()) {
                grew |= have.insert(k.yield_item.as_str());
            }
        }
        // Eating a crop leaves its seed (`leaves`).
        for con in &c.consumables {
            if let Some(l) = &con.leaves {
                if have.contains(con.id.as_str()) {
                    grew |= have.insert(l.as_str());
                }
            }
        }
        for r in &c.recipes {
            let station_ok = match r.station {
                content::schema::Station::None => true,
                content::schema::Station::Workbench1 => have.contains("item.workbench1"),
                content::schema::Station::Workbench2 => have.contains("item.workbench2"),
                content::schema::Station::Workbench3 => have.contains("item.workbench3"),
                content::schema::Station::Furnace => have.contains("item.furnace"),
            };
            if station_ok && r.inputs.iter().all(|i| have.contains(i.item.as_str())) {
                grew |= have.insert(r.output.as_str());
            }
        }
        if !grew {
            break;
        }
    }
    c.consumables
        .iter()
        .filter(|k| !have.contains(k.id.as_str()))
        .map(|k| k.id.clone())
        .collect()
}

/// **Every consumable the content ships is REACHABLE** — the general form
/// of the meal-loop gate, and the one that would have caught mushrooms and
/// corn the day `consumables.toml` grew them. Five rows shipped 2026-08-03
/// with the survival clock and two of them (`item.mushrooms`, `item.corn`)
/// were producible by nothing for six days: parsed, validated, hashed into
/// the WAL header, drawn in the eat verb's tables, and absent from every
/// verb that puts an item in a hand. The clock wall (`validate.rs`) only
/// asks that SOMETHING answers hunger, so berries alone kept it green —
/// this asks the per-row question the wall deliberately does not.
/// Take the roadside food box's table out of `loot.toml`, for the mutants
/// that strand one food: the box pays every food, so it would answer them.
fn strip_food_box(srcs: &mut [(&str, String)]) {
    let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
    let start =
        l.1.find("[[loot_table]]\nid = \"loot.food\"")
            .expect("fixture rot: the food box's table moved");
    let end = l.1[start + 1..]
        .find("[[loot_table]]")
        .map_or(l.1.len(), |e| start + 1 + e);
    l.1.replace_range(start..end, "");
}

#[test]
fn every_consumable_the_content_ships_is_reachable() {
    let c = build(&sources()).expect("shipped content builds");
    assert!(
        c.consumables.len() >= 5,
        "the consumable set shrank to {} rows — this gate is checking little",
        c.consumables.len()
    );
    let missing = unreachable_consumables(&c);
    assert!(
        missing.is_empty(),
        "consumables nothing in the world can produce: {missing:?} — every \
         row in consumables.toml must be producible by a live verb chain \
         (gather, kill, container smash/open, spawn kit; then \
         burn/cook/recipe closure)"
    );

    // The enumeration is honest: strip one producer row and its consumable
    // must be reported stranded — exactly, so a walk that quietly counted
    // everything (or nothing) goes red here rather than in a shipped file.
    let mut srcs = sources();
    let g = srcs
        .iter_mut()
        .find(|(n, _)| *n == "gatherables.toml")
        .unwrap();
    let patch =
        "\n[[gatherable]]\nid = \"gather.mushroom_patch\"\narchetype = \"mushroom_patch\"\n\
                 output = \"item.mushrooms\"\nhits = 1\nweak_spot_bonus_pct = 0\n\n\
                 [gatherable.yield_per_hit]\nhand = 3\n";
    assert!(
        g.1.contains(patch),
        "fixture rot: the mushroom patch row moved"
    );
    g.1 = g.1.replace(patch, "\n");
    let mutant = build(&srcs).expect("still valid — berries keep the clock answered");
    // The Charcoal Tonic is steeped from mushrooms, so it goes with them,
    // and so do the teas that take a mushroom (clothing v1).
    assert_eq!(
        unreachable_consumables(&mutant),
        vec![
            "item.charcoal_tonic".to_string(),
            "item.mushrooms".to_string(),
            "item.tea_warming_strong".to_string(),
            "item.tea_warding".to_string(),
            "item.tea_healing".to_string(),
        ],
        "deleting the mushroom patch must strand exactly the mushrooms and what \
         is made of them"
    );

    // Corn and pumpkin grow wild by the lakes (`gather.wild_corn`,
    // `gather.wild_pumpkin`), so only the potato has the roadside food box
    // as its one source: taking the box strands exactly it.
    let mut srcs = sources();
    strip_food_box(&mut srcs);
    let mutant =
        build(&srcs).expect("still valid — the bush and the patch keep the clock answered");
    assert_eq!(
        unreachable_consumables(&mutant),
        vec!["item.potato".to_string()],
        "deleting the food box must strand exactly the box's own crop"
    );

    // World containers v0 (2026-08-14) made the crate and the cache
    // verb-openable (`worldcont::open`), so a consumable that exists ONLY
    // in one of their tables is reachable — the pre-widening walk (barrel
    // rows alone) called exactly this fixture stranded, which is the
    // regression this pins.
    // The box's crops move together: corn, and the potato and the pumpkin
    // seed that are the first potato and the first pumpkin.
    let corn_row = "    { item = \"item.corn\", weight = 50, count_min = 2, count_max = 4 },\n    \
                    { item = \"item.potato\", weight = 10, count_min = 1, count_max = 3 },\n    \
                    { item = \"item.pumpkin_seed\", weight = 5, count_min = 1, count_max = 2 },\n";
    for table in ["loot.crate", "loot.cache"] {
        let mut srcs = sources();
        strip_food_box(&mut srcs);
        let l = srcs.iter_mut().find(|(n, _)| *n == "loot.toml").unwrap();
        let at =
            l.1.find(&format!("id = \"{table}\""))
                .and_then(|t| {
                    l.1[t..]
                        .find("entries = [\n")
                        .map(|e| t + e + "entries = [\n".len())
                })
                .unwrap_or_else(|| panic!("fixture rot: {table}'s entries moved"));
        l.1.insert_str(at, corn_row);
        let mutant = build(&srcs).expect("moving the corn between containers is legal content");
        assert_eq!(
            unreachable_consumables(&mutant),
            Vec::<String>::new(),
            "corn only in {table} is reachable — a walk that counts barrels \
             alone is stale since world containers v0"
        );
    }
}

/// The mob validator refuses what it claims to. Each of these is a content
/// bug that would read as a bug in the sim if it booted.
/// The fel tiers bake light to heavy, and the light one is the soft one the
/// operator asked for (2026-10-13): weaker, gentler, slower to notice.
#[test]
fn fel_tiers_bake_light_to_heavy() {
    let c = build(&sources()).expect("shipped content loads");
    let mc = c.bake_mobs().expect("shipped animals must bake");
    let [a, b, h] = mc.tiers;
    assert!(a.hp_pct < b.hp_pct && b.hp_pct < h.hp_pct);
    assert!(a.attack_pct < b.attack_pct && b.attack_pct < h.attack_pct);
    assert!(a.notice_pct < b.notice_pct && b.notice_pct <= h.notice_pct);
    assert_eq!(
        b,
        sim_core::mob::FelTier::SAME,
        "act II is the rows as written"
    );
    let wolf = mc.at_tier(0).def(sim_core::mob::MOB_WOLF);
    assert!(
        wolf.brave_pct > 0,
        "an act-I wolf breaks off when it is hurt"
    );
    assert!(wolf.spook_cm < mc.def(sim_core::mob::MOB_WOLF).spook_cm);
}

#[test]
fn mob_refusals() {
    refuses("mobs.toml", "hp = 150", "hp = 0", "zero hp");
    refuses(
        "mobs.toml",
        "notice_pct = 50",
        "notice_pct = 5",
        "outside 10..=400",
    );
    refuses(
        "mobs.toml",
        "walk_pct = 50",
        "walk_pct = 0",
        "1–100 percent",
    );
    refuses(
        "mobs.toml",
        "walk_pct = 50",
        "walk_pct = 140",
        "1–100 percent",
    );
    refuses("mobs.toml", "roam_m = 60", "roam_m = 5", "treadmill");
    refuses(
        "mobs.toml",
        "flee_seconds = 3",
        "flee_seconds = 0",
        "scenery",
    );
    // **The same three bands, stated at the other hour.** Before nocturnal
    // senses each of these read `spook_m` alone, which was total when there
    // was one radius and became a hole the moment there were two: a species
    // could be given a night radius outside its own leash, a night it is
    // blind through, or a bite reaching further than it can notice after
    // dark, and every band above would still have passed it. The wolf's
    // `night_spook_m = 15` is the anchor because it is the only row that
    // carries that value.
    refuses(
        "mobs.toml",
        "night_spook_m = 15",
        "night_spook_m = 200",
        "treadmill",
    );
    refuses(
        "mobs.toml",
        "night_spook_m = 15",
        "night_spook_m = 0",
        "scenery",
    );
    refuses(
        "mobs.toml",
        "night_spook_m = 15",
        "night_spook_m = 1",
        "outreaches",
    );
    refuses(
        "mobs.toml",
        "respawn_seconds = 300",
        "respawn_seconds = 0",
        "zero respawn",
    );
    refuses(
        "mobs.toml",
        "item.fat",
        "item.unobtainium",
        "is not an item",
    );
    refuses("mobs.toml", "count = 27", "count = 0", "zero count");
    // The brain's numbers (`NOW.md` §0m item 7). Every row carries the same
    // text today, so each replace lands on all three.
    refuses(
        "mobs.toml",
        "pack_biters = 2",
        "pack_biters = 0",
        "pack_biters",
    );
    refuses(
        "mobs.toml",
        "give_up_tries = 3",
        "give_up_tries = 0",
        "give_up_tries",
    );
    refuses(
        "mobs.toml",
        "heal_seconds = 20",
        "heal_seconds = 0",
        "heal_seconds",
    );
    // A circle inside the pig's 2 m bite, and one past every leash.
    refuses("mobs.toml", "orbit_m = 7", "orbit_m = 2", "orbit_m");
    refuses("mobs.toml", "orbit_m = 7", "orbit_m = 100", "orbit_m");
    refuses(
        "mobs.toml",
        "sleep_pct = 40",
        "sleep_pct = 101",
        "sleep_pct",
    );
    refuses("mobs.toml", "blast = 200", "blast = 900", "hear_m");
    // A row that leaves one out is refused, not defaulted into an answer.
    refuses("mobs.toml", "sleep_pct = 40\n", "", "sleep_pct");
    // A species the sim has no roster kind for is a boot refusal, not a
    // silently ignored row: the content hash would otherwise promise
    // wildlife the shard does not have.
    let mut srcs = sources();
    let e = srcs.iter_mut().find(|(n, _)| *n == "mobs.toml").unwrap();
    e.1 = e.1.replace("mob.pig", "mob.bear");
    let c = build(&srcs).expect("a well-formed unknown species reaches the bake");
    let err = c.bake_mobs().expect_err("an unknown species must not bake");
    assert!(err.contains("no roster kind"), "got: {err}");
}

// ---------------------------------------------------------------------------
// The research ladder (`content/research.toml` §requires, `validate::structural`,
// `bake_research`). Added 2026-08-15 with the ladder itself; before that day
// the whole table reached the sim as `ResearchContent::EMPTY`, because
// `bake_research` had no caller — so these tests exist as much to prove the
// *edges* work as to prove the table is installed at all, which is
// `crates/server/tests/boot_tables.rs`.
// ---------------------------------------------------------------------------

/// The shipped tree is a tree: it bakes, its authored edges survive into the
/// sim's own bit space, and the rows they point at are roots. The revolver
/// behind pistol rounds is the reference's own link (`BLUEPRINTS.md` §2);
/// the satchel is a root because its link in their chain crosses one of our
/// benches.
#[test]
fn the_shipped_research_tree_bakes_with_its_edge_intact() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let rc = c.bake_research().expect("shipped research bakes");

    assert_eq!(
        rc.row_count as usize,
        c.research.len(),
        "every authored row reaches the sim"
    );
    assert!(rc.row_count > 0, "an empty table is the pre-2026-08-15 bug");

    let idx = |id: &str| c.item_index(id).unwrap_or_else(|| panic!("shipped {id}"));
    let ammo_recipe = c
        .recipe_index("recipe.pistol_ammo")
        .expect("shipped recipe.pistol_ammo");

    let revolver = rc
        .row_for(idx("item.revolver"))
        .expect("the revolver is researchable");
    assert_eq!(
        revolver.requires, ammo_recipe,
        "the revolver's prerequisite is pistol ammunition's RECIPE INDEX — \
         what the tree verb looks up in `Player::known`, or the check means \
         nothing"
    );
    for root in [
        "item.pistol_ammo",
        "item.satchel_charge",
        "item.hammer_salvaged",
    ] {
        let row = rc.row_for(idx(root)).expect("researchable");
        assert_eq!(
            row.requires,
            sim_core::research::NO_RECIPE,
            "{root} is a root of its bench's tree"
        );
    }
}

/// **The split is theirs** (operator, 2026-09-22 — `reference/BLUEPRINTS.md`
/// §1): thirteen recipes need a blueprint, each at the item page's research
/// price, and gunpowder and metal arrows — known from the start there — are
/// not gated here either. The auto turret (ours, `NOW.md` §0aa 1) is the
/// fourteenth, at the satchel's rare-tier price, as theirs is gated too.
/// Their tree items (2026-10-17, the barbed barricade and floor spikes
/// 2026-10-18, the boots and the hazmat suit too) and the wooden barricade,
/// learned there, are the other fifteen. Their other rounds (2026-10-23) —
/// HV, incendiary and explosive 5.56, HV and incendiary pistol, the slug and
/// the incendiary shell — are learned there and here, seven more; and their
/// weapon attachments, eight.
#[test]
fn the_shipped_split_is_rusts() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let want: [(&str, u32); 59] = [
        ("item.gun_flashlight", 15),
        ("item.muzzle_brake", 30),
        ("item.muzzle_boost", 30),
        ("item.holosight", 60),
        ("item.lasersight", 60),
        ("item.silencer", 60),
        ("item.extended_mag", 60),
        ("item.scope_8x", 120),
        ("item.rifle_ammo_hv", 120),
        ("item.rifle_ammo_fire", 120),
        ("item.rifle_ammo_explosive", 120),
        ("item.pistol_ammo_hv", 60),
        ("item.pistol_ammo_fire", 60),
        ("item.shotgun_slug", 60),
        ("item.shotgun_fire", 60),
        ("item.assault_rifle", 120),
        ("item.semi_rifle", 120),
        ("item.thompson", 60),
        ("item.custom_smg", 60),
        ("item.bolt_rifle", 120),
        ("item.pump_shotgun", 60),
        ("item.semi_pistol", 30),
        ("item.python", 60),
        ("item.rocket_launcher", 120),
        ("item.rifle_ammo", 30),
        ("item.shotgun_shells", 30),
        ("item.rocket", 120),
        ("item.c4", 120),
        ("item.armor_hazmat_suit", 60),
        ("item.armor_boots_feet", 30),
        ("item.hammer_salvaged", 30),
        ("item.ladder_wood", 15),
        ("item.barricade_wood", 15),
        ("item.barricade_barbed", 30),
        ("item.floor_spikes", 15),
        ("item.sword_salvaged", 15),
        ("item.mace", 30),
        ("item.cleaver_salvaged", 30),
        ("item.armor_tanktop_body", 15),
        ("item.beancan", 30),
        ("item.grenade_f1", 60),
        ("item.longsword", 30),
        ("item.axe_salvaged", 60),
        ("item.icepick_salvaged", 60),
        ("item.armor_coffeecan_head", 30),
        ("item.arrow_fire", 30),
        ("item.hatchet_metal", 30),
        ("item.pickaxe_metal", 30),
        ("item.medkit", 30),
        ("item.syringe", 30),
        ("item.window_shutters", 15),
        ("item.window_bars_metal", 30),
        ("item.pistol_ammo", 30),
        ("item.revolver", 30),
        ("item.armor_roadsign_body", 30),
        ("item.window_glass", 30),
        ("item.garage_door", 30),
        ("item.satchel_charge", 60),
        ("item.autoturret", 60),
    ];
    let gated: Vec<&str> = c
        .recipes
        .iter()
        .filter(|r| r.blueprint)
        .map(|r| r.output.as_str())
        .collect();
    assert_eq!(gated.len(), want.len(), "gated: {gated:?}");
    for (item, cost) in want {
        assert!(gated.contains(&item), "{item} is learned in the reference");
        let row = c
            .research
            .iter()
            .find(|r| r.item == item)
            .unwrap_or_else(|| panic!("{item} has a research row"));
        assert_eq!(row.cost, cost, "{item}'s price is the item page's");
    }
    for known in [
        "item.gunpowder",
        "item.arrow_metal",
        "item.crossbow",
        "item.box_large",
    ] {
        assert!(
            !gated.contains(&known),
            "{known} is known by default in the reference"
        );
        assert!(
            c.research.iter().all(|r| r.item != known),
            "{known} has a research row with nothing to unlock"
        );
    }
}

/// **One tree per bench**: an edge that crosses a tier is refused, because
/// the panel draws one bench's tree at a time and the parent would be a line
/// to a board nobody is standing at.
#[test]
fn a_cross_tier_edge_is_refused() {
    refuses(
        "research.toml",
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.pistol_ammo\"",
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.hatchet_metal\"",
        "each bench has its own tree",
    );
}

/// The floor: an edge the craft graph already implies may not be dropped
/// from the tree. This is the drift that makes a tech tree lie — the recipe
/// says you need the input, the tree says you do not, and a player buys a
/// blueprint for a thing they cannot make. The shipped tree implies no edge
/// (gunpowder is known), so the case is made: gate gunpowder again, give it
/// a row, and the gated pistol rounds made from it must require it.
#[test]
fn a_prerequisite_the_recipe_already_implies_cannot_be_dropped() {
    let mut srcs = sources();
    let recipes = srcs.iter_mut().find(|(n, _)| *n == "recipes.toml").unwrap();
    let from = "id = \"recipe.gunpowder\"\noutput = \"item.gunpowder\"\ncount = 10";
    assert!(
        recipes.1.contains(from),
        "test fixture rot: gunpowder's recipe moved"
    );
    recipes.1 = recipes.1.replace(
        from,
        "id = \"recipe.gunpowder\"\noutput = \"item.gunpowder\"\nblueprint = true\ncount = 10",
    );
    let research = srcs
        .iter_mut()
        .find(|(n, _)| *n == "research.toml")
        .unwrap();
    research
        .1
        .push_str("\n[[research]]\nitem = \"item.gunpowder\"\ncost = 120\n");
    let err = build(&srcs).expect_err("a dropped implied edge was accepted");
    assert!(err.contains("must require it"), "got: {err}");
}

/// Every other way an edge can be wrong.
#[test]
fn research_edge_refusals() {
    let edge = "item = \"item.revolver\"\ncost = 30\nrequires = \"item.pistol_ammo\"";
    // A row that requires itself is a cycle of length one.
    refuses(
        "research.toml",
        edge,
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.revolver\"",
        "requires itself",
    );
    // A prerequisite that names no item at all.
    refuses(
        "research.toml",
        edge,
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.nonesuch\"",
        "is not an item",
    );
    // A prerequisite that is a real item but is not researchable: nobody can
    // ever learn it, so the row behind it is locked forever.
    refuses(
        "research.toml",
        edge,
        "item = \"item.revolver\"\ncost = 30\nrequires = \"item.bat\"",
        "is not researchable",
    );
    // The "same edge twice" case that stood here is DELETED by the
    // 2026-08-15 integration rather than skipped: `requires` is one parent
    // now, not a list, so a repeat is unrepresentable and the validator
    // check it exercised is gone with it.
}

/// A cycle, and the row stranded behind it, are one refusal — because
/// "can never be learned" is what a player experiences and a cycle is only
/// one cause of it. Pistol rounds are made to depend on the revolver that
/// depends on them (one bench, so the tier rule has nothing to say); the
/// medkit is untouched and must stay reachable, which is what proves the
/// walk reports the stuck rows rather than giving up.
#[test]
fn a_prerequisite_cycle_is_refused() {
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "research.toml")
        .expect("research.toml");
    let from = "[[research]]\nitem = \"item.pistol_ammo\"\ncost = 30";
    assert!(
        entry.1.contains(from),
        "test fixture rot: the pistol_ammo row moved"
    );
    entry.1 = entry.1.replace(
        from,
        "[[research]]\nitem = \"item.pistol_ammo\"\ncost = 30\nrequires = \"item.revolver\"",
    );
    let err = build(&srcs).expect_err("a research cycle was accepted");
    assert!(
        err.contains("can never be learned"),
        "expected the reachability walk to refuse, got: {err}"
    );
    assert!(
        err.contains("item.pistol_ammo") && err.contains("item.revolver"),
        "the refusal must name the stuck rows, got: {err}"
    );
    assert!(
        !err.contains("item.medkit"),
        "a root outside the cycle is still reachable and must not be named: {err}"
    );
}

/// The ladder is part of what a content set MEANS, so it digests. Two sets
/// whose tree is wired differently must not canonicalise identically — the
/// exact hole `canon.rs` documents for three other columns.
#[test]
fn the_hash_moves_with_the_ladder() {
    let base = Content::load_dir(&content_dir()).expect("shipped content loads");

    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "research.toml")
        .expect("research.toml");
    // A legal edge that changes the tree: the pickaxe behind the hatchet
    // rather than the salvaged hammer — the guess their chain refutes
    // (`BLUEPRINTS.md` §2), and still legal, because the floor is a minimum
    // and authoring MORE is a design call — which is exactly why the hash
    // has to be able to see it.
    let from = "[[research]]\nitem = \"item.pickaxe_metal\"\ncost = 30\nrequires = \"item.hammer_salvaged\"";
    assert!(
        entry.1.contains(from),
        "test fixture rot: the pickaxe row moved"
    );
    entry.1 = entry.1.replace(
        from,
        "[[research]]\nitem = \"item.pickaxe_metal\"\ncost = 30\nrequires = \"item.hatchet_metal\"",
    );
    let moved = build(&srcs).expect("an added edge is legal content");
    assert_ne!(
        base.hash(),
        moved.hash(),
        "two contents whose tech tree differs canonicalise identically"
    );
}

/// **The table's paper and its wait reach the sim** (research table v1):
/// the blueprint is the item the file names and the wait is its seconds in
/// ticks — the two numbers `sim-core/research.rs` runs a table on.
#[test]
fn the_research_table_bakes_its_paper_and_its_wait() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let rc = c.bake_research().expect("shipped research bakes");
    assert_eq!(
        Some(rc.blueprint),
        c.item_index("item.blueprint"),
        "the table makes the paper the file names"
    );
    assert_eq!(
        rc.table_ticks as u32,
        10 * sim_core::limits::TICK_HZ,
        "the reference's ten seconds"
    );
    let paper = c
        .items
        .iter()
        .find(|i| i.id == "item.blueprint")
        .expect("the paper is an item");
    assert_eq!(
        (paper.stack, paper.condition_max),
        (1, 0),
        "one sheet per slot, and no ceiling to wear its target away"
    );
}

/// The paper's `cond` names what it teaches, so the item may not stack and
/// may not carry condition — either would let an ordinary verb rewrite the
/// target.
#[test]
fn a_blueprint_that_stacks_or_wears_is_refused() {
    let from = "id = \"item.blueprint\"\nname = \"Blueprint\"\nstack = 1";
    refuses(
        "items.toml",
        from,
        "id = \"item.blueprint\"\nname = \"Blueprint\"\nstack = 2",
        "must be stack 1 with no condition",
    );
    refuses(
        "items.toml",
        from,
        "id = \"item.blueprint\"\nname = \"Blueprint\"\nstack = 1\ncondition_max = 100",
        "a data condition cannot also wear",
    );
    refuses(
        "items.toml",
        "description = \"Read it to learn a recipe for good.\"\ncond_carries = \"target\"",
        "description = \"Read it to learn a recipe for good.\"",
        "cond_carries = \"target\"",
    );
}

/// Every road but the table mints a blank: a crate that paid one, a recipe
/// that made one, a kit that granted one. Each is refused by name.
#[test]
fn a_blueprint_minted_by_another_road_is_refused() {
    refuses(
        "loot.toml",
        "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }]",
        "guaranteed = [{ item = \"item.junk\", count_min = 2, count_max = 2 }, \
         { item = \"item.blueprint\", count_min = 1, count_max = 1 }]",
        "only a research table may make paper",
    );
    refuses(
        "research.toml",
        "[table]\nblueprint = \"item.blueprint\"",
        "[table]\nblueprint = \"item.junk\"",
        "must be stack 1 with no condition",
    );
}

/// A table that never finishes, or one whose wait overflows the sim's
/// field, is refused rather than clamped.
#[test]
fn a_table_research_must_take_a_representable_time() {
    refuses(
        "research.toml",
        "seconds = 10",
        "seconds = 0",
        "a table research takes 0 s",
    );
    refuses(
        "research.toml",
        "seconds = 10",
        "seconds = 100000",
        "a table research takes 100000 s",
    );
}

/// The wait is part of what a content set means: a ten-second table and an
/// eleven-second one must not canonicalise identically.
#[test]
fn the_hash_moves_with_the_table_wait() {
    let base = Content::load_dir(&content_dir()).expect("shipped content loads");
    let mut srcs = sources();
    let entry = srcs
        .iter_mut()
        .find(|(n, _)| *n == "research.toml")
        .expect("research.toml");
    assert!(entry.1.contains("seconds = 10"), "test fixture rot");
    entry.1 = entry.1.replace("seconds = 10", "seconds = 11");
    let moved = build(&srcs).expect("an eleven-second table is legal");
    assert_ne!(
        base.hash(),
        moved.hash(),
        "two contents whose table waits differ canonicalise identically"
    );
}

/// **`content/armor.toml` reaches the sim.** Every row lands at its item's
/// index carrying the percent and the slot the file declares — the assertion
/// that stopped this file being priced, validated, hashed, balance-anchored
/// and *unread* from M1 to 2026-08-19 (`reference/ARMOR.md` §9.1).
///
/// Slot-checked as well as valued, because the slot is not decoration:
/// `Player::worn` is indexed by it, so a bake that keyed the head piece to
/// the body row would put a headwrap in a slot that never pays.
#[test]
fn bake_combat_arms_the_armor_the_data_prices() {
    use content::schema::ArmorSlot;
    use sim_core::combat::{WEAR_BODY, WEAR_HEAD, WEAR_NONE};

    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped armor must bake");
    assert!(
        c.armors.len() >= 3,
        "the shipped set prices {} armor rows — fewer than the three this \
         test was written against, so it is now proving less than it says",
        c.armors.len()
    );
    for a in &c.armors {
        let idx = c.item_index(&a.id).expect("armor arms an item") as usize;
        let baked = cc.armor[idx];
        assert_eq!(
            baked.reduction_pct as u32, a.reduction_pct,
            "`{}` reduction did not survive the bake",
            a.id
        );
        assert_eq!(
            baked.slot,
            match a.slot {
                ArmorSlot::Head => WEAR_HEAD,
                ArmorSlot::Body => WEAR_BODY,
                ArmorSlot::Feet => sim_core::combat::WEAR_FEET,
                ArmorSlot::Legs => sim_core::combat::WEAR_LEGS,
                ArmorSlot::Hands => sim_core::combat::WEAR_HANDS,
                ArmorSlot::Shirt => sim_core::combat::WEAR_SHIRT,
                ArmorSlot::Face => sim_core::combat::WEAR_FACE,
            },
            "`{}` was baked into the wrong wear slot",
            a.id
        );
    }
    // And the table is not simply full: an item nobody armors stays inert,
    // so `slot == WEAR_NONE` still means "not wearable".
    let rock = c.item_index("item.bat").expect("the rock is an item") as usize;
    assert_eq!(
        cc.armor[rock].slot, WEAR_NONE,
        "a rock is wearable — the bake filled rows it was never given"
    );
}

/// **A body in the shipped burlap shirt takes six rock hits instead of
/// five**, computed through the sim's own reducer against the shipped
/// numbers. The one sentence this whole slice is for, in the crate that
/// owns the numbers.
#[test]
fn the_shipped_burlap_shirt_costs_an_attacker_a_swing() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let cc = c.bake_combat().expect("shipped content must bake");
    let rock = c
        .weapons
        .iter()
        .find(|w| w.id == "item.bat")
        .expect("the rock is a weapon");
    let shirt = c
        .armors
        .iter()
        .find(|a| a.id == "item.armor_burlap_body")
        .expect("the burlap shirt is priced");

    // Hits to kill, swung rather than divided: the loop `bake_combat_plays_
    // the_band_the_data_declares` already uses, with the reduction the sim
    // applies inserted where the sim applies it.
    let swings = |pct: u32| {
        let mut hp = cc.player_hp;
        let mut hits = 0u32;
        let per = sim_core::combat::reduce(rock.damage as u16, pct);
        assert!(per > 0, "a rock that deals nothing never kills");
        while hp > 0 {
            hp -= per.min(hp);
            hits += 1;
        }
        hits
    };
    assert_eq!(swings(0), 5, "a naked body and a rock");
    assert_eq!(
        swings(shirt.reduction_pct),
        6,
        "the shipped burlap shirt ({} %) changed nothing about a rock \
         fight — it is craftable for 20 cloth and must buy the wearer a \
         swing",
        shirt.reduction_pct
    );
}

/// **The band's arithmetic and the sim's are one function, not two that
/// agree by luck.**
///
/// `balance::hits_to_kill` divided `player_hp` by the exact rational
/// `damage × (100 − pct) / 100` while the sim computes
/// `combat::reduce(damage, pct)` once — an integer floor — and subtracts it
/// every swing. Where those disagreed the band described a fight nobody has
/// (`findings/armor-design-20260818.md` §5), and with three worn slots they
/// disagreed on most sets, so the band reads `reduce` now (2026-10-18). This
/// plays the fight out swing by swing against it, over every legal set.
#[test]
fn the_band_and_the_sim_kill_in_the_same_number_of_hits() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let hp = c.balance.globals.player_hp;

    // Every legal set: at most one piece per slot, any slot bare — which is
    // what `Player::worn` can actually hold, and what `combat::worn_pct`
    // sums. Bare is a 0 in each slot's list, so the product covers the
    // single pieces and the pairs as well as the full head-body-feet set.
    use content::schema::ArmorSlot;
    let in_slot = |s: ArmorSlot| -> Vec<u32> {
        let mut v = vec![0];
        v.extend(
            c.armors
                .iter()
                .filter(|a| a.slot == s)
                .map(|a| a.reduction_pct),
        );
        v
    };
    // Slot by slot, deduplicated as it goes: seven slots of clothing
    // (clothing v1) is a product too wide to list, and only the sums
    // matter. Clamped where the sim clamps a set.
    let mut sets: Vec<u32> = vec![0];
    for s in [
        ArmorSlot::Head,
        ArmorSlot::Body,
        ArmorSlot::Feet,
        ArmorSlot::Legs,
        ArmorSlot::Hands,
        ArmorSlot::Shirt,
        ArmorSlot::Face,
    ] {
        let mut next = Vec::new();
        for have in &sets {
            for p in in_slot(s) {
                next.push((have + p).min(sim_core::combat::ARMOR_MAX_PCT));
            }
        }
        next.sort_unstable();
        next.dedup();
        sets = next;
    }
    assert!(
        sets.len() >= 6,
        "only {} protection values to check — the shipped armor set shrank \
         and this pin is now guarding almost nothing",
        sets.len()
    );

    let mut pairs = 0;
    for w in &c.weapons {
        if w.kind == content::schema::WeaponKind::Throwable {
            continue; // structure damage, no TTK
        }
        // A light is not held to the armor anchor (`balance.rs` skips it:
        // at half a rock's blow the per-hit rounding is the fight), so only
        // its bare-body count has to agree.
        let light = c.item(&w.id).is_some_and(|i| i.light_burn > 0);
        for &pct in sets.iter().filter(|&&p| !light || p == 0) {
            let banded = content::balance::hits_to_kill(hp, w.damage, pct);
            let per = sim_core::combat::reduce(w.damage as u16, pct);
            assert!(per > 0, "`{}` under {pct}% deals nothing a hit", w.id);
            let mut left = hp as u16;
            let mut played = 0u32;
            while left > 0 {
                left -= per.min(left);
                played += 1;
            }
            assert_eq!(
                banded, played,
                "`{}` against {pct}% armor: the band computes {banded} hits \
                 and the sim plays {played}. The two arithmetics have \
                 drifted, so `armor_extra_hits_max` is now describing a \
                 fight nobody has",
                w.id
            );
            pairs += 1;
        }
    }
    assert!(
        pairs >= 20,
        "only {pairs} (weapon, armor) pairs were checked — the loop is \
         guarding nothing"
    );
}

/// An armor row the sim cannot represent never reaches it. A zero
/// reduction is the interesting one: `validate` has no opinion about it
/// (it only refuses over 90), but zero **is** the sim's "not armor"
/// sentinel, so a piece declaring no protection would silently become an
/// unwearable item rather than a useless one.
#[test]
fn an_armor_row_that_cannot_work_never_reaches_the_sim() {
    refuses_bake(
        "armor.toml",
        "reduction_pct = 15",
        "reduction_pct = 0",
        "protects from nothing",
    );
}

/// **No weapon outranges the band that decides who is told it fired.**
///
/// This is a relationship between a content number and a limit, and until
/// 2026-08-24 nothing held it from either side.
///
/// `EV_SHOT` is filtered to the shooter's class-D interest set
/// (`server/core.rs::body_event_visible`), so a client that cannot see the
/// hand is not told it loosed anything. Two things make that safe, and the
/// second is this gate: `render/tracer.rs` already discards a shot it has
/// no body to hang on, **and** no weapon can throw a projectile far enough
/// to reach somebody outside the band anyway. The first is behavioural and
/// holds whatever the numbers say; the second is arithmetic and a content
/// edit can break it in silence.
///
/// The failure it prevents is a real product decision arriving as an
/// accident: someone adds a 200 m rifle to `weapons.toml`, every gate in
/// the tree stays green, and its tracer stops existing for exactly the
/// players it was aimed at. If this goes red, the fix is **not** to raise
/// the number here — it is to decide whether that weapon wants a wider
/// filter (a range-aware radius rather than the interest bit) and to say
/// so in `DECISIONS.md`.
///
/// `AOI_ENTER_CM` rather than `AOI_EXIT_CM`: enter is the *narrower* band
/// and the one a client must have crossed to hold the body, so it is the
/// conservative side to measure against.
///
/// A bow carries no `range_m` — its arrow flies until something stops it —
/// so its reach is how far its rounds fly **level** from a standing eye
/// before they meet flat ground: the shot a bow is aimed with. A lob
/// carries much further (Rust's do, some 300 m), and that is not a body
/// anybody is aiming at; the arrow it lands sticks, and every client is
/// sent the loose stack wherever the archer stood — only the streak of a
/// lob from outside the band goes undrawn.
#[test]
fn no_weapon_outranges_the_interest_band() {
    let c = build(&sources()).expect("shipped content builds");
    let band_m = (sim_core::limits::AOI_ENTER_CM / 100) as u32;
    let eye_m = sim_core::ranged::ARROW_EYE_MM as f64 / 1000.0;
    let reach = |w: &content::schema::Weapon| {
        // A bullet is spent at its gun's reach, however level it flies.
        if w.kind == content::schema::WeaponKind::Firearm {
            return w.range_m;
        }
        let flight = w.ammo.iter().flatten().filter_map(|id| {
            let a = c.ammo.iter().find(|a| &a.id == id)?;
            let fall_s = (2.0 * eye_m / f64::from(a.drop_mps2.max(1))).sqrt();
            Some((f64::from(a.speed_mps) * fall_s) as u32)
        });
        w.range_m.max(flight.max().unwrap_or(0))
    };
    let worst = c
        .weapons
        .iter()
        .max_by_key(|w| reach(w))
        .expect("content ships at least one weapon");
    assert!(
        reach(worst) < band_m,
        "`{}` reaches {} m and the interest band is {} m — a shot from \
         outside a client's band could land inside its world, and \
         `EV_SHOT`'s filter would have thrown the tracer away. Do not \
         raise this assertion; decide what that weapon's audience is.",
        worst.id,
        reach(worst),
        band_m
    );
}

/// The three ranged rows' `structure` column reaches the sim.
///
/// **`the_raid_tool_crosses_into_the_sim`, one weapon kind over, and it was
/// broken in exactly the same way for longer.** `content/weapons.toml` has
/// given the bow, the crossbow and the revolver a `structure` since the
/// content crate was written; it is parsed, range-checked by
/// `balance.rs`'s two laws, and folded into the content hash by `canon.rs`
/// — so editing it moved the hash, moved the WAL header, and moved nothing
/// a player could see, because `bake_ranged` wrote a `RangedDef` that had
/// no field to put it in. Ranged structure damage v0 (2026-08-28) gave it
/// one; this is the assertion that keeps it wired.
///
/// The value is read off the file rather than typed, so a balance pass on
/// `weapons.toml` is not a red gate here — what is asserted is the
/// *crossing*, which is the thing that was silently absent.
#[test]
fn every_ranged_weapon_carries_its_structure_column_into_the_sim() {
    let c = build(&sources()).expect("shipped content bakes");
    let cc = c.bake_combat().expect("combat bakes");
    let mut seen = 0;
    for w in &c.weapons {
        if !matches!(
            w.kind,
            content::schema::WeaponKind::Bow | content::schema::WeaponKind::Firearm
        ) {
            continue;
        }
        seen += 1;
        let idx = c
            .item_index(&w.id)
            .unwrap_or_else(|| panic!("ranged weapon `{}` arms no item", w.id))
            as usize;
        assert_eq!(
            cc.ranged[idx].structure as u32, w.structure,
            "`{}` declares structure {} and the sim baked {} — the column is \
             hashed either way, so this drift is invisible to every other gate",
            w.id, w.structure, cc.ranged[idx].structure
        );
    }
    assert!(
        seen >= 3,
        "expected the bow, the crossbow and the revolver; found {seen} ranged \
         rows — if a row was cut, cut it here too rather than letting this \
         pass on an empty loop"
    );
}

/// Every deployable with a collision volume places on the **plane** and
/// nowhere else.
///
/// This is a claim about `content/deployables.toml` that a function in
/// `sim-core` depends on and cannot check. `collide::deploy_stop` returns a
/// four-part address so a shot can charge the thing it stopped on, and the
/// two stores share one address space — a door and its doorway have one —
/// so the walk has to supply a `loc`. The collision index does not carry
/// one: `ColMasks::solid` is a nibble per level holding an archetype code,
/// and nothing else. `LOC_PLANE` is therefore derived from the placement
/// class, and that derivation is only sound while every solid archetype
/// places `ground`, `foundation` or `any`.
///
/// **The failure it prevents is silent.** A future row that gave a solid
/// archetype the `doorway` class would place at `LOC_EDGE_XLO`, the shot
/// walk would keep saying `LOC_PLANE`, `Deploys::find_index` would find
/// nothing there and `World::chip` would drop the chip — a deployable that
/// stops every arrow and never loses a point of hp, with no event, no
/// refusal and no red gate anywhere.
///
/// Read off the file and the sim's own tables rather than typed, so this is
/// the crossing and not a copy of the roster.
#[test]
fn every_solid_deployable_places_on_the_plane() {
    use sim_core::build::LOC_PLANE;
    let c = build(&sources()).expect("shipped content bakes");
    let dc = c.bake_deployables().expect("deployables bake");
    let mut seen = 0;
    for i in 0..dc.def_count as usize {
        let def = &dc.defs[i];
        if sim_core::deploy::solid_vol(def.arch).is_none() {
            continue;
        }
        seen += 1;
        for loc in 0u8..=sim_core::build::LOC_DIAG_B {
            let fits = sim_core::deploy::loc_fits_placement(def.placement, loc);
            assert_eq!(
                fits,
                loc == LOC_PLANE,
                "deployable row {i} (archetype {}, placement {}) has a \
                 collision volume and {} loc {loc} — `collide::deploy_stop` \
                 names LOC_PLANE for every solid it finds, so a shot would \
                 charge an address this row does not occupy",
                def.arch,
                def.placement,
                if fits { "admits" } else { "refuses" }
            );
        }
    }
    assert_eq!(
        seen, 19,
        "expected exactly nineteen solid rows — the hearth, the box (twice), the \
         furnace, the three benches, the recycler, the research table, \
         the barricade (twice: the barbed one), the planter, the auto turret, \
         the vending machine, the water catcher, the small generator, the solar \
         panel and the battery (twice) — \
         and found {seen}. The floor used to be `>= 7`, which its own message \
         already contradicted: two solid rows could have been deleted with \
         this gate green (judged 2026-08-28). A row added here is a \
         deliberate edit to this number."
    );
}

/// **A new look is not a wipe.** Skin rows stay out of the digest a save is
/// refused on: a stack carries its skin's catalog id, not a row index, so a
/// look added, retinted or renamed moves nothing a save points through.
#[test]
fn a_skin_row_does_not_move_the_hash() {
    let shipped = build(&sources()).expect("shipped content builds");
    let mut srcs = sources();
    let skins = srcs.iter_mut().find(|(n, _)| *n == "skins.toml").unwrap();
    skins.1.push('\n');
    skins.1.push_str(SKIN_ROW);
    let grown = build(&srcs).expect("a new look is legal content");
    assert_eq!(grown.skins.len(), shipped.skins.len() + 1);
    assert_eq!(
        shipped.hash(),
        grown.hash(),
        "a new skin row moved the save hash — every new look would be a wipe"
    );
}

/// The shipped vendor table bakes: every offer resolves and none can be
/// bought and sold back — or recycled — for a profit (`bake_vend`).
#[test]
fn the_shipped_vendors_bake_without_arbitrage() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let vc = c.bake_vend().expect("shipped vendors must bake");
    assert!(vc.count > 0);
    assert_eq!(c.bake_vendor_names().len(), sim_core::town::KIOSKS.len());
}

/// Every ziggurat door's card is a shipped item, and each card is found in
/// the room before its door (the loop is certain).
#[test]
fn the_card_loop_is_whole() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    c.bake_cards().expect("every door's card is an item");
    let lc = c.bake_loot().expect("shipped loot bakes");
    let blue = c.item_index("item.keycard_blue").unwrap();
    let red = c.item_index("item.keycard_red").unwrap();
    let pays = |t: usize, item: u16| {
        let d = &lc.tables[t];
        d.guaranteed[..d.guaranteed_len as usize]
            .iter()
            .any(|g| g.item == item && g.count_min >= 1)
    };
    assert!(
        pays(sim_core::loot::LOOT_GREEN, blue),
        "the green room pays the blue card"
    );
    assert!(
        pays(sim_core::loot::LOOT_BLUE, red),
        "the blue room pays the red card"
    );
}

/// Every shipped work wakes inside the wipe the arc is written for, whatever
/// anybody does: a fallback past it is a floor nobody was promised, and the
/// act after it never comes. The Gate leaves the act it opens a day at least.
#[test]
fn the_shipped_arc_fits_the_wipe_it_is_written_for() {
    let c = build(&sources()).expect("shipped content loads");
    let wipe = c.arc.wipe_hours;
    for w in &c.works {
        assert!(w.fallback_hour <= wipe, "{}", w.id);
        if w.act < sim_core::works::ACT_FINALE {
            assert!(w.fallback_hour + 24 <= wipe, "{}", w.id);
        }
    }
}

/// Every hour the arc runs on is in the hash: two sets that differ in one
/// are not the same content.
#[test]
fn the_hash_moves_with_the_arcs_hours() {
    let base = build(&sources()).expect("shipped content loads").hash();
    for (from, to) in [
        ("wipe_hours = 168", "wipe_hours = 169"),
        ("countdown_hours = 6", "countdown_hours = 7"),
    ] {
        let mut srcs = sources();
        let arc = srcs.iter_mut().find(|(n, _)| *n == "arc.toml").unwrap();
        assert!(arc.1.contains(from), "test fixture rot: `{from}`");
        arc.1 = arc.1.replace(from, to);
        let moved = build(&srcs).expect("still a legal arc").hash();
        assert_ne!(base, moved, "`{to}` hashes as `{from}`");
    }
}

/// Every shipped work stands somewhere on the public shard's island
/// (`shard-public.toml`'s seed): a work whose site the seed lacks can only
/// light itself at its fallback hour, and nobody could ever pay for it
/// (`sim_core::spot`, `ARC.md` F1).
#[test]
fn every_shipped_work_stands_on_the_public_island() {
    const PUBLIC_SEED: u64 = 20260731;
    let c = build(&sources()).expect("shipped content loads");
    let wc = c.bake_arc().expect("the arc bakes");
    let haven = sim_core::terrain::haven(PUBLIC_SEED);
    for (k, def) in wc.defs.iter().take(wc.count as usize).enumerate() {
        assert!(
            sim_core::spot::world(&haven, &def.spot).is_some(),
            "work {k} (`{}`) has no `{}` on seed {PUBLIC_SEED}",
            c.works[k].id,
            c.works[k].site
        );
    }
    // And every speaker, stone and lock (`ARC.md` F5–F7), the same way.
    let lc = c.bake_lore().expect("the lore bakes");
    for (k, s) in lc.speakers.iter().take(lc.n_speakers as usize).enumerate() {
        assert!(
            sim_core::spot::world(&haven, &s.spot).is_some(),
            "`{}` stands nowhere on seed {PUBLIC_SEED}",
            c.speakers[k].id
        );
    }
    for (k, i) in lc
        .inscriptions
        .iter()
        .take(lc.n_inscriptions as usize)
        .enumerate()
    {
        assert!(
            sim_core::spot::world(&haven, &i.spot).is_some(),
            "`{}` stands nowhere on seed {PUBLIC_SEED}",
            c.inscriptions[k].id
        );
    }
    let mc = c.bake_mechs().expect("the mechanisms bake");
    for (k, m) in mc.defs.iter().take(mc.count as usize).enumerate() {
        assert!(
            sim_core::spot::world(&haven, &m.spot).is_some(),
            "`{}` stands nowhere on seed {PUBLIC_SEED}",
            c.mechanisms[k].id
        );
    }
}

/// **The steel doors are spoken of in their act** (`ARC.md` §5 M2): THE
/// GATEKEEPER, THE TRADER and THE LISTENER hint at the sealed doors through
/// acts I to III, warn while the Gate counts, and say what walks out once it
/// opens. Each phase is the works as `works::sweep` leaves them, and each
/// line is picked by the server's own `ArcText::line`.
#[test]
fn the_steel_doors_are_spoken_of_in_their_act() {
    use sim_core::works::{Works, WORK_COUNTDOWN, WORK_LIT, WORK_OPEN};
    let c = build(&sources()).expect("shipped content loads");
    let wc = c.bake_arc().expect("the arc bakes");
    let text = c.bake_arc_text().expect("the words bake");
    let work = |id: &str| c.works.iter().position(|w| w.id == id).expect(id);
    let (crucible, gate) = (work("work.crucible"), work("work.gate"));
    // (phase, what the works hold, the act, the Gate open)
    let mut phases = Vec::new();
    let mut w = Works::default();
    w.refresh(&wc);
    phases.push(("act I", w, 1, false));
    w.w[crucible].state = WORK_OPEN;
    w.refresh(&wc);
    phases.push(("act II", w, 2, false));
    w.w[gate].state = WORK_OPEN;
    w.refresh(&wc);
    phases.push(("act III, the Gate fed", w, 3, false));
    w.w[gate].state = WORK_COUNTDOWN;
    w.refresh(&wc);
    phases.push(("act III, counting", w, 3, false));
    w.w[gate].state = WORK_LIT;
    w.refresh(&wc);
    phases.push(("act IV, the Gate open", w, 4, true));
    // Each topic's `when`, phase by phase (`None`: the line with none).
    let expect: [(&str, &str, [Option<&str>; 5]); 3] = [
        (
            "speaker.gatekeeper",
            "THE STEEL DOORS",
            [
                None,
                None,
                None,
                Some("counting:work.gate"),
                Some("lit:work.gate"),
            ],
        ),
        (
            "speaker.trader",
            "THE STEEL DOORS",
            [
                Some("lacks:unlock.gate_open"),
                Some("lacks:unlock.gate_open"),
                Some("lacks:unlock.gate_open"),
                Some("lacks:unlock.gate_open"),
                None,
            ],
        ),
        (
            "speaker.listener",
            "THE DOOR",
            [
                None,
                None,
                Some("open:work.gate"),
                Some("counting:work.gate"),
                Some("lit:work.gate"),
            ],
        ),
    ];
    for (phase, (name, works, act, open)) in phases.iter().enumerate() {
        assert_eq!(works.act(&wc), *act, "{name}: the act");
        assert_eq!(works.gate_open(&wc), *open, "{name}: the doors");
        for (speaker, topic, whens) in &expect {
            let k = c.speakers.iter().position(|s| s.id == *speaker).unwrap();
            let t = c.speakers[k]
                .topic
                .iter()
                .position(|t| t.title == *topic)
                .unwrap_or_else(|| panic!("{speaker} has no `{topic}`"));
            let said = text.line(k, t, works).expect("a line holds");
            let line = c.speakers[k].topic[t]
                .lines
                .iter()
                .find(|l| l.text == said)
                .unwrap();
            assert_eq!(
                line.when.as_deref(),
                whens[phase],
                "{name}: {speaker} on {topic} said `{said}`"
            );
            // `WORLD.md` §11.3: places and behaviours, never what is past
            // the door.
            let low = said.to_lowercase();
            for word in ["machine", "beneath", "below", "underground", "inside"] {
                assert!(!low.contains(word), "{speaker}: `{word}` in `{said}`");
            }
        }
    }
    // THE LISTENER stands at the yard's door on the public island, a few
    // metres off it: past a word's reach of the door, so `E` there is the
    // door and never her.
    let haven = sim_core::terrain::haven(20260731);
    let lc = c.bake_lore().expect("the lore bakes");
    let k = c
        .speakers
        .iter()
        .position(|s| s.id == "speaker.listener")
        .unwrap();
    let (sx, _, sz) = sim_core::spot::world(&haven, &lc.speakers[k].spot).expect("she stands");
    let yard =
        sim_core::spot::landmark_nth(&haven, sim_core::landmark::LandmarkKind::Yard as u8, 0)
            .expect("the public island has a yard");
    let (vx, vz) = (0..)
        .map_while(|i| sim_core::landmark::anchor(yard, i))
        .find(|a| a.3 == sim_core::terrain::Occupant::Vault)
        .map(|(x, z, _, _)| (x, z))
        .expect("the yard keeps a vault");
    let d = ((sx - vx) * (sx - vx) + (sz - vz) * (sz - vz)).sqrt();
    let reach = sim_core::lore::LORE_REACH_M;
    assert!(
        (reach + 0.5..=8.0).contains(&d),
        "THE LISTENER is {d} m from the door"
    );
}

/// THE TRADER on the finale, phase by phase, by the sim's own sweep: the last
/// line covers both ends, since a crown that went dark is sealed again. While
/// it sleeps he says what the last island's did, if there was one. And
/// nothing it is called or said of it names what it is (`WORLD.md` §11.3).
#[test]
fn the_crown_is_spoken_of_until_its_hour_and_never_named() {
    use sim_core::works::{sweep, Works, ACT_FINALE};
    let c = build(&sources()).expect("shipped content loads");
    let mut wc = c.bake_arc().expect("the arc bakes");
    let mut text = c.bake_arc_text().expect("the words bake");
    wc.end_at(168 * 108_000);
    let (k, d) = wc.finale().map(|(k, d)| (k, *d)).expect("a finale");
    assert_eq!((c.works[k].id.as_str(), d.act), ("work.crown", ACT_FINALE));
    let s = c.speakers.iter().position(|s| s.id == "speaker.trader");
    let s = s.expect("a trader");
    let topics = &c.speakers[s].topic;
    let t = topics.iter().position(|t| t.title == "THE CROWN").unwrap();
    let said = |text: &content::bake::ArcText, fed: bool, tick: u64| {
        let mut w = Works::default();
        let mut ev = sim_core::world::EventQueue::default();
        let at = |t: u64| t - t % 300 + 7;
        sweep(&wc, &mut w, at(tick.min(d.opens_at + 600)), 1, &mut ev);
        if fed {
            for (g, i) in w.w[k].got.iter_mut().zip(d.inputs) {
                *g = i.need;
            }
        }
        sweep(&wc, &mut w, at(tick), 1, &mut ev);
        let line = text.line(s, t, &w).expect("a line holds");
        let at = topics[t].lines.iter().find(|l| l.text == line);
        at.unwrap().when.clone().unwrap_or_default()
    };
    let hour = d.fallback_at;
    use content::bake::LastCrown;
    for (last, asleep) in [
        (LastCrown::None, "sealed:work.crown"),
        (LastCrown::Took, "took:work.crown"),
        (LastCrown::Empty, "empty:work.crown"),
        (LastCrown::Dark, "dark:work.crown"),
    ] {
        text.last = last;
        assert_eq!(said(&text, false, 1_000), asleep);
        assert_eq!(said(&text, false, hour - 600), "open:work.crown");
        assert_eq!(said(&text, true, hour - 600), "counting:work.crown");
        assert_eq!(said(&text, true, hour), "", "it went");
        assert_eq!(said(&text, false, hour), "", "it went dark");
    }
    for line in topics[t].lines.iter().map(|l| l.text.as_str()) {
        for text in [line, &c.works[k].name, &topics[t].title] {
            let low = text.to_lowercase();
            for word in [
                "machine",
                "beneath",
                "below",
                "underground",
                "launch",
                "rocket",
                "space",
                "ship",
                "engine",
                "core",
            ] {
                assert!(!low.contains(word), "`{word}` in `{text}`");
            }
        }
    }
}

/// The stone in THE GATE's street: the last crown's names in its text, the
/// longest of them inside one event, and it stands clear of the town's boxes,
/// of a word's reach of everything else there, and of where a body wakes.
#[test]
fn the_crown_stone_has_the_last_crowns_names() {
    use sim_core::town;
    let c = build(&sources()).expect("shipped content loads");
    let mut text = c.bake_arc_text().expect("the words bake");
    let mc = c.bake_mechs().expect("the mechanisms bake");
    let k = c
        .inscriptions
        .iter()
        .position(|i| i.id == "inscription.crown_stone")
        .expect("the stone");
    let read = |t: &content::bake::ArcText| t.inscription(k, &mc, 1, 2).unwrap();
    assert_eq!(read(&text), "IT TOOK NOBODY YET");
    text.last_crown = format!("{} AND 99 MORE", vec!["W".repeat(16); 10].join(" "));
    assert!(read(&text).starts_with("IT TOOK WWW"));
    assert!(read(&text).len() <= content::bake::ARC_TEXT_BYTES);

    let [x, _, z] = c.inscriptions[k].at;
    let off = |ox: f32, oz: f32| ((x - ox) * (x - ox) + (z - oz) * (z - oz)).sqrt();
    for p in town::PARTS.iter().filter(|p| p.b[1] < 3.0 && p.b[4] > 0.1) {
        let (dx, dz) = (x - x.clamp(p.b[0], p.b[3]), z - z.clamp(p.b[2], p.b[5]));
        assert!(dx.hypot(dz) > 1.5, "it stands in {:?}", p.b);
    }
    let (sx, sz) = town::SPAWN_STREET;
    for i in 0..7 {
        assert!(off(sx - 3.0 + i as f32, sz) > 2.0, "a body wakes in it");
    }
    for &(kx, kz) in &town::KIOSKS {
        assert!(off(kx, kz) > 2.0 * sim_core::lore::LORE_REACH_M);
    }
    let speakers = c.speakers.iter().map(|s| (&s.id, &s.site, s.at));
    let stones = c.inscriptions.iter().map(|i| (&i.id, &i.site, i.at));
    for (id, site, at) in speakers.chain(stones) {
        if site == "town" && id != "inscription.crown_stone" {
            assert!(off(at[0], at[2]) > sim_core::lore::LORE_REACH_M, "{id}");
        }
    }
}

/// A finale that could be hurried, burned or fed by a convoy is refused, and
/// so is a second one.
#[test]
fn a_finale_is_only_a_finale() {
    for (from, to) in [
        ("countdown_hours = 24", "countdown_hours = 6"),
        (
            "countdown_hours = 24\nfuel = \"item.lowgrade\"\nfuel_max = 0",
            "countdown_hours = 24\nfuel = \"item.lowgrade\"\nfuel_max = 5",
        ),
        (
            "countdown_hours = 24",
            "countdown_hours = 24\nfloor_unlock = \"unlock.sky\"",
        ),
    ] {
        refuses("arc.toml", from, to, "act 4 is the finale");
    }
}

/// The arc's references refuse when they dangle: a recipe waiting on an
/// unlock no work grants, and a work naming a site that does not exist.
#[test]
fn the_arc_refuses_what_it_cannot_resolve() {
    refuses(
        "recipes.toml",
        "unlock = \"unlock.gunpowder\"",
        "unlock = \"unlock.nothing\"",
        "no work unlocks",
    );
    refuses("arc.toml", "site = \"anvil\"", "site = \"moon\"", "no site");
    refuses(
        "arc.toml",
        "fallback_hour = 96",
        "fallback_hour = 169",
        "after the 168-hour wipe",
    );
    refuses(
        "arc.toml",
        "wipe_hours = 168",
        "wipe_hours = 23",
        "24..=2160",
    );
    // A name the wire refuses is a work no client ever hears of.
    refuses(
        "arc.toml",
        "name = \"THE CRUCIBLE\"",
        "name = \"THE CRUCIBLE OF ASHES\"",
        "1..=20 bytes",
    );
    refuses(
        "arc.toml",
        "unlock.springs",
        "unlock.springs_of_plenty",
        "over 16 bytes",
    );
    refuses(
        "arc.toml",
        "{mech.ring_lock}",
        "{mech.nothing}",
        "names no mechanism",
    );
    refuses(
        "arc.toml",
        "teaches = \"0123456789\"",
        "teaches = \"0123456789!\"",
        "not in the alphabet",
    );
}

/// The radiation kit (`sim_core::blight`): the Ash Mask and the Ash Suit each
/// ward off part of the Verdigris, together they reach the ceiling, and the
/// tonic draws the meter down without being refused at full.
#[test]
fn the_ash_mask_and_suit_reach_the_ward_cap_and_the_tonic_draws() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let sc = c.bake_survival().expect("survival bakes");
    let ex = &sc.exposure;
    let ward = |id: &str| ex.ward[c.item_index(id).expect(id) as usize];
    let (mask, suit) = (ward("item.armor_ash_mask"), ward("item.armor_ash_suit"));
    assert!(
        mask < ex.fel_ward_max && suit < ex.fel_ward_max,
        "one piece is not the cap"
    );
    assert!(
        mask + suit >= ex.fel_ward_max,
        "mask and suit together reach the cap"
    );
    let tonic = sc.consumable[c.item_index("item.charcoal_tonic").expect("tonic") as usize];
    assert!(tonic.fel < 0, "the tonic draws the green out");
    assert!(tonic.health > 0 || tonic.water > 0, "the eat verb takes it");
    assert_eq!(
        tonic.health, 0,
        "a heal would slow a medkit drunk beside it"
    );
}

/// The Abyss Rug: a baseline craft (20 cloth, no bench, no blueprint) whose
/// row's comfort bakes to the item's furnish slot, and the only one that does.
#[test]
fn the_abyss_rug_is_a_baseline_comfort() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let r = c
        .recipes
        .iter()
        .find(|r| r.output == "item.abyss_rug")
        .expect("a rug recipe");
    assert!(!r.blueprint, "the rug is never researched: it is given");
    // ...as an unlock (Rust's Frog Boots): only its owners can make it.
    let row = c
        .skins
        .iter()
        .find(|s| s.covers == "item.abyss_rug")
        .expect("the rug's unlock row");
    assert!(row.unlock, "the rug's row is an unlock, not a look");
    assert_eq!(r.inputs.len(), 1);
    assert_eq!(
        (r.inputs[0].item.as_str(), r.inputs[0].count),
        ("item.cloth", 20)
    );
    let sc = c.bake_survival().expect("survival bakes");
    let ex = &sc.exposure;
    let rug = c.item_index("item.abyss_rug").expect("rug") as usize;
    assert_eq!((ex.furnish[rug], ex.furnish_radius_cm[rug]), (150, 300));
    let others = ex
        .furnish
        .iter()
        .enumerate()
        .filter(|&(i, &v)| v > 0 && i != rug)
        .count();
    assert_eq!(others, 0, "only the rug furnishes");
}

// ---------------------------------------------------------------------------
// Bred brains (`mobs.toml` `genome`, `genome_tier`; `sim_core::genome`).

/// The shipped set carries no brain, a wolf row takes one and it bakes into
/// the roster's nets from the medium tier; prey cannot carry one, a tier
/// past the island's is refused, a tier with no genome is, and text that is
/// not a wolf genome is.
#[test]
fn a_bred_brain_bakes_onto_the_wolf_and_nowhere_else() {
    use sim_core::mob::{MOB_PIG, MOB_WOLF};
    let g = sim_core::genome::Genome::new(7).child(9).unwrap();
    let mut buf = [0u8; sim_core::genome::TEXT_MAX];
    let n = g.encode(sim_core::brain::WOLF_NET_PREFIX, &mut buf);
    let text = std::str::from_utf8(&buf[..n]).unwrap().to_owned();
    let with = |id: &str, extra: &str| {
        let mut srcs = sources();
        let e = srcs.iter_mut().find(|(n, _)| *n == "mobs.toml").unwrap();
        let anchor = format!("id = \"{id}\"");
        assert!(e.1.contains(&anchor), "test fixture rot: no {anchor}");
        e.1 = e.1.replacen(&anchor, &format!("{anchor}\n{extra}"), 1);
        srcs
    };

    let shipped = build(&sources()).expect("the shipped set validates");
    assert!(
        shipped.bake_nets().unwrap().is_empty(),
        "the shipped set grew a brain"
    );

    let c =
        build(&with("mob.wolf", &format!("genome = \"{text}\""))).expect("a wolf genome validates");
    let nets = c.bake_nets().expect("a wolf genome bakes");
    let wolf = nets.species(MOB_WOLF).expect("the wolf has its brain");
    assert_eq!(wolf.genome, Some(g));
    assert_eq!(
        wolf.tier, 1,
        "a row that names no tier starts at the medium one"
    );
    assert!(nets.species(MOB_PIG).is_none());

    let refused = |srcs: Vec<(&'static str, String)>, phrase: &str| {
        let err = build(&srcs).expect_err(phrase);
        assert!(err.contains(phrase), "expected `{phrase}`, got: {err}");
    };
    refused(
        with("mob.pig", &format!("genome = \"{text}\"")),
        "never hunts in one",
    );
    refused(
        with("mob.wolf", &format!("genome = \"{text}\"\ngenome_tier = 3")),
        "fel tiers",
    );
    refused(with("mob.wolf", "genome_tier = 1"), "without a genome");
    refused(
        with("mob.wolf", "genome = \"qg2:776t3gEAAkADgATA__8\""),
        "does not read as a bred wolf brain",
    );
}

/// Farming v2 (`cooking.toml` `[farm]`): the stage shares must make one
/// whole grow, and a seed plants one crop.
#[test]
fn a_farm_whose_stages_do_not_make_a_whole_grow_is_refused() {
    refuses(
        "cooking.toml",
        "stage_pct = [5, 15, 20, 5, 25, 30]",
        "stage_pct = [5, 15, 20, 5, 25, 25]",
        "stage_pct sums to 95",
    );
    refuses(
        "cooking.toml",
        "stage_pct = [5, 15, 20, 5, 25, 30]",
        "stage_pct = [0, 20, 20, 5, 25, 30]",
        "above 0",
    );
    refuses(
        "cooking.toml",
        "seed = \"item.hemp_seed\"",
        "seed = \"item.corn_seed\"",
        "seed of two crops",
    );
    refuses(
        "cooking.toml",
        "look = \"hemp\"",
        "look = \"cactus\"",
        "no look",
    );
}

/// Seeds from eating: a cob, a potato and a pumpkin always leave their seed,
/// berries a quarter of the time, and a row that leaves nothing real, or
/// leaves it past certain, is refused.
#[test]
fn eating_a_crop_leaves_its_seed() {
    let c = build(&sources()).expect("shipped content");
    let sc = c.bake_survival().expect("survival bakes");
    for (food, seed, pm) in [
        ("item.corn", "item.corn_seed", 1000),
        ("item.potato", "item.potato_seed", 1000),
        ("item.pumpkin", "item.pumpkin_seed", 1000),
        ("item.berries", "item.berry_seed", 250),
    ] {
        let row = sc.consumable[c.item_index(food).unwrap() as usize];
        assert_eq!(
            (row.leaves, row.leaves_pm),
            (c.item_index(seed).unwrap(), pm),
            "{food}"
        );
    }
    let meat = sc.consumable[c.item_index("item.cooked_meat").unwrap() as usize];
    assert_eq!(
        (meat.leaves, meat.leaves_pm),
        (sim_core::gather::NO_ITEM, 0)
    );
    refuses(
        "consumables.toml",
        "leaves = \"item.berry_seed\"",
        "leaves = \"item.berry_pit\"",
        "is not an item",
    );
    refuses(
        "consumables.toml",
        "leaves_pm = 250",
        "leaves_pm = 1250",
        "outside 1..=1000",
    );
}

/// The shipped farm reaches the sim at its stated numbers: seconds and
/// plant-seconds × 30, the stage shares made cumulative.
#[test]
fn the_shipped_farm_bakes_to_its_numbers() {
    let c = build(&sources()).expect("shipped content");
    let fc = c.bake_cooking().expect("bake").farm;
    assert_eq!(fc.crop_count, 5);
    let corn = fc.crops[0];
    assert_eq!(corn.look, sim_core::farm::LOOK_CORN);
    assert_eq!(corn.seed, c.item_index("item.corn_seed").unwrap());
    assert_eq!(corn.yield_item, c.item_index("item.corn").unwrap());
    assert_eq!((corn.count, corn.grow_ticks, corn.clones), (4, 900 * 30, 2));
    assert_eq!(fc.crops[1].look, sim_core::farm::LOOK_HEMP);
    // The second wave: potato, pumpkin and the berry bush.
    for (k, look, seed, yield_item, count, secs) in [
        (
            2,
            sim_core::farm::LOOK_POTATO,
            "item.potato_seed",
            "item.potato",
            5,
            750,
        ),
        (
            3,
            sim_core::farm::LOOK_PUMPKIN,
            "item.pumpkin_seed",
            "item.pumpkin",
            2,
            1200,
        ),
        (
            4,
            sim_core::farm::LOOK_BERRY,
            "item.berry_seed",
            "item.berries",
            6,
            600,
        ),
    ] {
        let crop = fc.crops[k];
        assert_eq!(crop.look, look, "{seed}");
        assert_eq!(crop.seed, c.item_index(seed).unwrap());
        assert_eq!(crop.yield_item, c.item_index(yield_item).unwrap());
        assert_eq!(
            (crop.count, crop.grow_ticks, crop.clones),
            (count, secs * 30, 2)
        );
        assert_eq!(fc.crop_of_item(crop.seed), Some(k as u8));
    }
    assert_eq!(fc.stage_end_pct, [5, 20, 40, 45, 70, 100]);
    assert_eq!(
        (fc.skin_wu, fc.planter_cap_wu, fc.rain_wu_s),
        (3600 * 30, 7200 * 30, 6 * 30)
    );
    assert_eq!((fc.ripe_ticks, fc.dying_ticks), (10_800 * 30, 1800 * 30));
    assert_eq!(fc.crop_of_item(corn.seed), Some(0));
    assert_eq!((fc.good_gene_pm, fc.bad_w_pm), (500, 500));
    assert_eq!((fc.g_pct, fc.y_pct, fc.h_pct, fc.w_pct), (10, 10, 10, 25));
    assert_eq!(fc.clone_y_per, 2);
    // The open ground: meadow and forest take a seed, nothing else does.
    use sim_core::terrain::Biome;
    let mut soil = [0u16; sim_core::terrain::BIOMES];
    soil[Biome::Meadow as usize] = 550;
    soil[Biome::Forest as usize] = 450;
    assert_eq!(fc.soil_pm, soil);
    assert_eq!((fc.ground_cap_wu, fc.ground_rain_wu_s), (1800 * 30, 3 * 30));
    // The water catcher: three skins' barrel, its rain, its flow, 3 m.
    assert_eq!(
        (
            fc.catcher_cap_wu,
            fc.catcher_rain_wu_s,
            fc.catcher_flow_wu_s,
            fc.catcher_reach_cm
        ),
        (10_800 * 30, 20 * 30, 12 * 30, 300)
    );
    let dc = c.bake_deployables().expect("deployables bake");
    let catcher = c.item_index("item.water_catcher").unwrap();
    assert!(
        dc.defs[..dc.def_count as usize]
            .iter()
            .any(|d| d.item == catcher && d.arch == sim_core::deploy::ARCH_CATCHER),
        "the water catcher is no catcher deployable"
    );
    let cc = c.bake_cooking().expect("cooking bakes");
    assert_eq!(
        cc.roles(sim_core::deploy::ARCH_CATCHER, fc.water_vessel),
        sim_core::oven::ROLE_FUEL
    );
}

/// A catcher's barrel holds at least a skin, and its reach is a hand's walk.
#[test]
fn a_catcher_too_small_to_fill_a_skin_or_reaching_nowhere_is_refused() {
    refuses(
        "cooking.toml",
        "catcher_water = 10800",
        "catcher_water = 3000",
        "less than a skin",
    );
    refuses(
        "cooking.toml",
        "catcher_reach_cm = 300",
        "catcher_reach_cm = 0",
        "within 1..=1000",
    );
}

/// The ground's soil names biomes and stays per mille, and a ground plant's
/// water holds at least the quarter skin a pour asks room for.
#[test]
fn a_farm_soil_off_the_biomes_or_a_ground_too_small_to_water_is_refused() {
    let soil = "soil = { meadow = 550, forest = 450 }";
    refuses(
        "cooking.toml",
        soil,
        "soil = { meadow = 550, swamp = 450 }",
        "not a biome",
    );
    refuses(
        "cooking.toml",
        soil,
        "soil = { meadow = 1550 }",
        "past 1000 per mille",
    );
    refuses(
        "cooking.toml",
        "ground_water = 1800",
        "ground_water = 800",
        "quarter skin",
    );
    // The soil names exactly the sim's soft biomes (`farm::SOFT_SOIL`),
    // which the client's planting ghost reads: no more, no fewer.
    refuses(
        "cooking.toml",
        soil,
        "soil = { meadow = 550, forest = 450, beach = 100 }",
        "is not soft ground",
    );
    refuses(
        "cooking.toml",
        soil,
        "soil = { meadow = 550 }",
        "forest is soft ground",
    );
}

/// A skin pours whole and turns into another item: a full skin and an empty
/// one are two items and neither stacks, and a clone's Y bonus has a step.
#[test]
fn a_farm_skin_that_stacks_or_pours_into_itself_is_refused() {
    refuses(
        "cooking.toml",
        "water = \"item.waterskin\"",
        "water = \"item.wood\"",
        "not a survival vessel",
    );
    refuses(
        "items.toml",
        "id = \"item.waterskin\"\nname = \"Waterskin\"\nstack = 1",
        "id = \"item.waterskin\"\nname = \"Waterskin\"\nstack = 5",
        "its water is its own",
    );
    refuses(
        "cooking.toml",
        "clone_y_per = 2",
        "clone_y_per = 0",
        "clone_y_per must be above 0",
    );
}

/// Genes ride a seed's `cond` (a clone): the walls' ceiling for a seed is
/// the genome count and for the blueprint its target, while a mint of
/// either stays blank (`cond_max` 0).
#[test]
fn a_seed_carries_genes_and_the_blueprint_its_target_to_the_walls() {
    let c = build(&sources()).expect("shipped content");
    let gc = c.bake_gather().expect("bake");
    let seed = c.item_index("item.corn_seed").unwrap();
    let bp = c.item_index("item.blueprint").unwrap();
    let wood = c.item_index("item.wood").unwrap();
    assert_eq!(gc.cond_cap_of(seed), sim_core::farm::GENOME_VALUES as u16);
    assert_eq!(gc.cond_cap_of(bp), sim_core::limits::MAX_ITEM_DEFS as u16);
    assert_eq!((gc.cond_max_of(seed), gc.cond_max_of(bp)), (0, 0));
    assert_eq!(gc.cond_cap_of(wood), 0);
}

/// Every crop seed carries genes and nothing else may; a data condition
/// cannot wear; nothing that takes items blind to `cond` may take a seed;
/// the gene knobs stay in range.
#[test]
fn genes_live_on_crop_seeds_alone_and_nothing_eats_them_blind() {
    let corn_seed = "name = \"Corn Seed\"\nstack = 50\ntier = 0\nrarity = \"common\"\nslot = \"none\"\nclass = \"resources\"\ndescription = \"Hold it and plant one in a planter box.\"\ncond_carries = \"genes\"";
    refuses(
        "items.toml",
        corn_seed,
        &corn_seed.replace("\ncond_carries = \"genes\"", ""),
        "a crop seed must carry cond_carries",
    );
    refuses(
        "items.toml",
        "description = \"Read it to learn a recipe for good.\"\ncond_carries = \"target\"",
        "description = \"Read it to learn a recipe for good.\"\ncond_carries = \"genes\"",
        "only a crop seed may",
    );
    refuses(
        "items.toml",
        corn_seed,
        &corn_seed.replace("stack = 50", "stack = 1\ncondition_max = 100"),
        "a data condition cannot also wear",
    );
    refuses(
        "recipes.toml",
        "seconds = 2\ninputs = [{ item = \"item.corn\", count = 1 }]",
        "seconds = 2\ninputs = [{ item = \"item.corn\", count = 1 }, { item = \"item.hemp_seed\", count = 1 }]",
        "carries genes",
    );
    refuses(
        "cooking.toml",
        "good_gene_pm = 500",
        "good_gene_pm = 1001",
        "past 1000 per mille",
    );
    refuses(
        "cooking.toml",
        "w_pct = 25",
        "w_pct = 101",
        "past 100 per cent",
    );
}

/// A spear's throw (`[weapon.throw]`) reaches the sim in its units, and the
/// validator refuses the throws the sim cannot fly — on a row that is not
/// melee, too fast for the arrow's sampler, with no gravity, with a windup
/// past the catalog's byte, or one that kills a naked head outright.
#[test]
fn a_spears_throw_bakes_and_the_bad_ones_are_refused() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let cc = c.bake_combat().expect("shipped combat bakes");
    let idx = c.item_index("item.spear_wood").expect("the wooden spear") as usize;
    let (hurl, melee) = cc.held_hurl(idx as u16).expect("the wooden spear throws");
    let hz = sim_core::limits::TICK_HZ;
    assert_eq!(hurl.speed_mmpt as u32, 20 * 1000 / hz);
    assert_eq!(hurl.damage, 30);
    assert_eq!(hurl.windup_ticks as u32, 500 * hz / 1000);
    assert!(hurl.drop_mmpt2 > 0);
    assert_eq!(melee.damage, 20, "the swing is the row's own");
    // A hatchet throws nothing.
    let hatchet = c.item_index("item.hatchet_stone").unwrap();
    assert!(cc.held_hurl(hatchet).is_none());

    let throw = "[weapon.throw]\nspeed_mps = 20\ndrop_mps2 = 10\ndamage = 30\nwindup_ms = 500";
    refuses(
        "weapons.toml",
        throw,
        "[weapon.throw]\nspeed_mps = 2000\ndrop_mps2 = 10\ndamage = 30\nwindup_ms = 500",
        "the arrow's sampler can trace",
    );
    refuses(
        "weapons.toml",
        throw,
        "[weapon.throw]\nspeed_mps = 0\ndrop_mps2 = 10\ndamage = 30\nwindup_ms = 500",
        "the arrow's sampler can trace",
    );
    refuses(
        "weapons.toml",
        throw,
        "[weapon.throw]\nspeed_mps = 20\ndrop_mps2 = 0\ndamage = 30\nwindup_ms = 500",
        "drop_mps2 0 must be nonzero",
    );
    refuses(
        "weapons.toml",
        throw,
        "[weapon.throw]\nspeed_mps = 20\ndrop_mps2 = 10\ndamage = 30\nwindup_ms = 10000",
        "outside 1..=255",
    );
    refuses(
        "weapons.toml",
        throw,
        "[weapon.throw]\nspeed_mps = 20\ndrop_mps2 = 10\ndamage = 50\nwindup_ms = 500",
        "kills a naked",
    );
    // A bow's throw is refused.
    refuses(
        "weapons.toml",
        "draw_ms = 1000",
        &format!("draw_ms = 1000\n\n{throw}"),
        "neither a melee weapon nor a throwable",
    );
}

/// The grenades: both rows bake a throw and a blast, only the beancan can be
/// planted, and one with a condition is refused, since a stack's condition
/// is how a lit one is told from one lying about (`ranged::lob`).
#[test]
fn the_grenades_bake_a_throw_and_only_the_beancan_is_planted() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let cc = c.bake_combat().expect("shipped combat bakes");
    let lob = |id: &str| cc.held_lob(c.item_index(id).unwrap());
    let (_, can) = lob("item.beancan").expect("the beancan flies");
    let (_, f1) = lob("item.grenade_f1").expect("the F1 flies");
    assert!(can.reach_cm > 0, "the beancan still plants");
    assert_eq!(f1.reach_cm, 0, "the F1 is only thrown");
    assert!(cc
        .held_hurl(c.item_index("item.beancan").unwrap())
        .is_none());
    for id in ["item.satchel_charge", "item.c4", "item.spear_wood"] {
        assert!(lob(id).is_none(), "{id}");
    }
    // The numbers a fuse is known by stay one row's (`planted_throw`).
    for id in ["item.beancan", "item.grenade_f1"] {
        let (_, d) = lob(id).unwrap();
        let (item, _) = cc
            .planted_throw(d.structure, d.damage, d.blast_cm)
            .expect("one row");
        assert_eq!(Some(item), c.item_index(id), "{id}");
    }
    refuses(
        "items.toml",
        "id = \"item.grenade_f1\"\nname = \"F1 Grenade\"\nstack = 5",
        "id = \"item.grenade_f1\"\nname = \"F1 Grenade\"\nstack = 1\ncondition_max = 100",
        "on a grenade with a condition_max",
    );
}

/// Strange gear (`ARC.md` act III, "strange gear starts dropping"): only a
/// sealed vault pays it, so none exists before THE SEVERED GATE opens.
/// Structurally (no other loot table names it) and textually (no recipe,
/// offer, kit, drop, reward or research row anywhere in `content/` names
/// it), so a new source of any kind trips this rather than slipping past a
/// list of the kinds we know today.
const STRANGE: [&str; 3] = [
    "item.strange_blade",
    "item.strange_helm",
    "item.strange_draught",
];

#[test]
fn strange_gear_comes_only_out_of_the_vaults() {
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let vault = c
        .loot_tables
        .iter()
        .find(|t| t.container == "vault")
        .expect("a vault table");
    for id in STRANGE {
        assert!(c.item(id).is_some(), "`{id}` is not an item");
        assert!(
            vault.entries.iter().any(|e| e.item == id && e.weight > 0),
            "`{id}` is not in the vault's table"
        );
        for t in c.loot_tables.iter().filter(|t| t.container != "vault") {
            assert!(
                !t.entries.iter().any(|e| e.item == id)
                    && !t.guaranteed.iter().any(|g| g.item == id),
                "`{}` pays `{id}`: strange gear is the vaults' alone",
                t.id
            );
        }
        assert!(
            !c.recipes.iter().any(|r| r.output == id),
            "a recipe makes `{id}`: then a bench could mend it, and it could be made before the Gate"
        );
    }
    // Every file but the rows that define the gear, and the vault's own table.
    for (file, text) in sources() {
        if matches!(
            file,
            "items.toml" | "weapons.toml" | "armor.toml" | "consumables.toml"
        ) {
            continue;
        }
        // The finale takes them: they go in and nothing comes out.
        let text = if file == "arc.toml" {
            let start = text.find("id = \"work.crown\"").expect("work.crown");
            let end = start + text[start..].find("\n]\n").expect("its inputs end");
            format!("{}{}", &text[..start], &text[end..])
        } else if file == "loot.toml" {
            let start = text.find("id = \"loot.vault\"").expect("loot.vault");
            let end = text[start..]
                .find("[[loot_table]]")
                .map_or(text.len(), |e| start + e);
            format!("{}{}", &text[..start], &text[end..])
        } else {
            text
        };
        for id in STRANGE {
            assert!(
                !text.contains(&format!("\"{id}\"")),
                "{file} names `{id}`: strange gear comes only out of a vault"
            );
        }
    }
}

/// **Strange gear runs on what lives in the labs, and on nothing else.** The
/// Warm Cell drops from exactly the species `lab::dweller` names that live
/// nowhere else, and no recipe, loot table, offer or second species touches
/// it; the blade and the helm bake to half a charge a cell.
#[test]
fn a_warm_cell_comes_only_out_of_a_lab() {
    use sim_core::mob;
    const CELL: &str = "item.strange_cell";
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let cell = c.item_index(CELL).expect("the cell is an item");
    let mc = c.bake_mobs().expect("shipped animals bake");
    for kind in 0..mob::MOB_KINDS as u8 {
        let homes: Vec<usize> = (0..sim_core::limits::MAX_MOBS)
            .filter(|&s| mob::kind_of(s) == kind)
            .collect();
        let below = homes.iter().all(|&s| mob::is_lab_slot(s));
        let drops = mc
            .def(kind)
            .loot
            .iter()
            .any(|s| s.item == cell && s.count > 0);
        assert_eq!(drops, below, "species {kind}");
        assert!(!below || mc.def(kind).per_km2_milli == 0);
    }
    for (file, text) in sources() {
        if matches!(file, "items.toml" | "mobs.toml") {
            continue;
        }
        assert!(!text.contains(&format!("\"{CELL}\"")), "{file} names it");
    }
    let cc = c.bake_craft().expect("recipes bake");
    for id in ["item.strange_blade", "item.strange_helm"] {
        let gear = c.item_index(id).unwrap();
        let row = cc.charge_of(gear).expect("it takes a charge");
        assert_eq!(row.cell, cell);
        assert_eq!(
            u32::from(row.points) * 2,
            c.item(id).unwrap().condition_max,
            "`{id}`"
        );
    }
    assert_eq!(cc.charges.iter().filter(|r| r.points > 0).count(), 2);
    refuses(
        "items.toml",
        "charge_pct = 50",
        "charge_pct = 0",
        "a charge puts back 1–100",
    );
}

/// The same, through the sim's own roll: every baked table opened a few
/// thousand times pays strange gear from the vault and from nothing else,
/// and a wearing piece comes out whole.
#[test]
fn only_a_vault_rolls_strange_gear() {
    use sim_core::gather::ItemStack;
    use sim_core::limits::{INV_SLOTS, MAX_LOOT_TABLES};
    let c = build(&sources()).unwrap();
    let lc = c.bake_loot().expect("loot bakes");
    let gc = c.bake_gather().expect("gather bakes");
    let strange: Vec<u16> = STRANGE
        .iter()
        .map(|id| c.item_index(id).expect("shipped item"))
        .collect();
    let mut seen = [0u32; 3];
    for which in 0..MAX_LOOT_TABLES {
        if lc.table(which).is_none() {
            continue;
        }
        for tick in 0..4000u64 {
            let mut out = [ItemStack::EMPTY; INV_SLOTS];
            lc.roll_into(which, &gc, 20260731, 0x0012_0034, tick * 7919, &mut out);
            for s in out.iter().filter(|s| s.count > 0) {
                let Some(k) = strange.iter().position(|&i| i == s.item) else {
                    continue;
                };
                assert_eq!(
                    which,
                    sim_core::loot::LOOT_VAULT,
                    "table {which} rolled `{}`",
                    STRANGE[k]
                );
                assert_eq!(
                    s.cond,
                    gc.cond_max_of(s.item),
                    "`{}` came out worn",
                    STRANGE[k]
                );
                seen[k] += 1;
            }
        }
    }
    // 4,000 vaults at 3.5 rolls: the blade and helm ~350 each, the draught ~700.
    for (k, n) in seen.iter().enumerate() {
        assert!(*n > 100, "`{}` rolled only {n} times", STRANGE[k]);
    }
}

/// Each piece tops what the island can make of its kind, and pays for it in
/// wear it cannot mend: it wears (`condition_max`) and no recipe makes it,
/// so `craft::repair_item` has nothing to price a repair against.
#[test]
fn strange_gear_beats_the_craftable_tier_and_wears_out() {
    use content::schema::ArmorSlot;
    let c = Content::load_dir(&content_dir()).expect("shipped content loads");
    let made = |id: &str| c.recipes.iter().any(|r| r.output == id);
    let anchors = content::balance::check(&c).expect("the bands hold");

    let blade = c.weapons.iter().find(|w| w.id == STRANGE[0]).unwrap();
    assert_eq!(blade.kind, WeaponKind::Melee);
    assert!(
        anchors.ttk.iter().any(|(id, _)| id == STRANGE[0]),
        "the balance anchor did not band the blade"
    );
    let mut forged = 0;
    for w in c
        .weapons
        .iter()
        .filter(|w| w.kind == WeaponKind::Melee && made(&w.id))
    {
        assert!(
            blade.damage >= w.damage,
            "`{}` hits harder than the blade",
            w.id
        );
        // A spear is a pole, not a blade: its reach is what it is for.
        if !w.id.starts_with("item.spear") {
            assert!(blade.reach_cm > w.reach_cm, "`{}` reaches as far", w.id);
        }
        forged += 1;
    }
    assert!(forged >= 6, "only {forged} craftable melee rows compared");

    let helm = c.armors.iter().find(|a| a.id == STRANGE[1]).unwrap();
    assert_eq!(helm.slot, ArmorSlot::Head);
    for a in c
        .armors
        .iter()
        .filter(|a| a.slot == ArmorSlot::Head && made(&a.id))
    {
        assert!(
            helm.reduction_pct > a.reduction_pct,
            "`{}` turns a blow as well as the helm",
            a.id
        );
    }

    let draught = c.consumables.iter().find(|k| k.id == STRANGE[2]).unwrap();
    for k in c.consumables.iter().filter(|k| made(&k.id)) {
        assert!(
            draught.health > k.health,
            "`{}` heals as much as the draught",
            k.id
        );
    }
    // Its cost is the meter, so it has to land on the shipped one: one alone
    // past the line where the Verdigris hurts (and so past where regen
    // stops), two to the top.
    let ex = &c.balance.exposure;
    assert!(
        draught.fel as u32 > ex.fel_hurt_at && draught.fel as u32 > ex.fel_regen_max,
        "the draught's fel {} does not cross fel_hurt_at {}",
        draught.fel,
        ex.fel_hurt_at
    );
    assert!(
        2 * draught.fel as u32 >= 1000,
        "two draughts do not fill the meter"
    );

    for id in &STRANGE[..2] {
        assert!(c.item(id).unwrap().condition_max > 0, "`{id}` never wears");
    }
}

/// **The standings cannot be bought.** Nothing a kiosk sells for JUNK scores
/// more than the JUNK did, straight off the shelf or through a recycler.
/// Low grade fuel scored nineteen times its price: 300 JUNK of it left in a
/// base's boxes beat a whole wipe's work.
#[test]
fn nothing_a_kiosk_sells_is_worth_more_than_it_cost() {
    let c = Content::load_dir(&content_dir()).expect("shipped content must load");
    let worth = |id: &str| content::balance::worth_minutes(&c, id);
    let mut sold = 0;
    for o in c.vendors.iter().flat_map(|v| &v.offer) {
        if o.pay != "item.junk" {
            continue;
        }
        sold += 1;
        let paid = f64::from(o.pay_n) * worth("item.junk") + 1e-9;
        let got = f64::from(o.get_n) * worth(&o.get);
        assert!(got <= paid, "{} scores {got:.2} for {paid:.2}", o.get);
        let scrap: f64 = c
            .cooks
            .iter()
            .filter(|k| k.station == content::schema::CookStation::Recycler && k.input == o.get)
            .map(|k| f64::from(o.get_n) * f64::from(k.count) * worth(&k.output))
            .sum();
        assert!(
            scrap <= paid,
            "{} recycles to {scrap:.2} for {paid:.2}",
            o.get
        );
    }
    assert!(sold > 0);
    // And in the table the shard reads, hundredths a unit.
    let table = c.bake_worth();
    let baked = |id: &str| table[c.item_index(id).expect("an item") as usize];
    for o in c.vendors.iter().flat_map(|v| &v.offer) {
        if o.pay == "item.junk" {
            let got = u32::from(o.get_n) * baked(&o.get);
            let paid = u32::from(o.pay_n) * baked("item.junk");
            assert!(got <= paid, "{} scores {got} for {paid} baked", o.get);
        }
    }
    assert_eq!(baked("item.lowgrade"), 7, "12 JUNK for 50");
}

/// The supply drop bakes onto the tables it names, pays guns once THE
/// CRUCIBLE has burned and none before (`mobs.toml` `[airdrop]`), and
/// refuses a timetable its one slot could not keep.
#[test]
fn the_supply_drop_holds_no_gun_until_there_is_powder() {
    use content::schema::WeaponKind;
    let c = build(&sources()).unwrap();
    let a = c.airdrop.clone().expect("a supply drop ships");
    let guns = |container: &str| {
        let t = c
            .loot_tables
            .iter()
            .find(|t| t.container == container)
            .expect("its table");
        let sure = t.guaranteed.iter().map(|g| &g.item);
        t.entries
            .iter()
            .map(|e| &e.item)
            .chain(sure)
            .filter(|&item| {
                c.weapons
                    .iter()
                    .any(|w| w.id == *item && w.kind == WeaponKind::Firearm)
            })
            .count()
    };
    assert_eq!(guns(&a.early_container), 0, "a gun before there is powder");
    assert!(guns(&a.container) > 3);
    let d = c.bake_beacons().unwrap();
    assert_eq!((d.first, d.every, d.jitter), (54_000, 135_000, 36_000));
    assert_eq!(d.lock, 3_600);
    assert_eq!(d.container as usize, sim_core::loot::LOOT_SUPPLY);
    assert_eq!(Some(d.until_unlock), c.unlock_code("unlock.gunpowder"));

    for (from, to) in [
        ("jitter_minutes = 20", "jitter_minutes = 75"),
        ("lock_seconds = 120", "lock_seconds = 0"),
        ("every_minutes = 75", "every_minutes = 5"),
        ("container = \"supply\"", "container = \"sofa\""),
        ("early_rolls = 2", "early_rolls = 0"),
    ] {
        refuses("mobs.toml", from, to, "airdrop: ");
    }
}

/// What calls a plane is a prize: the elite crates and the steel doors hold
/// it, and nothing a new player opens, buys or crafts does. The client tells
/// it by its name.
#[test]
fn a_signal_is_found_and_only_in_the_best_crates() {
    let c = build(&sources()).unwrap();
    let id = c.airdrop.as_ref().unwrap().signal.clone();
    assert_eq!(c.item(&id).unwrap().name, "Signal Can");
    assert!(!c.recipes.iter().any(|r| r.output == id));
    for (name, text) in sources() {
        let rows = text.matches(&format!("\"{id}\"")).count();
        let want = match name {
            "items.toml" | "mobs.toml" => 1,
            "loot.toml" => 2,
            _ => 0,
        };
        assert_eq!(rows, want, "{name}");
    }
    for t in &c.loot_tables {
        let best = matches!(t.container.as_str(), "elite" | "vault");
        assert_eq!(t.entries.iter().any(|e| e.item == id), best, "{}", t.id);
    }
}

/// A star falls only under THE OBSERVATORY's lamps, and pays ore and parts.
#[test]
fn the_star_bakes_onto_its_own_table() {
    let c = build(&sources()).unwrap();
    let d = c.bake_beacons().unwrap().star;
    assert_eq!(d.nights, 3);
    assert_eq!(d.container as usize, sim_core::loot::LOOT_STAR);
    assert_eq!(Some(d.unlock), c.unlock_code("unlock.starlight"));
    refuses(
        "mobs.toml",
        "one_night_in = 3",
        "one_night_in = 0",
        "star: ",
    );
    refuses(
        "mobs.toml",
        "container = \"star\"",
        "container = \"sofa\"",
        "star: ",
    );
}

/// The ziggurat's coffer pays the sanctum's crates, and its rest outlasts
/// its count.
#[test]
fn the_coffer_bakes_onto_the_elite_table() {
    let d = build(&sources()).unwrap().bake_beacons().unwrap().coffer;
    assert_eq!((d.count, d.rest, d.rolls), (27_000, 108_000, 2));
    assert_eq!(d.container as usize, sim_core::loot::LOOT_ELITE);
    for (from, to) in [
        ("count_minutes = 15", "count_minutes = 0"),
        ("\nrolls = 2\n", "\nrolls = 0\n"),
        ("container = \"elite\"", "container = \"sofa\""),
    ] {
        refuses("mobs.toml", from, to, "coffer: ");
    }
}
