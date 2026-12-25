//! Scatter: what stands on the ground. Placement is `sim_core::terrain::
//! scatter` — the same cell draw the server resolves and the browser drew —
//! so this file owns only meshes and materials.
//!
//! **Silhouette before surface** (`ART.md` rule 6). A pine in the references
//! is tall, thin and ragged-edged, and a smooth cone is wrong at any texture
//! budget.
//!
//! **The pine is generated now — `tree::conifer`, not the whorl builder
//! below.** That file carries the argument; the short version is the one
//! `web/src/props.js` reached after three passes of stacking cones: a
//! conifer's canopy is made of alpha cards and an opaque hull cannot get there
//! from any amount of geometry. `pine_mesh` stays because a billboard bake
//! still wants a cheap opaque silhouette to render from — but it is **no
//! longer the far LOD's starting point**, which it was until 2026-08-20:
//! `tree::impostor_of` lathes that hull out of the generated tree's own
//! vertices instead, per variant and per species, so it cannot drift from the
//! tree it replaces and a broadleaf does not wear a conifer's cone. (This used
//! to add that `ci/pine_shape.mjs` "still scores the browser's copy of it" —
//! the gate and the copy both went with the browser client, so nothing scores
//! that silhouette now; `crates/client/tests/tree.rs` is the shape that
//! survived, and it measures the hull rather than the cone.)
//!
//! The per-instance colour tint is **two-thirds carried across** (2026-08-25).
//! The browser had it truly per instance because it drew through an
//! `InstancedMesh` with a colour attribute; here a shared material is what
//! makes a forest one draw call, so what shipped is a POOL of value-tinted
//! copies picked by cell key ([`TINT_POOL`]) — four batches where there was
//! one, `POOL × variants` appearances where there were `variants`. Two
//! boulders can still draw alike; they no longer always do. The remaining
//! third is real per-instance data and wants the custom material `RENDER.md`
//! already lists.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, MeshTag, PrimitiveTopology};
use bevy::platform::collections::HashMap;
use bevy::prelude::*;
use sim_core::gather::cell_key;
use sim_core::terrain::{self, Occupant};

use super::fresnel;
use super::plants::{self, PLANT_POOL};
use super::terrain_mesh::{CHUNK_M, NEAR_RADIUS};
use super::tree;
use super::{Eye, Net, WorldId};

/// Trunk height, metres. NOT the tree's height: the top whorl tapers to a
/// point and the trunk does not, so a trunk run to full height leaves a bare
/// spike above the canopy on every tree in the forest.
pub const PINE_TRUNK_H: f32 = 5.7;
/// Overall height — the conifer's apex, and `SPECIES[0].height_m`.
///
/// **14 m since forest scale v0 (2026-09-14), from 6.6.** The reference's
/// pines stand eight to ten player heights; ours stood 3.7, and the operator's
/// frame read them as small before anything else. The crown ceiling did not
/// move with it — `PINE_MAX_R` now equals `TREE_MAX_R`, which is what the sim's
/// spawn clearance is derived from, so no sim number moved — and the trunk is
/// held to the sim's cylinder by `tests/tree.rs`. `examples/tree_sweep.rs` is
/// the bench the limb length and trunk radius were swept on, over the three
/// shipped seeds and twelve more. `PINE_TRUNK_H` above is the whorl builder's
/// alone; the sim blocks a tree to the broadleaf's 11 m apex
/// (`OCCUPANT_TOP_M[Tree]`, held to the shortest drawn tree by
/// `tests/tree.rs`), so the pine's top 3 m are drawn and not blocked.
///
/// **42 m since 2026-10-13, from 14** (operator: *"our trees need to be like
/// triple the height"*). Rust's pines tower over a player; ours read as
/// shrubs from any height. The crown widened with it but not threefold — a
/// real pine is a spire — on the same slim trunk, the sim's cylinder.
pub const PINE_H: f32 = 42.0;
/// How far a whorl vertex may be pulled IN toward its axis, as a fraction of
/// that whorl's radius. It only ever pulls in, never out, which is what keeps
/// the canopy inside `PINE_MAX_R`.
pub const PINE_RAGGED: f32 = 0.34;
/// How far a whorl's rim may hang BELOW its own base plane, metres. Without
/// it every whorl ends in a level disc and five level discs stacked up a
/// trunk are five horizontal lines.
pub const PINE_DROOP: f32 = 0.18;
/// The radius no part of a pine may exceed, metres — a CEILING, not what it
/// draws. `world.rs` derives `SPAWN_CLEAR_M` from `tree::TREE_MAX_R`, the
/// wider of the two species' ceilings, so a canopy that grew past it would
/// invalidate a spoken sim number from the renderer. **Equal to the
/// broadleaf's since forest scale v0**: a 14 m pine at the old 1.7 m would be
/// a pole, and lifting this to the island-wide ceiling moves nothing in the
/// sim because the broadleaf already held `TREE_MAX_R` at 2.9.
///
/// **5.0 since the 42 m tree** (2026-10-13). What a fresh spawn can touch is
/// the trunk — the lowest limbs are 8 m up — so the sim's spawn clearance is
/// held against the reach below head height now (`tests/tree.rs`).
pub const PINE_MAX_R: f32 = 6.2;
/// Odd on purpose: an even count puts a vertex diametrically opposite every
/// other one, so the ragged pull reads as a squashed circle, not a whorl.
const PINE_SEGMENTS: usize = 9;
/// How far a canopy vertex's normal is blended from its own facet toward the
/// canopy volume. Nine segments means nine enormous flat plates each catching
/// the sun as one value, which is the whole visual signature of an asset-pack
/// tree — and it is a shading problem, not an outline one.
pub const PINE_NORMAL_BLEND: f32 = 0.7;

/// `(base y, base radius, height, hash seed)` — where a conifer's silhouette
/// actually comes from. Seeds are distinct from the mixer's own constants:
/// seeding a hash with one of the multipliers inside it correlates a whorl
/// with the one below it, and a correlated whorl is a vertical flute.
const PINE_WHORLS: [(f32, f32, f32, u32); 5] = [
    (1.55, 1.38, 2.15, 0x51ed_270b),
    (2.40, 1.19, 2.00, 0x2545_f491),
    (3.20, 0.99, 1.90, 0x1b87_3593),
    (4.00, 0.77, 1.75, 0x7feb_352d),
    (4.80, 0.55, 1.80, 0x846c_a68b),
];

/// `ART.md` §5's "two greens minimum": a dark lower green the bottom two
/// whorls wear and a lit upper green the top three do, plus the trunk. Each
/// band ramps over the span of the whorls that wear it rather than over each
/// whorl's own height, so the gradient is continuous across a boundary
/// instead of resetting five times up the tree.
const BAND_TRUNK: (u32, u32, f32, f32) = (0x503b2b, 0x70583f, 0.0, 1.9);
const BAND_SKIRT: (u32, u32, f32, f32) = (0x204825, 0x3c783d, 1.55, 4.4);
const BAND_CROWN: (u32, u32, f32, f32) = (0x2c5c2c, 0x4d8845, 3.2, PINE_H);
/// Which band each whorl wears — the low two dark, the top three lit.
const PINE_WHORL_BANDS: [u8; 5] = [1, 1, 2, 2, 2];

/// How many pine meshes the pool holds. Variation without breaking the forest
/// into one draw call per tree: the rag hash is seeded per entry, so no two
/// adjacent trees share an outline as well as a yaw and a scale.
///
/// Unused while the near ring is generated; see `pine_mesh`.
///
/// **Deliberately NOT named `PINE_VARIANTS`**, which is a registered knob
/// (`DECISIONS.md` §open) pinned to `web/src/props.js` at 1. `ci/
/// knob_registry.mjs` went red on the collision the first time this compiled,
/// and it was right to: the browser's number is how many distinct pine
/// GEOMETRIES that renderer authors, this is how many baked meshes a shared-
/// material pool holds, and one registry name cannot mean two things.
#[allow(dead_code, reason = "pairs with pine_mesh, the far-LOD silhouette")]
const PINE_MESH_POOL: usize = 4;

/// A tree card's material per tint (`far_trees`).
pub type CardMaterials = [Handle<super::far_trees::TreeCardMaterial>; TINT_POOL];

/// The ring cards a tree's far part draws: per variant its mesh and its
/// bounds (`far_trees::ring_aabb`), and the materials per tint.
#[derive(Clone)]
pub struct RingCards {
    pub meshes: Vec<Handle<Mesh>>,
    pub bounds: Vec<bevy::camera::primitives::Aabb>,
    pub materials: CardMaterials,
}

impl RingCards {
    /// One variant's mesh and bounds, worn together: the mesh's own box is a
    /// line (its corners sit on the axis until the vertex stage spreads
    /// them), so a card left to Bevy's box blinks out at the frame's edge.
    pub fn card(&self, variant: usize) -> impl Bundle {
        let v = variant % self.meshes.len();
        (
            Mesh3d(self.meshes[v].clone()),
            self.bounds[v],
            bevy::camera::visibility::NoAutoAabb,
        )
    }
}

/// A rock or ore model's material, its desert twin, the tint between them,
/// and whether the twin is filled yet (`PropAssets::fill_twins`).
type DesertTwin = (
    Handle<StandardMaterial>,
    Handle<StandardMaterial>,
    [f32; 3],
    bool,
);

/// Prop meshes and materials, built once and shared so a forest is instances
/// rather than draw calls (`DESIGN.md` §9).
#[derive(Resource)]
pub struct PropAssets {
    /// A conifer's BARK half — trunk and limbs. Named `pines` still because
    /// it is the handle the fell swap and its gate already reach for.
    pines: Vec<Handle<Mesh>>,
    /// …and its needle half, index for index with `pines`. Two meshes and not
    /// one because bark is opaque and needles are alpha-masked, and one
    /// `StandardMaterial` has one `alpha_mode`. The browser reached the same
    /// split for the same reason and also pays two draw calls a variant.
    needles: Vec<Handle<Mesh>>,
    /// The far LOD, index for index with `pines` — one opaque hull lathed
    /// through each variant's own vertices (`tree::impostor_of`). Past
    /// `tree::TREE_LOD_SWAP_M` this ONE mesh stands in for both halves above,
    /// which is the "hierarchical" in HLOD: two draws of ~6 k triangles
    /// become one of ~105, in the depth prepass, the normal prepass, the main
    /// pass and all four shadow cascades alike.
    impostors: Vec<Handle<Mesh>>,
    /// The far part as a turning card (`far_trees`), per variant, and its
    /// material per tint. `None` in the headless tier, where the lathed hull
    /// above stands in.
    pub cards: Option<RingCards>,
    blob: Handle<Mesh>,
    boulder: Handle<Mesh>,
    /// A felled pine's stump and what it wears: [`STUMP_GLB`]'s, or the
    /// six-sided taper in the trunk's photo where that did not load.
    stump: Handle<Mesh>,
    stump_material: Handle<StandardMaterial>,
    barrel: Handle<Mesh>,
    crate_box: Handle<Mesh>,
    cache_box: Handle<Mesh>,
    /// The roadside junk (Rust's roadside spawns): the sign, the food box,
    /// the wrecked car and the tyre stack. The oil barrel is `barrel` in red.
    road_sign: Handle<Mesh>,
    food_box: Handle<Mesh>,
    vault: Handle<Mesh>,
    /// What a vault's block wears for the frame before `vault::fit`.
    vault_stone: Handle<StandardMaterial>,
    car_wreck: Handle<Mesh>,
    tire_stack: Handle<Mesh>,
    /// The ground pickups' massing (`Occupant::StonePile` …), where their
    /// held models ([`PICKUP_GLB`]) did not load: one small blob for the
    /// stone and ore lumps (their ore materials tell them apart), a stack of
    /// logs, and a cluster of mushrooms.
    pile: Handle<Mesh>,
    wood_pile: Handle<Mesh>,
    mushrooms: Handle<Mesh>,
    /// Untextured, white: the sign and the car carry their own albedo in
    /// their vertices (`boxes_mesh_with(.., linear, ..)`).
    painted: Handle<StandardMaterial>,
    oil_red: Handle<StandardMaterial>,
    rubber: Handle<StandardMaterial>,
    shelter: Handle<Mesh>,
    canopy: Handle<Mesh>,
    /// The two authored sites' materials. They are fields rather than a reach
    /// into `stone`/`wood` because a generated model carries its OWN PBR set:
    /// a row that overrides the mesh must override the material with it, or
    /// the model draws wearing the massing's tiled photograph and its own
    /// baked albedo is thrown away. Fall back to `stone`/`wood` exactly where
    /// the mesh falls back to the massing.
    shelter_mat: Handle<StandardMaterial>,
    canopy_mat: Handle<StandardMaterial>,
    /// The boulder's variants, in yaw order, or EMPTY for the one generated
    /// blob. A pool because the alternative shipped for the life of the
    /// native client: 1,054 copies of one mesh on the default seed.
    rocks: Vec<(Handle<Mesh>, Handle<StandardMaterial>)>,
    /// Stone, metal, sulfur — one apiece, `None` for the shared blob. The
    /// three used to be one mesh and three materials, so two of them had no
    /// silhouette.
    node_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 3],
    /// Barrel, supply crate, cache box — one apiece, `None` for the massing.
    small_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 3],
    /// The keycard crates' own models, where they loaded ([`TIER_CRATE_GLB`]).
    tier_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 3],
    /// The roadside junk's models, row for row with [`ROADSIDE_GLB`].
    roadside_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 5],
    /// The ground pickups' models, row for row with [`PICKUP_GLB`].
    pickup_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 5],
    /// The saguaro and the ball cactus, row for row with [`CACTUS_GLB`].
    cactus_models: [Option<(Handle<Mesh>, Handle<StandardMaterial>)>; 2],
    /// The ziggurat's green, blue and elite crates: the supply crate's shape
    /// in painted steel, so a tier reads at a glance.
    tier_crates: [Handle<StandardMaterial>; 3],
    foliage: [Handle<StandardMaterial>; TINT_POOL],
    /// The plants (`plants.rs`), each a pool indexed by yaw like the
    /// conifers. A shrub's leaves and wood run short then tall
    /// ([`tall_bush`]); a berry bush's fruit runs red then blue
    /// ([`red_berries`]).
    shrub_leaves: Vec<Handle<Mesh>>,
    shrub_wood: Vec<Handle<Mesh>>,
    berry_leaves: Vec<Handle<Mesh>>,
    berry_wood: Vec<Handle<Mesh>>,
    berry_fruit: Vec<Handle<Mesh>>,
    hemp_leaves: Vec<Handle<Mesh>>,
    hemp_stalk: Vec<Handle<Mesh>>,
    /// The wild crops by the lakes (`Occupant::WildCorn`, `WildPumpkin`):
    /// farming v2's own procedural looks (`render::crops`) at the ripe
    /// stage's size, a pool each like hemp's. Their fruit — corn's two ears,
    /// the vine's two pumpkins — is one mesh apiece, hidden while the plant
    /// grows back ([`Grow::fruit`]).
    corn_stalk: Vec<Handle<Mesh>>,
    corn_leaves: Vec<Handle<Mesh>>,
    corn_ears: Handle<Mesh>,
    pumpkin_vine: Vec<Handle<Mesh>>,
    pumpkin_leaves: Vec<Handle<Mesh>>,
    pumpkin_fruit: Handle<Mesh>,
    /// What a shrub cell grows besides the leafy shrub (`plants::Scenery`),
    /// a pool each, indexed by yaw like the rest. A clump of wildflowers'
    /// stems and heads run `PLANT_POOL` to a palette.
    fern_leaves: Vec<Handle<Mesh>>,
    fern_wood: Vec<Handle<Mesh>>,
    juniper_leaves: Vec<Handle<Mesh>>,
    juniper_wood: Vec<Handle<Mesh>>,
    dead_wood: Vec<Handle<Mesh>>,
    cycad_leaves: Vec<Handle<Mesh>>,
    cycad_wood: Vec<Handle<Mesh>>,
    /// The desert's saguaros (`plants::cactus`), a pool like the scrub's.
    cactus: Vec<Handle<Mesh>>,
    /// Each rock and ore model's desert twin ([`DesertTwin`]), filled once
    /// the model has loaded.
    desert_rock: Vec<DesertTwin>,
    flower_heads: Vec<Handle<Mesh>>,
    flower_base: Vec<Handle<Mesh>>,
    /// The shrub's and the berry bush's leaf material: alpha-MASKED, wearing
    /// the leaf atlas. Separate from `foliage` for the reason `needle` is
    /// separate from `bark` — one `StandardMaterial` has one `alpha_mode`.
    bush_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// Hemp's leaf material: the same masked shape, wearing the drawn hemp
    /// leaf (`plants::hemp_leaf_image`).
    hemp_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// Corn's strap leaves: solid geometry, their colour in their vertices,
    /// on hemp's stem bend.
    corn_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// A pumpkin vine's leaves: the masked card wearing the drawn pumpkin
    /// leaf (`plants::pumpkin_leaf_image`).
    pumpkin_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// Corn's ears, golden, and a pumpkin's skin (its colour in its
    /// vertices, with a waxy sheen).
    corn_ear: Handle<StandardMaterial>,
    pumpkin_skin: Handle<StandardMaterial>,
    /// A shrub's or a berry bush's twigs, untextured, their colour in their
    /// vertices.
    plant_wood: Handle<StandardMaterial>,
    /// Hemp's stalk: the same surface, its own handle so it sways on hemp's
    /// bend with hemp's leaves (`foliage::Kind::HempStem`).
    hemp_wood: Handle<StandardMaterial>,
    /// The berries': the same, with the gloss that makes them read as fruit.
    berry: Handle<StandardMaterial>,
    /// A fern clump's fronds: the clutter ferns' photographed atlas
    /// (`clutter::FERN_ATLAS`), alpha-masked like the bush's leaves.
    fern_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// A low pine's sprays: the conifers' needle card, on its own handle so
    /// it sways as a ground-rooted plant and not as a tree's crown.
    juniper_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// A sago palm's fronds: the drawn frond card (`plants::frond_image`).
    cycad_leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// A palm's crown: the same card, on its own handle so it sways as a
    /// tree's crown and not as a ground-rooted plant.
    palm_frond: [Handle<StandardMaterial>; TINT_POOL],
    /// A palm's trunk: the drawn diamond bark (`tree::palm_bark_images`).
    palm_bark: [Handle<StandardMaterial>; TINT_POOL],
    /// Wildflower stems and petals, their colour in their vertices.
    flower: Handle<StandardMaterial>,
    /// The needle card's material: alpha-MASKED, not blended. A canopy is
    /// hundreds of overlapping cards, and blending them would need a per-card
    /// depth sort that changes with the camera — masked cards write depth and
    /// sort themselves. `AlphaMode::Mask` also keeps them in the opaque pass,
    /// so they cast the shadows a forest floor is made of.
    needle: [Handle<StandardMaterial>; TINT_POOL],
    /// The broadleaf's canopy material: the same alpha-masked shape as
    /// `needle`, wearing `tree::leaf_image` instead of the sprig. Separate
    /// for the reason `bush_leaf` is separate from `foliage` — one
    /// `StandardMaterial` has one map — and because a species is a card as
    /// much as a silhouette (forest scale v0, 2026-09-14).
    leaf: [Handle<StandardMaterial>; TINT_POOL],
    /// The conifer trunk's bark. Separate from `foliage`, which the bark half
    /// used to wear for want of anything better — an untextured white surface
    /// whose only colour was the mesh's own trunk band.
    bark: [Handle<StandardMaterial>; TINT_POOL],
    /// The broadleaf trunk's bark: a birch photograph (`textures::PropMaps`).
    birch: [Handle<StandardMaterial>; TINT_POOL],
    /// A tree in the Verdigris: the pine's bark, burnt (`spawn_slot`'s snag).
    charred: [Handle<StandardMaterial>; TINT_POOL],
    rock: [Handle<StandardMaterial>; TINT_POOL],
    ore_stone: Handle<StandardMaterial>,
    ore_metal: Handle<StandardMaterial>,
    ore_sulfur: Handle<StandardMaterial>,
    wood: Handle<StandardMaterial>,
    metal: Handle<StandardMaterial>,
    /// Coursed field stone, for the two AUTHORED structures. Distinct from
    /// `rock`, which is a natural granite face — see `assets()`.
    stone: Handle<StandardMaterial>,
}

/// A scatter slot the sim can retire under us — a gatherable node, keyed by
/// the same `gather::cell_key` the server and `ClientCore` use.
///
/// **Re-tested every frame rather than driven off `slot_changes()`, and that
/// is deliberate.** `ClientCore::on_stream` resets its change feed at the top
/// of every call, and `Session::pump` drains every queued message in a loop
/// before the renderer looks — so a frame that received two event messages
/// would see only the second one's changes and silently keep drawing a tree
/// the server felled. `HarvestedSet::contains` is authoritative at any moment,
/// costs a scan of a set that is nearly always tiny, and cannot miss an edge.
#[derive(Component)]
pub struct Fellable {
    pub key: u32,
    /// The mesh variant this slot spawned with.
    ///
    /// **Stored rather than re-derived, because re-deriving it got it wrong.**
    /// `spawn_slot` picks the pine from the slot's yaw and the first cut of
    /// the un-fell branch picked it from the key — so a tree that respawned
    /// came back as a DIFFERENT tree. The test written alongside it did not
    /// catch that, because the test spawned by the same wrong rule the buggy
    /// branch used.
    pub variant: usize,
    /// The y this slot was spawned at, so both swaps set an ABSOLUTE height.
    ///
    /// The first cut accumulated (`y += lift`, `y -= lift`), which is correct
    /// only while every transition is observed. Anything that despawns,
    /// re-seeds or teleports an entity without resetting `felled` drifts it
    /// 0.17 m per missed pair; an absolute set cannot drift.
    pub base_y: f32,
    /// The yaw this slot was spawned at, radians. Stored because the fall
    /// COMPOSES onto it — `Quat::from_axis_angle(..) * from_rotation_y(yaw)`
    /// — and a system that read the live rotation to find the yaw back would
    /// be integrating its own output.
    pub yaw: f32,
    /// Which piece of the slot this entity is. Was a `stumps: bool` while a
    /// felled tree was a mesh swap; a topple has four distinct behaviours and
    /// a bool cannot name them.
    pub part: FellPart,
    /// What is currently drawn, so the swap happens on the transition rather
    /// than every frame.
    pub felled: bool,
    /// The stump was grubbed out (wire v101). Only a [`FellPart::Stump`]
    /// ever sets it: a trunk that changed here would replay its fall cue.
    pub grubbed: bool,
}

/// How far through its topple a trunk or a canopy is, seconds. Negative means
/// "not falling" — the resting state both before a chop and after a respawn.
/// Past [`FELL_FALL_S`] it lies, then sinks, and at [`FELL_GONE_S`] it is
/// hidden (`fall`).
///
/// **Its own component, and that is not tidiness — it is a bug that was
/// written and caught before it shipped.** `fall_t` lived on [`Fellable`]
/// first, which meant [`fall`] took `&mut Fellable` and marked it changed on
/// every frame of the ~96-frame topple. `audio::fell` fires on
/// `Ref<Fellable>::is_changed()`, so one chop would have played the tree-fall
/// cue ninety-six times — and nothing in this repo would have gone red,
/// because every assertion about felling is about geometry and the defect is
/// audible. Splitting the animating field out means `fall` reads `Fellable`
/// immutably and change detection keeps meaning "the sim retired this slot".
///
/// The general shape, which is `CLAUDE.md`'s silent-merge trap one turn on:
/// **a component that something else change-detects may not carry a field
/// that changes every frame.**
#[derive(Component)]
pub struct Topple {
    pub t: f32,
}

/// A part of a slot that regrows (tree growth v0; a picked plant too), and
/// the size it is drawn at full-grown. Its own component for [`Topple`]'s
/// reason: `audio::fell` change-detects [`Fellable`], and a growth write
/// there would be a tree-fall cue.
#[derive(Component)]
pub struct Grow {
    pub base: f32,
    /// How long the slot takes to grow back, ticks (`gather::grow_span`).
    pub span: u64,
    /// A berry bush's berries: none until the bush is grown.
    pub fruit: bool,
}

impl Grow {
    /// A tree's part, at `base`.
    pub fn tree(base: f32) -> Self {
        Self {
            base,
            span: sim_core::gather::TREE_GROW_TICKS,
            fruit: false,
        }
    }
}

/// Draw every regrowing tree at its size — a sapling where the stump was,
/// full height an hour later (`sim_core::gather::grow_pm`, the server's own
/// sizing, in its sixteen steps), and a young wild tree at its age
/// (`gather::wild_pm`) — and every picked plant, a sprout grown in three
/// minutes and only then fruiting. Twice a second, or at once when the
/// harvested set moved or a tree streamed in: the steps are minutes apart.
pub fn grow(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    time: Res<Time>,
    mut since: Local<f32>,
    added: Query<(), Added<Grow>>,
    mut q: Query<(&Fellable, &Grow, &mut Transform)>,
) {
    *since += time.delta_secs();
    if *since < 0.5 && feed.applied & HARVEST_APPLIED == 0 && added.is_empty() {
        return;
    }
    *since = 0.0;
    let core = &net.session.core;
    let seed = core.predict.seed();
    let now = feed.server_tick_est.max(0.0) as u64;
    for (f, g, mut t) in q.iter_mut() {
        // A felled tree lies at the size it fell at.
        if f.felled {
            continue;
        }
        // A tree nobody has felled grows with the wild stand (tree ages v0):
        // a young tree at a fresh wipe, full-grown a day of uptime later.
        let wild = || {
            if g.span == sim_core::gather::TREE_GROW_TICKS {
                let (cx, cz) = ((f.key >> 16) as u16, (f.key & 0xFFFF) as u16);
                sim_core::gather::wild_pm(seed, cx, cz, now)
            } else {
                1000
            }
        };
        let pm = core.harvested.growth(f.key).map_or_else(wild, |at| {
            sim_core::gather::grow_pm_over(at as u64, now, g.span)
        });
        // Berries come when the bush is grown. Not a zero scale: a singular
        // transform has no inverse for the normals.
        let share = if g.fruit && pm < 1000 {
            0.001
        } else {
            pm as f32 * 0.001
        };
        let want = g.base * share;
        if (t.scale.x - want).abs() > 1e-4 {
            t.scale = Vec3::splat(want);
        }
    }
}

/// Which piece of a harvestable slot an entity draws.
///
/// **The tree is three entities and the split is what lets it topple.** While
/// a felled tree was a mesh swap on one entity, `stumps: bool` said everything
/// there was to say: the bark entity became the stump and the needle entity
/// hid. A tree that falls needs the trunk to still exist after the cut — so
/// the stump has to be its own entity, and the trunk's job changes from
/// "become the stump" to "lie down".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FellPart {
    /// A node that simply stops being there: an ore node, a bush, a boulder,
    /// a barrel. Nothing to animate and nothing left behind.
    Vanish,
    /// An emptied loot crate: gone until it refills, like [`Vanish`] but
    /// silent (nothing broke) and not a perch for the forest ambience.
    Emptied,
    /// The trunk and its limbs. Topples on the slot's own bearing and **stays
    /// down** until the slot respawns.
    Trunk,
    /// The needle canopy. Rides the trunk down on the same bearing — it is a
    /// sibling carrying the same transform, never a child, because a child
    /// would inherit the trunk's pose twice.
    Canopy,
    /// The stump, hidden until the cut lands.
    Stump,
    /// The far LOD's hull — the whole tree as one mesh, past
    /// `tree::TREE_LOD_SWAP_M`. It falls exactly as the trunk does and is
    /// silent, counts for nothing and speaks for nothing, because the trunk
    /// standing at the same metre is already all of those.
    ///
    /// **It is a part of its own rather than a second `Trunk`, and that is a
    /// bug this repo has already paid for twice.** `audio.rs` states the rule
    /// in its own words — *"one cue per SLOT, not one per entity"* — and both
    /// of the places it reads `FellPart` key on `Trunk` to mean "this entity
    /// speaks for the whole slot": the fell cue, which would otherwise play
    /// `TreeFall` twice on one chop, and the ambience bed's cover count,
    /// whose `COVER_FULL` was re-derived 14 → 7 the last time a tree quietly
    /// became one more entity than the units assumed. A variant makes every
    /// consumer say what it wants instead of inheriting an answer.
    Far,
}

/// Chunk radius of the TREE-ONLY outer ring, past [`NEAR_RADIUS`]. **(knob)**
///
/// **The ring the trees stop at was sized for a tree that cost 5,900
/// triangles, and that tree has not existed since 2026-08-20.** `NEAR_RADIUS`
/// is 2, so every prop on the island stops between 128 m and 192 m while the
/// far ground mesh draws all 2,048 m of it — the far two-thirds of every wide
/// frame is a painted heightfield with nothing standing on it, which is
/// `ART.md` §1's "air has depth" and §8's far-third checklist item failing for
/// want of anything to haze. Then `tree::impostor_of` landed and a whole tree
/// became **one 105-triangle opaque hull**, ~55× cheaper, and nobody re-derived
/// the radius the old cost had chosen.
///
/// **It was 5, and the arithmetic was the reason.** An 11×11 ring is 96
/// chunks beyond the near 25, 3.84× the area, so at the ring's then-measured
/// p90 of 328 trees it was ~1,260 more — every one of them past
/// [`tree::TREE_LOD_SWAP_M`] by construction and therefore a hull. 1,260 ×
/// 105 = ~132 k triangles against trees then costing 510 k and `DESIGN.md`
/// §9's 1.5 M for the whole frame.
///
/// **4 since forest density v1 (2026-09-14), by the same arithmetic on the
/// new forest.** The near ring's p90 is 811 trees now and its densest 1,086
/// (`sim-core/examples/ring_census.rs`, shipped seed), so an 11×11 annulus
/// would be ~3,100 hulls at p90 and ~4,200 at the worst — 350–470 k
/// triangles on top of the ~1.2 M the near ring is allowed
/// (`tree::TREE_LOD_CAP` at a conifer's ceiling plus its own hulls), which
/// is over the 1.5 M that the whole frame is still budgeted at. A 9×9 ring
/// is 56 outer chunks, 2.24× the near area: ~1,820 hulls at p90, ~2,430 at
/// the worst, under 280 k, and the trees total under 1.5 M at every eye on
/// the island.
/// The treeline reaches 288 m instead of 352. `tests/outer_ring.rs` holds
/// the arithmetic; `DESIGN.md` §9's number is browser-era and re-deriving it
/// for a desktop GPU is what buys the radius back (`NOW.md` §0t).
///
/// **Widening `NEAR_RADIUS` instead would have been the wrong lever**, and
/// this is the part worth writing down. That constant is read by the ground
/// streamer and by `clutter`, so moving it drags a 65×65 vertex heightfield
/// and a 721-element clutter fill per chunk along with the trees — and a near
/// tree is FOUR entities (trunk, canopy, hidden stump, hull) where an outer
/// one is a single hull with no `Topple` and no `VisibilityRange`. Same
/// picture, an order of magnitude more of everything else.
pub const OUTER_RADIUS: i32 = 4;

/// What the scatter ring has spawned, one parent entity per chunk.
#[derive(Resource, Default)]
pub struct PropRing {
    built: HashMap<(i32, i32), Chunk>,
    outer: HashMap<(i32, i32), Chunk>,
    /// Near chunks the eye has walked away from, still standing until the
    /// outer ring builds their key — the outward twin of the inward hand-off
    /// in `stream`. Dropped at once, a chunk 128–192 m off had no ring trees
    /// for the frames the near ring took to fill, and its trees popped to the
    /// island cards and back on every chunk edge crossed.
    leaving: HashMap<(i32, i32), Chunk>,
    /// The blight's moment the rings last withered against
    /// (`render::blight::Blight::now`).
    seen: Option<sim_core::blight::Now>,
}

/// One chunk a ring has standing: its parent, every tree in it as it was
/// drawn, and whether the spread has since turned one of them.
struct Chunk {
    e: Entity,
    taps: Vec<TreeTap>,
    /// Built again on the ring's next free frame; until then it stands as it
    /// is, so the ring never shows bare ground (`PropRing::wither`).
    stale: bool,
}

/// A tree or a shrub as its chunk drew it: where, the ground under it, the
/// heart's edge noise there (`terrain::fel_wander`), and whether it stood
/// dead. Enough to ask again, exactly as the spawn asked, whether it would
/// now.
#[derive(Clone, Copy, Debug)]
pub struct TreeTap {
    pub x: f32,
    pub z: f32,
    pub y: f32,
    pub n: f32,
    /// A shrub, which dies by the Verdigris' biome line rather than the snag
    /// line (`plants::scenery_with`).
    pub shrub: bool,
    /// Drawn dead: a snag, or a shrub gone to dead scrub.
    pub snag: bool,
}

impl TreeTap {
    fn of(slot: &terrain::Slot, n: f32, fel: f32) -> Self {
        let shrub = slot.occupant == Occupant::Shrub;
        TreeTap {
            x: slot.x,
            z: slot.z,
            y: slot.y,
            n,
            shrub,
            snag: dead_at(shrub, slot.y, fel),
        }
    }
}

/// Whether a tree (or a shrub) standing on ground `y` is drawn dead in
/// Verdigris `fel` deep: a tree at [`FEL_SNAG_AT`], a shrub where its biome
/// turns to the Verdigris' (`terrain::biome`).
fn dead_at(shrub: bool, y: f32, fel: f32) -> bool {
    if shrub {
        y >= terrain::BEACH_MAX_H && fel >= terrain::FEL_BIOME_AT
    } else {
        fel >= FEL_SNAG_AT
    }
}

impl PropRing {
    /// Chunks in the NEAR ring, and deliberately not counting [`Self::outer`].
    ///
    /// `loading::read` measures the boot bar against `RING_CHUNKS` (25) with
    /// this number, so folding the outer ring in here would leave the bar
    /// asking for 121 chunks it does not wait for and never filling.
    pub fn len(&self) -> usize {
        self.built.len()
    }
    pub fn is_empty(&self) -> bool {
        self.built.is_empty()
    }
    pub fn is_full(&self) -> bool {
        self.built.len() >= super::terrain_mesh::RING_CHUNKS
    }
    /// Every chunk either ring has trees standing in — what the far cards
    /// step aside for (`far_trees`).
    pub fn chunks(&self) -> impl Iterator<Item = (i32, i32)> + '_ {
        self.built
            .keys()
            .chain(self.outer.keys())
            .chain(self.leaving.keys())
            .copied()
    }
    /// Chunks in the tree-only outer ring. Read by gates, not by the bar.
    pub fn outer_len(&self) -> usize {
        self.outer.len()
    }
    /// Chunks held by BOTH rings — a near chunk with the outer ring's hulls
    /// still standing in it. Zero is the only correct answer once the rings
    /// have settled, and `tests/ring_handoff.rs` holds it there with an eye
    /// that moves. Under the retain this repo shipped from the outer ring's
    /// landing until 2026-09-13, the outer ring settled at 111 chunks where
    /// 96 belong — the 15 the near ring had taken over, still held.
    pub fn overlap(&self) -> usize {
        self.built
            .keys()
            .filter(|k| self.outer.contains_key(*k))
            .count()
    }
    /// Is this chunk key in the near ring?
    pub fn near_holds(&self, key: (i32, i32)) -> bool {
        self.built.contains_key(&key)
    }
    /// Is this chunk key in the outer ring?
    pub fn outer_holds(&self, key: (i32, i32)) -> bool {
        self.outer.contains_key(&key)
    }
    /// The parent a near chunk's trees stand under.
    pub fn chunk_entity(&self, key: (i32, i32)) -> Option<Entity> {
        self.built.get(&key).map(|c| c.e)
    }

    /// Mark every chunk with a tree whose snag answer `live_snag` changes for
    /// rebuilding; how many it marked. It despawns nothing: a marked chunk
    /// keeps its key and its trees until [`stream`] builds its replacement,
    /// and the two swap in one command flush — a pop, never a gap.
    pub fn wither(&mut self, mut live_snag: impl FnMut(&TreeTap) -> bool) -> usize {
        let mut marked = 0;
        for c in self.built.values_mut().chain(self.outer.values_mut()) {
            if !c.stale && c.taps.iter().any(|t| live_snag(t) != t.snag) {
                c.stale = true;
                marked += 1;
            }
        }
        marked
    }

    /// Chunks waiting to be built again after a wither.
    pub fn stale_len(&self) -> usize {
        self.built
            .values()
            .chain(self.outer.values())
            .filter(|c| c.stale)
            .count()
    }
}

/// Chunks in a full outer ring — the (2R+1)² block minus the near 5×5 it wraps.
pub const OUTER_CHUNKS: usize = ((2 * OUTER_RADIUS + 1) * (2 * OUTER_RADIUS + 1)
    - (2 * NEAR_RADIUS + 1) * (2 * NEAR_RADIUS + 1)) as usize;

/// How many value-tinted copies of a high-count material the pool holds.
/// **(knob)**
///
/// **`ART.md` rule 7 is "nothing may look procedural — no two identical
/// instances adjacent at the same rotation and scale", and this file's own
/// header recorded that we could not honour it.** The browser tinted per
/// instance because it drew through an `InstancedMesh` with a colour
/// attribute; here a shared material is what makes a forest one draw call, so
/// variation came from yaw, a ±10% scale and a six-mesh pool and nothing else.
/// At the measured p90 of 328 trees in the ring, and one boulder mesh for every
/// granite outcrop on the island, that is not enough.
///
/// A small pool of pre-tinted materials is the cheap two-thirds of the fix.
/// Bevy batches by `(mesh, material)`, so four tints is four batches where
/// there was one — against `DESIGN.md` §9's 300 draw calls that is noise, and
/// it buys `POOL × variants` distinct appearances instead of `variants`.
/// **It is not per-instance** and does not claim to be: two boulders can still
/// draw the same tint, just no longer always.
pub const TINT_POOL: usize = 4;

/// Peak value swing a tint applies, as a fraction. **(knob)**
///
/// Mean-1 by construction (see [`tint_pool`]), so the pool multiplies a
/// surface's authored albedo without moving its mean — `ART.md` §7's rule for a
/// modifier that sets a colour, and what keeps every tinted copy inside
/// `ALBEDO_LUMA_BAND = [0.05, 0.55]` that prop albedo v1 established. Grey, not
/// a hue: a per-instance HUE shift would fight the identity work `GROUND_ALBEDO`
/// and the prop maps were measured into.
///
/// Invented — `DECISIONS.md` §open, prop tint v0. 7% is chosen to be visible
/// against the ~6.3 luma neighbour contrast `ART.md` §3 measures in the
/// reference set without reading as two different materials.
pub const TINT_SWING: f32 = 0.07;

/// `TINT_POOL` value multipliers, symmetric about 1.0.
///
/// Symmetric so the pool's mean is exactly 1: with an even count the values
/// pair off (`1−s, 1−s/3, 1+s/3, 1+s`), so a population drawing uniformly from
/// it delivers the authored albedo on average and the frame's brightness does
/// not move. `tests/tint.rs` holds that.
pub fn tint_pool() -> [f32; TINT_POOL] {
    std::array::from_fn(|i| {
        // i = 0..POOL-1 mapped onto [-1, 1].
        let t = (i as f32 / (TINT_POOL - 1) as f32) * 2.0 - 1.0;
        1.0 + TINT_SWING * t
    })
}

/// The ground's cold (`terrain::cold`) at which a tree starts to carry snow,
/// and at which it carries all it will. **(knob)**
pub const FROST_COLD: (f32, f32) = (0.25, 0.75);

/// How much snow a tree standing on ground this cold carries, `0..=1`: none
/// off the snow, and on it a third less on some trees than on others (off
/// the cell key, so two players see the same laden pine).
pub fn tree_frost(cold: f32, key: u32) -> f32 {
    let on = ((cold - FROST_COLD.0) / (FROST_COLD.1 - FROST_COLD.0)).clamp(0.0, 1.0);
    on * (0.67 + 0.33 * hash01(key, 0xf205_7000))
}

/// [`tree_frost`] as a crown or a card carries it to its shader
/// (`foliage.wgsl`, `tree_card.wgsl`): the low byte of the mesh's tag.
pub fn frost_tag(frost: f32) -> MeshTag {
    MeshTag((frost.clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// The tag bit that says the mesh is wood, not leaves: snow lies along the
/// top of a limb and not down a trunk (`foliage.wgsl`).
pub const FROST_WOOD: u32 = 0x100;

/// [`frost_tag`] for a trunk and its limbs.
pub fn frost_tag_wood(frost: f32) -> MeshTag {
    MeshTag(frost_tag(frost).0 | FROST_WOOD)
}

/// Whether a tree stands bare: a broadleaf on ground cold enough to whiten
/// has dropped its leaves, so the snow holds pines and bare limbs and
/// nothing in leaf. A picture of the season, not a fact of the tree: the
/// sim's slot is the tree it always was.
pub fn winter_bare(variant: usize, cold: f32) -> bool {
    tree::deciduous(variant) && cold >= FROST_COLD.0
}

/// Which tint a slot draws, from the cell key alone.
///
/// **Off the CELL KEY and not off a counter or a position hash**, for the
/// reason every other per-slot decision in this file is: the key is what the
/// sim and both clients agree on, so two players standing in one clearing see
/// the same boulder. A streaming order would not survive walking away and back.
pub fn tint_of(key: u32) -> usize {
    (hash2(0x9e37_79b9, key) as usize) % TINT_POOL
}

/// sRGB hex to linear, which is what a vertex colour is in.
pub(super) fn linear(hex: u32) -> [f32; 3] {
    let f = |c: u32| {
        let s = c as f32 / 255.0;
        if s <= 0.04045 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    [f((hex >> 16) & 0xff), f((hex >> 8) & 0xff), f(hex & 0xff)]
}

/// The one hash in this file: a 32-bit mix, used for the ragged pull and for
/// nothing that reaches the sim.
pub(super) fn hash2(a: u32, b: u32) -> u32 {
    let mut h = a.wrapping_mul(0x85eb_ca6b) ^ b.wrapping_mul(0xc2b2_ae35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2545_f491);
    h ^= h >> 13;
    h
}

pub(super) fn hash01(a: u32, b: u32) -> f32 {
    (hash2(a, b) >> 8) as f32 / 16_777_216.0
}

/// A band's colour at height `y`, ramped lo→hi across its own span.
fn band_color(band: (u32, u32, f32, f32), y: f32) -> [f32; 4] {
    let (lo, hi, y0, y1) = band;
    let t = ((y - y0) / (y1 - y0)).clamp(0.0, 1.0);
    let (l, h) = (linear(lo), linear(hi));
    [
        l[0] + (h[0] - l[0]) * t,
        l[1] + (h[1] - l[1]) * t,
        l[2] + (h[2] - l[2]) * t,
        1.0,
    ]
}

/// A linear colour normalized to **mean-1 luminance** — the form `ART.md` §7
/// requires of anything that modulates a photograph.
///
/// The prop meshes used to carry their colour in their vertices because there
/// was no photograph to carry it instead. Now there is, and a vertex colour
/// multiplies it: leaving `0x8e887c` in place would tint every granite face by
/// a second grey and land the delivered albedo at the product of two means.
/// Dividing the authored colour by its own luma keeps exactly the part that
/// was doing useful work — the RELATIVE difference between a shelter's wall
/// and its roof, or one facet and its neighbour — and hands the absolute
/// level back to the map, which measured in band (`textures::PropMaps`).
pub(super) fn tint1(hex: u32) -> [f32; 3] {
    let c = linear(hex);
    let luma = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    if luma <= 1e-6 {
        return [1.0, 1.0, 1.0];
    }
    [c[0] / luma, c[1] / luma, c[2] / luma]
}

/// Raw triangle soup, so every builder here can flat-write and let the
/// normals be decided per triangle rather than per shared vertex.
///
/// **It emits UVs now, and the projection is the point.** Not one procedural
/// mesh in this client had `ATTRIBUTE_UV_0` — only the terrain did — so no
/// prop could sample a photograph however many were shipped in `assets/`.
/// The usual answer is a triplanar shader, and this tree has no WGSL in it;
/// but a triplanar blend exists to hide the seam where a *shared* vertex
/// belongs to faces on different projection planes, and a soup has no shared
/// vertices. Every triangle here is three fresh vertices with a facet normal
/// already, so the plane can be chosen per triangle on the CPU, for free, with
/// no blend and no seam inside any face. Adjacent faces that pick different
/// planes disagree at their shared EDGE — which is what a triplanar's
/// `pow(w, 8)` is buying down — and on a noisy granite map at a facet
/// boundary that discontinuity is invisible, because a facet boundary is
/// already a shading discontinuity.
///
/// The cost is that the projection is object-space, so two instances of one
/// mesh wear the texture identically. `ART.md` rule 7 wants that broken; the
/// per-instance mean-1 tint is what breaks it, not the UV.
pub(super) struct Soup {
    pos: Vec<[f32; 3]>,
    nrm: Vec<[f32; 3]>,
    col: Vec<[f32; 4]>,
    uv: Vec<[f32; 2]>,
    /// `ATTRIBUTE_UV_1`, written only by [`Self::tag_uv1`] — the foliage
    /// shader's per-vertex (height above root, random). Empty for every soup
    /// that does not sway, and then the mesh has no second UV at all.
    uv1: Vec<[f32; 2]>,
    /// Texture tiles per metre of object space. A rock map over ~2 m reads at
    /// the scale `ART.md` rule 1 asks for: near-field grain under 5 cm.
    uv_scale: f32,
}

impl Default for Soup {
    fn default() -> Self {
        Self {
            pos: Vec::new(),
            nrm: Vec::new(),
            col: Vec::new(),
            uv: Vec::new(),
            uv1: Vec::new(),
            // One tile per metre unless a builder says otherwise. Never 0.0,
            // which a derived `Default` would have given and which collapses
            // every UV onto one texel — the "texture did not load" failure
            // with a different cause.
            uv_scale: 1.0,
        }
    }
}

impl Soup {
    pub(super) fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    /// A soup whose box projection tiles `scale` times per metre.
    pub(super) fn tiling(scale: f32) -> Self {
        Self {
            uv_scale: scale,
            ..Self::default()
        }
    }

    /// One triangle with a facet normal, blended toward `volume_center` by
    /// `blend` — 0 is a flat plate, 1 is a soft volume. A needle mass does not
    /// have facets; it scatters light as a volume, and this is what stops
    /// nine segments reading as nine plates.
    pub(super) fn tri(
        &mut self,
        a: Vec3,
        b: Vec3,
        c: Vec3,
        color: impl Fn(Vec3) -> [f32; 4],
        volume_center: Option<Vec3>,
        blend: f32,
    ) {
        self.tri_ramp(a, b, c, color, volume_center, |_| blend);
    }

    /// [`Self::tri`] with the blend as a **function of the vertex** rather than
    /// one number for the whole triangle.
    ///
    /// **Grass is why this exists.** `clutter::blade` blends every vertex fully
    /// to the volume normal, which for a 34 cm blade over a centre 2 m below it
    /// is within ~3° of straight up — the GROUND's own normal. So a blade took
    /// the same sun cosine and the same hemisphere sample as the dirt it stood
    /// in, and albedo was the only thing separating grass from ground. That is
    /// the visual judge's "reads as paint" stated as arithmetic, on the layer
    /// that fills the bottom half of every frame.
    ///
    /// One number cannot fix it, because both ends are right: a blade's ROOT
    /// really is bedded in the ground and should shade with it, and its TIP is
    /// a card standing up in the light and should shade as itself. What the
    /// surface wants is the ramp between them.
    ///
    /// The projection plane is still chosen from the FACET, unchanged — a
    /// per-vertex choice would tear the triangle across two projections, and
    /// that reason does not weaken when the blend varies.
    pub(super) fn tri_ramp(
        &mut self,
        a: Vec3,
        b: Vec3,
        c: Vec3,
        color: impl Fn(Vec3) -> [f32; 4],
        volume_center: Option<Vec3>,
        blend: impl Fn(Vec3) -> f32,
    ) {
        let facet = (b - a).cross(c - a).normalize_or_zero();
        // The projection plane: drop the facet normal's dominant axis. Chosen
        // from the FACET and not from each vertex's blended normal, so all
        // three vertices of a triangle land on one plane — a per-vertex choice
        // would tear the triangle across two projections.
        let ax = facet.abs();
        for v in [a, b, c] {
            let n = match volume_center {
                Some(ctr) => {
                    let vol = (v - ctr).normalize_or_zero();
                    let t = blend(v);
                    (facet * (1.0 - t) + vol * t).normalize_or_zero()
                }
                None => facet,
            };
            let uv = if ax.x >= ax.y && ax.x >= ax.z {
                [v.z, v.y]
            } else if ax.y >= ax.z {
                [v.x, v.z]
            } else {
                [v.x, v.y]
            };
            self.pos.push([v.x, v.y, v.z]);
            self.nrm.push([n.x, n.y, n.z]);
            self.col.push(color(v));
            self.uv.push([uv[0] * self.uv_scale, uv[1] * self.uv_scale]);
        }
    }

    /// One triangle with **explicit** UVs — the box projection bypassed.
    ///
    /// **Why the projection has to be bypassed rather than scaled.** Every
    /// other builder here wears a tiling photograph, and a box projection is
    /// the right answer for that: it is seamless inside a facet and costs
    /// nothing. An atlas is the opposite case — the UV is not a surface
    /// parameterisation at all, it is an ADDRESS, and a projection that
    /// derives it from world position would land each card on whatever cell
    /// its position happened to point at and slide between them as the tile
    /// moved.
    ///
    /// The normal law is `tri_ramp`'s, unchanged and deliberately shared:
    /// `clutter::card` wants exactly the root-bedded, tip-free ramp
    /// `clutter::blade` established, and a second copy of it would be a second
    /// thing to fix.
    pub(super) fn tri_uv(
        &mut self,
        corners: [(Vec3, [f32; 2]); 3],
        color: impl Fn(Vec3) -> [f32; 4],
        volume_center: Option<Vec3>,
        blend: impl Fn(Vec3) -> f32,
    ) {
        let (a, b, c) = (corners[0].0, corners[1].0, corners[2].0);
        let facet = (b - a).cross(c - a).normalize_or_zero();
        for (v, uv) in corners {
            let n = match volume_center {
                Some(ctr) => {
                    let vol = (v - ctr).normalize_or_zero();
                    let t = blend(v);
                    (facet * (1.0 - t) + vol * t).normalize_or_zero()
                }
                None => facet,
            };
            self.pos.push([v.x, v.y, v.z]);
            self.nrm.push([n.x, n.y, n.z]);
            self.col.push(color(v));
            // **Not multiplied by `uv_scale`.** That field means "tiles per
            // metre" for a projected UV; an atlas address has no such unit and
            // scaling one walks off the cell.
            self.uv.push(uv);
        }
    }

    /// How many vertices the soup holds — the `start` for [`Self::tag_uv1`].
    pub(super) fn len(&self) -> usize {
        self.pos.len()
    }

    /// Write `ATTRIBUTE_UV_1` for every vertex from `start` on, as a function
    /// of its position (`foliage.wgsl` reads it as height above the root and
    /// a per-card random). Vertices before `start` that were never tagged
    /// read `[0, 0]`: rooted, so they do not move.
    pub(super) fn tag_uv1(&mut self, start: usize, f: impl Fn(Vec3) -> [f32; 2]) {
        self.uv1.resize(self.pos.len(), [0.0, 0.0]);
        for i in start..self.pos.len() {
            self.uv1[i] = f(Vec3::from_array(self.pos[i]));
        }
    }

    pub(super) fn mesh(self) -> Mesh {
        let mut m = self.untangented();
        // Tangents, for the same reason `terrain_mesh` generates them: Bevy's
        // PBR shader builds its tangent frame from `ATTRIBUTE_TANGENT`, and
        // without it a `normal_map_texture` is silently ignored and the
        // surface stays flat. That is the failure that looks like "the
        // texture did not load" and reports nothing at all.
        //
        // A soup can contain a degenerate triangle (two coincident corners on
        // a box massing of zero extent), which mikktspace refuses. That is a
        // malformed mesh rather than a missing capability, so it panics at
        // boot rather than shipping a prop whose relief silently vanished.
        m.generate_tangents()
            .expect("prop soup has positions, normals and UVs");
        m
    }

    /// [`Self::mesh`] for a material with **no normal map**: the tangent is
    /// written as a constant rather than solved.
    ///
    /// **Kept, not dropped.** Without a normal map nothing reads the
    /// tangent's value, but its presence is the vertex layout every soup is
    /// prewarmed with (`tests/prewarm.rs`), and Bevy's `prepare_world_normal`
    /// flips a double-sided back face only when `VERTEX_TANGENTS` is absent,
    /// which would relight the far side of every card. Solving it was ~80% of
    /// a clutter tile's build, on the frame (`clutter::stream`, profiled).
    pub(super) fn mesh_unmapped(self) -> Mesh {
        let mut m = self.untangented();
        let n = m.count_vertices();
        m.insert_attribute(Mesh::ATTRIBUTE_TANGENT, vec![[1.0f32, 0.0, 0.0, 1.0]; n]);
        m
    }

    fn untangented(mut self) -> Mesh {
        let n = self.pos.len() as u32;
        let mut m = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
        );
        m.insert_attribute(Mesh::ATTRIBUTE_POSITION, self.pos);
        m.insert_attribute(Mesh::ATTRIBUTE_NORMAL, self.nrm);
        m.insert_attribute(Mesh::ATTRIBUTE_COLOR, self.col);
        m.insert_attribute(Mesh::ATTRIBUTE_UV_0, self.uv);
        if !self.uv1.is_empty() {
            self.uv1.resize(n as usize, [0.0, 0.0]);
            m.insert_attribute(Mesh::ATTRIBUTE_UV_1, self.uv1);
        }
        m.insert_indices(Indices::U32((0..n).collect()));
        m
    }
}

/// One pine, built from stacked cone whorls.
///
/// **Nothing draws this today, and it is kept deliberately.** The near ring is
/// `tree::conifer` now, for the reason `props.js` states after three passes of
/// exactly this builder: a conifer's canopy is alpha cards, and an opaque hull
/// with a polygon edge cannot get there from any amount of geometry. But the
/// far LOD is a different problem — a billboard bake needs a cheap opaque
/// silhouette to render from, and 104 triangles that already measure inside
/// `PINE_MAX_R` is the right starting point. `props.js` kept its cone builder
/// for the same role and `ci/pine_shape.mjs` scored that one; both went with
/// the browser client, so this silhouette is ungated.
///
/// ⚠ **It is not what the shipped far LOD draws, and the difference is a
/// species.** `tree::impostor_of` lathes its hull through the generated
/// tree's own vertices, so it fits a 5.4 m broadleaf dome and a 6.6 m conifer
/// spire alike; this builder is a conifer, authored from `PINE_*`. Kept for
/// the bake, which wants one silhouette per species and would rather render
/// an authored one — but a second caller of this function is almost certainly
/// reaching for the wrong hull.
#[allow(
    dead_code,
    reason = "the far-LOD silhouette, per TERRAIN.md §4; see above"
)]
fn pine_mesh(variant: u32) -> Mesh {
    let mut s = Soup::default();

    // The trunk: a tapered prism, 7 sides. Its band stops at 1.9 m because
    // everything above that is inside the canopy and invisible.
    let sides = 7usize;
    let (r0, r1) = (0.22f32, 0.13f32);
    for i in 0..sides {
        let a0 = i as f32 / sides as f32 * std::f32::consts::TAU;
        let a1 = (i + 1) as f32 / sides as f32 * std::f32::consts::TAU;
        let (b0, b1) = (
            Vec3::new(a0.cos() * r0, 0.0, a0.sin() * r0),
            Vec3::new(a1.cos() * r0, 0.0, a1.sin() * r0),
        );
        let (t0, t1) = (
            Vec3::new(a0.cos() * r1, PINE_TRUNK_H, a0.sin() * r1),
            Vec3::new(a1.cos() * r1, PINE_TRUNK_H, a1.sin() * r1),
        );
        let col = |v: Vec3| band_color(BAND_TRUNK, v.y);
        s.tri(b0, t0, b1, col, None, 0.0);
        s.tri(b1, t0, t1, col, None, 0.0);
    }

    for (wi, (base_y, radius, h, seed)) in PINE_WHORLS.iter().enumerate() {
        let band = if PINE_WHORL_BANDS[wi] == 1 {
            BAND_SKIRT
        } else {
            BAND_CROWN
        };
        let col = move |v: Vec3| band_color(band, v.y);
        let apex = Vec3::new(0.0, base_y + h, 0.0);
        // The volume the canopy's normals are pulled toward: the middle of
        // this whorl's own cone.
        let ctr = Vec3::new(0.0, base_y + h * 0.35, 0.0);

        let rim: Vec<Vec3> = (0..PINE_SEGMENTS)
            .map(|i| {
                let a = i as f32 / PINE_SEGMENTS as f32 * std::f32::consts::TAU;
                // Pull IN by up to PINE_RAGGED of the radius, and hang the
                // rim below its own base plane by up to PINE_DROOP. The hash
                // is over the vertex's own index plus the whorl's seed and
                // the variant, so a shared edge's two ends agree and the seam
                // cannot open.
                let pull =
                    1.0 - PINE_RAGGED * hash01(seed ^ variant.wrapping_mul(0x9e37_79b9), i as u32);
                let droop = PINE_DROOP * hash01(seed ^ 0x5bf0_3635, i as u32);
                let r = radius * pull;
                debug_assert!(r <= PINE_MAX_R);
                Vec3::new(a.cos() * r, base_y - droop, a.sin() * r)
            })
            .collect();

        let base_ctr = Vec3::new(0.0, *base_y, 0.0);
        for i in 0..PINE_SEGMENTS {
            let (p, q) = (rim[i], rim[(i + 1) % PINE_SEGMENTS]);
            // The cone's side.
            s.tri(p, apex, q, col, Some(ctr), PINE_NORMAL_BLEND);
            // The underside. The rim droops and the centre does not, so it is
            // a shallow bowl rather than a plate — the face `ART.md` §5 says
            // every judge catches.
            s.tri(q, base_ctr, p, col, Some(ctr), PINE_NORMAL_BLEND);
        }
    }

    s.mesh()
}

/// What a felled pine leaves behind. The browser's `stumpGeometry`, constant
/// for constant: a six-sided taper 0.26 m at the top and 0.32 m at the base,
/// 0.34 m tall, wearing the trunk band, standing on y = 0 as [`STUMP_GLB`]
/// does. The cut face is lighter — fresh timber against weathered bark is the
/// whole reason a stump reads as a stump and not as a rock. Drawn only where
/// the model did not load (a headless build).
fn stump_mesh() -> Mesh {
    // A stump is 0.34 m tall and 0.64 m across, so the bark map has to repeat
    // several times over it to read as bark rather than as one blurred patch.
    let mut s = Soup::tiling(1.6);
    let sides = 6usize;
    let (r_base, r_top, h) = (0.32f32, 0.26f32, 0.34f32);
    // Mean-1 over the photograph, per `tint1` — the band still ramps weathered
    // to fresh up the stump, it just no longer sets the absolute colour.
    let col = |v: Vec3| {
        let c = band_color(BAND_TRUNK, v.y);
        let l = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
        if l <= 1e-6 {
            [1.0, 1.0, 1.0, 1.0]
        } else {
            [c[0] / l, c[1] / l, c[2] / l, 1.0]
        }
    };
    for i in 0..sides {
        let a0 = i as f32 / sides as f32 * std::f32::consts::TAU;
        let a1 = (i + 1) as f32 / sides as f32 * std::f32::consts::TAU;
        let b0 = Vec3::new(a0.cos() * r_base, 0.0, a0.sin() * r_base);
        let b1 = Vec3::new(a1.cos() * r_base, 0.0, a1.sin() * r_base);
        let t0 = Vec3::new(a0.cos() * r_top, h, a0.sin() * r_top);
        let t1 = Vec3::new(a1.cos() * r_top, h, a1.sin() * r_top);
        s.tri(b0, t0, b1, col, None, 0.0);
        s.tri(b1, t0, t1, col, None, 0.0);
    }
    // The cut face — fresh timber against weathered bark, and still the reason
    // a stump reads as a stump. Mean-1 like the rest, so "lighter than the
    // bark" survives while the map sets the level.
    let cut = tint1(0xb59a6e);
    let cap = move |_: Vec3| [cut[0], cut[1], cut[2], 1.0];
    let centre = Vec3::new(0.0, h, 0.0);
    for i in 0..sides {
        let a0 = i as f32 / sides as f32 * std::f32::consts::TAU;
        let a1 = (i + 1) as f32 / sides as f32 * std::f32::consts::TAU;
        let t0 = Vec3::new(a0.cos() * r_top, h, a0.sin() * r_top);
        let t1 = Vec3::new(a1.cos() * r_top, h, a1.sin() * r_top);
        s.tri(centre, t0, t1, cap, None, 0.0);
    }
    s.mesh()
}

/// Smooth 3D value noise, trilinear over an integer lattice.
///
/// **It has to be a pure function of the direction vector or the mesh cracks.**
/// The blob displaces shared subdivision vertices along their own direction;
/// two triangles meeting at an edge compute that displacement independently,
/// so they agree only if the displacement depends on nothing but the position
/// they both hold. A per-triangle or per-index hash — which is what the
/// unsubdivided blob used, legitimately, because it had no shared vertices —
/// would open a gap along every edge here.
///
/// Smoothstep on the lattice fraction rather than a raw lerp: a linear
/// interpolation is C0, and a rock lit by a 35° sun shows every C0 crease as a
/// shading band running along the lattice.
fn vnoise3(p: Vec3, seed: u32) -> f32 {
    let i = p.floor();
    let f = p - i;
    // 3f² − 2f³, the Hermite smoothstep.
    let w = f * f * (Vec3::splat(3.0) - 2.0 * f);
    let (xi, yi, zi) = (i.x as i32, i.y as i32, i.z as i32);
    let corner = |dx: i32, dy: i32, dz: i32| {
        // Three coordinates into one hash input. The lattice is small (a unit
        // sphere times a handful of octaves), so a wrapping mix is plenty.
        let k = (xi + dx).wrapping_mul(73_856_093)
            ^ (yi + dy).wrapping_mul(19_349_663)
            ^ (zi + dz).wrapping_mul(83_492_791);
        hash01(seed, k as u32)
    };
    let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), w.x);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), w.x);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), w.x);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), w.x);
    lerp(lerp(x00, x10, w.y), lerp(x01, x11, w.y), w.z)
}

/// Three octaves of `vnoise3`, 0..1 — the radius modulation that turns a
/// sphere into a rock. Frequencies are deliberately non-harmonic so the
/// octaves do not line up into a visible lattice.
///
/// **The first cut of this was too high-frequency and the capture said so.**
/// It ran 1.7 / 3.9 / 8.3, which is three octaves of *surface* detail, and
/// three octaves of surface detail average out to a sphere: the boulder came
/// back an egg. The silhouette is owned by the LOWEST frequency — a rock has
/// two or three big lobes, not fifty small ones — so the base octave drops
/// under 1 cycle per hemisphere and takes most of the amplitude. The high
/// octave is nearly gone because the normal map is better at that scale than
/// geometry is, which is the whole reason to spend the triangles on shape.
fn lumps(dir: Vec3, seed: u32) -> f32 {
    let a = vnoise3(dir * 0.95, seed);
    let b = vnoise3(dir * 2.30, seed ^ 0x9e37_79b9);
    let c = vnoise3(dir * 5.70, seed ^ 0x85eb_ca6b);
    (a * 0.66 + b * 0.25 + c * 0.09).clamp(0.0, 1.0)
}

/// A per-mesh axis squash, all three factors ≤ 1.
///
/// A displaced sphere is still equidimensional, and almost no real rock is —
/// a boulder is wider than it is tall because that is how it came to rest.
/// **Every factor stays at or under 1 on purpose**: the old blob's widest
/// possible vertex was exactly `radius`, `sim_core::terrain` places these
/// against clearances derived from nominal sizes, and a renderer that grows a
/// prop past the extent the sim reasoned about is the renderer deciding
/// something. Shrinking is always safe; growing would need a spoken number.
fn squash(seed: u32) -> Vec3 {
    Vec3::new(
        0.88 + 0.12 * hash01(seed ^ 0x6d2b_79f5, 1),
        0.62 + 0.22 * hash01(seed ^ 0x6d2b_79f5, 2),
        0.88 + 0.12 * hash01(seed ^ 0x6d2b_79f5, 3),
    )
}

// ---------------------------------------------------------------------------
// The plants' leaves — a photograph, on cards. The builders are `plants.rs`.
// ---------------------------------------------------------------------------

/// The bush card atlas: four composed leaf clusters, 2×2 cells of 512×512,
/// worn by the shrub's and the berry bush's leaf cards (`plants::card`).
///
/// A leaf cluster's silhouette is measured off real leaves and is ragged by
/// construction, which is the outline an icosphere could never give a bush.
///
/// Baked by `ci/bake_bush_atlas.py` from Poly Haven `shrub_01` (CC0);
/// `assets/textures/MANIFEST.md` carries the provenance row.
pub const BUSH_CARD_ATLAS: &str = "textures/bush_card_albedo.png";
pub const BUSH_CARD_COLS: u32 = 2;
pub const BUSH_CARD_ROWS: u32 = 2;
/// Cells in the atlas — the count `plants::cluster` hashes into.
pub const BUSH_CARD_CELLS: u32 = BUSH_CARD_COLS * BUSH_CARD_ROWS;

/// The alpha a bush card's cutout is tested against — `render::mipmap::
/// MASK_CUT` as a 0..1 value, pinned to it by `tests/bush_card.rs`.
pub const BUSH_CARD_ALPHA_CUT: f32 = 0.5;

/// Share of shrubs drawn tall — taller than a standing player, the reference
/// game's Glaucous Willow and Spicebush: *"taller than the player, which means
/// you should be able to use them as cover and hide within the canopy"*
/// (devblog 198). A shrub is passable already (`terrain::occupant_volume`), so
/// height is the whole of what hiding in one needs. **(knob)**
pub const TALL_BUSH_SHARE: f32 = 0.5;

/// Whether the shrub in the scatter cell `key` is a tall one. Off the cell key
/// so every client grows the same shrub in the same place.
pub fn tall_bush(key: u32) -> bool {
    hash01(key, 0x7a11_b05e) < TALL_BUSH_SHARE
}

/// Whether the berry bush in the scatter cell `key` carries red berries
/// rather than blue ones. Cosmetic — both pay the same berries — and off the
/// cell key for [`tall_bush`]'s reason.
pub fn red_berries(key: u32) -> bool {
    hash01(key, 0xbe44_7ed0) < 0.6
}

/// A rock, built by subdividing an icosahedron and displacing it.
///
/// **What this replaced, and why it was the worst thing in the frame.** The
/// first version was the bare icosahedron — twelve vertices, twenty flat
/// triangles, no subdivision — with a per-facet value jitter of ±0.36 to keep
/// `ART.md` rule 1 off its back. A capture from the `near` vantage shows the
/// result plainly: the boulder is the closest object to the camera and it
/// reads as a two-tone d20, eight enormous flat facets, no relief, no texture.
/// Rule 6 says silhouette before surface and this was failing both.
///
/// Three things changed and they are not independent:
///
///   · **Subdivision.** `sub` levels of midpoint split, deduped on the edge so
///     the shared vertices stay shared. 20 · 4^sub triangles.
///   · **Displacement**, by `lumps`, which is continuous over the sphere (see
///     `vnoise3`) so subdivision buys relief instead of a smoother ball.
///   · **The facet jitter comes down hard**, ±0.36 → ±0.06. It existed to fake
///     surface variation onto twenty flat faces; the photograph supplies that
///     now, and leaving the old amplitude on would read as the patchwork it
///     always was, only with a texture behind it.
///
/// The vertex colour is a mean-1 field over a photograph (`tint1`). It was
/// the colour itself for the bush, the one untextured blob, until the bush
/// became leaves all the way through (`plants.rs`).
fn blob_mesh(radius: f32, jitter: f32, seed: u32, hex: u32, sub: usize) -> Mesh {
    // Icosahedron vertices.
    let t = (1.0 + 5.0f32.sqrt()) * 0.5;
    let raw = [
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    const FACES: [[usize; 3]; 20] = [
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];
    // Subdivide on the UNIT sphere, deduping every midpoint on its edge so
    // the two triangles sharing it get one vertex and therefore one
    // displacement. Displacing after the split (rather than splitting a
    // displaced hull) is what makes the noise the shape rather than a
    // smoothing of the icosahedron's corners.
    let mut dirs: Vec<Vec3> = raw
        .iter()
        .map(|v| Vec3::from_array(*v).normalize())
        .collect();
    let mut faces: Vec<[usize; 3]> = FACES.to_vec();
    for _ in 0..sub {
        let mut mid: HashMap<(usize, usize), usize> = HashMap::default();
        let mut next = Vec::with_capacity(faces.len() * 4);
        for f in &faces {
            let mut m = [0usize; 3];
            for e in 0..3 {
                let (a, b) = (f[e], f[(e + 1) % 3]);
                let key = if a < b { (a, b) } else { (b, a) };
                m[e] = *mid.entry(key).or_insert_with(|| {
                    dirs.push(((dirs[a] + dirs[b]) * 0.5).normalize());
                    dirs.len() - 1
                });
            }
            next.push([f[0], m[0], m[2]]);
            next.push([m[0], f[1], m[1]]);
            next.push([m[2], m[1], f[2]]);
            next.push([m[0], m[1], m[2]]);
        }
        faces = next;
    }

    let axis = squash(seed);
    let verts: Vec<Vec3> = dirs
        .iter()
        .map(|d| *d * radius * (1.0 - jitter * lumps(*d, seed)) * axis)
        .collect();

    // Tiles per metre. A granite map repeating every ~1.5 m puts its grain
    // under 5 cm at this radius, which is rule 1's near-field scale.
    let mut s = Soup::tiling(0.68);
    let base = tint1(hex);
    for (fi, f) in faces.iter().enumerate() {
        // Still a per-facet break-up, and still for rule 1 — but a sixth of
        // the amplitude, because the photograph is doing this job now and two
        // sources of the same variation is the patchwork the old rock was.
        let v = 0.97 + 0.06 * hash01(seed ^ 0x2c1b_3c6d, fi as u32);
        let col = move |_: Vec3| [base[0] * v, base[1] * v, base[2] * v, 1.0];
        // Normals blended toward the volume rather than left flat. At twenty
        // faces a facet normal WAS the rock's character; at 1,280 it is just
        // stair-stepping, and the relief that reads is the displacement's and
        // the normal map's.
        s.tri(
            verts[f[0]],
            verts[f[1]],
            verts[f[2]],
            col,
            Some(Vec3::ZERO),
            0.55,
        );
    }
    s.mesh()
}

// ── The authored structures are DERIVED from the sim's tables ──────────────
//
// `TERRAIN.md` §7.1 and `reference/MONUMENTS.md` §9.4. Until this block, the
// haven shelter and the waystation canopy were declared TWICE — once in
// `sim_core::terrain` as the volume the sim blocks, once here as the mesh the
// client draws — and the gate that held the two lists equal was a browser
// `.mjs` deleted with the browser client. **They had drifted, measured:** the
// canopy was 9 rows to a 4.1 m finial in the sim and 6 rows topping out at
// 2.09 m here, so a player was stopped ~0.7 m outside posts they could see;
// the shelter was 14 rows against 9, missing its four corner posts and its
// tower-cap, with a 9.2 m peak drawn at 5.6 m. The two tables were also in
// DIFFERENT UNITS — full size there, half extent here — which is the
// transcription hazard the deleted gate existed to cover.
//
// **The fix is derivation, not a new mirror plus a new gate.** A gate over two
// hand-written tables can only catch drift after someone writes it; a mesh
// built from the sim's own rows cannot drift at all, because there is one
// list. What is left for `tests/greybox.rs` to check is the part derivation
// cannot make true by construction: that the resulting triangles fit the
// broad-phase radius and peak the sim publishes (`OCCUPANT_R_M`,
// `OCCUPANT_TOP_M`), whose own doc admits "nothing in the Rust workspace can
// see a triangle".
//
// Only the COLOURS live here, because the sim has none and should not: what
// a wall is made of is not a fact about the volume it occupies.

/// Per-row colour for `terrain::SHELTER_BOXES`, index for index.
///
/// The array length is the sim table's length as a type, so adding a box to
/// the sim and forgetting to colour it is a compile error rather than a
/// silently untinted wall.
pub const SHELTER_HEX: [u32; terrain::SHELTER_BOXES.len()] = [
    0x6f6a60, // plinth — the one course that is not wall
    0x8a8479, // wall-back
    0x8a8479, // wall-left
    0x8a8479, // wall-right
    0x8a8479, // jamb-left
    0x8a8479, // jamb-right
    0x8a8479, // lintel
    0x5f5b53, // roof — darker, so the mass reads against the sky
    0x8a8479, // post-nw
    0x8a8479, // post-ne
    0x8a8479, // post-sw
    0x8a8479, // post-se
    0x8a8479, // tower
    0x5f5b53, // tower-cap — roof stone, because it is roof
];

/// Per-row colour for `terrain::WAYSTATION_CANOPY_BOXES`, index for index.
/// Timber rather than the pad's field stone: the two tiers differ in material
/// as well as in silhouette (`terrain.rs`'s note on the canopy table).
pub const CANOPY_HEX: [u32; terrain::WAYSTATION_CANOPY_BOXES.len()] = [
    0x6a5940, // deck
    0x6a5940, // post-nw
    0x6a5940, // post-ne
    0x6a5940, // post-sw
    0x6a5940, // post-se
    0x6a5940, // parapet
    0x7b6a4f, // eave — the plates are lighter, sun-bleached above
    0x7b6a4f, // cap
    0x7b6a4f, // finial
];

/// One sim box table plus its colours, as the `(centre, half-extent, hex)`
/// triples `boxes_mesh` wants.
///
/// **The `* 0.5` is the whole point of this function.** The sim states FULL
/// size and the mesh builder wants a HALF extent, and that conversion written
/// by hand at fourteen call sites is exactly how the two lists came apart. It
/// is written once, here, against a length the type system pins.
pub fn authored<const N: usize>(
    rows: &[[f32; 6]; N],
    hex: &[u32; N],
) -> Vec<([f32; 3], [f32; 3], u32)> {
    rows.iter()
        .zip(hex.iter())
        .map(|(r, h)| ([r[0], r[1], r[2]], [r[3] * 0.5, r[4] * 0.5, r[5] * 0.5], *h))
        .collect()
}

/// How far every prop is pushed into the ground, metres.
///
/// `ART.md` rule 2: nothing sits ON the ground, everything sits IN it. Sinking
/// the lift slightly is the cheapest half of that; the crowding half is the
/// clutter skirt, which `sim_core` already places.
///
/// Hoisted out of `spawn_slot` so `tests/greybox.rs` can evaluate the rule
/// rather than restate it — "nothing floats" is `lift + mesh_base - SINK_M
/// <= 0`, which is not checkable while the number is a local.
pub const SINK_M: f32 = 0.06;

/// The generated model for an authored site, or `None` where the box massing
/// in [`archetype_mesh`] is still what draws.
///
/// **This is `structures::DEPLOY_ASSET`'s shape with one difference that
/// changes the whole import, and it is worth stating rather than
/// rediscovering.** A `DEPLOY` row is a RENDER row: nothing in the sim reads
/// it, so `ci/import_meshy.py` fits a model uniformly INSIDE the row and a
/// model that comes up short is "a row to re-measure, not a mesh to stretch".
/// These two rows are the opposite — `terrain::SHELTER_BOXES` and
/// `WAYSTATION_CANOPY_BOXES` are the sim's own collision volume and
/// `OCCUPANT_R_M`/`OCCUPANT_TOP_M` are *defined* as their bounds — so a model
/// that fits inside leaves a skirt of blocked air nobody can see, which is
/// exactly the defect `tests/greybox.rs`'s `SLACK_R_M` was closed to 1 mm to
/// stop. Measured on the first pair under a uniform fit: **1.51 m of blocked
/// air above the shelter's roof, 1.26 m of invisible skirt on each horizontal
/// axis of the canopy.** They are imported with `--fit-axes` instead, which
/// scales each axis to its own target: both peaks land exactly on
/// `OCCUPANT_TOP_M` and neither model reaches outside its blocked radius. It
/// is paid for in a measured aspect correction (1.196x on the shelter,
/// 1.291x on the canopy) rather than in geometry a player can walk through.
///
/// The box massing is NOT deleted and is not a dead path: it is still what
/// `archetype_mesh` returns, still what
/// `greybox.rs::the_authored_pair_bounds_equal_what_the_sim_publishes`
/// measures the sim's scalars against, and still what draws if a model fails
/// to load. `assets/models/MANIFEST.md` carries the prompt and task id per
/// file; `tests/prop_assets.rs` gates every claim in this doc comment.
pub fn prop_models(o: Occupant) -> &'static [&'static str] {
    match o {
        Occupant::HavenShelter => &["models/site/shelter.glb"],
        Occupant::WaystationCanopy => &["models/site/canopy.glb"],
        // **A pool, and this is where most of the visual win is.** Every
        // boulder on the island was ONE mesh — `blob_mesh(1.5, 0.52,
        // 0x1b87_3593, ..)`, one seed — varied only by yaw, a 0.9..1.1 scale
        // and a four-entry grey tint. Measured on the shipped seed that is
        // 1,054 instances of the same object, which is `ART.md` rule 7 broken
        // a thousand times over. Three silhouettes indexed by yaw is a bigger
        // purchase than three better-looking copies of one.
        //
        // **Four, in two halves, and the order is the grouping.**
        // `species_variant` splits a pool into `SLOT_SPECIES` runs, so with
        // three entries one rock family was `rock_a` ALONE — the pale ball the
        // operator read as a node stood in half the island's regions. The first
        // two are `ci/rock_kit.py` boulders (dark, angular, `ART.md` rule 8's
        // formation) and the last two the generated pair that already held
        // their band, so each family has two silhouettes and neither is a ball.
        Occupant::Rock => &[
            "models/prop/rock_a.glb",
            "models/prop/rock_d.glb",
            "models/prop/rock_b.glb",
            "models/prop/rock_c.glb",
        ],
        // One apiece, and the pool is length 1 rather than absent because the
        // three ore nodes shared ONE mesh and differed by material alone —
        // so metal and sulfur had no silhouette of their own while `ART.md`
        // says a node's identity is the glint its reflectance gives it.
        Occupant::StoneNode => &["models/prop/node_stone.glb"],
        Occupant::MetalNode => &["models/prop/node_metal.glb"],
        Occupant::SulfurNode => &["models/prop/node_sulfur.glb"],
        // The road's reward and the two site containers. The barrel is a
        // CYLINDER row (`OCCUPANT_R_M` 0.2925 is a radius) and the two boxes
        // are BOX rows (0.6801 and 0.5701 are each exactly the half-diagonal
        // of the massing they replace), which is what picks `--fit-radius`
        // against `--fit-axes` at import — see `assets/models/MANIFEST.md`.
        Occupant::BarrelSlot => &["models/prop/barrel.glb"],
        Occupant::CrateSlot => &["models/prop/crate.glb"],
        Occupant::CacheSlot => &["models/prop/cache.glb"],
        _ => &[],
    }
}

/// The two site models, loaded — or unresolved, which is the headless case.
///
/// **Taken as a value rather than reached through an `AssetServer`, for the
/// reason [`assets`] states about `bush_card`**: five renderer-tier suites
/// build the whole prop pool with no filesystem under them, and a parameter
/// they can pass `Default::default()` to is what keeps them in the tier that
/// runs headless. `Default` is the box massing on both rows, so a headless
/// build draws exactly what it drew before this existed.
#[derive(Clone, Default)]
pub struct PropModels {
    /// One pool per occupant, indexed by discriminant. Empty where the
    /// generated massing in [`archetype_mesh`] is still what draws — which
    /// is every row on a headless build, so those suites keep drawing
    /// exactly what they drew before this existed.
    pools: Vec<Vec<(Handle<Mesh>, Handle<StandardMaterial>)>>,
    /// The keycard crates' models ([`TIER_CRATE_GLB`]), green, blue, elite.
    /// Empty on a headless build, which then draws the painted crate.
    tier: Vec<(Handle<Mesh>, Handle<StandardMaterial>)>,
    /// The roadside junk's models, row for row with [`ROADSIDE_GLB`]. Empty
    /// on a headless build, which then draws the box massing.
    roadside: Vec<(Handle<Mesh>, Handle<StandardMaterial>)>,
    /// The ground pickups' models, row for row with [`PICKUP_GLB`]. Empty on
    /// a headless build, which then draws the lumps and boxes.
    pickup: Vec<(Handle<Mesh>, Handle<StandardMaterial>)>,
    /// The cacti's models ([`CACTUS_GLB`]). Empty on a headless build, which
    /// then draws `plants::cactus`.
    cactus: Vec<(Handle<Mesh>, Handle<StandardMaterial>)>,
    /// The felled pine's stump ([`STUMP_GLB`]). `None` on a headless build,
    /// which then draws [`stump_mesh`].
    stump: Option<(Handle<Mesh>, Handle<StandardMaterial>)>,
}

/// What a felled pine leaves, Meshy's (`assets/models/MANIFEST.md` §stump):
/// bark round the sides and a pale fresh-cut top, standing on its base.
pub const STUMP_GLB: &str = "models/prop/stump.glb";

/// The desert's two cacti, Meshy's (`assets/models/MANIFEST.md` §Cacti),
/// standing on their base: the saguaro, then the ball cactus a slot of
/// [`terrain::BALL_CACTUS_SPECIES`] is. They wear their own material, so
/// they do not sway as the bush stems do.
pub const CACTUS_GLB: [&str; 2] = [
    "models/prop/cactus_saguaro.glb",
    "models/prop/cactus_ball.glb",
];

/// The ziggurat's green, blue and elite crates, built by `ci/prop_kit.py`:
/// painted steel lockers centred like the crate massing they replace. Kept out
/// of [`prop_models`] on purpose — that table's gates (`tests/prop_assets.rs`,
/// the chart-flatness check) are for baked photogrammetry, and a locker is
/// painted in flat colours by design.
pub const TIER_CRATE_GLB: [&str; 3] = [
    "models/prop/crate_green.glb",
    "models/prop/crate_blue.glb",
    "models/prop/crate_elite.glb",
];

/// The roadside junk, kept out of [`prop_models`] for the keycard crates'
/// reason: its gates are for the scatter's baked photogrammetry. The drum,
/// box and sign are `ci/prop_kit.py`'s; the wreck and the tyres are Meshy's
/// (`assets/models/MANIFEST.md` §Roadside and monuments). The barrel, box and tyres are
/// centred like their massing; the sign and the wreck stand on 0 over their
/// sim box tables.
pub const ROADSIDE_GLB: [(Occupant, &str); 5] = [
    (Occupant::OilBarrel, "models/prop/oil_barrel.glb"),
    (Occupant::RoadSign, "models/prop/road_sign.glb"),
    (Occupant::FoodCrate, "models/prop/food_crate.glb"),
    (Occupant::CarWreck, "models/prop/car_wreck.glb"),
    (Occupant::TireStack, "models/prop/tire_stack.glb"),
];

/// The ground pickups draw the item they give: the held model
/// (`ui::hold::HELD_MODELS`), the same file the hand and a dropped stack draw,
/// scaled up from hand size to a pile on the ground. `(occupant, model,
/// scale)`. The models stand on their own base, so a pickup's lift is 0
/// where its lump's was the lump's half-height ([`archetype_lift`]).
///
/// Sized to stand out of meadow grass, which hides most of a 0.3 m pile at
/// ten metres (looked at in a capture, 2026-10-15): each is 0.35-0.52 m tall.
pub const PICKUP_GLB: [(Occupant, &str, f32); 5] = [
    (Occupant::StonePile, "models/held/stone.glb", 2.4),
    (Occupant::MetalPile, "models/held/metal_ore.glb", 3.0),
    (Occupant::SulfurPile, "models/held/sulfur_ore.glb", 2.8),
    (Occupant::WoodPile, "models/held/wood.glb", 1.8),
    (Occupant::MushroomPatch, "models/held/mushrooms.glb", 3.0),
];

fn load_model(
    server: &AssetServer,
    path: &'static str,
) -> (Handle<Mesh>, Handle<StandardMaterial>) {
    (
        server.load(
            GltfAssetLabel::Primitive {
                mesh: 0,
                primitive: 0,
            }
            .from_asset(path),
        ),
        server.load(
            GltfAssetLabel::Material {
                index: 0,
                is_scale_inverted: false,
            }
            .from_asset(path),
        ),
    )
}

impl PropModels {
    /// Load every declared model's first primitive and first material.
    ///
    /// One mesh, one primitive, one material — asserted by
    /// `tests/prop_assets.rs`, because `Primitive { mesh: 0, primitive: 0 }`
    /// on a multi-primitive model draws a fraction of it and reports nothing.
    /// Loading the primitive rather than the scene is what lets these land in
    /// the same `Handle<Mesh>` the massing used, so `spawn_slot` needs no new
    /// draw path; the cost is that a node transform is dropped at load, which
    /// is why `ci/import_meshy.py` bakes its scale into the vertices.
    pub fn load(server: &AssetServer) -> Self {
        let n = OCCUPANTS.iter().map(|o| *o as usize).max().unwrap_or(0) + 1;
        let pools = (0..n)
            .map(|i| match OCCUPANTS.iter().find(|o| **o as usize == i) {
                Some(o) => prop_models(*o)
                    .iter()
                    .map(|path| load_model(server, path))
                    .collect(),
                None => Vec::new(),
            })
            .collect();
        let tier = TIER_CRATE_GLB
            .iter()
            .map(|path| load_model(server, path))
            .collect();
        let roadside = ROADSIDE_GLB
            .iter()
            .map(|(_, path)| load_model(server, path))
            .collect();
        let pickup = PICKUP_GLB
            .iter()
            .map(|(_, path, _)| load_model(server, path))
            .collect();
        let cactus = CACTUS_GLB
            .iter()
            .map(|path| load_model(server, path))
            .collect();
        Self {
            pools,
            tier,
            roadside,
            pickup,
            cactus,
            stump: Some(load_model(server, STUMP_GLB)),
        }
    }

    /// The stump's model, or `None` for the generated taper.
    pub fn stump(&self) -> Option<(Handle<Mesh>, Handle<StandardMaterial>)> {
        self.stump.clone()
    }

    /// The pickup model for `o`, or `None` for the lump.
    pub fn pickup(&self, o: Occupant) -> Option<(Handle<Mesh>, Handle<StandardMaterial>)> {
        let i = PICKUP_GLB.iter().position(|(r, _, _)| *r == o)?;
        self.pickup.get(i).cloned()
    }

    /// Cactus model `i` of [`CACTUS_GLB`], or `None` for the generated one.
    pub fn cactus(&self, i: usize) -> Option<(Handle<Mesh>, Handle<StandardMaterial>)> {
        self.cactus.get(i).cloned()
    }

    /// The roadside model for `o`, or `None` for the massing.
    pub fn roadside(&self, o: Occupant) -> Option<(Handle<Mesh>, Handle<StandardMaterial>)> {
        let i = ROADSIDE_GLB.iter().position(|(r, _)| *r == o)?;
        self.roadside.get(i).cloned()
    }

    /// Keycard crate `tier`'s model, or `None` for the painted massing.
    pub fn tier_crate(&self, tier: usize) -> Option<(Handle<Mesh>, Handle<StandardMaterial>)> {
        self.tier.get(tier).cloned()
    }

    /// This occupant's variants, or an empty slice for the massing.
    pub fn pool(&self, o: Occupant) -> &[(Handle<Mesh>, Handle<StandardMaterial>)] {
        self.pools.get(o as usize).map_or(&[], |v| v.as_slice())
    }
}

/// Every occupant the sim can place. `Occupant` is not dense — it skips 8 on
/// purpose — so [`PropModels::load`] cannot walk discriminants and needs the
/// list. `tests/prop_assets.rs` holds it to the enum.
pub const OCCUPANTS: [Occupant; 31] = [
    Occupant::None,
    Occupant::Tree,
    Occupant::StoneNode,
    Occupant::MetalNode,
    Occupant::SulfurNode,
    Occupant::BerryBush,
    Occupant::Rock,
    Occupant::BarrelSlot,
    Occupant::CrateSlot,
    Occupant::CacheSlot,
    Occupant::HavenShelter,
    Occupant::WaystationCanopy,
    Occupant::GreenCrate,
    Occupant::BlueCrate,
    Occupant::EliteCrate,
    Occupant::OilBarrel,
    Occupant::RoadSign,
    Occupant::FoodCrate,
    Occupant::CarWreck,
    Occupant::TireStack,
    Occupant::Hemp,
    Occupant::Shrub,
    Occupant::StonePile,
    Occupant::WoodPile,
    Occupant::MetalPile,
    Occupant::SulfurPile,
    Occupant::MushroomPatch,
    Occupant::Cactus,
    Occupant::WildCorn,
    Occupant::WildPumpkin,
    Occupant::Vault,
];

/// The roadside junk's colours, row for row with the sim's box tables.
pub const ROAD_SIGN_HEX: [u32; 2] = [0x5f5f5c, 0xb8901f];
pub const CAR_WRECK_HEX: [u32; 3] = [0x6e3519, 0x5a2c16, 0x4a2412];

/// The mesh the client draws for one occupant, as a pure function.
///
/// **Extracted so the gate can ask the renderer's own question.** Before this,
/// every archetype's geometry was an expression inside `assets()`, reachable
/// only through `Assets<Mesh>` and therefore only from a running app — which
/// is why `OCCUPANT_R_M`'s doc in `sim_core` says, accurately, that "nothing
/// in the Rust workspace can see a triangle, so the asserts below prove only
/// that this file agrees with itself". `tests/greybox.rs` calls this and
/// counts vertices, which is the arithmetic `CLAUDE.md` says a frame may be
/// gated on.
///
/// `None` for the rows that are not one mesh: `Occupant::None`, `Tree`,
/// whose `CONIFER_POOL` variants are generated and gated one by one in
/// `tests/tree.rs` already, and the three plants, each a pool of leaves and
/// wood (`plants.rs`) with no volume to fit.
pub fn archetype_mesh(o: Occupant) -> Option<Mesh> {
    Some(match o {
        Occupant::None
        | Occupant::Tree
        | Occupant::BerryBush
        | Occupant::Hemp
        | Occupant::Shrub
        | Occupant::Cactus
        | Occupant::WildCorn
        | Occupant::WildPumpkin => return None,
        // One blob serves all three ore nodes; they differ by material only.
        Occupant::StoneNode | Occupant::MetalNode | Occupant::SulfurNode => {
            blob_mesh(1.0, 0.46, 0x51ed_270b, 0x9c968a, 2)
        }
        Occupant::Rock => blob_mesh(1.5, 0.52, 0x1b87_3593, 0x8e887c, 3),
        // The measured drum: 0.585 m across by 0.88 tall, so a radius of
        // 0.2925 and a full height of 0.88 — 1.5x taller than wide, which is
        // what a 55-gallon drum is. It drew 0.9 across by 0.95 tall until
        // 2026-08-18, the browser client's `CylinderGeometry(0.45, 0.45, 0.95)`
        // carried forward: near-spherical and ~44% too fat. The reference set's
        // `barrelroad` and Meshy's independent `auto_size` estimate agree on
        // the pair. The mesh could not move alone — `greybox.rs`'s
        // `every_drawn_archetype_fits_the_volume_the_sim_blocks` fails a mesh
        // narrower than the blocked volume by more than SLACK_R_M, because an
        // invisible collision skirt is a player passing through geometry — so
        // `OCCUPANT_R_M`/`OCCUPANT_TOP_M` moved in the same commit and the
        // replay golden moved with them.
        // Grown 12/11 on 2026-10-17 and a quarter more on 2026-10-20
        // (`terrain::OCCUPANT_R_M`).
        Occupant::BarrelSlot => Cylinder::new(0.3989, 1.2).mesh().resolution(10).build(),
        Occupant::CrateSlot | Occupant::GreenCrate | Occupant::BlueCrate | Occupant::EliteCrate => {
            boxes_mesh(&[([0., 0., 0.], [0.55, 0.4, 0.4], 0x6b5334)])
        }
        Occupant::CacheSlot => boxes_mesh(&[([0., 0., 0.], [0.45, 0.275, 0.35], 0x6a5940)]),
        Occupant::HavenShelter => boxes_mesh(&authored(&terrain::SHELTER_BOXES, &SHELTER_HEX)),
        Occupant::WaystationCanopy => {
            boxes_mesh(&authored(&terrain::WAYSTATION_CANOPY_BOXES, &CANOPY_HEX))
        }
        // The barrel's drum, painted red where it is drawn.
        Occupant::OilBarrel => Cylinder::new(0.3989, 1.2).mesh().resolution(10).build(),
        Occupant::RoadSign => boxes_mesh_with(
            &authored(&terrain::ROAD_SIGN_BOXES, &ROAD_SIGN_HEX),
            linear,
            1.0,
        ),
        Occupant::FoodCrate => boxes_mesh(&[([0., 0., 0.], [0.5, 0.2, 0.3], 0x8a6a3e)]),
        // The sealed vault's obsidian; its door is hung on it (`vault.rs`).
        Occupant::Vault => super::vault::block_mesh(),
        Occupant::CarWreck => boxes_mesh_with(
            &authored(&terrain::CAR_WRECK_BOXES, &CAR_WRECK_HEX),
            linear,
            1.0,
        ),
        Occupant::TireStack => Cylinder::new(0.42, terrain::TIRE_STACK_TOP_M)
            .mesh()
            .resolution(14)
            .build(),
        // The ground pickups: knee-high and passable. One lump for the
        // stone and the two ores, which differ by material like the nodes.
        Occupant::StonePile | Occupant::MetalPile | Occupant::SulfurPile => {
            blob_mesh(0.32, 0.4, 0x2c41_9e07, 0x9c968a, 1)
        }
        // Three logs, two under and one across the top.
        Occupant::WoodPile => boxes_mesh(&[
            ([0.0, 0.0, -0.13], [0.45, 0.11, 0.11], 0x7a5a3a),
            ([0.0, 0.0, 0.13], [0.45, 0.11, 0.11], 0x6e5034),
            ([0.0, 0.2, 0.0], [0.42, 0.1, 0.1], 0x80603e),
        ]),
        // Stems and caps.
        Occupant::MushroomPatch => boxes_mesh_with(
            &[
                ([0.0, 0.0, 0.0], [0.025, 0.06, 0.025], 0xe8e0cc),
                ([0.0, 0.07, 0.0], [0.08, 0.025, 0.08], 0x9a5a2e),
                ([0.14, -0.02, 0.06], [0.02, 0.04, 0.02], 0xe8e0cc),
                ([0.14, 0.03, 0.06], [0.06, 0.02, 0.06], 0xa8643a),
                ([-0.1, -0.03, 0.1], [0.018, 0.03, 0.018], 0xe8e0cc),
                ([-0.1, 0.01, 0.1], [0.05, 0.018, 0.05], 0x8e5028),
            ],
            linear,
            1.0,
        ),
    })
}

/// How far an archetype's mesh origin sits above the slot's ground — the
/// browser's `lift`, kept because these meshes are centred and a slot's `y` is
/// the surface.
///
/// **One table, read by the draw and by the gate.** `sim_core`'s
/// `OCCUPANT_TOP_M` documents every one of its rows as "lift + half-extent",
/// which is a claim about a number that lived only in `spawn_slot`'s match
/// arm; now the gate can evaluate it.
pub fn archetype_lift(o: Occupant) -> f32 {
    match o {
        Occupant::StoneNode | Occupant::MetalNode | Occupant::SulfurNode => 0.5,
        Occupant::Rock => 0.55,
        // The half-height, so the drum's base is the slot's ground and its
        // top is its own 1.2 m.
        Occupant::BarrelSlot => 0.6,
        Occupant::CrateSlot | Occupant::GreenCrate | Occupant::BlueCrate | Occupant::EliteCrate => {
            0.4
        }
        Occupant::CacheSlot => 0.275,
        Occupant::OilBarrel => 0.6,
        Occupant::FoodCrate => 0.2,
        Occupant::TireStack => terrain::TIRE_STACK_TOP_M * 0.5,
        // The box tables put ground at y = 0, like the authored structures.
        Occupant::RoadSign | Occupant::CarWreck | Occupant::Vault => 0.0,
        // The two authored structures and the tree stand on their own base:
        // their tables put ground at y = 0 rather than centring the mesh.
        Occupant::HavenShelter | Occupant::WaystationCanopy | Occupant::Tree => 0.0,
        // So do the plants (`plants.rs` builds them ground-rooted), which is
        // also the root height the foliage shader bends them from.
        Occupant::BerryBush
        | Occupant::Hemp
        | Occupant::Shrub
        | Occupant::Cactus
        | Occupant::WildCorn
        | Occupant::WildPumpkin => 0.0,
        // Centred meshes sat on the ground.
        Occupant::StonePile | Occupant::MetalPile | Occupant::SulfurPile => 0.1,
        Occupant::WoodPile => 0.11,
        Occupant::MushroomPatch => 0.06,
        Occupant::None => 0.0,
    }
}

/// A box massing, for the two authored structures. Each entry is
/// `(centre, half-extent, hex)`.
///
/// Half a tile per metre — planks and field stone read at a coarser scale
/// than granite grain, and a box massing has flat metre-scale faces where a
/// tight repeat would be visible tiling (`ART.md` rule 7). Mean-1 tint,
/// because every massing on this path wears a photograph.
pub(super) fn boxes_mesh(parts: &[([f32; 3], [f32; 3], u32)]) -> Mesh {
    boxes_mesh_with(parts, tint1, 0.5)
}

/// The same massing, with the two things a textured prop and an untextured
/// one cannot share.
///
/// **The colour function is not a convenience, it is a correctness split, and
/// it cost a capture to find.** `tint1` divides the authored hex by its own
/// luma, so what reaches the vertex is a mean-1 *modulation* of a photograph
/// — exactly right for a shelter wearing a granite map, and it renders
/// **near-white** on a material with no texture behind it. The pig shipped
/// that way for one build and read as a pale ghost in the frame while every
/// gate stayed green, because no gate in this repo looks at a colour. An
/// untextured massing passes `linear` and carries its own albedo.
pub(super) fn boxes_mesh_with(
    parts: &[([f32; 3], [f32; 3], u32)],
    colour: fn(u32) -> [f32; 3],
    tiles_per_m: f32,
) -> Mesh {
    let mut s = Soup::tiling(tiles_per_m);
    for (c, h, hex) in parts {
        let c = Vec3::from_array(*c);
        let h = Vec3::from_array(*h);
        let base = colour(*hex);
        let corner = |sx: f32, sy: f32, sz: f32| c + Vec3::new(h.x * sx, h.y * sy, h.z * sz);
        // Six faces, each two triangles, each face at its own value so the
        // massing reads as a solid rather than a silhouette.
        let faces: [([Vec3; 4], f32); 6] = [
            (
                [
                    corner(-1., -1., 1.),
                    corner(1., -1., 1.),
                    corner(1., 1., 1.),
                    corner(-1., 1., 1.),
                ],
                0.95,
            ),
            (
                [
                    corner(1., -1., -1.),
                    corner(-1., -1., -1.),
                    corner(-1., 1., -1.),
                    corner(1., 1., -1.),
                ],
                0.78,
            ),
            (
                [
                    corner(1., -1., 1.),
                    corner(1., -1., -1.),
                    corner(1., 1., -1.),
                    corner(1., 1., 1.),
                ],
                0.88,
            ),
            (
                [
                    corner(-1., -1., -1.),
                    corner(-1., -1., 1.),
                    corner(-1., 1., 1.),
                    corner(-1., 1., -1.),
                ],
                0.84,
            ),
            (
                [
                    corner(-1., 1., 1.),
                    corner(1., 1., 1.),
                    corner(1., 1., -1.),
                    corner(-1., 1., -1.),
                ],
                1.0,
            ),
            (
                [
                    corner(-1., -1., -1.),
                    corner(1., -1., -1.),
                    corner(1., -1., 1.),
                    corner(-1., -1., 1.),
                ],
                0.62,
            ),
        ];
        for (q, v) in faces {
            let col = move |_: Vec3| [base[0] * v, base[1] * v, base[2] * v, 1.0];
            s.tri(q[0], q[1], q[2], col, None, 0.0);
            s.tri(q[0], q[2], q[3], col, None, 0.0);
        }
    }
    s.mesh()
}

/// Build the shared mesh and material pool.
///
/// `images` is here for exactly one thing: the two canopy cards, which are
/// compiled into the binary rather than loaded (`tree::needle_image`,
/// `tree::leaf_image`), so they cannot go missing from a build.
pub fn assets(
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
    maps: &super::textures::PropMaps,
    // **The handle, not an `AssetServer`.** The atlas is a single RGBA cutout
    // rather than a PBR set, so it does not belong in `PropMaps` beside the
    // four-map roles; and taking the loaded handle instead of the loader keeps
    // this function callable with no filesystem, which is what puts five
    // renderer-tier suites in the tier that runs headless. They pass
    // `Handle::default()` — an unresolved handle, exactly as `MapSet::default`
    // documents for the same reason.
    bush_card: Handle<Image>,
    // The fern atlas the scenery ferns wear, `bush_card`'s way.
    fern_card: Handle<Image>,
    // The two authored sites' generated models, or `Default` for the box
    // massing — same reason as `bush_card` one line up.
    models: PropModels,
) -> PropAssets {
    // `foliage` was the only untinted-`surface` caller and is pooled now, so
    // the single-handle constructor went with it. `photo` stays: five classes
    // still take one handle apiece.
    // Once per tint. `base_color` is the mean-1 grey multiplier
    // `ART.md` §7 asks a colour modifier to be — never a hue, which would fight
    // the identity work the maps were measured into.
    let surface_pool = |rough: f32, refl: f32, materials: &mut Assets<StandardMaterial>| {
        tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                perceptual_roughness: rough,
                reflectance: refl,
                ..default()
            })
        })
    };
    // The same, wearing a photograph. `base_color` stays WHITE and no gain is
    // applied: all five sources measured inside `ALBEDO_LUMA_BAND` off the raw
    // file, so the map ships its colour whole and the mesh's vertex colour is
    // a mean-1 field over it (`textures::PropMaps` has the table).
    let photo = |m: &super::textures::MapSet,
                 rough: f32,
                 refl: f32,
                 materials: &mut Assets<StandardMaterial>| {
        materials.add(StandardMaterial {
            base_color: Color::WHITE,
            base_color_texture: Some(m.albedo.clone()),
            normal_map_texture: Some(m.normal.clone()),
            // The roughness maps stay unwired: `metallic_roughness_texture`
            // is a glTF-packed ORM slot whose B channel is METALLIC, and these
            // sources are greyscale roughness jpgs, so binding one here would
            // make every prop a half-metal. It needs an ORM packing step, not
            // a slot assignment. **The occlusion slot is a different question**
            // and is wired below: `occlusion_texture` is its own binding and
            // takes a greyscale map directly.
            occlusion_texture: m.ao.clone(),
            perceptual_roughness: rough,
            reflectance: refl,
            ..default()
        })
    };
    // …and once per tint, for the classes with hundreds of instances in a
    // frame. See [`TINT_POOL`].
    let photo_pool = |m: &super::textures::MapSet,
                      rough: f32,
                      refl: f32,
                      materials: &mut Assets<StandardMaterial>| {
        tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(m.albedo.clone()),
                normal_map_texture: Some(m.normal.clone()),
                occlusion_texture: m.ao.clone(),
                perceptual_roughness: rough,
                reflectance: refl,
                ..default()
            })
        })
    };
    // One generated conifer per pool entry, split into its two halves — and
    // its far hull, built from the pair BEFORE the meshes are handed to the
    // asset server, because the hull is a measurement of them.
    let conifers: Vec<(Handle<Mesh>, Handle<Mesh>, Handle<Mesh>)> = (0..tree::CONIFER_POOL)
        .map(|v| {
            let (bark, needles) = tree::conifer(v);
            let far = tree::impostor_of(&bark, &needles, v);
            (meshes.add(bark), meshes.add(needles), meshes.add(far))
        })
        .collect();
    let needle_map = images.add(tree::needle_image());
    let leaf_map = images.add(tree::leaf_image());
    let hemp_map = images.add(plants::hemp_leaf_image());
    let hemp: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (stalk, leaves) = plants::hemp(v);
            (meshes.add(stalk), meshes.add(leaves))
        })
        .collect();
    let corn: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (stalk, leaves) = plants::corn_stalk(v);
            (meshes.add(stalk), meshes.add(leaves))
        })
        .collect();
    let pumpkin: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (vine, leaves) = plants::pumpkin_vine(v);
            (meshes.add(vine), meshes.add(leaves))
        })
        .collect();
    let pumpkin_map = images.add(plants::pumpkin_leaf_image());
    let ferns: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (wood, leaves) = plants::fern(v);
            (meshes.add(wood), meshes.add(leaves))
        })
        .collect();
    let junipers: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (wood, leaves) = plants::juniper(v);
            (meshes.add(wood), meshes.add(leaves))
        })
        .collect();
    let frond_map = images.add(plants::frond_image());
    let (palm_bark_map, palm_bark_normal) = {
        let (a, n) = tree::palm_bark_images();
        (images.add(a), images.add(n))
    };
    let cycads: Vec<(Handle<Mesh>, Handle<Mesh>)> = (0..PLANT_POOL as u32)
        .map(|v| {
            let (wood, leaves) = plants::cycad(v);
            (meshes.add(wood), meshes.add(leaves))
        })
        .collect();
    // Hoisted out of the literal below because the two site rows fall back to
    // them: a `photo(...)` written twice would be two materials wearing one
    // photograph, and the second would be invisible to `tests/fresnel.rs`'s
    // by-name sweep.
    let wood = photo(&maps.wood, 0.85, fresnel::DIELECTRIC, materials);
    // The haven pad and the waystation ARE built, so they get the masonry —
    // this is the identity that map was sourced for (`MANIFEST.md`: "the
    // identity ART asks for, not brick").
    let stone = photo(&maps.stone, 0.82, fresnel::DIELECTRIC, materials);
    let stump = models
        .stump()
        .unwrap_or_else(|| (meshes.add(stump_mesh()), wood.clone()));
    PropAssets {
        pines: conifers.iter().map(|(b, _, _)| b.clone()).collect(),
        needles: conifers.iter().map(|(_, n, _)| n.clone()).collect(),
        impostors: conifers.iter().map(|(_, _, f)| f.clone()).collect(),
        cards: None,
        // Subdivision levels are picked per role against how close a player
        // gets and how many stand in a ring, not uniformly. 20·4^sub
        // triangles: the boulder is 1,280, the nodes 320, the bush 320.
        // `RENDER.md` §6's 1.5 M ceiling is browser-era and the conifer is
        // what actually presses it — a full scatter ring of rocks at 1,280 is
        // tens of thousands, which is not the budget's problem.
        // Jitter is up from 0.28/0.32 with the frequency drop above: at the
        // old amplitude a low-frequency lobe is a bulge, not a shape.
        blob: meshes.add(archetype_mesh(Occupant::StoneNode).expect("node mesh")),
        boulder: meshes.add(archetype_mesh(Occupant::Rock).expect("boulder mesh")),
        stump: stump.0,
        stump_material: stump.1,
        barrel: meshes.add(archetype_mesh(Occupant::BarrelSlot).expect("barrel mesh")),
        crate_box: meshes.add(archetype_mesh(Occupant::CrateSlot).expect("crate mesh")),
        cache_box: meshes.add(archetype_mesh(Occupant::CacheSlot).expect("cache mesh")),
        road_sign: meshes.add(archetype_mesh(Occupant::RoadSign).expect("sign mesh")),
        food_box: meshes.add(archetype_mesh(Occupant::FoodCrate).expect("food box mesh")),
        vault: meshes.add(archetype_mesh(Occupant::Vault).expect("vault mesh")),
        car_wreck: meshes.add(archetype_mesh(Occupant::CarWreck).expect("car mesh")),
        tire_stack: meshes.add(archetype_mesh(Occupant::TireStack).expect("tyre mesh")),
        pile: meshes.add(archetype_mesh(Occupant::StonePile).expect("pile mesh")),
        wood_pile: meshes.add(archetype_mesh(Occupant::WoodPile).expect("wood pile mesh")),
        mushrooms: meshes.add(archetype_mesh(Occupant::MushroomPatch).expect("mushroom mesh")),
        vault_stone: materials.add(StandardMaterial {
            base_color: Color::srgb(0.13, 0.13, 0.15),
            perceptual_roughness: 0.42,
            ..default()
        }),
        painted: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.8,
            metallic: 0.3,
            ..default()
        }),
        oil_red: materials.add(StandardMaterial {
            base_color: Color::srgb(0.55, 0.09, 0.06),
            perceptual_roughness: 0.55,
            metallic: 0.5,
            ..default()
        }),
        rubber: materials.add(StandardMaterial {
            base_color: Color::srgb(0.035, 0.035, 0.04),
            perceptual_roughness: 0.92,
            ..default()
        }),
        // Both authored structures fall back to the sim's own box tables —
        // see the `authored` block above for what mirroring them by hand
        // cost, and `site_asset` for why the massing stays rather than being
        // deleted once a model exists.
        shelter: models
            .pool(Occupant::HavenShelter)
            .first()
            .map(|(m, _)| m.clone())
            .unwrap_or_else(|| {
                meshes.add(archetype_mesh(Occupant::HavenShelter).expect("shelter mesh"))
            }),
        canopy: models
            .pool(Occupant::WaystationCanopy)
            .first()
            .map(|(m, _)| m.clone())
            .unwrap_or_else(|| {
                meshes.add(archetype_mesh(Occupant::WaystationCanopy).expect("canopy mesh"))
            }),
        // The scatter pools, kept whole rather than resolved here: which
        // variant a slot draws is a per-slot question and `spawn_slot` is
        // where the slot is. Empty on a headless build, and `spawn_slot`'s
        // fallback arm is then bit-identical to what it was.
        rocks: models.pool(Occupant::Rock).to_vec(),
        node_models: [
            models.pool(Occupant::StoneNode).first().cloned(),
            models.pool(Occupant::MetalNode).first().cloned(),
            models.pool(Occupant::SulfurNode).first().cloned(),
        ],
        small_models: [
            models.pool(Occupant::BarrelSlot).first().cloned(),
            models.pool(Occupant::CrateSlot).first().cloned(),
            models.pool(Occupant::CacheSlot).first().cloned(),
        ],
        tier_models: [0, 1, 2].map(|i| models.tier_crate(i)),
        roadside_models: ROADSIDE_GLB.map(|(o, _)| models.roadside(o)),
        pickup_models: PICKUP_GLB.map(|(o, _, _)| models.pickup(o)),
        cactus_models: [0, 1].map(|i| models.cactus(i)),
        tier_crates: [
            Color::srgb(0.22, 0.55, 0.28),
            Color::srgb(0.20, 0.36, 0.78),
            Color::srgb(0.62, 0.14, 0.12),
        ]
        .map(|c| {
            materials.add(StandardMaterial {
                base_color: c,
                metallic: 0.6,
                perceptual_roughness: 0.45,
                ..default()
            })
        }),
        foliage: surface_pool(0.86, fresnel::DIELECTRIC, materials),
        shrub_leaves: [false, true]
            .into_iter()
            .flat_map(|tall| (0..PLANT_POOL as u32).map(move |v| (v, tall)))
            .map(|(v, tall)| meshes.add(plants::shrub_leaves(v, tall)))
            .collect(),
        shrub_wood: [false, true]
            .into_iter()
            .flat_map(|tall| (0..PLANT_POOL as u32).map(move |v| (v, tall)))
            .map(|(v, tall)| meshes.add(plants::shrub_wood(v, tall)))
            .collect(),
        berry_leaves: (0..PLANT_POOL as u32)
            .map(|v| meshes.add(plants::berry_leaves(v)))
            .collect(),
        berry_wood: (0..PLANT_POOL as u32)
            .map(|v| meshes.add(plants::berry_wood(v)))
            .collect(),
        berry_fruit: [true, false]
            .into_iter()
            .flat_map(|red| (0..PLANT_POOL as u32).map(move |v| (v, red)))
            .map(|(v, red)| meshes.add(plants::berries(v, red)))
            .collect(),
        hemp_leaves: hemp.iter().map(|(_, l)| l.clone()).collect(),
        hemp_stalk: hemp.iter().map(|(s, _)| s.clone()).collect(),
        corn_stalk: corn.iter().map(|(s, _)| s.clone()).collect(),
        corn_leaves: corn.iter().map(|(_, l)| l.clone()).collect(),
        corn_ears: meshes.add(wild_corn_ears()),
        pumpkin_vine: pumpkin.iter().map(|(s, _)| s.clone()).collect(),
        pumpkin_leaves: pumpkin.iter().map(|(_, l)| l.clone()).collect(),
        pumpkin_fruit: meshes.add(wild_pumpkins()),
        fern_leaves: ferns.iter().map(|(_, l)| l.clone()).collect(),
        fern_wood: ferns.iter().map(|(w, _)| w.clone()).collect(),
        juniper_leaves: junipers.iter().map(|(_, l)| l.clone()).collect(),
        juniper_wood: junipers.iter().map(|(w, _)| w.clone()).collect(),
        dead_wood: (0..PLANT_POOL as u32)
            .map(|v| meshes.add(plants::dead_scrub(v)))
            .collect(),
        desert_rock: models
            .pool(Occupant::Rock)
            .iter()
            .chain(models.pool(Occupant::StoneNode))
            .chain(models.pool(Occupant::SulfurNode))
            .map(|(_, m)| (m.clone(), DESERT_ROCK_TINT))
            .chain(
                models
                    .pool(Occupant::MetalNode)
                    .iter()
                    .map(|(_, m)| (m.clone(), DESERT_METAL_TINT)),
            )
            .chain(
                models
                    .pickup(Occupant::StonePile)
                    .map(|(_, m)| (m, DESERT_STONE_TINT)),
            )
            .map(|(m, tint)| (m, materials.add(StandardMaterial::default()), tint, false))
            .collect(),
        cycad_leaves: cycads.iter().map(|(_, l)| l.clone()).collect(),
        cycad_wood: cycads.iter().map(|(w, _)| w.clone()).collect(),
        cactus: (0..PLANT_POOL as u32)
            .map(|v| meshes.add(plants::cactus(v)))
            .collect(),
        flower_heads: (0..plants::FLOWER_PALETTES as u32)
            .flat_map(|p| (0..PLANT_POOL as u32).map(move |v| (v, p)))
            .map(|(v, p)| meshes.add(plants::wildflowers(v, p).0))
            .collect(),
        flower_base: (0..PLANT_POOL as u32)
            .map(|v| meshes.add(plants::wildflowers(v, 0).1))
            .collect(),
        fern_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(fern_card.clone()),
                perceptual_roughness: 0.9,
                reflectance: fresnel::DIELECTRIC,
                alpha_mode: AlphaMode::Mask(super::clutter::CARD_ALPHA_CUT),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        juniper_leaf: tint_pool().map(|v| {
            // The needle card's mean-1 photograph, as `needle` wears it.
            let v = v * tree::NEEDLE_MAP_GAIN;
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(needle_map.clone()),
                perceptual_roughness: 0.9,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                alpha_mode: AlphaMode::Mask(BUSH_CARD_ALPHA_CUT),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        palm_bark: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(palm_bark_map.clone()),
                normal_map_texture: Some(palm_bark_normal.clone()),
                perceptual_roughness: 0.92,
                reflectance: fresnel::DIELECTRIC,
                ..default()
            })
        }),
        palm_frond: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(frond_map.clone()),
                perceptual_roughness: 0.8,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                alpha_mode: AlphaMode::Mask(0.5),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        cycad_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(frond_map.clone()),
                perceptual_roughness: 0.8,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                alpha_mode: AlphaMode::Mask(BUSH_CARD_ALPHA_CUT),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        flower: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.6,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        hemp_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(hemp_map.clone()),
                perceptual_roughness: 0.92,
                reflectance: fresnel::DIELECTRIC,
                // The canopy's dulled sheen: a hemp leaf faces the sky, and at
                // full specular it caught so much of it the green washed out
                // to mint.
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                alpha_mode: AlphaMode::Mask(BUSH_CARD_ALPHA_CUT),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        corn_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                perceptual_roughness: 0.9,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        pumpkin_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(pumpkin_map.clone()),
                perceptual_roughness: 0.9,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                alpha_mode: AlphaMode::Mask(BUSH_CARD_ALPHA_CUT),
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        corn_ear: materials.add(StandardMaterial {
            base_color: Color::linear_rgb(0.62, 0.42, 0.04),
            perceptual_roughness: 0.55,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        pumpkin_skin: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.5,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        plant_wood: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.85,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        hemp_wood: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.8,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        berry: materials.add(StandardMaterial {
            base_color: Color::WHITE,
            perceptual_roughness: 0.32,
            reflectance: fresnel::DIELECTRIC,
            ..default()
        }),
        bush_leaf: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                // The tint is a mean-1 grey over the photograph's own colour,
                // never a hue — `textures::PropMaps` states the law.
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(bush_card.clone()),
                perceptual_roughness: 0.88,
                reflectance: fresnel::DIELECTRIC,
                alpha_mode: AlphaMode::Mask(BUSH_CARD_ALPHA_CUT),
                // You see the underside of every leaf you stand beside, and a
                // bush is short enough that you always do.
                cull_mode: None,
                double_sided: true,
                ..default()
            })
        }),
        needle: tint_pool().map(|v| {
            // The card is a mean-normalised photograph stored at
            // `1 / NEEDLE_MAP_GAIN` (`tree::needle_image`).
            let v = v * tree::NEEDLE_MAP_GAIN;
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(needle_map.clone()),
                perceptual_roughness: 0.90,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                // Cards are two-sided by construction — you see the underside of
                // every branch you stand beneath, and `ART.md` §5 calls that face
                // the one every judge catches.
                cull_mode: None,
                // 0.5 against a mask whose alpha ramps to the needle's edge. Not
                // defaulted anywhere: `props.js` mutation-tested a `|| 0.3`
                // fallback and found it silently restored an opaque hull.
                alpha_mode: AlphaMode::Mask(0.5),
                // Needles are thin and the sun is behind half of them. Without
                // this the canopy's lit side is the only side that reads.
                double_sided: true,
                ..default()
            })
        }),
        leaf: tint_pool().map(|v| {
            // A mean-normalised photo too, stored at `1 / LEAF_MAP_GAIN`.
            let v = v * tree::LEAF_MAP_GAIN;
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v, v, v),
                base_color_texture: Some(leaf_map.clone()),
                perceptual_roughness: 0.90,
                reflectance: fresnel::DIELECTRIC,
                specular_tint: Color::linear_rgb(
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                    tree::CANOPY_SPECULAR_TINT,
                ),
                cull_mode: None,
                // The same cutoff as the needle's, held to the card by the
                // same gate (`tests/tree.rs`, the mip-chain coverage test).
                alpha_mode: AlphaMode::Mask(0.5),
                double_sided: true,
                ..default()
            })
        }),
        // ── The photographs. Every one of these was a flat `base_color` and
        // a roughness scalar until now, which is `ART.md` rule 1 broken on
        // every non-ground surface in the frame.
        //
        // The three ore nodes share the GRANITE map and differ by ROUGHNESS
        // rather than by hue: they are one rock with a different mineral in
        // it, and a node's identity is the glint it gives back. A per-ore
        // albedo is a real want and a sourcing question rather than a code one
        // — there is no sulfur map here.
        //
        // **That identity used to be spelled in `reflectance` and could not
        // work.** The three sat at 0.24/0.42/0.22, i.e. F0 0.9%/2.8%/0.8%, all
        // far under a dielectric's 4% — so the channel carrying the difference
        // had almost no energy in it, and the roughness that shapes the lobe
        // had nothing to shape (`render::fresnel`). Every rock is a dielectric
        // at 4% now and the split moved to the channel that can express it:
        // 0.80 for granite against 0.55 for the metal-bearing node is a wide
        // gap that reads for the first time.
        //
        // **`stone` is deliberately not one of them, and the capture is why.**
        // `Bricks089` is photoscanned stacked FIELD STONE — mortar joints and
        // courses — and the first cut put it on the stone node because the
        // names matched. A 2 m sphere wrapped in coursed masonry reads as a
        // buried castle wall, not as an outcrop: it was the most conspicuous
        // thing in the frame and it was conspicuous because the map is good.
        // Masonry belongs on something a player BUILT (`structures.rs`), and
        // a natural rock face is granite whatever the ore in it.
        rock: photo_pool(&maps.rock, 0.88, fresnel::DIELECTRIC, materials),
        ore_stone: photo(&maps.rock, 0.80, fresnel::DIELECTRIC, materials),
        ore_metal: photo(&maps.metal, 0.55, fresnel::METAL_DIELECTRIC, materials),
        ore_sulfur: photo(&maps.rock, 0.78, fresnel::DIELECTRIC, materials),
        wood: wood.clone(),
        metal: photo(&maps.metal, 0.50, fresnel::METAL_DIELECTRIC, materials),
        stone: stone.clone(),
        // A generated model brings its own baked PBR set, so a row that
        // overrides the mesh overrides the material with it — otherwise the
        // model draws wearing the massing's tiled photograph and its own
        // albedo is loaded and discarded. The fallbacks are the two the
        // massing wore, and they fall back TOGETHER with the mesh above.
        shelter_mat: models
            .pool(Occupant::HavenShelter)
            .first()
            .map(|(_, m)| m.clone())
            .unwrap_or_else(|| stone.clone()),
        canopy_mat: models
            .pool(Occupant::WaystationCanopy)
            .first()
            .map(|(_, m)| m.clone())
            .unwrap_or_else(|| wood.clone()),
        // The conifer's trunk. `ART.md` §5 asks for fissures running UP the
        // trunk, and this is the one prop that needed no UV work at all to get
        // them: `bevy_procedural_tree` emits `ATTRIBUTE_UV_0` cylindrically —
        // u around the ring, v along the branch — so a bark map lands with its
        // grain already pointing the right way. Before this the bark half of
        // every tree wore `foliage`, an untextured white surface.
        bark: photo_pool(&maps.bark, 0.92, fresnel::DIELECTRIC, materials),
        // Birch bark is papery and has a dull sheen where pine's is all
        // fissure, so it is a touch less rough.
        birch: photo_pool(&maps.birch, 0.80, fresnel::DIELECTRIC, materials),
        // Burnt: the pine's photograph at a fraction of its value with a cold
        // green-black cast, and the dull sheen of char.
        charred: tint_pool().map(|v| {
            materials.add(StandardMaterial {
                base_color: Color::linear_rgb(v * FEL_CHAR[0], v * FEL_CHAR[1], v * FEL_CHAR[2]),
                base_color_texture: Some(maps.bark.albedo.clone()),
                normal_map_texture: Some(maps.bark.normal.clone()),
                occlusion_texture: maps.bark.ao.clone(),
                perceptual_roughness: 0.95,
                reflectance: fresnel::DIELECTRIC,
                ..default()
            })
        }),
    }
}

/// Corruption at which a tree is a snag: bark burnt black and no crown at all
/// (`spawn_slot`, and the far cards leave it out). The sim's tree is the same
/// tree — the same trunk it blocks and the same wood it pays. **(knob)**
pub const FEL_SNAG_AT: f32 = 0.45;

/// What a rock or ore model's colour is multiplied by in the desert: its
/// granite warmed to the reference's sandstone at the same luminance
/// (`ground_splat::DESERT_ROCK_ALBEDO`'s reason). The models' photographs
/// are pale already, and lifted (1.75, 1.4, 1.0) a stone node burnt out to a
/// white dome. **(knob)**
pub const DESERT_ROCK_TINT: [f32; 3] = [1.2, 1.0, 0.76];

/// …and a metal node's: its model is pale already, and lifted with the rest
/// it stood on the sand as a white dome. Darker, the reference's dark
/// metal-ore rock. **(knob)**
pub const DESERT_METAL_TINT: [f32; 3] = [0.6, 0.55, 0.5];

/// …and a loose stone pickup's (`PICKUP_GLB`): its pale grey photo, at
/// 2.4× in full desert sun, read as a white egg on the sand. Darker and
/// warm, a lump of the sandstone round it. **(knob)**
pub const DESERT_STONE_TINT: [f32; 3] = [0.78, 0.64, 0.47];

/// The aridity a rock goes to sandstone at, and the spread of the line: a
/// rock's own roll moves it within this band, so the desert's edge is a
/// scatter of both rather than a line drawn through the boulders. **(knob)**
pub const DESERT_ROCK_ARID: (f32, f32) = (0.3, 0.4);

/// Whether the tree (or shrub) at `t` stands dead in the spread `now`: the
/// one question the spawn, the ring's wither and the far cards all ask, so
/// the same moment always gives the same answer and nothing churns.
pub fn snag_of(now: Option<&sim_core::blight::Now>, t: &TreeTap) -> bool {
    dead_at(
        t.shrub,
        t.y,
        super::blight::live_fel(now, t.x, t.z, t.y, t.n),
    )
}

/// What a snag's bark is multiplied by, linear: burnt nearly black, a green
/// cast where the Verdigris' glow has been on it. **(knob)**
const FEL_CHAR: [f32; 3] = [0.30, 0.33, 0.30];

/// Spawn the scatter for the near ring, one chunk per frame.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    mut ring: ResMut<PropRing>,
    mut store: Local<Option<PropAssets>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    maps: Res<super::textures::PropMaps>,
    server: Res<AssetServer>,
    world: Res<WorldId>,
    eye: Res<Eye>,
    lod: Res<tree::TreeLod>,
    cards: Option<Res<super::far_trees::TreeCards>>,
    foliage: Option<ResMut<super::foliage::Foliages>>,
    blight: Option<Res<super::blight::Blight>>,
) {
    let fresh = store.is_none();
    let a = store.get_or_insert_with(|| {
        let card = server.load_with_settings(BUSH_CARD_ATLAS, super::textures::atlas(true));
        let fern =
            server.load_with_settings(super::clutter::FERN_ATLAS, super::textures::atlas(true));
        let models = PropModels::load(&server);
        assets(
            &mut meshes,
            &mut materials,
            &mut images,
            &maps,
            card,
            fern,
            models,
        )
    });
    a.fill_twins(&mut materials);
    if a.cards.is_none() {
        if let Some(c) = cards.as_ref() {
            a.cards = Some(RingCards {
                meshes: c.ring_meshes.clone(),
                bounds: c.ring_bounds.clone(),
                materials: c.ring_materials.clone(),
            });
        }
    }
    // The near trees and the bush leaves sway (`foliage.rs`): their meshes
    // are spawned wearing these, and swapped to the foliage twin the frame
    // they land.
    if fresh {
        if let Some(mut f) = foliage {
            use super::foliage::Kind;
            for (pool, kind) in [
                (&a.bark, Kind::Bark),
                (&a.birch, Kind::Bark),
                (&a.needle, Kind::Needle),
                (&a.leaf, Kind::Leaf),
                (&a.bush_leaf, Kind::BushLeaf),
                (&a.hemp_leaf, Kind::HempLeaf),
                // Corn's straps are solid and bend with its stalk; the
                // pumpkin's leaves are cards, on hemp's bend.
                (&a.corn_leaf, Kind::HempStem),
                (&a.pumpkin_leaf, Kind::HempLeaf),
                // A fern's fronds are soft, on hemp's bend; a low pine is a
                // woody mound, on the shrub's.
                (&a.fern_leaf, Kind::HempLeaf),
                (&a.juniper_leaf, Kind::BushLeaf),
                (&a.cycad_leaf, Kind::BushLeaf),
                (&a.palm_frond, Kind::Needle),
                (&a.palm_bark, Kind::Bark),
            ] {
                for h in pool {
                    f.register(h, kind);
                }
            }
            f.register(&a.plant_wood, Kind::Stem);
            f.register(&a.hemp_wood, Kind::HempStem);
            f.register(&a.berry, Kind::Stem);
            f.register(&a.flower, Kind::HempStem);
        }
    }

    let cx = (eye.pos.x / CHUNK_M).floor() as i32;
    let cz = (eye.pos.z / CHUNK_M).floor() as i32;

    // The spread moved (`render/blight.rs`): every chunk holding a tree it
    // has since killed is built again, in the ring's own one-a-frame budget.
    let now = blight.as_deref().and_then(|b| b.now);
    if ring.seen != now {
        ring.seen = now;
        ring.wither(|t| snag_of(now.as_ref(), t));
    }

    let mut dropped = 0usize;
    let PropRing { built, leaving, .. } = &mut *ring;
    built.retain(|(bx, bz), c| {
        if dropped >= 1 || ((*bx - cx).abs() <= NEAR_RADIUS && (*bz - cz).abs() <= NEAR_RADIUS) {
            return true;
        }
        dropped += 1;
        if (*bx - cx).abs() <= OUTER_RADIUS && (*bz - cz).abs() <= OUTER_RADIUS {
            // The outer ring's now: it stands until that ring builds the key.
            let taps = std::mem::take(&mut c.taps);
            if let Some(old) = leaving.insert(
                (*bx, *bz),
                Chunk {
                    e: c.e,
                    taps,
                    stale: true,
                },
            ) {
                commands.entity(old.e).despawn();
            }
        } else {
            commands.entity(c.e).despawn();
        }
        false
    });
    leaving.retain(|(bx, bz), c| {
        if (*bx - cx).abs() <= OUTER_RADIUS && (*bz - cz).abs() <= OUTER_RADIUS {
            return true;
        }
        commands.entity(c.e).despawn();
        false
    });

    let mut built_near = 0usize;
    for dz in -NEAR_RADIUS..=NEAR_RADIUS {
        for dx in -NEAR_RADIUS..=NEAR_RADIUS {
            let key = (cx + dx, cz + dz);
            if ring.built.get(&key).is_some_and(|c| !c.stale) {
                continue;
            }
            if built_near >= super::stream_boost() {
                return;
            }
            // **The hand-off.** A chunk the player has walked into may still
            // be the outer ring's — one hull per tree, no `VisibilityRange`,
            // never culled — and this frame builds the four-entity tree on
            // the same cells. Take the hull chunk down here, in the same
            // frame, or the two stand together: an opaque faceted dome over
            // every real tree, at arm's length, on both targets, in every
            // chunk entered after spawn. That was the operator's 2026-09-13
            // frame, and it had been true since the outer ring landed
            // (`tests/ring_handoff.rs`). Same frame, so there is never a
            // frame with both; one despawn beside one build is inside the
            // budget the ground pays every frame.
            if let Some(hulls) = ring.outer.remove(&key) {
                commands.entity(hulls.e).despawn();
            }
            if let Some(old) = ring.leaving.remove(&key) {
                commands.entity(old.e).despawn();
            }
            let parent = commands
                .spawn((
                    super::WorldEntity,
                    Transform::IDENTITY,
                    Visibility::default(),
                ))
                .id();
            // A 64 m chunk is exactly 8 scatter cells a side (CELL_SIZE 8 m).
            let cells = (CHUNK_M / terrain::CELL_SIZE) as i32;
            // One memo for the chunk's 64 cells: each is a `ground` tap and a
            // four-tap slope fan inside 8 m, so they share nearly every corner.
            // Bit-identical — `sim-core/tests/lattice.rs` holds the two forms
            // of `scatter` equal field for field.
            let mut lat = terrain::Lattice::new();
            let mut taps = Vec::new();
            for iz in 0..cells {
                for ix in 0..cells {
                    let cell_x = key.0 * cells + ix;
                    let cell_z = key.1 * cells + iz;
                    let slot = terrain::scatter_memo(
                        &mut lat,
                        world.seed,
                        &world.table,
                        &world.haven,
                        cell_x,
                        cell_z,
                    );
                    if slot.occupant == Occupant::None {
                        continue;
                    }
                    // How deep the spread stands at a tree or a shrub now:
                    // what kills the one and dries the other. Each keeps its
                    // tap, so the next moment can ask again.
                    let mut fel = 0.0;
                    if matches!(slot.occupant, Occupant::Tree | Occupant::Shrub) {
                        let n = terrain::fel_wander_memo(&mut lat, world.seed, slot.x, slot.z);
                        fel = super::blight::live_fel(now.as_ref(), slot.x, slot.z, slot.y, n);
                        taps.push(TreeTap::of(&slot, n, fel));
                    }
                    // `cell_key` is `sim_core::gather`'s own, not a second
                    // copy: the client's mirror is keyed by it and a renderer
                    // that packed its own would silently never match.
                    let key = cell_key(cell_x as u16, cell_z as u16);
                    spawn_slot(&mut commands, parent, a, world.seed, &slot, key, &lod, fel);
                }
            }
            // A withered chunk's old trees go in the flush that stands the
            // new ones up.
            let built = Chunk {
                e: parent,
                taps,
                stale: false,
            };
            if let Some(old) = ring.built.insert(key, built) {
                commands.entity(old.e).despawn();
            }
            // One chunk of scatter per frame, same budget as the ground.
            built_near += 1;
        }
    }
    if built_near > 0 {
        return;
    }

    // ── The outer ring ──────────────────────────────────────────────────
    //
    // Reached only once the near ring is complete, because the `return` above
    // fires on every frame that built a near chunk. That ordering is the
    // priority rule and it is free: the player is standing in the near ring,
    // and a horizon that arrives a second late is a horizon nobody watched
    // arrive.
    let mut dropped_outer = 0usize;
    ring.outer.retain(|(bx, bz), c| {
        let dx = (*bx - cx).abs();
        let dz = (*bz - cz).abs();
        // Two questions, not one. Until 2026-09-13 this asked only *is the
        // chunk still inside my radius*, which every chunk the player walks
        // INTO answers yes — so the hull chunk stayed while the near ring
        // built the real trees on top of it. The hand-off above retires it
        // on the frame the near chunk is built; this is the same rule stated
        // where the ring's membership is decided, so neither site can be
        // right alone.
        let in_outer = dx <= OUTER_RADIUS && dz <= OUTER_RADIUS;
        let in_near = dx <= NEAR_RADIUS && dz <= NEAR_RADIUS;
        if dropped_outer >= 1 || (in_outer && !in_near) {
            return true;
        }
        dropped_outer += 1;
        commands.entity(c.e).despawn();
        false
    });
    if dropped_outer > 0 {
        // Stream-out is budgeted too — `CLAUDE.md`'s "the teardown spike is
        // the half everyone forgets". A chunk of hulls despawned is a frame's
        // work on its own.
        return;
    }

    let mut built_outer = 0usize;
    for dz in -OUTER_RADIUS..=OUTER_RADIUS {
        for dx in -OUTER_RADIUS..=OUTER_RADIUS {
            // The near ring already owns this chunk at full detail.
            if dx.abs() <= NEAR_RADIUS && dz.abs() <= NEAR_RADIUS {
                continue;
            }
            let key = (cx + dx, cz + dz);
            if ring.outer.get(&key).is_some_and(|c| !c.stale) {
                continue;
            }
            if built_outer >= super::stream_boost() {
                return;
            }
            let parent = commands
                .spawn((
                    super::WorldEntity,
                    Transform::IDENTITY,
                    Visibility::default(),
                ))
                .id();
            let cells = (CHUNK_M / terrain::CELL_SIZE) as i32;
            let mut lat = terrain::Lattice::new();
            let mut taps = Vec::new();
            for iz in 0..cells {
                for ix in 0..cells {
                    let cell_x = key.0 * cells + ix;
                    let cell_z = key.1 * cells + iz;
                    let slot = terrain::scatter_memo(
                        &mut lat,
                        world.seed,
                        &world.table,
                        &world.haven,
                        cell_x,
                        cell_z,
                    );
                    // **Trees only.** A boulder or a barrel at 300 m is a
                    // sub-pixel lump that costs an entity and changes no
                    // silhouette; a tree at 300 m is the treeline, which is
                    // the whole thing this ring exists to draw.
                    if slot.occupant != Occupant::Tree {
                        continue;
                    }
                    // A snag out here is a few pixels of black twig; its card
                    // would be a crown. It draws nothing, but keeps its tap.
                    let n = terrain::fel_wander_memo(&mut lat, world.seed, slot.x, slot.z);
                    let fel = super::blight::live_fel(now.as_ref(), slot.x, slot.z, slot.y, n);
                    let tap = TreeTap::of(&slot, n, fel);
                    taps.push(tap);
                    if tap.snag {
                        continue;
                    }
                    let key = cell_key(cell_x as u16, cell_z as u16);
                    spawn_outer_tree(&mut commands, parent, a, &slot, key, &world);
                }
            }
            let built = Chunk {
                e: parent,
                taps,
                stale: false,
            };
            if let Some(old) = ring.outer.insert(key, built) {
                commands.entity(old.e).despawn();
            }
            if let Some(old) = ring.leaving.remove(&key) {
                commands.entity(old.e).despawn();
            }
            built_outer += 1;
        }
    }
}

/// Which member of a species-grouped mesh pool a slot draws.
///
/// **This is `reference/FORESTS.md` §8's gate 6 and `reference/ROCKS.md`
/// §9.1 arriving at the same call.** Both rings used to say
/// `slot.yaw % pool.len()`, which made a prop's KIND a function of its
/// ROTATION: two conifers could not stand side by side facing different
/// ways, a birch region was inexpressible, and no `sim-core` test could
/// assert anything about species because the decision lived here.
/// `terrain::Slot::species` is that decision now — drawn from the cell hash
/// against a painted low-frequency field — and this is the only place the
/// client turns it into an index.
///
/// The pool is split into [`terrain::SLOT_SPECIES`] contiguous groups, so
/// **appending a seed to a species does not re-species the trees already
/// standing** — the same reason `tree::species_of` groups by species rather
/// than interleaving. Yaw still picks WITHIN a group, which is what it was
/// always good for: three conifers that are not the same mesh.
///
/// A pool that does not divide by `SLOT_SPECIES` gives the last group the
/// remainder rather than panicking or wrapping, because a pool is whatever
/// the asset directory happened to hold and a missing `.glb` must not be a
/// crash.
pub(super) fn species_variant(slot: &terrain::Slot, pool: usize) -> usize {
    species_variant_in(slot, pool, terrain::SLOT_SPECIES)
}

/// [`species_variant`] over `groups` species. A tree pool groups by every
/// species the sim can hand a tree (`SLOT_SPECIES`, the palm included); every
/// other pool by the painted two (`PAINTED_SPECIES`), since only a tree is
/// ever a palm — grouping a rock pool in three would split its silhouettes
/// for a species no rock is.
pub(super) fn species_variant_in(slot: &terrain::Slot, pool: usize, groups: u8) -> usize {
    if pool == 0 {
        return 0;
    }
    let groups = (groups as usize).min(pool);
    let sp = (slot.species as usize).min(groups - 1);
    let per = pool / groups;
    let lo = sp * per;
    // The last group keeps the remainder.
    let len = if sp + 1 == groups { pool - lo } else { per };
    lo + (slot.yaw as usize) % len.max(1)
}

const _: () = {
    // The tree pool is grouped by species on BOTH sides of this seam and the
    // two groupings have to be the same one. `tree::species_of` divides a
    // variant by `SEEDS_PER_SPECIES`; `species_variant` multiplies a species
    // by the group size. They agree iff the sim ships exactly as many species
    // as the client has — and if they stop agreeing nothing fails loudly:
    // `% pool` still indexes, and what you get is a forest whose painted
    // regions do not line up with the trees in them.
    assert!(terrain::SLOT_SPECIES as usize == tree::SPECIES.len());
};

/// One far tree: a single entity, and everything it deliberately is not.
///
/// A near tree is FOUR entities — a trunk that topples, a canopy that topples
/// beside it, a stump waiting hidden for a cut, and the hull that replaces the
/// first two past [`tree::TREE_LOD_SWAP_M`]. Out here the swap distance is
/// already behind us, so three of those four would spawn only to be culled by
/// a `VisibilityRange` that can never open. What is left is the hull, and it
/// needs no range component at all: nothing else is ever going to be shown in
/// its place.
///
/// **It carries `FellPart::Vanish`, and that is the one thing it shares with a
/// real prop.** Without a `Fellable` a felled tree would stand out here until
/// the chunk happened to be rebuilt, and `harvest_new`'s `Added<Fellable>`
/// pass is also what makes a chunk streaming into already-cleared ground
/// correct on arrival — which matters far more here than in the near ring,
/// because this ring streams 96 chunks. `Vanish` rather than `Trunk`: a hull
/// has no stump to reveal and no sibling canopy to keep in step, and `Trunk`
/// means *speaks for the slot* to the fell cue and the ambience bed
/// (`FellPart::Far`'s own doc has the two bugs that rule was written from).
/// It does not topple — `apply_fell`'s `Vanish` arm takes `Visibility` and
/// never touches `Topple` — so a tree felled at 300 m blinks out rather than
/// falling. At that range it is a few pixels; the near ring is where a topple
/// is a thing anybody sees.
pub fn spawn_outer_tree(
    commands: &mut Commands,
    parent: Entity,
    a: &PropAssets,
    slot: &terrain::Slot,
    key: u32,
    world: &WorldId,
) {
    let variant = species_variant(slot, a.impostors.len());
    let yaw = slot.yaw as f32 / 256.0 * std::f32::consts::TAU;
    // **`far_ground_y`, never `slot.y`.** Out here the ground a player sees is
    // the 8 m far mesh sitting `FAR_DROP` below the real heightfield, so
    // planting on `slot.y` floats every tree over a valley and buries it on a
    // ridge. `terrain_mesh::far_ground_y` has the arithmetic and the one place
    // it is only an approximation.
    let y = super::terrain_mesh::far_ground_y(world.seed, &world.haven, slot.x, slot.z);
    let fellable = Fellable {
        key,
        variant,
        base_y: y,
        yaw,
        part: FellPart::Vanish,
        felled: false,
        grubbed: false,
    };
    let transform = Transform {
        translation: Vec3::new(slot.x, y - SINK_M, slot.z),
        rotation: Quat::from_rotation_y(yaw),
        scale: Vec3::splat(slot.scale),
    };
    // A bare tree out here is a few pixels of twig and its card would be a
    // crown in leaf: like a snag's, it draws nothing.
    let cold = terrain::cold(world.seed, slot.x, slot.z, slot.y);
    if winter_bare(variant, cold) {
        return;
    }
    // The card where the client has one — two triangles for the hull's 105,
    // and a tree's own silhouette rather than a lathed cone.
    if let Some(cards) = &a.cards {
        let frost = tree_frost(cold, key);
        commands.entity(parent).with_child((
            fellable,
            Grow::tree(slot.scale),
            cards.card(variant),
            MeshMaterial3d(cards.materials[tint_of(key)].clone()),
            frost_tag(frost),
            transform,
        ));
        return;
    }
    commands.entity(parent).with_child((
        fellable,
        Grow::tree(slot.scale),
        Mesh3d(a.impostors[variant].clone()),
        MeshMaterial3d(a.foliage[tint_of(key)].clone()),
        transform,
    ));
}

/// Draw one scatter slot as a child of its chunk.
///
/// **Public because the LOD is a spawn-site claim.** Every gate in this repo
/// that touches a tree measures a mesh, and a mesh cannot say whether the
/// entity carrying it was given a [`VisibilityRange`] — drop that component
/// and the impostor is simply a fourth tree drawn on top of the first, with
/// `tests/tree.rs` still green because the arithmetic it checks never
/// changed. `tests/tree_lod.rs` drives this function instead, which is the
/// only way to assert what actually reaches the ECS. `CLAUDE.md`'s trap list
/// says it in one line: a spawn is not type-checked, so a bundle is a claim
/// you have to run.
#[allow(clippy::too_many_arguments)]
pub fn spawn_slot(
    commands: &mut Commands,
    parent: Entity,
    a: &PropAssets,
    seed: u64,
    slot: &terrain::Slot,
    key: u32,
    lod: &tree::TreeLod,
    fel: f32,
) {
    let yaw = slot.yaw as f32 / 256.0 * std::f32::consts::TAU;
    // Which value-tint this slot draws. Off the CELL KEY so two players in one
    // clearing see the same boulder — see [`tint_of`].
    let tint = tint_of(key);
    // Which mesh, which material, and how far the mesh's own origin sits
    // above the ground — the browser's `lift`, kept because these meshes are
    // centred and the slot's y is the surface.
    let mut variant = 0usize;
    // The lift comes off `archetype_lift` rather than being written here, so
    // the number the draw uses and the number `tests/greybox.rs` checks
    // against `OCCUPANT_TOP_M` are the same number.
    let mut lift = archetype_lift(slot.occupant);
    // What a shrub cell grows, off its biome (`plants::scenery`).
    // `fel` is the spread's depth at the slot now (the caller's,
    // `render::blight::live_fel`), not the wipe-day heart.
    let scenery = plants::scenery_with(seed, slot, key, fel);
    // How much bigger than its file the mesh draws: a pickup's hand-sized
    // model (`PICKUP_GLB`), a scenery bush (`plants::SCENERY_GROW`), 1 else.
    let mut grow = plants::grow(slot.occupant, scenery);
    // A tree in the Verdigris is dead: charred bark and no crown.
    let snag = slot.occupant == Occupant::Tree && fel >= FEL_SNAG_AT;
    let (mesh, material) = match slot.occupant {
        Occupant::Tree => {
            variant = species_variant(slot, a.pines.len());
            (
                a.pines[variant].clone(),
                if snag {
                    a.charred[tint].clone()
                } else {
                    a.trunk_material(variant, key).clone()
                },
            )
        }
        // Each node takes its own model where one exists and the shared blob
        // where it does not. The fallback arm is the exact pair that shipped
        // before the models did, so a headless build draws what it always did.
        Occupant::StoneNode => match &a.node_models[0] {
            Some(m) => m.clone(),
            None => (a.blob.clone(), a.ore_stone.clone()),
        },
        Occupant::MetalNode => match &a.node_models[1] {
            Some(m) => m.clone(),
            None => (a.blob.clone(), a.ore_metal.clone()),
        },
        Occupant::SulfurNode => match &a.node_models[2] {
            Some(m) => m.clone(),
            None => (a.blob.clone(), a.ore_sulfur.clone()),
        },
        // A plant's wood (twigs, the hemp stalk, the berries) is the primary
        // entity and its leaves ride beside it, below. Indexed by yaw exactly
        // as the conifer pool is, so two plants side by side differ.
        Occupant::Cactus
            if a.cactus_models[usize::from(slot.species == terrain::BALL_CACTUS_SPECIES)]
                .is_some() =>
        {
            let i = usize::from(slot.species == terrain::BALL_CACTUS_SPECIES);
            a.cactus_models[i].clone().unwrap_or_default()
        }
        Occupant::BerryBush
        | Occupant::Hemp
        | Occupant::Shrub
        | Occupant::Cactus
        | Occupant::WildCorn
        | Occupant::WildPumpkin => {
            variant = (slot.yaw as usize) % PLANT_POOL;
            match a.plant(slot.occupant, key, variant, tint, scenery) {
                Some(p) => (p.wood.clone(), p.wood_mat.clone()),
                None => return,
            }
        }
        // **Indexed by species then yaw, exactly as the conifer pool is** —
        // `reference/ROCKS.md` §9.1, "the biome row picks the mesh family,
        // not the yaw". Two boulders side by side still do not present the
        // same silhouette and two players in one clearing still see the same
        // one; what changed is that a region now has a rock family rather
        // than every outcrop being an independent coin flip. `tint` still
        // selects the material on the fallback arm; a generated variant
        // brings its own.
        Occupant::Rock => {
            if a.rocks.is_empty() {
                (a.boulder.clone(), a.rock[tint].clone())
            } else {
                variant = species_variant_in(slot, a.rocks.len(), terrain::PAINTED_SPECIES);
                a.rocks[variant].clone()
            }
        }
        // Same fallback shape as the nodes: the model where one exists, the
        // generated massing and its tiled photograph where one does not.
        Occupant::BarrelSlot => match &a.small_models[0] {
            Some(m) => m.clone(),
            None => (a.barrel.clone(), a.metal.clone()),
        },
        Occupant::CrateSlot => match &a.small_models[1] {
            Some(m) => m.clone(),
            None => (a.crate_box.clone(), a.wood.clone()),
        },
        Occupant::CacheSlot => match &a.small_models[2] {
            Some(m) => m.clone(),
            None => (a.cache_box.clone(), a.wood.clone()),
        },
        Occupant::HavenShelter => (a.shelter.clone(), a.shelter_mat.clone()),
        Occupant::WaystationCanopy => (a.canopy.clone(), a.canopy_mat.clone()),
        Occupant::StonePile
        | Occupant::MetalPile
        | Occupant::SulfurPile
        | Occupant::WoodPile
        | Occupant::MushroomPatch => {
            let i = PICKUP_GLB
                .iter()
                .position(|(o, _, _)| *o == slot.occupant)
                .unwrap_or(0);
            match &a.pickup_models[i] {
                Some(m) => {
                    lift = 0.0;
                    grow = PICKUP_GLB[i].2;
                    m.clone()
                }
                None => match slot.occupant {
                    Occupant::StonePile => (a.pile.clone(), a.ore_stone.clone()),
                    Occupant::MetalPile => (a.pile.clone(), a.ore_metal.clone()),
                    Occupant::SulfurPile => (a.pile.clone(), a.ore_sulfur.clone()),
                    Occupant::WoodPile => (a.wood_pile.clone(), a.wood.clone()),
                    _ => (a.mushrooms.clone(), a.painted.clone()),
                },
            }
        }
        Occupant::OilBarrel
        | Occupant::RoadSign
        | Occupant::FoodCrate
        | Occupant::CarWreck
        | Occupant::TireStack => {
            let i = ROADSIDE_GLB
                .iter()
                .position(|(o, _)| *o == slot.occupant)
                .unwrap_or(0);
            match &a.roadside_models[i] {
                Some(m) => m.clone(),
                None => match slot.occupant {
                    Occupant::OilBarrel => (a.barrel.clone(), a.oil_red.clone()),
                    Occupant::RoadSign => (a.road_sign.clone(), a.painted.clone()),
                    Occupant::FoodCrate => (a.food_box.clone(), a.wood.clone()),
                    Occupant::CarWreck => (a.car_wreck.clone(), a.painted.clone()),
                    _ => (a.tire_stack.clone(), a.rubber.clone()),
                },
            }
        }
        Occupant::GreenCrate | Occupant::BlueCrate | Occupant::EliteCrate => {
            let tier = slot.occupant as usize - Occupant::GreenCrate as usize;
            match &a.tier_models[tier] {
                Some(m) => m.clone(),
                None => {
                    let mesh = a.small_models[1]
                        .as_ref()
                        .map_or_else(|| a.crate_box.clone(), |(m, _)| m.clone());
                    (mesh, a.tier_crates[tier].clone())
                }
            }
        }
        Occupant::Vault => (a.vault.clone(), a.vault_stone.clone()),
        Occupant::None => return,
    };
    // The desert's rock is sandstone: a rock or ore model there wears its
    // desert twin.
    let material = match slot.occupant {
        Occupant::Rock
        | Occupant::StoneNode
        | Occupant::MetalNode
        | Occupant::SulfurNode
        | Occupant::StonePile => {
            let (lo, hi) = DESERT_ROCK_ARID;
            let line = lo + (hi - lo) * hash01(key, 0xde5e_7000);
            if terrain::aridity(seed, slot.x, slot.z) > line {
                a.desert_twin(&material).cloned().unwrap_or(material)
            } else {
                material
            }
        }
        _ => material,
    };
    let sink = SINK_M;
    let transform = Transform {
        translation: Vec3::new(slot.x, slot.y + lift * slot.scale - sink, slot.z),
        rotation: Quat::from_rotation_y(yaw),
        scale: Vec3::splat(slot.scale * grow),
    };
    // **Every gatherable node carries the harvested bit, not just trees.**
    // `gather::node_index` covers the nodes and the two picked plants, and a
    // barrel shares the same `SlotLives` entry and the same
    // `EV_SLOT_HARVESTED`, so a smashed barrel and a mined ore node are as
    // gone as a felled pine. Tagging only trees left both standing on screen
    // after the server had removed them. A shrub is scenery and never goes.
    let harvestable = matches!(
        slot.occupant,
        Occupant::Tree
            | Occupant::StoneNode
            | Occupant::MetalNode
            | Occupant::SulfurNode
            | Occupant::BerryBush
            | Occupant::Hemp
            | Occupant::Rock
            | Occupant::BarrelSlot
            | Occupant::OilBarrel
            | Occupant::RoadSign
            | Occupant::StonePile
            | Occupant::WoodPile
            | Occupant::MetalPile
            | Occupant::SulfurPile
            | Occupant::MushroomPatch
            | Occupant::Cactus
            | Occupant::WildCorn
            | Occupant::WildPumpkin
    );
    // An emptied crate is harvested too (`World::move_item`), until it refills.
    let lootable = sim_core::worldcont::table_of(slot.occupant).is_some();
    let is_tree = slot.occupant == Occupant::Tree;
    // The cold: the snow a tree or a shrub carries on its crown, its limbs,
    // its card and its leaves (`foliage.wgsl`, `tree_card.wgsl`), and
    // whether a broadleaf stands bare in it ([`winter_bare`]).
    let cold = if is_tree || slot.occupant == Occupant::Shrub {
        terrain::cold(seed, slot.x, slot.z, slot.y)
    } else {
        0.0
    };
    let frost = tree_frost(cold, key);
    let bare = is_tree && !snag && winter_bare(variant, cold);
    // A picked plant grows back (`gather::grow_span`); a tree's parts carry
    // their own `Grow` below.
    let regrow = sim_core::gather::grow_span(slot.occupant as u8).filter(|_| !is_tree);
    // One constructor for all three parts: every field but `part` is the same
    // for the trunk, the canopy and the stump, and writing them out three
    // times is how the trunk and the canopy would eventually disagree about
    // the yaw they compose their fall onto.
    let fellable = |part: FellPart| Fellable {
        key,
        variant,
        base_y: transform.translation.y,
        yaw,
        part,
        felled: false,
        grubbed: false,
    };
    // What a mark lands on (`skin`): the trunk (below) and every solid prop,
    // never a plant (no mark) or the two authored structures (their volume
    // is their boxes, already exact).
    let skin = (!matches!(
        slot.occupant,
        Occupant::BerryBush
            | Occupant::Hemp
            | Occupant::Shrub
            | Occupant::WildCorn
            | Occupant::WildPumpkin
            | Occupant::HavenShelter
            | Occupant::WaystationCanopy
    ))
    .then_some(super::skin::Skin { tree: false });
    let mut e = commands.entity(parent);
    // Three spawn shapes, split rather than merged with a conditional
    // component: only a tree topples, so only a tree carries a [`Topple`],
    // and `fall`'s query is then exactly the set of things that can move. A
    // boulder holding a disabled `Topple` would be a boulder the animation
    // iterates every frame forever to decide it is not animating.
    if is_tree {
        e.with_child((
            fellable(FellPart::Trunk),
            Topple { t: -1.0 },
            Grow::tree(slot.scale),
            Mesh3d(mesh),
            MeshMaterial3d(material),
            tree::lod_band(&lod.near),
            frost_tag_wood(frost),
            transform,
            super::skin::Skin { tree: true },
        ));
    } else if harvestable || lootable {
        let part = if lootable {
            FellPart::Emptied
        } else {
            FellPart::Vanish
        };
        // An ore node crumbles through stages as it is mined (`ore.rs`).
        let ore = super::ore::OreKind::of(slot.occupant).map(|kind| {
            let foot = transform.translation - Vec3::Y * super::ore::MESH_HALF_H_M * slot.scale;
            super::ore::OreNode::new(key, kind, foot, slot.scale, yaw, mesh.clone())
        });
        let mut c = e.commands();
        let id = c
            .spawn((
                fellable(part),
                Mesh3d(mesh),
                MeshMaterial3d(material),
                transform,
            ))
            .id();
        if let Some(skin) = skin {
            c.entity(id).insert(skin);
        }
        if let Some(ore) = ore {
            c.entity(id).insert(ore);
        }
        if slot.occupant == Occupant::Vault {
            c.entity(id).insert(super::vault::VaultBody);
        }
        if let Some(span) = regrow {
            c.entity(id).insert(Grow {
                // The drawn scale, which is a pickup's model scale too.
                base: transform.scale.x,
                span,
                fruit: false,
            });
        }
        if slot.occupant.is_plant() {
            plants::fade(&mut c.entity(id));
        }
        e.add_child(id);
    } else {
        let mut c = e.commands();
        let id = c
            .spawn((Mesh3d(mesh), MeshMaterial3d(material), transform))
            .id();
        if let Some(skin) = skin {
            c.entity(id).insert(skin);
        }
        if slot.occupant.is_plant() {
            plants::fade(&mut c.entity(id));
        }
        e.add_child(id);
    }
    // A plant's leaves (and a berry bush's berries), as more children of the
    // same slot: the wood above is opaque and matte, the leaves alpha-masked
    // and the berries glossy, and one `StandardMaterial` has one of each.
    // Same `transform`, because `plants.rs` builds them all in one frame; and
    // the same `FellPart::Vanish` the wood took, or picking a berry bush would
    // leave its leaves standing in the air.
    if let Some(p) = a.plant(slot.occupant, key, variant, tint, scenery) {
        let leaves = p.leaves.map(|(m, mat)| (m, mat, false));
        let fruit = p.fruit.map(|(m, mat)| (m, mat, true));
        for (mesh, mat, is_fruit) in leaves.into_iter().chain(fruit) {
            if harvestable {
                let mut c = e.commands();
                let id = c
                    .spawn((
                        fellable(FellPart::Vanish),
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(mat.clone()),
                        transform,
                    ))
                    .id();
                if let Some(span) = regrow {
                    c.entity(id).insert(Grow {
                        base: slot.scale,
                        span,
                        fruit: is_fruit,
                    });
                }
                plants::fade(&mut c.entity(id));
                e.add_child(id);
            } else {
                e.with_child((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(mat.clone()),
                    transform,
                    frost_tag(frost),
                    super::plants::fade_band(),
                ));
            }
        }
    }
    // The stump, spawned WITH the tree and hidden until the cut lands.
    //
    // **Spawned up front rather than at fell time, because fell time has no
    // `Commands`.** `apply_fell` runs behind a predicate so it can be gated
    // headless (`tests/fell.rs`), and handing it a command buffer would put
    // entity creation inside the one function whose whole purpose is to be
    // callable without a world to create things in. The cost is one hidden
    // entity per tree in the ring — ~328 at the measured p90 — against a
    // `Visibility` flip on a mesh that was going to be built anyway.
    if is_tree {
        e.with_child((
            fellable(FellPart::Stump),
            // Hidden while the tree stands, it grows with the sapling, so a
            // sapling felled leaves a sapling's stump — not a full tree's.
            Grow::tree(slot.scale),
            Mesh3d(a.stump.clone()),
            MeshMaterial3d(a.stump_material.clone()),
            Transform {
                // Stood on its base, so the slot's own ground at any size.
                translation: Vec3::new(slot.x, transform.translation.y, slot.z),
                rotation: Quat::from_rotation_y(yaw),
                scale: Vec3::splat(slot.scale),
            },
            Visibility::Hidden,
        ));
    }
    // The needle half rides as a SIBLING carrying the same transform, never as
    // a child of the trunk entity — and felling v0 changed the reason without
    // changing the arrangement. It used to be that the swap LIFTED the bark to
    // the stump's height and a child would inherit that lift. Now the trunk
    // rotates, and a child canopy would inherit the topple and then apply its
    // own on top of it: the needles would swing through twice the angle and
    // leave the tree. `tests/fell.rs` compares the two poses for exactly that.
    //
    // What makes two independent entities agree is that neither stores the
    // bearing: both derive it from the cell key (`fell_bearing`), which is
    // also what makes two CLIENTS agree.
    if is_tree && !snag && !bare {
        e.with_child((
            fellable(FellPart::Canopy),
            Topple { t: -1.0 },
            Grow::tree(slot.scale),
            Mesh3d(a.needles[variant].clone()),
            // The card is the species' — a sprig on a conifer, a leaf
            // cluster on a broadleaf. Chosen in one place so a gate can ask.
            MeshMaterial3d(a.canopy_material(variant, key).clone()),
            tree::lod_band(&lod.near),
            frost_tag(frost),
            transform,
        ));
    }
    // The far half of the pair: one opaque hull standing in for both of the
    // entities above past `tree::TREE_LOD_SWAP_M`.
    //
    // **It topples with the trunk and is otherwise nobody**, which is what
    // `FellPart::Far` is for: it shares the trunk's pivot and bearing because
    // it carries the same `transform` and the same cell key, and it is
    // excluded by name everywhere `Trunk` means "the entity that speaks for
    // this slot" (the fell cue, the ambience bed's cover count). The stump is
    // deliberately left at full detail: it is a few dozen triangles and it
    // only exists after a cut.
    //
    // The material is `foliage` — untextured, white, vertex-coloured — which
    // is what the hull's own colours want and what makes the far forest ONE
    // material at six meshes. The bush already banks on that shader path.
    if is_tree {
        // The card where the client has one (`far_trees`); the lathed hull in
        // the headless tier. A snag has no crown for either to stand in for:
        // its far half is its own charred trunk.
        if snag {
            e.with_child((
                fellable(FellPart::Far),
                Topple { t: -1.0 },
                Grow::tree(slot.scale),
                Mesh3d(a.pines[variant].clone()),
                MeshMaterial3d(a.charred[tint].clone()),
                tree::lod_band(&lod.far),
                transform,
            ));
        } else if bare {
            // A bare tree's far half is its own limbs, as a snag's is: the
            // card is a crown in leaf.
            e.with_child((
                fellable(FellPart::Far),
                Topple { t: -1.0 },
                Grow::tree(slot.scale),
                Mesh3d(a.pines[variant].clone()),
                MeshMaterial3d(a.trunk_material(variant, key).clone()),
                tree::lod_band(&lod.far),
                frost_tag_wood(frost),
                transform,
            ));
        } else if let Some(cards) = &a.cards {
            e.with_child((
                fellable(FellPart::Far),
                Topple { t: -1.0 },
                Grow::tree(slot.scale),
                cards.card(variant),
                MeshMaterial3d(cards.materials[tint].clone()),
                tree::lod_band(&lod.far),
                frost_tag(frost),
                transform,
            ));
        } else {
            e.with_child((
                fellable(FellPart::Far),
                Topple { t: -1.0 },
                Grow::tree(slot.scale),
                Mesh3d(a.impostors[variant].clone()),
                MeshMaterial3d(a.foliage[tint].clone()),
                tree::lod_band(&lod.far),
                transform,
            ));
        }
    }
}

/// Fell the slot the sim retired, and restore it when the slot respawns.
///
/// **This is the whole visible half of gathering.** The sim has owned chopping
/// for a long time — ten swings with the right tool, a yield table, a
/// harvested bit and a respawn timer, all authoritative and all on the wire —
/// and the native client's entire contribution was to keep drawing the tree.
/// The most physical verb in the game read as a rendering bug.
///
/// It then read as a *pop*: the first cut swapped the tree's mesh for a stump
/// in one frame and hid the canopy, so the most physical verb in the game
/// happened between two frames with nothing in between. The topple is
/// [`fall`]; this is the discrete state change that starts and reverses it.
pub fn harvest(
    net: NonSend<Net>,
    q: Query<(
        &mut Fellable,
        Option<&mut Topple>,
        &mut Transform,
        &mut Visibility,
    )>,
    mut marks: Option<ResMut<super::decal::Marks>>,
) {
    if q.is_empty() {
        return;
    }
    // The session is read through a predicate so the swap below is testable
    // without a socket. `HarvestedSet` is the authority; this is the only
    // place it is consulted.
    let core = &net.session.core;
    let mut forget = |at: Vec3, r: f32| {
        if let Some(m) = marks.as_deref_mut() {
            m.forget_later(at, r);
        }
    };
    let h = &core.harvested;
    apply_fell_forgetting(q, &|key| (h.contains(key), h.grubbed(key)), &mut forget);
}

/// The bit that means the harvested set moved — the only thing [`harvest`]
/// reads, and the only thing that can change its answer for a prop already in
/// the ring.
///
/// `client_core::core` raises it at every place that writes `harvested`, and
/// that is a GATED claim rather than a read of the file: its own
/// `stream_tracks_the_harvested_set` drives an insert, a remove, a reset and a
/// re-insert through `on_stream` and asserts the returned word each time. So a
/// frame without this bit is a frame where the sweep below is guaranteed to
/// change nothing for a prop already in the ring.
pub const HARVEST_APPLIED: u32 = client_core::core::APPLIED_SLOTS;

/// Run condition for [`harvest`]: the wire moved the harvested set.
///
/// **`HarvestedSet::contains` is a linear scan**, so the sweep is
/// `fellables × harvested_len` and it ran unconditionally: measured at the
/// caps that `sim_core::limits` actually permits, 1,500 props against a full
/// 16,384-entry set is 2.34 ms of comparing on a frame where nothing changed —
/// on its own, under 60 fps. A denser ring is the case that gets worse, and
/// the ring is what this pass is making denser.
///
/// The `Added` half below is what keeps this exact: a prop streaming into a
/// cell that was harvested before the player arrived gets no bit of its own.
pub fn harvest_changed(feed: Res<super::feed::Feed>) -> bool {
    feed.applied & HARVEST_APPLIED != 0
}

/// The same swap, for props that arrived THIS frame.
///
/// Runs unconditionally and costs one query over an empty set on almost every
/// frame. It is the half [`harvest_changed`] cannot cover: the harvested set is
/// seeded at join and topped up by the change slice, so a tree spawned by
/// `stream` into a cell that was already felled sees no `APPLIED_SLOTS` bit of
/// its own and would stand until the next unrelated harvest anywhere on the
/// shard. `apply_fell` is idempotent — it compares against `Fellable::felled`
/// and returns early when nothing moved — so an entity caught by both systems
/// on one frame is swapped once and touched twice.
pub fn harvest_new(
    net: NonSend<Net>,
    q: Query<
        (
            &mut Fellable,
            Option<&mut Topple>,
            &mut Transform,
            &mut Visibility,
        ),
        Added<Fellable>,
    >,
) {
    if q.is_empty() {
        return;
    }
    let core = &net.session.core;
    let h = &core.harvested;
    apply_fell_added(q, &|key| (h.contains(key), h.grubbed(key)));
}

/// How long a tree takes to go from standing to flat, seconds.
///
/// Knob (`DECISIONS.md` §open, "felling v0"). The browser's `FELL_TICKS` was
/// 33 at 30 Hz — 1.1 s — and this is deliberately slower: the browser then
/// SANK the trunk out of the world over 60 more ticks, so its fall only had
/// to hold the eye until the vanish covered for it. Ours has to survive being
/// looked at afterwards, and 1.1 s reads as a swat rather than as a tree.
pub const FELL_FALL_S: f32 = 1.6;

/// How long a felled tree lies on the ground once it lands, seconds, before
/// it sinks away. Rust's tree falls and then is gone (operator, 2026-08-10
/// and again 2026-10-17: a downed forest read as chopped trees still
/// showing); the stump is what stays.
pub const FELL_REST_S: f32 = 1.2;

/// How long the downed tree takes to sink out of sight, seconds.
pub const FELL_SINK_S: f32 = 1.5;

/// When a felled tree's trunk and canopy are hidden, seconds from the cut.
pub const FELL_GONE_S: f32 = FELL_FALL_S + FELL_REST_S + FELL_SINK_S;

/// How far a downed tree has sunk below where it lay, metres, `t` seconds
/// from the cut: none until it has rested, then eased down to `depth`.
pub fn fell_sink(t: f32, depth: f32) -> f32 {
    let p = ((t - FELL_FALL_S - FELL_REST_S) / FELL_SINK_S).clamp(0.0, 1.0);
    depth * p * p
}

/// How deep a downed tree sinks: its crown's reach at its drawn scale, which
/// is how far a canopy lying on its side stands off the ground.
fn sink_depth(f: &Fellable, scale: f32) -> f32 {
    tree::SPECIES[tree::species_of(f.variant)].max_r_m * scale
}

/// Hash channel for the fall bearing. Its own channel, never the scatter's:
/// `spawn_slot` already derives the tree's YAW from `slot.yaw`, and a bearing
/// sharing that source would make every tree fall the way it happens to face.
const CH_FELL: u32 = 0x_46_45_4c_4c;

/// Which way this slot's tree goes down, radians, as a pure function of the
/// cell key.
///
/// **Derived rather than stored, because two entities have to agree without
/// talking.** The trunk and the canopy are siblings, not parent and child
/// (`spawn_slot` says why), so nothing carries a shared bearing between them.
/// Both call this with the same key and get the same float — which is also
/// what makes two *clients* agree, since the key is the sim's own
/// `gather::cell_key`. A bearing rolled at fell time would differ per client
/// and two players would watch the same tree land two ways.
pub fn fell_bearing(key: u32) -> f32 {
    hash01(key, CH_FELL) * std::f32::consts::TAU
}

/// The pose of a slot part `t` seconds into its topple.
///
/// Split from the system so the curve is gated as arithmetic rather than by
/// looking at it — `crates/client/tests/fell.rs` drives it at both ends and
/// in the middle. `RENDER.md`'s framing: what may be gated about a frame is
/// arithmetic, and an angle is arithmetic.
///
/// **The curve is quadratic and that is not laziness.** A rigid rod pivoting
/// under gravity obeys `θ'' = (3g/2L)·sin θ`, which starts at zero angular
/// acceleration and whips at the end; integrating it per frame would be a
/// state variable and a stiffness knob for a motion that lasts 1.6 s. `p²`
/// has the property that actually reads — slow off the stump, fastest at the
/// ground — and it is one expression with no state.
pub fn fell_rotation(yaw: f32, bearing: f32, t: f32) -> Quat {
    let p = (t / FELL_FALL_S).clamp(0.0, 1.0);
    let angle = std::f32::consts::FRAC_PI_2 * p * p;
    // The axis is horizontal and perpendicular to the bearing, so tipping
    // about it walks the trunk's +Y onto the bearing exactly at 90°.
    let (sb, cb) = (bearing.sin(), bearing.cos());
    Quat::from_axis_angle(Vec3::new(cb, 0.0, -sb), angle) * Quat::from_rotation_y(yaw)
}

/// Advance every topple in flight: the fall, the rest, the sink, and then
/// the trunk and canopy are hidden.
///
/// **Only the ones in flight.** [`Topple::t`] is negative while a slot is
/// standing and clamps at [`FELL_GONE_S`] once it is gone, so this touches an
/// entity for the few seconds after its cut and never again — a forest of
/// felled trees costs this system one comparison each. That matters because
/// the client is held to the sim thread's discipline (`CLAUDE.md`'s client
/// trap) and this runs every frame over every prop in the ring.
///
/// The trunk takes its marks with it as it goes (a hole must not hang where
/// it stood) and throws dust and needles where it lands (`fx::world`).
/// Optional so the topple still runs in a world that draws no effects.
pub fn fall(
    time: Res<Time>,
    mut q: Query<(&Fellable, &mut Topple, &mut Transform, &mut Visibility)>,
    mut fx: Option<ResMut<super::fx::Fx>>,
    mut marks: Option<ResMut<super::decal::Marks>>,
    world: Option<Res<super::WorldId>>,
    eye: Option<Res<super::Eye>>,
    mut shake: Option<ResMut<super::shake::Shake>>,
) {
    let dt = time.delta_secs();
    for (f, mut top, mut t, mut vis) in q.iter_mut() {
        if top.t < 0.0 || top.t >= FELL_GONE_S {
            continue;
        }
        let was = top.t;
        top.t = (top.t + dt).min(FELL_GONE_S);
        if was < FELL_FALL_S {
            t.rotation = fell_rotation(f.yaw, fell_bearing(f.key), top.t);
        }
        let sink = fell_sink(top.t, sink_depth(f, t.scale.y));
        if sink > 0.0 {
            t.translation.y = f.base_y - sink;
        }
        if top.t >= FELL_GONE_S {
            *vis = Visibility::Hidden;
        }
        if f.part != FellPart::Trunk {
            continue;
        }
        if was <= 0.0 {
            if let Some(m) = marks.as_deref_mut() {
                m.forget_later(t.translation + Vec3::Y * 1.2, 1.2);
            }
        }
        if was < FELL_FALL_S && top.t >= FELL_FALL_S {
            // The ground takes the trunk: felt as well as seen.
            if let (Some(shake), Some(eye)) = (shake.as_deref_mut(), eye.as_deref()) {
                use super::shake::{TREE_FULL_M, TREE_TRAUMA, TREE_ZERO_M};
                let size = t.scale.y.clamp(0.5, 1.5);
                shake.add_at(
                    TREE_TRAUMA * size,
                    t.translation,
                    eye.pos,
                    TREE_FULL_M,
                    TREE_ZERO_M,
                );
            }
            if let (Some(fx), Some(world), Some(eye)) =
                (fx.as_deref_mut(), world.as_deref(), eye.as_deref())
            {
                super::fx::world::landing(
                    fx,
                    world,
                    t.translation,
                    fell_bearing(f.key),
                    t.scale.y,
                    eye.pos,
                );
            }
        }
    }
}

/// The state change itself, with the wire behind a predicate.
///
/// Split out so it can be exercised headless — `crates/client/tests/fell.rs`
/// drives it with a fixed key set and asserts the pose and the visibility of
/// all four parts, in both directions. Without that split the only way to test
/// a felled tree would be to chop one over a live socket, which is not a gate.
///
/// **No mesh or material is touched here any more, and that is the shape of
/// the change.** A tree that topples keeps being the mesh it already was — it
/// is the same trunk, lying down — so the trunk's 6 k triangles are the ones
/// that were already in the frame and a felled forest costs no more than a
/// standing one. What used to be a mesh swap on one entity is now a pose on
/// the trunk and a `Visibility` on a stump that was spawned with it.
pub fn apply_fell(
    q: Query<(
        &mut Fellable,
        Option<&mut Topple>,
        &mut Transform,
        &mut Visibility,
    )>,
    harvested: &dyn Fn(u32) -> (bool, bool),
) {
    apply_fell_in(q, harvested, &mut |_, _| {}, false);
}

/// [`apply_fell`], told where a vanished part stood and how big it was, so
/// its marks can go with it (`decal::Marks::forget_later`) — a bullet hole
/// must not hang in the air where a mined-out node was.
pub fn apply_fell_forgetting(
    q: Query<(
        &mut Fellable,
        Option<&mut Topple>,
        &mut Transform,
        &mut Visibility,
    )>,
    harvested: &dyn Fn(u32) -> (bool, bool),
    forget: &mut dyn FnMut(Vec3, f32),
) {
    apply_fell_in(q, harvested, forget, false);
}

/// [`apply_fell`] over the `Added<Fellable>` query — same body, one filter.
pub fn apply_fell_added(
    q: Query<
        (
            &mut Fellable,
            Option<&mut Topple>,
            &mut Transform,
            &mut Visibility,
        ),
        Added<Fellable>,
    >,
    harvested: &dyn Fn(u32) -> (bool, bool),
) {
    // A part that ARRIVES felled — streamed in, or its chunk rebuilt when the
    // blight withered it — was felled long ago: it lies where it fell rather
    // than toppling again, shake and dust and all.
    apply_fell_in(q, harvested, &mut |_, _| {}, true);
}

fn apply_fell_in<F: bevy::ecs::query::QueryFilter>(
    mut q: Query<
        (
            &mut Fellable,
            Option<&mut Topple>,
            &mut Transform,
            &mut Visibility,
        ),
        F,
    >,
    harvested: &dyn Fn(u32) -> (bool, bool),
    forget: &mut dyn FnMut(Vec3, f32),
    arrived: bool,
) {
    for (mut f, top, mut t, mut vis) in q.iter_mut() {
        let (felled, grubbed) = harvested(f.key);
        let grubbed = grubbed && f.part == FellPart::Stump;
        if felled == f.felled && grubbed == f.grubbed {
            continue;
        }
        f.felled = felled;
        f.grubbed = grubbed;
        match f.part {
            // A rock that stops being a rock has nothing to animate.
            FellPart::Vanish | FellPart::Emptied => {
                *vis = if felled {
                    // Its marks go with it, from about its middle.
                    forget(
                        t.translation + Vec3::Y * 0.5 * t.scale.y,
                        1.5 * t.scale.y.max(0.5),
                    );
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                };
            }
            // Revealed by the cut, and revealed INSTANTLY rather than when the
            // trunk lands: the stump is what the saw leaves behind, so it is
            // there from the first frame the trunk starts to lean.
            // Grubbed out, it goes as a mined node goes, marks and all.
            FellPart::Stump => {
                *vis = if felled && !grubbed {
                    Visibility::Inherited
                } else {
                    if grubbed {
                        forget(t.translation, 0.6 * t.scale.y.max(0.5));
                    }
                    Visibility::Hidden
                };
            }
            // The card stands for the whole tree, and a card turned to the
            // camera cannot lie down: toppled, it was a strip of crown on the
            // grass. The trunk and canopy carry the fall; the far half goes.
            FellPart::Far => {
                *vis = if felled {
                    Visibility::Hidden
                } else {
                    Visibility::Inherited
                };
                if let Some(mut top) = top {
                    top.t = -1.0;
                    t.rotation = Quat::from_rotation_y(f.yaw);
                }
            }
            FellPart::Trunk | FellPart::Canopy => {
                // `Option` because only these two parts carry a [`Topple`].
                // A missing one is a spawn-site bug rather than a state to
                // handle, so it leaves the pose alone instead of guessing.
                let Some(mut top) = top else { continue };
                if felled && arrived {
                    // Felled long ago: already gone, which `fall` leaves
                    // alone. Only the stump says a tree stood here.
                    top.t = FELL_GONE_S;
                    t.rotation = fell_rotation(f.yaw, fell_bearing(f.key), FELL_FALL_S);
                    *vis = Visibility::Hidden;
                } else if felled {
                    // Start the topple. `fall` owns the pose from here.
                    top.t = 0.0;
                } else {
                    // Respawned: back upright where it stood, and back to
                    // "not falling" so the next chop starts from the top of
                    // the curve rather than from wherever the last one ended.
                    top.t = -1.0;
                    t.rotation = Quat::from_rotation_y(f.yaw);
                    t.translation.y = f.base_y;
                    *vis = Visibility::Inherited;
                }
            }
        }
    }
}

/// One plant's meshes and the materials it wears ([`PropAssets::plant`]).
/// Wild corn's two ears, leaning out from the stalk where a ripe bed plant's
/// hang (`render::crops`), as one mesh in the plant's frame.
fn wild_corn_ears() -> Mesh {
    let h = sim_core::farm::LOOK_H_M[sim_core::farm::LOOK_CORN as usize];
    let mut out: Option<Mesh> = None;
    for (k, y) in [(0.0f32, 0.48f32), (std::f32::consts::PI, 0.58)] {
        let dir = Vec3::new(k.sin(), 0.0, k.cos());
        let ear = Mesh::from(Capsule3d::new(0.035, 0.11)).transformed_by(
            Transform::from_translation(Vec3::Y * (h * y) + dir * 0.05)
                .with_rotation(Quat::from_axis_angle(Vec3::new(dir.z, 0.0, -dir.x), 0.45)),
        );
        match out.as_mut() {
            Some(m) => m.merge(&ear).expect("two capsules share their attributes"),
            None => out = Some(ear),
        }
    }
    out.expect("two ears")
}

/// A wild vine's two pumpkins on the ground among its leaves, where a ripe
/// bed vine's lie (`crops::PUMPKIN_AT`), as one mesh.
fn wild_pumpkins() -> Mesh {
    let mut out: Option<Mesh> = None;
    for (i, &(x, z, yaw)) in super::crops::PUMPKIN_AT.iter().enumerate() {
        let p = plants::pumpkin(i as u32).transformed_by(
            Transform::from_xyz(x, 0.0, z).with_rotation(Quat::from_rotation_y(yaw)),
        );
        match out.as_mut() {
            Some(m) => m.merge(&p).expect("two pumpkins share their attributes"),
            None => out = Some(p),
        }
    }
    out.expect("two pumpkins")
}

struct Plant<'a> {
    wood: &'a Handle<Mesh>,
    wood_mat: &'a Handle<StandardMaterial>,
    /// Its leaves and their material — none on a dead scrub.
    leaves: Option<(&'a Handle<Mesh>, &'a Handle<StandardMaterial>)>,
    /// A berry bush's berries, corn's ears, a vine's pumpkins: none until
    /// the plant is grown ([`Grow::fruit`]).
    fruit: Option<(&'a Handle<Mesh>, &'a Handle<StandardMaterial>)>,
}

impl PropAssets {
    /// A plant's meshes for the slot at `key`, or `None` for anything that is
    /// not a plant. `scenery` is what a shrub cell grows (`plants::scenery`).
    /// The one place the pools are indexed, so `spawn_slot`'s children cannot
    /// disagree.
    fn plant(
        &self,
        o: Occupant,
        key: u32,
        variant: usize,
        tint: usize,
        scenery: plants::Scenery,
    ) -> Option<Plant<'_>> {
        use plants::Scenery;
        let v = variant % PLANT_POOL;
        let plant = |wood, wood_mat, leaves| Plant {
            wood,
            wood_mat,
            leaves,
            fruit: None,
        };
        Some(match (o, scenery) {
            (Occupant::Shrub, Scenery::Fern) => plant(
                &self.fern_wood[v],
                &self.plant_wood,
                Some((&self.fern_leaves[v], &self.fern_leaf[tint])),
            ),
            (Occupant::Shrub, Scenery::Juniper) => plant(
                &self.juniper_wood[v],
                &self.plant_wood,
                Some((&self.juniper_leaves[v], &self.juniper_leaf[tint])),
            ),
            (Occupant::Shrub, Scenery::DeadScrub) => {
                plant(&self.dead_wood[v], &self.plant_wood, None)
            }
            (Occupant::Shrub, Scenery::Cycad) => plant(
                &self.cycad_wood[v],
                &self.plant_wood,
                Some((&self.cycad_leaves[v], &self.cycad_leaf[tint])),
            ),
            (Occupant::Shrub, Scenery::Flowers) => {
                let palette = (hash01(key, 0xf10e_9a1e) * plants::FLOWER_PALETTES as f32) as usize
                    % plants::FLOWER_PALETTES;
                plant(
                    &self.flower_heads[palette * PLANT_POOL + v],
                    &self.flower,
                    Some((&self.flower_base[v], &self.bush_leaf[tint])),
                )
            }
            (Occupant::Shrub, Scenery::Shrub) => {
                let i = v + if tall_bush(key) { PLANT_POOL } else { 0 };
                plant(
                    &self.shrub_wood[i],
                    &self.plant_wood,
                    Some((&self.shrub_leaves[i], &self.bush_leaf[tint])),
                )
            }
            (Occupant::BerryBush, _) => Plant {
                wood: &self.berry_wood[v],
                wood_mat: &self.plant_wood,
                leaves: Some((&self.berry_leaves[v], &self.bush_leaf[tint])),
                fruit: Some((
                    &self.berry_fruit[v + if red_berries(key) { 0 } else { PLANT_POOL }],
                    &self.berry,
                )),
            },
            (Occupant::Hemp, _) => plant(
                &self.hemp_stalk[v],
                &self.hemp_wood,
                Some((&self.hemp_leaves[v], &self.hemp_leaf[tint])),
            ),
            // The sim's cactus (`terrain::cactus_at`), whatever the spread:
            // it stands, and pricks, until it is swung down.
            (Occupant::Cactus, _) => plant(&self.cactus[v], &self.plant_wood, None),
            // The wild crops: farming v2's ripe corn and pumpkin, stalk and
            // vine on hemp's bend, and their fruit.
            (Occupant::WildCorn, _) => Plant {
                wood: &self.corn_stalk[v],
                wood_mat: &self.hemp_wood,
                leaves: Some((&self.corn_leaves[v], &self.corn_leaf[tint])),
                fruit: Some((&self.corn_ears, &self.corn_ear)),
            },
            (Occupant::WildPumpkin, _) => Plant {
                wood: &self.pumpkin_vine[v],
                wood_mat: &self.hemp_wood,
                leaves: Some((&self.pumpkin_leaves[v], &self.pumpkin_leaf[tint])),
                fruit: Some((&self.pumpkin_fruit, &self.pumpkin_skin)),
            },
            _ => return None,
        })
    }

    /// Every material this pool builds, by name.
    ///
    /// **Exists for `tests/fresnel.rs` and for nothing else.** Every
    /// `reflectance` in the client was authored 8–70× under physical because
    /// the field is a remap and not a slider (`render::fresnel`), and the
    /// defect is invisible to every other gate here: it changes no triangle, no
    /// handle, no bit on the wire. The only way to catch the next one is to
    /// read back what actually reached the asset store and ask what F0 it
    /// delivers, which needs the handles.
    ///
    /// Named rather than indexed so a failure says *which* surface is wrong.
    pub fn materials(&self) -> Vec<(&'static str, &Handle<StandardMaterial>)> {
        // The tinted classes contribute every tint, not a representative: a
        // pool built by `map` could have one entry authored differently and
        // this is the gate that would say so.
        let mut out: Vec<(&'static str, &Handle<StandardMaterial>)> = Vec::new();
        for (name, pool) in [
            ("foliage", &self.foliage),
            ("bush_leaf", &self.bush_leaf),
            ("hemp_leaf", &self.hemp_leaf),
            ("corn_leaf", &self.corn_leaf),
            ("pumpkin_leaf", &self.pumpkin_leaf),
            ("fern_leaf", &self.fern_leaf),
            ("juniper_leaf", &self.juniper_leaf),
            ("cycad_leaf", &self.cycad_leaf),
            ("palm_frond", &self.palm_frond),
            ("palm_bark", &self.palm_bark),
            ("needle", &self.needle),
            ("leaf", &self.leaf),
            ("rock", &self.rock),
            ("bark", &self.bark),
            ("birch", &self.birch),
        ] {
            out.extend(pool.iter().map(|h| (name, h)));
        }
        out.extend([
            ("ore_stone", &self.ore_stone),
            ("ore_metal", &self.ore_metal),
            ("ore_sulfur", &self.ore_sulfur),
            ("wood", &self.wood),
            ("metal", &self.metal),
            ("stone", &self.stone),
            ("plant_wood", &self.plant_wood),
            ("hemp_wood", &self.hemp_wood),
            ("berry", &self.berry),
            ("corn_ear", &self.corn_ear),
            ("pumpkin_skin", &self.pumpkin_skin),
            ("flower", &self.flower),
            ("painted", &self.painted),
            ("oil_red", &self.oil_red),
            ("rubber", &self.rubber),
        ]);
        out
    }

    /// Read-only handles the fell gate compares against.
    pub fn stump_mesh(&self) -> &Handle<Mesh> {
        &self.stump
    }
    pub fn pine_mesh(&self, variant: usize) -> &Handle<Mesh> {
        &self.pines[variant % self.pines.len()]
    }
    pub fn pine_variants(&self) -> usize {
        self.pines.len()
    }
    /// The canopy half of a variant. Indexed modulo the pool for the reason
    /// `pine_mesh` is: the two arrays are built from one `conifers` vector, so
    /// a variant that is valid for one is valid for the other, and a raw index
    /// would panic the client rather than wrap if that ever stopped holding.
    pub fn needle_mesh(&self, variant: usize) -> &Handle<Mesh> {
        &self.needles[variant % self.needles.len()]
    }
    pub fn impostor_mesh(&self, variant: usize) -> &Handle<Mesh> {
        &self.impostors[variant % self.impostors.len()]
    }
    pub fn wood_material(&self) -> &Handle<StandardMaterial> {
        &self.wood
    }
    /// The standing tree's trunk material. `foliage_material` used to be this
    /// and no longer is: the bark half wears a photograph now, so the fell
    /// gate's "a restored tree is a tree again" assertion compares against
    /// this handle.
    /// The trunk material a slot with this key draws. **Takes the key now**:
    /// the class is a `TINT_POOL` of value-tinted copies, so "the bark
    /// material" is not one handle and a gate comparing against a fixed one
    /// would pass only for the quarter of slots that happened to land on it.
    pub fn bark_material(&self, key: u32) -> &Handle<StandardMaterial> {
        &self.bark[tint_of(key)]
    }
    /// The trunk material a tree of this variant draws at this key: pine
    /// bark for a conifer, birch for a broadleaf. The one place the choice is
    /// made, like [`Self::canopy_material`].
    pub fn trunk_material(&self, variant: usize, key: u32) -> &Handle<StandardMaterial> {
        if tree::species_of(variant) == tree::PALM {
            return &self.palm_bark[tint_of(key)];
        }
        match tree::SPECIES[tree::species_of(variant)].tree_type {
            bevy_procedural_tree::enums::TreeType::Evergreen => &self.bark[tint_of(key)],
            bevy_procedural_tree::enums::TreeType::Deciduous => &self.birch[tint_of(key)],
        }
    }
    /// The desert twin of a rock or ore model's material
    /// ([`Self::fill_twins`]).
    pub fn desert_twin(&self, m: &Handle<StandardMaterial>) -> Option<&Handle<StandardMaterial>> {
        self.desert_rock
            .iter()
            .find(|(src, ..)| src == m)
            .map(|(_, d, ..)| d)
    }
    /// Fill each desert twin from its model's own material the first frame
    /// that has loaded: the same maps, tinted. Until then a twin is the blank
    /// default material — a white dome on the sand.
    fn fill_twins(&mut self, materials: &mut Assets<StandardMaterial>) {
        for (src, dst, tint, done) in self.desert_rock.iter_mut().filter(|t| !t.3) {
            let Some(m) = materials.get(&*src) else {
                continue;
            };
            let mut m = m.clone();
            let c = m.base_color.to_linear();
            m.base_color = Color::linear_rgba(
                c.red * tint[0],
                c.green * tint[1],
                c.blue * tint[2],
                c.alpha,
            );
            *done = materials.insert(dst.id(), m).is_ok();
        }
    }
    /// The foliage material a slot with this key draws — the bush, the far
    /// hull and the outer ring all wear it. Keyed for [`Self::bark_material`]'s
    /// reason.
    pub fn foliage_material(&self, key: u32) -> &Handle<StandardMaterial> {
        &self.foliage[tint_of(key)]
    }
    /// The canopy material a tree of this variant draws at this key: the
    /// needle sprig for a conifer, the leaf cluster for a broadleaf. The one
    /// place the choice is made, so `spawn_slot` and the gate that reads the
    /// ECS back cannot disagree.
    pub fn canopy_material(&self, variant: usize, key: u32) -> &Handle<StandardMaterial> {
        let tint = tint_of(key);
        // The palm's crown is fronds of the cycad's card (`tree::palm_crown`).
        if tree::species_of(variant) == tree::PALM {
            return &self.palm_frond[tint];
        }
        match tree::SPECIES[tree::species_of(variant)].tree_type {
            bevy_procedural_tree::enums::TreeType::Evergreen => &self.needle[tint],
            bevy_procedural_tree::enums::TreeType::Deciduous => &self.leaf[tint],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A soup baked for a material with no normal map wears the layout of one
    /// baked with: the layout is the pipeline every soup is prewarmed with
    /// (`tests/prewarm.rs`), and the tangent's presence is what keeps Bevy
    /// from flipping a double-sided back face ([`Soup::mesh_unmapped`]).
    #[test]
    fn an_unmapped_soup_keeps_the_mapped_layout() {
        let soup = || {
            let mut s = Soup::default();
            s.tri(Vec3::ZERO, Vec3::Z, Vec3::X, |_| [1.0; 4], None, 0.0);
            s
        };
        let layout =
            |m: &Mesh| -> Vec<_> { m.attributes().map(|(a, _)| (a.id, a.format)).collect() };
        assert_eq!(layout(&soup().mesh()), layout(&soup().mesh_unmapped()));
    }
}
