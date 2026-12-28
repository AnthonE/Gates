//! The animal brain (`brain.rs`): the behaviours the reference's AI has and
//! the old one-timer animal did not — the crouch blind spot, the pack that
//! answers one wolf, the cap on how many close in at once, and the torch.
//!
//! Numbers come from `MobContent::probe_fixture`; positions are set, not
//! walked to, and every assertion reads sim state.

use sim_core::brain::{AiState, NO_TARGET};
use sim_core::combat::CombatContent;
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::input::{InputFrame, BTN_CROUCH, BTN_LIGHT, BTN_SPRINT};
use sim_core::limits::{MAX_MOBS, MOB_THINK_TICKS};
use sim_core::mob::{self, MobContent, MOB_PIG, MOB_STAG, MOB_WOLF};
use sim_core::movement::{Body, POS_XZ_Q};
use sim_core::nav::yaw_toward;
use sim_core::world::{Command, World};

/// `tests/mob.rs`'s memo, for its reason: `terrain::haven` is thousands of
/// height taps and a pure function of the seed.
fn hv(seed: u64) -> &'static sim_core::terrain::Haven {
    use std::cell::RefCell;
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

const SEED: u64 = 11;

/// A joined player and a world holding only the named roster slots, each
/// stood at an offset (metres, planar) from the player, homed there (so the
/// leash does not walk it off before it has had a chance to sense), and
/// calmed: no route, no timer.
fn world_with(animals: &[(usize, f32, f32)]) -> World {
    world_at(None, animals)
}

/// `world_with`, with the player joined at `spawn` rather than on the beach.
fn world_at(spawn: Option<(f32, f32)>, animals: &[(usize, f32, f32)]) -> World {
    world_in(MobContent::probe_fixture(), spawn, animals)
}

/// `world_at` on a given species table.
fn world_in(mc: MobContent, spawn: Option<(f32, f32)>, animals: &[(usize, f32, f32)]) -> World {
    let mut w = World::new(SEED);
    // Clear skies held: these measure notice ranges, and the weather
    // schedule would otherwise put fog on some test tick (weather v0).
    w.env = sim_core::weather::Env::CLEAR;
    w.combat = CombatContent::probe_fixture();
    w.mob = mc;
    w.gather = GatherContent::probe_fixture();
    w.dev_spawn = Some(spawn.unwrap_or_else(|| w.spawn_pos(1)));
    w.tick(&[Command::Join { id: 1 }]);
    let keep: Vec<usize> = animals.iter().map(|a| a.0).collect();
    for (i, m) in w.mobs.m.iter_mut().enumerate() {
        if !keep.contains(&i) {
            m.alive = false;
        }
    }
    let b = w.players[0].body;
    let (px, pz) = (b.qx as f32 * POS_XZ_Q, b.qz as f32 * POS_XZ_Q);
    for &(slot, dx, dz) in animals {
        assert!(w.mobs.m[slot].alive, "slot {slot} is not a live animal");
        let m = &mut w.mobs.m[slot];
        m.body = Body::at(SEED, hv(SEED), px + dx, pz + dz);
        m.home_qx = m.body.qx;
        m.home_qz = m.body.qz;
        m.path.clear();
        m.state = AiState::Idle;
        m.state_until = u64::MAX;
        m.gait = 0;
        m.last_qx = m.body.qx;
        m.last_qz = m.body.qz;
    }
    w
}

/// Point a slot's head (and the heading it wants) at or away from the
/// player.
fn face(w: &mut World, slot: usize, toward: bool) {
    let (m, p) = (w.mobs.m[slot].body, w.players[0].body);
    let (dx, dz) = ((p.qx - m.qx) as f32, (p.qz - m.qz) as f32);
    let yaw = if toward {
        yaw_toward(dx, dz, 0)
    } else {
        yaw_toward(-dx, -dz, 0)
    };
    w.mobs.m[slot].yaw = yaw;
    w.mobs.m[slot].want_yaw = yaw;
}

/// Tick with the player holding `buttons` and never moving.
fn hold(w: &mut World, buttons: u8, ticks: u32, mut each: impl FnMut(&World)) {
    for seq in 0..ticks {
        let frame = InputFrame {
            seq: seq as u16,
            buttons,
            sel: 0,
            ..InputFrame::default()
        };
        w.tick(&[Command::Input {
            id: 1,
            frame,
            favour: 0,
        }]);
        each(w);
    }
}

fn first(w: &World, kind: u8) -> usize {
    w.mobs
        .m
        .iter()
        .position(|m| m.alive && m.kind == kind)
        .expect("a live animal of that kind")
}

/// Three free wolves of the first pack: guards take the first
/// `SITE_GUARDS` predator slots, and the next `PACK_SIZES[0]` den together.
fn free_pack() -> [usize; 3] {
    let leader = (0..MAX_MOBS)
        .find(|&s| mob::pack_leader_of(s) == Some(s))
        .expect("a free wolf leads a pack");
    let mates: Vec<usize> = (0..MAX_MOBS)
        .filter(|&s| mob::pack_leader_of(s) == Some(leader))
        .collect();
    assert_eq!(mates.len(), mob::PACK_SIZES[0], "the first pack is whole");
    [mates[0], mates[1], mates[2]]
}

/// **The blind spot.** A crouched player five metres behind a pig is not
/// noticed; the same player in front of it is, and so is a player standing
/// up behind it. The first is the reference's `IgnoreNonVisionSneakers` —
/// the one way to get a swing in on a boar before it turns.
#[test]
fn a_crouched_player_behind_a_pig_is_not_noticed() {
    let probe = |toward: bool, buttons: u8| -> bool {
        let slot = {
            let w = World::new(SEED);
            let mut w2 = w;
            w2.mob = MobContent::probe_fixture();
            w2.tick(&[]);
            first(&w2, MOB_PIG)
        };
        let mut w = world_with(&[(slot, 5.0, 0.0)]);
        face(&mut w, slot, toward);
        hold(&mut w, buttons, MOB_THINK_TICKS as u32 + 1, |_| {});
        w.mobs.m[slot].roused_until > 0
    };
    assert!(
        !probe(false, BTN_CROUCH),
        "a pig noticed a crouched player in its blind spot"
    );
    assert!(
        probe(true, BTN_CROUCH),
        "a pig looking at a crouched player five metres off did not see them"
    );
    assert!(
        probe(false, 0),
        "a pig did not hear a player standing up behind it"
    );
}

/// **The pack answers.** One wolf of a pack notices the player; its
/// pack-mate 45 m from the player — outside its own 30 m senses, inside the
/// 40 m call — takes the same target. With the call disarmed in content the
/// same mate never does.
#[test]
fn a_wolf_outside_its_own_senses_answers_its_pack() {
    let [a, b, _] = free_pack();
    for (armed, joins) in [(true, true), (false, false)] {
        let mut w = world_with(&[(a, 10.0, 0.0), (b, 45.0, 0.0)]);
        if !armed {
            w.mob.defs[MOB_WOLF as usize].pack_cm = 0;
        }
        hold(&mut w, 0, 2 * MOB_THINK_TICKS as u32 + 1, |_| {});
        assert_ne!(
            w.mobs.m[a].target, NO_TARGET,
            "the near wolf noticed nobody"
        );
        let got = w.mobs.m[b].target == 0 && w.mobs.m[b].roused_until > w.tick;
        assert_eq!(
            got, joins,
            "pack call armed={armed}: the far wolf's target is {} (roused until {})",
            w.mobs.m[b].target, w.mobs.m[b].roused_until
        );
    }
}

/// **They take turns.** Three wolves round one player: never more than
/// the wolf row's `pack_biters` are biting at once, and the one left over
/// circles.
#[test]
fn no_more_than_two_wolves_bite_one_player_at_once() {
    let pack = free_pack();
    let mut w = world_with(&[
        (pack[0], 3.0, 0.0),
        (pack[1], -3.0, 0.0),
        (pack[2], 0.0, 3.0),
    ]);
    let mut most = 0;
    let mut circled = false;
    hold(&mut w, 0, 8 * MOB_THINK_TICKS as u32, |w| {
        let biting = pack
            .iter()
            .filter(|&&s| w.mobs.m[s].state == AiState::Attack && w.mobs.m[s].target == 0)
            .count();
        most = most.max(biting);
        circled |= pack.iter().any(|&s| w.mobs.m[s].state == AiState::Orbit);
    });
    assert!(most >= 1, "nobody ever bit");
    assert!(
        most <= w.mob.def(MOB_WOLF).pack_biters as usize,
        "{most} wolves were biting one player at once"
    );
    assert!(circled, "the wolf that had to wait never circled");
}

/// **A lit torch holds a wolf off.** Ten seconds five metres from a wolf
/// with a burning torch in hand costs nothing; the same ten seconds with
/// the torch out is a mauling.
#[test]
fn a_lit_torch_keeps_a_wolf_from_biting() {
    let [a, _, _] = free_pack();
    for (buttons, safe) in [(BTN_LIGHT, true), (0, false)] {
        let mut w = world_with(&[(a, 5.0, 0.0)]);
        // The gather fixture's item 0 is its light, full of fuel.
        w.players[0].inv[0] = ItemStack {
            item: 0,
            count: 1,
            cond: 400,
            skin: 0,
            ..ItemStack::EMPTY
        };
        let full = w.players[0].hp;
        let mut circled = false;
        hold(&mut w, buttons, 300, |w| {
            circled |= w.mobs.m[a].state == AiState::Orbit;
        });
        let unhurt = w.players[0].hp == full;
        assert_eq!(
            unhurt,
            safe,
            "torch lit={}: hp {} of {full}",
            buttons != 0,
            w.players[0].hp
        );
        if safe {
            assert!(circled, "a wolf held off by fire should circle it");
        }
    }
}

/// **A flame is seen.** At night a wolf's senses shrink to half (the
/// fixture's 15 m of 30), so a player standing 22 m off in the dark is not
/// noticed — and the same player with a lit torch is, at the day's reach.
/// A crouch hides a body in the dark and does not hide a flame.
#[test]
fn a_wolf_sees_a_torch_at_night_that_it_cannot_see_the_body_of() {
    let [a, _, _] = free_pack();
    let noticed = |buttons: u8| -> bool {
        let mut w = world_with(&[(a, 22.0, 0.0)]);
        // Found off `is_night` itself, `tests/mob.rs`'s way, rather than
        // off day arithmetic repeated here.
        let night = |o: u64| sim_core::world::is_night(w.tick + o);
        w.env.day_offset = (0..sim_core::limits::DAY_TICKS)
            .step_by(600)
            .find(|&o| night(o) && night(o + 600))
            .expect("the cycle must contain a night") as u32;
        face(&mut w, a, true);
        // The gather fixture's item 0 is its light, full of fuel.
        w.players[0].inv[0] = ItemStack {
            item: 0,
            count: 1,
            cond: 400,
            skin: 0,
            ..ItemStack::EMPTY
        };
        hold(&mut w, buttons, MOB_THINK_TICKS as u32 + 1, |_| {});
        w.mobs.m[a].roused_until > 0
    };
    assert!(!noticed(0), "a wolf saw a dark body at 22 m at night");
    assert!(
        !noticed(BTN_CROUCH),
        "a wolf saw a crouched dark body at 22 m at night"
    );
    assert!(noticed(BTN_LIGHT), "a wolf missed a lit torch at 22 m");
    assert!(
        noticed(BTN_LIGHT | BTN_CROUCH),
        "crouching hid the flame from a wolf looking at it"
    );
}

/// Planar distance², cm², from the player to a roster slot.
fn gap2(w: &World, slot: usize) -> i64 {
    let (m, p) = (w.mobs.m[slot].body, w.players[0].body);
    let (dx, dz) = ((m.qx - p.qx) as i64 * 3, (m.qz - p.qz) as i64 * 3);
    dx * dx + dz * dz
}

/// **A gunshot sends a pig running and brings a wolf to look.** Both stand
/// well outside their notice radius (the pig's 12 m, the wolf's 30 m), so
/// neither would ever react to a player standing still there. A shot at the
/// player is heard inside 100 m: the pig bolts away from the spot, and the
/// wolf jogs toward it until it notices the player and the hunt starts.
/// The control is the same stand-off with no shot, and nobody moves toward
/// or away on purpose.
#[test]
fn a_gunshot_sends_a_pig_running_and_brings_a_wolf_to_look() {
    use sim_core::noise::{Noise, Sound};
    let pig = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[]);
        first(&w, MOB_PIG)
    };
    let [wolf, _, _] = free_pack();
    let shoot = |w: &mut World| {
        let p = w.players[0].body;
        let at = w.tick;
        w.noises.push(Noise {
            qx: p.qx,
            qy: p.qy,
            qz: p.qz,
            sound: Sound::Gun,
            at,
        });
    };

    // Staged inland, at a pig's home, with each animal placed along a
    // bearing that is dry land all the way out: the leash sends anything
    // standing on the beach home before it will do anything else, which is
    // a different test.
    let w0 = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        // A home is drawn when its animal hatches, on the first armed tick.
        w.tick(&[]);
        w
    };
    let home = (
        w0.mobs.m[pig].home_qx as f32 * POS_XZ_Q,
        w0.mobs.m[pig].home_qz as f32 * POS_XZ_Q,
    );
    // …and nothing a body is stopped by on the way (a rock, a landmark
    // wall): an animal that walks into one is stuck, which is a different
    // test again.
    let mut scratch = sim_core::occupy::Scratch::live(SEED);
    let mut occ = scratch.occupants();
    let mut inland = |r: f32| -> (f32, f32) {
        (0..16u16)
            .map(|k| sim_core::yaw_dir(k << 12))
            .find(|&(dx, dz)| {
                (1..=r as u32).all(|i| {
                    let (x, z) = (home.0 + dx * i as f32, home.1 + dz * i as f32);
                    let feet = sim_core::terrain::ground(SEED, &w0.haven, x, z);
                    sim_core::terrain::height(SEED, x, z) > sim_core::terrain::BEACH_MAX_H
                        && !occ.blocks(SEED, x, z, feet)
                })
            })
            .map(|(dx, dz)| (dx * r, dz * r))
            .expect("no dry bearing from the pig's home")
    };

    // The pig, shot at and not.
    for shot in [true, false] {
        let (dx, dz) = inland(40.0);
        let mut w = world_at(Some(home), &[(pig, dx, dz)]);
        let before = gap2(&w, pig);
        if shot {
            shoot(&mut w);
        }
        let mut fled = false;
        hold(&mut w, 0, 4 * MOB_THINK_TICKS as u32, |w| {
            fled |= w.mobs.m[pig].state == AiState::Flee;
        });
        assert_eq!(fled, shot, "shot={shot}: the pig's flight");
        if shot {
            assert!(
                gap2(&w, pig) > before,
                "a pig that heard the shot did not open distance from it"
            );
        }
    }

    // The wolf, shot near and not.
    for shot in [true, false] {
        let (dx, dz) = inland(55.0);
        let mut w = world_at(Some(home), &[(wolf, dx, dz)]);
        if shot {
            shoot(&mut w);
        }
        let mut looked = false;
        let mut hunted = false;
        hold(&mut w, 0, 20 * MOB_THINK_TICKS as u32, |w| {
            looked |= w.mobs.m[wolf].state == AiState::MoveTowards;
            hunted |= w.mobs.m[wolf].target == 0 && w.mobs.m[wolf].roused_until > w.tick;
        });
        assert_eq!(looked, shot, "shot={shot}: the wolf going to look");
        assert_eq!(hunted, shot, "shot={shot}: the look turning into a hunt");
    }
}

/// A cell a foundation can go on, and a bearing from its middle over dry
/// ground nothing stands on for `r` metres: where a wolf can be stood off
/// from a base going up and walk in to look. Searched in rings out from the
/// build scan's hint, the one every build suite starts from.
fn build_site(r: f32) -> ((u16, u16), (f32, f32)) {
    use sim_core::build::{foundation_terrain_ok, BUILD_CELL_M};
    let h = hv(SEED);
    let mut scratch = sim_core::occupy::Scratch::live(SEED);
    let mut occ = scratch.occupants();
    let (hx, hz) = sim_core::find::build_hint(SEED, 512, 512);
    for ring in 0..64i32 {
        for dz in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs() != ring && dz.abs() != ring {
                    continue;
                }
                let (cx, cz) = ((hx + dx) as u16, (hz + dz) as u16);
                let at = (
                    (cx as f32 + 0.5) * BUILD_CELL_M,
                    (cz as f32 + 0.5) * BUILD_CELL_M,
                );
                if !foundation_terrain_ok(SEED, h, at.0, at.1) {
                    continue;
                }
                let open = (0..16u16)
                    .map(|k| sim_core::yaw_dir(k << 12))
                    .find(|&(bx, bz)| {
                        (1..=r as u32).all(|i| {
                            let (x, z) = (at.0 + bx * i as f32, at.1 + bz * i as f32);
                            let feet = sim_core::terrain::ground(SEED, h, x, z);
                            sim_core::terrain::height(SEED, x, z) > sim_core::terrain::BEACH_MAX_H
                                && !occ.blocks(SEED, x, z, feet)
                        })
                    });
                if let Some(b) = open {
                    return ((cx, cz), b);
                }
            }
        }
    }
    panic!("no buildable cell with open ground round it");
}

/// Light a work past act II: THE SEVERED GATE is open, and its effect
/// rouses the island — every notice radius at `pct` per cent
/// (`works::KNOB_NOTICE_PCT`, the shipped arc's 150).
fn open_gate(w: &mut World, pct: u16) {
    use sim_core::works::{ArcEffect, WorksContent, KNOB_NOTICE_PCT, WORK_LIT};
    let mut wc = WorksContent::EMPTY;
    wc.count = 1;
    wc.defs[0].act = 3;
    wc.defs[0].floor = 1;
    wc.n_effects = 1;
    wc.effects[0] = ArcEffect {
        unlock: 1,
        knob: KNOB_NOTICE_PCT,
        pct,
    };
    w.works_def = wc;
    w.works.w[0].state = WORK_LIT;
    w.works.refresh(&w.works_def);
    assert!(w.works.gate_open(&w.works_def), "the Gate is not open");
    assert_eq!(w.notice_pct(), pct as u32);
}

/// **A hammer is heard** (`noise.rs`): a foundation going up is a strike at
/// its cell's middle, heard at every species' strike range (the fixture's
/// and the shipped rows' 25 m). The wolf here sees no further than 5 m, so
/// whatever it does it heard. 20 m off it goes to look; 30 m off it hears
/// nothing — until a work past act II is lit and the open Gate rouses the
/// island, and then the same hammer carries half as far again (37.5 m),
/// which is what the counting speaker promises. The control is the wolf at
/// 20 m and nobody building.
#[test]
fn a_wolf_hears_a_base_going_up_and_from_further_once_the_gate_opens() {
    use sim_core::build::{BuildContent, LOC_PLANE};
    use sim_core::movement::quant_xz;
    use sim_core::world::EV_PIECE_PLACED;
    let [wolf, _, _] = free_pack();
    let ((cx, cz), (bx, bz)) = build_site(32.0);
    let at = sim_core::build::anchor(cx, cz, LOC_PLANE);
    let base = (quant_xz(at.0), quant_xz(at.1));
    let mut mc = MobContent::probe_fixture();
    mc.defs[MOB_WOLF as usize].spook_cm = 500;
    mc.defs[MOB_WOLF as usize].night_spook_cm = 500;

    // (heard the base, went to look) for a wolf `r` metres off.
    let run = |r: f32, build: bool, gate: bool| -> (bool, bool) {
        let mut w = world_in(mc, Some(at), &[(wolf, bx * r, bz * r)]);
        w.build = BuildContent::probe_fixture();
        w.players[0].inv[0] = ItemStack {
            item: 0,
            count: 50,
            ..ItemStack::EMPTY
        };
        if gate {
            open_gate(&mut w, 150);
        }
        if build {
            w.tick(&[Command::Place {
                id: 1,
                row: 0,
                cx,
                cz,
                level: 0,
                loc: LOC_PLANE,
                freehand: false,
                plate: 0,
            }]);
            assert!(
                w.events.entries().iter().any(|e| e.code == EV_PIECE_PLACED),
                "the foundation did not go up"
            );
        }
        let (mut heard, mut looked) = (false, false);
        hold(&mut w, 0, 4 * MOB_THINK_TICKS as u32, |w| {
            let m = &w.mobs.m[wolf];
            heard |= (m.poi_qx, m.poi_qz) == base && m.poi_until > w.tick;
            looked |= m.state == AiState::MoveTowards;
        });
        (heard, looked)
    };
    assert_eq!(run(20.0, false, false), (false, false), "nobody built");
    assert_eq!(run(20.0, true, false), (true, true), "20 m off, Gate shut");
    assert_eq!(
        run(30.0, true, false),
        (false, false),
        "30 m off, Gate shut"
    );
    assert_eq!(run(30.0, true, true), (true, true), "30 m off, Gate open");
}

/// **Out of combat, a wound heals** — after a minute unstruck with nobody
/// remembered, and not a tick before. A pig that got away comes back
/// whole, which is the reference's reworked wolf.
#[test]
fn a_wounded_animal_left_alone_heals_after_a_minute() {
    let pig = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[]);
        first(&w, MOB_PIG)
    };
    let mut w = world_with(&[(pig, 100.0, 0.0)]);
    let full = w.mob.def(MOB_PIG).hp;
    w.mobs.m[pig].hp = full / 8;
    hold(&mut w, 0, 1_700, |_| {});
    assert_eq!(
        w.mobs.m[pig].hp,
        full / 8,
        "the pig healed inside its first out-of-combat minute"
    );
    hold(&mut w, 0, 60 * MOB_THINK_TICKS as u32, |_| {});
    assert_eq!(w.mobs.m[pig].hp, full, "the pig never healed back to whole");
}

/// **One howl a hunt.** The pack-mate that found the player howls; the one
/// that answered the call does not howl back, and the finder does not howl
/// again while the hunt runs (`MobDef::howl_ticks`). The events are
/// what reaches clients (`EV_HOWL`), so they are what is counted.
#[test]
fn a_pack_howls_once_when_it_finds_someone() {
    use sim_core::world::EV_HOWL;
    let [a, b, _] = free_pack();
    let mut w = world_with(&[(a, 10.0, 0.0), (b, 45.0, 0.0)]);
    let mut from_a = 0;
    let mut from_b = 0;
    hold(&mut w, 0, 10 * MOB_THINK_TICKS as u32, |w| {
        for e in w.events.entries().iter().filter(|e| e.code == EV_HOWL) {
            if e.a == mob::mob_id(a) {
                from_a += 1;
            } else if e.a == mob::mob_id(b) {
                from_b += 1;
            }
        }
    });
    assert_eq!(
        from_a, 1,
        "the wolf that found the player howled {from_a} times"
    );
    assert_eq!(from_b, 0, "the wolf that answered the call howled too");
    assert_eq!(w.mobs.m[b].target, 0, "the call went unanswered");
}

/// Land one blow from the player on a roster slot, the way a swing that
/// found it does (`mob::strike_slot`), with the combat fixture's spear.
fn strike(w: &mut World, slot: usize) {
    w.players[0].inv[0] = ItemStack {
        item: 0,
        count: 1,
        cond: 0,
        skin: 0,
        ..ItemStack::EMPTY
    };
    w.players[0].frame.sel = 0;
    let tick = w.tick;
    assert!(
        mob::strike_slot(
            &w.combat,
            &w.backpack,
            &w.mob,
            tick,
            0,
            false,
            &w.players,
            &mut w.mobs,
            &mut w.backpacks,
            &mut w.events,
            slot,
        ),
        "the blow did not land"
    );
}

/// **Hit a wolf before it has seen you and it backs off, calls its pack, and
/// comes back with it** (the reference's reworked wolf). A crouched player
/// in the blind spot strikes the pack's leader; it retreats, howls, the
/// mate 38 m off — inside the 40 m call, and deaf to a crouched player at
/// that range — answers, and the retreat's timer turns the leader round
/// into a charge.
#[test]
fn an_ambushed_wolf_backs_off_calls_its_pack_and_comes_back() {
    use sim_core::world::EV_HOWL;
    let [a, b, _] = free_pack();
    let mut w = world_with(&[(a, 1.5, 0.0), (b, 38.0, 0.0)]);
    face(&mut w, a, false);
    // A crouched, still player behind it: unnoticed until the blow.
    hold(&mut w, BTN_CROUCH, MOB_THINK_TICKS as u32 + 1, |_| {});
    assert_eq!(
        w.mobs.m[a].roused_until, 0,
        "the wolf saw the ambush coming"
    );
    strike(&mut w, a);
    assert!(w.mobs.m[a].ambushed, "a blow out of nowhere is an ambush");

    let (mut retreated, mut howled, mut came_back, mut answered) = (false, false, false, false);
    hold(&mut w, BTN_CROUCH, 10 * MOB_THINK_TICKS as u32, |w| {
        retreated |= w.mobs.m[a].state == AiState::Flee;
        answered |= w.mobs.m[b].target == 0 && w.mobs.m[b].roused_until > w.tick;
        howled |= w
            .events
            .entries()
            .iter()
            .any(|e| e.code == EV_HOWL && e.a == mob::mob_id(a));
        came_back |= retreated && matches!(w.mobs.m[a].state, AiState::Chase | AiState::Attack);
    });
    assert!(retreated, "the ambushed wolf never backed off");
    assert!(howled, "the ambushed wolf never called its pack");
    assert!(answered, "the pack never answered the call");
    assert!(came_back, "the retreat never turned into a charge");
    assert!(
        !w.mobs.m[a].ambushed,
        "back in the fight, it is no longer ambushed"
    );
}

/// **A blow on one wolf makes its charging pack-mates break off and circle**
/// ("a pack-mate getting hit makes the others stop charging").
#[test]
fn a_hit_on_one_wolf_makes_its_charging_mate_circle() {
    let [a, b, _] = free_pack();
    let mut w = world_with(&[(a, 3.0, 0.0), (b, 20.0, 0.0)]);
    hold(&mut w, 0, MOB_THINK_TICKS as u32 + 1, |_| {});
    assert_eq!(
        w.mobs.m[b].state,
        AiState::Chase,
        "the far wolf is not charging yet"
    );
    strike(&mut w, a);
    let mut circled = false;
    hold(&mut w, 0, MOB_THINK_TICKS as u32 + 1, |w| {
        circled |= w.mobs.m[b].state == AiState::Orbit;
    });
    assert!(
        circled,
        "the charging mate kept coming after its pack-mate was hit"
    );
}

/// Tick with the player holding `buttons` and pushing forward.
fn hold_moving(w: &mut World, buttons: u8, ticks: u32) {
    for seq in 0..ticks {
        let frame = InputFrame {
            seq: seq as u16,
            buttons,
            move_z: 127,
            sel: 0,
            ..InputFrame::default()
        };
        w.tick(&[Command::Input {
            id: 1,
            frame,
            favour: 0,
        }]);
    }
}

/// **A crouch-sprint is a crouch** (v83). `movement::step` gives a crouched
/// body the crouch speed whatever else is held, so a player holding both is
/// stalking at a crawl, and the pig behind them hears nothing — the same
/// answer as a plain crouch.
#[test]
fn a_crouch_sprint_behind_a_pig_is_a_stalk() {
    let slot = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[]);
        first(&w, MOB_PIG)
    };
    let mut w = world_with(&[(slot, 5.0, 0.0)]);
    face(&mut w, slot, false);
    hold_moving(&mut w, BTN_CROUCH | BTN_SPRINT, MOB_THINK_TICKS as u32 + 1);
    assert_eq!(
        w.mobs.m[slot].roused_until, 0,
        "a pig heard a player crouch-sprinting (stalking) behind it"
    );
}

/// **Dormancy ends in an Idle that ends.** An animal nobody can see goes
/// dormant as Idle; the state it left may have had no timer (a chase, a
/// patrol, the walk home), and an Idle that kept `u64::MAX` never timed
/// out, so the animal stood still once woken until somebody came close —
/// guards stopped their rounds for good once their site emptied.
#[test]
fn an_animal_woken_from_dormancy_does_not_stand_forever() {
    let slot = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[]);
        first(&w, MOB_PIG)
    };
    // 300 m off: past the 240 m wake radius, so the first think is dormant.
    let mut w = world_with(&[(slot, 300.0, 0.0)]);
    w.mobs.m[slot].state = AiState::Chase;
    w.mobs.m[slot].state_until = u64::MAX;
    hold(&mut w, 0, MOB_THINK_TICKS as u32 + 1, |_| {});
    let m = &w.mobs.m[slot];
    assert!(!m.awake, "the pig 300 m off was awake");
    assert_eq!(m.state, AiState::Idle, "dormancy is Idle");
    assert_ne!(
        m.state_until,
        u64::MAX,
        "dormancy left an Idle that can never time out"
    );

    // Now bring it within the wake radius but well outside its senses.
    let b = w.players[0].body;
    let (px, pz) = (b.qx as f32 * POS_XZ_Q, b.qz as f32 * POS_XZ_Q);
    {
        let m = &mut w.mobs.m[slot];
        m.body = Body::at(SEED, hv(SEED), px + 60.0, pz);
        m.home_qx = m.body.qx;
        m.home_qz = m.body.qz;
        m.last_qx = m.body.qx;
        m.last_qz = m.body.qz;
    }
    let mut left_idle = false;
    hold(&mut w, 0, 20 * MOB_THINK_TICKS as u32, |w| {
        left_idle |= w.mobs.m[slot].state != AiState::Idle;
    });
    assert!(
        left_idle,
        "a woken pig stood in Idle for ten seconds with nobody near"
    );
}

/// **Packs and herds come in the reference's sizes**: wolves one to four to
/// a pack, stags one to five to a herd, every member the leader's species,
/// and both sizes actually varying across the roster.
#[test]
fn packs_and_herds_come_in_their_sizes() {
    for (leader_of, kind, most) in [
        (
            mob::pack_leader_of as fn(usize) -> Option<usize>,
            MOB_WOLF,
            4,
        ),
        (mob::herd_leader_of, MOB_STAG, 5),
    ] {
        let mut sizes = Vec::new();
        for l in (0..MAX_MOBS).filter(|&s| leader_of(s) == Some(s)) {
            let members: Vec<usize> = (0..MAX_MOBS).filter(|&s| leader_of(s) == Some(l)).collect();
            assert!(members.iter().all(|&s| mob::kind_of(s) == kind));
            assert!(members.iter().all(|&s| mob::group_leader_of(s) == Some(l)));
            sizes.push(members.len());
        }
        assert!(
            sizes.iter().all(|&n| (1..=most).contains(&n)),
            "kind {kind}: group sizes {sizes:?}"
        );
        assert!(sizes.contains(&most) && sizes.iter().any(|&n| n < most));
    }
    assert!(
        (0..MAX_MOBS).all(|s| mob::herd_leader_of(s).is_none() || mob::pack_leader_of(s).is_none())
    );
}

/// **A herd bolts together.** One stag notices the player and runs; its
/// herd-mate 35 m from the player — outside its own 20 m, inside the 25 m
/// herd call — runs from the same player, and never howls doing it. With
/// the herd call disarmed in content the far stag keeps grazing.
#[test]
fn a_stag_herd_bolts_together() {
    let mut mc = MobContent::probe_fixture();
    let mut stag = mc.def(MOB_PIG);
    stag.attack = 0;
    stag.attack_range_cm = 0;
    stag.attack_ticks = 0;
    stag.brave_pct = 0;
    stag.spook_cm = 2_000;
    stag.night_spook_cm = 2_000;
    stag.roam_cm = 8_000;
    stag.per_km2_milli = 3_000;
    stag.pack_cm = 2_500;
    mc.defs[MOB_STAG as usize] = stag;
    let leader = (0..MAX_MOBS)
        .find(|&s| mob::herd_leader_of(s) == Some(s))
        .expect("a stag leads a herd");
    let mates: Vec<usize> = (0..MAX_MOBS)
        .filter(|&s| mob::herd_leader_of(s) == Some(leader))
        .collect();
    let (a, b) = (mates[0], mates[1]);
    for (armed, joins) in [(true, true), (false, false)] {
        let mut mc = mc;
        if !armed {
            mc.defs[MOB_STAG as usize].pack_cm = 0;
        }
        let mut w = world_in(mc, None, &[(a, 12.0, 0.0), (b, 35.0, 0.0)]);
        hold(&mut w, 0, 2 * MOB_THINK_TICKS as u32 + 1, |_| {});
        assert_eq!(
            w.mobs.m[a].state,
            AiState::Flee,
            "the near stag did not run"
        );
        let ran = w.mobs.m[b].state == AiState::Flee && w.mobs.m[b].target == 0;
        assert_eq!(
            ran, joins,
            "herd call armed={armed}: the far stag is {:?}",
            w.mobs.m[b].state
        );
        assert_eq!(
            w.mobs.m[a].howled_at + w.mobs.m[b].howled_at,
            0,
            "a stag howled"
        );
    }
}

/// **Wolves rest between hunts.** A pack with nobody near enough to hunt
/// lies down within a few minutes of night, the reworked wolf's idle.
#[test]
fn a_wolf_with_nothing_to_hunt_lies_down_at_night() {
    let [a, _, _] = free_pack();
    // Its own den, inland, with the player 60 m off: awake, not hunting.
    let den = {
        let mut w = World::new(SEED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[]);
        let b = w.mobs.m[a].body;
        (b.qx as f32 * POS_XZ_Q, b.qz as f32 * POS_XZ_Q)
    };
    let mut w = world_at(Some((den.0 + 60.0, den.1)), &[(a, -60.0, 0.0)]);
    w.mobs.m[a].state_until = 0;
    w.tick = (0..sim_core::limits::DAY_TICKS)
        .find(|&t| sim_core::world::is_night(t) && sim_core::world::is_night(t + 10_000))
        .expect("a night");
    let mut slept = false;
    hold(&mut w, 0, 180 * 30, |w| {
        slept |= w.mobs.m[a].state == AiState::Sleep;
    });
    assert!(slept, "the wolf never lay down");
}

/// A hand-set wolf brain that always makes one choice: every weight zero
/// but that output's bias, from wipe day's tier up.
fn always(action: u8) -> sim_core::brain::Nets {
    use sim_core::brain::{wolf_shape, Nets, WOLF_NET_HIDDEN, WOLF_NET_IN};
    use sim_core::genome::{Net, MAX_WEIGHTS};
    let mut net = Net {
        shape: wolf_shape(),
        w: [0.0; MAX_WEIGHTS],
    };
    let first = (WOLF_NET_IN + 1) * WOLF_NET_HIDDEN;
    net.w[first + action as usize * (WOLF_NET_HIDDEN + 1)] = 1.0;
    let mut nets = Nets::default();
    assert!(nets.install_weights(MOB_WOLF, net, 0));
    nets
}

/// **A bred brain chooses the fight.** A wolf whose net always chooses to
/// circle closes on the player and then circles them, the way it chose,
/// and never bites; the same wolf on its rule table bites.
#[test]
fn a_bred_wolf_that_always_circles_circles() {
    use sim_core::brain::NET_CIRCLE_A;
    let [a, _, _] = free_pack();
    for netted in [true, false] {
        let mut w = world_with(&[(a, 6.0, 0.0)]);
        if netted {
            *w.nets = always(NET_CIRCLE_A);
        }
        let full = w.players[0].hp;
        let (mut circled, mut bit) = (false, false);
        hold(&mut w, 0, 300, |w| {
            circled |= w.mobs.m[a].state == AiState::Orbit;
            bit |= w.mobs.m[a].state == AiState::Attack;
        });
        if netted {
            assert!(circled, "a wolf told to circle never circled");
            assert!(!bit, "a wolf told to circle bit");
            assert_eq!(w.players[0].hp, full, "a circling wolf drew blood");
            assert_eq!(
                w.mobs.m[a].pick,
                NET_CIRCLE_A + 1,
                "the choice was not latched"
            );
        } else {
            assert!(bit, "the rule-table wolf never bit");
        }
    }
}

/// **The hard rules come first.** A bred wolf that always chooses to charge
/// still keeps off a lit torch, and three of them still take turns behind
/// the row's `pack_biters`.
#[test]
fn a_bred_wolf_still_keeps_off_a_torch_and_waits_its_turn() {
    use sim_core::brain::NET_CHARGE;
    let pack = free_pack();
    let mut w = world_with(&[(pack[0], 5.0, 0.0)]);
    *w.nets = always(NET_CHARGE);
    w.players[0].inv[0] = ItemStack {
        item: 0,
        count: 1,
        cond: 400,
        skin: 0,
        ..ItemStack::EMPTY
    };
    let full = w.players[0].hp;
    hold(&mut w, BTN_LIGHT, 300, |_| {});
    assert_eq!(w.players[0].hp, full, "a bred wolf bit through a lit torch");

    let mut w = world_with(&[
        (pack[0], 3.0, 0.0),
        (pack[1], -3.0, 0.0),
        (pack[2], 0.0, 3.0),
    ]);
    *w.nets = always(NET_CHARGE);
    let mut most = 0;
    hold(&mut w, 0, 8 * MOB_THINK_TICKS as u32, |w| {
        let biting = pack
            .iter()
            .filter(|&&s| w.mobs.m[s].state == AiState::Attack && w.mobs.m[s].target == 0)
            .count();
        most = most.max(biting);
    });
    assert!(most >= 1, "bred wolves told to charge never bit");
    assert!(
        most <= w.mob.def(MOB_WOLF).pack_biters as usize,
        "{most} bred wolves were biting one player at once"
    );
}

/// **The engagement budget.** A bred wolf that only ever circles draws no
/// blood, and once `NET_STALE_TICKS` pass without pressing in it gives the hunt
/// up and goes home like a wolf that failed its routes.
#[test]
fn a_bred_wolf_that_never_closes_gives_up() {
    use sim_core::brain::{NET_CIRCLE_B, NET_STALE_TICKS};
    let [a, _, _] = free_pack();
    let mut w = world_with(&[(a, 6.0, 0.0)]);
    *w.nets = always(NET_CIRCLE_B);
    let mut gave_up_at = None;
    hold(&mut w, 0, NET_STALE_TICKS as u32 + 120, |w| {
        let m = &w.mobs.m[a];
        if gave_up_at.is_none() && m.state == AiState::NavigateHome && m.calm_until > w.tick {
            gave_up_at = Some(w.tick);
        }
    });
    let at = gave_up_at.expect("a wolf that never bit never gave up");
    assert!(
        at >= NET_STALE_TICKS,
        "it gave up at tick {at}, before its budget ran out"
    );
}

/// **A net below its tier drives nothing.** A brain installed from the heavy
/// tier leaves a wipe-day wolf on its rule table to the bit; installed from
/// wipe day's tier, the same hunt goes otherwise.
#[test]
fn a_net_below_its_tier_changes_nothing() {
    use sim_core::brain::NET_CIRCLE_A;
    let [a, _, _] = free_pack();
    let run = |nets: Option<(u8, bool)>| -> u64 {
        let mut w = world_with(&[(a, 6.0, 0.0)]);
        if let Some((tier, _)) = nets {
            let mut n = always(NET_CIRCLE_A);
            if tier > 0 {
                let net = n.species(MOB_WOLF).unwrap().net.clone();
                assert!(n.install_weights(MOB_WOLF, net, tier));
            }
            *w.nets = n;
        }
        hold(&mut w, 0, 300, |_| {});
        w.state_hash()
    };
    let table = run(None);
    assert_eq!(
        run(Some((2, false))),
        table,
        "a net above the island's tier moved the hunt"
    );
    assert_ne!(
        run(Some((0, true))),
        table,
        "a net at the island's tier drove nothing"
    );
}

/// **A charge is never stale.** A bred wolf that always charges keeps at a
/// player well past `NET_STALE_TICKS`, as the rule-table wolf does.
#[test]
fn a_bred_wolf_that_keeps_charging_never_goes_stale() {
    use sim_core::brain::{NET_CHARGE, NET_STALE_TICKS};
    let [a, _, _] = free_pack();
    let mut w = world_with(&[(a, 6.0, 0.0)]);
    *w.nets = always(NET_CHARGE);
    w.players[0].hp_max = u16::MAX;
    w.players[0].hp = u16::MAX;
    let mut gave_up = false;
    hold(&mut w, 0, 2 * NET_STALE_TICKS as u32, |w| {
        gave_up |= w.mobs.m[a].calm_until > w.tick;
    });
    assert!(!gave_up, "a charging bred wolf gave its hunt up");
    assert_ne!(w.mobs.m[a].target, NO_TARGET, "it lost its target");
}
