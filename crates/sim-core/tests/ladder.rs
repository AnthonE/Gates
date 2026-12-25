//! A ladder: up onto a roof and down again, through `movement::step`, the
//! step the shard runs and the client predicts with.

// Host code: it says where it went wrong.
#![allow(clippy::disallowed_macros, clippy::disallowed_methods)]

use sim_core::build::{
    self, BUILD_CELL_M, LEVEL_H_M, LOC_EDGE_ZLO, LOC_PLANE, SHAPE_DOORWAY, SHAPE_FLOOR,
    SHAPE_FOUNDATION, SHAPE_FRAME, SHAPE_HALF_WALL, SHAPE_LOW_WALL, SHAPE_WALL, SHAPE_WINDOW,
};
use sim_core::collide::{ColIndex, WALL_THICKNESS_M};
use sim_core::combat::CombatContent;
use sim_core::deploy::{solid_pose, DeployContent, DeployRec, ARCH_LADDER, LADDER_H_M};
use sim_core::footprint::{self, Pose};
use sim_core::gather::ItemStack;
use sim_core::input::{InputFrame, BTN_CROUCH, BTN_JUMP, BTN_SPRINT};
use sim_core::movement::{self, Body, CLIMB_SPEED, DT, POS_XZ_Q, POS_Y_Q, STEP_UP};
use sim_core::occupy::Scratch;
use sim_core::terrain::{self, Haven};
use sim_core::world::{Command, World};

const SEED: u64 = 20260731;
const CX: u16 = 682;
const CZ: u16 = 682;
/// Facing world +Z, and back.
const IN: u16 = 0;
const OUT: u16 = 0x8000;

fn haven() -> &'static Haven {
    use std::cell::OnceCell;
    thread_local! {
        static H: OnceCell<&'static Haven> = const { OnceCell::new() };
    }
    H.with(|h| *h.get_or_init(|| Box::leak(Box::new(terrain::haven(SEED)))))
}

fn put(cols: &mut ColIndex, cx: u16, cz: u16, level: u8, loc: u8, shape: u8) {
    let band = build::terrain_band(SEED, haven(), CX, CZ);
    let plate = (band - build::terrain_band(SEED, haven(), cx, cz)) as i8;
    cols.add(cx, cz, level, loc, shape, plate);
}

/// Two cells side by side with a storey over them, `wall` in their low-Z face.
fn base(wall: u8) -> ColIndex {
    let mut cols = ColIndex::new();
    for dx in 0..2u16 {
        put(&mut cols, CX + dx, CZ, 0, LOC_PLANE, SHAPE_FOUNDATION);
        put(&mut cols, CX + dx, CZ, 1, LOC_PLANE, SHAPE_FLOOR);
        put(&mut cols, CX + dx, CZ, 0, LOC_EDGE_ZLO, wall);
    }
    cols
}

fn floor_y() -> f32 {
    build::column_floor_y(SEED, haven(), CX, CZ, 0)
}

fn roof_y() -> f32 {
    floor_y() + LEVEL_H_M
}

/// Where the ladder stands: against the middle of the first cell's wall.
fn ladder_xz() -> (f32, f32) {
    (
        (CX as f32 + 0.5) * BUILD_CELL_M,
        CZ as f32 * BUILD_CELL_M - WALL_THICKNESS_M * 0.5 - 0.1,
    )
}

fn stand_ladder(cols: &mut ColIndex, x: f32, z: f32) {
    let (cx, cz, ox, oz) = footprint::quantize(x, z).unwrap();
    let rec = DeployRec {
        cx,
        cz,
        pose: Pose { ox, oz, yaw: 0 },
        ..Default::default()
    };
    cols.add_solid(solid_pose(SEED, haven(), &rec, ARCH_LADDER).expect("filed"));
}

struct Rig {
    cols: ColIndex,
    sc: Scratch<sim_core::occupy::Barren>,
    b: Body,
}

impl Rig {
    fn new(cols: ColIndex, x: f32, z: f32) -> Self {
        Rig {
            cols,
            sc: Scratch::barren(),
            b: Body::at(SEED, haven(), x, z),
        }
    }

    /// A body 0.8 m in front of the ladder on the base's wall.
    fn at_foot(wall: u8) -> Self {
        let (x, z) = ladder_xz();
        let mut cols = base(wall);
        stand_ladder(&mut cols, x, z);
        Rig::new(cols, x, z - 0.8)
    }

    fn step(&mut self, yaw: u16, move_z: i8, buttons: u16) {
        let f = InputFrame {
            yaw,
            pitch: 128,
            move_z,
            buttons: buttons as _,
            ..InputFrame::default()
        };
        movement::step(
            SEED,
            haven(),
            &self.cols,
            &mut self.sc.occupants(),
            &mut self.b,
            &f,
        );
    }

    /// A step with a strafe in it.
    fn drive(&mut self, yaw: u16, move_x: i8, move_z: i8) {
        let f = InputFrame {
            yaw,
            pitch: 128,
            move_x,
            move_z,
            ..InputFrame::default()
        };
        let mut occ = self.sc.occupants();
        movement::step(SEED, haven(), &self.cols, &mut occ, &mut self.b, &f);
    }

    fn steps(&mut self, n: usize, yaw: u16, move_z: i8, buttons: u16) {
        for _ in 0..n {
            self.step(yaw, move_z, buttons);
        }
    }

    fn y(&self) -> f32 {
        self.b.qy as f32 * POS_Y_Q
    }

    fn x(&self) -> f32 {
        self.b.qx as f32 * POS_XZ_Q
    }

    fn z(&self) -> f32 {
        self.b.qz as f32 * POS_XZ_Q
    }

    fn holding(&self) -> bool {
        !self.b.grounded && self.b.qvy == 0
    }

    fn on_roof(&self) -> bool {
        self.b.grounded && (self.y() - roof_y()).abs() < 0.011
    }

    /// Climb from the foot until the feet are `up` over the ground.
    fn climb_to(&mut self, up: f32) {
        let foot = self.y();
        for _ in 0..200 {
            if self.y() >= foot + up {
                break;
            }
            self.step(IN, 127, 0);
        }
        assert!(self.holding(), "not on the rungs at {}", self.y() - foot);
    }
}

#[test]
fn a_ladder_is_climbed_onto_the_roof_and_down_again() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    let foot = r.y();
    let mut fastest = 0.0f32;
    let mut ticks = 0;
    while !r.on_roof() {
        let y = r.y();
        r.step(IN, 127, 0);
        // The last of it is the step up onto the slab, as onto any floor.
        if !r.b.grounded {
            fastest = fastest.max(r.y() - y);
        }
        ticks += 1;
        assert!(ticks < 300, "stuck at {} of {}", r.y(), roof_y());
    }
    assert!((fastest - CLIMB_SPEED * DT).abs() < 0.011, "{fastest}");
    // Keeping on walks across the roof and not up the rest of the ladder.
    r.steps(20, IN, 127, 0);
    assert!(r.on_roof());
    assert!(r.z() > CZ as f32 * BUILD_CELL_M + 0.5);

    // Back over the edge, running and facing out: down the rungs at the
    // ladder's pace, and never faster.
    let mut ticks = 0;
    while !(r.b.grounded && r.y() < roof_y() - 1.0) {
        let y = r.y();
        r.step(OUT, 127, BTN_SPRINT as _);
        assert!(y - r.y() <= CLIMB_SPEED * DT + 0.011, "fell {}", y - r.y());
        assert_eq!(r.b.qvy, 0);
        ticks += 1;
        assert!(ticks < 400, "never down: {}", r.y());
    }
    assert!((r.y() - foot).abs() < 0.3);
}

/// At an angle, or forward with a strafe held: anything that takes hold goes
/// all the way up. Only a push along the rungs steps off the side.
#[test]
fn a_climb_at_an_angle_reaches_the_roof() {
    let (x, z) = ladder_xz();
    for deg in [-55.0f32, -30.0, -24.0, 24.0, 30.0, 55.0] {
        let yaw = (deg / 360.0 * 65536.0) as i32 as u16;
        let (fx, fz) = sim_core::yaw_dir(yaw);
        let mut r = Rig::at_foot(SHAPE_WALL);
        // Walking at the middle of the ladder.
        r.b = Body::at(SEED, haven(), x - fx / fz * 0.8, z - 0.8);
        let ticks = (0..300).find(|_| {
            r.step(yaw, 127, 0);
            r.on_roof()
        });
        assert!(ticks.is_some(), "{deg}: at {} of {}", r.y(), roof_y());
    }
    for strafe in [-127, 127] {
        let mut r = Rig::at_foot(SHAPE_WALL);
        r.climb_to(1.0);
        let up = (0..300).find(|_| {
            r.drive(IN, strafe, 127);
            r.on_roof()
        });
        assert!(up.is_some(), "{strafe}: at {} of {}", r.y(), roof_y());

        let mut r = Rig::at_foot(SHAPE_WALL);
        r.climb_to(2.0);
        let at = r.x();
        r.drive(IN, strafe, 0);
        let pace = (r.x() - at).abs() / DT;
        assert!((pace - movement::RUNG_SPEED).abs() < 0.01, "{pace}");
        for _ in 0..60 {
            r.drive(IN, strafe, 0);
        }
        assert!(r.b.grounded, "a sideways push steps off");
    }
}

/// A wall with no floor behind its top, straight on and at an angle: up,
/// level across it, and down the far side as off any edge.
#[test]
fn a_ladder_takes_a_body_over_a_wall_with_no_roof() {
    let line = CZ as f32 * BUILD_CELL_M;
    for (shape, high) in [
        (SHAPE_WALL, LEVEL_H_M),
        (SHAPE_WINDOW, LEVEL_H_M),
        (SHAPE_DOORWAY, LEVEL_H_M),
        (SHAPE_FRAME, LEVEL_H_M),
        (SHAPE_HALF_WALL, LEVEL_H_M * 0.5),
        (SHAPE_LOW_WALL, LEVEL_H_M / 3.0),
    ] {
        for yaw in [IN, 0x1800, 0xE800] {
            let (x, z) = ladder_xz();
            let mut cols = ColIndex::new();
            put(&mut cols, CX, CZ, 0, LOC_PLANE, SHAPE_FOUNDATION);
            put(&mut cols, CX, CZ, 0, LOC_EDGE_ZLO, shape);
            stand_ladder(&mut cols, x, z);
            let mut r = Rig::new(cols, x, z - 0.5);
            let (mut top, mut ticks) = (f32::MIN, 0);
            while !(r.b.grounded && r.z() > line) {
                r.step(yaw, 127, 0);
                top = top.max(r.y());
                ticks += 1;
                assert!(ticks < 200, "{shape} {yaw}: {} {}", r.y(), r.z() - line);
            }
            let over = top - floor_y() - high;
            assert!((-0.011..0.08).contains(&over), "{shape} {yaw}: {over}");
            assert!((r.y() - floor_y()).abs() < 0.011);
        }
    }
}

/// Astride the wall it stays put, and goes back the way it came.
#[test]
fn a_body_on_top_of_a_wall_holds_and_turns_back() {
    let (x, z) = ladder_xz();
    let mut cols = ColIndex::new();
    put(&mut cols, CX, CZ, 0, LOC_PLANE, SHAPE_FOUNDATION);
    put(&mut cols, CX, CZ, 0, LOC_EDGE_ZLO, SHAPE_WALL);
    stand_ladder(&mut cols, x, z);
    let mut r = Rig::new(cols, x, z - 0.5);
    let line = CZ as f32 * BUILD_CELL_M;
    for _ in 0..200 {
        if r.z() > line {
            break;
        }
        r.step(IN, 127, 0);
    }
    let at = r.b;
    r.steps(30, IN, 0, 0);
    assert_eq!(r.b, at);
    assert!(r.holding() && r.y() >= roof_y());
    let mut ticks = 0;
    while !r.b.grounded {
        r.step(OUT, 127, 0);
        assert_eq!(r.b.qvy, 0, "fell");
        ticks += 1;
        assert!(ticks < 200);
    }
    assert!(r.z() < z);
}

#[test]
fn jumping_lets_go_and_nothing_pressed_holds_on() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    r.climb_to(2.0);
    let y = r.y();
    r.steps(60, IN, 0, 0);
    assert_eq!(r.y(), y, "a body holding on slid");
    // Backing off goes down, still held.
    r.steps(10, IN, -127, 0);
    assert!(r.holding() && r.y() < y - 0.4);
    let y = r.y();
    r.step(IN, 0, BTN_JUMP as _);
    assert!(r.b.qvy < 0);
    // One press is enough: the next step falls too.
    r.step(IN, 0, 0);
    assert!(r.b.qvy < 0 && r.y() < y);
}

#[test]
fn looking_down_climbs_down() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    r.climb_to(2.0);
    let y = r.y();
    for _ in 0..10 {
        let f = InputFrame {
            yaw: IN,
            pitch: 20,
            move_z: 127,
            ..InputFrame::default()
        };
        let mut occ = r.sc.occupants();
        movement::step(SEED, haven(), &r.cols, &mut occ, &mut r.b, &f);
    }
    assert!(r.y() < y - 0.4);
}

/// Along the wall, square past the ladder's face, both ways: the same path to
/// the bit as with no ladder there.
#[test]
fn walking_past_a_ladder_does_not_climb_it() {
    let (x, z) = ladder_xz();
    for (yaw, start) in [(0x4000u16, -2.0f32), (0xC000, 2.0)] {
        let mut with = Rig::at_foot(SHAPE_WALL);
        with.b = Body::at(SEED, haven(), x + start, z - 0.4);
        let mut without = Rig::new(base(SHAPE_WALL), x + start, z - 0.4);
        for _ in 0..60 {
            with.step(yaw, 127, 0);
            without.step(yaw, 127, 0);
            assert_eq!(with.b, without.b);
        }
        assert!((with.x() - x) * start < 0.0, "walked past it");
    }
}

/// A floor sticking out over the ladder stops the head, and the body holds.
#[test]
fn a_floor_overhead_stops_the_climb() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    put(&mut r.cols, CX, CZ - 1, 1, LOC_PLANE, SHAPE_FLOOR);
    let top = r.y() + LADDER_H_M;
    r.steps(200, IN, 127, 0);
    assert!(r.holding());
    assert!(r.y() > floor_y() && r.y() + 1.7 < roof_y(), "{}", r.y());
    assert!(r.y() < top - 1.0);
}

/// Against a doorway the climb goes past the opening's head, not into it.
#[test]
fn a_ladder_across_a_doorway_still_reaches_the_roof() {
    let mut r = Rig::at_foot(SHAPE_DOORWAY);
    let mut top = f32::MIN;
    for _ in 0..200 {
        r.step(IN, 127, 0);
        top = top.max(r.y());
    }
    assert!((top - roof_y()).abs() < 0.011, "{top} of {}", roof_y());
}

/// Crouched, a body walks through the ladder to the doorway behind it.
#[test]
fn crouching_walks_past_a_ladder_across_a_doorway() {
    let mut r = Rig::at_foot(SHAPE_DOORWAY);
    r.steps(45, IN, 127, BTN_CROUCH as _);
    assert!(r.b.grounded && (r.y() - floor_y()).abs() < 0.011);
    assert!(r.z() > CZ as f32 * BUILD_CELL_M + 1.0);
}

/// Two storeys: it hangs at the top rung, below a roof it cannot reach.
#[test]
fn a_ladder_ends_at_its_top_rung() {
    let mut cols = base(SHAPE_WALL);
    put(&mut cols, CX, CZ, 1, LOC_EDGE_ZLO, SHAPE_WALL);
    put(&mut cols, CX, CZ, 2, LOC_PLANE, SHAPE_FLOOR);
    let (x, z) = ladder_xz();
    stand_ladder(&mut cols, x, z);
    let mut r = Rig::new(cols, x, z - 0.8);
    // Every tick of it, or the body bounces on the top rung.
    r.steps(150, IN, 127, 0);
    for _ in 0..60 {
        r.step(IN, 127, 0);
        assert!(r.holding());
    }
    let foot = sim_core::deploy::ground_base(
        SEED,
        haven(),
        &footprint::Rect::new(x, z, 0.35, 0.1, 0),
        true,
    );
    assert!((r.y() - foot - LADDER_H_M).abs() < 0.03, "{}", r.y() - foot);
}

/// With nothing behind it a ladder is climbed all the same, from either side,
/// and the body never comes through it.
#[test]
fn a_ladder_in_the_open_is_climbed_from_either_side() {
    let (x, z) = (CX as f32 * BUILD_CELL_M, (CZ - 3) as f32 * BUILD_CELL_M);
    for (side, yaw) in [(-1.0f32, IN), (1.0, OUT)] {
        let mut cols = ColIndex::new();
        stand_ladder(&mut cols, x, z);
        let mut r = Rig::new(cols, x, z + side);
        for _ in 0..200 {
            r.step(yaw, 127, 0);
            assert!((r.z() - z) * side > 0.05);
        }
        let ground = terrain::ground(SEED, haven(), x, z);
        assert!(r.holding());
        assert!(r.y() > ground + 4.0, "{} over {ground}", r.y());
    }
}

/// Ladders come and go with the count that lets every other step skip them.
#[test]
fn the_island_knows_whether_it_has_a_ladder() {
    let mut cols = ColIndex::new();
    assert!(!cols.has_ladders());
    let (x, z) = ladder_xz();
    stand_ladder(&mut cols, x, z);
    // The same record told twice, as a client hears it.
    stand_ladder(&mut cols, x, z);
    assert!(cols.has_ladders());
    let (cx, cz, ..) = footprint::quantize(x, z).unwrap();
    cols.del_solid(cx, cz, 0, 0);
    assert!(!cols.has_ladders());
    stand_ladder(&mut cols, x, z);
    cols.clear();
    assert!(!cols.has_ladders());
}

/// An animal is stopped by the wall and climbs nothing.
#[test]
fn an_animal_does_not_climb() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    let f = InputFrame {
        yaw: IN,
        pitch: 128,
        move_z: 127,
        ..InputFrame::default()
    };
    let y = r.y();
    for _ in 0..100 {
        let mut occ = r.sc.occupants();
        movement::step_scaled(SEED, haven(), &r.cols, &mut occ, &mut r.b, &f, 1.0);
    }
    assert!((r.y() - y).abs() < STEP_UP);
}

/// A blow on a ladder against a wall is the ladder's, at the weapon's body
/// damage; a blow beside it is the wall's.
#[test]
fn a_swing_at_a_ladder_on_a_wall_hits_the_ladder() {
    let mut r = Rig::at_foot(SHAPE_WALL);
    let (x, z) = ladder_xz();
    let y = floor_y() + 1.0;
    // Past the wall, from every distance a hand reaches it at.
    for back in [0.5f32, 0.62, 0.71, 0.83, 0.94] {
        for (aside, low) in [(0.0, true), (0.2, true), (0.6, false)] {
            let ray = sim_core::melee::Ray {
                o: ((x + aside) * 1000.0, y * 1000.0, (z - back) * 1000.0),
                s: (0.0, 0.0, 1500.0),
                len_mm: 1500.0,
            };
            let mut occ = r.sc.occupants();
            let hit = sim_core::melee::world_cast(SEED, haven(), &r.cols, &mut occ, &ray).2;
            assert_eq!(
                hit.map(|h| (h.deploy, h.low)),
                Some((low, low)),
                "{back} {aside}"
            );
        }
    }
}

// --- the shard --------------------------------------------------------------

const PLAYER: u32 = 1;

/// A shard with a ladder on open ground and `PLAYER` in front of it, both
/// off the real verbs. Returns the ladder's place and its foot.
fn shard() -> (World, (f32, f32), f32) {
    let mut w = World::new(SEED);
    w.combat = CombatContent::probe_fixture();
    w.deploy = DeployContent::probe_fixture();
    w.deploy.defs[1].arch = ARCH_LADDER;
    let (x, z) = sim_core::deploy::cell_center(CX, CZ);
    w.dev_spawn = Some((x, z - 1.0));
    w.tick(&[Command::Join { id: PLAYER }]);
    w.players[0].body = Body::at(SEED, haven(), x, z - 1.0);
    w.players[0].inv[0] = ItemStack {
        item: 3,
        count: 1,
        ..ItemStack::EMPTY
    };
    w.tick(&[Command::PlaceDeploy {
        id: PLAYER,
        row: 1,
        cx: CX,
        cz: CZ,
        level: 0,
        loc: LOC_PLANE,
        pose: Pose::CENTRE,
    }]);
    assert_eq!(w.deploys.len(), 1, "the ladder did not place");
    let rect = w.deploys.entries()[0].rect(ARCH_LADDER).unwrap();
    let foot = sim_core::deploy::ground_base(SEED, haven(), &rect, true);
    (w, (x, z), foot)
}

fn push(w: &mut World, seq: u16) {
    w.tick(&[Command::Input {
        id: PLAYER,
        frame: InputFrame {
            seq,
            pitch: 128,
            move_z: 127,
            ..InputFrame::default()
        },
        favour: 0,
    }]);
}

/// A rung caught at speed is a landing, and hurts like one.
#[test]
fn a_fall_caught_on_a_rung_still_hurts() {
    let (mut w, (x, z), foot) = shard();
    let hp = w.players[0].hp;
    w.players[0].body = Body {
        qx: movement::quant_xz(x),
        qy: movement::quant_y(foot + 4.0),
        qz: movement::quant_xz(z - 0.3),
        qvy: movement::quant_vel(-15.0),
        grounded: false,
    };
    push(&mut w, 2);
    let p = &w.players[0];
    assert!(!p.body.grounded && p.body.qvy == 0, "missed the rung");
    assert!(p.hp < hp);
}

/// Hands that let go: a sleeper comes down off the rungs, and the ladder a
/// loaded save holds is climbed like the one it was.
#[test]
fn a_sleeper_falls_off_and_a_loaded_ladder_climbs() {
    let (mut w, (x, z), foot) = shard();
    let up = |w: &World, i: usize| w.players[i].body.qy as f32 * POS_Y_Q - foot;
    for seq in 2..60 {
        push(&mut w, seq);
    }
    assert!(up(&w, 0) > 2.0);
    w.tick(&[Command::Leave { id: PLAYER }]);
    for _ in 0..60 {
        w.tick(&[]);
    }
    assert!(w.players[0].body.grounded && up(&w, 0) < 0.6);

    let mut buf = vec![0u8; sim_core::worldsave::WORLD_SAVE_MAX_BYTES];
    let n = w.save_world(&mut buf).expect("save");
    let mut l = World::new(SEED);
    l.combat = CombatContent::probe_fixture();
    l.deploy = w.deploy;
    l.load(&buf[..n]).expect("load");
    l.dev_spawn = Some((x, z - 1.0));
    l.tick(&[Command::Join { id: PLAYER + 1 }]);
    let slot = l.live_slot_of(PLAYER + 1).expect("joined");
    l.players[slot].body = Body::at(SEED, haven(), x, z - 1.0);
    for seq in 2..60 {
        l.tick(&[Command::Input {
            id: PLAYER + 1,
            frame: InputFrame {
                seq,
                pitch: 128,
                move_z: 127,
                ..InputFrame::default()
            },
            favour: 0,
        }]);
    }
    assert!(up(&l, slot) > 2.0, "{}", up(&l, slot));
}
