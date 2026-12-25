//! Per-client netcode state, owned by the sim thread. Fixed-capacity
//! everything; allocation only at construction (L2/L4).
//!
//! The baseline model (NETCODE.md §3, the Q3/Gaffer shape): the server
//! keeps a ring of the last `SENT_SNAPSHOT_RING` snapshots **as sent** and
//! deltas each client against the newest *acked* one — by its sent
//! content, never a folded view. An ack means the client applied that
//! snapshot (protocol doc), so both sides hold byte-identical baselines by
//! construction; anything shed from the baseline snapshot simply encodes
//! absolute. An ack outside the ring, a fresh join, and every bookkeeping
//! overflow all fall to the same zero-state path — recovery is not a
//! special case.

use crate::stats::{
    AIM_STALE_CEILING_TICKS, FAVOUR_DISAGREE_BAND_TICKS, FAVOUR_DISAGREE_PERSIST_TICKS,
    JITTER_K_WHOLE, PLAYOUT_BOUND_DECAY_TICKS, PLAYOUT_CLAIM_MARGIN_TICKS,
};
use protocol::{ActionMsg, ChatMsg, EntityState, Nudge};
use sim_core::craft::CraftJob;
use sim_core::gather::ItemStack;
use sim_core::input::{self, InputFrame};
use sim_core::inventory::{CONT_SELF, CONT_WEAR};
use sim_core::limits::{
    CRAFT_QUEUE, INPUT_BUFFER_CAP, INPUT_THROTTLE_DEPTH, INTERP_DELAY_TICKS, INV_SLOTS,
    MAX_INPUT_FRAMES, MAX_MOBS, MAX_PLAYERS, MAX_SNAPSHOT_ENTITIES, PENDING_REMOVALS_CAP,
    PLAYOUT_MAX_TICKS, PLAYOUT_MIN_TICKS, SENT_SNAPSHOT_RING, SNAPSHOT_INTERVAL_TICKS, WEAR_SLOTS,
};

/// Consecutive starved ticks before the nudge escalates to `HardResync`
/// (NETCODE.md §4's "buffer empty" case, debounced so one lost datagram
/// doesn't trigger it). Proposed default, DECISIONS.md §open.
pub const STARVE_HARD_RESYNC_TICKS: u32 = 30;

/// One tick's executed input (`consume_input`): the frame that acts, the
/// aim-staleness stamp of the datagram that first delivered it, and — on a
/// throttle tick — the OLDER consumed frame, which must still move the
/// body (`world.rs Command::InputPair`; the ring the client reconciles
/// against stepped every seq exactly once).
pub struct Consumed {
    pub frame: InputFrame,
    pub view: Option<u16>,
    pub prev: Option<InputFrame>,
}

/// One snapshot as sent: the delta baseline candidate and the removal
/// coverage record.
#[derive(Clone, Copy)]
pub struct SentSnap {
    pub used: bool,
    pub acked: bool,
    pub tick: u32,
    pub entity_count: u8,
    pub removed_count: u8,
    pub entities: [EntityState; MAX_SNAPSHOT_ENTITIES],
    pub removed: [u32; MAX_SNAPSHOT_ENTITIES],
}

impl SentSnap {
    fn empty() -> Self {
        Self {
            used: false,
            acked: false,
            tick: 0,
            entity_count: 0,
            removed_count: 0,
            entities: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
            removed: [0; MAX_SNAPSHOT_ENTITIES],
        }
    }

    pub fn entities(&self) -> &[EntityState] {
        &self.entities[..self.entity_count as usize]
    }

    pub fn removed(&self) -> &[u32] {
        &self.removed[..self.removed_count as usize]
    }
}

/// Ring index for a snapshot tick (snapshots land every
/// `SNAPSHOT_INTERVAL_TICKS`, so consecutive snapshots get consecutive
/// slots).
#[inline]
pub fn ring_index(tick: u32) -> usize {
    (tick as u64 / SNAPSHOT_INTERVAL_TICKS) as usize % SENT_SNAPSHOT_RING
}

/// One bit per player slot: `tags_owed` and the rest of the owed drips, and
/// any other set of slots. Fixed width, `Copy`, no allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlayerSet([u64; PLAYER_SET_WORDS]);
const PLAYER_SET_WORDS: usize = sim_core::limits::MAX_PLAYERS.div_ceil(64);

impl PlayerSet {
    pub const EMPTY: Self = Self([0; PLAYER_SET_WORDS]);
    /// Every player slot, and nothing past `MAX_PLAYERS`.
    pub const ALL: Self = {
        let mut w = [u64::MAX; PLAYER_SET_WORDS];
        let tail = sim_core::limits::MAX_PLAYERS % 64;
        if tail != 0 {
            w[PLAYER_SET_WORDS - 1] = (1u64 << tail) - 1;
        }
        Self(w)
    };
    /// Just slot `i`.
    #[inline]
    pub fn one(i: usize) -> Self {
        let mut s = Self::EMPTY;
        s.insert(i);
        s
    }
    #[inline]
    pub fn insert(&mut self, i: usize) {
        self.0[i / 64] |= 1 << (i % 64);
    }
    #[inline]
    pub fn remove(&mut self, i: usize) {
        self.0[i / 64] &= !(1 << (i % 64));
    }
    #[inline]
    pub fn contains(&self, i: usize) -> bool {
        self.0[i / 64] & (1 << (i % 64)) != 0
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }
    /// The lowest slot in the set.
    #[inline]
    pub fn first(&self) -> Option<usize> {
        self.0
            .iter()
            .position(|&w| w != 0)
            .map(|i| i * 64 + self.0[i].trailing_zeros() as usize)
    }
    #[inline]
    pub fn and(mut self, o: &Self) -> Self {
        for (a, b) in self.0.iter_mut().zip(o.0) {
            *a &= b;
        }
        self
    }
}

/// Every player slot's tag bit (`ClientNetState::tags_owed`).
pub const TAGS_ALL: PlayerSet = PlayerSet::ALL;

/// `ClientNetState::held_tiles`: a tile is `1 << HELD_TILE_SHIFT` build cells
/// on a side (48 m), and the map is `HELD_TILES_SIDE` tiles square — every
/// build coordinate there is, in 2 KiB a connection.
const HELD_TILE_SHIFT: u32 = 4;
const HELD_TILES_SIDE: usize = 128;
const HELD_TILE_WORDS: usize = HELD_TILES_SIDE * HELD_TILES_SIDE / 64;
const _: () = assert!(sim_core::limits::MAX_BUILD_COORD >> HELD_TILE_SHIFT <= HELD_TILES_SIDE);

pub struct ClientNetState {
    pub connected: bool,
    pub id: u32,
    /// This client's own slot in `World::players`, resolved after its join
    /// command lands (`usize::MAX` until then).
    pub own_wslot: usize,

    // --- interest + priority, indexed by world slot ---
    /// Which player id each per-slot entry was accrued for; a tenant change
    /// resets the entry (world slots are reused).
    pub tracked_id: [u32; MAX_PLAYERS],
    pub interest: [bool; MAX_PLAYERS],
    /// Priority accumulator (NETCODE.md §3): `+= w · 1/(1 + d/32 m)` per
    /// tick, reset to 0 on send. Send ordering only — never sim state, so
    /// f32 is fine here.
    pub accum: [f32; MAX_PLAYERS],
    /// Snapshots since last sent, per interest entity (staleness ceiling).
    pub unsent: [u8; MAX_PLAYERS],

    // --- the same three, for the animal roster (mob.rs) ---
    /// A parallel set rather than one widened array, and the reason is the
    /// removal rule above: a *world slot* is reused by a different player
    /// and needs `tracked_id` to notice, where a *roster slot* is one animal
    /// for the life of the shard — it dies and hatches again as itself, at
    /// the same id. There is no tenant change to watch for, so there is no
    /// third array here, and merging the two would have meant carrying a
    /// column for animals that answers a question they cannot ask.
    pub m_interest: [bool; MAX_MOBS],
    pub m_accum: [f32; MAX_MOBS],
    pub m_unsent: [u8; MAX_MOBS],

    // --- input buffer (NETCODE.md §4) ---
    in_frames: [InputFrame; INPUT_BUFFER_CAP],
    in_valid: [bool; INPUT_BUFFER_CAP],
    /// **The aim-staleness stamp** (`findings/lagcomp-design-20260818.md`
    /// §7 slice 1): for each buffered frame, the snapshot ack the datagram
    /// that first delivered it carried — the client saying *"the newest
    /// world I had applied when I made this frame is server tick S"*, as
    /// the low 16 bits of a server tick. `None` means "not a measurement":
    /// the client had not yet acked any snapshot this shard actually sent,
    /// so its ack field is the `(0, 0)` `ClientView::ack_fields` returns
    /// before the first snapshot lands, and subtracting it from the tick
    /// would report the shard's whole uptime as one player's lag.
    ///
    /// **Cap and overflow policy:** exactly `INPUT_BUFFER_CAP`, indexed
    /// identically to `in_frames` and `in_valid`, so it inherits their
    /// policy without adding one — a stamp cannot outlive its frame and a
    /// burst past the cap drops both together (drop-oldest, `push_frame`).
    /// It is a parallel array and not a field on `InputFrame` because
    /// `InputFrame` is the wire's type: this is a fact about the datagram
    /// the frame *arrived in*, which the frame itself does not carry.
    in_view: [Option<u16>; INPUT_BUFFER_CAP],
    /// Datagrams from this client whose claimed view sat further behind the
    /// server's own evidence than reordering explains (lagcomp slice 5,
    /// `ShardCore::push_input`). **A relay, not a statistic**: it is written
    /// on the datagram path and drained to `ShardStats::favour_disagree` by
    /// the tick loop, because `push_input` has no `&ShardStats` and giving
    /// it one to carry a single counter would thread a parameter through
    /// nineteen call sites for a diagnostic.
    ///
    /// **Cap and overflow policy: saturating.** A `u16` holds 65 535
    /// disagreements between two ticks, which no client can send — the
    /// input ring is `INPUT_BUFFER_CAP` deep. Saturating rather than
    /// wrapping so that if one ever could, the counter pins at "very many"
    /// instead of rolling to zero and reporting innocence.
    ///
    /// Drained destructively by exactly one reader
    /// (`take_ack_regressions`), which is the single-consumer contract
    /// `CLAUDE.md` keeps a trap entry for; `tests/sound.rs`'s scrape is
    /// about `ClientCore`'s rings and does not reach here, so the owner is
    /// named in this sentence and gated by
    /// `the_disagreement_relay_has_one_reader`.
    ack_regressions: u16,
    pub last_executed: u16,
    got_input: bool,
    starve_ticks: u32,
    /// Frames the throttle may still take as a second-per-tick
    /// (`limits::INPUT_CATCHUP_CREDIT_CAP` says why); and the drift
    /// trickle's tick counter. Earned by a starved tick only when its ghost
    /// left the body where it was (`consume_input`).
    catchup_credit: u16,
    drift_ticks: u16,
    /// The last REAL frame this connection executed — the decay mint's
    /// source (`core.rs`, the starved branch). Deliberately a server-side
    /// copy and not the world's `Player::frame`: the mint overwrites the
    /// world's copy with each decayed ghost, and scaling THAT would
    /// compound (two thirds of two thirds). This one only moves when a
    /// frame the client actually sent executes.
    last_real: InputFrame,
    /// The playout delay this client's newest input datagram reported
    /// (wire v61), already saturated by the codec's 4-bit field; clamped
    /// again to the shared rails and capped at `playout_cap` where favour
    /// is minted (`priced_playout`). Defaults to the pre-v61 constant so a
    /// client that has not spoken yet is priced exactly as every client
    /// used to be.
    pub reported_playout: u8,
    /// **The measured bound on that claim.** RFC 3550's interarrival jitter
    /// (the client's own estimator, gain 1/16), run over this connection's
    /// ack age: arrival tick minus the view `ShardCore::push_input` stamps.
    /// That reading carries the downstream jitter the client sizes its
    /// delay from, plus the upstream leg. Ticks × 256, so the integer
    /// form's rounding bias is 1/32 tick. Bounded: a sample is clamped at
    /// `AIM_STALE_CEILING_TICKS` and a ramped one sits at most
    /// `MAX_INPUT_FRAMES - 1` below it, so this stays under 90 × 256.
    ack_jitter_x256: u32,
    /// The previous sample, ticks. `None` until one exists, and again after
    /// a datagram with no measurable view, the way the client restarts its
    /// own pairing.
    ack_age_last: Option<i32>,
    /// Per-frame samples `note_ack_age` may still spend, and the tick it
    /// last ran. One accrues per sim tick, capped at `MAX_INPUT_FRAMES`: a
    /// client whose render frame spans n ticks sends n fresh frames every n
    /// ticks and spends what it accrued; one advancing seq faster than the
    /// clock (free, because `push_frame` skips the window forward) gets one.
    ack_sample_credit: u8,
    ack_note_tick: u64,
    /// The highest bound earned and the world tick it was earned at. It
    /// gives back one tick per `PLAYOUT_BOUND_DECAY_TICKS`, the client's
    /// slew.
    playout_peak: (u8, u64),
    /// This connection's transport round trip, µs, as its writer task last
    /// read it (`ShardStats::slot_rtt_us`, copied in by the tick): the
    /// bound on how stale its acks may claim to be (`rtt_bounded_view`).
    /// 0 is unmeasured and bounds nothing.
    pub transport_rtt_us: u32,
    /// The world tick this connection's acks first sat past that bound
    /// plus the band, every datagram since; `None` while they sit inside.
    /// Only a run of `FAVOUR_DISAGREE_PERSIST_TICKS` is counted.
    over_band_since: Option<u64>,
    /// The view the last datagram was held to that bound at. The same view
    /// again means no newer snapshot reached the client since.
    bounded_view: Option<u16>,
    /// The bound in force: the most playout favour is priced at. Never
    /// below `INTERP_DELAY_TICKS`, the delay every client starts at and
    /// every agent reports, so neither is ever capped. Not sim state:
    /// nothing hashes, saves or sends it; the favour it prices rides the
    /// command.
    pub playout_cap: u8,
    /// Post-consume input-buffer depth, cached at consume time for the
    /// snapshot header (`SnapshotHeader::buffered_depth`) — `buffered_depth()`
    /// is an O(cap) scan and the header is built later in the same tick.
    /// Saturated to the wire's 4-bit field, and the saturation is policy,
    /// not a silent clamp: this is a report of a bounded gauge (the buffer
    /// caps at `INPUT_BUFFER_CAP`), and 15 already means "far past every
    /// threshold that matters" (`INPUT_THROTTLE_DEPTH` is 6).
    depth_report: u8,
    pub nudge: Nudge,

    // --- sent ring + acks + removals ---
    sent: [SentSnap; SENT_SNAPSHOT_RING],
    pub newest_acked: Option<u32>,
    pending_removals: [u32; PENDING_REMOVALS_CAP],
    pending_len: usize,

    // --- event lane (reliable bidi stream, protocol::event) ---
    /// Own inventory as last successfully queued to this client; the sim
    /// diffs the world's copy against it each tick and sends the changed
    /// slots. Only updated when the ring accepted the message, so a
    /// refused push re-diffs by itself.
    pub last_inv: [ItemStack; INV_SLOTS],
    /// Harvested-set walk: `slot_lives` entries **still owed**, read from
    /// the tail down like `piece_sync_cursor` (zero ⇒ the walk is done).
    /// While `sync_reset` is set the walk has not started and owes the
    /// whole store, whatever this says.
    pub sync_cursor: usize,
    /// The next sync batch carries the reset bit (fresh join or
    /// event-lane resync): the client clears its set before applying.
    pub sync_reset: bool,
    /// Next item index the catalog drip sends.
    pub catalog_cursor: usize,
    /// Next item index the description drip looks at (`SUB_ITEM_DESC`).
    pub desc_cursor: usize,
    /// Next recipe row the recipe drip sends.
    pub recipes_cursor: usize,
    /// Next research row the tech-tree drip sends (tech tree v0).
    pub research_cursor: usize,
    /// Next piece-def row the build-menu drip sends.
    pub piece_defs_cursor: usize,
    /// Placed-piece walk: entries **still owed**, not the next index to
    /// send. The walk reads `world.pieces` from the tail down, so
    /// `[0, piece_sync_cursor)` is what this client has not been sent and
    /// zero means the walk is finished. A removal does not restart it —
    /// the entry a swap-remove moves is always one already sent — but it
    /// can leave this count past the end of a store that shrank under it,
    /// so `drip_client` clamps it where it reads it (`core.rs` carries the
    /// argument, `deploy_wire.rs` the gate).
    pub piece_sync_cursor: usize,
    /// The next piece batch carries the reset bit (fresh join or
    /// event-lane resync): the client clears its piece set first.
    pub piece_sync_reset: bool,
    /// Where this client's piece walk is **aimed**, in centimetres — the
    /// player position the walk was armed at, not where the player is now
    /// (class-S interest v0, `interest.rs` carries the argument). The
    /// deployable and backpack walks are aimed from it too, and re-armed
    /// with it.
    ///
    /// Fixed for a walk's duration on purpose. The filter has to answer the
    /// same way for every batch of one walk, or "this client has been sent
    /// everything within R" is a claim about a moving circle and means
    /// nothing. It is also what the `EV_PIECE_PLACED` broadcast tests
    /// against, so a piece placed after the walk finished is covered by the
    /// identical arithmetic rather than by a second opinion.
    pub piece_anchor_cm: (i64, i64),
    /// False until this client has a body to aim from — a connection whose
    /// join command is still queued has no position, and a walk aimed at
    /// the origin would stream the wrong corner of the island. The walk
    /// holds (it is owed a reset batch either way) and the placement
    /// broadcast passes unfiltered for that window, which is one tick.
    pub piece_anchor_valid: bool,
    /// The 48 m tiles this connection **may hold** a piece or deployable in:
    /// a bit is set wherever its anchor sends it a record (the piece and
    /// deploy walks, the placement events; an owner's own deployables far
    /// off mark nothing and their removals reach it by id). Cleared only
    /// where both walks restart with a reset batch, which empties the
    /// client's piece and deployable mirrors (a fresh connection,
    /// `ev_resync`): until then a superset costs a no-op removal, a subset a
    /// wall that stands forever. A removal goes only to the tiles that may
    /// hold what it removes (`ShardCore::route_events`), so a raid or a
    /// decay sweep 500 m off is not a radar.
    pub held_tiles: [u64; HELD_TILE_WORDS],
    /// Bumped wherever `held_tiles` is cleared. A spectator seat hears
    /// removals only through its target's map, so a seat whose target's
    /// map was forgotten re-walks from a reset too (`ShardCore::arm_walks`).
    pub held_epoch: u32,
    /// A seat's: the target `held_epoch` its walks last restarted at.
    pub seen_held_epoch: u32,
    /// Next deployable-def row the deploy-menu drip sends.
    pub deploy_defs_cursor: usize,
    /// Placed-deployable walk: entries **still owed**, the piece walk's
    /// semantics exactly — read from the tail down, aimed from
    /// `piece_anchor_cm`, never restarted by a removal, clamped where it
    /// is read (`NOW.md` §0n1 item 2; `core.rs` carries the argument).
    pub deploy_sync_cursor: usize,
    /// The next deploy batch carries the reset bit.
    pub deploy_sync_reset: bool,
    /// Standing-backpack walk: entries still owed, the same semantics as
    /// the deployables' — tail-down, aimed, never restarted.
    pub bag_sync_cursor: usize,
    /// The next bag batch carries the reset bit.
    pub bag_sync_reset: bool,
    /// Loose-stack walk cursor (ground items v0): read upward, and the
    /// store swap-removes, so a take or a despawn mid-walk restarts it.
    pub gitem_sync_cursor: usize,
    /// The next loose-stack batch carries the reset bit.
    pub gitem_sync_reset: bool,
    /// Plant walk cursor (farming v2): the deployables' shape — tail-down,
    /// aimed, entries still owed — re-armed with the piece anchor.
    pub plant_sync_cursor: usize,
    /// The next plant batch carries the reset bit.
    pub plant_sync_reset: bool,
    /// What the store looked like when this client's walk was last
    /// complete: `(next_id, len)`.
    ///
    /// **A fingerprint rather than a length**, and that is the whole
    /// reason this field exists: litter churns — every barrel adds, every
    /// take and every despawn removes — and a length alone is steady
    /// across one-in-one-out, which is exactly the shape `CLAUDE.md`'s
    /// ring-handoff trap describes ("its settle returned on ring COUNTS,
    /// which the old code keeps steady while the sets are wrong"). Every
    /// insert bumps `next_id`, so the pair is complete.
    ///
    /// It is a *cursor*, not sim state: nothing hashes it, a reboot
    /// restarts it at zero and the client re-walks, which is correct
    /// rather than merely harmless.
    pub gitem_seen: (u32, usize),
    /// Arrows-in-bodies walk (wire v94), the loose stacks' shape: a raw
    /// index into the spent store, whether the next batch resets, and the
    /// store's change stamp when the walk last restarted
    /// (`SpentArrows::stamp`). Cursors, not sim state.
    pub lodged_sync_cursor: usize,
    pub lodged_sync_reset: bool,
    pub lodged_seen: u32,
    /// Which ground container this client has open, or `CONT_SELF` for
    /// none, with `open_cont_handle` naming it (a bag id, or a packed
    /// `box_key`) exactly as `Command::Move` names one.
    ///
    /// **A subscription, not a permission, and not sim state.** Nothing in
    /// `sim-core` reads it, no command carries it, it never enters the WAL
    /// and `World::state_hash` never sees it — a replay produces the same
    /// hash whether or not anyone had a panel open, which is the only
    /// answer that keeps wall 5 honest. It cannot grant anything either:
    /// `inventory::CONT_BAG` already states that reach is proved when a
    /// move resolves and never when a panel opened, and the container sync
    /// re-proves reach *every tick* against the same quantized positions
    /// the move verb will judge on. So the panel a client is fed is always
    /// a container that client could also move items in — which is the
    /// quantize-both-sides law (CLAUDE.md) applied to containers: a
    /// refusal must be computed on the values the client predicted with,
    /// and it is the same check that decided what it saw.
    pub open_cont_kind: u8,
    pub open_cont_handle: u32,
    /// The next container batch carries the reset bit: the whole container,
    /// forget what you had. Set by an open, cleared once a batch is away.
    pub open_cont_reset: bool,
    /// The open container's slots as last successfully queued to this
    /// client — the `last_inv` shadow, one container over. Sized to the
    /// widest container (`INV_SLOTS`); a box uses the first
    /// `deploy::box_slots` and the tail stays zero on both sides, so it never manufactures a
    /// change.
    pub last_cont: [ItemStack; INV_SLOTS],
    /// Whether this client was last *told* a ground container is open: set
    /// when a container batch gets away, cleared when a close does (or when
    /// its own press shut the panel). Not the subscription above, which
    /// `ev_resync` drops without a word — a player asks again, but a seat
    /// cannot, so `ShardCore::sync_seat_container` reads this to owe the
    /// watcher the close a resync swallowed. Survives `close_container`
    /// and `ev_resync` on purpose.
    pub cont_shown: bool,
    /// The open vending machine's offers as last successfully queued to this
    /// client (`SUB_SHOP`), `None` until the first is away. Cleared by an
    /// open and a close, so every open is told the machine afresh.
    pub last_shop: Option<protocol::ShopView>,
    /// The open auto turret's view as last successfully queued
    /// (`SUB_TURRET`), `last_shop`'s twin and cleared with it.
    pub last_turret: Option<protocol::TurretView>,
    /// The **body's** slots as last successfully queued — `last_cont`'s
    /// twin, for a stream that runs beside the ground container rather
    /// than taking its place.
    ///
    /// `CONT_WEAR` is the one kind that is `inventory::is_own`: it has no
    /// handle, no store to resolve, no reach and no lock, so the three
    /// reasons the subscription above is exclusive — an address, a
    /// distance and a permission — none of them apply to it. Sharing one
    /// slot with a box therefore bought nothing and cost the move the
    /// feature exists for: a helmet out of a raided box could not reach a
    /// head without closing the box first (`NOW.md` §0eq item 4, the
    /// merge-gate judge's pass `-06` fix 2).
    ///
    /// It is implicit and permanent rather than opened: every live player
    /// has exactly one body, always addressable, so there is no press for
    /// the client to make and nothing for a close to mean. The cost is a
    /// two-slot diff per tick against this shadow, which sends nothing
    /// while nothing changes — the same arithmetic `last_cont` already
    /// pays, over 2 slots instead of 30.
    pub last_wear: [ItemStack; WEAR_SLOTS],
    /// The next wear batch carries the reset bit: the whole body, forget
    /// what you had. Armed by a fresh slot and by `ev_resync`, cleared
    /// once a batch is away.
    pub wear_reset: bool,
    /// One decoded C→S action awaiting its command slot (the sim drains
    /// the ring only into an empty hand — defer, never drop).
    pub pending_action: Option<ActionMsg>,
    /// A hand-reading action's wait (NOW §0rc 2): the newest input seq that
    /// was already buffered when it reached the hand, and the ticks it has
    /// waited for that frame to act. Set by `wait_for_hand`, spent by
    /// `hand_ready`; `None` acts at once.
    hand_wait: Option<(u16, u8)>,
    /// When each kind of action may act again (`pace.rs`): an early one
    /// waits in the hand.
    pub pace: crate::pace::Pace,
    /// Last help state successfully queued. A failed cancellation retries.
    pub last_assist: (u32, u32, u16),
    /// The sky/clock record as last sent (weather v0). `None` owes the
    /// client the whole of it: a fresh join and a resync both start here.
    pub last_env: Option<sim_core::weather::Env>,
    /// Each announced slot as last sent (`sim_core::beacon`, wire v159),
    /// with how long an empty one is cold: a fresh join starts with it empty
    /// and warm. `None` owes the slot whatever it holds, which a resync
    /// starts from.
    pub last_beacons: [Option<(Option<protocol::WireBeacon>, u32)>; sim_core::limits::MAX_BEACONS],
    /// The fires burning are owed (wire v94): a fresh join and a resync both
    /// start owing them, since each fire is broadcast once, when it is lit.
    pub fires_owed: bool,
    /// This player's own-bag list is owed (`SUB_BAGS`, NOW §0die 2): a
    /// fresh join and a resync start owing it, and `route_events` arms it
    /// again on the tick one of their bags is placed or taken down.
    pub bags_owed: bool,
    /// The hearth `(cx, cz, level)` of the last `EventMsg::Stock` this
    /// connection was sent — what its client's `stock_addr` holds. The crew
    /// vital's push keeps to it while it still covers the body, so a push
    /// never re-latches the client away from a panel open at it (NOW §0up
    /// 3). `None` at a fresh join, and once the client is off its crew.
    pub stock_hearth: Option<(u16, u16, u8)>,
    /// Next skin-catalog row the drip sends (skins v0).
    pub skins_cursor: usize,
    /// Next vendor offer the drip sends (wire v85).
    pub vend_cursor: usize,
    /// The open card doors this client last heard (wire v86); `None` owes
    /// it the set.
    pub last_doors: Option<u8>,
    /// Next work row the drip sends (wire v95).
    pub work_cursor: usize,
    /// Each work's state as this client last heard it (wire v95); `None`
    /// owes it that work.
    pub last_works: [Option<WorkSeen>; sim_core::limits::MAX_WORKS],
    /// The alphabet has gone (wire v96).
    pub alphabet_sent: bool,
    /// Next speaker/inscription/mechanism place the drip sends (wire v96).
    pub arc_cursor: usize,
    /// Each mechanism's dials and rest as this client last heard them.
    pub last_dials:
        [Option<([u8; sim_core::limits::MAX_DIALS], bool)>; sim_core::limits::MAX_MECHS],
    /// The glyph mask this client last heard.
    pub last_glyphs: Option<u64>,
    /// The owned skin set this client last heard (`SUB_SKINS_OWNED`), so the
    /// drip sends it when the sim's copy moves and never otherwise.
    pub last_skins: Option<sim_core::skin::SkinSet>,
    /// Which player slots' tags (`EventMsg::Tag`) this client is owed: bit
    /// `i` is slot `i`. All set on a fresh connection, so a late joiner
    /// learns everyone already here; cleared one per tick as each is sent.
    pub tags_owed: PlayerSet,
    /// Which player slots' agent marks (`EventMsg::Agent`, v107) this client
    /// is owed: `tags_owed`'s shape, all at join and on a resync. A bit for a
    /// slot whose tenant is not an agent clears without a send.
    pub agents_owed: PlayerSet,
    /// Which agents' crew marks (`EventMsg::Crew`, v154) this client is owed:
    /// `agents_owed`'s shape, and set for everyone when one moves.
    pub crews_owed: PlayerSet,
    /// World slots whose worn set this connection is owed (`SUB_WORN`),
    /// `tags_owed`'s shape: all of them at join and on a resync.
    pub worn_owed: PlayerSet,
    /// A set the platform reported for this connection that has not yet
    /// found room in the command queue (`ShardCore::skins_owned`).
    pub skins_pending: Option<sim_core::skin::SkinSet>,
    /// The platform's last answer for this connection, kept so a gift
    /// handed out later is added to it rather than replacing it.
    pub skins_platform: sim_core::skin::SkinSet,
    /// What the wallet holds on Solana, as last read (`skins::solana_of`),
    /// kept apart so neither read's answer replaces the other's.
    pub skins_solana: sim_core::skin::SkinSet,
    /// A priced gift's payment is queued and not yet answered
    /// (`Command::Pay`): asking again meanwhile charges nothing twice.
    pub paying: bool,
    /// The tick `/kill` works again (`core::KILL_WAIT_TICKS`).
    pub kill_at: u64,
    /// The wet/cold readout as last sent, `(wet %, cold %, hurting)`.
    /// `None` owes the client the reading.
    pub last_expo: Option<sim_core::exposure::Readout>,
    /// Until when the owner is hostile, as last sent (`EventMsg::Hostile`).
    /// `None` owes the client the reading.
    pub last_hostile: Option<u32>,
    /// Whose ground the owner stands on, as last sent (`EventMsg::Claim`).
    /// `None` owes the client the reading.
    pub last_claim: Option<(bool, bool)>,
    /// THE GATE's respawn point as last sent (`EventMsg::GateSpawn`).
    /// `None` owes the client the reading.
    pub last_gate_spawn: Option<u32>,
    /// Where the body last fell, as last sent (`EventMsg::DeathMark`, v116).
    /// `None` owes the client the marker.
    pub last_death_mark: Option<Option<(i32, i32)>>,
    /// The death screen is owed if the body is already dead (`EventMsg::Dead`,
    /// v116): a fresh join and a resync start owing it, and the drip clears
    /// it once the body is in the world, dead or not.
    pub dead_owed: bool,
    /// The team as last sent (`EventMsg::Team`, v108), and the tick it was
    /// sent at: a change of who or how is sent at once, a member's move no
    /// oftener than `team::MOVE_TICKS`. `None` owes the client the view.
    pub last_team: Option<protocol::TeamView>,
    pub team_sent_at: u64,
    /// A team verb that left the action hand this tick, run after the sim
    /// step (`ShardCore::pump_teams`); never a `Command`.
    pub pending_team: Option<(u8, u32)>,
    /// A set of map marks that left the action hand this tick, relayed to
    /// the team after the sim step (`ShardCore::pump_teams`, v157); never a
    /// `Command`.
    pub pending_pins: Option<protocol::PinSet>,
    /// This player's map marks as they last sent them, kept in memory while
    /// they are connected and on a team (never saved; `reset`,
    /// `ShardCore::disconnect` and the team's end drop it) so a mate who
    /// joins later, or comes onto the team, is sent them without waiting on
    /// this player's next change.
    pub pins: protocol::PinSet,
    /// The mates whose kept marks this connection has been sent since it
    /// joined or they came onto its team (`ShardCore::drip_team_pins`); 0
    /// is an empty seat.
    pub pins_told: [u32; protocol::TEAM_MAX],
    /// One decoded C→S chat line awaiting its fan-out. Unlike the action
    /// hand this is never deferred: chat is not a transaction, so a line
    /// that can't be said this tick is dropped rather than held (the
    /// fan-out always takes it — see `ShardCore::pump_chat`).
    pub pending_chat: Option<ChatMsg>,
    /// Craft queue as last successfully queued to this client; the sim
    /// diffs the world's copy each tick, like `last_inv`.
    pub last_jobs: [CraftJob; CRAFT_QUEUE],
    /// The head-timer value behind the last queued queue message.
    /// `u64::MAX` forces a resend (the ev_resync path).
    pub last_done_at: u64,
}

impl ClientNetState {
    pub fn new() -> Self {
        Self {
            connected: false,
            id: 0,
            own_wslot: usize::MAX,
            tracked_id: [0; MAX_PLAYERS],
            interest: [false; MAX_PLAYERS],
            accum: [0.0; MAX_PLAYERS],
            unsent: [0; MAX_PLAYERS],
            m_interest: [false; MAX_MOBS],
            m_accum: [0.0; MAX_MOBS],
            m_unsent: [0; MAX_MOBS],
            in_frames: [InputFrame::default(); INPUT_BUFFER_CAP],
            in_valid: [false; INPUT_BUFFER_CAP],
            in_view: [None; INPUT_BUFFER_CAP],
            ack_regressions: 0,
            last_executed: 0,
            got_input: false,
            starve_ticks: 0,
            catchup_credit: sim_core::limits::INPUT_CATCHUP_CREDIT_CAP,
            drift_ticks: 0,
            last_real: InputFrame::default(),
            reported_playout: sim_core::limits::INTERP_DELAY_TICKS,
            ack_jitter_x256: 0,
            ack_age_last: None,
            ack_sample_credit: 0,
            ack_note_tick: 0,
            playout_peak: (0, 0),
            transport_rtt_us: 0,
            over_band_since: None,
            bounded_view: None,
            playout_cap: INTERP_DELAY_TICKS,
            depth_report: 0,
            nudge: Nudge::Ok,
            sent: [SentSnap::empty(); SENT_SNAPSHOT_RING],
            newest_acked: None,
            pending_removals: [0; PENDING_REMOVALS_CAP],
            pending_len: 0,
            last_inv: [ItemStack::default(); INV_SLOTS],
            sync_cursor: 0,
            sync_reset: true,
            catalog_cursor: 0,
            desc_cursor: 0,
            recipes_cursor: 0,
            research_cursor: 0,
            piece_defs_cursor: 0,
            piece_sync_cursor: 0,
            piece_sync_reset: true,
            piece_anchor_cm: (0, 0),
            piece_anchor_valid: false,
            held_tiles: [0; HELD_TILE_WORDS],
            held_epoch: 0,
            seen_held_epoch: 0,
            deploy_defs_cursor: 0,
            deploy_sync_cursor: 0,
            deploy_sync_reset: true,
            bag_sync_cursor: 0,
            gitem_sync_cursor: 0,
            gitem_sync_reset: true,
            plant_sync_cursor: 0,
            plant_sync_reset: true,
            gitem_seen: (0, 0),
            lodged_sync_cursor: 0,
            lodged_sync_reset: true,
            lodged_seen: 0,
            bag_sync_reset: true,
            open_cont_kind: CONT_SELF,
            open_cont_handle: 0,
            open_cont_reset: false,
            last_cont: [ItemStack::default(); INV_SLOTS],
            cont_shown: false,
            last_shop: None,
            last_turret: None,
            last_wear: [ItemStack::default(); WEAR_SLOTS],
            wear_reset: true,
            pending_action: None,
            hand_wait: None,
            pace: crate::pace::Pace::default(),
            last_assist: (0, 0, 0),
            last_env: None,
            last_beacons: [Some((None, 0)); sim_core::limits::MAX_BEACONS],
            fires_owed: true,
            bags_owed: true,
            stock_hearth: None,
            skins_cursor: 0,
            vend_cursor: 0,
            last_doors: None,
            work_cursor: 0,
            last_works: [None; sim_core::limits::MAX_WORKS],
            alphabet_sent: false,
            arc_cursor: 0,
            last_dials: [None; sim_core::limits::MAX_MECHS],
            last_glyphs: None,
            last_skins: None,
            tags_owed: TAGS_ALL,
            agents_owed: TAGS_ALL,
            crews_owed: TAGS_ALL,
            worn_owed: TAGS_ALL,
            skins_pending: None,
            skins_platform: sim_core::skin::SkinSet::EMPTY,
            skins_solana: sim_core::skin::SkinSet::EMPTY,
            paying: false,
            kill_at: 0,
            last_expo: None,
            last_hostile: None,
            last_claim: None,
            last_gate_spawn: None,
            last_death_mark: None,
            dead_owed: true,
            last_team: None,
            team_sent_at: 0,
            pending_team: None,
            pending_pins: None,
            pins: protocol::PinSet::NONE,
            pins_told: [0; protocol::TEAM_MAX],
            pending_chat: None,
            last_jobs: [CraftJob::default(); CRAFT_QUEUE],
            last_done_at: 0,
        }
    }

    /// Restart everything the event lane owes this client (fresh join and
    /// ring-overflow recovery are the same path): the harvested-set and
    /// placed-piece walks from the top with reset batches, the catalog /
    /// recipe / piece-def drips from row zero, and a forced craft-queue
    /// resend. The inventory shadow stays — it re-diffs against the world
    /// by itself.
    pub fn ev_resync(&mut self) {
        // A ring that overflowed may have lost a mate's marks: owe them all.
        self.pins_told = [0; protocol::TEAM_MAX];
        self.sync_cursor = 0;
        self.sync_reset = true;
        self.catalog_cursor = 0;
        self.desc_cursor = 0;
        self.skins_cursor = 0;
        self.vend_cursor = 0;
        self.last_doors = None;
        self.work_cursor = 0;
        self.last_works = [None; sim_core::limits::MAX_WORKS];
        self.alphabet_sent = false;
        self.arc_cursor = 0;
        self.last_dials = [None; sim_core::limits::MAX_MECHS];
        self.last_glyphs = None;
        self.last_skins = None;
        self.tags_owed = TAGS_ALL;
        self.agents_owed = TAGS_ALL;
        self.crews_owed = TAGS_ALL;
        self.worn_owed = TAGS_ALL;
        self.recipes_cursor = 0;
        self.research_cursor = 0;
        self.piece_defs_cursor = 0;
        self.piece_sync_cursor = 0;
        self.piece_sync_reset = true;
        // Both walks below restart with a reset batch, and the client
        // empties its piece and deployable mirrors on it: what it may hold
        // is what the walks and placements tell it from here.
        self.forget_held();
        // The anchor is dropped with the walk it aimed: a resync re-arms
        // from where the player is *now*, which is the only position the
        // batch it is about to send can honestly claim to cover.
        self.piece_anchor_valid = false;
        self.deploy_defs_cursor = 0;
        self.deploy_sync_cursor = 0;
        self.deploy_sync_reset = true;
        self.bag_sync_cursor = 0;
        self.bag_sync_reset = true;
        self.gitem_sync_cursor = 0;
        self.gitem_sync_reset = true;
        self.gitem_seen = (0, 0);
        self.plant_sync_cursor = 0;
        self.plant_sync_reset = true;
        self.lodged_sync_cursor = 0;
        self.lodged_sync_reset = true;
        // The open container is *closed*, not resynced. Every other line
        // here restarts a walk the client is owed; this one is the only
        // piece of event-lane state the client can hold an opinion about,
        // and after a ring overflow the two ends no longer agree on what
        // that opinion was. Re-sending contents for a panel the client may
        // have shut is worse than making it ask again — an open is one
        // nine-byte action away, and it is the client's press to make.
        self.close_container();
        // The **body**, unlike the container above, is resynced rather
        // than dropped. The distinction is whose opinion the state is: an
        // open box is the client's press and after a ring overflow the two
        // ends no longer agree it happened, so making it ask again is the
        // honest answer. A body is not a press — it is a fact about a
        // player the server can always name — so there is nothing for the
        // client to re-ask and no panel it may have shut.
        self.resync_wear();
        self.last_done_at = u64::MAX;
        self.last_env = None;
        self.last_beacons = [None; sim_core::limits::MAX_BEACONS];
        self.fires_owed = true;
        self.bags_owed = true;
        self.last_expo = None;
        self.last_hostile = None;
        self.last_claim = None;
        self.last_gate_spawn = None;
        self.last_death_mark = None;
        self.dead_owed = true;
        self.last_team = None;
    }

    /// Open `handle` of `kind` as this client's container view, or close
    /// whatever is open when `kind` is `CONT_SELF`. A re-open of the same
    /// container is a deliberate resync: the shadow is zeroed and the next
    /// batch carries `reset`, so the panel is redrawn from the truth
    /// rather than patched onto whatever it had.
    pub fn open_container(&mut self, kind: u8, handle: u32) {
        if kind == CONT_SELF {
            self.close_container();
            return;
        }
        // The body has its own stream and cannot be *opened* into this
        // one — a client that asks is asking for a resync of something it
        // is already being fed, which is exactly what an old client's
        // `open_worn` press means and the only thing it can honestly be
        // answered with. Taking the ground slot for it would put the two
        // views back in one place, which is the defect this pair exists
        // to remove: a box open would evict the body again.
        if kind == CONT_WEAR {
            self.resync_wear();
            return;
        }
        self.open_cont_kind = kind;
        self.open_cont_handle = handle;
        self.open_cont_reset = true;
        self.last_cont = [ItemStack::default(); INV_SLOTS];
        self.last_shop = None;
        self.last_turret = None;
    }

    /// Send the whole body next tick. The shadow is zeroed so the reset
    /// batch is built from the truth rather than diffed against whatever
    /// this client was last told.
    pub fn resync_wear(&mut self) {
        self.wear_reset = true;
        self.last_wear = [ItemStack::default(); WEAR_SLOTS];
    }

    /// Nothing is open. The shadow is zeroed with it so the next open
    /// cannot diff against a stale container's slots.
    pub fn close_container(&mut self) {
        self.open_cont_kind = CONT_SELF;
        self.open_cont_handle = 0;
        self.open_cont_reset = false;
        self.last_cont = [ItemStack::default(); INV_SLOTS];
        self.last_shop = None;
        self.last_turret = None;
    }

    /// Arm the slot for a fresh connection. Everything netcode resets; the
    /// world-side join is the caller's command.
    pub fn reset(&mut self, id: u32) {
        // The map is forgotten here too: the epoch carries across, so a
        // seat still watching this id hears it (`held_epoch`).
        let epoch = self.held_epoch.wrapping_add(1);
        *self = Self::new();
        self.held_epoch = epoch;
        self.connected = true;
        self.id = id;
    }

    /// Empty `held_tiles`, telling the seats (`held_epoch`).
    fn forget_held(&mut self) {
        self.held_tiles = [0; HELD_TILE_WORDS];
        self.held_epoch = self.held_epoch.wrapping_add(1);
    }

    /// `held_tiles`' bit for build cell `(cx, cz)`, clamped onto the map.
    #[inline]
    fn held_tile_bit(cx: u16, cz: u16) -> usize {
        let t = |c: u16| ((c >> HELD_TILE_SHIFT) as usize).min(HELD_TILES_SIDE - 1);
        t(cz) * HELD_TILES_SIDE + t(cx)
    }

    /// A piece or deployable at build cell `(cx, cz)` went to this client.
    #[inline]
    pub fn mark_tile(&mut self, cx: u16, cz: u16) {
        let b = Self::held_tile_bit(cx, cz);
        self.held_tiles[b / 64] |= 1 << (b % 64);
    }

    /// May this client hold a record at build cell `(cx, cz)`?
    #[inline]
    pub fn holds_tile(&self, cx: u16, cz: u16) -> bool {
        let b = Self::held_tile_bit(cx, cz);
        self.held_tiles[b / 64] & (1 << (b % 64)) != 0
    }

    // --- acks ---------------------------------------------------------

    /// One datagram claimed a staler view than this connection's own ack
    /// history supports, by more than the band that absorbs reordering
    /// (`ShardCore::push_input`). Saturating, per the field's policy.
    pub fn note_ack_regression(&mut self) {
        self.ack_regressions = self.ack_regressions.saturating_add(1);
    }

    /// Drain the relay. **The one reader** — `ShardCore::tick`, once per
    /// client per tick, folding into `ShardStats::favour_disagree`. A
    /// second caller would silently halve the shard's count of the only
    /// lag-compensation signal that accuses anybody, which is the
    /// destructive-read defect `CLAUDE.md` keeps an entry for; the gate is
    /// a grep for this name, not a value assertion.
    pub fn take_ack_regressions(&mut self) -> u64 {
        core::mem::take(&mut self.ack_regressions) as u64
    }

    /// Fold one input datagram's ack age into the playout bound. `age` is
    /// `now − view`, the ticks the datagram's frames were stamped with
    /// (`None`: nothing measurable, so the pairing restarts). `fresh` is
    /// how many frames the datagram delivered for the first time: a client
    /// whose render frame spans n ticks sends n frames at once and applies
    /// snapshots n at a time, and its estimator reads that burst as jitter.
    /// So the datagram counts as n samples a tick apart, the oldest frame
    /// youngest — as many as the tick clock has paid for since the last
    /// datagram (`ack_sample_credit`), so inflating seq buys nothing.
    pub fn note_ack_age(&mut self, tick: u64, age: Option<u16>, fresh: usize) {
        let accrued = tick
            .saturating_sub(self.ack_note_tick)
            .min(MAX_INPUT_FRAMES as u64) as u8;
        self.ack_note_tick = tick;
        self.ack_sample_credit = (self.ack_sample_credit + accrued).min(MAX_INPUT_FRAMES as u8);
        let Some(age) = age else {
            self.ack_age_last = None;
            return;
        };
        let age = i32::from(age.min(AIM_STALE_CEILING_TICKS));
        let n = fresh
            .min(usize::from(self.ack_sample_credit))
            .clamp(1, MAX_INPUT_FRAMES);
        self.ack_sample_credit = self.ack_sample_credit.saturating_sub(n as u8);
        let n = n as i32;
        for j in 0..n {
            let a = age - (n - 1 - j);
            if let Some(last) = self.ack_age_last {
                // RFC 3550 A.8's integer form, scaled ×256: J += (|D| − J)/16.
                // One left-to-right expression on purpose: `+= 16*d − …`
                // would underflow at d = 0.
                let d = a.abs_diff(last);
                self.ack_jitter_x256 =
                    self.ack_jitter_x256 + 16 * d - ((self.ack_jitter_x256 + 8) >> 4);
            }
            self.ack_age_last = Some(a);
        }
        // The client's target rule (client-core `advance`): floor + K
        // jitters. Rounded up, plus the margin, floored at the shipped delay.
        let k_jitters = (JITTER_K_WHOLE * self.ack_jitter_x256).div_ceil(256);
        let target =
            (u32::from(PLAYOUT_MIN_TICKS) + k_jitters + u32::from(PLAYOUT_CLAIM_MARGIN_TICKS))
                .clamp(u32::from(INTERP_DELAY_TICKS), u32::from(PLAYOUT_MAX_TICKS))
                as u8;
        let (peak, at) = self.playout_peak;
        let given_back =
            (tick.saturating_sub(at) / PLAYOUT_BOUND_DECAY_TICKS).min(u64::from(u8::MAX)) as u8;
        let held = peak.saturating_sub(given_back);
        if target >= held {
            self.playout_peak = (target, tick);
            self.playout_cap = target;
        } else {
            self.playout_cap = held;
        }
    }

    /// The most ack age this connection's transport round trip explains
    /// (`stats::rtt_age_bound`), plus `extra`: the sim loop's own catch-up
    /// slack (`ShardCore::note_pace_backlog`), which quinn never sees.
    /// `None` while the round trip is unmeasured.
    pub fn age_bound(&self, extra: u16) -> Option<u16> {
        crate::stats::rtt_age_bound(self.transport_rtt_us).map(|b| b.saturating_add(extra))
    }

    /// The view a datagram arriving at `now` (world tick `tick`) may claim:
    /// no staler than [`Self::age_bound`] explains.
    /// `findings/lagcomp-design-20260818.md` §6.2's wall-clock check, read
    /// off quinn rather than a clock: the ack-history cross-check in
    /// `ShardCore::push_input` cannot see a client that simply acks late,
    /// because its history is those same late acks, and holding them back
    /// on a 20 ms link bought the whole `REWIND_MAX_TICKS`. Acking late at
    /// the game level cannot move quinn's round trip; delaying QUIC's own
    /// ACK frames from a patched stack can (`stats::SlotRtt`), and buys
    /// what an honest client on that trip is owed.
    ///
    /// The excess is clamped from the first datagram, but counted as a
    /// disagreement only once every datagram has sat past the band for
    /// `FAVOUR_DISAGREE_PERSIST_TICKS`: one late frame or a jitter spike
    /// is not an accusation. Nor is an ack that has stopped moving: no newer
    /// snapshot reached the client, a stalled downlink or a roam whose lost
    /// packets quinn's round trip never samples, so such a datagram neither
    /// starts nor counts a run. It holds one already going, so a freeze
    /// that jumps to a still-late ack is counted on the jump. An age past
    /// `AIM_STALE_CEILING_TICKS` (or a view from the future) is left for
    /// `favour_for` to refuse outright: clamping it would turn a refused
    /// ack into a paid one.
    pub fn rtt_bounded_view(&mut self, now: u16, view: u16, tick: u64, extra: u16) -> u16 {
        let Some(bound) = self.age_bound(extra) else {
            return view;
        };
        let age = now.wrapping_sub(view);
        if age > AIM_STALE_CEILING_TICKS {
            return view;
        }
        let moved = self.bounded_view.replace(view) != Some(view);
        if age <= bound + FAVOUR_DISAGREE_BAND_TICKS {
            self.over_band_since = None;
        } else if moved {
            let since = *self.over_band_since.get_or_insert(tick);
            if tick.saturating_sub(since) >= FAVOUR_DISAGREE_PERSIST_TICKS {
                self.note_ack_regression();
            }
        }
        if age <= bound {
            return view;
        }
        now.wrapping_sub(bound)
    }

    /// The playout favour is priced at: the claim on the shared rails,
    /// capped at the bound. `true` when the cap cut the claim.
    pub fn priced_playout(&self) -> (u8, bool) {
        let claim = self
            .reported_playout
            .clamp(crate::stats::VIEW_LAG_MIN_TICKS, PLAYOUT_MAX_TICKS);
        let priced = claim.min(self.playout_cap);
        (priced, priced < claim)
    }

    /// Process the redundant ack header of one input datagram: mark ring
    /// entries acked, advance the newest-acked baseline, and clear pending
    /// removals a now-acked snapshot carried. Unknown low-16 ticks are
    /// ignored (the ring holds ≤ 64 ticks of history, far under the u16
    /// ambiguity window).
    pub fn on_acks(&mut self, snapshot_ack: u16, ack_bits: u32) {
        for i in 0..SENT_SNAPSHOT_RING {
            let (used, acked, tick) = {
                let s = &self.sent[i];
                (s.used, s.acked, s.tick)
            };
            if !used || acked {
                continue;
            }
            let diff = snapshot_ack.wrapping_sub(tick as u16) as u32;
            let hit = diff == 0 || (1..=32).contains(&diff) && (ack_bits >> (diff - 1)) & 1 == 1;
            if !hit {
                continue;
            }
            self.sent[i].acked = true;
            if self.newest_acked.is_none_or(|b| tick > b) {
                self.newest_acked = Some(tick);
            }
            let removed_count = self.sent[i].removed_count as usize;
            for r in 0..removed_count {
                let id = self.sent[i].removed[r];
                self.pending_remove(id);
            }
        }
    }

    /// The delta baseline for a snapshot at `tick`: the newest acked sent
    /// snapshot, if it still lives in the ring and its age fits the wire's
    /// u8. Otherwise the canonical zero-state.
    pub fn baseline(&self, tick: u64) -> Option<(u8, &SentSnap)> {
        let b = self.newest_acked?;
        let age = tick.checked_sub(b as u64)?;
        if age == 0 || age > u8::MAX as u64 {
            return None;
        }
        let s = &self.sent[ring_index(b)];
        if s.used && s.tick == b {
            Some((age as u8, s))
        } else {
            None
        }
    }

    /// Record what a snapshot actually carried (post-shed), so a future
    /// ack of it can become a baseline and clear its removals.
    pub fn record_sent(&mut self, tick: u64, entities: &[EntityState], removed: &[u32]) {
        let s = &mut self.sent[ring_index(tick as u32)];
        s.used = true;
        s.acked = false;
        s.tick = tick as u32;
        s.entity_count = entities.len() as u8;
        s.removed_count = removed.len() as u8;
        s.entities[..entities.len()].copy_from_slice(entities);
        s.removed[..removed.len()].copy_from_slice(removed);
    }

    /// Forget all sent/acked history: the next snapshot is zero-state, and
    /// only post-resync acks can seed a baseline. The client clears its
    /// class-D map when it applies a zero-state snapshot, so pending
    /// removals go too.
    pub fn force_resync(&mut self) {
        for s in self.sent.iter_mut() {
            s.used = false;
        }
        self.newest_acked = None;
        self.pending_len = 0;
    }

    // --- pending removals --------------------------------------------

    /// Track an id the client may know that just left its world. Returns
    /// `false` on overflow — the caller must `force_resync` (the honest
    /// escape hatch; the zero-state clears the client's map instead).
    #[must_use]
    pub fn pending_add(&mut self, id: u32) -> bool {
        if self.pending_removals[..self.pending_len].contains(&id) {
            return true;
        }
        if self.pending_len == PENDING_REMOVALS_CAP {
            return false;
        }
        self.pending_removals[self.pending_len] = id;
        self.pending_len += 1;
        true
    }

    pub fn pending_remove(&mut self, id: u32) {
        if let Some(pos) = self.pending_removals[..self.pending_len]
            .iter()
            .position(|&p| p == id)
        {
            self.pending_removals[pos] = self.pending_removals[self.pending_len - 1];
            self.pending_len -= 1;
        }
    }

    pub fn pending(&self) -> &[u32] {
        &self.pending_removals[..self.pending_len]
    }

    // --- input buffer -------------------------------------------------

    /// Buffer one frame by seq, with the snapshot ack of the datagram it
    /// rode in on (`in_view`; `None` when the client has not yet acked a
    /// snapshot this shard sent). The first frame ever anchors the seq
    /// window; duplicates and stale seqs drop; a burst beyond the buffer
    /// cap skips the window forward (drop-oldest — the client got ahead of
    /// a server stall, and old inputs are the wrong thing to honor).
    ///
    /// **The stamp is keep-first and that had to be written, not
    /// inherited.** `findings/lagcomp-design-20260818.md` §2.2 says
    /// `push_frame` "drops a frame it has already seen", so the stamp
    /// would be the first datagram's for free. It does not: the guard
    /// below drops a frame already *executed* or ancient, and a frame that
    /// is buffered-but-unexecuted is **overwritten** by the retransmit
    /// tail of the next datagram. Left alone, the stamp would therefore
    /// track the newest datagram to mention the frame — a fresher ack, so
    /// a smaller `T − S`, so a systematic *understatement* of staleness on
    /// every frame that waits a tick in the buffer, which is all of them
    /// under the consume throttle. Keeping the first arrival makes the
    /// stamp say what the client knew when it made the frame. The one
    /// place it is still generous is a frame whose original datagram was
    /// lost and which only ever arrives inside a retransmit tail: that one
    /// is stamped too new and measures too little, which is the safe
    /// direction (it under-favours the shooter on inputs that were already
    /// lost) and is the half of §2.2's claim that survives.
    /// Returns whether the frame was new here — not executed and not a
    /// repeat of the one buffered in its slot: `note_ack_age`'s per-frame
    /// sample count.
    pub fn push_frame(&mut self, f: InputFrame, view: Option<u16>) -> bool {
        if !self.got_input {
            self.got_input = true;
            self.last_executed = f.seq.wrapping_sub(1);
        }
        let ahead = f.seq.wrapping_sub(self.last_executed);
        if ahead == 0 || ahead > 0x7FFF {
            return false; // executed already, or ancient
        }
        if ahead as usize > INPUT_BUFFER_CAP {
            self.last_executed = f.seq.wrapping_sub(INPUT_BUFFER_CAP as u16);
        }
        let slot = f.seq as usize % INPUT_BUFFER_CAP;
        // A repeat of a seq already sitting in this slot keeps the stamp it
        // arrived with; a different seq taking the slot takes the new one.
        let repeat = self.in_valid[slot] && self.in_frames[slot].seq == f.seq;
        self.in_frames[slot] = f;
        self.in_valid[slot] = true;
        if !repeat {
            self.in_view[slot] = view;
        }
        !repeat
    }

    fn buffered_depth(&self) -> usize {
        let mut depth = 0;
        for i in 0..INPUT_BUFFER_CAP {
            if self.in_valid[i] {
                let ahead = self.in_frames[i].seq.wrapping_sub(self.last_executed);
                if ahead >= 1 && ahead as usize <= INPUT_BUFFER_CAP {
                    depth += 1;
                }
            }
        }
        depth
    }

    fn take_next(&mut self) -> Option<(InputFrame, Option<u16>)> {
        let want = self.last_executed.wrapping_add(1);
        let slot = want as usize % INPUT_BUFFER_CAP;
        if self.in_valid[slot] && self.in_frames[slot].seq == want {
            self.in_valid[slot] = false;
            self.last_executed = want;
            return Some((self.in_frames[slot], self.in_view[slot].take()));
        }
        None
    }

    /// Oldest buffered seq ahead of the cursor, if any — the gap-jump
    /// target.
    fn oldest_ahead(&self) -> Option<u16> {
        let mut best: Option<u16> = None;
        for i in 0..INPUT_BUFFER_CAP {
            if !self.in_valid[i] {
                continue;
            }
            let seq = self.in_frames[i].seq;
            let ahead = seq.wrapping_sub(self.last_executed);
            let in_window = ahead >= 1 && ahead as usize <= INPUT_BUFFER_CAP;
            if in_window && best.is_none_or(|b| ahead < b.wrapping_sub(self.last_executed)) {
                best = Some(seq);
            }
        }
        best
    }

    /// Newest buffered seq ahead of the cursor, if any — what a
    /// hand-reading action waits on (`wait_for_hand`).
    fn newest_ahead(&self) -> Option<u16> {
        let mut best: Option<u16> = None;
        for i in 0..INPUT_BUFFER_CAP {
            if !self.in_valid[i] {
                continue;
            }
            let seq = self.in_frames[i].seq;
            let ahead = seq.wrapping_sub(self.last_executed);
            let in_window = ahead >= 1 && ahead as usize <= INPUT_BUFFER_CAP;
            if in_window && best.is_none_or(|b| ahead > b.wrapping_sub(self.last_executed)) {
                best = Some(seq);
            }
        }
        best
    }

    /// An action just reached the hand (`ShardCore::push_action`). One that
    /// reads the held item waits for the newest frame already buffered: the
    /// action lane skips the jitter buffer the frames sit in, so a key
    /// pressed just after a hotbar switch would otherwise act on the slot
    /// the cursor is still on — a satchel planted as "you cannot pay"
    /// (NOW §0rc 2). Any other action acts at once.
    pub fn wait_for_hand(&mut self, reads_hand: bool) {
        self.hand_wait = if reads_hand {
            self.newest_ahead().map(|seq| (seq, 0))
        } else {
            None
        };
    }

    /// Whether the action in the hand may act this tick: the frame it
    /// waits for has executed (this tick's consume ran first, and its input
    /// command rides ahead of the action's in the tick), or it has waited
    /// `INPUT_BUFFER_CAP` ticks — a buffered frame acts within that many, so
    /// the bound is a backstop that keeps a hand from ever wedging. A wait
    /// that does not end counts one tick.
    pub fn hand_ready(&mut self) -> bool {
        let Some((seq, waited)) = self.hand_wait else {
            return true;
        };
        let executed = (seq.wrapping_sub(self.last_executed) as i16) <= 0;
        if executed || usize::from(waited) >= INPUT_BUFFER_CAP {
            self.hand_wait = None;
            return true;
        }
        self.hand_wait = Some((seq, waited + 1));
        false
    }

    /// One tick's consume (NETCODE.md §4): normally one frame; two when
    /// the buffer runs deep (the consume throttle); a gap with frames
    /// behind it jumps — 10-frame redundancy means a gap is a ≥ 10-datagram
    /// loss burst, not one missing packet. Returns what to execute this
    /// tick **with the aim-staleness stamp** (`in_view`) of the frame that
    /// acts, and refreshes the nudge. `None` ⇒ starved: the caller mints
    /// the decayed reuse (`ghost_frame`) — the sim would otherwise re-run
    /// the stale `Player::frame` verbatim at full strength forever, which
    /// is the overshoot a player feels as a snap on every stop.
    ///
    /// **Both consumed frames execute.** When the throttle takes two, the
    /// older rides back as `prev` and steps movement first
    /// (`world.rs Command::InputPair`) — this method consumed two and
    /// returned one until netcode v2 (DECISIONS.md 2026-08-31), which
    /// marked the older seq executed while its movement never ran: a
    /// guaranteed one-tick misprediction on every throttle tick, since the
    /// client's ring steps every seq exactly once.
    ///
    /// The stamp rides the return rather than a field the caller reads
    /// afterwards, because a second reader of a value handed over once is
    /// the destructive-read defect `CLAUDE.md` keeps a trap entry for. Two
    /// frames consumed in one tick report the stamp of the NEWER — the
    /// older frame's buttons never act, so measuring its aim would price a
    /// swing nobody swung.
    pub fn consume_input(&mut self) -> Option<Consumed> {
        if !self.got_input {
            self.nudge = Nudge::Ok;
            self.depth_report = 0;
            return None;
        }
        self.drift_ticks += 1;
        if self.drift_ticks >= sim_core::limits::INPUT_DRIFT_CREDIT_TICKS {
            self.drift_ticks = 0;
            self.earn_credit();
        }
        // Depth says the buffer is deep; the credit says the client is owed
        // the catch-up. A client that ran ahead of the clock has no credit.
        let to_consume = if self.buffered_depth() > INPUT_THROTTLE_DEPTH && self.catchup_credit > 0
        {
            2
        } else {
            1
        };
        let mut first: Option<(InputFrame, Option<u16>)> = None;
        let mut second: Option<(InputFrame, Option<u16>)> = None;
        for _ in 0..to_consume {
            if let Some(f) = self.take_next() {
                if first.is_none() {
                    first = Some(f);
                } else {
                    second = Some(f);
                }
            } else if first.is_none() {
                if let Some(seq) = self.oldest_ahead() {
                    self.last_executed = seq.wrapping_sub(1);
                    first = self.take_next();
                }
            }
        }
        let depth_after = self.buffered_depth();
        self.depth_report = depth_after.min(0xF) as u8;
        let executed = match (first, second) {
            (Some((prev, _)), Some((frame, view))) => Some(Consumed {
                frame,
                view,
                prev: Some(prev),
            }),
            (Some((frame, view)), None) => Some(Consumed {
                frame,
                view,
                prev: None,
            }),
            (None, _) => None,
        };
        if let Some(c) = &executed {
            self.starve_ticks = 0;
            self.last_real = c.frame;
            if c.prev.is_some() {
                self.catchup_credit -= 1;
            }
        } else {
            self.starve_ticks += 1;
            // Owed a catch-up frame only if the body stood still this tick.
            // The ramp's walking ticks (`ghost_frame`: 2/3, then 1/3 of the
            // last real stride) already moved it; crediting them as well let
            // a lag switch keep the ghost AND run every withheld frame on
            // time, about a stride a pulse. Per tick, not per episode: a
            // diagonal ghost walks 0.94 + 0.47 of a stride (`movement::step`
            // clamps the wish before the decay shrinks it). After `+= 1`,
            // because `ghost_frame` reads the count.
            let ghost_walked = self
                .ghost_frame()
                .is_some_and(|g| g.move_x != 0 || g.move_z != 0);
            if !ghost_walked {
                self.earn_credit();
            }
        }
        // `HardResync` is the rung that still steers (netcode v2 S4):
        // the client's clock runs a proportional controller on the
        // header's `buffered_depth` gauge now, so `Faster`/`Slower` are
        // stamped for the wire's continuity and diagnostics and ignored
        // by the shipped client.
        self.nudge = if self.starve_ticks > STARVE_HARD_RESYNC_TICKS {
            Nudge::HardResync
        } else if depth_after == 0 {
            Nudge::Faster
        } else if depth_after <= 2 {
            Nudge::Ok
        } else {
            Nudge::Slower
        };
        executed
    }

    fn earn_credit(&mut self) {
        self.catchup_credit =
            (self.catchup_credit + 1).min(sim_core::limits::INPUT_CATCHUP_CREDIT_CAP);
    }

    /// The starved tick's stand-in (netcode v2): the last REAL frame this
    /// connection executed, decayed by how long it has been re-covering
    /// for the missing one — `sim_core::input::decay_frame`'s 2/3 → 1/3 →
    /// 0 ramp on movement, buttons cleared except the light latch, look
    /// held. `None` once the ramp is spent: after `DECAY_STEPS` mints the
    /// world's stored frame IS the fully decayed one, so the sim's
    /// implicit reuse of it is bit-identical to minting on — the mint
    /// stops paying command budget the moment it stops changing anything.
    /// Also `None` before the first real frame (nothing to decay) — the
    /// sim's zero-frame default already stands still.
    pub fn ghost_frame(&self) -> Option<InputFrame> {
        if !self.got_input || self.starve_ticks == 0 || self.starve_ticks > input::DECAY_STEPS {
            return None;
        }
        Some(input::decay_frame(&self.last_real, self.starve_ticks))
    }

    /// The snapshot header's two netcode-v2 gauges: post-consume buffer
    /// depth (4-bit saturating — the field doc in `client.rs` states the
    /// policy) and consecutive starved ticks (3-bit saturating; ≥ 7 means
    /// "long past fully decayed").
    pub fn depth_report(&self) -> u8 {
        self.depth_report
    }

    pub fn repeat_report(&self) -> u8 {
        self.starve_ticks.min(7) as u8
    }
}

impl Default for ClientNetState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(seq: u16) -> InputFrame {
        InputFrame {
            seq,
            ..InputFrame::default()
        }
    }

    #[test]
    fn input_buffer_executes_in_order_and_dedupes() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.push_frame(frame(100), None);
        c.push_frame(frame(101), None);
        c.push_frame(frame(100), None); // dup after anchor: stale, dropped
        assert_eq!(c.consume_input().unwrap().frame.seq, 100);
        assert_eq!(c.consume_input().unwrap().frame.seq, 101);
        assert!(c.consume_input().is_none());
        assert_eq!(c.nudge, Nudge::Faster);
    }

    /// The throttle consumes two and hands BOTH back — the newer as the
    /// tick's frame, the older as `prev`, owed a movement step
    /// (`world.rs Command::InputPair`). This asserted "the newer executes"
    /// alone until netcode v2: the older seq was marked executed while its
    /// movement never ran, one guaranteed misprediction per throttle tick.
    #[test]
    fn throttle_consumes_two_and_returns_both() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for s in 0..10u16 {
            c.push_frame(frame(s), None);
        }
        // depth 10 > 6: two consumed, both handed back, oldest first.
        let got = c.consume_input().unwrap();
        assert_eq!(got.prev.unwrap().seq, 0);
        assert_eq!(got.frame.seq, 1);
        assert_eq!(c.last_executed, 1);
        assert_eq!(c.nudge, Nudge::Slower);
        assert_eq!(c.depth_report(), 8);
    }

    #[test]
    fn gap_jumps_to_oldest_ahead() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.push_frame(frame(5), None);
        assert_eq!(c.consume_input().unwrap().frame.seq, 5);
        // 6..=9 lost forever; 10 arrives.
        c.push_frame(frame(10), None);
        assert_eq!(c.consume_input().unwrap().frame.seq, 10);
        assert_eq!(c.last_executed, 10);
    }

    /// A hand-reading action waits for the newest frame buffered when it
    /// arrived — through seq wrap, and never past it — and a wait whose
    /// frame never acts ends after `INPUT_BUFFER_CAP` ticks rather than
    /// wedging the hand. Any other action never waits.
    #[test]
    fn the_hand_waits_for_the_newest_buffered_frame_and_no_longer() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for seq in [u16::MAX - 1, u16::MAX, 0] {
            c.push_frame(frame(seq), None);
        }
        c.wait_for_hand(true);
        c.push_frame(frame(1), None); // arrived after the press
        let mut acted = Vec::new();
        for _ in 0..4 {
            let seq = c.consume_input().unwrap().frame.seq;
            if c.hand_ready() {
                acted.push(seq);
            }
        }
        assert_eq!(acted.first(), Some(&0), "acts with the newest frame it saw");

        c.wait_for_hand(false);
        assert!(c.hand_ready(), "a verb that names its subject never waits");

        // Buffered, but the cursor never moves: bounded.
        c.push_frame(frame(2), None);
        c.wait_for_hand(true);
        let waited = (0..2 * INPUT_BUFFER_CAP)
            .take_while(|_| !c.hand_ready())
            .count();
        assert_eq!(waited, INPUT_BUFFER_CAP);
    }

    /// A starved tick mints the decayed stand-in off the last REAL frame —
    /// never off the world's stored copy, which the mint itself replaces
    /// (two thirds of two thirds is the compounding this field exists to
    /// refuse) — and the mint stops once the ramp is spent, because from
    /// there the sim's implicit reuse is bit-identical to minting on.
    #[test]
    fn starvation_mints_the_decay_ramp_then_stops() {
        use sim_core::input::BTN_SPRINT;
        let mut c = ClientNetState::new();
        c.reset(1);
        assert!(c.ghost_frame().is_none(), "nothing to decay before input");
        let real = InputFrame {
            seq: 4,
            move_z: 127,
            buttons: BTN_SPRINT,
            yaw: 900,
            ..InputFrame::default()
        };
        c.push_frame(real, None);
        assert_eq!(c.consume_input().unwrap().frame.seq, 4);
        assert!(c.ghost_frame().is_none(), "a fed tick mints nothing");
        // Three starved ticks walk the ramp; the fourth mints nothing.
        let mut walked = Vec::new();
        for _ in 0..4 {
            assert!(c.consume_input().is_none());
            walked.push(c.ghost_frame());
        }
        let g1 = walked[0].unwrap();
        assert_eq!((g1.move_z, g1.buttons, g1.yaw), (84, 0, 900));
        assert_eq!(walked[1].unwrap().move_z, 42);
        assert_eq!(walked[2].unwrap().move_z, 0);
        assert!(
            walked[3].is_none(),
            "ramp spent: implicit reuse is identical"
        );
        assert_eq!(c.repeat_report(), 4);
        // A fresh real frame re-arms the ramp from the new movement.
        c.push_frame(
            InputFrame {
                seq: 5,
                move_x: -90,
                ..InputFrame::default()
            },
            None,
        );
        assert_eq!(c.consume_input().unwrap().frame.seq, 5);
        assert!(c.consume_input().is_none());
        assert_eq!(c.ghost_frame().unwrap().move_x, -60);
    }

    /// A steady ack age is no jitter: the bound stays at the shipped delay.
    #[test]
    fn a_steady_ack_age_earns_only_the_floor() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for t in 0..300 {
            c.note_ack_age(t, Some(2), 1);
        }
        assert_eq!((c.ack_jitter_x256, c.playout_cap), (0, INTERP_DELAY_TICKS));
    }

    /// A client rendering every third tick sends three frames at once, and
    /// its own estimator reads that burst as jitter: so does the bound.
    #[test]
    fn a_burst_of_frames_reads_as_the_burst_the_client_saw() {
        for (fresh, want) in [(3, (333, 6)), (1, (0, INTERP_DELAY_TICKS))] {
            let mut c = ClientNetState::new();
            c.reset(1);
            for i in 0..600u64 {
                c.note_ack_age(i * 3, Some(5), fresh);
            }
            assert_eq!((c.ack_jitter_x256, c.playout_cap), want, "fresh {fresh}");
        }
    }

    /// Advancing seq faster than the clock buys no samples: the credit is
    /// paid by sim ticks, not by frames claimed.
    #[test]
    fn seq_inflation_buys_no_jitter() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for t in 0..600 {
            c.note_ack_age(t, Some(1), MAX_INPUT_FRAMES);
        }
        assert_eq!(c.playout_cap, INTERP_DELAY_TICKS);
    }

    /// Ack ages alternating a tick either side earn what a client measuring
    /// that jitter would claim, and a tick of margin.
    #[test]
    fn alternating_ack_ages_earn_what_that_jitter_would_claim() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for t in 0..600u64 {
            c.note_ack_age(t, Some(if t % 2 == 0 { 1 } else { 3 }), 1);
        }
        assert_eq!((c.ack_jitter_x256, c.playout_cap), (504, 7));
    }

    /// After a rough patch the bound gives back a tick per slew period and
    /// no faster, so a delay still sliding down is never undercut.
    #[test]
    fn the_bound_gives_back_a_tick_per_slew_period_and_no_faster() {
        let mut c = ClientNetState::new();
        c.reset(1);
        for t in 0..300u64 {
            c.note_ack_age(t, Some(if t % 2 == 0 { 0 } else { 6 }), 1);
        }
        assert_eq!(c.playout_cap, PLAYOUT_MAX_TICKS);
        let mut caps = Vec::new();
        for t in 300..900u64 {
            c.note_ack_age(t, Some(3), 1);
            caps.push(c.playout_cap);
        }
        let period = PLAYOUT_BOUND_DECAY_TICKS as usize;
        assert!(caps[..period].iter().all(|&k| k == PLAYOUT_MAX_TICKS));
        assert!(caps.windows(2).all(|w| w[1] <= w[0]), "never rises");
        for i in period..caps.len() {
            assert!(
                caps[i] + 1 >= caps[i - period],
                "faster than the slew at {i}"
            );
        }
        assert!(caps[300..].iter().all(|&k| k == INTERP_DELAY_TICKS));
    }

    /// A datagram with no measurable view restarts the pairing, and a
    /// sample past the ceiling folds at the ceiling.
    #[test]
    fn an_unmeasured_datagram_restarts_the_pairing_and_the_ceiling_holds() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.note_ack_age(0, Some(2), 1);
        c.note_ack_age(1, None, 1);
        c.note_ack_age(2, Some(60), 1);
        assert_eq!(c.ack_jitter_x256, 0);
        let mut c = ClientNetState::new();
        c.reset(1);
        c.note_ack_age(0, Some(2), 1);
        c.note_ack_age(1, Some(9000), 1);
        assert_eq!(
            c.ack_jitter_x256,
            16 * (u32::from(AIM_STALE_CEILING_TICKS) - 2)
        );
    }

    /// `push_frame` says which frames it had not seen; `priced_playout`
    /// caps the claim on the rails and says when it did.
    #[test]
    fn push_frame_reports_new_frames_and_the_claim_is_priced_at_the_cap() {
        let mut c = ClientNetState::new();
        c.reset(1);
        let f = |seq| InputFrame {
            seq,
            ..InputFrame::default()
        };
        assert!(c.push_frame(f(1), None));
        assert!(!c.push_frame(f(1), None), "a repeat");
        assert!(c.consume_input().is_some());
        assert!(!c.push_frame(f(1), None), "executed already");
        c.playout_cap = INTERP_DELAY_TICKS;
        for (claim, want) in [
            (15, (INTERP_DELAY_TICKS, true)),
            (3, (3, false)),
            (0, (crate::stats::VIEW_LAG_MIN_TICKS, false)),
        ] {
            c.reported_playout = claim;
            assert_eq!(c.priced_playout(), want, "claim {claim}");
        }
    }

    /// The transport's round trip bounds how stale an ack may claim to be:
    /// nothing until measured, a late claim cut to the bound, and an ack
    /// past the ceiling left for `favour_for` to refuse.
    #[test]
    fn a_late_ack_is_held_to_the_round_trip() {
        let mut c = ClientNetState::new();
        c.reset(1);
        let now = 1000u16;
        assert_eq!(
            c.rtt_bounded_view(now, now - 12, 0, 0),
            now - 12,
            "unmeasured"
        );
        // 20 ms: one tick of trip, plus the slack.
        c.transport_rtt_us = 20_000;
        let bound = 1 + crate::stats::RTT_AGE_SLACK_TICKS;
        assert_eq!(c.rtt_bounded_view(now, now - 3, 0, 0), now - 3);
        assert_eq!(c.rtt_bounded_view(now, now - 12, 0, 0), now - bound);
        // The sim loop's catch-up slack widens the bound by what it says.
        assert_eq!(c.rtt_bounded_view(now, now - 12, 0, 3), now - bound - 3);
        let ancient = now.wrapping_sub(AIM_STALE_CEILING_TICKS + 1);
        assert_eq!(c.rtt_bounded_view(now, ancient, 0, 0), ancient);
        assert_eq!(
            c.rtt_bounded_view(now, now + 1, 0, 0),
            now + 1,
            "from the future"
        );
        // 250 ms: eight ticks of trip, all of them owed.
        c.transport_rtt_us = 250_000;
        assert_eq!(c.rtt_bounded_view(now, now - 12, 0, 0), now - 12);
    }

    /// Clamped from the first datagram, accused only when it persists: a
    /// run of acks past the bound and the band counts once it has lasted
    /// `FAVOUR_DISAGREE_PERSIST_TICKS`, and one datagram inside the band
    /// (a spike that passed) starts the run over.
    #[test]
    fn only_a_persistent_late_ack_is_counted() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.transport_rtt_us = 20_000;
        let bound = 1 + crate::stats::RTT_AGE_SLACK_TICKS;
        let late = bound + FAVOUR_DISAGREE_BAND_TICKS + 1;
        let p = FAVOUR_DISAGREE_PERSIST_TICKS;
        // The field, not the drain: the drain has one reader
        // (`lagcomp_measure::the_disagreement_relay_has_one_reader`).
        for t in 0..p {
            let now = 1000 + t as u16;
            assert_eq!(c.rtt_bounded_view(now, now - late, t, 0), now - bound);
        }
        assert_eq!(c.ack_regressions, 0, "under a second of lateness");
        // One honest datagram, and the run starts again.
        assert_eq!(c.rtt_bounded_view(2000, 2000 - 2, p, 0), 2000 - 2);
        for t in p + 1..2 * p + 1 {
            let now = 2000 + t as u16;
            c.rtt_bounded_view(now, now - late, t, 0);
        }
        assert_eq!(c.ack_regressions, 0, "the honest datagram reset the run");
        let now = 2000 + (2 * p + 1) as u16;
        c.rtt_bounded_view(now, now - late - 2, 2 * p + 1, 0);
        c.rtt_bounded_view(now, now - late, 2 * p + 1, 0);
        assert_eq!(c.ack_regressions, 2, "every datagram once it persists");
        // Within the band of the bound: clamped, never accused.
        c.over_band_since = None;
        for t in 0..3 * p {
            let v = c.rtt_bounded_view(2000, 2000 - bound - FAVOUR_DISAGREE_BAND_TICKS, t, 0);
            assert_eq!(v, 2000 - bound);
        }
        assert_eq!(c.ack_regressions, 2);
    }

    /// An ack that stops moving is a downlink that stopped delivering, which
    /// quinn's round trip cannot see: clamped like any late ack, never
    /// counted, however long it lasts. A run already going keeps its start,
    /// so a freeze that jumps to a still-late ack is counted on the jump.
    #[test]
    fn a_frozen_ack_is_clamped_but_not_counted() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.transport_rtt_us = 20_000;
        let bound = 1 + crate::stats::RTT_AGE_SLACK_TICKS;
        let late = bound + FAVOUR_DISAGREE_BAND_TICKS + 1;
        let p = FAVOUR_DISAGREE_PERSIST_TICKS;
        // A fresh ack, then two seconds frozen on it, ageing past the band.
        let frozen = 1000u16;
        assert_eq!(c.rtt_bounded_view(frozen + 2, frozen, 0, 0), frozen);
        for t in 1..2 * p {
            let now = frozen + late + t as u16;
            assert_eq!(c.rtt_bounded_view(now, frozen, t, 0), now - bound);
        }
        assert_eq!(c.ack_regressions, 0, "a stalled downlink was accused");
        // Late acks that move, for a third of a second, then a freeze long
        // enough to persist, then a jump that is still late: the jump counts.
        let start = 2 * p;
        for t in start..start + 10 {
            let now = 2000 + t as u16;
            c.rtt_bounded_view(now, now - late, t, 0);
        }
        let held = 2000 + (start + 9) as u16 - late;
        for t in start + 10..start + p {
            c.rtt_bounded_view(2000 + t as u16, held, t, 0);
        }
        assert_eq!(c.ack_regressions, 0);
        let now = 2000 + (start + p) as u16;
        c.rtt_bounded_view(now, now - late, start + p, 0);
        assert_eq!(c.ack_regressions, 1, "the freeze hid a persistent late ack");
    }

    /// A starved tick earns its catch-up only when the body stood still on
    /// it: the ramp's two walking ticks were already paid for by the ghost.
    #[test]
    fn a_starved_tick_that_walked_earns_no_credit() {
        for (move_z, owed) in [(127i8, 3u16), (0, 5)] {
            let mut c = ClientNetState::new();
            c.reset(1);
            c.push_frame(
                InputFrame {
                    seq: 0,
                    move_z,
                    ..InputFrame::default()
                },
                None,
            );
            assert!(c.consume_input().is_some());
            c.catchup_credit = 0;
            c.drift_ticks = 0;
            for _ in 0..5 {
                assert!(c.consume_input().is_none());
            }
            // Walking: ticks 1-2 walk (84, 42), 3's ghost is still, 4-5 re-run it.
            assert_eq!(c.catchup_credit, owed, "move_z {move_z}");
        }
    }

    /// The honest half with the bank empty: a loss burst of walking frames
    /// still pays for its own catch-up — L starved ticks earn L - 2, and the
    /// throttle needs L - 5 double-steps to get back under its threshold —
    /// and every frame runs.
    #[test]
    fn a_loss_burst_pays_its_own_catch_up_from_an_empty_bank() {
        let walk = |seq| InputFrame {
            seq,
            move_z: 127,
            ..InputFrame::default()
        };
        let run =
            |c: &mut ClientNetState| c.consume_input().map_or(0, |g| 1 + g.prev.is_some() as u32);
        let mut c = ClientNetState::new();
        c.reset(1);
        let (mut seq, mut ran) = (0u16, 0u32);
        for _ in 0..10 {
            c.push_frame(walk(seq), None);
            seq += 1;
            ran += run(&mut c);
        }
        c.catchup_credit = 0;
        c.drift_ticks = 0;
        for _ in 0..10 {
            ran += run(&mut c); // ten ticks lost
        }
        for _ in 0..10 {
            c.push_frame(walk(seq), None); // one datagram's redundancy
            seq += 1;
        }
        for _ in 0..15 {
            c.push_frame(walk(seq), None);
            seq += 1;
            ran += run(&mut c);
        }
        assert!(
            usize::from(c.depth_report()) <= INPUT_THROTTLE_DEPTH,
            "the throttle never re-centred"
        );
        for _ in 0..10 {
            ran += run(&mut c);
        }
        assert_eq!(ran, u32::from(seq), "an honest frame was not run");
    }

    #[test]
    fn acks_pick_newest_baseline_and_clear_removals() {
        let mut c = ClientNetState::new();
        c.reset(1);
        let e = [EntityState {
            id: 9,
            ..EntityState::default()
        }];
        c.record_sent(2, &e, &[7]);
        c.record_sent(4, &e, &[]);
        assert!(c.pending_add(7));
        c.on_acks(4, 0b10); // acks tick 4 and (bit 1) tick 2
        assert_eq!(c.newest_acked, Some(4));
        assert!(c.pending().is_empty(), "ack of tick 2 clears removal 7");
        let (age, snap) = c.baseline(10).unwrap();
        assert_eq!(age, 6);
        assert_eq!(snap.tick, 4);
    }

    #[test]
    fn ack_of_unknown_tick_is_ignored() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.record_sent(2, &[], &[]);
        c.on_acks(40_000, 0xFFFF_FFFF);
        assert_eq!(c.newest_acked, None);
    }

    #[test]
    fn resync_forgets_history() {
        let mut c = ClientNetState::new();
        c.reset(1);
        c.record_sent(2, &[], &[]);
        c.on_acks(2, 0);
        assert!(c.baseline(4).is_some());
        c.force_resync();
        assert!(c.baseline(4).is_none());
        c.on_acks(2, 0); // stale ack finds no ring entry
        assert!(c.baseline(4).is_none());
    }
}

/// One work as a client last heard it (`SUB_WORK_STATE`): what the drip
/// compares, so a work moves on the wire only when what this player would
/// see of it moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkSeen {
    pub state: u8,
    pub fuel: u32,
    pub got: [u32; sim_core::limits::MAX_WORK_INPUTS],
    pub mine: u32,
    pub unlocks: u32,
    /// The tick a countdown ends, 0 for none: a finale's can move.
    pub lights_at: u64,
}
