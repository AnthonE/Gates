//! Footsteps: when one happens, and what it lands on.
//!
//! Two facts, both pure, both testable without a window:
//!
//! - **Cadence is distance, not time.** One step per [`stride_m`] of ground
//!   covered. A timer would make a sprinting player's steps land at the same
//!   rate as a walking player's, which is the tell that gives away a
//!   footstep system built on a clock; distance gets sprint cadence for free
//!   and costs one subtraction.
//! - **The surface is the terrain's, not a guess.** `terrain::splat` already
//!   answers "what is the ground made of here" for the renderer's own
//!   blending, and it is a pure function of the seed and the position. The
//!   footstep reads the same four weights the ground is drawn with, so the
//!   sound cannot disagree with the picture — which is the whole reason the
//!   reference records barefoot footsteps per surface (`reference/AUDIO.md`
//!   §5) and then has to keep the surface tables in sync by hand.
//!
//! The channel order is `terrain::splat`'s own: `[sand, grass, forest floor,
//! rock]`. `TERRAIN.md` owns it; this module reads it and must not restate it
//! as a number.

use super::Cue;
use sim_core::movement::{SPRINT_SPEED, WALK_SPEED};

/// Metres of ground covered per footstep at walking speed and below
/// (`DECISIONS.md` §open, "audio v0").
///
/// Not measured against the reference — a stride is a knob and this one ships
/// at roughly a walking pace for a 1.6 m eye.
pub const STRIDE_M: f32 = 0.85;

/// Metres per footstep at full sprint. A runner lengthens their stride far
/// more than they quicken it, so sprint cadence stays near walk cadence
/// (~3.5 steps/s). At [`STRIDE_M`] a sprint was 6.5 steps a second, and the
/// recorded steps piled into a clatter.
pub const SPRINT_STRIDE_M: f32 = 1.5;

/// Where the stride starts to lengthen, m/s: half a metre a second over a
/// walk, because a sampled speed jitters frame to frame and a walk's
/// cadence should not jitter with it.
const STRIDE_RAMP_FROM: f32 = WALK_SPEED + 0.5;

/// The stride at a speed: [`STRIDE_M`] at a walk, growing to
/// [`SPRINT_STRIDE_M`] at sprint speed.
pub fn stride_m(speed: f32) -> f32 {
    let t = ((speed - STRIDE_RAMP_FROM) / (SPRINT_SPEED - STRIDE_RAMP_FROM)).clamp(0.0, 1.0);
    STRIDE_M + (SPRINT_STRIDE_M - STRIDE_M) * t
}

/// Below this speed nothing is heard at all, m/s. Stops a player nudged by a
/// collision resolve from ticking the odometer into a step.
pub const STEP_MIN_SPEED: f32 = 0.4;

/// The speed at which a footstep is at full gain, m/s. Slower is quieter,
/// linearly, floored at [`STEP_MIN_GAIN`] — the reference's mix has footsteps
/// as one of the two things ambience is EQ-carved to make room for
/// (`reference/AUDIO.md` §4), so they are never inaudible, only quieter.
pub const STEP_FULL_SPEED: f32 = 5.5;
/// The quietest a footstep gets.
pub const STEP_MIN_GAIN: f32 = 0.45;

/// How cold the ground must be for a step to land in snow: the Snow biome's
/// own edge (`sim_core::terrain::COLD_BIOME_AT`, which this crate does not
/// depend on).
pub const SNOW_UNDERFOOT: f32 = 0.5;

/// Which footstep a splat weight set calls for.
///
/// **Argmax, not a blend.** A blended footstep is two samples at partial gain,
/// which is two voices out of [`super::VOICE_CAP`] for one step and sounds
/// like neither surface. The dominant channel is what the ground mostly is.
/// `cold` is the ground's (`sim_core::terrain::cold`): where the snow lies
/// all year it is the ground, whatever identity it lies on.
pub fn surface_cue(splat: [u8; 4], below_sea: bool, cold: f32) -> Cue {
    if below_sea {
        return Cue::StepWater;
    }
    if cold >= SNOW_UNDERFOOT {
        return Cue::StepSnow;
    }
    let mut best = 0usize;
    for (i, w) in splat.iter().enumerate() {
        if *w > splat[best] {
            best = i;
        }
    }
    match best {
        0 => Cue::StepSand,
        1 => Cue::StepGrass,
        2 => Cue::StepLitter,
        _ => Cue::StepRock,
    }
}

/// The positional twin of a local footstep cue — the same surface heard at
/// another body (`render/audio.rs::remote_steps` is the producer). Identity
/// on anything that is not a footstep: only the step family has remote
/// twins, and every caller feeds this [`surface_cue`]'s own output.
pub fn remote(cue: Cue) -> Cue {
    match cue {
        Cue::StepSand => Cue::RemoteStepSand,
        Cue::StepGrass => Cue::RemoteStepGrass,
        Cue::StepLitter => Cue::RemoteStepLitter,
        Cue::StepRock => Cue::RemoteStepRock,
        Cue::StepWater => Cue::RemoteStepWater,
        Cue::StepWood => Cue::RemoteStepWood,
        Cue::StepSnow => Cue::RemoteStepSnow,
        Cue::StepConcrete => Cue::RemoteStepConcrete,
        Cue::StepMetal => Cue::RemoteStepMetal,
        other => other,
    }
}

/// The odometer. One per body being listened to: the local player's lives in
/// `render/audio.rs::Sound` and reads the predictor; each remote body
/// carries its own (`render/audio.rs::RemoteSteps`) and reads the
/// interpolator, which is the only truth a client has about someone else's
/// feet.
#[derive(Default)]
pub struct Steps {
    /// Ground covered since the last step, metres.
    travelled: f32,
    /// The stride `travelled` was banked against, metres (0 before the first
    /// moving sample). When the pace changes the banked ground is rescaled to
    /// the new stride, so ground banked at a sprint and spent at a walk cannot
    /// buy an extra step.
    stride: f32,
    /// Last sampled position, or `None` before the first sample.
    last: Option<[f32; 3]>,
    /// Last sampled speed, m/s — the gain of the step that fires.
    speed: f32,
}

/// What a sampled frame produced.
pub struct Step {
    /// 0..1, from the speed the step was taken at.
    pub gain: f32,
}

impl Steps {
    /// Sample this frame's position. Returns a step when one lands.
    ///
    /// `grounded` is the predictor's own flag: **airborne travel does not tick
    /// the odometer, and landing does not release a burst of banked steps.**
    /// A jump that covered 4 m would otherwise fire five footsteps at the
    /// moment of touchdown.
    pub fn sample(&mut self, pos: [f32; 3], grounded: bool, dt_s: f32) -> Option<Step> {
        self.sample_with(pos, grounded, dt_s, None)
    }

    /// [`Steps::sample`], with the metres per step given rather than taken
    /// from [`stride_m`] — a remote body's drawn gait knows how far apart its
    /// feet land, and its footsteps should land with them.
    pub fn sample_with(
        &mut self,
        pos: [f32; 3],
        grounded: bool,
        dt_s: f32,
        stride: Option<f32>,
    ) -> Option<Step> {
        // `?` on the first frame: establish the origin, walk nowhere.
        let last = self.last.replace(pos)?;
        if !grounded {
            // Keep the position current (so the next grounded frame measures
            // from where we landed, not from where we jumped) and bank
            // nothing.
            self.travelled = 0.0;
            return None;
        }
        // Horizontal only. A slope should not cost extra steps for the height
        // it gained, and a lift or a step-up should cost none at all.
        let dx = pos[0] - last[0];
        let dz = pos[2] - last[2];
        let d = (dx * dx + dz * dz).sqrt();
        self.speed = if dt_s > 0.0 { d / dt_s } else { 0.0 };
        if self.speed < STEP_MIN_SPEED {
            return None;
        }
        let stride = stride.unwrap_or_else(|| stride_m(self.speed)).max(0.1);
        if self.stride > 0.0 {
            // Exactly 1.0 at a steady pace, so a walk's arithmetic is untouched.
            self.travelled *= stride / self.stride;
        }
        self.stride = stride;
        self.travelled += d;
        if self.travelled < stride {
            return None;
        }
        // Subtract rather than zero: a frame that covered two strides has the
        // second one's ground already banked, so cadence stays honest at low
        // frame rates instead of quietly dropping steps. Capped at one stride
        // of banked ground, because a hitch that covered ten metres must not
        // buy a burst of eleven footsteps once the frames come back.
        self.travelled = (self.travelled - stride).min(stride);
        let t = (self.speed / STEP_FULL_SPEED).clamp(0.0, 1.0);
        Some(Step {
            gain: STEP_MIN_GAIN + (1.0 - STEP_MIN_GAIN) * t,
        })
    }

    /// Forget where we were — a teleport, a respawn, or a new world. Without
    /// this the next sample measures the whole jump as ground covered and
    /// fires a step for every stride of it.
    pub fn reset(&mut self) {
        self.travelled = 0.0;
        self.last = None;
        self.speed = 0.0;
    }
}

/// Water covered between two strokes, metres.
pub const STROKE_M: f32 = 1.8;

/// A swimmer's strokes: one per [`STROKE_M`] of water covered, louder for a
/// faster swimmer. The steps' odometer for a body with no stride, so a
/// swimmer is heard as a wader is (Rust's swimmers are not silent).
#[derive(Default)]
pub struct Strokes {
    travelled: f32,
    last: Option<[f32; 3]>,
}

impl Strokes {
    /// A stroke's gain when one lands this frame. `swimming` false drops the
    /// banked water, as a step's airborne stretch is dropped; a jump of more
    /// than a few metres in one frame (a respawn) counts as nothing.
    pub fn sample(&mut self, pos: [f32; 3], swimming: bool, dt_s: f32) -> Option<f32> {
        let last = self.last.replace(pos)?;
        if !swimming {
            self.travelled = 0.0;
            return None;
        }
        let (dx, dz) = (pos[0] - last[0], pos[2] - last[2]);
        let d = (dx * dx + dz * dz).sqrt();
        if d > 4.0 {
            return None;
        }
        self.travelled += d;
        if self.travelled < STROKE_M {
            return None;
        }
        self.travelled -= STROKE_M;
        let speed = d / dt_s.max(1e-3);
        Some((0.4 + speed * 0.15).clamp(0.4, 1.0))
    }
}

/// Ladder climbed between two footfalls, metres: every other rung.
pub const RUNG_M: f32 = 0.7;
/// A foot on a rung is a careful one.
pub const RUNG_GAIN: f32 = 0.6;

/// A climber's feet on the rungs: one step per [`RUNG_M`] of height, up or
/// down. The odometers above measure the ground covered, and a ladder covers
/// none.
#[derive(Default)]
pub struct Rungs {
    climbed: f32,
    last: Option<f32>,
}

impl Rungs {
    /// Whether a foot lands this frame. `on` false drops what was banked, and
    /// so does a jump of more than a metre in one frame.
    pub fn sample(&mut self, y: f32, on: bool) -> bool {
        let last = self.last.replace(y);
        let d = last.map_or(0.0, |l| (y - l).abs());
        if !on || d > 1.0 {
            self.climbed = 0.0;
            return false;
        }
        self.climbed += d;
        if self.climbed < RUNG_M {
            return false;
        }
        self.climbed -= RUNG_M;
        true
    }
}
