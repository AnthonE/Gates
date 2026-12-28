//! Beacons: the island's announced one-off things, told to everybody. The
//! supply drop is the first: an unmarked plane crosses every hour or so and
//! lets a crate go under a canopy. It lies locked for a couple of minutes
//! where the whole island can see it, then opens for whoever is there.
//!
//! **A called plane** is the same flight to a player's feet ([`call`]): the
//! signal in their hand is spent, and the island is told where, not who.
//!
//! **The coffer** stands on the ziggurat's summit all wipe ([`COFFER_SPOT`]).
//! Anyone up there may force it ([`crack`]): the island is told, it opens a
//! quarter of an hour later for whoever is still standing, then rests
//! ([`SPENT`]). It is dead in act I and on the wipe's last day, when the
//! crown has the summit ([`coffer_wakes`]).
//!
//! **A falling star** comes down some nights while a work holds
//! [`StarDef::unlock`] ([`star_falls`]), where a plane might have dropped a
//! crate. Its record goes out [`STAR_LEAD`] before it lands, for the streak
//! (`client::render::star`); it hurts nobody and is open from the first.
//!
//! **Nothing flies or falls as an entity.** The plane and the falling crate
//! are closed forms of a [`Beacon`] and the tick ([`plane_at`], [`crate_y`]),
//! as a thrown stack is (`grounditem::toss_at`), so the wire carries one
//! small record once and both sides draw the same flight from it.
//!
//! **Its timetable is the tick** ([`departs`]), as a convoy's is, but keyed
//! on the world's secret (`rng::salted`), so neither the minute nor the
//! place can be worked out from the public seed.
//!
//! One slot per kind, [`limits::MAX_BEACONS`]. A slot still in use refuses
//! the next of its kind; nothing is evicted. The crate is no bag until it
//! opens, so a locked one needs no refusal anywhere, and once open it is an
//! ordinary bag anyone may empty ([`SUPPLY_OWNER`]).

use crate::backpack::{BackpackContent, Backpacks, SUPPLY_OWNER};
use crate::build::{Pieces, BUILD_CELL_M};
use crate::collide::ColIndex;
use crate::deploy::Deploys;
use crate::gather::{cell_key, GatherContent, ItemStack, NO_ITEM};
use crate::grounditem;
use crate::limits::{DAY_PHASE_TICKS, DAY_PORTION, DAY_TICKS, INV_SLOTS, MAX_BEACONS, TICK_HZ};
use crate::loot::LootContent;
use crate::movement::{self, POS_XZ_Q, POS_Y_Q};
use crate::occupy::Occupants;
use crate::rng::{cell_hash, salted};
use crate::spot::{self, Spot};
use crate::survival::{
    REFUSE_C_BUSY, REFUSE_C_GROUND, REFUSE_C_LATE, REFUSE_C_SETTLED, REFUSE_C_TOWN,
};
use crate::terrain::{self, Haven, BEACH_MAX_H, ISLAND_SIZE};
use crate::works::{self, WorkDef};
use crate::world::{EventQueue, Player, EV_ARC_DID, EV_ARC_REFUSED, EV_CONSUME_REFUSED};
use crate::yaw_lut::yaw_dir;

/// The scheduled supply drop's slot.
pub const BEACON_PLANE: usize = 0;
/// A plane somebody called.
pub const BEACON_SIGNAL: usize = 1;
/// The ziggurat's coffer's.
pub const BEACON_COFFER: usize = 2;
/// A fallen star's.
pub const BEACON_STAR: usize = 3;
/// How long before a star lands its record is out, ticks.
pub const STAR_LEAD: u64 = 10 * TICK_HZ as u64;

/// Whether slot `i`'s thing is let go from a plane. The rest begin where
/// they lie, at [`Beacon::at`].
pub const fn by_air(i: usize) -> bool {
    i == BEACON_PLANE || i == BEACON_SIGNAL
}

/// Where the coffer stands: the front corner of the summit no broken block
/// takes, off the stairs and clear of the crown's terminal in the middle.
pub const COFFER_SPOT: Spot = Spot {
    site: spot::SITE_ZIGGURAT,
    nth: 0,
    x_cm: 600,
    y_cm: 2500,
    z_cm: -600,
};
/// How near it is forced from.
pub const COFFER_REACH_M: f32 = 2.5;
/// The act it can first be forced in.
pub const COFFER_ACT: u8 = 2;
/// `Command::Arc` op: force the coffer. `target` and `arg` are not read.
pub const OP_CRACK: u8 = 6;
/// [`Beacon::bag`] of a coffer that was emptied and rests: its slot stays
/// taken, and all anybody is told is how long for ([`coffer_cold`]).
pub const SPENT: u32 = u32::MAX;
/// [`coffer_cold`] with no hour to it: too early in the wipe, or its last day.
pub const COFFER_SHUT: u32 = u32::MAX;

/// The plane's speed and height. The height is over every summit measured
/// (178 m on 60 seeds), so it never flies through one.
pub const PLANE_MPS: f32 = 55.0;
pub const PLANE_ALT_M: f32 = 240.0;
/// How fast the crate comes down under its canopy.
pub const FALL_MPS: f32 = 3.0;
/// The two above in `POS_Y_Q` quanta, for [`lands_at`].
const PLANE_ALT_Q: i32 = 24_000;
const FALL_Q: u64 = 300;
/// How far out to sea the plane appears, and is gone again.
pub const PLANE_OUT_M: f32 = 400.0;

/// Where a crate may land: this far in from the square's border, on ground
/// between the beach and this height, no steeper than this.
const EDGE_IN_M: f32 = 400.0;
const LAND_MAX_H: f32 = 120.0;
const LAND_MAX_SLOPE: f32 = 0.35;
/// How far it keeps off the town, the ziggurat, a landmark or a depot.
const SITE_KEEP_M: f32 = 20.0;
/// How many build cells round the point hold nothing anybody built.
const BUILT_KEEP: i32 = 4;
/// Draws before a drop finds nowhere and is skipped. About half of them
/// pass on any seed measured.
const TRIES: i32 = 12;
/// How often a spent slot is looked for, ticks.
const SWEEP_TICKS: u64 = TICK_HZ as u64;
/// How far from its named point a dev drop may land ([`BeaconDef::near`]).
const NEAR_M: f32 = 6.0;

const CH_DROP: u32 = 2200;
const CH_DROP_X: u32 = 2201;
const CH_DROP_Z: u32 = 2202;
const CH_DROP_YAW: u32 = 2203;
const CH_STAR: u32 = 2204;
/// The timetable's channel of the world's salt (`rng::salted`).
const CH_DROP_KEY: u64 = 0x6169_7264_726f_705f;
/// The stars' own.
const CH_STAR_KEY: u64 = 0x6661_6c6c_696e_675f;

/// The baked `[airdrop]` table (`content::bake_beacons`), in ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeaconDef {
    /// The first plane, from tick 0, plus its own jitter.
    pub first: u64,
    /// One plane to the next. 0 disarms the module.
    pub every: u64,
    /// Each is up to this much late, drawn. Under `every`.
    pub jitter: u64,
    /// From touching down to opening.
    pub lock: u64,
    /// How long after opening the mark stays if nobody empties it.
    pub keep: u64,
    /// Fewer awake than this and the plane does not come.
    pub min_awake: u16,
    /// What it pays (`loot::LOOT_*`), and what it pays, `early_rolls` tables
    /// deep, until `until_unlock` is held (`works::holds`).
    pub container: u8,
    pub early_container: u8,
    pub early_rolls: u8,
    pub until_unlock: u8,
    /// Dev only (`shard.toml` `dev_airdrop_s`): land beside this point.
    pub near: Option<(f32, f32)>,
    /// What calls a plane, `NO_ITEM` for nothing, and how long the crate it
    /// brings lies shut.
    pub signal: u16,
    pub signal_lock: u64,
    pub coffer: CofferDef,
    pub star: StarDef,
}

/// The baked `[star]` table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StarDef {
    /// One night in this many has one. 0: none ever.
    pub nights: u32,
    /// Only while this is held (`works::holds`).
    pub unlock: u8,
    pub container: u8,
}

/// The baked `[coffer]` table, in ticks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CofferDef {
    /// From forced to open. 0: this shard's never opens.
    pub count: u64,
    /// From opening until it can be forced again.
    pub rest: u64,
    /// What it pays, `rolls` of the table at once.
    pub container: u8,
    pub rolls: u8,
}

impl BeaconDef {
    pub const INERT: Self = Self {
        first: 0,
        every: 0,
        jitter: 0,
        lock: 0,
        keep: 0,
        min_awake: 0,
        container: 0,
        early_container: 0,
        early_rolls: 0,
        until_unlock: works::NO_UNLOCK,
        near: None,
        signal: NO_ITEM,
        signal_lock: 0,
        coffer: CofferDef {
            count: 0,
            rest: 0,
            container: 0,
            rolls: 0,
        },
        star: StarDef {
            nights: 0,
            unlock: works::NO_UNLOCK,
            container: 0,
        },
    };
}

/// One announced thing: when it is let go, when it opens, where it lies
/// (body quanta) and the plane's heading. `at == 0` is an empty slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Beacon {
    pub at: u64,
    pub opens_at: u64,
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub yaw: u8,
    /// The bag it opened into, 0 while it is shut, [`SPENT`] at rest.
    pub bag: u32,
}

/// A beacon in a world save.
pub const BEACON_BYTES: usize = 8 + 8 + 4 * 3 + 1 + 4;

impl Beacon {
    pub fn live(&self) -> bool {
        self.at != 0
    }

    /// Whether the island hears of it: a coffer at rest is only a clock.
    pub fn told(&self) -> bool {
        self.live() && self.bag != SPENT
    }

    /// Where it lies, metres.
    pub fn pos(&self) -> (f32, f32, f32) {
        (
            self.qx as f32 * POS_XZ_Q,
            self.qy as f32 * POS_Y_Q,
            self.qz as f32 * POS_XZ_Q,
        )
    }

    pub fn to_bytes(&self) -> [u8; BEACON_BYTES] {
        let mut b = [0u8; BEACON_BYTES];
        b[0..8].copy_from_slice(&self.at.to_le_bytes());
        b[8..16].copy_from_slice(&self.opens_at.to_le_bytes());
        b[16..20].copy_from_slice(&self.qx.to_le_bytes());
        b[20..24].copy_from_slice(&self.qy.to_le_bytes());
        b[24..28].copy_from_slice(&self.qz.to_le_bytes());
        b[28] = self.yaw;
        b[29..33].copy_from_slice(&self.bag.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; BEACON_BYTES]) -> Self {
        let u64_at = |i: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&b[i..i + 8]);
            u64::from_le_bytes(w)
        };
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        Self {
            at: u64_at(0),
            opens_at: u64_at(8),
            qx: u32_at(16) as i32,
            qy: u32_at(20) as i32,
            qz: u32_at(24) as i32,
            yaw: b[28],
            bag: u32_at(29),
        }
    }

    /// Whether a saved record is one this module could have written: on the
    /// island, in the wire's window, and opening no sooner than it began. The
    /// wire refuses anything else, so a corrupt save would mute the slot.
    pub fn sane(&self) -> bool {
        let edge = (ISLAND_SIZE / POS_XZ_Q) as i32;
        *self == Self::default()
            || (self.live()
                && (0..edge).contains(&self.qx)
                && (0..edge).contains(&self.qz)
                && (0..crate::heli::Y_CEIL_Q).contains(&self.qy)
                && self.opens_at >= self.at)
    }
}

/// The slots, one per kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Beacons {
    pub b: [Beacon; MAX_BEACONS],
}

/// The tick slot `i`'s thing is where it lies: a crate's touching down.
pub fn lands_at(i: usize, b: &Beacon) -> u64 {
    if !by_air(i) {
        return b.at;
    }
    let drop_q = (PLANE_ALT_Q - b.qy).max(0) as u64;
    b.at + (drop_q * TICK_HZ as u64).div_ceil(FALL_Q)
}

/// How far back and ahead of (`x`, `z`) the heading `yaw` leaves the island
/// square, metres, [`PLANE_OUT_M`] of sea past it included.
fn span(x: f32, z: f32, yaw: u8) -> (f32, f32) {
    let (dx, dz) = yaw_dir((yaw as u16) << 8);
    let (mut back, mut ahead) = (f32::MAX, f32::MAX);
    for (p, d) in [(x, dx), (z, dz)] {
        // Along an axis it never leaves by.
        if d * d < 1e-6 {
            continue;
        }
        let (a, b) = (p / d, (p - ISLAND_SIZE) / d);
        back = back.min(a.max(b));
        ahead = ahead.min(-a.min(b));
    }
    (back + PLANE_OUT_M, ahead + PLANE_OUT_M)
}

/// Where slot `i`'s plane is at `tick` (fractions welcome, for a client's clock):
/// (x, y, z). It is over the landing point at `at`. `None` while it is not
/// in the air.
pub fn plane_at(i: usize, b: &Beacon, tick: f64) -> Option<(f32, f32, f32)> {
    if !b.live() || !by_air(i) {
        return None;
    }
    let (x, _, z) = b.pos();
    let s = (tick - b.at as f64) as f32 * (PLANE_MPS / TICK_HZ as f32);
    let (back, ahead) = span(x, z, b.yaw);
    if s < -back || s > ahead {
        return None;
    }
    let (dx, dz) = yaw_dir((b.yaw as u16) << 8);
    Some((x + dx * s, PLANE_ALT_M, z + dz * s))
}

/// The crate's height at `tick`: falling, then lying. `None` until the plane
/// lets it go.
pub fn crate_y(b: &Beacon, tick: f64) -> Option<f32> {
    let t = tick - b.at as f64;
    if !b.live() || t < 0.0 {
        return None;
    }
    let y = PLANE_ALT_M - t as f32 * (FALL_MPS / TICK_HZ as f32);
    Some(y.max(b.qy as f32 * POS_Y_Q))
}

/// The key every draw of the timetable takes.
fn key(seed: u64, salt: u64) -> u64 {
    salted(seed, salt, CH_DROP_KEY)
}

/// The plane number `tick` sends, if it is a departure tick.
pub fn departs(def: &BeaconDef, seed: u64, salt: u64, tick: u64) -> Option<u64> {
    if def.every == 0 {
        return None;
    }
    let since = tick.checked_sub(def.first)?;
    let n = since / def.every;
    let late = if def.jitter == 0 {
        0
    } else {
        cell_hash(key(seed, salt), n as i32, 0, CH_DROP) % def.jitter
    };
    (since % def.every == late).then_some(n)
}

/// The night whose star is [`STAR_LEAD`] from landing at `day`, a tick of
/// the day clock (`weather::day_tick`): one draw a night, its moment in the
/// night's middle half.
pub fn star_falls(def: &StarDef, seed: u64, salt: u64, day: u64) -> Option<u64> {
    if def.nights == 0 {
        return None;
    }
    let t = day + DAY_PHASE_TICKS;
    let (n, into) = (t / DAY_TICKS, t % DAY_TICKS);
    let dusk = (DAY_PORTION * DAY_TICKS as f32) as u64;
    let night = DAY_TICKS - dusk;
    if into < dusk {
        return None;
    }
    let h = cell_hash(salted(seed, salt, CH_STAR_KEY), n as i32, 0, CH_STAR);
    let lands = dusk + night / 4 + (h >> 32) % (night / 2);
    (h.is_multiple_of(def.nights as u64) && into + STAR_LEAD == lands).then_some(n)
}

/// Whether the island itself lets a crate land here: dry, level, no higher
/// than the wire carries, and off every authored site.
pub fn ground_takes(seed: u64, haven: &Haven, x: f32, z: f32) -> bool {
    let g = terrain::ground(seed, haven, x, z);
    g > BEACH_MAX_H
        && g <= LAND_MAX_H
        && terrain::ground_slope(seed, haven, x, z) <= LAND_MAX_SLOPE
        && !terrain::in_haven(haven, x, z)
        && !terrain::build_reserved(haven, x, z, SITE_KEEP_M)
}

/// Whether anything is built within [`BUILT_KEEP`] cells of (`x`, `z`).
fn built_near(pieces: &Pieces, x: f32, z: f32) -> bool {
    let (cx, cz) = ((x / BUILD_CELL_M) as i32, (z / BUILD_CELL_M) as i32);
    (cx - BUILT_KEEP..=cx + BUILT_KEEP).any(|i| {
        (cz - BUILT_KEEP..=cz + BUILT_KEEP)
            .any(|j| i >= 0 && j >= 0 && crate::claim::built(pieces, i as u16, j as u16))
    })
}

/// Whether anybody has built, or claimed ground, too near to (`x`, `z`).
fn settled(pieces: &Pieces, deploys: &Deploys, x: f32, z: f32) -> bool {
    built_near(pieces, x, z) || crate::claim::any_claim(pieces, deploys, x, z)
}

/// A plane that sets out at `tick` for (`qx`, `qy`, `qz`) along `yaw`, its
/// crate to lie shut for `lock`.
fn sent(tick: u64, (qx, qy, qz): (i32, i32, i32), yaw: u8, lock: u64) -> Beacon {
    let (back, _) = span(qx as f32 * POS_XZ_Q, qz as f32 * POS_XZ_Q, yaw);
    let mut b = Beacon {
        at: tick + (back / PLANE_MPS * TICK_HZ as f32) as u64 + 1,
        qx,
        qy,
        qz,
        yaw,
        ..Beacon::default()
    };
    b.opens_at = lands_at(BEACON_PLANE, &b) + lock;
    b
}

/// Set off the signal in `p`'s slot `inv`, at their feet: a plane sets out
/// for there. Refused, and kept, while another called crate is about, in the
/// town, by anything built or on ground somebody else holds, where a crate
/// cannot lie, and once it would not open before the island is `over`
/// (`survival::REFUSE_C_*`).
#[allow(clippy::too_many_arguments)]
pub fn call(
    seed: u64,
    salt: u64,
    haven: &Haven,
    tick: u64,
    over: u64,
    def: &BeaconDef,
    p: &mut Player,
    inv: usize,
    pieces: &Pieces,
    deploys: &Deploys,
    occ: &mut Occupants,
    slot: &mut Beacon,
    events: &mut EventQueue,
) {
    let (x, feet, z) = (
        p.body.qx as f32 * POS_XZ_Q,
        p.body.qy as f32 * POS_Y_Q,
        p.body.qz as f32 * POS_XZ_Q,
    );
    let ground = if slot.live() {
        Err(REFUSE_C_BUSY)
    } else if crate::town::safe(&haven.town, x, z) {
        Err(REFUSE_C_TOWN)
    } else if built_near(pieces, x, z) || crate::claim::foreign_claim(pieces, deploys, x, z, p.id) {
        Err(REFUSE_C_SETTLED)
    } else if ground_takes(seed, haven, x, z) {
        grounditem::rest_at(seed, haven, pieces.cols(), occ, x, feet + 0.5, z)
            .ok_or(REFUSE_C_GROUND)
    } else {
        Err(REFUSE_C_GROUND)
    };
    let yaw = cell_hash(key(seed, salt), tick as i32, p.id as i32, CH_DROP_YAW) as u8;
    match ground.map(|at| sent(tick, at, yaw, def.signal_lock)) {
        Ok(b) if b.opens_at >= over => {
            events.push(EV_CONSUME_REFUSED, p.id, REFUSE_C_LATE, 0);
        }
        Ok(b) if b.sane() => {
            *slot = b;
            p.inv[inv].count -= 1;
            if p.inv[inv].count == 0 {
                p.inv[inv] = ItemStack::default();
            }
        }
        Ok(_) => events.push(EV_CONSUME_REFUSED, p.id, REFUSE_C_GROUND, 0),
        Err(why) => events.push(EV_CONSUME_REFUSED, p.id, why, 0),
    }
}

/// Slot `i`'s thing at (`x`, `z`), let go at `at`: `shard.toml`'s
/// `dev_signal_s` and `dev_star_s`, which ask nothing of the ground.
pub fn staged(
    seed: u64,
    haven: &Haven,
    def: &BeaconDef,
    i: usize,
    at: u64,
    x: f32,
    z: f32,
) -> Beacon {
    let mut b = Beacon {
        at: at.max(1),
        qx: movement::quant_xz(x),
        qy: movement::quant_y(terrain::ground(seed, haven, x, z)),
        qz: movement::quant_xz(z),
        ..Beacon::default()
    };
    b.opens_at = lands_at(i, &b) + if by_air(i) { def.signal_lock } else { 0 };
    b
}

/// Where plane `n` lets its crate go, body quanta, or `None` when no draw
/// found ground that takes it.
#[allow(clippy::too_many_arguments)]
fn landing(
    seed: u64,
    haven: &Haven,
    def: &BeaconDef,
    key: u64,
    n: u64,
    pieces: &Pieces,
    deploys: &Deploys,
    occ: &mut Occupants,
) -> Option<(i32, i32, i32)> {
    for t in 0..TRIES {
        let unit = |ch: u32| (cell_hash(key, n as i32, t, ch) >> 40) as f32 / (1u32 << 24) as f32;
        let (u, v) = (unit(CH_DROP_X), unit(CH_DROP_Z));
        let (x, z) = match def.near {
            Some((nx, nz)) => (nx + (u * 2.0 - 1.0) * NEAR_M, nz + (v * 2.0 - 1.0) * NEAR_M),
            None => {
                let wide = ISLAND_SIZE - 2.0 * EDGE_IN_M;
                (EDGE_IN_M + u * wide, EDGE_IN_M + v * wide)
            }
        };
        if !ground_takes(seed, haven, x, z) || settled(pieces, deploys, x, z) {
            continue;
        }
        let g = terrain::ground(seed, haven, x, z);
        if occ.blocks(seed, x, z, g) {
            continue;
        }
        if let Some(at) = grounditem::rest_at(seed, haven, pieces.cols(), occ, x, g, z) {
            return Some(at);
        }
    }
    None
}

/// One tick of the slots: send a plane on its minute, open what is due, and
/// clear what is spent. `secret` is `World::secret_seed`, which the loot is
/// rolled on, `day` the day clock's tick, and `over` the island's last: no
/// plane sets out with a crate that would not open before it.
#[allow(clippy::too_many_arguments)]
pub fn step(
    seed: u64,
    salt: u64,
    secret: u64,
    haven: &Haven,
    tick: u64,
    over: u64,
    day: u64,
    def: &BeaconDef,
    loot: &LootContent,
    gather: &GatherContent,
    bc: &BackpackContent,
    unlocks: u32,
    players: &[Player],
    pieces: &Pieces,
    deploys: &Deploys,
    occ: &mut Occupants,
    beacons: &mut Beacons,
    bags: &mut Backpacks,
    events: &mut EventQueue,
) {
    if let Some(n) = departs(def, seed, salt, tick) {
        let awake = |p: &&Player| p.active && !p.sleeping && !p.dead;
        let slot = &mut beacons.b[BEACON_PLANE];
        if !slot.live() && players.iter().filter(awake).count() >= def.min_awake as usize {
            let key = key(seed, salt);
            if let Some(at) = landing(seed, haven, def, key, n, pieces, deploys, occ) {
                let yaw = cell_hash(key, n as i32, 0, CH_DROP_YAW) as u8;
                let b = sent(tick, at, yaw, def.lock);
                if b.opens_at < over {
                    *slot = b;
                }
            }
        }
    }
    let star = &mut beacons.b[BEACON_STAR];
    if !star.live() && works::holds(unlocks, def.star.unlock) {
        if let Some(n) = star_falls(&def.star, seed, salt, day) {
            let key = salted(seed, salt, CH_STAR_KEY);
            if let Some((qx, qy, qz)) = landing(seed, haven, def, key, n, pieces, deploys, occ) {
                *star = Beacon {
                    at: tick + STAR_LEAD,
                    opens_at: tick + STAR_LEAD,
                    qx,
                    qy,
                    qz,
                    yaw: cell_hash(key, n as i32, 0, CH_DROP_YAW) as u8,
                    bag: 0,
                };
            }
        }
    }
    let early = !works::holds(unlocks, def.until_unlock);
    for (i, b) in beacons.b.iter_mut().enumerate().filter(|(_, b)| b.live()) {
        let sweep = tick.is_multiple_of(SWEEP_TICKS);
        if b.bag == SPENT {
            if sweep && tick >= b.opens_at + def.coffer.rest {
                *b = Beacon::default();
            }
            continue;
        }
        let pays = match i {
            BEACON_COFFER => (def.coffer.container, def.coffer.rolls),
            BEACON_STAR => (def.star.container, 1),
            _ if early => (def.early_container, def.early_rolls),
            _ => (def.container, 1),
        };
        if b.bag == 0 && tick >= b.opens_at {
            open(
                seed, secret, haven, tick, pays, loot, gather, bc, pieces, occ, b, bags, events,
            );
        }
        if !sweep || b.bag == 0 {
            continue;
        }
        // The coffer's mark and a star's stay while their bags do: a client
        // knows whose a bag is by the mark over it.
        let stale = by_air(i) && tick >= b.opens_at + def.keep;
        if stale || bags.find(b.bag).is_none() {
            if i == BEACON_COFFER {
                b.bag = SPENT;
            } else {
                *b = Beacon::default();
            }
        }
    }
}

/// Whether the coffer may count from tick `from` to tick `to`: once act II
/// has begun, and not into the last day of `finale` (`works::ACT_FINALE`),
/// when the crown has the summit.
fn coffer_wakes(act: u8, finale: Option<&WorkDef>, from: u64, to: u64) -> bool {
    act >= COFFER_ACT
        && finale.is_none_or(|d| to < d.opens_at || (from >= d.fallback_at && !d.ends))
}

/// The tick an idle coffer can next be forced, [`COFFER_SHUT`] when none is
/// known, or 0 while [`crack`] would take: what a client's prompt goes by.
pub fn coffer_cold(
    def: &CofferDef,
    act: u8,
    finale: Option<&WorkDef>,
    slot: &Beacon,
    tick: u64,
) -> u32 {
    let from = if slot.bag == SPENT {
        tick.max(slot.opens_at + def.rest)
    } else {
        tick
    };
    if def.count == 0 || !coffer_wakes(act, finale, from, from + def.count) {
        COFFER_SHUT
    } else if from > tick {
        from as u32
    } else {
        0
    }
}

/// The coffer forced at `tick`, to open `count` ticks on. `None` on an
/// island with no ziggurat.
pub fn coffer(haven: &Haven, tick: u64, count: u64) -> Option<Beacon> {
    let (x, y, z) = spot::world(haven, &COFFER_SPOT)?;
    let at = tick.max(1);
    let b = Beacon {
        at,
        opens_at: at + count,
        qx: movement::quant_xz(x),
        qy: movement::quant_y(y),
        qz: movement::quant_xz(z),
        ..Beacon::default()
    };
    b.sane().then_some(b)
}

/// Force the coffer ([`OP_CRACK`]): from its tick the whole island has
/// `count` ticks to come and stop `p`, who need not stay. Refusals are
/// `works::REFUSE_A_*`.
#[allow(clippy::too_many_arguments)]
pub fn crack(
    def: &CofferDef,
    haven: &Haven,
    tick: u64,
    act: u8,
    finale: Option<&WorkDef>,
    p: &Player,
    slot: &mut Beacon,
    events: &mut EventQueue,
) {
    let mut refuse = |code: u32| events.push(EV_ARC_REFUSED, p.id, code, (OP_CRACK as u32) << 8);
    if def.count == 0 || p.sleeping {
        return refuse(works::REFUSE_A_KIND);
    }
    let (px, feet, pz) = (
        p.body.qx as f32 * POS_XZ_Q,
        p.body.qy as f32 * POS_Y_Q,
        p.body.qz as f32 * POS_XZ_Q,
    );
    if !spot::within(haven, &COFFER_SPOT, px, feet, pz, COFFER_REACH_M) {
        return refuse(works::REFUSE_A_REACH);
    }
    if slot.told() {
        return refuse(works::REFUSE_A_COUNTING);
    }
    if slot.live() || !coffer_wakes(act, finale, tick, tick + def.count) {
        return refuse(works::REFUSE_A_COFFER);
    }
    let Some(b) = coffer(haven, tick, def.count) else {
        return refuse(works::REFUSE_A_KIND);
    };
    *slot = b;
    events.push(EV_ARC_DID, p.id, OP_CRACK as u32, 0);
}

/// Stand its loot up as a bag anyone may take from, `rolls` of `table`, or
/// empty the slot if the tables pay nothing.
#[allow(clippy::too_many_arguments)]
fn open(
    seed: u64,
    secret: u64,
    haven: &Haven,
    tick: u64,
    (table, rolls): (u8, u8),
    loot: &LootContent,
    gather: &GatherContent,
    bc: &BackpackContent,
    pieces: &Pieces,
    occ: &mut Occupants,
    b: &mut Beacon,
    bags: &mut Backpacks,
    events: &mut EventQueue,
) {
    let (x, y, z) = b.pos();
    let cell = cell_key(
        (x / terrain::CELL_SIZE) as u16,
        (z / terrain::CELL_SIZE) as u16,
    );
    let mut items = [ItemStack::default(); INV_SLOTS];
    for r in 0..rolls as u64 {
        loot.roll_into(table as usize, gather, secret, cell, tick + r, &mut items);
    }
    // Whatever has been built round it meanwhile, it stands on something.
    let cols: &ColIndex = pieces.cols();
    let (qx, qy, qz) =
        grounditem::rest_at(seed, haven, cols, occ, x, y + 3.0, z).unwrap_or((b.qx, b.qy, b.qz));
    match bags.stand_up(bc, qx, qy, qz, SUPPLY_OWNER, &items, tick, events) {
        Some(id) => b.bag = id,
        None => *b = Beacon::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crate_keeps_off_what_people_built() {
        let bc = crate::build::BuildContent::probe_fixture();
        let mut pieces = Pieces::new();
        pieces.insert_for_test(100, 100, 0, crate::build::LOC_PLANE, 0, &bc);
        let mut deploys = Deploys::new();
        let at = |cx: i32| (cx as f32 + 0.5) * BUILD_CELL_M;
        let z = at(100);
        for (off, near) in [(0, true), (4, true), (-4, true), (5, false), (-5, false)] {
            let got = settled(&pieces, &deploys, at(100 + off), z);
            assert_eq!(got, near, "{off} cells off");
        }
        // A hearth claims further out than its walls stand.
        deploys.push_hearth_for_test(100, 100, 0, 1);
        assert!(settled(&pieces, &deploys, at(100), z));
    }

    /// A crate cannot be called home: four cells of clear ground round it.
    #[test]
    fn a_signal_is_refused_beside_walls() {
        use crate::world::{Command, World};
        let mut w = World::new(20_260_731);
        w.gather = GatherContent::probe_fixture();
        w.beacon_def.signal = 2;
        w.tick(&[Command::Join { id: 1 }]);
        let (seed, haven) = (w.seed, w.haven);
        let (cx, cz) = (100..1_300u16)
            .map(|i| (i, i))
            .find(|&(i, _)| {
                let p = (i as f32 + 0.5) * BUILD_CELL_M;
                ground_takes(seed, &haven, p, p)
            })
            .expect("ground on the diagonal");
        let at = |c: u16| (c as f32 + 0.5) * BUILD_CELL_M;
        let bc = crate::build::BuildContent::probe_fixture();
        let set_off = |w: &mut World| {
            w.players[0].body = crate::movement::Body::at(seed, &haven, at(cx), at(cz));
            w.players[0].inv[0] = ItemStack {
                item: 2,
                count: 1,
                ..ItemStack::EMPTY
            };
            w.tick(&[Command::Consume { id: 1, slot: 0 }]);
            let mut ev = w.events.entries().iter();
            let no = ev.find(|e| e.code == EV_CONSUME_REFUSED).map(|e| e.b);
            assert_eq!(w.players[0].inv[0].count == 1, no.is_some());
            w.beacons = Beacons::default();
            no
        };
        assert_eq!(set_off(&mut w), None);
        w.pieces
            .insert_for_test(cx + 5, cz, 0, crate::build::LOC_PLANE, 0, &bc);
        assert_eq!(set_off(&mut w), None, "five cells off");
        w.pieces
            .insert_for_test(cx + 4, cz, 0, crate::build::LOC_PLANE, 0, &bc);
        assert_eq!(set_off(&mut w), Some(REFUSE_C_SETTLED));
    }
}
