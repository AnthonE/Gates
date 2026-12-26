//! The audio model's gate. **Code tier**: no `render` feature, no GPU, no
//! sound card, no clock.
//!
//! This is the whole of what watches `crate::sound`, and it is deliberately
//! the same posture `tests/ui.rs` has: a mixer and a synthesizer are pure
//! arithmetic, so the thing that checks them must not need a window. What it
//! cannot see is whether the bank sounds like anything — `NOW.md` carries that
//! as the honest gap, and `CLAUDE.md`'s beige-smear entry is why it is written
//! down rather than papered over with a statistic.
//!
//! The synthesis assertions are **structural before statistical**, which is
//! the rule the same entry states for frames: a cue is checked for being a
//! sound at all (energy, no clipping, no click at either end, a continuous
//! loop seam) before any number about it is read.

use client::sound::birds::Birds;
use client::sound::hiss::Hisses;
use client::sound::mixer::{Mixer, Request};
use client::sound::music::{self, Director, Mode, Tier, Track};
use client::sound::steps::{remote, surface_cue, Steps, STRIDE_M};
use client::sound::synth;
use client::sound::{falloff, hiss, hit, hurt};
use client::sound::{
    Bus, Cue, Mix, CUES, CUE_COUNT, CUE_QUEUE_CAP, MAX_AUDIBLE_M, MAX_SAME_CUE, RESERVE_PRIORITY,
    SAMPLE_RATE, STARTS_PER_FRAME, VOICE_CAP, VOICE_RESERVE,
};
use sim_core::collide::Part;

const AT_ORIGIN: [f32; 3] = [0.0, 0.0, 0.0];

// ---------------------------------------------------------------------------
// The table itself.
// ---------------------------------------------------------------------------

/// The one mistake that would silently shift every table in the module by one:
/// a cue added to the enum and forgotten in `Cue::ALL`.
#[test]
fn cue_table_is_dense_and_in_order() {
    assert_eq!(Cue::ALL.len(), CUE_COUNT, "Cue::ALL is not CUE_COUNT long");
    assert_eq!(CUES.len(), CUE_COUNT, "CUES is not CUE_COUNT long");
    for (i, cue) in Cue::ALL.iter().enumerate() {
        assert_eq!(
            cue.idx(),
            i,
            "{cue:?} sits at index {i} of Cue::ALL but its discriminant is {}",
            cue.idx()
        );
    }
}

/// `MAX_AUDIBLE_M` is the table's own ceiling: the cull, the AOI arithmetic
/// and the reference's published radii are all stated against it, so a row
/// that carried further would be a row the rest of the model does not know
/// about. It used to be the number `render/audio.rs`'s spatial scale was
/// derived from, too; the engine pans now and that half is gone.
#[test]
fn no_cue_carries_past_max_audible() {
    for cue in Cue::ALL {
        let d = cue.def();
        assert!(
            d.radius_m <= MAX_AUDIBLE_M,
            "{cue:?} carries {} m, past MAX_AUDIBLE_M = {MAX_AUDIBLE_M}",
            d.radius_m
        );
    }
    // The `SPATIAL_SCALE · (MAX_AUDIBLE_M + EAR_GAP_M) < 1` relation this
    // test also held retired with rodio's pan (audio engine v0).
}

/// Signal cues must not wobble: a symbol that changes pitch every time takes
/// longer to learn than one that does not.
#[test]
fn interface_cues_do_not_vary_in_pitch() {
    for cue in [Cue::Hit, Cue::CraftDone, Cue::Refused, Cue::UiClick] {
        assert_eq!(
            cue.pitch_var(),
            0.0,
            "{cue:?} is a symbol and must not drift"
        );
    }
    for cue in [Cue::StepGrass, Cue::ImpactWood] {
        assert!(cue.pitch_var() > 0.0, "{cue:?} is diegetic and should vary");
    }
}

/// **A cue that cannot vary in pitch and cannot vary in position must not be
/// able to start twice in one frame.** Identical samples summed in a mixer
/// ADD rather than blend — four in-phase copies of the 2 kHz hitmarker is four
/// times the amplitude, straight into the limiter — and neither pitch jitter
/// nor a different emitter position is there to decorrelate them. So a
/// non-positional, non-varying cue needs a non-zero cooldown, and this is the
/// rule rather than four remembered special cases.
///
/// `Death` is the exemption and it states its own reason: you die once.
///
/// **The other exemption is `mixer_started`, and it was written as `is_bed`
/// until the music landed** — which is the same rule stated too narrowly. The
/// hazard here is *two starts in one frame*, and the only thing that can
/// start two of anything in a frame is the mixer; a cue it refuses outright
/// (`Cue::mixer_started` — the beds and the nine music pieces) is owned by a
/// render system that holds exactly one voice, and `music::Director::tick`
/// returns at most one piece per call by construction.
#[test]
fn stackable_cues_carry_a_cooldown() {
    for cue in Cue::ALL {
        let d = cue.def();
        if d.positional || cue.pitch_var() > 0.0 || cue == Cue::Death || !cue.mixer_started() {
            continue;
        }
        assert!(
            d.cooldown_ms > 0,
            "{cue:?} is non-positional with no pitch variation and no cooldown - \
             two of them in one frame are the same waveform at twice the amplitude"
        );
    }
}

// ---------------------------------------------------------------------------
// Falloff and the mix.
// ---------------------------------------------------------------------------

/// The property the whole cull rests on: the law is exactly zero at the
/// radius, so a source crossing it fades rather than clicking.
#[test]
fn falloff_reaches_zero_at_the_radius() {
    assert_eq!(falloff(0.0, 40.0), 1.0);
    assert_eq!(falloff(40.0, 40.0), 0.0);
    assert_eq!(falloff(41.0, 40.0), 0.0);
    // Monotone all the way in.
    let mut prev = 1.1f32;
    for i in 0..=40 {
        let g = falloff(i as f32, 40.0);
        assert!(g < prev, "falloff rose at {i} m");
        prev = g;
    }
    // A zero radius is a cue that carries nowhere, not one that carries
    // everywhere — the difference between a silent bug and a deafening one.
    assert_eq!(falloff(0.0, 0.0), 0.0);
}

#[test]
fn master_scales_every_bus_and_silences_at_zero() {
    let mix = Mix {
        master: 0.5,
        game: 0.5,
        ambience: 1.0,
        music: 0.2,
        steps: 0.4,
        interface: 0.0,
    };
    assert_eq!(mix.bus_gain(Bus::Game), 0.25);
    assert_eq!(mix.bus_gain(Bus::Ambience), 0.5);
    assert_eq!(mix.bus_gain(Bus::Music), 0.1);
    assert_eq!(mix.bus_gain(Bus::Steps), 0.2);
    assert_eq!(mix.bus_gain(Bus::Interface), 0.0);
    let silent = Mix {
        master: 0.0,
        ..Mix::default()
    };
    assert_eq!(silent.bus_gain(Bus::Game), 0.0);
    assert_eq!(silent.bus_gain(Bus::Ambience), 0.0);
}

/// The FOOTSTEPS slider moves every boot, yours and everyone else's, and
/// nothing else: a muted steps bus starts no step and still starts a hit.
#[test]
fn the_steps_bus_is_every_footstep_and_only_them() {
    for cue in [
        Cue::StepGrass,
        Cue::RemoteStepRock,
        Cue::StepWood,
        Cue::RemoteStepMetal,
        Cue::Land,
        Cue::RemoteBrush,
    ] {
        assert_eq!(cue.def().bus, Bus::Steps, "{cue:?}");
    }
    for cue in [Cue::Swing, Cue::ShotGun, Cue::Hit, Cue::Howl] {
        assert_eq!(cue.def().bus, Bus::Game, "{cue:?}");
    }
    assert_eq!(Cue::UiClick.def().bus, Bus::Interface);
    let mix = Mix {
        steps: 0.0,
        ..Mix::default()
    };
    let mut m = Mixer::new();
    m.push(Request::own(Cue::StepGrass));
    m.push(Request::own(Cue::Hit));
    let started = m.tick(16.0, AT_ORIGIN, 0, &mix);
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].cue, Cue::Hit);
}

/// A muted bus must not merely be inaudible — it must not consume a voice,
/// because a player who turned the sound down has not agreed to keep paying
/// `VOICE_CAP` for it.
#[test]
fn a_silenced_master_starts_nothing() {
    let mut m = Mixer::new();
    let mix = Mix {
        master: 0.0,
        ..Mix::default()
    };
    for _ in 0..4 {
        m.push(Request::own(Cue::Hit));
    }
    assert!(m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty());
}

// ---------------------------------------------------------------------------
// The mixer's four bounds.
// ---------------------------------------------------------------------------

#[test]
fn frame_budget_is_a_hard_cap() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    // Distinct cues, because one cue would be stopped by its own cooldown and
    // this is testing the budget, not the cooldown.
    for cue in [
        Cue::Hit,
        Cue::Gather,
        Cue::CraftDone,
        Cue::UiClick,
        Cue::Refused,
        Cue::Hurt,
        Cue::Swing,
    ] {
        m.push(Request::own(cue));
    }
    let n = m.tick(16.0, AT_ORIGIN, 0, &mix).len();
    assert_eq!(n, STARTS_PER_FRAME, "the frame budget was not the cap");
}

/// Full at [`VOICE_CAP`] for the small sounds; the cues that matter most
/// (`RESERVE_PRIORITY` and up) have [`VOICE_RESERVE`] more, and past that
/// nothing starts. Nothing already sounding is ever asked to stop.
#[test]
fn the_voice_cap_refuses_rather_than_steals() {
    let mix = Mix::default();
    let ask = |m: &mut Mixer| {
        for cue in [Cue::Hit, Cue::Gather, Cue::CraftDone, Cue::UiClick] {
            m.push(Request::own(cue));
        }
    };
    let heard = |m: &mut Mixer, live| -> Vec<Cue> {
        m.tick(16.0, AT_ORIGIN, live, &mix)
            .iter()
            .map(|s| s.cue)
            .collect()
    };
    // The bulk is full: the hitmarker, the craft chime and the gather tick
    // get in, the click does not.
    let mut m = Mixer::new();
    ask(&mut m);
    assert_eq!(
        heard(&mut m, VOICE_CAP),
        [Cue::Hit, Cue::CraftDone, Cue::Gather]
    );
    assert!(Cue::UiClick.def().priority < RESERVE_PRIORITY);

    // The reserve is full too: nothing starts.
    let mut m = Mixer::new();
    ask(&mut m);
    assert!(heard(&mut m, VOICE_CAP + VOICE_RESERVE).is_empty());

    // One slot of the reserve free: exactly the most important one.
    let mut m = Mixer::new();
    ask(&mut m);
    assert_eq!(heard(&mut m, VOICE_CAP + VOICE_RESERVE - 1), [Cue::Hit]);
}

/// One cue repeated cannot take the pool: past [`MAX_SAME_CUE`] of it
/// sounding, the next is refused and another cue still starts.
#[test]
fn one_cue_cannot_take_the_pool() {
    let mix = Mix::default();
    let mut m = Mixer::new();
    let mut live = [0u8; CUE_COUNT];
    live[Cue::Blast.idx()] = MAX_SAME_CUE;
    m.set_live_of(live);
    m.push(Request::at(Cue::Blast, [30.0, 0.0, 0.0]));
    m.push(Request::at(Cue::RemoteReload, [5.0, 0.0, 0.0]));
    let heard: Vec<Cue> = m
        .tick(16.0, AT_ORIGIN, MAX_SAME_CUE as usize, &mix)
        .iter()
        .map(|s| s.cue)
        .collect();
    assert_eq!(heard, [Cue::RemoteReload]);
}

#[test]
fn the_queue_is_bounded_and_says_so() {
    let mut m = Mixer::new();
    for _ in 0..(CUE_QUEUE_CAP + 9) {
        m.push(Request::own(Cue::Hit));
    }
    assert_eq!(m.queued(), CUE_QUEUE_CAP, "the queue grew past its cap");
    assert_eq!(m.dropped, 9, "dropped requests were not counted");
}

#[test]
fn a_cue_on_cooldown_does_not_retrigger() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    let cool = Cue::StepGrass.def().cooldown_ms as f32;

    m.push(Request::own(Cue::StepGrass));
    assert_eq!(m.tick(16.0, AT_ORIGIN, 0, &mix).len(), 1);
    // Immediately again: refused.
    m.push(Request::own(Cue::StepGrass));
    assert!(m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty());
    // After the cooldown has run down: allowed.
    m.push(Request::own(Cue::StepGrass));
    assert_eq!(m.tick(cool, AT_ORIGIN, 0, &mix).len(), 1);
}

// ---------------------------------------------------------------------------
// The ordering that makes the budget mean something.
// ---------------------------------------------------------------------------

/// The bug this ordering exists to prevent: cull BEFORE budget, or a hundred
/// inaudible cues from across the island spend the frame and silence the axe
/// in your hands.
#[test]
fn distant_cues_do_not_spend_the_budget() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    let far = [10_000.0, 0.0, 0.0];
    for _ in 0..CUE_QUEUE_CAP - 1 {
        m.push(Request::at(Cue::TreeFall, far));
    }
    m.push(Request::own(Cue::Swing));
    let starts = m.tick(16.0, AT_ORIGIN, 0, &mix);
    assert_eq!(starts.len(), 1, "an inaudible crowd took the frame");
    assert_eq!(starts[0].cue, Cue::Swing);
}

/// When the budget does bind, the loud-and-important survive.
#[test]
fn priority_decides_who_is_heard() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    // Six own-facts, four slots. Death (8) and Hurt (7) outrank the rest.
    for cue in [
        Cue::StepRock,
        Cue::Swing,
        Cue::Death,
        Cue::UiClick,
        Cue::Hurt,
        Cue::Gather,
    ] {
        m.push(Request::own(cue));
    }
    let heard: Vec<Cue> = m
        .tick(16.0, AT_ORIGIN, 0, &mix)
        .iter()
        .map(|s| s.cue)
        .collect();
    assert_eq!(heard.len(), STARTS_PER_FRAME);
    assert_eq!(heard[0], Cue::Death, "death did not win the frame");
    assert_eq!(heard[1], Cue::Hurt);
    assert!(
        !heard.contains(&Cue::StepRock),
        "a footstep outranked something that mattered"
    );
}

/// Ties on priority break on distance, so the near tree is the one you hear
/// first — and when the budget bites, the far one is what it drops.
#[test]
fn nearer_wins_a_tie() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    // Pushed far-first on purpose: queue order is the LAST tie-break, so a
    // near source arriving third must still be chosen first.
    for d in [80.0f32, 8.0, 40.0] {
        m.push(Request::at(Cue::TreeFall, [d, 0.0, 0.0]));
    }
    let gains: Vec<f32> = m
        .tick(16.0, AT_ORIGIN, 0, &mix)
        .iter()
        .map(|s| s.gain)
        .collect();
    // `TreeFall` has no cooldown — a forest being cleared is meant to be
    // audible — so all three fit inside the frame budget, in distance order.
    assert_eq!(gains.len(), 3);
    assert!(
        gains[0] > gains[1] && gains[1] > gains[2],
        "the trees were not chosen nearest-first: {gains:?}"
    );
}

/// A cooldown that only bound between frames would let four footsteps
/// requested in one frame all start together — which is a 90 ms cooldown that
/// three of them never had to pass. This is the assertion that found it.
///
/// **Per row.** A row that is a second voice of another (`Cue::lead`: only
/// `HurtAgain`, of `Hurt`) starts beside it in the same frame, which is the
/// whole of how two blows are two voices; asked twice, each row is still one.
#[test]
fn a_cooldown_binds_within_one_frame() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    for _ in 0..4 {
        m.push(Request::own(Cue::StepGrass));
    }
    assert_eq!(
        m.tick(16.0, AT_ORIGIN, 0, &mix).len(),
        1,
        "a cue with a cooldown started more than once in one frame"
    );
    // And they were refused by the cooldown, not starved of a voice: the pool
    // was empty and the frame budget was untouched.
    assert_eq!(m.starved, 0, "a cooldown refusal was counted as starvation");

    let mut m = Mixer::new();
    for cue in [Cue::Hurt, Cue::Hurt, Cue::HurtAgain, Cue::HurtAgain] {
        m.push(Request::own(cue));
    }
    let heard: Vec<Cue> = m
        .tick(16.0, AT_ORIGIN, 0, &mix)
        .iter()
        .map(|s| s.cue)
        .collect();
    assert_eq!(
        heard,
        [Cue::Hurt, Cue::HurtAgain],
        "each hurt row starts once a frame, and the two rows start together"
    );
    assert_eq!(m.starved, 0, "a cooldown refusal was counted as starvation");
}

/// **A positional cue's cooldown is its source's.** Two players stepping on
/// the same ground in one frame are two steps — a squad can be counted by
/// ear — while one body asking twice is still one.
#[test]
fn two_bodies_on_one_surface_are_two_steps() {
    let mix = Mix::default();
    let mut m = Mixer::new();
    m.push(Request::at(Cue::RemoteStepGrass, [6.0, 0.0, 0.0]));
    m.push(Request::at(Cue::RemoteStepGrass, [6.5, 0.0, 0.0]));
    m.push(Request::at(Cue::RemoteStepGrass, [-6.0, 0.0, 4.0]));
    let at: Vec<_> = m
        .tick(16.0, AT_ORIGIN, 0, &mix)
        .iter()
        .map(|s| s.at)
        .collect();
    assert_eq!(at, [Some([6.0, 0.0, 0.0]), Some([-6.0, 0.0, 4.0])]);
    assert_eq!(m.starved, 0);

    // The next frame, inside the cooldown: the first body is held, a third
    // body is not.
    m.push(Request::at(Cue::RemoteStepGrass, [6.2, 0.0, 0.0]));
    m.push(Request::at(Cue::RemoteStepGrass, [0.0, 0.0, 12.0]));
    let at: Vec<_> = m
        .tick(16.0, AT_ORIGIN, 0, &mix)
        .iter()
        .map(|s| s.at)
        .collect();
    assert_eq!(at, [Some([0.0, 0.0, 12.0])]);
}

/// The reference's own bug, refused rather than reproduced: placement effects
/// that fired at the world origin instead of at the socket
/// (`reference/AUDIO.md` §6). A positional cue with no position is a caller
/// bug, and playing it at (0,0,0) would be a lie about where it happened.
#[test]
fn a_positional_cue_with_no_position_is_refused() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    m.push(Request::own(Cue::TreeFall));
    assert!(m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty());
    assert_eq!(m.dropped, 1, "the caller bug was not counted");
}

/// Two runs over identical frames must pick identical voices at identical
/// rates. Not a nicety: it is what makes every assertion above reproducible,
/// and it is the property the pitch variation could most easily have broken.
#[test]
fn the_mixer_is_deterministic() {
    let run = || {
        let mut m = Mixer::new();
        let mix = Mix::default();
        let mut log = Vec::new();
        for frame in 0..60 {
            m.push(Request::own(Cue::StepGrass));
            m.push(Request::at(Cue::ImpactWood, [frame as f32, 0.0, 3.0]));
            for s in m.tick(16.0, AT_ORIGIN, 0, &mix) {
                log.push((s.cue, s.gain.to_bits(), s.speed.to_bits()));
            }
        }
        log
    };
    let a = run();
    let b = run();
    assert!(!a.is_empty(), "the deterministic run heard nothing");
    assert_eq!(a, b, "two identical runs produced different voices");
}

/// Pitch variation must stay well clear of zero — a rate at or below zero is
/// a voice that never ends and holds a `VOICE_CAP` slot for the process's life.
#[test]
fn playback_rates_stay_sane() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    let mut seen = 0;
    for _ in 0..400 {
        m.push(Request::own(Cue::StepLitter));
        for s in m.tick(200.0, AT_ORIGIN, 0, &mix) {
            assert!(
                s.speed > 0.25 && s.speed < 4.0,
                "playback rate {} is out of range",
                s.speed
            );
            assert!(
                s.gain > 0.0 && s.gain <= 1.0,
                "gain {} out of range",
                s.gain
            );
            seen += 1;
        }
    }
    assert!(seen > 100, "only {seen} voices started over 400 frames");
}

// ---------------------------------------------------------------------------
// Footsteps.
// ---------------------------------------------------------------------------

#[test]
fn the_surface_comes_from_the_dominant_splat_channel() {
    // `terrain::splat`'s channel order: [sand, grass, forest floor, rock].
    assert_eq!(surface_cue([200, 30, 20, 5], false, 0.0), Cue::StepSand);
    assert_eq!(surface_cue([30, 200, 20, 5], false, 0.0), Cue::StepGrass);
    assert_eq!(surface_cue([30, 20, 200, 5], false, 0.0), Cue::StepLitter);
    assert_eq!(surface_cue([30, 20, 5, 200], false, 0.0), Cue::StepRock);
    // Under the snow that lies all year, the snow is the ground.
    assert_eq!(surface_cue([30, 20, 5, 200], false, 1.0), Cue::StepSnow);
    assert_eq!(surface_cue([30, 200, 20, 5], false, 0.49), Cue::StepGrass);
    // Below the waterline the ground does not get a vote.
    assert_eq!(surface_cue([30, 20, 5, 200], true, 1.0), Cue::StepWater);
}

#[test]
fn cadence_is_distance_not_time() {
    let mut s = Steps::default();
    // The first sample only establishes the origin.
    assert!(s.sample([0.0, 0.0, 0.0], true, 0.016).is_none());
    // Walk one stride in one-tenth-stride hops at a walking pace.
    let hop = STRIDE_M / 10.0;
    let dt = hop / 3.0; // 3 m/s, comfortably over STEP_MIN_SPEED
    let mut steps = 0;
    for i in 1..=40 {
        if s.sample([hop * i as f32, 0.0, 0.0], true, dt).is_some() {
            steps += 1;
        }
    }
    assert_eq!(steps, 4, "four strides of ground did not make four steps");
}

/// A sprint lengthens the stride instead of quickening the steps: at a fixed
/// stride a sprint fired 6.5 recorded steps a second and they piled up.
#[test]
fn a_sprint_lengthens_the_stride_not_the_cadence() {
    let per_second = |speed: f32| {
        let mut s = Steps::default();
        s.sample([0.0, 0.0, 0.0], true, 0.016);
        let steps = (1..=625)
            .filter(|i| {
                s.sample([speed * 0.016 * *i as f32, 0.0, 0.0], true, 0.016)
                    .is_some()
            })
            .count();
        steps as f32 / 10.0
    };
    let walk = per_second(sim_core::movement::WALK_SPEED);
    let sprint = per_second(sim_core::movement::SPRINT_SPEED);
    assert!(sprint < 4.0, "a sprint is {sprint} steps a second");
    assert!(
        sprint >= walk * 0.9,
        "a sprint ({sprint}/s) is slower than a walk ({walk}/s)"
    );
}

#[test]
fn standing_still_and_falling_are_both_silent() {
    let mut s = Steps::default();
    s.sample([0.0, 0.0, 0.0], true, 0.016);
    // Standing: under the minimum speed.
    for _ in 0..120 {
        assert!(s.sample([0.001, 0.0, 0.0], true, 0.016).is_none());
    }
    // Airborne across four metres, then landing: no banked burst.
    let mut s = Steps::default();
    s.sample([0.0, 0.0, 0.0], false, 0.016);
    for i in 1..=40 {
        assert!(
            s.sample([0.1 * i as f32, 5.0, 0.0], false, 0.016).is_none(),
            "a jump made a footstep"
        );
    }
    assert!(
        s.sample([4.05, 0.0, 0.0], true, 0.016).is_none(),
        "landing released a banked step"
    );
}

/// A hitch that covered ten metres must not buy eleven footsteps once the
/// frames come back.
#[test]
fn a_frame_hitch_does_not_buy_a_burst() {
    let mut s = Steps::default();
    s.sample([0.0, 0.0, 0.0], true, 0.016);
    assert!(s.sample([10.0, 0.0, 0.0], true, 0.5).is_some());
    // At most one stride is banked, so a stationary frame after it produces
    // nothing (it is under the speed floor) and one more stride produces one.
    let mut extra = 0;
    for i in 1..=4 {
        if s.sample([10.0 + 0.2 * i as f32, 0.0, 0.0], true, 0.05)
            .is_some()
        {
            extra += 1;
        }
    }
    assert!(extra <= 1, "a hitch banked {extra} extra steps");
}

/// A new world, a respawn or a teleport must not be measured as ground
/// covered.
#[test]
fn reset_forgets_the_previous_world() {
    let mut s = Steps::default();
    s.sample([0.0, 0.0, 0.0], true, 0.016);
    s.reset();
    assert!(
        s.sample([900.0, 0.0, 900.0], true, 0.016).is_none(),
        "a teleport was heard as a footstep"
    );
}

// ---------------------------------------------------------------------------
// Remote footsteps (`NOW.md` §0x item 6): the local family's positional
// twins. The odometer half is the SAME `Steps` gated above — a remote body
// carries its own instance — so what is new here is the mapping, the table
// row, and the mixer treating the cue as a place in the world.
// ---------------------------------------------------------------------------

/// Every surface has a remote twin, the twin is the same sound byte for
/// byte, and what differs is exactly what should: positional at the body,
/// outranking your own feet, on the step family's own radius.
#[test]
fn a_remote_step_is_the_same_boot_on_the_same_ground() {
    let pairs = [
        (Cue::StepSand, Cue::RemoteStepSand),
        (Cue::StepGrass, Cue::RemoteStepGrass),
        (Cue::StepLitter, Cue::RemoteStepLitter),
        (Cue::StepRock, Cue::RemoteStepRock),
        (Cue::StepWater, Cue::RemoteStepWater),
        (Cue::StepWood, Cue::RemoteStepWood),
        (Cue::StepConcrete, Cue::RemoteStepConcrete),
        (Cue::StepMetal, Cue::RemoteStepMetal),
        (Cue::StepSnow, Cue::RemoteStepSnow),
    ];
    for (local, far) in pairs {
        assert_eq!(remote(local), far, "{local:?} maps to the wrong twin");
        // The ground decides what a step sounds like, not whose boot it is.
        assert_eq!(
            synth::wav(local),
            synth::wav(far),
            "{far:?} is not {local:?}'s own waveform"
        );
        let (l, f) = (local.def(), far.def());
        assert!(f.positional, "{far:?} is an own-fact - it must be a place");
        assert!(!l.positional, "{local:?} grew a position");
        assert_eq!(
            f.radius_m, l.radius_m,
            "the two step families drifted on how far a boot carries"
        );
        assert_eq!(f.gain, l.gain, "the two step families drifted on gain");
        assert!(
            f.priority > l.priority,
            "another player's step is the sound that decides fights - it must \
             outrank your own feet"
        );
        assert!(far.pitch_var() > 0.0, "{far:?} is diegetic and must vary");
    }
    // The mapping is closed over the step family: a non-step cue has no
    // twin and passes through unchanged.
    assert_eq!(remote(Cue::Swing), Cue::Swing);
}

/// The swing has a remote twin on the footsteps' rule: same waveform, and
/// what differs is exactly what should.
///
/// **The radius is the interesting assertion.** `Cue::Swing` has carried
/// `radius_m = 20.0` since the table was written and nothing has ever read
/// it — a non-positional cue has no distance — so the remote row is where
/// that number becomes true. Tying the two means a swing cannot carry one
/// distance in your hands and another in somebody else's.
#[test]
fn a_remote_swing_is_the_same_arm_heard_where_the_body_is() {
    let (l, f) = (Cue::Swing.def(), Cue::RemoteSwing.def());
    assert_eq!(
        synth::wav(Cue::Swing),
        synth::wav(Cue::RemoteSwing),
        "RemoteSwing is not Swing's own waveform - what makes a swing remote \
         is its def, not its sound"
    );
    assert!(
        f.positional,
        "RemoteSwing is an own-fact - it must be a place"
    );
    assert!(!l.positional, "Swing grew a position");
    assert_eq!(
        f.radius_m, l.radius_m,
        "the two swing rows drifted on how far an arm carries"
    );
    assert_eq!(f.gain, l.gain, "the two swing rows drifted on gain");
    assert!(
        f.priority > l.priority,
        "another player's swing is the sound that decides fights - it must \
         outrank your own arm"
    );
    assert!(
        f.cooldown_ms < l.cooldown_ms,
        "the cooldown is per-CUE and therefore shared across every swinger in \
         earshot - the local swing rate would let one raider mask his crew"
    );
    assert!(
        Cue::RemoteSwing.pitch_var() > 0.0,
        "RemoteSwing is diegetic and must vary"
    );
}

/// The cull is the one falloff law, exactly as it is for a remote step: a
/// swing is heard at the body, quieter than the table gain, and past the
/// radius it is no voice at all rather than a quiet one.
#[test]
fn a_remote_swing_is_heard_at_the_body_and_culled_by_distance() {
    let mix = Mix::default();
    let mut m = Mixer::new();
    m.push(Request::at(Cue::RemoteSwing, [8.0, 0.0, 0.0]));
    let starts: Vec<_> = m.tick(16.0, AT_ORIGIN, 0, &mix).to_vec();
    assert_eq!(starts.len(), 1, "a nearby remote swing was not heard");
    assert_eq!(
        starts[0].at,
        Some([8.0, 0.0, 0.0]),
        "the swing did not play at the body"
    );
    assert!(
        starts[0].gain < Cue::RemoteSwing.def().gain,
        "8 m away did not attenuate"
    );

    let mut m = Mixer::new();
    m.push(Request::at(
        Cue::RemoteSwing,
        [Cue::RemoteSwing.def().radius_m + 1.0, 0.0, 0.0],
    ));
    assert!(
        m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty(),
        "a swing past its radius was heard"
    );
    assert_eq!(m.starved, 0, "a culled swing was counted as starvation");
}

/// A second raider swinging three frames after the first is heard, and the
/// local row's 120 ms is the number the remote row exists to not inherit.
#[test]
fn a_second_swinger_is_not_locked_out_by_the_first() {
    let mix = Mix::default();
    let mut m = Mixer::new();
    m.push(Request::at(Cue::RemoteSwing, [4.0, 0.0, 0.0]));
    assert_eq!(m.tick(16.0, AT_ORIGIN, 0, &mix).len(), 1);

    // 48 ms later — three frames at 60 Hz — a second raider swings.
    m.push(Request::at(Cue::RemoteSwing, [-4.0, 0.0, 6.0]));
    let starts: Vec<_> = m.tick(48.0, AT_ORIGIN, 0, &mix).to_vec();
    assert_eq!(
        starts.len(),
        1,
        "the second raider was still locked out 64 ms after the first"
    );
    assert_eq!(
        starts[0].at,
        Some([-4.0, 0.0, 6.0]),
        "the wrong body was heard"
    );
    // And the local row would have refused him: this is the number the
    // remote row exists to not inherit.
    assert!(
        (Cue::Swing.def().cooldown_ms as f32) > 64.0,
        "Swing's cooldown is no longer long enough for this test to be about \
         anything - the two rows have converged"
    );
}

/// **A cue with no producer is a table row that ships silence**, and every
/// gate above this one would stay green over it: the def is right, the
/// waveform is right, the mixer would play it correctly if anybody asked.
/// Nobody asking is the defect, and it is a missing call site rather than a
/// wrong value — `CLAUDE.md`'s single-drain trap, one layer out.
///
/// Text, because the producer is behind `--features render`.
#[test]
fn the_remote_swing_has_a_producer_and_the_local_one_is_not_it() {
    const AUDIO: &str = include_str!("../src/render/audio.rs");
    const REGISTER: &str = include_str!("../src/render/mod.rs");
    const VIEWMODEL: &str = include_str!("../src/render/viewmodel.rs");

    assert!(
        AUDIO.contains("Cue::RemoteSwing,"),
        "render/audio.rs asks for no RemoteSwing - the row is silent"
    );
    assert!(
        REGISTER.contains("audio::remote_swings,"),
        "render/mod.rs no longer schedules audio::remote_swings - the system \
         exists and never runs, which is the same silence with a longer fuse"
    );

    // And the local row stays the local player's. Reusing `Cue::Swing` for a
    // remote is the exact defect `NOW.md` §0sw named: non-positional means
    // full gain at both ears with no pan, so every swing on the island would
    // arrive as if it were in your hands.
    assert!(
        VIEWMODEL.contains("Request::own(crate::sound::Cue::Swing)"),
        "the local swing lost its producer"
    );
    for (name, src) in [("render/audio.rs", AUDIO)] {
        for line in src.lines() {
            assert!(
                !line.contains("Request::at(Cue::Swing")
                    && !line.contains("Request::own(Cue::Swing"),
                "{name} plays the LOCAL swing cue: {}",
                line.trim()
            );
        }
    }
}

/// The local swing is heard where the ARM moves and not where the MOUSE
/// clicks (2026-09-13).
///
/// `render/input.rs` played `Cue::Swing` on `just_pressed` from audio v0,
/// while the arm (`viewmodel::animate`) swung at the sim's own cadence —
/// one stroke per `SWING_INTERVAL_TICKS` however fast the button was
/// worked. Spam the click and the ear got a whoosh per press over an arm
/// that moved once every 1.27 s: the operator's *"sound doesnt sync with
/// animation if i spam attack"*. The fix is one trigger for both, and this
/// holds the call site there: the cue's producer is the stroke's start,
/// and the input system no longer has one.
///
/// Text, because both producers are behind `--features render`, and the
/// defect is a call site rather than a value (`CLAUDE.md`'s single-drain
/// trap, whose gate is the same shape).
#[test]
fn the_local_swing_is_heard_where_the_arm_moves_and_not_on_the_click() {
    const INPUT: &str = include_str!("../src/render/input.rs");
    const VIEWMODEL: &str = include_str!("../src/render/viewmodel.rs");
    let code = |src: &'static str| {
        src.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
    };
    assert!(
        code(INPUT).iter().all(|l| !l.contains("Cue::Swing")),
        "render/input.rs plays the swing cue on the click again — a press is \
         not a swing, and the arm will not agree with it"
    );
    let play = code(VIEWMODEL)
        .iter()
        .filter(|l| l.contains("Request::own(crate::sound::Cue::Swing)"))
        .count();
    assert_eq!(
        play, 2,
        "viewmodel.rs plays the swing cue {play} times; it is one line at the \
         stroke's start and one as a spear leaves the hand, which is no stroke"
    );
    // And the score's small bump moved with it: a swing is one musical
    // event, and it is the same event the cue is.
    assert!(
        code(VIEWMODEL)
            .iter()
            .any(|l| l.contains("music.bump(crate::sound::music::BUMP_SWING)")),
        "the swing's music bump is no longer beside the swing cue"
    );
    assert!(
        code(INPUT).iter().all(|l| !l.contains("BUMP_SWING")),
        "render/input.rs bumps the score on the click"
    );
}

/// The mixer hears a remote step where the body is and not past the radius:
/// the one falloff law is the cull, exactly as it is for the falling tree.
#[test]
fn a_remote_step_is_heard_at_the_body_and_culled_by_distance() {
    let mix = Mix::default();
    // In earshot: one voice, positional, attenuated below the table gain.
    let mut m = Mixer::new();
    m.push(Request::at(Cue::RemoteStepGrass, [8.0, 0.0, 0.0]));
    let starts: Vec<_> = m.tick(16.0, AT_ORIGIN, 0, &mix).to_vec();
    assert_eq!(starts.len(), 1, "a nearby remote step was not heard");
    assert_eq!(
        starts[0].at,
        Some([8.0, 0.0, 0.0]),
        "the step did not play at the body"
    );
    assert!(
        starts[0].gain < Cue::RemoteStepGrass.def().gain,
        "8 m away did not attenuate"
    );
    // Past the radius: no voice at all, not a quiet one — and not counted
    // as starvation, because a cue nobody could hear was never owed a slot.
    let mut m = Mixer::new();
    m.push(Request::at(
        Cue::RemoteStepGrass,
        [Cue::RemoteStepGrass.def().radius_m + 1.0, 0.0, 0.0],
    ));
    assert!(
        m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty(),
        "a step past its radius was heard"
    );
    assert_eq!(m.starved, 0, "a culled step was counted as starvation");
}

// ---------------------------------------------------------------------------
// The generated bank. Structural first, statistical second.
// ---------------------------------------------------------------------------

/// Decode our own WAV back to samples. A parser this small is worth having in
/// the test rather than a dependency: it also asserts the header we wrote is
/// the header we meant.
fn pcm(wav: &[u8]) -> Vec<f32> {
    assert_eq!(&wav[0..4], b"RIFF", "not a RIFF file");
    assert_eq!(&wav[8..12], b"WAVE", "not a WAVE file");
    assert_eq!(&wav[12..16], b"fmt ", "no fmt chunk");
    assert_eq!(u16::from_le_bytes([wav[20], wav[21]]), 1, "not PCM");
    assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1, "not mono");
    let sr = u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]);
    assert_eq!(sr, SAMPLE_RATE, "sample rate is not the bank's");
    assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16, "not 16-bit");
    assert_eq!(&wav[36..40], b"data", "no data chunk");
    let n = u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]) as usize;
    assert_eq!(
        wav.len(),
        44 + n,
        "the data chunk length lies about the file"
    );
    wav[44..]
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / i16::MAX as f32)
        .collect()
}

fn rms(s: &[f32]) -> f32 {
    if s.is_empty() {
        return 0.0;
    }
    (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt()
}

/// Every cue must be a sound: it exists, it has energy, it does not clip, and
/// it neither begins nor ends on a step discontinuity — which is what a click
/// is.
#[test]
fn every_cue_is_a_sound() {
    for cue in Cue::ALL {
        let wav = synth::wav(cue);
        let s = pcm(&wav);
        assert!(
            s.len() > SAMPLE_RATE as usize / 100,
            "{cue:?} is {} samples - under 10 ms",
            s.len()
        );
        let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak > 0.5, "{cue:?} peaks at {peak} - it is near silence");
        assert!(peak <= 1.0, "{cue:?} peaks at {peak} - it clips");
        assert!(rms(&s) > 0.01, "{cue:?} has no sustained energy");
        // The head and the tail must be near zero, or the sample clicks at
        // both ends of every single playback. **Except the bed**, whose first
        // sample must be continuous with its LAST rather than with silence —
        // `the_bed_loops_without_a_seam` is its version of this check.
        if cue.is_bed() {
            continue;
        }
        assert!(
            s[0].abs() < 0.05,
            "{cue:?} starts at {} - that is a click",
            s[0]
        );
        assert!(
            s[s.len() - 1].abs() < 0.05,
            "{cue:?} ends at {} - that is a click",
            s[s.len() - 1]
        );
    }
}

/// Same build, same bytes. The property that makes the bank a fixed thing to
/// reason about — and NOT a byte golden, which would fail on every tuning pass
/// while proving nothing about whether the sound is a sound (`CLAUDE.md`).
#[test]
fn the_bank_is_deterministic() {
    for cue in Cue::ALL {
        assert_eq!(
            synth::wav(cue),
            synth::wav(cue),
            "{cue:?} generated differently on two runs"
        );
    }
    // And one cue's noise must be its own: a shared PRNG stream would make
    // every cue shift when a new one was added ahead of it.
    assert_ne!(
        synth::wav(Cue::StepGrass),
        synth::wav(Cue::StepLitter),
        "two cues generated identical samples"
    );
}

/// Every take the engine can be asked for is a sound — recorded or
/// synthesized, it has energy, does not clip, and starts and ends at rest —
/// and a cue's takes are equal slices, which is the cut the renderer makes.
#[test]
fn every_take_in_the_bank_is_a_sound() {
    use client::sound::engine::MAX_TAKES;
    use client::sound_bank;
    for cue in Cue::ALL {
        if cue.is_bed() {
            continue;
        }
        let (pcm, takes) = sound_bank::pcm(cue);
        assert!(
            (1..=MAX_TAKES).contains(&takes),
            "{cue:?} has {takes} takes"
        );
        assert_eq!(
            pcm.len() % takes as usize,
            0,
            "{cue:?}'s takes are not equal slices"
        );
        let span = pcm.len() / takes as usize;
        for (t, take) in pcm.chunks_exact(span).enumerate() {
            let s: Vec<f32> = take.iter().map(|v| *v as f32 / i16::MAX as f32).collect();
            let peak = s.iter().fold(0.0f32, |m, v| m.max(v.abs()));
            assert!(peak > 0.5, "{cue:?} take {t} peaks at {peak}");
            assert!(rms(&s) > 0.005, "{cue:?} take {t} has no energy");
            assert!(s[0].abs() < 0.05, "{cue:?} take {t} starts on a click");
            assert!(
                s[s.len() - 1].abs() < 0.05,
                "{cue:?} take {t} ends on a click"
            );
        }
        // Another body's step or arm is the same sound as yours.
        let src = sound_bank::source(cue);
        if src != cue {
            assert_eq!(sound_bank::pcm(src).0, pcm, "{cue:?} is not {src:?}'s bank");
        }
    }
    assert!(
        sound_bank::recorded(Cue::BulletWood) && sound_bank::pcm(Cue::BulletWood).1 == 5,
        "the recordings did not decode"
    );
}

/// No recording decodes past full scale. The bank decodes to 16 bits and
/// normalizes after, so a file whose Vorbis overshoots 1.0 arrives with its
/// transients flattened: Kenney's impact packs shipped that way, every one
/// clipped, and the bank's own checks only ever saw the normalized result.
#[test]
fn no_recording_clips_on_decode() {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).expect("assets/sound") {
            let p = e.expect("entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "ogg") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/sound"),
        &mut files,
    );
    assert!(files.len() > 100, "found {} recordings", files.len());
    for f in files {
        let bytes = std::fs::read(&f).expect("read");
        let mut r =
            lewton::inside_ogg::OggStreamReader::new(std::io::Cursor::new(bytes)).expect("an ogg");
        let mut run = 0;
        while let Some(pkt) = r.read_dec_packet_itl().expect("decode") {
            for v in pkt {
                run = if v >= i16::MAX - 1 || v <= i16::MIN + 1 {
                    run + 1
                } else {
                    0
                };
                assert!(run < 3, "{} clips on decode", f.display());
            }
        }
    }
}

/// A cue with takes never plays the same one twice running, and plays all
/// of them.
#[test]
fn a_take_is_never_the_last_one() {
    use client::sound::mixer::Takes;
    let mut t = Takes::default();
    let mut last = u8::MAX;
    let mut seen = [0u32; 5];
    for _ in 0..500 {
        let k = t.pick(Cue::BulletWood, 5);
        assert!(k < 5);
        assert_ne!(k, last, "take {k} twice running");
        seen[k as usize] += 1;
        last = k;
    }
    assert!(
        seen.iter().all(|n| *n > 50),
        "takes are not spread: {seen:?}"
    );
    assert_eq!(t.pick(Cue::Reload, 1), 0);
}

/// A gunshot at your shoulder ducks the quiet layer for a moment; one across
/// the valley does not; and the duck lets go.
#[test]
fn a_near_shot_ducks_the_quiet_layer_and_lets_go() {
    use client::sound::mixer::{DUCK_DEPTH, DUCK_RELEASE_S, DUCK_SHOT};
    let mix = Mix::default();
    let mut m = Mixer::new();
    m.push(Request::at(Cue::ShotGun, [1.0, 0.0, 0.0]));
    assert_eq!(m.tick(16.0, AT_ORIGIN, 0, &mix).len(), 1);
    let ducked = m.duck();
    assert!(
        (ducked - (1.0 - DUCK_DEPTH * DUCK_SHOT * 0.98)).abs() < 0.01,
        "a shot at 1 m ducks to {ducked}"
    );
    // A footstep is ducked; a round landing is not.
    m.push(Request::at(Cue::RemoteStepRock, [2.0, 0.0, 0.0]));
    m.push(Request::at(Cue::BulletWood, [2.0, 0.0, 0.0]));
    let starts = m.tick(1.0, AT_ORIGIN, 0, &mix).to_vec();
    let step = starts
        .iter()
        .find(|s| s.cue == Cue::RemoteStepRock)
        .unwrap();
    let wood = starts.iter().find(|s| s.cue == Cue::BulletWood).unwrap();
    let fall = client::sound::falloff(2.0, Cue::RemoteStepRock.def().radius_m);
    assert!(step.gain < Cue::RemoteStepRock.def().gain * fall * 0.8);
    let fall = client::sound::falloff(2.0, Cue::BulletWood.def().radius_m);
    assert!((wood.gain - Cue::BulletWood.def().gain * fall).abs() < 1e-6);
    for _ in 0..((DUCK_RELEASE_S * 1000.0 / 16.0) as usize + 2) {
        m.tick(16.0, AT_ORIGIN, 0, &mix);
    }
    assert_eq!(m.duck(), 1.0, "the duck never let go");
    let mut far = Mixer::new();
    far.push(Request::at(Cue::ShotGun, [90.0, 0.0, 0.0]));
    far.tick(16.0, AT_ORIGIN, 0, &mix);
    assert!(far.duck() > 0.99, "a shot at 90 m ducked to {}", far.duck());
}

/// A bed loops forever, so its seam is heard more than any other sample in
/// the game. Continuity across the join is the assertion, and it runs over
/// **every** bed — the wind bed had this gate alone for two lanes, and the
/// surf and submerged beds are generated by different functions that could
/// each get the seam wrong in their own way.
#[test]
fn every_bed_loops_without_a_seam() {
    for cue in Cue::ALL.iter().filter(|c| c.is_bed()) {
        the_bed_loops_without_a_seam(*cue);
    }
}

fn the_bed_loops_without_a_seam(cue: Cue) {
    let s = pcm(&synth::wav(cue));
    let n = s.len();
    assert!(
        n > SAMPLE_RATE as usize * 4,
        "{cue:?} is under four seconds"
    );
    // The join: the last sample flows into the first. A step here is the
    // click that would be heard once every loop, forever.
    let step = (s[0] - s[n - 1]).abs();
    assert!(step < 0.25, "{cue:?}'s loop point steps by {step}");
    // And the energy must not dip across the join, which is what a LINEAR
    // crossfade of two uncorrelated noise signals does (~3 dB) and what the
    // equal-power pair in `loop_seam` exists to prevent. Compare the window
    // spanning the join against the bed's own middle.
    let w = SAMPLE_RATE as usize / 10;
    let mut join: Vec<f32> = s[n - w..].to_vec();
    join.extend_from_slice(&s[..w]);
    let middle = rms(&s[n / 2 - w..n / 2 + w]);
    let ratio = rms(&join) / middle;
    assert!(
        ratio > 0.6 && ratio < 1.7,
        "{cue:?}'s loop join is {ratio:.2}x its own level - the crossfade is audible"
    );
}

/// The bed must actually gust, and this assertion exists because the first one
/// did not.
///
/// Its LFOs were at 0.071 and 0.113 Hz — periods of 14 and 8.8 seconds, both
/// longer than the 5.25 s loop — so the loop ended before the first gust
/// finished and the bed was a flat hiss. **Every other assertion in this file
/// passed on it**: it had energy, it did not clip, and its seam was continuous.
/// Only a waveform plot showed it, which is `CLAUDE.md`'s beige-smear entry
/// exactly: a statistic cannot see whether the thing is a picture of anything.
/// This is that finding turned back into a gate.
#[test]
fn the_bed_gusts() {
    // Bounded from BOTH sides, and the second bound is the same lesson as the
    // first: the fix for the flat hiss overshot to a 5.4x swing, which does
    // not read as weather — it reads as the ambience cutting out once every
    // ten seconds. Wind gusts; it does not stop.
    swings(Cue::BedWind, 1.35, 4.0);
}

/// Surf is the same finding with a different number. A sea moves **more** than
/// wind does — a break arriving and draining away is most of what surf is, and
/// a bed with a flat level is a hiss with salt in the name. The upper bound is
/// looser than the wind's for the same reason and no looser than that: a surf
/// bed that goes to silence between waves is a bed that switches off.
#[test]
fn the_surf_breaks() {
    swings(Cue::BedSurf, 1.8, 6.0);
}

/// The submerged bed moves least of the three: water over your ears is a
/// pressure, not an event. It still may not be a constant, or it is a test
/// tone.
#[test]
fn the_submerged_bed_is_a_pressure_not_an_event() {
    swings(Cue::BedUnder, 1.15, 3.0);
}

/// Short-term level across a bed's whole loop, in half-second windows.
fn swings(cue: Cue, min: f32, max: f32) {
    let s = pcm(&synth::wav(cue));
    let w = SAMPLE_RATE as usize / 2;
    let levels: Vec<f32> = s.chunks(w).filter(|c| c.len() == w).map(rms).collect();
    assert!(levels.len() >= 8, "{cue:?} is too short to move");
    let lo = levels.iter().cloned().fold(f32::MAX, f32::min);
    let hi = levels.iter().cloned().fold(0.0f32, f32::max);
    let swing = hi / lo;
    assert!(
        swing > min,
        "{cue:?}'s level only moves {swing:.2}x across its length - it is a flat hiss"
    );
    assert!(
        swing < max,
        "{cue:?}'s level moves {swing:.2}x - that is the ambience dropping out"
    );
}

/// **The submerged bed must be measurably darker than the one it replaces.**
/// This is the honest version of "it sounds underwater": a real submerged mix
/// is a steep low-pass and we have no filter node, so what `SNAPSHOTS` can
/// actually promise is that the bed it crossfades to was *generated* dark.
/// Measured as a zero-crossing rate, the same cheap spectral-centroid proxy
/// the five footstep surfaces are separated by.
#[test]
fn the_submerged_bed_is_darker_than_the_air() {
    let zcr = |cue: Cue| {
        let s = pcm(&synth::wav(cue));
        let n = s
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        n as f32 / s.len() as f32
    };
    let under = zcr(Cue::BedUnder);
    let wind = zcr(Cue::BedWind);
    let surf = zcr(Cue::BedSurf);
    assert!(
        under < wind * 0.8,
        "the submerged bed's zero-crossing rate is {under:.4} against the wind's {wind:.4} - \
         it is not darker, it is the same bed"
    );
    assert!(
        under < surf,
        "the submerged bed is brighter than the surf it is heard under"
    );
}

/// A splash is a splash and not a large footstep: it is longer than every
/// footstep in the bank, and it has a droplet tail — energy still arriving
/// well after the burst has decayed.
#[test]
fn a_splash_outlasts_a_footstep() {
    let splash = pcm(&synth::wav(Cue::Splash));
    let step = pcm(&synth::wav(Cue::StepWater));
    assert!(
        splash.len() > step.len() * 2,
        "the splash is {} samples against a water step's {} - it is a loud step",
        splash.len(),
        step.len()
    );
    // The last quarter must still carry something. Without the droplets it is
    // an exponential that reached the noise floor two thirds in.
    let q = splash.len() / 4;
    let head = rms(&splash[..q]);
    let tail = rms(&splash[3 * q..]);
    assert!(
        tail > head * 0.01,
        "the splash's last quarter is {tail:.5} against a head of {head:.5} - no droplets"
    );
    assert!(tail < head, "the splash gets louder as it ends");
}

/// A footstep is a transient: most of its energy is in the first third. A
/// sample whose energy is flat across its length is a hiss, not a step, and
/// that is the failure mode a "does it have energy" check cannot see.
#[test]
fn footsteps_are_transients() {
    for cue in [
        Cue::StepSand,
        Cue::StepGrass,
        Cue::StepLitter,
        Cue::StepRock,
    ] {
        let s = pcm(&synth::wav(cue));
        let third = s.len() / 3;
        let head = rms(&s[..third]);
        let tail = rms(&s[third * 2..]);
        assert!(
            head > tail * 2.0,
            "{cue:?} has a flat envelope (head {head:.4}, tail {tail:.4}) - it is a hiss"
        );
    }
}

/// The pig's voice is a snort, not a hiss, and this pins the two things that
/// make it one. **Dark**: the whole cue lives under the 2–5 kHz band the
/// reference carves clear for what matters (`reference/AUDIO.md` §4), so its
/// zero-crossing rate must sit well below a bright transient's — the same
/// proxy the footstep surfaces are separated by. **Double**: a pig snorts in
/// pairs, so the energy must dip between the two exhales and come back —
/// a single decaying burst would be a large footstep with a species name.
#[test]
fn a_snort_is_dark_and_double() {
    let s = pcm(&synth::wav(Cue::Snort));
    let zcr = |s: &[f32]| {
        let n = s
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        n as f32 / s.len() as f32
    };
    let rock = pcm(&synth::wav(Cue::StepRock));
    assert!(
        zcr(&s) < zcr(&rock) * 0.8,
        "the snort ({:.4}) is not darker than a rock step ({:.4}) - it is a hiss, not a breath",
        zcr(&s),
        zcr(&rock)
    );
    // The pair: first exhale, the gap, second exhale (`synth::snort`'s own
    // timeline — bursts at 0.0 s and 0.24 s).
    let at = |t: f32| ((t * SAMPLE_RATE as f32) as usize).min(s.len());
    let first = rms(&s[at(0.02)..at(0.14)]);
    let gap = rms(&s[at(0.18)..at(0.235)]);
    let second = rms(&s[at(0.25)..at(0.38)]);
    assert!(
        first > gap * 1.1,
        "no first exhale: burst {first:.4} against gap {gap:.4}"
    );
    assert!(
        second > gap * 1.1,
        "the snort does not snort twice: second burst {second:.4} against gap {gap:.4}"
    );
    // And the table row is a positional animal call, not an own-fact: a
    // snort with no place would be refused by the mixer (its own gate above).
    let d = Cue::Snort.def();
    assert!(d.positional, "a snort happens at an animal, not to you");
    assert!(
        d.radius_m > 0.0 && d.radius_m < Cue::TreeFall.def().radius_m,
        "the snort carries {} m - past the loudest thing in the forest",
        d.radius_m
    );
    assert!(
        Cue::Snort.pitch_var() > 0.0,
        "a diegetic animal call must vary in pitch"
    );
}

/// The surfaces must actually differ in brightness, or five footstep cues are
/// one footstep cue with five names. Rock returns the top end; sand absorbs
/// it. Measured as a zero-crossing rate, which is the cheapest honest proxy
/// for spectral centroid and needs no FFT.
#[test]
fn the_surfaces_differ_in_timbre() {
    let zcr = |cue: Cue| {
        let s = pcm(&synth::wav(cue));
        let n = s
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        n as f32 / s.len() as f32
    };
    let sand = zcr(Cue::StepSand);
    let rock = zcr(Cue::StepRock);
    assert!(
        rock > sand * 1.5,
        "rock ({rock:.4}) is not brighter than sand ({sand:.4}) - the surfaces are the same sound"
    );
}

// ---------------------------------------------------------------------------
// The one-drain rule, as a gate. Source-scanning, because the thing being
// protected is a *call site*, not a value.
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Water: snapshots, the surf level, and the waterline.
// ---------------------------------------------------------------------------

/// A bed is never started by the mixer. Asked for as a one-shot it would play
/// its whole 10 s body once, at whatever gain the frame happened to have, on
/// top of the looping entity already playing it — two copies of the same
/// ambience drifting out of phase for the life of the sample.
#[test]
fn the_mixer_refuses_a_bed() {
    let mut m = Mixer::new();
    for cue in Cue::ALL.iter().filter(|c| c.is_bed()) {
        m.push(Request::own(*cue));
    }
    let starts = m.tick(16.0, AT_ORIGIN, 0, &Mix::default());
    assert!(starts.is_empty(), "the mixer started a bed");
    assert_eq!(
        m.dropped as usize,
        Cue::ALL.iter().filter(|c| c.is_bed()).count(),
        "a refused bed was not counted as a caller bug"
    );
}

/// The snapshot crossfade: bounded, monotone toward its target, and it
/// actually arrives — a fade that asymptotes never reaches the state it is
/// fading to, which is how the reference's underwater effect could stay on
/// after a disconnect (`reference/WATER.md` §7).
#[test]
fn a_snapshot_fades_and_arrives() {
    use client::sound::{Snapshot, Snapshots, SNAPSHOT_FADE_S};
    let mut s = Snapshots::default();
    assert_eq!(s.t(), 0.0);
    let dt = SNAPSHOT_FADE_S / 10.0;
    let mut prev = 0.0f32;
    for _ in 0..10 {
        let def = s.tick(Snapshot::Submerged, dt);
        assert!(s.t() >= prev - 1e-6, "the fade went backwards");
        assert!(
            (0.0..=1.0).contains(&s.t()),
            "the fade left [0,1]: {}",
            s.t()
        );
        // Every level it publishes stays inside the two states it lerps.
        assert!(def.game <= 1.0 && def.game >= 0.45 - 1e-6);
        assert!((0.0..=1.0).contains(&def.under));
        prev = s.t();
    }
    assert_eq!(s.t(), 1.0, "the fade did not arrive in SNAPSHOT_FADE_S");
    // And back, in the same time.
    for _ in 0..10 {
        s.tick(Snapshot::Above, dt);
    }
    assert_eq!(s.t(), 0.0, "the fade did not return");
    // A world left resets it outright: a half-submerged mix must not be
    // carried into the next island.
    s.tick(Snapshot::Submerged, dt);
    s.reset();
    assert_eq!(s.t(), 0.0);
}

/// Going under ducks the game bus and swaps the bed, and it does **not** touch
/// the player's own sliders — a snapshot may only scale a mix down.
#[test]
fn the_submerged_snapshot_ducks_without_muting() {
    use client::sound::{Snapshot, Snapshots, SNAPSHOTS};
    let (above, under) = (&SNAPSHOTS[0], &SNAPSHOTS[1]);
    assert_eq!(above.game, 1.0);
    assert!(
        under.game > 0.0 && under.game < above.game,
        "submerged either mutes the game bus or does nothing to it"
    );
    assert_eq!(above.under, 0.0, "the submerged bed is audible above water");
    assert!(under.wind < above.wind, "the wind survives underwater");
    assert!(under.surf < above.surf && under.surf > 0.0);
    assert_eq!(above.bed(Cue::BedWind), above.wind);
    assert_eq!(under.bed(Cue::BedUnder), under.under);
    assert_eq!(above.bed(Cue::Swing), 0.0, "a non-bed has a bed level");

    // The player's sliders survive the snapshot.
    let mix = Mix {
        master: 0.5,
        game: 0.8,
        ambience: 0.7,
        music: 0.2,
        ..Mix::default()
    };
    let mut s = Snapshots::default();
    let def = s.tick(Snapshot::Above, 1.0);
    let same = mix.under(&def);
    assert_eq!(same.master, mix.master);
    assert_eq!(same.game, mix.game);
    let ducked = mix.under(under);
    assert!(ducked.game < mix.game && ducked.master == mix.master);
}

/// The surf level reads the world, and it must read it the same way twice —
/// it is a fixed probe rather than a search precisely so the bed does not
/// flicker as a search finds different water.
#[test]
fn the_surf_reads_the_sea_around_it() {
    use client::sound::water::{shore_exposure, surf_gain, SURF_FLOOR};
    use sim_core::terrain::ISLAND_SIZE;
    let seed = 0xA11CEu64;
    let centre = ISLAND_SIZE * 0.5;

    // The middle of the island is the furthest point from any shore there is.
    let inland = shore_exposure(seed, centre, centre);
    assert_eq!(inland, 0.0, "the island's centre hears surf");
    assert_eq!(surf_gain(inland), 0.0, "silence is not silent");

    // Out in the map's corner, well outside the coast ring, every probe
    // point is sea.
    let corner = ISLAND_SIZE * 0.05;
    let at_sea = shore_exposure(seed, corner, corner);
    assert_eq!(at_sea, 1.0, "the open sea is not all sea");
    assert!((surf_gain(at_sea) - 1.0).abs() < 1e-6);

    // Deterministic: same seed, same place, same answer.
    assert_eq!(at_sea, shore_exposure(seed, corner, corner));

    // And the floor holds: any sea at all is more than nothing.
    assert!(surf_gain(0.02) >= SURF_FLOOR);
    assert!(surf_gain(1.0) <= 1.0);
    let mut prev = -1.0f32;
    for i in 0..=20 {
        let g = surf_gain(i as f32 / 20.0);
        assert!(g >= prev - 1e-6, "the surf gain fell as exposure rose");
        prev = g;
    }
}

/// Breaking the surface is an **edge**. The failure this rules out is the one
/// a naive "am I under water" check produces: a body bobbing on the waterline
/// asks for a splash every frame.
#[test]
fn a_splash_is_a_crossing_not_a_state() {
    use client::sound::water::Waterline;
    let mut w = Waterline::default();
    // The first sample establishes a side and splashes at nothing — joining a
    // world underwater is not a dive.
    assert!(w.sample(-1.0, 0.016).is_none());
    // Staying under is silent, however long.
    for _ in 0..100 {
        assert!(w.sample(-1.0, 0.016).is_none());
    }
    // Coming up is a crossing.
    assert!(w.sample(0.4, 0.016).is_some());
    assert!(w.sample(0.5, 0.016).is_none());
    // Going back down is another, and a fast one is louder than a slow one.
    let slow = {
        let mut s = Waterline::default();
        s.sample(0.05, 0.016);
        s.sample(-0.01, 0.016).expect("no splash on a slow entry")
    };
    let fast = {
        let mut s = Waterline::default();
        s.sample(2.0, 0.016);
        s.sample(-1.0, 0.016).expect("no splash on a fast entry")
    };
    assert!(
        fast > slow,
        "a dive is not louder than a step: {fast} vs {slow}"
    );
    assert!(slow > 0.0 && fast <= 1.0);
    // A reset forgets the side, so the next world's first sample is not a
    // crossing of the last world's waterline.
    let mut r = Waterline::default();
    r.sample(-1.0, 0.016);
    r.reset();
    assert!(
        r.sample(5.0, 0.016).is_none(),
        "a reset waterline still splashed"
    );
}

// ---------------------------------------------------------------------------
// The two producers landed 2026-08-09: the pig's cadence, and the place
// cue's supply line (broadcast rings, walks stay silent).
// ---------------------------------------------------------------------------

/// The snort cadence: primed silently, bounded, deterministic, and **not a
/// metronome** — a fixed period is the tell that gives away a generated
/// voice, the same way a clock-driven footstep gives away a footstep system.
///
/// **Every slot here is a pig slot, deliberately.** `mob::kind_of` makes one
/// roster slot in four a wolf, and slot 0 — which this test used until
/// 2026-08-14, when it was the only species there was — is one of them. A
/// cadence test that reads slot 0 is now testing a howl at 75 s and would
/// have quietly stopped covering the number in its own name.
#[test]
fn the_snort_cadence_is_not_a_metronome() {
    use client::sound::voice::{Voices, SNORT_PERIOD_S, VOICE_JITTER};
    let lo = SNORT_PERIOD_S * (1.0 - VOICE_JITTER);
    let hi = SNORT_PERIOD_S * (1.0 + VOICE_JITTER);
    let dt = 0.05f32;
    // The pig slots, in `kind_of` order: 1, 2, 3, 5, 6, 7, 9, 10.
    let pigs: Vec<usize> = (0..sim_core::limits::MAX_MOBS)
        .filter(|&s| sim_core::mob::kind_of(s) == sim_core::mob::MOB_PIG)
        .take(8)
        .collect();
    let one = pigs[0];
    // Every call this test counts must actually be a snort — the assertion
    // that keeps it honest if the routing ever changes under it.
    let snorted = |c: Option<Cue>| match c {
        Some(Cue::Snort) => true,
        Some(other) => panic!("a pig slot said {other:?}"),
        None => false,
    };

    // First sight primes and says nothing — a world join must not be
    // sixty-four pigs clearing their throats at once (the `Steps` /
    // `Waterline` pattern: the first observation establishes state).
    let mut s = Voices::default();
    assert!(
        !snorted(s.due(one, false, dt)),
        "a pig snorted the instant it was seen"
    );

    // Ten minutes of frames for one animal: every interval inside the
    // declared band, and the band actually used.
    let mut s = Voices::default();
    let mut t = 0.0f32;
    let mut fires = Vec::new();
    while t < 600.0 {
        if snorted(s.due(one, false, dt)) {
            fires.push(t);
        }
        t += dt;
    }
    assert!(
        fires.len() >= 30,
        "only {} snorts in ten minutes",
        fires.len()
    );
    let intervals: Vec<f32> = fires.windows(2).map(|w| w[1] - w[0]).collect();
    for i in &intervals {
        assert!(
            *i >= lo - dt * 2.0 && *i <= hi + dt * 2.0,
            "interval {i:.2}s left the declared band [{lo}, {hi}]"
        );
    }
    let min = intervals.iter().cloned().fold(f32::MAX, f32::min);
    let max = intervals.iter().cloned().fold(0.0f32, f32::max);
    assert!(
        max - min > 1.0,
        "the pig is a metronome: every interval within {:.2}s of every other",
        max - min
    );

    // Two animals never share a schedule: across eight slots the first
    // calls spread out rather than landing together.
    let mut firsts = Vec::new();
    for &slot in &pigs {
        let mut s = Voices::default();
        let mut t = 0.0f32;
        loop {
            if snorted(s.due(slot, false, dt)) {
                firsts.push(t);
                break;
            }
            t += dt;
            assert!(t < 60.0, "slot {slot} never spoke");
        }
    }
    let fmin = firsts.iter().cloned().fold(f32::MAX, f32::min);
    let fmax = firsts.iter().cloned().fold(0.0f32, f32::max);
    assert!(
        fmax - fmin > 1.0,
        "eight pigs spoke within {:.2}s of each other - a chorus",
        fmax - fmin
    );

    // Deterministic: same slot, same frames, same schedule — the property
    // that keeps the voice out of the OS's random stream.
    let run = |slot: usize| {
        let mut s = Voices::default();
        let mut t = 0.0f32;
        let mut log = Vec::new();
        while t < 120.0 {
            if s.due(slot, false, dt).is_some() {
                log.push(t.to_bits());
            }
            t += dt;
        }
        log
    };
    assert_eq!(
        run(pigs[3]),
        run(pigs[3]),
        "two identical runs spoke differently"
    );

    // A hitch that swallowed three intervals buys ONE snort, not a banked
    // burst — the step odometer's rule, applied to a voice.
    let mut s = Voices::default();
    s.due(pigs[1], false, dt); // prime
    let mut fired = 0;
    if snorted(s.due(pigs[1], false, 100.0)) {
        fired += 1;
    }
    for _ in 0..20 {
        if snorted(s.due(pigs[1], false, 0.016)) {
            fired += 1;
        }
    }
    assert_eq!(fired, 1, "a 100s hitch banked {fired} snorts");

    // A reset forgets the schedule: the next world's herd primes afresh.
    let mut s = Voices::default();
    s.due(one, false, dt);
    s.reset();
    assert!(
        !snorted(s.due(one, false, dt)),
        "a reset herd spoke on first sight"
    );
}

/// **The place cue's supply line: a placement broadcast rings, a sync walk
/// never does.** This is the join-flood gate. The initial world sync (and
/// every resync) restates the whole standing world as `PieceSync` /
/// `DeploySync` walk batches — if those rang, a fresh join into a base
/// would be N place cues at once, and the "fix" would be a timer knob
/// deciding when the flood is over. Instead the core's ring is fed only by
/// the `PiecePlaced` / `DeployPlaced` broadcasts, which the server sends
/// exactly when a placement *happens* — so the guard is the wire's own
/// distinction between an event and a restatement, and no clock is
/// involved. Runs in the code tier against the real decoder: these are the
/// same bytes the shard sends.
#[test]
fn a_placement_broadcast_rings_and_a_sync_walk_does_not() {
    use client_core::core::ClientCore;
    use protocol::{
        encode_event_deploy_placed, encode_event_deploy_sync, encode_event_piece_placed,
        encode_event_piece_sync, MAX_EVENT_MSG_BYTES,
    };
    use sim_core::build::{PieceRec, LOC_PLANE};
    use sim_core::deploy::DeployRec;

    let mut core = ClientCore::new(1, 7, 0);
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

    // The join flood: a reset walk restating a standing base, both stores.
    let batch: [(PieceRec, sim_core::frame::Frame); 6] = core::array::from_fn(|i| {
        let rec = PieceRec {
            cx: 10 + i as u16,
            cz: 20,
            level: 0,
            loc: LOC_PLANE,
            row: 0,
            id: 1 + i as u32,
            ..PieceRec::default()
        };
        (rec, sim_core::frame::Frame::ZERO)
    });
    let len = encode_event_piece_sync(true, &batch, &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    let dbatch = [DeployRec {
        cx: 11,
        cz: 20,
        level: 0,
        loc: LOC_PLANE,
        row: 0,
        ..DeployRec::default()
    }];
    let len = encode_event_deploy_sync(true, &dbatch, &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert!(
        core.pop_placed().is_none(),
        "a sync walk restating the world rang the place cue - a fresh join would be N cues at once"
    );

    // A live placement broadcast rings exactly once, with its address.
    let rec = PieceRec {
        cx: 40,
        cz: 41,
        level: 1,
        loc: LOC_PLANE,
        row: 0,
        id: 100,
        ..PieceRec::default()
    };
    let len =
        encode_event_piece_placed(&rec, &sim_core::frame::Frame::ZERO, &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert_eq!(
        core.pop_placed(),
        Some((40, 41, 1, LOC_PLANE, false)),
        "a piece placement broadcast did not ring"
    );
    assert!(core.pop_placed().is_none(), "one placement rang twice");

    // The wire then sends the walk's tail batch carrying the SAME record
    // (broadcast first, walk after — `pump_events`' order); the mirror
    // insert is idempotent, so the duplicate delivery stays silent.
    let len = encode_event_piece_sync(false, &[(rec, sim_core::frame::Frame::ZERO)], &mut buf)
        .expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert!(
        core.pop_placed().is_none(),
        "the walk's tail batch double-rang a placement the broadcast already rang"
    );

    // A deployable broadcast rings too, carrying the store bit.
    let drec = DeployRec {
        cx: 50,
        cz: 51,
        level: 0,
        loc: LOC_PLANE,
        row: 0,
        ..DeployRec::default()
    };
    let len = encode_event_deploy_placed(&drec, &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert_eq!(
        core.pop_placed(),
        Some((50, 51, 0, LOC_PLANE, true)),
        "a deployable placement broadcast did not ring"
    );
}

/// A fire switched on by a hand rings, and so does any fire going out; the
/// deploy walk restating a lit furnace (`by` 0) does not — a joiner walking
/// into a base must not hear every furnace in it struck at once.
#[test]
fn a_fire_lit_by_a_hand_rings_and_a_restatement_does_not() {
    use client_core::core::ClientCore;
    use protocol::{encode_event_oven, MAX_EVENT_MSG_BYTES};

    let mut core = ClientCore::new(1, 7, 0);
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let mut oven = |core: &mut ClientCore, lit: bool, by: u32| {
        let len = encode_event_oven(30, 31, 0, 2, lit, by, &mut buf).expect("encode");
        core.on_stream(&buf[..len]).expect("decode");
    };

    oven(&mut core, true, 0);
    assert!(core.ovens().is_lit(30, 31, 0, 2));
    assert_eq!(core.pop_oven_flip(), None, "a restated fire rang");
    oven(&mut core, true, 9);
    assert_eq!(core.pop_oven_flip(), None, "a fire already lit rang again");
    oven(&mut core, false, 0);
    assert_eq!(
        core.pop_oven_flip(),
        Some((30, 31, 0, 2, false)),
        "a burn-out was silent"
    );
    oven(&mut core, true, 9);
    assert_eq!(
        core.pop_oven_flip(),
        Some((30, 31, 0, 2, true)),
        "a lit fire was silent"
    );
    assert_eq!(core.pop_oven_flip(), None);
}

/// The collapse's supply line: a piece coming down rings with the row and
/// plate it stood at (the mirror no longer holds either), and a resync that
/// clears the mirror rings nothing — a rejoin throws no dust.
#[test]
fn a_removal_rings_with_what_stood_there_and_a_resync_does_not() {
    use client_core::core::{ClientCore, Removed};
    use protocol::{encode_event_piece_sync, encode_event_removed, MAX_EVENT_MSG_BYTES};
    use sim_core::build::{PieceRec, LOC_EDGE_XLO};

    let mut core = ClientCore::new(1, 7, 0);
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let rec = PieceRec {
        cx: 12,
        cz: 13,
        level: 0,
        loc: LOC_EDGE_XLO,
        row: 2,
        plate: 1,
        ..PieceRec::default()
    };
    let len = encode_event_piece_sync(true, &[(rec, sim_core::frame::Frame::ZERO)], &mut buf)
        .expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    let len = encode_event_removed(true, 12, 13, 0, LOC_EDGE_XLO, &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert_eq!(
        core.pop_removed(),
        Some(Removed {
            cx: 12,
            cz: 13,
            level: 0,
            loc: LOC_EDGE_XLO,
            deploy: false,
            row: 2,
            plate: 1,
            pose: Default::default(),
            lattice: None,
        })
    );
    assert!(core.pop_removed().is_none(), "one removal rang twice");

    let len = encode_event_piece_sync(true, &[(rec, sim_core::frame::Frame::ZERO)], &mut buf)
        .expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    let len = encode_event_piece_sync(true, &[], &mut buf).expect("encode");
    core.on_stream(&buf[..len]).expect("decode");
    assert!(core.pop_removed().is_none(), "a resync rang a removal");
}

/// **`render::feed::drain` must be the only caller of `ClientCore::pop_*` in
/// the client**, and this test exists because the alternative already
/// happened.
///
/// `audio::feed` and `hud::feedback` were written on two branches, each
/// popping the core's own-fact rings, each correct alone. The rings are
/// DESTRUCTIVE — every fact is handed over exactly once — so the merge, which
/// had no textual conflict and broke no test, produced a client whose HUD
/// drained every ring before the mixer saw one and a game that made no sound
/// for a hit, a gather, a craft or a refusal.
///
/// A grep is the right instrument here: the defect is not a wrong value, it is
/// a second call site, and no amount of unit testing either half can see it.
/// This runs in the code tier and scans `src/render/` as text, so it does not
/// need the `render` feature to hold the rule that lives behind it.
#[test]
fn only_the_feed_drain_pops_the_core() {
    use std::path::Path;

    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).expect("src/render must exist") {
            let p = e.expect("readable entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                let text = std::fs::read_to_string(&p).expect("readable source");
                out.push((p.display().to_string(), text));
            }
        }
    }

    let mut files = Vec::new();
    walk(Path::new("src/render"), &mut files);
    assert!(
        files.len() > 10,
        "only found {} render sources",
        files.len()
    );

    let destructive = destructive_verbs();

    let mut offenders = Vec::new();
    for (path, text) in &files {
        if path.ends_with("feed.rs") {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            // Doc comments and ordinary comments may name these freely — the
            // rule is about calls, and every one of them mentions the rule.
            let code = line.trim_start();
            if code.starts_with("//") {
                continue;
            }
            for verb in &destructive {
                if code.contains(verb) {
                    offenders.push(format!("{path}:{}: {}", n + 1, code.trim()));
                }
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "the core's own-fact rings are destructive and `render::feed::drain` must be their \
         only reader - these call sites would silently split the events with it:\n  {}",
        offenders.join("\n  ")
    );

    // And the drain must actually still be there, or this test passes by
    // asserting that nobody reads the events at all. Derived, so this half
    // is also the check that a NEW ring on `ClientCore` joined the one
    // drain: a `pop_*` nothing here calls is either a fact with no reader
    // (`NOW.md` §0eat's defect, which shipped) or a fact with a private one
    // (this test's own defect, which also shipped).
    let drain = files
        .iter()
        .find(|(p, _)| p.ends_with("feed.rs"))
        .map(|(_, t)| t)
        .expect("render/feed.rs must exist");
    for verb in &destructive {
        assert!(
            drain.contains(verb),
            "render/feed.rs no longer calls {verb} - the drain has stopped draining"
        );
    }
}

/// The destructive verbs, **read off `ClientCore` rather than remembered**.
///
/// This was a `[&str; 9]` literal, and by 2026-08-15 it had drifted: the
/// core carries fifteen `pop_*` and the list named nine, so `pop_toast`'s
/// rule was enforced and `pop_knock`, `pop_auth`, `pop_shot`,
/// `pop_research_toast` and `pop_research_refusal` — the five newest, which
/// are exactly the ones a second reader is most likely to want next — were
/// unwatched. That is the same failure `ui::refusals`'s header records
/// happening twice on the other side of the wire, and it has the same fix:
/// a hand-kept mirror of another crate's surface goes stale, so read the
/// surface.
///
/// The needle is `pop_x(` with the paren, so a doc line naming `pop_hit`
/// in prose is not a call and the offender scan above stays about call
/// sites.
///
/// **`pop_chat` is the one exemption and it is exempt BY NAME**, which is
/// the point of a named list over a forgotten one: chat is a single-reader
/// surface by nature (one composer) and `render/chat.rs` owns it. If a
/// second reader ever wants it, it joins the feed and leaves this list in
/// the same commit.
fn destructive_verbs() -> Vec<String> {
    // Chat's own rings, read only by `render::chat::drain`: the chat lines
    // and their captions (v138), which nothing else in the client wants.
    const EXEMPT: [&str; 2] = ["pop_chat", "pop_caption"];
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../client-core/src/core.rs");
    let src = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
    let mut out = Vec::new();
    for line in src.lines() {
        let Some(rest) = line.trim_start().strip_prefix("pub fn pop_") else {
            // A ring declared any other way — `pub(crate) fn pop_x`,
            // `pub(super) fn pop_x` — would be skipped in silence, and the
            // floor below has a slot of slack, so the dropped ring would
            // always be the newest one. Refuse to classify instead: this is
            // the same slack-floor hole `tests/ui.rs`'s variant parser had.
            assert!(
                !line.trim_start().contains("fn pop_"),
                "`{}` declares a pop_* this scrape cannot read - the one-drain rule \
                 would be enforced on one ring fewer",
                line.trim()
            );
            continue;
        };
        let Some(end) = rest.find('(') else { continue };
        let name = format!("pop_{}", &rest[..end]);
        if !EXEMPT.contains(&name.as_str()) {
            out.push(format!("{name}("));
        }
    }
    assert!(
        out.len() >= 13,
        "only found {} pop_* on ClientCore - the scrape has lost the shape of the source \
         and this gate would be enforcing the one-drain rule on nothing: {out:?}",
        out.len()
    );
    out
}

// ---------------------------------------------------------------------------
// The score. `reference/AUDIO.md` §8's design, one rule per test.
// ---------------------------------------------------------------------------

/// Drive a director for `secs` at 60 Hz and return every track it started,
/// with the second it started at. A whole session's music in a few thousand
/// float adds — the reason `sound::music` is pure.
fn run(d: &mut Director, secs: f32) -> Vec<(f32, Track)> {
    let dt = 1.0 / 60.0;
    let mut out = Vec::new();
    // Counted in frames, not summed in f32: six hours of sixtieths summed in
    // f32 drifts by seconds.
    let frames = (secs as f64 * 60.0).ceil() as u64;
    for i in 0..frames {
        if let Some(p) = d.tick(dt) {
            out.push(((i as f64 / 60.0) as f32, p));
        }
    }
    out
}

/// **A session opens on the intro**, in a world as on the menu.
#[test]
fn a_session_opens_on_the_intro() {
    for mode in [Mode::World, Mode::Menu] {
        let mut d = Director::new(mode);
        let played = run(&mut d, 1.0);
        assert_eq!(played.len(), 1, "{mode:?}: {played:?}");
        assert_eq!(played[0].1, music::INTRO);
        assert!(played[0].0 < 0.1, "{mode:?}: the intro waited");
    }
}

/// **Music is not continuous, and this is the whole point of the system.**
/// The reference's `music.songgapmin` / `songgapmax` are 240 and 480 seconds,
/// measured from the end of one song to the start of the next.
#[test]
fn songs_are_separated_by_minutes_of_silence() {
    let mut d = Director::new(Mode::World);
    let played = run(&mut d, 6.0 * 3600.0);
    assert!(played.len() > 10, "{} songs in six hours", played.len());
    for w in played.windows(2) {
        let (t0, a) = w[0];
        let (t1, _) = w[1];
        let gap = t1 - t0 - a.len_s();
        assert!(
            (music::SONG_GAP_MIN_S - 1.0..=music::SONG_GAP_MAX_S + 1.0).contains(&gap),
            "{gap:.1}s of silence after {a:?}, outside {}..{}",
            music::SONG_GAP_MIN_S,
            music::SONG_GAP_MAX_S
        );
    }
}

/// After the intro a world plays its own tracks, never the same one twice
/// running and never the intro again.
#[test]
fn a_world_rotates_its_tracks() {
    let mut d = Director::new(Mode::World);
    let played = run(&mut d, 12.0 * 3600.0);
    assert_eq!(played[0].1, music::INTRO);
    let rest: Vec<Track> = played[1..].iter().map(|p| p.1).collect();
    assert!(rest.iter().all(|t| music::WORLD.contains(t)), "{rest:?}");
    assert!(rest.windows(2).all(|w| w[0] != w[1]), "a repeat: {rest:?}");
    for t in music::WORLD {
        assert!(rest.contains(&t), "{t:?} never played in twelve hours");
    }
}

/// **The menu loops the intro**, with no gap, and nothing on it is tense.
#[test]
fn the_menu_loops_the_intro() {
    let mut d = Director::new(Mode::Menu);
    d.bump(1.0);
    assert_eq!(d.intensity(), 0.0, "the menu took a bump");
    let played = run(&mut d, music::INTRO.len_s() * 3.0 + 1.0);
    assert_eq!(played.len(), 4, "{played:?}");
    for (i, (t, track)) in played.iter().enumerate() {
        assert_eq!(*track, music::INTRO);
        let want = i as f32 * music::INTRO.len_s();
        assert!(
            (t - want).abs() < 0.1,
            "loop {i} at {t:.2}s, not {want:.2}s"
        );
    }
}

/// **The intro carries across a join**: entering a world while it plays
/// lets it finish, and the gap is measured from its end.
#[test]
fn the_intro_plays_on_into_a_world() {
    let mut d = Director::new(Mode::Menu);
    run(&mut d, 60.0);
    d.reset(Mode::World);
    assert_eq!(d.playing(), Some(music::INTRO), "joining cut the intro");
    let played = run(&mut d, 1200.0);
    let (t, track) = played[0];
    assert!(music::WORLD.contains(&track));
    let gap = t - (music::INTRO.len_s() - 60.0);
    assert!(
        (music::SONG_GAP_MIN_S - 1.0..=music::SONG_GAP_MAX_S + 1.0).contains(&gap),
        "the first world song came {gap:.1}s after the intro ended"
    );
}

/// **Leaving a world asks for the intro at once**, whatever was playing.
#[test]
fn the_menu_replaces_a_world_song() {
    let mut d = Director::new(Mode::World);
    let played = run(&mut d, 3600.0);
    assert!(played.len() >= 2);
    // Find a moment a world track is playing.
    let mut t = 0.0;
    while !d.playing().is_some_and(|p| p != music::INTRO) && t < 7200.0 {
        d.tick(1.0);
        t += 1.0;
    }
    assert!(d.playing().is_some_and(|p| music::WORLD.contains(&p)));
    d.reset(Mode::Menu);
    assert_eq!(d.tick(1.0 / 60.0), Some(music::INTRO));
}

/// A page that started the intro before the game existed is taken over, not
/// restarted.
#[test]
fn an_adopted_intro_is_not_started_again() {
    let mut d = Director::new(Mode::World);
    d.adopt(music::INTRO, 100.0);
    let played = run(&mut d, music::INTRO.len_s() - 101.0);
    assert!(played.is_empty(), "{played:?}");
    assert_eq!(d.playing(), Some(music::INTRO));
    run(&mut d, 2.0);
    assert_eq!(d.playing(), None, "the adopted intro never ended");
}

#[test]
fn the_bumps_are_ordered_as_the_reference_orders_them() {
    const { assert!(music::BUMP_SWING < music::BUMP_HIT) };
    const { assert!(music::BUMP_HIT < music::BUMP_HURT) };
    assert_eq!(Tier::of(0.0), Tier::Calm);
    assert_eq!(Tier::of(music::BUMP_SWING), Tier::Calm);
    assert_eq!(Tier::of(music::BUMP_HURT), Tier::Tense);
    assert_eq!(Tier::of(music::BUMP_HURT * 2.0), Tier::Combat);
}

/// **A song never opens in the middle of a fight.** The gap ends, the
/// intensity reads combat, and the song waits until it has decayed.
#[test]
fn a_song_waits_out_a_fight() {
    let mut d = Director::new(Mode::World);
    run(&mut d, 1.0);
    // Run out the intro and most of the gap.
    let to_gap_end = music::INTRO.len_s() + music::SONG_GAP_MAX_S + 1.0;
    let dt = 1.0 / 60.0;
    let mut t = 0.0;
    let mut started = None;
    while t < to_gap_end + 60.0 && started.is_none() {
        if t > music::INTRO.len_s() + music::SONG_GAP_MIN_S - 5.0 && t < to_gap_end {
            d.bump(music::BUMP_HURT);
        }
        if let Some(track) = d.tick(dt) {
            started = Some((t, track, d.intensity()));
        }
        t += dt;
    }
    let (at, _, intensity) = started.expect("the song never started after the fight");
    assert!(at >= to_gap_end, "a song opened at {at:.1}s, mid-fight");
    assert!(
        intensity < music::COMBAT_AT,
        "opened at intensity {intensity}"
    );
}

/// **A song that opens tense is the tense track.**
#[test]
fn a_tense_song_is_the_tense_track() {
    let mut d = Director::new(Mode::World);
    run(&mut d, music::INTRO.len_s() + 1.0);
    let mut t = 0.0;
    let dt = 1.0 / 60.0;
    let started = loop {
        // Keep it tense, never combat.
        if d.intensity() < music::TENSE_AT + 0.05 {
            d.bump(music::BUMP_HIT);
        }
        if let Some(track) = d.tick(dt) {
            break track;
        }
        t += dt;
        assert!(t < 1000.0, "no song");
    };
    assert_eq!(started, music::TENSE_TRACK);
}

/// **Intensity falls only when nothing happened**, on its own clock, and in
/// the gap too.
#[test]
fn intensity_decays_when_nothing_happens() {
    let mut d = Director::new(Mode::World);
    d.bump(music::BUMP_HURT);
    let start = d.intensity();
    run(&mut d, music::DECAY_S * 0.5);
    assert_eq!(d.intensity(), start, "fell inside its first period");
    run(&mut d, music::DECAY_S * 4.0);
    assert_eq!(d.intensity(), 0.0, "never decayed to calm");
}

/// **The score answers the open Gate at once** (`Director::answer`): over
/// the intro mid-play and through a fight, never restarting the song it
/// asked for; after it the gaps run as ever and the next song is another.
/// The menus ignore it, and leaving the world drops one not yet started.
#[test]
fn an_answer_starts_its_song_at_once() {
    let dt = 1.0 / 60.0;
    let mut d = Director::new(Mode::World);
    run(&mut d, 60.0);
    assert_eq!(d.playing(), Some(music::INTRO));
    d.bump(1.0);
    assert_eq!(d.tier(), Tier::Combat);
    d.answer(music::TENSE_TRACK);
    assert_eq!(d.tick(dt), Some(music::TENSE_TRACK), "the answer waited");
    assert_eq!(d.playing(), Some(music::TENSE_TRACK));
    d.answer(music::TENSE_TRACK);
    assert_eq!(d.tick(dt), None, "the song it asked for started over");

    let len = music::TENSE_TRACK.len_s();
    let played = run(&mut d, len + music::SONG_GAP_MAX_S + 60.0);
    let (t, next) = played[0];
    let gap = t - (len - dt);
    assert!(
        (music::SONG_GAP_MIN_S - 1.0..=music::SONG_GAP_MAX_S + 1.0).contains(&gap),
        "{gap:.1}s of silence after the answer"
    );
    assert_ne!(next, music::TENSE_TRACK, "the answer played twice running");

    // In a gap it starts at once too.
    let mut t = 0.0;
    while d.playing().is_some() && t < 1200.0 {
        d.tick(1.0);
        t += 1.0;
    }
    assert!(d.playing().is_none() && d.gap_s() > 0.0, "no gap found");
    d.answer(music::TENSE_TRACK);
    assert_eq!(
        d.tick(dt),
        Some(music::TENSE_TRACK),
        "the answer waited out a gap"
    );

    let mut m = Director::new(Mode::Menu);
    run(&mut m, 1.0);
    m.answer(music::TENSE_TRACK);
    assert!(run(&mut m, 1.0).is_empty(), "the menu answered");
    assert_eq!(m.playing(), Some(music::INTRO));

    let mut w = Director::new(Mode::World);
    run(&mut w, 1.0);
    w.answer(music::TENSE_TRACK);
    w.reset(Mode::Menu);
    assert!(run(&mut w, 1.0).is_empty(), "an answer outlived the world");
}

/// **The track table is the files.** Each `len_s` is read off the shipped
/// Ogg's last granule, so a re-encode that changed a length fails here
/// rather than cutting a song short or leaving a dead gap.
#[test]
fn the_track_table_is_the_files() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    for t in Track::ALL {
        let path = root.join(t.file());
        let b = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        let at = b
            .windows(4)
            .rposition(|w| w == b"OggS")
            .expect("not an Ogg file");
        let granule = u64::from_le_bytes(b[at + 6..at + 14].try_into().unwrap());
        assert_eq!(
            granule,
            t.samples(),
            "{t:?}'s table length is not its file's"
        );
        assert_eq!(Track::of_file(t.file()), Some(t));
    }
}

/// **The music bus opens at a fifth, and that is the reference's number.**
/// Their `audio.musicvolume` defaults to 0.2 where master and game default to
/// 1 — a score at parity with footsteps is a score players turn off.
#[test]
fn the_music_bus_opens_where_the_reference_opens_it() {
    let mix = Mix::default();
    assert_eq!(mix.music, 0.2);
    assert_eq!(mix.bus_gain(Bus::Music), 0.2);
    assert!(
        mix.bus_gain(Bus::Music) < mix.bus_gain(Bus::Game),
        "music is not under the game bus"
    );
}

// ---------------------------------------------------------------------------
// The forest layer.
// ---------------------------------------------------------------------------

/// **A layer is sparse, and a bed is not.** The whole distinction
/// `reference/AUDIO.md` §3 draws between the two is that a layer's timing is
/// its own: in the woods a call every few seconds, on the beach one every
/// couple of minutes, and never twice the same interval.
#[test]
fn the_forest_layer_is_sparser_in_the_open() {
    let count = |cover: f32| {
        let mut b = Birds::default();
        let dt = 1.0 / 60.0;
        let mut n = 0;
        for _ in 0..(60.0 * 600.0) as u32 {
            if b.due(cover, dt) {
                n += 1;
            }
        }
        n
    };
    let wood = count(1.0);
    let beach = count(0.0);
    assert!(wood > 30, "only {wood} calls in ten minutes of forest");
    assert!(beach > 0, "the open ground is silent, not sparse");
    assert!(
        wood > beach * 5,
        "a wood ({wood}) is not meaningfully busier than a beach ({beach})"
    );
}

/// The first frame in a world must be silent: a countdown that started at
/// zero would greet every join with a dawn chorus, which is the rule
/// `Steps`, `Waterline` and `voice::Voices` all already state.
#[test]
fn the_forest_layer_primes_silently_and_resets() {
    let mut b = Birds::default();
    assert!(!b.due(1.0, 1.0 / 60.0), "a bird called on the first frame");
    // Run it to a call, then reset: the next world must prime again rather
    // than firing on the last one's schedule.
    let mut fired = false;
    for _ in 0..(60.0 * 120.0) as u32 {
        fired |= b.due(1.0, 1.0 / 60.0);
    }
    assert!(fired, "no bird in two minutes of forest");
    b.reset();
    assert!(!b.due(1.0, 1.0 / 60.0), "a reset layer called immediately");
}

/// The perch index has to land inside the candidate set, including the empty
/// set — a call with no perch is a call with no position, and the mixer
/// refuses one of those (`reference/AUDIO.md` §6's origin bug).
#[test]
fn a_perch_is_always_in_range() {
    let mut b = Birds::default();
    for _ in 0..2_000 {
        b.due(1.0, 1.0 / 60.0);
        for n in [0usize, 1, 3, 40] {
            let i = b.perch(n);
            assert!(i < n.max(1), "perch {i} of {n}");
        }
    }
}

/// The bird is ambience, not game: a player who turns the bed down means the
/// birds too. And it carries no further than the surf does.
#[test]
fn the_bird_is_ambience_and_is_positional() {
    let d = Cue::Bird.def();
    assert_eq!(d.bus, Bus::Ambience);
    assert!(d.positional, "a bird has to be somewhere");
    assert!(d.radius_m <= MAX_AUDIBLE_M);
    assert!(
        d.priority <= 1,
        "a bird outranks a footstep - it must never be why an axe was refused"
    );
    // A single sample retriggered at its own pitch for minutes on end is the
    // machine-gun tell, and this is the widest variation in the table.
    assert!(Cue::Bird.pitch_var() > 0.10);
}

// ---------------------------------------------------------------------------
// The wolf's two voices (2026-08-14). Until this landed, `render/audio.rs`
// played `Cue::Snort` for every drawn animal and every wolf on the island
// snorted — a bug no gate here could see, because nothing in this file knew
// that a roster slot had a species.
// ---------------------------------------------------------------------------

/// **Every species says its own thing, and the routing is the roster's.**
///
/// The gate that would have caught the original defect. `voice::cue_of` reads
/// `mob::kind_of` itself rather than taking a species argument, so this walks
/// the whole roster and checks the two agree at every slot — a wolf slot can
/// never produce a snort and a pig slot can never produce a howl.
#[test]
fn every_species_speaks_with_its_own_voice() {
    use client::sound::voice::cue_of;
    use sim_core::mob;

    let mut seen = Vec::new();
    let (mut wolves, mut pigs, mut stags) = (0, 0, 0);
    for slot in 0..sim_core::limits::MAX_MOBS {
        for near in [false, true] {
            let cue = cue_of(slot, near);
            if !seen.contains(&cue) {
                seen.push(cue);
            }
            match mob::kind_of(slot) {
                // A stray wears the wolf's model, so it has the wolf's voice.
                mob::MOB_WOLF | mob::MOB_STRAY => assert!(
                    cue == Cue::Howl || cue == Cue::Growl,
                    "wolf slot {slot} says {cue:?}"
                ),
                // A carrier wears the stag's model, so it has the stag's voice.
                mob::MOB_STAG | mob::MOB_CARRIER => {
                    assert_eq!(cue, Cue::Bellow, "stag slot {slot} says {cue:?}")
                }
                // The labs' two are told from the animals they are drawn from.
                mob::MOB_LURCHER => assert_eq!(cue, Cue::LurcherClick),
                mob::MOB_WARDEN => assert_eq!(cue, Cue::WardenGrunt),
                _ => assert_eq!(cue, Cue::Snort, "pig slot {slot} says {cue:?}"),
            }
        }
        match mob::kind_of(slot) {
            mob::MOB_WOLF | mob::MOB_STRAY => wolves += 1,
            mob::MOB_STAG | mob::MOB_CARRIER => stags += 1,
            _ => pigs += 1,
        }
    }
    assert_eq!(seen.len(), 6, "the roster speaks {seen:?} - expected six");
    assert!(
        wolves > 0 && pigs > 0 && stags > 0,
        "the roster is missing a species"
    );

    // The pig ignores the register — one call at every range — and the wolf
    // does not. Both halves matter: the first is why a caller cannot get a
    // pig wrong, the second is the encounter.
    let pig = (0..sim_core::limits::MAX_MOBS)
        .find(|&s| mob::kind_of(s) == mob::MOB_PIG)
        .expect("no pig slot");
    let wolf = (0..sim_core::limits::MAX_MOBS)
        .find(|&s| mob::kind_of(s) == mob::MOB_WOLF)
        .expect("no wolf slot");
    assert_eq!(
        cue_of(pig, false),
        cue_of(pig, true),
        "a pig changed register"
    );
    assert_ne!(
        cue_of(wolf, false),
        cue_of(wolf, true),
        "the wolf sounds the same close up as it does across the valley"
    );
    assert_eq!(
        cue_of(wolf, true),
        Cue::Growl,
        "the near register is not the growl"
    );
    assert_eq!(
        cue_of(wolf, false),
        Cue::Howl,
        "the far register is not the howl"
    );
}

/// **The register switch is not a knob — it is the growl's own radius.**
///
/// The invariant that keeps the two halves from drifting. There is exactly one
/// distance in this design and it is read out of `CUES`, so the two ways a
/// separate "switch distance" could go wrong are both unrepresentable:
/// a switch *wider* than the radius picks a growl the mixer then culls (a wolf
/// that goes silent as it closes on you), and a switch *narrower* leaves a
/// band where a howl plays from an animal near enough to bite.
#[test]
fn the_register_switch_is_the_growls_own_radius() {
    use client::sound::voice::switch_m;

    assert_eq!(
        switch_m(),
        CUES[Cue::Growl.idx()].radius_m,
        "the switch distance has become a second number"
    );
    // Chosen implies audible: at the switch distance the growl's falloff must
    // not already be zero.
    assert!(
        client::sound::falloff(switch_m() - 0.01, Cue::Growl.def().radius_m) > 0.0,
        "a growl is chosen at a distance the mixer culls it at"
    );
    // And the far register must carry further than the near one, or crossing
    // the boundary outward is a wolf that vanishes.
    assert!(
        Cue::Howl.def().radius_m > switch_m(),
        "the howl ({} m) does not out-carry the switch ({} m)",
        Cue::Howl.def().radius_m,
        switch_m()
    );
}

/// **A wolf closing on you does not wait out a howl's countdown.**
///
/// The failure this rule exists for: a howl interval is 37–113 s, so a wolf
/// that walks into growl range carrying one would be silent through the whole
/// encounter — the one moment the cue exists for is the one moment it says
/// nothing. Entering the near register therefore *shortens* a pending call to
/// at most a growl interval.
///
/// The mirror is asserted too, and it is the half a naive "redraw on change"
/// would break: leaving the near register must NOT stretch a call that was
/// nearly due. Shorten only.
#[test]
fn a_wolf_closing_does_not_wait_out_a_howl() {
    use client::sound::voice::{Voices, GROWL_PERIOD_S, HOWL_PERIOD_S, VOICE_JITTER};

    let wolf = (0..sim_core::limits::MAX_MOBS)
        .find(|&s| sim_core::mob::kind_of(s) == sim_core::mob::MOB_WOLF)
        .expect("no wolf slot");
    let dt = 0.05f32;
    let growl_max = GROWL_PERIOD_S * (1.0 + VOICE_JITTER);
    let howl_min = HOWL_PERIOD_S * (1.0 - VOICE_JITTER);

    // Sighted far — primes on a howl interval — then closes.
    let mut s = Voices::default();
    assert!(
        s.due(wolf, false, dt).is_none(),
        "a wolf spoke on first sight"
    );
    let mut t = 0.0f32;
    let first = loop {
        if let Some(cue) = s.due(wolf, true, dt) {
            break (t, cue);
        }
        t += dt;
        assert!(
            t < howl_min,
            "the closing wolf was silent for {t:.1}s - it waited out its howl"
        );
    };
    assert_eq!(first.1, Cue::Growl, "the closing wolf howled in your face");
    assert!(
        first.0 <= growl_max + dt * 2.0,
        "the first growl took {:.2}s, past the growl band's {growl_max:.2}s",
        first.0
    );

    // The mirror: near, nearly due, then it walks away. The call it was
    // already about to make must still land on the growl's schedule — with
    // the far register's *cue*, because the register is read at fire time.
    let mut s = Voices::default();
    s.due(wolf, true, dt); // prime near
    while s.due(wolf, true, dt).is_none() {} // spend the first growl
    let mut t = 0.0f32;
    let next = loop {
        if let Some(cue) = s.due(wolf, false, dt) {
            break (t, cue);
        }
        t += dt;
        assert!(
            t < howl_min,
            "walking away stretched a pending call to {t:.1}s - min() is not shortening only"
        );
    };
    assert_eq!(next.1, Cue::Howl, "an out-of-range wolf still growled");
    assert!(
        next.0 <= growl_max + dt * 2.0,
        "the pending call was pushed out to {:.2}s",
        next.0
    );
}

/// **The two wolf cadences are an order apart, and both are bounded.**
///
/// A howl is an event and a growl is a state, so they cannot share a register:
/// a howl every few seconds is a pack that never stops talking, and a growl
/// every minute is an animal that has lost interest. Same band check the pig
/// gets, twice, plus the separation between them.
#[test]
fn the_wolf_cadences_are_an_order_apart() {
    use client::sound::voice::{
        Voices, GROWL_PERIOD_S, HOWL_PERIOD_S, SNORT_PERIOD_S, VOICE_JITTER,
    };

    // The two separations are pure arithmetic over three constants, so they
    // are checked where arithmetic over constants belongs — at compile time.
    // A `const` block cannot format, hence the flat messages.
    const {
        assert!(
            HOWL_PERIOD_S > SNORT_PERIOD_S * 4.0,
            "the howl is in the snort's register - an event at ambience's rate"
        );
    }
    const {
        assert!(
            GROWL_PERIOD_S * 2.0 < SNORT_PERIOD_S,
            "the growl is not appreciably tighter than an ambient snort - a \
             threat that speaks at ambience's rate is ambience"
        );
    }
    // And it must not machine-gun either. Measured against the take the
    // engine plays (`sound_bank`, recorded since the Freesound swap) rather
    // than a repeated literal: the shortest interval the cadence can draw has
    // to outlast the call itself, or a wolf growls over its own last growl,
    // and lengthening a growl take must be what breaks this rather than
    // someone remembering to update a number here.
    let (growl, takes) = client::sound_bank::pcm(Cue::Growl);
    let growl_s = (growl.len() / takes as usize) as f32 / SAMPLE_RATE as f32;
    assert!(
        GROWL_PERIOD_S * (1.0 - VOICE_JITTER) > growl_s,
        "the growl's shortest interval ({:.2}s) is under the growl's own length ({growl_s:.2}s)",
        GROWL_PERIOD_S * (1.0 - VOICE_JITTER)
    );

    let wolf = (0..sim_core::limits::MAX_MOBS)
        .find(|&s| sim_core::mob::kind_of(s) == sim_core::mob::MOB_WOLF)
        .expect("no wolf slot");
    let dt = 0.05f32;

    for (near, period, want) in [
        (false, HOWL_PERIOD_S, Cue::Howl),
        (true, GROWL_PERIOD_S, Cue::Growl),
    ] {
        let lo = period * (1.0 - VOICE_JITTER);
        let hi = period * (1.0 + VOICE_JITTER);
        let mut s = Voices::default();
        let mut t = 0.0f32;
        let mut fires = Vec::new();
        while t < period * 30.0 {
            if let Some(cue) = s.due(wolf, near, dt) {
                assert_eq!(cue, want, "the {want:?} register produced {cue:?}");
                fires.push(t);
            }
            t += dt;
        }
        assert!(
            fires.len() >= 12,
            "only {} {want:?}s in thirty periods",
            fires.len()
        );
        let intervals: Vec<f32> = fires.windows(2).map(|w| w[1] - w[0]).collect();
        for i in &intervals {
            assert!(
                *i >= lo - dt * 2.0 && *i <= hi + dt * 2.0,
                "{want:?} interval {i:.2}s left the declared band [{lo:.2}, {hi:.2}]"
            );
        }
        let min = intervals.iter().cloned().fold(f32::MAX, f32::min);
        let max = intervals.iter().cloned().fold(0.0f32, f32::max);
        assert!(
            max - min > period * 0.1,
            "the {want:?} is a metronome: every interval within {:.2}s of every other",
            max - min
        );
    }
}

/// **A howl rises onto its note and falls off it.**
///
/// The measured contour, not a taste call: maximum F0 falls in the first
/// quarter of 79 % of real howls and minimum F0 in the last quarter of 78 %,
/// so the pitch must be *lower at both ends than in the middle* — and by
/// construction the fall must end under where the rise began, which is what
/// separates a call ending from a note being switched off.
///
/// Zero-crossing rate is the proxy, as it is for the footstep surfaces: no
/// FFT, and for a harmonic stack it tracks the fundamental.
#[test]
fn a_howl_rises_onto_its_note_and_falls_off_it() {
    let s = pcm(&synth::wav(Cue::Howl));
    let at = |u: f32| ((u * s.len() as f32) as usize).min(s.len());
    let zcr = |w: &[f32]| {
        w.windows(2)
            .filter(|p| (p[0] < 0.0) != (p[1] < 0.0))
            .count() as f32
            / w.len() as f32
    };
    let rise = zcr(&s[at(0.02)..at(0.14)]);
    let plateau = zcr(&s[at(0.25)..at(0.68)]);
    let fall = zcr(&s[at(0.80)..at(0.98)]);
    assert!(
        rise < plateau * 0.8,
        "the howl does not rise onto its note: {rise:.4} against a plateau of {plateau:.4}"
    );
    assert!(
        fall < plateau * 0.8,
        "the howl does not fall off its note: {fall:.4} against a plateau of {plateau:.4}"
    );
    assert!(
        fall < plateau && rise < plateau,
        "the contour is an arc the wrong way up"
    );
    // Long enough to be a howl at all — under ~1.5 s it does not read as one,
    // and it must out-last every other animal call in the bank.
    let secs = s.len() as f32 / SAMPLE_RATE as f32;
    assert!(secs > 1.5, "the howl is {secs:.2}s - that is a yelp");
    assert!(
        s.len() > pcm(&synth::wav(Cue::Snort)).len(),
        "the howl is shorter than a snort"
    );
}

/// **The growl is the darkest voice in the bank, and a held one.**
///
/// Two claims, both of which the pair has to satisfy to be two registers of
/// one animal rather than two names for one sound:
///
/// - **Dark.** A growl's source is 70–110 Hz where the howl's plateau is
///   ~430 Hz, so a growl must sit well below it on the same zero-crossing
///   proxy that separates a rock step from sand — and below the snort too.
/// - **Held.** A growl is a state, not an event: its energy in the last third
///   must be close to its first, where a snort is a transient that has
///   essentially finished. This is the assertion that fails if either voice
///   ever regresses into "a footstep with a species name".
#[test]
fn a_growl_is_the_darkest_voice_and_a_held_one() {
    let zcr = |cue: Cue| {
        let s = pcm(&synth::wav(cue));
        s.windows(2)
            .filter(|p| (p[0] < 0.0) != (p[1] < 0.0))
            .count() as f32
            / s.len() as f32
    };
    let (growl, howl, snort, rock) = (
        zcr(Cue::Growl),
        zcr(Cue::Howl),
        zcr(Cue::Snort),
        zcr(Cue::StepRock),
    );
    assert!(
        growl < howl * 0.5,
        "the growl ({growl:.4}) is not darker than the howl ({howl:.4}) - one animal, one sound"
    );
    assert!(
        growl < snort && howl < rock,
        "the wolf is brighter than the pig ({growl:.4}/{howl:.4} against {snort:.4}/{rock:.4})"
    );

    let sustain = |cue: Cue| {
        let s = pcm(&synth::wav(cue));
        let third = s.len() / 3;
        rms(&s[2 * third..]) / rms(&s[..third])
    };
    assert!(
        sustain(Cue::Growl) > 0.7,
        "the growl decays like a burst: {:.3} of its opening third survives",
        sustain(Cue::Growl)
    );
    assert!(
        sustain(Cue::Howl) > 0.3,
        "the howl does not hold: {:.3}",
        sustain(Cue::Howl)
    );
    assert!(
        sustain(Cue::Snort) < 0.2,
        "the snort has stopped being a transient: {:.3}",
        sustain(Cue::Snort)
    );
}

/// **The table rows are a pair**, in the ways the mixer will read them.
///
/// Both are places in the world, the far one out-carries the near one, the
/// near one outranks ambience because it is information a player's life turns
/// on, and both vary in pitch because they are diegetic — a chorus of
/// identical howls is the machine-gun tell `Cue::pitch_var` exists for.
#[test]
fn the_wolf_registers_are_a_table_pair() {
    for cue in [Cue::Howl, Cue::Growl] {
        let d = cue.def();
        assert!(d.positional, "{cue:?} happens at an animal, not to you");
        assert!(
            d.bus == Bus::Game,
            "{cue:?} is on the ambience bus - a predator is not scenery"
        );
        assert!(
            cue.pitch_var() > 0.0,
            "{cue:?} must vary - a pack in unison is one wolf"
        );
        assert!(!cue.is_bed(), "{cue:?} is not a one-shot");
        assert!(
            d.radius_m > 0.0 && d.radius_m <= MAX_AUDIBLE_M,
            "{cue:?} carries {} m",
            d.radius_m
        );
    }
    assert!(
        Cue::Howl.def().radius_m > Cue::Snort.def().radius_m,
        "the howl does not out-carry a snort"
    );
    assert!(
        Cue::Howl.def().radius_m < Cue::TreeFall.def().radius_m,
        "the howl carries past the loudest thing in the forest"
    );
    assert!(
        Cue::Growl.def().priority > Cue::Snort.def().priority,
        "a growl loses a voice to a pig"
    );
    assert!(
        Cue::Growl.def().priority < Cue::Hit.def().priority,
        "a growl outranks the hitmarker"
    );
}

// ---------------------------------------------------------------------------
// Being hurt (2026-08-30). `sound::hurt` decides what the mixer is told when
// the health bar moves, and the load-bearing half of it is a NEGATIVE: three
// of the sim's seven damage routes announce nothing on purpose, so a mixer
// fed `EV_HURT` alone goes silent for starving, dehydrating and the keypad
// shock with every gate in this repo green. `damage_routes.rs`'s `ROUTES`
// table is the sim's half of that split; these are the client's.
//
// Every assertion below was run against its own mutant. The three that
// matter, each proven red before it was written down:
//
//   · drop `fall` from the guard  → `a_fall_nobody_announced_is_still_heard`
//   · read `fall` instead of max  → `a_blow_armor_ate_whole_is_still_heard`
//   · drop the clamp's floor      → `the_lightest_blow_still_starts_a_voice`
// ---------------------------------------------------------------------------

/// **The one that cannot regress.** Starving, dehydrating and the keypad
/// shock debit hp and push no event, by a decision `damage_routes.rs` records
/// per row with its reason. If the only thing feeding the mixer were the
/// event, all three would be inaudible — so a fall on its own is a sound,
/// and it is a sound at the weight the fall itself says.
#[test]
fn a_fall_nobody_announced_is_still_heard() {
    let req = hurt::request(3, 0, 0, 100).expect("a silent route went unheard");
    assert_eq!(req.cue, Cue::Hurt);
    assert!(
        req.gain > 0.0,
        "a hurt at gain 0 is refused by the mixer, which is silence with extra steps"
    );
    // And the big metabolic case is not floored away either.
    let heavy = hurt::request(40, 0, 0, 100).expect("a large silent debit went unheard");
    assert!(
        heavy.gain > req.gain,
        "starving to death sounds exactly like a scratch"
    );
}

/// A blow armor ate completely moves no hp at all, so the fall-watcher this
/// replaced had nothing to see: being shot while wearing a chest plate made
/// **no sound**. The event is the only witness, and it is enough.
#[test]
fn a_blow_armor_ate_whole_is_still_heard() {
    let req = hurt::request(0, 28, 1, 100).expect("an absorbed blow was silent");
    assert_eq!(req.cue, Cue::Hurt);
    assert!(
        req.gain > hurt::weight(0, 100),
        "the blow's own damage was thrown away and the floor used instead"
    );
    assert_eq!(
        req.gain,
        hurt::weight(28, 100),
        "an absorbed blow is weighed by what was thrown, not by what landed"
    );
}

/// Nothing happened. A heal, a respawn and the first snapshot of a world are
/// all "no fall, no event", and none of them is an injury.
#[test]
fn a_frame_with_neither_is_silent() {
    assert!(hurt::request(0, 0, 0, 100).is_none());
    // An event count of zero with residual damage is not a blow either: the
    // count is the fact, the damage is the detail.
    assert!(hurt::request(0, 40, 0, 100).is_none());
}

/// The ordinary case has **both** witnesses and they agree. Reading them as a
/// sum would double every blow in the game — the two cases above are the only
/// ones where they disagree, and `max` is right in all three.
#[test]
fn the_two_witnesses_are_not_added_up() {
    let both = hurt::request(20, 20, 1, 100).expect("a landed blow was silent");
    assert_eq!(
        both.gain,
        hurt::weight(20, 100),
        "one blow was weighed as two"
    );
    assert!(both.gain < hurt::weight(40, 100), "the damage was summed");
}

/// The curve's two ends, and the one that is not obvious: an unspoken health
/// ceiling weighs **loud**. `hp_max` is zero until the server says otherwise,
/// and the safe direction for the cue `reference/AUDIO.md` §8 puts above
/// everything else is full gain, not a division.
#[test]
fn the_weight_curve_has_both_ends_nailed_down() {
    assert_eq!(hurt::weight(0, 100), hurt::HURT_MIN_GAIN);
    assert_eq!(hurt::weight(9999, 100), 1.0);
    assert_eq!(
        hurt::weight(1, 0),
        1.0,
        "an unknown ceiling must not silence"
    );
    // Monotonic across the interesting middle, and strictly so.
    let mut prev = hurt::weight(15, 100);
    for d in 16..=35u16 {
        let w = hurt::weight(d, 100);
        assert!(w >= prev, "the weight curve went backwards at {d}");
        prev = w;
    }
    assert!(
        hurt::weight(15, 100) < hurt::weight(30, 100),
        "the curve is flat where every melee weapon in the game lives"
    );
}

/// **The effect, not just the arithmetic.** A weight is only information if
/// the shipped weapon table is actually spread across it — a floor set too
/// high or a `HURT_FULL_FRAC` set too low collapses every blow onto one end
/// and the pass would have changed nothing while every test above passed.
///
/// So this reads `content/weapons.toml` and `content/balance.toml` rather
/// than restating their numbers: `CLAUDE.md` says twice over that a hand-kept
/// mirror of another file's surface goes stale, and the melee band is not a
/// taste call anyway — it is `[bands] ttk_melee` against `player_hp`, which
/// is why a number typed here would be wrong the day that band moves.
#[test]
fn the_shipped_weapons_are_spread_across_the_curve() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("content");
    let balance = std::fs::read_to_string(root.join("balance.toml")).expect("balance.toml");
    let hp_max: u16 = balance
        .lines()
        .find_map(|l| l.trim().strip_prefix("player_hp"))
        .and_then(|r| r.split('=').nth(1))
        .and_then(|v| v.trim().parse().ok())
        .expect("player_hp is not in content/balance.toml in the shape this gate reads");

    // One `[[weapon]]` block at a time: a row's `kind` and its `damage` are
    // only a pair inside the block that holds both.
    let src = std::fs::read_to_string(root.join("weapons.toml")).expect("weapons.toml");
    let mut rows: Vec<(String, u16)> = Vec::new();
    let (mut kind, mut damage) = (None::<String>, None::<u16>);
    // A shotgun's shell lands as one blow, its pellets summed (guns v1).
    let mut pellets = 1u16;
    // A row with `lit_damage` is a light that also hits (the torch): half a
    // rock's blow, a tap rather than a hit, and ON the floor by design — so
    // it is left out of the spread, like the charge that saturates it.
    let mut light = false;
    // A row's own numbers, not its `[weapon.throw]`'s: a beancan that hits
    // somebody on its way knocks for 5 and blows for 115.
    let mut own = true;
    for line in src.lines().chain(std::iter::once("[[weapon]]")) {
        let l = line.trim();
        if l.starts_with('[') {
            own = l.starts_with("[[");
        }
        if l.starts_with("[[") {
            if let (Some(k), Some(d)) = (kind.take(), damage.take()) {
                if !light {
                    rows.push((k, d.saturating_mul(pellets)));
                }
            }
            light = false;
            pellets = 1;
            continue;
        }
        if let Some(v) = l.strip_prefix("pellets") {
            pellets = v
                .split('=')
                .nth(1)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(1);
        }
        if l.starts_with("lit_damage") {
            light = true;
        }
        if let Some(v) = l.strip_prefix("kind") {
            kind = v
                .split('=')
                .nth(1)
                .map(|s| s.trim().trim_matches('"').to_string());
        } else if let Some(v) = l.strip_prefix("damage").filter(|_| own) {
            damage = v.split('=').nth(1).and_then(|s| s.trim().parse().ok());
        }
    }
    assert!(
        rows.len() >= 8,
        "the weapon scrape found {} rows - content/weapons.toml changed shape",
        rows.len()
    );

    // The throwable is excluded on purpose and asserted separately: a satchel
    // charge is 475 damage, so it saturates, and that is correct rather than a
    // gap in the curve.
    let mut lo = f32::MAX;
    let mut hi = f32::MIN;
    let mut ordinary = 0usize;
    for (k, d) in &rows {
        let w = hurt::weight(*d, hp_max);
        assert!(w <= 1.0, "{k} at {d} damage weighs more than full");
        if k == "throwable" {
            assert_eq!(
                w, 1.0,
                "a {d}-damage charge is not the loudest thing there is"
            );
            continue;
        }
        ordinary += 1;
        assert!(
            w > hurt::HURT_MIN_GAIN,
            "{k} at {d} damage sits ON the floor - every weapon in the game is as quiet \
             as a starve tick, so the weight carries no information"
        );
        lo = lo.min(w);
        hi = hi.max(w);
    }
    assert!(
        ordinary >= 7,
        "only {ordinary} ordinary weapon rows were read"
    );
    assert!(
        hi - lo >= 0.25,
        "the shipped weapons span {:.3} of the weight curve ({lo:.3}..{hi:.3}) - \
         a rock and a metal spear sound the same",
        hi - lo
    );
    // …and a metabolic tick is on the other side of the split from all of them.
    assert!(
        hurt::weight(2, hp_max) < lo,
        "a 2-point debit weighs as much as the lightest weapon in the table"
    );
}

/// **Through the real mixer, not just the arithmetic.** `Mixer::tick` refuses
/// any request whose composed gain is not `> 0.0`, so the floor in
/// `sound::hurt` is not a taste call — remove it and the quietest hurt is not
/// quiet, it is gone. This is the assertion that catches that, and it catches
/// it as silence rather than as a number.
#[test]
fn the_lightest_blow_still_starts_a_voice() {
    // The lightest blow there is: an announced hit that cost **nothing** —
    // armor ate it whole and the event reports no damage. Without the floor
    // its weight is exactly 0.0, the mixer's `gain > 0.0` refuses it, and the
    // one case this whole module exists to make audible is the one that
    // disappears. A one-point debit is not a substitute: it weighs 1/35, which
    // is quiet and still greater than zero.
    for (fall, dmg, hits) in [(0u16, 0u16, 1u16), (1, 0, 0)] {
        let mut m = Mixer::new();
        let mix = Mix::default();
        m.push(hurt::request(fall, dmg, hits, 100).expect("the lightest hurt was silent"));
        let starts = m.tick(16.0, AT_ORIGIN, 0, &mix);
        assert_eq!(
            starts.len(),
            1,
            "a hurt of fall {fall} / damage {dmg} never reached a voice"
        );
        assert_eq!(starts[0].cue, Cue::Hurt);
        assert!(starts[0].gain > 0.0);
    }
}

/// The ceiling did not move. Every hurt in the tree played at the cue table's
/// 0.80 before this; a full-weight blow still does, so the change opened the
/// bottom of the range without making anything louder than it was.
#[test]
fn a_full_weight_blow_is_exactly_the_old_loudness() {
    let mut m = Mixer::new();
    let mix = Mix::default();
    m.push(hurt::request(0, 999, 1, 100).expect("a lethal blow was silent"));
    let starts = m.tick(16.0, AT_ORIGIN, 0, &mix);
    assert_eq!(starts.len(), 1);
    assert!(
        (starts[0].gain - Cue::Hurt.def().gain).abs() < 1e-6,
        "a full-weight hurt is {} and the table says {}",
        starts[0].gain,
        Cue::Hurt.def().gain
    );
}

/// **Two blows in one frame are two voices**, not one heavier voice
/// (`NOW.md` §0hrt 1). The second blow is `HurtAgain`, Hurt's recording on
/// its own row, so the per-row cooldown that binds inside a frame does not
/// fold it into the first; it weighs one blow and the first voice the rest.
#[test]
fn two_blows_in_one_frame_are_two_voices() {
    let mix = Mix::default();
    let mut m = Mixer::new();
    m.push(hurt::request(40, 40, 2, 100).expect("two blows were silent"));
    m.push(hurt::again(40, 2, 100).expect("the second blow had no voice"));
    let starts = m.tick(16.0, AT_ORIGIN, 0, &mix).to_vec();
    let heard: Vec<Cue> = starts.iter().map(|s| s.cue).collect();
    assert_eq!(heard, [Cue::Hurt, Cue::HurtAgain], "two blows, {heard:?}");
    // Two 20s are two voices at a 20's weight, not a 40 beside a 20.
    let one = Cue::Hurt.def().gain * hurt::weight(20, 100);
    for s in &starts {
        assert!(
            (s.gain - one).abs() < 1e-6,
            "{:?} at {} is not one blow's {one}",
            s.cue,
            s.gain
        );
    }

    // One blow, a fall nobody announced, or nothing: one voice at most.
    assert!(hurt::again(28, 1, 100).is_none());
    assert!(hurt::again(0, 0, 100).is_none());
    // A third blow weighs on the first voice; the second is still one blow.
    assert_eq!(hurt::again(30, 3, 100).unwrap().gain, hurt::weight(10, 100));
    assert_eq!(
        hurt::request(30, 30, 3, 100).unwrap().gain,
        hurt::weight(20, 100)
    );
    // A silent route's fall in the same frame is the first voice's to carry.
    assert_eq!(
        hurt::request(50, 40, 2, 100).unwrap().gain,
        hurt::weight(30, 100)
    );
    // Both armor-eaten: the event is still the only witness, and it is two.
    assert_eq!(
        hurt::request(0, 40, 2, 100).unwrap().gain,
        hurt::weight(20, 100)
    );

    // Two takes, not one twice: the second voice plays Hurt's takes and must
    // not start the one Hurt just did beside it.
    let mut t = client::sound::mixer::Takes::default();
    for _ in 0..50 {
        let first = t.pick(Cue::Hurt, 6);
        assert_ne!(t.pick(Cue::HurtAgain, 6), first, "the same grunt twice");
    }
}

/// **The second row does not move the rate a beating is heard at.** It is a
/// second voice inside the frame and nothing else: across frames it is on
/// Hurt's 120 ms clock, so a pair of blows one frame after a single blow
/// starts nothing (`Cue::lead`).
#[test]
fn the_second_hurt_row_keeps_hurts_clock_across_frames() {
    let mix = Mix::default();
    let cool = Cue::Hurt.def().cooldown_ms as f32;
    let mut m = Mixer::new();
    m.push(hurt::request(20, 20, 1, 100).unwrap());
    assert_eq!(m.tick(16.0, AT_ORIGIN, 0, &mix).len(), 1);
    // One frame later, two blows: both on Hurt's clock.
    m.push(hurt::request(40, 40, 2, 100).unwrap());
    m.push(hurt::again(40, 2, 100).unwrap());
    assert!(
        m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty(),
        "a second hurt row started inside Hurt's cooldown"
    );
    // The other way round: the second row winds Hurt's clock too.
    let mut m = Mixer::new();
    m.push(Request::own(Cue::HurtAgain));
    assert_eq!(m.tick(16.0, AT_ORIGIN, 0, &mix).len(), 1);
    m.push(Request::own(Cue::Hurt));
    assert!(m.tick(16.0, AT_ORIGIN, 0, &mix).is_empty());
    // And once the clock has run down, two blows are two voices again.
    m.push(hurt::request(40, 40, 2, 100).unwrap());
    m.push(hurt::again(40, 2, 100).unwrap());
    assert_eq!(m.tick(cool, AT_ORIGIN, 0, &mix).len(), 2);
    assert_eq!(
        Cue::HurtAgain.lead(),
        Cue::Hurt,
        "the second row lost its lead"
    );
}

/// **Being hurt makes no sound, as in Rust, and a headshot taken crunches**
/// (operator, 2026-10-17: *"get rid of any sound we make when we take damage
/// rust doesnt do that. if anything they make a big smashy crunchy sound when
/// you get head shot"*). `sound::hurt::request` still decides that a blow
/// landed, from both witnesses, because the score's bump rides on it; nothing
/// plays its cue any more.
///
/// Text, because the producer is behind `--features render`.
#[test]
fn being_hurt_is_silent_and_a_headshot_crunches() {
    const AUDIO: &str = include_str!("../src/render/audio.rs");
    const REGISTER: &str = include_str!("../src/render/mod.rs");

    assert!(
        AUDIO.contains("crate::sound::hurt::request("),
        "render/audio.rs no longer asks sound::hurt whether a blow landed - \
         taking damage stopped tensing the score"
    );
    assert!(
        !AUDIO.contains("crate::sound::hurt::again("),
        "render/audio.rs plays the second blow's grunt again - Rust has none"
    );
    assert!(
        AUDIO.contains("feed.hurt_head") && AUDIO.contains("Request::own(Cue::Headshot)"),
        "a headshot taken is silent again"
    );
    assert!(
        REGISTER.contains("audio::hurt,"),
        "render/mod.rs no longer schedules audio::hurt - the system exists and \
         never runs, which is silence with a longer fuse"
    );

    // Both witnesses, by name. Dropping either is a one-word edit that leaves
    // every test in this file green: without the feed a blow armor ate whole
    // is silent again and every hurt is the same loudness, and without the
    // fall the three routes `damage_routes.rs` marks silent go inaudible.
    for needle in ["feed.hurt_damage", "feed.hurts", "last.0"] {
        assert!(
            AUDIO.contains(needle),
            "render/audio.rs stopped reading `{needle}` - sound::hurt is being \
             fed a witness it cannot see is missing"
        );
    }

    // And nothing else in the client builds a hurt request by hand. A second
    // producer would bypass the coverage guarantee entirely, and it would do
    // it without touching a line this file otherwise reads. Both crates:
    // the model moved to `crates/sound` and the exemption has to point at a
    // file the walk actually visits, or it exempts nothing and the count
    // below rests on prose.
    let mut found = 0usize;
    let mut exempted = 0usize;
    for (p, text) in sources_of_both_crates() {
        // `sound/src/hurt.rs` is the owner; it is allowed to name the cue.
        if p.ends_with("sound/src/hurt.rs") {
            exempted += 1;
            continue;
        }
        for line in text.lines() {
            assert!(
                !line.contains("Request::own(Cue::Hurt") && !line.contains("Request::at(Cue::Hurt"),
                "{} builds a hurt request by hand: {}",
                p.display(),
                line.trim()
            );
            // Code, not comments: a doc line naming the cue is not a
            // producer and must not be what keeps this walk non-vacuous.
            if !line.trim_start().starts_with("//") {
                found += line.matches("Cue::Hurt").count();
            }
        }
    }
    assert_eq!(exempted, 1, "the walk did not visit sound/src/hurt.rs");
    // Anti-vacuity: the scan must actually be walking a tree with the cue in
    // it, or an empty walk would pass this test forever.
    assert!(
        found > 0,
        "the source walk found no code naming Cue::Hurt at all - it is not \
         reading the tree it thinks it is"
    );
}

/// Every `.rs` under `crates/client/src` and `crates/sound/src`, with its
/// text — the two trees a hand-built request could hide in, since the model
/// left the client crate. Loud on an unreadable tree rather than empty.
fn sources_of_both_crates() -> Vec<(std::path::PathBuf, String)> {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut stack = vec![root.join("src"), root.join("../sound/src")];
    let mut out = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in
            std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()))
        {
            let p = entry.expect("readable entry").path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if p.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&p).expect("readable source");
            out.push((p, text));
        }
    }
    assert!(
        out.iter().any(|(p, _)| p.ends_with("sound/src/lib.rs"))
            && out.iter().any(|(p, _)| p.ends_with("render/audio.rs")),
        "the walk is not reading both crates: {} files",
        out.len()
    );
    out
}

// ─── The hitmarker's rung (v58) ────────────────────────────────────────────
//
// `NOW.md` §0hs item 3. The ladder has paid x2 / x1 / x0.5 off the body part
// a shot crossed since limb band v0 and the wire carried only the product, so
// the fight had three rungs of arithmetic and no way for a player to learn
// any of them. These gate the ear's half of the fix; `render/hud.rs`'s
// `every_rung_draws_its_own_marker` gates the eye's.

/// A frame in which nothing landed is silent.
#[test]
fn a_frame_with_no_hit_makes_no_marker() {
    assert!(hit::request(0, None).is_none());
    // …including one carrying a rung, which is the shape a stale `hit_part`
    // would arrive in if `Feed::clear` ever stopped clearing it.
    assert!(
        hit::request(0, Some(Part::Head)).is_none(),
        "a rung with no hits is a stale field, not a marker"
    );
}

/// Each rung is its own cue, and a wall is the identity.
#[test]
fn every_rung_is_its_own_voice() {
    assert_eq!(hit::cue(Some(Part::Head)), Cue::HitHead);
    assert_eq!(hit::cue(Some(Part::Limb)), Cue::HitLimb);
    assert_eq!(hit::cue(Some(Part::Chest)), Cue::Hit);
    // A wall shares the core's hitmarker ring and has no rung. The identity
    // is the right answer and not a fallback: a structure takes the unscaled
    // blow, which is exactly what `Cue::Hit` has always meant.
    assert_eq!(hit::cue(None), Cue::Hit);
}

/// The three markers are three *different sounds*, not one sound relabelled.
///
/// The mistake this exists to catch is a `synth::render` arm that delegates
/// (`Cue::RemoteSwing => render(Cue::Swing)` is a real and correct instance
/// of that pattern in this file's subject, which is why copying it here would
/// look right). Three rungs delegating to one waveform passes every other
/// assertion in this file — the table has three rows, the enum has three
/// variants, the producer picks between them — and the player hears one
/// click for all three.
#[test]
fn the_three_markers_do_not_share_a_waveform() {
    let banks: Vec<Vec<u8>> = [Cue::Hit, Cue::HitHead, Cue::HitLimb]
        .into_iter()
        .map(synth::wav)
        .collect();
    assert!(
        banks[0] != banks[1] && banks[1] != banks[2] && banks[0] != banks[2],
        "two of the three hitmarkers are byte-identical waveforms"
    );
    // And none of them is empty, which is the way a `chime` with a bad
    // argument would satisfy the inequality above by being uniquely broken.
    for (cue, w) in [Cue::Hit, Cue::HitHead, Cue::HitLimb]
        .into_iter()
        .zip(&banks)
    {
        assert!(w.len() > 44, "{cue:?} rendered to a header and no samples");
    }
}

/// The rungs obey every rule the identity marker obeys.
///
/// Derived from `Cue::Hit` rather than typed as literals, so the two rules
/// this bank keeps about signal cues — they do not wobble, and a
/// non-positional cue that does not wobble must carry a cooldown — cannot be
/// satisfied here by a number that happens to match today.
#[test]
fn the_rung_markers_are_signal_cues_like_the_one_they_join() {
    let base = Cue::Hit.def();
    for cue in [Cue::HitHead, Cue::HitLimb] {
        let d = cue.def();
        assert_eq!(
            cue.pitch_var(),
            0.0,
            "{cue:?} wobbles - a symbol that drifts stops being a symbol, \
             and it is also what makes two in a frame not bit-identical, \
             which is the assumption the cooldown below is buying"
        );
        assert!(
            d.cooldown_ms > 0,
            "{cue:?} is non-positional with no pitch variation and no \
             cooldown: two in one frame are identical samples in phase, \
             which ADD rather than blend"
        );
        assert!(!d.positional, "{cue:?} is a signal, not a place");
        assert_eq!(
            d.radius_m, base.radius_m,
            "{cue:?} must carry the identity marker's radius"
        );
        assert_eq!(
            d.priority, base.priority,
            "{cue:?} must outrank and be outranked by exactly what the \
             identity marker is - a rung is not more important than a hit"
        );
    }
    // The limb rung is the one the whole item turns on: a x0.5 blow already
    // reads as a miss, so its cue must be quieter than the identity and
    // audibly so, without tapering toward silence. The head brackets it on
    // the other side.
    assert!(
        Cue::HitLimb.def().gain < base.gain,
        "the limb marker must be lighter than the identity"
    );
    assert!(
        Cue::HitHead.def().gain > base.gain,
        "the head marker must be heavier than the identity"
    );
    assert!(
        Cue::HitLimb.def().gain >= 0.40,
        "the limb marker has faded toward silence, which says MISS - the \
         exact misreading this rung exists to prevent"
    );
}

/// The hitmarker cue has exactly one producer, and it reads the rung.
///
/// `being_hurt_is_silent_and_a_headshot_crunches`'
/// shape, for the same reason: the judgement lives in a pure function so a
/// headless test can drive it, and a second producer would bypass that
/// without touching a line this file otherwise reads.
#[test]
fn the_hit_cue_has_exactly_one_producer_and_it_reads_the_rung() {
    const AUDIO: &str = include_str!("../src/render/audio.rs");
    const REGISTER: &str = include_str!("../src/render/mod.rs");
    const FEED: &str = include_str!("../src/render/feed.rs");

    assert!(
        AUDIO.contains("crate::sound::hit::request("),
        "render/audio.rs no longer asks sound::hit what to play - the rung \
         is back in a Bevy system where nothing headless can check it"
    );
    assert!(
        REGISTER.contains("audio::feed,"),
        "render/mod.rs no longer schedules audio::feed - the system exists \
         and never runs, which is silence with a longer fuse"
    );
    // Both witnesses by name. Dropping `feed.hit_part` is a one-word edit
    // that leaves every other test in this file green and silently returns
    // the game to one marker for all three rungs.
    for needle in ["feed.hits", "feed.hit_part"] {
        assert!(
            AUDIO.contains(needle),
            "render/audio.rs stopped reading `{needle}` - sound::hit is \
             being fed a witness it cannot see is missing"
        );
    }
    // And the rung has to survive the drain to get there. `max` and not
    // assignment: the frame's best hit is the one the marker reports.
    assert!(
        FEED.contains("feed.hit_part = feed.hit_part.max("),
        "render/feed.rs no longer merges the frame's rungs by max - a \
         headshot in a frame with two body hits stops reading as one"
    );

    // Nothing else in either crate builds a hit request by hand.
    let mut found = 0usize;
    let mut exempted = 0usize;
    for (p, text) in sources_of_both_crates() {
        // `sound/src/hit.rs` is the owner and `sound/src/synth.rs` names the
        // cues to render them; both are allowed to.
        if p.ends_with("sound/src/hit.rs") || p.ends_with("sound/src/synth.rs") {
            exempted += 1;
            continue;
        }
        for line in text.lines() {
            for cue in ["Cue::Hit", "Cue::HitHead", "Cue::HitLimb"] {
                assert!(
                    !line.contains(&format!("Request::own({cue})"))
                        && !line.contains(&format!("Request::at({cue})")),
                    "{} builds a hitmarker request by hand: {}",
                    p.display(),
                    line.trim()
                );
            }
            if !line.trim_start().starts_with("//") {
                found += line.matches("Cue::Hit").count();
            }
        }
    }
    assert_eq!(
        exempted, 2,
        "the walk did not visit both sound/src/hit.rs and sound/src/synth.rs"
    );
    assert!(
        found > 0,
        "the source walk found no code naming Cue::Hit at all - it is not \
         reading the tree it thinks it is"
    );
}

// ---------------------------------------------------------------------------
// The recorded bank.
// ---------------------------------------------------------------------------

/// **Every cue is a recording** (operator, 2026-10-03: "we don't use any more
/// procedural ones … real sound effects are nice"). The synthesizer stays as
/// the fallback for a file that fails to decode, and this is what says none
/// does: a cue that loses its row, or a file that stops decoding, is red here
/// rather than quietly synthesized.
#[test]
fn every_cue_is_a_recording() {
    use client::sound_bank;
    for cue in Cue::ALL {
        assert!(sound_bank::recorded(cue), "{cue:?} has no recording");
        let Some((pcm, takes)) = sound_bank::recording(cue) else {
            panic!("{cue:?}'s recording does not decode");
        };
        assert_eq!(
            sound_bank::pcm(cue),
            (pcm, takes),
            "{cue:?} plays something other than its recording"
        );
        if sound_bank::whole(cue) {
            assert_eq!(takes, 1, "{cue:?} is a whole file, not takes");
        }
    }
}

/// A recorded bed loops: its last sample flows into its first, and its level
/// does not dip across the join — the same gate `the_bed_loops_without_a_seam`
/// holds the synthesized beds to, on the samples that actually play.
#[test]
fn every_recorded_bed_loops_without_a_seam() {
    use client::sound_bank;
    for cue in Cue::ALL.iter().filter(|c| c.is_bed()) {
        let (pcm, _) = sound_bank::recording(*cue).expect("a recorded bed");
        let s: Vec<f32> = pcm.iter().map(|v| *v as f32 / i16::MAX as f32).collect();
        let n = s.len();
        assert!(
            n > SAMPLE_RATE as usize * 4,
            "{cue:?} is under four seconds"
        );
        let step = (s[0] - s[n - 1]).abs();
        assert!(step < 0.25, "{cue:?}'s loop point steps by {step}");
        let w = SAMPLE_RATE as usize / 10;
        let mut join: Vec<f32> = s[n - w..].to_vec();
        join.extend_from_slice(&s[..w]);
        let middle = rms(&s[n / 2 - w..n / 2 + w]);
        let ratio = rms(&join) / middle;
        assert!(
            ratio > 0.5 && ratio < 2.0,
            "{cue:?}'s loop join is {ratio:.2}x its own level"
        );
    }
}

/// **A charging pig snorts fast, and the hunt's start is an edge** (wire
/// v99: an animal's `crouched` is its hunt). The pig's near register is its
/// charge, at `CHARGE_SNORT_PERIOD_S`; `rouse` answers true once, on the
/// frame the hunt starts, and never for an animal first seen mid-hunt.
#[test]
fn a_charging_pig_snorts_fast_and_the_hunt_is_an_edge() {
    use client::sound::voice::{Voices, CHARGE_SNORT_PERIOD_S, VOICE_JITTER};
    let pig = (0..sim_core::limits::MAX_MOBS)
        .find(|&s| sim_core::mob::kind_of(s) == sim_core::mob::MOB_PIG)
        .expect("no pig slot");
    let dt = 0.05f32;
    let mut s = Voices::default();
    assert!(!s.rouse(pig, true), "a pig seen mid-charge was announced");
    s.due(pig, true, dt); // prime
    let mut t = 0.0f32;
    while s.due(pig, true, dt).is_none() {
        t += dt;
        assert!(
            t <= CHARGE_SNORT_PERIOD_S * (1.0 + VOICE_JITTER) + dt * 2.0,
            "a charging pig waited {t:.2}s to snort"
        );
    }
    assert!(!s.rouse(pig, false), "calming down is not a hunt");
    assert!(s.rouse(pig, true), "the charge's start went unvoiced");
    assert!(!s.rouse(pig, true), "a held charge announced twice");
}

// ---- the arc, heard (`ui::arc::work_cue`) -----------------------------------

/// What a work changing sounds like, island-wide: the Gate opening and a
/// countdown starting are thunder, a work waking, burning or fed again is
/// the chime, a tank going dry is silent.
#[test]
fn a_work_event_plays_the_cue_its_table_names() {
    use client::ui::arc::{frame_work_cue, work_cue};
    use client_core::arc::ArcView;
    use sim_core::works::{
        WORK_EV_CONVOY, WORK_EV_COUNTDOWN, WORK_EV_EMBERS, WORK_EV_FALLBACK, WORK_EV_LIT,
        WORK_EV_MAX, WORK_EV_OPENED, WORK_EV_REKINDLED,
    };
    // (what, with a tank, tankless)
    let table: [(u32, Option<Cue>, Option<Cue>); 7] = [
        (WORK_EV_OPENED, Some(Cue::GateChime), Some(Cue::GateChime)),
        (WORK_EV_LIT, Some(Cue::GateChime), Some(Cue::Thunder)),
        (WORK_EV_FALLBACK, None, Some(Cue::Thunder)),
        // Only a finale nobody fed goes dark without a tank.
        (WORK_EV_EMBERS, None, Some(Cue::Thunder)),
        (
            WORK_EV_REKINDLED,
            Some(Cue::GateChime),
            Some(Cue::GateChime),
        ),
        (WORK_EV_COUNTDOWN, Some(Cue::Thunder), Some(Cue::Thunder)),
        // A convoy is read, not heard: its line says it.
        (WORK_EV_CONVOY, None, None),
    ];
    assert_eq!(table.len() as u32, WORK_EV_MAX, "an event kind is missing");
    for (what, tanked, tankless) in table {
        assert_eq!(work_cue(what as u8, false), tanked, "event {what} tanked");
        assert_eq!(
            work_cue(what as u8, true),
            tankless,
            "event {what} tankless"
        );
    }
    assert_eq!(work_cue(0, true), None);
    assert_eq!(work_cue(WORK_EV_MAX as u8 + 1, true), None);

    // A frame plays one cue, thunder over the chime, and a work whose row
    // has not arrived is silent.
    let mut a = ArcView {
        count: 3,
        ..ArcView::default()
    };
    a.works[0].known = true;
    a.works[0].def.fuel_max = 1000;
    a.works[1].known = true;
    a.works[1].def.act = 3;
    let lit = WORK_EV_LIT as u8;
    assert_eq!(frame_work_cue(&a, &[]), None);
    assert_eq!(frame_work_cue(&a, &[(0, lit, 0)]), Some(Cue::GateChime));
    assert_eq!(frame_work_cue(&a, &[(1, lit, 0)]), Some(Cue::Thunder));
    assert_eq!(
        frame_work_cue(&a, &[(1, lit, 0), (0, lit, 0)]),
        Some(Cue::Thunder)
    );
    assert_eq!(frame_work_cue(&a, &[(2, lit, 0)]), None, "an unknown row");
    // The crown going has a sound of its own, over the thunder; going dark
    // is thunder.
    a.works[2].known = true;
    a.works[2].def.act = sim_core::works::ACT_FINALE;
    let dark = WORK_EV_EMBERS as u8;
    assert_eq!(
        frame_work_cue(&a, &[(1, lit, 0), (2, lit, 0)]),
        Some(Cue::CrownGoes)
    );
    assert_eq!(frame_work_cue(&a, &[(2, dark, 0)]), Some(Cue::Thunder));
    a.works[2].known = false;
    assert_eq!(frame_work_cue(&a, &[(255, lit, 0)]), None, "past the table");
}

/// The arc's cues reach the speakers. The mixer refuses a positional cue
/// with no place and counts it as dropped, so every cue `work_cue` names
/// (played as an own-fact) must be admitted, and a lock solve, placed at
/// the ears, must be too — far from the origin, so a solve placed there
/// instead would be culled.
#[test]
fn the_arc_s_cues_are_admitted_by_a_mixer_frame() {
    use client::ui::arc::{solve_request, work_cue};
    use sim_core::works::WORK_EV_MAX;
    let ears = [900.0, 12.0, -700.0];
    let mix = Mix::default();
    let admitted = |req: Request| {
        let mut m = Mixer::new();
        m.push(req);
        let started: Vec<Cue> = m.tick(16.0, ears, 0, &mix).iter().map(|s| s.cue).collect();
        (started, m.dropped)
    };

    assert!(solve_request(&[], ears).is_none(), "no solve, no sound");
    let solve = solve_request(&[(0, 7), (1, 9)], ears).expect("a solve is heard");
    assert_eq!(solve.cue, Cue::Unlock);
    assert_eq!(admitted(solve), (vec![Cue::Unlock], 0), "the solve");

    assert_eq!(
        admitted(Request::own(Cue::CrownGoes)),
        (vec![Cue::CrownGoes], 0)
    );
    for what in 0..=WORK_EV_MAX as u8 {
        for tankless in [false, true] {
            if let Some(cue) = work_cue(what, tankless) {
                assert_eq!(
                    admitted(Request::own(cue)),
                    (vec![cue], 0),
                    "work event {what}, tankless {tankless}"
                );
            }
        }
    }
}

/// THE SEVERED GATE opening, paid or on its own hour, asks the score for
/// its song; nothing else a work does, no other work, and no row that has
/// not arrived does.
#[test]
fn the_gate_opening_asks_the_score_for_its_song() {
    use client::ui::arc::{frame_score_answer, GATE_TRACK};
    use client_core::arc::ArcView;
    use sim_core::works::{WORK_EV_FALLBACK, WORK_EV_LIT, WORK_EV_MAX};
    assert!(music::WORLD.contains(&GATE_TRACK), "{GATE_TRACK:?}");
    let mut a = ArcView {
        count: 4,
        ..ArcView::default()
    };
    // An act III work with a tank, the Gate (past act II, no tank), and a
    // tankless act II work; row 3 has not arrived.
    a.works[0].known = true;
    a.works[0].def.act = 3;
    a.works[0].def.fuel_max = 1000;
    a.works[1].known = true;
    a.works[1].def.act = 3;
    a.works[2].known = true;
    a.works[2].def.act = 2;
    a.works[3].def.act = 3;
    for what in 0..=WORK_EV_MAX as u8 {
        let opens = matches!(what as u32, WORK_EV_LIT | WORK_EV_FALLBACK);
        assert_eq!(
            frame_score_answer(&a, &[(1, what, 0)]),
            opens.then_some(GATE_TRACK),
            "the Gate, event {what}"
        );
        for other in [0u8, 2, 3, 255] {
            assert_eq!(
                frame_score_answer(&a, &[(other, what, 0)]),
                None,
                "work {other}, event {what}"
            );
        }
    }
    let lit = WORK_EV_LIT as u8;
    assert_eq!(frame_score_answer(&a, &[]), None);
    assert_eq!(
        frame_score_answer(&a, &[(0, lit, 0), (1, lit, 7)]),
        Some(GATE_TRACK)
    );
}

// ---- the countdown's toll (`ui::arc::Toll`) ----------------------------------

mod toll {
    use super::{Cue, Mix, Mixer};
    use client::ui::arc::{toll_mark, Toll, TOLL_CUE, TOLL_FROM_H, TOLL_GAIN, TOLL_LAST_MIN};
    use client_core::arc::ArcView;
    use sim_core::limits::TICK_HZ;
    use sim_core::works::{WORK_COUNTDOWN, WORK_LIT};

    const SEC: i64 = TICK_HZ as i64;
    const MIN: i64 = 60 * SEC;
    const HOUR: i64 = 60 * MIN;
    /// The tick the test's countdown opens on.
    const OPENS: u32 = 3_000_000;

    /// An island whose Gate (work 1) counts down to [`OPENS`], beside a
    /// sealed work.
    fn counting() -> ArcView {
        let mut a = ArcView {
            count: 2,
            ..ArcView::default()
        };
        for w in &mut a.works[..2] {
            w.known = true;
            w.synced = true;
        }
        let g = &mut a.works[1];
        g.def.act = 3;
        g.def.countdown = (12 * HOUR) as u64;
        g.state = WORK_COUNTDOWN;
        g.lights_at = OPENS;
        a
    }

    /// One frame with `left` ticks to go: whether it tolled.
    fn at(t: &mut Toll, a: &ArcView, left: i64) -> bool {
        t.step(a, (OPENS as i64 - left) as f64).is_some()
    }

    /// The ticks left at every toll from `from` down to `to`, a frame every
    /// `dt` ticks.
    fn tolls(t: &mut Toll, a: &ArcView, from: i64, to: i64, dt: i64) -> Vec<i64> {
        (0..=(from - to) / dt)
            .map(|i| from - i * dt)
            .filter(|&left| at(t, a, left))
            .collect()
    }

    #[test]
    fn a_mark_is_the_hour_or_the_last_minute_it_passed() {
        let m = |left: i64| toll_mark(left as f64);
        assert_eq!(m(6 * HOUR), 360, "a countdown starts on its mark");
        assert_eq!(m(6 * HOUR - 1), 360);
        assert_eq!(m(5 * HOUR), 300);
        for early in [6 * HOUR + 1, 12 * HOUR, 24 * HOUR] {
            assert_eq!(m(early), 420, "one mark before the bells begin");
        }
        assert_eq!(m(HOUR + 1), 120);
        assert_eq!(m(HOUR), 60);
        let last = TOLL_LAST_MIN as i64 * MIN;
        assert_eq!(m(last + 1), 60, "the last hour waits for its minutes");
        assert_eq!(m(last), TOLL_LAST_MIN);
        assert_eq!(m(MIN + 1), 2);
        assert_eq!(m(30 * SEC), 1);
        assert_eq!(m(1), 1);
        assert_eq!(m(0), 0, "due is the opening's own sound");
        assert_eq!(m(-5 * SEC), 0);
    }

    /// A twelve-hour countdown, a frame a second: silent until its last
    /// [`TOLL_FROM_H`] hours, then one toll at each whole hour left and one a
    /// minute in the last few, and the opening is no toll. Each toll
    /// is the far bell, an own-fact the mixer admits wherever the ears are.
    #[test]
    fn a_countdown_tolls_each_hour_then_each_last_minute() {
        let a = counting();
        let mut t = Toll::default();
        let heard = tolls(&mut t, &a, 12 * HOUR, -10 * SEC, SEC);
        let want: Vec<i64> = (1..=TOLL_FROM_H as i64)
            .rev()
            .map(|h| h * HOUR)
            .chain((1..=TOLL_LAST_MIN as i64).rev().map(|m| m * MIN))
            .collect();
        assert_eq!(heard, want);

        let mut t = Toll::default();
        assert!(!at(&mut t, &a, 2 * HOUR + 1));
        let req = t
            .step(&a, (OPENS as i64 - 2 * HOUR) as f64)
            .expect("the two-hour mark tolled");
        assert_eq!((req.cue, req.at, req.gain), (TOLL_CUE, None, TOLL_GAIN));
        let mut mixer = Mixer::new();
        mixer.push(req);
        let started: Vec<Cue> = mixer
            .tick(16.0, [900.0, 12.0, -700.0], 0, &Mix::default())
            .iter()
            .map(|s| s.cue)
            .collect();
        assert_eq!((started, mixer.dropped), (vec![TOLL_CUE], 0));
    }

    /// A clock estimate trailing the tick a paid countdown started on reads
    /// it a little over its length: still no toll until the first hour
    /// down, not one right behind the start's thunder.
    #[test]
    fn a_trailing_clock_hears_no_toll_at_the_start() {
        let mut a = counting();
        a.works[1].def.countdown = (6 * HOUR) as u64;
        let mut t = Toll::default();
        assert!(!at(&mut t, &a, 6 * HOUR + 2), "the start tolled");
        assert!(!at(&mut t, &a, 6 * HOUR + 1));
        assert!(!at(&mut t, &a, 6 * HOUR - 1), "the estimate caught up");
        assert!(!at(&mut t, &a, 5 * HOUR + 1));
        assert!(at(&mut t, &a, 5 * HOUR));
    }

    /// A join mid-countdown has passed no mark: it hears the next one.
    #[test]
    fn a_join_mid_countdown_waits_for_the_next_mark() {
        let a = counting();
        let mut t = Toll::default();
        assert!(!at(&mut t, &a, 3 * HOUR + 20 * MIN), "the join tolled");
        assert!(!at(&mut t, &a, 3 * HOUR + 1));
        assert!(at(&mut t, &a, 3 * HOUR));
    }

    /// A mark tolls once: the estimate settling back over it, then forward
    /// again, is silent, and a frame that leaps marks tolls one. Two
    /// countdowns passing marks on one frame are one toll.
    #[test]
    fn a_mark_tolls_once() {
        let mut a = counting();
        let mut t = Toll::default();
        assert!(!at(&mut t, &a, 2 * HOUR + 1));
        assert!(at(&mut t, &a, 2 * HOUR - 1));
        assert!(!at(&mut t, &a, 2 * HOUR + 3), "back over the mark");
        assert!(!at(&mut t, &a, 2 * HOUR - 2), "the mark again");
        assert!(at(&mut t, &a, 30 * SEC), "the leap");
        assert!(!at(&mut t, &a, 20 * SEC));
        assert!(!at(&mut t, &a, -SEC), "the opening tolled");

        a.count = 3;
        a.works[2] = a.works[1];
        let mut t = Toll::default();
        assert!(!at(&mut t, &a, HOUR + 1));
        assert!(at(&mut t, &a, HOUR));
    }

    /// The watch reads a countdown afresh after the arc lost its sync (a
    /// rejoin's drip) and after the work left the countdown.
    #[test]
    fn a_resync_or_a_new_countdown_starts_over() {
        let mut a = counting();
        let mut t = Toll::default();
        assert!(!at(&mut t, &a, 5 * HOUR + 1));
        a.works[0].synced = false;
        assert!(!at(&mut t, &a, 5 * HOUR - 1), "an unsynced arc tolled");
        a.works[0].synced = true;
        assert!(!at(&mut t, &a, 4 * HOUR - 1), "the last session's mark");
        assert!(at(&mut t, &a, 3 * HOUR));

        a.works[1].state = WORK_LIT;
        assert!(!at(&mut t, &a, HOUR));
        a.works[1].state = WORK_COUNTDOWN;
        assert!(!at(&mut t, &a, 2 * HOUR - 1), "an old countdown's mark");
        assert!(at(&mut t, &a, HOUR));
    }
}

// ---- the Verdigris counter (`sound::geiger`) --------------------------------

mod geiger {
    use client::sound::geiger::{self, Geiger, BURST_CLICKS, FLOOR, FULL_HZ};
    use sim_core::blight::{self, Plan};
    use sim_core::terrain;

    const DT: f32 = 1.0 / 60.0;

    fn clicks(g: &mut Geiger, depth: f32, secs: f32) -> Vec<f32> {
        let mut at = Vec::new();
        let frames = (secs / DT) as usize;
        for i in 0..frames {
            if g.due(depth, DT) {
                at.push(i as f32 * DT);
            }
        }
        at
    }

    /// The rate follows the field, and nothing ticks out of it.
    #[test]
    fn the_counter_counts_the_field() {
        let full = clicks(&mut Geiger::default(), 1.0, 60.0).len() as f32;
        let expect = FULL_HZ * 60.0;
        assert!(
            (full - expect).abs() < expect * 0.15,
            "{full} clicks a minute at full"
        );
        let half = clicks(&mut Geiger::default(), 0.5, 60.0).len() as f32;
        assert!(
            (half / full - 0.5).abs() < 0.12,
            "half the depth, half the clicks"
        );
        assert!(clicks(&mut Geiger::default(), 0.0, 60.0).is_empty());
        assert!(clicks(&mut Geiger::default(), FLOOR * 0.5, 60.0).is_empty());
    }

    /// Poisson, not a metronome: the gaps vary as much as they are long.
    #[test]
    fn the_counter_is_not_a_metronome() {
        let at = clicks(&mut Geiger::default(), 0.3, 120.0);
        let gaps: Vec<f32> = at.windows(2).map(|w| w[1] - w[0]).collect();
        let mean = gaps.iter().sum::<f32>() / gaps.len() as f32;
        let var = gaps.iter().map(|g| (g - mean) * (g - mean)).sum::<f32>() / gaps.len() as f32;
        assert!(var.sqrt() / mean > 0.6, "the gaps are too regular");
    }

    /// A dose that jumps with a hit bursts; the first reading only primes; a
    /// jump with no hit (a vent's second), a drink that lowers it, or a
    /// reset, does not.
    #[test]
    fn a_dose_bursts_and_the_first_reading_primes() {
        let mut g = Geiger::default();
        g.hurt();
        g.dose(40);
        assert!(
            clicks(&mut g, 0.0, 0.5).is_empty(),
            "the first reading primed"
        );
        g.hurt();
        g.dose(42);
        assert!(clicks(&mut g, 0.0, 0.5).is_empty(), "a creep is not a bite");
        g.dose(49);
        assert!(
            clicks(&mut g, 0.0, 0.5).is_empty(),
            "a vent's rise is not a bite"
        );
        g.hurt();
        g.dose(55);
        assert_eq!(
            clicks(&mut g, 0.0, 0.5).len(),
            BURST_CLICKS as usize,
            "a bite bursts"
        );
        g.hurt();
        g.dose(10);
        assert!(clicks(&mut g, 0.0, 0.5).is_empty(), "the tonic is quiet");
        g.reset();
        g.hurt();
        g.dose(80);
        assert!(clicks(&mut g, 0.0, 0.5).is_empty(), "a rejoin primes again");
    }

    /// A hitch does not buy a volley.
    #[test]
    fn a_hitch_does_not_buy_a_burst() {
        let mut g = Geiger::default();
        g.due(1.0, 5.0);
        // No backlog carried out of the hitch: the next tenth of a second
        // clicks as a tenth of a second at full depth does (1.4 expected).
        assert!(
            clicks(&mut g, 1.0, 0.1).len() <= 4,
            "a hitch carried a backlog"
        );
    }

    /// The counter reads the field as the meter does: nothing on the beach,
    /// nothing in the town, and the heart loud.
    #[test]
    fn the_counter_is_quiet_on_the_beach_and_in_town() {
        let seed = 20260731;
        let haven = terrain::haven(seed);
        let plan = Plan::new(seed, 3, &haven);
        let now = blight::now(&plan, &haven, 168 * blight::TICKS_PER_HOUR, 2);
        let (tx, tz) = blight::ward_centre(&haven);
        let step = 48.0;
        let n = (terrain::ISLAND_SIZE / step) as i32;
        for iz in 0..n {
            for ix in 0..n {
                let (x, z) = ((ix as f32 + 0.5) * step, (iz as f32 + 0.5) * step);
                let feet = terrain::ground(seed, &haven, x, z);
                let town = (x - tx).hypot(z - tz) < blight::WARD_IN_M;
                if feet < terrain::BEACH_MAX_H || town {
                    assert_eq!(
                        geiger::field(&now, seed, &haven, x, z, feet),
                        0.0,
                        "the counter ticks at ({x},{z}) (town {town})"
                    );
                }
            }
        }
        let (hx, hz) = terrain::FEL_HEART;
        let feet = terrain::ground(seed, &haven, hx, hz);
        if feet >= terrain::BEACH_MAX_H {
            assert!(
                geiger::field(&now, seed, &haven, hx, hz, feet) > 0.9,
                "the heart is loud"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// A grenade's hiss.
// ---------------------------------------------------------------------------

/// The hiss played out: the real beat, mixer and take length, a frame at a
/// time. `lit(t)` is what burns at `t`; returns each start's time and place
/// and when its voice ends.
fn hissed(
    fps: f32,
    secs: f32,
    lit: impl Fn(f32) -> Vec<(u32, [f32; 3])>,
) -> Vec<(f32, [f32; 3], f32)> {
    let (pcm, takes) = client::sound_bank::recording(Cue::Sizzle).expect("the recording");
    let take_s = pcm.len() as f32 / f32::from(takes) / SAMPLE_RATE as f32;
    let (mut hisses, mut m, mix) = (Hisses::default(), Mixer::new(), Mix::default());
    let mut voices: Vec<(f32, [f32; 3], f32)> = Vec::new();
    let dt = 1.0 / fps;
    for frame in 0..(secs * fps) as u32 {
        let t = frame as f32 * dt;
        hisses.tick(dt, AT_ORIGIN, &mut lit(t), |at| {
            m.push(Request::at(Cue::Sizzle, at))
        });
        let live = voices.iter().filter(|v| v.2 > t).count();
        let mut of = [0u8; CUE_COUNT];
        of[Cue::Sizzle.idx()] = live as u8;
        m.set_live_of(of);
        for s in m.tick(dt * 1000.0, AT_ORIGIN, live, &mix) {
            voices.push((t, s.at.unwrap(), t + take_s / s.speed));
        }
    }
    voices
}

fn sounding(voices: &[(f32, [f32; 3], f32)], t: f32) -> usize {
    voices.iter().filter(|v| v.0 <= t && t < v.2).count()
}

/// **The hiss is the fuse**: from the throw on without a gap or a pile, handed
/// from the flight to the stack it comes down as, and over within half a
/// second of the blast or of a dud going out. A stack missing for a few
/// frames while the shard resends its list starts nothing twice.
#[test]
fn a_grenade_hisses_for_as_long_as_it_burns() {
    const LANDS: f32 = 1.0;
    const OUT: f32 = 3.0;
    let lit = |t: f32| match t {
        t if t < LANDS => vec![(u32::MAX, [3.0 + 14.0 * t, 1.0, 0.0])],
        t if (2.0..2.1).contains(&t) => vec![],
        t if t < OUT => vec![(7, [17.0, 0.1, 0.0])],
        _ => vec![],
    };
    for fps in [20.0, 60.0, 144.0] {
        let voices = hissed(fps, 5.0, lit);
        for ms in 100..5000 {
            let t = ms as f32 / 1000.0;
            let n = sounding(&voices, t);
            assert!(n <= 2, "{n} voices at {t} s, {fps} fps");
            assert!(n >= 1 || t > OUT, "silent at {t} s, {fps} fps");
            assert!(n == 0 || t < OUT + 0.5, "hissing at {t} s, {fps} fps");
        }
        assert!(voices.iter().any(|v| v.0 < LANDS) && voices.iter().any(|v| v.1[1] < 0.5));
    }
}

/// Many at once: the nearest three, each without a gap, never past what one
/// cue may hold, and the fourth takes over when one of them blows.
#[test]
fn a_pile_of_grenades_hisses_at_the_nearest() {
    let lit = |t: f32| {
        let first = if t < 2.0 { 0 } else { 1 };
        (first..9)
            .map(|i| (i, [4.0 + 3.0 * i as f32, 0.0, 0.0]))
            .collect()
    };
    let voices = hissed(60.0, 4.0, lit);
    for ms in (0..3900).step_by(5) {
        assert!(sounding(&voices, ms as f32 / 1000.0) <= MAX_SAME_CUE as usize);
    }
    let gaps = |x: f32, from: f32, to: f32| {
        let of: Vec<_> = voices.iter().copied().filter(|v| v.1[0] == x).collect();
        (0..)
            .map(|i| from + i as f32 * 0.01)
            .take_while(|t| *t < to)
            .filter(|t| sounding(&of, *t) == 0)
            .count()
    };
    assert_eq!(gaps(4.0, 0.1, 2.0) + gaps(7.0, 0.1, 3.9), 0);
    assert_eq!(gaps(13.0, 2.6, 3.9), 0, "the next one never took over");
    assert!(voices.iter().all(|v| v.1[0] < 14.0), "one too many hissed");
}

/// The takes join: laid over each other on the beat, the level holds, no
/// sample jumps more than two takes at once could, and each ends at nothing.
#[test]
fn a_hiss_joins_itself_without_a_click() {
    let (pcm, takes) = client::sound_bank::recording(Cue::Sizzle).expect("the recording");
    let takes: Vec<Vec<f32>> = pcm
        .chunks(pcm.len() / takes as usize)
        .map(|t| t.iter().map(|&s| f32::from(s) / 32_768.0).collect())
        .collect();
    let step = |s: &[f32]| s.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()));
    let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
    let sr = SAMPLE_RATE as f32;
    let beat = (hiss::BEAT_S * sr) as usize;
    let inside = takes.iter().map(|t| step(t)).fold(0.0, f32::max);
    let mut out = vec![0.0f32; beat * 41];
    for i in 0..40 {
        // A frame early or late, as a start is.
        let jitter = [0, 300, 700, 150][i % 4];
        for (o, s) in out[i * beat + jitter..].iter_mut().zip(&takes[i * 3 % 4]) {
            *o += s;
        }
    }
    for t in &takes {
        let ends = t[0].abs().max(t[t.len() - 1].abs());
        assert!(ends < 0.005, "a take starts or ends at {ends}");
    }
    assert!(step(&out) < inside * 1.42, "{} v {inside}", step(&out));
    let body = &out[beat..beat * 39];
    let mean = rms(body);
    for w in body.chunks_exact((0.05 * sr) as usize) {
        let db = 20.0 * (rms(w) / mean).log10();
        assert!(db.abs() < 3.0, "the level moves {db:.1} dB at a join");
    }
}

/// A grenade's hiss is louder than the loudest of a footstep beside it, from
/// as far as it must be run from.
#[test]
fn a_hiss_is_over_the_steps_around_it() {
    let loudest = |cue: Cue| {
        let (pcm, _) = client::sound_bank::recording(cue).expect("a recording");
        let ms50 = SAMPLE_RATE as usize / 20;
        let power = |w: &[i16]| w.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>();
        let top = pcm.chunks_exact(ms50).map(power).fold(0.0, f64::max);
        (top / ms50 as f64).sqrt() as f32
    };
    let (hiss, step) = (loudest(Cue::Sizzle), loudest(Cue::RemoteStepGrass));
    for d in [2.0, 10.0, 20.0] {
        let at = |cue: Cue| cue.def().gain * falloff(d, cue.def().radius_m);
        let (h, s) = (hiss * at(Cue::Sizzle), step * at(Cue::RemoteStepGrass));
        assert!(h > s, "{h} under a footstep's {s} at {d} m");
    }
    assert!(Cue::Sizzle.def().priority > Cue::RemoteStepGrass.def().priority);
}
