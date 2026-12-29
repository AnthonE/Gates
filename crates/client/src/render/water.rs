//! The sea: a graded volume with a swell on it, not a blue plate.
//!
//! **Bevy draws; it does not decide.** Nothing here is gameplay — the sim's
//! only fact about water is `terrain::SEA_LEVEL` and the swim rule in
//! `TERRAIN.md` §3, and the surface drawn here is deliberately not consulted
//! by either. A wave that pushed a player would be sim state in the ECS.
//!
//! ## What this is, and the order it was built in
//!
//! `reference/WATER.md` §1 is the reference game's own published build order
//! for the same problem, and this file follows it because their order is the
//! surprising one: **a surface, then its optics, then its motion, then its
//! reflections, then its foam** — waves third, not first. So:
//!
//! 1. **The surface** is one eye-centred mesh with a uniform core and a
//!    geometric skirt, reaching past the island in every direction. One mesh
//!    rather than a near grid plus a far plane, because two translucent
//!    surfaces that overlap blend twice and the sea would darken along a seam
//!    that moves with the player.
//! 2. **The optics are a volume** (§2): colour and alpha both come from
//!    `exp(-depth · extinction)` — the reference's "depth-based colour
//!    extinction and thickness-based visibility" are one arithmetic here
//!    because they are one physical fact. The old plane was one colour at one
//!    alpha, which is what §2 replaced there.
//! 3. **The motion** is a sum of four directional waves with analytic
//!    gradients, each retired where the mesh under it is too coarse to carry
//!    it (see [`band_weight`]) — the same "retire an octave on its own
//!    footprint" law the ground's material already runs on (`TERRAIN.md` §4).
//!    Below the shortest of them the detail is a tiling ripple normal map that
//!    scrolls (see [`ripple_map`]). The weather's wind raises them, longest
//!    most ([`SeaState`]): a storm is a different sea, not the same one lit
//!    darker.
//! 4. **The reflection is the sky, and only the sky** (§5 and §6 read
//!    together): screen-space reflection is the expensive half of water in
//!    the reference's own settings screen, and the payoff they name is putting
//!    the *sky* into the reflection. `assets/shaders/water.wgsl` reflects an
//!    analytic clear sky ([`sky_light`]) plus the cloud deck's own cubemap
//!    (the `Skybox` image) through Schlick's Fresnel, and draws a sun glint off
//!    the scene's own directional light. It used to be the camera's
//!    `EnvironmentMapLight` specular, which is the hemisphere FILL — a flat
//!    low-frequency ambient — so the sea reflected an even teal-grey and no
//!    sky at all.
//! 5. **Foam** is a band *standing off* the waterline, slope-weighted (their
//!    published sentence about their own ocean foam is that it is "mostly
//!    visible on terrain slopes with higher inclination", §4), with its
//!    contour displaced by noise and its level surged by the swell. Every one
//!    of those three is there to stop the shore reading as a drawn line — see
//!    [`FOAM_PEAK_M`], [`FOAM_JITTER_M`] and [`foam_surge`]. The land half of
//!    the same job is `terrain_mesh::wet_factor`.
//!
//! ## The optics are per pixel now, off the depth prepass
//!
//! The mesh carries two numbers a vertex — the foam, and the water column read
//! off `terrain::height` — and the shader grades colour and alpha itself. On
//! the desktop the camera has a `DepthPrepass` (SSAO requires it), so the
//! shader reads the depth of whatever is BEHIND the surface and uses the
//! water's own height over it: a boulder, a foundation or a wading player
//! fades the sea to nothing where it meets them, and wears a broken lip of
//! foam. A browser has no prepass (`rig.rs`), and the same shader falls back
//! to the interpolated vertex column, which is the old behaviour.
//!
//! ## The frame cost, and where it is paid
//!
//! Two budgets, deliberately split:
//!
//! - **On a snap** (the eye crossing a [`SNAP_M`] cell): every vertex's world
//!   position, UV, depth and static colour are rebuilt. That is ~7.9 k
//!   `terrain::height` taps — less than the ground streamer already pays every
//!   frame for one 65² chunk and its normals, so it is not a new class of
//!   cost.
//! - **Every frame**: the phases and the material's uniform, on the CPU, and
//!   nothing else there. The surface itself — four sines a vertex, the
//!   breakers, the foam — is the vertex stage's (`water.wgsl`), and no mesh is
//!   written or re-uploaded between snaps. No `terrain` taps, no allocation.

use bevy::asset::{Asset, RenderAssetUsages};
use bevy::camera::primitives::Aabb;
use bevy::camera::visibility::NoAutoAabb;
use bevy::image::{ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::math::Affine2;
use bevy::mesh::{
    Indices, MeshVertexAttribute, MeshVertexBufferLayoutRef, PrimitiveTopology,
    VertexAttributeValues,
};
use bevy::pbr::{
    ExtendedMaterial, MaterialExtension, MaterialExtensionKey, MaterialExtensionPipeline,
};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension, VertexFormat,
};
use bevy::shader::ShaderRef;
use sim_core::terrain::{self, SEA_LEVEL};

use super::weather::WeatherNow;
use super::{Eye, Net, WorldEntity, WorldId};

// ---------------------------------------------------------------------------
// The mesh: a uniform core with a geometric skirt.
// ---------------------------------------------------------------------------

/// Vertex spacing in the uniform core, metres.
///
/// It bounds the shortest wave the *mesh* can carry: [`band_weight`] retires a
/// wave whose quarter-wavelength is under the local spacing, so 2 m of core
/// admits everything at or above 8 m and `tests/water.rs` asserts the shortest
/// wave in [`WAVES`] clears it. Everything below that wavelength is the ripple
/// map's, which is a texture and does not care.
pub const STEP_M: f32 = 2.0;

/// Half-extent of the uniform core, metres. Past this the spacing grows
/// geometrically.
pub const CORE_M: f32 = 64.0;

/// How much each skirt step grows over the last. 1.7 puts the first skirt gap
/// at 3.4 m — barely coarser than the core, so the wave weights fade rather
/// than step at the join.
pub const SKIRT_RATIO: f32 = 1.7;

/// How far the mesh must reach, metres. The island is
/// `terrain::ISLAND_SIZE` across, so a player standing on one shore has to
/// have sea drawn past the far one; this is that diagonal with margin.
pub const SEA_REACH_M: f32 = sim_core::terrain::ISLAND_SIZE * 1.27;

/// Where the sheet ends, metres: one flat ring past [`SEA_REACH_M`]. Without
/// it the edge showed from a mountain top, and from the crown's ride, 3 km up,
/// a third of the way down the screen; out here it lies on the horizon.
pub const SEA_RIM_M: f32 = 120_000.0;

/// Where the sheet draws in the transparent pass (`StandardMaterial::depth_bias`,
/// more negative first): over the sky's layers (`deck::SKY_FOG_ORDER`), under
/// everything in the world. Its entity is at the eye, so sorted by distance it
/// went last, and cut every light with sea behind it off at the waterline.
pub const SEA_ORDER: f32 = -1.0e6;

/// The grid re-centres on a lattice this coarse, metres.
///
/// **Snapping is what makes the depth cache legal.** An eye-centred grid that
/// followed the camera continuously would move every vertex every frame, so
/// every `terrain::height` tap would be stale every frame. Snapped, the world
/// positions are constant between crossings and the expensive half is paid
/// ~0.6 times a second at a walk.
pub const SNAP_M: f32 = 8.0;

/// How far out vertices carry a *sampled* depth. Past this the water is deep
/// by fiat.
///
/// Legal because the sea is drawn after the opaque pass and depth-tested: any
/// far vertex that is actually over land is behind the ground mesh and never
/// reaches the blend. What it must not do is read *shallow* over land it can
/// see past, which this radius keeps well outside.
pub const DEPTH_R_M: f32 = 220.0;

/// The depth a vertex past [`DEPTH_R_M`] is given. Any value that saturates
/// [`transmittance`] will do; this one is finite and five times the sea
/// floor's own depth, which keeps every curve in this file on ordinary
/// arithmetic.
pub const DEEP_SENTINEL_M: f32 = 64.0;

/// The island's open-water map, texels a side over [`terrain::ISLAND_SIZE`]
/// (32 m each). Past [`DEPTH_R_M`] no vertex is sampled, and the skirt's
/// vertices are too far apart to find a lake if they were, so the fragment
/// reads how much of the water is open sea off this map instead: a far lake
/// stays calm and lake-coloured rather than taking the sea's swell.
pub const OPEN_MAP_TEX: usize = 128;
/// Rows of the open map built a frame ([`build_open_map`]): 256 height taps,
/// the whole island in about a second.
const OPEN_MAP_ROWS: usize = 2;

// ---------------------------------------------------------------------------
// The waves.
// ---------------------------------------------------------------------------

/// One directional wave. `dir` is a unit vector in world XZ — asserted, not
/// assumed (`tests/water.rs`).
#[derive(Clone, Copy)]
pub struct Wave {
    pub dir: [f32; 2],
    /// Wavelength, metres.
    pub len_m: f32,
    /// Amplitude, metres. Peak displacement is [`SHAPE_PEAK`] times this.
    pub amp_m: f32,
}

/// How many waves the swell is made of.
pub const WAVE_COUNT: usize = 4;

/// The swell (`DECISIONS.md` §open, "water v0") — the CLEAR sea's. Wind above
/// the clear preset's raises each of these by its own gain ([`SeaState`],
/// [`STORM_GAIN`]); every gate on this table is a gate on the calm end.
///
/// Four lengths roughly an octave apart, on four bearings inside a ~50° fan —
/// a real sea state is a narrow-ish directional spectrum, and four wave trains
/// crossing at right angles read as a bathtub. The directions are authored as
/// unit vectors rather than as angles because nothing in this repo takes a
/// trig call it can avoid taking offline.
pub const WAVES: [Wave; WAVE_COUNT] = [
    Wave {
        dir: [0.9397, 0.3420],
        len_m: 52.0,
        amp_m: 0.42,
    },
    Wave {
        dir: [0.7660, 0.6428],
        len_m: 31.0,
        amp_m: 0.26,
    },
    Wave {
        dir: [0.9848, -0.1736],
        len_m: 17.0,
        amp_m: 0.13,
    },
    Wave {
        dir: [0.6428, -0.7660],
        len_m: 9.0,
        amp_m: 0.06,
    },
];

/// Gravity, m/s². The wave speeds are **derived, not chosen**: a deep-water
/// gravity wave runs at `ω = sqrt(g·k)`, so a 52 m swell has a 5.8 s period
/// and a 9 m chop has a 2.4 s one, and the long waves outrun the short ones by
/// construction. Picking four speeds by eye is how a sea ends up looking like
/// a scrolling texture.
pub const GRAVITY: f32 = 9.81;

/// Peak of [`shape`], in units of amplitude. `2u² − 0.75` at `u = 1`.
pub const SHAPE_PEAK: f32 = 1.25;
/// Peak of `d(shape)/dθ`, in units of amplitude·k. Maximised at `sin θ = 0.5`,
/// where `(1 + sin θ)·cos θ = 1.5·cos 30°`.
pub const SHAPE_MAX_SLOPE: f32 = 1.299_038;

/// How many pixel footprints a wave must span per half wavelength to be drawn
/// per pixel — [`band_weight`]'s rule with the pixel for the mesh spacing.
pub const PX_FOOTPRINT_K: f32 = 1.0;
/// The same for the normal the cloud deck is reflected off: twice the
/// footprint, because the deck has no mips and a swell finer than that turns
/// its noise into glitter (`water.wgsl`'s `sky_radiance`).
pub const DECK_FOOTPRINT_K: f32 = 2.0;
/// How far a pixel's footprint may stretch down the view before its long
/// side counts too. A crest holds together only a few wavelengths along its
/// length, so a footprint that long averages even a crest running down the
/// view ray; without it the long-crested swell fans to a point on the
/// horizon. 16, as anisotropic filtering caps it.
pub const PX_ANISO_MAX: f32 = 16.0;
/// `E[ds²]` of [`shape`] over a whole cycle: `(1 + sin θ)² cos² θ` averages
/// to ⅝. A wave's slope variance is this times `(a·k)²`.
pub const SHAPE_SLOPE_VAR: f32 = 0.625;
/// The least `N·V` a front-facing pixel's swell normal may show the eye. A
/// wave face turned past the view at the horizon reflects the sea under it,
/// which a mirror sky cannot draw; it is bent back to graze instead, at
/// most to the flat sea's own `N·V` (the far flat sea shows the eye less).
pub const HORIZON_NDOTV: f32 = 0.05;
/// How far ahead of a breaker's crest its front softens, metres: the white
/// arrives over this, not in one pixel.
pub const SURF_FRONT_M: f32 = 0.3;

/// A crest-sharpened sine and its derivative, both in θ.
///
/// `u = ½ + ½·sin θ`, `s = 2u² − ¾`. Squaring is the whole trick and it is
/// chosen for what it costs as much as for what it does: real water has sharp
/// crests and long flat troughs, `u²` produces exactly that asymmetry, and the
/// alternative — a fractional power — is a `powf` per wave per vertex, which
/// at 7.9 k vertices is the frame budget. The `¾` is the DC term that keeps
/// the mean at zero (`E[u²] = 3/8`), without which the sea would sit a couple
/// of decimetres below `SEA_LEVEL` and the shoreline would be drawn in the
/// wrong place.
pub fn shape(theta: f32) -> (f32, f32) {
    let (sin, cos) = theta.sin_cos();
    let u = 0.5 + 0.5 * sin;
    (2.0 * u * u - 0.75, 2.0 * u * cos)
}

/// Angular frequency of a deep-water wave of this length, rad/s.
pub fn omega(len_m: f32) -> f32 {
    let k = std::f32::consts::TAU / len_m;
    (GRAVITY * k).sqrt()
}

/// How much of a wave survives on a mesh with this vertex spacing.
///
/// Full at a quarter wavelength or finer, gone at a half, smooth between. **A
/// wave sampled at half its own wavelength is not a coarse wave, it is a
/// different wave**: it aliases into a long, slow, wrong one that crawls
/// across the horizon, and no amount of amplitude tuning removes it. This is
/// the ground material's own law — retire an octave on the footprint that
/// samples it, never on a distance (`TERRAIN.md` §4) — applied to geometry
/// instead of to a texture, and it is why the far sea flattens without a
/// single "fade the waves out past N metres" constant.
pub fn band_weight(spacing_m: f32, len_m: f32) -> f32 {
    let quarter = len_m * 0.25;
    let half = len_m * 0.5;
    if spacing_m <= quarter {
        return 1.0;
    }
    if spacing_m >= half {
        return 0.0;
    }
    let t = (half - spacing_m) / (half - quarter);
    t * t * (3.0 - 2.0 * t)
}

/// Depth at which the swell is at full height, metres.
pub const SHOAL_FULL_M: f32 = 3.5;

/// How much of the swell survives in water this deep.
///
/// Zero at the waterline, and that is a hard requirement rather than a taste:
/// a wave with amplitude left at zero depth lifts the surface above the beach
/// it is meeting, and the sea visibly climbs the sand and sits there. Real
/// water solves this by breaking; we have no breaker, so the amplitude goes to
/// zero and [`shore_foam`] is what stands in for the energy that went
/// somewhere. `reference/WATER.md` §3 has the reference's answer (two
/// simulations faded by depth) and §9.7 says why it is not ours.
pub fn shoal(depth_m: f32) -> f32 {
    let t = (depth_m / SHOAL_FULL_M).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The wave field: surface height above [`SEA_LEVEL`] and its world-XZ
/// gradient, at one point, with each wave of [`WAVES`] raised by its `swell`
/// gain ([`SeaState::swell`]; all ones for the clear sea).
///
/// `phase` is per-wave and advanced by the caller, never `k·x − ω·t` off a
/// clock: an `f32` elapsed-seconds multiplied by a wavenumber loses its low
/// bits within an hour of play, and a session is longer than that. Advancing
/// each wave's own phase by `ω·dt` and wrapping it to `[0, τ)` is exact for
/// as long as the process lives.
///
/// **The gradient treats `weight` as locally constant**, which it is not —
/// the band weights and the shoaling fade both vary with position. They vary
/// over tens of metres where the waves vary over metres, so the error is in
/// the third decimal of a normal; `tests/water.rs` asserts the gradient
/// against finite differences at fixed weights, which is the property this
/// function actually claims.
pub fn wave_field(
    x: f32,
    z: f32,
    phase: &[f32; WAVE_COUNT],
    swell: &[f32; WAVE_COUNT],
    spacing_m: f32,
    shoal: f32,
) -> (f32, f32, f32) {
    let (mut h, mut gx, mut gz) = (0.0f32, 0.0f32, 0.0f32);
    for (i, w) in WAVES.iter().enumerate() {
        let weight = band_weight(spacing_m, w.len_m) * shoal;
        if weight <= 0.0 {
            continue;
        }
        let k = std::f32::consts::TAU / w.len_m;
        let (s, ds) = shape(k * (w.dir[0] * x + w.dir[1] * z) + phase[i]);
        let a = w.amp_m * swell[i] * weight;
        h += a * s;
        gx += a * ds * k * w.dir[0];
        gz += a * ds * k * w.dir[1];
    }
    (h, gx, gz)
}

/// [`wave_field`] for a whole grid, once, into `out` as `[h, gx, gz]`: the
/// CPU's statement of the grid's swell, which the vertex stage draws and
/// nothing at runtime calls any more.
///
/// **The one statement of which axis a coordinate belongs to.** `coords[ix]`
/// is an X offset and `coords[iz]` is a Z one (the mesh's positions and
/// [`Sea::statics`] follow it); the
/// grid is square and the wave set is not, so a transposed pair produces a
/// sea whose swell runs across its own gradient — a picture nothing here
/// measures and a person would have to notice. `tests/water.rs` pins the
/// mapping against a direct call.
///
/// `out` is the caller's buffer and is written for the first `n·n` entries;
/// anything shorter is a caller bug and panics on the index rather than
/// quietly leaving the tail of the sea on the previous frame's surface.
pub fn resolve_field(
    centre: Vec2,
    coords: &[f32],
    spacing: &[f32],
    shoal: &[f32],
    phase: &[f32; WAVE_COUNT],
    swell: &[f32; WAVE_COUNT],
    out: &mut [[f32; 3]],
) {
    let n = coords.len();
    for iz in 0..n {
        for ix in 0..n {
            let i = iz * n + ix;
            let x = centre.x + coords[ix];
            let z = centre.y + coords[iz];
            let sp = spacing[ix].max(spacing[iz]);
            let (h, gx, gz) = wave_field(x, z, phase, swell, sp, shoal[i]);
            out[i] = [h, gx, gz];
        }
    }
}

/// The surface normal for a gradient out of [`wave_field`].
pub fn wave_normal(gx: f32, gz: f32) -> Vec3 {
    Vec3::new(-gx, 1.0, -gz).normalize()
}

// ---------------------------------------------------------------------------
// The sea state: what the weather's wind does to the swell.
// ---------------------------------------------------------------------------

/// The wind (`WeatherNow::wind`, `0..=1`) at and under which the sea is
/// [`WAVES`] as authored: the clear preset's own 200‰ (`sim_core::weather`'s
/// table), so a clear day draws exactly the sea every gate on the wave set
/// measures, and the fog preset's lull (100‰) does not flatten it further.
/// `tests/water.rs` pins it to the sim's table.
pub const CALM_WIND: f32 = 0.2;

/// What a full storm multiplies each wave of [`WAVES`] by, in the same order.
///
/// **Longest first and most**, because that is what wind does to a sea: the
/// energy it adds piles into ever longer waves (a wind sea's spectral peak
/// moves down in frequency as the wind rises), while short chop is already
/// near the steepness at which it breaks and turns to foam instead. One gain
/// on all four would draw the clear sea taller; this draws a different sea,
/// one the 52 m swell dominates. The wavelengths stay put: a length that
/// moved with the weather would slide every far crest sideways as `k·x`
/// changed under it, and [`band_weight`]'s retirement would move with it.
///
/// Held by `tests/water.rs` to the same Gerstner limit as the clear sea, and
/// to never baring the seabed in a trough.
pub const STORM_GAIN: [f32; WAVE_COUNT] = [2.8, 2.4, 1.9, 1.6];

/// What a full storm multiplies the breakers by ([`SURF_AMP_M`]).
pub const STORM_SURF_GAIN: f32 = 2.0;

/// How rough the sea is, `0` (the clear sea) to `1` (a storm), off the
/// weather's wind.
///
/// Quadratic in the wind over [`CALM_WIND`], because a sea's height goes as
/// the square of the wind that raised it (a fully developed sea's significant
/// height is `∝ U²`): mild rain (400‰) barely lifts it, heavy rain (600‰) is
/// a quarter of the way, a storm (1000‰) is all of it.
///
/// **A function of the wind and nothing else**, like the sky it sits under
/// (`render/weather.rs`): the wind is `weather::now(seed, tick, env)`, so
/// every client at one campfire draws one sea without a byte of it on the
/// wire, and the weather's own fades — 20 s for an admin's `/weather`, 15 min
/// on the schedule — are the sea building and dropping. A local lag on top
/// would be a sea that differed by when you joined.
pub fn sea_state(wind: f32) -> f32 {
    let t = ((wind - CALM_WIND) / (1.0 - CALM_WIND)).clamp(0.0, 1.0);
    t * t
}

/// The gains a sea state puts on the authored waves: per wave of the swell,
/// and on the breakers.
///
/// **Gains on the amplitudes and nothing else.** The phases are advanced at
/// each wave's own `ω` whatever the weather, so a sea that rises mid-swell
/// rises in place rather than jumping; the shoaling and the band weights are
/// multiplied in after, so the swell still dies at the waterline and still
/// retires on the skirt's spacing in a storm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SeaState {
    /// Per wave of [`WAVES`], on its `amp_m`.
    pub swell: [f32; WAVE_COUNT],
    /// On the breakers' envelope ([`surf_envelope`]).
    pub surf: f32,
}

impl SeaState {
    /// The clear sea: [`WAVES`] and [`SURF_AMP_M`] as authored.
    pub const CALM: Self = Self {
        swell: [1.0; WAVE_COUNT],
        surf: 1.0,
    };

    /// The sea at roughness `s` ([`sea_state`], `0..=1`). Exactly
    /// [`SeaState::CALM`] at zero, bit for bit.
    pub fn at(s: f32) -> Self {
        let s = s.clamp(0.0, 1.0);
        Self {
            swell: core::array::from_fn(|i| 1.0 + (STORM_GAIN[i] - 1.0) * s),
            surf: 1.0 + (STORM_SURF_GAIN - 1.0) * s,
        }
    }

    /// The sea this wind raises.
    pub fn of_wind(wind: f32) -> Self {
        Self::at(sea_state(wind))
    }
}

impl Default for SeaState {
    fn default() -> Self {
        Self::CALM
    }
}

// ---------------------------------------------------------------------------
// The optics.
// ---------------------------------------------------------------------------

/// Extinction per metre of water, per channel — the sea's colour, expressed as
/// the thing that causes it.
///
/// Red goes first and green goes furthest, which is *coastal* water rather
/// than open ocean (in clear blue water it is blue that penetrates). That is
/// the correct family for this island and it is also the reference's own
/// stated target: they retuned their ocean to "a more Atlantic/Baltic sea
/// colour" so it would look less out of place (`reference/WATER.md` §2). The
/// Baltic is green because of what is dissolved in it.
pub const EXTINCT: [f32; 3] = [0.62, 0.16, 0.22];

/// **Single-scattering albedo**: of the light [`EXTINCT`] takes out of a beam,
/// the fraction that comes back to the eye rather than being absorbed. `b/σ`
/// in the usual notation, and it is *the sea's colour* in the most direct
/// sense there is.
///
/// **This replaced a two-point lerp between a shallow and a deep body colour,
/// and the difference was visible in the first capture.** A lerp is not wrong
/// so much as backwards-compatible with a misconception: it treats extinction
/// as the thing that darkens the water, so more depth meant a darker body, and
/// the sea rendered as a grey sheet with no colour in it at any distance.
/// Extinction removes light from what is *behind* the water; what the water
/// itself sends you is scatter, and scatter **accumulates** with depth. Green
/// is highest because in coastal water red is nearly all absorption and blue
/// is eaten by what is dissolved in it — the same fact `EXTINCT` states from
/// the other side.
pub const SCATTER_ALBEDO: [f32; 3] = [0.018, 0.125, 0.100];

/// A lake's extinction per metre (water pass, 2026-10-21): murkier than the
/// sea, and browner — fresh water standing over a soft bed carries silt and
/// what leaves drop in it, so blue goes first and green furthest. The
/// reference's lakes read as water from the shore at any depth; with the
/// sea's [`EXTINCT`] a two-metre lake was clear enough to read as sand from a
/// hill, and the map's blue looked like it was somewhere else.
pub const LAKE_EXTINCT: [f32; 3] = [0.85, 0.50, 0.95];

/// A lake's single-scattering albedo: [`SCATTER_ALBEDO`]'s argument with
/// the silt in it — a darker, olive-teal body.
pub const LAKE_SCATTER: [f32; 3] = [0.035, 0.090, 0.060];

/// The most opaque the sea ever gets. Short of 1 on purpose: a fully opaque
/// water surface has no depth cue left at all, and the last few per cent of
/// transmittance are what keep a headland's underwater slope readable.
pub const ALPHA_MAX: f32 = 0.94;

/// Transmittance through `depth_m` of water, per channel.
pub fn transmittance(depth_m: f32) -> [f32; 3] {
    let d = depth_m.max(0.0);
    [
        (-d * EXTINCT[0]).exp(),
        (-d * EXTINCT[1]).exp(),
        (-d * EXTINCT[2]).exp(),
    ]
}

/// Colour and alpha for water this deep, as **premultiplied** LINEAR rgba —
/// which is what the vertex buffer carries and what the material's
/// `AlphaMode::Premultiplied` expects.
///
/// The whole optical model, in three lines, and each line is one of the
/// reference's two named mechanisms or the thing that makes them one:
///
/// - `S_c·(1 − T_c)` is the water's own colour: **depth-based colour
///   extinction**, per channel, accumulating with depth.
/// - `α = 1 − mean(T)` is **thickness-based visibility**: how much of what is
///   behind the surface the water has eaten.
/// - Together they are `src + (1 − α)·dst`, which is exactly the blend the GPU
///   performs — so nothing here is "tuned to look right", it is the volume
///   rendering equation truncated at one scattering event.
///
/// **Why premultiplied, and it is the fix for the defect the first capture
/// showed.** Under `AlphaMode::Blend` the GPU scales the *whole* shaded result
/// by alpha, specular included — so in shallow water, where alpha is near zero
/// because you can see the sand, the sky reflection was scaled away with it,
/// and the shallows rendered as wet sand with a faint sheen. **Fresnel does not
/// know how deep the water is**: a surface at a grazing angle reflects nearly
/// all of the sky whether there is half a metre under it or fifty.
/// `AlphaMode::Premultiplied` blends `src + (1 − α)·dst` and Bevy's
/// `premultiply_alpha` passes the shaded colour through untouched, so the
/// diffuse body carries its own α (multiplied in here), the specular is added
/// at full strength, and the background is attenuated once.
///
/// **The one honest simplification**: a single alpha cannot carry three
/// transmittances, so the *background* is attenuated by the mean while the
/// water's own colour is exact per channel. A per-channel `dst` multiply needs
/// a custom material, which is a shader (`RENDER.md` §8).
pub fn depth_tint(depth_m: f32) -> [f32; 4] {
    let t = transmittance(depth_m);
    let alpha = ((1.0 - (t[0] + t[1] + t[2]) / 3.0) * ALPHA_MAX).clamp(0.0, ALPHA_MAX);
    [
        SCATTER_ALBEDO[0] * (1.0 - t[0]),
        SCATTER_ALBEDO[1] * (1.0 - t[1]),
        SCATTER_ALBEDO[2] * (1.0 - t[2]),
        alpha,
    ]
}

/// How deep the surf band reaches, metres — its OUTER edge.
pub const FOAM_DEPTH_M: f32 = 2.6;
/// Where the wash is thickest, metres of water.
///
/// **Offshore of the waterline, and that is the whole point of this constant.**
/// The first cut peaked foam at zero depth and fell away from there, which put
/// the brightest thing on the sea exactly along the polygon edge where the
/// water meets the sand — the line was not merely visible, it was *outlined*.
/// Look at where surf actually is in a photograph: the water at the very edge
/// is thin, clear and quiet, and the white is a band standing off it, where
/// waves are breaking. Foam that fades to nothing at the waterline is what
/// makes the waterline stop being a line.
pub const FOAM_PEAK_M: f32 = 0.60;
/// Shore slope (rise/run) at which foam is at full strength.
pub const FOAM_SLOPE_FULL: f32 = 0.30;
/// What a flat shore still gets, 0..1 — foam is *mostly* a slope effect, not
/// only one.
pub const FOAM_SLOPE_FLOOR: f32 = 0.35;
/// How far the noise moves the band's own contour, metres of depth.
///
/// **This is the other half of un-drawing the line.** A band keyed on depth
/// alone has edges that are exact iso-depth contours of the seabed, and an
/// iso-contour of a smooth heightfield is a smooth curve — the eye reads it as
/// drafting. Displacing the depth the band is evaluated at, by a noise field in
/// world space, turns both edges into lobes and fingers that run up the beach,
/// which is what surf does.
pub const FOAM_JITTER_M: f32 = 0.55;
/// Wavelength of the coarse octave of that noise, metres. Roughly the size of
/// one lobe of wash.
pub const FOAM_NOISE_M: f32 = 9.0;
/// The quietest the wash gets between surges, as a fraction of its own peak.
/// Not zero: a shoreline that goes completely dry between waves reads as the
/// foam being switched off, not as the water drawing back.
pub const FOAM_SURGE_FLOOR: f32 = 0.45;
/// The most foam a whitecap on the open swell contributes.
pub const CREST_FOAM_MAX: f32 = 0.30;
/// Where a crest starts to cap, as a share of its clear-sea reach, and how
/// much more of the reach it takes to cap fully ([`crest_foam`]).
pub const CREST_FOAM_FROM: f32 = 0.62;
pub const CREST_FOAM_SPAN: f32 = 0.33;
/// Foam colour, LINEAR. Aerated water is bright but it is not paper.
pub const FOAM_BODY: [f32; 3] = [0.55, 0.60, 0.60];
/// Alpha of a fully foamed vertex.
pub const FOAM_ALPHA: f32 = 0.96;

/// Two octaves of value noise in world metres, in `[0, 1]`. The field the wash
/// band's contour is displaced by.
///
/// Built on `props::hash01`, which is the client's one spatial hash — a second
/// noise implementation is a second thing to get seams wrong in.
pub fn foam_noise(x: f32, z: f32) -> f32 {
    fn lattice(x: f32, z: f32) -> f32 {
        let (xi, zi) = (x.floor(), z.floor());
        let (fx, fz) = (x - xi, z - zi);
        let (sx, sz) = (fx * fx * (3.0 - 2.0 * fx), fz * fz * (3.0 - 2.0 * fz));
        let (i, j) = (xi as i32 as u32, zi as i32 as u32);
        let h = |a: u32, b: u32| super::props::hash01(a, b);
        let top = h(i, j) + (h(i.wrapping_add(1), j) - h(i, j)) * sx;
        let bot = h(i, j.wrapping_add(1))
            + (h(i.wrapping_add(1), j.wrapping_add(1)) - h(i, j.wrapping_add(1))) * sx;
        top + (bot - top) * sz
    }
    let coarse = lattice(x / FOAM_NOISE_M, z / FOAM_NOISE_M);
    let fine = lattice(
        x / (FOAM_NOISE_M * 0.34) + 31.0,
        z / (FOAM_NOISE_M * 0.34) - 17.0,
    );
    (coarse * 0.68 + fine * 0.32).clamp(0.0, 1.0)
}

/// Foam at the shore: a band standing off the waterline, weighted by how
/// steeply the ground under it is rising, with its contour displaced by
/// [`foam_noise`].
///
/// The slope term is the reference's own published observation about their
/// ocean foam — "mostly visible on terrain slopes with higher inclination"
/// (`reference/WATER.md` §4) — and it is a statement about the *land*, which
/// is why this takes a terrain slope and not a water one.
///
/// `noise` is in `[0, 1]` and is passed in rather than sampled here so the
/// profile stays a pure function of three scalars and the gate can walk it.
pub fn shore_foam(depth_m: f32, slope: f32, noise: f32) -> f32 {
    // Displace the depth the band is read at. Both edges move together, so a
    // lobe that reaches further up the beach is also thicker.
    let d = depth_m + FOAM_JITTER_M * (noise.clamp(0.0, 1.0) - 0.5) * 2.0;
    if d <= 0.0 || d >= FOAM_DEPTH_M {
        return 0.0;
    }
    // Rise from the waterline to the peak, fall from the peak to the outer
    // edge. Smoothstep on both sides: a linear ramp has a visible kink at the
    // top, which on a wide band is another line.
    let t = if d < FOAM_PEAK_M {
        d / FOAM_PEAK_M
    } else {
        1.0 - (d - FOAM_PEAK_M) / (FOAM_DEPTH_M - FOAM_PEAK_M)
    };
    let band = t * t * (3.0 - 2.0 * t);
    let steep = (slope / FOAM_SLOPE_FULL).clamp(0.0, 1.0);
    // The same noise thins the band where it is already thin, so the wash has
    // texture rather than being one flat sheet of white.
    band * (FOAM_SLOPE_FLOOR + (1.0 - FOAM_SLOPE_FLOOR) * steep) * (0.55 + 0.45 * noise)
}

/// The wash running up and drawing back, from the longest wave's own phase.
///
/// **A moving edge cannot be a hard edge**, which is the cheapest thing in this
/// file and close to the most effective: an observer reads a boundary that
/// breathes as a process and a boundary that does not as geometry. Floored at
/// [`FOAM_SURGE_FLOOR`].
pub fn foam_surge(x: f32, z: f32, phase0: f32) -> f32 {
    let w = WAVES[0];
    let k = std::f32::consts::TAU / w.len_m;
    let s = 0.5 + 0.5 * (k * (w.dir[0] * x + w.dir[1] * z) + phase0).sin();
    FOAM_SURGE_FLOOR + (1.0 - FOAM_SURGE_FLOOR) * s
}

/// How high the CLEAR sea's crest can reach at a vertex this shoaled, metres:
/// all four waves of [`WAVES`] at their peak.
///
/// **All four, whatever the mesh spacing keeps.** It once summed only the
/// waves the vertex's spacing still carries ([`band_weight`]), and on the
/// skirt that is the 52 m wave alone, whose every crest reaches its own peak:
/// `crest_foam` capped each one fully, a ring of whitecaps 80–130 m out on a
/// calm day that jumped 8 m on every snap. Against the whole sea's peak a
/// calm crest there tops out under [`CREST_FOAM_FROM`]; a storm's still caps.
pub fn crest_reach(shoal: f32) -> f32 {
    let mut a = 0.0;
    for w in WAVES.iter() {
        a += w.amp_m;
    }
    SHAPE_PEAK * shoal * a
}

/// Whitecaps: foam on the top of the swell itself.
///
/// `reach_m` is the **clear** sea's crest reach at this vertex (`Sea::reach`),
/// whatever the weather, and that is what makes a storm white: a whitecap is a
/// crest higher than the calm sea raises, a storm's crests pass that most of
/// the time, and no second threshold has to be tuned for it. A breeze keeps
/// the old scatter of caps exactly; a storm caps every big crest, at the same
/// [`CREST_FOAM_MAX`], so it is a streaked sea and not a white sheet.
pub fn crest_foam(h: f32, reach_m: f32) -> f32 {
    if reach_m <= 0.0 {
        return 0.0;
    }
    let t = ((h / reach_m) - CREST_FOAM_FROM) / CREST_FOAM_SPAN;
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t) * CREST_FOAM_MAX
}

// ---------------------------------------------------------------------------
// The breakers: shore waves that run toward land.
// ---------------------------------------------------------------------------

/// Breaker wavelength, metres. Long enough for the 2 m core to carry it
/// ([`band_weight`]'s quarter-wavelength rule), short enough that a beach
/// shows two or three lines of them.
pub const SURF_LEN_M: f32 = 14.0;
/// Seconds between two breakers reaching the beach.
pub const SURF_PERIOD_S: f32 = 6.5;
/// Breaker amplitude at full height, metres (peak is [`SHAPE_PEAK`] times it).
pub const SURF_AMP_M: f32 = 0.2;
/// Depth over which a breaker rises from nothing at the waterline to full —
/// zero at the waterline for [`shoal`]'s reason: a wave left standing at zero
/// depth climbs the beach and sits there.
pub const SURF_RISE_M: f32 = 0.9;
/// Depths between which the breakers hand back to the open swell.
pub const SURF_FADE_FROM_M: f32 = 3.0;
pub const SURF_FADE_TO_M: f32 = 7.0;
/// How far from dry ground the distance field reaches, metres; the breakers
/// fade out over its last third.
pub const SURF_REACH_M: f32 = 48.0;
/// The foam a breaking crest carries at its shallowest.
pub const SURF_FOAM_MAX: f32 = 0.75;
/// How far behind its crest a breaker's foam trail reaches before it has
/// faded to a third, in radians of the breaker's own phase (τ is a whole
/// [`SURF_LEN_M`]).
pub const SURF_TRAIL_RAD: f32 = 1.6;
/// The shore wash between two breakers, as a share of its peak. Low: the
/// shallows between bores are clear water over sand, and the white is the
/// bores themselves.
pub const WASH_FLOOR: f32 = 0.12;
/// The depth a bore breaks in fully, and how much deeper it is only a swell
/// again, metres ([`breaker_foam`]).
pub const BREAKER_FROM_M: f32 = 0.8;
pub const BREAKER_SPAN_M: f32 = 2.7;

/// Rust's 2023 water rewrite led with waves that "realistically move towards
/// land": the swell here has four fixed bearings, so it runs along a beach as
/// often as at it. A breaker is phased on the distance to the nearest dry
/// ground instead of on a bearing, so its crests lie along the depth contours
/// — which is what refraction does to a real wave coming in — and the phase
/// advancing moves every crest shoreward.
///
/// How much breaker a vertex carries: none at the waterline, full between
/// [`SURF_RISE_M`] and [`SURF_FADE_FROM_M`] of depth, gone by
/// [`SURF_FADE_TO_M`] and toward the end of the distance field. Times `open`:
/// a lake is calm.
pub fn surf_envelope(depth_m: f32, dist_m: f32, open: f32) -> f32 {
    let smooth = |t: f32| {
        let t = t.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let rise = smooth(depth_m / SURF_RISE_M);
    let fade = 1.0 - smooth((depth_m - SURF_FADE_FROM_M) / (SURF_FADE_TO_M - SURF_FADE_FROM_M));
    let reach = 1.0 - smooth((dist_m - SURF_REACH_M * 0.66) / (SURF_REACH_M * 0.34));
    SURF_AMP_M * rise * fade * reach * open.clamp(0.0, 1.0)
}

/// Distance to the nearest dry vertex over a square block of a uniform grid,
/// metres: a two-pass chamfer (straight and diagonal neighbours), capped at
/// [`SURF_REACH_M`]. `depth` is the whole `n·n` grid; only indices `lo..=hi`
/// on each axis are measured and written, the rest of `out` is set to the
/// cap. Pure, so the gate can drive it.
pub fn shore_distance(depth: &[f32], n: usize, lo: usize, hi: usize, step: f32, out: &mut [f32]) {
    let cap = SURF_REACH_M;
    for v in out.iter_mut() {
        *v = cap;
    }
    if hi < lo || hi >= n {
        return;
    }
    let diag = step * std::f32::consts::SQRT_2;
    for iz in lo..=hi {
        for ix in lo..=hi {
            let i = iz * n + ix;
            if depth[i] <= 0.0 {
                out[i] = 0.0;
            }
        }
    }
    // Forward: from the top-left neighbours.
    for iz in lo..=hi {
        for ix in lo..=hi {
            let i = iz * n + ix;
            let mut d = out[i];
            if ix > lo {
                d = d.min(out[i - 1] + step);
            }
            if iz > lo {
                d = d.min(out[i - n] + step);
                if ix > lo {
                    d = d.min(out[i - n - 1] + diag);
                }
                if ix < hi {
                    d = d.min(out[i - n + 1] + diag);
                }
            }
            out[i] = d;
        }
    }
    // Backward: from the bottom-right neighbours.
    for iz in (lo..=hi).rev() {
        for ix in (lo..=hi).rev() {
            let i = iz * n + ix;
            let mut d = out[i];
            if ix < hi {
                d = d.min(out[i + 1] + step);
            }
            if iz < hi {
                d = d.min(out[i + n] + step);
                if ix < hi {
                    d = d.min(out[i + n + 1] + diag);
                }
                if ix > lo {
                    d = d.min(out[i + n - 1] + diag);
                }
            }
            out[i] = d.min(cap);
        }
    }
}

/// One breaker's height and world-XZ gradient at a vertex, and its foam
/// trail there (`0..=1`; `-1` where there is no breaker field at all).
///
/// `dir` is the unit direction away from the shore (the distance field's own
/// gradient); `phase` advances, so the crests move toward the beach. The
/// trail is 1 as a crest arrives and decays behind it — seaward, since the
/// crest is moving shoreward — which is a breaking bore: a sharp white front
/// and a fading wake, then clear water until the next.
pub fn surf_at(amp: f32, dist_m: f32, dir: [f32; 2], phase: f32) -> (f32, f32, f32, f32) {
    if dir == [0.0, 0.0] {
        return (0.0, 0.0, 0.0, -1.0);
    }
    let k = std::f32::consts::TAU / SURF_LEN_M;
    let theta = k * dist_m + phase;
    let since = (theta - std::f32::consts::FRAC_PI_2).rem_euclid(std::f32::consts::TAU);
    let trail = (-since / SURF_TRAIL_RAD).exp();
    if amp <= 0.0 {
        return (0.0, 0.0, 0.0, trail);
    }
    let (s, ds) = shape(theta);
    let g = amp * ds * k;
    (amp * s, g * dir[0], g * dir[1], trail)
}

/// The foam a breaker itself carries: its trail, scaled by how big it is here
/// and by how shallow — a bore breaks in the shallows and is only a swell
/// further out.
pub fn breaker_foam(amp: f32, depth_m: f32, trail: f32) -> f32 {
    if trail <= 0.0 || amp <= 0.0 {
        return 0.0;
    }
    let breaking = 1.0 - ((depth_m - BREAKER_FROM_M) / BREAKER_SPAN_M).clamp(0.0, 1.0);
    SURF_FOAM_MAX * (amp / SURF_AMP_M) * trail * breaking
}

/// Mix foam into a graded colour. Both sides are premultiplied, so the foam's
/// own colour is premultiplied here too — lerping a premultiplied colour
/// toward a straight one is how foam ends up brighter than the alpha that
/// carries it, which the GPU reads as a surface emitting light.
pub fn with_foam(mut rgba: [f32; 4], foam: f32) -> [f32; 4] {
    let f = foam.clamp(0.0, 1.0);
    for c in 0..3 {
        rgba[c] += (FOAM_BODY[c] * FOAM_ALPHA - rgba[c]) * f;
    }
    rgba[3] += (FOAM_ALPHA - rgba[3]) * f;
    rgba
}

// ---------------------------------------------------------------------------
// One vertex of the surface: what `water.wgsl`'s vertex stage computes.
// ---------------------------------------------------------------------------

/// Per vertex, each wave's share: [`VertexStatics::swell`], `@location(8)`.
pub const ATTRIBUTE_SWELL: MeshVertexAttribute =
    MeshVertexAttribute::new("SeaSwell", 0x7377656c, VertexFormat::Float32x4);
/// Per vertex, the breakers' field: distance, direction (x, z) and envelope,
/// `@location(9)`.
pub const ATTRIBUTE_SURF: MeshVertexAttribute =
    MeshVertexAttribute::new("SeaSurf", 0x73757266, VertexFormat::Float32x4);
/// Per vertex, the clear sea's crest reach, `@location(10)`.
pub const ATTRIBUTE_REACH: MeshVertexAttribute =
    MeshVertexAttribute::new("SeaReach", 0x72656163, VertexFormat::Float32);

/// The sea's one entity. Its translation is the grid centre; the mesh holds
/// the grid's local offsets and never moves itself.
#[derive(Component)]
pub struct SeaSurface;

/// How far the surface can stand above and fall below [`SEA_LEVEL`],
/// metres: every wave and the breakers at the storm's gain, at
/// [`SHAPE_PEAK`] up and ¾ of an amplitude down (`2u² − ¾`).
///
/// **The culling box, now that the CPU never moves a vertex.** The mesh is
/// flat at sea level on the CPU, so the box `calculate_bounds` would derive
/// has no height, and a storm crest seen from below its own trough would be
/// culled with the sea under it.
pub fn surface_bounds() -> (f32, f32) {
    let mut a = SURF_AMP_M * STORM_SURF_GAIN;
    for (w, g) in WAVES.iter().zip(STORM_GAIN) {
        a += w.amp_m * g;
    }
    (SHAPE_PEAK * a, 0.75 * a)
}

/// What one vertex of the sea is this frame: its height over [`SEA_LEVEL`],
/// the world-XZ gradient its normal is built from ([`wave_normal`]), and its
/// foam (`0..=1`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub h: f32,
    pub gx: f32,
    pub gz: f32,
    pub foam: f32,
}

/// What a vertex carries from one snap to the next: everything [`stream`]
/// writes into the mesh for the vertex stage to read.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VertexStatics {
    /// Per wave of [`WAVES`]: its band weight at this spacing times the
    /// shoaling ([`band_weight`] · `Sea::shoal`). [`ATTRIBUTE_SWELL`].
    pub swell: [f32; WAVE_COUNT],
    /// The breakers' distance to dry ground, their unit direction away from
    /// it, and their envelope ([`surf_envelope`]). [`ATTRIBUTE_SURF`].
    pub surf_dist: f32,
    pub surf_dir: [f32; 2],
    pub surf_amp: f32,
    /// The clear sea's crest reach ([`crest_foam`]). [`ATTRIBUTE_REACH`].
    pub reach: f32,
    /// The shore wash before this frame's surge, and the water column, metres
    /// (`UV_1`).
    pub wash: f32,
    pub depth: f32,
}

/// The surface at world `(x, z)`, as the CPU always computed it: the swell
/// ([`wave_field`]), its whitecaps, the breakers and the shore wash. **The
/// reference [`surface_local`] and `water.wgsl` are held to.**
///
/// `phase` is the swell's per-wave phase as [`animate`] advances it, and
/// `surf_phase` the breakers'. Whitecaps are judged on the swell before the
/// breaker is added, or every breaker in the shallows would read as a
/// whitecap on a swell that has shoaled to nothing.
// The spacing and the shoaling stay their own arguments rather than the
// product `VertexStatics::swell` packs, so the reference derives the band
// weights itself and the packing is checked against it, not with it.
#[allow(clippy::too_many_arguments)]
pub fn surface_at(
    x: f32,
    z: f32,
    phase: &[f32; WAVE_COUNT],
    surf_phase: f32,
    state: &SeaState,
    spacing_m: f32,
    shoal_share: f32,
    v: &VertexStatics,
) -> Surface {
    let (h, gx, gz) = wave_field(x, z, phase, &state.swell, spacing_m, shoal_share);
    let caps = crest_foam(h, v.reach);
    // A storm's bores are taller and whiter: the gain rides on the cached
    // envelope, so `breaker_foam` sees the breaker as drawn.
    let amp = v.surf_amp * state.surf;
    let (bh, bgx, bgz, trail) = surf_at(amp, v.surf_dist, v.surf_dir, surf_phase);
    // Where breakers run, the wash surges with them — white as a bore
    // arrives, clear between — and elsewhere (a lake, a far shore past the
    // breakers' field) it breathes with the swell.
    let wash = if v.wash > 0.0 {
        let surge = if trail >= 0.0 {
            WASH_FLOOR + (1.0 - WASH_FLOOR) * trail
        } else {
            foam_surge(x, z, phase[0])
        };
        v.wash * surge
    } else {
        0.0
    };
    Surface {
        h: h + bh,
        gx: gx + bgx,
        gz: gz + bgz,
        foam: (wash + caps + breaker_foam(amp, v.depth, trail)).clamp(0.0, 1.0),
    }
}

/// `x − floor(x)`: WGSL's `fract`, which `f32::fract` is not below zero.
fn fract_floor(x: f32) -> f32 {
    x - x.floor()
}

/// An angle given in cycles, reduced to `[−π, π)` before any trig: WGSL
/// promises `sin` only near zero, and WebGL2 promises nothing.
fn reduced(cycles: f32) -> f32 {
    std::f32::consts::TAU * (fract_floor(cycles + 0.5) - 0.5)
}

/// The swell's phases with the grid centre folded in, in cycles `[0, 1)`:
/// what the vertex stage adds to `dir · local / len`.
///
/// **In `f64`, on the CPU, once a frame.** A wave's argument at a world
/// coordinate reaches thousands of radians across the island, where an `f32`
/// keeps two decimals and a GPU's `sin` keeps none. Folded here, the shader
/// only ever sees a local offset of tens of metres and a phase under one.
pub fn fold_phases(phase: &[f32; WAVE_COUNT], centre: Vec2) -> [f32; WAVE_COUNT] {
    core::array::from_fn(|i| {
        let w = WAVES[i];
        let along =
            f64::from(w.dir[0]) * f64::from(centre.x) + f64::from(w.dir[1]) * f64::from(centre.y);
        let c = f64::from(phase[i]) / std::f64::consts::TAU + along / f64::from(w.len_m);
        (c - c.floor()) as f32
    })
}

/// What the vertex stage hands on, per vertex ([`surface_local`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VertexOut {
    /// Height over [`SEA_LEVEL`]: the swell and the breaker.
    pub h: f32,
    /// The swell's gradient and the breaker's, apart: the swell's normal is
    /// drawn per pixel ([`swell_px`]) and only the breaker's rides the vertex.
    pub g_swell: Vec2,
    pub g_breaker: Vec2,
    /// Whitecaps on the swell alone (`uv_b.x`).
    pub caps: f32,
    /// The distance to dry ground in breaker cycles (`color.b`): linear in
    /// the distance, so it interpolates exactly and the fragment phases the
    /// bore per pixel.
    pub cs: f32,
    /// The bore's foam scale where a breaker field exists, `-1` where none
    /// does (`color.a`): `SURF_FOAM_MAX · amp / SURF_AMP_M · breaking`.
    pub b: f32,
}

/// The vertex stage at local offset `(lx, lz)` from the grid centre, line for
/// line: phases folded ([`fold_phases`]) and every angle reduced in cycles.
/// `surf_cycles` is the breakers' phase over τ. With [`foam_px`] it is the
/// surface `tests/water_carry.rs` holds to [`surface_at`] over the whole
/// grid, and `water.wgsl` is a transcription of the two.
pub fn surface_local(
    lx: f32,
    lz: f32,
    folded: &[f32; WAVE_COUNT],
    surf_cycles: f32,
    state: &SeaState,
    v: &VertexStatics,
) -> VertexOut {
    let tau = std::f32::consts::TAU;
    let mut h = 0.0f32;
    let mut g_swell = Vec2::ZERO;
    for (i, w) in WAVES.iter().enumerate() {
        let inv_len = 1.0 / w.len_m;
        let (s, ds) = shape(reduced(
            (w.dir[0] * lx + w.dir[1] * lz) * inv_len + folded[i],
        ));
        let a = w.amp_m * state.swell[i] * v.swell[i];
        h += a * s;
        g_swell += (a * ds * tau * inv_len) * Vec2::from_array(w.dir);
    }
    let caps = crest_foam(h, v.reach);
    let amp = v.surf_amp * state.surf;
    let mut g_breaker = Vec2::ZERO;
    let mut b = -1.0;
    if v.surf_dir != [0.0, 0.0] {
        if amp > 0.0 {
            let (s, ds) = shape(reduced(v.surf_dist / SURF_LEN_M + surf_cycles));
            h += amp * s;
            g_breaker = (amp * ds * tau / SURF_LEN_M) * Vec2::from_array(v.surf_dir);
        }
        let breaking = 1.0 - ((v.depth - BREAKER_FROM_M) / BREAKER_SPAN_M).clamp(0.0, 1.0);
        b = SURF_FOAM_MAX / SURF_AMP_M * amp * breaking;
    }
    VertexOut {
        h,
        g_swell,
        g_breaker,
        caps,
        cs: v.surf_dist / SURF_LEN_M,
        b,
    }
}

/// The swell's own surge at `(lx, lz)`: wave 0's `sin`, which the wash
/// breathes with where no breaker runs ([`foam_surge`]'s, folded).
pub fn surge_sin(lx: f32, lz: f32, folded: &[f32; WAVE_COUNT]) -> f32 {
    let w = WAVES[0];
    reduced((w.dir[0] * lx + w.dir[1] * lz) / w.len_m + folded[0]).sin()
}

/// A pixel's foam, as the fragment computes it from the vertex stage's
/// outputs: the whitecaps, the shore wash surging with the bores (or the
/// swell, `s0` = [`surge_sin`], where no breaker runs) and the bore itself.
///
/// **The bore is phased per pixel.** Wrapped per vertex and interpolated,
/// its sharp front smeared into a ramp across a whole 2 m triangle and
/// zig-zagged along the diagonals; phased off the interpolated distance
/// (`cs`), the front is where the crest is. It arrives over [`SURF_FRONT_M`]
/// or the pixel, whichever is wider, and a pixel wider than a quarter of a
/// breaker settles to the trail's mean (`cw` is the pixel's span of `cs`).
pub fn foam_px(caps: f32, wash0: f32, cs: f32, b: f32, surf_cycles: f32, s0: f32, cw: f32) -> f32 {
    let tau = std::f32::consts::TAU;
    let smooth = |e0: f32, e1: f32, x: f32| {
        let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    };
    let x = fract_floor(cs + surf_cycles - 0.25);
    let mut trail = (-tau * x / SURF_TRAIL_RAD).exp();
    let lead = cw.max(SURF_FRONT_M / SURF_LEN_M);
    trail += (1.0 - trail) * smooth(1.0 - lead, 1.0, x);
    let mean = SURF_TRAIL_RAD / tau * (1.0 - (-tau / SURF_TRAIL_RAD).exp());
    trail += (mean - trail) * smooth(0.25, 0.6, cw);
    let m = (b + 1.0).clamp(0.0, 1.0);
    let swell_surge = FOAM_SURGE_FLOOR + (1.0 - FOAM_SURGE_FLOOR) * (0.5 + 0.5 * s0);
    let bore_surge = WASH_FLOOR + (1.0 - WASH_FLOOR) * trail;
    let surge = swell_surge + (bore_surge - swell_surge) * m;
    (caps + wash0 * surge + b.max(0.0) * trail).clamp(0.0, 1.0)
}

/// The whole swell's slope variance at a sea state: what a pixel too big to
/// resolve any wave sees as roughness. `SHAPE_SLOPE_VAR · Σ (aᵢ·gainᵢ·kᵢ)²`.
pub fn hidden_slope(state: &SeaState) -> f32 {
    let mut v = 0.0;
    for (w, g) in WAVES.iter().zip(state.swell) {
        let ak = w.amp_m * g * std::f32::consts::TAU / w.len_m;
        v += ak * ak;
    }
    SHAPE_SLOPE_VAR * v
}

/// How much of a wave a footprint keeps, `cycles` the footprint in the
/// wave's own lengths: [`band_weight`]'s law, in the form the fragment
/// writes it (`1 − smoothstep(¼, ½, c)`), with the pixel for the mesh
/// spacing.
pub fn footprint_keep(cycles: f32) -> f32 {
    let t = ((cycles - 0.25) / 0.25).clamp(0.0, 1.0);
    1.0 - t * t * (3.0 - 2.0 * t)
}

/// The swell at one pixel, per pixel: its gradient (`g`), the gradient the
/// cloud deck is reflected off (`gd`, retired at [`DECK_FOOTPRINT_K`]), and
/// the slope variance of what the pixel cannot resolve (`hidden`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SwellPx {
    pub g: Vec2,
    pub gd: Vec2,
    pub hidden: f32,
}

/// [`SwellPx`] at local offset `(lx, lz)`, with `fx`/`fy` the pixel's
/// world-XZ footprint across the screen (`dpdx`/`dpdy` of the position):
/// `water.wgsl`'s `swell_px`, line for line.
///
/// **Every wave retires on the pixel, not on the mesh.** The vertex stage
/// drops a wave where the mesh spacing passes half its length; per pixel it
/// stays until the pixel does, so the swell keeps shaping the reflection and
/// the glitter far past the core — and what a pixel cannot resolve comes back
/// as roughness instead of vanishing.
pub fn swell_px(
    lx: f32,
    lz: f32,
    folded: &[f32; WAVE_COUNT],
    state: &SeaState,
    shoal_share: f32,
    fx: Vec2,
    fy: Vec2,
) -> SwellPx {
    let mut o = SwellPx {
        g: Vec2::ZERO,
        gd: Vec2::ZERO,
        hidden: 0.0,
    };
    let floor = fx.length().max(fy.length()) / PX_ANISO_MAX;
    for (i, w) in WAVES.iter().enumerate() {
        let dir = Vec2::from_array(w.dir);
        let inv_len = 1.0 / w.len_m;
        let c = fx.dot(dir).abs().max(fy.dot(dir).abs()).max(floor) * inv_len;
        let keep = footprint_keep(PX_FOOTPRINT_K * c);
        let keep_d = footprint_keep(DECK_FOOTPRINT_K * c);
        let (_, ds) = shape(reduced(
            (w.dir[0] * lx + w.dir[1] * lz) * inv_len + folded[i],
        ));
        let ak = w.amp_m * state.swell[i] * shoal_share * std::f32::consts::TAU * inv_len;
        o.g += (ak * keep * ds) * dir;
        o.gd += (ak * keep_d * ds) * dir;
        o.hidden += SHAPE_SLOPE_VAR * ak * ak * (1.0 - keep * keep);
    }
    o
}

// ---------------------------------------------------------------------------
// The ripple map.
// ---------------------------------------------------------------------------

/// Ripple map edge, texels.
pub const RIPPLE_TEX: u32 = 256;
/// World size of one ripple tile, metres.
pub const RIPPLE_TILE_M: f32 = 12.0;
/// How fast the ripple layer drifts over the world, tiles per second, and in
/// which direction. Slow: this is capillary detail riding the swell, not a
/// second swell.
pub const RIPPLE_DRIFT: [f32; 2] = [0.028, 0.011];
/// The ripple layer's speed, tiles a second: [`RIPPLE_DRIFT`]'s length.
pub const RIPPLE_SPEED: f32 = 0.030_083;

/// How fast the ripple layer's UV offset moves for a wind blowing toward
/// `wind_dir` (world XZ, unit) at strength `wind` (`0..=1`): faster with the
/// wind, from ⅗ of [`RIPPLE_SPEED`] in a lull. **Against the wind**, because
/// the offset is added to the UV, which slides the pattern the other way —
/// so the ripples run downwind, with the rain, the clouds and the grass.
pub fn ripple_velocity(wind_dir: Vec2, wind: f32) -> Vec2 {
    -RIPPLE_SPEED * (0.6 + 0.8 * wind) * wind_dir
}

/// How often each of the three layers of raindrops on the sea lands, per
/// cell, a second. Three rates no two of which line up, so the rings never
/// pulse together.
pub const RAIN_RATE_HZ: [f32; 3] = [1.3, 1.7, 2.1];
/// What rain adds to the glint's `α²` at full strength: the rings dull the
/// glitter on the water near the eye.
pub const GLINT_RAIN_A2: f32 = 0.01;
/// The layers' cycle counters wrap at this mask (`water.wgsl`'s `& 4095`).
pub const RAIN_CYCLE_MASK: u32 = 4095;

/// One raindrop cell's moment: its phase in its own cycle and which cycle it
/// is on, from the layer's phase and cycle count and the cell's own offset
/// `h` (`0..1`) — `water.wgsl`'s `rain_layer`, in Rust. Continuous across the
/// layer's wrap and across the counter's: a drop never jumps mid-ring, and
/// each cycle re-places it.
pub fn rain_cycle_of(phase: f32, cycle: u32, h: f32) -> (f32, u32) {
    let t = phase + h;
    (fract_floor(t), (cycle + t.floor() as u32) & RAIN_CYCLE_MASK)
}

/// The ripple field, as integer harmonics of the tile so it tiles EXACTLY.
///
/// `(nx, nz, amplitude in metres)`. Non-integer harmonics are the classic way
/// to get a seam every 12 m across the whole ocean, and it is invisible in the
/// generator and obvious in the frame.
const RIPPLES: [(f32, f32, f32); 6] = [
    (3.0, 1.0, 0.030),
    (1.0, -2.0, 0.024),
    (5.0, 3.0, 0.016),
    (-2.0, 5.0, 0.014),
    (7.0, -4.0, 0.009),
    (4.0, 8.0, 0.007),
];

/// Height and UV-space gradient of the ripple field at `(u, v)` in tile units.
fn ripple_at(u: f32, v: f32) -> (f32, f32) {
    let (mut du, mut dv) = (0.0f32, 0.0f32);
    for (nx, nz, a) in RIPPLES {
        let w = std::f32::consts::TAU * (nx * u + nz * v);
        let c = w.cos();
        du += a * c * std::f32::consts::TAU * nx;
        dv += a * c * std::f32::consts::TAU * nz;
    }
    // Per metre, not per tile.
    (du / RIPPLE_TILE_M, dv / RIPPLE_TILE_M)
}

/// The tiling ripple normal map, with its own mip chain.
///
/// **The mips are the load-bearing half and Bevy will not build them.** An
/// `Image` constructed in code has `mip_level_count = 1`, and a one-level
/// normal map on a surface that reaches kilometres is a shimmering carpet of
/// aliased highlights — the failure is not subtle and it is worst exactly
/// where the sea is calmest. Each level is a box filter of the last with the
/// normals renormalized, which also gives the right *behaviour*: averaging
/// normals pulls them toward flat, so distant water goes smooth on its own.
pub fn ripple_map() -> Image {
    let n = RIPPLE_TEX;
    let levels = n.trailing_zeros() + 1;

    // Level 0, as unit normals in tangent space (+Z is the surface normal).
    let mut level: Vec<[f32; 3]> = Vec::with_capacity((n * n) as usize);
    for y in 0..n {
        for x in 0..n {
            let u = (x as f32 + 0.5) / n as f32;
            let v = (y as f32 + 0.5) / n as f32;
            let (du, dv) = ripple_at(u, v);
            let l = (du * du + dv * dv + 1.0).sqrt();
            level.push([-du / l, -dv / l, 1.0 / l]);
        }
    }

    let mut data: Vec<u8> = Vec::with_capacity((n * n * 4 * 2) as usize);
    let mut size = n;
    for lvl in 0..levels {
        if lvl > 0 {
            // Box filter, then renormalize. A normal map averaged and left
            // unnormalized shortens toward the origin and reads as a loss of
            // *lighting*, not of detail.
            let half = size / 2;
            let mut next = Vec::with_capacity((half * half) as usize);
            for y in 0..half {
                for x in 0..half {
                    let mut acc = [0.0f32; 3];
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let s = level[((y * 2 + dy) * size + (x * 2 + dx)) as usize];
                            for c in 0..3 {
                                acc[c] += s[c] * 0.25;
                            }
                        }
                    }
                    let l = (acc[0] * acc[0] + acc[1] * acc[1] + acc[2] * acc[2])
                        .sqrt()
                        .max(1e-6);
                    next.push([acc[0] / l, acc[1] / l, acc[2] / l]);
                }
            }
            level = next;
            size = half;
        }
        for texel in &level {
            for c in texel {
                data.push(((c * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8);
            }
            data.push(255);
        }
    }

    // **`Image::new` asserts `data.len() == width·height·format`, so the mip
    // chain cannot be handed to it** — it only knows about level 0. Build the
    // image from level 0, then declare the chain and swap the whole buffer in.
    // wgpu's `create_texture_with_data` reads the levels back out of it in the
    // order they were written, which is the order they are written above.
    let mut image = Image::new(
        Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data[..(n * n * 4) as usize].to_vec(),
        // **Unorm, not UnormSrgb.** A normal map is a vector, not a colour;
        // sRGB-decoding one bends every normal toward the surface and the
        // whole sea goes glassy.
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = levels;
    image.data = Some(data);
    // **Repeat, and Bevy's default is ClampToEdge.** The UVs here are world
    // metres over `RIPPLE_TILE_M`, so they reach the hundreds; clamped, the
    // entire ocean would be one stretched texel of the tile's edge.
    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
        address_mode_u: ImageAddressMode::Repeat,
        address_mode_v: ImageAddressMode::Repeat,
        mag_filter: ImageFilterMode::Linear,
        min_filter: ImageFilterMode::Linear,
        mipmap_filter: ImageFilterMode::Linear,
        ..default()
    });
    image
}

/// How many bytes [`ripple_map`] should hold for a given edge — the sum of the
/// whole mip chain. Split out so `tests/water.rs` can assert the chain is
/// complete without a GPU, which is the one thing a malformed mip count fails
/// at (loudly, inside wgpu, at first draw).
pub fn ripple_bytes(edge: u32) -> usize {
    let mut total = 0usize;
    let mut n = edge;
    loop {
        total += (n * n * 4) as usize;
        if n == 1 {
            break;
        }
        n /= 2;
    }
    total
}

// ---------------------------------------------------------------------------
// The material.
// ---------------------------------------------------------------------------

/// `StandardMaterial::reflectance` for water.
///
/// **Not a taste value and the old plane had it wrong.** Bevy maps the field
/// to `F0 = 0.16·reflectance²`, and water's Fresnel reflectance at normal
/// incidence is 2% — `((1.333 − 1)/(1.333 + 1))²` for an IOR of 1.333. So
/// `reflectance = sqrt(0.02/0.16) = 0.354`. The plane this replaced shipped
/// 0.55, which is `F0 = 4.8%`, nearly two and a half times too specular:
/// water lit like a polished dielectric, which is what a plastic sea is.
pub const WATER_REFLECTANCE: f32 = 0.353_553_4;

/// Water's index of refraction.
pub const WATER_IOR: f32 = 1.333;

/// Roughness. Not zero: a mirror sea has one specular pixel of sun and nothing
/// else, and the ripple map cannot widen a highlight it does not blur.
pub const WATER_ROUGHNESS: f32 = 0.08;

/// Water's normal-incidence Fresnel reflectance, `F0`, as Bevy derives it from
/// [`WATER_REFLECTANCE`]. The shader's sky reflection and sun glint both use
/// it; `tests/water.rs` holds it to the IOR.
pub fn water_f0() -> f32 {
    0.16 * WATER_REFLECTANCE * WATER_REFLECTANCE
}

// ---------------------------------------------------------------------------
// The surface shader: per-pixel optics, the sky in the reflection, the glint.
// ---------------------------------------------------------------------------

/// The sea's shader, both stages (the surface in the vertex stage, the optics
/// in the fragment), resolved against the asset root.
pub const SHADER: &str = "shaders/water.wgsl";

/// The sea as the world draws it: `StandardMaterial` for the lighting, the
/// shadows and the ripple normal map, plus [`WaterExt`] for the optics.
pub type WaterMaterial = ExtendedMaterial<StandardMaterial, WaterExt>;

/// Metres of water over which the reflection and the foam fade in from the
/// line where the surface meets something. **A contact line is a polygon
/// intersection**, and anything drawn at full strength up to it — Fresnel
/// does not know how deep the water is — draws that intersection as a hard
/// line. 12 cm is a few pixels of beach at wading range and invisible past it.
pub const EDGE_M: f32 = 0.12;
/// How far up a thing standing in the water its foam lip reaches, metres of
/// water column under the surface (desktop only: it is read off the depth
/// prepass, so it rings boulders, foundations and legs, not only the beach).
pub const CONTACT_M: f32 = 0.45;
/// The most foam that lip carries. Well under the surf's own: it is lapping
/// water, not a breaker, and a solid white ring outlines exactly what the
/// shore wash was built not to outline.
pub const CONTACT_FOAM: f32 = 0.45;
/// The glint's GGX roughness² (`α²`, Bevy's `roughness` squared) at the eye
/// and at [`GLINT_FAR_M`]. The near value is tight because the ripple map
/// supplies the slope there; past it the map's mips have averaged the ripples
/// flat, so the slope they no longer resolve comes back as roughness — a
/// Cox–Munk sea at a light breeze has a total slope variance near 0.02.
/// Without it the far glitter path collapses to a pinpoint mirror of the sun.
///
/// **The far value is the ripples' share alone now.** The swell's slope that
/// the pixel cannot resolve is added per pixel on top ([`hidden_slope`],
/// `swell_px`'s `hidden`) and grows with the sea state, so the calm sea's far
/// glint is still `0.02` (`0.0141 + 0.0059`) and a storm's spreads wide.
pub const GLINT_A2_NEAR: f32 = 0.0016;
pub const GLINT_A2_FAR: f32 = 0.0141;
pub const GLINT_FAR_M: f32 = 400.0;

/// How far the reflected clear sky's chroma is pulled toward grey, `0..1`.
///
/// **Measured, against the desktop's own sky.** `sky::backdrop_at` colours
/// the zenith with the air's raw single-scatter chroma, which is a deep blue
/// (B/R ≈ 3.8 linear); the atmosphere the desktop actually draws arrives much
/// greyer after multiple scattering and its thicker air. The first capture
/// read the sky at ~5° as sRGB (129,153,171) and its reflection in the sea as
/// (104,136,200) — a sea bluer than the sky it mirrors. Applied on both
/// targets, but only the desktop draws this sky; a browser reflects its deck.
pub const SKY_DESAT: f32 = 0.45;

/// How much faster the clear sky darkens than the sun's own transmittance
/// does: the sky's light is the transmittance ratio (against the noon sun)
/// raised to this. **Fitted to one measurement**, the probe's `--hour dusk`
/// (sun 2.5° up, `rig::sun_elevation` at 0.855): the LUT's luminance ratio
/// there is ~0.08 by the medium's optical depth, and the drawn horizon read
/// sRGB (54,36,33) against noon's (157,162,157) under an exposure opened 2.5
/// stops — ~0.02 of noon's radiance. `0.08^1.5 ≈ 0.022`. At the afternoon
/// sun (25°) it costs 7% against the plain ratio.
pub const SKY_FALLOFF: f32 = 1.5;

/// The least of the clear sky's daylight, as a share of the sun's lux share
/// (`rig::sun_lux`, whose twilight tail is "a little sun for the sky to
/// scatter"). The transmittance toward a sun under the horizon is zero and
/// the sky after sunset is not, quite. Under [`SKY_FALLOFF`]'s dusk value so
/// it only takes over once the sun has gone.
pub const TWILIGHT_SKY: f32 = 0.1;

/// The browser's night-sky floor, deck units (`sky.rs`'s own `NIGHT_SKY`).
const NIGHT_SKY: [f32; 3] = [0.0015, 0.002, 0.0035];
/// The warm glow a low sun puts on the horizon near it, deck units
/// (`sky.rs`'s `DUSK_GLOW`, which the browser's deck bakes the same way).
const DUSK_GLOW: [f32; 3] = [0.10, 0.045, 0.02];

/// The clear sky the sea reflects, cd/m², in full daylight:
/// `[zenith, horizon, dusk glow, night floor]`. The hour's light multiplies
/// the first three in the shader, never the floor.
///
/// **The browser's backdrop, not a new sky.** `sky::backdrop_at` is the
/// clear-sky radiance a page bakes behind its clouds — zenith luminance off
/// the fill's own irradiance, the air's chroma, the horizon brighter and
/// greyer along the air-mass curve — and the weather acts on it exactly as
/// `sky::compose_range` acts on the baked one. The desktop's real sky is the
/// atmosphere's, which a forward material cannot sample (its sky-view LUT is
/// not in the mesh view bindings), so this is the stand-in; a browser draws
/// the deck itself instead (see `zenith.w`).
///
/// **The hour is applied in the shader, off the atmosphere's own
/// transmittance LUT** (which IS in the mesh view bindings). Scaled by the
/// sun's lux share alone, the first dusk capture put the sea at (112,119,134)
/// under a horizon of (54,39,37): the share keeps a twilight tail on purpose
/// (`rig::sun_lux`), and the exposure opens at dusk, so a sky that only dims
/// by it reads lit and blue while the real one has gone dark and red.
///
/// `dark` and `night` are the weather's and the hour's.
pub fn sky_light(sun: Vec3, dark: f32, night: f32) -> [[f32; 3]; 4] {
    let nits = super::sky::CLOUD_NITS;
    let grade = |b: [f32; 3]| -> [f32; 3] {
        let lum = super::fill::luminance(b);
        let grey = SKY_DESAT + (1.0 - SKY_DESAT) * 0.7 * dark;
        core::array::from_fn(|c| (b[c] + (lum - b[c]) * grey) * (1.0 - 0.4 * dark) * nits)
    };
    let zenith = grade(super::sky::backdrop_at(Vec3::Y));
    let horizon = grade(super::sky::backdrop_at(Vec3::X));
    // `compose_range`'s dusk: a sun under 0.25 of elevation warms the
    // horizon toward it, gone once it is a tenth under the horizon.
    let dusk = if sun.y > -0.1 {
        ((0.25 - sun.y) / 0.25).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let g = dusk * ((sun.y + 0.1) / 0.1).clamp(0.0, 1.0) * (1.0 - 0.7 * dark);
    let glow = core::array::from_fn(|c| DUSK_GLOW[c] * g * nits);
    let floor = core::array::from_fn(|c| NIGHT_SKY[c] * night * nits);
    [zenith, horizon, glow, floor]
}

/// How much longer the light's path through the water is than the water is
/// deep, for an eye looking down at `cos_i` from the vertical.
///
/// **Refracted, not straight.** The straight-line path is `1 / cos_i` and runs
/// away at grazing angles — a beach eye looking 20 m out would see the shallows
/// as twelve times their depth and fully opaque. Snell bends the ray toward
/// the vertical on the way in, so the path is `1 / cos_t` with
/// `sin_t = sin_i / n`, and that is bounded: never more than ~1.51× the depth
/// for water, which is why the shallows stay see-through from the sand.
pub fn refracted_path(cos_i: f32) -> f32 {
    let c = cos_i.clamp(0.0, 1.0);
    let sin2_t = (1.0 - c * c) / (WATER_IOR * WATER_IOR);
    1.0 / (1.0 - sin2_t).max(1e-4).sqrt()
}

/// The per-material uniform. Field order and names must match `struct Water`
/// in `water.wgsl` exactly (`tests/water.rs` scrapes both). No `Default`: the
/// standard library stops at 32-element arrays, and [`WaterParams::new`] is
/// the constructor.
#[derive(Clone, Copy, Debug, PartialEq, ShaderType)]
pub struct WaterParams {
    /// xyz [`EXTINCT`], w [`ALPHA_MAX`].
    pub optics: Vec4,
    /// xyz [`SCATTER_ALBEDO`], w [`WATER_IOR`].
    pub scatter: Vec4,
    /// xyz [`FOAM_BODY`], w [`FOAM_ALPHA`].
    pub foam: Vec4,
    /// xyz the clear sky's zenith, cd/m²; w how much of the analytic clear
    /// sky to add under the deck — 1 natively (the deck's clear texels are
    /// zero), 0 in a browser (the deck carries its own sky).
    pub zenith: Vec4,
    /// xyz the clear sky's horizon, cd/m²; w `sky::AIR_FLOOR`.
    pub horizon: Vec4,
    /// xyz toward the sun (unit); w cd/m² per deck texel unit — the
    /// `Skybox` brightness the cubemap is drawn at.
    pub sun: Vec4,
    /// xyz the dusk glow toward a low sun, cd/m²; w spare.
    pub glow: Vec4,
    /// xyz the night floor, cd/m²; w 1 where the atmosphere lays the sky
    /// over the deck per channel (dual-source blending), 0 where through its
    /// mean (`sky::deck_hue`, `quality::GpuCaps::dual_source_blending`).
    pub night: Vec4,
    /// The hour's light on the clear sky: x the sun's share of daylight
    /// (`WeatherNow::sun_lux`); y the height of the noon sun (`to_sun`'s y at
    /// `CAPTURE_DAY_FRAC`), which the clear sky above is calibrated at, so the
    /// atmosphere's transmittance over its value there is the hour natively;
    /// z [`TWILIGHT_SKY`]; w [`SKY_FALLOFF`].
    pub hour: Vec4,
    /// x [`EDGE_M`], y [`CONTACT_M`], z [`CONTACT_FOAM`], w the breakers'
    /// phase (wrapped to τ, so the lap it drives never jumps).
    pub shore: Vec4,
    /// x `F0`, y [`GLINT_A2_NEAR`], z [`GLINT_A2_FAR`], w [`GLINT_FAR_M`].
    pub glint: Vec4,
    /// xyz [`LAKE_EXTINCT`], w one over the island's size (the open map's
    /// span): what a lake's water reads by, blended in by the lake share (the
    /// vertex colour's red is the open-sea share, `terrain::height_open`;
    /// past [`DEPTH_R_M`], the open map's).
    pub lake: Vec4,
    /// xyz [`LAKE_SCATTER`], w one over [`DEPTH_R_M`].
    pub lake_scatter: Vec4,
    /// The swell, a wave of [`WAVES`] a slot: xy its direction, z one over
    /// its length (cycles a metre), w its amplitude, metres. The vertex stage
    /// reads these; [`surface_local`] is what it computes from them.
    pub waves: [Vec4; WAVE_COUNT],
    /// The swell's phases with the grid centre folded in, cycles
    /// ([`fold_phases`]), a wave a lane.
    pub phase: Vec4,
    /// The weather's gain on each wave ([`SeaState::swell`]).
    pub swell: Vec4,
    /// x the weather's gain on the breakers ([`SeaState::surf`]), y one over
    /// [`SURF_LEN_M`], z [`SURF_TRAIL_RAD`], w [`SURF_FOAM_MAX`] over
    /// [`SURF_AMP_M`].
    pub surf: Vec4,
    /// x [`CREST_FOAM_FROM`], y [`CREST_FOAM_SPAN`], z [`CREST_FOAM_MAX`], w
    /// spare.
    pub crest: Vec4,
    /// x [`BREAKER_FROM_M`], y [`BREAKER_SPAN_M`], z [`WASH_FLOOR`], w
    /// [`FOAM_SURGE_FLOOR`].
    pub breaker: Vec4,
    /// xy the grid centre the phases were folded around this frame (the
    /// fragment's local offset is `wp.xz − field.xy`); z [`PX_FOOTPRINT_K`],
    /// w [`DECK_FOOTPRINT_K`].
    pub field: Vec4,
    /// x [`SHOAL_FULL_M`], y [`HORIZON_NDOTV`], z [`SURF_FRONT_M`] over
    /// [`SURF_LEN_M`], w this sea state's [`hidden_slope`].
    pub px: Vec4,
    /// x 1 with the eye under the sea (Snell's window from below), y
    /// `underwater::SHELL_UP`, z `underwater::SHELL_DOWN`, w spare.
    pub under: Vec4,
    /// x how hard it is raining on the sea (`rain · (1 − snow)`, none from
    /// below), yzw the three drop layers' phases.
    pub rain: Vec4,
    /// xyz the drop layers' cycle counts, w [`GLINT_RAIN_A2`].
    pub rain_cycle: Vec4,
    /// The wakes ([`Wakes::pack`]): per body, xy its box's centre off
    /// `field.xy`, z the box's radius squared, w its live drops. Live boxes
    /// first.
    pub wake_box: [Vec4; WAKE_BODIES],
    /// Per body, [`WAKE_DROPS`] slots: xy the drop off its box's centre, z
    /// its age in seconds, w its strength. Live drops first.
    pub wake: [Vec4; WAKE_SLOTS],
}

impl WaterParams {
    /// The uniform for a sky, a sun and its share of daylight. Everything but
    /// those and the phase is a constant of this file.
    pub fn new(sky: [[f32; 3]; 4], sun: Vec3, light: f32, phase: f32) -> Self {
        let [zenith, horizon, glow, floor] = sky;
        let noon_y = super::rig::to_sun(super::rig::CAPTURE_DAY_FRAC).y;
        let clear = if super::sky::BAKE_BACKDROP { 0.0 } else { 1.0 };
        let per_channel = if super::quality::gpu_caps().dual_source_blending {
            1.0
        } else {
            0.0
        };
        Self {
            optics: Vec4::new(EXTINCT[0], EXTINCT[1], EXTINCT[2], ALPHA_MAX),
            scatter: Vec4::new(
                SCATTER_ALBEDO[0],
                SCATTER_ALBEDO[1],
                SCATTER_ALBEDO[2],
                WATER_IOR,
            ),
            foam: Vec4::new(FOAM_BODY[0], FOAM_BODY[1], FOAM_BODY[2], FOAM_ALPHA),
            zenith: Vec4::new(zenith[0], zenith[1], zenith[2], clear),
            horizon: Vec4::new(horizon[0], horizon[1], horizon[2], super::sky::AIR_FLOOR),
            sun: sun
                .normalize_or(Vec3::Y)
                .extend(super::sky::CLOUD_NITS * super::sky::DECK_GAIN),
            glow: Vec4::new(glow[0], glow[1], glow[2], 0.0),
            night: Vec4::new(floor[0], floor[1], floor[2], per_channel),
            hour: Vec4::new(light, noon_y, TWILIGHT_SKY, SKY_FALLOFF),
            shore: Vec4::new(EDGE_M, CONTACT_M, CONTACT_FOAM, phase),
            glint: Vec4::new(water_f0(), GLINT_A2_NEAR, GLINT_A2_FAR, GLINT_FAR_M),
            lake: Vec4::new(
                LAKE_EXTINCT[0],
                LAKE_EXTINCT[1],
                LAKE_EXTINCT[2],
                1.0 / terrain::ISLAND_SIZE,
            ),
            lake_scatter: Vec4::new(
                LAKE_SCATTER[0],
                LAKE_SCATTER[1],
                LAKE_SCATTER[2],
                1.0 / DEPTH_R_M,
            ),
            waves: WAVES.map(|w| Vec4::new(w.dir[0], w.dir[1], 1.0 / w.len_m, w.amp_m)),
            phase: Vec4::ZERO,
            swell: Vec4::ONE,
            surf: Vec4::new(
                1.0,
                1.0 / SURF_LEN_M,
                SURF_TRAIL_RAD,
                SURF_FOAM_MAX / SURF_AMP_M,
            ),
            crest: Vec4::new(
                CREST_FOAM_FROM,
                CREST_FOAM_SPAN,
                CREST_FOAM_MAX,
                1.0 / PX_ANISO_MAX,
            ),
            breaker: Vec4::new(BREAKER_FROM_M, BREAKER_SPAN_M, WASH_FLOOR, FOAM_SURGE_FLOOR),
            field: Vec4::new(0.0, 0.0, PX_FOOTPRINT_K, DECK_FOOTPRINT_K),
            px: Vec4::new(
                SHOAL_FULL_M,
                HORIZON_NDOTV,
                SURF_FRONT_M / SURF_LEN_M,
                hidden_slope(&SeaState::CALM),
            ),
            under: Vec4::new(
                0.0,
                super::underwater::SHELL_UP,
                super::underwater::SHELL_DOWN,
                0.0,
            ),
            rain: Vec4::ZERO,
            rain_cycle: Vec4::new(0.0, 0.0, 0.0, GLINT_RAIN_A2),
            wake_box: [Vec4::ZERO; WAKE_BODIES],
            wake: [Vec4::ZERO; WAKE_SLOTS],
        }
    }

    /// This frame's sea on top: the phases folded around `centre`, the
    /// centre itself and the weather's gains.
    pub fn with_sea(mut self, folded: [f32; WAVE_COUNT], state: &SeaState, centre: Vec2) -> Self {
        self.phase = Vec4::from_array(folded);
        self.swell = Vec4::from_array(state.swell);
        self.surf.x = state.surf;
        self.field.x = centre.x;
        self.field.y = centre.y;
        self.px.w = hidden_slope(state);
        self
    }

    /// Noon in clear weather: what a frame with no weather yet draws.
    pub fn noon() -> Self {
        let sun = super::rig::to_sun(super::rig::CAPTURE_DAY_FRAC);
        Self::new(sky_light(sun, 0.0, 0.0), sun, 1.0, 0.0)
    }
}

/// The extension: the uniform and the sky's cubemap.
///
/// **Not `#[bindless]`**, for the reason `ground_splat.rs` gives: it forces
/// the whole `ExtendedMaterial` non-bindless.
#[derive(Asset, AsBindGroup, TypePath, Clone)]
#[bind_group_data(WaterKey)]
pub struct WaterExt {
    #[uniform(100)]
    pub params: WaterParams,
    /// The cloud deck — the camera's own `Skybox` image once there is one, a
    /// black cube until then. `animate` swaps it in.
    #[texture(101, dimension = "cube")]
    #[sampler(102)]
    pub sky: Handle<Image>,
    /// How much of the water is open sea, over the island ([`OPEN_MAP_TEX`]).
    /// With the deck that is two textures of our own, the ground's two: the
    /// pipeline is at `quality::FRAGMENT_TEXTURES` and a third would not fit
    /// a browser.
    #[texture(103)]
    #[sampler(104)]
    pub open: Handle<Image>,
    /// POTATO: the swell's normal per vertex, as it was before it was drawn
    /// per pixel — the shader's `WATER_VERTEX_NORMALS` ([`WaterKey`]).
    pub vertex_normals: bool,
}

/// What specializes the sea's pipeline beyond its mesh: whether the swell's
/// normal is drawn per vertex (POTATO) or per pixel. A compile-time def and
/// not a uniform branch, because a branch around the per-pixel swell would put
/// the fragment's derivatives after it (`tests/water.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct WaterKey {
    pub vertex_normals: bool,
}

impl From<&WaterExt> for WaterKey {
    fn from(ext: &WaterExt) -> Self {
        Self {
            vertex_normals: ext.vertex_normals,
        }
    }
}

impl MaterialExtension for WaterExt {
    /// The swell, the breakers and the foam, per vertex on the GPU
    /// ([`surface_local`] is the same function on the CPU).
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    /// Translucent, so the prepass skips it anyway; off, so no pipeline is
    /// ever specialized against a vertex stage that does not displace.
    fn enable_prepass() -> bool {
        false
    }

    /// The seabed must not wear the sea's silhouette (`NotShadowCaster` on the
    /// entity says the same), and a shadow pass would draw the flat mesh.
    fn enable_shadows() -> bool {
        false
    }

    /// The three static inputs the vertex stage adds after Bevy's eight
    /// locations, from the full interleaved stride, as the ground does.
    fn specialize(
        _pipeline: &MaterialExtensionPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        key: MaterialExtensionKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        let sea = layout.0.get_layout(&[
            ATTRIBUTE_SWELL.at_shader_location(8),
            ATTRIBUTE_SURF.at_shader_location(9),
            ATTRIBUTE_REACH.at_shader_location(10),
        ])?;
        descriptor.vertex.buffers[0]
            .attributes
            .extend(sea.attributes);
        // [`SEA_ORDER`] is a place in the queue, not a depth offset.
        if let Some(depth) = descriptor.depth_stencil.as_mut() {
            depth.bias.constant = 0;
        }
        if key.bind_group_data.vertex_normals {
            descriptor
                .vertex
                .shader_defs
                .push("WATER_VERTEX_NORMALS".into());
            if let Some(fragment) = descriptor.fragment.as_mut() {
                fragment.shader_defs.push("WATER_VERTEX_NORMALS".into());
            }
        }
        Ok(())
    }
    /// Forward only, like the ground: this client never runs deferred.
    fn deferred_fragment_shader() -> ShaderRef {
        ShaderRef::Default
    }
}

/// A 1×1 black cube: the sky before the deck exists. A `Skybox` hangs on the
/// camera a system later than the sea is built (`sky::setup` runs after the
/// rig), and an extension field cannot wait.
/// The open map before it is built: all open sea, which is what every
/// unsampled vertex already assumes.
fn open_map_blank() -> Image {
    let mut image = Image::new(
        Extent3d {
            width: OPEN_MAP_TEX as u32,
            height: OPEN_MAP_TEX as u32,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        vec![255u8; OPEN_MAP_TEX * OPEN_MAP_TEX],
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

/// One row of the open map: the open-sea share at each texel's centre
/// (`terrain::height_open`), 0..255. The shader samples it at `wp.xz` over
/// the island's size.
pub fn open_map_row(lat: &mut terrain::Lattice, seed: u64, row: usize, out: &mut [u8]) {
    let span = terrain::ISLAND_SIZE / OPEN_MAP_TEX as f32;
    let z = (row as f32 + 0.5) * span;
    for (i, t) in out.iter_mut().enumerate() {
        let x = (i as f32 + 0.5) * span;
        *t = (terrain::height_open_memo(lat, seed, x, z).1 * 255.0).round() as u8;
    }
}

/// Build the open map a few rows a frame ([`OPEN_MAP_ROWS`]) and hand it to
/// the GPU whole once it is done: one upload, not one a row.
pub fn build_open_map(
    mut sea: ResMut<Sea>,
    world: Res<WorldId>,
    mut images: ResMut<Assets<Image>>,
) {
    if sea.open_seed != Some(world.seed) {
        sea.open_seed = Some(world.seed);
        sea.open_rows = 0;
        sea.open_texels = vec![255; OPEN_MAP_TEX * OPEN_MAP_TEX];
    }
    if sea.open_rows >= OPEN_MAP_TEX {
        return;
    }
    let mut lat = terrain::Lattice::new();
    let Sea {
        open_texels,
        open_rows,
        ..
    } = &mut *sea;
    let end = (*open_rows + OPEN_MAP_ROWS).min(OPEN_MAP_TEX);
    for row in *open_rows..end {
        let out = &mut open_texels[row * OPEN_MAP_TEX..(row + 1) * OPEN_MAP_TEX];
        open_map_row(&mut lat, world.seed, row, out);
    }
    *open_rows = end;
    if end < OPEN_MAP_TEX {
        return;
    }
    if let Some(image) = sea.open_map.as_ref().and_then(|h| images.get_mut(h)) {
        image.data = Some(sea.open_texels.clone());
    }
}

fn black_cube() -> Image {
    let mut image = Image::new(
        Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 6,
        },
        TextureDimension::D2,
        vec![0u8; 6 * 4],
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    image
}

fn water_material(
    ripples: Handle<Image>,
    sky: Handle<Image>,
    open: Handle<Image>,
) -> WaterMaterial {
    ExtendedMaterial {
        base: StandardMaterial {
            // White: the shader writes the body colour itself, off the depth.
            base_color: Color::WHITE,
            normal_map_texture: Some(ripples),
            perceptual_roughness: WATER_ROUGHNESS,
            metallic: 0.0,
            // The shader zeroes this before Bevy's lighting runs — the sky and
            // the glint are drawn by `water.wgsl`, and Bevy's own specular
            // would add the hemisphere fill's reflection on top (`reference/
            // WATER.md` §6: the failure mode of putting the sky in is energy
            // counted twice). Kept physical so the value still says what water
            // is.
            reflectance: WATER_REFLECTANCE,
            ior: WATER_IOR,
            // See `depth_tint`: this is what keeps the sky in the shallows.
            alpha_mode: AlphaMode::Premultiplied,
            depth_bias: SEA_ORDER,
            // Visible from underneath. A player wading past chest height is
            // looking at the surface from below, and a back-face-culled sea
            // simply is not there.
            cull_mode: None,
            double_sided: true,
            ..default()
        },
        extension: WaterExt {
            params: WaterParams::noon(),
            sky,
            open,
            vertex_normals: false,
        },
    }
}

// ---------------------------------------------------------------------------
// The resource, and the two systems.
// ---------------------------------------------------------------------------

/// The sea's one mesh and everything cached about it.
#[derive(Resource, Default)]
pub struct Sea {
    /// Coordinates along one axis, relative to the grid centre, ascending.
    coords: Vec<f32>,
    /// Local spacing at each coordinate: the wider of its two neighbours'
    /// gaps, so a vertex at a join is judged by the coarser side.
    spacing: Vec<f32>,
    /// Depth of water under each vertex, metres. Negative over dry land.
    depth: Vec<f32>,
    /// [`depth_tint`] at each vertex, before any foam: the CPU reference for
    /// what the shader grades per pixel (the shader reads the depth, not this).
    base: Vec<[f32; 4]>,
    /// The shore wash at each vertex, before this frame's surge. Kept apart
    /// from [`Sea::base`] because it is the half that breathes: the colour is a
    /// function of where the vertex is, the wash is a function of where the
    /// vertex is AND when it is being asked.
    shore: Vec<f32>,
    /// How much swell each vertex may carry: the shoaling fade times the
    /// open-sea share (`terrain::height_open` — a lake carries none), cached.
    shoal: Vec<f32>,
    /// Peak displacement the CLEAR sea has at each vertex ([`crest_reach`]) —
    /// what `crest_foam` measures a crest against, so a whitecap is relative
    /// to the shoaled swell and not to a constant. Calm on purpose, whatever
    /// the weather: a storm whitens because its crests pass it (see
    /// [`crest_foam`]), and the cache stays a function of *where* only, so it
    /// still slides on a snap.
    reach: Vec<f32>,
    /// How much of each vertex's water is open sea (`terrain::height_open`):
    /// the breakers' share, cached like the swell's.
    open: Vec<f32>,
    /// The breakers: distance to the nearest dry vertex, the unit direction
    /// away from it, and the envelope ([`surf_envelope`]). Rebuilt whole on
    /// every snap — the field is global over the core, so it does not slide.
    surf_dist: Vec<f32>,
    surf_dir: Vec<[f32; 2]>,
    surf_amp: Vec<f32>,
    /// The breakers' phase, advanced and wrapped like the swell's.
    surf_phase: f32,
    /// The raindrop layers' phases (`0..1`) and cycle counts
    /// ([`rain_cycle_of`]), advanced like the swell's.
    rain_phase: [f32; 3],
    rain_cycle: [u32; 3],
    // Nothing here is a function of *when* except the two phases: the
    // surface itself is the vertex stage's, every frame, on the GPU
    // ([`surface_local`]). This held the CPU's per-frame field and foam until
    // the mesh stopped being rewritten — and re-uploaded, ~806 KiB — every
    // frame.
    mesh: Option<Handle<Mesh>>,
    material: Option<Handle<WaterMaterial>>,
    /// The open map ([`OPEN_MAP_TEX`]): its image, the texels being built,
    /// the world they are built for and the rows done.
    open_map: Option<Handle<Image>>,
    open_texels: Vec<u8>,
    open_seed: Option<u64>,
    open_rows: usize,
    /// The snapped grid centre, in [`SNAP_M`] cells. `None` until the first
    /// build.
    cell: Option<(i32, i32)>,
    /// Per-wave phase, advanced by `ω·dt` and wrapped — never `k·x − ω·t`.
    phase: [f32; WAVE_COUNT],
    /// The swell the GPU last drew ([`animate`]): its phases folded around
    /// `folded_at`, the weather's gains and the breakers' cycles. What
    /// [`Sea::drawn_at`] reads, so the CPU's heights are the picture's.
    folded: [f32; WAVE_COUNT],
    folded_at: Vec2,
    state: SeaState,
    surf_cycles: f32,
    /// The ripple layer's scroll, wrapped into one tile so it cannot drift
    /// into the range where an `f32` UV loses its low bits.
    drift: Vec2,
    /// Vertices the last sweep carried instead of re-tapping ([`Carry`]).
    ///
    /// **Recorded because the carry is otherwise invisible to a gate, and a
    /// mutant proved it.** `tests/water_carry.rs` compares a walked grid
    /// against a freshly built one — so an implementation that never carried
    /// anything would pass every assertion in it, and one that derived its
    /// index shift WRONG does exactly that: `carry_of` refuses the shift, the
    /// sweep rebuilds, the output is right and the saving is gone. Deriving
    /// the shift wrong is the most likely real bug in this whole seam, and it
    /// was undetectable until this field existed.
    carried: usize,
}

impl Sea {
    /// Vertices along one axis.
    /// The sea's mesh, for a probe that wants to weigh it.
    ///
    /// Read-only and used by nothing in the client: `examples/frame_cost.rs`
    /// measures what one `Assets::get_mut` re-clones, so the size in
    /// `NOW.md` §0pf is a number that can be re-run rather than one that was
    /// quoted once.
    pub fn mesh(&self) -> Option<&Handle<Mesh>> {
        self.mesh.as_ref()
    }

    pub fn n(&self) -> usize {
        self.coords.len()
    }
    /// Where the grid is centred, world metres.
    pub fn centre(&self) -> Option<Vec2> {
        self.cell
            .map(|(cx, cz)| Vec2::new(cx as f32 * SNAP_M, cz as f32 * SNAP_M))
    }

    /// The sea's height as drawn at world `(x, z)`: the vertex stage's
    /// [`surface_local`] at the three corners of the grid triangle under the
    /// point, blended as the rasterizer blends them. `None` before the first
    /// sweep or off the grid. It reads the swell [`animate`] last drew.
    pub fn drawn_at(&self, x: f32, z: f32) -> Option<f32> {
        let c = self.centre()?;
        let n = self.coords.len();
        if n < 2 || self.depth.len() != n * n {
            return None;
        }
        let cell = |v: f32| {
            let i = self.coords.partition_point(|&k| k <= v);
            (1..n).contains(&i).then(|| i - 1)
        };
        let (lx, lz) = (x - c.x, z - c.y);
        let (ix, iz) = (cell(lx)?, cell(lz)?);
        let u = (lx - self.coords[ix]) / (self.coords[ix + 1] - self.coords[ix]);
        let v = (lz - self.coords[iz]) / (self.coords[iz + 1] - self.coords[iz]);
        // Each corner off the centre the phases were folded around: the same
        // world phase whether or not a snap has moved the grid since.
        let off = c - self.folded_at;
        let h = |i: usize, j: usize| {
            let (vx, vz) = (self.coords[i] + off.x, self.coords[j] + off.y);
            let st = self.statics(i, j);
            surface_local(vx, vz, &self.folded, self.surf_cycles, &self.state, &st).h
        };
        // `(a, c, b)` and `(b, c, d)` (`setup`): the diagonal runs b to c.
        let dh = if u + v <= 1.0 {
            let ha = h(ix, iz);
            ha + u * (h(ix + 1, iz) - ha) + v * (h(ix, iz + 1) - ha)
        } else {
            let hd = h(ix + 1, iz + 1);
            hd + (1.0 - u) * (h(ix, iz + 1) - hd) + (1.0 - v) * (h(ix + 1, iz) - hd)
        };
        Some(SEA_LEVEL + dh)
    }

    /// How far another player's floating swimmer is drawn off its feet to
    /// ride the drawn swell, metres: the surface's height under it, capped at
    /// [`SWIM_RIDE_CAP_M`] (the server shoots at the flat float line), at full
    /// on the float line and gone by the bottom of `bodies::swim_lift`'s band,
    /// so a diver is drawn where it is.
    pub fn swimmer_ride(&self, x: f32, feet_y: f32, z: f32) -> f32 {
        use sim_core::movement::{FLOAT_DEPTH_M, SWIM_DEPTH_M};
        let d = SEA_LEVEL - feet_y;
        if d <= SWIM_DEPTH_M {
            return 0.0;
        }
        let w = 1.0 - smooth(FLOAT_DEPTH_M + 0.05, FLOAT_DEPTH_M + 0.15, d);
        if w <= 0.0 {
            return 0.0;
        }
        self.drawn_at(x, z).map_or(0.0, |h| {
            w * (h - SEA_LEVEL).clamp(-SWIM_RIDE_CAP_M, SWIM_RIDE_CAP_M)
        })
    }

    // ── The five caches, read-only, for the gate ──────────────────────────
    //
    // `stream` carries most of them across a snap instead of re-tapping the
    // ground ([`Carry`]), and the only honest evidence for that is a walked
    // grid compared with a freshly built one, value by value. A digest would
    // say *that* they differ; these say *where*, which is what a failure has
    // to hand back. Read-only by construction — the caches are `stream`'s to
    // write and `animate`'s to read.
    pub fn depth(&self) -> &[f32] {
        &self.depth
    }
    pub fn base(&self) -> &[[f32; 4]] {
        &self.base
    }
    pub fn shore(&self) -> &[f32] {
        &self.shore
    }
    pub fn shoal(&self) -> &[f32] {
        &self.shoal
    }
    pub fn reach(&self) -> &[f32] {
        &self.reach
    }
    /// The axis coordinate table ([`axis_coords`]): vertex `(ix, iz)` stands
    /// at `(coords[ix], coords[iz])` from the grid centre.
    pub fn coords(&self) -> &[f32] {
        &self.coords
    }
    /// The spacing a vertex is judged by: the coarser of its two axes'.
    pub fn spacing_at(&self, ix: usize, iz: usize) -> f32 {
        self.spacing[ix].max(self.spacing[iz])
    }
    /// What the vertex stage reads at vertex `(ix, iz)`, off the caches: what
    /// [`stream`] writes into the mesh on a snap.
    pub fn statics(&self, ix: usize, iz: usize) -> VertexStatics {
        let i = iz * self.coords.len() + ix;
        let sp = self.spacing_at(ix, iz);
        VertexStatics {
            swell: core::array::from_fn(|w| band_weight(sp, WAVES[w].len_m) * self.shoal[i]),
            surf_dist: self.surf_dist[i],
            surf_dir: self.surf_dir[i],
            surf_amp: self.surf_amp[i],
            reach: self.reach[i],
            wash: self.shore[i],
            depth: self.depth[i],
        }
    }
    /// The open-sea share at each vertex (`terrain::height_open`).
    pub fn open(&self) -> &[f32] {
        &self.open
    }
    /// The swell's phases and the breakers' as [`animate`] last advanced them.
    pub fn phases(&self) -> ([f32; WAVE_COUNT], f32) {
        (self.phase, self.surf_phase)
    }
    /// The snapped grid centre in cells — `None` until the first sweep.
    pub fn cell(&self) -> Option<(i32, i32)> {
        self.cell
    }
    /// How many vertices the last sweep carried rather than re-tapped. See
    /// the field's own note: this is the only thing that separates a working
    /// carry from a correct rebuild.
    pub fn carried(&self) -> usize {
        self.carried
    }
}

/// The axis coordinate table: a uniform core out to [`CORE_M`], then a
/// geometric skirt to [`SEA_REACH_M`] and the rim, mirrored about zero.
pub fn axis_coords() -> Vec<f32> {
    let mut half = vec![0.0f32];
    while *half.last().unwrap() < CORE_M - 1e-3 {
        let next = half.last().unwrap() + STEP_M;
        half.push(next.min(CORE_M));
    }
    let mut gap = STEP_M;
    while *half.last().unwrap() < SEA_REACH_M {
        gap *= SKIRT_RATIO;
        let next = half.last().unwrap() + gap;
        half.push(next);
    }
    half.push(SEA_RIM_M);
    let mut out: Vec<f32> = half
        .iter()
        .rev()
        .filter(|v| **v > 0.0)
        .map(|v| -v)
        .collect();
    out.extend(half.iter().copied());
    out
}

/// Local spacing per coordinate — see [`Sea::spacing`].
pub fn axis_spacing(coords: &[f32]) -> Vec<f32> {
    (0..coords.len())
        .map(|i| {
            let before = if i > 0 {
                coords[i] - coords[i - 1]
            } else {
                0.0
            };
            let after = if i + 1 < coords.len() {
                coords[i + 1] - coords[i]
            } else {
                0.0
            };
            before.max(after)
        })
        .collect()
}

/// Build the sea's mesh, material and resource. Runs on entering
/// `Screen::Loading` like the rig and the sky.
pub fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<WaterMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut sea: ResMut<Sea>,
    settings: Option<Res<super::settings::Settings>>,
) {
    let coords = axis_coords();
    let spacing = axis_spacing(&coords);
    let n = coords.len();
    let count = n * n;

    // Everything is sized once, here, and mutated in place forever after.
    // The positions are the grid's LOCAL offsets at sea level, and are never
    // written again: the entity's translation is the centre (`stream`), and
    // the height is the vertex stage's.
    let mut positions = Vec::with_capacity(count);
    for &z in &coords {
        for &x in &coords {
            positions.push([x, SEA_LEVEL, z]);
        }
    }
    let normals = vec![[0.0f32, 1.0, 0.0]; count];
    // `[foam, water column]` per vertex — the shader's inputs (`water.wgsl`).
    // UV1 rather than COLOR: two floats, not four, and nothing in Bevy's
    // standard path reads a second UV set unless a texture asks for it.
    let shore = vec![[0.0f32, DEEP_SENTINEL_M]; count];
    // The open-sea share in red (`terrain::height_open`): 1 the sea, 0 a
    // lake. The shader overwrites the base colour, so the vertex colour Bevy
    // multiplies into it tints nothing; it only carries the share.
    let lakes = vec![[1.0f32, 1.0, 1.0, 1.0]; count];
    let uvs = vec![[0.0f32, 0.0]; count];
    // The tangent is CONSTANT and is written exactly once. The UVs are world
    // XZ over the tile, so `∂P/∂u` is `+X` everywhere no matter where the grid
    // snaps to or how the surface tilts — which is what makes it legal to skip
    // regenerating tangents on a mesh whose normals change every frame.
    // `w = -1` so that `w·cross(N, T)` is `+Z`, the direction `v` runs in.
    let tangents = vec![[1.0f32, 0.0, 0.0, -1.0]; count];

    let mut indices = Vec::with_capacity((n - 1) * (n - 1) * 6);
    for iz in 0..n - 1 {
        for ix in 0..n - 1 {
            let a = (iz * n + ix) as u32;
            let b = a + 1;
            let c = a + n as u32;
            let d = c + 1;
            indices.extend_from_slice(&[a, c, b, b, c, d]);
        }
    }

    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_1, shore);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, lakes);
    mesh.insert_attribute(Mesh::ATTRIBUTE_TANGENT, tangents);
    mesh.insert_attribute(ATTRIBUTE_SWELL, vec![[0.0f32; 4]; count]);
    mesh.insert_attribute(ATTRIBUTE_SURF, vec![[SURF_REACH_M, 0.0, 0.0, 0.0]; count]);
    mesh.insert_attribute(ATTRIBUTE_REACH, vec![0.0f32; count]);
    mesh.insert_indices(Indices::U32(indices));
    let reach_m = coords.last().copied().unwrap_or(0.0);

    let mesh = meshes.add(mesh);
    let open_map = images.add(open_map_blank());
    let mut material = water_material(
        images.add(ripple_map()),
        images.add(black_cube()),
        open_map.clone(),
    );
    // Keyed before the sea is first drawn, so POTATO never compiles the
    // per-pixel pipeline it will not use (`animate` follows a change).
    material.extension.vertex_normals = is_potato(settings.as_deref());
    let material = materials.add(material);

    sea.coords = coords;
    sea.spacing = spacing;
    sea.depth = vec![0.0; count];
    sea.base = vec![[0.0; 4]; count];
    sea.shore = vec![0.0; count];
    sea.shoal = vec![0.0; count];
    sea.reach = vec![0.0; count];
    sea.open = vec![0.0; count];
    sea.surf_dist = vec![SURF_REACH_M; count];
    sea.surf_dir = vec![[0.0; 2]; count];
    sea.surf_amp = vec![0.0; count];
    sea.surf_phase = 0.0;
    sea.mesh = Some(mesh.clone());
    sea.material = Some(material.clone());
    sea.open_map = Some(open_map);
    sea.cell = None;
    sea.phase = [0.0; WAVE_COUNT];
    sea.drift = Vec2::ZERO;

    commands.spawn((
        WorldEntity,
        // A translucent surface has no business in the shadow map: it would
        // paint the seabed with the silhouette of the sea.
        NotShadowCaster,
        Mesh3d(mesh),
        MeshMaterial3d(material),
        Transform::IDENTITY,
        SeaSurface,
        // The box the vertex stage can reach ([`surface_bounds`]), and
        // `calculate_bounds` kept off it: the CPU mesh is flat.
        Aabb::from_min_max(
            Vec3::new(-reach_m, SEA_LEVEL - surface_bounds().1, -reach_m),
            Vec3::new(reach_m, SEA_LEVEL + surface_bounds().0, reach_m),
        ),
        NoAutoAabb,
    ));
}

/// Drop the sea's caches when the world goes. The entity is a `WorldEntity`
/// and goes with the rest; this is the resource that would otherwise carry one
/// island's depths into the next one.
pub fn teardown(mut sea: ResMut<Sea>, wakes: Option<ResMut<Wakes>>) {
    *sea = Sea::default();
    if let Some(mut w) = wakes {
        *w = Wakes::default();
    }
}

/// A re-centre the coordinate table lets the last sweep answer.
///
/// **The core IS a shared lattice across a snap, and `NOW.md` §0pf said it was
/// not.** That item reads "the sea's axis is non-uniform, so there is no
/// half-lattice left to share — off-thread or coarser, not cleverer", and the
/// first half is true of the SKIRT and false of the core: [`SNAP_M`] is 8 m,
/// [`STEP_M`] is 2 m, and 8 is an exact multiple of 2, so a one-cell step
/// along one axis slides every core coordinate onto the coordinate four slots
/// away. The world position is then the same `f32` — not close, the same
/// bits — because `ox` is an exact multiple of 8 and a core coordinate is an
/// exact multiple of 2, both far under 2²⁴.
///
/// So a snap does not have to re-tap the ground it just tapped. What it has to
/// re-tap is the skirt (whose coordinates are geometric and slide onto
/// nothing), the four columns that entered the core, and everything if the
/// player moved diagonally or teleported.
///
/// **Every one of those claims is CHECKED rather than argued** — the shape
/// `terrain_mesh::heightfield`'s `share_x` guard already uses, for the same
/// reason: they are `f32` identities that hold for the table we ship and need
/// not hold for a table nobody has written yet. A table that fails any of them
/// falls back to the full sweep and the sea is unchanged.
#[derive(Clone, Copy)]
struct Carry {
    /// New index `i` in `lo..=hi` reads the last sweep's index `i + s`.
    lo: usize,
    hi: usize,
    s: isize,
    /// Which axis moved. The other one's coordinates did not change at all,
    /// so every line across it carries.
    on_x: bool,
}

/// What of the last sweep this one can carry, or `None` for a full rebuild.
///
/// Four conditions per index, and the last two are why this is a scan and not
/// an arithmetic range:
///
///  - the world coordinate is the same `f32`: `coords[i + s] == coords[i] + off`;
///  - the LOCAL SPACING is the same, because `reach` is a function of it and
///    of nothing else that moves — the outermost core coordinate's spacing is
///    the first skirt gap, not `STEP_M`, so this excludes it;
///  - both coordinates are inside [`DEPTH_R_M`], so the deep-by-fiat flag is
///    decided by the *other* axis on both sides and therefore agrees;
///  - the surviving set is contiguous, checked rather than assumed.
fn carry_of(coords: &[f32], spacing: &[f32], from: (i32, i32), to: (i32, i32)) -> Option<Carry> {
    let (dx, dz) = (to.0 - from.0, to.1 - from.1);
    let (d, on_x) = match (dx, dz) {
        (0, 0) => return None,
        (d, 0) => (d, true),
        (0, d) => (d, false),
        // A diagonal snap slides both axes, and a vertex would have to read a
        // slot that moved in x AND in z — which is a different index in a
        // different row, not a shift. Rebuild.
        _ => return None,
    };
    let n = coords.len();
    let off = d as f32 * SNAP_M;
    // The candidate shift, derived from the two constants and then CHECKED.
    let s = (d as isize) * (SNAP_M / STEP_M) as isize;
    let ok = |i: usize| {
        let j = i as isize + s;
        if j < 0 || j as usize >= n {
            return false;
        }
        let j = j as usize;
        coords[j] == coords[i] + off
            && spacing[j] == spacing[i]
            && coords[i].abs() <= DEPTH_R_M
            && coords[j].abs() <= DEPTH_R_M
    };
    let lo = (0..n).find(|i| ok(*i))?;
    let hi = (0..n).rev().find(|i| ok(*i))?;
    if !(lo..=hi).all(ok) {
        return None;
    }
    Some(Carry { lo, hi, s, on_x })
}

impl Carry {
    /// Whether this vertex was answered by the last sweep.
    #[inline]
    fn holds(&self, ix: usize, iz: usize) -> bool {
        let i = if self.on_x { ix } else { iz };
        i >= self.lo && i <= self.hi
    }

    /// Slide one cache into place. Rows for a z-snap, a run per row for an
    /// x-snap; `copy_within` handles the overlap either way.
    fn slide<T: Copy>(&self, v: &mut [T], n: usize) {
        let (lo, hi, s) = (self.lo, self.hi, self.s);
        if self.on_x {
            for iz in 0..n {
                let base = iz * n;
                let src = base + (lo as isize + s) as usize..base + (hi as isize + s) as usize + 1;
                v.copy_within(src, base + lo);
            }
        } else {
            let src = ((lo as isize + s) as usize) * n..((hi as isize + s) as usize + 1) * n;
            v.copy_within(src, lo * n);
        }
    }
}

/// Re-centre the grid on the eye and rebuild everything that is a function of
/// *where* rather than of *when*.
///
/// Runs in the `Stream` set with the other ring builders, for the same reason
/// they are there: it reads `Eye::pos`, which `input::place_eye` writes.
pub fn stream(
    mut sea: ResMut<Sea>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut surface: Query<&mut Transform, With<SeaSurface>>,
    world: Res<WorldId>,
    eye: Res<Eye>,
) {
    let cell = (
        (eye.pos.x / SNAP_M).floor() as i32,
        (eye.pos.z / SNAP_M).floor() as i32,
    );
    if sea.cell == Some(cell) {
        return;
    }
    let Some(handle) = sea.mesh.clone() else {
        return;
    };
    let Some(mesh) = meshes.get_mut(&handle) else {
        return;
    };
    let prev = sea.cell;
    sea.cell = Some(cell);
    let (ox, oz) = (cell.0 as f32 * SNAP_M, cell.1 as f32 * SNAP_M);
    let seed = world.seed;
    let n = sea.coords.len();

    // One memo for the whole sweep. The grid is walked row-major at 2 m in the
    // core, so consecutive taps are neighbours and share every lattice corner
    // above the finest octave — the same share `heightfield` takes, on the
    // same function, for the same reason. It changes no depth by a bit
    // (`sim-core/tests/lattice.rs`), only how many hashes the sweep draws.
    let mut lat = terrain::Lattice::new();

    // Split the borrows: the caches are read and written while the mesh's UV
    // buffer is written, and both live behind `&mut`.
    let Sea {
        coords,
        spacing,
        depth,
        base,
        shore,
        shoal: shoal_cache,
        reach,
        open: open_cache,
        surf_dist,
        surf_dir,
        surf_amp,
        ..
    } = &mut *sea;

    // Slide what the last sweep already answered, then sweep only the rest.
    let carry = prev.and_then(|p| carry_of(coords, spacing, p, cell));
    let carried = carry.map_or(0, |c| (c.hi - c.lo + 1) * n);
    if let Some(c) = carry {
        c.slide(depth, n);
        c.slide(base, n);
        c.slide(shore, n);
        c.slide(shoal_cache, n);
        // `reach` too: it is a function of the shoaling alone
        // ([`crest_reach`]), which slid.
        c.slide(reach, n);
        c.slide(open_cache, n);
    }

    for iz in 0..n {
        for ix in 0..n {
            if carry.is_some_and(|c| c.holds(ix, iz)) {
                continue;
            }
            let i = iz * n + ix;
            let x = ox + coords[ix];
            let z = oz + coords[iz];
            let far = coords[ix].abs().max(coords[iz].abs()) > DEPTH_R_M;
            let (d, open) = if far {
                // Deep by fiat past the sampling radius — see `DEPTH_R_M`. A
                // finite sentinel rather than a huge one: it is five times the
                // sea floor's own `SEA_FLOOR_DEPTH`, so it saturates every
                // curve here while keeping the arithmetic ordinary. Open sea
                // too, which costs a far lake nothing: the swell is retired
                // on the skirt's spacing long before this radius.
                (DEEP_SENTINEL_M, 1.0)
            } else {
                let (h, open) = terrain::height_open_memo(&mut lat, seed, x, z);
                (SEA_LEVEL - h, open)
            };
            depth[i] = d;
            open_cache[i] = open;

            // A lake is calm: the swell and its surf are the open sea's, so
            // both scale by how much of this water is sea (`terrain::height_open`).
            let sh = shoal(d) * open;
            shoal_cache[i] = sh;
            // What a crest could reach here, for `crest_foam` to measure
            // against ([`crest_reach`]).
            reach[i] = crest_reach(sh);

            base[i] = depth_tint(d);
            // The slope tap is four more `height` calls, so it is paid only
            // inside the band that can use it — a thin ring around the island,
            // not the ocean. The window is widened by the jitter, because a
            // vertex outside the plain band can still be inside the displaced
            // one.
            shore[i] = if open > 0.0 && d > -FOAM_JITTER_M && d < FOAM_DEPTH_M + FOAM_JITTER_M {
                open * shore_foam(
                    d,
                    terrain::slope_memo(&mut lat, seed, x, z),
                    foam_noise(x, z),
                )
            } else {
                0.0
            };
        }
    }

    // The breakers' field, over the uniform core only: the distance to dry
    // ground, the direction away from it, and how much breaker each vertex
    // carries. Global over the core, so it is rebuilt rather than slid —
    // two passes over ~4 k vertices on a snap.
    let lo = coords.iter().position(|c| *c >= -CORE_M).unwrap_or(0);
    let hi = coords.iter().rposition(|c| *c <= CORE_M).unwrap_or(0);
    shore_distance(depth, n, lo, hi, STEP_M, surf_dist);
    for iz in 0..n {
        for ix in 0..n {
            let i = iz * n + ix;
            let inside = ix > lo && ix < hi && iz > lo && iz < hi;
            if !inside || depth[i] <= 0.0 || open_cache[i] <= 0.0 {
                surf_amp[i] = 0.0;
                surf_dir[i] = [0.0, 0.0];
                continue;
            }
            let gx = (surf_dist[i + 1] - surf_dist[i - 1]) / (2.0 * STEP_M);
            let gz = (surf_dist[i + n] - surf_dist[i - n]) / (2.0 * STEP_M);
            let len = (gx * gx + gz * gz).sqrt();
            if len < 0.2 {
                // A ridge of the field (equally far from two shores): no
                // direction to run in, so no breaker.
                surf_amp[i] = 0.0;
                surf_dir[i] = [0.0, 0.0];
                continue;
            }
            surf_dir[i] = [gx / len, gz / len];
            surf_amp[i] = surf_envelope(depth[i], surf_dist[i], open_cache[i]);
        }
    }

    sea.carried = carried;

    // Everything the vertex stage reads that is a function of *where*, at
    // every vertex, written here and only here: between snaps the mesh is not
    // touched, so it is not re-uploaded.
    write_statics(&sea, mesh, ox, oz);
    // The centre, in the frame `animate` folds the phases around it (it runs
    // after this), or the whole swell would jump on every snap.
    for mut tf in &mut surface {
        tf.translation = Vec3::new(ox, 0.0, oz);
    }
}

/// Write [`Sea::statics`] and the ripple UV into the mesh, every vertex.
fn write_statics(sea: &Sea, mesh: &mut Mesh, ox: f32, oz: f32) {
    let n = sea.coords.len();
    if let Some(VertexAttributeValues::Float32x2(uv)) = mesh.attribute_mut(Mesh::ATTRIBUTE_UV_0) {
        for iz in 0..n {
            for ix in 0..n {
                uv[iz * n + ix] = [
                    (ox + sea.coords[ix]) / RIPPLE_TILE_M,
                    (oz + sea.coords[iz]) / RIPPLE_TILE_M,
                ];
            }
        }
    }
    // `[wash, water column]`: the shader adds the wash's surge and the foam
    // and hands the same pair on to the fragment.
    if let Some(VertexAttributeValues::Float32x2(col)) = mesh.attribute_mut(Mesh::ATTRIBUTE_UV_1) {
        for (i, slot) in col.iter_mut().enumerate().take(n * n) {
            *slot = [sea.shore[i], sea.depth[i]];
        }
    }
    if let Some(VertexAttributeValues::Float32x4(lakes)) = mesh.attribute_mut(Mesh::ATTRIBUTE_COLOR)
    {
        for (slot, open) in lakes.iter_mut().zip(sea.open.iter()) {
            slot[0] = *open;
        }
    }
    if let Some(VertexAttributeValues::Float32x4(swell)) = mesh.attribute_mut(ATTRIBUTE_SWELL) {
        for iz in 0..n {
            for ix in 0..n {
                swell[iz * n + ix] = sea.statics(ix, iz).swell;
            }
        }
    }
    if let Some(VertexAttributeValues::Float32x4(surf)) = mesh.attribute_mut(ATTRIBUTE_SURF) {
        for (i, slot) in surf.iter_mut().enumerate().take(n * n) {
            *slot = [
                sea.surf_dist[i],
                sea.surf_dir[i][0],
                sea.surf_dir[i][1],
                sea.surf_amp[i],
            ];
        }
    }
    if let Some(VertexAttributeValues::Float32(reach)) = mesh.attribute_mut(ATTRIBUTE_REACH) {
        reach.copy_from_slice(&sea.reach);
    }
}

/// POTATO draws the swell's normal per vertex (`WaterKey`).
fn is_potato(settings: Option<&super::settings::Settings>) -> bool {
    settings.is_some_and(|s| s.quality == crate::config::Quality::Potato)
}

/// Advance the swell and hand this frame's sea to the GPU.
///
/// **The surface is the vertex stage's now** (`water.wgsl`, [`surface_local`]
/// on the CPU). This advances the phases, folds the grid centre into them in
/// `f64` ([`fold_phases`]) and writes the material's uniform: the ripple
/// scroll, the sky, the phases and the weather's gains. No mesh is touched,
/// so none is re-uploaded; it was ~806 KiB a frame, plus four sines a vertex
/// on the main thread, when the CPU drew the swell.
///
/// Runs after [`stream`], which moves the centre on a snap: the phases are
/// folded around the centre the mesh is drawn at this frame.
pub fn animate(
    mut sea: ResMut<Sea>,
    mut materials: ResMut<Assets<WaterMaterial>>,
    time: Res<Time>,
    weather: Option<Res<WeatherNow>>,
    composer: Option<Res<super::sky::SkyComposer>>,
    settings: Option<Res<super::settings::Settings>>,
    wakes: Option<Res<Wakes>>,
) {
    let Some(centre) = sea.centre() else {
        return;
    };
    let dt = time.delta_secs();
    for (i, w) in WAVES.iter().enumerate() {
        sea.phase[i] = (sea.phase[i] - omega(w.len_m) * dt).rem_euclid(std::f32::consts::TAU);
    }
    sea.surf_phase = (sea.surf_phase + std::f32::consts::TAU / SURF_PERIOD_S * dt)
        .rem_euclid(std::f32::consts::TAU);
    // Integrated, so a wind that turns turns the ripples without a jump;
    // wrapped into one tile so the UV keeps its low bits. Headless (no
    // weather), the authored drift.
    let v = match weather.as_deref() {
        Some(w) if w.wind_dir.length_squared() > 0.5 => ripple_velocity(w.wind_dir, w.wind),
        _ => Vec2::from_array(RIPPLE_DRIFT),
    };
    sea.drift = (sea.drift + v * dt).rem_euclid(Vec2::ONE);
    let Sea {
        rain_phase,
        rain_cycle,
        ..
    } = &mut *sea;
    for ((phase, cycle), rate) in rain_phase
        .iter_mut()
        .zip(rain_cycle.iter_mut())
        .zip(RAIN_RATE_HZ)
    {
        let t = *phase + rate * dt;
        let wraps = t.floor();
        *phase = t - wraps;
        *cycle = (*cycle + wraps as u32) & RAIN_CYCLE_MASK;
    }

    // How high the weather has the sea this frame. Headless (no weather) it is
    // the clear sea, like the sky below.
    let state = weather
        .as_deref()
        .map_or(SeaState::CALM, |w| SeaState::of_wind(w.wind));
    let folded = fold_phases(&sea.phase, centre);
    sea.folded = folded;
    sea.folded_at = centre;
    sea.state = state;
    sea.surf_cycles = sea.surf_phase / std::f32::consts::TAU;

    let Some(h) = sea.material.clone() else {
        return;
    };
    let Some(m) = materials.get_mut(&h) else {
        return;
    };
    m.base.uv_transform = Affine2::from_translation(sea.drift);
    // The sky the surface reflects: read off the weather, which reads the
    // rig's clock — the sun and the hour have one owner and this is a client
    // of it. Headless (no weather) it is the noon sky.
    m.extension.params = match weather.as_deref() {
        Some(w) => WaterParams::new(
            sky_light(w.sun, w.dark, w.night),
            w.sun,
            w.sun_lux,
            sea.surf_phase,
        ),
        None => WaterParams {
            shore: Vec4::new(EDGE_M, CONTACT_M, CONTACT_FOAM, sea.surf_phase),
            ..WaterParams::noon()
        },
    }
    .with_sea(folded, &state, centre);
    // From below, the surface draws Snell's window, and no rain lands on it.
    let under = weather.as_deref().is_some_and(|w| w.underwater);
    m.extension.params.under.x = if under { 1.0 } else { 0.0 };
    let rain = weather
        .as_deref()
        .filter(|_| !under)
        .map_or(0.0, |w| w.rain * (1.0 - w.snow));
    let [p0, p1, p2] = sea.rain_phase;
    m.extension.params.rain = Vec4::new(rain, p0, p1, p2);
    let [c0, c1, c2] = sea.rain_cycle.map(|c| c as f32);
    m.extension.params.rain_cycle = Vec4::new(c0, c1, c2, GLINT_RAIN_A2);
    // The wakes, off the centre the phases were folded around this frame, so
    // they never slide on a snap.
    if let Some(w) = wakes.as_deref() {
        let (boxes, drops) = w.pack(centre);
        m.extension.params.wake_box = boxes;
        m.extension.params.wake = drops;
    }
    // POTATO draws the swell's normal per vertex; a change re-specializes the
    // pipeline (`WaterKey`), so it is written only when it moves.
    let potato = is_potato(settings.as_deref());
    if m.extension.vertex_normals != potato {
        m.extension.vertex_normals = potato;
    }
    // The composer's cube, once there is one. It replaces the image behind
    // the same handle, and the material is re-prepared every frame by this
    // very `get_mut`, so the clouds in the reflection follow the clouds in the
    // sky. Not the `Skybox`'s: where the atmosphere draws there is none
    // (`deck.rs`).
    if let Some(c) = composer.as_deref() {
        if m.extension.sky != *c.cube() {
            m.extension.sky = c.cube().clone();
        }
    }
}

fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

// ---------------------------------------------------------------------------
// Wakes: what swimmers and waders leave on the sea.
// ---------------------------------------------------------------------------

/// Bodies whose wakes are drawn at once: the eye's own and the nearest three.
pub const WAKE_BODIES: usize = 4;
/// Drops a body's wake holds: at a swim, a little over one wake's life.
pub const WAKE_DROPS: usize = 12;
/// The uniform's drop slots ([`WaterParams::wake`]).
pub const WAKE_SLOTS: usize = WAKE_BODIES * WAKE_DROPS;
/// A drop is laid every this many metres a body moves through the water.
pub const WAKE_STEP_M: f32 = 0.45;
/// ... and every this many seconds a body treads water in one place.
pub const WAKE_TREAD_S: f32 = 1.0;
/// A drop's ring dies this many seconds after it is laid.
pub const WAKE_LIFE_S: f32 = 2.6;
/// How fast a ring spreads, m/s: a 0.3 m ripple's. It is what sets the V,
/// about 26° either side of a swimmer's track.
pub const WAKE_SPEED: f32 = 0.7;
/// The ripple's wavelength, metres.
pub const WAKE_LEN_M: f32 = 0.3;
/// Where a ring starts, metres from its drop: the body's own width.
pub const WAKE_FRONT_M: f32 = 0.15;
/// How far either side of its front a ring's ripple reaches, metres.
pub const WAKE_BAND_M: f32 = 0.6;
/// Water over the feet before a body leaves a wake, metres: a wade stirs
/// rings from the ankle up (the spray of a run is `fx::world::footstep`'s).
pub const WAKE_WET_M: f32 = 0.05;
/// The deepest feet that still stir a wake, metres under the surface: a
/// floating swimmer's (`movement::FLOAT_DEPTH_M`) plus 0.3. A diver deeper
/// leaves none; between, the wake fades.
pub const WAKE_MAX_DEPTH_M: f32 = sim_core::movement::FLOAT_DEPTH_M + 0.3;
/// A body going in faster than this, m/s, throws a splash ring.
pub const WAKE_ENTRY_SPEED: f32 = 1.5;
/// A frame that moves a body further than this is a teleport, not a stroke.
pub const WAKE_JUMP_M: f32 = 4.0;
/// Bodies farther than this from the eye leave no wake.
pub const WAKE_NEAR_M: f32 = 40.0;
/// Bodies followed at once for a dive's splash.
pub const WAKE_TRACKS: usize = 16;
/// The key the eye's own body is followed under (wire ids never reach it).
pub const WAKE_OWN: u32 = u32::MAX;
/// The most another player's swimmer is drawn off the flat float line to
/// ride the swell, metres ([`Sea::swimmer_ride`]).
pub const SWIM_RIDE_CAP_M: f32 = 0.5;

/// How much wake a body with its feet `depth` metres under the surface
/// stirs, `0..=1`: none ankle-deep, full to the float line, gone by
/// [`WAKE_MAX_DEPTH_M`].
pub fn wake_fade(depth: f32) -> f32 {
    if depth < WAKE_WET_M {
        return 0.0;
    }
    1.0 - smooth(sim_core::movement::FLOAT_DEPTH_M, WAKE_MAX_DEPTH_M, depth)
}

/// One body in or near the water this frame, for [`Wakes::step`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WakeSource {
    pub key: u32,
    pub feet: Vec3,
    /// Asleep: it floats, but does not tread.
    pub still: bool,
}

#[derive(Clone, Copy, Debug, Default)]
struct WakeSlot {
    key: Option<u32>,
    /// xy where it was laid (world), z its age (s), w its strength (0 none).
    drops: [Vec4; WAKE_DROPS],
    next: usize,
    last: Vec2,
    since: f32,
}

impl WakeSlot {
    fn lay(&mut self, at: Vec2, strength: f32) {
        self.drops[self.next] = Vec4::new(at.x, at.y, 0.0, strength);
        self.next = (self.next + 1) % WAKE_DROPS;
        self.last = at;
        self.since = 0.0;
    }

    fn live(&self) -> impl Iterator<Item = &Vec4> {
        self.drops.iter().filter(|d| d.w > 0.0)
    }
}

/// What one body did since last frame ([`Wakes::step`]).
#[derive(Clone, Copy, Debug, Default)]
struct Stir {
    at: Vec2,
    jumped: bool,
    entry: Option<f32>,
    fade: f32,
}

#[derive(Clone, Copy, Debug, Default)]
struct WakeTrack {
    key: Option<u32>,
    feet: Vec3,
    seen: bool,
}

/// The wakes on the sea: per body a ring of drops, each a ring of ripples
/// spreading from where it was laid, which together draw the V behind a
/// swimmer, and a splash where a body went in. Fixed arrays: nothing is
/// allocated after start-up. [`lay_wakes`] feeds it and [`animate`] packs it
/// into the uniform (`water.wgsl` draws it).
#[derive(Resource, Clone, Debug, Default)]
pub struct Wakes {
    slots: [WakeSlot; WAKE_BODIES],
    tracks: [WakeTrack; WAKE_TRACKS],
}

impl Wakes {
    /// Age every drop by `dt` and lay this frame's from `sources`, nearest
    /// first (the eye's own first). The four nearest bodies stirring the
    /// water hold the slots: a body keeps its slot while it is still among
    /// them, and gives it up only to one that is, so two swimmers never trade
    /// one slot back and forth.
    pub fn step(&mut self, dt: f32, sources: &[WakeSource]) {
        let sources = &sources[..sources.len().min(WAKE_TRACKS)];
        for slot in &mut self.slots {
            slot.since += dt;
            for d in &mut slot.drops {
                d.z += dt;
                if d.z >= WAKE_LIFE_S {
                    *d = Vec4::ZERO;
                }
            }
        }
        for t in &mut self.tracks {
            t.seen = false;
        }
        // What every body did since last frame, before any slot moves.
        let mut stir = [Stir::default(); WAKE_TRACKS];
        for (src, st) in sources.iter().zip(&mut stir) {
            let prev = self.retrack(src.key, src.feet);
            let at = Vec2::new(src.feet.x, src.feet.z);
            let jumped = prev.is_some_and(|p| {
                Vec2::new(p.x, p.z).distance(at) > WAKE_JUMP_M
                    || (p.y - src.feet.y).abs() > WAKE_JUMP_M
            });
            // The splash: feet through the surface, fast and downward.
            let line = SEA_LEVEL - WAKE_WET_M;
            let entry = prev.filter(|_| !jumped && dt > 0.0).and_then(|p| {
                let vy = (p.y - src.feet.y) / dt;
                (p.y >= line && src.feet.y < line && vy > WAKE_ENTRY_SPEED).then_some(vy)
            });
            *st = Stir {
                at,
                jumped,
                entry,
                fade: wake_fade(SEA_LEVEL - src.feet.y),
            };
        }
        for t in &mut self.tracks {
            if !t.seen {
                t.key = None;
            }
        }
        let mut wanted = [None; WAKE_BODIES];
        let stirring = sources
            .iter()
            .zip(&stir)
            .filter(|(_, st)| st.fade > 0.0 || st.entry.is_some());
        for (w, (src, _)) in wanted.iter_mut().zip(stirring) {
            *w = Some(src.key);
        }
        for (src, st) in sources.iter().zip(&stir) {
            if !wanted.contains(&Some(src.key)) {
                continue;
            }
            let Some(i) = self.slot_for(src.key, st.at, &wanted) else {
                continue;
            };
            let slot = &mut self.slots[i];
            if st.jumped {
                slot.last = st.at;
                slot.since = 0.0;
            } else if let Some(vy) = st.entry {
                slot.lay(st.at, 1.0 + (vy / 4.0).min(1.0));
            } else {
                let moved = slot.last.distance(st.at);
                if moved >= WAKE_STEP_M {
                    let speed = moved / slot.since.max(dt).max(1e-3);
                    let swim = sim_core::movement::SWIM_SPEED;
                    slot.lay(st.at, (speed / swim).clamp(0.3, 1.0) * st.fade);
                } else if slot.since >= WAKE_TREAD_S && !src.still {
                    slot.lay(st.at, 0.25 * st.fade);
                }
            }
        }
    }

    /// The body's feet last frame, if it was followed, and this frame's
    /// recorded in their place.
    fn retrack(&mut self, key: u32, feet: Vec3) -> Option<Vec3> {
        if let Some(t) = self.tracks.iter_mut().find(|t| t.key == Some(key)) {
            let prev = t.feet;
            t.feet = feet;
            t.seen = true;
            return Some(prev);
        }
        if let Some(t) = self.tracks.iter_mut().find(|t| t.key.is_none()) {
            *t = WakeTrack {
                key: Some(key),
                feet,
                seen: true,
            };
        }
        None
    }

    /// The body's slot, or one made its own starting at `at`: a slot never
    /// held, then a faded wake no wanted body holds, then any slot no wanted
    /// body holds.
    fn slot_for(&mut self, key: u32, at: Vec2, wanted: &[Option<u32>]) -> Option<usize> {
        if let Some(i) = self.slots.iter().position(|s| s.key == Some(key)) {
            return Some(i);
        }
        let spare = |s: &WakeSlot| !wanted.contains(&s.key);
        let i = self
            .slots
            .iter()
            .position(|s| s.key.is_none())
            .or_else(|| {
                self.slots
                    .iter()
                    .position(|s| spare(s) && s.live().next().is_none())
            })
            .or_else(|| self.slots.iter().position(spare))?;
        self.slots[i] = WakeSlot {
            key: Some(key),
            last: at,
            ..WakeSlot::default()
        };
        Some(i)
    }

    /// The uniform's two arrays ([`WaterParams::wake_box`],
    /// [`WaterParams::wake`]) off the grid centre `centre`: live bodies and
    /// live drops first, each body boxed by how far its rings reach.
    pub fn pack(&self, centre: Vec2) -> ([Vec4; WAKE_BODIES], [Vec4; WAKE_SLOTS]) {
        let mut boxes = [Vec4::ZERO; WAKE_BODIES];
        let mut drops = [Vec4::ZERO; WAKE_SLOTS];
        let mut b = 0;
        for slot in &self.slots {
            let Some(first) = slot.live().next() else {
                continue;
            };
            let (mut lo, mut hi) = (first.xy(), first.xy());
            for d in slot.live() {
                lo = lo.min(d.xy());
                hi = hi.max(d.xy());
            }
            let mid = (lo + hi) * 0.5;
            let mut reach = 0.0f32;
            let mut n = 0;
            for d in slot.live() {
                let ring = WAKE_FRONT_M + WAKE_SPEED * d.z + WAKE_BAND_M;
                reach = reach.max(d.xy().distance(mid) + ring);
                drops[b * WAKE_DROPS + n] = Vec4::new(d.x - mid.x, d.y - mid.y, d.z, d.w);
                n += 1;
            }
            boxes[b] = Vec4::new(mid.x - centre.x, mid.y - centre.y, reach * reach, n as f32);
            b += 1;
        }
        (boxes, drops)
    }
}

/// Feed [`Wakes`] the bodies in the water this frame. The eye's own is its
/// body's feet (`ClientCore::eye_position`: smooth, and the watched body's
/// when spectating); the nearest players' are the interpolator's own sample,
/// never the drawn root, which is lifted and rides the swell.
pub fn lay_wakes(
    net: NonSend<Net>,
    eye: Res<Eye>,
    time: Res<Time>,
    mut wakes: ResMut<Wakes>,
    bodies: Query<(&super::bodies::Body, &Transform)>,
) {
    let core = &net.session.core;
    let mut sources = [WakeSource::default(); WAKE_TRACKS];
    let mut far = [0.0f32; WAKE_TRACKS];
    let mut n = 0;
    if eye.placed && !core.dead {
        let [x, y, z] = core.eye_position();
        sources[0] = WakeSource {
            key: WAKE_OWN,
            feet: Vec3::new(x, y, z),
            still: false,
        };
        n = 1;
    }
    let own = n;
    let tick = core.render_tick();
    let mut rs = client_core::interp::RemoteState::default();
    let eye_xz = Vec2::new(eye.pos.x, eye.pos.z);
    for (body, t) in &bodies {
        // A film that draws the watched body has it as a `Body` too.
        if body.0 == core.player_id {
            continue;
        }
        let d2 = Vec2::new(t.translation.x, t.translation.z).distance_squared(eye_xz);
        if d2 > WAKE_NEAR_M * WAKE_NEAR_M || t.translation.y > SEA_LEVEL + 6.0 {
            continue;
        }
        if !core.interp.sample(body.0, tick, &mut rs) || rs.dead {
            continue;
        }
        // Bodies in the water before bodies out of it (which only matter for
        // a dive's splash), each nearest first, after the eye's own; past the
        // table, the last goes.
        let d2 = if SEA_LEVEL - rs.y >= WAKE_WET_M {
            d2
        } else {
            d2 + 1.0e6
        };
        let mut i = n.min(WAKE_TRACKS - 1);
        if n == WAKE_TRACKS && d2 >= far[i] {
            continue;
        }
        while i > own && far[i - 1] > d2 {
            sources[i] = sources[i - 1];
            far[i] = far[i - 1];
            i -= 1;
        }
        sources[i] = WakeSource {
            key: body.0,
            feet: Vec3::new(rs.x, rs.y, rs.z),
            still: rs.sleeping,
        };
        far[i] = d2;
        n = (n + 1).min(WAKE_TRACKS);
    }
    wakes.step(time.delta_secs(), &sources[..n]);
}

// ---------------------------------------------------------------------------
// The camera rides the swell.
// ---------------------------------------------------------------------------

/// The least the camera keeps over the drawn surface while the eye is above
/// the sea, metres (less only as the eye itself nears the line): more than
/// the near plane reaches below the camera, so a lifted view never clips it.
pub const RIDE_CLEAR_M: f32 = 0.15;
/// Within this of the line the ride eases to the full, metres, so the camera
/// meets the surface just as the eye meets the line, swimming or not.
const RIDE_MEET_M: f32 = 0.3;
/// How fast a swim eases in and out of the ride, seconds.
const RIDE_EASE_S: f32 = 0.3;

/// How far the drawn camera moves off the eye at `eye_y` over a drawn surface
/// at `h` ([`Sea::drawn_at`]), `swim` the eased share of a swim.
///
/// **The camera is under the drawn surface exactly when the eye is under
/// `SEA_LEVEL`**, which is what the fog, the shell, the sound and the sea's
/// face test (`water.wgsl`, `WeatherNow::underwater`) all go by. Above, a
/// swimmer rides the surface at its own height over the line and anyone
/// else is only lifted clear of a crest. Below, the ride fades with depth
/// over more than the deepest trough, so the camera never crosses the
/// surface.
pub fn ride_offset(eye_y: f32, h: f32, swim: f32) -> f32 {
    let e = eye_y - SEA_LEVEL;
    let hr = h - SEA_LEVEL;
    if e >= 0.0 {
        let s = swim.max(1.0 - e / RIDE_MEET_M);
        (eye_y + s * hr).max(h + e.min(RIDE_CLEAR_M)) - eye_y
    } else {
        let deep = surface_bounds().1 + 0.1;
        (1.0 + e / deep).clamp(0.0, 1.0) * hr
    }
}

/// The drawn camera rides the swell ([`ride_offset`]); a film's, which never
/// swims, is only lifted clear of a crest. Presentation only:
/// `Eye` is never written, so aim, picks, the listener, the underwater test
/// and every streamer keep the sim's eye, and only the view (and the hands,
/// its children) moves. After `rig::follow_eye`, which rewrites the camera
/// from `Eye` every frame, and after [`animate`], so it reads the swell the
/// GPU draws this frame.
pub fn ride(
    eye: Res<Eye>,
    sea: Res<Sea>,
    time: Res<Time>,
    mut cam: Query<&mut Transform, With<super::rig::EyeCam>>,
    mut mode: Local<(bool, f32)>,
) {
    let feet = eye.pos.y - eye.height;
    mode.0 = client_core::interp::swimming(feet, mode.0);
    let k = 1.0 - (-time.delta_secs() / RIDE_EASE_S).exp();
    mode.1 += (if mode.0 { 1.0 } else { 0.0 } - mode.1) * k;
    let Some(h) = sea.drawn_at(eye.pos.x, eye.pos.z) else {
        return;
    };
    // Uncapped, even under a dock: a capped ride would leave the camera
    // inside a crest the sea's face test (`water.wgsl`) takes it to be above,
    // and that is a hole in the sea.
    let dy = ride_offset(eye.pos.y, h, mode.1);
    if let Ok(mut t) = cam.single_mut() {
        t.translation.y = eye.pos.y + dy;
    }
}
