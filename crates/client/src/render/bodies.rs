//! Other players.
//!
//! The local body is not drawn — the camera is inside it (first person, eye
//! at 1.6 m). Everyone else comes from the INTERPOLATOR at the render tick,
//! which is smooth and late rather than jittery and early: the predictor is
//! the local body's alone, and using it for a remote would be predicting
//! someone else's input.
//!
//! **No per-frame allocation, and no per-frame scan** — the entity map carries
//! a generation stamp, exactly as `structures::stream` does and for the same
//! reason. The first cut collected `interp.ids()` into a `Vec` every frame and
//! then asked `ids.contains(id)` inside `retain`, which is two costs on the
//! client's hot path: one heap allocation per frame, and a linear scan per
//! live body, so retiring N remotes was O(N²). `CLAUDE.md`'s client trap says
//! a client-side hitch feels identical to a server blip to the player, so the
//! client is held to the sim thread's discipline even though it is not the
//! sim. Mark what the interpolator still holds, then `retain` the marked.

use bevy::platform::collections::HashMap;
use bevy::prelude::*;

use super::anim::{BodyAnim, Reshade, Rig};
use super::viewmodel::Models;
use super::viewmodel::VIEWMODEL_PALM;
use super::Net;
use crate::ui::hold::{held_model_of, lit_model_of, HELD_MODELS};
use sim_core::mob;

/// Where the shipped `BODY_PALM` used to put a remote's item, in that body's
/// own frame — **retired 2026-08-31, and kept only so the gate can prove it
/// was wrong.**
///
/// ## What it claimed, and what the rig actually does
///
/// Its doc read: *"the rig stands on its own origin facing +Z with +Y up, so
/// right is +X: 22 cm out, 1.25 m up and 18 cm forward is a hand carrying
/// something in front of the chest on a 1.8 m figure."* Two of those three
/// numbers are wrong and the first one is wrong in the way that matters.
/// Measured off `assets/models/stumpy.glb` under `Idle_Loop`, this rig's
/// **`RightHand` sits at (−0.227, 0.774, −0.042)** — so
///
///   · **x is on the far side.** Right is **−X** on this skeleton, which
///     `viewmodel.rs` had already measured and written down (*"its shoulder
///     is on +X, its hand on −X… on this rig right = −X, proven by the T-pose
///     and by which hand `Punch_Cross` throws"*). `BODY_PALM`'s +0.22 is the
///     LEFT shoulder. Every remote in the game carried its axe in the wrong
///     hand, and the value was derived from a convention rather than from the
///     file — the exact failure `anim::pose_spine`'s axis paid for once
///     already, in the same skeleton, six weeks earlier.
///   · **y is 48 cm high** and z 22 cm forward.
///
/// Total error **0.690 m** on a 1.8 m figure. The old doc excused it as
/// *"reads correctly at the distance this exists for and reads as floating up
/// close"*; it does not read correctly at any distance, because it is on the
/// wrong shoulder.
///
/// `crates/client/tests/remote_hand.rs` asserts the retraction against the
/// shipped file, so this cannot quietly come back as a fixed offset again.
pub const RETIRED_BODY_PALM: Vec3 = Vec3::new(0.22, 1.25, 0.18);

/// Wire yaw is `0..65536` over a full turn (`interp::RemoteState`), and this
/// is the one place it becomes radians. The sim's convention is yaw 0 facing
/// +Z increasing toward +X — the same one `rig::follow_eye` builds the local
/// camera's direction from, and the two must agree or a remote faces one way
/// while its aim cone points another.
fn wire_yaw_to_radians(q: f32) -> f32 {
    q * (std::f32::consts::TAU / 65536.0)
}

/// Wire pitch is a `u8` with **128 level and 255 straight up** — the exact
/// inverse of `look::pitch_u8`, which is the one place the local client
/// encodes it. Positive is up.
///
/// **Quantize both sides or it drifts** (`CLAUDE.md` traps). The wire carries
/// 255 steps over π, so a head can only point at one of 255 angles and this
/// says so rather than pretending to a precision the packet does not have —
/// which is also why the value is interpolated as a float before it gets
/// here (`interp::RemoteState::pitch`) and not rounded again.
fn wire_pitch_to_radians(p: f32) -> f32 {
    (p / 255.0 - 0.5) * std::f32::consts::PI
}

/// One networked body, keyed by the entity id the wire uses.
#[derive(Component)]
pub struct Body(pub u32);

/// The item in a remote body's hand — one child entity per body, spawned
/// empty and hidden, and given geometry the first time that body holds
/// something with a model.
///
/// **One entity that outlives every swap**, `viewmodel::HandLight`'s shape
/// exactly: a body that changes hotbar slots swaps two handles and a
/// transform, and never spawns or despawns anything. The alternative —
/// spawn on pick-up, despawn on empty — puts a command queue round trip
/// between a player raising a weapon and the weapon appearing, on the one
/// event this whole record exists to disclose.
#[derive(Component)]
pub struct HeldOnBody;

/// The light that item casts when the sim says it is burning.
///
/// A sibling of [`HeldOnBody`] rather than a child of it, because the
/// item's transform carries `def.scale` and a light parented under it
/// would have its offset scaled by the model's in-hand cheat — the
/// deployables are down at 0.2, so a flame 4 cm above a box's crown would
/// sit 8 mm above it. Both hang off the body root and neither reads the
/// other.
#[derive(Component)]
pub struct BodyFlame;

/// One drawn remote, with the frame it was last seen on.
struct Live {
    entity: Entity,
    seen: u64,
    /// The two hand entities, kept rather than looked up: this system
    /// already owns the map from wire id to `Entity` and a `Children`
    /// walk per body per frame would be a scan on the client's hot path
    /// for a value that never moves.
    hand: Entity,
    flame: Entity,
    /// The `RightHand` bone, once [`bind_hands`] has found it in this body's
    /// spawned scene. `None` until then — and while it is `None` the hand
    /// draws NOTHING, which is deliberate: the grip is expressed in the
    /// bone's frame, so applying it to an unbound item would hang the axe
    /// wherever the body's root happens to be, at a hundred times its size.
    /// An empty hand for a frame is the pre-v56 picture; a hundredfold
    /// hatchet at the feet is not.
    bone: Option<Entity>,
    /// The `LeftHand` bone (guns v1): where a shouldered long gun's
    /// handguard is held, found in the same walk as [`Live::bone`].
    off_bone: Option<Entity>,
    /// Where a shouldered long gun's muzzle was last drawn, world space,
    /// for the shot's flash (`fx::gun`). `None` for anything else.
    muzzle: Option<Vec3>,
    /// The way that gun's barrel points, beside [`Live::muzzle`].
    barrel: Option<Vec3>,
    /// The held gun's attachments, and its light key down (wire v144):
    /// a laser's dot and a flashlight's beam (`mods::remote`).
    mods: u8,
    beam: bool,
    /// Which `HELD_MODELS` row the hand and the flame are currently
    /// showing, `sleeping`'s reason exactly — written on a TRANSITION.
    /// Assigning `Mesh3d` unconditionally marks it changed 60 times a
    /// second for every remote, and a `PointLight` written every frame is
    /// re-extracted into the render world every frame.
    held: Option<usize>,
    /// The skin the held model is drawn in (skins v0), 0 for its own look;
    /// `u16::MAX` while a tinted copy waits on its base material.
    held_skin: u16,
    lit: Option<usize>,
}

/// The item's transform in the **`RightHand` bone's** own frame, for one
/// held row.
///
/// ## The same grip the first-person hand uses, and nothing else
///
/// `viewmodel::grip(row)` is the item's pose relative to the fist — derived off
/// the shipped rig, and a property of the hand rather than of the camera, so
/// there is exactly one of it and both hands compose it. What used to be here
/// was a second, independent answer to the same question ([`RETIRED_BODY_PALM`])
/// and it was wrong by **0.690 m**, on the **wrong side of the body**, for as
/// long as remote hands have existed. That is the hand-kept-mirror failure
/// `CLAUDE.md` keeps a trap for, in its most expensive shape: not a number
/// that drifted, but a second derivation of a fact the tree had already
/// measured once.
///
/// `VIEWMODEL_PALM` comes with it, and for the same reason: it is the
/// wrist-to-palm correction of a *hand bone*, so it means the same
/// centimetres on both bodies.
///
/// **`scale` is still divided out**, and it has to be here rather than at the
/// call site: the bone hangs under a root carrying
/// `Transform::with_scale(rig.scale)` as well as the glTF's own centimetres,
/// and `viewmodel::grip` cancels only the second. The ratio is
/// `ANIM_BODY_H_M / ANIM_RIG_H_M` (1.7 / 1.8), so without the division
/// every held item on a remote body would draw 6% small.
pub fn hand_pose(row: usize, scale: f32) -> Transform {
    grip(Some(row), scale) * super::viewmodel::pose(&HELD_MODELS[row], VIEWMODEL_PALM)
}

/// The flame's transform in the same frame: on the crown of the row's model
/// (`viewmodel::flame_at`, the first-person flame's point exactly), or at
/// the fist for an unlit hand.
///
/// Its own function rather than a branch inside [`hand_pose`] because the two
/// are written on different transitions (`Live::held` and `Live::lit`), which
/// is the whole reason there are two entities.
pub fn flame_pose(row: Option<usize>, scale: f32) -> Transform {
    let at = row.map_or(Vec3::ZERO, |r| super::viewmodel::flame_at(&HELD_MODELS[r]));
    grip(row, scale) * Transform::from_translation(at)
}

/// [`viewmodel::grip`](super::viewmodel::grip) with the body root's own scale
/// divided out — see [`hand_pose`].
fn grip(row: Option<usize>, scale: f32) -> Transform {
    let mut g = super::viewmodel::grip(row.map(|r| &HELD_MODELS[r]));
    g.translation /= scale;
    g.scale /= scale;
    g
}

/// Draw the body a spectator watches. Off for a live watcher, whose eye is
/// that body's; on for a film of a spectator's tape (`record --spectate`),
/// whose camera rides behind it (`render::film`).
#[derive(Resource, Default)]
pub struct DrawWatched(pub bool);

#[derive(Resource, Default)]
pub struct Bodies {
    live: HashMap<u32, Live>,
    /// Bumped once per frame; a body still in the interpolator is stamped
    /// with it, and `retain` drops whatever the stamp missed.
    gen: u64,
}

impl Bodies {
    /// Where this body's shouldered long gun's muzzle was drawn last frame,
    /// if it shoulders one (`aim_long_guns`).
    pub fn muzzle(&self, id: u32) -> Option<Vec3> {
        self.live.get(&id)?.muzzle
    }

    /// Every shouldered gun with its light key down: the body, its muzzle,
    /// the way its barrel points, and its attachments.
    pub fn beams(&self) -> impl Iterator<Item = (u32, Vec3, Vec3, u8)> + '_ {
        self.live.iter().filter_map(|(&id, l)| {
            let (at, dir) = l.muzzle.zip(l.barrel)?;
            l.beam.then_some((id, at, dir, l.mods))
        })
    }
}

/// Eight parameters, which clippy counts — `viewmodel::dress_arms` carries
/// the same allow and the same argument. A `SystemParam` struct would exist
/// only to satisfy the count: `models` is the eighth and it is the held
/// item's geometry, which is as distinct from the rig's scene as `feed` is
/// from `time`. Bundling two of them would hide which of the eight a future
/// reader has to think about.
#[allow(clippy::too_many_arguments)]
pub fn stream(
    mut commands: Commands,
    mut store: ResMut<Bodies>,
    mut q: Query<(&Body, &mut Transform, &mut BodyAnim)>,
    time: Res<Time>,
    rig: Res<Rig>,
    models: Res<Models>,
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    mut skin_mats: ResMut<super::viewmodel::SkinMats>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    draw_watched: Res<DrawWatched>,
    sea: Option<Res<super::water::Sea>>,
    crown: Option<Res<super::crown::Crown>>,
) {
    // Nothing is drawn until the rig has loaded. A body spawned before it
    // would get no scene and no player, and the bind below only ever runs on
    // `Added<AnimationPlayer>` — so it would stay an invisible entity forever
    // rather than catching up.
    if !rig.ready() {
        return;
    }
    let scene = rig.scene.clone().expect("rig.ready() checked above");
    let core = &net.session.core;
    let at = core.render_tick();
    let mut rs = client_core::interp::RemoteState::default();

    store.gen = store.gen.wrapping_add(1);
    let gen = store.gen;

    for id in core.interp.ids() {
        if id == core.player_id && !(core.spectating() && draw_watched.0) {
            continue;
        }
        // **Animals are on this lane too, and they are not people.** An
        // animal is the same class-D record a player is (`protocol` v29);
        // the only thing separating them is the high bit of the id, and
        // this loop's `!= player_id` was the whole filter until there was
        // something else on the wire. Without it every pig also grew a
        // humanoid rig standing in it — caught in a capture, invisible to
        // every gate, because a mannequin at a pig's coordinates is a
        // perfectly well-formed remote body. `mobs::stream` takes the half
        // this skips, and the two conditions are exact complements.
        if mob::slot_of_id(id).is_some() {
            continue;
        }
        // **Stamp on PRESENCE, not on a successful sample**, and the two are
        // not the same frame. The retired `ids.contains(id)` test asked only
        // whether the interpolator still held the body; `sample` additionally
        // needs two snapshots bracketing the render tick, which it briefly
        // does not have when a remote first enters AOI or when a packet is
        // late. Stamping on the sample would despawn and respawn the body
        // across that gap — a flicker this refactor would have introduced
        // while looking like a pure optimisation.
        let known = store.live.get_mut(&id).map(|live| {
            live.seen = gen;
            live.entity
        });
        if !core.interp.sample(id, at, &mut rs) {
            continue;
        }
        // A dead body is drawn as its corpse, the `BAG_KIND_BODY` bag the
        // death laid down (`structures::stream`), which falls, is butchered
        // and goes; the player's own record would be a second body on it.
        // A body the crown took goes up with it, and out of sight.
        let taken = crown.as_ref().and_then(|c| c.lift(id));
        rs.airborne |= taken.is_some();
        if rs.dead || taken == Some(f32::INFINITY) {
            if let Some(live) = store.live.remove(&id) {
                commands.entity(live.entity).despawn();
            }
            continue;
        }
        // **The rig's origin is its FEET, and the capsule's was its middle.**
        // The old draw added 0.9 m to the wire's y to centre a pill; a glTF
        // humanoid stands on its own origin, so adding it again floats every
        // player a metre off the ground. The wire's y IS the feet — no offset.
        //
        // A floater is drawn lifted (`swim_lift`) and riding the drawn swell,
        // capped (`water::Sea::swimmer_ride`); the gait reads the feet, so the
        // swim clips still see the depth the sim swims at.
        // On a bed rather than afloat, never drawn below its own feet: and no
        // gate on `airborne`, so touching the bottom does not pop the body.
        let feet = Vec3::new(rs.x, rs.y, rs.z);
        let lift = swim_lift(rs.y);
        let ride = sea
            .as_deref()
            .map_or(0.0, |sea| sea.swimmer_ride(rs.x, rs.y, rs.z));
        let ride = if rs.airborne { ride } else { ride.max(-lift) };
        let pos = feet + Vec3::Y * (lift + ride + taken.unwrap_or(0.0));
        // The wire has carried yaw since the first snapshot and nothing ever
        // read it: bodies faced +Z no matter where they were looking or
        // walking. A capsule hid that; a figure with a face cannot.
        let facing = Quat::from_rotation_y(wire_yaw_to_radians(rs.yaw));
        // A sleeper lies on its back; a corpse or a downed body is laid down
        // by `Death01` instead.
        let asleep = rs.sleeping && !rs.dead && !rs.wounded;
        // A sitter faces its seat (v130), whichever way its owner looks.
        let seat_yaw = rs
            .seated
            .then(|| super::casino::seat_yaw(&core.haven().town, rs.x, rs.z))
            .flatten();
        let (root, turn) = match seat_yaw {
            Some(yaw) => super::anim::sit_pose(pos, yaw),
            None => super::anim::root_pose(pos, facing, asleep),
        };
        let climbing = rs.airborne && taken.is_none() && super::anim::at_ladder(core, feet);
        match known {
            Some(entity) => {
                if let Ok((_, mut t, mut anim)) = q.get_mut(entity) {
                    // Compared before written, and the guard is not a micro-
                    // optimisation: a `Transform` written through `DerefMut`
                    // is MARKED CHANGED whether or not the value moved, and a
                    // changed root re-propagates its whole skeleton — 55 nodes
                    // for this rig. A camp of sleepers, a corpse, or anyone
                    // standing still costs that every frame for a value that
                    // is bit-identical to the one already there.
                    if t.translation != root {
                        t.translation = root;
                    }
                    if t.rotation != turn {
                        t.rotation = turn;
                    }
                    // The clip choice, off state the sim already sent.
                    // `dead` is the v48 bit: a corpse keeps its slot until
                    // its owner leaves the death screen, so without it a
                    // killed player is drawn standing at idle.
                    anim.airborne = rs.airborne;
                    anim.climbing = climbing;
                    anim.crouched = rs.crouched;
                    anim.seated = seat_yaw.is_some();
                    anim.facing = seat_yaw.unwrap_or(wire_yaw_to_radians(rs.yaw));
                    anim.hold = shoulders(&core.catalog, &rs);
                    anim.observe(feet, time.delta_secs(), rs.sleeping, rs.dead, rs.wounded);
                    anim.pitch = wire_pitch_to_radians(rs.pitch);
                    // **The one thing the sim sends that state cannot
                    // imply.** Everything else here is derived — the gait
                    // comes out of two positions — but a swing is an input
                    // fact, and a client never receives another player's
                    // input frame. So it arrives as its own broadcast
                    // (`EV_SWING`, wire v47) and is applied AFTER `observe`,
                    // which resets nothing but the gait and would otherwise
                    // eat a swing heard on the same frame the body started
                    // moving.
                    if feed.swings().contains(&id) {
                        anim.swing();
                    }
                    // A shot is the same kind of fact on its own broadcast
                    // (`EV_SHOT`): an arrow or a round left this body's hands.
                    // A shouldered long gun keeps its hold: the pistol's
                    // one-shot would drop it to one hand for every round.
                    if !anim.hold && feed.shots().iter().any(|sh| sh.0 == id) {
                        anim.shoot();
                    }
                    // **And the blow you just landed on them** — the other
                    // fact no amount of interpolated state can imply.
                    // Attacker-only, because `EV_HIT` is unicast to the
                    // attacker: `Clip::Flinch`'s doc comment and the
                    // `DECISIONS.md` row carry the asymmetry in full.
                    // After the swing, so a body hit on the same frame it
                    // swung flinches — `BodyAnim::flinch` is the newest of
                    // the two transients here and clears the other.
                    if feed.hit_victims().contains(&id) {
                        anim.flinch();
                    }
                }
                // **The hand, and it is the one thing on this record a
                // client cannot work out for itself.** Everything else
                // above is either interpolated position or a bit; this is
                // an id the wire started carrying at v56 precisely because
                // the holder's inventory and the holder's latch are not
                // ours to read.
                update_hand(
                    &mut commands,
                    &mut store,
                    id,
                    (&models, &mut skin_mats, &mut materials),
                    rig.scale,
                    &rs,
                    core,
                );
            }
            None => {
                let mut anim = BodyAnim {
                    airborne: rs.airborne,
                    climbing,
                    crouched: rs.crouched,
                    seated: seat_yaw.is_some(),
                    facing: seat_yaw.unwrap_or(wire_yaw_to_radians(rs.yaw)),
                    hold: shoulders(&core.catalog, &rs),
                    ..BodyAnim::default()
                };
                anim.observe(feet, 0.0, rs.sleeping, rs.dead, rs.wounded);
                anim.pitch = wire_pitch_to_radians(rs.pitch);
                // A body that enters AOI on the same frame it swings still
                // gets its arc; without this the first swing of every
                // newly-visible raider is the one nobody sees.
                if feed.swings().contains(&id) {
                    anim.swing();
                }
                if !anim.hold && feed.shots().iter().any(|sh| sh.0 == id) {
                    anim.shoot();
                }
                // Same for the blow: a body that enters AOI on the frame
                // your arrow reaches it still flinches.
                if feed.hit_victims().contains(&id) {
                    anim.flinch();
                }
                let entity = commands
                    .spawn((
                        super::WorldEntity,
                        Body(id),
                        anim,
                        // The step odometer, fresh: a body that re-enters
                        // AOI must not measure the gap as ground covered
                        // (`audio::RemoteSteps` — the producer reads the
                        // transform this system writes).
                        super::audio::RemoteSteps::default(),
                        // What it held and how long it has been in the air,
                        // for the draw and the landing it makes heard.
                        super::audio::RemoteHands::default(),
                        // How closed the right hand is (`fingers::pose`),
                        // written on the held row's transitions below.
                        super::fingers::Grip::default(),
                        // Painted as soon as the scene's meshes exist; until
                        // then the body wears the library's own preview
                        // colours, which is one or two frames.
                        Reshade::body(),
                        SceneRoot(scene.clone()),
                        Transform::from_translation(root)
                            .with_rotation(turn)
                            .with_scale(Vec3::splat(rig.scale)),
                    ))
                    .id();
                // Both hand entities exist from the body's first frame,
                // dark and empty — see `HeldOnBody`. Children of the root,
                // so they inherit its position, its facing and its
                // despawn, and `hand_pose` divides out its scale.
                let mut hand = Entity::PLACEHOLDER;
                let mut flame = Entity::PLACEHOLDER;
                commands.entity(entity).with_children(|b| {
                    hand = b
                        .spawn((
                            HeldOnBody,
                            super::worn::KeepLook,
                            Mesh3d::default(),
                            MeshMaterial3d::<StandardMaterial>::default(),
                            Transform::default(),
                            Visibility::Hidden,
                        ))
                        .id();
                    flame = b
                        .spawn((
                            BodyFlame,
                            PointLight {
                                color: super::structures::FIRE_COLOR,
                                intensity: 0.0,
                                range: 0.0,
                                // Off for `HandLight`'s reason and one
                                // more: there can be a torch per remote
                                // in the interest set, so this is the
                                // light most likely to arrive in bulk.
                                shadows_enabled: false,
                                ..default()
                            },
                            // The flame itself, while the light is lit:
                            // `fx::world::fires` draws any lit emitter
                            // carrying this, the nearest few, a torch's at
                            // a torch's size.
                            super::fx::world::FireFx {
                                flames: true,
                                // Out of the head, under the light.
                                flame_dy: -crate::ui::hold::FLAME_LIFT_M,
                                smoke_dy: 0.15,
                                scale: super::fx::world::TORCH_FIRE_SCALE,
                                tongues: super::fx::world::Tongues::Torch,
                            },
                            Transform::IDENTITY,
                        ))
                        .id();
                });
                store.live.insert(
                    id,
                    Live {
                        entity,
                        seen: gen,
                        hand,
                        flame,
                        // Deliberately not resolved here. The body is
                        // spawned this frame and its children are queued
                        // commands; `update_hand` runs on the NEXT frame
                        // against a `None` it can honestly compare
                        // against, which is one frame of empty hand and
                        // no ordering assumption about a command queue.
                        held: None,
                        held_skin: 0,
                        lit: None,
                        bone: None,
                        off_bone: None,
                        muzzle: None,
                        barrel: None,
                        mods: 0,
                        beam: false,
                    },
                );
            }
        }
    }

    // Anyone the interpolator has dropped has left AOI or the world.
    store.live.retain(|_, live| {
        if live.seen == gen {
            return true;
        }
        commands.entity(live.entity).despawn();
        false
    });
}

/// Hang each body's held item and its flame off that body's own hand bone.
///
/// ## Why this is a system and not two lines in `stream`
///
/// A body's skeleton does not exist on the frame the body is spawned —
/// `SceneRoot` fills in asynchronously — so there is nothing to parent to
/// until the scene lands. `anim::bind` and `anim::bind_spine` solve the same
/// problem the same way and this is their third instance: run on
/// `Added<AnimationPlayer>`, which is the one moment a body's entities exist
/// and nothing has posed them.
///
/// **The walk is DOWN from the body, not a global name scan** (`bind_spine`
/// walks down too): a scan of every named entity in the world is O(all
/// bones) per body; a descendant walk is O(this body's bones) and cannot find
/// somebody else's hand by construction rather than by a second test. Bounded at 512 for `viewmodel::dress_arms`'s reason
/// — wall 4's habit applied to a traversal.
///
/// **The two entities keep being spawned under the body root** and are moved
/// here, rather than being spawned under the bone once it exists. That is not
/// laziness: they have to exist from the body's first frame (`HeldOnBody`'s
/// doc — a command-queue round trip between raising a weapon and the weapon
/// appearing is the one event the record exists to disclose), and a re-parent
/// is one command where a deferred spawn is a second lifetime to keep in step
/// with `Live`.
/// Eight parameters, which clippy counts — `stream` above carries the same
/// allow and the same argument. A `SystemParam` struct would exist only to
/// satisfy the count: the walk needs a parent map, a child map and a name
/// lookup, and those are three distinct questions about the scene graph
/// rather than one bundle.
#[allow(clippy::too_many_arguments)]
pub fn bind_hands(
    mut commands: Commands,
    mut store: ResMut<Bodies>,
    // Said once, and it is not decoration — see the `info!` at the bottom.
    mut announced: Local<bool>,
    added: Query<Entity, Added<AnimationPlayer>>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    names: Query<&Name>,
    ids: Query<&Body>,
) {
    for player in &added {
        // Up to the body root — `bind_spine`'s climb, same bound.
        let mut at = player;
        let mut body = None;
        for _ in 0..16 {
            if ids.get(at).is_ok() {
                body = Some(at);
                break;
            }
            match parents.get(at) {
                Ok(p) => at = p.0,
                Err(_) => break,
            }
        }
        let Some(body) = body else { continue };
        let Ok(&Body(id)) = ids.get(body) else {
            continue;
        };

        let mut stack = vec![body];
        let mut seen = 0usize;
        let mut bone = None;
        let mut off_bone = None;
        while let Some(e) = stack.pop() {
            seen += 1;
            if seen > 512 {
                break;
            }
            match names.get(e).map(|n| n.as_str()) {
                Ok(super::anim::HAND_BONE) => bone = Some(e),
                Ok(super::anim::OFF_HAND_BONE) => off_bone = Some(e),
                _ => {}
            }
            if bone.is_some() && off_bone.is_some() {
                break;
            }
            if let Ok(kids) = children.get(e) {
                stack.extend(kids.iter());
            }
        }
        let Some(bone) = bone else {
            // Loud, like `bind_spine`'s: the consequence is a whole feature
            // being invisible with every gate green, and the cause is one
            // renamed bone in a re-imported file.
            error!(
                "bodies: no bone named {:?} under a body — every remote hand \
                 will stay empty. `tests/rig_asset.rs` resolves this name \
                 against the shipped file and should have gone red first",
                super::anim::HAND_BONE
            );
            continue;
        };
        let Some(live) = store.live.get_mut(&id) else {
            continue;
        };
        commands.entity(live.hand).insert(ChildOf(bone));
        commands.entity(live.flame).insert(ChildOf(bone));
        live.bone = Some(bone);
        live.off_bone = off_bone;
        // Forget what the hand was showing, so the next frame's
        // `update_hand` writes both transforms against the bone's frame.
        // Without it the transition test is already satisfied and the item
        // keeps whatever pose it was given while unbound. Today that is
        // nothing at all — an unbound hand draws nothing ([`Live::bone`]) —
        // so the reset is what makes the correctness a property of this
        // function rather than of that one's early-out.
        live.held = None;
        live.lit = None;
        if !*announced {
            *announced = true;
            // **The false→true edge, once, and `dress_arms`' precedent is
            // why.** An empty remote hand has two causes that look identical
            // from outside — the bone was never bound, or the body is
            // genuinely holding something with no model — and on 2026-08-31
            // the first frame this repo ever took with two players in it
            // showed two empty-handed silhouettes with no way to tell which.
            // (It was the second: the scene rig's kit is wood, a box and a
            // lock, and none of the three has a `HELD_MODELS` row.
            // `ci/scene.sh --kit` exists now for the same reason this line
            // does.) A diagnostic that turns a guess into a fact earns its
            // frame; `arms_report` is the same call one hand over.
            info!(
                "bodies: hands bound to {:?} — a remote drawing nothing is \
                 holding nothing, not unbound",
                super::anim::HAND_BONE
            );
        }
    }
}

/// How much of the hands' miss from the aim the chest turn takes back each
/// frame. A loop rather than a measured constant, because the miss is the
/// hold clip's arms over whatever gait the hips are in, and that moves
/// with the gait (45° standing, up to 68° on a jog).
const HOLD_GAIN: f32 = 0.3;

/// The chest turn's bounds, radians `(about up, about right)`.
const HOLD_MAX: Vec2 = Vec2::new(1.3, 0.9);

/// Lay a remote's shouldered long gun along its hands, and its hands along
/// its aim (guns v1).
///
/// The hold clip (`anim::RIFLE_HOLD_CLIP`) has the stock in the right hand
/// and the handguard in the left, but on its own the gun hangs off the right
/// hand at the one-handed grip every held item shares and the left hand
/// holds air. So, after the transforms are propagated:
///
/// - **the barrel** lies along the line from the right wrist to the left,
///   its grip point kept in the right palm. Written to the item's `GlobalTransform`
///   directly — this frame's draw, nothing anyone else reads as a decision;
///   the next propagation starts again from the hand's own grip.
/// - **the chest** turns (`SpineBones::hold`) until that line meets the aim:
///   the clip carries the gun across the body and the gait owns the hips, so
///   without it every remote would point its gun 45° off where it shoots.
///   The miss is measured here and taken back over the next frames.
/// - **the muzzle** is kept, so the shot's flash leaves the barrel.
pub fn aim_long_guns(
    mut store: ResMut<Bodies>,
    rig: Res<Rig>,
    mut bodies: Query<(&BodyAnim, &mut super::anim::SpineBones)>,
    bones: Query<&GlobalTransform, Without<HeldOnBody>>,
    mut items: Query<&mut GlobalTransform, With<HeldOnBody>>,
) {
    for live in store.live.values_mut() {
        live.muzzle = None;
        live.barrel = None;
        let Ok((anim, mut spine)) = bodies.get_mut(live.entity) else {
            continue;
        };
        let row = live.held.filter(|&r| HELD_MODELS[r].long_gun());
        let hands = live
            .bone
            .zip(live.off_bone)
            .and_then(|(r, l)| Some((bones.get(r).ok()?, bones.get(l).ok()?)));
        let (Some(row), Some((right, left)), true) = (row, hands, anim.shouldering()) else {
            // Let go: the chest comes back round at the same pace.
            spine.hold *= 1.0 - HOLD_GAIN;
            continue;
        };
        let line = (left.translation() - right.translation()).normalize_or_zero();
        if line == Vec3::ZERO {
            continue;
        }
        // The miss, in the body's own frame: yaw 0 faces +Z, positive up.
        let d = Quat::from_rotation_y(-anim.facing) * line;
        let aim = anim.pitch.clamp(
            -super::anim::ANIM_LOOK_PITCH_MAX,
            super::anim::ANIM_LOOK_PITCH_MAX,
        );
        let miss = Vec2::new(d.x.atan2(d.z), d.y.clamp(-1.0, 1.0).asin() - aim);
        spine.hold = (spine.hold - miss * HOLD_GAIN).clamp(-HOLD_MAX, HOLD_MAX);

        let Ok(mut gt) = items.get_mut(live.hand) else {
            continue;
        };
        let def = &HELD_MODELS[row];
        let palm = right
            .mul_transform(grip(Some(row), rig.scale))
            .transform_point(VIEWMODEL_PALM);
        let (scale, _, _) = right
            .mul_transform(hand_pose(row, rig.scale))
            .to_scale_rotation_translation();
        // The model stands barrel-up, top to +Z (`ui::hold`'s gun rows).
        let top = (Vec3::Y - line * line.y).normalize_or(Vec3::Z);
        let turn = Quat::from_mat3(&Mat3::from_cols(line.cross(top), line, top));
        let grip_at = scale * (Vec3::Y * def.grip_m() / def.scale);
        let at = palm - turn * grip_at;
        *gt = GlobalTransform::from(Transform {
            translation: at,
            rotation: turn,
            scale,
        });
        live.muzzle = Some(at + turn * (scale * Vec3::Y * def.height_m));
        live.barrel = Some(turn * Vec3::Y);
    }
}

/// Point a remote body's hand and flame at what the wire says it is
/// holding, writing only on a transition.
///
/// **Two questions, not one**, and they are asked in this order because
/// the second is a narrowing of the first: `held_model_of` says what item
/// this body carries, and `lit_model_of` says whether that item is
/// burning — a fact the server resolved (`sim-core/light.rs` `is_lit`)
/// because two of its three inputs are the holder's own. An item with no
/// model draws nothing and still lights nothing, which is the honest
/// pairing: a glow with no source is worse than neither.
///
/// Writes go through `Commands` rather than a second `Query`, and that is
/// not laziness — a `Query<&mut Transform, With<HeldOnBody>>` beside this
/// system's `Query<&mut Transform>` over bodies is not provably disjoint
/// to Bevy's scheduler and would need a `Without` on the body query to
/// compile, i.e. a filter on the hot query to serve the cold one. These
/// inserts fire on a hotbar switch and a flame edge, so a command per
/// transition is a command per second at worst.
/// Which rows a remote body's hand and flame should be showing — the half
/// of [`update_hand`] that is arithmetic, split out for
/// `viewmodel::apply_hand_light`'s reason: the socket is the only thing
/// the system adds, and a decision a gate cannot call is a decision
/// nothing checks.
///
/// **A corpse drops what it was holding, and this is the only place that
/// happens.** The wire sends the hand of a dead body because that is what
/// is true (`server/core.rs` `held_of` — hiding it there would put a
/// render policy inside the sim's answer), and this is the policy over
/// it: the death clip lays the rig out flat and an item posed off a
/// standing chest would hang in the air above the body. A **sleeper keeps
/// theirs** — that body is still upright, and a sleeping player with a
/// weapon in hand is a fact a raider should be able to read.
pub fn hand_wants(
    catalog: &protocol::ItemCatalog,
    rs: &client_core::interp::RemoteState,
) -> (Option<usize>, Option<usize>) {
    // A downed body has dropped what it held (wounded v0) — the server
    // already sends `held: None` for one, so this is belt and braces on
    // the same fact rather than a second decision.
    if rs.dead || rs.wounded {
        return (None, None);
    }
    (
        held_model_of(catalog, rs.held),
        lit_model_of(catalog, rs.held, rs.lit),
    )
}

/// Does this body shoulder what it holds — a long gun, in two hands
/// (`HeldModelDef::long_gun`)?
pub fn shoulders(catalog: &protocol::ItemCatalog, rs: &client_core::interp::RemoteState) -> bool {
    hand_wants(catalog, rs)
        .0
        .is_some_and(|row| HELD_MODELS[row].long_gun())
}

fn update_hand(
    commands: &mut Commands,
    store: &mut Bodies,
    id: u32,
    (models, skin_mats, materials): (
        &Models,
        &mut super::viewmodel::SkinMats,
        &mut Assets<StandardMaterial>,
    ),
    scale: f32,
    rs: &client_core::interp::RemoteState,
    core: &client_core::core::ClientCore,
) {
    let Some(live) = store.live.get_mut(&id) else {
        return;
    };
    // Nothing is drawn in an unbound hand — [`Live::bone`] says why. The
    // pair is left at `None` so the frame after the bind writes them both,
    // which is what [`bind_hands`] resets them for.
    let (want, want_lit) = match live.bone {
        Some(_) => hand_wants(&core.catalog, rs),
        None => (None, None),
    };
    // The held item's skin (skins v0), under the hand's own rule: a hand
    // that draws nothing wears nothing.
    let skin = if want.is_some() { rs.held_skin } else { 0 };
    live.mods = if want.is_some() { rs.held_mods } else { 0 };
    live.beam = live.mods != 0 && rs.beam;
    if live.held != want || live.held_skin != skin {
        let mut e = commands.entity(live.hand);
        match want {
            Some(row) => {
                let (mesh, mat) = match models.skinned(row, skin) {
                    // A skin with a model of its own draws that, untinted.
                    Some(own) => {
                        live.held_skin = skin;
                        own
                    }
                    None => {
                        let (mesh, mat) = models.row(row);
                        let tint = crate::ui::skins::tint_of(&core.skins, skin);
                        let skinned =
                            tint.and_then(|t| skin_mats.for_skin(row, skin, t, &mat, materials));
                        // Not recorded while the base material loads, so the
                        // next frame tries again (`viewmodel::swap`'s rule).
                        live.held_skin = if skinned.is_some() || tint.is_none() {
                            skin
                        } else {
                            u16::MAX
                        };
                        (mesh, skinned.unwrap_or(mat))
                    }
                };
                e.insert((
                    Mesh3d(mesh),
                    MeshMaterial3d(mat),
                    hand_pose(row, scale),
                    Visibility::Inherited,
                ));
            }
            // Hidden AND cleared. Hiding alone leaves the last item's
            // mesh and material handles alive on a body that put them
            // down, which keeps an asset resident for a hand that is
            // empty; clearing alone leaves a visible nothing that still
            // costs a draw-call cull.
            None => {
                e.insert((
                    Mesh3d::default(),
                    MeshMaterial3d::<StandardMaterial>::default(),
                    Visibility::Hidden,
                ));
                live.held_skin = 0;
            }
        }
        // The fist closes on a row the hand fits round (`fingers`).
        let grip = want.is_some_and(|row| HELD_MODELS[row].grip_roll.is_some());
        commands
            .entity(live.entity)
            .insert(super::fingers::Grip(if grip { 1.0 } else { 0.0 }));
        live.held = want;
    }
    if live.lit != want_lit {
        let range = want_lit
            .and_then(|row| HELD_MODELS[row].light)
            .map_or(0.0, |l| l.range_m);
        commands.entity(live.flame).insert((
            PointLight {
                color: super::structures::FIRE_COLOR,
                // [`light_flames`] brings it up to the row's lumens under
                // the night eye's gain, every frame the gain moves.
                intensity: 0.0,
                range,
                shadows_enabled: false,
                ..default()
            },
            // On the crown of the torch in this hand — the first-person
            // flame's point exactly (`viewmodel::flame_at`), so one torch
            // burns at one place on two hands. An unlit hand parks the
            // emitter back at the fist rather than leaving it where the
            // last flame was: a zero-intensity light is invisible, but a
            // stale transform is a value a later reader could trust.
            flame_pose(want_lit, scale),
        ));
        live.lit = want_lit;
    }
}

/// Keep every burning hand's light at its row's lumens times the night
/// eye's gain (`rig::flame_gain`), which moves through dusk and dawn.
/// Written only on a change, `update_hand`'s reason.
pub fn light_flames(
    store: Res<Bodies>,
    gain: Res<super::rig::FlameGain>,
    mut q: Query<&mut PointLight, With<BodyFlame>>,
) {
    for live in store.live.values() {
        let Some(lumens) = live
            .lit
            .and_then(|row| HELD_MODELS[row].light)
            .map(|l| l.lumens)
        else {
            continue;
        };
        if let Ok(mut light) = q.get_mut(live.flame) {
            let want = lumens * gain.0;
            if light.intensity != want {
                light.intensity = want;
            }
        }
    }
}

/// How far a body floating at the surface is drawn above its feet's line,
/// metres. The sim floats a swimmer with its feet `movement::FLOAT_DEPTH_M`
/// under (the head out), but the swim clips hold the hips near standing
/// height, so drawn at the feet the swimmer's back is half a metre under:
/// lifted, it lies along the surface. Only at the float line — a diver is
/// drawn where it is.
pub fn swim_lift(feet_y: f32) -> f32 {
    let float = sim_core::terrain::SEA_LEVEL - sim_core::movement::FLOAT_DEPTH_M;
    if (feet_y - float).abs() < 0.15 {
        SWIM_DRAW_LIFT_M
    } else {
        0.0
    }
}

/// See [`swim_lift`].
pub const SWIM_DRAW_LIFT_M: f32 = 0.4;
