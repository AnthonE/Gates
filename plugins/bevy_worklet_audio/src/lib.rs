//! Sound for Bevy that keeps playing when a frame is slow.
//!
//! In a browser, Bevy's own audio is mixed on the page's one thread, between
//! frames: a frame that takes too long leaves a hole in the sound. Here the
//! mixer is a small second wasm module on the browser's audio thread, and
//! the game only posts it a few bytes a frame. It needs no
//! `SharedArrayBuffer` and so no special headers, and no files beside your
//! game: the module is inside the crate. On the desktop the same mixer runs
//! in the sound card's callback.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use bevy_worklet_audio::{Audio, Clip, Sound, WorkletAudioPlugin};
//!
//! #[derive(Resource)]
//! struct Zap(Handle<Clip>);
//!
//! fn main() {
//!     App::new()
//!         .add_plugins((DefaultPlugins, WorkletAudioPlugin))
//!         .add_systems(Startup, |mut commands: Commands, assets: Res<AssetServer>| {
//!             commands.insert_resource(Zap(assets.load("zap.ogg")));
//!         })
//!         .add_systems(Update, |mut audio: ResMut<Audio>, zap: Res<Zap>, keys: Res<ButtonInput<KeyCode>>| {
//!             if keys.just_pressed(KeyCode::Space) {
//!                 audio.play(&zap.0, Sound::default().volume(0.5));
//!             }
//!         })
//!         .run();
//! }
//! ```

pub mod mixer;
mod out;

use std::collections::{HashMap, HashSet};

use bevy::asset::io::Reader;
use bevy::asset::{AssetLoader, LoadContext};
use bevy::prelude::*;
use bevy::reflect::TypePath;

use mixer::{Cmd, Place};
pub use mixer::{CLIPS, LOOPS, VOICES};

/// Adds the [`Audio`] resource, the [`Clip`] asset and [`LoopingSound`].
/// After `DefaultPlugins`.
pub struct WorkletAudioPlugin;

/// The set the frame's sounds are sent in, in `PostUpdate` after transforms.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct WorkletAudioSet;

impl Plugin for WorkletAudioPlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<Clip>()
            .register_asset_loader(ClipLoader)
            .insert_resource(Audio::default())
            .insert_non_send(out::Out::open())
            .add_systems(
                PostUpdate,
                (install, follow, flush)
                    .chain()
                    .in_set(WorkletAudioSet)
                    .after(TransformSystems::Propagate),
            );
    }
}

/// A sound file: `.ogg` (Vorbis), `.mp3` or `.wav`. Kept in memory decoded
/// and in mono, so it is for effects and loops; a minute is about 6 MB.
#[derive(Asset, TypePath, Clone)]
pub struct Clip {
    /// The file, which the browser decodes off the page's thread.
    #[cfg(target_arch = "wasm32")]
    pub(crate) file: Vec<u8>,
    #[cfg(target_arch = "wasm32")]
    pub(crate) name: String,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) pcm: mixer::Clip,
}

#[derive(TypePath)]
struct ClipLoader;

impl AssetLoader for ClipLoader {
    type Asset = Clip;
    type Settings = ();
    type Error = std::io::Error;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        _ctx: &mut LoadContext<'_>,
    ) -> Result<Clip, std::io::Error> {
        let mut file = Vec::new();
        reader.read_to_end(&mut file).await?;
        #[cfg(target_arch = "wasm32")]
        return Ok(Clip {
            file,
            name: _ctx.path().to_string(),
        });
        #[cfg(not(target_arch = "wasm32"))]
        out::decode(file).map(|pcm| Clip { pcm })
    }

    fn extensions(&self) -> &[&str] {
        &["ogg", "mp3", "wav"]
    }
}

/// How a clip is played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sound {
    /// 1 is as recorded.
    pub volume: f32,
    /// 2 is twice as fast and an octave up.
    pub pitch: f32,
    /// Where in the world it is; `None` is in both ears at any distance.
    pub at: Option<Vec3>,
    /// How far off it is still at full volume. Past that it halves with each
    /// doubling of the distance.
    pub near: f32,
    /// How far off it can't be heard at all.
    pub far: f32,
    /// Cut what is above this many Hz: a wall in the way, a head under water.
    pub muffle: Option<f32>,
    /// Seconds before it starts ([`Audio::play`] only).
    pub delay: f32,
}

impl Default for Sound {
    fn default() -> Self {
        Self {
            volume: 1.0,
            pitch: 1.0,
            at: None,
            near: 2.0,
            far: 60.0,
            muffle: None,
            delay: 0.0,
        }
    }
}

impl Sound {
    /// At a place in the world, heard from the [`Ear`].
    pub fn at(at: Vec3) -> Self {
        Self {
            at: Some(at),
            ..Self::default()
        }
    }

    pub fn volume(mut self, volume: f32) -> Self {
        self.volume = volume;
        self
    }

    pub fn pitch(mut self, pitch: f32) -> Self {
        self.pitch = pitch;
        self
    }

    /// Full volume within `near` metres, silent past `far`.
    pub fn range(mut self, near: f32, far: f32) -> Self {
        (self.near, self.far) = (near, far);
        self
    }

    pub fn muffle(mut self, hz: f32) -> Self {
        self.muffle = Some(hz);
        self
    }

    pub fn delay(mut self, secs: f32) -> Self {
        self.delay = secs;
        self
    }

    /// What each ear gets, with the listener at `ear`.
    fn place(&self, ear: &GlobalTransform) -> Place {
        let mut p = Place::centre(self.volume.max(0.0));
        p.rate = self.pitch;
        p.lp = self.muffle.map_or(1.0, |hz| mixer::lp_coeff(hz.max(1.0)));
        if let Some(at) = self.at {
            let to = at - ear.translation();
            let dist = to.length();
            let near = self.near.max(0.01);
            // Eased to nothing over the last fifth, so it never cuts off.
            let edge = ((self.far - dist) / (self.far * 0.2).max(0.01)).clamp(0.0, 1.0);
            let gain = self.volume.max(0.0) * near / dist.max(near) * edge;
            // Turned toward an ear the further it is to the side; something
            // on top of you is in both.
            let side = ear.right().dot(to) / dist.max(near);
            let turn = (side.clamp(-1.0, 1.0) * 0.9 + 1.0) * std::f32::consts::FRAC_PI_4;
            (p.r, p.l) = turn.sin_cos();
            p.l *= gain;
            p.r *= gain;
        }
        // One bad number would stay in the filter for good.
        if [p.l, p.r, p.rate, p.lp].iter().all(|v| v.is_finite()) {
            p
        } else {
            Place::centre(0.0)
        }
    }
}

/// Put this where the player listens from: the camera, as a rule. Without
/// one, a [`Sound::at`] is heard from the origin.
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct Ear;

/// A loop that follows its entity and stops when the entity goes: an engine,
/// a fire, a stream. Change it to change the sound.
#[derive(Component, Clone, Debug)]
#[require(Transform)]
pub struct LoopingSound {
    pub clip: Handle<Clip>,
    /// Its `at` is the entity's own place, whatever it says.
    pub sound: Sound,
}

impl LoopingSound {
    pub fn new(clip: Handle<Clip>, sound: Sound) -> Self {
        Self { clip, sound }
    }
}

/// A playing loop, from [`Audio::start`].
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Loop {
    slot: u8,
    run: u32,
}

struct Running {
    run: u32,
    sound: Sound,
    sent: Option<Place>,
}

/// Plays sounds. Take it as `ResMut<Audio>` in any system.
#[derive(Resource)]
pub struct Audio {
    ids: HashMap<AssetId<Clip>, u16>,
    full: bool,
    cmds: Vec<Cmd>,
    shots: Vec<(u16, Sound)>,
    loops: Vec<Option<Running>>,
    /// The slot to look at next, so one just stopped has time to fade.
    next: usize,
    runs: u32,
    running: bool,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            ids: HashMap::new(),
            full: false,
            cmds: Vec::new(),
            shots: Vec::new(),
            loops: (0..LOOPS).map(|_| None).collect(),
            next: 0,
            runs: 0,
            running: false,
        }
    }
}

impl Audio {
    /// Play a clip once. One that hasn't loaded yet is skipped: late is
    /// worse than never for a gunshot. Past [`VOICES`] at once the quietest
    /// gives way.
    pub fn play(&mut self, clip: &Handle<Clip>, sound: Sound) {
        if let Some(id) = self.id(clip.id()) {
            self.shots.push((id, sound));
        }
    }

    /// Start a clip looping; if it is still loading, it starts when it
    /// lands. `None` if [`LOOPS`] are running already. See [`LoopingSound`]
    /// for one that belongs to an entity.
    pub fn start(&mut self, clip: &Handle<Clip>, sound: Sound) -> Option<Loop> {
        let id = self.id(clip.id())?;
        let slot = (0..LOOPS)
            .map(|i| (self.next + i) % LOOPS)
            .find(|i| self.loops[*i].is_none())?;
        self.next = (slot + 1) % LOOPS;
        self.runs = self.runs.wrapping_add(1);
        self.loops[slot] = Some(Running {
            run: self.runs,
            sound,
            sent: None,
        });
        // In from silence: the flush moves it to where it belongs.
        self.cmds.push(Cmd::Hold {
            slot: slot as u8,
            clip: id,
            at: Place::centre(0.0),
        });
        Some(Loop {
            slot: slot as u8,
            run: self.runs,
        })
    }

    /// Change a running loop: where it is, its volume, its pitch.
    pub fn set(&mut self, l: Loop, sound: Sound) {
        if let Some(r) = self.find(l) {
            r.sound = sound;
        }
    }

    /// Stop a loop, with a fade too short to hear. Stopping one twice is
    /// fine.
    pub fn stop(&mut self, l: Loop) {
        if self.find(l).is_some() {
            self.loops[l.slot as usize] = None;
            self.cmds.push(Cmd::Stop { slot: l.slot });
        }
    }

    /// Everything's volume: the player's setting. 1 to start with.
    pub fn set_volume(&mut self, volume: f32) {
        if volume.is_finite() {
            self.cmds.push(Cmd::Master(volume));
        }
    }

    /// Whether sound is coming out. A browser allows none until the player's
    /// first click or key.
    pub fn running(&self) -> bool {
        self.running
    }

    fn find(&mut self, l: Loop) -> Option<&mut Running> {
        self.loops[l.slot as usize]
            .as_mut()
            .filter(|r| r.run == l.run)
    }

    fn id(&mut self, asset: AssetId<Clip>) -> Option<u16> {
        if let Some(id) = self.ids.get(&asset) {
            return Some(*id);
        }
        if self.ids.len() >= CLIPS {
            if !self.full {
                warn!("bevy_worklet_audio holds {CLIPS} clips; the rest are silent");
                self.full = true;
            }
            return None;
        }
        let id = self.ids.len() as u16;
        self.ids.insert(asset, id);
        Some(id)
    }
}

/// Hand the mixer each clip as it loads, and again when its file changes.
fn install(
    mut events: MessageReader<AssetEvent<Clip>>,
    clips: Res<Assets<Clip>>,
    mut audio: ResMut<Audio>,
    mut out: NonSendMut<out::Out>,
) {
    for e in events.read() {
        let (AssetEvent::Added { id } | AssetEvent::Modified { id }) = e else {
            continue;
        };
        if let (Some(clip), Some(n)) = (clips.get(*id), audio.id(*id)) {
            out.install(n, clip);
        }
    }
}

/// Keep each [`LoopingSound`]'s loop where its entity is.
fn follow(
    mut audio: ResMut<Audio>,
    mut ours: Local<HashMap<Entity, (AssetId<Clip>, Loop)>>,
    q: Query<(Entity, &LoopingSound, &GlobalTransform)>,
) {
    let mut seen = HashSet::with_capacity(ours.len());
    for (e, l, gt) in &q {
        seen.insert(e);
        let sound = Sound {
            at: Some(gt.translation()),
            ..l.sound
        };
        match ours.get(&e) {
            Some((clip, run)) if *clip == l.clip.id() => audio.set(*run, sound),
            old => {
                if let Some((_, run)) = old {
                    audio.stop(*run);
                }
                match audio.start(&l.clip, sound) {
                    Some(run) => ours.insert(e, (l.clip.id(), run)),
                    None => ours.remove(&e),
                };
            }
        }
    }
    ours.retain(|e, (_, run)| {
        let keep = seen.contains(e);
        if !keep {
            audio.stop(*run);
        }
        keep
    });
}

/// Place the frame's sounds around the ear and send them.
fn flush(
    mut audio: ResMut<Audio>,
    mut out: NonSendMut<out::Out>,
    ears: Query<&GlobalTransform, With<Ear>>,
) {
    let ear = ears.iter().next().copied().unwrap_or_default();
    let audio = &mut *audio;
    for (clip, s) in audio.shots.drain(..) {
        audio.cmds.push(Cmd::Play {
            clip,
            at: s.place(&ear),
            delay: (s.delay.clamp(0.0, 60.0) * mixer::RATE as f32) as u32,
        });
    }
    for (slot, r) in audio.loops.iter_mut().enumerate() {
        let Some(r) = r else { continue };
        let at = r.sound.place(&ear);
        if r.sent != Some(at) {
            r.sent = Some(at);
            audio.cmds.push(Cmd::Move {
                slot: slot as u8,
                at,
            });
        }
    }
    if !audio.cmds.is_empty() {
        out.send(&mut audio.cmds);
        audio.cmds.clear();
    }
    audio.running = out.running();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ear() -> GlobalTransform {
        GlobalTransform::IDENTITY
    }

    #[test]
    fn a_sound_is_louder_in_the_ear_it_is_by() {
        let p = Sound::at(Vec3::new(5.0, 0.0, 0.0)).place(&ear());
        assert!(p.r > p.l * 3.0);
        let q = Sound::at(Vec3::new(-5.0, 0.0, 0.0)).place(&ear());
        assert!((q.l - p.r).abs() < 1e-5 && (q.r - p.l).abs() < 1e-5);
        let ahead = Sound::at(Vec3::new(0.0, 0.0, -5.0)).place(&ear());
        assert!((ahead.l - ahead.r).abs() < 1e-6);
    }

    #[test]
    fn it_fades_with_distance_to_nothing() {
        let loud = |d: f32| {
            let p = Sound::at(Vec3::new(0.0, 0.0, -d))
                .range(2.0, 40.0)
                .place(&ear());
            p.l + p.r
        };
        assert_eq!(loud(0.0), loud(2.0));
        assert!((loud(8.0) / loud(4.0) - 0.5).abs() < 1e-4);
        assert!(loud(39.0) > 0.0);
        assert_eq!(loud(40.0), 0.0);
    }

    #[test]
    fn a_bad_number_is_silence() {
        for s in [
            Sound::at(Vec3::NAN),
            Sound::default().pitch(f32::NAN),
            Sound::default().volume(f32::INFINITY),
        ] {
            assert_eq!(s.place(&ear()), Place::centre(0.0));
        }
    }

    #[test]
    fn an_old_loop_cannot_touch_the_one_in_its_slot() {
        let mut a = Audio::default();
        let clip = Handle::default();
        let first = a.start(&clip, Sound::default()).unwrap();
        a.stop(first);
        let all: Vec<_> = (0..LOOPS)
            .map(|_| a.start(&clip, Sound::default()).unwrap())
            .collect();
        assert_eq!(a.start(&clip, Sound::default()), None);
        let heir = all.iter().find(|l| l.slot == first.slot).unwrap();
        a.stop(first);
        assert!(a.find(*heir).is_some());
    }
}
