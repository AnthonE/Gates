//! Shard counters: plain atomics, written from any thread (an atomic store
//! is not a syscall, a lock, or an allocation — sim-thread safe), read by
//! tests, the smoke gate, and later the status page. Integer-only by
//! design (L5: diagnostics are numbers, not strings).

use client_core::core::{PLAYOUT_JITTER_K, PLAYOUT_SLEW_PER_S};
use sim_core::limits::{
    INPUT_BUFFER_CAP, INTERP_DELAY_TICKS, MAX_PLAYERS, PLAYOUT_MAX_TICKS, PLAYOUT_MIN_TICKS,
    REWIND_ACK_BIAS_TICKS, REWIND_MAX_TICKS, SENT_SNAPSHOT_RING, SNAPSHOT_INTERVAL_TICKS, TICK_HZ,
};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Buckets in [`ShardStats::aim_stale_hist`]: one per tick for `0..=6`, and
/// index 7 is **7 or more**.
///
/// Eight and not ten or sixteen, because seven is the number the later
/// slices turn on: `findings/lagcomp-design-20260818.md` §1.4 proposes
/// `REWIND_MAX_TICKS = 7` (250 ms of favouring, floored to whole ticks at
/// 30 Hz), so the top bucket answers exactly one question — **what fraction
/// of aims a 7-tick rewind would fail to reach** — and the six below it say
/// how much of the ring is actually used. A mean cannot answer either; that
/// is why this exists beside `aim_stale_sum` rather than instead of it
/// (`stats.rs`'s own argument for the lane-byte pairs, one level out).
pub const AIM_STALE_BUCKETS: usize = 8;

/// Rows of [`ShardStats::phase_hist`], one per `core::Phase` (net, prep,
/// sim, interest, events, encode), and the last is the whole tick.
pub const PHASE_ROWS: usize = 7;
/// The whole-tick row of [`ShardStats::phase_hist`].
pub const PHASE_TICK: usize = PHASE_ROWS - 1;
/// Log2 microsecond buckets: index 0 is under a microsecond, index `b` is
/// `[2^(b-1), 2^b)` µs, and the last is everything from ~0.5 s up.
pub const PHASE_BUCKETS: usize = 21;

/// Raw staleness a sample may carry before it is refused as unbelievable
/// rather than folded into the distribution — **derived, not picked**.
///
/// `snapshot_ack` is a client claim (`reference/DOORS.md` §9's posture:
/// clamp it, never trust it), and one hostile datagram naming a snapshot
/// from an hour ago would own `aim_stale_max` and drag the mean with it.
/// The ceiling is the oldest ack the server could still *corroborate*: its
/// sent-snapshot ring holds `SENT_SNAPSHOT_RING` snapshots at
/// `SNAPSHOT_INTERVAL_TICKS` apart (64 ticks of history), and a frame may
/// then wait up to `INPUT_BUFFER_CAP` ticks in the input buffer before the
/// tick that executes it. **80 ticks, 2.67 s at `TICK_HZ`.**
///
/// Overflow policy: **refuse and count** — the sample does not reach
/// `aim_stale_samples`, `aim_stale_sum`, `aim_stale_max` or the histogram,
/// and `aim_stale_refused` says how many were dropped. Refusing silently
/// would let a forger make the distribution look clean, which is the same
/// failure as counting him.
///
/// **Typed rather than written as its own derivation, and the gate is why**:
/// `ci/knob_registry.mjs` pins every named constant against its
/// `DECISIONS.md` §open row and can only read a literal. The derivation is
/// not lost — the `assert!` below is the same expression, checked at
/// compile time, so a change to either limit fails the build here instead
/// of silently widening what this shard will believe.
pub const AIM_STALE_CEILING_TICKS: u16 = 80;

/// The derivation, enforced.
const _: () = assert!(
    AIM_STALE_CEILING_TICKS as u64
        == SENT_SNAPSHOT_RING as u64 * SNAPSHOT_INTERVAL_TICKS + INPUT_BUFFER_CAP as u64
);
/// Sanity: the ceiling is well clear of the u16 wrap in both directions, so
/// `wrapping_sub` cannot alias a real sample onto a refused one.
const _: () = assert!(AIM_STALE_CEILING_TICKS > TICK_HZ as u16);
const _: () = assert!(AIM_STALE_CEILING_TICKS < u16::MAX / 2);

/// How far a client's *claimed* view may sit behind the server's own
/// evidence of what it has received before the gap is logged as a
/// disagreement rather than absorbed as reordering.
///
/// `findings/lagcomp-design-20260818.md` §6.2 asks for "a persistent
/// disagreement past a **2-tick band**", and two is what it is here. The
/// band's whole job is to absorb the legitimate case: QUIC datagrams are
/// unordered, so a datagram acking snapshot 98 can land *after* one acking
/// 100 and the client has lied about nothing. Snapshots are
/// `SNAPSHOT_INTERVAL_TICKS` apart, so one datagram of reordering is one
/// snapshot of gap — the band is two of them.
///
/// **"Persistent" is the operator reading a rate**: `favour_disagree` is a
/// counter, matching the aim-staleness block's stated decision below
/// against per-client tables; one bump is noise and a climbing rate on a
/// quiet shard is the accusation. The round-trip check alone also waits
/// out a run first ([`FAVOUR_DISAGREE_PERSIST_TICKS`]): its excess is what
/// every honest client's late frame and jitter spike look like.
///
/// Proposed default, DECISIONS.md §open ("lag compensation v0 — the mint").
pub const FAVOUR_DISAGREE_BAND_TICKS: u16 = 2;

/// Ticks a connection's acks must sit past its round-trip bound plus the
/// band, on every datagram, before the excess counts as a disagreement
/// (`ClientNetState::rtt_bounded_view`). The excess is clamped from the
/// first datagram either way; this only decides who gets accused. A late
/// render frame, a jitter spike, or quinn's smoothed reading catching up
/// to a sudden rise passes; a client acking late on purpose is late on
/// every datagram.
pub const FAVOUR_DISAGREE_PERSIST_TICKS: u64 = TICK_HZ as u64;

/// Ticks of ack age past the transport's own round trip a datagram may
/// claim and still be paid (`ClientNetState::rtt_bounded_view`). The age at
/// arrival is the round trip plus what quinn cannot see: the shard's drain
/// at the next tick (up to one), the client's render frame between applying
/// a snapshot and sending its ack (one tick at 30 fps, three at 10), and
/// the round trip's jitter over quinn's smoothed reading.
pub const RTT_AGE_SLACK_TICKS: u16 = 4;

/// The most ack age (`now − view`, ticks) a round trip of `rtt_us`
/// explains: the whole trip rounded up, plus [`RTT_AGE_SLACK_TICKS`].
/// `None` for 0, the unmeasured value — a harness with no transport, or a
/// connection its writer task has not sampled yet — which bounds nothing.
pub fn rtt_age_bound(rtt_us: u32) -> Option<u16> {
    if rtt_us == 0 {
        return None;
    }
    let trip = (u64::from(rtt_us) * u64::from(TICK_HZ)).div_ceil(1_000_000);
    Some(trip.min(u64::from(AIM_STALE_CEILING_TICKS)) as u16 + RTT_AGE_SLACK_TICKS)
}

/// The most favour, all terms together, that an ack age bound of
/// `age_bound` ([`rtt_age_bound`], plus any pacing slack) explains: that
/// age, the shipped `INTERP_DELAY_TICKS` for the playout, and the pose
/// lag, under `REWIND_MAX_TICKS`. Exactly what a client acking late at a
/// constant offset and reporting the shipped delay already gets.
///
/// **Why the total and not each term**: the age is capped at the bound
/// (`rtt_bounded_view`) and the playout at what the ack history's jitter
/// supports (`priced_playout`), but separately they stack. A client could
/// saw-tooth its acks under the bound to fake jitter, raise its playout
/// cap, then hold its age at the bound and claim both: three ticks past
/// this cap on loopback (`tests/lagcomp_e2e.rs`). An honest jittery client
/// does not stack them: a snapshot that lands late makes its ack older and
/// the distance it draws behind that ack shorter by as much, and its age
/// sits under the slack. Measured there on links short enough that this
/// cap sits under `REWIND_MAX_TICKS`: up to 100 ms of jitter it cut no
/// honest frame; at 140–160 ms the round trip's tail outruns the slack and
/// it takes one tick off a few frames ([`FAVOUR_CAP_BAND_TICKS`]).
pub fn favour_cap(age_bound: u16) -> u8 {
    let cap = age_bound + u16::from(INTERP_DELAY_TICKS) + SNAPSHOT_POSE_LAG_TICKS
        - u16::from(REWIND_ACK_BIAS_TICKS);
    cap.min(u16::from(REWIND_MAX_TICKS)) as u8
}

/// Ticks a favour may run past [`favour_cap`] and be cut without being
/// counted (`favour_playout_high`). A jittery honest link's tail runs one
/// past it: the round trip's spread outruns [`RTT_AGE_SLACK_TICKS`], so a
/// few of its frames lose that tick. A client stacking a faked playout on
/// its age runs two to four past. Only the count moves; the cut does not.
pub const FAVOUR_CAP_BAND_TICKS: u8 = 1;

/// Each player slot's transport round trip, µs: quinn's smoothed RTT,
/// stored by the connection's writer task on every wake (`net.rs`) and read
/// by the sim thread at the favour mint's door (`ShardCore::tick`). A
/// per-slot table, unlike the counters around it, because it is not a
/// statistic: it bounds what a client's acks may claim. 0 is unmeasured
/// (`rtt_age_bound`).
///
/// A client cannot raise it by acking snapshots late at the game level.
/// A patched QUIC stack still can, by delaying its QUIC ACK frames: quinn
/// samples `now − sent(largest_acked)`, and the `ack_delay` the peer
/// reports only subtracts, so it can report 0. What that buys is the
/// rewind an honest client on that round trip is owed, still capped by
/// `REWIND_MAX_TICKS`; the browser build cannot do it at all.
pub struct SlotRtt([AtomicU32; MAX_PLAYERS]);

impl Default for SlotRtt {
    fn default() -> Self {
        Self(core::array::from_fn(|_| AtomicU32::new(0)))
    }
}

impl SlotRtt {
    /// Saturating at `u32::MAX` µs (71 minutes), far past every bound.
    pub fn store(&self, slot: usize, us: u64) {
        if let Some(a) = self.0.get(slot) {
            a.store(us.min(u64::from(u32::MAX)) as u32, Ordering::Relaxed);
        }
    }

    /// 0 (unmeasured) for a slot past the table: a spectator mints nothing.
    pub fn load(&self, slot: usize) -> u32 {
        self.0.get(slot).map_or(0, |a| a.load(Ordering::Relaxed))
    }
}

/// Ticks of playout a claim may sit above the server's own reading of the
/// client's jitter (`ClientNetState::note_ack_age`) and still be paid. The
/// client sizes its delay from downstream arrivals the server cannot see;
/// the server reads the same jitter off the ack age, which carries it plus
/// the upstream leg, and this absorbs the difference between the two
/// estimators.
pub const PLAYOUT_CLAIM_MARGIN_TICKS: u8 = 1;
/// Sim ticks over which an earned playout bound gives back one tick: the
/// client's own slew, inverted, so a delay still sliding down after a rough
/// patch is never undercut. Asserted exact, so a slew that no longer divides
/// `TICK_HZ` fails the build instead of rounding the wrong way.
pub const PLAYOUT_BOUND_DECAY_TICKS: u64 = (TICK_HZ as f64 / PLAYOUT_SLEW_PER_S) as u64;
const _: () = assert!(PLAYOUT_BOUND_DECAY_TICKS as f64 * PLAYOUT_SLEW_PER_S == TICK_HZ as f64);
/// The client's jitter multiplier as the integer the bound's fixed point needs.
pub const JITTER_K_WHOLE: u32 = PLAYOUT_JITTER_K as u32;
const _: () = assert!(JITTER_K_WHOLE as f64 == PLAYOUT_JITTER_K);
const _: () =
    assert!(INTERP_DELAY_TICKS >= PLAYOUT_MIN_TICKS && INTERP_DELAY_TICKS <= PLAYOUT_MAX_TICKS);

/// The lowest playout claim an honest client sends. The client reports how
/// far behind its acked snapshot it is drawing (`ClientCore::poll_input`),
/// which is its delay less the up-to-a-tick its clock has run past that
/// snapshot, so at the delay's floor the claim can round one under it.
pub const VIEW_LAG_MIN_TICKS: u8 = PLAYOUT_MIN_TICKS - 1;

/// A snapshot stamped tick `L` carries the poses `World::tick` wrote for
/// `L − 1`: it is encoded after the tick counter advances. So a client
/// drawing a body at stamp `X` is looking at rewind row `X − 1`, one tick
/// further back than the stamp arithmetic says. Without it every rewind
/// landed a tick short (measured: `tests/lagcomp_e2e.rs`).
pub const SNAPSHOT_POSE_LAG_TICKS: u16 = 1;

/// The formula's two terms cannot underflow the raw staleness: it is added
/// to, then subtracted from, and this is the order that keeps it in `u16`
/// without a saturating call that would hide a constant moving. Compared
/// as `i32` because the bias sits at 0 since netcode v2 S2 (interval 1,
/// floored half) and clippy's `absurd_extreme_comparisons` rightly points
/// out a `u8 >= 0` proves nothing — the widened compare keeps meaning if
/// the bias ever moves back up.
const _: () = assert!(INTERP_DELAY_TICKS as i32 >= REWIND_ACK_BIAS_TICKS as i32);

/// **How many ticks of lag compensation this frame has earned** — the one
/// place a favour is minted, and the whole of lag-compensation slice 5
/// (`findings/lagcomp-design-20260818.md` §7).
///
/// ```text
/// favour = min((T − S) + clamp(playout, rails) + SNAPSHOT_POSE_LAG_TICKS
///              − REWIND_ACK_BIAS_TICKS, REWIND_MAX_TICKS)
/// ```
///
/// `now` is `T`, the low 16 bits of the tick this frame executes at, and
/// `view` is `S`, the ack the datagram carrying it arrived under —
/// **exactly the pair [`ShardStats::record_aim_stale`] reads**, which is
/// why the two live in one file: they are two readings of one datagram and
/// a second derivation of `T − S` elsewhere is the hand-kept mirror
/// `CLAUDE.md` opens with.
///
/// It is a free function and takes no `&self` on purpose. The favour is
/// spent inside one tick and is not a statistic; making it a method would
/// invite a caller to believe the counters had already been folded.
///
/// **Three inputs mint zero, and zero is the pre-lag-compensation sim bit
/// for bit** (`limits::REWIND_TICKS`: a rewind of 0 is the live body, never
/// a row). Each is a case where the server does not *know*, and the
/// direction of a guess is the whole design:
///
/// - **`view` is `None`** — the client has never acked a snapshot this
///   shard sent, so there is no measurement. The design note does not cover
///   this case (it predates the `Option`), and the choice here is the one
///   its §4.2c posture makes everywhere else: a shooter the server cannot
///   measure gets *less* help, never more. It self-clears on the first real
///   ack, which is at most `SNAPSHOT_INTERVAL_TICKS` after the first
///   snapshot lands.
/// - **The staleness is past [`AIM_STALE_CEILING_TICKS`]** — the ack names
///   a snapshot older than the sent ring can corroborate, which
///   `record_aim_stale` already refuses as a *statistic*. Refusing it as a
///   *favour* is the same judgement with teeth: this is the only input a
///   forger controls, and the reward for reaching for an hour of rewind is
///   none at all rather than the clamp's seven ticks.
/// - **A zero-tick-old ack** still mints its reported playout (2–8 ticks),
///   not zero — and that is correct, not a bug. Even a client on loopback
///   draws its remotes that far in the past; the measured floor on this box
///   was 1.107 raw ticks (DECISIONS.md, aim staleness v0).
///
/// `playout` is the delay the client REPORTS rendering at (wire v61) —
/// a claim, so it is clamped to the shared rails before it prices
/// anything: below [`VIEW_LAG_MIN_TICKS`] no honest interpolator runs, and
/// above `PLAYOUT_MAX_TICKS` no honest one buffers, so a forged value
/// buys exactly what an honest client at that extreme would get and not
/// a tick more. Before v61 this term was the `INTERP_DELAY_TICKS`
/// constant, which over-favoured every smooth-link client (actual delay
/// at the floor, 2) and under-favoured every jittery one (actual delay
/// up to 8) — the fairness gap NETCODE.md §8 always specified closing
/// ("the server tracks each client's current interpolation delay — it
/// varies"). The value passed here is also capped at what this
/// connection's own ack history supports (`ClientNetState::priced_playout`,
/// counted by `favour_playout_high`), so a forged ceiling on a clean link
/// buys the shipped delay rather than the rails' 8.
pub fn favour_for(now: u16, view: Option<u16>, playout: u8) -> u8 {
    let Some(ack) = view else {
        return 0;
    };
    let raw = now.wrapping_sub(ack);
    if raw > AIM_STALE_CEILING_TICKS {
        return 0;
    }
    let delay = playout.clamp(VIEW_LAG_MIN_TICKS, PLAYOUT_MAX_TICKS);
    let want = raw + delay as u16 + SNAPSHOT_POSE_LAG_TICKS - REWIND_ACK_BIAS_TICKS as u16;
    // Clamped here and clamped again by the sim (`world.rs`'s `Input` arm),
    // deliberately: this one states the ceiling where the number is made,
    // and that one holds it for every command the sim ever applies —
    // including a WAL replay and a bot, which never come through here.
    want.min(REWIND_MAX_TICKS as u16) as u8
}

#[derive(Default)]
pub struct ShardStats {
    /// Start-to-start interval error, separate from tick work duration.
    pub tick_jitter: crate::tick_jitter::TickJitter,
    /// Sim ticks completed.
    pub ticks: AtomicU64,
    /// The world tick, published every tick for the welcome message and
    /// the status page — the sim thread stores, everyone else loads.
    pub current_tick: AtomicU64,
    /// Ticks abandoned because the thread fell > the backlog bound behind.
    pub ticks_dropped: AtomicU64,
    pub joins: AtomicU64,
    pub leaves: AtomicU64,
    /// Bodies with a live connection right now — a gauge like `sleepers`,
    /// mirrored off `ShardCore::connected` each tick, never accumulated
    /// here. It exists because `joins - leaves` is NOT this number: a
    /// refused install rides the LEAVING sweep out and bumps `leaves` with
    /// no matching `join`, so the counter pair drifts one short per
    /// refusal while the array it would describe does not. The status
    /// endpoint (`status.rs`) reads this, and it is the honest count the
    /// shard list's `players` column has been waiting on.
    pub players: AtomicU64,
    /// Of `players`, those that joined as a declared agent (`HELLO_AGENT`)
    /// — mirrored off `ShardCore::agents_connected` beside `players`. A
    /// share of that population, never a second one: `players - agents` is
    /// the people.
    pub agents: AtomicU64,
    pub refused_version: AtomicU64,
    /// Joins refused for being below this shard's `min_client`
    /// (`REFUSE_BUILD`). **Counted apart from `refused_version` because the
    /// two say different things about the same shard**: a version refusal is
    /// a wire mismatch — somebody is on a build that cannot talk to this one
    /// at all, and there is nothing to decide. This one is the shard's own
    /// policy working, and it is the counter an operator watches after
    /// raising the floor: a number that keeps climbing days later means the
    /// release nobody could reach was never actually published.
    pub refused_build: AtomicU64,
    /// Joins refused for want of a proven identity (`REFUSE_AUTH`): a
    /// signature that failed to verify, or a guest where `require_auth`
    /// demands an address. Counted separately from `refused_version`
    /// because the two mean opposite things about a shard: a version
    /// refusal is a client that needs updating, an auth refusal is a shard
    /// doing its job.
    pub refused_auth: AtomicU64,
    /// Joins refused because the chain says this wallet holds no copy
    /// (`REFUSE_TICKET`, `entitle.rs`). **Only a definite on-chain zero
    /// lands here** — that is the whole point of keeping it apart from the
    /// counter below.
    pub refused_ticket: AtomicU64,
    /// Ticket checks that could not be answered — a timeout, an unreachable
    /// origin, an `entitled: null`. **Every one of these ADMITTED a player**,
    /// which is deliberate (an outage must not empty the shard) and is
    /// exactly why it is counted: a fail-open that nobody can see is a fail-
    /// open nobody fixes. A shard whose ticket door is armed and whose
    /// `refused_ticket` is 0 while this climbs is a shard checking nothing.
    pub entitle_unknown: AtomicU64,
    /// Roster sweeps that kicked somebody — a copy sold mid-session. Same
    /// rule: a definite zero and nothing else.
    pub entitle_kicked: AtomicU64,
    /// Skin-ownership reads (`skins.rs`) whose answer reached the sim.
    pub skins_read: AtomicU64,
    /// Skin-ownership reads that could not be answered. Unlike
    /// `entitle_unknown` these admit nothing: the sim keeps the set it had,
    /// so a player who just bought a skin simply cannot use it yet — which
    /// is why it is watched.
    pub skins_unknown: AtomicU64,
    /// Answers that found the skins ring full and were dropped. The client
    /// can ask again; a count here says it had to.
    pub skins_dropped: AtomicU64,
    /// Joins told their skins from the wallet's read inside the cooldown
    /// (`net.rs` `PlatformReads`) instead of asking the platform again.
    pub skins_replayed: AtomicU64,
    /// Name-and-picture reads (`faces.rs`) whose answer reached the sim, the
    /// ones that could not be answered (the player stays their address), and
    /// the ones that found the ring full. Not watched: a label, never a gate.
    pub faces_read: AtomicU64,
    pub faces_unknown: AtomicU64,
    pub faces_dropped: AtomicU64,
    pub faces_replayed: AtomicU64,
    /// Item-store price reads (`skins::prices_of`) whose answer reached the
    /// sim, and the ones that could not be answered. An unanswered read keeps
    /// the prices the store screen already shows.
    pub skin_prices_read: AtomicU64,
    pub skin_prices_unknown: AtomicU64,
    pub refused_full: AtomicU64,
    /// Declared agents refused `REFUSE_FULL` because the shard's
    /// `agent_seats` were taken — the seats kept for people doing their job,
    /// counted apart from `refused_full`, which is a shard with no room at all.
    pub refused_agents: AtomicU64,
    /// People refused `REFUSE_AGENTS` at the hello of an agent-only shard
    /// (`agents_only`): the door doing its job, counted apart from both of
    /// the above.
    pub refused_agents_only: AtomicU64,
    /// Handshakes that proved a banned wallet, or a guest's from a banned
    /// address, refused `REFUSE_ADMIN` at the door before claiming a slot
    /// (`admin::Bans`, `admin::GuestBans`).
    pub refused_banned: AtomicU64,
    /// Handshakes that proved a wallet already seated on another connection,
    /// refused `REFUSE_IN_USE` before claiming a slot (one wallet, one body).
    pub refused_in_use: AtomicU64,
    /// Joins for a wallet seated on another connection that closed the old
    /// session and waited for its body to sleep, then were seated on it.
    pub parked_in_use: AtomicU64,
    pub handshake_errors: AtomicU64,
    /// Input datagrams decoded and ringed.
    pub input_dg_ok: AtomicU64,
    /// Input datagrams that failed to decode (client-driven bytes; never a
    /// panic, always a count).
    pub input_dg_bad: AtomicU64,
    /// Input datagrams that decoded but carried a value the sim can never
    /// mean — a button bit outside `BTN_MASK` (NOW.md §5b). Counted apart
    /// from `input_dg_bad` because the two accuse differently: bad bytes
    /// are line noise or a broken client, a forged in-layout value is a
    /// client this version cannot have built. Dropped, never a disconnect —
    /// the datagram lane's loss policy is redundancy, not framing trust.
    pub input_dg_forged: AtomicU64,
    /// Inbound ring full — datagram dropped (redundancy re-carries).
    pub input_ring_drops: AtomicU64,
    /// Datagrams the dev netsim shim (`config.rs netsim`) held for their
    /// fake latency, both lanes. Zero on every shard with the knob unset.
    pub netsim_delayed: AtomicU64,
    /// Datagrams the shim discarded: the loss roll, plus a delay line at
    /// its bound (drop, counted — a dev tool still states its policy).
    pub netsim_dropped: AtomicU64,
    /// Snapshots encoded and handed to rings.
    pub snap_sent: AtomicU64,
    /// Outbound ring full — that client skipped a snapshot.
    pub snap_ring_skips: AtomicU64,
    /// send_datagram refused (too large / not connected).
    pub snap_send_errors: AtomicU64,
    /// Entities refused by the encoder's range check — a sim bug counter,
    /// asserted zero in tests.
    pub encode_range_errors: AtomicU64,
    /// Interest entities a snapshot could not carry — the datagram budget
    /// or `MAX_SNAPSHOT_ENTITIES` refused them and the accumulator re-offers
    /// them next time (`core.rs` `encode_snapshot`).
    ///
    /// **Not an error counter, and that is why it needs to exist.** Shedding
    /// is the designed degradation: the snapshot sheds entities rather than
    /// fragmenting, which is correct and is what keeps a 1% loss rate from
    /// becoming 9.5% (NETCODE.md §3). But it was previously the only path in
    /// the whole pipeline by which quality drops under load with *nothing*
    /// recording it — `snapshot_budget.rs` proves the budget holds and could
    /// not tell you how close it runs. A shard where this climbs is a shard
    /// whose players are seeing staler bodies than the design promises, and
    /// before this counter the only symptom was a complaint.
    /// `reference/NETWORK.md` §3 is the reason: their fragmentation bug and
    /// their Lidgren stall were both found by instrumentation, not by
    /// reasoning about the code.
    pub snap_entities_shed: AtomicU64,
    /// Interest entities a snapshot **offered** the fill — the ranked
    /// candidate list, one count per candidate per snapshot, summed over
    /// every client.
    ///
    /// The denominator `snap_entities_shed` has never had. A shard that has
    /// shed a million entities is either healthy (it offered ten million) or
    /// on fire (it offered a million and one), and nothing in the pipeline
    /// could tell those apart: shedding is a *ratio*, and only one half of
    /// it was counted. This is the other half, and it is also the only
    /// number that says how much work the AOI fill is actually doing —
    /// `NOW.md` §0's 100-bot soak exists to decide whether the linear scan
    /// needs a spatial structure, and that decision is this counter divided
    /// by `ticks`.
    ///
    /// The client's own entity is **not** counted. It rides ahead of the
    /// ranked list, is never a candidate, and the budget is never allowed to
    /// refuse it; counting it would add a constant `snapshots × 1` to this
    /// and to `snap_entities_sent` alike and flatter the ratio.
    ///
    /// That exclusion, and the placement of the bump *below* the own-entity
    /// `return None`, are both invisible to the identity `snap_entities_sent`
    /// names — three counters can agree with each other while all three are
    /// wrong the same way. What sees them is `snapshot_budget.rs`
    /// `the_offered_counter_is_the_interest_set_and_nothing_else`, which sums
    /// the interest flags independently over the snapshots that went out and
    /// requires this counter to equal that sum.
    pub snap_candidates: AtomicU64,
    /// Interest entities a snapshot **carried** of what it was offered —
    /// `snap_candidates` minus `snap_entities_shed`, counted rather than
    /// derived so the three can be checked against each other
    /// (`snapshot_budget.rs` `the_fill_counts_what_it_offered_and_what_it_
    /// carried` asserts the identity, which is the only thing that notices
    /// if one of them starts describing a different pass).
    ///
    /// Distinct from `snap_sent`, which counts **snapshots**: this counts
    /// the entity records inside them, and excludes the own entity for the
    /// reason `snap_candidates` gives.
    pub snap_entities_sent: AtomicU64,
    /// Piece walks that reached the end — a client that has been sent every
    /// piece the store held when its walk began.
    ///
    /// Born as the other half of a restart counter, retired once nothing
    /// restarted: the class-S walks (pieces, then deployables and backpacks,
    /// `NOW.md` §0n1 item 2) read their store from the tail down, where the
    /// entry a swap-remove moves is always one already sent, so no removal
    /// walks a client back to zero (`core.rs` `drip_client` carries the
    /// argument; `reference/NETWORK.md` §9.2.1 the history). What is left
    /// is the operator's question: one completion per client per walk, so
    /// `completes` short of the join count is a shard where somebody is
    /// still waiting.
    pub piece_walk_completes: AtomicU64,
    /// Piece walks re-armed because the player walked `PIECE_REARM_CM` out
    /// from under the anchor the walk was aimed from (class-S interest v0,
    /// `interest.rs`).
    ///
    /// The *intended* restart, and it is the one number that says what the
    /// filter costs: a re-arm re-walks everything now in range rather than
    /// the difference, so `rearms` × the local base is the redundancy v0
    /// pays for having no chunk grid to subscribe to. Bounded by movement —
    /// at most one per 32 m travelled, ~5.8 s of sprinting — which is what
    /// kept it apart from the retired removal restart, whose bound was a
    /// raid's removal rate and therefore was not one.
    pub piece_walk_rearms: AtomicU64,
    /// Piece-store entries a walk scanned and skipped as out of interest.
    ///
    /// The filter's yield, and the honest denominator for it: `skipped`
    /// against `PIECE_SCAN_BATCH × walking ticks` says how much of the
    /// island a shard's clients are being spared, and a shard where it
    /// stays near zero is one whose players all stand in the same place —
    /// not one where the filter is off.
    pub piece_sync_skipped: AtomicU64,
    /// `EV_PIECE_PLACED` broadcasts a connection was not sent because the
    /// piece is outside its class-S interest.
    pub piece_events_skipped: AtomicU64,
    /// The deployable walk's `piece_walk_completes`, `piece_sync_skipped`
    /// and `piece_events_skipped` (`EV_DEPLOY_PLACED`): the same walk, aimed
    /// from the same anchor, over `world.deploys` (`NOW.md` §0n1 item 2).
    pub deploy_walk_completes: AtomicU64,
    pub deploy_sync_skipped: AtomicU64,
    pub deploy_events_skipped: AtomicU64,
    /// The same three for the backpack walk and `EV_BAG_DROPPED`.
    pub bag_walk_completes: AtomicU64,
    pub bag_sync_skipped: AtomicU64,
    pub bag_events_skipped: AtomicU64,
    /// And for the plant walk and `EV_PLANT` (farming v2): the same anchor,
    /// over `world.farm`.
    pub plant_walk_completes: AtomicU64,
    pub plant_sync_skipped: AtomicU64,
    pub plant_events_skipped: AtomicU64,
    /// Clients forced back to the zero-state baseline by a bookkeeping
    /// overflow (pending removals) — the honest escape hatch.
    pub forced_resyncs: AtomicU64,
    /// Event-lane messages accepted by per-connection rings.
    pub ev_sent: AtomicU64,
    /// What the island did, counted once per sim fact rather than once per
    /// listener: pieces and deployables placed, charges armed, and blows
    /// that landed on a structure (the killing one included). The
    /// population line reads these — a bot hears every broadcast, so its
    /// own tallies summed over a fleet counted each fact once per bot.
    pub pieces_placed: AtomicU64,
    pub deploys_placed: AtomicU64,
    pub charges_armed: AtomicU64,
    pub struct_hits: AtomicU64,
    /// Event-lane broadcasts a connection was not sent because it cannot
    /// see what the event is about. **One counter for two predicates**,
    /// because the operational question is the same one: how much of the
    /// fan-out is this shard's geometry saving. `EV_SWING` and `EV_SHOT`
    /// are body-addressed and go through `body_event_visible` (class-D
    /// interest); `EV_IMPACT` names a place rather than a body and goes
    /// through `point_event_visible` (the class-S anchor). Not an anomaly
    /// and deliberately not in `by_name` — a filter firing is the normal
    /// case, and `piece_events_skipped` sets that precedent. Read the
    /// other way it is the useful number: near zero on a shard whose
    /// players all stand in one place, and most of the fan-out on a shard
    /// where they do not.
    pub ev_interest_skipped: AtomicU64,
    /// Event-lane resyncs: a refused ring push or a dropped sim event
    /// restarted a client's harvested-set walk (limits.rs policy).
    ///
    /// **Two causes, one number** — which is why the two fields below
    /// exist. Refused-push resyncs are `ev_resyncs − ev_resyncs_dropped`;
    /// they are per-client and mean that one connection fell behind. The
    /// other cause is shard-wide and means the *sim* outran its per-tick
    /// event budget, which is a different problem with a different fix.
    /// Nothing could tell them apart until 2026-08-24.
    pub ev_resyncs: AtomicU64,
    /// Sim events `EventQueue` refused because a single tick produced more
    /// than `MAX_EVENTS_PER_TICK` of them (drop-newest, `world.rs`).
    ///
    /// **The cause, and it was recorded nowhere at all.** `EventQueue::
    /// dropped` is reset by `clear()` on the first line of every
    /// `World::tick`, so before this counter the only trace a drop ever
    /// left was its consequence — every connected client resyncing at
    /// once, indistinguishable from a hundred slow connections. Watched by
    /// name, unlike `ev_interest_skipped`: a filter firing is normal and
    /// this never is.
    pub ev_sim_dropped: AtomicU64,
    /// The subset of `ev_resyncs` caused by the above rather than by a
    /// refused push. One dropped sim event resyncs **every** connected
    /// client, so this moves in steps of the population and the two
    /// numbers together say how much of a resync storm one overflowing
    /// tick bought.
    pub ev_resyncs_dropped: AtomicU64,
    /// Event-lane stream writes that failed (connection dying).
    pub ev_send_errors: AtomicU64,
    /// C→S action frames decoded and ringed.
    pub actions_ok: AtomicU64,
    /// C→S action frames that failed to decode — client-driven bytes on
    /// the reliable lane, so the session drops (framing trust is gone).
    pub actions_bad: AtomicU64,
    /// C→S chat lines decoded and ringed.
    pub chat_ok: AtomicU64,
    /// C→S chat frames refused by the decoder — bad UTF-8, a control
    /// character, a forged length, a non-canonical line. Counted, never a
    /// dropped session: chat text is the one payload a *client bug* can
    /// plausibly malform, and killing the connection over a stray byte
    /// would be a worse outcome than swallowing it.
    pub chat_bad: AtomicU64,
    /// Chat lines the per-connection rate limiter refused (ALPHA.md §1:
    /// "rate-limited server-side"). The sender is not told; the line is
    /// simply not said.
    pub chat_rate_limited: AtomicU64,
    /// Chat lines dropped by a full inbound ring (limits.rs policy).
    pub chat_ring_drops: AtomicU64,
    /// Chat relays a recipient's event ring refused. Chat has no sync
    /// walk to restart, so unlike every other event this does not force
    /// an `ev_resync` — the line is simply lost, and counted. A teammate's
    /// map marks (`EventMsg::TeamPins`, v157) are counted here too: a relay
    /// with no walk either, mended by the next set the mate sends.
    pub chat_undelivered: AtomicU64,
    /// C→S voice frames decoded and ringed (v113).
    pub voice_ok: AtomicU64,
    /// C→S voice datagrams the decoder refused.
    pub voice_bad: AtomicU64,
    /// Voice frames the per-connection token bucket refused.
    pub voice_rate_limited: AtomicU64,
    /// Voice frames dropped by a full inbound ring.
    pub voice_ring_drops: AtomicU64,
    /// Voice frames from a talker with no living body to speak from.
    pub voice_unheard: AtomicU64,
    /// Voice frames handed to a listener's writer.
    pub voice_relayed: AtomicU64,
    /// Relayed voice frames a listener's full outbound ring refused.
    pub voice_out_drops: AtomicU64,
    /// Captions (v138, `scribe.rs`): utterances long and loud enough to be
    /// speech, ended by their talker.
    pub caption_utterances: AtomicU64,
    /// Utterances transcribed, and translations made.
    pub caption_transcribed: AtomicU64,
    pub caption_translated: AtomicU64,
    /// Utterances and lines left uncaptioned because an hour's spend was gone.
    pub caption_spent: AtomicU64,
    /// Frames, lines, service calls and captions dropped by a full ring or
    /// queue on the way.
    pub caption_dropped: AtomicU64,
    /// Service calls that failed.
    pub caption_failures: AtomicU64,
    /// Captions handed to a receiver's event ring.
    pub caption_sent: AtomicU64,
    /// Joins that arrived as a *saved* character rather than a fresh one
    /// (`store.rs`). The one number that says persistence is doing anything:
    /// a shard with a save file whose `saves_restored` stays 0 while
    /// `joins` climbs is remembering nobody, and that is a defect the
    /// operator can see without reading a log.
    pub saves_restored: AtomicU64,
    /// Joins that took over the body they left behind instead of reading a
    /// record — the sleeper path (`world.rs` `Command::Wake`). Counted
    /// beside `saves_restored` rather than folded into it because the two
    /// answer different questions: this one says sleepers are working, and
    /// a shard where it stays 0 while `sleepers_evicted` climbs is one
    /// where bodies are being reaped before their owners get back.
    pub takeovers: AtomicU64,
    /// Sleeping bodies deleted to free a slot for a join (`world.rs`
    /// `Command::Evict` — two-phase, so the victim's current save was
    /// filed first; the policy is `ShardCore::evict_victim`). Mirrored out
    /// of `World::evictions`; this is the operator-facing copy. Nonzero
    /// means the shard is past `MAX_PLAYERS` distinct recent visitors and
    /// somebody came back to a record instead of a body.
    pub sleepers_evicted: AtomicU64,
    /// Bodies asleep in the world right now — a gauge, not a counter, set
    /// each publish rather than bumped.
    pub sleepers: AtomicU64,
    /// Whole worlds written to disk (`worldfile.rs`). The number that says
    /// world persistence is doing anything, and the one to look at first
    /// when a restart loses a base.
    pub world_saves_written: AtomicU64,
    /// World saves the cadence asked for and could not take, because no
    /// buffer had come back from the store thread yet — the stated overflow
    /// policy of `WORLD_RING_CAP` (skip, never wait). A shard where this
    /// climbs is one whose disk cannot keep up with its own save interval,
    /// and the fix is a longer `world_save_interval_ticks` and not a deeper
    /// queue: the next save takes a *fresher* world, so a skip costs
    /// nothing a later save does not replace.
    pub world_saves_skipped: AtomicU64,
    /// World writes that failed at the filesystem. A shard that cannot
    /// persist keeps running, exactly as it does for a player record —
    /// dropping everyone because a disk filled is worse than forgetting.
    pub world_save_errors: AtomicU64,
    // ── Transport telemetry (NETCODE.md §2.2) ───────────────────────────
    //
    // Read off quinn's own `ConnectionStats` in `writer_task`, one sample
    // every `NET_SAMPLE_EVERY` polls. **Deltas, not gauges**, for the four
    // counters below: each sample adds what changed since that connection's
    // previous sample, so the shard total keeps meaning something as
    // connections come and go. A gauge would read whatever the last player
    // to be sampled happened to have.
    //
    // Why this exists at all: until 2026-08-15 nothing in `crates/` called
    // `stats()`, `rtt()` or any other transport reading, so every congestion
    // claim in `NETCODE.md` was unfalsifiable and the 100-bot soak's
    // headline (16.5 kB/s/client) was a ceiling somebody computed rather
    // than a number anybody measured.
    /// Packets quinn's loss detection declared lost, summed over every
    /// connection. The first number to look at when players report rubber-
    /// banding: `snap_send_errors` says *we* refused to send, this says the
    /// path ate it.
    pub net_lost_packets: AtomicU64,
    /// Packets sent, same summing. Only useful beside `net_lost_packets` —
    /// a loss *rate* is the reading, and neither half means much alone.
    pub net_sent_packets: AtomicU64,
    /// Times the congestion controller reacted to loss. §2.1 names this as
    /// the real risk: CUBIC halves cwnd here, and a collapsed window at
    /// 100 ms RTT can fall below our 30 Hz send rate. Climbing steadily is
    /// the signal to A/B `cc = "bbr"`.
    pub net_congestion_events: AtomicU64,
    /// Times a path black hole was detected (MTU dropped to the floor).
    /// Rare and load-bearing when nonzero — it means somebody's path is
    /// silently eating full-size datagrams.
    pub net_black_holes: AtomicU64,
    /// Worst round-trip seen since boot, in microseconds — `fetch_max`, so
    /// a high-water mark rather than a current reading. A gauge of "now"
    /// across 100 connections has no single value; the worst does.
    pub net_rtt_us_max: AtomicU64,
    /// Each connection's own round trip now, the bound on its acks
    /// ([`SlotRtt`]).
    pub slot_rtt_us: SlotRtt,
    /// Path MTU from the most recent sample, in bytes. A plain last-writer-
    /// wins gauge and deliberately not a min: what it answers is "did
    /// DPLPMTUD get above the 1 200 floor", and any recent connection
    /// answers that.
    pub net_mtu_last: AtomicU64,
    /// **What the OS actually granted for the UDP receive buffer**, read
    /// back after the bind rather than assumed from what we asked for
    /// (`net::bind_udp`). This is the whole point of the readback: Linux
    /// caps the request at `net.core.rmem_max` *silently*, so a shard can
    /// ask for 8 MiB, get ~208 KiB, and nothing anywhere would say so.
    /// Compare against `net_rcvbuf_asked`.
    pub net_rcvbuf_bytes: AtomicU64,
    /// What we asked for. Present so the pair can disagree out loud.
    pub net_rcvbuf_asked: AtomicU64,
    /// Granted UDP send buffer, same readback and the same reason.
    pub net_sndbuf_bytes: AtomicU64,
    /// Asked-for UDP send buffer.
    pub net_sndbuf_asked: AtomicU64,
    // ── Lane bytes (NOW.md §0q item 4, "real bytes") ────────────────────
    //
    // The soak's headline bandwidth number was a **ceiling** — budget ×
    // rate × clients, computed by hand — because nothing in the shard had
    // ever counted a byte. These four pairs are the measurement, and they
    // are four pairs rather than one number for two reasons.
    //
    // **The lanes are counted apart** because they degrade apart: the
    // datagram lane sheds under budget pressure and the stream lane
    // backpressures, so a single conflated total would move for reasons an
    // operator could not tell apart, which is worse than no number.
    //
    // **Bytes carry a count** because bytes alone cannot separate "more
    // packets" from "fatter packets" — the same kB/s is a snapshot rate
    // problem or an AOI fill problem depending on which half moved, and
    // those have opposite fixes.
    //
    // **Aggregate, not per-client**, deliberately: the send/receive sites
    // hold a slot index into `SlotTable`, which is a table of state *words*
    // and nothing else, so a per-client byte table would be a new structure
    // invented for a counter. The per-client half already exists on the
    // other end — `botclient::BotReport` measures one client's own bytes and
    // `bin/bots` prints a line per bot — so a soak gets its distribution
    // there and its shard truth here, divided by the `players` gauge.
    //
    // **Payload bytes, on the steady-state lanes.** What QUIC then spends on
    // headers, ACKs and encryption is not here; `net_sent_packets` is, so the
    // two together are the overhead ratio. The handshake is excluded too — a
    // per-join constant is not part of a rate, and threading a counter
    // through five accept-path helpers to say so would buy nothing.
    /// Snapshot datagram payload bytes the socket **accepted** — counted on
    /// `Ok` from `send_datagram` and nowhere else, so an oversize refusal or
    /// a dead connection moves `snap_send_errors` and leaves this alone.
    /// Bytes we asked to send are not bytes that went (`net_rcvbuf_bytes`
    /// exists for the same reason one lane up).
    pub net_dg_out_bytes: AtomicU64,
    /// Snapshot datagrams accepted. `net_dg_out_bytes / this` is the mean
    /// snapshot size, which is the number `DATAGRAM_BUDGET_BYTES` is a
    /// ceiling for and which nothing has ever compared against it.
    pub net_dg_out_count: AtomicU64,
    /// Input datagram payload bytes that **arrived**, counted before the
    /// decode and regardless of it: a forged or malformed datagram cost the
    /// same path the same bytes, and a bandwidth number that only counted
    /// the well-formed ones would flatter a shard under exactly the load it
    /// matters under.
    pub net_dg_in_bytes: AtomicU64,
    /// Input datagrams that arrived. Sums with `input_dg_ok` +
    /// `input_dg_bad` + `input_dg_forged`, which is the cross-check.
    pub net_dg_in_count: AtomicU64,
    /// Event-lane bytes written to the reliable stream, **length prefix
    /// included** — the prefix is on the wire, so a count that left it out
    /// would understate the lane by two bytes per frame, and the event lane
    /// is the one that sends many small frames.
    pub net_stream_out_bytes: AtomicU64,
    /// Event-lane frames written. Counted only on a write that returned
    /// `Ok`; a frame that died half-written is counted as `ev_send_errors`
    /// and its partial bytes are deliberately not guessed at.
    pub net_stream_out_frames: AtomicU64,
    /// C→S action/chat bytes read off the reliable stream, prefix included
    /// and counted before the demux, so a chat line the limiter refuses
    /// still cost what it cost.
    pub net_stream_in_bytes: AtomicU64,
    /// C→S frames read.
    pub net_stream_in_frames: AtomicU64,
    /// Connection attempts answered with a QUIC Retry — the address had not
    /// proved it can receive, and the shard was busy enough to make it
    /// prove that before spending a handshake. Costs a legitimate joiner one
    /// extra round trip and costs a spoofed source everything.
    pub admit_retried: AtomicU64,
    /// Connection attempts refused before any handshake, because in-flight
    /// handshakes were past the hard cap. Distinct from `refused_full`,
    /// which is a *polite* refusal carrying a reason to a client that
    /// completed a handshake; this one is a flood defence and says nothing.
    pub admit_refused: AtomicU64,
    /// Sessions refused (HTTP 429) once their QUIC handshake completed,
    /// because their source already held `ADMIT_PER_SOURCE` handshakes.
    pub refused_per_source: AtomicU64,

    /// **The storage thread has written everything and stopped.** The one
    /// flag here, and it is not a statistic — it is how `bin/shard.rs`
    /// knows a graceful shutdown has actually reached the disk before it
    /// calls `exit`.
    ///
    /// Exact rather than timed, which matters because the alternative is a
    /// sleep somebody picked: the sim thread flushes and drops its
    /// producers, the accept loop drains until abandoned and drops its own,
    /// the storage thread drains until *its* rings are abandoned and sets
    /// this. Every hop waits on a producer being dropped, so the chain ends
    /// exactly when the last byte is written and not a moment that happened
    /// to look long enough.
    pub store_stopped: AtomicBool,
    /// The wipe clock reached zero (`wipe.rs`): the sim thread raised the
    /// shutdown flag, and `bin/shard.rs` applies the wipe to the flushed
    /// files and exits for the supervisor to restart.
    pub wipe_due: AtomicBool,
    /// The wipe that came due takes the blueprints.
    pub wipe_blueprints: AtomicBool,
    /// The restart clock reached zero (`wipe::Restart`): like `wipe_due`, the
    /// sim thread raised the shutdown flag, and `bin/shard.rs` exits once the
    /// flush is down for the supervisor to start the shard again.
    pub restart_due: AtomicBool,
    /// The shard was booted agent-only (`agents_only`). Raised once at
    /// spawn and never lowered: what `status.json` says this island is.
    pub agents_only: AtomicBool,
    /// A restart asked for from outside the game (SIGUSR1, `bin/shard.rs`):
    /// its minutes plus one, 0 for none. The sim thread takes it on its
    /// once-a-second poll.
    pub restart_asked: AtomicU64,
    /// When a pending restart stops the shard, unix seconds, 0 for none. A
    /// gauge for `status.json`, whose `restart_at` key also tells a deploy
    /// that this shard takes SIGUSR1 as a countdown (`ci/deploy_shard.sh`).
    pub restart_at: AtomicU64,
    /// When the next wipe is, unix seconds, 0 for none. A gauge the sim
    /// thread mirrors off its clock, for `status.json`.
    pub next_wipe: AtomicU64,
    /// The wipe now running (1 for a shard's first world), the act, and how
    /// many of the island's works are lit out of how many exist — the
    /// server's progression, mirrored like `next_wipe` for `status.json`.
    pub wipe: AtomicU64,
    pub act: AtomicU64,
    pub works_lit: AtomicU64,
    pub works_total: AtomicU64,
    /// A world blob the sim thread refused, which `bin/shard.rs` had
    /// already accepted into a trial world. Unreachable by construction and
    /// counted anyway, because the alternative to counting it is a shard
    /// silently running a fresh island under everybody's bases.
    pub world_load_errors: AtomicU64,
    /// Records handed to the store's index — a leave, the autosave sweep
    /// finding a player whose state moved, or the shutdown flush taking
    /// every connected player on the way down (`net.rs`, the sim thread's
    /// tail). Those are the only three producers.
    pub saves_taken: AtomicU64,
    /// Records that pushed another player out: the table was full, so the
    /// least recently saved slot was taken (`store.rs`'s stated overflow
    /// policy). A shard where this climbs is remembering more distinct
    /// players than `MAX_SAVED_PLAYERS` holds, and somebody is losing a base
    /// every time it ticks up.
    pub saves_evicted: AtomicU64,
    /// Records a full table would not file: a newcomer worth less than
    /// everyone it could push out, or past the table's eviction budget
    /// (`store.rs` `SaveStore::put`). A climb is a flood of new wallets.
    pub saves_refused: AtomicU64,
    /// Records dropped because a ring between the sim, the index and the
    /// file was full. Bounded-everything's stated cost: freshness, never
    /// latency — the next sweep re-takes the same player.
    pub save_ring_drops: AtomicU64,
    /// Records written to disk and flushed.
    pub saves_written: AtomicU64,
    /// Write or flush failures. A shard that cannot persist keeps running —
    /// dropping every player because a disk is full would be a worse
    /// outcome than a shard that forgets — so this is the only place that
    /// failure is visible.
    pub save_write_errors: AtomicU64,
    /// Side files (`slot::FileMsg`: the gift ledger, the teams) the store
    /// thread failed to write. The sim reads it on the world-save cadence
    /// and hands both files over again (`net.rs` `retry_side_files`).
    pub side_file_errors: AtomicU64,
    // No counter for records refused at load, deliberately: corruption is a
    // boot-time fact about a file, not a running rate, so it is reported once
    // in the line that says the shard came up (`store::SaveLoad`, printed by
    // `bin/shard.rs`). A counter nothing ever writes reads as "this never
    // happens" rather than "nobody is counting".
    /// Admin kicks and bans that took effect (admin v0).
    pub admin_kicked: AtomicU64,
    /// Admin acts refused: not on the allowlist, an unknown verb, a target
    /// who had already left, or a full ring. **One counter for all four**,
    /// because the anomaly log carries which — a counter answers "is this
    /// happening", the log answers "what happened".
    pub admin_refused: AtomicU64,
    /// Bans lifted by `/unban` (a miss or an ambiguous prefix is an
    /// `admin_refused`); an `/unban guests` that lifted any counts once.
    pub admin_unbanned: AtomicU64,
    /// Anomaly records the log ring refused (`anomaly.rs`, wall 4's drop
    /// policy). **Deliberately not in `anomaly::WATCHED`**: a full log ring
    /// logging its own overflow is the one line guaranteed to make the
    /// overflow worse.
    pub anomaly_dropped: AtomicU64,
    /// Play log records a full ring refused (`playlog.rs`).
    pub play_dropped: AtomicU64,

    // ── Spectators (`NETCODE.md` §2.3) ─────────────────────────────────────
    /// Occupied spectator seats right now — a gauge like `players`, mirrored
    /// off `ShardCore::spectators` each tick. Never counted in `players`.
    pub spectators: AtomicU64,
    /// Watchers seated (the sim accepted the seat).
    pub spectate_joins: AtomicU64,
    /// Watchers refused `REFUSE_WATCH`: the door is shut, the target is not
    /// here, or it did not consent. One counter for all three, like the code.
    pub spectate_refused: AtomicU64,
    /// Watchers refused `REFUSE_WATCH_FULL`: the shard's seats or the
    /// target's per-target cap were full.
    pub spectate_full: AtomicU64,
    /// Seats closed `REFUSE_WATCH_ENDED` because their target left.
    pub spectate_ended: AtomicU64,
    /// Datagrams from a spectator that carried an input frame — refused and
    /// dropped (never a disconnect; the datagram lane's loss policy). Our
    /// client never builds one, so a nonzero reading is a forged client.
    pub spectate_input_refused: AtomicU64,
    /// Reliable frames (an action, a chat line) from a spectator. The seat is
    /// closed on the first: a watcher has no reliable C→S lane at all.
    pub spectate_actions_refused: AtomicU64,
    /// Seats resynced because a mirrored copy was refused (a full ring) or
    /// the sim dropped events — also counted in `ev_resyncs`.
    pub spectate_resyncs: AtomicU64,
    // ── The trust ledger (`trustlog.rs`, `PLAYERS.md` wall 3) ──
    /// Trust rows the sim minted and the drain read, logged or not.
    pub trust_rows: AtomicU64,
    /// Rows dropped because the ring to the log writer was full. Each run of
    /// them is also written into the log as a `gap` line. Watched.
    pub trust_ring_drops: AtomicU64,
    /// Rows the sim's own ring refused. Unreachable by `sim_core::trust`'s
    /// derivation and counted, so a broken derivation is loud. Watched.
    pub trust_sim_overflow: AtomicU64,
    /// Rows minted on a shard with no trust log configured: the ledger is
    /// not being kept, and this is where that shows.
    pub trust_unlogged: AtomicU64,

    // ── Aim staleness (findings/lagcomp-design-20260818.md §7 slice 1) ──
    //
    // **How far behind the world a fight actually is, measured instead of
    // computed.** `combat::strike` resolves a swing against present server
    // positions and nothing anywhere said how stale the aim was when it was
    // taken — so every constant in `NETCODE.md` §8's rewind design was a
    // doc's arithmetic (RTT + interp delay, off a table of assumed RTTs).
    // These six counters are the arithmetic's replacement.
    //
    // **What is measured, exactly.** An input datagram arriving with
    // `snapshot_ack = S` is the client saying *"the newest world I had
    // applied when I made these frames is server tick S"*; the frame is
    // then executed at server tick `T`. `T − S`, in ticks, is the whole
    // number: it folds RTT, the input-buffer depth and the client's own
    // scheduling together, and it contains no clock (`CLAUDE.md`: a gate
    // that waits on a clock is not a gate — and a *statistic* on a clock
    // is not a statistic either, on a box whose load nobody recorded).
    //
    // **This is the RAW number and it deliberately omits one term.** §2.2's
    // favour formula is `(T − S) + INTERP_DELAY_TICKS − REWIND_ACK_BIAS_TICKS`.
    // **Both constants have one home now** — `sim_core::limits`, since slice
    // 2 — so the reason this stayed raw has expired and only the instruction
    // survives it. `INTERP_DELAY_TICKS` (4) and `REWIND_ACK_BIAS_TICKS` (1)
    // are importable from here, and `client-core/src/interp.rs` declares
    // neither; this comment said the move was still owed until slice 3
    // (2026-08-30), which is the drift `CLAUDE.md` opens with, in the file
    // whose whole job is to hand a number to a later slice.
    //
    // It stays raw anyway, and now for a better reason than availability:
    // adding a constant to a measured number is arithmetic anybody can do,
    // and the thing worth storing is the part **only the server knows**.
    // Slice 5 is what applies the formula, at the one site that mints the
    // favour (`core.rs`). So: read these as raw `T − S`, and **do not
    // double-count the two constants here** — that is the whole of the
    // handoff, and it is the sentence slice 5 must not misread.
    //
    // **Aggregate, not per-client**, for the reason the lane-byte block
    // above gives: the per-client half already exists on the other end
    // (`botclient::BotReport`), and a per-client table here would be a
    // structure invented for a counter.
    /// Frames executed whose staleness was measurable and believed.
    /// `aim_stale_sum / this` is the mean, in ticks, and neither half means
    /// anything alone — which is why the pair is a pair.
    pub aim_stale_samples: AtomicU64,
    /// Total staleness over those samples, in ticks.
    pub aim_stale_sum: AtomicU64,
    /// Worst staleness since boot, in ticks — `fetch_max`, a high-water
    /// mark. A mean over 100 clients has no single worst case; this does,
    /// and a rewind depth is chosen against the tail, never the middle.
    pub aim_stale_max: AtomicU64,
    /// Frames executed whose staleness was **not** measurable: the client
    /// had not yet acked a snapshot this shard sent, so its `snapshot_ack`
    /// is the `0` `ClientView::ack_fields` returns before the first
    /// snapshot lands. Counted rather than skipped, because a silent skip
    /// and a zero-staleness sample are indistinguishable in a mean, and the
    /// honest reading of "the shard's uptime, in ticks, as one player's
    /// lag" is *no measurement* rather than an enormous one.
    pub aim_stale_unacked: AtomicU64,
    /// Frames whose measured staleness exceeded [`AIM_STALE_CEILING_TICKS`]
    /// — a client naming a snapshot older than the server's own sent ring
    /// can corroborate. See that constant for the derivation and the
    /// refuse-and-count policy.
    pub aim_stale_refused: AtomicU64,
    /// The distribution: index `n` counts samples of exactly `n` ticks for
    /// `n < AIM_STALE_BUCKETS − 1`, and the last index counts everything at
    /// or above it. See [`AIM_STALE_BUCKETS`] for why the top edge is 7.
    pub aim_stale_hist: [AtomicU64; AIM_STALE_BUCKETS],

    // ── Where a tick's time goes ──
    //
    // One log2-µs histogram per phase of the shard loop (`core::Phase`, plus
    // the whole tick in the last row), filled every tick by `net::sim_thread`.
    // Totals since boot, like every counter here: a window is two polls of
    // `/status.json` and a subtraction. The max is the worst single tick.
    pub phase_hist: [[AtomicU64; PHASE_BUCKETS]; PHASE_ROWS],
    pub phase_max_us: [AtomicU64; PHASE_ROWS],

    // ── The favour actually granted (lagcomp slice 5) ──
    //
    // **Whether lag compensation is on, and how much of it a shard is
    // handing out.** The block above measures what the server *knows*;
    // these four say what it *did* with it. They exist because the failure
    // this slice repairs was invisible: every piece of the rewind — the
    // ring, the clamp, the type, `combat::strike`'s reader and
    // `ranged::hitscan`'s — shipped and passed its gates while
    // `core.rs` handed the sim a hard-coded `favour: 0`, so the feature was
    // dead code with a green wall in front of it for three passes. A number
    // on `/status.json` is what makes "is it on" a question anybody can
    // answer without reading the source.
    //
    // Written at the mint site from the **same binding** the command
    // carries, never re-derived — a counter that calls `favour_for` a
    // second time would agree with itself and say nothing about the
    // command (`CLAUDE.md`: a naive rebuild that calls the function under
    // test is a rebuild of nothing).
    //
    // ⚠ **And that is still not enough to prove the value arrives, which
    // was measured rather than assumed.** Binding once makes the counter
    // honest about the code as written; it does not make it a *gate*,
    // because the two lines can be separated and every assertion is on
    // this side of the split. Restoring `favour: 0` at the command leaves
    // all sixteen arithmetic gates green. These are a **diagnostic**
    // — what a shard is doing, on `/status.json` — and the thing that
    // holds the feature is a gate on the consequence:
    // `lagcomp_measure::a_stale_aim_lands_a_swing_the_live_world_would_
    // have_missed` asserts hp, on the far side of the sim.
    // `findings/note-20260830-the-counter-that-could-not-see-the-command.md`.
    /// Frames minted with a nonzero favour — i.e. verbs that will resolve
    /// against a rewound body. `favour_sum / this` is the mean depth **of
    /// the frames that got one**, which is the honest denominator: folding
    /// in the zeros would average a fresh client's aim together with a
    /// client that has never acked, and those are not the same number.
    pub favour_granted: AtomicU64,
    /// Total ticks of rewind granted over those frames.
    pub favour_sum: AtomicU64,
    /// Frames whose computed favour hit [`REWIND_MAX_TICKS`] and was
    /// clamped down to it. **This is the operator's question, not a load
    /// gauge**: it is the fraction of fights the 500 ms ceiling is actually
    /// binding, which is the evidence for moving that number and the only
    /// thing `aim_stale_hist`'s top bucket could not say (it counts raw
    /// staleness ≥ 7; the favour clamps at 15 from a raw of about 10).
    pub favour_clamped: AtomicU64,
    /// Frames whose claimed view sat more than
    /// [`FAVOUR_DISAGREE_BAND_TICKS`] behind the server's own evidence of
    /// what the client had received, or, on every datagram for
    /// [`FAVOUR_DISAGREE_PERSIST_TICKS`], behind what its transport round
    /// trip explains ([`rtt_age_bound`]), so the claim was corrected down
    /// before a favour was minted (`ShardCore::push_input`).
    ///
    /// **One of the two counters here that accuse somebody** (with
    /// `favour_playout_high`), which is why both are in `anomaly::WATCHED`
    /// — the shape is a client acking backwards to buy rewind depth it has
    /// not earned. Reordering is absorbed by the band; see
    /// [`FAVOUR_DISAGREE_BAND_TICKS`].
    pub favour_disagree: AtomicU64,
    /// Frames whose minted favour was lowered by the playout bound: the
    /// reported playout (wire v61) sat above what this connection's own ack
    /// history supports (`ClientNetState::playout_cap`), or the whole
    /// favour more than [`FAVOUR_CAP_BAND_TICKS`] above what its round trip
    /// explains ([`favour_cap`]), and the cap cost it rewind. A client
    /// asking to be rewound further than its link explains.
    pub favour_playout_high: AtomicU64,
}

impl ShardStats {
    pub fn bump(field: &AtomicU64) {
        field.fetch_add(1, Ordering::Relaxed);
    }

    /// Add `n` to a counter in one operation. `bump` in a loop is the same
    /// number and a different cost — and for `snap_entities_shed` it is also
    /// the wrong number, because an entity can be refused twice on one pass
    /// and must be counted once (`core.rs` says where).
    pub fn add(field: &AtomicU64, n: u64) {
        field.fetch_add(n, Ordering::Relaxed);
    }

    /// Record one message on a lane: its count and its bytes, in one call.
    ///
    /// Paired on purpose. Two `add` calls at the site are the same two
    /// atomics right up until somebody adds a lane and writes one of them,
    /// and a byte total with no message count cannot tell "more packets"
    /// from "fatter packets" — which is the whole reason the byte counters
    /// come in pairs (see the lane-bytes block above).
    pub fn add_msg(count: &AtomicU64, bytes: &AtomicU64, n: usize) {
        count.fetch_add(1, Ordering::Relaxed);
        bytes.fetch_add(n as u64, Ordering::Relaxed);
    }

    pub fn get(field: &AtomicU64) -> u64 {
        field.load(Ordering::Relaxed)
    }

    /// Fold one executed input frame into the aim-staleness distribution.
    ///
    /// `now` is the low 16 bits of the server tick the frame is about to be
    /// executed at; `view` is the stamp `ClientNetState::consume_input`
    /// returned — the snapshot ack the frame's first datagram carried, or
    /// `None` for a client that has not yet acked anything.
    ///
    /// **The subtraction is 16-bit and wrapping, and that is the whole
    /// point of it being here rather than at the call site.** `World::tick`
    /// is a `u64` and `snapshot_ack` is the tick's low 16 bits, so a shard
    /// crosses the u16 boundary every 65 536 ticks — **36 minutes and 24
    /// seconds at `TICK_HZ`** — and a widening subtraction would report
    /// ~65 500 ticks of staleness for every fight for the rest of the
    /// wipe. `on_acks` already reads the field this way (`client.rs`: the
    /// ring holds far under the u16 ambiguity window) and this agrees with
    /// it. Gated by `lagcomp_measure.rs`, across the boundary specifically.
    pub fn record_aim_stale(&self, now: u16, view: Option<u16>) {
        let Some(ack) = view else {
            Self::bump(&self.aim_stale_unacked);
            return;
        };
        let raw = now.wrapping_sub(ack);
        if raw > AIM_STALE_CEILING_TICKS {
            Self::bump(&self.aim_stale_refused);
            return;
        }
        Self::bump(&self.aim_stale_samples);
        Self::add(&self.aim_stale_sum, raw as u64);
        self.aim_stale_max.fetch_max(raw as u64, Ordering::Relaxed);
        self.aim_stale_hist[(raw as usize).min(AIM_STALE_BUCKETS - 1)]
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Fold one minted favour into the counters. **Takes the value, never
    /// the inputs** — the caller passes the same binding it puts on
    /// `Command::Input`, so the counter cannot disagree with the command;
    /// handing this `(now, view)` and letting it call `favour_for` again
    /// would be a second derivation that agrees with itself and proves
    /// nothing about what the sim was told.
    ///
    /// A favour of zero is deliberately not counted: it is the absence of
    /// the feature, it is what every non-server command carries, and
    /// counting it would put "a client that has never acked" in the same
    /// average as "a fight on a fast link".
    pub fn record_favour(&self, favour: u8) {
        if favour == 0 {
            return;
        }
        Self::bump(&self.favour_granted);
        Self::add(&self.favour_sum, favour as u64);
        if favour == REWIND_MAX_TICKS {
            Self::bump(&self.favour_clamped);
        }
    }

    /// File one phase's time for this tick (`row` is a `core::Phase` index
    /// or [`PHASE_TICK`]).
    pub fn record_phase(&self, row: usize, us: u64) {
        let Some(hist) = self.phase_hist.get(row) else {
            return;
        };
        let b = ((u64::BITS - us.leading_zeros()) as usize).min(PHASE_BUCKETS - 1);
        Self::bump(&hist[b]);
        self.phase_max_us[row].fetch_max(us, Ordering::Relaxed);
    }

    /// The bucket's upper edge in µs below which `pct` percent of a phase's
    /// ticks fell — an over-estimate by at most 2×, which is the price of a
    /// histogram that costs one atomic add a phase. Zero with no samples.
    pub fn phase_pct_us(&self, row: usize, pct: u64) -> u64 {
        let hist = &self.phase_hist[row];
        let total: u64 = hist.iter().map(Self::get).sum();
        if total == 0 {
            return 0;
        }
        let want = (total * pct).div_ceil(100);
        let mut seen = 0;
        for (b, n) in hist.iter().enumerate() {
            seen += Self::get(n);
            if seen >= want {
                return 1 << b;
            }
        }
        1 << (PHASE_BUCKETS - 1)
    }

    /// Publish a gauge — a number that is *read off* the world each tick
    /// rather than accumulated, so it must be assigned and never bumped.
    pub fn set(field: &AtomicU64, v: u64) {
        field.store(v, Ordering::Relaxed);
    }

    /// Raise a flag. `Release`/`Acquire` rather than `Relaxed`, unlike every
    /// counter here: `store_stopped` is read to decide that *other* writes —
    /// the file the storage thread just closed — have happened, and a
    /// relaxed store would let the reader see the flag without seeing the
    /// work. A counter nobody orders anything against does not need this;
    /// a handshake does.
    pub fn raise(field: &AtomicBool) {
        field.store(true, Ordering::Release);
    }

    pub fn raised(field: &AtomicBool) -> bool {
        field.load(Ordering::Acquire)
    }

    /// A counter by its field name — the anomaly sweep's whole interface
    /// (`anomaly::WATCHED`).
    ///
    /// **A match rather than reflection, and the table below is the point**:
    /// Rust has no field lookup by string, so the alternative was for the
    /// sweep to hold references to thirty counters and for every future
    /// counter to need threading through. Here a name that does not resolve
    /// is `None` and a gate catches it
    /// (`anomaly::the_watch_list_names_real_counters`), which is a louder
    /// failure than a silently unwatched field.
    ///
    /// Only the counters worth watching are listed; load gauges are absent
    /// for the reason `WATCHED`'s doc gives.
    pub fn by_name(&self, name: &str) -> Option<&AtomicU64> {
        Some(match name {
            "ticks_dropped" => &self.ticks_dropped,
            "refused_version" => &self.refused_version,
            "refused_build" => &self.refused_build,
            "refused_auth" => &self.refused_auth,
            "refused_ticket" => &self.refused_ticket,
            "refused_full" => &self.refused_full,
            "refused_banned" => &self.refused_banned,
            "refused_in_use" => &self.refused_in_use,
            "parked_in_use" => &self.parked_in_use,
            "refused_per_source" => &self.refused_per_source,
            "entitle_unknown" => &self.entitle_unknown,
            "entitle_kicked" => &self.entitle_kicked,
            "skins_unknown" => &self.skins_unknown,
            "skins_dropped" => &self.skins_dropped,
            "skin_prices_unknown" => &self.skin_prices_unknown,
            "handshake_errors" => &self.handshake_errors,
            "input_dg_bad" => &self.input_dg_bad,
            "input_dg_forged" => &self.input_dg_forged,
            "input_ring_drops" => &self.input_ring_drops,
            "netsim_delayed" => &self.netsim_delayed,
            "netsim_dropped" => &self.netsim_dropped,
            "snap_ring_skips" => &self.snap_ring_skips,
            "snap_send_errors" => &self.snap_send_errors,
            "encode_range_errors" => &self.encode_range_errors,
            "snap_entities_shed" => &self.snap_entities_shed,
            "forced_resyncs" => &self.forced_resyncs,
            "ev_resyncs" => &self.ev_resyncs,
            "ev_sim_dropped" => &self.ev_sim_dropped,
            "ev_resyncs_dropped" => &self.ev_resyncs_dropped,
            "ev_send_errors" => &self.ev_send_errors,
            "actions_bad" => &self.actions_bad,
            "chat_bad" => &self.chat_bad,
            "chat_rate_limited" => &self.chat_rate_limited,
            "chat_ring_drops" => &self.chat_ring_drops,
            "chat_undelivered" => &self.chat_undelivered,
            "voice_bad" => &self.voice_bad,
            "voice_out_drops" => &self.voice_out_drops,
            "save_ring_drops" => &self.save_ring_drops,
            "saves_evicted" => &self.saves_evicted,
            "saves_refused" => &self.saves_refused,
            "save_write_errors" => &self.save_write_errors,
            "world_save_errors" => &self.world_save_errors,
            "world_load_errors" => &self.world_load_errors,
            "sleepers_evicted" => &self.sleepers_evicted,
            "admin_kicked" => &self.admin_kicked,
            "admin_refused" => &self.admin_refused,
            "play_dropped" => &self.play_dropped,
            "aim_stale_refused" => &self.aim_stale_refused,
            "favour_disagree" => &self.favour_disagree,
            "favour_playout_high" => &self.favour_playout_high,
            "spectate_input_refused" => &self.spectate_input_refused,
            "spectate_actions_refused" => &self.spectate_actions_refused,
            "trust_ring_drops" => &self.trust_ring_drops,
            "trust_sim_overflow" => &self.trust_sim_overflow,
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bucket edges are where an off-by-one hides: 0 µs, 1 µs and a
    /// power of two each land where `PHASE_BUCKETS`' doc says, and a
    /// percentile reads back the upper edge of the bucket it falls in.
    #[test]
    fn phase_buckets_and_percentiles() {
        let s = ShardStats::default();
        for us in [0, 1, 2, 3, 1000, 1024] {
            s.record_phase(PHASE_TICK, us);
        }
        let got: Vec<u64> = s.phase_hist[PHASE_TICK]
            .iter()
            .map(ShardStats::get)
            .collect();
        let mut want = vec![0u64; PHASE_BUCKETS];
        want[0] = 1; // 0
        want[1] = 1; // 1
        want[2] = 2; // 2, 3
        want[10] = 1; // 1000
        want[11] = 1; // 1024
        assert_eq!(got, want);
        assert_eq!(ShardStats::get(&s.phase_max_us[PHASE_TICK]), 1024);
        assert_eq!(s.phase_pct_us(PHASE_TICK, 50), 4);
        assert_eq!(s.phase_pct_us(PHASE_TICK, 99), 2048);
        assert_eq!(s.phase_pct_us(0, 50), 0);
        // Past the top bucket, and a row that does not exist.
        s.record_phase(0, u64::MAX);
        assert_eq!(ShardStats::get(&s.phase_hist[0][PHASE_BUCKETS - 1]), 1);
        s.record_phase(PHASE_ROWS, 5);
    }
}
