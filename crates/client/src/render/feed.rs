//! This frame's own-facts, drained from the core **once** and read by
//! everything that wants them.
//!
//! ## Why this exists, and the bug it is the fix for
//!
//! `ClientCore::pop_hit`, `pop_death`, `pop_toast`, `pop_craft_toast` and the
//! three refusal queues are **destructive**: each hands a fact over exactly
//! once and then it is gone. That is correct for a ring the client owns — but
//! it means *two* readers is not "two readers", it is a race the earlier
//! system always wins.
//!
//! It happened. The audio slice added `audio::feed` popping all seven queues,
//! and the same-day HUD slice added `hud::feedback` popping six of them; the
//! two branches touched no common line, so **git merged them cleanly and the
//! result was silently broken** — `feedback` runs inside the `Stream` set,
//! `audio::feed` runs after it, so the HUD drained every ring and the game
//! made no sound for a hit, a gather, a craft or a refusal. Nothing failed. No
//! test could see it, because each half is correct alone.
//!
//! The fix is the one shape that cannot regress: **one drain, at a fixed point
//! in the frame, into a resource that readers borrow immutably.** A second
//! reader is now a `Res<Feed>` parameter, which cannot consume anything, so
//! the failure mode is not available. Adding a third costs nothing and risks
//! nothing.
//!
//! ## The bound
//!
//! Every array here is [`FEED_CAP`] long, which is `client_core`'s own
//! `TOAST_RING`. For the single-source arrays that cap is exact — the core
//! cannot hand over more per frame than the one ring holds. The shared
//! refusal queue is the exception and this line used to deny it: SIX verb
//! rings drain into it (research, craft, gather, build, deploy, consume),
//! so a frame can offer more refusals than one array holds with nothing
//! drifted anywhere. Overflow policy: **drop the newest and count it**
//! ([`Feed::dropped`]), matching `sound::CUE_QUEUE_CAP` — a seventh
//! refusal in one frame is noise, not news. A non-zero count on a
//! single-source array still means the core grew a ring and this file did
//! not follow.

use bevy::prelude::*;
use client_core::core::TOAST_RING;
use sim_core::collide::Part;

use super::Net;

/// How many of each fact one frame may carry. The core's own ring size, so
/// a full drain always fits.
pub const FEED_CAP: usize = TOAST_RING;

/// Which verb a refusal answers. The refusal queues are separate on the
/// wire and stay separate here, because the HUD turns each into a different
/// sentence (`ui::refusals`) — the audio side is the one that does not care.
///
/// **Adding a variant is green on `cargo test --workspace` and red at the
/// Bevy gate**, because the one exhaustive `match` over this type lives in
/// `render/hud.rs`, on the same side of `--features render` as the enum
/// (`CLAUDE.md`'s feature-line trap). `tests/ui.rs` §H moves that failure
/// into the code tier by reading both files as text.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Refused {
    // The default only exists so `Feed` can derive one for its fixed array;
    // no reader ever sees a slot past `n_refusals`.
    #[default]
    Craft,
    Build,
    Deploy,
    Research,
    /// A kiosk trade the sim refused (`sim_core::vend::REFUSE_V_*`).
    Vend,
    /// A ziggurat door that would not open (`sim_core::monument::REFUSE_S_*`).
    Swipe,
    /// An eat (`J`) or a drink (`H`) that did nothing —
    /// `sim_core::survival`'s `REFUSE_C_*`.
    ///
    /// **One variant for two verbs**, because the sim answers both on one
    /// `EV_CONSUME_REFUSED` and one of its three codes belongs to the drink
    /// alone. `ui::refusals::CONSUME` words all three so neither verb reads
    /// as the other.
    Consume,
    /// A gather swing the node refused (wire v42) —
    /// `sim_core::gather`'s `REFUSE_G_*`. The one variant whose entry
    /// carries an **item** beside the code (the held tool, `NO_ITEM` =
    /// bare hands), because its sentence names it: *your torch cannot
    /// harvest this* (`ui::refusals::GATHER`).
    Gather,
    /// A reload, or a trigger pulled on an empty magazine (wire v59) —
    /// `sim_core::ranged`'s `REFUSE_RL_*`. Carries the **held item** beside
    /// the code for [`Refused::Gather`]'s reason: its sentence names the
    /// hand (*a rock takes no magazine*, *no ammunition left for your
    /// Revolver*).
    Reload,
    /// An arc verb at a work (`sim_core::works::REFUSE_A_*`).
    Arc,
}

/// One frame's blows from **one direction**, as [`Feed::hurt_from`] hands
/// them out.
///
/// `from` is an absolute world bearing sector
/// (`sim_core::combat::bearing_sector`) — clockwise from north, on the
/// world's axes rather than the camera's, which is what lets the HUD
/// subtract its own yaw every frame and keep the mark on the attacker while
/// the player turns.
///
/// `damage` is the total that arrived from that bearing this frame and
/// `hits` how many blows it took. Both are kept: `damage` is what the arc's
/// weight reads, and the mixer reads the frame totals beside them —
/// [`Feed::hurt_damage`] weighs the cue and [`Feed::hurts`] is what tells a
/// blow from a starve tick, since a metabolic route announces nothing and
/// has no entry here at all (`crate::sound::hurt`).
///
/// **The per-sector split is still the arc's alone.** `Cue::Hurt` is
/// non-positional, so three light blows from three directions are two voices
/// (`sound::hurt::again`): they tell one blow from more than one, and how
/// hard, never how many past two nor from where.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Hurt {
    pub from: u8,
    pub damage: u16,
    pub hits: u16,
}

/// One frame of own-facts. Cleared and refilled by [`drain`]; read-only to
/// everything else.
/// The frame's removals: one tick's worth at the sim's own cap
/// (`client_core::core::REMOVED_RING`), which is past the 32 elements an
/// array derives `Default` for — so this defaults by hand.
#[derive(Clone, Copy)]
struct Removals([client_core::core::Removed; client_core::core::REMOVED_RING]);

impl Default for Removals {
    fn default() -> Self {
        Self([client_core::core::Removed::default(); client_core::core::REMOVED_RING])
    }
}

#[derive(Resource, Default)]
pub struct Feed {
    /// Total damage the local player dealt this frame, and whether any landed.
    /// Summed rather than listed because both readers want the sum: the HUD
    /// prints it and the mixer only asks whether it is non-zero.
    pub damage: u16,
    pub hits: u16,
    /// The **most significant** rung any of this frame's own hits landed
    /// on, or `None` if none of them touched a body (`PROJECTILES.md` §7 —
    /// the same rule the sim uses to pick one part out of one shot's span,
    /// applied here to pick one marker out of a frame's shots).
    ///
    /// `max` and not the last one, because the marker is a single symbol
    /// and the shot worth telling the player about is the best one they
    /// landed. It merges through `Part`'s derived `Ord`, which is why
    /// `Part::bits` is numbered to match: a headshot in a frame with two
    /// body hits still reads as a headshot.
    ///
    /// A wall hit contributes to `damage` and `hits` and **not** to this —
    /// `HitFact::part` is `None` for a structure, and a `Some(Chest)`
    /// there would promote a leg hit landed in the same frame.
    pub hit_part: Option<Part>,
    /// **You went down this frame** (wounded v0): `(ticks to the roll,
    /// chance per mille)` from `EventMsg::Wounded`, or `None`. One slot,
    /// not a list — a body goes down at most once between two drains.
    /// Three readers: the overlay starts its clock, the HUD toasts it, the
    /// mixer plays the fall.
    pub wounded: Option<(u16, u16)>,
    /// **You got up this frame**: `(chance beaten per mille, hp)` from
    /// `EventMsg::Recovered`, or `None`.
    pub recovered: Option<(u16, u16)>,
    /// What this frame's own hits landed on, oldest first — an
    /// **own-fact**, because `EV_HIT` is unicast to the attacker.
    ///
    /// ⚠ **Players AND animals**, and this line said "bodies" until
    /// 2026-08-31 while `mob::hurt` had been pushing `EV_HIT` with a tagged
    /// mob id in `b` the whole time. The two are one id space split by
    /// `mob::slot_of_id`, they are drawn out of two different stores
    /// (`bodies::Bodies` and `mobs::Herd`), and a reader that looks in one
    /// of them silently does nothing for half the victims in the game —
    /// which is what `render::impact` did on its first day. `bodies::stream`
    /// is correct to test membership rather than assume it: a mob id simply
    /// never matches a player entity, so the flinch is right by accident and
    /// this doc is what stops the next reader inheriting the accident.
    ///
    /// Beside the sum rather than replacing it: the two readers of `damage`
    /// and `hits` want the total (the HUD prints it, the mixer asks only
    /// whether it is non-zero) and the flinch wants the identities, and
    /// neither can be recovered from the other. A hit on a wall
    /// (`EV_STRUCT_HIT`) shares the core's ring and carries
    /// `client_core::core::NO_VICTIM`, which is filtered out here rather
    /// than handed on — nothing downstream should have to know the
    /// sentinel exists.
    hit_victims: [u32; FEED_CAP],
    n_hit_victims: usize,
    /// Blows landed on **you** this frame, merged by the direction they
    /// arrived from. `hurt_damage` is the total across all of them and
    /// `hurts` how many arrived; [`Feed::hurt_from`] is the list.
    ///
    /// **Merged by sector, not queued, and the cap is therefore structural
    /// (wall 4).** A bearing is one of `HURT_SECTORS` values and the wire
    /// cannot carry another (`HURT_SECTOR_BITS = 4`), so an array with one
    /// slot per sector cannot overflow however many blows land in a frame:
    /// a fifth shot from the north is the north entry getting heavier, not
    /// a sixth entry. There is no drop policy here because there is nothing
    /// to drop — which is the shape a bounded queue wants whenever the key
    /// space is small enough to be the bound.
    ///
    /// This replaced a single `Option<u8>` that kept the **latest** blow
    /// (hurt direction v0, 2026-08-29). Two attackers on opposite sides
    /// collapsed to whichever the sim resolved second: right about one real
    /// threat, silent about the other, and worst exactly when a fight has
    /// more than one person in it. `NOW.md` §0hrt item 2 owed the list.
    ///
    /// The `Option` it replaced was there because sector 0 is **north** and
    /// not "nothing"; a list keeps that guarantee for free, since an empty
    /// slice is unambiguous where a sentinel sector never was.
    hurt: [Hurt; sim_core::combat::HURT_SECTORS as usize],
    n_hurt: usize,
    pub hurt_damage: u16,
    pub hurts: u16,
    /// A blow this frame crossed your head: Rust's headshot crunch (v121).
    pub hurt_head: bool,
    deaths: [(u32, u32); FEED_CAP],
    n_deaths: usize,
    refusals: [Refused; FEED_CAP],
    refusal_codes: [u8; FEED_CAP],
    /// The item a refusal names, `sim_core::gather::NO_ITEM` when the
    /// sentence needs none — only `Refused::Gather` carries one today.
    refusal_items: [u16; FEED_CAP],
    n_refusals: usize,
    gathered: [(u16, u16); FEED_CAP],
    n_gathered: usize,
    crafted: [(u16, u16); FEED_CAP],
    n_crafted: usize,
    /// Items that did not fit and went to the ground this frame — a gather
    /// or a craft whose payout the pack could not hold. Own-fact, like the
    /// two rings above it and unlike `knocks`/`shots`.
    ///
    /// `(item, units dropped)`, the wire's `dropped` (v102).
    spills: [(u16, u16); FEED_CAP],
    n_spills: usize,
    /// `(recipe, coin burned)` per blueprint learned this frame.
    learned: [(u16, u16); FEED_CAP],
    n_learned: usize,
    /// Achievements earned this frame, oldest first (wire v118).
    achievements: [Option<protocol::Achieved>; FEED_CAP],
    n_achievements: usize,
    traded: [(u8, u8); FEED_CAP],
    n_traded: usize,
    /// Works that changed this frame (`EventMsg::Work`, wire v95): (work,
    /// `sim_core::works::WORK_EV_*`, who). Broadcast, like `knocks`.
    work_events: [(u8, u8, u32); FEED_CAP],
    n_work_events: usize,
    /// Answers that arrived this frame (`(kind, index, topic)`, wire v96);
    /// the words are in `ClientCore::lore`.
    arc_texts: [(u8, u8, u8); FEED_CAP],
    n_arc_texts: usize,
    /// Locks solved this frame: (mechanism, who). Broadcast.
    mech_solves: [(u8, u32); FEED_CAP],
    n_mech_solves: usize,
    /// Heals another player landed on this body this frame: (healer,
    /// item). Own-fact (`EventMsg::Healed`, wire v157).
    healed_by: [(u32, u16); FEED_CAP],
    n_healed_by: usize,
    /// Heals this body landed on another player this frame: (healed,
    /// item). Own-fact, the same `EventMsg::Healed` told to the healer.
    heals_given: [(u32, u16); FEED_CAP],
    n_heals_given: usize,
    /// Sleeping bags a teammate gave us this frame: the giver. Own-fact
    /// (`EventMsg::BagGiven`, wire v157).
    bags_given: [u32; FEED_CAP],
    n_bags_given: usize,
    /// `(slot, BEACON_*)` per announced thing that changed (wire v159).
    beacon_events: [(u8, u8); FEED_CAP],
    n_beacon_events: usize,
    /// Eats that landed this frame: (item index, the slot it was spent
    /// from). Own-fact; the refused half rides `refusals` as
    /// `Refused::Consume`. A ring since 2026-08-15 — it was a latched field
    /// pair (`last_eat` / `last_eat_refused`), and two consume answers in
    /// one drain window collapsed, which one frame reaches from the
    /// keyboard (`KeyJ` + `KeyH` are answered by one `World::tick`).
    consumed: [(u16, u16); FEED_CAP],
    n_consumed: usize,
    /// Rounds the magazine took out of the pack this frame, 0 for none
    /// (wire v59). A scalar and not a ring, unlike `consumed` above, and
    /// the reason is the sim: the reload verb costs `reload_ticks` on the
    /// shared cadence field, so a second fill cannot land in one drain
    /// window the way a `J` and an `H` can. If a weapon ever reloads in
    /// under a frame this becomes a ring, and the comment above says what
    /// that failure looked like.
    pub reloaded: u16,
    /// Knocks heard this frame: the door's address and who knocked (lock
    /// v1). Broadcast, so this is the one entry here that can be somebody
    /// else's action — the mixer wants the address, the HUD wants to say
    /// somebody is at the door.
    knocks: [(u16, u16, u8, u8, u32); FEED_CAP],
    n_knocks: usize,
    /// Grants earned this frame: address + `sim_core::lock::GRANT_*`.
    auths: [(u16, u16, u8, u8, u8); FEED_CAP],
    n_auths: usize,
    /// Fires and furnaces switched on or off this frame: address + lit.
    /// Broadcast, like `knocks`.
    oven_flips: [(u16, u16, u8, u8, bool); FEED_CAP],
    n_oven_flips: usize,
    /// Arrows loosed this frame (wire v33): shooter id, yaw, pitch, and the
    /// round's speed and drop in mm/tick. Broadcast, like `knocks`.
    ///
    /// Cosmetic only. The tracer spawned from this decides nothing — the
    /// arrow that can kill you is the server's, and its hit arrives on its
    /// own events whether or not anything drew a streak.
    shots: [client_core::core::ShotFact; client_core::core::SHOT_RING],
    n_shots: usize,
    /// Arrow impacts heard this frame: the stop point in the wire's quanta
    /// (3 cm x/z, 1 cm y, y signed) and what it stopped on
    /// (`sim_core::ranged::SURF_*`).
    ///
    /// Broadcast, like `shots` and `knocks` above it and unlike the own-fact
    /// rings — every arrow on the island that stops on something lands here,
    /// not only this player's. Cosmetic only: what reads this leaves a mark,
    /// and a mark decides nothing.
    impacts: [client_core::core::Impact; FEED_CAP],
    n_impacts: usize,
    /// Bodies whose arm started to move this frame, by wire entity id
    /// (broadcast, wire v47). Cosmetic and unvalidated: an id naming no
    /// live body matches nothing when `bodies::stream` walks its set.
    swings: [u32; FEED_CAP],
    n_swings: usize,
    /// Animals that howled for their pack this frame (`EventMsg::Howl`,
    /// wire v76), by tagged roster id. A sound and nothing else.
    howls: [u32; FEED_CAP],
    n_howls: usize,
    /// Ore nodes that crumbled or broke this frame (`ClientCore::pop_crumble`,
    /// wire v106): (cell key, stage), `ORE_STAGES` for a break.
    crumbles: [(u32, u8); FEED_CAP],
    n_crumbles: usize,
    /// Other bodies' hands heard this frame (`EventMsg::Heard`, wire v93):
    /// (body id, `protocol::DEED_*`, item). A sound and nothing else.
    heard: [(u32, u8, u16); FEED_CAP],
    n_heard: usize,
    /// Far gunshots and blasts this frame (`EventMsg::Report`, wire v113):
    /// (`protocol::REPORT_*`, x, y, z) metres. A sound and nothing else.
    reports: [(u8, u16, i16, u16); FEED_CAP],
    n_reports: usize,
    /// Town sentries that locked on to somebody this frame
    /// (`EventMsg::SentryLock`, wire v92): (gun id, target id).
    sentry_locks: [(u32, u32); FEED_CAP],
    n_sentry_locks: usize,
    /// Placements that happened this frame: address + which store (`true` =
    /// deployable). Broadcast-only by construction — the core's ring is fed
    /// by `PiecePlaced`/`DeployPlaced` and never by a sync walk, so a join
    /// or resync restating the whole world hands over nothing here. The
    /// mixer wants the address for the positional place cue.
    placed: [(u16, u16, u8, u8, bool); FEED_CAP],
    n_placed: usize,
    /// Pieces and deployables that came down this frame, with the row and
    /// plate they stood at (`client_core::core::Removed`). Removal events
    /// only — a resync clears the mirror without handing anything over.
    removed: Removals,
    n_removed: usize,
    /// Every `APPLIED*` bit raised since the last drain.
    ///
    /// **Latched facts need this and rings do not.** `struct_hit`,
    /// `charge_placed` and `stock` are single fields on `ClientCore` holding
    /// the LAST one of their kind, so "is it fresh this frame" is not
    /// answerable from the field — only from the bit `on_stream` raised when
    /// it wrote. A reader without this either redraws the last hit forever or
    /// never notices the first. The word was discarded at the socket
    /// (`Session::pump`'s `let _`) until this landed, which is the whole
    /// reason those three had no readers.
    pub applied: u32,
    /// The same for word 1 (`APPLIED2_*`) — see [`Feed::applied`].
    pub applied2: u32,
    /// Facts refused for want of room since the last reset — see the header.
    pub dropped: u32,
    /// The client's smoothed estimate of the server tick
    /// (`client-core/clock.rs` `server_est`), copied here each drain so
    /// render systems can read the world's clock as a `Res<Feed>` instead
    /// of each taking the non-send `Net`. The day/night rig derives the
    /// time of day from it (`sim_core::world::day_frac`); zero until the
    /// first snapshot, which reads as the boot phase — mid-morning — and
    /// is exactly what a loading world should look like.
    pub server_tick_est: f64,
    /// `ClientCore::pending_pieces_gen`, copied each drain for the same
    /// reason: `structures::structures_changed` is a RUN CONDITION, and a
    /// condition that took the non-send `Net` was run on a worker thread and
    /// aborted the client on every join (2026-10-21). Zero with no session,
    /// which is what the structure ring starts at, so no session never
    /// reads as a change.
    pub pending_pieces_gen: u32,
    /// The world's sky/clock record (`client_core` `env`, weather v0),
    /// copied beside the tick for the same reason: every reader of the hour
    /// or the weather takes it as a `Res<Feed>`.
    pub env: sim_core::weather::Env,
}

impl Feed {
    /// `(victim, killer)` pairs, oldest first.
    pub fn deaths(&self) -> &[(u32, u32)] {
        &self.deaths[..self.n_deaths]
    }
    /// `(which verb, reason code, named item)` triples, oldest first. The
    /// code is the verb's own `REFUSE_*` integer — `ui::refusals` owns the
    /// sentences — and the item is `NO_ITEM` for every verb whose sentence
    /// names none (all but `Gather` today).
    pub fn refusals(&self) -> impl Iterator<Item = (Refused, u8, u16)> + '_ {
        (0..self.n_refusals).map(|i| {
            (
                self.refusals[i],
                self.refusal_codes[i],
                self.refusal_items[i],
            )
        })
    }
    /// `(item index, units)` gathered this frame.
    pub fn gathered(&self) -> &[(u16, u16)] {
        &self.gathered[..self.n_gathered]
    }
    /// `(item index, units)` finished crafting this frame.
    pub fn crafted(&self) -> &[(u16, u16)] {
        &self.crafted[..self.n_crafted]
    }

    /// `(item, units dropped)` the pack could not hold this frame, oldest
    /// first.
    pub fn spills(&self) -> &[(u16, u16)] {
        &self.spills[..self.n_spills]
    }

    /// `(offer, times)` traded at a kiosk this frame (wire v85).
    pub fn traded(&self) -> &[(u8, u8)] {
        &self.traded[..self.n_traded]
    }
    /// `(recipe index, coin burned)` learned this frame (research v0).
    pub fn learned(&self) -> &[(u16, u16)] {
        &self.learned[..self.n_learned]
    }
    /// Achievements earned this frame, oldest first: the popup's queue.
    pub fn achievements(&self) -> impl Iterator<Item = &protocol::Achieved> {
        self.achievements[..self.n_achievements].iter().flatten()
    }
    /// `(item index, slot)` eaten or used this frame, oldest first.
    pub fn consumed(&self) -> &[(u16, u16)] {
        &self.consumed[..self.n_consumed]
    }
    /// Knocks heard this frame, oldest first.
    pub fn knocks(&self) -> &[(u16, u16, u8, u8, u32)] {
        &self.knocks[..self.n_knocks]
    }
    /// Grants earned this frame, oldest first.
    /// `(shooter, yaw, pitch, speed mm/tick, drop mm/tick²)` this frame.
    pub fn shots(&self) -> &[client_core::core::ShotFact] {
        &self.shots[..self.n_shots]
    }
    /// Arrow impacts heard this frame, oldest first.
    pub fn impacts(&self) -> &[client_core::core::Impact] {
        &self.impacts[..self.n_impacts]
    }

    /// Bodies that swung this frame, oldest first.
    pub fn swings(&self) -> &[u32] {
        &self.swings[..self.n_swings]
    }

    /// Animals that called their pack this frame, oldest first.
    pub fn howls(&self) -> &[u32] {
        &self.howls[..self.n_howls]
    }

    /// Ore nodes that crumbled (or broke, at `ORE_STAGES`) this frame.
    pub fn crumbles(&self) -> &[(u32, u8)] {
        &self.crumbles[..self.n_crumbles]
    }

    /// Other bodies' deeds heard this frame, oldest first: (body id,
    /// `protocol::DEED_*`, item).
    pub fn heard(&self) -> &[(u32, u8, u16)] {
        &self.heard[..self.n_heard]
    }

    /// Far gunshots and blasts this frame: (`protocol::REPORT_*`, x, y, z).
    pub fn reports(&self) -> &[(u8, u16, i16, u16)] {
        &self.reports[..self.n_reports]
    }

    /// Town sentries that locked on this frame: (gun id, target id).
    pub fn sentry_locks(&self) -> &[(u32, u32)] {
        &self.sentry_locks[..self.n_sentry_locks]
    }

    /// Bodies this player's blows landed on this frame, oldest first.
    /// Never contains `client_core::core::NO_VICTIM` — see the field.
    pub fn hit_victims(&self) -> &[u32] {
        &self.hit_victims[..self.n_hit_victims]
    }
    pub fn auths(&self) -> &[(u16, u16, u8, u8, u8)] {
        &self.auths[..self.n_auths]
    }
    pub fn oven_flips(&self) -> &[(u16, u16, u8, u8, bool)] {
        &self.oven_flips[..self.n_oven_flips]
    }
    /// Placements that happened this frame, oldest first.
    /// The directions blows arrived from this frame, merged, in the order
    /// each direction was first seen.
    ///
    /// Empty on a quiet frame, and that is the whole of the "is anything
    /// there" question — no sentinel, because sector 0 is north.
    pub fn hurt_from(&self) -> &[Hurt] {
        &self.hurt[..self.n_hurt]
    }

    /// Fold one blow into the frame's list, merging with the entry for the
    /// same bearing if there already is one.
    ///
    /// A linear scan over at most `HURT_SECTORS` entries. It is the right
    /// shape at this size and it is also the only shape wall 1's sibling
    /// rules leave attractive: a map keyed by sector would be a
    /// `HashMap`, and the array-indexed-by-sector alternative loses the
    /// arrival order, which is what decides who gets an arc when more
    /// directions turn up than there are arcs to draw.
    ///
    /// A sector the wire cannot produce is dropped rather than clamped —
    /// `HURT_SECTOR_BITS = 4` means the server range-refuses one before it
    /// is ever encoded, so reaching this arm is a decode defect and folding
    /// it into sector 0 would draw a confident north.
    fn note_hurt(&mut self, sector: u8, damage: u16) {
        if sector >= sim_core::combat::HURT_SECTORS {
            return;
        }
        for h in self.hurt[..self.n_hurt].iter_mut() {
            if h.from == sector {
                h.damage = h.damage.saturating_add(damage);
                h.hits = h.hits.saturating_add(1);
                return;
            }
        }
        // Unreachable by construction: one slot per sector, and the loop
        // above catches every repeat. Kept as a refusal rather than an
        // index, because "cannot overflow" is an argument and a `[n]` is a
        // panic when the argument stops being true.
        if self.n_hurt >= self.hurt.len() {
            return;
        }
        self.hurt[self.n_hurt] = Hurt {
            from: sector,
            damage,
            hits: 1,
        };
        self.n_hurt += 1;
    }

    pub fn placed(&self) -> &[(u16, u16, u8, u8, bool)] {
        &self.placed[..self.n_placed]
    }

    pub fn removed(&self) -> &[client_core::core::Removed] {
        &self.removed.0[..self.n_removed]
    }

    /// `(work, what, who)` per work that changed this frame, oldest first.
    pub fn work_events(&self) -> &[(u8, u8, u32)] {
        &self.work_events[..self.n_work_events]
    }

    /// `(kind, index, topic)` per answer that arrived this frame.
    pub fn arc_texts(&self) -> &[(u8, u8, u8)] {
        &self.arc_texts[..self.n_arc_texts]
    }

    /// `(mechanism, who)` per lock solved this frame.
    pub fn mech_solves(&self) -> &[(u8, u32)] {
        &self.mech_solves[..self.n_mech_solves]
    }

    /// `(healer, item)` per heal another player landed on us this frame.
    pub fn healed_by(&self) -> &[(u32, u16)] {
        &self.healed_by[..self.n_healed_by]
    }

    /// `(healed, item)` per heal we landed on another player this frame.
    pub fn heals_given(&self) -> &[(u32, u16)] {
        &self.heals_given[..self.n_heals_given]
    }

    /// `(slot, BEACON_*)` per announced thing that changed this frame.
    pub fn beacon_events(&self) -> &[(u8, u8)] {
        &self.beacon_events[..self.n_beacon_events]
    }

    /// The giver per sleeping bag a teammate gave us this frame.
    pub fn bags_given(&self) -> &[u32] {
        &self.bags_given[..self.n_bags_given]
    }

    fn clear(&mut self) {
        self.damage = 0;
        self.hits = 0;
        self.hit_part = None;
        self.n_hit_victims = 0;
        self.n_hurt = 0;
        self.hurt_damage = 0;
        self.hurts = 0;
        self.hurt_head = false;
        self.n_deaths = 0;
        self.n_refusals = 0;
        self.n_gathered = 0;
        self.n_crafted = 0;
        self.n_spills = 0;
        self.n_learned = 0;
        self.n_achievements = 0;
        self.n_traded = 0;
        self.n_work_events = 0;
        self.n_arc_texts = 0;
        self.n_mech_solves = 0;
        self.n_healed_by = 0;
        self.n_heals_given = 0;
        self.n_bags_given = 0;
        self.n_beacon_events = 0;
        self.n_consumed = 0;
        self.reloaded = 0;
        self.n_knocks = 0;
        self.n_auths = 0;
        self.n_oven_flips = 0;
        self.n_shots = 0;
        self.n_impacts = 0;
        self.n_swings = 0;
        self.n_howls = 0;
        self.n_crumbles = 0;
        self.n_heard = 0;
        self.n_reports = 0;
        self.n_sentry_locks = 0;
        self.n_placed = 0;
        self.n_removed = 0;
        self.wounded = None;
        self.recovered = None;
    }

    fn push_refusal(&mut self, which: Refused, code: u8, item: u16) {
        if self.n_refusals >= FEED_CAP {
            self.dropped = self.dropped.saturating_add(1);
            return;
        }
        self.refusals[self.n_refusals] = which;
        self.refusal_codes[self.n_refusals] = code;
        self.refusal_items[self.n_refusals] = item;
        self.n_refusals += 1;
    }
}

/// Drain the core's own-fact rings into [`Feed`].
///
/// **The only caller of `pop_*` in the client.** Anything that wants one of
/// these facts takes `Res<Feed>`; see the header for why that is a rule and
/// not a style.
///
/// Each ring is drained to EMPTY rather than one entry per frame — they are
/// small, and a backlog drip-fed at frame rate would still be showing the
/// first refusal after the tenth.
pub fn drain(mut net: NonSendMut<Net>, mut feed: ResMut<Feed>) {
    feed.clear();
    // Taken and cleared in one move: the word describes the messages drained
    // since the last frame, so leaving it set would report them again.
    feed.applied = core::mem::take(&mut net.session.applied);
    feed.applied2 = core::mem::take(&mut net.session.applied2);
    let core = &mut net.session.core;
    feed.server_tick_est = core.clock.server_est;
    feed.pending_pieces_gen = core.pending_pieces_gen();
    feed.env = core.env;

    while let Some(h) = core.pop_hit() {
        feed.damage = feed.damage.saturating_add(h.damage);
        feed.hits = feed.hits.saturating_add(1);
        // The best rung of the frame, not the last. `None` merges away.
        feed.hit_part = feed.hit_part.max(h.part);
        // A wall took it, not a person: the sentinel stops here.
        if h.victim == client_core::core::NO_VICTIM {
            continue;
        }
        if feed.n_hit_victims >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_hit_victims;
            feed.hit_victims[n] = h.victim;
            feed.n_hit_victims += 1;
        }
    }
    // The other half of the same blow. No sentinel to filter: a sector is
    // always a real direction, because a wall does not get hurt.
    while let Some((sector, d, head)) = core.pop_hurt() {
        feed.hurt_damage = feed.hurt_damage.saturating_add(d);
        feed.hurts = feed.hurts.saturating_add(1);
        feed.hurt_head |= head;
        feed.note_hurt(sector, d);
    }
    while let Some(victim) = core.pop_death() {
        // `last_death_killer` is set by the pop, so one pop yields a whole
        // feed line — see `ClientCore::pop_death`.
        let killer = core.last_death_killer;
        if feed.n_deaths >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_deaths;
            feed.deaths[n] = (victim, killer);
            feed.n_deaths += 1;
        }
    }
    // The crawl's two facts (wounded v0). Single slots on the core, so
    // there is nothing to cap: `take()` is the whole drain.
    feed.wounded = core.pop_wounded();
    feed.recovered = core.pop_recovered();
    while let Some(a) = core.pop_achievement() {
        if feed.n_achievements >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_achievements;
            feed.achievements[n] = Some(a);
            feed.n_achievements += 1;
        }
    }
    while let Some(t) = core.pop_research_toast() {
        if feed.n_learned < FEED_CAP {
            let n = feed.n_learned;
            feed.learned[n] = t;
            feed.n_learned += 1;
        }
    }
    while let Some((code, door)) = core.pop_swipe_refused() {
        feed.push_refusal(Refused::Swipe, code, door as u16);
    }
    while let Some((refused, code, offer, times)) = core.pop_vend() {
        if refused {
            feed.push_refusal(Refused::Vend, code, offer as u16);
        } else if feed.n_traded < FEED_CAP {
            let n = feed.n_traded;
            feed.traded[n] = (offer, times);
            feed.n_traded += 1;
        }
    }
    while let Some((code, _op, target)) = core.pop_arc_refused() {
        feed.push_refusal(Refused::Arc, code, target as u16);
    }
    while let Some(ev) = core.pop_work_event() {
        if feed.n_work_events >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_work_events;
            feed.work_events[n] = ev;
            feed.n_work_events += 1;
        }
    }
    while let Some(t) = core.pop_arc_text() {
        if feed.n_arc_texts >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_arc_texts;
            feed.arc_texts[n] = t;
            feed.n_arc_texts += 1;
        }
    }
    while let Some(m) = core.pop_mech_solved() {
        if feed.n_mech_solves >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_mech_solves;
            feed.mech_solves[n] = m;
            feed.n_mech_solves += 1;
        }
    }
    while let Some(h) = core.pop_healed_by() {
        if feed.n_healed_by >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_healed_by;
            feed.healed_by[n] = h;
            feed.n_healed_by += 1;
        }
    }
    while let Some(h) = core.pop_heal_given() {
        if feed.n_heals_given >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_heals_given;
            feed.heals_given[n] = h;
            feed.n_heals_given += 1;
        }
    }
    while let Some(by) = core.pop_bag_given() {
        if feed.n_bags_given >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_bags_given;
            feed.bags_given[n] = by;
            feed.n_bags_given += 1;
        }
    }
    while let Some(ev) = core.pop_beacon_event() {
        if feed.n_beacon_events >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_beacon_events;
            feed.beacon_events[n] = ev;
            feed.n_beacon_events += 1;
        }
    }
    while let Some(code) = core.pop_research_refusal() {
        feed.push_refusal(Refused::Research, code, sim_core::gather::NO_ITEM);
    }
    while let Some(code) = core.pop_craft_refusal() {
        feed.push_refusal(Refused::Craft, code, sim_core::gather::NO_ITEM);
    }
    while let Some((item, code)) = core.pop_gather_refusal() {
        feed.push_refusal(Refused::Gather, code, item);
    }
    while let Some((item, code)) = core.pop_reload_refusal() {
        feed.push_refusal(Refused::Reload, code, item);
    }
    while let Some(took) = core.pop_reload_toast() {
        feed.reloaded = took;
    }
    while let Some(code) = core.pop_build_refusal() {
        feed.push_refusal(Refused::Build, code, sim_core::gather::NO_ITEM);
    }
    while let Some(code) = core.pop_deploy_refusal() {
        feed.push_refusal(Refused::Deploy, code, sim_core::gather::NO_ITEM);
    }
    // The consume verbs, rings since 2026-08-15. They were a latched field
    // pair (`last_eat` / `last_eat_refused`) plus `APPLIED_CONSUME`, and two
    // answers in one drain window collapsed — `Consumed` zeroed the reason,
    // `ConsumeRefused` overwrote it — which one frame reaches from the
    // keyboard, because `KeyJ` and `KeyH` are two independent presses that
    // one `World::tick` answers together. `client-core`'s
    // `two_consume_answers_in_one_drain_window_both_surface` holds it.
    //
    // The refusal joins the shared queue rather than a private surface, and
    // that is the point: a refusal in this queue is a refusal to every
    // reader, so `render::audio` plays the refusal cue for a dry shoreline
    // without knowing the verb exists. Zero never arrives — it is not a
    // refusal on this wire and the encoder refuses it; the landed half is
    // its own ring below.
    while let Some(code) = core.pop_consume_refusal() {
        feed.push_refusal(Refused::Consume, code, sim_core::gather::NO_ITEM);
    }
    while let Some(t) = core.pop_consume_toast() {
        if feed.n_consumed >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_consumed;
            feed.consumed[n] = t;
            feed.n_consumed += 1;
        }
    }
    while let Some(k) = core.pop_knock() {
        if feed.n_knocks >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_knocks;
            feed.knocks[n] = k;
            feed.n_knocks += 1;
        }
    }
    while let Some(a) = core.pop_auth() {
        if feed.n_auths >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_auths;
            feed.auths[n] = a;
            feed.n_auths += 1;
        }
    }
    while let Some(f) = core.pop_oven_flip() {
        if feed.n_oven_flips >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_oven_flips;
            feed.oven_flips[n] = f;
            feed.n_oven_flips += 1;
        }
    }
    while let Some(sh) = core.pop_shot() {
        if feed.n_shots >= client_core::core::SHOT_RING {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_shots;
            feed.shots[n] = sh;
            feed.n_shots += 1;
        }
    }
    while let Some(im) = core.pop_impact() {
        if feed.n_impacts >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_impacts;
            feed.impacts[n] = im;
            feed.n_impacts += 1;
        }
    }
    while let Some(sw) = core.pop_swing() {
        if feed.n_swings >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_swings;
            feed.swings[n] = sw;
            feed.n_swings += 1;
        }
    }
    while let Some(h) = core.pop_howl() {
        if feed.n_howls >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_howls;
            feed.howls[n] = h;
            feed.n_howls += 1;
        }
    }
    while let Some(c) = core.pop_crumble() {
        if feed.n_crumbles >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_crumbles;
            feed.crumbles[n] = c;
            feed.n_crumbles += 1;
        }
    }
    while let Some(r) = core.pop_report() {
        if feed.n_reports >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_reports;
            feed.reports[n] = r;
            feed.n_reports += 1;
        }
    }
    while let Some(h) = core.pop_heard() {
        if feed.n_heard >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_heard;
            feed.heard[n] = h;
            feed.n_heard += 1;
        }
    }
    while let Some(l) = core.pop_sentry_lock() {
        if feed.n_sentry_locks >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_sentry_locks;
            feed.sentry_locks[n] = l;
            feed.n_sentry_locks += 1;
        }
    }
    while let Some(p) = core.pop_placed() {
        if feed.n_placed >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_placed;
            feed.placed[n] = p;
            feed.n_placed += 1;
        }
    }
    while let Some(r) = core.pop_removed() {
        if feed.n_removed >= client_core::core::REMOVED_RING {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_removed;
            feed.removed.0[n] = r;
            feed.n_removed += 1;
        }
    }
    while let Some(t) = core.pop_toast() {
        if feed.n_gathered >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_gathered;
            feed.gathered[n] = t;
            feed.n_gathered += 1;
        }
    }
    while let Some(t) = core.pop_craft_toast() {
        if feed.n_crafted >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_crafted;
            feed.crafted[n] = t;
            feed.n_crafted += 1;
        }
    }
    while let Some(spill) = core.pop_spill() {
        if feed.n_spills >= FEED_CAP {
            feed.dropped = feed.dropped.saturating_add(1);
        } else {
            let n = feed.n_spills;
            feed.spills[n] = spill;
            feed.n_spills += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Blows from one bearing are **one** entry, and blows from different
    /// bearings are different entries.
    ///
    /// The half of hurt direction v1 that lives below the HUD. `Toast::hurt`
    /// merges by sector too, one layer up, and the two are not redundant:
    /// this one decides how many times the latch is *called* in a frame, and
    /// a burst that arrived as four separate calls would evict three other
    /// directions off a three-arc ring before the latch's own merge could
    /// help.
    #[test]
    fn one_gun_is_one_direction_and_two_guns_are_two() {
        let mut f = Feed::default();
        assert!(
            f.hurt_from().is_empty(),
            "a quiet frame is an empty list — there is no sentinel sector, \
             because sector 0 is north"
        );
        f.note_hurt(4, 10);
        f.note_hurt(4, 7);
        f.note_hurt(12, 3);
        f.note_hurt(4, 1);
        assert_eq!(
            f.hurt_from(),
            &[
                Hurt {
                    from: 4,
                    damage: 18,
                    hits: 3
                },
                Hurt {
                    from: 12,
                    damage: 3,
                    hits: 1
                },
            ],
            "four blows from two bearings are two entries, in the order the \
             bearings were first seen, with the damage summed per bearing"
        );
    }

    /// Every sector at once still fits, and a frame boundary empties it.
    ///
    /// The cap is structural rather than a policy: one slot per bearing and
    /// the wire cannot carry a bearing outside the set (`HURT_SECTOR_BITS`),
    /// so there is no overflow arm to get wrong (wall 4). This is that
    /// argument, run.
    #[test]
    fn the_whole_compass_fits_and_the_frame_clears_it() {
        let mut f = Feed::default();
        for s in 0..sim_core::combat::HURT_SECTORS {
            f.note_hurt(s, 1);
        }
        assert_eq!(
            f.hurt_from().len(),
            sim_core::combat::HURT_SECTORS as usize,
            "every bearing the wire can carry must have a slot — an entry \
             dropped here is a threat the ring can never learn about"
        );
        // A sector the wire cannot produce is refused, not folded into 0.
        f.note_hurt(sim_core::combat::HURT_SECTORS, 99);
        assert_eq!(
            f.hurt_from().len(),
            sim_core::combat::HURT_SECTORS as usize,
            "an out-of-range sector must not open a slot"
        );
        assert_eq!(
            f.hurt_from()[0],
            Hurt {
                from: 0,
                damage: 1,
                hits: 1
            },
            "and must not be folded into north, which would draw a confident \
             arc at a direction nothing came from"
        );
        f.clear();
        assert!(
            f.hurt_from().is_empty(),
            "the list is one frame's blows and the frame ended"
        );
    }
}
