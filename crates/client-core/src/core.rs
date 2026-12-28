//! The whole client, composed: snapshot view, own-capsule predictor,
//! remote interpolation, and the dilated client clock. Pure — no I/O, no
//! wall clock. The host (a native test or the wasm bridge) feeds incoming
//! datagram bytes, real milliseconds, and the current input state, and
//! reads render state back. The server's integration gate drives this
//! exact struct against `ShardCore`; the browser drives it through
//! `bridge.rs`.

use crate::clock::{self, ClientClock};
use crate::interp::Interp;
use crate::predict::Predictor;
use crate::view::{Applied, ClientView};
use protocol::{
    decode_event, encode_input, ChatText, EventMsg, InputDatagram, ItemCatalog, WireBag, WireError,
    WireGItem, WireLodged, WirePlant,
};
use sim_core::build::{BuildContent, PieceRec, Pieces};
use sim_core::collide::{ColIndex, Part};
use sim_core::craft::CraftContent;
use sim_core::deploy::{box_key, box_slots, BagAnchor, DeployContent, DeployRec, BAG_CAP};
use sim_core::gather::{cell_key, ItemStack, NO_CELL, NO_ITEM};
use sim_core::input::InputFrame;
use sim_core::inventory::{slots_in, CONT_BOX, CONT_SELF, CONT_WEAR};
use sim_core::limits::{
    CRAFT_QUEUE, HEARTH_STOCK_ROWS, HOTBAR_SLOTS, INV_SLOTS, MAX_BACKPACKS, MAX_BOXES, MAX_DEPLOYS,
    MAX_GROUND_ITEMS, MAX_PLANTS, MAX_SLOT_LIVES, MAX_SPENT_ARROWS, WEAR_SLOTS,
};
use sim_core::movement::POS_XZ_Q;
use sim_core::occupy::{Harvested, Occupants, SlotCache};
use sim_core::terrain::{self, Haven, ScatterTable};

/// Gather toasts buffered for the HUD (drop-oldest — a toast is cosmetic).
pub const TOAST_RING: usize = 8;

/// Removals buffered for the renderer ([`Removed`]): one tick's worth at the
/// sim's own cap, because a collapse brings down up to that many pieces at
/// once and every one is a mark to clear and a cloud of dust. At the toast
/// ring's eight, the other 56 of a big collapse left their marks hanging.
pub const REMOVED_RING: usize = sim_core::limits::MAX_REMOVALS_PER_TICK;

/// Craft refusal reasons buffered for the HUD (drop-oldest, cosmetic).
pub const REFUSAL_RING: usize = 4;

/// Placements this client sent and the server has not answered: how many
/// are drawn at once, and how long one is drawn without an answer.
pub const PENDING_PIECES: usize = 8;
const PENDING_PIECE_MS: f64 = 1500.0;

/// Shots heard between two drains, drop-oldest (guns v1): sixteen, so a
/// fire-fight of automatics — an AK is a round every four ticks — does
/// not evict the tracer and the count of a shot nobody drew yet.
pub const SHOT_RING: usize = 16;

/// One shot as the client keeps it: the shooter, where the round went
/// (yaw, pitch and its fine fraction) and the round's speed and drop — or,
/// at a zero speed, how far it flew in decimetres.
pub type ShotFact = (u32, u16, u8, u16, u16, i8);

/// How far a `BagDropped` may land from the dead predicted body and still
/// be tagged as this body's own bag (`ClientCore::own_bag`). Covers the
/// unreconciled prediction lead at death — a sprint's worth of round trip
/// (~5.5 m/s x 300 ms) with room to spare — while staying far under the
/// distance at which two simultaneous deaths stop being "the same spot".
pub const OWN_BAG_NEAR_M: f32 = 4.0;

/// Chat lines buffered for the log (drop-oldest). Deeper than the toast
/// ring because the pump drains it every event, not every frame, and a
/// dropped line is the one loss a player would actually notice.
pub const CHAT_RING: usize = 16;

/// Captions buffered for the log (v138, drop-oldest): a transcript and
/// its translation are two, and a long one is a few.
pub const CAPTION_RING: usize = 16;

/// Arrow impacts buffered for the renderer (drop-oldest, cosmetic).
///
/// **Deeper than `REFUSAL_RING` because this is a broadcast lane, not an
/// own-fact one.** A refusal is one hand pressing one key, so four covers
/// a stutter; an impact arrives from every archer on the island at once,
/// and the tick that ends a volley ends several arrows in it. Eight is a
/// full `TOAST_RING`'s worth of that, which is more than a drain window
/// can plausibly miss.
///
/// It is deliberately **not** sized to `MAX_ARROWS` (128). That is a
/// shard-wide cap on arrows in the air; this is a *view* buffer that the
/// renderer empties every frame, and the thing that actually bounds how
/// many marks exist is the decal pool, one crate over. Two caps for two
/// questions — `render::tracer`'s `TRACERS` makes the same split for the
/// same reason.
pub const IMPACT_RING: usize = 8;

/// One mark-worthy blow as the ring holds it: the point in the wire's
/// quanta, the surface (`sim_core::ranged::SURF_*`) and what struck it
/// (`sim_core::ranged::IMPACT_*`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Impact {
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub surf: u8,
    pub kind: u8,
}

/// Fires this client keeps at once (`EventMsg::Fire`) — the sim's own cap,
/// so a full set here is a full island.
pub const FIRES: usize = sim_core::limits::MAX_FIRES;

/// A fire burning on the ground: the point in the wire's quanta (`Impact`'s)
/// and the low 32 bits of the server tick it goes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fire {
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub until: u32,
}

/// A piece or deployable that came down (decay, a raid, a hammer), with the
/// row and plate it stood at — the mirror no longer holds either once it is
/// gone, and the renderer's dust wants both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Removed {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
    pub deploy: bool,
    pub row: u8,
    pub plate: i8,
    /// Where in its cell a deployable stood (free placement); the centre
    /// for a piece.
    pub pose: sim_core::footprint::Pose,
    /// Where a piece the grid could not name stood (freeform W2): its
    /// building's frame and its footprint — its address only spelled its id.
    pub lattice: Option<(sim_core::frame::Frame, sim_core::sock::Sock)>,
}

/// Buffered swings — one entry is one body's arm starting to move
/// (wire v47).
///
/// **Eight, and eight because `FEED_CAP` is eight.** The render side drains
/// this into a fixed `Feed` buffer of that size every frame, so a deeper
/// ring here could only ever hand the drain a surplus it must then count as
/// dropped — a queue that overflows one layer further in is not a bigger
/// queue, it is a bigger silence. Sized against the shard rather than
/// guessed: `SWING_INTERVAL_TICKS` is 38, so 100 players all swinging as
/// fast as the sim allows produce ~2.6 swings a tick, and a frame that fell
/// behind by three ticks would still fit.
///
/// Drop-**oldest**, `IMPACT_RING`'s policy for `IMPACT_RING`'s reason: if
/// more arrive than a frame can take, the newest are the arcs still worth
/// drawing.
pub const SWING_RING: usize = 8;

/// Ore node crumbles held between two frames: `(cell key, stage)`, where
/// `sim_core::gather::ORE_STAGES` means the slot broke (every live
/// `SlotHarvested` lands here too; the renderer knows which cells are ore).
/// A node crumbles at most every few swings, so sixteen is a crowd mining.
/// Drop-oldest, the swing ring's policy.
pub const CRUMBLE_RING: usize = 16;

/// Pack calls held between two frames (`EventMsg::Howl`). A wolf howls at
/// most once in twenty seconds, so eight is a whole pack's worth with room.
/// Drop-oldest, the swing ring's policy: a howl is a sound, and the newest
/// is the one worth hearing.
pub const HOWL_RING: usize = 8;

/// Sentry and turret lock-ons held between two frames
/// (`EventMsg::SentryLock`): (the gun's roster id, the player it locked on
/// to). Drop-oldest: a lock is a beep and a lamp, and the newest matters.
pub const LOCK_RING: usize = 8;

/// Other bodies' hands heard between two frames (`EventMsg::Heard`, wire
/// v93): (body id, `protocol::DEED_*`, item). Eight for the swing ring's
/// reason — `render::feed` drains into a `FEED_CAP` of eight — and a deed is
/// rarer than a swing: a reload is seconds long. Drop-oldest: a sound, and
/// the newest is the one still worth hearing.
pub const HEARD_RING: usize = 8;

/// Far gunshots and blasts heard between two frames (`EventMsg::Report`,
/// wire v113): (`protocol::REPORT_*`, x, y, z) in metres. Drop-oldest, the
/// heard ring's reason.
pub const REPORT_RING: usize = 8;

/// The victim slot of a hitmarker that names no body.
///
/// The hitmarker ring carries two facts that read identically to a player —
/// *my swing landed for N* — and only one of them happened to a person:
/// `EV_HIT` names a victim, and `EV_STRUCT_HIT` names a wall. Rather than
/// split the ring (the marker and the music bump would then have to be
/// summed from two places), the structure's entry carries this instead of an
/// id. `sim_core::gather::NO_ITEM`'s shape, one field over.
///
/// `u32::MAX` is safe as a sentinel and not merely unlikely: a player id is
/// a roster index below `limits::MAX_PLAYERS` and an animal's is
/// `limits::MOB_ID_TAG | slot` with `slot < MAX_MOBS`, so neither family can
/// reach it.
pub const NO_VICTIM: u32 = u32::MAX;

/// One landed blow of this client's own, as the hitmarker ring holds it.
///
/// A **struct and not a tuple**, which it was until v58 carried a third
/// thing. `(u32, u16, Part)` is exactly the positional payload
/// `CLAUDE.md`'s trap list says a byte-golden cannot see: two of the three
/// are numbers, and a reader that took them in the wrong order would type
/// check, decode and draw. Named fields make that a compile error instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HitFact {
    /// Who took it, or [`NO_VICTIM`] when the thing struck was a wall.
    pub victim: u32,
    /// The rung the ladder priced it at (v58). [`None`] for a structure:
    /// a wall has no head and no legs, and the marker must not claim
    /// otherwise. It is not `Some(Part::Chest)` because that would let a
    /// wall hit in the same frame *raise* a leg hit to the identity rung
    /// when the two are merged, which is a lie about the shot that
    /// mattered.
    pub part: Option<Part>,
    /// The damage dealt, after the ladder scaled it.
    pub damage: u16,
}

/// What one event-lane message changed, as bit flags the bridge hands JS.
pub const APPLIED_INV: u32 = 1 << 0;
pub const APPLIED_SLOTS: u32 = 1 << 1;
pub const APPLIED_RESET: u32 = 1 << 2;
pub const APPLIED_TOAST: u32 = 1 << 3;
pub const APPLIED_CATALOG: u32 = 1 << 4;
/// The own weak-spot mark moved, appeared, or cleared.
pub const APPLIED_MARK: u32 = 1 << 5;
/// The own craft queue changed (jobs and/or the head timer).
pub const APPLIED_CRAFT_Q: u32 = 1 << 6;
/// A craft unit completed (a toast is buffered).
pub const APPLIED_CRAFT_DONE: u32 = 1 << 7;
/// A craft request bounced (a refusal reason is buffered).
pub const APPLIED_CRAFT_REFUSED: u32 = 1 << 8;
/// Recipe rows arrived (the craft menu's data grew).
pub const APPLIED_RECIPES: u32 = 1 << 9;
/// Placed pieces arrived (`piece_changes()` has the records).
pub const APPLIED_PIECES: u32 = 1 << 10;
/// The piece set reset first (join sync / resync) — clear meshes.
pub const APPLIED_PIECE_RESET: u32 = 1 << 11;
/// A place request bounced (a refusal reason is buffered).
pub const APPLIED_BUILD_REFUSED: u32 = 1 << 12;
/// Piece-def rows arrived (the build menu's data grew).
pub const APPLIED_PIECE_DEFS: u32 = 1 << 13;
/// Placed deployables arrived (`deploy_changes()` has the records).
pub const APPLIED_DEPLOYS: u32 = 1 << 14;
/// The deployable set reset first (join sync / resync) — clear meshes.
pub const APPLIED_DEPLOY_RESET: u32 = 1 << 15;
/// A deploy or feed request bounced (a refusal reason is buffered).
pub const APPLIED_DEPLOY_REFUSED: u32 = 1 << 16;
/// Deploy-def rows arrived (the deploy menu's data grew).
pub const APPLIED_DEPLOY_DEFS: u32 = 1 << 17;
/// A hearth stock ack arrived (`stock`/`stock_count` hold the rows).
pub const APPLIED_STOCK: u32 = 1 << 18;
/// Decay removed a piece (`removed_addr()` names the address).
pub const APPLIED_PIECE_REMOVED: u32 = 1 << 19;
/// Decay removed a deployable (`removed_addr()` names the address).
pub const APPLIED_DEPLOY_REMOVED: u32 = 1 << 20;
/// A chat line arrived (`pop_chat` has it).
pub const APPLIED_CHAT: u32 = 1 << 21;
/// Own health changed (`EventMsg::Health`).
pub const APPLIED_HEALTH: u32 = 1 << 22;
/// This client's swing landed (`EventMsg::Hit`).
pub const APPLIED_HIT: u32 = 1 << 23;
/// Someone died (`EventMsg::Death`) — broadcast, not necessarily you.
pub const APPLIED_DEATH: u32 = 1 << 24;
/// The standing-backpack set changed (dropped, synced, or removed). One
/// flag for all three because the client holds the whole set, not a
/// delta: the renderer re-reads `client_bags_ptr` and is done. A bag is
/// one small mesh at a point, so re-reading ≤ `MAX_BACKPACKS` of them is
/// cheaper than the bookkeeping a delta would need.
pub const APPLIED_BAGS: u32 = 1 << 25;
/// A structure's hp at an address changed and it is still standing —
/// `EventMsg::StructHit` taking it down, `EventMsg::PieceRepaired` putting
/// it back. `struct_hit` names the address and where the piece now stands
/// out of its maximum.
///
/// A hit and a repair both set it alone: since wire v77 the hit is the
/// wall's broadcast to the whole island, not the raider's hitmarker (that
/// is `APPLIED_HIT`, off the striker's own `EV_HIT`). A repair latches the
/// piece at its whole hp, so a reader that wants only raid damage checks
/// that `struct_hit`'s hp is short of its maximum.
pub const APPLIED_STRUCT_HIT: u32 = 1 << 26;
/// Own food/water changed (`EventMsg::Vitals`).
pub const APPLIED_VITALS: u32 = 1 << 27;
/// A consume answer arrived (`EventMsg::Consumed` / `ConsumeRefused`) — a
/// ring gained an entry. One flag for both because the response to either
/// is the same: drain `pop_consume_toast` and `pop_consume_refusal`, which
/// say which it was. Rings since 2026-08-15 — as a field plus this bit, two
/// answers in one drain window collapsed, and `KeyJ` + `KeyH` in one frame
/// is answered by one `World::tick`.
pub const APPLIED_CONSUME: u32 = 1 << 28;
/// A drink landed (`EventMsg::Drank`). Its own bit and not `CONSUME`'s: a
/// refused drink already arrives as a `ConsumeRefused`, so sharing the bit
/// would leave the HUD holding two readouts and no way to know which of
/// them this frame's flag was about.
pub const APPLIED_DRANK: u32 = 1 << 29;
/// The death screen opened or closed — `EventMsg::Death` naming *you*, or
/// the `EventMsg::Respawn` that answers it. One flag for both because the
/// response to either is to re-read [`ClientCore::dead`] (`render/death.rs`
/// is the reader), which says which it was; the same shape
/// `APPLIED_CONSUME` takes.
///
/// Not `APPLIED_DEATH`'s bit, and the distinction is the whole point of a
/// separate flag: `Death` is broadcast, so most of them are somebody
/// else's and belong in the kill feed. This one only ever fires for the
/// body this client is driving.
pub const APPLIED_RESPAWN: u32 = 1 << 30;

/// **Bit 31 is not an applied-flag and never becomes one.** It is the
/// bridge's `client_on_stream` error sentinel, which shares the return
/// channel with this word, so a flag placed here reads to JS as a decode
/// failure. `bridge.rs` re-exports it under its own name; the value lives
/// here so one file owns the whole word and
/// `applied_word_is_full_and_bit_31_is_the_error_sentinel` can prove it.
///
/// That is not hypothetical. `APPLIED_MOVE` was written here — bits 0..30
/// were already spent and the comment on it said "the last bit in the
/// word" — and the first `Moved` or `MoveRefused` of a session therefore
/// tripped the client's error branch, which logs and returns *early*, so
/// the inventory diff carried by the same pump iteration went with it.
/// Every wall stayed green: two crates, two constants, one value.
pub const STREAM_ERR: u32 = 1 << 31;

/// The second applied-flag word: word 0's low 31 bits are spent and its
/// high bit belongs to `STREAM_ERR`, so this is the "second word" the
/// note on `APPLIED_MOVE` said the thirty-third flag would need.
///
/// It is **not announced by word 0** — there is no spare bit left there to
/// announce it with. A caller reads it after every `client_on_stream`, the
/// way it already reads `slot_changes()`: valid until the next call, and
/// cleared by any message that sets nothing in it, so a stale verdict can
/// never be read as a fresh one.
///
/// A move landed or was refused (`EventMsg::Moved` / `MoveRefused`). One
/// flag for both: the answer is in `last_move` / `last_move_refused`, which
/// say which it was. (`client_move_readout`, named here until 2026-08-15,
/// was the deleted C-ABI bridge; the real reader is
/// `render/panels/mod.rs::sync_refusals`, which keys freshness on the
/// `move_seq` counter rather than on this flag.)
pub const APPLIED2_MOVE: u32 = 1 << 0;
/// The open container's view changed (`EventMsg::ContSync`) — contents
/// arrived, or the server shut the panel. One flag for both, and for
/// `APPLIED2_MOVE`'s reason: the panel's response to either is to re-read
/// `client_cont_kind()`, which is zero when nothing is open and names the
/// container otherwise.
pub const APPLIED2_CONT: u32 = 1 << 1;

/// The **body's** slots changed (`EventMsg::ContSync` with `CONT_WEAR`).
/// Distinct from `APPLIED2_CONT` because the two views are now distinct:
/// a box arriving must not read as the armor moving, and the wear panel
/// is drawn whether or not a ground container is open.
pub const APPLIED2_WORN: u32 = 1 << 2;

/// A satchel charge was planted somewhere in the world and its fuse is
/// burning — `EventMsg::ChargePlaced`. Re-read `client_charge_key`,
/// `client_charge_info` and `client_charge_fuse`.
///
/// It lands in word 1 rather than word 0 for a reason worth writing down:
/// **word 0 is full.** Bit 30 is `APPLIED_RESPAWN` and bit 31 is not an
/// applied-flag at all — it is `client_on_stream`'s error sentinel sharing
/// the return — so this word is where the next flag was always going to
/// go, and this is the first one to arrive since it was opened.
///
/// Broadcast like the event behind it, so most of these are somebody
/// else's charge on somebody else's wall. That is the point rather than a
/// caveat: the charge you most need drawn is the one you did not plant.
pub const APPLIED2_CHARGE: u32 = 1 << 9;

/// Something about research landed: a blueprint learned, a refusal, or the
/// known-mask restated (research v0). **One flag for all three**, the
/// shape `APPLIED_CONSUME` takes: the reader's response to any of them is
/// the same — re-read `known()` and drain the rings — so three bits would
/// be three ways to spell one redraw.
pub const APPLIED2_RESEARCH: u32 = 1 << 3;

/// Some of a payout did not fit and went to the ground — a `Gather` or
/// `CraftDone` with `dropped > 0`. Drain `pop_spill`.
///
/// Wire v102 carries the amount (`NOW.md` §0sp2): a whole spill is zero
/// added and `dropped` the lot, a PARTIAL spill (some fit, some did not)
/// is both nonzero and raises this beside the toast, and the four
/// give-backs — demolish refund, deployable pick-up, lock removal, craft
/// cancel — arrive as zero-added `Gather`s from `World::announce_spill`.
/// Before v102 only the whole-spill zero reached the client, item only.
///
/// Word 1 because word 0 is full; see `APPLIED2_CHARGE`.
pub const APPLIED2_SPILL: u32 = 1 << 4;

/// This client's own bag list arrived (`EventMsg::Bags`, wire v43) —
/// re-read `own_bags()`. Word 1 for `APPLIED2_CHARGE`'s reason.
///
/// The list is sent at a join, after a resync, whenever one of your bags
/// is placed, taken down or spent by a wake, and on a death — one message
/// before the `Death` that raises the screen reading it. So this bit is
/// not a death signal. A reader that wants "is it fresh" wants this bit; a reader
/// that wants "what do I own" can read the field any time — it is a
/// latched set, not a ring, and it is only ever replaced whole.
pub const APPLIED2_BAGS: u32 = 1 << 5;

/// The loose-stack set changed (`EventMsg::GItemSync`, wire v65) — re-read
/// `ground_items()`. Word 1 for `APPLIED2_CHARGE`'s reason.
///
/// Raised on a reset as well as on an insert, because a reset with no
/// records **is** the message that says the ground is clear: the last
/// stack was taken or despawned, and a client that only watched inserts
/// would keep drawing it.
pub const APPLIED2_GITEMS: u32 = 1 << 6;

/// The arrows standing in bodies changed (`EventMsg::LodgedSync`, wire v94)
/// — re-read `lodged()`. Raised on a reset too, for `APPLIED2_GITEMS`'
/// reason: an empty reset is the message that the last one came out.
pub const APPLIED2_LODGED: u32 = 1 << 11;

/// What `pop_beacon_event` says of an announced slot (`sim_core::beacon`):
/// its plane is on the way, its crate is down (or the coffer has begun to
/// count), the crate is open, it is over, the coffer is about to open.
pub const BEACON_COMING: u8 = 0;
pub const BEACON_LANDED: u8 = 1;
pub const BEACON_OPEN: u8 = 2;
pub const BEACON_GONE: u8 = 3;
pub const BEACON_SOON: u8 = 4;
/// How long before a coffer opens [`BEACON_SOON`] is said.
const SOON_TICKS: u64 = 60 * sim_core::limits::TICK_HZ as u64;

/// The world's sky/clock record changed (`EventMsg::Env`, weather v0) —
/// re-read `env`. A level, not a ring: only the latest record means
/// anything.
pub const APPLIED2_ENV: u32 = 1 << 7;

/// The owner's wet/cold readout changed (`EventMsg::Exposure`, weather
/// v0) — re-read `wet_pct`, `cold_pct`, `cold_hurting`, `comfort_pct`, and
/// the Verdigris' `fel_pct` and `fel_hurting`.
pub const APPLIED2_EXPOSURE: u32 = 1 << 8;

/// A structure hit landed that was THIS player's blow (wire v77): the
/// struck wall is latched in `own_struct_hit` for the HUD's readout.
/// `APPLIED_STRUCT_HIT` still rises for every hit on the island — the
/// mirror re-bands every wall in view — but only this one is the player's.
pub const APPLIED2_OWN_STRUCT_HIT: u32 = 1 << 10;

/// A batch of the skin catalog landed (`EventMsg::Skins`) — a skin the
/// client could not draw a moment ago may be drawable now, so a renderer
/// that tints loose stacks re-reads them (`skins_gen` counts the same
/// landings for readers that poll).
pub const APPLIED2_SKINS: u32 = 1 << 12;
/// An achievement popup was queued (`EventMsg::Achievement`, v118):
/// [`ClientCore::pop_achievement`].
pub const APPLIED2_ACHIEVEMENT: u32 = 1 << 13;
/// The plant set changed (`EventMsg::Plant` / `PlantGone` / `PlantSync`,
/// farming v2) — re-read `plants`. A level, not a ring; raised on a reset
/// too, for `APPLIED2_GITEMS`' reason.
pub const APPLIED2_PLANTS: u32 = 1 << 14;

/// The client's mirror of the loose stacks lying on the ground (ground
/// items v0). `BagSet`'s shape one store over, with one difference that
/// matters: **a stack's identity is its id and its contents ride with
/// it**, so `insert` replaces a record it already holds rather than
/// skipping it. A bag never moves and never changes, so a repeat there is
/// a no-op; a loose stack's `count` is the thing the prompt reads, and a
/// server that re-sends one has re-sent it for a reason.
pub struct GItemSet {
    recs: Box<[WireGItem]>,
    len: usize,
}

impl GItemSet {
    fn new() -> Self {
        Self {
            recs: vec![WireGItem::default(); MAX_GROUND_ITEMS].into_boxed_slice(),
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[WireGItem] {
        &self.recs[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    /// True if the set changed. An id already held is **replaced**, so a
    /// partly-taken stack's new count reaches the prompt.
    fn insert(&mut self, rec: WireGItem) -> bool {
        if let Some(i) = self.recs[..self.len].iter().position(|r| r.id == rec.id) {
            if self.recs[i] == rec {
                return false;
            }
            self.recs[i] = rec;
            return true;
        }
        if self.len == self.recs.len() {
            // Bounded like the server's store, so this is unreachable
            // while both caps agree — and dropped rather than panicking
            // if they ever stop, which is the sync walk's existing
            // bounded-staleness posture (`HarvestedSet`).
            return false;
        }
        self.recs[self.len] = rec;
        self.len += 1;
        true
    }
}

/// The client's mirror of the plants the server has told it about
/// (farming v2): `GItemSet`'s shape — an id is the identity and the record
/// rides with it, so an insert replaces. Bounded like the server's store
/// (`MAX_PLANTS`).
pub struct PlantSet {
    recs: Box<[WirePlant]>,
    len: usize,
}

impl PlantSet {
    fn new() -> Self {
        Self {
            recs: vec![WirePlant::default(); MAX_PLANTS].into_boxed_slice(),
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[WirePlant] {
        &self.recs[..self.len]
    }

    pub fn find(&self, id: u32) -> Option<&WirePlant> {
        self.entries().iter().find(|p| p.id == id)
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    /// True if the set changed. An id already held is replaced.
    fn insert(&mut self, rec: WirePlant) -> bool {
        if let Some(i) = self.entries().iter().position(|r| r.id == rec.id) {
            if self.recs[i] == rec {
                return false;
            }
            self.recs[i] = rec;
            return true;
        }
        if self.len == self.recs.len() {
            return false;
        }
        self.recs[self.len] = rec;
        self.len += 1;
        true
    }

    /// True if `id` was held.
    fn remove(&mut self, id: u32) -> bool {
        let Some(i) = self.entries().iter().position(|r| r.id == id) else {
            return false;
        };
        self.len -= 1;
        self.recs[i] = self.recs[self.len];
        true
    }
}

/// The arrows standing in bodies, as the server last stated them (wire
/// v94): bounded like the server's store (`MAX_SPENT_ARROWS`), rebuilt by
/// every walk rather than diffed — a record has no id, and the walk resends
/// the whole set whenever an arrow goes in or comes out.
pub struct LodgedSet {
    recs: Box<[WireLodged]>,
    len: usize,
}

impl LodgedSet {
    fn new() -> Self {
        Self {
            recs: vec![WireLodged::default(); MAX_SPENT_ARROWS].into_boxed_slice(),
            len: 0,
        }
    }

    pub fn entries(&self) -> &[WireLodged] {
        &self.recs[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    /// Dropped past capacity, `GItemSet::insert`'s posture.
    fn push(&mut self, rec: WireLodged) {
        if self.len < self.recs.len() {
            self.recs[self.len] = rec;
            self.len += 1;
        }
    }
}

/// The client's mirror of the server's harvested-cell set — which scatter
/// slots currently have no node standing. Bounded like the server's store
/// (`MAX_SLOT_LIVES` covers every slot a seed produces); a server-driven
/// insert past capacity is dropped (the node ghosts until its respawn
/// event, the same bounded staleness the sync walk already accepts).
pub struct HarvestedSet {
    /// One bit per scatter cell (`terrain::CELLS_PER_SIDE`²), indexed
    /// `cx * side + cz`. A bitset rather than a list because every harvest
    /// on the shard re-asks this for every fellable prop in the ring, and a
    /// linear `contains` over up to `MAX_SLOT_LIVES` keys was a 2.34 ms
    /// frame spike per harvest.
    cells: Box<[u64]>,
    len: usize,
    /// Regrowing trees (tree growth v0): `(key, grown_at)`, the tick — low
    /// 32 bits — each is full-grown by. Bounded like `cells`.
    grow: Box<[(u32, u32)]>,
    grow_len: usize,
    /// One bit per cell that has an entry in `grow`, so the common answer
    /// (not regrowing) skips the scan.
    growing_bits: Box<[u64]>,
    /// One bit per felled tree whose stump was grubbed out (wire v101):
    /// harvested, and nothing standing. Cleared with the harvested bit.
    grubbed: Box<[u64]>,
    /// A worn ore node's stage (wire v106), two bits a cell over two
    /// bitsets. Cleared when the slot breaks or stands back up.
    stage_lo: Box<[u64]>,
    stage_hi: Box<[u64]>,
    /// The tick growth is measured at: the predictor's, stamped before each
    /// step so a sapling collides here exactly as the server sizes it.
    now: u32,
}

/// Cells per side of the scatter grid, as the bit index wants it.
const SIDE: u32 = sim_core::terrain::CELLS_PER_SIDE as u32;
const WORDS: usize = (SIDE as usize * SIDE as usize).div_ceil(64);

/// A cell key's bit: `(word, mask)`, or `None` off the grid.
fn bit(key: u32) -> Option<(usize, u64)> {
    let (cx, cz) = (key >> 16, key & 0xFFFF);
    if cx >= SIDE || cz >= SIDE {
        return None;
    }
    let i = (cx * SIDE + cz) as usize;
    Some((i / 64, 1u64 << (i % 64)))
}

fn test_bit(bits: &[u64], key: u32) -> bool {
    bit(key).is_some_and(|(w, m)| bits[w] & m != 0)
}

impl HarvestedSet {
    fn new() -> Self {
        Self {
            cells: vec![0; WORDS].into_boxed_slice(),
            len: 0,
            grow: vec![(0, 0); MAX_SLOT_LIVES].into_boxed_slice(),
            grow_len: 0,
            growing_bits: vec![0; WORDS].into_boxed_slice(),
            grubbed: vec![0; WORDS].into_boxed_slice(),
            stage_lo: vec![0; WORDS].into_boxed_slice(),
            stage_hi: vec![0; WORDS].into_boxed_slice(),
            now: 0,
        }
    }

    /// Stamp the tick growth is measured at, and retire trees that have
    /// grown up since — a full tree needs no entry.
    pub fn set_now(&mut self, tick: u32) {
        self.now = tick;
        let mut i = 0;
        while i < self.grow_len {
            if self.grow[i].1.wrapping_sub(tick) as i32 <= 0 {
                if let Some((w, m)) = bit(self.grow[i].0) {
                    self.growing_bits[w] &= !m;
                }
                self.grow_len -= 1;
                self.grow[i] = self.grow[self.grow_len];
            } else {
                i += 1;
            }
        }
    }

    /// The tick a regrowing tree is full-grown by, if this cell holds one.
    pub fn growth(&self, key: u32) -> Option<u32> {
        if !test_bit(&self.growing_bits, key) {
            return None;
        }
        self.grow[..self.grow_len]
            .iter()
            .find(|g| g.0 == key)
            .map(|g| g.1)
    }

    /// How many trees are regrowing.
    pub fn growing(&self) -> usize {
        self.grow_len
    }

    fn set_grow(&mut self, key: u32, grown_at: u32) {
        let Some((w, m)) = bit(key) else {
            return;
        };
        if let Some(g) = self.grow[..self.grow_len].iter_mut().find(|g| g.0 == key) {
            g.1 = grown_at;
        } else if self.grow_len < self.grow.len() {
            self.grow[self.grow_len] = (key, grown_at);
            self.grow_len += 1;
            self.growing_bits[w] |= m;
        }
    }

    fn unset_grow(&mut self, key: u32) {
        if !test_bit(&self.growing_bits, key) {
            return;
        }
        if let Some(i) = self.grow[..self.grow_len].iter().position(|g| g.0 == key) {
            self.grow_len -= 1;
            self.grow[i] = self.grow[self.grow_len];
        }
        if let Some((w, m)) = bit(key) {
            self.growing_bits[w] &= !m;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn contains(&self, key: u32) -> bool {
        test_bit(&self.cells, key)
    }

    /// The stage the ore node at `key` is drawn at: 0 whole, up to
    /// `sim_core::gather::ORE_STAGES - 1`.
    pub fn stage(&self, key: u32) -> u8 {
        test_bit(&self.stage_lo, key) as u8 | (test_bit(&self.stage_hi, key) as u8) << 1
    }

    fn set_stage(&mut self, key: u32, stage: u8) {
        let Some((w, m)) = bit(key) else {
            return;
        };
        self.stage_lo[w] = if stage & 1 != 0 {
            self.stage_lo[w] | m
        } else {
            self.stage_lo[w] & !m
        };
        self.stage_hi[w] = if stage & 2 != 0 {
            self.stage_hi[w] | m
        } else {
            self.stage_hi[w] & !m
        };
    }

    /// The felled tree at `key` has had its stump grubbed out.
    pub fn grubbed(&self, key: u32) -> bool {
        test_bit(&self.grubbed, key)
    }

    fn grub(&mut self, key: u32) {
        if let Some((w, m)) = bit(key) {
            self.grubbed[w] |= m;
        }
    }

    fn insert(&mut self, key: u32) {
        let Some((w, m)) = bit(key) else {
            return;
        };
        if self.cells[w] & m == 0 {
            self.cells[w] |= m;
            self.len += 1;
        }
        self.stage_lo[w] &= !m;
        self.stage_hi[w] &= !m;
    }

    fn remove(&mut self, key: u32) {
        let Some((w, m)) = bit(key) else {
            return;
        };
        if self.cells[w] & m != 0 {
            self.cells[w] &= !m;
            self.len -= 1;
        }
        self.grubbed[w] &= !m;
        self.stage_lo[w] &= !m;
        self.stage_hi[w] &= !m;
    }

    fn clear(&mut self) {
        self.cells.fill(0);
        self.growing_bits.fill(0);
        self.grubbed.fill(0);
        self.stage_lo.fill(0);
        self.stage_hi.fill(0);
        self.len = 0;
        self.grow_len = 0;
    }
}

/// The client's half of `occupy::Harvested`. Same question the server's
/// `SlotLives` answers, off a bare key set: a mirror needs no hit counts and
/// no respawn ticks, only whether the node is standing right now — and, for
/// a regrowing tree, how much of it (`sim_core::gather::grow_pm`, the
/// server's own sizing).
impl Harvested for HarvestedSet {
    fn is_harvested(&self, cx: u16, cz: u16) -> bool {
        self.contains(cell_key(cx, cz))
    }

    fn standing_pm(&self, cx: u16, cz: u16) -> u16 {
        let key = cell_key(cx, cz);
        if self.contains(key) {
            return 0;
        }
        match self.growth(key) {
            Some(g) => sim_core::gather::grow_pm(g as u64, self.now as u64),
            None => 1000,
        }
    }

    /// A tree nobody felled grows with the wild stand (tree ages v0), off
    /// the seed, as the server's `SlotLives::tree_pm` does.
    fn tree_pm(&self, seed: u64, cx: u16, cz: u16) -> u16 {
        let key = cell_key(cx, cz);
        if self.contains(key) {
            return 0;
        }
        match self.growth(key) {
            Some(g) => sim_core::gather::grow_pm(g as u64, self.now as u64),
            None => sim_core::gather::wild_pm(seed, cx, cz, self.now as u64),
        }
    }

    /// A felled tree's stump stands until the wire says it was grubbed.
    fn stump_standing(&self, cx: u16, cz: u16) -> bool {
        let key = cell_key(cx, cz);
        self.contains(key) && !self.grubbed(key)
    }

    /// A worn ore node stands at the height of the stage the wire last said
    /// (`SUB_NODE_STAGE`), the server's own table.
    fn ore_top_pm(&self, cx: u16, cz: u16, o: sim_core::terrain::Occupant) -> u16 {
        if sim_core::gather::node_index(o).is_none_or(|ni| !sim_core::gather::is_ore(ni)) {
            return 1000;
        }
        sim_core::gather::ORE_STAGE_TOP_PM[self.stage(cell_key(cx, cz)) as usize]
    }
}

/// The client's mirror of the placed-piece set: the server's own store
/// (`build::Pieces`), filled through its mirror half (freeform W2) — keyed
/// by piece id, each record in the frame of the building it stands in —
/// so the predictor collides with exactly the rows the sim files, and the
/// ghost asks the sim's own placement rules of it. Bounded like the
/// server's store (`MAX_PIECES`). Insertion is idempotent (a piece can
/// arrive by broadcast AND by the sync walk); an insert past capacity is
/// dropped, the same bounded posture as the harvested set (the server
/// refuses placements there too, so a full client store only desyncs
/// against a server bug, and the next resync walk retries).
///
/// A record's collision shape comes from its baked row, which drips
/// separately (`PieceDefs`): rows not received yet contribute no
/// collision, and the defs-arrival handler refiles the index — bounded
/// staleness the next reconcile absorbs.
pub struct PieceSet {
    store: Box<Pieces>,
}

/// The collision shape of piece row `row`, if that row has dripped in.
/// Undripped rows are `PieceDef::INERT` (shape 0 = a plane!), so gating
/// on `have` is what keeps unknown rows out of the index.
fn shape_of(defs: &BuildContent, have: u16, row: u8) -> Option<u8> {
    if (row as u16) < have.min(defs.piece_count) {
        Some(defs.pieces[row as usize].shape)
    } else {
        None
    }
}

impl PieceSet {
    fn new() -> Self {
        Self {
            store: Box::new(Pieces::new()),
        }
    }

    pub fn len(&self) -> usize {
        self.store.len()
    }

    pub fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    pub fn entries(&self) -> &[PieceRec] {
        self.store.entries()
    }

    /// The mirror as the sim's store: what `build::check_site` and the
    /// support rules read.
    pub fn store(&self) -> &Pieces {
        &self.store
    }

    /// The piece an address names: a grid address, or a spelled id
    /// (`build::spell_id`).
    pub fn find(&self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<&PieceRec> {
        self.store.find(cx, cz, level, loc)
    }

    /// A building's frame, while the mirror holds a piece of it.
    pub fn frame(&self, bld: u16) -> Option<&sim_core::frame::Frame> {
        self.store.frame(bld)
    }

    /// The predictor's collision view (movement::step's `cols`).
    pub fn cols(&self) -> &ColIndex {
        self.store.cols()
    }

    /// Memoize the terrain band of any column the mirror opened since the
    /// last call — the sim's `Pieces::fill_bands`, for the predictor's walks.
    fn fill_bands(&mut self, seed: u64, haven: &Haven) {
        self.store.fill_bands(seed, haven);
    }

    /// Set or clear a closed-door bit in the predictor's index. Doors
    /// live in the deploy mirror, but they seal *pieces*, so the bit
    /// belongs to this index — `ClientCore` is what keeps the two
    /// stores' views of a doorway in step (the sim does the same).
    #[allow(clippy::too_many_arguments)]
    fn set_insert(&mut self, cx: u16, cz: u16, level: u8, loc: u8, arch: u8, shut: bool) {
        self.store.set_insert(cx, cz, level, loc, arch, shut);
    }

    /// `set_door`'s twin for the blocking deployables (deploy collision
    /// v0): the furnace the sim walls off, the predictor walls off, through
    /// the same index rows the sim's own lockstep writes — where it stands,
    /// since free placement, and not just which cell.
    fn add_solid(&mut self, solid: sim_core::collide::SolidPose) {
        self.store.add_solid(solid);
    }

    fn del_solid(&mut self, cx: u16, cz: u16, level: u8, loc: u8) {
        self.store.del_solid(cx, cz, level, loc);
    }

    /// Re-state the piece at an address, if one stands there: its exact hp
    /// (wire v102, what the hammer prices a repair from) and its band
    /// (wire v44).
    ///
    /// **The sync walk is not enough on its own and this is the half that
    /// makes the field live.** A piece record reaches a client on join and
    /// on resync; nothing re-sends it because a wall lost hp. So without
    /// this, a base raided in front of you keeps drawing untouched until
    /// you relog — the band would be correct exactly once, at the moment
    /// you arrived, which is the worst kind of correct.
    ///
    /// `EV_STRUCT_HIT` already carries the address and the hp left, and
    /// `EV_PIECE_REPAIRED` the way back, so both edges are on the wire
    /// already and this costs no byte. (Decay drains hp without a word, so
    /// between records the mirror's hp can stand a little above the
    /// store's — the band always could — which is why the hammer words its
    /// repair quote as a floor, `client::ui::hammer::repair_line`.)
    fn set_hp(&mut self, cx: u16, cz: u16, level: u8, loc: u8, hp: u16, dmg: u8) {
        self.store.mirror_hp(cx, cz, level, loc, hp, dmg);
    }

    /// True if the set changed (a record already held as it is, in the
    /// same frame, is a duplicate, not a change).
    fn insert(
        &mut self,
        rec: PieceRec,
        frame: sim_core::frame::Frame,
        defs: &BuildContent,
        have: u16,
    ) -> bool {
        self.store
            .mirror_put(rec, frame, |row| shape_of(defs, have, row))
    }

    fn clear(&mut self) {
        self.store.clear();
    }

    fn remove(
        &mut self,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        defs: &BuildContent,
        have: u16,
    ) -> bool {
        self.store
            .mirror_take(cx, cz, level, loc, |row| shape_of(defs, have, row))
    }

    /// Refile the collision index from the records — the defs-arrival
    /// path, where rows that were unknown at insert time gain shapes.
    /// Event-lane cadence, never the render loop.
    fn rebuild_cols(&mut self, defs: &BuildContent, have: u16) {
        self.store.mirror_refile(|row| shape_of(defs, have, row));
    }
}

/// The client's mirror of the placed-deployable set — the same bounded,
/// address-keyed posture as `PieceSet` (`MAX_DEPLOYS`).
/// The client's mirror of the standing death backpacks (backpack.rs).
/// Bounded exactly like the server's store; a server-driven insert past
/// capacity is dropped, and the next join sync repairs it — the same
/// bounded staleness every other mirrored set here accepts.
pub struct BagSet {
    recs: Box<[WireBag]>,
    len: usize,
}

impl BagSet {
    fn new() -> Self {
        Self {
            recs: vec![WireBag::default(); MAX_BACKPACKS].into_boxed_slice(),
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[WireBag] {
        &self.recs[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    /// True if the set changed. Identity is the bag id, and a bag never
    /// moves, so a repeat is a no-op rather than an update.
    fn insert(&mut self, rec: WireBag) -> bool {
        if self.recs[..self.len].iter().any(|r| r.id == rec.id) {
            return false;
        }
        if self.len == self.recs.len() {
            return false;
        }
        self.recs[self.len] = rec;
        self.len += 1;
        true
    }

    fn remove(&mut self, id: u32) -> bool {
        if let Some(i) = self.recs[..self.len].iter().position(|r| r.id == id) {
            self.len -= 1;
            self.recs[i] = self.recs[self.len];
            true
        } else {
            false
        }
    }
}

pub struct DeploySet {
    recs: Box<[DeployRec]>,
    len: usize,
}

impl DeploySet {
    fn new() -> Self {
        Self {
            recs: vec![DeployRec::default(); MAX_DEPLOYS].into_boxed_slice(),
            len: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn entries(&self) -> &[DeployRec] {
        &self.recs[..self.len]
    }

    /// `PieceSet::set_hp`'s twin — that one carries the reasoning.
    fn set_hp(&mut self, cx: u16, cz: u16, level: u8, loc: u8, hp: u16, dmg: u8) {
        for r in self.recs[..self.len].iter_mut() {
            if r.cx == cx && r.cz == cz && r.level == level && r.loc == loc {
                r.hp = hp;
                r.dmg = dmg;
                return;
            }
        }
    }

    /// True if the set changed (same contract as `PieceSet::insert`).
    fn insert(&mut self, rec: DeployRec) -> bool {
        for r in self.recs[..self.len].iter_mut() {
            if r.cx == rec.cx && r.cz == rec.cz && r.level == rec.level && r.loc == rec.loc {
                if *r == rec {
                    return false;
                }
                *r = rec;
                return true;
            }
        }
        if self.len == self.recs.len() {
            return false;
        }
        self.recs[self.len] = rec;
        self.len += 1;
        true
    }

    /// The removed record, so the caller can unseal a doorway the gone
    /// door was holding shut.
    fn remove(&mut self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<DeployRec> {
        if let Some(i) = self.recs[..self.len]
            .iter()
            .position(|r| r.cx == cx && r.cz == cz && r.level == level && r.loc == loc)
        {
            let gone = self.recs[i];
            self.len -= 1;
            self.recs[i] = self.recs[self.len];
            Some(gone)
        } else {
            None
        }
    }

    /// Apply a door announcement to the mirrored record; returns the
    /// record as it now stands, or None when this client has never heard
    /// of that address (the deploy walk will bring it, carrying state).
    /// `lock` is None where only the leaf moved (an optimistic toggle and
    /// its rollback never touch the lock); `Some((locked, has_lock, keyed))`
    /// is what the announcement carried, applied together because it is
    /// one fact about one lock (lock v1).
    fn set_open(
        &mut self,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        open: bool,
        lock: Option<(bool, bool, bool)>,
    ) -> Option<DeployRec> {
        let r = self.recs[..self.len]
            .iter_mut()
            .find(|r| r.cx == cx && r.cz == cz && r.level == level && r.loc == loc)?;
        r.open = open;
        if let Some((locked, has_lock, keyed)) = lock {
            r.locked = locked;
            r.has_lock = has_lock;
            r.keyed = has_lock && keyed;
        }
        Some(*r)
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

/// The lit-fire set: addresses only, bounded by the sim's own container
/// cap, insertion-ordered, swap-removed. No allocation and no map — the
/// client is a hot path too (CLAUDE.md's trap list), and the set is
/// walked once per frame by the renderer at a size the sim has already
/// bounded.
pub struct LitOvens {
    /// `(cx, cz, level, loc)` — the oven's whole address, its body slot
    /// included, since free placement can put two fires in one cell.
    addrs: [(u16, u16, u8, u8); MAX_BOXES],
    len: usize,
}

impl LitOvens {
    fn new() -> Self {
        Self {
            addrs: [(0, 0, 0, 0); MAX_BOXES],
            len: 0,
        }
    }

    /// Absolute, never a toggle — the event carries the state and this
    /// stores exactly what it carried, so two announcements crossing can
    /// never leave a client inverted (`EV_OVEN`'s own argument). Says
    /// whether the set moved.
    fn set(&mut self, cx: u16, cz: u16, level: u8, loc: u8, lit: bool) -> bool {
        let at = self.addrs[..self.len]
            .iter()
            .position(|a| *a == (cx, cz, level, loc));
        match (lit, at) {
            (true, None) => {
                if self.len < MAX_BOXES {
                    self.addrs[self.len] = (cx, cz, level, loc);
                    self.len += 1;
                    return true;
                }
                false
            }
            (false, Some(i)) => {
                self.len -= 1;
                self.addrs[i] = self.addrs[self.len];
                true
            }
            _ => false,
        }
    }

    pub fn is_lit(&self, cx: u16, cz: u16, level: u8, loc: u8) -> bool {
        self.addrs[..self.len].contains(&(cx, cz, level, loc))
    }

    pub fn addrs(&self) -> &[(u16, u16, u8, u8)] {
        &self.addrs[..self.len]
    }

    fn clear(&mut self) {
        self.len = 0;
    }
}

impl ClientCore {
    /// Who player `id` is, if the shard has said (`EventMsg::Tag`).
    pub fn tag(&self, id: u32) -> Option<&Tag> {
        self.tags
            .get(protocol::player_id_slot(id))
            .filter(|t| t.id == id && t.id != 0)
    }

    /// Who has wallet `address` on this island, if the shard has said: the
    /// newest tag naming it. A tag outlives its player's connection, so
    /// this says they were here, not that they still are.
    pub fn tag_of_address(&self, address: &protocol::Address) -> Option<&Tag> {
        if address.is_guest() {
            return None;
        }
        self.tags
            .iter()
            .filter(|t| t.id != 0 && t.address == *address)
            .max_by_key(|t| protocol::player_id_gen(t.id))
    }

    /// Every nametag the shard has sent, by player. A tag outlives its
    /// player's connection, as [`Self::tag_of_address`] says.
    pub fn tags(&self) -> impl Iterator<Item = &Tag> + '_ {
        self.tags.iter().filter(|t| t.id != 0)
    }

    /// Whether player `id` declared itself an agent (`EventMsg::Agent`).
    /// Self-declared: a program that never said so reads `false`.
    pub fn is_agent(&self, id: u32) -> bool {
        id != 0 && self.agents.get(protocol::player_id_slot(id)) == Some(&id)
    }

    /// Every player that declared itself an agent, one a slot; a mark may
    /// outlive its player's connection until the slot is taken again.
    pub fn agents(&self) -> impl Iterator<Item = u32> + '_ {
        self.agents.iter().copied().filter(|&id| id != 0)
    }

    /// The player agent `id` serves, a person on its team (`EventMsg::Crew`,
    /// v154): what its nametag names as `crew of`. `None` for nobody, and
    /// for an agent whose commander is away, off its team or an agent (the
    /// shard sends 0 for each), which still obeys only that commander.
    pub fn crew_of(&self, id: u32) -> Option<u32> {
        self.crews
            .get(protocol::player_id_slot(id))
            .filter(|(agent, of)| id != 0 && *agent == id && *of != 0)
            .map(|&(_, of)| of)
    }

    /// This player's team as the shard last said (`EventMsg::Team`, v108):
    /// leader, members with state and a 1 m position, and a waiting invite.
    /// [`protocol::TeamView::NONE`] until it has.
    pub fn team(&self) -> &protocol::TeamView {
        &self.team
    }

    /// Each teammate's map marks as they last sent them (`EventMsg::
    /// TeamPins`, v157): whose, and the set. Only a mate on the team now
    /// with at least one mark; never your own.
    pub fn team_pins(&self) -> impl Iterator<Item = (u32, &protocol::PinSet)> + '_ {
        self.team_pins
            .iter()
            .filter(|(id, pins)| *id != 0 && pins.n > 0 && self.is_teammate(*id))
            .map(|(id, pins)| (*id, pins))
    }

    /// Keep teammate `from`'s set in place of the one before; an empty set
    /// clears their row. The shard relays only a mate's, so one from a
    /// player this team view has not caught up with yet is kept, and the
    /// next view prunes it if they never join (`prune_team_pins`).
    fn apply_team_pins(&mut self, from: u32, pins: protocol::PinSet) {
        if from == 0 || from == self.player_id {
            return;
        }
        let rows = &mut self.team_pins;
        let theirs = rows.iter().position(|(id, _)| *id == from);
        if pins.n == 0 {
            if let Some(at) = theirs {
                rows[at] = (0, protocol::PinSet::NONE);
                self.team_pins_gen = self.team_pins_gen.wrapping_add(1);
            }
            return;
        }
        let at = theirs
            .or_else(|| rows.iter().position(|(id, _)| *id == 0))
            .or_else(|| rows.iter().position(|(id, _)| !self.team.has(*id)));
        if let Some(at) = at {
            rows[at] = (from, pins);
            self.team_pins_gen = self.team_pins_gen.wrapping_add(1);
        }
    }

    /// Forget the marks of anyone no longer on the team, as a new team view
    /// lands: a mate who left, was kicked, or a team you left.
    fn prune_team_pins(&mut self) {
        let mut moved = false;
        for row in self.team_pins.iter_mut() {
            if row.0 != 0 && !self.team.has(row.0) {
                *row = (0, protocol::PinSet::NONE);
                moved = true;
            }
        }
        if moved {
            self.team_pins_gen = self.team_pins_gen.wrapping_add(1);
        }
    }

    /// Auto turret `key` as the shard last told this client
    /// (`EventMsg::Turret`, v146): its list and whether this client may
    /// change it, told on the open and while it stays open. `None` unless it
    /// is the last turret told; like a shop's, it can be stale once shut.
    pub fn turret_view(&self, key: u32) -> Option<&protocol::TurretView> {
        (key != 0 && self.turret.key == key).then_some(&self.turret)
    }

    /// Every wire this client knows (`EventMsg::Wire`, v150).
    pub fn wires(&self) -> &[sim_core::power::WireRec] {
        &self.wires
    }

    /// Vending machine `key`'s offers and stock as the shard last told this
    /// client (`EventMsg::Shop`, v118) — it is told when it opens one
    /// (`encode_action_container(CONT_BOX, key)`) and again while it stays
    /// open whenever the offers, the stock or its edit right change. `None`
    /// for a machine never told. Kept after the panel shuts, so it can be
    /// stale: open the machine again to be told afresh.
    pub fn shop_offers(&self, key: u32) -> Option<&protocol::ShopView> {
        if key == 0 {
            return None;
        }
        self.shops.iter().find(|v| v.key == key)
    }

    /// The answer to this client's last shop press (`EventMsg::ShopResult`),
    /// and a count of answers so far: a press is answered when the count
    /// moves. `code` is 0 when it went through, else a
    /// `sim_core::shop::REFUSE_SH_*`.
    /// The server tick this client estimates it is now, for anything drawn on
    /// the shard's clock (THE GATE's wheel, `casino`).
    pub fn server_tick_est(&self) -> f64 {
        self.clock.server_est
    }

    pub fn shop_last_result(&self) -> (u32, Option<ShopResult>) {
        (self.shop_result_seq, self.shop_result)
    }

    /// Is `id` on this player's team? Never yourself, for this question.
    pub fn is_teammate(&self, id: u32) -> bool {
        id != self.player_id && self.team.has(id)
    }

    /// What player `id` is wearing, as the shard last said (`EventMsg::Worn`):
    /// the item in each wear slot and its skin, [`WornLook::NONE`] for a body
    /// the shard has not described yet.
    pub fn worn_of(&self, id: u32) -> WornLook {
        self.bodies_worn
            .iter()
            .find(|(who, _)| *who == id && id != 0)
            .map_or(WornLook::NONE, |(_, look)| *look)
    }

    /// File `look` as what `id` wears: its own row, else an empty one, else
    /// the next row round (a fixed table — a shard has at most
    /// `MAX_PLAYERS` bodies, so a row that is overwritten is a body gone).
    fn file_worn(&mut self, id: u32, look: WornLook) {
        let at = self
            .bodies_worn
            .iter()
            .position(|(who, _)| *who == id)
            .or_else(|| self.bodies_worn.iter().position(|(who, _)| *who == 0))
            .unwrap_or_else(|| {
                let at = self.worn_next % self.bodies_worn.len();
                self.worn_next = self.worn_next.wrapping_add(1);
                at
            });
        self.bodies_worn[at] = (id, look);
        self.worn_gen = self.worn_gen.wrapping_add(1);
    }

    /// The fires this client has heard are burning.
    pub fn ovens(&self) -> &LitOvens {
        &self.ovens
    }

    /// Is the body standing in a lit fire's warmth (`NOW.md` §0wx item 3)?
    /// The predicted body, the sim-truth reader every verb resolves on —
    /// see [`Self::fire_warms`].
    pub fn near_fire(&self) -> bool {
        let [x, feet, z] = self.predict.position();
        self.fire_warms(x, z, feet)
    }

    /// Does a fire this client has heard is lit warm a body at `(x, z)` with
    /// its feet at `feet`? The sim's own question (`World::near_fire`) on
    /// the client's mirrors: the lit set, the deploy rows that say a
    /// deployable burns (a running recycler is lit and warms nothing) and
    /// the reach the defs drip carries, through the one rule both sides
    /// call (`exposure::fire_reaches`). A fire whose record or row has not
    /// arrived yet, or whose lit bit has not (`EV_OVEN`, sent on a toggle
    /// and after the deploy walk's batch), warms nothing here: the shy
    /// answer.
    pub fn fire_warms(&self, x: f32, z: f32, feet: f32) -> bool {
        let r = self.heat_radius_cm;
        if r == 0 {
            return false;
        }
        let seed = self.predict.seed();
        let cols = self.pieces.cols();
        self.ovens.addrs().iter().any(|&(cx, cz, level, loc)| {
            let Some(rec) = self
                .deploys
                .entries()
                .iter()
                .find(|d| d.cx == cx && d.cz == cz && d.level == level && d.loc == loc)
            else {
                return false;
            };
            burns(&self.deploy_defs, self.deploy_defs_have, rec.row)
                && sim_core::exposure::fire_reaches(
                    seed,
                    &self.haven,
                    cols,
                    r,
                    (cx, cz, level, rec.pose),
                    x,
                    z,
                    feet,
                )
        })
    }

    /// The island's authored sites, solved once in `new`. A join hands this
    /// copy to `render::WorldId` rather than solving `terrain::haven` twice.
    pub fn haven(&self) -> &Haven {
        &self.haven
    }

    /// The island this client stands on, as the seed plus the same four
    /// borrows the predictor hands `movement::step` — including **the very
    /// `SlotCache` the predictor just filled**.
    ///
    /// That sharing is the whole point, and it is `gather::swing`'s argument
    /// one crate over: a swing reads the same nine cells at the same position
    /// on the same tick as the movement step that preceded it, so the lines it
    /// wants are already resolved. `ui::interact::resolve_swing` runs on the
    /// crosshair EVERY FRAME rather than once per swing, so a cold 3×3 scan
    /// there costs ~540 `noise2` at 60 Hz against the server's once per 38
    /// ticks (`NOW.md` §0sp) — the same defect the sim already fixed, on the
    /// hotter side of the wire.
    ///
    /// The seed comes off the predictor rather than from the caller for a
    /// reason the borrow checker cannot state: `SlotCache::slot` **flushes**
    /// when handed a seed it does not hold, so a caller free to pass its own
    /// could empty the predictor's lines every frame and turn the memo into a
    /// slower cold scan. `render::WorldId` keeps a second `seed`/`haven`/
    /// `table` triple derived the same way, and this is the copy that owns the
    /// cache.
    pub fn island(&mut self) -> (u64, Occupants<'_>) {
        (
            self.predict.seed(),
            Occupants {
                doors: self.card_doors,
                table: &self.scatter_table,
                haven: &self.haven,
                harvested: &self.harvested,
                cache: &mut self.slot_cache,
            },
        )
    }

    /// [`Self::island`], plus what else a swing can meet on its way to the
    /// scatter: the collision index the predictor walls with, the
    /// snapshot's bodies and animals, and the standing bags (a carcass is
    /// one, and a butchering hand cuts it). Disjoint field borrows, so the
    /// swing prompt can ask the sim's whole melee cast in one hold
    /// (`ui::interact::swing_island`, §0ray 2).
    #[allow(clippy::type_complexity)]
    pub fn swing_view(
        &mut self,
    ) -> (
        u64,
        Occupants<'_>,
        &ColIndex,
        &[(u32, protocol::EntityState)],
        &[WireBag],
    ) {
        (
            self.predict.seed(),
            Occupants {
                doors: self.card_doors,
                table: &self.scatter_table,
                haven: &self.haven,
                harvested: &self.harvested,
                cache: &mut self.slot_cache,
            },
            self.pieces.cols(),
            &self.view.entities,
            self.bags.entries(),
        )
    }

    /// Lend a path search the ground this client predicts on: the same
    /// seed, haven, occupants and collision index `advance` hands
    /// `movement::step`, so a planned route agrees with the capsule about
    /// what is solid. Pieces and closed doors in the index are walls; rows
    /// that have not dripped in yet are not (the predictor's own gap).
    /// Disjoint field borrows, the split `advance` makes.
    pub fn with_ground<R>(&mut self, f: impl FnOnce(&mut sim_core::nav::Ground<'_, '_>) -> R) -> R {
        let mut occ = Occupants {
            doors: self.card_doors,
            table: &self.scatter_table,
            haven: &self.haven,
            harvested: &self.harvested,
            cache: &mut self.slot_cache,
        };
        let mut gr = sim_core::nav::Ground {
            seed: self.predict.seed(),
            haven: &self.haven,
            cols: self.pieces.cols(),
            occ: &mut occ,
        };
        f(&mut gr)
    }
}

/// True if deploy row `row` is a door **and this client knows it is**.
/// Rows that haven't dripped in yet read as arch 0, so the `have` gate
/// is what keeps an unknown row from sealing a doorway it doesn't own;
/// the defs-arrival handler re-derives once the rows land.
fn is_door(defs: &DeployContent, have: u16, row: u8) -> bool {
    (row as u16) < have.min(defs.def_count)
        && sim_core::deploy::arch_is_door(defs.defs[row as usize].arch)
}

fn is_edge_insert(defs: &DeployContent, have: u16, row: u8) -> bool {
    (row as u16) < have.min(defs.def_count)
        && sim_core::deploy::edge_insert(defs.defs[row as usize].arch)
}

/// `is_door`'s twin for warmth: does this row burn when lit — a fire or a
/// furnace, and not a running recycler or generator (`OvenState::arch_heats`).
fn burns(defs: &DeployContent, have: u16, row: u8) -> bool {
    (row as u16) < have.min(defs.def_count)
        && sim_core::oven::OvenState::arch_heats(defs.defs[row as usize].arch)
}

/// The archetype of a free-placed deploy row (one `deploy::solid_pose`
/// files in the collision index), or `None` — `is_door`'s twin (deploy
/// collision v0). Same `have` gate, same consequence: a row that has not
/// dripped yet blocks nothing, and the defs-arrival handler re-derives.
/// Until then prediction under-blocks and the server corrects — the
/// bounded, self-healing staleness every mirror here accepts.
fn solid_arch(defs: &DeployContent, have: u16, row: u8) -> Option<u8> {
    if (row as u16) >= have.min(defs.def_count) {
        return None;
    }
    let arch = defs.defs[row as usize].arch;
    sim_core::footprint::half_foot(arch).map(|_| arch)
}

/// What `on_datagram` did with the bytes (the bridge's status code).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Ingest {
    Error = 0,
    Applied = 1,
    AppliedDelta = 2,
    Stale = 3,
    NoBaseline = 4,
    /// A snapshot overflow datagram (wire v121), folded into its tick.
    AppliedMore = 5,
}

#[derive(Clone, Copy, Default)]
struct InputState {
    buttons: u8,
    yaw: u16,
    pitch: u8,
    /// `pitch`'s fraction (v126, `InputFrame::pitch_fine`): where a gun aims.
    pitch_fine: i8,
    move_x: i8,
    move_z: i8,
    sel: u8,
}

// The playout rails are spelled once, in `sim_core::limits`, because the
// server clamps the reported delay to the same pair (netcode v2 S5) —
// and NOT re-declared here even as a cast alias, because two declarations
// of one knob is the shape `ci/knob_registry.mjs` refuses however honest
// the second one is (the interp-delay lesson, re-paid). Read at the point
// of use. `INTERP_DELAY_TICKS` (4) stays the starting point, so a fresh
// session feels exactly what shipped before the delay learned to move.
// The server reads the two below by path to bound the playout a datagram
// reports (`server::stats::PLAYOUT_BOUND_DECAY_TICKS`, `JITTER_K_WHOLE`).
/// Delay above the floor per unit of smoothed jitter: two jitters of
/// margin, the classic adaptive-playout sizing (a sample later than the
/// mean by one jitter is ordinary; by two is the tail worth buffering).
pub const PLAYOUT_JITTER_K: f64 = 2.0;
/// How fast the playout delay may move, in ticks per second. A delay
/// change slides every remote body on screen; half a tick per second is
/// 16 ms of slide per second — beneath notice, and fast enough to double
/// the buffer inside a rough patch's first seconds.
pub const PLAYOUT_SLEW_PER_S: f64 = 0.5;
/// Consecutive starved ticks a snapshot must report before the predictor
/// forgets the frames the wire no longer carries (`drop_unsendable`). One
/// or two is a late datagram under jitter, and those frames may still land;
/// a run this long is the link gone. Measured on `server/tests/netem.rs`:
/// trimming on any starve cost the 250 ms / 10 % link 3× the corrections.
const OUTAGE_REPEAT_TICKS: u8 = 3;
/// RFC 3550's jitter gain: a 16-sample memory, ~0.5 s at 30 Hz.
const JITTER_GAIN: f64 = 1.0 / 16.0;

/// What one body wears as the shard last said (`EventMsg::Worn`): the item
/// in each wear slot (`NO_ITEM` for none) and each piece's skin (v102, zero
/// for none). Read with [`ClientCore::worn_of`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WornLook {
    pub items: [u16; sim_core::limits::WEAR_SLOTS],
    pub skins: [u16; sim_core::limits::WEAR_SLOTS],
}

impl WornLook {
    /// Nothing worn: the look of a body the shard has not described.
    pub const NONE: Self = Self {
        items: [NO_ITEM; sim_core::limits::WEAR_SLOTS],
        skins: [0; sim_core::limits::WEAR_SLOTS],
    };
}

/// One player's tag as the shard sent it (`EventMsg::Tag`): the proven
/// address, the name that wallet set on the platform (possibly empty), its
/// picture's revision (0 for none) and the guild tag it wears (v152).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tag {
    pub id: u32,
    pub address: protocol::Address,
    pub name: protocol::Name,
    pub pic: u32,
    pub guild: protocol::Guild,
}

/// Vending machines a client remembers the offers of (`ClientCore::shop_offers`).
pub const SHOP_VIEWS: usize = 8;

/// THE GATE's casino as this client was told it (wire v123,
/// `sim_core::casino`). Every answer bumps [`ClientCore::casino_gen`] and its
/// own counter, so two identical answers read as two.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CasinoView {
    /// The last spin told (`EventMsg::WheelSpin`): its round and the segment
    /// it lands on.
    pub spin: Option<(u32, u8)>,
    /// The spins told before it, newest first — a board of where the wheel
    /// has landed. A spin still turning is in it too; draw only the rounds
    /// that have ended.
    pub history: [Option<(u32, u8)>; 8],
    /// This player's stakes on the wheel this round, by colour: set by each
    /// bet taken, cleared when the wheel pays.
    pub stakes: [u16; sim_core::casino::WHEEL_COLOURS],
    /// The last bet answer: colour, stake and code (0 taken, else a
    /// `sim_core::casino::REFUSE_CA_*`).
    pub bet: Option<(u8, u16, u8)>,
    pub bet_seq: u32,
    /// What the wheel last paid: staked and paid.
    pub paid: Option<(u32, u32)>,
    pub paid_seq: u32,
    /// The last lever answer, and the server tick it arrived at.
    pub slots: Option<SlotsResult>,
    pub slots_at: f64,
    pub slots_seq: u32,
}

/// A slot machine's lever answered (`EventMsg::Slots`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlotsResult {
    pub machine: u8,
    pub mult: u8,
    pub code: u8,
    pub reels: [u8; 3],
    pub pay: u32,
}

/// The answer to a shop press (`EventMsg::ShopResult`, v118): the machine's
/// box key, the op (`sim_core::shop::SHOP_OP_*`) and row as sent, the lots
/// of a buy, and `code`: 0 when it went through, else a
/// `sim_core::shop::REFUSE_SH_*`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShopResult {
    pub key: u32,
    pub op: u8,
    pub row: u8,
    pub times: u8,
    pub code: u8,
}

pub struct ClientCore {
    pub player_id: u32,
    /// **This core watches a body it does not drive** (spectators v0, wire
    /// v73; `NETCODE.md` §2.3). `player_id` is then the WATCHED session's
    /// body, and four things change, all here so the renderer decides none of
    /// them: no input frame is ever built (`set_input` is ignored and
    /// `advance` steps no prediction), so the datagram lane carries acks only;
    /// the watched body is interpolated like a remote rather than predicted;
    /// the eye rides that interpolation ([`Self::eye_position`],
    /// [`Self::spectate_view`]); and the first snapshot seeds `dead` and
    /// `wounded`, which a player learns from events it was present for.
    ///
    /// Private and set only by [`Self::spectator`], so a core cannot change
    /// mode mid-session — the shard's seat is decided at the handshake.
    spectating: bool,
    pub view: ClientView,
    pub predict: Predictor,
    pub interp: Interp,
    pub clock: ClientClock,
    /// Wall milliseconds accumulated by `advance` — the only clock this
    /// crate has, fed to it, never read by it (the purity rule the module
    /// header states). Arrival stamps below are quantized to the frame
    /// that drained the ring, which errs the jitter estimate HIGH at low
    /// frame rates — the direction that buys more buffer, which is the
    /// direction a struggling client wants.
    now_ms: f64,
    /// The previous applied snapshot's arrival, for the estimator: when it
    /// landed (frame-quantized wall ms) and the server tick it carried.
    last_arrival_ms: f64,
    last_arrival_tick: u32,
    have_arrival: bool,
    /// Smoothed delay variation between consecutive applied snapshots, in
    /// ms — RFC 3550's estimator over (wall gap − tick gap).
    pub jitter_ms: f64,
    /// The adaptive playout delay, in ticks, slewed toward its target —
    /// what `render_tick` subtracts where it used to subtract the
    /// constant.
    playout_ticks: f64,
    input: InputState,
    /// Buttons seen down at ANY point since the last input frame was built.
    ///
    /// **The render loop samples input; the sim consumes it on a fixed 30 Hz
    /// tick, and those two rates are not the same number.** `set_input`
    /// overwrites, so without this the only render frame that reached the sim
    /// was whichever one happened to be the last before a tick boundary — and
    /// every press that began and ended between two ticks was silently
    /// dropped. Measured before this existed: a normal ~50 ms click survived
    /// at 100 % on every framerate (which is why nobody noticed), but a press
    /// lasting one render frame survived at 100 % at 30 fps, 50 % at 60, and
    /// essentially by luck above that. The probability of losing a tap is
    /// roughly `1 - press_ms / 33.3`, so **the faster the client renders, the
    /// more likely a fast click is to vanish** — a frame at 400 fps is 2.5 ms
    /// and the tick that would carry it is 33 ms away.
    ///
    /// Sticky OR, consumed by the first tick that runs. That makes a tap
    /// exactly one tick of the button rather than none or two: the level
    /// (`input.buttons`) already carries a genuinely held button, so this only
    /// ever supplies a bit that was released before anyone looked.
    ///
    /// **Not sim state and not on the wire in any new way.** It changes which
    /// byte the client puts in a frame it was already sending, so the server
    /// sims what it receives exactly as before and the predictor uses the same
    /// frame it sends — no `PROTO_VER`, no goldens, no determinism surface.
    ///
    /// Deliberately buttons only. The move axes stay level-sampled: an axis
    /// has no impulse meaning, and synthesizing a whole tick of travel (~18 cm
    /// at run speed) out of a 2.5 ms tap invents motion the player never held.
    /// The view angles need nothing — `Look` integrates mouse delta into a
    /// free-running angle, so every pixel of motion between two ticks is
    /// already inside the value the tick samples.
    sticky_buttons: u8,
    next_seq: u16,
    input_due: bool,
    pub snapshots_applied: u64,
    pub snapshots_delta: u64,
    pub snapshots_stale: u64,
    pub snapshots_no_baseline: u64,
    pub decode_errors: u64,

    // --- event lane (reliable stream, protocol::event) ---
    /// Authoritative own inventory as last announced by the server.
    pub inv: [ItemStack; INV_SLOTS],
    /// The container this client has open as the server last said it —
    /// `CONT_SELF` for none, else the kind and the handle it was opened
    /// with, echoed back by every batch.
    ///
    /// The echo is what makes the panel safe to draw: a batch whose kind
    /// and handle do not match what this client believes is open is
    /// dropped, so contents can never land in a panel the player already
    /// closed or re-aimed. Two opens in flight and an open crossing a
    /// server-sent close both resolve that way rather than by trusting
    /// arrival order.
    pub cont_kind: u8,
    pub cont_handle: u32,
    /// The open container's slots. Sized to the widest container; the ones
    /// past what is open ([`Self::open_width`]) stay empty, which is what the
    /// server's shadow holds too.
    pub cont: [ItemStack; INV_SLOTS],
    /// **What this player is wearing** — a second container view, fed by
    /// its own stream and never by the one above.
    ///
    /// `CONT_WEAR` shared `cont` from armor v1 to 2026-08-28, which meant
    /// opening a box evicted the body: the route from a looted helmet to
    /// a head was take, close, re-open, drag (`NOW.md` §0eq item 4). It is
    /// the one `is_own` kind — no handle, no reach, no lock — so nothing
    /// about it ever needed the exclusivity a ground container's
    /// subscription is for, and the server drips it unconditionally now.
    /// There is therefore no `worn_kind` beside this: the body is always
    /// open, so the only state is the slots.
    ///
    /// Sized to `WEAR_SLOTS` rather than `INV_SLOTS`, which is safe by
    /// the codec and not by the array: `decode_event_cont_sync` refuses a
    /// slot at or past `slots_in(kind)`, so a `CONT_WEAR` batch that
    /// reached here cannot name a slot this array does not have.
    pub worn: [ItemStack; WEAR_SLOTS],
    pub harvested: HarvestedSet,
    /// The three parts the occupant collision query needs beyond the
    /// harvested mirror above (`sim_core::occupy`). They live here rather
    /// than in `Predictor` for the same reason `pieces` does: the predictor
    /// is handed its collision view, it does not own one.
    ///
    /// `haven` is resolved once here because `terrain::haven` is a bounded
    /// argmax over the whole road ring — measured at ~5.4 k height taps — and
    /// `scatter` needs it for every cell. Join-time cost, never a frame's.
    scatter_table: ScatterTable,
    haven: Haven,
    /// This wipe's outbreaks of the Verdigris, from the welcome's salt: what
    /// the map draws. None until whoever holds the welcome sets them
    /// (`render::blight` keeps its own).
    pub outbreaks: sim_core::blight::Plan,
    /// Boxed: 24 kB of fixed capacity against wasm's 1 MB shadow stack.
    slot_cache: Box<SlotCache>,
    pub catalog: ItemCatalog,
    /// Each item's description line (`SUB_ITEM_DESC`), dripped after the
    /// catalog. Boxed, `slot_cache`'s reason: 9 kB.
    pub item_descs: Box<protocol::ItemDescs>,
    /// The wipe's standings as the server last sent them (`SUB_STANDING`),
    /// by board: island, works, hoard, fight, last wipe.
    pub standings: [protocol::StandingBoard; protocol::STANDING_BOARDS as usize],
    /// Moves whenever a board lands (what the STANDINGS page compares).
    pub standings_gen: u32,
    /// This player's way out through THE EXCHANGE (`SUB_BANK`), and a
    /// generation that moves when it lands.
    pub bank: protocol::BankView,
    pub bank_gen: u32,
    /// The skin catalog (skins v0), dripped at join like `catalog`: row `i`
    /// is bit `i` of [`Self::skins_owned`]. Boxed, `slot_cache`'s reason:
    /// ~9 kB of fixed capacity.
    pub skins: Box<protocol::SkinCatalog>,
    /// The skins this player owns, as the sim holds them (`SUB_SKINS_OWNED`).
    /// The craft panel's picker and the store's "owned" marks read it; the
    /// sim is still the verdict on every skinned craft.
    pub skins_owned: sim_core::skin::SkinSet,
    /// Bumped by every skin catalog drip. A reprice rewrites rows in place
    /// and leaves `skins.count` alone, so a screen that redraws on the count
    /// kept showing the old price; this is the number that moves.
    pub skins_gen: u32,
    /// Who each player is (`EventMsg::Tag`, v85), filed by connection slot
    /// (the id's low byte) and answered only for the full id — a reused slot
    /// never speaks for its previous tenant. Read with [`Self::tag`].
    tags: Box<[Tag]>,
    /// Which players declared themselves agents (`EventMsg::Agent`, v107):
    /// the full id by slot, 0 for none, so a reused slot never marks its new
    /// tenant. Read with [`Self::is_agent`].
    agents: Box<[u32]>,
    /// Whom each agent serves (`EventMsg::Crew`, v154): by the agent's slot,
    /// its full id and its commander's, so a reused slot says nothing.
    /// Read with [`Self::crew_of`].
    crews: Box<[(u32, u32)]>,
    /// This player's team (`EventMsg::Team`, v108). Read with [`Self::team`].
    team: protocol::TeamView,
    /// Bumped on every `Team`, so a renderer redraws only when it moved.
    pub team_gen: u32,
    /// Teammates' map marks (`EventMsg::TeamPins`, v157), one row a mate:
    /// their id (0 for an empty row) and their set. Read with
    /// [`Self::team_pins`].
    team_pins: [(u32, protocol::PinSet); protocol::TEAM_MAX],
    /// Bumped whenever a mate's marks arrive or go, so the map redraws them
    /// only then.
    pub team_pins_gen: u32,
    /// The vending machines this client was told about (`EventMsg::Shop`,
    /// v118), newest kept: a machine's slot is reused for it, else an empty
    /// one, else the one told longest ago. Read with [`Self::shop_offers`].
    shops: [protocol::ShopView; SHOP_VIEWS],
    /// When each of `shops` was last told, in `shop_gen` ticks.
    shop_told: [u32; SHOP_VIEWS],
    /// Bumped on every `Shop` and `ShopResult`, so a renderer redraws only
    /// when one moved.
    pub shop_gen: u32,
    /// The last auto turret this client was told about (`EventMsg::Turret`,
    /// v146): told when it opens one and again while it stays open whenever
    /// the list or its edit right change. Read with [`Self::turret_view`].
    turret: protocol::TurretView,
    /// Bumped on every `Turret`, so a renderer redraws only when it moved.
    pub turret_gen: u32,
    /// The wires this client was told about (`EventMsg::Wire`, v150): laid
    /// as told, a part's dropped when they are taken up or the part goes,
    /// and all of them on a deploy reset (the walk tells them again). Read
    /// with [`Self::wires`].
    wires: Vec<sim_core::power::WireRec>,
    /// Bumped whenever `wires` moves, so the renderer redraws only then.
    pub wires_gen: u32,
    /// THE GATE's casino as told (`EventMsg::Wheel*`, `Slots`, v123).
    pub casino: CasinoView,
    /// Bumped on every casino answer and spin, so a panel redraws only when
    /// one moved.
    pub casino_gen: u32,
    /// The answer to this client's last shop press, and how many answers
    /// have arrived (so two identical refusals read as two).
    shop_result: Option<ShopResult>,
    shop_result_seq: u32,
    /// What each body wears (`EventMsg::Worn`, v98), by player id.
    bodies_worn: Box<[(u32, WornLook)]>,
    worn_next: usize,
    /// Bumped on every `Worn`, so a renderer re-dresses only when it moved.
    pub worn_gen: u32,
    /// Bumped whenever a tag or an agent's mark lands, so a view can redraw
    /// names only then.
    pub tags_gen: u32,
    /// Cell changes the last `on_stream` call produced: (key, harvested).
    slot_changes: [(u32, bool); protocol::SLOT_SYNC_BATCH],
    n_slot_changes: usize,
    toasts: [(u16, u16); TOAST_RING],
    toast_head: usize,
    toast_len: usize,
    /// Items the pack could not hold, buffered for the HUD (drop-oldest,
    /// cosmetic — the toast rings' posture exactly).
    ///
    /// One ring for both producers. `EV_GATHER` and `EV_CRAFT_DONE` both
    /// carry `dropped`, and a nonzero one from either means the same
    /// thing to the player — *this did not fit and it is on the ground* —
    /// so the cause does not change the sentence or the action, and a
    /// discriminator nothing reads would be structure invented for its own
    /// sake. If a later pass wants a different cue per cause, the two arms
    /// that fill this are the place to widen it.
    ///
    /// `(item, units dropped)`: the wire's `dropped` (v102), so the HUD can
    /// say how much went to the floor and not only what.
    spills: [(u16, u16); TOAST_RING],
    spill_head: usize,
    spill_len: usize,
    /// The own weak-spot mark (server-announced, per-player): the node's
    /// cell (`NO_CELL` = none), the mark heading over the 256-entry yaw
    /// LUT, and whether the announcing hit landed weak.
    pub mark_cell: u32,
    pub mark8: u8,
    pub mark_weak_hit: bool,
    /// The recipe table as dripped so far (same rows the sim runs).
    pub recipes: CraftContent,
    /// Rows received so far; the table is complete when this reaches
    /// `recipes.recipe_count` (batches arrive in order).
    pub recipes_have: u16,
    /// The research table as dripped so far (tech tree v0) — the tree
    /// panel's data: each node's cost and its `requires` edge, in the
    /// same rows the sim runs.
    pub research: sim_core::research::ResearchContent,
    /// Rows received so far, `recipes_have`'s shape.
    pub research_have: u16,
    /// Authoritative own craft queue as last announced: (recipe,
    /// remaining) live jobs, head first, and the head unit's remaining
    /// ticks at announce time.
    pub jobs: [(u8, u8); CRAFT_QUEUE],
    pub jobs_count: u8,
    pub craft_eta_ticks: u16,
    craft_toasts: [(u16, u16); TOAST_RING],
    craft_toast_head: usize,
    craft_toast_len: usize,
    /// Blueprints this client's player knows, as the server last stated
    /// them (research v0). The **whole mask** every time, never a delta —
    /// `SUB_KNOWN` says why: a dropped success would otherwise grey a
    /// recipe the player paid for with no event left to correct it. 128
    /// bits, stated a 64-bit word at a time (wire v123).
    known: u128,
    /// `(recipe, cost)` per blueprint learned, and the refusal reasons —
    /// both drop-oldest and cosmetic, `craft_toasts`' posture exactly.
    research_toasts: [(u16, u16); TOAST_RING],
    research_toast_head: usize,
    research_toast_len: usize,
    /// Achievement popups not yet drawn (v118), oldest first; a full ring
    /// drops the oldest.
    achievements: [Option<protocol::Achieved>; TOAST_RING],
    achievement_head: usize,
    achievement_len: usize,
    research_refusals: [u8; REFUSAL_RING],
    /// The town's vendor offers (wire v85, `SUB_VEND_OFFERS`), offer order.
    pub vend: sim_core::vend::VendContent,
    /// Each vendor's name, kiosk order, and its length.
    pub vendor_names: [[u8; protocol::VENDOR_NAME_BYTES]; sim_core::limits::MAX_VENDORS],
    pub vendor_name_lens: [u8; sim_core::limits::MAX_VENDORS],
    /// Trade answers not yet read: `(refused, code, offer, times)`.
    vend_results: [(bool, u8, u8, u8); REFUSAL_RING],
    vend_result_head: usize,
    vend_result_len: usize,
    /// The ziggurat's card doors open now (`SUB_CARD_DOORS`): prediction
    /// walks through an open door exactly as the sim does.
    pub card_doors: u32,
    /// The arc (wire v95): every work's row, names and state, and the
    /// unlocks held (`arc.rs`).
    pub arc: crate::arc::ArcView,
    /// `(work, sim_core::works::WORK_EV_*, by)` per work that changed, and
    /// `(code, op, target)` per refused arc verb — drop-oldest, read once
    /// in `render/feed.rs`.
    work_events: crate::arc::Ring<(u8, u8, u32), TOAST_RING>,
    arc_refusals: crate::arc::Ring<(u8, u8, u8), REFUSAL_RING>,
    /// Speakers, stones and locks, the alphabet and the glyphs read (wire
    /// v96, `arc.rs`).
    pub lore: Box<crate::arc::LoreView>,
    /// `(kind, index, topic)` per answer that arrived, and `(mechanism,
    /// by)` per lock solved — read once in `render/feed.rs`.
    arc_texts: crate::arc::Ring<(u8, u8, u8), TOAST_RING>,
    mech_solves: crate::arc::Ring<(u8, u32), TOAST_RING>,
    /// `(healer, item)` per heal another player landed on this body
    /// (`EventMsg::Healed`, v157) — drop-oldest, read once in
    /// `render/feed.rs`.
    healed_by: crate::arc::Ring<(u32, u16), TOAST_RING>,
    /// `(healed, item)` per heal this body landed on another player (the
    /// same `EventMsg::Healed`, told to the healer) — read once in
    /// `render/feed.rs`.
    heals_given: crate::arc::Ring<(u32, u16), TOAST_RING>,
    /// The giver per sleeping bag a teammate gave this player
    /// (`EventMsg::BagGiven`, v157) — read once in `render/feed.rs`.
    bags_given: crate::arc::Ring<u32, TOAST_RING>,
    /// The island's announced things (`EventMsg::Beacon`, v159), a slot per
    /// kind; `beacon_down` is whether each one's crate has touched down on
    /// this client's clock.
    pub beacons: [Option<protocol::WireBeacon>; sim_core::limits::MAX_BEACONS],
    beacon_down: [bool; sim_core::limits::MAX_BEACONS],
    coffer_soon: bool,
    /// While the coffer's slot is empty, the tick it can next be forced
    /// (`sim_core::beacon::coffer_cold`).
    pub coffer_cold: u32,
    /// `(slot, BEACON_*)` as each comes, lands, opens and goes — drop-oldest,
    /// read once in `render/feed.rs`.
    beacon_events: crate::arc::Ring<(u8, u8), TOAST_RING>,
    swipe_refusals: [(u8, u8); REFUSAL_RING],
    swipe_refusal_head: usize,
    swipe_refusal_len: usize,
    research_refusal_head: usize,
    research_refusal_len: usize,
    refusals: [u8; REFUSAL_RING],
    refusal_head: usize,
    refusal_len: usize,
    /// `(held item, reason)` per refused gather swing (wire v42) —
    /// drop-oldest and cosmetic, the craft refusal ring's posture. The
    /// item rides beside the reason because the sentence names it: *a
    /// torch cannot fell a tree*, never "bare hands" (`NOW.md` §0kit 2).
    gather_refusals: [(u16, u8); REFUSAL_RING],
    gather_refusal_head: usize,
    gather_refusal_len: usize,
    /// `(held item, reason)` per refused reload (wire v59) — the gather
    /// refusal ring's shape and posture, drop-oldest and cosmetic.
    reload_refusals: [(u16, u8); REFUSAL_RING],
    reload_refusal_head: usize,
    reload_refusal_len: usize,
    /// Rounds each completed fill took out of the pack (wire v59). Only
    /// `EV_RELOAD` with a nonzero `took` lands here: the same code arrives
    /// on every shot to state the count, and a spend is not a fill, so
    /// ringing it would play the reload cue on every trigger pull.
    reload_toasts: [u16; TOAST_RING],
    reload_toast_head: usize,
    reload_toast_len: usize,
    /// **The magazine as a LEVEL, not an event** — rounds loaded and the
    /// weapon's ceiling, last as the server stated them.
    ///
    /// A field and not a ring, because the HUD asks this question every
    /// frame and the answer is a *state* rather than a thing that
    /// happened: a ring would hand the count to whichever system drained
    /// it first and leave the readout blank on every frame with no event
    /// in it, which is the single-consumer trap in `CLAUDE.md`'s list
    /// arriving by a different road. `mag()` borrows it immutably and
    /// consumes nothing, so any number of readers is fine.
    ///
    /// `(0, 0)` is "no magazine in this hand" and draws nothing — the
    /// ceiling is what says whether there is a readout to draw at all, so
    /// a bow reads the same as an empty hand and neither reads as `0/0`.
    mag: (u16, u16),
    /// The item the magazine above was last stated for.
    ///
    /// **The readout has to expire when the hand changes, and this is how
    /// it does that without a clearing site to miss.** Nothing on the wire
    /// announces a hotbar switch — `sel` is client latch state — so a
    /// `mag` cleared by hand would need a hook at every place the held
    /// stack can change (the selector, an inventory drip, a move, a
    /// death), and a missed one leaves a hatchet reading `5/8`. Comparing
    /// instead means there is nothing to clear: [`ClientCore::mag`] checks
    /// this against what is actually in the hand and answers `(0, 0)` when
    /// they disagree, so a stale level is unreachable rather than
    /// unwritten.
    mag_item: u16,
    /// The hotbar slot `mag` was stated for. Rounds live on each gun's own
    /// stack, so a second gun of the same kind in another slot is not the
    /// one the level describes ([`ClientCore::mag`]).
    mag_slot: u8,
    /// Which arrow the held bow looses, as the sim last said (`Ammo`, wire
    /// v94): the weapon it was said for, and the round.
    bow_ammo: (u16, u16),
    /// The fires heard of (`Fire`, wire v94), oldest first; the burnt-out
    /// ones go when the next is heard.
    fires: [Fire; FIRES],
    fire_len: usize,
    /// Chat lines as received: (speaker id, channel, text).
    chats: [(u32, protocol::Channel, ChatText); CHAT_RING],
    chat_head: usize,
    chat_len: usize,
    captions: [protocol::Caption; CAPTION_RING],
    caption_head: usize,
    caption_len: usize,
    /// Own health, absolute as the server last stated it. `hp_max` 0 means
    /// no `Health` has arrived yet — a shard whose content disarms combat
    /// never sends one, and the HUD must not draw an empty bar for a
    /// player who simply cannot be hurt.
    pub hp: u16,
    pub hp_max: u16,
    /// Own food and water, absolute as the server last stated them.
    /// `max_food` 0 means no `Vitals` has arrived — a shard whose content
    /// has no `[survival]` section never sends one, and the HUD reads that
    /// as "no meters to draw" rather than as "starving".
    pub food: u16,
    pub water: u16,
    pub max_food: u16,
    pub max_water: u16,
    /// Eats that landed, oldest first: (item, the slot it was spent from).
    /// Drop-oldest, cosmetic — the toast rings' posture. Rings since
    /// 2026-08-15: as a field plus one bit (`last_eat` / `last_eat_refused`)
    /// two consume answers in one drain window collapsed — `Consumed` zeroed
    /// the reason and `ConsumeRefused` overwrote it — and one frame reaches
    /// that from the keyboard, because `KeyJ` and `KeyH` are two independent
    /// presses answered by one `World::tick`. Drained by `render/feed.rs`,
    /// worded by `render/hud.rs` off `Feed::consumed`.
    consume_toasts: [(u16, u16); TOAST_RING],
    consume_toast_head: usize,
    consume_toast_len: usize,
    /// Refused consumes (`sim_core::survival::REFUSE_C_*`), eat and drink
    /// both — one wire event answers the two verbs. Drop-oldest, cosmetic,
    /// `refusals`' posture exactly. Drained by `render/feed.rs` onto the
    /// shared refusal queue as `Refused::Consume`.
    consume_refusals: [u8; REFUSAL_RING],
    consume_refusal_head: usize,
    consume_refusal_len: usize,
    /// The last drink: water restored << 16 | hp it cost — the hp is how
    /// the HUD can name what took it. Read by `render/hud.rs::feedback` off
    /// `APPLIED_DRANK` (`client_drank`, named here until 2026-08-15, was
    /// the deleted C-ABI bridge).
    pub last_drink: u32,
    /// The last vessel fact (wire v131, `EventMsg::Vessel`), when the last
    /// `APPLIED_DRANK` was one rather than a mouthful: (poured, salt, fires
    /// put out, planters reached).
    pub last_vessel: Option<(bool, bool, u16, u16)>,
    /// The last move's address, `sim_core::inventory::addr`'s pack
    /// verbatim, and the refusal reason (0 = the move landed). Read
    /// together by `render/panels/mod.rs::sync_refusals` and the panel's
    /// rollback (`client_move_readout`, named here until 2026-08-15, was
    /// the deleted C-ABI bridge).
    ///
    /// The **slot contents are deliberately not applied here.** The server
    /// diffs the whole inventory against its last-acked copy every tick
    /// and pushes the changed slots as `EventMsg::Inv` (`server/core.rs`),
    /// so a move that touched this body's inventory arrives as authoritative
    /// slots on the same lane a beat later — applying it twice would be two
    /// writers on one mirror, which is a divergence rather than a
    /// prediction. What the panel needs from *this* event is the thing the
    /// inventory diff cannot say: whether the drag it drew was accepted,
    /// and if not, which drag to roll back.
    pub last_move: u32,
    /// Bumped on every answered move, accepted or refused: the address
    /// above repeats when the same drag is refused twice, and a panel keyed
    /// on it showed the second refusal as nothing happening.
    pub move_seq: u32,
    pub last_move_refused: u8,
    /// The accepted move's payload: count << 16 | the item that left the
    /// source slot. Zero on a refusal. The item is the panel's reconcile
    /// hook — an id it did not predict means its picture of the container
    /// had drifted, so it redraws rather than trusting the drag it drew.
    pub last_move_count: u32,
    /// Own landed hits, oldest first ([`HitFact`]). The hitmarker ring.
    ///
    /// **The victim was thrown away until 2026-08-18** — the `EV_HIT` arm
    /// read `let _ = victim; // v0 marks the hit, not who took it` — which
    /// meant the client knew a blow had landed and not on whom, and the
    /// renderer could not flinch the body that took it. The field was
    /// already on the wire, so keeping it costs no packet and no
    /// `PROTO_VER` bump.
    ///
    /// [`NO_VICTIM`] for the structure half of this ring, which names an
    /// address rather than a person.
    hits: [HitFact; TOAST_RING],
    hit_head: usize,
    hit_len: usize,
    /// Blows landed on **you**, oldest first: `(bearing sector, damage)`.
    ///
    /// The mirror of [`ClientCore::pop_hit`] and the newer half by three
    /// months (wire v57). Being hurt used to reach this client only as a
    /// fall in `hp` — an absolute number with no author and no direction, so
    /// `render/audio.rs` had to *derive* the fact from a delta and nothing
    /// could tell a hatchet behind you from starvation. The sector is an
    /// absolute world bearing (`sim_core::combat::bearing_sector`); the
    /// renderer subtracts its own yaw, so the mark stays where the attacker
    /// is while you turn to look at them.
    hurts: [(u8, u16, bool); TOAST_RING],
    hurt_head: usize,
    hurt_len: usize,
    /// Deaths as broadcast, oldest first: (victim, killer) — the kill feed.
    deaths: [(u32, u32); TOAST_RING],
    death_head: usize,
    death_len: usize,
    /// Killer of the death `pop_death` returned last, so one pop hands the
    /// caller a whole line (the `removed_key`/`removed_info` pattern).
    pub last_death_killer: u32,
    /// The death screen, own-body only. `dead` is set by the `Death` whose
    /// victim is `player_id` (or by `Dead`, v116, when the body was already
    /// dead at the join) and cleared by the `Respawn` that answers it;
    /// the four beside it are the sentence the screen says (ALPHA.md §1:
    /// "who/what killed you — range and weapon, no map position"), held
    /// rather than ringed because there is only ever one of them and the
    /// screen is up until it is answered.
    ///
    /// `woke_on_bag` is the last respawn's anchor, and it outlives `dead`
    /// on purpose: a player who asked for a bag and got a beach is told so
    /// *after* the screen closes, which is the only moment the fact is
    /// worth anything.
    pub dead: bool,
    pub own_death_killer: u32,
    pub own_death_cause: u8,
    pub own_death_item: u16,
    pub own_death_range_cm: u16,
    /// How long the body that fell had been standing, in seconds (v115) —
    /// the death screen's "alive for". `None` when the server did not time
    /// that life (`EventMsg::Dead` about a corpse restored from disk).
    pub own_death_alive_s: Option<u32>,
    /// Where this body last fell, world XZ: Rust's death marker, which the
    /// death screen pins and the compass and the map keep showing after the
    /// respawn, until the next death moves it. The server's, not this
    /// client's memory (`EventMsg::DeathMark`, v116): stated at every join
    /// and ahead of each death, so a reconnect or a reload keeps it.
    pub death_marker: Option<(f32, f32)>,
    pub woke_on_bag: bool,
    /// **Down, not dead** (wounded v0, wire v63): set by the `Wounded`
    /// naming this body, cleared by `Recovered`, by the `Death` that ends a
    /// failed roll, and by `Respawn`. Read every frame by the render layer
    /// — the camera drops, the overlay counts, the input crawls — and by
    /// the predictor through `Predictor::crawl`, which this keeps in step.
    /// `wound_ticks` and `wound_chance_pm` are the last `Wounded`'s two
    /// numbers, held rather than ringed because there is one crawl at a
    /// time and the overlay reads them for its whole length.
    pub wounded: bool,
    pub wound_ticks: u16,
    pub wound_chance_pm: u16,
    /// Latest server hold, helper and target are connection ids. Zero ticks
    /// cancels it; the completion is followed by the ordinary recovery fact.
    pub assist: (u32, u32, u16),
    /// The world's stored say over the sky and the clock (weather v0), as
    /// the server last stated it. The weather itself is derived — the
    /// schedule is `sim_core::weather::now(seed, tick, &env)` — so this is
    /// the only part that crosses.
    pub env: sim_core::weather::Env,
    /// Own wet and cold, per cent, and whether the cold is hurting — as the
    /// server last stated them (weather v0). Zero until the first reading,
    /// which a shard with exposure disarmed never sends.
    pub wet_pct: u8,
    pub cold_pct: u8,
    pub cold_hurting: bool,
    /// Own comfort, per cent (Rust's; a lit fire gives 50).
    pub comfort_pct: u8,
    /// The heat the owner is in, per cent, and the air they stand in, whole
    /// °C (climate v0) — what the server's exposure step last read.
    pub heat_pct: u8,
    pub air_c: i8,
    /// The Verdigris' meter on the owner, per cent, and whether it is
    /// costing hp (wire v113).
    pub fel_pct: u8,
    pub fel_hurting: bool,
    /// The open wound, hp it still owes (`EventMsg::Exposure`): BLEEDING
    /// while it is above zero.
    pub bleed: u8,
    /// The breath the owner has left, per cent, and whether the water is
    /// costing hp (wire v137, `World::breathe`).
    pub breath_pct: u8,
    pub drowning: bool,
    /// Minutes left on each tea by `sim_core::exposure::BREW_*` (wire
    /// v139, clothing v1).
    pub brew_min: [u8; sim_core::exposure::BREW_KINDS],
    /// Whether any reading has landed (snow v0): until one has, `air_c`'s
    /// 0 is no reading, not 0 °C — and a shard with exposure disarmed never
    /// sends one, so its sky never snows.
    pub air_read: bool,
    /// Until when you are hostile, the low 32 bits of the server tick
    /// (`EventMsg::Hostile`); 0 when you are not. See [`Self::hostile_left`].
    pub hostile_until: u32,
    /// Whose ground you stand on (`EventMsg::Claim`), `(yours, blocked)`.
    /// Where the BODY stands: the ghost's ground can be metres away.
    pub claim: (bool, bool),
    /// THE GATE's respawn point (`EventMsg::GateSpawn`): 0 while locked,
    /// else the low 32 bits of the tick it is next free. See
    /// [`Self::gate_spawn_left`].
    pub gate_spawn_at: u32,
    /// The frame's facts for the two destructive readers below — one slot
    /// each, not a ring, because a body cannot go down twice or get up
    /// twice between two drains, and a second `Wounded` before the first
    /// was read would be the same fact restated.
    wounded_fact: Option<(u16, u16)>,
    recovered_fact: Option<(u16, u16)>,
    /// **The bags this player has placed**, as the server last stated
    /// them, with each one's cooldown state at send time (wire v43).
    ///
    /// Its own field rather than something derived off `deploys`, because
    /// it cannot be derived: `DeployRec::owner` is deliberately not on the
    /// wire, so the deploy mirror knows where every bed on the island is
    /// and not which are this player's. `SUB_BAGS` has the whole argument.
    ///
    /// Read through `own_bags()`. Replaced whole by every message, never
    /// merged, so a bag a raider destroyed cannot survive in it.
    ///
    /// ⚠ **Not `own_bag` below, and the two are a letter apart.** This is
    /// the set of SLEEPING bags you placed — where you may wake. That is
    /// the death BACKPACK that fell where you died — where your stuff is.
    /// The tree calls both of them bags (`ARCH_BAG` is the deployable,
    /// `WireBag` is the corpse's container) and that predates both fields;
    /// the plural is the anchor, the singular is the loot.
    own_bags: [BagAnchor; BAG_CAP],
    own_bags_count: usize,
    /// The server tick estimate the bag list landed at, so each cooling
    /// bag's `wait_s` can be counted down without another message
    /// (`bag_wait_left`).
    own_bags_at: f64,
    /// The bag that stood where THIS body died — `WireBag::id`, zero for
    /// none (the store's own "no bag" sentinel). The wire deliberately
    /// carries no bag owner (`BackpackRec::owner` is sim-side only), so
    /// this is a client-side join, exact in everything the client knows:
    /// a `BagDropped` that lands while `dead`, before any other has since
    /// this death, within [`OWN_BAG_NEAR_M`] of the predicted body — which
    /// while dead IS the death position, since a dead body neither moves
    /// nor predicts. A neighbour dying on the same spot inside the same
    /// window can mis-tag; the cost is one map mark ranked as yours, and
    /// the alternative is a wire field `ALPHA.md` §1 reserves as an
    /// operator call. Cleared by the bag's own `BagRemoved`, NOT by
    /// respawn — walking back to it is the point.
    ///
    /// ⚠ See `own_bags` above for why these two nearly-identical names are
    /// different things.
    pub own_bag: u32,
    /// Armed by the `Death` naming this body, spent by the first
    /// qualifying `BagDropped`: the latch that keeps a stranger's later
    /// bag from re-tagging while the screen is up.
    own_bag_pending: bool,
    /// The placed-piece mirror (address-keyed; the renderer's truth).
    pub pieces: PieceSet,
    /// Piece records the last `on_stream` call added or replaced.
    piece_changes: [PieceRec; protocol::PIECE_SYNC_BATCH],
    n_piece_changes: usize,
    /// The piece-def table as dripped so far (same rows the sim runs).
    pub piece_defs: BuildContent,
    /// Rows received so far (batches arrive in order).
    pub piece_defs_have: u16,
    build_refusals: [u8; REFUSAL_RING],
    build_refusal_head: usize,
    build_refusal_len: usize,
    /// The placed-deployable mirror (address-keyed; the renderer's truth).
    pub deploys: DeploySet,
    /// Standing death backpacks, server truth (no prediction: a bag
    /// appears when a body falls, which the client cannot foresee).
    pub bags: BagSet,
    /// Loose stacks on the ground, as the server last stated them
    /// (ground items v0). Read through `ground_items()`.
    pub gitems: GItemSet,
    /// Every plant the server has told this client of (farming v2), as it
    /// last stated them. Never predicted.
    pub plants: PlantSet,
    /// Arrows standing in bodies, as the server last stated them (wire
    /// v94). Read through `lodged()`.
    pub lodged: LodgedSet,
    /// Deployable records the last `on_stream` call added or replaced.
    deploy_changes: [DeployRec; protocol::DEPLOY_SYNC_BATCH],
    n_deploy_changes: usize,
    /// The deploy-def table as dripped so far (same rows the sim runs).
    pub deploy_defs: DeployContent,
    /// Rows received so far (batches arrive in order).
    pub deploy_defs_have: u16,
    /// How far a lit fire's warmth reaches, cm (`ExposureContent::
    /// heat_radius_cm`, on every deploy-def batch since wire v102). Zero
    /// until the first batch, and on a shard whose fires warm nothing.
    pub heat_radius_cm: u16,
    deploy_refusals: [u8; REFUSAL_RING],
    /// Knocks heard this frame (lock v1): address + who. Broadcast, so
    /// this ring is the *only* one here that can carry somebody else's
    /// action — the mixer wants it positional and the HUD wants to say
    /// somebody is at your door.
    knocks: [(u16, u16, u8, u8, u32); REFUSAL_RING],
    knock_head: usize,
    knock_len: usize,
    /// Shots seen this frame (wire v33): shooter, yaw, pitch, speed and
    /// drop in mm/tick. Broadcast like `knocks`, and for the same reason —
    /// an arrow in the air is somebody else's action that this client has
    /// to draw.
    ///
    /// **Purely cosmetic, and that is load-bearing.** Nothing downstream
    /// of this ring may decide anything: the arrow that matters is the
    /// server's, and its hit arrives on `EV_HIT` whether or not a tracer
    /// was ever drawn. A dropped entry costs one streak of motion.
    shots: [ShotFact; SHOT_RING],
    shot_head: usize,
    shot_len: usize,
    /// Where arrows stopped, in the wire's quanta, with the surface kind
    /// (`sim_core::ranged::SURF_*`). Drop-oldest and purely cosmetic.
    impacts: [Impact; IMPACT_RING],
    impact_head: usize,
    impact_len: usize,
    swings: [u32; SWING_RING],
    swing_head: usize,
    swing_len: usize,
    /// Ore nodes that just crumbled or broke (`CRUMBLE_RING`).
    crumbles: [(u32, u8); CRUMBLE_RING],
    crumble_head: usize,
    crumble_len: usize,
    /// Tagged roster ids of animals that howled for their pack.
    howls: [u32; HOWL_RING],
    howl_head: usize,
    howl_len: usize,
    /// Town sentries that locked on to somebody: (gun id, target id).
    locks: [(u32, u32); LOCK_RING],
    lock_head: usize,
    lock_len: usize,
    /// Other bodies' hands, heard: (body id, deed, item).
    heard: [(u32, u8, u16); HEARD_RING],
    heard_head: usize,
    heard_len: usize,
    /// Far reports (`EventMsg::Report`, v113): (kind, x, y, z) metres.
    reports: [(u8, u16, i16, u16); REPORT_RING],
    report_head: usize,
    report_len: usize,
    /// Grants this client earned (lock v1): address + `lock::GRANT_*`. An
    /// own-fact, and the only thing that tells a client its code landed —
    /// the door itself does not move on a correct code.
    auths: [(u16, u16, u8, u8, u8); REFUSAL_RING],
    auth_head: usize,
    auth_len: usize,
    /// Fires and furnaces that went on or off (`EV_OVEN`): address + lit.
    /// Drop-oldest; a sound, not the state (`LitOvens` holds that).
    oven_flips: [(u16, u16, u8, u8, bool); REFUSAL_RING],
    oven_flip_head: usize,
    oven_flip_len: usize,
    /// Placements that HAPPENED (`PiecePlaced`/`DeployPlaced` broadcasts):
    /// address + which store (`true` = deployable). **Never fed by a sync
    /// walk**, and that asymmetry is the ring's whole reason to exist: the
    /// walk *restates* the world (a join streams every standing piece, a
    /// resync streams them again), while the broadcast is the server saying
    /// one just went down — so the place cue's producer can read this and
    /// stay silent through a join flood with no timer knob deciding when
    /// the flood is over. The same-tick duplicate delivery (a broadcast is
    /// followed by the walk's tail batch carrying the same record) cannot
    /// double-ring, because the mirror insert is idempotent and only a
    /// successful insert rings.
    placed: [(u16, u16, u8, u8, bool); TOAST_RING],
    placed_head: usize,
    placed_len: usize,
    /// Removals that HAPPENED (`PieceRemoved`/`DeployRemoved`), the
    /// placement ring's other half: a sync reset clears the mirror without
    /// ringing here, so a resync throws no dust.
    removed: [Removed; REMOVED_RING],
    removed_head: usize,
    removed_len: usize,
    deploy_refusal_head: usize,
    deploy_refusal_len: usize,
    /// Which ovens this client has heard are lit, by address.
    ///
    /// Its own store rather than a bit on the mirrored `DeployRec`, and
    /// that is the same argument the sim makes one layer down: the deploy
    /// record is what the deploy-sync packet carries, the burn state
    /// deliberately is not on it, and a client that wrote `lit` into the
    /// record would lose every fire the moment a resync walked the store
    /// and overwrote it with the server's own (unlit) copy. Keyed by
    /// address, so a resync leaves it standing and the next toggle still
    /// lands on the right fire.
    ovens: LitOvens,
    /// The address of a door this client toggled optimistically on its
    /// own input and has not heard back about (NETCODE.md §6.1: your own
    /// door plays on input, remote doors on the event). At most one is
    /// outstanding, so a prediction never compounds. The next action
    /// outcome resolves it: the door announcement confirms (absolute
    /// state, so it corrects just as well), any deploy refusal rolls it
    /// back, and an `ev_resync` walk re-derives the lot. A refusal that
    /// belonged to some *other* queued action rolls this door back early
    /// — harmless, because a use that does land announces right behind.
    pending_door: Option<(u16, u16, u8, u8)>,
    /// Pieces this client placed and the server has not confirmed, oldest
    /// first, and the `now_ms` each stops being drawn at. Drawn the frame the
    /// click lands and never collided with: the predictor walks the server's
    /// world, and a piece the server refuses must not have moved anyone. The
    /// broadcast at the same address confirms one, the next build refusal
    /// takes the oldest, and the clock takes the rest.
    pending_pieces: [PieceRec; PENDING_PIECES],
    pending_until: [f64; PENDING_PIECES],
    n_pending_pieces: usize,
    /// Bumped on every change to `pending_pieces`, so the renderer redraws on
    /// a click and an expiry as well as on the wire's news.
    pending_pieces_gen: u32,
    /// The last removal's grid address (valid while the flags say a
    /// removal was applied this message).
    pub removed_addr: (u16, u16, u8, u8),
    /// The last structure hit: (cx, cz, level, loc, hp left, hp max).
    /// `max` is resolved from the def table the client already holds, so
    /// the HUD can draw a fraction without the wire carrying one; a hit on
    /// a row the defs have not arrived for yet reports `max = 0`, and the
    /// caller draws nothing rather than a lie.
    pub struct_hit: (u16, u16, u8, u8, u16, u16),
    /// The last structure hit that was this player's own blow, the same
    /// shape — what the HUD's wall readout draws (`APPLIED2_OWN_STRUCT_HIT`).
    pub own_struct_hit: (u16, u16, u8, u8, u16, u16),
    /// The damage of this player's last hitmarker on a structure (an
    /// `EV_HIT` with no victim), waiting for the island-wide `StructHit`
    /// behind it; the pair is how a client tells its own raid from anyone's.
    own_struct_pending: Option<u16>,
    /// The last charge planted: (cx, cz, level, loc, row, fuse ticks). The
    /// store bit rides in `charge_deploy` beside it rather than inside the
    /// tuple, because a caller drawing a countdown on a wall needs the
    /// address first and the store only to pick which mesh to stick it to.
    pub charge_placed: (u16, u16, u8, u8, u8, u16),
    pub charge_deploy: bool,
    /// The last stock ack: hearth address, rows `(item, units, bill)` —
    /// `bill` being what one upkeep period charges in that material — and
    /// the live row count. No rows: that hearth is not yours any more.
    pub stock_addr: (u16, u16, u8),
    pub stock: [(u16, u32, u32); HEARTH_STOCK_ROWS],
    pub stock_count: u8,
    /// The server tick (estimate, low 32 bits) the last stock ack landed
    /// on — how old the crew HUD vital's reading is ([`Self::stock_age`]).
    /// The shard re-sends one every `CREW_VITAL_TICKS` while you stand in
    /// your own claim (NOW §0up 3), so an old one means you left it.
    pub stock_at: u32,
    /// Whether the last ack named the same hearth as the one before it and
    /// some row held more — a feed landed (yours or a crewmate's). The
    /// periodic push only ever sees stock spent, so this is what tells the
    /// answer to a feed from the drip, without a wire bit for it.
    pub stock_grew: bool,
    /// The `APPLIED2_*` word for the last `on_stream` call, read back by
    /// `applied2()`. Rebuilt from zero on every call for the same reason
    /// `n_slot_changes` is: it describes one message, not a running state,
    /// and a verdict that outlived its message would be read as a fresh one.
    applied2: u32,
    pub events_applied: u64,
    pub event_errors: u64,
}

impl ClientCore {
    /// A core that watches `player_id` and drives nothing — see the
    /// `spectating` field. Everything else is [`Self::new`]'s, so a spectator
    /// decodes, interpolates and keeps its own-facts exactly as the watched
    /// session's own client does.
    pub fn spectator(seed: u64, player_id: u32, server_tick: u32) -> Self {
        let mut c = Self::new(seed, player_id, server_tick);
        c.spectating = true;
        c
    }

    /// Is this core watching rather than playing?
    pub fn spectating(&self) -> bool {
        self.spectating
    }

    pub fn new(seed: u64, player_id: u32, server_tick: u32) -> Self {
        Self::with_haven(seed, player_id, server_tick, terrain::haven(seed))
    }

    /// [`ClientCore::new`] with the seed's haven already solved
    /// (`World::with_haven` has why). `haven` must be `terrain::haven(seed)`.
    pub fn with_haven(seed: u64, player_id: u32, server_tick: u32, haven: terrain::Haven) -> Self {
        Self {
            player_id,
            spectating: false,
            view: ClientView::new(),
            predict: Predictor::new(seed),
            interp: Interp::new(),
            clock: ClientClock::new(server_tick),
            now_ms: 0.0,
            last_arrival_ms: 0.0,
            last_arrival_tick: 0,
            have_arrival: false,
            jitter_ms: 0.0,
            playout_ticks: f64::from(sim_core::limits::INTERP_DELAY_TICKS),
            input: InputState::default(),
            sticky_buttons: 0,
            next_seq: 1,
            input_due: false,
            snapshots_applied: 0,
            snapshots_delta: 0,
            snapshots_stale: 0,
            snapshots_no_baseline: 0,
            decode_errors: 0,
            inv: [ItemStack::default(); INV_SLOTS],
            cont_kind: CONT_SELF,
            cont_handle: 0,
            cont: [ItemStack::default(); INV_SLOTS],
            worn: [ItemStack::default(); WEAR_SLOTS],
            harvested: HarvestedSet::new(),
            scatter_table: ScatterTable::alpha_default(),
            haven,
            outbreaks: sim_core::blight::Plan::default(),
            slot_cache: Box::new(SlotCache::new()),
            catalog: ItemCatalog::EMPTY,
            item_descs: Box::new(protocol::ItemDescs::EMPTY),
            standings: [protocol::StandingBoard::EMPTY; protocol::STANDING_BOARDS as usize],
            standings_gen: 0,
            bank: protocol::BankView {
                work: protocol::BANK_NO_WORK,
                ..protocol::BankView::default()
            },
            bank_gen: 0,
            skins: Box::new(protocol::SkinCatalog::EMPTY),
            skins_owned: sim_core::skin::SkinSet::EMPTY,
            skins_gen: 0,
            tags: vec![Tag::default(); sim_core::limits::MAX_PLAYERS].into_boxed_slice(),
            agents: vec![0; sim_core::limits::MAX_PLAYERS].into_boxed_slice(),
            crews: vec![(0, 0); sim_core::limits::MAX_PLAYERS].into_boxed_slice(),
            team: protocol::TeamView::NONE,
            team_gen: 0,
            team_pins: [(0, protocol::PinSet::NONE); protocol::TEAM_MAX],
            team_pins_gen: 0,
            shops: [protocol::ShopView::default(); SHOP_VIEWS],
            shop_told: [0; SHOP_VIEWS],
            shop_gen: 0,
            turret: protocol::TurretView::default(),
            turret_gen: 0,
            wires: Vec::new(),
            wires_gen: 0,
            shop_result: None,
            shop_result_seq: 0,
            casino: CasinoView::default(),
            casino_gen: 0,
            bodies_worn: vec![(0, WornLook::NONE); 2 * sim_core::limits::MAX_PLAYERS]
                .into_boxed_slice(),
            worn_next: 0,
            worn_gen: 0,
            tags_gen: 0,
            slot_changes: [(0, false); protocol::SLOT_SYNC_BATCH],
            n_slot_changes: 0,
            toasts: [(0, 0); TOAST_RING],
            toast_head: 0,
            toast_len: 0,
            spills: [(0, 0); TOAST_RING],
            spill_head: 0,
            spill_len: 0,
            mark_cell: NO_CELL,
            mark8: 0,
            mark_weak_hit: false,
            recipes: CraftContent::EMPTY,
            recipes_have: 0,
            research: sim_core::research::ResearchContent::EMPTY,
            research_have: 0,
            jobs: [(0, 0); CRAFT_QUEUE],
            jobs_count: 0,
            craft_eta_ticks: 0,
            craft_toasts: [(0, 0); TOAST_RING],
            craft_toast_head: 0,
            craft_toast_len: 0,
            refusals: [0; REFUSAL_RING],
            chats: [(0, protocol::Channel::Local, ChatText::EMPTY); CHAT_RING],
            chat_head: 0,
            chat_len: 0,
            captions: [protocol::Caption {
                from: 0,
                line: 0,
                voice: true,
                more: false,
                channel: protocol::Channel::Local,
                lang: 0,
                text: ChatText::EMPTY,
            }; CAPTION_RING],
            caption_head: 0,
            caption_len: 0,
            hp: 0,
            hp_max: 0,
            food: 0,
            water: 0,
            max_food: 0,
            max_water: 0,
            consume_toasts: [(0, 0); TOAST_RING],
            consume_toast_head: 0,
            consume_toast_len: 0,
            consume_refusals: [0; REFUSAL_RING],
            consume_refusal_head: 0,
            consume_refusal_len: 0,
            last_drink: 0,
            last_vessel: None,
            last_move: 0,
            move_seq: 0,
            last_move_refused: 0,
            last_move_count: 0,
            hits: [HitFact {
                victim: NO_VICTIM,
                part: None,
                damage: 0,
            }; TOAST_RING],
            hit_head: 0,
            hit_len: 0,
            hurts: [(0, 0, false); TOAST_RING],
            hurt_head: 0,
            hurt_len: 0,
            deaths: [(0, 0); TOAST_RING],
            death_head: 0,
            death_len: 0,
            last_death_killer: 0,
            dead: false,
            own_death_killer: 0,
            own_death_cause: 0,
            own_death_item: sim_core::gather::NO_ITEM,
            own_death_range_cm: 0,
            own_death_alive_s: None,
            death_marker: None,
            woke_on_bag: false,
            wounded: false,
            wound_ticks: 0,
            wound_chance_pm: 0,
            assist: (0, 0, 0),
            env: sim_core::weather::Env::default(),
            wet_pct: 0,
            cold_pct: 0,
            cold_hurting: false,
            comfort_pct: 0,
            heat_pct: 0,
            air_c: 0,
            fel_pct: 0,
            fel_hurting: false,
            bleed: 0,
            breath_pct: 100,
            drowning: false,
            brew_min: [0; sim_core::exposure::BREW_KINDS],
            air_read: false,
            hostile_until: 0,
            claim: (false, false),
            gate_spawn_at: 0,
            wounded_fact: None,
            recovered_fact: None,
            own_bags: [BagAnchor::default(); BAG_CAP],
            own_bags_count: 0,
            own_bags_at: 0.0,
            own_bag: 0,
            own_bag_pending: false,
            refusal_head: 0,
            refusal_len: 0,
            pieces: PieceSet::new(),
            piece_changes: [PieceRec::default(); protocol::PIECE_SYNC_BATCH],
            n_piece_changes: 0,
            piece_defs: BuildContent::EMPTY,
            piece_defs_have: 0,
            build_refusals: [0; REFUSAL_RING],
            build_refusal_head: 0,
            build_refusal_len: 0,
            deploys: DeploySet::new(),
            bags: BagSet::new(),
            gitems: GItemSet::new(),
            plants: PlantSet::new(),
            lodged: LodgedSet::new(),
            deploy_changes: [DeployRec::default(); protocol::DEPLOY_SYNC_BATCH],
            n_deploy_changes: 0,
            deploy_defs: DeployContent::EMPTY,
            deploy_defs_have: 0,
            heat_radius_cm: 0,
            deploy_refusals: [0; REFUSAL_RING],
            knocks: [(0, 0, 0, 0, 0); REFUSAL_RING],
            shots: [(0, 0, 0, 0, 0, 0); SHOT_RING],
            shot_head: 0,
            shot_len: 0,
            impacts: [Impact::default(); IMPACT_RING],
            impact_head: 0,
            impact_len: 0,
            swings: [0; SWING_RING],
            swing_head: 0,
            swing_len: 0,
            crumbles: [(0, 0); CRUMBLE_RING],
            crumble_head: 0,
            crumble_len: 0,
            howls: [0; HOWL_RING],
            locks: [(0, 0); LOCK_RING],
            lock_head: 0,
            lock_len: 0,
            heard: [(0, 0, 0); HEARD_RING],
            heard_head: 0,
            heard_len: 0,
            reports: [(0, 0, 0, 0); REPORT_RING],
            report_head: 0,
            report_len: 0,
            howl_head: 0,
            howl_len: 0,
            knock_head: 0,
            knock_len: 0,
            auths: [(0, 0, 0, 0, 0); REFUSAL_RING],
            auth_head: 0,
            auth_len: 0,
            oven_flips: [(0, 0, 0, 0, false); REFUSAL_RING],
            oven_flip_head: 0,
            oven_flip_len: 0,
            placed: [(0, 0, 0, 0, false); TOAST_RING],
            placed_head: 0,
            placed_len: 0,
            removed: [Removed::default(); REMOVED_RING],
            removed_head: 0,
            removed_len: 0,
            deploy_refusal_head: 0,
            deploy_refusal_len: 0,
            ovens: LitOvens::new(),
            pending_door: None,
            pending_pieces: [PieceRec::default(); PENDING_PIECES],
            pending_until: [0.0; PENDING_PIECES],
            n_pending_pieces: 0,
            pending_pieces_gen: 0,
            removed_addr: (0, 0, 0, 0),
            struct_hit: (0, 0, 0, 0, 0, 0),
            own_struct_hit: (0, 0, 0, 0, 0, 0),
            own_struct_pending: None,
            charge_placed: (0, 0, 0, 0, 0, 0),
            charge_deploy: false,
            stock_addr: (0, 0, 0),
            stock: [(0, 0, 0); HEARTH_STOCK_ROWS],
            stock_count: 0,
            stock_at: 0,
            stock_grew: false,
            applied2: 0,
            known: 0,
            research_toasts: [(0, 0); TOAST_RING],
            research_toast_head: 0,
            research_toast_len: 0,
            achievements: [None; TOAST_RING],
            achievement_head: 0,
            achievement_len: 0,
            research_refusals: [0; REFUSAL_RING],
            vend: sim_core::vend::VendContent::EMPTY,
            vendor_names: [[0; protocol::VENDOR_NAME_BYTES]; sim_core::limits::MAX_VENDORS],
            vendor_name_lens: [0; sim_core::limits::MAX_VENDORS],
            vend_results: [(false, 0, 0, 0); REFUSAL_RING],
            vend_result_head: 0,
            vend_result_len: 0,
            card_doors: 0,
            arc: crate::arc::ArcView::default(),
            work_events: Default::default(),
            arc_refusals: Default::default(),
            lore: Box::default(),
            arc_texts: Default::default(),
            mech_solves: Default::default(),
            healed_by: Default::default(),
            heals_given: Default::default(),
            bags_given: Default::default(),
            beacons: [None; sim_core::limits::MAX_BEACONS],
            beacon_down: [false; sim_core::limits::MAX_BEACONS],
            coffer_soon: false,
            coffer_cold: 0,
            beacon_events: Default::default(),
            swipe_refusals: [(0, 0); REFUSAL_RING],
            swipe_refusal_head: 0,
            swipe_refusal_len: 0,
            gather_refusals: [(0, 0); REFUSAL_RING],
            reload_refusals: [(0, 0); REFUSAL_RING],
            reload_refusal_head: 0,
            reload_refusal_len: 0,
            reload_toasts: [0; TOAST_RING],
            reload_toast_head: 0,
            reload_toast_len: 0,
            mag: (0, 0),
            mag_item: NO_ITEM,
            mag_slot: 0,
            bow_ammo: (NO_ITEM, NO_ITEM),
            fires: [Fire::default(); FIRES],
            fire_len: 0,
            gather_refusal_head: 0,
            gather_refusal_len: 0,
            research_refusal_head: 0,
            research_refusal_len: 0,
            events_applied: 0,
            event_errors: 0,
        }
    }

    /// The bags this player has placed, as the server last stated them.
    ///
    /// Empty is a real answer and the one the death screen changes shape
    /// for: no bag placed, no bag to offer, and the only way back is a
    /// beach. It is also the state before the first `Bags` message of a
    /// session, which is the same picture for the same reason — a client
    /// that has not been told it owns a bag must not claim one.
    pub fn own_bags(&self) -> &[BagAnchor] {
        &self.own_bags[..self.own_bags_count]
    }

    /// The loose stacks the server last said are lying on the ground
    /// (ground items v0). What the renderer draws a mesh for and what
    /// `ui::interact` resolves the take prompt against.
    ///
    /// Server truth, never predicted: a stack is an object anybody can
    /// take, so a client that drew its own guess would offer a prompt for
    /// something that is already in somebody else's pack — the container
    /// divergence one store over, in a shape a player walks up to.
    pub fn ground_items(&self) -> &[WireGItem] {
        self.gitems.entries()
    }

    /// The thrown grenades lying with their fuses burning
    /// (`GroundItemRec::lit`), which are nobody's to pick up.
    pub fn lit_grenades(&self) -> impl Iterator<Item = &WireGItem> {
        self.ground_items()
            .iter()
            .filter(|g| self.catalog.row(g.item as usize).live(g.cond))
    }

    /// The arrows standing in bodies — which body, and where in it and which
    /// way in its own frame (wire v94).
    pub fn lodged(&self) -> &[WireLodged] {
        self.lodged.entries()
    }

    /// Whether any own bag's cooldown had lapsed as of the last `Bags`
    /// message. Advisory: the bit ages (see `APPLIED2_BAGS`), and the sim
    /// is the authority either way.
    pub fn any_bag_ready(&self) -> bool {
        self.own_bags().iter().any(|b| b.ready)
    }

    /// Whole seconds until own bag `i` is ready, counted down on this
    /// client's clock from the `Bags` message that stated it (v115): 0 when
    /// it is. The death screen's timer on a cooling bag, and advisory like
    /// `ready` — the sim decides at the wake.
    pub fn bag_wait_left(&self, i: usize) -> u32 {
        let Some(b) = self.own_bags().get(i) else {
            return 0;
        };
        if b.ready {
            return 0;
        }
        let ticks = (self.clock.server_est - self.own_bags_at).max(0.0);
        let since = (ticks / sim_core::limits::TICK_HZ as f64) as u32;
        (b.wait_s as u32).saturating_sub(since)
    }

    /// The `APPLIED2_*` flags the last `on_stream` call set — word 1 of
    /// the applied word, which word 0 has no spare bit to announce. Valid
    /// until the next `on_stream`, like `slot_changes()`.
    pub fn applied2(&self) -> u32 {
        self.applied2
    }

    /// One event-lane message off the reliable stream. Returns the
    /// `APPLIED_*` flags saying what changed; cell-level detail for the
    /// renderer is in `slot_changes()` until the next call.
    pub fn on_stream(&mut self, bytes: &[u8]) -> Result<u32, WireError> {
        self.n_slot_changes = 0;
        self.n_piece_changes = 0;
        self.n_deploy_changes = 0;
        self.applied2 = 0;
        let msg = match decode_event(bytes) {
            Ok(m) => m,
            Err(e) => {
                self.event_errors += 1;
                return Err(e);
            }
        };
        self.events_applied += 1;
        let mut flags = 0u32;
        match msg {
            EventMsg::Gather {
                item,
                added,
                dropped,
            } => {
                if added > 0 {
                    if self.toast_len == TOAST_RING {
                        // Drop oldest: advance the head.
                        self.toast_head = (self.toast_head + 1) % TOAST_RING;
                        self.toast_len -= 1;
                    }
                    self.toasts[(self.toast_head + self.toast_len) % TOAST_RING] = (item, added);
                    self.toast_len += 1;
                    flags |= APPLIED_TOAST;
                }
                // Not `else`: a partial spill is one event with both halves,
                // a `+N` toast for what fit and a spill line for the rest.
                // `sim-core` only pushes this for a payout it actually owed
                // (`gather.rs`'s `pay > 0`, `backpack.rs`'s `took == 0`
                // skip), so a zero-added event always carries its `dropped`.
                if dropped > 0 {
                    self.push_spill(item, dropped);
                }
            }
            EventMsg::Reload {
                loaded,
                ceiling,
                took,
            } => {
                // The level first and unconditionally — this arrives on
                // every shot as well as every fill, and the readout is the
                // half that must never be stale.
                self.mag = (loaded, ceiling);
                self.mag_item = self.held_item();
                self.mag_slot = self.input.sel;
                if took > 0 {
                    // A fill. Drop-oldest, the toast rings' posture.
                    if self.reload_toast_len == TOAST_RING {
                        self.reload_toast_head = (self.reload_toast_head + 1) % TOAST_RING;
                        self.reload_toast_len -= 1;
                    }
                    self.reload_toasts
                        [(self.reload_toast_head + self.reload_toast_len) % TOAST_RING] = took;
                    self.reload_toast_len += 1;
                    flags |= APPLIED_TOAST;
                }
            }
            EventMsg::ReloadRefused {
                item,
                reason,
                loaded,
                ceiling,
            } => {
                // The count rides the refusal for the dry click's sake:
                // this event IS the statement that the magazine is at
                // zero, so the readout must move even though nothing was
                // loaded. `ceiling == 0` is a hand with no magazine
                // (`REFUSE_RL_HAND`), which is exactly the "draw nothing"
                // value the field already means.
                self.mag = (loaded, ceiling);
                // The item the SERVER named, not the one in hand: a
                // refusal can arrive a frame after the player switched
                // away, and stamping the current hand would attach the old
                // weapon's count to the new one.
                self.mag_item = item;
                self.mag_slot = self.input.sel;
                if self.reload_refusal_len == REFUSAL_RING {
                    self.reload_refusal_head = (self.reload_refusal_head + 1) % REFUSAL_RING;
                    self.reload_refusal_len -= 1;
                }
                self.reload_refusals
                    [(self.reload_refusal_head + self.reload_refusal_len) % REFUSAL_RING] =
                    (item, reason);
                self.reload_refusal_len += 1;
                flags |= APPLIED_TOAST;
            }
            EventMsg::GatherRefused { item, reason } => {
                if self.gather_refusal_len == REFUSAL_RING {
                    self.gather_refusal_head = (self.gather_refusal_head + 1) % REFUSAL_RING;
                    self.gather_refusal_len -= 1;
                }
                self.gather_refusals
                    [(self.gather_refusal_head + self.gather_refusal_len) % REFUSAL_RING] =
                    (item, reason);
                self.gather_refusal_len += 1;
                flags |= APPLIED_TOAST;
            }
            EventMsg::Inv { slots, count } => {
                for s in slots.iter().take(count as usize) {
                    self.inv[s.slot as usize] = s.stack;
                }
                flags |= APPLIED_INV;
            }
            EventMsg::SlotHarvested { cx, cz } => {
                self.push_crumble(cell_key(cx, cz), sim_core::gather::ORE_STAGES);
                self.harvested.insert(cell_key(cx, cz));
                // A sapling felled is a stump again.
                self.harvested.unset_grow(cell_key(cx, cz));
                self.push_change(cell_key(cx, cz), true);
                flags |= APPLIED_SLOTS | self.clear_mark_if(cell_key(cx, cz));
            }
            EventMsg::SlotRespawned { cx, cz, grown_at } => {
                self.harvested.remove(cell_key(cx, cz));
                if let Some(g) = grown_at {
                    self.harvested.set_grow(cell_key(cx, cz), g);
                }
                self.push_change(cell_key(cx, cz), false);
                flags |= APPLIED_SLOTS | self.clear_mark_if(cell_key(cx, cz));
            }
            EventMsg::SlotGrowSync { cells, count } => {
                for &(cx, cz, g) in cells.iter().take(count as usize) {
                    self.harvested.set_grow(cell_key(cx, cz), g);
                }
                flags |= APPLIED_SLOTS;
            }
            EventMsg::Bank(b) => {
                self.bank = b;
                self.bank_gen = self.bank_gen.wrapping_add(1);
            }
            EventMsg::Standing(b) => {
                if let Some(slot) = self.standings.get_mut(b.board as usize) {
                    *slot = b;
                    self.standings_gen = self.standings_gen.wrapping_add(1);
                }
            }
            EventMsg::ItemDesc { item, len, text } => {
                // The decoder bounded both, so this cannot refuse.
                let _ = self.item_descs.set(item as usize, &text[..len as usize]);
            }
            EventMsg::NodeStage { live, cells, count } => {
                for &(cx, cz, st) in cells.iter().take(count as usize) {
                    self.harvested.set_stage(cell_key(cx, cz), st);
                    if live {
                        self.push_crumble(cell_key(cx, cz), st);
                    }
                }
                flags |= APPLIED_SLOTS;
            }
            EventMsg::StumpGrubbed { cx, cz } => {
                self.harvested.grub(cell_key(cx, cz));
                flags |= APPLIED_SLOTS | self.clear_mark_if(cell_key(cx, cz));
            }
            EventMsg::SlotSync {
                reset,
                cells,
                grubbed,
                count,
            } => {
                if reset {
                    self.harvested.clear();
                    flags |= APPLIED_RESET | self.clear_mark_if(self.mark_cell);
                }
                for (i, &(cx, cz)) in cells.iter().take(count as usize).enumerate() {
                    self.harvested.insert(cell_key(cx, cz));
                    if grubbed >> i & 1 != 0 {
                        self.harvested.grub(cell_key(cx, cz));
                    }
                    self.push_change(cell_key(cx, cz), true);
                    flags |= self.clear_mark_if(cell_key(cx, cz));
                }
                flags |= APPLIED_SLOTS;
            }
            EventMsg::WeakMark {
                cx,
                cz,
                mark8,
                weak_hit,
            } => {
                self.mark_cell = cell_key(cx, cz);
                self.mark8 = mark8;
                self.mark_weak_hit = weak_hit;
                flags |= APPLIED_MARK;
            }
            EventMsg::Catalog {
                total,
                first,
                count,
                names,
                lens,
                rows,
            } => {
                self.catalog.count = total as u16;
                for i in 0..count as usize {
                    // Server-sent lens are wire-validated ≤ the cap, and
                    // the decoder has already refused any row whose armor
                    // pair the sim cannot mean — so the discarded result
                    // is an out-of-table index and nothing else.
                    let _ = self.catalog.set(
                        first as usize + i,
                        &names[i][..lens[i] as usize],
                        rows[i],
                    );
                }
                flags |= APPLIED_CATALOG;
            }
            EventMsg::Skins {
                total,
                first,
                count,
                names,
                lens,
                rows,
            } => {
                self.skins.count = total;
                self.skins_gen = self.skins_gen.wrapping_add(1);
                self.applied2 |= APPLIED2_SKINS;
                for i in 0..count as usize {
                    // The decoder refused incoherent rows and bounded the
                    // index; a failure here is an index past the table.
                    let _ =
                        self.skins
                            .set(first as usize + i, &names[i][..lens[i] as usize], rows[i]);
                }
            }
            EventMsg::SkinsOwned { owned } => {
                self.skins_owned = owned;
            }
            EventMsg::VendOffers {
                total,
                first,
                count,
                rows,
                names,
                lens,
            } => {
                self.vend.count = total.min(sim_core::limits::MAX_VEND_OFFERS as u16);
                for i in 0..count as usize {
                    let k = first as usize + i;
                    if k >= sim_core::limits::MAX_VEND_OFFERS {
                        break;
                    }
                    self.vend.offers[k] = rows[i];
                    let v = rows[i].vendor as usize;
                    if lens[i] > 0 && v < sim_core::limits::MAX_VENDORS {
                        self.vendor_names[v] = names[i];
                        self.vendor_name_lens[v] = lens[i];
                    }
                }
            }
            EventMsg::Vend { offer, times } => self.push_vend((false, 0, offer, times)),
            EventMsg::VendRefused { code, offer } => self.push_vend((true, code, offer, 0)),
            EventMsg::CardDoors { bits } => self.card_doors = bits as u32,
            EventMsg::WorkDef {
                total,
                index,
                def,
                name,
                name_len,
                floor_name,
                floor_len,
                ceiling_name,
                ceiling_len,
                boost_knob,
                boost_pct,
                convoy_every,
            } => {
                self.arc.count = total.min(sim_core::limits::MAX_WORKS as u8);
                if let Some(w) = self.arc.works.get_mut(index as usize) {
                    w.known = true;
                    w.def = def;
                    w.name = name;
                    w.name_len = name_len;
                    w.floor_name = floor_name;
                    w.floor_len = floor_len;
                    w.ceiling_name = ceiling_name;
                    w.ceiling_len = ceiling_len;
                    w.boost_knob = boost_knob;
                    w.boost_pct = boost_pct;
                    w.convoy_every = convoy_every;
                }
                self.arc.gen = self.arc.gen.wrapping_add(1);
            }
            EventMsg::WorkState {
                index,
                state,
                lights_at,
                fuel,
                n: _,
                got,
                mine,
                unlocks,
            } => {
                if let Some(w) = self.arc.works.get_mut(index as usize) {
                    w.state = state;
                    w.lights_at = lights_at;
                    w.fuel = fuel;
                    w.got = got;
                    w.mine = mine;
                    w.synced = true;
                }
                self.arc.unlocks = unlocks;
                self.arc.gen = self.arc.gen.wrapping_add(1);
            }
            EventMsg::Work { index, what, by } => self.work_events.push((index, what, by)),
            EventMsg::ArcRefused { code, op, target } => self.arc_refusals.push((code, op, target)),
            EventMsg::ArcPlace {
                kind,
                index,
                total,
                spot,
                name,
                name_len,
                n_topics,
                topics,
                topic_lens,
                offers,
                dials,
                values,
            } => {
                let l = &mut *self.lore;
                let k = index as usize;
                match kind {
                    protocol::ARC_SPEAKER => {
                        l.n_speakers = total.min(sim_core::limits::MAX_SPEAKERS as u8);
                        if let Some(s) = l.speakers.get_mut(k) {
                            s.known = true;
                            s.spot = spot;
                            s.name = name;
                            s.name_len = name_len;
                            s.n_topics = n_topics;
                            s.topics = topics;
                            s.topic_lens = topic_lens;
                            s.offers = offers;
                        }
                    }
                    protocol::ARC_INSCRIPTION => {
                        l.n_inscriptions = total.min(sim_core::limits::MAX_INSCRIPTIONS as u8);
                        if let Some(i) = l.inscriptions.get_mut(k) {
                            i.known = true;
                            i.spot = spot;
                        }
                    }
                    _ => {
                        l.n_mechs = total.min(sim_core::limits::MAX_MECHS as u8);
                        if let Some(m) = l.mechs.get_mut(k) {
                            m.known = true;
                            m.spot = spot;
                            m.name = name;
                            m.name_len = name_len;
                            m.n_dials = dials;
                            m.values = values;
                        }
                    }
                }
                l.gen = l.gen.wrapping_add(1);
            }
            EventMsg::ArcText {
                kind,
                index,
                topic,
                gift,
                text,
                len,
            } => {
                let l = &mut *self.lore;
                if kind == protocol::ARC_SPEAKER {
                    if let Some(s) = l.speakers.get_mut(index as usize) {
                        s.said_topic = topic;
                        s.said = text;
                        s.said_len = len;
                        s.heard(topic, gift);
                    }
                } else if let Some(i) = l.inscriptions.get_mut(index as usize) {
                    i.text = text;
                    i.len = len;
                }
                l.gen = l.gen.wrapping_add(1);
                self.arc_texts.push((kind, index, topic));
            }
            EventMsg::ArcDials {
                mech,
                n,
                dials,
                resting,
            } => {
                if let Some(m) = self.lore.mechs.get_mut(mech as usize) {
                    m.dials = dials;
                    m.n_dials = m.n_dials.max(n);
                    m.resting = resting;
                }
                self.lore.gen = self.lore.gen.wrapping_add(1);
            }
            EventMsg::Glyphs { mask } => {
                self.lore.glyphs = mask;
                self.lore.gen = self.lore.gen.wrapping_add(1);
            }
            EventMsg::MechSolved { mech, by } => self.mech_solves.push((mech, by)),
            EventMsg::Alphabet { text, len } => {
                self.lore.alphabet = text;
                self.lore.alphabet_len = len;
                self.lore.gen = self.lore.gen.wrapping_add(1);
            }
            EventMsg::Hostile { until } => self.hostile_until = until,
            EventMsg::Claim { yours, blocked } => self.claim = (yours, blocked),
            EventMsg::SwipeRefused { code, door } => {
                if self.swipe_refusal_len == REFUSAL_RING {
                    self.swipe_refusal_head = (self.swipe_refusal_head + 1) % REFUSAL_RING;
                    self.swipe_refusal_len -= 1;
                }
                let at = (self.swipe_refusal_head + self.swipe_refusal_len) % REFUSAL_RING;
                self.swipe_refusals[at] = (code, door);
                self.swipe_refusal_len += 1;
            }
            EventMsg::Tag {
                id,
                address,
                name,
                pic,
                guild,
            } => {
                if let Some(row) = self.tags.get_mut(protocol::player_id_slot(id)) {
                    *row = Tag {
                        id,
                        address,
                        name,
                        pic,
                        guild,
                    };
                    self.tags_gen = self.tags_gen.wrapping_add(1);
                }
            }
            EventMsg::Agent { id } => {
                if let Some(row) = self.agents.get_mut(protocol::player_id_slot(id)) {
                    *row = id;
                    self.tags_gen = self.tags_gen.wrapping_add(1);
                }
            }
            EventMsg::Crew { id, of } => {
                if let Some(row) = self.crews.get_mut(protocol::player_id_slot(id)) {
                    *row = (id, of);
                    self.tags_gen = self.tags_gen.wrapping_add(1);
                }
            }
            EventMsg::Team(view) => {
                self.team = view;
                self.team_gen = self.team_gen.wrapping_add(1);
                self.prune_team_pins();
            }
            EventMsg::TeamPins { from, pins } => self.apply_team_pins(from, pins),
            EventMsg::Turret(view) => {
                self.turret = view;
                self.turret_gen = self.turret_gen.wrapping_add(1);
            }
            EventMsg::Wire {
                from,
                to,
                out,
                inp,
                set,
            } => {
                if set {
                    self.wires.retain(|w| {
                        !((w.from == from && w.out == out) || (w.to == to && w.inp == inp))
                    });
                    if self.wires.len() < sim_core::limits::MAX_WIRES {
                        self.wires
                            .push(sim_core::power::WireRec { from, out, to, inp });
                    }
                } else {
                    self.wires.retain(|w| !w.touches(from));
                }
                self.wires_gen = self.wires_gen.wrapping_add(1);
            }
            EventMsg::Shop(view) => {
                self.shop_gen = self.shop_gen.wrapping_add(1);
                let k = self
                    .shops
                    .iter()
                    .position(|v| v.key == view.key)
                    .or_else(|| self.shops.iter().position(|v| v.key == 0))
                    .unwrap_or_else(|| {
                        let now = self.shop_gen;
                        (0..SHOP_VIEWS)
                            .max_by_key(|&i| now.wrapping_sub(self.shop_told[i]))
                            .unwrap_or(0)
                    });
                self.shops[k] = view;
                self.shop_told[k] = self.shop_gen;
            }
            EventMsg::WheelSpin { round, segment } => {
                self.casino_gen = self.casino_gen.wrapping_add(1);
                self.casino.spin = Some((round, segment));
                if self.casino.history[0] != Some((round, segment)) {
                    self.casino.history.rotate_right(1);
                    self.casino.history[0] = Some((round, segment));
                }
            }
            EventMsg::WheelBet {
                colour,
                stake,
                code,
            } => {
                self.casino_gen = self.casino_gen.wrapping_add(1);
                if code == 0 {
                    if let Some(s) = self.casino.stakes.get_mut(colour as usize) {
                        *s = stake;
                    }
                }
                self.casino.bet = Some((colour, stake, code));
                self.casino.bet_seq = self.casino.bet_seq.wrapping_add(1);
            }
            EventMsg::WheelPaid { staked, paid } => {
                self.casino_gen = self.casino_gen.wrapping_add(1);
                self.casino.stakes = [0; sim_core::casino::WHEEL_COLOURS];
                self.casino.paid = Some((staked, paid));
                self.casino.paid_seq = self.casino.paid_seq.wrapping_add(1);
            }
            EventMsg::Slots {
                machine,
                mult,
                code,
                reels,
                pay,
            } => {
                self.casino_gen = self.casino_gen.wrapping_add(1);
                self.casino.slots = Some(SlotsResult {
                    machine,
                    mult,
                    code,
                    reels: sim_core::casino::unpack_reels(reels as u32),
                    pay,
                });
                self.casino.slots_at = self.clock.server_est;
                self.casino.slots_seq = self.casino.slots_seq.wrapping_add(1);
            }
            EventMsg::ShopResult {
                key,
                op,
                row,
                times,
                code,
            } => {
                self.shop_gen = self.shop_gen.wrapping_add(1);
                self.shop_result_seq = self.shop_result_seq.wrapping_add(1);
                self.shop_result = Some(ShopResult {
                    key,
                    op,
                    row,
                    times,
                    code,
                });
            }
            EventMsg::Worn { id, items, skins } => self.file_worn(id, WornLook { items, skins }),
            EventMsg::CraftQ {
                jobs,
                count,
                eta_ticks,
            } => {
                self.jobs = jobs;
                self.jobs_count = count;
                self.craft_eta_ticks = eta_ticks;
                flags |= APPLIED_CRAFT_Q;
            }
            EventMsg::CraftDone {
                item,
                added,
                dropped,
            } => {
                // What could not fit (a two-arrow recipe can half fit). A
                // zero added used to fall through to the toast ring, and the
                // HUD formatted it straight out as `crafted 0 × Stone
                // Hatchet` — a line that told the player the craft had
                // failed when it had succeeded and was lying on the floor.
                if dropped > 0 {
                    self.push_spill(item, dropped);
                }
                if added > 0 {
                    if self.craft_toast_len == TOAST_RING {
                        self.craft_toast_head = (self.craft_toast_head + 1) % TOAST_RING;
                        self.craft_toast_len -= 1;
                    }
                    self.craft_toasts
                        [(self.craft_toast_head + self.craft_toast_len) % TOAST_RING] =
                        (item, added);
                    self.craft_toast_len += 1;
                    flags |= APPLIED_CRAFT_DONE;
                }
            }
            EventMsg::CraftRefused { reason } => {
                if self.refusal_len == REFUSAL_RING {
                    self.refusal_head = (self.refusal_head + 1) % REFUSAL_RING;
                    self.refusal_len -= 1;
                }
                self.refusals[(self.refusal_head + self.refusal_len) % REFUSAL_RING] = reason;
                self.refusal_len += 1;
                flags |= APPLIED_CRAFT_REFUSED;
            }
            EventMsg::Known { word, bits } => {
                // The word replaces its half whole; the other half stands.
                let shift = 64 * word as u32;
                self.known =
                    (self.known & !((u64::MAX as u128) << shift)) | (bits as u128) << shift;
                self.applied2 |= APPLIED2_RESEARCH;
            }
            EventMsg::Research { recipe, cost } => {
                if self.research_toast_len == TOAST_RING {
                    self.research_toast_head = (self.research_toast_head + 1) % TOAST_RING;
                    self.research_toast_len -= 1;
                }
                self.research_toasts
                    [(self.research_toast_head + self.research_toast_len) % TOAST_RING] =
                    (recipe, cost);
                self.research_toast_len += 1;
                // The mask is NOT set here, deliberately: `SUB_KNOWN`
                // follows on the same tick and is the authority. Setting
                // the bit locally would work right up until a content
                // hotfix moved the recipe indices under a client that had
                // been told one number and inferred another.
                self.applied2 |= APPLIED2_RESEARCH;
            }
            EventMsg::ResearchRefused { reason } => {
                if self.research_refusal_len == REFUSAL_RING {
                    self.research_refusal_head = (self.research_refusal_head + 1) % REFUSAL_RING;
                    self.research_refusal_len -= 1;
                }
                self.research_refusals
                    [(self.research_refusal_head + self.research_refusal_len) % REFUSAL_RING] =
                    reason;
                self.research_refusal_len += 1;
                self.applied2 |= APPLIED2_RESEARCH;
            }
            EventMsg::Recipes {
                total,
                first,
                count,
                repair_pct,
                rows,
            } => {
                self.recipes.recipe_count = total as u16;
                // The item repair price (v157), the item card's quote
                // (`craft::repair_cost`).
                self.recipes.repair_pct = repair_pct;
                for (i, row) in rows.iter().enumerate().take(count as usize) {
                    self.recipes.recipes[first as usize + i] = *row;
                }
                self.recipes_have = self.recipes_have.max(first as u16 + count as u16);
                flags |= APPLIED_RECIPES;
            }
            EventMsg::ResearchRows {
                total,
                first,
                count,
                coin,
                blueprint,
                table_ticks,
                rows,
            } => {
                self.research.row_count = total as u16;
                self.research.coin = coin;
                // The research table's paper and wait (wire v73): what
                // `research::blueprint_target` reads a sheet against, and
                // what the table's panel draws the clock from.
                self.research.blueprint = blueprint;
                self.research.table_ticks = table_ticks;
                for (i, row) in rows.iter().enumerate().take(count as usize) {
                    self.research.rows[first as usize + i] = *row;
                }
                self.research_have = self.research_have.max(first as u16 + count as u16);
                // The recipes flag, deliberately: every reader of one
                // table reads the other (the craft panel greys, the tree
                // panel prices), so a second bit would be a second way to
                // spell the same redraw.
                flags |= APPLIED_RECIPES;
            }
            EventMsg::PiecePlaced { rec, frame } => {
                self.settle_pending_piece(rec.cx, rec.cz, rec.level, rec.loc);
                if self
                    .pieces
                    .insert(rec, frame, &self.piece_defs, self.piece_defs_have)
                {
                    self.reseal_at(rec.target());
                    self.push_piece_change(rec);
                    // A broadcast is a placement HAPPENING; only it rings
                    // (see `placed`). The walk's tail batch carrying the
                    // same record fails the insert above and stays silent.
                    // Named as every other event names it, so a reader can
                    // find a piece the grid cannot name.
                    let (cx, cz, level, loc) = rec.target();
                    self.push_placed(cx, cz, level, loc, false);
                    flags |= APPLIED_PIECES;
                }
            }
            EventMsg::PieceSync {
                reset,
                recs,
                frames,
                count,
            } => {
                if reset {
                    self.pieces.clear();
                    flags |= APPLIED_PIECE_RESET;
                }
                for (&rec, &frame) in recs.iter().zip(frames.iter()).take(count as usize) {
                    if self
                        .pieces
                        .insert(rec, frame, &self.piece_defs, self.piece_defs_have)
                    {
                        if !reset {
                            self.reseal_at(rec.target());
                        }
                        self.push_piece_change(rec);
                        flags |= APPLIED_PIECES;
                    }
                }
                if reset {
                    // The clear took every door's shut bit with it.
                    self.apply_doors();
                }
            }
            EventMsg::BuildRefused { reason } => {
                // Answers arrive in the order the actions went, so a refusal
                // is the oldest placement's. One that belonged to an upgrade
                // or a repair takes a placement down early, and the
                // broadcast right behind puts it back.
                if self.n_pending_pieces > 0 {
                    self.drop_pending_piece(0);
                }
                if self.build_refusal_len == REFUSAL_RING {
                    self.build_refusal_head = (self.build_refusal_head + 1) % REFUSAL_RING;
                    self.build_refusal_len -= 1;
                }
                self.build_refusals
                    [(self.build_refusal_head + self.build_refusal_len) % REFUSAL_RING] = reason;
                self.build_refusal_len += 1;
                flags |= APPLIED_BUILD_REFUSED;
            }
            EventMsg::PieceDefs {
                total,
                first,
                count,
                repair_pct,
                rows,
            } => {
                self.piece_defs.piece_count = total as u16;
                // The repair price (wire v102), the hammer's quote with
                // each record's hp (`build::repair_quote`).
                self.piece_defs.repair_pct = repair_pct;
                for (i, row) in rows.iter().enumerate().take(count as usize) {
                    self.piece_defs.pieces[first as usize + i] = *row;
                }
                self.piece_defs_have = self.piece_defs_have.max(first as u16 + count as u16);
                // Records that arrived before their rows had no collision
                // shape yet — the new rows may name them. The rebuild
                // clears the index, doors included, so they go back on.
                self.pieces
                    .rebuild_cols(&self.piece_defs, self.piece_defs_have);
                self.apply_doors();
                flags |= APPLIED_PIECE_DEFS;
            }
            EventMsg::DeployPlaced { rec } => {
                if self.deploys.insert(rec) {
                    self.seal_for(rec);
                    self.push_deploy_change(rec);
                    // Broadcast, not walk — rings for the same reason the
                    // `PiecePlaced` arm does.
                    self.push_placed(rec.cx, rec.cz, rec.level, rec.loc, true);
                    flags |= APPLIED_DEPLOYS;
                }
            }
            EventMsg::DeploySync { reset, recs, count } => {
                if reset {
                    // Every door this client knew is now unknown: drop
                    // their bits and let the walk re-seal what it brings.
                    // The walk is server truth, so an outstanding
                    // prediction has nothing left to roll back onto.
                    self.pending_door = None;
                    self.deploys.clear();
                    // The fires go out with them, and that is the honest
                    // reading rather than a loss: a deploy reset means
                    // this client's picture of the furniture is being
                    // rebuilt from the server's, and the walk carries no
                    // burn state, so keeping a lit address across it
                    // would be keeping a fire that may no longer stand.
                    // The walk re-lights what burns: the server sends an
                    // `EV_OVEN` after each batch for its lit fires.
                    self.ovens.clear();
                    self.wires.clear();
                    self.wires_gen = self.wires_gen.wrapping_add(1);
                    self.pieces
                        .rebuild_cols(&self.piece_defs, self.piece_defs_have);
                    flags |= APPLIED_DEPLOY_RESET;
                }
                for &rec in recs.iter().take(count as usize) {
                    if self.deploys.insert(rec) {
                        self.seal_for(rec);
                        self.push_deploy_change(rec);
                        flags |= APPLIED_DEPLOYS;
                    }
                }
            }
            EventMsg::BagDropped {
                id,
                qx,
                qy,
                qz,
                kind,
            } => {
                if self.bags.insert(WireBag {
                    id,
                    qx,
                    qy,
                    qz,
                    kind,
                }) {
                    flags |= APPLIED_BAGS;
                }
                // The own-bag join (`own_bag`'s field doc): while dead the
                // predicted body is the death position, and the server
                // stands the bag at the body it killed, so the first drop
                // since this death that lands beside it is this body's.
                // The corpse, or an animal's carcass, drops beside it and is
                // not it: a body that died with nothing leaves no pack.
                if self.own_bag_pending && self.dead && kind == protocol::BAG_KIND_PACK {
                    let dx = (qx - self.predict.body.qx) as f32 * POS_XZ_Q;
                    let dz = (qz - self.predict.body.qz) as f32 * POS_XZ_Q;
                    if dx * dx + dz * dz <= OWN_BAG_NEAR_M * OWN_BAG_NEAR_M {
                        self.own_bag = id;
                        self.own_bag_pending = false;
                    }
                }
            }
            EventMsg::BagSync { reset, recs, count } => {
                if reset {
                    self.bags.clear();
                    flags |= APPLIED_BAGS;
                }
                for &rec in recs.iter().take(count as usize) {
                    if self.bags.insert(rec) {
                        flags |= APPLIED_BAGS;
                    }
                }
            }
            EventMsg::GItemSync { reset, recs, count } => {
                if reset {
                    self.gitems.clear();
                    self.applied2 |= APPLIED2_GITEMS;
                }
                for &rec in recs.iter().take(count as usize) {
                    if self.gitems.insert(rec) {
                        self.applied2 |= APPLIED2_GITEMS;
                    }
                }
            }
            EventMsg::Ammo { weapon, round } => {
                // A level the HUD reads every frame (`bow_round`); no flag.
                self.bow_ammo = (weapon, round);
            }
            EventMsg::Fire { qx, qy, qz, until } => {
                // One fire a point: a join or a resync restates the ones
                // already heard.
                let same = self.fires[..self.fire_len]
                    .iter()
                    .position(|f| (f.qx, f.qy, f.qz) == (qx, qy, qz));
                if let Some(i) = same {
                    self.fires[i].until = until;
                } else {
                    // Out with the burnt-out, then drop-oldest at the cap.
                    let now = self.server_tick_u32();
                    let mut kept = 0;
                    for i in 0..self.fire_len {
                        if (self.fires[i].until.wrapping_sub(now) as i32) > 0 {
                            self.fires[kept] = self.fires[i];
                            kept += 1;
                        }
                    }
                    self.fire_len = kept;
                    if self.fire_len == FIRES {
                        self.fires.copy_within(1..FIRES, 0);
                        self.fire_len -= 1;
                    }
                    self.fires[self.fire_len] = Fire { qx, qy, qz, until };
                    self.fire_len += 1;
                }
            }
            EventMsg::LodgedSync { reset, recs, count } => {
                if reset {
                    self.lodged.clear();
                }
                for &rec in recs.iter().take(count as usize) {
                    self.lodged.push(rec);
                }
                self.applied2 |= APPLIED2_LODGED;
            }
            EventMsg::ContSync {
                kind,
                cont,
                reset,
                slots,
                count,
            } => {
                if kind == CONT_WEAR {
                    // **The body's own stream, routed before anything
                    // else.** It shares this message and nothing else:
                    // no handle to echo (there is one body and the
                    // server sends 0), no kind to latch (it is always
                    // open), and — the reason this arm is first — no
                    // interaction with `CONT_SELF` below. A close is
                    // about the ground container; routing it here would
                    // undress the panel every time a box shut.
                    //
                    // `s.slot` is bounded by the decoder against
                    // `slots_in(CONT_WEAR)`, so it indexes this array;
                    // the `take` mirrors `count`'s own bound.
                    if reset {
                        self.worn = [ItemStack::default(); WEAR_SLOTS];
                    }
                    for s in slots.iter().take(count as usize) {
                        self.worn[s.slot as usize] = s.stack;
                    }
                    self.applied2 |= APPLIED2_WORN;
                } else if kind == CONT_SELF {
                    // The server shut the panel: gone, out of reach, or
                    // the answer to this client's own close.
                    self.shut_container();
                } else if reset {
                    // The whole container, and the only message that may
                    // change which container is open — so a diff can never
                    // silently re-aim the panel at something else.
                    self.cont_kind = kind;
                    self.cont_handle = cont;
                    self.cont = [ItemStack::default(); INV_SLOTS];
                    for s in slots.iter().take(count as usize) {
                        self.cont[s.slot as usize] = s.stack;
                    }
                    self.applied2 |= APPLIED2_CONT;
                } else if kind == self.cont_kind && cont == self.cont_handle {
                    for s in slots.iter().take(count as usize) {
                        self.cont[s.slot as usize] = s.stack;
                    }
                    self.applied2 |= APPLIED2_CONT;
                }
                // else: a diff for a container this client no longer has
                // open. Dropped rather than applied — the alternative is
                // slots landing in a panel aimed somewhere else, which is
                // the positional-payload defect one level up.
            }
            EventMsg::BagRemoved { id, why: _ } => {
                // The reason is on the wire for a feed line the HUD does
                // not have yet; the set only cares that it is gone.
                if self.bags.remove(id) {
                    flags |= APPLIED_BAGS;
                }
                if self.own_bag == id {
                    self.own_bag = 0; // looted out, expired or evicted
                }
            }
            EventMsg::DeployRefused { reason } => {
                // Refusals are sender-only, so this one is *this client's*
                // — but not necessarily this door's: the action ring holds
                // 8, so an earlier deploy or feed can bounce while a door
                // toggle is still queued. Rolling back on either is what
                // keeps a genuinely refused use from sticking; a
                // mis-attributed rollback self-heals, because a use that
                // does land announces absolute state right behind it.
                if self.rollback_door() {
                    flags |= APPLIED_DEPLOYS;
                }
                if self.deploy_refusal_len == REFUSAL_RING {
                    self.deploy_refusal_head = (self.deploy_refusal_head + 1) % REFUSAL_RING;
                    self.deploy_refusal_len -= 1;
                }
                self.deploy_refusals
                    [(self.deploy_refusal_head + self.deploy_refusal_len) % REFUSAL_RING] = reason;
                self.deploy_refusal_len += 1;
                flags |= APPLIED_DEPLOY_REFUSED;
            }
            EventMsg::DeployDefs {
                total,
                first,
                count,
                heat_radius_cm,
                rows,
            } => {
                self.deploy_defs.def_count = total as u16;
                // The fire's reach (wire v102), what `near_fire` measures.
                self.heat_radius_cm = heat_radius_cm;
                for (i, row) in rows.iter().enumerate().take(count as usize) {
                    self.deploy_defs.defs[first as usize + i] = *row;
                }
                self.deploy_defs_have = self.deploy_defs_have.max(first as u16 + count as u16);
                // Records whose row was unknown never sealed anything;
                // the new rows may say they are doors.
                self.apply_doors();
                flags |= APPLIED_DEPLOY_DEFS;
            }
            EventMsg::StructHit {
                deploy,
                cx,
                cz,
                level,
                loc,
                damage,
                left,
            } => {
                // Broadcast to the whole island, so it is NOT the raider's
                // hitmarker (wire v77): that is the `EV_HIT` with no victim
                // the striker alone receives. This is the wall's own fact.
                let own = self.own_struct_pending.take() == Some(damage);
                let addressed =
                    |r: &(u16, u16, u8, u8)| r.0 == cx && r.1 == cz && r.2 == level && r.3 == loc;
                let max = if deploy {
                    self.deploys
                        .entries()
                        .iter()
                        .find(|r| addressed(&(r.cx, r.cz, r.level, r.loc)))
                        .filter(|r| (r.row as u16) < self.deploy_defs_have)
                        .map(|r| self.deploy_defs.defs[r.row as usize].hp)
                } else {
                    self.pieces
                        .find(cx, cz, level, loc)
                        .filter(|r| (r.row as u16) < self.piece_defs_have)
                        .map(|r| self.piece_defs.pieces[r.row as usize].hp)
                };
                self.struct_hit = (cx, cz, level, loc, left, max.unwrap_or(0));
                if own {
                    self.own_struct_hit = self.struct_hit;
                    self.applied2 |= APPLIED2_OWN_STRUCT_HIT;
                }
                // …and re-state the mirror, so the wall the player is
                // watching come apart actually comes apart (`set_hp`), and
                // the hammer's repair quote follows it down. An unknown
                // maximum bands to 0 by `damage_band`'s own rule rather
                // than guessing a fraction of nothing.
                let band = sim_core::build::damage_band(left, max.unwrap_or(0));
                if deploy {
                    self.deploys.set_hp(cx, cz, level, loc, left, band);
                } else {
                    self.pieces.set_hp(cx, cz, level, loc, left, band);
                }
                flags |= APPLIED_STRUCT_HIT;
            }
            EventMsg::PieceRepaired {
                // `StructHit` reads its bit to pick which store to look a
                // maximum up in. This one has nothing to look up — `hp` is
                // both halves of the pair by construction, because the
                // verb's whole contract is that a repaired structure
                // stands at its baked row's hp and never a point over — so
                // the readout means the same thing for a door as for the
                // doorway it stands in. The mirror is another matter: a
                // door and its doorway share the address, and mending one
                // must not write its hp onto the other.
                deploy,
                cx,
                cz,
                level,
                loc,
                row: _,
                healed: _,
                hp,
            } => {
                // The same readout `StructHit` writes, from the other
                // direction — and no hitmarker, so `APPLIED_HIT` stays
                // off: nobody was struck.
                self.struct_hit = (cx, cz, level, loc, hp, hp);
                // Band 0 without consulting `damage_band`, and that is not
                // a shortcut: the verb's whole contract is that a repaired
                // structure stands at its baked row's hp and never a point
                // over. `damage_band(hp, hp)` is 0 by definition.
                if deploy {
                    self.deploys.set_hp(cx, cz, level, loc, hp, 0);
                } else {
                    self.pieces.set_hp(cx, cz, level, loc, hp, 0);
                }
                flags |= APPLIED_STRUCT_HIT;
            }
            EventMsg::ChargePlaced {
                deploy,
                cx,
                cz,
                level,
                loc,
                row,
                fuse,
            } => {
                // Recorded, not predicted, and it touches neither store: a
                // charge is not a piece and not a deployable, so nothing
                // here adds to a mirror that a sync walk would then
                // disagree with. It is a fact with a clock on it, and the
                // renderer's job is to draw the clock running down.
                self.charge_placed = (cx, cz, level, loc, row, fuse);
                self.charge_deploy = deploy;
                self.applied2 |= APPLIED2_CHARGE;
            }
            EventMsg::PieceRemoved { cx, cz, level, loc } => {
                let was = self.pieces.find(cx, cz, level, loc).map(|r| {
                    let lattice = (!r.on_grid())
                        .then(|| self.pieces.frame(r.bld).map(|f| (*f, r.sock)))
                        .flatten();
                    (r.row, r.plate, lattice)
                });
                if self
                    .pieces
                    .remove(cx, cz, level, loc, &self.piece_defs, self.piece_defs_have)
                {
                    self.removed_addr = (cx, cz, level, loc);
                    let (row, plate, lattice) = was.unwrap_or((0, 0, None));
                    self.push_removed(Removed {
                        cx,
                        cz,
                        level,
                        loc,
                        deploy: false,
                        row,
                        plate,
                        pose: sim_core::footprint::Pose::CENTRE,
                        lattice,
                    });
                    flags |= APPLIED_PIECE_REMOVED;
                }
            }
            EventMsg::DeployRemoved { cx, cz, level, loc } => {
                if self.pending_door == Some((cx, cz, level, loc)) {
                    self.pending_door = None; // predicted a door that's gone
                }
                if let Some(gone) = self.deploys.remove(cx, cz, level, loc) {
                    // Its wires went with it on the shard (`Deploys::remove_at`).
                    let key = sim_core::deploy::box_key(cx, cz, level, loc);
                    if self.wires.iter().any(|w| w.touches(key)) {
                        self.wires.retain(|w| !w.touches(key));
                        self.wires_gen = self.wires_gen.wrapping_add(1);
                    }
                    if is_edge_insert(&self.deploy_defs, self.deploy_defs_have, gone.row) {
                        self.pieces.set_insert(
                            cx,
                            cz,
                            level,
                            loc,
                            self.deploy_defs.defs[gone.row as usize].arch,
                            false,
                        );
                    }
                    if solid_arch(&self.deploy_defs, self.deploy_defs_have, gone.row).is_some() {
                        self.pieces.del_solid(cx, cz, level, loc);
                    }
                    self.removed_addr = (cx, cz, level, loc);
                    self.push_removed(Removed {
                        cx,
                        cz,
                        level,
                        loc,
                        deploy: true,
                        row: gone.row,
                        plate: self.pieces.cols().plate(cx, cz).unwrap_or(0),
                        pose: gone.pose,
                        lattice: None,
                    });
                    flags |= APPLIED_DEPLOY_REMOVED;
                }
            }
            EventMsg::Door {
                cx,
                cz,
                level,
                loc,
                open,
                locked,
                has_lock,
                keyed,
            } => {
                // Absolute state, all three bits: this confirms an
                // optimistic toggle or corrects it, and either way the
                // wait is over.
                if self.pending_door == Some((cx, cz, level, loc)) {
                    self.pending_door = None;
                }
                if let Some(rec) =
                    self.deploys
                        .set_open(cx, cz, level, loc, open, Some((locked, has_lock, keyed)))
                {
                    self.seal_for(rec);
                    self.push_deploy_change(rec);
                    flags |= APPLIED_DEPLOYS;
                }
            }
            EventMsg::Oven {
                cx,
                cz,
                level,
                loc,
                lit,
                by,
            } => {
                // Absolute state, like the door's. What a toast should say
                // about someone else's fire is a UI question, and the core's
                // job is the fact.
                //
                // The flip ring hears a fire lit by a hand (`by` is the
                // presser) or going out, for any reason. A lit restatement
                // (the deploy walk's, `by` 0) is not a flip: a joiner walking
                // into a base must not hear every furnace in it struck.
                if self.ovens.set(cx, cz, level, loc, lit) && (by != 0 || !lit) {
                    if self.oven_flip_len == REFUSAL_RING {
                        self.oven_flip_head = (self.oven_flip_head + 1) % REFUSAL_RING;
                        self.oven_flip_len -= 1;
                    }
                    self.oven_flips[(self.oven_flip_head + self.oven_flip_len) % REFUSAL_RING] =
                        (cx, cz, level, loc, lit);
                    self.oven_flip_len += 1;
                }
                flags |= APPLIED_DEPLOYS;
            }
            EventMsg::Plant(p) => {
                if self.plants.insert(p) {
                    self.applied2 |= APPLIED2_PLANTS;
                }
            }
            EventMsg::PlantGone { id, .. } => {
                if self.plants.remove(id) {
                    self.applied2 |= APPLIED2_PLANTS;
                }
            }
            EventMsg::PlantSync { reset, recs, count } => {
                if reset {
                    self.plants.clear();
                    self.applied2 |= APPLIED2_PLANTS;
                }
                for &rec in recs.iter().take(count as usize) {
                    if self.plants.insert(rec) {
                        self.applied2 |= APPLIED2_PLANTS;
                    }
                }
            }
            EventMsg::Vitals {
                food,
                water,
                max_food,
                max_water,
            } => {
                // Absolute like `Health`, and for the same reason — a
                // missed reading repairs itself on the next one, so the
                // HUD never runs its own drain timer.
                self.food = food;
                self.water = water;
                self.max_food = max_food;
                self.max_water = max_water;
                flags |= APPLIED_VITALS;
            }
            EventMsg::Consumed { item, slot } => {
                if self.consume_toast_len == TOAST_RING {
                    self.consume_toast_head = (self.consume_toast_head + 1) % TOAST_RING;
                    self.consume_toast_len -= 1;
                }
                self.consume_toasts
                    [(self.consume_toast_head + self.consume_toast_len) % TOAST_RING] =
                    (item, slot as u16);
                self.consume_toast_len += 1;
                flags |= APPLIED_CONSUME;
            }
            EventMsg::ConsumeRefused { reason } => {
                if self.consume_refusal_len == REFUSAL_RING {
                    self.consume_refusal_head = (self.consume_refusal_head + 1) % REFUSAL_RING;
                    self.consume_refusal_len -= 1;
                }
                self.consume_refusals
                    [(self.consume_refusal_head + self.consume_refusal_len) % REFUSAL_RING] =
                    reason;
                self.consume_refusal_len += 1;
                flags |= APPLIED_CONSUME;
            }
            EventMsg::Moved {
                from_kind,
                from_slot,
                to_kind,
                to_slot,
                count,
                item,
            } => {
                self.last_move = sim_core::inventory::addr(from_kind, from_slot, to_kind, to_slot);
                self.move_seq = self.move_seq.wrapping_add(1);
                self.last_move_refused = 0;
                self.last_move_count = ((count as u32) << 16) | item as u32;
                self.applied2 |= APPLIED2_MOVE;
            }
            EventMsg::MoveRefused {
                reason,
                from_kind,
                from_slot,
                to_kind,
                to_slot,
            } => {
                self.last_move = sim_core::inventory::addr(from_kind, from_slot, to_kind, to_slot);
                self.move_seq = self.move_seq.wrapping_add(1);
                self.last_move_refused = reason;
                self.last_move_count = 0;
                self.applied2 |= APPLIED2_MOVE;
            }
            EventMsg::Drank { water, hp_cost } => {
                self.last_drink = ((water as u32) << 16) | hp_cost as u32;
                self.last_vessel = None;
                flags |= APPLIED_DRANK;
            }
            EventMsg::Vessel {
                poured,
                salt,
                doused,
                watered,
            } => {
                self.last_drink = 0;
                self.last_vessel = Some((poured, salt, doused, watered));
                flags |= APPLIED_DRANK;
            }
            EventMsg::Health { hp, max } => {
                // Absolute, so a missed one repairs itself. Max travels
                // with every reading: the bar never has to guess its
                // denominator from content it does not have.
                self.hp = hp;
                self.hp_max = max;
                flags |= APPLIED_HEALTH;
            }
            EventMsg::Hurt {
                sector,
                damage,
                head,
            } => {
                if self.hurt_len == TOAST_RING {
                    self.hurt_head = (self.hurt_head + 1) % TOAST_RING;
                    self.hurt_len -= 1;
                }
                self.hurts[(self.hurt_head + self.hurt_len) % TOAST_RING] = (sector, damage, head);
                self.hurt_len += 1;
                flags |= APPLIED_HIT;
            }
            EventMsg::Hit {
                victim,
                part,
                damage,
            } => {
                // **The victim is kept, and it used to be dropped here.**
                // `EV_HIT` is unicast to the attacker, so this names the
                // body *your* blow landed on — which is the whole of what
                // `render::bodies` needs to flinch it. It may be an animal
                // (`mob::mob_id`): `mobs::stream` draws those and carries
                // no `BodyAnim`, so the id simply matches nothing.
                if self.hit_len == TOAST_RING {
                    self.hit_head = (self.hit_head + 1) % TOAST_RING;
                    self.hit_len -= 1;
                }
                // A blow on a structure (wire v77: `EV_HIT` with no victim,
                // sent to the striker alone) has no rung — a wall is not a
                // body — and is remembered so the `StructHit` behind it is
                // known for this player's own.
                let wall = victim == NO_VICTIM;
                if wall {
                    self.own_struct_pending = Some(damage);
                }
                self.hits[(self.hit_head + self.hit_len) % TOAST_RING] = HitFact {
                    victim,
                    part: (!wall).then_some(part),
                    damage,
                };
                self.hit_len += 1;
                flags |= APPLIED_HIT;
            }
            EventMsg::Death {
                victim,
                killer,
                cause,
                item,
                range_cm,
                alive_s,
            } => {
                // Drop-oldest, like chat: a feed that stalls on the oldest
                // kill is worse than one that loses it.
                if self.death_len == TOAST_RING {
                    self.death_head = (self.death_head + 1) % TOAST_RING;
                    self.death_len -= 1;
                }
                self.deaths[(self.death_head + self.death_len) % TOAST_RING] = (victim, killer);
                self.death_len += 1;
                flags |= APPLIED_DEATH;
                // …and if it was this body, the screen. Held outside the
                // feed ring because the ring is drop-oldest and a death
                // screen that could be dropped by two strangers dying
                // nearby would strand the player behind an overlay with no
                // sentence on it.
                if victim == self.player_id {
                    self.dead = true;
                    // A failed roll ends the crawl in a corpse (wounded v0).
                    self.wounded = false;
                    self.assist = (0, 0, 0);
                    self.predict.crawl = false;
                    self.own_bag_pending = true;
                    self.own_death_killer = killer;
                    self.own_death_cause = cause;
                    self.own_death_item = item;
                    self.own_death_range_cm = range_cm;
                    self.own_death_alive_s = Some(alive_s);
                    flags |= APPLIED_RESPAWN;
                }
            }
            EventMsg::Dead {
                killer,
                cause,
                item,
                range_cm,
                alive_s,
            } => {
                // The death screen said again (v116): this body was already
                // dead when this connection reached it. No feed line and no
                // bag arm — the kill and its backpack happened while nobody
                // here was looking.
                self.dead = true;
                self.wounded = false;
                self.assist = (0, 0, 0);
                self.predict.crawl = false;
                self.own_death_killer = killer;
                self.own_death_cause = cause;
                self.own_death_item = item;
                self.own_death_range_cm = range_cm;
                self.own_death_alive_s = alive_s;
                flags |= APPLIED_RESPAWN;
            }
            EventMsg::Achievement(a) => {
                if self.achievement_len == TOAST_RING {
                    self.achievement_head = (self.achievement_head + 1) % TOAST_RING;
                    self.achievement_len -= 1;
                }
                self.achievements[(self.achievement_head + self.achievement_len) % TOAST_RING] =
                    Some(a);
                self.achievement_len += 1;
                self.applied2 |= APPLIED2_ACHIEVEMENT;
            }
            EventMsg::DeathMark { at } => {
                let q = sim_core::movement::POS_XZ_Q;
                self.death_marker = at.map(|(qx, qz)| (qx as f32 * q, qz as f32 * q));
            }
            EventMsg::Respawn { on_bag } => {
                self.dead = false;
                self.wounded = false;
                self.assist = (0, 0, 0);
                self.predict.crawl = false;
                self.woke_on_bag = on_bag;
                flags |= APPLIED_RESPAWN;
            }
            EventMsg::Wounded { ticks, chance_pm } => {
                // Down (wounded v0). The predictor crawls from this frame
                // on; the sim already crawled the same frames from the
                // tick it fell, and the gap between the two reconciles as
                // one ordinary misprediction. `APPLIED_HEALTH` rather than
                // a flag of its own: the readers re-read `wounded` each
                // frame, and the health readout this travels with is the
                // one that changes on the bar.
                self.wounded = true;
                self.assist = (0, 0, 0);
                self.wound_ticks = ticks;
                self.wound_chance_pm = chance_pm;
                self.wounded_fact = Some((ticks, chance_pm));
                self.predict.crawl = true;
                flags |= APPLIED_HEALTH;
            }
            EventMsg::Assist {
                helper,
                target,
                ticks,
            } => {
                self.assist = (helper, target, ticks);
            }
            EventMsg::Beacon {
                index,
                beacon,
                cold,
            } => {
                if index as usize == sim_core::beacon::BEACON_COFFER {
                    self.coffer_cold = cold;
                }
                self.set_beacon(index as usize, beacon);
            }
            EventMsg::Env(env) => {
                self.env = env;
                self.applied2 |= APPLIED2_ENV;
            }
            EventMsg::Exposure {
                wet_pct,
                cold_pct,
                heat_pct,
                hurting,
                comfort_pct,
                air_c,
                fel_pct,
                fel_hurting,
                bleed,
                breath_pct,
                drowning,
                brew_min,
            } => {
                self.wet_pct = wet_pct;
                self.cold_pct = cold_pct;
                self.cold_hurting = hurting;
                self.comfort_pct = comfort_pct;
                self.heat_pct = heat_pct;
                self.air_c = air_c;
                self.fel_pct = fel_pct;
                self.fel_hurting = fel_hurting;
                self.bleed = bleed;
                self.breath_pct = breath_pct;
                self.drowning = drowning;
                self.brew_min = brew_min;
                self.air_read = true;
                self.applied2 |= APPLIED2_EXPOSURE;
            }
            // Told to its two players: which end this is says which line.
            EventMsg::Healed { by, to, item } => {
                if to == self.player_id {
                    self.healed_by.push((by, item));
                } else if by == self.player_id {
                    self.heals_given.push((to, item));
                }
            }
            EventMsg::BagGiven { by } => self.bags_given.push(by),
            EventMsg::Recovered { chance_pm, hp } => {
                self.wounded = false;
                self.assist = (0, 0, 0);
                self.recovered_fact = Some((chance_pm, hp));
                self.predict.crawl = false;
                flags |= APPLIED_HEALTH;
            }
            EventMsg::Shot {
                shooter,
                yaw,
                pitch,
                pitch_fine,
                speed_mmpt,
                drop_mmpt2,
            } => {
                // **Our own shot spends a round.** The sim raises no
                // event for the spend — one own-fact message per shot put
                // a hundred bodies firing at once over
                // `MAX_EVENTS_PER_TICK` (`ranged::hitscan` carries the
                // measurement) — so the count is kept here, where the fact
                // already arrives. Exact rather than approximate: one shot
                // is one round, and `saturating_sub` is the floor because
                // a count that went negative would wrap to 65 535.
                //
                // Only when the magazine is for the hand that fired: `mag`
                // reads `(0, 0)` through `mag()` once the hand changes, but
                // the raw field is what a decrement would touch, so the
                // same test guards it here.
                if shooter == self.player_id && self.mag.1 > 0 && self.mag_item == self.held_item()
                {
                    self.mag.0 = self.mag.0.saturating_sub(1);
                }
                // Drop-oldest, the knock ring's policy: under a volley
                // worth more than `SHOT_RING`, the newest tracers are the
                // ones still worth drawing.
                if self.shot_len == SHOT_RING {
                    self.shot_head = (self.shot_head + 1) % SHOT_RING;
                    self.shot_len -= 1;
                }
                self.shots[(self.shot_head + self.shot_len) % SHOT_RING] =
                    (shooter, yaw, pitch, speed_mmpt, drop_mmpt2, pitch_fine);
                self.shot_len += 1;
            }
            EventMsg::Impact {
                qx,
                qy,
                qz,
                surf,
                kind,
            } => {
                // Drop-oldest, the shot ring's policy and its reason: when
                // more marks arrive than a frame can take, the newest are
                // the ones still near enough to look at.
                //
                // **Nothing is validated here and nothing needs to be.**
                // The decoder already refused a surface kind this build
                // does not know and a point outside the island's window,
                // and a mark is read by exactly one system that draws it —
                // no rule, no prediction and no state hangs off this.
                if self.impact_len == IMPACT_RING {
                    self.impact_head = (self.impact_head + 1) % IMPACT_RING;
                    self.impact_len -= 1;
                }
                self.impacts[(self.impact_head + self.impact_len) % IMPACT_RING] = Impact {
                    qx,
                    qy,
                    qz,
                    surf,
                    kind,
                };
                self.impact_len += 1;
            }
            EventMsg::Swing { swinger } => {
                // Drop-oldest, and nothing is validated: an id that names
                // no body simply matches nothing when `render::bodies`
                // walks its live set, which is the same answer it gives a
                // body that left the interest band mid-arc.
                if self.swing_len == SWING_RING {
                    self.swing_head = (self.swing_head + 1) % SWING_RING;
                    self.swing_len -= 1;
                }
                self.swings[(self.swing_head + self.swing_len) % SWING_RING] = swinger;
                self.swing_len += 1;
            }
            EventMsg::SentryLock { sentry, target } => {
                if self.lock_len == LOCK_RING {
                    self.lock_head = (self.lock_head + 1) % LOCK_RING;
                    self.lock_len -= 1;
                }
                self.locks[(self.lock_head + self.lock_len) % LOCK_RING] = (sentry, target);
                self.lock_len += 1;
            }
            EventMsg::GateSpawn { ready_at } => self.gate_spawn_at = ready_at,
            EventMsg::Howl { mob } => {
                // Drop-oldest, like the swing ring. An id that names an
                // animal this client is not drawing matches nothing where
                // the howl is voiced, which is the right sound for it.
                if self.howl_len == HOWL_RING {
                    self.howl_head = (self.howl_head + 1) % HOWL_RING;
                    self.howl_len -= 1;
                }
                self.howls[(self.howl_head + self.howl_len) % HOWL_RING] = mob;
                self.howl_len += 1;
            }
            EventMsg::Report { kind, x, y, z } => {
                if self.report_len == REPORT_RING {
                    self.report_head = (self.report_head + 1) % REPORT_RING;
                    self.report_len -= 1;
                }
                self.reports[(self.report_head + self.report_len) % REPORT_RING] = (kind, x, y, z);
                self.report_len += 1;
            }
            EventMsg::Heard { body, deed, item } => {
                // Drop-oldest, the swing ring's shape. An id naming no
                // drawn body is heard nowhere, which is right for it.
                if self.heard_len == HEARD_RING {
                    self.heard_head = (self.heard_head + 1) % HEARD_RING;
                    self.heard_len -= 1;
                }
                self.heard[(self.heard_head + self.heard_len) % HEARD_RING] = (body, deed, item);
                self.heard_len += 1;
            }
            EventMsg::Knock {
                cx,
                cz,
                level,
                loc,
                by,
            } => {
                // Drop-oldest, like every other ring here: a knock that
                // stalls the newest one is worse than one that is lost,
                // and a knock is a sound rather than a state change.
                if self.knock_len == REFUSAL_RING {
                    self.knock_head = (self.knock_head + 1) % REFUSAL_RING;
                    self.knock_len -= 1;
                }
                self.knocks[(self.knock_head + self.knock_len) % REFUSAL_RING] =
                    (cx, cz, level, loc, by);
                self.knock_len += 1;
            }
            EventMsg::Auth {
                cx,
                cz,
                level,
                loc,
                grant,
            } => {
                if self.auth_len == REFUSAL_RING {
                    self.auth_head = (self.auth_head + 1) % REFUSAL_RING;
                    self.auth_len -= 1;
                }
                self.auths[(self.auth_head + self.auth_len) % REFUSAL_RING] =
                    (cx, cz, level, loc, grant);
                self.auth_len += 1;
            }
            EventMsg::Chat {
                from,
                channel,
                text,
            } => {
                // Drop-oldest: a chat log that stalls on the oldest line
                // is worse than one that loses it.
                if self.chat_len == CHAT_RING {
                    self.chat_head = (self.chat_head + 1) % CHAT_RING;
                    self.chat_len -= 1;
                }
                self.chats[(self.chat_head + self.chat_len) % CHAT_RING] = (from, channel, text);
                self.chat_len += 1;
                flags |= APPLIED_CHAT;
            }
            // Words as text (v138): the chat log's, like a line.
            EventMsg::Caption(c) => {
                if self.caption_len == CAPTION_RING {
                    self.caption_head = (self.caption_head + 1) % CAPTION_RING;
                    self.caption_len -= 1;
                }
                self.captions[(self.caption_head + self.caption_len) % CAPTION_RING] = c;
                self.caption_len += 1;
                flags |= APPLIED_CHAT;
            }
            EventMsg::Stock {
                cx,
                cz,
                level,
                rows,
                count,
            } => {
                let n = (count as usize).min(HEARTH_STOCK_ROWS);
                self.stock_grew = self.stock_addr == (cx, cz, level)
                    && rows[..n]
                        .iter()
                        .zip(&self.stock)
                        .any(|(new, old)| new.0 == old.0 && new.1 > old.1);
                self.stock_addr = (cx, cz, level);
                self.stock = rows;
                self.stock_count = count;
                self.stock_at = self.server_tick_u32();
                flags |= APPLIED_STOCK;
            }
            // The whole list every time, so this is a replace and never a
            // merge — `Known`'s posture, and for the same reason: a client
            // that accumulated would offer a bag a raider took.
            EventMsg::Bags { bags, count } => {
                self.own_bags = bags;
                self.own_bags_count = (count as usize).min(BAG_CAP);
                self.own_bags_at = self.clock.server_est;
                self.applied2 |= APPLIED2_BAGS;
            }
        }
        // Bit 31 is the bridge's error sentinel and shares this return
        // channel; a flag that reached it would read to JS as a decode
        // failure. `applied_word_is_full_and_bit_31_is_the_error_sentinel`
        // proves no constant can, this catches a raw literal.
        debug_assert_eq!(flags & STREAM_ERR, 0, "an applied-flag hit bit 31");
        Ok(flags)
    }

    /// Clear the mark when `key` is its node; returns the flag that says
    /// the mark changed (0 otherwise). `NO_CELL` never matches.
    fn clear_mark_if(&mut self, key: u32) -> u32 {
        if self.mark_cell != NO_CELL && self.mark_cell == key {
            self.mark_cell = NO_CELL;
            self.mark_weak_hit = false;
            APPLIED_MARK
        } else {
            0
        }
    }

    fn push_change(&mut self, key: u32, harvested: bool) {
        if self.n_slot_changes < self.slot_changes.len() {
            self.slot_changes[self.n_slot_changes] = (key, harvested);
            self.n_slot_changes += 1;
        }
    }

    /// Cell changes from the last applied message (renderer detail).
    pub fn slot_changes(&self) -> &[(u32, bool)] {
        &self.slot_changes[..self.n_slot_changes]
    }

    fn push_piece_change(&mut self, rec: PieceRec) {
        if self.n_piece_changes < self.piece_changes.len() {
            self.piece_changes[self.n_piece_changes] = rec;
            self.n_piece_changes += 1;
        }
    }

    /// Piece records the last applied message added (renderer detail).
    pub fn piece_changes(&self) -> &[PieceRec] {
        &self.piece_changes[..self.n_piece_changes]
    }

    /// Draw a placement this client just sent, before the server answers.
    /// Render-only (`pending_pieces`); a second one at the same address
    /// replaces the first, and past [`PENDING_PIECES`] the oldest goes.
    pub fn predict_place(&mut self, rec: PieceRec) {
        if let Some(i) = self.pending_pieces[..self.n_pending_pieces]
            .iter()
            .position(|p| (p.cx, p.cz, p.level, p.loc) == (rec.cx, rec.cz, rec.level, rec.loc))
        {
            self.drop_pending_piece(i);
        }
        if self.n_pending_pieces == PENDING_PIECES {
            self.drop_pending_piece(0);
        }
        let n = self.n_pending_pieces;
        self.pending_pieces[n] = rec;
        self.pending_until[n] = self.now_ms + PENDING_PIECE_MS;
        self.n_pending_pieces += 1;
        self.pending_pieces_gen = self.pending_pieces_gen.wrapping_add(1);
    }

    /// The placements drawn ahead of the server, oldest first.
    pub fn pending_pieces(&self) -> &[PieceRec] {
        &self.pending_pieces[..self.n_pending_pieces]
    }

    /// Changes whenever [`pending_pieces`](Self::pending_pieces) does.
    pub fn pending_pieces_gen(&self) -> u32 {
        self.pending_pieces_gen
    }

    fn settle_pending_piece(&mut self, cx: u16, cz: u16, level: u8, loc: u8) {
        if let Some(i) = self.pending_pieces[..self.n_pending_pieces]
            .iter()
            .position(|p| (p.cx, p.cz, p.level, p.loc) == (cx, cz, level, loc))
        {
            self.drop_pending_piece(i);
        }
    }

    fn drop_pending_piece(&mut self, i: usize) {
        let n = self.n_pending_pieces;
        self.pending_pieces.copy_within(i + 1..n, i);
        self.pending_until.copy_within(i + 1..n, i);
        self.n_pending_pieces -= 1;
        self.pending_pieces_gen = self.pending_pieces_gen.wrapping_add(1);
    }

    /// Toggle the door at the address **optimistically**, on this
    /// client's own input, before the server has spoken — NETCODE.md
    /// §6.1: your own door plays on input, remote doors on the event.
    /// The mirror and the predictor's shut bit flip together, so the body
    /// you are predicting walks through the door you just opened instead
    /// of holding at the threshold for half an RTT.
    ///
    /// Returns the predicted open state, or None when there is nothing to
    /// predict: no known door at that address, or a prediction already
    /// outstanding (one at a time — the next action outcome resolves it).
    /// Refusing to predict is always safe; the announcement still lands.
    pub fn predict_door(&mut self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<bool> {
        if self.pending_door.is_some() {
            return None;
        }
        let rec = *self
            .deploys
            .entries()
            .iter()
            .find(|r| r.cx == cx && r.cz == cz && r.level == level && r.loc == loc)?;
        if !is_door(&self.deploy_defs, self.deploy_defs_have, rec.row) {
            return None;
        }
        let rec = self.deploys.set_open(cx, cz, level, loc, !rec.open, None)?;
        self.seal_for(rec);
        self.pending_door = Some((cx, cz, level, loc));
        Some(rec.open)
    }

    /// Undo an outstanding optimistic toggle — the sim refused the use
    /// (out of reach, or the door went away under it), so the door never
    /// moved. Server truth wins; the mirror goes back where it was.
    ///
    /// True when a record actually moved, so the caller raises
    /// `APPLIED_DEPLOYS` — the renderer swung that leaf on the press and
    /// nothing else will ever tell it to swing back (no announcement is
    /// coming: the server's state never changed).
    fn rollback_door(&mut self) -> bool {
        let Some((cx, cz, level, loc)) = self.pending_door.take() else {
            return false;
        };
        let Some(rec) = self
            .deploys
            .entries()
            .iter()
            .find(|r| r.cx == cx && r.cz == cz && r.level == level && r.loc == loc)
            .copied()
        else {
            return false; // the record left the mirror; nothing to put back
        };
        match self.deploys.set_open(cx, cz, level, loc, !rec.open, None) {
            Some(rec) => {
                self.seal_for(rec);
                self.push_deploy_change(rec);
                true
            }
            None => false,
        }
    }

    /// One record's contribution to the predictor's collision index: a
    /// closed door seals its doorway, a solid body deploy walls its cell
    /// (deploy collision v0). An open door — and every archetype that is
    /// neither — contributes nothing.
    fn seal_for(&mut self, rec: DeployRec) {
        if is_edge_insert(&self.deploy_defs, self.deploy_defs_have, rec.row) {
            self.pieces.set_insert(
                rec.cx,
                rec.cz,
                rec.level,
                rec.loc,
                self.deploy_defs.defs[rec.row as usize].arch,
                !rec.open,
            );
        }
        if let Some(arch) = solid_arch(&self.deploy_defs, self.deploy_defs_have, rec.row) {
            if let Some(solid) =
                sim_core::deploy::solid_pose(self.predict.seed(), &self.haven, &rec, arch)
            {
                self.pieces.add_solid(solid);
            }
        }
    }

    /// Re-seal the door or insert hung at a piece's address, if one is: a
    /// re-filed piece's collision row is filed open (an upgrade, a flip, a
    /// later sync batch), and a door that arrived before its doorway had
    /// nothing to seal. Bounded by the deploy mirror, event lane only.
    fn reseal_at(&mut self, at: (u16, u16, u8, u8)) {
        if let Some(d) = self
            .deploys
            .entries()
            .iter()
            .find(|d| (d.cx, d.cz, d.level, d.loc) == at)
            .copied()
        {
            self.seal_for(d);
        }
    }

    /// Re-seal every closed door and re-wall every solid deploy in the
    /// mirror. The collision index is derived state, so anything that
    /// clears or rebuilds it drops the door and solid bits along with the
    /// piece bits — this puts them back. One bounded pass over the deploy
    /// mirror, event-lane cadence only, never the render loop.
    fn apply_doors(&mut self) {
        let Self {
            pieces,
            deploys,
            deploy_defs,
            deploy_defs_have,
            predict,
            haven,
            ..
        } = self;
        let seed = predict.seed();
        for rec in deploys.entries() {
            if is_edge_insert(deploy_defs, *deploy_defs_have, rec.row) {
                pieces.set_insert(
                    rec.cx,
                    rec.cz,
                    rec.level,
                    rec.loc,
                    deploy_defs.defs[rec.row as usize].arch,
                    !rec.open,
                );
            }
            if let Some(arch) = solid_arch(deploy_defs, *deploy_defs_have, rec.row) {
                if let Some(solid) = sim_core::deploy::solid_pose(seed, haven, rec, arch) {
                    pieces.add_solid(solid);
                }
            }
        }
    }

    fn push_deploy_change(&mut self, rec: DeployRec) {
        if self.n_deploy_changes < self.deploy_changes.len() {
            self.deploy_changes[self.n_deploy_changes] = rec;
            self.n_deploy_changes += 1;
        }
    }

    /// Deployable records the last applied message added (renderer detail).
    pub fn deploy_changes(&self) -> &[DeployRec] {
        &self.deploy_changes[..self.n_deploy_changes]
    }

    /// Oldest buffered deploy refusal reason
    /// (`sim_core::deploy::REFUSE_D_*`).
    pub fn pop_deploy_refusal(&mut self) -> Option<u8> {
        if self.deploy_refusal_len == 0 {
            return None;
        }
        let r = self.deploy_refusals[self.deploy_refusal_head];
        self.deploy_refusal_head = (self.deploy_refusal_head + 1) % REFUSAL_RING;
        self.deploy_refusal_len -= 1;
        Some(r)
    }

    /// Oldest buffered knock: the door's address and who knocked on it.
    pub fn pop_knock(&mut self) -> Option<(u16, u16, u8, u8, u32)> {
        if self.knock_len == 0 {
            return None;
        }
        let k = self.knocks[self.knock_head];
        self.knock_head = (self.knock_head + 1) % REFUSAL_RING;
        self.knock_len -= 1;
        Some(k)
    }

    /// Oldest buffered shot: who fired, where they aimed, and the round's
    /// speed and drop in mm/tick.
    ///
    /// **Single-consumer, like every `pop_*` here** — CLAUDE.md's
    /// clean-merge trap is exactly this ring shape, so the one caller is
    /// `render::feed::drain` and a second reader takes `Res<Feed>`.
    pub fn pop_shot(&mut self) -> Option<ShotFact> {
        if self.shot_len == 0 {
            return None;
        }
        let s = self.shots[self.shot_head];
        self.shot_head = (self.shot_head + 1) % SHOT_RING;
        self.shot_len -= 1;
        Some(s)
    }

    /// Oldest buffered impact: where an arrow stopped, in the wire's
    /// quanta (3 cm x/z, 1 cm y), and what it stopped on
    /// (`sim_core::ranged::SURF_*`).
    ///
    /// **Single-consumer, like every `pop_*` here.** `render::decal::mark`
    /// is the one caller and a second reader takes `Res<Feed>` — the
    /// clean-merge trap in CLAUDE.md is this exact ring shape, and
    /// `tests/sound.rs` derives its verb list from this file so a ring
    /// added and never drained reddens on its own.
    pub fn pop_impact(&mut self) -> Option<Impact> {
        if self.impact_len == 0 {
            return None;
        }
        let i = self.impacts[self.impact_head];
        self.impact_head = (self.impact_head + 1) % IMPACT_RING;
        self.impact_len -= 1;
        Some(i)
    }

    /// Oldest buffered swing: the id of a body whose arm started to move.
    ///
    /// **Single-consumer, like every `pop_*` here.** `render::feed::drain`
    /// is the one caller and `render::bodies::stream` reads the drained
    /// slice through `Res<Feed>` — the clean-merge trap in CLAUDE.md is
    /// this exact ring shape, and `tests/sound.rs` derives its verb list
    /// from this file, so a ring added and never drained reddens on its
    /// own and a second reader reddens too.
    pub fn pop_swing(&mut self) -> Option<u32> {
        if self.swing_len == 0 {
            return None;
        }
        let s = self.swings[self.swing_head];
        self.swing_head = (self.swing_head + 1) % SWING_RING;
        self.swing_len -= 1;
        Some(s)
    }

    /// Oldest buffered sentry lock-on: (gun id, target id). Drained once a
    /// frame by `render::feed`, like every ring here.
    pub fn pop_sentry_lock(&mut self) -> Option<(u32, u32)> {
        if self.lock_len == 0 {
            return None;
        }
        let l = self.locks[self.lock_head];
        self.lock_head = (self.lock_head + 1) % LOCK_RING;
        self.lock_len -= 1;
        Some(l)
    }

    /// Oldest buffered far report: (`protocol::REPORT_*`, x, y, z) metres.
    /// Drained once a frame by `render::feed`, like every ring here.
    pub fn pop_report(&mut self) -> Option<(u8, u16, i16, u16)> {
        if self.report_len == 0 {
            return None;
        }
        let r = self.reports[self.report_head];
        self.report_head = (self.report_head + 1) % REPORT_RING;
        self.report_len -= 1;
        Some(r)
    }

    /// Oldest buffered deed heard from another body: (body id,
    /// `protocol::DEED_*`, item). Drained once a frame by `render::feed`,
    /// like every ring here.
    pub fn pop_heard(&mut self) -> Option<(u32, u8, u16)> {
        if self.heard_len == 0 {
            return None;
        }
        let h = self.heard[self.heard_head];
        self.heard_head = (self.heard_head + 1) % HEARD_RING;
        self.heard_len -= 1;
        Some(h)
    }

    fn push_crumble(&mut self, key: u32, stage: u8) {
        if self.crumble_len == CRUMBLE_RING {
            self.crumble_head = (self.crumble_head + 1) % CRUMBLE_RING;
            self.crumble_len -= 1;
        }
        self.crumbles[(self.crumble_head + self.crumble_len) % CRUMBLE_RING] = (key, stage);
        self.crumble_len += 1;
    }

    /// Oldest buffered crumble: an ore node's cell key and the stage it just
    /// reached, `ORE_STAGES` for a slot that broke. Drained once a frame by
    /// `render::feed`, like every ring here.
    pub fn pop_crumble(&mut self) -> Option<(u32, u8)> {
        if self.crumble_len == 0 {
            return None;
        }
        let c = self.crumbles[self.crumble_head];
        self.crumble_head = (self.crumble_head + 1) % CRUMBLE_RING;
        self.crumble_len -= 1;
        Some(c)
    }

    /// Oldest buffered pack call: the tagged roster id of the animal that
    /// howled. Drained once a frame by `render::feed`, like every ring here.
    pub fn pop_howl(&mut self) -> Option<u32> {
        if self.howl_len == 0 {
            return None;
        }
        let m = self.howls[self.howl_head];
        self.howl_head = (self.howl_head + 1) % HOWL_RING;
        self.howl_len -= 1;
        Some(m)
    }

    /// Oldest buffered fire switched on or off: its address and whether it
    /// is lit now.
    pub fn pop_oven_flip(&mut self) -> Option<(u16, u16, u8, u8, bool)> {
        if self.oven_flip_len == 0 {
            return None;
        }
        let f = self.oven_flips[self.oven_flip_head];
        self.oven_flip_head = (self.oven_flip_head + 1) % REFUSAL_RING;
        self.oven_flip_len -= 1;
        Some(f)
    }

    /// Oldest buffered grant: the lock's address and what it now allows
    /// this client (`sim_core::lock::GRANT_*`).
    pub fn pop_auth(&mut self) -> Option<(u16, u16, u8, u8, u8)> {
        if self.auth_len == 0 {
            return None;
        }
        let a = self.auths[self.auth_head];
        self.auth_head = (self.auth_head + 1) % REFUSAL_RING;
        self.auth_len -= 1;
        Some(a)
    }

    /// Drop-oldest, like the knock ring and for its reason: a placement is
    /// a sound rather than a state change (the mirror already holds the
    /// state), so stalling the newest would be worse than losing one.
    fn push_placed(&mut self, cx: u16, cz: u16, level: u8, loc: u8, deploy: bool) {
        if self.placed_len == TOAST_RING {
            self.placed_head = (self.placed_head + 1) % TOAST_RING;
            self.placed_len -= 1;
        }
        self.placed[(self.placed_head + self.placed_len) % TOAST_RING] =
            (cx, cz, level, loc, deploy);
        self.placed_len += 1;
    }

    /// Drop-oldest, the placement ring's rule for its reason.
    fn push_removed(&mut self, r: Removed) {
        if self.removed_len == REMOVED_RING {
            self.removed_head = (self.removed_head + 1) % REMOVED_RING;
            self.removed_len -= 1;
        }
        self.removed[(self.removed_head + self.removed_len) % REMOVED_RING] = r;
        self.removed_len += 1;
    }

    /// Oldest buffered removal (see [`Removed`]).
    pub fn pop_removed(&mut self) -> Option<Removed> {
        if self.removed_len == 0 {
            return None;
        }
        let r = self.removed[self.removed_head];
        self.removed_head = (self.removed_head + 1) % REMOVED_RING;
        self.removed_len -= 1;
        Some(r)
    }

    /// Oldest buffered placement broadcast: address + which store (`true` =
    /// deployable). Only a `PiecePlaced`/`DeployPlaced` broadcast rings —
    /// never a sync walk, so a join or resync restating the world hands
    /// over nothing here (see the `placed` field).
    pub fn pop_placed(&mut self) -> Option<(u16, u16, u8, u8, bool)> {
        if self.placed_len == 0 {
            return None;
        }
        let p = self.placed[self.placed_head];
        self.placed_head = (self.placed_head + 1) % TOAST_RING;
        self.placed_len -= 1;
        Some(p)
    }

    /// Oldest buffered build refusal reason (`sim_core::build::REFUSE_B_*`).
    pub fn pop_build_refusal(&mut self) -> Option<u8> {
        if self.build_refusal_len == 0 {
            return None;
        }
        let r = self.build_refusals[self.build_refusal_head];
        self.build_refusal_head = (self.build_refusal_head + 1) % REFUSAL_RING;
        self.build_refusal_len -= 1;
        Some(r)
    }

    /// The oldest blow landed on you: `(bearing sector, damage, to the
    /// head)`.
    ///
    /// Destructive, single-consumer, `pop_hit`'s contract exactly —
    /// `render/feed.rs` is the one drain and `client/tests/sound.rs` is what
    /// keeps it that way (`CLAUDE.md`'s clean-merge trap).
    pub fn pop_hurt(&mut self) -> Option<(u8, u16, bool)> {
        if self.hurt_len == 0 {
            return None;
        }
        let h = self.hurts[self.hurt_head];
        self.hurt_head = (self.hurt_head + 1) % TOAST_RING;
        self.hurt_len -= 1;
        Some(h)
    }

    /// Oldest buffered hitmarker, if any: the [`HitFact`] this client's own
    /// blow made. The victim is [`NO_VICTIM`] and the part [`None`] when
    /// the thing struck was a wall rather than a body.
    ///
    /// Destructive, single-consumer — `render/feed.rs` is the one drain and
    /// `client/tests/sound.rs` is what keeps it that way.
    pub fn pop_hit(&mut self) -> Option<HitFact> {
        if self.hit_len == 0 {
            return None;
        }
        let h = self.hits[self.hit_head];
        self.hit_head = (self.hit_head + 1) % TOAST_RING;
        self.hit_len -= 1;
        Some(h)
    }

    /// This frame's fall, if this body went down since the last drain:
    /// `(ticks until the roll, chance per mille)` — `EventMsg::Wounded`'s
    /// two numbers. Destructive, one reader (`render/feed.rs`).
    pub fn pop_wounded(&mut self) -> Option<(u16, u16)> {
        self.wounded_fact.take()
    }

    /// This frame's recovery, if this body got up since the last drain:
    /// `(chance per mille it beat, hp it stands with)`. Destructive, one
    /// reader (`render/feed.rs`).
    pub fn pop_recovered(&mut self) -> Option<(u16, u16)> {
        self.recovered_fact.take()
    }

    /// Oldest buffered death, if any: the victim's id, with the killer
    /// left in `last_death_killer` so one pop yields a whole feed line.
    pub fn pop_death(&mut self) -> Option<u32> {
        if self.death_len == 0 {
            return None;
        }
        let (victim, killer) = self.deaths[self.death_head];
        self.death_head = (self.death_head + 1) % TOAST_RING;
        self.death_len -= 1;
        self.last_death_killer = killer;
        Some(victim)
    }

    /// Oldest buffered gather toast, if any: (item index, units added).
    pub fn pop_toast(&mut self) -> Option<(u16, u16)> {
        if self.toast_len == 0 {
            return None;
        }
        let t = self.toasts[self.toast_head];
        self.toast_head = (self.toast_head + 1) % TOAST_RING;
        self.toast_len -= 1;
        Some(t)
    }

    /// Buffer `n` units of an item the pack could not hold, and raise
    /// `APPLIED2_SPILL`.
    ///
    /// Private and shared by the two arms that can see a spill, so neither
    /// can drift from the other on the drop-oldest rule.
    fn push_spill(&mut self, item: u16, n: u16) {
        if self.spill_len == TOAST_RING {
            self.spill_head = (self.spill_head + 1) % TOAST_RING;
            self.spill_len -= 1;
        }
        self.spills[(self.spill_head + self.spill_len) % TOAST_RING] = (item, n);
        self.spill_len += 1;
        self.applied2 |= APPLIED2_SPILL;
    }

    /// Oldest buffered spill, if any: (item index, units dropped).
    ///
    /// Destructive, single-consumer — `render/feed.rs` owns the drain and
    /// `tests/sound.rs` greps for any second call site.
    pub fn pop_spill(&mut self) -> Option<(u16, u16)> {
        if self.spill_len == 0 {
            return None;
        }
        let s = self.spills[self.spill_head];
        self.spill_head = (self.spill_head + 1) % TOAST_RING;
        self.spill_len -= 1;
        Some(s)
    }

    /// Oldest buffered craft-done toast: (item index, units added).
    pub fn pop_craft_toast(&mut self) -> Option<(u16, u16)> {
        if self.craft_toast_len == 0 {
            return None;
        }
        let t = self.craft_toasts[self.craft_toast_head];
        self.craft_toast_head = (self.craft_toast_head + 1) % TOAST_RING;
        self.craft_toast_len -= 1;
        Some(t)
    }

    /// Oldest buffered caption (v138).
    pub fn pop_caption(&mut self) -> Option<protocol::Caption> {
        if self.caption_len == 0 {
            return None;
        }
        let c = self.captions[self.caption_head];
        self.caption_head = (self.caption_head + 1) % CAPTION_RING;
        self.caption_len -= 1;
        Some(c)
    }

    /// Oldest buffered chat line: (speaker id, channel, text).
    pub fn pop_chat(&mut self) -> Option<(u32, protocol::Channel, ChatText)> {
        if self.chat_len == 0 {
            return None;
        }
        let c = self.chats[self.chat_head];
        self.chat_head = (self.chat_head + 1) % CHAT_RING;
        self.chat_len -= 1;
        Some(c)
    }

    /// Blueprints known, as the server last stated them. The craft panel
    /// asks this per row; `sim_core::research::knows` is the one place the
    /// shift is written, so nothing here re-implements it.
    pub fn known(&self) -> u128 {
        self.known
    }

    /// Oldest achievement popup not yet drawn (v118).
    pub fn pop_achievement(&mut self) -> Option<protocol::Achieved> {
        if self.achievement_len == 0 {
            return None;
        }
        let a = self.achievements[self.achievement_head].take();
        self.achievement_head = (self.achievement_head + 1) % TOAST_RING;
        self.achievement_len -= 1;
        a
    }

    /// Oldest buffered `(recipe, cost)` learned.
    pub fn pop_research_toast(&mut self) -> Option<(u16, u16)> {
        if self.research_toast_len == 0 {
            return None;
        }
        let t = self.research_toasts[self.research_toast_head];
        self.research_toast_head = (self.research_toast_head + 1) % TOAST_RING;
        self.research_toast_len -= 1;
        Some(t)
    }

    fn push_vend(&mut self, r: (bool, u8, u8, u8)) {
        if self.vend_result_len == REFUSAL_RING {
            self.vend_result_head = (self.vend_result_head + 1) % REFUSAL_RING;
            self.vend_result_len -= 1;
        }
        self.vend_results[(self.vend_result_head + self.vend_result_len) % REFUSAL_RING] = r;
        self.vend_result_len += 1;
    }

    /// Oldest trade answer: `(refused, refusal code, offer, times)`.
    pub fn pop_vend(&mut self) -> Option<(bool, u8, u8, u8)> {
        if self.vend_result_len == 0 {
            return None;
        }
        let r = self.vend_results[self.vend_result_head];
        self.vend_result_head = (self.vend_result_head + 1) % REFUSAL_RING;
        self.vend_result_len -= 1;
        Some(r)
    }

    /// Oldest work change: `(work, sim_core::works::WORK_EV_*, by)`.
    pub fn pop_work_event(&mut self) -> Option<(u8, u8, u32)> {
        self.work_events.pop()
    }

    /// Oldest refused arc verb: `(code, op, target)`.
    pub fn pop_arc_refused(&mut self) -> Option<(u8, u8, u8)> {
        self.arc_refusals.pop()
    }

    /// Oldest answer that arrived: `(kind, index, topic)`; the words are in
    /// `lore`.
    pub fn pop_arc_text(&mut self) -> Option<(u8, u8, u8)> {
        self.arc_texts.pop()
    }

    /// Oldest lock solved: `(mechanism, by)`.
    pub fn pop_mech_solved(&mut self) -> Option<(u8, u32)> {
        self.mech_solves.pop()
    }

    /// Oldest heal another player landed on this body: `(healer, item)`.
    pub fn pop_healed_by(&mut self) -> Option<(u32, u16)> {
        self.healed_by.pop()
    }

    /// Oldest heal this body landed on another player: `(healed, item)`.
    pub fn pop_heal_given(&mut self) -> Option<(u32, u16)> {
        self.heals_given.pop()
    }

    /// Oldest sleeping bag a teammate gave this player: the giver.
    pub fn pop_bag_given(&mut self) -> Option<u32> {
        self.bags_given.pop()
    }

    /// Oldest change among the announced things: `(slot, BEACON_*)`.
    pub fn pop_beacon_event(&mut self) -> Option<(u8, u8)> {
        self.beacon_events.pop()
    }

    /// Slot `i` as the shard now has it. A joiner told of a crate already
    /// open hears nothing of it: the mark says where it is.
    fn set_beacon(&mut self, i: usize, new: Option<protocol::WireBeacon>) {
        let Some(slot) = self.beacons.get_mut(i) else {
            return;
        };
        let old = std::mem::replace(slot, new);
        let Some(b) = new else {
            if old.is_some() {
                self.beacon_events.push((i as u8, BEACON_GONE));
            }
            return;
        };
        // A star opens as it lands, so its landing is what is said, on this
        // client's own clock, whichever of the two it hears of first.
        let falls = i == sim_core::beacon::BEACON_STAR;
        let new = old.is_none_or(|o| o.at != b.at);
        if new {
            self.beacon_down[i] = false;
            // Told late, of one already on the ground: `land_beacons` says so.
            let now = self.server_tick_u32() as u64;
            let coming =
                sim_core::beacon::by_air(i) && now < sim_core::beacon::lands_at(i, &b.beacon());
            if i == sim_core::beacon::BEACON_COFFER {
                // Heard of inside its last minute: once is enough.
                self.coffer_soon = now + SOON_TICKS >= b.opens_at as u64;
            }
            if !b.open && coming {
                self.beacon_events.push((i as u8, BEACON_COMING));
            }
        } else if b.open && !old.is_some_and(|o| o.open) && !falls {
            self.beacon_events.push((i as u8, BEACON_OPEN));
        }
        self.beacon_down[i] |= b.open && (new || !falls);
    }

    /// The crates that touch down by now, and the coffer's last minute, on
    /// the shard's clock.
    fn land_beacons(&mut self) {
        let now = self.server_tick_u32() as u64;
        for i in 0..self.beacons.len() {
            let Some(b) = self.beacons[i] else {
                continue;
            };
            if !self.beacon_down[i] && now >= sim_core::beacon::lands_at(i, &b.beacon()) {
                self.beacon_down[i] = true;
                self.beacon_events.push((i as u8, BEACON_LANDED));
            }
            let due = now + SOON_TICKS >= b.opens_at as u64 && !b.open;
            if i == sim_core::beacon::BEACON_COFFER && due && !self.coffer_soon {
                self.coffer_soon = true;
                self.beacon_events.push((i as u8, BEACON_SOON));
            }
        }
    }

    /// Oldest swipe refusal: `(code, door)`.
    pub fn pop_swipe_refused(&mut self) -> Option<(u8, u8)> {
        if self.swipe_refusal_len == 0 {
            return None;
        }
        let r = self.swipe_refusals[self.swipe_refusal_head];
        self.swipe_refusal_head = (self.swipe_refusal_head + 1) % REFUSAL_RING;
        self.swipe_refusal_len -= 1;
        Some(r)
    }

    /// A vendor's name as the server sent it.
    pub fn vendor_name(&self, v: usize) -> &[u8] {
        if v < sim_core::limits::MAX_VENDORS {
            &self.vendor_names[v][..self.vendor_name_lens[v] as usize]
        } else {
            &[]
        }
    }

    /// Oldest buffered research refusal (`sim_core::research::REFUSE_R_*`).
    pub fn pop_research_refusal(&mut self) -> Option<u8> {
        if self.research_refusal_len == 0 {
            return None;
        }
        let r = self.research_refusals[self.research_refusal_head];
        self.research_refusal_head = (self.research_refusal_head + 1) % REFUSAL_RING;
        self.research_refusal_len -= 1;
        Some(r)
    }

    /// The magazine as a level: `(rounds loaded, the weapon's ceiling)`.
    ///
    /// **Not a `pop_`** — it borrows and consumes nothing, so the HUD, the
    /// mixer and the viewmodel may all read it in the same frame. That is
    /// the point: a magazine is a state, and the destructive-ring rule
    /// (`client/tests/sound.rs`) exists for facts that are handed over
    /// exactly once.
    ///
    /// `(0, 0)` means there is no readout to draw — an empty hand, a
    /// hatchet or a bow. `(0, n)` with `n > 0` is a gun that is dry.
    pub fn mag(&self) -> (u16, u16) {
        if self.mag_item != self.held_item() {
            return (0, 0);
        }
        if self.mag_slot == self.input.sel {
            return self.mag;
        }
        // Another gun of the same kind: its own stack's rounds, at the
        // ceiling the kind was last stated with. The level alone read one
        // rifle's 30 on an empty one, and an empty one's 0 on a full one,
        // which held back every predicted shot (gunfeel's `loaded_left`).
        let s = self.inv[self.input.sel as usize];
        let loaded = sim_core::combat::GunState::of(s.data).loaded;
        (loaded.min(self.mag.1), self.mag.1)
    }

    /// The attachments on the gun in hand, one bit per attachment row, off
    /// its own stack (`sim_core::combat::GunState`); 0 for an empty hand.
    pub fn held_mods(&self) -> u8 {
        let s = self.inv[self.input.sel as usize];
        if s.count == 0 {
            0
        } else {
            sim_core::combat::GunState::of(s.data).mods
        }
    }

    /// The attachment bit `item` is, if the gun in hand takes it and is not
    /// already wearing it: what the item card offers to attach.
    pub fn attachable(&self, item: u16) -> Option<u8> {
        let bit = self.catalog.row(item as usize).attach?.bit;
        let gun = self.catalog.row(self.held_item() as usize).gun?;
        (gun.mods & (1 << bit) != 0 && self.held_mods() & (1 << bit) == 0).then_some(bit)
    }

    /// The catalog's attachments whose bits are in `mask`, with their item
    /// index: what a gun wearing that mask has on it.
    pub fn mod_rows(&self, mask: u8) -> impl Iterator<Item = (u16, protocol::ModRow)> + '_ {
        (0..self.catalog.count as usize).filter_map(move |i| {
            let m = self.catalog.row(i).attach?;
            (mask & (1 << m.bit) != 0).then_some((i as u16, m))
        })
    }

    /// The arrow the bow in hand looses, or the round the gun in hand is
    /// loaded with, if the sim has said one for it (`EV_AMMO`) — `None` for
    /// any other hand, and for a bow with no arrow it can fire.
    pub fn bow_round(&self) -> Option<u16> {
        let (weapon, round) = self.bow_ammo;
        (weapon == self.held_item() && round != NO_ITEM).then_some(round)
    }

    /// The fires burning now, as far as this client has heard — a fire
    /// arrow's, until the tick it goes out.
    pub fn fires(&self) -> impl Iterator<Item = &Fire> {
        let now = self.server_tick_u32();
        self.fires[..self.fire_len]
            .iter()
            .filter(move |f| (f.until.wrapping_sub(now) as i32) > 0)
    }

    /// The server tick estimate's low 32 bits, the width ticks cross the
    /// wire at.
    fn server_tick_u32(&self) -> u32 {
        self.clock.server_est.max(0.0) as u64 as u32
    }

    /// Ticks since the last stock ack landed — the crew HUD vital's
    /// freshness (`stock_at`). A clock estimate nudged back under the
    /// arrival reads 0, not four billion.
    pub fn stock_age(&self) -> u32 {
        (self.server_tick_u32().wrapping_sub(self.stock_at) as i32).max(0) as u32
    }

    /// Rust's safe zone: standing in THE GATE with a weapon in hand, which
    /// the sim will not let fire (`sim_core::combat::holstered`). The
    /// catalog's `holster` bit is the sim's own weapon test, carried.
    pub fn holstered(&self) -> bool {
        let item = self.held_item();
        if item == NO_ITEM {
            return false;
        }
        let [x, _, z] = self.predict.position();
        self.catalog
            .rows
            .get(item as usize)
            .is_some_and(|r| r.holster)
            && sim_core::town::safe(&self.haven().town, x, z)
    }

    /// A swimmer with a bow or a gun in hand (`sim_core::combat::waterlogged`):
    /// the sim fires nothing but melee from the water, so the arm stays down.
    pub fn waterlogged(&self) -> bool {
        let item = self.held_item();
        item != NO_ITEM
            && sim_core::movement::swimming_at(self.predict.position()[1])
            && self
                .catalog
                .rows
                .get(item as usize)
                .is_some_and(|r| r.gun.is_some() || r.draw_ticks > 0)
    }

    /// Forget the open ground container. The server's close lands here, and
    /// so does this client's own (`verbs::close_container`), so a box shut
    /// with the panel is not drawn again on the next `Tab`: the server
    /// stops feeding it the moment the close arrives.
    pub fn shut_container(&mut self) {
        self.cont_kind = CONT_SELF;
        self.cont_handle = 0;
        self.cont = [ItemStack::default(); INV_SLOTS];
        self.applied2 |= APPLIED2_CONT;
    }

    /// How many slots the open container has: a box's by what stands at the
    /// address (`deploy::box_slots`), any other kind's by its kind. A box this
    /// client has not been told of yet reads as the widest, so nothing in it
    /// is hidden; the sim refuses a move into a slot it does not have.
    pub fn open_width(&self) -> usize {
        let kind = self.cont_kind;
        if kind != CONT_BOX {
            return slots_in(kind);
        }
        self.deploys
            .entries()
            .iter()
            .find(|d| box_key(d.cx, d.cz, d.level, d.loc) == self.cont_handle)
            .filter(|d| (d.row as u16) < self.deploy_defs_have.min(self.deploy_defs.def_count))
            .map_or(slots_in(kind), |d| {
                box_slots(self.deploy_defs.defs[d.row as usize].arch)
            })
    }

    /// The open container's own slots, [`Self::open_width`] of them.
    pub fn open_slots(&self) -> &[ItemStack] {
        &self.cont[..self.open_width()]
    }

    /// The selected hotbar slot, when what is in it stands a downed body up
    /// (the catalog's `revive` bit, v99): `E` on a downed body injects it
    /// (`ActionMsg::Treat`) instead of starting the hand revive.
    pub fn held_revive_slot(&self) -> Option<u8> {
        let item = self.held_item();
        (item != NO_ITEM
            && self
                .catalog
                .rows
                .get(item as usize)
                .is_some_and(|r| r.revive))
        .then_some(self.input.sel)
    }

    /// The selected hotbar slot, when what is in it heals a standing
    /// teammate (`SurvivalContent::heals_other`, read off the catalog row
    /// it rides): a row that heals and either revives (the syringe, at
    /// once) or is wrapped on (the bandage). The medkit is neither. `E` on
    /// a standing player sends it (`ActionMsg::Treat`).
    pub fn held_heal_slot(&self) -> Option<u8> {
        let item = self.held_item();
        (item != NO_ITEM
            && self
                .catalog
                .rows
                .get(item as usize)
                .is_some_and(|r| r.health > 0 && (r.revive || r.use_ticks > 0)))
        .then_some(self.input.sel)
    }

    /// The item index in the selected hotbar slot, `NO_ITEM` for an empty
    /// hand. The client's own mirror, which is the only place this is
    /// known — `EntityState::held` is what *others* see of this body.
    fn held_item(&self) -> u16 {
        let s = self.inv[self.input.sel as usize];
        if s.count == 0 {
            NO_ITEM
        } else {
            s.item
        }
    }

    /// Oldest buffered reload refusal: `(held item, reason)` —
    /// `sim_core::ranged::REFUSE_RL_*`.
    pub fn pop_reload_refusal(&mut self) -> Option<(u16, u8)> {
        if self.reload_refusal_len == 0 {
            return None;
        }
        let r = self.reload_refusals[self.reload_refusal_head];
        self.reload_refusal_head = (self.reload_refusal_head + 1) % REFUSAL_RING;
        self.reload_refusal_len -= 1;
        Some(r)
    }

    /// Oldest buffered completed fill: how many rounds it took out of the
    /// pack. Only a fill lands here; a spend states the level and rings
    /// nothing.
    pub fn pop_reload_toast(&mut self) -> Option<u16> {
        if self.reload_toast_len == 0 {
            return None;
        }
        let t = self.reload_toasts[self.reload_toast_head];
        self.reload_toast_head = (self.reload_toast_head + 1) % TOAST_RING;
        self.reload_toast_len -= 1;
        Some(t)
    }

    /// Oldest buffered gather refusal: `(held item, reason)` —
    /// `sim_core::gather::REFUSE_G_*`, item `NO_ITEM` = bare hands.
    pub fn pop_gather_refusal(&mut self) -> Option<(u16, u8)> {
        if self.gather_refusal_len == 0 {
            return None;
        }
        let r = self.gather_refusals[self.gather_refusal_head];
        self.gather_refusal_head = (self.gather_refusal_head + 1) % REFUSAL_RING;
        self.gather_refusal_len -= 1;
        Some(r)
    }

    /// Oldest buffered landed eat: (item index, the slot it was spent from).
    ///
    /// Single-consumer like every `pop_*` here: `render::feed::drain` is the
    /// one caller and `render/hud.rs` words it off `Feed::consumed`.
    pub fn pop_consume_toast(&mut self) -> Option<(u16, u16)> {
        if self.consume_toast_len == 0 {
            return None;
        }
        let t = self.consume_toasts[self.consume_toast_head];
        self.consume_toast_head = (self.consume_toast_head + 1) % TOAST_RING;
        self.consume_toast_len -= 1;
        Some(t)
    }

    /// Oldest buffered consume refusal (`sim_core::survival::REFUSE_C_*`),
    /// eat and drink both — one wire event answers the two verbs.
    pub fn pop_consume_refusal(&mut self) -> Option<u8> {
        if self.consume_refusal_len == 0 {
            return None;
        }
        let r = self.consume_refusals[self.consume_refusal_head];
        self.consume_refusal_head = (self.consume_refusal_head + 1) % REFUSAL_RING;
        self.consume_refusal_len -= 1;
        Some(r)
    }

    /// Oldest buffered craft refusal reason (`sim_core::craft::REFUSE_*`).
    /// The skins that fit `item`, in catalog order, each with its row index
    /// and whether this player owns it. What the craft panel's picker and
    /// the store's rows are drawn from.
    pub fn skins_for(
        &self,
        item: u16,
    ) -> impl Iterator<Item = (usize, protocol::SkinRow, bool)> + '_ {
        self.skins
            .rows()
            .iter()
            .enumerate()
            .filter(move |(_, r)| r.covers == item && !r.unlock)
            .map(|(i, r)| (i, *r, self.skins_owned.has(i)))
    }

    /// May this player craft `item`? Yes unless an unlock row covers it
    /// (Rust's Frog Boots), and then only if they own a row covering it, the
    /// unlock or a look: the sim's own rule
    /// (`sim_core::skin::SkinContent::may_make`) over the dripped catalog,
    /// so a locked cell and the server's refusal agree.
    pub fn may_make(&self, item: u16) -> bool {
        let mut gated = false;
        let mut has = false;
        for (i, r) in self.skins.rows().iter().enumerate() {
            if r.covers == item {
                gated |= r.unlock;
                has |= self.skins_owned.has(i);
            }
        }
        !gated || has
    }

    /// The look a craft of `item` starts on. An unlock's item (the rug)
    /// starts on the first look this player owns for it, so the Pump Rug
    /// weaves as the Pump Rug; anything else starts plain.
    pub fn default_skin(&self, item: u16) -> u16 {
        let rows = self.skins.rows();
        if !rows.iter().any(|r| r.unlock && r.covers == item) {
            return sim_core::skin::NO_SKIN;
        }
        self.skins_for(item)
            .find(|&(_, _, owned)| owned)
            .map_or(sim_core::skin::NO_SKIN, |(_, r, _)| r.catalog)
    }

    /// The dripped row for skin `catalog`, if this client has it. An item
    /// wearing an id the catalog does not name draws as the plain item.
    pub fn skin_row(&self, catalog: u16) -> Option<(usize, protocol::SkinRow)> {
        let i = self.skins.index_of(catalog)?;
        Some((i, self.skins.rows[i]))
    }

    pub fn pop_craft_refusal(&mut self) -> Option<u8> {
        if self.refusal_len == 0 {
            return None;
        }
        let r = self.refusals[self.refusal_head];
        self.refusal_head = (self.refusal_head + 1) % REFUSAL_RING;
        self.refusal_len -= 1;
        Some(r)
    }

    /// The live input state; sampled once per generated frame. `sel`
    /// clamps into the hotbar (the encoder refuses 6+ outright).
    pub fn set_input(&mut self, buttons: u8, yaw: u16, pitch: u8, move_x: i8, move_z: i8, sel: u8) {
        // A spectator drives nothing. Refused here rather than trusted to
        // every caller: the shard refuses a watcher's frames too, but a frame
        // that is never built is one no bug can smuggle onto the wire.
        if self.spectating {
            return;
        }
        // See `sticky_buttons`: the level is overwritten, the presses are
        // remembered. Without the OR, a press that begins and ends between
        // two 30 Hz ticks never reaches the sim at all.
        self.sticky_buttons |= buttons;
        self.input = InputState {
            buttons,
            yaw,
            pitch,
            pitch_fine: 0,
            move_x,
            move_z,
            sel: sel.min(HOTBAR_SLOTS as u8 - 1),
        };
    }

    /// The aim's fine pitch (v126), set after [`ClientCore::set_input`]:
    /// a gun's shot is aimed at the precision the view holds, where
    /// `pitch` alone rounds it to 0.7°.
    pub fn set_pitch_fine(&mut self, fine: i8) {
        if !self.spectating {
            self.input.pitch_fine = fine;
        }
    }

    /// The button bits this client is currently **sending** — the exact
    /// byte `advance` stamps into every input frame.
    ///
    /// Read by the viewmodel's swing cadence, and read from here rather
    /// than from the render layer's own copy of the mouse on purpose: what
    /// the sim acts on is this byte, after every decision `input::gather`
    /// already made — a panel eating the click (buttons go out zeroed), the
    /// held-item modality that turns a left click into a placement, the
    /// death screen standing the corpse down. A second reading of the mouse
    /// would animate a swing in every one of those cases.
    pub fn buttons(&self) -> u8 {
        self.input.buttons
    }

    /// The aim cone's stance penalty this client's frame carries, percent of
    /// a gun's `moving` term (`ranged::stance_pct`, off the same facts the
    /// sim reads): the crosshair spreads by it.
    pub fn stance_pct(&self) -> u16 {
        sim_core::ranged::stance_of(
            self.predict.body.grounded,
            self.input.move_x,
            self.input.move_z,
            self.crouched(),
            self.input.buttons,
        )
    }

    /// Is the body this client looks through crouched? The same predicate
    /// the sim reads (`Player::crouched`, v83): for a player, the crouch bit
    /// just sent on a predicted body that stands on something, upright and
    /// alive; for a spectator, the watched body's wire bit — a watcher sends
    /// no buttons. Read by the camera's eye height, the footsteps, and every
    /// client ray that has to leave from where the sim's swing will.
    pub fn crouched(&self) -> bool {
        if self.spectating {
            return self.spectate_view().is_some_and(|v| v.crouched);
        }
        self.input.buttons & sim_core::input::BTN_CROUCH != 0
            && self.predict.body.grounded
            && !self.wounded
            && !self.dead
    }

    /// Is the body this client looks through sitting in a casino seat (wire
    /// v130)? The server's word off this body's own record, while the
    /// predicted body still stands where that record put it: the first step
    /// stands a sitter up (`sim_core::seat`), and the eye need not wait a
    /// round trip to hear so.
    pub fn seated(&self) -> bool {
        if self.spectating {
            return self.spectate_view().is_some_and(|v| v.seated);
        }
        self.view.get(self.player_id).is_some_and(|e| {
            e.seated && e.qx == self.predict.body.qx && e.qz == self.predict.body.qz
        })
    }

    /// Advance real time: run the fixed client ticks that elapsed, each
    /// generating one input frame and stepping prediction. Returns steps.
    ///
    /// **This is also where the reconciliation offset decays, and it lives
    /// here rather than at the caller because a caller forgot.**
    /// `Predictor::decay_error` is documented "call once per render frame",
    /// and until 2026-08-17 the only things that called it were the eight
    /// `server/tests/*_wire.rs` harnesses — each hand-rolling the line with
    /// the comment *"the render loop's once-per-frame call"*. The actual
    /// render loop (`render::input::gather` → `Session::pump` → here) never
    /// did. `err` is written `+=` on every mispredicted reconcile
    /// (`predict.rs`) and nothing drained it, so the shipping client
    /// accumulated every correction it had ever taken into a permanent
    /// offset between the camera (`render_position`) and the body the world
    /// actually collides against — bounded only by `SNAP_AT_M`'s 4 m zero,
    /// which is a teleport rather than a fix. Reported from play: a tree's
    /// trunk sitting a foot to the side of the thing that stopped you.
    ///
    /// Every gate was green because the harnesses supplied the missing call
    /// themselves — `client_loop.rs` asserts `error_magnitude() < 0.05`
    /// eleven lines after making the call the product does not make, so the
    /// suite proved the function works and never asked whether anyone runs
    /// it. The fix is placement, not logic: `advance` is the one entry every
    /// render frame goes through on both paths, so the decay cannot be
    /// forgotten by a caller again. Same shape as the `pop_*` single-drain
    /// rule in `CLAUDE.md` — an owner named in code, not in a comment.
    ///
    /// Once per CALL, never per step: the offset is a render-frame quantity
    /// (`SMOOTH_NEAR` is a per-frame rate) and a frame that happened to
    /// carry two 30 Hz ticks would otherwise decay twice as fast as one
    /// that carried one.
    pub fn advance(&mut self, dt_ms: f64) -> u32 {
        // **Once, at the top, before anything spends it.** This used to hand
        // the raw value to three consumers and only the third (`Clock::
        // advance`) guarded it — so a negative frame time moved `now_ms`
        // backwards, decayed the prediction error by a negative amount, and
        // panicked outright on the slew below, where `max_step` goes negative
        // and `clamp(-max_step, max_step)` is `min > max`. See
        // `clock::sane_dt` for why a browser produces one on frame one and
        // why the native client never could.
        let dt_ms = clock::sane_dt(dt_ms);
        self.now_ms += dt_ms;
        while self.n_pending_pieces > 0 && self.pending_until[0] <= self.now_ms {
            self.drop_pending_piece(0);
        }
        // The playout delay slews toward its jitter-derived target
        // (netcode v2 S5): floor + K jitters of margin, bounded by the
        // rails, moved slowly enough that the slide is beneath notice.
        let lo = f64::from(sim_core::limits::PLAYOUT_MIN_TICKS);
        let hi = f64::from(sim_core::limits::PLAYOUT_MAX_TICKS);
        let target = (lo + self.jitter_ms * PLAYOUT_JITTER_K / clock::TICK_MS).clamp(lo, hi);
        let max_step = PLAYOUT_SLEW_PER_S * dt_ms / 1000.0;
        self.playout_ticks += (target - self.playout_ticks).clamp(-max_step, max_step);
        let steps = self.clock.advance(dt_ms);
        self.land_beacons();
        self.predict.decay_error(dt_ms);
        if self.spectating {
            // The clock still runs — `render_tick` interpolates off it — and a
            // datagram is still due each tick, because the ack is how the
            // shard keeps delta-coding this watcher's snapshots. What does not
            // happen is a frame: no seq, no prediction step, nothing to send
            // but the ack header (`poll_input` finds an empty tail).
            for _ in 0..steps {
                self.clock.client_tick = self.clock.client_tick.wrapping_add(1);
                self.input_due = true;
            }
            return steps;
        }
        // Before the walks, as the sim does after its commands: any column a
        // sync opened gets its terrain band memoized (`ColIndex::fill_bands`).
        if steps > 0 {
            self.pieces.fill_bands(self.predict.seed(), &self.haven);
        }
        for _ in 0..steps {
            let frame = InputFrame {
                seq: self.next_seq,
                // The level, plus anything pressed since the last tick and
                // already released. Cleared below so a tap is ONE tick of the
                // button — a second step in the same `advance` call must not
                // replay it as a hold.
                buttons: self.input.buttons | self.sticky_buttons,
                yaw: self.input.yaw,
                pitch: self.input.pitch,
                move_x: self.input.move_x,
                move_z: self.input.move_z,
                sel: self.input.sel,
                pitch_fine: self.input.pitch_fine,
            };
            // Consumed by the FIRST step of this call, never carried into a
            // second. A frame that happened to span two ticks would otherwise
            // turn one tap into a two-tick hold, which for a held-item swing
            // is a second swing the player did not ask for.
            self.sticky_buttons = 0;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.clock.client_tick = self.clock.client_tick.wrapping_add(1);
            self.harvested.set_now(self.clock.client_tick);
            self.predict.step(
                frame,
                self.pieces.cols(),
                &mut Occupants {
                    doors: self.card_doors,
                    table: &self.scatter_table,
                    haven: &self.haven,
                    harvested: &self.harvested,
                    cache: &mut self.slot_cache,
                },
            );
            self.input_due = true;
        }
        steps
    }

    /// Where to draw the **camera** this frame: the predicted body,
    /// interpolated across the sim tick real time is currently inside.
    ///
    /// The two halves are `ClientClock::alpha` and
    /// `Predictor::eye_position`, and both doc comments carry the argument —
    /// this is only the seam that puts them together, so no caller has to
    /// know that the clock owns the remainder the predictor needs.
    ///
    /// **Not a replacement for `predict.render_position()`**, which stays the
    /// sim-truth reader every verb resolves against. See
    /// `Predictor::eye_position`.
    pub fn eye_position(&self) -> [f32; 3] {
        if self.spectating {
            if let Some(v) = self.spectate_view() {
                return [v.x, v.y, v.z];
            }
        }
        self.predict.eye_position(self.clock.alpha())
    }

    /// Where the watched body is and which way it looks, at the render tick —
    /// the spectator's camera (`None` before the first sample, or on a core
    /// that is not spectating).
    ///
    /// **Interpolated, not predicted**: a watcher has no input to predict
    /// from, so the body is drawn the way every remote is — smooth and a
    /// playout delay late — and its look angles are the wire's, blended
    /// shortest-arc. The watched player's own screen is ahead of this by that
    /// delay, which for a viewer is the right trade: smooth beats early.
    pub fn spectate_view(&self) -> Option<crate::interp::RemoteState> {
        if !self.spectating {
            return None;
        }
        let mut out = crate::interp::RemoteState::default();
        self.interp
            .sample(self.player_id, self.render_tick(), &mut out)
            .then_some(out)
    }

    /// Encode the due input datagram — the unacked tail plus the redundant
    /// ack header — into `buf`. Returns 0 when none is due. One datagram
    /// per client tick (30 Hz): the tail already carries the loss cover,
    /// and the upstream budget (DESIGN.md §5.3) prefers 30 to a 144 Hz
    /// render loop's worth of duplicates.
    pub fn poll_input(&mut self, buf: &mut [u8]) -> usize {
        if !self.input_due {
            return 0;
        }
        self.input_due = false;
        let (ack, ack_bits) = self.view.ack_fields();
        let tail = self.predict.wire_tail();
        // The playout report (wire v61): how far behind the acked snapshot
        // this client is drawing remotes right now, rounded to the tick, so
        // the server's lag-comp favour prices the past THIS player sees.
        // Measured against the ack rather than sent as the bare delay: the
        // smoothed clock runs up to a tick past the newest snapshot between
        // arrivals, and the bare delay left the shard rewinding half a tick
        // short on average. The constructor saturates it to the field.
        let view_lag = self
            .view
            .newest_applied
            .map_or(self.playout_ticks, |s| f64::from(s) - self.render_tick());
        let mut dg = InputDatagram::new(ack, ack_bits, view_lag.round().max(0.0) as u8);
        for f in tail {
            if dg.push(*f).is_err() {
                break; // tail is wire-capped already; defensive only
            }
        }
        encode_input(&dg, buf).unwrap_or(0)
    }

    /// One incoming datagram: apply through the view, then feed the clock,
    /// the interpolation history, and the predictor.
    pub fn on_datagram(&mut self, bytes: &[u8]) -> Ingest {
        match self.view.apply(bytes) {
            Ok(Applied::Ok { delta }) => {
                self.snapshots_applied += 1;
                if delta {
                    self.snapshots_delta += 1;
                }
                let Some(snap) = self.view.newest() else {
                    return Ingest::Error; // unreachable: just applied
                };
                let header = snap.header;
                if header.baseline_age == 0 {
                    // The keyframe restarts the entity SET, never the
                    // motion history (netcode v2 S2): drop the ids it
                    // does not name, keep the sample rings of the ones it
                    // does. This was `interp.clear()`, which froze then
                    // teleported every remote body on every ack gap —
                    // the gap's own recovery packet was the snap.
                    self.interp.retain_present(snap.entities());
                }
                for &id in snap.removed() {
                    self.interp.remove(id);
                }
                for e in snap.entities() {
                    // A spectator interpolates the watched body like any
                    // remote — it is the camera's only source (`spectate_view`).
                    if e.id != self.player_id || self.spectating {
                        self.interp.push(header.tick, e);
                    }
                }
                // The jitter estimator eats every applied snapshot's
                // arrival (netcode v2 S5): wall gap minus tick gap is the
                // delay variation, smoothed at RFC 3550's gain. Feeding it
                // APPLIED snapshots only means a reordered stale datagram
                // cannot spike it.
                if self.have_arrival {
                    let wall = self.now_ms - self.last_arrival_ms;
                    let ticks = f64::from(header.tick.wrapping_sub(self.last_arrival_tick));
                    let d = wall - ticks * clock::TICK_MS;
                    self.jitter_ms += (d.abs() - self.jitter_ms) * JITTER_GAIN;
                }
                self.last_arrival_ms = self.now_ms;
                self.last_arrival_tick = header.tick;
                self.have_arrival = true;
                if self
                    .clock
                    .on_snapshot(header.tick, header.nudge, header.buffered_depth)
                {
                    // A hard resync is a tick discontinuity: the next
                    // arrival gap would read as one enormous jitter and
                    // max the buffer for nothing. Start the estimator's
                    // pairing over instead.
                    self.have_arrival = false;
                }
                if self.spectating {
                    if let Some(own) = self.view.get(self.player_id).copied() {
                        // No frames to replay, so nothing to reconcile: the
                        // body IS the wire's, with no correction to smooth.
                        // Kept on the predictor so every reader of
                        // `render_position` (the map, the compass, a verb
                        // prompt) sees the watched body and not the origin.
                        self.predict.adopt_authoritative(&own);
                        // Late join: a player learns it is down or dead from
                        // an event it was present for, and a watcher who
                        // arrived afterwards was not. Seeded ONCE, from the
                        // first snapshot; after that the mirrored events rule,
                        // because a snapshot delayed behind a respawn would
                        // otherwise raise a death that is already over.
                        if self.snapshots_applied == 1 {
                            self.dead = own.dead;
                            self.wounded = own.wounded;
                        }
                    }
                } else if let Some(own) = self.view.get(self.player_id).copied() {
                    self.harvested.set_now(self.clock.client_tick);
                    // A shard dry for a run of ticks is an outage, not a
                    // late datagram: the frames past the wire window were lost.
                    if header.repeat_count >= OUTAGE_REPEAT_TICKS {
                        self.predict.drop_unsendable();
                    }
                    self.predict.reconcile(
                        &own,
                        header.last_executed_seq,
                        self.pieces.cols(),
                        &mut Occupants {
                            doors: self.card_doors,
                            table: &self.scatter_table,
                            haven: &self.haven,
                            harvested: &self.harvested,
                            cache: &mut self.slot_cache,
                        },
                    );
                }
                if delta {
                    Ingest::AppliedDelta
                } else {
                    Ingest::Applied
                }
            }
            Ok(Applied::More) => {
                // The rest of the tick's bodies: interpolation samples at
                // the tick they belong to, and nothing else — the clock,
                // the jitter estimate and the reconcile all ran on the
                // snapshot, and the own body is never in an overflow.
                if let Some(more) = self.view.newest_more() {
                    for e in more.entities() {
                        if e.id != self.player_id || self.spectating {
                            self.interp.push(more.tick, e);
                        }
                    }
                }
                Ingest::AppliedMore
            }
            Ok(Applied::Stale) => {
                self.snapshots_stale += 1;
                Ingest::Stale
            }
            Ok(Applied::NoBaseline) => {
                self.snapshots_no_baseline += 1;
                Ingest::NoBaseline
            }
            Err(_) => {
                self.decode_errors += 1;
                Ingest::Error
            }
        }
    }

    /// The float server tick remote entities render at: the server
    /// estimate minus the ADAPTIVE playout delay (netcode v2 S5). The
    /// delay starts at `sim_core::limits::INTERP_DELAY_TICKS` — still the
    /// one home of the default, which is what the interp-delay pin in
    /// `tests/interp_capacity.rs` now checks — and breathes between the
    /// rails with measured jitter.
    pub fn render_tick(&self) -> f64 {
        self.clock.server_est - self.playout_ticks
    }

    /// Ticks until the town protects you again after you attacked someone
    /// (`sim_core::combat::HOSTILE_TICKS`), 0 when it already does.
    pub fn hostile_left(&self) -> u32 {
        if self.hostile_until == 0 {
            return 0;
        }
        let now = self.clock.server_est.max(0.0) as u64 as u32;
        (self.hostile_until.wrapping_sub(now) as i32).max(0) as u32
    }

    /// THE GATE's respawn point for the death screen: `None` while it is
    /// locked (you have not been to the town), else the ticks until it is
    /// free — 0 when it is.
    pub fn gate_spawn_left(&self) -> Option<u32> {
        if self.gate_spawn_at == 0 {
            return None;
        }
        let now = self.clock.server_est.max(0.0) as u64 as u32;
        Some((self.gate_spawn_at.wrapping_sub(now) as i32).max(0) as u32)
    }

    /// The current playout delay in ticks (HUD, and S5b reports it to the
    /// server so lag-comp favour prices the delay actually in use).
    pub fn playout_ticks(&self) -> f64 {
        self.playout_ticks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{
        encode_event_catalog, encode_event_craft_done, encode_event_gather, encode_event_inv,
        encode_event_move_refused, encode_event_moved, encode_event_slot_change,
        encode_event_slot_sync, InvSlot, ItemRow, MAX_EVENT_MSG_BYTES,
    };

    fn core() -> ClientCore {
        ClientCore::new(1, 0x107, 0)
    }

    /// A teammate's marks (v157) replace the set before, an empty set clears
    /// theirs, your own never land, and a mate who leaves the team takes
    /// theirs off the map with the next team view.
    #[test]
    fn team_pins_follow_the_team() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (me, a, b) = (0x107, 0x208, 0x309);
        let member = |id| protocol::TeamMember {
            id,
            ..Default::default()
        };
        let view = |ids: &[u32]| {
            let mut v = protocol::TeamView::NONE;
            v.leader = ids[0];
            for (i, &id) in ids.iter().enumerate() {
                v.members[i] = member(id);
            }
            v.count = ids.len() as u8;
            v
        };
        let send = |c: &mut ClientCore, buf: &mut [u8], from: u32, labels: &[&str]| {
            let mut set = protocol::PinSet::NONE;
            for (i, l) in labels.iter().enumerate() {
                set.push(protocol::WirePin::new(100 + i as u16, 200, 1, 0, l).unwrap());
            }
            let len = protocol::encode_event_team_pins(from, &set, buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        };
        let len = protocol::encode_event_team(&view(&[me, a, b]), &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let labels = |c: &ClientCore| -> Vec<(u32, Vec<String>)> {
            c.team_pins()
                .map(|(id, s)| (id, s.pins().iter().map(|p| p.label().into()).collect()))
                .collect()
        };
        let gen = c.team_pins_gen;
        send(&mut c, &mut buf, a, &["RAID", "LOOT"]);
        send(&mut c, &mut buf, b, &["HOME"]);
        send(&mut c, &mut buf, me, &["MINE"]);
        assert_ne!(c.team_pins_gen, gen, "a mate's set must redraw");
        assert_eq!(
            labels(&c),
            vec![
                (a, vec!["RAID".into(), "LOOT".into()]),
                (b, vec!["HOME".into()])
            ],
            "never your own"
        );
        // A new set replaces the old one, and an empty one clears it.
        send(&mut c, &mut buf, a, &["MEET"]);
        send(&mut c, &mut buf, b, &[]);
        assert_eq!(labels(&c), vec![(a, vec!["MEET".into()])]);
        // B sends again, then A leaves: the next view takes A's marks away.
        send(&mut c, &mut buf, b, &["HOME"]);
        let gen = c.team_pins_gen;
        let len = protocol::encode_event_team(&view(&[me, b]), &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_ne!(c.team_pins_gen, gen, "a mate leaving must redraw");
        assert_eq!(labels(&c), vec![(b, vec!["HOME".into()])]);
        // A set from somebody the view has not caught up with is held, and
        // shown once they are on it.
        send(&mut c, &mut buf, a, &["BACK"]);
        assert_eq!(labels(&c).len(), 1, "not shown off the team");
        let len = protocol::encode_event_team(&view(&[me, b, a]), &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(labels(&c).len(), 2, "shown once they join");
        // Leaving the team clears everybody's.
        let len = protocol::encode_event_team(&protocol::TeamView::NONE, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.team_pins().count(), 0);
    }

    /// A placement is drawn from the click until the server answers: its
    /// broadcast settles it, a refusal takes the oldest, the clock the rest.
    #[test]
    fn a_predicted_piece_lives_until_the_server_answers() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let at = |cx: u16| PieceRec {
            cx,
            cz: 9,
            ..PieceRec::default()
        };
        c.predict_place(at(1));
        c.predict_place(at(2));
        c.predict_place(at(1)); // the same address again replaces, not stacks
        assert_eq!(c.pending_pieces(), &[at(2), at(1)]);
        let gen = c.pending_pieces_gen();
        let len =
            protocol::encode_event_piece_placed(&at(1), &sim_core::frame::Frame::ZERO, &mut buf)
                .unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.pending_pieces(), &[at(2)]);
        assert_ne!(c.pending_pieces_gen(), gen, "a settle must redraw");
        let len = protocol::encode_event_build_refused(1, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(c.pending_pieces().is_empty());
        c.predict_place(at(3));
        // Frame-sized steps: one `advance` claims at most `MAX_FRAME_MS`.
        let mut waited = 0.0;
        while waited + 100.0 < PENDING_PIECE_MS {
            c.advance(100.0);
            waited += 100.0;
        }
        assert_eq!(c.pending_pieces(), &[at(3)]);
        c.advance(100.0);
        assert!(c.pending_pieces().is_empty(), "nobody answered, so it goes");
        for cx in 0..PENDING_PIECES as u16 + 2 {
            c.predict_place(at(cx));
        }
        assert_eq!(c.pending_pieces().len(), PENDING_PIECES);
        assert_eq!(c.pending_pieces()[0], at(2), "the oldest make room");
    }

    /// Rounds live on each gun's own stack: the level the shard last
    /// stated is the gun in the slot it was stated for, and a second gun of
    /// the same kind reads its own.
    #[test]
    fn a_second_gun_of_a_kind_reads_its_own_rounds() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let rifle = |loaded| ItemStack {
            item: 3,
            count: 1,
            data: sim_core::combat::GunState {
                loaded,
                ..sim_core::combat::GunState::NONE
            }
            .data(),
            ..ItemStack::EMPTY
        };
        c.inv[0] = rifle(30);
        c.inv[1] = rifle(0);
        c.set_input(0, 0, 0, 0, 0, 0);
        let len = protocol::encode_event_reload(30, 30, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.mag(), (30, 30));
        c.set_input(0, 0, 0, 0, 0, 1);
        assert_eq!(c.mag(), (0, 30), "the empty one is empty");
        c.set_input(0, 0, 0, 0, 0, 0);
        assert_eq!(c.mag(), (30, 30), "and back");
    }

    /// An agent's mark answers for the full id it was sent for: the next
    /// tenant of the same slot (a new generation) is not an agent because
    /// its predecessor was, and a mark redraws names.
    #[test]
    fn an_agent_mark_belongs_to_one_tenancy_of_a_slot() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let agent = protocol::player_id(3, 5);
        assert!(!c.is_agent(agent));
        let gen = c.tags_gen;
        let len = protocol::encode_event_agent(agent, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(c.is_agent(agent));
        assert_ne!(c.tags_gen, gen, "a mark must redraw names");
        assert!(
            !c.is_agent(protocol::player_id(4, 5)),
            "the slot's next tenant"
        );
        assert!(!c.is_agent(protocol::player_id(3, 6)), "the next slot");
        assert!(!c.is_agent(0));
    }

    /// The playout delay breathes with measured jitter and never leaves
    /// its rails (netcode v2 S5): a smooth link settles it on the floor,
    /// a tick of jitter buys two ticks of buffer above it, and the slew
    /// takes seconds — a slide beneath notice — not a frame.
    #[test]
    fn the_playout_delay_slews_between_its_rails() {
        let mut c = core();
        assert!(
            (c.playout_ticks() - 4.0).abs() < 1e-9,
            "starts at the shipped INTERP_DELAY_TICKS default"
        );
        // A clean link: jitter 0, target = floor. Ten seconds of frames.
        for _ in 0..600 {
            c.advance(1000.0 / 60.0);
        }
        assert!(
            (c.playout_ticks() - f64::from(sim_core::limits::PLAYOUT_MIN_TICKS)).abs() < 0.05,
            "smooth link must settle on the floor, at {}",
            c.playout_ticks()
        );
        // One tick of measured jitter: floor + two jitters = 4 ticks.
        c.jitter_ms = clock::TICK_MS;
        for _ in 0..600 {
            c.advance(1000.0 / 60.0);
        }
        assert!(
            (c.playout_ticks() - 4.0).abs() < 0.05,
            "a tick of jitter buys two of buffer, at {}",
            c.playout_ticks()
        );
        // Absurd jitter pins at the ceiling, not beyond it.
        c.jitter_ms = 1_000.0;
        for _ in 0..1200 {
            c.advance(1000.0 / 60.0);
        }
        assert!(
            (c.playout_ticks() - f64::from(sim_core::limits::PLAYOUT_MAX_TICKS)).abs() < 0.05,
            "the ceiling binds, at {}",
            c.playout_ticks()
        );
        // And the slew is a rate: one frame moves it imperceptibly.
        c.jitter_ms = 0.0;
        let before = c.playout_ticks();
        c.advance(1000.0 / 60.0);
        assert!(
            (before - c.playout_ticks()).abs() < 0.01,
            "a single frame slid the world by a visible amount"
        );
    }

    /// **A frame time below zero is survivable, and before 2026-09-11 it was a
    /// panic.** Found by opening the browser page, which is the only place it
    /// occurs: `requestAnimationFrame` hands the callback the timestamp of the
    /// frame's *start*, which can precede a `performance.now()` read taken
    /// moments before it, so `now - last` is routinely negative on the first
    /// frame. Every native caller derives `dt` from a monotonic clock, so no
    /// gate in this repo could have produced one.
    ///
    /// The panic was not in the clock — `ClientClock::advance` has always
    /// clamped — it was in this function spending the raw value first, on
    /// `max_step = PLAYOUT_SLEW_PER_S * dt_ms / 1000.0` used as
    /// `clamp(-max_step, max_step)`. Negative `max_step` is `min > max`, which
    /// `f64::clamp` panics on, and a panic in wasm is the whole module gone:
    /// the page reported a completed join and then froze forever.
    ///
    /// Proven red under reverting `clock::sane_dt` in `advance` — it aborts the
    /// test binary rather than failing it, which is the shape of the defect.
    #[test]
    fn a_frame_time_below_zero_is_survived_rather_than_panicked_on() {
        let mut c = ClientCore::new(1, 1, 100);
        for _ in 0..120 {
            c.advance(1000.0 / 60.0);
        }
        let settled = c.playout_ticks();
        let clock_before = c.render_tick();

        // The browser's first frame, as measured: about six milliseconds of
        // rAF timestamp arriving before the `performance.now()` beside it.
        let steps = c.advance(-5.85);
        assert_eq!(steps, 0, "time that did not pass buys no sim steps");
        assert!(
            (c.playout_ticks() - settled).abs() < 1e-9,
            "a negative frame must not slew the playout delay"
        );
        assert!(
            c.render_tick() >= clock_before,
            "the render clock must never run backwards: {} -> {}",
            clock_before,
            c.render_tick()
        );

        // NaN is the other value `clamp` refuses, and it would poison `now_ms`
        // permanently rather than for one frame.
        let steps = c.advance(f64::NAN);
        assert_eq!(steps, 0);
        assert!(
            c.render_tick().is_finite(),
            "a NaN frame poisoned the clock"
        );

        // And the client still works afterwards, which is the point: the bad
        // frame is discarded, not fatal.
        let steps = c.advance(1000.0 / 30.0);
        assert_eq!(steps, 1, "a normal frame after a bad one still ticks");
    }

    /// Every `APPLIED_*` flag of word 0, in bit order. A new flag added
    /// without a row here fails the completeness assert below rather than
    /// silently landing on a bit that is already spoken for.
    const APPLIED_LO: [u32; 31] = [
        APPLIED_INV,
        APPLIED_SLOTS,
        APPLIED_RESET,
        APPLIED_TOAST,
        APPLIED_CATALOG,
        APPLIED_MARK,
        APPLIED_CRAFT_Q,
        APPLIED_CRAFT_DONE,
        APPLIED_CRAFT_REFUSED,
        APPLIED_RECIPES,
        APPLIED_PIECES,
        APPLIED_PIECE_RESET,
        APPLIED_BUILD_REFUSED,
        APPLIED_PIECE_DEFS,
        APPLIED_DEPLOYS,
        APPLIED_DEPLOY_RESET,
        APPLIED_DEPLOY_REFUSED,
        APPLIED_DEPLOY_DEFS,
        APPLIED_STOCK,
        APPLIED_PIECE_REMOVED,
        APPLIED_DEPLOY_REMOVED,
        APPLIED_CHAT,
        APPLIED_HEALTH,
        APPLIED_HIT,
        APPLIED_DEATH,
        APPLIED_BAGS,
        APPLIED_STRUCT_HIT,
        APPLIED_VITALS,
        APPLIED_CONSUME,
        APPLIED_DRANK,
        APPLIED_RESPAWN,
    ];

    /// Word 1. One flag today; the list is here so the thirty-fourth is a
    /// row and an assert, not a rediscovery.
    const APPLIED_HI: [u32; 1] = [APPLIED2_MOVE];

    /// The gate on the trap that put `APPLIED_MOVE` on the error bit.
    ///
    /// The defect was invisible to every wall the repo has: two crates,
    /// two `pub const … = 1 << 31`, one shared return channel, and each
    /// half correct on its own. What catches it is not a type and not a
    /// golden — it is the claim that the word is **exactly** full, so the
    /// next flag written as `1 << 31` collides with a value asserted here
    /// and the next one written as `1 << 32` does not compile.
    #[test]
    fn applied_word_is_full_and_bit_31_is_the_error_sentinel() {
        // Distinct, single-bit, and none of them the sentinel.
        let mut seen = 0u32;
        for (i, &f) in APPLIED_LO.iter().enumerate() {
            assert_eq!(f.count_ones(), 1, "APPLIED_LO[{i}] is not one bit");
            assert_eq!(seen & f, 0, "APPLIED_LO[{i}] collides with an earlier flag");
            assert_eq!(f & STREAM_ERR, 0, "APPLIED_LO[{i}] is the error sentinel");
            assert_eq!(f, 1 << i, "APPLIED_LO[{i}] is out of bit order");
            seen |= f;
        }
        // Exactly full: bits 0..30 all spent, bit 31 untouched. Both
        // halves matter — the first says there is no free bit for a
        // thirty-second lo flag, the second says the sentinel is clear.
        assert_eq!(seen, 0x7FFF_FFFF, "word 0 is not exactly bits 0..30");
        assert_eq!(STREAM_ERR, 1 << 31);
        assert_eq!(seen & STREAM_ERR, 0);
        assert_eq!(seen | STREAM_ERR, u32::MAX, "word 0 has an unclaimed bit");

        // Word 1 under the same discipline, with room to grow.
        let mut seen2 = 0u32;
        for (i, &f) in APPLIED_HI.iter().enumerate() {
            assert_eq!(f.count_ones(), 1, "APPLIED_HI[{i}] is not one bit");
            assert_eq!(
                seen2 & f,
                0,
                "APPLIED_HI[{i}] collides with an earlier flag"
            );
            assert_eq!(f, 1 << i, "APPLIED_HI[{i}] is out of bit order");
            seen2 |= f;
        }
        assert_eq!(seen2, (1 << APPLIED_HI.len()) - 1);
    }

    /// The behaviour the collision broke: a move verdict must not read as
    /// a stream error, and it must not cost the caller the rest of the
    /// message pump. Both directions, because both set the flag.
    #[test]
    fn a_move_verdict_is_never_the_error_bit() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        // A landed move: from (kind 1, slot 9) to (kind 0, slot 22),
        // 7 of item 5 — every field distinct from every other.
        let len = encode_event_moved(1, 9, 0, 22, 7, 5, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(flags & STREAM_ERR, 0, "a move read as a decode error");
        assert_eq!(c.applied2(), APPLIED2_MOVE);
        assert_eq!(c.last_move_refused, 0);
        assert_eq!(c.last_move_count, (7 << 16) | 5);

        // A refusal, same rule.
        let len = encode_event_move_refused(4, 0, 11, 1, 26, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(flags & STREAM_ERR, 0, "a refusal read as a decode error");
        assert_eq!(c.applied2(), APPLIED2_MOVE);
        assert_eq!(c.last_move_refused, 4);

        // And word 1 describes one message: the next event clears it, so
        // an unconditional read cannot mistake the refusal above for a
        // verdict on a drag that has not been answered yet.
        let len = encode_event_gather(3, 7, 0, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(flags, APPLIED_TOAST);
        assert_eq!(c.applied2(), 0, "a stale move verdict outlived its message");

        // A decode failure leaves nothing behind either.
        assert!(c.on_stream(&[0xFF, 0xFF, 0xFF]).is_err());
        assert_eq!(c.applied2(), 0);
    }

    #[test]
    fn stream_applies_inventory_and_toasts() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_gather(3, 7, 0, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_TOAST);
        // A full pack (added 0) is still not a toast — `+0 × Wood` was
        // never the right line — but it is no longer *nothing*: it is a
        // spill, on word 1, and the item and amount survive for the HUD.
        let len = encode_event_gather(3, 0, 6, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), 0, "a spill toasted");
        assert_eq!(c.applied2(), APPLIED2_SPILL);
        let slots = [InvSlot {
            slot: 4,
            stack: ItemStack {
                item: 3,
                count: 21,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        }];
        let len = encode_event_inv(&slots, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_INV);
        assert_eq!(
            c.inv[4],
            ItemStack {
                item: 3,
                count: 21,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            }
        );
        assert_eq!(c.pop_toast(), Some((3, 7)));
        assert_eq!(c.pop_toast(), None);
        // The whiff went here instead, and carries which item it was.
        assert_eq!(c.pop_spill(), Some((3, 6)));
        assert_eq!(c.pop_spill(), None);
    }

    /// A partial spill (wire v102) is one event with both halves: what fit
    /// is a `+N` toast and what did not is a spill line with its count, so
    /// neither half eats the other. Same for a craft that half fits.
    #[test]
    fn a_partial_spill_toasts_what_fit_and_spills_the_rest() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_gather(5, 4, 21, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_TOAST);
        assert_eq!(c.applied2(), APPLIED2_SPILL, "the rest went unsaid");
        assert_eq!(c.pop_toast(), Some((5, 4)));
        assert_eq!(c.pop_spill(), Some((5, 21)));

        let len = encode_event_craft_done(8, 1, 1, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CRAFT_DONE);
        assert_eq!(c.applied2(), APPLIED2_SPILL);
        assert_eq!(c.pop_craft_toast(), Some((8, 1)));
        assert_eq!(c.pop_spill(), Some((8, 1)));
        assert_eq!(c.pop_spill(), None);
    }

    /// The gap this closes, stated as the two lines a player used to read.
    ///
    /// A full pack made gathering say *nothing at all* (the arm dropped the
    /// event on an `if added > 0`) and made crafting say something worse —
    /// `crafted 0 × …`, which reads as a failed craft for an item that in
    /// fact succeeded and is lying on the ground. Both now land on one ring
    /// the HUD turns into a sentence, and neither leaves a toast behind for
    /// the HUD to format a zero out of.
    #[test]
    fn a_full_pack_spills_from_both_producers_and_toasts_from_neither() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        let len = encode_event_gather(11, 0, 30, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap() & APPLIED_TOAST, 0);
        assert_eq!(c.applied2(), APPLIED2_SPILL);

        let len = encode_event_craft_done(12, 0, 2, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(
            flags & APPLIED_CRAFT_DONE,
            0,
            "a spilled craft still buffered a `crafted 0 × …` toast"
        );
        assert_eq!(c.applied2(), APPLIED2_SPILL);

        assert_eq!(c.pop_toast(), None, "a spill leaked into the gather ring");
        assert_eq!(
            c.pop_craft_toast(),
            None,
            "a spill leaked into the craft ring"
        );
        assert_eq!(c.pop_spill(), Some((11, 30)));
        assert_eq!(c.pop_spill(), Some((12, 2)));
        assert_eq!(c.pop_spill(), None);
    }

    /// The ring is cosmetic and bounded, so it drops oldest like its
    /// siblings rather than growing or refusing.
    #[test]
    fn spill_ring_drops_oldest() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for i in 0..(TOAST_RING + 2) {
            let len = encode_event_gather(i as u16, 0, 1, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        }
        // The first two fell off the front; the rest survive in order.
        for i in 2..(TOAST_RING + 2) {
            assert_eq!(c.pop_spill(), Some((i as u16, 1)));
        }
        assert_eq!(c.pop_spill(), None);
    }

    /// §0eat's remaining half, proven RED on the shape it replaced before
    /// the rings landed: `last_eat` / `last_eat_refused` were fields plus
    /// one bit, so two consume answers in one drain window collapsed —
    /// `Consumed` zeroed the reason and `ConsumeRefused` overwrote it. One
    /// frame reaches that from the keyboard: `KeyJ` and `KeyH` are two
    /// independent `just_pressed` checks in one system, and one
    /// `World::tick` answers both. Run against the field pair (2026-08-15),
    /// the land-then-refuse half failed "the landed eat vanished under the
    /// refusal"; refuse-then-land lost the refusal the same way.
    #[test]
    fn two_consume_answers_in_one_drain_window_both_surface() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        // The ugly order: the eat lands, then the drink is refused, both
        // inside one drain window. The field pair told the player "no
        // water within reach" while the bandage was gone and its heal
        // ramp running.
        let mut c = core();
        let len = protocol::encode_event_consumed(9, 2, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CONSUME);
        let len = protocol::encode_event_consume_refused(3, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CONSUME);
        assert_eq!(
            c.pop_consume_toast(),
            Some((9, 2)),
            "the landed eat vanished under the refusal"
        );
        assert_eq!(
            c.pop_consume_refusal(),
            Some(3),
            "the refusal vanished under the landed eat"
        );
        assert_eq!(c.pop_consume_toast(), None);
        assert_eq!(c.pop_consume_refusal(), None);

        // The reverse order lost the refusal outright on the field pair.
        let mut c = core();
        let len = protocol::encode_event_consume_refused(3, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let len = protocol::encode_event_consumed(9, 2, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.pop_consume_refusal(), Some(3));
        assert_eq!(c.pop_consume_toast(), Some((9, 2)));
    }

    /// Wall 4 on the two consume rings: bounded, drop-oldest, and each
    /// stays in arrival order past its cap.
    #[test]
    fn consume_rings_drop_oldest() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for i in 0..(TOAST_RING + 2) as u16 {
            let len = protocol::encode_event_consumed(i, 1, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        }
        for i in 2..(TOAST_RING + 2) as u16 {
            assert_eq!(c.pop_consume_toast(), Some((i, 1)), "oldest-first broke");
        }
        assert_eq!(c.pop_consume_toast(), None);

        // The refusal ring under the same rule. Codes cycle inside the
        // sim's own ledger (1..=REFUSE_C_MAX): the encoder range-checks
        // both ends now, so a test that invented codes above the ledger
        // to tell slots apart would no longer encode at all.
        for i in 0..(REFUSAL_RING + 2) as u8 {
            let code = (i % sim_core::survival::REFUSE_C_MAX as u8) + 1;
            let len = protocol::encode_event_consume_refused(code, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        }
        for i in 2..(REFUSAL_RING + 2) as u8 {
            let code = (i % sim_core::survival::REFUSE_C_MAX as u8) + 1;
            assert_eq!(c.pop_consume_refusal(), Some(code), "oldest-first broke");
        }
        assert_eq!(c.pop_consume_refusal(), None);
    }

    #[test]
    fn toast_ring_drops_oldest() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for i in 0..TOAST_RING as u16 + 2 {
            let len = encode_event_gather(i, 1, 0, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        }
        assert_eq!(c.pop_toast(), Some((2, 1)), "two oldest dropped");
    }

    #[test]
    fn node_stages_crumble_live_and_clear_when_the_slot_breaks() {
        use protocol::encode_event_node_stage;
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (a, b) = (cell_key(10, 20), cell_key(11, 21));
        // The join walk says what was already so: drawn, but no burst.
        let len = encode_event_node_stage(false, &[(10, 20, 2)], &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_SLOTS);
        assert_eq!(c.harvested.stage(a), 2);
        assert_eq!(c.pop_crumble(), None);
        // A live crumble is both.
        let len = encode_event_node_stage(true, &[(11, 21, 3)], &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.harvested.stage(b), 3);
        assert_eq!(c.harvested.stage(a), 2, "a neighbour's bits are its own");
        assert_eq!(c.pop_crumble(), Some((b, 3)));
        // The break clears the stage and is a crumble past the last one.
        let len = encode_event_slot_change(true, 11, 21, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.harvested.stage(b), 0);
        assert_eq!(c.pop_crumble(), Some((b, sim_core::gather::ORE_STAGES)));
        // And a respawn stands it back up whole.
        let len = encode_event_slot_change(false, 10, 20, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.harvested.stage(a), 0);
    }

    #[test]
    fn stream_tracks_the_harvested_set() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_slot_change(true, 10, 20, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_SLOTS);
        assert!(c.harvested.contains(cell_key(10, 20)));
        assert_eq!(c.slot_changes(), &[(cell_key(10, 20), true)]);

        let len = encode_event_slot_change(false, 10, 20, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(!c.harvested.contains(cell_key(10, 20)));
        assert_eq!(c.slot_changes(), &[(cell_key(10, 20), false)]);

        // Sync with reset replaces whatever the client believed.
        let len = encode_event_slot_change(true, 1, 1, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let len = encode_event_slot_sync(true, &[(2, 2), (3, 3)], 0b10, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(flags, APPLIED_SLOTS | APPLIED_RESET);
        assert!(!c.harvested.contains(cell_key(1, 1)));
        assert!(c.harvested.contains(cell_key(2, 2)));
        assert!(c.harvested.contains(cell_key(3, 3)));
        assert_eq!(c.harvested.len(), 2);
        // The sync's grubbed bit is the second cell's.
        assert!(!c.harvested.grubbed(cell_key(2, 2)));
        assert!(c.harvested.grubbed(cell_key(3, 3)));

        // A non-reset batch adds; duplicates stay single entries.
        let len = encode_event_slot_sync(false, &[(2, 2), (4, 4)], 0, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_SLOTS);
        assert_eq!(c.harvested.len(), 3);

        // A grub takes the stump, the slot stays felled, and a respawn
        // forgets the grub with the harvest.
        use sim_core::occupy::Harvested;
        assert!(c.harvested.stump_standing(4, 4));
        let len = protocol::encode_event_stump_grubbed(4, 4, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_SLOTS);
        assert!(c.harvested.contains(cell_key(4, 4)));
        assert!(!c.harvested.stump_standing(4, 4));
        let len = encode_event_slot_change(false, 4, 4, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(!c.harvested.grubbed(cell_key(4, 4)));
        let len = encode_event_slot_change(true, 4, 4, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(
            c.harvested.stump_standing(4, 4),
            "a fresh fell leaves a stump"
        );
    }

    #[test]
    fn weak_mark_sets_moves_and_clears_with_its_node() {
        use protocol::encode_event_weak_mark;
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        assert_eq!(c.mark_cell, NO_CELL);

        let len = encode_event_weak_mark(10, 20, 0x40, false, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_MARK);
        assert_eq!(
            (c.mark_cell, c.mark8, c.mark_weak_hit),
            (cell_key(10, 20), 0x40, false)
        );

        // The mark moves with the next landed hit (weak this time).
        let len = encode_event_weak_mark(10, 20, 0x9C, true, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!((c.mark8, c.mark_weak_hit), (0x9C, true));

        // Another node's harvest leaves it; its own clears it.
        let len = encode_event_slot_change(true, 11, 21, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_SLOTS);
        assert_eq!(c.mark_cell, cell_key(10, 20));
        let len = encode_event_slot_change(true, 10, 20, &mut buf).unwrap();
        assert_eq!(
            c.on_stream(&buf[..len]).unwrap(),
            APPLIED_SLOTS | APPLIED_MARK
        );
        assert_eq!(c.mark_cell, NO_CELL);

        // A sync reset clears whatever mark survived.
        let len = encode_event_weak_mark(3, 4, 0x11, false, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let len = encode_event_slot_sync(true, &[], 0, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_ne!(flags & APPLIED_MARK, 0);
        assert_eq!(c.mark_cell, NO_CELL);
    }

    /// The research drip installs the table's paper and its wait with the
    /// rows (wire v73, research table v1) — the two numbers
    /// `research::blueprint_target` and the table panel's clock read. Before
    /// the drip nothing is paper, so no stack is misnamed as a blueprint
    /// while the tables arrive.
    #[test]
    fn research_rows_carry_the_paper_and_the_wait() {
        use protocol::encode_event_research_rows;

        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        assert_eq!(
            c.research.blueprint,
            sim_core::gather::NO_ITEM,
            "nothing is paper before the drip"
        );
        let rc = sim_core::research::ResearchContent::probe_fixture();
        let (len, _) = encode_event_research_rows(&rc, 0, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_RECIPES);
        assert_eq!(
            (
                c.research.blueprint,
                c.research.table_ticks,
                c.research.coin
            ),
            (rc.blueprint, rc.table_ticks, rc.coin),
            "the header's three numbers land where the sim keeps them"
        );
    }

    #[test]
    fn stream_tracks_craft_queue_recipes_and_toasts() {
        use protocol::{
            encode_event_craft_done, encode_event_craft_q, encode_event_craft_refused,
            encode_event_recipes,
        };
        use sim_core::craft::CraftJob;

        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        // Recipes drip in and land at their table rows.
        let cc = CraftContent::probe_fixture();
        let (len, took) = encode_event_recipes(&cc, 0, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_RECIPES);
        assert_eq!((c.recipes.recipe_count, c.recipes_have), (3, took as u16));
        assert_eq!(c.recipes.recipes[1], cc.recipes[1]);
        assert_eq!(c.recipes.repair_pct, cc.repair_pct, "the repair price");

        // The queue announce replaces the whole view.
        let jobs = [
            CraftJob {
                recipe: 1,
                remaining: 2,
                skin: 0,
            },
            CraftJob {
                recipe: 0,
                remaining: 5,
                skin: 0,
            },
        ];
        let len = encode_event_craft_q(&jobs, 90, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CRAFT_Q);
        assert_eq!(c.jobs_count, 2);
        assert_eq!(c.jobs[0], (1, 2));
        assert_eq!(c.craft_eta_ticks, 90);
        let len = encode_event_craft_q(&[], 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.jobs_count, 0, "empty announce clears the queue");

        // Done toasts and refusals ride their own rings.
        let len = encode_event_craft_done(3, 2, 0, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CRAFT_DONE);
        assert_eq!(c.pop_craft_toast(), Some((3, 2)));
        assert_eq!(c.pop_craft_toast(), None);
        assert_eq!(c.pop_toast(), None, "craft toast never leaks into gather's");
        let len = encode_event_craft_refused(4, &mut buf).unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CRAFT_REFUSED);
        assert_eq!(c.pop_craft_refusal(), Some(4));
        assert_eq!(c.pop_craft_refusal(), None);
    }

    #[test]
    fn stream_fills_the_catalog_and_counts_errors() {
        let mut c = core();
        let mut cat = ItemCatalog::EMPTY;
        cat.count = 3;
        cat.set(0, b"Wood", ItemRow::EMPTY).unwrap();
        cat.set(1, b"Stone", ItemRow::EMPTY).unwrap();
        cat.set(
            2,
            b"Cloth",
            ItemRow {
                cond_max: 12_000,
                ..ItemRow::EMPTY
            },
        )
        .unwrap();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        assert_eq!(took, 3);
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_CATALOG);
        assert_eq!(c.catalog.count, 3);
        assert_eq!(c.catalog.name(1), b"Stone");
        assert_eq!(
            c.catalog.cond_max(2),
            12_000,
            "the ceiling column (wire v46) must land beside the name — \
             it is what pip_fraction divides by"
        );
        assert_eq!(c.catalog.cond_max(0), 0);
        assert_eq!(c.events_applied, 1);

        assert!(c.on_stream(&[0xFF, 0xFF, 0xFF]).is_err());
        assert_eq!(c.event_errors, 1);
    }

    /// A fire's warmth reaches the HUD (`NOW.md` §0wx item 3): the reach
    /// rides the deploy-def drip, and the client says "by a fire" only for
    /// a lit row that burns, within that reach and within a storey — the
    /// sim's `World::near_fire`, through the same `exposure::fire_reaches`.
    #[test]
    fn a_lit_fire_warms_within_its_reach_and_nothing_else_does() {
        use protocol::{encode_event_deploy_defs, encode_event_deploy_placed, encode_event_oven};
        use sim_core::deploy::DeployContent;

        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        // Probe fixture: row 4 is the campfire, row 6 the recycler.
        let dc = DeployContent::probe_fixture();
        let (len, _) = encode_event_deploy_defs(&dc, 450, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.heat_radius_cm, 450);
        let fire = DeployRec {
            cx: 341,
            cz: 682,
            row: 4,
            ..DeployRec::default()
        };
        let recycler = DeployRec {
            cx: 345,
            row: 6,
            ..fire
        };
        for rec in [fire, recycler] {
            let len = encode_event_deploy_placed(&rec, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        }
        let (fx, fz) = fire.xz();
        let fy = terrain::ground(1, c.haven(), fx, fz);
        assert!(!c.fire_warms(fx, fz, fy), "an unlit fire warms nobody");

        let light = |c: &mut ClientCore, rec: &DeployRec, lit: bool| {
            let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
            let len =
                encode_event_oven(rec.cx, rec.cz, rec.level, rec.loc, lit, 9, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
        };
        light(&mut c, &fire, true);
        assert!(c.fire_warms(fx, fz, fy), "standing in it");
        assert!(c.fire_warms(fx + 4.4, fz, fy), "inside 4.5 m");
        assert!(!c.fire_warms(fx + 4.6, fz, fy), "past the reach");
        assert!(!c.fire_warms(fx, fz, fy + 3.1), "a storey up is out of it");

        // A running recycler is lit and burns nothing.
        light(&mut c, &recycler, true);
        let (rx, rz) = recycler.xz();
        let ry = terrain::ground(1, c.haven(), rx, rz);
        assert!(!c.fire_warms(rx, rz, ry), "a recycler warms nobody");

        // Snuffed, it stops; and a shard whose fires warm nothing says so
        // on its next batch.
        light(&mut c, &fire, false);
        assert!(!c.fire_warms(fx, fz, fy), "out is out");
        light(&mut c, &fire, true);
        let (len, _) = encode_event_deploy_defs(&dc, 0, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(!c.fire_warms(fx, fz, fy), "a zero reach warms nothing");
    }

    /// The collision row the walks read keeps a shut door through every way
    /// its doorway is filed again: a re-sent record (an upgrade, a hammer
    /// flip) re-files it open, and a doorway that arrives after its door —
    /// the deploy walk and the piece walk race on a join — has nothing
    /// sealed it yet. The door at its address seals it each time.
    #[test]
    fn a_refiled_doorway_keeps_its_shut_door() {
        use protocol::{
            encode_event_deploy_defs, encode_event_deploy_placed, encode_event_piece_defs,
            encode_event_piece_placed,
        };
        use sim_core::build::{BuildContent, PieceRec, LOC_EDGE_XLO};
        use sim_core::deploy::DeployContent;

        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, _) =
            encode_event_piece_defs(&BuildContent::probe_fixture(), 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let (len, _) =
            encode_event_deploy_defs(&DeployContent::probe_fixture(), 0, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let (ox, oz) = (340u16, 680u16);
        let frame = sim_core::frame::Frame::new((ox as i32 * 300, oz as i32 * 300), 0, 0);
        // Probe fixtures: piece row 3 is the doorway, deploy row 2 the door.
        let doorway = |id: u32, cx: u16| PieceRec {
            id,
            cx,
            cz: 682,
            loc: LOC_EDGE_XLO,
            row: 3,
            hp: 1,
            sock: sim_core::sock::from_grid(ox, oz, cx, 682, LOC_EDGE_XLO).unwrap(),
            ..PieceRec::default()
        };
        let door = |cx: u16| DeployRec {
            cx,
            cz: 682,
            loc: LOC_EDGE_XLO,
            row: 2,
            ..DeployRec::default()
        };
        let row_shut = |c: &ClientCore, id: u32| {
            c.pieces
                .cols()
                .hulls()
                .find(sim_core::build::hull_key(id))
                .is_some_and(|h| h.shut)
        };
        let piece = |c: &mut ClientCore, rec: PieceRec| {
            let mut b = [0u8; MAX_EVENT_MSG_BYTES];
            let len = encode_event_piece_placed(&rec, &frame, &mut b).unwrap();
            c.on_stream(&b[..len]).unwrap();
        };
        let deploy = |c: &mut ClientCore, rec: DeployRec| {
            let mut b = [0u8; MAX_EVENT_MSG_BYTES];
            let len = encode_event_deploy_placed(&rec, &mut b).unwrap();
            c.on_stream(&b[..len]).unwrap();
        };

        // Doorway, then its door: sealed.
        piece(&mut c, doorway(5, 341));
        deploy(&mut c, door(341));
        assert!(row_shut(&c, 5), "a placed door seals its doorway's row");
        // The doorway's record again, its soft side flipped: still sealed.
        piece(
            &mut c,
            PieceRec {
                facing: 1,
                ..doorway(5, 341)
            },
        );
        assert!(row_shut(&c, 5), "a re-filed doorway keeps its shut door");

        // A door before its doorway: sealed when the doorway lands.
        deploy(&mut c, door(343));
        piece(&mut c, doorway(6, 343));
        assert!(row_shut(&c, 6), "a doorway after its door is sealed");
    }

    /// The predictor collides against the same closed doors the sim does,
    /// and the shut bit survives every path that rebuilds the derived
    /// index. A door the client renders shut but predicts through is the
    /// exact desync this test exists to catch.
    #[test]
    fn doors_seal_the_predictor_index_and_survive_a_rebuild() {
        use protocol::{
            encode_event_deploy_defs, encode_event_deploy_placed, encode_event_deploy_refused,
            encode_event_door, encode_event_piece_defs, encode_event_piece_placed,
            encode_event_removed,
        };
        use sim_core::build::{BuildContent, PieceRec, LOC_EDGE_XLO, SHAPE_DOORWAY};
        use sim_core::deploy::DeployContent;

        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (cx, cz, level) = (341u16, 682u16, 0u8);
        let shut = |c: &ClientCore| c.pieces.cols().get(cx, cz).shut_xlo & 1 != 0;

        // The doorway piece and the def tables the client needs to read
        // "row 2 is a door" (probe fixtures: piece row 3 is the doorway,
        // deploy row 2 the door).
        let bc = BuildContent::probe_fixture();
        let (len, _) = encode_event_piece_defs(&bc, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let dc = DeployContent::probe_fixture();
        let (len, _) = encode_event_deploy_defs(&dc, 0, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        let doorway = PieceRec {
            cx,
            cz,
            level,
            loc: LOC_EDGE_XLO,
            row: 3,
            ..PieceRec::default()
        };
        let len =
            encode_event_piece_placed(&doorway, &sim_core::frame::Frame::ZERO, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.piece_defs.pieces[3].shape, SHAPE_DOORWAY);
        assert!(!shut(&c), "an empty doorway is not sealed");

        // The door lands closed: the doorway seals.
        let door = DeployRec {
            cx,
            cz,
            level,
            loc: LOC_EDGE_XLO,
            row: 2,
            ..DeployRec::default()
        };
        let len = encode_event_deploy_placed(&door, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(shut(&c), "a placed door seals its doorway");

        // Opened, then closed again — the announcement is absolute, and
        // it carries the lock bit beside the leaf (lock v0, wire v8).
        let len = encode_event_door(
            cx,
            cz,
            level,
            LOC_EDGE_XLO,
            true,
            true,
            true,
            false,
            &mut buf,
        )
        .unwrap();
        assert_eq!(c.on_stream(&buf[..len]).unwrap(), APPLIED_DEPLOYS);
        assert!(!shut(&c), "an open door passes");
        assert!(c.deploy_changes()[0].open, "the renderer hears the state");
        assert!(
            c.deploy_changes()[0].locked,
            "the renderer hears the lock too"
        );
        let len = encode_event_door(
            cx,
            cz,
            level,
            LOC_EDGE_XLO,
            false,
            false,
            true,
            false,
            &mut buf,
        )
        .unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(shut(&c), "a reclosed door seals again");
        assert!(
            !c.deploys.entries()[0].locked,
            "an absolute announcement clears the lock as readily as it sets it"
        );

        // A later piece-def batch rebuilds the collision index from the
        // piece mirror alone; the door bits must go back on with it.
        let (len, _) = encode_event_piece_defs(&bc, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(shut(&c), "the defs rebuild dropped the door bit");

        // Your own door swings on input, not on the reply (NETCODE.md
        // §6.1): the predictor unseals immediately, and only one
        // prediction is outstanding at a time.
        assert_eq!(c.predict_door(cx, cz, level, LOC_EDGE_XLO), Some(true));
        assert!(!shut(&c), "the predicted open door still blocks the body");
        assert_eq!(
            c.predict_door(cx, cz, level, LOC_EDGE_XLO),
            None,
            "a second toggle must wait for the first to resolve"
        );
        // The announcement confirms it and frees the next prediction.
        let len = encode_event_door(
            cx,
            cz,
            level,
            LOC_EDGE_XLO,
            true,
            true,
            true,
            false,
            &mut buf,
        )
        .unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(!shut(&c));
        assert_eq!(c.predict_door(cx, cz, level, LOC_EDGE_XLO), Some(false));
        assert!(shut(&c), "the predicted close seals for the predictor");

        // A refusal instead rolls the prediction back to server truth —
        // and must say so with APPLIED_DEPLOYS, because the renderer
        // swung that leaf on the press and no announcement is coming
        // (the sim's state never moved, so there is nothing to announce).
        let len =
            encode_event_deploy_refused(sim_core::deploy::REFUSE_D_REACH as u8, &mut buf).unwrap();
        let flags = c.on_stream(&buf[..len]).unwrap();
        assert_eq!(
            flags & (APPLIED_DEPLOYS | APPLIED_DEPLOY_REFUSED),
            APPLIED_DEPLOYS | APPLIED_DEPLOY_REFUSED,
            "a rolled-back door must reach the renderer"
        );
        assert_eq!(
            c.deploy_changes().len(),
            1,
            "the rolled-back record must ride the change list"
        );
        assert!(
            c.deploy_changes()[0].open,
            "the change carries the state the sim never left"
        );
        assert!(!shut(&c), "a refused toggle must not leave the door shut");
        assert!(
            c.deploys.entries()[0].open,
            "the mirror kept the state the sim never left"
        );
        // Nothing is outstanding now, so the next press predicts again.
        assert_eq!(c.predict_door(cx, cz, level, LOC_EDGE_XLO), Some(false));
        assert!(
            c.deploys.entries()[0].locked,
            "predicting the leaf must not touch the lock"
        );
        let len = encode_event_door(
            cx,
            cz,
            level,
            LOC_EDGE_XLO,
            false,
            true,
            true,
            false,
            &mut buf,
        )
        .unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(shut(&c));

        // And the door going away unseals the doorway it was holding.
        let len = encode_event_removed(false, cx, cz, level, LOC_EDGE_XLO, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(!shut(&c), "a removed door leaves nothing sealed");
    }

    /// The own-bag join, whole: a `Death` naming this body arms the
    /// latch, the first `BagDropped` beside the dead predicted body is
    /// tagged, a stranger's bag farther away is not, a later neighbour
    /// bag cannot re-tag while the screen is still up, and the bag's own
    /// `BagRemoved` clears the tag. The wire carries no owner — this is
    /// the client-side join `own_bag`'s field doc states, gated end to
    /// end over real encoded events.
    #[test]
    fn the_own_bag_is_tagged_by_death_and_distance_and_cleared_by_removal() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        // A stranger's bag before any death: never tagged.
        let far = protocol::WireBag {
            id: 9,
            qx: 90_000,
            qy: 0,
            qz: 90_000,
            kind: 0,
        };
        let len = protocol::encode_event_bag_dropped(&far, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 0, "no death, no tag");

        // This body dies. The predicted body sits at the default origin,
        // so the death position is (0, 0).
        let len = protocol::encode_event_death(0x107, 5, 0, 0, 100, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert!(c.dead);

        // A bag beside the body (1 m off, inside OWN_BAG_NEAR_M): tagged.
        let near_q = (1.0 / POS_XZ_Q) as i32;
        let mine = protocol::WireBag {
            id: 11,
            qx: near_q,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let len = protocol::encode_event_bag_dropped(&mine, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 11, "the first drop beside the dead body is mine");

        // A neighbour dies on the same spot a moment later: the latch is
        // spent, the tag holds.
        let theirs = protocol::WireBag {
            id: 12,
            qx: 0,
            qy: 0,
            qz: near_q,
            kind: 0,
        };
        let len = protocol::encode_event_bag_dropped(&theirs, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 11, "a spent latch cannot re-tag");

        // Respawn does NOT clear it — walking back is the point.
        let len = protocol::encode_event_respawn(false, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 11, "the tag outlives the death screen");

        // The bag's own removal does.
        let len = protocol::encode_event_bag_removed(11, 1, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 0, "a removed bag is nobody's mark");
    }

    /// The distance half alone: a death whose only bag lands beyond
    /// `OWN_BAG_NEAR_M` tags nothing — a stranger dying across the meadow
    /// in the same window is not this body's bag, and the latch stays
    /// armed for the drop that IS.
    #[test]
    fn a_far_bag_does_not_spend_the_own_bag_latch() {
        let mut c = core();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = protocol::encode_event_death(0x107, 5, 0, 0, 100, 0, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();

        let far_q = (8.0 / POS_XZ_Q) as i32; // 2x the join radius
        let theirs = protocol::WireBag {
            id: 21,
            qx: far_q,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let len = protocol::encode_event_bag_dropped(&theirs, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 0, "eight metres away is somebody else");

        // A carcass and a corpse at the body: neither is its pack.
        for kind in [1 + sim_core::mob::MOB_WOLF, protocol::BAG_KIND_BODY] {
            let carcass = protocol::WireBag {
                id: 30 + u32::from(kind),
                qx: 0,
                qy: 0,
                qz: 0,
                kind,
            };
            let len = protocol::encode_event_bag_dropped(&carcass, &mut buf).unwrap();
            c.on_stream(&buf[..len]).unwrap();
            assert_eq!(c.own_bag, 0, "kind {kind} is not a backpack");
        }

        let mine = protocol::WireBag {
            id: 22,
            qx: 0,
            qy: 0,
            qz: 0,
            kind: 0,
        };
        let len = protocol::encode_event_bag_dropped(&mine, &mut buf).unwrap();
        c.on_stream(&buf[..len]).unwrap();
        assert_eq!(c.own_bag, 22, "the latch waited for the drop at the body");
    }

    /// **A route planned on the client's ground goes round a piece.**
    /// `with_ground` lends the predictor's own collision index, so a wall in
    /// `pieces` must block the straight line and push the plan round its end.
    #[test]
    fn with_ground_plans_round_a_placed_wall() {
        use sim_core::build::{self, BUILD_CELL_M, LOC_EDGE_XLO, SHAPE_WALL};
        use sim_core::movement::{Body, POS_Y_Q};
        use sim_core::nav::{Nav, NavPath, Plan};

        const SEED: u64 = 7;
        let mut c = ClientCore::new(SEED, 1, 0);
        let mut nav = Box::new(Nav::new());
        // A flat patch with a clear straight line across it before the wall.
        let mut site = None;
        'search: for r in 0..96i32 {
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx.abs() != r && dz.abs() != r {
                        continue;
                    }
                    let (cx, cz) = (340 + dx, 340 + dz);
                    let flat = (-5..=5).all(|ez| {
                        (-5..=5).all(|ex| {
                            let x = ((cx + ex) as f32 + 0.5) * BUILD_CELL_M;
                            let z = ((cz + ez) as f32 + 0.5) * BUILD_CELL_M;
                            build::foundation_terrain_ok(SEED, &c.haven, x, z)
                        })
                    });
                    if !flat {
                        continue;
                    }
                    let wall_x = cx as f32 * BUILD_CELL_M;
                    let z = (cz as f32 + 0.5) * BUILD_CELL_M;
                    let y = Body::at(SEED, &c.haven, wall_x - 6.0, z).qy as f32 * POS_Y_Q;
                    if c.with_ground(|g| nav.clear_line(g, wall_x - 6.0, y, z, wall_x + 6.0, z)) {
                        site = Some((cx as u16, cz as u16, y));
                        break 'search;
                    }
                }
            }
        }
        let (cx, cz, y) = site.expect("seed 7 has an open flat patch near the centre");
        // Nine walls, each on its own ground (a grid building of one), as
        // the server would send them.
        c.piece_defs = BuildContent::probe_fixture();
        c.piece_defs_have = c.piece_defs.piece_count;
        assert_eq!(c.piece_defs.pieces[1].shape, SHAPE_WALL);
        for k in 0..9u16 {
            let wz = cz + k - 4;
            let frame = build::grid_frame(SEED, &c.haven, cx, wz);
            let rec = PieceRec {
                cx,
                cz: wz,
                loc: LOC_EDGE_XLO,
                row: 1,
                id: 10 + k as u32,
                bld: k,
                sock: sim_core::sock::from_grid(cx, wz, cx, wz, LOC_EDGE_XLO).unwrap(),
                ..PieceRec::default()
            };
            assert!(c
                .pieces
                .insert(rec, frame, &c.piece_defs, c.piece_defs_have));
        }
        let wall_x = cx as f32 * BUILD_CELL_M;
        let z = (cz as f32 + 0.5) * BUILD_CELL_M;
        let (sx, gx) = (wall_x - 6.0, wall_x + 6.0);
        let mut path = NavPath::default();
        let plan = c.with_ground(|g| {
            assert!(
                !nav.clear_line(g, sx, y, z, gx, z),
                "the placed wall must block the straight line"
            );
            nav.plan(g, sx, y, z, gx, z, 80, &mut path)
        });
        assert_eq!(plan, Plan::Found, "the route must reach the far side");
        let half = 4.5 * BUILD_CELL_M;
        let round = (0..path.len as usize).any(|i| {
            let pz = f32::from(path.cz[i]) + 0.5;
            (pz - z).abs() > half
        });
        assert!(round, "a corner must pass beyond the wall's end: {path:?}");
    }
}
