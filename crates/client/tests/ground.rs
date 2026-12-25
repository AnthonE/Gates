//! Gate: the ground mesh's tap sharing is a speed-up and nothing else.
//!
//! `terrain_mesh::heightfield` used to take nine `terrain::height` taps a
//! vertex — the centre, four for the normal's `±d` arms, and four more inside
//! `terrain::splat` for the slope, plus a tenth reading of the centre that
//! `splat` re-derived. Adjacent vertices were sampling each other's points and
//! throwing the answers away. With `generate_tangents` on top of it a 65²
//! chunk cost 28 ms, and `stream` builds one of those per frame: a dropped
//! frame every time the near ring advanced.
//!
//! It now shares those taps, under three f32 identities it checks at the
//! origin it was handed rather than assumes. **A share that is wrong does not
//! crash and does not look obviously wrong** — it shifts a normal or a splat
//! weight by one sample, which reads as slightly different ground. So the gate
//! is equality against a naive rebuild: the same arithmetic, written the slow
//! way, to the bit.
//!
//! The tangent is the one thing here that is NOT bit-equal to what it
//! replaced — mikktspace solves it off the triangles and this writes it off
//! the analytic gradient — so its gate states an angle instead, measured
//! against the solver on the same mesh.
//!
//! Headless — no GPU, no window, no shard.

#![cfg(feature = "render")]

use bevy::math::Vec3;
use bevy::mesh::{Mesh, VertexAttributeValues};
use client::render::terrain_mesh::{self, CHUNK_M, FAR_STEP, NEAR_N};
use sim_core::terrain;

/// The solved authored sites for `seed` — what `terrain::ground` needs in order
/// to know where the carve is. Memoized: `haven` is a few thousand `height`
/// taps and it is a pure function of the seed, so caching cannot change a
/// result.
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

const SEED: u64 = 0x9E37_79B9_7F4A_7C15;

/// One patch's per-vertex output, in the order the comparison walks it:
/// positions, normals, splat weights, modifiers.
///
/// **The third slot used to be the resolved colour and is now the four splat
/// weights** (2026-08-15, the splat material): the colour is resolved
/// per-pixel in `ground_splat.wgsl` and what the mesh carries is its input.
/// The fourth is new and is the half that would otherwise have gone unwatched
/// — `UV_1`'s macro break-up and waterline are derived from exactly the shared
/// taps this gate exists to check, so they belong under it.
type Attrs = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 4]>, Vec<[f32; 2]>);

/// `heightfield`'s body with every share taken back out — nine taps a vertex,
/// each from the PUBLISHED law and none of them shared. This is what the
/// optimised path has to reproduce exactly.
///
/// ⚠ **`ground`, not `height`, and this side read `height` until 2026-09-16.**
/// The mesh draws the CARVED surface — `heightfield` takes a `&Haven` and
/// every tap in it is `ground_memo` — so a naive rebuilt on raw terrain is
/// only equal to it where no site's carve reaches, and every fixture in this
/// file was such a place by accident. The inland site (`INLAND_SITES = 1`)
/// landed 30 m from the far patch's vertex 165, whose normal arm at `x − d`
/// falls 26.2 m from that site against a `blend_m` of 27.01, and the gate
/// went red for exactly the right reason with the wrong side at fault. Same
/// family as the coast-road fixture two entries up in `CLAUDE.md`: a gate can
/// be exact, bit-for-bit, and aimed at raw ground while the mesh draws carved.
fn naive(seed: u64, ox: f32, oz: f32, n: usize, step: f32, drop: f32) -> Attrs {
    let haven = hv(seed);
    let d = (step * 0.5).max(0.5);
    // Too coarse to draw a lab's pit, a mesh draws the lid over it.
    let taps = |x: f32, z: f32| {
        if step > 2.0 {
            terrain::ground_lid(seed, haven, x, z)
        } else {
            terrain::ground(seed, haven, x, z)
        }
    };
    let mut positions = Vec::with_capacity(n * n);
    let mut normals = Vec::with_capacity(n * n);
    let mut colors = Vec::with_capacity(n * n);
    let mut mods = Vec::with_capacity(n * n);
    // The cliff relief at lattice index `(i, j)`, off its 5×5 stencil of the
    // lattice — every tap fresh.
    let cx = |i: i32| ox + i as f32 * step;
    let cz = |j: i32| oz + j as f32 * step;
    let g = |i: i32, j: i32| taps(cx(i), cz(j));
    let relief = |i: i32, j: i32| {
        // `stencil_relief`'s own first test, taken early: the gate's runtime.
        let s =
            terrain_mesh::relief_slope(g(i + 1, j), g(i - 1, j), g(i, j + 1), g(i, j - 1), step);
        if s <= terrain_mesh::RELIEF_SLOPE_LO {
            return 0.0;
        }
        let mut h = [[0.0f32; 5]; 5];
        for (dj, row) in h.iter_mut().enumerate() {
            for (di, v) in row.iter_mut().enumerate() {
                *v = g(i + di as i32 - 2, j + dj as i32 - 2);
            }
        }
        terrain_mesh::stencil_relief(seed, haven, cx(i), cz(j), &h, step)
    };
    for iz in 0..n {
        for ix in 0..n {
            let x = ox + ix as f32 * step;
            let z = oz + iz as f32 * step;
            let y = taps(x, z);
            let (i, j) = (ix as i32, iz as i32);
            let r = relief(i, j);
            let drawn = if r != 0.0 { y + r } else { y };
            positions.push([x, drawn - drop, z]);

            let hx = taps(x + d, z) - taps(x - d, z);
            let hz = taps(x, z + d) - taps(x, z - d);
            let (mut nhx, mut nhz) = (hx, hz);
            let (rxp, rxm) = (relief(i + 1, j), relief(i - 1, j));
            if rxp != rxm {
                nhx += (rxp - rxm) * (d / step);
            }
            let (rzp, rzm) = (relief(i, j + 1), relief(i, j - 1));
            if rzp != rzm {
                nhz += (rzp - rzm) * (d / step);
            }
            // glam's own `normalize`, not a restatement of it: this gate is
            // about which points were sampled, and a hand-rolled reciprocal
            // would fail on a rounding difference that has nothing to do with
            // the sharing.
            let n_v = Vec3::new(-nhx, 2.0 * d, -nhz).normalize();
            normals.push([n_v.x, n_v.y, n_v.z]);

            // `splat_from` over three numbers this side resolved for itself —
            // the whole point of the comparison. `ground`, `moisture` and
            // `ground_slope` are the published laws and each takes its own
            // fresh taps (nine between them); the shipped path hands the same
            // function two numbers it already had in a shared row. What is
            // under test is whether those two are the right ones.
            //
            // It was `terrain::splat` until 2026-09-16, which resolves its own
            // RAW height and raw slope — see this function's own note. The
            // shipped path has fed `splat_from` the carved pair since the
            // carve was armed, and `terrain_mesh`'s `sl` branch says so in as
            // many words.
            //
            // At zero slope since 2026-09-28: the mesh carries the biome
            // weights and the shader decides the cliff per pixel.
            let mut w = terrain_mesh::relief_splat(
                terrain::splat_from(y, terrain::moisture(seed, x, z), 0.0),
                terrain_mesh::relief_slope(
                    g(i + 1, j),
                    g(i - 1, j),
                    g(i, j + 1),
                    g(i, j - 1),
                    step,
                ),
            );
            // …and the road, on the same guard the shipped path applies it
            // under. `road_band` is the published law rather than a rebuild of
            // it: what this side is proving is that the optimised path asks it
            // at the right POINT and under the right condition, which is the
            // failure `lattice.rs` records — a naive side that re-derives the
            // law from the function under test proves nothing about either.
            if step <= terrain::SIDE_ROAD_HALF_W {
                w = terrain::splat_road(w, terrain::road_band(seed, haven, x, z));
            }
            // …and a landmark's floor, on every mesh, as the shipped path does.
            w = terrain_mesh::floor_wear(w, sim_core::landmark::floor_sweep(&haven.marks, x, z));
            let grad = ((hx * hx + hz * hz).sqrt()) / (2.0 * d);
            colors.push(terrain_mesh::vertex_splat(w));
            mods.push(terrain_mesh::vertex_mods(y, x, z, grad));
        }
    }
    (positions, normals, colors, mods)
}

fn attrs(mesh: &Mesh) -> Attrs {
    let Some(VertexAttributeValues::Float32x3(p)) = mesh.attribute(Mesh::ATTRIBUTE_POSITION) else {
        panic!("no positions");
    };
    let Some(VertexAttributeValues::Float32x3(nn)) = mesh.attribute(Mesh::ATTRIBUTE_NORMAL) else {
        panic!("no normals");
    };
    let Some(VertexAttributeValues::Float32x4(c)) = mesh.attribute(Mesh::ATTRIBUTE_COLOR) else {
        panic!("no splat weights");
    };
    // A missing `UV_1` is the failure that would otherwise be invisible: the
    // shader reads `uv_b` for the break-up and the waterline, and a mesh
    // without it hands them whatever the slot defaults to rather than an error.
    let Some(VertexAttributeValues::Float32x2(m)) = mesh.attribute(Mesh::ATTRIBUTE_UV_1) else {
        panic!("no modifiers on UV_1");
    };
    (p.clone(), nn.clone(), c.clone(), m.clone())
}

fn tangents(mesh: &Mesh) -> Vec<[f32; 4]> {
    let Some(VertexAttributeValues::Float32x4(t)) = mesh.attribute(Mesh::ATTRIBUTE_TANGENT) else {
        panic!("no tangents");
    };
    t.clone()
}

fn compare(label: &str, ox: f32, oz: f32, n: usize, step: f32, drop: f32) {
    let (wp, wn, wc, wm) = attrs(&terrain_mesh::heightfield(
        SEED,
        hv(SEED),
        ox,
        oz,
        n,
        step,
        drop,
    ));
    let (np, nn, nc, nm) = naive(SEED, ox, oz, n, step, drop);
    assert_eq!(wp.len(), np.len(), "{label}: vertex count");
    for i in 0..np.len() {
        for ch in 0..3 {
            assert!(
                wp[i][ch].to_bits() == np[i][ch].to_bits(),
                "{label}: vertex {i} position channel {ch}: {} vs naive {}",
                wp[i][ch],
                np[i][ch]
            );
            assert!(
                wn[i][ch].to_bits() == nn[i][ch].to_bits(),
                "{label}: vertex {i} normal channel {ch}: {} vs naive {}",
                wn[i][ch],
                nn[i][ch]
            );
        }
        for ch in 0..4 {
            assert!(
                wc[i][ch].to_bits() == nc[i][ch].to_bits(),
                "{label}: vertex {i} splat weight {ch}: {} vs naive {}",
                wc[i][ch],
                nc[i][ch]
            );
        }
        for ch in 0..2 {
            assert!(
                wm[i][ch].to_bits() == nm[i][ch].to_bits(),
                "{label}: vertex {i} modifier {ch}: {} vs naive {}",
                wm[i][ch],
                nm[i][ch]
            );
        }
    }
}

/// The tangent is written in closed form instead of solved by mikktspace, and
/// this is the whole of what that trade was: **the frame, bounded against the
/// solver it replaced.**
///
/// `generate_tangents` was 12 ms of a 17 ms near chunk and 229 ms of a 415 ms
/// far mesh — once the tap sharing landed, the most expensive single thing the
/// client did. The UVs are a planar XZ projection at a constant scale, so
/// `∂P/∂u` is `(2d, hx, 0)`, which the vertex loop already holds.
///
/// Three claims, and the third is the one that could go wrong quietly:
/// the frame is orthonormal, its handedness is mikktspace's own (`w = 1` — the
/// sea hand-writes `-1` for the same parameterisation and the two disagree,
/// which is a question for someone with the game booted, not for this pass),
/// and the direction is within a stated angle of what the solver produced.
#[test]
fn the_written_tangent_is_the_frame_mikktspace_solved() {
    let step = CHUNK_M / (NEAR_N - 1) as f32;
    for (label, ox, oz, n, pitch, bound) in [
        ("near ring", 1024.0f32, 512.0f32, NEAR_N, step, 1.5f32),
        // The 8 m pitch is where a triangle-averaged tangent and an analytic
        // one have the most room to disagree, and they do — about five times
        // as much as at 1 m. The bound is set from what was measured, so it
        // is a tripwire on the trade rather than a licence to widen it.
        ("far pitch", 0.0, 0.0, 65, FAR_STEP, 5.0),
    ] {
        let ours = terrain_mesh::heightfield(SEED, hv(SEED), ox, oz, n, pitch, 0.0);
        let mut theirs = terrain_mesh::heightfield(SEED, hv(SEED), ox, oz, n, pitch, 0.0);
        theirs.remove_attribute(Mesh::ATTRIBUTE_TANGENT);
        theirs
            .generate_tangents()
            .expect("the mesh has the UVs and normals mikktspace needs");

        let (_, nor, _, _) = attrs(&ours);
        let a = tangents(&ours);
        let b = tangents(&theirs);
        let mut worst = 0.0f32;
        for i in 0..a.len() {
            let n_v = Vec3::from_array(nor[i]);
            let t = Vec3::new(a[i][0], a[i][1], a[i][2]);
            assert!(
                (t.length() - 1.0).abs() < 1e-6,
                "{label}: vertex {i} tangent is not unit ({})",
                t.length()
            );
            assert!(
                t.dot(n_v).abs() < 1e-6,
                "{label}: vertex {i} tangent is not orthogonal to its normal ({})",
                t.dot(n_v)
            );
            assert_eq!(
                a[i][3], b[i][3],
                "{label}: vertex {i} handedness disagrees with mikktspace"
            );
            let s = Vec3::new(b[i][0], b[i][1], b[i][2]).normalize();
            worst = worst.max(t.dot(s).clamp(-1.0, 1.0).acos().to_degrees());
        }
        assert!(
            worst <= bound,
            "{label}: the written tangent is {worst:.3}° off mikktspace's, over the \
             {bound}° this trade was made at"
        );
    }
}

/// The near ring: 1 m pitch, which is the pitch at which `terrain::slope`'s
/// own ±1 m arm lands on the vertex lattice. This is the path with all three
/// shares live and the one that carries the 3× — so it is the one where a
/// wrong index would be cheapest to introduce and hardest to see.
#[test]
fn the_near_ring_is_bit_identical_to_the_naive_build() {
    let step = CHUNK_M / (NEAR_N - 1) as f32;
    assert_eq!(
        step, 1.0,
        "the near ring's pitch is what puts slope on the lattice"
    );
    // Four chunk origins including the negative quadrant: `ox` is a multiple of
    // 64 and the identities are integer-exact there, but a negative origin
    // exercises the sign the guards would have to survive.
    for (cx, cz) in [(0i32, 0i32), (3, -2), (-5, 7), (16, 16)] {
        compare(
            &format!("near chunk ({cx}, {cz})"),
            cx as f32 * CHUNK_M,
            cz as f32 * CHUNK_M,
            NEAR_N,
            step,
            0.0,
        );
    }
}

/// The near ring again, on a chunk that actually crosses the coast road.
///
/// **Split from the test above because that one was green for the wrong
/// reason and this is the correction.** The four chunk origins it walks are
/// at the island's centre and past its corners; the road ring lives 600–1000 m
/// from the centre, so not one of their 16,384 vertices was ever on it. The
/// road paint landed with an equality gate over it that could not see it —
/// `CLAUDE.md`'s "three green gates over a fact nobody checked", one more
/// time.
///
/// The chunk is FOUND rather than hard-coded, for `lattice.rs`'s reason: the
/// seed decides where its own coastline is, so an origin that is on the ring
/// today is on it for one seed and quietly tests nothing for any other. The
/// count is asserted so a future change that moves the road cannot turn this
/// back into a test of empty ground.
#[test]
fn a_near_chunk_on_the_coast_road_is_bit_identical_too() {
    let step = CHUNK_M / (NEAR_N - 1) as f32;
    let c = terrain::ISLAND_SIZE * 0.5;
    // The solved ROAD, hoisted: `solve_ring` is a real solve and the sweep
    // below asks about tens of thousands of points.
    let ring = terrain::solve_ring(SEED);
    // Walk out along +x from the centre until a chunk's own vertices include
    // carriageway. The ring is a closed loop around the island, so a radial
    // walk meets it whatever the coastline does.
    let mut best: Option<(f32, f32, usize)> = None;
    let mut cx = (c / CHUNK_M).floor() as i32;
    let cz = (c / CHUNK_M).floor() as i32;
    while (cx as f32 * CHUNK_M) < terrain::ISLAND_SIZE {
        let (ox, oz) = (cx as f32 * CHUNK_M, cz as f32 * CHUNK_M);
        let mut hit = 0usize;
        for iz in 0..NEAR_N {
            for ix in 0..NEAR_N {
                let (x, z) = (ox + ix as f32 * step, oz + iz as f32 * step);
                if terrain::ring_band(&ring, x, z) == terrain::RoadBand::Carriageway {
                    hit += 1;
                }
            }
        }
        if hit > best.map_or(0, |b| b.2) {
            best = Some((ox, oz, hit));
        }
        cx += 1;
    }
    let (ox, oz, hit) = best.expect("no chunk on the +x radial holds any road");
    // A carriageway is 4 m wide and a chunk is 64 m, so a chunk the ring
    // crosses holds a few hundred of its 16,384 vertices. A handful would mean
    // the walk clipped a corner and the comparison is nearly empty again.
    assert!(
        hit >= 64,
        "the best chunk on the radial holds only {hit} carriageway vertices —          this is testing empty ground, which is the defect it was written for"
    );
    compare(
        &format!("road chunk at ({ox}, {oz}), {hit} carriageway vertices"),
        ox,
        oz,
        NEAR_N,
        step,
        0.0,
    );
}

/// **A patch the carve actually reaches into, at both pitches.**
///
/// Every other fixture in this file stands on raw ground by accident: the
/// four near chunk origins are at the island's centre and past its corners,
/// and the two far patches missed every site's blend until the inland tier
/// landed 30 m from one of them. So the carved half of `heightfield` — every
/// tap in it is `ground_memo`, not `height_memo` — was under a gate that could
/// not see it, and the naive side was quietly rebuilding a different island.
///
/// The patch is FOUND rather than written down, `CLAUDE.md`'s rule for the
/// coast-road fixture below: the seed decides where its own inland site is,
/// and the carve-touched vertex count is asserted so a site that moves cannot
/// quietly empty the fixture out.
///
/// Both pitches, because they are different code: the near ring's 1 m lattice
/// puts the slope arm on the vertex grid and takes the `grid_slope` fast
/// branch, and the far pitch's 8 m cannot, so it takes the fallback.
///
/// **Mutants, run — and one of the three survives, which is the honest half.**
/// Pointing the vertex rows at `height_memo` reddens this test and the far
/// pitch (4 others stay green); pointing the normal's shared x-arm at
/// `height_memo` does the same. But pointing the `sl` FALLBACK at
/// `terrain::slope_memo` — the exact swap the comment above that branch warns
/// against — **stays green everywhere**, and the reason is not a hole in this
/// fixture. Measured over an 81 × 81 m window on this seed's inland site:
/// 2,445 points where `ground_slope` and `slope` differ, worst |Δ| 0.0599,
/// and **zero of them change a splat byte.** A site is chosen for flatness by
/// construction, so its carve barely moves the gradient, and `splat_from`
/// quantizes to `u8`. The swap has no observable consequence at a site; a
/// fixture that reddened on it would have to be somewhere no site can be.
#[test]
fn a_patch_over_a_carved_site_is_bit_identical_too() {
    let h = hv(SEED);
    let site = h
        .minor
        .iter()
        .find(|w| w.live && w.kind == terrain::SiteKind::Inland)
        .expect("the seed's inland site — this fixture is about the carve");

    // How many of a patch's vertices have a carve under their SLOPE ARM, not
    // merely under themselves: that is the thing the fallback resolves, and a
    // vertex whose centre is carved while its arms are not would leave the
    // mutant invisible again.
    let touched = |ox: f32, oz: f32, n: usize, step: f32| {
        let mut k = 0usize;
        for iz in 0..n {
            for ix in 0..n {
                let (x, z) = (ox + ix as f32 * step, oz + iz as f32 * step);
                let carved = |px: f32, pz: f32| {
                    terrain::ground(SEED, h, px, pz).to_bits()
                        != terrain::height(SEED, px, pz).to_bits()
                };
                if carved(x + 1.0, z)
                    || carved(x - 1.0, z)
                    || carved(x, z + 1.0)
                    || carved(x, z - 1.0)
                {
                    k += 1;
                }
            }
        }
        k
    };

    // The near chunk that holds the site: the chunk grid's own cell, so this
    // is a chunk the streamer really builds and not a patch invented for the
    // test.
    let step = CHUNK_M / (NEAR_N - 1) as f32;
    let (ox, oz) = (
        (site.x / CHUNK_M).floor() * CHUNK_M,
        (site.z / CHUNK_M).floor() * CHUNK_M,
    );
    let near_hits = touched(ox, oz, NEAR_N, step);
    // The blend disc is 27.01 m across the radius and a chunk is 64 m, so a
    // chunk holding the site centre holds most of it. A handful would mean the
    // site sits in a corner and the fixture is nearly empty again.
    assert!(
        near_hits >= 512,
        "the near chunk over the inland site has only {near_hits} vertices with          a carve under a slope arm — this is testing raw ground, which is the          defect it was written for"
    );
    compare(
        &format!("near chunk over the inland site at ({ox}, {oz}), {near_hits} carved"),
        ox,
        oz,
        NEAR_N,
        step,
        0.0,
    );

    // And the far pitch, centred on the same site so the fallback runs inside
    // the carve. 65 vertices at 8 m is a 512 m span; the disc is 54 m across,
    // so the count here is tens rather than hundreds and the floor says so.
    let span = (65 - 1) as f32 * FAR_STEP;
    let (fx, fz) = (site.x - span * 0.5, site.z - span * 0.5);
    let far_hits = touched(fx, fz, 65, FAR_STEP);
    assert!(
        far_hits >= 16,
        "the far patch over the inland site has only {far_hits} vertices with a          carve under a slope arm — the fallback branch is not being exercised          inside a carve, which is the whole point of this half"
    );
    compare(
        &format!("far patch over the inland site at ({fx}, {fz}), {far_hits} carved"),
        fx,
        fz,
        65,
        FAR_STEP,
        0.15,
    );
}

/// The cliff relief moves vertices only on faces too steep to climb, so the
/// fixtures above can all sit on ground it never touches. This one is FOUND on
/// a face (the vertex count it moves is asserted), at both pitches, and also
/// pins the half of the relief that matters to the sim: no triangle touching
/// walkable ground moves, to the bit.
#[test]
fn a_patch_on_a_cliff_face_is_bit_identical_too() {
    let h = hv(SEED);
    let moved = |ox: f32, oz: f32| {
        let mut lat = terrain::Lattice::new();
        let mut k = 0usize;
        for iz in (0..NEAR_N).step_by(2) {
            for ix in (0..NEAR_N).step_by(2) {
                let (x, z) = (ox + ix as f32, oz + iz as f32);
                let y = terrain::ground(SEED, h, x, z);
                k += usize::from(terrain_mesh::drawn_y(&mut lat, SEED, h, x, z, 1.0) != y);
            }
        }
        k
    };
    let side = (terrain::ISLAND_SIZE / CHUNK_M) as i32;
    let (ox, oz, k) = (0..side * side)
        .map(|i| ((i % side) as f32 * CHUNK_M, (i / side) as f32 * CHUNK_M))
        .filter(|&(x, z)| terrain::ground_slope(SEED, h, x + 32.0, z + 32.0) > 0.4)
        .map(|(x, z)| (x, z, moved(x, z)))
        .find(|t| t.2 >= 60)
        .expect("no cliff face on the seed");
    let step = CHUNK_M / (NEAR_N - 1) as f32;
    compare(
        &format!("near chunk on a face at ({ox}, {oz}), ~{k} moved"),
        ox,
        oz,
        NEAR_N,
        step,
        0.0,
    );
    compare(
        &format!("far patch on a face at ({ox}, {oz})"),
        ox,
        oz,
        9,
        FAR_STEP,
        0.15,
    );

    // No triangle that touches walkable ground moves: every vertex within one
    // step (diagonals too) of a walkable one keeps the sim's height.
    let mesh = terrain_mesh::heightfield(SEED, h, ox, oz, NEAR_N, step, 0.0);
    let (p, _, _, _) = attrs(&mesh);
    let at = |ix: usize, iz: usize| p[iz * NEAR_N + ix];
    let mut walkable = 0usize;
    for iz in 0..NEAR_N {
        for ix in 0..NEAR_N {
            let v = at(ix, iz);
            if terrain::ground_slope(SEED, h, v[0], v[2]) >= terrain::CLIFF_SLOPE_RATIO {
                continue;
            }
            walkable += 1;
            for jz in iz.saturating_sub(1)..(iz + 2).min(NEAR_N) {
                for jx in ix.saturating_sub(1)..(ix + 2).min(NEAR_N) {
                    let w = at(jx, jz);
                    assert_eq!(
                        w[1].to_bits(),
                        terrain::ground(SEED, h, w[0], w[2]).to_bits(),
                        "({}, {}) beside walkable ({}, {}) left the sim's ground",
                        w[0],
                        w[2],
                        v[0],
                        v[2]
                    );
                }
            }
        }
    }
    assert!(
        walkable > 0 && walkable < p.len(),
        "the fixture must hold both kinds of ground"
    );
}

/// The far mesh's pitch: 8 m, where the slope arm is a quarter of a step and
/// cannot come off the lattice. Only the two normal-arm shares are live, and
/// the `grid_slope` fallback has to be the one that runs. A patch rather than
/// the whole 257² island — same code path, and this gate is about arithmetic
/// rather than about size.
#[test]
fn the_far_pitch_is_bit_identical_to_the_naive_build() {
    for (ox, oz) in [(0.0f32, 0.0f32), (512.0, 1024.0)] {
        compare(
            &format!("far patch at ({ox}, {oz})"),
            ox,
            oz,
            65,
            FAR_STEP,
            0.15,
        );
    }
}

/// **No crater round a host from far off.** A lab's pit is seventeen metres
/// across, two of the far mesh's vertices, so sampled as it is cut the ground
/// funnels down it well outside the walls. The far mesh, and what stands on
/// it, are at the host's own floor there; and the patch is the law's.
#[test]
fn the_far_mesh_draws_the_lid_over_a_lab() {
    let seed = 20_260_731;
    let h = hv(seed);
    for k in 0..sim_core::limits::MAX_LABS {
        let m = sim_core::lab::host(&h.marks, k).expect("the shipped island has every lab");
        let pit = sim_core::lab::LABS[k].pits[1].r;
        let (x, z) =
            sim_core::landmark::to_world(m, (pit[0] + pit[2]) * 0.5, (pit[1] + pit[3]) * 0.5);
        assert!(terrain::ground(seed, h, x, z) < m.y - 8.0);
        let y = terrain_mesh::far_ground_y(seed, h, x, z);
        assert!((y - m.y).abs() < 1.0, "lab {k}: {:.2} m off", y - m.y);
        let o = |v: f32| ((v / FAR_STEP).floor() - 4.0) * FAR_STEP;
        let mesh = terrain_mesh::heightfield(seed, h, o(x), o(z), 9, FAR_STEP, 0.15);
        let ours = attrs(&mesh);
        let theirs = naive(seed, o(x), o(z), 9, FAR_STEP, 0.15);
        assert_eq!(ours.0, theirs.0, "lab {k}: positions");
        assert_eq!(ours.1, theirs.1, "lab {k}: normals");
    }
}

/// An origin and a pitch nobody ships, to prove the guards are guards. A
/// fractional pitch breaks every one of the three identities (`x_{k-1} + d`
/// stops landing on `x_k − d` to the bit, and the 1 m slope arm is nowhere
/// near the lattice), so this run must take the fallbacks — and still agree.
///
/// **Both patches are deliberately on cliff-steep ground**, and the assert
/// below is what keeps them there. A wrong slope only changes a colour where
/// the slope is inside `splat`'s cliff band; run this over the flats and a
/// `grid_slope` taken at a pitch that is not 1 m compares equal, which is a
/// gate that passes for the wrong reason. Found exactly that way: the first
/// version of this test stayed green under a forced `grid_slope = true`.
#[test]
fn an_unshipped_origin_and_pitch_still_agree() {
    // `splat_from`'s cliff ramp spans tan(50°)·0.8 … ·1.2; a patch that
    // does not reach into it cannot tell two slopes apart.
    let range = |ox: f32, oz: f32, n: usize, step: f32| {
        let (mut lo, mut hi) = (f32::INFINITY, 0.0f32);
        for iz in 0..n {
            for ix in 0..n {
                let s = terrain::slope(SEED, ox + ix as f32 * step, oz + iz as f32 * step);
                lo = lo.min(s);
                hi = hi.max(s);
            }
        }
        (lo, hi)
    };
    // The banks are FOUND, the coast chunk's way: the first origin on a
    // coarse walk whose patch straddles the band. The fractional offsets
    // keep the origin off the lattice, which is the other half of the point.
    let bank = |n: usize, step: f32, skip: usize| {
        let c = terrain::ISLAND_SIZE * 0.5;
        (0..128 * 128)
            .map(|k| {
                (
                    c - 1024.0 + (k % 128) as f32 * 16.3,
                    c - 1024.0 + (k / 128) as f32 * 16.7,
                )
            })
            .filter(|&(x, z)| terrain::slope(SEED, x, z) > 0.6)
            .filter(|&(x, z)| {
                let (lo, hi) = range(x, z, n, step);
                lo < 1.19 * 1.2 && hi > 1.19 * 0.8
            })
            .nth(skip)
            .expect("no bank on the shipped seed")
    };
    let odd = bank(24, 1.7, 0);
    let sub = bank(20, 0.4, 1);
    for (label, ox, oz, n, step) in [
        ("odd pitch on a bank", odd.0, odd.1, 24usize, 1.7f32),
        ("sub-metre pitch on a bank", sub.0, sub.1, 20, 0.4),
    ] {
        let (lo, hi) = range(ox, oz, n, step);
        assert!(
            lo < 1.19 * 1.2 && hi > 1.19 * 0.8,
            "{label}: slopes {lo:.3}..{hi:.3} miss the cliff band — a wrong slope \
             would not change a single colour here"
        );
        compare(label, ox, oz, n, step, 0.0);
    }
}
