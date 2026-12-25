//! A lit grenade on the ground (`sim_core::ranged::lob`): a loose stack like
//! any other, drawn by `structures::sync_loot`, and here the two things that
//! say to run from it — its fuse hissing where it lies and spitting sparks.
//! The flight is `tracer`'s and the blast `impact`'s.

use bevy::prelude::*;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};

use super::Net;
use crate::sound::{mixer::Request, Cue};

/// Seconds between one spit of sparks and the next.
const SPIT_S: f32 = 0.07;
/// Where the fuse is, metres over the stack's rest point.
const FUSE_UP_M: f32 = 0.09;
/// The glow it throws on the ground round it, renewed with every spit.
const FUSE_GLOW: super::fx::FlashDef = super::fx::FlashDef {
    lumens: 900.0,
    range: 2.5,
    life: 0.09,
    color: [1.0, 0.62, 0.28],
};

/// Hiss once for each grenade that comes down lit, and spark at every one
/// still burning.
pub fn burn(
    net: NonSend<Net>,
    time: Res<Time>,
    mut next: Local<f32>,
    mut heard: Local<Vec<u32>>,
    mut sound: Option<ResMut<super::audio::Sound>>,
    mut fx: Option<ResMut<super::fx::Fx>>,
) {
    *next -= time.delta_secs();
    let spit = *next <= 0.0;
    if spit {
        *next = SPIT_S;
    }
    let core = &net.session.core;
    if !heard.is_empty() {
        heard.retain(|id| core.lit_grenades().any(|g| g.id == *id));
    }
    for g in core.lit_grenades() {
        let at = Vec3::new(
            g.qx as f32 * POS_XZ_Q,
            g.qy as f32 * POS_Y_Q + FUSE_UP_M,
            g.qz as f32 * POS_XZ_Q,
        );
        if !heard.contains(&g.id) {
            heard.push(g.id);
            if let Some(sound) = sound.as_deref_mut() {
                sound.play(Request::at(Cue::Fuse, at.to_array()));
            }
        }
        if let (true, Some(fx)) = (spit, fx.as_deref_mut()) {
            super::fx::table::emit(
                &mut fx.glow,
                super::fx::table::Layer::Sparks,
                2,
                at,
                Vec3::Y,
                super::impact::Matter::Metal,
            );
            fx.flash(at, FUSE_GLOW);
        }
    }
}
