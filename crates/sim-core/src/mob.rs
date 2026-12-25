//! Animals — the roster, the wander, and the kill (`reference/ANIMALS.md`).
//!
//! **Two species: prey and a predator.** This header said "one species at
//! v0 and the whole file is written so a second costs a content row and
//! nothing else" for three days, and adding the second is what measured the
//! claim. It was two thirds right. The *behaviour* was genuinely free — a
//! hunter is `brave_pct = 0` (courage that never runs out, so the rousing
//! is always a charge) and a notice radius wide enough to start one across
//! open ground, both numbers in `content/mobs.toml` and not one branch in
//! this file. What was NOT free is the roster itself: `MOB_KINDS` was 1,
//! `Mobs::new` wrote `MOB_PIG` into all 64 slots, and the bake matched one
//! string. So the honest form of the old claim, which is now true, is: a
//! third species costs a content row, a bake arm, and an ordinal — and no
//! behaviour, unless it wants a mechanism these two do not have (packs,
//! and a blind spot, are the two `ANIMALS.md` §9.5 still names).
//!
//! **What separates a predator from brave prey is the reaction, not the
//! bite.** One rousing timer serves both and always did: a player inside
//! the notice radius starts it, and `brave_pct` decides which way the
//! animal then points. Which radius is the hour's — `spook_cm` by day and
//! `night_spook_cm` after dusk (`MobDef::spook_at`, the sim's only reader
//! of the world clock). A pig is whole-hearted at full health and a coward under half of
//! it; a wolf's floor is zero, so the same state is a charge at 1 hp. The
//! bite is `attack != 0` and neither species has a code path the other
//! lacks.
//!
//! **The deciding lives in `brain.rs` and the routing in `nav.rs`**, which is
//! the reference game's own split: a brain (`BaseAIBrain`: senses, memory,
//! a state machine wired by a per-species design) that drives a navigator
//! (`BaseNavigator`: a destination, a speed, a path). This file keeps the
//! roster: who lives where, hatching, the hit, the corpse, and the per-tick
//! walk of whatever route the last think left. There was no navmesh here
//! for a while, on the argument that the heightfield is analytic; that is
//! true of terrain and false of a base, and an animal steering straight at
//! a player behind a wall walked into the wall forever. `nav.rs` probes the
//! same predicates this capsule moves by, so it still bakes nothing.
//!
//! **The animal drives the same capsule a player does.** A think tick sets
//! a heading and a gait; the step builds an `InputFrame` out of them and
//! calls `movement::step`. Every wall, cliff ratio, step-up, wade slowdown
//! and tree the player collides with is therefore already true of the pig,
//! for free, in the code the client predicts with — and the position it
//! reaches is quantized by the same function, so the animal obeys
//! quantize-both-sides without a second implementation to keep in step. The
//! gait is what makes this honest rather than a shortcut: `InputFrame`'s
//! move axis is `−127..=127` and `movement::step` scales speed by
//! `move_z / 127`, so a grazing pig at gait 63 walks at 1.49 m/s out of the
//! same `WALK_SPEED` a player sprints away from.
//!
//! **Bounded, per wall 4, and in two directions at once.** The roster is
//! `MAX_MOBS` fixed slots, of which each species' density enrols as many as
//! the island's habitat holds ([`targets`]) — no spawn path can ask for more.
//! Decisions are phase-offset across `MOB_THINK_TICKS` (a fifteenth of the
//! roster thinks per tick), and an animal with no player inside `MOB_WAKE_CM`
//! does not step at all. Both of those are the reference game's own
//! measures — a fixed think rate and dormancy at distance — and both are
//! replay-safe here because their predicates are sim state and nothing
//! else.
//!
//! Every number in `MobDef` is content (`content/mobs.toml`, wall 7); the
//! constants in this file are structure — cadences, caps and the shape of
//! the walk — and are registered in `DECISIONS.md` §open ("animals v0").

use crate::backpack::{BackpackContent, Backpacks, BAG_Y_OFFSET_Q};
use crate::brain::{self, AiState, NO_TARGET};
use crate::collide::ColIndex;
use crate::combat::{held_item, CombatContent};
use crate::gather::{ItemStack, NO_ITEM};
use crate::input::{InputFrame, BTN_SPRINT};
use crate::limits::{
    INV_SLOTS, MAX_CONVOY, MAX_LAB_DWELLERS, MAX_MOBS, MAX_PLAYERS, MAX_STRAYS, MOB_ID_TAG,
    MOB_THINK_TICKS,
};
use crate::movement::{self, Body, POS_XZ_Q, POS_Y_Q};
use crate::nav::{self, Ground, Nav, NavPath};
use crate::noise::Hearing;
use crate::occupy::Occupants;
use crate::rng::cell_hash;
use crate::terrain::{self, Haven};
use crate::world::{EventQueue, Player, EV_HIT};
use crate::yaw_lut::yaw_dir;

/// Species ordinals. The wire does not carry one — a client reads the
/// species off the roster slot the id names, because the roster's kinds are
/// worldgen and worldgen is shared.
pub const MOB_PIG: u8 = 0;
pub const MOB_WOLF: u8 = 1;
/// The stag: prey that only ever runs (`attack = 0`), Rust's deer.
pub const MOB_STAG: u8 = 2;
/// The stray: what leaks out of the sealed vaults once THE SEVERED GATE
/// opens (`ARC.md` §2 act III, "things leak out and roam"). It hatches only
/// while the Gate is open, at a landmark's vault door ([`STRAY_SLOT0`]'s
/// block, `stray_home_of`), roams far from it, and goes to the newest noise
/// in its hearing (`brain::STRAY`): a base going up draws it in. The client
/// draws it with the wolf's model.
pub const MOB_STRAY: u8 = 3;
/// The carrier: a pack beast in a convoy hauling salvage in off the ring
/// road to THE SEVERED GATE (`convoy.rs`). It never fights and is never
/// homed: `mob::step` leaves its [`CARRIER_SLOT0`] block alone and
/// `convoy::step` walks it down the town's road. Killed, its carcass is its
/// load. The client draws it with the stag's model.
pub const MOB_CARRIER: u8 = 4;
/// The lurcher: what most of a lab's dwellers are ([`LAB_SLOT0`]). It hunts
/// by ear alone ([`MobDef::ear`]): stand still and it loses you, crouch and
/// it never hears you.
pub const MOB_LURCHER: u8 = 5;
/// The warden: the one that keeps the deep lab's inner room, and stays by it.
pub const MOB_WARDEN: u8 = 6;
/// The content species — the rows `content/mobs.toml` bakes.
pub const MOB_KINDS: usize = 7;
/// The attack helicopter (`heli.rs`), in [`HELI_SLOT`]. **Not a content
/// species**: past [`MOB_KINDS`], so `MobContent::def` hands back
/// `MobDef::INERT` for it (no hit volume, no hp, no loot) and nothing here
/// steps it — the slot is never homed. It rides the roster for the wire's
/// sake alone.
pub const MOB_HELI: u8 = 7;
pub use crate::heli::HELI_SLOT;
/// THE GATE's sentry guns (`sentry.rs`), in the slots just below the heli's.
/// Not a content species either: the slots are never homed and have no hit
/// volume, and they ride the roster for the wire's sake alone.
pub const MOB_SENTRY: u8 = 8;

/// The first stray's roster slot: [`MAX_STRAYS`] of them, just below the
/// turrets'. A block at the top of the free roster rather than a stride, so
/// the pigs', wolves' and stags' ordinals below it do not move (each
/// species enrols its lowest slots first, and none reaches this high).
/// The block holds the labs' dwellers too, at its top ([`LAB_SLOT0`]).
pub const STRAY_SLOT0: usize = crate::turret::TURRET_SLOT0 - MAX_STRAYS - MAX_LAB_DWELLERS;

/// Whether a roster slot is a stray's, the labs' dwellers among them.
#[inline]
pub const fn is_stray_slot(slot: usize) -> bool {
    slot >= STRAY_SLOT0 && slot < crate::turret::TURRET_SLOT0
}

/// The first of the labs' dwellers (`lab.rs`, [`MAX_LAB_DWELLERS`]). Each is
/// homed in a room of one lab, which also says its species (`lab::dweller`),
/// and leashed to it (`lab::LEASH_CM`); like every stray it stands up only
/// once THE SEVERED GATE opens, which is when the labs' doors do, and never
/// in front of a looter ([`step`]). A lab this island has not got enrols
/// none of its own.
pub const LAB_SLOT0: usize = crate::turret::TURRET_SLOT0 - MAX_LAB_DWELLERS;

/// Whether a roster slot is one of the labs' dwellers.
#[inline]
pub const fn is_lab_slot(slot: usize) -> bool {
    slot >= LAB_SLOT0 && slot < crate::turret::TURRET_SLOT0
}

/// The first carrier's roster slot: [`MAX_CONVOY`] of them, just below the
/// strays', for the strays' reason.
pub const CARRIER_SLOT0: usize = STRAY_SLOT0 - MAX_CONVOY;

/// Whether a roster slot is a convoy carrier's.
#[inline]
pub const fn is_carrier_slot(slot: usize) -> bool {
    slot >= CARRIER_SLOT0 && slot < STRAY_SLOT0
}

/// One roster slot in this many is a predator (`DECISIONS.md` §open,
/// "predator v0"): 256 slots at 1-in-4 is room for 64 wolves (the site
/// guards first) and 191 pigs, the last slot being the heli's
/// ([`HELI_SLOT`]). How many of each take part is the density's
/// ([`targets`]), not this stride's.
///
/// A stride and not a hashed draw, which is the bounded form wall 4 wants:
/// the predator count is a stated number a gate can count rather than a
/// distribution a gate has to sample. What the seed still varies is *where*
/// they live — `home_of` draws per slot — so two shards agree on how many
/// wolves exist and on nothing else about them.
pub(crate) const WOLF_SLOT_EVERY: usize = 4;
/// The stags take the slots two past each wolf's: one in four as well.
pub(crate) const STAG_SLOT_PHASE: usize = 2;

/// Which species a roster slot holds.
///
/// **This function is why the wire carries no species field.** `protocol`
/// v29 rejected a `kind` on `EntityState` on cost — bits on every record of
/// every snapshot, for a value that never changes for the life of an
/// entity — and the rejection is only affordable because the answer is
/// derivable on both sides. A client masks a mob id down to its slot
/// (`slot_of_id`) and asks here; the sim asks here at construction. There
/// is no handshake field, no snapshot bit, and no way for the two sides to
/// disagree about what is chasing you.
///
/// It takes no seed on purpose. It could — `home_of` does — but a species
/// that varied per seed would be a fact the client cannot check against
/// anything, and the roster's *positions* already carry all the per-seed
/// variety a world needs.
#[inline]
pub const fn kind_of(slot: usize) -> u8 {
    if slot == HELI_SLOT {
        MOB_HELI
    } else if crate::sentry::is_sentry_slot(slot) || crate::turret::is_turret_slot(slot) {
        MOB_SENTRY
    } else if is_lab_slot(slot) {
        match crate::lab::dweller(slot - LAB_SLOT0) {
            Some((_, _, kind)) => kind,
            None => MOB_STRAY,
        }
    } else if is_stray_slot(slot) {
        MOB_STRAY
    } else if is_carrier_slot(slot) {
        MOB_CARRIER
    } else if slot.is_multiple_of(WOLF_SLOT_EVERY) {
        MOB_WOLF
    } else if slot % WOLF_SLOT_EVERY == STAG_SLOT_PHASE {
        MOB_STAG
    } else {
        MOB_PIG
    }
}

/// Guards standing at the haven pad, and at each live waystation
/// (`DECISIONS.md` §open, "site guards v0" and "the guard chain").
///
/// **Two numbers rather than one, because a flat roster is the defect.**
/// Guards v0 gave every authored site the same two, so the pad and a
/// waystation cost a player exactly the same to walk up to — while
/// `ci/haven_prize.mjs` gates a strictly rising *prize* chain across three
/// tiers (road shoulder → waystation → pad, each out-paying the one below on
/// yield, rolls and reach). A rising reward against a flat risk is a gradient
/// of **travel time**, which is what `reference/RIPLIST.md` §0's threat frame
/// names: their yields were priced for contested farming and ours were not,
/// so taking the yield without the interruption that balanced it imports half
/// a number.
///
/// The magnitudes are a proposed default and the operator's word is owed on
/// how far the ladder should lean; what is not a preference is the **shape**,
/// and that is what the const block below and `tests/guard.rs` §A hold: the
/// richest site keeps strictly the most, and the tier below it keeps some.
/// The road shoulder keeps none and is the chain's zero.
///
/// **Only the pad keeps a pack** (operator, 2026-10-13: "every monument
/// doesn't need wolves… we should have more roaming"). Rust's animals never
/// spawn on a monument at all (`reference/SPAWN.md` §4, the `Monument`
/// topology veto); only its big monuments are kept, by scientists. The pad
/// is ours, the waystations are its gas stations, and their four wolves went
/// back to the open ground.
pub const HAVEN_GUARDS: usize = 4;
pub const WAYSTATION_GUARDS: usize = 0;

/// Guards an inland site keeps. **Zero, and it follows from the prize.**
///
/// The risk chain is the prize chain's shadow (`ci/haven_prize.mjs`, and the
/// const block below) — that is what the two asserts under [`SITE_GUARDS`]
/// say in the other direction, that the pad may not be cheaper to rob than a
/// waystation and that a waystation may not be free. `terrain::INLAND_CRATES`
/// is 0, so the inland site pays nothing and there is nothing to keep; the
/// assert below is what stops the two drifting apart.
pub const INLAND_GUARDS: usize = 0;

/// Roster slots spent guarding, across every site. A stated number and not
/// a hashed draw, for `WOLF_SLOT_EVERY`'s reason: a gate counts it instead
/// of sampling it. The pad's four, and nothing at the waystations
/// ([`WAYSTATION_GUARDS`]): every other wolf roams.
///
/// **Summed per tier, not per site**, which is the difference
/// `terrain::INLAND_SITES` turns on: the inland tier is in this sum at
/// [`INLAND_GUARDS`] = 0, so a third authored place landed without moving
/// the eight that hunt.
pub const SITE_GUARDS: usize =
    HAVEN_GUARDS + terrain::WAYSTATIONS * WAYSTATION_GUARDS + terrain::INLAND_SITES * INLAND_GUARDS;

const _: () = assert!(
    SITE_GUARDS * WOLF_SLOT_EVERY <= MAX_MOBS,
    "the guard slots run past the roster — every guard is a wolf slot, so \
     SITE_GUARDS * WOLF_SLOT_EVERY is the last slot one can claim"
);
// The chain's shape, at the definition, in the form `terrain.rs` uses for
// the footprints: get it wrong and the crate does not build, so there is no
// version of the tree where the pad is the cheapest site to rob and a suite
// is merely red.
const _: () = assert!(
    HAVEN_GUARDS > WAYSTATION_GUARDS,
    "the pad keeps no more guards than a waystation — the risk chain does \
     not rise where ci/haven_prize.mjs proves the prize chain does"
);
// The same sentence for the tier that pays nothing, in both directions: a
// site with nothing to steal keeps nobody, and a site that starts paying
// starts keeping someone. Arming `terrain::INLAND_CRATES` without arming
// this is the shape that would ship a free crate on the quietest site on the
// island.
const _: () = assert!(
    (terrain::INLAND_CRATES == 0) == (INLAND_GUARDS == 0),
    "the inland tier's guards and its containers disagree — the risk chain \
     is the prize chain's shadow (ci/haven_prize.mjs)"
);
// `guard_site_of` below maps every non-pad guard ordinal onto the WAYSTATION
// block of `Haven::minor`, so the mapping is complete only while that block
// is the whole of the non-pad roster. Arming `INLAND_GUARDS` fires this
// rather than silently homing an inland guard at `minor[0]`.
const _: () = assert!(
    SITE_GUARDS - HAVEN_GUARDS == terrain::WAYSTATIONS * WAYSTATION_GUARDS,
    "the guard roster reaches past the tier guard_site_of can address"
);

/// Which authored site a roster slot keeps, or `None` for the free roster.
/// **Site 0 is the haven pad; 1..=`WAYSTATIONS` index [`Haven::minor`].**
///
/// That range is the WAYSTATION block of `minor`, not all of it — the inland
/// tier occupies the slots after it and keeps nobody ([`INLAND_GUARDS`]).
/// The const block above is what holds the two in step.
///
/// Guards are drawn from the *predator* slots and are not a species: a
/// guard is a wolf that lives at a destination, so `kind_of` still answers
/// what is chasing you and the wire still carries no species field. That is
/// deliberate and it is the reason this landed without a client change —
/// every species match in the client is a `_ =>` fall-through to the pig
/// (`render/mobs.rs`, `sound/voice.rs`, `ui/death.rs`), so a third *kind*
/// would draw and sound as a pig until five separate arms were written.
///
/// Pure in the slot ordinal for `kind_of`'s reason: worldgen the two sides
/// recompute rather than transmit. What the seed still varies is *where* on
/// its site the guard stands.
#[inline]
pub const fn guard_site_of(slot: usize) -> Option<usize> {
    if !slot.is_multiple_of(WOLF_SLOT_EVERY) {
        return None;
    }
    let g = slot / WOLF_SLOT_EVERY;
    if g >= SITE_GUARDS {
        return None;
    }
    // The pad takes the first block of guard ordinals and the waystations
    // divide the rest evenly. Ordering matters only in that it is *stated*:
    // a gate counts per site rather than sampling, so the pad being first is
    // a fact the test reads rather than a property anything depends on.
    if g < HAVEN_GUARDS {
        return Some(0);
    }
    // Unreached while the waystations keep nobody (`SITE_GUARDS` is the
    // pad's alone), and kept for the day they do.
    match (g - HAVEN_GUARDS).checked_div(WAYSTATION_GUARDS) {
        Some(w) => Some(1 + w),
        None => None,
    }
}

/// The footprint a site presents — the same [`terrain::SiteFootprint`] the
/// clutter sweep reads, picked by site index rather than by position, so a
/// guard's leash costs no terrain probe.
#[inline]
fn footprint_of(site: usize) -> terrain::SiteFootprint {
    if site == 0 {
        terrain::HAVEN_FOOTPRINT
    } else {
        // Every lesser tier presents the same footprint — the inland site is
        // a waystation's massing standing somewhere else — so this stays one
        // branch. It is `WAYSTATION_FOOTPRINT` that `site_sweep` and the
        // carve read for every entry of `minor` too.
        terrain::WAYSTATION_FOOTPRINT
    }
}

/// A guard's leash in planar centimetres — **the site's scatter radius, not
/// the species' `roam_cm`**. This is the whole of what makes a guard guard.
///
/// A wolf roams 90 m, which is five and a half pad radii: left on the
/// species number a guard would spend most of its life somewhere else and
/// the crates would be unattended exactly when someone walked up to them.
/// Bound to `SiteFootprint::scatter_m` it holds the ground it was placed
/// on, and the ground is the same disc the sweep already clears.
///
/// It does not shorten a chase. The leash is only consulted when the animal
/// is *not* roused (`brain::far_from_home` is only ruled in calm states), so a guard still charges a player it
/// notices at the wolf's full spook radius and still commits for
/// `flee_ticks` past the last moment they were close — it simply comes home
/// afterwards instead of wandering off with the pad behind it.
#[inline]
pub fn guard_leash_cm(slot: usize) -> Option<i64> {
    guard_site_of(slot).map(|s| (footprint_of(s).scatter_m * 100.0) as i64)
}

/// Item rows one species may drop. Structural cap, not a knob: the bake
/// refuses a longer table rather than truncating one.
pub const MOB_LOOT_ROWS: usize = 6;

/// Noise channels. Disjoint from every channel `terrain.rs` and `world.rs`
/// spend, which is the only property that matters about them.
const CH_MOB_HOME: u32 = 112;
/// Which vault a stray comes out of, and where in front of its door.
const CH_MOB_STRAY: u32 = 113;

/// A stray stands up this far in front of its vault's door, metres: past
/// the door's swing and the capsule, and inside the landmark's apron.
const STRAY_DOOR_MIN_M: f32 = 3.0;
const STRAY_DOOR_SPAN_M: f32 = 5.0;

/// Candidate homes drawn before a roster slot gives up and stays empty.
/// Bounded like the spawn ring's `SPAWN_CANDIDATES` and for the same
/// reason: this runs at world construction, once, and a loop that retried
/// until it succeeded would be a hang on a seed with no land.
const HOME_TRIES: i32 = 24;

/// Ground an animal will stand on. Same walkability shape the spawn ring
/// and the foundation use, so a pig's home is somewhere a player could
/// have built.
const HOME_MAX_SLOPE: f32 = 1.0;

/// One species, as content sees it. Everything here is a number from
/// `content/mobs.toml`; nothing in this struct is chosen in code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobDef {
    /// Hit points at hatch. **Zero means inert** — the same door
    /// `CombatContent::player_hp` uses: a content set that names no
    /// animals leaves the roster empty and nothing hatches, so a shard can
    /// run without wildlife and no code path has to ask whether it should.
    pub hp: u16,
    /// `InputFrame::move_z` while roaming, `0..=127` — the fraction of
    /// `WALK_SPEED` this animal ambles at.
    pub gait: u8,
    /// `move_z` while roused — fleeing *or* charging, one fast gait. The
    /// sprint button rides with it, so the speed ceiling is `SPRINT_SPEED`
    /// rather than `WALK_SPEED`.
    pub flee_gait: u8,
    /// The roused run as written (`mobs.toml` `flee_pct`): a percentage of
    /// `SPRINT_SPEED`. Past 100 the body steps that much faster than the
    /// sprint `flee_gait` tops out at ([`run_scale`]); a wolf outruns you,
    /// as in the reference. 0 and up to 100 change nothing.
    pub run_pct: u16,
    /// How long one rousing lasts, in ticks — the fright's span and the
    /// charge's commitment, one number.
    pub flee_ticks: u16,
    /// Damage per bite. **Zero means this species never fights** — the
    /// same inert door `hp == 0` is for the whole row, so a pacifist
    /// animal is a content row and not a code path.
    pub attack: u16,
    /// Bite reach, planar centimetres.
    pub attack_range_cm: i64,
    /// Ticks between bites. The cooldown is phase-locked — a bite lands
    /// on ticks where `tick % attack_ticks == slot % attack_ticks` — so
    /// it needs no per-mob timer, no new hashed state, and replays for
    /// free (the same trick `MOB_THINK_TICKS` plays with thinking).
    pub attack_ticks: u16,
    /// Percent of max hp at which courage runs out: at or above it a
    /// roused animal charges, below it the same rousing is a flight.
    /// Their boar's own rule — aggressive when whole, flees hurt.
    ///
    /// **Zero is the predator**, and it is the whole of what makes one: a
    /// floor of zero is a floor no wound can go under, so every rousing is
    /// a charge and the animal never breaks off. Prey and hunter differ by
    /// this number and by how far away they notice you, and by nothing in
    /// this file.
    pub brave_pct: u8,
    /// Per mille of the bitten body's corruption meter one bite adds while
    /// the animal is turned ([`Mob::turned`]), before the body's ward
    /// (`exposure::infect`). Zero is a bite that only hurts.
    pub fel_bite: u16,
    /// Leash: planar centimetres from where it last spawned. Past it the
    /// animal heads home instead of wandering — the reference game's own
    /// fix for animals that "ended up at the coast of the island"
    /// (`reference/ANIMALS.md` §2), and the reason nothing here needs to
    /// know how to swim.
    pub roam_cm: i64,
    /// A player closer than this, planar centimetres, is **noticed** — and
    /// what the animal does about it is `brave_pct`'s business, not this
    /// field's. On prey it reads as a fright radius, which is what it was
    /// named for; on a predator the same number is the range it hunts from,
    /// and the two are one field because they are one comparison. The
    /// content validator gates `attack_range_m <= spook_m` on exactly this
    /// reading: nothing bites what it has not noticed.
    ///
    /// Daylight only, since nocturnal senses: [`MobDef::spook_at`] picks
    /// between this and `night_spook_cm` off the world clock.
    pub spook_cm: i64,
    /// The same radius after dusk, planar centimetres — the first number in
    /// this file that the *hour* decides.
    ///
    /// **It is a second radius rather than a multiplier, and it is not
    /// required to be the smaller one**, because the direction is content's
    /// call and not the sim's (wall 7). The shipped roster points it down:
    /// the reference game's 2024 predator rework *reduced* wolf sight at
    /// night, on the grounds that an animal that hunts you in pitch black
    /// "feels a bit like a landmine" — night danger there is a problem of
    /// what the *player* can see, and sharpening the animal on top of it
    /// was the defect they were fixing. No game in the survey publishes a
    /// day→night sense ratio above 1× for one creature; the one published
    /// 2× is a night-only *variant*, which is a different row in this table
    /// and not this field (`DECISIONS.md` §open, "nocturnal senses").
    ///
    /// A rousing already running is untouched by dusk falling across it —
    /// `brain::sense` refreshes `roused_until` while you are inside the radius and
    /// otherwise lets it run out, so a chase that starts in daylight ends
    /// on `flee_ticks` and not on a boundary. That is the desirable shape
    /// and it costs no code: it falls out of refresh-not-recheck.
    pub night_spook_cm: i64,
    /// Ticks between a death and the slot hatching again — **somewhere
    /// new**, drawn fresh from the species' habitat ([`home_of`]), the
    /// reference's refill (`reference/SPAWN.md` §3.5): nothing remembers
    /// where the dead one stood, so a hunted-out valley refills from the
    /// rest of the island and the population drifts toward its best ground.
    pub respawn_ticks: u32,
    /// How many live, per square kilometre of habitat — the reference's
    /// `boar.population` / `wolf.population`, in thousandths. A species'
    /// roster is this times the island's habitat-weighted land
    /// ([`targets`]), so a bigger island carries more animals and a species
    /// that only lives in forest carries fewer. Site guards are on top.
    pub per_km2_milli: u32,
    /// More of them after dark, per cent of `per_km2_milli` (`NOW.md` §0pr
    /// 3): the extra slots this enrols hatch only at night and leave at
    /// daybreak once nobody is near them — the night-only spawn of
    /// `reference/ANIMALS.md` §3. Zero ⇒ the night carries no more.
    pub night_extra_pct: u16,
    /// How much this species likes each biome, per mille, indexed by
    /// `terrain::Biome`: the reference's spawn filter (`reference/SPAWN.md`
    /// §4), as a weight a home draw is accepted at. Beach is always zero —
    /// a home is inland, so the leash never centres on the waterline.
    pub habitat_pm: [u16; terrain::BIOMES],
    /// The animal's hit volume, a cylinder standing on its feet: radius and
    /// height in **centimetres** (`mobs.toml` `body_r_cm` / `body_h_cm`).
    /// What `melee::mob_cast` tests the swing's ray against — so a pig is
    /// 0.8 m tall to a spear because content says so, and a level swing
    /// from a 1.6 m eye passes over it until the hunter looks down. Zero
    /// height is a species nothing can hit, the inert row's shape.
    pub body_r_cm: u16,
    pub body_h_cm: u16,
    /// The sight cone, as the cosine of its half-angle in permille
    /// (`mobs.toml` `sight_deg`, baked). Only a crouched player needs to be
    /// in it: everyone else is heard across the whole notice radius, and a
    /// sneaker outside it is not noticed at all (`brain::sense`, the
    /// reference's `IgnoreNonVisionSneakers`).
    pub sight_dot_pm: i16,
    /// How far this animal answers a pack-mate already on a target,
    /// centimetres. **Zero is solitary** and non-zero is a pack animal: it
    /// runs `brain::WOLF` and takes turns closing in.
    pub pack_cm: i64,
    /// A target holding a lit torch inside this radius is circled, not
    /// bitten, centimetres. Zero fears nothing.
    pub fire_fear_cm: i64,
    /// At most this many animals bite one target at once; the rest of a
    /// pack circles (`brain::Cond::Crowded`). Only a pack design asks.
    pub pack_biters: u8,
    /// Failed routes to one target before the animal gives up on it
    /// (`brain::Cond::GaveUp`); a swimmer spends them all at once.
    pub give_up_tries: u8,
    /// Out of combat this long, ticks — not struck, nobody remembered — an
    /// animal starts to heal (`brain::heal`)…
    pub heal_after_ticks: u32,
    /// …a `heal_parts`th of its max hp every think: this many thinks from
    /// a scratch to whole.
    pub heal_parts: u16,
    /// A pack animal howls for its pack at most this often, ticks.
    pub howl_ticks: u32,
    /// The circle a waiting animal walks round its target, centimetres
    /// (`brain::orbit`); closer than its inner part it backs off first.
    pub orbit_cm: i64,
    /// Percent: the draw an idle animal makes at night, when its stand runs
    /// out, to bed down rather than roam (`brain::Cond::Drowsy`). Only a
    /// design with a way into `Sleep` asks.
    pub sleep_pct: u8,
    /// It hunts by ear alone: only a player on the move and upright is
    /// noticed, a light means nothing to it, and when the steps stop it goes
    /// to where it last heard one (`brain::sense`).
    pub ear: bool,
    /// How far it hears each kind of noise (`noise.rs`).
    pub hear: Hearing,
    /// What the corpse holds: the killing blow stands these rows up as a
    /// ground bag at the death cell (`strike_slot`), and the killer loots it
    /// like any other bag. `NO_ITEM` ends the table.
    pub loot: [ItemStack; MOB_LOOT_ROWS],
}

impl MobDef {
    pub const INERT: Self = Self {
        hp: 0,
        gait: 0,
        flee_gait: 0,
        run_pct: 0,
        flee_ticks: 0,
        attack: 0,
        attack_range_cm: 0,
        attack_ticks: 0,
        brave_pct: 0,
        roam_cm: 0,
        spook_cm: 0,
        night_spook_cm: 0,
        respawn_ticks: 0,
        per_km2_milli: 0,
        night_extra_pct: 0,
        habitat_pm: [0; terrain::BIOMES],
        body_r_cm: 0,
        body_h_cm: 0,
        sight_dot_pm: 0,
        pack_cm: 0,
        fire_fear_cm: 0,
        pack_biters: 0,
        give_up_tries: 0,
        heal_after_ticks: 0,
        heal_parts: 0,
        howl_ticks: 0,
        orbit_cm: 0,
        sleep_pct: 0,
        fel_bite: 0,
        ear: false,
        hear: Hearing::DEAF,
        loot: [ItemStack {
            item: NO_ITEM,
            count: 0,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }; MOB_LOOT_ROWS],
    };

    /// The notice radius in force on `tick`, planar centimetres.
    ///
    /// The whole of the clock's reach into the sim. Everything downstream —
    /// which way the animal points, whether it bites, how long it commits —
    /// is `brave_pct`'s and `flee_ticks`' business exactly as before, so the
    /// hour changes *when an encounter starts* and nothing about how it goes.
    /// That is deliberately the smallest surface that makes the day
    /// different from the night, and it keeps one comparison
    /// (`world::is_night`) as the only new determinism input.
    #[inline]
    pub fn spook_at(&self, tick: u64) -> i64 {
        if crate::world::is_night(tick) {
            self.night_spook_cm
        } else {
            self.spook_cm
        }
    }
}

/// Stacks a site guard's carcass may add to its species' drops
/// (`MobContent::guard_loot`). Structural cap, like `MOB_LOOT_ROWS`.
pub const GUARD_LOOT_ROWS: usize = 2;

/// Tools the butcher table may name. Structural cap, not a knob: the bake
/// refuses a longer table rather than truncating one.
pub const MAX_BUTCHER_TOOLS: usize = 8;

/// What one tool pays from a carcass (`mobs.toml` `[butcher]`): `pct`
/// percent of each cut, and `wear` hundredths of condition per cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButcherRow {
    pub tool: u16,
    pub pct: u16,
    pub wear: u16,
}

impl ButcherRow {
    pub const NONE: Self = Self {
        tool: NO_ITEM,
        pct: 0,
        wear: 0,
    };
}

/// Fel tiers: light, medium, heavy (`ARC.md` §2, `content/mobs.toml`
/// `[[fel_tier]]`). The island's animals start weak and wary on wipe day and
/// harden as the works come back; `works::fel_tier_of` says which tier the
/// island is in, the same function the client draws the tier with.
pub const FEL_TIERS: usize = 3;

/// One fel tier: how far every species' row moves while the island is in it.
/// Percentages of the species' own numbers, so a tier is one row for the
/// whole roster and a species stays the shape content gave it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FelTier {
    /// Hit points, per cent — at hatch, and the ceiling healing climbs to.
    pub hp_pct: u16,
    /// Damage per bite, per cent.
    pub attack_pct: u16,
    /// Every notice radius, per cent: the day and night `spook_cm` (prey's
    /// fright and a hunter's hunting range, one comparison) and each kind
    /// of noise it hears. Never under the species' bite reach: nothing bites
    /// what it has not noticed.
    pub notice_pct: u16,
    /// A fighter's courage floor, per cent of max hp: below it a roused
    /// animal flees rather than charges. Raises `brave_pct`, never lowers
    /// it, so a wolf (0, never breaks off) can be made to break off hurt
    /// while a boar keeps its own 50.
    pub brave_min: u8,
}

impl FelTier {
    /// The species as content wrote it.
    pub const SAME: Self = Self {
        hp_pct: 100,
        attack_pct: 100,
        notice_pct: 100,
        brave_min: 0,
    };

    /// `d` in this tier. Integer arithmetic only (wall 1).
    pub fn apply(&self, d: MobDef) -> MobDef {
        let pct = |v: u16, p: u16| -> u16 {
            if v == 0 {
                0
            } else {
                (v as u32 * p as u32 / 100).clamp(1, u16::MAX as u32) as u16
            }
        };
        let reach = if d.attack > 0 { d.attack_range_cm } else { 0 };
        let cm = |v: i64| -> i64 {
            if v == 0 {
                0
            } else {
                (v * self.notice_pct as i64 / 100).max(reach)
            }
        };
        MobDef {
            hp: pct(d.hp, self.hp_pct),
            attack: pct(d.attack, self.attack_pct),
            brave_pct: if d.attack > 0 {
                d.brave_pct.max(self.brave_min)
            } else {
                d.brave_pct
            },
            spook_cm: cm(d.spook_cm),
            night_spook_cm: cm(d.night_spook_cm),
            hear: Hearing {
                gun_cm: cm(d.hear.gun_cm),
                bow_cm: cm(d.hear.bow_cm),
                strike_cm: cm(d.hear.strike_cm),
                blast_cm: cm(d.hear.blast_cm),
            },
            ..d
        }
    }
}

/// The baked species table (`content::Content::bake_mobs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MobContent {
    pub defs: [MobDef; MOB_KINDS],
    /// What each fel tier does to every row ([`MobContent::at_tier`]).
    pub tiers: [FelTier; FEL_TIERS],
    /// The tools that butcher, and what each pays. Unused rows are
    /// [`ButcherRow::NONE`].
    pub butcher: [ButcherRow; MAX_BUTCHER_TOOLS],
    /// What a site guard's carcass holds on top of its species' `loot`
    /// (`mobs.toml` `[guard]`): the guard's own tier. `NO_ITEM` rows are
    /// empty.
    pub guard_loot: [ItemStack; GUARD_LOOT_ROWS],
}

impl MobContent {
    /// Inert: no species has hit points, so the roster never hatches.
    pub const EMPTY: Self = Self {
        defs: [MobDef::INERT; MOB_KINDS],
        tiers: [FelTier::SAME; FEL_TIERS],
        butcher: [ButcherRow::NONE; MAX_BUTCHER_TOOLS],
        guard_loot: [ItemStack {
            item: NO_ITEM,
            count: 0,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }; GUARD_LOOT_ROWS],
    };

    /// The butcher row for `held`, or `None` for a hand that cannot cut.
    pub fn butcher_for(&self, held: u16) -> Option<ButcherRow> {
        if held == NO_ITEM {
            return None;
        }
        self.butcher
            .iter()
            .find(|r| r.tool == held && r.pct > 0)
            .copied()
    }

    /// The shipped rows' ears (`content/mobs.toml` `hear_m`): a gunshot at
    /// 100 m, a bow at 15, a strike at 25 and a blast at 200.
    pub const FIXTURE_EARS: Hearing = Hearing {
        gun_cm: 10_000,
        bow_cm: 1_500,
        strike_cm: 2_500,
        blast_cm: 20_000,
    };

    /// The fixture the probe and the sim tests run on — the alpha roster's
    /// shape without a content directory. Loot is deliberately `NO_ITEM`
    /// here: item *indices* are a property of the loaded set, and a
    /// fixture that invented them would be asserting against a table it
    /// made up.
    ///
    /// **Both species, because `Mobs::new` makes both.** A fixture that
    /// armed only the pig would leave every wolf slot inert (`hp == 0`
    /// never hatches), so a third of the roster would silently not exist
    /// and every test here would be measuring a world the shipped content
    /// does not produce — the shape of an assertion that passes for the
    /// wrong reason.
    pub fn probe_fixture() -> Self {
        let mut c = Self::EMPTY;
        c.defs[MOB_PIG as usize] = MobDef {
            hp: 80,
            gait: 63,
            flee_gait: 127,
            run_pct: 0,
            flee_ticks: 90,
            attack: 15,
            attack_range_cm: 200,
            attack_ticks: 60,
            brave_pct: 50,
            roam_cm: 6_000,
            spook_cm: 1_200,
            // Prey's flinch is not clock-keyed: the reference changed its
            // predator's senses and said nothing about its boar's, and
            // `reference/BALANCE.md` §6.2 refuses a difference with no
            // mechanism behind it. Equal here is a statement, not a stub —
            // `the_clock_moves_the_hunter_and_not_the_prey` reads it.
            night_spook_cm: 1_200,
            respawn_ticks: 9_000,
            // The shipped rows' density and habitat (`content/mobs.toml`).
            per_km2_milli: 5_000,
            night_extra_pct: 0,
            habitat_pm: [0, 1_000, 1_000, 300, 150, 100, 0],
            // The client draws a pig 0.78 m high and 1.5 m long
            // (`render/mobs.rs` PIG_H_M / PIG_LEN_M); a cylinder of this
            // radius covers the body's width and most of its length, and
            // the height is the drawn one. The shipped rows in
            // `content/mobs.toml` say the same, which
            // `client/tests/mob_volume.rs` holds — it caught them 2 cm
            // apart the first time it ran.
            body_r_cm: 55,
            body_h_cm: 78,
            // 240° of sight, the shipped row's: a 120° blind spot behind.
            sight_dot_pm: -500,
            pack_cm: 0,
            fire_fear_cm: 0,
            // The brain's numbers, the shipped rows' (every species carries
            // the same today).
            pack_biters: 2,
            give_up_tries: 3,
            heal_after_ticks: 1_800,
            heal_parts: 40,
            howl_ticks: 600,
            orbit_cm: 700,
            sleep_pct: 40,
            fel_bite: 0,
            ear: false,
            hear: Self::FIXTURE_EARS,
            loot: [ItemStack {
                item: NO_ITEM,
                count: 0,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }; MOB_LOOT_ROWS],
        };
        c.defs[MOB_WOLF as usize] = MobDef {
            hp: 100,
            gait: 69,
            flee_gait: 107,
            run_pct: 0,
            flee_ticks: 180,
            attack: 20,
            attack_range_cm: 200,
            attack_ticks: 60,
            brave_pct: 0,
            roam_cm: 9_000,
            spook_cm: 3_000,
            night_spook_cm: 1_500,
            respawn_ticks: 9_000,
            per_km2_milli: 2_000,
            night_extra_pct: 0,
            habitat_pm: [0, 400, 1_000, 1_000, 200, 800, 1_000],
            body_r_cm: 60,
            body_h_cm: 85,
            sight_dot_pm: -500,
            pack_cm: 4_000,
            fire_fear_cm: 800,
            pack_biters: 2,
            give_up_tries: 3,
            heal_after_ticks: 1_800,
            heal_parts: 40,
            howl_ticks: 600,
            orbit_cm: 700,
            sleep_pct: 40,
            fel_bite: 0,
            ear: false,
            hear: Self::FIXTURE_EARS,
            loot: [ItemStack {
                item: NO_ITEM,
                count: 0,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }; MOB_LOOT_ROWS],
        };
        // The stray: the fixture wolf's fight, the shipped row's leash, ear
        // and density, no pack, no fire, no bed. It hatches only once a
        // work past act II burns, so a fixture world without one never
        // stands a stray up.
        c.defs[MOB_STRAY as usize] = MobDef {
            roam_cm: 30_000,
            night_spook_cm: 3_000,
            respawn_ticks: 18_000,
            per_km2_milli: 1_000,
            habitat_pm: [0, 1_000, 1_000, 1_000, 1_000, 1_000, 1_000],
            sight_dot_pm: -174,
            pack_cm: 0,
            fire_fear_cm: 0,
            sleep_pct: 0,
            hear: Self::STRAY_EARS,
            ..c.defs[MOB_WOLF as usize]
        };
        // The carrier: the pig's senses with no bite, no density and the
        // stag's body, carrying a little of the work fixture's two inputs
        // (`works::WorksContent::probe_fixture`). It stands up only in a
        // convoy, so a fixture world without one never meets it.
        let mut load = c.defs[MOB_PIG as usize].loot;
        load[0] = ItemStack {
            item: 0,
            count: 3,
            ..ItemStack::EMPTY
        };
        load[1] = ItemStack {
            item: 1,
            count: 1,
            ..ItemStack::EMPTY
        };
        c.defs[MOB_CARRIER as usize] = MobDef {
            hp: 120,
            gait: 100,
            attack: 0,
            attack_range_cm: 0,
            attack_ticks: 0,
            brave_pct: 0,
            per_km2_milli: 0,
            habitat_pm: [0; terrain::BIOMES],
            body_r_cm: 55,
            body_h_cm: 130,
            sleep_pct: 0,
            loot: load,
            ..c.defs[MOB_PIG as usize]
        };
        // The labs' two: the shipped rows' senses and leashes. They stand up
        // only behind an open Gate, as the strays do.
        c.defs[MOB_LURCHER as usize] = MobDef {
            hp: 80,
            flee_gait: 120,
            run_pct: 95,
            flee_ticks: 30,
            attack: 25,
            body_r_cm: 62,
            body_h_cm: 75,
            roam_cm: 2_400,
            spook_cm: 800,
            night_spook_cm: 800,
            respawn_ticks: 54_000,
            per_km2_milli: 0,
            habitat_pm: [0; terrain::BIOMES],
            orbit_cm: 300,
            ear: true,
            hear: Self::LAB_EARS,
            ..c.defs[MOB_STRAY as usize]
        };
        c.defs[MOB_WARDEN as usize] = MobDef {
            hp: 500,
            gait: 50,
            flee_gait: 95,
            attack: 45,
            attack_range_cm: 300,
            roam_cm: 900,
            spook_cm: 800,
            night_spook_cm: 800,
            respawn_ticks: 108_000,
            per_km2_milli: 0,
            habitat_pm: [0; terrain::BIOMES],
            body_r_cm: 93,
            body_h_cm: 133,
            orbit_cm: 400,
            hear: Self::LAB_EARS,
            ..c.defs[MOB_STRAY as usize]
        };
        c
    }

    /// The shipped stray's ears (`content/mobs.toml` `mob.stray` `hear_m`):
    /// a gunshot at 150 m, a bow at 20, a strike at 60 and a blast at 300.
    pub const STRAY_EARS: Hearing = Hearing {
        gun_cm: 15_000,
        bow_cm: 2_000,
        strike_cm: 6_000,
        blast_cm: 30_000,
    };

    /// The labs' own two's (`mob.lurcher`, `mob.warden`): any of it, from
    /// anywhere in one lab.
    pub const LAB_EARS: Hearing = Hearing {
        gun_cm: 6_000,
        bow_cm: 2_000,
        strike_cm: 4_000,
        blast_cm: 10_000,
    };

    pub fn def(&self, kind: u8) -> MobDef {
        self.defs
            .get(kind as usize)
            .copied()
            .unwrap_or(MobDef::INERT)
    }

    /// The table as it stands in fel tier `tier`: every row moved by that
    /// tier's [`FelTier`]. A copy on the stack, so the tick that asks for it
    /// allocates nothing (wall 2).
    pub fn at_tier(&self, tier: u8) -> Self {
        let t = self.tiers[(tier as usize).min(FEL_TIERS - 1)];
        let mut c = *self;
        if t != FelTier::SAME {
            for d in c.defs.iter_mut() {
                *d = t.apply(*d);
            }
        }
        c
    }

    /// The table with every notice radius at `pct` per cent on top of what
    /// the tier made it (`works::KNOB_NOTICE_PCT`: what leaks out of the open
    /// Gate hears a noisy base from further off). 100 is the table as it is.
    pub fn roused(mut self, pct: u32) -> Self {
        if pct != 100 {
            let t = FelTier {
                notice_pct: pct.min(u16::MAX as u32) as u16,
                ..FelTier::SAME
            };
            for d in self.defs.iter_mut() {
                *d = t.apply(*d);
            }
        }
        self
    }
}

/// One roster slot. Every field a tick can move is hashed
/// (`world.rs::state_hash`) — **`home_q*` and `homed` are not**. `homed` is
/// the enrolment, a function of the seed and the content; a home is drawn
/// at each hatch and the body is set to it on the same line, so a
/// disagreement about where an animal *lives* is caught by the body's hash
/// on the tick it hatches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mob {
    pub kind: u8,
    /// Standing in the world. False either because it is dead and waiting
    /// on `respawn_at`, or because this slot does not take part.
    pub alive: bool,
    /// The slot takes part: enrolled on the first armed tick because its
    /// species' density reaches it ([`targets`]), or it guards a site that
    /// exists. A slot never enrolled never hatches.
    pub homed: bool,
    /// Enrolled only by the night's extra density
    /// ([`MobDef::night_extra_pct`]): hatches after dusk and leaves at
    /// daybreak once dormant. Enrolment, like `homed`: not hashed.
    pub night_only: bool,
    pub hp: u16,
    pub body: Body,
    /// Heading, on the wire's yaw scale. The animal's whole steering state:
    /// `movement::step` turns it into a direction through the same LUT a
    /// player's view yaw goes through, and the snapshot ships it as the
    /// facing a client draws.
    pub yaw: u16,
    /// `InputFrame::move_z` this animal is currently walking at. Zero is
    /// grazing — standing still is a *state*, not the absence of one.
    pub gait: i8,
    /// The brain's memory of its target runs until this tick (0 = never
    /// roused): refreshed while the target is noticed, left to run out when
    /// it is not, so a chase or a flight outlasts the last sighting by
    /// `flee_ticks` (`brain::sense`).
    pub roused_until: u64,
    /// What the brain is doing, and how that state's last think went
    /// (`brain::RUNNING` / `FINISHED` / `FAILED`).
    pub state: AiState,
    pub status: u8,
    /// The state's timer: `brain::Cond::Timer` holds from this tick on.
    pub state_until: u64,
    /// The remembered target, a player slot, or `brain::NO_TARGET`.
    pub target: u16,
    /// The senses notice nobody but an attacker until this tick — how an
    /// animal that gave up on a target it could not reach stays given up.
    pub calm_until: u64,
    /// Failed routes to the current target, in a row.
    pub tries: u8,
    /// Stuck detection: where the body stood last think, and how many
    /// thinks running it has walked without getting anywhere.
    pub last_qx: i32,
    pub last_qz: i32,
    pub stuck: u8,
    /// The heading the brain wants while no route is being walked (facing
    /// a bite, circling, bolting with nowhere planned).
    pub want_yaw: u16,
    /// Which point of its rounds a guard walks to next.
    pub leg: u8,
    /// The brain's position memory (the reference's position slots): the
    /// last noise it heard, remembered until `poi_until`. Prey runs from
    /// it, a hunter goes to see.
    pub poi_qx: i32,
    pub poi_qz: i32,
    pub poi_until: u64,
    /// The tick it was last struck — the out-of-combat clock its healing
    /// runs off (`brain::heal`).
    pub hurt_at: u64,
    /// The tick it last howled for its pack (`MobDef::howl_ticks`).
    pub howled_at: u64,
    /// Struck before it had noticed anyone. A pack animal answers that by
    /// backing off, calling its pack and coming back with it (the
    /// reference's reworked wolf); cleared once it closes in again.
    pub ambushed: bool,
    /// The route being walked (`nav.rs`).
    pub path: NavPath,
    /// Awake, as of the last think tick. Recomputed there and not per
    /// tick, so a dormant animal costs one comparison a tick.
    pub awake: bool,
    /// Turned: standing in the green as of the last think
    /// (`blight::turns`). It fights from the top fel tier's row, its bite
    /// corrupts, and the wire sends it as the animal's `lit`.
    pub turned: bool,
    /// Home, in position quanta — the leash's centre and the hatch point.
    pub home_qx: i32,
    pub home_qz: i32,
    /// Tick this slot may hatch on. Zero on a fresh world, so every homed
    /// slot hatches on tick 1 under armed content.
    pub respawn_at: u64,
    /// A bred brain's choice in force, one past its action index
    /// (`brain::NET_CHARGE`…): whether a chase bites, which way a circle
    /// runs. Zero for an animal no net drives, which is every animal unless
    /// content installs one (`brain::Nets`).
    pub pick: u8,
    /// Under a bred brain, the tick its current hunt began or it last
    /// pressed in (chasing or biting), whichever is later; zero with no
    /// target. The engagement budget (`brain::NET_STALE_TICKS`) runs off
    /// it. Always zero without a net.
    pub pressed_at: u64,
}

/// The roster: fixed slots, one species each ([`kind_of`]), of which the
/// species' density decides how many take part ([`targets`]).
///
/// Built in `World::new` beside `terrain::haven`, and drawing nothing: a
/// slot's home is drawn when it hatches (`hatch`), fresh every time, the
/// reference's refill. Which slots take part is decided once, on the first
/// tick content is armed, from the island's land survey ([`survey`]) —
/// `homed` is that enrolment, and a slot never enrolled never hatches.
#[derive(Clone)]
pub struct Mobs {
    /// Boxed: 256 slots is ~50 kB, past what `World`'s stack construction
    /// and wasm's shadow stack should carry (`crate::boxed_array`).
    pub m: Box<[Mob; MAX_MOBS]>,
    /// The island's land per biome, taken once when the roster enrols.
    /// Worldgen, not state: a pure function of the seed, so it is neither
    /// hashed nor saved.
    pub survey: Survey,
}

impl Mobs {
    /// Every slot's species and facing. Allocation once, at construction;
    /// no terrain probe — homes are the hatch's business.
    pub fn new(seed: u64, _haven: &Haven) -> Self {
        let mut m: Box<[Mob; MAX_MOBS]> = crate::boxed_array(Mob::default());
        for (slot, mob) in m.iter_mut().enumerate() {
            mob.kind = kind_of(slot);
            mob.target = NO_TARGET;
            // Facing drawn per slot so a fresh world is not a parade of
            // pigs all pointing at +Z.
            mob.yaw = ((cell_hash(seed, slot as i32, -1, CH_MOB_HOME) & 0xFF) as u16) << 8;
            mob.want_yaw = mob.yaw;
        }
        Self {
            m,
            survey: Survey::default(),
        }
    }

    /// How many slots take part. The gate reads this; nothing in the sim
    /// does.
    pub fn homed(&self) -> usize {
        self.m.iter().filter(|m| m.homed).count()
    }

    pub fn alive(&self) -> usize {
        self.m.iter().filter(|m| m.alive).count()
    }

    /// Survey the island and enrol each species' first [`targets`] slots,
    /// once — on the first tick a species is armed.
    fn enrol(&mut self, seed: u64, haven: &Haven, mc: &MobContent) {
        self.survey = survey(seed);
        let day = targets(mc, &self.survey, false);
        let night = targets(mc, &self.survey, true);
        for (slot, mob) in self.m.iter_mut().enumerate() {
            mob.homed = takes_part(seed, haven, slot, mc, &night);
            mob.night_only = mob.homed && !takes_part(seed, haven, slot, mc, &day);
        }
    }
}

/// Land per biome, square metres, indexed by `terrain::Biome`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Survey {
    pub land_m2: [u32; terrain::BIOMES],
    pub done: bool,
}

/// The survey grid's pitch, metres: 32 × 32 samples over the island.
const SURVEY_M: f32 = 128.0;

/// The island's land, biome by biome — the reference's "fraction of the
/// map this population can live on" (`reference/SPAWN.md` §3.1), measured
/// by asking the terrain on a grid instead of baking a byte field.
pub fn survey(seed: u64) -> Survey {
    let n = (terrain::ISLAND_SIZE / SURVEY_M) as i32;
    let cell = (SURVEY_M * SURVEY_M) as u32;
    let mut land_m2 = [0u32; terrain::BIOMES];
    for i in 0..n {
        for j in 0..n {
            let x = (i as f32 + 0.5) * SURVEY_M;
            let z = (j as f32 + 0.5) * SURVEY_M;
            let h = terrain::height(seed, x, z);
            if h <= terrain::BEACH_MAX_H {
                continue;
            }
            land_m2[terrain::biome_at(seed, h, x, z) as usize] += cell;
        }
    }
    Survey {
        land_m2,
        done: true,
    }
}

/// How many of each species live: habitat-weighted land × density, the
/// reference's `targetCount` (`reference/SPAWN.md` §3.3), capped at the
/// slots the roster has for it. Wolves count free wolves only; the site
/// guards are on top. `night` adds each species' `night_extra_pct`.
pub fn targets(mc: &MobContent, survey: &Survey, night: bool) -> [usize; MOB_KINDS] {
    let mut out = [0usize; MOB_KINDS];
    for (kind, n) in out.iter_mut().enumerate() {
        let def = mc.def(kind as u8);
        if def.hp == 0 {
            continue;
        }
        let mut km2 = 0.0f32;
        for (b, m2) in survey.land_m2.iter().enumerate() {
            km2 += *m2 as f32 * 1e-6 * def.habitat_pm[b] as f32 * 1e-3;
        }
        let pct = if night {
            100 + def.night_extra_pct as u32
        } else {
            100
        };
        let milli = (def.per_km2_milli as u64 * pct as u64 / 100) as f32;
        let want = crate::fmath::floor_i32(km2 * milli * 1e-3 + 0.5).max(0);
        *n = (want as usize).min(capacity(kind as u8));
    }
    out
}

/// Slots the roster has for a species, guards aside: every slot
/// [`kind_of`] answers it for (the heli and the sentries answer their own).
pub const fn capacity(kind: u8) -> usize {
    let mut n = 0;
    let mut s = 0;
    while s < MAX_MOBS {
        if kind_of(s) == kind && !is_lab_slot(s) {
            n += 1;
        }
        s += 1;
    }
    if kind == MOB_WOLF {
        n - SITE_GUARDS
    } else {
        n
    }
}

/// A slot's place among its species' free slots, in slot order — which is
/// the order they enrol in. `None` for a guard, a sentry and the heli. The
/// sentries and the heli sit at the top of the roster, so no free slot has
/// one below it.
pub const fn ordinal(slot: usize) -> Option<usize> {
    if slot == HELI_SLOT
        || crate::sentry::is_sentry_slot(slot)
        || crate::turret::is_turret_slot(slot)
        || is_carrier_slot(slot)
        || is_lab_slot(slot)
        || guard_site_of(slot).is_some()
    {
        return None;
    }
    match kind_of(slot) {
        MOB_WOLF => Some(slot / WOLF_SLOT_EVERY - SITE_GUARDS),
        MOB_STAG => Some(slot / WOLF_SLOT_EVERY),
        MOB_STRAY => Some(slot - STRAY_SLOT0),
        // The odd slots.
        _ => Some(slot / 2),
    }
}

/// Does this slot take part under `mc`? A guard when wolves are armed and
/// its post exists (an unplaced waystation keeps nobody); a free slot when
/// its ordinal is under its species' target.
fn takes_part(
    seed: u64,
    haven: &Haven,
    slot: usize,
    mc: &MobContent,
    want: &[usize; MOB_KINDS],
) -> bool {
    let kind = kind_of(slot);
    // A carrier is stood up by its convoy (`convoy.rs`), never enrolled.
    if kind == MOB_HELI || kind == MOB_SENTRY || kind == MOB_CARRIER || mc.def(kind).hp == 0 {
        return false;
    }
    match (ordinal(slot), guard_site_of(slot)) {
        (Some(i), _) => i < want[kind as usize],
        (None, Some(site)) => guard_home_of(seed, haven, slot, site).is_some(),
        // A lab's dwellers, wherever the island has their lab.
        (None, None) => {
            is_lab_slot(slot) && crate::lab::dweller_home(&haven.marks, slot - LAB_SLOT0).is_some()
        }
    }
}

/// The entity id of a roster slot. The high bit is the species-vs-player
/// question answered for the client (`limits::MOB_ID_TAG`); the low bits
/// are the slot, which is also how a client looks the animal back up.
#[inline]
pub fn mob_id(slot: usize) -> u32 {
    MOB_ID_TAG | slot as u32
}

/// The roster slot an entity id names, or `None` for a player.
#[inline]
pub fn slot_of_id(id: u32) -> Option<usize> {
    if id & MOB_ID_TAG == 0 {
        return None;
    }
    let slot = (id & !MOB_ID_TAG) as usize;
    (slot < MAX_MOBS).then_some(slot)
}

/// One landed bite, parked for `world::tick` to apply. The roster loop
/// cannot write a player — it holds the array immutably so the whole
/// roster reads one consistent tick — so a bite is a record here and a
/// mutation there, the same split `BoxStore::spill` uses for the same
/// borrow.
#[derive(Clone, Copy, Debug, Default)]
pub struct Bite {
    pub mob_slot: u8,
    pub victim: u16,
    pub damage: u16,
    pub range_cm: u16,
    /// Per mille of corruption the bite carries (`MobDef::fel_bite`, when
    /// turned), before the victim's ward.
    pub fel: u16,
}

/// The tick's bites, bounded (wall 4). The cap is generous by construction:
/// only a thinking animal can bite, so at most `MAX_MOBS / MOB_THINK_TICKS`
/// (+1 rounding) land per tick. **Overflow drops the bite** — a full
/// buffer is a merciful tick, never a panic and never a queue.
pub struct Bites {
    entries: [Bite; crate::limits::MAX_MOB_BITES_PER_TICK],
    len: usize,
}

impl Default for Bites {
    fn default() -> Self {
        Self::new()
    }
}

impl Bites {
    pub const fn new() -> Self {
        Self {
            entries: [Bite {
                mob_slot: 0,
                victim: 0,
                damage: 0,
                range_cm: 0,
                fel: 0,
            }; crate::limits::MAX_MOB_BITES_PER_TICK],
            len: 0,
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub fn entries(&self) -> &[Bite] {
        &self.entries[..self.len]
    }

    #[inline]
    pub(crate) fn push(&mut self, b: Bite) {
        if self.len < self.entries.len() {
            self.entries[self.len] = b;
            self.len += 1;
        }
    }
}

/// Turn rate while walking a route: eight LUT entries (11.25°) a tick,
/// ~340°/s. The reference's newest animals turn through an arc rather than
/// on the spot (its `LimitedTurnNavAgent`); this is the same idea at the
/// capsule's scale, and it is what makes a route read as a walk.
pub const MOB_TURN_STEP: u16 = 8 << 8;

/// A heading this far off the one wanted is turned on the spot rather than
/// walked round, so a sharp corner is a pivot and not a loop around it.
const TURN_IN_PLACE: u16 = 64 << 8;

/// The tick's pack calls, bounded (wall 4): the roster slots that howled.
/// `world::tick` turns each into an `EV_HOWL` after the roster has stepped,
/// `Bites`' split for `Bites`' reason. **Overflow drops the howl's sound**,
/// never the call — the pack answers off the roster.
pub struct Howls {
    slots: [u8; crate::limits::MAX_HOWLS_PER_TICK],
    len: usize,
}

impl Default for Howls {
    fn default() -> Self {
        Self::new()
    }
}

impl Howls {
    pub const fn new() -> Self {
        Self {
            slots: [0; crate::limits::MAX_HOWLS_PER_TICK],
            len: 0,
        }
    }

    #[inline]
    pub fn clear(&mut self) {
        self.len = 0;
    }

    #[inline]
    pub fn entries(&self) -> &[u8] {
        &self.slots[..self.len]
    }

    #[inline]
    pub(crate) fn push(&mut self, slot: u8) {
        if self.len < self.slots.len() {
            self.slots[self.len] = slot;
            self.len += 1;
        }
    }
}

/// One tick of the whole roster.
///
/// Order is slot order, which is the fixed order determinism wants, and the
/// pass is over `MAX_MOBS` regardless of how many are alive — a scan whose
/// length depends on liveness is a scan whose cost is a player's business.
/// Every slot thinks against one `brain::peers` snapshot, taken before the
/// first body moves and refreshed slot by slot as each one decides.
#[allow(clippy::too_many_arguments)]
pub fn step(
    seed: u64,
    haven: &crate::terrain::Haven,
    tick: u64,
    day_tick: u64,
    sense_pm: u32,
    mc: &MobContent,
    fel_mc: &MobContent,
    blight: &crate::blight::Now,
    cols: &ColIndex,
    occ: &mut Occupants,
    mobs: &mut Mobs,
    players: &[Player; MAX_PLAYERS],
    lit: &[bool; MAX_PLAYERS],
    noises: &crate::noise::Noises,
    nav: &mut Nav,
    bites: &mut Bites,
    howls: &mut Howls,
    nets: &brain::Nets,
    tier: u8,
    gate_open: bool,
) {
    bites.clear();
    howls.clear();
    nav.begin_tick();
    if !mobs.survey.done && mc.defs.iter().any(|d| d.hp > 0) {
        mobs.enrol(seed, haven, mc);
    }
    let mut peers = brain::peers(&mobs.m, tick);
    let mut ground = Ground {
        seed,
        haven,
        cols,
        occ,
    };
    for slot in 0..MAX_MOBS {
        // A pack- or herd-mate dens round its leader's home, if the leader
        // is up.
        let leader_home = group_leader_of(slot)
            .filter(|&l| l != slot && mobs.m[l].alive)
            .map(|l| (mobs.m[l].home_qx, mobs.m[l].home_qz));
        let mob = &mut mobs.m[slot];
        if !mob.homed {
            continue;
        }
        // The island's row, and the row it fights from while turned.
        let island = mc.def(mob.kind);
        let fel = fel_mc.def(mob.kind);
        let mut def = if mob.turned { fel } else { island };
        // The night's extra animals (`MobDef::night_extra_pct`) keep the
        // dark's hours: they hatch only after dusk, and at daybreak one
        // nobody is near simply goes — dormant, so no player sees it vanish.
        let day = mob.night_only && !crate::world::is_night(day_tick);
        if !mob.alive {
            // Hatching is the one thing a dormant slot still does. It is
            // cheap, it is off a tick comparison, and an animal that only
            // came back when somebody was standing there to watch would be
            // a shard whose population depends on who logged in.
            // Always as the island's animal: the next think turns it. A
            // stray waits behind its sealed door until THE SEVERED GATE
            // opens (`works::gate_open_of`), and from then on comes out of
            // one whenever its slot is empty. The labs' dwellers wait the
            // same, whatever their species, and never stand up in front of a
            // looter: a lab refills once it is empty.
            let sealed = is_stray_slot(slot) && !gate_open;
            if island.hp > 0 && tick >= mob.respawn_at && !day && !sealed {
                if is_lab_slot(slot) && visited(haven, players, slot) {
                    mob.respawn_at = tick + HOME_RETRY_TICKS;
                } else {
                    hatch(seed, haven, tick, slot, mob, &island, leader_home);
                }
            }
            continue;
        }
        if day && !mob.awake {
            mob.alive = false;
            mob.respawn_at = tick;
            continue;
        }

        // The think tick, phase-offset by slot: `MAX_MOBS / MOB_THINK_TICKS`
        // animals decide on any given tick and the rest only walk.
        if tick % MOB_THINK_TICKS == (slot as u64) % MOB_THINK_TICKS {
            // Turned or not, before it decides: the think reads the row it
            // now fights from.
            turn(seed, blight, mob, &island, &fel);
            def = if mob.turned { fel } else { island };
            let mut ctx = brain::Ctx {
                tick,
                day_tick,
                sense_pm,
                players,
                lit,
                noises,
                howls: &mut *howls,
                peers: &peers,
                nav,
                ground: &mut ground,
                net: nets.get(mob.kind, tier),
                netted: false,
                pick: brain::NO_PICK,
            };
            ctx.nav.down = is_lab_slot(slot);
            brain::think(&mut ctx, slot, &def, mob, bites);
            ctx.nav.down = false;
            peers[slot] = brain::Peer::of(mob, tick);
        }
        if !mob.awake {
            continue;
        }
        let frame = drive(mob, &def);
        let scale = run_scale(&def, &frame);
        movement::step_scaled(seed, haven, cols, ground.occ, &mut mob.body, &frame, scale);
    }
}

/// `hp` carried from a row of max `from` to one of max `to`, the same share
/// of it. Integer, and rounded up, so a turn never kills a 1-hp animal; the
/// identity when the two rows agree.
pub fn rescale_hp(hp: u16, from: u16, to: u16) -> u16 {
    if from == to {
        return hp;
    }
    if from == 0 || to == 0 {
        return hp.min(to);
    }
    (u32::from(hp) * u32::from(to))
        .div_ceil(u32::from(from))
        .clamp(1, u32::from(to)) as u16
}

/// Whether the animal turns this think (`blight::turns` on the depth at its
/// feet), carrying its wounds across the edge into the other row's scale.
fn turn(seed: u64, now: &crate::blight::Now, mob: &mut Mob, island: &MobDef, fel: &MobDef) {
    let x = mob.body.qx as f32 * POS_XZ_Q;
    let z = mob.body.qz as f32 * POS_XZ_Q;
    let feet = mob.body.qy as f32 * POS_Y_Q;
    let d = crate::blight::depth(now, seed, x, z, feet).any();
    let want = crate::blight::turns(mob.turned, d);
    if want == mob.turned {
        return;
    }
    mob.hp = if want {
        rescale_hp(mob.hp, island.hp, fel.hp)
    } else {
        rescale_hp(mob.hp, fel.hp, island.hp)
    };
    mob.turned = want;
}

/// The body's input for this tick: the route's next corner (or the brain's
/// heading when there is no route), turned toward at `MOB_TURN_STEP`, at
/// the think's gait. Arriving stops the body where it arrived; what it does
/// next is the next think's business. A running state sprints unless the
/// animal is limping (`brain::limping`).
fn drive(mob: &mut Mob, def: &MobDef) -> InputFrame {
    let want = if mob.path.active() {
        match nav::waypoint(&mut mob.path, mob.body.qx, mob.body.qz) {
            Some((tx, tz)) => nav::yaw_toward(
                (tx - mob.body.qx) as f32,
                (tz - mob.body.qz) as f32,
                mob.yaw,
            ),
            None => {
                mob.gait = 0;
                mob.want_yaw
            }
        }
    } else {
        mob.want_yaw
    };
    mob.yaw = nav::turn_toward(mob.yaw, want, MOB_TURN_STEP);
    let move_z = if nav::yaw_gap(mob.yaw, want) > TURN_IN_PLACE {
        0
    } else {
        mob.gait
    };
    InputFrame {
        yaw: mob.yaw,
        move_z,
        buttons: if matches!(mob.state, AiState::Chase | AiState::Flee) && !brain::limping(def, mob)
        {
            BTN_SPRINT
        } else {
            0
        },
        ..InputFrame::default()
    }
}

/// How much faster than a player's sprint this frame runs: `run_pct` / 100
/// while sprinting at full gait, else exactly 1.
fn run_scale(def: &MobDef, frame: &InputFrame) -> f32 {
    if def.run_pct > 100 && frame.buttons & BTN_SPRINT != 0 && frame.move_z == 127 {
        f32::from(def.run_pct) * 0.01
    } else {
        1.0
    }
}

/// Whether an awake, living player is in the lab dweller `slot` lives in, or
/// on its stair.
fn visited(haven: &Haven, players: &[Player; MAX_PLAYERS], slot: usize) -> bool {
    let Some((k, ..)) = crate::lab::dweller(slot - LAB_SLOT0) else {
        return false;
    };
    players.iter().any(|p| {
        p.active && !p.sleeping && !p.dead && {
            let at = crate::lab::layer(
                &haven.marks,
                p.body.qx as f32 * POS_XZ_Q,
                p.body.qy as f32 * POS_Y_Q,
                p.body.qz as f32 * POS_XZ_Q,
            );
            crate::lab::lab_of(at) == Some(k)
        }
    })
}

/// A failed home draw tries again this many ticks later, with fresh draws,
/// and so does a dweller whose lab has somebody in it.
const HOME_RETRY_TICKS: u64 = 30;

/// Stand the animal up at a fresh home, with an empty head: its post for a
/// guard, a den round its leader for a pack-mate, and anywhere its habitat
/// takes it otherwise ([`home_of`]).
fn hatch(
    seed: u64,
    haven: &crate::terrain::Haven,
    tick: u64,
    slot: usize,
    mob: &mut Mob,
    def: &MobDef,
    leader_home: Option<(i32, i32)>,
) {
    if is_lab_slot(slot) {
        post(seed, haven, slot, mob, def);
        return;
    }
    let home = match guard_site_of(slot) {
        Some(site) => guard_home_of(seed, haven, slot, site),
        None if is_stray_slot(slot) => stray_home_of(seed, haven, slot, tick),
        None => leader_home
            .and_then(|l| den_of(seed, haven, slot, tick, l))
            .or_else(|| home_of(seed, haven, slot, tick, def)),
    };
    let Some((x, z)) = home else {
        mob.respawn_at = tick + HOME_RETRY_TICKS;
        return;
    };
    stand_up(seed, haven, mob, def, x, z);
}

/// Stand a lab's dweller up at home, on its own floor, which the ground
/// under it need not be: a lab may be two levels deep.
pub(crate) fn post(seed: u64, haven: &Haven, slot: usize, mob: &mut Mob, def: &MobDef) {
    let Some((x, y, z)) = crate::lab::dweller_home(&haven.marks, slot - LAB_SLOT0) else {
        return;
    };
    stand_up(seed, haven, mob, def, x, z);
    mob.body.qy = movement::quant_y(y);
}

/// Stand the animal up at `(x, z)`, which becomes its home, whole and with
/// an empty head: the tail of every hatch, and how a convoy stands its
/// carriers up at the road's end (`convoy.rs`).
pub(crate) fn stand_up(
    seed: u64,
    haven: &crate::terrain::Haven,
    mob: &mut Mob,
    def: &MobDef,
    x: f32,
    z: f32,
) {
    mob.home_qx = movement::quant_xz(x);
    mob.home_qz = movement::quant_xz(z);
    // `Body::at` puts the capsule on the heightfield — the same one the
    // home was chosen against at construction, so this lands standing.
    // Re-quantized from the stored quanta rather than kept as floats:
    // the home IS its quantized value, and dequantizing it here is what
    // makes a hatch bit-identical to the construction that placed it.
    let x = mob.home_qx as f32 * POS_XZ_Q;
    let z = mob.home_qz as f32 * POS_XZ_Q;
    mob.body = Body::at(seed, haven, x, z);
    mob.hp = def.hp;
    mob.turned = false;
    mob.alive = true;
    mob.gait = 0;
    mob.roused_until = 0;
    mob.awake = false;
    mob.state = AiState::Idle;
    mob.status = brain::RUNNING;
    mob.state_until = 0;
    mob.target = NO_TARGET;
    mob.calm_until = 0;
    mob.tries = 0;
    mob.last_qx = mob.body.qx;
    mob.last_qz = mob.body.qz;
    mob.stuck = 0;
    mob.want_yaw = mob.yaw;
    mob.poi_until = 0;
    mob.hurt_at = 0;
    mob.howled_at = 0;
    mob.ambushed = false;
    mob.pick = 0;
    mob.pressed_at = 0;
    mob.path.clear();
}

/// Land one already-taken swing on the animal in `slot` — the one
/// `melee::cast` found the ray entering first.
///
/// The pick is no longer here (it was the planar cone every other target
/// got, and `melee.rs`'s header says why it went); what is left is the
/// consequence, which is the same as it was.
///
/// **The kill leaves a body, not a payment.** The loot rows stand up as a
/// ground bag at the death position (`Backpacks::stand_up` — the same
/// container a player's death, a barrel and a broken box already use), so
/// the killer walks over and opens it like any bag, and nothing new
/// crosses the wire. The reference's real interaction is a butchering
/// *verb* on the corpse — a tool-gated harvest — and that is a swing at
/// this bag with a blade (`melee::carcass_cast`, `Backpacks::butcher`).
///
/// Two exits pay nothing, both the bag store's own policy, restated here
/// because this is a call site wall 4 reads: an **inert ladder**
/// (`base_ticks == 0`, content that never armed backpacks) stands up no
/// bag, so a kill under such a set drops nothing rather than inventing a
/// lifetime; and a **full store** evicts the bag nearest its own despawn
/// (`BAG_GONE_EVICTED`), exactly as a player death does.
///
/// Returns true when the animal took the hit.
#[allow(clippy::too_many_arguments)]
pub fn strike_slot(
    cc: &CombatContent,
    bc: &BackpackContent,
    mc: &MobContent,
    tick: u64,
    attacker: usize,
    lit: bool,
    players: &[Player; MAX_PLAYERS],
    mobs: &mut Mobs,
    bags: &mut Backpacks,
    events: &mut EventQueue,
    slot: usize,
) -> bool {
    let a = &players[attacker];
    if !a.active || a.hp == 0 || slot >= mobs.m.len() {
        return false;
    }
    let Some(def) = cc.swing_melee(held_item(a)) else {
        return false;
    };
    hurt_slot(
        bc,
        mc,
        tick,
        Some(attacker),
        players,
        mobs,
        bags,
        events,
        slot,
        def.body_damage(lit),
    )
}

/// Land `damage` on the animal in `slot` from the player in `attacker` —
/// a swing ([`strike_slot`]) or a shot (`ranged::MobShot`, which is how an
/// arrow or a bullet reaches an animal at all). `None` is a shot whose
/// shooter has left: the animal still takes it and still runs, with nobody
/// to turn on. Returns true when the animal took the hit.
#[allow(clippy::too_many_arguments)]
pub fn hurt_slot(
    bc: &BackpackContent,
    mc: &MobContent,
    tick: u64,
    attacker: Option<usize>,
    players: &[Player; MAX_PLAYERS],
    mobs: &mut Mobs,
    bags: &mut Backpacks,
    events: &mut EventQueue,
    slot: usize,
    damage: u16,
) -> bool {
    if slot >= mobs.m.len() || !mobs.m[slot].alive || mobs.m[slot].hp == 0 || damage == 0 {
        return false;
    }
    let attacker = attacker.filter(|&i| i < players.len() && players[i].active);

    let species = mc.def(mobs.m[slot].kind);
    let mob = &mut mobs.m[slot];
    let died = damage >= mob.hp;
    mob.hp -= damage.min(mob.hp);
    // Hurt is the other way into a flight, and the only one that does not
    // need the attacker to be close: shot from range, the animal still runs.
    // The attacker becomes the target whoever the animal was minding — the
    // reference's `Attacked` event — and a hit ends any sulk it was in.
    mob.ambushed = mob.roused_until <= tick;
    mob.roused_until = tick + species.flee_ticks as u64;
    mob.awake = true;
    mob.calm_until = 0;
    mob.hurt_at = tick;
    if let Some(attacker) = attacker {
        if mob.target != attacker as u16 {
            mob.tries = 0;
        }
        mob.target = attacker as u16;
        // EV_HIT is the attacker's own fact and the server routes it by
        // `a`, so a tagged mob id in `b` reaches the hand that swung or
        // fired and nothing else — the hitmarker, exactly as a player hit
        // draws it.
        events.push(
            EV_HIT,
            players[attacker].id,
            mob_id(slot),
            crate::world::hit_c(crate::collide::Part::Chest, damage),
        );
    }
    if !died {
        return true;
    }
    mob.alive = false;
    mob.hp = 0;
    mob.respawn_at = tick + species.respawn_ticks as u64;

    // The corpse: the loot rows, packed into a bag standing where the
    // animal died. The killer's inventory is untouched until they press
    // the loot verb on it or butcher it with a blade — which is what makes
    // the take a choice. `owner` is the
    // dead animal's own tagged id, the field's meaning ("who died")
    // applied to a body that was never a player; the wire never carries
    // it (world.rs, `EV_BAG_DROPPED`).
    let mut items = [ItemStack::default(); INV_SLOTS];
    let mut n = 0usize;
    let guard: &[ItemStack] = if guard_site_of(slot).is_some() {
        &mc.guard_loot
    } else {
        &[]
    };
    for row in species.loot.iter().chain(guard) {
        if row.item == NO_ITEM || row.count == 0 {
            continue;
        }
        items[n] = *row;
        n += 1;
    }
    let (qx, qy, qz) = (mob.body.qx, mob.body.qy + BAG_Y_OFFSET_Q, mob.body.qz);
    bags.stand_up(bc, qx, qy, qz, mob_id(slot), &items, tick, events);
    true
}

/// Free wolves den together in packs of these sizes, in turn: the
/// reference's reworked wolves come one to four to a pack (its 2024 rework
/// raised the cap from 3 to 4), and a pack is only a pack if its members
/// live within call of each other (`MobDef::pack_cm`). A stated pattern and
/// not a hashed draw, for `WOLF_SLOT_EVERY`'s reason: a gate counts packs.
pub const PACK_SIZES: [usize; 6] = [4, 3, 2, 4, 1, 3];
/// Stags keep herds of one to five (the reference's deer), sized in turn.
pub const HERD_SIZES: [usize; 5] = [4, 2, 5, 1, 3];

/// The first ordinal of the group `o` falls in, groups sized `sizes` in turn.
const fn group_start(o: usize, sizes: &[usize]) -> usize {
    let mut cycle = 0;
    let mut i = 0;
    while i < sizes.len() {
        cycle += sizes[i];
        i += 1;
    }
    let base = o / cycle * cycle;
    let r = o % cycle;
    let mut acc = 0;
    i = 0;
    while i < sizes.len() {
        if r < acc + sizes[i] {
            return base + acc;
        }
        acc += sizes[i];
        i += 1;
    }
    base
}

/// A pack-mate's den is drawn this far around its leader's home.
const DEN_MIN_M: f32 = 4.0;
const DEN_SPAN_M: f32 = 10.0;
const CH_MOB_DEN: u32 = 116;

/// The first slot of the pack a free predator slot belongs to, or `None`
/// for prey and for guards (whose pack is their post). Pure in the slot,
/// like `kind_of`.
pub const fn pack_leader_of(slot: usize) -> Option<usize> {
    if kind_of(slot) != MOB_WOLF {
        return None;
    }
    let g = slot / WOLF_SLOT_EVERY;
    if g < SITE_GUARDS {
        return None;
    }
    let free = g - SITE_GUARDS;
    Some((SITE_GUARDS + group_start(free, &PACK_SIZES)) * WOLF_SLOT_EVERY)
}

/// The first slot of the herd a stag slot belongs to, or `None` for every
/// other slot. Pure in the slot, like `kind_of`.
pub const fn herd_leader_of(slot: usize) -> Option<usize> {
    if slot % WOLF_SLOT_EVERY != STAG_SLOT_PHASE || kind_of(slot) != MOB_STAG {
        return None;
    }
    Some(group_start(slot / WOLF_SLOT_EVERY, &HERD_SIZES) * WOLF_SLOT_EVERY + STAG_SLOT_PHASE)
}

/// The leader of whatever group a slot lives in — a wolf's pack or a
/// stag's herd. Its members den round the leader's home and roam round
/// the leader.
pub const fn group_leader_of(slot: usize) -> Option<usize> {
    match pack_leader_of(slot) {
        Some(l) => Some(l),
        None => herd_leader_of(slot),
    }
}

/// Which pack a slot answers, or `None` for the solitary: a guard's pack is
/// its post, a free predator's is its den's leader and a stag's its herd's.
/// Pure in the slot. Only a pack-mate's call is answered — the reference's
/// howl carries to the wolf's own pack and nobody else's.
pub const fn pack_of(slot: usize) -> Option<u16> {
    // Guard packs sit past every slot, so no free pack's leader can share
    // an id with a post however big the roster grows.
    if let Some(site) = guard_site_of(slot) {
        return Some((MAX_MOBS + site) as u16);
    }
    match group_leader_of(slot) {
        Some(l) => Some(l as u16),
        None => None,
    }
}

/// A den for a pack-mate: an annulus around the leader's home, rejected
/// against exactly what `home_of` rejects. `None` sends the slot back to
/// an ordinary home — a lone wolf is still a wolf.
fn den_of(
    seed: u64,
    haven: &Haven,
    slot: usize,
    tick: u64,
    (lqx, lqz): (i32, i32),
) -> Option<(f32, f32)> {
    let (lx, lz) = (lqx as f32 * POS_XZ_Q, lqz as f32 * POS_XZ_Q);
    for attempt in 0..HOME_TRIES {
        let h = cell_hash(seed, slot as i32, draw_key(tick, attempt), CH_MOB_DEN);
        let r = DEN_MIN_M + ((h & 0xFFFF) as f32 / 65536.0) * DEN_SPAN_M;
        let (fx, fz) = yaw_dir((((h >> 16) & 0xFF) as u16) << 8);
        let (x, z) = (lx + fx * r, lz + fz * r);
        if terrain::height(seed, x, z) <= terrain::BEACH_MAX_H
            || terrain::slope(seed, x, z) >= HOME_MAX_SLOPE
            || terrain::in_haven(haven, x, z)
            || terrain::in_waystation(haven, x, z)
            || crate::town::covers(&haven.town, x, z, 20.0)
            || crate::monument::covers(&haven.ziggurat, x, z, 20.0)
            || crate::landmark::covers(&haven.marks, x, z, 20.0)
        {
            continue;
        }
        return Some((x, z));
    }
    None
}

/// The draws a hatch on `tick` takes are its own: the tick keys them, so a
/// slot that respawns lands somewhere new and a retry draws afresh.
#[inline]
fn draw_key(tick: u64, attempt: i32) -> i32 {
    (tick as i32).wrapping_mul(HOME_TRIES).wrapping_add(attempt)
}

/// A home for one free roster slot, drawn from its species' habitat:
/// uniform over the island square, rejected against the same walkability
/// the spawn ring uses and the authored sites, then **accepted at the
/// species' weight for the biome it lands in** (`MobDef::habitat_pm`) —
/// the reference's spawn filter, a soft weight times hard rejections
/// (`reference/SPAWN.md` §4).
///
/// Uniform-and-reject rather than the reference game's quadtree importance
/// sampler (`reference/SPAWN.md` §3.1–3.2). Theirs exists because their
/// spawn filter is a baked byte field over a map file that has to be
/// sampled proportionally without scanning; ours can simply *ask the
/// terrain* at any point. What we do steal is the structure they got
/// right: **sample cheaply and approximately, reject exactly.**
fn home_of(seed: u64, haven: &Haven, slot: usize, tick: u64, def: &MobDef) -> Option<(f32, f32)> {
    for attempt in 0..HOME_TRIES {
        let h = cell_hash(seed, slot as i32, draw_key(tick, attempt), CH_MOB_HOME);
        let x = ((h & 0xFFFF) as f32 / 65536.0) * terrain::ISLAND_SIZE;
        let z = (((h >> 16) & 0xFFFF) as f32 / 65536.0) * terrain::ISLAND_SIZE;
        // Inland: above the beach band, so the leash's centre is never
        // somewhere the "go home" rule would immediately fire on.
        let ht = terrain::height(seed, x, z);
        if ht <= terrain::BEACH_MAX_H {
            continue;
        }
        // The habitat, before the costlier checks: a draw in ground the
        // species avoids is refused at its weight.
        let biome = terrain::biome_at(seed, ht, x, z);
        if ((h >> 32) % 1000) as u16 >= def.habitat_pm[biome as usize] {
            continue;
        }
        if terrain::slope(seed, x, z) >= HOME_MAX_SLOPE {
            continue;
        }
        // The two authored sites are the map's meeting places (TERRAIN.md
        // §8). A pig standing in the haven's loot pad on every wipe is a
        // free kill on a schedule, which is the opposite of what a
        // destination is for. The landmarks too: Rust's animal populations
        // all exclude its `Monument` topology, so nothing dens in one and
        // a wolf met there is passing through.
        if terrain::in_haven(haven, x, z)
            || terrain::in_waystation(haven, x, z)
            || crate::town::covers(&haven.town, x, z, 20.0)
            || crate::monument::covers(&haven.ziggurat, x, z, 20.0)
            || crate::landmark::covers(&haven.marks, x, z, 20.0)
        {
            continue;
        }
        return Some((x, z));
    }
    None
}

/// A stray comes out of a vault: one landmark's sealed door, drawn per
/// hatch among the island's live landmarks, and it stands up a few metres
/// in front of it — inside a quarter turn either side of where the door
/// faces, which `landmark::vault_face` turns to open ground. The door is
/// its home and the leash's centre, so its roam (`roam_m`, far wider than a
/// wolf's) spreads outward from the landmark across the island.
///
/// Rejected like a guard's apron (the land line, the slope) and against the
/// landmark's own boxes, which a body standing in a wall would be shoved
/// out of. An island with no landmark keeps its strays behind no door at
/// all: the slot retries and stays empty.
fn stray_home_of(seed: u64, haven: &Haven, slot: usize, tick: u64) -> Option<(f32, f32)> {
    let live = haven.marks.iter().filter(|m| m.live).count();
    if live == 0 {
        return None;
    }
    for attempt in 0..HOME_TRIES {
        let h = cell_hash(seed, slot as i32, draw_key(tick, attempt), CH_MOB_STRAY);
        let pick = (h % live as u64) as usize;
        let Some(m) = haven.marks.iter().filter(|m| m.live).nth(pick) else {
            continue;
        };
        let mut k = 0;
        let door = loop {
            match crate::landmark::anchor(m, k) {
                Some((x, z, yaw, terrain::Occupant::Vault)) => break Some((x, z, yaw)),
                Some(_) => k += 1,
                None => break None,
            }
        };
        let Some((vx, vz, yaw)) = door else {
            continue;
        };
        // ±32 of the bearing byte's 256 is a quarter turn either side.
        let spread = (((h >> 16) & 0x3F) as u8).wrapping_sub(32);
        let (fx, fz) = yaw_dir((yaw.wrapping_add(spread) as u16) << 8);
        let r = STRAY_DOOR_MIN_M + ((h >> 24) & 0xFFFF) as f32 / 65536.0 * STRAY_DOOR_SPAN_M;
        let (x, z) = (vx + fx * r, vz + fz * r);
        if terrain::height(seed, x, z) <= terrain::LAND_MIN_H
            || terrain::slope(seed, x, z) >= HOME_MAX_SLOPE
        {
            continue;
        }
        let feet = terrain::ground(seed, haven, x, z);
        if crate::landmark::blocks(&haven.marks, x, z, feet + 0.1, 0.6, 1.0)
            || crate::lab::blocks(&haven.marks, 0, x, z, feet + 0.1, 0.6, 1.0)
            || crate::lab::sweep(&haven.marks, x, z) > 0.0
        {
            continue;
        }
        return Some((x, z));
    }
    None
}

/// Where a site guard stands: the **swept apron**, the annulus between its
/// site's `swept_m` and `scatter_m`.
///
/// Both radii come from the site's own [`terrain::SiteFootprint`] and each
/// is doing a job. The outer one is the leash, so a guard placed outside it
/// would walk home on its first think. The inner one is the floor the
/// clutter sweep already clears for the site's structures — the crate ring
/// and the shelter — so drawing outside it is what keeps a guard from
/// hatching inside a container it would then be shoved out of every tick.
/// The apron is also simply where a guard belongs: between the road and the
/// prize, with the crates at its back.
///
/// Uniform by *area*, which is why the draw is on r² and not on r; the
/// straightforward version crowds every guard onto the inner edge. The
/// bearing is the yaw LUT's, so no trigonometry enters wall 1's float list.
///
/// A waystation the solver never filled has no apron and no guard: the slot
/// stays unhomed, which is the same honest empty a slot that found no land
/// gets, and `step` skips it for the same reason.
fn guard_home_of(seed: u64, haven: &Haven, slot: usize, site: usize) -> Option<(f32, f32)> {
    let (sx, sz) = if site == 0 {
        (haven.x, haven.z)
    } else {
        let w = &haven.minor[site - 1];
        if !w.live {
            return None;
        }
        (w.x, w.z)
    };
    let fp = footprint_of(site);
    let lo2 = fp.swept_m * fp.swept_m;
    let hi2 = fp.scatter_m * fp.scatter_m;
    for attempt in 0..HOME_TRIES {
        let h = cell_hash(seed, slot as i32, attempt, CH_MOB_HOME);
        let t = (h & 0xFFFF) as f32 / 65536.0;
        let r = (lo2 + t * (hi2 - lo2)).sqrt();
        let (fx, fz) = yaw_dir((((h >> 16) & 0xFF) as u16) << 8);
        let x = sx + fx * r;
        let z = sz + fz * r;
        // **The land line, not the beach band** — the one place a guard's
        // walkability differs from a wanderer's, and it is not a loosened
        // check, it is a different question.
        //
        // `BEACH_MAX_H` (sea + 2 m) is a *margin*: `home_of` keeps the free
        // roster well clear of the water so a leash centre is never
        // somewhere the go-home rule fires on, and so nothing has to learn
        // to swim. But the haven is scored for low relief near the coast
        // road, and on real seeds the pad lands inside that margin — seed
        // 1's pad centre is at **1.28 m**, under the 2.0 band, with the
        // crates and the shelter standing on it regardless. Rejecting the
        // apron for that refuses to guard exactly the destinations the
        // solver likes best; measured, seed 1 had **no** admissible bearing
        // at any radius and seed 42 had roughly half.
        //
        // `LAND_MIN_H` (sea + 0.6 m) is the question actually being asked —
        // terrain.rs calls it "the land line: ground below this is water's
        // edge, not somewhere a thing stands or a road runs", and scatter
        // and the coast road already share it. A guard stands where the
        // road runs.
        if terrain::height(seed, x, z) <= terrain::LAND_MIN_H {
            continue;
        }
        if terrain::slope(seed, x, z) >= HOME_MAX_SLOPE {
            continue;
        }
        return Some((x, z));
    }
    None
}
