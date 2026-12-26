//! Timed satchel charges — the raid verb (`DESIGN.md` §2, `CONTENT.md` §3).
//!
//! Everything defensive this sim has grown — `build::repair`,
//! `deploy::decay_of`, upkeep every `UPKEEP_PERIOD_TICKS`, the four
//! upgrade tiers, door locks, ownership — defends against a breach. Until
//! this module the only breach was a hatchet at hatchet rates, so
//! `content/balance.toml`'s anchor 1 (`raid_ratio_stone_pct`, "satchels to
//! break a stone wall in farm-minutes") divided by a number no player
//! could spend. This is the verb that spends it.
//!
//! **The shape, and why.** A charge is *planted at an address*, not thrown
//! along an arc. The address is the same `(deploy, cx, cz, level, loc)`
//! tuple `build::repair` takes, and it means the same thing — the bit
//! picks the store, because a door and the doorway it stands in share one
//! address. A ballistic throw needs M2's rewound raycasts to say what it
//! hit; planting needs nothing the sim does not already have, and it is
//! the *placement* that the raid ratio prices. Where the charge lands is
//! not what makes a raid a decision; the fuse is.
//!
//! **The fuse is the whole mechanic.** The seconds between planting and
//! the blast are what make a raid a commitment rather than a click: you
//! are standing at the wall you are breaking, holding nothing, and the
//! defender gets exactly the same seconds you do. It comes from content
//! (`fuse_s`, baked to ticks) and never from a literal here.
//!
//! **The blast (satchel blast v0, 2026-08-11).** A detonation is an area
//! now, not an address: everything structural inside `blast_cm` of the
//! planted anchor takes `structure` scaled by linear falloff, and every
//! *body* inside it takes `damage` the same way — the planter included,
//! because standing at your own bomb is the reference's lesson too. The
//! planted wall is simply the target at distance zero, so it still takes
//! the full number and `balance.toml` anchor 1's arithmetic
//! (`piece hp ÷ structure`) is undisturbed. Two consequences of "area,
//! not address" are deliberate: a charge whose wall was broken before
//! the fuse ran out **still detonates** (a bomb is not defused by its
//! excuse disappearing), and standing on a charge is no longer free —
//! `DEATH_BY_CHARGE` is the sixth cause and the death screen names the
//! planter.
//!
//! **A charge can dud** (`ThrowDef::dud_pct`, the reference's satchel one
//! time in five). The fuse runs out and nothing blows: the charge falls
//! where it was planted, a satchel on the ground to pick up and plant again
//! — the reference's relight, paid in the same walk back to the wall. The
//! roll is a hash of the charge, so a replay duds the same ones, and it is
//! made when the fuse ends because the store keeps no item: the planted row
//! is found again by its copied numbers (`CombatContent::planted_throw`).
//! Still not built: defusing.

use crate::build::{
    anchor, BuildContent, Pieces, BUILD_REACH_M, REFUSE_B_COST, REFUSE_B_FULL, REFUSE_B_PIECE,
    REFUSE_B_REACH, REFUSE_B_SAFE, REFUSE_B_SPOT,
};
use crate::combat::held_item;
use crate::craft::{inv_count, inv_take};
use crate::deploy::{damage_deploy, damage_piece, DeployContent, Deploys};
use crate::limits::{MAX_CHARGES_PER_OWNER, MAX_DETONATIONS_PER_TICK, MAX_LIVE_CHARGES};
use crate::world::{EventQueue, Player, EV_BUILD_REFUSED, EV_CHARGE_PLACED, STRUCT_DEPLOY_BIT};

/// One planted charge, burning.
///
/// `structure` is copied off the throwable's row **at plant time** rather
/// than read again when the fuse runs out, and that is deliberate: what a
/// charge takes off a wall is decided by what was planted, not by what the
/// raider happens to be holding ten seconds later. The alternative also
/// breaks a rule — the content table is construction input, and reading it
/// at detonation would make a live charge's damage depend on a table swap
/// mid-session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChargeRec {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
    /// Which store the address names — `build::repair`'s bit, for
    /// `build::repair`'s reason.
    pub deploy: bool,
    /// Damage the blast takes off a structure at the epicentre; falloff
    /// scales it toward zero at `blast_cm`.
    pub structure: u16,
    /// Damage the blast takes off a *body* at the epicentre, the same
    /// falloff. Copied at plant time for `structure`'s stated reason.
    pub damage: u16,
    /// The blast radius, planar-and-vertical centimetres. Copied at plant
    /// time — the hole a charge clears was decided when it was planted.
    pub blast_cm: u16,
    /// The tick the fuse runs out. Absolute, never a countdown that is
    /// decremented: a decrement is state that a dropped tick can corrupt,
    /// and an absolute deadline against `world.tick` cannot drift.
    pub fires_at: u64,
    /// Who planted it. Never used to refuse by whose wall it is — see
    /// `place` — only to count a planter's own share
    /// (`MAX_CHARGES_PER_OWNER`); it is on the event so a client can tell
    /// its own charge from a stranger's, and a kill-credit rule later has
    /// somewhere to read.
    pub owner: u32,
}

/// The live charge store — sim state, hashed. Dense and insertion-ordered,
/// rewritten by swap-remove, exactly like `Pieces` and the box list; the
/// order is deterministic because every insert and every removal is a
/// command's or a tick's consequence, replayed in the same order. Boxed:
/// sized off every seat's share (`MAX_LIVE_CHARGES`), it is too big for
/// `World`'s frame, and it is allocated once, with the world.
#[derive(Clone, Debug)]
pub struct Charges {
    entries: Box<[ChargeRec; MAX_LIVE_CHARGES]>,
    len: usize,
}

impl Default for Charges {
    fn default() -> Self {
        Self::new()
    }
}

impl Charges {
    /// Every planter through `f` (`World::remap_player_ids`): a fuse burning
    /// while its planter reconnects still credits them.
    pub fn map_ids(&mut self, f: &mut impl FnMut(u32) -> u32) {
        for c in self.entries[..self.len].iter_mut() {
            c.owner = f(c.owner);
        }
    }

    pub fn new() -> Self {
        Self {
            entries: crate::boxed_array(ChargeRec::default()),
            len: 0,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn entries(&self) -> &[ChargeRec] {
        &self.entries[..self.len]
    }

    /// Replace the store from a decoded world save. Boot-only
    /// (`worldsave.rs`).
    ///
    /// A fuse is restored with its **absolute** `fires_at`, not a
    /// remainder, because the world resumes at the tick it was saved on.
    /// That is the whole reason the tick counter is persisted: every
    /// deadline in this world — a fuse, a bag's despawn, a tree's respawn,
    /// a bag's cooldown — is an absolute tick, and rebasing them all
    /// against zero would be four chances to get the arithmetic wrong for
    /// no gain.
    pub(crate) fn restore(&mut self, recs: &[ChargeRec]) {
        self.len = recs.len().min(MAX_LIVE_CHARGES);
        self.entries[..self.len].copy_from_slice(&recs[..self.len]);
    }

    /// Push one charge, or refuse when the store is full (wall 4 — the
    /// caller turns `false` into `REFUSE_B_FULL`, and refuses *before*
    /// taking the item so nothing is charged for a plant that did not
    /// happen).
    #[inline]
    fn push(&mut self, rec: ChargeRec) -> bool {
        if self.len >= MAX_LIVE_CHARGES {
            return false;
        }
        self.entries[self.len] = rec;
        self.len += 1;
        true
    }

    #[inline]
    fn remove_at(&mut self, i: usize) {
        self.len -= 1;
        self.entries[i] = self.entries[self.len];
        self.entries[self.len] = ChargeRec::default();
    }
}

/// Plant the held throwable against the structure at the address.
///
/// Refusal-first, then check-all-then-take-all, `build::place`'s split for
/// `build::place`'s reason: a half-paid plant leaves the client's
/// predicted inventory and the server's disagreeing, which is the
/// container-divergence class `CLAUDE.md`'s trap list names.
///
/// **There is no claim check here, and its absence is the verb.**
/// `build::repair` refuses on `deploys.foreign_claim` — you do not mend a
/// stranger's wall. Raiding a stranger's wall is the entire point, so a
/// claim check would make this verb work only on your own base. That is
/// worth saying out loud, because every other address-taking verb in this
/// crate has one and a later pass copying the pattern would reintroduce it
/// as a "fix".
///
/// `seal` is where a lab's shut seal stands when the address is one's
/// (`lab::seal_addr`): in no store, and planted on like a wall.
#[allow(clippy::too_many_arguments)]
pub fn place(
    bc: &BuildContent,
    dc: &DeployContent,
    cc: &crate::combat::CombatContent,
    charges: &mut Charges,
    deploys: &Deploys,
    pieces: &Pieces,
    p: &mut Player,
    tick: u64,
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    seal: Option<(f32, f32)>,
    events: &mut EventQueue,
) {
    // The hand decides what is planted and pays for it. An empty hand, a
    // hatchet, a stack of wood — none of them are a charge, and all of
    // them read here as "you cannot pay", which is what `REFUSE_B_COST`
    // means. A refusal code of its own would have to cross to
    // `web/src/refusals.js`, which this lane may not touch.
    let held = held_item(p);
    let Some(def) = cc.held_throw(held).filter(|d| d.reach_cm > 0) else {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_COST, 0);
        return;
    };
    // No weapon is drawn in the safe zone, and a charge is one.
    if p.safe {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_SAFE, 0);
        return;
    }
    let found = if seal.is_some() {
        Some(0)
    } else if deploy {
        deploys.find_index(cx, cz, level, loc)
    } else {
        pieces.find_index(cx, cz, level, loc)
    };
    let Some(i) = found else {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_SPOT, 0);
        return;
    };
    // An inert row is refused rather than charged against, `repair`'s
    // check for `repair`'s reason: a content table swapped under a live
    // store must refuse, never index out of bounds (wall 5).
    let row = if seal.is_some() {
        0
    } else if deploy {
        let rec = deploys.entries()[i];
        if rec.row as u16 >= dc.def_count || dc.defs[rec.row as usize].hp == 0 {
            events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_PIECE, 0);
            return;
        }
        // The town's own stations: a monument is not raided.
        if rec.owner == crate::deploy::WORLD_OWNER {
            events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_SAFE, 0);
            return;
        }
        rec.row
    } else {
        let rec = pieces.entries()[i];
        if rec.row as u16 >= bc.piece_count || bc.pieces[rec.row as usize].hp == 0 {
            events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_PIECE, 0);
            return;
        }
        rec.row
    };
    // Reach to the same anchor everything else measures to, so what you
    // can build and mend you can also breach. The throwable's own
    // `range_m` is the distance — a content number, not a literal — but it
    // is clamped to the build reach, because a charge that could be
    // planted from further than a wall can be built is a raider standing
    // outside the tool cupboard's reach with no way for the owner to
    // answer. Content sets the arm's length; the sim sets the ceiling.
    let reach_m = (def.reach_cm as f32 * 0.01).min(BUILD_REACH_M);
    let (ax, az) = if let Some(at) = seal {
        at
    } else if deploy {
        crate::deploy::rec_anchor(pieces.cols(), &deploys.entries()[i])
    } else {
        pieces.anchor_of(&pieces.entries()[i])
    };
    let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
    let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
    let (dx, dz) = (ax - px, az - pz);
    if dx * dx + dz * dz > reach_m * reach_m {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_REACH, 0);
        return;
    }
    // Check the store, check the pocket, then spend both. `push` is
    // checked before `inv_take` runs so a full store never eats a charge.
    // The planter's own share (`MAX_CHARGES_PER_OWNER`) is what binds: the
    // store holds every seat's whole share, so a few hands cannot fill it
    // and refuse everyone else's raid; its own check is the backstop.
    let mine = charges.entries().iter().filter(|c| c.owner == p.id).count();
    if charges.len() >= MAX_LIVE_CHARGES || mine >= MAX_CHARGES_PER_OWNER {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_FULL, 0);
        return;
    }
    if inv_count(&p.inv, held) == 0 {
        events.push(EV_BUILD_REFUSED, p.id, REFUSE_B_COST, 0);
        return;
    }
    inv_take(&mut p.inv, held, 1);
    let fires_at = tick + def.fuse_ticks as u64;
    charges.push(ChargeRec {
        cx,
        cz,
        level,
        loc,
        deploy,
        structure: def.structure,
        damage: def.damage,
        blast_cm: def.blast_cm,
        fires_at,
        owner: p.id,
    });
    events.push(
        EV_CHARGE_PLACED,
        crate::gather::cell_key(cx, cz),
        // `EV_STRUCT_HIT`'s packing, bit for bit, because it addresses the
        // same thing: the store bit at 24, then level, loc and row in
        // 8-bit fields below it. A client that can draw a hit on a wall
        // can draw a charge stuck to it without learning a second layout.
        if deploy { STRUCT_DEPLOY_BIT } else { 0 }
            | ((level as u32) << 16)
            | ((loc as u32) << 8)
            | row as u32,
        // Fuse ticks remaining, not the absolute deadline: a client that
        // joined mid-fuse has no shared tick origin to subtract from, and
        // a countdown is what it draws either way.
        def.fuse_ticks as u32,
    );
}

/// Noise channel for the dud roll — its own, so a charge's roll is not a
/// draw any other system takes off the same cell.
const CH_DUD: u32 = 119;

/// The throwable a charge that went out drops, and where — parked for
/// `World::tick` to lay on the ground, which needs stores the fuse pass
/// does not hold. Exactly bounded: one per charge a tick sets off
/// (`MAX_DETONATIONS_PER_TICK`), so it stays small enough for the tick's
/// own frame.
pub struct Duds {
    entries: [(u16, f32, f32, f32); MAX_DETONATIONS_PER_TICK],
    len: usize,
}

impl Default for Duds {
    fn default() -> Self {
        Self::new()
    }
}

impl Duds {
    pub const fn new() -> Self {
        Self {
            entries: [(0, 0.0, 0.0, 0.0); MAX_DETONATIONS_PER_TICK],
            len: 0,
        }
    }

    /// `(item, x, y, z)` per charge that went out, metres.
    #[inline]
    pub fn entries(&self) -> &[(u16, f32, f32, f32)] {
        &self.entries[..self.len]
    }

    #[inline]
    fn push(&mut self, item: u16, x: f32, y: f32, z: f32) {
        if self.len < self.entries.len() {
            self.entries[self.len] = (item, x, y, z);
            self.len += 1;
        }
    }
}

/// The item a charge drops instead of blowing, or `None` for a blast: its
/// row's `dud_pct` against a roll that is a pure function of the charge
/// and `secret`, the world's secret seed (`World::secret_seed`). Every
/// other input is one a client knows — the seed is in the welcome, the rest
/// is its own plant — so on the public seed a modified client could plant
/// only on the ticks that blow. Replay-safe: the salt is saved with the
/// world.
pub fn dud(secret: u64, cc: &crate::combat::CombatContent, c: &ChargeRec) -> Option<u16> {
    let (item, def) = cc.planted_throw(c.structure, c.damage, c.blast_cm)?;
    if def.dud_pct == 0 {
        return None;
    }
    let addr = (c.level as u64) << 8 | c.loc as u64 | (c.deploy as u64) << 16;
    let roll = crate::rng::splitmix64(
        crate::rng::cell_hash(secret, c.cx as i32, c.cz as i32, CH_DUD)
            ^ c.fires_at
            ^ (c.owner as u64) << 24
            ^ addr << 56,
    );
    (roll % 100 < def.dud_pct as u64).then_some(item)
}

/// [`dud`] for a thrown grenade (`ranged::lob`), rolled as its fuse runs
/// out off where it lies (quanta or millimetres), when and whose it is.
pub fn fizzles(secret: u64, pct: u8, (x, y, z): (i32, i32, i32), tick: u64, owner: u32) -> bool {
    let roll = crate::rng::splitmix64(
        crate::rng::cell_hash(secret, x, z, CH_DUD)
            ^ tick
            ^ u64::from(owner) << 24
            ^ (y as u64) << 56,
    );
    roll % 100 < u64::from(pct)
}

/// One body the blast finished, parked for `World::tick` to lay down —
/// `mob::Bites`' split for `mob::Bites`' reason: `die` needs the whole
/// world and this function holds only its parts.
///
/// **Exactly bounded, no overflow policy owed**: a body dies at most once
/// per tick (`hp == 0` skips it thereafter), so `MAX_PLAYERS` entries
/// cannot be exceeded — wall 4 satisfied by construction rather than by a
/// drop rule.
pub struct BlastKills {
    entries: [(u16, u32, u16); crate::limits::MAX_PLAYERS],
    len: usize,
}

impl Default for BlastKills {
    fn default() -> Self {
        Self::new()
    }
}

impl BlastKills {
    pub const fn new() -> Self {
        Self {
            entries: [(0, 0, 0); crate::limits::MAX_PLAYERS],
            len: 0,
        }
    }

    /// `(victim slot, planter id, range_cm)` per finished body.
    #[inline]
    pub fn entries(&self) -> &[(u16, u32, u16)] {
        &self.entries[..self.len]
    }

    #[inline]
    fn push(&mut self, victim: u16, owner: u32, range_cm: u16) {
        if self.len < self.entries.len() {
            self.entries[self.len] = (victim, owner, range_cm);
            self.len += 1;
        }
    }
}

/// Linear falloff: the number at the epicentre, scaled toward zero at the
/// blast's edge. Integer arithmetic over centimetres, so both ends of the
/// wire would compute the identical value if a client ever predicted one.
#[inline]
fn falloff(full: u16, d_cm: i64, blast_cm: u16) -> u16 {
    if d_cm >= blast_cm as i64 || blast_cm == 0 {
        return 0;
    }
    ((full as i64 * (blast_cm as i64 - d_cm)) / blast_cm as i64) as u16
}

/// Run every burning fuse one tick, detonating what is due.
///
/// Called once a tick, after the player loop that can light one and before
/// the sweeps — a charge planted this tick with a zero fuse could not
/// exist (`validate` refuses `fuse_s = 0`), so nothing detonates on the
/// tick it was planted.
///
/// **A detonation is an area** (satchel blast v0 — the module header has
/// the design). The scan is bounded and deterministic: the 3×3 column
/// ring around the epicentre for pieces (blast_cm ≤ one build cell, the
/// const block below proves the ring covers it), one pass over the deploy
/// store, one over the players — target addresses are collected first and
/// re-resolved one at a time before damage, because `damage_piece`
/// swap-removes and a held index would point at a stranger's wall.
///
/// `budget` is the tick's shared `MAX_REMOVALS_PER_TICK`, taken by
/// reference for the reason `World::chip` takes it: a blast that brings a
/// wall down spends the same structural-removal allowance a swing does,
/// and a tick that has spent it leaves the wall standing at one hp for the
/// next one. Wall 4 does not get a second allowance because the damage
/// arrived on a fuse.
/// Blast damage owed to animals, summed over every fuse this tick and
/// landed by the world afterwards through `mob::hurt_slot` (the arrow's
/// path: flight, retarget, hitmarker, carcass), which needs stores the fuse
/// pass does not hold. Exactly bounded: one cell per roster slot. `by` is
/// the planter of the first charge that reached the animal. And what is owed
/// to each lab's seal, for the same reason (`World::hurt_seals`).
pub struct BlastMobs {
    pub dmg: [u16; crate::limits::MAX_MOBS],
    pub by: [u32; crate::limits::MAX_MOBS],
    pub seals: [u16; crate::limits::MAX_LABS],
}

impl Default for BlastMobs {
    fn default() -> Self {
        Self::new()
    }
}

impl BlastMobs {
    pub const fn new() -> Self {
        Self {
            dmg: [0; crate::limits::MAX_MOBS],
            by: [0; crate::limits::MAX_MOBS],
            seals: [0; crate::limits::MAX_LABS],
        }
    }
}

// The arity allow `place` and `build::repair` carry, for their reason: the
// content tables, the stores, the players, the clock, the budget and the
// ring are distinct owners, and bundling them into a context struct here
// would put a second definition of "the tick's mutable world" beside the
// one `World` already is.
#[allow(clippy::too_many_arguments)]
pub fn tick_fuses(
    seed: u64,
    secret: u64,
    haven: &crate::terrain::Haven,
    doors: u32,
    bc: &BuildContent,
    dc: &DeployContent,
    cc: &crate::combat::CombatContent,
    charges: &mut Charges,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    players: &mut [Player; crate::limits::MAX_PLAYERS],
    tick: u64,
    budget: &mut usize,
    kills: &mut BlastKills,
    mobs: &crate::mob::Mobs,
    hit_mobs: &mut BlastMobs,
    duds: &mut Duds,
    events: &mut EventQueue,
) {
    // Blown or gone out, at most `MAX_DETONATIONS_PER_TICK` this tick: the
    // rest of what is due stays where it is stuck and goes next tick.
    let mut set_off = 0;
    let mut i = 0;
    while i < charges.len && set_off < MAX_DETONATIONS_PER_TICK {
        let c = charges.entries[i];
        if c.fires_at > tick {
            i += 1;
            continue;
        }
        // A charge on a piece the grid cannot name knows where it is only
        // through the piece (freeform W2): one whose piece is gone before
        // the fuse ran out goes with it.
        if posed_gone(pieces, &c) {
            charges.remove_at(i);
            continue;
        }
        set_off += 1;
        if let Some(item) = dud(secret, cc, &c) {
            // Out, not blown: it falls from where it was stuck.
            let (x, z) = epicentre(haven, pieces, deploys, &c);
            let y = floor_y(seed, haven, pieces, deploys, &c) + 0.8;
            duds.push(item, x, y, z);
            charges.remove_at(i);
            continue;
        }
        detonate(
            seed, haven, doors, bc, dc, cc, &c, pieces, deploys, players, budget, kills, mobs,
            hit_mobs, events,
        );
        // Swap-remove without advancing: the entry now at `i` is the one
        // that was last, and it has not been tested yet.
        charges.remove_at(i);
    }
}

/// Where a charge's blast centres: the anchor of what it was planted on — a
/// free-placed deployable's own centre (`deploy::rec_anchor`), read off the
/// record while it stands, and its cell's centre once an earlier blast took
/// it. A charge on a piece, or on a door, is at `build::anchor` as before —
/// or, on a piece the grid cannot name, at the piece's own middle
/// (`Pieces::anchor_of`), and on a door in one's doorway at the doorway's
/// (`deploy::posed_insert`). On a lab's seal, the leaf's outer face.
pub fn epicentre(
    haven: &crate::terrain::Haven,
    pieces: &Pieces,
    deploys: &Deploys,
    c: &ChargeRec,
) -> (f32, f32) {
    if let Some(at) = on_seal(haven, c) {
        let (x, _, z) = at.off(crate::lab::SEAL_FACE_M, 0.0);
        return (x, z);
    }
    if c.deploy && !crate::deploy::is_edge_loc(c.loc) {
        return match deploys.find(c.cx, c.cz, c.level, c.loc) {
            Some(rec) => rec.xz(),
            None => crate::deploy::cell_center(c.cx, c.cz),
        };
    }
    if let Some(at) = posed_door(pieces, c) {
        return (at.x, at.z);
    }
    match posed(pieces, c) {
        Some(rec) => pieces.anchor_of(rec),
        None => anchor(c.cx, c.cz, c.loc),
    }
}

/// The lab's seal a charge is planted on.
fn on_seal(haven: &crate::terrain::Haven, c: &ChargeRec) -> Option<crate::lab::SealAt> {
    let k = crate::lab::seal_of(c.deploy, (c.cx, c.cz, c.level, c.loc))?;
    crate::lab::seal_at(&haven.marks, k)
}

/// The posed piece a charge is planted on, while it stands.
fn posed<'a>(pieces: &'a Pieces, c: &ChargeRec) -> Option<&'a crate::build::PieceRec> {
    if c.deploy || crate::build::spelled_id(c.cx, c.cz, c.level, c.loc).is_none() {
        return None;
    }
    pieces.find(c.cx, c.cz, c.level, c.loc)
}

/// Where the door a charge is planted on hangs, when its doorway is one the
/// grid cannot name and still stands — its address spells the doorway.
fn posed_door(pieces: &Pieces, c: &ChargeRec) -> Option<crate::deploy::InsertAt> {
    if !c.deploy {
        return None;
    }
    crate::deploy::posed_insert(pieces.cols(), c.cx, c.cz, c.level, c.loc)
}

/// Whether a charge was planted on something the grid cannot name — a
/// posed piece, or a door in a posed doorway — that is gone: it knew where
/// it was only through that.
fn posed_gone(pieces: &Pieces, c: &ChargeRec) -> bool {
    if crate::build::spelled_id(c.cx, c.cz, c.level, c.loc).is_none() {
        return false;
    }
    if c.deploy {
        posed_door(pieces, c).is_none()
    } else {
        posed(pieces, c).is_none()
    }
}

/// The floor under a charge's storey: its column's, or its posed piece's
/// building's, or its posed doorway's — and on a body deployable, the floor
/// it stands on (`deploy::built_floor`, a slab the grid cannot name too).
pub(crate) fn floor_y(
    seed: u64,
    haven: &crate::terrain::Haven,
    pieces: &Pieces,
    deploys: &Deploys,
    c: &ChargeRec,
) -> f32 {
    if let Some(at) = on_seal(haven, c) {
        return at.floor_y;
    }
    if let Some(at) = posed_door(pieces, c) {
        return at.floor_y;
    }
    if c.deploy && !crate::deploy::is_edge_loc(c.loc) {
        let on = deploys.find(c.cx, c.cz, c.level, c.loc).and_then(|r| {
            let (x, z) = r.xz();
            crate::deploy::built_floor(seed, haven, pieces.cols(), r.cx, r.cz, r.level, x, z)
        });
        if let Some(y) = on {
            return y;
        }
    }
    match posed(pieces, c).and_then(|r| pieces.frame(r.bld).map(|f| (f.band, r.level))) {
        Some((band, level)) => crate::build::band_y(band) + crate::build::level_y(level),
        None => {
            crate::collide::col_base_y(seed, haven, pieces.cols(), c.cx, c.cz)
                + crate::build::level_y(c.level)
        }
    }
}

/// The candidate structural targets one blast can touch, collected before
/// any damage lands. 3×3 columns × 8 levels × (1 plane + 1 riser + 2
/// edges) is the exact ceiling; the array is that size, so there is no
/// overflow arm to get wrong.
const BLAST_TARGET_CAP: usize = 9 * crate::limits::MAX_BUILD_SOCKETS * 4;

#[allow(clippy::too_many_arguments)]
fn detonate(
    seed: u64,
    haven: &crate::terrain::Haven,
    doors: u32,
    bc: &BuildContent,
    dc: &DeployContent,
    cc: &crate::combat::CombatContent,
    c: &ChargeRec,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    players: &mut [Player; crate::limits::MAX_PLAYERS],
    budget: &mut usize,
    kills: &mut BlastKills,
    mobs: &crate::mob::Mobs,
    hit_mobs: &mut BlastMobs,
    events: &mut EventQueue,
) {
    let (ax, az) = epicentre(haven, pieces, deploys, c);
    let ay = floor_y(seed, haven, pieces, deploys, c);
    let cell = |v: f32| {
        crate::build::build_cell_of(v).clamp(0, crate::limits::MAX_BUILD_COORD as i32 - 1) as u16
    };
    let b = Blast {
        at: (ax, ay, az),
        cell: if crate::build::spelled_id(c.cx, c.cz, c.level, c.loc).is_some() {
            (cell(ax), cell(az))
        } else {
            (c.cx, c.cz)
        },
        struck: None,
        structure: c.structure,
        damage: c.damage,
        blast_cm: c.blast_cm,
        owner: c.owner,
        mark_lift: WAIST_M,
    };
    let seen = seen_from(haven, pieces, doors, c, b.at);
    blast_seen(
        seed, haven, bc, dc, cc, &b, &seen, pieces, deploys, players, budget, kills, mobs,
        hit_mobs, events,
    );
}

/// How high on what it is stuck to a planted charge sits, metres: a
/// wall's waist. Where the flash is drawn and where the blast looks out
/// at bodies from.
const WAIST_M: f32 = 0.8;

/// Most points a planted blast looks out from: a foundation's top and its
/// four sides.
const SEEN_FROM: usize = 5;

/// Where a blast sees bodies and structures from (`reference/PROJECTILES.md`:
/// radius damage needs a clear line). No points sees everything in the
/// radius — a rocket's blast, whose flight this module is not told.
#[derive(Clone, Copy)]
struct Seen {
    from: [(f32, f32, f32); SEEN_FROM],
    n: usize,
    doors: u32,
    /// What the charge is stuck to (address, deploy bit): always reached,
    /// whatever the walk says about its faces.
    host: Option<(u16, u16, u8, u8, bool)>,
}

impl Seen {
    const ALL: Seen = Seen {
        from: [(0.0, 0.0, 0.0); SEEN_FROM],
        n: 0,
        doors: 0,
        host: None,
    };

    /// Whether the blast reaches the built piece at `addr`: any face of it
    /// in plain sight of any point the blast looks out from. A wall shields
    /// the piece behind it exactly as it shields a body — the reference's
    /// "triangle frames took splash through walls" fix (Nov 2026), which
    /// here was every piece, not just triangles.
    fn reaches_piece(
        &self,
        seed: u64,
        haven: &crate::terrain::Haven,
        pieces: &Pieces,
        addr: (u16, u16, u8, u8),
    ) -> bool {
        self.n == 0
            || self.host == Some((addr.0, addr.1, addr.2, addr.3, false))
            || self.from[..self.n]
                .iter()
                .any(|&f| crate::reach::sees_piece(seed, haven, pieces, self.doors, addr, f))
    }

    /// [`Seen::reaches_piece`] for a deployable: its middle (a door's face
    /// toward each point) in plain sight, as a hand reaching for it asks.
    fn reaches_deploy(
        &self,
        seed: u64,
        haven: &crate::terrain::Haven,
        cols: &crate::collide::ColIndex,
        rec: &crate::deploy::DeployRec,
        arch: u8,
    ) -> bool {
        self.n == 0
            || self.host == Some((rec.cx, rec.cz, rec.level, rec.loc, true))
            || self.from[..self.n].iter().any(|&f| {
                let t = crate::reach::Target::deploy(seed, haven, cols, rec, arch, (f.0, f.2));
                crate::reach::sight(
                    seed,
                    haven,
                    cols,
                    self.doors,
                    f,
                    (t.x, t.base_y + t.mid, t.z),
                )
            })
    }

    /// Whether any of `to` is in plain sight of the blast. Walked from the
    /// body out, so a body pressed to a wall's face reads as in front of
    /// it rather than in it.
    fn sees(
        &self,
        seed: u64,
        haven: &crate::terrain::Haven,
        cols: &crate::collide::ColIndex,
        to: &[(f32, f32, f32)],
    ) -> bool {
        self.n == 0
            || self.from[..self.n].iter().any(|&f| {
                to.iter()
                    .any(|&t| crate::reach::sight(seed, haven, cols, self.doors, t, f))
            })
    }
}

/// The points a planted charge's blast looks out from: just off every face
/// of what it is stuck to, since the store does not keep which face that
/// was — a wall's two sides (a door's are its doorway's), a slab's top and
/// underside, a foundation's top and sides, a box's middle. What the charge
/// is stuck to never shields a body from it; any other wall, floor or roof
/// does, so a satchel on a floor no longer reaches the room below it, nor
/// one on an outer wall the room behind the next. A flight is open stairs
/// and sees everything; a piece already gone is looked out from where it
/// stood. A seal's is its outer face alone, the one side it is reached from.
fn seen_from(
    haven: &crate::terrain::Haven,
    pieces: &Pieces,
    doors: u32,
    c: &ChargeRec,
    (ax, ay, az): (f32, f32, f32),
) -> Seen {
    use crate::build::BUILD_CELL_M;
    use crate::hull::{HULL_DIAG, HULL_EDGE, HULL_HALF, HULL_RISER, HULL_TRI};
    use crate::reach::{DOOR_SIDE_M, LIFT_M};
    let mut s = Seen {
        doors,
        host: Some((c.cx, c.cz, c.level, c.loc, c.deploy)),
        ..Seen::ALL
    };
    let mut push = |p: (f32, f32, f32)| {
        if s.n < SEEN_FROM {
            s.from[s.n] = p;
            s.n += 1;
        }
    };
    if let Some(at) = on_seal(haven, c) {
        push(at.off(crate::lab::SEAL_FACE_M, WAIST_M));
        return s;
    }
    let hull = if c.deploy && !crate::deploy::is_edge_loc(c.loc) {
        None
    } else {
        crate::reach::piece_hull(pieces, (c.cx, c.cz, c.level, c.loc))
    };
    let Some(h) = hull else {
        push((ax, ay + WAIST_M, az));
        return s;
    };
    let half = BUILD_CELL_M * 0.5;
    let world = |a: f32, b: f32| (h.ox + a * h.ux + b * h.vx, h.oz + a * h.uz + b * h.vz);
    let k = core::f32::consts::FRAC_1_SQRT_2;
    let (mid, across) = match h.kind {
        HULL_RISER => return Seen::ALL,
        HULL_EDGE => ((half, 0.0), Some((0.0, DOOR_SIDE_M))),
        // The cell's diagonal, A (0,0)->(3,3) or B (3,0)->(0,3): across it.
        HULL_DIAG if h.loc == crate::build::LOC_DIAG_B => {
            ((half, half), Some((k * DOOR_SIDE_M, k * DOOR_SIDE_M)))
        }
        HULL_DIAG => ((half, half), Some((k * DOOR_SIDE_M, -k * DOOR_SIDE_M))),
        HULL_HALF => (crate::build::anchor(0, 0, h.loc), None),
        HULL_TRI => ((half, BUILD_CELL_M * 0.866_025_4 / 3.0), None),
        _ => ((half, half), None),
    };
    if let Some((wa, wb)) = across {
        let y = h.floor_y + (h.height() * 0.5).min(WAIST_M);
        for sign in [-1.0, 1.0] {
            let (x, z) = world(mid.0 + wa * sign, mid.1 + wb * sign);
            push((x, y, z));
        }
        return s;
    }
    let (x, z) = world(mid.0, mid.1);
    push((x, h.floor_y + WAIST_M, z));
    if h.level != 0 {
        push((x, h.floor_y - crate::collide::PLANE_THICKNESS_M - LIFT_M, z));
        return s;
    }
    // A foundation's sides, out from each one's middle.
    let (pts, n) = h.footprint();
    for i in 0..n {
        let (p0, p1) = (pts[i], pts[(i + 1) % n]);
        let (mx, mz) = ((p0.0 + p1.0) * 0.5, (p0.1 + p1.1) * 0.5);
        let (dx, dz) = (mx - x, mz - z);
        let len = (dx * dx + dz * dz).sqrt().max(f32::EPSILON);
        push((
            mx + dx / len * DOOR_SIDE_M,
            h.floor_y - LIFT_M,
            mz + dz / len * DOOR_SIDE_M,
        ));
    }
    s
}

/// A blast this near a seal's leaf went off against it, metres.
const SEAL_STRUCK_M: f32 = 0.25;

/// How far above its feet an animal is looked at by a blast, metres.
const MOB_MID_M: f32 = 0.5;

/// One explosion: where it is (metres), the build cell whose 3×3 ring it
/// scans, and what it takes off a structure and a body at its heart. A
/// planted charge is one at its anchor; a rocket is one where it struck,
/// and the piece it struck (`struck`, the four-part address and the store
/// bit) takes the whole `structure` however far its anchor is from the
/// face the rocket met — the wall a rocket hits is the wall it opens.
#[derive(Clone, Copy, Debug)]
pub struct Blast {
    pub at: (f32, f32, f32),
    pub cell: (u16, u16),
    pub struck: Option<(u16, u16, u8, u8, bool)>,
    pub structure: u16,
    pub damage: u16,
    pub blast_cm: u16,
    pub owner: u32,
    /// How far above `at` the flash and scorch are drawn, metres: a
    /// planted charge's sits at the wall's waist, a rocket's where it hit.
    pub mark_lift: f32,
}

/// Blow `b` up: [`detonate`]'s area, from any point. With an `eye` it reaches
/// only what is in plain sight of it (`doors`: the shut card doors) — a
/// grenade's, which a wall, a floor or a shut door stops; without, a
/// rocket's, everything in the radius.
#[allow(clippy::too_many_arguments)]
pub fn blast(
    eye: Option<(f32, f32, f32)>,
    doors: u32,
    seed: u64,
    haven: &crate::terrain::Haven,
    bc: &BuildContent,
    dc: &DeployContent,
    cc: &crate::combat::CombatContent,
    b: &Blast,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    players: &mut [Player; crate::limits::MAX_PLAYERS],
    budget: &mut usize,
    kills: &mut BlastKills,
    mobs: &crate::mob::Mobs,
    hit_mobs: &mut BlastMobs,
    events: &mut EventQueue,
) {
    let mut seen = Seen { doors, ..Seen::ALL };
    if let Some(eye) = eye {
        (seen.from[0], seen.n) = (eye, 1);
    }
    blast_seen(
        seed, haven, bc, dc, cc, b, &seen, pieces, deploys, players, budget, kills, mobs, hit_mobs,
        events,
    );
}

/// [`blast`], hurting only the bodies `seen` sees.
#[allow(clippy::too_many_arguments)]
fn blast_seen(
    seed: u64,
    haven: &crate::terrain::Haven,
    bc: &BuildContent,
    dc: &DeployContent,
    cc: &crate::combat::CombatContent,
    b: &Blast,
    seen: &Seen,
    pieces: &mut Pieces,
    deploys: &mut Deploys,
    players: &mut [Player; crate::limits::MAX_PLAYERS],
    budget: &mut usize,
    kills: &mut BlastKills,
    mobs: &crate::mob::Mobs,
    hit_mobs: &mut BlastMobs,
    events: &mut EventQueue,
) {
    use crate::build::{LOC_EDGE_XLO, LOC_EDGE_ZLO, LOC_PLANE, STAIR_LOCS};
    use crate::limits::{MAX_BUILD_COORD, MAX_BUILD_SOCKETS};

    let (ax, ay, az) = b.at;
    let c = b;
    let blast = c.blast_cm;
    // The blast itself, before what it breaks: every client in range draws
    // the fireball and the scorch at the charge, and a piece that falls to
    // it has its removal behind the flash that explains it.
    events.push(
        crate::world::EV_IMPACT,
        crate::world::impact_a(
            crate::ranged::SURF_BUILT,
            crate::ranged::IMPACT_BLAST,
            crate::fmath::floor_i32(ax / crate::movement::POS_XZ_Q),
        ),
        crate::fmath::floor_i32(az / crate::movement::POS_XZ_Q) as u32,
        crate::fmath::floor_i32((ay + c.mark_lift) / crate::movement::POS_Y_Q) as u32,
    );

    // Distance from the epicentre to a point, centimetres. Planar plus
    // vertical in one metric, f32 sqrt (wall 1's list) cast back to the
    // integer centimetres the falloff divides in.
    let dist_cm = |x: f32, y: f32, z: f32| -> i64 {
        let (dx, dy, dz) = (x - ax, y - ay, z - az);
        ((dx * dx + dy * dy + dz * dz).sqrt() * 100.0) as i64
    };

    // --- who the blast can see, asked before anything breaks: a wall
    // shields what is behind it even when this blast brings it down, the
    // reference's order (every hit is decided at the one instant).
    let mut hidden = [false; crate::limits::MAX_PLAYERS];
    let mut hidden_mobs = [false; crate::limits::MAX_MOBS];
    if seen.n > 0 && c.damage > 0 {
        let cols = pieces.cols();
        for (slot, p) in players.iter().enumerate() {
            if !p.active || p.hp == 0 {
                continue;
            }
            let (px, py, pz) = (
                p.body.qx as f32 * crate::movement::POS_XZ_Q,
                p.body.qy as f32 * crate::movement::POS_Y_Q,
                p.body.qz as f32 * crate::movement::POS_XZ_Q,
            );
            if falloff(c.damage, dist_cm(px, py, pz), blast) == 0 {
                continue;
            }
            // Its middle and its eye, over any floor laid under it since
            // (`reach::Target::lying`'s lift).
            let base = py.max(crate::collide::piece_ground(
                seed,
                haven,
                cols,
                px,
                pz,
                py + crate::reach::LIFT_M,
            ));
            let to = [
                (px, base + crate::reach::BODY_MID_M, pz),
                (px, base + crate::reach::eye(p).1 - py, pz),
            ];
            hidden[slot] = !seen.sees(seed, haven, cols, &to);
        }
        for (slot, m) in mobs.m.iter().enumerate() {
            if !m.alive || m.hp == 0 {
                continue;
            }
            let (mx, my, mz) = (
                m.body.qx as f32 * crate::movement::POS_XZ_Q,
                m.body.qy as f32 * crate::movement::POS_Y_Q,
                m.body.qz as f32 * crate::movement::POS_XZ_Q,
            );
            if falloff(c.damage, dist_cm(mx, my, mz), blast) == 0 {
                continue;
            }
            let base = my.max(crate::collide::piece_ground(
                seed,
                haven,
                cols,
                mx,
                mz,
                my + crate::reach::LIFT_M,
            ));
            hidden_mobs[slot] = !seen.sees(seed, haven, cols, &[(mx, base + MOB_MID_M, mz)]);
        }
    }

    // --- the labs' seals, owed now and landed by the world: in full for the
    // one the charge is stuck to or a rocket met, else by how far off its
    // leaf the blast is.
    for (k, owed) in hit_mobs.seals.iter_mut().enumerate() {
        let Some(d) = crate::lab::seal_dist(&haven.marks, k, ax, ay, az) else {
            continue;
        };
        let (cx, cz, level, loc) = crate::lab::seal_addr(k);
        let scaled = if d < SEAL_STRUCK_M || seen.host == Some((cx, cz, level, loc, true)) {
            c.structure
        } else {
            falloff(c.structure, (d * 100.0) as i64, blast)
        };
        *owed = owed.saturating_add(scaled);
    }

    // --- structures: collect addresses, then re-resolve and damage. The
    // planted target is found by the same scan at distance ~zero, so it
    // takes the full number and needs no special case.
    let mut targets: [(u16, u16, u8, u8, bool, u16); BLAST_TARGET_CAP] =
        [(0, 0, 0, 0, false, 0); BLAST_TARGET_CAP];
    let mut n = 0usize;
    let bcx = c.cell.0 as i32;
    let bcz = c.cell.1 as i32;
    let mut dz = -1i32;
    while dz <= 1 {
        let mut dx = -1i32;
        while dx <= 1 {
            let (cx, cz) = (bcx + dx, bcz + dz);
            dx += 1;
            if cx < 0 || cz < 0 || cx >= MAX_BUILD_COORD as i32 || cz >= MAX_BUILD_COORD as i32 {
                continue;
            }
            let (cx, cz) = (cx as u16, cz as u16);
            let m = pieces.cols().get(cx, cz);
            let base = crate::collide::col_base_y(seed, haven, pieces.cols(), cx, cz);
            for level in 0..MAX_BUILD_SOCKETS as u8 {
                let bit = 1u16 << level;
                let ly = base + crate::build::level_y(level);
                let mut consider = |loc: u8, present: bool| {
                    if !present || n >= BLAST_TARGET_CAP {
                        return;
                    }
                    let (tx, tz) = anchor(cx, cz, loc);
                    let d = dist_cm(tx, ly, tz);
                    let scaled = if c.struck == Some((cx, cz, level, loc, false)) {
                        c.structure
                    } else {
                        falloff(c.structure, d, blast)
                    };
                    if scaled > 0 && seen.reaches_piece(seed, haven, pieces, (cx, cz, level, loc)) {
                        targets[n] = (cx, cz, level, loc, false, scaled);
                        n += 1;
                    }
                };
                consider(LOC_PLANE, (m.planes | m.floor_frames) & bit != 0);
                for (loc, mask) in STAIR_LOCS.into_iter().zip(m.stair_masks()) {
                    consider(loc, mask & bit != 0);
                }
                consider(
                    LOC_EDGE_XLO,
                    (m.half_xlo | m.low_xlo | m.walls_xlo | m.doors_xlo) & bit != 0,
                );
                consider(
                    LOC_EDGE_ZLO,
                    (m.half_zlo | m.low_zlo | m.walls_zlo | m.doors_zlo) & bit != 0,
                );
            }
        }
        dz += 1;
    }
    // Pieces the grid cannot name (freeform W2): each one whose box meets
    // the blast's, measured to its own middle on its own floor, named by
    // its spelled id. The box query can answer a piece twice; the target
    // list says it once.
    let reach_m = blast as f32 * 0.01;
    crate::build::pieces_near(
        pieces,
        ax - reach_m,
        az - reach_m,
        ax + reach_m,
        az + reach_m,
        |i| {
            let rec = pieces.entries()[i];
            if rec.on_grid() || n >= BLAST_TARGET_CAP {
                return false;
            }
            let (cx, cz, level, loc) = rec.target();
            if targets[..n]
                .iter()
                .any(|t| (t.0, t.1, t.2, t.3, t.4) == (cx, cz, level, loc, false))
            {
                return false;
            }
            let Some(frame) = pieces.frame(rec.bld) else {
                return false;
            };
            let (tx, tz) = pieces.anchor_of(&rec);
            let ty = crate::build::band_y(frame.band) + crate::build::level_y(rec.level);
            let scaled = if c.struck == Some((cx, cz, level, loc, false)) {
                c.structure
            } else {
                falloff(c.structure, dist_cm(tx, ty, tz), blast)
            };
            if scaled > 0 && seen.reaches_piece(seed, haven, pieces, (cx, cz, level, loc)) {
                targets[n] = (cx, cz, level, loc, false, scaled);
                n += 1;
            }
            false
        },
    );
    // Deployables: one pass over the store, addresses only — the same
    // full scan `combat::raid` used to make per swing (a swing is a ray now
    // and asks the column index instead; a blast still has no direction).
    for rec in deploys.entries() {
        if n >= BLAST_TARGET_CAP {
            break;
        }
        let (tx, tz) = crate::deploy::rec_anchor(pieces.cols(), rec);
        let def = dc.defs.get(rec.row as usize);
        let ly = match def {
            Some(def) => crate::deploy::body_base_y(seed, haven, pieces.cols(), rec, def.arch),
            None => {
                crate::collide::col_base_y(seed, haven, pieces.cols(), rec.cx, rec.cz)
                    + crate::build::level_y(rec.level)
            }
        };
        let d = dist_cm(tx, ly, tz);
        let scaled = if c.struck == Some((rec.cx, rec.cz, rec.level, rec.loc, true)) {
            c.structure
        } else {
            falloff(c.structure, d, blast)
        };
        if scaled > 0
            && def.is_none_or(|def| seen.reaches_deploy(seed, haven, pieces.cols(), rec, def.arch))
        {
            targets[n] = (rec.cx, rec.cz, rec.level, rec.loc, true, scaled);
            n += 1;
        }
    }
    for &(cx, cz, level, loc, is_deploy, scaled) in targets.iter().take(n) {
        // Re-resolve immediately before damaging: an earlier target's
        // removal may have swap-moved this one, or taken it down with a
        // collapsing doorway — an address cannot go stale, an index can.
        if is_deploy {
            if let Some(t) = deploys.find_index(cx, cz, level, loc) {
                damage_deploy(dc, pieces, deploys, t, scaled, events);
            }
        } else if let Some(t) = pieces.find_index(cx, cz, level, loc) {
            damage_piece(dc, bc, pieces, deploys, t, scaled, budget, events);
        }
    }

    // --- bodies. The planter is not exempt: standing at your own bomb is
    // the oldest lesson the reference's raiders learn. Sleepers are hit
    // too — a body is a body, and a wall-adjacent sleeper in a raid was
    // always going to be part of the bill.
    if c.damage == 0 {
        return; // a wall-only charge
    }
    // What somebody left ticking before the crown took them: they hurt nobody
    // (`Player::taken`).
    if players
        .iter()
        .any(|p| p.active && p.taken && p.id == c.owner)
    {
        return;
    }

    // --- animals: the same falloff a body takes, owed now and landed by
    // the world (`BlastMobs`). Arrows and bullets always hurt them; a
    // satchel thrown into a wolf pack now does too.
    for (slot, m) in mobs.m.iter().enumerate() {
        // The heli cannot be hurt yet (`heli.rs`); a satchel is no exception.
        if !m.alive || m.hp == 0 || m.kind == crate::mob::MOB_HELI || hidden_mobs[slot] {
            continue;
        }
        let d = dist_cm(
            m.body.qx as f32 * crate::movement::POS_XZ_Q,
            m.body.qy as f32 * crate::movement::POS_Y_Q,
            m.body.qz as f32 * crate::movement::POS_XZ_Q,
        );
        let scaled = falloff(c.damage, d, blast);
        if scaled == 0 {
            continue;
        }
        if hit_mobs.dmg[slot] == 0 {
            hit_mobs.by[slot] = c.owner;
        }
        hit_mobs.dmg[slot] = hit_mobs.dmg[slot].saturating_add(scaled);
    }

    let player_hp = cc.player_hp;
    if player_hp == 0 {
        return; // unarmed combat content
    }
    // A blast that reaches anyone but its planter is an attack on a player,
    // and the safe zone's rule is that trying counts: the planter is hostile
    // whether the zone shielded the body or not.
    let mut attacked = false;
    for (slot, p) in players.iter_mut().enumerate() {
        if !p.active || p.hp == 0 || hidden[slot] {
            continue;
        }
        let px = p.body.qx as f32 * crate::movement::POS_XZ_Q;
        let py = p.body.qy as f32 * crate::movement::POS_Y_Q;
        let pz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
        let d = dist_cm(px, py, pz);
        let scaled = falloff(c.damage, d, blast);
        if scaled == 0 {
            continue;
        }
        attacked |= p.id != c.owner;
        if crate::combat::protected(p) {
            continue;
        }
        // Which way the bomb was, from the body that just took it.
        // Centimetres on both axes: `bearing_sector` reads only the ratio,
        // so the unit is free as long as the two axes share one, and cm is
        // what `dist_cm` already works in. Wall 1: subtract, multiply,
        // floor-by-cast — no trig, which is the whole reason the sector is
        // integer in the first place.
        //
        // **The vertical is dropped, and that is the honest answer rather
        // than a shortcut.** A charge on the floor below you is still
        // *that way* on a compass, and the arc the client draws is a ring
        // around the crosshair with no pitch in it. A charge directly
        // underfoot lands on `(0, 0)` and reports north by
        // `bearing_sector`'s documented convention — wrong about a
        // direction that does not exist, where the alternative is telling
        // the player nothing at all while the wall comes down.
        let sector =
            crate::combat::bearing_sector(((ax - px) * 100.0) as i64, ((az - pz) * 100.0) as i64);
        // The funnel, reduced. No `EV_HIT`: a blast has no hitmarker to
        // draw, which is why the funnel does not own the event set. It
        // does have an `EV_HURT` — a hitmarker is the attacker's fact and
        // a fuse has no screen, but the body in the blast radius has one.
        let crate::combat::Hurt { left, died, .. } = crate::combat::hurt(cc, p, scaled);
        let victim_id = p.id;
        events.push(
            crate::world::EV_HURT,
            victim_id,
            sector as u32,
            scaled as u32,
        );
        events.push(
            crate::world::EV_HEALTH,
            victim_id,
            left as u32,
            player_hp as u32,
        );
        if died {
            // `EV_DEATH` is `World::die`'s now (wounded v0); a blast never
            // wounds, so the world will make the corpse and say so.
            kills.push(slot as u16, c.owner, d.clamp(0, u16::MAX as i64) as u16);
        }
    }
    if attacked {
        if let Some(planter) = players.iter_mut().find(|p| p.active && p.id == c.owner) {
            planter.hostile = crate::combat::HOSTILE_TICKS;
        }
    }
}

const _: () = {
    // The 3×3 piece ring is complete iff no blast can reach a fourth
    // column: the farthest in-cell anchor sits within one cell of the
    // epicentre's column, so the reach is blast + one cell, and the ring
    // covers two. `validate` bounds `blast_m` at the build cell; this is
    // the sim-side restatement so a widened content bound cannot silently
    // outrun the scan.
    assert!(crate::limits::BLAST_MAX_CM as f32 * 0.01 <= crate::build::BUILD_CELL_M);
};
