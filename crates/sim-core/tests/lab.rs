//! The labs under the island (`lab.rs`, `ARC.md` act IV).
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods
)]

use sim_core::collide::ColIndex;
use sim_core::input::{InputFrame, BTN_CROUCH, BTN_JUMP, BTN_SPRINT};
use sim_core::lab::{self, FLOOR_Y, LABS, LAB_DOOR_BIT};
use sim_core::landmark::{self, Landmark};
use sim_core::limits::{MAX_LABS, TICK_HZ};
use sim_core::mob::{self, MobContent};
use sim_core::movement::{self, quant_xz, quant_y, Body, POS_XZ_Q, POS_Y_Q};
use sim_core::nav::{Ground, Nav, NavPath};
use sim_core::occupy::Scratch;
use sim_core::terrain::{self, ScatterTable, CELL_SIZE};
use sim_core::world::{Command, World};

const SHIPPED: u64 = 20_260_731;
const SEEDS: [u64; 6] = [SHIPPED, 1, 7, 11, 42, 1234];

/// Every (seed, lab, host) these islands have.
fn labs(h: &terrain::Haven) -> Vec<(usize, Landmark)> {
    (0..MAX_LABS)
        .filter_map(|k| lab::host(&h.marks, k).map(|m| (k, *m)))
        .collect()
}

fn heading(m: &Landmark, lx: f32, lz: f32) -> u16 {
    let (wx, wz) = landmark::to_world(m, lx, lz);
    let (dx, dz) = (wx - m.x, wz - m.z);
    let best = (0..256u16)
        .max_by(|&a, &b| {
            let (ax, az) = sim_core::yaw_dir(a << 8);
            let (bx, bz) = sim_core::yaw_dir(b << 8);
            (ax * dx + az * dz).total_cmp(&(bx * dx + bz * dz))
        })
        .unwrap();
    best << 8
}

fn local(m: &Landmark, b: &Body) -> (f32, f32, f32) {
    let (x, z) = (b.qx as f32 * POS_XZ_Q, b.qz as f32 * POS_XZ_Q);
    let (lx, lz) = landmark::to_local(m, x, z);
    (lx, b.qy as f32 * POS_Y_Q - m.y, lz)
}

fn stand(m: &Landmark, lx: f32, ly: f32, lz: f32) -> Body {
    let (x, z) = landmark::to_world(m, lx, lz);
    Body {
        qx: quant_xz(x),
        qy: quant_y(m.y + ly),
        qz: quant_xz(z),
        qvy: 0,
        grounded: true,
    }
}

#[test]
fn the_shipped_island_has_every_lab_and_each_is_dry_and_under_its_own_host() {
    let h = terrain::haven(SHIPPED);
    assert_eq!(labs(&h).len(), MAX_LABS);
    for seed in SEEDS {
        let h = terrain::haven(seed);
        let have = labs(&h);
        println!(
            "seed {seed}: labs {:?}",
            have.iter()
                .map(|(k, m)| (*k, m.x as i32, m.z as i32, m.y as i32))
                .collect::<Vec<_>>()
        );
        assert!(
            have.iter().any(|(k, _)| *k == 0),
            "seed {seed}: no first lab"
        );
        for (k, m) in &have {
            let lab = &LABS[*k];
            assert_eq!(m.kind, lab.host);
            assert!(m.y >= lab.min_base_y());
            for p in lab.pits {
                let (lx, lz) = ((p.r[0] + p.r[2]) * 0.5, (p.r[1] + p.r[3]) * 0.5);
                let (x, z) = landmark::to_world(m, lx, lz);
                let g = terrain::ground(seed, &h, x, z);
                assert!((g - (m.y + p.y)).abs() < 0.01);
                assert!(g > terrain::BEACH_MAX_H);
                assert_eq!(terrain::ground_lid(seed, &h, x, z), m.y);
            }
            // The carve is the lab's alone past its reach.
            let mut bare = h;
            for mk in bare.marks.iter_mut() {
                mk.lab = 0;
            }
            for a in 0..64u16 {
                let (dx, dz) = sim_core::yaw_dir((a * 4) << 8);
                let r = landmark::LANDMARK_R_M + lab::REACH_M + 0.5;
                let (x, z) = (m.x + dx * r, m.z + dz * r);
                assert_eq!(
                    terrain::ground(seed, &h, x, z).to_bits(),
                    terrain::ground(seed, &bare, x, z).to_bits()
                );
            }
            // The apron ends inside the reach: no cliff where the lookup stops.
            for a in 0..256u16 {
                let (dx, dz) = sim_core::yaw_dir(a << 8);
                let r = landmark::LANDMARK_R_M + lab::REACH_M - 0.05;
                let (x, z) = (m.x + dx * r, m.z + dz * r);
                let d = terrain::ground(seed, &h, x, z) - terrain::ground(seed, &bare, x, z);
                assert!(
                    d.abs() < 0.02,
                    "seed {seed} lab {k}: the apron is cut off {d:.2} m deep"
                );
            }
        }
    }
}

#[test]
fn every_lab_crate_owns_its_cell_and_the_host_keeps_what_it_can() {
    let table = ScatterTable::alpha_default();
    for seed in SEEDS {
        let h = terrain::haven(seed);
        let slot = |x: f32, z: f32| {
            terrain::scatter(
                seed,
                &table,
                &h,
                (x / CELL_SIZE) as i32,
                (z / CELL_SIZE) as i32,
            )
        };
        for (k, m) in labs(&h) {
            let lab = &LABS[k];
            let mut c = 0;
            while let Some((x, y, z, _, occ)) = lab::crate_world(&m, c) {
                let s = slot(x, z);
                assert_eq!(
                    s.occupant, occ,
                    "seed {seed} lab {k}: crate {c} lost its cell"
                );
                assert_eq!((s.x, s.y, s.z), (x, y, z));
                assert!((s.y - (m.y + lab.crates[c].1)).abs() < 1e-4);
                c += 1;
            }
            assert_eq!(c, lab.crates.len());
            let mut a = 0;
            let mut vault = 0;
            while let Some((x, z, _, occ)) = landmark::anchor(&m, a) {
                let l = landmark::anchors(m.kind)[a];
                a += 1;
                let s = slot(x, z);
                let there = s.occupant == occ && s.x == x && s.z == z;
                if lab.keeps(l.0, l.1) {
                    assert!(there, "seed {seed} lab {k}: the host lost its {occ:?}");
                    assert!(
                        (s.y - m.y).abs() < 1.0,
                        "seed {seed} lab {k}: the host's {occ:?} stands at {:.2}",
                        s.y - m.y
                    );
                    vault += (occ == terrain::Occupant::Vault) as u32;
                } else {
                    assert!(!there || s.y < m.y - 3.0);
                }
            }
            assert_eq!(vault, 1, "seed {seed} lab {k}: the host's vault");
        }
    }
}

/// Nobody passes a shut door: walking, sprinting, or jumping at any moment.
#[test]
fn a_shut_door_holds_a_running_jump() {
    for seed in SEEDS {
        let mut sc = Scratch::live(seed);
        let h = sc.haven;
        let cols = ColIndex::new();
        for (k, m) in labs(&h) {
            let lab = &LABS[k];
            // The outer door from the apron, and the seal from its hall.
            let mut doors = vec![(lab.door.0, 0.0, lab.door.1 - 3.0, lab.door.1 + 1.5)];
            if let Some(b) = lab.seal {
                doors.push(((b[0] + b[3]) * 0.5, b[1], b[5] + 3.0, b[2] - 1.0));
            }
            for (n, (dx, dy, dz, past)) in doors.into_iter().enumerate() {
                let yaw = heading(&m, 0.0, if past > dz { 1.0 } else { -1.0 });
                for off in [-0.5f32, 0.0, 0.5] {
                    for at in 0..45usize {
                        for sprint in [false, true] {
                            let mut occ = sc.occupants();
                            occ.doors = if n == 0 { 0 } else { LAB_DOOR_BIT };
                            let (sx, sz) = landmark::to_world(&m, dx + off, dz);
                            let mut b = Body::at(seed, &h, sx, sz);
                            if n > 0 {
                                b.qy = quant_y(m.y + dy);
                            }
                            for t in 0..100usize {
                                let mut f = InputFrame {
                                    yaw,
                                    move_z: 127,
                                    ..InputFrame::default()
                                };
                                if sprint {
                                    f.buttons |= BTN_SPRINT;
                                }
                                if t >= at {
                                    f.buttons |= BTN_JUMP;
                                }
                                movement::step(seed, &h, &cols, &mut occ, &mut b, &f);
                                let (_, ly, lz) = local(&m, &b);
                                let through = if past > dz { lz > past } else { lz < past };
                                assert!(
                                    !through || ly > 2.0,
                                    "seed {seed} lab {k} door {n}: through a shut door at t {t} (jump at {at}, sprint {sprint}): {:?}",
                                    local(&m, &b)
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Walk a planned route from `b` to local (`gx`, `gz`), planning again when
/// one ends short. True when it arrives within `stop` of it at `gy`.
#[allow(clippy::too_many_arguments)]
fn go(
    seed: u64,
    sc: &mut Scratch<sim_core::occupy::Pristine>,
    nav: &mut Nav,
    doors: u32,
    m: &Landmark,
    b: &mut Body,
    (gx, gy, gz): (f32, f32, f32),
    stop: f32,
) -> Result<usize, String> {
    let h = sc.haven;
    let cols = ColIndex::new();
    let (wx, wz) = landmark::to_world(m, gx, gz);
    let mut path = NavPath::default();
    let mut plans = 0;
    let mut was = (b.qx, b.qz);
    for t in 0..60 * TICK_HZ as usize {
        // Stuck as a brain reads it: no ground covered in a think.
        if t % 15 == 14 {
            if (b.qx - was.0).abs() + (b.qz - was.1).abs() < 8 {
                path.clear();
            }
            was = (b.qx, b.qz);
        }
        let (lx, ly, lz) = local(m, b);
        let d = ((lx - gx).powi(2) + (lz - gz).powi(2)).sqrt();
        if d <= stop && (ly - gy).abs() < 0.9 {
            return Ok(t);
        }
        let mut occ = sc.occupants();
        occ.doors = doors;
        if !path.active() {
            plans += 1;
            if plans > 12 {
                return Err(format!(
                    "twelve routes and still at ({lx:.1}, {ly:.1}, {lz:.1})"
                ));
            }
            nav.begin_tick();
            let mut gr = Ground {
                seed,
                haven: &h,
                cols: &cols,
                occ: &mut occ,
            };
            let (x, y, z) = (
                b.qx as f32 * POS_XZ_Q,
                b.qy as f32 * POS_Y_Q,
                b.qz as f32 * POS_XZ_Q,
            );
            let plan = nav.plan(&mut gr, x, y, z, wx, wz, 40, &mut path);
            if !plan.moving() {
                return Err(format!("{plan:?} from ({lx:.1}, {ly:.1}, {lz:.1})"));
            }
        }
        let want = sim_core::nav::waypoint(&mut path, b.qx, b.qz);
        let mut f = InputFrame {
            move_z: 90,
            ..InputFrame::default()
        };
        match want {
            Some((tx, tz)) => {
                f.yaw = sim_core::nav::yaw_toward((tx - b.qx) as f32, (tz - b.qz) as f32, 0)
            }
            None => f.move_z = 0,
        }
        movement::step(seed, &h, &cols, &mut occ, b, &f);
    }
    Err(format!("a minute and still at {:?}", local(m, b)))
}

/// Every home and every crate is walked to from outside, by the island's own
/// routes, at every bearing a host may stand at, and out again.
#[test]
fn every_room_is_walked_to_from_the_island_and_back_at_any_bearing() {
    let mut nav = Nav::new();
    let open = LAB_DOOR_BIT | (0..MAX_LABS).map(lab::seal_bit).fold(0, |a, b| a | b);
    for seed in SEEDS {
        let base = terrain::haven(seed);
        for (k, _) in labs(&base) {
            let lab = &LABS[k];
            let mut bad = Vec::new();
            for yaw in [0u16, 64, 128, 192] {
                let mut sc = Scratch::live(seed);
                let i = sc
                    .haven
                    .marks
                    .iter()
                    .position(|m| m.lab as usize == k + 1)
                    .unwrap();
                sc.haven.marks[i].yaw = yaw as u8;
                let m = sc.haven.marks[i];
                let (dx, dz) = lab.door;
                // Low on the flight, the last of it under the blockhouse alone.
                let foot = (dx, -6.9, dz + 10.0);
                let mut targets: Vec<(String, (f32, f32, f32), f32)> = Vec::new();
                for (i, d) in lab.dwell.iter().enumerate() {
                    targets.push((format!("home {i}"), (d.0, d.1, d.2), 0.6));
                }
                for (i, c) in lab.crates.iter().enumerate() {
                    targets.push((format!("crate {i}"), (c.0, c.1, c.2), 3.6));
                }
                for (what, at, stop) in targets {
                    let (sx, sz) = landmark::to_world(&m, dx, dz - 4.0);
                    let mut b = Body::at(seed, &sc.haven, sx, sz);
                    let mut legs = vec![(foot, 0.8)];
                    if at.1 < FLOOR_Y - 1.0 {
                        // Down the inner flight: its head, then its foot.
                        legs.push(((-5.7, FLOOR_Y - 0.5, -0.1), 0.6));
                        legs.push(((-5.7, lab::DEEP_Y + 0.5, 3.9), 0.6));
                    }
                    legs.push((at, stop));
                    let mut back: Vec<_> = legs.iter().rev().skip(1).cloned().collect();
                    back.push(((dx, 0.0, dz - 3.0), 1.0));
                    legs.extend(back);
                    for (leg, stop) in legs {
                        if let Err(e) = go(seed, &mut sc, &mut nav, open, &m, &mut b, leg, stop) {
                            bad.push(format!("yaw {yaw}: {what}, leg to {leg:?}: {e}"));
                            break;
                        }
                    }
                }
            }
            println!("seed {seed} lab {k}: {} failures", bad.len());
            for b in bad.iter().take(12) {
                println!("   {b}");
            }
            assert!(
                bad.is_empty(),
                "seed {seed} lab {k}: {} routes failed",
                bad.len()
            );
        }
    }
}

/// Nothing leaves a lab but by its stair: bodies sent every way at once,
/// jumping and sprinting, with the outer door open and the seal both ways.
#[test]
fn a_body_thrown_about_a_lab_stays_in_it() {
    for seed in [SHIPPED, 7, 42] {
        let mut sc = Scratch::live(seed);
        let h = sc.haven;
        let cols = ColIndex::new();
        for (k, m) in labs(&h) {
            let lab = &LABS[k];
            let mut s = 0x9E37_79B9_7F4A_7C15u64 ^ seed ^ (k as u64) << 32;
            let mut r = || {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s
            };
            for (hx, hy, hz, _) in lab.dwell.iter().copied() {
                for seal_open in [false, true] {
                    let mut b = stand(&m, hx, hy, hz);
                    let in_vault = lab.seal.is_some() && hy < FLOOR_Y - 1.0 && hz < lab.vault[5];
                    let mut f = InputFrame::default();
                    for t in 0..4000usize {
                        if t % 23 == 0 {
                            let v = r();
                            f.yaw = (v as u16) & 0xFF00;
                            f.move_z = 127;
                            f.buttons = 0;
                            if v >> 20 & 3 != 0 {
                                f.buttons |= BTN_SPRINT;
                            }
                            if v >> 24 & 1 == 0 {
                                f.buttons |= BTN_JUMP;
                            }
                        }
                        let mut occ = sc.occupants();
                        // The outer door shut: the only way out is through a wall.
                        occ.doors = if seal_open { lab::seal_bit(k) } else { 0 };
                        movement::step(seed, &h, &cols, &mut occ, &mut b, &f);
                        let (lx, ly, lz) = local(&m, &b);
                        let in_pit = lab.over_pit(lx, lz, 0.0)
                            || (lx - lab.door.0).abs() < 1.3 && lz > lab.door.1;
                        assert!(
                            in_pit,
                            "seed {seed} lab {k}: out at ({lx:.2}, {ly:.2}, {lz:.2}) t {t}"
                        );
                        // A jump off the landing at most.
                        assert!(
                            ly < 1.4,
                            "seed {seed} lab {k}: up at ({lx:.2}, {ly:.2}, {lz:.2})"
                        );
                        if let (false, Some(leaf)) = (seal_open, lab.seal) {
                            let v = lab.vault;
                            let inside = ly < v[4] && lz < (leaf[2] + leaf[5]) * 0.5;
                            assert_eq!(
                                inside && ly < FLOOR_Y - 1.0,
                                in_vault,
                                "seed {seed} lab {k}: through the shut seal at ({lx:.2}, {ly:.2}, {lz:.2}) t {t}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// The host's own floor holds a body up over the cut, and a route crosses it.
#[test]
fn the_ground_over_a_lab_is_walked_as_it_was() {
    for seed in SEEDS {
        let mut sc = Scratch::live(seed);
        let h = sc.haven;
        let mut nav = Nav::new();
        for (k, m) in labs(&h) {
            let lab = &LABS[k];
            let main = lab.pits[1].r;
            let mid = ((main[0] + main[2]) * 0.5, (main[1] + main[3]) * 0.5);
            // From outside the gate or the open side, and from in front of
            // the blockhouse and beside it, to near the middle of the lid;
            // for a keep, from the court over the stair's foot too.
            let (dx, dz) = lab.door;
            let mut from = vec![(dx, dz - 1.5), (dx - 2.7, dz - 2.0), (dx + 2.3, dz - 3.5)];
            let goal = match lab.host {
                landmark::LandmarkKind::Ruin => {
                    from.extend([(-2.0, -13.5), (2.6, -8.0), (5.0, -8.2)]);
                    (0.0, 0.06, 0.0)
                }
                _ => {
                    from.push((10.0, -20.0));
                    (mid.0 + 1.0, 0.02, -7.0)
                }
            };
            for (lx, lz) in from {
                for doors in [0, LAB_DOOR_BIT] {
                    let (sx, sz) = landmark::to_world(&m, lx, lz);
                    let mut b = Body::at(seed, &h, sx, sz);
                    if lab.over_pit(lx, lz, 0.0) {
                        b.qy = sim_core::movement::quant_y(m.y + 0.06);
                    }
                    let r = go(seed, &mut sc, &mut nav, doors, &m, &mut b, goal, 1.5);
                    assert!(
                        r.is_ok(),
                        "seed {seed} lab {k} from ({lx}, {lz}), doors {doors}: {r:?}"
                    );
                }
            }
        }
    }
}

/// A dweller that came out after someone goes home down the stair, not to the
/// court over its room.
#[test]
fn a_dweller_outside_walks_home_down_the_stair() {
    let mut sc = Scratch::live(SHIPPED);
    let h = sc.haven;
    let mut nav = Nav::new();
    nav.down = true;
    for (k, m) in labs(&h) {
        let (lab, home) = (&LABS[k], LABS[k].dwell[0]);
        let (sx, sz) = landmark::to_world(&m, lab.door.0 + 1.0, lab.door.1 - 4.0);
        let mut b = Body::at(SHIPPED, &h, sx, sz);
        let to = (home.0, home.1, home.2);
        let r = go(
            SHIPPED,
            &mut sc,
            &mut nav,
            LAB_DOOR_BIT,
            &m,
            &mut b,
            to,
            0.6,
        );
        assert!(r.is_ok(), "lab {k}: {r:?}");
    }
}

/// The labs lie across the island, not round its middle, and never two
/// under one host.
#[test]
fn the_shipped_labs_lie_far_apart() {
    let have = labs(&terrain::haven(SHIPPED));
    for (i, (_, a)) in have.iter().enumerate() {
        for (_, b) in &have[..i] {
            let d = ((a.x - b.x).powi(2) + (a.z - b.z).powi(2)).sqrt();
            assert!(d > 850.0, "two labs {d:.0} m apart");
        }
    }
}

/// `mob::kind_of` answers a dweller's species from a const table beside the
/// prefabs': the two agree, and every home has a slot.
#[test]
fn the_dwellers_slots_match_their_homes() {
    let mut i = 0;
    for (k, lab) in LABS.iter().enumerate() {
        for (n, d) in lab.dwell.iter().enumerate() {
            assert_eq!(lab::dweller(i), Some((k, n, d.3)));
            assert_eq!(mob::kind_of(mob::LAB_SLOT0 + i), d.3);
            i += 1;
        }
    }
    assert_eq!(lab::dweller(i), None);
}

/// Light a work past act II: THE SEVERED GATE is open.
fn open_gate(w: &mut World) {
    use sim_core::works::{WorksContent, WORK_LIT};
    let mut wc = WorksContent::EMPTY;
    wc.count = 1;
    wc.defs[0].act = 3;
    wc.defs[0].floor = 1;
    w.works_def = wc;
    w.works.w[0].state = WORK_LIT;
    w.works.refresh(&w.works_def);
    assert!(w.works.gate_open(&w.works_def), "the Gate is not open");
}

fn dwellers(w: &World) -> impl Iterator<Item = (usize, &mob::Mob)> {
    w.mobs
        .m
        .iter()
        .enumerate()
        .filter(|(s, _)| mob::is_lab_slot(*s))
}

/// **The dwellers wait for the Gate, then keep their lab.** Enrolled and
/// shut in until THE SEVERED GATE opens; the tick it does, the labs' doors
/// stand open and every dweller is up on its own floor; half a minute on,
/// each is still in its lab. A lab this island has not got stands up none.
#[test]
fn the_dwellers_stand_up_in_their_labs_once_the_gate_opens_and_stay() {
    for seed in [SHIPPED, 11] {
        let mut w = World::new(seed);
        w.mob = MobContent::probe_fixture();
        let want: usize = labs(&w.haven)
            .iter()
            .map(|(k, _)| LABS[*k].dwell.len())
            .sum();
        for _ in 0..10 * TICK_HZ as u64 {
            w.tick(&[]);
        }
        assert_eq!(w.card_door_bits & LAB_DOOR_BIT, 0, "the labs are open");
        assert_eq!(dwellers(&w).filter(|(_, m)| m.homed).count(), want);
        assert_eq!(dwellers(&w).filter(|(_, m)| m.alive).count(), 0);

        open_gate(&mut w);
        w.tick(&[]);
        assert_ne!(w.card_door_bits & LAB_DOOR_BIT, 0);
        assert_eq!(dwellers(&w).filter(|(_, m)| m.alive).count(), want);
        for t in 0..30 * TICK_HZ as u64 {
            for (s, d) in dwellers(&w).filter(|(_, m)| m.alive) {
                let (k, n, _) = lab::dweller(s - mob::LAB_SLOT0).unwrap();
                let m = lab::host(&w.haven.marks, k).unwrap();
                let (x, y, z) = local(m, &d.body);
                if t == 0 {
                    let home = LABS[k].dwell[n];
                    assert!((y - home.1).abs() < 0.2, "dweller {s} up on another floor");
                }
                assert!(
                    LABS[k].over_pit(x, z, 0.0) && y < 0.2,
                    "seed {seed}: dweller {s} left lab {k}: ({x:.2}, {y:.2}, {z:.2})"
                );
            }
            w.tick(&[]);
        }
        assert_eq!(dwellers(&w).filter(|(_, m)| m.alive).count(), want);
    }
}

/// Somebody waiting at a lab's shut door as the Gate opens finds it lived in:
/// the walk up to the door is not the lab.
#[test]
fn a_lab_is_not_empty_for_whoever_waited_at_its_door() {
    for (k, lab) in LABS.iter().enumerate() {
        let mut w = World::new(SHIPPED);
        w.mob = MobContent::probe_fixture();
        w.tick(&[Command::Join { id: 1 }]);
        let m = *lab::host(&w.haven.marks, k).unwrap();
        let step = (lab.door.0, 0.1, lab.door.1 - 0.5);
        hold(&mut w, &m, step, 0, 0);
        open_gate(&mut w);
        hold(&mut w, &m, step, 0, 0);
        let up = dwellers(&w)
            .filter(|(s, d)| d.alive && lab::dweller(s - mob::LAB_SLOT0).unwrap().0 == k)
            .count();
        assert_eq!(up, lab.dwell.len(), "lab {k}");
    }
}

/// **Nothing down there notices a player through the rock**, nor one on
/// another level: a player on the court over the deep lab's hall, then in
/// its lower hall, draws none of the hall's dwellers; one in the hall does.
#[test]
fn a_dweller_notices_nobody_through_rock() {
    let noticed = |ly: f32| {
        let mut w = World::new(SHIPPED);
        w.mob = MobContent::probe_fixture();
        open_gate(&mut w);
        w.tick(&[Command::Join { id: 1 }]);
        let m = *lab::host(&w.haven.marks, 2).unwrap();
        // Two metres from the hall's dweller, over it or under it.
        let home = mob::LAB_SLOT0 + LABS[0].dwell.len() + LABS[1].dwell.len();
        for _ in 0..3 * TICK_HZ as u64 {
            w.players[0].body = stand(&m, -1.5, ly, -4.0);
            w.tick(&[]);
            if w.mobs.m[home].target == 0 {
                return true;
            }
        }
        false
    };
    assert!(!noticed(0.06), "noticed on the court");
    assert!(!noticed(lab::DEEP_Y), "noticed a level down");
    assert!(noticed(FLOOR_Y), "not noticed in its own hall");
}

/// A shard with the Gate open, player 1 on it, and one dweller up: dweller
/// `n` of lab `k`, alone, with nobody home in any other slot.
fn alone_with(k: usize, n: usize) -> (World, Landmark, usize) {
    let mut w = World::new(SHIPPED);
    w.mob = MobContent::probe_fixture();
    open_gate(&mut w);
    w.tick(&[Command::Join { id: 1 }]);
    let slot = mob::LAB_SLOT0 + LABS[..k].iter().map(|l| l.dwell.len()).sum::<usize>() + n;
    assert!(w.mobs.m[slot].alive);
    for (s, m) in w.mobs.m.iter_mut().enumerate() {
        if s != slot {
            m.homed = false;
            m.alive = false;
        }
    }
    let m = *lab::host(&w.haven.marks, k).unwrap();
    (w, m, slot)
}

/// One tick with player 1 held at local (`lx`, `lz`) of the lab's floor,
/// walking on the spot if `gait` says so.
fn hold(w: &mut World, m: &Landmark, at: (f32, f32, f32), gait: i8, buttons: u8) {
    w.players[0].body = stand(m, at.0, at.1, at.2);
    let seq = w.tick as u16;
    w.tick(&[Command::Input {
        id: 1,
        frame: InputFrame {
            seq,
            buttons,
            move_z: gait,
            ..InputFrame::default()
        },
        favour: 0,
    }]);
}

/// How far dweller `slot` stands from local (`lx`, `lz`), metres.
fn off(w: &World, m: &Landmark, slot: usize, at: (f32, f32, f32)) -> f32 {
    let (x, _, z) = local(m, &w.mobs.m[slot].body);
    ((x - at.0).powi(2) + (z - at.2).powi(2)).sqrt()
}

/// **The lurcher hunts by ear.** Seven metres down the corridor a player on
/// the move is run at; one standing, or walking crouched, is nobody, even
/// with a torch alight, until it walks into them.
#[test]
fn a_lurcher_hears_steps_and_nothing_else() {
    let at = (2.0, FLOOR_Y, -0.8);
    let noticed = |gait: i8, buttons: u8| {
        let (mut w, m, slot) = alone_with(1, 0);
        assert_eq!(w.mobs.m[slot].kind, mob::MOB_LURCHER);
        for _ in 0..20 * TICK_HZ {
            let near = off(&w, &m, slot, at) < 1.3;
            hold(&mut w, &m, at, gait, buttons);
            if near {
                // It roams: walked into is noticed, and rightly.
                return false;
            }
            if w.mobs.m[slot].target == 0 {
                return true;
            }
        }
        false
    };
    assert!(noticed(127, 0), "walked past it unheard");
    assert!(!noticed(0, 0), "heard standing still");
    assert!(!noticed(127, BTN_CROUCH), "heard crouched");
}

/// **It loses you when the steps stop, and comes to the last one.** Chased
/// to a few metres, a player who stops and is three metres aside a moment
/// later is forgotten inside two seconds; the lurcher goes on to where they
/// were and finds nobody.
#[test]
fn a_lurcher_loses_who_stops_and_goes_to_the_last_step() {
    let last = (2.5, FLOOR_Y, -1.6);
    let aside = (6.8, FLOOR_Y, 0.3);
    let (mut w, m, slot) = alone_with(1, 0);
    let mut t = 0;
    while w.mobs.m[slot].target != 0 || off(&w, &m, slot, last) > 4.5 {
        hold(&mut w, &m, last, 127, 0);
        t += 1;
        assert!(t < 10 * TICK_HZ, "it never came");
    }
    for _ in 0..2 * TICK_HZ {
        hold(&mut w, &m, aside, 0, 0);
    }
    assert!(
        w.mobs.m[slot].roused_until <= w.tick,
        "still after a player who stands still"
    );
    let mut nearest = f32::MAX;
    for _ in 0..4 * TICK_HZ {
        nearest = nearest.min(off(&w, &m, slot, last));
        hold(&mut w, &m, aside, 0, 0);
    }
    assert!(nearest < 1.3, "stopped {nearest:.1} m from the last step");
}

/// What a lab's dwellers hear is their own lab: a shot on the island beside
/// one or right over its rooms, inside every range, is not gone to, and one
/// in its corridor is.
#[test]
fn a_dweller_hears_its_own_lab_and_not_the_island_over_it() {
    use sim_core::noise::{Noise, Sound};
    let heard = |lx: f32, ly: f32, lz: f32| {
        let (mut w, m, slot) = alone_with(1, 0);
        let (x, z) = landmark::to_world(&m, lx, lz);
        // Somebody near enough to keep it awake, and up on the surface.
        w.players[0].body = stand(&m, 0.0, 0.1, 6.0);
        for _ in 0..TICK_HZ {
            w.noises.push(Noise {
                qx: quant_xz(x),
                qy: quant_y(m.y + ly),
                qz: quant_xz(z),
                sound: Sound::Gun,
                at: w.tick,
            });
            w.tick(&[]);
            if w.mobs.m[slot].poi_until > w.tick {
                return true;
            }
        }
        false
    };
    assert!(!heard(-4.5, 0.1, 6.0), "heard a shot on the island");
    assert!(!heard(8.0, 0.1, -1.0), "heard one through its ceiling");
    assert!(heard(8.0, FLOOR_Y, -1.0), "deaf to a shot in its corridor");
}

/// **Nothing stands up in front of a looter.** A dweller due again waits
/// while somebody awake is anywhere in its lab, and is up soon after they
/// have gone; somebody in another lab, or asleep in this one, holds nothing.
#[test]
fn a_lab_refills_once_it_is_empty() {
    let up_with = |k: usize, sleeping: bool| {
        let (mut w, _, slot) = alone_with(1, 0);
        let m = *lab::host(&w.haven.marks, k).unwrap();
        w.mobs.m[slot].alive = false;
        w.mobs.m[slot].respawn_at = w.tick;
        for _ in 0..5 * TICK_HZ {
            w.players[0].sleeping = sleeping;
            hold(&mut w, &m, (6.0, FLOOR_Y, -4.0), 0, 0);
        }
        let there = w.mobs.m[slot].alive;
        // Up the stair and away.
        for _ in 0..2 * TICK_HZ {
            hold(&mut w, &m, (0.0, 0.1, 60.0), 0, 0);
        }
        assert!(w.mobs.m[slot].alive, "the lab never refilled");
        there
    };
    assert!(!up_with(1, false), "it stood up in front of a looter");
    assert!(up_with(0, false));
    assert!(up_with(1, true));
}

/// A lurcher roams its lab and never out of the door of it, though its leash
/// is long enough to.
#[test]
fn a_lurcher_never_roams_out_of_its_lab() {
    for (k, n) in [(1, 0), (2, 3)] {
        let (mut w, m, slot) = alone_with(k, n);
        assert_eq!(w.mobs.m[slot].kind, mob::MOB_LURCHER);
        let home = LABS[k].dwell[n];
        let mut far = 0.0f32;
        for t in 0..400 * TICK_HZ {
            // On the surface over it: near enough to keep it awake, unheard.
            hold(&mut w, &m, (0.0, 0.1, 6.0), 0, 0);
            let (x, y, z) = local(&m, &w.mobs.m[slot].body);
            assert!(
                LABS[k].over_pit(x, z, 0.0),
                "lab {k}: out at ({x:.1}, {y:.1}, {z:.1}), {:?} at {t}",
                w.mobs.m[slot].state
            );
            far = far.max(off(&w, &m, slot, (home.0, home.1, home.2)));
        }
        assert!(far > 6.0, "lab {k}: it never roamed: {far:.1} m");
    }
}

/// The warden keeps close: left at the foot of the far stair it walks back
/// to its room, and on its rounds it never passes its own row's leash.
#[test]
fn the_warden_keeps_close_to_its_room() {
    let (mut w, m, slot) = alone_with(2, 4);
    assert_eq!(w.mobs.m[slot].kind, mob::MOB_WARDEN);
    let home = LABS[2].dwell[4];
    w.mobs.m[slot].body = stand(&m, 2.5, lab::DEEP_Y, 6.0);
    let reach = w.mob.def(mob::MOB_WARDEN).roam_cm as f32 * 0.01;
    for t in 0..90 * TICK_HZ {
        // Overhead on the court: near enough to keep it awake, and unheard.
        hold(&mut w, &m, (0.0, 0.1, 0.0), 0, 0);
        let d = off(&w, &m, slot, (home.0, home.1, home.2));
        assert!(
            t < 20 * TICK_HZ || d < reach + 0.5,
            "{d:.1} m from its room at tick {t}"
        );
    }
    assert!(w.mobs.m[slot].alive);
}

/// A lab's boxes collide only where the door is shut: the leaf stops a body
/// with the bit clear and not with it set, and nothing else knows the mask.
#[test]
fn only_the_door_follows_the_mask() {
    let h = terrain::haven(SHIPPED);
    for (k, m) in labs(&h) {
        let (dx, dz) = LABS[k].door;
        let stops = |doors: u32, lx: f32, lz: f32| {
            let (x, z) = landmark::to_world(&m, lx, lz);
            lab::blocks(&h.marks, doors, x, z, m.y + 0.1, 0.3, 1.7)
        };
        assert!(stops(0, dx, dz + 0.3));
        assert!(!stops(LAB_DOOR_BIT, dx, dz + 0.3));
        assert!(stops(0, dx - 2.7, dz + 5.0));
        assert!(stops(LAB_DOOR_BIT, dx - 2.7, dz + 5.0));
    }
}

/// **No bite through a partition.** A dweller held at the hall's wall is a
/// metre from the hall across it, inside a stray's reach; the line between
/// them is walled. Across a room, through a doorway and down the stair (at
/// the higher body's feet) it is not.
#[test]
fn a_bite_never_crosses_a_lab_wall() {
    let h = terrain::haven(SHIPPED);
    let m = *lab::host(&h.marks, 0).unwrap();
    let line = |a: (f32, f32), b: (f32, f32), ly: f32| {
        let (x0, z0) = landmark::to_world(&m, a.0, a.1);
        let (x1, z1) = landmark::to_world(&m, b.0, b.1);
        lab::walled(&h.marks, LAB_DOOR_BIT, x0, z0, x1, z1, m.y + ly)
    };
    // The hall's wall, and the wall between the rooms.
    assert!(line((-1.5, -0.4), (-1.5, -1.6), FLOOR_Y));
    assert!(line((-0.6, 3.5), (0.6, 3.5), FLOOR_Y));
    // Inside one room, and through the hall's west doorway.
    assert!(!line((-3.5, 3.5), (-3.5, 1.5), FLOOR_Y));
    assert!(!line((-3.8, -0.4), (-3.8, -1.6), FLOOR_Y));
    // Down the stair: two treads apart, walked at the upper one's feet.
    assert!(!line((5.7, -14.75), (5.7, -13.75), 0.1 - 0.5 * 6.0));
}

/// A drum on a keep's court over a lab stands on the court, where the
/// client draws it and an arrow is aimed, not on the pit's floor.
#[test]
fn a_drum_over_a_lab_stands_on_the_lid() {
    use sim_core::mech::{Drums, MechContent};
    use sim_core::spot::{Spot, SITE_LANDMARK0};
    let h = terrain::haven(SHIPPED);
    let m = lab::host(&h.marks, 0).unwrap();
    let mut mc = MechContent::probe_fixture();
    mc.count = 1;
    let mut spot = Spot {
        site: SITE_LANDMARK0 + m.kind as u8,
        nth: 0,
        x_cm: 0,
        y_cm: 0,
        z_cm: 0,
    };
    while sim_core::spot::world(&h, &spot).is_some_and(|p| (p.0 - m.x).abs() > 1.0) {
        spot.nth += 1;
    }
    mc.defs[0].spot = spot;
    let drums = Drums::stand(&mc, SHIPPED, &h);
    assert!(drums.n > 0);
    for d in &drums.d[..drums.n] {
        assert_eq!(d.y, m.y);
    }
}
