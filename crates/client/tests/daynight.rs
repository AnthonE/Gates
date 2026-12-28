//! Day and night, gated headless (day/night v0; `tests/music.rs`' bare-App
//! pattern — no window, no GPU, no device).
//!
//! Two layers: the curve as arithmetic (a noon that is not the rig's
//! authored elevation, a dusk that is not the horizon, a night sun above
//! ground — each a lie the picture would tell), and the system as wiring —
//! `rig::day_night` reads the clock `Feed` carries and writes the sun, the
//! ambient and the shadow toggle, asserted on the entities it wrote.

#![cfg(feature = "render")]

use bevy::core_pipeline::Skybox;
use bevy::light::light_consts::lux;
use bevy::light::EnvironmentMapLight;
use bevy::prelude::*;
use client::render::feed::Feed;
use client::render::fill::peak_lux;
use client::render::rig::{
    self, day_night, sun_elevation, tick_at_frac as tick_at, DayPin, EyeCam, Sun, CAPTURE_DAY_FRAC,
    NIGHT_AMBIENT_LUX, RIG_SUN_ELEVATION,
};
use client::render::sky;
use sim_core::limits::{DAY_PORTION, DAY_TICKS};
use sim_core::world::day_frac;

#[test]
fn the_curve_is_the_day_it_claims() {
    // Dawn and dusk sit on the horizon; noon is the rig's authored
    // elevation exactly (the sine's peak is the band ART.md measured).
    assert!(sun_elevation(0.0).abs() < 1e-6, "dawn is the horizon");
    let noon = sun_elevation(DAY_PORTION * 0.5);
    assert!(
        (noon - RIG_SUN_ELEVATION).abs() < 1e-6,
        "noon must be the authored elevation, got {noon}"
    );
    assert!(
        sun_elevation(DAY_PORTION - 1e-4).abs() < 0.01,
        "dusk returns to the horizon"
    );
    // Night: below the horizon the whole way through. **Sampled as a
    // fraction OF THE NIGHT, never as literals of the cycle.** It was
    // `[0.75, 0.85, 0.95]` until 2026-08-15, which were night while
    // `DAY_PORTION` was 0.70 and are broad daylight at 0.875 — the operator
    // lengthened the day and this gate went red asserting the sun was
    // underground at teatime. A literal here is a second, silent copy of
    // `DAY_PORTION`; deriving is what makes the gate follow the knob.
    for k in [0.1, 0.5, 0.9] {
        let f = DAY_PORTION + (1.0 - DAY_PORTION) * k;
        assert!(
            sun_elevation(f) < 0.0,
            "the night sun must be under the ground at {f} ({k} of the way through the night)"
        );
    }
    // Daylight scalar: full at noon, zero all night. Midnight derived for
    // the same reason as the loop above — `0.85` was night at 0.70 and is
    // afternoon at 0.875, and this line read `daylight` as 0.095 rather
    // than 0.
    assert!((rig::daylight(DAY_PORTION * 0.5) - 1.0).abs() < 1e-6);
    assert_eq!(rig::daylight(DAY_PORTION + (1.0 - DAY_PORTION) * 0.5), 0.0);
}

#[test]
fn the_clock_boots_in_the_morning() {
    // Tick zero — a fresh world, every capture probe — lands mid-morning
    // with real daylight, not on the dawn terminator: the visual rubric
    // scores daylight frames and a capture at dusk would tank it for a
    // reason that is a clock, not a defect.
    let f = day_frac(0);
    assert!(f > 0.05 && f < DAY_PORTION * 0.5, "boot frac {f}");
    assert!(
        rig::daylight(f) > 0.5,
        "a fresh world must boot into real daylight, got {}",
        rig::daylight(f)
    );
}

fn app() -> App {
    app_pinned(DayPin::default())
}

fn app_pinned(pin: DayPin) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins);
    app.init_resource::<Feed>();
    app.insert_resource(pin);
    // `day_night` reads the player's SHADOWS row so that a sun the player
    // turned off does not come back at the next sunrise (`rig.rs`, one
    // writer). The defaults have it on, which is what every assertion below
    // about `shadows_enabled` is written against.
    app.init_resource::<client::render::Settings>();
    app.init_resource::<rig::FlameGain>();
    app.add_systems(Update, day_night);
    // The rig's two entities, at their spawn-time shapes.
    app.world_mut().spawn((
        Sun,
        DirectionalLight {
            illuminance: lux::DIRECT_SUNLIGHT,
            shadows_enabled: true,
            ..default()
        },
        Transform::default(),
    ));
    // **Two fill terms since 2026-08-15, and the pair is the point.** The rig
    // spawns a hemisphere (`EnvironmentMapLight`, `render/fill.rs`) that carries
    // the day and a uniform `AmbientLight` that carries only the night floor.
    // This fixture must hold BOTH or `day_night`'s query does not match and the
    // camera half of the system silently does nothing — which is how this file
    // failed when the hemisphere landed: the ambient kept its stale spawn value
    // and the test reported it as a wrong number rather than as a missing
    // component. The assertions below now check both terms at both ends, so a
    // future drift of this shape fails loudly instead of no-opping.
    app.world_mut().spawn((
        EyeCam,
        AmbientLight {
            color: Color::srgb(0.80, 0.85, 0.95),
            brightness: 0.0,
            affects_lightmapped_meshes: false,
        },
        EnvironmentMapLight {
            diffuse_map: Handle::default(),
            specular_map: Handle::default(),
            intensity: peak_lux(),
            rotation: Quat::IDENTITY,
            affects_lightmapped_mesh_diffuse: false,
        },
        // The cloud deck. Third component of `day_night`'s camera query, and
        // the one this fixture went WITHOUT until 2026-08-15 — the branch is
        // `Option<&mut Skybox>`, so with no `Skybox` here the deck half of the
        // system was dead in every suite: deleting the `sky::deck_rotation`
        // call site in `rig::day_night` left every client suite green,
        // proven at the time. Same silent-no-op shape
        // as the hemisphere note above, one component later. Sentinel values,
        // both wrong on purpose, so an assertion on them proves a WRITE and
        // not a lucky spawn: no hour's brightness is negative and no hour's
        // deck rotation is a half-turn (`RIG_SUN_ARC = π` sweeps the day, so
        // the daytime offset from noon stays strictly inside ±π/2).
        Skybox {
            image: Handle::default(),
            brightness: -1.0,
            rotation: Quat::from_rotation_y(std::f32::consts::PI),
        },
    ));
    app
}

fn set_tick(app: &mut App, tick: u64) {
    app.world_mut().resource_mut::<Feed>().server_tick_est = tick as f64;
    app.update();
}

#[test]
fn noon_and_midnight_reach_the_entities() {
    let mut app = app();

    set_tick(&mut app, tick_at(DAY_PORTION * 0.5));
    {
        let world = app.world_mut();
        let (t, d) = world
            .query_filtered::<(&Transform, &DirectionalLight), With<Sun>>()
            .single(world)
            .unwrap();
        assert!(
            (d.illuminance - lux::DIRECT_SUNLIGHT).abs() < 1.0,
            "noon is full sun, got {}",
            d.illuminance
        );
        assert!(d.shadows_enabled, "the noon sun casts shadows");
        // The light points down-ish at noon: its forward has a negative y.
        let fwd = t.rotation * Vec3::NEG_Z;
        assert!(fwd.y < -0.4, "the noon sun points down, fwd {fwd:?}");
        // At noon the hemisphere carries the whole fill and the uniform term
        // carries none of it. Both halves are asserted: a regression that let
        // the uniform term keep contributing at midday would DOUBLE the fill,
        // and checking only the hemisphere would not see it.
        let (amb, env) = world
            .query_filtered::<(&AmbientLight, &EnvironmentMapLight), With<EyeCam>>()
            .single(world)
            .unwrap();
        assert_eq!(
            amb.brightness, 0.0,
            "the uniform term still carries fill at noon — the two would sum"
        );
        assert!(
            (env.intensity - peak_lux()).abs() < 1.0,
            "noon fill is the hemisphere at full scale, got {}",
            env.intensity
        );
    }

    // Midnight is the MIDPOINT OF THE NIGHT, derived — `0.85` until
    // 2026-08-15, which was midnight at `DAY_PORTION = 0.70` and is
    // mid-afternoon at 0.875. See the same correction in
    // `the_curve_is_the_day_it_claims`.
    set_tick(&mut app, tick_at(DAY_PORTION + (1.0 - DAY_PORTION) * 0.5));
    {
        let world = app.world_mut();
        let (t, d) = world
            .query_filtered::<(&Transform, &DirectionalLight), With<Sun>>()
            .single(world)
            .unwrap();
        assert_eq!(d.illuminance, 0.0, "midnight has no sun");
        assert!(!d.shadows_enabled, "no shadows from a sun under the ground");
        let fwd = t.rotation * Vec3::NEG_Z;
        assert!(fwd.y > 0.0, "the midnight sun shines up from below");
        // And at midnight the handover is complete the other way: the night
        // floor is the whole fill and the hemisphere is dark. Unchanged from
        // what this shipped before the hemisphere existed — which is the
        // property that matters, since night was not what this slice moved.
        let (amb, env) = world
            .query_filtered::<(&AmbientLight, &EnvironmentMapLight), With<EyeCam>>()
            .single(world)
            .unwrap();
        assert!(
            (amb.brightness - NIGHT_AMBIENT_LUX).abs() < 1.0,
            "midnight ambient is the night floor, got {}",
            amb.brightness
        );
        assert_eq!(
            env.intensity, 0.0,
            "the hemisphere still carries fill at midnight, got {}",
            env.intensity
        );
    }
}

/// **There is no noon down a lab.** An eye in its rooms gets no sun, no sky
/// and no weather whatever the hour, a floor of ambient, the day's fixed
/// exposure, and the night's gain on what burns; up on the court over them
/// the same noon is the noon it was.
#[test]
fn down_a_lab_every_hour_is_dark_and_a_lamp_lights_it() {
    use client::render::rig::{FlameGain, BELOW_AMBIENT_LUX, FLAME_NIGHT_GAIN};
    use client::render::weather::WeatherNow;
    let read = |hour: f32, below: f32| {
        let mut app = app();
        let mut w = WeatherNow::default();
        (w.below, w.fog) = (below, 0.5);
        app.insert_resource(w);
        set_tick(&mut app, tick_at(hour));
        let world = app.world_mut();
        let sun = world
            .query_filtered::<&DirectionalLight, With<Sun>>()
            .single(world)
            .unwrap()
            .illuminance;
        let (amb, env) = world
            .query_filtered::<(&AmbientLight, &EnvironmentMapLight), With<EyeCam>>()
            .single(world)
            .unwrap();
        let light = (sun, amb.brightness, env.intensity);
        (light, world.resource::<FlameGain>().0)
    };
    let dark = ((0.0, BELOW_AMBIENT_LUX, 0.0), FLAME_NIGHT_GAIN);
    let noon = DAY_PORTION * 0.5;
    for hour in [noon, DAY_PORTION * 0.98, DAY_PORTION + 0.05] {
        assert_eq!(read(hour, 1.0), dark, "hour {hour}");
    }
    let ((sun, _, sky), gain) = read(noon, 0.0);
    assert!(sun > 10_000.0 && sky > 0.0 && gain < 10.0);
}

#[test]
fn the_deck_is_drawn_unrotated_at_its_own_brightness() {
    // The wiring gate for the Skybox branch (`rig.rs`, `day_night`'s camera
    // query). Since weather v0 the composer bakes the hour into the deck's
    // texels (`sky.rs`) and the clouds move with the wind, not the sun, so
    // the rig's whole job here is to hold the deck still and at its physical
    // unit — lifted only by a lightning flash, and there is no weather in
    // this fixture. The sentinels (a half-turn, a negative brightness) prove
    // a WRITE at every hour, midnight included.
    let mut app = app();
    let read = |app: &mut App| {
        let world = app.world_mut();
        let sky = world
            .query_filtered::<&Skybox, With<EyeCam>>()
            .single(world)
            .unwrap();
        (sky.rotation, sky.brightness)
    };
    for frac in [
        DAY_PORTION * 0.25,
        DAY_PORTION * 0.75,
        DAY_PORTION + (1.0 - DAY_PORTION) * 0.5,
    ] {
        set_tick(&mut app, tick_at(frac));
        let (rot, bright) = read(&mut app);
        assert!(
            rot.angle_between(Quat::IDENTITY) < 1e-6,
            "at {frac} the deck is turned {rot:?}"
        );
        assert!(
            (bright - sky::CLOUD_NITS * sky::DECK_GAIN).abs() < 1.0,
            "at {frac} the deck is at {bright}, not CLOUD_NITS × DECK_GAIN"
        );
    }
}

/// The twilight tail: the sky keeps a little sun after it sets, the light
/// never points up from under the horizon while it does, and the tail is
/// out well before midnight.
#[test]
fn dusk_glows_without_lighting_anything_from_below() {
    let mut app = app();
    // Just after sunset: the sun is under the horizon, the tail is lit.
    let after = DAY_PORTION + (1.0 - DAY_PORTION) * 0.02;
    assert!(sun_elevation(after) < 0.0);
    set_tick(&mut app, tick_at(after));
    let world = app.world_mut();
    let (t, d) = world
        .query_filtered::<(&Transform, &DirectionalLight), With<Sun>>()
        .single(world)
        .unwrap();
    assert!(d.illuminance > 0.0, "the sky went black at sunset");
    assert!(
        d.illuminance < lux::DIRECT_SUNLIGHT * rig::TWILIGHT_TAIL + 1.0,
        "the tail is brighter than it claims: {}",
        d.illuminance
    );
    let fwd = t.rotation * Vec3::NEG_Z;
    assert!(
        fwd.y < 0.0,
        "a lit twilight sun points up from below the horizon: {fwd:?}"
    );
    assert!(!d.shadows_enabled, "a sun under the horizon casts shadows");
    assert_eq!(
        rig::sun_lux(DAY_PORTION + (1.0 - DAY_PORTION) * 0.5),
        0.0,
        "the tail is still lit at midnight"
    );
}

// ── The capture probe's clock (capture clock v0) ─────────────────────────
//
// The defect these gate: a capture shard boots at tick 0 and the probe fires
// whenever the client finished building and settling, so the sun's height was
// a function of how long `cargo` took — and every frame a visual judge has
// ever scored was taken below the band the rig is authored for.

/// `ART.md` §1's measured band: shadows in the reference run 1.5–2× the
/// height of what casts them, which is a sun between these.
const BAND_LO: f32 = 30.0 * std::f32::consts::PI / 180.0;
const BAND_HI: f32 = 40.0 * std::f32::consts::PI / 180.0;

#[test]
fn the_inverse_round_trips_through_the_sims_own_map() {
    // `tick_at_frac` is now shared by the code and this file, so it may not
    // be checked by agreeing with itself: every case goes back through
    // `sim_core::world::day_frac`, which is the forward map and not ours.
    for want in [0.0, 0.1, CAPTURE_DAY_FRAC, 0.5, DAY_PORTION, 0.85, 0.99] {
        let got = day_frac(tick_at(want));
        assert!(
            (got - want).abs() < 2.0 / DAY_TICKS as f32,
            "tick_at_frac({want}) round-trips to {got}"
        );
    }
}

#[test]
fn the_capture_pin_is_the_register_the_rig_is_authored_for() {
    // Not a number picked for a picture: it is the one fraction at which the
    // arch returns the authored elevation and full daylight exactly.
    let elev = sun_elevation(CAPTURE_DAY_FRAC);
    assert!(
        (elev - RIG_SUN_ELEVATION).abs() < 1e-6,
        "the pin must be the authored elevation, got {elev}"
    );
    assert!(
        (rig::daylight(CAPTURE_DAY_FRAC) - 1.0).abs() < 1e-6,
        "the pin must be full daylight"
    );
    assert!(
        (BAND_LO..=BAND_HI).contains(&elev),
        "{}° is outside ART.md §1's 30–40° band",
        elev.to_degrees()
    );
    // And the pinned tick really lands there, through the sim's forward map.
    let f = day_frac(DayPin::capture().tick(0.0));
    assert!(
        (f - CAPTURE_DAY_FRAC).abs() < 2.0 / DAY_TICKS as f32,
        "the pinned tick reads {f}, wanted {CAPTURE_DAY_FRAC}"
    );
}

#[test]
fn a_pinned_clock_does_not_move_with_the_build_time() {
    let pinned = DayPin::capture();
    let live = DayPin::default();
    // The whole point: whatever the estimate says, the pinned hour is one
    // hour. Swept across a full day, including the negatives `max(0.0)`
    // clamps and the wrap at DAY_TICKS.
    let probe = [
        -5.0, 0.0, 1.0, 2_200.0, 5_000.0, 40_500.0, 81_000.0, 162_000.0,
    ];
    for t in probe {
        assert_eq!(
            pinned.tick(t),
            pinned.tick(0.0),
            "the pin moved at estimate {t}"
        );
    }
    // ...and the test is not vacuous: unpinned, the same sweep does move.
    assert_ne!(
        live.tick(0.0),
        live.tick(40_500.0),
        "an unpinned clock must still follow the server"
    );
}

#[test]
fn the_unpinned_probe_shot_below_the_band_and_that_is_the_defect() {
    // Measured on this tree, and the reason the pin exists. A capture shard
    // starts at tick 0; the probe fires after the build and the settle.
    let at = |tick: u64| sun_elevation(day_frac(tick));
    // Measured under the 80-minute cycle spoken 2026-08-15. The figures in
    // the right margin were 24.5 / 27.3 / 30.4 under the 45-minute one, and
    // **boot barely moved** — `DAY_PHASE_TICKS` was re-derived with
    // `DAY_TICKS` rather than left behind, so tick zero still lands at the
    // same hour. What shrank is the SPREAD: a fixed build window is a
    // smaller slice of a longer cycle, so the sun climbs less while cargo
    // works.
    let boot = at(0); // 24.7°
    let typical = at(2_200); // 26.0° — what the visual judge measured, then
    let slow = at(5_000); // 27.6° — a slower box
    for (name, e) in [("boot", boot), ("typical", typical)] {
        assert!(
            e < BAND_LO,
            "{name} shot at {}°, which this gate exists because it is below the band",
            e.to_degrees()
        );
    }
    // Monotonically rising across the window, so a slower box scored a
    // brighter frame — the frame was a function of the box.
    assert!(boot < typical && typical < slow);
    // **The threshold is scaled, not re-picked.** The defect this gate holds
    // is that the frame was a function of how long the box took, and that is
    // the ORDERING above; the magnitude is a property of the cycle length and
    // moves whenever the operator speaks it. 5° at `DAY_TICKS = 81_000`
    // becomes 5 × 81_000/144_000 = 2.81° at 80 minutes, and the measurement
    // is 2.88°. Written as the scaling so the next cycle change moves it
    // arithmetically instead of reddening a gate about something else.
    let floor = 5.0_f32.to_radians() * 81_000.0 / DAY_TICKS as f32;
    assert!(
        slow - boot > floor,
        "the unpinned swing was {}°, floor {}°",
        (slow - boot).to_degrees(),
        floor.to_degrees()
    );
    // The pin answers all of it.
    let pinned = sun_elevation(day_frac(DayPin::capture().tick(0.0)));
    assert!((BAND_LO..=BAND_HI).contains(&pinned));
}

#[test]
fn the_pin_reaches_the_sun_and_the_ambient() {
    // System level, on the entities `day_night` actually writes: a pinned run
    // draws the same sky at two ticks half a day apart.
    // Named `probe`, not `app` — the local would shadow the `app()` helper
    // the second half of this test needs.
    let mut probe = app_pinned(DayPin::capture());
    let read = |app: &mut App| {
        let world = app.world_mut();
        let (t, d) = world
            .query_filtered::<(&Transform, &DirectionalLight), With<Sun>>()
            .single(world)
            .unwrap();
        (t.rotation, d.illuminance, d.shadows_enabled)
    };
    set_tick(&mut probe, 0);
    let a = read(&mut probe);
    set_tick(&mut probe, 40_500);
    let b = read(&mut probe);
    assert_eq!(a, b, "a pinned capture run drew two different skies");
    assert!(
        (a.1 - lux::DIRECT_SUNLIGHT).abs() < 1.0,
        "the pinned run is full sun, got {}",
        a.1
    );
    assert!(a.2, "the pinned run casts shadows");

    // Unpinned, the same two ticks are day and night — so the assertion
    // above is about the pin and not about `day_night` being inert.
    let mut live = app();
    set_tick(&mut live, 0);
    let c = read(&mut live);
    set_tick(&mut live, 40_500);
    let d = read(&mut live);
    assert_ne!(c, d, "an unpinned run must still follow the server's clock");
}

/// **The player's SHADOWS row survives the next sunrise.**
///
/// `day_night` writes `shadows_enabled` every frame because the sun has to go
/// dark at night — so it is the ONE writer of that field, and the settings row
/// is ANDed in here rather than written by `quality::apply`. Two systems
/// writing one field is `CLAUDE.md`'s clean-merge-that-is-not-correct: both
/// halves are right alone, git merges them without a conflict, and whichever
/// ran second would win. The symptom would be a player who turned shadows off
/// and found them back at dawn, with nothing red anywhere.
#[test]
fn the_sun_obeys_the_settings_row_at_every_hour() {
    let mut app = app();
    // Noon, shadows on: the baseline every other assertion here rests on.
    set_tick(&mut app, tick_at(DAY_PORTION * 0.5));
    assert!(
        sun_casts(&mut app),
        "the noon sun must cast with the row on"
    );

    app.world_mut()
        .resource_mut::<client::render::Settings>()
        .gfx
        .shadows = false;
    set_tick(&mut app, tick_at(DAY_PORTION * 0.5));
    assert!(
        !sun_casts(&mut app),
        "the SHADOWS row is off and the noon sun is still casting — the row \
         does nothing"
    );

    // Through a night and back into daylight: the hour must not restore it.
    set_tick(&mut app, tick_at(DAY_PORTION + (1.0 - DAY_PORTION) * 0.5));
    assert!(!sun_casts(&mut app), "a sun under the ground casts nothing");
    set_tick(&mut app, tick_at(DAY_PORTION * 0.25));
    assert!(
        !sun_casts(&mut app),
        "the next morning turned the player's shadows back on"
    );

    // And back on is back on, at an hour that has daylight in it.
    app.world_mut()
        .resource_mut::<client::render::Settings>()
        .gfx
        .shadows = true;
    set_tick(&mut app, tick_at(DAY_PORTION * 0.25));
    assert!(
        sun_casts(&mut app),
        "turning the row back on must restore it"
    );
}

fn sun_casts(app: &mut App) -> bool {
    let world = app.world_mut();
    world
        .query_filtered::<&DirectionalLight, With<Sun>>()
        .single(world)
        .unwrap()
        .shadows_enabled
}

/// The exposure opens around sunrise and sunset and nowhere else: noon is
/// the measured `DAY_EV100` and so is the night the ambient was tuned
/// against, while the sun a few degrees up gets the full lift.
#[test]
fn the_eye_opens_at_dusk_and_only_at_dusk() {
    use rig::{exposure_ev100, DAY_EV100, TWILIGHT_OPEN_STOPS};
    let noon = DAY_PORTION * 0.5;
    let midnight = DAY_PORTION + (1.0 - DAY_PORTION) * 0.5;
    assert_eq!(exposure_ev100(noon), DAY_EV100, "noon moved");
    assert_eq!(exposure_ev100(midnight), DAY_EV100, "the night moved");
    assert_eq!(
        exposure_ev100(DAY_PORTION * 0.25),
        DAY_EV100,
        "the morning moved"
    );
    // `/time dawn` and `/time dusk`: 20‰ of the cycle inside the day.
    for frac in [0.02, DAY_PORTION - 0.02] {
        let ev = exposure_ev100(frac);
        assert!(
            (ev - (DAY_EV100 - TWILIGHT_OPEN_STOPS)).abs() < 1e-4,
            "at {frac} the sun is {} up and the exposure is {ev}",
            sun_elevation(frac)
        );
    }
    // And it never opens further than that, or closes past the day's.
    for i in 0..=1000 {
        let ev = exposure_ev100(i as f32 / 1000.0);
        assert!((DAY_EV100 - TWILIGHT_OPEN_STOPS - 1e-4..=DAY_EV100).contains(&ev));
    }
}

/// The disk never draws past `SUN_DISK_PEAK`, and that is under the ~4096
/// where TAA's half-float history rounds `c / (1 + c)` to exactly 1.0 (the
/// sun flickered under bloom). A sun dim enough keeps the full intensity.
#[test]
fn the_sun_disk_stays_under_what_taa_can_hold() {
    use bevy::camera::Exposure;
    use bevy::light::SunDisk;
    use rig::{exposure_ev100, sun_disk_intensity, sun_lux, SUN_DISK_INTENSITY, SUN_DISK_PEAK};
    let half = SunDisk::EARTH.angular_size * 0.5;
    let solid_angle = std::f32::consts::PI * half * half;
    let mut capped = false;
    for i in 0..=1000 {
        let frac = i as f32 / 1000.0;
        let ev = exposure_ev100(frac);
        let lit = lux::DIRECT_SUNLIGHT * sun_lux(frac);
        let k = sun_disk_intensity(lit, ev);
        let drawn = lit / solid_angle * k * Exposure { ev100: ev }.exposure();
        assert!(
            drawn <= SUN_DISK_PEAK * 1.0001,
            "at {frac} the disk is {drawn}"
        );
        assert!(k <= SUN_DISK_INTENSITY);
        capped |= k < SUN_DISK_INTENSITY;
    }
    assert!(capped, "noon should be over the peak uncapped");
    assert_eq!(sun_disk_intensity(1.0, rig::DAY_EV100), SUN_DISK_INTENSITY);
}
