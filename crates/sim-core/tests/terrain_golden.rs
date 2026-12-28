//! `test_terrain_golden` (TERRAIN.md §0/§7): fixed seed → pinned hash of
//! 64×64 sampled heights + 256 scatter results. The wasm half of the same
//! assertion runs in ci/gates.sh via ci/parity.mjs against the same pin.
//! Plus shape sanity: the generator must produce an island, not a puddle.

use sim_core::probe::{
    probe_road_point, probe_side_road_point, probe_terrain, probe_window_origin,
    PROBE_ROAD_BEARINGS, PROBE_ROAD_RADII, PROBE_SIDE_ROAD_SAMPLES, PROBE_WINDOW_CELLS,
};
use sim_core::terrain::{self, Occupant, ScatterTable, CELLS_PER_SIDE};

const GOLDEN_SEED: u64 = 0x0047_4154_4553; // "GATES"

/// The seeds `examples/probe.rs` and `ci/parity.mjs` drive, kept in lockstep
/// with both by hand exactly as they are with each other. The coverage
/// assertion below is a claim about the parity surface, so it is worth
/// nothing unless it is made over the seeds that surface actually runs.
const PROBE_SEEDS: [u64; 3] = [GOLDEN_SEED, 0x1, 0xDEAD_BEEF];

/// Pinned fingerprint for GOLDEN_SEED. Regenerates only with an intentional
/// worldgen change, in the same commit (CLAUDE.md walls 5/6 discipline).
///
/// Regenerated from `0x84F6_8634_EF76_C694` for **the lakes** (2026-10-02,
/// `terrain` stage 4e): the inland basins that sat dead flat at sea level are
/// carved into lakes. Only ground under the remap's floor moved.
///
/// Regenerated here from `0x17FA_A7E3_3CAE_FB50` for **the side road**
/// (2026-09-16, `reference/ROADS.md` §9.2.2–3): the inland site now has a
/// road to it, and `road_band` stopped being a pure function of
/// `(seed, x, z)`.
///
/// **Three things move it and nothing else can**, in falling order of size:
///
/// - `scatter` and the clutter population veto the carriageway and draw
///   barrels on the shoulder, and there are now ~330 more road cells per
///   island in the interior. That is the bulk of it.
/// - `probe_sites` hashes each road's polyline and then walks it, 129 band
///   samples apiece — bytes that did not exist before, so the digest would
///   move on shape alone.
/// - `splat_road` paints the new band, which `probe_terrain`'s height window
///   does not see but its scatter windows do.
///
/// **What does NOT move it is every existing site**, and that is structural
/// rather than lucky: `solve_side_roads` runs after `pick_minor`, and every
/// solver that chooses a site calls `ring_band` — the ring half, which is the
/// same function it always called under a new name. A site cannot be moved by
/// a road that is a consequence of where it landed.
///
/// Regenerated from `0xAA93_9FA3_DF14_702C` for **the inland site**
/// (2026-09-16, `reference/ROADS.md` §9.2.1): `INLAND_SITES` 0 -> 1, so
/// `Haven::minor` is three slots instead of two and the third holds a site
/// the road ring is not the reference curve for.
///
/// **The reach is bounded and the bound is stated**, because "a new site
/// moved the golden" could hide anything. Three things move it and nothing
/// else can:
///
/// - `probe_sites` hashes `minor` as an array, so a third entry is three more
///   floats and a `kind` byte per site — a change of SHAPE, which would move
///   the digest even if every existing site were bit-identical, and they are:
///   `pick_minor`'s ring loop is untouched and runs first, and the pad is
///   resolved before either.
/// - `probe_scatter` hashes a window at every entry of `minor`, so it now
///   covers one more disc.
/// - The inland site carves, like every site (`site_sweep`, `stamp_of`, both
///   of which iterate the array), so ground inside one more `blend_m` moves.
///   `tests/carve.rs` §C holds that nothing outside any footprint changes at
///   all, bit for bit, islandwide — and it CAUGHT this one, because its site
///   list read `0..WAYSTATIONS` and the new disc read as a leak.
///
/// Regenerated from `0x700C_77A5_8F33_97B4` for **world structure v1**
/// (2026-09-15) — the largest deliberate worldgen change since the shape
/// pass, and five mechanisms rather than one:
///
/// - `MOIST_FREQ` 1/700 -> 1/240 at three octaves, so the Forest biome is
///   ~20 woods rather than one continent. This moves the biome, the splat
///   and therefore the scatter mix at most land samples.
/// - A **shore terrace** in `height` (`terrain::shore_terrace`): every
///   sample with `0 < h < 16` is reshaped. `f(0) = 0` exactly, so the h = 0
///   set — the coastline — is bit-for-bit where it was, and `f(h) = h`
///   outside the band, so nothing above 16 m moved at all.
/// - A **second coastline term** (`COAST_BAY_FREQ`/`COAST_BAY_WOBBLE`),
///   which DOES move the h = 0 set: this is the part that changes the
///   island's outline, and with it where the road ring and the three
///   authored sites land.
/// - The **treeline transfer** (`EDGE_TREE_TO_BUSH`), which moves the
///   occupant on some border cells and no positions.
/// - `Slot::species`, a new byte this probe hashes.
///
/// Anything but the coast term is bounded and the bounds are asserted next
/// door: `tests/relief.rs` holds the terrace's joins exactly, and
/// `tests/forest.rs` holds what the moisture field and the transfer did.
///
/// Regenerated here from `0xA217_658A_C65D_F3CB` because **the site carve was
/// armed** (operator, 2026-08-16): `SITE_STAMP_STRENGTH` 0.0 → 1.0, so the pad
/// and both waystations now MAKE their flat ground instead of standing on
/// whatever the argmax found. That is the largest-reach worldgen change since
/// this pin existed and it moves this digest by design.
///
/// **The reach is bounded and the bound is asserted elsewhere**, which is worth
/// stating because "the carve moved the golden" could hide anything. It moves
/// exactly three discs: `probe_sites` hashes windows over the pad and both
/// waystations, and all three stand on the road ring, so their windows sit
/// inside the carve. `tests/carve.rs` §C holds that no ground outside a site's
/// `blend_m` changes at all, bit for bit, islandwide — so what this digest sees
/// is the whole of what moved.
///
/// Regenerated again the same day, from `0x97E7_4336_299A_D2FD`, for the second
/// half of the same work: a site's floor is cut to the level of LOWEST ERROR
/// over the ground it flattens (`Haven::floor_y`, `site_floor_y`) rather than
/// to the raw height at its centre — the reference's own terrain anchoring,
/// `reference/MONUMENTS.md` §9.2b. `probe_sites` hashes the new datum, and the
/// three seated arrangements move with it.
///
/// A previous regeneration, kept because it explains the value it replaced: the
/// road shoulder's barrel rate stopped being one number and became two — dense
/// on the coast's sheltered arcs, sparse on the open shore (`terrain::in_bay`,
/// TERRAIN.md §1 stage 7's "junk piles at bay mouths" line). And before that,
/// the scatter pass stopped choosing a biome row and started blending four
/// (`terrain::scatter_row`), a delta confined to the ~11% of land cells no
/// single splat channel owns outright.
/// Regenerated here from `0x7356_4E57_06B4_74D9` for **the shape of the
/// island itself** (2026-08-26): `remap` stopped being piecewise-linear
/// between its knots and became a monotone cubic, the highland's ridged blend
/// became a three-octave ridged multifractal on a `fade`d gate, and a detail
/// ladder was added after the curve. The island had been rendering as a
/// stack of terraces with a contour line at every one of the LUT's 16 knots;
/// `terrain.rs`'s own `remap` docs carry the mechanism.
///
/// This is a bigger move than the carve was — the carve touched three discs
/// and this touches every sample above the waterline — so what bounds it is
/// stated rather than implied: the **coast does not move**, because
/// `REMAP_LUT`'s first three segments have equal secants (the cubic through
/// them IS the old straight line) and the detail rides on `shelf`, which is 0
/// at sea level. The road ring, the haven solve and the clutter waterline
/// veto are all gated on that and all stayed green through the change without
/// a tolerance moving.
///
/// **Moved `0x9033_206F_0ECB_E2A4` → `0x700C_77A5_8F33_97B4` at forest density
/// v1** (2026-09-14, operator: *"when can we get forest fr?"*). The Forest
/// row went 350 → 700‰ with its grove field capped at the field's mean and
/// re-normalized (`ScatterTable::clump_cap`), so roughly every other Forest
/// cell that drew nothing draws a tree: ~39 → ~94 stems/ha, the scatter half
/// of this digest on ~45% of the land. Heights did not move — the change is
/// entirely in `scatter`, and `probe_terrain`'s height window would read the
/// same. Deliberate, regenerated in the commit that caused it.
/// **Moved `0x3FE5_E361_BCF1_E0E9` → `0xD518_44D9_C579_E6AE` at side road
/// bend v0** (2026-09-17, operator: *"just a road going straight across the
/// world. it did not look good at all"*). `SideRoad` stopped being two points
/// and became a five-node polyline: the endpoints are untouched — the gate
/// approach and the ring junction are the same metres they were — and the
/// three interior nodes carry a hashed lateral, re-validated against the same
/// corridor test and falling back to the chord when none fits.
///
/// Three inputs to this digest move and it is worth knowing which, because
/// only one of them is the road. `probe_side_road_point` walks the road's own
/// legs by arc length instead of interpolating the chord, so the side-road
/// half of the digest is sampling a different set of POINTS. `scatter`'s
/// road veto clears props out of the bent carriageway rather than the chord,
/// which moves occupants within about `SIDE_ROAD_BEND_M + ROAD_HALF_W` of two
/// roads. Heights did not move at all: nothing here touches `height`,
/// `remap` or a site's floor, and `probe_terrain`'s height window reads the
/// same bits it read before.
// Procedural depot: typed footprint, opposite road pair, volume clearing,
// and explicit authored-part/collision samples in probe_sites.
/// **Moved `0xD518_44D9_C579_E6AE` → `0x8411_5D77_B572_EAFF` at ring path
/// v0** (2026-09-18, operator: *"lets fix the ring being broken into
/// pieces"*). The coast ring stopped being a predicate on the shoreline and
/// became a solved polyline stored on `Haven`, free to choose its inland
/// offset inside `RING_INLAND_MIN..RING_INLAND_MAX` so it can stand on ground
/// a player can stand on. Measured: the road's standable share 94.2% → 97.9%
/// and its longest unbroken walkable run 39.9% → 55.6% of the ring.
///
/// This is the widest of the three recent worldgen moves and it is worth
/// saying what it did NOT touch: `height`, `remap` and every site's floor are
/// bit-unchanged, because nothing here carves. What moved is where the road
/// IS — and with it every site, since `haven` chooses its pad ON the ring and
/// now scores all 256 of its nodes rather than 64 re-derived crossings.
// 2026-09-19: ring bench changes ground and hashes the cached road profile.
/// **Moved `0xBC90_ADC1_A4E9_0596` → `0x05DD_F5CE_799C_BF62` at interior
/// massifs v0** (2026-09-23, operator: *"our world is still weak terrain
/// wise"*). Two gullied ranges stand in the 170–560 m annulus (`TERRAIN.md`
/// §1 stage 4d). Outside that window every height is bit-unchanged — held on
/// seven seeds at a 4 m pitch before this pin moved, and by
/// `tests/massif.rs` after — so what moved here is the interior grid, the
/// inland site that stands among the ranges, and its roads.
/// **Moved `0x05DD_F5CE_799C_BF62` → `0xCF57_44D9_7022_0322` at the ore
/// budget** (2026-09-24): each island scales its Highland metal and sulfur to
/// `terrain::ORE_TARGET`, and `probe_sites` now hashes `Haven::ore_pm`. No
/// height moved; the golden seed's windows hold no rock-channel cell, which
/// is why the budget had to be hashed rather than seen.
/// **Moved `0xE2A6_201F_1CA7_960E` → `0xCFCA_CCE7_8F3D_FD8D` at roadside junk**:
/// oil barrels, road signs, food boxes and junk piles along the roads.
/// **Moved → `0x9FA3_83B2_460B_F5D1` at the 8 m ring** and the junk piles that gather
/// round a corner, merged over main's slope-sunk rocks
/// (`0x66EB_1534_8463_B430`); every site stays where it was
/// (`RingPath::built`).
/// **Moved → `0x5642_3396_CA8F_82BD` when the bush column split into shrubs,
/// berry bushes and hemp** (2026-10-06, `terrain::plant_of`), merged over the
/// ring: every cell that held a bush still holds a plant, and only which
/// plant moved.
/// **Moved → `0x1141_F3F2_1934_8522` when the landmarks carve their ground and the ring
/// got its power poles** (`landmark::stamp`, `poles.rs`): pads levelled, the
/// quarry's floor cut and its walls banked into the hill, and nothing grows
/// at a pole's foot.
/// **Moved → `0x519B_594E_B291_2C10` at the desert** (2026-10-13): the
/// golden's cells are short of the desert's reach and no height moved, but
/// the desert's row carries ore, so `Haven::ore_pm` rescales.
/// **Moved → `0xE278_7499_7EED_DE7E` at the denser dressing** (2026-10-14):
/// the scatter rock gone for lone boulders, more scrub, a denser forest.
/// **Moved → `0xCF82_807F_F94B_6E72` at the tree size classes** (2026-10-15,
/// `terrain::slot_scale`): a tree's scale byte now draws a small [0.6, 0.78]
/// or large [0.95, 1.1] tree; nothing moved but trees' scales.
/// **Moved → `0x22CE_F629_3692_1DF3` at the Verdigris** (2026-10-15,
/// `terrain::fel`): no height moved, but its row carries ore, so
/// `Haven::ore_pm` rescales.
/// **Moved → `0xED8E_B926_1565_BEF1` at the bigger boulders** (2026-10-17, wipe): every
/// boulder and stray 1.4× (`boulder.rs`), so the scatter they veto moved,
/// with the GATE guards and vending machines (#348), which moved it unpinned.
/// **Moved → `0xAD0B_54B4_D360_9EE5` at THE GATE's 92 m pylons** (2026-10-22, wipe,
/// `town::GATE_*`): the gate's boxes and the fallen blocks moved; no height
/// did.
/// **Moved → `0xD9E4_6039_1A02_7677` at the cold** (2026-10-25, wipe, snowcaps
/// v0): no height moved, but the Snow row (`terrain::cold`, the snowline and
/// the arctic south) draws its own scatter and carries ore, so
/// `Haven::ore_pm` rescales.
/// **Moved → `0x6105_AA2B_C6A0_F13F` at the snow's conifers** (2026-10-28, wipe):
/// every tree in `Biome::Snow` is `terrain::CONIFER_SPECIES`, no broadleaf.
/// **Moved → `0xFAA7_0C40_CA79_D87C` at the taiga** (2026-11-12, wipe): the Snow row's
/// trees 24 → 90 and scrub 20 → 70 per mille, and a tree there keeps
/// `terrain::SNOW_BROADLEAF_SHARE` of the painted broadleaf. No height moved.
/// **Moved → `0x3D29_17DE_AA98_7C2C` at the snow's stands and caps** (2026-11-27,
/// wipe): a birch in the snow stands only on `terrain::snow_stand`, and the Snow
/// row's trees thin over the treeline (`terrain::SNOW_ALPINE_TREE_KEEP`). No
/// height moved.
/// **Moved → `0xEC75_5B4D_26A7_B9CE` at the steel doors everywhere** (2026-11-27,
/// wipe): every landmark kind keeps a vault, its door turned to
/// `landmark::vault_face`, and the town and the ziggurat keep one each. No
/// height moved.
/// **Moved → `0x4E15_C018_CFD4_E0DD` at three labs** (2026-12-25, wipe): a lab's
/// host stands on whole metres (`lab::choose`), so its trail to the ring moves
/// with it, and two more hosts are cut.
const GOLDEN_TERRAIN_HASH: u64 = 0x4E15_C018_CFD4_E0DD;

#[test]
fn test_terrain_golden() {
    assert_eq!(
        probe_terrain(GOLDEN_SEED),
        GOLDEN_TERRAIN_HASH,
        "worldgen output drifted from the pinned golden; if intentional, \
         regenerate the golden in this same commit"
    );
    // A different seed produces a different island.
    assert_ne!(probe_terrain(GOLDEN_SEED ^ 1), GOLDEN_TERRAIN_HASH);
}

/// Count the authored occupants inside the probe's scatter window at a
/// position — over exactly the cells `probe_window_origin` hands the digest,
/// never a second copy of that arithmetic. A coverage test that recomputes
/// the window is a test of itself.
#[derive(Default)]
struct Authored {
    shelters: i32,
    crates: i32,
    caches: i32,
    /// **Counted since the inland tier landed, and it is what keeps this gate
    /// from being green over nothing.** That tier stands no containers
    /// (`terrain::INLAND_CRATES`), so every count above reads zero at its
    /// window — which is exactly what an empty window reads, and exactly the
    /// failure the doc below says this test exists to refuse. The canopy is
    /// the one occupant every lesser site owes.
    canopies: i32,
}

fn window_occupants(seed: u64, haven: &terrain::Haven, x: f32, z: f32) -> Authored {
    let table = ScatterTable::alpha_default();
    let (cx0, cz0) = probe_window_origin(x, z);
    let mut a = Authored::default();
    for cz in cz0..cz0 + PROBE_WINDOW_CELLS {
        for cx in cx0..cx0 + PROBE_WINDOW_CELLS {
            match terrain::scatter(seed, &table, haven, cx, cz).occupant {
                Occupant::HavenShelter => a.shelters += 1,
                Occupant::CrateSlot => a.crates += 1,
                Occupant::CacheSlot => a.caches += 1,
                Occupant::WaystationCanopy => a.canopies += 1,
                _ => {}
            }
        }
    }
    a
}

/// The golden's COVERAGE, asserted as a count rather than trusted.
///
/// `GOLDEN_TERRAIN_HASH` moving is what catches worldgen drift, but a hash
/// cannot say WHAT it covers, and for the island's whole authored half the
/// answer used to be nothing. `probe_terrain` resolved `haven(seed)` and then
/// hashed only cells 120..136 — a ±64 m window on the island center — while
/// every authored site sits on the 600..1000 m road ring. Measured on these
/// three seeds before this gate existed, of that block's 256 cells the number
/// inside `in_haven` or `in_waystation` was **zero on all three**: the pad,
/// both waystations, all five pad crates, the shelter and all four waystation
/// crates could each have taken different coordinates on wasm than on native
/// with `test_terrain_golden` and `test_parity_wasm` both green, while
/// `client-core` reads the wasm answer and the server reads the native one.
///
/// So coverage is its own assertion. Re-centre a site window on empty sea and
/// the golden regenerates perfectly clean over nothing at all; this fails
/// instead, and names which site went dark.
#[test]
fn test_golden_covers_authored_sites() {
    for seed in PROBE_SEEDS {
        let h = terrain::haven(seed);

        // Sites are `WAYSTATION_MIN_SEP_M` (600 m) apart and a window is
        // 128 m across, so no window can be counting a neighbour's crates.
        let w = window_occupants(seed, &h, h.x, h.z);
        let (shelters, crates, caches) = (w.shelters, w.crates, w.caches);
        assert_eq!(
            shelters, 1,
            "seed {seed:#x}: the pad's greybox is not inside the golden's window at the pad"
        );
        assert_eq!(
            crates,
            terrain::HAVEN_CRATES,
            "seed {seed:#x}: the golden's window at the pad holds {crates} of \
             {} containers — the digest is not covering the pad it names",
            terrain::HAVEN_CRATES
        );
        // The KIND is on the parity surface too, not only the count. A
        // container's kind is what selects its loot table, so a pad that
        // resolved `CacheSlot` on one target and `CrateSlot` on the other
        // would be two islands paying two different prices with the digest
        // unable to say so — the count alone cannot see it.
        assert_eq!(
            caches, 0,
            "seed {seed:#x}: {caches} lesser-tier container(s) inside the pad's \
             window — the destination is drawing the tier below it"
        );

        for (i, ws) in h.minor.iter().enumerate() {
            assert!(
                ws.live,
                "seed {seed:#x}: lesser site {i} ({:?}) is not live, so the \
                 parity surface is covering `Waystation::NONE` at the island \
                 corner rather than a site (tests/waystation.rs owns the tier)",
                ws.kind
            );
            let w = window_occupants(seed, &h, ws.x, ws.z);
            let (shelters, crates, caches) = (w.shelters, w.crates, w.caches);
            // Coastal canopies remain in the scatter digest. The inland depot
            // parts and their collision samples are hashed by probe_sites.
            assert_eq!(
                w.canopies,
                i32::from(ws.kind == terrain::SiteKind::Waystation),
                "seed {seed:#x}: the golden's window at lesser site {i} \
                 ({:?}) holds {} canopies — a site the digest cannot see is \
                 the hole this gate exists to refuse",
                ws.kind,
                w.canopies
            );
            assert_eq!(
                caches,
                terrain::site_crates(ws.kind),
                "seed {seed:#x}: the golden's window at lesser site {i} \
                 ({:?}) holds {caches} of {} containers",
                ws.kind,
                terrain::site_crates(ws.kind)
            );
            // The pad's own container kind is the pad's alone, for the same
            // reason its greybox is: a `CrateSlot` here would be the lesser
            // tier drawing `loot.crate`, which is precisely what it did until
            // the two kinds were split.
            assert_eq!(
                crates, 0,
                "seed {seed:#x}: lesser site {i} stands {crates} of the pad's \
                 own container kind — the lesser tier is paying the \
                 destination's loot table"
            );
            // The greybox is the destination's alone — it is what makes the
            // pad read as the better place on sight, and the gradient the
            // lesser tier exists to create depends on it staying there.
            assert_eq!(
                shelters, 0,
                "seed {seed:#x}: lesser site {i} grew a shelter — the tier \
                 gradient says the greybox belongs to the pad alone"
            );
        }

        // The road half of `probe_sites`, asserted for the same reason: a
        // sweep that never crosses the road hashes a constant, and a
        // constant pins nothing while looking exactly like coverage. At the
        // first draft's 8 radii this was 9–15 of 64 bearings.
        let mut bearings_hit = 0u16;
        let mut b = 0u16;
        while b < 256 {
            let mut hit = false;
            for r in 0..PROBE_ROAD_RADII {
                let (px, pz) = probe_road_point(b, r);
                // `ring_band`: this sweep is the RING's coverage, and a
                // side road crossing a radial would flatter it.
                if terrain::ring_band(&h.ring, px, pz) != terrain::RoadBand::Off {
                    hit = true;
                }
            }
            if hit {
                bearings_hit += 1;
            }
            b += 256 / PROBE_ROAD_BEARINGS;
        }
        assert_eq!(
            bearings_hit, PROBE_ROAD_BEARINGS,
            "seed {seed:#x}: the road sweep found the coast road on only \
             {bearings_hit} of {PROBE_ROAD_BEARINGS} bearings — the radial \
             step is too coarse to cross it, so those bearings hash a constant"
        );

        // And the side-road half of `probe_sites`, for exactly the same
        // reason and against a harder failure: that sweep walks a polyline
        // whose two ends are stored floats, so a road that came back dead —
        // or one whose ends collapsed to the same point — would sample one
        // spot 129 times and hash a constant that looks like coverage. This
        // is the count of samples that land on the road's own surface.
        for (i, road) in h.roads.iter().enumerate() {
            // The town's second road is a through route only where the
            // ground allows one; a dead one is not sampled.
            if i > terrain::DEPOT_ROADS && !road.live {
                continue;
            }
            assert!(
                road.live,
                "seed {seed:#x}: side road {i} is dead, so the parity surface \
                 is sampling the island's origin 129 times (tests/road.rs \
                 owns whether a seed is allowed a dead road)"
            );
            let mut on = 0i32;
            for k in 0..PROBE_SIDE_ROAD_SAMPLES {
                let (sx, sz) = probe_side_road_point(road, k);
                if terrain::side_band(&h, sx, sz) == terrain::RoadBand::Carriageway {
                    on += 1;
                }
            }
            // Every sample but the two endpoints is strictly inside the
            // segment, and `ROAD_HALF_W` is 2 m, so a walk along the line
            // itself is on the carriageway at every one of them. A floor of
            // "nearly all" rather than "all" leaves the ends their rounding.
            assert!(
                on >= PROBE_SIDE_ROAD_SAMPLES - 2,
                "seed {seed:#x}: only {on} of {PROBE_SIDE_ROAD_SAMPLES} \
                 samples along side road {i} land on its own carriageway — \
                 the sweep is not walking the road it names"
            );
        }
    }
}

#[test]
fn test_terrain_shape_sanity() {
    let mut min_h = f32::INFINITY;
    let mut max_h = f32::NEG_INFINITY;
    for gz in 0..64i32 {
        for gx in 0..64i32 {
            let h = terrain::height(
                GOLDEN_SEED,
                gx as f32 * 32.0 + 16.0,
                gz as f32 * 32.0 + 16.0,
            );
            min_h = min_h.min(h);
            max_h = max_h.max(h);
        }
    }
    assert!(min_h < -5.0, "no sea floor: min sampled height {min_h}");
    assert!(max_h > 40.0, "no relief: max sampled height {max_h}");

    // TERRAIN.md §6: ~14–17k live slots per seed since forest density v1
    // (~8–12k before it). The band is the doc's and `tests/scatter.rs`'s; a
    // seed outside it means the scatter weights drifted, not the seed. The
    // floor came down 39k → 36k with the desert (2026-10-13): a fifth of the
    // island is open sand now, sparse on purpose.
    let table = ScatterTable::alpha_default();
    let haven = terrain::haven(GOLDEN_SEED);
    let mut live = 0u32;
    let mut trees = 0u32;
    let mut barrels = 0u32;
    let mut ore = 0u32;
    for cz in 0..CELLS_PER_SIDE {
        for cx in 0..CELLS_PER_SIDE {
            let s = terrain::scatter(GOLDEN_SEED, &table, &haven, cx, cz);
            match s.occupant {
                Occupant::None => {}
                Occupant::Tree => {
                    live += 1;
                    trees += 1;
                }
                Occupant::BarrelSlot => {
                    live += 1;
                    barrels += 1;
                }
                Occupant::StoneNode | Occupant::MetalNode | Occupant::SulfurNode => {
                    live += 1;
                    ore += 1;
                }
                _ => live += 1,
            }
        }
    }
    assert!(
        (36_000..=62_000).contains(&live),
        "live slots {live} outside the 4,096 m island's 36–62k band (trees {trees}, ore {ore}, barrels {barrels})"
    );
    assert!(trees > 1_000, "island needs wood: {trees} trees");
    assert!(ore > 300, "island needs ore: {ore} nodes");
    assert!(barrels > 50, "the loot route needs barrels: {barrels}");
}
