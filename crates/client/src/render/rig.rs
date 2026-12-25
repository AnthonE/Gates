//! The light rig — **one owner** (`ART.md` rule 5, `CLAUDE.md`'s
//! coupled-lighting law). Sun, sky, ambient, exposure, tone map and aerial
//! perspective are one set: three parallel passes over them worsened defects
//! 60→66 where one sequential owner cut them to 26. Nothing else in this
//! crate creates a light, sets an exposure, or touches a tone mapper.
//!
//! **What is different from the browser rig, and it is the whole reason the
//! sun could move.** `web/src/scene.js` documents, with a measured table, why
//! `SUN_ELEVATION` was stuck at 0.36 rad (20.6°) against `ART.md` §1's
//! 30–40° band: the ground's entire relief was a bump field, a normal
//! perturbed by δ changes `N·L` on flat ground by `cot(elevation)·δ`, and
//! raising the sun to 45° left 0.47% of the frame moving where 12.81% moved
//! at 0.36. Here the relief is the mesh itself and the population standing on
//! it, neither of which is a perturbed normal, so the register is midday.
//!
//! The sky is Bevy's Bruneton atmosphere rather than the hand-fitted gradient
//! dome plus fog seam the browser carried. That retires four coupled knobs
//! (`SKY_HAZE_TOP`, `SKY_CURVE`, `SKY_GAIN`, `FOG_NEAR`/`FOG_FAR`) in favour
//! of one physical model that also supplies `ART.md` §1's "air has depth" for
//! free: the aerial-perspective LUT lightens and desaturates distance toward
//! the sky's own colour, which is exactly what the fog seam was being tuned
//! by hand to fake.

use bevy::anti_alias::smaa::Smaa;
use bevy::camera::Exposure;
use bevy::core_pipeline::tonemapping::Tonemapping;
use bevy::core_pipeline::Skybox;
use bevy::light::{light_consts::lux, EnvironmentMapLight, SunDisk};
use bevy::pbr::DistanceFog;
use bevy::pbr::ScatteringMedium;
// Both follow their one use site off WebGL2 — see the inserts in `setup`.
#[cfg(not(webgl2))]
use bevy::pbr::{Atmosphere, AtmosphereSettings};
// Follows its one use site off WebGL2 — see the insert below for why that
// module must never receive this component.
#[cfg(not(webgl2))]
use bevy::pbr::ScreenSpaceAmbientOcclusion;
use bevy::post_process::bloom::Bloom;
use bevy::prelude::*;
use bevy::render::view::{ColorGrading, Msaa};

use super::{Eye, EYE_HEIGHT};

/// Compass bearing of the sun **at solar noon**, radians (0 = +Z, increasing
/// toward +X — the sim's yaw convention, so this reads the same as every
/// other bearing in the tree). Carried over from the browser rig, which is
/// the one constant of its set that was never in dispute.
///
/// **It is the sweep's ANCHOR since 2026-08-15, not the whole answer.** This
/// used to be the sun's bearing at every hour, and the operator scored that
/// from the player's side: *"the sun donest move"*. [`sun_azimuth`] now sweeps
/// [`RIG_SUN_ARC`] of bearing across the cycle and passes through this value
/// **exactly** at [`CAPTURE_DAY_FRAC`].
///
/// **Anchoring on noon rather than on dawn is the whole reason nothing else
/// in the rig moved.** The capture register is noon ([`DayPin::capture`]),
/// `ART.md` §1's shadow-length band is measured at noon, `sky.rs` bakes its
/// deck at noon, and every frame a visual judge has ever scored was shot
/// there. A sweep anchored anywhere else would have moved all of them for a
/// reason nobody asked for; anchored here it changes only the hours nobody
/// has measured. `crates/client/tests/sun.rs` pins that.
pub const RIG_SUN_AZIMUTH: f32 = 2.35;

/// How much compass bearing the sun sweeps between sunrise and sunset,
/// radians.
///
/// ⚠ **PROPOSED — this number awaits the operator's word.** It is a tunable
/// no doc has spoken, so per `CLAUDE.md` it ships carrying its derivation
/// rather than being quietly picked, and it belongs in `DECISIONS.md` §open
/// ("sun arc v0") the day it is spoken.
///
/// **Derived, not chosen.** [`sun_elevation`] puts the sun on the horizon at
/// dawn, at [`RIG_SUN_ELEVATION`] at noon and back on the horizon at dusk,
/// symmetric about noon. A real sun whose path starts and ends exactly on the
/// horizon and is symmetric about noon is the **equinoctial** one, and at the
/// equinox the sun rises due east and sets due west at *every* latitude — a
/// bearing sweep of exactly π. The same curve's 35° peak fixes the matching
/// latitude at 90° − 35° = 55°, which is the band `ART.md` §1's temperate
/// pine-and-granite island already implies. So the two halves of the sun's
/// path agree about where this island is, which is the property that makes
/// this a derivation and not a preference.
///
/// **What a smaller value would buy, because that is the operator's actual
/// choice.** The v0 argument for a fixed bearing was legibility — `to_sun`'s
/// own doc said a sweep "would drag every shadow through a half-turn a cycle
/// for no legibility gain". π *is* that half-turn, spread over the 31.5 min
/// daylit half: 5.7° of shadow rotation per minute. A smaller arc holds a
/// shadow's direction more nearly constant and crowds sunrise and sunset
/// toward the noon bearing; below ~1.58 rad (91°) they both fall on the same
/// side of the noon bearing's meridian and the sun reads as wobbling rather
/// than crossing the sky.
pub const RIG_SUN_ARC: f32 = std::f32::consts::PI;

/// Sun elevation above the horizon, radians. 0.61 rad = 35°, the middle of
/// `ART.md` §1's measured band: shadows in `generichighview2.jpg` run 1.5–2×
/// the height of what casts them, which is a sun in the 30–40° band. The
/// browser's 0.36 is NOT carried across — see the header.
///
/// **Named for the rig rather than `SUN_ELEVATION`, and the gate is the
/// reason.** `SUN_ELEVATION` is a registered knob (`DECISIONS.md` §open,
/// "lighting v1") pinned to `web/src/scene.js` at 0.36, and
/// `ci/knob_registry.mjs` refuses one name meaning two things — correctly,
/// because for as long as both renderers ship, "the sun's elevation" really
/// is two numbers in this repo. This is not a rename to dodge a gate: the
/// browser's 0.36 stays true of the browser, and when `web/` is retired this
/// takes the plain name and the registry row moves with it.
pub const RIG_SUN_ELEVATION: f32 = 0.61;

/// Field of view, degrees — **VERTICAL**, and the axis matters enough to say
/// twice. `PerspectiveProjection::fov` is documented in `bevy_camera` as "the
/// vertical field of view", and `THREE.PerspectiveCamera`'s first argument is
/// vertical too, so 75 here is the same 75 the browser client shipped and the
/// same one `DECISIONS.md` §open registers under client cosmetics. The two
/// clients frame identically.
///
/// This comment previously called it horizontal. That was wrong about the
/// name and right about the number, and "fix" it the obvious way — converting
/// 75 horizontal to ~46.7 vertical at 16:9 — would have silently narrowed the
/// frame and broken agreement with a registered knob.
pub const FOV_DEG: f32 = 75.0;
/// Far plane, metres: the island's edge length, so a ridge top sees across
/// all of it and a bigger island moves the plane with it.
pub const FAR_M: f32 = sim_core::terrain::ISLAND_SIZE;

/// How much thicker than earthlike this island's air is. PROPOSED — it is a
/// number this path invented, so it registers in `DECISIONS.md` §open the day
/// it is spoken; until then it carries its derivation and its measurement.
///
/// Derivation: 2 km of sightline against an atmosphere modelled for tens of
/// kilometres, so the far third of the frame arrives with almost no haze.
///
/// **Measurement, and it is `ART.md` rule 5 catching a hand in the till.**
/// The first value tried was 6.0 and it was chosen for what it does to the
/// SKY. It works there — sky mean 120 → 135 against the reference's 128 — but
/// the medium extinguishes the sun on its way down as well as scattering it
/// sideways, and the same frame's ground fell from near 84 to 63 with
/// saturation climbing 31% → 40%: midday turned into a hazy sunset. Air
/// density is not a sky knob. It is a member of the coupled set, and 1.6 is
/// what the whole set tolerates.
///
/// **1.2 since 2026-10-13** (operator: *"make our game look more like Rust"*).
/// At 1.6 a frame from any height read as a pale, milky sky over a grey sea;
/// the reference game's air is clear, its sky a deep blue and its sea the
/// blue the sky gives it. Thinner air is also more sun on the ground.
///
/// **0.85 since 2026-10-21** (operator, against the reference's desert: the
/// sky "a bit" bluer, but "a tad gray gives it more grit"): a little under
/// the earthlike medium; 1.0 moved the sky by two levels, the cloud deck's
/// grey holds the rest.
pub const AIR_DENSITY: f32 = 0.85;

/// How many metres of air each metre between the eye and what it sees is
/// hazed as: the atmosphere's `scene_units_to_m`, and the browser haze's
/// coefficients scaled by the same factor (`sky::browser_haze`).
///
/// **This is the haze knob, and [`AIR_DENSITY`] is not.** Density thickens
/// the whole column, so it extinguishes the sun on its way down and darkens
/// the ground (its doc above measured exactly that). This lengthens the
/// sightline and leaves the sun's path alone. Bevy scales the eye's position
/// by the same factor, so a 40 m hill stands in the atmosphere at 400 m and
/// its sky is drawn through slightly thinner air; at these heights against an
/// 8 km Rayleigh scale that is a few percent. Earthlike air over a 4 km island
/// is a few percent of blue per kilometre, and measured against the Rust
/// frames (2026-10-21) our 200 m treelines stayed as green as the near
/// ground where theirs had gone blue-grey. At 4 the treeline barely moved;
/// at 10 blue loses ~4% at 100 m, ~12% at 300 m and ~36% at a kilometre,
/// and the frame's near band and midtones stayed where they were.
pub const HAZE_SCALE: f32 = 10.0;

/// Clear sky added behind the cloud deck, in deck units at full sun: the
/// air's own colour (`sky::air_chroma`) at this luminance, composited by the
/// atmosphere like the clouds are (`cloud.wgsl`).
///
/// **The one sky term that is not physical, and it is deliberate.** The
/// atmosphere lights its sky with the same sun the ground gets, so no
/// exposure, density or tone curve brightens the sky without moving the
/// ground or tinting the sun. Measured against the Rust frames
/// (2026-10-21), their open sky reads about rgb(153, 189, 231) and ours
/// rgb(105, 127, 159), some 2.3× in linear light, with the ground level
/// between the two. At 0.5 the sky band reads 161 against their 157 and
/// open sky rgb(133, 159, 200), with the near band unmoved at 80.
pub const SKY_LIFT: f32 = 0.5;

/// Mie, the aerosol term, as Hillaire's model publishes it and as Bevy 0.16
/// shipped it (`Atmosphere::EARTH`): it mostly scatters. Bevy 0.18's
/// `ScatteringMedium::earthlike` has the two values swapped, an aerosol that
/// absorbs nine times what it scatters, which greys the horizon and veils
/// every far thing in dark air instead of bright.
pub const MIE_SCATTERING: f32 = 3.996e-6;
/// See [`MIE_SCATTERING`].
pub const MIE_ABSORPTION: f32 = 0.444e-6;

/// The island's air: earthlike with its Mie term corrected
/// ([`MIE_SCATTERING`]), thickened by [`AIR_DENSITY`]. One function because
/// two consumers read it — the desktop's atmosphere (`setup`) and the
/// browser's haze and sky colour (`sky::browser_haze`, `sky::air_chroma`) —
/// and a medium written twice is two airs that drift.
pub fn island_medium() -> ScatteringMedium {
    let mut medium = ScatteringMedium::default();
    for term in medium.terms.iter_mut() {
        if matches!(term.phase, bevy::pbr::PhaseFunction::Mie { .. }) {
            term.scattering = Vec3::splat(MIE_SCATTERING);
            term.absorption = Vec3::splat(MIE_ABSORPTION);
        }
    }
    medium.with_density_multiplier(AIR_DENSITY)
}

/// The camera, and the only camera.
#[derive(Component)]
pub struct EyeCam;

/// The cascade split's shape — how the sun's shadow distance is divided, as
/// opposed to how far it reaches or how many pieces it is cut into.
///
/// **Named here because `render/quality.rs` builds the same config at three
/// tiers and these three do not move between them.** The count and the
/// maximum distance are a budget; where the resolution steps is a look, and a
/// tier that re-split it would be changing the picture rather than its cost.
pub const CASCADE_MIN_M: f32 = 0.2;
/// See [`CASCADE_MIN_M`].
pub const CASCADE_FIRST_M: f32 = 12.0;
/// See [`CASCADE_MIN_M`].
pub const CASCADE_OVERLAP: f32 = 0.2;

/// The sun. The one other directional light is [`BoltLight`].
#[derive(Component)]
pub struct Sun;

/// A lightning flash's light, from the side the bolt struck: dark until a
/// flash, shadowless, and stepped by [`day_night`] beside the ambient lift
/// the flash already gave, so a storm lights one side of a hill and not
/// the whole island evenly.
#[derive(Component)]
pub struct BoltLight;

/// A flash's directional share at its peak, lux.
pub const BOLT_LUX: f32 = 6_000.0;

pub fn setup(
    mut commands: Commands,
    mut media: ResMut<Assets<ScatteringMedium>>,
    mut images: ResMut<Assets<Image>>,
) {
    // The hemisphere sky fill (`fill.rs`). Built here rather than in its own
    // setup system because the fill is a member of the coupled set and rule 5
    // means one owner — the same reason the sun, the exposure and the tone
    // mapper are all in this function.
    let fill_map = images.add(super::fill::cubemap(super::fill::FILL_FACE));

    // The atmosphere needs a medium asset; the earthlike default is Rayleigh
    // + Mie + ozone, which is the model `ART.md` §1's "distant hills lighten,
    // desaturate and go blue" describes the output of.
    // …with the air thickened. The earthlike default is fitted to a planet
    // whose sightlines are tens of kilometres; this island is 2 km across, so
    // at the default density the far third of a frame arrives with almost no
    // haze on it and `ART.md` §1's "distant hills lighten, desaturate and go
    // blue" does not happen inside the world we actually draw. The multiplier
    // is the honest knob for it — it thickens the medium rather than painting
    // a fog colour over the result, so the sky and the haze stay the same
    // physical quantity and the horizon seam cannot open (which is the exact
    // seam the browser rig spent 200 lines of comment hand-fitting).
    let medium = media.add(island_medium());
    // Built on every target because the handle is one asset and the
    // alternative is `cfg`-ing a system parameter, which changes the system's
    // arity per target for no gain. Nothing consumes it under WebGL2 — see
    // the atmosphere insert below for why that component cannot be there.
    #[cfg(webgl2)]
    let _ = medium;

    let eye = commands
        .spawn((
            super::WorldEntity,
            EyeCam,
            Camera3d::default(),
            Projection::Perspective(PerspectiveProjection {
                fov: FOV_DEG.to_radians(),
                near: 0.1,
                far: FAR_M,
                ..default()
            }),
            // Sunlit exterior, pulled 0.8 stop off Bevy's `Exposure::SUNLIGHT`
            // (ev100 15). MEASURED, not chosen: the first native capture read
            // p50 61 / p90 111 / sky 97 against the reference median's 91 / 170 /
            // 128 (`ci/native_bar.py`, both sides through one estimator), which is
            // most of a stop of missing image. This is the rig's exposure and
            // nothing else sets one: if a surface is blown, its albedo is wrong
            // (`ART.md` §4).
            // **Grouped, and it has to be.** Bevy implements `Bundle` for tuples
            // up to 16 elements and this camera reached exactly 16; a 17th fails
            // as "`(..., ..., ...)` is not a `Bundle`" pointing at the `spawn`
            // rather than at the component that overflowed it. The tonal three —
            // what the scene is exposed at, the curve it is mapped through, and
            // the grade applied after — are one nested tuple, which is also the
            // grouping `ART.md` rule 5 describes: one owner for the transfer.
            (
                Exposure { ev100: DAY_EV100 },
                // Chosen by measurement in a later slice, not by name (`RENDER.md`
                // §4 R2/R5). TonyMcMapface is Bevy's default and is neutral with a
                // gentle roll-off; what it is NOT is the browser's Khronos PBR
                // Neutral, whose `x - 6.25x²` toe under 0.08 squared the shadows and
                // delivered a face arriving at linear 0.02 as 8/255.
                // ACES Fitted was tried against the Rust frames (2026-10-21)
                // for their bright whites and crushed the frame instead: p10
                // 61 → 28, near band 80 → 49, near saturation 38% → 55%.
                Tonemapping::TonyMcMapface,
                // **The tonal instrument, and it is deliberately at identity.**
                //
                // Until now there was no grading stage of any kind in this client:
                // `rg 'ColorGrading|AutoExposure' crates/client/src` returned nothing,
                // so the frame's transfer was a fixed `ev100` and a tone curve and
                // there was no third thing to turn. That matters because `RENDER.md`
                // §0's own measured gap against the reference set is *exactly* a
                // grading gap — the darks read ~30 luma too bright, the highlights ~15
                // too dim, and chroma-per-luma is ~32% short — and a missing
                // instrument is why `NOW.md` §0fill has been re-deferred pass after
                // pass with the cause already solved.
                //
                // **Identity, not a grade**, and the distinction is the whole reason
                // this is safe to land unlooked-at. Every field below is Bevy's
                // default, so the frame does not move by one level from this line; it
                // exists so the next pass has a knob to turn instead of a slice to
                // build. Choosing the values is the coupled owner's job with the game
                // open — `CLAUDE.md` measured three parallel passes at that making
                // things worse 60→66 and one sequential owner cutting them to 26 —
                // and the numbers go to `DECISIONS.md` §open when they are chosen,
                // never invented here.
                ColorGrading::default(),
            ),
            // **The sky fill, and it is a HEMISPHERE now** (`fill.rs`) — `ART.md`
            // §4 asks for one in those words ("sky half cool blue, earth half
            // warm"), and the line below used to say why we could not have it:
            // Bevy's `AmbientLight` is a uniform term, so the sky-half/earth-half
            // split was "owed to a later slice". This is that slice, and the debt
            // is paid without a custom material — `environment_map.wgsl` samples
            // its diffuse cubemap BY THE WORLD NORMAL, so a cubemap holding
            // `fill_at(n)` is a hemisphere light exactly.
            //
            // The magnitude is unchanged where it can be seen: `fill_at(+Y)` is
            // the same irradiance the uniform term delivered, so open ground
            // facing the sky does not move. What moves is down-facing faces, which
            // now receive the ground's own warm bounce instead of a blue sky they
            // are not looking at — the mechanism behind the visual judge's "the
            // tree base measures flat within ±5% right up to the trunk", which is
            // `ART.md` rule 2's decal edge stated as a number.
            //
            // Indirect-only and occlusion-weighted for free: `pbr_functions.wgsl`
            // accumulates `environment_light.diffuse * diffuse_occlusion`, and the
            // SSAO below is folded into `diffuse_occlusion` by `min()`. That is
            // §4's occlusion law — both halves of it — without a line of WGSL.
            EnvironmentMapLight {
                diffuse_map: fill_map.clone(),
                // The same map. A hemisphere IS the low-frequency environment a
                // rough surface reflects, and every ground material here is
                // 0.92 perceptual roughness, so the specular lookup wants exactly
                // this and nothing sharper. One mip, so `smallest_specular_mip_
                // level = mip_level_count - 1 = 0` and the roughness-to-mip term
                // resolves to level 0 rather than reading past the end.
                specular_map: fill_map,
                intensity: super::fill::peak_lux(),
                rotation: Quat::IDENTITY,
                affects_lightmapped_mesh_diffuse: false,
            },
            // What is LEFT of the uniform term: the night floor, and nothing else.
            // `day_night` drives this to zero across dawn as the hemisphere above
            // takes over, so the two never both carry the day — which would double
            // the fill. At night it is the whole fill, unchanged from what this
            // shipped: `NIGHT_AMBIENT_LUX` at the sky's own chroma.
            //
            // Zero at noon is not a hole in `ART.md` rule 3's "no pure black":
            // the hemisphere's earth half is a much better floor than a uniform
            // term ever was, because it is nonzero in every direction and warm
            // where the ground is.
            AmbientLight {
                color: Color::srgb(
                    NIGHT_AMBIENT_SRGB[0],
                    NIGHT_AMBIENT_SRGB[1],
                    NIGHT_AMBIENT_SRGB[2],
                ),
                brightness: 0.0,
                affects_lightmapped_meshes: false,
            },
            // ── The three post terms, and they belong to this owner too ──────
            //
            // MSAA OFF is not a preference: `bevy_pbr`'s SSAO node checks it and
            // warns that "SSAO is being used which requires Msaa::Off". Off costs
            // nothing here because SMAA below is a post-process resolve, not a
            // sample-count one.
            Msaa::Off,
            // SMAA rather than FXAA (blurrier) or TAA (needs motion vectors and a
            // temporal history a fresh-process capture does not have). Nothing in
            // this client had ANY anti-aliasing before: every pine edge, every
            // grass blade and every granite facet was a hard stair.
            Smaa::default(),
            // Bloom, and its first job is the sun. `SunDisk`'s own doc says it:
            // "In order to cause the sun to 'glow' and light up the surrounding
            // sky, enable bloom in your post-processing pipeline." The disk has
            // been rendering all along — a 9 mrad white dot with nothing around
            // it. NATURAL is the energy-conserving preset with no threshold, so
            // it scatters what is genuinely bright instead of hunting for pixels
            // over a cutoff.
            Bloom::NATURAL,
            Transform::from_xyz(0.0, EYE_HEIGHT, 0.0),
        ))
        // The HUD and the in-world screens draw on this camera. Said
        // explicitly, because the loading overlay brings its own camera at a
        // higher order and Bevy's fallback picks the highest one.
        .insert(IsDefaultUiCamera)
        .id();

    // ⚠ **Ambient occlusion is inserted, not bundled, and on WebGL2 it is not
    // inserted at all.** It was an element of the tuple above until
    // 2026-09-11, which made it unconditional — and in a browser that is a
    // PANIC on the first frame rather than a feature that degrades.
    //
    // The chain, measured in a real browser: `ScreenSpaceAmbientOcclusion`
    // carries `#[require(DepthPrepass, NormalPrepass)]`, those build a
    // mesh-view layout wanting one storage buffer in the fragment stage, and
    // `downlevel_webgl2_defaults()` allows **zero**. Bevy's SSAO plugin
    // already declines to load on this backend and logs so; the `#[require]`
    // fires regardless, so the cost is paid and then the layout kills the
    // module. `quality::effective` refuses the row on that target for the
    // same reason — this is the other half, because the rig spawns the
    // DEFAULT settings rather than the player's and would insert it before
    // `apply` ever runs.
    // ⚠ **The atmosphere is the second component WebGL2 cannot receive**, and
    // it is the one with a visible cost rather than a quiet one.
    //
    // Same mechanism as the AO below — `mesh_view_layout_atmosphere` wants one
    // storage buffer in the fragment stage and the limit is zero — and the
    // same misleading politeness: `AtmospherePlugin` DECLINES to load on this
    // backend ("GPU lacks support for compute shaders") and says so in the
    // log, so it reads as handled. It is not: the component still shapes the
    // mesh-view layout, so leaving it on the camera kills the module while the
    // log says the feature is merely off.
    //
    // **What a browser loses by this is real and is not a bug to fix here.**
    // `Atmosphere::earthlike` is what reddens the sun on its way down and what
    // `ART.md` §1's "distant hills lighten, desaturate and go blue" describes
    // the output of. Without it the sky is `fill.rs`'s hemisphere and the
    // haze is gone, so a WebGL2 frame is flatter than a desktop one on
    // purpose. The WebGPU module has compute and takes the desktop's path:
    // it is a second module rather than a switch, because every WebGL
    // workaround in the engine is spelled `not(feature = "webgpu")` and
    // enabling it disables all of them with no runtime fallback (`build.rs`).
    #[cfg(not(webgl2))]
    commands.entity(eye).insert((
        Atmosphere::earthlike(medium),
        AtmosphereSettings {
            // The island is 2 km across, not 32 km. Fitting the aerial-view
            // LUT to the world we actually draw is what puts its slices where
            // the geometry is instead of spending all 32 of them on the first
            // 6% of the frustum. In atmosphere metres, so it scales with
            // the sightline.
            aerial_view_lut_max_distance: FAR_M * HAZE_SCALE,
            scene_units_to_m: HAZE_SCALE,
            ..default()
        },
    ));

    // Where the device has room for it ([`super::quality::GpuCaps`]): a
    // device that cannot bind the prepasses gets no component, because the
    // `#[require]` would add them whether the plugin ran or not.
    #[cfg(not(webgl2))]
    if let Some(quality_level) = super::quality::tier(crate::config::Quality::default()).ssao {
        commands.entity(eye).insert(
            // **AO is how the fill's cost gets paid back.** Raising the ambient to
            // reach `ART.md` rule 3's 0.30 floor lifted the whole frame including
            // the darks — p10 went 41.9 → 64.9 against a reference of 41.0. That
            // is the documented failure mode of a global fill, and §4 of the art
            // bible states the fix in one line: raise the fill and put the
            // darkness back where it belongs. AO removes ambient only where
            // geometry occludes, which is under every boulder, inside every
            // canopy, and in the crease where a prop meets the ground.
            //
            // Medium, not the `High` default: this renders on a CPU rasterizer in
            // the gate and High is 18 samples per pixel.
            // …and Medium is now `Quality::High`'s row rather than a literal
            // here. `rig::setup` spawns the DEFAULT tier, so a fresh boot draws
            // exactly what it drew before tiers existed and `quality::apply`
            // writes nothing until a player moves the knob.
            //
            // **The DEFAULT tier, not the player's** — a bundle is static
            // and the LOW rung carries no such component at all, so a rig
            // that tried to spawn the current tier could express two of the
            // three rungs and not the third. `quality::apply` reconciles on
            // the frame this camera appears (it watches `Added<EyeCam>` for
            // exactly this), so a persisted LOW is corrected before the first
            // frame is drawn rather than being a bundle shape.
            ScreenSpaceAmbientOcclusion {
                quality_level,
                ..default()
            },
        );
    }
    // **No depth prepass in a browser either, and it was tried** (2026-09-12).
    // On the desktop `ScreenSpaceAmbientOcclusion` is `#[require(DepthPrepass,
    // NormalPrepass)]`, so the depth the forward decals read arrives with the
    // AO (`decal.rs`'s header; `tests/decal.rs` holds `rig.rs` to it). With
    // the AO gone on wasm32 the decal shader failed to compile, and
    // `DepthPrepass` alone — a texture binding, which WebGL2 has — was
    // inserted here to put the depth back. It did: the shader compiled, and
    // the PIPELINE was then refused, because `ForwardDecalMaterialExt`'s
    // uniform is 4 bytes and WebGL2 wants 16 — a fatal wgpu error on the
    // first mark, where the compile failure had been a logged line. So the
    // prepass stays off and the mark pool is empty on this target
    // (`decal::setup`); the depth would feed nothing a browser draws.
    // What WebGL2 gains instead of the atmosphere: a haze made of the same
    // air, and the only haze on that target (`sky::browser_haze`). `day_night`
    // dims it with the deck.
    #[cfg(webgl2)]
    commands.entity(eye).insert(super::sky::browser_haze(1.0));
    // The desktop's weather fog, inserted ONCE at zero density rather than
    // added when it first rains: `DistanceFog` is a shader variant, and
    // adding or removing it re-specializes every pipeline mid-frame.
    // `day_night` owns its fields from here (weather v0).
    #[cfg(not(webgl2))]
    commands
        .entity(eye)
        .insert(super::sky::weather_fog(1.0, 0.0, 0.0));
    // The fog's sunlit share, drawn per pixel where the tier asks for shafts
    // (`shafts.rs`). Spawned once and idle; `day_night` owns it from here.
    #[cfg(not(webgl2))]
    commands.spawn((super::WorldEntity, super::shafts::idle_volume()));

    commands.spawn((
        super::WorldEntity,
        Sun,
        // The world's layer and your own body's, which casts here and is
        // drawn by no camera (`own_shadow.rs`).
        super::own_shadow::sun_layers(),
        DirectionalLight {
            // White. The atmosphere reddens it on its way down now, which is
            // what the browser's hand-picked 0xfff4e2 was standing in for.
            color: Color::WHITE,
            illuminance: lux::DIRECT_SUNLIGHT,
            shadows_enabled: true,
            ..default()
        },
        // Four cascades to 200 m on the desktop — the near ring is 5×5
        // chunks of 64 m, so 160 m from the player to its corner and shadows
        // past the ring have nothing standing in them. **Both numbers are a
        // settings row now**, and the shape of the split ([`CASCADE_MIN_M`]
        // and its two neighbours) is what a player may not move.
        //
        // `default_gfx`, not a preset by name: it is already resolved for
        // this target, and a browser gets ONE cascade because that is all
        // `bevy_pbr` supports there (`quality::max_cascades`). The config
        // this spawn writes is the one the frame draws with until
        // `quality::apply` first runs.
        super::quality::components(super::quality::default_gfx()).cascades(),
        // The disk in the sky. It renders by default through the atmosphere
        // (`SunDisk::EARTH` is what an absent component resolves to), and it
        // is stated explicitly here for two reasons: it is a member of the
        // coupled set and so belongs in this file where the owner can see it,
        // and the intensity is a knob the reference frames have an opinion
        // about. 1.6 rather than the physical 1.0 — the references are
        // photographs with a real camera's flare and glare, and the disk is
        // what bloom has to work on.
        SunDisk {
            intensity: sun_disk_intensity(lux::DIRECT_SUNLIGHT, DAY_EV100),
            ..SunDisk::EARTH
        },
        Transform::from_rotation(sun_rotation()),
    ));
    commands.spawn((
        super::WorldEntity,
        BoltLight,
        DirectionalLight {
            color: Color::srgb(0.82, 0.86, 1.0),
            illuminance: 0.0,
            shadows_enabled: false,
            ..default()
        },
        Transform::default(),
    ));
}

/// The sun's rotation: a light pointing along the direction sunlight travels.
/// The spawn pose — noon; `day_night` rewrites it every frame from the
/// server's clock, so this is only what a frame with no snapshot yet shows.
///
/// [`CAPTURE_DAY_FRAC`] rather than a bare elevation since the sweep landed:
/// noon is now two numbers (a height *and* a bearing) and naming the hour is
/// the only spelling that cannot pair one with the other's.
fn sun_rotation() -> Quat {
    sun_rotation_at(CAPTURE_DAY_FRAC)
}

/// **Where the sun is** — the unit vector from the world origin toward it, at
/// a point in the day/night cycle.
///
/// **It takes the HOUR, not an elevation, and that is the single-owner
/// property rather than a convenience.** Until 2026-08-15 the sun climbed and
/// sank on one fixed bearing, so an elevation was a complete answer and this
/// function read [`RIG_SUN_AZIMUTH`] as a constant; its own doc argued the
/// case ("a sweeping azimuth would drag every shadow through a half-turn a
/// cycle for no legibility gain"). The operator scored that from the other
/// side — *"the sun donest move"* — so the sun now has two coordinates that
/// both move, and a caller holding only one of them can pair this morning's
/// height with this afternoon's bearing while every gate stays green. One
/// argument in, both derived here, no such pairing exists.
///
/// **The one owner, and the reason it is `pub`.** Two consumers need this
/// vector and they must not each re-derive it: the `Sun` light's rotation
/// below, and `sky.rs`'s cloud-deck light march, which re-wrote these same
/// three lines by hand until 2026-08-15. They agreed — but by coincidence
/// of two identical edits, not by construction, and the visual judge
/// (`pass-20260814-223652-01-visual.md`, ranked gap 2a) asked for exactly
/// this seam to be closed before the next lighting measurement is taken on
/// top of it.
///
/// **`to_sun`, not "the light direction", and the name is the trap.** Bevy
/// hands the GPU `direction_to_light = transform.back()` for BOTH the `N·L`
/// term and the atmosphere's sun disc (`bevy_pbr` `light.rs`, "direction is
/// negated to be ready for N.L"), while `Transform::forward()` is the
/// direction the light *travels*. So the law is `direction_to_light ==
/// -forward() == to_sun`, and [`sun_rotation_at`] is the only place that
/// negation is written. `crates/client/tests/sun.rs` gates it.
pub fn to_sun(frac: f32) -> Vec3 {
    to_sun_at(sun_elevation(frac), sun_azimuth(frac))
}

/// The spherical construction on its own: a unit vector at an arbitrary
/// height and bearing, in the sim's yaw convention.
///
/// `pub` for one reason — a gate that wants to check the *geometry* at an
/// elevation the cycle never reaches (`tests/sun.rs` hand-checks a shadow
/// length at 80° and at 5°) must be able to ask for one without inventing an
/// hour that would produce it. Nothing in the renderer calls this; every
/// shipped path goes through [`to_sun`], which is what keeps the height and
/// the bearing from being sourced separately.
pub fn to_sun_at(elevation: f32, azimuth: f32) -> Vec3 {
    let (se, ce) = (elevation.sin(), elevation.cos());
    let (sa, ca) = (azimuth.sin(), azimuth.cos());
    Vec3::new(sa * ce, se, ca * ce)
}

/// The sun's rotation at a point in the cycle: a light whose forward is
/// the direction sunlight travels, i.e. `-to_sun`.
pub fn sun_rotation_at(frac: f32) -> Quat {
    Transform::default()
        .looking_at(-to_sun(frac), Vec3::Y)
        .rotation
}

// ── Day and night (day/night v0 — DECISIONS.md §open) ────────────────────
//
// One owner, still: the cycle lives HERE because it moves the sun, the
// ambient, and (through `daylight`) the cloud deck — the coupled set §2
// reserves for this file. The clock is the server's tick, derived through
// `sim_core::world::day_frac` off the smoothed estimate `Feed` carries, so
// two clients at one campfire see one sky.

/// How far below the horizon the sun sinks at deep night, radians. Deep
/// enough that the atmosphere's twilight band clears the horizon glow.
pub const NIGHT_DIP: f32 = 0.35;

/// Ambient at deep night, lux. "Genuinely dark" (`ALPHA.md` §1) against
/// the fixed ev100 14.2 exposure: shapes read at arm's length, the ridge
/// line is gone, and a torch is worth carrying since torch light v0.
/// Moonlight is ~0.25 lux; this is far brighter because the exposure never
/// adapts — the number is a look, not a photometric claim.
///
/// Through that exposure it draws the ground at about 1/255 — black — and
/// so did a flame at its own lumens. Flames are opened by
/// [`flame_gain`] instead, the eye's adaptation applied to the lights that
/// matter at night; this term carries the night's look and is not part of
/// that.
///
/// **It is a full moon's night.** Every night was drawn under a full disk
/// until the moon had phases (`moon.rs`), so this is the night the number
/// was tuned under; a thinner moon, or none, takes it down toward
/// [`NEW_MOON_SHARE`] ([`night_light`]).
pub const NIGHT_AMBIENT_LUX: f32 = 60.0;

/// The ambient left in a lab's rooms, lux: enough to tell a wall from a
/// doorway between the lamps, whatever the hour or the moon. **(knob)**
pub const BELOW_AMBIENT_LUX: f32 = NIGHT_AMBIENT_LUX * 0.25;

/// How much of [`NIGHT_AMBIENT_LUX`] a moonless night keeps: starlight and
/// the air's own glow. Low enough that a new moon is the night a torch is
/// for; not zero, so it is the darkest the tuned night goes rather than a
/// black frame.
pub const NEW_MOON_SHARE: f32 = 0.35;

/// The night's light as a share of a full moon's, for `moonlight` of the
/// moon (`moon::shine`): never under [`NEW_MOON_SHARE`].
pub fn night_light(moonlight: f32) -> f32 {
    NEW_MOON_SHARE + (1.0 - NEW_MOON_SHARE) * moonlight.clamp(0.0, 1.0)
}

/// The sun's elevation at a point in the cycle: a sine arch over the day
/// portion peaking at `RIG_SUN_ELEVATION`, a shallower inverted arch
/// below the horizon across the night.
pub fn sun_elevation(frac: f32) -> f32 {
    use std::f32::consts::PI;
    let day = sim_core::limits::DAY_PORTION;
    if frac < day {
        (PI * frac / day).sin() * RIG_SUN_ELEVATION
    } else {
        -((PI * (frac - day) / (1.0 - day)).sin()) * NIGHT_DIP
    }
}

/// The sun's bearing at a point in the cycle, radians in the same convention
/// as [`RIG_SUN_AZIMUTH`] — and **unwrapped**, so it falls monotonically
/// across the whole cycle and lands one full turn below its dawn value at the
/// next dawn. Nothing that reads it has to think about a seam at zero;
/// [`to_sun`] takes a sine and a cosine of it and `sky.rs` takes a
/// difference, and both are blind to the turn.
///
/// **The bearing FALLS, and the sign is the one thing here that a picture
/// cannot be wrong about quietly.** East is `-X` (`DECISIONS.md` 2026-08-15,
/// `tests/compass.rs`) while this angle is the sim's yaw convention (0 = +Z,
/// increasing toward +X), so the two run opposite ways: `look::bearing_of` is
/// `360° − yaw`. A sun that travels east → west is therefore one whose yaw
/// angle decreases. Backwards, it rises in the west — which is invisible to
/// `test_protocol_golden`, to `test_replay`, to clippy and to every pixel
/// statistic this repo owns, exactly like the mirrored compass was. The gate
/// is `tests/sun.rs` §`the_sun_travels_the_way_the_compass_calls_east_to_west`,
/// and it asks the compass's own owner rather than restating the convention.
///
/// **Day:** [`RIG_SUN_ARC`] of sweep, linear in the fraction and symmetric
/// about noon. Linear rather than a true solar azimuth curve on purpose —
/// the elevation arch next door is already a stylised sine, and precision on
/// one axis of a two-axis path buys nothing but the illusion of rigour.
///
/// **Night:** the sun keeps going the *same way* around, under the world,
/// covering the remaining `2π − RIG_SUN_ARC` so the next dawn starts exactly
/// where the last one did. That is not bookkeeping — it is why the twilight
/// band sits where the sun *set* for the first hour of night and swings round
/// to where it will *rise* before dawn, which is what the atmosphere draws off
/// the light's transform with no help from us.
pub fn sun_azimuth(frac: f32) -> f32 {
    use std::f32::consts::TAU;
    let day = sim_core::limits::DAY_PORTION;
    if frac < day {
        // Exactly `RIG_SUN_AZIMUTH` at `frac == day * 0.5`: `(day*0.5)/day` is
        // 0.5 to the bit (IEEE division of a value by twice itself), so noon
        // is bit-identical to what this rig shipped before the sweep.
        RIG_SUN_AZIMUTH + RIG_SUN_ARC * (0.5 - frac / day)
    } else {
        RIG_SUN_AZIMUTH - RIG_SUN_ARC * 0.5 - (TAU - RIG_SUN_ARC) * ((frac - day) / (1.0 - day))
    }
}

/// Toward the sun on the day's own arc at `frac`, which may run on past
/// dusk (over `DAY_PORTION`) or back before dawn (under 0): the day
/// branches of [`sun_elevation`] and [`sun_azimuth`], carried on under the
/// horizon at the day's pace. Equal to [`to_sun`] over the day. At night
/// the real sun leaves this path and sweeps the rest of the turn under the
/// world seven times as fast; this is the slow sun a night's moon is lit
/// by (`moon::lighting_sun`).
pub fn day_arc(frac: f32) -> Vec3 {
    use std::f32::consts::PI;
    let day = sim_core::limits::DAY_PORTION;
    to_sun_at(
        (PI * frac / day).sin() * RIG_SUN_ELEVATION,
        RIG_SUN_AZIMUTH + RIG_SUN_ARC * (0.5 - frac / day),
    )
}

/// How much of full daylight the frame gets, `0..=1`: the sun's height as
/// a fraction of its noon height, zero from the moment it dips. One
/// scalar feeds the sun's illuminance, the ambient lerp and the cloud
/// deck's brightness, so the three cannot disagree about what time it is.
pub fn daylight(frac: f32) -> f32 {
    (sun_elevation(frac).sin() / RIG_SUN_ELEVATION.sin()).clamp(0.0, 1.0)
}

/// The share of full sun the light keeps at the horizon, and how far below
/// it the tail fades to nothing (weather v0's twilight). `daylight` reaches
/// exactly zero as the sun touches the horizon, and the atmosphere is lit
/// by that same light — so the sky went black the moment the sun set and
/// dusk never glowed. The tail keeps a little sun for the sky to scatter
/// until the sun is ~6° down.
pub const TWILIGHT_TAIL: f32 = 0.04;
pub const TWILIGHT_DEPTH: f32 = 0.10;
/// The lowest the light is ever pointed while the tail is lit, radians:
/// half a degree up. A light below the horizon would reach the faces a
/// hill hides, lit from underneath; this one grazes and nothing more.
pub const TWILIGHT_MIN_ELEV: f32 = 0.009;
/// Below this the sun casts no shadow (2°): shadows that long are noise.
pub const SHADOW_MIN_ELEV: f32 = 0.035;
/// At this much cloud over the sun it casts no shadow either
/// (`WeatherNow::occlusion`; the shafts fade out before it, `shafts.rs`).
pub const SHADOW_MAX_VEIL: f32 = 0.85;
/// `SunDisk::intensity` at full visibility.
pub const SUN_DISK_INTENSITY: f32 = 1.6;
/// The brightest the disk is drawn, linear after exposure and before the
/// air dims it. Uncapped, a daytime disk is 1e4..1e5 per pixel (noon is
/// over half-float's 65504). TAA resolves in `c / (1 + c)` and keeps that
/// in a half-float history, which rounds to exactly 1.0 above ~4096, so
/// the reverse `t / (1 - t)` blows up: the disk's resolved energy jumps
/// frame to frame as the view moves, and bloom spreads it over the sky as
/// a flicker. 2000 is still white and still ~500x the sky around it.
pub const SUN_DISK_PEAK: f32 = 2000.0;
const _: () = assert!(SUN_DISK_PEAK < 4096.0 * 0.75);

/// `SunDisk::intensity` for a light of `illuminance` lux seen at `ev100`:
/// [`SUN_DISK_INTENSITY`], lowered where the disk would pass
/// [`SUN_DISK_PEAK`]. The atmosphere draws a disk of
/// `illuminance / solid_angle * intensity * exposure * transmittance`.
pub fn sun_disk_intensity(illuminance: f32, ev100: f32) -> f32 {
    let half = SunDisk::EARTH.angular_size * 0.5;
    let solid_angle = std::f32::consts::PI * half * half;
    let per_intensity = illuminance / solid_angle * Exposure { ev100 }.exposure();
    if per_intensity <= 0.0 {
        return SUN_DISK_INTENSITY;
    }
    SUN_DISK_INTENSITY.min(SUN_DISK_PEAK / per_intensity)
}
/// Ambient added at the peak of a lightning flash, lux.
pub const FLASH_LUX: f32 = 2_500.0;

/// How much of a lightning flash reaches a body under a roof.
pub const SHELTERED_FLASH: f32 = 0.25;
/// The exposure every sunlit frame is judged at (the camera's spawn has the
/// measurement).
pub const DAY_EV100: f32 = 14.2;
/// How far the exposure opens while the sun is low, stops (weather v0).
///
/// The light model gives a sun 2.5° up a thirteenth of noon's light, and
/// against the fixed exposure that read as night: sunset was the lights
/// going out, twenty minutes early. An eye opens at dusk. This opens by
/// about what a photographer would at sunset, and is shut again by 15° up
/// and by 7° down — so noon, and the night `NIGHT_AMBIENT_LUX` was tuned
/// against, are exactly what they were.
pub const TWILIGHT_OPEN_STOPS: f32 = 2.5;

/// The camera's exposure at a point in the cycle, ev100: [`DAY_EV100`],
/// opened by [`TWILIGHT_OPEN_STOPS`] around sunrise and sunset.
pub fn exposure_ev100(frac: f32) -> f32 {
    let e = sun_elevation(frac);
    // Fully open from ~1.7° down to ~3.4° up.
    let rise = ((0.26 - e) / 0.20).clamp(0.0, 1.0);
    let set = ((e + 0.12) / 0.09).clamp(0.0, 1.0);
    let s = rise.min(set);
    DAY_EV100 - TWILIGHT_OPEN_STOPS * s * s * (3.0 - 2.0 * s)
}

/// How far the exposure opens while the eye stands in shade, stops. **(knob)**
///
/// Shade here is the sky's fill and nothing else, about a third of the light
/// of the sunlit ground beside it, and against the fixed exposure a frame
/// shot behind a hill read a median of 60 where `ART.md` §3's reference
/// median is 104: most of a stop under, on every north slope, under every
/// cloud and in every doorway. An eye opens in the shade as it does at dusk
/// ([`TWILIGHT_OPEN_STOPS`]). At 0.7 the shaded frame's median reads ~80 and
/// a sunlit hill seen from the shade is bright, not blown.
pub const SHADE_OPEN_STOPS: f32 = 0.7;
/// How long the eye takes to cover most of the way, seconds.
pub const SHADE_ADAPT_S: f32 = 1.5;
/// How often the land between the eye and the sun is looked for, seconds.
pub const SHADE_LOOK_S: f32 = 0.25;
/// How far toward the sun the look goes, metres.
pub const SHADE_REACH_M: f32 = 1500.0;
/// The height the look stops at, metres: over any land the island has.
pub const SHADE_CEIL_M: f32 = 400.0;

/// The stops the exposure is open by with `shade` of the sun kept from the
/// eye, `0..=1`: a cloud over its disk (`WeatherNow::sun_cover`), the land
/// ([`land_shades`]) or a roof. Only while the sun is what lights the frame
/// (`lux_share`, [`sun_lux`]), and not under a sky that puts the sun out
/// everywhere (`veil`, `WeatherNow::occlusion_floor`): an overcast, a fog
/// and a storm are dark because the weather is, and were tuned so.
pub fn shade_open(shade: f32, veil: f32, lux_share: f32) -> f32 {
    SHADE_OPEN_STOPS
        * shade.clamp(0.0, 1.0)
        * (1.0 - veil).clamp(0.0, 1.0)
        * lux_share.clamp(0.0, 1.0)
}

/// Whether the land stands between `eye` and the sun: a march toward
/// `to_sun` over the ground the frame draws, in steps that grow with the
/// distance. A hill's own shadow reaches past the shadow cascades, so this
/// reads the land and not a shadow map.
pub fn land_shades(seed: u64, haven: &sim_core::terrain::Haven, eye: Vec3, to_sun: Vec3) -> bool {
    if to_sun.y <= 0.01 {
        return false;
    }
    let mut t = 2.0;
    while t < SHADE_REACH_M {
        let p = eye + to_sun * t;
        if p.y > SHADE_CEIL_M {
            return false;
        }
        if sim_core::terrain::ground(seed, haven, p.x, p.z) > p.y {
            return true;
        }
        t = t * 1.12 + 1.0;
    }
    false
}

/// The eye's shade as [`day_night`] keeps it between frames.
#[derive(Default)]
pub struct EyeShade {
    /// The stops the exposure is open by; `None` before the first frame.
    open: Option<f32>,
    /// The last look for the land ([`land_shades`]) and how long ago, seconds.
    land: bool,
    since: f32,
}

/// How many times its own lumens a flame is drawn at, deep in the night.
///
/// The exposure is daylight's ([`DAY_EV100`]) and never adapts, so a flame
/// priced in honest lumens is black at night: the operator's frame under a
/// lit 600 lm torch read **1/255 on the ground** (2026-10-07, *"i cant see
/// it lighting the area"*). An eye opens about ten stops from noon to a
/// moonless night; this is that opening, applied to the lights a player
/// carries and builds (the torch, a fire) and to nothing that was already
/// tuned against the dark (the ambient, the sky). By day it is 1, so a lit
/// torch at noon is still not a second sun.
pub const FLAME_NIGHT_GAIN: f32 = 1000.0;

/// [`FLAME_NIGHT_GAIN`] at a point in the cycle, under `occ` of cloud: an
/// eye opens in proportion to the dark, so this is the inverse of the share
/// of sun that gets through, from 1 at a clear noon up to the night's cap.
pub fn flame_gain(frac: f32, occ: f32) -> f32 {
    let lit = sun_lux(frac) * (1.0 - 0.9 * occ);
    (1.0 / lit.max(1.0 / FLAME_NIGHT_GAIN)).clamp(1.0, FLAME_NIGHT_GAIN)
}

/// This frame's [`flame_gain`], written by [`day_night`] (the one owner of
/// the hour) and read by everything that burns.
#[derive(Resource, Clone, Copy, Debug)]
pub struct FlameGain(pub f32);

impl Default for FlameGain {
    fn default() -> Self {
        Self(1.0)
    }
}

/// The sun's light as a share of full daylight: `daylight`, with the
/// twilight tail under it.
pub fn sun_lux(frac: f32) -> f32 {
    let e = sun_elevation(frac);
    let t = (1.0 + e / TWILIGHT_DEPTH).clamp(0.0, 1.0);
    daylight(frac).max(TWILIGHT_TAIL * t * t)
}

/// How often the sun's direction moves, ticks: once a second. See
/// `day_night`.
pub const SUN_STEP_TICKS: u64 = sim_core::limits::TICK_HZ as u64;

/// The light's rotation as drawn: [`sun_rotation_at`], except that while
/// the twilight tail is lit the light never points from below
/// [`TWILIGHT_MIN_ELEV`]. Under the tail (deep dusk, the night) the light
/// is dark and points where the sun is.
pub fn sun_rotation_render(frac: f32) -> Quat {
    let e = sun_elevation(frac);
    if e < TWILIGHT_MIN_ELEV && e > -TWILIGHT_DEPTH {
        Transform::default()
            .looking_at(-to_sun_at(TWILIGHT_MIN_ELEV, sun_azimuth(frac)), Vec3::Y)
            .rotation
    } else {
        sun_rotation_at(frac)
    }
}

// ── The capture probe's clock (capture clock v0 — DECISIONS.md §open) ────

/// The tick whose [`sim_core::world::day_frac`] is `want` — the inverse of
/// the sim's forward map, and the only one in the tree. Written here rather
/// than in the test that used to carry a private copy: an inverse nothing
/// checks against the forward function is a second clock model, and
/// `tests/daynight.rs` now round-trips this one through `day_frac` instead
/// of agreeing with itself.
pub fn tick_at_frac(want: f32) -> u64 {
    use sim_core::limits::{DAY_PHASE_TICKS, DAY_TICKS};
    ((want * DAY_TICKS as f32) as u64 + DAY_TICKS - DAY_PHASE_TICKS) % DAY_TICKS
}

/// The hour a `--capture` run draws: the sine arch's peak. This is the ONE
/// fraction at which [`sun_elevation`] returns [`RIG_SUN_ELEVATION`] and
/// [`daylight`] returns 1.0 exactly — so it is derived from the register the
/// rig is authored against, not a number chosen for a picture.
pub const CAPTURE_DAY_FRAC: f32 = sim_core::limits::DAY_PORTION * 0.5;

/// **Which tick the renderer reads the hour from.** `None` in play — the
/// server's smoothed estimate, so two clients at one campfire see one sky.
/// `Some` on a `--capture` run, where the hour is pinned.
///
/// **Why a probe pins its clock at all**, and it is the fullscreen rule one
/// field further (`DECISIONS.md` §Spoken 2026-08-13: a `--capture` run takes
/// the defaults wholesale *except* what would let the box decide the frame).
/// A capture shard boots at tick 0 and the probe fires whenever the client
/// finished building and settling — so the sun's height was a function of
/// how long `cargo` took. Measured on this tree: tick 0 is **24.5°**, the
/// ~2 200 ticks a build costs put it at **27.3°**, and a slower box reaches
/// **30.4°** — a ~6° swing, all of it below or at the edge of `ART.md` §1's
/// 30–40° band, and monotonically rising, so a slower box scored a brighter
/// frame. No frame any visual judge has scored was taken at the register
/// this rig is tuned for.
///
/// **It pins the TICK, not the sun**, because the sun is not the only reader:
/// `render/audio.rs` gates the bird layer on `world::is_night` off the same
/// estimate. Pinning a sun elevation would leave the birds at the box's hour
/// and the light at the pinned one — the seam `to_sun` was just closed for,
/// re-opened one level up. One tick in, every consumer derives from it
/// through the sim's own `day_frac`/`is_night`, so there is still exactly
/// one model of what a tick means.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DayPin(pub Option<u64>);

impl DayPin {
    /// The pin a `--capture` run gets: noon, the rig's authored register.
    pub fn capture() -> Self {
        Self(Some(tick_at_frac(CAPTURE_DAY_FRAC)))
    }

    /// A capture pinned to another hour (`--hour`), as a day fraction.
    pub fn capture_at(frac: f32) -> Self {
        Self(Some(tick_at_frac(frac.clamp(0.0, 0.9999))))
    }

    /// The tick to read the hour from. Every clock consumer in the renderer
    /// goes through here.
    pub fn tick(&self, server_tick_est: f64) -> u64 {
        self.0.unwrap_or_else(|| server_tick_est.max(0.0) as u64)
    }

    /// The tick the day clock reads: [`Self::tick`] moved by any `/time`
    /// (`weather::day_tick`). A pinned probe ignores the offset — its hour
    /// is the pin's, whatever the shard's clock was pushed to.
    pub fn day_tick(&self, server_tick_est: f64, env: &sim_core::weather::Env) -> u64 {
        match self.0 {
            Some(t) => t,
            None => sim_core::weather::day_tick(self.tick(server_tick_est), env),
        }
    }
}

/// What `day_night` drives on the camera: the two fills, the deck and, in a
/// browser, the haze. Named because four terms is past clippy's
/// `type_complexity` line.
/// What [`day_night`] writes on the [`BoltLight`].
type BoltLit = (&'static mut Transform, &'static mut DirectionalLight);

type CamLight = (
    &'static mut AmbientLight,
    &'static mut EnvironmentMapLight,
    Option<&'static mut Skybox>,
    Option<&'static mut DistanceFog>,
    Option<&'static mut Exposure>,
    Option<&'static mut ColorGrading>,
);

/// The Verdigris' sun, as a multiplier at its heart: green-yellow through the
/// green deck, and a third dimmer. **(knob)**
pub const FEL_SUN: [f32; 3] = [0.80, 1.0, 0.62];
pub const FEL_SUN_DIM: f32 = 0.35;
/// The night floor's colour, sRGB: a cool moonlit grey.
pub const NIGHT_AMBIENT_SRGB: [f32; 3] = [0.80, 0.85, 0.95];
/// The Verdigris' night floor, sRGB: what the ambient colour goes to at its
/// heart. **(knob)**
pub const FEL_AMBIENT: [f32; 3] = [0.55, 1.0, 0.50];
/// Its lightning, sRGB: green fire. The weather's is a cold white.
pub const FEL_BOLT_RGB: [f32; 3] = [0.55, 1.0, 0.45];
const BOLT_RGB: [f32; 3] = [0.82, 0.86, 1.0];
/// The grade at its heart: stops of exposure and post-tonemap saturation.
/// Only these two fields, which no pipeline specialises on — a tint or a hue
/// would switch the tonemapping shader's variant on the way in. **(knob)**
pub const FEL_GRADE_EV: f32 = -0.35;
pub const FEL_GRADE_SAT: f32 = 1.10;

/// Drive the rig from the server's clock and the weather. Runs every
/// frame; the queries are empty until `setup` has spawned the rig, which
/// makes the system a no-op on every screen that is not the world.
///
/// **Still the one writer** of the sun, the fills, the deck's brightness,
/// the fog and the exposure. The weather (weather v0) arrives as one more input:
/// `WeatherNow`, absent in the headless fixtures, where the frame is the
/// clear one this rig always drew.
// Fourteen (fifteen natively), which clippy counts: the flame gain is written here
// for the reason the sun is — this is the one owner of the hour. The fog's
// sunlit share (`shafts.rs`) is the one owner of the fog, and the film, native
// only, owns the grade while it rolls.
#[allow(clippy::too_many_arguments)]
pub fn day_night(
    feed: Res<super::feed::Feed>,
    pin: Res<DayPin>,
    settings: Res<super::Settings>,
    weather: Option<Res<super::weather::WeatherNow>>,
    #[cfg(not(target_arch = "wasm32"))] film: Option<Res<super::film::Film>>,
    time: Res<Time>,
    world: Option<Res<super::WorldId>>,
    eye: Option<Res<Eye>>,
    mut shade: Local<EyeShade>,
    mut gain: ResMut<FlameGain>,
    mut sun: Query<(&mut Transform, &mut DirectionalLight, Option<&mut SunDisk>), With<Sun>>,
    mut bolt: Query<BoltLit, (With<BoltLight>, Without<Sun>)>,
    mut cam: Query<CamLight, With<EyeCam>>,
    mut rays: super::shafts::ShaftRig,
) {
    let day_tick = pin.day_tick(feed.server_tick_est, &feed.env);
    let frac = sim_core::world::day_frac(day_tick);
    let elev = sun_elevation(frac);
    let w = weather
        .as_deref()
        .copied()
        .unwrap_or_default()
        .underground();
    // Down a lab there is no day: the sun, the sky's fill and the weather go
    // with the stair, and the eye is the night's, a lamp's and a torch's.
    let below = w.below;
    let light = daylight(frac) * (1.0 - below);
    let lux_share = sun_lux(frac) * (1.0 - below);
    let occ = w.occlusion();
    let g = flame_gain(frac, occ).lerp(FLAME_NIGHT_GAIN, below);
    if gain.0 != g {
        gain.0 = g;
    }
    // A film owns its exposure and its grade while it rolls (`film::lens`).
    #[cfg(not(target_arch = "wasm32"))]
    let filming = film.is_some();
    #[cfg(target_arch = "wasm32")]
    let filming = false;
    // The eye in shade ([`SHADE_OPEN_STOPS`]): under a cloud, behind a hill
    // or under a roof. Eased, and where it is on the first frame, so a
    // probe's first shot is not mid-adaptation. Not in a film, whose shots
    // were exposed by hand.
    shade.since += time.delta_secs();
    if shade.open.is_none() || shade.since >= SHADE_LOOK_S {
        shade.since = 0.0;
        shade.land = match (&world, &eye) {
            (Some(world), Some(eye)) if eye.placed && !w.underwater => {
                land_shades(world.seed, &world.haven, eye.pos, to_sun(frac))
            }
            _ => false,
        };
    }
    let kept = if shade.land || w.sheltered {
        1.0
    } else {
        w.sun_cover
    };
    let want = if filming {
        0.0
    } else {
        shade_open(kept, w.occlusion_floor(), lux_share)
    };
    let open = match shade.open {
        // Settled within a hundredth of a stop: the exposure stops moving.
        Some(was) if (want - was).abs() > 0.01 => {
            was + (want - was) * (1.0 - (-time.delta_secs() / SHADE_ADAPT_S).exp())
        }
        _ => want,
    };
    shade.open = Some(open);
    let ev100 = (exposure_ev100(frac) - open).lerp(DAY_EV100, below);
    // What puts the sun's shadows out: `occ`, less two terms where something
    // else draws them. Where shafts are drawn, fog dims the sun and only
    // cloud puts its shadows out: the shafts ARE its shadows, in the air.
    // Where the ground draws the deck's own shadows (`cloud_shadow.rs`), the
    // deck over the EYE's sun says nothing about the hill a hundred metres
    // off, which the ground lights back up to its own sky. A heavy sky
    // darkens every point alike and puts them out everywhere.
    let shadow_veil = {
        let cover = if super::quality::cloud_shadows(settings.gfx) {
            0.0
        } else {
            w.sun_cover
        };
        let fog = if rays.tier() { 0.0 } else { w.fog };
        w.heavy().max(cover).max(fog)
    };
    let effective = super::quality::effective(settings.gfx);
    let mut sun_now = (0.0, false);
    if let Ok((mut t, mut d, disk)) = sun.single_mut() {
        // The light's direction moves in whole seconds, not every tick: the
        // shadow cascades snap to a texel grid in the light's frame, and a
        // sun that turned 30 times a second slid that grid under every
        // shadow edge on the island, which read as edges crawling. A second
        // of sun is 0.075°, a sixth of its own disc.
        let step = day_tick - day_tick % SUN_STEP_TICKS;
        let want = sun_rotation_render(sim_core::world::day_frac(step));
        if t.rotation != want {
            t.rotation = want;
        }
        // The twilight tail lights the sky after sunset; cloud takes the
        // direct sun away and leaves a tenth of it through a full overcast.
        d.illuminance =
            lux::DIRECT_SUNLIGHT * lux_share * (1.0 - 0.9 * occ) * (1.0 - FEL_SUN_DIM * w.fel);
        // Green-yellow through the Verdigris' deck.
        let sun = Vec3::ONE.lerp(Vec3::from_array(FEL_SUN), w.fel);
        let want = Color::linear_rgb(sun.x, sun.y, sun.z);
        if d.color != want {
            d.color = want;
        }
        // A light at zero illuminance still schedules its cascades;
        // shadows off at night saves the passes and no shadow is cast by
        // a sun that is under the ground anyway — nor by one behind a
        // full overcast.
        //
        // **One writer, two reasons.** The player's SHADOWS row is ANDed in
        // here rather than written by `quality::apply`, because two systems
        // writing one field is the shape `CLAUDE.md`'s trap list calls a
        // clean merge that is not a correct one: whichever ran second would
        // win, and a player who turned shadows off would have them back at
        // the next sunrise.
        d.shadows_enabled = elev > SHADOW_MIN_ELEV
            && shadow_veil < SHADOW_MAX_VEIL
            && below < 1.0
            && effective.shadows;
        sun_now = (d.illuminance, d.shadows_enabled);
        // The atmosphere draws the disk OVER the skybox, so a cloud in front
        // of the sun has to put the disk out itself.
        if let Some(mut disk) = disk {
            disk.intensity = if elev > 0.0 {
                sun_disk_intensity(d.illuminance, ev100) * (1.0 - w.sun_cover.max(w.fog))
            } else {
                0.0
            };
        }
    }
    // The flash from its side: down from a few degrees above the bolt's
    // horizon, and only as much as reaches the eye under a roof.
    if let Ok((mut t, mut d)) = bolt.single_mut() {
        let flash = w.flash * if w.sheltered { SHELTERED_FLASH } else { 1.0 };
        let want = BOLT_LUX * flash;
        if d.illuminance != want {
            d.illuminance = want;
        }
        let rgb = if w.fel_flash { FEL_BOLT_RGB } else { BOLT_RGB };
        let want = Color::srgb(rgb[0], rgb[1], rgb[2]);
        if d.color != want {
            d.color = want;
        }
        if flash > 0.0 {
            let toward = Vec3::new(w.flash_dir.x, 0.35, w.flash_dir.y).normalize_or(Vec3::Y);
            *t = Transform::default().looking_to(-toward, Vec3::Y);
        }
    }
    // The fog's sunlit share, carried by the volume when it is drawn; what
    // it takes off the flat fog is `lifted`, per metre (`shafts::split`).
    let lifted = rays.drive(
        &w,
        super::shafts::SunNow {
            lux: sun_now.0,
            casts: sun_now.1,
            elev,
            ev100,
            lux_share,
            fill: light * (1.0 - 0.35 * w.dark) * (1.0 - 0.25 * w.fel),
            shadow_m: effective.shadow_m,
        },
    );
    if let Ok((mut amb, mut env, sky, fog, exposure, grading)) = cam.single_mut() {
        if let Some(mut ex) = exposure {
            if ex.ev100 != ev100 {
                ex.ev100 = ev100;
            }
        }
        // **The handover, and the two terms are complements by construction.**
        // The hemisphere carries the day and the uniform term carries the
        // night, and each is scaled by the same `light` so their sum is
        // continuous across dawn and neither can double-count the other. At
        // `light == 1` the fill is exactly `fill_at(n)`; at `light == 0` it is
        // exactly `NIGHT_AMBIENT_LUX`, which is what this shipped before the
        // hemisphere existed. Both endpoints are gated (`tests/fill.rs`).
        // Weather dims both (a heavy sky, a storm night) and a lightning
        // flash lifts the uniform term for a fifth of a second.
        // Under a roof the flash is what the doorway lets in, not the whole
        // sky: the uniform term lit a closed room as bright as open ground.
        // The night term is the moon's: off the clock, as the sun is, not
        // off the weather, which a fixture may not have.
        let flash = w.flash * if w.sheltered { SHELTERED_FLASH } else { 1.0 };
        let moon = super::moon::shine(frac, sim_core::world::moon_phase(day_tick));
        let night = NIGHT_AMBIENT_LUX * night_light(moon) * (1.0 - light) * (1.0 - 0.3 * w.dark);
        amb.brightness = night.lerp(BELOW_AMBIENT_LUX, below) + FLASH_LUX * flash;
        let tint = Vec3::from_array(NIGHT_AMBIENT_SRGB).lerp(Vec3::from_array(FEL_AMBIENT), w.fel);
        let want = Color::srgb(tint.x, tint.y, tint.z);
        if amb.color != want {
            amb.color = want;
        }
        env.intensity =
            super::fill::peak_lux() * light * (1.0 - 0.35 * w.dark) * (1.0 - 0.25 * w.fel);
        // Weather fog on both targets: nothing in clear weather on the
        // desktop, the island's own air in a browser, and the weather's
        // fog, rain and dust on top of either.
        if let Some(mut fog) = fog {
            if w.underwater {
                // Under the surface the water is the fog.
                let (color, falloff) = super::sky::underwater_fog(lux_share, w.dark);
                fog.color = color;
                fog.falloff = falloff;
                // The sea has no sun to glow toward: its light comes down
                // through the surface, which the shell draws (`underwater.rs`).
                fog.directional_light_color = Color::NONE;
            } else {
                // The Verdigris' haze on top of the weather's, green.
                let sigma = w.fog_sigma() + super::sky::FEL_FOG_SIGMA * w.fel;
                let c = super::sky::fog_rgb_fel(lux_share, w.dark, sigma, w.dust_part(), w.fel);
                fog.color = Color::linear_rgb(c[0], c[1], c[2]);
                fog.falloff = super::sky::fog_falloff(sigma - lifted);
                fog.directional_light_color = super::sky::fog_glow();
            }
        }
        // The Verdigris' grade, a little darker and greener-lit.
        if let (Some(mut g), false) = (grading, filming) {
            let ev = FEL_GRADE_EV * w.fel;
            let sat = 1.0 + (FEL_GRADE_SAT - 1.0) * w.fel;
            if g.global.exposure != ev || g.global.post_saturation != sat {
                g.global.exposure = ev;
                g.global.post_saturation = sat;
            }
        }
        if let Some(mut sky) = sky {
            // The composer bakes the hour and the weather into the deck's
            // texels (`sky.rs`), so the brightness is the deck's physical
            // unit, lifted only by a flash.
            sky.brightness = super::sky::deck_nits(w.flash) * super::sky::DECK_GAIN;
            sky.rotation = Quat::IDENTITY;
        }
    }
}

/// The camera rides the eye. Written here rather than in `input` because the
/// camera is the rig's, and one owner means one owner.
pub fn follow_eye(eye: Res<Eye>, mut cam: Query<&mut Transform, With<EyeCam>>) {
    let Ok(mut t) = cam.single_mut() else {
        return;
    };
    t.translation = eye.pos;
    // The sim's convention: yaw 0 faces +Z, increasing toward +X, pitch +up.
    // `web/src/scene.js` builds the same direction — the two clients must
    // agree about where "forward" points or an aim cone means two things.
    let cp = eye.pitch.cos();
    let dir = Vec3::new(eye.yaw.sin() * cp, eye.pitch.sin(), eye.yaw.cos() * cp);
    t.look_to(dir, Vec3::Y);
    // Down (wounded v0): the horizon tilts with the body, by the same eased
    // fraction `place_eye` lowered the eye by. A roll about the view axis
    // and nothing else, so what is under the crosshair does not move — the
    // sim answers no verb from a downed body but a door, and the door stays
    // where it was looked at.
    if eye.down > 0.0 {
        t.rotate_local_z(super::wounded::WOUND_ROLL_RAD * eye.down);
    }
    // A film's dutch angle and handheld wobble (`film::aim`); zero otherwise.
    if eye.roll != 0.0 {
        t.rotate_local_z(eye.roll);
    }
}
