//! The labs under the island (`lab.rs`, `ARC.md` act IV).
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_macros,
    clippy::disallowed_methods
)]

use sim_core::collide::ColIndex;
use sim_core::input::{InputFrame, BTN_JUMP, BTN_SPRINT};
use sim_core::lab::{self, FLOOR_Y, LABS, LAB_DOOR_BIT};
use sim_core::landmark::{self, Landmark};
use sim_core::limits::{MAX_LABS, TICK_HZ};
use sim_core::movement::{self, quant_xz, quant_y, Body, POS_XZ_Q, POS_Y_Q};
use sim_core::nav::{Ground, Nav, NavPath};
use sim_core::occupy::Scratch;
use sim_core::terrain::{self, ScatterTable, CELL_SIZE};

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
                let foot = (dx, FLOOR_Y, dz + 11.3);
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
                        if !seal_open && lab.seal.is_some() {
                            let v = lab.vault;
                            let leaf = lab.seal.unwrap();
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
            // From outside the gate or the open side to near the middle of the lid.
            let from = match lab.host {
                landmark::LandmarkKind::Ruin => (-2.0, -13.5),
                _ => (10.0, -20.0),
            };
            let (sx, sz) = landmark::to_world(&m, from.0, from.1);
            let mut b = Body::at(seed, &h, sx, sz);
            let goal = match lab.host {
                landmark::LandmarkKind::Ruin => (0.0, 0.06, 0.0),
                _ => (mid.0 + 1.0, 0.02, -7.0),
            };
            let r = go(seed, &mut sc, &mut nav, 0, &m, &mut b, goal, 1.5);
            assert!(r.is_ok(), "seed {seed} lab {k}: {r:?}");
        }
    }
}
