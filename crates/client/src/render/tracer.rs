//! The arrow you can see.
//!
//! Ranged combat has worked since 2026-08-06 and was **invisible**: the sim
//! flew a real projectile, stopped it on trunks and walls, and killed people
//! with it, while the wire said nothing until the moment of the hit. A shot
//! arrived as `EV_HIT`/`EV_HEALTH`/`EV_DEATH` and nothing else, so an archer
//! saw their arrow only by watching somebody's health drop. `EV_SHOT` (wire
//! v33) is the fact that was missing; this is what draws it.
//!
//! # It re-flies the sim's own arithmetic, and that is the point
//!
//! `EV_SHOT` carries the shooter, the two aim angles, and the round's speed
//! and drop in **millimetres per tick** — the exact integers
//! `sim-core/ranged.rs` integrates. So this does not approximate a curve or
//! interpolate between two reported positions: it runs the same
//! `v.y -= drop; q += v` in the same units at the same rate, from an origin
//! both sides derive the same way (the shooter's feet plus `ARROW_EYE_MM`).
//! The drawn arrow and the real one are the same arc, which is the
//! quantize-both-sides law (CLAUDE.md's trap list) applied to a tracer.
//!
//! That is worth more than it costs. The alternative — streaming positions —
//! would put an entity on the snapshot lane for something that exists for
//! forty ticks and changes nothing, and it would still look wrong between
//! updates.
//!
//! # Bevy draws, it does not decide
//!
//! Nothing here is gameplay state and nothing may read it. A tracer that is
//! late, dropped, or wrong costs a streak of motion and not a hit: the arrow
//! that can kill you is the server's, and its `EV_HIT` arrives whether or not
//! anything was ever drawn. **This is deliberately not the reference game's
//! model** — theirs lets the client own the projectile and audits it with a
//! thirteen-convar tolerance budget (`reference/PROJECTILES.md` §2/§3, and
//! §9.1 for why ours stays server-side). Here a forged tracer changes nothing
//! but what its author sees.
//!
//! # A fixed pool, never a per-frame spawn
//!
//! `TRACERS` entities are spawned once at startup and hidden; a shot claims a
//! free one and releases it when the flight ends. The trap list's rule is no
//! per-frame allocations on the client, and spawn-plus-despawn per arrow is
//! exactly that under a volley — with the added cost that a Bevy spawn is a
//! structural archetype move. `highlight.rs` makes the same call for the same
//! reason with a pool of one.

use bevy::prelude::*;

use super::bodies::Body;
use super::feed::Feed;
use super::{Net, WorldId};
use crate::ui::hold::{HeldModelDef, HELD_MODELS};
use protocol::ItemCatalog;
use sim_core::limits::TICK_HZ;
use sim_core::occupy::{Occupants, SlotCache};
use sim_core::ranged::ARROW_EYE_MM;
use sim_core::{pitch_dir, yaw_dir};

/// Arrows drawable at once.
///
/// Well under the sim's `MAX_ARROWS` (128) on purpose: that is a shard-wide
/// cap and this is a *view* cap, bounded by what one player can see rather
/// than by what the island can hold. Sixteen is four archers volleying inside
/// one AOI, and the overflow policy is to refuse the newest tracer — never to
/// steal a live one, because a streak that vanishes mid-flight reads as a bug
/// where a missing one reads as nothing at all.
pub const TRACERS: usize = 16;

/// Millimetres in a metre — the wire speaks mm, Bevy speaks m.
const MM_PER_M: f32 = 1000.0;

/// The shaft, metres. Long enough to read as a streak at speed, short enough
/// not to look like a spear at rest.
const LEN_M: f32 = 0.55;
/// The shaft's radius, metres.
const RADIUS_M: f32 = 0.022;

/// How long a tracer stays where the world stopped it, seconds — the gap
/// until the stuck arrow itself (a loose stack, `render::structures`)
/// arrives on the wire, so the arrow does not blink out of the trunk.
const LINGER_S: f32 = 0.25;
/// How much of a stopped tracer is in what stopped it, metres.
const STUCK_M: f32 = 0.1;

/// One pooled tracer entity and the flight it is currently drawing.
#[derive(Default, Clone, Copy)]
struct Flight {
    /// Position in millimetres, exactly the sim's `Arrow` quanta.
    qx: i32,
    qy: i32,
    qz: i32,
    /// Velocity in millimetres per tick, likewise.
    vx: i32,
    vy: i32,
    vz: i32,
    drop: u16,
    /// Ticks of flight left; zero means this slot is free. Same convention
    /// as `sim_core::ranged::Arrow::life`, so the two read alike.
    life: u16,
    /// Who loosed it — the one body it does not stop on.
    shooter: u32,
    /// Seconds left standing where the world stopped it; zero while it
    /// flies.
    linger: f32,
    /// Fractional ticks carried between frames. The sim steps at `TICK_HZ`
    /// and the client renders at whatever the monitor does, so a frame is
    /// some non-integer number of ticks; this is the remainder, and keeping
    /// it is what stops a 144 Hz client drawing a slower arrow than a 60 Hz
    /// one.
    carry: f32,
    /// A rocket rather than an arrow (guns v1): drawn fat, trailing smoke
    /// and burning at the tail.
    rocket: bool,
    /// The `ui::hold::HELD_MODELS` row of a thrown spear or grenade: drawn as
    /// itself.
    hurled: Option<usize>,
    /// It is a grenade: it tumbles, and is gone when it blows.
    lob: bool,
}

/// The pool. Entities are spawned once and reused.
#[derive(Resource, Default)]
pub struct Tracers {
    slots: [Flight; TRACERS],
    entities: Vec<Entity>,
    /// What an arrow is drawn with, put back on a slot a spear flew in.
    shaft: (Handle<Mesh>, Handle<StandardMaterial>),
    /// The slot the last claim took.
    last: usize,
}

impl Tracers {
    /// The first free slot, or `None` when every tracer is busy — the
    /// refusal `TRACERS` documents, and deliberately not drop-oldest.
    fn free(&self) -> Option<usize> {
        self.slots.iter().position(|f| f.life == 0)
    }

    /// How many slots are drawing a flight right now.
    ///
    /// Public because it is the **observable** the refusals below are gated
    /// on: a refusal is a slot that was not taken, and a test that can only
    /// read the return value is checking the branch it just read rather than
    /// its effect (`CLAUDE.md`'s water-carry entry — gate the effect, not
    /// only the correctness). Nothing in the frame path reads it.
    pub fn live(&self) -> usize {
        self.slots.iter().filter(|f| f.life != 0).count()
    }

    /// Claim a slot for one shot and start its flight. `false` when nothing
    /// was claimed.
    ///
    /// **Both refusals live here rather than at the call site, and that is
    /// the whole reason this function exists.** They were written inline in
    /// [`launch`], which takes `NonSend<Net>` and a live session, so no test
    /// in this repo could drive them: deleting the instant-shot `continue`
    /// left every gate in the tree green while restoring exactly the
    /// motionless four-second streak `sim-core/tests/gun.rs` used to prevent.
    /// A rule that only a Bevy system can reach is a rule nothing holds.
    ///
    /// **The instant shot** (`speed == 0`, wire v54's spare reading) has no
    /// flight to draw: the low field is a reach rather than a drop, so flying
    /// it would hang a streak at the muzzle for `MAX_ARROW_LIFE_TICKS` and
    /// burn one of `TRACERS` slots doing it. Drawing the beam is a different
    /// shape entirely — one frame, a line of known length rather than an
    /// integration — and `NOW.md` §0shot carries it.
    ///
    /// **The full pool** refuses the newest, never steals a live one, which
    /// is the policy `TRACERS` documents.
    pub fn claim(
        &mut self,
        feet: [f32; 3],
        yaw: u16,
        pitch: u8,
        speed_mmpt: u16,
        drop_mmpt2: u16,
    ) -> bool {
        self.claim_from(feet, ARROW_EYE_MM, 0, yaw, pitch, speed_mmpt, drop_mmpt2)
    }

    /// [`Self::claim`] from an eye `eye_mm` over the feet — a crouched
    /// shooter's arrow leaves `ranged::CROUCH_EYE_MM` (v83), as the sim's
    /// does — for `shooter`, whose own body it never stops on.
    #[allow(clippy::too_many_arguments)]
    pub fn claim_from(
        &mut self,
        feet: [f32; 3],
        eye_mm: i32,
        shooter: u32,
        yaw: u16,
        pitch: u8,
        speed_mmpt: u16,
        drop_mmpt2: u16,
    ) -> bool {
        // A gunshot of either kind is `fx::gun`'s to draw: a bullet's streak
        // is a tracer round's, not a shaft, and its low field is not a drop.
        if protocol::shot_is_gun(speed_mmpt, drop_mmpt2) {
            return false;
        }
        let Some(ix) = self.free() else {
            return false;
        };
        let (fx, fz) = yaw_dir(yaw);
        let (ch, sv) = pitch_dir(pitch);
        let speed = speed_mmpt as f32;
        self.slots[ix] = Flight {
            qx: (feet[0] * MM_PER_M) as i32,
            qy: (feet[1] * MM_PER_M) as i32 + eye_mm,
            qz: (feet[2] * MM_PER_M) as i32,
            vx: (fx * ch * speed) as i32,
            vy: (sv * speed) as i32,
            vz: (fz * ch * speed) as i32,
            drop: drop_mmpt2,
            // The sim's own: an arrow flies until something stops it, with
            // the store's backstop behind that (`ranged::draw`), so the
            // streak comes down where the arrow does.
            life: sim_core::limits::MAX_ARROW_LIFE_TICKS,
            shooter,
            linger: 0.0,
            carry: 0.0,
            rocket: false,
            hurled: None,
            lob: false,
        };
        self.last = ix;
        true
    }

    /// Draw the flight just claimed as a rocket.
    pub fn rocket_last(&mut self) {
        self.slots[self.last].rocket = true;
    }

    /// Draw the flight just claimed as the thrown weapon of held model `row`.
    pub fn hurled_last(&mut self, row: usize, lob: bool) {
        let f = &mut self.slots[self.last];
        (f.hurled, f.lob) = (Some(row), lob);
    }

    /// The grenades in the air: the slot each flies in and where, metres.
    pub fn lobbed(&self) -> impl Iterator<Item = (usize, Vec3)> + '_ {
        let flying = |f: &Flight| f.lob && f.life != 0 && f.linger <= 0.0;
        self.slots
            .iter()
            .enumerate()
            .filter(move |(_, f)| flying(f))
            .map(|(i, f)| {
                let p = Vec3::new(f.qx as f32, f.qy as f32, f.qz as f32);
                (i, p / MM_PER_M)
            })
    }

    /// Something blew up at `at` (metres): a grenade drawn there was it.
    pub fn blown(&mut self, at: Vec3) {
        for f in self.slots.iter_mut().filter(|f| f.lob && f.life != 0) {
            let p = Vec3::new(f.qx as f32, f.qy as f32, f.qz as f32) / MM_PER_M;
            if p.distance(at) < BLOWN_M {
                f.linger = f32::MIN_POSITIVE;
            }
        }
    }
}

/// How far a drawn grenade may be from its own blast, metres: a few ticks of
/// flight.
const BLOWN_M: f32 = 3.0;

/// How fast a grenade tumbles, radians a tick.
const TUMBLE: f32 = 0.42;

/// Where a grenade is drawn with its middle at `at`, `ticks` into a flight
/// along `dir`: end over end about the axis across it.
pub fn tumbled(at: Vec3, dir: Vec3, ticks: f32, def: &HeldModelDef) -> Transform {
    let across = Vec3::Y.cross(dir).try_normalize().unwrap_or(Vec3::X);
    let turn = Quat::from_axis_angle(across, ticks * TUMBLE);
    Transform::from_translation(at - turn * Vec3::Y * (def.height_m * def.scale * 0.5))
        .with_rotation(turn)
        .with_scale(Vec3::splat(def.scale))
}

/// How long after a throw the hand is still taken for the thrower's, seconds:
/// the spear leaves the pack on the tick it flies.
const THROWN_S: f64 = 0.5;

/// The weapon a flown shot was, if it was thrown: what the shooter holds
/// `now`, or what they held a moment ago (`then`) when that is a spear and the
/// hand has nothing to shoot with since.
pub fn thrown(catalog: &ItemCatalog, now: Option<u16>, then: Option<u16>) -> Option<u16> {
    let hurls = |i: &u16| catalog.row(*i as usize).hurls();
    let shoots = |i: u16| {
        catalog.row(i as usize).draws()
            || crate::ui::hold::is_crossbow(catalog, i)
            || super::audio::gun_cue(catalog, Some(i)).is_some()
    };
    match now {
        Some(i) if hurls(&i) => Some(i),
        Some(i) if shoots(i) => None,
        _ => then.filter(hurls),
    }
}

/// Where a thrown weapon is drawn with its point at `tip`, flying along
/// `dir`: a held model's frame, the foot at the origin and the point up +Y.
pub fn hurled_transform(tip: Vec3, dir: Vec3, def: &HeldModelDef) -> Transform {
    let shaft = Transform::from_translation(tip - dir * (LEN_M * 0.5))
        .with_rotation(Quat::from_rotation_arc(Vec3::Y, -dir));
    super::structures::arrow_as_model(shaft, LEN_M, def.height_m * def.scale)
        .with_scale(Vec3::splat(def.scale))
}

/// A rocket in flight is drawn this much fatter and longer than an arrow.
const ROCKET_SCALE: Vec3 = Vec3::new(3.6, 1.1, 3.6);

/// The rocket motor's light, renewed each frame it burns.
const ROCKET_GLOW: super::fx::FlashDef = super::fx::FlashDef {
    lumens: 6_000.0,
    range: 6.0,
    life: 0.05,
    color: [1.0, 0.6, 0.3],
};

/// Spawn the pool, hidden. One-time cost at startup, so the frame path never
/// spawns.
pub fn setup(
    mut commands: Commands,
    mut pool: ResMut<Tracers>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let mesh = meshes.add(Cylinder::new(RADIUS_M, LEN_M));
    // Unlit and pale: a tracer is a readability affordance, not a lit object
    // in the world, and one that took the scene's lighting would disappear
    // against a bright sky exactly when a shot matters most.
    let material = materials.add(StandardMaterial {
        base_color: Color::srgb(0.93, 0.90, 0.78),
        unlit: true,
        ..default()
    });
    pool.shaft = (mesh.clone(), material.clone());
    pool.entities = (0..TRACERS)
        .map(|_| {
            commands
                .spawn((
                    Mesh3d(mesh.clone()),
                    MeshMaterial3d(material.clone()),
                    Transform::default(),
                    Visibility::Hidden,
                ))
                .id()
        })
        .collect();
}

/// Claim a slot for every shot the feed reports.
///
/// Reads `Res<Feed>` — never `pop_shot` — because the drain is
/// single-consumer and a second caller would silently starve the first. That
/// is CLAUDE.md's clean-merge trap, and this module is exactly the kind of
/// second reader that caused it.
pub fn launch(
    mut pool: ResMut<Tracers>,
    feed: Res<Feed>,
    net: NonSend<Net>,
    time: Res<Time>,
    // The spear this player last held, and when.
    mut spear: Local<Option<(u16, f64)>>,
) {
    let core = &net.session.core;
    let now = time.elapsed_secs_f64();
    let own = {
        let s = core.inv[(net.sel as usize).min(core.inv.len() - 1)];
        (s.count > 0).then_some(s.item)
    };
    if let Some(i) = own.filter(|&i| core.catalog.row(i as usize).hurls()) {
        *spear = Some((i, now));
    }
    for i in feed.impacts() {
        if i.kind == sim_core::ranged::IMPACT_BLAST {
            pool.blown(Vec3::new(
                i.qx as f32 * sim_core::movement::POS_XZ_Q,
                i.qy as f32 * sim_core::movement::POS_Y_Q,
                i.qz as f32 * sim_core::movement::POS_XZ_Q,
            ));
        }
    }
    if feed.shots().is_empty() {
        return;
    }
    let at = core.render_tick();
    let mut rs = client_core::interp::RemoteState::default();

    for &(shooter, yaw, pitch, speed_mmpt, drop_mmpt2, _fine) in feed.shots() {
        // **An instantaneous shot is refused, and the refusal is
        // `Tracers::claim`'s** — this early-out is the same test one step
        // sooner, kept only so a rifle skips the interpolator sample below
        // and costs this system nothing at all. Deleting it therefore
        // changes the cost and not the behaviour; deleting the one in
        // `claim` is red (`tests/tracer.rs`). That split is deliberate: an
        // optimization at a call site and a law in a function a test can
        // call are different things, and this file had only the first.
        if protocol::shot_is_gun(speed_mmpt, drop_mmpt2) {
            continue;
        }
        // Where the bow was. The local player's own shot comes off the
        // predictor — the interpolator does not hold you — and everyone
        // else's off the same sample `bodies::stream` draws them at, so a
        // tracer leaves the bow the player can actually see rather than the
        // server's older copy of it. A spectator predicts nothing, so the
        // body it watches is on the interpolator like everyone else's.
        let (feet, crouched) = if shooter == core.player_id && !core.spectating() {
            (core.predict.position(), core.crouched())
        } else if core.interp.sample(shooter, at, &mut rs) {
            ([rs.x, rs.y, rs.z], rs.crouched)
        } else {
            // A shot from someone outside AOI, or one that arrived before
            // their first snapshot. Nothing to hang it on, so it is dropped
            // rather than drawn from the origin.
            continue;
        };
        // A refusal — instant shot, or every slot busy — stops this shot and
        // not the feed. The old form returned on a full pool; the loop is
        // bounded by the event ring either way, and a later shot in the same
        // frame cannot free a slot, so the two differ by a `free()` scan of
        // sixteen and nothing else.
        let claimed = pool.claim_from(
            feet,
            sim_core::ranged::eye_mm(crouched),
            shooter,
            yaw,
            pitch,
            speed_mmpt,
            drop_mmpt2,
        );
        if !claimed {
            continue;
        }
        // A rocket launcher's round flies as a rocket, and a thrown spear as
        // itself. The snapshot of a body is usually older than its throw; the
        // earlier sample is for one that is not.
        let (held, then) = if shooter == core.player_id && !core.spectating() {
            let recent = spear.filter(|&(_, t)| now - t < THROWN_S);
            (own, recent.map(|(i, _)| i))
        } else {
            let held = rs.held;
            let back = at - THROWN_S * f64::from(TICK_HZ);
            let seen = core.interp.sample(shooter, back, &mut rs);
            (held, rs.held.filter(|_| seen))
        };
        let row = thrown(&core.catalog, held, then).and_then(|i| {
            let row = crate::ui::hold::held_model_of(&core.catalog, Some(i))?;
            Some((row, core.catalog.row(i as usize).lob))
        });
        if let Some((row, lob)) = row {
            pool.hurled_last(row, lob);
        } else if super::audio::gun_cue(&core.catalog, held) == Some(crate::sound::Cue::ShotRocket)
        {
            pool.rocket_last();
        }
    }
}

/// Fly every live tracer and write its transform.
///
/// Each tick of flight asks the world the sim's own question
/// (`ranged::flight_stop`) and the drawn bodies and animals the one
/// `fx::gun` asks of a bullet, so a tracer stops in the trunk the arrow
/// stuck in, or at the body it hit, instead of flying on through both and
/// into the ground for the rest of its four seconds.
#[allow(clippy::too_many_arguments)]
pub fn fly(
    mut pool: ResMut<Tracers>,
    time: Res<Time>,
    net: Option<NonSend<Net>>,
    world: Option<Res<WorldId>>,
    bodies: Query<(&Body, &GlobalTransform)>,
    animals: Query<&GlobalTransform, With<super::mobs::Animal>>,
    mut cache: Local<Box<SlotCache>>,
    mut q: Query<(
        &mut Transform,
        &mut Visibility,
        &mut Mesh3d,
        &mut MeshMaterial3d<StandardMaterial>,
    )>,
    mut fx: Option<ResMut<super::fx::Fx>>,
    models: Option<Res<super::viewmodel::Models>>,
    (meshes, materials): (Res<Assets<Mesh>>, Res<Assets<StandardMaterial>>),
) {
    let dt = time.delta_secs();
    let ticks = dt * TICK_HZ as f32;
    // Disjoint field borrows rather than a per-frame clone of the entity list.
    let Tracers {
        entities,
        slots,
        shaft,
        ..
    } = &mut *pool;
    for (ix, entity) in entities.iter().enumerate() {
        let Ok((mut tf, mut vis, mut mesh, mut mat)) = q.get_mut(*entity) else {
            continue;
        };
        let f = &mut slots[ix];
        if f.life == 0 {
            if *vis != Visibility::Hidden {
                *vis = Visibility::Hidden;
            }
            continue;
        }

        if f.linger > 0.0 {
            // Standing where it stopped: its transform is already written.
            f.linger -= dt;
            if f.linger <= 0.0 {
                f.life = 0;
                *vis = Visibility::Hidden;
            }
            continue;
        }

        // Whole ticks this frame, remainder carried. Integer steps only —
        // the same arithmetic the sim runs, so the curve cannot diverge.
        f.carry += ticks;
        let mut steps = f.carry as u32;
        f.carry -= steps as f32;
        let mut stopped = None;
        while steps > 0 && f.life > 0 {
            f.vy -= f.drop as i32;
            let o = (f.qx as f32, f.qy as f32, f.qz as f32);
            let s = (f.vx as f32, f.vy as f32, f.vz as f32);
            let wall = match (&net, &world) {
                (Some(net), Some(world)) => {
                    let core = &net.session.core;
                    let mut occ = Occupants {
                        doors: core.card_doors,
                        table: &world.table,
                        haven: &world.haven,
                        harvested: &core.harvested,
                        cache: &mut cache,
                    };
                    sim_core::ranged::flight_stop(
                        world.seed,
                        &world.haven,
                        core.pieces.cols(),
                        &mut occ,
                        o,
                        s,
                    )
                }
                _ => None,
            };
            let from = Vec3::new(o.0, o.1, o.2) / MM_PER_M;
            let to = from + Vec3::new(s.0, s.1, s.2) / MM_PER_M;
            let len = from.distance(to).max(1e-6);
            let flesh = super::fx::gun::first_in_line(
                from,
                to,
                bodies
                    .iter()
                    .filter(|(b, _)| b.0 != f.shooter)
                    .map(|(_, gt)| (gt.translation() + Vec3::Y * 1.0, 0.5))
                    .chain(
                        animals
                            .iter()
                            .map(|gt| (gt.translation() + Vec3::Y * 0.4, 0.6)),
                    ),
            )
            .map(|d| d / len);
            let hit = match (wall, flesh) {
                (Some(w), Some(b)) if b < w => Some((b, false)),
                (Some(w), _) => Some((w, true)),
                (None, Some(b)) => Some((b, false)),
                (None, None) => None,
            };
            if let Some((t, in_world)) = hit {
                f.qx = (o.0 + s.0 * t) as i32;
                f.qy = (o.1 + s.1 * t) as i32;
                f.qz = (o.2 + s.2 * t) as i32;
                stopped = Some(in_world);
                break;
            }
            f.qx += f.vx;
            f.qy += f.vy;
            f.qz += f.vz;
            f.life -= 1;
            steps -= 1;
        }

        match stopped {
            // Into a body: the arrow is in them now, and nothing of it shows.
            Some(false) => {
                f.life = 0;
                *vis = Visibility::Hidden;
                continue;
            }
            // A grenade falls from where it stopped, already on the wire.
            Some(true) if f.lob => f.linger = LINGER_S * 0.4,
            Some(true) => f.linger = LINGER_S,
            None if f.life == 0 => {
                *vis = Visibility::Hidden;
                continue;
            }
            None => {}
        }
        let mut pos = Vec3::new(
            f.qx as f32 / MM_PER_M,
            f.qy as f32 / MM_PER_M,
            f.qz as f32 / MM_PER_M,
        );
        // Point the shaft along travel. A cylinder's axis is +Y, so the
        // rotation is from +Y onto the velocity — an arrow drawn upright
        // while flying flat is the tell that this was skipped.
        let dir = Vec3::new(f.vx as f32, f.vy as f32, f.vz as f32).normalize_or_zero();
        // A thrown spear, once its model has loaded: point first, and not
        // until its whole length is out of the thrower's eye.
        let spear = f.hurled.and_then(|i| {
            let (mh, mt) = models.as_deref()?.row(i);
            (meshes.contains(mh.id()) && materials.contains(mt.id())).then_some((i, (mh, mt)))
        });
        let want = spear.as_ref().map_or(&*shaft, |(_, drawn)| drawn);
        if mesh.0 != want.0 {
            mesh.0 = want.0.clone();
        }
        if mat.0 != want.1 {
            mat.0 = want.1.clone();
        }
        if let Some((i, _)) = spear {
            let def = &HELD_MODELS[i];
            let stuck = stopped == Some(true);
            let ticks = f32::from(sim_core::limits::MAX_ARROW_LIFE_TICKS - f.life);
            *tf = if f.lob {
                tumbled(pos, dir, ticks + f.carry, def)
            } else {
                let tip = if stuck { pos + dir * STUCK_M } else { pos };
                hurled_transform(tip, dir, def)
            };
            let flown =
                ticks * Vec3::new(f.vx as f32, f.vy as f32, f.vz as f32).length() / MM_PER_M;
            // A grenade is out of the thrower's face, not only out of the eye.
            let clear = if f.lob { 0.6 } else { def.height_m * def.scale };
            let show = if stuck || flown > clear {
                Visibility::Visible
            } else {
                Visibility::Hidden
            };
            if *vis != show {
                *vis = show;
            }
            continue;
        }
        if stopped == Some(true) {
            // Head in the trunk, shaft out behind it, as it will stand.
            pos -= dir * (LEN_M * 0.5 - STUCK_M);
        }
        tf.translation = pos;
        if dir != Vec3::ZERO {
            tf.rotation = Quat::from_rotation_arc(Vec3::Y, dir);
        }
        tf.scale = if f.rocket { ROCKET_SCALE } else { Vec3::ONE };
        // A rocket in the air: smoke off its tail and the motor's glow.
        if let (true, None, Some(fx)) = (f.rocket, stopped, fx.as_deref_mut()) {
            let tail = pos - dir * (LEN_M * ROCKET_SCALE.y * 0.5);
            super::fx::table::emit(
                &mut fx.soft,
                super::fx::table::Layer::Smoke,
                2,
                tail,
                -dir,
                super::impact::Matter::Dirt,
            );
            super::fx::table::emit(
                &mut fx.glow,
                super::fx::table::Layer::Flash,
                1,
                tail,
                -dir,
                super::impact::Matter::Metal,
            );
            fx.flash(tail, ROCKET_GLOW);
        }
        if *vis != Visibility::Visible {
            *vis = Visibility::Visible;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ItemRow;

    /// A spear, a bow and a rock.
    fn catalog() -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        let row = |hurl_ticks, draw_ticks| ItemRow {
            hurl_ticks,
            draw_ticks,
            ..ItemRow::EMPTY
        };
        let rows = [
            ("Wooden Spear", row(15, 0)),
            ("Hunting Bow", row(0, 15)),
            ("Rock", row(0, 0)),
        ];
        for (i, (name, row)) in rows.into_iter().enumerate() {
            c.set(i, name.as_bytes(), row).unwrap();
        }
        c.count = 3;
        c
    }

    #[test]
    fn a_shot_is_a_spear_by_what_the_hand_held() {
        let c = catalog();
        let (spear, bow, rock) = (Some(0), Some(1), Some(2));
        assert_eq!(thrown(&c, spear, None), spear, "still in the hand");
        assert_eq!(thrown(&c, None, spear), spear, "gone from it already");
        assert_eq!(thrown(&c, rock, spear), spear, "and a rock drawn since");
        assert_eq!(thrown(&c, bow, spear), None, "a bow drawn since shot it");
        assert_eq!(thrown(&c, bow, None), None);
        assert_eq!(thrown(&c, None, bow), None);
    }

    /// Its middle rides the flight whatever way up it is, and it turns.
    #[test]
    fn a_grenade_tumbles_about_its_middle_and_goes_with_its_blast() {
        let def = HELD_MODELS.iter().find(|d| d.key == "f1_grenade").unwrap();
        let (at, dir) = (Vec3::new(3.0, 2.0, 1.0), Vec3::new(0.6, 0.0, 0.8));
        for t in [0.0, 3.0, 7.5] {
            let tf = tumbled(at, dir, t, def);
            let mid = tf.transform_point(Vec3::Y * def.height_m * 0.5);
            assert!(mid.abs_diff_eq(at, 1e-4), "{mid:?}");
        }
        let up = tumbled(at, dir, 7.5, def).rotation * Vec3::Y;
        assert!(up.y < 0.0, "over by now: {up:?}");

        let mut pool = Tracers::default();
        for lob in [true, false] {
            assert!(pool.claim([10.0, 5.0, 10.0], 0, 128, 566, 11));
            pool.hurled_last(0, lob);
        }
        let flying = |p: &Tracers| p.lobbed().map(|(slot, _)| slot).collect::<Vec<_>>();
        assert_eq!(flying(&pool), [0], "one of them hisses");
        pool.blown(Vec3::new(30.0, 5.0, 10.0));
        assert!(pool.slots[..2].iter().all(|f| f.linger == 0.0));
        pool.blown(Vec3::new(10.0, 6.0, 11.0));
        assert!(pool.slots[0].linger > 0.0, "the grenade that blew");
        assert!(flying(&pool).is_empty(), "and hisses no more");
        assert_eq!(pool.slots[1].linger, 0.0, "a spear in the same place");
    }

    #[test]
    fn a_thrown_spear_flies_point_first() {
        let def = HELD_MODELS
            .iter()
            .find(|d| d.key == "wooden_spear")
            .unwrap();
        let (tip, dir) = (Vec3::new(3.0, 2.0, 1.0), Vec3::new(0.6, 0.0, 0.8));
        let t = hurled_transform(tip, dir, def);
        let at = |y: f32| t.transform_point(Vec3::Y * y);
        assert!(
            at(def.height_m).abs_diff_eq(tip, 1e-4),
            "{:?}",
            at(def.height_m)
        );
        let foot = tip - dir * def.height_m * def.scale;
        assert!(at(0.0).abs_diff_eq(foot, 1e-4), "{:?}", at(0.0));
    }
}
