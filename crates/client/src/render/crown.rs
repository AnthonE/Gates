//! The crown on the ziggurat's summit, drawn (`ui::crown` says what): the
//! shaft of light over the pad, the lapis that runs round the terraces with
//! the quota, the three rings, the light people fight by, the white screen
//! of whoever it takes, and what its hour does to the sky (`weather.rs`),
//! the camera (`shake.rs`, `input::place_eye`) and the bodies aboard
//! (`bodies.rs`), which read [`Crown`].

use bevy::camera::visibility::NoFrustumCulling;
use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use client_core::core::ClientCore;
use sim_core::spot::SITE_ZIGGURAT;

use super::fx::{atlas, pool::Particle, pool::Pool, Fx};
use super::gate_fx::{beam_image, beam_mesh, halo_mesh, light_material, Beam, Halo};
use super::rig::FlameGain;
use super::weather::WeatherNow;
use super::ziggurat::{self, Seams};
use super::{Eye, Net, WorldEntity, WorldId};
use crate::ui::crown::{self as show, Show, RINGS, STRIPS};

/// The shaft, metres: how long, how wide at its foot and its end.
const SHAFT_LEN_M: f32 = 1_400.0;
const SHAFT_W: [f32; 2] = [6.0, 70.0];
/// Pale gold, linear, for a fed one after dark; by day it burns brighter by
/// [`DAY_GAIN`] to be seen against the sky.
const SHAFT_RGB: [f32; 3] = [1.0, 0.73, 0.33];
const DAY_GAIN: f32 = 3.0;
/// The glow at the shaft's foot, metres across.
const HALO_M: f32 = 20.0;
/// The rings' tube, metres either side of its radius, and their glow.
const TUBE_M: f32 = 0.18;
const RING_GLOW: [f32; 3] = [0.55, 0.3, 0.07];
/// The strips: a metre-sided box stretched along each terrace's lip, deep
/// enough to stand out over the seam the stone wears there (0.2 m).
const STRIP_RGB: [f32; 3] = [0.5, 1.35, 4.2];
const STRIP_H_M: f32 = 0.5;
const STRIP_D_M: f32 = 0.7;
/// The terraces' half-widths, bottom first, and half the stairs' width: a
/// strip starts either side of them and closes at the back
/// (`sim_core::monument::PARTS`).
const TERRACE_HALF: [f32; STRIPS] = [32.0, 26.0, 20.0, 14.0];
const STAIR_HALF: f32 = 3.2;
/// The light people fight by, over the pad and out over the stairs up to it:
/// where each hangs from the middle of the pad (the ziggurat's frame), its
/// lumens at the night eye's gain (`rig::FlameGain`), and how far it reaches.
const LAMPS: [(Vec3, f32, f32); 2] = [
    (Vec3::new(0.0, 10.0, 0.0), 260_000.0, 46.0),
    (Vec3::new(0.0, 2.0, -44.0), 420_000.0, 64.0),
];
const PAD_LIGHT: Color = Color::srgb(1.0, 0.82, 0.55);
/// Sparks rising off the pad while it is lit, a second, seen this near.
const SPARKS: f32 = 26.0;
const SPARKS_SEEN_M: f32 = 140.0;
/// The dust that rolls off the summit as it goes, a second, over its first
/// half second.
const DUST: f32 = 260.0;

/// The finale as this frame has it, and who it took.
#[derive(Resource, Default)]
pub struct Crown {
    pub show: Option<Show>,
    /// The middle of the pad, world.
    pub pad: Vec3,
    /// The hour [`Self::me`] and [`Self::took`] are of, and how many seconds
    /// after it this client first looked.
    looked: Option<(u64, f32)>,
    /// It took this player.
    me: bool,
    took: Vec<u32>,
    /// How long the death screen kept the card from this player
    /// (`Show::kept`).
    kept: f32,
}

impl Crown {
    /// One that has this player on their way up.
    #[cfg(test)]
    pub fn riding() -> Self {
        Self {
            show: Some(Show {
                phase: crate::ui::arc::Finale::Went,
                t: 5.0,
                fill: 1.0,
                ends: true,
                hour: 1,
            }),
            me: true,
            ..default()
        }
    }

    /// How far off the pad it holds this player's eye, metres. A body it
    /// took stands where it stood until the island ends; the view goes with
    /// the rings.
    pub fn ride(&self) -> Option<f32> {
        self.show
            .filter(|s| self.me && s.holds())
            .map(|s| s.climb())
    }

    /// How far off the pad body `id` is drawn, `None` if it was not taken,
    /// and infinite once it is out of sight.
    pub fn lift(&self, id: u32) -> Option<f32> {
        let s = self.show.filter(|s| s.holds() && self.took.contains(&id))?;
        Some(if self.me || s.bodies_seen() {
            s.climb()
        } else {
            f32::INFINITY
        })
    }

    /// One frame's reading of the core.
    pub fn read(&mut self, core: &ClientCore) {
        let z = &core.haven().ziggurat;
        self.show = show::show(&core.arc, core.clock.server_est)
            .filter(|(k, _)| z.live && core.arc.works[*k].def.spot.site == SITE_ZIGGURAT)
            .map(|(k, s)| {
                if let Some((x, y, wz)) =
                    sim_core::spot::world(core.haven(), &core.arc.works[k].def.spot)
                {
                    self.pad = Vec3::new(x, y, wz);
                }
                s
            });
        if let Some(s) = self.show {
            self.kept = s.kept(self.kept, core.dead);
        }
        let Some(s) = self.show.filter(|s| s.holds()) else {
            self.looked = None;
            self.me = false;
            self.took.clear();
            return;
        };
        if !core.predict.started {
            return;
        }
        // Who is on it on the first look, by the sim's own rule
        // (`ui::arc::aboard`); a client that came too late to tell takes
        // nobody, and one that came just after gives the others a second to
        // arrive.
        let first = match self.looked {
            Some((hour, at)) if hour == s.hour => Some(at),
            _ => None,
        };
        let since = first.unwrap_or(s.t);
        let bodies = first.is_none() || (since > 1.0 && s.t < since + 1.0);
        if first.is_none() {
            self.looked = Some((s.hour, s.t));
            self.took.clear();
            self.me = since <= show::TAKEN_WITHIN_S && crate::ui::arc::aboard(core);
        }
        let mut rs = client_core::interp::RemoteState::default();
        // One killed up there wakes elsewhere under the same id, and one whose
        // client does not hold it still can walk off: either is a player on
        // the island again, and is drawn. One out of range keeps its place.
        self.took.retain(|&id| {
            !core.interp.sample(id, core.render_tick(), &mut rs)
                || (!rs.dead && sim_core::monument::on_crown(z, rs.x, rs.y, rs.z))
        });
        if bodies && since <= show::TAKEN_WITHIN_S {
            for id in core.interp.ids() {
                if id != core.player_id
                    && sim_core::mob::slot_of_id(id).is_none()
                    && core.interp.sample(id, core.render_tick(), &mut rs)
                    && !(rs.dead || rs.wounded || rs.sleeping)
                    && sim_core::monument::on_crown(z, rs.x, rs.y, rs.z)
                    && !self.took.contains(&id)
                {
                    self.took.push(id);
                }
            }
        }
        self.me &= !core.dead;
    }

    /// Whether it took this player.
    pub fn aboard(&self) -> bool {
        self.me
    }

    /// Whether it had already gone when this client first looked: one that
    /// came back too late to have seen it, and does not know ([`Self::aboard`]).
    pub fn late(&self) -> bool {
        self.looked.is_some_and(|(_, at)| at > show::TAKEN_WITHIN_S)
    }

    /// The card this player is owed now (`Show::card`), none over the death
    /// screen.
    pub fn card(&self, core: &ClientCore) -> Option<(f32, &'static str, &'static str)> {
        self.show
            .filter(|_| !core.dead)?
            .card(self.aboard(), self.kept)
    }
}

/// Before anything that reads it: the input, the eye, the weather.
pub fn read(net: NonSend<Net>, mut crown: ResMut<Crown>) {
    crown.read(&net.session.core);
}

/// A new session: nothing read yet.
pub fn forget(mut crown: ResMut<Crown>) {
    *crown = Crown::default();
}

/// One ring; the index is [`RINGS`]'.
#[derive(Component)]
pub struct Ring {
    i: usize,
    turned: f32,
}

/// One straight run of a terrace's strip: where along the round it starts,
/// from the stairs, its corner and which way it runs (the ziggurat's frame).
#[derive(Component)]
pub struct Strip {
    terrace: usize,
    from: f32,
    len: f32,
    corner: Vec3,
    dir: Vec3,
}

/// How far a terrace's strip runs, each side of the stairs.
fn round_m(half: f32) -> f32 {
    4.0 * half - STAIR_HALF
}

/// The runs of terrace `k`'s strip: out from the stairs both ways, back
/// along the sides, and in behind to meet.
fn runs(k: usize) -> impl Iterator<Item = Strip> {
    let h = TERRACE_HALF[k];
    let y = 5.0 * k as f32 + 4.72;
    let front = h - STAIR_HALF;
    [-1.0f32, 1.0].into_iter().flat_map(move |s| {
        [
            (0.0, front, Vec3::new(s * STAIR_HALF, y, -h), Vec3::X * s),
            (front, 2.0 * h, Vec3::new(s * h, y, -h), Vec3::Z),
            (front + 2.0 * h, h, Vec3::new(s * h, y, h), Vec3::X * -s),
        ]
        .into_iter()
        .map(move |(from, len, corner, dir)| Strip {
            terrace: k,
            from,
            len,
            corner,
            dir,
        })
    })
}

impl Strip {
    /// How it stands with `lit` of the round burning, `None` for not at all.
    fn at(&self, lit: f32) -> Option<Transform> {
        let on = (lit * round_m(TERRACE_HALF[self.terrace]) - self.from).min(self.len);
        if on <= 0.01 {
            return None;
        }
        let size = Vec3::splat(STRIP_D_M) + (Vec3::Y * (STRIP_H_M - STRIP_D_M));
        Some(
            Transform::from_translation(self.corner + self.dir * (on * 0.5))
                .with_scale(size + self.dir.abs() * on),
        )
    }
}

#[derive(Component)]
pub struct Shaft;

#[derive(Component)]
pub struct Foot;

/// One of [`LAMPS`], and its lumens.
#[derive(Component)]
pub struct Lamp(f32);

/// What [`drive`] writes, and what it last wrote there.
#[derive(Resource)]
pub struct CrownFx {
    shaft: Handle<StandardMaterial>,
    halo: Handle<StandardMaterial>,
    ring: Handle<StandardMaterial>,
    strips: [Handle<StandardMaterial>; STRIPS],
    seams: Option<f32>,
    /// The quota as it is shown, on its way to where it stands.
    fill: Option<f32>,
}

/// Build the parts once the finale's row is here.
#[allow(clippy::too_many_arguments)]
pub fn spawn(
    mut commands: Commands,
    crown: Res<Crown>,
    world: Res<WorldId>,
    fx: Res<Fx>,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    drawn: Query<(), With<Shaft>>,
) {
    if crown.show.is_none() || !drawn.is_empty() {
        return;
    }
    let sheet = materials
        .get(&fx.glow_mat)
        .and_then(|m| m.base_color_texture.clone())
        .unwrap_or_default();
    let shaft = materials.add(light_material(images.add(beam_image()), [0.0; 3]));
    let halo = materials.add(light_material(sheet, [0.0; 3]));
    let light = || {
        (
            WorldEntity,
            Visibility::Hidden,
            // Turned after the visibility pass (`gate_fx::aim`), so bounds lag.
            NoFrustumCulling,
            NotShadowCaster,
        )
    };
    commands.spawn((
        light(),
        Shaft,
        Beam {
            from: crown.pad,
            dir: Vec3::Y,
        },
        Mesh3d(meshes.add(beam_mesh(SHAFT_LEN_M, SHAFT_W[0], SHAFT_W[1], 0.9, 1.3))),
        MeshMaterial3d(shaft.clone()),
        Transform::from_translation(crown.pad),
    ));
    commands.spawn((
        light(),
        Foot,
        Halo,
        Mesh3d(meshes.add(halo_mesh(HALO_M))),
        MeshMaterial3d(halo.clone()),
        Transform::from_translation(crown.pad),
    ));
    // Seen through any weather, as the shaft is: they are light by then.
    let ring = materials.add(StandardMaterial {
        fog_enabled: false,
        ..super::lore::worn_gold()
    });
    for (i, r) in RINGS.into_iter().enumerate() {
        commands.spawn((
            WorldEntity,
            Ring { i, turned: 0.0 },
            Mesh3d(
                meshes.add(
                    Torus::new(r - TUBE_M, r + TUBE_M)
                        .mesh()
                        .major_resolution(72),
                ),
            ),
            MeshMaterial3d(ring.clone()),
            Transform::from_translation(crown.pad),
            NoFrustumCulling,
        ));
    }
    let strips = core::array::from_fn(|_| {
        materials.add(StandardMaterial {
            unlit: true,
            fog_enabled: false,
            ..default()
        })
    });
    let bar = meshes.add(Cuboid::from_length(1.0));
    commands
        .spawn((
            WorldEntity,
            ziggurat::transform(&world.haven.ziggurat),
            Visibility::default(),
        ))
        .with_children(|c| {
            for (k, m) in strips.iter().enumerate() {
                for run in runs(k) {
                    c.spawn((
                        run,
                        Mesh3d(bar.clone()),
                        MeshMaterial3d(m.clone()),
                        Transform::default(),
                        Visibility::Hidden,
                        NotShadowCaster,
                    ));
                }
            }
        });
    let turn = ziggurat::transform(&world.haven.ziggurat).rotation;
    for (at, lumens, range) in LAMPS {
        commands.spawn((
            WorldEntity,
            Lamp(lumens),
            PointLight {
                color: PAD_LIGHT,
                intensity: 0.0,
                range,
                shadows_enabled: false,
                ..default()
            },
            Transform::from_translation(crown.pad + turn * at),
        ));
    }
    commands.insert_resource(CrownFx {
        shaft,
        halo,
        ring,
        strips,
        seams: None,
        fill: None,
    });
}

fn see(vis: &mut Visibility, on: bool) {
    let want = if on {
        Visibility::Visible
    } else {
        Visibility::Hidden
    };
    if *vis != want {
        *vis = want;
    }
}

/// `[r, g, b]` at `k`, written only when it moves enough to see.
fn tint(
    materials: &mut Assets<StandardMaterial>,
    h: &Handle<StandardMaterial>,
    rgb: [f32; 3],
    k: f32,
) {
    let want = LinearRgba::rgb(rgb[0] * k, rgb[1] * k, rgb[2] * k);
    let was = materials.get(h).map(|m| m.base_color.to_linear().red);
    if was.is_some_and(|w| (w - want.red).abs() > 0.004 * want.red.max(0.05)) {
        if let Some(m) = materials.get_mut(h) {
            m.base_color = Color::LinearRgba(want);
        }
    }
}

/// Every part, to where the show has it.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn drive(
    crown: Res<Crown>,
    fx: Option<ResMut<CrownFx>>,
    seams: Option<Res<Seams>>,
    weather: Res<WeatherNow>,
    gain: Res<FlameGain>,
    eye: Res<Eye>,
    time: Res<Time>,
    mut pools: ResMut<Fx>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut shaft: Query<
        (&mut Beam, &mut Transform, &mut Visibility),
        (With<Shaft>, Without<Foot>, Without<Ring>, Without<Strip>),
    >,
    mut foot: Query<(&mut Transform, &mut Visibility), (With<Foot>, Without<Ring>, Without<Strip>)>,
    mut rings: Query<(&mut Ring, &mut Transform, &mut Visibility), Without<Strip>>,
    mut strips: Query<(&Strip, &mut Transform, &mut Visibility)>,
    mut lamps: Query<(&Lamp, &mut PointLight)>,
) {
    let (Some(mut fx), Some(mut s)) = (fx, crown.show) else {
        return;
    };
    let dt = time.delta_secs();
    // A deposit is seen arriving; a client's first look is where it stands.
    let was = fx.fill.unwrap_or(s.fill);
    s.fill = was + (s.fill - was) * (1.0 - (-dt * 1.5).exp());
    fx.fill = Some(s.fill);

    let day = 1.0 + (DAY_GAIN - 1.0) * weather.sun_lux;
    let beam = s.shaft();
    if let Ok((mut b, mut at, mut vis)) = shaft.single_mut() {
        see(&mut vis, beam.is_some());
        if let Some(beam) = beam {
            b.from = crown.pad + Vec3::Y * beam.foot;
            at.scale = Vec3::new(beam.wide, 1.0, 1.0);
            tint(&mut materials, &fx.shaft, SHAFT_RGB, beam.k * day);
        }
    }
    if let Ok((mut at, mut vis)) = foot.single_mut() {
        see(&mut vis, beam.is_some());
        if let Some(beam) = beam {
            at.translation = crown.pad + Vec3::Y * beam.foot;
            at.scale = Vec3::splat(beam.wide * (1.0 + 0.006 * s.climb()));
            tint(
                &mut materials,
                &fx.halo,
                SHAFT_RGB,
                0.35 * beam.k.min(2.0) * day,
            );
        }
    }
    for (mut r, mut at, mut vis) in &mut rings {
        let pose = s.ring(r.i);
        see(&mut vis, pose.is_some());
        let Some(p) = pose else { continue };
        let way = if r.i % 2 == 0 { 1.0 } else { -1.0 };
        r.turned += dt * way * p.spin * (1.0 + 0.45 * r.i as f32);
        // Flat on the pad, then each onto its own axis: the outermost
        // upright, the next across it, the last between.
        let open = Quat::from_rotation_y(r.i as f32 * 1.1)
            * Quat::from_rotation_x(core::f32::consts::FRAC_PI_2 - 0.5 * r.i as f32);
        *at = Transform {
            translation: crown.pad + Vec3::Y * p.y,
            rotation: Quat::from_rotation_y(r.turned) * Quat::IDENTITY.slerp(open, p.open),
            scale: Vec3::splat(p.scale),
        };
        if r.i == 0 {
            let want = LinearRgba::rgb(RING_GLOW[0], RING_GLOW[1], RING_GLOW[2]) * p.glow;
            let moved = materials
                .get(&fx.ring)
                .is_some_and(|m| (m.emissive.red - want.red).abs() > 0.01);
            if moved {
                if let Some(m) = materials.get_mut(&fx.ring) {
                    m.emissive = want;
                }
            }
        }
    }
    for (run, mut at, mut vis) in &mut strips {
        let (lit, k) = s.strip(run.terrace);
        let to = run.at(lit).filter(|_| k > 0.01);
        see(&mut vis, to.is_some());
        if let Some(to) = to {
            if *at != to {
                *at = to;
            }
        }
    }
    for (k, h) in fx.strips.iter().enumerate() {
        tint(&mut materials, h, STRIP_RGB, s.strip(k).1 * day);
    }
    let glow = s.seams();
    if let Some(seams) = seams {
        // Every handle on a change, and the dressing's when it comes in.
        if seams.is_changed() || fx.seams.is_none_or(|a| (a - glow).abs() > 0.005) {
            fx.seams = Some(glow);
            for (h, made) in &seams.0 {
                if let Some(m) = materials.get_mut(h) {
                    m.emissive = *made * glow;
                }
            }
        }
    }
    for (lamp, mut l) in &mut lamps {
        let want = lamp.0 * gain.0 * s.pad();
        if (l.intensity - want).abs() > 0.004 * want.max(1.0) {
            l.intensity = want;
        }
    }
    if eye.pos.distance(crown.pad) < SPARKS_SEEN_M {
        throw(&mut pools, crown.pad, &s, dt.min(0.1));
    }
}

/// How many of a `rate`-per-second stream fall in `dt`.
fn count(pool: &mut Pool, rate: f32, dt: f32) -> usize {
    let x = rate * dt;
    let whole = x.floor();
    whole as usize + usize::from(pool.roll() < x - whole)
}

/// The sparks drawn up off the pad, and the dust its going rolls off it.
fn throw(fx: &mut Fx, pad: Vec3, s: &Show, dt: f32) {
    let glow = &mut fx.glow;
    for _ in 0..count(glow, SPARKS * s.pad(), dt) {
        let a = glow.roll() * core::f32::consts::TAU;
        let r = 1.5 + 6.0 * glow.roll().sqrt();
        let life = 1.6 + 1.4 * glow.roll();
        let rise = 1.4 + 2.2 * glow.roll() * s.pad();
        let out = Vec3::new(a.cos(), 0.0, a.sin());
        glow.spawn(Particle {
            left: life,
            life,
            pos: (pad + out * r + Vec3::Y * 0.1).into(),
            // In toward the shaft and round it as they climb.
            vel: (out * (-0.45 * r / life) + out.cross(Vec3::Y) * 0.7 + Vec3::Y * rise).into(),
            size0: 0.022,
            size1: 0.008,
            c0: [3.2, 2.2, 0.9, 1.0],
            c1: [1.6, 0.8, 0.2, 0.0],
            gravity: -0.5,
            drag: 0.1,
            cell: atlas::GLOW,
            ..Particle::default()
        });
    }
    if s.climb() <= 0.0 || s.t > 0.5 {
        return;
    }
    let soft = &mut fx.soft;
    for _ in 0..count(soft, DUST, dt) {
        let a = soft.roll() * core::f32::consts::TAU;
        let out = Vec3::new(a.cos(), 0.0, a.sin());
        let life = 2.0 + 1.6 * soft.roll();
        let tone = 0.30 + 0.12 * soft.roll();
        let cell = atlas::PUFF + ((soft.roll() * 3.0) as u8).min(2);
        let up = 0.6 + 0.6 * soft.roll();
        let vel = out * (9.0 + 7.0 * soft.roll()) + Vec3::Y * (0.4 + soft.roll());
        let roll = soft.roll() * core::f32::consts::TAU;
        let spin = soft.signed() * 0.8;
        soft.spawn(Particle {
            left: life,
            life,
            pos: (pad + out * 1.6 + Vec3::Y * up).into(),
            vel: vel.into(),
            size0: 0.7,
            size1: 2.2,
            c0: [tone, tone * 0.9, tone * 0.75, 0.13],
            c1: [tone, tone * 0.9, tone * 0.75, 0.0],
            gravity: 0.3,
            drag: 1.3,
            roll,
            spin,
            cell,
            ..Particle::default()
        });
    }
}

/// The white over the screen of a player it took.
#[derive(Component)]
pub struct White;

/// Raise the white, fade it, and keep its node only while it shows.
pub fn white(
    mut commands: Commands,
    crown: Res<Crown>,
    mut q: Query<(Entity, &mut BackgroundColor), With<White>>,
) {
    let k = crown
        .show
        .filter(|s| crown.aboard() && s.holds())
        .map_or(0.0, |s| s.white(crate::ui::streamer::on()));
    let ink = Color::srgba(1.0, 0.98, 0.93, k);
    match (k > 0.0, q.single_mut().ok()) {
        (false, Some((e, _))) => commands.entity(e).despawn(),
        (true, Some((_, mut bg))) => bg.0 = ink,
        (true, None) => {
            commands.spawn((
                WorldEntity,
                White,
                Node {
                    position_type: PositionType::Absolute,
                    width: Val::Percent(100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                BackgroundColor(ink),
                // Under the HUD, whose card says what happened.
                ZIndex(-1),
                Pickable::IGNORE,
            ));
        }
        (false, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::limits::TICK_HZ;
    use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
    use sim_core::works::{ACT_FINALE, WORK_LIT};

    const HOUR: u64 = 500_000;

    /// A client standing `up` metres over the ziggurat's floor at its middle
    /// on an island whose crown went `t` seconds ago, with one other body
    /// there and one at the foot of the stairs.
    fn island(up: f32, t: f64) -> Box<ClientCore> {
        let mut core = Box::new(ClientCore::new(1, 20_260_731, 0));
        let z = core.haven().ziggurat;
        assert!(z.live);
        core.arc.count = 1;
        let w = &mut core.arc.works[0];
        (w.known, w.synced, w.state) = (true, true, WORK_LIT);
        w.def.act = ACT_FINALE;
        w.def.ends = true;
        w.def.fallback_at = HOUR;
        w.def.spot.site = SITE_ZIGGURAT;
        w.def.spot.y_cm = 2_500;
        core.clock.server_est = HOUR as f64 + t * TICK_HZ as f64;
        let q = |v: f32, q: f32| (v / q) as i32;
        core.predict.started = true;
        core.predict.body.qx = q(z.x, POS_XZ_Q);
        core.predict.body.qy = q(z.floor_y + up, POS_Y_Q);
        core.predict.body.qz = q(z.z, POS_XZ_Q);
        for (id, up) in [(7, 25.0), (8, 0.0)] {
            push(&mut core, id, up, 0, false);
        }
        core
    }

    /// The server's word for body `id`, `up` metres over the floor, `ticks`
    /// after the hour.
    fn push(core: &mut ClientCore, id: u32, up: f32, ticks: u32, dead: bool) {
        let z = core.haven().ziggurat;
        let e = protocol::EntityState {
            id,
            qx: ((z.x + 2.0) / POS_XZ_Q) as i32,
            qy: ((z.floor_y + up) / POS_Y_Q) as i32,
            qz: (z.z / POS_XZ_Q) as i32,
            dead,
            ..Default::default()
        };
        core.interp.push(HOUR as u32 + ticks, &e);
    }

    fn after(core: &mut ClientCore, crown: &mut Crown, t: f64) {
        core.clock.server_est = HOUR as f64 + t * TICK_HZ as f64;
        crown.read(core);
    }

    #[test]
    fn it_takes_who_is_on_the_pad_at_its_hour_and_holds_them_to_the_end() {
        for joined in [0.0, 5.0] {
            let mut core = island(25.0, joined);
            let mut crown = Crown::default();
            crown.read(&core);
            assert_eq!(crown.ride(), crown.show.map(|s| s.climb()));
            assert!(crown.aboard(), "looked {joined} s after");
            assert_eq!(crown.lift(7), crown.ride(), "they go up together");
            assert_eq!(crown.lift(8), None);
            after(&mut core, &mut crown, 74.0);
            assert!(crown.ride().is_some_and(|m| m > 3_000.0));
            // The end that never came lets go.
            after(&mut core, &mut crown, 95.0);
            assert_eq!((crown.ride(), crown.lift(7)), (None, None));
        }
        // From the foot: they rise, and are gone from sight.
        let mut core = island(0.0, 0.0);
        let mut crown = Crown::default();
        crown.read(&core);
        assert_eq!(crown.ride(), None);
        after(&mut core, &mut crown, 5.0);
        assert!(crown.lift(7).is_some_and(|m| m > 10.0 && m < 40.0));
        after(&mut core, &mut crown, 13.0);
        assert_eq!(crown.lift(7), Some(f32::INFINITY));
        // Onto the pad after its hour, or far too late to have been there.
        core.predict.body = island(25.0, 0.0).predict.body;
        after(&mut core, &mut crown, 14.0);
        assert_eq!(crown.ride(), None);
        let mut late = Crown::default();
        late.read(&core);
        assert_eq!((late.ride(), late.lift(7)), (None, None));
        // Killed on the way: the view comes back to the body.
        let mut core = island(25.0, 1.0);
        let mut crown = Crown::default();
        crown.read(&core);
        core.dead = true;
        after(&mut core, &mut crown, 2.0);
        assert_eq!(crown.ride(), None);
        // No wipe posted: it goes alone.
        let mut core = island(25.0, 0.0);
        core.arc.works[0].def.ends = false;
        let mut crown = Crown::default();
        crown.read(&core);
        assert!(crown.show.is_some() && crown.ride().is_none() && crown.lift(7).is_none());
    }

    /// A body it took is the crown's only while it lies there alive: killed
    /// and awake again, or walked off, it is a player anyone can see.
    #[test]
    fn a_taken_body_that_leaves_the_pad_is_seen_again() {
        for killed in [true, false] {
            let mut core = island(0.0, 0.0);
            let mut crown = Crown::default();
            crown.read(&core);
            push(&mut core, 7, 25.0, 5 * TICK_HZ, false);
            after(&mut core, &mut crown, 6.0);
            assert!(crown.lift(7).is_some(), "still up there");
            if killed {
                push(&mut core, 7, 25.0, 7 * TICK_HZ, true);
                after(&mut core, &mut crown, 8.0);
                assert_eq!(crown.lift(7), None, "dead on the pad");
            }
            push(&mut core, 7, 0.0, 9 * TICK_HZ, false);
            for t in [10.0, 13.0, 74.0] {
                after(&mut core, &mut crown, t);
                assert_eq!(crown.lift(7), None, "{t} s, killed: {killed}");
            }
            // Back up there: it went without them.
            push(&mut core, 7, 25.0, 75 * TICK_HZ, false);
            after(&mut core, &mut crown, 76.0);
            assert_eq!(crown.lift(7), None);
        }
    }

    /// The death screen covers the card, so the card waits for it.
    #[test]
    fn a_player_dead_at_the_hour_is_told_when_they_wake() {
        let mut core = island(0.0, -3.0);
        let mut crown = Crown::default();
        let title = |c: &Crown, core: &ClientCore| c.card(core).map(|c| c.1);
        core.dead = true;
        for i in -30..100 {
            after(&mut core, &mut crown, i as f64 / 10.0);
            assert_eq!(title(&crown, &core), None);
        }
        core.dead = false;
        for t in [10.0, 15.0] {
            after(&mut core, &mut crown, t);
            assert_eq!(title(&crown, &core), Some("IT WENT WITHOUT YOU"), "{t}");
        }
        after(&mut core, &mut crown, 16.5);
        assert_eq!(title(&crown, &core), None);
        // Said once: dying after it does not bring it back.
        core.dead = true;
        after(&mut core, &mut crown, 20.0);
        core.dead = false;
        after(&mut core, &mut crown, 21.0);
        assert_eq!(title(&crown, &core), None);
    }

    /// A strip grows from the stairs, turns both corners and closes at the
    /// back, on the terrace's own faces.
    #[test]
    fn a_strip_runs_round_its_terrace_and_closes() {
        for (k, &h) in TERRACE_HALF.iter().enumerate() {
            let y = 5.0 * k as f32 + 4.72;
            let lit = |f: f32| runs(k).filter_map(|r| r.at(f)).collect::<Vec<_>>();
            assert!(lit(0.0).is_empty());
            assert_eq!(lit(0.1).len(), 2, "both sides of the stairs");
            let all = lit(1.0);
            assert_eq!(all.len(), 6);
            let long: f32 = all
                .iter()
                .map(|t| t.scale.x.max(t.scale.z) - STRIP_D_M)
                .sum();
            assert!((long - 2.0 * round_m(h)).abs() < 1e-2, "{long}");
            for t in &all {
                let p = t.translation;
                assert!((p.y - y).abs() < 1e-3);
                assert!(t.scale.x.min(t.scale.z) * 0.5 > 0.2, "behind the seam");
                assert!(
                    (p.x.abs().max(p.z.abs()) - h).abs() < 1e-3,
                    "off its face: {p}"
                );
            }
            // The faces are the sim's own.
            assert!(sim_core::monument::PARTS
                .iter()
                .any(|p| p.b[0] == -h && p.b[2] == -h && p.b[4] == 5.0 * (k + 1) as f32));
        }
    }
}
