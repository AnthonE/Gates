//! Ranged v0 — the bow fires, the arrow flies, the trunk stops it.
//! **Hitscan v0 (2026-08-19) is the same module with the flight deleted**:
//! a firearm resolves its whole reach on the tick the trigger is pulled,
//! through the same two questions in the same order (`world_stop`, then
//! `nearest_body`), so a bullet and an arrow cannot disagree about what a
//! trunk is. Until it landed the revolver was a **charged dead end** — a
//! rare barrel drop with a recipe, a research rung and a craftable round,
//! all of which a player could pay for before pulling the trigger on
//! nothing, because `bake_combat` dropped every row that was not melee,
//! throwable or bow. It announces itself with `EV_SHOT` at speed zero —
//! see `hitscan` for why that pattern was free to spend.
//!
//! Until this module `combat.rs` exposed `strike` and `raid` and nothing
//! else, so every fight on the island was a walk-up club fight while
//! `content/weapons.toml` had carried a bow, a crossbow, their ammo and
//! their ballistics since the content crate was written — validated,
//! balance-checked, hashed into the content hash, and thrown away at
//! `bake_combat`'s `if w.kind != WeaponKind::Melee { continue; }`. The data
//! was armed and the sim could not read it.
//!
//! # Everything here is an integer
//!
//! An arrow's position is millimetres and its velocity is **millimetres per
//! tick**, both `i32`, and the whole integration is integer addition. The
//! conversion out of `content`'s metres-per-second happens once, at bake,
//! and never again — which is the quantize-both-sides law (CLAUDE.md's trap
//! list) applied to a projectile. Two things fall out of it: there is no
//! per-tick rounding to accumulate over a second of flight, and native and
//! wasm cannot disagree about a path, because there is no float in it. The
//! only floats are at the two ends — the launch direction, read from the two
//! angle LUTs, and the collision queries, which take metres because
//! `terrain` and `collide` do.
//!
//! # What stops an arrow, and in what order
//!
//! Ground, occupants and building pieces are **point samples** along the
//! tick's segment, `ARROW_STEP_MM` apart; bodies are an exact planar
//! closest-approach against the same segment. That split is deliberate. The
//! world's stop is a *distance along the segment*, and a body is only hit if
//! its closest approach comes **before** that distance — which is the whole
//! of the judge's ask, that a shot stopped by a trunk does not reach the
//! body behind it. Sampling the world and solving for the body is what makes
//! the comparison exact rather than a race between two samplers.
//!
//! # What v0 does not do
//!
//! No damage falloff — the schema has no curve to read.
//!
//! **A bullet is lag-compensated and an arrow is not, since 2026-08-30**, and
//! the asymmetry is the design rather than a gap: `hitscan` resolves on the
//! tick its trigger came down, so its bodies are put back where the shooter's
//! screen had them (`Pose::Rewound`), while `step` is one tick of a flight
//! launched earlier and stays present-tick (`Pose::Live`). `Pose`'s own doc
//! carries the argument and `DECISIONS.md` §open carries the launch half.
//!
//! **"No headshots" stood here until 2026-08-30** and is the third clause
//! of this header to outlive its truth, after the bow and after the wall
//! chip. A head is a band off the top of the body cylinder
//! (`collide::HEAD_BAND_M`) and a hit whose line crosses it pays the
//! weapon's `head_pct`, which had been priced, banded and
//! content-hashed since the content crate and dropped at the bake every
//! time (`reference/PROJECTILES.md` §9.4). The rule is §7's — the most
//! significant part **along the segment**, so `nearest_body` carries the
//! span the shot spent inside the body and `part_crossed` is the overlap.
//!
//! **Melee still has none**, and that half of the old sentence stays true
//! for the reason it always gave: `combat::strike` resolves feet-to-feet in
//! a plane, so there is no height for a band to test. `MeleeDef` has no
//! such field.
//!
//! **A shot chips the wall it stops on, since 2026-08-28** (ranged
//! structure damage v0) — this paragraph said it did not, for as long as
//! there has been a bow. `content/weapons.toml` has given the bow, the
//! crossbow and the revolver a `structure = 1` since the content crate was
//! written; the column was parsed, range-checked, balance-checked and
//! folded into the content hash, and `bake_ranged` dropped it one line
//! before `RangedDef` could hold it. The same "armed and unread" shape as
//! the whole bow before hitscan v0, one column down.
//!
//! It is not a second damage path. `world_stop` already knew a shot had
//! stopped on a piece — that is what `SURF_BUILT` means — and all that was
//! missing was **which** piece, so [`collide::shot_stop`] now names the
//! address the walk already had in hand and threw away. The write is
//! `deploy::damage_piece`, the same one a swing uses, through
//! `World::chip`; the sides, the removal budget and the `EV_STRUCT_HIT`
//! payload were `combat::raid`'s and are `World::chip`'s now, for a swing
//! and a shot alike (melee aim v1), and are not restated here.
//!
//! **A deployable stops one now too** (2026-08-28, `NOW.md` §0mk item 2).
//! It was a different hole in a different walk — `shot_stop` reads edges,
//! diagonals and planes and no bit of `ColMasks::solid` — so an arrow
//! passed through a furnace rather than failing to damage one, and the
//! body walk had reached the same volume through a separate function
//! (`collide::deploy_blocked`) since deploy collision v0.
//! `collide::deploy_stop` is that function with a projectile's profile,
//! asked last in `world_stop`'s ladder, and `Struck` is what lets one
//! four-part address say which of the two stores it came out of. Arrows
//! still do not come back (`reference/PROJECTILES.md` §9.7).
//!
//! **An arrow flies at its own size now** (catalogue v1). Pieces stop it
//! through `collide::shot_blocked` — a point at the arrow's altitude,
//! inflated by `ARROW_R_M` — where it used to ride `collide::blocked` and
//! be a 1.7 m capsule that could not thread a gap a body could not walk.
//! That was stated here as a debt ("the honest fix is a radius parameter
//! on `collide`"), and the window is what called it in: a shape whose
//! whole contract is *blocks a body and not a shot* is unbuildable while
//! every shot is shaped like a body. Trees and bodies still stop arrows
//! exactly as before; only the piece query changed profile.
//!
//! **A floor stops it too, since 2026-08-25** (shot planes v0). Until then
//! `shot_blocked` read edges and diagonals and no plane, so an arrow fired
//! down inside a base fell through every storey and landed on the dirt as
//! `SURF_GROUND` — and a roof was cover you could see through, which is the
//! half a raider notices. The body walk has read those bits since piece
//! flanks v0; the two movers now share the slab set, and where they
//! deliberately differ is written down at each shape rather than left to
//! whichever walk was written first. It costs the same walk, at the sample
//! point rather than over the sweep: a plane is crossed vertically, and the
//! vertical step between two taps is at most `ARROW_STEP_MM`, under the band
//! a slab presents.

use crate::collide::{self, ColIndex, Part, CAPSULE_RADIUS_M, HEAD_BAND_M};
use crate::combat::{held_gun, held_item, set_held_gun, CombatContent, GunState};
use crate::craft::{inv_count, inv_take};
use crate::gather::{inv_add_spilling, GatherContent, ItemStack, NO_ITEM};
use crate::input::{BTN_AIM, BTN_PRIMARY, BTN_SPRINT};
use crate::limits::{
    ARROW_STEP_MM, INV_SLOTS, MAX_ARROWS, MAX_ARROWS_PER_OWNER, MAX_ARROW_LIFE_TICKS,
    MAX_ARROW_SUBSTEPS, MAX_HITSCAN_MARK_SAMPLES, MAX_HITSCAN_SAMPLES, MAX_PELLETS, MAX_PLAYERS,
};
use crate::movement::{POS_XZ_Q, POS_Y_Q};
use crate::occupy::Occupants;
use crate::pitch_lut::pitch_dir;
use crate::rewind::{Rewind, RewindPose};
use crate::spent::{SpentArrows, SpentRec};
use crate::terrain;
use crate::world::{
    EventQueue, Player, EV_AMMO, EV_HEALTH, EV_HIT, EV_HURT, EV_IMPACT, EV_RELOAD,
    EV_RELOAD_REFUSED, EV_SHOT,
};
use crate::yaw_lut::yaw_dir;

// ── Reload v1 ────────────────────────────────────────────────────────────
//
// The mechanic a body-part ladder needs to be legible. `rate_ticks` alone
// makes a firefight an unbroken stream of identical clicks, and the
// difference between a leg and a chest is then only a slightly longer
// stream; with a magazine, missing has a price. The magazine is the gun's
// own, in its stack's data (`combat::GunState`), and
// the wait is paid on `Player::next_swing`, the field gather, melee and
// both ranged paths already share — so a reload stops a swing and a swing
// stops a reload, with no second clock to keep in step.

/// Not holding a weapon that takes a magazine — bare hands, a hatchet, or
/// a bow (which spends straight out of the quiver by design; see
/// `RangedDef::magazine`).
pub const REFUSE_RL_HAND: u32 = 1;
/// The arm is busy: mid-cadence from a shot or a swing, or already
/// reloading. One code for all three because they are one field
/// (`Player::next_swing`) and the sentence the player is owed is the same.
pub const REFUSE_RL_BUSY: u32 = 2;
/// The magazine is already full. Its own code rather than a silent no-op:
/// a key that did nothing must say so (`EV_CRAFT_REFUSED`'s posture).
pub const REFUSE_RL_FULL: u32 = 3;
/// The trigger was pulled on an empty magazine — the dry click.
///
/// A refusal and not a shot, and separate from [`REFUSE_RL_DRY`] because
/// the two sentences differ: this one is *reload*, that one is *you have
/// no rounds at all*. Bounded by the weapon's cadence — `hitscan` pays
/// `rate_ticks` before it refuses, exactly as it does for a shot, so a
/// held trigger raises at most one of these per `rate_ticks`.
pub const REFUSE_RL_EMPTY: u32 = 4;
/// A reload was asked for and the pack holds none of the round it needs.
///
/// "The round it needs" and not "any round": a magazine that already holds
/// one kind tops up with that kind or not at all, because mixing would fire
/// the wrong item and hand back the wrong item on the next unload.
pub const REFUSE_RL_DRY: u32 = 5;
/// An unload asked of a magazine that holds nothing (`unload`).
pub const REFUSE_RL_UNLOADED: u32 = 6;
/// The highest reason above, named rather than counted — the discipline
/// `REFUSE_G_MAX` and `EV_MAX` apply to a value domain, so the wire's
/// field width is checked against a constant and not against a memory.
pub const REFUSE_RL_MAX: u32 = REFUSE_RL_UNLOADED;

/// Pack a magazine's state into one `u32` event field: loaded in the high
/// half, the weapon's ceiling in the low half.
///
/// Both halves travel together on purpose. `client-core` holds no content
/// tables at all — it is a wire and prediction layer — so a client told
/// only "four loaded" cannot draw `4/6`, and a client told the ceiling once
/// at a catalog drip would have to keep a second table in step with the
/// content hash. One field, stated in full on every event that moves it,
/// is `EV_KNOWN`'s self-healing shape: the next statement repairs every
/// loss before it.
pub fn mag_pair(loaded: u16, ceiling: u16) -> u32 {
    (loaded as u32) << 16 | ceiling as u32
}

/// The loaded count out of [`mag_pair`].
pub fn mag_loaded(pair: u32) -> u16 {
    (pair >> 16) as u16
}

/// The magazine's ceiling out of [`mag_pair`].
pub fn mag_ceiling(pair: u32) -> u16 {
    (pair & 0xFFFF) as u16
}

/// Fill the held weapon's magazine from the pack, and pay the beat.
///
/// Returns `true` when rounds moved. Every other path raises exactly one
/// `EV_RELOAD_REFUSED` and returns `false` — a key that did nothing says
/// which nothing, because a reload key that is silent when the magazine is
/// full is indistinguishable from one that is silent because the verb is
/// unbuilt.
///
/// **Order matters and it is the container-verb order, not the arithmetic
/// one.** `CLAUDE.md`'s trap list: the item-move verb is the most bug-prone
/// thing in the reference and it fails as a *kick*, because validation ran
/// against the wrong side of the mutation. So every refusal here is decided
/// before `inv_take` is called, and the pack is debited by exactly what the
/// magazine is credited in the same two statements.
pub fn reload(
    tick: u64,
    cc: &CombatContent,
    gc: &GatherContent,
    events: &mut EventQueue,
    p: &mut Player,
    spill: &mut [ItemStack; INV_SLOTS],
) -> bool {
    let item = held_item(p);
    let refuse = |events: &mut EventQueue, why: u32, pair: u32| {
        events.push(EV_RELOAD_REFUSED, p.id, (item as u32) << 16 | why, pair);
    };
    // A hand that cannot hold a magazine. `held_ranged` filters on
    // `damage > 0`, so an unarmed or unbaked row lands here rather than
    // reaching the slot index below.
    let Some(def) = cc.held_ranged(item) else {
        refuse(events, REFUSE_RL_HAND, 0);
        return false;
    };
    // An extended magazine holds more (`attach.rs`).
    let mut g = held_gun(p);
    let def = cc.modded(def, g.mods);
    // A bow: `R` picks the next kind of arrow it carries (Rust holds `R`
    // for a wheel of the kinds you carry; one press a kind is the same
    // choice). A bow spends straight out of the quiver, so there is no
    // cylinder to fill — `magazine == 0` is read as exactly that.
    if def.magazine == 0 && !def.hitscan {
        return switch_round(tick, cc, events, p, &def);
    }
    if def.magazine == 0 {
        refuse(events, REFUSE_RL_HAND, 0);
        return false;
    }
    let loaded = g.loaded;
    let pair = mag_pair(loaded, def.magazine);
    // Mid-cadence, mid-swing or mid-reload — one field, one sentence.
    // Checked before the full test so that spamming the key during a
    // reload reads as "busy" rather than as "full" the instant it lands.
    if tick < p.next_swing {
        refuse(events, REFUSE_RL_BUSY, pair);
        return false;
    }
    // **R on a full magazine changes the ammo**, Rust's ammo pick: the next
    // kind along the gun's list the pack carries — HV, incendiary, a slug —
    // is loaded in place of what is in it, which goes back to the pack. With
    // one kind carried the magazine is simply full, and says so.
    let next_kind = (loaded >= def.magazine)
        .then(|| next_carried(p, &def, g.round))
        .flatten();
    if loaded >= def.magazine && next_kind.is_none() {
        refuse(events, REFUSE_RL_FULL, pair);
        return false;
    }
    // Which round. A magazine already holding one kind tops up with that
    // kind while the pack carries it; an empty one takes the first round in
    // the weapon's preference order the shooter is actually carrying, which
    // is `draw`'s rule and `hitscan`'s.
    //
    // **The ammo switch** (`NOW.md` §0mag 2): a part-full magazine whose
    // kind the pack has run out of adopts the next carried kind, and the
    // rounds it held go back to the pack first — the reference's
    // `StartReload`, which refunds the partial magazine and loads the new
    // round. Mixing is still never done: the old kind leaves before the new
    // one goes in.
    let held_kind = g.round != NO_ITEM && loaded > 0;
    let round = if let Some(r) = next_kind {
        r
    } else if held_kind && inv_count(&p.inv, g.round) > 0 {
        g.round
    } else {
        let Some(r) = def
            .ammo
            .iter()
            .copied()
            .take_while(|&a| a != NO_ITEM)
            .find(|&a| inv_count(&p.inv, a) > 0)
        else {
            refuse(events, REFUSE_RL_DRY, pair);
            return false;
        };
        r
    };
    // A switch empties the magazine first, so it wants a full one's worth.
    let switching = held_kind && round != g.round;
    let kept = if switching { 0 } else { loaded };
    let want = def.magazine - kept;
    // `u32` down to `u16`: `inv_count` totals a whole inventory and
    // `want` is at most a magazine, so the `min` is taken in the wider
    // type and the result is bounded by `want` before it narrows. Doing
    // it the other way round would truncate a full pack to nothing.
    let got = (want as u32).min(inv_count(&p.inv, round)) as u16;
    if got == 0 {
        refuse(events, REFUSE_RL_DRY, pair);
        return false;
    }
    // The mutation, after every refusal has had its say. `inv_take` moves
    // exactly `got` because `got` was clamped to `inv_count` one line up:
    // the pack is debited by what the magazine is credited, and there is no
    // ordering in which one happens without the other. The new round leaves
    // the pack before the old one returns, so the slots it frees take the
    // refund; what still does not fit spills at the shooter's feet.
    inv_take(&mut p.inv, round, got as u32);
    if switching {
        refund(gc, p, &mut g, spill);
    }
    let was = g.round;
    g.loaded = kept + got;
    g.round = round;
    set_held_gun(p, g);
    // The beat you are helpless for, on the shared cadence field.
    p.next_swing = tick + def.reload_ticks.max(1) as u64;
    events.push(
        EV_RELOAD,
        p.id,
        mag_pair(g.loaded, def.magazine),
        got as u32,
    );
    // A new kind in the magazine is said, the bow's `EV_AMMO`, so the
    // readout names the round the gun now fires.
    if was != round {
        events.push(EV_AMMO, p.id, u32::from(item) << 16 | u32::from(round), 0);
    }
    true
}

/// Empty magazine `slot` into the pack: what fits joins it, the rest goes
/// to `spill` for the caller to drop at the shooter's feet (`inv_add`'s
/// round-ceiling rule, `World::shed`'s reasoning for `cond_max_of`).
/// The next round along `def`'s list after `current` that the pack carries,
/// wrapping, other than `current` itself.
fn next_carried(p: &Player, def: &crate::combat::RangedDef, current: u16) -> Option<u16> {
    let list = def.ammo.iter().copied().take_while(|&a| a != NO_ITEM);
    let n = list.clone().count();
    let at = list.clone().position(|a| a == current).unwrap_or(n);
    (1..=n)
        .map(|k| def.ammo[(at + k) % n.max(1)])
        .find(|&r| r != current && inv_count(&p.inv, r) > 0)
}

/// Empty `g`'s magazine into `p`'s pack (the rest to `spill`). The caller
/// writes `g` back to the gun's stack.
fn refund(
    gc: &GatherContent,
    p: &mut Player,
    g: &mut GunState,
    spill: &mut [ItemStack; INV_SLOTS],
) {
    let (n, round) = (g.loaded, g.round);
    if n > 0 && round != NO_ITEM {
        inv_add_spilling(
            &mut p.inv,
            spill,
            round,
            n,
            gc.stack_max_of(round),
            gc.cond_max_of(round),
        );
    }
    g.loaded = 0;
    g.round = NO_ITEM;
}

/// Empty the held weapon's magazine back into the pack (`NOW.md` §0mag 2,
/// the reference's *Unload Ammo*). Free, with no beat: an empty gun is its
/// own price. Refused, with one `EV_RELOAD_REFUSED`, for a hand with no
/// magazine, an arm still busy (a reload in progress must not be undone
/// half-way) or a magazine with nothing in it.
///
/// Returns `true` when rounds moved; `EV_RELOAD` restates the magazine as
/// empty (`c == 0`, the spend half of that event's partition), and the pack
/// update shows where the rounds went.
pub fn unload(
    tick: u64,
    cc: &CombatContent,
    gc: &GatherContent,
    events: &mut EventQueue,
    p: &mut Player,
    spill: &mut [ItemStack; INV_SLOTS],
) -> bool {
    let item = held_item(p);
    let refuse = |events: &mut EventQueue, why: u32, pair: u32| {
        events.push(EV_RELOAD_REFUSED, p.id, (item as u32) << 16 | why, pair);
    };
    let Some(def) = cc.held_ranged(item).filter(|d| d.magazine > 0) else {
        refuse(events, REFUSE_RL_HAND, 0);
        return false;
    };
    let mut g = held_gun(p);
    let def = cc.modded(def, g.mods);
    let pair = mag_pair(g.loaded, def.magazine);
    if tick < p.next_swing {
        refuse(events, REFUSE_RL_BUSY, pair);
        return false;
    }
    if g.loaded == 0 || g.round == NO_ITEM {
        refuse(events, REFUSE_RL_UNLOADED, pair);
        return false;
    }
    refund(gc, p, &mut g, spill);
    set_held_gun(p, g);
    events.push(EV_RELOAD, p.id, mag_pair(0, def.magazine), 0);
    true
}

/// Height above the feet an arrow leaves from, millimetres, and the
/// client's camera height. The eye, not the chest: a shot that started at
/// the navel would clear cover the shooter cannot see over. 1.5 m is
/// Rust's own (`PlayerEyes.EyeOffset`); it was 1.6 until 2026-10-17, and
/// ten centimetres too tall made every door, barrel and room read small. A
/// half wall (1.5 m) is eye-level cover again and a low wall (1 m) is the
/// one you shoot over, as in Rust.
pub const ARROW_EYE_MM: i32 = 1500;
/// A crouched eye, millimetres (v83): 10 cm under the crouched hit height
/// (`collide::CROUCH_HEIGHT_M`), the same relationship the standing eye has.
pub const CROUCH_EYE_MM: i32 = 950;

/// The eye for a stance — the one origin every shot and swing leaves from,
/// so a crouched player fires from where their camera is.
#[inline]
pub const fn eye_mm(crouched: bool) -> i32 {
    if crouched {
        CROUCH_EYE_MM
    } else {
        ARROW_EYE_MM
    }
}

/// The arrowhead's collision extent, metres — used as both radius and
/// height, because an arrow is a point that needs just enough extent to
/// survive `terrain::slot_blocks`'s half-open vertical interval (a zero
/// height is rejected at a slot's exact base). Small enough that what stops
/// an arrow is the sample spacing, never the head.
/// Proposed default, DECISIONS.md §open (ranged v0).
pub const ARROW_R_M: f32 = 0.05;

/// A thrown grenade's, metres: a can, not an arrowhead, and fat enough that
/// where it comes to rest stays clear of what stopped it. It lies on the 3 cm
/// grid of a body's place, and one stopped at an arrow's margin could be
/// rounded to inside it: on a wall turned off the build grid one in four was,
/// and a blast or a hand asking from there read the wall as in the way of
/// everything (`reach::sight`).
pub const LOB_R_M: f32 = 0.08;
const _: () = assert!(LOB_R_M - ARROW_R_M > POS_XZ_Q * 0.75);

/// Millimetres in a metre — the one conversion this module makes, named so
/// the collision calls read as unit changes rather than magic scaling.
pub const MM_PER_M: f32 = 1000.0;

/// How finely the last step of a flight is walked again to find where a
/// stuck arrow went in: `ARROW_STEP_MM` over this, about 2 cm.
pub const STICK_STEPS: usize = 8;

/// The probe that asks whether a stuck arrow is still in something: from
/// this far behind where it went in, millimetres…
const STICK_BACK_MM: f32 = 100.0;
/// …this far along the way it flew, in [`STICK_PROBE_STEPS`] samples
/// (3.75 cm apart, so the shortest chord through the edge of a trunk that
/// stopped it is still found).
const STICK_PROBE_MM: f32 = 300.0;
const STICK_PROBE_STEPS: usize = 8;

/// Is an arrow stuck at `at` (millimetres, where it went in) flying `dir`
/// (`spent::stick_dir`) still in something — the trunk, the wall, the
/// ground it stuck in? The same ladder that stopped it, walked through
/// where it went in, so a felled tree, a broken wall or an opened door
/// lets it fall (`World::unstick_arrows`).
pub fn still_stuck(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    at: (f32, f32, f32),
    dir: [i8; 3],
) -> bool {
    let (dx, dy, dz) = (dir[0] as f32, dir[1] as f32, dir[2] as f32);
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    if len == 0.0 {
        return false;
    }
    let (ux, uy, uz) = (dx / len, dy / len, dz / len);
    let o = (
        at.0 - ux * STICK_BACK_MM,
        at.1 - uy * STICK_BACK_MM,
        at.2 - uz * STICK_BACK_MM,
    );
    let s = (
        ux * STICK_PROBE_MM,
        uy * STICK_PROBE_MM,
        uz * STICK_PROBE_MM,
    );
    world_stop(
        seed,
        haven,
        cols,
        occ,
        o,
        s,
        STICK_PROBE_STEPS,
        STICK_PROBE_STEPS,
        ARROW_R_M,
    )
    .1
    .is_some()
}

/// What an arrow stopped on (`EV_IMPACT`'s surface field) — the ground, a
/// thing worldgen put there, or a thing a player built.
///
/// **Three, because three is what the stop test can answer.** `step`'s
/// pass one asks exactly three questions in order — terrain height, then
/// occupants, then pieces — so these are not a taxonomy anyone chose but a
/// readout of the ladder that already existed. A finer one (pine vs
/// boulder vs barrel) is a fourth question nothing currently asks, and
/// `occupy` would have to answer it on the hot path to say so.
///
/// They cross the wire because the alternative is the client re-deciding
/// what it hit, which is `collide` and `terrain` re-implemented on the
/// draw side and drifting from the sim's copy the first time either moves
/// — the failure `column_floor_y` was written to end. A position plus this
/// byte is a *statement*; a position alone is a riddle.
pub const SURF_GROUND: u8 = 0;
/// An occupant: a trunk, a boulder, a barrel — anything worldgen stood in
/// a slot (`occupy::Occupants::blocks_volume`).
pub const SURF_WORLD: u8 = 1;
/// A built piece: a wall, a floor, a door (`collide::shot_blocked`).
///
/// ⚠ **"a floor" was a lie in this line until 2026-08-25.**
/// `collide::shot_blocked` walked edges and diagonals and consulted no plane
/// at all, so a floor, a roof and a foundation were transparent to a
/// projectile and this code could never mean one — a shot fired down inside a
/// base reported [`SURF_GROUND`] from the dirt underneath it. The doc was
/// right about the intent and wrong about the tree, which is the direction
/// that reads as covered while nothing checks it. `collide::
/// cell_planes_stop_shot` is what makes the sentence true; `tests/shoot.rs`'
/// floor block is what keeps it that way.
pub const SURF_BUILT: u8 = 2;
/// What delivered an `EV_IMPACT` — its kind field. Picks the mark (a hole,
/// a gash, a scorch) and the size of what the client throws.
pub const IMPACT_ARROW: u8 = 0;
pub const IMPACT_BULLET: u8 = 1;
pub const IMPACT_MELEE: u8 = 2;
pub const IMPACT_BLAST: u8 = 3;

/// Push an `EV_IMPACT` at `o + s·t` (millimetres), in the body lane's
/// quanta — the one conversion every shot's stop and entry point shares.
pub(crate) fn push_impact(
    events: &mut EventQueue,
    surf: u8,
    kind: u8,
    o: (f32, f32, f32),
    s: (f32, f32, f32),
    t: f32,
) {
    let qx = crate::fmath::floor_i32((o.0 + s.0 * t) / (POS_XZ_Q * MM_PER_M));
    let qy = crate::fmath::floor_i32((o.1 + s.1 * t) / (POS_Y_Q * MM_PER_M));
    let qz = crate::fmath::floor_i32((o.2 + s.2 * t) / (POS_XZ_Q * MM_PER_M));
    events.push(
        EV_IMPACT,
        crate::world::impact_a(surf, kind, qx),
        qz as u32,
        // Signed: a shot can stop below sea level. It crosses as the
        // two's-complement pattern and the encoder reads it back `as i32`.
        qy as u32,
    );
}

/// One arrow in flight. `life == 0` ⇔ the slot is free, which is also what
/// keeps it out of `state_hash` (see `World::state_hash`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrow {
    /// Position, millimetres. Not the body quanta: those are 3 cm in x/z
    /// and 1 cm in y, and an arrow crossing 1.3 m a tick wants one unit in
    /// both axes and a finer one than the body's.
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    /// Velocity, millimetres **per tick** — already divided by the rate at
    /// bake time, so a step is `q += v` and nothing else.
    pub vx: i32,
    pub vy: i32,
    pub vz: i32,
    /// Gravity carried on the arrow rather than looked up per tick: the
    /// flight step has no reason to hold the content table, and an arrow
    /// already in the air should not change behaviour if content is
    /// rebaked under it.
    pub drop: u16,
    /// Network id of the shooter — what `EV_HIT` reports and what the
    /// self-hit skip compares. A slot index would go stale across a
    /// respawn; the id does not.
    pub owner: u32,
    /// The weapon that fired it, for the death screen's "with <weapon>".
    pub item: u16,
    /// The **round** it is, which is not the weapon that fired it
    /// (`reference/PROJECTILES.md` §1 fact 5: the arrow you pull out of a
    /// tree is the arrow you fired). Carried for recovery and for nothing
    /// else — until `spent.rs` there was no reason to remember which of a
    /// bow's listed rounds left the quiver, because the ballistics were
    /// already denormalized into `vx/vy/vz` and `drop`. A bow firing
    /// wooden arrows until they run out and then high-velocity ones gives
    /// back exactly what it spent, in the order it spent it.
    pub round: u16,
    pub damage: u16,
    /// What this arrow takes off a building piece if it stops on one —
    /// the bow's `structure` column, copied at the draw beside `damage`
    /// and for `drop`'s stated reason: an arrow already in the air should
    /// not change behaviour because content was rebaked under it.
    ///
    /// It is the **bow's** number and not the round's. `content/
    /// weapons.toml`'s `[[ammo]]` table carries no damage column of any
    /// kind (the file says so and says why), so every arrow out of one bow
    /// chips a wall by the same amount — the same rule already in force
    /// for flesh.
    pub structure: u16,
    /// What this arrow is worth, in percent, if its line crosses the head band
    /// — the bow's `head_pct`, copied at the draw beside `damage` and
    /// `structure`, for the same reason those two are copied: an arrow
    /// already in the air should not change what it does because content
    /// was rebaked under it.
    ///
    /// The **bow's** number, like `damage` and `structure`, and not the
    /// round's. `weapons.toml`'s `[[ammo]]` rows carry ballistics and
    /// nothing else; a high-velocity arrow flies flatter and hits for what
    /// the bow says.
    pub head_pct: u16,
    /// What this arrow is multiplied by, in **percent**, if its line
    /// reached nothing above the leg band — the bow's `limb_pct`, copied
    /// at the draw for [`Arrow::head_pct`]'s reason word for word: an
    /// arrow already in the air must not change what it does because
    /// content was rebaked under it.
    pub limb_pct: u16,
    /// Ticks of flight left. Zero means the slot is free.
    pub life: u16,
    /// Millimetres flown so far — arc length, summed per tick, which is
    /// what the death screen reports as the range. It differs from the
    /// straight line by the sag of the drop, and over an arrow's life that
    /// is centimetres.
    pub flown: u32,
    /// A **thrown weapon** ([`hurl`]): the one item that left the hand,
    /// condition, skin and data and all, which is what comes back down
    /// where it stops ([`Hurled`]) — never `spent`, whose record keeps only
    /// a round. Empty (`count == 0`) for every arrow a bow looses.
    pub hurled: ItemStack,
}

impl Arrow {
    #[inline]
    fn active(&self) -> bool {
        self.life > 0
    }
}

/// A shot that met an animal — found here, landed by `World` through
/// `mob::hurt_slot`, for [`Kill`]'s reason: an animal's hit needs the mob
/// store, the corpse's bag store and the loot ladder, and this pass holds
/// none of them. Before this, arrows and bullets passed through animals —
/// only a swing (`melee::mob_cast`) could reach one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MobShot {
    /// Roster slot in `Mobs`.
    pub slot: usize,
    /// The shooter's player id — an arrow outlives its archer's slot, so
    /// `World` re-resolves it and lands the hit with nobody to blame when
    /// the archer has gone.
    pub by: u32,
    pub damage: u16,
}

/// The animals a shot can meet, and where their hits are written — the
/// hunting half of [`hitscan_hunting`] and [`step_hunting`]. `n` is how many
/// entries of `hits` the pass wrote.
pub struct Quarry<'a> {
    pub mobs: &'a crate::mob::Mobs,
    pub mc: &'a crate::mob::MobContent,
    pub hits: &'a mut [MobShot; MAX_ARROWS],
    pub n: usize,
    /// The mechanisms' drums. An arrow that meets one turns its dial
    /// (`mech::shot`); a bullet passes through.
    pub drums: &'a crate::mech::Drums,
    /// The drums struck, `nd` of them, for `World` to turn.
    pub struck: &'a mut [crate::mech::DrumShot; MAX_ARROWS],
    pub nd: usize,
}

impl Quarry<'_> {
    /// The nearest living animal the segment `o + s·t` (millimetres)
    /// enters, as `melee::mob_cast` answers it for a swing.
    pub(crate) fn first(
        &self,
        o: (f32, f32, f32),
        s: (f32, f32, f32),
        pose: Pose<'_>,
    ) -> Option<crate::melee::MobHit> {
        let ray = crate::melee::Ray { o, s, len_mm: 0.0 };
        crate::melee::mob_cast_posed(self.mc, self.mobs, &ray, pose)
    }

    pub(crate) fn push(&mut self, hit: MobShot) {
        if self.n < self.hits.len() {
            self.hits[self.n] = hit;
            self.n += 1;
        }
    }

    fn strike(&mut self, s: crate::mech::DrumShot) {
        if self.nd < self.struck.len() {
            self.struck[self.nd] = s;
            self.nd += 1;
        }
    }
}

/// A death an arrow caused, handed back to `World` because laying the body
/// down (`World::die`) needs the whole world and this step has half of it
/// borrowed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Kill {
    pub victim: usize,
    pub by: u32,
    pub item: u16,
    pub range_cm: u16,
    /// The shot crossed the head band. Carried out because it is the one
    /// fact `World::down_or_die` needs that the funnel does not report: a
    /// body shot lays the body down, a headshot kills (wounded v0 —
    /// `reference/WOUNDED.md` §2.2, Devblog 53's rule).
    pub head: bool,
}

/// Where a fire round came down, handed to `World` to light (`fire.rs`) for
/// [`Kill`]'s reason: a fire needs the ground under it and the fire store,
/// and this pass holds neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ignite {
    /// The arrow's last position, millimetres.
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub owner: u32,
    /// The weapon that shot it, for the death screen.
    pub item: u16,
    /// How long it burns, ticks — rolled where it landed.
    pub ticks: u16,
    pub range_cm: u16,
}

/// The fire rounds that came down since `World` last lit them. At most one
/// per arrow slot a tick, and `World` drains it every tick.
#[derive(Clone, Copy, Debug)]
pub struct Lit {
    e: [Ignite; MAX_ARROWS],
    n: usize,
    booms: [Boom; MAX_ARROWS],
    nb: usize,
    hurls: [Hurled; MAX_ARROWS],
    nh: usize,
}

/// Where a thrown weapon came down ([`hurl`]), handed to `World` to lay as
/// a loose stack (`grounditem`) for [`Ignite`]'s reason: the ground item
/// store is not this pass's to hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Hurled {
    /// Where it stopped, millimetres.
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    /// The item, as it left the hand. A grenade's ([`lob`]) carries the
    /// ticks left on its fuse in `cond`, zero if it ran out in the air, and
    /// its thrower in `data`.
    pub stack: ItemStack,
    /// The way it was flying if it **stuck** in the world (a trunk, a wall,
    /// the dirt), `spent::stick_dir`'s byte an axis. Zero for one that
    /// falls: out of a body or an animal, off a drum, out of flight.
    pub dir: [i8; 3],
}

/// How far over the ground a grenade lying on it looks out from, millimetres.
pub const LOB_EYE_MM: u16 = 300;

/// Where an exploding round came down, handed to `World` to blow up
/// (`charge::blast`) for [`Ignite`]'s reason: a blast needs the piece and
/// deploy stores, and the flight step holds neither.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Boom {
    /// Where it stopped, millimetres.
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub owner: u32,
    pub item: u16,
    pub blast: crate::combat::RoundBlast,
    /// The piece it struck, if it struck one: it takes the whole blast.
    pub struck: Option<Struck>,
    /// A grenade's: how far over the spot it looks out from, millimetres.
    /// What is behind a wall from there is not hurt. `None` for a rocket,
    /// which reaches everything in its radius.
    pub eye_mm: Option<u16>,
}

impl Lit {
    const EMPTY: Self = Self {
        e: [Ignite {
            qx: 0,
            qy: 0,
            qz: 0,
            owner: 0,
            item: 0,
            ticks: 0,
            range_cm: 0,
        }; MAX_ARROWS],
        n: 0,
        booms: [Boom {
            qx: 0,
            qy: 0,
            qz: 0,
            owner: 0,
            item: 0,
            blast: crate::combat::RoundBlast::NONE,
            struck: None,
            eye_mm: None,
        }; MAX_ARROWS],
        nb: 0,
        hurls: [Hurled {
            qx: 0,
            qy: 0,
            qz: 0,
            stack: ItemStack::EMPTY,
            dir: [0; 3],
        }; MAX_ARROWS],
        nh: 0,
    };

    pub(crate) fn push(&mut self, f: Ignite) {
        if self.n < MAX_ARROWS {
            self.e[self.n] = f;
            self.n += 1;
        }
    }

    pub(crate) fn boom(&mut self, b: Boom) {
        if self.nb < MAX_ARROWS {
            self.booms[self.nb] = b;
            self.nb += 1;
        }
    }

    fn hurl(&mut self, h: Hurled) {
        // At most one per arrow slot a tick, so it cannot be full.
        if self.nh < MAX_ARROWS {
            self.hurls[self.nh] = h;
            self.nh += 1;
        }
    }
}

/// `CH_*` for how long a fire burns.
const CH_FIRE_LIFE: u32 = 118;

/// How long a fire lit by slot `slot` on `tick` burns, between the round's
/// shortest and longest — `spent::breaks`' stateless draw, so a replay rolls
/// the same fire.
pub(crate) fn fire_ticks(seed: u64, tick: u64, slot: usize, [lo, hi]: [u16; 2]) -> u16 {
    let span = u64::from(hi.saturating_sub(lo)) + 1;
    let h = crate::rng::cell_hash(seed, slot as i32, tick as i32, CH_FIRE_LIFE);
    lo + (((h >> 32) * span) >> 32) as u16
}

/// Every arrow in the air on the shard. A flat array with a free-slot scan
/// rather than a free list: `MAX_ARROWS` is 128, the scan stops at the
/// first hole, and a free list is one more thing `state_hash` would have to
/// answer for.
#[derive(Clone, Copy, Debug)]
pub struct Arrows {
    a: [Arrow; MAX_ARROWS],
    lit: Lit,
}

impl Arrows {
    pub const EMPTY: Self = Self {
        a: [Arrow {
            qx: 0,
            qy: 0,
            qz: 0,
            vx: 0,
            vy: 0,
            vz: 0,
            drop: 0,
            owner: 0,
            item: 0,
            round: 0,
            damage: 0,
            structure: 0,
            // The identity, so an unfilled slot cannot delete a hit.
            head_pct: 100,
            // The identity at the other end, and the same sentence: a
            // percent of zero on an unfilled slot would delete one.
            limb_pct: 100,
            life: 0,
            flown: 0,
            hurled: ItemStack::EMPTY,
        }; MAX_ARROWS],
        lit: Lit::EMPTY,
    };

    pub fn new() -> Self {
        Self::EMPTY
    }

    /// The arrows actually in the air, in slot order. The only iteration
    /// anything outside this module does, and the order is an array index,
    /// so it is the same on every box (CLAUDE.md wall 1).
    pub fn entries(&self) -> impl Iterator<Item = &Arrow> {
        self.a.iter().filter(|a| a.active())
    }

    pub fn len(&self) -> usize {
        self.a.iter().filter(|a| a.active()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The fire rounds that came down since [`Arrows::clear_lit`].
    pub fn lit(&self) -> &[Ignite] {
        &self.lit.e[..self.lit.n]
    }

    pub fn clear_lit(&mut self) {
        self.lit.n = 0;
    }

    /// Where a bullet's fire and blast rounds go (`bullet::step`): the same
    /// two queues an arrow's land in, drained by `World` the same way.
    pub fn lit_mut(&mut self) -> &mut Lit {
        &mut self.lit
    }

    /// The exploding rounds that came down since [`Arrows::clear_booms`].
    pub fn booms(&self) -> &[Boom] {
        &self.lit.booms[..self.lit.nb]
    }

    pub fn clear_booms(&mut self) {
        self.lit.nb = 0;
    }

    /// The thrown weapons that came down since [`Arrows::clear_hurls`].
    pub fn hurls(&self) -> &[Hurled] {
        &self.lit.hurls[..self.lit.nh]
    }

    pub fn clear_hurls(&mut self) {
        self.lit.nh = 0;
    }

    /// The first free slot for `owner`'s next arrow, or `None` when the
    /// store is full or `owner` already has `MAX_ARROWS_PER_OWNER` in the
    /// air — the two refusals `limits.rs` documents. Checked before the
    /// ammo is spent. One pass over the store, on a loose only.
    fn free_for(&self, owner: u32) -> Option<usize> {
        let mut free = None;
        let mut theirs = 0usize;
        for (ix, a) in self.a.iter().enumerate() {
            if !a.active() {
                free = free.or(Some(ix));
            } else if a.owner == owner {
                theirs += 1;
            }
        }
        free.filter(|_| theirs < MAX_ARROWS_PER_OWNER)
    }
}

impl Default for Arrows {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// The rounds `def` lists that the archer carries and that fly, in the
/// list's order.
fn carried_rounds<'a>(
    cc: &'a CombatContent,
    p: &'a Player,
    def: &'a crate::combat::RangedDef,
) -> impl Iterator<Item = u16> + 'a {
    def.ammo
        .iter()
        .copied()
        .take_while(|&a| a != NO_ITEM)
        .filter(move |&a| inv_count(&p.inv, a) > 0 && cc.ammo_def(a).is_some())
}

/// The round a bow will loose: the one picked (`GunState::round` on the
/// bow) while it is still carried, else the first carried in the
/// weapon's list — and the pick follows, announced (`EV_AMMO`) when it
/// moves, so the readout is never stale. `None` when none is carried.
fn keep_round(
    cc: &CombatContent,
    events: &mut EventQueue,
    p: &mut Player,
    def: &crate::combat::RangedDef,
) -> Option<u16> {
    let mut g = held_gun(p);
    let picked = g.round;
    if picked != NO_ITEM && carried_rounds(cc, p, def).any(|r| r == picked) {
        return Some(picked);
    }
    let next = carried_rounds(cc, p, def).next();
    let now = next.unwrap_or(NO_ITEM);
    if now != picked {
        g.round = now;
        set_held_gun(p, g);
        events.push(
            EV_AMMO,
            p.id,
            u32::from(held_item(p)) << 16 | u32::from(now),
            0,
        );
    }
    next
}

/// `R` on a bow: the next kind of arrow along the weapon's list that the
/// archer carries becomes the one it looses, and the draw starts again —
/// a crossbow's reload — as Rust's does on a switch. With one kind or
/// none it stays, and is said again, so the key is never silent.
fn switch_round(
    tick: u64,
    cc: &CombatContent,
    events: &mut EventQueue,
    p: &mut Player,
    def: &crate::combat::RangedDef,
) -> bool {
    let current = keep_round(cc, events, p, def).unwrap_or(NO_ITEM);
    let mut after = false;
    let mut next = None;
    for r in carried_rounds(cc, p, def).chain(carried_rounds(cc, p, def)) {
        if after && r != current {
            next = Some(r);
            break;
        }
        after |= r == current;
    }
    let held = u32::from(held_item(p)) << 16;
    let Some(next) = next else {
        events.push(EV_AMMO, p.id, held | u32::from(current), 0);
        return false;
    };
    let mut g = held_gun(p);
    g.round = next;
    set_held_gun(p, g);
    let rearm = if def.draw_ticks > 0 {
        1 + u64::from(def.draw_ticks)
    } else {
        def.rate_ticks.max(1) as u64
    };
    p.next_swing = p.next_swing.max(tick + rearm);
    events.push(EV_AMMO, p.id, held | u32::from(next), 0);
    true
}

/// Draw, and fire if everything is in hand. Returns whether the **weapon
/// took the arm** — not whether an arrow left it.
///
/// That distinction is the point of the return value. A drawn bow does not
/// swing at anything: `gather::swing` scans the 3×3 cell ring for a node
/// and would eat the shot of anyone standing next to a tree, which is
/// exactly where an archer stands. So `World::tick` asks this first and
/// skips the gather-and-melee path entirely when it answers `true`, whether
/// the shot was refused for cadence, for an empty quiver or for a full
/// store — and, since hitscan v0, whether it was a shot this function
/// resolves at all.
pub fn draw(
    tick: u64,
    cc: &CombatContent,
    arrows: &mut Arrows,
    events: &mut EventQueue,
    p: &mut Player,
) -> bool {
    let Some(def) = cc.held_ranged(held_item(p)) else {
        return false;
    };
    // From here the answer is `true` on every path: the hand holds a bow,
    // so nothing below hands the arm back to the club.
    //
    // **A firearm takes the arm here and fires somewhere else.** A hitscan
    // shot resolves against every body on the shard, and this function
    // holds exactly one of them — the shooter — because it is called from
    // inside `World::tick`'s player loop with that slot borrowed. So the
    // gun is answered by `hitscan` after the loop, on the same tick, and
    // all this does is refuse to hand the arm to `gather::swing`: without
    // it a revolver would chop the tree the shooter is standing next to,
    // which is the same defect the bow's `true` was written to prevent.
    // The cadence and the round are paid there, once, so nothing here may
    // charge for a shot it is not resolving.
    if def.hitscan {
        return true;
    }
    // Which arrow the bow will loose, kept to one it carries — told to the
    // archer whenever it changes, so the readout names it before the shot
    // (the kind they picked, or the next one along when it runs out: Rust's
    // auto-switch).
    let round = keep_round(cc, events, p, &def);
    // **A bow looses only from a full draw** (`reference/PROJECTILES.md`
    // §6): the aim held for `draw_ticks`. Relaxed, it keeps its earliest
    // shot a whole draw away, so the draw's clock starts when the aim does;
    // after a shot the cadence below runs, and a draw held through it is
    // ready when the cadence is.
    if def.draw_ticks > 0 {
        // **And only from a draw this bow made.** A bow that was not in hand
        // last tick starts its draw now even with the aim already held: the
        // hand changed without the frame saying so (a move into the
        // selected slot), or the arm was not this function's (the safe
        // zone, a crawl, a sleep). `World::take_frame` sees the aim's edge
        // and a change of slot; this is everything it cannot see.
        let held_on = carries_on(p, tick);
        if p.frame.buttons & BTN_AIM == 0 {
            // From the next tick: an aim that begins then is full a draw later.
            p.next_swing = p.next_swing.max(tick + 1 + u64::from(def.draw_ticks));
            return true;
        }
        if !held_on {
            p.next_swing = p.next_swing.max(tick + u64::from(def.draw_ticks));
        }
    }
    if p.frame.buttons & BTN_PRIMARY == 0 || tick < p.next_swing {
        return true;
    }
    // The cadence is the weapon's, and it is paid on the draw rather than
    // on the hit — the same rule `gather::swing` uses, for the same reason:
    // a refused shot must not be re-attempted every tick.
    p.next_swing = tick + def.rate_ticks.max(1) as u64;
    // A broken bow looses nothing (`NOW.md` §0dur 2), and says so in the
    // broken tool's own sentence; bounded by the cadence just paid.
    let sel = (p.frame.sel as usize).min(INV_SLOTS - 1);
    if cc.broken(p.inv[sel]) {
        events.push(
            crate::world::EV_GATHER_REFUSED,
            p.id,
            (held_item(p) as u32) << 16 | crate::gather::REFUSE_G_BROKEN,
            0,
        );
        return true;
    }

    // The round `keep_round` settled on: the kind the archer picked (`R`),
    // or the first in the weapon's list they carry. Ballistics belong to
    // the round (§9.3's payoff at the sim end), so a bow switched to
    // high-velocity arrows flies them at their own speed and drop.
    let Some((round, ball)) = round.and_then(|r| cc.ammo_def(r).map(|b| (r, b))) else {
        // An empty quiver says so, as the gun's dry click does: a loose
        // that went quiet read as a dropped input. Bounded by the cadence
        // paid above; `c` is 0, a bow having no magazine to state.
        events.push(
            EV_RELOAD_REFUSED,
            p.id,
            (held_item(p) as u32) << 16 | REFUSE_RL_DRY,
            0,
        );
        return true;
    };
    // Space before ammo, always. A full store must cost the shooter
    // nothing — spending the arrow first and finding no slot for it is how
    // a cap turns into a bug report about vanishing ammunition. The
    // archer's own share is the same refusal (`MAX_ARROWS_PER_OWNER`).
    let Some(ix) = arrows.free_for(p.id) else {
        return true;
    };
    inv_take(&mut p.inv, round, 1);

    let (fx, fz) = yaw_dir(p.frame.yaw);
    let (ch, sv) = pitch_dir(p.frame.pitch);
    let speed = ball.speed_mmpt as f32;
    // **An arrow flies until something stops it** — the ground, a trunk, a
    // wall, a body — as the reference's does and as the client's tracer
    // has always drawn it, so where a player watched it land is where it
    // lies. A bow's reach is its round's speed and drop, not a number on
    // the bow (`content/weapons.toml`). `MAX_ARROW_LIFE_TICKS` is only the
    // backstop, and an arrow still in the air then falls (`land`).
    let life = MAX_ARROW_LIFE_TICKS;
    arrows.a[ix] = Arrow {
        qx: p.body.qx * (POS_XZ_Q * MM_PER_M) as i32,
        qy: p.body.qy * (POS_Y_Q * MM_PER_M) as i32 + eye_mm(p.crouched()),
        qz: p.body.qz * (POS_XZ_Q * MM_PER_M) as i32,
        // The one place a float becomes an integer. After this the path is
        // exact, so this rounding happens once per shot and never per tick.
        vx: crate::fmath::floor_i32(fx * ch * speed),
        vy: crate::fmath::floor_i32(sv * speed),
        vz: crate::fmath::floor_i32(fz * ch * speed),
        drop: ball.drop_mmpt2,
        owner: p.id,
        item: held_item(p),
        round,
        // The round's share of the bow's blow (Rust's high-velocity arrow
        // hits for 40 off the bow that puts 50 into a wooden one).
        damage: (u32::from(def.damage) * u32::from(ball.damage_pct) / 100) as u16,
        structure: def.structure,
        head_pct: def.head_pct,
        limb_pct: def.limb_pct,
        life,
        flown: 0,
        hurled: ItemStack::EMPTY,
    };
    // Announced only where an arrow actually left the bow — after the
    // cadence, the quiver and the store have all had their say. Every one
    // of those paths returns above, so a client can treat `EV_SHOT` as
    // "an arrow exists" rather than "someone pressed the button", which
    // is the difference between a tracer and a phantom.
    events.push(
        EV_SHOT,
        p.id,
        (p.frame.yaw as u32) << 8 | p.frame.pitch as u32,
        (ball.speed_mmpt as u32) << 16 | ball.drop_mmpt2 as u32,
    );
    // And the shot wears the bow (`CombatContent::shot_wear`).
    cc.wear_shot(&mut p.inv[sel]);
    true
}

/// Whether this tick carries on a draw or a windup `p` was already making
/// with what is in hand, and note that the next one does. One made with
/// another weapon never counts: a grenade brought up from an aimed spear, or
/// a bow from a grenade, starts its own.
fn carries_on(p: &mut Player, tick: u64) -> bool {
    let item = held_item(p);
    let on = p.draw_on == tick && p.draw_with == item;
    (p.draw_on, p.draw_with) = (tick + 1, item);
    on
}

/// **Throw the melee weapon in hand** (`combat::HurlDef`, Rust's thrown
/// spear): the right mouse held for the row's windup, then a click, and the
/// weapon leaves the hand as an arrow — the same flight, the same live body
/// test, the same death screen naming it — carrying itself
/// ([`Arrow::hurled`]) to lie where it stops ([`Hurled`]).
///
/// Returns `true` when the throw took the arm, so `World::tick` does not
/// also swing: whenever the aim is held with a throwable weapon in hand, as
/// a drawn bow does. **A plain click, aim up, is `false` and swings**: the
/// spear is still a spear. A swimmer keeps only the swing
/// (`combat::waterlogged`'s rule for anything that flies).
///
/// The windup is the bow's draw (`draw`) on the same two fields: the aim's
/// first tick in hand puts the throw `windup_ticks` away on
/// `Player::next_swing`, and `Player::draw_on` says whether this tick
/// carries on an aim this weapon was already holding. Unlike the bow, a
/// relaxed spear pushes nothing, because the swing reads that clock too.
///
/// `room` is the loose-stack store's say ([`crate::limits::DROP_HEADROOM`]):
/// a throw lands as a loose stack and a throw never evicts, so past the drop
/// line, or with the stack module disarmed, nothing leaves the hand.
pub fn hurl(
    tick: u64,
    cc: &CombatContent,
    arrows: &mut Arrows,
    events: &mut EventQueue,
    p: &mut Player,
    room: bool,
) -> bool {
    let Some((def, melee)) = cc.held_hurl(held_item(p)) else {
        return lob(tick, cc, arrows, events, p, room);
    };
    if crate::movement::swimming(&p.body) || p.frame.buttons & BTN_AIM == 0 {
        return false;
    }
    let held_on = carries_on(p, tick);
    if !held_on {
        p.next_swing = p.next_swing.max(tick + u64::from(def.windup_ticks));
    }
    if p.frame.buttons & BTN_PRIMARY == 0 || tick < p.next_swing {
        return true;
    }
    // Paid on the throw, as every arm pays its cadence: a refused one must
    // not be retried every tick.
    p.next_swing = tick + crate::gather::SWING_INTERVAL_TICKS;
    let sel = (p.frame.sel as usize).min(INV_SLOTS - 1);
    if cc.broken(p.inv[sel]) {
        events.push(
            crate::world::EV_GATHER_REFUSED,
            p.id,
            (held_item(p) as u32) << 16 | crate::gather::REFUSE_G_BROKEN,
            0,
        );
        return true;
    }
    // Space before the weapon, always (`draw`'s rule): the arrow slot and
    // the place it will lie, or it stays in the hand.
    if !room {
        return true;
    }
    let Some(ix) = arrows.free_for(p.id) else {
        return true;
    };
    // The one in the hand goes, as itself: its condition, skin and data.
    let mut thrown = ItemStack {
        count: 1,
        ..p.inv[sel]
    };
    p.inv[sel].count -= 1;
    if p.inv[sel].count == 0 {
        p.inv[sel] = ItemStack::EMPTY;
    }
    // A throw wears it as a landed blow does (`MeleeDef::wear`).
    if (thrown.item as usize) < cc.cond_max.len() && cc.cond_max[thrown.item as usize] > 0 {
        thrown.cond = thrown.cond.saturating_sub(melee.wear);
    }
    arrows.a[ix] = Arrow {
        structure: melee.structure,
        head_pct: melee.head_pct,
        limb_pct: melee.limb_pct,
        ..thrown_arrow(p, &def, thrown, events)
    };
    true
}

/// **Throw the grenade in hand** (`CombatContent::held_lob`): the left button
/// held for the row's windup, and one leaves the hand, live. It knocks what
/// it hits for the throw's `damage` and stops there; its fuse runs from the
/// throw, in the air and on the ground (`World::land_hurls`, `arm_lobs`).
///
/// Always `true` with a grenade in hand: it is never swung. One press throws
/// one (`Player::trigger_spent`), so a button held a moment long does not
/// send the next after it.
fn lob(
    tick: u64,
    cc: &CombatContent,
    arrows: &mut Arrows,
    events: &mut EventQueue,
    p: &mut Player,
    room: bool,
) -> bool {
    let Some((def, charge)) = cc.held_lob(held_item(p)) else {
        return false;
    };
    if p.frame.buttons & BTN_PRIMARY == 0 {
        p.trigger_spent = false;
        return true;
    }
    let held_on = carries_on(p, tick);
    if !held_on {
        p.trigger_spent = false;
        p.next_swing = p.next_swing.max(tick + u64::from(def.windup_ticks));
    }
    if p.trigger_spent || tick < p.next_swing {
        return true;
    }
    p.trigger_spent = true;
    p.next_swing = tick + crate::gather::SWING_INTERVAL_TICKS;
    // Space first, `hurl`'s rule: refused, it stays in the hand.
    let Some(ix) = arrows.free_for(p.id).filter(|_| room) else {
        return true;
    };
    let sel = (p.frame.sel as usize).min(INV_SLOTS - 1);
    let thrown = ItemStack {
        count: 1,
        ..p.inv[sel]
    };
    p.inv[sel].count -= 1;
    if p.inv[sel].count == 0 {
        p.inv[sel] = ItemStack::EMPTY;
    }
    arrows.a[ix] = Arrow {
        // One over the fuse: the tick it is thrown on flies too, and `land`
        // reads what is left as `life - 1` wherever it stops.
        life: charge.fuse_ticks.saturating_add(1),
        ..thrown_arrow(p, &def, thrown, events)
    };
    true
}

/// `thrown` leaving `p`'s hand along the look, and the `EV_SHOT` that says
/// so. It hits for the throw's own damage and nothing on a wall. The client
/// knows it for a throw by what the shooter held (`render::tracer::thrown`).
fn thrown_arrow(
    p: &Player,
    def: &crate::combat::HurlDef,
    thrown: ItemStack,
    events: &mut EventQueue,
) -> Arrow {
    let (fx, fz) = yaw_dir(p.frame.yaw);
    let (ch, sv) = pitch_dir(p.frame.pitch);
    let speed = def.speed_mmpt as f32;
    events.push(
        EV_SHOT,
        p.id,
        (p.frame.yaw as u32) << 8 | p.frame.pitch as u32,
        (def.speed_mmpt as u32) << 16 | def.drop_mmpt2 as u32,
    );
    Arrow {
        qx: p.body.qx * (POS_XZ_Q * MM_PER_M) as i32,
        qy: p.body.qy * (POS_Y_Q * MM_PER_M) as i32 + eye_mm(p.crouched()),
        qz: p.body.qz * (POS_XZ_Q * MM_PER_M) as i32,
        vx: crate::fmath::floor_i32(fx * ch * speed),
        vy: crate::fmath::floor_i32(sv * speed),
        vz: crate::fmath::floor_i32(fz * ch * speed),
        drop: def.drop_mmpt2,
        owner: p.id,
        item: thrown.item,
        round: thrown.item,
        damage: def.damage,
        structure: 0,
        head_pct: 100,
        limb_pct: 100,
        life: MAX_ARROW_LIFE_TICKS,
        flown: 0,
        hurled: thrown,
    }
}

/// Retire a stopped arrow: break it, or hand it to `spent` to come to rest
/// (`spent.rs`, `reference/PROJECTILES.md` §5). `host` is the body it is in
/// and which life of it — `(id, life)` — when the arrow dealt damage; it
/// rides that body for the lodge, then falls out. `None` rests this tick.
///
/// **The break roll happens here and only here**, so every path that ends
/// with an arrow on the ground pays the same odds. The slot is part of the
/// key, which is what makes two arrows landing on one tick two independent
/// draws. The arrow's own position is where it stopped: the caller moves
/// `a.q*` there first. `dir` is the way it was flying if it **stuck** —
/// in the world, or in its host's frame with `off` where in the host it
/// went in (`SpentRec::dir`, `spent::lodge_pose`) — zero if it falls.
///
/// A round that lights a fire leaves no arrow: where it came down goes to
/// `lit` for `World` to light (`fire.rs`), wherever it came down — in the
/// world, in a body or out of flight.
#[allow(clippy::too_many_arguments)]
#[inline]
fn land(
    seed: u64,
    tick: u64,
    cc: &CombatContent,
    spent: &mut SpentArrows,
    lit: &mut Lit,
    slot: usize,
    a: &Arrow,
    host: Option<(u32, u64)>,
    dir: [i8; 3],
    off: [i16; 3],
    struck: Option<Struck>,
) {
    // A thrown weapon is never broken and never `spent`'s (whose record
    // keeps only a round): it comes down whole, where it stopped, for
    // `World` to lay. Out of a body it falls; only one that met the world
    // stays stuck where it went in.
    if a.hurled.count > 0 && cc.held_lob(a.hurled.item).is_some() {
        // A grenade falls where it stopped, its fuse still running.
        lit.hurl(Hurled {
            qx: a.qx,
            qy: a.qy,
            qz: a.qz,
            stack: ItemStack {
                cond: a.life.saturating_sub(1),
                data: a.owner,
                ..a.hurled
            },
            dir: [0; 3],
        });
        return;
    }
    if a.hurled.count > 0 {
        lit.hurl(Hurled {
            qx: a.qx,
            qy: a.qy,
            qz: a.qz,
            stack: a.hurled,
            dir: if host.is_some() { [0; 3] } else { dir },
        });
        return;
    }
    // A rocket leaves no shaft: where it came down goes to `World` to blow.
    if let Some(blast) = cc
        .ammo_def(a.round)
        .map(|b| b.blast)
        .filter(|b| b.blast_cm > 0)
    {
        lit.boom(Boom {
            qx: a.qx,
            qy: a.qy,
            qz: a.qz,
            owner: a.owner,
            item: a.item,
            blast,
            struck,
            eye_mm: None,
        });
        return;
    }
    let burns = cc.ammo_def(a.round).map_or([0; 2], |b| b.fire_ticks);
    if burns[1] > 0 {
        lit.push(Ignite {
            qx: a.qx,
            qy: a.qy,
            qz: a.qz,
            owner: a.owner,
            item: a.item,
            ticks: fire_ticks(seed, tick, slot, burns),
            range_cm: (a.flown / 10).min(u32::from(u16::MAX)) as u16,
        });
        return;
    }
    if crate::spent::breaks(seed, tick, slot, cc.arrow_break_pct) {
        return;
    }
    let (host, life) = host.unwrap_or((0, 0));
    spent.lodge(SpentRec {
        qx: a.qx,
        qy: a.qy,
        qz: a.qz,
        round: a.round,
        ready_at: if host != 0 {
            tick + u64::from(cc.arrow_lodge_ticks)
        } else {
            tick
        },
        host,
        life,
        dir,
        off,
    });
}

/// Fly every arrow one tick and resolve what it reached. Returns how many
/// entries of `kills` were written.
///
/// Ordering inside a tick is slot order over the arrow store, which is
/// allocation order, which is deterministic — two arrows arriving at the
/// same body in the same tick both land, and the second finds the hp the
/// first left.
#[allow(clippy::too_many_arguments)]
pub fn step(
    seed: u64,
    tick: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    cc: &CombatContent,
    arrows: &mut Arrows,
    spent: &mut SpentArrows,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
) -> (usize, usize) {
    step_in(
        seed, tick, haven, cols, occ, cc, arrows, spent, players, events, kills, chips, None,
    )
}

/// [`step`], with the island's animals in the line of flight: an arrow that
/// meets one before any body or the world lodges in it, and its hit is
/// written to `quarry` for `World` to land (`mob::hurt_slot`).
#[allow(clippy::too_many_arguments)]
pub fn step_hunting(
    seed: u64,
    tick: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    cc: &CombatContent,
    arrows: &mut Arrows,
    spent: &mut SpentArrows,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
    quarry: &mut Quarry,
) -> (usize, usize) {
    step_in(
        seed,
        tick,
        haven,
        cols,
        occ,
        cc,
        arrows,
        spent,
        players,
        events,
        kills,
        chips,
        Some(quarry),
    )
}

#[allow(clippy::too_many_arguments)]
fn step_in(
    seed: u64,
    tick: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    cc: &CombatContent,
    arrows: &mut Arrows,
    spent: &mut SpentArrows,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
    mut quarry: Option<&mut Quarry>,
) -> (usize, usize) {
    let mut n_kills = 0usize;
    let mut n_chips = 0usize;
    for ix in 0..MAX_ARROWS {
        let mut a = arrows.a[ix];
        if !a.active() {
            continue;
        }
        // Gravity before the step: the velocity an arrow flies this tick is
        // the one it ends the tick with, which is the convention
        // `movement::step` already uses for a falling body.
        a.vy -= a.drop as i32;

        let (dx, dy, dz) = (a.vx, a.vy, a.vz);
        let len_mm = {
            let (fx, fy, fz) = (dx as f32, dy as f32, dz as f32);
            (fx * fx + fy * fy + fz * fz).sqrt()
        };

        // How many samples this tick's segment needs, and the refusal when
        // it needs more than it may have. Shipped content does not reach
        // it — `bake_combat` refuses a muzzle speed past the sampler, and
        // gravity carries the fastest round there only after a fall of
        // some 90 m, more than the island's relief — so this is the
        // backstop that lets the sample spacing be a guarantee rather than
        // a hope. An arrow moving faster than the sim can honestly trace
        // stops flying; it does not fly untraced.
        let need = (len_mm / ARROW_STEP_MM as f32) as usize + 1;
        if need > MAX_ARROW_SUBSTEPS {
            // Falling faster than the sampler can honestly trace — a long
            // drop off a height: it falls from where it is rather than
            // flying on untraced.
            land(
                seed,
                tick,
                cc,
                spent,
                &mut arrows.lit,
                ix,
                &a,
                None,
                [0; 3],
                [0; 3],
                None,
            );
            arrows.a[ix].life = 0;
            continue;
        }
        let n = need.max(1);

        let (ox, oy, oz) = (a.qx as f32, a.qy as f32, a.qz as f32);
        let (sx, sy, sz) = (dx as f32, dy as f32, dz as f32);
        let lobbed = a.hurled.count > 0 && cc.held_lob(a.hurled.item).is_some();
        let head = if lobbed { LOB_R_M } else { ARROW_R_M };

        // Pass one: how far along the segment the world stops it, if it
        // does. Pure point sampling — ground, then occupants, then pieces.
        //
        // The three predicates used to be one `||` chain and are now an
        // `if`/`else if` ladder in the same order, which short-circuits
        // identically — the arrow stops on exactly the sample it always
        // stopped on. What the ladder adds is **which** of the three
        // answered, because that is the difference between a puff of dirt,
        // a chip of bark and a splintered plank, and it is knowable here
        // and nowhere else (`SURF_*`).
        let (stop_t, surf, built) = world_stop(
            seed,
            haven,
            cols,
            occ,
            (ox, oy, oz),
            (sx, sy, sz),
            n,
            n,
            head,
        );

        // Pass two: the nearest body whose closest approach to the segment
        // comes at or before the world's stop. Solved rather than sampled,
        // so a body is never missed between two taps — and compared against
        // `stop_t`, so a body behind a trunk is never reached.
        //
        // **`Pose::Live`, and it is a refusal rather than an omission**
        // (lag comp, the gun's slice). This shaft was launched on an
        // earlier tick and has been flying since; the client was paid for
        // its aim at the draw, and rewinding 1.3 m of a four-second journey
        // against a quarter-second-old world would hit people the arrow
        // visibly flew past. `Pose`'s own doc has the whole argument and
        // `DECISIONS.md` §open carries the launch half, which is the part
        // this does NOT decide.
        let best = nearest_body(
            players,
            (ox, oy, oz),
            (sx, sy, sz),
            stop_t,
            a.owner,
            Pose::Live,
        );

        // Pass three: an animal the shaft enters before the world stops it
        // and before any body. It lodges where it went in, as it does in a
        // player, and the hit goes out to `World` to land.
        if let Some(q) = quarry.as_deref_mut() {
            let beast = q
                .first((ox, oy, oz), (sx, sy, sz), Pose::Live)
                .filter(|m| m.t <= stop_t && best.is_none_or(|b| m.t < b.enter));
            // A dial's drum it meets first turns that dial, and the arrow
            // drops off the stone there.
            let drum = q.drums.first((ox, oy, oz), (sx, sy, sz)).filter(|&(_, t)| {
                t <= stop_t && best.is_none_or(|b| t < b.enter) && beast.is_none_or(|m| t < m.t)
            });
            if let Some((i, t)) = drum {
                let dr = q.drums.d[i];
                q.strike(crate::mech::DrumShot {
                    mech: dr.mech,
                    dial: dr.dial,
                    by: a.owner,
                });
                push_impact(
                    events,
                    SURF_WORLD,
                    IMPACT_ARROW,
                    (ox, oy, oz),
                    (sx, sy, sz),
                    t,
                );
                a.qx = crate::fmath::floor_i32(ox + sx * t);
                a.qy = crate::fmath::floor_i32(oy + sy * t);
                a.qz = crate::fmath::floor_i32(oz + sz * t);
                land(
                    seed,
                    tick,
                    cc,
                    spent,
                    &mut arrows.lit,
                    ix,
                    &a,
                    None,
                    [0; 3],
                    [0; 3],
                    None,
                );
                arrows.a[ix].life = 0;
                continue;
            }
            if let Some(m) = beast {
                q.push(MobShot {
                    slot: m.slot,
                    by: a.owner,
                    damage: a.damage,
                });
                a.qx = crate::fmath::floor_i32(ox + sx * m.t);
                a.qy = crate::fmath::floor_i32(oy + sy * m.t);
                a.qz = crate::fmath::floor_i32(oz + sz * m.t);
                let beast = &q.mobs.m[m.slot];
                let host = (crate::mob::mob_id(m.slot), beast.respawn_at);
                // It stands out of the animal where it went in (Rust's do).
                let (off, dir) = crate::spent::lodge_pose(
                    (ox + sx * m.t, oy + sy * m.t, oz + sz * m.t),
                    crate::spent::feet_mm(&beast.body),
                    beast.yaw,
                    (dx, dy, dz),
                );
                land(
                    seed,
                    tick,
                    cc,
                    spent,
                    &mut arrows.lit,
                    ix,
                    &a,
                    Some(host),
                    dir,
                    off,
                    None,
                );
                arrows.a[ix].life = 0;
                continue;
            }
        }

        if let Some(BodyHit {
            t,
            slot: j,
            enter,
            exit,
            qy: feet_q,
            crouched: struck_low,
            part: lying_part,
        }) = best
        {
            let range_cm = ((a.flown as f32 + len_mm * t) / 10.0) as u16;
            // The safe zone: the archer's body now, if they are still here.
            let shooter = players.iter().position(|p| p.active && p.id == a.owner);
            let shield = match shooter {
                Some(s) if s != j => {
                    let (sh, v) = crate::combat::pair_mut(players, s, j);
                    crate::combat::shielded(sh, v)
                }
                _ => crate::combat::protected(&players[j]),
            };
            if shield {
                // It glances off a body the zone protects and drops there.
                a.qx = crate::fmath::floor_i32(ox + sx * t);
                a.qy = crate::fmath::floor_i32(oy + sy * t);
                a.qz = crate::fmath::floor_i32(oz + sz * t);
                land(
                    seed,
                    tick,
                    cc,
                    spent,
                    &mut arrows.lit,
                    ix,
                    &a,
                    None,
                    [0; 3],
                    [0; 3],
                    None,
                );
                arrows.a[ix].life = 0;
                continue;
            }
            let v = &mut players[j];
            // Did the shaft cross the head on its way through? The span is
            // clipped against the world's stop first, so an arrow that
            // buries itself in a windowsill at chest height is not credited
            // with the skull that was on the far side of it.
            // The feet the SCAN resolved, which for an arrow is the live
            // body and is spelled that way anyway: one rule for both
            // shots — the band is always measured off the cylinder the hit
            // was decided against (`BodyHit::qy`).
            let feet_mm = feet_q as f32 * (POS_Y_Q * MM_PER_M);
            // Hoisted, because the rung is now a fact the shooter is told
            // and not only a multiplier: `EV_HIT` carries it (v58).
            let part = lying_part.unwrap_or_else(|| {
                part_crossed(oy, sy, feet_mm, enter, exit.min(stop_t), struck_low)
            });
            let dmg = crate::combat::part_damage(a.damage, part, a.head_pct, a.limb_pct);
            // The funnel, reduced: an arrow is a hit like any other.
            let h = crate::combat::hurt(cc, v, dmg);
            let died = h.died;
            let (vid, left, vmax) = (v.id, h.left as u32, v.hp_max as u32);
            // The scaled number on both events, not the bow's column.
            // `EV_HIT` is the attacker's hitmarker and `EV_HURT` the
            // victim's arc, and each is answering "how hard was that",
            // which is the blow that arrived and not the one on the row.
            events.push(EV_HIT, a.owner, vid, crate::world::hit_c(part, dmg));
            // Where it came FROM, which for something still in flight is the
            // reverse of where it was going — truer than the archer's current
            // position, because the archer has had the whole flight to move.
            events.push(
                EV_HURT,
                vid,
                crate::combat::bearing_sector(-(dx as i64), -(dz as i64)) as u32,
                crate::world::hurt_c(part, dmg),
            );
            events.push(EV_HEALTH, vid, left, vmax);
            if died {
                // `EV_DEATH` is `die`'s (wounded v0): this arrow may have
                // laid the body down rather than killed it.
                kills[n_kills] = Kill {
                    victim: j,
                    by: a.owner,
                    item: a.item,
                    range_cm,
                    head: part == crate::collide::Part::Head,
                };
                n_kills += 1;
            }
            // Dealt damage, so it rides this body for the lodge — the
            // arrow you may not re-use during the fight you fired it in.
            // The point is the closest approach the solve already found,
            // the arrow's position at the instant it met the body; `die`
            // has not run yet, so `deaths` names the life it went into.
            a.qx = crate::fmath::floor_i32(ox + sx * t);
            a.qy = crate::fmath::floor_i32(oy + sy * t);
            a.qz = crate::fmath::floor_i32(oz + sz * t);
            let host = (vid, u64::from(players[j].deaths));
            // It stands out of the body where it went in — `enter`, the
            // crossing into its radius, not the closest approach `t`, which
            // is its axis — turning with it (Rust's arrows stay in whoever
            // they hit).
            let (off, dir) = crate::spent::lodge_pose(
                (ox + sx * enter, oy + sy * enter, oz + sz * enter),
                crate::spent::feet_mm(&players[j].body),
                players[j].frame.yaw,
                (dx, dy, dz),
            );
            land(
                seed,
                tick,
                cc,
                spent,
                &mut arrows.lit,
                ix,
                &a,
                Some(host),
                dir,
                off,
                None,
            );
            arrows.a[ix].life = 0;
            continue;
        }

        if let Some(kind) = surf {
            // Where it actually landed, in the body's own quanta.
            //
            // **Reached only here, which is the whole reason this is
            // trustworthy.** The body branch above `continue`s, so an arrow
            // that found flesh never arrives — a hit is `EV_HIT` and draws a
            // hitmarker, not a chip out of the scenery. This is the other
            // outcome: the arrow met the world and stopped.
            //
            // `stop_t` is the fraction the sample loop broke on, so this is
            // the sim's own stop point rather than a re-solve of it. The
            // quanta are `Body`'s (3 cm x/z, 1 cm y) and not the arrow's
            // millimetres, because the wire already has windows and a range
            // check for those and a decal is 20 cm across — a unit no eye
            // can find is a unit not worth three bits an axis.
            push_impact(
                events,
                kind,
                IMPACT_ARROW,
                (ox, oy, oz),
                (sx, sy, sz),
                stop_t,
            );
            // …and the wall takes it, on `hitscan`'s ordering and for its
            // reason. `(ox, oz)` is the arrow's position at the start of
            // this tick — one tick of flight back from the wall, which is
            // the side it came from and what the hard/soft rule asks for.
            if let Some(hit) = built {
                if a.structure > 0 {
                    chips[n_chips] = Chip {
                        hit: hit.at,
                        deploy: hit.deploy,
                        structure: hit.bill(a.damage, a.structure),
                        from_x: ox / MM_PER_M,
                        from_z: oz / MM_PER_M,
                        by: a.owner,
                    };
                    n_chips += 1;
                }
            }
            // Missed every body, so it **sticks** where it went in, at the
            // angle it was flying (Rust's arrows stand in trunks, walls and
            // dirt). Where it went in is found inside this last step with
            // the same ladder, `STICK_STEPS` finer, and kept on the free
            // side: the stop sample itself is inside the trunk, the wall or
            // the hillside, and a point inside a wall could be on the wrong
            // side of it when the arrow falls out.
            let lo = (stop_t - 1.0 / n as f32).max(0.0);
            let from = (ox + sx * lo, oy + sy * lo, oz + sz * lo);
            let span = stop_t - lo;
            let last = (sx * span, sy * span, sz * span);
            let (t2, _, _) = world_stop(
                seed,
                haven,
                cols,
                occ,
                from,
                last,
                STICK_STEPS,
                STICK_STEPS,
                head,
            );
            let back = (t2 - 1.0 / STICK_STEPS as f32).max(0.0);
            a.qx = crate::fmath::floor_i32(from.0 + last.0 * back);
            a.qy = crate::fmath::floor_i32(from.1 + last.1 * back);
            a.qz = crate::fmath::floor_i32(from.2 + last.2 * back);
            let dir = crate::spent::stick_dir(dx, dy, dz);
            land(
                seed,
                tick,
                cc,
                spent,
                &mut arrows.lit,
                ix,
                &a,
                None,
                dir,
                [0; 3],
                built,
            );
            arrows.a[ix].life = 0;
            continue;
        }

        a.qx += dx;
        a.qy += dy;
        a.qz += dz;
        a.flown = a.flown.saturating_add(len_mm as u32);
        a.life -= 1;
        if a.life == 0 {
            // Out of flight in the air: it falls to whatever is under it
            // rather than vanishing (`NOW.md` §5 item 2).
            land(
                seed,
                tick,
                cc,
                spent,
                &mut arrows.lit,
                ix,
                &a,
                None,
                [0; 3],
                [0; 3],
                None,
            );
        }
        arrows.a[ix] = a;
    }
    (n_kills, n_chips)
}

/// What a shot walk stopped on, when what it stopped on was **built** —
/// the address and the store it lives in.
///
/// The two stores share one four-part address by design (`Deploys::
/// find_index` says so: a door and its doorway have one), so a walk that
/// reaches both has to say which. It is the same discriminator
/// `build::repair` takes as its `deploy` flag and the same one the wire
/// carries as `world::STRUCT_DEPLOY_BIT`; without it the shot path would
/// have to guess, and a guess here charges a wall for a furnace's hit or
/// silently drops the chip.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Struck {
    pub at: collide::PieceHit,
    /// `true` <=> the address names a `DeployRec`, not a `PieceRec`.
    pub deploy: bool,
    /// A deployable a body walks over (`collide::low_deploy_stop`): a bag,
    /// a fire pit, spikes. It takes a weapon's body damage, not its
    /// structure column ([`Struck::bill`]).
    pub low: bool,
}

impl Struck {
    /// What one blow takes off it. A wall is priced against raid tools; a
    /// bedroll or a board of stakes is cloth and sticks, and a hatchet at
    /// two a swing would need a hundred of them.
    pub fn bill(&self, damage: u16, structure: u16) -> u16 {
        if self.low {
            damage.max(structure)
        } else {
            structure
        }
    }
}

/// A chip a shot took out of a building piece — found here, applied by
/// `World`.
///
/// **Handed back rather than written, for `Kill`'s reason stated one type
/// up**: damaging a piece needs the store, the build and deploy content and
/// the tick's removal budget, and this pass holds none of them — it holds
/// the collision index and half a world. Taking `&mut Pieces` here would
/// also make the shot pass the only reader of that store that is not a
/// build verb, and would put a store-mutating parameter on the one function
/// `tests/shoot.rs` drives with a hand-built `ColIndex`.
///
/// The address travels, never a store index. `charge::detonate` states the
/// rule: the walk that finds a piece and the write that damages it are
/// separated — here by the body pass, the remaining arrows and every other
/// player's shot on the same tick — and any of those can drop a piece and
/// swap-remove another into its slot. `World::chip` re-resolves the address
/// at the moment it charges the damage, and a hit whose piece has gone is
/// simply no longer a hit: the shot still stopped and still drew its
/// impact, and only the chip is lost.
#[derive(Clone, Copy, Default)]
pub struct Chip {
    /// Which piece — `build`'s four-part address, the same one
    /// `melee::cast`'s world arm picks and `deploy::damage_piece` writes
    /// against, so a shot and a swing name a wall identically.
    pub hit: collide::PieceHit,
    /// Which store that address names ([`Struck::deploy`], carried out).
    /// `World::chip` re-resolves through `Deploys::find_index` and
    /// `deploy::damage_deploy` when it is set, and pays no side price:
    /// a box has no facing, exactly as `charge::detonate` has it (and as
    /// `combat::raid`'s `Target::Deploy` arm had it before the ray).
    pub deploy: bool,
    /// What to take off it: the weapon's `structure` column, or its body
    /// damage against what a body walks over ([`Struck::bill`]). Never
    /// zero — a weapon with no structure column produces no `Chip` at all,
    /// so this array holds only hits that will be charged.
    pub structure: u16,
    /// Where the shot came from, metres, planar — what the hard/soft side
    /// rule reads. For an arrow that is its position one tick of flight
    /// back; for a bullet it is the muzzle. Both are the approach side,
    /// which is what the rule is actually about.
    pub from_x: f32,
    pub from_z: f32,
    /// Who struck it: the raid's own hitmarker is theirs alone (`EV_HIT`
    /// with no victim), never the island's.
    pub by: u32,
}

/// How far along `s` from `o` the **world** stops a shot, and what stopped
/// it — the ground, an occupant, or a built piece, asked in that order.
///
/// Point samples `1/n` of the segment apart; `1.0` and `None` mean nothing
/// did. Both ends are millimetres, because both callers hold millimetres and
/// the metre conversion the collision queries want happens once per sample
/// here rather than twice in two copies.
///
/// **`n` is the spacing and `upto` is how far to walk**, and they are two
/// parameters rather than one because a caller may know that nothing past
/// some fraction of the segment can change its answer. Shortening the walk
/// by shrinking `n` would move every sample; shortening it with `upto`
/// leaves the ones it does take exactly where they were, which is what makes
/// the truncation invisible to the result rather than a second sampler.
///
/// **Shared by the arrow and the bullet on purpose.** A tick of flight and
/// a whole hitscan reach are the same question over a different segment,
/// and two copies of this ladder would be two chances for a bullet and an
/// arrow to disagree about what a trunk is — the shape `CLAUDE.md`'s
/// event-payload trap warns about, one crate over.
/// `probe` is the sample's own extent, metres — an arrowhead's
/// [`ARROW_R_M`] for both shots, `melee::MELEE_PROBE_M` for a swing, which
/// is how a swing gets its forgiveness at a plank without a second walk.
#[allow(clippy::too_many_arguments)]
pub(crate) fn world_stop(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    o: (f32, f32, f32),
    s: (f32, f32, f32),
    n: usize,
    upto: usize,
    probe: f32,
) -> (f32, Option<u8>, Option<Struck>) {
    let (ox, oy, oz) = o;
    let (sx, sy, sz) = s;
    let mut stop_t = 1.0f32;
    let mut surf: Option<u8> = None;
    let mut built: Option<Struck> = None;
    let mut prev = (ox / MM_PER_M, oz / MM_PER_M);
    for k in 1..=upto.min(n) {
        let t = k as f32 / n as f32;
        let px = (ox + sx * t) / MM_PER_M;
        let py = (oy + sy * t) / MM_PER_M;
        let pz = (oz + sz * t) / MM_PER_M;
        // The solid surface, not `height`: a shot stops where a player
        // stands, which on an authored site is the carved floor and on a
        // face the drawn rock (`face::surface`). A raw read here puts the
        // impact — and the decal drawn from it — several metres under the
        // pad, or the arrow through a buttress.
        // `shot_stop` rather than `shot_blocked`: the address it names is
        // what the caller charges structure damage against. The ladder is
        // otherwise unchanged — ground, then occupants, then pieces, and
        // the first answer wins — so a shot stops exactly where it did.
        let mut hit = None;
        // What a body walks over stops the blow too. Where a piece stopped it
        // first, only the floor gives way to what lies on it: a wall does
        // not, or a bag against its far side could be hit through it.
        let from_y = py - sy / (n as f32 * MM_PER_M);
        let low = || {
            collide::low_deploy_stop(seed, haven, cols, px, pz, (from_y, py), probe).map(
                |(at, floor)| {
                    let hit = Struck {
                        at,
                        deploy: true,
                        low: true,
                    };
                    (hit, floor)
                },
            )
        };
        let what = if py <= crate::face::surface(occ, seed, haven, px, pz) {
            hit = low().map(|(h, _)| h);
            Some(if hit.is_some() {
                SURF_BUILT
            } else {
                SURF_GROUND
            })
        } else if occ.blocks_volume(seed, px, pz, py, probe, probe) {
            Some(SURF_WORLD)
        } else {
            // Pieces, then deployables — and this is not a tie-break, it is
            // an order two shapes can never both answer. A solid deployable
            // stands at its cell's centre and `DEPLOY_VOL`'s const block
            // proves its inflated volume never reaches the boundary; the
            // widest bench leaves 0.6 m of clear cell between its face and
            // the edge, against a 0.17 m step. So no sample can be both
            // crossing an edge and inside a box.
            //
            // The one place they do overlap is a 2*`ARROW_R_M` sliver where
            // a box's base meets the floor it stands on, and there the
            // plane answering first is the honest read: at that altitude
            // the slab is what the arrowhead is in.
            hit = collide::shot_hit(seed, haven, cols, prev.0, prev.1, px, pz, py, probe)
                .map(|(at, deploy)| Struck {
                    at,
                    deploy,
                    low: false,
                })
                .or_else(|| {
                    collide::deploy_stop(seed, haven, cols, px, pz, py, probe).map(|at| Struck {
                        at,
                        deploy: true,
                        low: false,
                    })
                });
            hit = match hit {
                None => low().map(|(h, _)| h),
                Some(h) if !h.deploy => low()
                    .filter(|&(_, floor)| py <= floor + probe)
                    .map(|(h, _)| h)
                    .or(hit),
                solid => solid,
            };
            hit.map(|_| SURF_BUILT)
        };
        if what.is_some() {
            stop_t = t;
            surf = what;
            built = hit;
            break;
        }
        prev = (px, pz);
    }
    (stop_t, surf, built)
}

/// Where a hitscan shot stops against the world over its WHOLE reach.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BeamStop {
    /// The sample the walk stopped on (1-based) and how many it had; `k == n`
    /// with no surface is a beam that reached nothing.
    pub k: usize,
    pub n: usize,
    /// The stop point, millimetres.
    pub at_mm: (f32, f32, f32),
    /// What stopped it (`SURF_*`).
    pub surf: Option<u8>,
    /// The beam's unit direction.
    pub dir: (f32, f32, f32),
}

/// [`hitscan`]'s world walk from `origin_mm` along (`yaw`, `pitch`) for
/// `range_mm`, never truncated — for a client drawing the dust and the mark
/// of a miss the shard did not mark (it stops at
/// [`MAX_HITSCAN_MARK_SAMPLES`] so a decal cannot own the tick). The same
/// ladder, so the client and the shard cannot disagree about what a trunk
/// One tick of an arrow's flight against the world, for a client drawing
/// it (`render/tracer.rs`): the fraction along `o + s` (millimetres) the
/// world stops it at, or `None` while it flies on. The sim's own ladder at
/// the sim's own spacing, so the drawn arrow stops in the trunk the real
/// one stuck in rather than flying on through it. Cosmetic and client-side:
/// nothing in a tick calls this.
pub fn flight_stop(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    o: (f32, f32, f32),
    s: (f32, f32, f32),
) -> Option<f32> {
    let len = (s.0 * s.0 + s.1 * s.1 + s.2 * s.2).sqrt();
    let n = ((len / ARROW_STEP_MM as f32) as usize + 1).min(MAX_ARROW_SUBSTEPS);
    let (t, surf, _) = world_stop(seed, haven, cols, occ, o, s, n, n, ARROW_R_M);
    surf.map(|_| t)
}

/// is. Cosmetic and client-side: nothing in a tick calls this.
#[allow(clippy::too_many_arguments)]
pub fn beam_stop(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    origin_mm: (f32, f32, f32),
    dir: (f32, f32, f32),
    range_mm: u32,
) -> BeamStop {
    let n = (range_mm as usize / ARROW_STEP_MM as usize + 1).min(MAX_HITSCAN_SAMPLES);
    let (fx, sv, fz) = dir;
    let reach = range_mm as f32;
    let s = (fx * reach, sv * reach, fz * reach);
    let (stop_t, surf, _) = world_stop(seed, haven, cols, occ, origin_mm, s, n, n, ARROW_R_M);
    let k = if surf.is_some() {
        crate::fmath::floor_i32(stop_t * n as f32 + 0.5) as usize
    } else {
        n
    };
    BeamStop {
        k,
        n,
        at_mm: (
            origin_mm.0 + s.0 * stop_t,
            origin_mm.1 + s.1 * stop_t,
            origin_mm.2 + s.2 * stop_t,
        ),
        surf,
        dir,
    }
}

/// How a body scan answers *where was this body*.
///
/// The two shots in this module need different answers and the difference
/// is not a depth one caller happens to pass zero for — it is a rule about
/// each shot's own chronology — so it is a **type**. `Pose::Live` cannot be
/// given a depth, which is what stops the arrow acquiring one by accident
/// the next time this signature is edited.
///
/// [`Pose::Live`] is the arrow's. `findings/lagcomp-design-20260818.md`
/// §5.1 is the reasoning and it survives intact: an arrow in the store was
/// launched on an *earlier* tick and has been travelling ever since, so
/// rewinding this tick of its flight would resolve 1.3 m of a four-second
/// journey against a quarter-second-old world — hitting people the shaft
/// visibly flew past, and doing it to a shooter who has already been paid
/// for their aim once. The **launch** direction is the open question there
/// and it is refused deliberately now rather than by omission
/// (`DECISIONS.md` §open, lag comp — the arrow's launch aim).
///
/// [`Pose::Rewound`] is the bullet's, and it is the case lag compensation
/// exists for: a hitscan resolves on the tick its trigger came down, which
/// is the tick the client aimed on, against bodies that client was drawing
/// `INTERP_DELAY_TICKS` in the past.
#[derive(Clone, Copy)]
pub(crate) enum Pose<'a> {
    /// Present tick. Bit-identical to the scan before this type existed.
    Live,
    /// `back` ticks before `tick`, out of the ring, per slot.
    Rewound {
        rewind: &'a Rewind,
        tick: u64,
        back: u8,
    },
}

impl Pose<'_> {
    /// Where slot `slot` was, for this resolver's definition of *was*.
    ///
    /// The live pose is built here and handed to `pose_at` as the fallback,
    /// so every honest-answer refusal in the ring (cold row, wrong stamp,
    /// empty slot, a stranger's id) lands on the body the scan would have
    /// read anyway. `back == 0` short-circuits inside `pose_at`, so
    /// `Rewound { back: 0 }` and `Live` are the same bytes as well as the
    /// same idea.
    #[inline]
    fn of(self, slot: usize, p: &Player) -> RewindPose {
        let live = RewindPose::live(p);
        match self {
            Self::Live => live,
            Self::Rewound { rewind, tick, back } => rewind.pose_at(tick, slot, back, live),
        }
    }

    /// Where animal `slot` stood, by the same definition of *was*.
    #[inline]
    pub(crate) fn of_mob(self, slot: usize, m: &crate::mob::Mob) -> crate::rewind::MobPose {
        let live = crate::rewind::MobPose::live(m);
        match self {
            Self::Live => live,
            Self::Rewound { rewind, tick, back } => rewind.mob_at(tick, slot, back, live),
        }
    }
}

/// One body the shot reached, and everything the two resolvers need to know
/// about how it reached it.
///
/// **A named struct rather than the `(f32, usize)` tuple this used to
/// return**, and the reason is in `CLAUDE.md`'s trap list twice over: a
/// positional payload is where the reference ecosystem actually bled, and a
/// gate that re-derives a tuple's layout is checking the layout against
/// itself. Four values in a tuple would be four chances to swap two of them
/// at a call site, in a file where `t`, `enter` and `exit` are all segment
/// fractions of the same segment and all interchangeable to the compiler.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyHit {
    /// Segment fraction of the closest approach, clamped to `[0, 1]`. This
    /// is what decides *which* body was hit and where the arrow lodges.
    pub t: f32,
    /// Slot in `players`, not the network id — the caller already holds the
    /// array and wants `&mut players[slot]`.
    pub slot: usize,
    /// Segment fraction where the line **enters** that body's radius, and
    /// where it **leaves** it, clamped to `[0, 1]`. Together they are the
    /// span the shot spent inside the body, which is what [`part_crossed`]
    /// needs and what `t` alone cannot give: `t` is one point, and §7's
    /// rule is about the whole crossing.
    ///
    /// The caller clips `exit` against the world's stop before using it. It
    /// is not clipped here because `hitscan` asks this question **before**
    /// it knows where the world stopped — that is the whole of its
    /// truncation optimization — so a stop clipped in would be the wrong
    /// one on one of the two paths.
    pub enter: f32,
    pub exit: f32,
    /// The victim's **feet**, in `Body`'s own y quanta, as the scan
    /// resolved them — not as they are now.
    ///
    /// Carried rather than re-read at the call site, and that is the whole
    /// of what makes a rewound headshot coherent. The head band is an
    /// offset off the top of the same cylinder this scan solved against
    /// ([`part_crossed`]), so reading `players[slot].body.qy` afterwards
    /// would test a **present-tick crown** against a **past-tick
    /// horizontal solve** — a victim who jumped, fell or walked downhill in
    /// the last quarter-second gets a head floating away from the body the
    /// bullet was decided against.
    ///
    /// At [`Pose::Live`] this is exactly `players[slot].body.qy`, so the
    /// arrow's arithmetic is unchanged to the bit.
    pub qy: i32,
    /// The victim's stance as the scan resolved it (v83), for the same
    /// reason as `qy`: a rewound hit is scored against the crouch the
    /// shooter saw, not the one the victim holds now.
    pub crouched: bool,
    /// The part, already decided, when the body lies on the ground (a
    /// sleeper, [`RewindPose::lying`]): head, chest or legs by where along
    /// the body the line passed, since every altitude of a lying body is in
    /// the standing legs band. `None` for a standing body, which
    /// [`part_crossed`] scores.
    pub part: Option<Part>,
}

impl BodyHit {
    /// Which part this hit reached: [`Self::part`] for a lying body, else
    /// [`part_crossed`] over the span clipped at `stop_t`.
    #[inline]
    pub fn part_of(&self, oy: f32, sy: f32, stop_t: f32) -> Part {
        self.part.unwrap_or_else(|| {
            let feet_mm = self.qy as f32 * (POS_Y_Q * MM_PER_M);
            part_crossed(
                oy,
                sy,
                feet_mm,
                self.enter,
                self.exit.min(stop_t),
                self.crouched,
            )
        })
    }
}

/// Which body part did the shot's span inside this body reach?
///
/// **`reference/PROJECTILES.md` §7's rule, built for real**, which is
/// *damage the most significant body part along the line of sight*, not
/// the first one intersected. Until 2026-08-30 this was `head_crossed`, a
/// bool, and §9.4 stated the reduction that made a bool sufficient: with a
/// head and a body and nothing else, "most significant part crossed" is
/// "was the head interval crossed at all". A third band retires that
/// reduction — a span that misses the head has two answers now — so this
/// returns a [`Part`] and the ordering is [`Part`]'s own `Ord`.
///
/// It is still an interval overlap and still not a raycast: a shot that
/// clips a shin on its way into a chest is a **chest** hit, which is the
/// inversion §7 says they had to make on purpose (a limb in front of a
/// torso must not save the torso). What changed is that the answer is now
/// a `max` over three bands instead of a single compare against one.
///
/// Everything is **millimetres**, matching the two call sites' own units,
/// so nothing here converts and nothing rounds: `oy + sy * t` is the
/// shot's altitude at fraction `t`, and `feet_mm` is the victim's feet.
/// `t_lo` and `t_hi` are [`BodyHit::enter`] and [`BodyHit::exit`], the
/// second already clipped against the world's stop by the caller — a wall
/// between the chest and the head means the head was never reached.
///
/// `y` is linear in `t`, so the altitudes at the two ends **are** the
/// range over the span and there is nothing to sample. That is the whole
/// reason this is six adds and three compares rather than a walk.
///
/// **[`Part::Chest`] is the fallback and that is the shipped behaviour**,
/// not a new rule: a degenerate span (a stop before the entry) and a span
/// that lies entirely outside every band both score the raw damage, which
/// is what a `head_crossed` of `false` has always meant. The bands do not
/// tile the cylinder's *complement* — an altitude below the feet or above
/// the crown belongs to no part — so the fallback is doing real work and
/// is not dead.
///
/// Wall 1: `+ − × min max` only.
#[inline]
pub fn part_crossed(oy: f32, sy: f32, feet_mm: f32, t_lo: f32, t_hi: f32, crouched: bool) -> Part {
    // A stop before the entry means the shot never got inside this body at
    // all on the part of the segment that survived the world.
    if t_hi < t_lo {
        return Part::Chest;
    }
    let (a, b) = (oy + sy * t_lo, oy + sy * t_hi);
    let (lo, hi) = (a.min(b), a.max(b));
    let height = crate::collide::hit_height_m(crouched);
    let head_lo = feet_mm + (height - HEAD_BAND_M) * MM_PER_M;
    let head_hi = feet_mm + height * MM_PER_M;
    if hi >= head_lo && lo <= head_hi {
        return Part::Head;
    }
    // The legs, and the order matters: this is asked only after the head
    // has said no, so a span running shin-to-skull never reaches it.
    let limb_hi = feet_mm + crate::collide::limb_band_m(crouched) * MM_PER_M;
    if hi >= feet_mm && lo <= limb_hi {
        // Reaching the legs does not mean stopping there. A span from a
        // shin to a sternum touches both bands, and §7 scores it at the
        // chest — so the legs are only the answer when nothing above them
        // was touched.
        if hi > limb_hi {
            return Part::Chest;
        }
        return Part::Limb;
    }
    Part::Chest
}

/// The nearest body whose closest approach to the segment `o + s·t` comes at
/// or before `stop_t`, skipping the shooter. Solved rather than sampled, so
/// a body is never missed between two taps — and compared against the
/// world's stop, so a body behind a trunk is never reached.
///
/// **The hit decision is unchanged by headshots and that is deliberate.**
/// What the winner now carries as well is the span it spent inside the
/// body's radius — the same planar quadratic the closest approach already
/// half-solves, finished. Who is hit is still decided at the closest
/// approach, exactly as it was before there was a head, so this landed
/// without moving a single existing hit/miss assertion in `tests/shoot.rs`
/// or `tests/gun.rs`. A headshot is a question asked **of a hit**, never a
/// second way to score one.
///
/// **`pose` decides where each candidate stood** (lag comp, the gun's
/// slice). The liveness tests below stay on the LIVE record and that is
/// `combat::strike`'s rule word for word: the ring stores a position, not a
/// life, and a body that has since died or left is not a target however
/// solid it looked `back` ticks ago.
pub(crate) fn nearest_body(
    players: &[Player; MAX_PLAYERS],
    o: (f32, f32, f32),
    s: (f32, f32, f32),
    stop_t: f32,
    owner: u32,
    pose: Pose<'_>,
) -> Option<BodyHit> {
    let mut best: Option<BodyHit> = None;
    for (j, v) in players.iter().enumerate() {
        if !v.active || v.dead || v.hp == 0 || v.id == owner {
            continue;
        }
        let Some(hit) = body_crossing(o, s, stop_t, j, pose.of(j, v)) else {
            continue;
        };
        if best.is_none_or(|b| hit.t < b.t) {
            best = Some(hit);
        }
    }
    best
}

/// One body's crossing by the segment `o + s·t` (millimetres), solved
/// against the pose `at`: the closest approach and the span inside the
/// cylinder, as a [`BodyHit`] in slot `slot` — or `None` when the segment
/// passes beside the body, over or under it at the closest approach, or
/// comes closest only after `stop_t`.
///
/// [`nearest_body`]'s per-body arithmetic, lifted out verbatim (§0ray 2) so
/// a client can ask it of a snapshot: the swing prompt
/// (`ui::interact::resolve_swing_shadowed`) shadows a node behind a body with
/// this quadratic rather than a restated one. The liveness filter is the
/// caller's. Wall 1 only.
#[inline]
pub fn body_crossing(
    o: (f32, f32, f32),
    s: (f32, f32, f32),
    stop_t: f32,
    slot: usize,
    at: RewindPose,
) -> Option<BodyHit> {
    if at.lying {
        return lying_crossing(o, s, stop_t, slot, at);
    }
    let (ox, oy, oz) = o;
    let (sx, sy, sz) = s;
    let planar2 = sx * sx + sz * sz;
    let (bx, by, bz) = (
        at.qx as f32 * POS_XZ_Q,
        at.qy as f32 * POS_Y_Q,
        at.qz as f32 * POS_XZ_Q,
    );
    let (ax, ay, az) = (ox / MM_PER_M, oy / MM_PER_M, oz / MM_PER_M);
    let (ux, uy, uz) = (sx / MM_PER_M, sy / MM_PER_M, sz / MM_PER_M);
    // Closest approach in the plane, clamped to the segment. A
    // degenerate (purely vertical) shot pins to its start.
    let t = if planar2 <= 0.0 {
        0.0
    } else {
        (((bx - ax) * ux + (bz - az) * uz) / (ux * ux + uz * uz)).clamp(0.0, 1.0)
    };
    if t > stop_t {
        return None;
    }
    let (cx, cy, cz) = (ax + ux * t, ay + uy * t, az + uz * t);
    let (ddx, ddz) = (cx - bx, cz - bz);
    // A cylinder, exactly like `terrain::slot_blocks` — the house
    // shape. The head is a band off the top of this same cylinder
    // (`collide::HEAD_BAND_M`), never a second collider, so this test
    // is what it always was.
    if ddx * ddx + ddz * ddz > CAPSULE_RADIUS_M * CAPSULE_RADIUS_M {
        return None;
    }
    if cy < by || cy > by + crate::collide::hit_height_m(at.crouched) {
        return None;
    }
    // The rest of the quadratic the closest approach is the vertex of:
    // `|w + v·t|² = R²`, with `w` the muzzle-to-body planar offset. The
    // discriminant cannot be negative here — the compare above already
    // proved the line comes within `R` — but it is `max`ed at zero
    // anyway, because a `sqrt` of a float that is -1e-9 by rounding is
    // a NaN, and a NaN would spread through the span into
    // `part_crossed` and out of it as a silent chest hit.
    let vv = ux * ux + uz * uz;
    let (enter, exit) = if vv <= 0.0 {
        // A purely vertical shot never leaves its own column, so the
        // span is the point the hit was decided at — the same `t = 0`
        // pin above, for the same reason.
        (t, t)
    } else {
        let (wx, wz) = (ax - bx, az - bz);
        let wv = wx * ux + wz * uz;
        let ww = wx * wx + wz * wz;
        let disc = (wv * wv - vv * (ww - CAPSULE_RADIUS_M * CAPSULE_RADIUS_M)).max(0.0);
        let half = disc.sqrt() / vv;
        let centre = -wv / vv;
        (
            (centre - half).clamp(0.0, 1.0),
            (centre + half).clamp(0.0, 1.0),
        )
    };
    Some(BodyHit {
        t,
        slot,
        enter,
        exit,
        qy: at.qy,
        crouched: at.crouched,
        part: None,
    })
}

/// [`body_crossing`] for a body lying on its back facing `at.yaw`: a capsule
/// of radius [`collide::LIE_R_M`] along the ground, head behind the facing
/// and feet ahead of it, centred over `at`'s feet — the pose the client
/// draws (`anim::root_pose`). Closest points between the segment and the
/// body's axis (Ericson's segment–segment solve), so `t` is the closest
/// approach as it is for a standing body; the span is the chord a
/// perpendicular crossing would cut, which is all `enter` is used for.
fn lying_crossing(
    o: (f32, f32, f32),
    s: (f32, f32, f32),
    stop_t: f32,
    slot: usize,
    at: RewindPose,
) -> Option<BodyHit> {
    let r = collide::LIE_R_M;
    let len = collide::CAPSULE_HEIGHT_M;
    let half = len * 0.5 - r;
    let (fx, fz) = yaw_dir(at.yaw);
    let (cx, cy, cz) = (
        at.qx as f32 * POS_XZ_Q,
        at.qy as f32 * POS_Y_Q + r,
        at.qz as f32 * POS_XZ_Q,
    );
    // The axis, head end to feet end.
    let (hx, hz) = (cx - fx * half, cz - fz * half);
    let (ex, ez) = (fx * 2.0 * half, fz * 2.0 * half);
    let (ax, ay, az) = (o.0 / MM_PER_M, o.1 / MM_PER_M, o.2 / MM_PER_M);
    let (ux, uy, uz) = (s.0 / MM_PER_M, s.1 / MM_PER_M, s.2 / MM_PER_M);
    let aa = ux * ux + uy * uy + uz * uz;
    if aa <= 0.0 {
        return None;
    }
    let ee = ex * ex + ez * ez;
    let (rx, ry, rz) = (ax - hx, ay - cy, az - hz);
    let c = ux * rx + uy * ry + uz * rz;
    let f = ex * rx + ez * rz;
    let b = ux * ex + uz * ez;
    let denom = aa * ee - b * b;
    let mut t = if denom > 0.0 {
        ((b * f - c * ee) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut k = (b * t + f) / ee;
    if k < 0.0 {
        k = 0.0;
        t = (-c / aa).clamp(0.0, 1.0);
    } else if k > 1.0 {
        k = 1.0;
        t = ((b - c) / aa).clamp(0.0, 1.0);
    }
    if t > stop_t {
        return None;
    }
    let (px, py, pz) = (ax + ux * t, ay + uy * t, az + uz * t);
    let (dx, dy, dz) = (px - (hx + ex * k), py - cy, pz - (hz + ez * k));
    let d2 = dx * dx + dy * dy + dz * dz;
    if d2 > r * r {
        return None;
    }
    let chord = (r * r - d2).max(0.0).sqrt() / aa.sqrt();
    // Where along the body, from the crown, the line passed: the standing
    // bands laid flat, head first.
    let from_head =
        ((px - (cx - fx * len * 0.5)) * fx + (pz - (cz - fz * len * 0.5)) * fz).clamp(0.0, len);
    let part = if from_head <= HEAD_BAND_M {
        Part::Head
    } else if from_head >= len - collide::LIMB_BAND_M {
        Part::Limb
    } else {
        Part::Chest
    };
    Some(BodyHit {
        t,
        slot,
        enter: (t - chord).clamp(0.0, 1.0),
        exit: (t + chord).clamp(0.0, 1.0),
        qy: at.qy,
        crouched: at.crouched,
        part: Some(part),
    })
}

/// A hitscan kill fits the arrow's kill array because there are never more
/// of them than there are players, and one shot is one body at most.
/// Asserted rather than assumed: `World::tick` hands both passes the same
/// `[Kill; MAX_ARROWS]`, and the day `MAX_PLAYERS` outgrows `MAX_ARROWS`
/// that array stops being a container and becomes an overflow.
///
/// **It bounds the chip array on the same terms** (ranged structure damage
/// v0): `World::tick` hands both passes one `[Chip; MAX_ARROWS]` too, and
/// the two passes fill it under the two rules this covers — `step` writes
/// at most one chip per arrow over `0..MAX_ARROWS`, and `hitscan` at most
/// one per player. So wall 4's cap on this write is the array's own length
/// and this line is the check, rather than a bound restated at each
/// `chips[n_chips]`.
const _: () = assert!(
    MAX_PLAYERS <= MAX_ARROWS,
    "the hitscan pass writes at most one Kill and one Chip per player into \
     the arrow store's arrays — widen MAX_ARROWS or give the pass its own"
);

/// Every firearm on the shard fires, resolves and is paid for, once, on the
/// tick its trigger is down. Returns how many entries of `kills` were
/// written.
///
/// # Why this is not `draw`
///
/// `draw` runs inside `World::tick`'s player loop with one slot borrowed,
/// which is enough for a bow — a launch touches the shooter and nobody else
/// — and is not enough for a hitscan, whose whole resolution is a question
/// about every other body. So the gun is answered here, after the loop, for
/// the two reasons the arrow's flight is: every body has already taken its
/// step, so a shot resolves against final positions rather than positions
/// that are final for the low slots and stale for the high ones; and
/// nothing about a hit may depend on the shooter's slot index.
///
/// # A bullet is an arrow with the flight deleted
///
/// The segment is the weapon's whole reach in one pass instead of one
/// tick's velocity, and the two questions asked over it are the *same two
/// functions* the arrow asks — `world_stop` and `nearest_body`, with the
/// same constants — so a bullet and an arrow cannot disagree about what a
/// trunk is. They are asked in the **opposite order**, and only because
/// this segment is 295 taps where the arrow's is sixteen; the comment at
/// the call site has the argument and why the answer is identical. There
/// is no `Arrow` record, no slot, and no `MAX_ARROWS` claim — a hitscan
/// shot is not a sim entity, so there is nothing to store and nothing to
/// refuse for lack of room. What bounds the work is
/// `MAX_HITSCAN_SAMPLES` per shot and one shot per player per tick.
///
/// A kill it reports is laid down as `DEATH_BY_ARROW` (`world.rs`), whose
/// name is the only thing about it that is wrong: a seventh cause is a
/// wire change and that constant's doc carries the refusal.
///
/// # It raises `EV_SHOT`, and the reading it uses is the cheap one
///
/// Until wire v54 it raised none, on a stated argument: the payload is a
/// muzzle speed and a drop that the client re-flies (`render/tracer.rs`),
/// a hitscan has neither, and a zero in both would hang a motionless
/// tracer at the muzzle for four seconds. The argument was sound and the
/// conclusion outlived it — the same doc named the fix (*a spoken reading
/// of `EV_SHOT`'s spare bit patterns*) and then declined to take it, so a
/// firearm announced itself only by what it *reached* and a gunfight was
/// a private event for twenty-four days.
///
/// **`speed == 0` means instantaneous** and the low half of `c` carries
/// the **reach in decimetres**. The tracer reads the zero and draws
/// nothing to fly; the mixer reads it and picks the gunshot cue over the
/// bowshot, which is the whole of how the wire tells them apart without a
/// field for the item. `world.rs`'s doc on the constant is the authority
/// and `DECISIONS.md` §open carries the proposal.
///
/// It chips a wall exactly as an arrow does (the module header): the shot
/// stops on a piece, `Chip` carries the address out and `World::chip`
/// charges the revolver's `structure` against it. No falloff —
/// `content/weapons.toml` has no curve to read.
///
/// **It pays the head band exactly as an arrow does**, from the same two
/// functions and the same clip against the world's stop; this line said
/// "and no headshot" until headshot v0. The one difference is where the
/// multiplier is read from — a bullet takes it off `def` because a beam
/// has no flight to outlive a rebake, while an arrow copies it onto the
/// shaft at the draw.
///
/// # It is lag-compensated, and it is the only fight that now is
///
/// Melee rewound on 2026-08-29 (`combat::strike`, slice 4) and this pass
/// did not, which made the gun the **only** weapon on the shard decided by
/// ping — the asymmetry being worse than the uniform gap it replaced,
/// because lead error is largest exactly where the weapon is ranged. The
/// body scan now resolves against [`Pose::Rewound`] at the tick's granted
/// `favour`, and the head band is measured off the same rewound feet
/// ([`BodyHit::qy`]), so a crown is never solved at present-tick altitude
/// against a past-tick horizontal solve.
///
/// `favour` is indexed by **slot**, minted per tick by `World::tick` from
/// the shooter's own `Command::Input` and already clamped to
/// `Rewind::max_back()`. Zero — a slot nobody sent an input for, and every
/// non-server construction — makes `pose_at` return the live body, so a
/// zero favour is bit-identical to this pass before the parameter existed.
///
/// **The hurt bearing stays live**, `strike`'s rule and `strike`'s reason:
/// `EV_HURT` is an instruction to the victim (*turn this way*) and they are
/// at their present position when the arc appears. `range_cm` does rewind,
/// because it is a fact about the blow and is measured on the geometry the
/// hit was decided on.
///
/// **Unsalted**: the cone is drawn off the seed alone, which every client
/// is sent. The shard's pass is [`hitscan_hunting`], which takes the
/// world's secret; this spelling is the fixtures' and the examples'.
#[allow(clippy::too_many_arguments)]
pub fn hitscan(
    seed: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    tick: u64,
    rewind: &Rewind,
    favour: &[u8; MAX_PLAYERS],
    cc: &CombatContent,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
) -> (usize, usize) {
    // A fixture's rounds carry no ballistics, so nothing is launched into
    // this store; a fixture that wants flight calls `hitscan_hunting` with
    // its own and steps it (`bullet::step`).
    let mut spare = crate::bullet::Bullets::new();
    hitscan_in(
        seed, seed, haven, cols, occ, tick, rewind, favour, cc, players, events, kills, chips,
        &mut spare, None,
    )
}

/// [`hitscan`], with the island's animals in the line of fire: a round that
/// meets one before any body or the world stops in it, and its hit is
/// written to `quarry` for `World` to land (`mob::hurt_slot`). Animals are
/// not rewound — they are not in `Rewind` — so a hit on one is solved
/// against where it stands this tick.
///
/// `secret` is the cone's own channel of the world's salt (`World`'s
/// `CH_CONE_KEY`), the key of the cone's draw so a client that knows the
/// seed, the tick and its slot
/// cannot work out where its next round will stray — and so time its
/// shots for the draws that land dead on the line. `seed` itself is the
/// seed's cone.
#[allow(clippy::too_many_arguments)]
pub fn hitscan_hunting(
    seed: u64,
    secret: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    tick: u64,
    rewind: &Rewind,
    favour: &[u8; MAX_PLAYERS],
    cc: &CombatContent,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
    bullets: &mut crate::bullet::Bullets,
    quarry: &mut Quarry,
) -> (usize, usize) {
    hitscan_in(
        seed,
        secret,
        haven,
        cols,
        occ,
        tick,
        rewind,
        favour,
        cc,
        players,
        events,
        kills,
        chips,
        bullets,
        Some(quarry),
    )
}

#[allow(clippy::too_many_arguments)]
fn hitscan_in(
    seed: u64,
    secret: u64,
    haven: &terrain::Haven,
    cols: &ColIndex,
    occ: &mut Occupants,
    tick: u64,
    rewind: &Rewind,
    favour: &[u8; MAX_PLAYERS],
    cc: &CombatContent,
    players: &mut [Player; MAX_PLAYERS],
    events: &mut EventQueue,
    kills: &mut [Kill; MAX_ARROWS],
    chips: &mut [Chip; MAX_ARROWS],
    bullets: &mut crate::bullet::Bullets,
    mut quarry: Option<&mut Quarry>,
) -> (usize, usize) {
    let mut n_kills = 0usize;
    let mut n_chips = 0usize;
    for i in 0..MAX_PLAYERS {
        let p = &players[i];
        // A corpse, a sleeper and a downed body do not shoot. `World::tick`'s
        // player loop has already refused them the arm; this pass runs
        // outside that loop, so it restates the rule rather than inheriting
        // it — and the safe zone's with it: a gun cannot be drawn there. Nor
        // fired by a swimmer (`combat::waterlogged`). Down is the one that
        // was missing: a crawl keeps `hp` above zero (`wound::WOUNDED_HP`)
        // and its stored frame keeps the trigger bit (`crawl_frame` strips
        // only the copy the crawl steps), so without it a downed player
        // emptied the magazine from the ground.
        // Nor hands wrapping a bandage (`survival::hands_busy`).
        if !p.active
            || p.dead
            || p.sleeping
            || p.wounded
            || p.hp == 0
            || p.safe
            || crate::movement::swimming(&p.body)
            || crate::survival::hands_busy(p)
        {
            continue;
        }
        let item = held_item(p);
        let Some(def) = cc.held_ranged(item) else {
            continue;
        };
        if !def.hitscan {
            continue;
        }
        // The gun as its attachments make it (`attach.rs`).
        let gs = held_gun(p);
        let quiet = cc.quiet(&def, gs.mods);
        let def = cc.modded(def, gs.mods);
        let gun = def.gun;
        // The trigger. Released, it re-arms a semi-automatic; held, an
        // automatic fires at its cadence and a semi-automatic only once.
        if p.frame.buttons & BTN_PRIMARY == 0 {
            players[i].trigger_spent = false;
            continue;
        }
        if tick < p.next_swing || (gun.semi && p.trigger_spent) {
            continue;
        }
        // The sampler backstop, `step`'s in a different clock: a reach this
        // pass cannot sample at `ARROW_STEP_MM` cannot be honest about what
        // it hits, so the weapon does not fire rather than firing untraced.
        // `bake_combat` refuses such content at boot, so this is unreachable
        // with anything shipped — which is what lets the spacing be a
        // guarantee instead of a hope. Checked before anything is spent.
        let n = def.range_mm as usize / ARROW_STEP_MM as usize + 1;
        if n > MAX_HITSCAN_SAMPLES {
            continue;
        }
        // **Where the round comes from, and it is the magazine now.**
        // A weapon that declares one spends `Player::mag`; a weapon that
        // does not keeps `draw`'s rule and spends straight out of the pack.
        // `validate.rs` requires a magazine on every firearm, so the second
        // arm is unreachable with shipped content — it stays because
        // `CombatContent::EMPTY` and a bare test fixture can produce a
        // magazineless hitscan row, and an unguarded index into
        // `Player::mag` with `NO_MAG` is the aliasing the constant exists
        // to prevent.
        let mag = def.magazine > 0;
        let round = match mag {
            true if gs.loaded > 0 => Some(gs.round),
            true => None,
            false => def
                .ammo
                .iter()
                .copied()
                .take_while(|&a| a != NO_ITEM)
                .find(|&a| inv_count(&p.inv, a) > 0),
        };
        let (id, frame) = (p.id, p.frame);
        let (qx, qy, qz) = (p.body.qx, p.body.qy, p.body.qz);
        let crouched = p.crouched();
        let (held, magazine) = (held_item(p), def.magazine);
        // **The cone this shot leaves through** (Rust's `GetAimCone`): the
        // gun's own, what sustained fire has added and not yet bled off,
        // the hip's when the sights are not up, and the body's movement.
        // Read before this shot adds its own penalty.
        let bloom = gun.bloom_after(p.bloom, tick.saturating_sub(p.shot_at));
        let cone = gun.cone(bloom, frame.buttons & BTN_AIM != 0, stance_pct(p));
        // The cadence is the weapon's and it is paid on the pull, not on
        // the hit — `draw`'s rule, for `draw`'s reason: a refused shot must
        // not be re-attempted every tick. It is also what bounds the dry
        // click below to one event per `rate_ticks` per player.
        let (next, due) = cadence(tick, players[i].shot_due, &def);
        players[i].next_swing = next;
        players[i].shot_due = due;
        players[i].trigger_spent = gun.semi;
        // A broken gun fires nothing (`NOW.md` §0dur 2): the broken tool's
        // sentence, bounded by the cadence just paid.
        let sel = (players[i].frame.sel as usize).min(INV_SLOTS - 1);
        if cc.broken(players[i].inv[sel]) {
            events.push(
                crate::world::EV_GATHER_REFUSED,
                id,
                (held as u32) << 16 | crate::gather::REFUSE_G_BROKEN,
                0,
            );
            continue;
        }
        let Some(round) = round else {
            // **The dry click.** A trigger pulled on an empty magazine is a
            // refusal and not a silence: without it the gun going quiet is
            // indistinguishable from the client having dropped the input,
            // and the player is owed the sentence that says *press reload*.
            if mag {
                let pair = mag_pair(gs.loaded, magazine);
                events.push(
                    EV_RELOAD_REFUSED,
                    id,
                    (held as u32) << 16 | REFUSE_RL_EMPTY,
                    pair,
                );
            }
            continue;
        };
        // **A round with ballistics flies** (`bullet.rs`): one bullet per
        // pellet, refused whole — before the round is spent — when the store
        // or the shooter's share of it has no room for the volley.
        let flight = cc.ammo_def(round).filter(|a| a.speed_mmpt > 0);
        // A round may name its own count (a slug is one projectile).
        let pellets = match flight.map_or(0, |a| a.pellets) {
            0 => gun.pellets,
            n => n,
        };
        let pellets = (pellets as usize).clamp(1, MAX_PELLETS);
        if flight.is_some() && !bullets.room_for(id, pellets) {
            continue;
        }
        match mag {
            // One round out of the magazine. No event for the spend: the
            // client counts its own shots off `EV_SHOT` (`ClientCore`), and
            // a fill and a dry click both restate the pair, which heals it.
            true => set_held_gun(
                &mut players[i],
                GunState {
                    loaded: gs.loaded - 1,
                    ..gs
                },
            ),
            false => {
                inv_take(&mut players[i].inv, round, 1);
            }
        }
        players[i].bloom = bloom.saturating_add(gun.per_shot).min(gun.max);
        players[i].shot_at = tick;
        // Each pull wears the gun (`CombatContent::shot_wear`).
        cc.wear_shot(&mut players[i].inv[sel]);

        // Millimetres, and the same eye the bow leaves from — a gun fired
        // from the navel would clear cover the shooter cannot see over.
        let o = (
            (qx * (POS_XZ_Q * MM_PER_M) as i32) as f32,
            (qy * (POS_Y_Q * MM_PER_M) as i32 + eye_mm(crouched)) as f32,
            (qz * (POS_XZ_Q * MM_PER_M) as i32) as f32,
        );
        // **The aimed line at the frame's whole precision**: all sixteen
        // bits of yaw and the fine pitch, where the movement LUTs would
        // round a shot to 1.4° sideways and 0.7° up — a metre either way
        // at seventy.
        let aim = aim_dir(frame.yaw, frame.pitch, frame.pitch_fine);
        let reach = def.range_mm as f32;
        let spread = cone
            + if pellets > 1 {
                u32::from(gun.pellet)
            } else {
                0
            };
        // Keyed on the cone's channel of the world's salt (`World`'s
        // `CH_CONE_KEY`), not the public seed: a client that knows the seed and the tick its shot runs on
        // could otherwise pre-invert the cone and fire with no spread. A
        // salted shot's key is a PRF of the secret (`rng::sip24`), not a mix
        // of it: the shooter reads ~20 bits of every key back off `EV_SHOT`
        // at a tick it picks, and splitmix64 inverts, so a mixed secret came
        // back out offline. An unsalted world's secret is its seed, and its
        // key the seed's exactly, so every fixture keeps its cone.
        let key = if secret == seed {
            crate::rng::splitmix64(
                seed ^ CH_CONE ^ tick.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((i as u64) << 40),
            )
        } else {
            crate::rng::sip24(secret, seed ^ CH_CONE, tick, i as u64)
        };
        if let Some(ammo) = flight {
            // The round's share of the gun's damage (Rust's HV and fire
            // rounds), then one bullet per pellet down its own cone draw.
            let damage =
                (u32::from(def.damage) * u32::from(ammo.damage_pct) / 100).clamp(1, 0xFFFF) as u16;
            let speed = gun.muzzle(ammo.speed_mmpt);
            let life = crate::bullet::life_ticks(def.range_mm, speed);
            let (falloff_mm, falloff_pct) = if ammo.falloff_pct > 0 {
                (ammo.falloff_mm, ammo.falloff_pct)
            } else {
                (gun.falloff_mm, gun.falloff_pct)
            };
            let mut first = aim;
            for k in 0..pellets {
                let d = cone_dir(aim, spread, crate::rng::splitmix64(key ^ k as u64));
                if k == 0 {
                    first = d;
                }
                let (vx, vy, vz) = crate::bullet::velocity(d, speed);
                bullets.launch(crate::bullet::Bullet {
                    qx: o.0 as i32,
                    qy: o.1 as i32,
                    qz: o.2 as i32,
                    vx,
                    vy,
                    vz,
                    drop: ammo.drop_mmpt2,
                    owner: id,
                    item,
                    round,
                    damage,
                    structure: def.structure,
                    head_pct: def.head_pct,
                    limb_pct: def.limb_pct,
                    falloff_mm,
                    falloff_pct,
                    back: favour[i],
                    volley: tick as u32,
                    reach: def.range_mm,
                    flown: 0,
                    life,
                    lead: k == 0,
                });
            }
            // The report: the first pellet's line, the round's speed and
            // drop, and its reach — what a client needs to fly the tracer
            // (`world::shot_bullet_c`).
            let (wy, wp, wf) = wire_angles(first);
            events.push(
                EV_SHOT,
                id,
                u32::from(wf as u8) << 24 | u32::from(wy) << 8 | u32::from(wp),
                crate::world::shot_bullet_c(speed, ammo.drop_mmpt2, def.range_mm, quiet),
            );
            continue;
        }
        let ctx = Shot {
            seed,
            haven,
            cols,
            tick,
            rewind,
            back: favour[i],
            id,
            o,
            reach,
            n,
            def: &def,
        };
        // Every pellet is resolved before anything is said, so the report
        // leads the wire and what it reached follows it.
        let mut outs = [Pellet::Miss { t: 1.0 }; MAX_PELLETS];
        let mut dirs = [aim; MAX_PELLETS];
        for k in 0..pellets {
            dirs[k] = cone_dir(aim, spread, crate::rng::splitmix64(key ^ k as u64));
            outs[k] = ctx.resolve(players, occ, quarry.as_deref(), dirs[k]);
        }

        // **The report, and it names where the round went.** `speed == 0`
        // is the instantaneous reading (`world.rs`'s doc on the constant);
        // the bearing is the first pellet's after its cone, with the fine
        // pitch in the top byte, and the low half of `c` is how far it flew
        // in decimetres — so every client draws the tracer down the line the
        // bullet took and ends it where the bullet stopped.
        let (wy, wp, wf) = wire_angles(dirs[0]);
        let flown_dm = (reach * outs[0].t() / 100.0) as u32;
        events.push(
            EV_SHOT,
            id,
            u32::from(wf as u8) << 24 | u32::from(wy) << 8 | u32::from(wp),
            flown_dm.clamp(1, u32::from(u16::MAX)),
        );

        let mut hits = [Hit::default(); MAX_PELLETS];
        let mut n_hits = 0usize;
        let mut chip: Option<Chip> = None;
        for (k, out) in outs[..pellets].iter().enumerate() {
            match *out {
                Pellet::Miss { .. } => {}
                Pellet::Mob { slot, damage, .. } => {
                    if let Some(q) = quarry.as_deref_mut() {
                        q.push(MobShot {
                            slot,
                            by: id,
                            damage,
                        });
                    }
                }
                Pellet::Body {
                    slot,
                    part,
                    damage,
                    range_cm,
                    ..
                } => {
                    // Pellets that found one body land on it as one blow, at
                    // the worst part any of them crossed.
                    match hits[..n_hits].iter_mut().find(|h| h.slot == slot) {
                        Some(h) => {
                            h.damage = h.damage.saturating_add(damage);
                            h.part = h.part.max(part);
                            h.range_cm = h.range_cm.min(range_cm);
                        }
                        None => {
                            hits[n_hits] = Hit {
                                slot,
                                damage,
                                part,
                                range_cm,
                            };
                            n_hits += 1;
                        }
                    }
                }
                Pellet::World { t, surf, built } => {
                    // Where it landed, in the body's own quanta — `step`'s
                    // arithmetic. Reached only when no body was hit, so a
                    // decal is never drawn for a shot that found flesh.
                    let d = dirs[k];
                    push_impact(
                        events,
                        surf,
                        IMPACT_BULLET,
                        o,
                        (d.0 * reach, d.1 * reach, d.2 * reach),
                        t,
                    );
                    // …and the wall takes it: the first piece any pellet
                    // met, charged once per pellet that met a piece.
                    if let (Some(hit), true) = (built, def.structure > 0) {
                        let bill = hit.bill(def.damage, def.structure);
                        match chip.as_mut() {
                            Some(c) => c.structure = c.structure.saturating_add(bill),
                            None => {
                                chip = Some(Chip {
                                    hit: hit.at,
                                    deploy: hit.deploy,
                                    structure: bill,
                                    from_x: o.0 / MM_PER_M,
                                    from_z: o.2 / MM_PER_M,
                                    by: id,
                                });
                            }
                        }
                    }
                }
            }
        }
        if let Some(c) = chip {
            if n_chips < chips.len() {
                chips[n_chips] = c;
                n_chips += 1;
            }
        }

        for h in &hits[..n_hits] {
            let j = h.slot;
            if j != i {
                let (sh, v) = crate::combat::pair_mut(players, i, j);
                if crate::combat::shielded(sh, v) {
                    continue;
                }
            }
            let v = &mut players[j];
            let dmg = h.damage.min(u32::from(u16::MAX)) as u16;
            // The funnel, reduced: a bullet is a hit like any other, and
            // armor blunts it (armor v0).
            let hurt = crate::combat::hurt(cc, v, dmg);
            let (vid, left, vmax) = (v.id, hurt.left as u32, v.hp_max as u32);
            // A beam has no flight to reverse, so the bearing is the muzzle
            // to the victim's **live** body — `strike`'s rule: it is an
            // instruction to someone at their present position.
            let sector = crate::combat::bearing_sector(
                qx as i64 - v.body.qx as i64,
                qz as i64 - v.body.qz as i64,
            );
            events.push(EV_HIT, id, vid, crate::world::hit_c(h.part, dmg));
            events.push(
                EV_HURT,
                vid,
                sector as u32,
                crate::world::hurt_c(h.part, dmg),
            );
            events.push(EV_HEALTH, vid, left, vmax);
            if hurt.died && n_kills < kills.len() {
                // `EV_DEATH` is `die`'s (wounded v0), as for the arrow.
                kills[n_kills] = Kill {
                    victim: j,
                    by: id,
                    item,
                    range_cm: h.range_cm,
                    head: h.part == crate::collide::Part::Head,
                };
                n_kills += 1;
            }
        }
    }
    (n_kills, n_chips)
}

/// Salt for the gun's aim-cone draws, so they share no stream with any
/// other roll keyed by the same seed and tick.
const CH_CONE: u64 = 0x636F_6E65_5F76_3100;

/// One body a gunshot reached, its pellets summed (`hitscan`).
#[derive(Clone, Copy, Debug)]
struct Hit {
    slot: usize,
    damage: u32,
    part: Part,
    range_cm: u16,
}

impl Default for Hit {
    fn default() -> Self {
        Hit {
            slot: 0,
            damage: 0,
            part: Part::Limb,
            range_cm: u16::MAX,
        }
    }
}

/// What one pellet reached, and how far along its reach (`t`) it stopped.
#[derive(Clone, Copy, Debug)]
enum Pellet {
    Miss {
        t: f32,
    },
    Mob {
        t: f32,
        slot: usize,
        damage: u16,
    },
    Body {
        t: f32,
        slot: usize,
        part: Part,
        damage: u32,
        range_cm: u16,
    },
    World {
        t: f32,
        surf: u8,
        built: Option<Struck>,
    },
}

impl Pellet {
    fn t(&self) -> f32 {
        match *self {
            Pellet::Miss { t }
            | Pellet::Mob { t, .. }
            | Pellet::Body { t, .. }
            | Pellet::World { t, .. } => t,
        }
    }
}

/// One gunshot's fixed facts, shared by its pellets.
struct Shot<'a> {
    seed: u64,
    haven: &'a terrain::Haven,
    cols: &'a ColIndex,
    tick: u64,
    rewind: &'a Rewind,
    back: u8,
    id: u32,
    o: (f32, f32, f32),
    reach: f32,
    n: usize,
    def: &'a crate::combat::RangedDef,
}

impl Shot<'_> {
    /// Where one pellet along `d` goes: the nearest of a body, an animal and
    /// the world. **The cheap question first**: the body and animal solves
    /// cover the whole reach in a few hundred compares, and the world (a
    /// terrain read per tap) is walked only as far as the nearest of them —
    /// past it nothing the world could stop changes who was hit — or to
    /// `MAX_HITSCAN_MARK_SAMPLES` when nothing is in the line.
    ///
    /// **Rewound**: this shot was fired on this tick, so the bodies it is
    /// asked about are put back where the shooter's screen had them.
    fn resolve(
        &self,
        players: &[Player; MAX_PLAYERS],
        occ: &mut Occupants,
        quarry: Option<&Quarry>,
        d: (f32, f32, f32),
    ) -> Pellet {
        let (o, reach, n) = (self.o, self.reach, self.n);
        let s = (d.0 * reach, d.1 * reach, d.2 * reach);
        let pose = Pose::Rewound {
            rewind: self.rewind,
            tick: self.tick,
            back: self.back,
        };
        let seen = nearest_body(players, o, s, 1.0, self.id, pose);
        let beast = quarry.and_then(|q| q.first(o, s, pose));
        let first_t = match (seen.map(|b| b.t), beast.map(|m| m.t)) {
            (Some(b), Some(m)) => Some(b.min(m)),
            (b, m) => b.or(m),
        };
        let upto = match first_t {
            Some(t) => (t * n as f32) as usize + 1,
            None => MAX_HITSCAN_MARK_SAMPLES,
        };
        let (stop_t, surf, built) = world_stop(
            self.seed, self.haven, self.cols, occ, o, s, n, upto, ARROW_R_M,
        );
        let best = seen.filter(|b| b.t <= stop_t);
        let gun = self.def.gun;
        // An animal in front of every body and short of the world's stop
        // takes the round; it stops there, and marks nothing.
        if let Some(m) = beast {
            if m.t <= stop_t && best.is_none_or(|b| m.t < b.enter) {
                return Pellet::Mob {
                    t: m.t,
                    slot: m.slot,
                    damage: gun.fall_off(self.def.damage, (reach * m.t) as u32),
                };
            }
        }
        if let Some(BodyHit {
            t,
            slot,
            enter,
            exit,
            qy: feet_q,
            crouched: struck_low,
            part: lying_part,
        }) = best
        {
            // The head band off the **rewound** feet — the cylinder the hit
            // was solved against — and clipped against the world's stop: a
            // beam that dies in a wall did not reach what stood behind it.
            let feet_mm = feet_q as f32 * (POS_Y_Q * MM_PER_M);
            let part = lying_part.unwrap_or_else(|| {
                part_crossed(o.1, s.1, feet_mm, enter, exit.min(stop_t), struck_low)
            });
            let raw = crate::combat::part_damage(
                self.def.damage,
                part,
                self.def.head_pct,
                self.def.limb_pct,
            );
            return Pellet::Body {
                t,
                slot,
                part,
                damage: u32::from(gun.fall_off(raw, (reach * t) as u32)),
                range_cm: (reach * t / 10.0) as u16,
            };
        }
        match surf {
            Some(surf) => Pellet::World {
                t: stop_t,
                surf,
                built,
            },
            None => Pellet::Miss { t: 1.0 },
        }
    }
}

/// The tick a gun may fire again after firing on `tick`, and the exact
/// moment behind it in 256ths of a tick (`Player::shot_due`). A firearm
/// with a sub-tick rate carries the remainder when the trigger was held —
/// it fired on the very tick its last shot allowed — so a 5.25-tick rifle
/// fires on 0, 6, 11, 16, 21 and averages its rate; a shot taken later
/// starts the count afresh. Everything else keeps whole ticks.
pub fn cadence(tick: u64, due: u64, def: &crate::combat::RangedDef) -> (u64, u64) {
    if def.rate_sub == 0 {
        return (tick + u64::from(def.rate_ticks.max(1)), 0);
    }
    let start = if due.div_ceil(256) == tick {
        due
    } else {
        tick * 256
    };
    let due = start + u64::from(def.rate_sub);
    (due.div_ceil(256).max(tick + 1), due)
}

/// Rust's stance penalty, in percent of the gun's `moving` term: nothing
/// standing or crouched still, the whole of it on the move, half of it for
/// a crouch-walk, and three times it in the air (Rust refuses a jump shot
/// outright; here it is merely hopeless). Read off the frame's intent, so
/// both ends of the wire compute it from facts they share.
pub fn stance_pct(p: &Player) -> u16 {
    stance_of(
        p.body.grounded,
        p.frame.move_x,
        p.frame.move_z,
        p.crouched(),
        p.frame.buttons,
    )
}

/// [`stance_pct`] off the facts themselves, for a client predicting its own
/// cone (the crosshair's spread) from the frame it is sending.
pub fn stance_of(grounded: bool, move_x: i8, move_z: i8, crouched: bool, buttons: u8) -> u16 {
    if !grounded {
        return 300;
    }
    if move_x.unsigned_abs().max(move_z.unsigned_abs()) < 16 {
        return 0;
    }
    let full = if crouched { 50 } else { 100 };
    // `movement::sprints`' rule: a held sprint key off the forward cone walks.
    let sprint = buttons & BTN_SPRINT != 0
        && buttons & BTN_AIM == 0
        && move_z > 0
        && move_x.unsigned_abs() <= move_z.unsigned_abs();
    if sprint {
        full * 3 / 2
    } else {
        full
    }
}

/// The aimed line at an input frame's whole precision: all of `yaw`'s
/// sixteen bits and `pitch` plus its fine fraction, on the pitch LUT's own
/// scale (`(pitch / 255 − ½)·π`), through `fmath` so native and wasm agree.
pub fn aim_dir(yaw: u16, pitch: u8, pitch_fine: i8) -> (f32, f32, f32) {
    let a = f32::from(yaw) * (core::f32::consts::TAU / 65536.0);
    let p =
        ((f32::from(pitch) + f32::from(pitch_fine) / 256.0) / 255.0 - 0.5) * core::f32::consts::PI;
    let (sa, ca) = crate::fmath::sin_cos(a);
    let (sp, cp) = crate::fmath::sin_cos(p);
    (sa * cp, sp, ca * cp)
}

/// `d` turned off its line by a draw inside a cone of `cdeg` hundredths of
/// a degree of apex — Rust's `GetModifiedAimConeDirection`, at most half
/// the apex off the line. The radius is drawn **uniform, not area-uniform**,
/// so shots crowd the centre: Rust's 2022 weighted cone ("about a fifth of
/// shots land dead centre"), and what makes a tap at range worth taking.
/// `key` is the draw; the same key turns the same line the same way.
pub fn cone_dir(d: (f32, f32, f32), cdeg: u32, key: u64) -> (f32, f32, f32) {
    if cdeg == 0 {
        return d;
    }
    let u = (key >> 40) as f32 / 16_777_216.0;
    let v = ((key >> 8) & 0xFF_FFFF) as f32 / 16_777_216.0;
    let r = crate::fmath::tan(u * cdeg as f32 * (core::f32::consts::PI / 36_000.0));
    let (sn, cs) = crate::fmath::sin_cos(v * core::f32::consts::TAU);
    let h = (d.0 * d.0 + d.2 * d.2).sqrt();
    let right = if h > 1e-6 {
        (d.2 / h, 0.0, -d.0 / h)
    } else {
        (1.0, 0.0, 0.0)
    };
    let up = (
        right.1 * d.2 - right.2 * d.1,
        right.2 * d.0 - right.0 * d.2,
        right.0 * d.1 - right.1 * d.0,
    );
    let (ox, oy) = (r * cs, r * sn);
    let x = d.0 + right.0 * ox + up.0 * oy;
    let y = d.1 + right.1 * ox + up.1 * oy;
    let z = d.2 + right.2 * ox + up.2 * oy;
    let l = (x * x + y * y + z * z).sqrt();
    (x / l, y / l, z / l)
}

/// A unit direction back to the wire's angles: yaw, pitch and the fine
/// pitch, [`aim_dir`] inverted (to the wire's own rounding).
pub fn wire_angles(d: (f32, f32, f32)) -> (u16, u8, i8) {
    let mut t = crate::fmath::atan2(d.0, d.2) / core::f32::consts::TAU;
    if t < 0.0 {
        t += 1.0;
    }
    let yaw = (crate::fmath::round(t * 65536.0) as u32 & 0xFFFF) as u16;
    let p = crate::fmath::asin(d.1.clamp(-1.0, 1.0));
    let x = (p / core::f32::consts::PI + 0.5) * 255.0;
    let whole = crate::fmath::round(x).clamp(0.0, 255.0);
    let fine = crate::fmath::round((x - whole) * 256.0).clamp(-128.0, 127.0);
    (yaw, whole as u8, fine as i8)
}
