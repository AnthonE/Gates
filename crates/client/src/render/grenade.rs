//! A lit grenade on the ground (`sim_core::ranged::lob`): a loose stack like
//! any other, drawn by `structures::sync_loot`, and here the two things that
//! say to run from it: its fuse hissing, from the hand on, and spitting sparks.
//! The flight is `tracer`'s and the blast `impact`'s.

use bevy::prelude::*;
use sim_core::movement::{POS_XZ_Q, POS_Y_Q};

use super::Net;
use crate::sound::{hiss::Hisses, mixer::Request, Cue};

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

/// Hiss at every grenade whose fuse is burning, in the air or down, and
/// spark at every one that is down.
#[allow(clippy::too_many_arguments)]
pub fn burn(
    net: NonSend<Net>,
    time: Res<Time>,
    mut next: Local<f32>,
    mut hisses: Local<Hisses>,
    mut lit: Local<Vec<(u32, [f32; 3])>>,
    eye: Res<super::Eye>,
    flying: Res<super::tracer::Tracers>,
    mut sound: Option<ResMut<super::audio::Sound>>,
    mut fx: Option<ResMut<super::fx::Fx>>,
) {
    *next -= time.delta_secs();
    let spit = *next <= 0.0;
    if spit {
        *next = SPIT_S;
    }
    let core = &net.session.core;
    lit.clear();
    for g in core.lit_grenades() {
        let at = Vec3::new(
            g.qx as f32 * POS_XZ_Q,
            g.qy as f32 * POS_Y_Q + FUSE_UP_M,
            g.qz as f32 * POS_XZ_Q,
        );
        lit.push((g.id, at.to_array()));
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
    // A flight has no stack id yet: the top of the range is its slot's.
    let slots = flying.lobbed();
    lit.extend(slots.map(|(slot, at)| (u32::MAX - slot as u32, at.to_array())));
    hisses.tick(time.delta_secs(), eye.pos.into(), &mut lit, |at| {
        if let Some(sound) = sound.as_deref_mut() {
            sound.play(Request::at(Cue::Sizzle, at));
        }
    });
}
