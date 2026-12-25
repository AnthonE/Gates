//! What players built: placed pieces, deployables, and the backpacks the
//! dead leave behind.
//!
//! **The gap this closes was the widest one in the native client.** Every
//! one of these three sets was decoded into `ClientCore` and drawn by
//! nothing, so a player standing inside someone's base saw bare terrain, a
//! door they could not see swung silently, and the bag holding their own
//! loot was invisible at the spot they died. `world.rs` puts them on the
//! wire, `core.rs` calls its mirrors "the renderer's truth", and until now
//! there was no renderer.
//!
//! Geometry is `web/src/scene.js`'s `setPiece`/`setDeploy`/`setBags`, carried
//! across rather than re-invented: both clients must agree about where a wall
//! stands, because the sim's collision is a third opinion and it is the one
//! that wins. The dimensions that ARE collision truth come from
//! `sim_core::collide` by import (`WALL_THICKNESS_M`, `DOOR_POST_W_M`) or by
//! calling the sim's own function (`build::column_floor_y` under
//! [`level_base_y`]) rather than by copied literal or copied formula — one
//! class of drift the browser could not close and this can.
//!
//! ## Reconciled, not evented
//!
//! `ClientCore` exposes both a per-message delta (`piece_changes()`) and the
//! whole mirror (`pieces`, `deploys`, `bags`). This reads the mirror. The
//! delta is cheaper per frame and wrong at exactly the moment it matters: a
//! resync walk restates the world, a removal restarts an in-progress walk,
//! and a renderer driven off deltas has to reproduce that state machine
//! correctly or leave a wall standing where the server has none. Reading the
//! set makes that desync impossible by construction, and the set is bounded
//! (`MAX_PIECES` 8192), not unbounded.
//!
//! **No per-frame allocation**, which is why the entity maps carry a
//! generation stamp instead of building a live-key set each frame and
//! diffing it: mark what the mirror still holds, then `retain` the marked.

use bevy::math::Affine2;
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use sim_core::build::{
    BUILD_CELL_M, DMG_BANDS, LEVEL_H_M, LOC_DIAG_A, LOC_DIAG_B, LOC_EDGE_XLO, LOC_EDGE_ZLO,
    LOC_RISER_XHI, LOC_RISER_XLO, LOC_RISER_ZLO, LOC_TRI_XHI_ZHI, LOC_TRI_XHI_ZLO, LOC_TRI_XLO_ZHI,
    LOC_TRI_XLO_ZLO, MAT_METAL, MAT_WOOD, SHAPE_DOORWAY, SHAPE_FLOOR_FRAME, SHAPE_FRAME,
    SHAPE_HALF_WALL, SHAPE_LOW_WALL, SHAPE_STAIRS, SHAPE_TRI_FLOOR, SHAPE_TRI_FOUNDATION,
    SHAPE_TRI_ROOF, SHAPE_WALL, SHAPE_WINDOW,
};
use sim_core::collide::{
    ColIndex, DOOR_HEAD_M, DOOR_POST_W_M, FRAME_RIM_M, WALL_THICKNESS_M, WINDOW_HEAD_M,
    WINDOW_SILL_M,
};
use sim_core::deploy::{
    DeployRec, ARCH_BAG, ARCH_BOX, ARCH_DOOR, ARCH_DOUBLE_DOOR, ARCH_FIRE, ARCH_FURNACE,
    ARCH_GARAGE_DOOR, ARCH_HEARTH, ARCH_LADDER, ARCH_RECYCLER, ARCH_RESEARCH, ARCH_WINDOW_BARS,
    ARCH_WINDOW_GLASS, ARCH_WINDOW_SHUTTER, ARCH_WORKBENCH, ARCH_WORKBENCH2, ARCH_WORKBENCH3,
};
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
use sim_core::terrain;

use super::textures::MapSet;
use super::{Net, WorldId};

/// Plane-piece thickness, metres — **the sim's number, not a second one**
/// (`collide::PLANE_THICKNESS_M`).
///
/// It said "cosmetic — the sim's plane is a surface height and not a slab, so
/// this is how thick we *draw* it and nothing stands on the underside", and
/// every word of that was true until piece flanks v0 (2026-08-21). A plane
/// has sides now: `collide::plane_blocked` stops a body in exactly this band
/// below the walk surface. A drawn thickness that disagreed with it would be
/// a slab you can see and walk through, or one you cannot see and cannot pass
/// — which is the drawn-vs-collided split this whole lane exists to close.
pub const SLAB_T: f32 = sim_core::collide::PLANE_THICKNESS_M;

// ---------------------------------------------------------------------------
// The gaps (gap v1, 2026-09-05, `DECISIONS.md` §open)
//
// **The seam is retired.** Every drawn piece used to stop `SEAM_M` = 0.04 m
// short of its cell on each side, inherited from the browser client's
// `scene.js` with the reason "two abutting floors z-fight along their shared
// edge". They do not: z-fighting is two faces with the SAME normal at the same
// depth, and two abutting slabs share an edge, not a face — their tops meet
// without overlapping and their sides face each other. What the seam actually
// bought was a see-through slit four centimetres wide between every two
// walls in a line, every two floors, and a notch at every outside corner —
// the 2026-09-04 playtest's "building pieces have a gap in them". Pieces abut
// exactly now, and the three places two faces genuinely DID share a plane are
// closed one by one below, each by moving one of them: the edge drop, the
// corner posts, and the diagonal's extra drop.
// ---------------------------------------------------------------------------

/// How far every EDGE part drops below the storey lattice, metres: an edge
/// piece's foot sits this far under its storey base and its head this far
/// under the next.
///
/// **Why a drawn wall is not exactly a storey tall.** A floor's walk surface
/// IS the next storey's base, and a wall centred on its boundary reaches
/// `WALL_THICKNESS_M / 2` in under that slab: its top face and the slab's top
/// face were coplanar over a 12 cm strip along every wall a floor stood on —
/// the same normal at the same depth, which is z-fighting, visible from the
/// storey above as a flicker outlining the room. Dropping every edge part two
/// centimetres puts a wall's head INSIDE the slab above (the slab hangs
/// `SLAB_T` = 0.3 m) and its foot inside the slab below, so no face of an edge
/// piece is coplanar with a plane's. Where no floor stands above, the drop is
/// a two-centimetre shortfall against the storey the sim blocks — under what
/// a player can see or exploit, the bound the old doorway inset was held to —
/// and a wall stacked on a wall still abuts it exactly, foot to head, because
/// both moved. `tests/lattice_geom.rs` holds the drop at exactly this and the
/// stacked seam at zero.
pub const EDGE_DROP_M: f32 = 0.02;

/// How proud of a wall's face its corner post stands, metres, each side.
///
/// Two straight walls meeting at a corner used to leave an OUTSIDE NOTCH:
/// each ran to its boundary and no further, and the square where neither
/// reached — `WALL_THICKNESS_M / 2` on a side, the wall's own thickness past
/// the other's end — was bare. The reference closes this with conditional
/// models (`reference/BUILDING.md` §7d): a corner piece that appears where two
/// blocks meet and belongs to one of them. Ours is a POST at every corner an
/// edge piece ends at, drawn by exactly one of the pieces meeting there
/// ([`post_owner`]), with the bodies running between the posts. Proud by this
/// much so the post's faces are not coplanar with the bodies' — a post flush
/// with the wall would z-fight down its whole height — and because a pilaster
/// is what the reference's corners look like.
pub const POST_PROUD_M: f32 = 0.03;

/// A corner post's width across, metres: the wall's thickness plus the proud
/// rim on both sides. Derived rather than typed, so the knob is the rim.
pub fn post_w() -> f32 {
    WALL_THICKNESS_M + 2.0 * POST_PROUD_M
}

/// How far below the edge-dropped head a DIAGONAL wall's body stops, metres.
/// A diagonal runs corner to corner, its end inside the post a straight wall
/// owns there, and one more centimetre keeps its head under the post's so the
/// two never share a plane. Alone, the shortfall is invisible; a diagonal
/// draws no posts of its own for the same reason a corner cannot hold two.
pub const DIAG_DROP_M: f32 = 0.01;

/// How many build materials the sim can hand us: `MAT_TWIG`…`MAT_METAL`.
/// Derived from the sim's own last code rather than typed, because a table
/// that disagreed with it is exactly what shipped for six days — see [`TIER`].
pub const N_TIERS: usize = MAT_METAL as usize + 1;

/// One tier's cosmetics: which photograph it wears, how densely that
/// photograph is laid on a piece, and the two PBR scalars beside it.
///
/// **A named struct rather than the five-tuple this row was becoming.** It
/// grew [`Tier::tiles_per_m`] when the UV density moved off the mesh, and
/// `CLAUDE.md`'s positional-payload trap is exactly this shape: `gain`,
/// `roughness`, `metallic` and `tiles_per_m` are four `f32` in a row, and
/// every gate this file has — a length check against `MAT_METAL`, a band
/// check per column — stays green when two of them swap places. A field name
/// is the one thing that does not.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tier {
    /// The role name under `assets/textures/`: `<role>_{albedo,normal,rough}.jpg`.
    pub role: &'static str,
    /// Scalar multiply on the photograph's albedo. 1.0 ships the map's
    /// measured colour whole, which is what every row does since twig got a
    /// map of its own — see the table.
    pub gain: f32,
    pub roughness: f32,
    pub metallic: f32,
    /// Tiles of this tier's photograph per metre of piece surface.
    ///
    /// **Per tier, because a photograph has an authored real-world size and
    /// the four sources do not share one.** This was a single
    /// `PIECE_UV_PER_M = 0.55` for every tier until 2026-08-22, which drew
    /// `bark_brown_02` — a 1 m² patch of tree trunk — across 1.82 m of wall,
    /// and that is most of why a twig base read as *carved out of a log*
    /// rather than built: it was a photograph of a tree, at 1.8× life size.
    ///
    /// It lives on the material rather than in the mesh
    /// ([`build_kit`] sets `uv_transform`): the plain part meshes (stairs,
    /// frames, the ghost's) are shared across all four tiers, and the dressed
    /// per-tier meshes ([`dress`]) keep the same metre UV so one density rule
    /// covers both. The mesh's UV is therefore metres ([`quad`]), and this
    /// scales it.
    pub tiles_per_m: f32,
}

/// Twig, wood, stone, metal — the photograph each tier wears, a scalar gain
/// over it, perceptual roughness, metallic, and its tile density.
///
/// **This table had THREE rows against the sim's four materials until
/// 2026-08-16, and every piece in the game drew one rung off.** `spawn_piece`
/// indexed it `.min(2)`, so wood drew in the stone grey, stone drew as a
/// `metallic: 0.85` conductor, metal was right by accident, and twig — which
/// since twig v0 (`build.rs`, *"every piece enters the world as twig and
/// nothing else"*) is the state every piece is FIRST seen in — had no row of
/// its own at all. Nothing caught it because a colour table has no gate; the
/// gate is `tests/pieces.rs` §A now, and it is a length check against
/// `MAT_METAL`, so a fifth material is a red test rather than a silent
/// inheritance.
///
/// **Every row wears a photograph** (`ART.md` rule 1: no surface may be one
/// flat value). Pieces were the last surface in the client still drawing as a
/// flat `base_color` — `props.rs` and `viewmodel.rs` have sampled these same
/// already-shipped, already-manifested CC0 maps since 2026-08-11, and a wall
/// is the largest flat thing a player ever stands in front of. Paths are
/// `MapSet::load`'s, so three of the four handles are ones `PropMaps` already
/// holds: the asset server keys on path plus settings, and these settings are
/// the same, so those cost zero extra residency.
///
/// **Twig wore `bark` until 2026-08-22, and that is the whole of why a base
/// looked like logs** (operator, on a screenshot: *"we need to work on the
/// foundation look its like logs or something?"*). `MAT_TWIG` is the state
/// every piece is FIRST seen in (`build.rs`: *"every piece enters the world
/// as twig and nothing else"*), so the tier nobody chooses is the tier
/// everybody sees — and it was wearing `bark_brown_02`, a photograph of a
/// living tree trunk, complete with moss in its fissures. It read as a tree
/// because it was one. `MANIFEST.md` had said so as an intention since
/// 2026-08-12: *"`bark` doubles as tier 0 (twig) … for want of a
/// straw/lashed-pole set."* The want is filled — `twig` is Poly Haven
/// `bamboo_wall` (CC0), lashed vertical poles, which is what the reference's
/// twig tier actually is. `bark` stays, on trees.
///
/// **The gain is scalar and that is what makes it legal.** `ART.md` §7 bounds
/// a per-channel gain to stretching a source's colour deviation by at most
/// ×1; a scalar has span **1.000 by construction**, the same argument
/// `GROUND_DETAIL_GAIN` is built on. **No row carries one now.** Twig was the
/// only one that did, and its ×1.6 existed to drag `bark`'s luma 0.107 up to
/// 0.171 so a twig frame would read as the PALER of the first two tiers, the
/// way the reference has it. `bamboo_wall` measures **0.167** off the shipped
/// file — pale of `wood`'s 0.141 on its own, with a gain of exactly 1.0. A
/// number that had to be engineered stopped needing to be, which is the tell
/// that the map was the wrong map and not the gain the wrong gain. All four
/// tiers now ship their colour whole, `base_color` white, as the props do.
///
/// Roughness stays a scalar for the reason `props.rs` states: the `_rough`
/// files are greyscale jpgs and `metallic_roughness_texture` is a glTF-packed
/// ORM slot whose B channel is metallic, so binding one here would make every
/// wall a half-metal. That needs a packing step, not a slot assignment.
/// **Every density below is the source's own published physical size, or
/// says why it is not.** `tiles_per_m = 1000 / <the map's authored mm>` is a
/// measurement of the file, not a taste call, and it is the number that makes
/// a photograph read as the material it is a photograph of. Poly Haven
/// publishes it per asset (`api.polyhaven.com/info/<slug>` → `dimensions`);
/// ambientCG publishes it for some assets and not others, and the two rows
/// that inherit the old 0.55 are the two it does not settle — each with the
/// cross-check that says 0.55 is nonetheless the right size for that surface.
const TIER: [Tier; N_TIERS] = [
    // twig · lashed poles. The roughest thing in the game.
    // `bamboo_wall` is authored at 2000 mm → 0.5. At that density its poles
    // draw ~4 cm across, which is a sapling — a frame you could lash by hand,
    // which is the read the tier wants.
    Tier {
        role: "twig",
        gain: 1.0,
        roughness: 0.95,
        metallic: 0.0,
        tiles_per_m: 0.5,
    },
    // wood · `brown_planks_03`, authored at 1000 mm → 1.0. That puts a plank
    // at ~11 cm, against a real deck board's 10–15. At the old shared 0.55 it
    // drew at 20 cm, which is a beam pretending to be a plank.
    Tier {
        role: "wood",
        gain: 1.0,
        roughness: 0.88,
        metallic: 0.0,
        tiles_per_m: 1.0,
    },
    // stone · `ashlar`, Poly Haven `rock_boulder_dry`, authored at 1800 mm
    // → 0.55. A JOINTLESS stone since piece dress v0: the courses and joints
    // are geometry now (`dress::stone_body`), and the rubble photograph this
    // row wore before (`Bricks089`, still the props' `stone`) drew a second,
    // disagreeing set of joints inside every block.
    Tier {
        role: "ashlar",
        gain: 1.0,
        roughness: 0.8,
        metallic: 0.0,
        tiles_per_m: 0.55,
    },
    // metal · `corrugated`, Poly Haven `worn_corrugated_iron`, authored at
    // 1800 mm → 0.55: galvanised sheet under peeling paint, luma 0.189. It
    // was `CorrugatedSteel009` (the props' clean `metal`) at metallic 0.85,
    // roughness 0.38, and a wall like that in direct sun was a mirror of the
    // sky with a hot lobe on it — near-white, brighter than the stone tier
    // below it. Paint and oxide are dielectric and scatter: half a conductor
    // and a rough sheen is weathered steel, a step darker than stone.
    Tier {
        role: "corrugated",
        gain: 1.0,
        roughness: 0.7,
        metallic: 0.35,
        tiles_per_m: 0.55,
    },
];

/// How far through the damage response a band sits: 0 at untouched, 1 at the
/// worst band. The one place the band's 0..=7 becomes a ramp, so the darkening
/// and the roughening cannot disagree about what band 3 means.
pub fn damage_mix(band: u8) -> f32 {
    band.min(DMG_BANDS - 1) as f32 / (DMG_BANDS - 1) as f32
}

/// One tier's cosmetics.
///
/// Public so `tests/pieces.rs` can gate the thing that actually broke — that
/// every material the sim can send resolves to its OWN row, and that the role
/// it names is a file that exists. A private table clamped by `.min(2)` is
/// how four materials became three paints for six days.
pub fn tier(material: u8) -> Tier {
    TIER[(material as usize).min(N_TIERS - 1)]
}

/// What one unit of a piece mesh's UV is worth, in metres of surface: one.
///
/// **A piece mesh carried 0..1 UVs per face until 2026-08-16**, which is one
/// tile stretched over a 3 m wall — the failure `textures.rs` records for the
/// terrain, where a map that does not repeat "reads as no texture at all
/// rather than as an error, so nothing would say so".
///
/// It then carried a shared `0.55` tiles/m for every tier until 2026-08-22,
/// which is the constant this replaces. The density is a property of the
/// PHOTOGRAPH — each has its own authored real-world size — so it belongs on
/// the tier ([`Tier::tiles_per_m`], applied as the material's `uv_transform`),
/// and what belongs in the mesh is the only thing all four tiers agree about:
/// how big the surface is. So the UV is metres, this constant is 1.0, and it
/// stays a named constant rather than a bare `1.0` because it is what
/// `tests/pieces.rs` §B holds the two builders to — the unit is the claim.
pub const PIECE_UV_PER_M: f32 = 1.0;

/// The per-face albedo multipliers a piece mesh carries in its vertices: top,
/// side, bottom. A mean-1 LUMINANCE field, so it modulates the photograph
/// instead of replacing it (`ART.md` §7, `props::tint1`'s form) — and being
/// scalar per vertex, its colour-deviation span is 1.000 like the gain above.
///
/// Why it exists: the reference's foundations do not read as boxes because
/// their top face is a different surface from their sides — a woven mat over
/// poles, planks over beams, flagstone over coursed block. We cannot give a
/// slab two materials without a second draw call, but the value separation is
/// most of the read and it is free in a vertex.
///
/// The three average to exactly 1.0 — `(1.14 + 4 × 1.00 + 0.86) / 6` over a
/// box's six faces — so a wall's delivered mean albedo is still the map's.
pub const FACE_TOP: f32 = 1.14;
pub const FACE_SIDE: f32 = 1.00;
pub const FACE_BOTTOM: f32 = 0.86;

/// A side face's own vertical ramp, foot to head. Rule 2 wants a contact term
/// — *"nothing sits ON the ground; everything sits IN it"* — and a wall whose
/// bottom metre is darker than its top reads as grounded for free. The two
/// average to 1.0 over the face, so the ramp spends none of the mean.
pub const SIDE_FOOT: f32 = 0.90;
pub const SIDE_HEAD: f32 = 1.10;

/// How dark a structure draws at the **worst** damage band, as a fraction of
/// its undamaged albedo (wire v44). Bands in between lerp toward it.
///
/// **Why darkening, and why it is not enough on its own.** A cracked-and-
/// scorched overlay is the right answer and it needs a map nobody has
/// sourced; this is the response available from the material alone. It is a
/// scalar multiply on `base_color`, so it keeps §7's span at 1.000 like every
/// other gain in this file, and it moves in the direction damage actually
/// moves a surface — soot, exposed core, shadowed cracks all darken.
///
/// 0.55 rather than something deeper because of `ART.md` rule 3: no lit
/// surface's shaded face may fall below 0.30 of its lit face, and a wall
/// already carries `FACE_BOTTOM` 0.86 and a 0.90 foot ramp on top of this.
/// 0.55 × 0.86 × 0.90 = 0.43, which still clears it; 0.35 would not.
pub const DMG_DARKEST: f32 = 0.55;
/// …and how much rougher it gets, added to the tier's own roughness at the
/// worst band. A broken surface scatters: the one thing a raided stone wall
/// must not do is keep the clean specular of an intact one.
pub const DMG_ROUGHEN: f32 = 0.12;

/// Deployable stand-ins by archetype (`sim_core::deploy` order: bag, hearth,
/// box, fire, furnace, workbench, door, lock, recycler, research): full size
/// `w × h × d` in metres,
/// colour, roughness, metallic. Cosmetics, same registry row.
/// Public so the DEPLOY GHOST can be the size of what it becomes. Sharing the
/// table is the whole point: a preview sized independently of the thing it
/// previews is a preview of nothing.
pub fn deploy_size(arch: usize) -> Vec3 {
    let [w, h, d] = DEPLOY[arch.min(DEPLOY.len() - 1)].0;
    Vec3::new(w, h, d)
}

// **The sizes are real-world dimensions, not greybox taste** (2026-08-11,
// `DECISIONS.md` §open "deployable proportions"). They were guessed when the
// only consumer was a flat-coloured cuboid, and a guess is invisible on a
// cuboid — every box reads as "a box". It stops being invisible the moment a
// generated mesh is scaled to fit one: the mesh arrives correctly proportioned
// and the row squashes it. Measured instance, same day: a furnace mesh built
// to a stated 1.4 width:height was going into a row of 0.73, a 2x distortion.
//
// The basis is the physical object, which is checkable by anyone and is what
// the reference game's own art is drawn from. It is corroborated where we can
// corroborate it: Meshy's `auto_size` vision estimate returned 0.880 x 0.585 m
// for a steel drum against a real 55-gallon drum's 0.88 x 0.58, so the method
// lands within a centimetre on a standard object.
//
// `BUILD_CELL_M` is 3.0 here and 3 m is also the reference game's foundation,
// so these transfer 1:1 with no scale conversion. Nothing in the sim reads
// this table — `deploy_size` has two callers, the build ghost and its test —
// so a row is a render fact and moving one costs no wire byte and no replay.
const DEPLOY: [([f32; 3], Color, f32, f32); sim_core::deploy::ARCH_MAX as usize + 1] = [
    // 0 · sleeping bag. A human-length bedroll laid flat: it must be longer
    // than a player is tall or it reads as a floor mat. 1.2 was shorter than
    // the body that spawns on it. The 0.32 thickness is the pillow end, not
    // the quilt — measured off the mesh, which was height-clamped to 1.35 m
    // long by an earlier 0.22 that described flat fabric and forgot the head.
    (
        [1.9, 0.32, 0.8],
        Color::srgb(0.478, 0.612, 0.306),
        0.92,
        0.0,
    ), // bag
    // 1 · hearth, our tool cupboard. Grown 1.8x on 2026-10-20 (operator:
    // "too small, look how big Rust's toolchest is"): Rust's stands about as
    // tall as the player, and a waist-high 1.0 m cupboard read as a nightstand.
    // One factor, so the two-door cupboard keeps its proportions.
    (
        [1.54, 1.8, 0.92],
        Color::srgb(0.549, 0.231, 0.180),
        0.80,
        0.0,
    ), // hearth
    // 2 · storage box. A chest is wider than deep; the old square 1.0 x 1.0
    // footprint is why it read as a cube. the reference `storageandtoolchest`
    // shows the same shape language — clearly wide, clearly shallow.
    // The large box is row 31.
    (
        [1.2, 0.65, 0.7],
        Color::srgb(0.478, 0.361, 0.227),
        0.85,
        0.0,
    ), // box
    // 3 · fire pit. Unchanged, and deliberately: a fire ring is radially
    // symmetric, so a square footprint is correct here and nowhere else.
    ([0.7, 0.4, 0.7], Color::srgb(0.816, 0.439, 0.188), 0.75, 0.0), // fire
    // 4 · furnace. The worst row in the table: 1.1 x 1.5 is TALLER than wide,
    // where a stone smelting forge is squat, wide and shallow. Now 1.37
    // width:height, against the 1.44 a generated mesh reached unprompted.
    (
        [1.56, 1.14, 1.02],
        Color::srgb(0.310, 0.290, 0.271),
        0.70,
        0.0,
    ), // furnace
    // 5 · workbench. Length and height were already right (0.9 is bench
    // height); 0.9 deep was not — a bench you can reach across is ~0.7.
    // Grown 1.2x on 2026-10-20 (operator, after a 3-hour playtest:
    // "workbenches and recyclers need to be bigger"): a 1.6 m bench read as
    // a side table beside a player. The furnace, the research table and the
    // other stations grew with it, each by one factor so its model keeps its
    // proportions, and `sim_core::deploy::DEPLOY_VOL` with them.
    (
        [1.92, 1.08, 0.84],
        Color::srgb(0.631, 0.475, 0.247),
        0.85,
        0.0,
    ), // workbench
    // 6 · door. The leaf fills the doorway the sim blocks, 1.2 m between the
    // posts and floor to lintel, as Rust's does. It drew 0.9 wide until
    // 2026-10-17, a hand's width of daylight down each side of every door.
    (
        [0.12, DOOR_HEAD_M, 1.2],
        Color::srgb(0.420, 0.290, 0.169),
        0.82,
        0.0,
    ), // door
    // 7 · the code lock, and it is **never drawn**: a lock mints no
    // `DeployRec` (it lives in `sim-core/lock.rs`), so nothing indexes
    // here. The row exists so index 8 is the recycler rather than the
    // door, which is `Occupant`'s skipped slot 8 one table over and the
    // same failure if it were left out — no compile error, no golden
    // move, and a recycler drawn as a doorway.
    ([0.2, 0.3, 0.12], Color::srgb(0.235, 0.247, 0.267), 0.6, 0.5), // lock
    // 8 · the recycler (recycler v0). Metal and squat where the furnace
    // is metal and tall, because the two stand next to each other in a
    // base and a silhouette is how you tell them apart at a glance —
    // `ART.md`'s read, applied to a greybox.
    (
        [1.69, 1.495, 1.17],
        Color::srgb(0.325, 0.353, 0.376),
        0.55,
        0.6,
    ), // recycler
    // 9 · the research table (research v0). Waist-high and wide where the
    // workbench is wide and low: they stand side by side in a base and the
    // silhouette is how you tell them apart across a room.
    (
        [1.8, 0.96, 0.96],
        Color::srgb(0.478, 0.427, 0.353),
        0.72,
        0.15,
    ), // research table
    // 10/11 · the bench ladder's upper rungs (bench ladder v0). The rungs
    // rank by silhouette AND material — each taller and deeper than the
    // one below, wood giving way to metal up the ladder — because three
    // benches stand in one base and which is which has to read across a
    // room, greybox or not.
    (
        [1.92, 1.2, 0.96],
        Color::srgb(0.502, 0.443, 0.337),
        0.72,
        0.25,
    ), // workbench 2 — wood frame, metal fittings
    (
        [2.07, 1.265, 0.92],
        Color::srgb(0.361, 0.384, 0.404),
        0.55,
        0.55,
    ), // workbench 3 — the machine bench, metal through
    (
        [
            sim_core::deploy::WINDOW_BAR_M,
            WINDOW_HEAD_M - WINDOW_SILL_M,
            BUILD_CELL_M - 2.0 * DOOR_POST_W_M,
        ],
        Color::srgb(0.325, 0.353, 0.376),
        0.55,
        0.6,
    ),
    (
        [
            WALL_THICKNESS_M * 0.5,
            LEVEL_H_M - FRAME_RIM_M,
            BUILD_CELL_M - 2.0 * FRAME_RIM_M,
        ],
        Color::srgb(0.325, 0.353, 0.376),
        0.55,
        0.6,
    ),
    (
        [
            WALL_THICKNESS_M * 0.5,
            WINDOW_HEAD_M - WINDOW_SILL_M,
            BUILD_CELL_M - 2.0 * DOOR_POST_W_M,
        ],
        Color::WHITE,
        0.5,
        0.0,
    ),
    (
        [
            WALL_THICKNESS_M * 0.5,
            WINDOW_HEAD_M - WINDOW_SILL_M,
            BUILD_CELL_M - 2.0 * DOOR_POST_W_M,
        ],
        Color::WHITE,
        0.5,
        0.0,
    ),
    // 16 · wooden barricade: a row of sharpened logs, `DEPLOY_VOL`'s row.
    ([1.8, 1.4, 0.6], Color::srgb(0.420, 0.329, 0.231), 0.9, 0.0),
    // 17 · planter: a raised bed of planks, knee high, `DEPLOY_VOL`'s row.
    ([1.6, 0.5, 0.8], Color::srgb(0.396, 0.298, 0.200), 0.9, 0.0),
    // 18 · auto turret: its steel base, `DEPLOY_VOL`'s row. The gun on top is
    // a roster record, drawn by `render/sentry.rs`.
    ([0.7, 0.6, 0.7], Color::srgb(0.169, 0.176, 0.184), 0.55, 0.4),
    // 19 · vending machine: a tall steel cabinet, `DEPLOY_VOL`'s row, in a
    // painted red a shopper picks out across a compound.
    ([0.9, 1.9, 0.8], Color::srgb(0.553, 0.165, 0.137), 0.5, 0.5),
    // 20 · barbed barricade: the barricade's box, `DEPLOY_VOL`'s row.
    ([1.8, 1.4, 0.6], Color::srgb(0.420, 0.329, 0.231), 0.9, 0.0),
    // 21 · floor spikes: a board of stakes, walked over (`DEPLOY_VOL` has
    // none: the box is the model's).
    ([1.4, 0.42, 1.4], Color::srgb(0.420, 0.329, 0.231), 0.9, 0.0),
    // 22 · rug: a woven floor covering two centimetres thick, walked over;
    // `DEPLOY_FOOT`'s rectangle, in the deep teal its weave is dyed.
    (
        [1.7, 0.02, 1.1],
        Color::srgb(0.055, 0.231, 0.263),
        0.95,
        0.0,
    ),
    // 23 · water catcher: a barrel under a tarp funnel on a pole frame, as
    // wide as a barrel and chest high, `DEPLOY_VOL`'s row, in its wood.
    ([0.9, 1.1, 0.9], Color::srgb(0.420, 0.329, 0.231), 0.9, 0.0),
    // 24–30 · electricity (`sim_core::power`), greyboxes until models: the
    // generator's engine in hazard yellow, the solar panel's blue cells, a
    // battery's green steel, and the small parts as grey boxes, the ceiling
    // light a warm white. The three solid rows are `DEPLOY_VOL`'s.
    ([1.0, 0.8, 0.6], Color::srgb(0.553, 0.451, 0.122), 0.6, 0.5),
    ([1.6, 1.2, 1.0], Color::srgb(0.082, 0.122, 0.251), 0.3, 0.6),
    ([0.6, 0.5, 0.4], Color::srgb(0.200, 0.302, 0.220), 0.6, 0.4),
    (
        [0.25, 0.3, 0.15],
        Color::srgb(0.353, 0.353, 0.353),
        0.6,
        0.5,
    ),
    ([0.3, 0.2, 0.2], Color::srgb(0.302, 0.302, 0.322), 0.6, 0.5),
    ([0.3, 0.2, 0.2], Color::srgb(0.302, 0.322, 0.302), 0.6, 0.5),
    ([0.4, 0.15, 0.4], Color::srgb(0.851, 0.820, 0.702), 0.4, 0.2),
    // 31 · large box: half as long again as the small one and waist high,
    // `DEPLOY_VOL`'s row, in its wood.
    ([1.9, 0.9, 0.9], Color::srgb(0.478, 0.361, 0.227), 0.85, 0.0),
    // 32 · double doors: the garage door's rectangle, both leaves shut.
    (
        [
            WALL_THICKNESS_M * 0.5,
            LEVEL_H_M - FRAME_RIM_M,
            BUILD_CELL_M - 2.0 * FRAME_RIM_M,
        ],
        Color::srgb(0.420, 0.290, 0.169),
        0.82,
        0.0,
    ),
    // 33 · ladder: `DEPLOY_FOOT`'s rectangle, as tall as it is climbed.
    (
        [0.7, sim_core::deploy::LADDER_H_M, 0.2],
        Color::srgb(0.478, 0.361, 0.227),
        0.85,
        0.0,
    ),
];

/// The death backpack (`backpack.rs`) — a low canvas bundle where a body
/// fell, in the sleeping bag's cloth.
pub const BAG_SIZE: [f32; 3] = [0.6, 0.35, 0.45];

/// The death backpack's model (`ci/prop_kit.py`), fitted inside [`BAG_SIZE`]
/// and centred on all three axes like the cuboid it replaces, so the spawn
/// transform is unchanged. One primitive, one material.
pub const BAG_ASSET: &str = "models/prop/death_bag.glb";

/// Whether a bag's wire feet stand on the island's own ground rather than a
/// floor or the seabed's water: then it is laid on the ground as drawn
/// (`loot::surface_y`), which is not always the sim's to the centimetre.
fn on_terrain(world: &WorldId, feet: Vec3) -> bool {
    (feet.y - terrain::ground(world.seed, &world.haven, feet.x, feet.z)).abs() < 0.06
}

/// Fallback pouch envelope for items without a held model. Existing size;
/// modelled tools share the geometry and scale used by the hand.
const GITEM_SIZE: [f32; 3] = [0.3, 0.24, 0.3];

/// A loose stack's sack: **lighter and greyer than the bag's canvas**, so
/// the two objects are told apart by value as well as by size — the read
/// `ART.md` rule 3 asks for at distance, where hue goes first. Sized off
/// the bag's own colour rather than picked fresh: the same material
/// family, one step toward the ground it lies on.
const GITEM_COLOR: Color = Color::srgb(0.745, 0.667, 0.545);

/// A landed arrow (`sim-core/spent.rs`): a shaft standing in the ground
/// where it fell, head buried, leaning a little — how an arrow reads at a
/// glance, where one lying flat reads as a twig. Longer and thicker than a
/// real one, like the tracer, so it can be found in grass.
const ARROW_LEN_M: f32 = 0.8;
const ARROW_RADIUS_M: f32 = 0.012;
const ARROW_BURY_M: f32 = 0.15;
/// Lean from upright, radians: 15°–45°, drawn from the stack's id, for an
/// arrow that fell (out of a body, out of flight). One that stuck carries
/// the way it flew (wire v94) and stands at that angle instead.
const ARROW_LEAN: [f32; 2] = [0.26, 0.79];
/// How much of a stuck arrow is in the trunk, the wall or the dirt: the
/// head and a little shaft past where the sim says it went in.
const ARROW_STUCK_M: f32 = 0.1;
const ARROW_COLOR: Color = Color::srgb(0.71, 0.58, 0.40);

/// A grid address: the key both placed stores are addressed by.
pub type Addr = (u16, u16, u8, u8);

/// One drawn thing, and enough of what it was drawn *as* to know when the
/// drawing is stale. An upgrade keeps the address and changes the row; a
/// door swing keeps the row and changes the pose. Both must redraw, and
/// neither shows up as an address appearing or vanishing.
struct Live {
    entity: Entity,
    seen: u64,
    row: u8,
    open: bool,
    /// The lock it was drawn with ([`lock_bits`]): bolted on, armed, keyed.
    lock: u8,
    /// The damage band it was drawn at (wire v44). Without it here, a wall
    /// coming apart in front of the player would keep its first material
    /// forever: this loop redraws on a CHANGE, and a change nobody records
    /// is a change nobody notices.
    dmg: u8,
    /// Which corner posts it was drawn with ([`PostOwn::bits`], gap v1) —
    /// a function of its NEIGHBOURS, re-read on every reconcile, so a wall
    /// is redrawn when the wall beside it arrives or goes and takes or
    /// leaves the post they share. Zero for every shape that has none.
    own: u8,
    /// The plate it was drawn at (build plate v1).
    ///
    /// **It is redraw state for the DEPLOY store and not for the piece one**,
    /// and the asymmetry is the wire's. A piece record carries its own plate
    /// (`protocol::event::write_piece_rec`), so a piece can never be drawn
    /// before the plate that places it. A deployable's does not — it reads its
    /// column's plate out of the piece mirror — so a deploy sync that lands
    /// before its column's pieces would draw a furnace on the terrain the base
    /// is stilted over and, without this, keep it there: the loop redraws on a
    /// change, and the plate was not one of the things it compared.
    plate: i8,
    /// A rotate can change only this bit, keeping address, row and damage.
    facing: u8,
    /// The skin a deployable was drawn in (wire v143), zero for plain and
    /// while its look is still loading, so the look landing is a redraw.
    skin: u16,
    foot_drop: f32,
    /// Where a free-placed deployable was drawn standing (its feet's y).
    /// Redraw state for the reason `plate` is: the floor under it can arrive
    /// after it does, and the height is read off what is under it now.
    base_y: f32,
    /// The footprint a piece was drawn at: a flight the grid cannot name
    /// turns by its footprint alone, keeping address, row and facing.
    sock: sim_core::sock::Sock,
}

/// Shared meshes and materials, built once on first use. A base is hundreds
/// of pieces over five shapes and three materials; one `StandardMaterial`
/// per piece would be one draw call per piece.
/// The shared mesh/material pool for pieces and deployables.
///
/// `pub` for `tests/fire.rs`, the same reason `props::PropAssets` is: the
/// question "does a burnable deployable get a light child" can only be answered
/// by running the real spawn, and the real spawn needs the real pool.
pub struct Kit {
    /// One mesh per (shape, part), sized from [`shape_parts`] — the one
    /// table — and deduplicated by size, so the doorway's two posts share a
    /// mesh and the three slab shapes share one slab.
    shape_mesh: [[Option<Handle<Mesh>>; MAX_PARTS]; N_SHAPES],
    /// The straight edge shapes as ONE mesh each, per tier and corner-post
    /// ownership ([`PostOwn::bits`]): body and owned posts dressed and baked
    /// together ([`dress::edge_mesh`]), so a wall, a doorway, a window and a
    /// frame are each one entity with its mesh on it whatever they own. Per
    /// TIER since piece dress v0, because the tier is geometry now — a twig
    /// frame and a stone wall are different meshes over the same volume.
    edge_mesh: EdgeMeshes,
    /// The diagonal wall's body ([`diagonal_parts`]) — its own size, per tier.
    diag_mesh: [[[Handle<Mesh>; 2]; 3]; N_TIERS],
    /// The footings, for the shapes whose one part is sized PER ADDRESS
    /// rather than per shape — the foundations, whose skirt depth follows
    /// the terrain under their cell ([`foundation_part`]). Indexed by tier,
    /// [`skirt_step`]'s bucket, then by `Tri`, so a hundred foundations at a
    /// hundred depths are `N_TIERS × 2 × SKIRT_STEPS` meshes and the hammer
    /// highlight's one-entity contract (`Transform` + `Mesh3d`) holds.
    footing: [[[Handle<Mesh>; 2]; SKIRT_STEPS]; N_TIERS],
    /// Floors — the one-slab shapes — per tier, square then tri.
    slab: [[Handle<Mesh>; 2]; N_TIERS],
    /// The other shapes dressed per tier, by shape: the roofs (a floor's
    /// frame under a covering), the floor frames, and every riser — stairs,
    /// ramp, the turned and spiral flights and foundation steps
    /// ([`dress::roof_mesh`], [`dress::floor_frame_mesh`],
    /// [`dress::riser_mesh`]). `None` for a shape drawn some other way.
    dressed: Dressed,
    /// A ground-storey edge piece's apron, per tier and corner-post
    /// ownership ([`apron_parts`]) — the plinth under its outer half, dressed
    /// as the footing it stands in front of ([`dress::apron_mesh`]).
    apron: [[Handle<Mesh>; 4]; N_TIERS],
    /// One material per (tier, damage band). `DMG_BANDS` × `N_TIERS` = 32
    /// materials, built once — which is the whole reason the band is 3 bits
    /// and not a float: a continuous damage value would mean a material per
    /// PIECE, and a base is thousands of them.
    ///
    /// Each in [`PIECE_LOOKS`] looks — a shifted photograph and a nudged
    /// grey — so a wall of identical pieces stops reading as one stamp
    /// repeated (`ART.md` rule 7). Picked per address ([`piece_look`]), so a
    /// piece keeps its look through damage and upgrades.
    tier: [[[Handle<StandardMaterial>; PIECE_LOOKS]; DMG_BANDS as usize]; N_TIERS],
    deploy_mesh: [Handle<Mesh>; DEPLOY.len()],
    deploy_mat: [Handle<StandardMaterial>; DEPLOY.len()],
    /// The metal door: a model of its own ([`METAL_DOOR_ASSET`]), not the
    /// wooden door's planks under a metal material.
    door_metal_mesh: Handle<Mesh>,
    door_metal: Handle<StandardMaterial>,
    /// A bolted-on lock, drawn ([`spawn_lock`]): the code lock's keypad
    /// and the key lock's hasp and padlock, the same models the hand holds
    /// ([`LOCK_ASSET`]).
    lock_mesh: [Handle<Mesh>; 2],
    lock_mat: [Handle<StandardMaterial>; 2],
    /// The code lock's light: green open, red locked.
    led_mesh: Handle<Mesh>,
    led_mat: [Handle<StandardMaterial>; 2],
    shutters_open: Handle<Mesh>,
    /// Double doors ([`double_door_mesh`]), by metal then open, and the
    /// metal ones' material (wood is the archetype's own).
    double_door: [[Handle<Mesh>; 2]; 2],
    double_door_metal: Handle<StandardMaterial>,
    bag_mesh: Handle<Mesh>,
    /// An opened supply crate (`beacons::CRATE_GLB`).
    supply_mesh: Handle<Mesh>,
    supply_mat: Handle<StandardMaterial>,
    bag_mat: Handle<StandardMaterial>,
    /// A killed animal's death bag, drawn as its carcass (v84): one model
    /// per species, indexed by `WireBag::species` (`mobs::CARCASS_GLB`).
    carcass_mesh: [Handle<Mesh>; sim_core::mob::MOB_KINDS],
    carcass_mat: [Handle<StandardMaterial>; sim_core::mob::MOB_KINDS],
    gitem_mesh: Handle<Mesh>,
    gitem_mat: Handle<StandardMaterial>,
    arrow_mesh: Handle<Mesh>,
    arrow_mat: Handle<StandardMaterial>,
}

/// [`Kit::edge_mesh`]: tier, shape, ownership, soft side.
type EdgeMeshes = [[[[Option<Handle<Mesh>>; 2]; 4]; N_SHAPES]; N_TIERS];
/// [`Kit::dressed`]: tier, shape.
type Dressed = [[Option<Handle<Mesh>>; N_SHAPES]; N_TIERS];

impl Kit {
    /// The material a piece of `material` at `addr` draws in at damage band
    /// `dmg`.
    pub fn piece_material(&self, material: u8, dmg: u8, addr: Addr) -> Handle<StandardMaterial> {
        self.tier[(material as usize).min(N_TIERS - 1)][(dmg as usize).min(DMG_BANDS as usize - 1)]
            [piece_look(addr)]
        .clone()
    }

    /// The mesh a piece of `shape` in `material` draws with at `loc`.
    ///
    /// **Per tier, and read on every spawn** — an upgrade keeps the address
    /// and changes the row, `stream` respawns on a row change, and this is
    /// where the new row's tier picks the new geometry, so an upgraded wall
    /// can never keep its twig frame. `step` is the footing's skirt bucket
    /// ([`footing_of`]) and only the foundations read it; `own` and
    /// `soft_side` only the edge shapes.
    pub fn piece_mesh(
        &self,
        shape: u8,
        material: u8,
        loc: u8,
        own: PostOwn,
        soft_side: bool,
        step: usize,
    ) -> Handle<Mesh> {
        let t = (material as usize).min(N_TIERS - 1);
        let side = usize::from(soft_side);
        let tri = matches!(
            shape,
            SHAPE_TRI_FOUNDATION | SHAPE_TRI_FLOOR | SHAPE_TRI_ROOF
        );
        if matches!(
            shape,
            sim_core::build::SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION
        ) {
            return self.footing[t][step.min(SKIRT_STEPS - 1)][usize::from(tri)].clone();
        }
        if matches!(shape, SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL)
            && (loc == LOC_DIAG_A || loc == LOC_DIAG_B)
        {
            let kind = match shape {
                SHAPE_HALF_WALL => 1,
                SHAPE_LOW_WALL => 2,
                _ => 0,
            };
            return self.diag_mesh[t][kind][side].clone();
        }
        let s = (shape as usize).min(N_SHAPES - 1);
        if is_edge_shape(shape) {
            return self.edge_mesh[t][s][own.bits() as usize][side]
                .clone()
                .expect("every edge shape has a mesh per tier and ownership");
        }
        if let Some(h) = &self.dressed[t][s] {
            return h.clone();
        }
        if is_slab(shape) {
            return self.slab[t][usize::from(tri)].clone();
        }
        self.shape_mesh[s][0]
            .clone()
            .expect("every live part has a mesh")
    }
}

impl Kit {
    /// The apron a ground-storey edge piece of `material` hangs under its
    /// foot ([`apron_parts`]) for the posts it owns.
    pub fn apron_mesh(&self, material: u8, own: PostOwn) -> Handle<Mesh> {
        self.apron[(material as usize).min(N_TIERS - 1)][own.bits() as usize].clone()
    }
}

/// Is `shape` drawn as one level slab a cell across — a floor or a roof,
/// square or half — rather than a frame, a flight or a footing? Read off the
/// parts table, so a shape the table draws as a slab is dressed as one.
pub fn is_slab(shape: u8) -> bool {
    let (parts, n) = shape_parts(shape);
    let p = parts[0];
    n == 1
        && matches!(p.kind, PartKind::Box | PartKind::Tri)
        && p.size == Vec3::new(BUILD_CELL_M, SLAB_T, BUILD_CELL_M)
        && !matches!(
            shape,
            sim_core::build::SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION
        )
}

struct LootLive {
    entity: Entity,
    seen: u64,
    item: u16,
    name: [u8; protocol::MAX_ITEM_NAME_BYTES],
    wanted: Option<usize>,
    model: Option<usize>,
    /// The skin `model` is drawn in (v102), zero for plain — and for a
    /// skin the catalog does not know yet, so its landing reads as a change.
    skin: u16,
    /// The throw it came in on (v114), so a redraw mid-flight carries on
    /// flying rather than starting again or dropping into place.
    flight: Option<super::loot::Flight>,
}

#[derive(Resource, Default)]
pub struct StructRing {
    pieces: HashMap<Addr, Live>,
    deploys: HashMap<Addr, Live>,
    bags: HashMap<u32, Live>,
    gitems: HashMap<u32, LootLive>,
    pending_loot: bool,
    kit: Option<Kit>,
    gen: u64,
    /// `ClientCore::pending_pieces_gen` as last drawn: a click or an expiry
    /// changes what is drawn without any news from the wire.
    pending_pieces_gen: u32,
}

impl StructRing {
    /// The entity drawing the piece or deployable at `addr`, if one stands.
    ///
    /// Exists for the hammer's highlight, which needs the thing the player is
    /// looking at rather than a second derivation of where it would be. The
    /// addressing arithmetic in `spawn_piece` is subtle enough — edge pieces
    /// are canonical to a cell's low-x or low-z boundary, so the same physical
    /// edge is never addressable twice — that a highlight computing its own
    /// transform would be a second implementation of it, and the wheel's
    /// oldest rule says what that costs.
    pub fn entity_at(&self, addr: Addr, deploy: bool) -> Option<Entity> {
        let map = if deploy { &self.deploys } else { &self.pieces };
        map.get(&addr).map(|l| l.entity)
    }

    /// The mesh a deployable of `arch` is drawn with, once its model has a
    /// handle — so the deploy ghost previews the model it will become rather
    /// than a box of its size. `None` for an archetype drawn as a cuboid or
    /// an insert, and before the kit is built.
    pub fn deploy_mesh(&self, arch: u8) -> Option<Handle<Mesh>> {
        let kit = self.kit.as_ref()?;
        let idx = arch as usize;
        if arch != ARCH_LADDER {
            DEPLOY_ASSET.get(idx)?.as_ref()?;
        }
        kit.deploy_mesh.get(idx).cloned()
    }

    /// [`StructRing::deploy_mesh`]'s material, under the same conditions.
    pub fn deploy_mat(&self, arch: u8) -> Option<Handle<StandardMaterial>> {
        let kit = self.kit.as_ref()?;
        let idx = arch as usize;
        DEPLOY_ASSET.get(idx)?.as_ref()?;
        kit.deploy_mat.get(idx).cloned()
    }

    /// Standing counts: pieces, deployables, bags. For the gates and for
    /// nothing on the hot path.
    pub fn counts(&self) -> (usize, usize, usize) {
        (self.pieces.len(), self.deploys.len(), self.bags.len())
    }
}

/// The world y a piece at `level` sits at, given the terrain under its cell.
///
/// **This is collision truth, not a look, and since 2026-08-15 it is not a
/// copy of it either.** This function restated `collide::col_base_y`'s
/// expression for the whole life of the native client — two crates, one
/// formula, hand-kept in lockstep, which is the exact mirror-drift shape
/// `CLAUDE.md` warns about — and the day the sim's height rule changed (the
/// build lattice, `build::column_floor_y`) is the day the copy would have
/// silently drawn every floor off the surface the sim walks players on. It
/// calls the sim's one implementation now; the storey term is the only
/// arithmetic left here.
///
/// **`plate` is the column's stored floor offset** (build plate v1,
/// `build::plate_for`), and it is a parameter rather than a lookup for the
/// reason every emit in this file takes its address: the caller knows which
/// column it is drawing and where its plate came from — a standing piece
/// carries it on the record, and the ghost asks `plate_for` for the one a
/// placement WOULD get. A lookup here would make a preview impossible to
/// draw, because the column it previews does not exist yet.
pub fn level_base_y(
    seed: u64,
    haven: &terrain::Haven,
    cx: u16,
    cz: u16,
    level: u8,
    plate: i8,
) -> f32 {
    sim_core::build::column_floor_y(seed, haven, cx, cz, plate) + sim_core::build::level_y(level)
}

/// The world XZ of a cell's centre.
pub fn cell_center(cx: u16, cz: u16) -> (f32, f32) {
    (
        cx as f32 * BUILD_CELL_M + BUILD_CELL_M * 0.5,
        cz as f32 * BUILD_CELL_M + BUILD_CELL_M * 0.5,
    )
}

/// The stair ramp's pitch, radians — the slope of the surface the sim
/// actually stands a player on, derived rather than typed.
///
/// **This was `FRAC_PI_4` until 2026-08-21 and it was right by coincidence.**
/// `collide::piece_ground` walks a rider up `floor + frac·LEVEL_H_M` across
/// `BUILD_CELL_M` of z, so the sim's ramp rises `LEVEL_H_M` per `BUILD_CELL_M`
/// — 45° only while those two numbers are equal, which they are today and
/// which nothing enforces. A literal 45° here is the hand-kept mirror
/// `CLAUDE.md` warns about twice: move the storey height and the drawn tread
/// silently stops being the walked one, with every gate in the repo green.
pub fn stairs_pitch() -> f32 {
    LEVEL_H_M.atan2(BUILD_CELL_M)
}

/// How far a stairs ramp runs along its own slope, metres — the cell's
/// diagonal, so the tread's z extent is exactly the cell and its rise is
/// exactly the storey.
///
/// Shared with the build ghost for the same reason the doorway numbers are: a
/// preview the wrong length is a preview of a different piece. It was a typed
/// 4.15 m, which is 0.09 m short of the diagonal — so the drawn tread stopped
/// 0.066 m below the storey it delivers you to.
pub fn stairs_run() -> f32 {
    (BUILD_CELL_M * BUILD_CELL_M + LEVEL_H_M * LEVEL_H_M).sqrt()
}

/// Where the ramp slab's centre goes, relative to the piece's base point, so
/// that the slab's **top face** is the line the sim walks a player up: the
/// storey's mid-point, pushed half a thickness along the ramp's own DOWNWARD
/// normal.
///
/// **This is the 0.212 m the stairs were wrong by** (measured 2026-08-21,
/// `tests/lattice_geom.rs` §A). The part was centred on the storey's
/// mid-height, which puts the ramp's *centre plane* on the sim's surface and
/// its top face `SLAB_T / (2·cos θ)` above it — a uniform 21 cm of tread the
/// player's feet were inside for the whole climb. A slab has a thickness and
/// the sim's ramp has none, so which of the slab's faces is the surface is a
/// decision rather than a detail: it is the top one, because that is the face
/// a player sees themselves standing on.
///
/// **Half a thickness DOWN-NORMAL, not half a thickness down.** Dropping the
/// centre vertically puts the top face on the right line and slides it
/// `(SLAB_T/2)·sin θ` down that line — the tread then overhangs the cell
/// below by 0.106 m and stops 0.106 m short of the storey it delivers you to.
/// The normal offset moves the face onto the line and leaves it spanning
/// exactly `z ∈ [0, BUILD_CELL_M]`, `y ∈ [0, LEVEL_H_M]`, which is exactly
/// what `collide::piece_ground` ramps over.
pub fn stairs_offset() -> Vec3 {
    let (sin, cos) = stairs_pitch().sin_cos();
    Vec3::new(
        0.0,
        LEVEL_H_M * 0.5 - SLAB_T * 0.5 * cos,
        SLAB_T * 0.5 * sin,
    )
}

/// Cosmetic riser count (DECISIONS.md §open, stair visuals v0).
/// The first and last treads are half-depth landings; the smooth collision
/// ramp passes through every other tread's centre, at most half a rise away.
pub const STAIR_RISERS: usize = 20;

/// An edge part's vertical extent under the edge drop: `(height, centre)`
/// for a band `y0..y1` in storey-local metres, with a foot on the storey base
/// moved to `-EDGE_DROP_M` and a head on the storey top to
/// `LEVEL_H_M - EDGE_DROP_M`. A band that starts or ends strictly inside the
/// storey — a sill's top, a lintel's underside, a window's head — is
/// untouched, because those are the heights the sim's shot walk agrees with
/// (`RENDER.md` §8: the frame may not lie about where a player can walk, or
/// an arrow fly).
pub fn edge_band(y0: f32, y1: f32) -> (f32, f32) {
    let lo = if y0 <= 0.0 { -EDGE_DROP_M } else { y0 };
    let hi = if y1 >= LEVEL_H_M {
        LEVEL_H_M - EDGE_DROP_M
    } else {
        y1
    };
    (hi - lo, (hi + lo) * 0.5)
}

/// The doorway's lintel band, storey-local: from the sim's opening head
/// (`collide::DOOR_HEAD_M`, the height `edge_hit` refuses at) to the
/// edge-dropped storey top. Derived, so the underside IS the opening's height
/// rather than a third number that happens to agree with it.
///
/// **Public because the BUILD GHOST draws the same doorway** and the two must
/// not disagree. `RENDER.md` §8 states the stake in one line — the opening is
/// 1.2 m x 2.1 m because `collide::edge_hit` blocks exactly `t` in `[0, 0.9]`
/// and `[2.1, 3.0]`, so "draw it elsewhere and the frame lies about where a
/// player can walk". A ghost that lies about it lies one step earlier, while
/// the player is still deciding.
pub fn lintel_band() -> (f32, f32) {
    let (h, c) = edge_band(sim_core::collide::DOOR_HEAD_M, LEVEL_H_M);
    (c - h * 0.5, c + h * 0.5)
}

/// The doorway's drawn posts: `(width, gap)` — how wide each is along the
/// edge, and how far its centre sits from the piece's mid.
///
/// The sim's post spans `DOOR_POST_W_M` in from the boundary. The drawn one
/// starts where the corner post's face is (`post_w() / 2` in) and runs to the
/// same inner face, so the corner post and the door post together are exactly
/// the sim's solid and share no face: the two abut at the corner post's face
/// and their heads are edge-dropped alike.
pub fn door_post_span() -> (f32, f32) {
    let w = DOOR_POST_W_M - post_w() * 0.5;
    let centre_from_end = post_w() * 0.5 + w * 0.5;
    (w, BUILD_CELL_M * 0.5 - centre_from_end)
}

/// Half the distance between the two drawn door posts' centres, metres.
pub fn door_post_gap() -> f32 {
    door_post_span().1
}

/// The clear span between the posts, metres — the sim's own opening, since
/// the seam went. The lintel spans exactly this.
pub fn door_opening_w() -> f32 {
    (BUILD_CELL_M - 2.0 * DOOR_POST_W_M).max(0.1)
}

/// A box part of an edge piece: the wall's thickness across the boundary,
/// the band `y0..y1` tall under the edge drop, `len` along the edge centred
/// `z` from the piece's mid.
fn edge_part(y0: f32, y1: f32, len: f32, z: f32, role: PartRole) -> Part {
    let (h, c) = edge_band(y0, y1);
    Part {
        size: Vec3::new(WALL_THICKNESS_M, h, len),
        offset: Vec3::new(0.0, c, z),
        x_rot: 0.0,
        kind: PartKind::Box,
        role,
    }
}

/// The two corner posts every straight edge piece emits — square, a wall's
/// thickness plus the proud rim across, the full edge-dropped storey tall,
/// centred on the piece's two corners. The ghost draws both; the standing
/// piece draws the ones [`post_owner`] gives it.
pub fn corner_posts() -> [Part; 2] {
    let (h, c) = edge_band(0.0, LEVEL_H_M);
    let w = post_w();
    let post = |z: f32, role: PartRole| Part {
        size: Vec3::new(w, h, w),
        offset: Vec3::new(0.0, c, z),
        x_rot: 0.0,
        kind: PartKind::Box,
        role,
    };
    [
        post(-BUILD_CELL_M * 0.5, PartRole::PostLow),
        post(BUILD_CELL_M * 0.5, PartRole::PostHigh),
    ]
}

/// One drawn part of a build shape: the box's full extents, its centre, and
/// the pitch it carries.
///
/// The offset is relative to the piece's **base point** — the address's
/// canonical anchor in the low-x/plane orientation: the low-x boundary's
/// midpoint for an edge piece, the cell centre for a body piece, always at
/// the level's base height (`level_base_y`). A low-z edge is the same parts
/// under the root's quarter-turn ([`base_transform`]), exactly as the sim
/// canonicalises the two edges to one shape (`build.rs`).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Part {
    /// Full extents of the box, metres.
    pub size: Vec3,
    /// The box centre, metres, relative to the base point.
    pub offset: Vec3,
    /// Rotation about the part's local X axis, radians — the stairs' ramp
    /// pitch. Zero for every other shape.
    pub x_rot: f32,
    /// What fills the extents: a cuboid, a stepped ramp, or the NW-cornered
    /// half-cell prism. Stairs retain the smooth ramp's frame and dimensions;
    /// their horizontal treads deviate by at most half a riser. Orientation
    /// is NOT here — the four halves
    /// and both diagonals are one drawn object under the quarter- and
    /// eighth-turns [`base_transform`] hangs on the ROOT, exactly as a
    /// north edge has always been the west edge turned.
    pub kind: PartKind,
    /// Which end of an edge piece this is, for the corner-post rule.
    pub role: PartRole,
}

/// [`Part::role`]: the body of a piece, or the corner post at one of an edge
/// piece's two ends — the low end being the boundary's low-z / low-x corner
/// (part-local −z), the high end the other. `spawn_piece` draws the posts
/// [`post_owner`] gives the piece and the ghost draws both.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PartRole {
    #[default]
    Body,
    PostLow,
    PostHigh,
}

/// [`Part::kind`]'s mesh fillings.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum PartKind {
    #[default]
    Box,
    /// An equilateral triangular prism (freeform W3), `size.x` a side,
    /// its centroid at the part's origin and its first side along +x on
    /// the −z side — the lattice's triangle at direction 0
    /// (`sock::Sock::tri_from`), which [`posed_transform`] turns into
    /// place. `size.z` scales a unit mesh like `size.x` does.
    Tri,
    /// Treads and risers in the smooth ramp's local frame. Keeping that
    /// frame lets the existing placement checks still compare the ramp
    /// against collision; `tests/stairs.rs` checks the actual tread mesh.
    Stairs,
    Circulation(u8),
    TriFrame,
}

impl Part {
    /// The part's transform relative to the base point. Scale is untouched,
    /// so the ghost can put the unit cube's scale on top of it.
    pub fn transform(&self) -> Transform {
        Transform::from_translation(self.offset).with_rotation(Quat::from_rotation_x(self.x_rot))
    }
}

/// The most parts any shape emits — the window's sill, header and two
/// jambs, plus its two corner posts (the doorway held this at 3 until
/// catalogue v1, the window at 4 until the posts).
pub const MAX_PARTS: usize = 6;

/// How many shapes the parts table covers: the sim's own last shape, plus
/// one. A shape past it is drawn as the fallback slab, same as one the
/// table has no arm for.
pub const N_SHAPES: usize = sim_core::build::SHAPE_TRI_FLOOR_FRAME as usize + 1;

/// Which parts a shape has and where they go — **the one table** both the
/// standing piece ([`spawn_piece`]) and the build ghost (`ghost::track`)
/// emit from (`NOW.md` §0u item 1).
///
/// It used to be written twice, and the copies had already diverged the way
/// only a duplicate can: the ghost drew the doorway's lintel centred at
/// 1.05 m — waist height, hanging in the opening it exists to cap — where
/// the piece drew it at 2.55 m, undersides 0.6 m against 2.1 m. And the
/// ghost previewed stairs as a level plate where the piece pitches its ramp.
/// Both files shared every CONSTANT and still disagreed, because which parts
/// exist and where they go was layout, not dimension, and the layout was the
/// half nothing gated. `crates/client/tests/ghost.rs` now reads this table's
/// own emit against the sim.
///
/// Returns a fixed array and a live count rather than pushing to a `Vec`:
/// the ghost reads it on the frame path, and a [`Part`] is plain data.
pub fn shape_parts(shape: u8) -> ([Part; MAX_PARTS], usize) {
    let none = Part::default();
    // The run between the two corner posts, which is what every straight
    // edge body spans: the bodies abut the posts, never overlap them.
    let between = BUILD_CELL_M - post_w();
    let [mut lo, mut hi] = corner_posts();
    if matches!(shape, SHAPE_HALF_WALL | SHAPE_LOW_WALL) {
        let delta = sim_core::build::wall_height(shape) - LEVEL_H_M;
        for p in [&mut lo, &mut hi] {
            p.size.y += delta;
            p.offset.y += delta * 0.5;
        }
    }
    let body = PartRole::Body;
    let wall = || {
        let mut p = edge_part(0.0, LEVEL_H_M, between, 0.0, body);
        let delta = sim_core::build::wall_height(shape) - LEVEL_H_M;
        p.size.y += delta;
        p.offset.y += delta * 0.5;
        p
    };
    match shape {
        shape if shape != SHAPE_STAIRS && sim_core::circulation::is_riser(shape) => (
            [
                Part {
                    size: Vec3::ONE,
                    kind: PartKind::Circulation(shape),
                    ..Part::default()
                },
                none,
                none,
                none,
                none,
                none,
            ],
            1,
        ),
        sim_core::build::SHAPE_TRI_FLOOR_FRAME => (
            [
                Part {
                    size: Vec3::ONE,
                    kind: PartKind::TriFrame,
                    ..Part::default()
                },
                none,
                none,
                none,
                none,
                none,
            ],
            1,
        ),
        SHAPE_FLOOR_FRAME => {
            let half = BUILD_CELL_M * 0.5;
            let inset = half - FRAME_RIM_M * 0.5;
            let inner = BUILD_CELL_M - 2.0 * FRAME_RIM_M;
            let rail = |size, x, z| Part {
                size,
                offset: Vec3::new(x, -SLAB_T * 0.5, z),
                ..Part::default()
            };
            (
                [
                    rail(Vec3::new(FRAME_RIM_M, SLAB_T, BUILD_CELL_M), -inset, 0.0),
                    rail(Vec3::new(FRAME_RIM_M, SLAB_T, BUILD_CELL_M), inset, 0.0),
                    rail(Vec3::new(inner, SLAB_T, FRAME_RIM_M), 0.0, -inset),
                    rail(Vec3::new(inner, SLAB_T, FRAME_RIM_M), 0.0, inset),
                    none,
                    none,
                ],
                4,
            )
        }
        SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL => ([wall(), lo, hi, none, none, none], 3),
        SHAPE_DOORWAY => {
            // Two posts hugging each end of the edge, the lintel over what
            // they leave, and the corner posts they abut.
            let (w, gap) = door_post_span();
            let (head, _) = lintel_band();
            (
                [
                    edge_part(0.0, LEVEL_H_M, w, -gap, body),
                    edge_part(0.0, LEVEL_H_M, w, gap, body),
                    // The lintel's underside is the top of the opening the
                    // sim refuses to let a player through (`DOOR_HEAD_M`);
                    // its head is edge-dropped like every other.
                    edge_part(head, LEVEL_H_M, door_opening_w(), 0.0, body),
                    lo,
                    hi,
                    none,
                ],
                5,
            )
        }
        SHAPE_STAIRS => (
            [
                // The sim's smooth ramp frame, filled with horizontal treads
                // by part_mesh. Both the ghost and the standing piece use it.
                Part {
                    size: Vec3::new(BUILD_CELL_M, SLAB_T, stairs_run()),
                    offset: stairs_offset(),
                    x_rot: -stairs_pitch(),
                    kind: PartKind::Stairs,
                    role: body,
                },
                none,
                none,
                none,
                none,
                none,
            ],
            1,
        ),
        SHAPE_WINDOW => {
            // Sill, header, two jambs around the aperture the sim's shot walk
            // passes, and the corner posts — every extent is the collision
            // constant itself (`collide::window_solid_at`), so the drawn hole
            // IS the hole an arrow threads. The jambs reuse the doorway's
            // post width and gap on purpose: one opening family, one set of
            // numbers.
            let (w, gap) = door_post_span();
            (
                [
                    edge_part(0.0, WINDOW_SILL_M, between, 0.0, body),
                    edge_part(WINDOW_HEAD_M, LEVEL_H_M, between, 0.0, body),
                    edge_part(WINDOW_SILL_M, WINDOW_HEAD_M, w, -gap, body),
                    edge_part(WINDOW_SILL_M, WINDOW_HEAD_M, w, gap, body),
                    lo,
                    hi,
                ],
                6,
            )
        }
        SHAPE_FRAME => (
            // The top beam and the two corner posts, and nothing else: the
            // sim's rim is `FRAME_RIM_M` = 0.15 in from each end, which is
            // exactly the half of a corner post that lies inside the cell
            // (`collide::frame_solid_at`), so the posts ARE the jambs. The
            // opening is the piece.
            [
                edge_part(LEVEL_H_M - FRAME_RIM_M, LEVEL_H_M, between, 0.0, body),
                lo,
                hi,
                none,
                none,
                none,
            ],
            3,
        ),
        SHAPE_TRI_FOUNDATION | SHAPE_TRI_FLOOR | SHAPE_TRI_ROOF => (
            [
                // One equilateral prism; every triangle the lattice holds is
                // this part under its own turn (`posed_transform`).
                Part {
                    size: Vec3::new(BUILD_CELL_M, SLAB_T, BUILD_CELL_M),
                    offset: Vec3::new(0.0, -SLAB_T * 0.5, 0.0),
                    x_rot: 0.0,
                    kind: PartKind::Tri,
                    role: body,
                },
                none,
                none,
                none,
                none,
                none,
            ],
            1,
        ),
        // Foundation / floor / roof — and any shape the defs name that this
        // table does not: the slab whose TOP is the level plane, which is
        // the surface the sim stands players on, exactly the cell across.
        _ => (
            [
                Part {
                    size: Vec3::new(BUILD_CELL_M, SLAB_T, BUILD_CELL_M),
                    offset: Vec3::new(0.0, -SLAB_T * 0.5, 0.0),
                    x_rot: 0.0,
                    kind: PartKind::Box,
                    role: body,
                },
                none,
                none,
                none,
                none,
                none,
            ],
            1,
        ),
    }
}

/// The parts a DIAGONAL wall draws: one body the cell's own span — the root
/// scales it by √2 into the cell's diagonal (`base_transform`) — dropped a
/// further [`DIAG_DROP_M`] at its head, and no posts. Its own emit rather
/// than the straight wall's, because the straight body is trimmed to run
/// between two posts the diagonal does not have, and its head sits where a
/// straight wall's post would share a plane with it.
pub fn diagonal_parts() -> ([Part; MAX_PARTS], usize) {
    let lo = -EDGE_DROP_M;
    let hi = LEVEL_H_M - EDGE_DROP_M - DIAG_DROP_M;
    (
        [
            Part {
                size: Vec3::new(WALL_THICKNESS_M, hi - lo, BUILD_CELL_M),
                offset: Vec3::new(0.0, (hi + lo) * 0.5, 0.0),
                x_rot: 0.0,
                kind: PartKind::Box,
                role: PartRole::Body,
            },
            Part::default(),
            Part::default(),
            Part::default(),
            Part::default(),
            Part::default(),
        ],
        1,
    )
}

/// The parts a shape draws at a location: [`shape_parts`], except that a
/// wall on a diagonal is [`diagonal_parts`]. What the ghost and the kit both
/// read, so a diagonal previews as the object it becomes.
pub fn parts_for(shape: u8, loc: u8) -> ([Part; MAX_PARTS], usize) {
    if matches!(shape, SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL)
        && (loc == LOC_DIAG_A || loc == LOC_DIAG_B)
    {
        let (mut parts, n) = diagonal_parts();
        let delta = sim_core::build::wall_height(shape) - LEVEL_H_M;
        parts[0].size.y += delta;
        parts[0].offset.y += delta * 0.5;
        (parts, n)
    } else {
        shape_parts(shape)
    }
}

/// Is `shape` a straight-edge piece, the kind that ends at two corners and
/// takes part in the post rule?
pub fn is_edge_shape(shape: u8) -> bool {
    matches!(
        shape,
        SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL | SHAPE_DOORWAY | SHAPE_WINDOW | SHAPE_FRAME
    )
}

/// Which of its two corner posts an edge piece draws (Rust's conditional
/// models, ported — `reference/BUILDING.md` §7d).
///
/// At a corner where up to four straight edge pieces meet, exactly ONE draws
/// the post — the first present in a fixed order — so two posts never
/// coincide (coincident posts z-fight) and no corner is bare. The order, for
/// the corner at cell `(px, pz)`'s low-x/low-z point:
///
/// 1. the low-x edge of `(px, pz)`, whose low end is this corner;
/// 2. the low-z edge of `(px, pz)`, likewise;
/// 3. the low-x edge of `(px, pz - 1)`, whose HIGH end is this corner;
/// 4. the low-z edge of `(px - 1, pz)`, likewise.
///
/// Read off the predictor's own collision index (`ClientCore::cols`) at
/// spawn time, and re-read on every reconcile — `stream` keeps the answer
/// beside the entity and redraws the piece when it changes, which is how a
/// wall's post moves to the wall that arrived beside it. Every edge shape
/// counts; a diagonal takes no post and blocks none.
pub fn post_owner(cols: &ColIndex, cx: u16, cz: u16, level: u8, loc: u8) -> PostOwn {
    // The corner at each end — as (px, pz), possibly off the grid's far
    // edge — and this piece's rank in the order above at that corner.
    type Corner = (Option<u16>, Option<u16>);
    let (low, high, low_rank, high_rank): (Corner, Corner, u8, u8) = match loc {
        LOC_EDGE_XLO => ((Some(cx), Some(cz)), (Some(cx), cz.checked_add(1)), 0, 2),
        LOC_EDGE_ZLO => ((Some(cx), Some(cz)), (cx.checked_add(1), Some(cz)), 1, 3),
        _ => return PostOwn::default(),
    };
    let height = cols.get(cx, cz).edge_height(loc, level);
    let owns = |corner: Corner, rank: u8| -> bool {
        let (Some(px), Some(pz)) = corner else {
            return true;
        };
        let candidates = [
            (Some(px), Some(pz), LOC_EDGE_XLO),
            (Some(px), Some(pz), LOC_EDGE_ZLO),
            (Some(px), pz.checked_sub(1), LOC_EDGE_XLO),
            (px.checked_sub(1), Some(pz), LOC_EDGE_ZLO),
        ];
        candidates.into_iter().enumerate().all(|(r, (x, z, edge))| {
            if !edge_at(cols, x, z, level, edge) {
                return true;
            }
            let other = cols.get(x.unwrap(), z.unwrap()).edge_height(edge, level);
            other < height || (other == height && r >= rank as usize)
        })
    };
    PostOwn {
        low: owns(low, low_rank),
        high: owns(high, high_rank),
    }
}

/// [`post_owner`] for an edge piece the grid cannot name, asked of its
/// building's lattice (freeform): at each end, every other edge piece of
/// its storey in the same building that meets that corner — found by the
/// twelve lattice directions out of it — and the post goes, as on the
/// grid, to the tallest; between equals, to a piece the grid names (whose
/// own rule cannot see this one), then to the lowest id.
pub fn posed_post_owner(
    store: &sim_core::build::Pieces,
    defs: &sim_core::build::BuildContent,
    rec: &sim_core::build::PieceRec,
) -> PostOwn {
    let height = |r: &sim_core::build::PieceRec| {
        defs.pieces
            .get(r.row as usize)
            .map_or(0.0, |d| sim_core::build::wall_height(d.shape))
    };
    let mine = height(rec);
    let (ends, _) = rec.sock.corners();
    let owns = |corner: sim_core::lattice::LPt| {
        (0..12u8).all(|dir| {
            let addr = sim_core::sock::PieceAddr {
                bld: rec.bld,
                level: rec.level,
                sock: sim_core::sock::Sock::edge_from(corner, dir),
            };
            let Some(i) = store.find_addr(&addr) else {
                return true;
            };
            let other = store.entries()[i];
            if other.id == rec.id
                || !defs
                    .pieces
                    .get(other.row as usize)
                    .is_some_and(|d| is_edge_shape(d.shape))
            {
                return true;
            }
            let theirs = height(&other);
            theirs < mine || (theirs == mine && !other.on_grid() && other.id > rec.id)
        })
    };
    PostOwn {
        low: owns(ends[0]),
        high: owns(ends[1]),
    }
}

/// Which corner posts a standing edge piece draws — [`post_owner`]'s answer,
/// and `Live`'s redraw key for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PostOwn {
    pub low: bool,
    pub high: bool,
}

impl PostOwn {
    /// Both, for the ghost and for an edge piece with nothing beside it.
    pub const BOTH: Self = Self {
        low: true,
        high: true,
    };

    /// Two bits — the kit's index into its per-ownership meshes.
    pub fn bits(self) -> u8 {
        (self.low as u8) | ((self.high as u8) << 1)
    }

    pub fn from_bits(bits: u8) -> Self {
        Self {
            low: bits & 1 != 0,
            high: bits & 2 != 0,
        }
    }

    /// Does this ownership draw `role`?
    pub fn draws(self, role: PartRole) -> bool {
        match role {
            PartRole::Body => true,
            PartRole::PostLow => self.low,
            PartRole::PostHigh => self.high,
        }
    }
}

/// Does any straight edge piece stand on the named boundary at `level`, in
/// the client's mirror? Every edge shape — a doorway, a window and a frame
/// end at corners exactly as a wall does.
fn edge_at(cols: &ColIndex, cx: Option<u16>, cz: Option<u16>, level: u8, loc: u8) -> bool {
    let (Some(cx), Some(cz)) = (cx, cz) else {
        return false;
    };
    if (cx as usize) >= sim_core::limits::MAX_BUILD_COORD
        || (cz as usize) >= sim_core::limits::MAX_BUILD_COORD
    {
        return false;
    }
    let m = cols.get(cx, cz);
    let mask = if loc == LOC_EDGE_XLO {
        m.half_xlo | m.low_xlo | m.walls_xlo | m.doors_xlo | m.wins_xlo | m.frames_xlo
    } else {
        m.half_zlo | m.low_zlo | m.walls_zlo | m.doors_zlo | m.wins_zlo | m.frames_zlo
    };
    mask & (1u16 << level) != 0
}

/// How far below the lowest ground sample under its cell a foundation's
/// skirt sinks, metres — so a slope's dip between samples cannot open a
/// lit crack under the wall of earth. Cosmetic (`DECISIONS.md` §open,
/// "build base lattice v0").
pub const SKIRT_SINK_M: f32 = 0.35;
/// The skirt's depth ceiling, metres. On ground steep enough to beat it
/// the skirt hangs rather than growing without bound — the cap is wall
/// 4's habit applied to a mesh.
pub const SKIRT_MAX_M: f32 = 4.0;
/// The step the drawn skirt's depth is quantised to, metres.
///
/// **Why a continuous depth had to become a discrete one.** The skirt is the
/// one piece dimension that varies per ADDRESS, and it used to be drawn as a
/// shared unit cube stretched by the transform — which is exactly what a
/// metre-scaled UV cannot survive, because UVs do not scale with a transform
/// (a 4 m skirt would wear one tile of stone stretched over its whole
/// height). Quantising lets the kit cache one true-size mesh per depth and
/// pick, so a hundred foundations at a hundred depths are still
/// [`SKIRT_STEPS`] meshes and every one of them is correctly textured.
///
/// It rounds **up**, never down: a deeper skirt is still buried, where a
/// shallower one could lift its bottom out of the ground and re-open the
/// floating-plank screenshot the skirt exists to close. `tests/ghost.rs`
/// gates that directly — the bottom must sit under every ground sample.
pub const SKIRT_STEP_M: f32 = 0.25;
/// How many quantised depths span [`SLAB_T`]..=[`SKIRT_MAX_M`] at
/// [`SKIRT_STEP_M`]. Not derived in a const — `f32::ceil` is not const — so
/// `tests/pieces.rs` §C sweeps the range and fails if this is short.
pub const SKIRT_STEPS: usize = 16;

/// The bucket a raw skirt depth draws at: its index, and the depth itself.
///
/// **One implementation, two callers** — [`foundation_part`] takes the depth
/// and `build_kit`/`spawn_piece` take the index — for the reason every shared
/// emit in this file exists: a mesh picked by one rule and sized by another
/// is two rules, and they drift.
pub fn skirt_step(raw: f32) -> (usize, f32) {
    let over = (raw - SLAB_T).max(0.0);
    let steps = (over / SKIRT_STEP_M).ceil() as usize;
    let steps = steps.min(SKIRT_STEPS - 1);
    (
        steps,
        (SLAB_T + steps as f32 * SKIRT_STEP_M).min(SKIRT_MAX_M),
    )
}

/// The one drawn part of a foundation at its address: the slab whose top
/// is the level plane, exactly the cell across, extended DOWN as a skirt
/// until it is buried in the ground under every corner of its cell.
///
/// **Per-address where [`shape_parts`] is per-shape**, because the depth
/// depends on the terrain under the cell — the build lattice holds the
/// floor surface up to half a quantum off the ground and steps whole
/// quanta between plates, and a 0.3 m slab floating over that gap was
/// exactly the 2026-08-15 playtest's "pieces don't line up" screenshot:
/// foundations reading as levitating planks with terrain showing through
/// the steps. The skirt is how the reference grounds the same geometry.
///
/// **Exactly the cell across, and not a wall's thickness wider (gap v1).**
/// A wall is centred on its boundary, so its outer half hangs
/// `WALL_THICKNESS_M / 2` past this slab's edge with nothing under it — an
/// undercut the footing's whole height, under every outside wall. The first
/// fix widened the skirt out to the wall's face; `tests/gaps.rs` refused it
/// the day it was written, because two neighbours' widened skirts then
/// overlapped with their tops on one plane at every corner of the base
/// where nothing hid them. What closes the undercut instead is the
/// [`apron_parts`] each ground-storey edge piece hangs from its own foot:
/// the wall's plinth belongs to the wall, owned like its posts, so a
/// foundation with no wall on a side has no rim there to fight over.
///
/// **The one emit site for both the standing piece and the build ghost**
/// (`spawn_piece` and `ghost::track`), the same rule the parts table
/// carries for every other shape: a preview with its own idea of the
/// skirt would promise a different object than the click delivers.
/// `tests/ghost.rs` holds the top at the level plane and the bottom in
/// the ground.
///
/// Drawn, not collided: the sim's plane is still a walkable surface at
/// its base and the volume below it blocks nothing (`NOW.md` carries the
/// residual). The top face is unmoved, so nothing about where a player
/// stands changed with the skirt's depth.
pub fn foundation_part(
    seed: u64,
    haven: &terrain::Haven,
    cx: u16,
    cz: u16,
    tri: bool,
    plate: i8,
) -> Part {
    footing_part(footing_of(seed, haven, cx, cz, plate).1, tri)
}

/// [`footing_of`] for a foundation the grid cannot name (freeform): its own
/// corners' and middle's ground against its building's floor.
pub fn posed_footing(
    seed: u64,
    haven: &terrain::Haven,
    frame: &sim_core::frame::Frame,
    sock: &sim_core::sock::Sock,
) -> (usize, f32) {
    let base = sim_core::build::band_y(frame.band);
    let (corners, n) = sock.body().corners();
    let mut lo = f32::MAX;
    for p in corners[..n].iter().chain([&sock.at]) {
        let (x, z) = frame.to_world(*p);
        lo = lo.min(terrain::ground(seed, haven, x, z));
    }
    skirt_step((base - lo + SKIRT_SINK_M).clamp(SLAB_T, SKIRT_MAX_M))
}

/// A foundation's one drawn part for a footing `depth` deep.
pub fn footing_part(depth: f32, tri: bool) -> Part {
    Part {
        size: Vec3::new(BUILD_CELL_M, depth, BUILD_CELL_M),
        offset: Vec3::new(0.0, -depth * 0.5, 0.0),
        x_rot: 0.0,
        kind: if tri { PartKind::Tri } else { PartKind::Box },
        role: PartRole::Body,
    }
}

/// How far below its foot a ground-storey edge piece's apron reaches, metres:
/// the skirt's own ceiling, so wherever the foundation's skirt stops the apron
/// stops with it — buried under every footing the cap has not cut, and cut
/// exactly where the skirt is on ground steep enough to cut it.
pub const APRON_DEPTH_M: f32 = SKIRT_MAX_M;

/// Continue the drawn solid foot to the adjacent lower floor. Ground aprons
/// retain their buried skirt; upper floors get only the measured height gap.
pub fn edge_apron_transform(level: u8, foot_drop: f32) -> Option<Transform> {
    let depth = if level == 0 {
        APRON_DEPTH_M.max(foot_drop + EDGE_DROP_M)
    } else if foot_drop > 0.0 {
        foot_drop + EDGE_DROP_M
    } else {
        return None;
    };
    let scale = (depth - EDGE_DROP_M) / (APRON_DEPTH_M - EDGE_DROP_M);
    Some(
        Transform::from_xyz(0.0, EDGE_DROP_M * (scale - 1.0), 0.0)
            .with_scale(Vec3::new(1.0, scale, 1.0)),
    )
}

/// The apron a ground-storey edge piece hangs from its foot (gap v1): the
/// wall's own plinth, a wall's thickness across and [`APRON_DEPTH_M`] deep
/// from [`EDGE_DROP_M`] under the storey base, running between its corner
/// posts — plus, under each post the piece owns, the post's own continuation
/// down.
///
/// **Why the wall carries it and not the foundation.** The undercut is under
/// the wall's OUTER half, which hangs past the slab's edge
/// ([`foundation_part`] says what widening the skirt cost). A plinth that is
/// part of the wall closes exactly that half — the inner half is inside the
/// skirt and never seen — and has the wall's own answer to every join: it
/// runs between the same posts, its ends abut the same post the wall's ends
/// do, and a corner with no wall has no apron to fight over. Two in-line
/// walls' aprons abut where their bodies do; an interior wall's apron is
/// inside two skirts and draws nothing anyone sees.
///
/// A child of the piece's entity, at the root's own frame, on the ground
/// storey only: a storey up, the foot is inside the slab below and there is
/// no ground to reach.
pub fn apron_parts(own: PostOwn) -> ([Part; 3], usize) {
    let h = APRON_DEPTH_M - EDGE_DROP_M;
    let c = -(APRON_DEPTH_M + EDGE_DROP_M) * 0.5;
    let strip = Part {
        size: Vec3::new(WALL_THICKNESS_M, h, BUILD_CELL_M - post_w()),
        offset: Vec3::new(0.0, c, 0.0),
        x_rot: 0.0,
        kind: PartKind::Box,
        role: PartRole::Body,
    };
    let post = |z: f32, role: PartRole| Part {
        size: Vec3::new(post_w(), h, post_w()),
        offset: Vec3::new(0.0, c, z),
        x_rot: 0.0,
        kind: PartKind::Box,
        role,
    };
    let mut out = [strip, Part::default(), Part::default()];
    let mut n = 1;
    if own.low {
        out[n] = post(-BUILD_CELL_M * 0.5, PartRole::PostLow);
        n += 1;
    }
    if own.high {
        out[n] = post(BUILD_CELL_M * 0.5, PartRole::PostHigh);
        n += 1;
    }
    (out, n)
}

/// A cell's footing: which cached mesh draws it, and how deep that mesh is.
///
/// **Both callers ask this, never each other** — [`foundation_part`] wants
/// the depth and `spawn_piece` wants the index — because recovering the index
/// by dividing the depth back out would be a second quantisation, and two
/// float quantisations of one value disagree at the bucket boundary by
/// exactly one bucket. That is a foundation drawn 0.25 m too deep with every
/// gate green, which is this file's oldest failure shape wearing a new hat.
///
/// **`base` and `lo` are both CARVED, and they must move together.** `depth`
/// is their difference, so one of them reading raw terrain while the other
/// reads the carve is a skirt sized from a subtraction across two different
/// surfaces — a foundation that floats or buries itself on an authored site.
/// That is why this function grew a `haven`: the split above arrived on main
/// in the same window the carve landed here, and each half is correct alone.
pub fn footing_of(seed: u64, haven: &terrain::Haven, cx: u16, cz: u16, plate: i8) -> (usize, f32) {
    let base = sim_core::build::column_floor_y(seed, haven, cx, cz, plate);
    let x0 = cx as f32 * BUILD_CELL_M;
    let z0 = cz as f32 * BUILD_CELL_M;
    // The lowest ground under the cell: four corners and the centre. Five
    // samples bound a 3 m cell's dip well enough for a drawn skirt; the
    // sink margin below covers what they miss.
    let mut lo = f32::MAX;
    for (px, pz) in [
        (x0, z0),
        (x0 + BUILD_CELL_M, z0),
        (x0, z0 + BUILD_CELL_M),
        (x0 + BUILD_CELL_M, z0 + BUILD_CELL_M),
        (x0 + BUILD_CELL_M * 0.5, z0 + BUILD_CELL_M * 0.5),
    ] {
        lo = lo.min(terrain::ground(seed, haven, px, pz));
    }
    skirt_step((base - lo + SKIRT_SINK_M).clamp(SLAB_T, SKIRT_MAX_M))
}

/// The mesh a [`Part`] fills its extents with: the cuboid, or the NW
/// half-cell prism, **built at its true size in metres**. One function for
/// the kit's cache and the ghost's rebuild, so the preview and the piece
/// cannot disagree about what a triangle looks like.
///
/// Both builders emit the four things a piece needs and none of which it had
/// before 2026-08-16, each of which fails SILENTLY when absent:
///
/// 1. **Metre-scaled UVs** ([`PIECE_UV_PER_M`]) instead of 0..1 per face —
///    a stretched tile reads as no texture, not as an error.
/// 2. **Per-face vertex tint** ([`FACE_TOP`] and friends), the mean-1 field
///    that separates a slab's top from its sides.
/// 3. **Tangents**, without which Bevy ignores `normal_map_texture` outright
///    and the surface stays flat — `props.rs` calls this "the failure that
///    looks like 'the texture did not load' and reports nothing at all".
/// 4. **Flat normals on unshared vertices**, which the prism already had and
///    `Cuboid` also gives; a piece is faceted by construction.
///
/// The size is baked into the vertices rather than left to a transform scale
/// for reason 1: UVs do not scale with a transform, so a shared unit mesh
/// cannot carry a correct metre UV for two different sizes. That is also why
/// a foundation's skirt depth is quantised ([`skirt_step`]) — a per-address
/// depth would otherwise mean a per-address mesh.
pub fn part_mesh(part: &Part) -> Mesh {
    match part.kind {
        PartKind::Circulation(shape) => {
            let mut b = buffers(256);
            circulation_into(&mut b, shape, Vec3::ZERO);
            finish(b)
        }
        PartKind::TriFrame => {
            let mut b = buffers(72);
            tri_frame_into(&mut b, Vec3::ZERO);
            finish(b)
        }
        PartKind::Box => box_mesh(part.size),
        PartKind::Tri => tri_prism_mesh(part.size),
        PartKind::Stairs => {
            let mut b = buffers(16 * STAIR_RISERS + 24);
            stairs_into(&mut b, part.size, Vec3::ZERO);
            finish(b)
        }
    }
}

/// Several parts as ONE mesh, each at its own offset — what a standing
/// multi-part piece is drawn from (gap v1).
///
/// The hammer highlight reads `Transform` + `Mesh3d` off the one entity
/// `StructRing::entity_at` answers (`highlight.rs`), which is why a piece has
/// always been one entity where it could be. A doorway was three children
/// under a bare root and the highlight could not wash it; the corner posts
/// would have made a wall the same. Baking the parts into one mesh keeps
/// every piece one entity with its mesh on it, and costs one draw instead of
/// six. The offsets are baked and the pitch is not: only the stairs carry
/// one, and the stairs are one part.
pub fn parts_mesh(parts: &[Part]) -> Mesh {
    finish(parts_buffers(parts))
}

fn parts_buffers(parts: &[Part]) -> Buffers {
    let mut b = buffers(24 * parts.len());
    for part in parts {
        debug_assert!(part.x_rot == 0.0, "a merged part cannot carry a pitch");
        match part.kind {
            PartKind::Box => box_into(&mut b, part.size, part.offset),
            PartKind::Tri => tri_prism_into(&mut b, part.size, part.offset),
            PartKind::Stairs => stairs_into(&mut b, part.size, part.offset),
            PartKind::Circulation(shape) => circulation_into(&mut b, shape, part.offset),
            PartKind::TriFrame => tri_frame_into(&mut b, part.offset),
        }
    }
    b
}

/// A sided wall keeps its geometry, UVs and texture. The soft face wears
/// the existing lighter top-face gain and the hard face the darker underside
/// gain; their mean stays one. Two shared meshes per shape/ownership, never
/// a material or mesh allocated per wall.
pub fn sided_parts_mesh(parts: &[Part], soft_positive_x: bool) -> Mesh {
    let mut b = parts_buffers(parts);
    for (normal, color) in b.1.iter().zip(b.2.iter_mut()) {
        if normal[0] == 0.0 {
            continue;
        }
        let gain = if (normal[0] > 0.0) == soft_positive_x {
            FACE_TOP
        } else {
            FACE_BOTTOM
        };
        for channel in &mut color[..3] {
            *channel *= gain;
        }
    }
    finish(b)
}

/// Resolve local +X through the actual root rotation and the sim's facing
/// comparison. This covers both straight axes and both diagonals without a
/// second hand-written table of which world half is the soft side.
pub fn soft_face_positive_x(addr: Addr, facing: u8, root: &Transform) -> bool {
    let sample = root.translation + root.rotation * Vec3::X;
    sim_core::build::facing_of(addr.3, addr.0, addr.1, sample.x, sample.z) == facing
}

/// A quad's worth of vertices for one face, appended to the buffers.
///
/// `corners` runs the rim of the face in order, and the caller is responsible
/// for handing them over counter-clockwise seen from OUTSIDE — which the two
/// builders below get for free by walking a `(u, v)` pair chosen so
/// `u × v = n`, rather than by a per-face special case.
///
/// The UV runs corner 0→1 then 0→3, in metres, so two faces of different
/// sizes wear the same texture density.
fn quad(b: &mut Buffers, corners: [Vec3; 4], n: Vec3, tint: impl Fn(Vec3) -> f32) {
    let (pos, nor, col, uv, idx) = b;
    let base = pos.len() as u32;
    // Edge lengths in metres, straight off the corners, so a face whose
    // extent is not axis-aligned (the prism's hypotenuse) is still measured
    // rather than assumed.
    let du = (corners[1] - corners[0]).length() * PIECE_UV_PER_M;
    let dv = (corners[3] - corners[0]).length() * PIECE_UV_PER_M;
    for (i, c) in corners.iter().enumerate() {
        pos.push([c.x, c.y, c.z]);
        nor.push([n.x, n.y, n.z]);
        let t = tint(*c);
        col.push([t, t, t, 1.0]);
        uv.push(match i {
            0 => [0.0, 0.0],
            1 => [du, 0.0],
            2 => [du, dv],
            _ => [0.0, dv],
        });
    }
    idx.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
}

/// The mean-1 albedo multiplier a vertex at `y` on a face with normal `n`
/// carries: flat per face, plus the foot-to-head ramp on the uprights.
///
/// `y0`/`y1` are the part's own vertical extent, so the ramp spans the part
/// rather than the world — a 3 m wall and a 0.3 m floor edge each get the
/// full range over their own height.
fn face_tint(n: Vec3, y: f32, y0: f32, y1: f32) -> f32 {
    if n.y > 0.5 {
        return FACE_TOP;
    }
    if n.y < -0.5 {
        return FACE_BOTTOM;
    }
    let span = y1 - y0;
    let t = if span > 1e-6 {
        ((y - y0) / span).clamp(0.0, 1.0)
    } else {
        0.5
    };
    FACE_SIDE * (SIDE_FOOT + (SIDE_HEAD - SIDE_FOOT) * t)
}

/// Positions, normals, colours, UVs, indices — the buffers every piece mesh
/// is assembled into, finished by [`finish`].
type Buffers = (
    Vec<[f32; 3]>,
    Vec<[f32; 3]>,
    Vec<[f32; 4]>,
    Vec<[f32; 2]>,
    Vec<u32>,
);

fn buffers(n: usize) -> Buffers {
    (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    )
}

/// Assemble the buffers into a mesh and generate its tangents.
///
/// The tangent generation is `expect`ed rather than handled: mikktspace
/// refuses a degenerate triangle, and a piece part with a zero extent is a
/// malformed table row, not a missing capability. `props.rs` takes the same
/// position for the same reason — fail at boot, never ship a surface whose
/// relief silently vanished.
fn finish((pos, nor, col, uv, idx): Buffers) -> Mesh {
    use bevy::asset::RenderAssetUsages;
    use bevy::mesh::{Indices, PrimitiveTopology};
    let mut m = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::default(),
    );
    m.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    m.insert_attribute(Mesh::ATTRIBUTE_NORMAL, nor);
    m.insert_attribute(Mesh::ATTRIBUTE_COLOR, col);
    m.insert_attribute(Mesh::ATTRIBUTE_UV_0, uv);
    m.insert_indices(Indices::U32(idx));
    m.generate_tangents()
        .expect("a piece part has positions, normals and UVs");
    m
}

/// A box of `size`, centred on its own origin.
fn box_mesh(size: Vec3) -> Mesh {
    let mut b = buffers(24);
    box_into(&mut b, size, Vec3::ZERO);
    finish(b)
}

/// A box of `size` centred at `at`, appended to the buffers. The face tint's
/// vertical ramp runs over the box's own height, not the world's, so a part
/// baked at an offset wears the same ramp it would standing alone.
fn box_into(b: &mut Buffers, size: Vec3, at: Vec3) {
    let h = size * 0.5;
    // (normal, u, v) with u × v = normal — see [`quad`].
    //
    // **v is UP on all four uprights, and it was not until 2026-08-22.** The
    // old +x row was `(u = Y, v = Z)` and the old −z row `(u = Y, v = X)`, so
    // those two faces carried the map turned a quarter-turn against the other
    // two. Both rows satisfied `u × v = n` — the only thing stated here, and
    // the only thing anything checked — so nothing was wrong except the
    // picture: on a box wearing a DIRECTIONAL map, half a base's walls ran
    // their grain vertically and half ran it horizontally. Invisible while
    // every tier wore tree bark, which is directional but reads as noise;
    // immediately visible on planks or lashed poles, which is what the tiers
    // wear now. Gated by `tests/pieces.rs` §B.
    //
    // Solved rather than tried: fixing v = Y leaves u = ±(Y × n), which is
    // −Z, +Z, +X, −X for +x, −x, +z, −z. The caps keep their own frame; a
    // horizontal surface has no up to agree about.
    for (n, u, v) in [
        (Vec3::Y, Vec3::Z, Vec3::X),
        (Vec3::NEG_Y, Vec3::X, Vec3::Z),
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::NEG_X, Vec3::Z, Vec3::Y),
        (Vec3::Z, Vec3::X, Vec3::Y),
        (Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y),
    ] {
        let c = at + n * h;
        let (hu, hv) = ((u * h).length(), (v * h).length());
        quad(
            b,
            [
                c - u * hu - v * hv,
                c + u * hu - v * hv,
                c + u * hu + v * hv,
                c - u * hu + v * hv,
            ],
            n,
            |p| face_tint(n, p.y - at.y, -h.y, h.y),
        );
    }
}

/// A closed stepped slab, authored in the cell frame, then moved into the
/// ramp part's frame. One mesh and one draw per flight, with no buried faces
/// between steps. UV lengths and face tint are measured before that change
/// of frame, so a horizontal tread wears the same material as a floor.
fn stairs_into(b: &mut Buffers, size: Vec3, at: Vec3) {
    let start = b.0.len();
    let half = BUILD_CELL_M * 0.5;
    let run = BUILD_CELL_M / STAIR_RISERS as f32;
    let rise = LEVEL_H_M / STAIR_RISERS as f32;
    let depth = SLAB_T / stairs_pitch().cos();
    let bottom = |z: f32| (z + half) * LEVEL_H_M / BUILD_CELL_M - depth;
    let mut face = |corners: [Vec3; 4], normal: Vec3| {
        let first = b.0.len();
        quad(b, corners, normal, |p| {
            face_tint(normal, p.y, -depth, LEVEL_H_M)
        });
        // Continue the photograph across the flight instead of restarting
        // the same narrow strip on every tread and riser.
        for (i, p) in corners.iter().enumerate() {
            let uv = if normal.y > 0.5 {
                Vec2::new(p.z + half, p.x + half)
            } else if normal.y < -0.5 {
                Vec2::new(p.x + half, (p.z + half) * stairs_run() / BUILD_CELL_M)
            } else if normal.x != 0.0 {
                Vec2::new(-normal.x * (p.z + half), p.y)
            } else {
                Vec2::new(normal.z * (p.x + half), p.y)
            };
            b.3[first + i] = (uv * PIECE_UV_PER_M).to_array();
        }
    };
    for step in 0..=STAIR_RISERS {
        let z0 = ((step as f32 - 0.5) * run).max(0.0) - half;
        let z1 = ((step as f32 + 0.5) * run).min(BUILD_CELL_M) - half;
        let y = step as f32 * rise;
        // Horizontal tread, with half-depth landings at both ends.
        face(
            [
                Vec3::new(-half, y, z0),
                Vec3::new(-half, y, z1),
                Vec3::new(half, y, z1),
                Vec3::new(half, y, z0),
            ],
            Vec3::Y,
        );
        // The two flanks follow the same sloped underside, closing each
        // tread without the internal walls of a stack of boxes.
        for side in [-1.0, 1.0] {
            let x = side * half;
            let mut corners = [
                Vec3::new(x, bottom(z0), z0),
                Vec3::new(x, y, z0),
                Vec3::new(x, y, z1),
                Vec3::new(x, bottom(z1), z1),
            ];
            if side < 0.0 {
                corners.reverse();
            }
            face(corners, Vec3::X * side);
        }
        if step < STAIR_RISERS {
            face(
                [
                    Vec3::new(half, y, z1),
                    Vec3::new(-half, y, z1),
                    Vec3::new(-half, y + rise, z1),
                    Vec3::new(half, y + rise, z1),
                ],
                Vec3::NEG_Z,
            );
        }
    }
    // Foot, head and continuous underside.
    for (z, y, normal) in [(-half, 0.0, Vec3::NEG_Z), (half, LEVEL_H_M, Vec3::Z)] {
        let mut corners = [
            Vec3::new(-half, bottom(z), z),
            Vec3::new(half, bottom(z), z),
            Vec3::new(half, y, z),
            Vec3::new(-half, y, z),
        ];
        if normal.z < 0.0 {
            corners.reverse();
        }
        face(corners, normal);
    }
    let undo_pitch = Quat::from_rotation_x(stairs_pitch());
    face(
        [
            Vec3::new(-half, bottom(-half), -half),
            Vec3::new(half, bottom(-half), -half),
            Vec3::new(half, bottom(half), half),
            Vec3::new(-half, bottom(half), half),
        ],
        undo_pitch.inverse() * Vec3::NEG_Y,
    );
    // Unit-sized meshes take the same path for the ghost. Scaling them by
    // Part::size reconstructs the standing piece's exact vertices.
    let scale = size / Vec3::new(BUILD_CELL_M, SLAB_T, stairs_run());
    let offset = stairs_offset();
    for i in start..b.0.len() {
        b.0[i] = (at + (undo_pitch * (Vec3::from(b.0[i]) - offset)) * scale).to_array();
        b.1[i] = ((undo_pitch * Vec3::from(b.1[i])) / scale)
            .normalize()
            .to_array();
    }
}

/// The NW half-cell prism at true size: the triangle {u + w ≤ 0} over
/// x, z ∈ [−½, ½] × `size`, extruded over y — corners at (−½,−½), (½,−½),
/// (−½,½), hypotenuse facing +x+z.
fn tri_prism_mesh(size: Vec3) -> Mesh {
    let mut buf = buffers(21);
    tri_prism_into(&mut buf, size, Vec3::ZERO);
    finish(buf)
}

/// The prism centred at `at`, appended to the buffers — [`box_into`]'s
/// shape for the other filling.
fn tri_prism_into(buf: &mut Buffers, size: Vec3, at: Vec3) {
    let h = size * 0.5;
    // The three cross-section corners round the centroid, the first side
    // along +x, in the same turning sense the half-cell prism used: a side
    // of `size.x`, the apothem a third of the height.
    let k = size.z * (3.0f32.sqrt() / 6.0);
    let a = Vec3::new(-h.x, 0.0, -k);
    let b = Vec3::new(h.x, 0.0, -k);
    let c = Vec3::new(0.0, 0.0, 2.0 * k);
    // The two triangular caps. They are emitted by hand rather than through
    // `quad` — a triangle is not a quad, and its UV is the cross-section's
    // own x/z in metres so the cap's grain matches the sides'.
    for (ny, y, wind) in [(1.0f32, h.y, false), (-1.0, -h.y, true)] {
        let (pos, nor, col, uv, idx) = &mut *buf;
        let base = pos.len() as u32;
        let n = Vec3::new(0.0, ny, 0.0);
        let t = face_tint(n, y, -h.y, h.y);
        for p in [a, b, c] {
            pos.push([p.x + at.x, y + at.y, p.z + at.z]);
            nor.push([0.0, ny, 0.0]);
            col.push([t, t, t, 1.0]);
            uv.push([(p.x + h.x) * PIECE_UV_PER_M, (p.z + k) * PIECE_UV_PER_M]);
        }
        if wind {
            idx.extend([base, base + 1, base + 2]);
        } else {
            idx.extend([base, base + 2, base + 1]);
        }
    }
    // The three sides, outward normals derived from the corners: the first
    // faces −z, the other two out past the apex either way.
    for (p0, p1) in [(a, b), (c, a), (b, c)] {
        let e = p1 - p0;
        let n = Vec3::new(e.z, 0.0, -e.x).normalize();
        // Corner 0 → 3 is the quad's v axis, and it runs UP — the same
        // invariant `box_mesh`'s frame table states, held here by starting at
        // the far foot rather than the near head. The rim used to run
        // head-to-foot, which is v pointing DOWN: legal, correctly wound, and
        // a quarter-turn's worth of the same disagreement `box_mesh` carried
        // between its own faces — a prism roof drawing its poles upside down
        // against the wall it meets. Starting at `p1` rather than `p0` is what
        // keeps `u × v = n` with v flipped; see the winding note in [`quad`].
        quad(
            buf,
            [
                at + p1 - Vec3::Y * h.y,
                at + p0 - Vec3::Y * h.y,
                at + p0 + Vec3::Y * h.y,
                at + p1 + Vec3::Y * h.y,
            ],
            n,
            |p| face_tint(n, p.y - at.y, -h.y, h.y),
        );
    }
}

/// The world transform of an address's base point: the canonical anchor
/// [`shape_parts`]' offsets are relative to, plus the quarter-turn a low-z
/// edge carries. Shared with the build ghost for the reason the parts are:
/// the ghost and the piece it becomes must be the same object in the same
/// pose, and edge canonicalisation written twice is how they stop being.
pub fn base_transform(
    seed: u64,
    haven: &terrain::Haven,
    (cx, cz, level, loc): Addr,
    plate: i8,
) -> Transform {
    use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, SQRT_2};
    let base_y = level_base_y(seed, haven, cx, cz, level, plate);
    let (cxm, czm) = cell_center(cx, cz);
    // Triangles and diagonals are one drawn object each under a turn of
    // the root (triangles v0): the four halves are the NW prism at 0,
    // ∓90° and 180°, and the two diagonal walls are the straight wall
    // slab turned ±45° and stretched √2 along its length. The scale is
    // the one non-rigid root this function hands out, and it is exactly
    // the diagonal's own arithmetic — the slab thickness axis stays 1.
    let (pos, yaw, scale) = match loc {
        LOC_EDGE_XLO => (
            Vec3::new(cx as f32 * BUILD_CELL_M, base_y, czm),
            0.0,
            Vec3::ONE,
        ),
        LOC_EDGE_ZLO => (
            Vec3::new(cxm, base_y, cz as f32 * BUILD_CELL_M),
            FRAC_PI_2,
            Vec3::ONE,
        ),
        LOC_TRI_XLO_ZLO => (Vec3::new(cxm, base_y, czm), 0.0, Vec3::ONE),
        LOC_TRI_XHI_ZLO => (Vec3::new(cxm, base_y, czm), -FRAC_PI_2, Vec3::ONE),
        LOC_TRI_XLO_ZHI => (Vec3::new(cxm, base_y, czm), FRAC_PI_2, Vec3::ONE),
        LOC_TRI_XHI_ZHI => (Vec3::new(cxm, base_y, czm), PI, Vec3::ONE),
        LOC_RISER_XHI => (Vec3::new(cxm, base_y, czm), FRAC_PI_2, Vec3::ONE),
        LOC_RISER_ZLO => (Vec3::new(cxm, base_y, czm), PI, Vec3::ONE),
        LOC_RISER_XLO => (Vec3::new(cxm, base_y, czm), -FRAC_PI_2, Vec3::ONE),
        LOC_DIAG_A => (
            Vec3::new(cxm, base_y, czm),
            FRAC_PI_4,
            Vec3::new(1.0, 1.0, SQRT_2),
        ),
        LOC_DIAG_B => (
            Vec3::new(cxm, base_y, czm),
            -FRAC_PI_4,
            Vec3::new(1.0, 1.0, SQRT_2),
        ),
        _ => (Vec3::new(cxm, base_y, czm), 0.0, Vec3::ONE),
    };
    Transform::from_translation(pos)
        .with_rotation(Quat::from_rotation_y(yaw))
        .with_scale(scale)
}

/// The world transform of a footprint on a building's lattice (freeform
/// W2): its middle on the building's floor at socket `level`, turned so the
/// drawn object's own axes lie along the footprint's — a body's first side
/// along local +x (the triangle prism's and the square slab's), an edge's
/// run and a flight's climb along local +z, as the grid's `LOC_EDGE_XLO`
/// and `LOC_RISER` are drawn. A grid footprint lands where
/// [`base_transform`] puts its address.
pub fn posed_transform(
    frame: &sim_core::frame::Frame,
    sock: &sim_core::sock::Sock,
    level: u8,
) -> Transform {
    use sim_core::sock::{FOOT_EDGE, FOOT_RISER};
    const STEP: f32 = std::f32::consts::PI / 6.0;
    let (x, z) = frame.to_world(sock.at);
    let y = sim_core::build::band_y(frame.band) + sim_core::build::level_y(level);
    let (s, c) = frame.sin_cos();
    // A flight on a triangle turned a third is its first flight turned a
    // third about the centroid (`Sock::local_axes`).
    let turn = match sock.foot {
        FOOT_EDGE | FOOT_RISER => std::f32::consts::FRAC_PI_2 - sock.dir as f32 * STEP,
        _ => -(sock.dir as f32) * STEP,
    };
    Transform::from_translation(Vec3::new(x, y, z))
        .with_rotation(Quat::from_rotation_y(s.atan2(c) + turn))
}

/// Where a piece record is drawn from: [`base_transform`] for one the grid
/// names, [`posed_transform`] in its building's frame for one it cannot.
pub fn piece_root(
    seed: u64,
    haven: &terrain::Haven,
    store: &sim_core::build::Pieces,
    rec: &sim_core::build::PieceRec,
) -> Transform {
    match store.frame(rec.bld) {
        Some(frame) if !rec.on_grid() => posed_transform(frame, &rec.sock, rec.level),
        _ => base_transform(seed, haven, (rec.cx, rec.cz, rec.level, rec.loc), rec.plate),
    }
}

/// [`piece_root`] for an address an event names: a spelled id
/// (`build::spell_id`) is looked up in the mirror; a grid address is drawn
/// from with the plate it is given.
pub fn addr_root(
    seed: u64,
    haven: &terrain::Haven,
    store: &sim_core::build::Pieces,
    addr: Addr,
    plate: i8,
) -> Transform {
    match store.find(addr.0, addr.1, addr.2, addr.3) {
        Some(rec) if !rec.on_grid() => piece_root(seed, haven, store, rec),
        _ => base_transform(seed, haven, addr, plate),
    }
}

/// Is a posed edge's soft face on its drawn +x side? The record's facing
/// is the lattice's (1: soft toward the edge's anticlockwise normal,
/// `build::check_site`), resolved through the root actually drawn.
pub fn posed_soft_positive_x(
    frame: &sim_core::frame::Frame,
    sock: &sim_core::sock::Sock,
    facing: u8,
    root: &Transform,
) -> bool {
    let x = root.rotation * Vec3::X;
    let (nx, nz) = frame.axis((sock.dir + 3) % 12);
    (x.x * nx + x.z * nz > 0.0) == (facing == 1)
}

/// The insert's exact solids, centered for `deploy_transform`.
/// Built once by both the standing pool and the translucent preview pool.
pub fn insert_mesh(arch: u8) -> Mesh {
    if arch == sim_core::deploy::ARCH_DOUBLE_DOOR {
        return double_door_mesh(false, false);
    }
    let (solids, n) = sim_core::deploy::insert_parts(arch);
    let height = deploy_size(arch as usize).y;
    let sill = if matches!(
        arch,
        ARCH_WINDOW_BARS | ARCH_WINDOW_GLASS | ARCH_WINDOW_SHUTTER
    ) {
        WINDOW_SILL_M
    } else {
        0.0
    };
    let parts: [Part; sim_core::deploy::WINDOW_BAR_COUNT + 2] = std::array::from_fn(|i| {
        let p = solids[i];
        Part {
            size: Vec3::new(
                sim_core::deploy::insert_thickness(arch),
                p.top - p.bottom,
                p.hi - p.lo,
            ),
            offset: Vec3::new(
                0.0,
                (p.top + p.bottom) * 0.5 - sill - height * 0.5,
                (p.lo + p.hi) * 0.5 - BUILD_CELL_M * 0.5,
            ),
            ..Part::default()
        }
    });
    parts_mesh(&parts[..n])
}

/// Proposed visual default, recorded in DECISIONS.md (window fittings v0).
pub const WINDOW_GLASS_ALPHA: f32 = 0.25;

/// The two shutter leaves fold outside the window aperture. Their width and
/// hinge positions derive from the existing opening, not a second set of sizes.
pub fn open_shutters_mesh() -> Mesh {
    let width = (BUILD_CELL_M - 2.0 * DOOR_POST_W_M) * 0.5;
    let height = WINDOW_HEAD_M - WINDOW_SILL_M;
    let thickness = sim_core::deploy::insert_thickness(ARCH_WINDOW_SHUTTER);
    parts_mesh(&[-1.0, 1.0].map(|side| Part {
        size: Vec3::new(width, height, thickness),
        offset: Vec3::new(-width * 0.5, 0.0, side * (width + thickness * 0.5)),
        ..Part::default()
    }))
}

/// How much of a double door's thickness its leaves' boards are; the battens
/// and ribs stand out to the rest of it.
const DOUBLE_LEAF_FRAC: f32 = 0.6;
/// Their boards' brightness against the wall of the same stuff, linear.
const DOUBLE_DOOR_GAIN: f32 = 0.5;

/// Double doors, both leaves in one mesh, centred like [`insert_mesh`]: boards
/// or a sheet between two uprights, under three battens in wood and ribs in
/// metal, a pull on each. Open, each leaf stands against its own post's face and lies into the
/// cell on the +x side, where an open door does.
pub fn double_door_mesh(metal: bool, open: bool) -> Mesh {
    let [t, h, span] = DEPLOY[sim_core::deploy::ARCH_DOUBLE_DOOR as usize].0;
    // A hair between the leaves, so they read as two.
    let w = span * 0.5 - 0.006;
    let slab = t * DOUBLE_LEAF_FRAC;
    // One leaf, its hinge at z = 0 and its free edge at z = w.
    let mut leaf = vec![(Vec3::new(slab, h, w), Vec3::new(0.0, 0.0, w * 0.5))];
    let mut bar = |y: f32, z: f32, tall: f32, wide: f32| {
        // The uprights stand a hair proud of the rails they cross, or their
        // faces would fight over the pixels.
        let deep = if tall > wide { t } else { t - 0.008 };
        leaf.push((Vec3::new(deep, tall, wide), Vec3::new(0.0, y, z)));
    };
    for z in [0.05, w - 0.05] {
        bar(0.0, z, h, 0.1);
    }
    if metal {
        for y in [-h * 0.5 + 0.05, 0.0, h * 0.5 - 0.05] {
            bar(y, w * 0.5, 0.1, w);
        }
        for y in [-h * 0.25, h * 0.25] {
            bar(y, w * 0.5, 0.05, w - 0.2);
        }
    } else {
        for y in [-h * 0.36, h * 0.07, h * 0.4] {
            bar(y, w * 0.5, 0.16, w - 0.08);
        }
    }
    leaf.push((
        Vec3::new(t + 0.06, 0.2, 0.035),
        Vec3::new(0.0, DOOR_LOCK_Y_M - h * 0.5 - 0.08, w - 0.16),
    ));
    let mut parts = Vec::with_capacity(2 * leaf.len());
    for side in [-1.0f32, 1.0] {
        for &(size, at) in &leaf {
            let (size, offset) = if open {
                (
                    Vec3::new(size.z, size.y, size.x),
                    Vec3::new(at.z, at.y, side * (span - t) * 0.5),
                )
            } else {
                (size, Vec3::new(at.x, at.y, side * (span * 0.5 - at.z)))
            };
            parts.push(Part {
                size,
                offset,
                ..Part::default()
            });
        }
    }
    parts_mesh(&parts)
}

/// How many rungs a ladder has.
pub const LADDER_RUNGS: usize = 14;

/// A ladder, centred like the cuboid it replaces: two rails and
/// [`LADDER_RUNGS`] rungs let into them, and three blocks behind each rail
/// that stand it off the wall.
pub fn ladder_mesh() -> Mesh {
    let [w, h, d] = DEPLOY[ARCH_LADDER as usize].0;
    let rail = Vec3::new(0.07, h, 0.1);
    let x = (w - rail.x) * 0.5;
    let gap = h / LADDER_RUNGS as f32;
    let mut parts = Vec::with_capacity(LADDER_RUNGS + 8);
    let mut add = |size: Vec3, offset: Vec3| {
        parts.push(Part {
            size,
            offset,
            ..Part::default()
        })
    };
    for side in [-x, x] {
        add(rail, Vec3::new(side, 0.0, 0.0));
        for y in [-0.42, 0.0, 0.42] {
            add(Vec3::new(0.06, 0.12, d), Vec3::new(side, y * h, 0.0));
        }
    }
    for i in 0..LADDER_RUNGS {
        let y = (i as f32 + 0.5) * gap - h * 0.5;
        add(Vec3::new(w - rail.x, 0.05, 0.05), Vec3::new(0.0, y, 0.0));
    }
    parts_mesh(&parts)
}

/// The generated mesh for an archetype, or `None` where the greybox cuboid is
/// still what draws. Index-aligned with [`DEPLOY`], which is what keeps a new
/// archetype from silently inheriting its neighbour's model.
///
/// **A row here overrides both the mesh AND the material**, because a `.glb`
/// carries its own PBR set and the flat colour beside it in `DEPLOY` exists
/// only to make a cuboid legible. The colour columns stay on the covered rows
/// rather than being deleted: the build ghost still reads `deploy_size`, and a
/// row whose model fails to load falls back to a shape rather than to nothing.
///
/// Rows 0–3 and 5 were generated 2026-08-11 (`DECISIONS.md`, and
/// `assets/models/MANIFEST.md` for the per-asset prompt and task id) and sized
/// by `ci/import_meshy.py` against this file's own [`DEPLOY`] row, never by the
/// generator's estimate. The door and rows 4 and 8–11 are built in Blender by
/// `ci/prop_kit.py`, which fits them to the same rows.
pub const DEPLOY_ASSET: [Option<&str>; DEPLOY.len()] = [
    Some("models/deploy/bag.glb"),       // 0 bag
    Some("models/deploy/hearth.glb"),    // 1 hearth
    Some("models/deploy/box.glb"),       // 2 box
    Some("models/deploy/fire.glb"),      // 3 fire
    Some("models/deploy/furnace.glb"),   // 4 furnace
    Some("models/deploy/workbench.glb"), // 5 workbench
    // 6 door — a metal one draws [`METAL_DOOR_ASSET`] instead.
    Some("models/deploy/door.glb"),
    None,                                     // 7 lock — never drawn
    Some("models/deploy/recycler.glb"),       // 8 recycler
    Some("models/deploy/research_table.glb"), // 9 research table
    Some("models/deploy/workbench2.glb"),     // 10 workbench 2
    Some("models/deploy/workbench3.glb"),     // 11 workbench 3
    None,                                     // 12 window bars — shared insert geometry
    None,                                     // 13 garage door — shared insert geometry
    None,                                     // 14 glass — shared insert geometry
    None,                                     // 15 shutters — shared insert geometry
    Some("models/deploy/barricade.glb"),      // 16 barricade
    // 17 planter: Meshy, fitted per axis to the row so the bed is the box
    // the sim blocks and plants in; its soil is at the sim's 0.44 m.
    Some("models/deploy/planter_box.glb"),
    Some(TURRET_BASE_GLB), // 18 turret base; the gun is `sentry.rs`'s
    Some("models/deploy/vending.glb"), // 19 vending machine
    Some("models/deploy/barbed_barricade.glb"), // 20 barbed barricade
    Some("models/deploy/floor_spikes.glb"), // 21 floor spikes
    Some("models/deploy/abyss_rug.glb"), // 22 rug
    Some("models/deploy/water_catcher.glb"), // 23 water catcher
    // 24–30 electricity: built in Blender by `ci/prop_kit.py` like rows 4
    // and 8–11, fitted to the rows above.
    Some("models/deploy/generator.glb"), // 24 small generator
    Some("models/deploy/solar.glb"),     // 25 solar panel
    Some("models/deploy/battery.glb"),   // 26 battery
    Some("models/deploy/switch.glb"),    // 27 switch
    Some("models/deploy/splitter.glb"),  // 28 splitter
    Some("models/deploy/combiner.glb"),  // 29 root combiner
    Some("models/deploy/light.glb"),     // 30 ceiling light
    Some("models/deploy/box_large.glb"), // 31 large box: `ci/prop_kit.py` too
    None,                                // 32 double doors: `double_door_mesh`
    None,                                // 33 ladder: `ladder_mesh`
];

/// The auto turret's steel base, which the town's sentries stand on too
/// (`render/sentry.rs`).
pub const TURRET_BASE_GLB: &str = "models/deploy/turret_base.glb";

/// How many looks one (tier, damage band) is drawn in. Four materials where
/// there was one: a base's pieces split four ways between batches, which is
/// the whole cost, against a hundred identical walls.
pub const PIECE_LOOKS: usize = 4;

/// Each look's offset into the photograph, in tiles (the material's UVs are
/// already tile-scaled), and its grey gain against the tier's own. Offsets
/// are off the half and quarter so no two looks line up on a seam; the gains
/// stay within ±6 % so a look is a different plank, not a different tier.
pub const PIECE_LOOK: [([f32; 2], f32); PIECE_LOOKS] = [
    ([0.0, 0.0], 1.0),
    ([0.37, 0.61], 0.94),
    ([0.71, 0.23], 1.05),
    ([0.13, 0.83], 0.97),
];

/// Which of the [`PIECE_LOOKS`] a piece at `addr` wears: a hash of the
/// address, so neighbours differ and a piece keeps its look for life.
pub fn piece_look(addr: Addr) -> usize {
    let (cx, cz, level, loc) = addr;
    let h = (u32::from(cx).wrapping_mul(0x9E37_79B9))
        ^ (u32::from(cz).wrapping_mul(0x85EB_CA6B))
        ^ (u32::from(level).wrapping_mul(0xC2B2_AE35))
        ^ u32::from(loc).wrapping_mul(0x27D4_EB2F);
    let h = h ^ (h >> 15);
    (h.wrapping_mul(0x2C1B_3C6D) >> 28) as usize % PIECE_LOOKS
}

/// The metal door: riveted scrap sheet over an angle-iron frame, generated
/// (`assets/models/MANIFEST.md`) and fitted to the door's [`DEPLOY`] row
/// with the hinge at −Z like `door.glb`, so it swings the same way.
pub const METAL_DOOR_ASSET: &str = "models/deploy/door_metal.glb";

/// The two locks' models, code then key: generated, and the held items' own
/// (`ui::hold`), so the lock on a door is the one in the hand. Authored
/// facing +Z and centred on z like every held item (the fist grips the
/// model's own axis), so their backs sit [`LOCK_BACK_M`] behind it.
pub const LOCK_ASSET: [&str; 2] = ["models/held/code_lock.glb", "models/held/key_lock.glb"];

/// How far behind its origin each [`LOCK_ASSET`]'s flat back is, metres:
/// half the keypad's depth, and half the hasp's with its padlock hanging
/// forward. `tests/deploy_assets.rs` holds these to the files.
pub const LOCK_BACK_M: [f32; 2] = [0.02875, 0.04654];

/// Build the pool. `pub` for the same reason [`Kit`] is.
pub fn build_kit(
    assets: &AssetServer,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) -> Kit {
    // The photographs. `base_color` is the scalar gain in grey rather than a
    // hue — the map ships its own colour, and a coloured multiply here would
    // be the per-channel gain `ART.md` §7 bounds (see [`TIER`]).
    let tier = std::array::from_fn(|i| {
        let t = TIER[i];
        let map = MapSet::load(assets, t.role);
        // The tile density, as a scale on every UV this material samples with
        // — base colour AND normal AND roughness, which is what keeps the
        // relief registered with the colour. Uniform, so the tangent frame
        // `finish` generated is still the right one; a non-uniform scale here
        // would shear it and the normal map would light wrong.
        let scale = Affine2::from_scale(Vec2::splat(t.tiles_per_m));
        // The maps are loaded ONCE per tier and cloned into all eight bands
        // — `MapSet::load` inside the band loop would be eight identical
        // paths and eight identical settings, which the asset server would
        // dedupe anyway, but relying on that to avoid eight loads is
        // relying on a cache for correctness of cost.
        std::array::from_fn(|band| {
            let hurt = damage_mix(band as u8);
            std::array::from_fn(|look| {
                let ([u, v], gain) = PIECE_LOOK[look];
                let g = t.gain * gain * (1.0 + (DMG_DARKEST - 1.0) * hurt);
                // Shift after the scale, in tiles: a translation is uniform,
                // so the tangent frame stays the one `finish` generated.
                let uv_transform = Affine2::from_translation(Vec2::new(u, v)) * scale;
                materials.add(StandardMaterial {
                    base_color: Color::linear_rgb(g, g, g),
                    base_color_texture: Some(map.albedo.clone()),
                    normal_map_texture: Some(map.normal.clone()),
                    perceptual_roughness: (t.roughness + DMG_ROUGHEN * hurt).min(1.0),
                    metallic: t.metallic,
                    uv_transform,
                    ..default()
                })
            })
        })
    });
    // A generated asset is one mesh with one primitive and one material —
    // asserted by `tests/deploy_assets.rs`, because `Primitive { mesh: 0,
    // primitive: 0 }` would silently draw a fraction of a multi-part model.
    // Loading the primitive rather than the scene is deliberate: it lands in
    // the same `Handle<Mesh>` the cuboid used, so `spawn_deploy` is unchanged.
    // The cost is that a node transform would be dropped — which is exactly
    // why `ci/import_meshy.py` bakes scale into the vertices.
    let deploy_mesh = std::array::from_fn(|i| match DEPLOY_ASSET[i] {
        Some(path) => assets.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(path),
        ),
        None if i as u8 == ARCH_LADDER => meshes.add(ladder_mesh()),
        None if matches!(
            i as u8,
            ARCH_WINDOW_BARS
                | ARCH_GARAGE_DOOR
                | ARCH_WINDOW_GLASS
                | ARCH_WINDOW_SHUTTER
                | ARCH_DOUBLE_DOOR
        ) =>
        {
            meshes.add(insert_mesh(i as u8))
        }
        None => {
            let [w, h, d] = DEPLOY[i].0;
            meshes.add(Cuboid::new(w, h, d))
        }
    });
    // The walls' own wood and sheet a shade down, so the doors stand out of
    // the frame they hang in rather than reading as more of its wall.
    let [double_door_wood, double_door_metal] = [MAT_WOOD, MAT_METAL].map(|m| {
        let mut mat = materials
            .get(&tier[m as usize][0][0])
            .cloned()
            .unwrap_or_default();
        let c = mat.base_color.to_linear() * DOUBLE_DOOR_GAIN;
        mat.base_color = Color::linear_rgb(c.red, c.green, c.blue);
        materials.add(mat)
    });
    let deploy_mat = std::array::from_fn(|i| match DEPLOY_ASSET[i] {
        None if i as u8 == ARCH_WINDOW_GLASS => materials.add(StandardMaterial {
            base_color: Color::WHITE.with_alpha(WINDOW_GLASS_ALPHA),
            alpha_mode: AlphaMode::Blend,
            ..default()
        }),
        None if i as u8 == ARCH_WINDOW_SHUTTER => tier[MAT_WOOD as usize][0][0].clone(),
        None if matches!(i as u8, ARCH_WINDOW_BARS | ARCH_GARAGE_DOOR) => {
            tier[MAT_METAL as usize][0][0].clone()
        }
        None if matches!(i as u8, ARCH_DOUBLE_DOOR | ARCH_LADDER) => double_door_wood.clone(),
        Some(path) => assets.load(
            GltfAssetLabel::Material {
                index: 0,
                is_scale_inverted: false,
            }
            .from_asset(path),
        ),
        None => {
            let (_, base_color, perceptual_roughness, metallic) = DEPLOY[i];
            materials.add(StandardMaterial {
                base_color,
                perceptual_roughness,
                metallic,
                ..default()
            })
        }
    });
    // The piece meshes, from the shared table and nowhere else. Dedup is by
    // exact (kind, size) — the sizes that repeat are the same expressions
    // evaluated twice, so `==` is the right comparison and a near-miss
    // SHOULD build a second mesh, because a near-miss is two parts claiming
    // to differ.
    const NO_MESH: Option<Handle<Mesh>> = None;
    // The outer repeat can't be `[[NO_MESH; MAX_PARTS]; N_SHAPES]`: only the
    // inner repeat's operand is a const item — the outer would Copy a built
    // non-Copy row (E0277). `from_fn` evaluates the const repeat per row.
    let mut shape_mesh: [[Option<Handle<Mesh>>; MAX_PARTS]; N_SHAPES] =
        std::array::from_fn(|_| [NO_MESH; MAX_PARTS]);
    let mut sized: Vec<(PartKind, Vec3, Handle<Mesh>)> = Vec::new();
    for (shape, row) in shape_mesh.iter_mut().enumerate() {
        let (parts, n) = shape_parts(shape as u8);
        for (slot, part) in row.iter_mut().zip(&parts[..n]) {
            let handle = match sized
                .iter()
                .find(|(kind, size, _)| *kind == part.kind && *size == part.size)
            {
                Some((_, _, h)) => h.clone(),
                None => {
                    let h = meshes.add(part_mesh(part));
                    sized.push((part.kind, part.size, h.clone()));
                    h
                }
            };
            *slot = Some(handle);
        }
    }
    // The straight edge shapes, dressed per tier and merged per ownership:
    // the body and whichever of the two corner posts the piece draws
    // (`post_owner`). One tangent pass per mesh; the two soft-side
    // orientations differ only in vertex colour (`dress::retint_sides`).
    let mut edge_mesh: EdgeMeshes =
        std::array::from_fn(|_| std::array::from_fn(|_| std::array::from_fn(|_| [NO_MESH; 2])));
    for (t, row) in edge_mesh.iter_mut().enumerate() {
        for shape in [
            SHAPE_WALL,
            SHAPE_HALF_WALL,
            SHAPE_LOW_WALL,
            SHAPE_DOORWAY,
            SHAPE_WINDOW,
            SHAPE_FRAME,
        ] {
            let (parts, n) = shape_parts(shape);
            for own in 0..4u8 {
                let keep = PostOwn::from_bits(own);
                let owned: Vec<Part> = parts[..n]
                    .iter()
                    .copied()
                    .filter(|p| keep.draws(p.role))
                    .collect();
                let plain = dress::edge_mesh(&owned, t as u8, false);
                row[shape as usize][own as usize] = std::array::from_fn(|side| {
                    Some(meshes.add(dress::retint_sides(&plain, side != 0)))
                });
            }
        }
    }
    let diag_mesh = std::array::from_fn(|t| {
        std::array::from_fn(|kind| {
            let shape = [SHAPE_WALL, SHAPE_HALF_WALL, SHAPE_LOW_WALL][kind];
            let plain = dress::edge_mesh(&parts_for(shape, LOC_DIAG_A).0[..1], t as u8, true);
            std::array::from_fn(|side| meshes.add(dress::retint_sides(&plain, side != 0)))
        })
    });
    let slab = std::array::from_fn(|t| {
        let size = Vec3::new(BUILD_CELL_M, SLAB_T, BUILD_CELL_M);
        [false, true].map(|tri| meshes.add(dress::slab_mesh(size, tri, false, t as u8)))
    });
    let dressed: Dressed = std::array::from_fn(|t| {
        std::array::from_fn(|shape| {
            let (t, shape) = (t as u8, shape as u8);
            let mesh = match shape {
                sim_core::build::SHAPE_ROOF => dress::roof_mesh(false, t),
                SHAPE_TRI_ROOF => dress::roof_mesh(true, t),
                SHAPE_FLOOR_FRAME => dress::floor_frame_mesh(false, t),
                sim_core::build::SHAPE_TRI_FLOOR_FRAME => dress::floor_frame_mesh(true, t),
                s if sim_core::circulation::is_riser(s) => dress::riser_mesh(s, t),
                _ => return None,
            };
            Some(meshes.add(mesh))
        })
    });
    let apron = std::array::from_fn(|t| {
        std::array::from_fn(|own| {
            let (parts, n) = apron_parts(PostOwn::from_bits(own as u8));
            meshes.add(dress::apron_mesh(&parts[..n], t as u8))
        })
    });
    // One footing mesh per quantised depth, per kind — built here rather
    // than on demand so a player walking onto new ground never pays a mesh
    // upload mid-frame (`RENDER.md` §2's prewarm discipline, applied to
    // geometry).
    let footing = std::array::from_fn(|t| {
        std::array::from_fn(|i| {
            let depth = (SLAB_T + i as f32 * SKIRT_STEP_M).min(SKIRT_MAX_M);
            let size = Vec3::new(BUILD_CELL_M, depth, BUILD_CELL_M);
            [false, true].map(|tri| meshes.add(dress::slab_mesh(size, tri, true, t as u8)))
        })
    });
    Kit {
        shutters_open: meshes.add(open_shutters_mesh()),
        double_door: [false, true]
            .map(|metal| [false, true].map(|open| meshes.add(double_door_mesh(metal, open)))),
        double_door_metal,
        shape_mesh,
        edge_mesh,
        diag_mesh,
        footing,
        slab,
        dressed,
        apron,
        tier,
        deploy_mesh,
        deploy_mat,
        door_metal_mesh: assets.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(METAL_DOOR_ASSET),
        ),
        door_metal: assets.load(
            GltfAssetLabel::Material {
                index: 0,
                is_scale_inverted: false,
            }
            .from_asset(METAL_DOOR_ASSET),
        ),
        lock_mesh: LOCK_ASSET.map(|path| {
            assets.load(
                GltfAssetLabel::Primitive {
                    mesh: 0,
                    primitive: 0,
                }
                .from_asset(path),
            )
        }),
        lock_mat: LOCK_ASSET.map(|path| {
            assets.load(
                GltfAssetLabel::Material {
                    index: 0,
                    is_scale_inverted: false,
                }
                .from_asset(path),
            )
        }),
        led_mesh: meshes.add(Sphere::new(LED_R_M).mesh().ico(1).unwrap()),
        led_mat: [LED_OPEN, LED_LOCKED].map(|c: Color| {
            materials.add(StandardMaterial {
                base_color: c,
                emissive: c.to_linear() * 4.0,
                ..default()
            })
        }),
        supply_mesh: super::mobs::model(assets, super::beacons::CRATE_GLB).0,
        supply_mat: super::mobs::model(assets, super::beacons::CRATE_GLB).1,
        bag_mesh: assets.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(BAG_ASSET),
        ),
        carcass_mesh: super::mobs::CARCASS_GLB.map(|p| super::mobs::model(assets, p).0),
        carcass_mat: super::mobs::CARCASS_GLB.map(|p| super::mobs::model(assets, p).1),
        bag_mat: assets.load(
            GltfAssetLabel::Material {
                index: 0,
                is_scale_inverted: false,
            }
            .from_asset(BAG_ASSET),
        ),
        gitem_mesh: meshes.add(super::loot::sack_mesh(GITEM_SIZE)),
        // Its own material rather than the bag's, for one reason that is
        // not taste: `prewarm.rs` specializes a pipeline per material, so
        // sharing one would be free and *this* is the slice that puts a
        // new object on the ground at a distance — a sack the same colour
        // as a death bag is the one thing a player must not misread.
        gitem_mat: materials.add(StandardMaterial {
            base_color: GITEM_COLOR,
            perceptual_roughness: 0.9,
            ..default()
        }),
        arrow_mesh: meshes.add(Cylinder::new(ARROW_RADIUS_M, ARROW_LEN_M)),
        arrow_mat: materials.add(StandardMaterial {
            base_color: ARROW_COLOR,
            perceptual_roughness: 0.8,
            ..default()
        }),
    }
}

/// Every `Feed::applied` bit that can change what this system draws.
///
/// The reconcile-the-whole-mirror shape above is right and stays — it is what
/// makes an upgrade, a raid band and a swap-remove all one code path. What was
/// wrong is that it ran on every frame including the ~99% where the wire said
/// nothing about a piece, a deployable or a bag: 8,192 pieces at the cap is
/// 117 µs of hashing and comparing to conclude that nothing moved.
///
/// `feed::drain` runs `.after(input::place_eye).before(Stream)`, so this word
/// is THIS frame's news — the pump raised it and the drain took word and rings
/// in one move.
///
/// `frame_gates.rs` checks both words against the core's published flags.
/// The catalog is watched separately: a late name can replace a pouch with
/// the item's shared held model without any new ground-item record.
pub const STRUCT_APPLIED: u32 = client_core::core::APPLIED_PIECES
    | client_core::core::APPLIED_PIECE_RESET
    | client_core::core::APPLIED_PIECE_REMOVED
    | client_core::core::APPLIED_PIECE_DEFS
    | client_core::core::APPLIED_STRUCT_HIT
    | client_core::core::APPLIED_DEPLOYS
    | client_core::core::APPLIED_DEPLOY_RESET
    | client_core::core::APPLIED_DEPLOY_REMOVED
    | client_core::core::APPLIED_DEPLOY_DEFS
    | client_core::core::APPLIED_BAGS;

/// Loose stacks use the second word; its bit numbers overlap the first. A
/// skin catalog batch may make a dropped stack's skin drawable (v102).
pub const STRUCT_APPLIED2: u32 =
    client_core::core::APPLIED2_GITEMS | client_core::core::APPLIED2_SKINS;

/// Run condition for [`stream`]: the wire said something about what it draws,
/// or the ring has not been built yet.
///
/// The second half is not optional. The first frames of a world arrive with
/// the kit unbuilt and the mirrors already seeded by the join drip, and a
/// condition that only watched the news would leave the base a player logged
/// out inside undrawn until someone hit it.
///
/// ⚠ **Plain resources only.** It took `Option<NonSend<Net>>` for the
/// pending-placement counter, and Bevy 0.18 evaluates a run condition on
/// whichever thread the executor is on, not the main one its `NonSend`
/// needs: every desktop join panicked ("Attempted to access or drop
/// non-send resource ... from thread") as the world started building.
/// `feed::drain` copies the counter into [`super::feed::Feed`] instead, the way it does
/// the server clock. A placement the ghost predicts after the drain is
/// drawn on the next frame rather than this one.
pub fn structures_changed(ring: Res<StructRing>, feed: Res<super::feed::Feed>) -> bool {
    ring.kit.is_none()
        || ring.pending_loot
        || ring.pending_pieces_gen != feed.pending_pieces_gen
        || feed.applied & client_core::core::APPLIED_CATALOG != 0
        || feed.applied & STRUCT_APPLIED != 0
        || feed.applied2 & STRUCT_APPLIED2 != 0
}

/// Reconcile the placed stores, backpacks and loose stacks.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    mut ring: ResMut<StructRing>,
    assets: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    world: Res<WorldId>,
    net: NonSend<Net>,
    models: Res<super::viewmodel::Models>,
    mut skin_mats: ResMut<super::viewmodel::SkinMats>,
    mut marks: Option<ResMut<super::decal::Marks>>,
    mut sound: Option<ResMut<super::audio::Sound>>,
    rig: Res<super::anim::Rig>,
) {
    // One reborrow, then field-level borrows. `ResMut`'s `DerefMut` hands out
    // a borrow of the WHOLE resource, so reading `kit` while inserting into
    // `pieces` is a conflict until the struct is split like this.
    let ring = &mut *ring;
    if ring.kit.is_none() {
        ring.kit = Some(build_kit(&assets, &mut meshes, &mut materials));
    }
    let kit = ring.kit.as_ref().expect("built above");
    // The island's solved sites, for the carved ground every piece is footed
    // on (`terrain::ground`). One binding, so every emit in this system is
    // placed against the same surface.
    let haven = &world.haven;
    let core = &net.session.core;
    ring.gen = ring.gen.wrapping_add(1);
    let gen = ring.gen;
    let seed = world.seed;

    // ---- pieces ---------------------------------------------------------
    // A row past `piece_defs_have` has not dripped in yet: its shape and
    // material are unknown, and `PieceDef::INERT` would draw it as a wooden
    // foundation. Skip it — the frame after the defs arrive draws it right,
    // and a wrong wall is worse than a late one.
    let have = core.piece_defs_have.min(core.piece_defs.piece_count);
    ring.pending_pieces_gen = core.pending_pieces_gen();
    // The placements this client sent and the server has not answered ride
    // behind the mirror's own records, under the same keys: the broadcast's
    // record takes over the entity a pending one drew, so a confirmed piece
    // is never redrawn and a refused one is swept like a removal.
    let pending = core.pending_pieces().iter().map(|r| (r, true));
    for (rec, ahead) in core
        .pieces
        .entries()
        .iter()
        .map(|r| (r, false))
        .chain(pending)
    {
        if (rec.row as u16) >= have {
            continue;
        }
        // The address the piece answers to: its grid address, or its id
        // spelled (`build::spell_id`) — what removals and hits name it by.
        let key = rec.target();
        if ahead && ring.pieces.get(&key).is_some_and(|l| l.seen == gen) {
            continue;
        }
        // A pending lattice placement has no id yet to file it under.
        if ahead && !rec.on_grid() {
            continue;
        }
        let def = core.piece_defs.pieces[rec.row as usize];
        // Which corner posts this piece draws is a fact about its NEIGHBOURS
        // (gap v1), so it is re-read here every pass rather than latched at
        // spawn: the wall that arrived beside this one takes the post they
        // share, and this one must be redrawn without it. Off the grid the
        // building's lattice says who meets it there.
        let own = if !is_edge_shape(def.shape) {
            0
        } else if rec.on_grid() {
            post_owner(core.pieces.cols(), rec.cx, rec.cz, rec.level, rec.loc).bits()
        } else {
            posed_post_owner(core.pieces.store(), &core.piece_defs, rec).bits()
        };
        let foot_drop = if rec.on_grid() {
            sim_core::collide::edge_foot_drop(
                seed,
                haven,
                core.pieces.cols(),
                rec.cx,
                rec.cz,
                rec.level,
                rec.loc,
                rec.plate,
            )
        } else {
            0.0
        };
        if let Some(live) = ring.pieces.get_mut(&key) {
            live.seen = gen;
            // An upgrade keeps the address and changes the row; a raid keeps
            // both and changes the band; a neighbour keeps everything and
            // changes the posts. All are redraws, and the band is the one
            // that moves while the player is standing there.
            if live.row == rec.row
                && live.dmg == rec.dmg
                && live.plate == rec.plate
                && live.own == own
                && live.facing == rec.facing
                && live.foot_drop == foot_drop
                && live.sock == rec.sock
            {
                continue;
            }
            // An upgrade is a new face: the old material's marks (splinters
            // on what is stone now) go with the old face.
            if live.row != rec.row {
                if let Some(m) = marks.as_deref_mut() {
                    let tf = addr_root(seed, haven, core.pieces.store(), key, live.plate);
                    let up = if is_edge_shape(def.shape) {
                        LEVEL_H_M * 0.5
                    } else {
                        0.3
                    };
                    m.forget_later(tf.translation + Vec3::Y * up, super::fx::world::FORGET_R_M);
                }
            }
            commands.entity(live.entity).despawn();
            ring.pieces.remove(&key);
        }
        let root = piece_root(seed, haven, core.pieces.store(), rec);
        let soft = match core.pieces.frame(rec.bld) {
            Some(frame) if !rec.on_grid() => {
                posed_soft_positive_x(frame, &rec.sock, rec.facing, &root)
            }
            _ => soft_face_positive_x(key, rec.facing, &root),
        };
        let footing = match core.pieces.frame(rec.bld) {
            Some(frame) if !rec.on_grid() => posed_footing(seed, haven, frame, &rec.sock),
            _ => footing_of(seed, haven, rec.cx, rec.cz, rec.plate),
        };
        let entity = spawn_piece(
            &mut commands,
            kit,
            rec,
            footing,
            root,
            soft,
            def.shape,
            def.material,
            PostOwn::from_bits(own),
            foot_drop,
        );
        ring.pieces.insert(
            key,
            Live {
                entity,
                seen: gen,
                row: rec.row,
                open: false,
                lock: 0,
                dmg: rec.dmg,
                own,
                plate: rec.plate,
                facing: rec.facing,
                skin: 0,
                foot_drop,
                base_y: 0.0,
                sock: rec.sock,
            },
        );
    }
    ring.pieces.retain(|_, live| {
        if live.seen == gen {
            return true;
        }
        commands.entity(live.entity).despawn();
        false
    });

    // ---- deployables ----------------------------------------------------
    let dhave = core.deploy_defs_have.min(core.deploy_defs.def_count);
    let mut deploy_waiting = false;
    for rec in core.deploys.entries() {
        if (rec.row as u16) >= dhave {
            continue;
        }
        // A door in a doorway the grid cannot name hangs in that doorway or
        // is not drawn: its address spells the doorway's id, no place, and
        // one that streamed in before its doorway waits for it (unseen, so
        // the sweep below takes any earlier draw).
        if rec.loc == sim_core::build::LOC_NONE
            && sim_core::deploy::posed_insert(
                core.pieces.cols(),
                rec.cx,
                rec.cz,
                rec.level,
                rec.loc,
            )
            .is_none()
        {
            continue;
        }
        let key = (rec.cx, rec.cz, rec.level, rec.loc);
        // The column's plate, from the piece mirror the predictor already
        // keeps — a deployable's own record does not carry one
        // (`protocol::event::write_deploy_rec` says why). An unbuilt column
        // is a ground placement and answers 0, the terrain rule.
        let plate = core.pieces.cols().plate(rec.cx, rec.cz).unwrap_or(0);
        let arch = core.deploy_defs.defs[rec.row as usize].arch;
        let matter = core.deploy_defs.defs[rec.row as usize].matter;
        // Where a free-placed one stands now: the floor under it, or the
        // ground (`sim_core::deploy::body_base_y`, the collision's height).
        let base_y = if sim_core::deploy::is_edge_loc(rec.loc) {
            0.0
        } else {
            sim_core::deploy::body_base_y(seed, haven, core.pieces.cols(), rec, arch)
        };
        let (look, look_skin, waits) = deploy_look(
            rec,
            core.deploy_defs.defs[rec.row as usize].item,
            deploy_base_mat(kit, arch, matter),
            (&core.catalog, &core.skins),
            &models,
            &mut skin_mats,
            &assets,
            &meshes,
            &mut materials,
        );
        deploy_waiting |= waits;
        if let Some(live) = ring.deploys.get_mut(&key) {
            live.seen = gen;
            // A door swing and a lock are both redraws at one address.
            //
            // **The damage band is NOT a redraw.** It moves the entity's
            // [`DeployHurt`] and [`deploy_hurt`] swaps the material, so a
            // furnace under fire darkens without being despawned on every
            // swing.
            if live.dmg != rec.dmg {
                live.dmg = rec.dmg;
                commands
                    .entity(live.entity)
                    .entry::<DeployHurt>()
                    .and_modify({
                        let band = rec.dmg;
                        move |mut h| h.band = band
                    });
            }
            if live.row == rec.row
                && live.open == rec.open
                && live.lock == lock_bits(rec)
                && live.plate == plate
                && live.base_y == base_y
                && live.skin == look_skin
            {
                continue;
            }
            // A leaf that swings takes its marks with it rather than leaving
            // them hanging in the doorway it no longer fills.
            if live.open != rec.open {
                if let Some(m) = marks.as_deref_mut() {
                    let arch = core.deploy_defs.defs[live.row as usize].arch;
                    let was = deploy_transform(
                        seed,
                        haven,
                        core.pieces.cols(),
                        key,
                        arch,
                        live.open,
                        live.plate,
                    );
                    m.forget_later(was.translation, DOOR_FORGET_R_M);
                }
                // The swing is heard at the leaf — your own on the press
                // (the mirror is predicted), anyone else's on the event.
                if let Some(sound) = sound.as_deref_mut().filter(|_| live.row == rec.row) {
                    let leaf = deploy_transform(
                        seed,
                        haven,
                        core.pieces.cols(),
                        key,
                        arch,
                        rec.open,
                        plate,
                    );
                    let cue = door_cue(arch, matter, rec.open);
                    let at = leaf.translation + Vec3::Y * 1.0;
                    sound.play(crate::sound::mixer::Request::at(cue, at.to_array()));
                }
            }
            commands.entity(live.entity).despawn();
            ring.deploys.remove(&key);
        }
        let entity = spawn_deploy(
            &mut commands,
            kit,
            seed,
            haven,
            core.pieces.cols(),
            rec,
            arch,
            matter,
            plate,
            look,
        );
        ring.deploys.insert(
            key,
            Live {
                entity,
                seen: gen,
                row: rec.row,
                open: rec.open,
                lock: lock_bits(rec),
                dmg: rec.dmg,
                own: 0,
                plate,
                facing: 0,
                skin: look_skin,
                foot_drop: 0.0,
                base_y,
                sock: Default::default(),
            },
        );
    }
    ring.deploys.retain(|_, live| {
        if live.seen == gen {
            return true;
        }
        commands.entity(live.entity).despawn();
        false
    });

    // ---- backpacks ------------------------------------------------------
    // A bag never moves, so a known id is left entirely alone.
    let mut body_waiting = false;
    for bag in core.bags.entries() {
        if let Some(live) = ring.bags.get_mut(&bag.id) {
            live.seen = gen;
            continue;
        }
        // A player's corpse (v110) is the body itself, fallen: the rig in
        // `Death01`, its root ahead of the bag so the body it lays back
        // lies across the bag's spot, the middle the sim cuts at
        // (`backpack::CORPSE_BACK_M`). The rig loads late on a join, so a
        // corpse waits for it (`pending_loot`) rather than drawing a pack.
        if bag.is_body() {
            let Some(scene) = rig.scene.clone().filter(|_| rig.ready()) else {
                body_waiting = true;
                continue;
            };
            let mid = Vec3::new(
                bag.qx as f32 * POS_XZ_Q,
                bag.qy as f32 * POS_Y_Q,
                bag.qz as f32 * POS_XZ_Q,
            );
            let turn = (bag.id.wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 24) as f32;
            let facing = Quat::from_rotation_y(turn * std::f32::consts::TAU);
            let mut root = mid + facing * Vec3::new(0.0, 0.0, sim_core::backpack::CORPSE_BACK_M);
            // On open ground the body lies on the ground as drawn, along its
            // slope: kept level at the feet's height, a body 0.1 m thick had
            // its uphill half under a gentle slope. A floor is flat already.
            let ground = |p: Vec3| super::loot::surface_y(world.seed, &world.haven, p.x, p.z);
            let mut tilt = Quat::IDENTITY;
            if on_terrain(&world, mid) {
                // The clip lays the body back along its own -Z, ~1.9 m.
                let back = facing * Vec3::NEG_Z;
                let side = facing * Vec3::X;
                let c = root + back;
                let d_back = (ground(c + back * 0.8) - ground(c - back * 0.8)) / 1.6;
                let d_side = (ground(c + side * 0.4) - ground(c - side * 0.4)) / 0.8;
                let n = (Vec3::Y - back * d_back - side * d_side).normalize();
                tilt = Quat::from_rotation_arc(Vec3::Y, n);
                root.y = ground(root);
            }
            let entity = commands
                .spawn((
                    super::WorldEntity,
                    super::anim::BodyAnim {
                        clip: Some(super::anim::Clip::Death),
                        ..default()
                    },
                    super::anim::Reshade::body(),
                    SceneRoot(scene),
                    Transform::from_translation(root)
                        .with_rotation(tilt * facing)
                        .with_scale(Vec3::splat(rig.scale)),
                    super::foliage::PressesGrass { len_m: 2.0 },
                ))
                .id();
            ring.bags.insert(
                bag.id,
                Live {
                    entity,
                    seen: gen,
                    row: 0,
                    open: false,
                    lock: 0,
                    dmg: 0,
                    own: 0,
                    plate: 0,
                    facing: 0,
                    skin: 0,
                    foot_drop: 0.0,
                    base_y: 0.0,
                    sock: Default::default(),
                },
            );
            continue;
        }
        // The sim drops it at the body's FEET, so half its height lifts it
        // onto the ground rather than leaving it sunk to the waist.
        let mut feet = Vec3::new(
            bag.qx as f32 * POS_XZ_Q,
            bag.qy as f32 * POS_Y_Q,
            bag.qz as f32 * POS_XZ_Q,
        );
        // On open ground, on the ground as drawn rather than the sim's.
        if on_terrain(&world, feet) {
            feet.y = super::loot::surface_y(world.seed, &world.haven, feet.x, feet.z);
        }
        // A killed animal's bag is its carcass, lying where it fell (v84),
        // at a bearing hashed off the bag id: the wire carries no facing,
        // and a field of dead pigs all pointing north reads as a pattern.
        // The pig and the wolf die as the fel animal the island has bred
        // (`beasts.rs`), loaded here on first need: the asset server dedups a
        // path, and a carcass is a rare event, not a frame's work.
        let fel = bag.species().and_then(|s| {
            let sp = super::beasts::fel_species_of_kind(s)?;
            let tier = if s == sim_core::mob::MOB_STRAY {
                super::stray::TIER
            } else {
                super::beasts::tier_of(&core.arc)
            };
            Some(super::mobs::model(
                &assets,
                super::beasts::BEAST_CARCASS_GLB[sp][tier],
            ))
        });
        let carcass = fel.as_ref().map(|(m, t)| (m, t)).or_else(|| {
            bag.species().and_then(|s| {
                kit.carcass_mesh
                    .get(s as usize)
                    .zip(kit.carcass_mat.get(s as usize))
            })
        });
        let entity = match carcass {
            // An opened supply crate: the one `beacons.rs` drew until now.
            _ if bag.is_crate() => commands
                .spawn((
                    super::WorldEntity,
                    super::beacons::Opened(*bag),
                    Mesh3d(kit.supply_mesh.clone()),
                    MeshMaterial3d(kit.supply_mat.clone()),
                    Transform::from_translation(feet + Vec3::Y * super::beacons::CRATE_HALF_H)
                        .with_rotation(super::beacons::crate_facing(bag.qx, bag.qz)),
                ))
                .id(),
            Some((mesh, mat)) => {
                let turn = (bag.id.wrapping_mul(2_654_435_761) >> 8) as f32 / (1u32 << 24) as f32;
                let stray = bag.species() == Some(sim_core::mob::MOB_STRAY);
                let scale = if stray {
                    super::stray::CARCASS_SCALE
                } else {
                    Vec3::ONE
                };
                let mut e = commands.spawn((
                    super::WorldEntity,
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(mat.clone()),
                    Transform::from_translation(feet)
                        .with_rotation(Quat::from_rotation_y(turn * std::f32::consts::TAU))
                        .with_scale(scale),
                    super::foliage::PressesGrass { len_m: 0.0 },
                ));
                if stray {
                    e.insert(super::stray::Stray);
                } else if bag.species() == Some(sim_core::mob::MOB_CARRIER) {
                    e.insert(super::carrier::Fallen);
                }
                e.id()
            }
            None => commands
                .spawn((
                    super::WorldEntity,
                    Mesh3d(kit.bag_mesh.clone()),
                    MeshMaterial3d(kit.bag_mat.clone()),
                    Transform::from_translation(feet + Vec3::Y * BAG_SIZE[1] * 0.5),
                    super::foliage::PressesGrass { len_m: 0.0 },
                ))
                .id(),
        };
        ring.bags.insert(
            bag.id,
            Live {
                entity,
                seen: gen,
                row: 0,
                open: false,
                lock: 0,
                dmg: 0,
                own: 0,
                // A bag carries a quantized world position, so it has no
                // column and no plate to be drawn against.
                plate: 0,
                facing: 0,
                skin: 0,
                foot_drop: 0.0,
                base_y: 0.0,
                sock: Default::default(),
            },
        );
    }
    ring.bags.retain(|_, live| {
        if live.seen == gen {
            return true;
        }
        commands.entity(live.entity).despawn();
        false
    });

    ring.pending_loot = body_waiting
        | deploy_waiting
        | sync_loot(
            &mut commands,
            &mut ring.gitems,
            kit,
            gen,
            core.ground_items(),
            core.clock.server_est,
            (&core.catalog, &core.skins),
            &models,
            &mut skin_mats,
            &assets,
            &meshes,
            &mut materials,
            |x, z| super::loot::surface_y(seed, haven, x, z),
        );
}

/// Returns whether a fallback is waiting for a shared model to load.
///
/// A skinned stack (v102) draws its model in the skin's tint — the held
/// item's rule, `bodies::update_hand`: if `skins` knows the skin, else
/// plain. A pouch or an arrow stand-in is never tinted. A stack first seen
/// flying out of a hand (v114) is drawn flying ([`super::loot::Tossed`]),
/// on the server tick estimate `now`.
#[allow(clippy::too_many_arguments)]
fn sync_loot(
    commands: &mut Commands,
    live: &mut HashMap<u32, LootLive>,
    kit: &Kit,
    generation: u64,
    items: &[protocol::WireGItem],
    now: f64,
    (catalog, skins): (&protocol::ItemCatalog, &protocol::SkinCatalog),
    models: &super::viewmodel::Models,
    skin_mats: &mut super::viewmodel::SkinMats,
    assets: &AssetServer,
    meshes: &Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    ground: impl Fn(f32, f32) -> f32,
) -> bool {
    let mut pending = false;
    for g in items {
        let tint = crate::ui::skins::tint_of(skins, g.skin);
        let skin = if tint.is_some() { g.skin } else { 0 };
        // Normalize only a new/renamed item. Retrying an asynchronous model
        // must not allocate a name per stack on every loading frame.
        let raw = catalog.name(g.item as usize);
        let mut name = [0; protocol::MAX_ITEM_NAME_BYTES];
        name[..raw.len()].copy_from_slice(raw);
        let want = match live.get(&g.id) {
            Some(old) if old.item == g.item && old.name == name => old.wanted,
            _ => crate::ui::hold::held_model(
                catalog,
                sim_core::gather::ItemStack {
                    item: g.item,
                    count: g.count,
                    cond: 0,
                    skin: 0,
                    ..sim_core::gather::ItemStack::EMPTY
                },
            ),
        };
        if let Some(old) = live.get_mut(&g.id) {
            if old.item == g.item && old.model.is_some() && old.model == want && old.skin == skin {
                old.seen = generation;
                old.name = name;
                old.wanted = want;
                continue;
            }
        }
        let ready = want.filter(|&i| {
            let (mesh, mat) = models.row(i);
            meshes.contains(mesh.id())
                && materials.contains(mat.id())
                && (matches!(
                    crate::ui::hold::HELD_MODELS[i].src,
                    crate::ui::hold::HeldSrc::Gen(_)
                ) || assets.is_loaded_with_dependencies(mat.id()))
        });
        if let Some(i) = want.filter(|_| ready.is_none()) {
            let (mesh, mat) = models.row(i);
            let failed = [mesh.id().untyped(), mat.id().untyped()].iter().any(|&id| {
                matches!(assets.load_state(id), bevy::asset::LoadState::Failed(_))
                    || matches!(
                        assets.get_recursive_dependency_load_state(id),
                        Some(bevy::asset::RecursiveDependencyLoadState::Failed(_))
                    )
            });
            pending |= !failed;
        }
        let flight = match live.get(&g.id) {
            Some(old) => old.flight,
            None => super::loot::Flight::of(g, now),
        };
        if let Some(old) = live.get_mut(&g.id) {
            old.seen = generation;
            old.name = name;
            old.wanted = want;
            if old.item == g.item && old.model == ready && (ready.is_none() || old.skin == skin) {
                continue;
            }
            commands.entity(old.entity).despawn();
        }
        let position = Vec3::new(
            g.qx as f32 * POS_XZ_Q,
            g.qy as f32 * POS_Y_Q,
            g.qz as f32 * POS_XZ_Q,
        );
        let mut drawn = 0;
        // A skin with a model of its own lies as that model once it has
        // loaded; until then the row's, tinted, and a retry.
        let own = ready.and_then(|i| models.skinned(i, g.skin));
        let own_ready = own.clone().filter(|(m, mt)| {
            meshes.contains(m.id())
                && materials.contains(mt.id())
                && assets.is_loaded_with_dependencies(mt.id())
        });
        let own_waits = own.is_some() && own_ready.is_none();
        pending |= own_waits;
        // A thrown spear that went into a trunk, a wall or a door stays in
        // it as an arrow does (`grounditem::stick_at`), point first, rather
        // than lying flat in the air where it went in.
        let laid = |mesh: &Handle<Mesh>, i: usize| {
            let def = &crate::ui::hold::HELD_MODELS[i];
            if g.stuck() {
                stuck_as_model(position, g.dir, def.height_m, def.scale)
            } else {
                super::loot::resting_transform(
                    meshes.get(mesh).expect("ready model"),
                    position,
                    g.id,
                    def.scale,
                    true,
                    &ground,
                )
            }
        };
        let (mesh, mat, transform) = match ready {
            Some(i) if own_ready.is_some() => {
                let (mesh, mat) = own_ready.expect("checked");
                let transform = laid(&mesh, i);
                drawn = g.skin;
                (mesh, mat, transform)
            }
            // An arrow stands stuck where it hit or planted point-down, in
            // its own model once that has loaded and the stand-in until then.
            Some(i) if crate::ui::hold::is_arrow(catalog, g.item) => {
                let (mesh, mat) = models.row(i);
                let shaft = if g.stuck() {
                    stuck_transform(position, g.dir)
                } else {
                    planted_transform(position, g.id)
                };
                let len = crate::ui::hold::HELD_MODELS[i].height_m;
                (mesh, mat, arrow_as_model(shaft, ARROW_LEN_M, len))
            }
            Some(i) => {
                let (mesh, mat) = models.row(i);
                let transform = laid(&mesh, i);
                let mat = match tint.and_then(|t| skin_mats.for_skin(i, skin, t, &mat, materials)) {
                    Some(skinned) => {
                        drawn = skin;
                        skinned
                    }
                    None => mat,
                };
                (mesh, mat, transform)
            }
            None if crate::ui::hold::is_arrow(catalog, g.item) => (
                kit.arrow_mesh.clone(),
                kit.arrow_mat.clone(),
                if g.stuck() {
                    stuck_transform(position, g.dir)
                } else {
                    planted_transform(position, g.id)
                },
            ),
            None => {
                let transform = super::loot::resting_transform(
                    meshes.get(&kit.gitem_mesh).expect("built pouch"),
                    position,
                    g.id,
                    1.0,
                    false,
                    &ground,
                );
                (kit.gitem_mesh.clone(), kit.gitem_mat.clone(), transform)
            }
        };
        if own_waits {
            // Drawn tinted for now: not the skin's look, so it is redone.
            drawn = 0;
        }
        let tossed = flight
            .filter(|f| !f.over(now))
            .zip(meshes.get(&mesh))
            .map(|(f, m)| super::loot::Tossed::new(f, transform, m, g.id));
        let (shown, visibility) = match tossed.map(|t| t.pose(now)) {
            Some(super::loot::Pose::Flying(pose)) => (pose, Visibility::Inherited),
            Some(super::loot::Pose::Waiting) => (transform, Visibility::Hidden),
            _ => (transform, Visibility::Inherited),
        };
        let mut spawned = commands.spawn((
            super::WorldEntity,
            Mesh3d(mesh),
            MeshMaterial3d(mat),
            shown,
            visibility,
        ));
        if let Some(t) = tossed {
            spawned.insert(t);
        }
        let entity = spawned.id();
        live.insert(
            g.id,
            LootLive {
                entity,
                seen: generation,
                item: g.item,
                name,
                wanted: want,
                model: ready,
                skin: drawn,
                flight,
            },
        );
    }
    live.retain(|_, old| {
        if old.seen == generation {
            return true;
        }
        commands.entity(old.entity).despawn();
        false
    });
    pending
}

/// Where a stuck arrow's shaft stands: `position` is where it went in (the
/// sim keeps it on the free side of the trunk, the wall or the dirt), and
/// the shaft runs back out against the way it flew, with
/// [`ARROW_STUCK_M`] of it inside.
pub fn stuck_transform(position: Vec3, dir: [i8; 3]) -> Transform {
    let flew = Vec3::new(dir[0] as f32, dir[1] as f32, dir[2] as f32).normalize_or(Vec3::NEG_Y);
    // The cylinder's +Y runs from the head to the nock, as when planted.
    let rotation = Quat::from_rotation_arc(Vec3::Y, -flew);
    let translation = position - flew * (ARROW_LEN_M * 0.5 - ARROW_STUCK_M);
    Transform::from_translation(translation).with_rotation(rotation)
}

/// Where a landed arrow's shaft stands: planted at `position` (the surface
/// it rests on) with [`ARROW_BURY_M`] of it underground, leaning by an
/// angle and toward a bearing drawn from the stack's id so a volley does
/// not stand in ranks.
fn planted_transform(position: Vec3, id: u32) -> Transform {
    let h = id.wrapping_mul(0x9E37_79B9);
    let yaw = (h >> 8) as f32 / (1u32 << 24) as f32 * std::f32::consts::TAU;
    let lean = ARROW_LEAN[0] + (h & 0xFF) as f32 / 255.0 * (ARROW_LEAN[1] - ARROW_LEAN[0]);
    let rotation = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(lean);
    // The cylinder is centred on its length.
    let translation = position + rotation * Vec3::Y * (ARROW_LEN_M * 0.5 - ARROW_BURY_M);
    Transform::from_translation(translation).with_rotation(rotation)
}

/// The arrow a stand-in `shaft` draws, in an arrow model's frame instead
/// (`ui::hold`'s arrow rows: the nock at the origin, the head up +Y, `len`
/// long): the head stays where the shaft's was, so it is buried or stuck
/// exactly as deep. `shaft` is the centred cylinder's, `shaft_len` long, its
/// +Y running from the head to the nock.
pub fn arrow_as_model(shaft: Transform, shaft_len: f32, len: f32) -> Transform {
    let back = shaft.rotation * Vec3::Y;
    let head = shaft.translation - back * shaft_len * 0.5;
    Transform::from_translation(head + back * len)
        .with_rotation(shaft.rotation * Quat::from_rotation_x(std::f32::consts::PI))
}

/// A held model stuck where it went in, as [`stuck_transform`] stands an
/// arrow: `ui::hold`'s frame (the foot at the origin, the crown up +Y,
/// `height_m` of it) with the crown, a spear's point, in by
/// [`ARROW_STUCK_M`], at the row's own `scale`.
pub fn stuck_as_model(position: Vec3, dir: [i8; 3], height_m: f32, scale: f32) -> Transform {
    arrow_as_model(
        stuck_transform(position, dir),
        ARROW_LEN_M,
        height_m * scale,
    )
    .with_scale(Vec3::splat(scale))
}

#[allow(clippy::too_many_arguments)]
fn spawn_piece(
    commands: &mut Commands,
    kit: &Kit,
    rec: &sim_core::build::PieceRec,
    footing: (usize, f32),
    root: Transform,
    soft_side: bool,
    shape: u8,
    material: u8,
    own: PostOwn,
    foot_drop: f32,
) -> Entity {
    // Clamped, not `.min(2)`: the table covers every material the sim has
    // (`N_TIERS`, gated in `tests/pieces.rs` §A), so this only catches a
    // material the sim gained without a row here — which is a red test long
    // before it is a wrong wall.
    let mat = kit.piece_material(material, rec.dmg, rec.target());
    // Edge pieces stand on the cell's low-x (x = cx·3) or low-z (z = cz·3)
    // boundary — canonical, so one physical edge is never addressable twice
    // (`build.rs`) — and the parts are the shared table's, so this and the
    // build ghost are the same object in the same pose. A piece the grid
    // cannot name stands where its footprint is (`posed_transform`) and is
    // drawn as the grid's west edge or plane would be.
    let loc = if rec.on_grid() {
        rec.loc
    } else if is_edge_shape(shape) {
        LOC_EDGE_XLO
    } else {
        sim_core::build::LOC_PLANE
    };

    // **Every piece is ONE entity with its mesh on it.** Not a style choice:
    // the hammer highlight reads `Transform` + `Mesh3d` off the entity
    // `entity_at` answers (`highlight.rs`), and a bare root over children
    // would hide both from it. A multi-part shape is therefore baked into one
    // mesh (`parts_mesh`) at build time — per corner-post ownership for the
    // edge shapes, per footing depth for the foundations — and sits on the
    // root; a one-part shape carries its part's own transform, which is where
    // the stairs' pitch lives.
    let mut step = 0;
    let transform = if matches!(
        shape,
        sim_core::build::SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION
    ) {
        // The footing is per address — the terrain-following skirt
        // (`footing_of`, or `posed_footing` off the grid, the shared sizing
        // the ghost also draws) — already true-size, so the transform carries
        // no scale and the skirt wears a metre-scaled texture.
        let part = footing_part(footing.1, shape == SHAPE_TRI_FOUNDATION);
        step = footing.0;
        root * part.transform()
    } else {
        root * piece_local(shape)
    };
    let mesh = kit.piece_mesh(shape, material, loc, own, soft_side, step);
    let mut piece = commands.spawn((
        super::WorldEntity,
        Mesh3d(mesh),
        MeshMaterial3d(mat.clone()),
        transform,
    ));
    // The ground storey's edge pieces hang their apron (`apron_parts`) as a
    // child at the root's own frame: the wall's plinth, in the wall's
    // material, owned like its posts. The root keeps the mesh the highlight
    // reads; a child is exactly what the one-entity contract allows.
    if is_edge_shape(shape) && matches!(loc, LOC_EDGE_XLO | LOC_EDGE_ZLO) {
        if let Some(apron) = edge_apron_transform(rec.level, foot_drop) {
            piece.with_child((
                Mesh3d(kit.apron_mesh(material, own)),
                MeshMaterial3d(mat),
                apron,
            ));
        }
    }
    piece.id()
}

/// Where a standing non-foundation piece's mesh sits under its address's
/// root: the edge shapes, the floor frames and every riser are baked at the
/// root (the risers in the cell frame the sim's walk patches are written
/// in, so a dressed flight carries no pitch), and the slabs carry their one
/// part's offset, their meshes being centred on it.
pub fn piece_local(shape: u8) -> Transform {
    if is_edge_shape(shape)
        || shape == SHAPE_FLOOR_FRAME
        || shape == sim_core::build::SHAPE_TRI_FLOOR_FRAME
        || sim_core::circulation::is_riser(shape)
    {
        Transform::IDENTITY
    } else {
        shape_parts(shape).0[0].transform()
    }
}

/// How far from a door leaf's middle its marks go when it swings, metres:
/// past the corner of the widest leaf, a garage door's.
const DOOR_FORGET_R_M: f32 = 1.8;

/// Where a deployable of `arch` stands at `addr` — the centre of its box,
/// posed. **The one emit site** both the standing deployable
/// ([`spawn_deploy`]) and the deploy ghost (`ghost::deploy_track`) use, the
/// parts-table seam applied to deployables (`NOW.md` §0u item 3): a door
/// used to preview as a box on the cell body because the ghost had its own
/// idea of where a deployable goes, and this function is now the only idea.
///
/// A door fills its doorway edge, oriented like the wall there; open, it
/// swings off the hinge end and lies across the cell — the same read the
/// sim's collision has, so a player never walks through a leaf that still
/// looks shut. Everything else stands on the level plane at cell centre.
pub fn deploy_transform(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    addr: Addr,
    arch: u8,
    open: bool,
    plate: i8,
) -> Transform {
    let idx = (arch as usize).min(DEPLOY.len() - 1);
    let [w, h, d] = DEPLOY[idx].0;
    let (cx, cz, level, loc) = addr;
    // Hung in an edge the grid cannot name (freeform W4): the grid's west
    // edge's layout, in that edge's own frame off its collision row.
    if let Some(at) = sim_core::deploy::posed_insert(cols, cx, cz, level, loc) {
        let root = Transform::from_xyz(at.x, at.floor_y, at.z)
            .with_rotation(Quat::from_rotation_y(at.run.0.atan2(at.run.1)));
        return root * edge_insert_local(arch, open, w, h, d);
    }
    let base_y = level_base_y(seed, haven, cx, cz, level, plate);
    let (cxm, czm) = cell_center(cx, cz);
    let x0 = cx as f32 * BUILD_CELL_M;
    let z0 = cz as f32 * BUILD_CELL_M;
    let y = base_y
        + h * 0.5
        + if matches!(
            arch,
            ARCH_WINDOW_BARS | ARCH_WINDOW_GLASS | ARCH_WINDOW_SHUTTER
        ) {
            WINDOW_SILL_M
        } else {
            0.0
        };
    let quarter = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);

    if matches!(arch, ARCH_WINDOW_SHUTTER | ARCH_DOUBLE_DOOR) {
        let mut root = base_transform(seed, haven, addr, plate);
        root.translation.y = y;
        // Double doors open in their mesh (`double_door_mesh`), on +x: turned
        // about, since a north edge's +x is out of the cell a door opens into.
        if arch == ARCH_DOUBLE_DOOR && loc == LOC_EDGE_ZLO {
            root.rotate_local_y(std::f32::consts::PI);
        }
        return root;
    }

    if arch == ARCH_GARAGE_DOOR {
        let mut root = base_transform(seed, haven, addr, plate);
        root.translation.y = if open {
            base_y + LEVEL_H_M - FRAME_RIM_M * 0.5
        } else {
            y
        };
        if open {
            root.scale.y = FRAME_RIM_M / h;
        }
        return root;
    }

    // Open, the leaf stands against its hinge post's face, not in it.
    let hinge = BUILD_CELL_M * 0.5 - d * 0.5 + w * 0.5;
    match (loc, open) {
        (LOC_EDGE_XLO, false) => Transform::from_xyz(x0, y, czm),
        (LOC_EDGE_XLO, true) => {
            Transform::from_xyz(x0 + d * 0.5, y, z0 + hinge).with_rotation(quarter)
        }
        (LOC_EDGE_ZLO, false) => Transform::from_xyz(cxm, y, z0).with_rotation(quarter),
        (LOC_EDGE_ZLO, true) => Transform::from_xyz(x0 + hinge, y, z0 + d * 0.5),
        _ => Transform::from_xyz(cxm, y, czm),
    }
}

/// An edge insert under its doorway's root, the root's local +z the edge's
/// run and +x the side an open door lies on: [`deploy_transform`]'s grid
/// west-edge arm, for an edge the grid cannot name.
fn edge_insert_local(arch: u8, open: bool, w: f32, h: f32, d: f32) -> Transform {
    let lift = h * 0.5
        + if matches!(
            arch,
            ARCH_WINDOW_BARS | ARCH_WINDOW_GLASS | ARCH_WINDOW_SHUTTER
        ) {
            WINDOW_SILL_M
        } else {
            0.0
        };
    if arch == ARCH_GARAGE_DOOR && open {
        return Transform::from_xyz(0.0, LEVEL_H_M - FRAME_RIM_M * 0.5, 0.0).with_scale(Vec3::new(
            1.0,
            FRAME_RIM_M / h,
            1.0,
        ));
    }
    if arch == ARCH_DOOR && open {
        let hinge = BUILD_CELL_M * 0.5 - d * 0.5 + w * 0.5;
        return Transform::from_xyz(d * 0.5, lift, hinge - BUILD_CELL_M * 0.5)
            .with_rotation(Quat::from_rotation_y(std::f32::consts::FRAC_PI_2));
    }
    Transform::from_xyz(0.0, lift, 0.0)
}

/// How far a standing deployable sits below [`deploy_transform`]'s box
/// centre: half the box for a [`DEPLOY_ASSET`] row, whose model is authored
/// feet-at-zero (`tests/deploy_assets.rs`), and nothing for the centred
/// cuboid. Without it every model stood half its height off the floor.
pub fn model_drop(arch: u8) -> f32 {
    let idx = (arch as usize).min(DEPLOY.len() - 1);
    if DEPLOY_ASSET[idx].is_some() {
        DEPLOY[idx].0[1] * 0.5
    } else {
        0.0
    }
}

/// Where an effect on a deployable starts — a dust puff, the place sound, the
/// marks its removal clears: a free-placed one's own feet, turned its way
/// ([`body_feet`]); an edge insert, or a row whose archetype has not dripped
/// in, [`base_transform`]'s anchor at its address. A body slot's `loc` read
/// as a piece location turned and stretched the cell centre instead.
pub fn deploy_fx_feet(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    defs: &sim_core::deploy::DeployContent,
    have: u16,
    rec: &DeployRec,
) -> Transform {
    if !sim_core::deploy::is_edge_loc(rec.loc) && (rec.row as u16) < have.min(defs.def_count) {
        return body_feet(seed, haven, cols, rec, defs.defs[rec.row as usize].arch);
    }
    base_transform(
        seed,
        haven,
        (rec.cx, rec.cz, rec.level, rec.loc),
        cols.plate(rec.cx, rec.cz).unwrap_or(0),
    )
}

/// Where a free-placed deployable's FEET are and which way it faces: its
/// pose's centre on the floor under it (`sim_core::deploy::body_base_y` —
/// the one height the collision walks stand it on, so the box you see is the
/// box you bump), turned to its yaw by the sim's own convention (the yaw
/// table's index `k` is `Quat::from_rotation_y(k · τ/256)`).
///
/// One a body walks over — the bag, the fire — lying on bare ground is laid
/// along the slope under it rather than stood level: it has no collision to
/// disagree with, and a bedroll held level over a hillside is the floating
/// this replaced. Everything that blocks, and a ladder, stands upright on the
/// lowest ground under its rectangle, exactly where the sim's box stands.
pub fn body_feet(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rec: &DeployRec,
    arch: u8,
) -> Transform {
    let (x, z) = rec.xz();
    let y = sim_core::deploy::body_base_y(seed, haven, cols, rec, arch);
    let yaw = Quat::from_rotation_y(rec.pose.yaw as f32 * (std::f32::consts::TAU / 256.0));
    let mut t = Transform::from_xyz(x, y, z).with_rotation(yaw);
    let on_ground =
        sim_core::deploy::built_floor(seed, haven, cols, rec.cx, rec.cz, rec.level, x, z).is_none();
    if on_ground && !sim_core::deploy::upright(arch) {
        if let Some(r) = rec.rect(arch) {
            // The ground's slope along the deployable's own two axes.
            let g = |lx: f32, lz: f32| {
                let (wx, wz) = r.world(lx, lz);
                terrain::ground(seed, haven, wx, wz)
            };
            let sx = (g(r.hw, 0.0) - g(-r.hw, 0.0)) / (2.0 * r.hw);
            let sz = (g(0.0, r.hd) - g(0.0, -r.hd)) / (2.0 * r.hd);
            let up = Vec3::new(-sx, 1.0, -sz).normalize();
            t.rotation = yaw * Quat::from_rotation_arc(Vec3::Y, up);
        }
    }
    t
}

/// The transform a free-placed deployable's MESH is drawn with — and the
/// ghost previews it with, so the preview and the thing it becomes are one
/// pose: [`body_feet`] for a model (authored feet-at-zero,
/// `tests/deploy_assets.rs`), lifted half its height for the centred cuboid.
pub fn body_transform(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rec: &DeployRec,
    arch: u8,
) -> Transform {
    let idx = (arch as usize).min(DEPLOY.len() - 1);
    let lift = DEPLOY[idx].0[1] * 0.5 - model_drop(arch);
    body_feet(seed, haven, cols, rec, arch) * Transform::from_xyz(0.0, lift, 0.0)
}

/// THE GATE's public stations draw this much over their own size, so they
/// read across the yard. Render only: the sim's box is the row's.
pub const TOWN_STATION_SCALE: f32 = 1.25;

/// A recycler, for `audio::bed`: its motor is heard only while the sim says
/// it runs (`LitOvens` holds a running recycler as lit). On the entity
/// itself, whose transform is the machine's feet.
#[derive(Component)]
pub struct RecyclerHum {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
}

/// The swing of a door-like deployable, by what it is: a garage door rolls,
/// a sheet-metal door clanks, and a wooden door or a shutter creaks.
pub fn door_cue(arch: u8, matter: u8, open: bool) -> crate::sound::Cue {
    use crate::sound::Cue;
    match (arch, matter == sim_core::deploy::MATTER_METAL, open) {
        (ARCH_GARAGE_DOOR, _, true) => Cue::GarageOpen,
        (ARCH_GARAGE_DOOR, _, false) => Cue::GarageClose,
        (_, true, true) => Cue::DoorMetalOpen,
        (_, true, false) => Cue::DoorMetalClose,
        (_, false, true) => Cue::DoorOpen,
        (_, false, false) => Cue::DoorClose,
    }
}

/// Public for `tests/fire.rs`, and for the reason `props::spawn_slot` is:
/// whether a burnable deployable gets a light child is a SPAWN-SHAPE claim, and
/// a spawn is not type-checked. Drop the `with_child` and every other gate in
/// this crate stays green over a shard where no fire lights anything.
#[allow(clippy::too_many_arguments)]
/// A placed thing's skin, as [`spawn_deploy`] draws it: the skin's own
/// model when it has one (`ui::hold::SKIN_MODELS`, keyed by the item's held
/// row, a retexture of the world model), else the base model in the skin's
/// tint (`SkinMats::for_part`).
pub struct DeployLook {
    mesh: Option<Handle<Mesh>>,
    mat: Handle<StandardMaterial>,
}

/// The material a deployable is drawn in, unskinned.
fn deploy_base_mat(kit: &Kit, arch: u8, matter: u8) -> Handle<StandardMaterial> {
    let metal = matter == sim_core::deploy::MATTER_METAL;
    if arch == ARCH_DOOR && metal {
        kit.door_metal.clone()
    } else if arch == ARCH_DOUBLE_DOOR && metal {
        kit.double_door_metal.clone()
    } else {
        kit.deploy_mat[(arch as usize).min(DEPLOY.len() - 1)].clone()
    }
}

/// `rec`'s look (wire v143), the skin it is drawn in, and whether a look is
/// still loading: plain until then, and `stream` runs again
/// (`pending_loot`). A skin the catalog does not know draws plain, as a
/// ground stack's does, and its arrival is the redraw.
#[allow(clippy::too_many_arguments)]
fn deploy_look(
    rec: &DeployRec,
    item: u16,
    base: Handle<StandardMaterial>,
    (catalog, skins): (&protocol::ItemCatalog, &protocol::SkinCatalog),
    models: &super::viewmodel::Models,
    skin_mats: &mut super::viewmodel::SkinMats,
    assets: &AssetServer,
    meshes: &Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
) -> (Option<DeployLook>, u16, bool) {
    if rec.skin == 0 {
        return (None, 0, false);
    }
    let Some(tint) = crate::ui::skins::tint_of(skins, rec.skin) else {
        return (None, 0, false);
    };
    let row = crate::ui::hold::held_model(
        catalog,
        sim_core::gather::ItemStack {
            item,
            count: 1,
            cond: 0,
            skin: 0,
            ..sim_core::gather::ItemStack::EMPTY
        },
    );
    if let Some((mesh, mat)) = row.and_then(|i| models.skinned(i, rec.skin)) {
        if meshes.contains(mesh.id())
            && materials.contains(mat.id())
            && assets.is_loaded_with_dependencies(mat.id())
        {
            let look = DeployLook {
                mesh: Some(mesh),
                mat,
            };
            return (Some(look), rec.skin, false);
        }
        let failed = [mesh.id().untyped(), mat.id().untyped()]
            .iter()
            .any(|&id| matches!(assets.load_state(id), bevy::asset::LoadState::Failed(_)));
        if !failed {
            return (None, 0, true);
        }
    }
    match skin_mats.for_part(rec.skin, tint, &base, materials) {
        Some(mat) => (Some(DeployLook { mesh: None, mat }), rec.skin, false),
        None => (None, 0, true),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_deploy(
    commands: &mut Commands,
    kit: &Kit,
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    rec: &DeployRec,
    arch: u8,
    matter: u8,
    plate: i8,
    look: Option<DeployLook>,
) -> Entity {
    let idx = (arch as usize).min(DEPLOY.len() - 1);
    let drop = model_drop(arch);
    // An edge insert hangs in its doorway (`deploy_transform`); anything
    // else stands where it was placed (free placement).
    let transform = if sim_core::deploy::is_edge_loc(rec.loc) {
        let mut t = deploy_transform(
            seed,
            haven,
            cols,
            (rec.cx, rec.cz, rec.level, rec.loc),
            arch,
            rec.open,
            plate,
        );
        t.translation.y -= drop;
        t
    } else {
        body_transform(seed, haven, cols, rec, arch)
    };
    let (x, z) = rec.xz();
    let transform = if matches!(arch, ARCH_WORKBENCH | ARCH_RESEARCH | ARCH_RECYCLER)
        && sim_core::town::safe(&haven.town, x, z)
    {
        transform.with_scale(Vec3::splat(TOWN_STATION_SCALE))
    } else {
        transform
    };

    let metal_door = arch == ARCH_DOOR && matter == sim_core::deploy::MATTER_METAL;
    // A skin is its own model or the base one in the skin's material
    // ([`deploy_look`]); the damage bands darken whichever it is.
    let (skin_mesh, mat) = match look {
        Some(l) => (l.mesh, l.mat),
        None => (None, deploy_base_mat(kit, arch, matter)),
    };

    let mut e = commands.spawn((
        super::WorldEntity,
        Mesh3d(if arch == ARCH_WINDOW_SHUTTER && rec.open {
            kit.shutters_open.clone()
        } else if arch == ARCH_DOUBLE_DOOR {
            let metal = matter == sim_core::deploy::MATTER_METAL;
            kit.double_door[metal as usize][rec.open as usize].clone()
        } else if let Some(m) = skin_mesh {
            m
        } else if metal_door {
            kit.door_metal_mesh.clone()
        } else {
            kit.deploy_mesh[idx].clone()
        }),
        MeshMaterial3d(mat.clone()),
        transform,
        DeployHurt {
            base: mat,
            band: rec.dmg,
            applied: Some(0),
        },
    ));
    if arch == ARCH_RECYCLER {
        e.insert(RecyclerHum {
            cx: rec.cx,
            cz: rec.cz,
            level: rec.level,
            loc: rec.loc,
        });
    }
    // A bolted-on lock is drawn where a hand would find it. A garage door
    // rolled up into its header has nowhere to show one, and open double
    // doors carry their leaves away from where theirs hangs.
    if rec.has_lock && !(matches!(arch, ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR) && rec.open) {
        let (mounts, n) = lock_mounts(arch, metal_door);
        for &(at, out) in &mounts[..n] {
            spawn_lock(&mut e, kit, at, out, rec.keyed, rec.locked);
        }
    }
    // A ceiling light gets a lamp, dark until the sim says power reaches it
    // (`power::Grid::lit`, told as a fire's flame is). See [`LampLight`].
    if arch == sim_core::deploy::ARCH_LIGHT {
        e.with_child((
            LampLight {
                cx: rec.cx,
                cz: rec.cz,
                level: rec.level,
                loc: rec.loc,
            },
            PointLight {
                color: LAMP_COLOR,
                intensity: 0.0,
                range: LAMP_RANGE_M,
                shadows_enabled: false,
                ..default()
            },
            Transform::from_xyz(0.0, LAMP_LIFT_M, 0.0),
        ));
    }
    // A thing that burns gets a light, hung as a child and dark until the sim
    // says the fire is lit. See [`FireLight`].
    if burns(arch) {
        // A pit shows its flames from the logs; a furnace keeps them inside
        // and smokes from its top.
        let h = DEPLOY[idx].0[1];
        let flames = arch == ARCH_FIRE;
        e.with_child((
            FireLight {
                cx: rec.cx,
                cz: rec.cz,
                level: rec.level,
                loc: rec.loc,
                furnace: arch == ARCH_FURNACE,
            },
            PointLight {
                color: FIRE_COLOR,
                intensity: 0.0,
                range: FIRE_RANGE_M,
                shadows_enabled: false,
                ..default()
            },
            Transform::from_xyz(0.0, FIRE_LIGHT_LIFT_M, 0.0),
            super::fx::world::FireFx {
                flames,
                flame_dy: -FIRE_LIGHT_LIFT_M + 0.05,
                smoke_dy: if flames {
                    0.45
                } else {
                    h * 0.5 + drop - FIRE_LIGHT_LIFT_M + 0.05
                },
                scale: 1.0,
                tongues: super::fx::world::Tongues::Pit,
            },
        ));
    }
    e.id()
}

/// How much bigger a lock is drawn on a door or a box than in the hand, so
/// it reads across a room: the keypad, the hasp and padlock.
const LOCK_SCALE: [f32; 2] = [1.25, 1.2];
/// The code lock's light, in [`LOCK_ASSET`]'s frame: centred in the domed
/// lens at the keypad's top left (measured off the model), poking a
/// couple of millimetres through it so it is the one seen.
const LED_AT: Vec3 = Vec3::new(-0.0225, 0.1495, 0.0218);
const LED_R_M: f32 = 0.0065;
const LED_OPEN: Color = Color::srgb(0.35, 1.0, 0.45);
const LED_LOCKED: Color = Color::srgb(1.0, 0.18, 0.12);
/// `door.glb`'s half thickness: the leaf's faces, where its lock sits.
const DOOR_FACE_M: f32 = 0.056;
/// Where on a leaf the lock goes: above the ring pull, on the handle side
/// (the hinge is the leaf's −Z end, `deploy_transform`), at hand height.
const DOOR_LOCK_Y_M: f32 = 1.08;
const DOOR_LOCK_IN_M: f32 = 0.16;
/// The metal door's leaf is one thin sheet off-centre in its frame:
/// its front face (−X, the bar handle's side) and its back (+X, behind
/// the angle iron), measured through the sheet at the lock's spot.
const METAL_DOOR_FACE_M: [f32; 2] = [-0.0135, -0.0055];
/// Beside the bar handle (z 0.43–0.46, 0.81–1.31 m up) rather than over
/// it, and above the back's crossbar (1.05–1.15 m).
const METAL_DOOR_LOCK_Y_M: f32 = 1.17;
const METAL_DOOR_LOCK_IN_M: f32 = 0.30;

/// A deployable's lock as one redraw key: bolted on, armed, keyed.
fn lock_bits(rec: &DeployRec) -> u8 {
    rec.has_lock as u8 | (rec.locked as u8) << 1 | (rec.keyed as u8) << 2
}

/// Where a bolted-on lock is drawn on a lockable, in its mesh's own frame:
/// the lock's feet on the face, and the face's outward normal. A door shows
/// its lock on both faces, so whoever stands at it sees it; a box and a
/// hearth on their fronts (+Z, the authored front, `footprint::Pose`).
/// `metal_door` picks the metal door's model over the wooden one's.
pub fn lock_mounts(arch: u8, metal_door: bool) -> ([(Vec3, Vec3); 2], usize) {
    let none = (Vec3::ZERO, Vec3::Z);
    let both = |at: Vec3, face: f32| {
        (
            [
                (Vec3::new(-face, at.y, at.z), Vec3::NEG_X),
                (Vec3::new(face, at.y, at.z), Vec3::X),
            ],
            2,
        )
    };
    match arch {
        ARCH_DOOR if metal_door => {
            let d = deploy_size(ARCH_DOOR as usize).z;
            let (y, z) = (METAL_DOOR_LOCK_Y_M, d * 0.5 - METAL_DOOR_LOCK_IN_M);
            (
                [
                    (Vec3::new(METAL_DOOR_FACE_M[0], y, z), Vec3::NEG_X),
                    (Vec3::new(METAL_DOOR_FACE_M[1], y, z), Vec3::X),
                ],
                2,
            )
        }
        ARCH_DOOR => {
            let d = deploy_size(ARCH_DOOR as usize).z;
            both(
                Vec3::new(0.0, DOOR_LOCK_Y_M, d * 0.5 - DOOR_LOCK_IN_M),
                DOOR_FACE_M,
            )
        }
        // The insert mesh is centred on its box (`insert_mesh`).
        ARCH_GARAGE_DOOR => {
            let size = deploy_size(ARCH_GARAGE_DOOR as usize);
            both(
                Vec3::new(
                    0.0,
                    DOOR_LOCK_Y_M - size.y * 0.5,
                    (BUILD_CELL_M * 0.5 - FRAME_RIM_M) - 0.35,
                ),
                sim_core::deploy::insert_thickness(ARCH_GARAGE_DOOR) * 0.5,
            )
        }
        // On one leaf, clear of its pull and between the battens.
        ARCH_DOUBLE_DOOR => {
            let size = deploy_size(ARCH_DOUBLE_DOOR as usize);
            both(
                Vec3::new(0.0, DOOR_LOCK_Y_M - size.y * 0.5, 0.32),
                size.x * 0.5 * DOUBLE_LEAF_FRAC,
            )
        }
        // The chest's front under its lid; the cupboard's front, high.
        ARCH_BOX => ([(Vec3::new(0.0, 0.36, 0.35), Vec3::Z), none], 1),
        // On the hasp's plate, below the lid.
        sim_core::deploy::ARCH_BOX_LARGE => ([(Vec3::new(0.0, 0.47, 0.414), Vec3::Z), none], 1),
        ARCH_HEARTH => ([(Vec3::new(0.0, 1.26, 0.459), Vec3::Z), none], 1),
        _ => ([none; 2], 0),
    }
}

/// Hang one drawn lock on a deployable: the keypad (with its light, green
/// open and red locked — the client knows the lock bit and never who the
/// lock remembers) or the hasp and padlock, its feet at `at`, facing `out`.
fn spawn_lock(e: &mut EntityCommands, kit: &Kit, at: Vec3, out: Vec3, keyed: bool, locked: bool) {
    let k = keyed as usize;
    let scale = LOCK_SCALE[k];
    // Its back on the face, and a millimetre proud of it so the two never
    // fight over a pixel.
    let turn = Quat::from_rotation_arc(Vec3::Z, out);
    let t = Transform::from_translation(at + out * (LOCK_BACK_M[k] * scale + 0.001))
        .with_rotation(turn)
        .with_scale(Vec3::splat(scale));
    let mut lock = e.commands_mut().spawn((
        Mesh3d(kit.lock_mesh[k].clone()),
        MeshMaterial3d(kit.lock_mat[k].clone()),
        t,
    ));
    if !keyed {
        lock.with_child((
            Mesh3d(kit.led_mesh.clone()),
            MeshMaterial3d(kit.led_mat[locked as usize].clone()),
            Transform::from_translation(LED_AT),
        ));
    }
    let lock = lock.id();
    e.add_child(lock);
}

/// A deployable's damage, drawn: the material it was spawned in (`base`)
/// and the band the wire last stated. [`deploy_hurt`] darkens and roughens
/// the base by the band, as a building piece's tier materials are.
#[derive(Component)]
pub struct DeployHurt {
    pub base: Handle<StandardMaterial>,
    pub band: u8,
    /// The band the entity's material shows, `None` while waiting on the
    /// base material to load.
    applied: Option<u8>,
}

/// [`deploy_hurt`]'s made materials, by (base material, band).
type HurtMade = HashMap<(AssetId<StandardMaterial>, u8), Handle<StandardMaterial>>;

/// Keep each deployable's material on its [`DeployHurt`] band.
///
/// A deployable's material is the one baked into its `.glb`, so the band
/// variants cannot be built with the kit: each is cloned from the loaded
/// base the first time a deployable of that look reaches that band, and
/// shared after — one material per (look, band) in use, never per entity.
pub fn deploy_hurt(
    mut q: Query<(&mut DeployHurt, &mut MeshMaterial3d<StandardMaterial>)>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut made: Local<HurtMade>,
) {
    for (mut hurt, mut mat) in &mut q {
        if hurt.applied == Some(hurt.band) {
            continue;
        }
        let band = hurt.band;
        let want = if band == 0 {
            hurt.base.clone()
        } else if let Some(h) = made.get(&(hurt.base.id(), band)) {
            h.clone()
        } else {
            let Some(base) = materials.get(&hurt.base) else {
                continue; // still loading: ask again next frame
            };
            let k = damage_mix(band);
            let mut m = base.clone();
            let g = 1.0 + (DMG_DARKEST - 1.0) * k;
            let c = m.base_color.to_linear();
            m.base_color = Color::linear_rgba(c.red * g, c.green * g, c.blue * g, c.alpha);
            m.perceptual_roughness = (m.perceptual_roughness + DMG_ROUGHEN * k).min(1.0);
            let h = materials.add(m);
            made.insert((hurt.base.id(), band), h.clone());
            h
        };
        mat.0 = want;
        hurt.applied = Some(band);
    }
}

/// Archetypes that burn, as opposed to archetypes that merely convert.
///
/// **Narrower than [`is_converter`] on purpose**: that predicate covers the
/// recycler, which `oven::toggle` switches through the same verb and which
/// therefore appears in `ClientCore::ovens()` exactly as a campfire does. A
/// recycler is a machine with a motor in it and putting a warm flickering
/// light inside one would be this module inferring *fire* from *running*.
pub fn burns(arch: u8) -> bool {
    matches!(arch, ARCH_FIRE | ARCH_FURNACE)
}

/// The light a lit fire casts. Hung on every burnable deployable at spawn and
/// left at zero intensity until the sim says that address is alight.
///
/// **There was no dynamic light of any kind in this client.** `PointLight`,
/// `SpotLight` and a non-black `emissive` all returned zero across
/// `crates/client/src` — one directional sun, one hemisphere fill baked into a
/// cubemap, and nothing else. So a lit campfire cooked meat, made a crackling
/// sound and did not put one photon on the ground beside it, and night was ten
/// minutes in eighty of a uniform 60-lux `AmbientLight` (`rig::NIGHT_AMBIENT_
/// LUX`) that `fill.rs`'s own header proves is direction-free.
///
/// **It needs no wire change, which is why it is a small slice rather than a
/// `PROTO_VER` bump.** `DeployRec` carries no burning bit — but it does not
/// have to: `EV_OVEN` announces lit/unlit per address, `ClientCore` keeps the
/// set in `LitOvens`, and `verbs.rs` already reads it to decide what the
/// crosshair says. This reads the same set.
///
/// Shadows are OFF. A shadow-casting point light is six faces of re-rasterised
/// geometry per fire, `rig.rs` already spends four cascades on the sun, and a
/// base with six lit furnaces would multiply that for a light whose whole job
/// is a warm pool on the floor.
///
/// **It carries its own address rather than reading its parent's.** The light
/// is a child of the deployable so it inherits the pose, and the alternative —
/// a `ChildOf` hop into a second query — needs an address component on the
/// deployable that nothing else wants. Three fields on the marker is the whole
/// of it, and the fire's address never changes: a deployable that moves is a
/// deployable that was despawned and respawned.
#[derive(Component)]
pub struct FireLight {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    /// The fire's body slot — two fires can share a cell (free placement).
    pub loc: u8,
    /// A furnace rather than an open fire: it roars in its box where a
    /// campfire crackles (`audio::fires`, `audio::bed`).
    pub furnace: bool,
}

/// Fire colour. Not authored: `DEPLOY`'s own fire-pit row already carries
/// `Color::srgb(0.816, 0.439, 0.188)` as the greybox tint that stood in for the
/// mesh, which is a measured ember orange this file has been carrying since
/// before there was a model. Reused rather than re-picked so the light and the
/// thing it comes out of cannot drift.
///
/// **`pub` since torch light v0**, and for exactly the sentence above: a
/// held torch and a fire pit burn the same thing, so
/// `render::viewmodel::spawn_item` reads this rather than declaring a
/// second ember orange that would drift from it. It is the only flame
/// colour in the client and `tests/hand_light.rs` holds it to that.
///
/// **It survived a cross-check it was never picked against**, which is
/// worth writing down because it was luck rather than method. A sooting
/// diffusion flame — candle, match, pitch torch, wood fire — runs
/// 1 700–1 900 K, and the Planckian locus at 1 800 K is roughly linear
/// sRGB (1.00, 0.42, 0.10). These sRGB-encoded channels are linear
/// (1.00, 0.34, 0.06): the same hue, a little deeper, so the tint a
/// greybox row happened to carry lands inside the physical band rather
/// than beside it.
pub const FIRE_COLOR: Color = Color::srgb(1.0, 0.62, 0.28);

/// How far the pool of light reaches, metres. **(knob)**
///
/// A campfire is not a floodlight: past a few metres its contribution is under
/// the night ambient and all the range buys is more fragments touched. Six
/// metres covers the cell it stands in and the bodies around it.
const FIRE_RANGE_M: f32 = 6.0;

/// Lumens when lit. **(knob)** Bevy's `PointLight` is in lumens and its own
/// docs put a lightbulb near 1,000; a campfire is dimmer and warmer, and this
/// has to sit far enough under `rig::lux::DIRECT_SUNLIGHT` that a fire in
/// daylight is not a second sun. Registered in `DECISIONS.md` §open.
const FIRE_LUMENS: f32 = 900.0;

/// How far above the deployable's own origin the flame sits, metres. The
/// origin is the model's foot ([`model_drop`]) — the centre of the box for a
/// cuboid — so a light at zero would be in the ash rather than above it.
const FIRE_LIGHT_LIFT_M: f32 = 0.35;

/// Drive every fire light off the lit set the sim announces.
///
/// Reads the whole mirror rather than the change slice, for the reason
/// `structures.rs` states at the top of this file: a resync restates the world
/// and a renderer driven off deltas has to reproduce that state machine or
/// leave a fire burning that the server put out. Reading the set makes the
/// desync impossible by construction, and the set is capped (`MAX_BOXES`).
///
/// No per-frame allocation: the address rides the marker and `LitOvens::is_lit`
/// is a linear scan of a bounded array.
pub fn fire_lights(
    net: NonSend<super::Net>,
    gain: Res<super::rig::FlameGain>,
    q: Query<(&FireLight, &mut PointLight)>,
) {
    if q.is_empty() {
        return;
    }
    // The session is read through a predicate so the sweep below is testable
    // without a socket — `props::harvest` / `apply_fell` is the same split for
    // the same reason, and `LitOvens` is the authority exactly as
    // `HarvestedSet` is there.
    let ovens = net.session.core.ovens();
    apply_fire_lights(
        q,
        &|cx, cz, level, loc| ovens.is_lit(cx, cz, level, loc),
        gain.0,
    );
}

/// [`fire_lights`] with the lit set as a predicate and the night eye's gain
/// (`rig::flame_gain`) as a number. The half a gate can drive.
pub fn apply_fire_lights(
    mut q: Query<(&FireLight, &mut PointLight)>,
    lit: &dyn Fn(u16, u16, u8, u8) -> bool,
    gain: f32,
) {
    for (fire, mut light) in q.iter_mut() {
        let want = if lit(fire.cx, fire.cz, fire.level, fire.loc) {
            FIRE_LUMENS * gain
        } else {
            0.0
        };
        // Assign only on a change: `PointLight` is `Changed`-tracked and the
        // render world re-extracts what moved, so writing the same lumens every
        // frame would re-upload every fire on the shard forever.
        if light.intensity != want {
            light.intensity = want;
        }
    }
}

/// A ceiling light's lamp (`sim_core::power`): [`FireLight`]'s shape and its
/// lit set, a light of its own so nothing that listens for fires (the
/// crackle, the roar) hears a lamp.
#[derive(Component)]
pub struct LampLight {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
}

/// A lamp's warm white, a bulb's 3,000 K. **(knob)**
const LAMP_COLOR: Color = Color::srgb(1.0, 0.86, 0.66);
/// How far its pool reaches, metres: a room. **(knob)**
const LAMP_RANGE_M: f32 = 9.0;
/// Lumens when lit: a household bulb's. **(knob)**
const LAMP_LUMENS: f32 = 1_200.0;
/// How far over the part's origin the bulb sits, metres.
const LAMP_LIFT_M: f32 = 0.1;

/// Drive every lamp off the lit set, [`fire_lights`]' way.
pub fn lamp_lights(net: NonSend<super::Net>, mut q: Query<(&LampLight, &mut PointLight)>) {
    if q.is_empty() {
        return;
    }
    let ovens = net.session.core.ovens();
    for (lamp, mut light) in q.iter_mut() {
        let want = if ovens.is_lit(lamp.cx, lamp.cz, lamp.level, lamp.loc) {
            LAMP_LUMENS
        } else {
            0.0
        };
        if light.intensity != want {
            light.intensity = want;
        }
    }
}

/// Lumens a lit fire delivers — read by the gate so the number is not written
/// twice.
pub fn fire_lumens() -> f32 {
    FIRE_LUMENS
}

/// Which archetypes a player can open. Stated here because it is a property
/// of the archetype table, not of the key that opens one.
pub fn is_container(arch: u8) -> bool {
    sim_core::deploy::is_chest(arch) || arch == ARCH_BAG
}

/// Which archetypes convert what is inside them — the ovens, the recycler,
/// and the farm's two tanks (a planter waters its bed, a water catcher
/// fills a skin).
/// `sim_core::oven::OvenState::arch_converts` is the sim's answer and this
/// is the client's read of the same fact; both are the archetype table, so
/// neither invents anything.
pub fn is_converter(arch: u8) -> bool {
    matches!(
        arch,
        ARCH_FIRE
            | ARCH_FURNACE
            | ARCH_RECYCLER
            | sim_core::deploy::ARCH_PLANTER
            | sim_core::deploy::ARCH_CATCHER
    )
}

/// Which archetypes are craft stations — the proximity tokens `craft.rs`
/// gates recipes on.
pub fn is_station(arch: u8) -> bool {
    matches!(
        arch,
        ARCH_WORKBENCH | ARCH_WORKBENCH2 | ARCH_WORKBENCH3 | ARCH_FURNACE | ARCH_FIRE | ARCH_HEARTH
    )
}

/// Which archetypes are checked by PROXIMITY rather than opened — the
/// craft stations above plus the research table, which gates no recipe and
/// so is deliberately not one of them (`craft::enqueue` reads `is_station`'s
/// set and would silently start accepting a table as a workbench).
pub fn is_proximity(arch: u8) -> bool {
    is_station(arch) || arch == ARCH_RESEARCH
}

/// A convex face, authored counterclockwise from outside. UVs remain metres;
/// vertical faces keep their grain upright like box_into.
fn polygon_face(b: &mut Buffers, points: &[Vec3]) {
    if points.len() < 3 {
        return;
    }
    let cross = (points[1] - points[0]).cross(points[2] - points[0]);
    if cross.length_squared() < 1e-12 {
        return;
    }
    let normal = cross.normalize();
    let u = if normal.y.abs() > 0.5 {
        (points[1] - points[0]).normalize()
    } else {
        Vec3::Y.cross(normal).normalize()
    };
    let v = normal.cross(u);
    let base = b.0.len() as u32;
    for p in points {
        b.0.push(p.to_array());
        b.1.push(normal.to_array());
        let tint = face_tint(normal, p.y, 0.0, LEVEL_H_M);
        b.2.push([tint, tint, tint, 1.0]);
        b.3.push([p.dot(u) * PIECE_UV_PER_M, p.dot(v) * PIECE_UV_PER_M]);
    }
    for i in 1..points.len() - 1 {
        b.4.extend([base, base + i as u32, base + i as u32 + 1]);
    }
}
fn patch_slab(
    b: &mut Buffers,
    footprint: &[Vec2],
    top: impl Fn(Vec2) -> f32,
    bottom: impl Fn(Vec2) -> f32,
    at: Vec3,
) {
    let half = BUILD_CELL_M * 0.5;
    let vertices = |height: &dyn Fn(Vec2) -> f32| {
        footprint
            .iter()
            .map(|&p| at + Vec3::new(p.x - half, height(p), p.y - half))
            .collect::<Vec<_>>()
    };
    let upper = vertices(&top);
    let mut lower = vertices(&bottom);
    polygon_face(b, &upper);
    for i in 0..upper.len() {
        let j = (i + 1) % upper.len();
        polygon_face(b, &[upper[j], upper[i], lower[i], lower[j]]);
    }
    lower.reverse();
    polygon_face(b, &lower);
}
fn clipped_patch(x0: f32, z0: f32, x1: f32, z1: f32, triangle: bool) -> Vec<Vec2> {
    let rectangle = [
        Vec2::new(x0, z0),
        Vec2::new(x0, z1),
        Vec2::new(x1, z1),
        Vec2::new(x1, z0),
    ];
    if !triangle {
        return rectangle.to_vec();
    }
    // The equilateral body's three sides, each as the inward distance a
    // point keeps from it — `sim_core::circulation::surface`'s own test.
    const H3: f32 = 0.866_025_4;
    let sides: [fn(Vec2) -> f32; 3] = [
        |p| p.y,
        |p| H3 * (BUILD_CELL_M - p.x) - 0.5 * p.y,
        |p| H3 * p.x - 0.5 * p.y,
    ];
    let mut out = rectangle.to_vec();
    for d in sides {
        let poly = std::mem::take(&mut out);
        for i in 0..poly.len() {
            let a = poly[i];
            let c = poly[(i + 1) % poly.len()];
            let (da, dc) = (d(a), d(c));
            if da >= 0.0 {
                out.push(a);
            }
            if (da > 0.0 && dc < 0.0) || (da < 0.0 && dc > 0.0) {
                out.push(a + (c - a) * (da / (da - dc)));
            }
        }
    }
    out
}
fn circulation_into(b: &mut Buffers, shape: u8, at: Vec3) {
    let (patches, n) = sim_core::circulation::patches(shape);
    // A triangle's flight is drawn about the triangle's centroid, as its
    // body is ([`posed_transform`]).
    let at = if shape == sim_core::build::SHAPE_STAIRS_TRI_SPIRAL {
        at + TRI_CENTRE
    } else {
        at
    };
    for patch in &patches[..n] {
        let dx = patch.x1 - patch.x0;
        let dz = patch.z1 - patch.z0;
        let rise = (dx * patch.sx + dz * patch.sz).abs();
        let smooth = shape == sim_core::build::SHAPE_RAMP || rise == 0.0;
        let steps = if smooth {
            1
        } else {
            (rise / LEVEL_H_M * STAIR_RISERS as f32).ceil() as usize
        };
        // Endpoint treads meet the landing exactly, as the original flight
        // does. Interior treads centre on the smooth walk surface.
        for step in 0..if smooth { 1 } else { steps + 1 } {
            let t0 = if smooth {
                0.0
            } else {
                ((step as f32 - 0.5) / steps as f32).max(0.0)
            };
            let t1 = if smooth {
                1.0
            } else {
                ((step as f32 + 0.5) / steps as f32).min(1.0)
            };
            let (x0, x1) = if patch.sx != 0.0 {
                (patch.x0 + dx * t0, patch.x0 + dx * t1)
            } else {
                (patch.x0, patch.x1)
            };
            let (z0, z1) = if patch.sz != 0.0 {
                (patch.z0 + dz * t0, patch.z0 + dz * t1)
            } else {
                (patch.z0, patch.z1)
            };
            let footprint = clipped_patch(
                x0,
                z0,
                x1,
                z1,
                shape == sim_core::build::SHAPE_STAIRS_TRI_SPIRAL,
            );
            if footprint.len() < 3 {
                continue;
            }
            let t = step as f32 / steps as f32;
            let tread = patch.height(
                if patch.sx != 0.0 {
                    patch.x0 + dx * t
                } else {
                    (x0 + x1) * 0.5
                },
                if patch.sz != 0.0 {
                    patch.z0 + dz * t
                } else {
                    (z0 + z1) * 0.5
                },
            );
            patch_slab(
                b,
                &footprint,
                |p| {
                    if smooth {
                        patch.height(p.x, p.y)
                    } else {
                        tread
                    }
                },
                |p| {
                    if shape == sim_core::build::SHAPE_FOUNDATION_STEPS {
                        -SKIRT_MAX_M
                    } else {
                        patch.height(p.x, p.y) - SLAB_T
                    }
                },
                at,
            );
        }
    }
}
/// The equilateral body's corners in its own frame — the first side along
/// +x from the origin, the apex toward +z — as the patch helpers take them.
fn tri_corners() -> [Vec2; 3] {
    let h = BUILD_CELL_M * 0.5;
    [
        Vec2::ZERO,
        Vec2::new(h, h * 3f32.sqrt()),
        Vec2::new(BUILD_CELL_M, 0.0),
    ]
}

/// What carries [`patch_slab`]'s cell-centred output to a triangle's
/// centroid: the centroid stands an apothem off the first side, not half a
/// cell.
const TRI_CENTRE: Vec3 = Vec3::new(
    0.0,
    0.0,
    BUILD_CELL_M * 0.5 - BUILD_CELL_M * 0.5 / 1.732_050_8,
);

fn tri_frame_into(b: &mut Buffers, at: Vec3) {
    // The rim: each side's rail [`FRAME_RIM_M`] deep, the inner triangle the
    // outer drawn in about the centroid by the rim over the apothem.
    let r = FRAME_RIM_M;
    let outer = tri_corners();
    let c = (outer[0] + outer[1] + outer[2]) / 3.0;
    let apothem = BUILD_CELL_M * 0.5 / 3f32.sqrt();
    let inner = outer.map(|p| c + (p - c) * (1.0 - r / apothem));
    for i in 0..3 {
        let j = (i + 1) % 3;
        patch_slab(
            b,
            &[outer[i], outer[j], inner[j], inner[i]],
            |_| 0.0,
            |_| -SLAB_T,
            at + TRI_CENTRE,
        );
    }
}
#[path = "piece_dress.rs"]
pub mod dress;

#[cfg(test)]
#[path = "loot_tests.rs"]
mod loot_tests;
