//! The island as a pure function of the seed (TERRAIN.md). `height`, masks,
//! biomes, and the scatter pass — all integer hashes + walled float ops, so
//! native and wasm agree bit for bit. The coast road (stage 7) is below and
//! costs the goldens nothing — it reads `height`, never writes it, and the
//! golden's 256 scatter cells sit at the island center, far inside the ring.
//! The haven pad (stage 8) costs them nothing for the same reason: it is
//! placement and a veto, not a write. Its carve is the part still unbuilt.
//!
//! Numbers of record are TERRAIN.md §6; generator shape params (frequencies,
//! warp amplitude, remap LUT, scatter weights) are registered in DECISIONS.md
//! §open and pinned by `test_terrain_golden`.

use crate::fmath::{fabs, fade, floor_i32, lerp};
use crate::rng::cell_hash;

/// Island edge length in meters. 4,096 since 2026-09-28 (operator: "the
/// world as big as we can get") — Rust's own default map is ~4,000 m, and the
/// wire carries it since v80 (`protocol::POS_XZ_BITS`). It was 2,048.
pub const ISLAND_SIZE: f32 = 4096.0;
/// Sea level (TERRAIN.md §6: 0).
pub const SEA_LEVEL: f32 = 0.0;
/// Relief amplitude (TERRAIN.md §1: ~90 m).
pub const AMPLITUDE: f32 = 90.0;
/// Scatter cell size in meters (TERRAIN.md §6: 8 m).
pub const CELL_SIZE: f32 = 8.0;
/// Scatter cells per island side.
pub const CELLS_PER_SIDE: i32 = (ISLAND_SIZE / CELL_SIZE) as i32;
/// Cliff threshold as a rise/run ratio: tan(50°), authored offline —
/// no trig at runtime (TERRAIN.md §1 knob: slope > ~50°).
pub const CLIFF_SLOPE_RATIO: f32 = 1.191_753_6;

// Noise channels: independent fields from one seed (TERRAIN.md §0).
const CH_RELIEF: u32 = 0; // +octave index, 5 octaves
const CH_DETAIL: u32 = 8; // +octave index, DETAIL_OCTAVES of them
const CH_WARP_X: u32 = 16;
const CH_WARP_Z: u32 = 24;
const CH_COAST: u32 = 32;
const CH_MOIST: u32 = 40;
const CH_RIDGE: u32 = 48; // +octave index, RIDGE_OCTAVES of them
const CH_MASSIF: u32 = 56; // +0 the ranges' spur field, +2 their crest field
const CH_SCATTER: u32 = 64;
const CH_CLUMP: u32 = 72; // +octave index, 3 octaves
const CH_CLUTTER: u32 = 80; // the sub-metre ground population
const CH_COAST_BAY: u32 = 88; // the coastline's headlands and coves
const CH_SPECIES: u32 = 96; // which species a stand is painted with
const CH_PLANT: u32 = 152; // which plant the bush column grows (`plant_of`)
const CH_CACTUS: u32 = 153; // which desert shrub is a cactus (`cactus_at`)
const CH_MASSIF_PLACE: u32 = 128; // where each interior range stands
const CH_GULLY: u32 = 136; // +octave index, GULLY_OCTAVES of them
const CH_MASSIF_WARP: u32 = 144; // +0 the ranges' own warp in x, +2 in z

// Generator shape (DECISIONS.md §open: worldgen shape params, golden-pinned).
const RELIEF_FREQ: f32 = 1.0 / 600.0;
/// fBm output clusters well inside [-1, 1]; this gain stretches it so the
/// remap LUT sees its full domain and peaks actually reach the amplitude.
const RELIEF_GAIN: f32 = 2.4;
const WARP_FREQ: f32 = 1.0 / 1200.0;
const WARP_AMP: f32 = 45.0;
// Doubled with the island (4,096 m), and the wobble more than doubled: a
// bigger coast wants peninsulas and deep bays, not a wider disc.
const COAST_FREQ: f32 = 1.0 / 2200.0;
const COAST_WOBBLE: f32 = 380.0;
/// The coastline's SECOND scale — headlands and coves, where [`COAST_FREQ`]
/// alone gives lobes. **(knob)**, DECISIONS.md §open "world structure v1".
///
/// **A disc, measured.** `examples/biome_map` walks 720 radials, bisects the
/// waterline on each and reports the shore radius: mean 892 m, **sd 30.1 m**
/// — 3.4% — with the land mask's whole perimeter at 1.30x an equal-area
/// disc, and most of that 1.30 is the 8 m grid's own staircase rather than
/// structure. One 900 m wavelength on a 5,600 m circumference is one and a
/// half lobes; there is nothing at the scale a player standing on the shore
/// can see the shape of.
///
/// It is a second `fbm` rather than more octaves on the first because
/// `fbm`'s amplitude halves per octave: reaching ±40 m at 260 m of
/// wavelength through [`COAST_FREQ`] would need `COAST_WOBBLE` near 400,
/// which puts the 900 m band's own swing outside the bracket
/// `ROAD_R_MIN..ROAD_R_MAX` reserves for the ring. Two terms let the two
/// scales be priced separately, which is what they are.
const COAST_BAY_FREQ: f32 = 1.0 / 380.0;
const COAST_BAY_WOBBLE: f32 = 120.0;
pub const CONTINENT_RADIUS: f32 = 1720.0;
const COAST_EDGE_WIDTH: f32 = 240.0;
const SEA_FLOOR_DEPTH: f32 = 12.0;

// --- The shore terrace (TERRAIN.md §1 stage 4c) ---------------------------
//
// **There was no beach, and it was measured before it was fixed.** Walking
// inland from the waterline, the ground cleared 2 m in a median of **5.0 m**
// (p10 4.0, p90 7.5, over 720 radials on the shipped seed —
// `examples/biome_map`). A player swims ashore and is standing in grass two
// paces later; `biome()` classified **1.1% of land** as Beach, and the map of
// it was a few specks around inland ponds rather than a coast.
//
// The cause is arithmetic rather than a missing feature. `height` ends on
// `m * land - (1 - m) * SEA_FLOOR_DEPTH`, so near the waterline the ground's
// gradient is dominated by `dm/dr` — `fade` over `COAST_EDGE_WIDTH` — times
// `(land + SEA_FLOOR_DEPTH)`, which is ~32 m at the crossing. That is
// 0.33 m of rise per metre walked, and 2 / 0.33 is the 5 m measured.
//
// What is done about it is a **terrace**: a monotone, C¹ reshaping of the
// finished height that flattens a band above the waterline and is the
// identity outside it. Three properties make it cheap to reason about:
//
//   1. **f(0) = 0 and f'(0) = 1**, so neither the coastline nor the ground's
//      gradient AT the water moves by one bit. The land mask, `road_band`'s
//      shoreline crossings and the island's area are untouched.
//   2. **f(h) = h for h <= 0 and h >= SHORE_TERRACE_H**, so the foreshore
//      below and everything above the terrace — the shelves, the treeline,
//      the highland, the summit — are bit-for-bit where they were. There is
//      no constant offset hiding above the band: the deficit returns to zero.
//   3. **C¹ everywhere**, which is not a nicety — `render/terrain_mesh.rs`
//      takes its normal analytically from this function's gradient, so a
//      slope step is a shading line (`CLAUDE.md`'s contour-map entry). A
//      beach drawn with a crease at the water's edge would be that same
//      defect in the one place every player stands.
//
// ⚠ **The first version of this flattened the waterline itself and it was
// wrong for a reason worth keeping.** `f'(0) = K` reads as the obvious
// shape — flattest where the sand is — and it cost the road ring. The
// client's swell crests at **0.87 m** (`render/water.rs::WAVES`, four
// amplitudes summed), which is what `LAND_MIN_H` = 0.6 m is *for*: ground
// under it is washed, so nothing stands there and no road runs there.
// Dividing the gradient at h = 0 by 0.15 divided the width of that washed
// band by 0.15 too — on already-shallow shores it produced **115 m tidal
// flats** carrying nothing, and `tests/road.rs::road_ring_is_closed_on_every_bearing`
// went red on four bearings because the road's 40 m-inland point was 16 cm
// above the sea. Weakening the terrace did not fix it: the ring stayed open
// at every strength tried down to K = 0.35 (`examples/ring_open`), because
// the defect is the SHAPE and not the amount.
//
// So the flattening is spent where a beach actually keeps it. A real beach
// profile is a steep swash zone, then a flat berm, then the bluff behind it,
// and that is what the deficit below draws: the gradient is untouched at the
// water, dips to [`SHORE_TERRACE_K`] at **0.21 x H**, and is paid back by a
// shoulder above. The washed band stays 1.7 m wide where it was 1.5 m; the
// dry sand between it and the grass goes from 3.5 m to 9 m.

/// Height of the shore terrace in metres — the band above the waterline
/// inside which the ground is reshaped. **(knob)**, DECISIONS.md §open
/// "world structure v1".
///
/// **Picked off a five-point sweep against three measurements, not chosen.**
/// The pair (H, K) trades beach against buildable land, because the berm is
/// paid for by the shoulder above it, and where that shoulder LANDS is what H
/// decides. On the shipped seed (`examples/biome_map`, `slope_stats`,
/// `buildable`, `ring_open`) — beach share of land · median shore width ·
/// cliff‰ · 3x3-buildable‰, every row with the road ring closed on 512
/// bearings:
///
/// | H, K | beach | width | cliff‰ | 3x3‰ |
/// |---|---|---|---|---|
/// | none | 1.1% | 5.0 m | 17.6 | 938.2 |
/// | 9, 0.20 | 3.8% | 10.5 m | 20.2 | 905.8 |
/// | 12, 0.30 | 3.9% | 10.5 m | 20.4 | 910.7 |
/// | **16, 0.25** | **4.5%** | **11.0 m** | **21.1** | **911.4** |
/// | 12, 0.20 | 4.9% | 12.0 m | 20.9 | 898.3 |
/// | 20, 0.20 | 4.4% | 11.0 m | 22.6 | 904.8 |
///
/// The shipped pair is the one that buys the most beach per buildable cell
/// lost: **4.1x the beach area and 2.2x its width for 2.9% of the island's
/// buildable 3x3s**. H = 20 is worse on both counts at once, and the reason
/// is worth keeping — the island's height histogram puts **48% of its land
/// between 10 and 20 m**, so a terrace tall enough to land its shoulder in
/// that band charges the whole shelf for the coast.
pub const SHORE_TERRACE_H: f32 = 16.0;

/// The ground's gradient at the berm, as a fraction of what it would have
/// been — the terrace's strength. **(knob)**, DECISIONS.md §open "world
/// structure v1". Reached at `h = 0.21 * SHORE_TERRACE_H`; the gradient is
/// exactly 1 at the waterline and at the top of the band, and the shoulder
/// that pays for the berm is the same factor the other way
/// (`2 - SHORE_TERRACE_K`) at `h = 0.79 * SHORE_TERRACE_H`.
pub const SHORE_TERRACE_K: f32 = 0.25;

/// `3 * sqrt(3)` — the reciprocal of `max(u(1-u)(1-2u))`, which is `1/(6*sqrt 3)`
/// at `u = (3 - sqrt 3) / 6`. Written as a literal because wall 1's float set
/// has no `sqrt` at const-eval and this is authored offline like
/// [`CLIFF_SLOPE_RATIO`]; `tests/relief.rs` re-derives it.
const TERRACE_PEAK_RECIP: f32 = 5.196_152;

/// The terrace's deficit coefficient, derived from [`SHORE_TERRACE_K`] rather
/// than typed: the deficit's slope peaks at `C / (3 * sqrt 3)`, and the
/// gradient there is `1 - C / (3 * sqrt 3)`, so `C = (1 - K) * 3 * sqrt 3`.
/// Move the knob and the shape follows it.
const SHORE_TERRACE_C: f32 = (1.0 - SHORE_TERRACE_K) * TERRACE_PEAK_RECIP;

const _: () = {
    // Monotone: `f' = 1 - C * 2u(1-u)(1-2u)` bottoms at `1 - C/(3 sqrt 3)`,
    // which is `SHORE_TERRACE_K` by the derivation above — so the curve folds
    // back on itself exactly when the knob is set to zero or below. A fold is
    // an overhang in a heightfield, which nothing downstream can represent.
    assert!(SHORE_TERRACE_K > 0.0);
    assert!(SHORE_TERRACE_K < 1.0);
    assert!(SHORE_TERRACE_H > 0.0);
};

/// The terrace as a function of finished height, metres in and metres out.
///
/// `f(h) = h - C * H * u² * (1 - u)²` with `u = h / H`, identity outside
/// `0 <= u <= 1`. The deficit `u²(1-u)²` has value AND derivative zero at both
/// ends, which is what makes both joins C¹ with no branch that has to be
/// tested for it, and what makes the band's top a true identity rather than a
/// constant offset applied to the rest of the island.
pub fn shore_terrace(h: f32) -> f32 {
    let u = h * (1.0 / SHORE_TERRACE_H);
    if u <= 0.0 || u >= 1.0 {
        return h;
    }
    let a = u * (1.0 - u);
    h - SHORE_TERRACE_C * SHORE_TERRACE_H * a * a
}

/// The terrace's own derivative — `f'(h)`, exact and in closed form.
///
/// Published for the gate rather than for the sim: nothing in `height` calls
/// it. `tests/relief.rs` uses it to assert the properties the terrace is
/// bought for — gradient exactly 1 at the waterline and at the top of the
/// band, exactly [`SHORE_TERRACE_K`] at the berm — *as arithmetic*, instead
/// of finite-differencing the island and reading a statistic, which is the
/// difference between a gate on the mechanism and a gate on a sample
/// (`tests/contour.rs`'s lesson).
pub fn shore_terrace_slope(h: f32) -> f32 {
    let u = h * (1.0 / SHORE_TERRACE_H);
    if u <= 0.0 || u >= 1.0 {
        return 1.0;
    }
    1.0 - SHORE_TERRACE_C * 2.0 * u * (1.0 - u) * (1.0 - 2.0 * u)
}
const MOIST_FREQ: f32 = 1.0 / 240.0;
/// Octaves of the moisture channel. **Three, where it was two, and the
/// frequency above is 2.9x what it was** (DECISIONS.md §open "world structure
/// v1"). At 1/700 with two octaves the field's only scales were 700 m and
/// 350 m, which on a 2,048 m island is one and a half wavelengths: the
/// "Forest biome" came out as **three connected masses with 63-98% of all
/// forest inside one of them** (`examples/biome_map`, seeds 20260731/1/
/// 0xDEADBEEF). That is a continent, not a wood, and no density knob can
/// fix it because density is per-cell and this is the shape of the SET.
///
/// Measured on the same probe over the same three seeds, the dose-response
/// is clean and the pick is not the extreme: 1/480 gives 7-10 patches,
/// **1/240 with three octaves gives 31-36** with the largest 27-38% of the
/// forest, and 1/140 gives 102-122 patches whose largest is 12%. The last is
/// dapple — woods stop having an identity — and the maps were looked at, not
/// just the counts. Three octaves runs 240 / 120 / 60 m, so a stand has a
/// ragged border at 60 m rather than an ellipse.
const MOIST_OCTAVES: u32 = 3;
const RIDGE_FREQ: f32 = 1.0 / 220.0;
const RIDGE_AMP: f32 = 16.0;
const RIDGE_START_H: f32 = 52.0;
const RIDGE_FULL_H: f32 = 80.0;
/// Octaves of ridged noise the highland blend stacks, each weighted by the
/// one above it (Musgrave's ridged multifractal). One octave draws a single
/// scale of crest and nothing between them; three draw a crest, its spurs,
/// and the grain on the spurs, which is the shape erosion leaves.
const RIDGE_OCTAVES: u32 = 3;
/// How strongly a crest opens the octave below it. At 1.0 detail follows the
/// crest exactly and the flanks stay bare; above ~2 the weight saturates over
/// most of the field and the multifractal degenerates back into plain fBm.
const RIDGE_WEIGHT_GAIN: f32 = 1.6;

// --- Post-curve detail (TERRAIN.md §1 stage 4b) --------------------------
//
// **`remap` squashes the fine octaves along with the coarse ones, and that is
// why the shelves were billiard tables.** The curve's middle segments run at
// 14 m of height per unit of its input where its steep ones run at 259, so the
// five-octave fBm's finest scales are worth ~1.7 m on a shelf and ~30 m on a
// transition: the island's smallest legible feature was ~100 m across, and
// what relief the flats did have arrived as a step at the shelf edge. So a
// detail ladder is added AFTER the curve, where nothing can flatten it.
//
// The form is still the same five octaves it always was — the split is between
// what the curve shapes and what rides on top of it, not between two fBms.
/// Detail base wavelength, metres⁻¹ — `RELIEF_FREQ * 8`, so the ladder runs
/// 75 → 37.5 → 18.75 m.
///
/// ⚠ **18.75 m is a floor set by the renderer, not by taste.** The far
/// terrain mesh samples the ground every `FAR_STEP` = 8 m
/// (`render/terrain_mesh.rs`), so ground detail below ~16 m of wavelength is
/// past that mesh's Nyquist limit: it cannot be drawn out there, and what it
/// would do instead is alias — a shimmer that changes as the near ring swaps a
/// chunk to the far mesh. Worldgen may not author relief the client cannot
/// resolve at range.
const DETAIL_FREQ: f32 = RELIEF_FREQ * 8.0;
const DETAIL_OCTAVES: u32 = 3;
/// Detail amplitude in metres, as a modulation of `AMPLITUDE` rather than a
/// term added to it, and weighted by `shelf` **squared**:
/// `land = shelf × (AMPLITUDE + shelf × detail × DETAIL_AMP)`.
///
/// Multiplicative because `shelf` is 0 exactly at the waterline, so a detail
/// term *added* to `land` would push land below sea level in the flats and pit
/// the island with ponds the water pass has no way to draw. Multiplied,
/// **`land ≥ 0` holds by construction** for any `DETAIL_AMP < AMPLITUDE` (the
/// lakes are dug on purpose, by stage 4e under the remap's floor), and
/// the disturbance at the shoreline falls off as `shelf²` instead of being
/// uniform — **1.8 cm** at the LUT's 2.7 m contour. That is why the road ring,
/// the haven solve, the clutter waterline veto and the beach measurements all
/// kept their bands through this change without a tolerance moving.
///
/// **Squared rather than linear, and that is measured rather than pretty.**
/// Detail costs traversability, and two behavioural gates price it: the wolf
/// hunt (`server/tests/hunt.rs` — 25 m closed in 60 s) and the shelter doorway
/// (`tests/walk.rs` — a body walking in from 9 m). Under a **linear** weight
/// they hold at 8 m and **both go red at 10**. That is the buildable-shelf
/// design pushing back and it should — but a linear weight was charging the
/// LOW country for roughness the MOUNTAINS wanted, because it still puts 16%
/// of the amplitude on a 14 m shelf. Squared, that shelf keeps 2.6% and the
/// summit keeps all of it: the same two gates are green at **40 m** and the
/// hunt goes at 55.
///
/// 20 is half the last measured-green value and a third of where it breaks.
/// What buys that margin is that the island barely changes at it: slope
/// p50 0.122 → 0.127, p90 0.571 → 0.581, cliff share 17.4‰ → 17.6‰ over four
/// seeds (`examples/slope_stats`), and **buildability does not move** — 969.3‰
/// → 970.0‰ of land cells hold a foundation and 950.8‰ → 950.9‰ hold a whole
/// 3×3, worst relative change over five seeds **0.4%** (`examples/buildable`).
/// This is relief the player walks over, not relief that stops them.
const DETAIL_AMP: f32 = 20.0;

// The grove/clearing field (`clump`, DECISIONS.md §open: scatter clumping v0).
/// Base wavelength of the field in meters — the size of one grove, and of
/// one clearing. Derived from the thing it has to change rather than
/// chosen: the measurement that says our forest is an orchard counts trees
/// in a 40 m window, so the field has to be wide enough that a window sits
/// mostly inside one grove or one clearing rather than averaging several.
/// 96 m is twelve scatter cells and 2.4 windows; two octaves down it is
/// still 24 m, so a grove has an edge instead of a contour.
// The species field (`Slot::species`, DECISIONS.md §open "world structure v1").
//
// `reference/FORESTS.md` §9.3 and §8's gate 6: **species was not a sim fact.**
// Both prop rings picked a tree's mesh as `slot.yaw % pool`
// (`render/props.rs`), which has three consequences and the third is the one
// that mattered. It could not correlate with anything, because yaw is a hash
// draw. It could not be gated, because no `sim-core` test can see a client
// constant. And it tied a tree's SPECIES to its ROTATION, so turning a tree
// changed what it was — two conifers could not stand side by side facing
// different ways.
//
// What it costs to fix is one `u8` on `Slot` and one fBm read, and what it
// buys is §3.2's `Alt` mechanic: their forest paints a birch REGION, so a
// stand has an identity you can walk out of. Ours is the same idea expressed
// as a probability rather than a paint — the field sets the SHARE of the
// second species and the cell hash draws against it — so a region is
// dominated rather than pure, with mixed ground between, which is what a
// temperate forest looks like and what a hard paint cannot give.
/// Base wavelength of the species field, metres⁻¹. Wider than one wood
/// (`MOIST_FREQ` is 1/240) on purpose: a stand should be mostly one thing,
/// and a field finer than the stand would salt every wood with both.
const SPECIES_FREQ: f32 = 1.0 / 620.0;
/// Octaves — two, so a region has a ragged border rather than an ellipse.
const SPECIES_OCTAVES: u32 = 2;
/// Stretch on the fBm before it is read as a share, the job `RELIEF_GAIN` and
/// `CLUMP_GAIN` do for their fields. At 2.6 the field spends roughly a third
/// of the island at each rail — a conifer region, a broadleaf region, and
/// mixed ground between them — instead of hovering around half and half,
/// which is salt and pepper with extra steps.
const SPECIES_GAIN: f32 = 2.6;

const CLUMP_FREQ: f32 = 1.0 / 96.0;
/// `SPAWN.md` §9.3 asks for "a cheap 2–3 octave value-noise channel"; the
/// top of that range, because the third octave is what stops a clearing
/// from being an ellipse.
const CLUMP_OCTAVES: u32 = 3;
/// Stretch on the fBm before it is remapped to [0, 1] — the same job
/// `RELIEF_GAIN` does for height, for the same reason (fBm output clusters
/// well inside [-1, 1]). Above ~2.9 the field spends most of its area
/// clamped at one rail or the other, which is a stencil, not a field.
const CLUMP_GAIN: f32 = 2.4;
/// What a clearing keeps. Not zero: a bald clearing is as unlike the
/// reference as an orchard, and the roll still has to be able to put a
/// rock in one. At 0.15 the floor survives the square as 0.0225 before
/// normalization — a clearing runs at roughly a twentieth of a grove.
const CLUMP_FLOOR: f32 = 0.15;
/// Reciprocal of the island mean of the squared factor, so the field
/// redistributes density without changing how much of it there is —
/// `TERRAIN.md` §6's live-slot band is a budget, and a texture change is
/// not allowed to spend it. Derived by measurement, not chosen, and
/// `tests/scatter.rs` re-derives it independently and fails if the mean has
/// drifted off 1.0 (the same discipline `Haven::relief` carries).
///
/// Measured: the squared factor means 0.3699 / 0.3695 / 0.3692 / 0.3734 on
/// seeds 0, 1, 7 and 12345 over the 65,536-sample 8 m grid. 2.70 is the
/// reciprocal of the middle of that, and inside 1% of all four — the
/// residual is the field's own seed-to-seed wobble, which no single
/// constant can take out and which the gate's tolerance carries instead.
const CLUMP_NORM: f32 = 2.70;

/// 8 gradient directions, unit length; diagonals use the std constant
/// √2/2 — a constant, not a runtime trig call (TERRAIN.md §0).
const DIAG: f32 = core::f32::consts::FRAC_1_SQRT_2;
const GRAD8: [[f32; 2]; 8] = [
    [1.0, 0.0],
    [-1.0, 0.0],
    [0.0, 1.0],
    [0.0, -1.0],
    [DIAG, DIAG],
    [-DIAG, DIAG],
    [DIAG, -DIAG],
    [-DIAG, -DIAG],
];

// ── The lattice draw, and the memo a caller may bring to it ────────────────
//
// Every noise field below reads its four surrounding lattice corners through
// this one seam. It exists because the corner draw is the ONLY part of the
// stack a second sample can legitimately share: `cell_hash` is a pure
// function of `(seed, channel, cx, cz)`, so remembering an answer IS the
// answer — bit for bit, on both targets, with nothing to drift.
//
// **The share is worth having because a caller almost never samples once.**
// `ground_slope` is four `height` evaluations 2 m apart; `terrain_mesh`'s far
// ring is seven taps a vertex; `clutter_fill` resolves 625 cells inside one
// 16 m tile. The coarsest lattice this stack reads is 1,200 m across and the
// finest is 24 m, so a 16 m tile touches ~70 DISTINCT corner quads and draws
// them tens of thousands of times. Measured on the far mesh's own traversal:
// 99.25% of the draws are repeats.
//
// Two implementations, one copy of the arithmetic, chosen by monomorphization
// so neither pays a branch for the other:
//
//  - `Direct` hashes every corner every time. It is what this file has always
//    done and it is what every `pub fn` without a memo still does, so no
//    existing caller changes cost or answer.
//  - `Lattice` is a caller-owned, fixed-size, direct-mapped table. It
//    allocates nothing, holds no clock and spawns no thread — it is scratch,
//    the same standing `clutter_fill`'s output buffer already has (wall 2,
//    wall 3), and it is `&mut` rather than static so two threads cannot share
//    one.
//
// `tests/lattice.rs` is the gate, and it holds the only property that matters:
// the memo and the direct draw return the same f32 BITS everywhere, including
// with several seeds interleaved through one table.

/// The four corner gradient indices for one lattice quad, packed three bits
/// each: `(cx, cz)`, `(cx+1, cz)`, `(cx, cz+1)`, `(cx+1, cz+1)`.
///
/// Only the low three bits of each `cell_hash` were ever read here — the
/// `& 7` that indexes `GRAD8` — so packing four of them into a `u16` throws
/// nothing away and makes one memo slot cover a whole quad instead of a
/// corner. That is what turns four hashes into one lookup rather than four.
type Quad = u16;

#[inline(always)]
fn draw_quad(seed: u64, channel: u32, cx: i32, cz: i32) -> Quad {
    (cell_hash(seed, cx, cz, channel) & 7) as Quad
        | (((cell_hash(seed, cx + 1, cz, channel) & 7) as Quad) << 3)
        | (((cell_hash(seed, cx, cz + 1, channel) & 7) as Quad) << 6)
        | (((cell_hash(seed, cx + 1, cz + 1, channel) & 7) as Quad) << 9)
}

/// Where a noise field's corner gradients come from. See the note above.
///
/// It also carries the two other lattice draws worldgen repeats per sample —
/// the gully filter's per-cell hash and the interior ranges' layout — so a
/// caller that brings a memo brings it for those too (interior massifs v0: a
/// clutter tile on a range cost 3.5× the same tile on open ground until they
/// were memoized, because every other draw in `height` already was).
trait Corners {
    fn quad(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> Quad;
    /// The low 32 bits of `cell_hash(seed, cx, cz, channel)`.
    fn cell32(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> u32;
    /// The seed's interior ranges, which depend on nothing but the seed.
    fn massifs(&mut self, seed: u64) -> [Massif; MASSIFS];
}

/// Hash every corner, every time — the draw this file shipped before the memo
/// existed, and still the one behind every un-memoized `pub fn`.
struct Direct;

impl Corners for Direct {
    #[inline(always)]
    fn quad(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> Quad {
        draw_quad(seed, channel, cx, cz)
    }
    #[inline(always)]
    fn cell32(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> u32 {
        cell_hash(seed, cx, cz, channel) as u32
    }
    #[inline(always)]
    fn massifs(&mut self, seed: u64) -> [Massif; MASSIFS] {
        [massif(seed, 0), massif(seed, 1)]
    }
}

/// How many quads a [`Lattice`] remembers. Direct-mapped, so a power of two.
///
/// 1,024 is the measured knee on the far mesh's own traversal (257² vertices
/// at 8 m, seven `ground` taps each): 97.5% hit at 256, 99.25% at 1,024 and
/// 99.79% at 4,096, with under 1% of wall clock between the last two. It is
/// also 20 KB of slots, which is small enough to stand on a wasm build's
/// shadow stack — 1 MiB with no guard page, and a struct built in a frame is
/// how this repo has blown it before (CLAUDE.md).
pub const LATTICE_SLOTS: usize = 1024;

#[derive(Clone, Copy)]
struct LatticeSlot {
    cx: i32,
    cz: i32,
    channel: u32,
    /// Which fill this slot belongs to. A slot is live only while it matches
    /// the table's own counter, so changing seed invalidates 1,024 slots in
    /// one increment instead of a sweep — and a slot from an older seed can
    /// never be mistaken for a hit.
    epoch: u32,
    /// A `Quad` for a noise channel, or a `cell32` draw for a key carrying
    /// `CELL32_KEY` — the flag is in the key, so the two never share a slot's
    /// meaning. Widening this from `u16` cost nothing: the slot was padded to
    /// 20 bytes either way.
    val: u32,
}

/// Set on a `cell32` slot's channel key, so a hash draw and a quad draw on
/// the same channel and cell can never answer for each other.
const CELL32_KEY: u32 = 0x8000_0000;

/// A caller-owned memo of the worldgen lattice draw.
///
/// Bring one to any of the `*_memo` functions below and every corner hash it
/// has already drawn is a table lookup instead of three `splitmix64` rounds.
/// It changes no answer — see the note above the trait — so a caller adopts
/// it for speed alone and a gate can hold the two implementations equal.
///
/// **Scope it to the work, not to the frame.** The table is small on purpose:
/// what it is built to hold is the handful of quads a *locality* touches (a
/// mesh chunk, a clutter tile, a slope stencil), and a caller that jumps
/// across the island between samples will simply miss and pay the draw. One
/// per streaming pass, held in a `Local` or on the streamer's own state, is
/// the shape every caller in this tree uses.
pub struct Lattice {
    slots: [LatticeSlot; LATTICE_SLOTS],
    seed: u64,
    epoch: u32,
    /// The seed's interior ranges, live while `ranges_epoch == epoch`.
    ranges: [Massif; MASSIFS],
    ranges_epoch: u32,
}

impl Default for Lattice {
    fn default() -> Self {
        Self::new()
    }
}

impl Lattice {
    pub const fn new() -> Self {
        Self {
            slots: [LatticeSlot {
                cx: 0,
                cz: 0,
                channel: 0,
                epoch: 0,
                val: 0,
            }; LATTICE_SLOTS],
            seed: 0,
            // Slots start at epoch 0, so the table is cold at 1 without a
            // sweep. 0 is never a live epoch, which is what `reseed` protects.
            epoch: 1,
            ranges: [MASSIF_NONE; MASSIFS],
            ranges_epoch: 0,
        }
    }

    /// The memo's one lookup: `draw` runs on a miss and its answer is kept.
    #[inline(always)]
    fn memo(&mut self, seed: u64, key: u32, cx: i32, cz: i32, draw: impl FnOnce() -> u32) -> u32 {
        if self.seed != seed {
            self.reseed(seed);
        }
        let i = Self::slot_of(key, cx, cz);
        let s = self.slots[i];
        if s.epoch == self.epoch && s.cx == cx && s.cz == cz && s.channel == key {
            return s.val;
        }
        let val = draw();
        self.slots[i] = LatticeSlot {
            cx,
            cz,
            channel: key,
            epoch: self.epoch,
            val,
        };
        val
    }

    /// Which slot a quad lands in. Integer only, and deliberately cheaper than
    /// the draw it is standing in for: three multiplies and an xor-shift
    /// against `cell_hash`'s three chained `splitmix64` rounds. A collision
    /// costs a miss and never a wrong answer — the key is compared in full.
    #[inline(always)]
    fn slot_of(channel: u32, cx: i32, cz: i32) -> usize {
        let h = (cx as u32).wrapping_mul(0x9E37_79B1)
            ^ (cz as u32).wrapping_mul(0x85EB_CA77)
            ^ channel.wrapping_mul(0xC2B2_AE3D);
        ((h ^ (h >> 15)) as usize) & (LATTICE_SLOTS - 1)
    }

    /// A different world arrived. Bump the epoch so every slot goes cold at
    /// once; on the wraparound — which needs 2³² seed changes through one
    /// table and will never happen — sweep, because an epoch that came back
    /// around would resurrect another seed's answers as this seed's.
    #[inline(never)]
    fn reseed(&mut self, seed: u64) {
        self.seed = seed;
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            for s in self.slots.iter_mut() {
                s.epoch = 0;
            }
            self.ranges_epoch = 0;
            self.epoch = 1;
        }
    }
}

impl Corners for Lattice {
    #[inline(always)]
    fn quad(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> Quad {
        self.memo(seed, channel, cx, cz, || {
            draw_quad(seed, channel, cx, cz) as u32
        }) as Quad
    }
    #[inline(always)]
    fn cell32(&mut self, seed: u64, channel: u32, cx: i32, cz: i32) -> u32 {
        self.memo(seed, channel | CELL32_KEY, cx, cz, || {
            cell_hash(seed, cx, cz, channel) as u32
        })
    }
    #[inline(always)]
    fn massifs(&mut self, seed: u64) -> [Massif; MASSIFS] {
        if self.seed != seed {
            self.reseed(seed);
        }
        if self.ranges_epoch != self.epoch {
            self.ranges = [massif(seed, 0), massif(seed, 1)];
            self.ranges_epoch = self.epoch;
        }
        self.ranges
    }
}

/// Gradient noise, one octave, quintic-smoothed, output ~[-1, 1].
/// `fx`/`fz` are already frequency-scaled lattice coordinates.
///
/// The four corner gradients arrive through `Corners`, so this one body
/// serves the direct draw and the memoized one. Nothing else changed when the
/// memo landed: the corners are read `& 7` here exactly as they were read
/// `& 7` inside the old nested `corner`.
fn noise2<C: Corners>(c: &mut C, seed: u64, channel: u32, fx: f32, fz: f32) -> f32 {
    let x0 = floor_i32(fx);
    let z0 = floor_i32(fz);
    let tx = fx - x0 as f32;
    let tz = fz - z0 as f32;

    let q = c.quad(seed, channel, x0, z0);

    #[inline]
    fn corner(q: Quad, shift: u32, dx: f32, dz: f32) -> f32 {
        let g = GRAD8[((q >> shift) & 7) as usize];
        g[0] * dx + g[1] * dz
    }

    let d00 = corner(q, 0, tx, tz);
    let d10 = corner(q, 3, tx - 1.0, tz);
    let d01 = corner(q, 6, tx, tz - 1.0);
    let d11 = corner(q, 9, tx - 1.0, tz - 1.0);

    let u = fade(tx);
    let v = fade(tz);
    lerp(lerp(d00, d10, u), lerp(d01, d11, u), v) * core::f32::consts::SQRT_2
}

/// Fractal Brownian motion: `octaves` octaves, lacunarity 2, gain 0.5,
/// normalized to ~[-1, 1]. Octave index offsets the channel so octaves
/// decorrelate (TERRAIN.md §1: 5-octave fBm for relief).
fn fbm<C: Corners>(
    c: &mut C,
    seed: u64,
    channel: u32,
    x: f32,
    z: f32,
    base_freq: f32,
    octaves: u32,
) -> f32 {
    let mut sum = 0.0;
    let mut amp = 1.0;
    let mut norm = 0.0;
    let mut freq = base_freq;
    let mut o = 0;
    while o < octaves {
        sum += noise2(c, seed, channel + o, x * freq, z * freq) * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
        o += 1;
    }
    sum / norm
}

/// Height remap LUT (TERRAIN.md §1 stage 4): flattens mid-elevations into
/// buildable shelves, steepens transitions. 17 entries over n ∈ [0, 1].
///
/// **The knots are unchanged and they are the game design** — this curve is
/// what manufactures base spots and the cliffs between them. What changed is
/// only how the space *between* two knots is filled; see `remap`.
pub const REMAP_LUT: [f32; 17] = [
    0.000, 0.030, 0.060, 0.090, 0.115, 0.135, 0.150, 0.160, 0.240, 0.330, 0.370, 0.390, 0.400,
    0.520, 0.700, 0.850, 1.000,
];

/// The tangent at each knot, in the LUT's own units per segment — i.e. already
/// multiplied by the 1/16 knot spacing, so the Hermite basis below needs no
/// scale factor. Authored offline; `tests/relief.rs` re-derives it from
/// [`REMAP_LUT`] and fails on a drift, the discipline `CLIFF_SLOPE_RATIO`
/// carries.
///
/// Fritsch–Carlson: the harmonic mean of the two neighbouring secants at an
/// interior knot, capped at 3× the smaller of them. That cap is what makes the
/// interpolant **monotone with no overshoot**, which a Catmull–Rom over these
/// knots is not: the LUT holds long near-flat runs against 12× steps, and an
/// unconstrained cubic answers a step like that with a bulge above the knot —
/// a lip around every shelf, which is worse than the crease it replaced.
///
/// ⚠ **The TOP tangent is 0, and that is a requirement rather than a taste.**
/// `remap` clamps its input to [0, 1], so outside that domain the curve is a
/// constant — and a curve is C¹ across a clamp **iff its derivative is zero at
/// the rail**. The standard Fritsch–Carlson end formula gives 0.150 here, i.e.
/// 216 metres of height per unit of n meeting a flat: a hard rim at exactly
/// `AMPLITUDE` around the summit of every mountain that reaches it. Zeroing it
/// rounds the summit instead, and the gate that holds it is exact rather than
/// statistical (`tests/contour.rs`) because the *statistic* is seed-dependent
/// — islandwide peak curvature moves 0%, −3% and −14% on seeds 20260731, 1 and
/// 0xDEADBEEF, since it depends on how much of a given island reaches the rail
/// at all.
///
/// **The bottom tangent is NOT zeroed, deliberately.** It leaves a rail of the
/// same kind at `remap(0) = 0`, which is `land = 0`, which is the waterline —
/// a crease under the sea. What it buys is that `REMAP_LUT`'s first three
/// segments have equal secants, so the cubic through them is the old straight
/// line and the whole low country is bit-for-bit where it was: the road ring,
/// the haven solve, the clutter waterline veto and the beach measurements all
/// keep their bands without a tolerance moving. Zeroing it was tried and it
/// moved the coastline enough to redden four of them.
pub const REMAP_TAN: [f32; 17] = [
    0.03,
    0.03,
    0.03,
    0.027_272_7,
    0.022_222_2,
    0.017_142_9,
    0.012,
    0.017_777_8,
    0.084_705_9,
    0.055_384_6,
    0.026_666_7,
    0.013_333_3,
    0.018_461_5,
    0.144,
    0.163_636_4,
    0.15,
    0.0,
];

/// The remap curve: monotone cubic Hermite (PCHIP) through [`REMAP_LUT`].
///
/// ⚠ **This was `lerp` between the knots until 2026-08-26, and that is the
/// whole of why the island rendered as a contour map.** A piecewise-linear
/// curve is C⁰ and not C¹: its slope jumps at every one of the 16 knots, by up
/// to **12×** (knot 12, where the LUT leaves a shelf for a cliff). The
/// renderer takes its normal analytically from this function's gradient
/// (`render/terrain_mesh.rs` — "normals are analytic, never from the
/// triangulation"), so a slope jump is a *normal* jump, and a normal jump
/// along a set of constant elevation is a topographic contour line drawn on
/// the mountain in shading. Sixteen knots, sixteen rings, nested exactly the
/// way a survey map nests them. It cost nothing to find once it was drawn:
/// `examples/hillshade` renders |∇‖∇h‖| and the island came out as a
/// contour map.
///
/// Cubic Hermite is C¹ by construction — the tangent at a knot is one value
/// shared by the segments on both sides of it — so there is no crease to
/// shade. The knots themselves are untouched, and the curve stays within
/// **0.0222** of the old straight lines everywhere — 2.00 m of 90, and its
/// worst point is n = 0.979, which is 87.5 m: the whole of the deviation is
/// the summit rounding the top rail asks for. The shelves are the same
/// shelves and no base spot moved.
pub fn remap(n: f32) -> f32 {
    let t = n.clamp(0.0, 1.0) * 16.0;
    let i = floor_i32(t).clamp(0, 15) as usize;
    let u = t - i as f32;
    let u2 = u * u;
    let u3 = u2 * u;
    // Hermite basis, written out: no `powi`, wall 1's float set only.
    let h00 = 2.0 * u3 - 3.0 * u2 + 1.0;
    let h10 = u3 - 2.0 * u2 + u;
    let h01 = -2.0 * u3 + 3.0 * u2;
    let h11 = u3 - u2;
    h00 * REMAP_LUT[i] + h01 * REMAP_LUT[i + 1] + h10 * REMAP_TAN[i] + h11 * REMAP_TAN[i + 1]
}

/// Ridged multifractal in [0, 1] — the highland's fake erosion (TERRAIN.md §1
/// stage 4), and the direct analogue of what the reference game calls
/// "pseudo-erosion" (Devblog 63).
///
/// Three things happen here that `1 − |noise|` alone did not do:
///
/// - **Squared.** `(1 − |n|)²` pinches the crest and opens the valley floor,
///   which is the asymmetry erosion actually produces — a sharp divide above,
///   a wide filled trough below. `1 − |n|` is symmetric and reads as corrugation.
/// - **Weighted by the octave above.** Each octave is multiplied by the
///   previous octave's signal, so spurs and grain appear *on* the ridges and
///   the valley floors stay smooth. This is the whole of Musgrave's
///   multifractal idea and it is what separates a mountain from a crumpled
///   sheet: detail is not uniform over a landscape, it is concentrated where
///   there is relief to erode.
/// - **Three octaves**, so a summit carries a crest line, spurs off it, and
///   grain on the spurs.
///
/// The crease along each crest is deliberate and is *not* the defect `remap`
/// carries: a crest is a line following the noise's zero set — an arête, which
/// is a thing mountains have — where a contour ring is a line of constant
/// elevation, which is a thing only maps have.
fn ridged<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let mut sum = 0.0;
    let mut norm = 0.0;
    let mut amp = 1.0;
    let mut freq = RIDGE_FREQ;
    let mut weight = 1.0;
    let mut o = 0;
    while o < RIDGE_OCTAVES {
        let n = 1.0 - fabs(noise2(c, seed, CH_RIDGE + o, x * freq, z * freq));
        let s = n * n * weight;
        // `fade`d, not a bare clamp: this file's whole argument is that a
        // rail is C⁰ and a C⁰ term in a field the renderer differentiates is a
        // crease. `s * GAIN` rails wherever `s > 1/GAIN`, which is most of a
        // crest, so a bare clamp would draw one along the ridge noise's own
        // level sets — Musgrave's original does exactly that. `fade` has zero
        // slope at both ends, so both rails vanish and the weighting gets more
        // contrast at the same time, which is the direction it wanted anyway.
        weight = fade((s * RIDGE_WEIGHT_GAIN).clamp(0.0, 1.0));
        sum += s * amp;
        norm += amp;
        amp *= 0.5;
        freq *= 2.0;
        o += 1;
    }
    sum / norm
}

/// Continent mask (TERRAIN.md §1 stage 1): radial falloff, coastline
/// wobbled by low-frequency noise. 1 inland, 0 at sea.
fn continent<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let dx = x - ISLAND_SIZE * 0.5;
    let dz = z - ISLAND_SIZE * 0.5;
    let d = (dx * dx + dz * dz).sqrt();
    let wobble = fbm(c, seed, CH_COAST, x, z, COAST_FREQ, 2) * COAST_WOBBLE
        + fbm(c, seed, CH_COAST_BAY, x, z, COAST_BAY_FREQ, 2) * COAST_BAY_WOBBLE;
    let t = ((CONTINENT_RADIUS + wobble - d) / COAST_EDGE_WIDTH).clamp(0.0, 1.0);
    fade(t)
}

// ── Stage 4d: the interior massifs ─────────────────────────────────────────
//
// **The island had no mountains, and that was measured before this existed.**
// On the shipped seed 93% of the land sat under 40 m, most of it on the two
// shelves `REMAP_LUT` manufactures, and the highland was noise lumps 60–100 m
// tall with nothing joining them (`examples/terrain_stats`). A shelf is a base
// spot, which is why the curve makes them; an island that is ALL base spot is
// a pancake from every place a player stands (operator, 2026-09-23: *"our
// world is still weak terrain wise"*).
//
// So the interior gets two mountain ranges, and the rest of the island keeps
// its bits:
//
// - **Placed, then carved.** Each range is an envelope around a wandering
//   spine (`Massif`): a crest on the spine, an outline moved by a spur field,
//   peaks and cols along the crest, the whole read through its own warp so no
//   range is the primitive it was drawn as. Then a **gully filter** cuts the
//   anatomy into it (`gullies`): every octave lays stripes running DOWN the
//   slope it stands on, and each octave's slope includes the octaves before
//   it, so small gullies branch off the sides of large ones. That is the
//   drainage a hillshade reads as a mountain and a smooth envelope never is.
// - **Two ranges, opposed.** A major range and a minor one half a turn
//   apart, so the gaps between them are opposite each other. The inland
//   depot's two side roads are straight chords on opposite bearings that may
//   not cross a cliff (`solve_side_roads`, `road_corridor_clear`), and three
//   evenly spaced ranges would put a range opposite every gap.
// - **Bounded by radius, exactly.** The lift is exactly 0.0 — `land` is not
//   even touched — inside `MASSIF_R_IN` and at and beyond `MASSIF_R_OUT`. The
//   window is read off the TRUE position, so its edges are exact circles: the
//   inland site's 75 m candidates, the ring (inner reach 583 m), the haven,
//   the waystations and every spawn are the bits they were.
// - **C¹ everywhere**, for `remap`'s reason: the renderer's normal is this
//   field's gradient. The window fades are `fade`, the cross-section is
//   `t³(4 − 3t)` (zero slope at the foot and on the crest), the spine's
//   joints are a polynomial smooth-min, the gully wave is a `fade`d
//   triangle, and every gate on a gully (slope, strength) is a smoothstep.
// - **Walkable in the main.** A range whose flanks are mostly cliff is
//   scenery; `tests/massif.rs` holds the footprint's median slope and cliff
//   share, measured at p50 0.64–0.71 and 4.9–10.7 % cliff on four seeds.
// - **Paid for where it stands.** Off the window a sample pays one squared-
//   radius compare. In it, `height` is ~2× what it was (~0.95 µs against
//   ~0.46 on the gate box). A clutter tile on a range cost 2.7 ms against 1.0
//   until clutter took its slope off one corner grid per tile
//   (`clutter_slope_taps`): now ~0.9 ms on a summit and ~1.0 on a flank —
//   one tile a frame, on the frame thread. The range layout
//   and the gully hashes ride the caller's `Lattice` like every other draw,
//   the fall line is an analytic gradient rather than two more envelopes,
//   and a bounding disc skips the warp for samples no range can reach.
//
// **(knob)** Every number in this block is invented (`DECISIONS.md` §open,
// interior massifs v0).
pub const MASSIFS: usize = 2;
/// The radial window the ranges live in: zero inside `MASSIF_R_IN`, full from
/// `MASSIF_R_IN + MASSIF_R_IN_FADE` to `MASSIF_R_OUT − MASSIF_R_OUT_FADE`,
/// zero again at `MASSIF_R_OUT`. Metres from the island centre.
pub const MASSIF_R_IN: f32 = 340.0;
pub const MASSIF_R_IN_FADE: f32 = 160.0;
pub const MASSIF_R_OUT: f32 = 1060.0;
pub const MASSIF_R_OUT_FADE: f32 = 150.0;
/// Where a range's centre stands, metres from the island centre: the middle
/// of the window, so a range's flanks have room on both sides.
const MASSIF_CENTRE_R: [f32; 2] = [690.0, 720.0];
/// How far each range's bearing strays from its slot, and its spine from
/// tangential, in yaw units (65,536 a turn).
const MASSIF_JITTER: f32 = 3_000.0;
const MASSIF_TILT: f32 = 4_000.0;
/// The major range: spine half-length, envelope half-width, height (metres),
/// each drawn between the two ends.
const MAJOR_HALF_LEN: [f32; 2] = [400.0, 470.0];
const MAJOR_HALF_W: [f32; 2] = [230.0, 260.0];
const MAJOR_AMP: [f32; 2] = [80.0, 95.0];
/// The minor range, the same three.
const MINOR_HALF_LEN: [f32; 2] = [300.0, 370.0];
const MINOR_HALF_W: [f32; 2] = [180.0, 200.0];
const MINOR_AMP: [f32; 2] = [60.0, 75.0];
/// Segments in a spine, the largest turn between two of them (yaw units), and
/// the width of the fillet the smooth-min puts at a joint (metres).
const SPINE_SEGS: usize = 4;
const SPINE_TURN: f32 = 5_500.0;
const SPINE_BLEND_M: f32 = 90.0;
/// The ranges' own domain warp, on top of the relief's: amplitude (metres)
/// and frequency. 85 m at 1/330 was tried first and compresses space by 4× in
/// places, which reads as a flat-topped mesa on a range's crest.
const MASSIF_WARP_AMP: f32 = 70.0;
const MASSIF_WARP_FREQ: f32 = 1.0 / 600.0;
/// The farthest the warp can move a sample, with room: `MASSIF_WARP_AMP` on
/// each axis is √2 of it on the diagonal, and fBm is normalised to ±1 but may
/// touch it. Derived, not a knob — `massif_base`'s reach test rests on it.
const MASSIF_REACH_SLACK: f32 = MASSIF_WARP_AMP * 1.6;
/// How far the spur field moves an outline, as a share of the half-width, and
/// its frequency. Moves the outline and never the crest (`massif_base`).
const MASSIF_SPUR: f32 = 0.3;
const MASSIF_SPUR_FREQ: f32 = 1.0 / 260.0;
/// Peaks and cols: the share of a range's height the crest field may take
/// away, and its frequency.
const MASSIF_CREST: f32 = 0.35;
const MASSIF_CREST_FREQ: f32 = 1.0 / 170.0;
/// Lift over which a range takes over from the highland's own ridged crumple
/// (`RIDGE_AMP`), metres: a range carries its own anatomy, and the crumple
/// on a gullied flank only roughens the gullies.
const MASSIF_OWN_M: f32 = 40.0;
/// Gully filter: octaves, the first octave's stripe spacing (metres) and
/// depth (metres, peak to trough), and the gain per octave.
const GULLY_OCTAVES: u32 = 3;
const GULLY_CELL_M: f32 = 120.0;
const GULLY_AMP: f32 = 14.0;
const GULLY_GAIN: f32 = 0.5;
/// How much an octave's own gullies bend the next octave's fall line — what
/// makes a small gully branch off a large one rather than run beside it.
const GULLY_BRANCH: f32 = 1.3;
/// The slope band over which gullies come in: none on a crest or a flat, full
/// on a flank.
const GULLY_SLOPE_LO: f32 = 0.04;
const GULLY_SLOPE_HI: f32 = 0.45;
/// Height of range over which the gullies come in at its foot, metres.
/// `fade(t) <= t` and the octaves' half-depths sum under this, so a gully
/// never cuts below the ground the range stands on.
const GULLY_KNEE_M: f32 = 30.0;
/// Where each cell's stripe origin stands inside its cell, and the neutral
/// weight under the kernels: where few kernels reach, the stripes fade to
/// nothing instead of one kernel's edge standing alone as a wall.
const GULLY_JITTER_LO: f32 = 0.3;
const GULLY_JITTER: f32 = 0.4;
const GULLY_FLOOR_W: f32 = 0.08;
/// Kernel radius², in cells. Derived: with the jitter above, no origin outside
/// the 3×3 neighbourhood can reach a sample, so the neighbourhood is exact.
const GULLY_R2: f32 = 1.5625;

const _: () = {
    // The 3×3 walk is exact: an origin two cells over is at least
    // `2 − (LO + J)` away, one cell over at least `1 + LO`, and both must be
    // past the kernel's reach or a stripe appears at a cell edge.
    let far = 2.0 - (GULLY_JITTER_LO + GULLY_JITTER);
    let near = 1.0 + GULLY_JITTER_LO;
    assert!(far * far >= GULLY_R2 && near * near >= GULLY_R2);
    // Never more cut than there is range: the octaves' half-depths.
    assert!(GULLY_AMP * 0.5 * (1.0 + GULLY_GAIN + GULLY_GAIN * GULLY_GAIN) <= GULLY_KNEE_M);
    // The window sits inside the ring's innermost reach (600 − 5 − 12 m).
    assert!(MASSIF_R_OUT < ROAD_R_MIN - ROAD_SHOULDER_HALF_W - RING_BLEND_M);
    assert!(MASSIF_R_IN + MASSIF_R_IN_FADE < MASSIF_R_OUT - MASSIF_R_OUT_FADE);
    // Two ranges, so the gaps between them are opposite each other.
    assert!(MASSIFS == 2);
};

/// One range: its spine, its half-width's reciprocal, its height.
#[derive(Clone, Copy)]
struct Massif {
    pts: [[f32; 2]; SPINE_SEGS + 1],
    /// `1 / |segment|²`, per segment, so a distance costs no division.
    inv_len2: [f32; SPINE_SEGS],
    /// A disc holding the whole spine: every spine point is within `rad` of
    /// `centre`, so `|p − centre| − rad` is a floor under the spine distance.
    centre: [f32; 2],
    rad: f32,
    inv_w: f32,
    amp: f32,
}

/// A cold memo slot's range: never read, because `ranges_epoch` starts at 0
/// and 0 is never a live epoch.
const MASSIF_NONE: Massif = Massif {
    pts: [[0.0; 2]; SPINE_SEGS + 1],
    inv_len2: [0.0; SPINE_SEGS],
    centre: [0.0; 2],
    rad: 0.0,
    inv_w: 0.0,
    amp: 0.0,
};

/// A 16-bit unit draw off a hash, in [0, 1].
fn unit16(h: u64, shift: u32) -> f32 {
    ((h >> shift) & 0xFFFF) as f32 * (1.0 / 65_535.0)
}

/// Range `i` of the seed. Four hashes and five table lookups.
fn massif(seed: u64, i: usize) -> Massif {
    let r0 = cell_hash(seed, 0, 7, CH_MASSIF_PLACE);
    let h = cell_hash(seed, i as i32, 0, CH_MASSIF_PLACE);
    let g = cell_hash(seed, i as i32, 1, CH_MASSIF_PLACE);
    let t0 = cell_hash(seed, i as i32, 3, CH_MASSIF_PLACE);
    // One turn for the pair, so the ranges are not always at the same clock
    // faces, and each its own jitter off its slot.
    let rot = (unit16(r0, 0) * 65_535.0) as i32;
    let slot = (i as u32 * (65_536 / MASSIFS as u32)) as i32;
    let jitter = ((unit16(h, 0) * 2.0 - 1.0) * MASSIF_JITTER) as i32;
    let bearing = (rot + slot + jitter) as u16;
    let (dx, dz) = crate::yaw_lut::yaw_dir(bearing);
    let r = lerp(MASSIF_CENTRE_R[0], MASSIF_CENTRE_R[1], unit16(h, 16));
    let cx = ISLAND_SIZE * 0.5 + dx * r;
    let cz = ISLAND_SIZE * 0.5 + dz * r;
    let tilt = ((unit16(h, 32) * 2.0 - 1.0) * MASSIF_TILT) as i32;
    let (len, w, amp) = if i == 0 {
        (MAJOR_HALF_LEN, MAJOR_HALF_W, MAJOR_AMP)
    } else {
        (MINOR_HALF_LEN, MINOR_HALF_W, MINOR_AMP)
    };
    let half_len = lerp(len[0], len[1], unit16(h, 48));
    // A spine that wanders: tangential to start, each segment turning off the
    // last by up to `SPINE_TURN`, and the whole walk recentred on the range.
    let seg = 2.0 * half_len / SPINE_SEGS as f32;
    let mut pts = [[0.0f32; 2]; SPINE_SEGS + 1];
    let mut yaw = bearing as i32 + 16_384 + tilt;
    let mut j = 0;
    while j < SPINE_SEGS {
        yaw += ((unit16(t0, (j as u32 % 4) * 16) * 2.0 - 1.0) * SPINE_TURN) as i32;
        let (ux, uz) = crate::yaw_lut::yaw_dir(yaw as u16);
        pts[j + 1] = [pts[j][0] + ux * seg, pts[j][1] + uz * seg];
        j += 1;
    }
    let mx = (pts[0][0] + pts[SPINE_SEGS][0]) * 0.5 - cx;
    let mz = (pts[0][1] + pts[SPINE_SEGS][1]) * 0.5 - cz;
    let mut rad2: f32 = 0.0;
    let mut j = 0;
    while j <= SPINE_SEGS {
        pts[j] = [pts[j][0] - mx, pts[j][1] - mz];
        let (ox, oz) = (pts[j][0] - cx, pts[j][1] - cz);
        rad2 = rad2.max(ox * ox + oz * oz);
        j += 1;
    }
    let mut inv_len2 = [0.0f32; SPINE_SEGS];
    let mut j = 0;
    while j < SPINE_SEGS {
        let (ex, ez) = (pts[j + 1][0] - pts[j][0], pts[j + 1][1] - pts[j][1]);
        let l2 = ex * ex + ez * ez;
        inv_len2[j] = if l2 > 0.0 { 1.0 / l2 } else { 0.0 };
        j += 1;
    }
    Massif {
        pts,
        inv_len2,
        centre: [cx, cz],
        rad: rad2.sqrt(),
        inv_w: 1.0 / lerp(w[0], w[1], unit16(g, 0)),
        amp: lerp(amp[0], amp[1], unit16(g, 16)),
    }
}

/// Distance to one spine segment and its gradient in `(x, z)` — the unit
/// vector from the nearest point of the segment, or zero on it.
fn seg_dist_grad(a: [f32; 2], b: [f32; 2], inv_len2: f32, x: f32, z: f32) -> (f32, f32, f32) {
    let (ex, ez) = (b[0] - a[0], b[1] - a[1]);
    let t = (((x - a[0]) * ex + (z - a[1]) * ez) * inv_len2).clamp(0.0, 1.0);
    let (dx, dz) = (x - (a[0] + ex * t), z - (a[1] + ez * t));
    let d = (dx * dx + dz * dz).sqrt();
    if d > 1e-6 {
        (d, dx / d, dz / d)
    } else {
        (0.0, 0.0, 0.0)
    }
}

/// Distance to a range's spine and its gradient: the segments' distances
/// joined by a polynomial smooth-min, so a bend is a fillet and never a
/// crease. The smooth-min's own partials weight the two gradients, so the
/// gradient is as continuous across a joint as the distance is.
fn spine_dist(m: &Massif, x: f32, z: f32) -> (f32, f32, f32) {
    let p = &m.pts;
    let (mut d, mut gx, mut gz) = seg_dist_grad(p[0], p[1], m.inv_len2[0], x, z);
    let mut j = 1;
    while j < SPINE_SEGS {
        let (e, ex, ez) = seg_dist_grad(p[j], p[j + 1], m.inv_len2[j], x, z);
        let h = (SPINE_BLEND_M - fabs(d - e)).max(0.0) * (1.0 / SPINE_BLEND_M);
        // ∂smin/∂d: 1 − h/2 while `d` is the smaller, h/2 once it is not —
        // equal (½) where the two meet, which is what makes it continuous.
        let wd = if d < e { 1.0 - 0.5 * h } else { 0.5 * h };
        gx = wd * gx + (1.0 - wd) * ex;
        gz = wd * gz + (1.0 - wd) * ez;
        d = d.min(e) - h * h * SPINE_BLEND_M * 0.25;
        j += 1;
    }
    // The fillet can dip under zero right at a joint; the crest is flat to
    // first order there (`t³(4 − 3t)` at t = 1), so the clamp is C¹.
    if d > 0.0 {
        (d, gx, gz)
    } else {
        (0.0, 0.0, 0.0)
    }
}

/// `fade`'s derivative: `30 t² (1 − t)²`, zero at both rails.
fn fade_slope(t: f32) -> f32 {
    let q = t * (1.0 - t);
    30.0 * q * q
}

/// The ranges' smooth mass at a point before the gullies, and its gradient:
/// `(0, 0, 0)` outside the radial window. `(wx, wz)` is the relief's warped
/// frame.
///
/// **The gradient is analytic, and it holds three slow fields still.** The
/// gully filter needs a fall line, not a derivative exact to the bit, and the
/// spur, the crest and the ranges' own warp vary over hundreds of metres where
/// the envelope varies over tens. A forward difference at 1 m cost two more
/// envelopes — sixteen noise octaves — and was two-thirds of the stage's time.
#[allow(clippy::too_many_arguments)]
fn massif_base<C: Corners>(
    c: &mut C,
    seed: u64,
    ms: &[Massif; MASSIFS],
    x: f32,
    z: f32,
    wx: f32,
    wz: f32,
) -> (f32, f32, f32) {
    let dx = x - ISLAND_SIZE * 0.5;
    let dz = z - ISLAND_SIZE * 0.5;
    let r = (dx * dx + dz * dz).sqrt();
    if r <= MASSIF_R_IN || r >= MASSIF_R_OUT {
        return (0.0, 0.0, 0.0);
    }
    let ra = ((r - MASSIF_R_IN) / MASSIF_R_IN_FADE).clamp(0.0, 1.0);
    let rb = ((MASSIF_R_OUT - r) / MASSIF_R_OUT_FADE).clamp(0.0, 1.0);
    let radial = fade(ra) * fade(rb);
    // d(radial)/dr. Both clamps are rails of `fade`, whose slope is zero
    // there, so this is continuous across them.
    let radial_dr = fade_slope(ra) * (1.0 / MASSIF_R_IN_FADE) * fade(rb)
        - fade(ra) * fade_slope(rb) * (1.0 / MASSIF_R_OUT_FADE);
    // Reach before the warp. The warp moves a sample by at most
    // `MASSIF_WARP_AMP` on each axis, so one farther than `MASSIF_REACH_SLACK`
    // past every range's widest outline cannot be reached whatever the warp
    // says, and skips the warp and the spur. It only ever skips work whose
    // answer is exactly zero, so no value it returns moves.
    // The floor is taken off each range's bounding disc rather than its
    // spine — one root, not four segments — which is still a floor, because
    // every point of the spine lies inside the disc.
    let mut reach = false;
    let mut i = 0;
    while i < MASSIFS {
        let (ox, oz) = (wx - ms[i].centre[0], wz - ms[i].centre[1]);
        let d0 = ((ox * ox + oz * oz).sqrt() - ms[i].rad - MASSIF_REACH_SLACK).max(0.0);
        reach |= (1.0 - d0 * ms[i].inv_w) * (1.0 - MASSIF_SPUR) + MASSIF_SPUR * 1.1 > 0.0;
        i += 1;
    }
    if !reach {
        return (0.0, 0.0, 0.0);
    }
    let mx = wx + fbm(c, seed, CH_MASSIF_WARP, wx, wz, MASSIF_WARP_FREQ, 2) * MASSIF_WARP_AMP;
    let mz = wz + fbm(c, seed, CH_MASSIF_WARP + 2, wx, wz, MASSIF_WARP_FREQ, 2) * MASSIF_WARP_AMP;
    let mut sd = [(0.0f32, 0.0f32, 0.0f32); MASSIFS];
    let mut any = false;
    let mut i = 0;
    while i < MASSIFS {
        sd[i] = spine_dist(&ms[i], mx, mz);
        let near = 1.0 - sd[i].0 * ms[i].inv_w;
        // The widest the spur can take an outline, with a margin for fBm's
        // occasional excursion past 1: a sample no range can reach pays no
        // noise.
        any |= near * (1.0 - MASSIF_SPUR) + MASSIF_SPUR * 1.1 > 0.0;
        i += 1;
    }
    if !any {
        return (0.0, 0.0, 0.0);
    }
    // Read in the relief's frame, not the ranges': the spur and the crest
    // wander independently of the spine they dress.
    let spur = MASSIF_SPUR * fbm(c, seed, CH_MASSIF, wx, wz, MASSIF_SPUR_FREQ, 2);
    let crest = 1.0 - MASSIF_CREST
        + MASSIF_CREST * (0.5 + 0.5 * fbm(c, seed, CH_MASSIF + 2, wx, wz, MASSIF_CREST_FREQ, 2));
    let mut env = 0.0;
    let (mut ex, mut ez) = (0.0, 0.0);
    let mut k = 0;
    while k < MASSIFS {
        // The spur moves the outline and never the crest: on the spine `t` is
        // exactly 1 whatever the field says, so no plateau is cut. `d ≥ 0`
        // and `spur < 1`, so `t ≤ 1` and only the foot needs a clamp.
        let (d, gdx, gdz) = sd[k];
        let s = ms[k].inv_w * (1.0 - spur);
        let t = 1.0 - d * s;
        if t > 0.0 {
            // t³(4 − 3t): C² at the foot, so an outline does not draw itself,
            // and a crest rounded rather than flat.
            env += ms[k].amp * t * t * t * (4.0 - 3.0 * t);
            let k_slope = ms[k].amp * 12.0 * t * t * (1.0 - t);
            ex -= k_slope * s * gdx;
            ez -= k_slope * s * gdz;
        }
        k += 1;
    }
    let (ux, uz) = if r > 0.0 {
        (dx / r, dz / r)
    } else {
        (0.0, 0.0)
    };
    (
        radial * env * crest,
        crest * (radial * ex + env * radial_dr * ux),
        crest * (radial * ez + env * radial_dr * uz),
    )
}

/// ≈ `cos(2πm)` and its derivative in `m`: a `fade`d triangle wave, C² at the
/// crest and in the trough, which is where the `|u|` fold would otherwise put
/// a corner. Wall 1 has no trig; this needs none.
fn gully_wave(m: f32) -> (f32, f32) {
    let u = m - floor_i32(m + 0.5) as f32;
    let v = 2.0 * fabs(u);
    let dv = if u < 0.0 { -2.0 } else { 2.0 };
    let q = v * (1.0 - v);
    (1.0 - 2.0 * fade(v), -60.0 * q * q * dv)
}

/// Metres the gully filter adds at a point whose base slope is `(gx, gz)`:
/// zero-mean, so spurs rise as far as gullies sink and a range keeps its
/// height (a filter that only cut left every crest standing as a mesa).
///
/// Each octave: a 3×3 neighbourhood of jittered stripe origins, each laying a
/// `gully_wave` across the fall line through itself, blended by a C² kernel
/// over a neutral floor. The stripes run downhill; where two origins disagree
/// about the phase, the blend breaks the stripe, which is what makes a gully
/// end rather than run the length of the range.
fn gullies<C: Corners>(
    c: &mut C,
    seed: u64,
    wx: f32,
    wz: f32,
    gx: f32,
    gz: f32,
    strength: f32,
) -> f32 {
    let mut h = 0.0;
    let mut ex = 0.0;
    let mut ez = 0.0;
    let mut amp = GULLY_AMP;
    let mut cell = GULLY_CELL_M;
    let mut o = 0;
    while o < GULLY_OCTAVES {
        let sx = gx + ex * GULLY_BRANCH;
        let sz = gz + ez * GULLY_BRANCH;
        let s = (sx * sx + sz * sz).sqrt();
        let st = ((s - GULLY_SLOPE_LO) / (GULLY_SLOPE_HI - GULLY_SLOPE_LO)).clamp(0.0, 1.0);
        let mask = st * st * (3.0 - 2.0 * st) * strength;
        // A crest's fall line lays no stripe: at `mask == 0` the octave adds
        // `0 × sc / sw` with `sw ≥ GULLY_FLOOR_W`, so skipping its nine cells
        // is bit-identical. `mask > 0` also implies `s > GULLY_SLOPE_LO`, so
        // the divide by `s` below stays guarded.
        if mask > 0.0 {
            // Across the fall line, so the stripes run downhill.
            let (px, pz) = (-sz / s, sx / s);
            let fx = wx / cell;
            let fz = wz / cell;
            let ix = floor_i32(fx);
            let iz = floor_i32(fz);
            let tx = fx - ix as f32;
            let tz = fz - iz as f32;
            let mut sw = GULLY_FLOOR_W;
            let mut sc = 0.0;
            let mut sdx = 0.0;
            let mut sdz = 0.0;
            let mut j = -1;
            while j <= 1 {
                let mut i = -1;
                while i <= 1 {
                    let hsh = c.cell32(seed, CH_GULLY + o, ix + i, iz + j) as u64;
                    let ddx = tx - (i as f32 + GULLY_JITTER_LO + GULLY_JITTER * unit16(hsh, 0));
                    let ddz = tz - (j as f32 + GULLY_JITTER_LO + GULLY_JITTER * unit16(hsh, 16));
                    let d2 = ddx * ddx + ddz * ddz;
                    if d2 < GULLY_R2 {
                        let k = 1.0 - d2 * (1.0 / GULLY_R2);
                        let w = k * k * k;
                        let (cv, dc) = gully_wave(ddx * px + ddz * pz);
                        sw += w;
                        sc += w * cv;
                        sdx += w * dc * px;
                        sdz += w * dc * pz;
                    }
                    i += 1;
                }
                j += 1;
            }
            let a = amp * mask * 0.5;
            h += a * sc / sw;
            // The octave's own slope, per metre, for the next octave's fall
            // line. The kernel's own gradient is left out: this steers, it
            // does not have to be exact.
            ex += a * sdx / (sw * cell);
            ez += a * sdz / (sw * cell);
        }
        amp *= GULLY_GAIN;
        cell *= 0.5;
        o += 1;
    }
    h
}

/// Metres the interior ranges add at `(x, z)`: exactly 0.0 outside the radial
/// window, and wherever no range reaches.
fn massif_lift<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32, wx: f32, wz: f32) -> f32 {
    let dx = x - ISLAND_SIZE * 0.5;
    let dz = z - ISLAND_SIZE * 0.5;
    let r2 = dx * dx + dz * dz;
    if r2 <= MASSIF_R_IN * MASSIF_R_IN || r2 >= MASSIF_R_OUT * MASSIF_R_OUT {
        return 0.0;
    }
    let ms = c.massifs(seed);
    let (b, gx, gz) = massif_base(c, seed, &ms, x, z, wx, wz);
    if b <= 0.0 {
        return 0.0;
    }
    let strength = fade((b * (1.0 / GULLY_KNEE_M)).clamp(0.0, 1.0));
    b + gullies(c, seed, wx, wz, gx, gz, strength)
}

/// [`massif_lift`] at a world point: what the interior ranges add there.
///
/// Published for the gate and the probes, never read by the sim:
/// `tests/massif.rs` holds the window exact and the ranges walkable with it,
/// and `examples/massif_stats` measures a seed's ranges.
pub fn massif_lift_at(seed: u64, x: f32, z: f32) -> f32 {
    let c = &mut Direct;
    let wx = x + fbm(c, seed, CH_WARP_X, x, z, WARP_FREQ, 2) * WARP_AMP;
    let wz = z + fbm(c, seed, CH_WARP_Z, x, z, WARP_FREQ, 2) * WARP_AMP;
    massif_lift(c, seed, x, z, wx, wz)
}

// ── Stage 4e: the lakes ────────────────────────────────────────────────────
//
// **Inland, the relief's lowest basins were dead-flat plains at exactly sea
// level.** `remap` clamps its input at 0, so wherever the relief falls under
// that floor `land` is exactly 0.0 — on the shipped seed, 123,000 m² of
// inland ground in eleven basins, the biggest 55,000 m². The sea is drawn at
// `SEA_LEVEL`, the same height, so the two surfaces fought for the depth
// buffer in jagged triangles out to the horizon, and the wade rule slowed a
// player across the whole plain while it looked dry.
//
// The reference had the same seam and its answer is the one taken here:
// lakes are basins carved into the terrain and filled with water, and the
// sea is told apart from them (`reference/WATER.md`). So under the floor the
// curve keeps going down instead of stopping: the carve leaves `n = 0` at the
// remap's own slope, which makes the lake shore C¹ with the land above it —
// a clean waterline instead of a crease — and eases out to
// [`LAKE_DEPTH_M`]. For `n >= 0` it is exactly 0.0, so everywhere outside a
// basin, the coastline included, is the bits it was.

/// The deepest a lake gets, metres — the carve's asymptote. **(knob)**
pub const LAKE_DEPTH_M: f32 = 6.0;

/// Metres of land per unit of remap input at its floor: `REMAP_TAN[0]` is per
/// 1/16 segment, so ×16, then ×[`AMPLITUDE`]. The carve leaves the floor at
/// exactly this rate, which is what makes the lake shore C¹.
const LAKE_RATE: f32 = REMAP_TAN[0] * 16.0 * AMPLITUDE;

/// How deep the lake carve is at remap input `n`, metres. 0 for `n >= 0`;
/// below, a rational ease (`D·s / sqrt(D² + s²)`, slope 1 at the floor) —
/// wall 1's float set, no `exp`.
fn lake_carve(n: f32) -> f32 {
    if n >= 0.0 {
        return 0.0;
    }
    let s = -n * LAKE_RATE;
    LAKE_DEPTH_M * s / (LAKE_DEPTH_M * LAKE_DEPTH_M + s * s).sqrt()
}

/// The authoritative height function: TERRAIN.md §1 stages 1–4 composed.
pub fn height(seed: u64, x: f32, z: f32) -> f32 {
    height_in(&mut Direct, seed, x, z)
}

/// [`height`] against a caller-owned [`Lattice`]. Same bits, fewer hashes.
pub fn height_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    height_in(lat, seed, x, z)
}

/// [`height`], and how much of the water standing over the point is **open
/// sea rather than lake**, 0..1 — 1 over dry land and the whole sea, 0 in an
/// inland lake, between in a lagoon where a basin meets the shelf. The
/// reference's "ocean vs. lake analysis" without a flood fill: the lake's
/// share of the water column falls out of the same arithmetic as the height.
///
/// Presentation reads it (the swell and the surf stay off a lake); the sim's
/// water rules are all `height < SEA_LEVEL` and do not.
pub fn height_open(seed: u64, x: f32, z: f32) -> (f32, f32) {
    open_of(height_parts_in(&mut Direct, seed, x, z))
}

/// [`height_open`] against a caller-owned [`Lattice`].
pub fn height_open_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> (f32, f32) {
    open_of(height_parts_in(lat, seed, x, z))
}

fn open_of((h, lake): (f32, f32)) -> (f32, f32) {
    let depth = SEA_LEVEL - h;
    if depth <= 0.0 || lake <= 0.0 {
        return (h, 1.0);
    }
    (h, (1.0 - lake / depth).clamp(0.0, 1.0))
}

fn height_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    height_parts_in(c, seed, x, z).0
}

/// The height, and how many metres of the water over it the lake carve dug.
fn height_parts_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> (f32, f32) {
    let wx = x + fbm(c, seed, CH_WARP_X, x, z, WARP_FREQ, 2) * WARP_AMP;
    let wz = z + fbm(c, seed, CH_WARP_Z, x, z, WARP_FREQ, 2) * WARP_AMP;

    let relief = fbm(c, seed, CH_RELIEF, wx, wz, RELIEF_FREQ, 5);
    let n = relief * RELIEF_GAIN * 0.5 + 0.5;
    let shelfed = remap(n);

    // Stage 4b: the detail the curve flattened, added back where it cannot be
    // flattened. `shelfed` is 0 at the waterline, so this cannot dig a pond,
    // and it is strongest on the high ground.
    let detail = fbm(c, seed, CH_DETAIL, wx, wz, DETAIL_FREQ, DETAIL_OCTAVES);
    let mut land = shelfed * (AMPLITUDE + shelfed * detail * DETAIL_AMP);

    // Stage 4e: the lakes — the basins under the remap's floor, carved.
    let carve = lake_carve(n);
    land -= carve;

    // Stage 4d: the interior ranges. Outside their window the lift is exactly
    // 0.0 and `land` is not touched, so the coast, the ring and the inland
    // site's near candidates are the bits they were.
    let lift = massif_lift(c, seed, x, z, wx, wz);
    let mut own = 0.0;
    if lift > 0.0 {
        land += lift;
        own = fade((lift * (1.0 / MASSIF_OWN_M)).clamp(0.0, 1.0));
    }

    // Ridged blend above the treeline: fakes erosion, no simulation.
    //
    // ⚠ The gate is `fade`d and was a bare `clamp`. A linear ramp is C⁰ at
    // both its ends, so the two rails put a crease at exactly `RIDGE_START_H`
    // and `RIDGE_FULL_H` — two more contour rings, on the two elevations most
    // likely to be looked at. `fade` is quintic with zero first *and* second
    // derivative at 0 and 1, so both joins vanish.
    let ridge_t = fade(((land - RIDGE_START_H) / (RIDGE_FULL_H - RIDGE_START_H)).clamp(0.0, 1.0));
    //
    // A range carries its own anatomy (stage 4d), so the crumple steps aside
    // as a range's lift comes in; off the ranges `own` is 0 and this is the
    // arithmetic it always was.
    if ridge_t > 0.0 && own < 1.0 {
        land += ridge_t * (1.0 - own) * ridged(c, seed, wx, wz) * RIDGE_AMP;
    }

    let m = continent(c, seed, x, z);
    // Stage 4c: the terrace. Applied to the FINISHED height, which is what
    // makes `f(0) = 0` a statement about the coastline rather than about an
    // intermediate — see `shore_terrace`.
    (
        shore_terrace(m * land - (1.0 - m) * SEA_FLOOR_DEPTH),
        m * carve,
    )
}

/// Slope as rise/run from central finite differences at 1 m (TERRAIN.md §1
/// stage 5 — derived, never stored).
pub fn slope(seed: u64, x: f32, z: f32) -> f32 {
    slope_in(&mut Direct, seed, x, z)
}

/// [`slope`] against a caller-owned [`Lattice`]. Its four taps sit 2 m apart,
/// so they share nearly every lattice corner — this is the memo's best case.
pub fn slope_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    slope_in(lat, seed, x, z)
}

fn slope_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let sx = (height_in(c, seed, x + 1.0, z) - height_in(c, seed, x - 1.0, z)) * 0.5;
    let sz = (height_in(c, seed, x, z + 1.0) - height_in(c, seed, x, z - 1.0)) * 0.5;
    (sx * sx + sz * sz).sqrt()
}

/// Moisture channel in ~[-1, 1] (TERRAIN.md §1 stage 5).
pub fn moisture(seed: u64, x: f32, z: f32) -> f32 {
    moisture_in(&mut Direct, seed, x, z)
}

/// [`moisture`] against a caller-owned [`Lattice`].
pub fn moisture_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    moisture_in(lat, seed, x, z)
}

fn moisture_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let m = fbm(c, seed, CH_MOIST, x, z, MOIST_FREQ, MOIST_OCTAVES);
    let a = aridity_in(c, seed, x, z);
    // North of the desert's reach `a` is exactly 0 and the field is the bits
    // it always was.
    if a > 0.0 {
        m - DESERT_DRY * a
    } else {
        m
    }
}

// --- The desert (Rust's arid biome) ---------------------------------------
//
// Rust's maps are banded by latitude, arid at one end and cold at the other.
// This is the arid band: a desert across about a fifth of the island, its
// edge wandering on a slow noise so the border reads as a climate rather
// than a ruled line.
//
// **In the NORTH (+z, `ui/map.rs`).** The desert is the same biome at either
// end, and `DESERT_TOWARD` is the one sign to flip: no fixture stands on a
// place any more, they search the island for mild ground (`find.rs`).
//
// It is folded INTO `moisture` rather than added beside it, so everything
// that classifies ground — `biome`, `splat_from`, the scatter row, the mob
// census, the clutter — sees the desert without a new argument: a desert is
// ground too dry to be meadow. The same fold makes the border a gradient, the
// forest thinning to meadow before the meadow turns to sand.
//
// Measured in units of the continent's radius rather than metres, so a bigger
// island gets a proportionally bigger desert, and it is a pure function of the
// point — no raster, no pass over the island — so it costs a huge map nothing.

/// Which way the desert lies from the island centre along z: +1 north.
const DESERT_TOWARD: f32 = 1.0;
/// Where the desert starts and where it is full, as a distance from the
/// island centre toward [`DESERT_TOWARD`] in units of `CONTINENT_RADIUS`,
/// before the edge wanders.
/// **(knob)**
const DESERT_LAT: (f32, f32) = (0.28, 0.46);
/// How far the desert's edge wanders north and south, same units. **(knob)**
const DESERT_WANDER: f32 = 0.22;
const DESERT_WANDER_FREQ: f32 = 1.0 / 700.0;
const CH_ARID: u32 = 224; // +octave index, 3 octaves
/// How much drier full desert is than the island's moisture field, in that
/// field's units (it spans about ±0.6). **(knob)**
const DESERT_DRY: f32 = 1.6;
/// Ground drier than this is [`Biome::Desert`].
pub const DESERT_MOIST: f32 = -0.9;
/// The half-width of the sand's soft edge around [`DESERT_MOIST`].
const DESERT_SPLAT_HALF: f32 = 0.1;

const _: () = {
    // The golden's scatter cells sit within ~64 m of the island centre; the
    // desert's nearest possible reach must stay clear of them.
    assert!((DESERT_LAT.0 - DESERT_WANDER) * CONTINENT_RADIUS > 96.0);
    assert!(DESERT_LAT.1 > DESERT_LAT.0);
};

/// How arid a point is, 0..1: 0 across the temperate south and middle, 1 in
/// the far north.
pub fn aridity(seed: u64, x: f32, z: f32) -> f32 {
    aridity_in(&mut Direct, seed, x, z)
}

/// [`aridity`] against a caller-owned [`Lattice`].
pub fn aridity_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    aridity_in(lat, seed, x, z)
}

fn aridity_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let along = (z - ISLAND_SIZE * 0.5) * (DESERT_TOWARD / CONTINENT_RADIUS);
    // `fbm` is within ±1, so nothing short of this can reach the desert:
    // most of the island pays one compare and no noise tap.
    if along <= DESERT_LAT.0 - DESERT_WANDER {
        return 0.0;
    }
    let s = along + fbm(c, seed, CH_ARID, x, z, DESERT_WANDER_FREQ, 3) * DESERT_WANDER;
    fade(((s - DESERT_LAT.0) / (DESERT_LAT.1 - DESERT_LAT.0)).clamp(0.0, 1.0))
}

/// How much of the open ground at this moisture is desert sand, 0..1 — the
/// soft edge of [`Biome::Desert`] (`biome()` is its hard one).
fn dune_of(moist: f32) -> f32 {
    1.0 - ramp(
        DESERT_MOIST - DESERT_SPLAT_HALF,
        DESERT_MOIST + DESERT_SPLAT_HALF,
        moist,
    )
}

// --- The cold (Rust's arctic) ------------------------------------------------
//
// Rust carries snow on its mountains and an arctic at one end of the map:
// white ground all year, the coldest air, sparse pines, metal ore and wolves.
// Ours has both. Above the snowline the ground is Snow, a wandering line so
// the cap reads as weather rather than a contour; and the arctic is a band
// across the far SOUTH, opposite the desert, the reference's latitude law
// (arid at one end, cold at the other) with tundra as its soft edge. Both
// are one field, `cold`, with a soft edge the scatter row and the client's
// white ramp across.
//
// **A third climate input, not folded into moisture**, for the Verdigris'
// reason: landmark kinds read moisture and the works' terminals stand at
// landmarks. `biome()` takes it after the Verdigris, which wins where they
// touch, and before the Highland, whose granite is what the snow lies on.
//
// Pure in the point and its height, and O(1): under the line's lowest reach,
// one compare and no noise tap.

/// The snowline: where the ground lies white all year, metres. Over the
/// treeline by a band of bare granite, and low enough that every gate seed's
/// major range carries a cap (summits 109–154 m measured). **(knob)**
pub const SNOWLINE_H: f32 = 98.0;
/// How far the snowline wanders up and down, metres, and how fast. **(knob)**
const SNOWLINE_WANDER: f32 = 8.0;
const SNOWLINE_FREQ: f32 = 1.0 / 300.0;
const CH_SNOW: u32 = 240; // +octave index, 2 octaves
/// The snow's soft edge: none to whole over this many metres of height,
/// centred on the line. **(knob)**
const SNOW_EDGE_M: f32 = 14.0;
/// Ground at least this cold is [`Biome::Snow`].
pub const COLD_BIOME_AT: f32 = 0.5;
/// The scatter row's soft edge: below the first the row is the ground's own,
/// above the second it is the Snow row whole.
const COLD_ROW_BAND: (f32, f32) = (0.3, 0.7);

/// The lowest any snow lies, metres: under this [`cold`] is the arctic's
/// alone.
pub const SNOW_FLOOR_H: f32 = SNOWLINE_H - SNOWLINE_WANDER - SNOW_EDGE_M * 0.5;

/// Which way the arctic lies from the island centre along z: −1 south,
/// opposite the desert.
const ARCTIC_TOWARD: f32 = -DESERT_TOWARD;
/// Where the arctic starts and where it is whole, as a distance from the
/// island centre toward [`ARCTIC_TOWARD`] in units of `CONTINENT_RADIUS`,
/// before the edge wanders. Further out than the desert's, so the cold is the
/// island's far rim and the temperate middle keeps its room. **(knob)**
const ARCTIC_LAT: (f32, f32) = (0.45, 0.65);
/// How far the arctic's edge wanders, same units, and how fast. **(knob)**
const ARCTIC_WANDER: f32 = 0.16;
const ARCTIC_WANDER_FREQ: f32 = 1.0 / 700.0;
const CH_ARCTIC: u32 = 244; // +octave index, 3 octaves

const _: () = {
    // The snow lies on the Highland's granite, never on its turf.
    assert!(SNOW_FLOOR_H > TREELINE_H);
    assert!(COLD_ROW_BAND.0 < COLD_BIOME_AT && COLD_BIOME_AT < COLD_ROW_BAND.1);
    // The golden's scatter cells sit within ~64 m of the island centre, and
    // the server tests' `shore()` walks +x along the centre's z: the arctic's
    // nearest possible reach stays clear of both.
    assert!((ARCTIC_LAT.0 - ARCTIC_WANDER) * CONTINENT_RADIUS > 96.0);
    assert!(ARCTIC_LAT.1 > ARCTIC_LAT.0);
    // The arctic and the desert never meet: opposite ends, each starting past
    // the centre, so temperate ground always lies between them.
    assert!(ARCTIC_TOWARD == -DESERT_TOWARD);
    assert!(DESERT_LAT.0 - DESERT_WANDER > 0.0);
};

/// How arctic a point is, 0..1: 0 across the middle and the north, 1 along
/// the far south. Pure in the point, like [`aridity`].
pub fn arctic(seed: u64, x: f32, z: f32) -> f32 {
    arctic_in(&mut Direct, seed, x, z)
}

/// [`arctic`] against a caller-owned [`Lattice`].
pub fn arctic_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    arctic_in(lat, seed, x, z)
}

fn arctic_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let along = (z - ISLAND_SIZE * 0.5) * (ARCTIC_TOWARD / CONTINENT_RADIUS);
    // Most of the island pays one compare and no noise tap.
    if along <= ARCTIC_LAT.0 - ARCTIC_WANDER {
        return 0.0;
    }
    let s = along + fbm(c, seed, CH_ARCTIC, x, z, ARCTIC_WANDER_FREQ, 3) * ARCTIC_WANDER;
    fade(((s - ARCTIC_LAT.0) / (ARCTIC_LAT.1 - ARCTIC_LAT.0)).clamp(0.0, 1.0))
}

/// How cold the ground is, 0..1, at a point standing `h` metres up: 0 across
/// almost all the island, 1 under the snow.
pub fn cold(seed: u64, x: f32, z: f32, h: f32) -> f32 {
    cold_in(&mut Direct, seed, x, z, h)
}

/// [`cold`] against a caller-owned [`Lattice`].
pub fn cold_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32, h: f32) -> f32 {
    cold_in(lat, seed, x, z, h)
}

fn cold_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32, h: f32) -> f32 {
    let band = arctic_in(c, seed, x, z);
    if h <= SNOW_FLOOR_H {
        return band;
    }
    let line = SNOWLINE_H + fbm(c, seed, CH_SNOW, x, z, SNOWLINE_FREQ, 2) * SNOWLINE_WANDER;
    band.max(ramp(line - SNOW_EDGE_M * 0.5, line + SNOW_EDGE_M * 0.5, h))
}

/// How much of a cell's scatter row is the Snow row, 0..1 — the soft edge of
/// [`Biome::Snow`] (`biome()` is its hard one). None on the beach.
pub fn cold_share(h: f32, cold: f32) -> f32 {
    if cold <= 0.0 || h < BEACH_MAX_H {
        return 0.0;
    }
    ramp(COLD_ROW_BAND.0, COLD_ROW_BAND.1, cold)
}

// --- The Verdigris (the corruption) -----------------------------------------
//
// The island's first break from Rust: a wasteland where the ancients' alloy
// rotted green. Players call it the Verdigris (`WORLD.md` §1.1); code says
// `fel`, the word the beasts already wear. Ash and obsidian underfoot, green
// fissures, dead trees, black spires (`boulder.rs`), a green sky (client) and
// a meter that eats you while you stand in it (`exposure::corrode`).
//
// **A blob, not a band**: one heart east-south-east of the centre and an edge
// that wanders, so it reads as a place you walk into rather than a climate.
// ESE because the desert holds the north, the town and the golden window the
// centre, and the server tests' `shore()` walks +x at the centre's z. The
// const block below holds all three. (Fixtures search for mild ground,
// `find.rs`, so none needs a place kept for it.)
//
// **Not folded into moisture.** Landmark kinds read moisture (`try_site`) and
// the works' terminals stand at landmarks, so a fold would move the arc. It is
// a third input to `biome()` instead, and the scatter row blends toward its
// own by `fel_share`. The splat is untouched: the client paints the ash and
// obsidian over whatever identity the ground already has.
//
// Pure in the point and O(1), like `aridity`: outside its reach one compare.

/// The heart's bearing from the island centre, a unit vector in (x east,
/// z north): 125°, east-south-east. **(knob)**
const FEL_DIR: (f32, f32) = (0.819_152, -0.573_576);
/// How far out the heart stands, in units of `CONTINENT_RADIUS`. **(knob)**
const FEL_OUT: f32 = 0.76;
/// Where the corruption is whole and where it ends, as a distance from the
/// heart in units of `CONTINENT_RADIUS`, before the edge wanders. **(knob)**
pub const FEL_R: (f32, f32) = (0.15, 0.30);
/// How far the edge wanders in and out, same units. **(knob)**
pub const FEL_WANDER: f32 = 0.10;
const FEL_WANDER_FREQ: f32 = 1.0 / 420.0;
/// The edge's noise is gained before it is clamped back to ±1, so the edge
/// spends its time near the full wander rather than near zero (raw `fbm`
/// sits mostly within ±0.4) — lobes and bays instead of a circle — while
/// [`FEL_REACH_M`] stays a hard bound.
const FEL_WANDER_GAIN: f32 = 2.2;
const CH_FEL: u32 = 232; // +octave index, 3 octaves
/// Ground at least this corrupted is [`Biome::Fel`]. **(knob)**
pub const FEL_BIOME_AT: f32 = 0.5;
/// The scatter row's soft edge: below the first the row is the ground's own,
/// above the second it is the Verdigris row whole.
const FEL_ROW_BAND: (f32, f32) = (0.35, 0.65);
/// The heart, world metres.
pub const FEL_HEART: (f32, f32) = (
    ISLAND_SIZE * 0.5 + FEL_DIR.0 * FEL_OUT * CONTINENT_RADIUS,
    ISLAND_SIZE * 0.5 + FEL_DIR.1 * FEL_OUT * CONTINENT_RADIUS,
);
/// The farthest any corruption reaches from the heart, metres.
pub const FEL_REACH_M: f32 = (FEL_R.1 + FEL_WANDER) * CONTINENT_RADIUS;

const _: () = {
    let reach = FEL_R.1 + FEL_WANDER;
    // Clear of the town and the ground it blends, with room to spare.
    assert!(
        (FEL_OUT - reach) * CONTINENT_RADIUS
            > crate::town::TOWN_R_MAX + crate::town::TOWN_FOOTPRINT.blend_m + 20.0
    );
    // Wholly south of the centre's z, so clear of `shore()`'s +x ray and of
    // the desert's nearest possible reach.
    assert!(FEL_OUT * FEL_DIR.1 + reach < 0.0);
    assert!(FEL_OUT * FEL_DIR.1 + reach < DESERT_LAT.0 - DESERT_WANDER);
    // Inside the map.
    assert!(ISLAND_SIZE * 0.5 + (FEL_OUT * FEL_DIR.0 + reach) * CONTINENT_RADIUS < ISLAND_SIZE);
    assert!(ISLAND_SIZE * 0.5 + (FEL_OUT * FEL_DIR.1 - reach) * CONTINENT_RADIUS > 0.0);
    assert!(FEL_R.0 < FEL_R.1);
    assert!(FEL_ROW_BAND.0 < FEL_BIOME_AT && FEL_BIOME_AT < FEL_ROW_BAND.1);
};

/// How corrupted a point is, 0..1: 1 across the heart, 0 everywhere past
/// [`FEL_REACH_M`] — which is most of the island.
pub fn fel(seed: u64, x: f32, z: f32) -> f32 {
    fel_in(&mut Direct, seed, x, z)
}

/// [`fel`] against a caller-owned [`Lattice`].
pub fn fel_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    fel_in(lat, seed, x, z)
}

fn fel_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let d2 = fel_d2(x, z);
    // `fbm` is within ±1, so nothing past this can be touched: the island
    // outside pays one compare and no noise tap.
    let reach = FEL_R.1 + FEL_WANDER;
    if d2 >= reach * reach {
        return 0.0;
    }
    fel_of(d2, fel_wander_in(c, seed, x, z))
}

/// The squared distance from the heart, in units of `CONTINENT_RADIUS`:
/// [`fel`]'s first half, shared with the spread (`blight.rs`) so the two
/// agree to the bit.
pub fn fel_d2(x: f32, z: f32) -> f32 {
    let dx = (x - FEL_HEART.0) * (1.0 / CONTINENT_RADIUS);
    let dz = (z - FEL_HEART.1) * (1.0 / CONTINENT_RADIUS);
    dx * dx + dz * dz
}

/// The heart's profile at squared distance `d2` with wander `n`
/// ([`fel_wander`]): [`fel`]'s second half.
pub fn fel_of(d2: f32, n: f32) -> f32 {
    let reach = FEL_R.1 + FEL_WANDER;
    if d2 >= reach * reach {
        return 0.0;
    }
    let s = d2.sqrt() + n * FEL_WANDER;
    1.0 - fade(((s - FEL_R.0) / (FEL_R.1 - FEL_R.0)).clamp(0.0, 1.0))
}

/// The heart's edge noise at a point, within ±1: what the spread's front,
/// its outbreaks and the client's ground all wander by, everywhere on the
/// island (the heart itself only reads it inside its reach).
pub fn fel_wander(seed: u64, x: f32, z: f32) -> f32 {
    fel_wander_in(&mut Direct, seed, x, z)
}

/// [`fel_wander`] against a caller-owned [`Lattice`].
pub fn fel_wander_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    fel_wander_in(lat, seed, x, z)
}

fn fel_wander_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    (fbm(c, seed, CH_FEL, x, z, FEL_WANDER_FREQ, 3) * FEL_WANDER_GAIN).clamp(-1.0, 1.0)
}

// --- The Verdigris' vents: green fire out of the ground ----------------------
//
// One chance per `FEL_VENT_CELL_M` cell, at a jittered point kept
// `FEL_VENT_INSET_M` inside it — farther than a vent's reach, so a body only
// ever has its own cell's vent to ask about. Pure in the cell, so the sim
// (the meter's spike, `exposure::corrode`) and the client (the fire,
// `render/fel.rs`) read the same vents.

/// A vent cell's edge, metres. **(knob)**
pub const FEL_VENT_CELL_M: f32 = 48.0;
/// Corruption a vent's point must have: the heart only. **(knob)**
pub const FEL_VENT_AT: f32 = 0.6;
/// The share of the heart's cells that hold one. **(knob)**
const FEL_VENT_PM: u64 = 400;
/// How close a body must stand to be in its fire, metres. **(knob)**
pub const FEL_VENT_REACH_M: f32 = 3.0;
/// How far inside its cell a vent is kept, metres.
const FEL_VENT_INSET_M: f32 = 8.0;
const CH_FEL_VENT: u32 = 236;

const _: () = assert!(FEL_VENT_INSET_M > FEL_VENT_REACH_M);

/// The vent in cell (`vx`, `vz`) of the vent grid, if it has one: its point.
/// On land, not steep, and at the Verdigris' heart.
pub fn fel_vent(seed: u64, vx: i32, vz: i32) -> Option<(f32, f32)> {
    let h = cell_hash(seed, vx, vz, CH_FEL_VENT);
    if h % 1000 >= FEL_VENT_PM {
        return None;
    }
    let span = FEL_VENT_CELL_M - 2.0 * FEL_VENT_INSET_M;
    let u = ((h >> 16) & 0xFFFF) as f32 * (1.0 / 65_536.0);
    let v = ((h >> 32) & 0xFFFF) as f32 * (1.0 / 65_536.0);
    let x = vx as f32 * FEL_VENT_CELL_M + FEL_VENT_INSET_M + u * span;
    let z = vz as f32 * FEL_VENT_CELL_M + FEL_VENT_INSET_M + v * span;
    if fel(seed, x, z) < FEL_VENT_AT
        || height(seed, x, z) < LAND_MIN_H + 1.0
        || slope(seed, x, z) > 0.6
    {
        return None;
    }
    Some((x, z))
}

/// Whether a body at (`x`, `z`) stands in a vent's fire.
pub fn fel_vent_near(seed: u64, x: f32, z: f32) -> bool {
    let vx = floor_i32(x / FEL_VENT_CELL_M);
    let vz = floor_i32(z / FEL_VENT_CELL_M);
    match fel_vent(seed, vx, vz) {
        Some((px, pz)) => {
            let (dx, dz) = (x - px, z - pz);
            dx * dx + dz * dz < FEL_VENT_REACH_M * FEL_VENT_REACH_M
        }
        None => false,
    }
}

/// How much of the scatter row at this corruption is the Verdigris row, 0..1
/// — the soft edge of [`Biome::Fel`] (`biome()` is its hard one).
pub fn fel_share(fel: f32) -> f32 {
    if fel <= 0.0 {
        return 0.0;
    }
    ramp(FEL_ROW_BAND.0, FEL_ROW_BAND.1, fel)
}

/// The grove/clearing field: a multiplier on the scatter weight row, mean 1
/// over the island (TERRAIN.md §1 stage 9, `reference/SPAWN.md` §9.3).
///
/// This is the whole of our answer to the one defect that file calls "the
/// highest-value item" in it. The reference gets clumping from a stateful
/// sampler — `ClusterSizeMin..Max` objects drawn out of one quadtree leaf,
/// braked by a 20 m local density cap (`SPAWN.md` §3.4) — and we cannot
/// have that: `scatter` is a pure function of one cell and must stay one,
/// or every caller that resolves a cell on demand (the client bridge, per
/// chunk) has to resolve the island instead. So the clumping moves from the
/// sampler into the *weight*: a cell still decides alone, but what it
/// decides against is a low-frequency field shared with its neighbours.
/// Groves where the field is high, clearings where it is low, still O(1),
/// still one hash draw per cell, one extra fBm read.
///
/// Measured on the tree field before it existed: inside the forest biome,
/// the variance of the tree count in a 40 m window was 1.05x the
/// independent-draw null on the shipped seed (0.98–1.05 over three seeds),
/// and 3 windows in 10,000 were empty. That is white noise with a number on
/// it — `TERRAIN.md` §1 stage 6 asks forest for "cover, low visibility" and
/// an independent draw delivers an orchard. `tests/scatter.rs` gates both
/// halves of the fix against that same closed-form null.
pub fn clump(seed: u64, x: f32, z: f32) -> f32 {
    clump_in(&mut Direct, seed, x, z)
}

/// [`clump`] against a caller-owned [`Lattice`].
pub fn clump_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    clump_in(lat, seed, x, z)
}

fn clump_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let n = fbm(c, seed, CH_CLUMP, x, z, CLUMP_FREQ, CLUMP_OCTAVES);
    let t = (n * CLUMP_GAIN * 0.5 + 0.5).clamp(0.0, 1.0);
    let f = CLUMP_FLOOR + (1.0 - CLUMP_FLOOR) * t;
    // Squared, per `SPAWN.md` §9.4: the reference accepts a decor candidate
    // with probability `factor²`, so marginal ground thins out quadratically
    // and an edge reads as a gradient with a soft tail instead of a step at
    // the threshold. The same multiply here is what makes a grove edge ragged
    // rather than a contour line of the noise field.
    f * f * CLUMP_NORM
}

/// The share of the second species at a point, 0..1 — the field
/// [`Slot::species`] draws against (`reference/FORESTS.md` §3.2's `Alt`).
///
/// Published because the gate needs it: `tests/forest.rs` asserts that the
/// realized species mix tracks this field, which is the difference between
/// checking that a draw happened and checking that it was painted.
pub fn species_share(seed: u64, x: f32, z: f32) -> f32 {
    species_share_in(&mut Direct, seed, x, z)
}

/// [`species_share`] against a caller-owned [`Lattice`].
pub fn species_share_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> f32 {
    species_share_in(lat, seed, x, z)
}

fn species_share_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let n = fbm(c, seed, CH_SPECIES, x, z, SPECIES_FREQ, SPECIES_OCTAVES);
    (n * SPECIES_GAIN * 0.5 + 0.5).clamp(0.0, 1.0)
}

/// The biomes (TERRAIN.md §1 stage 6). Data, not behavior.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Biome {
    Beach = 0,
    Meadow = 1,
    Forest = 2,
    Highland = 3,
    /// The arid north (see the block above `DESERT_LAT`): sand, cactus,
    /// scattered palms and ore. Its ground is the sand identity, so the splat
    /// stays four channels; the scatter row is its own.
    Desert = 4,
    /// The Verdigris (see the block above `FEL_DIR`): ash, obsidian, dead
    /// trees and sulfur. Its ground keeps whatever identity it had and the
    /// client paints it; the scatter row is its own, blended by `fel_share`.
    Fel = 5,
    /// The cold (see the block above `SNOWLINE_H`): snow over granite,
    /// sparse pines, metal ore. Its ground keeps its identity and the client
    /// lays the white over it; the scatter row is its own, blended by
    /// `cold_share`.
    Snow = 6,
}

/// How many biomes there are — the length of every per-biome table.
pub const BIOMES: usize = 7;

/// The biomes' names in [`Biome`] order, as content spells them
/// (`cooking.toml` `[farm] soil`).
pub const BIOME_NAMES: [&str; BIOMES] = [
    "beach", "meadow", "forest", "highland", "desert", "fel", "snow",
];

/// Every biome, in [`Biome`] order.
pub const ALL_BIOMES: [Biome; BIOMES] = [
    Biome::Beach,
    Biome::Meadow,
    Biome::Forest,
    Biome::Highland,
    Biome::Desert,
    Biome::Fel,
    Biome::Snow,
];

/// The beach mask (TERRAIN.md §1 stage 5): height within ~2 m of sea
/// level. One definition — `biome` classifies by it and `World::spawn_pos`
/// spawns into it, so the spawn zone cannot drift away from the biome.
pub const BEACH_MAX_H: f32 = SEA_LEVEL + 2.0;

/// The land line: ground below this is water's edge, not somewhere a thing
/// stands or a road runs. Scatter has always used it; naming it is what let
/// the coast road share one definition instead of inventing a second.
pub const LAND_MIN_H: f32 = SEA_LEVEL + 0.6;

/// The treeline: above it the ground is Highland — granite underfoot, stone
/// and ore in the scatter row, few trees. `biome()` switches on it and the
/// splat's alpine ramp is centred on it (`SPLAT_ALPINE_BAND`), so the surface
/// and the props agree about where the highland starts (`tests/relief.rs`).
///
/// **68 m, where it was 52, since interior massifs v0** (2026-09-23). The
/// island's highest ground used to be noise lumps 60–100 m tall, and 52 m
/// made their tops granite. With ranges reaching 94–141 m the same line
/// painted two-thirds of every range as rock, and the rock layer's photograph
/// read as cobbles from a player's feet (captured from a range's flank). At
/// 68 m the ranges' lower flanks carry turf and forest and their upper third
/// is granite — and the island's Highland share lands within ~10 % of what it
/// was without them (four seeds, `DECISIONS.md` §open), which is the ore
/// economy's footprint. `RIDGE_START_H` stays at 52: moving it would move
/// heights outside the ranges' window. **(knob)**
pub const TREELINE_H: f32 = 68.0;

/// The biome at a point, from its height, its moisture, its corruption and
/// its cold. The beach comes first, so the coast stays a coast even where the
/// Verdigris reaches the sea; then the Verdigris, whatever it stands on; then
/// the snow, over whatever it lies on.
pub fn biome(h: f32, moist: f32, fel: f32, cold: f32) -> Biome {
    if h < BEACH_MAX_H {
        Biome::Beach
    } else if fel >= FEL_BIOME_AT {
        Biome::Fel
    } else if cold >= COLD_BIOME_AT {
        Biome::Snow
    } else if h > TREELINE_H {
        Biome::Highland
    } else if moist < DESERT_MOIST {
        Biome::Desert
    } else if moist > 0.05 {
        Biome::Forest
    } else {
        Biome::Meadow
    }
}

/// [`biome`] at a world point whose height is known: reads the moisture, the
/// corruption and the cold there.
pub fn biome_at(seed: u64, h: f32, x: f32, z: f32) -> Biome {
    biome(
        h,
        moisture(seed, x, z),
        fel(seed, x, z),
        cold(seed, x, z, h),
    )
}

// --- The coast road (TERRAIN.md §1 stage 7) -------------------------------
//
// The road is the loot route: a ring offset inland from the coastline that
// pulls players out of their bases into a circulation loop, with barrel
// slots along it and no monument art. TERRAIN.md's stage 7–9 constraint
// block says the ring needs "something derived once from the seed and then
// queried", and warns off a raster. It turns out to need neither.
//
// The trick is to never ask "where is the ring", only "am I on it". The
// road's center line is the set of points exactly ROAD_INLAND_M inland of
// the shoreline, so a sample is on the road iff the shoreline crossing lies
// in a window around the point ROAD_INLAND_M seaward of it — and that is
// three `height` taps along the sample's own outward radial, no memo, no
// cap in limits.rs, no signature to thread through eight call sites, and
// the golden untouched. It also follows the wobble exactly rather than
// approximating it with control points.
//
// The one thing it assumes is that height falls monotonically across the
// ~10 m shoulder window. A shore that rises again inside 10 m would read as
// off-road; that is a coastline steeper than ROAD_MAX_GRADE, which is above
// CLIFF_SLOPE_RATIO, where scatter already vetoes and no player walks.

/// How far inland of the shoreline the road's center line runs, meters
/// (DECISIONS.md §open: coast road v0; TERRAIN.md §1 stage 7 "~40 m").
pub const ROAD_INLAND_M: f32 = 40.0;
/// The coast ring's carriageway half-width, meters — the cleared surface.
/// Two lanes, 8 m: Rust's ring is two lanes with single-lane branches
/// (`reference/ROADS.md` §2.1), and the 4 m it was read as a footpath on
/// the map (operator, 2026-10-06: *"the road on the map was kinda thin"*).
pub const ROAD_HALF_W: f32 = 4.0;
/// The ring's shoulder half-width, meters: the barrel band, 3 m either side
/// of the carriageway.
pub const ROAD_SHOULDER_HALF_W: f32 = 7.0;
/// A side road's carriageway half-width, meters: one lane, the branch's
/// width in Rust, and what fits through a depot gate
/// (`depot::GATE_HALF_W`).
pub const SIDE_ROAD_HALF_W: f32 = 2.0;
/// A side road's shoulder half-width, meters: 3 m either side, as the ring.
pub const SIDE_ROAD_SHOULDER_HALF_W: f32 = 5.0;
/// The footprint [`ring_probe`] asks the coastline about, meters — the
/// SOLVER's question, kept at the 4 m it was tuned on when the built road
/// widened. "Could a road stand here" decides where the ring and every site
/// on it go; asked at 8 m, it turned down most of the coast and the haven
/// fell back to the island centre. The solved road is then built and
/// drawn at `ROAD_HALF_W`.
pub const RING_PROBE_HALF_W: f32 = 2.0;
pub const RING_PROBE_SHOULDER_HALF_W: f32 = 5.0;
/// Sites on the ring the built road narrows for: the pad and its
/// waystations, whose containers stand on a ring round a centre the road
/// runs through. Five crates 72° apart always leave one within 18° of the
/// road's line, 3.1 m off it on the pad's 10 m ring — inside an 8 m road,
/// outside a 4 m one.
pub const RING_NARROWS: usize = 1 + WAYSTATIONS;
/// How far past a site's own radius the road takes to widen back out,
/// metres.
pub const RING_NARROW_TAPER_M: f32 = 16.0;
/// The radial bracket the ring may live in, meters from island center.
/// The shoreline sits at CONTINENT_RADIUS ± COAST_WOBBLE modulated by
/// relief; these bound it with margin, and double as the broad phase.
pub const ROAD_R_MIN: f32 = 1100.0;
pub const ROAD_R_MAX: f32 = 2000.0;
/// The steepest shore the one-probe early-out will still find a crossing
/// on, as rise/run. Above CLIFF_SLOPE_RATIO on purpose: the road declining
/// to cross ground scatter itself vetoes costs nothing.
pub const ROAD_MAX_GRADE: f32 = 2.0;
/// Per-mille of shoulder cells that become barrel slots — the same rate
/// the beach row already washes barrels up at (`alpha_default`), so the
/// route and the shore agree (DECISIONS.md §open: coast road v0).
pub const ROAD_BARREL_PERMILLE: u16 = 250;

/// Where a point stands relative to the coast road.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum RoadBand {
    Off = 0,
    /// Outside the carriageway, inside the shoulder: the barrel band.
    Shoulder = 1,
    /// The cleared surface itself — scatter never occupies it.
    Carriageway = 2,
}

/// Every road at a point: the coast ring, and any side road serving an
/// inland site.
///
/// **This is the law consumers want.** A vertex that shades, a scatter cell
/// that vetoes, a clutter tile that turns to grit — none of them care which
/// road they are standing on, and asking only the ring is how a side road
/// would draw grass down the middle of itself.
///
/// It takes a `&Haven` because a side road is SOLVED rather than inverted
/// (see the block above `SIDE_ROADS`). That is the whole cost of the second
/// tier and it is paid here rather than in eight signatures: every consumer
/// in this file already held one.
pub fn road_band(seed: u64, haven: &Haven, x: f32, z: f32) -> RoadBand {
    road_band_in(&mut Direct, seed, haven, x, z)
}

/// [`road_band`] against a caller-owned [`Lattice`].
pub fn road_band_memo(lat: &mut Lattice, seed: u64, haven: &Haven, x: f32, z: f32) -> RoadBand {
    road_band_in(lat, seed, haven, x, z)
}

fn road_band_in<C: Corners>(co: &mut C, seed: u64, haven: &Haven, x: f32, z: f32) -> RoadBand {
    let _ = (co, seed);
    let ring = ring_band(&haven.ring, x, z);
    if ring == RoadBand::Carriageway {
        return ring;
    }
    // Either carriageway clears the junction, even where it crosses the
    // other road's shoulder. A ring-first shoulder cuts across a side road.
    let side = side_band(haven, x, z);
    if side == RoadBand::Carriageway || ring == RoadBand::Off {
        side
    } else {
        ring
    }
}

/// The RAW ring predicate: is this point `ROAD_INLAND_M` inland of the shore?
///
/// ⚠ **This is not the road.** It was, until ring path v0 (`DECISIONS.md`
/// 2026-09-18) — and the rename is deliberate, so that every one of the
/// twenty-two files that used to call it had to be looked at rather than
/// silently keeping a second, disagreeing ring. What it answers now is the
/// question `solve_ring` asks of the terrain: *could a road stand here*. The
/// road itself is [`ring_band`] against the solved [`RingPath`], and where
/// the two disagree the path is right — declining ground this predicate
/// accepts is the entire reason the path exists.
///
/// A pure function of `(seed, x, z)` — no state, no memo, so it costs the
/// same in the server, the wasm client and the golden.
///
/// **Public because the SITE SEARCH has to ask it and cannot ask the other
/// one.** `haven`, `haven_ring_phase`, `waystation_ring_phase` and
/// `waystation_canopy_bearing` all run while the `Haven` they would need is
/// still being built, and that ordering is real rather than an inconvenience:
/// the ring exists before any site does, and a side road does not exist until
/// after the site it serves. A solver asking [`road_band`] would be asking
/// about a road that is a consequence of its own answer.
pub fn ring_probe(seed: u64, x: f32, z: f32) -> RoadBand {
    ring_probe_in(&mut Direct, seed, x, z)
}

/// [`ring_probe`] against a caller-owned [`Lattice`]. Off the ring it answers
/// in one compare and never draws; on it, it is up to six `height` taps.
pub fn ring_probe_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> RoadBand {
    ring_probe_in(lat, seed, x, z)
}

/// Every live side road at a point, as a point-to-segment distance.
///
/// No `height` tap and no memo: the path was solved against the terrain when
/// it was chosen, so querying it is arithmetic. `SIDE_ROADS` segments, each
/// a dot product and a clamp — which is why the caller above asks the ring
/// first and only falls through here, and why the whole thing is still one
/// compare for the 99% of the island that is neither.
pub fn side_band(haven: &Haven, x: f32, z: f32) -> RoadBand {
    let mut best = RoadBand::Off;
    for r in haven.roads.iter() {
        let b = side_band_of(r, x, z);
        if b == RoadBand::Carriageway {
            return b;
        }
        if b == RoadBand::Shoulder {
            best = b;
        }
    }
    if best == RoadBand::Off && trail_on(haven, x, z) {
        return RoadBand::Carriageway;
    }
    best
}

/// Half-width of a landmark's dirt trail, metres: a track, not a road. A
/// trail is all carriageway and no shoulder, so it clears the scatter and
/// wears the ground but lines itself with no barrels.
pub const TRAIL_HALF_W: f32 = 1.4;
/// The longest trail a landmark is given, metres. Farther in, a landmark is
/// found across country.
pub const TRAIL_MAX_M: f32 = 1_100.0;

/// Is (`x`, `z`) on a landmark's trail?
pub fn trail_on(haven: &Haven, x: f32, z: f32) -> bool {
    let m = TRAIL_HALF_W + SIDE_ROAD_BEND_M;
    for r in haven.trails.iter() {
        if !r.live
            || x < r.px.min(r.rx) - m
            || x > r.px.max(r.rx) + m
            || z < r.pz.min(r.rz) - m
            || z > r.pz.max(r.rz) + m
        {
            continue;
        }
        if r.dist2(x, z) <= TRAIL_HALF_W * TRAIL_HALF_W {
            return true;
        }
    }
    false
}

/// A trail from every landmark to the ring: out of the landmark's disc on the
/// bearing to the island's rim, bent like a side road (`bend_wave`), kept off
/// water and cliffs. **Trails do not carve** — like the side roads they wear
/// the ground and clear the scatter, and a player walks them.
fn solve_trails(seed: u64, pad: &Haven) -> [SideRoad; crate::landmark::LANDMARKS] {
    let mut out = [SideRoad::NONE; crate::landmark::LANDMARKS];
    let c = ISLAND_SIZE * 0.5;
    let mut lat = Lattice::new();
    for (i, m) in pad.marks.iter().enumerate() {
        if !m.live {
            continue;
        }
        let (dx, dz) = (m.x - c, m.z - c);
        let len = (dx * dx + dz * dz).sqrt();
        if len <= 1.0 {
            continue;
        }
        let b = bearing_index(dx / len, dz / len);
        let (ux, uz) = crate::yaw_lut::yaw_dir((b as u16) << 8);
        let rr = pad.ring.r[b];
        let (rx, rz) = (c + ux * rr, c + uz * rr);
        let (ex, ez) = (rx - m.x, rz - m.z);
        let dist = (ex * ex + ez * ez).sqrt();
        if !(crate::landmark::LANDMARK_R_M * 2.0..=TRAIL_MAX_M).contains(&dist) {
            continue;
        }
        let (tx, tz) = (ex / dist, ez / dist);
        let start = crate::landmark::LANDMARK_R_M + 2.0;
        let port = bearing_index(tx, tz) as u8;
        let mut road = SideRoad {
            px: m.x + tx * start,
            pz: m.z + tz * start,
            rx,
            rz,
            bx: [0.0; SIDE_ROAD_BENDS],
            bz: [0.0; SIDE_ROAD_BENDS],
            port,
            live: true,
        };
        road.straighten();
        let (lx, lz) = (-tz, tx);
        let mut found = None;
        for shrink in 0..2u32 {
            let amp = SIDE_ROAD_BEND_M * 0.6 / (1u32 << shrink) as f32;
            let mut bent = road;
            for k in 0..SIDE_ROAD_BENDS {
                let t = bend_t(k);
                let off = amp * 4.0 * t * (1.0 - t) * bend_wave(seed ^ 0x7a11, port, t);
                bent.bx[k] = road.px + (road.rx - road.px) * t + lx * off;
                bent.bz[k] = road.pz + (road.rz - road.pz) * t + lz * off;
            }
            if trail_clear(seed, pad, &bent, &mut lat) {
                found = Some(bent);
                break;
            }
        }
        if found.is_none() && trail_clear(seed, pad, &road, &mut lat) {
            found = Some(road);
        }
        if let Some(r) = found {
            out[i] = r;
        }
    }
    out
}

/// Whether a trail's centreline stays on dry, walkable ground and off every
/// other landmark — sampled every 8 m, which is what a track needs where a
/// road needs `road_corridor_clear`'s metre.
fn trail_clear(seed: u64, pad: &Haven, road: &SideRoad, lat: &mut Lattice) -> bool {
    let (mut ax, mut az) = road.node(0);
    for k in 1..SIDE_ROAD_POINTS {
        let (nx, nz) = road.node(k);
        let (ex, ez) = (nx - ax, nz - az);
        let len = (ex * ex + ez * ez).sqrt();
        let n = (len / 8.0) as usize + 1;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let (x, z) = (ax + ex * t, az + ez * t);
            if height_memo(lat, seed, x, z) < LAND_MIN_H + 0.5
                || slope_memo(lat, seed, x, z) > CLIFF_SLOPE_RATIO * 0.8
            {
                return false;
            }
            if k > 1 && crate::landmark::covers(&pad.marks, x, z, 0.0) {
                return false;
            }
            if crate::town::covers(&pad.town, x, z, 10.0)
                || crate::monument::covers(&pad.ziggurat, x, z, 10.0)
            {
                return false;
            }
        }
        ax = nx;
        az = nz;
    }
    true
}

/// One road's band at a point. Split out of [`side_band`] because
/// `tests/side_road.rs` has to attribute a cell to the road that made it — a
/// connectivity measurement over the union cannot say which road reached
/// what — and a second copy of the widths in the test would be the
/// hand-kept-mirror failure `CLAUDE.md` records twice.
pub fn side_band_of(r: &SideRoad, x: f32, z: f32) -> RoadBand {
    if !r.live {
        return RoadBand::Off;
    }
    // **The cheap reject comes first, and it has to**, because `road_band`
    // falls through to here for everything that is not ring carriageway —
    // which is nearly the whole island. Four compares against the chord's box
    // grown by `SIDE_ROAD_BEND_M + SIDE_ROAD_SHOULDER_HALF_W`, off which no leg of
    // this road can be within a band: every node is inside the chord's box
    // grown by the ceiling (proved by the const block, gated by
    // `every_node_is_inside_the_chords_box_grown_by_the_bend_ceiling`), so a
    // point outside it by more than the widest band is outside in L∞ and
    // therefore in L².
    //
    // It makes the common case CHEAPER than the two-point version it
    // replaces, which paid a full `seg_dist` and a `sqrt` at every sample on
    // the island.
    let m = SIDE_ROAD_SHOULDER_HALF_W + SIDE_ROAD_BEND_M;
    if x < r.px.min(r.rx) - m
        || x > r.px.max(r.rx) + m
        || z < r.pz.min(r.rz) - m
        || z > r.pz.max(r.rz) + m
    {
        return RoadBand::Off;
    }
    // Squared throughout and rooted once: a polyline of five nodes costs the
    // same ONE root the two-point version paid, however many legs it grows.
    // The band compares are on `d` rather than on `d * d` so the two
    // thresholds keep the meaning `tests/side_road.rs` asserts them with.
    let d = r.dist2(x, z).sqrt();
    if d <= SIDE_ROAD_HALF_W {
        RoadBand::Carriageway
    } else if d <= SIDE_ROAD_SHOULDER_HALF_W {
        RoadBand::Shoulder
    } else {
        RoadBand::Off
    }
}

/// SQUARED distance from `(x, z)` to the segment `(ax, az)-(bx, bz)`.
///
/// Squared because [`side_band_of`] takes the minimum over several legs and
/// only the winner is worth a root — and because a degenerate leg (two nodes
/// at one point, which `SideRoad::NONE` is five times over) has to answer
/// without one.
///
/// Wall 1's float set exactly: `+ − × ÷ clamp`. The degenerate segment
/// is handled by the `len2 <= 0` branch rather than by a guard on the caller,
/// because a dead road is `SideRoad::NONE` with every node at the origin and
/// `side_band` skips it — so this being total is a property of the function
/// rather than a promise about who calls it.
fn seg_dist2(ax: f32, az: f32, bx: f32, bz: f32, x: f32, z: f32) -> f32 {
    let (ex, ez) = (bx - ax, bz - az);
    let len2 = ex * ex + ez * ez;
    let (px, pz) = (x - ax, z - az);
    let t = if len2 <= 0.0 {
        0.0
    } else {
        ((px * ex + pz * ez) / len2).clamp(0.0, 1.0)
    };
    let (qx, qz) = (px - ex * t, pz - ez * t);
    qx * qx + qz * qz
}

fn ring_probe_in<C: Corners>(co: &mut C, seed: u64, x: f32, z: f32) -> RoadBand {
    let c = ISLAND_SIZE * 0.5;
    let dx = x - c;
    let dz = z - c;
    let d = (dx * dx + dz * dz).sqrt();
    if !(ROAD_R_MIN..=ROAD_R_MAX).contains(&d) {
        return RoadBand::Off;
    }
    // d >= ROAD_R_MIN > 0, so the normalize is safe without a guard.
    let ux = dx / d;
    let uz = dz / d;
    // Where the shoreline would be if this sample were on the center line.
    let r = d + ROAD_INLAND_M;

    // One probe first. If the ground there is far from sea level, no
    // crossing can be inside the shoulder window without a grade steeper
    // than ROAD_MAX_GRADE, so most of the island answers in one tap.
    let hp = height_in(co, seed, c + ux * r, c + uz * r);
    if fabs(hp) > RING_PROBE_SHOULDER_HALF_W * ROAD_MAX_GRADE {
        return RoadBand::Off;
    }

    // The probe's sign says which way the crossing lies, so the window only
    // costs one more tap per width tested, not two.
    let band = if hp > SEA_LEVEL {
        let w = RING_PROBE_SHOULDER_HALF_W;
        if height_in(
            co,
            seed,
            c + ux * (r + RING_PROBE_HALF_W),
            c + uz * (r + RING_PROBE_HALF_W),
        ) <= SEA_LEVEL
        {
            RoadBand::Carriageway
        } else if height_in(co, seed, c + ux * (r + w), c + uz * (r + w)) <= SEA_LEVEL {
            RoadBand::Shoulder
        } else {
            RoadBand::Off
        }
    } else {
        let w = RING_PROBE_SHOULDER_HALF_W;
        if height_in(
            co,
            seed,
            c + ux * (r - RING_PROBE_HALF_W),
            c + uz * (r - RING_PROBE_HALF_W),
        ) > SEA_LEVEL
        {
            RoadBand::Carriageway
        } else if height_in(co, seed, c + ux * (r - w), c + uz * (r - w)) > SEA_LEVEL {
            RoadBand::Shoulder
        } else {
            RoadBand::Off
        }
    };

    // Last, and only for candidates: the road has to be ON land. A radial
    // 40 m out of an inlet's far shore satisfies the window while the sample
    // itself sits in the water — measured, not hypothetical (the ring dipped
    // to 0.00 m before this guard). Costs one tap, and only on the ring.
    if band != RoadBand::Off && height_in(co, seed, x, z) < LAND_MIN_H {
        return RoadBand::Off;
    }
    band
}

// ── The ring as a SOLVED PATH (`DECISIONS.md` §open, ring path v0) ─────────
//
// **The ring stopped being a predicate on 2026-09-18, and the reason is a
// measurement rather than a preference.** `reference/ROADS.md` §1 framed the
// predicate as our answer to their `PathData` and it was the right answer for
// three months: inverting a curve the terrain already draws costs no state, no
// cap and no signature. What it cannot do is DECLINE a piece of ground. The
// centre line is wherever the shoreline is `ROAD_INLAND_M` out, and where that
// is a cliff face the road is on the cliff face — 3.8% of the ring over twelve
// seeds, which `tests/road.rs` gated the day before this landed, and which
// `examples/ring_breaks.rs` showed is the ONLY thing breaking the loop
// (ablate it and the biggest unbroken arc goes 54.4% -> 94.8%).
//
// A path can decline. The freedom it buys is the inland distance: measured,
// a standable radius exists on 99.4% of bearings inside a 25–65 m window and
// 100% inside 15–90 m, against 96.8% at the nominal 38–42 m. So the solve is
// not "route around the cliff" — there is nothing to route around — it is
// "stand a little further in, or a little further out, where that is ground".
//
// The path solve closes most breaks without changing ground. The remaining
// breaks require a bench (2026-09-19): cached, grade-limited control heights
// below feed a periodic cubic profile. The solver still reads raw terrain;
// ground queries blend toward that profile only inside the road's own band.
// `NOW.md` §0ring and `findings/road-continuity-20260919.md` carry the checks.
//
// And it makes the hot path CHEAPER, which is the part to keep in mind before
// calling it a cost: the predicate spent three to six `height` taps per query
// and the path spends a bearing lookup and up to five point-to-segment tests,
// none of which touch the noise field.

/// Bearings the ring is solved at.
///
/// **256 because that is the yaw LUT's size** (`yaw_lut.rs`), so a ring index
/// IS a yaw index and the two can never disagree about where a bearing points.
/// At the ring's radius it is a node every ~22 m, and the chord it cuts under
/// the true arc is `r(1 − cos(π/256))` ≈ **7 cm** — a thirtieth of the
/// carriageway, which is why the horizontal route remains a polyline. Its
/// vertical profile uses a periodic cubic spline: interpolating heights
/// linearly would introduce the contour trap at every bearing boundary.
pub const RING_BEARINGS: usize = 256;

/// **(knob)** The closest and furthest inland the solved ring may sit, metres.
///
/// `DECISIONS.md` §open. The nominal is still `ROAD_INLAND_M`; this is the
/// room the solve is allowed to use to find ground. Measured over eight
/// seeds, the share of bearings with a standable radius is 96.8% at the
/// nominal 38–42 m, 98.4% at 30–55, **99.4% at 25–65** and 100% at 15–90.
/// 20–70 takes the room that pays and stops short of a road on the beach or a
/// road in the interior.
pub const RING_INLAND_MIN: f32 = 20.0;
pub const RING_INLAND_MAX: f32 = 280.0;

/// **(knob)** Inland distances tried per shoreline crossing. 6 across a 50 m
/// window is one every 10 m; the ladder was 11 until every crossing on a
/// radial became a candidate source and the budget had to be shared.
pub const RING_INLAND_STEPS: usize = 16;

/// **(knob)** Shoreline crossings a radial may offer candidates from.
///
/// **One is not enough and the first draft proved that too.** Taking only the
/// innermost crossing makes the candidate sets of two adjacent bearings
/// DISJOINT wherever a radial enters an inlet — at the mouth, one bearing's
/// first crossing is the inlet's near shore and the next one's is the outer
/// coast 260 m further out, so the solve had no continuous choice to make and
/// the bend cap could not bite. This is the same multi-valued shoreline the
/// predicate forked on; the difference is that a solve can be handed all of
/// them and pick the branch that keeps the road together.
pub const RING_CROSSINGS: usize = 4;

/// **(knob)** Candidates kept per bearing, best node cost first. Wall 4: the
/// DP below is `O(RING_BEARINGS × RING_CANDIDATES³)` and this is the term
/// that squares, so it is a cap and not a hope.
pub const RING_CANDIDATES: usize = 48;

/// **(knob)** What the solve pays to stand on ground a player cannot.
///
/// A pure penalty in the same units as the others, set high enough that no
/// admissible amount of the other two can buy it: the widest offset costs
/// `30 × RING_OFFSET_COST` and the widest single bend `400 × RING_BEND_COST`,
/// so 10,000 is past both together by an order of magnitude. It is the whole
/// point of the solve and it is priced like it.
pub const RING_CLIFF_COST: f32 = 10_000.0;

/// **(knob)** Cost per unit of ground slope under a candidate.
///
/// **Walkable is not flat, and the first solve only asked for walkable.**
/// `CLIFF_SLOPE_RATIO` is 1.19 — about 50° — so a node can clear the cliff
/// bar and still be a hillside. Measured the day the path landed: with no
/// slope term the haven pad's rim reached slope **0.50 against the 0.21 it
/// had been**, because the pad is chosen ON the ring and the ring had settled
/// for passable. 20 per unit puts a 1.0 slope level with standing 20 m off
/// the nominal offset, which is the trade a road actually wants.
pub const RING_SLOPE_COST: f32 = 20.0;

/// **(knob)** Cost per metre away from `ROAD_INLAND_M`. 1.0, so the units
/// below are metres and the ladder reads as "how far would you walk inland to
/// avoid this".
pub const RING_OFFSET_COST: f32 = 1.0;

/// **(knob)** Cost per metre of radius change between adjacent bearings.
///
/// 2.0 — twice the offset's, because a road that swings 20 m in 22 m of arc
/// is a 45° kink and a road that sits 20 m further inland is just a road
/// further inland. This is the term that makes the result a ROAD rather than
/// the per-bearing argmin, and `the_ring_does_not_zigzag` gates it.
pub const RING_BEND_COST: f32 = 2.0;

/// **(knob)** The most the radius may move between adjacent bearings before
/// it stops being a road, metres.
///
/// **A cap, because pricing the bend alone does not work and the first draft
/// proved it.** At `RING_CLIFF_COST` 10,000 against `RING_BEND_COST` 2.0, the
/// solve will pay 5,000 m of detour to step around ONE unwalkable node — and
/// it did: the first run came back with radial jumps of up to **288 m between
/// adjacent bearings**, a road sprinting inland and back to dodge a rock, and
/// the standable share barely moved (96.5% against a 96.2% baseline) because
/// the ground BETWEEN two such nodes is nothing the solve ever looked at.
///
/// 12 m over the ~22 m arc between bearings is about 29° off tangential,
/// which is a road climbing a headland rather than a road turning inland.
pub const RING_MAX_BEND_M: f32 = 12.0;

/// **(knob)** Cost per metre of bend PAST [`RING_MAX_BEND_M`].
///
/// A soft wall rather than a hard one, so the DP stays total: a bearing whose
/// every candidate is out of reach still has a path, it just pays. 2,000 puts
/// five metres over the cap level with a cliff, so the solve will bend a
/// little further to find ground and will not sprint.
pub const RING_BEND_OVER_COST: f32 = 2_000.0;

/// **(knob)** What a bearing with no shoreline at all pays. Above the widest
/// offset so a real crossing always wins, below `RING_CLIFF_COST` so closing
/// the loop still beats standing on a cliff.
pub const RING_NO_SHORE_COST: f32 = 300.0;

/// **(knob)** Extra walkability probes per candidate, spread along the ring's
/// own direction either side of the node.
///
/// **A node is not a road and scoring one as if it were leaves the gaps
/// between them unscored** — measured: with node-only scoring the solve put
/// 98.5% of its NODES on standable ground and only 97.0% of the road, because
/// the ~22 m between two nodes is terrain nobody looked at. Two extra probes
/// at ±(half the arc) cover that span for three slope reads instead of one,
/// which is affordable where a true per-edge score (24² × 256 segments) is
/// not. It is an approximation and it is a good one only because
/// `RING_MAX_BEND_M` keeps the segment close to the arc.
pub const RING_SPAN_PROBES: usize = 2;

/// Segments either side of a point's own bearing that [`ring_band`] tests.
///
/// Two, so an index off by one still finds the nearest segment. The index is
/// exact (`bearing_index` binary-searches the same LUT the nodes are placed
/// on) and the window is the belt to that braces: a ring that doubles back
/// inside one sector would otherwise read as Off from a metre away.
pub const RING_SEG_WINDOW: i32 = 2;

/// **(knob)** Longitudinal grade budget as a share of the walkable slope.
/// `DECISIONS.md` §open, ring bench v0; reserve covers offset carriageways.
pub const RING_GRADE_HEADROOM: f32 = 0.8;
/// **(knob)** Blend from the graded shoulder back to the unmodified island.
/// `DECISIONS.md` §open, ring bench v0. The road core keeps its existing width.
pub const RING_BLEND_M: f32 = 12.0;
/// **(knob)** Preserve each site's approach before blending in road grading.
/// Multiple of its carved footprint, `DECISIONS.md` §open, ring bench v0.
pub const RING_SITE_CLEARANCE: f32 = 2.0;

const _: () = {
    assert!(RING_BEARINGS == 256);
    assert!(RING_INLAND_MIN > 0.0 && RING_INLAND_MIN < ROAD_INLAND_M);
    assert!(RING_INLAND_MAX > ROAD_INLAND_M);
    assert!(RING_INLAND_STEPS >= 2);
    assert!(RING_CROSSINGS >= 1);
    assert!(RING_CANDIDATES >= RING_CROSSINGS * 2);
    assert!(RING_CANDIDATES >= 2);
    // The penalty ladder has to be strictly ordered or the solve's preferences
    // are not the ones these doc comments claim.
    assert!(RING_CLIFF_COST > RING_NO_SHORE_COST);
    assert!(RING_NO_SHORE_COST > (RING_INLAND_MAX - ROAD_INLAND_M) * RING_OFFSET_COST);
    assert!(RING_BEND_COST > RING_OFFSET_COST);
    // Gentleness must never outbid passability.
    assert!(RING_SLOPE_COST * CLIFF_SLOPE_RATIO < RING_CLIFF_COST);
    assert!(RING_SEG_WINDOW >= 1);
    assert!(RING_SPAN_PROBES.is_multiple_of(2));
    // The wall has to be steep enough that a cliff cannot buy its way far
    // past it: five metres over is the whole of what a cliff is worth.
    assert!(RING_MAX_BEND_M > 0.0);
    assert!(RING_BEND_OVER_COST > RING_CLIFF_COST / 10.0);
};

/// The coast ring, solved once per seed: a closed polyline of
/// [`RING_BEARINGS`] nodes, stored as a radius per bearing.
///
/// A radius rather than an `(x, z)` pair because the bearing IS the index —
/// the node for index `i` stands at `ISLAND_SIZE/2 + yaw_dir(i) * r[i]`, so
/// storing the position too would be storing the index twice and inviting the
/// two to disagree.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct RingPath {
    pub r: [f32; RING_BEARINGS],
    /// Cubic B-spline control heights. Sampled and grade-limited at startup;
    /// queries never resample terrain or feed a carved height to the solver.
    pub y: [f32; RING_BEARINGS],
    pub graded: bool,
    /// Built: the road as it is laid, `ROAD_HALF_W` wide and narrowed at the
    /// sites in `narrow`. Unbuilt — while `haven` is still solving — every
    /// question is asked at the solver's `RING_PROBE_*` footprint, the one
    /// the whole site search was tuned against, so widening the road moved
    /// no site.
    pub built: bool,
    /// `[x, z, radius]` of each site the built road narrows through; radius
    /// 0 is an empty row.
    pub narrow: [[f32; 3]; RING_NARROWS],
}

impl RingPath {
    /// A ring at the middle of the radial bracket — the shape `Haven::EMPTY`
    /// and the fixtures need, never one a seed produces.
    pub const FLAT: RingPath = RingPath {
        r: [(ROAD_R_MIN + ROAD_R_MAX) * 0.5; RING_BEARINGS],
        y: [0.0; RING_BEARINGS],
        graded: false,
        built: false,
        narrow: [[0.0; 3]; RING_NARROWS],
    };

    /// Carriageway and shoulder half-widths at (x, z), metres.
    pub fn widths(&self, x: f32, z: f32) -> (f32, f32) {
        if !self.built {
            return (RING_PROBE_HALF_W, RING_PROBE_SHOULDER_HALF_W);
        }
        let mut t = 1.0f32;
        for n in &self.narrow {
            if n[2] <= 0.0 {
                continue;
            }
            let (dx, dz) = (x - n[0], z - n[1]);
            let d2 = dx * dx + dz * dz;
            let far = n[2] + RING_NARROW_TAPER_M;
            if d2 < far * far {
                t = t.min(((d2.sqrt() - n[2]) / RING_NARROW_TAPER_M).clamp(0.0, 1.0));
            }
        }
        let hw = RING_PROBE_HALF_W + (ROAD_HALF_W - RING_PROBE_HALF_W) * t;
        (hw, hw + (ROAD_SHOULDER_HALF_W - ROAD_HALF_W))
    }

    /// World position of node `i`, wrapping.
    pub fn node(&self, i: i32) -> (f32, f32) {
        let k = i.rem_euclid(RING_BEARINGS as i32) as usize;
        let (dx, dz) = crate::yaw_lut::yaw_dir((k as u16) << 8);
        let c = ISLAND_SIZE * 0.5;
        (c + dx * self.r[k], c + dz * self.r[k])
    }

    /// Cut/fill the carriageway and blend its shoulder into sampled ground.
    /// The profile is periodic and C1 across bearing boundaries. Combining
    /// segment masks by a smooth union avoids a nearest-segment crease at bends.
    pub fn ground(&self, raw: f32, x: f32, z: f32) -> f32 {
        if !self.graded {
            return raw;
        }
        let c = ISLAND_SIZE * 0.5;
        let (dx, dz) = (x - c, z - c);
        let radius2 = dx * dx + dz * dz;
        let reach = ROAD_SHOULDER_HALF_W + RING_BLEND_M;
        let lo = ROAD_R_MIN - RING_INLAND_MAX - reach;
        let hi = ROAD_R_MAX + reach;
        if radius2 < lo * lo || radius2 > hi * hi {
            return raw;
        }
        let bearing = bearing_index(dx, dz);
        let shoulder = self.widths(x, z).1;
        let reach = shoulder + RING_BLEND_M;
        let mut outside = 1.0;
        let mut k = bearing as i32 - RING_SEG_WINDOW;
        while k <= bearing as i32 + RING_SEG_WINDOW {
            let (ax, az) = self.node(k);
            let (bx, bz) = self.node(k + 1);
            let d2 = seg_dist2(ax, az, bx, bz, x, z);
            if d2 < reach * reach {
                let t = ((d2.sqrt() - shoulder) / RING_BLEND_M).clamp(0.0, 1.0);
                outside *= t * t * (3.0 - 2.0 * t);
            }
            k += 1;
        }
        if outside == 1.0 {
            return raw;
        }
        // The bearing lookup rounds to nearest; choose the sector containing
        // the ray, then a cross-ratio interpolant (no atan2 or height taps).
        let mut i = bearing;
        let (ax, az) = crate::yaw_lut::yaw_dir((i as u16) << 8);
        if dx * az - dz * ax < 0.0 {
            i = (i + RING_BEARINGS - 1) % RING_BEARINGS;
        }
        let j = (i + 1) % RING_BEARINGS;
        let (ax, az) = crate::yaw_lut::yaw_dir((i as u16) << 8);
        let (bx, bz) = crate::yaw_lut::yaw_dir((j as u16) << 8);
        let pa = dx * az - dz * ax;
        let pb = dz * bx - dx * bz;
        let t = (pa / (pa + pb)).clamp(0.0, 1.0);
        let u = 1.0 - t;
        let a = self.y[(i + RING_BEARINGS - 1) % RING_BEARINGS];
        let b = self.y[i];
        let c = self.y[j];
        let d = self.y[(j + 1) % RING_BEARINGS];
        let target = (u * u * u * a
            + (3.0 * t * t * t - 6.0 * t * t + 4.0) * b
            + (-3.0 * t * t * t + 3.0 * t * t + 3.0 * t + 1.0) * c
            + t * t * t * d)
            / 6.0;
        if outside == 0.0 {
            return target.max(LAND_MIN_H);
        }
        raw + (target - raw) * (1.0 - outside)
    }

    /// Squared distance from a point to the ring's centre line.
    ///
    /// Only the segments within [`RING_SEG_WINDOW`] of the point's own bearing
    /// are tested, which is what makes this cheap; `the_ring_band_agrees_with_
    /// the_whole_polyline` checks that against all 256 on a grid.
    pub fn dist2(&self, x: f32, z: f32) -> f32 {
        let c = ISLAND_SIZE * 0.5;
        let i = bearing_index(x - c, z - c) as i32;
        let mut out = f32::MAX;
        let mut k = i - RING_SEG_WINDOW;
        while k <= i + RING_SEG_WINDOW {
            let (ax, az) = self.node(k);
            let (bx, bz) = self.node(k + 1);
            out = out.min(seg_dist2(ax, az, bx, bz, x, z));
            k += 1;
        }
        out
    }
}

/// Yaw-LUT index of a direction, trig-free and exact against the table.
///
/// **Wall 1 has no `atan2`**, so the index is recovered the way the table was
/// built: fold the direction into the first octant, where `|x| / |z|` rises
/// monotonically from 0 to 1 across indices 0..=32, binary-search it there,
/// then unfold. Eight compares and one divide, against the three to six
/// `height` taps the predicate this replaces spent.
///
/// `(0, 0)` answers 0 rather than panicking — the island centre is 600 m from
/// any ring and its index is never read for anything but a segment window.
pub fn bearing_index(dx: f32, dz: f32) -> usize {
    let (ax, az) = (fabs(dx), fabs(dz));
    // Octant 0 is [0, 45°) from +Z toward +X: x small, z large, both positive.
    let (num, den, swapped) = if ax <= az {
        (ax, az, false)
    } else {
        (az, ax, true)
    };
    let t = if den > 0.0 { num / den } else { 0.0 };
    // LUT indices 0..=32 span the first octant; their x/z ratio is increasing.
    let (mut lo, mut hi) = (0usize, 32usize);
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        let (mx, mz) = crate::yaw_lut::yaw_dir((mid as u16) << 8);
        if mx <= t * mz {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    // Round to the NEARER of the bracketing entries rather than always down.
    // An exact LUT direction re-enters here as its own ratio and lands on the
    // boundary, where a floor answers `i - 1` about a third of the time — 68
    // of 256, measured. It is inside `RING_SEG_WINDOW` either way, but an
    // index that cannot recover the direction it was built from is a defect
    // waiting for the next caller that needs it to be exact.
    let (lx, lz) = crate::yaw_lut::yaw_dir((lo as u16) << 8);
    let (hx, hz) = crate::yaw_lut::yaw_dir((hi as u16) << 8);
    let dlo = fabs(t * lz - lx) / lz.max(1.0e-6);
    let dhi = fabs(t * hz - hx) / hz.max(1.0e-6);
    let lo = if dhi < dlo { hi } else { lo };
    let o = if swapped { 64 - lo } else { lo };
    // Unfold by quadrant. Index 0 is +Z and the table turns toward +X.
    let q = match (dx >= 0.0, dz >= 0.0) {
        (true, true) => o,         //   0°..90°
        (true, false) => 128 - o,  //  90°..180°
        (false, false) => 128 + o, // 180°..270°
        (false, true) => 256 - o,  // 270°..360°
    };
    q % RING_BEARINGS
}

/// Where a point stands relative to the solved coast ring.
///
/// The band is measured PERPENDICULAR to the road, which the predicate this
/// replaces could not do — it measured radially, and where the coast turns,
/// a radial width is a foreshortened one.
pub fn ring_band(ring: &RingPath, x: f32, z: f32) -> RoadBand {
    let c = ISLAND_SIZE * 0.5;
    let (dx, dz) = (x - c, z - c);
    let d2 = dx * dx + dz * dz;
    // Broad phase in squared radius, so the whole interior and the whole sea
    // answer in two compares and no root.
    let lo = ROAD_R_MIN - RING_INLAND_MAX - ROAD_SHOULDER_HALF_W;
    let hi = ROAD_R_MAX + ROAD_SHOULDER_HALF_W;
    if d2 < lo * lo || d2 > hi * hi {
        return RoadBand::Off;
    }
    let d = ring.dist2(x, z).sqrt();
    if d > ROAD_SHOULDER_HALF_W {
        return RoadBand::Off;
    }
    let (hw, sw) = ring.widths(x, z);
    if d <= hw {
        RoadBand::Carriageway
    } else if d <= sw {
        RoadBand::Shoulder
    } else {
        RoadBand::Off
    }
}

/// One bearing's candidate centre radii, with the cost of standing on each.
struct RingCand {
    r: [f32; RING_CANDIDATES],
    cost: [f32; RING_CANDIDATES],
    n: usize,
}

/// Solve the coast ring for a seed.
///
/// Three steps, and the middle one is the whole idea. Per bearing: bisect the
/// shoreline the way `haven` does; offer a ladder of inland distances against
/// it as candidate radii; then choose one radius per bearing by a cyclic
/// shortest path whose edge cost is `|Δr|`, so the answer is a road rather
/// than 256 independent argmins.
///
/// Runs once, at `haven()`. Nothing in the tick repeats it.
/// How far inland of the shore the ring WANTS to run at bearing `i`, metres.
///
/// **The ring used to want 40 m everywhere**, so it traced the coastline at a
/// fixed offset — a concentric circle a player reads as a racetrack, not a
/// road (operator, 2026-09-28: "roads needs to be more natural"). A real
/// coast road leaves the shore to cut behind a headland and comes back to it
/// in a bay. This is that wander: smooth value noise around the loop, eight
/// lobes, between [`RING_WANDER_MIN`] and [`RING_WANDER_MAX`]. It only moves
/// what the DP prefers — cliffs, water and the bend cap still decide.
pub fn ring_wander(seed: u64, i: usize) -> f32 {
    const LOBE: usize = 32;
    const LOBES: usize = RING_BEARINGS / LOBE;
    let k0 = (i / LOBE) % LOBES;
    let k1 = (k0 + 1) % LOBES;
    let t = (i % LOBE) as f32 * (1.0 / LOBE as f32);
    let v = |k: usize| {
        (cell_hash(seed, k as i32, 0, CH_RING_WANDER) >> 40) as f32 * (1.0 / 16_777_216.0)
    };
    let n = lerp(v(k0), v(k1), fade(t));
    RING_WANDER_MIN + (RING_WANDER_MAX - RING_WANDER_MIN) * n
}

/// Nearest the ring's wander asks to come to the shore, metres.
pub const RING_WANDER_MIN: f32 = 28.0;
/// Farthest inland it asks to go, metres.
pub const RING_WANDER_MAX: f32 = 260.0;
const CH_RING_WANDER: u32 = 184;

const _: () = {
    assert!(RING_WANDER_MIN >= RING_INLAND_MIN && RING_WANDER_MAX <= RING_INLAND_MAX);
    assert!(RING_BEARINGS.is_multiple_of(32));
};

/// Round the solved ring's corners: a few passes of a `[1, 2, 1]` kernel over
/// the radii, each node moved only if the smoothed spot is still dry and
/// walkable. The DP prices a bend by its size, not its sharpness, so what it
/// returns is a polyline of radial kinks; this is what makes it sweep.
fn smooth_ring(seed: u64, ring: &mut RingPath) {
    let c = ISLAND_SIZE * 0.5;
    for _ in 0..RING_SMOOTH_PASSES {
        let prev = ring.r;
        for i in 0..RING_BEARINGS {
            let a = prev[(i + RING_BEARINGS - 1) % RING_BEARINGS];
            let b = prev[(i + 1) % RING_BEARINGS];
            let want = (a + 2.0 * prev[i] + b) * 0.25;
            if !(ROAD_R_MIN..=ROAD_R_MAX).contains(&want) {
                continue;
            }
            let (dx, dz) = crate::yaw_lut::yaw_dir((i as u16) << 8);
            let (x, z) = (c + dx * want, c + dz * want);
            if height(seed, x, z) < LAND_MIN_H || slope(seed, x, z) > CLIFF_SLOPE_RATIO {
                continue;
            }
            ring.r[i] = want;
        }
    }
}

/// Passes of [`smooth_ring`].
pub const RING_SMOOTH_PASSES: usize = 4;

pub fn solve_ring(seed: u64) -> RingPath {
    let c = ISLAND_SIZE * 0.5;
    let mut cands: [RingCand; RING_BEARINGS] = core::array::from_fn(|_| RingCand {
        r: [0.0; RING_CANDIDATES],
        cost: [0.0; RING_CANDIDATES],
        n: 0,
    });

    let mut i = 0usize;
    while i < RING_BEARINGS {
        let (dx, dz) = crate::yaw_lut::yaw_dir((i as u16) << 8);
        // EVERY land->water crossing on this radial, bisected. See
        // `RING_CROSSINGS` for why one is not enough.
        let inner = ROAD_R_MIN + RING_INLAND_MIN;
        let outer = ROAD_R_MAX + RING_INLAND_MAX;
        let mut shore = [-1.0f32; RING_CROSSINGS];
        let mut n_shore = 0usize;
        let mut lo = inner;
        let mut wet = height(seed, c + dx * inner, c + dz * inner) <= SEA_LEVEL;
        while lo < outer && n_shore < RING_CROSSINGS {
            let hi = (lo + HAVEN_MARCH_M).min(outer);
            let hi_wet = height(seed, c + dx * hi, c + dz * hi) <= SEA_LEVEL;
            if !wet && hi_wet {
                // Land -> water inside [lo, hi]: bisect it.
                let (mut a, mut b) = (lo, hi);
                let mut k = 0i32;
                while k < HAVEN_BISECT_ITERS {
                    let mid = (a + b) * 0.5;
                    if height(seed, c + dx * mid, c + dz * mid) > SEA_LEVEL {
                        a = mid;
                    } else {
                        b = mid;
                    }
                    k += 1;
                }
                shore[n_shore] = a;
                n_shore += 1;
            }
            wet = hi_wet;
            lo = hi;
        }

        let cand = &mut cands[i];
        let mut slot = 0usize;
        while slot < RING_CROSSINGS.max(1) * RING_INLAND_STEPS {
            let xi = slot / RING_INLAND_STEPS;
            let s = slot % RING_INLAND_STEPS;
            slot += 1;
            if xi > 0 && xi >= n_shore {
                break;
            }
            let f = s as f32 / (RING_INLAND_STEPS - 1) as f32;
            let (r, base) = if n_shore > 0 {
                let inland = RING_INLAND_MIN + (RING_INLAND_MAX - RING_INLAND_MIN) * f;
                (
                    shore[xi] - inland,
                    fabs(inland - ring_wander(seed, i)) * RING_OFFSET_COST,
                )
            } else {
                // No shore on this bearing: offer the bracket itself so the
                // loop can still close, and price it above any real crossing.
                (
                    ROAD_R_MIN + (ROAD_R_MAX - ROAD_R_MIN) * f,
                    RING_NO_SHORE_COST,
                )
            };
            if !(ROAD_R_MIN..=ROAD_R_MAX).contains(&r) {
                continue;
            }
            // The node, and the span it will have to carry either side of it.
            // Tangential, because that is the direction the road runs.
            let (tx, tz) = (-dz, dx);
            let half_arc = r * core::f32::consts::PI / RING_BEARINGS as f32;
            let mut bad = 0usize;
            let mut probe = 0usize;
            while probe <= RING_SPAN_PROBES {
                let off = if probe == 0 {
                    0.0
                } else if probe % 2 == 1 {
                    half_arc
                } else {
                    -half_arc
                };
                let (px, pz) = (c + dx * r + tx * off, c + dz * r + tz * off);
                if height(seed, px, pz) < LAND_MIN_H || slope(seed, px, pz) > CLIFF_SLOPE_RATIO {
                    bad += 1;
                }
                probe += 1;
            }
            // Gentleness on top of passability: the probes above answer
            // "could a player stand here at all", this answers "is this
            // pleasant ground for a road", and the pad that gets built on the
            // ring inherits the answer.
            let cost = base
                + bad as f32 * RING_CLIFF_COST
                + slope(seed, c + dx * r, c + dz * r) * RING_SLOPE_COST;
            if cand.n < RING_CANDIDATES {
                cand.r[cand.n] = r;
                cand.cost[cand.n] = cost;
                cand.n += 1;
            }
        }
        // A bearing with nothing admissible still needs a node, or the ring is
        // not a ring. The bracket's middle is the honest fallback and it is
        // priced as the worst thing here.
        if cand.n == 0 {
            cand.r[0] = (ROAD_R_MIN + ROAD_R_MAX) * 0.5;
            cand.cost[0] = RING_CLIFF_COST + RING_NO_SHORE_COST;
            cand.n = 1;
        }
        i += 1;
    }

    // Cyclic shortest path: for each candidate the first bearing could take,
    // run the chain and close it back. The best closed loop wins; ties go to
    // the lower start index, so the answer is order-independent.
    let mut best_total = f32::MAX;
    let mut best: RingPath = RingPath::FLAT;
    let mut dp = vec![0.0f32; RING_BEARINGS * RING_CANDIDATES].into_boxed_slice();
    let mut from = vec![0u8; RING_BEARINGS * RING_CANDIDATES].into_boxed_slice();

    let mut start = 0usize;
    while start < cands[0].n {
        let mut b = 0usize;
        while b < RING_BEARINGS {
            let n = cands[b].n;
            let mut k = 0usize;
            while k < n {
                let here = cands[b].cost[k];
                dp[b * RING_CANDIDATES + k] = if b == 0 {
                    if k == start {
                        here
                    } else {
                        f32::MAX
                    }
                } else {
                    let mut bestp = f32::MAX;
                    let mut bestj = 0u8;
                    let mut j = 0usize;
                    while j < cands[b - 1].n {
                        let prev = dp[(b - 1) * RING_CANDIDATES + j];
                        if prev < f32::MAX {
                            let dr = fabs(cands[b].r[k] - cands[b - 1].r[j]);
                            let bend = dr * RING_BEND_COST
                                + (dr - RING_MAX_BEND_M).max(0.0) * RING_BEND_OVER_COST;
                            let t = prev + bend;
                            if t < bestp {
                                bestp = t;
                                bestj = j as u8;
                            }
                        }
                        j += 1;
                    }
                    from[b * RING_CANDIDATES + k] = bestj;
                    if bestp == f32::MAX {
                        f32::MAX
                    } else {
                        bestp + here
                    }
                };
                k += 1;
            }
            b += 1;
        }
        // Close the loop back onto `start`.
        let last = RING_BEARINGS - 1;
        let mut k = 0usize;
        while k < cands[last].n {
            let tail = dp[last * RING_CANDIDATES + k];
            if tail < f32::MAX {
                let dr = fabs(cands[0].r[start] - cands[last].r[k]);
                let closing =
                    dr * RING_BEND_COST + (dr - RING_MAX_BEND_M).max(0.0) * RING_BEND_OVER_COST;
                let total = tail + closing;
                if total < best_total {
                    best_total = total;
                    // Walk the chain back.
                    let mut path = RingPath::FLAT;
                    let mut cur = k;
                    let mut b = last;
                    loop {
                        path.r[b] = cands[b].r[cur];
                        if b == 0 {
                            break;
                        }
                        cur = from[b * RING_CANDIDATES + cur] as usize;
                        b -= 1;
                    }
                    best = path;
                }
            }
            k += 1;
        }
        start += 1;
    }
    smooth_ring(seed, &mut best);
    for i in 0..RING_BEARINGS {
        let (x, z) = best.node(i as i32);
        best.y[i] = height(seed, x, z).max(LAND_MIN_H);
    }
    // Symmetric bounded relaxation conserves the profile's mean height:
    // a steep pair shares its excess instead of propagating a deep cut around
    // the loop. B-spline derivatives are convex sums of these differences.
    for _ in 0..RING_BEARINGS {
        for i in 0..RING_BEARINGS {
            let j = (i + 1) % RING_BEARINGS;
            let (ax, az) = crate::yaw_lut::yaw_dir((i as u16) << 8);
            let (bx, bz) = crate::yaw_lut::yaw_dir((j as u16) << 8);
            let span =
                ((bx - ax) * (bx - ax) + (bz - az) * (bz - az)).sqrt() * best.r[i].min(best.r[j]);
            let cap = span * CLIFF_SLOPE_RATIO * RING_GRADE_HEADROOM;
            let delta = best.y[i] - best.y[j];
            let excess = (fabs(delta) - cap).max(0.0) * 0.5;
            let shift = if delta < 0.0 { -excess } else { excess };
            best.y[i] -= shift;
            best.y[j] += shift;
        }
    }
    best.graded = true;
    best
}

// --- Bays: where the route stops being uniform (TERRAIN.md §1 stage 7) ----
//
// Stage 7 asks for "junk piles at bay mouths, slightly denser slots". The
// road as built pays the same per-mille the whole way round, so the loop is
// a constant-value treadmill: no stretch of it is worth preferring, and a
// circulation loop with no preferred stretch is a commute. What follows is
// the smallest thing that makes the ring have PLACES on it.
//
// The measurement reuses stage 7's own trick — never locate the coastline,
// only test against it. For a sample on the ring, its own shoreline sits at
// r = d + ROAD_INLAND_M along its outward radial (that IS the road's
// definition). Probe `height` at the SAME radius r on the two bearings
// BAY_SPAN_YAW to either side and ask only whether each is land:
//
//   * in a bay, our shoreline is indented, so the neighbours' shorelines are
//     farther out and radius r is still inland of them  -> land, land
//   * on a headland, ours is the one that juts, so r is past theirs -> sea
//   * on straight coast the probes land on the shoreline itself and split
//
// So `votes == 2` is "the coast curves around water here", which is the
// sheltered arc flotsam collects in and the thing a player can learn the
// shape of. Two `height` taps, no march, no bisect, no memo — the same
// budget road_band already spends, and paid only on the shoulder.
//
// It is deliberately a REDISTRIBUTION, not a raise. `tests/haven.rs`'s
// HAVEN_PRIZE_RATIO_MIN and `ci/haven_prize.mjs` both price the pad against
// the shoulder it replaces, and its own doc says the floor is set "high
// enough that ... doubling the shoulder rate does" trip it. Inflating the
// route to make bays interesting would have spent the destination's lead to
// buy it. Conserving the mean says the same thing better anyway: the road
// pays what it always paid, and now WHERE you walk it decides what you get.

/// Half the angular span between the two coast probes, in yaw-LUT units
/// (65,536 = one turn). 2,048 = 1/32 turn ≈ 188 m of arc at the ring's
/// ~960 m radius, about a quarter of the coast wobble's dominant lobe
/// (COAST_FREQ = 1/900 m), so the probes sit on the headlands flanking a
/// bay rather than inside it (DECISIONS.md §open: bay slots v0).
pub const BAY_SPAN_YAW: u16 = 2048;
/// Per-mille of sheltered (bay) shoulder cells that become barrel slots.
pub const ROAD_BAY_BARREL_PERMILLE: u16 = 320;
/// Per-mille on the open coast — headlands and straight shore. Set with the
/// above so the measured island-wide shoulder mean stays on
/// ROAD_BARREL_PERMILLE (DECISIONS.md §open: bay slots v0).
pub const ROAD_OPEN_BARREL_PERMILLE: u16 = 150;

const _: () = {
    // The bay is the denser end or the whole thing is decoration, and the
    // open coast is the sparser end or the "redistribution" is a raise.
    assert!(ROAD_BAY_BARREL_PERMILLE > ROAD_BARREL_PERMILLE);
    assert!(ROAD_OPEN_BARREL_PERMILLE < ROAD_BARREL_PERMILLE);
    // Both are per-mille of a 1,000-sided draw, so neither may saturate it:
    // a rate at 1,000 would line the shoulder solid and stop being a rate.
    assert!(ROAD_BAY_BARREL_PERMILLE < 1000);
    assert!(ROAD_OPEN_BARREL_PERMILLE > 0);
    // A zero span would put both probes on the sample's own bearing, which
    // reads every point as its own neighbour and classifies the ring
    // constant — the failure mode that looks like a working gate.
    assert!(BAY_SPAN_YAW > 0);
};

// --- Roadside junk (Rust's roadside spawns) ------------------------------
//
// Rust lines its roads with more than barrels: red oil barrels, road signs
// you smash for metal, food boxes, and junk piles — "1-4 barrels and if
// you're lucky, a crate" around a wrecked car or a tyre stack, which "only
// spawn next to roads and powerlines" (changelist 2610, devblog 145). The
// open shoulder draws the barrel first and these on the bands above it, so
// a cell that held a barrel still holds it. A junk pile is a 32 m block of
// road where the shoulder and the verge beside it fill densely with junk.

/// Shoulder chance of a red oil barrel, permille, drawn above the barrel's.
pub const ROAD_OIL_BARREL_PERMILLE: u16 = 40;
/// …of a road sign.
pub const ROAD_SIGN_PERMILLE: u16 = 50;
/// …of a food box.
pub const ROAD_FOOD_PERMILLE: u16 = 20;

/// Cells per side of a junk-pile block. Four cells is 32 m of road.
pub const JUNK_BLOCK_CELLS: i32 = 4;
/// Chance a block is a junk pile, permille. Only blocks a road crosses
/// show it.
pub const JUNK_PILE_PERMILLE: u16 = 120;
/// How far from a road's centre line a junk pile's debris spreads, metres —
/// the shoulder and the verge beyond it.
pub const JUNK_REACH_M: f32 = 12.0;
/// Chance a debris cell around a pile holds something, permille.
pub const JUNK_FILL_PERMILLE: u16 = 350;
/// Where a pile's heart may stand, metres from the road's centre line: the
/// outer shoulder, so the wreck sits beside the road and the barrels at its
/// edge.
pub const JUNK_PILE_D_MIN: f32 = ROAD_HALF_W + 2.0;
pub const JUNK_PILE_D_MAX: f32 = ROAD_SHOULDER_HALF_W + 1.0;
/// How far the wreck stands from the pile's heart, metres along each axis.
/// It and the three cells' junk keep apart by construction: the junk sits
/// [`JUNK_NEAR_MIN_M`]..[`JUNK_NEAR_MAX_M`] from the heart in the other
/// three quadrants.
pub const JUNK_CAR_OFFSET_M: f32 = 2.6;
pub const JUNK_NEAR_MIN_M: f32 = 0.7;
pub const JUNK_NEAR_MAX_M: f32 = 1.8;

const CH_JUNK: u32 = 216;
const CH_JUNK_HEART: u32 = 217;

const _: () = {
    assert!(
        ROAD_BAY_BARREL_PERMILLE
            + ROAD_OIL_BARREL_PERMILLE
            + ROAD_SIGN_PERMILLE
            + ROAD_FOOD_PERMILLE
            < 1000
    );
    assert!(JUNK_REACH_M > ROAD_SHOULDER_HALF_W);
    assert!(JUNK_FILL_PERMILLE < 1000 && JUNK_PILE_PERMILLE < 1000);
    // Every pile slot stays inside its own cell.
    assert!(JUNK_CAR_OFFSET_M < CELL_SIZE && JUNK_NEAR_MAX_M < CELL_SIZE);
    // The wreck, wherever its yaw puts its corners, misses the junk in the
    // quadrants beside it: the nearest junk is `CAR_OFFSET - NEAR_MAX` across
    // one axis and `CAR_OFFSET + NEAR_MIN` along the other.
    assert!(
        (JUNK_CAR_OFFSET_M - JUNK_NEAR_MAX_M) * (JUNK_CAR_OFFSET_M - JUNK_NEAR_MAX_M)
            + (JUNK_CAR_OFFSET_M + JUNK_NEAR_MIN_M) * (JUNK_CAR_OFFSET_M + JUNK_NEAR_MIN_M)
            > (CAR_WRECK_R_M * SLOT_SCALE_MAX + 0.5) * (CAR_WRECK_R_M * SLOT_SCALE_MAX + 0.5)
    );
    // The pile's heart is out of the carriageway and the wreck within reach.
    assert!(JUNK_PILE_D_MIN > ROAD_HALF_W);
    assert!(JUNK_PILE_D_MAX + JUNK_CAR_OFFSET_M * 1.4143 < JUNK_REACH_M);
};

/// Is the block holding cell `(cx, cz)` a junk pile?
pub fn junk_block(seed: u64, cx: i32, cz: i32) -> bool {
    let h = cell_hash(
        seed,
        cx.div_euclid(JUNK_BLOCK_CELLS),
        cz.div_euclid(JUNK_BLOCK_CELLS),
        CH_JUNK,
    );
    ((h >> 20) % 1000) < JUNK_PILE_PERMILLE as u64
}

/// What sits at a pile's heart beside the wreck, from a 0..100 pick.
fn junk_pick(pick: u16) -> Occupant {
    match pick {
        0..=44 => Occupant::BarrelSlot,
        45..=64 => Occupant::OilBarrel,
        65..=79 => Occupant::TireStack,
        _ => Occupant::FoodCrate,
    }
}

/// What lies scattered round a pile, from a 0..100 pick.
fn debris_pick(pick: u16) -> Occupant {
    match pick {
        0..=49 => Occupant::BarrelSlot,
        50..=69 => Occupant::OilBarrel,
        70..=89 => Occupant::TireStack,
        _ => Occupant::FoodCrate,
    }
}

/// The heart of the junk pile in the block holding cell `(cx, cz)`: a cell
/// CORNER, as lattice indices, and the road's yaw there — or `None` when no
/// interior corner of the block stands on the outer shoulder.
///
/// A corner because four cells meet there, so four slots can stand within
/// a couple of metres of each other — a pile, where one slot per 8 m cell
/// only ever made a scatter. The nine interior corners are tried in an
/// order the block's own hash picks, so which one wins is not always the
/// north-west.
fn junk_heart(seed: u64, haven: &Haven, cx: i32, cz: i32) -> Option<(i32, i32, u8)> {
    let bx = cx.div_euclid(JUNK_BLOCK_CELLS);
    let bz = cz.div_euclid(JUNK_BLOCK_CELLS);
    let start = (cell_hash(seed, bx, bz, CH_JUNK_HEART) % 9) as i32;
    for k in 0..9 {
        // Stride 2 is coprime to 9, so the walk visits all nine.
        let i = (start + k * 2) % 9;
        let gx = bx * JUNK_BLOCK_CELLS + 1 + i % 3;
        let gz = bz * JUNK_BLOCK_CELLS + 1 + i / 3;
        let (x, z) = (gx as f32 * CELL_SIZE, gz as f32 * CELL_SIZE);
        if let Some((d, yaw)) = road_near(haven, x, z, JUNK_PILE_D_MAX) {
            if d >= JUNK_PILE_D_MIN {
                return Some((gx, gz, yaw));
            }
        }
    }
    None
}

/// Is every corner of a wreck's body at (x, z, yaw), at the widest slot
/// scale, off every carriageway?
fn car_corners_clear(seed: u64, haven: &Haven, x: f32, z: f32, yaw: u8) -> bool {
    let (sn, cs) = crate::yaw_lut::yaw_dir((yaw as u16) << 8);
    let b = CAR_WRECK_BOXES[0];
    let (hx, hz) = (b[3] * 0.5 * SLOT_SCALE_MAX, b[5] * 0.5 * SLOT_SCALE_MAX);
    [(-hx, -hz), (-hx, hz), (hx, -hz), (hx, hz)]
        .iter()
        .all(|&(lx, lz)| {
            // Local +Z is (sin, cos), local +X is (cos, −sin): `boxes_block`'s basis.
            let wx = x + lx * cs + lz * sn;
            let wz = z - lx * sn + lz * cs;
            road_band(seed, haven, wx, wz) != RoadBand::Carriageway
        })
}

/// A junk-pile slot for cell `(cx, cz)` if it is one of the four cells round
/// its block's heart: where it stands, what it is, and its yaw.
///
/// The cell farthest from the road takes the wreck, parked along the road;
/// the other three put a barrel, an oil drum, a tyre stack or a food box
/// just off the heart. `h` is the cell's scatter hash.
fn junk_pile_slot(
    seed: u64,
    haven: &Haven,
    cx: i32,
    cz: i32,
    h: u64,
) -> Option<(f32, f32, Occupant, u8)> {
    let (gx, gz, road_yaw) = junk_heart(seed, haven, cx, cz)?;
    let (ox, oz) = (gx - cx, gz - cz);
    if !(0..=1).contains(&ox) || !(0..=1).contains(&oz) {
        return None;
    }
    // From the heart into this cell.
    let ux = if ox == 0 { 1.0 } else { -1.0 };
    let uz = if oz == 0 { 1.0 } else { -1.0 };
    let (px, pz) = (gx as f32 * CELL_SIZE, gz as f32 * CELL_SIZE);
    let off = |sx: f32, sz: f32| {
        road_near(
            haven,
            px + sx * JUNK_CAR_OFFSET_M,
            pz + sz * JUNK_CAR_OFFSET_M,
            JUNK_REACH_M + 4.0,
        )
        .map_or(f32::MAX, |(d, _)| d)
    };
    let mut car = (1.0f32, 1.0f32);
    let mut best = f32::MIN;
    for q in [(1.0, 1.0), (-1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)] {
        let d = off(q.0, q.1);
        if d > best {
            best = d;
            car = q;
        }
    }
    if car == (ux, uz) {
        let x = px + ux * JUNK_CAR_OFFSET_M;
        let z = pz + uz * JUNK_CAR_OFFSET_M;
        let yaw = road_yaw
            .wrapping_add(((h >> 28) & 0x0F) as u8)
            .wrapping_sub(8)
            .wrapping_add(if (h >> 32) & 1 == 0 { 0 } else { 128 });
        // Clear of the nearest centre line, and every corner of the body off
        // every carriageway — a junction's other road, or a landmark trail,
        // is not the road the yaw was read off.
        let car_ok = best >= ROAD_HALF_W + JUNK_CAR_CLEAR_M * SLOT_SCALE_MAX
            && car_corners_clear(seed, haven, x, z, yaw);
        let o = if car_ok {
            Occupant::CarWreck
        } else {
            Occupant::TireStack
        };
        return Some((x, z, o, yaw));
    }
    let span = JUNK_NEAR_MAX_M - JUNK_NEAR_MIN_M;
    let a = JUNK_NEAR_MIN_M + ((h >> 54) & 0x1F) as f32 * (span / 31.0);
    let b = JUNK_NEAR_MIN_M + ((h >> 59) & 0x1F) as f32 * (span / 31.0);
    let o = junk_pick(((h >> 44) % 100) as u16);
    Some((px + ux * a, pz + uz * b, o, ((h >> 28) & 0xFF) as u8))
}

/// Distance from (x, z) to the nearest road centre line within `reach`,
/// and the yaw of that road there, or `None`. The yaw is the road's own
/// heading as a `yaw_lut` index, so a slot seated with it lies along the
/// road.
fn road_near(haven: &Haven, x: f32, z: f32, reach: f32) -> Option<(f32, u8)> {
    let mut best: Option<(f32, u8)> = None;
    let c = ISLAND_SIZE * 0.5;
    let (dx, dz) = (x - c, z - c);
    let d2 = dx * dx + dz * dz;
    let lo = ROAD_R_MIN - RING_INLAND_MAX - reach;
    let hi = ROAD_R_MAX + reach;
    if d2 >= lo * lo && d2 <= hi * hi {
        let d = haven.ring.dist2(x, z).sqrt();
        if d <= reach {
            let k = bearing_index(dx, dz) as i32;
            let (ax, az) = haven.ring.node(k - 1);
            let (bx, bz) = haven.ring.node(k + 1);
            best = Some((d, bearing_index(bx - ax, bz - az) as u8));
        }
    }
    for road in haven.roads.iter() {
        if !road.live
            || x < road.px.min(road.rx) - reach - SIDE_ROAD_BEND_M
            || x > road.px.max(road.rx) + reach + SIDE_ROAD_BEND_M
            || z < road.pz.min(road.rz) - reach - SIDE_ROAD_BEND_M
            || z > road.pz.max(road.rz) + reach + SIDE_ROAD_BEND_M
        {
            continue;
        }
        let d = road.dist2(x, z).sqrt();
        if d <= reach && best.is_none_or(|(b, _)| d < b) {
            let (ex, ez) = (road.rx - road.px, road.rz - road.pz);
            best = Some((d, bearing_index(ex, ez) as u8));
        }
    }
    best
}

/// Is this point on a sheltered arc of coast — a bay rather than a headland
/// or open shore? Pure, two `height` taps, and meaningful only near the ring
/// (it asks about the coastline the sample's own radial crosses).
pub fn in_bay(seed: u64, x: f32, z: f32) -> bool {
    in_bay_in(&mut Direct, seed, x, z)
}

fn in_bay_in<C: Corners>(co: &mut C, seed: u64, x: f32, z: f32) -> bool {
    let c = ISLAND_SIZE * 0.5;
    let dx = x - c;
    let dz = z - c;
    let d = (dx * dx + dz * dz).sqrt();
    if d < ROAD_R_MIN {
        // Inside the bracket the road can live in there is no coastline to
        // be sheltered by, and the normalize below would be unguarded.
        return false;
    }
    let ux = dx / d;
    let uz = dz / d;
    // The sample's own shoreline, by the road's definition of one.
    let r = d + ROAD_INLAND_M;

    // Rotate the radial by ±BAY_SPAN_YAW. The LUT is the only trig this
    // crate has (wall 1), and one lookup serves both signs.
    let (cs, sn) = crate::yaw_lut::yaw_dir(BAY_SPAN_YAW);
    let (ax, az) = (ux * cs - uz * sn, ux * sn + uz * cs);
    let (bx, bz) = (ux * cs + uz * sn, uz * cs - ux * sn);

    height_in(co, seed, c + ax * r, c + az * r) > SEA_LEVEL
        && height_in(co, seed, c + bx * r, c + bz * r) > SEA_LEVEL
}

// --- The haven pad (TERRAIN.md §1 stage 8) --------------------------------
//
// The one destination the coast road runs to, and the hook every later
// monument reuses: "carve pad + exclusion zone + scatter table". Stage 8 is
// explicitly a global argmax — score candidate sites on the road ring by
// flatness and coast distance, take the best — so unlike stage 7 it really
// is the memoized thing the constraint block anticipated. The memo is not a
// raster and not control points: it is one site, three floats wide.
//
// Where the block's guidance stops being enough is the CARVE. A carve is a
// write to `height`, and `height(seed, x, z)` is called from ~50 sites in
// four crates — `movement.rs`, `collide.rs`, `build.rs`, `deploy.rs` among
// them. Threading the memo through it is the whole change, not a detail of
// it, and it cannot be half-done: a client mesh that sees the pad and a
// collision path that does not is a player standing in the air. So this
// slice FINDS a flat site rather than MAKING one — the argmax scores
// flatness precisely so the eventual cut is small — and `haven` reports the
// relief it settled for, so the gate can say in meters how flat "found" got
// and whether the carve is optional or mandatory (DECISIONS.md §open).
//
// Cost: `HAVEN_CANDIDATES` bearings, each a bracket + `HAVEN_BISECT_ITERS`
// halvings + a `HAVEN_PROBES`-point rosette + the ring check chain below —
// bounded above by roughly 28,000 `height` taps and typically far under it,
// once, at world init and never in a tick (wall 2). The "under 1,000" this
// comment used to claim was wrong before the check chain was added: the
// march to the shoreline alone is up to 100 taps per bearing, and the judge
// measured 5,453 mean on the client's path. Bounded by
// `limits::MAX_HAVEN_CANDIDATES` (wall 4), and float-walled like everything
// else here, so native and wasm agree bit for bit (wall 1). The two callers
// that could pay it repeatedly hold it instead: `World` at init, and the
// client bridge memoizes it on the seed.
//
// The hook is three parts — "carve pad + exclusion zone + scatter table"
// (TERRAIN.md §1 stage 8) — and the third is the one the carve does not
// block. `HAVEN_CRATES` containers on a ring is that third part: it is what
// makes the destination pay more than the route to it, which is the defect
// the road left behind (`ROAD_BARREL_PERMILLE` is literally the beach row's
// own rate, so the loop paid what standing still paid). It also gives
// `content/loot.toml`'s `loot.crate` its first spawn site — that table was
// parsed, validated and hashed with nothing in the world able to produce
// its container. Opening one was the systems lane's half and it landed
// (world containers v0, 2026-08-14, `worldcont.rs`), so `loot.crate` is
// reachable loot now and not merely reachable content.

/// Pad radius in meters: inside this, scatter places nothing. Sized to read
/// as a clearing rather than a gap — 32 m across clears ~12 scatter cells
/// and is four carriageways wide (knob, DECISIONS.md §open: haven pad v0).
pub const HAVEN_RADIUS_M: f32 = 16.0;
/// Bearings the argmax scores, evenly spaced around the island. Capped by
/// `limits::MAX_HAVEN_CANDIDATES` (knob, DECISIONS.md §open: haven pad v0).
///
/// **256 since ring path v0, which is every node the ring has.** It was 64,
/// and 64 was the right number while each candidate cost a shoreline march
/// and a bisection of its own — the search was paying for its own geometry.
/// It is not any more: the ring already solved every bearing and stored the
/// answer, so a candidate is an array read and there is no reason to look at
/// one bearing in four. Measured: at 64 the pad's rim reached slope 0.50
/// against the 0.21 it had held, because the argmax was choosing from almost
/// nothing.
pub const HAVEN_CANDIDATES: i32 = 256;
/// Rim samples per candidate footprint; with the center that is 9 taps.
/// Powers of two only — the yaw LUT is indexed by 256 / this (knob).
pub const HAVEN_PROBES: i32 = 8;
/// Coarse march step, meters, used to bracket the *first* shoreline
/// crossing seaward of a bearing before bisecting it. Bisecting the whole
/// 400 m bracket instead was measurably wrong: a radial that crosses water
/// more than once (an inlet, a channel behind an islet) has no single
/// crossing to converge on, and `tests/haven.rs` caught the argmax landing
/// 131 m off the best site on seed 1 because of it. Below the narrowest
/// land a coastline can be and still be one (knob).
pub const HAVEN_MARCH_M: f32 = 4.0;
/// Halvings of the bracketed crossing. 12 over a `HAVEN_MARCH_M` bracket
/// resolves it to under a millimeter — far inside `ROAD_HALF_W` (knob).
pub const HAVEN_BISECT_ITERS: i32 = 12;
/// How many meters of footprint relief one meter of elevation above the
/// land line is worth, when the two scores trade off. Below 1 because
/// flatness is the term that decides whether the pad needs a carve at all;
/// elevation only breaks near-ties toward the shore (knob).
pub const HAVEN_HEIGHT_W: f32 = 0.25;

/// Containers standing on the pad — the third of the monument hook, after
/// the exclusion zone and ahead of the carve. Not invented: it is the
/// reference `SpawnGroup`'s default `maxPopulation` (`reference/SPAWN.md`
/// §10), the one per-destination container count either document names
/// (knob, DECISIONS.md §open: haven crates v0).
pub const HAVEN_CRATES: i32 = 5;
/// Radius of the ring they stand on, meters. Bounded on both sides by
/// arithmetic rather than taste: above `CELL_SIZE * 1.5 / sin(180/N)` so no
/// two anchors can share a scatter cell (one cell holds one slot, so a
/// closer ring would silently drop a crate), and far enough inside
/// `HAVEN_RADIUS_M` to leave a walkable rim. `tests/haven.rs` measures the
/// separation it actually buys (knob, DECISIONS.md §open: haven crates v0).
pub const HAVEN_CRATE_R_M: f32 = 10.0;
/// Rotations of the ring a candidate site may try before it is refused.
///
/// The pad stands ON the road — that is the point of it — so a ring centred
/// on the pad crosses the carriageway at two bearings, and `tests/road.rs`
/// requires the carriageway clear so the loop stays walkable. Rotating the
/// ring is the only degree of freedom that fixes it without moving the pad,
/// shrinking the ring into its own cell, or exempting the pad from the road
/// rule. The alternative was to derive the road's local direction from the
/// pad's bearing and phase away from it analytically; that is an
/// approximation of a coastline that wobbles between 630 and 920 m of
/// radius, and the margin at 5 crates on a 10 m ring is 6.8 degrees of
/// road-direction error. Testing `road_band` at the anchor is exact and the
/// search is bounded, which is the trade `SPAWN.md` §2 records the reference
/// making (10,000 rejection-sampled attempts against a check chain, never a
/// closed form) (knob, DECISIONS.md §open: haven crates v0).
pub const HAVEN_PHASE_TRIES: i32 = 16;
/// LUT steps between tried phases. Derived, not chosen: the tries divide one
/// anchor gap (256 / `HAVEN_CRATES`) as evenly as integers allow.
pub const HAVEN_PHASE_STEP: i32 = 256 / HAVEN_CRATES / HAVEN_PHASE_TRIES;

/// Half the shelter's outer footprint, meters — the one number the sim knows
/// about the greybox standing on the pad, and the one the client's mesh was
/// gated against (`ci/haven_shelter.mjs`, the `PINE_MAX_R` pattern — that gate
/// went with the browser client and has no native replacement).
///
/// The sim does not care what the structure looks like; it cares that the
/// thing occupies its corner of the pad without reaching a container or the
/// rim, and that is a distance (knob, DECISIONS.md §open: haven shelter v0).
pub const HAVEN_SHELTER_HALF_M: f32 = 3.5;
/// How far off the pad center the shelter stands, meters.
///
/// **Not zero, and the road gate is why.** The pad center is the road's own
/// center line — that is how stage 8 places it — so a structure at the
/// center stands ON the carriageway, and `tests/road.rs` requires that
/// surface clear so the loop stays walkable. It caught this on the first
/// run. The correction is the one the reference already makes: a
/// destination sits BESIDE the road it is reached by, and the road runs
/// past it. Inside the container ring so the composition still reads as one
/// place (knob, DECISIONS.md §open: haven shelter v0).
pub const HAVEN_SHELTER_R_M: f32 = 6.5;
/// LUT steps from the container ring's phase to the first bearing the
/// shelter is tried on. Derived, not chosen: half an anchor gap, so the
/// structure stands in a gap between two containers rather than behind one.
pub const HAVEN_SHELTER_YAW_STEP: i32 = 256 / HAVEN_CRATES / 2;
/// Bearings the shelter may be tried on before the site is refused.
/// Derived, not chosen: one per gap in the container ring, because the gaps
/// are exactly the bearings that clear the containers by construction.
pub const HAVEN_SHELTER_TRIES: i32 = HAVEN_CRATES;

// Wall 4 at the definition, not in a test: the search is capped, and both
// counts must divide the 256-entry yaw LUT evenly or the bearings bunch.
// The crate count is exempt from the divisibility rule — it indexes the LUT
// by truncating division, which spreads the 1-index remainder over one
// bearing instead of bunching, and `tests/haven.rs` gates the separation
// that actually matters. What it is not exempt from is the ring fitting
// inside the pad and inside the broad phase `scatter` uses to find it.
const _: () = {
    assert!(HAVEN_CANDIDATES as usize <= crate::limits::MAX_HAVEN_CANDIDATES);
    assert!(HAVEN_CANDIDATES > 0 && 256 % HAVEN_CANDIDATES == 0);
    assert!(HAVEN_PROBES > 0 && 256 % HAVEN_PROBES == 0);
    assert!(HAVEN_CRATES > 0 && HAVEN_CRATES <= 256);
    // The tried phases must not run past one anchor gap: beyond that the
    // ring repeats and the extra tries are the same rings again.
    assert!(HAVEN_PHASE_TRIES > 0);
    assert!(HAVEN_PHASE_TRIES * HAVEN_PHASE_STEP <= 256 / HAVEN_CRATES);
    // A walkable rim: the ring is strictly inside the exclusion zone.
    assert!(HAVEN_CRATE_R_M > 0.0 && HAVEN_CRATE_R_M < HAVEN_RADIUS_M);
    // `scatter`'s broad phase tests |cell - haven cell| <= 2, which covers
    // every anchor iff the ring is inside two cells of the center.
    assert!(HAVEN_CRATE_R_M <= 2.0 * CELL_SIZE);
    // The shelter, footprint and all, stands on ground the exclusion zone
    // already cleared — otherwise a tree grows through a wall. 1.5 stands
    // in for √2 on the half-diagonal: larger, exact in binary, and no sqrt
    // in a const block.
    assert!(HAVEN_SHELTER_HALF_M > 0.0);
    assert!(HAVEN_SHELTER_R_M > 0.0);
    assert!(HAVEN_SHELTER_R_M + 1.5 * HAVEN_SHELTER_HALF_M < HAVEN_RADIUS_M);
    // `scatter`'s broad phase is the pad's cell plus two in each direction;
    // the shelter has to be inside it or the branch never fires.
    assert!(HAVEN_SHELTER_R_M <= 2.0 * CELL_SIZE);
    // Half an anchor gap, to within the truncation an odd crate count
    // forces: at 5 the gap is 51 LUT steps and half is 25.5, so the tried
    // bearing sits 0.5 steps (0.7 degrees) off the gap's center. Stated as
    // a bound rather than an equality because the equality is false, and a
    // false assert is worse than no assert.
    assert!(HAVEN_SHELTER_YAW_STEP > 0);
    assert!(2 * HAVEN_SHELTER_YAW_STEP <= 256 / HAVEN_CRATES);
    assert!(2 * HAVEN_SHELTER_YAW_STEP + 1 >= 256 / HAVEN_CRATES);
    // One tried bearing per gap: fewer would leave a gap unreachable,
    // more would try a bearing that is not a gap at all.
    assert!(HAVEN_SHELTER_TRIES == HAVEN_CRATES);
};

// ── Waystations: the second tier of destination ────────────────────────────
//
// `TERRAIN.md`'s own numbers table read `monuments | 0 — haven pad only`, and
// both judge reports of 2026-08-05 named the consequence rather than the
// count: "there is one place on the island worth walking to". A ring road
// with a single bead on it is a commute, not a circulation loop — a player
// leaves the base for one destination or not at all, and the two players who
// were supposed to meet on the way there have exactly one place to be.
//
// The fix is a SECOND TIER, not a second haven, and the whole of it comes out
// of work `haven()` already does and throws away. That search scores
// `HAVEN_CANDIDATES` bearings and keeps the argmin; the other 63 are sites
// that passed the same land and road checks and lost on flatness by
// centimetres. Taking the best of the losers costs no new shoreline march, no
// new bisect and no new `height` fan — one array, filled in the loop that was
// already running.
//
// **The tier is defined by the gradient, and the gradient is const-asserted.**
// A waystation is a smaller place holding fewer of the same containers, so
// `haven > waystation > shoulder` in containers per square metre, and the
// LESSER TIER IN AGGREGATE STILL DOES NOT OUTPAY THE ONE DESTINATION. That
// last clause is what fixes the count at two: it is the bound
// `WAYSTATIONS * WAYSTATION_CRATES < HAVEN_CRATES`, and at two crates apiece
// — the fewest that can still read as arranged rather than as one drawn
// barrel — it admits two sites and refuses three. The count is derived from
// the rule, not chosen; widening either factor fails the const block below
// rather than quietly making the haven the second-best place on the island.
//
// What this is NOT: it is not the carve (`height` has ~80 call sites in four
// crates, so a carve is a cross-lane change and still open, `TERRAIN.md` §7),
// and it is not new art. A waystation is `Occupant::CrateSlot` — the
// archetype the pad ring already ships — so no client, wire or protocol
// change carries this, and nothing here is in `state_hash`.

/// Lesser sites on the road ring. Derived, not chosen: the const block below
/// holds `WAYSTATIONS * WAYSTATION_CRATES < HAVEN_CRATES`, so the whole
/// second tier put together still pays less than the one destination
/// (knob, DECISIONS.md §open: waystations v0).
pub const WAYSTATIONS: usize = 2;
/// Containers on a waystation's ring. Two is the floor, not a taste: one
/// container is a drawn barrel with extra steps and reads as weather, and
/// `SPAWN.md` §6's point about a destination is that it reads as ARRANGED.
/// Two anchors is the smallest arrangement there is (knob).
pub const WAYSTATION_CRATES: i32 = 2;
/// Exclusion radius, meters.
///
/// **Derived from the gradient, and the first draft got it backwards** — which
/// is worth recording, because it type-checked, it looked obviously right, and
/// only writing the assert found it. At 10 m the lesser tier was DENSER than
/// the pad: two containers in 314 m² is 0.00637 per m² against the pad's five
/// in 804 m², 0.00622. The site with fewer crates was the better square metre,
/// so the gradient the whole tier exists to create pointed the wrong way, and
/// a player optimizing for loot-per-walk would have skipped the haven.
///
/// The floor is arithmetic: density stays below the pad's iff
/// `WAYSTATION_CRATES / R² < HAVEN_CRATES / HAVEN_RADIUS_M²`, so
/// `R > sqrt(2 × 256 / 5) = 10.12 m`, and the const block below asserts the
/// inequality itself rather than the number — widen the crate count and it is
/// the ASSERT that fails, not the design.
///
/// **11.0 m until 2026-08-16, when arming the carve moved it to the pad's own
/// mask** (operator: *"widen WAYSTATION_RADIUS_M and arm the carve"*). The
/// density floor above never bound it; the carve's blend does, and it binds
/// harder here than at the pad for a reason worth stating, because it is the
/// second tier's defining property showing up as a number.
///
/// A site's carve has to blend from its made floor back to raw ground before
/// the scatter mask, and this tier's floor already reaches 11.10 m (the canopy
/// is footed at `WAYSTATION_CANOPY_OFF_M + WAYSTATION_CANOPY_R_M`). What is
/// left over is the ramp — and **a ramp that is steeper than the island's own
/// cliff threshold is not a blend, it is a wall**. `WAYSTATIONS` are the
/// *losers* of the same flatness argmax that picks the pad (`pick_minor` keeps
/// the runners-up), so the lesser tier stands on measurably rougher ground —
/// 0.372 rise/run against the pad's 0.209, over the 16 `tests/haven.rs` seeds —
/// and therefore has more height to blend across a shorter band. Measured at
/// full strength, worst carved rise/run over those seeds against
/// `CLIFF_SLOPE_RATIO` = 1.1918:
///
/// | mask | band | worst carved slope | |
/// |---|---|---|---|
/// | 13.66 (the bare minimum band) | 2.56 | 1.660 | over the cliff |
/// | 15.01 (the pad's own band width) | 3.91 | 1.246 | over the cliff |
/// | 15.30 | 4.20 | 1.187 | the floor |
/// | **16.00** | **4.90** | **1.075** | ships |
///
/// So it is `HAVEN_RADIUS_M`: 0.70 m clear of the measured floor, and one
/// blend distance in the world rather than two. **The cost is real and is the
/// operator's to have accepted** — a waystation's *clearing* is now the pad's
/// size, so "the lesser tier reads as a smaller place on sight" no longer rides
/// on the exclusion zone. It still rides on everything a player actually looks
/// at: two containers against five, a 6.5 m ring against 10.0, and a 4.1 m
/// canopy against a 9.2 m tower. `tests/carve.rs` §H holds the cliff claim.
/// (knob, DECISIONS.md: waystations v0 · site carve v0.)
pub const WAYSTATION_RADIUS_M: f32 = 15.0102;
/// Radius of the container ring, meters. Bounded on both sides by arithmetic,
/// the same way `HAVEN_CRATE_R_M` is. Below `CELL_SIZE`, so an anchor is
/// never more than one scatter cell from the site center and `scatter`'s
/// broad phase is complete rather than approximate. Above `0.75 * CELL_SIZE`,
/// so the two diametrically opposite anchors are `2 * R = 13 m` apart against
/// an 11.31 m cell diagonal and CANNOT share a cell — a shared cell would
/// silently drop a container, which is the one failure this shape can have
/// (knob, DECISIONS.md §open: waystations v0).
pub const WAYSTATION_CRATE_R_M: f32 = 6.5;
/// Ring rotations a candidate may try before it is refused, and the LUT step
/// between them. Same mechanism as `HAVEN_PHASE_TRIES` and for the same
/// reason: the site stands ON the road, so its ring crosses the carriageway
/// at two bearings and `tests/road.rs` requires that surface clear. The step
/// is derived — the tries divide one anchor gap (256 / `WAYSTATION_CRATES`)
/// evenly (knob).
pub const WAYSTATION_PHASE_TRIES: i32 = 16;
/// LUT steps between tried phases. Derived, not chosen.
pub const WAYSTATION_PHASE_STEP: i32 = 256 / WAYSTATION_CRATES / WAYSTATION_PHASE_TRIES;
/// Minimum center-to-center separation between any two sites, meters —
/// waystation to waystation and waystation to pad.
///
/// Derived from the ring it sits on rather than picked. Three sites spread
/// around the tightest ring the coast road can take (`ROAD_R_MIN`) are 120°
/// apart, and the chord of 120° at 600 m is 1039 m — so a floor of
/// `ROAD_R_MIN` itself is satisfiable by construction on the worst ring while
/// still forcing roughly-thirds spacing on every seed. It is also far outside
/// any exclusion zone, so "separate sites" is a statement about the walk
/// between them and not about their footprints (knob).
pub const WAYSTATION_MIN_SEP_M: f32 = ROAD_R_MIN;
/// How far off the site center the canopy stands, meters.
///
/// **Not a new number: it is the container ring's own radius.** The pad puts
/// its shelter INSIDE its ring (6.5 against 10.0) because five containers on
/// a 10 m ring have already spent the circle and the gaps between them are
/// too narrow to stand a building in. Two containers on a 6.5 m ring leave
/// two gaps of half the circle each, so the canopy stands in one of them, on
/// the ring, and the arithmetic below proves that costs nothing.
///
/// It stands off center for the reason `haven_shelter_bearing`'s doc already
/// gives in one line — *"the pad's center IS the road's center line"* — and
/// the site center is on that same line, because every candidate `pick_minor`
/// scores comes off the road ring. A structure at the center of a waystation
/// is a structure in the road. That is not a judgement call about composition;
/// it is what `tests/road.rs` measures, and it read 2 slots on the
/// carriageway at every seed probed when this stood at the center.
pub const WAYSTATION_CANOPY_OFF_M: f32 = WAYSTATION_CRATE_R_M;
/// LUT steps from a container anchor to the middle of the gap beside it —
/// where the canopy stands. Derived exactly as `HAVEN_SHELTER_YAW_STEP` is
/// (half of one anchor gap), and at `WAYSTATION_CRATES == 2` that is a
/// quarter turn: square to the pair, so neither cache stands behind the
/// canopy's one solid side and both flank an open bay.
pub const WAYSTATION_CANOPY_YAW_STEP: i32 = 256 / WAYSTATION_CRATES / 2;
/// Gaps the canopy search may try, mirroring `HAVEN_SHELTER_TRIES`: the ring
/// has exactly `WAYSTATION_CRATES` of them and beyond that it repeats.
pub const WAYSTATION_CANOPY_TRIES: i32 = WAYSTATION_CRATES;

// Wall 4 at the definition, as the haven block does it. Every one of these is
// a property of the shape rather than a preference, so a later pass that
// widens a number fails HERE instead of shipping a dropped container or a
// second-best haven.
const _: () = {
    // THE GRADIENT, half one: the whole lesser tier, added up, still pays
    // less than the one destination — the rule that fixes `WAYSTATIONS` at
    // two, and the reason a third site is a compile error rather than a
    // balance discussion.
    //
    // **Summed over the tiers, not over the site count**, which is the
    // difference `INLAND_SITES` turns on: the inland tier is in this sum at
    // `INLAND_CRATES = 0`, so it is here and it adds nothing. Give it
    // containers and this line reads 6 against 5 and fails, which is the
    // point — the third site could land because it changed nothing about
    // what the second tier PAYS.
    assert!(
        WAYSTATIONS as i32 * WAYSTATION_CRATES + INLAND_SITES as i32 * INLAND_CRATES < HAVEN_CRATES
    );
    // THE GRADIENT, half two: and it pays less PER SQUARE METRE, so the pad
    // is not merely bigger but richer. `containers / (π r²)` with the π
    // cancelled off both sides, which is why this reads cross-multiplied. The
    // haven's own gate states the pad's edge over the road in exactly these
    // units (`tests/haven.rs`, 2.30× the shoulder), so all three tiers are
    // one comparable number and the middle one is genuinely in the middle.
    assert!(
        (WAYSTATION_CRATES as f32) * HAVEN_RADIUS_M * HAVEN_RADIUS_M
            < (HAVEN_CRATES as f32) * WAYSTATION_RADIUS_M * WAYSTATION_RADIUS_M
    );
    // A destination reads as arranged; one anchor is a barrel with a story.
    assert!(WAYSTATION_CRATES >= 2);
    // A smaller place, and a walkable rim inside it.
    assert!(WAYSTATION_RADIUS_M > 0.0 && WAYSTATION_RADIUS_M < HAVEN_RADIUS_M);
    assert!(WAYSTATION_CRATE_R_M > 0.0 && WAYSTATION_CRATE_R_M < WAYSTATION_RADIUS_M);
    // `scatter`'s broad phase is the site's cell plus ONE in each direction.
    // That is complete iff no anchor is a full cell from the center: a
    // displacement under `CELL_SIZE` can move a floor-divided index by at
    // most one, whatever the site's alignment inside its cell.
    assert!(WAYSTATION_CRATE_R_M < CELL_SIZE);
    // No two anchors in one cell. The pair is exactly diametric (256 /
    // `WAYSTATION_CRATES` is 128 LUT steps), so the separation is `2 * R`,
    // and 1.5 stands in for √2 on the cell diagonal — larger, exact in
    // binary, and no sqrt in a const block, the same substitution the shelter
    // block above makes.
    assert!(2.0 * WAYSTATION_CRATE_R_M > 1.5 * CELL_SIZE);
    // The phase search is capped and covers exactly one anchor gap: beyond
    // that the ring repeats and the extra tries are the same rings again.
    assert!(WAYSTATION_PHASE_TRIES > 0 && WAYSTATION_PHASE_STEP > 0);
    assert!(WAYSTATION_PHASE_TRIES * WAYSTATION_PHASE_STEP <= 256 / WAYSTATION_CRATES);
    // Separate places, not overlapping footprints — by a wide margin, so the
    // word "separation" means the walk and not the geometry.
    assert!(WAYSTATION_MIN_SEP_M > 2.0 * (HAVEN_RADIUS_M + WAYSTATION_RADIUS_M));
    // Every candidate the search can offer lies on the road ring, so a floor
    // above the ring's own diameter could never be met at all.
    assert!(WAYSTATION_MIN_SEP_M < 2.0 * ROAD_R_MIN);

    // --- the canopy stands in a gap in that ring --------------------------
    // The gap search is capped and covers the ring exactly once, the same
    // shape as the phase search two asserts up.
    assert!(WAYSTATION_CANOPY_YAW_STEP > 0);
    assert!(2 * WAYSTATION_CANOPY_YAW_STEP <= 256 / WAYSTATION_CRATES);
    assert!(2 * WAYSTATION_CANOPY_YAW_STEP + 1 >= 256 / WAYSTATION_CRATES);
    assert!(WAYSTATION_CANOPY_TRIES == WAYSTATION_CRATES);
    // The WHOLE structure is inside the zone `scatter` keeps clear, not just
    // its anchor point — 6.5 + 3.96 against 11.0. Below this the exclusion
    // zone stops covering the building it exists for and ordinary scatter
    // grows through the deck.
    assert!(WAYSTATION_CANOPY_OFF_M + WAYSTATION_CANOPY_R_M < WAYSTATION_RADIUS_M);
    // And it clears both containers by their own volumes. The gap is square
    // to the pair, so the separation is the hypotenuse of two equal legs;
    // 1.25 stands in for √2 from below (exact in binary, no sqrt in a const
    // block) the same way 1.5 stands in from above four asserts up.
    assert!(
        1.25 * WAYSTATION_CANOPY_OFF_M
            > WAYSTATION_CANOPY_R_M + OCCUPANT_R_M[Occupant::CacheSlot as usize]
    );
    // `scatter`'s broad phase is the site's cell plus one, and the canopy is
    // now the furthest thing from the center — so it, not the containers,
    // is what makes that phase complete. Same argument, the further anchor.
    assert!(WAYSTATION_CANOPY_OFF_M < CELL_SIZE);
};

/// One lesser site: position, the rotation its container pair stands at, and
/// whether the search found it at all.
///
/// `live` rather than a parked coordinate because `scatter` tests this
/// 65,536 times per island and a bool is the cheapest possible rejection —
/// and because "this seed's road ring had room for one site, not two" is a
/// real answer the gate should be able to read, not something to encode as a
/// position a million metres out to sea.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Waystation {
    pub x: f32,
    pub z: f32,
    pub y: f32,
    /// The level this site's carved floor sits at — `site_floor_y`, not `y`.
    /// See `Haven::floor_y`.
    pub floor_y: f32,
    /// Rotation of the container pair, as a yaw-LUT index — carried for the
    /// same reason `Haven::phase` is: `waystation_crate` must be a pure
    /// function of the site, and the client, the server and the gate all ask
    /// for anchor `k` and have to be told the same place.
    pub phase: u8,
    /// Outward bearing the canopy stands on, as a yaw-LUT index — carried
    /// for the reason `Haven::shelter` is carried and not recomputed: it is
    /// the answer to a search over the terrain (`waystation_canopy_bearing`),
    /// so a reader that re-derived it would have to re-run that search and
    /// could disagree with the site the shard actually booted.
    pub canopy: u8,
    pub live: bool,
    /// Which tier this is. **A lesser site is no longer only a waystation**:
    /// `SiteKind::Inland` shares this struct, this array and every consumer
    /// of it, and differs in where it may stand and what it carries. Sharing
    /// the struct is the point — a parallel array would be fifteen call sites
    /// that each have to remember the second one exists.
    pub kind: SiteKind,
}

impl Waystation {
    /// A site the search did not fill. Every field is inert; `live` is what
    /// every reader tests.
    pub const NONE: Waystation = Waystation {
        x: 0.0,
        z: 0.0,
        y: 0.0,
        floor_y: 0.0,
        phase: 0,
        canopy: 0,
        live: false,
        kind: SiteKind::Waystation,
    };
}

/// The haven pad site: a pure function of the seed, resolved once.
///
/// `relief` is the max−min height over the scored footprint — the size of
/// the cut a carve would have to make. It is carried rather than recomputed
/// so the gate can re-derive it independently and compare.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Haven {
    /// The solved coast ring (ring path v0).
    ///
    /// **First field because it is solved first**, and that ordering is the
    /// whole reason the site search may ask the real road: `solve_ring` reads
    /// only the terrain, so unlike the side roads the ring is not a
    /// consequence of the search's own answer.
    pub ring: RingPath,
    pub x: f32,
    pub z: f32,
    pub y: f32,
    /// The level this site's carved floor sits at.
    ///
    /// **Separate from `y` on purpose, and the separation is the whole reason
    /// this could be taken cheaply.** `y` is a *selection* input — the stage 8
    /// score reads it (`relief + HAVEN_HEIGHT_W * (y - LAND_MIN_H)`), and the
    /// determinism probe hashes it — so redefining it would move which sites
    /// the argmax picks and ripple through everything that has ever asked where
    /// a haven is. `floor_y` answers a different question that only exists
    /// because the carve exists: not "how high is the ground here" but "what
    /// level is this site's floor". One field per question; nothing that read
    /// `y` had to change.
    pub floor_y: f32,
    pub relief: f32,
    /// Rotation of the container ring, as a yaw-LUT index. Carried rather
    /// than recomputed because `haven_crate` must be a pure function of the
    /// pad — the client, the server and the gate all ask for anchor `k` and
    /// have to be told the same place.
    pub phase: u8,
    /// Outward bearing the shelter stands on, as a yaw-LUT index. Carried
    /// for the same reason `phase` is, and it costs more: resolving it reads
    /// `road_band`, and `scatter` runs 65,536 times an island.
    pub shelter: u8,
    /// The island's lesser destinations, the second tier of the same search.
    ///
    /// **They live inside `Haven` rather than beside it, and the reason is a
    /// lane rule rather than taste.** `scatter(seed, table, haven, cx, cz)` is
    /// called from `gather.rs`, `world.rs`, `bridge.rs` and their tests —
    /// files another lane owns and is editing in parallel — and on
    /// 2026-08-04 adding one parameter to this exact function blocked this
    /// lane for two passes when git merged three of the five call sites clean
    /// and they compiled green on both trunks. Widening a struct that only
    /// `terrain::haven` constructs moves no caller at all. So this field is
    /// the whole of "where the authored sites are", and `Haven` is now that
    /// answer rather than one pad: the pad is `x`/`z`, the lesser tier is
    /// here, and no signature moved.
    pub minor: [Waystation; MINOR_SITES],
    /// The roads that reach the sites the ring does not (`SIDE_ROADS`).
    ///
    /// On `Haven` for the reason `minor` is: it is solved once, it is a pure
    /// function of the seed, and the client mirrors it by re-solving rather
    /// than by receiving it. It is also the reason `road_band` now takes a
    /// `&Haven` — see the block above [`SIDE_ROADS`].
    pub roads: [SideRoad; SIDE_ROADS],
    /// The island's ore budget: per-mille scales on the Highland row's metal
    /// and sulfur weights, `[metal, sulfur]` ([`ORE_TARGET`]).
    ///
    /// On `Haven` for `minor`'s reason: it is a pure function of the seed,
    /// resolved once, and every `scatter` caller already holds one — so the
    /// server, the client's mirror and the probe all draw against the same
    /// budget and no signature moved. [`ORE_PM_UNIT`] on the inert fixtures.
    pub ore_pm: [u16; 2],
    /// The island's landmarks (`landmark.rs`), solved after the sites and
    /// roads so they can keep clear of both.
    pub marks: [crate::landmark::Landmark; crate::landmark::LANDMARKS],
    /// A dirt trail from each landmark to the ring (`solve_trails`), slot for
    /// slot with `marks`.
    pub trails: [SideRoad; crate::landmark::LANDMARKS],
    /// The town, "THE GATE" (`town.rs`): the safe hub in the central plain,
    /// solved after the lesser sites. Its two roads are `roads[DEPOT_ROADS..]`.
    pub town: crate::town::Town,
    /// The Black Ziggurat (`monument.rs`), solved after the town and kept
    /// well away from it. No road: it is found, not driven to.
    pub ziggurat: crate::monument::Ziggurat,
    /// The power poles along the ring (`poles.rs`), solved once the ring is
    /// built and everything that keeps them off is in place.
    pub poles: crate::poles::Poles,
}

/// The altitude a site's floor is cut to — **the level of lowest error over
/// the ground the carve flattens**, not the height at the site's centre.
///
/// Taken from the reference (`reference/MONUMENTS.md` §9.2b): Devblog 54's
/// terrain anchoring "looks for the perfect placement altitude in every
/// attempt", sharpened by Devblog 167 to "the placement height that results in
/// the lowest possible error for any given placement position". Ours used the
/// raw height at the centre, which is an arbitrary sample on a sloped site and
/// — since the carve was armed — is also the level the floor cuts to, so it set
/// how deep every cut had to be.
///
/// **The midpoint of min and max, which is the minimax optimum**: it minimises
/// the WORST deviation over the floor, and the worst deviation is exactly what
/// the carve pays for, because `max_cut` bounds the deepest cut and the ramp's
/// steepest gradient is set by it. A mean would minimise total error instead
/// and measures worse here — 4.664 m worst against the midpoint's 4.028 m,
/// over 384 sites on 128 seeds, where the centre datum gives 4.909 m.
///
/// Sampled on the disc the carve actually flattens (`SiteFootprint::stamp_m`),
/// centre plus two rings, which is 17 taps — paid once per site at world init,
/// for the three sites that exist, and never on a candidate. It is cheaper than
/// the `haven_relief` rosette that runs on every candidate already.
pub(crate) fn site_floor_y(seed: u64, x: f32, z: f32, stamp_m: f32) -> f32 {
    let h0 = height(seed, x, z);
    let mut lo = h0;
    let mut hi = h0;
    let step = (256 / HAVEN_PROBES) as u16;
    // Two rings: the floor's edge, and half way out. One ring would miss a
    // dome or a dip in the middle of the pad, which is the shape a rim-only
    // rosette is blindest to.
    let mut ring = 1i32;
    while ring <= 2 {
        let r = stamp_m * (ring as f32 * 0.5);
        let mut j = 0i32;
        while j < HAVEN_PROBES {
            let (dx, dz) = crate::yaw_lut::yaw_dir((j as u16 * step) << 8);
            let h = height(seed, x + dx * r, z + dz * r);
            lo = lo.min(h);
            hi = hi.max(h);
            j += 1;
        }
        ring += 1;
    }
    (lo + hi) * 0.5
}

/// Max−min height over the pad footprint at (x, z): center plus a rim
/// rosette at `HAVEN_RADIUS_M`. The flatness term of the stage 8 score.
fn haven_relief(seed: u64, x: f32, z: f32) -> f32 {
    let h0 = height(seed, x, z);
    let mut lo = h0;
    let mut hi = h0;
    let step = (256 / HAVEN_PROBES) as u16;
    let mut j = 0i32;
    while j < HAVEN_PROBES {
        let (dx, dz) = crate::yaw_lut::yaw_dir((j as u16 * step) << 8);
        let h = height(seed, x + dx * HAVEN_RADIUS_M, z + dz * HAVEN_RADIUS_M);
        lo = lo.min(h);
        hi = hi.max(h);
        j += 1;
    }
    hi - lo
}

/// The first ring rotation at (x, z) every container can stand on, or
/// `None` if the site cannot hold its containers at any tried rotation.
///
/// Two conditions, both re-testing the real thing rather than a proxy for
/// it: every anchor is on land, and no anchor stands on the carriageway
/// (`tests/road.rs` requires that surface clear, and the pad is on the road
/// by construction — see `HAVEN_PHASE_TRIES`). Cheap test first, and the
/// anchor loop breaks on the first failure, so the common case is one pass.
fn haven_ring_phase(ring: &RingPath, seed: u64, x: f32, z: f32) -> Option<u8> {
    let mut t = 0i32;
    while t < HAVEN_PHASE_TRIES {
        let phase = (t * HAVEN_PHASE_STEP) as u8;
        t += 1;
        let probe = Haven {
            ring: *ring,
            x,
            z,
            y: 0.0,
            // Inert: this fixture exists to answer `haven_crate`, which reads
            // x/z/phase only. Nothing here carves.
            floor_y: 0.0,
            relief: 0.0,
            phase,
            shelter: 0,
            minor: empty_minor(),
            roads: [SideRoad::NONE; SIDE_ROADS],
            ore_pm: ORE_PM_UNIT,
            marks: crate::landmark::NO_MARKS,
            trails: [SideRoad::NONE; crate::landmark::LANDMARKS],
            town: crate::town::Town::NONE,
            ziggurat: crate::monument::Ziggurat::NONE,
            poles: crate::poles::Poles::NONE,
        };
        let mut k = 0i32;
        let mut ok = true;
        while k < HAVEN_CRATES {
            let (ax, az, _) = haven_crate(&probe, k);
            if height(seed, ax, az) < LAND_MIN_H || ring_band(ring, ax, az) == RoadBand::Carriageway
            {
                ok = false;
                break;
            }
            k += 1;
        }
        if ok {
            return Some(phase);
        }
    }
    None
}

/// The first gap in the container ring the shelter can stand in, or `None`
/// if the site cannot hold it at any of them.
///
/// The tried bearings are the ring's own gaps — `HAVEN_SHELTER_YAW_STEP`
/// past each anchor — because a gap clears both its neighbouring containers
/// by construction, and picking bearings some other way would put the
/// distance check back in charge of a property the geometry already has.
///
/// Three conditions, the same posture as the ring's: on land, off the
/// carriageway (the pad's center IS the road's center line, so this is the
/// condition that moved the structure off center at all), and in a scatter
/// cell no container has taken. The third cannot be sized away — the
/// shelter and the containers are 6 m apart against an 11.3 m cell diagonal,
/// so whether they share a cell is a property of where the pad's grid
/// alignment fell, not of either radius. A shared cell would silently
/// delete one of the two. `reference/SPAWN.md` §5: refuse the position,
/// never patch the object.
fn haven_shelter_bearing(ring: &RingPath, seed: u64, x: f32, z: f32, phase: u8) -> Option<u8> {
    let probe = Haven {
        ring: *ring,
        x,
        z,
        y: 0.0,
        // Inert, as in `haven_ring_phase` above.
        floor_y: 0.0,
        relief: 0.0,
        phase,
        shelter: 0,
        minor: empty_minor(),
        roads: [SideRoad::NONE; SIDE_ROADS],
        ore_pm: ORE_PM_UNIT,
        marks: crate::landmark::NO_MARKS,
        trails: [SideRoad::NONE; crate::landmark::LANDMARKS],
        town: crate::town::Town::NONE,
        ziggurat: crate::monument::Ziggurat::NONE,
        poles: crate::poles::Poles::NONE,
    };
    let mut t = 0i32;
    while t < HAVEN_SHELTER_TRIES {
        let bearing = ((t as u32 * 256) / HAVEN_CRATES as u32
            + phase as u32
            + HAVEN_SHELTER_YAW_STEP as u32) as u8;
        t += 1;
        let (dx, dz) = crate::yaw_lut::yaw_dir((bearing as u16) << 8);
        let sx = x + dx * HAVEN_SHELTER_R_M;
        let sz = z + dz * HAVEN_SHELTER_R_M;
        if height(seed, sx, sz) < LAND_MIN_H || ring_band(ring, sx, sz) == RoadBand::Carriageway {
            continue;
        }
        let scx = (sx * (1.0 / CELL_SIZE)) as i32;
        let scz = (sz * (1.0 / CELL_SIZE)) as i32;
        let mut k = 0i32;
        let mut ok = true;
        while k < HAVEN_CRATES {
            let (ax, az, _) = haven_crate(&probe, k);
            if (ax * (1.0 / CELL_SIZE)) as i32 == scx && (az * (1.0 / CELL_SIZE)) as i32 == scz {
                ok = false;
                break;
            }
            k += 1;
        }
        if ok {
            return Some(bearing);
        }
    }
    None
}

/// Resolve the haven pad for a seed (TERRAIN.md §1 stage 8).
///
/// One candidate per bearing: bisect the shoreline crossing along that
/// radial, step `ROAD_INLAND_M` back inland — which WAS the road's own
/// definition of its center line, inverted. ⚠ **Since ring path v0 it is a
/// node of the solved ring instead**: `solve_ring` ran before this search and
/// already chose a radius per bearing, so the site lands on the road by
/// construction rather than by re-deriving a definition the road no longer
/// follows, and `road_band` confirms it as it always did. Score = footprint relief + `HAVEN_HEIGHT_W` × height above the
/// land line, minimized; the scan runs bearings in ascending order and
/// takes a strict improvement, so ties go to the lowest index and the
/// result is order-independent.
///
/// Two fallbacks, both asserted unreachable by `tests/haven.rs` over 16
/// seeds — the same posture `World::spawn_pos_n` takes: the best site that
/// cleared the land line but not `road_band`, then the island center.
pub fn haven(seed: u64) -> Haven {
    // **The ring first, and it has to be.** Every site below is chosen ON the
    // road, so the road has to exist before the search that looks for it —
    // which it can, because `solve_ring` reads nothing but the terrain. This
    // is the ordering `ROADS.md` §3 says the reference has and we did not:
    // theirs places monuments first and routes roads to them, ours solves the
    // road and hangs sites off it. Neither is a defect; both are one-way.
    let ring = solve_ring(seed);
    let c = ISLAND_SIZE * 0.5;
    let bearing_step = (256 / HAVEN_CANDIDATES) as u16;

    let mut best: Option<Haven> = None;
    let mut best_score = 0.0f32;
    let mut relaxed: Option<Haven> = None;
    let mut relaxed_score = 0.0f32;
    // The second tier's candidate list: every on-ring site this scan scored,
    // as `(x, z, y, score)`. Fixed capacity, bounded by the same limit the
    // bearing count is (wall 4 — the cap check below can never bite, and it
    // is written anyway because a push on a bounded path carries one).
    let mut cand = [(0.0f32, 0.0f32, 0.0f32, 0.0f32); crate::limits::MAX_HAVEN_CANDIDATES];
    let mut n_cand = 0usize;

    let mut i = 0i32;
    while i < HAVEN_CANDIDATES {
        // The bearing INDEX, taken before the cursor moves. `i += 1` used to
        // sit here and the radius lookup below was written under it, which
        // paired bearing `i`'s direction with bearing `i + 1`'s radius and put
        // every candidate a step off its own ring.
        let bi = (i as usize * bearing_step as usize) % RING_BEARINGS;
        let (dx, dz) = crate::yaw_lut::yaw_dir((bi as u16) << 8);
        i += 1;

        // March seaward to the FIRST crossing, then bisect that bracket.
        // "First" is the load-bearing word: the shoreline of a point on
        // land is the nearest water going out, and a radial may meet
        // several. Start inland — a bearing whose inner probe is already
        // wet has no shore in the bracket.
        //
        // ⚠ **This whole march is gone, and its absence is the point.** Until
        // ring path v0 this loop bisected the shoreline itself and put the
        // candidate at `shore - ROAD_INLAND_M`, because that WAS the road's
        // centre line. It is not any more: `solve_ring` chose an inland
        // offset per bearing, and a point at the nominal 40 m is off the road
        // wherever the solve moved. Measured, the day the path landed: the
        // road-legal share of the site search's own bearings fell from 60 of
        // 64 to **30 of 64** with the march left in, and `tests/haven.rs`
        // caught it. The ring already did this search and stored the answer,
        // so the candidate is simply a point ON it.
        let r = ring.r[bi];
        let x = c + dx * r;
        let z = c + dz * r;
        let y = height(seed, x, z);
        if y < LAND_MIN_H {
            continue;
        }

        let relief = haven_relief(seed, x, z);
        let score = relief + HAVEN_HEIGHT_W * (y - LAND_MIN_H);

        // The second tier's candidates, recorded by the scan that was already
        // running — no extra march, no extra bisect, no extra `height` fan.
        //
        // Recorded HERE, ahead of the pad's own ring and shelter checks,
        // because a waystation needs neither of them: it stands two
        // containers on a smaller ring and no structure at all, so a site the
        // pad refuses for want of a shelter bearing is still a place. Its own
        // check chain is `waystation_ring_phase`, applied in `pick_minor`
        // below to the few sites that survive the separation floor rather
        // than to all 64 here.
        //
        // The road test is the pad's own, lifted a few lines earlier so both
        // tiers can read one answer. `road_band` is a pure function, so
        // asking it of more candidates cannot change what any of them says —
        // the pad's branch below now reads this value instead of recomputing
        // it, and its site is bit-identical to what it was.
        // The solved ring, and it is available here for a reason worth
        // stating: `solve_ring` reads only the terrain, so it runs BEFORE the
        // site search and the site search may ask the real road. The side
        // roads still may not be asked about — they are a consequence of this
        // search's own answer — which is why this is `ring_band` and not
        // `road_band`.
        let on_road = ring_band(&ring, x, z) != RoadBand::Off;
        if on_road && n_cand < crate::limits::MAX_HAVEN_CANDIDATES {
            cand[n_cand] = (x, z, y, score);
            n_cand += 1;
        }

        // A site has to hold what stands on it, and `y >= LAND_MIN_H` above
        // tests one point — the center — which is a different question.
        // Seed 555555 puts a center at 0.69 m on a shore shelf whose whole
        // container ring sits under the land line at every radius tried
        // (measured 0.50 m at 6 m out; shrinking the ring cannot save it,
        // the shelf falls away in all directions). Flatness does not catch
        // it either — 1.75 m of relief is unremarkable.
        //
        // So this is the check chain `reference/SPAWN.md` §5 describes and
        // §9 told us to steal: refuse the position, do not patch the object
        // afterwards. It runs on the shipped anchor geometry rather than on
        // a radius of its own, so the constraint cannot drift away from the
        // thing it constrains.
        let phase = match haven_ring_phase(&ring, seed, x, z) {
            Some(p) => p,
            None => continue,
        };
        // Same chain, one link further along: a site that cannot stand its
        // structure anywhere is refused rather than shipped without one.
        // Ordered after the ring because the gaps it tries are the ring's.
        let shelter = match haven_shelter_bearing(&ring, seed, x, z, phase) {
            Some(b) => b,
            None => continue,
        };
        let site = Haven {
            ring,
            x,
            z,
            y,
            // The floor the carve will cut, resolved for the site that is
            // actually taken rather than for every candidate: this is 17 taps
            // and `haven()` scores `HAVEN_CANDIDATES` of them.
            floor_y: site_floor_y(seed, x, z, HAVEN_FOOTPRINT.stamp_m),
            relief,
            phase,
            shelter,
            minor: empty_minor(),
            roads: [SideRoad::NONE; SIDE_ROADS],
            ore_pm: ORE_PM_UNIT,
            marks: crate::landmark::NO_MARKS,
            trails: [SideRoad::NONE; crate::landmark::LANDMARKS],
            town: crate::town::Town::NONE,
            ziggurat: crate::monument::Ziggurat::NONE,
            poles: crate::poles::Poles::NONE,
        };

        if relaxed.is_none() || score < relaxed_score {
            relaxed = Some(site);
            relaxed_score = score;
        }
        if !on_road {
            continue;
        }
        if best.is_none() || score < best_score {
            best = Some(site);
            best_score = score;
        }
    }

    let mut pad = best.or(relaxed).unwrap_or(Haven {
        ring,
        x: c,
        z: c,
        y: height(seed, c, c),
        floor_y: site_floor_y(seed, c, c, HAVEN_FOOTPRINT.stamp_m),
        relief: 0.0,
        phase: 0,
        shelter: 0,
        minor: empty_minor(),
        roads: [SideRoad::NONE; SIDE_ROADS],
        ore_pm: ORE_PM_UNIT,
        marks: crate::landmark::NO_MARKS,
        trails: [SideRoad::NONE; crate::landmark::LANDMARKS],
        town: crate::town::Town::NONE,
        ziggurat: crate::monument::Ziggurat::NONE,
        poles: crate::poles::Poles::NONE,
    });
    // The pad is resolved before the lesser tier is chosen, and that order is
    // the design: a waystation is defined as "far from the destination", so
    // the destination has to exist first. It also means nothing below can
    // move the pad, which is what keeps `tests/haven.rs` and the terrain
    // golden answering exactly what they answered before.
    let (minor, roads) = pick_minor(seed, &pad, &cand[..n_cand]);
    pad.minor = minor;
    pad.roads = roads;
    // The town after the lesser sites (which it keeps clear of, and which
    // therefore stay exactly where they were), before the landmarks (which
    // keep clear of it).
    if let Some((town, town_roads)) = solve_town(seed, &pad) {
        pad.town = town;
        pad.roads[DEPOT_ROADS..].copy_from_slice(&town_roads);
    }
    if let Some(z) = solve_ziggurat(seed, &pad) {
        pad.ziggurat = z;
    }
    // The landmarks after the sites and roads they keep clear of, and a
    // trail from each to the ring.
    pad.marks = crate::landmark::solve(seed, &pad);
    crate::lab::choose(&mut pad.marks);
    pad.trails = solve_trails(seed, &pad);
    // The ore budget last: it is measured on the ground the draw will stand
    // on, and that ground is carved by every site and road above.
    pad.ore_pm = ore_budget(seed, &pad);
    // And last, the roads to whatever the ring does not reach. Last because
    // a road is a consequence: it needs both ends to exist, and one of them
    // is a site the loop above just chose.
    //
    // Then the ring is BUILT: everything above was solved at the probe's
    // footprint, and from here on the road is its laid width, narrowed
    // through the sites that stand on it.
    pad.ring.built = true;
    pad.ring.narrow[0] = [pad.x, pad.z, HAVEN_FOOTPRINT.scatter_m];
    let mut n = 1;
    for ws in pad.minor.iter() {
        if ws.live && ws.kind == SiteKind::Waystation && n < RING_NARROWS {
            pad.ring.narrow[n] = [ws.x, ws.z, WAYSTATION_FOOTPRINT.scatter_m];
            n += 1;
        }
    }
    // The poles on the road as it is laid.
    pad.poles = crate::poles::solve(seed, &pad);
    pad
}

/// How many bearing steps of unbroken walkable ring run either side of
/// `(x, z)`, capped at [`SIDE_ROAD_RING_RUN`].
///
/// **The ring is defined per radial, so walking it means stepping the
/// BEARING**, not stepping along a tangent. That distinction is the whole
/// function: a tangent walk was tried first and reads the ring's wobble as a
/// break — only 7–9 of ~255 bearings survive 60 m of it — because the
/// carriageway is 4 m wide and the coastline moves it further than that in
/// 60 m. Re-finding the surface within [`SIDE_ROAD_RING_WINDOW_M`] of the
/// last radius follows the road instead of assuming it is straight.
///
/// Bounded three ways (wall 4): the step count, the window, and the two
/// directions. No allocation, no memo, no state.
fn ring_run(ring: &RingPath, seed: u64, x: f32, z: f32) -> i32 {
    let c = ISLAND_SIZE * 0.5;
    let rx = x - c;
    let rz = z - c;
    let r0 = (rx * rx + rz * rz).sqrt();
    if r0 <= 0.0 {
        return 0;
    }
    // The bearing index, by scanning the LUT for the closest direction rather
    // than by an inverse trig this crate does not have (wall 1). 256 dot
    // products and not one terrain tap, against the thousands below.
    let mut b0 = 0u16;
    let mut best = -2.0f32;
    let mut b = 0u16;
    while b < 256 {
        let (ux, uz) = crate::yaw_lut::yaw_dir(b << 8);
        let d = (ux * rx + uz * rz) / r0;
        if d > best {
            best = d;
            b0 = b;
        }
        b += 1;
    }

    let mut worst = SIDE_ROAD_RING_RUN;
    for dir in [1i32, -1] {
        let mut r = r0;
        let mut k = 0i32;
        while k < SIDE_ROAD_RING_RUN {
            k += 1;
            let bi = (b0 as i32 + dir * k * SIDE_ROAD_RING_STEP as i32).rem_euclid(256) as u16;
            let (ux, uz) = crate::yaw_lut::yaw_dir(bi << 8);
            let mut found = false;
            let mut t = -SIDE_ROAD_RING_WINDOW_M;
            while t <= SIDE_ROAD_RING_WINDOW_M {
                let rr = r + t;
                let (px, pz) = (c + ux * rr, c + uz * rr);
                if ring_band(ring, px, pz) == RoadBand::Carriageway
                    && slope(seed, px, pz) <= CLIFF_SLOPE_RATIO
                {
                    r = rr;
                    found = true;
                    break;
                }
                t += SIDE_ROAD_MARCH_M;
            }
            if !found {
                worst = worst.min(k - 1);
                break;
            }
        }
    }
    worst
}

/// Two opposite approaches from authored depot ports to separate coast
/// junctions. The shortest valid pair wins; equal lengths keep the lower
/// bearing. Raw terrain locates the ring, then final ground, full-width
/// samples and existing coastal structures validate each candidate.
///
/// Sixteen bearings per shortlisted site, at most `depot::CANDIDATE_TRIES`
/// sites. Nothing in the tick repeats this initialization solve.
fn solve_side_roads(seed: u64, pad: &mut Haven) -> [SideRoad; SIDE_ROADS] {
    let ring = pad.ring;
    let mut out = [SideRoad::NONE; SIDE_ROADS];
    for index in WAYSTATIONS..MINOR_SITES {
        let ws = pad.minor[index];
        if !crate::depot::is_depot(&ws) {
            continue;
        }
        let mut candidates = [SideRoad::NONE; SIDE_ROAD_BEARINGS as usize];
        let mut lengths = [f32::MAX; SIDE_ROAD_BEARINGS as usize];
        let mut lat = Lattice::new();
        for b in 0..SIDE_ROAD_BEARINGS as usize {
            let port = (b * (256 / SIDE_ROAD_BEARINGS as usize)) as u8;
            let (dx, dz) = crate::yaw_lut::yaw_dir((port as u16) << 8);
            let px = ws.x + dx * crate::depot::PORT_Z;
            let pz = ws.z + dz * crate::depot::PORT_Z;
            let mut t = 0.0;
            let mut hit = None;
            while t <= ROAD_R_MAX * 2.0 {
                let (x, z) = (px + dx * t, pz + dz * t);
                // Locator on raw terrain, followed by validation against the
                // already chosen sites' final ground (the roads do not carve).
                if height(seed, x, z) < LAND_MIN_H {
                    break;
                }
                if ring_band(&pad.ring, x, z) == RoadBand::Carriageway {
                    hit = Some((x, z));
                    break;
                }
                t += SIDE_ROAD_MARCH_M;
            }
            let Some((rx, rz)) = hit else {
                continue;
            };
            if ring_run(&ring, seed, rx, rz) < SIDE_ROAD_RING_RUN {
                continue;
            }
            let mut road = SideRoad {
                px,
                pz,
                rx,
                rz,
                bx: [0.0; SIDE_ROAD_BENDS],
                bz: [0.0; SIDE_ROAD_BENDS],
                port,
                live: true,
            };
            // Straight is a polyline whose nodes sit on its chord, so the
            // pair search below is comparing the same objects it always was.
            road.straighten();
            candidates[b] = road;
            lengths[b] = t;
        }
        // Opposite ports give distinct ring junctions and a real through
        // route. An incomplete pair is refused together, never two copies of
        // whichever single approach happened to survive.
        let half = SIDE_ROAD_BEARINGS as usize / 2;
        // Validate complete pairs in the same strict length/bearing order
        // used to select the winner. Failed pairs are discarded; a longer
        // pair cannot win once a shorter one has passed both corridors.
        for _ in 0..half {
            let mut best = None;
            let mut best_length = f32::MAX;
            for b in 0..half {
                if candidates[b].live && candidates[b + half].live {
                    let length = lengths[b] + lengths[b + half];
                    if length < best_length {
                        best = Some(b);
                        best_length = length;
                    }
                }
            }
            let Some(b) = best else {
                break;
            };
            if !road_corridor_clear(seed, pad, &candidates[b], &mut lat)
                || !road_corridor_clear(seed, pad, &candidates[b + half], &mut lat)
            {
                candidates[b].live = false;
                continue;
            }
            let k = (index - WAYSTATIONS) * 2;
            // The bend is the LAST thing that happens to a road, after both
            // approaches have proved themselves as chords. Bending before the
            // pair was chosen would make the choice depend on which offsets
            // happened to fit, which is a search wearing a shaping function's
            // clothes — and `ROADS.md` §9.4 is kept precisely on that point.
            out[k] = bend_side_road(seed, pad, &candidates[b], &mut lat);
            out[k + 1] = bend_side_road(seed, pad, &candidates[b + half], &mut lat);
            pad.minor[index].phase = candidates[b].port;
            break;
        }
    }
    out
}

/// One approach from the town's gate on world axis `dir` (0 = +Z, 1 = +X,
/// 2 = -Z, 3 = -X) to the coast ring, as a straight road and its length —
/// `solve_side_roads`' per-bearing march, from a town port.
fn town_approach(seed: u64, pad: &Haven, cx: f32, cz: f32, dir: u8) -> Option<(SideRoad, f32)> {
    let port = dir.wrapping_mul(64);
    let (dx, dz) = crate::yaw_lut::yaw_dir((port as u16) << 8);
    let px = cx + dx * crate::town::PORT_R;
    let pz = cz + dz * crate::town::PORT_R;
    let mut t = 0.0;
    while t <= ROAD_R_MAX * 2.0 {
        let (x, z) = (px + dx * t, pz + dz * t);
        if height(seed, x, z) < LAND_MIN_H {
            return None;
        }
        if ring_band(&pad.ring, x, z) == RoadBand::Carriageway {
            if ring_run(&pad.ring, seed, x, z) < SIDE_ROAD_RING_RUN {
                return None;
            }
            let mut road = SideRoad {
                px,
                pz,
                rx: x,
                rz: z,
                bx: [0.0; SIDE_ROAD_BENDS],
                bz: [0.0; SIDE_ROAD_BENDS],
                port,
                live: true,
            };
            road.straighten();
            return Some((road, t));
        }
        t += SIDE_ROAD_MARCH_M;
    }
    None
}

/// Whether a town road keeps off every inland depot's yard.
fn town_road_clear_of_depots(pad: &Haven, road: &SideRoad) -> bool {
    for ws in pad.minor.iter().filter(|w| crate::depot::is_depot(w)) {
        let r = crate::depot::FOOTPRINT.scatter_m + 8.0;
        if road.dist2(ws.x, ws.z) < r * r {
            return false;
        }
    }
    true
}

/// Place the town (`town.rs`): the flattest carve-able spot in the central
/// plain on the 24 m lattice, clear of the depot and its roads, with a road
/// from one gate — two, opposite, when the ground allows — to the ring.
///
/// Candidates are scored by footprint relief plus a small pull toward the
/// centre; the best sixteen are tried in order as complete layouts and the
/// first whose road reaches the ring wins, so a flat spot with no way out is
/// passed over rather than shipped as a walled-in town.
fn solve_town(
    seed: u64,
    pad: &Haven,
) -> Option<(crate::town::Town, [SideRoad; crate::town::TOWN_ROADS])> {
    use crate::town::{Town, TOWN_FOOTPRINT as FP, TOWN_R_MAX, TOWN_SNAP_M};
    const SHORT: usize = 64;
    let c = ISLAND_SIZE * 0.5;
    let snap = |v: f32| floor_i32(v / TOWN_SNAP_M + 0.5) as f32 * TOWN_SNAP_M;
    let cut = max_cut(&FP);
    let mut short = [(0.0f32, 0.0f32, 0.0f32, 0.0f32, f32::MAX); SHORT];
    let rings = (TOWN_R_MAX / 48.0) as i32;
    for ri in 0..=rings {
        let r = ri as f32 * 48.0;
        let bearings = if ri == 0 { 1 } else { 32 };
        for b in 0..bearings {
            let (dx, dz) = crate::yaw_lut::yaw_dir(((b * (256 / 32)) as u16) << 8);
            let (x, z) = (snap(c + dx * r), snap(c + dz * r));
            if short.iter().any(|s| s.4 < f32::MAX && s.0 == x && s.1 == z) {
                continue;
            }
            let y = height(seed, x, z);
            if y < LAND_MIN_H + 1.0 {
                continue;
            }
            // Clear of every lesser site's carve and of the depot's roads.
            let mut clear = true;
            for ws in pad.minor.iter().filter(|w| w.live) {
                let d = FP.blend_m + site_footprint(ws.kind).blend_m + 60.0;
                let (ex, ez) = (x - ws.x, z - ws.z);
                if ex * ex + ez * ez < d * d {
                    clear = false;
                }
            }
            for road in pad.roads[..DEPOT_ROADS].iter().filter(|r| r.live) {
                let d = FP.blend_m * 0.8;
                if road.dist2(x, z) < d * d {
                    clear = false;
                }
            }
            if !clear {
                continue;
            }
            // Cheap first pass: relief on one rim rosette. The full carve fit
            // runs only on the shortlist, in order, below.
            let (mut lo, mut hi) = (y, y);
            for k in 0..8u16 {
                let (sx, sz) = crate::yaw_lut::yaw_dir((k * 32) << 8);
                let h = height(seed, x + sx * FP.stamp_m, z + sz * FP.stamp_m);
                lo = lo.min(h);
                hi = hi.max(h);
            }
            if hi - lo > 2.0 * cut {
                continue;
            }
            let score = (hi - lo) + 0.01 * r;
            let Some(pos) = short.iter().position(|s| score < s.4) else {
                continue;
            };
            for i in (pos + 1..SHORT).rev() {
                short[i] = short[i - 1];
            }
            short[pos] = (x, z, y, 0.0, score);
        }
    }
    for s in short.iter_mut() {
        if s.4 == f32::MAX {
            break;
        }
        let (x, z) = (s.0, s.1);
        let floor = site_floor_y(seed, x, z, FP.stamp_m);
        let floor = floor_i32(floor * 2.0 + 0.5) as f32 * 0.5;
        // The carve must be able to make the whole floor: every sample of two
        // rings and the compound's own grid within `max_cut`.
        let mut fits = true;
        let mut probe = |sx: f32, sz: f32| {
            let h = height(seed, sx, sz);
            if h < LAND_MIN_H + 0.5 || fabs(h - floor) > cut {
                fits = false;
            }
        };
        for k in 0..16u16 {
            let (sx, sz) = crate::yaw_lut::yaw_dir((k * 16) << 8);
            probe(x + sx * FP.stamp_m, z + sz * FP.stamp_m);
            probe(x + sx * FP.stamp_m * 0.5, z + sz * FP.stamp_m * 0.5);
        }
        for gx in -3..=3 {
            for gz in -3..=3 {
                probe(x + gx as f32 * 14.0, z + gz as f32 * 14.0);
            }
        }
        s.3 = floor;
        if !fits {
            s.4 = f32::INFINITY;
        }
    }
    for (x, z, y, floor, score) in short {
        if score == f32::MAX {
            break;
        }
        if score == f32::INFINITY {
            continue;
        }
        let mut trial = *pad;
        trial.town = Town {
            x,
            z,
            y,
            floor_y: floor,
            relief: 0.0,
            rot: 0,
            live: true,
        };
        let mut lat = Lattice::new();
        let mut roads = [None; 4];
        for dir in 0..4u8 {
            if let Some((road, len)) = town_approach(seed, &trial, x, z, dir) {
                if town_road_clear_of_depots(&trial, &road)
                    && road_corridor_clear(seed, &trial, &road, &mut lat)
                {
                    roads[dir as usize] = Some((road, len));
                }
            }
        }
        // The shortest complete opposite pair; else the shortest single road.
        let mut best: Option<(u8, bool, f32)> = None;
        for axis in 0..2u8 {
            if let (Some((_, a)), Some((_, b))) = (roads[axis as usize], roads[axis as usize + 2]) {
                let first = if a <= b { axis } else { axis + 2 };
                if best.is_none_or(|(_, pair, l)| !pair || a + b < l) {
                    best = Some((first, true, a + b));
                }
            }
        }
        if best.is_none() {
            for dir in 0..4u8 {
                if let Some((_, l)) = roads[dir as usize] {
                    if best.is_none_or(|(_, _, bl)| l < bl) {
                        best = Some((dir, false, l));
                    }
                }
            }
        }
        let Some((dir, pair, _)) = best else {
            continue;
        };
        trial.town.rot = dir;
        trial.town.relief = score
            - 0.01 * {
                let (ex, ez) = (x - c, z - c);
                (ex * ex + ez * ez).sqrt()
            };
        let mut out = [SideRoad::NONE; crate::town::TOWN_ROADS];
        let main = roads[dir as usize]
            .map(|(r, _)| r)
            .unwrap_or(SideRoad::NONE);
        out[0] = bend_side_road(seed, &trial, &main, &mut lat);
        if pair {
            let back = roads[((dir + 2) & 3) as usize]
                .map(|(r, _)| r)
                .unwrap_or(SideRoad::NONE);
            out[1] = bend_side_road(seed, &trial, &back, &mut lat);
        }
        return Some((trial.town, out));
    }
    None
}

/// Where the Black Ziggurat stands (`monument.rs`): on the 24 m lattice, at
/// least `ZIG_TOWN_CLEAR_M` from the town, clear of every site and road,
/// on ground the carve can level — and, among those, high. The rotation
/// turns the front stairs toward the town, so the approach is the face.
fn solve_ziggurat(seed: u64, pad: &Haven) -> Option<crate::monument::Ziggurat> {
    use crate::monument::{Ziggurat, ZIG_FOOTPRINT as FP, ZIG_SNAP_M, ZIG_TOWN_CLEAR_M};
    const SHORT: usize = 32;
    const STEP: f32 = 96.0;
    let cut = max_cut(&FP);
    let mut short = [(0.0f32, 0.0f32, 0.0f32, f32::MAX); SHORT];
    let n = (ISLAND_SIZE / STEP) as i32;
    for gz in 1..n {
        for gx in 1..n {
            let x = gx as f32 * STEP;
            let z = gz as f32 * STEP;
            let x = floor_i32(x / ZIG_SNAP_M + 0.5) as f32 * ZIG_SNAP_M;
            let z = floor_i32(z / ZIG_SNAP_M + 0.5) as f32 * ZIG_SNAP_M;
            let y = height(seed, x, z);
            if y < LAND_MIN_H + 3.0 {
                continue;
            }
            if pad.town.live {
                let (dx, dz) = (x - pad.town.x, z - pad.town.z);
                if dx * dx + dz * dz < ZIG_TOWN_CLEAR_M * ZIG_TOWN_CLEAR_M {
                    continue;
                }
            }
            let far = |sx: f32, sz: f32, fp: &SiteFootprint| {
                let d = FP.blend_m + fp.blend_m + 60.0;
                let (dx, dz) = (x - sx, z - sz);
                dx * dx + dz * dz >= d * d
            };
            if !far(pad.x, pad.z, &HAVEN_FOOTPRINT) {
                continue;
            }
            if pad
                .minor
                .iter()
                .any(|w| w.live && !far(w.x, w.z, site_footprint(w.kind)))
            {
                continue;
            }
            let road = FP.blend_m;
            if pad.ring.dist2(x, z) < road * road
                || pad
                    .roads
                    .iter()
                    .any(|r| r.live && r.dist2(x, z) < road * road)
            {
                continue;
            }
            let (mut lo, mut hi) = (y, y);
            for k in 0..8u16 {
                let (sx, sz) = crate::yaw_lut::yaw_dir((k * 32) << 8);
                let h = height(seed, x + sx * FP.stamp_m, z + sz * FP.stamp_m);
                lo = lo.min(h);
                hi = hi.max(h);
            }
            if hi - lo > 2.0 * cut {
                continue;
            }
            // Level first, then high: a metre of relief is worth 20 m of
            // altitude.
            let score = (hi - lo) - 0.05 * y;
            let Some(pos) = short.iter().position(|s| score < s.3) else {
                continue;
            };
            for i in (pos + 1..SHORT).rev() {
                short[i] = short[i - 1];
            }
            short[pos] = (x, z, y, score);
        }
    }
    for (x, z, y, score) in short {
        if score == f32::MAX {
            break;
        }
        let floor = site_floor_y(seed, x, z, FP.stamp_m);
        let floor = floor_i32(floor * 2.0 + 0.5) as f32 * 0.5;
        let mut fits = true;
        let mut probe = |sx: f32, sz: f32| {
            let h = height(seed, sx, sz);
            if h < LAND_MIN_H + 0.5 || fabs(h - floor) > cut {
                fits = false;
            }
        };
        for k in 0..16u16 {
            let (sx, sz) = crate::yaw_lut::yaw_dir((k * 16) << 8);
            probe(x + sx * FP.stamp_m, z + sz * FP.stamp_m);
            probe(x + sx * FP.stamp_m * 0.5, z + sz * FP.stamp_m * 0.5);
        }
        for gx in -3..=3 {
            for gz in -3..=3 {
                probe(x + gx as f32 * 12.0, z + gz as f32 * 12.0);
            }
        }
        if !fits {
            continue;
        }
        // Local -Z (the stairs) toward the town, or the island's centre.
        let (tx, tz) = if pad.town.live {
            (pad.town.x, pad.town.z)
        } else {
            (ISLAND_SIZE * 0.5, ISLAND_SIZE * 0.5)
        };
        let (dx, dz) = (tx - x, tz - z);
        // `to_world` turns local -Z to (0,-1), (-1,0), (0,1), (1,0) by rot.
        let rot = if fabs(dx) > fabs(dz) {
            if dx > 0.0 {
                3
            } else {
                1
            }
        } else if dz > 0.0 {
            2
        } else {
            0
        };
        return Some(Ziggurat {
            x,
            z,
            y,
            floor_y: floor,
            rot,
            live: true,
        });
    }
    None
}

/// Five cross-section samples at one-metre longitudinal pitch, including
/// both carriageway edges. This bounds the solve; finer tests audit between
/// these samples. No runtime consumer repeats this search.
///
/// **Walks the polyline leg by leg, on each leg's OWN bearing** — it read
/// `road.port` for the whole road until the bend landed, which is the chord's
/// bearing and is now nobody's direction of travel but the straight road's.
///
/// One thing it deliberately does not sample: the wedge outside a node where
/// two legs meet. `side_band_of` is a distance to the nearest leg, so the
/// band rounds that corner with a `SIDE_ROAD_HALF_W` fillet, and the cross-section
/// of neither leg reaches into it. At the turn angles `SIDE_ROAD_BEND_M`
/// admits it is a sliver of a few cm², and the audit that covers it properly
/// is `tests/side_road.rs`, which walks the BAND rather than the centre line.
fn road_corridor_clear(seed: u64, pad: &Haven, road: &SideRoad, lat: &mut Lattice) -> bool {
    let obstacles = coastal_obstacles(seed, pad, lat);
    let (mut ax, mut az) = road.node(0);
    for k in 1..SIDE_ROAD_POINTS {
        let (nx, nz) = road.node(k);
        let (ex, ez) = (nx - ax, nz - az);
        let len = (ex * ex + ez * ez).sqrt();
        if len <= 0.0 {
            ax = nx;
            az = nz;
            continue;
        }
        let (dx, dz) = (ex / len, ez / len);
        let n = (len / SIDE_ROAD_SAMPLE_M) as usize + 1;
        for i in 0..=n {
            let t = len * i as f32 / n as f32;
            for cross in -2..=2 {
                let off = cross as f32 * SIDE_ROAD_HALF_W * 0.5;
                let x = ax + dx * t + dz * off;
                let z = az + dz * t - dx * off;
                let y = ground_memo(lat, seed, pad, x, z);
                if y < LAND_MIN_H || ground_slope_memo(lat, seed, pad, x, z) > CLIFF_SLOPE_RATIO {
                    return false;
                }
                if obstacles.iter().any(|slot| {
                    slot_blocks(
                        slot,
                        x,
                        z,
                        y,
                        crate::collide::CAPSULE_RADIUS_M,
                        crate::collide::CAPSULE_HEIGHT_M,
                    )
                }) {
                    return false;
                }
            }
        }
        ax = nx;
        az = nz;
    }
    true
}

/// Authored coastal geometry cannot be cleared by a road as scatter can.
/// Its array is derived from the existing roster; the slot collision query
/// retains its exact boxes and cylinder bounds rather than reserving a disk.
fn coastal_obstacles(
    seed: u64,
    pad: &Haven,
    lat: &mut Lattice,
) -> [Slot; HAVEN_CRATES as usize + 1 + WAYSTATIONS * (WAYSTATION_CRATES as usize + 1)] {
    let empty = Slot {
        occupant: Occupant::None,
        x: 0.0,
        y: 0.0,
        z: 0.0,
        yaw: 0,
        scale: 1.0,
        species: 0,
    };
    let mut out =
        [empty; HAVEN_CRATES as usize + 1 + WAYSTATIONS * (WAYSTATION_CRATES as usize + 1)];
    let mut n = 0;
    let mut seat = |occupant, (x, z, yaw)| {
        out[n] = Slot {
            occupant,
            x,
            z,
            yaw,
            y: ground_memo(lat, seed, pad, x, z),
            scale: 1.0,
            species: 0,
        };
        n += 1;
    };
    seat(Occupant::HavenShelter, haven_shelter(pad));
    for k in 0..HAVEN_CRATES {
        seat(Occupant::CrateSlot, haven_crate(pad, k));
    }
    for ws in &pad.minor[..WAYSTATIONS] {
        if !ws.live {
            continue;
        }
        seat(Occupant::WaystationCanopy, waystation_canopy(ws));
        for k in 0..WAYSTATION_CRATES {
            seat(Occupant::CacheSlot, waystation_crate(ws, k));
        }
    }
    out
}

// ── The site roster (`reference/ROADS.md` §9.2, `MONUMENTS.md` §9.3) ───────
//
// `MONUMENTS.md` §9.3 names three things a third kind of authored place needs
// and we did not have, and this is them: a pairwise separation rule, a
// reservation ledger, and an explicit tier. Its own words for what we had —
// "the separation floor is one constant asserted against the two tiers' radii
// by hand … there is no reservation ledger … order is already load-bearing
// and already right, by accident of having only two tiers."
//
// **Nothing here changes where a site lands.** Every entry of [`SITE_SEP_M`]
// is `WAYSTATION_MIN_SEP_M`, the ledger walks its entries in the order
// `pick_minor` already walked them (the pad, then each waystation as it was
// taken), and it compares the same squared distance against the same squared
// floor. The goldens are unmoved and `tests/sites.rs` is what says so —
// **the bit-equality of the table, not the digest.** A digest can only see a
// separation change if some real pair happens to sit within an ulp of 600 m,
// which nothing guarantees, so the golden is the weaker witness here.

/// What kind of authored place a site is.
///
/// **Ordered by tier, and the order is load-bearing**: the pad resolves
/// first and nothing after it may move it (`haven`). That was true before
/// this enum existed, by accident of there being only two kinds;
/// `MONUMENTS.md` §9.3 asks for it to become explicit "before a third row
/// makes it implicit", and this is that.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum SiteKind {
    /// The destination. One per island, resolved first.
    Haven = 0,
    /// The lesser tier on the road ring.
    Waystation = 1,
    /// Off the ring, in the interior — `reference/ROADS.md` §9.2.
    Inland = 2,
}

pub const SITE_KINDS: usize = 3;

/// Authored sites off the road ring, in the island's interior.
///
/// **One, and it is the smallest number that is not zero** — `reference/
/// ROADS.md` §9.2.1. Their side roads branch off the ring "to connect nearby
/// monuments" (Devblog 180) and ours had nothing to branch to: every site was
/// chosen ON the ring by construction, so a road between any two of them
/// saved 3–5% of the walk (§7.2, measured). This is the first site the ring
/// is not the reference curve for.
///
/// It is also what makes the interior reachable at all: 38% of walkable land
/// was over 300 m of walking from any road, which is Devblog 189's "huge
/// areas of wasteland" measured on our own island.
pub const INLAND_SITES: usize = 1;

/// Containers an inland site stands. **Zero, and it is a consequence rather
/// than an omission.**
///
/// The lesser tier is defined by the ladder in the const block above
/// [`WAYSTATIONS`]: everything below the pad, added up, still pays less than
/// the one destination. That sum is `2 × 2 = 4` against `HAVEN_CRATES = 5`
/// and has exactly one container of headroom — so a third container-bearing
/// minor site reads 6 against 5 and the assert fires. Arming this is
/// therefore not an edit here; it is a spoken re-pricing of the ladder, which
/// is the operator's call and not a builder's.
///
/// The inland depot adds a warehouse, yard and through route. It keeps the
/// existing zero-reward tier; authored scenery is not a loot container.
pub const INLAND_CRATES: i32 = 0;

/// How many containers a site of this tier stands.
///
/// **One answer, read by both the rule and the spawner.** The ladder assert
/// sums this and `scatter` loops it, so "the inland tier carries no crates"
/// is stated once and a tier that starts carrying them cannot get past the
/// const block by being added only to the spawner.
pub const fn site_crates(kind: SiteKind) -> i32 {
    match kind {
        SiteKind::Haven => HAVEN_CRATES,
        SiteKind::Waystation => WAYSTATION_CRATES,
        SiteKind::Inland => INLAND_CRATES,
    }
}

/// An empty lesser roster: every slot inert, **each already carrying the tier
/// that owns it**.
///
/// The tier is on the dead slot on purpose. `Waystation::NONE` is one value,
/// so a roster filled with it would say every empty slot is a waystation —
/// and the first reader to need the distinction is the boot refusal, which
/// has to tell an operator whether the ROAD RING or the INTERIOR came up
/// short, because those are two different things to do about it. The
/// alternative is a reader that knows slots 0..`WAYSTATIONS` are the ring
/// tier, which is the index convention `Haven::minor`'s own doc says a new
/// tier gets silently skipped by.
pub const fn empty_minor() -> [Waystation; MINOR_SITES] {
    let mut out = [Waystation::NONE; MINOR_SITES];
    let mut i = WAYSTATIONS;
    while i < MINOR_SITES {
        out[i].kind = SiteKind::Inland;
        i += 1;
    }
    out
}

/// Lesser sites of every kind, which is the length of [`Haven::minor`].
///
/// **The array's length is this, and every loop over it is bounded by the
/// array** — see `in_waystation`. A count that some loops used and others
/// re-derived is exactly how a new tier gets silently skipped.
pub const MINOR_SITES: usize = WAYSTATIONS + INLAND_SITES;

/// How far a player walks off a road before the land reads as unserved,
/// metres (knob, DECISIONS.md §open: inland site v0).
///
/// This is the threshold `examples/second_road.rs` measures our island's
/// wasteland at, and the 38% [`INLAND_SITES`] cites is the share measured at
/// it: walk-to-nearest-road over walkable land is p50 218 m, p90 570 m, so
/// 300 m sits between the median walk and the long tail. It is a spoken
/// number, not a derived one — hence the registry row.
pub const ROAD_REACH_M: f32 = 600.0;

/// The outermost radius an inland site may stand at, metres.
///
/// **Not "as far out as it can legally go".** The first draft of this
/// constant was the geometric limit — `ROAD_R_MIN` less the shoulder less
/// the site radius, 579.99 m — which is the right answer to "where does the
/// footprint stop touching the road" and the wrong answer to "where is
/// inland". A site at 580 m stands 20 m from the ring's shoulder: its side
/// road would be 20 m long and would open nothing, and opening the interior
/// is the whole of why [`INLAND_SITES`] is not zero.
///
/// So the bracket is the ring's own service band, subtracted:
/// [`ROAD_REACH_M`] in from the innermost radius the road can occupy.
///
/// **Tightening it costs nothing, which is measured and was not obvious.**
/// `examples/inland_scan` sweeps the bracket against the roster's 600 m
/// floor: the share of the disc that clears every ring site goes 45.6% at
/// 580 m → 60.4% at 400 m → **76.5% at 300 m**, and the lattice finds a
/// candidate on 16 of 16 seeds at every one of them. The inner disc is
/// FURTHER from the ring, so the constraint that looked like it would
/// starve the tier is the one that relaxes.
pub const INLAND_R_MAX: f32 = ROAD_R_MIN - ROAD_REACH_M;

/// Bearings the inland scan tries. Half the pad's [`HAVEN_CANDIDATES`]
/// because the pad is choosing a point on a one-dimensional curve and this
/// is choosing one in a disc — the same budget buys a coarser sweep of a
/// bigger space, and [`INLAND_RADII`] spends the other half of it.
pub const INLAND_CANDIDATES: i32 = 32;
/// Radii tried per bearing, evenly spaced out to [`INLAND_R_MAX`]. Four
/// rings at 75 / 150 / 225 / 300 m on the shipped bracket.
pub const INLAND_RADII: i32 = 4;

const _: () = {
    // An inland site must have somewhere to be: a band that closed to nothing
    // would leave `INLAND_SITES` permanently unfilled and the boot refusal
    // would fire on every seed.
    assert!(INLAND_R_MAX > crate::depot::FOOTPRINT.scatter_m);
    // The geometric limit the first draft used, kept as the wall it always
    // should have been: whatever `ROAD_REACH_M` is set to, an inland site's
    // scatter mask may not reach the road's broad phase. Widen the road and
    // this fires rather than quietly overlapping it.
    assert!(INLAND_R_MAX <= ROAD_R_MIN - ROAD_SHOULDER_HALF_W - crate::depot::FOOTPRINT.scatter_m);
    // And it must be able to clear the roster from at least the far side of
    // the island, or no seed could ever place one.
    assert!(INLAND_R_MAX + ROAD_R_MAX > WAYSTATION_MIN_SEP_M);
    assert!(INLAND_CANDIDATES > 0 && INLAND_RADII > 0);
};

// ── The side road (`reference/ROADS.md` §5, §9.2.2–3) ─────────────────────
//
// The ring is a PREDICATE — "am I `ROAD_INLAND_M` inland of the shoreline" —
// which is why it needs no state, no memo and no cap (§7.1). That trick works
// exactly once, because it works by inverting a curve the terrain already
// draws. A road to a site in the interior has no such curve to invert: there
// is nothing about the ground at (x, z) that says a road passes through it.
//
// So this one is the reference's own shape instead (§5): a PATH, solved once
// and stored — two endpoints and the bearing between them — and queried as a
// point-to-segment distance. `Haven` is already exactly this kind of object,
// resolved once at `World::new` and mirrored by the client for free, so the
// road rides in it rather than in a new store.
//
// **What it costs is stated rather than discovered**: `road_band` stops being
// a pure function of `(seed, x, z)` and becomes one of `(seed, x, z, Haven)`
// — the move `scatter` already made when the pad began vetoing cells. Every
// consumer inside this file already held a `&Haven`; the ones that do not are
// the SITE SEARCH itself, and those are correct to ask the ring alone, since
// the ring exists before any site does and the side road does not exist until
// after. That is a real ordering and not an omission: `ring_band` is the
// public name for the half a solver may ask.

/// Side roads on an island — two per inland site, and none for the ring tier
/// because a site chosen ON the ring is already served by it.
pub const SIDE_ROADS: usize = DEPOT_ROADS + crate::town::TOWN_ROADS;

/// The inland depots' roads: the first `DEPOT_ROADS` of `Haven::roads`.
pub const DEPOT_ROADS: usize = INLAND_SITES * 2;

/// Bearings the side-road solve tries, evenly spaced. Half [`INLAND_CANDIDATES`]
/// for the reason that constant is half [`HAVEN_CANDIDATES`]: this is choosing
/// a direction, which is one dimension, and every bearing that reaches the
/// ring at all reaches it.
pub const SIDE_ROAD_BEARINGS: i32 = 16;

/// How far apart the walkability samples along a candidate road stand, metres.
/// Half `SIDE_ROAD_HALF_W`; five transverse samples span the full carriageway.
pub const SIDE_ROAD_SAMPLE_M: f32 = SIDE_ROAD_HALF_W * 0.5;

/// How far the march for the ring steps, metres. Under the carriageway's
/// half-width, so a march at this pitch cannot step over the surface it is
/// looking for.
pub const SIDE_ROAD_MARCH_M: f32 = RING_PROBE_HALF_W;

/// Bearing steps of ring, either side of a candidate junction, that have to
/// run unbroken before the junction is accepted — **and this is the one
/// number here that a gate found rather than a design.**
///
/// The first solve took the first carriageway point on a walkable bearing,
/// which is a correct sentence about the road and an incomplete one about
/// where it arrives. On seed 20260731 it delivered the player to an **11-cell
/// island of ring** — 44 m of surface, walled off from the rest of the loop
/// by the cliffs the ring fragments at — and `tests/side_road.rs`'s §8 gate 2
/// is what said so. A road to a stub is a road to nowhere with extra steps.
///
/// 8 of 16 steps at [`SIDE_ROAD_RING_STEP`] is about 11° of arc, roughly 150 m
/// of ring at the bracket's middle. Measured over the three sweep seeds, the
/// stub junction runs **0** steps and the two good ones run 10 and 15, so the
/// separation is not marginal; and 99–129 of ~255 ring bearings clear a full
/// 16, so the criterion does not starve the search.
pub const SIDE_ROAD_RING_RUN: i32 = 8;
/// The bearing increment the ring walk steps by, in yaw-LUT indices.
pub const SIDE_ROAD_RING_STEP: u16 = 1;
/// How far either side of the last radius the walk re-finds the carriageway,
/// metres. The ring's radius moves with the coastline, and this is the
/// largest step it may take between two adjacent bearings before the walk
/// calls it a different road.
pub const SIDE_ROAD_RING_WINDOW_M: f32 = 20.0;

// ── The bend (`DECISIONS.md` §open, side road bend v0) ────────────────────
//
// Everything below buys one thing: the road stops being a ruler. It is a
// COSMETIC wander and the code says so rather than dressing it as terrain
// following — our interior does not fight a road (§7.1 of `ROADS.md` measured
// a straight interior line at 0.247 mean slope against the coast ring's
// 0.450), so there is no valley here to follow and a v0 that pretended to
// follow one would be a hash with a better name. What makes it safe is not
// the shaping but the re-validation: a bent road is a candidate, and a
// candidate that fails `road_corridor_clear` is discarded for a smaller one.

/// Interior nodes between the gate approach and the ring junction.
///
/// Three, so the road can hold an S rather than only an arc — two would make
/// every road a single curve in one direction, which is a different kind of
/// uniform. `side_band_of` costs one leg test per node either way and it is
/// the same cost it paid before as long as the AABB of the whole road is
/// what a caller rejects against, which is what asking the ring first does.
pub const SIDE_ROAD_BENDS: usize = 7;

/// Nodes on the road, ends included: the gate, the bends, the junction.
pub const SIDE_ROAD_POINTS: usize = SIDE_ROAD_BENDS + 2;

/// **(knob)** The widest a node may sit off the road's own chord, metres.
///
/// `DECISIONS.md` §open. 60 m against the 704–1,028 m these roads come out
/// at over the eight sweep seeds is a lateral of about a twelfth of the
/// length — enough to read as a road that goes somewhere rather than a line
/// drawn on a map, and small enough that the corridor almost always accepts
/// it on the first try. It is a CEILING and not a target: `bend_taper` is
/// below 1 at every node but the middle one, so the shipped maximum is less.
pub const SIDE_ROAD_BEND_M: f32 = 180.0;

/// **(knob)** How many halvings of [`SIDE_ROAD_BEND_M`] the solve tries
/// before giving the straight road back.
///
/// Three, so the ladder is 60 / 30 / 15 m and the fourth answer is the chord.
/// Bounded for wall 4's reason and cheap for none: this runs once per road
/// at `World::new` and never again.
pub const SIDE_ROAD_BEND_TRIES: u32 = 3;

/// **(knob)** The smallest share of the amplitude a node may draw.
///
/// Without a floor the hash hands out offsets near zero and some roads come
/// out straight by luck, which makes "is it bent" a statistical question
/// instead of an exact one. With it, `bend_m()` has a provable floor and
/// `tests/side_road.rs` can assert on it — the `water_carry.rs` lesson in
/// `CLAUDE.md`: gate the optimisation's EFFECT, not only its correctness.
pub const SIDE_ROAD_BEND_MIN_SHARE: f32 = 0.4;

/// The hash channel the lateral offsets are drawn from. Its `(x, z)` is
/// `(port, node index)`, so the two roads of one depot draw differently
/// (their ports are 128 apart) and a re-solve of the same seed draws the same.
const CH_SIDE_BEND: u32 = 120;

/// Where node `i` sits along the chord, `0 < t < 1`.
fn bend_t(i: usize) -> f32 {
    (i + 1) as f32 / (SIDE_ROAD_BENDS + 1) as f32
}

/// How much of the amplitude node `i` may draw, by its position along the road.
///
/// `t²(1 − t)` normalised to peak at 1. Zero at both ends and NEARLY zero at
/// the gate end, which is the asymmetry that matters: a road leaves a freight
/// yard square-on through a `depot::GATE_HALF_W` opening and does its
/// wandering in the open. A symmetric `t(1 − t)` puts the first node at 0.75
/// of full amplitude a quarter of the way out, which is a 13° kink where the
/// apron meets the carriageway.
fn bend_taper(t: f32) -> f32 {
    /// 27/4 — the reciprocal of `t²(1 − t)`'s maximum of 4/27 at t = 2/3.
    const PEAK: f32 = 6.75;
    t * t * (1.0 - t) * PEAK
}

/// A hashed lateral in `±[SIDE_ROAD_BEND_MIN_SHARE, 1]`.
///
/// Sign off one bit and magnitude off twelve more, rather than one signed
/// draw, so the floor is on the MAGNITUDE. A signed draw with a floor would
/// have to reject a band around zero, which is a loop with no bound on it.
fn bend_unit(h: u64) -> f32 {
    let span = 1.0 - SIDE_ROAD_BEND_MIN_SHARE;
    let mag = SIDE_ROAD_BEND_MIN_SHARE + span * (((h >> 17) & 0xFFF) as i32 as f32 / 4095.0);
    if h & 1 == 0 {
        -mag
    } else {
        mag
    }
}

/// The straight road, bent as far as its corridor still allows.
///
/// **The fallback is the input**, which is the whole safety argument: the
/// road handed in has already passed `road_corridor_clear`, so the worst
/// outcome here is the road this repo shipped yesterday. Nothing about the
/// ring junction, the gate approach or `ring_run` is re-decided.
/// The side road's sideways wander at `t` along it, in -1..1: a smooth curve
/// through four hashed knots, so neighbouring bends lean together and the
/// road swings in long arcs rather than zig-zagging node to node
/// (operator, 2026-09-28: "roads needs to be more natural").
fn bend_wave(seed: u64, port: u8, t: f32) -> f32 {
    const KNOTS: usize = 4;
    let u = t * (KNOTS - 1) as f32;
    let k = (floor_i32(u).max(0) as usize).min(KNOTS - 2);
    let f = u - k as f32;
    let knot = |j: usize| bend_unit(cell_hash(seed, port as i32, j as i32, CH_SIDE_BEND));
    lerp(knot(k), knot(k + 1), fade(f.clamp(0.0, 1.0)))
}

fn bend_side_road(seed: u64, pad: &Haven, straight: &SideRoad, lat: &mut Lattice) -> SideRoad {
    let (dx, dz) = crate::yaw_lut::yaw_dir((straight.port as u16) << 8);
    // Left of travel. Which side is arbitrary — `bend_unit` carries the sign
    // — but it has to be ONE vector for every node, or the taper shapes
    // three unrelated offsets instead of one curve.
    let (lx, lz) = (-dz, dx);
    for shrink in 0..SIDE_ROAD_BEND_TRIES {
        let amp = SIDE_ROAD_BEND_M / (1u32 << shrink) as f32;
        let mut bent = *straight;
        for i in 0..SIDE_ROAD_BENDS {
            let t = bend_t(i);
            // Zero at both ends and widest past mid-way (`bend_taper`), riding
            // one smooth wave rather than a hash per node.
            let off = amp * bend_taper(t) * bend_wave(seed, straight.port, t);
            bent.bx[i] = straight.px + (straight.rx - straight.px) * t + lx * off;
            bent.bz[i] = straight.pz + (straight.rz - straight.pz) * t + lz * off;
        }
        if road_corridor_clear(seed, pad, &bent, lat) {
            return bent;
        }
    }
    *straight
}

const _: () = {
    assert!(SIDE_ROAD_BEARINGS > 0 && 256 % SIDE_ROAD_BEARINGS == 0);
    assert!(SIDE_ROAD_RING_RUN > 0 && SIDE_ROAD_RING_STEP > 0);
    // A window under the carriageway's own width could not follow a ring that
    // moved at all between two bearings, and one over the bracket's span
    // would follow anything.
    assert!(SIDE_ROAD_RING_WINDOW_M > ROAD_HALF_W);
    assert!(SIDE_ROAD_RING_WINDOW_M < ROAD_R_MAX - ROAD_R_MIN);
    // A march that could skip the carriageway would find the ring on some
    // bearings and not others for no reason in the terrain.
    assert!(SIDE_ROAD_MARCH_M <= ROAD_HALF_W);
    assert!(SIDE_ROAD_SAMPLE_M > 0.0);
    // Two opposite approaches per inland site, indexed by its slot offset.
    assert!(DEPOT_ROADS == INLAND_SITES * 2);
    // A road with no interior node is the chord this slice exists to retire,
    // and `bend_t` divides by `SIDE_ROAD_BENDS + 1`.
    assert!(SIDE_ROAD_BENDS > 0);
    assert!(SIDE_ROAD_POINTS == SIDE_ROAD_BENDS + 2);
    // A lateral wider than the shoulder would let a bent road's own band
    // touch the chord it came from, which is one road drawn as two.
    assert!(SIDE_ROAD_BEND_M > SIDE_ROAD_SHOULDER_HALF_W);
    // Wall 4: the ladder is bounded and its last rung is still a real bend.
    assert!(SIDE_ROAD_BEND_TRIES > 0 && SIDE_ROAD_BEND_TRIES < 8);
    // A floor of 0 puts a straight road back in the output by luck, which is
    // what `bend_m()`'s gate exists to make impossible.
    assert!(SIDE_ROAD_BEND_MIN_SHARE > 0.0 && SIDE_ROAD_BEND_MIN_SHARE <= 1.0);
};

/// One solved road from the ring to an inland site's port.
///
/// **A POLYLINE of `SIDE_ROAD_POINTS` nodes, and it used to be one segment.**
/// `reference/ROADS.md` §9.4 argued for the segment and the argument was
/// sound on its own terms — a straight line across our interior is *flatter*
/// than the shipped ring (0.247 against 0.450 mean slope,
/// `examples/second_road.rs`), and a segment is free to query and gateable in
/// a way a fitted spline is not. What it never claimed, and what nobody had
/// checked, is how it LOOKS. The operator booted the game on 2026-09-17 and
/// the answer is in `DECISIONS.md`: *"just a road going straight across the
/// world. it did not look good at all"* — on seed 20260731 the depot's two
/// approaches both land on `z = 899.3`, an axis-aligned ruler 1,760 m long
/// across a 2,048 m island.
///
/// So §9.4 is overruled on the half it did not address, and kept on the half
/// it did: **this is still not a spline and still not a search.** The solve
/// below picks a straight candidate exactly as it always did, and then bends
/// the INTERIOR nodes by a hashed lateral offset, re-validating each leg
/// against the same corridor test. The endpoints do not move — the port end
/// is the yard's gate and the ring end is a junction that passed
/// `ring_run` — so everything the straight solve proved is still proved, and
/// the bend can only narrow it (`bend_side_road` falls back to the straight
/// road, which already passed).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SideRoad {
    /// The authored gate approach, `depot::PORT_Z` from the site centre
    /// along `port`. The swept apron joins it to the yard's open gate.
    pub px: f32,
    pub pz: f32,
    /// The ring end: the first point on the carriageway along the port's
    /// bearing.
    pub rx: f32,
    pub rz: f32,
    /// The interior nodes, port end to ring end. Stored rather than derived
    /// for `port`'s reason one field down: they are the answer to a search
    /// (which offsets passed `road_corridor_clear`), so a reader that
    /// re-derived them would have to re-run it.
    ///
    /// A straight road is not a special case — it is a road whose bends sit
    /// on its own chord (`straighten`), so every consumer walks one shape.
    pub bx: [f32; SIDE_ROAD_BENDS],
    pub bz: [f32; SIDE_ROAD_BENDS],
    /// The bearing from the site's centre out to the ring, as a yaw-LUT
    /// index — carried for `Haven::phase`'s reason: it is the answer to a
    /// search, so a reader that re-derived it would have to re-run the search.
    ///
    /// ⚠ **It is the bearing of the road's CHORD, not of the road.** It was
    /// the same number until the bend landed; a consumer that wants the
    /// direction of travel at a point wants the leg it is on.
    pub port: u8,
    pub live: bool,
}

impl SideRoad {
    pub const NONE: SideRoad = SideRoad {
        px: 0.0,
        pz: 0.0,
        rx: 0.0,
        rz: 0.0,
        bx: [0.0; SIDE_ROAD_BENDS],
        bz: [0.0; SIDE_ROAD_BENDS],
        port: 0,
        live: false,
    };

    /// Node `i` of the polyline, `0` the port end and
    /// `SIDE_ROAD_POINTS - 1` the ring end.
    ///
    /// Total on purpose: an index past the end answers with the ring end
    /// rather than panicking, because the alternative is a bounds check on
    /// the hot path in [`side_band_of`] for a loop whose bound is a const.
    pub fn node(&self, i: usize) -> (f32, f32) {
        if i == 0 {
            (self.px, self.pz)
        } else if i <= SIDE_ROAD_BENDS {
            (self.bx[i - 1], self.bz[i - 1])
        } else {
            (self.rx, self.rz)
        }
    }

    /// Put every interior node back on the chord — the road this one would
    /// have been before `SIDE_ROAD_BENDS` existed.
    fn straighten(&mut self) {
        for i in 0..SIDE_ROAD_BENDS {
            let t = bend_t(i);
            self.bx[i] = self.px + (self.rx - self.px) * t;
            self.bz[i] = self.pz + (self.rz - self.pz) * t;
        }
    }

    /// SQUARED distance from a point to the road — the nearest of its legs.
    ///
    /// **The one definition of where the road is.** `side_band_of` classifies
    /// against it and `scatter`'s veto clears props out of it; they were two
    /// copies of one `seg_dist` call before the road had interior nodes, and
    /// two copies of a five-node walk is the hand-kept-mirror failure
    /// `CLAUDE.md` records twice.
    ///
    /// Squared, so a caller that only needs a comparison never pays a root.
    pub fn dist2(&self, x: f32, z: f32) -> f32 {
        let mut out = f32::MAX;
        let (mut ax, mut az) = self.node(0);
        for i in 1..SIDE_ROAD_POINTS {
            let (bx, bz) = self.node(i);
            out = out.min(seg_dist2(ax, az, bx, bz, x, z));
            ax = bx;
            az = bz;
        }
        out
    }

    /// How far the road actually is to walk, metres — the sum of its legs,
    /// which is longer than the chord by however much it bends.
    ///
    /// Public because two examples and `tests/side_road.rs` report a length
    /// and the chord stopped being it.
    pub fn path_len(&self) -> f32 {
        let mut out = 0.0;
        let (mut ax, mut az) = self.node(0);
        for i in 1..SIDE_ROAD_POINTS {
            let (bx, bz) = self.node(i);
            let (ex, ez) = (bx - ax, bz - az);
            out += (ex * ex + ez * ez).sqrt();
            ax = bx;
            az = bz;
        }
        out
    }

    /// The largest distance from a node to the road's own chord, metres —
    /// zero for a straight road and `<= SIDE_ROAD_BEND_M` for any other.
    ///
    /// This is the observable the bend gate asserts on, and it exists for the
    /// `water_carry.rs` reason `CLAUDE.md` records: a suite that only checks
    /// the road is still walkable is satisfied by never bending anything.
    pub fn bend_m(&self) -> f32 {
        let (ex, ez) = (self.rx - self.px, self.rz - self.pz);
        let len2 = ex * ex + ez * ez;
        if len2 <= 0.0 {
            return 0.0;
        }
        let mut out = 0.0f32;
        for i in 0..SIDE_ROAD_BENDS {
            let (px, pz) = (self.bx[i] - self.px, self.bz[i] - self.pz);
            // The perpendicular component of the node against the chord. No
            // clamp: a node is between the ends by construction and an
            // unclamped reject is the honest number if one ever is not.
            let t = (px * ex + pz * ez) / len2;
            let (qx, qz) = (px - ex * t, pz - ez * t);
            out = out.max((qx * qx + qz * qz).sqrt());
        }
        out
    }
}

const _: () = {
    assert!(crate::depot::PORT_Z > crate::depot::YARD_HALF_Z);
    assert!(crate::depot::GATE_HALF_W > SIDE_ROAD_HALF_W + crate::collide::CAPSULE_RADIUS_M);
    assert!(WAYSTATION_MIN_SEP_M > crate::depot::FOOTPRINT.blend_m * 2.0);
    assert!(INLAND_SITES == 1); // shortlist currently solves one compound
};

/// How far apart two sites must stand, metres, indexed `[a][b]` by
/// [`SiteKind`]. Symmetric, and the const block below refuses a table that
/// is not.
///
/// **A matrix rather than a third constant**, which is `MONUMENTS.md` §9.3's
/// "a third kind needs a pairwise rule, not a third constant". Every entry
/// is [`WAYSTATION_MIN_SEP_M`] today — the table starts as the constant it
/// replaces, so the mechanism lands without moving a site — and each pair
/// that later wants its own floor is a spoken entry rather than an arithmetic
/// consequence of how many sites there are. That last part is deliberate: a
/// floor derived from the site COUNT would silently re-space the tier that
/// already ships the moment a new one is added.
pub const SITE_SEP_M: [[f32; SITE_KINDS]; SITE_KINDS] = [
    [
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
    ],
    [
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
    ],
    [
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
        WAYSTATION_MIN_SEP_M,
    ],
];

/// How many authored sites one island may carry — the ledger's capacity, and
/// wall 4's cap for this path. Derived from the roster rather than typed.
pub const MAX_SITES: usize = 1 + WAYSTATIONS + INLAND_SITES;

const _: () = {
    // Symmetric, because "A is far enough from B" and "B is far enough from
    // A" are the same sentence and a table that disagrees with itself would
    // make the answer depend on which site was placed first.
    let mut a = 0;
    while a < SITE_KINDS {
        let mut b = 0;
        while b < SITE_KINDS {
            assert!(SITE_SEP_M[a][b] == SITE_SEP_M[b][a]);
            assert!(SITE_SEP_M[a][b] > 0.0);
            b += 1;
        }
        a += 1;
    }
    // Every candidate lies inside the island, so a floor above its diagonal
    // could never be met by any pair at all.
    let mut a = 0;
    while a < SITE_KINDS {
        let mut b = 0;
        while b < SITE_KINDS {
            assert!(SITE_SEP_M[a][b] < ISLAND_SIZE);
            b += 1;
        }
        a += 1;
    }
};

/// The sites already taken, and the only thing that decides whether another
/// may stand somewhere.
///
/// Fixed capacity ([`MAX_SITES`]), no allocation, and a stated overflow
/// policy: [`Self::take`] REFUSES past the cap and says so in its return
/// value rather than dropping silently, because a site that vanished without
/// a word is the failure `tests/waystation.rs` exists to make audible.
#[derive(Clone, Copy)]
pub struct SiteLedger {
    x: [f32; MAX_SITES],
    z: [f32; MAX_SITES],
    kind: [SiteKind; MAX_SITES],
    n: usize,
}

impl Default for SiteLedger {
    fn default() -> Self {
        Self::new()
    }
}

impl SiteLedger {
    pub const fn new() -> Self {
        Self {
            x: [0.0; MAX_SITES],
            z: [0.0; MAX_SITES],
            kind: [SiteKind::Haven; MAX_SITES],
            n: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.n
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Whether a `kind` site at `(x, z)` clears every site already taken.
    ///
    /// Walks in insertion order and returns on the first violation — which is
    /// exactly what `pick_minor` did inline, in exactly that order, so this
    /// is bit-identical to the code it replaces while the table is uniform.
    pub fn clears(&self, kind: SiteKind, x: f32, z: f32) -> bool {
        let mut i = 0usize;
        while i < self.n {
            let sep = SITE_SEP_M[kind as usize][self.kind[i] as usize];
            let dx = x - self.x[i];
            let dz = z - self.z[i];
            if dx * dx + dz * dz < sep * sep {
                return false;
            }
            i += 1;
        }
        true
    }

    /// Reserve a site. Returns false if the roster is full — wall 4's
    /// overflow policy, stated rather than silent.
    pub fn take(&mut self, kind: SiteKind, x: f32, z: f32) -> bool {
        if self.n >= MAX_SITES {
            return false;
        }
        self.x[self.n] = x;
        self.z[self.n] = z;
        self.kind[self.n] = kind;
        self.n += 1;
        true
    }
}

/// Choose the lesser tier out of the pad search's own scored candidates.
///
/// Greedy, `WAYSTATIONS` times: take the best-scoring candidate that clears
/// `WAYSTATION_MIN_SEP_M` from the pad and from every site already taken, and
/// can stand its container pair at some rotation. Greedy rather than an
/// argmin over subsets because the separation floor is a *constraint* and not
/// a term — there is no trade to make between "flat" and "far", and a site
/// that fails the floor is not a worse site, it is the same place twice.
///
/// **Deterministic by the same construction the pad uses**: the scan runs the
/// candidate array in ascending index order — which is ascending bearing —
/// and takes only a STRICT improvement, so ties go to the lowest bearing and
/// the answer does not depend on evaluation order. Nothing here reads a
/// clock, a map or a float outside the L1 set.
///
/// `waystation_ring_phase` is asked LAST because it is the only expensive
/// test in the chain — the cheap rejections (score, then two squared
/// distances) run first, so the ~110-tap ring check runs on the handful of
/// candidates that could actually win rather than on all 64.
///
/// A seed whose ring cannot hold a full tier gets a short one: the loop
/// breaks and the remaining entries stay `Waystation::NONE`, `live == false`.
/// `tests/waystation.rs` asserts a full tier on every seed it sweeps, so a
/// short one is a finding rather than a silent degradation.
fn pick_minor(
    seed: u64,
    pad: &Haven,
    cand: &[(f32, f32, f32, f32)],
) -> ([Waystation; MINOR_SITES], [SideRoad; SIDE_ROADS]) {
    // The pad already carries the solved ring; taking it by reference here
    // keeps one ring in the solve rather than two that could disagree.
    let ring = &pad.ring;
    let mut out = empty_minor();
    // The pad is the roster's first entry, which is the same statement the
    // old inline test made by comparing against `pad` before the taken list.
    let mut roster = SiteLedger::new();
    roster.take(SiteKind::Haven, pad.x, pad.z);
    let mut filled = 0usize;

    while filled < WAYSTATIONS {
        let mut take: Option<Waystation> = None;
        let mut take_score = 0.0f32;

        let mut i = 0usize;
        while i < cand.len() {
            let (x, z, y, score) = cand[i];
            i += 1;
            if take.is_some() && score >= take_score {
                continue;
            }
            if !roster.clears(SiteKind::Waystation, x, z) {
                continue;
            }
            let (phase, canopy) = match waystation_ring_phase(ring, seed, x, z) {
                Some(p) => p,
                None => continue,
            };
            take = Some(Waystation {
                x,
                z,
                y,
                floor_y: site_floor_y(seed, x, z, WAYSTATION_FOOTPRINT.stamp_m),
                phase,
                canopy,
                live: true,
                kind: SiteKind::Waystation,
            });
            take_score = score;
        }

        match take {
            Some(w) => {
                // Reserve before the next pass, so the roster is what the
                // next candidate is tested against — the ledger IS the
                // "every site already taken" the doc above describes.
                roster.take(SiteKind::Waystation, w.x, w.z);
                out[filled] = w;
                filled += 1;
            }
            None => break,
        }
    }

    // Rank a bounded shortlist first, then test complete layouts. A low,
    // flat clearing is not a destination when either approach cannot reach it.
    let mut shortlist = [Waystation::NONE; crate::depot::CANDIDATE_TRIES];
    let mut scores = [f32::MAX; crate::depot::CANDIDATE_TRIES];
    let c = ISLAND_SIZE * 0.5;
    for b in 0..INLAND_CANDIDATES {
        let (dx, dz) = crate::yaw_lut::yaw_dir((b as u16 * (256 / INLAND_CANDIDATES) as u16) << 8);
        for k in 1..=INLAND_RADII {
            let r = INLAND_R_MAX * k as f32 / INLAND_RADII as f32;
            let (x, z) = (c + dx * r, c + dz * r);
            let y = height(seed, x, z);
            if y < LAND_MIN_H || !roster.clears(SiteKind::Inland, x, z) {
                continue;
            }
            let score = haven_relief(seed, x, z) + HAVEN_HEIGHT_W * (y - LAND_MIN_H);
            let Some(pos) = scores.iter().position(|old| score < *old) else {
                continue;
            };
            let floor_y = site_floor_y(seed, x, z, crate::depot::FOOTPRINT.stamp_m);
            // Reject pads whose floor would be clamped under the compound.
            // The outer ring and a half ring bound the authored footprint;
            // final-ground tests audit its dense interior independently.
            let mut fits = true;
            for bearing in 0..HAVEN_PROBES {
                let (sx, sz) =
                    crate::yaw_lut::yaw_dir((bearing as u16 * (256 / HAVEN_PROBES) as u16) << 8);
                for ring in 1..=2 {
                    let rr = crate::depot::FOOTPRINT.stamp_m * ring as f32 * 0.5;
                    let raw = height(seed, x + sx * rr, z + sz * rr);
                    if raw < LAND_MIN_H || fabs(raw - floor_y) > max_cut(&crate::depot::FOOTPRINT) {
                        fits = false;
                    }
                }
            }
            if !fits {
                continue;
            }
            for i in (pos + 1..shortlist.len()).rev() {
                shortlist[i] = shortlist[i - 1];
                scores[i] = scores[i - 1];
            }
            shortlist[pos] = Waystation {
                x,
                z,
                y,
                floor_y,
                phase: 0,
                canopy: 0,
                live: true,
                kind: SiteKind::Inland,
            };
            scores[pos] = score;
        }
    }
    for site in shortlist {
        if !site.live {
            break;
        }
        let mut trial = *pad;
        trial.minor = out;
        trial.minor[WAYSTATIONS] = site;
        let roads = solve_side_roads(seed, &mut trial);
        if roads[..DEPOT_ROADS].iter().all(|road| road.live) {
            return (trial.minor, roads);
        }
    }
    // No incomplete compound is advertised as a complete world.
    (out, [SideRoad::NONE; SIDE_ROADS])
}

/// The first rotation at (x, z) both containers can stand on **together with
/// a gap the canopy can stand in**, or `None` if the site cannot hold the
/// whole arrangement at any tried rotation.
///
/// The pad's `haven_ring_phase` with the pad's numbers swapped out, and
/// deliberately a separate function rather than a shared generic one: the two
/// tiers are allowed to diverge — a later POI kind with a different check
/// chain is the point of the hook — and a shared body would make the next
/// one's constraint a parameter of this one's.
///
/// The canopy is resolved HERE rather than after the fact because the two
/// searches are not independent: the gaps the canopy may stand in are the
/// container ring's gaps, so they move with `phase`. A rotation whose
/// containers stand but whose gaps are both in the road is not a site — and
/// asking the questions in sequence, 16 phases each offering
/// `WAYSTATION_CANOPY_TRIES` gaps, is what lets a candidate survive one
/// blocked gap instead of being thrown away with it.
fn waystation_ring_phase(ring: &RingPath, seed: u64, x: f32, z: f32) -> Option<(u8, u8)> {
    let mut t = 0i32;
    while t < WAYSTATION_PHASE_TRIES {
        let phase = (t * WAYSTATION_PHASE_STEP) as u8;
        t += 1;
        let probe = Waystation {
            x,
            z,
            y: 0.0,
            // Inert: read for x/z/phase by `waystation_crate` only.
            floor_y: 0.0,
            phase,
            canopy: 0,
            live: true,
            // Inert too — nothing in this chain branches on the tier. That is
            // deliberate and is why the inland tier reuses it: the footprint
            // a lesser site reserves is the same footprint whatever stands
            // on it, and what differs by tier is what gets SPAWNED there.
            kind: SiteKind::Waystation,
        };
        let mut k = 0i32;
        let mut ok = true;
        while k < WAYSTATION_CRATES {
            let (ax, az, _) = waystation_crate(&probe, k);
            if height(seed, ax, az) < LAND_MIN_H || ring_band(ring, ax, az) == RoadBand::Carriageway
            {
                ok = false;
                break;
            }
            k += 1;
        }
        if ok {
            if let Some(canopy) = waystation_canopy_bearing(ring, seed, x, z, phase) {
                return Some((phase, canopy));
            }
        }
    }
    None
}

/// The first gap in the container pair the canopy can stand in, or `None` if
/// the site cannot hold it at any of them.
///
/// `haven_shelter_bearing`'s three conditions with this tier's numbers — on
/// land, off the carriageway, and in a scatter cell no container has taken —
/// plus one this tier needs and the pad does not.
///
/// **The road test is the footprint's, not the anchor's.** The pad probes
/// `road_band` at its shelter's center alone and gets away with it because
/// `HAVEN_SHELTER_R_M` is 6.5 off a center whose ring is 10 m out: its
/// structure is well inside a 32 m pad. Here the canopy stands 6.5 m off a
/// center that IS the road's center line, on a bearing the ring chose and the
/// road did not, so a center that reads `Off` can still be a 5.6 m eave lying
/// across the carriageway at an angle. The road's width is measured radially
/// from the island center (`road_band` normalizes exactly that vector), so
/// the two extreme points across it are the center ± `WAYSTATION_CANOPY_R_M`
/// along the radial — three taps, and they are the right three rather than a
/// sample of a circle.
///
/// The fourth condition is the one that was missing when this shipped at the
/// site center: `tests/road.rs` read 2 slots on the carriageway at every seed
/// it swept, and `tests/waystation.rs` and `tests/scatter.rs` reported the
/// same two from their own angles. `reference/SPAWN.md` §5: refuse the
/// position, never patch the object.
fn waystation_canopy_bearing(ring: &RingPath, seed: u64, x: f32, z: f32, phase: u8) -> Option<u8> {
    let probe = Waystation {
        x,
        z,
        y: 0.0,
        // Inert, as in `waystation_ring_phase` above.
        floor_y: 0.0,
        phase,
        canopy: 0,
        live: true,
        kind: SiteKind::Waystation,
    };
    let c = ISLAND_SIZE * 0.5;
    let mut t = 0i32;
    while t < WAYSTATION_CANOPY_TRIES {
        let bearing = ((t as u32 * 256) / WAYSTATION_CRATES as u32
            + phase as u32
            + WAYSTATION_CANOPY_YAW_STEP as u32) as u8;
        t += 1;
        let (dx, dz) = crate::yaw_lut::yaw_dir((bearing as u16) << 8);
        let kx = x + dx * WAYSTATION_CANOPY_OFF_M;
        let kz = z + dz * WAYSTATION_CANOPY_OFF_M;
        if height(seed, kx, kz) < LAND_MIN_H || ring_band(ring, kx, kz) == RoadBand::Carriageway {
            continue;
        }
        // The footprint's two extremes across the road's width. `d` is the
        // radius the road's own normal is taken along; it cannot be zero on
        // any site, because every candidate lies on the ring and the const
        // block holds that ring's floor at `ROAD_R_MIN`.
        let rx = kx - c;
        let rz = kz - c;
        let d = (rx * rx + rz * rz).sqrt();
        let (ux, uz) = (rx / d, rz / d);
        let e = WAYSTATION_CANOPY_R_M;
        if ring_band(ring, kx + ux * e, kz + uz * e) == RoadBand::Carriageway
            || ring_band(ring, kx - ux * e, kz - uz * e) == RoadBand::Carriageway
        {
            continue;
        }
        let kcx = (kx * (1.0 / CELL_SIZE)) as i32;
        let kcz = (kz * (1.0 / CELL_SIZE)) as i32;
        let mut k = 0i32;
        let mut ok = true;
        while k < WAYSTATION_CRATES {
            let (ax, az, _) = waystation_crate(&probe, k);
            if (ax * (1.0 / CELL_SIZE)) as i32 == kcx && (az * (1.0 / CELL_SIZE)) as i32 == kcz {
                ok = false;
                break;
            }
            k += 1;
        }
        if ok {
            return Some(bearing);
        }
    }
    None
}

/// Anchor `k` of a waystation's container pair: position and the yaw that
/// faces it back at the site center — `haven_crate`'s convention exactly,
/// because a second convention is how the shelter's yaw shipped wrong once
/// already (see `haven_shelter`).
pub fn waystation_crate(ws: &Waystation, k: i32) -> (f32, f32, u8) {
    let idx = ((k as u32 * 256) / WAYSTATION_CRATES as u32 + ws.phase as u32) as u16 & 0xFF;
    let (dx, dz) = crate::yaw_lut::yaw_dir(idx << 8);
    (
        ws.x + dx * WAYSTATION_CRATE_R_M,
        ws.z + dz * WAYSTATION_CRATE_R_M,
        // Facing in: half a turn from the outward bearing it stands on.
        (idx as u8).wrapping_add(128),
    )
}

/// True if (x, z) stands inside any live waystation's **scatter** mask
/// (`WAYSTATION_FOOTPRINT.scatter_m`) — the exclusion zone the grid reads.
/// Squared compare throughout, `in_haven`'s posture and `SPAWN.md` §9.4's
/// point: the squared form is the acceptance test, not an optimization of one.
pub fn in_waystation(haven: &Haven, x: f32, z: f32) -> bool {
    // **Bounded by the ARRAY, not by `WAYSTATIONS`.** Every loop over the
    // lesser tier in this file used to run `while w < WAYSTATIONS`, which is
    // the same number only while the two agree — and the day a second kind of
    // lesser site lands they stop agreeing, silently, with the new site
    // skipped by whichever loops nobody remembered. Iterating the slice makes
    // that unrepresentable (`reference/MONUMENTS.md` §9.3's starvation shape,
    // one level down).
    for ws in haven.minor.iter() {
        if !ws.live {
            continue;
        }
        let dx = x - ws.x;
        let dz = z - ws.z;
        let r = site_footprint(ws.kind).scatter_m;
        if dx * dx + dz * dz < r * r {
            return true;
        }
    }
    false
}

/// True if this seed filled every authored site the island is supposed to
/// carry: the pad, plus all `WAYSTATIONS` of the lesser tier.
///
/// `pick_minor` leaves a `Waystation` dead when no candidate on the ring
/// clears `WAYSTATION_MIN_SEP_M`, which is the right call — a site placed
/// too close to another is worse than a site missing. But it is silent:
/// `tests/waystation.rs` refuses a short tier over 16 seeds and
/// `test_golden_covers_authored_sites` over 3, while a shard boots whatever
/// seed `shard.toml` names, so a seed outside those 19 can ship an island a
/// third smaller with no counter, event or log line
/// (`pass-20260805-074623-02-judge.md` fix 1).
///
/// Exported here and called at boot by the shard, which is the systems
/// lane's file: sim-core can say what "complete" means, and only the server
/// can decide that an incomplete island is a refusal to start.
pub fn sites_complete(haven: &Haven) -> bool {
    if haven.roads[..DEPOT_ROADS].iter().any(|road| !road.live) {
        return false;
    }
    // The town needs one road in; the second is a through route when the
    // ground allows it.
    if !haven.town.live || !haven.roads[DEPOT_ROADS].live {
        return false;
    }
    for ws in haven.minor.iter() {
        if !ws.live {
            return false;
        }
    }
    true
}

/// How many of this seed's authored sites are live, pad included — the
/// number a boot-time refusal wants to print next to `MINOR_SITES + 1`.
/// The pad always exists (`haven` returns the best candidate on the ring
/// unconditionally), so the floor is 1.
pub fn sites_live(haven: &Haven) -> u32 {
    let mut n = 1u32;
    for ws in haven.minor.iter() {
        if ws.live {
            n += 1;
        }
    }
    n
}

/// Whether building or deploying at (`x`, `z`) with `margin` is refused
/// because an authored structure owns the ground: the depot's yard, a
/// landmark's disc, the town. One answer for the sim's placement verbs, the
/// client's ghost and the bots, so the three cannot disagree.
pub fn build_reserved(haven: &Haven, x: f32, z: f32, margin: f32) -> bool {
    crate::depot::reserves(haven, x, z, margin)
        || crate::landmark::covers(&haven.marks, x, z, margin)
        || crate::town::reserves(&haven.town, x, z, margin)
        || crate::monument::reserves(&haven.ziggurat, x, z, margin)
}

/// True if (x, z) stands inside the pad's **scatter** mask
/// (`HAVEN_FOOTPRINT.scatter_m`) — the exclusion zone the grid reads. It is
/// one of the pad's masks and no longer all of them: `site_sweep` answers the
/// ground-clutter question, which used to be nobody's. Squared compare, no
/// sqrt (and `SPAWN.md` §9.4's point: the squared form is the acceptance test,
/// not an optimization of one).
pub fn in_haven(haven: &Haven, x: f32, z: f32) -> bool {
    let dx = x - haven.x;
    let dz = z - haven.z;
    let r = HAVEN_FOOTPRINT.scatter_m;
    dx * dx + dz * dz < r * r
}

/// Anchor `k` of the pad's container ring: position and the yaw that faces
/// it back at the pad center.
///
/// Authored positions, not a draw — and that is the point rather than a
/// shortcut. `SPAWN.md` §6 records that the reference's `SpawnGroup` hangs
/// its loot on a set of hand-placed child spawn points with no spacing rule
/// at all, so the ring is the faithful analogue: a destination should read
/// as arranged, where scatter reads as weather. It also sidesteps §9.3's
/// complaint about our per-cell independence in the one place where noise
/// would be actively wrong.
///
/// The bearing truncates 256/`HAVEN_CRATES`, so the last gap carries the
/// remainder; at 5 that is 52 LUT steps against 51, which is 2% of one gap
/// and below the jitter every other slot already gets.
pub fn haven_crate(haven: &Haven, k: i32) -> (f32, f32, u8) {
    let idx = ((k as u32 * 256) / HAVEN_CRATES as u32 + haven.phase as u32) as u16 & 0xFF;
    let (dx, dz) = crate::yaw_lut::yaw_dir(idx << 8);
    (
        haven.x + dx * HAVEN_CRATE_R_M,
        haven.z + dz * HAVEN_CRATE_R_M,
        // Facing in: half a turn from the outward bearing it stands on.
        (idx as u8).wrapping_add(128),
    )
}

/// The pad's greybox: position and the yaw it faces, a pure function of the
/// pad exactly as `haven_crate` is.
///
/// It stands at the center — not at an authored offset — because the center
/// is the only place on the pad with room. The packing is arithmetic, not
/// taste: five containers on a 10 m ring inside a 32 m circle, with every
/// pair required to clear the 11.31 m cell diagonal, already spends the
/// circle's budget (five 5.66 m disks is 503 m² of the pad's 804 m², and a
/// sixth anywhere inside the ring is closer than the diagonal to two of
/// them). So the structure takes the one cell the ring encircles, and
/// `haven_ring_phase` is what keeps that cell its own.
///
/// It stands in a gap in the container ring, `HAVEN_SHELTER_R_M` off the
/// pad center, on the bearing `haven_shelter_bearing` accepted — beside the
/// road rather than across it, with the containers to either side.
///
/// **The yaw is the INWARD facing, back at the pad center, exactly as
/// `haven_crate`'s is.** One convention for both, deliberately: the first
/// draft made this one an OUTWARD bearing and the doorway landed exactly on
/// container 3 at every seed, because `phase + 25` in bearing space is
/// `phase + 153 + 128` in facing space and the two collide identically. No
/// type saw it — the arity was right, the field was right, and the value
/// meant something else. CLAUDE.md's positional-payload trap in three lines.
/// What caught it was `tests/haven.rs` asserting the ANGLE rather than the
/// number, which is the only kind of assert that can.
pub fn haven_shelter(haven: &Haven) -> (f32, f32, u8) {
    let (dx, dz) = crate::yaw_lut::yaw_dir((haven.shelter as u16) << 8);
    (
        haven.x + dx * HAVEN_SHELTER_R_M,
        haven.z + dz * HAVEN_SHELTER_R_M,
        // Facing in: half a turn from the outward bearing it stands on.
        haven.shelter.wrapping_add(128),
    )
}

/// The canopy of a waystation: position and the yaw it faces, a pure
/// function of the site exactly as `waystation_crate` is.
///
/// It stands in a gap in the container pair, `WAYSTATION_CANOPY_OFF_M` off
/// the site center, on the bearing `waystation_canopy_bearing` accepted —
/// beside the road rather than across it, with a cache to either side. The
/// first draft stood it at the center and argued the center was what a
/// two-anchor site needed; the center of a waystation is the middle of the
/// road, and it put a 5.6 m structure on the carriageway at every seed.
///
/// **The yaw is the INWARD facing, back at the site center, exactly as
/// `waystation_crate`'s and `haven_shelter`'s are.** One convention for all
/// three, deliberately — `haven_shelter`'s doc records what the second one
/// cost when this same structure shipped with an outward bearing in a field
/// that expected a facing, and no type saw it because the arity was right and
/// the field was right and the value meant something else. Since the gap is
/// square to the pair, facing in means the parapet — the one solid side —
/// faces neither cache, and both stand in an open bay.
pub fn waystation_canopy(ws: &Waystation) -> (f32, f32, u8) {
    let (dx, dz) = crate::yaw_lut::yaw_dir((ws.canopy as u16) << 8);
    (
        ws.x + dx * WAYSTATION_CANOPY_OFF_M,
        ws.z + dz * WAYSTATION_CANOPY_OFF_M,
        // Facing in: half a turn from the outward bearing it stands on.
        ws.canopy.wrapping_add(128),
    )
}

// --- Site footprints: one site, several masks ------------------------------
//
// `reference/MONUMENTS.md` §2 and §9.2. Until this block existed an authored
// site had exactly ONE footprint — a single radius (`HAVEN_RADIUS_M`,
// `WAYSTATION_RADIUS_M`) answering a single question, "does the scatter grid
// stand anything here" — and every other world system that should have asked
// the site something either asked that same circle or was never wired to the
// site list at all.
//
// The measured consequence was ground clutter: `clutter_fill` had no `Haven`
// parameter, so grass, twigs and scree grew straight across the haven pad and
// both waystations while the carriageway running through them was correctly
// swept to grit — 661 grass-and-litter elements on the default seed's pad
// floor alone. The road got an override; the destinations it leads to did not.
//
// The shape of the fix is the reference game's own conclusion after ten years
// of the opposite (`MONUMENTS.md` §3): a site publishes a SET of masks, not a
// radius, and each world system reads the mask that is its business. Two are
// declared here because two are consumed; `MONUMENTS.md` §9.2 lists the rest
// (build-block, height stamp, nav, water) as rows this struct gains when the
// system that would read one exists. A mask nobody reads is a circle nobody
// checks.

/// The radii one authored site publishes, one per job the world asks it.
///
/// **Ordered outside-in and asserted so** (the const block below): a mask that
/// grew past the one outside it would be a site whose swept floor reached
/// beyond the ground it cleared, which is a footprint drawn against nothing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct SiteFootprint {
    /// Where the scatter grid stops. No tree, node, bush or barrel stands
    /// inside this — the site's containers are authored instead
    /// (`haven_crate`, `waystation_crate`), which is what makes a destination
    /// read as arranged where the island reads as weather.
    pub scatter_m: f32,
    /// Where the ground is SWEPT — made floor rather than weather. Inside it
    /// the clutter population is grit, exactly as the carriageway's is, and
    /// the richness stratum is refused outright.
    ///
    /// Derived, not chosen: the container ring plus one clutter cell, so the
    /// swept floor is *the ground the site's own arrangement stands on* and
    /// nothing else. A site that moves its ring drags its floor with it, the
    /// same way `skirt_base_r` reaches off `occupant_volume`.
    pub swept_m: f32,
    /// Where the CARVE's flat floor stops — the ground the site's authored
    /// structures are footed on, before the blend out to `scatter_m` begins.
    ///
    /// **Not `swept_m`, and the difference is a measured defect rather than a
    /// refinement.** `swept_m` is derived from the *container ring*, and it was
    /// the obvious radius to carve to; the containers are point-like, so it
    /// covers them. The structures are not. The waystation canopy stands at
    /// `WAYSTATION_CANOPY_OFF_M` = 6.5 m with `WAYSTATION_CANOPY_R_M` = 3.96 m
    /// of eave, so its footing spans 2.54 m .. **10.46 m** while that site's
    /// `swept_m` is 7.14 — three and a third metres of it out on the blend
    /// ramp, which is *steeper than the hill it replaced* because the ramp
    /// compresses the whole raw delta into the band. Measured over the 16
    /// `tests/haven.rs` seeds at full strength: the haven shelter's worst
    /// footing spread goes **1.374 m → 0.063 m** (the carve doing its job), and
    /// the waystation canopy's goes **1.795 m → 1.889 m** — *worse*, by the
    /// mechanism the carve exists to fix. `tests/carve.rs` §G is that
    /// measurement as a gate.
    ///
    /// Derived, not chosen, exactly as `swept_m` is: the furthest edge of
    /// anything the site seats — its container ring, and its structure's
    /// offset plus that structure's own broad-phase radius — plus one clutter
    /// cell, so the floor covers the arrangement rather than ending under it.
    pub stamp_m: f32,
    /// Where the CARVE has returned to raw ground — the outer end of the blend
    /// ramp, and the only radius here that is **not** bounded by `scatter_m`.
    ///
    /// **The blend does not have to end where the scatter grid resumes, and
    /// trapping it there is what made the first armed draft build walls.** The
    /// ramp has to absorb the whole difference between the made floor and the
    /// hill around it, and smoothstep's steepest slope is `1.5 / band` — so a
    /// short band turns a few metres of relief into a cliff. Measured over 128
    /// seeds with the ramp confined to the scatter mask: worst carved gradient
    /// **2.09 rise/run at the waystations, 1.28 at the pad**, against
    /// `CLIFF_SLOPE_RATIO` = 1.19. The carve was ringing each destination with
    /// a ~64° wall. (Sixteen seeds read 1.07 / 0.80 and showed none of it.)
    ///
    /// Nothing ever required the two to be equal. `scatter_m` answers "does the
    /// grid stand anything here", and the answer past the floor is *yes* — a
    /// tree on the outer half of a gentle blend is exactly what stops the blend
    /// being visible, which is `MONUMENTS.md` §3's whole finding: the reference
    /// game's terrain blending is authored masks, not a flattened circle. So
    /// the ramp runs long and shallow, out past the vegetation line, and the
    /// vegetation grows over it.
    pub blend_m: f32,
}

/// Each tier owns the footprint its actual geometry occupies.
pub fn site_footprint(kind: SiteKind) -> &'static SiteFootprint {
    match kind {
        SiteKind::Haven => &HAVEN_FOOTPRINT,
        SiteKind::Waystation => &WAYSTATION_FOOTPRINT,
        SiteKind::Inland => &crate::depot::FOOTPRINT,
    }
}

/// The pad's masks.
pub const HAVEN_FOOTPRINT: SiteFootprint = SiteFootprint {
    scatter_m: HAVEN_RADIUS_M,
    blend_m: HAVEN_RADIUS_M + SITE_BLEND_M,
    swept_m: HAVEN_CRATE_R_M + CLUTTER_CELL_M,
    // The shelter reaches furthest: 6.5 m out, 4.9498 m of corner. 12.09 m,
    // inside the 16 m mask with 3.91 m of band left to blend across.
    stamp_m: HAVEN_SHELTER_R_M + SHELTER_CORNER_R_M + CLUTTER_CELL_M,
};

/// The lesser tier's masks — the same derivation on the smaller site, which is
/// the point of deriving it: `WAYSTATION_RADIUS_M` and `WAYSTATION_CRATE_R_M`
/// are already the pad's numbers scaled down, so the swept floor scales too
/// without a second knob being spoken.
pub const WAYSTATION_FOOTPRINT: SiteFootprint = SiteFootprint {
    scatter_m: WAYSTATION_RADIUS_M,
    blend_m: WAYSTATION_RADIUS_M + SITE_BLEND_M,
    swept_m: WAYSTATION_CRATE_R_M + CLUTTER_CELL_M,
    // ⚠ 11.10 m, against an 11.0 m mask — this one does NOT fit, and that is
    // the finding rather than a typo. The const block below refuses to compile
    // an armed carve because of it; see `DECISIONS.md` §open "site carve v0".
    stamp_m: WAYSTATION_CANOPY_OFF_M + WAYSTATION_CANOPY_R_M + CLUTTER_CELL_M,
};

// Wall 4 at the definition, as the haven and waystation blocks do it.
const _: () = {
    // Outside-in, with room for the band between them to be a band. Both
    // margins are wider than one clutter cell, so the ramp is never a single
    // cell wide — a one-cell ramp is a hard edge that cost a dither.
    assert!(HAVEN_FOOTPRINT.swept_m + CLUTTER_CELL_M < HAVEN_FOOTPRINT.scatter_m);
    assert!(WAYSTATION_FOOTPRINT.swept_m + CLUTTER_CELL_M < WAYSTATION_FOOTPRINT.scatter_m);
    // Outside-in, all four now: swept floor, carved floor, scatter mask, and
    // the blend running past all of them. The carved floor must clear the
    // scatter mask or the grid stands a tree on made ground; the blend must
    // clear the carved floor or there is no ramp to blend across.
    assert!(HAVEN_FOOTPRINT.stamp_m < HAVEN_FOOTPRINT.scatter_m);
    assert!(WAYSTATION_FOOTPRINT.stamp_m < WAYSTATION_FOOTPRINT.scatter_m);
    assert!(HAVEN_FOOTPRINT.scatter_m < HAVEN_FOOTPRINT.blend_m);
    assert!(WAYSTATION_FOOTPRINT.scatter_m < WAYSTATION_FOOTPRINT.blend_m);
    // `WAYSTATION_RADIUS_M` is a LITERAL that is really a derivation, and this
    // is what stops the two coming apart. It is written out because
    // `ci/knob_registry.mjs` pins every knob `DECISIONS.md` declares against
    // its source value, and that parser reads numbers and ratios rather than
    // arithmetic over named constants — a knob it cannot read is a hard failure
    // by design, so the choice is a literal it can pin or a gate that cannot
    // see this number at all. The derivation: the site's own carved floor, plus
    // the pad's blend band, so both tiers blend over the same distance.
    {
        let derived = (WAYSTATION_CANOPY_OFF_M + WAYSTATION_CANOPY_R_M + CLUTTER_CELL_M)
            + (HAVEN_RADIUS_M - (HAVEN_SHELTER_R_M + SHELTER_CORNER_R_M + CLUTTER_CELL_M));
        let d = WAYSTATION_RADIUS_M - derived;
        assert!(
            d < 0.001 && d > -0.001,
            "WAYSTATION_RADIUS_M has drifted from its derivation — it is its own \
             carved floor plus the pad's blend band, and one of those moved"
        );
    }
    // The swept floor covers the arrangement that stands on it: every
    // container, and the structure in the ring's gap.
    assert!(HAVEN_FOOTPRINT.swept_m > HAVEN_CRATE_R_M);
    assert!(HAVEN_FOOTPRINT.swept_m > HAVEN_SHELTER_R_M);
    assert!(WAYSTATION_FOOTPRINT.swept_m > WAYSTATION_CRATE_R_M);
    assert!(WAYSTATION_FOOTPRINT.swept_m > WAYSTATION_CANOPY_OFF_M);
    // The scatter mask is the number `in_haven` / `in_waystation` have always
    // used. Stated as an assert rather than trusted, because the two readings
    // diverging is exactly how a footprint stops being one thing.
    assert!(HAVEN_FOOTPRINT.scatter_m == HAVEN_RADIUS_M);
    assert!(WAYSTATION_FOOTPRINT.scatter_m == WAYSTATION_RADIUS_M);
};

/// How swept the ground at (x, z) is: 1.0 on an authored site's made floor,
/// 0.0 out in the world, smoothstepped across the band between each site's
/// `swept_m` and its `scatter_m`.
///
/// **A scalar with a profile, not a circle** — `MONUMENTS.md` §3's whole
/// lesson, which the reference game learned by shipping monuments that sat on
/// visible circular plateaus for years. A hard boundary at one radius would
/// draw the pad's edge as a ring on the ground; the band, plus the per-element
/// dither its consumers apply, makes the same transition without an edge to
/// see. `ramp` is the smoothstep the splat already uses, so the profile is the
/// one the ground's own material identities get.
///
/// Max over the sites rather than a sum: two overlapping swept floors are one
/// swept floor, and `WAYSTATION_MIN_SEP_M` puts them far enough apart that the
/// case cannot arise anyway.
///
/// Cost is a squared reject per site for every point off a site — one multiply
/// pair and a compare, which is what lets `clutter_cell` call this 625 times a
/// tile. The `sqrt` runs only for a point actually inside a footprint.
pub fn site_sweep(haven: &Haven, x: f32, z: f32) -> f32 {
    let mut s = sweep_of(&HAVEN_FOOTPRINT, haven.x, haven.z, x, z);
    for ws in haven.minor.iter() {
        if !ws.live {
            continue;
        }
        s = s.max(sweep_of(site_footprint(ws.kind), ws.x, ws.z, x, z));
    }
    if haven.town.live {
        let t = &haven.town;
        s = s.max(sweep_of(&crate::town::TOWN_FOOTPRINT, t.x, t.z, x, z));
    }
    if haven.ziggurat.live {
        let g = &haven.ziggurat;
        s = s.max(sweep_of(&crate::monument::ZIG_FOOTPRINT, g.x, g.z, x, z));
    }
    s
}

/// One site's contribution to `site_sweep`.
fn sweep_of(fp: &SiteFootprint, sx: f32, sz: f32, x: f32, z: f32) -> f32 {
    let dx = x - sx;
    let dz = z - sz;
    let d2 = dx * dx + dz * dz;
    if d2 >= fp.scatter_m * fp.scatter_m {
        return 0.0;
    }
    1.0 - ramp(fp.swept_m, fp.scatter_m, d2.sqrt())
}

/// How far an authored site's carve pulls the ground toward the site's own
/// reference height, as a fraction: 0.0 leaves the raw terrain alone, 1.0
/// makes the swept floor dead flat at `Haven::y` / `Waystation::y`.
///
/// **Zero, deliberately, and this is the seam landing before the cut does.**
/// `TERRAIN.md` §1 stage 8 has asked for "carve a flat pad with a smooth blend
/// radius" since the file was written, and every pass declined it for the same
/// reason: a carve is a write to the ground, `height` is read from sixty-odd
/// places, and a client mesh that sees the pad while a collision path does not
/// is a player standing in the air. That is a cross-cutting edit and a
/// behaviour change at once, which is the shape this repo has learned to
/// refuse — so they are split. This pass converts every consumer to `ground`
/// and leaves the strength at zero, which makes `ground` return `height`'s own
/// bits (see `ground`) and leaves `test_terrain_golden`, `test_replay` and
/// `test_parity_wasm` untouched. Arming it is one constant, and it is the
/// operator's (`DECISIONS.md` §open, "site carve v0").
///
/// The measurement that will price it already exists and is already published:
/// `Haven::relief` is the max−min over the pad footprint that the stage 8
/// argmax settled for by *finding* — worst 3.76 m over a 32 m pad across 16
/// seeds. At strength 1.0 that number is 0 by construction, and `tests/relief.rs`
/// is where the before/after belongs.
pub const SITE_STAMP_STRENGTH: f32 = 1.0;

/// Share of the island's cliff budget (`CLIFF_SLOPE_RATIO`) the carve's own
/// blend ramp may spend, leaving the rest for the raw ground it is blending
/// into — the two gradients add, and only one of them is knowable from a
/// footprint. Measured: at 1.0 the worst carved gradient over 128 seeds sits
/// right on the threshold, which is a bound with no room in it; 0.5 puts the
/// worst at roughly half the cliff and every site the suites drive still
/// flattens completely (knob, DECISIONS.md: site carve v0).
pub const SITE_CUT_HEADROOM: f32 = 0.5;

/// How far past its scatter mask a site's carve keeps blending, metres —
/// the length of the ramp, and the number that decides how deep a cut is safe.
///
/// Sized by measurement rather than picked, because the thing it trades against
/// is a cliff. `max_cut` is `(blend - stamp) * CLIFF_SLOPE_RATIO * headroom /
/// 1.5`, so the ramp length IS the cut budget: at the old scatter-mask-bound
/// band (~3.9 m) the budget was 1.55 m and 40% of sites over 128 seeds came out
/// only partly levelled, which is a carve that does not carve. Swept over 128
/// seeds for the smallest value that both flattens every site and keeps the
/// worst carved gradient clear of the cliff (`DECISIONS.md`: site carve v0).
pub const SITE_BLEND_M: f32 = 12.0;

/// The carve, as a height delta: how far the authored sites move the ground at
/// (x, z) away from the raw worldgen underneath it.
///
/// **It takes `raw` and not `seed`, and that is the whole defence against the
/// circularity this change exists to avoid.** `haven(seed)` is *built out of*
/// `height` taps — a shoreline march, a bisect, a flatness rosette, a ring
/// check chain — so a carve applied inside `height` would have the site solver
/// scoring ground it had already carved. Every other guard against that is a
/// convention someone has to keep; this one is the type system: with no seed in
/// scope, this function *cannot* call `height`, so the stamp can never depend
/// on the terrain it is stamping. `MONUMENTS.md` §9.5's rule — candidates,
/// score, solve, reserve, *then* everything else — expressed as a signature.
///
/// Summed over the live sites rather than maxed, which `site_sweep` cannot do
/// because a sweep is a 0..1 coverage and two would saturate. A stamp is a
/// signed delta, and the const block below holds the sites far enough apart
/// that no point is ever inside two footprints — so the sum has exactly one
/// non-zero term wherever it has any, and it carries no dependence on the
/// order the waystations happen to sit in the array.
///
/// Cost is `sweep_of`'s: a squared reject per site, one multiply pair and a
/// compare, with the `sqrt` paid only inside a footprint. That matters because
/// `ground` stands in front of the mesh builder and the movement step.
pub fn site_stamp(haven: &Haven, raw: f32, x: f32, z: f32) -> f32 {
    site_stamp_with(SITE_STAMP_STRENGTH, haven, raw, x, z)
}

/// `site_stamp` at a strength the caller names, which is how the carve is
/// tested at full depth while the shipped constant stays at zero.
///
/// Without this the mechanism would ship untested: every assertion reachable
/// through `site_stamp` at strength 0.0 is satisfied by a function that returns
/// a constant, so the gate would prove only that zero is zero and the arming
/// pass would be the first time the arithmetic ever ran. `tests/carve.rs`
/// drives *this* entry point at 1.0 and proves the flatten, the blend profile
/// and the footprint bound on the real code path; `site_stamp` above then
/// differs from what the gate exercised by exactly one constant.
pub fn site_stamp_with(strength: f32, haven: &Haven, raw: f32, x: f32, z: f32) -> f32 {
    let mut s = stamp_of(
        strength,
        &HAVEN_FOOTPRINT,
        haven.floor_y,
        haven.x,
        haven.z,
        raw,
        x,
        z,
    );
    for ws in haven.minor.iter() {
        if !ws.live {
            continue;
        }
        s += stamp_of(
            strength,
            site_footprint(ws.kind),
            ws.floor_y,
            ws.x,
            ws.z,
            raw,
            x,
            z,
        );
    }
    if haven.town.live {
        let t = &haven.town;
        s += stamp_of(
            strength,
            &crate::town::TOWN_FOOTPRINT,
            t.floor_y,
            t.x,
            t.z,
            raw,
            x,
            z,
        );
    }
    if haven.ziggurat.live {
        let g = &haven.ziggurat;
        s += stamp_of(
            strength,
            &crate::monument::ZIG_FOOTPRINT,
            g.floor_y,
            g.x,
            g.z,
            raw,
            x,
            z,
        );
    }
    s
}

/// One site's contribution to `site_stamp` — `sweep_of`'s profile read the
/// other way up, so the carve and the swept floor share an edge by
/// construction rather than by two constants agreeing.
///
/// `1.0 - ramp(..)` is 1 on the made floor and 0 at the scatter mask, which is
/// exactly `sweep_of`'s return; the blend radius `TERRAIN.md` §1 stage 8 asks
/// for is therefore the band the clutter population is already dithered across,
/// and a pad cannot grow a visible plateau edge that its own ground cover does
/// not also fade over. That is `MONUMENTS.md` §3's lesson — the reference game
/// shipped monuments on visible circular plateaus for years — and getting it
/// for free is the reason `SiteFootprint` publishes a band and not a radius.
#[allow(clippy::too_many_arguments)]
fn stamp_of(
    strength: f32,
    fp: &SiteFootprint,
    sy: f32,
    sx: f32,
    sz: f32,
    raw: f32,
    x: f32,
    z: f32,
) -> f32 {
    // A footprint whose floor does not fit inside its mask carves NOTHING,
    // stated rather than emergent. `ramp(lo, hi, ..)` with `hi < lo` divides by
    // a negative span and saturates to 1 everywhere, so `1 - ramp` is 0 and the
    // site is silently left alone — the safe answer, arrived at by accident.
    // Saying it out loud is what stops the next reader taking a working
    // waystation for granted: today that site really is uncarved, and the const
    // block above is what will not let it be armed in that state.
    if fp.stamp_m >= fp.blend_m {
        return 0.0;
    }
    let dx = x - sx;
    let dz = z - sz;
    let d2 = dx * dx + dz * dz;
    if d2 >= fp.blend_m * fp.blend_m {
        return 0.0;
    }
    // Clamped, because a cut the band cannot carry is a wall.
    //
    // The band has to return the made floor to raw ground, and smoothstep's
    // steepest slope is `1.5 / band` — so a cut of `depth` contributes at most
    // `depth * 1.5 / band` to the gradient there. Left unbounded that is a
    // function of how rough the site's surroundings are, and the sites are on
    // the coast road rather than on ground anybody chose for its skirts:
    // measured over 128 seeds at full strength and no clamp, the worst carved
    // gradient was **2.09 rise/run at the waystations and 1.28 at the pad**,
    // against `CLIFF_SLOPE_RATIO` = 1.19 — i.e. the carve was building a ~64°
    // wall around the destination it was smoothing. Sixteen seeds did not show
    // it (1.07 / 0.80, both under), which is why this is clamped rather than
    // sized: a band picked off the seeds that measured it is exactly the sweep
    // that agrees with itself.
    //
    // So the cut is capped at what the band can carry, and the cap is derived
    // rather than picked. Under it a site flattens completely, as every seed
    // the suites drive does; over it the site is *levelled as far as is safe*
    // and keeps the rest of its slope. `tests/carve.rs` §H holds the cliff.
    let depth = (sy - raw).clamp(-max_cut(fp), max_cut(fp));
    depth * (1.0 - ramp(fp.stamp_m, fp.blend_m, d2.sqrt())) * strength
}

/// The deepest cut a footprint's blend band can carry without the ramp itself
/// reading as a cliff.
///
/// `SITE_CUT_HEADROOM` is the share of the cliff budget the carve may spend;
/// the rest is left for the raw ground's own gradient, which adds to the
/// ramp's and is not knowable here.
pub fn max_cut(fp: &SiteFootprint) -> f32 {
    (fp.blend_m - fp.stamp_m) * CLIFF_SLOPE_RATIO * SITE_CUT_HEADROOM / 1.5
}

// Wall 4 at the definition. `site_stamp` sums its sites, which is only equal
// to "the site containing this point" while no point can be inside two
// footprints — so the disjointness is asserted rather than eyeballed off the
// current numbers. `WAYSTATION_MIN_SEP_M` is the floor `haven`'s second tier
// is selected against, pad-to-waystation and waystation-to-waystation alike.
//
// ⚠ **It asserts `blend_m` and asserted `scatter_m` until 2026-09-16, which
// was the wrong quantity — but the disjointness was never actually at risk,
// and saying which of those two things is true matters.** `stamp_of` fades to
// zero at `blend_m` (`scatter_m + SITE_BLEND_M`), not at `scatter_m`, so this
// block was checking a 31.0 m combined radius over stamps that reach 55.0 m:
// it named a disc smaller than the one being summed. What it was NOT was a
// hole, because the waystation block near `WAYSTATION_MIN_SEP_M` already
// asserts a floor of `2 x (HAVEN_RADIUS_M + WAYSTATION_RADIUS_M)` = 62.0 m
// for its own unrelated reason ("separation means the walk and not the
// geometry") — stricter than the 55.0 m the carve needs, so overlap has
// always been refused, 1,300 lines away and by accident.
//
// Corrected anyway, because an assert that guards a sum should name the
// radius that sum reaches: the next tier will pick its separation by reading
// one of these blocks, and this is the one whose comment promises the carve
// is disjoint.
const _: () = {
    assert!(WAYSTATION_MIN_SEP_M > HAVEN_FOOTPRINT.blend_m + WAYSTATION_FOOTPRINT.blend_m);
    assert!(WAYSTATION_MIN_SEP_M > WAYSTATION_FOOTPRINT.blend_m * 2.0);
};

/// The narrowest blend an armed carve may have, metres.
///
/// Not a taste number: one clutter cell is the width at which the dithered
/// population that hides the boundary (`swept_here`) has a single cell to do it
/// in, which the `SiteFootprint` block above already refuses for `swept_m` in
/// the same words — "a one-cell ramp is a hard edge that cost a dither".
/// Four of them is the floor here because the carve's ramp carries metres of
/// height rather than a 0..1 coverage, so its edge is visible geometry and not
/// a thinning of tufts.
pub const SITE_STAMP_MIN_BAND_M: f32 = CLUTTER_CELL_M * 4.0;

// The carve is ARMED (operator, 2026-08-16). What the block below held before
// arming — that a site's floor must fit inside its scatter mask with a band to
// spare — is retired, because the band it was protecting no longer lives there:
// `blend_m` runs the ramp out past the mask, and `max_cut` bounds the cut to
// what that ramp can carry. Both replacements are asserted above and measured
// by `tests/carve.rs` §D and §H.
const _: () = {
    assert!(HAVEN_FOOTPRINT.stamp_m >= HAVEN_FOOTPRINT.swept_m);
    assert!(WAYSTATION_FOOTPRINT.stamp_m >= WAYSTATION_FOOTPRINT.swept_m);
    assert!(HAVEN_FOOTPRINT.stamp_m >= HAVEN_SHELTER_R_M + SHELTER_CORNER_R_M);
    assert!(HAVEN_FOOTPRINT.stamp_m >= HAVEN_CRATE_R_M);
    assert!(WAYSTATION_FOOTPRINT.stamp_m >= WAYSTATION_CANOPY_OFF_M + WAYSTATION_CANOPY_R_M);
    assert!(WAYSTATION_FOOTPRINT.stamp_m >= WAYSTATION_CRATE_R_M);
};

/// The ground everything **stands on**: raw worldgen plus every carve over it.
///
/// This is the consumer half of the split named on `site_stamp`. The rule that
/// decides which of the two a call site wants is a role and not a location:
///
/// - **Solvers read [`height`]** — anything that *locates* the world. Where a
///   site goes (`haven`, `pick_minor`), where the road runs (`road_band`),
///   where a player spawns (`World::spawn_pos`'s bisect), and the determinism
///   probe, which must hash worldgen truth rather than what was laid over it.
/// - **Consumers read `ground`** — anything that *stands on* the world. The
///   surface under a body (`movement`), the drawn mesh (`terrain_mesh`), a
///   projectile's ground hit (`ranged`), a foundation's footing (`build`,
///   `deploy`) and the ghost that predicts it (`ui::place`), and the `y` an
///   authored crate or shelter is seated at.
///
/// `sim-core/tests/height_roles.rs` holds that rule as a gate, because it is
/// the kind of rule a new call site breaks silently: both functions typecheck
/// everywhere, and the failure is a floating crate or a player in the air
/// rather than a red test.
///
/// **Returns `height`'s own bits when nothing carves here**, which is not a
/// micro-optimisation but the property that lets this land dark: off every
/// footprint the stamp is a literal `0.0` and the raw value is returned
/// untouched, so no `+ 0.0` ever rounds or re-signs a worldgen height. While
/// `SITE_STAMP_STRENGTH` is zero that is *every* point on the island, so this
/// whole seam is provably a no-op at the bit level and the goldens do not move.
pub fn ground(seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    ground_in(&mut Direct, seed, haven, x, z)
}

/// [`ground`] against a caller-owned [`Lattice`].
pub fn ground_memo(lat: &mut Lattice, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    ground_in(lat, seed, haven, x, z)
}

fn ground_in<C: Corners>(c: &mut C, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    let raw = height_in(c, seed, x, z);
    let road = haven.ring.ground(raw, x, z);
    let raw = if road == raw {
        raw
    } else {
        let mask = |sx: f32, sz: f32, radius: f32| {
            let dx = x - sx;
            let dz = z - sz;
            let t = (((dx * dx + dz * dz).sqrt() - radius * RING_SITE_CLEARANCE) / RING_BLEND_M)
                .clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t)
        };
        let mut weight = mask(haven.x, haven.z, HAVEN_FOOTPRINT.blend_m);
        for site in &haven.minor {
            if site.live {
                weight *= mask(site.x, site.z, site_footprint(site.kind).blend_m);
            }
        }
        let protected = if weight == 0.0 {
            raw
        } else if weight == 1.0 {
            road
        } else {
            raw + (road - raw) * weight
        };
        // Preserve dry access even where a site's approach overlaps the
        // sea-facing road edge. Only this shallow fill bypasses protection.
        if protected < LAND_MIN_H {
            let d = haven.ring.dist2(x, z).sqrt();
            let t = ((d - haven.ring.widths(x, z).1) / RING_BLEND_M).clamp(0.0, 1.0);
            if t == 0.0 {
                LAND_MIN_H
            } else {
                protected + (LAND_MIN_H - protected) * (1.0 - t * t * (3.0 - 2.0 * t))
            }
        } else {
            protected
        }
    };
    let s = site_stamp(haven, raw, x, z);
    let g = if s == 0.0 { raw } else { raw + s };
    // Then the landmarks' own carve, over what the sites left.
    let l = crate::landmark::stamp(&haven.marks, g, x, z);
    let g = if l == 0.0 { g } else { g + l };
    // And the lab's cut under its host (`lab.rs`), last.
    let c = crate::lab::carve(&haven.marks, g, x, z);
    if c == 0.0 {
        return g;
    }
    g + c
}

/// [`ground`] on the island's surface: over a lab's pit, the lid it was cut
/// under (`lab::lid`), not the cut. For whatever is drawn on the surface or
/// stands on it from above — a work's terminal, an inscription, the far
/// mesh, whose coarse lattice would draw the cut as a crater.
pub fn ground_lid(seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    match crate::lab::lid(&haven.marks, x, z, 0.0) {
        Some(y) => y,
        None => ground(seed, haven, x, z),
    }
}

/// [`ground_lid`] against a caller-owned [`Lattice`].
pub fn ground_lid_memo(lat: &mut Lattice, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    match crate::lab::lid(&haven.marks, x, z, 0.0) {
        Some(y) => y,
        None => ground_memo(lat, seed, haven, x, z),
    }
}

/// Slope of the carved ground, as `slope` is of the raw.
///
/// Split from `slope` for the same reason `ground` is split from `height`: the
/// stage 8 argmax scores candidate sites on `slope`, so a carved slope inside
/// the solver would flatten the very term that chose the site. Consumers that
/// shade or veto against steepness want this one; the site search wants the
/// other.
pub fn ground_slope(seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    ground_slope_in(&mut Direct, seed, haven, x, z)
}

/// [`ground_slope`] against a caller-owned [`Lattice`]. Four `ground` taps
/// 2 m apart: the memo's best case, and 81% of what a clutter tile spends.
pub fn ground_slope_memo(lat: &mut Lattice, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    ground_slope_in(lat, seed, haven, x, z)
}

fn ground_slope_in<C: Corners>(c: &mut C, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    let sx = (ground_in(c, seed, haven, x + 1.0, z) - ground_in(c, seed, haven, x - 1.0, z)) * 0.5;
    let sz = (ground_in(c, seed, haven, x, z + 1.0) - ground_in(c, seed, haven, x, z - 1.0)) * 0.5;
    (sx * sx + sz * sz).sqrt()
}

/// The slope clutter classifies by: [`ground_slope`] at the four whole-metre
/// corners of the 1 m cell holding (x, z), blended bilinearly.
///
/// It is the slope the near ground mesh classifies its own splat by — one
/// `ground_slope` per 1 m vertex (`terrain_mesh.rs`), read between vertices
/// the way the mesh reads its weights — and it is what makes a clutter tile
/// cheap: the corners are shared, so a tile resolves every element's slope
/// from one 17 × 17 grid ([`TileSlopes`]) instead of four `ground` taps per
/// element, which was 81% of a tile's `height` bill.
fn clutter_slope_taps<C: Corners>(c: &mut C, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
    let ix = floor_i32(x);
    let iz = floor_i32(z);
    let (x0, z0) = (ix as f32, iz as f32);
    let (x1, z1) = ((ix + 1) as f32, (iz + 1) as f32);
    slope_lerp(
        [
            ground_slope_in(c, seed, haven, x0, z0),
            ground_slope_in(c, seed, haven, x1, z0),
            ground_slope_in(c, seed, haven, x0, z1),
            ground_slope_in(c, seed, haven, x1, z1),
        ],
        x - x0,
        z - z0,
    )
}

/// Bilinear over a cell's corners `[s00, s10, s01, s11]`. One body, so the
/// tap path and the grid path cannot round differently.
#[inline(always)]
fn slope_lerp(s: [f32; 4], fx: f32, fz: f32) -> f32 {
    let a = s[0] + (s[1] - s[0]) * fx;
    let b = s[2] + (s[3] - s[2]) * fx;
    a + (b - a) * fz
}

/// Corner slopes per side of a clutter tile: its 16 metres and the far edge.
const TILE_SLOPE_N: usize = CLUTTER_TILE_M as usize + 1;

/// One clutter tile's [`clutter_slope_taps`] corners, resolved on first use.
///
/// Lazy because a tile of open water needs none, and one pass fills all of
/// them: 19 × 19 `ground` taps (the four corners of that square are never
/// read and are skipped) give `ground_slope` at 17 × 17 whole metres — the
/// same taps, subtractions and root `ground_slope_in` makes, so a corner
/// read here is bit-for-bit the one the tap path draws.
struct TileSlopes {
    x0: i32,
    z0: i32,
    built: bool,
    s: [[f32; TILE_SLOPE_N]; TILE_SLOPE_N],
}

impl TileSlopes {
    fn new(tile_x: i32, tile_z: i32) -> Self {
        Self {
            x0: tile_x * CLUTTER_TILE_M as i32,
            z0: tile_z * CLUTTER_TILE_M as i32,
            built: false,
            s: [[0.0; TILE_SLOPE_N]; TILE_SLOPE_N],
        }
    }

    fn build<C: Corners>(&mut self, c: &mut C, seed: u64, haven: &Haven) {
        const G: usize = TILE_SLOPE_N + 2;
        let mut g = [[0.0f32; G]; G];
        for (k, row) in g.iter_mut().enumerate() {
            let z = (self.z0 - 1 + k as i32) as f32;
            for (i, v) in row.iter_mut().enumerate() {
                if (k == 0 || k == G - 1) && (i == 0 || i == G - 1) {
                    continue;
                }
                *v = ground_in(c, seed, haven, (self.x0 - 1 + i as i32) as f32, z);
            }
        }
        for (k, row) in self.s.iter_mut().enumerate() {
            for (i, v) in row.iter_mut().enumerate() {
                let sx = (g[k + 1][i + 2] - g[k + 1][i]) * 0.5;
                let sz = (g[k + 2][i + 1] - g[k][i + 1]) * 0.5;
                *v = (sx * sx + sz * sz).sqrt();
            }
        }
        self.built = true;
    }

    /// [`clutter_slope_taps`] at (x, z): off the grid when the cell is inside
    /// the tile, by taps when it is not (a jitter can land on the far edge).
    fn at<C: Corners>(&mut self, c: &mut C, seed: u64, haven: &Haven, x: f32, z: f32) -> f32 {
        let ix = floor_i32(x);
        let iz = floor_i32(z);
        let (i, k) = (ix - self.x0, iz - self.z0);
        let inside = 0..TILE_SLOPE_N as i32 - 1;
        if !inside.contains(&i) || !inside.contains(&k) {
            return clutter_slope_taps(c, seed, haven, x, z);
        }
        if !self.built {
            self.build(c, seed, haven);
        }
        let (i, k) = (i as usize, k as usize);
        slope_lerp(
            [
                self.s[k][i],
                self.s[k][i + 1],
                self.s[k + 1][i],
                self.s[k + 1][i + 1],
            ],
            x - ix as f32,
            z - iz as f32,
        )
    }
}

/// Clutter's slope at (x, z), off the tile's grid when the caller has one.
fn clutter_slope_at<C: Corners>(
    c: &mut C,
    seed: u64,
    haven: &Haven,
    slopes: Option<&mut TileSlopes>,
    x: f32,
    z: f32,
) -> f32 {
    match slopes {
        Some(t) => t.at(c, seed, haven, x, z),
        None => clutter_slope_taps(c, seed, haven, x, z),
    }
}

/// Whether a clutter element drawn at (x, z) with dither byte `d` stands on
/// swept ground.
///
/// The dither is what turns `site_sweep`'s profile into a population: each
/// element rolls its own already-drawn hash byte against the local sweep, so
/// the swept floor thins outward across the band instead of ending on a line.
/// This is `NOW.md` §0a's recipe for the clutter ring's fade, applied to the
/// one place in the world that already had a boundary worth hiding.
///
/// `/ 256.0` rather than `/ 255.0` so the two ends are exact: at sweep 0.0 no
/// byte passes, and at sweep 1.0 every byte does.
///
/// A landmark's floor sweeps too (`landmark::floor_sweep`), here and not in
/// `site_sweep`, whose other readers (the cliff veto) are worldgen: the
/// floor is a picture of the ground, not a change to it.
fn swept_here(haven: &Haven, x: f32, z: f32, d: u8) -> bool {
    let s = site_sweep(haven, x, z)
        .max(crate::landmark::floor_sweep(&haven.marks, x, z))
        .max(crate::lab::sweep(&haven.marks, x, z));
    (d as f32) * (1.0 / 256.0) < s
}

/// What a scatter cell holds (TERRAIN.md §1 stage 9's occupant list).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Occupant {
    None = 0,
    Tree = 1,
    StoneNode = 2,
    MetalNode = 3,
    SulfurNode = 4,
    /// A berry bush: picked by hand with `E` for berries (`gather.bush`).
    /// The one bush on the island that pays anything, which is the
    /// reference's rule: every other shrub is scenery ([`Shrub`]), and
    /// cloth grows on its own plant ([`Hemp`]). Drawn by the bush column's
    /// roll, [`plant_of`].
    ///
    /// [`Shrub`]: Occupant::Shrub
    /// [`Hemp`]: Occupant::Hemp
    BerryBush = 5,
    Rock = 6,
    BarrelSlot = 7,
    // 8 is deliberately skipped: the client's archetype table is indexed by
    // this enum and its slot 8 is the felled-pine stump, which is a
    // CONSEQUENCE of an occupant rather than one (`web/src/props.js`).
    // Taking 8 here would land every pad crate in the stump pool — no
    // compile error, no golden move, no clippy wall, and a crate drawn as a
    // tree stump. Skipping the index costs nothing and keeps the two tables
    // aligned by construction, which is the only kind of alignment that
    // survives (CLAUDE.md's positional-payload trap).
    CrateSlot = 9,
    /// The greybox standing at the pad's center. One slot, one structure:
    /// a scatter cell holds a single occupant and the pad has no room for a
    /// second authored anchor (five containers on a 10 m ring already spend
    /// the 32 m circle's packing budget at the 11.31 m cell diagonal), so
    /// the whole building is one archetype's mesh rather than a kit of
    /// wall-sized slots. `web/src/props.js` index 10.
    HavenShelter = 10,
    /// The lesser tier's container — a waystation's, where the pad's is
    /// `CrateSlot`. A separate variant rather than a reused one because the
    /// two tiers have to differ in what they PAY, and a container's KIND is
    /// the only thing a loot table is selected by (`bake.rs`: the name is
    /// content, the index is code). While both rings placed `CrateSlot`, a
    /// waystation crate drew `loot.crate` and the lesser tier paid exactly
    /// what the destination paid, with nothing but geometry between them.
    /// Content calls this one `cache` (`content/loot.toml`,
    /// `loot::LOOT_CACHE`); `web/src/props.js` index 11.
    CacheSlot = 11,
    /// The greybox standing at a waystation's center — the lesser tier's
    /// answer to `HavenShelter`, and deliberately not a smaller copy of it:
    /// `WAYSTATION_CANOPY_BOXES` is an open canopy on four posts where the
    /// pad's is a walled block with a tower, and the const block holds the
    /// two apart. One slot, one structure, the same reasoning row 10 gives.
    /// `web/src/props.js` index 12.
    WaystationCanopy = 12,
    /// The Black Ziggurat's green room crate (`monument.rs`): content's
    /// `green`, which guarantees the blue card.
    GreenCrate = 13,
    /// The blue room's crate: content's `blue`, guaranteeing the red card.
    BlueCrate = 14,
    /// The sanctum's crate: content's `elite`.
    EliteCrate = 15,
    /// Rust's red oil barrel: smashed like a barrel, pays fuel
    /// (`loot.oil_barrel`). Roadside and in junk piles.
    OilBarrel = 16,
    /// A road sign on a post, smashed for its scrap metal (`loot.roadsign`).
    /// Volume is `ROAD_SIGN_BOXES`, faced along the road.
    RoadSign = 17,
    /// A roadside food box, opened like a cache (`loot.food`).
    FoodCrate = 18,
    /// A junk pile's wrecked car: cover you can climb, not loot. Volume is
    /// `CAR_WRECK_BOXES`, parked along the road.
    CarWreck = 19,
    /// A junk pile's stack of tyres: crouch cover.
    TireStack = 20,
    /// A hemp plant: picked by hand with `E` for cloth (`gather.hemp`), its
    /// own row rather than a side payout of the bush. Passable, like every
    /// plant the bush column grows.
    Hemp = 21,
    /// A shrub that is only scenery: no prompt, no payout, nothing a swing
    /// lands on. Most of what the bush column grows, because in the
    /// reference most bushes are cover and only the berry bush is food.
    Shrub = 22,
    /// Rust's collectibles: loose stone, a wood pile, a lump of metal or
    /// sulfur ore, a patch of mushrooms. Picked by hand with `E` like hemp,
    /// passable, drawn by the bush column's roll ([`plant_of`]).
    StonePile = 23,
    WoodPile = 24,
    MetalPile = 25,
    SulfurPile = 26,
    MushroomPatch = 27,
    /// A saguaro: a desert shrub that rolled [`cactus_at`]. Solid like a
    /// trunk, swung at for cloth (`gather.cactus`), and it pricks a body
    /// pressed against it (`world::CACTUS_HP`). Drawn from a shrub cell
    /// after the draw is settled, so no other cell moves for it.
    Cactus = 28,
    /// Wild corn: a shrub by a lake's fresh water ([`plant_of`]) that
    /// rolled [`WILD_CORN_PERMILLE`]. A lake's shore lies under
    /// [`BEACH_MAX_H`], so nearly every one stands on a lake's edge in the
    /// Beach biome (measured: 59 on three seeds, 58 Beach, one Meadow; 55
    /// with fresh water the nearest water). Picked by hand with `E` for corn
    /// and a seed (`gather.wild_corn`), so the crop has a wild source the
    /// way hemp does. Passable.
    WildCorn = 29,
    /// A wild pumpkin vine, [`WildCorn`]'s neighbour by the water
    /// (`gather.wild_pumpkin`).
    ///
    /// [`WildCorn`]: Occupant::WildCorn
    WildPumpkin = 30,
    /// A sealed vault: a steel door in an obsidian block, standing at a
    /// landmark where a barrel would (`landmark.rs`). It is a world container
    /// (`loot.vault`), and it stays shut until THE SEVERED GATE is open
    /// (`works::gate_open_of`, `ARC.md` act III). Solid, like a crate.
    Vault = 31,
}

impl Occupant {
    /// Whether this is one of the things the bush column grows
    /// ([`plant_of`]): a shrub, a berry bush, a hemp plant or a ground
    /// pickup. Every one is passable and none blocks a swing, an arrow or a
    /// body.
    pub const fn is_plant(self) -> bool {
        matches!(
            self,
            Occupant::BerryBush
                | Occupant::Hemp
                | Occupant::Shrub
                | Occupant::WildCorn
                | Occupant::WildPumpkin
        ) || self.is_pickup()
    }

    /// A ground pickup — loose stone, wood, ore, mushrooms ([`plant_of`]).
    pub const fn is_pickup(self) -> bool {
        matches!(
            self,
            Occupant::StonePile
                | Occupant::WoodPile
                | Occupant::MetalPile
                | Occupant::SulfurPile
                | Occupant::MushroomPatch
        )
    }
}

/// How many species a [`Slot`] may be. **The client's own pools must agree
/// with this** — `render/tree::SPECIES` is checked against it by a const
/// assert, because a mismatch is silent: `species % pool` still indexes, and
/// what you get is a forest whose painted regions do not line up with
/// anything.
pub const SLOT_SPECIES: u8 = PAINTED_SPECIES + 1;

/// How many species the painted draw chooses between — the `bool` against
/// [`species_share`]. Every occupant but a desert tree is one of these, so a
/// rock pool groups by this and not by [`SLOT_SPECIES`].
pub const PAINTED_SPECIES: u8 = 2;

/// The conifer: the painted draw's first species, and most of the trees
/// standing in [`Biome::Snow`] ([`SNOW_BROADLEAF_SHARE`], [`snow_stand`]).
pub const CONIFER_SPECIES: u8 = 0;

/// The broadleaf share of the trees at the heart of a birch stand in
/// [`Biome::Snow`] ([`snow_stand`] whole): the snow is pine country with
/// birch stands in it, never a birch wood, so even a stand's heart keeps a
/// pine in five, and off the stands the snow is pine alone. About a fifth of
/// the snow's trees on the gate seeds. A birch there stands bare (the
/// client's `props::winter_bare`), so the snow holds pines and leafless trees
/// and nothing in leaf. **(knob)**
pub const SNOW_BROADLEAF_SHARE: f32 = 0.8;

/// How much of the Snow row's trees still stand where the ground is over the
/// treeline: a few stunted pines on a cap, thinner than the bare granite
/// band below it, where the row's whole weight put a taiga on the summits.
/// Full below [`TREELINE_H`], this share from [`SNOW_FLOOR_H`] up, so the
/// arctic's own hills carry a treeline too. **(knob)**
pub const SNOW_ALPINE_TREE_KEEP: f32 = 0.2;

/// Base wavelength of the snow's stand field ([`snow_stand`]), metres⁻¹:
/// a birch stand is a patch a hundred metres or so across, finer than the
/// species paint (`SPECIES_FREQ`, 1/620) so a broadleaf region of the snow
/// is pines with stands in it, not a birch wood with pines between.
/// **(knob)**
const SNOW_STAND_FREQ: f32 = 1.0 / 160.0;
const SNOW_STAND_OCTAVES: u32 = 2;
const CH_SNOW_STAND: u32 = 248; // +octave index, 2 octaves

/// Where the stand field ([`snow_stand`]'s fBm, stretched like
/// [`species_share`]) starts a stand and where it is a stand's heart: the
/// field's upper reach only, so a stand is a patch with pine all round it
/// rather than a gradient across the snow. **(knob)**
const SNOW_STAND_BAND: (f32, f32) = (0.5, 0.9);

/// How much of a birch stand a point in the snow is, 0..1: 0 over most of
/// the snow, 1 at a stand's heart. A tree in [`Biome::Snow`] is a broadleaf
/// with probability `snow_stand × SNOW_BROADLEAF_SHARE`, whatever the
/// species paint says: the snow's birch comes in stands of its own size.
/// Published because `tests/forest.rs` counts the stands.
pub fn snow_stand(seed: u64, x: f32, z: f32) -> f32 {
    snow_stand_in(&mut Direct, seed, x, z)
}

fn snow_stand_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> f32 {
    let n = fbm(
        c,
        seed,
        CH_SNOW_STAND,
        x,
        z,
        SNOW_STAND_FREQ,
        SNOW_STAND_OCTAVES,
    );
    ramp(
        SNOW_STAND_BAND.0,
        SNOW_STAND_BAND.1,
        n * SPECIES_GAIN * 0.5 + 0.5,
    )
}

/// The desert's tree: a palm. Not painted — every tree standing in
/// [`Biome::Desert`] is one, so the arid north reads as the reference game's
/// does, palms over sand.
pub const PALM_SPECIES: u8 = PAINTED_SPECIES;

const _: () = {
    // The painted draw is a `bool` against `species_share`, which can only
    // produce 0 or 1. Raising this constant without changing that draw would
    // declare species the client's pools do not get — silently, since
    // `species % pool` still indexes. Make it a compile error instead.
    assert!(PAINTED_SPECIES == 2);
    assert!(SLOT_SPECIES == 3);
};

pub const OCCUPANT_KINDS: usize = 7;

/// Where the tree and the bush sit in a weight row. **Named, not typed at the
/// use site**, because the treeline transfer below moves weight from one index
/// to another and a swapped pair there is `CLAUDE.md`'s positional-payload
/// trap with no gate in front of it: the row would still sum, every
/// saturation bound would still hold, and forests would grow bushes at their
/// core and trees at their edge. `tests/forest.rs` re-derives both from the
/// shipped table rather than trusting these.
pub const ROW_TREE: usize = 0;
/// The bush column. A cell that draws it grows a PLANT, and which one is a
/// second roll ([`plant_of`]), so the column's weight is how much scrub
/// stands somewhere and [`PLANT_SHARES`] is what that scrub is.
pub const ROW_BUSH: usize = 4;

/// What the bush column grows, per biome: `[berry bush, hemp]` per mille of
/// the column's draws, and the remainder is a [`Occupant::Shrub`] — scenery.
/// **(knob)**
///
/// Most of it is scenery on purpose. In the reference only the berry bush is
/// picked and every other shrub is cover; here every bush used to pay cloth
/// AND berries, so the prompt was on everything green. Hemp is the
/// meadow's plant and the berry bush the forest edge's, which is where the
/// treeline transfer puts most of the column.
pub const PLANT_SHARES: [[u16; 2]; BIOMES] = [
    [60, 95],   // Beach
    [100, 160], // Meadow
    [140, 70],  // Forest
    [40, 20],   // Highland
    [0, 30],    // Desert — no berries; the rest is cactus and dry scrub
    [0, 0],     // Fel — nothing grows that pays; charred scrub only
    [0, 0],     // Snow — frozen scrub only
];

const _: () = {
    let mut b = 0;
    while b < PLANT_SHARES.len() {
        assert!(PLANT_SHARES[b][0] + PLANT_SHARES[b][1] <= 1000);
        b += 1;
    }
};

/// Share of the scenery shrubs by a lake ([`fresh_water_near`]) that grow as
/// wild corn, per mille. **(knob)**
///
/// Most of the island's lakes are small, and the ground within a few metres
/// of one is under [`BEACH_MAX_H`], so a lake's shore is Beach and its
/// meadow starts 25–30 m back: eight seeds hold 19–54 shrubs in reach of
/// fresh water on a whole island, 11–30 of them a crop at these shares. So the share is high where it applies —
/// three in five of those shrubs are a crop — and the 3 : 2 corn to
/// pumpkin split is the design's.
pub const WILD_CORN_PERMILLE: u16 = 360;
/// And as a wild pumpkin, per mille, past the corn's share. **(knob)**
pub const WILD_PUMPKIN_PERMILLE: u16 = 240;
/// How far from a wild crop the fresh water it needs may be, metres: the
/// outer ring of [`fresh_water_near`]'s taps; the inner is at half. **(knob)**
pub const WILD_WATER_REACH_M: f32 = 24.0;

/// Whether fresh water stands near (`x`, `z`): a tap under `SEA_LEVEL`
/// whose water is a lake's (`open < 0.5`, the test `survival::water_in_reach`
/// drinks fresh by), on eight bearings at half [`WILD_WATER_REACH_M`] and
/// at it. Up to sixteen height taps, so only a shrub that already rolled a
/// wild crop asks, and the first wet tap answers.
fn fresh_water_near<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> bool {
    for r in [WILD_WATER_REACH_M * 0.5, WILD_WATER_REACH_M] {
        let d = r * core::f32::consts::FRAC_1_SQRT_2;
        for (dx, dz) in [
            (r, 0.0),
            (-r, 0.0),
            (0.0, r),
            (0.0, -r),
            (d, d),
            (-d, d),
            (d, -d),
            (-d, -d),
        ] {
            let (h, open) = open_of(height_parts_in(c, seed, x + dx, z + dz));
            if h < SEA_LEVEL && open < 0.5 {
                return true;
            }
        }
    }
    false
}

/// Which plant a cell that drew the bush column grows: its own hash channel,
/// so the roll that put a plant there and the roll that says which plant are
/// independent, and every cell that held a bush still holds a plant.
///
/// A Beach, Meadow or Forest shrub at (`x`, `z`) with a lake's fresh water
/// in reach ([`fresh_water_near`]) may grow as wild corn or a wild pumpkin
/// instead: the same hash's high bits, an independent roll, taken only on
/// the scenery remainder, so no berry bush, hemp or pickup moves for it.
/// Since a lake's shore is Beach and its meadow starts past the reach,
/// they grow on lake shores; the sea's water is open and never counts, so
/// a sea beach grows one only where a lake lies within reach of it too
/// (`tests/wild_crops.rs` pins the census).
pub fn plant_of(seed: u64, cell_x: i32, cell_z: i32, x: f32, z: f32, b: Biome) -> Occupant {
    plant_in(&mut Direct, seed, cell_x, cell_z, x, z, b)
}

fn plant_in<C: Corners>(
    c: &mut C,
    seed: u64,
    cell_x: i32,
    cell_z: i32,
    x: f32,
    z: f32,
    b: Biome,
) -> Occupant {
    let h = cell_hash(seed, cell_x, cell_z, CH_PLANT);
    let r = (h % 1000) as u16;
    let [berry, hemp] = PLANT_SHARES[b as usize];
    let pickup = PICKUP_SHARES[b as usize];
    if r < berry {
        Occupant::BerryBush
    } else if r < berry + hemp {
        Occupant::Hemp
    } else if r < berry + hemp + pickup {
        // Which pickup: the same hash's high bits, an independent roll.
        let k = ((h >> 32) % 100) as u8;
        let w = PICKUP_KINDS[b as usize];
        let mut acc = 0u8;
        let mut i = 0;
        while i < w.len() {
            acc += w[i];
            if k < acc {
                break;
            }
            i += 1;
        }
        [
            Occupant::StonePile,
            Occupant::WoodPile,
            Occupant::MetalPile,
            Occupant::SulfurPile,
            Occupant::MushroomPatch,
        ][i.min(4)]
    } else if matches!(b, Biome::Beach | Biome::Meadow | Biome::Forest) {
        let w = ((h >> 48) % 1000) as u16;
        if w < WILD_CORN_PERMILLE + WILD_PUMPKIN_PERMILLE && fresh_water_near(c, seed, x, z) {
            if w < WILD_CORN_PERMILLE {
                Occupant::WildCorn
            } else {
                Occupant::WildPumpkin
            }
        } else {
            Occupant::Shrub
        }
    } else {
        Occupant::Shrub
    }
}

/// How much of the bush column is a ground pickup, per biome, per mille of
/// the column's draws (taken out of what was scenery). **(knob)**
///
/// Lowered with the bush column's rise (2026-10-14), with the plant shares
/// above, so the pickables grow by about a quarter and the rest of the rise
/// is scenery scrub.
pub const PICKUP_SHARES: [u16; BIOMES] = [75, 60, 75, 50, 140, 120, 90];

/// Which pickup, per biome, percent: `[stone, wood, metal, sulfur,
/// mushrooms]`. Driftwood and stone on the beach, mushrooms under the trees,
/// ore up high.
pub const PICKUP_KINDS: [[u8; 5]; BIOMES] = [
    [50, 30, 10, 10, 0],  // Beach
    [35, 25, 20, 10, 10], // Meadow
    [20, 35, 10, 0, 35],  // Forest
    [40, 0, 30, 30, 0],   // Highland
    [45, 10, 25, 20, 0],  // Desert — loose ore in the sand, little wood
    [40, 10, 20, 30, 0],  // Fel — stone and sulfur in the ash, charred wood
    [40, 10, 40, 10, 0],  // Snow — stone and metal out of the frost, deadfall
];

const _: () = {
    let mut b = 0;
    while b < BIOMES {
        assert!(PLANT_SHARES[b][0] + PLANT_SHARES[b][1] + PICKUP_SHARES[b] <= 1000);
        let w = PICKUP_KINDS[b];
        assert!(w[0] as u16 + w[1] as u16 + w[2] as u16 + w[3] as u16 + w[4] as u16 == 100);
        b += 1;
    }
};

/// A saguaro's trunk at scale 1, metres: the drawn model's
/// (`props::CACTUS_GLB`), 0.25–0.28 m off its axis. And its top: the
/// model's crown.
pub const CACTUS_R_M: f32 = 0.27;
pub const CACTUS_TOP_M: f32 = 3.6;

/// The saguaro's two arms beside its trunk, on `SHELTER_BOXES`' terms, in
/// the model's own frame (`props::CACTUS_GLB`, arms along local X): solid,
/// so a body is stopped by the arm it sees and not only by the trunk. Both
/// start above a crouch, so a crouched body passes under them.
pub const SAGUARO_ARM_BOXES: [[f32; 6]; 2] = [
    [-0.49, 1.85, 0.0, 0.44, 1.3, 0.34], // left arm, from 1.2 m
    [0.45, 2.35, 0.0, 0.52, 1.3, 0.34],  // right arm, from 1.7 m
];
/// Bounding radius of the saguaro, arms and all: the broad phase.
pub const SAGUARO_R_M: f32 = 0.7301;

/// The desert's other cactus: a ribbed ball (`props::CACTUS_GLB`'s second
/// model) about hip high. Painted species 1 of a cactus slot.
pub const BALL_CACTUS_SPECIES: u8 = 1;
pub const BALL_CACTUS_R_M: f32 = 0.5044;
pub const BALL_CACTUS_TOP_M: f32 = 0.96;

/// How high a palm blocks, metres: its drawn height (the client's
/// `tree::PALM_H`), the reference game's palms rather than the pine's 42 m.
pub const PALM_TOP_M: f32 = 12.0;

/// [`occupant_volume`] for this slot: a ball cactus is its own, and a palm
/// is shorter than the other trees.
pub const fn slot_volume(slot: &Slot) -> (f32, f32) {
    match slot.occupant {
        Occupant::Cactus if slot.species == BALL_CACTUS_SPECIES => {
            (BALL_CACTUS_R_M, BALL_CACTUS_TOP_M)
        }
        Occupant::Tree if slot.species == PALM_SPECIES => {
            (OCCUPANT_R_M[Occupant::Tree as usize], PALM_TOP_M)
        }
        o => occupant_volume(o),
    }
}

/// A cactus slot's round column: the saguaro's trunk without its arms, or
/// the ball. What a swing aims at and a mark lands on.
pub const fn cactus_column(slot: &Slot) -> (f32, f32) {
    if slot.species == BALL_CACTUS_SPECIES {
        (BALL_CACTUS_R_M, BALL_CACTUS_TOP_M)
    } else {
        (CACTUS_R_M, CACTUS_TOP_M)
    }
}

/// Share of the desert's shrubs that stand as a cactus, per mille. **(knob)**
/// The rest is dry scrub. Rust's arid biome is thick with them.
pub const CACTUS_PERMILLE: u16 = 380;

/// Whether the desert shrub in cell (`cell_x`, `cell_z`) is a cactus: its own
/// hash channel, so the roll that grew a shrub there and this one are
/// independent. Only [`scatter`] asks, and only of a desert shrub.
pub fn cactus_at(seed: u64, cell_x: i32, cell_z: i32) -> bool {
    (cell_hash(seed, cell_x, cell_z, CH_CACTUS) % 1000) < u64::from(CACTUS_PERMILLE)
}

/// Per-biome scatter weights in per-mille of a cell draw, order
/// [Tree, Stone, Metal, Sulfur, Bush, Rock, Barrel]; remainder is None.
/// Data-shaped on purpose: the content pass (M1) feeds this from
/// `content/*.toml`; until then the alpha default below is the documented
/// default (DECISIONS.md §open) and the golden pins it.
///
/// **A row is the biome's MEAN density, and the grove field moves it
/// around** (`clump`, TERRAIN.md §1 stage 9). The field peaks at
/// `CLUMP_NORM` = 2.7× the mean, so a row that draws against it whole can
/// total at most `1000 / 2.7` = 370‰ before a grove cell asks for more than
/// the roll can give and the row's tail entries stop being reachable
/// (`tests/scatter.rs::test_no_biome_row_saturates`). That rail is what
/// held the Forest at 260‰ trees — ~39 stems/ha, parkland — from the field's
/// landing to 2026-09-14. [`Self::clump_cap`] is the way past it.
#[derive(Clone, Copy)]
pub struct ScatterTable {
    pub weights: [[u16; OCCUPANT_KINDS]; BIOMES],
    /// Per biome, the ceiling the grove field is held to before it scales
    /// this biome's row — the field's own units, where the island mean is
    /// 1.0. `f32::INFINITY` is no ceiling: the biome draws against the field
    /// exactly as `clump` returns it, bit for bit.
    ///
    /// **Why a cap and not a gentler field.** The rail above is set by the
    /// field's PEAK, and a forest wants its row near the roll's whole range:
    /// a stand at the ceiling of the 8 m grid on most of its ground, with
    /// real clearings between. Compressing the field's swing toward 1
    /// buys the peak down but takes the clearings with it — at a third of
    /// the swing a "clearing" still carries two thirds of the mean, which
    /// is a thinner forest and not an opening. A cap keeps the low tail
    /// whole and flattens only the top, so a forest is dense stands with
    /// bald ground between them, which is the shape the reference's own
    /// forest reads as (`reference/FORESTS.md` §3).
    pub clump_cap: [f32; BIOMES],
    /// Per biome, the reciprocal of the island mean of `min(clump, cap)` —
    /// so a capped field still redistributes this biome's density without
    /// spending it, exactly as `CLUMP_NORM` does for the whole field. `1.0`
    /// where the cap is infinite (the mean of the field itself is 1.0 by
    /// `CLUMP_NORM`'s construction). **Measured, never chosen**, and
    /// `tests/scatter.rs::test_clump_cap_normalizer_holds` re-derives it
    /// the way `test_clump_normalizer_holds` re-derives `CLUMP_NORM`.
    pub clump_cap_norm: [f32; BIOMES],
}

impl ScatterTable {
    pub const fn alpha_default() -> Self {
        Self {
            weights: [
                // Beach: barrels wash up, little else (TERRAIN.md §1) —
                // **re-priced for a beach that exists** (world structure v1).
                // The shore terrace took this biome from 1.1% of land to
                // 4.9%, and a row priced for a 419-cell fringe drew 626
                // barrels over 1,873 cells where it had drawn 226. The rate
                // comes down so the COUNT stays near what the economy was
                // balanced at (`CONTENT.md` §4, `ci/haven_prize.mjs`), and
                // what a wide beach reads as is open sand: the row totals
                // 145‰ against 300, so most of it is the ground itself with
                // the clutter population's grit on it (ART.md rule 4), not a
                // yard sale at the waterline.
                //
                // **No `Rock` column anywhere since 2026-10-14**: the 2.2 m
                // scatter stone read as an ore node (operator: "the random
                // rocks we cant mine need to be WAY WAY bigger. so no
                // confusion"), and the lone boulders in `boulder.rs` (4–8 m,
                // box collision) took its place.
                [0, 0, 0, 0, 70, 0, 70],
                // Meadow: buildable, sparse trees, scrub between them.
                [85, 18, 0, 0, 180, 0, 0],
                // Forest: wood, cover — and since 2026-09-14 a forest rather
                // than a parkland. **The row totals 784‰ against a field the
                // cap below holds to `FOREST_CLUMP_CAP × FOREST_CLUMP_NORM`,
                // and the product stays under 1000** — the const block after
                // this table holds the arithmetic, so a row that would
                // saturate does not compile.
                //
                // ⚠ **The bush weight still cannot carry the understory.**
                // The rail that refused it on 2026-09-09 (a row capped at
                // `1000 / max(clump)` = 370‰) is the same rail the tree
                // weight was held under, and the cap moved it for every
                // entry alike; the tree took the room, on purpose, because a
                // canopy is what the operator's frame was missing and the
                // understory already lives where there is no ceiling at all
                // (`Clutter::Brush`, a fixed-count population;
                // `reference/FORESTS.md` §9.1). The bush is a harvestable
                // slot (berries, cloth) and keeps a presence here so a forest
                // still pays cloth; the meadow is where it is thick.
                [720, 14, 0, 0, 50, 0, 0],
                // Highland: the ore, the exposure.
                [24, 75, 60, 45, 50, 0, 0],
                // Desert: open sand. A palm now and then, cactus and dry
                // scrub in the bush column, sandstone boulders, and ore —
                // the reason to cross it, as in Rust's arid biome. The ore
                // budget scales metal and sulfur island-wide, so this row
                // moves where ore stands, not how much an island has.
                [26, 33, 6, 6, 130, 0, 0],
                // The Verdigris: ash and dead wood. Sparse snags (the client
                // draws a tree here charred and bare), charred scrub, stone,
                // and ore leaning to sulfur — fire's mineral. Kept low for
                // the desert's reason: the budget rescales ore island-wide,
                // and a heavy row here starves the highland's.
                [30, 22, 6, 10, 70, 0, 0],
                // The snow: Rust's arctic is its metal biome, so the ore
                // leans to metal. The ore is light, for the desert's reason
                // and more so: the arctic is a band of the island, and the
                // budget can only take ore down to half (`ORE_PM_MIN`), so a
                // heavy ore column here would outvote it. The trees and the
                // scrub are a sparse taiga's, about the meadow's trees per
                // hectare (13 on the shipped seed, from 3.7, which was the
                // emptiest ground on the island) and the frozen scrub
                // between them (9, from 2.8). Neither carries ore. Over the
                // treeline the trees thin to `SNOW_ALPINE_TREE_KEEP` of this
                // (`blend_rows`): the caps are not a taiga.
                [90, 40, 18, 6, 70, 0, 0],
            ],
            clump_cap: [
                f32::INFINITY,
                f32::INFINITY,
                FOREST_CLUMP_CAP,
                f32::INFINITY,
                f32::INFINITY,
                f32::INFINITY,
                f32::INFINITY,
            ],
            clump_cap_norm: [1.0, 1.0, FOREST_CLUMP_NORM, 1.0, 1.0, 1.0, 1.0],
        }
    }
}

/// Where the Forest biome's grove field is held, in the field's own units
/// (island mean 1.0, peak `CLUMP_NORM` = 2.7). **(knob)**, DECISIONS.md
/// §open "forest density v1".
///
/// **The field's own mean, so that every above-average cell is a stand.**
/// Under the cap, a cell whose field reads at or above it draws the row at
/// its scaled ceiling — the densest stand the 8 m grid can hold — and every
/// cell below keeps the field's own gradient down to the clearing floor.
/// Measured on the four gate seeds (`examples/clump_cap.rs`): at 0.8 the
/// field is at or above the cap on **56%** of cells, its mean under the cap
/// is 0.6455, and the rail admits an 807‰ row. Lowered from 1.0 on
/// 2026-10-14 ("would be nice if forest where a bit denser"): more of the
/// forest stands at the ceiling and the clearings keep their floor.
pub const FOREST_CLUMP_CAP: f32 = 0.8;

/// Reciprocal of the island mean of `min(clump, FOREST_CLUMP_CAP)`, measured
/// on the 65,536-cell 8 m grid over the four gate seeds — the same
/// derivation, tolerance and gate as `CLUMP_NORM`, one level down. A
/// measurement, not a knob: move [`FOREST_CLUMP_CAP`] and this is re-read
/// from `examples/clump_cap.rs`, never re-typed from memory;
/// `tests/scatter.rs::test_clump_cap_normalizer_holds` fails if the two
/// disagree by more than the field's own seed-to-seed wobble.
///
/// Measured: `min(clump, 0.8)` means 0.6455 over the four seeds together
/// (`test_clump_cap_normalizer_holds` prints them per seed), and 1.5493 is
/// its reciprocal.
pub const FOREST_CLUMP_NORM: f32 = 1.5493;

const _: () = {
    // The saturation rail as arithmetic on the shipped table, so a Forest
    // row that would leave its tail entries unreachable in a grove does not
    // compile. `tests/scatter.rs::test_no_biome_row_saturates` holds the
    // same bound from the FIELD's measured peak rather than the constant
    // — this is the half that runs at `cargo check`.
    let t = ScatterTable::alpha_default();
    let row = t.weights[Biome::Forest as usize];
    let total = (row[0] + row[1] + row[2] + row[3] + row[4] + row[5] + row[6]) as f32;
    assert!(total * FOREST_CLUMP_CAP * FOREST_CLUMP_NORM < 1000.0);
    // And the cap is a cap: at or under the field's own peak.
    assert!(FOREST_CLUMP_CAP <= CLUMP_NORM);
    assert!(FOREST_CLUMP_NORM >= 1.0);
};

// ── The ore budget ─────────────────────────────────────────────────────────
//
// Metal and sulfur come from the Highland and Desert rows, so an island's ore is
// its rock area times that row — and the interior ranges made rock area a
// property of the seed: summed over the four probe islands the ranges moved
// ore 3–5%, but island by island −26% to +56%, and raiding is priced in
// sulfur. So each island scales the row to a budget instead: `haven` measures
// the draw's expectation once (`ore_budget`) and every `scatter` applies the
// scale (`ore_budgeted`). What is left between islands is the draw's own
// noise, a count of independent cells (±√n).

/// Metal and sulfur nodes an island is drawn toward, `[metal, sulfur]`.
/// **(knob)** The four probe islands' mean with the ranges in (657 and 473
/// over four), rounded; 4:3 is the Highland row's own ratio, so one scale
/// would nearly serve both and two keep sulfur exact.
pub const ORE_TARGET: [f32; 2] = [560.0, 400.0];

/// The scale's bounds, per mille. The ceiling is the saturation rail: the
/// Highland row with its ore at the ceiling, times the grove field's peak,
/// must stay under the 1000 a roll can give (the const block below), so an
/// island with little rock falls short of the budget rather than starving
/// the row's tail. The floor keeps a rock-heavy island's ore a draw.
pub const ORE_PM_MIN: u16 = 500;
pub const ORE_PM_MAX: u16 = 1750;

/// The row as authored — what an inert fixture's `Haven` carries.
pub const ORE_PM_UNIT: [u16; 2] = [1000, 1000];

/// The budget samples every second cell each way: 16,384 of the 65,536,
/// which lands within ~1% of the full expectation on the twelve seeds it
/// was measured on (every fourth cell: 7%). About 20 ms, once per island.
/// Every third since the 4,096 m island (29,000 of 262,144): every second
/// was four times the taps for a budget that does not need them.
const ORE_SAMPLE_STRIDE: i32 = 3;

const _: () = {
    let mut b = 0;
    while b < BIOMES {
        if b != Biome::Forest as usize {
            let row = ScatterTable::alpha_default().weights[b];
            let rest = (row[0] + row[1] + row[4] + row[5] + row[6]) as f32;
            let ore = (row[2] + row[3]) as f32 * (ORE_PM_MAX as f32 / 1000.0);
            assert!((rest + ore) * CLUMP_NORM < 1000.0);
        }
        b += 1;
    }
    assert!(ORE_PM_MIN <= 1000 && ORE_PM_MAX >= 1000);
};

/// A drawn row with the island's ore budget applied: the metal and sulfur
/// weights scaled by `haven.ore_pm`, rounded to the per mille. Every other
/// entry is untouched, so the roll's walk moves only past the ore.
///
/// Published so the gates can hold the row the draw actually rolls against.
pub fn ore_budgeted(mut row: [u16; OCCUPANT_KINDS], haven: &Haven) -> [u16; OCCUPANT_KINDS] {
    for (k, pm) in haven.ore_pm.iter().enumerate() {
        let w = &mut row[2 + k];
        *w = ((u32::from(*w) * u32::from(*pm) + 500) / 1000) as u16;
    }
    row
}

/// The island's ore scales: the draw's expected metal and sulfur counts,
/// measured on every `ORE_SAMPLE_STRIDE`th cell, against [`ORE_TARGET`].
///
/// The expectation is the draw's own: the same `ground`, `ground_slope`,
/// `moisture` and `clump` a cell rolls against, the same water and cliff
/// vetoes, the authored table. Taken at cell centres and without the road
/// and site vetoes, which touch almost no Highland ground; `tests/scatter.rs`
/// counts the islands whole and holds the result.
fn ore_budget(seed: u64, haven: &Haven) -> [u16; 2] {
    let table = ScatterTable::alpha_default();
    let mut lat = Lattice::new();
    let mut sum = [0u32; 2];
    let mut cz = ORE_SAMPLE_STRIDE / 2;
    while cz < CELLS_PER_SIDE {
        let z = cz as f32 * CELL_SIZE + CELL_SIZE * 0.5;
        let mut cx = ORE_SAMPLE_STRIDE / 2;
        while cx < CELLS_PER_SIDE {
            let x = cx as f32 * CELL_SIZE + CELL_SIZE * 0.5;
            cx += ORE_SAMPLE_STRIDE;
            let hy = ground_in(&mut lat, seed, haven, x, z);
            if hy < LAND_MIN_H {
                continue;
            }
            let sl = ground_slope_in(&mut lat, seed, haven, x, z);
            if sl > CLIFF_SLOPE_RATIO {
                continue;
            }
            let row = scatter_draw_row(
                &table,
                hy,
                moisture_in(&mut lat, seed, x, z),
                sl,
                fel_in(&mut lat, seed, x, z),
                cold_in(&mut lat, seed, x, z, hy),
                clump_in(&mut lat, seed, x, z),
            );
            sum[0] += u32::from(row[2]);
            sum[1] += u32::from(row[3]);
        }
        cz += ORE_SAMPLE_STRIDE;
    }
    let cells = (ORE_SAMPLE_STRIDE * ORE_SAMPLE_STRIDE) as f32;
    let mut pm = ORE_PM_UNIT;
    for (k, out) in pm.iter_mut().enumerate() {
        let expect = sum[k] as f32 * cells * (1.0 / 1000.0);
        let want = if expect > 0.0 {
            ORE_TARGET[k] / expect * 1000.0
        } else {
            f32::MAX
        };
        *out = floor_i32(want.clamp(ORE_PM_MIN as f32, ORE_PM_MAX as f32) + 0.5) as u16;
    }
    pm
}

/// A resolved scatter slot: potential, not state (TERRAIN.md §2). The
/// server owns harvested/standing bits elsewhere; this is the backdrop.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    pub occupant: Occupant,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: u8,
    /// Visual scale: a tree's size class, small [0.6, 0.78] or large
    /// [0.95, 1.1] ([`slot_scale`]); anything else in [0.9, 1.1].
    pub scale: f32,
    /// Which species this slot is, in `0..SLOT_SPECIES` — a tree's kind of
    /// tree, a rock's kind of rock. **Drawn from the cell hash against
    /// [`species_share`]**, so it is spatially painted rather than white
    /// noise, and it is a sim fact rather than a client one: see the block
    /// above `SPECIES_FREQ` for why that distinction is the whole feature.
    ///
    /// The client mirrors it for free — it already resolves `scatter` per
    /// chunk — so this costs no wire and no snapshot.
    pub species: u8,
}

/// One hash draw decides a cell's occupant, offset, yaw, scale
/// (TERRAIN.md §1 stage 9). Slope, water, road and haven veto — except on
/// the pad's own `HAVEN_CRATES` + 1 authored cells (the container ring and
/// the shelter at its center), where the pad PRODUCES a slot instead of
/// clearing one, at a position no draw contributed to.
///
/// The haven arrives as a parameter rather than being resolved here on
/// purpose: `haven` costs ~1,000 `height` taps and `scatter` is called
/// 65,536 times for one island. Callers resolve it once and hold it —
/// `World` at init, the bridge per chunk batch.
pub fn scatter(seed: u64, table: &ScatterTable, haven: &Haven, cell_x: i32, cell_z: i32) -> Slot {
    scatter_in(&mut Direct, seed, table, haven, cell_x, cell_z)
}

/// [`scatter`] against a caller-owned [`Lattice`]. One cell is a `ground`
/// tap, a four-tap `ground_slope` fan, a `moisture` and a `clump` — all
/// within 2 m, so the memo answers nearly every corner after the first.
pub fn scatter_memo(
    lat: &mut Lattice,
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    cell_x: i32,
    cell_z: i32,
) -> Slot {
    scatter_in(lat, seed, table, haven, cell_x, cell_z)
}

fn scatter_in<C: Corners>(
    c: &mut C,
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    cell_x: i32,
    cell_z: i32,
) -> Slot {
    // An empty cell and every AUTHORED slot read species 0. A pad crate, a
    // waystation canopy and the shelter are one structure each — there is no
    // second kind of them to paint — so the field is not consulted and the
    // byte is the only value it can be. Drawn slots take the field below.
    let none = Slot {
        occupant: Occupant::None,
        x: 0.0,
        y: 0.0,
        z: 0.0,
        yaw: 0,
        scale: 1.0,
        species: 0,
    };
    if !(0..CELLS_PER_SIDE).contains(&cell_x) || !(0..CELLS_PER_SIDE).contains(&cell_z) {
        return none;
    }

    // The pad's own occupants, ahead of every other rule including the hash.
    // A crate is placed because the pad is there, not because a cell rolled
    // one, so nothing below may veto it and nothing below may move it: its
    // position is the anchor's, not the cell's jitter.
    //
    // Broad phase first — five anchor tests would otherwise run on all
    // 65,536 cells. The pad's own cell plus two in each direction covers the
    // ring by the const assert on `HAVEN_CRATE_R_M`; the world is positive
    // in both axes here (the ring bracket is 600..1000 m from a center at
    // half of `ISLAND_SIZE`), so the truncating cast is a floor.
    let hcx = (haven.x * (1.0 / CELL_SIZE)) as i32;
    let hcz = (haven.z * (1.0 / CELL_SIZE)) as i32;
    if (cell_x - hcx).abs() <= 2 && (cell_z - hcz).abs() <= 2 {
        // The shelter ahead of the containers, so that if the two ever did
        // want the same cell the loss would be a CONTAINER — which
        // `tests/haven.rs` counts islandwide and would fail loudly on —
        // rather than the structure, which nothing counts. The failure a
        // one-slot-per-cell rule can actually have is a silent drop, so the
        // ordering picks which drop is audible. `haven_ring_phase` is what
        // stops it happening at all.
        let (sx, sz, syaw) = haven_shelter(haven);
        if (sx * (1.0 / CELL_SIZE)) as i32 == cell_x && (sz * (1.0 / CELL_SIZE)) as i32 == cell_z {
            return Slot {
                occupant: Occupant::HavenShelter,
                x: sx,
                y: ground_in(c, seed, haven, sx, sz),
                z: sz,
                yaw: syaw,
                scale: 1.0,
                species: 0,
            };
        }
        let mut k = 0i32;
        while k < HAVEN_CRATES {
            let (ax, az, yaw) = haven_crate(haven, k);
            k += 1;
            if (ax * (1.0 / CELL_SIZE)) as i32 != cell_x
                || (az * (1.0 / CELL_SIZE)) as i32 != cell_z
            {
                continue;
            }
            // First anchor wins, so a ring that ever put two in one cell
            // would drop the second rather than fight over it — which is
            // exactly what `tests/haven.rs` counts, because a silent drop
            // is the failure this arrangement can actually have.
            return Slot {
                occupant: Occupant::CrateSlot,
                x: ax,
                y: ground_in(c, seed, haven, ax, az),
                z: az,
                yaw,
                // Authored, not drawn: a monument's containers are placed,
                // and a size wobble would read as scatter.
                scale: 1.0,
                species: 0,
            };
        }
    }

    // The lesser tier's own anchors, on the same terms and after the pad's:
    // authored, unvetoable, and first-anchor-wins. Ordered second so that if
    // two zones could ever want one cell the loss would be a WAYSTATION
    // crate, which `tests/waystation.rs` counts islandwide — the ordering
    // picks which drop is audible, exactly as the shelter/container ordering
    // above does. `WAYSTATION_MIN_SEP_M` is what stops it happening at all.
    //
    // The broad phase is ±1 cell, not the pad's ±2, because the const block
    // holds `WAYSTATION_CRATE_R_M < CELL_SIZE`: a displacement under one cell
    // moves a floor-divided index by at most one, whatever the site's
    // alignment inside its own cell. That is a proof, not a margin.
    for ws in haven.minor.iter() {
        if !ws.live || ws.kind == SiteKind::Inland {
            continue;
        }
        let wcx = (ws.x * (1.0 / CELL_SIZE)) as i32;
        let wcz = (ws.z * (1.0 / CELL_SIZE)) as i32;
        if (cell_x - wcx).abs() > 1 || (cell_z - wcz).abs() > 1 {
            continue;
        }
        // The canopy ahead of the containers, the pad's ordering exactly and
        // for the pad's reason: a cell holds one occupant, so if the two ever
        // wanted the same one the loss has to fall on the thing a test
        // COUNTS. `tests/waystation.rs` counts caches islandwide and would
        // fail loudly; nothing counts a missing structure. The ordering picks
        // which drop is audible, and `waystation_canopy_bearing` — which
        // refuses a gap whose cell a container already holds — is what stops
        // it happening at all.
        let (kx, kz, kyaw) = waystation_canopy(ws);
        if (kx * (1.0 / CELL_SIZE)) as i32 == cell_x && (kz * (1.0 / CELL_SIZE)) as i32 == cell_z {
            return Slot {
                occupant: Occupant::WaystationCanopy,
                x: kx,
                y: ground_in(c, seed, haven, kx, kz),
                z: kz,
                yaw: kyaw,
                // Authored, not drawn — a structure is built, and a size
                // wobble on one would read as scatter.
                scale: 1.0,
                species: 0,
            };
        }
        // Coastal container counts come from the tier. The separate inland
        // depot was excluded from this scatter-archetype path above.
        let mut k = 0i32;
        while k < site_crates(ws.kind) {
            let (ax, az, yaw) = waystation_crate(ws, k);
            k += 1;
            if (ax * (1.0 / CELL_SIZE)) as i32 != cell_x
                || (az * (1.0 / CELL_SIZE)) as i32 != cell_z
            {
                continue;
            }
            return Slot {
                // `CacheSlot`, not the pad's `CrateSlot`: the tier below has
                // to pay less, and the container's kind is the only thing a
                // loot table is selected by. Same authored terms as the pad's
                // — unvetoable, first-anchor-wins, no scale wobble.
                occupant: Occupant::CacheSlot,
                x: ax,
                y: ground_in(c, seed, haven, ax, az),
                z: az,
                yaw,
                scale: 1.0,
                species: 0,
            };
        }
    }

    // The town's sealed vault (`town::VAULT`), outside its walls: authored
    // and unvetoable like the pad's crates, seated on the carved floor.
    if crate::town::covers(
        &haven.town,
        cell_x as f32 * CELL_SIZE + CELL_SIZE * 0.5,
        cell_z as f32 * CELL_SIZE + CELL_SIZE * 0.5,
        0.0,
    ) {
        if let Some((vx, vz, yaw)) = crate::town::vault_world(&haven.town) {
            if (vx * (1.0 / CELL_SIZE)) as i32 == cell_x
                && (vz * (1.0 / CELL_SIZE)) as i32 == cell_z
            {
                return Slot {
                    occupant: Occupant::Vault,
                    x: vx,
                    y: ground_in(c, seed, haven, vx, vz),
                    z: vz,
                    yaw,
                    scale: 1.0,
                    species: 0,
                };
            }
        }
    }

    // The ziggurat's crates (`monument.rs`), seated on their own floors —
    // a room's floor, not the ground under the stone.
    if crate::monument::covers(
        &haven.ziggurat,
        cell_x as f32 * CELL_SIZE + CELL_SIZE * 0.5,
        cell_z as f32 * CELL_SIZE + CELL_SIZE * 0.5,
        0.0,
    ) {
        let mut k = 0usize;
        while let Some((ax, ay, az, yaw, occupant)) =
            crate::monument::crate_world(&haven.ziggurat, k)
        {
            k += 1;
            if (ax * (1.0 / CELL_SIZE)) as i32 != cell_x
                || (az * (1.0 / CELL_SIZE)) as i32 != cell_z
            {
                continue;
            }
            return Slot {
                occupant,
                x: ax,
                y: ay,
                z: az,
                yaw,
                scale: 1.0,
                species: 0,
            };
        }
    }

    // A landmark's crates (`landmark.rs`), seated like a site's: the anchor
    // whose position falls in this cell.
    let cell_mid_x = cell_x as f32 * CELL_SIZE + CELL_SIZE * 0.5;
    let cell_mid_z = cell_z as f32 * CELL_SIZE + CELL_SIZE * 0.5;
    if let Some(m) = crate::landmark::at(&haven.marks, cell_mid_x, cell_mid_z, CELL_SIZE) {
        // The lab's crates under its host first, seated on the lab's floor
        // (`lab::CRATES`; its const block keeps each in a cell of its own).
        if m.lab != 0 {
            let mut k = 0usize;
            while let Some((ax, ay, az, yaw, occupant)) = crate::lab::crate_world(m, k) {
                k += 1;
                if (ax * (1.0 / CELL_SIZE)) as i32 == cell_x
                    && (az * (1.0 / CELL_SIZE)) as i32 == cell_z
                {
                    return Slot {
                        occupant,
                        x: ax,
                        y: ay,
                        z: az,
                        yaw,
                        scale: 1.0,
                        species: 0,
                    };
                }
            }
        }
        let mut k = 0usize;
        while let Some((ax, az, yaw, occupant)) = crate::landmark::anchor(m, k) {
            k += 1;
            if (ax * (1.0 / CELL_SIZE)) as i32 != cell_x
                || (az * (1.0 / CELL_SIZE)) as i32 != cell_z
            {
                continue;
            }
            // Over a lab a host's container stands on the lid, unless one of
            // the lab's may want its cell (`Lab::keeps`): that one went down
            // with the floor it stood on.
            let mut y = None;
            if let Some((_, lab)) = crate::lab::of(m) {
                let a = crate::landmark::anchors(m.kind)[k - 1];
                if !lab.keeps(a.0, a.1) {
                    continue;
                }
                if lab.over_pit(a.0, a.1, 0.0) {
                    y = Some(crate::landmark::ground(&haven.marks, ax, az, m.y, 0.0).max(m.y));
                }
            }
            return Slot {
                occupant,
                x: ax,
                y: match y {
                    Some(y) => y,
                    None => ground_in(c, seed, haven, ax, az),
                },
                z: az,
                yaw,
                scale: 1.0,
                species: 0,
            };
        }
    }

    let h = cell_hash(seed, cell_x, cell_z, CH_SCATTER);

    // Jittered position first: vetoes apply where the thing would stand.
    let jx = ((h >> 16) & 0x3F) as f32 * (6.0 / 63.0) - 3.0;
    let jz = ((h >> 22) & 0x3F) as f32 * (6.0 / 63.0) - 3.0;
    let mut x = cell_x as f32 * CELL_SIZE + 4.0 + jx;
    let mut z = cell_z as f32 * CELL_SIZE + 4.0 + jz;
    // A junk pile's four heart cells stand their slots round its corner
    // instead (roadside junk), so the vetoes below judge where they really
    // stand.
    let junk = junk_block(seed, cell_x, cell_z);
    let pile = if junk {
        junk_pile_slot(seed, haven, cell_x, cell_z, h)
    } else {
        None
    };
    if let Some((px, pz, _, _)) = pile {
        x = px;
        z = pz;
    }

    let hy = ground_in(c, seed, haven, x, z);
    // Split from the slope veto so `sl` can be bound and reused by the mix
    // below without paying `slope`'s four height taps on water cells — the
    // `||` short-circuit did that for free and the binding must not lose it.
    if hy < LAND_MIN_H {
        return none;
    }
    // Carved, to match `hy` above. One expression, one surface: `hy` is the
    // seat AND the veto, and a raw slope beside a carved height is a cell
    // vetoed against one island and seated on another.
    let sl = ground_slope_in(c, seed, haven, x, z);
    if sl > CLIFF_SLOPE_RATIO {
        return none;
    }

    // The pad clears before the road does, because the pad sits ON the road
    // and the shoulder rule below would otherwise line the destination with
    // the same barrels as the route to it (TERRAIN.md §1 stage 8).
    if in_haven(haven, x, z)
        || in_waystation(haven, x, z)
        || crate::town::covers(&haven.town, x, z, 0.0)
        || crate::monument::covers(&haven.ziggurat, x, z, 0.0)
    {
        return none;
    }

    // Nothing grows out of a rock formation (`boulder.rs`). Padded so a
    // trunk or a node does not stand half inside one either.
    if crate::boulder::covers(seed, haven, x, z, 1.5) {
        return none;
    }
    // Nor inside a landmark's walls.
    if crate::landmark::at(&haven.marks, x, z, 2.0).is_some() {
        return none;
    }
    // Nor at the foot of a power pole.
    if crate::poles::blocks(haven, x, z, crate::poles::POLE_CLEAR_M) {
        return none;
    }

    // The coast road (TERRAIN.md §1 stage 7) vetoes ahead of the table: the
    // carriageway stays clear so the loop is walkable, and the shoulder
    // draws barrels off its own bits so the route is worth walking.
    let mut occupant = Occupant::None;
    // Roadside junk faces along the road; everything else keeps its drawn yaw.
    let mut yaw = ((h >> 28) & 0xFF) as u8;
    let band = road_band_in(c, seed, haven, x, z);
    if band == RoadBand::Carriageway {
        return none;
    }
    let roll = ((h >> 44) % 1000) as u16;
    // Bits 54..64, which no other draw here reads.
    let pick = ((h >> 54) % 100) as u16;
    let debris = if junk && pile.is_none() {
        road_near(haven, x, z, JUNK_REACH_M)
    } else {
        None
    };
    if let Some((_, _, o, y)) = pile {
        occupant = o;
        yaw = y;
    } else if debris.is_some() {
        if roll < JUNK_FILL_PERMILLE {
            occupant = debris_pick(pick);
        }
    } else if band == RoadBand::Shoulder {
        // Same draw, two thresholds: the bay concentrates what the open
        // coast gives up, so the loop's total pay is unmoved and its
        // shape is not. The roll is untouched, so which cells change is
        // decided by the coastline, never by a reshuffle.
        let rate = if in_bay_in(c, seed, x, z) {
            ROAD_BAY_BARREL_PERMILLE
        } else {
            ROAD_OPEN_BARREL_PERMILLE
        };
        let oil = rate + ROAD_OIL_BARREL_PERMILLE;
        let sign = oil + ROAD_SIGN_PERMILLE;
        let food = sign + ROAD_FOOD_PERMILLE;
        occupant = if roll < rate {
            Occupant::BarrelSlot
        } else if roll < oil {
            Occupant::OilBarrel
        } else if roll < sign {
            Occupant::RoadSign
        } else if roll < food {
            Occupant::FoodCrate
        } else {
            Occupant::None
        };
        if occupant == Occupant::RoadSign {
            if let Some((_, road_yaw)) = road_near(haven, x, z, ROAD_SHOULDER_HALF_W) {
                yaw = road_yaw.wrapping_add(if (h >> 32) & 1 == 0 { 0 } else { 128 });
            }
        }
    }

    // The Verdigris and the cold at this cell: the row leans toward their
    // own, and a tree in either is no palm. Under the snow's lowest reach and
    // outside the Verdigris' each is one compare.
    let fel = fel_in(c, seed, x, z);
    let cold = cold_in(c, seed, x, z, hy);
    if occupant == Occupant::None {
        // The grove/clearing field scales the whole row, not the tree entry
        // alone: a clearing is a clearing, not a clearing with the rocks
        // left standing in it. It also leaves the mix a biome draws
        // untouched, so the content pass (M1) still owns composition and
        // this owns only how much of it stands where.
        //
        // Deliberately below the road and the pad: a shoulder barrel is the
        // road's own rate (`ROAD_BARREL_PERMILLE`) and a pad crate is
        // authored, and neither is weather. Only the biome draw is.
        //
        // Per biome, not per row: each biome's weights meet the field as
        // that biome keeps it (`ScatterTable::clump_cap`) BEFORE the splat
        // blends them, so a forest cell at the cap and the meadow cell
        // beside it each draw their own ceiling and the band between them
        // is a convex mix of the two — which is what keeps the saturation
        // rail a statement about four pure rows (`scatter_draw_row`).
        let g = clump_in(c, seed, x, z);
        let moist = moisture_in(c, seed, x, z);
        // And the island's ore budget over the row, so an island's metal and
        // sulfur follow `ORE_TARGET` rather than its rock area.
        let row = ore_budgeted(scatter_draw_row(table, hy, moist, sl, fel, cold, g), haven);
        let roll = (h % 1000) as u16;
        let mut acc = 0u16;
        for (i, w) in row.iter().enumerate() {
            acc += *w;
            if roll < acc {
                occupant = match i {
                    0 => Occupant::Tree,
                    1 => Occupant::StoneNode,
                    2 => Occupant::MetalNode,
                    3 => Occupant::SulfurNode,
                    4 => plant_in(c, seed, cell_x, cell_z, x, z, biome(hy, moist, fel, cold)),
                    5 => Occupant::Rock,
                    _ => Occupant::BarrelSlot,
                };
                break;
            }
        }
    }
    if occupant == Occupant::None {
        return none;
    }

    let scale = slot_scale(occupant, ((h >> 36) & 0xFF) as u8);
    // Clearing anchors alone leaves shoulder rocks and trunks protruding
    // into the road. Reserve the actual scaled collision volume, with a
    // cheap segment bounding-box reject before the distance calculation.
    let reach = SIDE_ROAD_HALF_W + occupant_volume(occupant).0 * scale;
    if !clears_side_roads(haven, x, z, reach) {
        return none;
    }
    // A desert shrub stands as a cactus when its own roll says so and its
    // trunk clears the side roads, as any solid occupant's must; one that
    // would stand in a carriageway stays scrub. Decided after the draw, so
    // a cell that held a shrub still holds one, a cactus or not, and no
    // other cell moves.
    let occupant = if occupant == Occupant::Shrub
        && cactus_at(seed, cell_x, cell_z)
        && biome(hy, moisture_in(c, seed, x, z), fel, cold) == Biome::Desert
        && clears_side_roads(
            haven,
            x,
            z,
            SIDE_ROAD_HALF_W + occupant_volume(Occupant::Cactus).0 * scale,
        ) {
        Occupant::Cactus
    } else {
        occupant
    };

    Slot {
        occupant,
        x,
        // Rocks and nodes sit into the hillside (`slope_sink`), the volume
        // with them, so the top a body stands on is the top it sees.
        y: hy - slope_sink(occupant, sl, scale),
        z,
        yaw,
        scale,
        // Bits 20..28 — a byte no other draw in this function reads, so
        // adding species reshuffled nothing: the roll (`h % 1000`), the yaw
        // (28..36), the scale (36..44) and the shoulder's barrel rate
        // (44..54) all take what they always took, and a cell that held a
        // tree still holds that tree at that angle. It is drawn against
        // `species_share` so a region is DOMINATED by one kind rather than
        // painted pure, and the fBm is read here rather than above the veto
        // because three cells in four are empty and owe nothing.
        // A tree in the desert is a palm whatever the painted field says,
        // and one under the snow is a broadleaf only on a stand
        // ([`snow_stand`], [`SNOW_BROADLEAF_SHARE`]): pine country with
        // birch stands in it.
        species: match (occupant == Occupant::Tree)
            .then(|| biome(hy, moisture_in(c, seed, x, z), fel, cold))
        {
            Some(Biome::Desert) => PALM_SPECIES,
            Some(Biome::Snow) => u8::from(
                ((h >> 20) & 0xFF) as f32 * (1.0 / 255.0)
                    < snow_stand_in(c, seed, x, z) * SNOW_BROADLEAF_SHARE,
            ),
            Some(_) | None => u8::from(
                ((h >> 20) & 0xFF) as f32 * (1.0 / 255.0) < species_share_in(c, seed, x, z),
            ),
        },
    }
}

/// Whether a slot at (`x`, `z`) whose solid reach from its centre is `reach`
/// metres stands clear of every live side road's carriageway.
fn clears_side_roads(haven: &Haven, x: f32, z: f32, reach: f32) -> bool {
    // The cheap reject is still the CHORD's box, grown by the widest a node
    // may sit off it. Provable rather than measured — `bend_side_road`'s
    // offset is `amp * bend_taper * bend_unit` with the last two at most 1
    // and `amp <= SIDE_ROAD_BEND_M` — and `side_road.rs`'s
    // `every_node_is_inside_the_chords_box_grown_by_the_bend_ceiling` is what
    // holds the half this line ASSUMES.
    //
    // ⚠ **What catches a box that is too tight is in another file, and the
    // golden is blind to it.** Dropping the `+ SIDE_ROAD_BEND_M` was run as a
    // mutant: `test_terrain_golden` stays GREEN — the props it strands are
    // not in the cells `probe_sites` samples — and the only gate that reddens
    // is `tests/depot.rs`'s
    // `carriageways_clear_real_capsules_over_final_ground_including_both_edges`,
    // which walks a real capsule down the road. So the failure mode is a
    // boulder standing in the carriageway with the determinism gate happy,
    // and that walk is the one thing in the way.
    let box_r = reach + SIDE_ROAD_BEND_M;
    !haven.roads.iter().any(|road| {
        road.live
            && x >= road.px.min(road.rx) - box_r
            && x <= road.px.max(road.rx) + box_r
            && z >= road.pz.min(road.rz) - box_r
            && z <= road.pz.max(road.rz) + box_r
            && road.dist2(x, z).sqrt() <= reach
    })
}

// ── Ground clutter (ART.md rule 4) ─────────────────────────────────────────
//
// `ART.md` §1 calls the near ground "the single largest structural difference
// between our frames and the references", and rule 4 makes it checkable: any
// visible ground patch larger than ~3 m² inside 15 m carries scatter. The 8 m
// scatter grid cannot answer that at any weight — two adjacent cells at full
// occupancy still leave ~60 m² of bare turf between their two props. This is
// the layer BELOW it: tufts, pebbles, twigs and shards on a sub-metre grid,
// with no gameplay meaning and no sim state. Worldgen POTENTIAL, exactly like
// a `Slot` — resolved by whoever draws it, never stored, never in a snapshot.
//
// Two properties make it gateable arithmetic rather than a shader.
//
//  1. THE MIX IS THE SPLAT — not a second table beside it. `splat_from` below
//     is the ground material's own four identity weights, lifted out of
//     `web/src/terrainWorker.js` so both sides evaluate ONE function. The
//     fields-pack failure this closes is named in its rejection list:
//     "geometry and shading claim the same feature but evaluate different
//     functions". Sandy ground grows pebbles, grass grows tufts, forest litter
//     grows twigs, rock grows shards, and the population cannot drift from the
//     surface it stands on because there is nothing to drift from. Held by
//     CONSTRUCTION, not by a gate: the worker deleted its copy and calls
//     `terrain_splat_from` through the bridge, so there is no second law to
//     hold equal. (Three comments here and in `terrainWorker.js` used to cite
//     a `ci/splat_parity.mjs` that has never existed — a wall claimed in prose
//     and absent from `ci/`, which is the mood CLAUDE.md warns a law without a
//     gate becomes. The claim is removed rather than a gate written for a copy
//     that is gone; if a JS copy ever returns, it needs the gate, not this.)
//  2. THE WEIGHTS SUM TO 255 ON LAND, so every land cell yields an element and
//     coverage is TOTAL by construction. Rule 4's 3 m² then reduces to a
//     property of the grid alone: a disc of radius `CLUTTER_CELL_M * √2`
//     contains a whole cell wherever it is centred, so the largest bare disc
//     is 0.905 m — 2.57 m², inside the rule with margin. `tests/clutter.rs`
//     MEASURES the largest empty disc rather than trusting that argument.
//
// What this is not: it is not collision (nothing here has a volume, and a
// tuft you stop at would be a bug), not gathered, not networked, and not in
// `state_hash`. A shard that never draws behaves identically without it.

/// Clutter tile edge in meters — the streaming unit, sized so the client can
/// hold a ring of them inside the ~30 m band ART.md rule 4 is about rather
/// than paying for a 64 m terrain chunk's worth of grass to reach 15 m.
pub const CLUTTER_TILE_M: f32 = 16.0;
/// Clutter cell edge in meters: the stratum of the jittered grid, and the
/// only number rule 4's guarantee depends on (`CLUTTER_CELL_M * √2` is the
/// largest disc that can miss every cell). 0.64 divides 16.0 exactly 25 ways,
/// so a tile is a whole number of cells and no cell straddles two tiles.
pub const CLUTTER_CELL_M: f32 = 0.64;
/// Cells per tile side (16.0 / 0.64, exact).
pub const CLUTTER_CELLS_PER_TILE: i32 = 25;
/// The COVERAGE stratum: one element per cell, everywhere on land. This is
/// the count rule 4's structural argument is about, and it is uniform by
/// construction — which is exactly what makes it insufficient on its own
/// (see `CLUTTER_RICH_PER_TILE`).
/// A literal, not the product, because `ci/clutter_shape.mjs` read these
/// numbers out of this source text to hold the JS mirror equal. That gate and
/// that mirror are both gone; **the const-assert below is what keeps the
/// literal honest, and it is now the whole of the enforcement.**
pub const CLUTTER_BASE_PER_TILE: usize = 625;
/// The RICHNESS stratum's per-tile budget — a bound, not a measurement, and
/// the reason the grid layer's cap is no longer just `25 × 25`.
///
/// The coverage stratum answers "is there anything here" and is deliberately
/// blind to biome: sand carries as many elements as a meadow, because the
/// draw is one-per-cell everywhere. `findings/pass-20260804-173640-01-visual.md`
/// ranked gap 1 asked for the other half in its own words — populate the near
/// ground "so **density** follows the biome" — and `reference/SPAWN.md` §9.3
/// names the same defect from the other side: the reference's scatter CLUSTERS
/// and ours is per-cell independent, which is why ours reads as white noise.
/// A second stratum that fires only where the ground is rich answers both: it
/// thickens grass and forest litter, leaves sand and rock alone, and rides
/// `clump` so the thickening is spatially correlated instead of dusted.
///
/// 96 is NOT a design number — it is what the frame budget left, and the
/// first draft asked for 256 and was refused by a gate. The arithmetic, so a
/// later pass does not have to rediscover it: `ci/clutter_shape.mjs` §4 (now
/// deleted, so this is a derivation on record rather than a live cap) capped
/// the worst kind's whole-ring fleet at 20% of DESIGN §9's 1.5 M triangles,
/// the worst kind is the tuft at 12 tris, and the ring is `CLUTTER_RING = 2`
/// — 5×5 tiles. That gives 300 k / 12 = 25 000 instances of pool, / 25 tiles
/// = 1 000 per tile, − 256 skirt − 625 coverage = **119 is the ceiling**, and
/// 96 takes it with margin rather than to the last element.
///
/// So the near ground is FRAME-BUDGET-BOUND, not design-bound: 96 of 625
/// cells is 15%, where the ground itself would thicken far more of a wooded
/// clump than that. Raising it needs a cheaper tuft, a smaller ring, or a
/// bigger share of the frame — all three are calls above a builder, and the
/// knob is in `DECISIONS.md` §open "clutter richness v0" with this number as
/// its proposed default.
pub const CLUTTER_RICH_PER_TILE: usize = 96;
/// Elements one tile's GRID layer can produce — the two strata together, and
/// the fill buffer's cap for `clutter_fill`. Unlike the base stratum alone
/// this is a peak and not the typical count: the rich draw is refused on most
/// cells, which is the whole point of it.
pub const CLUTTER_PER_TILE: usize = 721;
/// Clutter cells per island side.
pub const CLUTTER_CELLS_PER_SIDE: i32 = (ISLAND_SIZE / CLUTTER_CELL_M) as i32;

const _: () = {
    // The coverage stratum really is one element per cell — the premise rule
    // 4's structural argument rests on, and the thing a later pass would
    // silently break by moving the total between the two strata.
    assert!(CLUTTER_BASE_PER_TILE == (CLUTTER_CELLS_PER_TILE * CLUTTER_CELLS_PER_TILE) as usize);
    // The grid cap is the two strata and nothing else.
    assert!(CLUTTER_PER_TILE == CLUTTER_BASE_PER_TILE + CLUTTER_RICH_PER_TILE);
};

// The splat bands — the retired palette's hard thresholds with a ramp hung
// around each (DECISIONS.md §open, materials v0). These are the SAME numbers
// `web/src/terrainWorker.js` shipped; they MOVED here rather than being
// copied, so there is no second copy to disagree — see the header above.
const SPLAT_BEACH_BAND: (f32, f32) = (1.0, 3.0);
/// Centred on [`TREELINE_H`], 16 m wide as it always was.
const SPLAT_ALPINE_BAND: (f32, f32) = (TREELINE_H - 8.0, TREELINE_H + 8.0);
const SPLAT_MOIST_BAND: (f32, f32) = (0.01, 0.09);
/// tan(50°) — the sim's cliff threshold, to the two decimals the worker's
/// copy carried. Kept distinct from `CLIFF_SLOPE_RATIO` on purpose: this one
/// is a shading band edge that has always been 1.19, and silently promoting
/// it to the collision constant's precision would move every ground pixel.
const SPLAT_CLIFF: f32 = 1.19;
const SPLAT_CLIFF_BAND: (f32, f32) = (SPLAT_CLIFF * 0.8, SPLAT_CLIFF * 1.2);

/// Smoothstep, written out — the worker's `ramp`, which is where the ground's
/// four identities get their soft edges instead of `biome()`'s hard ones.
#[inline]
fn ramp(lo: f32, hi: f32, v: f32) -> f32 {
    let t = ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The four ground identity weights — sand · grass · forest litter · rock —
/// as bytes summing to ~255, from the three channels `biome()` decides on.
/// The ground material blends its textures by these and, from this pass, the
/// clutter population draws its kind from them.
pub fn splat_from(h: f32, moist: f32, slope: f32) -> [u8; 4] {
    let sand = 1.0 - ramp(SPLAT_BEACH_BAND.0, SPLAT_BEACH_BAND.1, h);
    let alpine = ramp(SPLAT_ALPINE_BAND.0, SPLAT_ALPINE_BAND.1, h);
    let wood = ramp(SPLAT_MOIST_BAND.0, SPLAT_MOIST_BAND.1, moist);
    let cliff = ramp(SPLAT_CLIFF_BAND.0, SPLAT_CLIFF_BAND.1, slope);
    let land = 1.0 - sand;
    let dune = dune_of(moist);
    // The desert's ground is the sand identity: open land below the treeline
    // goes to sand as it dries out. Outside the desert `dune` is exactly 0 and
    // this is the arithmetic it always was.
    let mut w = if dune > 0.0 {
        let open = land * (1.0 - alpine);
        [
            sand + open * dune,
            open * (1.0 - dune) * (1.0 - wood),
            open * (1.0 - dune) * wood,
            land * alpine,
        ]
    } else {
        [
            sand,
            land * (1.0 - alpine) * (1.0 - wood),
            land * (1.0 - alpine) * wood,
            land * alpine,
        ]
    };
    // The cliff mask FORCES rock (TERRAIN.md §4) — the one veto that
    // overrides the biome rather than blending with it.
    w[0] += -w[0] * cliff;
    w[1] += -w[1] * cliff;
    w[2] += -w[2] * cliff;
    w[3] += (1.0 - w[3]) * cliff;
    let sum = w[0] + w[1] + w[2] + w[3];
    let k = 255.0 / if sum > 0.0 { sum } else { 1.0 };
    [
        floor_i32(w[0] * k + 0.5).clamp(0, 255) as u8,
        floor_i32(w[1] * k + 0.5).clamp(0, 255) as u8,
        floor_i32(w[2] * k + 0.5).clamp(0, 255) as u8,
        floor_i32(w[3] * k + 0.5).clamp(0, 255) as u8,
    ]
}

/// How worn the SHOULDER reads against the carriageway, 0..1 — and it is
/// derived rather than spoken, which is the whole reason it is a `const` here
/// instead of a number typed into the client.
///
/// A verge is worn in proportion to how much of the band beside it is
/// actually road, so this is `ROAD_HALF_W / ROAD_SHOULDER_HALF_W` = 2/5. Two
/// consequences follow that a chosen 0.5 would not have: widening the
/// carriageway drags its verge with it, and narrowing the shoulder makes the
/// verge read *more* worn, which is what a narrower verge is. Same shape as
/// `SiteFootprint::swept_m` being derived off its own container ring rather
/// than picked (`reference/MONUMENTS.md` §9.2).
pub const ROAD_WEAR_SHOULDER: f32 = ROAD_HALF_W / ROAD_SHOULDER_HALF_W;

/// The ground's four identity weights with the coast road worn into them.
///
/// **This is `clutter_kind_at`'s override, one layer down, and the two are
/// one claim.** That function already refuses grass on the carriageway and
/// returns `Clutter::Pebble` — grit — with the reasoning that "a road that
/// grows a continuous lawn is not a road", and it was written when
/// `TERRAIN.md` §1 stage 7's road material did not exist. The result was a
/// ring whose *population* was gravel standing on ground still painted
/// meadow: the two halves of one surface disagreeing. This is the other half.
///
/// The carriageway goes to **sand**, which is not an approximation — sand is
/// the channel whose clutter is "grit, shells, small water-worn stones", so
/// the surface and the things standing on it now come from one identity by
/// construction rather than by coincidence.
///
/// **The sum is preserved exactly** and that is arithmetic rather than luck:
/// pushing `t` of every other channel into channel 0 gives
/// `S + t·(255 − S)`, which is `S` whenever `S` is 255 — the invariant
/// `tests/clutter.rs::test_splat_weights_are_normalized_on_land` rests on.
/// Rounding costs the same ±1 `splat_from` itself costs.
///
/// **It is deliberately NOT applied inside [`splat`].** The clutter
/// population resolves the carriageway before it ever asks for a splat, so
/// folding this in there would move no clutter and would move the terrain
/// golden for nothing. The one consumer is the ground mesh, and the client
/// calls it beside `splat_from` on the same vertex.
pub fn splat_road(w: [u8; 4], band: RoadBand) -> [u8; 4] {
    let t = match band {
        RoadBand::Off => return w,
        RoadBand::Shoulder => ROAD_WEAR_SHOULDER,
        RoadBand::Carriageway => 1.0,
    };
    let f = [w[0] as f32, w[1] as f32, w[2] as f32, w[3] as f32];
    let out = [
        f[0] + (255.0 - f[0]) * t,
        f[1] * (1.0 - t),
        f[2] * (1.0 - t),
        f[3] * (1.0 - t),
    ];
    [
        floor_i32(out[0] + 0.5).clamp(0, 255) as u8,
        floor_i32(out[1] + 0.5).clamp(0, 255) as u8,
        floor_i32(out[2] + 0.5).clamp(0, 255) as u8,
        floor_i32(out[3] + 0.5).clamp(0, 255) as u8,
    ]
}

const _: () = {
    // A verge that is not strictly between "wilderness" and "road surface" is
    // not a verge, and the derivation above is what makes both ends true.
    assert!(ROAD_WEAR_SHOULDER > 0.0);
    assert!(ROAD_WEAR_SHOULDER < 1.0);
};

/// `splat_from` at a world position, resolving the three channels itself.
/// The client's terrain worker already holds all three per vertex and calls
/// the law directly; this is for callers that hold only (x, z).
pub fn splat(seed: u64, x: f32, z: f32) -> [u8; 4] {
    splat_in(&mut Direct, seed, x, z)
}

/// [`splat`] against a caller-owned [`Lattice`].
pub fn splat_memo(lat: &mut Lattice, seed: u64, x: f32, z: f32) -> [u8; 4] {
    splat_in(lat, seed, x, z)
}

fn splat_in<C: Corners>(c: &mut C, seed: u64, x: f32, z: f32) -> [u8; 4] {
    splat_from(
        height_in(c, seed, x, z),
        moisture_in(c, seed, x, z),
        slope_in(c, seed, x, z),
    )
}

/// The scatter mix at a point: the four biome weight rows blended by the
/// ground's own splat weights, in per-mille of a cell draw.
///
/// `splat_from`'s four channels are sand · grass · forest-litter · rock and
/// `Biome` is Beach · Meadow · Forest · Highland — the same four identities
/// in the same order, which is why this is a blend and not a mapping. With
/// it the prop population joins the ground material and the clutter
/// population on one law: **the mix IS the splat.** Stage 10 states that
/// sentence for clutter; this is the sentence made true for stage 9.
///
/// It closes stage 9's stated residual — "`biome()` is still a hard
/// classifier, so a biome boundary is still a step in *composition* even
/// though density now ramps across it". `clump` ramped how MUCH stands
/// somewhere; this ramps WHAT stands there. Before it, a pine forest ended
/// on the `moisture > 0.05` contour while the turf beneath it faded across
/// the eight-hundredths of `SPLAT_MOIST_BAND`: the props and the ground they
/// stood on disagreed about where the forest was, and the props were the
/// half that stepped.
///
/// Two properties hold by construction, and `tests/scatter.rs` gates both:
///
/// - **Convex.** The weights sum to ~255 and divide back out, so every entry
///   lands between the smallest and largest row entry and the row total
///   between the smallest and largest row total (180 Meadow … 700 Forest).
///   `test_no_biome_row_saturates` therefore still bounds the blended row
///   without being told about it: a convex blend cannot reach a rail that
///   all four pure rows sit below.
/// - **Interior-preserving.** Away from a band the splat is one-hot, so a
///   cell deep inside a biome draws exactly the row it drew before. Only the
///   transition bands move, which is the whole of the change.
///
/// It costs no taps. `h`, `moist` and `sl` are all already resolved by
/// `scatter`'s own vetoes above the call, so the mix is a few multiplies.
///
/// **This is composition, not density.** What a cell actually draws
/// against is [`scatter_draw_row`], the same blend with each biome's row
/// first scaled by the grove field as that biome keeps it. This is the
/// blend of the authored rows themselves — every biome at a factor of
/// exactly 1 — kept as the public statement of the mix, and it is NOT
/// `scatter_draw_row` at `g = 1`: a capped biome's factor at the field's
/// mean is `clump_cap_norm`, above 1, because its cap has moved density
/// from the field's peak into the rest of the biome.
pub fn scatter_row(
    table: &ScatterTable,
    h: f32,
    moist: f32,
    sl: f32,
    fel: f32,
    cold: f32,
) -> [u16; OCCUPANT_KINDS] {
    blend_rows(
        table,
        h,
        splat_from(h, moist, sl),
        desert_share(h, moist),
        fel_share_on(h, fel),
        cold_share(h, cold),
        [1.0; BIOMES],
    )
}

/// [`fel_share`] on ground of height `h`: none on the beach, which stays the
/// beach's row (`biome()` puts the beach first for the same reason).
fn fel_share_on(h: f32, fel: f32) -> f32 {
    if h < BEACH_MAX_H {
        0.0
    } else {
        fel_share(fel)
    }
}

/// How much of the sand channel at a point is DESERT rather than beach, 0..1.
///
/// The splat has four ground identities and there are five biomes: the
/// desert's ground is sand, so the sand channel is shared, and this says
/// which row it draws — the beach's barrels at the waterline, the desert's
/// cactus and ore inland. The same arithmetic `splat_from` splits it with,
/// and the cliff veto scales both halves alike, so the share survives it.
pub fn desert_share(h: f32, moist: f32) -> f32 {
    let dune = dune_of(moist);
    if dune <= 0.0 {
        return 0.0;
    }
    let beach = 1.0 - ramp(SPLAT_BEACH_BAND.0, SPLAT_BEACH_BAND.1, h);
    let alpine = ramp(SPLAT_ALPINE_BAND.0, SPLAT_ALPINE_BAND.1, h);
    let desert = (1.0 - beach) * (1.0 - alpine) * dune;
    let sum = beach + desert;
    if sum > 0.0 {
        desert / sum
    } else {
        0.0
    }
}

/// How much of a cell's TREE weight the treeline hands to the bush, at the
/// exact middle of the forest/meadow transition. **(knob)**, DECISIONS.md
/// §open "world structure v1".
///
/// `reference/FORESTS.md` §3.1: their forest is not one mask but a vocabulary
/// of them, and `Forestside` — a separate plant list of "small trees and
/// bushes" painted along the border — is the one that makes a treeline read
/// as a treeline rather than as a density gradient. §9.2 calls it "the
/// cheapest structural win" left and §8's gate 4 was written unwritable until
/// the mechanism landed. This is the mechanism.
///
/// **It is a transfer, not a discount**, and that is what keeps every
/// existing bound true. `scatter_row`'s convexity argument — and
/// `test_no_biome_row_saturates` with it — rests on a blended row staying
/// between the smallest and largest pure-row total. Moving weight from one
/// entry to another inside the row leaves the total exactly where it was, so
/// the edge changes WHAT stands on the treeline without changing HOW MUCH,
/// which is also the honest reading of the thing being modelled: a wood's
/// border is not thinner than the wood, it is scrubbier.
const EDGE_TREE_TO_BUSH: f32 = 0.62;

/// How close to the middle of the transition a cell has to be to feel it.
///
/// The edge is **not a second definition of where the forest ends** — it is
/// read off the splat the ground is already painted with. `w[1]` is grass and
/// `w[2]` is forest litter, so `4ab/(a+b)²` is 1 where the two are equal
/// (the treeline, by construction the same contour `biome()` switches on and
/// `SPLAT_MOIST_BAND` ramps across) and 0 where either owns the cell outright.
/// A cell deep in the forest and a cell deep in the meadow both read 0, so
/// `scatter_row`'s interior-preserving property survives: away from a band
/// this multiplies by zero and the row is bit-for-bit what it was.
///
/// Sand and rock are not in the expression at all. A beach or a cliff has no
/// treeline to draw, and `a + b` going to zero there is exactly where the
/// tree weight the transfer scales is also going to zero.
fn edge_factor(w: [u8; 4]) -> f32 {
    let a = w[1] as f32;
    let b = w[2] as f32;
    let sum = a + b;
    if sum <= 0.0 {
        return 0.0;
    }
    4.0 * a * b / (sum * sum)
}

/// The splat-weighted blend of the biome rows, each scaled by its own factor
/// — the one arithmetic both [`scatter_row`] and [`scatter_draw_row`] are.
/// The sand channel is split between the beach row and the desert row by
/// `desert` ([`desert_share`]), and the whole blend then leans toward the
/// Snow row by `snow` ([`cold_share`]) and the Verdigris row by `fel`
/// ([`fel_share`]), the Verdigris last so it wins where they meet — convex
/// mixes again, so the saturation argument still holds, and outside both
/// (`snow` and `fel` 0) the row is bit for bit what it was.
fn blend_rows(
    table: &ScatterTable,
    h: f32,
    w: [u8; 4],
    desert: f32,
    fel: f32,
    snow: f32,
    gb: [f32; BIOMES],
) -> [u16; OCCUPANT_KINDS] {
    let d = Biome::Desert as usize;
    let f = Biome::Fel as usize;
    let sn = Biome::Snow as usize;
    // The Snow row's trees over the treeline: a cap is not a taiga. 1 at and
    // under the treeline, so the arctic's lowland draws its row bit for bit.
    let alpine = 1.0 - ramp(TREELINE_H, SNOW_FLOOR_H, h) * (1.0 - SNOW_ALPINE_TREE_KEEP);
    let mut row = [0u16; OCCUPANT_KINDS];
    for (i, out) in row.iter_mut().enumerate() {
        let mut acc = 0.0f32;
        for (b, ch) in w.iter().enumerate() {
            if b == 0 && desert > 0.0 {
                let ch = *ch as f32;
                acc += table.weights[0][i] as f32 * gb[0] * ch * (1.0 - desert);
                acc += table.weights[d][i] as f32 * gb[d] * ch * desert;
                continue;
            }
            acc += table.weights[b][i] as f32 * gb[b] * *ch as f32;
        }
        if snow > 0.0 {
            let keep = if i == ROW_TREE { alpine } else { 1.0 };
            acc = acc * (1.0 - snow) + table.weights[sn][i] as f32 * gb[sn] * keep * 255.0 * snow;
        }
        if fel > 0.0 {
            acc = acc * (1.0 - fel) + table.weights[f][i] as f32 * gb[f] * 255.0 * fel;
        }
        // `splat_from` rounds to bytes summing to ~255, so dividing by 255
        // inverts its own normalization to within that rounding.
        *out = floor_i32(acc * (1.0 / 255.0) + 0.5).clamp(0, 1000) as u16;
    }
    // The treeline, last: both public row functions are this one arithmetic,
    // so the mix a cell DRAWS against and the mix `scatter_row` REPORTS carry
    // the edge or neither does. Two definitions of where a forest stops is
    // the drift this whole function exists to have retired.
    // No treeline inside the Verdigris, where what stands is dead wood, nor
    // under the snow, where the trees are the Snow row's few.
    let edge = if fel > 0.0 || snow > 0.0 {
        edge_factor(w) * (1.0 - fel) * (1.0 - snow)
    } else {
        edge_factor(w)
    };
    let moved =
        floor_i32(row[ROW_TREE] as f32 * EDGE_TREE_TO_BUSH * edge + 0.5).clamp(0, 1000) as u16;
    row[ROW_TREE] -= moved;
    row[ROW_BUSH] += moved;
    row
}

/// The row a cell draws against: [`scatter_row`]'s blend, with every
/// biome's weights scaled by the grove field `g` **as that biome keeps it**
/// — held to `ScatterTable::clump_cap[b]` and re-normalized by
/// `clump_cap_norm[b]` — before the splat mixes them.
///
/// Scale-then-blend rather than blend-then-scale, and the order is the
/// whole point. Blend first and the forest's cap would have to be applied
/// to a row that is part meadow, and the bound on the result stops being a
/// statement about pure rows. Scale each biome's row by its own factor and
/// the blend is a convex combination of four per-biome scaled totals, so
/// **the largest pure-biome total at the field's peak bounds every cell on
/// the island**, rounding aside — `test_no_biome_row_saturates` checks the
/// four pure bounds from the field's measured peak, and sweeps the shipped
/// seeds cell by cell to hold the rounding.
///
/// A biome with no cap (`INFINITY`, norm `1.0`) meets the field bit for bit
/// as `clump` returned it: `min(g, INFINITY)` is `g` and `g × 1.0` is `g`
/// under IEEE 754, so the three uncapped rows draw exactly what they drew
/// before the cap existed.
pub fn scatter_draw_row(
    table: &ScatterTable,
    h: f32,
    moist: f32,
    sl: f32,
    fel: f32,
    cold: f32,
    g: f32,
) -> [u16; OCCUPANT_KINDS] {
    let mut gb = [0.0f32; BIOMES];
    for (b, out) in gb.iter_mut().enumerate() {
        *out = g.min(table.clump_cap[b]) * table.clump_cap_norm[b];
    }
    blend_rows(
        table,
        h,
        splat_from(h, moist, sl),
        desert_share(h, moist),
        fel_share_on(h, fel),
        cold_share(h, cold),
        gb,
    )
}

/// What one clutter cell grew.
///
/// ⚠ **`kind as usize - 1` is NO LONGER the splat channel** — it was, for
/// every variant up to `Shard`, and two files indexed the weights that way.
/// [`Brush`](Clutter::Brush) is the first kind that is a *sub-draw* of a
/// channel rather than a channel, so the map is [`clutter_channel`] and the
/// arithmetic identity is retired. It is retired rather than preserved
/// because preserving it would mean giving brush a channel of its own, and
/// the splat has exactly four.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Clutter {
    None = 0,
    /// Sand channel: grit, shells, small water-worn stones.
    Pebble = 1,
    /// Grass channel: the standing blades ART.md §1 is about.
    Tuft = 2,
    /// Forest-litter channel: fallen needles, sticks, cones.
    Twig = 3,
    /// Rock channel: angular scree off the cliff mask.
    Shard = 4,
    /// Forest-litter channel, standing: the **understory**, and the only
    /// clutter kind that is a sub-draw of a channel rather than one.
    ///
    /// **Why this is not a `ScatterTable` row.** The obvious place for a
    /// shrub layer is the scatter grid beside the bush, and the grid cannot
    /// hold one — measured, not assumed. `tests/scatter.rs`'s
    /// `test_no_biome_row_saturates` caps a biome row at `1000 / max(clump)`
    /// = **370‰**, the Forest row already spends 350 of it, and its fixed
    /// costs (tree, stone, rock) leave the bush **70.4‰** — which is exactly
    /// the Meadow's bush weight. So on the scatter grid the forest cannot be
    /// given a thicker understory than the open field at any weight, without
    /// taking the canopy down to pay for it (`reference/FORESTS.md` §1.2,
    /// §9.1). The clutter population has no such ceiling: it is a fixed
    /// `CLUTTER_PER_TILE` draw, so this kind costs no extra element — it
    /// changes what a share of the litter channel *is*.
    ///
    /// Height is the point. The tallest thing this population grew was
    /// `TUFT_H` at 0.34 m and the standing litter stalk is 0.19, so the
    /// 0.5–2 m shrub band `reference/PLANTS.md` §2 counts as missing was
    /// missing from *both* systems — the scatter bush at ~7.9 per hectare was
    /// the only thing in it. This is the layer that makes a treeline opaque
    /// and moving through woods feel different from crossing a meadow, which
    /// for a survival game is a gameplay property and not a visual one.
    Brush = 5,
    /// Grass channel, lying: a loose stone in the turf, a sub-draw of the
    /// grass channel the way [`Brush`](Clutter::Brush) is of litter. The
    /// reference game's meadows are dotted with them (2026-09-28).
    Stone = 6,
    /// Forest-litter channel, standing: short grass growing through the
    /// litter, so a forest floor is not bare soil between its sticks.
    Sprig = 7,
}

/// Buckets an array indexed by `Clutter as usize` needs — the largest
/// discriminant plus one, not the variant count.
///
/// Named here for the reason `tests/scatter.rs`'s `OCCUPANT_SLOTS` is derived
/// rather than typed: `examples/terrain_stats.rs` once carried a literal
/// `[0u32; 10]` through the commit that added `HavenShelter = 10` and panicked
/// on the first haven cell of every seed. `Brush = 5` did the same thing to
/// `tests/clutter.rs`'s `[0usize; 5]`, which is what this constant now stands
/// in front of.
pub const CLUTTER_SLOTS: usize = Clutter::Sprig as usize + 1;

/// The splat channel a clutter kind was drawn from.
///
/// **One place, because the identity it replaces was arithmetic and is now a
/// map.** Until [`Clutter::Brush`] every kind satisfied `kind as usize - 1 ==
/// channel`, and `tests/clutter.rs` and `client/tests/cover.rs` both leaned on
/// it. Brush comes out of channel 2's own share, so the subtraction is wrong
/// for exactly one variant — the shape `CLAUDE.md`'s positional-payload trap
/// warns about, where a wrong index compiles, runs, and is checked by nothing.
/// `None` has no channel and answers `usize::MAX` rather than panicking, so a
/// caller that forgets to filter it indexes out of bounds loudly instead of
/// reading channel 0.
pub fn clutter_channel(kind: Clutter) -> usize {
    match kind {
        Clutter::Pebble => 0,
        Clutter::Tuft | Clutter::Stone => 1,
        Clutter::Twig | Clutter::Brush | Clutter::Sprig => 2,
        Clutter::Shard => 3,
        Clutter::None => usize::MAX,
    }
}

/// Share of the forest-litter channel that stands up as [`Clutter::Brush`]
/// rather than lying down as [`Clutter::Twig`], per mille. **(knob)**
///
/// Spent out of channel 2's own interval rather than drawn again, so this
/// costs **no new entropy**: `clutter_cell`'s hash is fully committed (its own
/// comment names bits 0..7 as "this draw's one unspent slice"), and a second
/// hash for a sub-kind would be a per-element cost on the densest population
/// in the game.
///
/// 350, up from 200 (operator, 2026-10-17: "up the density of ... other
/// shrubbery"), taken mostly from the sprigs so the twigs the ferns grow on
/// keep most of their share.
pub const BRUSH_SHARE_PERMILLE: u32 = 350;

/// Share of the grass channel that lies as a [`Clutter::Stone`], per mille —
/// spent the way [`BRUSH_SHARE_PERMILLE`] is. **(knob)**
pub const STONE_SHARE_PERMILLE: u32 = 30;

/// Share of the forest-litter channel that grows as a [`Clutter::Sprig`],
/// per mille, taken above the brush's share. **(knob)**
pub const SPRIG_SHARE_PERMILLE: u32 = 220;

/// One resolved clutter element. Deliberately the same shape as `Slot` minus
/// the things clutter does not have (an occupant identity the sim knows, a
/// volume, a harvest state).
#[derive(Clone, Copy, Debug)]
pub struct ClutterElem {
    pub kind: Clutter,
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub yaw: u8,
    /// Visual scale in [0.75, 1.25] — a wider band than a `Slot`'s [0.9, 1.1]
    /// because a uniform tuft field reads as a printed texture, and at this
    /// size nothing downstream measures against the scale.
    pub scale: f32,
}

/// The empty cell — water, or off the island.
pub const CLUTTER_NONE: ClutterElem = ClutterElem {
    kind: Clutter::None,
    x: 0.0,
    y: 0.0,
    z: 0.0,
    yaw: 0,
    scale: 1.0,
};

/// Which of the four kinds grows at a point — the ONE kind law, called by the
/// uniform grid below and by the prop skirts below that.
///
/// Extracted rather than copied on purpose. The header's property 1 says the
/// mix IS the splat "because there is nothing to drift from"; a second
/// population resolving its own kind would have put the drift straight back,
/// and it would have drifted at exactly the place a player's eye is — the foot
/// of a prop, where a grid tuft and a skirt tuft stand 20 cm apart.
///
/// `roll_bits` is the caller's already-drawn hash, shifted to whichever slice
/// it is spending here, so this adds no draw of its own.
///
/// `swept` is the caller's answer to `swept_here` — the authored-site override,
/// passed in rather than computed here because each caller owns a different
/// dither byte and the sites are the caller's `Haven` to know about.
/// **Published so the gate can call the law rather than re-implement it.**
/// The richness stratum no longer routes through this function — it resolves
/// the splat once and calls [`kind_from_splat`]'s tail directly — so the claim
/// that the two still agree is a claim about two code paths, and
/// `tests/lattice.rs` can only check it from outside.
pub fn clutter_kind_at(
    seed: u64,
    haven: &Haven,
    x: f32,
    z: f32,
    y: f32,
    roll_bits: u64,
    swept: bool,
) -> Clutter {
    clutter_kind_at_in(&mut Direct, seed, haven, None, x, z, y, roll_bits, swept)
}

#[allow(clippy::too_many_arguments)]
fn clutter_kind_at_in<C: Corners>(
    c: &mut C,
    seed: u64,
    haven: &Haven,
    slopes: Option<&mut TileSlopes>,
    x: f32,
    z: f32,
    y: f32,
    roll_bits: u64,
    swept: bool,
) -> Clutter {
    // The carriageway keeps its grit and loses its grass. This is the one
    // place clutter overrides the splat, and it is the same override the
    // scatter grid already makes for the same reason: a road that grows a
    // continuous lawn is not a road, and `TERRAIN.md` §1 stage 7 wants the
    // ring legible from a distance without a road material existing yet.
    if road_band_in(c, seed, haven, x, z) == RoadBand::Carriageway {
        return Clutter::Pebble;
    }
    // An authored site's swept floor is the second, and it is the same
    // override for the same reason one level up: a destination that grows the
    // same lawn as the wilderness around it does not read as made. It is
    // Pebble rather than `None` deliberately — the coverage guarantee (rule 4,
    // no bare disc) is a property of this population and a hole punched here
    // would be a hole in it, measured by `tests/clutter.rs`. Swept ground is
    // still ground; it is grit.
    if swept {
        return Clutter::Pebble;
    }
    // `y` reached here from `ground`, so its slope is the carved surface's,
    // read the way the mesh reads it (`clutter_slope_taps`).
    let w = splat_from(
        y,
        moisture_in(c, seed, x, z),
        clutter_slope_at(c, seed, haven, slopes, x, z),
    );
    kind_from_splat(w, roll_bits)
}

/// The kind law's TAIL: the weighted draw, over a splat already in hand.
///
/// Split out so the richness stratum can resolve the splat once and spend it
/// twice — its acceptance rate and its kind are both functions of the same
/// four weights at the same point, and resolving them separately was a second
/// `moisture` and a second four-tap `ground_slope` on every accepted cell.
/// The split moves no arithmetic: this is `clutter_kind_at`'s own body from
/// the total downwards, unchanged.
pub fn kind_from_splat(w: [u8; 4], roll_bits: u64) -> Clutter {
    let mut total: u32 = 0;
    for v in w.iter() {
        total += *v as u32;
    }
    if total == 0 {
        // Unreachable while the weights are normalized to 255, but a rounding
        // change upstream must degrade to a pebble rather than punching a hole
        // in the coverage guarantee.
        return Clutter::Pebble;
    }
    let roll = (roll_bits as u32) % total;
    let mut acc = 0u32;
    let mut k = Clutter::Shard;
    for (i, v) in w.iter().enumerate() {
        let lo = acc;
        acc += *v as u32;
        if roll < acc {
            k = match i {
                0 => Clutter::Pebble,
                // The turf's own share, split the brush's way: the bottom
                // `STONE_SHARE_PERMILLE` of it is a stone lying in the grass.
                1 => {
                    if (roll - lo) * 1_000 < *v as u32 * STONE_SHARE_PERMILLE {
                        Clutter::Stone
                    } else {
                        Clutter::Tuft
                    }
                }
                // The forest floor's own share, split in place: the bottom
                // `BRUSH_SHARE_PERMILLE` of channel 2's interval stands up.
                // **Sub-dividing the interval rather than rolling again** is
                // what makes the understory free — `roll` is already uniform
                // over `[lo, acc)`, so its position inside the channel is
                // uniform too, and the caller's hash has no spare bits to
                // spend (`clutter_cell`). Both products stay well inside u32:
                // a channel weight is a byte, so the worst case is
                // 255 × 1000.
                2 => {
                    let at = (roll - lo) * 1_000;
                    if at < *v as u32 * BRUSH_SHARE_PERMILLE {
                        Clutter::Brush
                    } else if at < *v as u32 * (BRUSH_SHARE_PERMILLE + SPRIG_SHARE_PERMILLE) {
                        Clutter::Sprig
                    } else {
                        Clutter::Twig
                    }
                }
                _ => Clutter::Shard,
            };
            break;
        }
    }
    k
}

/// One hash draw decides a clutter cell's jitter, kind, yaw and scale.
///
/// Full-stratum jitter (the offset spans the whole cell, not a fraction of
/// it) is what keeps the grid invisible while leaving the coverage guarantee
/// intact: the element never leaves its own cell, so a disc that contains a
/// cell contains an element, whatever the draw did.
///
/// Takes the `Haven` for the reason `skirt_fill` beside it already does: an
/// authored site sweeps its own floor (`site_sweep`), and a population that
/// cannot see the site list grows a lawn across the pad — which is exactly
/// what this one did until `reference/MONUMENTS.md` §9.2 was built.
pub fn clutter_cell(seed: u64, haven: &Haven, cell_x: i32, cell_z: i32) -> ClutterElem {
    clutter_cell_in(&mut Direct, seed, haven, None, cell_x, cell_z)
}

fn clutter_cell_in<C: Corners>(
    c: &mut C,
    seed: u64,
    haven: &Haven,
    slopes: Option<&mut TileSlopes>,
    cell_x: i32,
    cell_z: i32,
) -> ClutterElem {
    if !(0..CLUTTER_CELLS_PER_SIDE).contains(&cell_x)
        || !(0..CLUTTER_CELLS_PER_SIDE).contains(&cell_z)
    {
        return CLUTTER_NONE;
    }
    let h = cell_hash(seed, cell_x, cell_z, CH_CLUTTER);

    let jx = ((h >> 16) & 0xFF) as f32 * (CLUTTER_CELL_M / 255.0);
    let jz = ((h >> 24) & 0xFF) as f32 * (CLUTTER_CELL_M / 255.0);
    let x = cell_x as f32 * CLUTTER_CELL_M + jx;
    let z = cell_z as f32 * CLUTTER_CELL_M + jz;

    let y = ground_in(c, seed, haven, x, z);
    if y < LAND_MIN_H {
        return CLUTTER_NONE;
    }

    // Bits 0..7 are this draw's one unspent slice — every other byte of `h` is
    // already carrying jitter, kind, yaw or scale — so the sweep dither costs
    // no second hash, which is the rule this whole population is built on.
    let kind = clutter_kind_at_in(
        c,
        seed,
        haven,
        slopes,
        x,
        z,
        y,
        h >> 32,
        swept_here(haven, x, z, h as u8),
    );

    ClutterElem {
        kind,
        x,
        y,
        z,
        yaw: ((h >> 40) & 0xFF) as u8,
        scale: 0.75 + ((h >> 48) & 0xFF) as f32 * (0.5 / 255.0),
    }
}

/// The hash channel for the richness stratum. One stream, independent of
/// `CH_CLUTTER`, so a cell's second element is not a function of its first —
/// the next free channel is 105.
const CH_CLUTTER_RICH: u32 = 104;

/// How rich a cell's ground is, in 0..=255: how much of the splat is the two
/// growing channels, thinned by the same grove/clearing field the prop layer
/// draws against.
///
/// Two causes, both already in the world, and no third law:
///
///  1. THE MIX IS THE SPLAT, again. Grass (channel 1) and forest litter
///     (channel 2) are the ground identities that grow things; sand and rock
///     do not thicken, they stay at the one element the coverage stratum
///     already put there. So density and surface derive from the same
///     `splat_from` call that decides KIND, and the two cannot disagree —
///     `findings/pass-20260804-173640-01-visual.md` gap 1's own condition.
///  2. IT RIDES `clump`. That is the field `scatter` scales its whole row by,
///     so the ground thickens where the trees thicken and thins in the same
///     clearings — one cause, two layers, and the correlation is what stops
///     this reading as dust (`SPAWN.md` §9.3). `clump` is already squared per
///     §9.4, so the tail is soft and a rich edge is ragged rather than a
///     contour line of the noise.
///
/// **Public because three files outside this one cite it by name** —
/// `render/clutter.rs`, `client/tests/cover.rs` and `tests/clutter.rs` all
/// reason about which channels it counts — and because the early-out in
/// `clutter_rich_cell` leans on its RANGE, which is a claim a gate has to be
/// able to measure rather than read. `tests/lattice.rs` sweeps the island
/// against `RICH_ACCEPT_MAX` through this entry point.
pub fn clutter_richness_at(seed: u64, haven: &Haven, x: f32, z: f32, y: f32) -> u32 {
    let mut c = Direct;
    // The carriageway is grit and stays grit: the road override that
    // `clutter_kind_at` makes for kind, made here for count. A road that
    // grows a thicker lawn than its verge is not a road.
    if road_band_in(&mut c, seed, haven, x, z) == RoadBand::Carriageway {
        return 0;
    }
    // `y` reached here from `ground`; the slope is `clutter_kind_at`'s.
    let w = splat_from(
        y,
        moisture_in(&mut c, seed, x, z),
        clutter_slope_taps(&mut c, seed, haven, x, z),
    );
    richness_from_splat_in(&mut c, seed, w, x, z)
}

/// The richness rate over a splat already in hand, and the CARRIAGEWAY case
/// removed — `clutter_richness_at` above keeps the road check because that is
/// its published contract, and `clutter_rich_cell` makes the same check once
/// for both of its own consumers.
///
/// Split for `kind_from_splat`'s reason and split at the same seam: the four
/// weights are the expensive part and the two laws that read them are cheap.
fn richness_from_splat_in<C: Corners>(c: &mut C, seed: u64, w: [u8; 4], x: f32, z: f32) -> u32 {
    let grow = w[1] as u32 + w[2] as u32; // grass + forest litter
    let g = clump_in(c, seed, x, z).clamp(0.0, 1.0);
    // `grow` is already 0..=255 (the weights normalize to 255 on land) and `g`
    // is 0..=1, so the product is a clean 0..=255 before the rate scales it.
    //
    // **The ceiling is load-bearing, not decorative.** `clutter_rich_cell`
    // refuses a cell whose acceptance byte is `>= RICH_ACCEPT_MAX` WITHOUT
    // resolving any of this, which is exact only while this function cannot
    // return more than `RICH_ACCEPT_MAX`. It cannot: `splat_from` normalizes
    // its four bytes to 255, so `grow <= 256` even after each byte rounds up,
    // `g <= 1`, and `256 * 32 / 255` floors to 32. The assert says so in a
    // debug build; `tests/lattice.rs` says so over the island.
    let r = floor_i32(grow as f32 * g * (RICH_ACCEPT_MAX as f32 / 255.0)).clamp(0, 255) as u32;
    debug_assert!(r <= RICH_ACCEPT_MAX);
    r
}

/// The richness stratum's acceptance ceiling, out of 256 — what the ground at
/// its richest is allowed to draw, and the number that keeps the budget a
/// BACKSTOP rather than the normal path.
///
/// Without it the rate on wooded ground measured 71% of cells, against a
/// budget of 96 in a 625-cell tile. `clutter_fill` scans row-major, so the
/// budget would have been spent in the first few rows of every rich tile and
/// the rest would carry none — a horizontal band edge every 16 m, which is a
/// worse artifact than the uniformity this stratum exists to fix. Truncation
/// is the wrong instrument for a rate; the rate is.
///
/// 32/256 = 12.5%, so the fullest possible tile expects 625 × 0.125 = 78
/// elements against the 96 budget, with sd = 8.3 — the cap sits 2.2 sd out
/// and is reached rarely and then by a handful of elements, which is what a
/// backstop should be. `test_richness_is_spread_across_its_tile` is the gate
/// that says so, and it is the one that reddens if this number is raised
/// without the budget moving with it.
pub const RICH_ACCEPT_MAX: u32 = 32;

/// The richness stratum's draw for one cell: a SECOND element, or none.
///
/// Same cell, same jitter law, same four kinds and same `clutter_kind_at`, so
/// the client draws it through the four InstancedMesh pools it already has —
/// no new material, no new program (the prewarm count gate's subject), no new
/// draw call. What differs is that this one is REFUSED most of the time, at a
/// rate the ground itself sets: on bare sand `clutter_richness_at` is near
/// zero and this returns `CLUTTER_NONE` on almost every cell, while inside a
/// wooded clump it fires on most of them.
///
/// It cannot break rule 4's coverage guarantee in either direction: it only
/// ever ADDS to a cell that the coverage stratum has already populated, so
/// the largest bare disc is unchanged by construction and the wall in
/// `tests/clutter.rs` re-measures it anyway.
pub fn clutter_rich_cell(seed: u64, haven: &Haven, cell_x: i32, cell_z: i32) -> ClutterElem {
    clutter_rich_cell_in(&mut Direct, seed, haven, None, cell_x, cell_z)
}

/// The richness stratum's per-cell draw, before any terrain is touched: the
/// acceptance byte, the jittered position, and the sweep dither.
///
/// **Published so the gate can re-derive this stratum's refusals from
/// outside.** `clutter_rich_cell` now refuses most cells on the roll alone,
/// and the only honest evidence that the early refusal is the SAME refusal is
/// a rebuild of the whole chain — roll, ground, rate, sweep — written
/// independently of the function under test. `tests/lattice.rs` does that, and
/// it was written the other way first: its rebuild called `clutter_rich_cell`
/// for the per-cell law and was therefore green under a mutant that moved the
/// threshold by one. A gate that reached in through a `pub` channel number
/// instead would be re-implementing the bit layout rather than reading it,
/// which is the positional-payload failure `CLAUDE.md` keeps a trap for.
///
/// One layout, one place: `clutter_rich_cell` calls this.
///
/// **Every slice is NAMED rather than returned as a tuple of bytes**, which is
/// the whole point of publishing it. A gate handed `(u32, f32, f32, u8, u64)`
/// would be re-deriving which shift means what, and a doc line that says
/// `a = roll, b = dither` is exactly the positional payload `CLAUDE.md` keeps
/// a trap for — three green gates over a swapped pair.
pub fn clutter_rich_draw(seed: u64, cell_x: i32, cell_z: i32) -> RichDraw {
    let h = cell_hash(seed, cell_x, cell_z, CH_CLUTTER_RICH);
    let jx = ((h >> 16) & 0xFF) as f32 * (CLUTTER_CELL_M / 255.0);
    let jz = ((h >> 24) & 0xFF) as f32 * (CLUTTER_CELL_M / 255.0);
    RichDraw {
        roll: ((h >> 8) & 0xFF) as u32,
        x: cell_x as f32 * CLUTTER_CELL_M + jx,
        z: cell_z as f32 * CLUTTER_CELL_M + jz,
        dither: h as u8,
        kind_bits: h >> 32,
        yaw: ((h >> 40) & 0xFF) as u8,
        scale: 0.75 + ((h >> 48) & 0xFF) as f32 * (0.5 / 255.0),
    }
}

/// What one hash draw of the richness stratum decides, before any terrain is
/// touched. See [`clutter_rich_draw`].
#[derive(Clone, Copy, Debug)]
pub struct RichDraw {
    /// Tested against [`clutter_richness_at`]: `roll >= rate` refuses the cell.
    pub roll: u32,
    /// The jittered world position the element would stand at.
    pub x: f32,
    /// The jittered world position the element would stand at.
    pub z: f32,
    /// The sweep dither, rolled against `site_sweep` at that position.
    pub dither: u8,
    /// The slice the kind draw spends (`clutter_kind_at`'s `roll_bits`).
    pub kind_bits: u64,
    /// The element's facing, and its visual scale in [0.75, 1.25].
    pub yaw: u8,
    pub scale: f32,
}

fn clutter_rich_cell_in<C: Corners>(
    c: &mut C,
    seed: u64,
    haven: &Haven,
    slopes: Option<&mut TileSlopes>,
    cell_x: i32,
    cell_z: i32,
) -> ClutterElem {
    if !(0..CLUTTER_CELLS_PER_SIDE).contains(&cell_x)
        || !(0..CLUTTER_CELLS_PER_SIDE).contains(&cell_z)
    {
        return CLUTTER_NONE;
    }

    // ── The refusal, BEFORE the ground it would have been tested against ──
    //
    // The acceptance test below is `roll >= richness`, and `richness` cannot
    // exceed `RICH_ACCEPT_MAX` — see `richness_from_splat_in`, which asserts
    // it. So a roll at or above the ceiling refuses this cell whatever the
    // ground says, and every tap that would have resolved the ground is
    // spent proving something the hash already decided.
    //
    // It is 224 of 256 cells: the coverage stratum answers the whole tile
    // either way, and this stratum's own header says it is "REFUSED most of
    // the time, at a rate the ground itself sets". Refusing early is the
    // same refusal, one tap sooner — 42% of a clutter tile's whole `height`
    // bill, and not one drawn element moves. `tests/lattice.rs` holds the
    // fill against a naive rebuild bit for bit, which is the only evidence
    // that sentence is worth.
    let d = clutter_rich_draw(seed, cell_x, cell_z);
    let (roll, x, z) = (d.roll, d.x, d.z);
    if roll >= RICH_ACCEPT_MAX {
        return CLUTTER_NONE;
    }

    let y = ground_in(c, seed, haven, x, z);
    if y < LAND_MIN_H {
        return CLUTTER_NONE;
    }

    // ── One splat, two laws ───────────────────────────────────────────────
    //
    // The acceptance rate and the kind are both functions of the four weights
    // at THIS point, and resolving them apart cost a second `moisture` and a
    // second four-tap `ground_slope` on every cell that got this far. The
    // carriageway override is the same check for both — `clutter_richness_at`
    // returns 0 on it (so the cell is always refused) and `clutter_kind_at`
    // returns `Pebble` — so making it once and refusing here is exactly what
    // the two made separately.
    if road_band_in(c, seed, haven, x, z) == RoadBand::Carriageway {
        return CLUTTER_NONE;
    }
    let w = splat_from(
        y,
        moisture_in(c, seed, x, z),
        clutter_slope_at(c, seed, haven, slopes, x, z),
    );

    // The acceptance draw. `SPAWN.md` §9.6: the roll is seeded per cell, so
    // the same cell accepts or refuses identically however the tile is
    // reached — a streamed tile and a brute-forced query agree.
    if roll >= richness_from_splat_in(c, seed, w, x, z) {
        return CLUTTER_NONE;
    }

    // The understory is REFUSED on swept ground rather than turned to grit.
    // The two strata answer the site differently on purpose: coverage is a
    // guarantee and must survive the override as grit (`clutter_kind_at`),
    // richness is a second element the ground earned and a made floor has not
    // earned one. Its own dither byte, so the two decisions are independent
    // and the band thins in both populations without them agreeing cell by
    // cell — which would put the hard edge back one stratum down.
    if swept_here(haven, x, z, d.dither) {
        return CLUTTER_NONE;
    }

    ClutterElem {
        // `swept` is false here by the branch above and the carriageway by the
        // one above that, so this is `clutter_kind_at`'s tail and nothing else.
        kind: kind_from_splat(w, d.kind_bits),
        x,
        y,
        z,
        // From the draw, not re-sliced here: one hash, one layout, one place
        // that knows which byte is the yaw. The first cut hashed the cell
        // twice — once in `clutter_rich_draw` and once for these two fields —
        // which is a wasted draw AND a second copy of the thing the published
        // struct exists to be the only copy of.
        yaw: d.yaw,
        scale: d.scale,
    }
}

/// Fill one tile's elements into a caller-owned buffer, returning the count.
///
/// Both strata, in one pass: the coverage element a cell always has, then the
/// richness element it may have earned. They interleave rather than being
/// appended in two blocks because a short buffer must thin the field evenly —
/// a truncation that dropped every rich element first would make a partial
/// tile a DIFFERENT population, not a smaller one.
///
/// Caller-owned because sim-core allocates nothing: the bridge holds one
/// static `CLUTTER_PER_TILE` buffer and the client reads it in place, the
/// same arrangement `terrain_fill_slots` already uses for the scatter grid.
/// A buffer shorter than `CLUTTER_PER_TILE` is filled to its own length and
/// the rest of the tile is dropped, so a short buffer is a thinner field and
/// never an overrun. The richness stratum carries its own bound on top of
/// that: `CLUTTER_RICH_PER_TILE` is the budget a client pool is sized for, so
/// a tile that is rich everywhere stops adding rather than overrunning it.
pub fn clutter_fill(
    seed: u64,
    haven: &Haven,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let mut lat = Lattice::new();
    clutter_fill_memo(&mut lat, seed, haven, tile_x, tile_z, out)
}

/// [`clutter_fill`] against a caller-owned [`Lattice`].
///
/// `clutter_fill` builds one on its stack per call, which is already almost
/// all of the win — a tile's 625 cells sit inside 16 m and touch under a
/// hundred distinct lattice quads. This entry point exists for the caller
/// that streams a RING of tiles and would rather not pay the table's
/// initialisation, or lose the neighbours' quads, once per tile:
/// `render/clutter.rs` holds one on its ring resource and fills through
/// [`clutter_tile_fill_memo`].
pub fn clutter_fill_memo(
    lat: &mut Lattice,
    seed: u64,
    haven: &Haven,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let mut slopes = TileSlopes::new(tile_x, tile_z);
    grid_fill_in(lat, seed, haven, &mut slopes, tile_x, tile_z, out)
}

/// Both of a tile's populations — the grid, then the prop skirts behind it —
/// into one buffer, sharing one [`TileSlopes`]: the client's entry point.
///
/// The same elements as [`clutter_fill_memo`] followed by [`skirt_fill_memo`]
/// into the rest of the buffer, bit for bit (`tests/lattice.rs`); what it
/// saves is the second tile's worth of corner slopes.
#[allow(clippy::too_many_arguments)]
pub fn clutter_tile_fill_memo(
    lat: &mut Lattice,
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let mut slopes = TileSlopes::new(tile_x, tile_z);
    let n = grid_fill_in(lat, seed, haven, &mut slopes, tile_x, tile_z, out);
    n + skirt_fill_in(
        lat,
        seed,
        table,
        haven,
        &mut slopes,
        tile_x,
        tile_z,
        &mut out[n..],
    )
}

fn grid_fill_in(
    lat: &mut Lattice,
    seed: u64,
    haven: &Haven,
    slopes: &mut TileSlopes,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let cx0 = tile_x * CLUTTER_CELLS_PER_TILE;
    let cz0 = tile_z * CLUTTER_CELLS_PER_TILE;
    // Off-island tiles answer as a tile rather than 625 times. Both cell
    // functions range-check every cell and return `CLUTTER_NONE`; a tile whose
    // whole span is outside is 625 pairs of compares reaching the same answer.
    // Exact: the span is contiguous, so if neither end is inside, none is.
    let cx1 = cx0 + CLUTTER_CELLS_PER_TILE - 1;
    let cz1 = cz0 + CLUTTER_CELLS_PER_TILE - 1;
    if cx1 < 0 || cz1 < 0 || cx0 >= CLUTTER_CELLS_PER_SIDE || cz0 >= CLUTTER_CELLS_PER_SIDE {
        return 0;
    }
    let mut n = 0usize;
    let mut rich = 0usize;
    for j in 0..CLUTTER_CELLS_PER_TILE {
        for i in 0..CLUTTER_CELLS_PER_TILE {
            if n >= out.len() {
                return n;
            }
            let e = clutter_cell_in(lat, seed, haven, Some(&mut *slopes), cx0 + i, cz0 + j);
            if e.kind != Clutter::None {
                out[n] = e;
                n += 1;
            }
            if rich >= CLUTTER_RICH_PER_TILE || n >= out.len() {
                continue;
            }
            let r = clutter_rich_cell_in(lat, seed, haven, Some(&mut *slopes), cx0 + i, cz0 + j);
            if r.kind != Clutter::None {
                out[n] = r;
                n += 1;
                rich += 1;
            }
        }
    }
    n
}

// ── Prop-base skirts (ART.md rule 2) ───────────────────────────────────────
//
// The uniform grid above answers rule 4 — no bare patch — and it is blind to
// props by construction: 0.64 m cells that do not know a boulder is standing
// in them. That blindness is what the visual judge named twice in one report
// (`findings/pass-20260804-173640-01-visual.md`, ranked gaps 1 and 3): gap 1
// asked for the grid AND to "crowd tufts and pebbles at every prop base,
// which pays for rule 2 a second time"; gap 3 named the symptom the missing
// half leaves — "a razor-clean intersection at its base" — against rule 2
// verbatim, "nothing sits ON the ground, everything sits IN it".
//
// A skirt is a stratified ring of the SAME four kinds hugging a prop's
// footprint edge. Three things make it cheap rather than a second system:
//
//  1. IT IS THE SAME POPULATION. Same `ClutterElem`, same four kinds, same
//     `clutter_kind_at` law, so the client draws it through the four
//     InstancedMesh pools it already has — no new material, no new program
//     (the prewarm count gate's subject), no new draw call.
//  2. IT IS TILE-OWNED. Elements are clipped to the clutter tile that emits
//     them, so a prop straddling a tile edge is skirted once and not twice,
//     and a tile is self-contained however its neighbours stream.
//  3. IT COSTS NO NEW GEOMETRY DECISION. Reach comes off `occupant_volume`,
//     which is already the published footprint table every other consumer
//     measures against, so a prop that changes size drags its skirt with it.
//
// Not collision, not gathered, not networked, not in `state_hash` — the same
// standing as the grid, for the same reason.

/// Reach floor in meters. `occupant_volume` publishes COLLISION radii, and a
/// pine's is its 0.26 m trunk while a bush's is 0.0 — neither describes the
/// ground the prop visually covers. The floor is what stops a thin prop from
/// getting a skirt tighter than one tuft is wide.
pub const SKIRT_MIN_R_M: f32 = 0.30;
/// How far past the footprint edge the ring reaches. The band starts AT the
/// edge, not inside it: an element drawn inside the prop's own radius is
/// buried in its mesh, which spends a triangle to hide a triangle.
pub const SKIRT_BAND_M: f32 = 0.45;
/// Elements per meter of reach — folds 2π and a spacing into one number, so
/// count follows circumference and a boulder is not skirted as thinly as a
/// barrel.
pub const SKIRT_PER_M: f32 = 12.0;
/// Floor on the count, so the thinnest prop still breaks its own contact line.
pub const SKIRT_MIN: usize = 3;
/// Ceiling on the count. Also the term that makes `SKIRT_PER_TILE` a bound
/// rather than an estimate.
pub const SKIRT_MAX: usize = 16;
/// Scatter cells a clutter tile covers, per side (16.0 / 8.0, exact).
pub const SKIRT_TILE_CELLS: i32 = 2;
/// Scatter cells scanned per side: the ones the tile covers plus a one-cell
/// apron, because a prop jittered toward the edge skirts across it.
pub const SKIRT_SCAN_CELLS: i32 = SKIRT_TILE_CELLS + 2;
/// Skirt elements one tile can produce. A literal so `ci/clutter_shape.mjs`
/// could read it out of this source — that gate is deleted, so the literal is
/// now only a literal — and a bound rather than a measurement:
/// every scanned cell holding a max-reach prop, all of it landing inside.
pub const SKIRT_PER_TILE: usize = 256;
/// Elements one tile can produce in total — the fill buffer's real cap, and
/// what a client pool has to be sized for.
pub const CLUTTER_TILE_CAP: usize = CLUTTER_PER_TILE + SKIRT_PER_TILE;

const _: () = {
    assert!(SKIRT_TILE_CELLS as usize * 8 == CLUTTER_TILE_M as usize);
    assert!(SKIRT_PER_TILE == (SKIRT_SCAN_CELLS * SKIRT_SCAN_CELLS) as usize * SKIRT_MAX);
    assert!(SKIRT_MIN <= SKIRT_MAX);
};

/// The hash channel span: one stream per (prop cell, element index), so
/// element 3 of a cell's skirt is independent of element 4 of the same cell's.
/// 16 wide because `SKIRT_MAX` is 16; 104 is `CH_CLUTTER_RICH` and the next
/// free channel is 105.
const CH_SKIRT: u32 = 88;

/// A prop's skirt reach — its published footprint radius, floored.
pub fn skirt_base_r(o: Occupant) -> f32 {
    let (r, _) = occupant_volume(o);
    if r > SKIRT_MIN_R_M {
        r
    } else {
        SKIRT_MIN_R_M
    }
}

/// How many elements ring a prop: proportional to reach, bounded both ends.
pub fn skirt_count(o: Occupant) -> usize {
    if o == Occupant::None {
        return 0;
    }
    let n = floor_i32(skirt_base_r(o) * SKIRT_PER_M) as usize;
    n.clamp(SKIRT_MIN, SKIRT_MAX)
}

/// Element `i` of `n` around a prop, stratified by angle.
///
/// The stratification is the fields-pack discipline the grid already uses on
/// position, turned 90°: each element owns one angular stratum of `256 / n`
/// LUT steps and jitters across the WHOLE of it. Free jitter over the whole
/// circle would let two of a boulder's sixteen tufts land in the same 5°, and
/// leave a bald arc opposite them — a ring that is visibly a ring on one side
/// and absent on the other reads worse than no skirt.
///
/// `yaw_dir` rather than trig because sim-core may not call libm (wall 1); the
/// LUT is 256 entries of authored f32 bit patterns, so this is bit-identical
/// native and wasm by construction.
pub fn skirt_elem(
    seed: u64,
    haven: &Haven,
    cell_x: i32,
    cell_z: i32,
    slot: &Slot,
    i: usize,
    n: usize,
) -> ClutterElem {
    let (h, x, z) = skirt_pos(seed, cell_x, cell_z, slot, i, n);
    skirt_at(&mut Direct, seed, haven, None, h, x, z)
}

/// Where element `i` of `n` LANDS, and the draw that put it there — the half
/// of [`skirt_elem`] that costs no terrain.
///
/// Split out because `skirt_fill` throws away three quarters of what it asks
/// for on a test that needs no ground at all: an element belongs to exactly
/// one of the tiles its prop straddles, and the other tiles were paying a
/// `ground` tap and a four-tap `ground_slope` fan to build an element they
/// then dropped on a coordinate compare. Asking WHERE first and only then
/// asking WHAT is the same element by construction — this is `skirt_elem`'s
/// own body, cut at the line before its first tap.
fn skirt_pos(
    seed: u64,
    cell_x: i32,
    cell_z: i32,
    slot: &Slot,
    i: usize,
    n: usize,
) -> (u64, f32, f32) {
    let h = cell_hash(seed, cell_x, cell_z, CH_SKIRT + i as u32);

    // Angle: stratum base + full-stratum jitter, in LUT steps.
    let stride = 256u32 / n as u32;
    let jitter = (((h >> 16) & 0xFF) as u32 * stride) >> 8;
    let idx = ((i as u32 * 256) / n as u32 + jitter) & 0xFF;
    let (dx, dz) = crate::yaw_lut::yaw_dir((idx as u16) << 8);

    // Radius: the band OUTSIDE the footprint edge, uniformly drawn.
    let r = skirt_base_r(slot.occupant) + ((h >> 24) & 0xFF) as f32 * (SKIRT_BAND_M / 255.0);
    (h, slot.x + dx * r, slot.z + dz * r)
}

/// What stands at a skirt position — [`skirt_elem`]'s terrain half.
fn skirt_at<C: Corners>(
    c: &mut C,
    seed: u64,
    haven: &Haven,
    slopes: Option<&mut TileSlopes>,
    h: u64,
    x: f32,
    z: f32,
) -> ClutterElem {
    let y = ground_in(c, seed, haven, x, z);
    if y < LAND_MIN_H {
        // A prop on the waterline skirts only the half of its ring that is on
        // land. Cheaper and truer than vetoing the whole skirt.
        return CLUTTER_NONE;
    }

    // The prop this rings stands outside the site's scatter mask by
    // construction, but its skirt reaches inward up to `SKIRT_BAND_M` past a
    // footprint that can be metres wide — so an element of it CAN land on
    // swept ground, and the site's floor has to be able to say so. Bits 0..7,
    // this draw's unspent slice, exactly as `clutter_cell`'s.
    ClutterElem {
        kind: clutter_kind_at_in(
            c,
            seed,
            haven,
            slopes,
            x,
            z,
            y,
            h >> 32,
            swept_here(haven, x, z, h as u8),
        ),
        x,
        y,
        z,
        yaw: ((h >> 40) & 0xFF) as u8,
        scale: 0.75 + ((h >> 48) & 0xFF) as f32 * (0.5 / 255.0),
    }
}

/// Fill one tile's skirt elements into a caller-owned buffer, returning the
/// count. Same contract as `clutter_fill`: a short buffer is a thinner skirt,
/// never an overrun.
///
/// Costs 16 `scatter` resolves per tile against the grid's 625 cells, so it
/// is under a tenth of a fill it rides along with.
pub fn skirt_fill(
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let mut lat = Lattice::new();
    skirt_fill_memo(&mut lat, seed, table, haven, tile_x, tile_z, out)
}

/// [`skirt_fill`] against a caller-owned [`Lattice`]. Its sixteen `scatter`
/// resolves are five `height` taps each and its elements ring props metres
/// apart, so the whole tile sits inside a handful of lattice quads.
#[allow(clippy::too_many_arguments)]
pub fn skirt_fill_memo(
    lat: &mut Lattice,
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let mut slopes = TileSlopes::new(tile_x, tile_z);
    skirt_fill_in(lat, seed, table, haven, &mut slopes, tile_x, tile_z, out)
}

#[allow(clippy::too_many_arguments)]
fn skirt_fill_in(
    lat: &mut Lattice,
    seed: u64,
    table: &ScatterTable,
    haven: &Haven,
    slopes: &mut TileSlopes,
    tile_x: i32,
    tile_z: i32,
    out: &mut [ClutterElem],
) -> usize {
    let x0 = tile_x as f32 * CLUTTER_TILE_M;
    let z0 = tile_z as f32 * CLUTTER_TILE_M;
    let x1 = x0 + CLUTTER_TILE_M;
    let z1 = z0 + CLUTTER_TILE_M;
    // The cells this tile covers, plus the one-cell apron. Exact integers:
    // a tile is `SKIRT_TILE_CELLS` scatter cells wide, by the const assert.
    let c0x = tile_x * SKIRT_TILE_CELLS - 1;
    let c0z = tile_z * SKIRT_TILE_CELLS - 1;

    let mut n = 0usize;
    for dz in 0..SKIRT_SCAN_CELLS {
        for dx in 0..SKIRT_SCAN_CELLS {
            let cx = c0x + dx;
            let cz = c0z + dz;
            let slot = scatter_in(lat, seed, table, haven, cx, cz);
            let count = skirt_count(slot.occupant);
            for i in 0..count {
                if n >= out.len() {
                    return n;
                }
                // Tile ownership FIRST: half-open on both axes, so an element
                // on a shared edge belongs to exactly one of the two tiles —
                // and the three tiles that do not own it now say so before
                // paying a `ground` tap and a four-tap slope fan to build an
                // element they were always going to drop. The position is the
                // same draw either way (`skirt_pos`), so the surviving set is
                // unchanged; a scanned cell's apron means three quarters of
                // what this loop asked for was discarded on this compare.
                let (h, ex, ez) = skirt_pos(seed, cx, cz, &slot, i, count);
                if ex < x0 || ex >= x1 || ez < z0 || ez >= z1 {
                    continue;
                }
                let e = skirt_at(lat, seed, haven, Some(&mut *slopes), h, ex, ez);
                if e.kind == Clutter::None {
                    continue;
                }
                out[n] = e;
                n += 1;
            }
        }
    }
    n
}

// ── Occupant volume ────────────────────────────────────────────────────────
//
// What a slot does to a body that walks into it. Four passes built a road, a
// pad, a container ring and a building and every one of them was
// walk-through; `occupy.rs` is the consumer that closed that, so
// `TERRAIN.md` §1 stage 6's "wood, cover, low visibility" is now something a
// body can actually stand behind.
//
// The volume belongs here rather than in `collide.rs` for the same reason the
// occupant enum does: whether a pine has a trunk you stop at is a property of
// the pine, not of the movement code. This module owns the shapes and the
// per-slot test; the movement path owns which slots it asks about and how it
// indexes them. That seam is deliberate — `scatter` costs a `height` fan, a
// `moisture`, a `clump` and a `road_band` per cell, so a movement step must
// never re-derive slots by calling it, and nothing here invites that.
// `occupy.rs` answers it with a memo rather than a re-derivation, which is
// exact because `scatter` is a pure function of `(seed, cell)`.
//
// Cylinders, not boxes. Every scattered archetype is radially symmetric about
// its own axis except the crate, and a cylinder needs no yaw and therefore no
// trig — the L1 wall bans libm outright, and the yaw LUT would otherwise have
// to be dragged into a test that runs per body per tick. The one archetype
// that genuinely is a box list with a hole in it, the shelter, is NOT given a
// volume here; see `OCCUPANT_R_M`'s note on index 10.

/// The shelter's fourteen boxes in the slot's LOCAL frame, as
/// `[cx, cy, cz, sx, sy, sz]` — center and FULL size, meters, ground at
/// y = 0 and the doorway on +Z.
///
/// A row-for-row mirror of `web/src/props.js`'s `HAVEN_SHELTER_PARTS` minus
/// the part name, and `ci/haven_shelter.mjs` held the two equal number for
/// number. **Both went with the browser client, so this table is unmirrored
/// and ungated now.** That gate was the whole reason this is a table rather
/// than a shape:
/// a building is the one occupant whose volume cannot be checked by eye
/// against its mesh, because the interesting part is the hole in it. Drift
/// here is not a wrong radius, it is a doorway the client draws and the
/// server walls off — the positional-payload failure `CLAUDE.md` records,
/// with the two halves in different languages.
///
/// Local +Z is the direction `yaw_lut::yaw_dir` hands back for the slot's
/// yaw, which is the same convention `terrain.js` rotates the mesh by, so the
/// two frames agree by construction rather than by comment.
pub const SHELTER_BOXES: [[f32; 6]; 14] = [
    [0.0, -0.6, 0.0, 7.0, 1.6, 7.0], // plinth  — FLOOR, see SHELTER_FLOOR_IX
    [0.0, 2.0, -2.9, 6.2, 3.6, 0.4], // wall-back
    [-2.9, 2.0, 0.0, 0.4, 3.6, 5.4], // wall-left
    [2.9, 2.0, 0.0, 0.4, 3.6, 5.4],  // wall-right
    [-2.15, 2.0, 2.9, 1.9, 3.6, 0.4], // jamb-left
    [2.15, 2.0, 2.9, 1.9, 3.6, 0.4], // jamb-right
    [0.0, 3.4, 2.9, 2.4, 0.8, 0.4],  // lintel
    [0.0, 4.0, 0.0, 7.0, 0.4, 7.0],  // roof
    [-2.9, 2.8, -2.9, 0.7, 5.2, 0.7], // post-nw
    [2.9, 2.8, -2.9, 0.7, 5.2, 0.7], // post-ne
    [-2.9, 2.8, 2.9, 0.7, 5.2, 0.7], // post-sw
    [2.9, 2.8, 2.9, 0.7, 5.2, 0.7],  // post-se
    [0.0, 6.4, -1.4, 2.2, 4.8, 2.2], // tower
    [0.0, 9.0, -1.4, 2.8, 0.4, 2.8], // tower-cap
];

/// The plinth's row. It is FLOOR, not wall, and `slot_blocks` skips it.
///
/// A 7 × 7 box spanning y ∈ [−1.4, 0.2] would otherwise seal the building
/// from the outside: a body standing on pad ground has its feet at 0.0, which
/// overlaps that interval, so the "walls" a player met would be the floor's
/// rim and the doorway would never be reachable. Standing ON a thing is the
/// ground query's business and this predicate is the wall query.
///
/// The exception is structural rather than a threshold, so it cannot drift
/// onto a wall: the const block below asserts this box's top is exactly the
/// lowest bottom of every other box — the plinth is, by measurement, the
/// thing the walls stand on. Widen it into a wall and it stops being the
/// floor line and the build stops.
///
/// The ground-query half of the seam is [`slot_ground`] (deploy collision
/// v0): the blocking loop skips this row, the ground loop reads it, so the
/// plinth is a floor a body steps onto rather than a kerb it sinks into —
/// `tests/solid_deploy.rs` walks it.
pub const SHELTER_FLOOR_IX: usize = 0;

/// Bounding radius of the shelter's boxes about the slot, meters — the
/// broad-phase reject before the fourteen-box loop, and the value
/// `OCCUPANT_R_M` publishes for `HavenShelter`.
///
/// The widest boxes are the 7 × 7 plinth and roof, so this is their
/// half-diagonal, 3.5·√2, rounded UP: erring outward costs one extra box
/// loop, erring inward drops a wall. The const block proves the rounding went
/// the right way by squared compare, which needs no `sqrt` in a const.
pub const SHELTER_CORNER_R_M: f32 = 4.9498;

/// Height of the shelter's tallest point above its own ground, meters —
/// `props.js`'s `HAVEN_SHELTER_PEAK`, and `OCCUPANT_TOP_M`'s row 10.
pub const SHELTER_PEAK_M: f32 = 9.2;

/// The lesser tier's greybox, as a box list on `SHELTER_BOXES`' terms:
/// `[cx, cy, cz, sx, sy, sz]`, center and full size, in the slot's own frame,
/// y measured from the slot's ground. `web/src/props.js` held the same nine
/// rows as `WAYSTATION_CANOPY_PARTS` and `ci/waystation_canopy.mjs` refused a
/// drift between them; both went with the browser client, so nothing refuses a
/// drift now.
///
/// **It is an open canopy because it must not be a second shelter.**
/// `NOW.md` §4b states the rule — "a second copy of `HAVEN_SHELTER` makes the
/// tiers look identical" — and a silhouette is what a player reads at 300 m,
/// where a smaller copy of the same mass is not a second thing, it is the
/// same thing nearer or further. So the two differ in the axis that survives
/// distance rather than in size: the pad is an enclosed 7 m block with a
/// tower to 9.2 m — a solid mass with a spire — and this is four thin posts
/// under two stacked plates, 4.1 m at its finial, with no wall above knee
/// height on three of its four sides. One is opaque and vertical; the other
/// is transparent and horizontal. Nothing about them reads the same, and the
/// const block below holds the numbers apart rather than the prose.
///
/// The deck's top is exactly 0.0 — flush with the slot's ground, not a
/// plinth. `SHELTER_FLOOR_IX`'s doc records what the pad's 0.2 m step costs
/// today: nothing makes a body stand on it, so it reads as a kerb a player
/// sinks into, and the ground query that would fix it is the systems lane's
/// `collide.rs`. Repeating a known defect at a second site to gain 0.1 m of
/// visible edge is not a trade; the deck is a hardstanding, and on ground
/// that is *found* flat rather than carved (TERRAIN.md §8, still unbuilt) it
/// will show its rim on the low side anyway.
pub const WAYSTATION_CANOPY_BOXES: [[f32; 6]; 9] = [
    [0.0, -0.25, 0.0, 5.2, 0.5, 5.2], // deck — FLOOR, see WAYSTATION_CANOPY_FLOOR_IX
    [-2.2, 1.5, -2.2, 0.36, 3.0, 0.36], // post-nw
    [2.2, 1.5, -2.2, 0.36, 3.0, 0.36], // post-ne
    [-2.2, 1.5, 2.2, 0.36, 3.0, 0.36], // post-sw
    [2.2, 1.5, 2.2, 0.36, 3.0, 0.36], // post-se
    [0.0, 0.55, -2.2, 4.4, 1.1, 0.36], // parapet — the one solid side, knee high
    [0.0, 3.15, 0.0, 5.6, 0.3, 5.6],  // eave  — the wide lower plate
    [0.0, 3.55, 0.0, 3.6, 0.5, 3.6],  // cap   — the narrow upper plate
    [0.0, 3.95, 0.0, 0.5, 0.3, 0.5],  // finial
];

/// The deck's row. FLOOR, not wall, and the narrow phase skips it — the same
/// exception `SHELTER_FLOOR_IX` carries and for the same reason, held to the
/// same structural test by `boxes_floor_top_is_lowest_wall_bottom`.
///
/// It matters less here than at the pad, because a canopy with no walls
/// cannot be sealed by its own floor. It is still marked, because "this box
/// is the thing the posts stand on" is a claim the const block can check and
/// a comment cannot.
pub const WAYSTATION_CANOPY_FLOOR_IX: usize = 0;

/// The parapet's row — the canopy's only solid side, and the only box in the
/// table a standing body can be stopped by that is not a post. Named because
/// the const block asserts its height, and an index written as `5` in an
/// assert is a claim about whatever row 5 happens to be next week.
pub const WAYSTATION_CANOPY_PARAPET_IX: usize = 5;

/// Ceiling on the parapet's top, meters: what "the solid side is knee high"
/// means as a number.
///
/// Derived from the body the sim already has rather than picked. A capsule is
/// `collide::CAPSULE_HEIGHT_M` tall, and a wall a player can see over is one
/// their eyes clear — so the bar is a fraction of that height, and the
/// fraction is the one the pad's own geometry already states: the shelter's
/// doorway is 2.4 m of opening under a 3.6 m wall, so two thirds of a
/// dimension is what this building kit calls "open". Two thirds of 1.7 m is
/// 1.133 m, and the parapet's 1.1 m top sits under it.
///
/// It is a wall, not a threshold: raise the parapet into something a body
/// cannot see over and the canopy has become a shed, which is the one thing
/// `NOW.md` §4b says it must not be, and the build stops here rather than in
/// a frame. (knob, DECISIONS.md §open: waystation canopy v0.)
pub const WAYSTATION_CANOPY_PARAPET_MAX_M: f32 = crate::collide::CAPSULE_HEIGHT_M * (2.0 / 3.0);

/// Bounding radius of the canopy's boxes about the slot, meters — the broad
/// phase before the nine-box loop, and `OCCUPANT_R_M`'s row 12.
///
/// The widest box is the 5.6 m eave, so this is its half-diagonal 2.8·√2 =
/// 3.9598, rounded UP as `SHELTER_CORNER_R_M` is: erring outward costs one
/// extra box loop, erring inward drops a post. The const block proves the
/// rounding went the right way by squared compare.
pub const WAYSTATION_CANOPY_R_M: f32 = 3.96;

/// Height of the canopy's tallest point above its own ground, meters —
/// `props.js`'s `WAYSTATION_CANOPY_PEAK`, and `OCCUPANT_TOP_M`'s row 12.
pub const WAYSTATION_CANOPY_PEAK_M: f32 = 4.1;

/// A road sign, on `SHELTER_BOXES`' terms: a post and the plate on it.
/// Local +Z is the plate's normal, so a sign seated with the road's own yaw
/// faces the traffic. The plate's underside is the standing capsule's head
/// height, so a body walks under it and is stopped only by the post.
pub const ROAD_SIGN_BOXES: [[f32; 6]; 2] = [
    [0.0, 1.1, 0.0, 0.08, 2.2, 0.08],  // post
    [0.0, 1.95, 0.05, 0.9, 0.5, 0.03], // plate
];
/// Bounding radius of `ROAD_SIGN_BOXES`: the plate's far corner, rounded up.
pub const ROAD_SIGN_R_M: f32 = 0.4547;
/// The plate's top.
pub const ROAD_SIGN_PEAK_M: f32 = 2.2;

/// A junk pile's wrecked car, wheels gone and sat on the ground. Local +Z is
/// its length, so a car seated with the road's yaw is parked along it. A
/// body can climb onto it (`slot_ground` reads the boxes).
pub const CAR_WRECK_BOXES: [[f32; 6]; 3] = [
    [0.0, 0.35, 0.0, 1.7, 0.7, 4.0],  // body
    [0.0, 1.05, -0.2, 1.5, 0.7, 2.1], // cabin
    [0.0, 1.45, -0.3, 1.4, 0.1, 1.7], // caved-in roof
];
/// Bounding radius of `CAR_WRECK_BOXES`: the body's corner, rounded up.
pub const CAR_WRECK_R_M: f32 = 2.1732;
/// The roof's top.
pub const CAR_WRECK_PEAK_M: f32 = 1.5;
/// How far a wreck's centre must stand off the coast ring's carriageway
/// edge, metres: its half-width plus what the yaw jitter swings the corners.
pub const JUNK_CAR_CLEAR_M: f32 = 1.3;

/// A tyre stack's height: over a crouched body (`CROUCH_HEIGHT_M` 1.05),
/// under a standing one.
pub const TIRE_STACK_TOP_M: f32 = 1.2;

/// `|v|` in a const context, which `f32::abs` is not. Sign flip only — no
/// libm, nothing outside the L1 float set.
const fn abs_const(v: f32) -> f32 {
    if v < 0.0 {
        -v
    } else {
        v
    }
}

// The three rules every greybox box-list obeys, written once and applied to
// each table by the const block below. Shared rather than copied per table
// on purpose: these are not a tier's *design*, which is allowed to diverge
// (`waystation_ring_phase`'s doc says why the placement searches are not
// shared), they are what makes a list of six floats a building at all. A
// second table that got its own copy of these loops would be checked by
// whatever the copy happened to say, which is how the second one drifts.

/// Distance between the floor box's top and the lowest bottom of every other
/// box, meters. Zero means the walls stand ON the floor — the structural form
/// of the floor exception, and the reason it cannot silently widen onto a
/// wall. Also asserts, in passing, that every box has positive size in all
/// three axes, because a box that does not is not one.
const fn boxes_floor_gap(boxes: &[[f32; 6]], floor_ix: usize) -> f32 {
    let floor_top = boxes[floor_ix][1] + boxes[floor_ix][4] * 0.5;
    let mut lowest_wall = f32::MAX;
    let mut b = 0;
    while b < boxes.len() {
        assert!(boxes[b][3] > 0.0 && boxes[b][4] > 0.0 && boxes[b][5] > 0.0);
        if b != floor_ix {
            let bottom = boxes[b][1] - boxes[b][4] * 0.5;
            if bottom < lowest_wall {
                lowest_wall = bottom;
            }
        }
        b += 1;
    }
    abs_const(floor_top - lowest_wall)
}

/// True if `r` really does contain every box's far corner — the broad phase
/// rejecting nothing the narrow phase would have accepted. Squared, because
/// `sqrt` is not const, and because the squared form is the acceptance test
/// rather than an optimization of one (`reference/SPAWN.md` §9.4).
const fn boxes_corner_fits(boxes: &[[f32; 6]], r: f32) -> bool {
    let mut c = 0;
    while c < boxes.len() {
        let ex = abs_const(boxes[c][0]) + boxes[c][3] * 0.5;
        let ez = abs_const(boxes[c][2]) + boxes[c][5] * 0.5;
        if ex * ex + ez * ez > r * r {
            return false;
        }
        c += 1;
    }
    true
}

/// The tallest box's top — so a published peak is a measurement of the table
/// and not a number standing beside it.
const fn boxes_peak(boxes: &[[f32; 6]]) -> f32 {
    let mut peak = 0.0f32;
    let mut p = 0;
    while p < boxes.len() {
        let top = boxes[p][1] + boxes[p][4] * 0.5;
        if top > peak {
            peak = top;
        }
        p += 1;
    }
    peak
}

/// Blocking radius per `Occupant`, meters, at a slot `scale` of 1.0.
///
/// Read off the client's authored geometry (`web/src/props.js` `ARCHETYPES`)
/// rather than chosen, because the defect being fixed is walking through
/// drawn geometry: the rule is the mesh's maximum horizontal extent, so the
/// server never lets a body reach a triangle the client is rendering. Erring
/// outward blocks a little air at a dodecahedron's flats; erring inward is
/// the bug. (knob, DECISIONS.md §open: occupant volume v0.)
///
/// Indexed by `Occupant as usize`, so the array is 13 long and three entries
/// are structural rather than tuned:
///
/// - **8 is the client's felled-pine stump**, which is not a sim occupant at
///   all — the enum skips the discriminant and this table keeps the hole, for
///   the reason the enum states: the two tables stay aligned by construction
///   or they drift silently.
/// - **10, the haven shelter, is a BROAD PHASE, not the volume.** Its real
///   volume is `SHELTER_BOXES` — a wall list with a doorway in it, the one
///   shape a radius cannot express, because a cylinder either seals the
///   entrance or blocks nothing. This row is the bounding circle that rejects
///   the fourteen-box loop cheaply, so it is the only row that is deliberately
///   wider than what it blocks: inside it, `slot_blocks` asks the boxes.
/// - **12, the waystation canopy, is the same** — a broad phase over
///   `WAYSTATION_CANOPY_BOXES`. Four posts and two overhead plates are even
///   less like a cylinder than the shelter is: the disc a radius would block
///   is almost entirely the open bays between the posts.
///
/// The bush is the third zero and the only one that is a design call: a bush
/// you cannot push through is a wall you cannot see over, which is worse than
/// no bush. It reads as cover and costs nothing to cross, which is what the
/// reference does with the same prop.
///
/// **Every row is held to the mesh by `crates/client/tests/greybox.rs`**,
/// which builds the archetype's real mesh through `props::archetype_mesh` and
/// measures its vertices. ⚠ This paragraph used to cite
/// `ci/occupant_volume.mjs` and say "nothing in the Rust workspace can see a
/// triangle, so the asserts below prove only that this file agrees with
/// itself" — that gate went with the browser client and the sentence stayed,
/// which is the dead-citation failure `CLAUDE.md` warns about: the doc read as
/// covered while nothing checked it. It is covered again, in Rust, and the
/// claim is now the stronger one — every row is measured against the drawn
/// mesh in BOTH directions, so a row wider than what it blocks reddens the
/// gate rather than becoming an invisible collision skirt.
///
/// The old gate found the `CrateSlot` row inward — it read 0.68 against a
/// measured half-diagonal of 0.680074, so it is 0.6801 now. The new one found
/// the three generated blobs the same way and larger: `blob_mesh` displaces
/// vertices INWARD from its nominal radius, so rows written off the nominal
/// ("DodecahedronGeometry(1.5)") blocked up to 0.39 m wider than anything a
/// player could see. Those rows are the measured bounds now (operator,
/// 2026-08-10), and the gate holds them there.
///
/// **The barrel is the third correction and it came from outside the tree.**
/// Row 7 read 0.45 and cited `CylinderGeometry(0.45, 0.45, 0.95)` — the
/// deleted browser client's geometry, a guess carried forward — and 0.9 m
/// across by 0.95 tall is near-spherical where a 55-gallon drum is half again
/// taller than it is wide. It was the measured object, 0.585 m across by
/// 0.88 tall, and that read small beside a Rust-sized player; it grew 12/11
/// on 2026-10-17 and still read small, so a quarter more on 2026-10-20:
/// **0.798 m across by 1.2 tall**, so 0.798/2 here, 1.2 in
/// `OCCUPANT_TOP_M`, and the client's
/// `archetype_lift` set to the half-height so the drum's base is the slot's
/// ground. Two independent sources agree on the pair — the reference set's
/// `barrelroad`, and Meshy's `auto_size` vision estimate, which returned it
/// unprompted (`DECISIONS.md` §open, barrel proportions v1). The mesh could
/// not move without this row: `greybox.rs` refuses a mesh narrower than the
/// volume, because an invisible collision skirt is a player passing through
/// geometry — so the pair moved in one commit and `test_replay`'s golden
/// moved with it.
pub const OCCUPANT_R_M: [f32; 32] = [
    0.0, // None
    // Tree — the TRUNK, not the canopy, measured off the drawn bark mesh at
    // its base by `client/tests/tree.rs`. **It read 0.26 until 2026-08-17,
    // citing `CylinderGeometry(0.13, 0.26)`** — three.js, i.e. the bottom
    // radius of the BROWSER client's hand-authored cone pine, a mesh that no
    // longer exists. The native client draws `bevy_procedural_tree` output
    // (~0.19 m pine, 0.2398 m broadleaf), so the sim was blocking a cylinder
    // up to 0.11 m proud of the bark at chest height: an invisible skirt,
    // reported from play as a trunk standing to the side of the thing that
    // stopped you. Nobody re-measured it when the mesh was replaced, and the
    // gate that holds every other row to its mesh **excused** this one on a
    // claim about a test that did not check it (`greybox.rs::excused`).
    //
    // The base, because a trunk tapers upward and is therefore widest there
    // inside the capsule's band. The LIMBS are deliberately outside this and
    // always will be — they reach 0.86 m on a pine and 2.38 m on a broadleaf
    // within the same band, and a cylinder covering them would seal a forest
    // meant to be walked through. A tree is the one archetype whose drawn
    // geometry intentionally exceeds its collision; `tree.rs`'s two gates say
    // so in both directions.
    //
    // **Unchanged when the trees tripled in height (2026-10-13)**: the 42 m
    // pine is drawn on the same trunk, a tall slim pine's, so a body stops
    // where it always did.
    0.2398,
    // The three ore nodes share one mesh, so they share one measurement:
    // `blob_mesh(1.0, 0.46, …)` reaches 0.914739 m, NOT the nominal 1.0 —
    // the jitter displaces inward. Rounded outward at 4 dp, the convention
    // `SHELTER_CORNER_R_M` states: erring outward costs a wasted narrow-phase
    // test, erring inward lets a body stand inside the mesh.
    0.9148,             // StoneNode  — measured off blob_mesh(1.0, 0.46)
    0.9148,             // MetalNode  — the same mesh
    0.9148,             // SulfurNode — the same mesh
    0.0,                // Bush — deliberately passable
    1.1145,             // Rock — measured off blob_mesh(1.5, 0.52); nominal was 1.5
    0.3989,             // BarrelSlot — the drum is 0.798 m across, so 0.798/2
    0.0,                // 8: the client's stump. Not a sim occupant; the hole is the point.
    0.6801,             // CrateSlot — BoxGeometry(1.1, 0.8) half-diagonal, 0.55/0.4 in xz
    SHELTER_CORNER_R_M, // HavenShelter — broad phase; SHELTER_BOXES is the volume
    0.5701,             // CacheSlot — BoxGeometry(0.9, 0.55, 0.7) half-diagonal, 0.45/0.35 in xz
    // WaystationCanopy — broad phase, like row 10; WAYSTATION_CANOPY_BOXES is
    // the volume. A canopy is the other shape a radius cannot express: a
    // cylinder here would seal four open bays a player is meant to walk into.
    WAYSTATION_CANOPY_R_M,
    0.6801,        // GreenCrate — the crate's box
    0.6801,        // BlueCrate
    0.6801,        // EliteCrate
    0.3989,        // OilBarrel — the barrel's drum
    ROAD_SIGN_R_M, // RoadSign — broad phase; ROAD_SIGN_BOXES is the volume
    0.5831,        // FoodCrate — BoxGeometry(1.0, 0.4, 0.6) half-diagonal
    CAR_WRECK_R_M, // CarWreck — broad phase; CAR_WRECK_BOXES is the volume
    0.42,          // TireStack — the tyre's outer radius
    0.0,           // Hemp — passable, like the bush
    0.0,           // Shrub — passable, like the bush
    0.0,           // StonePile — a pickup, passable
    0.0,           // WoodPile
    0.0,           // MetalPile
    0.0,           // SulfurPile
    0.0,           // MushroomPatch
    SAGUARO_R_M,   // Cactus — broad phase; the trunk and SAGUARO_ARM_BOXES are the volume
    0.0,           // WildCorn — passable, like hemp
    0.0,           // WildPumpkin
    VAULT_R_M,     // Vault — broad phase; VAULT_BOXES is the volume
];

/// How high above the slot's own ground each occupant blocks, meters, at a
/// slot `scale` of 1.0.
///
/// Also read off `ARCHETYPES`, where a row's `lift` is the mesh's half-height
/// and therefore the offset that sets it ON the ground: a top is `lift` plus
/// the geometry's half-extent in y. The nodes are lifted less than their own
/// radius on purpose — a dodecahedron of radius 1 lifted 0.5 is buried half a
/// meter so it reads as embedded rather than dropped — so their tops are 1.5
/// and not 2.0.
///
/// The tree is solid to 33 m, the broadleaf's drawn apex (the pine is drawn
/// 42 m; the shortest wins, so nothing invisible blocks above a broadleaf).
/// The palm is its own, shorter ([`PALM_TOP_M`], through [`slot_volume`]).
/// It was the 5.7 m pine trunk, and arrows and roof-standers went straight
/// through the upper half.
pub const OCCUPANT_TOP_M: [f32; 32] = [
    0.0,  // None
    33.0, // Tree — the broadleaf's drawn height; the palm is `PALM_TOP_M`
    // `lift + the mesh's own max y`, measured, not `lift + the nominal
    // radius` — the same correction the radii above take, and for the same
    // reason: the blob never reaches its nominal radius in any axis.
    1.1269,         // StoneNode  — lift 0.5 + 0.626858; was 1.5 off the nominal
    1.1269,         // MetalNode
    1.1269,         // SulfurNode
    0.0,            // Bush
    1.5403,         // Rock — lift 0.55 + 0.990298; was 2.05 off the nominal
    1.2,            // BarrelSlot — lift 0.6 + half-height 0.6
    0.0,            // 8: the stump
    0.8,            // CrateSlot — lift 0.4 + half-height 0.4
    SHELTER_PEAK_M, // HavenShelter — tower-cap at 9.0 + 0.2
    0.55,           // CacheSlot — lift 0.275 + half-height 0.275
    // WaystationCanopy — the finial's top at 3.95 + 0.15. The plates
    // overhead are inside this interval and a standing body is not; the box
    // loop is what lets a player walk under them.
    WAYSTATION_CANOPY_PEAK_M,
    0.8,              // GreenCrate
    0.8,              // BlueCrate
    0.8,              // EliteCrate
    1.2,              // OilBarrel
    ROAD_SIGN_PEAK_M, // RoadSign — the plate's top
    0.4,              // FoodCrate — lift 0.2 + half-height 0.2
    CAR_WRECK_PEAK_M, // CarWreck — the roof
    TIRE_STACK_TOP_M, // TireStack
    0.0,              // Hemp
    0.0,              // Shrub
    0.0,              // StonePile
    0.0,              // WoodPile
    0.0,              // MetalPile
    0.0,              // SulfurPile
    0.0,              // MushroomPatch
    CACTUS_TOP_M,     // Cactus
    0.0,              // WildCorn
    0.0,              // WildPumpkin
    VAULT_TOP_M,      // Vault — the block's top
];

/// Widest scale `scatter` can hand a slot. Both draws top out at
/// `... + 255 * (span/255)` = 1.1 ([`slot_scale`]), so this is the exact
/// supremum and not a rounded one.
pub const SLOT_SCALE_MAX: f32 = 1.1;

/// Trees come in two sizes (tree size classes v0) — the reference's
/// `_small` and `_large` populations over the same ground
/// (`reference/FORESTS.md` §4). This share of the scale byte is the small
/// class, out of 256: about 30 %.
pub const TREE_SMALL_BYTES: u8 = 77;
/// The small class's scale span, and the large class's.
pub const TREE_SMALL_SCALE: (f32, f32) = (0.6, 0.78);
pub const TREE_LARGE_SCALE: (f32, f32) = (0.95, SLOT_SCALE_MAX);
/// The mean tree scale over the byte, so a tree's wood can be its share of
/// it and the island's wood stays what it was before the split
/// (`gather::tree_wood_pm`). `tests/forest.rs` re-derives it.
pub const TREE_SCALE_MEAN: f32 = 0.9242;

/// A slot's scale from its scale byte: a tree's size class, or anything
/// else's ±10 % wobble.
pub fn slot_scale(occupant: Occupant, b: u8) -> f32 {
    if occupant != Occupant::Tree {
        return 0.9 + b as f32 * (0.2 / 255.0);
    }
    if b < TREE_SMALL_BYTES {
        let (lo, hi) = TREE_SMALL_SCALE;
        lo + b as f32 * ((hi - lo) / (TREE_SMALL_BYTES - 1) as f32)
    } else {
        let (lo, hi) = TREE_LARGE_SCALE;
        let n = (255 - TREE_SMALL_BYTES) as f32;
        lo + (b - TREE_SMALL_BYTES) as f32 * ((hi - lo) / n)
    }
}

/// Cells either side of a body's own that can hold a slot touching it.
///
/// One, and the const block below proves it rather than asserting it by eye.
/// The invariant is that **every slot lies inside its own cell** — a drawn
/// slot by its ±3 m jitter, an authored one because `scatter` only returns it
/// for the cell its position falls in — so a body and a slot are each within
/// half a cell of their own centers, and two cells more than one apart are
/// `CELL_SIZE` beyond touching. While the widest reach any slot has,
/// `max(OCCUPANT_R_M) * SLOT_SCALE_MAX + CAPSULE_RADIUS_M`, stays under
/// `CELL_SIZE`, a 3×3 neighbourhood is not a heuristic — it is complete.
///
/// The shelter is the widest thing in that max at `SHELTER_CORNER_R_M`, and
/// it is the reason the bound is stated as the general one: it eats 5.85 m of
/// the 8 m on its own.
///
/// Published so the movement path does not have to re-derive it, and so that
/// widening an occupant past the margin fails HERE, at the definition, rather
/// than as bodies clipping through the far side of a boulder.
pub const OCCUPANT_PROBE_CELLS: i32 = 1;

/// The volume of an occupant as `(radius, top)`, both meters at a slot
/// `scale` of 1.0 — and the LAW, where the two tables above are its published
/// view for the gates and tests that read them.
///
/// This is an exhaustive `match` rather than an index for a reason that cost
/// a real bug. The const block used to assert `OCCUPANT_R_M.len() == 11` and
/// `HavenShelter as usize == len() - 1` and call itself the guard against
/// adding an occupant without a volume — but **both of those hold on an enum
/// edit and only fail on a table edit**, which is the opposite of what the
/// comment claimed. Adding `Foo = 11` left every assert green, the build
/// succeeded, and the first `Foo` slot probed indexed `OCCUPANT_R_M[11]` and
/// panicked. Not a hypothetical: `examples/terrain_stats.rs` carried a
/// `[0u32; 10]` bucket array through the `HavenShelter = 10` commit and
/// crashed on the first haven cell of every seed, exactly this way.
///
/// A `match` cannot be left behind, because a new variant makes it
/// non-exhaustive and the build stops at the definition — which is the point.
/// It also takes the last unchecked index off the sim path: `slot_blocks`
/// runs per body per tick and now cannot panic on an out-of-range occupant,
/// because it no longer indexes anything.
pub const fn occupant_volume(o: Occupant) -> (f32, f32) {
    match o {
        Occupant::None => (0.0, 0.0),
        // The trunk at its base, measured off the drawn bark by
        // `client/tests/tree.rs`. See `OCCUPANT_R_M`'s row 1 for why it is
        // not the 0.26 a deleted three.js cylinder used to justify.
        Occupant::Tree => (0.2398, 33.0),
        Occupant::StoneNode => (0.9148, 1.1269),
        Occupant::MetalNode => (0.9148, 1.1269),
        Occupant::SulfurNode => (0.9148, 1.1269),
        Occupant::BerryBush => (0.0, 0.0),
        Occupant::Rock => (1.1145, 1.5403),
        Occupant::BarrelSlot => (0.3989, 1.2),
        Occupant::CrateSlot => (0.6801, 0.8),
        Occupant::HavenShelter => (SHELTER_CORNER_R_M, SHELTER_PEAK_M),
        Occupant::CacheSlot => (0.5701, 0.55),
        Occupant::WaystationCanopy => (WAYSTATION_CANOPY_R_M, WAYSTATION_CANOPY_PEAK_M),
        Occupant::GreenCrate | Occupant::BlueCrate | Occupant::EliteCrate => (0.6801, 0.8),
        Occupant::OilBarrel => (0.3989, 1.2),
        Occupant::RoadSign => (ROAD_SIGN_R_M, ROAD_SIGN_PEAK_M),
        Occupant::FoodCrate => (0.5831, 0.4),
        Occupant::CarWreck => (CAR_WRECK_R_M, CAR_WRECK_PEAK_M),
        Occupant::TireStack => (0.42, TIRE_STACK_TOP_M),
        Occupant::Hemp | Occupant::Shrub => (0.0, 0.0),
        Occupant::StonePile
        | Occupant::WoodPile
        | Occupant::MetalPile
        | Occupant::SulfurPile
        | Occupant::MushroomPatch => (0.0, 0.0),
        Occupant::Cactus => (SAGUARO_R_M, CACTUS_TOP_M),
        Occupant::WildCorn | Occupant::WildPumpkin => (0.0, 0.0),
        Occupant::Vault => (VAULT_R_M, VAULT_TOP_M),
    }
}

/// A sealed vault (`Occupant::Vault`), on `SHELTER_BOXES`' terms: one block
/// round a doorway a person walks through, 2.4 m wide, 2.8 m tall and 1.2 m
/// deep, its door in the +Z face. Solid with the door open or shut: what is
/// inside is reached from the threshold.
pub const VAULT_BOXES: [[f32; 6]; 1] = [[0.0, 1.4, 0.0, 2.4, 2.8, 1.2]];
/// Bounding radius of `VAULT_BOXES`: the block's corner, rounded up.
pub const VAULT_R_M: f32 = 1.3417;
/// The block's top.
pub const VAULT_TOP_M: f32 = 2.8;

/// How far a rock or an ore node stands below the ground at its slot on a
/// slope: the ground's fall across its footprint, so its downhill edge meets
/// the hillside instead of floating over it, capped at a third of its height.
///
/// In the slot's `y`, not just the draw. Until 2026-10-06 only the client sank
/// them, so on a hillside the volume stood up to 0.6 m above the drawn rock
/// and a body walking downhill was stopped on its invisible rim with its feet
/// above the stone it could see.
pub fn slope_sink(o: Occupant, slope: f32, scale: f32) -> f32 {
    match o {
        Occupant::StoneNode | Occupant::MetalNode | Occupant::SulfurNode | Occupant::Rock => {
            let (r, top) = occupant_volume(o);
            (slope * r * scale).min(top * scale / 3.0)
        }
        _ => 0.0,
    }
}

/// Whether a body walks onto this occupant's top when it is within a step of
/// its feet, the way it walks onto a formation block, rather than being
/// stopped by its side. Rocks and nodes: on a hillside their uphill edge is
/// barely proud of the ground.
pub const fn steppable(o: Occupant) -> bool {
    matches!(
        o,
        Occupant::StoneNode | Occupant::MetalNode | Occupant::SulfurNode | Occupant::Rock
    )
}

const _: () = {
    // The published tables ARE the match, row for row. Written out rather
    // than looped because a loop would need the variant list this file is
    // trying not to keep twice; here the compiler checks the pairing and the
    // match checks the completeness.
    assert!(OCCUPANT_R_M.len() == 32 && OCCUPANT_TOP_M.len() == 32);
    // Index 8 is the client's stump and has no variant, so it is the one row
    // the match cannot speak for; it is a hole and stays zero.
    assert!(OCCUPANT_R_M[8] == 0.0 && OCCUPANT_TOP_M[8] == 0.0);
    assert!(occupant_volume(Occupant::None).0 == OCCUPANT_R_M[0]);
    assert!(occupant_volume(Occupant::Tree).0 == OCCUPANT_R_M[1]);
    assert!(occupant_volume(Occupant::StoneNode).0 == OCCUPANT_R_M[2]);
    assert!(occupant_volume(Occupant::MetalNode).0 == OCCUPANT_R_M[3]);
    assert!(occupant_volume(Occupant::SulfurNode).0 == OCCUPANT_R_M[4]);
    assert!(occupant_volume(Occupant::BerryBush).0 == OCCUPANT_R_M[5]);
    assert!(occupant_volume(Occupant::Rock).0 == OCCUPANT_R_M[6]);
    assert!(occupant_volume(Occupant::BarrelSlot).0 == OCCUPANT_R_M[7]);
    assert!(occupant_volume(Occupant::CrateSlot).0 == OCCUPANT_R_M[9]);
    assert!(occupant_volume(Occupant::HavenShelter).0 == OCCUPANT_R_M[10]);
    assert!(occupant_volume(Occupant::CacheSlot).0 == OCCUPANT_R_M[11]);
    assert!(occupant_volume(Occupant::WaystationCanopy).0 == OCCUPANT_R_M[12]);
    assert!(occupant_volume(Occupant::None).1 == OCCUPANT_TOP_M[0]);
    assert!(occupant_volume(Occupant::Tree).1 == OCCUPANT_TOP_M[1]);
    assert!(occupant_volume(Occupant::StoneNode).1 == OCCUPANT_TOP_M[2]);
    assert!(occupant_volume(Occupant::MetalNode).1 == OCCUPANT_TOP_M[3]);
    assert!(occupant_volume(Occupant::SulfurNode).1 == OCCUPANT_TOP_M[4]);
    assert!(occupant_volume(Occupant::BerryBush).1 == OCCUPANT_TOP_M[5]);
    assert!(occupant_volume(Occupant::Rock).1 == OCCUPANT_TOP_M[6]);
    assert!(occupant_volume(Occupant::BarrelSlot).1 == OCCUPANT_TOP_M[7]);
    assert!(occupant_volume(Occupant::CrateSlot).1 == OCCUPANT_TOP_M[9]);
    assert!(occupant_volume(Occupant::HavenShelter).1 == OCCUPANT_TOP_M[10]);
    assert!(occupant_volume(Occupant::CacheSlot).1 == OCCUPANT_TOP_M[11]);
    assert!(occupant_volume(Occupant::WaystationCanopy).1 == OCCUPANT_TOP_M[12]);
    assert!(occupant_volume(Occupant::GreenCrate).0 == OCCUPANT_R_M[13]);
    assert!(occupant_volume(Occupant::BlueCrate).0 == OCCUPANT_R_M[14]);
    assert!(occupant_volume(Occupant::EliteCrate).0 == OCCUPANT_R_M[15]);
    assert!(occupant_volume(Occupant::GreenCrate).1 == OCCUPANT_TOP_M[13]);
    assert!(occupant_volume(Occupant::BlueCrate).1 == OCCUPANT_TOP_M[14]);
    assert!(occupant_volume(Occupant::EliteCrate).1 == OCCUPANT_TOP_M[15]);
    assert!(occupant_volume(Occupant::OilBarrel).0 == OCCUPANT_R_M[16]);
    assert!(occupant_volume(Occupant::RoadSign).0 == OCCUPANT_R_M[17]);
    assert!(occupant_volume(Occupant::FoodCrate).0 == OCCUPANT_R_M[18]);
    assert!(occupant_volume(Occupant::CarWreck).0 == OCCUPANT_R_M[19]);
    assert!(occupant_volume(Occupant::TireStack).0 == OCCUPANT_R_M[20]);
    assert!(occupant_volume(Occupant::OilBarrel).1 == OCCUPANT_TOP_M[16]);
    assert!(occupant_volume(Occupant::RoadSign).1 == OCCUPANT_TOP_M[17]);
    assert!(occupant_volume(Occupant::FoodCrate).1 == OCCUPANT_TOP_M[18]);
    assert!(occupant_volume(Occupant::CarWreck).1 == OCCUPANT_TOP_M[19]);
    assert!(occupant_volume(Occupant::TireStack).1 == OCCUPANT_TOP_M[20]);
    assert!(occupant_volume(Occupant::Hemp).0 == OCCUPANT_R_M[21]);
    assert!(occupant_volume(Occupant::Shrub).0 == OCCUPANT_R_M[22]);
    assert!(occupant_volume(Occupant::Hemp).1 == OCCUPANT_TOP_M[21]);
    assert!(occupant_volume(Occupant::Shrub).1 == OCCUPANT_TOP_M[22]);
    assert!(occupant_volume(Occupant::Cactus).0 == OCCUPANT_R_M[28]);
    assert!(occupant_volume(Occupant::Cactus).1 == OCCUPANT_TOP_M[28]);
    assert!(occupant_volume(Occupant::WildCorn).0 == OCCUPANT_R_M[29]);
    assert!(occupant_volume(Occupant::WildCorn).1 == OCCUPANT_TOP_M[29]);
    assert!(occupant_volume(Occupant::WildPumpkin).0 == OCCUPANT_R_M[30]);
    assert!(occupant_volume(Occupant::WildPumpkin).1 == OCCUPANT_TOP_M[30]);
    assert!(occupant_volume(Occupant::Vault).0 == OCCUPANT_R_M[31]);
    assert!(occupant_volume(Occupant::Vault).1 == OCCUPANT_TOP_M[31]);
    // The lesser tier's container is the lesser silhouette, and it is a
    // structural claim rather than a taste one: the two tiers must be
    // distinguishable at the range either is legible from, and a player who
    // cannot tell them apart cannot make the detour decision the gradient
    // exists to create.
    assert!(OCCUPANT_R_M[11] < OCCUPANT_R_M[9] && OCCUPANT_TOP_M[11] < OCCUPANT_TOP_M[9]);

    // --- the shelter's boxes ------------------------------------------
    //
    // The floor exception is structural: the plinth's top is exactly the
    // lowest bottom of every other box, which is what "the walls stand on
    // it" means as a number. Thicken the plinth into something a body should
    // meet and it stops being the floor line, and this stops the build
    // rather than silently sealing the doorway from outside.
    // Tolerance because the two sides are different float paths to the same
    // 0.2 m (`-0.6 + 1.6/2` against `2.0 - 3.6/2`), not because the rule is
    // approximate: 0.1 mm is four orders below the centimetres any real edit
    // to the plinth or the wall base would move it.
    assert!(boxes_floor_gap(&SHELTER_BOXES, SHELTER_FLOOR_IX) < 1.0e-4);
    assert!(boxes_corner_fits(&SHELTER_BOXES, SHELTER_CORNER_R_M));
    assert!(boxes_peak(&SHELTER_BOXES) == SHELTER_PEAK_M);

    // --- the canopy's boxes, on exactly the same three rules --------------
    assert!(boxes_floor_gap(&WAYSTATION_CANOPY_BOXES, WAYSTATION_CANOPY_FLOOR_IX) < 1.0e-4);
    assert!(boxes_corner_fits(
        &WAYSTATION_CANOPY_BOXES,
        WAYSTATION_CANOPY_R_M
    ));
    assert!(boxes_peak(&WAYSTATION_CANOPY_BOXES) == WAYSTATION_CANOPY_PEAK_M);

    // --- the roadside junk, on the same broad-phase rules ------------------
    assert!(boxes_corner_fits(&ROAD_SIGN_BOXES, ROAD_SIGN_R_M));
    assert!(boxes_peak(&ROAD_SIGN_BOXES) == ROAD_SIGN_PEAK_M);
    assert!(boxes_corner_fits(&CAR_WRECK_BOXES, CAR_WRECK_R_M));
    assert!(boxes_peak(&CAR_WRECK_BOXES) == CAR_WRECK_PEAK_M);
    // Every box rests on the ground or on another box: nothing floats.
    assert!(CAR_WRECK_BOXES[0][1] - CAR_WRECK_BOXES[0][4] * 0.5 == 0.0);
    assert!(ROAD_SIGN_BOXES[0][1] - ROAD_SIGN_BOXES[0][4] * 0.5 == 0.0);
    assert!(boxes_corner_fits(&VAULT_BOXES, VAULT_R_M));
    assert!(boxes_peak(&VAULT_BOXES) == VAULT_TOP_M);
    assert!(VAULT_BOXES[0][1] - VAULT_BOXES[0][4] * 0.5 == 0.0);
    // The car is parked along the road, so its half-width (with the yaw
    // jitter) is what has to clear the carriageway, not its length.
    assert!(CAR_WRECK_BOXES[0][3] * 0.5 < JUNK_CAR_CLEAR_M);
    // The saguaro's broad phase holds its arms, trunk and ball too.
    assert!(boxes_corner_fits(&SAGUARO_ARM_BOXES, SAGUARO_R_M));
    assert!(boxes_peak(&SAGUARO_ARM_BOXES) <= CACTUS_TOP_M);
    assert!(CACTUS_R_M <= SAGUARO_R_M && BALL_CACTUS_R_M <= SAGUARO_R_M);

    // The two tiers are different SHAPES, not one shape at two sizes, and
    // that is the whole point of the second table (`NOW.md` §4b). Scaling
    // alone would satisfy any per-table check above, so the difference is
    // asserted between them: the canopy is under half the pad's height, and
    // it is WIDER relative to its own height than the pad is — squat against
    // tall, which is the comparison a silhouette at distance actually makes.
    // Shrink this into a small shelter and the build stops here.
    assert!(WAYSTATION_CANOPY_PEAK_M * 2.0 < SHELTER_PEAK_M);
    assert!(WAYSTATION_CANOPY_R_M * SHELTER_PEAK_M > SHELTER_CORNER_R_M * WAYSTATION_CANOPY_PEAK_M);
    // And it is genuinely open: the pad's walls reach the roof, so no box of
    // it clears a standing body, while the canopy's one solid side stops
    // where a player can still see over it and everything above head height
    // is plate. The number is the parapet's top against a bar derived from
    // the body (`WAYSTATION_CANOPY_PARAPET_MAX_M`);
    // `tests/solid.rs::a_body_walks_under_the_canopy_and_the_parapet_stops_it`
    // walks a body through the gap this leaves rather than trusting the
    // arithmetic, and stops it on the parapet in the same test.
    assert!(
        WAYSTATION_CANOPY_BOXES[WAYSTATION_CANOPY_PARAPET_IX][1]
            + WAYSTATION_CANOPY_BOXES[WAYSTATION_CANOPY_PARAPET_IX][4] * 0.5
            < WAYSTATION_CANOPY_PARAPET_MAX_M
    );

    // A volume is a radius AND a height, or it is neither. A radius with no
    // height is a body that stops at nothing; a height with no radius is a
    // shape with no width. The pairing is what `tests/solid.rs` walks.
    let mut i = 0;
    while i < OCCUPANT_R_M.len() {
        assert!((OCCUPANT_R_M[i] > 0.0) == (OCCUPANT_TOP_M[i] > 0.0));
        assert!(OCCUPANT_R_M[i] >= 0.0 && OCCUPANT_TOP_M[i] >= 0.0);
        i += 1;
    }
    // The 3×3 probe is complete, not merely usual. `Rock` is the widest at
    // 1.5; at the widest scale and with a capsule on top that is 2.05 m,
    // against an 8 m cell. Written as the general bound so that raising a
    // radius past the margin fails the build.
    let mut widest = 0.0f32;
    let mut j = 0;
    while j < OCCUPANT_R_M.len() {
        if OCCUPANT_R_M[j] > widest {
            widest = OCCUPANT_R_M[j];
        }
        j += 1;
    }
    assert!(widest * SLOT_SCALE_MAX + crate::collide::CAPSULE_RADIUS_M < CELL_SIZE);
    assert!(OCCUPANT_PROBE_CELLS >= 1);
};

/// Does the slot stop a capsule standing at (`x`, `z`) with its feet at
/// `feet_y`?
///
/// Pure, one slot, no seed and no world: the caller has already resolved the
/// slot, which is the whole point of the seam — `scatter` is far too
/// expensive to run inside a movement step, and a signature that took a seed
/// would invite exactly that.
///
/// Squared distance, so there is no `sqrt` on the path at all.
///
/// The vertical test is an INTERVAL OVERLAP, not a ceiling, and the first
/// draft got that wrong in a way worth recording because it type-checks and
/// reads fine: `feet_y < slot.y + top` alone makes a boulder on a clifftop
/// block a body standing at sea level forty metres beneath it, since a body
/// below the top is "not above" it. A slot occupies `[slot.y, slot.y + top]`
/// and a body occupies `[feet_y, feet_y + capsule_h]`; they stop each other
/// only where those overlap.
///
/// Both ends are half-open at the top and closed at the bottom, which puts
/// the two degenerate cases on the side that matches what a player sees:
/// feet exactly at the top of a crate are standing ON it (the ground query's
/// business, not this one's), and a slot whose base is exactly at the body's
/// head height is overhead clearance rather than a wall. Below the slot's own
/// ground there is nothing to test — that volume is inside the terrain, and
/// the terrain already stops you.
pub fn slot_blocks(
    slot: &Slot,
    x: f32,
    z: f32,
    feet_y: f32,
    capsule_r: f32,
    capsule_h: f32,
) -> bool {
    let (r, top) = slot_volume(slot);
    if r <= 0.0 {
        return false;
    }
    let t = slot.y + top * slot.scale;
    if feet_y >= t || feet_y + capsule_h <= slot.y {
        return false;
    }
    // A body steps up onto a rock top within a step (`slot_ground` holds it
    // there); a short volume (an arrow) is stopped by any of it.
    if steppable(slot.occupant)
        && capsule_h >= crate::movement::STEP_UP
        && t <= feet_y + crate::movement::STEP_UP
    {
        return false;
    }
    // Broad phase, and for every occupant but one it is also the answer.
    let reach = r * slot.scale + capsule_r;
    let dx = x - slot.x;
    let dz = z - slot.z;
    if dx * dx + dz * dz >= reach * reach {
        return false;
    }
    match slot.occupant {
        Occupant::HavenShelter => boxes_block(
            slot,
            &SHELTER_BOXES,
            SHELTER_FLOOR_IX,
            dx,
            dz,
            feet_y,
            capsule_r,
            capsule_h,
        ),
        Occupant::WaystationCanopy => boxes_block(
            slot,
            &WAYSTATION_CANOPY_BOXES,
            WAYSTATION_CANOPY_FLOOR_IX,
            dx,
            dz,
            feet_y,
            capsule_r,
            capsule_h,
        ),
        // No floor row in these three: `usize::MAX` skips nothing.
        Occupant::RoadSign => boxes_block(
            slot,
            &ROAD_SIGN_BOXES,
            usize::MAX,
            dx,
            dz,
            feet_y,
            capsule_r,
            capsule_h,
        ),
        Occupant::CarWreck => boxes_block(
            slot,
            &CAR_WRECK_BOXES,
            usize::MAX,
            dx,
            dz,
            feet_y,
            capsule_r,
            capsule_h,
        ),
        Occupant::Vault => boxes_block(
            slot,
            &VAULT_BOXES,
            usize::MAX,
            dx,
            dz,
            feet_y,
            capsule_r,
            capsule_h,
        ),
        // The saguaro's trunk, then its arms (`SAGUARO_ARM_BOXES`).
        Occupant::Cactus if slot.species != BALL_CACTUS_SPECIES => {
            let trunk = CACTUS_R_M * slot.scale + capsule_r;
            dx * dx + dz * dz < trunk * trunk
                || boxes_block(
                    slot,
                    &SAGUARO_ARM_BOXES,
                    usize::MAX,
                    dx,
                    dz,
                    feet_y,
                    capsule_r,
                    capsule_h,
                )
        }
        _ => true,
    }
}

/// The highest surface of this slot's occupant a capsule at `feet_y` may
/// stand on, or `collide::NO_SURFACE` — `slot_blocks`'s twin, and the
/// `slot_ground` `terrain.rs:1126`'s note and `NOW.md` §0q item 3 named
/// as missing: until it existed a crate top, a boulder top and the
/// shelter's plinth were all drawn geometry a body sank through, because
/// the vertical pass had no occupant surface to snap to.
///
/// "May stand on" is `piece_ground`'s lid rule — a top more than
/// `STEP_UP` above the feet is a wall face, not a floor — which is what
/// keeps a pine's 10 m crown from ever being ground while letting a jump
/// arc land on a barrel. The footprint is the occupant's own grown by
/// `capsule_r`: 0 for a point (a dropped item), the capsule radius for a
/// body — the footprint `slot_blocks` stops that body with, so a body that
/// walks off a crate's edge stays on it until it is clear of it rather than
/// falling down its side half inside it (`kit::ground_local`'s defect).
pub fn slot_ground(slot: &Slot, x: f32, z: f32, feet_y: f32, capsule_r: f32) -> f32 {
    let (r, top) = match slot.occupant {
        // Stood on at its crown, not across its arms' broad phase.
        Occupant::Cactus => cactus_column(slot),
        _ => slot_volume(slot),
    };
    if r <= 0.0 {
        return crate::collide::NO_SURFACE;
    }
    let lid = feet_y + crate::movement::STEP_UP;
    let dx = x - slot.x;
    let dz = z - slot.z;
    match slot.occupant {
        Occupant::HavenShelter => boxes_ground(slot, &SHELTER_BOXES, dx, dz, lid, capsule_r),
        Occupant::WaystationCanopy => {
            boxes_ground(slot, &WAYSTATION_CANOPY_BOXES, dx, dz, lid, capsule_r)
        }
        Occupant::RoadSign => boxes_ground(slot, &ROAD_SIGN_BOXES, dx, dz, lid, capsule_r),
        Occupant::CarWreck => boxes_ground(slot, &CAR_WRECK_BOXES, dx, dz, lid, capsule_r),
        Occupant::Vault => boxes_ground(slot, &VAULT_BOXES, dx, dz, lid, capsule_r),
        _ => {
            let reach = r * slot.scale + capsule_r;
            if dx * dx + dz * dz >= reach * reach {
                return crate::collide::NO_SURFACE;
            }
            let t = slot.y + top * slot.scale;
            if t <= lid {
                t
            } else {
                crate::collide::NO_SURFACE
            }
        }
    }
}

/// Is there an authored roof over a body standing here — the haven's
/// shelter, a waystation's canopy, or a depot building? Weather v0's shelter
/// question ("no roof above them"), asked of the sites the way
/// `collide::roofed` asks it of built slabs: a box answers when the point is
/// inside its footprint and its underside is at or above the body's head,
/// so walls and posts, which start below the head, never do. A site's
/// ground is read only once the point is inside its bounding circle.
pub fn site_roofed(seed: u64, haven: &Haven, x: f32, z: f32, feet_y: f32) -> bool {
    let head = feet_y + crate::collide::CAPSULE_HEIGHT_M;
    let shelter = haven_shelter(haven);
    if boxes_over(
        seed,
        haven,
        &SHELTER_BOXES,
        SHELTER_FLOOR_IX,
        SHELTER_CORNER_R_M,
        shelter,
        x,
        z,
        head,
    ) {
        return true;
    }
    for ws in haven.minor.iter() {
        // The same set `scatter` seats a canopy at.
        if !ws.live || ws.kind == SiteKind::Inland {
            continue;
        }
        let canopy = waystation_canopy(ws);
        if boxes_over(
            seed,
            haven,
            &WAYSTATION_CANOPY_BOXES,
            WAYSTATION_CANOPY_FLOOR_IX,
            WAYSTATION_CANOPY_R_M,
            canopy,
            x,
            z,
            head,
        ) {
            return true;
        }
    }
    crate::depot::roofed(haven, x, z, head)
        || crate::town::roofed(&haven.town, x, z, feet_y)
        || crate::monument::roofed(&haven.ziggurat, x, z, feet_y)
        || crate::lab::roofed(&haven.marks, x, z, feet_y)
}

/// [`site_roofed`] for one authored box list standing at `(sx, sz, yaw)` on
/// its own ground: any box but the floor whose footprint holds the point
/// and whose underside clears `head`.
#[allow(clippy::too_many_arguments)]
fn boxes_over(
    seed: u64,
    haven: &Haven,
    boxes: &[[f32; 6]],
    floor_ix: usize,
    r: f32,
    (sx, sz, yaw): (f32, f32, u8),
    x: f32,
    z: f32,
    head: f32,
) -> bool {
    let (dx, dz) = (x - sx, z - sz);
    if dx * dx + dz * dz > r * r {
        return false;
    }
    // The slot's own y, as `scatter` seats it.
    let sy = ground(seed, haven, sx, sz);
    // World → local, `boxes_ground`'s basis.
    let (s, c) = crate::yaw_lut::yaw_dir((yaw as u16) << 8);
    let lx = dx * c - dz * s;
    let lz = dx * s + dz * c;
    boxes.iter().enumerate().any(|(i, b)| {
        i != floor_ix
            && fabs(lx - b[0]) <= b[3] * 0.5
            && fabs(lz - b[2]) <= b[5] * 0.5
            && sy + b[1] - b[4] * 0.5 >= head
    })
}

/// The box-list half of [`slot_ground`]: the highest box top under a disc of
/// radius `capsule_r` at the point, floor box included — that row is exactly
/// the plinth/deck the blocking loop skips, and standing on it is this
/// function's whole job. The disc is `boxes_block`'s clamp-to-rectangle
/// distance, closed where that one is open, so a body is held up by every
/// box that could stop it.
fn boxes_ground(
    slot: &Slot,
    boxes: &[[f32; 6]],
    dx: f32,
    dz: f32,
    lid: f32,
    capsule_r: f32,
) -> f32 {
    // World → local, `boxes_block`'s inverse basis.
    let (s, c) = crate::yaw_lut::yaw_dir((slot.yaw as u16) << 8);
    let lx = dx * c - dz * s;
    let lz = dx * s + dz * c;
    let mut best = crate::collide::NO_SURFACE;
    let mut i = 0;
    while i < boxes.len() {
        let b = &boxes[i];
        i += 1;
        let hx = b[3] * 0.5 * slot.scale;
        let hz = b[5] * 0.5 * slot.scale;
        let cx = b[0] * slot.scale;
        let cz = b[2] * slot.scale;
        let ex = (fabs(lx - cx) - hx).max(0.0);
        let ez = (fabs(lz - cz) - hz).max(0.0);
        if ex * ex + ez * ez > capsule_r * capsule_r {
            continue;
        }
        let t = slot.y + (b[1] + b[4] * 0.5) * slot.scale;
        if t <= lid && t > best {
            best = t;
        }
    }
    best
}

/// The box-list narrow phase, called only after a greybox's bounding circle
/// has already accepted. `dx`/`dz` are the query's offset from the slot in
/// WORLD axes; this rotates them into the building's frame.
///
/// Takes the table rather than naming one, because there are two now and the
/// rule they are read by is the same rule — the shelter's doorway and the
/// canopy's open bays are the identical predicate over different rows. A
/// second copy of this loop for the second table would be a second chance to
/// get the frame conversion wrong, which is the failure this whole shape
/// already had once (`haven_shelter`'s yaw, shipped wrong).
///
/// The horizontal test is a cylinder against an axis-aligned rectangle done
/// the exact way — clamp the point into the rectangle and measure to the
/// clamped point — rather than by growing the rectangle by `capsule_r`, which
/// would round the corners the wrong way and stop a body that is diagonally
/// past a jamb. Squared throughout, so there is still no `sqrt` on the path.
#[allow(clippy::too_many_arguments)]
fn boxes_block(
    slot: &Slot,
    boxes: &[[f32; 6]],
    floor_ix: usize,
    dx: f32,
    dz: f32,
    feet_y: f32,
    capsule_r: f32,
    capsule_h: f32,
) -> bool {
    // World → local. `yaw_dir` hands back (sin, cos) for the slot's yaw and
    // local +Z is that direction, so local +X is (cos, −sin); this is the
    // inverse of that basis, which needs no trig and no matrix.
    let (s, c) = crate::yaw_lut::yaw_dir((slot.yaw as u16) << 8);
    let lx = dx * c - dz * s;
    let lz = dx * s + dz * c;

    let head_y = feet_y + capsule_h;
    let mut i = 0;
    while i < boxes.len() {
        let b = &boxes[i];
        let is_floor = i == floor_ix;
        i += 1;
        if is_floor {
            continue; // floor, not wall — see SHELTER_FLOOR_IX
        }
        let hx = b[3] * 0.5 * slot.scale;
        let hy = b[4] * 0.5 * slot.scale;
        let hz = b[5] * 0.5 * slot.scale;
        let cy = slot.y + b[1] * slot.scale;
        // Same interval overlap as above, per box: a lintel you walk under
        // and a roof you walk beneath must not stop you.
        if feet_y >= cy + hy || head_y <= cy - hy {
            continue;
        }
        let cx = b[0] * slot.scale;
        let cz = b[2] * slot.scale;
        let qx = (lx - cx).clamp(-hx, hx);
        let qz = (lz - cz).clamp(-hz, hz);
        let ex = lx - cx - qx;
        let ez = lz - cz - qz;
        if ex * ex + ez * ez < capsule_r * capsule_r {
            return true;
        }
    }
    false
}
