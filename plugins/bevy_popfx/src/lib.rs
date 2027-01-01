//! Explosions, sparks, smoke and splashes for Bevy, in one line.
//!
//! ```no_run
//! use bevy::prelude::*;
//! use bevy_popfx::{Pop, PopFx, PopFxPlugin};
//!
//! fn main() {
//!     App::new()
//!         .add_plugins((DefaultPlugins, PopFxPlugin::default()))
//!         .add_systems(Update, boom)
//!         .run();
//! }
//!
//! fn boom(mut fx: ResMut<PopFx>, keys: Res<ButtonInput<KeyCode>>) {
//!     if keys.just_pressed(KeyCode::Space) {
//!         fx.pop(Pop::Explosion, Vec3::ZERO);
//!     }
//! }
//! ```
//!
//! Every particle lives in one of two fixed pools, and each pool is one mesh:
//! two draw calls however much is going on, no compute shaders, so the same
//! effects run on WebGL2, WebGPU and the desktop. The sprites are drawn in
//! code when the app starts; there are no files to ship.
//!
//! The pool, the sprites and the recipes are the ones the game Gates draws
//! its own effects with.

pub mod atlas;
mod draw;
pub mod pool;
mod presets;
pub mod recipe;
pub mod v3;

use bevy::prelude::*;

pub use pool::Orient;
use pool::Pool;
pub use presets::{cell, Flash, Layer, Pop};
pub use recipe::Recipe;

/// Adds the [`PopFx`] resource and draws what it throws.
pub struct PopFxPlugin {
    /// Glowing particles alive at once (sparks, fire, magic).
    pub glow: u16,
    /// Lit ones alive at once (smoke, dust, water). These are sorted every
    /// frame, and big soft ones are what fills a slow GPU.
    pub soft: u16,
    /// Lights that may flare at once. 0 turns them off.
    pub lights: u8,
}

impl Default for PopFxPlugin {
    fn default() -> Self {
        Self {
            glow: 1024,
            soft: 512,
            lights: 4,
        }
    }
}

/// The set the plugin draws in, in `PostUpdate` after transforms.
#[derive(SystemSet, Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct PopFxSet;

impl Plugin for PopFxPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(PopFx::new(
            self.glow.max(1) as usize,
            self.soft.max(1) as usize,
            self.lights as usize,
        ))
        .add_systems(Startup, draw::setup)
        .add_systems(
            PostUpdate,
            (draw::flare, draw::draw)
                .chain()
                .in_set(PopFxSet)
                .after(TransformSystems::Propagate),
        );
    }
}

/// Put this on the camera the particles face. Without it they face the first
/// active [`Camera3d`].
#[derive(Component, Default, Clone, Copy, Debug)]
pub struct PopFxCamera;

/// How to throw an effect, for [`PopFx::throw`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Throw {
    pub at: Vec3,
    /// The way it flies: the normal of the surface that was hit, as a rule.
    pub dir: Vec3,
    /// Colours the tinted layers: dust, pickups, magic.
    pub tint: Color,
    /// 1 is life-size, in metres.
    pub scale: f32,
}

impl Throw {
    /// Upward, white, life-size.
    pub fn at(at: Vec3) -> Self {
        Self {
            at,
            dir: Vec3::Y,
            tint: Color::WHITE,
            scale: 1.0,
        }
    }

    pub fn toward(mut self, dir: Vec3) -> Self {
        self.dir = dir;
        self
    }

    pub fn tinted(mut self, tint: impl Into<Color>) -> Self {
        self.tint = tint.into();
        self
    }

    pub fn scaled(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Flare {
    pub at: Vec3,
    pub left: f32,
    pub def: Flash,
}

/// Throws effects. Take it as `ResMut<PopFx>` in any system.
#[derive(Resource)]
pub struct PopFx {
    pub(crate) glow: Pool,
    pub(crate) soft: Pool,
    pub(crate) flares: Vec<Option<Flare>>,
    /// Each layer's recipe as tuned, by `Layer as usize`.
    recipes: Vec<Recipe>,
    /// Multiplies every throw's scale: set it once if your world is not in
    /// metres.
    pub scale: f32,
}

impl PopFx {
    fn new(glow: usize, soft: usize, lights: usize) -> Self {
        Self {
            glow: Pool::new(glow, false),
            soft: Pool::new(soft, true),
            flares: vec![None; lights],
            recipes: Layer::ALL.iter().map(|l| l.recipe()).collect(),
            scale: 1.0,
        }
    }

    /// Throw `what` at `at`: upward, white, life-size.
    pub fn pop(&mut self, what: Pop, at: Vec3) {
        self.throw(what, Throw::at(at));
    }

    /// Throw `what`, with a direction, a tint and a scale.
    pub fn throw(&mut self, what: Pop, how: Throw) {
        for &(layer, n) in what.layers() {
            let r = self.recipes[layer as usize];
            self.emit(&r, layer.glows(), n as usize, how);
        }
        if let Some(def) = what.light() {
            self.flash(def, how);
        }
    }

    /// Throw `n` particles of a recipe of your own: `glows` for light
    /// (additive, unlit), otherwise matter (lit, blended).
    pub fn emit(&mut self, r: &Recipe, glows: bool, n: usize, how: Throw) {
        if !how.at.is_finite() || !how.dir.is_finite() {
            return;
        }
        let tint = how.tint.to_linear();
        let pool = if glows {
            &mut self.glow
        } else {
            &mut self.soft
        };
        recipe::emit(
            pool,
            r,
            n,
            how.at.into(),
            how.dir.into(),
            [tint.red, tint.green, tint.blue],
            (how.scale * self.scale).max(0.0),
        );
    }

    /// Flare a light: the free one, or the one closest to out.
    pub fn flash(&mut self, def: Flash, how: Throw) {
        let left = |f: &Option<Flare>| f.map_or(0.0, |f| f.left);
        let Some(slot) = self
            .flares
            .iter_mut()
            .min_by(|a, b| left(a).total_cmp(&left(b)))
        else {
            return;
        };
        let s = (how.scale * self.scale).max(0.0);
        let off = how.dir.normalize_or(Vec3::Y) * 0.5 * s;
        *slot = Some(Flare {
            at: how.at + off,
            left: def.secs,
            def: Flash {
                // Twice as far away needs four times the light.
                lumens: def.lumens * s * s,
                range: def.range * s,
                ..def
            },
        });
    }

    /// Retune layers while the game runs: `Sparks.speed=4,12;Smoke.grow=6`.
    /// The names are [`Layer`]'s and the keys [`Recipe`]'s fields. Changes
    /// nothing unless all of it is good.
    pub fn tune(&mut self, knobs: &str) -> Result<(), String> {
        let mut out = self.recipes.clone();
        for k in recipe::knobs(knobs) {
            let k = k?;
            let layer = Layer::named(k.layer).ok_or_else(|| {
                let names: Vec<_> = Layer::ALL.iter().map(|l| l.name()).collect();
                format!("no layer `{}` (layers: {})", k.layer, names.join(", "))
            })?;
            out[layer as usize].set(k.key, k.val)?;
        }
        self.recipes = out;
        Ok(())
    }

    /// A layer's recipe as it is thrown now.
    pub fn recipe(&self, layer: Layer) -> Recipe {
        self.recipes[layer as usize]
    }

    /// Particles alive now.
    pub fn live(&self) -> usize {
        self.glow.live() + self.soft.live()
    }

    /// Forget everything in the air: a new level, a restart.
    pub fn clear(&mut self) {
        self.glow.clear();
        self.soft.clear();
        self.flares.fill(None);
    }

    /// Move everything in the air, for a game that shifts its origin.
    pub fn shift(&mut self, by: Vec3) {
        self.glow.shift(by.into());
        self.soft.shift(by.into());
        for f in self.flares.iter_mut().flatten() {
            f.at += by;
        }
    }
}
