//! Clouds — the frame's top stop.
//!
//! **The measurement that forced this, and the two things it ruled out.** Our
//! captures read whole-frame p90 143.6 against the reference photographs'
//! 170.2, and `ART.md` §4 says where the difference comes from: *"Cloudless
//! cannot reach a p90 of 189 with a sky mean of 143; the references get there
//! with lit cumulus."* Two cheaper answers were tried against the arithmetic
//! and both fail:
//!
//!   · **The sun disk cannot do it.** `SunDisk::EARTH` is 9.31 mrad, and at
//!     75° horizontal over 1280 px that is ~9 px across — about 65 px, or
//!     0.007% of the frame. A p90 needs ~92,000 pixels to move. Raising its
//!     intensity is measuring the wrong thing.
//!   · **Bloom cannot do it either.** `Bloom::NATURAL` is
//!     `BloomCompositeMode::EnergyConserving`, whose final composite is
//!     `{src: Constant, dst: OneMinusConstant}` — a lerp between the scene and
//!     its blur. It redistributes energy and never adds any.
//!
//! **A top stop must come from AREA.** So: clouds, and they have to be their
//! own draw.
//!
//! **Why a `Skybox` cubemap rather than a dome or a fullscreen pass**, which
//! is the load-bearing decision in this file:
//!
//!   · `Skybox` draws at the end of `MainOpaquePass`, which is *before*
//!     `AtmosphereNode::RenderSky`, so the atmosphere composites the clouds
//!     itself as `dst = inscattering + transmittance·dst`. The clouds get the
//!     same aerial perspective every other distant thing gets, from the same
//!     owner. **`ART.md` rule 5 is satisfied by construction rather than by
//!     tuning** — which is exactly what the browser client could not manage,
//!     and it spent 200 lines of comment hand-fitting one horizon seam.
//!   · An `AlphaMode::Blend` sky dome draws in `MainTransparentPass`, strictly
//!     *after* the sky is resolved, so it would composite over finished sky
//!     with no attenuation at all — and the fix for that is a `DistanceFog`,
//!     which is a second owner of haze. That is the coupled-lighting failure
//!     this repo has already paid for once.
//!   · `FullscreenMaterial` (new in 0.18) binds only `(texture, sampler,
//!     uniform)`: no depth, no view uniform. It cannot tell sky from geometry
//!     and cannot even build a ray direction. It is a post-process API.
//!   · Ordering a custom render node against the atmosphere is not possible:
//!     `AtmosphereNode` lives in a private `mod node;` in `bevy_pbr` and is
//!     never re-exported, so there is no edge to add.
//!
//! **What the eye sees of it is drawn per pixel since 2026-10-15**
//! (`deck.rs`): wherever the atmosphere draws, a fullscreen triangle at depth
//! 0 in the opaque pass takes the `Skybox`'s place — the same compositing,
//! by the same owner, so everything below still holds — and the cube is what
//! the sea reflects. Under WebGL2 the `Skybox` stays, under a per-pixel deck.
//!
//! The cubemap is generated from the world seed. No asset, no shader, no
//! download. **Since weather v0 it is composed, not baked once**: a tileable
//! noise field is built at boot, and [`compose`] re-projects the deck from it
//! every half second or so (whole, on a worker; a few rows a frame in a
//! browser, every second and a half) — the wind drifting it, the
//! weather thickening and darkening it, its lit side facing the sun it is
//! actually lit by, and the night's moon behind it. The stars are not in it:
//! a texel is too big to be a star (`stars.rs`).

use bevy::asset::RenderAssetUsages;
use bevy::core_pipeline::Skybox;
use bevy::image::{Image, ImageAddressMode, ImageFilterMode, ImageSampler, ImageSamplerDescriptor};
use bevy::math::curve::Curve;
use bevy::pbr::{DistanceFog, Falloff, FogFalloff, ScatteringMedium};
use bevy::prelude::*;
use bevy::render::render_resource::{
    Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension,
};
#[cfg(not(target_arch = "wasm32"))]
use bevy::tasks::{block_on, futures_lite::future, AsyncComputeTaskPool, Task};
use std::sync::Arc;

use super::fill::linear_to_srgb;
use super::rig::{EyeCam, CAPTURE_DAY_FRAC};
use super::WorldId;

/// Cube face size in texels. 6 × 256² = 393k texels, 1.5 MB of RGBA8 on the
/// desktop and under WebGPU; a quarter of that under WebGL2, where every
/// re-upload is a WebGL texture rebuilt.
pub const SKY_FACE: u32 = if cfg!(webgl2) { 128 } else { 256 };

/// Cloud-deck altitude, metres. Cumulus bases sit near a kilometre; the exact
/// value only sets how fast the deck compresses toward the horizon.
pub const CLOUD_ALT_M: f32 = 1400.0;
/// Horizontal scale of the deck's noise, metres per unit.
pub const CLOUD_SCALE_M: f32 = 900.0;
/// How much of the sky carries cloud, 0..1. `ART.md` §1 asks for cumulus with
/// gaps — a solid overcast has no top stop either, because the bright tops are
/// what carry the range.
pub const CLOUD_COVER: f32 = 0.57;

/// Sunlit cumulus, cd/m². `Skybox::brightness` is documented in cd/m² and is
/// multiplied by `Exposure::exposure()` when the component is extracted, and
/// `exposure() = exp2(-ev100)/1.2` — so at the rig's ev100 14.2 this lands a
/// 1.0 texel at 1.0 linear, pre-tonemap. The top stop in physical units
/// rather than as a number somebody liked.
///
/// **It also must be set explicitly: `Skybox::brightness` defaults to 0.0**,
/// and a skybox at zero brightness is an invisible one.
pub const CLOUD_NITS: f32 = 26_000.0;

/// Lit top and grey base — the two values `ART.md` §1 names. A cumulus that
/// is one value reads as fog, and it is the lit top that carries the p90.
const CLOUD_TOP: [f32; 3] = [1.0, 0.99, 0.97];
const CLOUD_BASE: [f32; 3] = [0.42, 0.45, 0.52];

// ── The WebGL2 sky (browser sky v0 — DECISIONS.md §open) ───────────────────
//
// **Natively the atmosphere paints the sky and every clear texel of this
// cubemap must stay ZERO** — the skybox pipeline has `blend: None`, so a
// non-zero clear texel is a second sky added to `AtmosphereNode`'s own. The
// browser's WebGPU module has the atmosphere and is "natively" here. Under
// WebGL2 there is no atmosphere at all (`rig.rs`: `mesh_view_layout_
// atmosphere` wants a storage buffer and WebGL2 allows none), so the same
// zero texel is the CLEAR COLOUR, and the first island a browser drew had
// white cumulus floating on black (`findings/web-build-20260909.md` §15.7).
// A page therefore bakes its sky INTO the deck: clouds composited over a
// clear-sky radiance rather than over nothing. Same texels, same composer.
//
// What the browser still does not get, said out loud: the atmosphere's own
// aerial perspective (a browser gets [`browser_haze`] instead — the same air
// as a `DistanceFog`, and the only haze on that target) and a sun disk. Its
// dusk now colours rather than only dims: the composer greys the backdrop
// under a heavy sky and warms it toward a low sun (weather v0).

/// Whether the deck carries a clear sky behind the clouds. Zero texels
/// wherever the atmosphere draws (the desktop, and the browser's WebGPU
/// module), for the reason above; a sky under WebGL2, which has none.
pub const BAKE_BACKDROP: bool = cfg!(webgl2);

/// The horizon's luminance over the zenith's. A clear sky is brightest at
/// the horizon, where the eye looks through the most air: measured skies
/// put it at two to three times the zenith (Preetham et al.'s clear-sky
/// model at moderate turbidity), and the reference frames read the same way
/// — `ART.md` §1's "distant hills lighten" is this gradient landing on the
/// ground rather than the sky.
pub const HORIZON_GAIN: f32 = 2.4;

/// How far the horizon's colour is pulled toward neutral, `0..1`. Haze
/// scatters every wavelength, so the horizon is greyer than the zenith's
/// blue as well as brighter; at 0 the sky is one hue top to bottom.
pub const HORIZON_DESAT: f32 = 0.65;

/// The floor on `1 / (elevation + AIR_FLOOR)`, the air-mass curve the
/// gradient follows. A plane-parallel atmosphere's path length is `1/sin(e)`
/// and diverges at the horizon; the floor is what a curved one does to it —
/// Kasten & Young's air mass tops out near 38 at the horizon, i.e. a floor
/// near `1/38`. Larger reads as a broader, softer horizon band.
pub const AIR_FLOOR: f32 = 0.12;

/// Clear-sky radiance in world direction `d`, linear, **in the deck's texel
/// units** — `1.0` is one `CLOUD_NITS`, the same scale the clouds are stored
/// in, so the two composite in one space.
///
/// Zenith first, and it is DERIVED: `fill::sky_lux()` is the irradiance the
/// sky delivers to an up-facing surface, and a uniform sky of radiance `L`
/// delivers `π·L`, so the zenith's LUMINANCE is `sky_lux / π`, and its colour
/// is the air's own ([`air_chroma`]) rather than the fill's near-white tint,
/// which read as a grey sky on the first GPU that drew it. The horizon
/// is that, `HORIZON_GAIN` brighter and `HORIZON_DESAT` greyer, reached
/// along the air-mass curve; below the horizon the backdrop holds the
/// horizon colour flat (the sea and the land cover nearly all of it).
pub fn backdrop_at(d: Vec3) -> [f32; 3] {
    // Brightness from the fill, colour from the air. The fill's tint is an
    // ambient term's and nearly white on purpose; a sky that borrowed it
    // measured saturation 0.02 and read as overcast (2026-09-13).
    let lum = super::fill::luminance(super::fill::sky_lux()) / core::f32::consts::PI;
    let chroma = air_chroma();
    let zenith = [chroma[0] * lum, chroma[1] * lum, chroma[2] * lum];
    // The horizon: the zenith's luminance times the gain, with its chroma
    // pulled toward grey by the desaturation.
    let mut horizon = [0.0f32; 3];
    for c in 0..3 {
        let grey = zenith[c] + (lum - zenith[c]) * HORIZON_DESAT;
        horizon[c] = grey * HORIZON_GAIN;
    }
    // Air mass, normalised so `w` is 0 at the zenith and 1 at the horizon.
    let e = d.y.clamp(0.0, 1.0);
    let m = 1.0 / (e + AIR_FLOOR);
    let w = (m - 1.0 / (1.0 + AIR_FLOOR)) / (1.0 / AIR_FLOOR - 1.0 / (1.0 + AIR_FLOOR));
    let w = w.clamp(0.0, 1.0);
    [
        (zenith[0] + (horizon[0] - zenith[0]) * w) / CLOUD_NITS,
        (zenith[1] + (horizon[1] - zenith[1]) * w) / CLOUD_NITS,
        (zenith[2] + (horizon[2] - zenith[2]) * w) / CLOUD_NITS,
    ]
}

/// The air at ground level, per metre, as `(extinction, inscattering)`: each
/// term of `medium` at its density where the falloff parameter is `1`, the
/// dense end — each arm below is `bevy_pbr::medium::Falloff::sample` (private)
/// evaluated at `p = 1`, written out because that function is not `pub`: the
/// exponential's formula is exactly `1` there, a tent is wherever `1` sits on
/// its slope, and a curve is asked. Extinction is what a term removes,
/// absorption plus scattering; inscattering is what it sends on, scattering.
///
/// **Earthlike at the ground is Rayleigh and Mie, and not ozone**: its tent
/// peaks at `0.75` and is `0.3` wide, so it is zero at `1`. The browser's haze
/// and its sky colour both read this off `rig::island_medium`, the medium the
/// desktop's atmosphere renders — a browser frame is thinner than a desktop
/// one, but it is made of the same air.
pub fn ground_air(medium: &ScatteringMedium) -> (Vec3, Vec3) {
    let (mut extinction, mut inscattering) = (Vec3::ZERO, Vec3::ZERO);
    for term in &medium.terms {
        let k = match term.falloff {
            Falloff::Linear | Falloff::Exponential { .. } => 1.0,
            Falloff::Tent { center, width } => {
                (1.0 - (1.0 - center).abs() / (width * 0.5).max(f32::EPSILON)).max(0.0)
            }
            Falloff::Curve(ref curve) => curve.sample(1.0).unwrap_or(0.0),
        };
        extinction += (term.absorption + term.scattering) * k;
        inscattering += term.scattering * k;
    }
    (extinction, inscattering)
}

/// The colour the air scatters, linear, at luminance 1: [`ground_air`]'s
/// inscattering normalised. Density scales how much air there is and not what
/// colour it is, so this does not move with `rig::AIR_DENSITY`. Computed once,
/// because the browser's bake asks for it once per texel.
pub fn air_chroma() -> [f32; 3] {
    static CHROMA: std::sync::OnceLock<[f32; 3]> = std::sync::OnceLock::new();
    *CHROMA.get_or_init(|| {
        let (_, s) = ground_air(&super::rig::island_medium());
        let l = super::fill::luminance(s.to_array());
        [s.x / l, s.y / l, s.z / l]
    })
}

/// The browser haze's colour at `light` (0 night .. 1 day): the sky's own
/// horizon, so a distant hill fades INTO the sky behind it and not into a
/// second colour, and dimmed with the day exactly as the deck is.
pub fn haze_color(light: f32) -> Color {
    let h = backdrop_at(Vec3::X);
    Color::linear_rgb(h[0] * light, h[1] * light, h[2] * light)
}

/// The browser's aerial perspective: a `DistanceFog` made of the desktop's air.
///
/// **On the desktop this would be a second owner of haze, and this file's
/// header refuses one** — the atmosphere hazes the terrain and the deck
/// itself. A browser has no atmosphere (`rig.rs`), so it has no first owner,
/// and until 2026-09-13 its distant hills arrived with no air on them at all.
/// The falloff is `Atmospheric`, with [`ground_air`]'s two coefficients off
/// `rig::island_medium`, lengthened by the desktop's sightline scale
/// (`rig::HAZE_SCALE`), so a far hill takes the same air on both targets.
pub fn browser_haze(light: f32) -> DistanceFog {
    let (extinction, inscattering) = ground_air(&super::rig::island_medium());
    let k = super::rig::HAZE_SCALE;
    DistanceFog {
        color: haze_color(light),
        falloff: FogFalloff::Atmospheric {
            extinction: extinction * k,
            inscattering: inscattering * k,
        },
        ..default()
    }
}

fn hash3(seed: u64, x: i32, y: i32, z: i32) -> f32 {
    let mut h = seed
        ^ (x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (y as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (z as i64 as u64).wrapping_mul(0x1656_67B1_9E37_79F9);
    h ^= h >> 29;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 32;
    (h >> 40) as f32 / 16_777_216.0
}

/// Gradient noise on a 2D lattice that wraps every `period` cells, about
/// `±0.7` round zero. A gradient at each corner and not a value: a value
/// lattice's hills follow its squares, and the deck was rectangles from it.
fn gradient_tiled(dirs: &[Vec2; GRADIENTS], seed: u64, x: f32, y: f32, period: i32) -> f32 {
    let (xi, yi) = (x.floor(), y.floor());
    let f = Vec2::new(x - xi, y - yi);
    let (i, j) = (xi as i32, yi as i32);
    let ramp = |t: f32| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let at = |di: i32, dj: i32| {
        let h = hash3(
            seed,
            (i + di).rem_euclid(period),
            (j + dj).rem_euclid(period),
            0,
        );
        dirs[(h * GRADIENTS as f32) as usize % GRADIENTS].dot(f - Vec2::new(di as f32, dj as f32))
    };
    let (sx, sy) = (ramp(f.x), ramp(f.y));
    let top = at(0, 0) + (at(1, 0) - at(0, 0)) * sx;
    let bot = at(0, 1) + (at(1, 1) - at(0, 1)) * sx;
    top + (bot - top) * sy
}

/// How many ways a corner of [`gradient_tiled`]'s lattice may lean.
const GRADIENTS: usize = 64;

fn gradients() -> [Vec2; GRADIENTS] {
    core::array::from_fn(|k| Vec2::from_angle(core::f32::consts::TAU * k as f32 / GRADIENTS as f32))
}

/// The deck's coverage at a point, noise units. A slow octave of two cells
/// gathers clouds into groups and leaves clear sky between, and four quicker
/// ones shape each. Every octave tiles on the same [`FIELD_PERIOD`] square,
/// so the deck can drift forever without a seam, and each is laid off the
/// last one's lattice, where every gradient octave is zero.
///
/// The three constants fit its spread to the value noise it replaced, which
/// every cover in [`deck_cover`] was tuned on (`tests/sky.rs`).
fn deck_field(dirs: &[Vec2; GRADIENTS], seed: u64, x: f32, y: f32) -> f32 {
    let period = FIELD_PERIOD as i32;
    let mut g = FIELD_GROUPS
        * gradient_tiled(
            dirs,
            seed ^ 0x77,
            x * 0.5 + 0.19,
            y * 0.5 + 0.43,
            period / 2,
        );
    let (mut amp, mut freq) = (1.0, 1);
    for o in 0..4 {
        let (at, off) = (freq as f32, o as f32);
        g += amp
            * gradient_tiled(
                dirs,
                seed ^ (o as u64).wrapping_mul(0x9E37_79B9),
                x * at + 0.37 * off,
                y * at + 0.71 * off,
                period * freq,
            );
        amp *= 0.45;
        freq *= 2;
    }
    g *= FIELD_SPREAD;
    // The thin end pressed up, so a storm's deck has no holes in it.
    if g < 0.0 {
        g /= 1.0 - 1.5 * g;
    }
    FIELD_MID + g
}

/// The slow octave's weight in [`deck_field`], over the first quick one's.
const FIELD_GROUPS: f32 = 1.4;
const FIELD_SPREAD: f32 = 0.27;
const FIELD_MID: f32 = 0.42;

/// World direction for a cube texel.
///
/// **Cube space is world space with z flipped**: `skybox.wgsl` samples with
/// `ray_direction * vec3(1.0, 1.0, -1.0)`. Author in world space and flip
/// here, or every cloud sits on the wrong side of the sky.
/// **The one cubemap face convention in this crate**, and it is `pub` for the
/// same reason [`super::rig::to_sun`] is: two bakers need it and they must not
/// each re-derive it. `sky.rs` composes the cloud deck through this and
/// `fill.rs` bakes the hemisphere sky fill through it, and a face order that
/// disagreed between them would put the sky on the underside of every prop
/// while both files read as correct alone.
///
/// The trailing `-d.z` is the left-handed cubemap convention, and it is
/// carried HERE rather than at each call site: `bevy_pbr`'s
/// `environment_map.wgsl` negates z on the sample direction
/// (`irradiance_sample_dir.z = -irradiance_sample_dir.z`), so a texel written
/// at `cube_dir(f, x, y, n)` is the one a shader sampling that WORLD direction
/// reads back. Callers work in world space and never see the flip.
pub fn cube_dir(face: usize, x: u32, y: u32, n: u32) -> Vec3 {
    let uc = 2.0 * (x as f32 + 0.5) / n as f32 - 1.0;
    let vc = 2.0 * (y as f32 + 0.5) / n as f32 - 1.0;
    let d = match face {
        0 => Vec3::new(1.0, -vc, -uc),
        1 => Vec3::new(-1.0, -vc, uc),
        2 => Vec3::new(uc, 1.0, vc),
        3 => Vec3::new(uc, -1.0, -vc),
        4 => Vec3::new(uc, -vc, 1.0),
        _ => Vec3::new(-uc, -vc, -1.0),
    };
    Vec3::new(d.x, d.y, -d.z).normalize()
}

/// The horizontal direction the deck's light march steps toward at hour
/// `frac`, i.e. toward the sun — the rig's own `to_sun`, never a re-derived
/// one (`crates/client/tests/sun.rs` holds the two together).
///
/// **The deck is lit by the sun it is actually lit by since weather v0.** It
/// used to be baked once with its lit faces at the noon sun and then turned
/// about Y as the bearing swept (`deck_rotation`), which kept the light
/// right but spun the cloud pattern once a cycle — the opposite signature
/// to wind (`NOW.md` §0sun). The composer re-marches toward the current
/// sun on every compose, and the pattern moves only with the wind.
pub fn deck_march_dir(frac: f32) -> Vec2 {
    let s = super::rig::to_sun(frac);
    Vec2::new(s.x, s.z).normalize_or_zero()
}

// ── The composer (weather v0) ────────────────────────────────────────────

/// Lattice period of the deck's noise, in noise units: the field tiles every
/// `FIELD_PERIOD × CLOUD_SCALE_M` ≈ 29 km, about the distance to the deck's
/// own cutoff at the horizon, so no repeat sits inside one view.
pub const FIELD_PERIOD: u32 = 32;
/// The field's texels per side: ~28 m each on a desktop release, where the
/// highest octave's ~110 m wavelength is four texels across. Half that in a
/// browser and in a debug build, where the boot pays for every texel twice.
pub const FIELD_N: usize = if cfg!(target_arch = "wasm32") || cfg!(debug_assertions) {
    512
} else {
    1024
};
/// How soft the deck's edge is where its shadow falls, metres: the sun's
/// own disk blurs a shadow cast from 1.4 km up by 13–40 m, and a cumulus
/// edge is a few tens of metres more. The field's mip whose texel is
/// nearest this ([`soft_level`]) is what the rig dims the sun by
/// ([`SkyComposer::cover_at`]) and what the ground's cloud shadows read
/// (`cloud_shadow.rs`), so the two agree at the eye.
pub const SOFT_M: f32 = 60.0;

/// The field's mip [`SOFT_M`] reads: 1 on a desktop release, whose texel
/// is 28 m; 0 in a browser and a debug build, whose texel is 56 m.
pub fn soft_level() -> u32 {
    let texel = CLOUD_SCALE_M * FIELD_PERIOD as f32 / FIELD_N as f32;
    (SOFT_M / texel).log2().round().max(0.0) as u32
}

/// Below this `d.y` (~2.6°) there is no deck: `1/d.y` explodes.
pub const DECK_CUTOFF: f32 = 0.045;
/// The last stretch above the cutoff the deck fades over.
pub const HORIZON_FADE: f32 = 0.10;
/// How far the light march steps toward the sun, noise units.
const LIT_STEP: f32 = 0.35;
/// The coverage threshold's softness. Narrow enough that a cumulus has an
/// edge you could draw round, wide enough that the edge is still soft.
pub const EDGE: f32 = 0.13;
/// How much a thick cloud's underside darkens at its core: light that came
/// through a kilometre of cloud, against the thin rim the sun shines through.
pub const CORE_SHADE: f32 = 0.55;
/// How much brighter a thin rim reads than the underside, as a share of the
/// top-to-base step: the silver lining.
pub const RIM_GLOW: f32 = 0.45;
/// Below this `d.y` (~20°) the eye starts to see a cloud's lit side rather
/// than its base, and by [`DECK_CUTOFF`] it sees almost only that.
pub const SIDE_VIEW_Y: f32 = 0.34;
/// The moon's disk, radians (~1.7°) — drawn big, the way a person
/// remembers it. The sky's moon is `moon.rs`'s, a quad sharp at any
/// resolution: as texels it was five across in a browser and read as a
/// smudge with a stepped rim. The cube keeps a smaller soft one only for
/// the sea to reflect, wholly inside the quad's so it never shows round it.
pub const MOON_R: f32 = 0.03;
/// The cube's disk, as cosines of its radius (~0.7°) and soft edge (~1.1°).
pub const MOON_COS_IN: f32 = 0.999_93;
pub const MOON_COS_OUT: f32 = 0.999_8;
/// The halo (~8.6°).
pub const HALO_COS: f32 = 0.988_77;
pub const MOON_RGB: [f32; 3] = [0.78, 0.8, 0.84];
pub const HALO_RGB: [f32; 3] = [0.02, 0.024, 0.032];
/// Moonlight scattered forward through the deck near the moon, deck units
/// at the moon itself: a thin edge drifting past it lights up silver
/// instead of passing as a dark smudge.
const MOON_SCATTER: f32 = 0.06;
/// How far round the moon that reaches, as a cosine (~20°).
pub const MOON_SCATTER_COS: f32 = 0.94;
/// How brightly a full moon lights the deck's underside at deep night, as a
/// share of the sun: dark shapes against the stars rather than nothing. A
/// thinner moon lights it less, down to the night's floor
/// (`rig::night_light`).
const NIGHT_CLOUD_LIGHT: f32 = 0.012;
/// Moonlight's colour on the deck, over the sun's: a little cool.
const MOONLIT: [f32; 3] = [0.8, 0.88, 1.0];
/// The most [`deck_hue`] lifts a channel. Where the air takes more blue
/// than this can give back (under ~20°), the correction lowers red and
/// green to meet it instead, so the far deck goes a darker grey and never
/// yellow.
const HUE_MAX: f32 = 3.0;
/// Steps in [`deck_hue`]'s table, zenith to horizon.
const HUE_STEPS: usize = 512;
/// How much brighter the desktop draws its cube than its texels say, and so
/// the headroom they keep: [`deck_hue`] lifts a cloud top's blue by 1.5 at
/// the zenith and more below, and a top that clipped would come out warm
/// again. A browser has no atmosphere to undo and needs none.
pub const DECK_GAIN: f32 = if BAKE_BACKDROP { 1.0 } else { 2.0 };
/// The browser's night sky floor (the desktop's atmosphere has its own).
pub const NIGHT_SKY: [f32; 3] = [0.0015, 0.002, 0.0035];
/// The warm glow a low sun puts on the browser's horizon near it.
pub const DUSK_GLOW: [f32; 3] = [0.10, 0.045, 0.02];
/// What fog and haze are lit by after dark, so night fog is a dark grey
/// wall rather than a hole.
const NIGHT_FOG: [f32; 3] = [0.0025, 0.003, 0.0045];

/// Texels composed per frame in a browser; natively the cube is one task off
/// the frame ([`SkyComposer`]). A debug build takes an eighth, because its
/// client crate is not optimized and a frame there is already slow.
#[cfg(target_arch = "wasm32")]
const COMPOSE_BUDGET: usize = if cfg!(debug_assertions) {
    16_384 / 8
} else {
    16_384
};
/// The least time between two composes, seconds: often enough that the
/// drift reads as motion, rare enough that the re-upload is noise.
const COMPOSE_INTERVAL_S: f32 = if cfg!(target_arch = "wasm32") {
    1.5
} else {
    0.5
};

/// The deck's noise, built once per world: a tileable fBm field the composer
/// samples wherever each texel's ray meets the drifting deck.
pub struct CloudField {
    n: usize,
    data: Box<[f32]>,
}

impl CloudField {
    pub fn new(seed: u64, n: usize) -> Self {
        let mut data = vec![0.0f32; n * n];
        let step = FIELD_PERIOD as f32 / n as f32;
        let dirs = gradients();
        for j in 0..n {
            for i in 0..n {
                let (x, y) = (i as f32 * step, j as f32 * step);
                data[j * n + i] = deck_field(&dirs, seed, x, y);
            }
        }
        Self {
            n,
            data: data.into_boxed_slice(),
        }
    }

    /// Bilinear sample at noise-unit coordinates, wrapping.
    #[inline]
    pub fn sample(&self, x: f32, y: f32) -> f32 {
        let k = self.n as f32 / FIELD_PERIOD as f32;
        let (u, v) = (x * k, y * k);
        let (fu, fv) = (u.floor(), v.floor());
        let (tu, tv) = (u - fu, v - fv);
        let n = self.n as i64;
        let i0 = (fu as i64).rem_euclid(n) as usize;
        let j0 = (fv as i64).rem_euclid(n) as usize;
        let i1 = if i0 + 1 == self.n { 0 } else { i0 + 1 };
        let j1 = if j0 + 1 == self.n { 0 } else { j0 + 1 };
        let row0 = j0 * self.n;
        let row1 = j1 * self.n;
        let (a, b) = (self.data[row0 + i0], self.data[row0 + i1]);
        let (c, d) = (self.data[row1 + i0], self.data[row1 + i1]);
        let top = a + (b - a) * tu;
        let bot = c + (d - c) * tu;
        top + (bot - top) * tv
    }

    /// Texels per side.
    pub fn n(&self) -> usize {
        self.n
    }

    /// The field as a repeating single-channel texture — what the stars,
    /// the moon and a browser's per-pixel sky sample the deck from. Texel
    /// `i` is noise coordinate `i`, as in [`Self::sample`], so a sampler's
    /// centre is half a texel over (the shaders add it).
    ///
    /// **Mipped**, box-filtered and wrapping: toward the horizon a pixel
    /// spans hundreds of texels, and a sky drawn per pixel from level 0
    /// there shimmers as the deck drifts.
    pub fn image(&self) -> Image {
        let mut level = self.bytes();
        let mut data = level.clone();
        let mut n = self.n;
        let mut levels = 1;
        while n > 1 {
            let next = halve(&level, n);
            data.extend_from_slice(&next);
            level = next;
            n /= 2;
            levels += 1;
        }
        // `Image::new` asserts one level's worth of data; the chain follows it.
        let mut image = Image::new_uninit(
            Extent3d {
                width: self.n as u32,
                height: self.n as u32,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            TextureFormat::R8Unorm,
            RenderAssetUsages::RENDER_WORLD,
        );
        image.data = Some(data);
        image.texture_descriptor.mip_level_count = levels;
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

    /// Level 0 as [`Self::image`] stores it, eight bits a texel.
    fn bytes(&self) -> Vec<u8> {
        self.data
            .iter()
            .map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
            .collect()
    }

    /// Mip `level` of [`Self::image`], texel for texel: what the rig and
    /// the ground's cloud shadows read the deck over the sun from.
    pub fn soft(&self, level: u32) -> SoftField {
        let mut data = self.bytes();
        let mut n = self.n;
        for _ in 0..level {
            if n == 1 {
                break;
            }
            data = halve(&data, n);
            n /= 2;
        }
        let lod = (self.n / n).trailing_zeros();
        SoftField {
            n,
            offset: 0.5 - 0.5 / (1u32 << lod) as f32,
            data: data.into_boxed_slice(),
        }
    }
}

/// One mip step of the field: each texel the rounded mean of the four
/// under it.
fn halve(level: &[u8], n: usize) -> Vec<u8> {
    let h = n / 2;
    let mut next = vec![0u8; h * h];
    for j in 0..h {
        for i in 0..h {
            let at = |x: usize, y: usize| level[(y % n) * n + x % n] as u32;
            let sum = at(2 * i, 2 * j)
                + at(2 * i + 1, 2 * j)
                + at(2 * i, 2 * j + 1)
                + at(2 * i + 1, 2 * j + 1);
            next[j * h + i] = ((sum + 2) / 4) as u8;
        }
    }
    next
}

/// One mip of the deck's field ([`CloudField::soft`]), read the way the
/// ground's cloud shadows read it on the GPU (`cloud_shadow.wgsl`'s
/// `field_at`, from these very bytes): the same texels, the same centres,
/// the same bilinear. So the rig's sun at the eye and the shader's
/// reference for the eye are one number, and a far hill is lit by what
/// reaches it, not by the gap between two readings of one cloud.
pub struct SoftField {
    n: usize,
    /// Level-`L` texel `i`'s centre is level-0 texel `2^L·i + (2^L − 1)/2`:
    /// `(1 − 2^−L)/2` of its own texel on.
    offset: f32,
    data: Box<[u8]>,
}

impl SoftField {
    /// Texels per side.
    pub fn n(&self) -> usize {
        self.n
    }

    /// How far a texel's centre sits from its noise coordinate, texels.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// The texels, row by row.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Bilinear at noise-unit coordinates, wrapping.
    pub fn at(&self, q: Vec2) -> f32 {
        let u = q * (self.n as f32 / FIELD_PERIOD as f32) - Vec2::splat(self.offset);
        let i = u.floor();
        let f = u - i;
        let n = self.n as i64;
        let texel = |di: i64, dj: i64| {
            let x = (i.x as i64 + di).rem_euclid(n) as usize;
            let y = (i.y as i64 + dj).rem_euclid(n) as usize;
            self.data[y * self.n + x] as f32 / 255.0
        };
        let (a, b) = (texel(0, 0), texel(1, 0));
        let (c, d) = (texel(0, 1), texel(1, 1));
        let top = a + (b - a) * f.x;
        let bot = c + (d - c) * f.x;
        top + (bot - top) * f.y
    }
}

/// What every texel of the cube looks at, worked out once: its direction,
/// where its ray meets the deck (noise units), how far into the horizon
/// fade it sits, and — in a browser — its clear sky.
pub struct TexelGeo {
    dir: Box<[Vec3]>,
    plane: Box<[Vec2]>,
    fade: Box<[f32]>,
    backdrop: Box<[[f32; 3]]>,
}

impl TexelGeo {
    pub fn new(n: u32, with_backdrop: bool) -> Self {
        let count = (6 * n * n) as usize;
        let mut dir = Vec::with_capacity(count);
        let mut plane = Vec::with_capacity(count);
        let mut fade = Vec::with_capacity(count);
        let mut backdrop = Vec::with_capacity(if with_backdrop { count } else { 0 });
        for face in 0..6usize {
            for y in 0..n {
                for x in 0..n {
                    let d = cube_dir(face, x, y, n);
                    dir.push(d);
                    if d.y > DECK_CUTOFF {
                        // Project onto a flat deck at `CLOUD_ALT_M`. The `1/d.y`
                        // is what compresses the deck toward the horizon — the
                        // reason a real cloudscape has big shapes overhead and a
                        // crowded band at the skyline.
                        let t = CLOUD_ALT_M / d.y;
                        plane.push(Vec2::new(d.x * t, d.z * t) / CLOUD_SCALE_M);
                        fade.push(((d.y - DECK_CUTOFF) / HORIZON_FADE).clamp(0.0, 1.0));
                    } else {
                        plane.push(Vec2::ZERO);
                        fade.push(0.0);
                    }
                    if with_backdrop {
                        backdrop.push(backdrop_at(d));
                    }
                }
            }
        }
        Self {
            dir: dir.into_boxed_slice(),
            plane: plane.into_boxed_slice(),
            fade: fade.into_boxed_slice(),
            backdrop: backdrop.into_boxed_slice(),
        }
    }

    /// Texels in the cube.
    pub fn len(&self) -> usize {
        self.dir.len()
    }

    pub fn is_empty(&self) -> bool {
        self.dir.is_empty()
    }
}

/// The sRGB encode, as a table: the composer writes ~65k texels a frame and
/// a `powf` per channel is most of that frame.
fn srgb_lut() -> &'static [u8; 4096] {
    static LUT: std::sync::OnceLock<[u8; 4096]> = std::sync::OnceLock::new();
    LUT.get_or_init(|| {
        let mut t = [0u8; 4096];
        for (i, v) in t.iter_mut().enumerate() {
            *v = (linear_to_srgb(i as f32 / 4095.0) * 255.0).round() as u8;
        }
        t
    })
}

#[inline]
fn enc(lut: &[u8; 4096], x: f32) -> u8 {
    lut[(x.clamp(0.0, 1.0) * 4095.0 + 0.5) as usize]
}

/// Everything one compose depends on. Two equal params compose equal decks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ComposeParams {
    /// How much of the sky carries cloud, `0..=1` ([`deck_cover`]).
    pub cover: f32,
    /// How heavy the cloud is: greyer bases, dimmer tops.
    pub dark: f32,
    /// The field's offset, noise units: the deck is read at `plane +
    /// drift`, so this is MINUS how far it has drifted downwind — a cloud
    /// moves the way the rain slants (`rain::params_for`), not against it.
    pub drift: Vec2,
    /// Toward the sun, unit.
    pub sun: Vec3,
    /// The light on the deck, a share of full sun (`rig::sun_lux`).
    pub light: f32,
    /// How far into the night, `0..=1`: stars and moon.
    pub night: f32,
    /// Toward the moon, unit.
    pub moon: Vec3,
    /// The weather's air over the sky ([`SkyFog`]).
    pub fog: SkyFog,
    /// How deep in the Verdigris the eye is, in sixteenths (`WeatherNow::fel`)
    /// — so walking in recomposes the deck at most sixteen times.
    pub fel: f32,
    /// Compose a clear sky behind the cloud (a browser).
    pub backdrop: bool,
    /// How much of the moon's disk is lit, `0..=1` (`moon::lit_fraction`).
    pub moon_lit: f32,
    /// What the moon gives the night, `0..=1` (`WeatherNow::moonlight`).
    pub moonlight: f32,
    /// Toward the sun the moon is lit by, unit (`moon::lighting_sun`).
    pub moon_sun: Vec3,
}

impl ComposeParams {
    /// The deck every judged frame was shot under: the noon sun, clear
    /// weather, no drift, no night.
    pub fn noon(backdrop: bool) -> Self {
        Self {
            cover: CLOUD_COVER,
            dark: 0.0,
            drift: Vec2::ZERO,
            sun: super::rig::to_sun(CAPTURE_DAY_FRAC),
            light: 1.0,
            night: 0.0,
            moon: Vec3::Y,
            fog: SkyFog::CLEAR,
            fel: 0.0,
            backdrop,
            moon_lit: 1.0,
            moonlight: 1.0,
            moon_sun: super::rig::to_sun(CAPTURE_DAY_FRAC),
        }
    }

    /// This frame's deck, off the weather.
    pub fn from_weather(w: &super::weather::WeatherNow) -> Self {
        let fel = (w.fel * 16.0).round() / 16.0;
        Self {
            // Over the Verdigris the deck closes in, heavy and low.
            cover: cover_for(w.cloud, fel),
            dark: w.dark.max(FEL_DECK_DARK * fel),
            drift: -w.drift / CLOUD_SCALE_M,
            sun: w.sun,
            light: w.sun_lux,
            night: w.night,
            moon: w.moon,
            // The Verdigris' green haze lies in the ground fog's layer.
            fog: SkyFog::new(w.fog_part() + FEL_FOG_SIGMA * fel, w.rain_part())
                .with_dust(w.dust_part()),
            fel,
            backdrop: BAKE_BACKDROP,
            moon_lit: super::moon::lit_fraction(w.moon_phase),
            moonlight: w.moonlight,
            moon_sun: w.moon_sun,
        }
    }
}

/// How much of the sky the Verdigris' own deck covers at its heart: a storm
/// that does not clear, so the blue above it is mostly gone. **(knob)**
pub const FEL_DECK_COVER: f32 = 0.88;
/// How heavy that deck is at its heart (`ComposeParams::dark`). **(knob)**
pub const FEL_DECK_DARK: f32 = 0.55;
/// What the Verdigris adds to the fog's extinction at its heart, per metre:
/// a green haze that takes half the light in ~170 m. **(knob)**
pub const FEL_FOG_SIGMA: f32 = 0.004;
/// The Verdigris' cloud tops and bases, as multipliers on the deck's own:
/// lit from below by green fire, dark green in their bellies. **(knob)**
pub const FEL_CLOUD_TOP: [f32; 3] = [0.40, 0.80, 0.32];
pub const FEL_CLOUD_BASE: [f32; 3] = [0.16, 0.32, 0.12];
/// Its fog by day, as a share of the horizon's luminance, and its floor by
/// night, linear. **(knob)**
pub const FEL_FOG: [f32; 3] = [0.10, 0.22, 0.08];
pub const FEL_FOG_NIGHT: [f32; 3] = [0.004, 0.014, 0.004];

/// The deck's coverage for the weather's cloud over ground `fel` deep in the
/// Verdigris: the weather's own ([`deck_cover`]), or the Verdigris' storm,
/// whichever is heavier.
pub fn cover_for(cloud: f32, fel: f32) -> f32 {
    deck_cover(cloud).max(FEL_DECK_COVER * fel)
}

/// The Verdigris' fog colour under `light` (`rig::sun_lux`), linear: green by
/// day at the horizon's own brightness, a faint green floor by night.
pub fn fel_fog_rgb(light: f32) -> [f32; 3] {
    let lum = super::fill::luminance(backdrop_at(Vec3::X));
    core::array::from_fn(|c| FEL_FOG[c] * lum * light + FEL_FOG_NIGHT[c] * (1.0 - light))
}

/// [`fog_rgb_dust`] greened by the Verdigris `fel` deep ([`fel_fog_rgb`]):
/// the ground's flat fog (`rig::day_night`), the deck's fog band, the sky's
/// fog layer and the shafts all take this one, so the horizon seam holds
/// in the green too.
pub fn fog_rgb_fel(light: f32, dark: f32, sigma: f32, dust: f32, fel: f32) -> [f32; 3] {
    let fog = fog_rgb_dust(light, dark, sigma, dust);
    let green = fel_fog_rgb(light);
    core::array::from_fn(|c| fog[c] + (green[c] - fog[c]) * fel)
}

/// How deep the ground fog lies, metres: a valley fog, so overhead the sky
/// still shows through it faintly while the horizon is gone.
pub const FOG_LAYER_M: f32 = 60.0;
/// How deep the rain's haze reads, metres: the rain falls from the cloud
/// base, but past this the deck above it still shows its shapes.
pub const RAIN_LAYER_M: f32 = 150.0;
/// How deep the dust lies, metres: a wind lifts sand a few hundred metres,
/// so a dusty sky is pale overhead and gone at the horizon.
pub const DUST_LAYER_M: f32 = 300.0;

/// The weather's fog over the sky, as optical depths: straight up through
/// each layer, and level across the farthest land the eye can see
/// (`rig::FAR_M`). A sky ray `y` above the horizon crosses `up / y` of a
/// layer, never more than the level reach — so the sky at the horizon is
/// fogged exactly as much as the island's far edge below it, and the seam
/// the old hand-set band left there is closed by construction.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkyFog {
    /// `σ × depth` of the ground fog and of the rain haze.
    pub up_fog: f32,
    pub up_rain: f32,
    /// `σ × rig::FAR_M` of each.
    pub far_fog: f32,
    pub far_rain: f32,
    /// The dust haze's (`WeatherNow::dust_part`), through [`DUST_LAYER_M`]
    /// and across the island.
    pub up_dust: f32,
    pub far_dust: f32,
}

impl SkyFog {
    pub const CLEAR: Self = Self {
        up_fog: 0.0,
        up_rain: 0.0,
        far_fog: 0.0,
        far_rain: 0.0,
        up_dust: 0.0,
        far_dust: 0.0,
    };

    /// The sky's fog for extinctions per metre `fog` and `rain`
    /// (`WeatherNow::fog_part`, `rain_part`).
    pub fn new(fog: f32, rain: f32) -> Self {
        let far = super::rig::FAR_M;
        Self {
            up_fog: fog * FOG_LAYER_M,
            up_rain: rain * RAIN_LAYER_M,
            far_fog: fog * far,
            far_rain: rain * far,
            up_dust: 0.0,
            far_dust: 0.0,
        }
    }

    /// This fog with a dust haze of extinction `dust` per metre in it.
    pub fn with_dust(self, dust: f32) -> Self {
        Self {
            up_dust: dust * DUST_LAYER_M,
            far_dust: dust * super::rig::FAR_M,
            ..self
        }
    }

    /// The fog and the rain as the shaders take them.
    pub fn lanes(&self) -> Vec4 {
        Vec4::new(self.up_fog, self.up_rain, self.far_fog, self.far_rain)
    }

    /// The dust as the shaders take it: x straight up, y across the island.
    pub fn dust_lanes(&self) -> Vec4 {
        Vec4::new(self.up_dust, self.far_dust, 0.0, 0.0)
    }

    /// How much of a sky ray `y` above the horizon the fog takes, `0..=1`.
    /// `deck.wgsl`'s `deck_haze` is this, line for line.
    pub fn band(&self, y: f32) -> f32 {
        let s = (y + 0.02).max(1e-3);
        let tau = (self.up_fog / s).min(self.far_fog)
            + (self.up_rain / s).min(self.far_rain)
            + (self.up_dust / s).min(self.far_dust);
        1.0 - (-tau).exp()
    }

    /// The whole extinction per metre — what the ground's fog is greyed and
    /// tinted by ([`fog_rgb_dust`], `rig::day_night`'s [`fog_color_dust`]),
    /// so the sky's band is the same colour.
    pub fn sigma(&self) -> f32 {
        (self.far_fog + self.far_rain + self.far_dust) / super::rig::FAR_M
    }

    /// The dust's part of [`Self::sigma`], per metre — what the ground's
    /// fog is tinted by ([`fog_rgb_dust`]).
    pub fn dust(&self) -> f32 {
        self.far_dust / super::rig::FAR_M
    }
}

/// The atmosphere's hue on the cube, undone, at `y` above the horizon.
///
/// `render_sky` composites the cube as `inscattering + T·cube`, with `T`
/// the whole column of air to space — warm even at the zenith, since this
/// air is 1.6× Earth's over a 100 km shell, and deep red at the deck's
/// horizon. So a grey overcast arrived tan and a storm at noon sepia. The
/// deck is 1.4 km up, under little of that column. This takes the hue of
/// `T` out of a cloud and leaves its dimming: distant cloud still goes dark
/// toward the horizon, which is the aerial perspective the cube is there to
/// get, and not orange. Wherever the atmosphere draws — not under WebGL2,
/// which has none.
///
/// **Per channel only where the device blends per channel.** `render_sky`
/// multiplies by `T` channel by channel through dual-source blending, and
/// by `T`'s MEAN on a device without it (Bevy's own fallback, and the case
/// for some browsers' WebGPU). Lifted against a grey multiply, a deck keeps
/// the blue it was given to cancel the red and every cloud comes out
/// periwinkle — measured 26 levels bluer than the desktop's in a SwiftShader
/// browser. There this only evens the brightness: `grey / mean(T)`, the same
/// in all three channels, so a cloud lands as bright as on the desktop and
/// as grey. [`super::quality::GpuCaps::dual_source_blending`] says which.
pub fn deck_hue(y: f32) -> [f32; 3] {
    deck_hue_for(y, super::quality::gpu_caps().dual_source_blending)
}

/// [`deck_hue`] for a composite through `T` per channel (`per_channel`) or
/// through its mean.
pub fn deck_hue_for(y: f32, per_channel: bool) -> [f32; 3] {
    type Lift = ([f32; 3], f32);
    static LUT: std::sync::OnceLock<Box<[Lift]>> = std::sync::OnceLock::new();
    let lut = LUT.get_or_init(|| {
        let tau = zenith_depth(&super::rig::island_medium());
        (0..HUE_STEPS)
            .map(|i| {
                let m = airmass(i as f32 / (HUE_STEPS - 1) as f32);
                let t: [f32; 3] = core::array::from_fn(|c| (-tau[c] * m).exp().max(1e-6));
                // The grey `T` would be at its own luminance, or as bright
                // a grey as the weakest channel can be lifted to.
                let least = t[0].min(t[1]).min(t[2]);
                let grey = super::fill::luminance(t).min(HUE_MAX * least);
                let mean = (t[0] + t[1] + t[2]) / 3.0;
                (core::array::from_fn(|c| grey / t[c]), grey / mean)
            })
            .collect()
    });
    let x = y.clamp(0.0, 1.0) * (HUE_STEPS - 1) as f32;
    let i = (x as usize).min(HUE_STEPS - 2);
    let f = x - i as f32;
    let (a, b) = (lut[i], lut[i + 1]);
    if per_channel {
        core::array::from_fn(|c| a.0[c] + (b.0[c] - a.0[c]) * f)
    } else {
        [a.1 + (b.1 - a.1) * f; 3]
    }
}

/// Air masses along a ray `y` above the horizon, over straight up (Kasten
/// & Young 1989): 1 at the zenith, ~38 at the horizon.
fn airmass(y: f32) -> f32 {
    let y = y.clamp(0.0, 1.0);
    let deg = y.asin().to_degrees();
    1.0 / (y + 0.505_72 * (deg + 6.079_95).powf(-1.636_4))
}

/// What reaches the ground of a sun `y` above the horizon through the
/// island's air, per channel: the transmittance `render_sky`'s LUT hands
/// every sunlit surface and Bevy's volumetric fog (`shafts.rs`), on the same
/// air mass [`deck_hue_for`] undoes.
pub fn sun_transmittance(y: f32) -> [f32; 3] {
    let tau = column_depth();
    let m = airmass(y);
    core::array::from_fn(|c| (-tau[c] * m).exp())
}

/// [`zenith_depth`] of the island's air, worked out once: what the per-pixel
/// deck (`cloud.wgsl`) undoes the atmosphere's hue with, as [`deck_hue`]'s
/// table does here.
pub fn column_depth() -> [f32; 3] {
    static TAU: std::sync::OnceLock<[f32; 3]> = std::sync::OnceLock::new();
    *TAU.get_or_init(|| zenith_depth(&super::rig::island_medium()))
}

/// What one deck unit is drawn at, cd/m²: [`CLOUD_NITS`], and four times
/// that at a lightning flash's peak. The rig's `Skybox` brightness is this
/// times [`DECK_GAIN`]; the per-pixel decks draw at this.
pub fn deck_nits(flash: f32) -> f32 {
    CLOUD_NITS * (1.0 + 3.0 * flash)
}

/// The medium's optical depth from the ground straight up, per channel —
/// the zenith of `render_sky`'s transmittance LUT. A term's falloff runs
/// over the shell's `p` (1 at the ground, 0 at the top), so its column is
/// its density's mean over `p` times the shell's depth.
fn zenith_depth(medium: &ScatteringMedium) -> [f32; 3] {
    // `Atmosphere::earthlike`'s shell: 6 360 km to 6 460 km.
    const SHELL_M: f32 = 100_000.0;
    let mut tau = Vec3::ZERO;
    for term in &medium.terms {
        let mean = match term.falloff {
            Falloff::Linear => 0.5,
            Falloff::Exponential { scale } => scale,
            Falloff::Tent { width, .. } => width * 0.5,
            Falloff::Curve(ref curve) => {
                (0..64)
                    .map(|i| curve.sample((i as f32 + 0.5) / 64.0).unwrap_or(0.0))
                    .sum::<f32>()
                    / 64.0
            }
        };
        tau += (term.absorption + term.scattering) * mean * SHELL_M;
    }
    tau.to_array()
}

/// The deck's coverage for the weather's cloud: clear weather (350‰) is the
/// cover every judged frame was shot at, a storm (1000‰) is all of it.
pub fn deck_cover(cloud: f32) -> f32 {
    if cloud <= 0.35 {
        CLOUD_COVER * cloud / 0.35
    } else {
        CLOUD_COVER + (1.0 - CLOUD_COVER) * ((cloud - 0.35) / 0.65).min(1.0)
    }
}

/// What a compose lights the deck with, worked out once from its params.
/// Shared with the browser's per-pixel sky (`deck.rs`), so the two cannot
/// light one deck two ways.
pub struct DeckLight {
    /// Toward the sun, horizontal, unit.
    pub sun_h: Vec2,
    /// The light march's step toward the sun, noise units.
    pub toward: Vec2,
    /// How strongly a low sun warms the horizon near it, `0..=1`.
    pub glow: f32,
    /// A lit top and a grey base, linear, deck units.
    pub top: [f32; 3],
    pub base: [f32; 3],
    /// Moonlit forward scatter at the moon, deck units.
    pub scatter: [f32; 3],
    /// What a texel is scaled by before it is stored.
    pub gain: f32,
    /// The fog band's colour.
    pub fog_rgb: [f32; 3],
    /// The field value a cloud starts at.
    pub thresh: f32,
}

impl DeckLight {
    pub fn new(p: &ComposeParams) -> Self {
        let sun_h = Vec2::new(p.sun.x, p.sun.z).normalize_or_zero();
        // A low sun warms what it lights; one under the horizon lights nothing.
        let dusk = if p.sun.y > -0.1 {
            ((0.25 - p.sun.y) / 0.25).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let warm = [1.0, 1.0 - 0.35 * dusk, 1.0 - 0.6 * dusk];
        let cloud_light = p
            .light
            .max(NIGHT_CLOUD_LIGHT * p.night * super::rig::night_light(p.moonlight));
        // The moon takes over from the sun as the night deepens.
        let tint: [f32; 3] = core::array::from_fn(|c| warm[c] + (MOONLIT[c] - warm[c]) * p.night);
        // The Verdigris greens the deck: lit tops, dark bellies.
        let top_k: [f32; 3] = core::array::from_fn(|c| 1.0 + (FEL_CLOUD_TOP[c] - 1.0) * p.fel);
        let base_k: [f32; 3] = core::array::from_fn(|c| 1.0 + (FEL_CLOUD_BASE[c] - 1.0) * p.fel);
        Self {
            sun_h,
            toward: sun_h * LIT_STEP,
            glow: dusk * ((p.sun.y + 0.1) / 0.1).clamp(0.0, 1.0),
            top: core::array::from_fn(|c| {
                CLOUD_TOP[c] * (1.0 - 0.6 * p.dark) * tint[c] * cloud_light * top_k[c]
            }),
            base: core::array::from_fn(|c| {
                CLOUD_BASE[c] * (1.0 - 0.7 * p.dark) * tint[c] * cloud_light * base_k[c]
            }),
            scatter: core::array::from_fn(|c| {
                MOON_SCATTER * MOONLIT[c] * p.night * p.moonlight * (1.0 - 0.7 * p.dark)
            }),
            gain: if p.backdrop { 1.0 } else { 1.0 / DECK_GAIN },
            fog_rgb: fog_rgb_fel(p.light, p.dark, p.fog.sigma(), p.fog.dust(), p.fel),
            thresh: 1.0 - p.cover,
        }
    }
}

/// Compose texels `range` (flat, face-major indices) of the cube into `out`,
/// the whole cube's RGBA8.
pub fn compose_range(
    field: &CloudField,
    geo: &TexelGeo,
    p: &ComposeParams,
    range: std::ops::Range<usize>,
    out: &mut [u8],
) {
    let lut = srgb_lut();
    let DeckLight {
        sun_h,
        toward,
        glow,
        top,
        base,
        scatter,
        gain,
        fog_rgb,
        thresh,
    } = DeckLight::new(p);
    for i in range {
        let d = geo.dir[i];
        // The sky behind the cloud: nothing natively (the atmosphere paints
        // it), a graded sky in a browser — and a moon on both, which the
        // atmosphere does not draw.
        let mut sky = [0.0f32; 3];
        if p.backdrop {
            let b = geo.backdrop[i];
            let lum = super::fill::luminance(b);
            for c in 0..3 {
                sky[c] = (b[c] + (lum - b[c]) * 0.7 * p.dark) * (1.0 - 0.4 * p.dark) * p.light
                    + NIGHT_SKY[c] * p.night;
            }
            if glow > 0.0 && d.y > -0.1 {
                let facing = Vec2::new(d.x, d.z).normalize_or_zero().dot(sun_h).max(0.0);
                let low = (1.0 - d.y.max(0.0) / 0.4).max(0.0);
                let g = glow * facing * facing * facing * low * low * (1.0 - 0.7 * p.dark);
                for c in 0..3 {
                    sky[c] += DUSK_GLOW[c] * g;
                }
            }
        }
        if p.night > 0.0 && d.y > 0.0 {
            let cm = d.dot(p.moon);
            if cm > HALO_COS {
                let h = (cm - HALO_COS) / (1.0 - HALO_COS);
                let disk = ((cm - MOON_COS_OUT) / (MOON_COS_IN - MOON_COS_OUT)).clamp(0.0, 1.0);
                // The sea reflects a crescent as a dimmer blob, not as a
                // crescent: a reflection through waves wants nothing sharper.
                // Its light while it is up, so a set moon leaves none.
                for c in 0..3 {
                    sky[c] += (MOON_RGB[c] * disk + HALO_RGB[c] * h * h) * p.moonlight * p.night;
                }
            }
        }

        // The cloud over it.
        let fade = geo.fade[i];
        let mut cov = 0.0;
        let mut cloud = [0.0f32; 3];
        if fade > 0.0 {
            let q = geo.plane[i] + p.drift;
            let f = field.sample(q.x, q.y);
            let c0 = ((f - thresh) / EDGE).clamp(0.0, 1.0);
            if c0 > 0.0 {
                cov = c0 * fade;
                // Lit top vs grey base: a texel whose sunward neighbour is
                // thinner is on a lit face — a light march in one sample.
                let f_sun = field.sample(q.x + toward.x, q.y + toward.y);
                let lit = ((f - f_sun) * 6.0 + 0.5).clamp(0.0, 1.0);
                // Overhead the eye sees a base: grey, darker where the cloud
                // is thick, brighter at a thin rim. Toward the horizon it
                // sees the cloud's side, lit like a top.
                let thick = ((f - thresh) / (3.0 * EDGE)).clamp(0.0, 1.0);
                let side = ((SIDE_VIEW_Y - d.y) / (SIDE_VIEW_Y - DECK_CUTOFF)).clamp(0.0, 1.0);
                let under: [f32; 3] = core::array::from_fn(|c| {
                    base[c] * (1.0 - CORE_SHADE * thick)
                        + (top[c] - base[c]) * RIM_GLOW * (1.0 - c0)
                });
                let w = (lit * (1.0 - 0.5 * thick)).max(side * side * (3.0 - 2.0 * side));
                cloud = core::array::from_fn(|c| under[c] + (top[c] - under[c]) * w);
                // Moonlight through it, strongest at a thin edge.
                let s = (d.dot(p.moon) - MOON_SCATTER_COS) / (1.0 - MOON_SCATTER_COS);
                if s > 0.0 {
                    let k = s * s * (1.0 - 0.6 * thick);
                    for c in 0..3 {
                        cloud[c] += scatter[c] * k;
                    }
                }
                if !p.backdrop {
                    let hue = deck_hue(d.y);
                    for c in 0..3 {
                        cloud[c] *= hue[c];
                    }
                }
            }
        }
        let mut rgb: [f32; 3] =
            core::array::from_fn(|c| (cloud[c] * cov + sky[c] * (1.0 - cov)) * gain);

        // Fog lies between the eye and everything: as much of the sky as
        // the weather's air takes along this ray, the colour the ground's
        // fog fades to, so the seam is one colour.
        let band = p.fog.band(d.y);
        if band > 0.0 {
            for c in 0..3 {
                rgb[c] += (fog_rgb[c] * gain - rgb[c]) * band;
            }
        }
        // A desktop texel over range keeps its hue and gives up brightness:
        // clipped a channel at a time, a lifted blue would clip first and
        // the cloud would come out yellow — the tint `deck_hue` took out.
        if !p.backdrop {
            let most = rgb[0].max(rgb[1]).max(rgb[2]);
            if most > 1.0 {
                for v in rgb.iter_mut() {
                    *v /= most;
                }
            }
        }

        let o = i * 4;
        if p.backdrop || cov > 0.0 || rgb[0] + rgb[1] + rgb[2] > 0.0 {
            out[o] = enc(lut, rgb[0]);
            out[o + 1] = enc(lut, rgb[1]);
            out[o + 2] = enc(lut, rgb[2]);
            out[o + 3] = 255;
        } else {
            // **Zero, and that is a hard requirement natively**: the skybox
            // pipeline has `blend: None`, so it REPLACES the background, and
            // any non-zero clear texel becomes a second sky added to the
            // atmosphere's own.
            out[o..o + 4].fill(0);
        }
    }
}

/// The colour weather fog fades to, linear, in deck units (and, as the
/// browser's haze always was, as a `DistanceFog` colour): the sky's own
/// horizon, greyed as the fog thickens, dimmed by a heavy sky and the hour,
/// never quite black after dark.
pub fn fog_rgb(light: f32, dark: f32, grey: f32) -> [f32; 3] {
    let h = backdrop_at(Vec3::X);
    let lum = super::fill::luminance(h);
    let dim = light * (1.0 - 0.45 * dark);
    core::array::from_fn(|c| (h[c] + (lum - h[c]) * grey) * dim + NIGHT_FOG[c] * (1.0 - light))
}

/// How grey a fog of extinction `sigma` is, `0..=1`: thin weather keeps
/// the sky's blue, thick fog is neutral.
pub fn fog_grey(sigma: f32) -> f32 {
    (sigma * 400.0).clamp(0.0, 1.0)
}

/// [`fog_rgb`] for a fog of extinction `sigma`.
pub fn fog_color(light: f32, dark: f32, sigma: f32) -> Color {
    let c = fog_rgb(light, dark, fog_grey(sigma));
    Color::linear_rgb(c[0], c[1], c[2])
}

/// The colour sand in the air scatters, linear, at luminance 1: a pale
/// ochre, the reference's beige. Dust takes blue out of what it sends on
/// and leaves the brightness, so the haze tints the fog it is part of and
/// does not light it.
pub const DUST_RGB: [f32; 3] = [1.28, 0.957, 0.6];

/// [`fog_rgb`] for a fog of extinction `sigma` per metre of which `dust`
/// is sand (`WeatherNow::dust_part`): pulled toward [`DUST_RGB`] at its own
/// luminance by dust's share of the air. The share is of everything that
/// fogs the frame — under WebGL2 that includes the island's own air, which
/// is the haze's floor there ([`fog_falloff`]), so the first grain of sand
/// tints a grain's worth and not the whole sky.
pub fn fog_rgb_dust(light: f32, dark: f32, sigma: f32, dust: f32) -> [f32; 3] {
    let rgb = fog_rgb(light, dark, fog_grey(sigma));
    if dust <= 0.0 {
        return rgb;
    }
    let floor = if BAKE_BACKDROP {
        static AIR: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        *AIR.get_or_init(|| {
            super::fill::luminance(ground_air(&super::rig::island_medium()).0.to_array())
        })
    } else {
        0.0
    };
    let share = (dust / (sigma + floor).max(f32::EPSILON)).min(1.0);
    let lum = super::fill::luminance(rgb);
    core::array::from_fn(|c| rgb[c] + (DUST_RGB[c] * lum - rgb[c]) * share)
}

/// [`fog_rgb_dust`] as the `DistanceFog` takes it — what `rig::day_night`
/// colours the ground's fog with, so the sky's band (`deck.rs`) meets it.
pub fn fog_color_dust(light: f32, dark: f32, sigma: f32, dust: f32) -> Color {
    let c = fog_rgb_dust(light, dark, sigma, dust);
    Color::linear_rgb(c[0], c[1], c[2])
}

/// How much of the sun a fog throws forward toward the eye, as Bevy's
/// `DistanceFog::directional_light_color` alpha: droplets scatter mostly
/// forward, so a fog bank with the sun behind it glows. Bevy weighs it by
/// each directional light's own illuminance and its shadow at the fogged
/// point, so it is nothing at night, a sheet toward a lightning bolt, and
/// dark where the trees shade the fog.
pub const FOG_SUN_GLOW: f32 = 0.05;
/// How tight the glow is round the sun (`directional_light_exponent`).
pub const FOG_SUN_EXPONENT: f32 = 10.0;

/// The warm white of sunlight through droplets — wherever the weather's fog
/// is its own `DistanceFog`. Not under WebGL2, where that component is the
/// island's clear air all day (`browser_haze`) and a glow would brighten
/// every hill toward the sun in fine weather.
pub fn fog_glow() -> Color {
    if BAKE_BACKDROP {
        Color::NONE
    } else {
        Color::linear_rgba(1.0, 0.95, 0.85, FOG_SUN_GLOW)
    }
}

/// The weather fog's falloff at extinction `sigma` per metre. On the
/// desktop that is all of it — the atmosphere owns clear-weather haze, and
/// `sigma` is zero then. A browser has no atmosphere, so its island air
/// ([`browser_haze`]'s) is the floor the weather adds to.
pub fn fog_falloff(sigma: f32) -> FogFalloff {
    if BAKE_BACKDROP {
        let (extinction, inscattering) = ground_air(&super::rig::island_medium());
        FogFalloff::Atmospheric {
            extinction: extinction + Vec3::splat(sigma),
            inscattering: inscattering + Vec3::splat(sigma),
        }
    } else {
        FogFalloff::Exponential { density: sigma }
    }
}

/// The water's own colour as a fog, relative to the horizon's brightness:
/// red is gone first and green carries furthest — `water::SCATTER_ALBEDO`'s
/// family, bright enough to read as lit water rather than as night.
pub const UNDERWATER_TINT: [f32; 3] = [0.10, 0.52, 0.45];
/// How much of the surface's own extinction (`water::EXTINCT`) the eye sees
/// through under it. Under 1 on purpose: the reference raised its underwater
/// visibility more than once after players complained they could see nothing.
pub const UNDERWATER_CLARITY: f32 = 0.5;

/// The fog once the eye is under the surface: the water's extinction, per
/// channel, so what is a few metres off goes green and what is twenty is gone.
pub fn underwater_fog(light: f32, dark: f32) -> (Color, FogFalloff) {
    let h = fog_rgb(light, dark, 1.0);
    let c = Color::linear_rgb(
        h[0] * UNDERWATER_TINT[0],
        h[1] * UNDERWATER_TINT[1],
        h[2] * UNDERWATER_TINT[2],
    );
    let e = Vec3::from_array(super::water::EXTINCT) * UNDERWATER_CLARITY;
    (
        c,
        FogFalloff::Atmospheric {
            extinction: e,
            inscattering: e,
        },
    )
}

/// The weather's `DistanceFog` — what the rig inserts once on the desktop
/// (at zero density) and `day_night` rewrites every frame.
pub fn weather_fog(light: f32, dark: f32, sigma: f32) -> DistanceFog {
    DistanceFog {
        color: fog_color(light, dark, sigma),
        falloff: fog_falloff(sigma),
        directional_light_color: fog_glow(),
        directional_light_exponent: FOG_SUN_EXPONENT,
    }
}

fn cube_image(data: Vec<u8>) -> Image {
    let n = (data.len() / (6 * 4)) as f32;
    let n = n.sqrt() as u32;
    let mut image = Image::new(
        Extent3d {
            width: n,
            height: n,
            depth_or_array_layers: 6,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    image
}

/// Build the cloud cubemap for a seed, for this target, at noon in clear
/// weather: clear texels are zero on the desktop and a sky in a browser
/// ([`BAKE_BACKDROP`]).
pub fn cloud_cubemap(seed: u64) -> Image {
    cloud_cubemap_with(seed, BAKE_BACKDROP)
}

/// Build the noon, clear-weather deck for a seed, with or without a sky
/// behind the clouds. Both are reachable natively so `tests/sky.rs` can hold
/// the browser's to the desktop's: identical wherever a cloud is opaque,
/// the backdrop exactly wherever the desktop's texel is zero.
pub fn cloud_cubemap_with(seed: u64, backdrop: bool) -> Image {
    let field = CloudField::new(seed, FIELD_N);
    let geo = TexelGeo::new(SKY_FACE, backdrop);
    let mut data = vec![0u8; geo.len() * 4];
    compose_range(
        &field,
        &geo,
        &ComposeParams::noon(backdrop),
        0..geo.len(),
        &mut data,
    );
    cube_image(data)
}

/// The deck's live state: the field and geometry it composes from, the
/// next cube in progress, and the handle the `Skybox` shows.
///
/// **Native composes on `AsyncComputeTaskPool`, a browser on the frame.** A
/// whole cube is ~25 ms of arithmetic, and the deck drifts, so a new one is
/// wanted every [`COMPOSE_INTERVAL_S`] for as long as the game runs. Spread
/// over the frame at the old native budget of 65,536 texels, that was 3.2 ms
/// of main thread in six of every ~30 frames, measured. A worker takes the
/// whole cube and hands back the bytes, which go to the image as they are
/// rather than cloned. In a browser that pool IS the main thread, so the
/// budgeted pass stays there, at a quarter of that budget (`COMPOSE_BUDGET`):
/// one 25 ms task would be one 25 ms frame.
#[derive(Resource)]
pub struct SkyComposer {
    field: Arc<CloudField>,
    geo: Arc<TexelGeo>,
    #[cfg(target_arch = "wasm32")]
    scratch: Vec<u8>,
    #[cfg(target_arch = "wasm32")]
    cursor: usize,
    #[cfg(target_arch = "wasm32")]
    composing: bool,
    /// The cube being composed off the frame, if one is.
    #[cfg(not(target_arch = "wasm32"))]
    task: Option<Task<Vec<u8>>>,
    params: ComposeParams,
    shown: Option<ComposeParams>,
    handle: Handle<Image>,
    field_image: Handle<Image>,
    next_at: f32,
    /// The field at [`soft_level`]: the deck over the sun's disk.
    soft: SoftField,
}

impl SkyComposer {
    /// The deck's noise, for the star layer's occlusion.
    pub fn field(&self) -> &CloudField {
        &self.field
    }

    /// The cube the composer keeps current — what the sea reflects.
    pub fn cube(&self) -> &Handle<Image> {
        &self.handle
    }

    /// The same noise on the GPU ([`CloudField::image`]), one upload shared
    /// by the stars, the moon and the per-pixel decks.
    pub fn field_image(&self) -> &Handle<Image> {
        &self.field_image
    }

    /// What the deck on screen was composed with — `None` until the first
    /// compose off the weather lands.
    pub fn shown(&self) -> Option<&ComposeParams> {
        self.shown.as_ref()
    }

    /// The field at [`soft_level`] — the deck over the sun, as the rig and
    /// the ground's cloud shadows read it.
    pub fn soft_field(&self) -> &SoftField {
        &self.soft
    }

    /// How much deck stands in front of direction `dir` right now, `0..=1`
    /// — the sun's disk, for the rig. `drift_m` is how far the deck has
    /// drifted downwind (`WeatherNow::drift`). Read off [`SoftField`], as
    /// the ground's cloud shadows read the eye's (`cloud_shadow.wgsl`).
    pub fn cover_at(&self, dir: Vec3, cover: f32, drift_m: Vec2) -> f32 {
        if dir.y <= DECK_CUTOFF {
            return 0.0;
        }
        let t = CLOUD_ALT_M / dir.y;
        let q = (Vec2::new(dir.x * t, dir.z * t) - drift_m) / CLOUD_SCALE_M;
        let fade = ((dir.y - DECK_CUTOFF) / HORIZON_FADE).clamp(0.0, 1.0);
        let f = self.soft.at(q);
        ((f - (1.0 - cover)) / EDGE).clamp(0.0, 1.0) * fade
    }
}

/// Hang the deck on the camera. Runs after the rig has spawned one. The
/// first cube is composed here, whole, at noon in clear weather — the boot
/// pays what the old bake paid — and [`compose`] takes over once the world
/// runs.
pub fn setup(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    world: Res<WorldId>,
    cam: Query<Entity, With<EyeCam>>,
) {
    let Ok(cam) = cam.single() else {
        return;
    };
    let field = CloudField::new(world.seed, FIELD_N);
    let geo = TexelGeo::new(SKY_FACE, BAKE_BACKDROP);
    let params = ComposeParams::noon(BAKE_BACKDROP);
    let mut scratch = vec![0u8; geo.len() * 4];
    compose_range(&field, &geo, &params, 0..geo.len(), &mut scratch);
    #[cfg(target_arch = "wasm32")]
    let handle = images.add(cube_image(scratch.clone()));
    #[cfg(not(target_arch = "wasm32"))]
    let handle = images.add(cube_image(scratch));
    let field_image = images.add(field.image());
    // Only where the deck is not drawn at depth 0 itself (`deck.rs`): the
    // `Skybox` draws after every opaque item and would paint over it.
    if BAKE_BACKDROP {
        commands.entity(cam).insert(Skybox {
            image: handle.clone(),
            brightness: CLOUD_NITS * DECK_GAIN,
            ..default()
        });
    }
    let soft = field.soft(soft_level());
    commands.insert_resource(SkyComposer {
        field: Arc::new(field),
        geo: Arc::new(geo),
        #[cfg(target_arch = "wasm32")]
        scratch,
        #[cfg(target_arch = "wasm32")]
        cursor: 0,
        #[cfg(target_arch = "wasm32")]
        composing: false,
        #[cfg(not(target_arch = "wasm32"))]
        task: None,
        params,
        shown: Some(params),
        handle,
        field_image,
        next_at: 0.0,
        soft,
    });
}

/// Re-compose the deck when the sky has moved on, then re-upload it whole.
/// The params are latched for the whole cube, so it is never half one sky.
///
/// Natively the cube is one task on `AsyncComputeTaskPool`, landed on the
/// first frame that finds it done ([`SkyComposer`] says why).
#[cfg(not(target_arch = "wasm32"))]
pub fn compose(
    time: Res<Time>,
    weather: Res<super::weather::WeatherNow>,
    composer: Option<ResMut<SkyComposer>>,
    mut images: ResMut<Assets<Image>>,
) {
    let Some(mut composer) = composer else {
        return;
    };
    let c = &mut *composer;
    let now = time.elapsed_secs();
    if let Some(task) = c.task.as_mut() {
        let Some(data) = block_on(future::poll_once(task)) else {
            return;
        };
        c.task = None;
        // `RENDER_WORLD` drops the CPU copy after upload, so the asset is
        // replaced whole rather than edited in place.
        let _ = images.insert(&c.handle, cube_image(data));
        c.shown = Some(c.params);
        c.next_at = now + COMPOSE_INTERVAL_S;
        return;
    }
    let want = ComposeParams::from_weather(&weather);
    if now < c.next_at || c.shown == Some(want) {
        return;
    }
    c.params = want;
    let (field, geo) = (c.field.clone(), c.geo.clone());
    c.task = Some(AsyncComputeTaskPool::get().spawn(async move {
        let mut out = vec![0u8; geo.len() * 4];
        compose_range(&field, &geo, &want, 0..geo.len(), &mut out);
        out
    }));
}

/// A browser's compose: a budget of texels a frame into the scratch cube,
/// then one re-upload when it is whole.
#[cfg(target_arch = "wasm32")]
pub fn compose(
    time: Res<Time>,
    weather: Res<super::weather::WeatherNow>,
    composer: Option<ResMut<SkyComposer>>,
    mut images: ResMut<Assets<Image>>,
) {
    let Some(mut composer) = composer else {
        return;
    };
    let c = &mut *composer;
    let now = time.elapsed_secs();
    if !c.composing {
        let want = ComposeParams::from_weather(&weather);
        if now < c.next_at || c.shown == Some(want) {
            return;
        }
        c.params = want;
        c.cursor = 0;
        c.composing = true;
    }
    let total = c.geo.len();
    let end = (c.cursor + COMPOSE_BUDGET).min(total);
    compose_range(&c.field, &c.geo, &c.params, c.cursor..end, &mut c.scratch);
    c.cursor = end;
    if end == total {
        // `RENDER_WORLD` drops the CPU copy after upload, so the asset is
        // replaced whole rather than edited in place.
        let _ = images.insert(&c.handle, cube_image(c.scratch.clone()));
        c.shown = Some(c.params);
        c.composing = false;
        c.next_at = now + COMPOSE_INTERVAL_S;
    }
}
