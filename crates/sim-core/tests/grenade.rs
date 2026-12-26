//! A grenade is thrown (`ranged::lob`, `CombatContent::held_lob`): the left
//! button held for the windup, and one leaves the hand with its fuse
//! burning. It lies where it stops as a loose stack nobody can lift, and
//! blows where it is when the fuse is out, in the air or on the ground,
//! hurting only what it can see. Everything here goes through
//! `World::tick`, the one path a player has.

#![allow(clippy::disallowed_macros)]

use sim_core::backpack::BackpackContent;
use sim_core::build::{
    foundation_terrain_ok, BuildContent, BUILD_CELL_M, LOC_EDGE_XLO, LOC_EDGE_ZLO, LOC_PLANE,
};
use sim_core::combat::{CombatContent, HurlDef, ThrowDef, HOSTILE_TICKS};
use sim_core::gather::{GatherContent, ItemStack};
use sim_core::input::{InputFrame, BTN_AIM, BTN_PRIMARY};
use sim_core::limits::{MAX_GROUND_ITEMS, TICK_HZ};
use sim_core::movement::{quant_xz, quant_y, Body, POS_XZ_Q, POS_Y_Q};
use sim_core::world::{Command, World, DEATH_BY_CHARGE, EV_BUILD_REFUSED, EV_IMPACT, EV_SHOT};
use sim_core::worldsave::WORLD_SAVE_MAX_BYTES;
use sim_core::{lab, landmark};

const SEED: u64 = 20_260_731;
const CAN: u16 = 3;
const WINDUP: u64 = 12;
const FUSE: u64 = 90;
/// Straight down, level and as high as a throw goes.
const DOWN: u8 = 0;
const LEVEL: u8 = 128;
const UP: u8 = 255;

/// A grenade like the F1: 125 at its heart, 3 m, `dud` per cent duds.
fn cans(dud: u8) -> CombatContent {
    let mut c = CombatContent::EMPTY;
    c.player_hp = 100;
    c.throw[CAN as usize] = ThrowDef {
        damage: 125,
        structure: 10,
        fuse_ticks: FUSE as u16,
        reach_cm: 0,
        blast_cm: 300,
        dud_pct: dud,
    };
    c.hurl[CAN as usize] = HurlDef {
        speed_mmpt: 566,
        drop_mmpt2: 11,
        damage: 5,
        windup_ticks: WINDUP as u8,
    };
    c
}

fn world(dud: u8) -> Box<World> {
    let mut w = Box::new(World::new(SEED));
    w.combat = cans(dud);
    w.gather = GatherContent::probe_fixture();
    w.build = BuildContent::probe_fixture();
    w.backpack = BackpackContent::probe_fixture();
    // Long enough a life that nothing here races the despawn.
    w.backpack.base_ticks = 10_000;
    w.tick(&[Command::Join { id: 1 }, Command::Join { id: 2 }]);
    w
}

/// The middle of a cell a foundation would stand on, flat enough to stand in.
fn cell(w: &World) -> (u16, u16) {
    let (hx, hz) = sim_core::find::build_hint(w.seed, 512, 512);
    (0..64 * 64)
        .map(|i| ((hx + i % 64) as u16, (hz + i / 64) as u16))
        .find(|&(cx, cz)| {
            let (x, z) = mid(cx, cz);
            foundation_terrain_ok(w.seed, &w.haven, x, z)
        })
        .expect("a buildable cell")
}

fn mid(cx: u16, cz: u16) -> (f32, f32) {
    (
        (f32::from(cx) + 0.5) * BUILD_CELL_M,
        (f32::from(cz) + 0.5) * BUILD_CELL_M,
    )
}

fn stack(count: u16) -> ItemStack {
    ItemStack {
        item: CAN,
        count,
        ..ItemStack::EMPTY
    }
}

/// Player 1 with `count` cans at `at`, player 2 `off` metres from them.
fn seat(w: &mut World, count: u16, at: (f32, f32), off: (f32, f32)) {
    w.players[0].body = Body::at(w.seed, &w.haven, at.0, at.1);
    w.players[1].body = Body::at(w.seed, &w.haven, at.0 + off.0, at.1 + off.1);
    w.players[0].inv = Default::default();
    w.players[0].inv[0] = stack(count);
    w.tick(&[]);
}

fn hold(w: &World, buttons: u8, pitch: u8) -> Command {
    Command::Input {
        id: 1,
        frame: InputFrame {
            seq: w.tick as u16,
            buttons,
            pitch,
            ..InputFrame::default()
        },
        favour: 0,
    }
}

fn count(w: &World, code: u8) -> usize {
    w.events.entries().iter().filter(|e| e.code == code).count()
}

fn blasts(w: &World) -> usize {
    w.events
        .entries()
        .iter()
        .filter(|e| {
            e.code == EV_IMPACT
                && sim_core::world::impact_parts(e.a).1 == sim_core::ranged::IMPACT_BLAST
        })
        .count()
}

/// Hold the left button from now until one goes. Returns the tick it left on.
fn throw(w: &mut World, pitch: u8) -> u64 {
    for _ in 0..=WINDUP {
        let t = w.tick;
        let cmd = hold(w, BTN_PRIMARY, pitch);
        w.tick(&[cmd]);
        if count(w, EV_SHOT) > 0 {
            let cmd = hold(w, 0, pitch);
            w.tick(&[cmd]);
            return t;
        }
    }
    panic!("nothing left the hand");
}

/// Tick until a blast, for `for_ticks` at most. The tick it went off on.
fn blown(w: &mut World, for_ticks: u64) -> Option<u64> {
    (0..for_ticks).find_map(|_| {
        let t = w.tick;
        w.tick(&[]);
        (blasts(w) > 0).then_some(t)
    })
}

#[test]
fn a_held_button_throws_one_after_the_windup_and_no_more() {
    let mut w = world(0);
    let (cx, cz) = cell(&w);
    seat(&mut w, 3, mid(cx, cz), (40.0, 0.0));
    let start = w.tick;
    let mut shots = Vec::new();
    // Held for four windups: one goes. Up and down again: the next.
    for i in 0..WINDUP * 6 {
        let up = i == WINDUP * 4;
        let cmd = hold(&w, if up { 0 } else { BTN_PRIMARY }, LEVEL);
        let t = w.tick;
        w.tick(&[cmd]);
        if count(&w, EV_SHOT) > 0 {
            shots.push(t - start);
        }
    }
    assert_eq!(shots, [WINDUP, WINDUP * 5 + 1]);
    assert_eq!(w.players[0].inv[0], stack(1));
}

#[test]
fn the_fuse_runs_from_the_throw_on_the_ground_and_in_the_air() {
    for (pitch, dy) in [(DOWN, 0.0), (UP, 200.0)] {
        let mut w = world(0);
        let (cx, cz) = cell(&w);
        seat(&mut w, 1, mid(cx, cz), (40.0, 0.0));
        w.players[0].body.qy += quant_y(dy);
        let at = throw(&mut w, pitch);
        w.tick(&[]);
        assert_eq!(w.arrows.is_empty(), dy == 0.0, "down, or still aloft");
        assert_eq!(blown(&mut w, 200), Some(at + FUSE), "pitch {pitch}");
        assert!(w.ground_items.is_empty() && w.arrows.is_empty());
    }
}

#[test]
fn it_kills_whoever_it_sees_the_thrower_too_and_says_with_what() {
    let mut w = world(0);
    let (cx, cz) = cell(&w);
    seat(&mut w, 1, mid(cx, cz), (0.4, 0.0));
    throw(&mut w, DOWN);
    blown(&mut w, 200).expect("it went off");
    for p in &w.players[..2] {
        assert!(p.dead);
        assert_eq!((p.death_cause, p.death_by), (DEATH_BY_CHARGE, 1));
        assert_eq!(p.death_item, CAN);
    }
}

/// The body in the way takes the knock; the grenade falls at its feet live.
#[test]
fn a_body_stops_it_and_it_blows_at_their_feet() {
    let mut w = world(0);
    let (cx, cz) = cell(&w);
    seat(&mut w, 1, mid(cx, cz), (0.0, 5.0));
    let at = throw(&mut w, LEVEL);
    for _ in 0..15 {
        w.tick(&[]);
    }
    assert_eq!(w.players[1].hp, 95, "the knock");
    let g = w.ground_items.entries()[0];
    let v = &w.players[1].body;
    let d = ((g.qx - v.qx).abs().max((g.qz - v.qz).abs())) as f32 * POS_XZ_Q;
    assert!(d < 0.6, "{d} m from the feet");
    assert!((g.qy - v.qy).abs() < quant_y(0.5));
    assert_eq!(blown(&mut w, 200), Some(at + FUSE));
    assert!(w.players[1].dead && !w.players[0].dead);
}

/// The same throw on a foundation, with and without the wall between it and
/// a body on the other side.
#[test]
fn a_wall_stops_the_blast() {
    let hurt = |wall: bool| {
        let mut w = world(0);
        let (cx, cz) = cell(&w);
        let (x, z) = mid(cx, cz);
        seat(&mut w, 1, (x, z), (0.0, 0.0));
        w.players[0].inv[1] = ItemStack {
            item: 0,
            count: 40,
            ..ItemStack::EMPTY
        };
        let place = |row, loc| Command::Place {
            id: 1,
            row,
            cx,
            cz,
            level: 0,
            loc,
            freehand: false,
            plate: 0,
        };
        w.tick(&[place(0, LOC_PLANE)]);
        w.tick(&[place(1, LOC_EDGE_XLO)]);
        if wall {
            w.tick(&[place(1, LOC_EDGE_ZLO)]);
        }
        assert_eq!(w.pieces.len(), 2 + usize::from(wall));
        w.players[1].body = Body::at(w.seed, &w.haven, x, z - BUILD_CELL_M * 0.5 - 0.6);
        throw(&mut w, DOWN);
        w.players[0].body = Body::at(w.seed, &w.haven, x + 40.0, z);
        blown(&mut w, 200).expect("it went off");
        100 - w.players[1].hp
    };
    assert!(hurt(false) > 0, "in the open it reaches the body");
    assert_eq!(hurt(true), 0, "behind the wall it does not");
}

/// Thrown at a player's wall it comes to rest clear of it, whichever way the
/// base is turned, and hurts who stands in the room with it. A dud there is
/// in a hand's reach. (Where it lies is rounded to 3 cm a side; only a wall on
/// the grid rounds to its own distance.)
#[test]
fn one_at_the_foot_of_a_turned_wall_sees_the_room_and_is_reached() {
    use sim_core::{frame::Frame, lattice::LPt, reach};
    let mut near = 0;
    for turn in [0u16, 910, 5_461, 8_192] {
        let mut w = world(0);
        w.combat.player_hp = 1000;
        w.combat.throw[CAN as usize].structure = 1;
        let (cx, cz) = cell(&w);
        let at = mid(cx, cz);
        seat(&mut w, 1, at, (0.0, 0.0));
        w.players[0].inv[1] = ItemStack {
            item: 0,
            count: 400,
            ..ItemStack::EMPTY
        };
        let (ox, oz) = Frame::new((0, 0), 0, turn).to_world(LPt::new(3, 0, 0, 3));
        w.tick(&[Command::PlaceFree {
            id: 1,
            row: 0,
            x_cm: ((at.0 - ox) * 100.0) as i32,
            z_cm: ((at.1 - oz) * 100.0) as i32,
            yaw: turn,
            tri: false,
            plate: 0,
        }]);
        let floor = w.pieces.entries()[0];
        let (sides, _) = floor.sock.sides();
        w.tick(&[Command::PlaceAt {
            id: 1,
            row: 1,
            bld: floor.bld,
            level: 0,
            sock: sides[0],
        }]);
        assert_eq!(w.pieces.len(), 2, "turn {turn}: the room's wall");
        // The hand is busy for a while after it has built.
        for _ in 0..60 {
            w.tick(&[]);
        }
        let frame = *w.pieces.frame(floor.bld).expect("its frame");
        let (x, z) = frame.to_world(floor.sock.at);
        let (wx, wz) = frame.to_world(sides[0].at);
        // On the foundation, in the middle of the room.
        let mut body = Body::at(w.seed, &w.haven, x, z);
        let cols = w.pieces.cols();
        let high = body.qy as f32 * POS_Y_Q + 2.5;
        body.qy = quant_y(sim_core::collide::piece_ground(
            w.seed, &w.haven, cols, x, z, high,
        ));
        // The look that faces the wall, and a sweep to either side of it.
        let square = (0..256u16)
            .max_by(|a, b| {
                let facing = |y: u16| {
                    let (s, c) = sim_core::yaw_dir(y << 8);
                    s * (wx - x) + c * (wz - z)
                };
                facing(*a).total_cmp(&facing(*b))
            })
            .unwrap();
        for off in 0..16u16 {
            let yaw = (square + 256 + off - 8) % 256;
            w.players[0].inv[0] = stack(1);
            for p in &mut w.players[..2] {
                p.body = body;
                (p.hp, p.hp_max) = (1000, 1000);
            }
            // Beside the thrower, clear of the throw.
            w.players[1].body.qx = quant_xz(x + (wz - z) * 0.6);
            w.players[1].body.qz = quant_xz(z - (wx - x) * 0.6);
            for _ in 0..=WINDUP + 1 {
                let mut cmd = hold(&w, BTN_PRIMARY, 100 + off as u8);
                if let Command::Input { frame, .. } = &mut cmd {
                    frame.yaw = yaw << 8;
                }
                w.tick(&[cmd]);
            }
            let cmd = hold(&w, 0, 100);
            w.tick(&[cmd]);
            for _ in 0..60 {
                if w.ground_items.is_empty() {
                    w.tick(&[]);
                }
            }
            let g = *w
                .ground_items
                .entries()
                .first()
                .unwrap_or_else(|| panic!("turn {turn}, look {off}: nothing came down"));
            let (gx, gz) = (g.qx as f32 * POS_XZ_Q, g.qz as f32 * POS_XZ_Q);
            let (nx, nz) = ((x - wx) / 1.5, (z - wz) / 1.5);
            let clear = (gx - wx) * nx + (gz - wz) * nz;
            let seen = reach::Target::stack(w.seed, &w.haven, w.pieces.cols(), 0, &g);
            let eye = reach::eye_of(&body, false);
            let hand = reach::sight(
                w.seed,
                &w.haven,
                w.pieces.cols(),
                0,
                eye,
                (seen.x, seen.base_y + seen.mid, seen.z),
            );
            blown(&mut w, 200).expect("it went off");
            if (0.0..0.4).contains(&clear) {
                near += 1;
                let here = format!("turn {turn}, look {off}, {clear} m off the wall");
                assert!(hand, "{here}: out of a hand's reach");
                assert!(w.players[1].hp < 1000, "{here}: it saw nobody");
            }
        }
    }
    assert!(near > 30, "{near} came down at the wall");
}

/// In a lab it lies on the lab's floor, not on the hill over it, and the
/// partition between two rooms stops it.
#[test]
fn a_labs_partition_stops_the_blast() {
    let mut w = world(0);
    let m = *lab::host(&w.haven.marks, 0).expect("a lab");
    let stand = |lx: f32, lz: f32| {
        let (x, z) = landmark::to_world(&m, lx, lz);
        Body {
            qx: quant_xz(x),
            qy: quant_y(m.y + lab::FLOOR_Y),
            qz: quant_xz(z),
            qvy: 0,
            grounded: true,
        }
    };
    let mut hurt = |a: (f32, f32), b: (f32, f32)| {
        for p in &mut w.players[..2] {
            p.hp = 100;
        }
        w.players[0].inv[0] = stack(1);
        w.players[0].body = stand(a.0, a.1);
        w.players[1].body = stand(b.0, b.1);
        throw(&mut w, DOWN);
        w.tick(&[]);
        let up = w.ground_items.entries()[0].qy - quant_y(m.y + lab::FLOOR_Y);
        assert!(up.abs() < quant_y(0.3), "on the lab's floor");
        w.players[0].body = stand(-3.5, 3.5);
        w.players[0].body.qx += quant_xz(60.0);
        blown(&mut w, 200).expect("it went off");
        100 - w.players[1].hp
    };
    // `tests/lab.rs`: a wall stands between these two, none between those.
    assert_eq!(hurt((-0.6, 3.5), (0.6, 3.5)), 0, "through the partition");
    assert!(hurt((-3.5, 3.0), (-3.5, 1.8)) > 0, "across the room");
}

/// Thrown at a lab's walls it stops in their stone's hit margin and blows
/// beside them: whoever has a clear line to it is hurt, square on or along
/// the wall, and whoever stands behind the wall is not.
#[test]
fn one_thrown_at_a_labs_wall_hurts_the_near_side_only() {
    let mut w = world(0);
    w.combat.player_hp = 1000;
    let m = *lab::host(&w.haven.marks, 0).expect("a lab");
    let mut near = 0;
    for (lx, lz) in [(-1.6, 3.5), (-3.5, 3.0)] {
        for yaw in (0..256u16).step_by(4) {
            let (x, z) = landmark::to_world(&m, lx, lz);
            let body = Body {
                qx: quant_xz(x),
                qy: quant_y(m.y + lab::FLOOR_Y),
                qz: quant_xz(z),
                qvy: 0,
                grounded: true,
            };
            let (bx, bz) = landmark::to_world(&m, 0.6, 3.5);
            w.players[0].inv[0] = stack(1);
            w.players[0].body = body;
            w.players[1].body = Body {
                qx: quant_xz(bx),
                qz: quant_xz(bz),
                ..body
            };
            for p in &mut w.players[..2] {
                (p.hp, p.hp_max) = (1000, 1000);
            }
            for _ in 0..=WINDUP + 1 {
                let mut cmd = hold(&w, BTN_PRIMARY, 100);
                if let Command::Input { frame, .. } = &mut cmd {
                    frame.yaw = yaw << 8;
                }
                w.tick(&[cmd]);
            }
            let cmd = hold(&w, 0, 100);
            w.tick(&[cmd]);
            while w.ground_items.is_empty() {
                w.tick(&[]);
            }
            let g = w.ground_items.entries()[0];
            let (gx, gz) = (g.qx as f32 * POS_XZ_Q, g.qz as f32 * POS_XZ_Q);
            let (gl, _) = landmark::to_local(&m, gx, gz);
            w.players[0].body = body;
            blown(&mut w, 200).expect("it went off");
            let d = ((gx - x) * (gx - x) + (gz - z) * (gz - z)).sqrt();
            // In the thrower's own room, in reach of a blast that still bites.
            if gl < 0.0 && d < 2.5 {
                near += 1;
                assert!(w.players[0].hp < 1000, "yaw {yaw}, {d} m off in plain view");
                assert_eq!(w.players[1].hp, 1000, "yaw {yaw}, through the wall");
            }
        }
    }
    assert!(near > 12, "{near} came down near");
}

/// One whose fuse runs out as it meets a lab's floor, which a flight sinks
/// into before it stops, still sees who stands over it.
#[test]
fn one_that_blows_as_it_lands_on_stone_still_hurts() {
    let mut w = world(0);
    let m = *lab::host(&w.haven.marks, 0).expect("a lab");
    let (x, z) = landmark::to_world(&m, -3.5, 3.0);
    for fuse in 1..=8 {
        w.combat.throw[CAN as usize].fuse_ticks = fuse;
        w.players[0].inv[0] = stack(1);
        (w.players[0].hp, w.players[0].hp_max) = (1000, 1000);
        w.players[0].body = Body {
            qx: quant_xz(x),
            qy: quant_y(m.y + lab::FLOOR_Y),
            qz: quant_xz(z),
            qvy: 0,
            grounded: true,
        };
        while count(&w, EV_SHOT) == 0 {
            let cmd = hold(&w, BTN_PRIMARY, DOWN + 40);
            w.tick(&[cmd]);
        }
        while blasts(&w) == 0 {
            let cmd = hold(&w, 0, DOWN);
            w.tick(&[cmd]);
        }
        assert!(w.players[0].hp < 1000, "a fuse of {fuse}");
    }
}

/// Coming off an aimed spear, in the slot beside it or changed under the
/// hand, it takes its own windup.
#[test]
fn the_windup_is_not_carried_over_from_another_weapon() {
    const SPEAR: u16 = 4;
    for swap in [false, true] {
        let mut w = world(0);
        w.combat.melee[SPEAR as usize].damage = 30;
        w.combat.hurl[SPEAR as usize] = w.combat.hurl[CAN as usize];
        let (cx, cz) = cell(&w);
        seat(&mut w, 1, mid(cx, cz), (40.0, 0.0));
        w.players[0].inv[1] = ItemStack {
            item: SPEAR,
            ..stack(1)
        };
        for _ in 0..WINDUP * 2 {
            let mut cmd = hold(&w, BTN_AIM, LEVEL);
            if let Command::Input { frame, .. } = &mut cmd {
                frame.sel = 1;
            }
            w.tick(&[cmd]);
        }
        if swap {
            w.players[0].inv.swap(0, 1);
        }
        let start = w.tick;
        while count(&w, EV_SHOT) == 0 {
            assert!(w.tick < start + 60, "it never went");
            let mut cmd = hold(&w, BTN_PRIMARY, LEVEL);
            if let Command::Input { frame, .. } = &mut cmd {
                frame.sel = u8::from(swap);
            }
            w.tick(&[cmd]);
        }
        assert_eq!(w.tick - 1 - start, WINDUP, "swapped under the hand: {swap}");
    }
}

/// Nobody lifts a live one, whoever asks and however; a dud is anybody's.
#[test]
fn a_dud_is_picked_up_and_a_live_one_is_not() {
    let mut w = world(100);
    let (cx, cz) = cell(&w);
    seat(&mut w, 1, mid(cx, cz), (0.5, 0.0));
    let at = throw(&mut w, DOWN);
    w.tick(&[]);
    let live = w.ground_items.entries()[0];
    assert!(live.lit && live.stack.cond != 0);
    for target in [live.id, 0] {
        w.tick(&[Command::Pickup { id: 2, target }]);
        assert_eq!(w.ground_items.entries(), [live]);
    }
    while w.tick <= at + FUSE {
        w.tick(&[]);
        assert_eq!(blasts(&w), 0);
    }
    let dud = w.ground_items.entries()[0];
    assert_ne!(dud.id, live.id, "a new stack to a client");
    assert_eq!((dud.lit, dud.stack), (false, stack(1)));
    w.tick(&[Command::Pickup { id: 2, target: 0 }]);
    assert!(w.ground_items.is_empty());
    assert!(w.players[1].inv.contains(&stack(1)));
}

#[test]
fn a_full_ground_never_puts_a_live_one_out() {
    let mut w = world(0);
    let (cx, cz) = cell(&w);
    seat(&mut w, 1, mid(cx, cz), (40.0, 0.0));
    let at = throw(&mut w, DOWN);
    w.tick(&[]);
    let live = w.ground_items.entries()[0].id;
    let wood = ItemStack {
        item: 0,
        count: 1,
        ..ItemStack::EMPTY
    };
    for _ in 0..MAX_GROUND_ITEMS + 8 {
        w.ground_items
            .drop_one(&w.backpack, (0, 0, 0), wood, w.tick, [0; 3]);
    }
    assert_eq!(w.ground_items.len(), MAX_GROUND_ITEMS);
    assert!(w.ground_items.index_of_id(live).is_some());
    assert_eq!(blown(&mut w, 200), Some(at + FUSE));
}

/// None is thrown inside the zone; one thrown in from outside hurts nobody
/// it protects, and marks the thrower as a rocket would.
#[test]
fn the_safe_zone_holsters_it_and_shields_who_stands_there() {
    let mut w = world(0);
    let town = w.haven.town;
    let (x, z) = sim_core::kit::to_world(&town.placed(), 0.0, -24.0);
    seat(&mut w, 1, (x, z), (0.5, 0.0));
    assert!(w.players[0].safe, "the market street is in the zone");
    for _ in 0..WINDUP * 2 {
        let cmd = hold(&w, BTN_PRIMARY, DOWN);
        w.tick(&[cmd]);
    }
    assert_eq!(w.players[0].inv[0], stack(1), "still in the hand");
    assert!(w.arrows.is_empty());

    let (cx, cz) = cell(&w);
    let out = mid(cx, cz);
    w.players[0].body = Body::at(w.seed, &w.haven, out.0, out.1);
    let cmd = hold(&w, 0, DOWN);
    w.tick(&[cmd]);
    throw(&mut w, DOWN);
    // Carried in by hand: the flight in is every other test's.
    w.tick(&[]);
    let g = w.ground_items.entries()[0];
    let v = w.players[1].body;
    w.ground_items = Default::default();
    assert!(w.ground_items.restore(sim_core::grounditem::GroundItemRec {
        qx: v.qx,
        qy: v.qy,
        qz: v.qz,
        ..g
    }));
    blown(&mut w, 200).expect("it went off");
    assert_eq!(w.players[1].hp, 100, "the zone's");
    assert!(w.players[0].hostile > HOSTILE_TICKS - 2);
}

#[test]
fn one_that_is_only_thrown_is_never_planted() {
    let mut w = world(0);
    let (cx, cz) = cell(&w);
    seat(&mut w, 1, mid(cx, cz), (40.0, 0.0));
    w.tick(&[Command::Throw {
        id: 1,
        deploy: false,
        cx,
        cz,
        level: 0,
        loc: LOC_PLANE,
    }]);
    assert_eq!(count(&w, EV_BUILD_REFUSED), 1);
    assert_eq!(w.players[0].inv[0], stack(1));
    assert_eq!(w.charges.len(), 0);
}

/// Two runs agree tick for tick, and one saved with its fuse burning goes
/// off in the loaded world on the same tick.
#[test]
fn a_live_one_replays_and_survives_a_save() {
    let run = || {
        let mut w = world(0);
        let (cx, cz) = cell(&w);
        seat(&mut w, 1, mid(cx, cz), (1.5, 0.0));
        let at = throw(&mut w, DOWN);
        for _ in 0..TICK_HZ {
            w.tick(&[]);
        }
        (w, at)
    };
    let (mut a, at) = run();
    let (mut b, _) = run();
    let mut buf = vec![0u8; WORLD_SAVE_MAX_BYTES];
    let n = a.save_world(&mut buf).expect("saved mid-fuse");
    let mut c = World::new(SEED);
    c.combat = a.combat;
    c.gather = a.gather;
    c.build = a.build;
    c.backpack = a.backpack;
    c.load(&buf[..n]).expect("loaded mid-fuse");
    assert!(c.ground_items.entries()[0].lit);
    while a.tick <= at + FUSE {
        a.tick(&[]);
        b.tick(&[]);
        c.tick(&[]);
        assert_eq!(a.state_hash(), b.state_hash());
        assert_eq!(blasts(&a), blasts(&c), "tick {}", a.tick);
    }
    assert!(a.players[1].hp < 100);
}
