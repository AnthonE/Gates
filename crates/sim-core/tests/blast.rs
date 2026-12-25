//! The satchel's blast — an area, not an address (satchel blast v0;
//! `charge.rs`'s module header carries the design).
//!
//! What this file pins, in the order the slice argued it: the planted wall
//! still takes the FULL structure number (anchor 1's arithmetic is
//! undisturbed), a neighbouring wall takes the falloff's share, a body at
//! the epicentre dies with `DEATH_BY_CHARGE` and the planter's name on it,
//! the planter is not spared from their own bomb, a bystander at the edge
//! is hurt and not killed, and a save/load round trip mid-fuse keeps the
//! blast's two copied-at-plant numbers — the fields format 4 exists for.

#![allow(clippy::disallowed_macros)]

use sim_core::build::{foundation_terrain_ok, BuildContent, BUILD_CELL_M, LOC_EDGE_XLO, LOC_PLANE};
use sim_core::combat::CombatContent;
use sim_core::deploy::DeployContent;
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::movement::Body;
use sim_core::world::{Command, World, DEATH_BY_CHARGE};
use sim_core::worldsave::WORLD_SAVE_MAX_BYTES;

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

const SEED: u64 = 0xB1A57;
const RAIDER: u32 = 3;
const BYSTANDER: u32 = 4;

/// The satchel row in the combat probe fixture. `CombatContent::
/// probe_fixture` arms `throw` on every item with modest numbers; this
/// test wants real ones, so it writes its own row the way `hunt_world`
/// writes gaits.
const SATCHEL: u16 = 9;

fn cell_center(cx: u16, cz: u16) -> (f32, f32) {
    (
        (cx as f32 + 0.5) * BUILD_CELL_M,
        (cz as f32 + 0.5) * BUILD_CELL_M,
    )
}

fn buildable_cell(seed: u64) -> (u16, u16) {
    let (hx, hz) = sim_core::find::build_hint(seed, 512, 512);
    for r in 0..64i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs() != r && dz.abs() != r {
                    continue;
                }
                let cx = (hx + dx).clamp(0, 2047) as u16;
                let cz = (hz + dz).clamp(0, 2047) as u16;
                let (x, z) = cell_center(cx, cz);
                if foundation_terrain_ok(seed, hv(seed), x, z) {
                    return (cx, cz);
                }
            }
        }
    }
    panic!("no buildable cell");
}

/// A world with a foundation, a low-x wall, a raider holding one satchel
/// (475 body / 125 structure / 3 m blast / 2 s fuse — the shipped row's
/// shape at a test-sized fuse), and a bystander. Returns (world, cx, cz).
fn raid_world() -> (World, u16, u16) {
    let mut w = World::new(SEED);
    w.gather = GatherContent::probe_fixture();
    w.build = BuildContent::probe_fixture();
    // Tall hp, written before placement copies it onto the records: the
    // probe rows die outright to one satchel, and a removed piece has no
    // hp left to read the falloff arithmetic off.
    w.build.pieces[0].hp = 1000;
    w.build.pieces[1].hp = 1000;
    w.deploy = DeployContent::probe_fixture();
    let mut cc = CombatContent::probe_fixture();
    cc.throw[SATCHEL as usize] = sim_core::combat::ThrowDef {
        damage: 475,
        structure: 125,
        fuse_ticks: 60,
        reach_cm: 200,
        blast_cm: 300,
        dud_pct: 0,
    };
    w.combat = cc;

    let (cx, cz) = buildable_cell(SEED);
    let (x, z) = cell_center(cx, cz);
    w.dev_spawn = Some((x, z));
    w.tick(&[Command::Join { id: RAIDER }]);
    w.tick(&[Command::Join { id: BYSTANDER }]);
    w.players[0].body = Body::at(SEED, hv(SEED), x, z);
    // The bystander starts far outside every blast in this file.
    w.players[1].body = Body::at(SEED, hv(SEED), x + 60.0, z);

    w.players[0].inv[0] = ItemStack {
        item: 0,
        count: 20,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[1] = ItemStack {
        item: SATCHEL,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::Place {
        id: RAIDER,
        row: 0,
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
        freehand: false,
        plate: 0,
    }]);
    w.tick(&[Command::Place {
        id: RAIDER,
        row: 1,
        cx,
        cz,
        level: 0,
        loc: LOC_EDGE_XLO,
        freehand: false,
        plate: 0,
    }]);
    assert_eq!(w.pieces.len(), 2, "foundation + wall");
    (w, cx, cz)
}

fn piece_hp(w: &World, cx: u16, cz: u16, level: u8, loc: u8) -> Option<u16> {
    w.pieces
        .entries()
        .iter()
        .find(|p| p.cx == cx && p.cz == cz && p.level == level && p.loc == loc)
        .map(|p| p.hp)
}

/// Plant on the wall with slot 1 selected (the satchel). The raider must
/// be in build reach when this runs; reposition AFTER planting.
fn plant(w: &mut World, cx: u16, cz: u16, loc: u8) {
    // Select the satchel: hotbar sel 1 rides the input frame.
    w.tick(&[Command::Input {
        id: RAIDER,
        frame: sim_core::input::InputFrame {
            seq: 900,
            sel: 1,
            ..sim_core::input::InputFrame::default()
        },
        favour: 0,
    }]);
    w.tick(&[Command::Throw {
        id: RAIDER,
        deploy: false,
        cx,
        cz,
        level: 0,
        loc,
    }]);
    assert_eq!(w.charges.len(), 1, "the plant must take");
}

/// Run the fuse out plus a tick.
fn wait_out(w: &mut World) {
    for _ in 0..62 {
        w.tick(&[]);
    }
    assert_eq!(w.charges.len(), 0, "the fuse must have run out");
}

/// A detonation announces itself once, as a blast impact at the charge
/// (wire v77), before the damage it does — every client in range draws the
/// fireball and the scorch off this one fact.
#[test]
fn a_detonation_is_one_blast_impact_at_the_charge() {
    let (mut w, cx, cz) = raid_world();
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    w.players[0].body = Body::at(
        SEED,
        hv(SEED),
        cell_center(cx, cz).0 + 20.0,
        cell_center(cx, cz).1,
    );
    let mut blasts = Vec::new();
    for _ in 0..62 {
        w.tick(&[]);
        for e in w.events.entries() {
            if e.code == sim_core::world::EV_IMPACT {
                let (_, kind, qx) = sim_core::world::impact_parts(e.a);
                if kind == sim_core::ranged::IMPACT_BLAST {
                    blasts.push(qx);
                }
            }
        }
    }
    assert_eq!(w.charges.len(), 0, "the fuse must have run out");
    assert_eq!(blasts.len(), 1, "one charge, one blast");
    let x = blasts[0] as f32 * sim_core::movement::POS_XZ_Q;
    let wall_x = cx as f32 * sim_core::build::BUILD_CELL_M;
    let d = x - wall_x;
    assert!(
        d * d < 1.6 * 1.6,
        "the blast is at the charge: {x} vs {wall_x}"
    );
}

/// The planted wall takes the full structure number — the falloff's zero
/// point is the anchor, so anchor 1's `piece hp ÷ structure` arithmetic
/// is exactly what it was before the blast existed. The foundation one
/// half-cell away takes a falloff share: hurt, less than the wall.
#[test]
fn the_planted_wall_takes_full_structure_and_the_floor_a_share() {
    let (mut w, cx, cz) = raid_world();
    let wall_before = piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO).unwrap();
    let floor_before = piece_hp(&w, cx, cz, 0, LOC_PLANE).unwrap();
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    // The raider steps away during the fuse, so the body numbers stay out
    // of this test — which is also the verb working as designed.
    w.players[0].body = Body::at(
        SEED,
        hv(SEED),
        cell_center(cx, cz).0 + 20.0,
        cell_center(cx, cz).1,
    );
    wait_out(&mut w);

    let wall_after = piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO).unwrap();
    let floor_after = piece_hp(&w, cx, cz, 0, LOC_PLANE).unwrap();
    assert_eq!(
        wall_before - wall_after,
        125,
        "the planted wall takes the whole structure number"
    );
    let floor_hit = floor_before - floor_after;
    assert!(
        floor_hit > 0 && floor_hit < 125,
        "the floor a half-cell away takes a falloff share, took {floor_hit}"
    );
}

/// A body standing at the wall dies to the blast, the cause is the
/// charge's, the killer is the planter, and the planter standing there
/// too is not spared — both corpses, one bomb.
#[test]
fn the_blast_kills_at_the_epicentre_and_spares_nobody() {
    let (mut w, cx, cz) = raid_world();
    let (x, z) = cell_center(cx, cz);
    // The bystander stands at the wall; the raider plants and then stays
    // close enough to die too (both inside the lethal ~2.4 m of a
    // 475-damage 3 m blast).
    w.players[1].body = Body::at(SEED, hv(SEED), x - 1.4, z);
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    w.players[0].body = Body::at(SEED, hv(SEED), x - 1.0, z + 0.5);
    wait_out(&mut w);

    assert!(w.players[1].dead, "the bystander at the wall dies");
    assert_eq!(w.players[1].death_cause, DEATH_BY_CHARGE);
    assert_eq!(
        w.players[1].death_by, w.players[0].id,
        "the killer is the planter"
    );
    assert!(
        w.players[0].dead,
        "the planter is not spared from their own bomb"
    );
    assert_eq!(w.players[0].death_cause, DEATH_BY_CHARGE);
    assert_eq!(
        w.players[0].death_by, w.players[0].id,
        "a self-kill names the self — the death screen's sentence needs it"
    );
}

/// A body near the blast's edge is hurt, not killed: the falloff reaches
/// zero at the radius, so standing at 2.9 m of a 3 m blast costs a
/// scratch and standing outside costs nothing.
#[test]
fn the_edge_of_the_blast_scratches() {
    let (mut w, cx, cz) = raid_world();
    let (x, z) = cell_center(cx, cz);
    let wall_x = cx as f32 * BUILD_CELL_M;
    // 2.9 m from the wall's anchor (the edge's midpoint), planar.
    w.players[1].body = Body::at(SEED, hv(SEED), wall_x + 2.9, z);
    let full = w.players[1].hp;
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);
    wait_out(&mut w);
    assert!(
        !w.players[1].dead,
        "2.9 m of a 3 m blast must not kill a full body"
    );
    assert!(
        w.players[1].hp < full,
        "2.9 m of a 3 m blast must not be free either"
    );
}

/// A save written mid-fuse round-trips the blast's two copied-at-plant
/// numbers — the fields WORLD_SAVE_FORMAT 4 exists for. The loaded world
/// detonates with the same damage the saved one would have.
#[test]
fn a_fuse_survives_a_save_and_still_blasts() {
    let (mut w, cx, cz) = raid_world();
    let (x, z) = cell_center(cx, cz);
    w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);
    w.tick(&[Command::Input {
        id: RAIDER,
        frame: sim_core::input::InputFrame {
            seq: 900,
            sel: 1,
            ..sim_core::input::InputFrame::default()
        },
        favour: 0,
    }]);
    // Plant from in reach, then step away before the save.
    w.players[0].body = Body::at(SEED, hv(SEED), x - 1.0, z);
    w.tick(&[Command::Throw {
        id: RAIDER,
        deploy: false,
        cx,
        cz,
        level: 0,
        loc: LOC_EDGE_XLO,
    }]);
    assert_eq!(w.charges.len(), 1);
    let rec = w.charges.entries()[0];
    assert_eq!((rec.damage, rec.blast_cm), (475, 300), "copied at plant");
    w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);

    let mut buf = vec![0u8; WORLD_SAVE_MAX_BYTES];
    let n = w.save_world(&mut buf).expect("save mid-fuse");
    let mut w2 = World::new(SEED);
    w2.gather = GatherContent::probe_fixture();
    w2.build = BuildContent::probe_fixture();
    w2.deploy = DeployContent::probe_fixture();
    w2.combat = w.combat;
    w2.load(&buf[..n]).expect("load mid-fuse");
    let rec2 = w2.charges.entries()[0];
    assert_eq!(
        (rec2.damage, rec2.blast_cm, rec2.fires_at),
        (rec.damage, rec.blast_cm, rec.fires_at),
        "format 4 carries the blast whole"
    );
    let wall_before = piece_hp(&w2, cx, cz, 0, LOC_EDGE_XLO).unwrap();
    for _ in 0..70 {
        w2.tick(&[]);
    }
    let wall_after = piece_hp(&w2, cx, cz, 0, LOC_EDGE_XLO).unwrap();
    assert_eq!(
        wall_before - wall_after,
        125,
        "the loaded fuse detonates with the saved numbers"
    );
}

/// A satchel hurts animals the way an arrow does: the pig beside the wall
/// takes the blast, and the planter gets the hitmarker (`mob::hurt_slot`).
#[test]
fn the_blast_hurts_an_animal_beside_it() {
    use sim_core::limits::MAX_MOBS;
    use sim_core::mob::{self, MobContent, MOB_PIG};
    use sim_core::world::EV_HIT;

    let (mut w, cx, cz) = raid_world();
    w.mob = MobContent::probe_fixture();
    w.tick(&[]);
    let pig = (0..MAX_MOBS)
        .find(|&s| mob::kind_of(s) == MOB_PIG && w.mobs.m[s].alive)
        .expect("a live pig");
    for (i, m) in w.mobs.m.iter_mut().enumerate() {
        if i != pig {
            m.alive = false;
        }
    }
    let (x, z) = cell_center(cx, cz);
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    // The raider steps well clear, so the hitmarker has somebody to reach.
    w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);
    let full = w.mobs.m[pig].hp;
    let mut marked = false;
    for _ in 0..80 {
        if w.charges.is_empty() {
            break;
        }
        // Held at the wall every tick: a pig wanders, and this is about the
        // blast, not about whether it stayed put for two seconds.
        let m = &mut w.mobs.m[pig];
        m.body = Body::at(SEED, hv(SEED), x - 1.4, z);
        m.path.clear();
        w.tick(&[]);
        marked |= w
            .events
            .entries()
            .iter()
            .any(|e| e.code == EV_HIT && e.a == w.players[0].id && e.b == mob::mob_id(pig));
    }
    assert_eq!(w.charges.len(), 0, "the fuse must have run out");
    let m = &w.mobs.m[pig];
    assert!(!m.alive || m.hp < full, "the pig took the blast");
    assert!(marked, "and the planter got the hitmarker an arrow would");
}

/// A dud goes out instead of blowing: no blast, the wall untouched, and the
/// satchel lies at the wall to be picked up and planted again — counted, so
/// the raid's satchel cost is the same and only its time is not.
#[test]
fn a_dud_drops_the_satchel_at_the_wall() {
    let (mut w, cx, cz) = raid_world();
    w.combat.throw[SATCHEL as usize].dud_pct = 100;
    w.backpack = sim_core::backpack::BackpackContent::probe_fixture();
    let before = piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO);
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    let mut blasts = 0;
    for _ in 0..62 {
        w.tick(&[]);
        for e in w.events.entries() {
            if e.code == sim_core::world::EV_IMPACT
                && sim_core::world::impact_parts(e.a).1 == sim_core::ranged::IMPACT_BLAST
            {
                blasts += 1;
            }
        }
    }
    assert_eq!(w.charges.len(), 0, "the fuse ran out");
    assert_eq!(blasts, 0, "a dud does not blow");
    assert_eq!(
        piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO),
        before,
        "the wall is untouched"
    );
    let dropped: Vec<_> = w
        .ground_items
        .entries()
        .iter()
        .filter(|g| g.stack.item == SATCHEL)
        .collect();
    assert_eq!(dropped.len(), 1, "the satchel fell");
    assert_eq!(dropped[0].stack.count, 1);
    let wall_x = cx as f32 * sim_core::build::BUILD_CELL_M;
    let x = dropped[0].qx as f32 * sim_core::movement::POS_XZ_Q;
    let d = x - wall_x;
    assert!(d * d < 1.6 * 1.6, "it lies at the wall: {x} vs {wall_x}");

    // The same charge with the chance at zero blows, as every test above.
    let (mut w, cx, cz) = raid_world();
    plant(&mut w, cx, cz, LOC_EDGE_XLO);
    wait_out(&mut w);
    assert!(
        piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO) < before,
        "no dud: the wall took it"
    );
}

const LAUNCHER: u16 = 30;
const ROCKET: u16 = 31;

/// The launcher in the raider's slot 2 and two rockets in slot 3.
fn arm_launcher(w: &mut World) {
    use sim_core::combat::{AmmoDef, Gun, RangedDef, RoundBlast, NO_MAG};
    w.combat.ranged[LAUNCHER as usize] = RangedDef {
        damage: 60,
        ammo: [ROCKET, NO_ITEM16, NO_ITEM16, NO_ITEM16],
        rate_ticks: 180,
        rate_sub: 0,
        hitscan: false,
        range_mm: 0,
        structure: 1,
        head_pct: 150,
        limb_pct: 50,
        magazine: 0,
        reload_ticks: 0,
        mag_slot: NO_MAG,
        draw_ticks: 0,
        gun: Gun::NONE,
    };
    w.combat.ammo[ROCKET as usize] = AmmoDef {
        speed_mmpt: 1000,
        drop_mmpt2: 2,
        damage_pct: 100,
        fire_ticks: [0; 2],
        blast: RoundBlast {
            blast_cm: 300,
            damage: 275,
            structure: 125,
        },
        ..Default::default()
    };
    w.players[0].inv[2] = ItemStack {
        item: LAUNCHER,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].inv[3] = ItemStack {
        item: ROCKET,
        count: 2,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
}

/// **A rocket opens the wall it strikes** (guns v1): fired from a launcher,
/// it flies as an arrow does, and where it stops on a wall it blows up —
/// one blast impact, and the struck wall takes the round's whole structure
/// however far its anchor is from the face the rocket met (plus the direct
/// hit's chip).
#[test]
fn a_rocket_takes_its_whole_structure_off_the_wall_it_strikes() {
    let (mut w, cx, cz) = raid_world();
    arm_launcher(&mut w);
    let before = piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO).unwrap();
    // Eight metres out on the wall's low side, facing it (+X), the rocket
    // and the launcher in hand.
    let (x, z) = cell_center(cx, cz);
    let wall_x = cx as f32 * BUILD_CELL_M;
    w.players[0].body = Body::at(SEED, hv(SEED), wall_x - 8.0, z);
    let _ = x;
    // Level, at eye height: the wall stands three metres over its floor.
    let pitch = 128u8;
    let mut blasts = 0;
    for t in 0..60u16 {
        w.tick(&[Command::Input {
            id: RAIDER,
            frame: sim_core::input::InputFrame {
                seq: 1000 + t,
                sel: 2,
                yaw: 16_384,
                pitch,
                buttons: if t < 3 {
                    sim_core::input::BTN_PRIMARY
                } else {
                    0
                },
                ..sim_core::input::InputFrame::default()
            },
            favour: 0,
        }]);
        blasts += w
            .events
            .entries()
            .iter()
            .filter(|e| {
                e.code == sim_core::world::EV_IMPACT
                    && sim_core::world::impact_parts(e.a).1 == sim_core::ranged::IMPACT_BLAST
            })
            .count();
    }
    assert_eq!(w.players[0].inv[3].count, 1, "one rocket left the launcher");
    assert_eq!(blasts, 1, "one rocket, one blast");
    let after = piece_hp(&w, cx, cz, 0, LOC_EDGE_XLO).unwrap_or(0);
    let took = before - after;
    assert!(
        (125..=130).contains(&took),
        "the struck wall takes the rocket's 125 and the direct hit's chip: took {took}"
    );
}

/// A floor hit by a rocket takes its whole structure whatever lies there: a
/// bag takes the blast's share and saves the floor nothing.
#[test]
fn a_bag_on_a_floor_does_not_take_the_rocket_for_it() {
    let took = |bag: bool| {
        let (mut w, cx, cz) = raid_world();
        arm_launcher(&mut w);
        if bag {
            w.deploy.defs[3].placement = sim_core::deploy::PLACE_ANY;
            w.deploy.defs[3].hp = 1000;
            w.players[0].inv[4] = ItemStack {
                item: 5,
                count: 1,
                ..ItemStack::EMPTY
            };
            w.tick(&[Command::PlaceDeploy {
                id: RAIDER,
                row: 3,
                cx,
                cz,
                level: 0,
                loc: LOC_PLANE,
                pose: sim_core::footprint::Pose::CENTRE,
            }]);
            assert_eq!(w.deploys.len(), 1, "the bag did not place");
        }
        let before = piece_hp(&w, cx, cz, 0, LOC_PLANE).unwrap();
        for t in 0..60u16 {
            w.tick(&[Command::Input {
                id: RAIDER,
                frame: sim_core::input::InputFrame {
                    seq: 1000 + t,
                    sel: 2,
                    yaw: 16_384,
                    pitch: 0,
                    buttons: if t < 3 {
                        sim_core::input::BTN_PRIMARY
                    } else {
                        0
                    },
                    ..sim_core::input::InputFrame::default()
                },
                favour: 0,
            }]);
        }
        if bag {
            let hp = w.deploys.entries()[0].hp;
            assert!(hp < 1000, "the bag took none of it");
        }
        before - piece_hp(&w, cx, cz, 0, LOC_PLANE).unwrap_or(0)
    };
    for bag in [false, true] {
        let took = took(bag);
        assert!((125..=130).contains(&took), "bag {bag}: took {took}");
    }
}

const NO_ITEM16: u16 = sim_core::gather::NO_ITEM;

/// A satchel planted on a wall the grid cannot name (freeform W2) — on a
/// triangle's side, named by its spelled id — blows at that wall's middle
/// and takes the wall's whole structure number; the triangle under it takes
/// the falloff's share.
#[test]
fn a_satchel_on_a_triangles_wall_blows_where_the_wall_is() {
    use sim_core::build::{spell_id, PieceDef, SHAPE_TRI_FOUNDATION};
    use sim_core::sock::{beside, PieceAddr};
    let (mut w, cx, cz) = raid_world();
    // A triangle row beside the probe table's, as tall as its foundation.
    let tri_row = w.build.piece_count;
    w.build.pieces[tri_row as usize] = PieceDef {
        shape: SHAPE_TRI_FOUNDATION,
        ..w.build.pieces[0]
    };
    w.build.piece_count += 1;
    // A triangle on the foundation's side nearest +x, and a wall on its
    // outer side: footprints only the lattice names.
    let core = *w
        .pieces
        .entries()
        .iter()
        .find(|r| r.loc == LOC_PLANE)
        .unwrap();
    let frame = *w.pieces.frame(core.bld).unwrap();
    let (sides, n) = core.sock.sides();
    let east = *sides[..n]
        .iter()
        .max_by(|a, b| frame.to_world(a.at).0.total_cmp(&frame.to_world(b.at).0))
        .unwrap();
    let (_, tri) = beside(&east, -east.side_of(core.sock.at));
    w.tick(&[Command::PlaceAt {
        id: RAIDER,
        row: tri_row,
        bld: core.bld,
        level: 0,
        sock: tri,
    }]);
    let t = *w
        .pieces
        .entries()
        .iter()
        .find(|r| r.sock == tri)
        .expect("the triangle");
    assert!(!t.on_grid());
    let (ts, k) = tri.sides();
    let outer = *ts[..k].iter().find(|e| **e != east).expect("an outer side");
    let free = |w: &World| {
        w.pieces
            .find_addr(&PieceAddr {
                bld: core.bld,
                level: 0,
                sock: outer,
            })
            .is_none()
    };
    assert!(free(&w));
    w.tick(&[Command::PlaceAt {
        id: RAIDER,
        row: 1,
        bld: core.bld,
        level: 0,
        sock: outer,
    }]);
    let wall = *w
        .pieces
        .entries()
        .iter()
        .find(|r| r.sock == outer)
        .expect("the wall");
    let (wx, wz, _, wloc) = spell_id(wall.id);
    // Within a satchel's reach of the wall's middle, on the triangle.
    let (mx, mz) = frame.to_world(outer.at);
    let (tx, tz) = frame.to_world(tri.at);
    w.players[0].body = Body::at(SEED, hv(SEED), (mx + tx) * 0.5, (mz + tz) * 0.5);
    plant(&mut w, wx, wz, wloc);
    let (x, z) = cell_center(cx, cz);
    w.players[0].body = Body::at(SEED, hv(SEED), x + 30.0, z);
    wait_out(&mut w);
    let after = w.pieces.find(wx, wz, 0, wloc).map(|r| r.hp);
    assert_eq!(
        after,
        Some(wall.hp - 125),
        "the wall takes the whole structure number"
    );
    let tri_after = w.pieces.entries()[w.pieces.find_id(t.id).unwrap()].hp;
    assert!(tri_after < t.hp, "the triangle under it takes a share");
    assert!(t.hp - tri_after < 125, "and only a share");
}

/// **A charge is planted on what the raider can see.** Planar reach alone let
/// a raider at the outer wall plant on the wall behind it (and the cupboard
/// or box inside): a room with walls at both low-x and high-x, a raider a
/// metre outside the low-x wall. The far wall is refused from outside and
/// moves nothing; the near wall takes the plant; the far wall takes one from
/// inside the room.
#[test]
fn a_charge_is_not_planted_through_a_wall() {
    let (mut w, cx, cz) = raid_world();
    w.combat.throw[SATCHEL as usize].reach_cm = 500;
    w.tick(&[Command::Place {
        id: RAIDER,
        row: 1,
        cx: cx + 1,
        cz,
        level: 0,
        loc: LOC_EDGE_XLO,
        freehand: false,
        plate: 0,
    }]);
    assert_eq!(w.pieces.len(), 3, "foundation + two walls");
    let (x, z) = cell_center(cx, cz);
    let inside = Body::at(SEED, hv(SEED), x, z);
    let outside = Body::at(SEED, hv(SEED), cx as f32 * BUILD_CELL_M - 1.0, z);
    w.tick(&[Command::Input {
        id: RAIDER,
        frame: sim_core::input::InputFrame {
            seq: 900,
            sel: 1,
            ..sim_core::input::InputFrame::default()
        },
        favour: 0,
    }]);
    let throw = |w: &mut World, at: Body, wall_cx: u16| -> bool {
        w.players[0].body = at;
        let before = w.charges.len();
        w.tick(&[Command::Throw {
            id: RAIDER,
            deploy: false,
            cx: wall_cx,
            cz,
            level: 0,
            loc: LOC_EDGE_XLO,
        }]);
        w.charges.len() > before
    };
    assert!(
        !throw(&mut w, outside, cx + 1),
        "planted through the near wall"
    );
    assert!(
        throw(&mut w, outside, cx),
        "the near wall is in plain sight"
    );
    assert!(
        throw(&mut w, inside, cx + 1),
        "and the far wall from inside"
    );
}

/// A body behind a wall the blast does not stand on is shielded by it —
/// radius damage wants a clear line, the reference's rule. The control is
/// the same body at the same spot with the wall not built: hurt.
#[test]
fn a_wall_between_shields_a_body_from_the_blast() {
    use sim_core::build::LOC_EDGE_ZLO;
    let hurt = |shield: bool| {
        let (mut w, cx, cz) = raid_world();
        if shield {
            w.tick(&[Command::Place {
                id: RAIDER,
                row: 1,
                cx,
                cz,
                level: 0,
                loc: LOC_EDGE_ZLO,
                freehand: false,
                plate: 0,
            }]);
            assert_eq!(w.pieces.len(), 3, "foundation + two walls");
        }
        let (x0, z0) = (cx as f32 * BUILD_CELL_M, cz as f32 * BUILD_CELL_M);
        // Outside the low-z edge, ~2.2 m from the planted wall's middle.
        w.players[1].body = Body::at(SEED, hv(SEED), x0 + 0.5, z0 - 0.6);
        let full = w.players[1].hp;
        plant(&mut w, cx, cz, LOC_EDGE_XLO);
        let (x, z) = cell_center(cx, cz);
        w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);
        wait_out(&mut w);
        full - w.players[1].hp
    };
    assert!(hurt(false) > 0, "in the open, the blast reaches the body");
    assert_eq!(hurt(true), 0, "behind the wall, it does not");
}

/// A wall that is not the charge's own shields a deployable behind it, as
/// it shields a body (`a_wall_between_shields_a_body_from_the_blast`): the
/// reference's Nov 2026 "splash through walls" fix. A workbench in the next
/// cell south, in the corner nearest the planted wall, sits ~2.4 m from the
/// charge — inside the blast — and only the low-z wall stands between.
#[test]
fn a_wall_between_shields_a_deployable_from_the_blast() {
    use sim_core::build::LOC_EDGE_ZLO;
    const WORKBENCH_ROW: u16 = 1;
    const WORKBENCH_ITEM: u16 = 3;
    let hit = |shield: bool| {
        let (mut w, cx, cz) = raid_world();
        w.players[0].inv[2] = ItemStack {
            item: WORKBENCH_ITEM,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        w.tick(&[Command::Place {
            id: RAIDER,
            row: 0,
            cx,
            cz: cz - 1,
            level: 0,
            loc: LOC_PLANE,
            freehand: false,
            plate: 0,
        }]);
        assert_eq!(w.pieces.len(), 3, "the second foundation must take");
        if shield {
            w.tick(&[Command::Place {
                id: RAIDER,
                row: 1,
                cx,
                cz,
                level: 0,
                loc: LOC_EDGE_ZLO,
                freehand: false,
                plate: 0,
            }]);
            assert_eq!(w.pieces.len(), 4, "two foundations + two walls");
        }
        // Place it from the south cell's far side: the low-z wall, when it
        // stands, would hide the spot from the north cell.
        let (sx, sz) = cell_center(cx, cz - 1);
        w.players[0].body = Body::at(SEED, hv(SEED), sx + 0.8, sz - 0.8);
        w.tick(&[Command::PlaceDeploy {
            id: RAIDER,
            row: WORKBENCH_ROW,
            cx,
            cz: cz - 1,
            level: 0,
            loc: LOC_PLANE,
            pose: sim_core::footprint::Pose {
                ox: -26,
                oz: 77,
                yaw: 0,
            },
        }]);
        let why: Vec<_> = w
            .events
            .entries()
            .iter()
            .filter(|e| e.code == sim_core::world::EV_DEPLOY_REFUSED)
            .map(|e| e.b)
            .collect();
        assert_eq!(w.deploys.len(), 1, "the workbench must take: {why:?}");
        let before = w.deploys.entries()[0].hp;
        let (x, z) = cell_center(cx, cz);
        w.players[0].body = Body::at(SEED, hv(SEED), x, z);
        plant(&mut w, cx, cz, LOC_EDGE_XLO);
        w.players[0].body = Body::at(SEED, hv(SEED), x + 20.0, z);
        wait_out(&mut w);
        before - w.deploys.entries().first().map_or(0, |d| d.hp)
    };
    assert!(
        hit(false) > 0,
        "in the open, the blast reaches the workbench"
    );
    assert_eq!(hit(true), 0, "behind the wall, it does not");
}
