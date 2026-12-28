//! ShardCore: the sim thread's whole world — `sim_core::World` plus every
//! client's netcode state, AOI, priority fill, and snapshot encoding into
//! caller-provided sends. Pure: no I/O, no clock, no locks; the net layer
//! drives it through rings and it allocates only in `new` (L1–L4). Tests
//! drive it directly, no sockets required.

use crate::client::ClientNetState;
use crate::interest::{self, PIECE_SCAN_BATCH};
use crate::slot::MAX_CONNS;
use crate::stats::{self, ShardStats, FAVOUR_DISAGREE_BAND_TICKS};
use crate::store::PlayerKey;
use protocol::{
    encode_event_ammo, encode_event_assist, encode_event_auth, encode_event_bag_dropped,
    encode_event_bag_removed, encode_event_bag_sync, encode_event_bags, encode_event_build_refused,
    encode_event_catalog, encode_event_charge_placed, encode_event_chat,
    encode_event_consume_refused, encode_event_consumed, encode_event_cont_sync,
    encode_event_craft_done, encode_event_craft_q, encode_event_craft_refused, encode_event_dead,
    encode_event_death, encode_event_death_mark, encode_event_deploy_defs,
    encode_event_deploy_placed, encode_event_deploy_refused, encode_event_deploy_sync,
    encode_event_door, encode_event_drank, encode_event_fire, encode_event_gather,
    encode_event_gather_refused, encode_event_gitem_sync, encode_event_health, encode_event_heard,
    encode_event_hit, encode_event_hurt, encode_event_impact, encode_event_inv, encode_event_knock,
    encode_event_known, encode_event_lodged_sync, encode_event_move_refused, encode_event_moved,
    encode_event_oven, encode_event_piece_defs, encode_event_piece_placed,
    encode_event_piece_repaired, encode_event_piece_sync, encode_event_recipes,
    encode_event_recovered, encode_event_reload, encode_event_reload_refused, encode_event_removed,
    encode_event_research, encode_event_research_refused, encode_event_research_rows,
    encode_event_respawn, encode_event_shot, encode_event_slot_change, encode_event_slot_sync,
    encode_event_stock, encode_event_struct_hit, encode_event_swing, encode_event_vitals,
    encode_event_weak_mark, encode_event_wounded, ActionMsg, ChatMsg, EntityState, InputDatagram,
    InvSlot, ItemCatalog, SnapshotEncoder, SnapshotHeader, WireBag, WireError, WireGItem,
    WireLodged, BAG_SYNC_BATCH, CONT_SYNC_BATCH, DEPLOY_SYNC_BATCH, GITEM_SYNC_BATCH,
    LODGED_SYNC_BATCH, MAX_EVENT_MSG_BYTES, PIECE_SYNC_BATCH, SLOT_SYNC_BATCH,
};
use protocol::{encode_event_report, REPORT_BLAST, REPORT_GUN};
use protocol::{
    DEED_DRAW, DEED_DRINK, DEED_KEYPAD, DEED_MEAL, DEED_OPEN_BAG, DEED_OPEN_BOX, DEED_RELOAD,
};
use sim_core::backpack::BAG_GONE_MAX;
use sim_core::build::{damage_band, BuildContent, PieceRec};
use sim_core::combat::CombatContent;
use sim_core::craft::CraftJob;
use sim_core::deploy::{BagAnchor, DeployContent, DeployRec, ARCH_BAG, BAG_CAP};
use sim_core::frame::Frame;
use sim_core::gather::{GatherContent, ItemStack, NO_ITEM};
use sim_core::inventory::{
    slots_in, CONT_BAG, CONT_BODY, CONT_BOX, CONT_SELF, CONT_WEAR, CONT_WORLD,
};
use sim_core::limits::{
    ACT_HEAR_CM, AOI_ENTER_CM, AOI_EXIT_CM, AOI_RANK_ENTER, AOI_RANK_EXIT, BLAST_REPORT_CM,
    CHAT_LOCAL_CM, CRAFT_QUEUE, DATAGRAM_BUDGET_BYTES, GUN_REPORT_CM, HEARTH_STOCK_ROWS,
    HOTBAR_SLOTS, INV_SLOTS, MAX_COMMANDS_PER_TICK, MAX_MOBS, MAX_PLAYERS, MAX_SNAPSHOT_ENTITIES,
    MAX_SPECTATORS, SNAPSHOT_INTERVAL_TICKS, SNAPSHOT_PARTS, STALENESS_CEILING, SYNC_SCAN_PER_TICK,
    WEAR_SLOTS,
};
use sim_core::mob;
use sim_core::persist::PlayerSave;
use sim_core::survival::REFUSE_C_MAX;
use sim_core::world::{
    Command, Player, World, DEATH_BY_CLOCK, EV_AMMO, EV_ASSIST, EV_AUTH, EV_BAG_DROPPED,
    EV_BAG_REMOVED, EV_BUILD_REFUSED, EV_CHARGE_PLACED, EV_CONSUMED, EV_CONSUME_REFUSED,
    EV_CRAFT_DONE, EV_CRAFT_REFUSED, EV_DEATH, EV_DEPLOY_PLACED, EV_DEPLOY_REFUSED,
    EV_DEPLOY_REMOVED, EV_DOOR, EV_DRANK, EV_FIRE, EV_GATHER, EV_GATHER_REFUSED, EV_HEALTH, EV_HIT,
    EV_HOWL, EV_HURT, EV_IMPACT, EV_KNOCK, EV_KNOWN, EV_KNOWN_HI, EV_MOVED, EV_MOVE_REFUSED,
    EV_OVEN, EV_PIECE_PLACED, EV_PIECE_REMOVED, EV_PIECE_REPAIRED, EV_RECOVERED, EV_RELOAD,
    EV_RELOAD_REFUSED, EV_RESEARCH, EV_RESEARCH_REFUSED, EV_RESPAWN, EV_SENTRY_LOCK, EV_SHOP,
    EV_SHOP_REFUSED, EV_SHOT, EV_SLOT_HARVESTED, EV_SLOT_RESPAWNED, EV_STOCK, EV_STRUCT_HIT,
    EV_STUMP_GRUBBED, EV_SWING, EV_SWIPE, EV_SWIPE_REFUSED, EV_VEND, EV_VEND_REFUSED, EV_VITALS,
    EV_WEAK_MARK, EV_WOUNDED, STRUCT_DEPLOY_BIT,
};
use sim_core::world::{
    EV_ARC_DID, EV_ARC_REFUSED, EV_BAG_GIVEN, EV_EXTRACTED, EV_GAVE, EV_HEALED, EV_MECH_SOLVED,
    EV_NODE_STAGE, EV_PAID, EV_PLANT, EV_PLANT_GONE, EV_SLOTS, EV_SLOTS_REFUSED, EV_WHEEL_BET,
    EV_WHEEL_PAID, EV_WHEEL_REFUSED, EV_WHEEL_SPIN, EV_WIRE, EV_WORK, PAID_DONE, PAID_SHORT,
};

/// A piece row's baked maximum hp, or 0 if the row is past the table.
///
/// 0 is not a fallback here, it is the answer `damage_band` wants: an
/// unknown maximum reports "untouched" rather than a fraction of nothing,
/// which is `hud::struct_hit_line`'s rule for the same problem.
fn piece_hp_max(bc: &BuildContent, row: u8) -> u16 {
    if (row as u16) < bc.piece_count {
        bc.pieces[row as usize].hp
    } else {
        0
    }
}

/// The same for a deployable row.
fn deploy_hp_max(dc: &DeployContent, row: u8) -> u16 {
    if (row as u16) < dc.def_count {
        dc.defs[row as usize].hp
    } else {
        0
    }
}

/// Unpack `sim_core::inventory::addr` — from kind, from slot, to kind, to
/// slot. One function, used by both move events, so the two can never
/// disagree about which byte is which.
fn addr_parts(addr: u32) -> (u8, u8, u8, u8) {
    (
        (addr >> 24) as u8,
        (addr >> 16) as u8,
        (addr >> 8) as u8,
        addr as u8,
    )
}

/// A snapshot candidate as one sortable `u64`: ascending order is stale
/// first, then accumulator high to low (`f32::total_cmp`'s order), then
/// slot low to high — the ranking the fill loop sends in.
fn rank_key(slot: usize, accum: f32, stale: bool) -> u64 {
    // `total_cmp`'s own transform, then the sign flipped so it sorts as
    // unsigned; inverted for high-to-low.
    let b = accum.to_bits() as i32;
    let ordered = (b ^ (((b >> 31) as u32) >> 1) as i32) as u32 ^ 0x8000_0000;
    ((!stale as u64) << 48) | ((!ordered as u64) << 16) | slot as u64
}

/// The packed candidate slot back out of a [`rank_key`].
fn rank_slot(key: u64) -> usize {
    (key & 0xFFFF) as usize
}

/// Whether the sim reads this action's subject off the selected hotbar slot
/// (`combat::held_item`): the charge planted, the gun reloaded, the vessel
/// filled at the water. These wait for the frames buffered ahead of them
/// (`ClientNetState::wait_for_hand`, NOW §0rc 2); a verb that names its
/// slot or its target acts at once.
fn reads_hand(act: &ActionMsg) -> bool {
    matches!(
        act,
        ActionMsg::Throw { .. }
            | ActionMsg::Reload
            | ActionMsg::Unload
            | ActionMsg::Drink
            | ActionMsg::Attach { .. }
            | ActionMsg::Detach { .. }
            | ActionMsg::Wire { .. }
    )
}

/// Every slot a crew-vital push can go to (players, then seats): the period
/// is spread over them, so slot `s` is due on its own phase and a tick
/// carries at most a couple (`crew_vital_due`).
const CREW_VITAL_SLOTS: u64 = (MAX_PLAYERS + MAX_SPECTATORS) as u64;

/// Whether connection `slot` is owed its crew-vital push this tick (NOW
/// §0up 3): once per `CREW_VITAL_TICKS`, on a phase of its own, so a full
/// shard's crew never ask for their bills on one tick.
fn crew_vital_due(tick: u64, slot: usize) -> bool {
    let phase = slot as u64 * sim_core::deploy::CREW_VITAL_TICKS / CREW_VITAL_SLOTS;
    (tick + phase).is_multiple_of(sim_core::deploy::CREW_VITAL_TICKS)
}

/// How often each connection is asked whose ground it stands on, in ticks
/// (0.2 s), on a phase of its own.
const CLAIM_TICKS: u64 = 6;

/// How long after a `/kill` the next one waits: 60 s.
const KILL_WAIT_TICKS: u64 = 60 * sim_core::limits::TICK_HZ as u64;

/// Priority accumulator v0 weights (NETCODE.md §3): players w=100; the
/// distance falloff half-scale is 32 m. Other classes land with their
/// entities.
const PRIORITY_W_PLAYER: f32 = 100.0;
const PRIORITY_HALF_SCALE_M: f32 = 32.0;

/// Animals accrue at a quarter of a player's rate (`mob.rs`).
///
/// Not a guess about how interesting a pig is: it is the shed order stated
/// where the shed happens. A snapshot that cannot carry everything must drop
/// the animal before the player, because a player's position is what
/// prediction reconciles and combat is fought on, and an animal's is what an
/// interpolator smooths. A quarter puts a pig at 15 m on par with a player
/// at 96 m, which is the trade this weight is claiming.
const PRIORITY_W_MOB: f32 = 25.0;

/// The heli's place in the rank band: ahead of every body, so it always
/// holds one of a client's `AOI_RANK_EXIT` records and the farthest body
/// gives way to it. The cap is still the cap; the heli just never loses
/// its seat (it is on the map, and a gunship nobody is sent is a gunship
/// that shoots from nowhere).
const HELI_RANK_KEY: i64 = -1;

/// The distance a roster slot ranks at: its own, or the heli's
/// [`HELI_RANK_KEY`].
#[inline]
fn rank_d2(slot: usize, d2: i64) -> i64 {
    if slot == sim_core::heli::HELI_SLOT {
        HELI_RANK_KEY
    } else {
        d2
    }
}

/// A gift topic as the talk panel draws it (wire v130): the rows it hands
/// over, by catalog id, and its price. A plain topic is the default.
fn topic_offer(
    t: &content::bake::TopicText,
    skins: &sim_core::skin::SkinContent,
) -> protocol::TopicOffer {
    let Some(set) = t.gift else {
        return protocol::TopicOffer::default();
    };
    let mut o = protocol::TopicOffer {
        gift: true,
        ..Default::default()
    };
    let n = (skins.count as usize).min(sim_core::limits::MAX_SKINS);
    for (row, def) in skins.defs[..n].iter().enumerate() {
        if set.has(row) && (o.n as usize) < sim_core::lore::MAX_GIFT_ROWS {
            o.catalogs[o.n as usize] = def.catalog;
            o.n += 1;
        }
    }
    if let Some((item, count)) = t.price {
        (o.item, o.count) = (item, count);
    }
    o
}

/// What asking a gift topic came to, as `SUB_ARC_TEXT` says it. `Early`
/// has no code of its own: it rides as a plain answer, so a signed-in wallet
/// is never shown the guest's "sign in" offers.
fn gift_wire(g: content::bake::Gift) -> u8 {
    use content::bake::Gift;
    match g {
        Gift::Guest => protocol::ARC_GIFT_GUEST,
        Gift::Early => protocol::ARC_GIFT_NONE,
        Gift::Owned => protocol::ARC_GIFT_OWNED,
        Gift::Given => protocol::ARC_GIFT_GIVEN,
        Gift::Short => protocol::ARC_GIFT_SHORT,
        Gift::Waiting => protocol::ARC_GIFT_WAITING,
    }
}

/// Consecutive byte-overflow refusals before the fill loop stops trying
/// smaller records (bounded work per snapshot, not a wire number).
const FILL_OVERFLOW_STREAK: u32 = 3;

/// Which pipe `tick`'s send closure should put the bytes on. Snapshots
/// ride datagrams (lossy, superseding); events ride the reliable bidi
/// stream. The closure returns whether the bytes were accepted — only the
/// event lane acts on a refusal (ring full ⇒ `ev_resync`, the same
/// recovery a fresh join uses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lane {
    Snapshot,
    Event,
}

/// What a tick's command did to the piece an `EV_PIECE_PLACED` names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Piece {
    /// Placed, as this building row.
    Placed(u16),
    /// Upgraded into this material.
    Upgraded(u8),
}

pub struct ShardCore {
    pub world: World,
    pub clients: Box<[ClientNetState]>,
    /// Ticks the sim loop's last catch-up sprint ran ahead of every
    /// client's acks, and the world tick that slack lapses at
    /// ([`Self::note_pace_backlog`]). Added to each connection's ack age
    /// bound, which quinn's round trip cannot see.
    pace_slack: (u16, u64),
    /// The tick each world slot's gun may be reported from afar again
    /// ([`GUN_REPORT_TICKS`]).
    report_from: [u64; MAX_PLAYERS],
    /// The tick each world slot's body can `/kill` again ([`KILL_WAIT_TICKS`]).
    kill_at: [u64; MAX_PLAYERS],
    /// Joins/leaves queued between ticks (accept/cleanup driven). Overflow
    /// policy: refuse — the caller retries next tick.
    ///
    /// Boxed, with `cmd_buf` below, for the reason `World` boxes `backpacks`:
    /// `ShardCore` is built on the stack (`ShardCore::new`, every wire test)
    /// and a `Command` is no longer 16 bytes. `Command::JoinAs` carries a
    /// 188-byte `PlayerSave`, so the enum is ~192 and each of these buffers is
    /// ~49 kB — 98 kB of stack the `*_wire` suites were within a documented
    /// margin of not having (`CLAUDE.md`: they already need `RUST_MIN_STACK`
    /// on the reference box). Two construction-time allocations, none in the
    /// tick (wall 2), and the stack footprint ends up *smaller* than before
    /// the restore existed.
    queued: Box<[Command]>,
    queued_len: usize,
    /// The tick's own command list: what `queued` plus this tick's inputs and
    /// actions add up to, handed to `World::tick` as one slice. A field rather
    /// than a local for the boxing above — and it borrow-splits cleanly against
    /// `clients` and `world` because they are all distinct fields of `self`.
    cmd_buf: Box<[Command]>,
    /// Every candidate's wire record, built once per snapshot tick before
    /// the per-client encodes, which only read it: a body's record is the
    /// same for every viewer. Indexed like the fill loop's packed slots.
    wire_cache: Box<[EntityState]>,
    /// Scratch: baseline copy (borrow-splits the client during encode).
    baseline_buf: [EntityState; MAX_SNAPSHOT_ENTITIES],
    /// Scratch: what actually got encoded, for `record_sent`.
    sent_buf: [EntityState; MAX_SNAPSHOT_ENTITIES],
    removed_buf: [u32; MAX_SNAPSHOT_ENTITIES],
    /// Scratch: encode target; the closure receives its bytes.
    dg_buf: [u8; DATAGRAM_BUDGET_BYTES],
    /// Scratch: the snapshot's overflow datagrams this tick (wire v121),
    /// `more_n` of them, sent after `dg_buf`.
    more_buf: [[u8; DATAGRAM_BUDGET_BYTES]; SNAPSHOT_PARTS - 1],
    more_len: [usize; SNAPSHOT_PARTS - 1],
    more_n: usize,
    /// Item display names with their condition ceilings (v46) and armor
    /// columns (v52), for the catalog drip. Boot input like the baked gather table: the shard installs it
    /// before the first tick; empty (the default) sends no catalog, which
    /// is what content-less tests run under.
    pub catalog: ItemCatalog,
    /// Each item's description line, dripped after the catalog
    /// (`SUB_ITEM_DESC`). Empty sends nothing.
    pub item_descs: Box<protocol::ItemDescs>,
    /// The skin catalog the drip sends (skins v0), baked beside `catalog`
    /// from `content/skins.toml`. Boxed: ~9 kB of fixed capacity. Empty
    /// sends nothing.
    pub skin_catalog: Box<protocol::SkinCatalog>,
    /// Each vendor's name, kiosk order (wire v85's offer drip carries them).
    pub vendor_names: Vec<String>,
    /// Each work's name, file order, and each unlock's, code order (code 1
    /// first): the work drip carries them (wire v95).
    pub work_names: Vec<String>,
    pub unlock_names: Vec<String>,
    /// The words speakers say and stones hold (`content::bake::ArcText`):
    /// the server composes them; the sim never sees a string.
    pub arc_text: content::bake::ArcText,
    /// Scratch: event-lane encode target.
    ev_buf: [u8; MAX_EVENT_MSG_BYTES],
    /// Deeds other clients should hear this tick (wire v93): (body,
    /// `protocol::DEED_*`, item), at most one per body — so `MAX_PLAYERS`
    /// cannot fill — and flushed by [`Self::flush_heard`] at the end of
    /// `route_events`. A box opened in a drip lands after that flush and is
    /// heard with the next tick's.
    heard: [(u32, u8, u16); MAX_PLAYERS],
    heard_len: usize,
    /// Which world slots were drawing a bow last tick, for the edge a draw
    /// is heard on (`route_events`).
    drawing: [bool; MAX_PLAYERS],
    /// Who each player slot is (`EventMsg::Tag`): the proven address from
    /// the join, the platform name and picture when `faces.rs`'s read lands.
    /// A row outlives its connection, so a sleeper keeps its name for late
    /// joiners until the slot's next tenant overwrites it. Never in the sim.
    tags: Box<[TagRow]>,
    /// An agent's self-declared name per slot (`--agent-name`), its tag's
    /// name until the platform names its wallet. Empty for a person.
    agent_names: [protocol::Name; MAX_PLAYERS],
    /// What each world slot's body was last seen wearing — its tenant's id,
    /// the item in each wear slot (`NO_ITEM` for none) and each piece's skin
    /// (v102, zero for none). A change owes every connection a `SUB_WORN`
    /// (`note_worn`, then `drip_client`); a reskin of a worn piece is one.
    worn_seen: [WornSeen; MAX_PLAYERS],
    /// World slots whose tenant has worn anything since it arrived. Only
    /// these are worth a `SUB_WORN`: a client draws a body it was never told
    /// about in nothing, so an outfit that has always been empty says nothing.
    worn_dressed: crate::client::PlayerSet,
    /// Autosave sweep cursor: which connection slot [`Self::autosave`] looks
    /// at next. One slot per call, so the work is O(1) per tick and every
    /// connected player is visited once every `MAX_PLAYERS` ticks (3.3 s at
    /// 30 Hz) — bounded like everything else, and the reason a shard that is
    /// killed mid-session costs seconds of a player's progress rather than
    /// the whole session.
    autosave_at: usize,
    /// The last record handed out per connection slot, so the sweep can skip
    /// a player whose state has not moved. `PlayerSave` is `Eq` because every
    /// field of it is quantized (`movement::Body`), which is what makes this
    /// comparison exact rather than a tolerance.
    last_saved: Box<[PlayerSave]>,
    /// Who is on each connection slot, for exactly as long as they are —
    /// so [`Self::disconnect`] can file the sleeper it is about to create
    /// under the identity that will come back for it.
    ///
    /// The accept loop has its own copy of this (`net.rs`'s `KeySlot`) and
    /// that is not duplication worth removing: that one lives on an async
    /// task and answers "whose record is this save message", this one lives
    /// on the sim thread and answers "whose body did this leave just put to
    /// sleep". Sharing one across the two threads would be a lock or a
    /// race, and the fact is two bytes wide.
    keys: Box<[Option<PlayerKey>]>,
    /// key → the world id of the body they left behind.
    ///
    /// **This is the whole of the identity problem sleepers create.** A
    /// player id is minted per connection, so the sim cannot recognise a
    /// returning player and the store's opaque key never enters the sim
    /// (`persist.rs` is explicit that it must not). Something outside the
    /// world has to hold the one arrow between them, and it is this.
    ///
    /// Never in the *player* save file: an id means nothing after a
    /// restart, so persisting one there would be persisting a dangling
    /// pointer. The world file is the one place the pairing does survive —
    /// a save writes ids and keys in the same breath ([`Self::identities`],
    /// `worldfile.rs`), and a boot that loads one rebuilds this index from
    /// it ([`Self::adopt_identities`]) so the bodies it restored are
    /// claimable.
    sleepers: SleeperIndex,
    /// Eviction records the store may not have filed yet ([`EvictMemo`]): a
    /// victim back before its record lands rejoins from this, not from the
    /// stale copy the accept loop read. In memory only: after a restart the
    /// store's copy is what a victim gets back.
    evicted: EvictMemo,
    /// The id each evicted body wore, by key ([`EvictIds`]), for the
    /// `Rekey` that hands a returning victim back their base. Kept beside
    /// the world file across a restart.
    pub evict_ids: EvictIds,
    /// The wallets this shard trusts with the admin lane (admin v0). Pure
    /// config, read once at boot and never written — the same standing as
    /// the baked content tables, and the reason it may live on a struct
    /// whose header says it holds no `ShardStats`: a list of addresses is
    /// data, not a side effect.
    admins: crate::admin::Admins,
    /// The ban list as the companion sees it: an in-memory copy of the
    /// accept loop's (never saved), seeded at boot and moved by the same
    /// insert/unban the accept loop applies, under the same cap. A ban puts
    /// the body to sleep and the sleeper stays; this is what keeps the
    /// wallet off the companion's team view, chat and alerts meanwhile.
    banned: crate::admin::Bans,
    /// The spectator seats (`NETCODE.md` §2.3): seat `i` is connection slot
    /// `MAX_PLAYERS + i`, and holds the connection slot it watches. `None` is
    /// an empty seat. A seat is **fed only while its target is still that
    /// player on that slot** ([`Self::seat_live`]); the moment the target
    /// leaves, the seat stops receiving anything, and the accept loop closes
    /// it with `REFUSE_WATCH_ENDED` on its next sweep.
    watching: [Option<Seat>; MAX_SPECTATORS],
    /// Box keys of the shops a deploy walk has sent to a client far from
    /// them: what a removal has to reach everyone for. At most the vending
    /// machines standing, since a removal takes its key.
    shops_told: Vec<u32>,
    /// The trust ledger's sink (`trustlog.rs`), drained once per tick.
    /// `Tap::off()` unless the shard installed a log.
    pub trust: crate::trustlog::Tap,
    /// The play log's sink and every session's tally (`playlog.rs`).
    /// `Tap::off()` unless the shard installed a log.
    pub play: crate::playlog::Tap,
    /// The wipe clock (`wipe.rs`): the posted schedule, or an admin's
    /// countdown. Polled by the boundary loop with the wall clock
    /// ([`Self::wipe_poll`]), so this struct still reads no clock itself.
    pub wipe: crate::wipe::Clock,
    /// Unix seconds at the last poll: what `/wipe 10` counts from.
    wipe_now: u64,
    /// A countdown line owed to everyone, said by the next `pump_chat`.
    wipe_say: Option<protocol::ChatText>,
    /// Per slot, the tick from which it is owed the next-wipe line (a join,
    /// a few seconds after so the client is up; or a bare `/wipe`). 0 = not
    /// owed.
    wipe_tell: [u64; MAX_PLAYERS],
    /// The shard's `motd` lines, ready to send, and per slot the tick from
    /// which they are owed (a join). 0 = not owed.
    pub motd: Vec<protocol::ChatText>,
    motd_tell: [u64; MAX_PLAYERS],
    /// The clock reached zero: `Some(blueprints)` until the boundary loop
    /// takes it ([`Self::take_wipe`]) and stops the shard.
    wipe_fired: Option<bool>,
    /// An admin's `/restart` countdown (`wipe::Restart`), polled beside the
    /// wipe's off the same wall-clock second.
    pub restart: crate::wipe::Restart,
    /// A restart line owed to everyone, said by the next `pump_chat`. Its own
    /// slot, so a wipe line in the same second does not eat it.
    restart_say: Option<protocol::ChatText>,
    /// The restart came due, until the boundary loop takes it
    /// ([`Self::take_restart`]) and stops the shard.
    restart_fired: bool,
    /// The wipe's standings (`standings.rs`), tallied here off the sim's
    /// events per wallet, recounted by the boundary loop once a minute.
    pub standings: crate::standings::Standings,
    /// Skins this shard gave away and to whom (`gifts.rs`). Not sim state.
    pub gifts: crate::gifts::Gifts,
    /// Unlocks this shard sold whose tokens are still on the way to the
    /// buyer's wallet (`mints.rs`). Not sim state.
    pub mints: crate::mints::Mints,
    /// Who is connected, for the platform's `/online.json` (`online.rs`).
    pub online: crate::online::Online,
    /// The companion's end of its rings (`companion.rs`). Not sim state.
    pub companion: crate::companion::Companion,
    /// The scribe's end of its rings (`scribe.rs`): captions. Not sim state.
    pub scribe: crate::scribe::Scribe,
    /// The language each player reads captions in (`/lang`, v138), 0 for
    /// none. Not sim state.
    langs: [u8; MAX_PLAYERS],
    /// Bases recently alerted as under attack, by hearth address, and when:
    /// one alert per base per `companion::RAID_QUIET_TICKS`.
    raid_quiet: [(u64, u64); 16],
    /// Structure hits looked up for an alert this tick (at most two).
    raid_checks: u8,
    /// Every wallet's achievements (`achievements.rs`), tallied off the
    /// sim's events per connection. Not sim state.
    pub achievements: crate::achievements::Achievements,
    /// The cheat checks (`cheat.rs`), fed off each tick's aims and hits and
    /// written to the anomaly log. Not sim state.
    cheats: crate::cheat::Checks,
    /// The cheat checks' sight-line memo (`terrain::Lattice`).
    cheat_lat: Box<sim_core::terrain::Lattice>,
    /// The newest flags, named, for an admin's `/suspects`; the anomaly log
    /// keeps them all. Not sim state.
    suspects: crate::cheat::Suspects,
    /// Every team and waiting invite (`team.rs`, wire v108). Not sim state.
    pub teams: crate::team::Teams,
    /// Per slot, the tick from which it is owed the standings' join lines.
    standings_tell: [u64; MAX_PLAYERS],
    /// Lines owed to everyone by the next chat pump.
    standings_say: Vec<String>,
    /// How much of the wipe's last sky is out: 1 the storm, 2 the night too
    /// ([`Self::close_sky`]).
    last_sky: u8,
    /// `dev_finale` put the finale's hour where it is ([`Self::stage_finale`]),
    /// so the wipe clock leaves it alone.
    finale_staged: bool,
    /// The act at the last look, 0 before the first: an act turning over
    /// is told to everyone.
    standings_act: u8,
    /// The wipe's last hour was told: what a base holds at the wipe counts.
    standings_freeze_said: bool,
    /// Per slot, the boards it is owed (`SUB_STANDING`), one bit each.
    standings_owed: [u8; MAX_PLAYERS],
    /// The board generation everyone was last owed at.
    standings_gen_seen: u32,
    /// Per slot, whether its tenant declared itself an agent: the standings
    /// file it, and every client is owed its mark (`EventMsg::Agent`).
    standings_agent: [bool; MAX_PLAYERS],
    /// The wallet each agent slot named as its commander (`ActionMsg::
    /// Commander`, v154), the guest address for none; and whom it serves
    /// now: that wallet's player id while they are a person on its team, else
    /// 0 (`EventMsg::Crew`, refreshed once a second in `pump_teams`).
    commanders: [protocol::Address; MAX_PLAYERS],
    crew_of: [u32; MAX_PLAYERS],
    /// Per slot, its way out is owed (`SUB_BANK`): at join, after its own
    /// extraction, and to everyone when the exchange changes.
    bank_owed: [bool; MAX_PLAYERS],
    /// Per slot, the id of the tenant that acted since the last standings
    /// minute (an outcome the sim reported for its own act, never a verb
    /// merely sent: `note_standings`), 0 for none: such a minute is played
    /// ([`Self::standings_minute`]).
    played_minute: [u32; MAX_PLAYERS],
    /// Per slot, `(tenant id, qx, qz)`: where the last standings minute
    /// found its body. A minute whose body ended [`MINUTE_WALK_M`] from
    /// here is played: the walk is measured, not read off input bits.
    minute_at: [(u32, i32, i32); MAX_PLAYERS],
}

/// How far a body must be from where the last standings minute found it for
/// the walk alone to play the minute (`ShardCore::standings_minute`), in
/// position quanta. Under two seconds of walking: anyone going anywhere
/// clears it, and someone circling a node or a base usually does.
const MINUTE_WALK_Q: i64 = (MINUTE_WALK_M / sim_core::movement::POS_XZ_Q) as i64;
/// [`MINUTE_WALK_Q`] in metres.
const MINUTE_WALK_M: f32 = 5.0;

/// Every standings board, one bit each (`protocol::STANDING_BOARDS`).
const STANDINGS_ALL: u8 = (1 << protocol::STANDING_BOARDS) - 1;
const _: () = assert!(crate::standings::TOP == protocol::STANDING_TOP);
// A name content accepts is one the arc's rows can carry.
const _: () = assert!(content::bake::WORK_NAME_BYTES == protocol::WORK_NAME_BYTES);
const _: () = assert!(content::bake::UNLOCK_NAME_BYTES == protocol::UNLOCK_NAME_BYTES);
/// The first of the night, per mille of the day (`limits::DAY_PORTION`).
const NIGHTFALL_PM: u16 = (sim_core::limits::DAY_PORTION * 1000.0) as u16;
const _: () = assert!(crate::standings::BOARD_LAST + 1 == protocol::STANDING_BOARDS);

/// One spectator seat's sim-side state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Seat {
    /// The watched player's connection slot, `< MAX_PLAYERS`.
    target: usize,
    /// The own-facts a player hears once, at its join, as events — health,
    /// vitals, what it has researched — are still owed to this watcher. Sent
    /// once from the body's state and cleared; the mirrored events keep it
    /// current after that. (Inventory, wear and the craft queue need nothing:
    /// they are diffed per connection, so a new seat's empty shadow already
    /// asks for the whole of them.)
    catchup: bool,
}

/// Where a mirrored event copy goes: `NO_SEAT` for an empty seat, else the
/// target's connection slot. `u16` because `MAX_PLAYERS` fits one, and the
/// table is copied into the mirror closure every tick.
const NO_SEAT: u16 = u16::MAX;
const _: () = assert!(MAX_PLAYERS < NO_SEAT as usize);

/// The grids, in whole metres, a far report (v113) is snapped to for a
/// listener past the class-S radius (`ShardCore::send_report`): the finest
/// whose `q × 8` m covers the listener's distance to the coarsest cell's
/// centre, so a cell is about an eighth of it (±3.5° of bearing) at every
/// range and never a fixed-size position fix. Powers of two, so the cells
/// nest: a listener moving between bands cannot narrow the place by
/// overlapping two grids, and every far report names the coarsest cell.
const REPORT_FAR_Q_M: [i64; 4] = [32, 64, 128, 256];
/// Ticks between one shooter's far gun reports: five a second still sounds
/// like automatic fire, and a rifle's every round would fill the event lane.
const GUN_REPORT_TICKS: u64 = 6;
// Inside the class-S radius a report is the metre, whatever its reach.
const _: () = assert!(
    GUN_REPORT_CM > interest::PIECE_INTEREST_CM && BLAST_REPORT_CM > interest::PIECE_INTEREST_CM
);

/// One encoded far report: where it was (planar centimetres), the bytes.
type FarReport = ((i64, i64), [u8; 16], usize);
/// A shot's or blast's report to the metre, and what it is re-encoded from
/// for a far listener: its kind and body quanta (`ShardCore::reports`).
type FarReports = (FarReport, (u8, i32, i32, i32));

/// What `EV_OVEN` says in place of the presser's id to everyone but the
/// presser: somebody's hand. The client asks only whether a hand lit it
/// (`by != 0`, to ring the flip), so this keeps that and names nobody.
const OVEN_BY_SOMEONE: u32 = u32::MAX;

/// Wear records (`SUB_WORN`) one connection's drip may send a tick. A body
/// is owed when it comes into class-D interest (`worn_visible`), so a crowd
/// arrives owed at once: 8 dresses 30 bodies in 4 ticks, at most 8 small
/// records a tick into a ring of `EVENT_RING_CAP`.
const WORN_DRIP_PER_TICK: usize = 8;

/// Nametags, agent marks and crew marks one connection is sent a tick, each
/// (`drip_client`). A joiner on a full shard knows every name in about four
/// seconds; slots with nothing to say cost nothing.
const TAG_DRIP_PER_TICK: usize = 4;

/// Connected players past which a tick's interest pass is split over the
/// cores (`update_all_interest`); below it a thread costs more than it buys.
const INTEREST_PARALLEL_AT: usize = 64;
/// Threads the interest pass may use, the calling one included.
const INTEREST_THREADS_MAX: usize = 4;

/// Minutes a wallet must play this wipe (`standings_minute`) before its
/// sleeper is protected from eviction ([`ShardCore::evict_victim`]) and its
/// eviction's id row outranks a throwaway's ([`EvictIds`]). The standings'
/// idle line: a row under it is the one a full standings table gives away.
const EVICT_SETTLED_MINUTES: u32 = 10;

/// How long a guarded sleeper (a settled wallet's, or one holding gear or
/// wounded, [`ShardCore::evict_victim`]) stays in the world under slot
/// pressure: half an hour, long enough to cover the fight or the online raid
/// a log-off would otherwise dodge. A join that finds only such bodies is
/// refused (`REFUSE_FULL`), which is the full-shard answer.
const EVICT_MIN_SLEEP_TICKS: u64 = 30 * 60 * sim_core::limits::TICK_HZ as u64;

/// The most sleepers [`ShardCore::evict_victim`] holds back at once, newest
/// first: a quarter of the world. Every Leave restamps a sleep, so without a
/// cap alts reconnecting for a second every half hour (or an honest peak of
/// fresh log-offs) held every body and a full shard refused every join,
/// including players whose bodies were evicted earlier. With it a refusal
/// needs three quarters of the bodies awake.
const EVICT_MAX_HELD: usize = MAX_PLAYERS / 4;

/// A team-channel line, typed or translated: the team's, never a seat's.
/// Consent to be watched is the target's own (`HELLO_AGENT`,
/// `HELLO_WATCHABLE`); a teammate typing to the team gave none, and a human
/// on an agent's team was read live by an anonymous watcher of the agent.
/// The team drip is withheld from seats for the same reason. Voice captions
/// ride the local channel and stay: a seat already hears that voice.
fn team_only(bytes: &[u8]) -> bool {
    match protocol::decode_event(bytes) {
        Ok(protocol::EventMsg::Chat { channel, .. }) => channel == protocol::Channel::Team,
        Ok(protocol::EventMsg::Caption(c)) => c.channel == protocol::Channel::Team,
        Ok(protocol::EventMsg::TeamPins { .. }) => true,
        _ => false,
    }
}

/// The parts of a tick, as [`ShardCore::tick_marked`] marks them and
/// `ShardStats::phase_hist` files them. The index is the histogram row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The shard loop's own work before the tick: joins, inputs, voice,
    /// saves (`net.rs`).
    Net = 0,
    /// Inputs and actions into commands, before the sim runs.
    Prep = 1,
    /// `World::tick`.
    Sim = 2,
    /// Standings, teams and every client's interest set.
    Interest = 3,
    /// Event routing and the per-client drips.
    Events = 4,
    /// Every client's snapshot.
    Encode = 5,
}

/// The side channels an admin verb needs and the sim's own state
/// cannot provide — passed into [`ShardCore::tick`] rather than held,
/// because every one of them belongs to a thread that is not this one.
///
/// A bundle rather than four parameters for `charge::tick_fuses`' reason
/// inverted: these are not distinct owners of the world, they are one
/// answer to "what does this tick owe the outside".
pub struct Ops<'a> {
    /// The anomaly log's producer. Every admin act and every `/bug` lands
    /// here; so do the counter deltas, on the sweep's cadence.
    pub log: &'a mut crate::anomaly::Sink,
    /// Kicks and bans, bound for the accept loop that owns the sockets.
    ///
    /// `None` ⇒ **nowhere to send one**, which is a real state and not a
    /// test stub: a shard driven without an accept loop has no socket to
    /// close. It takes the same path a full ring takes — the act is
    /// refused, counted and logged — so the two cannot diverge.
    pub admin_tx: Option<&'a mut rtrb::Producer<crate::admin::AdminAct>>,
    /// The accept loop's answers to those acts, said to the admin by the
    /// chat pump (`admin::AdminReply`). `None` ⇒ no accept loop, no answers.
    pub admin_answers: Option<&'a mut rtrb::Consumer<crate::admin::AdminReply>>,
    /// Raised by `/save`, read and cleared by the sim thread's world-save
    /// cadence — a flag rather than a call because the blob is written by
    /// a different thread again, and this tick has no business waiting.
    pub save_now: &'a mut bool,
}

/// Which of the three doors a join came through
/// ([`ShardCore::connect_as`]). Returned rather than counted inside,
/// because the counters are the *server's* — `ShardCore` is pure and holds
/// no `ShardStats` — and because a caller that logged "restored" for a
/// takeover would be reporting persistence working when what worked was
/// the world. That exact over-report is what this type exists to prevent:
/// the accept loop used to bump `saves_restored` on `save.is_some()`, which
/// stopped being the same question the moment a sleeper could outrank a
/// record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Admitted {
    /// Took over the sleeping body they left behind.
    TookOver,
    /// Restored from a record — the world did not have them. The shard's
    /// own eviction record when it kept one for the key (`EvictMemo`),
    /// else the store's, as the accept loop read it.
    Restored,
    /// A fresh character: a first visit, a guest, or a wiped shard.
    Fresh,
}

/// The key → sleeper-id table, fixed at `MAX_PLAYERS` because that is the
/// hard ceiling on sleepers: a sleeper holds a world player slot, and there
/// are `MAX_PLAYERS` of those.
///
/// Entries can go stale — a disconnect files the arrow *before* its `Leave`
/// lands, so a `Leave` a full queue refused leaves an arrow at a body that
/// never slept. (Eviction used to be the other source, when the world took
/// sleepers on its own authority; two-phase eviction forgets the arrow at
/// the pick, `connect_as`.) So a hit here is a *hint*, checked against
/// `World::is_sleeper` before it is acted on, and a full table is swept of
/// its dead entries before it is called full. That ordering is the reason
/// this cannot wedge: staleness is bounded by the same number as the thing
/// it tracks.
struct SleeperIndex {
    entries: Box<[Option<(PlayerKey, u32)>]>,
}

impl SleeperIndex {
    fn new() -> Self {
        Self {
            entries: vec![None; MAX_PLAYERS].into_boxed_slice(),
        }
    }

    fn find(&self, key: &PlayerKey) -> Option<u32> {
        self.entries
            .iter()
            .flatten()
            .find(|(k, _)| k == key)
            .map(|(_, id)| *id)
    }

    /// The key filed for sleeper `id`, if any — `find` reversed, for the
    /// eviction path: a victim is picked by body, and the record it leaves
    /// behind has to be filed under the identity that will come back for
    /// it. `None` ⇒ a guest's body: admitted, remembered by nobody, so
    /// there is no record to file and never was.
    fn key_of(&self, id: u32) -> Option<PlayerKey> {
        self.entries
            .iter()
            .flatten()
            .find(|(_, i)| *i == id)
            .map(|(k, _)| *k)
    }

    fn forget(&mut self, key: &PlayerKey) {
        for e in self.entries.iter_mut() {
            if e.map(|(k, _)| k == *key).unwrap_or(false) {
                *e = None;
            }
        }
    }

    /// File `from`'s body under `to` ([`ShardCore::adopt_account`]).
    fn rekey(&mut self, from: &PlayerKey, to: &PlayerKey) {
        for (k, _) in self.entries.iter_mut().flatten() {
            if *k == *from {
                *k = *to;
            }
        }
    }

    /// File `id` under `key`, replacing any earlier body for the same
    /// player. `live` is asked only if the table is full, and only about
    /// entries already in it — the sweep that keeps a table of stale
    /// pointers from refusing a real sleeper.
    fn put(&mut self, key: &PlayerKey, id: u32, live: impl Fn(u32) -> bool) {
        self.forget(key);
        if self.entries.iter().all(|e| e.is_some()) {
            for e in self.entries.iter_mut() {
                if let Some((_, sleeper)) = *e {
                    if !live(sleeper) {
                        *e = None;
                    }
                }
            }
        }
        if let Some(free) = self.entries.iter_mut().find(|e| e.is_none()) {
            *free = Some((*key, id));
        }
        // Still full ⇒ every entry names a body that is genuinely asleep,
        // so there are `MAX_PLAYERS` sleepers and this player's own body is
        // one of them. Dropping the arrow costs them the takeover and not
        // the character: they come back through `JoinAs` off the store,
        // which is the same outcome an eviction gives (`SAVES.md` §9.2).
        // Unreachable while `forget` runs first — this player cannot be
        // both absent from the table and occupying all of it — and left
        // silent rather than asserted for that reason.
    }
}

/// One eviction record: whose, the record, and the put's stamp.
type EvictRow = (PlayerKey, PlayerSave, u64);

/// The sim's own copy of every eviction record it has handed out, by key
/// (NOW §0y 2). `connect_as` reads it ahead of the record a joiner brings.
///
/// The eviction record leaves the sim on the save ring and reaches the
/// store a hop later, but a reconnecting victim's `install` reads the store
/// on the accept loop, *before* its `Connect` reaches the sim. Inside the
/// eviction's window — or for good, if a full save ring dropped the record
/// — it brings the copy its leave filed, frozen before the raid, and
/// `JoinAs` would undo the raid that the current-body save exists to keep.
/// The current record is already in hand here, so it wins.
///
/// It may always win, though not because it is newer than the store's
/// copy: once the ring files it, the store holds this very record. What
/// makes it safe is that nothing newer can be written while it stands. The
/// only writer of a key's records is that key's own connection (its leave,
/// its autosaves), and every admission of the key spends the entry, as
/// does any leave of it — so a victim who comes back, plays on and is
/// restored later gets the store's newer record, never this one
/// (`persist_store.rs`). Nothing expires on a clock for that reason; a full
/// table drops its oldest put, which costs that one victim only the hole
/// this closes. Boxed at `new`, and `PlayerSave` is `Copy`, so a put never
/// allocates.
///
/// Sized like the store (`MAX_SAVED_PLAYERS`), not like the world: when the
/// store refuses an eviction record (a full table past its budget,
/// `SaveStore::put_evicted`) this row is the victim's only copy until a
/// restart, and a hundred throwaway evictions must not push it out.
///
/// The id the evicted body wore is not kept here: [`EvictIds`] has it.
struct EvictMemo {
    entries: Box<[Option<EvictRow>]>,
    /// The next put's stamp: oldest-first replacement with no ties when one
    /// window evicts more than once.
    next: u64,
}

impl EvictMemo {
    fn new() -> Self {
        Self {
            entries: vec![None; crate::store::MAX_SAVED_PLAYERS].into_boxed_slice(),
            next: 0,
        }
    }

    /// The record filed for `key`.
    fn find(&self, key: &PlayerKey) -> Option<PlayerSave> {
        self.entries
            .iter()
            .flatten()
            .find(|(k, _, _)| k == key)
            .map(|(_, s, _)| *s)
    }

    fn forget(&mut self, key: &PlayerKey) {
        for e in self.entries.iter_mut() {
            if e.map(|(k, _, _)| k == *key).unwrap_or(false) {
                *e = None;
            }
        }
    }

    /// File `from`'s record under `to` ([`ShardCore::adopt_account`]).
    fn rekey(&mut self, from: &PlayerKey, to: &PlayerKey) {
        for (k, ..) in self.entries.iter_mut().flatten() {
            if *k == *from {
                *k = *to;
            }
        }
    }

    /// File `save` under `key`, replacing any earlier one for the same key,
    /// else into a free row, else over the oldest put.
    fn put(&mut self, key: &PlayerKey, save: PlayerSave) {
        self.forget(key);
        let stamp = |e: &Option<EvictRow>| e.map_or(0, |(_, _, n)| n);
        let row = self
            .entries
            .iter()
            .position(|e| e.is_none())
            .or_else(|| (0..self.entries.len()).min_by_key(|&i| stamp(&self.entries[i])));
        if let Some(i) = row {
            self.entries[i] = Some((*key, save, self.next));
            self.next += 1;
        }
    }
}

/// One id row ([`EvictIds`]): whose, the id their evicted body wore, the
/// put's stamp, and whether the wallet had settled in
/// ([`EVICT_SETTLED_MINUTES`]).
type IdRow = (PlayerKey, u32, u64, bool);

/// The file [`EvictIds`] is kept in beside the world save.
pub fn evict_ids_path(base: &std::path::Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.evicted", base.display()))
}

/// Whose bodies were evicted, by key, and the id each wore: the victim's
/// bags, locks, cupboards and turrets are still filed under that id, and
/// their return moves them to the new body (`Command::Rekey`, `connect_as`).
///
/// **Its own table, because losing a row costs a base.** Without the
/// `Rekey` a returning victim's cupboard refuses them and their own turrets
/// shoot them. This used to ride the 100-row [`EvictMemo`], where a script
/// joining fresh wallets pushed a real victim out in a hundred evictions,
/// and a restart forgot it outright. So:
/// - sized like the store (`MAX_SAVED_PLAYERS`), and a full table gives up
///   the oldest row of a wallet that never settled in before any settled
///   one's, and files no unsettled newcomer over a table of settled rows;
/// - kept beside the world file (`<world>.evicted`, on the world save's
///   cadence like the teams, archived with it at a wipe), so a restart that
///   brings the world back brings back who owns what in it.
///
/// A row is spent when its key is admitted (a body is theirs again) and
/// never otherwise expires. Rows are `Copy` and boxed at `new`, so a put
/// never allocates; the file's text is made off the tick, at a world save.
pub struct EvictIds {
    entries: Box<[Option<IdRow>]>,
    /// The next put's stamp (oldest-first within a rank).
    next: u64,
    file: Option<std::path::PathBuf>,
    /// Rows moved since the last file handed over.
    dirty: bool,
}

impl Default for EvictIds {
    fn default() -> Self {
        Self::open(None)
    }
}

impl EvictIds {
    /// Kept in `file` across a restart, if there is one. Dirty from the
    /// start, so the first world save writes the file even when it holds
    /// nothing: a fresh world must not inherit a stale one's rows.
    pub fn open(file: Option<std::path::PathBuf>) -> Self {
        Self {
            entries: vec![None; crate::store::MAX_SAVED_PLAYERS].into_boxed_slice(),
            next: 0,
            file,
            dirty: true,
        }
    }

    /// The id `key`'s evicted body wore.
    pub fn find(&self, key: &PlayerKey) -> Option<u32> {
        self.entries
            .iter()
            .flatten()
            .find(|(k, ..)| k == key)
            .map(|&(_, id, ..)| id)
    }

    fn forget(&mut self, key: &PlayerKey) {
        for e in self.entries.iter_mut() {
            if e.is_some_and(|(k, ..)| k == *key) {
                *e = None;
                self.dirty = true;
            }
        }
    }

    /// File `from`'s row under `to` ([`ShardCore::adopt_account`]).
    fn rekey(&mut self, from: &PlayerKey, to: &PlayerKey) {
        for (k, ..) in self.entries.iter_mut().flatten() {
            if *k == *from {
                *k = *to;
                self.dirty = true;
            }
        }
    }

    /// File `id` under `key`, replacing any earlier row for the key, else
    /// into a free row, else over the lowest-ranked one (unsettled before
    /// settled, then oldest). An unsettled key over a table of settled rows
    /// is not filed.
    fn put(&mut self, key: &PlayerKey, id: u32, settled: bool) {
        self.forget(key);
        let rank = |e: &Option<IdRow>| e.map_or((false, 0), |(_, _, n, s)| (s, n));
        let row = match self.entries.iter().position(|e| e.is_none()) {
            Some(i) => Some(i),
            None => (0..self.entries.len())
                .min_by_key(|&i| rank(&self.entries[i]))
                .filter(|&i| settled || !rank(&self.entries[i]).0),
        };
        if let Some(i) = row {
            self.entries[i] = Some((*key, id, self.next, settled));
            self.next += 1;
            self.dirty = true;
        }
    }

    /// One row per line, oldest first: the key in hex, the id, and `1` for
    /// a settled wallet.
    fn to_text(&self) -> String {
        let mut rows: Vec<&IdRow> = self.entries.iter().flatten().collect();
        rows.sort_by_key(|(_, _, n, _)| *n);
        let mut out = String::new();
        for (k, id, _, settled) in rows {
            out.push_str(&format!(
                "{} {id} {}\n",
                crate::team::hex(k.as_bytes()),
                u8::from(*settled)
            ));
        }
        out
    }

    /// Put back the rows [`Self::to_text`] wrote, oldest first, keeping
    /// only those `keep` accepts. A line that does not parse is skipped.
    /// Returns how many were kept.
    fn restore(&mut self, text: &str, keep: impl Fn(u32) -> bool) -> usize {
        let mut kept = 0;
        for line in text.lines() {
            let mut w = line.split_whitespace();
            let (Some(k), Some(id), Some(settled)) = (w.next(), w.next(), w.next()) else {
                continue;
            };
            let Some(key) = crate::team::unhex(k).and_then(|raw| PlayerKey::new(&raw)) else {
                continue;
            };
            let Ok(id) = id.parse::<u32>() else {
                continue;
            };
            if keep(id) {
                self.put(&key, id, settled == "1");
                kept += 1;
            }
        }
        kept
    }

    /// Hand the file over again at the next save: the last one was not
    /// written (`WorldDone::side_lost`).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// The file for the store thread if a row moved since the last one
    /// (`net.rs` take_world_save): it rides that world save and is written
    /// only once the world has landed (`WorldMsg::side`); a save that did
    /// not land hands it back with [`Self::mark_dirty`]. `None` with no
    /// file or nothing new.
    pub fn take_write(&mut self) -> Option<crate::slot::FileMsg> {
        let path = self.file.clone()?;
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        Some(crate::slot::FileMsg {
            path,
            text: self.to_text(),
        })
    }

    /// Read the rows back at boot, after the world they name has loaded,
    /// keeping those `keep` accepts. No file is no rows.
    pub fn load(&mut self, keep: impl Fn(u32) -> bool) -> std::io::Result<usize> {
        let Some(path) = self.file.clone() else {
            return Ok(0);
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => Ok(self.restore(&text, keep)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }
}

/// What one world slot's body was last seen wearing (`ShardCore::worn_seen`):
/// its tenant's id, the item in each wear slot and each piece's skin.
type WornSeen = (u32, [u16; WEAR_SLOTS], [u16; WEAR_SLOTS]);
/// An empty world slot's: nobody, wearing nothing.
const WORN_NONE: WornSeen = (0, [sim_core::gather::NO_ITEM; WEAR_SLOTS], [0; WEAR_SLOTS]);

/// One player slot's tag (`ShardCore::tags`). `id == 0` is an empty row —
/// a guest or a slot nobody has joined — and is never sent.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct TagRow {
    id: u32,
    address: protocol::Address,
    name: protocol::Name,
    pic: u32,
    guild: protocol::Guild,
}

impl ShardCore {
    pub fn new(seed: u64) -> Self {
        Self::with_haven(seed, sim_core::terrain::haven(seed))
    }

    /// [`ShardCore::new`] with the seed's haven already solved
    /// (`World::with_haven` has why).
    pub fn with_haven(seed: u64, haven: sim_core::terrain::Haven) -> Self {
        // Every connection slot: players, then spectator seats.
        let mut clients = Vec::with_capacity(MAX_CONNS);
        clients.resize_with(MAX_CONNS, ClientNetState::new);
        Self {
            world: World::with_haven(seed, haven),
            clients: clients.into_boxed_slice(),
            pace_slack: (0, 0),
            report_from: [0; MAX_PLAYERS],
            kill_at: [0; MAX_PLAYERS],
            queued: vec![Command::Leave { id: 0 }; MAX_COMMANDS_PER_TICK].into_boxed_slice(),
            queued_len: 0,
            cmd_buf: vec![Command::Leave { id: 0 }; MAX_COMMANDS_PER_TICK].into_boxed_slice(),
            wire_cache: vec![EntityState::default(); MAX_PLAYERS + MAX_MOBS].into_boxed_slice(),
            baseline_buf: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
            sent_buf: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
            removed_buf: [0; MAX_SNAPSHOT_ENTITIES],
            dg_buf: [0; DATAGRAM_BUDGET_BYTES],
            more_buf: [[0; DATAGRAM_BUDGET_BYTES]; SNAPSHOT_PARTS - 1],
            more_len: [0; SNAPSHOT_PARTS - 1],
            more_n: 0,
            catalog: ItemCatalog::EMPTY,
            item_descs: Box::new(protocol::ItemDescs::EMPTY),
            skin_catalog: Box::new(protocol::SkinCatalog::EMPTY),
            vendor_names: Vec::new(),
            work_names: Vec::new(),
            unlock_names: Vec::new(),
            arc_text: content::bake::ArcText::default(),
            ev_buf: [0; MAX_EVENT_MSG_BYTES],
            heard: [(0, 0, 0); MAX_PLAYERS],
            heard_len: 0,
            drawing: [false; MAX_PLAYERS],
            tags: vec![TagRow::default(); MAX_PLAYERS].into_boxed_slice(),
            agent_names: [protocol::Name::EMPTY; MAX_PLAYERS],
            worn_seen: [WORN_NONE; MAX_PLAYERS],
            worn_dressed: crate::client::PlayerSet::EMPTY,
            admins: crate::admin::Admins::none(),
            banned: crate::admin::Bans::new(),
            autosave_at: 0,
            last_saved: vec![PlayerSave::EMPTY; MAX_PLAYERS].into_boxed_slice(),
            keys: vec![None; MAX_PLAYERS].into_boxed_slice(),
            sleepers: SleeperIndex::new(),
            evicted: EvictMemo::new(),
            evict_ids: EvictIds::default(),
            watching: [None; MAX_SPECTATORS],
            shops_told: Vec::with_capacity(sim_core::limits::MAX_SHOPS),
            trust: crate::trustlog::Tap::off(),
            play: crate::playlog::Tap::off(),
            wipe: crate::wipe::Clock::off(),
            wipe_now: 0,
            wipe_say: None,
            wipe_tell: [0; MAX_PLAYERS],
            motd: Vec::new(),
            motd_tell: [0; MAX_PLAYERS],
            wipe_fired: None,
            restart: crate::wipe::Restart::default(),
            restart_say: None,
            restart_fired: false,
            standings: crate::standings::Standings::off(),
            achievements: crate::achievements::Achievements::off(),
            cheats: crate::cheat::Checks::new(),
            cheat_lat: Box::new(sim_core::terrain::Lattice::new()),
            suspects: crate::cheat::Suspects::new(),
            gifts: crate::gifts::Gifts::off(),
            mints: crate::mints::Mints::off(),
            online: crate::online::Online::off(),
            companion: crate::companion::Companion::off(),
            scribe: crate::scribe::Scribe::off(),
            langs: [0; MAX_PLAYERS],
            raid_quiet: [(u64::MAX, 0); 16],
            raid_checks: 0,
            teams: crate::team::Teams::default(),
            standings_tell: [0; MAX_PLAYERS],
            standings_say: Vec::new(),
            last_sky: 0,
            finale_staged: false,
            standings_act: 0,
            standings_freeze_said: false,
            standings_owed: [0; MAX_PLAYERS],
            standings_gen_seen: 0,
            standings_agent: [false; MAX_PLAYERS],
            commanders: [protocol::Address::GUEST; MAX_PLAYERS],
            crew_of: [0; MAX_PLAYERS],
            bank_owed: [false; MAX_PLAYERS],
            played_minute: [0; MAX_PLAYERS],
            minute_at: [(0, 0, 0); MAX_PLAYERS],
        }
    }

    /// One poll of the wipe clock, from the boundary loop about once a
    /// second with the wall clock's unix seconds. A line to say is held for
    /// the next tick's chat pump; a wipe that came due is held for
    /// [`Self::take_wipe`].
    pub fn wipe_poll(&mut self, now: u64) {
        self.wipe_now = now;
        match self.wipe.poll(now) {
            crate::wipe::Tick::Quiet => {}
            crate::wipe::Tick::Say(line) => {
                self.wipe_say = crate::wipe::chat(&line);
                let left = self
                    .wipe
                    .next()
                    .map_or(u64::MAX, |p| p.at.saturating_sub(now));
                if left <= 3_600 && !self.standings_freeze_said {
                    self.standings_freeze_said = true;
                    self.standings_say
                        .push("the hoard freezes at the wipe".into());
                    self.standings_say
                        .push("what your base holds then counts".into());
                }
            }
            crate::wipe::Tick::Wipe { blueprints, line } => {
                // The last count: what every base holds as the island ends.
                self.standings_recount();
                self.standings.rebuild();
                let last = self.standings.final_lines();
                self.standings_say.extend(last);
                self.wipe_say = crate::wipe::chat(&line);
                self.wipe_fired = Some(blueprints);
            }
        }
        self.close_sky(now);
        self.keep_finale(now);
    }

    /// The world tick the schedule's own wipe falls on, by the wall clock. An
    /// admin's `/wipe` has no finale, as it has no sky.
    fn wipe_tick(&self, now: u64) -> Option<u64> {
        let p = self.wipe.next().filter(|p| !p.by_admin)?;
        let left = p.at.saturating_sub(now);
        Some(self.world.tick + left * sim_core::limits::TICK_HZ as u64)
    }

    /// Give the finale its hour for this wipe, at boot, before the first
    /// tick. Without a schedule it keeps the hour content wrote.
    pub fn post_finale(&mut self, now: u64) {
        if let Some(at) = self.wipe_tick(now) {
            self.world.works_def.end_at(at);
        }
    }

    /// Hold the finale to the wipe: a shard that stalls drops ticks, and a
    /// week of them would put its hour past the shutdown. Moved only by a
    /// drift of two sweeps, as a command, and every client told its new hour.
    /// One that had its hour gets another only for a wipe over an hour off
    /// (`/wipe` put the old one off, then `cancel`), so a clock that slips in
    /// the last seconds never wakes it twice.
    fn keep_finale(&mut self, now: u64) {
        use sim_core::works::{finale_tick, WORKS_PERIOD_TICKS};
        let (Some(at), false) = (self.wipe_tick(now), self.finale_staged) else {
            return;
        };
        let Some((_, d)) = self.world.works_def.finale() else {
            return;
        };
        let hour = finale_tick(at);
        let moved = if self.world.tick < d.fallback_at {
            hour.abs_diff(d.fallback_at) > WORKS_PERIOD_TICKS
        } else {
            hour > self.world.tick + 3_600 * sim_core::limits::TICK_HZ as u64
        };
        if moved && self.queue(Command::WipeAt { tick: at }) {
            for c in self.clients.iter_mut() {
                c.work_cursor = 0;
            }
        }
    }

    /// `dev_finale` (`config.rs`): the finale opens now, fed or not, and has
    /// its hour `secs` from now, as if the wipe followed it.
    pub fn stage_finale(&mut self, fed: bool, secs: u32) {
        let tick = self.world.tick;
        let wc = &mut self.world.works_def;
        let Some((k, _)) = wc.finale() else {
            return;
        };
        let hz = sim_core::limits::TICK_HZ as u64;
        wc.end_at(tick + secs as u64 * hz + sim_core::works::LAST_LEAD_TICKS);
        let d = &mut wc.defs[k];
        d.set_window(d.fallback_at, d.fallback_at.saturating_sub(tick));
        let mut w = sim_core::works::Work::default();
        if fed {
            w.got = d.inputs.map(|i| i.need);
        }
        self.world.works.w[k] = w;
        self.finale_staged = true;
    }

    /// The last minutes of a scheduled wipe: the sky closes over the island,
    /// then the light goes. The schedule's own wipe only, since `/wipe
    /// cancel` could not hand the sky back. A full command buffer is tried
    /// again next second, and a shard restarted inside the window says it
    /// again over the same sky.
    fn close_sky(&mut self, now: u64) {
        use crate::wipe::{LAST_NIGHT_S, LAST_STORM_S};
        use sim_core::weather::{KEEP_TIME, KEEP_WEATHER, STORM};
        let Some(p) = self.wipe.next().filter(|p| !p.by_admin) else {
            return;
        };
        let left = p.at.saturating_sub(now);
        if left <= LAST_STORM_S && self.last_sky == 0 && self.queue_env(STORM, KEEP_TIME) {
            self.last_sky = 1;
            self.standings_say
                .push("the sky is closing over the island".into());
        }
        if left <= LAST_NIGHT_S && self.last_sky == 1 && self.queue_env(KEEP_WEATHER, NIGHTFALL_PM)
        {
            self.last_sky = 2;
            self.standings_say
                .push("the last night on this island".into());
        }
    }

    /// The wipe that came due, once: `Some(blueprints)`.
    pub fn take_wipe(&mut self) -> Option<bool> {
        self.wipe_fired.take()
    }

    /// One poll of the restart clock, beside [`Self::wipe_poll`] and with the
    /// same second.
    pub fn restart_poll(&mut self, now: u64) {
        match self.restart.poll(now) {
            crate::wipe::RestartTick::Quiet => {}
            crate::wipe::RestartTick::Say(line) => self.restart_say = crate::wipe::chat(&line),
            crate::wipe::RestartTick::Go(line) => {
                self.restart_say = crate::wipe::chat(&line);
                self.restart_fired = true;
            }
        }
    }

    /// Restart `minutes` from `now`: the operator's SIGUSR1, which has no
    /// chat line to arrive on (`bin/shard.rs`).
    pub fn restart_in(&mut self, now: u64, minutes: u16) {
        self.restart.set(now, minutes);
    }

    /// The restart that came due, once.
    pub fn take_restart(&mut self) -> bool {
        std::mem::take(&mut self.restart_fired)
    }

    /// Say a server line to one connected slot, or to all of them.
    /// `/brain`'s answer for the player `who`: the nearest living animal to
    /// their body (`admin::brain_line`), or why there is none.
    fn brain_answer(&self, who: u32) -> String {
        let w = &self.world;
        let Some(me) = Self::world_slot_of(w, who).map(|s| &w.players[s]) else {
            return "no body to measure from".to_string();
        };
        let (mx, mz) = (
            me.body.qx as f32 * sim_core::movement::POS_XZ_Q,
            me.body.qz as f32 * sim_core::movement::POS_XZ_Q,
        );
        let mut best: Option<(usize, f32)> = None;
        for (slot, m) in w.mobs.m.iter().enumerate() {
            if !m.alive {
                continue;
            }
            let dx = m.body.qx as f32 * sim_core::movement::POS_XZ_Q - mx;
            let dz = m.body.qz as f32 * sim_core::movement::POS_XZ_Q - mz;
            let d2 = dx * dx + dz * dz;
            if best.is_none_or(|(_, b)| d2 < b) {
                best = Some((slot, d2));
            }
        }
        let Some((slot, d2)) = best else {
            return "no animal alive".to_string();
        };
        let m = &w.mobs.m[slot];
        let target = w
            .players
            .get(m.target as usize)
            .filter(|p| p.active)
            .map(|p| p.id);
        crate::admin::brain_line(slot, m, target, d2.sqrt(), w.tick)
    }

    /// The shard's answer to one player, as a `[server]` line. A player's name
    /// or wallet in any line of its own goes through `client_core::named::mark_name`,
    /// which is what hides it in streamer mode.
    fn answer(
        &mut self,
        to: usize,
        line: String,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let line = crate::admin::cut(&line, protocol::ChatText::CAP);
        if let Some(text) = protocol::ChatText::sanitize(line.as_bytes()) {
            let line = crate::admin::server_line(&text);
            self.say_server(Some(to), &line, stats, send);
        }
    }

    fn say_server(
        &mut self,
        to: Option<usize>,
        line: &protocol::ChatText,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let len =
            match protocol::encode_event_chat(0, protocol::Channel::Global, line, &mut self.ev_buf)
            {
                Ok(len) => len,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    return;
                }
            };
        for to_slot in 0..MAX_PLAYERS {
            if !self.clients[to_slot].connected || to.is_some_and(|t| t != to_slot) {
                continue;
            }
            if send(Lane::Event, to_slot, &self.ev_buf[..len]) {
                ShardStats::bump(&stats.ev_sent);
            } else {
                // `pump_chat`'s policy: a lost line is counted and not
                // resynced, because no walk would bring it back.
                ShardStats::bump(&stats.chat_undelivered);
            }
        }
    }

    /// The wipe lines this tick owes: the countdown to everyone, and the
    /// next-wipe line to whoever joined or asked.
    fn pump_wipe(&mut self, stats: &ShardStats, send: &mut impl FnMut(Lane, usize, &[u8]) -> bool) {
        if let Some(line) = self.wipe_say.take() {
            self.say_server(None, &line, stats, send);
        }
        if let Some(line) = self.restart_say.take() {
            self.say_server(None, &line, stats, send);
        }
        for slot in 0..MAX_PLAYERS {
            let at = self.motd_tell[slot];
            if at == 0 || self.world.tick < at {
                continue;
            }
            self.motd_tell[slot] = 0;
            let motd = std::mem::take(&mut self.motd);
            for line in &motd {
                self.say_server(Some(slot), line, stats, send);
            }
            self.motd = motd;
        }
        for slot in 0..MAX_PLAYERS {
            let at = self.wipe_tell[slot];
            if at == 0 || self.world.tick < at {
                continue;
            }
            self.wipe_tell[slot] = 0;
            let line = self
                .wipe
                .notice()
                .unwrap_or_else(|| "no wipe is scheduled".into());
            if let Some(line) = crate::wipe::chat(&line) {
                self.say_server(Some(slot), &line, stats, send);
            }
        }
    }

    /// Queue the sky/clock verb outside the admin lane — the boot's
    /// `dev_env` (`config.rs`). False ⇒ the command buffer was full.
    pub fn queue_env(&mut self, weather: u8, time_pm: u16) -> bool {
        self.queue(Command::AdminEnv { weather, time_pm })
    }

    /// Player `id` joined connection `slot` as `key` (the proven wallet, or
    /// `None` for a guest). Their tag starts as the address alone and is owed
    /// to everyone; the platform name follows through [`Self::set_face`].
    pub fn tag_join(&mut self, slot: usize, id: u32, key: Option<&PlayerKey>) {
        if slot >= MAX_PLAYERS {
            return;
        }
        // The shard's own lines, then the next wipe, said a few seconds after
        // the door so the client is up to read them (`pump_wipe`).
        if !self.motd.is_empty() {
            self.motd_tell[slot] = self.world.tick + 4 * sim_core::limits::TICK_HZ as u64;
        }
        if self.wipe.next().is_some() {
            self.wipe_tell[slot] = self.world.tick + 5 * sim_core::limits::TICK_HZ as u64;
        }
        // Then the standings: last wipe, your hall, where you stand.
        self.standings_tell[slot] = self.world.tick + 7 * sim_core::limits::TICK_HZ as u64;
        self.standings_owed[slot] = STANDINGS_ALL;
        self.bank_owed[slot] = true;
        // What the shard gave this wallet, owed now rather than with the
        // platform's answer, which may never come (`skins.rs`: unknown
        // changes nothing).
        let gifted = self.gifted(slot);
        if !gifted.is_empty() {
            self.clients[slot].skins_pending = Some(gifted);
        }
        let address = key.and_then(|k| protocol::Address::from_hex(k.as_bytes()));
        self.tags[slot] = match address {
            Some(address) if !address.is_guest() => TagRow {
                id,
                address,
                name: protocol::Name::EMPTY,
                pic: 0,
                guild: protocol::Guild::NONE,
            },
            _ => TagRow::default(),
        };
        self.owe_tag(slot);
    }

    /// The platform said what player `id` on `slot` is called and looks like
    /// (`faces.rs`). Dropped if the slot has a new tenant; a no-op if nothing
    /// moved, so a repeated read costs no bandwidth.
    pub fn set_face(
        &mut self,
        slot: usize,
        id: u32,
        name: protocol::Name,
        pic: u32,
        guild: protocol::Guild,
    ) {
        if slot >= MAX_PLAYERS || !self.clients[slot].connected || self.clients[slot].id != id {
            return;
        }
        // An agent the platform has no name for keeps its own.
        let name = if name.is_empty() {
            self.agent_names[slot]
        } else {
            name
        };
        let row = &mut self.tags[slot];
        if row.id != id || (row.name == name && row.pic == pic && row.guild == guild) {
            return;
        }
        row.name = name;
        row.pic = pic;
        row.guild = guild;
        self.owe_tag(slot);
        if let Some(key) = self.key_str(slot) {
            self.standings.name(&key, name.as_str());
        }
    }

    /// How much JUNK `slot`'s wallet may still put through the exchange this
    /// wipe: the shard's cap, raised while the exchange burns, less what it
    /// already took. Zero for a guest, and for a declared agent unless the
    /// shard pays agents (`prize_agents`): a crew of programs that never
    /// sleeps would otherwise be a wallet-sized tap per body. The wallet's
    /// standings row is made here, or the allowance is zero
    /// (`Standings::allowance`).
    fn extract_allowance(&mut self, slot: usize) -> u32 {
        let Some(key) = self.key_str(slot) else {
            return 0;
        };
        if self.standings_agent[slot] && !self.standings.prizes.agents {
            return 0;
        }
        let pct = sim_core::works::knob_pct(
            &self.world.works_def,
            self.world.works.unlocks,
            sim_core::works::KNOB_EXTRACT_PCT,
        );
        self.standings.allowance(&key, pct).min(u32::MAX as u64) as u32
    }

    /// Whether `slot`'s new tenant declared itself an agent (`HELLO_AGENT`).
    /// An agent's mark is owed to everyone, so chat and nametags can say so.
    /// An agent's self-declared name (`--agent-name`): its tag's name until
    /// the platform names its wallet, so players see `flint (agent)` rather
    /// than an address. A platform name always wins ([`Self::set_face`]).
    /// Called on every join, empty for a person, so a slot's next tenant
    /// never inherits it.
    pub fn name_agent(&mut self, slot: usize, name: protocol::Name) {
        if slot >= MAX_PLAYERS {
            return;
        }
        self.agent_names[slot] = name;
        let row = &mut self.tags[slot];
        if row.id != 0 && row.id == self.clients[slot].id && row.name.is_empty() && !name.is_empty()
        {
            row.name = name;
            self.owe_tag(slot);
        }
    }

    /// The wallet the agent in `slot` said it serves (`HELLO_COMMANDER`,
    /// v154): after `note_agent`, which clears it for every new tenant. A
    /// person names nobody; the mark itself waits on `refresh_crews`.
    pub fn note_commander(&mut self, slot: usize, commander: protocol::Address) {
        if slot < MAX_PLAYERS && self.standings_agent[slot] {
            self.commanders[slot] = commander;
        }
    }

    pub fn note_agent(&mut self, slot: usize, agent: bool) {
        // A new tenant of the slot serves nobody until it says whom.
        if slot < MAX_PLAYERS {
            self.commanders[slot] = protocol::Address::GUEST;
            self.crew_of[slot] = 0;
        }
        if let Some(a) = self.standings_agent.get_mut(slot) {
            *a = agent;
            if agent {
                for c in self.clients.iter_mut() {
                    c.agents_owed.insert(slot);
                }
            }
        }
    }

    /// A minute of play for every connected wallet that played it: alive,
    /// awake, and since the last one either its body went
    /// [`MINUTE_WALK_M`] or the sim reported an outcome of its own act
    /// (`played_minute`). Both are what the server saw, never what a
    /// client's input bits or a blind verb claim. What a purse's
    /// `prize_min_minutes`, `extract_min_minutes` and the gifts are
    /// measured in, so a wallet parked on the island, dead or asleep earns
    /// none of them. From the boundary loop's minute.
    pub fn standings_minute(&mut self) {
        for slot in 0..MAX_PLAYERS {
            let id = self.clients[slot].id;
            let acted = std::mem::take(&mut self.played_minute[slot]);
            let acted = acted != 0 && acted == id;
            if !self.clients[slot].connected {
                continue;
            }
            let Some(w) = Self::world_slot_of(&self.world, id) else {
                continue;
            };
            let p = &self.world.players[w];
            // Where this minute found the body, kept whatever it came to,
            // so the next minute measures from here.
            let (was, qx, qz) =
                std::mem::replace(&mut self.minute_at[slot], (id, p.body.qx, p.body.qz));
            let (dx, dz) = (
                i64::from(p.body.qx) - i64::from(qx),
                i64::from(p.body.qz) - i64::from(qz),
            );
            let walked = was == id && dx * dx + dz * dz >= MINUTE_WALK_Q * MINUTE_WALK_Q;
            if p.dead || p.sleeping || !(walked || acted) {
                continue;
            }
            let Some(key) = self.key_str(slot) else {
                continue;
            };
            let tag = &self.tags[slot];
            let name = if tag.id == self.clients[slot].id {
                tag.name.as_str().to_string()
            } else {
                String::new()
            };
            let agent = self.standings_agent[slot];
            self.standings.minute(&key, &name, agent);
        }
    }

    /// Who is connected now, wallets only, handed to `online.rs` for the
    /// platform's "playing now" and hours on record. From the minute.
    pub fn publish_online(&mut self) {
        let mut roster = Vec::new();
        for slot in 0..MAX_PLAYERS {
            if !self.clients[slot].connected {
                continue;
            }
            let Some(key) = self
                .key_str(slot)
                .filter(|k| crate::standings::is_holder(k))
            else {
                continue;
            };
            let tag = &self.tags[slot];
            let name = if tag.id == self.clients[slot].id {
                tag.name.as_str().to_string()
            } else {
                String::new()
            };
            let safe = Self::world_slot_of(&self.world, self.clients[slot].id)
                .map(|w| &self.world.players[w])
                .is_some_and(|p| p.safe && !p.dead && !p.sleeping);
            roster.push(crate::online::Who {
                wallet: key.to_ascii_lowercase(),
                name,
                agent: self.standings_agent[slot],
                safe,
            });
        }
        self.online.publish(roster);
    }

    /// The island as the companion shows it (`companion.rs`): every body
    /// with its wallet, state, place and team, and every base's crew.
    pub fn publish_companion(&mut self) {
        use crate::companion::{Base, Person, Snap, ToWeb};
        let m = |q: i32| ((q as i64 * 3) / 100).clamp(0, protocol::TEAM_POS_MAX_M as i64) as u16;
        let mut people = Vec::new();
        for p in self.world.players.iter() {
            if !p.active || p.id == 0 {
                continue;
            }
            let state = if p.sleeping {
                protocol::TEAM_ASLEEP
            } else if p.dead || p.wounded {
                protocol::TEAM_DEAD
            } else {
                protocol::TEAM_AWAKE
            };
            let team = self.teams.leader_of(p.id);
            people.push(Person {
                wallet: self.wallet_of(p.id).unwrap_or_default(),
                name: self.name_of(p.id),
                id: p.id,
                state,
                x_m: m(p.body.qx),
                z_m: m(p.body.qz),
                online: (0..MAX_PLAYERS)
                    .any(|s| self.clients[s].connected && self.clients[s].id == p.id),
                team,
                leader: team == p.id,
            });
        }
        let bases = self
            .world
            .deploys
            .hearths()
            .iter()
            .map(|h| {
                let (x, z) = self.world.deploys.hearth_xz(h);
                Base {
                    x_m: x.clamp(0.0, protocol::TEAM_POS_MAX_M as f32) as u16,
                    z_m: z.clamp(0.0, protocol::TEAM_POS_MAX_M as f32) as u16,
                    crew: h.crew.members().to_vec(),
                }
            })
            .collect();
        let players = (0..MAX_PLAYERS)
            .filter(|&s| self.clients[s].connected)
            .count() as u32;
        self.companion.send(ToWeb::Snap(Snap {
            tick: self.world.tick,
            day_tick: sim_core::weather::day_tick(self.world.tick, &self.world.env),
            players,
            people,
            bases,
        }));
    }

    /// Player `id`'s wallet: a connected player's, else a sleeper's. `None`
    /// for a guest or a gone body.
    fn wallet_of(&self, id: u32) -> Option<String> {
        let key = match (0..MAX_PLAYERS)
            .find(|&s| self.clients[s].connected && self.clients[s].id == id)
        {
            Some(slot) => *self.keys.get(slot)?.as_ref()?,
            None => self.sleepers.key_of(id)?,
        };
        // A banned wallet is nobody to the companion: its sleeper stays on
        // the island, but the page is a door too. Blank in the snap, it
        // cannot sign in, and a session it already holds sees no team,
        // hears no line and gets no alert.
        if self.banned.contains(&key) {
            return None;
        }
        core::str::from_utf8(key.as_bytes())
            .ok()
            .map(str::to_ascii_lowercase)
    }

    /// What player `id` is called, from the tag row that last named them.
    fn name_of(&self, id: u32) -> String {
        self.tags
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.name.as_str().to_string())
            .unwrap_or_default()
    }

    /// A team line for the companion's history: who said it, and every
    /// wallet on the team, connected or asleep, so a teammate away from the
    /// game reads it later.
    fn tell_companion(&mut self, from: u32, text: &protocol::ChatText, team: &[u32], web: bool) {
        if !self.companion.on() {
            return;
        }
        let line = crate::companion::Line {
            from: self.wallet_of(from).unwrap_or_default(),
            name: self.name_of(from),
            text: String::from_utf8_lossy(text.as_bytes()).into_owned(),
            hearers: team.iter().filter_map(|&id| self.wallet_of(id)).collect(),
            web,
        };
        self.companion.send(crate::companion::ToWeb::Line(line));
    }

    /// A line typed on the companion page: said on the wallet's team channel
    /// as if typed in the game, from their body, connected or asleep.
    fn say_from_web(
        &mut self,
        line: crate::companion::WebLine,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        if self.banned.contains(&line.wallet) {
            ShardStats::bump(&stats.chat_undelivered);
            return;
        }
        let id = (0..MAX_PLAYERS)
            .find(|&s| {
                self.clients[s].connected
                    && self.keys.get(s).and_then(|k| k.as_ref()) == Some(&line.wallet)
            })
            .map(|s| self.clients[s].id)
            .or_else(|| {
                self.sleepers
                    .find(&line.wallet)
                    .filter(|&id| self.world.is_sleeper(id))
            });
        let Some(id) = id else {
            ShardStats::bump(&stats.chat_undelivered);
            return;
        };
        let mut team = [0u32; protocol::TEAM_MAX];
        let mates = self.teams.team_of(id);
        team[..mates.len()].copy_from_slice(mates);
        let team = &team[..mates.len()];
        if team.is_empty() {
            ShardStats::bump(&stats.chat_undelivered);
            return;
        }
        self.tell_companion(id, &line.text, team, true);
        let len = match encode_event_chat(id, protocol::Channel::Team, &line.text, &mut self.ev_buf)
        {
            Ok(len) => len,
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                return;
            }
        };
        for to_slot in 0..MAX_PLAYERS {
            if !self.clients[to_slot].connected || !team.contains(&self.clients[to_slot].id) {
                continue;
            }
            if send(Lane::Event, to_slot, &self.ev_buf[..len]) {
                ShardStats::bump(&stats.ev_sent);
            } else {
                ShardStats::bump(&stats.chat_undelivered);
            }
        }
    }

    /// A structure took a hit at build cell `(cx, cz)`: tell the crew of
    /// every base whose claim covers it, once a base per quiet window, and
    /// look up at most two hits a tick.
    fn note_raid(&mut self, cx: u16, cz: u16, level: u8, loc: u8) {
        if !self.companion.on() || self.raid_checks >= 2 {
            return;
        }
        // A piece the grid cannot name — or a door in its doorway, which
        // shares its spelled id — is where the piece stands; one a killing
        // blow already took was alerted on by the blows before it.
        let (x, z) = if sim_core::build::spelled_id(cx, cz, level, loc).is_some() {
            match self.world.pieces.find(cx, cz, level, loc) {
                Some(r) => self.world.pieces.anchor_of(r),
                None => return,
            }
        } else {
            sim_core::deploy::cell_center(cx, cz)
        };
        self.raid_checks += 1;
        let tick = self.world.tick;
        for hi in 0..self.world.deploys.hearths().len() {
            let h = self.world.deploys.hearths()[hi];
            if !self.world.deploys.hearth_covers(hi, x, z) {
                continue;
            }
            let key = ((h.cx as u64) << 24) | ((h.cz as u64) << 8) | h.level as u64;
            if self
                .raid_quiet
                .iter()
                .any(|&(k, t)| k == key && tick < t + crate::companion::RAID_QUIET_TICKS)
            {
                continue;
            }
            let oldest = (0..self.raid_quiet.len())
                .min_by_key(|&i| (self.raid_quiet[i].0 != u64::MAX, self.raid_quiet[i].1))
                .unwrap_or(0);
            self.raid_quiet[oldest] = (key, tick);
            let (hx, hz) = self.world.deploys.hearth_xz(&h);
            let wallets = h
                .crew
                .members()
                .iter()
                .filter_map(|&id| self.wallet_of(id))
                .collect();
            self.companion
                .send(crate::companion::ToWeb::Alert(crate::companion::Alert {
                    x_m: hx.clamp(0.0, protocol::TEAM_POS_MAX_M as f32) as u16,
                    z_m: hz.clamp(0.0, protocol::TEAM_POS_MAX_M as f32) as u16,
                    wallets,
                }));
        }
    }

    /// The wallet on `slot`, as the standings file it. `None` for a guest.
    fn key_str(&self, slot: usize) -> Option<String> {
        let k = self.keys.get(slot)?.as_ref()?;
        core::str::from_utf8(k.as_bytes()).ok().map(str::to_string)
    }

    /// Who player `id` is to the standings: their wallet and what the
    /// platform calls them (empty for not yet). A connected player, else a
    /// sleeper; a guest, an animal or a gone body is nobody.
    fn standing_who(&self, id: u32) -> Option<(String, String)> {
        if let Some(slot) =
            (0..MAX_PLAYERS).find(|&s| self.clients[s].connected && self.clients[s].id == id)
        {
            let key = self.key_str(slot)?;
            let tag = &self.tags[slot];
            let name = if tag.id == id { tag.name.as_str() } else { "" };
            return Some((key, name.to_string()));
        }
        let k = self.sleepers.key_of(id)?;
        let key = core::str::from_utf8(k.as_bytes()).ok()?.to_string();
        Some((key, String::new()))
    }

    /// `id` played this minute (`standings_minute`), on the sim's word.
    fn note_played(&mut self, id: u32) {
        if let Some(slot) = self.client_slot_of(id) {
            self.played_minute[slot] = id;
        }
    }

    /// This tick's events, tallied: what was given to the works, the deeds,
    /// the kills, and who played the minute. After `World::tick` ran
    /// `cmd_buf[..n]`, before the events are routed.
    ///
    /// A minute is played by an outcome the sim reported for the player's
    /// own act, one that cost something or changed the world: a swing or a
    /// loot that paid, a hit, a shot, a craft queued, a deposit, an
    /// extraction, a lesson, a meal, a piece, deployable or charge placed.
    /// Never by a refusal, nor by a verb that can be sent blind at no cost
    /// (a drink, a reload, a slot move, a talk, a respawn), nor by a queue
    /// finishing on its own.
    fn note_standings(&mut self, n: usize) {
        use sim_core::works::{WORK_EV_COUNTDOWN, WORK_EV_LIT, WORK_EV_REKINDLED};
        use sim_core::world::TRUST_GIVE;
        // Slots whose craft the sim refused this tick.
        let mut craft_refused = crate::client::PlayerSet::EMPTY;
        for i in 0..self.world.events.len() {
            let ev = self.world.events.entries()[i];
            match ev.code {
                EV_GAVE => {
                    self.note_played(ev.a);
                    // What the finale takes scores nothing: the last day
                    // moves no board.
                    if self.is_finale(ev.b & 0xffff) {
                        continue;
                    }
                    if let Some((k, l)) = self.standing_who(ev.a) {
                        self.standings.gave(&k, &l, (ev.b >> 16) as u16, ev.c);
                    }
                }
                EV_WORK if self.is_finale(ev.a) => self.note_crown(ev),
                // The exchange opening, lighting or going to embers moves
                // everyone's way out.
                EV_WORK if Some(ev.a as usize) == self.exchange() => {
                    self.bank_owed = [true; MAX_PLAYERS];
                    if ev.b == WORK_EV_LIT || ev.b == WORK_EV_REKINDLED {
                        self.note_work_deed(ev);
                    }
                }
                // A work with a countdown lights naming nobody: the deed is
                // the deposit that met its quota and started the count.
                EV_WORK
                    if ev.b == WORK_EV_LIT
                        || ev.b == WORK_EV_REKINDLED
                        || ev.b == WORK_EV_COUNTDOWN =>
                {
                    self.note_work_deed(ev);
                }
                EV_EXTRACTED => {
                    self.note_played(ev.a);
                    if let Some((k, l)) = self.standing_who(ev.a) {
                        self.standings.extracted(&k, &l, ev.c);
                    }
                    if let Some(slot) = self.client_slot_of(ev.a) {
                        self.bank_owed[slot] = true;
                    }
                }
                EV_MECH_SOLVED => {
                    let Some((k, l)) = self.standing_who(ev.b) else {
                        continue;
                    };
                    let name = self
                        .arc_text
                        .mech_names
                        .get(ev.a as usize)
                        .map_or("a lock", |n| n.as_str());
                    let what = format!("opened {name}");
                    // Once a day per wallet and lock, named for its first
                    // opener only (`Standings::solved`).
                    self.standings.solved(&k, &l, ev.a, self.world.tick, &what);
                }
                // Each names its actor in `a`: the striker, the shooter, the
                // learner, the eater (or the hand on a syringe).
                EV_HIT | EV_SHOT | EV_RESEARCH | EV_CONSUMED => self.note_played(ev.a),
                // A swing or a loot that paid. A give's receipt names the
                // receiver, who only stood there: the act was the giver's.
                EV_GATHER => {
                    let given = self
                        .world
                        .trust
                        .rows()
                        .iter()
                        .any(|r| r.verb == TRUST_GIVE && r.counterparty == ev.a);
                    if !given {
                        self.note_played(ev.a);
                    }
                }
                // The owner is the hand that placed it (`place_deploy`).
                EV_DEPLOY_PLACED => self.note_played(ev.c),
                // A piece and a charge name nobody: the tick's own command
                // does, as the achievements match them.
                EV_PIECE_PLACED => {
                    if let Some((id, _)) = self.piece_by(&self.cmd_buf[..n], ev) {
                        self.note_played(id);
                    }
                }
                EV_CHARGE_PLACED => {
                    if let Some(id) = self.charge_by(&self.cmd_buf[..n], ev) {
                        self.note_played(id);
                    }
                }
                EV_CRAFT_REFUSED => {
                    if let Some(slot) = self.client_slot_of(ev.a) {
                        craft_refused.insert(slot);
                    }
                }
                EV_DEATH => {
                    let victim = self.standing_who(ev.a);
                    let killer = (ev.b != ev.a).then(|| self.standing_who(ev.b)).flatten();
                    self.standings.kill(
                        killer.as_ref().map(|(k, l)| (k.as_str(), l.as_str())),
                        victim.as_ref().map(|(k, l)| (k.as_str(), l.as_str())),
                        self.world.tick,
                    );
                }
                _ => {}
            }
        }
        // A craft the sim queued (it took the inputs) plays the minute; a
        // queued craft says nothing, so it is the command a live body sent
        // with no refusal beside it. Its units landing later
        // (`EV_CRAFT_DONE`) do not: a queue of slow crafts would play
        // hours of minutes for a body that walked away.
        for i in 0..n {
            let Command::Craft { id, .. } = self.cmd_buf[i] else {
                continue;
            };
            let Some(slot) = self.client_slot_of(id) else {
                continue;
            };
            if !craft_refused.contains(slot) && self.world.live_slot_of(id).is_some() {
                self.played_minute[slot] = id;
            }
        }
    }

    /// This tick's aims, shots and hits through the cheat checks
    /// (`cheat.rs`); a flag is a `suspect` line in the anomaly log, named,
    /// and a row in the ring an admin's `/suspects` reads.
    fn note_cheats(&mut self, ops: &mut Ops<'_>) {
        use crate::anomaly::{Kind, Record};
        let tick = self.world.tick;
        let mut ground = crate::cheat::Ground {
            seed: self.world.seed,
            haven: &self.world.haven,
            cols: self.world.pieces.cols(),
            lat: &mut self.cheat_lat,
        };
        let (clients, agent, teams, tags) = (
            &self.clients,
            &self.standings_agent,
            &self.teams,
            &self.tags,
        );
        // The agents on the shard, gathered once: `exempt` is asked for every
        // watcher of the wall scan, and a scan of every connection each time
        // made it quadratic.
        let mut agents = [0u32; MAX_PLAYERS];
        let mut n_agents = 0;
        for s in 0..MAX_PLAYERS {
            if clients[s].connected && agent[s] {
                agents[n_agents] = clients[s].id;
                n_agents += 1;
            }
        }
        let agents = &agents[..n_agents];
        let exempt = |id: u32| agents.contains(&id);
        let world = &self.world;
        let suspects = &mut self.suspects;
        self.cheats.tick(
            tick,
            &world.players,
            world.events.entries(),
            |id| world.player_slot(id),
            exempt,
            |a, b| teams.mates(a, b),
            |from, to| ground.hidden(from, to),
            |f| {
                let name = tags
                    .iter()
                    .find(|t| t.id == f.who)
                    .map_or(protocol::Name::EMPTY, |t| t.name);
                ops.log.push(
                    Record::new(tick, Kind::Suspect, f.check as u16, f.who)
                        .with(f.a, f.b, f.c)
                        .note(name.as_str().as_bytes()),
                );
                suspects.push(tick, f, name);
            },
        );
    }

    /// This tick's events, tallied into each wallet's achievements
    /// (`achievements.rs`). `n` is how many of `cmd_buf` the tick ran.
    ///
    /// The cost is the point of the shape: nothing happens unless a wallet
    /// is connected; a tracked event costs a slot lookup (a scan of
    /// `MAX_PLAYERS` ids) and a bit or counter set in place; an event that
    /// names no actor (a piece, a charge, a corpse) is matched to the tick's
    /// own command or hit; the pack sweep reads one body a tick. Nothing here
    /// allocates unless something was earned, and the writer thread does the
    /// formatting.
    fn note_achievements(&mut self, n: usize) {
        use sim_core::works::{WORK_EV_COUNTDOWN, WORK_EV_LIT};
        use sim_core::world::{
            EV_ARC_DID, EV_ASSIST, EV_BAG_DROPPED, EV_CHARGE_PLACED, EV_CONSUMED, EV_CRAFT_DONE,
            EV_DEATH, EV_DEPLOY_PLACED, EV_DOOR, EV_DRANK, EV_EXTRACTED, EV_GATHER, EV_GAVE,
            EV_HIT, EV_PIECE_PLACED, EV_RESEARCH, EV_RESPAWN, EV_STOCK, EV_SWIPE, EV_VEND,
            EV_VITALS,
        };
        let tick = self.world.tick;
        if tick.is_multiple_of(crate::achievements::FLUSH_SECS * sim_core::limits::TICK_HZ as u64) {
            let standings = &self.standings;
            self.achievements
                .flush(|k| standings.label_of(k).map(str::to_string));
        }
        if !self.achievements.tracking() {
            return;
        }
        for i in 0..self.world.events.len() {
            let ev = self.world.events.entries()[i];
            let who = match ev.code {
                EV_GATHER | EV_CRAFT_DONE | EV_RESEARCH | EV_VEND | EV_CONSUMED | EV_DRANK
                | EV_VITALS | EV_RESPAWN | EV_STOCK | EV_GAVE | EV_EXTRACTED | EV_ARC_DID
                | EV_SWIPE | EV_ASSIST | EV_HIT => ev.a,
                EV_DEPLOY_PLACED => ev.c,
                // A lock mints no deployable: its placement is a door
                // announcement with the lock bit, matched to this tick's own
                // `PlaceDeploy` of a lock at that address.
                EV_DOOR if ev.b & 0b100 != 0 => ev.c,
                // The deposit that started a countdown lit it (the light
                // itself names nobody: `c` is 0 and no slot answers).
                EV_WORK if ev.b == WORK_EV_LIT || ev.b == WORK_EV_COUNTDOWN => ev.c,
                EV_MECH_SOLVED => ev.b,
                // The killer of another player.
                EV_DEATH if ev.b != ev.a && ev.b & sim_core::limits::MOB_ID_TAG == 0 => ev.b,
                // A piece, a charge and a corpse name nobody: the tick's own
                // command (or the killing hit) does.
                EV_PIECE_PLACED => match self.piece_by(&self.cmd_buf[..n], ev) {
                    Some((id, _)) => id,
                    None => continue,
                },
                EV_CHARGE_PLACED => match self.charge_by(&self.cmd_buf[..n], ev) {
                    Some(id) => id,
                    None => continue,
                },
                EV_BAG_DROPPED if ev.b & sim_core::limits::MOB_ID_TAG != 0 => {
                    match self.animal_killer(ev.b) {
                        Some(id) => id,
                        None => continue,
                    }
                }
                _ => continue,
            };
            let Some(slot) = self.client_slot_of(who) else {
                continue;
            };
            if !self.achievements.tracks(slot) {
                continue;
            }
            match ev.code {
                EV_DOOR => {
                    if let Some(row) = self.lock_placed(&self.cmd_buf[..n], who, ev) {
                        self.achievements.placed(slot, row);
                    }
                }
                EV_WORK => self.achievements.lit(slot, ev.a as usize),
                EV_MECH_SOLVED => self.achievements.solved(slot, ev.a as usize),
                EV_DEATH => {
                    let range = self
                        .world
                        .players
                        .iter()
                        .find(|p| p.id == ev.a)
                        .map_or(0, |p| p.death_range_cm);
                    self.achievements.killed_player(slot, range);
                }
                EV_PIECE_PLACED => match self.piece_by(&self.cmd_buf[..n], ev) {
                    Some((_, Piece::Placed(row))) => {
                        let shape = self
                            .world
                            .build
                            .pieces
                            .get(usize::from(row))
                            .map_or(u8::MAX, |d| d.shape);
                        self.achievements.built(slot, shape);
                    }
                    Some((_, Piece::Upgraded(material))) => {
                        self.achievements.upgraded(slot, material)
                    }
                    None => {}
                },
                EV_CHARGE_PLACED => self.achievements.thrown(slot),
                EV_BAG_DROPPED => {
                    let kind = sim_core::mob::slot_of_id(ev.b)
                        .and_then(|m| self.world.mobs.m.get(m))
                        .map_or(u8::MAX, |m| m.kind);
                    self.achievements.killed_animal(slot, kind);
                }
                _ => self.achievements.event(slot, ev),
            }
        }
        let slot = self.achievements.sweep_next();
        if self.clients[slot].connected && self.achievements.tracks(slot) {
            let id = self.clients[slot].id;
            if let Some(w) = Self::world_slot_of(&self.world, id) {
                let p = &self.world.players[w];
                self.achievements.swept(slot, &p.inv, &p.worn, p.glyphs);
            }
        }
    }

    /// A seated join, for the play log (`playlog.rs`): resets the slot's
    /// tally. Called by the shard loop with what `connect_as` answered.
    pub fn play_join(
        &mut self,
        slot: usize,
        id: u32,
        key: Option<PlayerKey>,
        how: Admitted,
        agent: bool,
    ) {
        let how = match how {
            Admitted::Fresh => crate::playlog::How::Fresh,
            Admitted::Restored => crate::playlog::How::Restored,
            Admitted::TookOver => crate::playlog::How::TookOver,
        };
        self.play.join(self.world.tick, slot, id, key, how, agent);
    }

    /// Where a body stands, in quanta (`(0, 0)` when there is none).
    fn play_at(&self, id: u32) -> (i32, i32) {
        Self::world_slot_of(&self.world, id).map_or((0, 0), |w| {
            let b = &self.world.players[w].body;
            (b.qx, b.qz)
        })
    }

    /// This tick's events into the play log (`playlog.rs`): a line for each
    /// thing worth counting, a bump on the session tally of whoever did it,
    /// and once a minute the world's population. Nothing runs with no log.
    /// The ring takes `Copy` records; nothing here allocates or formats.
    fn note_play(&mut self, n: usize, stats: &ShardStats) {
        use crate::playlog::{Rec, What};
        use sim_core::limits::{MOB_ID_TAG, TICK_HZ};
        use sim_core::world::*;
        if !self.play.on() {
            return;
        }
        let tick = self.world.tick;
        if tick.is_multiple_of(TICK_HZ as u64) {
            for slot in 0..MAX_PLAYERS {
                if self.clients[slot].connected {
                    self.play.rtt(slot, stats.slot_rtt_us.load(slot));
                }
            }
        }
        if tick.is_multiple_of(crate::playlog::PULSE_SECS * TICK_HZ as u64) {
            let (mut awake, mut sleepers, mut dead) = (0u16, 0u16, 0u16);
            for p in self.world.players.iter().filter(|p| p.active) {
                if p.sleeping {
                    sleepers += 1;
                } else {
                    awake += 1;
                }
                if p.dead {
                    dead += 1;
                }
            }
            let rec = Rec::Pulse {
                tick,
                awake,
                sleepers,
                dead,
                animals: self.world.mobs.m.iter().filter(|m| m.alive).count() as u16,
                pieces: self.world.pieces.len() as u32,
                deploys: self.world.deploys.len() as u32,
                bags: self.world.backpacks.len() as u32,
            };
            self.play.push(rec);
        }
        for i in 0..self.world.events.len() {
            let ev = self.world.events.entries()[i];
            let player = |id: u32| id != 0 && id & MOB_ID_TAG == 0;
            // (what, who, a, b, c), or a tally-only event handled inline.
            let line = match ev.code {
                EV_DEATH => {
                    let (cause, item, range) = self
                        .world
                        .players
                        .iter()
                        .find(|p| p.id == ev.a)
                        .map_or((u8::MAX, u16::MAX, 0), |p| {
                            (p.death_cause, p.death_item, p.death_range_cm)
                        });
                    let killer = if ev.b != ev.a { ev.b } else { 0 };
                    if let Some(t) = self.tally_of(ev.a) {
                        t.deaths += 1;
                    }
                    if player(killer) {
                        if let Some(t) = self.tally_of(killer) {
                            t.kills += 1;
                        }
                    }
                    let c = (u32::from(item) << 16) | u32::from(range / 10);
                    Some((What::Death, ev.a, killer, u32::from(cause), c))
                }
                EV_RESPAWN => {
                    self.bump(ev.a, |t| t.respawns += 1);
                    Some((What::Respawn, ev.a, ev.b, 0, 0))
                }
                EV_CRAFT_DONE => {
                    self.bump(ev.a, |t| t.crafted += 1);
                    Some((What::Craft, ev.a, ev.b >> 16, (ev.b & 0xffff) + ev.c, 0))
                }
                EV_PIECE_PLACED => match self.piece_by(&self.cmd_buf[..n], ev) {
                    Some((id, Piece::Placed(row))) => {
                        self.bump(id, |t| t.built += 1);
                        let d = self.world.build.pieces.get(usize::from(row));
                        let (shape, material) = d.map_or((0, 0), |d| (d.shape, d.material));
                        Some((
                            What::Build,
                            id,
                            u32::from(row),
                            u32::from(shape),
                            u32::from(material),
                        ))
                    }
                    Some((id, Piece::Upgraded(m))) => {
                        self.bump(id, |t| t.upgraded += 1);
                        Some((What::Upgrade, id, u32::from(m), 0, 0))
                    }
                    None => None,
                },
                EV_DEPLOY_PLACED => {
                    self.bump(ev.c, |t| t.deployed += 1);
                    let row = ev.b & 0xff;
                    Some((What::Deploy, ev.c, row, self.deploy_item(row), 0))
                }
                EV_PIECE_REMOVED => Some((What::PieceGone, 0, ev.b & 0xff, 0, 0)),
                EV_DEPLOY_REMOVED => {
                    let row = ev.b & 0xff;
                    Some((What::DeployGone, ev.c, row, self.deploy_item(row), 0))
                }
                EV_CHARGE_PLACED => self.charge_by(&self.cmd_buf[..n], ev).map(|id| {
                    self.bump(id, |t| t.charges += 1);
                    (What::Charge, id, 0, 0, 0)
                }),
                EV_BAG_DROPPED if ev.b & MOB_ID_TAG != 0 => self.animal_killer(ev.b).map(|id| {
                    self.bump(id, |t| t.animals += 1);
                    let kind = sim_core::mob::slot_of_id(ev.b)
                        .and_then(|m| self.world.mobs.m.get(m))
                        .map_or(u8::MAX, |m| m.kind);
                    (What::Animal, id, u32::from(kind), 0, 0)
                }),
                EV_RESEARCH => {
                    self.bump(ev.a, |t| t.researched += 1);
                    let item = self
                        .world
                        .craft
                        .recipes
                        .get(ev.b as usize)
                        .map_or(u32::MAX, |r| u32::from(r.output));
                    Some((What::Research, ev.a, ev.b, item, ev.c))
                }
                EV_EXTRACTED => {
                    self.bump(ev.a, |t| t.extracted += ev.c);
                    Some((What::Extract, ev.a, ev.b, ev.c, 0))
                }
                EV_GAVE => {
                    self.bump(ev.a, |t| t.gave += ev.c);
                    Some((What::Gave, ev.a, ev.b >> 16, ev.b & 0xffff, ev.c))
                }
                EV_VEND => {
                    self.bump(ev.a, |t| t.traded += 1);
                    Some((What::Vend, ev.a, ev.b, ev.c, 0))
                }
                EV_SHOP => {
                    self.bump(ev.a, |t| t.traded += 1);
                    Some((What::Shop, ev.a, ev.b, ev.c >> 16, ev.c & 0xffff))
                }
                EV_SWIPE => Some((What::Swipe, ev.a, ev.b, ev.c, 0)),
                EV_WHEEL_BET => {
                    self.bump(ev.a, |t| t.gambled += 1);
                    Some((What::WheelBet, ev.a, ev.b, ev.c, 0))
                }
                EV_WHEEL_PAID => Some((What::WheelPaid, ev.a, ev.b, ev.c, 0)),
                EV_SLOTS => {
                    self.bump(ev.a, |t| t.gambled += 1);
                    Some((What::Slots, ev.a, ev.b >> 8, ev.b & 0xff, ev.c >> 12))
                }
                EV_PAID => Some((What::Paid, ev.a, ev.b, ev.c, 0)),
                // A convoy's `c` is its code and its road, nobody's id.
                EV_WORK => {
                    let convoy = ev.b == sim_core::works::WORK_EV_CONVOY;
                    let who = if convoy { 0 } else { ev.c };
                    Some((What::Work, who, ev.a, ev.b, 0))
                }
                EV_MECH_SOLVED => Some((What::Solved, ev.b, ev.a, 0, 0)),
                EV_ARC_DID => Some((What::Arc, ev.a, ev.b, ev.c >> 8, 0)),
                EV_WOUNDED => {
                    self.bump(ev.a, |t| t.wounded += 1);
                    Some((What::Wounded, ev.a, ev.c, 0, 0))
                }
                EV_RECOVERED => Some((What::Recovered, ev.a, ev.b, ev.c, 0)),
                EV_ASSIST if ev.c == u32::from(sim_core::assist::ASSIST_TICKS) => {
                    self.bump(ev.a, |t| t.revives += 1);
                    Some((What::Revived, ev.b, ev.a, 0, 0))
                }
                EV_CRAFT_REFUSED | EV_BUILD_REFUSED | EV_DEPLOY_REFUSED | EV_RESEARCH_REFUSED
                | EV_SWIPE_REFUSED | EV_ARC_REFUSED | EV_WHEEL_REFUSED | EV_SLOTS_REFUSED => {
                    self.bump(ev.a, |t| t.refused += 1);
                    Some((What::Refused, ev.a, u32::from(ev.code), ev.b, 0))
                }
                EV_VEND_REFUSED => {
                    self.bump(ev.a, |t| t.refused += 1);
                    Some((What::Refused, ev.a, u32::from(ev.code), ev.b, 0))
                }
                EV_SHOP_REFUSED => {
                    self.bump(ev.a, |t| t.refused += 1);
                    Some((What::Refused, ev.a, u32::from(ev.code), ev.c >> 24, 0))
                }
                // Too many for a line each: the session tally keeps them.
                EV_GATHER => {
                    self.bump(ev.a, |t| t.gathered += (ev.b & 0xffff) + ev.c);
                    None
                }
                EV_HIT => {
                    let dmg = u32::from(sim_core::world::hit_damage(ev.c));
                    if player(ev.a) {
                        self.bump(ev.a, |t| {
                            t.hits += 1;
                            t.damage_dealt += dmg;
                        });
                    }
                    if player(ev.b) {
                        self.bump(ev.b, |t| t.damage_taken += dmg);
                    }
                    None
                }
                EV_SHOT => {
                    self.bump(ev.a, |t| t.shots += 1);
                    None
                }
                EV_CONSUMED => {
                    self.bump(ev.a, |t| t.ate += 1);
                    None
                }
                EV_DRANK => {
                    self.bump(ev.a, |t| t.drank += 1);
                    None
                }
                EV_GATHER_REFUSED | EV_CONSUME_REFUSED | EV_MOVE_REFUSED | EV_RELOAD_REFUSED => {
                    self.bump(ev.a, |t| t.refused += 1);
                    None
                }
                _ => None,
            };
            if let Some((what, who, a, b, c)) = line {
                let at = if who != 0 { self.play_at(who) } else { (0, 0) };
                self.play.push(Rec::Play {
                    tick,
                    what,
                    who,
                    a,
                    b,
                    c,
                    at,
                });
            }
        }
    }

    /// The play log's tally for a connected player id.
    fn tally_of(&mut self, id: u32) -> Option<&mut crate::playlog::Tally> {
        let slot = self.client_slot_of(id)?;
        self.play.tally(slot)
    }

    fn bump(&mut self, id: u32, f: impl FnOnce(&mut crate::playlog::Tally)) {
        if let Some(t) = self.tally_of(id) {
            f(t);
        }
    }

    /// The item a deploy row places, `u32::MAX` past the table.
    fn deploy_item(&self, row: u32) -> u32 {
        self.world
            .deploy
            .defs
            .get(row as usize)
            .map_or(u32::MAX, |d| u32::from(d.item))
    }

    /// The deploy row of the lock `who` placed this tick at `ev`'s door, if
    /// that is what `ev` announces.
    fn lock_placed(
        &self,
        cmds: &[Command],
        who: u32,
        ev: sim_core::world::SimEvent,
    ) -> Option<u16> {
        let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
        let (level, loc) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8);
        let defs = &self.world.deploy.defs;
        cmds.iter().find_map(|c| match *c {
            Command::PlaceDeploy {
                id,
                row,
                cx: x,
                cz: z,
                level: l,
                loc: o,
                ..
            } if id == who
                && (x, z, l, o) == (cx, cz, level, loc)
                && defs
                    .get(usize::from(row))
                    .is_some_and(|d| d.arch == sim_core::deploy::ARCH_LOCK) =>
            {
                Some(row)
            }
            _ => None,
        })
    }

    /// Who placed or upgraded the piece `EV_PIECE_PLACED` announces, and
    /// which: the tick's own `Place` or `Upgrade` at that address.
    fn piece_by(&self, cmds: &[Command], ev: sim_core::world::SimEvent) -> Option<(u32, Piece)> {
        let at = (
            (ev.a >> 16) as u16,
            ev.a as u16,
            (ev.b >> 16) as u8,
            (ev.b >> 8) as u8,
        );
        let row = (ev.b & 0xff) as u16;
        // A lattice placement names its piece by footprint, not by the
        // address the event spells: matched against the record it made.
        let made = self.world.pieces.find(at.0, at.1, at.2, at.3).copied();
        let frame = made.and_then(|r| self.world.pieces.frame(r.bld).copied());
        cmds.iter().find_map(|c| match *c {
            Command::Place {
                id,
                row: r,
                cx,
                cz,
                level,
                loc,
                ..
            } if (cx, cz, level, loc) == at && r == row => Some((id, Piece::Placed(r))),
            Command::PlaceAt {
                id,
                row: r,
                bld,
                level,
                sock,
            } if r == row
                && made.is_some_and(|m| (m.bld, m.level, m.sock) == (bld, level, sock)) =>
            {
                Some((id, Piece::Placed(r)))
            }
            Command::PlaceFree {
                id,
                row: r,
                x_cm,
                z_cm,
                yaw,
                ..
            } if r == row
                && made.is_some_and(|m| m.level == 0)
                && frame.is_some_and(|f| (f.origin_cm, f.yaw) == ((x_cm, z_cm), yaw)) =>
            {
                Some((id, Piece::Placed(r)))
            }
            Command::Upgrade {
                id,
                cx,
                cz,
                level,
                loc,
                material,
            } if (cx, cz, level, loc) == at => Some((id, Piece::Upgraded(material))),
            _ => None,
        })
    }

    /// Who stuck the charge `EV_CHARGE_PLACED` announces: the tick's own
    /// `Throw` at that address.
    fn charge_by(&self, cmds: &[Command], ev: sim_core::world::SimEvent) -> Option<u32> {
        let at = (
            (ev.a >> 16) as u16,
            ev.a as u16,
            (ev.b >> 16) as u8,
            (ev.b >> 8) as u8,
        );
        cmds.iter().find_map(|c| match *c {
            Command::Throw {
                id,
                cx,
                cz,
                level,
                loc,
                ..
            } if (cx, cz, level, loc) == at => Some(id),
            _ => None,
        })
    }

    /// Who killed the animal whose corpse is `mob`: the last player to hit
    /// it this tick. A death with no hit this tick (a fire, a fall) is
    /// nobody's.
    fn animal_killer(&self, mob: u32) -> Option<u32> {
        use sim_core::world::EV_HIT;
        let evs = self.world.events.entries();
        (0..self.world.events.len()).rev().find_map(|i| {
            let e = evs[i];
            (e.code == EV_HIT && e.b == mob && e.a & sim_core::limits::MOB_ID_TAG == 0)
                .then_some(e.a)
        })
    }

    /// What the achievements owe their earners: each unlock's popup
    /// (`SUB_ACHIEVEMENT`), to the one who earned it.
    fn pump_achievements(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let mut owed: Vec<(usize, protocol::Achieved)> = Vec::new();
        self.achievements.take_tells(|slot, a| owed.push((slot, a)));
        for (slot, a) in owed {
            if !self.clients[slot].connected {
                continue;
            }
            match protocol::encode_event_achievement(&a, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }
    }

    /// A work lit or rekindled by a player (`EV_WORK`): the deed, on their
    /// row. Lighting is worth more the later the work's act; a rekindle is
    /// a deed once an hour per wallet and work (`Standings::rekindled`).
    fn note_work_deed(&mut self, ev: sim_core::world::SimEvent) {
        let Some((k, l)) = self.standing_who(ev.c) else {
            return;
        };
        let name = self
            .work_names
            .get(ev.a as usize)
            .map_or("a work", |n| n.as_str());
        if ev.b == sim_core::works::WORK_EV_LIT || ev.b == sim_core::works::WORK_EV_COUNTDOWN {
            let act = self
                .world
                .works_def
                .get(ev.a as usize)
                .map_or(1, |d| d.act.max(1)) as u64;
            let what = format!("lit {name}");
            let points = self.standings.rules.lit_points * act;
            self.standings.deed(&k, &l, points, Some(&what));
        } else {
            self.standings.rekindled(&k, &l, ev.a, self.world.tick);
        }
    }

    /// Whether work `k` is the wipe's finale.
    fn is_finale(&self, k: u32) -> bool {
        let wc = &self.world.works_def;
        wc.get(k as usize).is_some_and(|d| d.is_finale())
    }

    /// The finale: who fed the last of it, worth a deed and no points, and at
    /// its hour what went. Said to everyone and scored on no board, so
    /// nothing done on the last day moves a placing or a payout.
    fn note_crown(&mut self, ev: sim_core::world::SimEvent) {
        use sim_core::works::{WORK_EV_COUNTDOWN, WORK_EV_EMBERS, WORK_EV_LIT};
        let k = ev.a as usize;
        match ev.b {
            WORK_EV_COUNTDOWN => {
                if let Some((key, l)) = self.standing_who(ev.c) {
                    let name = self.work_names.get(k).map_or("the finale", |n| n.as_str());
                    let what = format!("fed {name}");
                    self.standings.deed(&key, &l, 0, Some(&what));
                }
            }
            WORK_EV_LIT => {
                let ends = self.world.works_def.get(k).is_some_and(|d| d.ends);
                let (mut crown, aboard) = self.crown_record(k);
                let lines = Self::crown_lines(&crown, ends);
                self.standings_say.extend(lines);
                if ends {
                    for id in aboard {
                        if let Some(slot) = self.client_slot_of(id) {
                            self.achievements.took(slot);
                        }
                    }
                } else {
                    (crown.count, crown.took) = (0, Vec::new());
                }
                self.standings.set_crown(crown);
            }
            WORK_EV_EMBERS => {
                self.standings_say
                    .push("NOTHING WENT. The crown was not fed".into());
                self.standings.set_crown(Default::default());
            }
            _ => {}
        }
    }

    /// The crown went: who is on it, people before agents, and who fed it
    /// most, as chat says it and the hall keeps it; and the ids up there.
    fn crown_record(&self, k: usize) -> (crate::standings::Crown, Vec<u32>) {
        use crate::standings::MAX_CROWN;
        use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
        let z = &self.world.haven.ziggurat;
        let mut aboard: Vec<(bool, u32)> = self
            .world
            .players
            .iter()
            .filter(|p| p.active && !p.sleeping && !p.dead && !p.wounded)
            .filter(|p| {
                let (x, wz) = (p.body.qx as f32 * POS_XZ_Q, p.body.qz as f32 * POS_XZ_Q);
                sim_core::monument::on_crown(z, x, p.body.qy as f32 * POS_Y_Q, wz)
            })
            .map(|p| {
                let slot = self.client_slot_of(p.id);
                (slot.is_some_and(|s| self.standings_agent[s]), p.id)
            })
            .collect();
        aboard.sort_unstable();
        let name = |id: u32| {
            let (key, name) = self.standing_who(id)?;
            let label = match (name.is_empty(), self.standings.label_of(&key)) {
                (false, _) => name,
                (true, Some(l)) if !l.is_empty() => l.to_string(),
                _ => crate::standings::short_label(&key),
            };
            Some((key, label))
        };
        let mut fed: Vec<sim_core::works::Credit> = self.world.works.w[k].credits.to_vec();
        fed.sort_by_key(|c| core::cmp::Reverse(c.points));
        let crown = crate::standings::Crown {
            went: true,
            count: aboard.len() as u32,
            took: aboard
                .iter()
                .filter_map(|&(_, id)| name(id))
                .take(MAX_CROWN)
                .collect(),
            fed: fed
                .iter()
                .filter(|c| c.points > 0)
                .filter_map(|c| name(c.id).map(|(k, l)| (k, u64::from(c.points), l)))
                .take(MAX_CROWN)
                .collect(),
        };
        (crown, aboard.into_iter().map(|(_, id)| id).collect())
    }

    /// The crown's hour in chat. On an island that goes on after it (`ends`
    /// false), nobody is taken.
    fn crown_lines(crown: &crate::standings::Crown, ends: bool) -> Vec<String> {
        use client_core::named::mark_name;
        const FED: usize = 5;
        let names: Vec<String> = crown.took.iter().map(|(_, l)| mark_name(l)).collect();
        let more = crown.count as usize - names.len();
        let mut lines = match (crown.count, ends) {
            (0, _) => vec!["IT WENT EMPTY".to_string()],
            (_, true) => crate::wipe::roll("IT WENT. It took", &names, more),
            (_, false) => crate::wipe::roll("IT WENT. Up there:", &names, more),
        };
        let fed = crown.fed.iter().take(FED).map(|(_, _, l)| mark_name(l));
        let fed: Vec<String> = fed.collect();
        if !fed.is_empty() {
            lines.extend(crate::wipe::roll("fed most by", &fed, 0));
        }
        lines
    }

    /// What the stone and THE TRADER say of the last crown, from the hall:
    /// once at boot, and again when an admin blanks a name.
    pub fn tell_last_crown(&mut self) {
        (self.arc_text.last, self.arc_text.last_crown) = self.standings.hall.crown_words();
    }

    /// The exchange's work index: the work whose floor opens extraction.
    fn exchange(&self) -> Option<usize> {
        let wc = &self.world.works_def;
        if wc.extract_unlock == sim_core::works::NO_UNLOCK {
            return None;
        }
        (0..wc.count as usize).find(|&k| wc.defs[k].floor == wc.extract_unlock)
    }

    /// `slot`'s way out, if owed (`SUB_BANK`). False when the ring refused
    /// it: the rest of the drip waits too.
    fn drip_bank(
        &mut self,
        slot: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) -> bool {
        if !self.bank_owed.get(slot).copied().unwrap_or(false) {
            return true;
        }
        let wc = &self.world.works_def;
        let key = self.key_str(slot);
        let pct = sim_core::works::knob_pct(
            wc,
            self.world.works.unlocks,
            sim_core::works::KNOB_EXTRACT_PCT,
        );
        let wallet = key.as_deref().is_some_and(crate::standings::is_wallet);
        let row = key.as_deref().and_then(|k| self.standings.row_of(k));
        let clamp = |v: u64| v.min(u32::MAX as u64) as u32;
        let view = protocol::BankView {
            work: self.exchange().map_or(protocol::BANK_NO_WORK, |k| k as u8),
            open: wc.extract_unlock != sim_core::works::NO_UNLOCK
                && sim_core::works::holds(self.world.works.unlocks, wc.extract_unlock),
            pays: self.standings.exits.cap > 0,
            fee_pct: self.standings.exits.fee_pct.min(100) as u8,
            coin: wc.coin,
            cap: if wallet {
                clamp(self.standings.cap(pct))
            } else {
                0
            },
            taken: row.map_or(0, |r| clamp(r.taken)),
            credited: row.map_or(0, |r| clamp(r.extracted)),
        };
        match protocol::encode_event_bank(&view, &mut self.ev_buf) {
            Ok(len) => {
                if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                    return false;
                }
                ShardStats::bump(&stats.ev_sent);
            }
            Err(_) => ShardStats::bump(&stats.encode_range_errors),
        }
        self.bank_owed[slot] = false;
        true
    }

    /// Count every base: its boxes' contents, its hearth's stock and the
    /// deployables standing in its claim, split evenly across the crew the
    /// standings can name. Once a minute from the boundary loop, and at the
    /// wipe and the shutdown before the last save. Against the claim cache
    /// the last tick's sweep refreshed (`Deploys::crew_hearth_at`'s
    /// contract).
    pub fn standings_recount(&mut self) {
        let d = &self.world.deploys;
        let dc = &self.world.deploy;
        let rules = &self.standings.rules;
        let hearths = d.hearths();
        let mut value = vec![0u64; hearths.len()];
        let covering = |x: f32, z: f32| (0..hearths.len()).find(|&hi| d.hearth_covers(hi, x, z));
        for b in d.boxes() {
            let (x, z) = b.xz();
            if let Some(hi) = covering(x, z) {
                for st in b.items.iter().filter(|st| st.count > 0) {
                    value[hi] += rules.worth(st.item, st.count as u32);
                }
            }
        }
        for e in d.entries() {
            let (x, z) = e.place_xz(self.world.pieces.cols());
            if let (Some(hi), Some(def)) = (covering(x, z), dc.defs.get(e.row as usize)) {
                value[hi] += rules.worth(def.item, 1);
            }
        }
        for (hi, h) in hearths.iter().enumerate() {
            for (i, &n) in h.stock.iter().enumerate().take(dc.mat_count as usize) {
                value[hi] += rules.worth(dc.mats[i], n);
            }
        }
        let mut shares = Vec::new();
        for (hi, h) in hearths.iter().enumerate() {
            if value[hi] == 0 {
                continue;
            }
            let crew: Vec<(String, String)> = h
                .crew
                .members()
                .iter()
                .filter_map(|&id| self.standing_who(id))
                .collect();
            if crew.is_empty() {
                continue;
            }
            let each = value[hi] / crew.len() as u64;
            shares.extend(crew.into_iter().map(|(k, l)| (k, l, each)));
        }
        self.standings.set_hoards(&shares);
    }

    /// What the standings owe chat this tick: the join lines, an act
    /// turning over, the leaders every two hours, the wipe's last word.
    fn pump_standings(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let tick = self.world.tick;
        let act = self.world.works.act(&self.world.works_def);
        // A finale open under a shut Gate (`dev_finale`) is an act nobody
        // reached.
        let gate = self.world.works.gate_open(&self.world.works_def);
        let told = act < sim_core::works::ACT_FINALE || gate;
        if self.standings_act != 0 && act > self.standings_act && told {
            use sim_core::works::{ACT_FINALE, ACT_GATE};
            self.standings_say.push(
                match act {
                    ACT_FINALE.. => "ACT IV: the steel doors are open",
                    ACT_GATE => "ACT III: the ring's terminal has woken",
                    _ => "ACT II: the works wake",
                }
                .into(),
            );
            // The doors take no deposits.
            if act <= ACT_GATE {
                self.standings_say
                    .push("what you give them counts: /top".into());
            }
        }
        self.standings_act = act;
        let every = 2 * 3_600 * sim_core::limits::TICK_HZ as u64;
        if tick > 0 && tick.is_multiple_of(every) {
            self.standings.rebuild();
            if !self
                .standings
                .board(crate::standings::BOARD_ISLAND)
                .top
                .is_empty()
            {
                let line = self.standings.leader_line(crate::standings::BOARD_ISLAND);
                self.standings_say.push(format!("leads: {line}"));
            }
        }
        for line in std::mem::take(&mut self.standings_say) {
            if let Some(text) = crate::wipe::chat(&line) {
                self.say_server(None, &text, stats, send);
            }
        }
        for slot in 0..MAX_PLAYERS {
            let at = self.standings_tell[slot];
            if at == 0 || tick < at {
                continue;
            }
            self.standings_tell[slot] = 0;
            if !self.clients[slot].connected {
                continue;
            }
            self.standings.rebuild();
            let key = self.key_str(slot);
            for line in self.standings.join_lines(key.as_deref()) {
                self.answer(slot, line, stats, send);
            }
        }
    }

    /// Look at what every body wears, and owe each connection the ones that
    /// changed since last tick (a new tenant in a slot counts as a change).
    /// 100 slots × two compares a tick.
    fn note_worn(&mut self) {
        for w in 0..MAX_PLAYERS {
            let p = &self.world.players[w];
            let now = if p.active {
                let mut items = [sim_core::gather::NO_ITEM; WEAR_SLOTS];
                let mut skins = [0u16; WEAR_SLOTS];
                for ((item, skin), s) in items.iter_mut().zip(skins.iter_mut()).zip(p.worn.iter()) {
                    if s.count > 0 {
                        *item = s.item;
                        *skin = s.skin;
                    }
                }
                (p.id, items, skins)
            } else {
                WORN_NONE
            };
            if self.worn_seen[w] != now {
                if self.worn_seen[w].0 != now.0 {
                    self.worn_dressed.remove(w); // a new tenant starts undressed
                }
                if now.1 != [sim_core::gather::NO_ITEM; WEAR_SLOTS] {
                    self.worn_dressed.insert(w);
                }
                self.worn_seen[w] = now;
                if self.worn_dressed.contains(w) {
                    for c in self.clients.iter_mut() {
                        c.worn_owed.insert(w);
                    }
                }
            }
        }
    }

    fn owe_tag(&mut self, slot: usize) {
        for c in self.clients.iter_mut() {
            c.tags_owed.insert(slot);
        }
    }

    /// The platform said what connection `slot`, player `id`, owns
    /// (`skins.rs`, read off the sim thread by the accept loop). Held on the
    /// client until the next tick queues it as `Command::SkinsOwned`, so a
    /// full command queue delays the set rather than dropping it. An id
    /// that no longer names this slot's tenant is a stale answer about
    /// somebody who left, and is dropped.
    ///
    /// What the shard gave this wallet (`gifts.rs`) is added on top: the
    /// platform's answer is the tokens, and a gift is not one.
    pub fn skins_owned(&mut self, slot: usize, id: u32, owned: sim_core::skin::SkinSet) {
        // A sale whose token the wallet now holds is done: the token is the
        // proof from here (`mints.rs`).
        if let Some(key) = self
            .key_str(slot)
            .filter(|k| crate::standings::is_holder(k))
        {
            if self
                .clients
                .get(slot)
                .is_some_and(|c| c.connected && c.id == id)
            {
                self.mints.settle(&key, owned, &self.world.skins);
            }
        }
        let gifted = self.gifted(slot);
        let Some(c) = self.clients.get_mut(slot) else {
            return;
        };
        if c.connected && c.id == id {
            c.skins_platform = owned;
            c.skins_pending = Some(owned.union(c.skins_solana).union(gifted));
        }
    }

    /// What connection `slot`, player `id`, holds on Solana (`skins.rs`):
    /// added to the platform's answer, which never replaces it. No mint to
    /// settle: nothing on Solana is sold here. An answer that changes nothing
    /// owes the sim nothing, so a dark collection is no work at all.
    pub fn skins_solana(&mut self, slot: usize, id: u32, owned: sim_core::skin::SkinSet) {
        let gifted = self.gifted(slot);
        let Some(c) = self.clients.get_mut(slot) else {
            return;
        };
        if c.connected && c.id == id && c.skins_solana != owned {
            c.skins_solana = owned;
            c.skins_pending = Some(c.skins_platform.union(owned).union(gifted));
        }
    }

    /// What the shard gave `slot`'s wallet. Empty for a guest.
    fn gifted(&self, slot: usize) -> sim_core::skin::SkinSet {
        self.key_str(slot)
            .filter(|k| crate::standings::is_holder(k))
            .map(|k| self.gifts.of(&k, &self.world.skins))
            .unwrap_or_default()
    }

    /// A gift topic was asked (`content/arc.toml`): give `set` to `slot`'s
    /// wallet, and owe the sim the owned set with it. A wallet that has not
    /// played [`crate::gifts::GIFT_MIN_MINUTES`] this wipe is told to come
    /// back (`Early`): a gift needs only a wallet, and wallets are free.
    fn give_skins(&mut self, slot: usize, set: sim_core::skin::SkinSet) -> content::bake::Gift {
        use content::bake::Gift;
        let Some(key) = self
            .key_str(slot)
            .filter(|k| crate::standings::is_holder(k))
        else {
            return Gift::Guest;
        };
        if self.gifts.of(&key, &self.world.skins).has_all(&set) {
            return Gift::Owned;
        }
        if self.played_of(&key) < crate::gifts::GIFT_MIN_MINUTES {
            return Gift::Early;
        }
        if !self.gifts.give(&key, set, &self.world.skins) {
            return Gift::Owned;
        }
        let gifted = self.gifts.of(&key, &self.world.skins);
        if let Some(c) = self.clients.get_mut(slot) {
            c.skins_pending = Some(c.skins_platform.union(c.skins_solana).union(gifted));
        }
        Gift::Given
    }

    /// A sale THE OUTFITTER was paid for: owe `slot`'s wallet a token for
    /// every row of `set` (`mints.rs`). Not `Given` if the wallet came to
    /// hold it, or to be owed it, while the payment was out.
    fn sell_unlock(&mut self, slot: usize, set: sim_core::skin::SkinSet) -> content::bake::Gift {
        use content::bake::Gift;
        let Some(key) = self
            .key_str(slot)
            .filter(|k| crate::standings::is_holder(k))
        else {
            return Gift::Guest;
        };
        let gifted = self.gifts.of(&key, &self.world.skins);
        if self.clients[slot]
            .skins_platform
            .union(gifted)
            .has_all(&set)
        {
            return Gift::Owned;
        }
        if self.mints.waiting(&key, set, &self.world.skins) {
            return Gift::Waiting;
        }
        // Asked once more at the sale: a wipe may have closed while the
        // payment was out, and `EV_PAID` gives the price back.
        if self.played_of(&key) < self.sale_min_minutes() {
            return Gift::Early;
        }
        // One sale of each per wallet a wipe, written down before the sale:
        // a token sent on and bought again would be coin into tokens without
        // end. Bought already (or no room to write it down), the price goes
        // back.
        let catalogs = self.catalogs_of(set);
        if self.bought_this_wipe(&key, &catalogs) || !self.standings.buy(&key, &catalogs) {
            return Gift::Owned;
        }
        let unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.mints.sell(&key, set, &self.world.skins, unix);
        Gift::Given
    }

    /// The catalog ids of `set`'s rows.
    fn catalogs_of(&self, set: sim_core::skin::SkinSet) -> Vec<u16> {
        let rows = self.world.skins.rows();
        (0..rows.len())
            .filter(|&i| set.has(i))
            .map(|i| rows[i].catalog)
            .collect()
    }

    /// Whether `key` bought any of `catalogs` this wipe (`Standings::buy`).
    fn bought_this_wipe(&self, key: &str, catalogs: &[u16]) -> bool {
        catalogs.iter().any(|&c| self.standings.bought(key, c))
    }

    /// Minutes `key` played this wipe (`standings_minute`).
    fn played_of(&self, key: &str) -> u32 {
        self.standings.row_of(key).map_or(0, |r| r.played)
    }

    /// Minutes a wallet must play this wipe before THE OUTFITTER sells it a
    /// token: the gift's floor, or `extract_min_minutes` when higher. A token
    /// leaves the island as extracted Junk does, and a wallet is a free
    /// keypair: without this, one rug a wallet is one rug a script.
    fn sale_min_minutes(&self) -> u32 {
        self.standings
            .exits
            .min_minutes
            .max(crate::gifts::GIFT_MIN_MINUTES)
    }

    /// A priced gift topic was asked: a guest, an owner, a buyer whose
    /// token is still on the way, a wallet that bought it this wipe already
    /// (and sent it on) and one that has not played
    /// [`Self::sale_min_minutes`] are answered at once, paying nothing;
    /// anyone else's payment is queued (one at a time), and `EV_PAID` sells
    /// and answers. `tag` comes back on it to name the topic.
    fn ask_priced(
        &mut self,
        slot: usize,
        set: sim_core::skin::SkinSet,
        (item, count): (u16, u16),
        tag: u32,
    ) -> Option<content::bake::Gift> {
        use content::bake::Gift;
        let Some(key) = self
            .key_str(slot)
            .filter(|k| crate::standings::is_holder(k))
        else {
            return Some(Gift::Guest);
        };
        let gifted = self.gifts.of(&key, &self.world.skins);
        let c = &self.clients[slot];
        if c.skins_platform.union(gifted).has_all(&set) {
            return Some(Gift::Owned);
        }
        if self.mints.waiting(&key, set, &self.world.skins) {
            return Some(Gift::Waiting);
        }
        if self.bought_this_wipe(&key, &self.catalogs_of(set)) {
            return Some(Gift::Owned);
        }
        if self.played_of(&key) < self.sale_min_minutes() {
            return Some(Gift::Early);
        }
        if !c.paying {
            let id = c.id;
            if self.queue(Command::Pay {
                id,
                item,
                count,
                tag,
            }) {
                self.clients[slot].paying = true;
            }
        }
        None
    }

    /// The platform's item store said what each skin costs
    /// (`skins::prices_of`). A row whose coin or price moved is rewritten,
    /// and when any did every client's skin drip starts over, so a store
    /// screen shows what the store charges. Rows are overwritten by index on
    /// the client, so a re-drip replaces and never appends.
    pub fn skin_prices(
        &mut self,
        prices: &[Option<crate::skins::Price>; sim_core::limits::MAX_SKINS],
    ) {
        let n = (self.skin_catalog.count as usize).min(sim_core::limits::MAX_SKINS);
        let mut moved = false;
        for (row, price) in self.skin_catalog.rows[..n].iter_mut().zip(prices) {
            let (coin, amount) = price.unwrap_or((protocol::COIN_NONE, 0));
            if row.coin != coin || row.price != amount {
                row.coin = coin;
                row.price = amount;
                moved = true;
            }
        }
        if moved {
            for c in self.clients.iter_mut() {
                c.skins_cursor = 0;
            }
        }
    }

    fn queue(&mut self, cmd: Command) -> bool {
        // Half the command budget is reserved for the per-tick inputs.
        if self.queued_len >= MAX_COMMANDS_PER_TICK - MAX_PLAYERS {
            return false;
        }
        self.queued[self.queued_len] = cmd;
        self.queued_len += 1;
        true
    }

    /// Install a client on `slot` with player `id`, as a **fresh** character.
    /// False ⇒ retry next tick (queue full — refuse, never grow).
    #[must_use]
    pub fn connect(&mut self, slot: usize, id: u32) -> bool {
        self.connect_as(slot, id, None, None).is_some()
    }

    /// Whether the next queued seat would meet a world with no free slot —
    /// the moment two-phase eviction has to act. Counted against the world
    /// **plus this window's own queue**: seats queued ahead will consume
    /// free slots before this one lands and queued `Evict`s will open them,
    /// so the arithmetic is about the world the join will actually meet,
    /// not the one standing now. (A `Wake` is neither: a takeover reuses
    /// the sleeper's own slot.)
    fn slots_short(&self) -> bool {
        let free = self.world.players.iter().filter(|p| !p.active).count();
        let mut seats = 0usize;
        let mut freed = 0usize;
        for cmd in self.queued[..self.queued_len].iter() {
            match cmd {
                Command::Join { .. } | Command::JoinAs { .. } => seats += 1,
                Command::Evict { .. } => freed += 1,
                _ => {}
            }
        }
        free + freed <= seats
    }

    /// Whether this window's queue has already committed the sleeping body
    /// `id`: an `Evict` is about to remove it, or a `Wake` is about to hand
    /// it back to its owner. Either way it is not available to be woken by
    /// — or evicted for — the join being admitted now, and without this
    /// check two joins in one window would nominate the same victim and
    /// the second would land on a world with no slot to give.
    fn spoken_for(&self, sleeper: u32) -> bool {
        self.queued[..self.queued_len].iter().any(|cmd| match *cmd {
            Command::Evict { id } => id == sleeper,
            Command::Wake { sleeper: s, .. } => s == sleeper,
            _ => false,
        })
    }

    /// Whether the wallet `key` has settled in this wipe: played
    /// [`EVICT_SETTLED_MINUTES`]. A guest (no key) never has.
    fn settled(&self, key: Option<&PlayerKey>) -> bool {
        key.and_then(|k| core::str::from_utf8(k.as_bytes()).ok())
            .is_some_and(|k| self.played_of(k) >= EVICT_SETTLED_MINUTES)
    }

    /// The eviction policy, picked by the server because only the server can
    /// file the victim's save before the world forgets the body; the world
    /// only obeys the id (`Command::Evict`), which keeps the choice in the
    /// command stream (wall 5). Bodies this window already spoke for are
    /// skipped.
    ///
    /// **Throwaways first, and a guarded body is held while its sleep is
    /// young.** Longest-asleep alone let anyone evict any sleeper by churning
    /// guest joins: log off mid-fight or mid-raid, script a few hundred
    /// joins, and the body (gear and all) left the world within seconds, to
    /// come back later where it lay (`JoinAs`, kit and all, hostility
    /// pardoned). So a body is *guarded* when a wallet will come back for it
    /// with something to keep: a settled wallet's ([`Self::settled`]), or any
    /// wallet's that holds gear (`store::holds`), is wounded or is hostile.
    /// Guests, spawn-kit wallets and corpses (whose gear is in their bag
    /// already) go first. A guarded body is *held* (not evicted at all)
    /// while hostile, else until it has slept [`EVICT_MIN_SLEEP_TICKS`], but
    /// only the newest [`EVICT_MAX_HELD`] at once; the rest rank as guarded.
    /// Longest-asleep within each, ties on slot. `None` when every sleeper
    /// is held: the join is refused (`connect_as`), never seated over a body
    /// that must stay.
    ///
    /// Bounded by `MAX_PLAYERS` squared on fixed arrays, run only by a join
    /// that needs a slot, and allocation-free (`PlayerSave` is `Copy`).
    fn evict_victim(&self) -> Option<u32> {
        let now = self.world.tick;
        let players = &self.world.players;
        // Per slot, a candidate's (guarded, held).
        let mut tier = [None::<(bool, bool)>; MAX_PLAYERS];
        for (i, p) in players.iter().enumerate() {
            if !p.active || !p.sleeping || self.spoken_for(p.id) {
                continue;
            }
            let key = self.sleepers.key_of(p.id);
            // A corpse keeps its frozen hostility forever and has nothing
            // a log-off could save: nobody's to guard.
            let keyed = key.is_some() && !p.dead;
            // Hostility is bounded: it runs down outside the zone, and the
            // zone's sentries kill a hostile sleeper (`World::safe_zone`).
            let hostile = keyed && p.hostile > 0;
            let guarded = hostile
                || keyed
                    && (p.wounded
                        || self.settled(key.as_ref())
                        || self
                            .world
                            .save_of(p.id)
                            .is_some_and(|s| crate::store::holds(&s)));
            let held = hostile || guarded && now.saturating_sub(p.slept_at) < EVICT_MIN_SLEEP_TICKS;
            tier[i] = Some((guarded, held));
        }
        let held = |j: usize| tier[j].is_some_and(|(_, h)| h);
        let mut pick: Option<(bool, u64, usize)> = None;
        for (i, t) in tier.iter().enumerate() {
            let Some((guarded, _)) = *t else {
                continue;
            };
            let at = (players[i].slept_at, i);
            if held(i)
                && (0..MAX_PLAYERS)
                    .filter(|&j| held(j) && (players[j].slept_at, j) > at)
                    .count()
                    < EVICT_MAX_HELD
            {
                continue;
            }
            let rank = (guarded, players[i].slept_at, i);
            if pick.is_none_or(|b| rank < b) {
                pick = Some(rank);
            }
        }
        pick.map(|(_, _, i)| players[i].id)
    }

    /// Players with a live connection right now — the number the status
    /// endpoint publishes as `players` (`stats.rs` mirrors it each tick).
    ///
    /// Counted off `clients[].connected` rather than derived from the
    /// `joins`/`leaves` counters, because those can legitimately disagree
    /// with occupancy: a refused `connect_as` parks the link and rides the
    /// LEAVING sweep out, which bumps `leaves` with no matching `join`, so
    /// the difference drifts one short per refusal. An O(MAX_PLAYERS) scan
    /// of a 100-element array, priced and justified where `sleepers` is
    /// (`net.rs`): a second copy of the count could drift from the array
    /// it describes.
    pub fn connected(&self) -> usize {
        // Players only: a spectator seat is not a player and must not read
        // as one on the status endpoint (`MAX_PLAYERS` bounds the scan).
        self.clients[..MAX_PLAYERS]
            .iter()
            .filter(|c| c.connected)
            .count()
    }

    /// Of [`Self::connected`], the players that joined as a declared agent
    /// (`HELLO_AGENT`, [`Self::note_agent`]) — the `agents` gauge
    /// (`stats.rs`). The same O(MAX_PLAYERS) scan, for the same reason.
    pub fn agents_connected(&self) -> usize {
        (0..MAX_PLAYERS)
            .filter(|&s| self.clients[s].connected && self.standings_agent[s])
            .count()
    }

    /// Occupied spectator seats — the `spectators` gauge (`stats.rs`).
    pub fn spectators(&self) -> usize {
        self.watching.iter().filter(|w| w.is_some()).count()
    }

    /// Seat a spectator on connection slot `slot` (past `MAX_PLAYERS`),
    /// watching the player `target_id` on connection slot `target`.
    ///
    /// **No command, and that is the design**: a watcher has no body, so the
    /// world never hears of it — nothing enters the WAL, `state_hash` is
    /// untouched, and a replay without the watcher is the same run (wall 5).
    /// What it gets is a connection's netcode state bound to the target's
    /// body: `id` is the target's, so interest, the drips and the snapshot's
    /// own record all resolve to the body being watched.
    ///
    /// False ⇒ refused: not a seat slot, or the target is no longer that id on
    /// that slot (it left between the accept loop's check and this tick). The
    /// caller parks the link and lets the LEAVING sweep take it.
    #[must_use]
    pub fn connect_spectator(&mut self, slot: usize, target_id: u32, target: usize) -> bool {
        if !(MAX_PLAYERS..MAX_CONNS).contains(&slot)
            || target >= MAX_PLAYERS
            || !self.clients[target].connected
            || self.clients[target].id != target_id
        {
            return false;
        }
        self.clients[slot].reset(target_id);
        self.watching[slot - MAX_PLAYERS] = Some(Seat {
            target,
            catchup: true,
        });
        true
    }

    /// Is spectator seat `i` still watching the player it was seated for?
    /// A target's connection slot is reused after it leaves, and the new
    /// tenant has a different id — so the id check is what stops a seat
    /// being fed a stranger's view (a privacy defect, not a cosmetic one).
    fn seat_live(&self, i: usize) -> bool {
        match self.watching[i] {
            Some(seat) => {
                let t = &self.clients[seat.target];
                let me = &self.clients[MAX_PLAYERS + i];
                me.connected && t.connected && t.id == me.id
            }
            None => false,
        }
    }

    /// Install a client: onto the body they left behind if it is still
    /// standing, restoring `save` if it is not and the store had one, and
    /// as a fresh character otherwise.
    ///
    /// **Three doors, and their order is the design.** The world outranks
    /// the store, always. A sleeper is what actually happened to that
    /// player since they left — including being killed in it — while the
    /// record is what was true when they last stopped playing. Asking the
    /// store first would hand a raided player their inventory back and
    /// quietly delete the consequence somebody else worked for
    /// (`reference/SAVES.md` §9.2: the record's job is how you return when
    /// the world has **not** got you).
    ///
    /// Whichever door opens, the world is changed by a command and only by
    /// a command — `Wake`, `JoinAs` or `Join` — so a replay of the stream
    /// reproduces the session that wrote it (wall 5, and `world.rs`'s
    /// `JoinAs` says it at more length). The takeover check is a pure read
    /// on the sim thread, which is the same posture `disconnect` already
    /// takes with `World::save_of`.
    ///
    /// **The second return value is two-phase eviction's phase one.** A
    /// seat with no free slot needs one made, and the world no longer
    /// evicts on its own authority — its record of the victim would be
    /// frozen at their leave, so a sleeper raided and then evicted came
    /// back from the stale record (`reference/SAVES.md` §9.2's one
    /// remaining hole). Instead this picks the victim ([`Self::evict_victim`]),
    /// takes a **current** save off the live body, queues `Command::Evict`
    /// *ahead of* the join, and hands the record back — `Some` ⇒ the caller
    /// must file it on the sweep's own write path, keyed, before the tick
    /// that applies the `Evict`. `None` rides most admissions: no slot
    /// pressure, a takeover (which reuses its own sleeper's slot), or a
    /// keyless victim with no record to file. The record returns rather
    /// than being pushed here because `ShardCore` holds no rings — the
    /// same seam `disconnect` and `autosave` already cross by returning.
    ///
    /// **`save` is what the accept loop read, and it can be stale.** It
    /// fetched the store before this join's `Connect` reached the sim, so a
    /// victim reconnecting in its own eviction's window (or after the save
    /// ring dropped the eviction record) brings the copy its leave filed,
    /// raid not included. The record this function kept at the pick
    /// ([`EvictMemo`]) outranks it whenever the world has no body for the
    /// key (NOW §0y 2).
    ///
    /// `None` ⇒ refused, and nothing was spent: the command queue is full,
    /// or the join needs a slot and no sleeper may give one up
    /// ([`Self::evict_victim`]). The accept loop closes it `REFUSE_FULL`.
    #[must_use]
    pub fn connect_as(
        &mut self,
        slot: usize,
        id: u32,
        key: Option<PlayerKey>,
        save: Option<PlayerSave>,
    ) -> Option<(Admitted, Option<(PlayerKey, PlayerSave)>)> {
        // One wallet, one body. The accept loop refuses a second session
        // for a seated key (`REFUSE_IN_USE`) before it claims a slot, so
        // this never fires through the net path; it is here because the
        // failure it stops — a second body seated from the record while the
        // first still plays — is a duplication, not a glitch.
        if let Some(k) = key {
            if (0..MAX_PLAYERS)
                .any(|s| s != slot && self.clients[s].connected && self.keys[s] == Some(k))
            {
                return None;
            }
        }
        // A hint from the index, verified against the world before it is
        // trusted — and against this window's own queue, because a sleeper
        // a queued `Evict` has already condemned is one this join must not
        // count on waking.
        let sleeper = key
            .and_then(|k| self.sleepers.find(&k))
            .filter(|&s| self.world.is_sleeper(s))
            .filter(|&s| !self.spoken_for(s));
        // No body, so a record: this shard's own eviction record first, the
        // store's (as the accept loop read it) only if it has none. Peeked,
        // not taken — it is spent below only once the join is queued. And
        // the id an evicted body wore ([`EvictIds`]), which still owns its
        // bags, locks and cupboards: they follow the wallet to the new body
        // (`Command::Rekey`, after the join).
        let gone = key.filter(|_| sleeper.is_none());
        let save = gone.and_then(|k| self.evicted.find(&k)).or(save);
        let former = gone
            .and_then(|k| self.evict_ids.find(&k))
            .filter(|&was| was != id);
        let (cmd, how) = match (sleeper, save) {
            (Some(sleeper), _) => (Command::Wake { id, sleeper }, Admitted::TookOver),
            (None, Some(save)) => (Command::JoinAs { id, save }, Admitted::Restored),
            (None, None) => (Command::Join { id }, Admitted::Fresh),
        };
        // Two-phase eviction, phase one. Order is the design: save, then
        // `Evict`, then the join — all inside one window, so the tick
        // applies them back to back and the join lands on the freed slot.
        let evicted = if !matches!(how, Admitted::TookOver) && self.slots_short() {
            // No victim: every slot holds an awake body, a sleeper this
            // window already spoke for, or one of the newest few guarded
            // bodies still held (`evict_victim`). Refused, before
            // anything is spent: a join queued anyway would be refused
            // silently by the world, after this had used up the joiner's
            // eviction record and id row on a seat that never came. The
            // caller closes the link with `REFUSE_FULL`.
            let victim = self.evict_victim()?;
            // Room for every command or none: an `Evict` whose join was
            // then refused by a full queue would delete a body and seat
            // nobody in its place.
            let n = 2 + usize::from(former.is_some());
            if self.queued_len + n > MAX_COMMANDS_PER_TICK - MAX_PLAYERS {
                return None;
            }
            // The record comes off the live body NOW — the current state,
            // raid included, not the one frozen at the victim's leave. A
            // keyless victim is a guest: no record to file, and never was
            // one. `zip` rather than `and_then(|k| …map(|s| (k, s)))`: same
            // pair, and `save_of` is a pure `&self` lookup (`world.rs`) so
            // evaluating it eagerly costs a slot lookup on the guest path
            // and changes nothing else.
            let record = self.sleepers.key_of(victim).zip(self.world.save_of(victim));
            if let Some((k, s)) = record.as_ref() {
                // The arrow points at a body the command below is about to
                // remove. The record is kept for the victim's return, which
                // may beat the store to it, and the id their things are
                // filed under.
                let settled = self.settled(Some(k));
                self.sleepers.forget(k);
                self.evicted.put(k, *s);
                self.evict_ids.put(k, victim, settled);
            }
            let roomed = self.queue(Command::Evict { id: victim });
            debug_assert!(roomed, "room for two was checked above");
            record
        } else {
            None
        };
        // The join and the move of what the evicted body owned go together
        // or not at all: a join without it would seat the wallet with
        // nothing it built.
        let n = 1 + usize::from(former.is_some());
        if self.queued_len + n > MAX_COMMANDS_PER_TICK - MAX_PLAYERS || !self.queue(cmd) {
            return None;
        }
        if let Some(was) = former {
            let roomed = self.queue(Command::Rekey { from: was, to: id });
            debug_assert!(roomed, "room for both was checked above");
        }
        // A woken body takes this connection's id (`World::take_over`), and
        // what it owns goes with it there; its team seat goes with it here.
        if let Some(sleeper) = sleeper {
            self.teams.rekey(sleeper, id);
        }
        if let Some(k) = key.as_ref() {
            // The arrow is spent. Leaving it would point at a body that is
            // now awake and owned by this connection, and the next join by
            // anyone would find `is_sleeper` false and fall through — right
            // answer, wrong reason, and one that stops being right the
            // moment ids are reused.
            self.sleepers.forget(k);
            // Whichever door opened, the world has a body for this key now,
            // and every record the store gets for it from here on is newer
            // than an eviction's. The id row is spent with it: the `Rekey`
            // above moved what the old id owned.
            self.evicted.forget(k);
            self.evict_ids.forget(k);
        }
        self.keys[slot] = key;
        self.langs[slot] = 0;
        self.clients[slot].reset(id);
        let wallet = self.key_str(slot);
        self.achievements.join(slot, wallet.as_deref());
        // The sweep must not read this connection's arrival as "nothing has
        // changed" against the previous tenant of the slot.
        self.last_saved[slot] = PlayerSave::EMPTY;
        Some((how, evicted))
    }

    /// An Elo Pros account that has linked a wallet joins as the wallet, on a
    /// pass that still names the account (v151, `net.rs`). Unless the wallet
    /// already has a character here, the account's is the wallet's now: its
    /// sleeping body (and with it the bags, locks and cupboards filed under
    /// the body's id), its eviction record and id row, and this wipe's
    /// standings row, so the join that follows finds them under the wallet.
    /// Returns whether the wallet takes the account's character: `false` for
    /// a wallet already known here (two characters are never merged) or
    /// either key still seated.
    pub fn adopt_account(&mut self, from: &PlayerKey, to: &PlayerKey) -> bool {
        let seated = |k: &PlayerKey| {
            (0..MAX_PLAYERS).any(|s| self.clients[s].connected && self.keys[s] == Some(*k))
        };
        let known = self
            .sleepers
            .find(to)
            .is_some_and(|s| self.world.is_sleeper(s))
            || self.evicted.find(to).is_some()
            || self.evict_ids.find(to).is_some();
        if from == to || seated(from) || seated(to) || known {
            return false;
        }
        // A stale arrow for the wallet would shadow the account's below.
        self.sleepers.forget(to);
        self.sleepers.rekey(from, to);
        self.evicted.rekey(from, to);
        self.evict_ids.rekey(from, to);
        if let (Ok(f), Ok(t)) = (
            core::str::from_utf8(from.as_bytes()),
            core::str::from_utf8(to.as_bytes()),
        ) {
            self.standings.rekey(f, t);
        }
        true
    }

    /// Encode the whole world into `out`, returning its length.
    ///
    /// A pure read on the sim thread, and that is the design: the reference
    /// game's save is a stop-the-world walk *on its main thread* and thirteen
    /// years have not fixed the freeze (`reference/SAVES.md` §4). Ours splits
    /// the two halves — the walk is a linear pass writing integers into a
    /// buffer that is already allocated, and the file I/O is somebody else's
    /// thread entirely. Neither half blocks, neither allocates, and the cost
    /// here is bounded by `WORLD_SAVE_MAX_BYTES` no matter what the world
    /// grew to.
    pub fn encode_world(&self, out: &mut [u8]) -> Option<usize> {
        self.world.save_world(out).ok()
    }

    /// Who every body in the world belongs to, into a caller-owned buffer;
    /// returns how many were written.
    ///
    /// **The half of a world save the sim may not hold.** A body carries the
    /// id it had, and an id is minted per connection — so a saved sleeper is
    /// unclaimable unless something writes down whose it is, and the thing
    /// that knows is the opaque `PlayerKey` that `persist.rs` and
    /// `worldsave.rs` both insist never enters `sim-core`.
    ///
    /// Two sources, because a save catches players in both states: the
    /// sleeper index holds everyone who left, and `keys` holds everyone still
    /// connected — who will be sleepers by the time this file is read, since
    /// a restart ends every connection.
    ///
    /// A caller buffer rather than a `Vec` for wall 2: this runs on the sim
    /// thread, and a save that allocated would allocate on whatever tick the
    /// cadence happened to land on.
    pub fn identities(&self, out: &mut [(PlayerKey, u32)]) -> usize {
        let mut n = 0;
        let mut put = |k: PlayerKey, id: u32, out: &mut [(PlayerKey, u32)]| {
            if n < out.len() && !out[..n].iter().any(|(_, have)| *have == id) {
                out[n] = (k, id);
                n += 1;
            }
        };
        for slot in 0..MAX_PLAYERS {
            if self.clients[slot].connected {
                if let Some(k) = self.keys[slot] {
                    put(k, self.clients[slot].id, out);
                }
            }
        }
        for e in self.sleepers.entries.iter().flatten() {
            if self.world.is_sleeper(e.1) {
                put(e.0, e.1, out);
            }
        }
        n
    }

    /// Seed the sleeper index from a loaded world file — **boot only**.
    ///
    /// Every body in a loaded world is asleep (`worldsave.rs`), so this is
    /// what makes them claimable: a returning player's key resolves to the
    /// body id the file recorded, `connect_as` verifies it against the world,
    /// and the takeover is the same `Command::Wake` a mid-run reconnect uses.
    /// Without it the bodies stand there unclaimable and every player is
    /// handed a store record instead — which is the world persisting and the
    /// persistence buying nothing.
    /// The teams kept across a restart (`team::Teams::load`), for the
    /// players this world restored. Boot only, after
    /// [`ShardCore::adopt_identities`].
    pub fn load_teams(&mut self) -> std::io::Result<usize> {
        let mut ids = vec![(PlayerKey::PLACEHOLDER, 0); MAX_PLAYERS];
        let n = self.identities(&mut ids);
        self.teams.load(&ids[..n])
    }

    /// The ids evicted bodies wore ([`EvictIds`]), back from their file for
    /// the world this boot loaded. Boot only, after the load.
    ///
    /// A row is kept only while its id is safe to hand on: no body in the
    /// world wears it, and it is not past the generation the slot table will
    /// start that slot from (`worldfile::id_floors`, the same walk the boot
    /// made). An id past it owns nothing in this world, else the floor would
    /// cover it, and the slot table may mint it again — a `Rekey` from it
    /// would then hand its new wearer's things to somebody else.
    pub fn load_evict_ids(&mut self) -> std::io::Result<usize> {
        let floors = crate::worldfile::id_floors(&mut self.world);
        let world = &self.world;
        self.evict_ids.load(|id| {
            id & sim_core::limits::MOB_ID_TAG == 0
                // One floor for every slot (`id_floors`), so the slot is not
                // asked: an id from the old eight-bit layout decodes to a
                // slot past `MAX_PLAYERS` and must not be dropped for it.
                && protocol::player_id_gen(id) <= floors[0]
                && !world.players.iter().any(|p| p.active && p.id == id)
        })
    }

    pub fn adopt_identities(&mut self, idents: &[(PlayerKey, u32)]) {
        for (key, id) in idents {
            if self.world.is_sleeper(*id) {
                let world = &self.world;
                self.sleepers.put(key, *id, |s| world.is_sleeper(s));
            }
        }
    }

    /// Tear a client down, and **hand back what this shard should remember
    /// about them**, with the id it belongs to. `None` ⇒ nothing to remember:
    /// an already-disconnected slot, or a player the world has no body for.
    ///
    /// The id rides along rather than being read back off the slot by the
    /// caller, because by the time the caller acts the slot may have been
    /// freed and re-claimed — and a record filed under the wrong player's key
    /// hands somebody else's inventory away. One return value, no window.
    ///
    /// The read happens here, before the `Leave` is queued, because it is a
    /// read: `World::save_of` cannot mutate, so the departing player's record
    /// is taken off the live body and the command that removes it is
    /// unchanged. Where the record then goes — a ring, an index, a file — is
    /// `net.rs`'s business and none of it touches the sim thread's laws.
    pub fn disconnect(&mut self, slot: usize) -> Option<(u32, PlayerSave)> {
        // A spectator seat leaves nothing behind: no body, no sleeper, no
        // record, no command. Branched first because every array below this
        // line is player-sized.
        if slot >= MAX_PLAYERS {
            if slot < MAX_CONNS {
                self.clients[slot].connected = false;
                self.watching[slot - MAX_PLAYERS] = None;
            }
            return None;
        }
        let id = self.clients[slot].id;
        if !self.clients[slot].connected {
            return None;
        }
        let save = self.world.save_of(id);
        let at = self.play_at(id);
        self.play
            .leave(self.world.tick, slot, id, self.keys[slot], at);
        // Queue overflow here would strand the world entity; the
        // reserve (MAX_PLAYERS of headroom) makes that impossible for
        // real leave rates.
        let _ = self.queue(Command::Leave { id });
        // The body is about to become a sleeper, so remember whose it is.
        // Filed here rather than when the command lands because this is the
        // only place both halves are in hand at once, and filing an arrow
        // to a body that the queue then refused is harmless — the takeover
        // check finds no sleeper and the join falls through to the record.
        if let Some(k) = self.keys[slot] {
            let world = &self.world;
            self.sleepers.put(&k, id, |s| world.is_sleeper(s));
            // This leave's record supersedes any eviction record for the
            // key — reachable only when one key held two connections.
            self.evicted.forget(&k);
        }
        self.keys[slot] = None;
        self.clients[slot].connected = false;
        // Marks are kept only while their owner plays.
        self.clients[slot].pins = protocol::PinSet::NONE;
        self.clients[slot].pending_pins = None;
        self.last_saved[slot] = PlayerSave::EMPTY;
        self.achievements.leave(slot);
        save.map(|s| (id, s))
    }

    /// One step of the autosave sweep: the next connected player whose state
    /// has moved since it was last taken, or `None`.
    ///
    /// Called once per tick by the sim loop. Bounded to one slot per call —
    /// so the cost is a fixed comparison whatever the population — and
    /// skipping an unchanged player is what keeps an idle full shard from
    /// writing 30 identical records a second.
    ///
    /// A leave is the exact save and this is the approximate one: it can be
    /// up to `MAX_PLAYERS` ticks stale, and a player killed by a shard crash
    /// loses that much. The alternative — saving every player every tick —
    /// would be unbounded work in the tick for a guarantee no genre in this
    /// tradition offers.
    pub fn autosave(&mut self) -> Option<(u32, PlayerSave)> {
        let slot = self.autosave_at;
        self.autosave_at = (slot + 1) % MAX_PLAYERS;
        if !self.clients[slot].connected {
            return None;
        }
        let id = self.clients[slot].id;
        let save = self.world.save_of(id)?;
        if save == self.last_saved[slot] {
            return None;
        }
        self.last_saved[slot] = save;
        Some((id, save))
    }

    /// The sim loop has run `lead` ticks of a catch-up sprint back to back
    /// (`net.rs`'s pacing, after a stall; an overloaded loop runs none). The
    /// world tick has raced ahead of every client's acks with no change in
    /// any round trip, so for the second after, while acks made before the
    /// sprint are still arriving, each connection's age bound and favour cap
    /// allow `lead + 1` more ticks. Without it every honest client was
    /// clamped through each catch-up and counted as a disagreement.
    ///
    /// Only a value at least the one held raises or re-arms it, so the
    /// slack lapses a second after the largest sprint: a run of small ones
    /// cannot hold a large one open.
    pub fn note_pace_backlog(&mut self, lead: u16) {
        if lead == 0 {
            return;
        }
        let want = lead.saturating_add(1);
        if want >= self.pace_slack_now() {
            self.pace_slack = (want, self.world.tick + u64::from(sim_core::limits::TICK_HZ));
        }
    }

    /// The catch-up slack in force at this tick (`note_pace_backlog`).
    fn pace_slack_now(&self) -> u16 {
        let (slack, until) = self.pace_slack;
        if self.world.tick <= until {
            slack
        } else {
            0
        }
    }

    /// One decoded input datagram from this client: acks first (they ride
    /// every datagram), then the frame tail into the seq buffer, each frame
    /// stamped with the ack this datagram carried.
    ///
    /// **The stamp is `None` until the client has acked a snapshot this
    /// shard actually sent**, and `newest_acked` is the test rather than
    /// `snapshot_ack != 0`. `on_acks` runs first and only credits ticks out
    /// of the server's own sent ring, so it is a server-verified fact that
    /// this connection has ever seen a world — where the ack field is a
    /// client claim, and before the first snapshot lands
    /// `ClientView::ack_fields` returns a flat `(0, 0)` that would measure
    /// the shard's entire uptime as one player's lag. Ordering matters and
    /// is the point of the two lines being adjacent: acking first means the
    /// very first datagram carrying a real ack is measured, not the second.
    ///
    /// **And the stamp is now the fresher of two readings, not the claim**
    /// (lagcomp slice 5). Once a favour is minted from this number, the
    /// number is worth lying about: a client that acks *backwards* looks
    /// staler than it is and buys rewind depth it has not earned, which is
    /// peeker's advantage on demand. `newest_acked` is the server's own
    /// record of the newest snapshot it has seen this client ack, so the
    /// two are independent and the smaller staleness wins
    /// (`findings/lagcomp-design-20260818.md` §6.2's stated rule).
    ///
    /// ⚠ **§6.2's mechanism was a wall clock and this is not it.** That
    /// bullet asks for an `Instant`-derived RTT estimate on the I/O thread
    /// compared against the ack-derived staleness. It is not buildable as
    /// written: the only transport RTT this shard reads is quinn's, folded
    /// into a shard-wide `net_rtt_us_max` high-water mark at ~1 Hz
    /// (`net.rs`), and there is no per-client channel from the I/O tasks to
    /// this thread at all — `Link`'s four rings carry datagrams, not
    /// derived numbers. Building one would be a per-slot table invented for
    /// a counter, which is the thing `stats.rs`'s aim-staleness block
    /// explicitly decided against. The check here is strictly cheaper and
    /// strictly better: no clock (so it is a gate under `CLAUDE.md`'s
    /// rule), no new transport, and it compares the claim against
    /// *evidence* rather than against a second estimate.
    ///
    /// **It was not enough on its own**: that evidence is the client's own
    /// acks, so a client that acks late from the start agrees with itself
    /// and bought the whole rewind on any link. The table did get built —
    /// for a bound, not a counter (`ShardStats::slot_rtt_us`) — and quinn's
    /// round trip now caps the claim too (`rtt_bounded_view`). Acking late
    /// cannot move that round trip; a patched QUIC stack delaying its own
    /// ACK frames can (`stats::SlotRtt`), and buys the rewind an honest
    /// client on that trip is owed, under `REWIND_MAX_TICKS`.
    pub fn push_input(&mut self, slot: usize, dg: &InputDatagram) {
        // Read before the client is borrowed: `world` and `clients` are two
        // fields of one `self`, the `tick` loop's problem one method over.
        let now = self.world.tick as u16;
        let tick = self.world.tick; // the playout bound's decay clock, full width
        let pace = self.pace_slack_now();
        let c = &mut self.clients[slot];
        if !c.connected {
            return;
        }
        c.on_acks(dg.snapshot_ack, dg.ack_bits);
        // Copied out before the block below, which needs `c` mutably to
        // count a disagreement.
        let newest = c.newest_acked;
        let view = newest.map(|b| {
            // **The cross-check, and it needed no clock**
            // (`findings/lagcomp-design-20260818.md` §6.2, built differently
            // — see this method's doc).
            //
            // Two independent readings of one quantity, both already here:
            // `dg.snapshot_ack` is what the client *claims* its newest
            // applied world is, and `newest_acked` is the newest snapshot
            // the server has *watched it ack* out of the server's own sent
            // ring. Compare them as ages against `now` rather than as
            // magnitudes, because `snapshot_ack` is 16 bits of a `u64` tick
            // and a shard crosses that boundary every 36 minutes.
            let claim = now.wrapping_sub(dg.snapshot_ack);
            let evidence = now.wrapping_sub(b as u16);
            if evidence >= claim {
                return dg.snapshot_ack;
            }
            // §6.2's rule verbatim — **use the smaller of the two
            // estimates.** A client acking backwards is asking to be
            // treated as staler than the server has seen it be, and
            // staleness is what buys rewind depth.
            if claim - evidence > FAVOUR_DISAGREE_BAND_TICKS {
                c.note_ack_regression();
            }
            b as u16
        });
        // And no staler than the transport's round trip explains: the
        // history above is the client's own acks, so acking late fooled it.
        let view = view.map(|v| c.rtt_bounded_view(now, v, tick, pace));
        // The playout report is a level, not an edge: latest datagram
        // wins, exactly as the nudge and the gauges are levels in every
        // header going the other way. Clamped to the rails and capped at
        // the measured bound at the favour mint (`priced_playout`), not
        // here — the mint is the one place the claim buys anything.
        c.reported_playout = dg.playout_ticks;
        // A spectator's datagram is its acks and nothing else. The net side
        // already refuses one carrying frames (`spectate_input_refused`);
        // this is the second wall, so a frame that got past it still reaches
        // no command — and the tick's input loop stops at `MAX_PLAYERS`
        // besides, which is the third.
        if slot >= MAX_PLAYERS {
            return;
        }
        // Frames this datagram delivered for the first time: a client whose
        // render frame spans several ticks sends them together, and that
        // burst is jitter its own estimator reads (`note_ack_age`).
        let mut fresh = 0;
        for f in dg.frames() {
            if c.push_frame(*f, view) {
                fresh += 1;
            }
        }
        // The playout bound, read off the same `view` the frames were just
        // stamped with, so the bound and the favour are two readings of one
        // number. After the spectator return: a seat never mints.
        c.note_ack_age(tick, view.map(|v| now.wrapping_sub(v)), fresh);
    }

    /// Whether this client can accept another C→S action this tick — the
    /// net thread pops its action ring only through an open hand, so a
    /// deferred action stays ringed (and, past the ring, in the stream).
    pub fn wants_action(&self, slot: usize) -> bool {
        // A spectator never acts; its hand is never open.
        slot < MAX_PLAYERS
            && self.clients[slot].connected
            && self.clients[slot].pending_action.is_none()
    }

    /// Hand one decoded action to this client's pending slot. Callers
    /// check `wants_action` first; a push into a full hand is dropped
    /// (defensive — the contract keeps it unreachable).
    pub fn push_action(&mut self, slot: usize, act: ActionMsg) {
        if slot >= MAX_PLAYERS {
            return;
        }
        let c = &mut self.clients[slot];
        if c.connected && c.pending_action.is_none() {
            c.wait_for_hand(reads_hand(&act));
            c.pending_action = Some(act);
        }
    }

    /// Hand one decoded chat line to this client's pending slot. The line
    /// is said next tick or not at all — a second line arriving in the
    /// same tick replaces the first, which cannot happen through the net
    /// path (it pops one per tick) and is the right answer if it ever
    /// does: chat is not owed delivery the way an action is.
    pub fn push_chat(&mut self, slot: usize, chat: ChatMsg) {
        if slot >= MAX_PLAYERS {
            return;
        }
        let c = &mut self.clients[slot];
        if c.connected {
            c.pending_chat = Some(chat);
            if let Some(t) = self.play.tally(slot) {
                t.chat += 1;
            }
        }
    }

    /// One fixed tick: queued joins/leaves + one consumed input per client
    /// → `World::tick`, then interest/priority accrual, then the event
    /// lane (sim events routed + per-client sync/catalog/inventory drips),
    /// then — on the 15 Hz cadence — one encoded snapshot per connected
    /// client. All bytes go to `send(lane, slot, bytes)`; its bool is the
    /// ring's verdict and only the event lane acts on it.
    /// [`Self::tick`] with no side channels — no log, nowhere to send a
    /// kick, and `/save` answered by nobody.
    ///
    /// **Not a second tick and not a stub**: it builds the same [`Ops`]
    /// the shard builds, with every channel in its absent state, and every
    /// absent state is one a real shard can be in (an unconfigured log, an
    /// accept loop that has stopped reading). So a verb exercised here
    /// takes exactly the path it takes in production when the outside
    /// world is not listening. It costs no allocation, which is why the
    /// suites that drive thousands of ticks use it.
    pub fn tick_bare(&mut self, stats: &ShardStats, send: impl FnMut(Lane, usize, &[u8]) -> bool) {
        self.tick_bare_marked(stats, send, |_| {});
    }

    /// [`Self::tick_bare`] with [`Self::tick_marked`]'s phase marks — the
    /// profiler's (`bin/profile.rs`) way to time the phases apart.
    pub fn tick_bare_marked(
        &mut self,
        stats: &ShardStats,
        send: impl FnMut(Lane, usize, &[u8]) -> bool,
        mark: impl FnMut(Phase),
    ) {
        let mut log = crate::anomaly::Sink::off();
        let mut save_now = false;
        let mut ops = Ops {
            log: &mut log,
            admin_tx: None,
            admin_answers: None,
            save_now: &mut save_now,
        };
        self.tick_marked(stats, &mut ops, send, mark);
    }

    pub fn tick(
        &mut self,
        stats: &ShardStats,
        ops: &mut Ops<'_>,
        send: impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        self.tick_marked(stats, ops, send, |_| {});
    }

    /// [`Self::tick`], calling `mark` as each [`Phase`] starts: the shard
    /// stamps a clock there for its per-phase histograms (`stats.rs`), the
    /// profiler for its split. Whatever ran before the first mark is the
    /// command build ([`Phase::Prep`]'s time); the last phase ends when this
    /// returns.
    pub fn tick_marked(
        &mut self,
        stats: &ShardStats,
        ops: &mut Ops<'_>,
        mut send: impl FnMut(Lane, usize, &[u8]) -> bool,
        mut mark: impl FnMut(Phase),
    ) {
        // Owned skin sets the platform answered since the last tick, queued
        // behind whatever else this window holds — so a join queued in the
        // same window lands first and the set finds its body.
        for slot in 0..MAX_PLAYERS {
            if let Some(owned) = self.clients[slot].skins_pending {
                let id = self.clients[slot].id;
                if self.queue(Command::SkinsOwned { id, owned }) {
                    self.clients[slot].skins_pending = None;
                }
            }
        }
        let mut n = self.queued_len;
        self.cmd_buf[..n].copy_from_slice(&self.queued[..n]);
        self.queued_len = 0;
        // The tick this loop's frames are about to be executed at — `T` in
        // the aim-staleness measurement (`stats::record_aim_stale`), read
        // before the loop because `World::tick` and `clients` are two
        // fields of the same `self` and the loop borrows one of them. Low
        // 16 bits, because `snapshot_ack` is: the subtraction is wrapping
        // and belongs to that method, not here.
        let now = self.world.tick as u16;
        let pace = self.pace_slack_now();
        for slot in 0..MAX_PLAYERS {
            let c = &mut self.clients[slot];
            if !c.connected {
                continue;
            }
            // The round trip the next datagrams' acks are held to.
            c.transport_rtt_us = stats.slot_rtt_us.load(slot);
            if let Some(consumed) = c.consume_input() {
                let (frame, view) = (consumed.frame, consumed.view);
                // Measured on the frame whose buttons ACT (the newer of
                // two, when the throttle consumed two), and measured before
                // the command-buffer check on purpose: dropping the sample
                // exactly on the ticks that ran out of command room would
                // bias the distribution toward the quiet ticks, which is
                // the reverse of what a lag measurement is for.
                stats.record_aim_stale(now, view);
                // Every disagreement this client's datagrams accumulated
                // since the last tick, drained here because this is the one
                // reader (`ClientNetState::take_ack_regressions`) and
                // because it belongs beside the number it is about.
                ShardStats::add(&stats.favour_disagree, c.take_ack_regressions());
                if n < MAX_COMMANDS_PER_TICK {
                    // **The mint** — lag compensation stops being dead code
                    // on this line (`findings/lagcomp-design-20260818.md`
                    // §7 slice 5). Everything under it shipped first and
                    // sat unreachable behind the `0` that used to be here:
                    // the ring (`sim_core::rewind`), the clamp
                    // (`world.rs`'s `Input` arm), `combat::strike`'s
                    // rewound target scan and `ranged::hitscan`'s.
                    //
                    // **Bound once and used twice**, deliberately: a
                    // counter that called `favour_for` a second time would
                    // be a second derivation agreeing with itself
                    // (`CLAUDE.md`'s naive-rebuild trap, in a counter).
                    //
                    // ⚠ It does **not** follow that the counter proves the
                    // command. Split these two lines and every gate in
                    // `lagcomp_measure.rs` that reads a counter stays
                    // green — measured, not supposed. What holds this line
                    // is the swing gate at the end of that file, which
                    // asserts hp on the far side of `World::tick`.
                    //
                    // Counted inside the command-room check, unlike the
                    // staleness above it: a frame the buffer had no room
                    // for spends no favour, and counting one would report
                    // help nobody received.
                    // The claim, capped at what this connection's own ack
                    // history supports (`priced_playout`). Counted only
                    // where the cap cost something: favour 0 is no
                    // measurable aim, and the ceiling would have bought
                    // the claim no more.
                    //
                    // And no more in all than the round trip explains
                    // (`stats::favour_cap`): the age and the playout are
                    // each bounded above, but a client faking jitter under
                    // the age bound stacked the two. Counted only past the
                    // cap's band: a jittery honest link's tail runs a tick
                    // over, which is cut but accuses nobody
                    // (`stats::FAVOUR_CAP_BAND_TICKS`).
                    let (playout, capped) = c.priced_playout();
                    let mut favour = stats::favour_for(now, view, playout);
                    let cap = c.age_bound(pace).map_or(favour, stats::favour_cap);
                    let cut = (capped && favour < sim_core::limits::REWIND_MAX_TICKS)
                        || favour > cap.saturating_add(stats::FAVOUR_CAP_BAND_TICKS);
                    if cut && favour > 0 {
                        ShardStats::bump(&stats.favour_playout_high);
                    }
                    favour = favour.min(cap);
                    stats.record_favour(favour);
                    // A throttle tick carries BOTH consumed frames — the
                    // older must still move the body (`InputPair`'s doc:
                    // the client's ring stepped every seq exactly once).
                    self.cmd_buf[n] = match consumed.prev {
                        Some(prev) => Command::InputPair {
                            id: c.id,
                            prev,
                            frame,
                            favour,
                        },
                        None => Command::Input {
                            id: c.id,
                            frame,
                            favour,
                        },
                    };
                    n += 1;
                }
            } else if let Some(ghost) = c.ghost_frame() {
                // The starved tick's stand-in (netcode v2, DECISIONS.md
                // 2026-08-31): feed the sim the last real frame DECAYED
                // (2/3 → 1/3 → 0 on movement) instead of letting it re-run
                // the stale one verbatim at full strength — the overshoot
                // a player felt as a snap on every stop, because the
                // release frame was late and the reconcile dragged them
                // back from a place they never went. As a command, so the
                // WAL carries it and a replay reproduces the ghost bit for
                // bit; favour 0 — no aim was measured, nothing swings (the
                // decay cleared every acting button). One command per
                // player at most, so the input reserve arithmetic above
                // this loop still holds.
                if n < MAX_COMMANDS_PER_TICK {
                    self.cmd_buf[n] = Command::Input {
                        id: c.id,
                        frame: ghost,
                        favour: 0,
                    };
                    n += 1;
                }
            }
        }
        // Pending actions ride after inputs, at most one per client per
        // tick. A full command buffer defers the action to the next tick
        // (limits.rs policy) — it stays in the client's hand.
        //
        // **And no faster than a person** (`pace.rs`): each kind of action
        // keeps its own gap on the sim's tick, and an early one waits in the
        // hand — defer, never drop — so a script hammering a key gets a
        // person's pace and a request still gets its answer.
        //
        // **And not ahead of the hand it reads** (NOW §0rc 2): a throw, a
        // reload or a drink waits for the frames that were already buffered
        // when it reached the hand, so the hotbar slot the client was on
        // when it pressed is the one in force (`ClientNetState::hand_ready`).
        // Asked before the pace, so a wait does not start the kind's clock.
        let now = self.world.tick;
        // What each extractor may still take out (`standings::allowance`),
        // asked only for the slots holding one: the cap rides the command,
        // because the sim knows no wallets.
        let mut allowance = [0u32; MAX_PLAYERS];
        for (slot, a) in allowance.iter_mut().enumerate() {
            if matches!(
                self.clients[slot].pending_action,
                Some(ActionMsg::Arc {
                    op: sim_core::works::OP_EXTRACT,
                    ..
                })
            ) {
                *a = self.extract_allowance(slot);
            }
        }
        for slot in 0..MAX_PLAYERS {
            let c = &mut self.clients[slot];
            if !c.connected || n == MAX_COMMANDS_PER_TICK {
                continue;
            }
            if let Some(act) = c.pending_action.take() {
                if !c.hand_ready() || !c.pace.go(&act, now) {
                    c.pending_action = Some(act);
                    continue;
                }
                self.cmd_buf[n] = match act {
                    // The action that is **usually** not a command, and the
                    // split is the whole of what world containers v0 added
                    // here. For a bag and a box it changes what this
                    // connection is *shown*, not what the world *is*: the
                    // contents already exist, so no `Command` carries it,
                    // the sim never hears it, the WAL never records it, and
                    // `World::state_hash` is identical either way. The
                    // `continue` is the whole statement — the arm's type is
                    // `!`, so no command is written and none is counted.
                    //
                    // `CONT_WORLD` is the exception, and it is an exception
                    // about **state**, not about permissions: a crate's
                    // loot does not exist until somebody opens it, so the
                    // open IS the roll. That has to reach the sim, the WAL
                    // and the hash, or a replay would rebuild a shard whose
                    // crates were all still full. The subscription is set
                    // either way — the sim decides whether there is
                    // anything to subscribe *to*, and a handle naming an
                    // empty meadow mints a record for nobody, after which
                    // the next tick's drip finds no container and closes
                    // the panel (`worldcont::open`).
                    //
                    // Both halves still spend the same one-action-per-tick
                    // hand as every other action, so an open cannot be
                    // spammed to jump the queue — which is also the only
                    // rate limit on the roll.
                    ActionMsg::Container { kind, cont } => {
                        // A close keeps `cont_shown`, so the drip answers it
                        // with a close of its own: one ordered after any
                        // open still in flight, which would otherwise latch
                        // a box on the client that nothing feeds.
                        c.open_container(kind, cont);
                        if kind == sim_core::inventory::CONT_WORLD {
                            Command::OpenWorldCont { id: c.id, cont }
                        } else {
                            continue;
                        }
                    }
                    ActionMsg::Assist { target } => Command::Assist { id: c.id, target },
                    ActionMsg::Treat { slot, target } => Command::Treat {
                        id: c.id,
                        slot,
                        target,
                    },
                    ActionMsg::Give {
                        slot,
                        count,
                        target,
                    } => Command::Give {
                        id: c.id,
                        slot,
                        count,
                        target,
                    },
                    ActionMsg::Craft {
                        recipe,
                        count,
                        skin,
                    } => Command::Craft {
                        id: c.id,
                        recipe,
                        count,
                        skin,
                    },
                    ActionMsg::Reskin { slot, skin } => Command::Reskin {
                        id: c.id,
                        slot,
                        skin,
                    },
                    ActionMsg::RepairItem { slot } => Command::RepairItem { id: c.id, slot },
                    // Rust's assign list is the team: a bag goes only to a
                    // teammate, and teams are the shard's (`team.rs`), so the
                    // check is here, before the command is minted. The WAL
                    // records the command, so a replay needs no team. One to
                    // anybody else is dropped, as a stale button press is.
                    ActionMsg::BagGive {
                        cx,
                        cz,
                        level,
                        target,
                    } => {
                        if !self.teams.mates(c.id, target) {
                            continue;
                        }
                        Command::GiveBag {
                            id: c.id,
                            cx,
                            cz,
                            level,
                            target,
                        }
                    }
                    // Answered by the accept loop before it reaches this
                    // ring (`net.rs` `action_reader_task`); one that got
                    // here anyway asks the sim for nothing.
                    ActionMsg::SkinsRefresh => continue,
                    // Team verbs leave the hand like any action and are run
                    // after the tick, on the shard (`team.rs`): they never
                    // reach the sim.
                    ActionMsg::Team { op, target } => {
                        c.pending_team = Some((op, target));
                        continue;
                    }
                    // Map marks for the team (v157), on their own clock
                    // (`pace::Kind::Pins`): relayed after the tick, on the
                    // shard, and never seen by the sim, the WAL or the hash.
                    ActionMsg::Pins(set) => {
                        c.pending_pins = Some(set);
                        continue;
                    }
                    ActionMsg::CraftCancel { index, recipe } => Command::CraftCancel {
                        id: c.id,
                        index,
                        recipe,
                    },
                    ActionMsg::CraftFastTrack { index, recipe } => Command::CraftFastTrack {
                        id: c.id,
                        index,
                        recipe,
                    },
                    ActionMsg::Place {
                        row,
                        cx,
                        cz,
                        level,
                        loc,
                        freehand,
                        plate,
                    } => Command::Place {
                        id: c.id,
                        row,
                        cx,
                        cz,
                        level,
                        loc,
                        freehand,
                        plate,
                    },
                    ActionMsg::PlaceAt {
                        row,
                        bld,
                        level,
                        sock,
                    } => Command::PlaceAt {
                        id: c.id,
                        row,
                        bld,
                        level,
                        sock,
                    },
                    ActionMsg::PlaceFree {
                        row,
                        x_cm,
                        z_cm,
                        yaw,
                        tri,
                        plate,
                    } => Command::PlaceFree {
                        id: c.id,
                        row,
                        x_cm,
                        z_cm,
                        yaw,
                        tri,
                        plate,
                    },
                    ActionMsg::Deploy {
                        row,
                        cx,
                        cz,
                        level,
                        loc,
                        pose,
                    } => Command::PlaceDeploy {
                        id: c.id,
                        row,
                        cx,
                        cz,
                        level,
                        loc,
                        pose,
                    },
                    ActionMsg::Feed { cx, cz, level } => Command::Feed {
                        id: c.id,
                        cx,
                        cz,
                        level,
                    },
                    ActionMsg::TakeStock { cx, cz, level, row } => Command::TakeStock {
                        id: c.id,
                        cx,
                        cz,
                        level,
                        row,
                    },
                    ActionMsg::Use { cx, cz, level, loc } => Command::Use {
                        id: c.id,
                        cx,
                        cz,
                        level,
                        loc,
                    },
                    ActionMsg::Demolish {
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    } => Command::Demolish {
                        id: c.id,
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    },
                    ActionMsg::Rotate { cx, cz, level, loc } => Command::Rotate {
                        id: c.id,
                        cx,
                        cz,
                        level,
                        loc,
                    },
                    ActionMsg::Access {
                        cx,
                        cz,
                        level,
                        loc,
                        op,
                        code,
                    } => Command::Access {
                        id: c.id,
                        cx,
                        cz,
                        level,
                        loc,
                        op,
                        code,
                    },
                    ActionMsg::Upgrade {
                        cx,
                        cz,
                        level,
                        loc,
                        material,
                    } => Command::Upgrade {
                        id: c.id,
                        cx,
                        cz,
                        level,
                        loc,
                        material,
                    },
                    ActionMsg::Repair {
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    } => Command::Repair {
                        id: c.id,
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    },
                    ActionMsg::Throw {
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    } => Command::Throw {
                        id: c.id,
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                    },
                    ActionMsg::Loot => Command::Loot { id: c.id },
                    ActionMsg::Pickup { target } => Command::Pickup { id: c.id, target },
                    ActionMsg::Consume { slot } => Command::Consume { id: c.id, slot },
                    ActionMsg::RespawnAt { cx, cz, level } => Command::RespawnAt {
                        id: c.id,
                        cx,
                        cz,
                        level,
                    },
                    ActionMsg::Drop { slot, count } => Command::Drop {
                        id: c.id,
                        slot,
                        count,
                    },
                    ActionMsg::Vend { offer, times } => Command::Vend {
                        id: c.id,
                        offer,
                        times,
                    },
                    ActionMsg::Shop { key, act } => Command::Shop { id: c.id, key, act },
                    ActionMsg::Wheel { colour, stake } => Command::Wheel {
                        id: c.id,
                        colour,
                        stake,
                    },
                    ActionMsg::Slots { machine, mult } => Command::Slots {
                        id: c.id,
                        machine,
                        mult,
                    },
                    ActionMsg::Sit { seat } => Command::Sit { id: c.id, seat },
                    ActionMsg::Swipe { door } => Command::Swipe { id: c.id, door },
                    ActionMsg::Arc {
                        op: sim_core::works::OP_EXTRACT,
                        target,
                        ..
                    } => Command::Extract {
                        id: c.id,
                        target,
                        max: allowance.get(slot).copied().unwrap_or(0),
                    },
                    ActionMsg::Arc { op, target, arg } => Command::Arc {
                        id: c.id,
                        op,
                        target,
                        arg,
                    },
                    ActionMsg::Pick { cell } => Command::Pick { id: c.id, cell },
                    ActionMsg::Plant { slot, target } => {
                        let (host, spot, qx, qz) = match target {
                            protocol::PlantTarget::Bed { host, spot } => (host, spot, 0, 0),
                            protocol::PlantTarget::Ground { qx, qz } => (
                                sim_core::farm::HOST_GROUND,
                                sim_core::farm::SPOT_GROUND,
                                qx,
                                qz,
                            ),
                        };
                        Command::Plant {
                            id: c.id,
                            slot,
                            host,
                            spot,
                            qx,
                            qz,
                        }
                    }
                    ActionMsg::Tend { plant, act } => Command::Tend {
                        id: c.id,
                        plant,
                        act,
                    },
                    ActionMsg::Research { slot } => Command::Research { id: c.id, slot },
                    ActionMsg::Unlock { recipe } => Command::Unlock { id: c.id, recipe },
                    ActionMsg::Drink => Command::Drink { id: c.id },
                    ActionMsg::Reload => Command::Reload { id: c.id },
                    ActionMsg::Unload => Command::Unload { id: c.id },
                    ActionMsg::Attach { slot } => Command::Attach { id: c.id, slot },
                    ActionMsg::Detach { bit } => Command::Detach { id: c.id, bit },
                    ActionMsg::Wire { from, out, to, inp } => Command::Wire {
                        id: c.id,
                        wire: sim_core::power::WireRec { from, out, to, inp },
                    },
                    ActionMsg::Unwire { key } => Command::Unwire { id: c.id, key },
                    ActionMsg::Respawn { on_bag } => Command::Respawn { id: c.id, on_bag },
                    ActionMsg::RespawnGate => Command::RespawnGate { id: c.id },
                    ActionMsg::Move {
                        cont,
                        from_kind,
                        from_slot,
                        to_kind,
                        to_slot,
                        count,
                    } => Command::Move {
                        id: c.id,
                        cont,
                        from_kind,
                        from_slot,
                        to_kind,
                        to_slot,
                        count,
                    },
                };
                // Nothing is played here: what the sim makes of it is
                // (`note_standings`).
                n += 1;
            }
        }
        mark(Phase::Sim);
        self.world.tick(&self.cmd_buf[..n]);
        mark(Phase::Interest);
        self.note_standings(n);
        self.note_achievements(n);
        self.note_cheats(ops);
        self.note_play(n, stats);
        // The boards, rebuilt at most every five seconds; whatever moved
        // them since the last look is owed to everyone.
        if self
            .world
            .tick
            .is_multiple_of(5 * sim_core::limits::TICK_HZ as u64)
        {
            self.standings.rebuild();
        }
        if self.standings.gen() != self.standings_gen_seen {
            self.standings_gen_seen = self.standings.gen();
            self.standings_owed = [STANDINGS_ALL; MAX_PLAYERS];
        }
        // This tick's trust rows leave for the log before the next
        // `World::tick` clears them (`trustlog.rs`).
        crate::trustlog::Tap::drain(self, stats);
        self.pump_teams(stats, &mut send);

        // Spectator seats (`NETCODE.md` §2.3), decided once per tick: a seat
        // whose target left is fed nothing more from here on, and the accept
        // loop closes it on its next sweep.
        let live = self.live_seats();
        self.update_all_interest(&live, stats);
        mark(Phase::Events);
        self.fan_out(&live, stats, ops, &mut send);

        self.note_worn();
        // The drips: every connection's own walk over world state, unmirrored.
        for slot in 0..MAX_PLAYERS {
            if self.clients[slot].connected {
                self.drip_client(slot, stats, &mut send);
            }
        }
        for (i, &l) in live.iter().enumerate() {
            if l {
                if self.watching[i].is_some_and(|s| s.catchup) {
                    self.spectator_catchup(i, stats, &mut send);
                }
                self.sync_seat_container(i, stats, &mut send);
                self.drip_client(MAX_PLAYERS + i, stats, &mut send);
            }
        }

        mark(Phase::Encode);
        if self.world.tick.is_multiple_of(SNAPSHOT_INTERVAL_TICKS) {
            self.fill_wire_cache();
            for slot in 0..MAX_PLAYERS {
                if !self.clients[slot].connected {
                    continue;
                }
                if let Some(len) = self.encode_snapshot(slot, stats) {
                    ShardStats::bump(&stats.snap_sent);
                    send(Lane::Snapshot, slot, &self.dg_buf[..len]);
                    for p in 0..self.more_n {
                        send(Lane::Snapshot, slot, &self.more_buf[p][..self.more_len[p]]);
                    }
                }
            }
            // A seat's own snapshot, against its own acked baselines — never
            // a copy of the target's datagram, which deltas against acks the
            // watcher never sent and would not decode after one loss.
            for (i, &l) in live.iter().enumerate() {
                if !l {
                    continue;
                }
                let slot = MAX_PLAYERS + i;
                if let Some(len) = self.encode_snapshot(slot, stats) {
                    ShardStats::bump(&stats.snap_sent);
                    send(Lane::Snapshot, slot, &self.dg_buf[..len]);
                    for p in 0..self.more_n {
                        send(Lane::Snapshot, slot, &self.more_buf[p][..self.more_len[p]]);
                    }
                }
            }
        }
    }

    /// Which seats are live this tick (`seat_live`), decided once.
    fn live_seats(&self) -> [bool; MAX_SPECTATORS] {
        let mut live = [false; MAX_SPECTATORS];
        for (i, l) in live.iter_mut().enumerate() {
            *l = self.seat_live(i);
        }
        live
    }

    /// The sim's facts routed — chat and the event arms — with **the mirror**
    /// around them: every message those address to a watched player is
    /// copied to that player's live seats, byte for byte.
    ///
    /// That is what makes a watcher's HUD read what the player's reads —
    /// every own-fact (a gather, a hit, a death, a respawn, the vitals) and
    /// every public event the player was shown, with the player's own
    /// interest filter already applied — without a second routing decision
    /// anywhere in the drain. The drips are NOT mirrored (`tick` runs them
    /// after this, with the bare `send`): they are each connection's own
    /// walk over world state, and a seat runs its own. The table is copied
    /// out so the closure can hold it while the pumps borrow `self`; `u8`
    /// slots, no allocation (wall 2).
    ///
    /// **What a player hears in confidence is not mirrored**: the team
    /// channel (a teammate typing the base's code), the companion page's
    /// lines, a slash verb's answer and the admin's. The chat pump is handed
    /// the bare `send` beside the mirror for those, so a stranger watching
    /// an agent live never reads its human teammates' team chat.
    fn fan_out(
        &mut self,
        live: &[bool; MAX_SPECTATORS],
        stats: &ShardStats,
        ops: &mut Ops<'_>,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let mut mirror = [NO_SEAT; MAX_SPECTATORS];
        for (i, m) in mirror.iter_mut().enumerate() {
            if let (true, Some(seat)) = (live[i], self.watching[i]) {
                *m = seat.target as u16;
            }
        }
        let watched = mirror.iter().any(|&t| t != NO_SEAT);
        let mut refused = [false; MAX_SPECTATORS];
        {
            // Two senders over the one `send`, borrowed a call at a time.
            let send = core::cell::RefCell::new(send);
            let mut bare = |lane: Lane, slot: usize, bytes: &[u8]| -> bool {
                (*send.borrow_mut())(lane, slot, bytes)
            };
            let mut mirrored = |lane: Lane, slot: usize, bytes: &[u8]| -> bool {
                let mut send = send.borrow_mut();
                let ok = (*send)(lane, slot, bytes);
                if watched
                    && lane == Lane::Event
                    && slot < MAX_PLAYERS
                    && mirror.iter().any(|&t| t as usize == slot)
                    && !team_only(bytes)
                {
                    for (i, &t) in mirror.iter().enumerate() {
                        if t as usize == slot && !(*send)(Lane::Event, MAX_PLAYERS + i, bytes) {
                            refused[i] = true;
                        }
                    }
                }
                ok
            };
            self.pump_chat(stats, ops, &mut bare, &mut mirrored);
            self.route_events(stats, &mut mirrored);
            self.close_shops(stats, &mut mirrored);
        }
        // A seat that lost a mirrored copy (its ring was full) or whose
        // target's facts the sim itself dropped re-walks the world and is
        // re-told the join facts, the same repair a player gets
        // (`ev_resync`). What a resync cannot bring back is a transient —
        // a toast, a hitmarker — which a watcher loses exactly as a player
        // with a full ring would.
        let sim_dropped = self.world.events.dropped > 0;
        for (i, &l) in live.iter().enumerate() {
            if l && (refused[i] || sim_dropped) {
                self.clients[MAX_PLAYERS + i].ev_resync();
                if let Some(seat) = self.watching[i].as_mut() {
                    seat.catchup = true;
                }
                ShardStats::bump(&stats.ev_resyncs);
                ShardStats::bump(&stats.spectate_resyncs);
            }
        }
    }

    /// Tell a freshly seated (or resynced) watcher the own-facts its target
    /// heard once, as events, when it joined: health, vitals and the research
    /// mask. Absolute values off the body, so a copy that arrives beside a
    /// mirrored event says the same thing. A refused push leaves the debt in
    /// place for the next tick; nothing here can be partially owed wrongly,
    /// because every message is the whole truth of its field.
    fn spectator_catchup(
        &mut self,
        i: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let slot = MAX_PLAYERS + i;
        // No body yet (the target's join is still queued): owed next tick.
        let Some(w) = self.live_wslot(slot) else {
            return;
        };
        let p = &self.world.players[w];
        let (hp, hp_max, food, water, known) = (p.hp, p.hp_max, p.food, p.water, p.known);
        let (max_food, max_water) = (self.world.survival.max_food, self.world.survival.max_water);
        // The mask a word at a time, both words (wire v123).
        for k in 0..4 {
            let enc = match k {
                0 => encode_event_health(hp, hp_max, &mut self.ev_buf),
                1 => encode_event_vitals(food, water, max_food, max_water, &mut self.ev_buf),
                2 => encode_event_known(0, known as u64, &mut self.ev_buf),
                _ => encode_event_known(1, (known >> 64) as u64, &mut self.ev_buf),
            };
            match enc {
                Ok(len) => {
                    if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                        return; // ring full: still owed, whole, next tick
                    }
                    ShardStats::bump(&stats.ev_sent);
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }
        if let Some(seat) = self.watching[i].as_mut() {
            seat.catchup = false;
        }
    }

    /// Point seat `i`'s container subscription at whatever its target has
    /// open (NOW §5sp), so the watcher's panel shows the box, bag or crate
    /// the player is looting.
    ///
    /// **The subscription is mirrored, the contents are not.** A seat never
    /// sends `ActionMsg::Container`, so without this its `open_cont_kind`
    /// stays `CONT_SELF` and the container drip (unmirrored, like every
    /// drip: `fan_out`) never feeds it. Copying the target's `ContSync`
    /// bytes would be wrong for the reason snapshots are not copied: the
    /// diff is against the target's shadow, which the seat never had. So
    /// the seat opens the same handle and its own drip, run right after
    /// this, sends it a reset batch off its own shadow. That drip resolves
    /// reach and the lock on the seat's body, which is the target's body
    /// (`clients[seat].id` is the target's id), so a watcher sees exactly
    /// the container its player can move items in and nothing more.
    ///
    /// The player drips run first, so a target whose open the drip just shut
    /// (gone, out of reach, locked) already reads `CONT_SELF` here. A close
    /// is told to the seat directly, since its drip has nothing open to
    /// close; a refused push leaves the seat open and retries next tick.
    ///
    /// The close is owed by what the watcher was **told**, not by the
    /// subscription (`cont_shown`): a refused close followed by a resync
    /// (`ev_resync` drops the subscription silently, which a player answers
    /// by asking again and a seat cannot) would otherwise leave the
    /// subscriptions agreeing and the watcher's panel up, stale, for good.
    fn sync_seat_container(
        &mut self,
        i: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let Some(seat) = self.watching[i] else {
            return;
        };
        let slot = MAX_PLAYERS + i;
        let t = &self.clients[seat.target];
        let want = (t.open_cont_kind, t.open_cont_handle);
        let me = &self.clients[slot];
        if want.0 != CONT_SELF {
            if want != (me.open_cont_kind, me.open_cont_handle) {
                self.clients[slot].open_container(want.0, want.1);
            }
            return;
        }
        if me.open_cont_kind == CONT_SELF && !me.cont_shown {
            return;
        }
        match encode_event_cont_sync(CONT_SELF, 0, true, &[], &mut self.ev_buf) {
            Ok(len) => {
                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                    ShardStats::bump(&stats.ev_sent);
                    self.clients[slot].close_container();
                    self.clients[slot].cont_shown = false;
                }
            }
            Err(_) => ShardStats::bump(&stats.encode_range_errors),
        }
    }

    /// This client's live world slot, or None while its join command is
    /// still queued. `interest_for` refreshes the cache every tick, so
    /// this is a validated read of it, never a scan — chat routing is
    /// O(recipients), not O(recipients × players).
    fn live_wslot(&self, slot: usize) -> Option<usize> {
        let c = &self.clients[slot];
        let w = c.own_wslot;
        if w == usize::MAX {
            return None;
        }
        let p = &self.world.players[w];
        (p.active && p.id == c.id).then_some(w)
    }

    /// Who hears `from_slot` talk (proximity voice, v113): every other
    /// connected player whose body is within `VOICE_RADIUS_CM` of the
    /// talker's, and every seat watching an agent among them (an agent's
    /// feed is live, so its watchers hear what it hears; a human's feed is
    /// delayed, and a live voice beside it would give away where they are).
    /// `None` when the talker has no living body to speak from (dead,
    /// asleep, not in yet); otherwise the talker's player id.
    ///
    /// Voice is relayed, never simulated: this reads positions and writes
    /// nothing, and no frame reaches the world or the WAL.
    pub fn voice_reach(&self, from_slot: usize, hears: &mut [bool; MAX_CONNS]) -> Option<u32> {
        hears.fill(false);
        let from_w = self.live_wslot(from_slot)?;
        let talker = &self.world.players[from_w];
        if talker.dead || talker.sleeping {
            return None;
        }
        let own = talker.body;
        let r2 = sim_core::limits::VOICE_RADIUS_CM * sim_core::limits::VOICE_RADIUS_CM;
        for (to, hears) in hears.iter_mut().enumerate().take(MAX_PLAYERS) {
            if to == from_slot || !self.clients[to].connected {
                continue;
            }
            let Some(to_w) = self.live_wslot(to) else {
                continue;
            };
            let p = self.world.players[to_w].body;
            let dx = (p.qx - own.qx) as i64 * 3;
            let dy = (p.qy - own.qy) as i64;
            let dz = (p.qz - own.qz) as i64 * 3;
            *hears = dx * dx + dy * dy + dz * dz <= r2;
        }
        for (i, seat) in self.watching.iter().enumerate() {
            let Some(seat) = seat else {
                continue;
            };
            let t = seat.target;
            if self.standings_agent[t] && (t == from_slot || hears[t]) {
                hears[MAX_PLAYERS + i] = true;
            }
        }
        Some(self.clients[from_slot].id)
    }

    /// Install the admin allowlist. Boot-only, beside the content tables,
    /// for the same reason: it is construction input, and a list that
    /// could change mid-run is a privilege that could change mid-run.
    pub fn install_admins(&mut self, admins: crate::admin::Admins) {
        self.admins = admins;
    }

    /// The ban list at boot, for the companion's copy (`banned`).
    pub fn install_bans(&mut self, keys: &[PlayerKey]) {
        for &k in keys {
            let _ = self.banned.insert(k);
        }
    }

    /// Run one slash line on behalf of `from_slot` (admin v0).
    ///
    /// **Permission is the wallet's, never the client's claim.** The key
    /// compared here is the one SIWE proved at the handshake (`auth.rs`),
    /// which is why there is no forgeable path into this function: a
    /// client that types `/kick` without being on the list gets a private
    /// refusal and a line in the anomaly log.
    ///
    /// Every outcome is logged — the act, and the refusal too. A refused
    /// admin attempt is exactly the thing an operator wants to read
    /// afterwards, and it is the half a design that only logged successes
    /// would lose.
    ///
    /// Answers go on `send`, the bare lane; only `/say`, the house's line to
    /// everyone, goes on `public`, the spectator mirror (`pump_chat`).
    fn run_command(
        &mut self,
        from_slot: usize,
        text: &protocol::ChatText,
        stats: &ShardStats,
        ops: &mut Ops<'_>,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
        public: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        use crate::admin::{self, AdminAct};
        use crate::anomaly::{Kind, Record};
        use protocol::admin::AdminCmd;

        let tick = self.world.tick;
        let who = self.clients[from_slot].id;
        let Some(cmd) = protocol::admin::parse(text) else {
            // Shaped like a command, not one we know. Logged with the
            // verb code that means "unknown" so a typo is visible, and
            // the line is swallowed rather than relayed.
            ops.log.push(Record::new(
                tick,
                Kind::AdminRefused,
                admin::VERB_UNKNOWN,
                who,
            ));
            return;
        };

        // `/bug` is everybody's (`ALPHA.md` §4). The server stamps the
        // tick and the position so the note is all a player has to type —
        // which is the whole reason it is a server verb and not a client
        // one: a client-side bug report cannot prove where it was.
        if let AdminCmd::Bug { note } = cmd {
            let (qx, qy, qz) = match self.live_wslot(from_slot) {
                Some(w) => {
                    let b = self.world.players[w].body;
                    (b.qx as i64, b.qy as i64, b.qz as i64)
                }
                // No body — a bug filed from the death screen or the
                // one-tick window before the join lands. Still worth
                // keeping; the zeros say "nowhere" rather than "origin",
                // and the tick is what a replay needs anyway.
                None => (0, 0, 0),
            };
            ops.log.push(
                Record::new(tick, Kind::Bug, 0, who)
                    .with(qx, qy, qz)
                    .note(note.as_bytes()),
            );
            return;
        }

        // A bare `/wipe` is everybody's too: when the island ends is a
        // posted fact, said only to the asker.
        if let AdminCmd::WipeWhen = cmd {
            if from_slot < MAX_PLAYERS {
                self.wipe_tell[from_slot] = self.world.tick.max(1);
            }
            return;
        }

        // `/team` is everybody's: the action lane's team verbs, typed.
        if let AdminCmd::Team { op, target } = cmd {
            self.team_op(from_slot, op, target, stats, send);
            return;
        }

        // `/ach` is everybody's: their own achievements, to the asker.
        if let AdminCmd::Achievements = cmd {
            for line in self.achievements.lines(from_slot) {
                self.answer(from_slot, line, stats, send);
            }
            return;
        }

        // `/lang` is everybody's: the language their captions are
        // translated into (v138). The client's own at join is quiet.
        if let AdminCmd::Lang { lang, quiet } = cmd {
            if from_slot < MAX_PLAYERS {
                self.langs[from_slot] = lang;
            }
            if !quiet {
                let line = self.lang_line(from_slot);
                self.answer(from_slot, line, stats, send);
            }
            return;
        }
        if let AdminCmd::LangWhat = cmd {
            let line = self.lang_line(from_slot);
            self.answer(from_slot, line, stats, send);
            let codes: Vec<&str> = protocol::LANGS.iter().map(|(c, _)| *c).collect();
            self.answer(
                from_slot,
                format!("/lang <code> or /lang off: {}", codes.join(" ")),
                stats,
                send,
            );
            return;
        }

        // `/arena` and `/leave` are everybody's (v153): the accept loop owns
        // the connections and the keys, so this only checks what the sim
        // knows — a wallet or account to move, and for `/arena` that the body
        // stands in the town's safe zone, where leaving cannot be an escape.
        if let AdminCmd::Arena | AdminCmd::Leave = cmd {
            let back = matches!(cmd, AdminCmd::Leave);
            if self.keys[from_slot].is_none() {
                self.answer(
                    from_slot,
                    "sign in to fight in the arena: a guest has no rating to keep".into(),
                    stats,
                    send,
                );
                return;
            }
            if !back {
                let in_town = Self::world_slot_of(&self.world, who)
                    .map(|w| &self.world.players[w])
                    .is_some_and(|p| {
                        sim_core::town::safe(
                            &self.world.haven.town,
                            p.body.qx as f32 * sim_core::movement::POS_XZ_Q,
                            p.body.qz as f32 * sim_core::movement::POS_XZ_Q,
                        )
                    });
                if !in_town {
                    self.answer(
                        from_slot,
                        "the arena door is in town: walk into the safe zone and try again".into(),
                        stats,
                        send,
                    );
                    return;
                }
            }
            let sent = ops.admin_tx.as_mut().is_some_and(|tx| {
                tx.push(AdminAct::Travel {
                    by: who,
                    id: who,
                    back,
                })
                .is_ok()
            });
            if !sent {
                self.answer(from_slot, admin::RING_FULL_LINE.into(), stats, send);
                return;
            }
            ops.log
                .push(Record::new(tick, Kind::AdminAct, admin::verb_of(&cmd), who));
            return;
        }

        // `/kill` is everybody's: the way out of a body that is stuck. The
        // wait keeps it from being a teleport between beds, and it is the
        // body's: a reconnect finds it still running.
        if let AdminCmd::Kill = cmd {
            let body = self
                .live_wslot(from_slot)
                .filter(|&w| !self.world.players[w].dead);
            let wait = body.map_or(0, |w| self.kill_at[w].saturating_sub(tick));
            let no = if body.is_none() {
                "you are already down for good".into()
            } else if wait > 0 {
                format!(
                    "you can do that again in {} s",
                    wait.div_ceil(sim_core::limits::TICK_HZ as u64)
                )
            } else if !self.queue(Command::Suicide { id: who }) {
                "not now: try again".into()
            } else {
                if let Some(w) = body {
                    self.kill_at[w] = tick + KILL_WAIT_TICKS;
                }
                return;
            };
            self.answer(from_slot, no, stats, send);
            return;
        }

        // `/top` is everybody's: the standings, to the asker.
        if let AdminCmd::Top = cmd {
            let key = self.key_str(from_slot);
            self.standings.rebuild();
            for line in self.standings.top_lines(key.as_deref()) {
                self.answer(from_slot, line, stats, send);
            }
            return;
        }

        // Everything else needs the allowlist.
        let allowed = self.keys[from_slot]
            .as_ref()
            .is_some_and(|k| self.admins.allows(k));
        let verb = admin::verb_of(&cmd);
        if !allowed {
            ops.log
                .push(Record::new(tick, Kind::AdminRefused, verb, who));
            return;
        }

        // The id an admin types is a *player* id; resolve it once, here,
        // so every verb below is working on a live slot or refusing.
        let target_slot = |me: &Self, id: u32| -> Option<usize> {
            (0..MAX_PLAYERS).find(|&s| me.clients[s].connected && me.clients[s].id == id)
        };

        let mut logged = Record::new(tick, Kind::AdminAct, verb, who);
        match cmd {
            AdminCmd::Kick { id } | AdminCmd::Ban { id } => {
                // Every refusal here is answered too, as the accept loop
                // answers the acts it runs: an admin who hears nothing
                // cannot tell a refused kick from a slow one.
                let ban = matches!(cmd, AdminCmd::Ban { .. });
                let Some(slot) = target_slot(self, id) else {
                    ops.log.push(
                        Record::new(tick, Kind::AdminRefused, verb, who).with(id as i64, 0, 0),
                    );
                    self.answer(from_slot, admin::kicked_line(id, false), stats, send);
                    return;
                };
                let act = if ban {
                    match self.keys[slot] {
                        // The wallet, not the id: an id is meaningless
                        // after a reconnect, which is the whole point of a
                        // ban.
                        Some(key) => AdminAct::Ban { by: who, id, key },
                        // A guest has none: the accept loop bans the
                        // address it joined from, which only it knows
                        // (`admin::GuestBans`), and answers how it went.
                        None => AdminAct::BanGuest { by: who, id },
                    }
                } else {
                    AdminAct::Kick { by: who, id }
                };
                let sent = ops.admin_tx.as_mut().is_some_and(|tx| tx.push(act).is_ok());
                if !sent {
                    // The ring to the accept loop is full — the act did
                    // NOT happen, and saying so is the difference between
                    // a bounded queue and a lie.
                    ops.log.push(
                        Record::new(tick, Kind::AdminRefused, verb, who).with(id as i64, 0, 0),
                    );
                    self.answer(from_slot, admin::RING_FULL_LINE.into(), stats, send);
                    return;
                }
                if let AdminAct::Ban { key, .. } = act {
                    let _ = self.banned.insert(key);
                }
                logged = logged.with(id as i64, 0, 0);
            }
            AdminCmd::Unban { prefix } => {
                // The list is the accept loop's, so it decides whether the
                // prefix names one ban and answers on `admin_answers`.
                let act = AdminAct::Unban { by: who, prefix };
                if !ops.admin_tx.as_mut().is_some_and(|tx| tx.push(act).is_ok()) {
                    ops.log.push(
                        Record::new(tick, Kind::AdminRefused, verb, who).note(prefix.as_bytes()),
                    );
                    self.answer(from_slot, admin::RING_FULL_LINE.into(), stats, send);
                    return;
                }
                let _ = self.banned.remove_prefix(&prefix);
                logged = logged.note(prefix.as_bytes());
            }
            AdminCmd::UnbanGuests => {
                // The address bans are the accept loop's alone; it says
                // how many it lifted.
                let act = AdminAct::UnbanGuests { by: who };
                if !ops.admin_tx.as_mut().is_some_and(|tx| tx.push(act).is_ok()) {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who).note(b"guests"));
                    self.answer(from_slot, admin::RING_FULL_LINE.into(), stats, send);
                    return;
                }
                logged = logged.note(b"guests");
            }
            AdminCmd::Say { text } => {
                // The house's line, marked and sent from `from = 0` — an
                // id no player can hold (ids start at 256), so no client
                // has to learn a new message shape to render it.
                let line = admin::server_line(&text);
                self.say_server(None, &line, stats, public);
                logged = logged.note(text.as_bytes());
            }
            AdminCmd::Wipe {
                minutes,
                blueprints,
            } => {
                // The clock says it to everyone on its next poll, so the
                // admin hears the same line the island does.
                self.wipe.admin(self.wipe_now, minutes, blueprints);
                logged = logged.with(minutes as i64, blueprints as i64, 0);
            }
            AdminCmd::WipeCancel => {
                if !self.wipe.cancel(self.wipe_now) {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who));
                    return;
                }
                self.wipe_say = crate::wipe::chat("wipe cancelled");
            }
            AdminCmd::Restart { minutes } => {
                // Said to everyone on the clock's next poll, like `/wipe`.
                self.restart.set(self.wipe_now, minutes);
                logged = logged.with(minutes as i64, 0, 0);
            }
            AdminCmd::RestartCancel => {
                if !self.restart.cancel() {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who));
                    return;
                }
                self.restart_say = crate::wipe::chat("restart cancelled");
            }
            AdminCmd::Teleport { id } => {
                let Some(slot) = target_slot(self, id) else {
                    ops.log.push(
                        Record::new(tick, Kind::AdminRefused, verb, who).with(id as i64, 0, 0),
                    );
                    return;
                };
                // Queued as a command, so it lands next tick and lands in
                // the WAL — `Command::AdminTeleport`'s own doc has the
                // argument. `queue` refusing (a full buffer) is a dropped
                // act and is logged as a refusal rather than assumed.
                let to = self.clients[slot].id;
                if !self.queue(Command::AdminTeleport { id: who, to }) {
                    ops.log.push(
                        Record::new(tick, Kind::AdminRefused, verb, who).with(id as i64, 0, 0),
                    );
                    return;
                }
                logged = logged.with(id as i64, 0, 0);
            }
            AdminCmd::Give { item, count } => {
                if !self.queue(Command::AdminGive {
                    id: who,
                    item,
                    count,
                }) {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who).with(
                            item as i64,
                            count as i64,
                            0,
                        ));
                    return;
                }
                logged = logged.with(item as i64, count as i64, 0);
            }
            AdminCmd::Weather { mode } => {
                if !self.queue(Command::AdminEnv {
                    weather: mode,
                    time_pm: sim_core::weather::KEEP_TIME,
                }) {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who).with(
                            mode as i64,
                            0,
                            0,
                        ));
                    return;
                }
                logged = logged.with(mode as i64, 0, 0);
                self.answer(from_slot, admin::weather_line(mode), stats, send);
            }
            AdminCmd::Time { frac_pm } => {
                if !self.queue(Command::AdminEnv {
                    weather: sim_core::weather::KEEP_WEATHER,
                    time_pm: frac_pm,
                }) {
                    ops.log
                        .push(Record::new(tick, Kind::AdminRefused, verb, who).with(
                            frac_pm as i64,
                            0,
                            0,
                        ));
                    return;
                }
                logged = logged.with(frac_pm as i64, 0, 0);
                self.answer(from_slot, admin::time_line(frac_pm), stats, send);
            }
            AdminCmd::SaveNow => {
                *ops.save_now = true;
            }
            AdminCmd::HallBlank { name } => {
                let name = String::from_utf8_lossy(name.as_bytes()).into_owned();
                let done = self.standings.hall_blank(&name);
                self.tell_last_crown();
                logged = logged
                    .with(done.as_ref().map_or(-1, |&n| n as i64), 0, 0)
                    .note(name.as_bytes());
                let line = admin::hall_blank_line(&name, &done);
                self.answer(from_slot, line, stats, send);
            }
            AdminCmd::Brain => {
                let line = self.brain_answer(who);
                self.answer(from_slot, line, stats, send);
            }
            AdminCmd::Who => {
                let mut line = String::new();
                let mut n = 0;
                for c in self.clients.iter().filter(|c| c.connected) {
                    n += 1;
                    line.push(' ');
                    line.push_str(&c.id.to_string());
                }
                self.answer(from_slot, format!("{n} on:{line}"), stats, send);
            }
            AdminCmd::Suspects => {
                // The window's flags, newest first, a line each, to the
                // admin alone: evidence to go and watch (`/tp <id>`), and
                // the log's `suspect` lines hold the rest.
                let lines: Vec<String> = self
                    .suspects
                    .recent(tick)
                    .map(|s| admin::suspect_line(s, tick))
                    .collect();
                logged = logged.with(lines.len() as i64, 0, 0);
                if lines.is_empty() {
                    self.answer(from_slot, admin::no_suspects_line(), stats, send);
                }
                for line in lines {
                    self.answer(from_slot, line, stats, send);
                }
            }
            // Handled above, before the allowlist.
            AdminCmd::Bug { .. }
            | AdminCmd::WipeWhen
            | AdminCmd::Top
            | AdminCmd::Achievements
            | AdminCmd::Kill
            | AdminCmd::Team { .. }
            | AdminCmd::Lang { .. }
            | AdminCmd::LangWhat
            | AdminCmd::Arena
            | AdminCmd::Leave => return,
        }
        ops.log.push(logged);
    }

    /// Chat's whole fan-out (ALPHA.md §1: "global text + 20 m local").
    /// Runs after the sim step and before the event pump, on the
    /// positions this tick just produced.
    ///
    /// Chat never entered `World` — it is not sim state, not a `Command`,
    /// not in the WAL — so this is the only place a line exists on the
    /// server, and it exists for exactly one tick. `global` reaches every
    /// connected client; local reaches everyone within `CHAT_LOCAL_CM`
    /// planar of the speaker, the speaker included: the echo is the
    /// delivery receipt, so a client never renders its own line on faith.
    ///
    /// `send` is the spectator mirror (`fan_out`); `private` is the bare
    /// lane, for what a watcher must not read over its player's shoulder:
    /// the team channel, the companion's lines, and every answer said to
    /// one asker.
    fn pump_chat(
        &mut self,
        stats: &ShardStats,
        ops: &mut Ops<'_>,
        private: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        self.pump_wipe(stats, send);
        self.pump_standings(stats, send);
        self.pump_achievements(stats, send);
        // How the accept loop's half of an admin verb went, to the admin
        // alone. One who left meanwhile hears nothing, which is counted.
        if let Some(rx) = ops.admin_answers.as_mut() {
            while let Ok(r) = rx.pop() {
                match (0..MAX_PLAYERS)
                    .find(|&s| self.clients[s].connected && self.clients[s].id == r.to)
                {
                    Some(slot) => {
                        let line = crate::admin::server_line(&r.text);
                        self.say_server(Some(slot), &line, stats, private);
                    }
                    None => ShardStats::bump(&stats.chat_undelivered),
                }
            }
        }
        // Lines typed on the companion page (`companion.rs`): team lines.
        while let Some(line) = self.companion.pop() {
            self.say_from_web(line, stats, private);
        }
        for from_slot in 0..MAX_PLAYERS {
            let Some(msg) = self.clients[from_slot].pending_chat.take() else {
                continue;
            };
            // A slash line is addressed to the server, not to the room —
            // intercepted before the fan-out so a mistyped `/kick` never
            // announces to everybody what you were trying to do (admin
            // v0; `protocol::admin`'s header has the transport argument).
            if protocol::admin::is_command(&msg.text) {
                self.run_command(from_slot, &msg.text, stats, ops, private, send);
                continue;
            }
            if !self.clients[from_slot].connected {
                // The speaker left between the line being ringed and this
                // tick. Counted like every other undelivered line — a
                // silent drop here would be the one that never shows up
                // in the numbers.
                ShardStats::bump(&stats.chat_undelivered);
                continue;
            }
            let from_id = self.clients[from_slot].id;
            // No position ⇒ nothing to measure a radius from. A line
            // typed inside the one-tick window between the welcome and
            // the join command landing is dropped, not guessed at.
            let mut hears = [false; MAX_CONNS];
            if !self.chat_audience(from_slot, msg.channel, &mut hears) {
                ShardStats::bump(&stats.chat_undelivered);
                continue;
            }
            // The team channel (v108) reaches the speaker's team wherever
            // they are, and nobody else. A player with no team is told so
            // rather than heard by no one.
            let mut team = [0u32; protocol::TEAM_MAX];
            let mates = self.teams.team_of(from_id);
            team[..mates.len()].copy_from_slice(mates);
            let team = &team[..mates.len()];
            if msg.channel == protocol::Channel::Team && team.is_empty() {
                self.answer(
                    from_slot,
                    crate::team::Refused::NoTeam.line().to_string(),
                    stats,
                    private,
                );
                continue;
            }
            if msg.channel == protocol::Channel::Team {
                self.tell_companion(from_id, &msg.text, team, false);
            }
            let len = match encode_event_chat(from_id, msg.channel, &msg.text, &mut self.ev_buf) {
                Ok(len) => len,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    continue;
                }
            };
            // The languages it reached, for the scribe to translate into.
            let mut langs = 0u32;
            let team_line = msg.channel == protocol::Channel::Team;
            for (to_slot, &hears) in hears.iter().enumerate().take(MAX_PLAYERS) {
                if !hears {
                    continue;
                }
                let bytes = &self.ev_buf[..len];
                let sent = if team_line {
                    private(Lane::Event, to_slot, bytes)
                } else {
                    send(Lane::Event, to_slot, bytes)
                };
                if sent {
                    ShardStats::bump(&stats.ev_sent);
                    if self.langs[to_slot] != 0 {
                        langs |= 1 << self.langs[to_slot];
                    }
                } else {
                    // Deliberately no `ev_resync` here, unlike every other
                    // event: a resync restarts the harvested/piece/deploy
                    // walks, and none of them would bring this line back.
                    // The line is gone; say so in a counter and move on.
                    ShardStats::bump(&stats.chat_undelivered);
                }
            }
            // To the record, and translated for those who read another
            // language (`scribe.rs`).
            if self.scribe.on() {
                let wallet = self.keys[from_slot];
                if !self
                    .scribe
                    .read(from_slot, from_id, wallet, msg.channel, &msg.text, langs)
                {
                    ShardStats::bump(&stats.caption_dropped);
                }
            }
        }
        self.pump_captions(stats, private, send);
    }

    /// Who a line `from_slot` says on `channel` reaches now (ALPHA.md §1):
    /// every connected player for global, the speaker's team for team, and
    /// for local everyone within `CHAT_LOCAL_CM` planar of the speaker, the
    /// speaker included (the echo is the delivery receipt). `false`, and
    /// nobody, when the speaker has no body to measure from.
    fn chat_audience(
        &self,
        from_slot: usize,
        channel: protocol::Channel,
        hears: &mut [bool; MAX_CONNS],
    ) -> bool {
        hears.fill(false);
        let Some(from_w) = self.live_wslot(from_slot) else {
            return false;
        };
        let own = self.world.players[from_w].body;
        let team = self.teams.team_of(self.clients[from_slot].id);
        for (to_slot, hears) in hears.iter_mut().enumerate().take(MAX_PLAYERS) {
            if !self.clients[to_slot].connected {
                continue;
            }
            *hears = match channel {
                protocol::Channel::Team => team.contains(&self.clients[to_slot].id),
                protocol::Channel::Global => true,
                protocol::Channel::Local => {
                    let Some(to_w) = self.live_wslot(to_slot) else {
                        continue;
                    };
                    let p = self.world.players[to_w].body;
                    let dx = (p.qx - own.qx) as i64 * 3;
                    let dz = (p.qz - own.qz) as i64 * 3;
                    dx * dx + dz * dz <= CHAT_LOCAL_CM * CHAT_LOCAL_CM
                }
            };
        }
        true
    }

    /// Captions back from the scribe (v138), each to whoever hears its
    /// talker now: the voice radius for words said out loud, the talker
    /// included (they see what was heard), and the line's channel for a
    /// typed one. A translation goes only to those who read its language.
    /// A talker who left, died or slept meanwhile is captioned to nobody.
    /// A team line's caption is the team line, so it goes on `private`,
    /// never the spectator mirror (`pump_chat`).
    fn pump_captions(
        &mut self,
        stats: &ShardStats,
        private: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let mut hears = [false; MAX_CONNS];
        while let Some(said) = self.scribe.pop() {
            let slot = said.slot as usize;
            let c = said.caption;
            if slot >= MAX_PLAYERS
                || !self.clients[slot].connected
                || self.clients[slot].id != c.from
            {
                continue;
            }
            if c.voice {
                if self.voice_reach(slot, &mut hears).is_none() {
                    continue;
                }
                hears[slot] = true;
            } else if !self.chat_audience(slot, c.channel, &mut hears) {
                continue;
            }
            let len = match protocol::encode_event_caption(&c, &mut self.ev_buf) {
                Ok(len) => len,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    continue;
                }
            };
            let team_line = !c.voice && c.channel == protocol::Channel::Team;
            for (to, &hears) in hears.iter().enumerate().take(MAX_PLAYERS) {
                if !hears || (said.to_lang != 0 && self.langs[to] != said.to_lang) {
                    continue;
                }
                let bytes = &self.ev_buf[..len];
                let sent = if team_line {
                    private(Lane::Event, to, bytes)
                } else {
                    send(Lane::Event, to, bytes)
                };
                if sent {
                    ShardStats::bump(&stats.caption_sent);
                } else {
                    ShardStats::bump(&stats.chat_undelivered);
                }
            }
        }
    }

    /// Voice frames from `slot` just relayed to `hears` (v138): to the
    /// scribe, with the languages their listeners read. Voice no player
    /// heard is not sent; nothing is when captions are off.
    pub fn scribe_hear(
        &mut self,
        slot: usize,
        frames: &[protocol::VoiceFrame],
        hears: &[bool; MAX_CONNS],
        stats: &ShardStats,
    ) {
        if !self.scribe.on() || slot >= MAX_PLAYERS {
            return;
        }
        let mut heard = false;
        let mut langs = 0u32;
        for (&hears, &lang) in hears.iter().zip(&self.langs) {
            if hears {
                heard = true;
                if lang != 0 {
                    langs |= 1 << lang;
                }
            }
        }
        if !heard {
            return;
        }
        let (id, wallet) = (self.clients[slot].id, self.keys[slot]);
        for f in frames {
            if !self.scribe.hear(slot, id, wallet, f, langs) {
                ShardStats::bump(&stats.caption_dropped);
            }
        }
    }

    /// What `/lang` says back: the asker's caption language, or that there
    /// is none, and whether this shard captions at all.
    fn lang_line(&self, slot: usize) -> String {
        let lang = self.langs.get(slot).copied().unwrap_or(0);
        let on = if self.scribe.on() {
            ""
        } else {
            " (this shard has captions off)"
        };
        match protocol::lang_name(lang) {
            Some(name) => format!("Captions and chat translated into {name}{on}."),
            None => format!("Translation off{on}."),
        }
    }

    /// The event lane, one tick's worth, in the order `tick` runs it: the
    /// sim's facts routed ([`Self::route_events`]), then every player's drips.
    /// `tick` calls the two halves itself, with the spectator mirror between
    /// them; this keeps the whole lane one call for the tests that drive it.
    #[cfg(test)]
    fn pump_events(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        self.route_events(stats, send);
        self.close_shops(stats, send);
        for slot in 0..MAX_PLAYERS {
            if self.clients[slot].connected {
                self.drip_client(slot, stats, send);
            }
        }
    }

    /// The event lane's first half: this tick's sim events routed to their
    /// audiences. A refused push (or a dropped sim event) flags the affected
    /// clients for `ev_resync` — the walk restarts; nothing is silently lost.
    /// The per-client drips — at most one catalog batch, one harvested-set
    /// sync batch, one inventory diff — are the second half, run by `tick`.
    fn route_events(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        self.raid_checks = 0;
        for i in 0..self.world.events.len() {
            let ev = self.world.events.entries()[i];
            match ev.code {
                EV_GATHER => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // gatherer left this tick
                    };
                    let item = (ev.b >> 16) as u16;
                    let added = ev.b as u16;
                    let dropped = ev.c.min(u16::MAX as u32) as u16;
                    match encode_event_gather(item, added, dropped, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // A lost toast is cosmetic, but the resync
                                // costs nothing when nothing else was lost.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_AMMO => {
                    // Which arrow the archer's bow looses — theirs alone,
                    // the readout's statement (`world.rs`'s role line).
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    let (weapon, round) = ((ev.b >> 16) as u16, ev.b as u16);
                    match encode_event_ammo(weapon, round, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // A level with one statement, the reload's
                                // reason: a lost one would leave the readout
                                // naming the wrong arrow.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_RELOAD => {
                    // A fill is heard by whoever is near; the count is not.
                    if ev.c > 0 {
                        self.hear(ev.a, DEED_RELOAD, NO_ITEM);
                    }
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // shooter left this tick
                    };
                    // b = loaded << 16 | ceiling, c = rounds taken from
                    // the pack, zero on a spend (world.rs's role line).
                    let loaded = sim_core::ranged::mag_loaded(ev.b);
                    let ceiling = sim_core::ranged::mag_ceiling(ev.b);
                    match encode_event_reload(loaded, ceiling, ev.c as u16, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // The readout is a level and this event is
                                // its only statement, so a lost one is not
                                // cosmetic the way a toast is — it leaves
                                // the HUD claiming rounds the sim does not
                                // have. The resync is the uniform recovery
                                // and the next shot or fill repairs it
                                // regardless (the event's self-healing
                                // shape, `world.rs`).
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_VEND | EV_VEND_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    let r = if ev.code == EV_VEND {
                        protocol::encode_event_vend(ev.b as u8, ev.c as u8, &mut self.ev_buf)
                    } else {
                        protocol::encode_event_vend_refused(
                            ev.b as u8,
                            ev.c as u8,
                            &mut self.ev_buf,
                        )
                    };
                    match r {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // THE GATE's casino (`casino.rs`): the bettor's and the
                // spinner's answers, and the wheel's landing to everyone.
                EV_WHEEL_BET | EV_WHEEL_REFUSED | EV_WHEEL_PAID | EV_SLOTS | EV_SLOTS_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    let r = match ev.code {
                        EV_WHEEL_BET => protocol::encode_event_wheel_bet(
                            ev.b as u8,
                            ev.c.min(u16::MAX as u32) as u16,
                            0,
                            &mut self.ev_buf,
                        ),
                        EV_WHEEL_REFUSED => protocol::encode_event_wheel_bet(
                            (ev.c >> 16) as u8,
                            ev.c as u16,
                            ev.b as u8,
                            &mut self.ev_buf,
                        ),
                        EV_WHEEL_PAID => {
                            protocol::encode_event_wheel_paid(ev.b, ev.c, &mut self.ev_buf)
                        }
                        EV_SLOTS => protocol::encode_event_slots(
                            (ev.b >> 8) as u8,
                            ev.b as u8,
                            0,
                            (ev.c & 0xFFF) as u16,
                            ev.c >> 12,
                            &mut self.ev_buf,
                        ),
                        _ => protocol::encode_event_slots(
                            (ev.c >> 8) as u8,
                            ev.c as u8,
                            ev.b as u8,
                            0,
                            0,
                            &mut self.ev_buf,
                        ),
                    };
                    match r {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_WHEEL_SPIN => {
                    match protocol::encode_event_wheel_spin(ev.a, ev.b as u8, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SHOP | EV_SHOP_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    let code = if ev.code == EV_SHOP {
                        0
                    } else {
                        (ev.c >> 24) as u8
                    };
                    match protocol::encode_event_shop_result(
                        ev.b,
                        ((ev.c >> 16) & 0xFF) as u8,
                        ((ev.c >> 8) & 0xFF) as u8,
                        (ev.c & 0xFF) as u8,
                        code,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SWIPE_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    match protocol::encode_event_swipe_refused(
                        ev.b as u8,
                        ev.c as u8,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // Every client hears a door through the open-door mirror
                // (the drip below), so the swipe itself rides no wire.
                EV_SWIPE => {}
                EV_ARC_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    match protocol::encode_event_arc_refused(
                        ev.b as u8,
                        (ev.c >> 8) as u8,
                        ev.c as u8,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_ARC_DID => {
                    // A word or a read: the server answers it with the
                    // words, composed against the world now, to the one who
                    // stood there. A turn has no words; the dials ride
                    // their own drip.
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    let (target, arg) = ((ev.c >> 8) as u8, ev.c as u8);
                    let composed: Option<(u8, u8, String)> = match ev.b as u8 {
                        sim_core::lore::OP_TALK => {
                            let (k, t) = (target as usize, arg as usize);
                            let line = |g: content::bake::Gift, text: &content::bake::ArcText| {
                                text.gift_line(k, t, g)
                                    .map(|l| (gift_wire(g), l.to_string()))
                            };
                            match (self.arc_text.gift(k, t), self.arc_text.price(k, t)) {
                                // Priced: the sim takes the price first, and
                                // `EV_PAID` says the line.
                                (Some(set), Some(price)) => self
                                    .ask_priced(slot, set, price, ev.c)
                                    .and_then(|g| line(g, &self.arc_text)),
                                (Some(set), None) => {
                                    let g = self.give_skins(slot, set);
                                    line(g, &self.arc_text)
                                }
                                (None, _) => self
                                    .arc_text
                                    .line(k, t, &self.world.works)
                                    .map(|l| (protocol::ARC_GIFT_NONE, l.to_string())),
                            }
                            .map(|(g, l)| (protocol::ARC_SPEAKER, g, l))
                        }
                        sim_core::lore::OP_READ => self
                            .arc_text
                            .inscription(
                                target as usize,
                                &self.world.mech_def,
                                self.world.arc.salt,
                                self.world.seed,
                            )
                            .map(|t| (protocol::ARC_INSCRIPTION, protocol::ARC_GIFT_NONE, t)),
                        _ => None,
                    };
                    let Some((kind, gift, text)) = composed else {
                        continue;
                    };
                    let bytes = &text.as_bytes()[..text.len().min(protocol::ARC_TEXT_BYTES)];
                    match protocol::encode_event_arc_text(
                        kind,
                        target,
                        arg,
                        gift,
                        bytes,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // A priced gift's payment came back (`Command::Pay`, whose
                // tag is the topic's target << 8 | arg): paid, the sale is
                // queued for its token (`mints.rs`); short, the seller says
                // so. Paid for what the wallet came to own or was already
                // owed meanwhile, the price goes back.
                EV_PAID => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue;
                    };
                    self.clients[slot].paying = false;
                    let (target, arg) = ((ev.c >> 8) as u8, ev.c as u8);
                    let (k, t) = (target as usize, arg as usize);
                    let (Some(set), Some((item, count))) =
                        (self.arc_text.gift(k, t), self.arc_text.price(k, t))
                    else {
                        continue;
                    };
                    let g = match ev.b {
                        PAID_DONE => {
                            let g = self.sell_unlock(slot, set);
                            if g != content::bake::Gift::Given {
                                let id = ev.a;
                                let _ = self.queue(Command::AdminGive { id, item, count });
                            }
                            g
                        }
                        PAID_SHORT => content::bake::Gift::Short,
                        _ => continue,
                    };
                    let Some(text) = self.arc_text.gift_line(k, t, g) else {
                        continue;
                    };
                    let bytes = &text.as_bytes()[..text.len().min(protocol::ARC_TEXT_BYTES)];
                    match protocol::encode_event_arc_text(
                        protocol::ARC_SPEAKER,
                        target,
                        arg,
                        gift_wire(g),
                        bytes,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // The whole island hears who opened a lock (`ARC.md` F7).
                // It names no digit: the dials, which do, go only to the
                // players near it (the arc drip).
                EV_MECH_SOLVED => {
                    match protocol::encode_event_mech_solved(ev.a as u8, ev.b, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if self.clients[slot].connected
                                    && send(Lane::Event, slot, &self.ev_buf[..len])
                                {
                                    ShardStats::bump(&stats.ev_sent);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_WORK => {
                    // A work opening, lighting or going to embers changes
                    // the shard for everybody, so everybody hears it. A
                    // client that misses one still converges: the work's
                    // state rides its own per-client drip.
                    match protocol::encode_event_work(
                        ev.a as u8,
                        ev.b as u8,
                        ev.c,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_RELOAD_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // shooter left this tick
                    };
                    // b = held item << 16 | reason, c = loaded << 16 |
                    // ceiling (world.rs's role line).
                    let item = (ev.b >> 16) as u16;
                    let reason = ev.b as u8;
                    let loaded = sim_core::ranged::mag_loaded(ev.c);
                    let ceiling = sim_core::ranged::mag_ceiling(ev.c);
                    match encode_event_reload_refused(
                        item,
                        reason,
                        loaded,
                        ceiling,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_GATHER_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // swinger left this tick
                    };
                    // b = held item << 16 | reason (world.rs's role line).
                    let item = (ev.b >> 16) as u16;
                    let reason = ev.b as u8;
                    match encode_event_gather_refused(item, reason, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // A lost refusal toast is cosmetic; the
                                // resync is the uniform recovery.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_WEAK_MARK => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // swinger left this tick
                    };
                    let cx = (ev.b >> 16) as u16;
                    let cz = ev.b as u16;
                    let mark8 = ev.c as u8;
                    let weak_hit = ev.c & 0x100 != 0;
                    match encode_event_weak_mark(cx, cz, mark8, weak_hit, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // A lost mark is cosmetic; the resync is
                                // the uniform recovery, same as a toast.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_CRAFT_DONE | EV_CRAFT_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // crafter left this tick
                    };
                    let enc = if ev.code == EV_CRAFT_DONE {
                        encode_event_craft_done(
                            (ev.b >> 16) as u16,
                            ev.b as u16,
                            ev.c.min(u16::MAX as u32) as u16,
                            &mut self.ev_buf,
                        )
                    } else {
                        encode_event_craft_refused(ev.b as u8, &mut self.ev_buf)
                    };
                    match enc {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // The craft-queue shadow re-diffs after the
                                // resync; the toast itself is cosmetic.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // The blueprint mask, whole, wherever it was stated —
                // a purchase or a door (`EV_KNOWN` in `world.rs` has the
                // three). Own-fact: a blueprint is personal, so only the
                // hand that holds it hears this.
                //
                // This arm used to live inside the `EV_RESEARCH` one
                // below, reading `world.players[…].known` back out at
                // encode time with an `unwrap_or(0)` if the researcher
                // had left. That is gone: the sim states the mask in the
                // event, so there is nothing to look up and no way for
                // the encoder to disagree with the tick that caused it.
                EV_KNOWN | EV_KNOWN_HI => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // the holder left this tick
                    };
                    let word = u8::from(ev.code == EV_KNOWN_HI);
                    let bits = ev.b as u64 | (ev.c as u64) << 32;
                    match encode_event_known(word, bits, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // Research (research v0). Own-fact, both halves: a
                // blueprint is personal, so only the hand that pressed
                // hears anything. The mask that follows a success is
                // `EV_KNOWN`'s arm above, not this one's business.
                EV_RESEARCH | EV_RESEARCH_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // the researcher left this tick
                    };
                    let enc = if ev.code == EV_RESEARCH {
                        encode_event_research(ev.b as u16, ev.c as u16, &mut self.ev_buf)
                    } else {
                        encode_event_research_refused(ev.b as u8, &mut self.ev_buf)
                    };
                    match enc {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_BUILD_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // placer left this tick
                    };
                    match encode_event_build_refused(ev.b as u8, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                // A lost refusal is cosmetic; the resync is
                                // the uniform recovery.
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_PIECE_PLACED => {
                    ShardStats::bump(&stats.pieces_placed);
                    // The address comes off the event; the RECORD comes off
                    // the store. Rebuilding it from the payload alone was
                    // fine while the payload was the whole record — the
                    // facing bit (hard/soft v0) made it not be, and a
                    // broadcast that defaulted it would disagree with the
                    // piece-sync walk about which side of a wall is soft:
                    // the exact two-lanes drift the trap list warns about,
                    // caught here because the store is the single source.
                    let addr = (
                        (ev.a >> 16) as u16,
                        ev.a as u16,
                        (ev.b >> 16) as u8,
                        (ev.b >> 8) as u8,
                    );
                    let Some(r) = self.world.pieces.find(addr.0, addr.1, addr.2, addr.3) else {
                        // Removed or moved again in this tick: its removal
                        // still follows in this drain. Inventing a record
                        // here would reset the client's whole column plate
                        // to zero even after that transient piece is removed.
                        continue;
                    };
                    let rec = PieceRec {
                        // Rotation and upgrades reuse this upsert. The
                        // store's wire-only band stays zero, so derive
                        // it here exactly as the full-sync walk does.
                        dmg: damage_band(r.hp, piece_hp_max(&self.world.build, r.row)),
                        ..*r
                    };
                    let frame = self
                        .world
                        .pieces
                        .frame(r.bld)
                        .copied()
                        .unwrap_or(Frame::ZERO);
                    match encode_event_piece_placed(&rec, &frame, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                let c = &self.clients[slot];
                                if !c.connected {
                                    continue;
                                }
                                // Class-S interest (`interest.rs`), the same
                                // predicate against the same anchor the walk
                                // uses — which is what makes this a filter
                                // rather than a second opinion. A piece
                                // placed after a client's walk finished can
                                // only reach it here, so the two have to
                                // agree about where that client is or the
                                // walk's guarantee has a hole in it exactly
                                // the width of the disagreement.
                                //
                                // An anchor that is not yet armed measures
                                // from the body, and no body passes nothing:
                                // its pending reset walk covers the store
                                // from wherever it is armed (`filter_anchor`).
                                // The record's cell, not the event's address:
                                // a piece the grid cannot name is addressed by
                                // its spelled id, which is no place at all.
                                if !self
                                    .point_event_visible(slot, interest::cell_cm(rec.cx, rec.cz))
                                {
                                    ShardStats::bump(&stats.piece_events_skipped);
                                    continue;
                                }
                                // Its removal is owed here now (`held_tiles`).
                                self.clients[slot].mark_tile(rec.cx, rec.cz);
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    // The piece walk re-derives it.
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_DEPLOY_REFUSED => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // requester left this tick
                    };
                    match encode_event_deploy_refused(ev.b as u8, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_DEPLOY_PLACED => {
                    ShardStats::bump(&stats.deploys_placed);
                    self.owe_bags_if_bag(ev.c, ev.b as u8);
                    // Owner (ev.c) stays sim-side: the wire record is
                    // address + row + open + locked (event.rs). Everything
                    // places closed; a door places locked, which is a
                    // world fact the whole shard sees (who it answers to
                    // is not).
                    // The record as it stands, for its pose (free placement:
                    // where in the cell it went is the sim's to say).
                    let placed = self.world.deploys.find(
                        (ev.a >> 16) as u16,
                        ev.a as u16,
                        (ev.b >> 16) as u8,
                        (ev.b >> 8) as u8,
                    );
                    let rec = DeployRec {
                        cx: (ev.a >> 16) as u16,
                        cz: ev.a as u16,
                        level: (ev.b >> 16) as u8,
                        loc: (ev.b >> 8) as u8,
                        row: ev.b as u8,
                        locked: placed.is_some_and(|d| d.locked),
                        pose: placed.map(|d| d.pose).unwrap_or_default(),
                        // Its hp off the store too (wire v102): the hammer
                        // quotes a repair from it.
                        hp: placed.map_or(0, |d| d.hp),
                        // And the skin it was placed in (wire v143).
                        skin: placed.map_or(0, |d| d.skin),
                        ..DeployRec::default()
                    };
                    let (acx, acz) = interest::deploy_cell(&rec, &self.world.pieces);
                    let at = interest::cell_cm(acx, acz);
                    match encode_event_deploy_placed(&rec, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                let c = &self.clients[slot];
                                if !c.connected {
                                    continue;
                                }
                                // Class-S interest, `EV_PIECE_PLACED`'s
                                // gate with the deploy walk's own predicate
                                // (owner exempt), against the same anchor:
                                // a deployable placed after a client's walk
                                // finished can only reach it here.
                                if !self.owned_event_visible(slot, ev.c, at) {
                                    ShardStats::bump(&stats.deploy_events_skipped);
                                    continue;
                                }
                                // Its removal is owed here now (`held_tiles`),
                                // by its tile when the anchor sent it and by
                                // id to its owner from anywhere: the deploy
                                // walk's rule.
                                if self.point_event_visible(slot, at) {
                                    self.clients[slot].mark_tile(acx, acz);
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    // The deploy walk re-derives it.
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_VITALS | EV_CONSUMED | EV_CONSUME_REFUSED | EV_DRANK => {
                    // The survival module's four, all own-facts to the one
                    // body they are about — same audience shape as health,
                    // and absolute for the same reason: a client that
                    // misses one hears the whole truth from the next.
                    // A meal and a drink are also heard by whoever is near.
                    match ev.code {
                        EV_CONSUMED => self.hear(ev.a, DEED_MEAL, (ev.b >> 16) as u16),
                        EV_DRANK if (ev.b >> 16) as u16 == sim_core::survival::DRANK_DRINK => {
                            self.hear(ev.a, DEED_DRINK, NO_ITEM)
                        }
                        _ => {}
                    }
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    let enc = match ev.code {
                        EV_VITALS => encode_event_vitals(
                            (ev.b >> 16) as u16,
                            ev.b as u16,
                            (ev.c >> 16) as u16,
                            ev.c as u16,
                            &mut self.ev_buf,
                        ),
                        EV_CONSUMED => {
                            encode_event_consumed((ev.b >> 16) as u16, ev.b as u8, &mut self.ev_buf)
                        }
                        EV_DRANK => match (ev.b >> 16) as u16 {
                            sim_core::survival::DRANK_FILL => protocol::encode_event_vessel(
                                false,
                                ev.b as u16 != 0,
                                0,
                                0,
                                &mut self.ev_buf,
                            ),
                            sim_core::survival::DRANK_POUR => protocol::encode_event_vessel(
                                true,
                                ev.c & sim_core::survival::POURED_SALT != 0,
                                ev.b as u16,
                                ev.c as u16,
                                &mut self.ev_buf,
                            ),
                            _ => encode_event_drank(ev.b as u16, ev.c as u16, &mut self.ev_buf),
                        },
                        _ => {
                            // NOW.md §5b: the wire field is four bits and
                            // the reason domain is 1..=REFUSE_C_MAX — the
                            // encoder bounds zero and the width, so a
                            // forged 4..=15 would cross intact. The sim
                            // can never mean one; refuse it into the same
                            // counter the encoder's own range check uses.
                            if !(1..=REFUSE_C_MAX).contains(&ev.b) {
                                ShardStats::bump(&stats.encode_range_errors);
                                continue;
                            }
                            encode_event_consume_refused(ev.b as u8, &mut self.ev_buf)
                        }
                    };
                    match enc {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_HURT => {
                    // The victim's own fact, so the audience is `a` for
                    // `EV_HIT`'s reason read from the other end: this is the
                    // one message in a fight addressed to the person being
                    // hit. Not AOI-filtered and not broadcast — a bystander
                    // flinch is the fan-out `DECISIONS.md` §open
                    // ("attacker-side flinch v0") refuses, and this is one
                    // packet to one slot.
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    // The sector is sim-made and the encoder range-checks it
                    // anyway; a widened `HURT_SECTORS` that outgrew the field
                    // lands here as a counted encode error rather than as a
                    // marker pointing the wrong way.
                    let head = ev.c & sim_core::world::HURT_HEAD != 0;
                    match encode_event_hurt(ev.b as u8, ev.c as u16, head, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_HIT | EV_HEALTH => {
                    // Both are own-facts and the audience is the same
                    // shape: the hit goes to the hand that landed it, the
                    // health to the body that took it. A client that
                    // misses either is not left holding half a truth —
                    // health is absolute, so the next one repairs it, and
                    // a hitmarker is cosmetic.
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    let enc = if ev.code == EV_HIT {
                        // `c` is packed since v58: the rung above the
                        // damage. Unpacked here rather than on the wire so
                        // the encoder takes a `Part` and cannot be handed
                        // a fourth rung by a caller doing its own shifting.
                        encode_event_hit(
                            ev.b,
                            sim_core::world::hit_part(ev.c),
                            sim_core::world::hit_damage(ev.c),
                            &mut self.ev_buf,
                        )
                    } else {
                        encode_event_health(ev.b as u16, ev.c as u16, &mut self.ev_buf)
                    };
                    match enc {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_DEATH => {
                    // Broadcast, like a door: a death is a world fact, and
                    // it is what a kill feed is made of. Not AOI'd — the
                    // reference frames' feed reports kills nobody saw.
                    //
                    // Cause, weapon and range are read off the victim's own
                    // record rather than carried on the event, exactly as a
                    // bag's position is read out of the backpack store: the
                    // sim's three event fields are spent, and the corpse is
                    // still in its slot because the death screen is waiting
                    // on it (world.rs `die`). A victim who is somehow gone
                    // is still worth a feed line, so the fallback is the
                    // world's own cause and no weapon — never a dropped
                    // death.
                    // **The victim's own bags go first, on the same
                    // ordered stream** (bag choice v0, wire v43). The
                    // death screen shapes itself around this list — two
                    // rows and a map with a bag on it, or one row and the
                    // beach — so it has to be in hand by the time `Death`
                    // raises the screen. The event lane is reliable and
                    // ordered, so "before" here is a guarantee and not a
                    // race.
                    //
                    // A death is not the only moment this is sent (the
                    // drip also sends it at a join, after a resync and on
                    // the tick one of the owner's bags is placed or taken
                    // down — `owe_bags_if_bag`), but it is the one that
                    // must not wait for the drip, for the ordering above.
                    // Every send is event-driven, never a per-tick scan of
                    // `MAX_DEPLOYS` per client. What that costs is a
                    // `ready` bit that ages while a player sits on the
                    // screen — a cooldown lapses on a clock nothing
                    // announces. `own_bags`' doc states it; the fallback
                    // is the sim's own (ask for a bag that is not ready,
                    // get a beach, and be told so).
                    if let Some(slot) = self.client_slot_of(ev.a) {
                        let mut anchors = [BagAnchor::default(); BAG_CAP];
                        let n = self.world.deploys.own_bags(
                            &self.world.deploy,
                            ev.a,
                            self.world.tick,
                            &mut anchors,
                        );
                        match encode_event_bags(&anchors[..n], &mut self.ev_buf) {
                            Ok(len) => {
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                            Err(_) => ShardStats::bump(&stats.encode_range_errors),
                        }
                    }
                    // The life's length rides the same read: the corpse
                    // keeps `born` and `died` (`World::die`), so "alive for"
                    // is the sim's clock and not a guess the client could
                    // make.
                    let corpse =
                        Self::world_slot_of(&self.world, ev.a).map(|w| self.world.players[w]);
                    let (cause, item, range_cm, alive_s) = corpse
                        .map(|p| {
                            (
                                p.death_cause,
                                p.death_item,
                                p.death_range_cm,
                                p.alive_s().unwrap_or(0),
                            )
                        })
                        .unwrap_or((DEATH_BY_CLOCK, NO_ITEM, 0, 0));
                    // **Where it fell goes to the victim alone, ahead of the
                    // broadcast** (v116): the death screen centres its map
                    // on it the frame `Death` raises the screen, for the
                    // bags' reason above. The kill feed never carries it.
                    // Seats watching the victim hear it from the drip.
                    if let (Some(slot), Some(p)) = (self.client_slot_of(ev.a), corpse) {
                        match encode_event_death_mark(p.death_at, &mut self.ev_buf) {
                            Ok(len) => {
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    self.clients[slot].last_death_mark = Some(p.death_at);
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                            Err(_) => ShardStats::bump(&stats.encode_range_errors),
                        }
                    }
                    match encode_event_death(
                        ev.a,
                        ev.b,
                        cause,
                        item,
                        range_cm,
                        alive_s,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    // Nothing re-derives a death: it is an
                                    // instant, not a state. The resync
                                    // still costs nothing and repairs
                                    // whatever else that client lost.
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_BAG_DROPPED => {
                    // Broadcast, like a placement: a bag on the ground is
                    // a world fact, and unlike the death that made it, it
                    // is a thing that stays. Position is read out of the
                    // store at encode — the event carries identity only,
                    // the same shape the hearth's stock ack takes.
                    let Some(rec) = self.world.backpacks.find(ev.a) else {
                        continue; // looted or despawned inside the same tick
                    };
                    let bag = WireBag::of(rec);
                    // `interest::bag_in_interest`, unpacked so the store
                    // borrow ends here.
                    let (owner, at) = (rec.owner, interest::body_cm(rec.qx, rec.qz));
                    match encode_event_bag_dropped(&bag, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                let c = &self.clients[slot];
                                if !c.connected {
                                    continue;
                                }
                                // Aimed like a placement, with the bag
                                // walk's predicate: the owner always hears
                                // its own bag drop (the client's `own_bag`
                                // join keys on this very event), and a
                                // stranger 400 m off does not.
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.bag_events_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    // The bag walk re-derives it.
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_RESPAWN => {
                    // Own-fact, `EV_HEALTH`'s audience and posture: the one
                    // body that woke is the only one this concerns, and the
                    // world already learns where it stands from the next
                    // snapshot. What this closes is the death screen, so a
                    // client that missed it would sit behind an overlay
                    // over a world it can see — which is why the client
                    // also drops the screen on any own-position snapshot it
                    // cannot reconcile with a corpse (`client-core`).
                    //
                    // A wake on a bag spends it: its cooldown starts now,
                    // so the list's `ready` bit is stale from this tick and
                    // the drip owes the owner (and their seats) a fresh one.
                    if ev.b != 0 {
                        self.owe_bags(ev.a);
                    }
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    match encode_event_respawn(ev.b != 0, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                // Progress is a diff against authoritative state in drip_client,
                // including zero after a release. A lost event must not leave
                // a participant's countdown suspended forever.
                EV_ASSIST => {}
                EV_WOUNDED | EV_RECOVERED => {
                    // Own-fact, `EV_RESPAWN`'s audience and its posture
                    // (wounded v0): the one body on the ground is the only
                    // one this concerns — everyone else reads the `wounded`
                    // bit off the snapshot — and what it closes or opens
                    // is not a screen but a clock on the HUD. The sim's
                    // fields are `u32`; the clock is under 1,500 and the
                    // odds under 1,000, so the narrowing cannot truncate,
                    // and the encoder refuses odds past the unit anyway.
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    let enc = if ev.code == EV_WOUNDED {
                        encode_event_wounded(ev.b as u16, ev.c as u16, &mut self.ev_buf)
                    } else {
                        encode_event_recovered(ev.b as u16, ev.c as u16, &mut self.ev_buf)
                    };
                    match enc {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_HEALED => {
                    // To its two players and nobody else: the one healed
                    // reads who healed them and with what, the healer whom
                    // (their spend is `EV_CONSUMED`). A lost one is a line
                    // never drawn — the hp bar still moves — so the resync
                    // is all it owes.
                    let len = match protocol::encode_event_healed(
                        ev.b,
                        ev.a,
                        ev.c as u16,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => len,
                        Err(_) => {
                            ShardStats::bump(&stats.encode_range_errors);
                            continue;
                        }
                    };
                    for who in [ev.a, ev.b] {
                        let Some(slot) = self.client_slot_of(who) else {
                            continue; // that player left this tick
                        };
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            self.clients[slot].ev_resync();
                            ShardStats::bump(&stats.ev_resyncs);
                        }
                    }
                }
                EV_BAG_GIVEN => {
                    // A bag changed hands: both owners' lists moved, so the
                    // drip owes each of them (and their seats) the whole
                    // list again — the giver's map loses the bed and the
                    // receiver's death screen gains it.
                    self.owe_bags(ev.a);
                    self.owe_bags(ev.b);
                    // And the receiver is told who gave it, own-fact: the
                    // list alone shows a bed and not a friend. Asleep or
                    // away there is no client to tell; the list is theirs
                    // at the next join either way.
                    let Some(slot) = self.client_slot_of(ev.b) else {
                        continue;
                    };
                    match protocol::encode_event_bag_given(ev.a, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_MOVED | EV_MOVE_REFUSED => {
                    // Own-fact, `EV_RESPAWN`'s audience: a move inside your
                    // own inventory is nobody else's business, and a move
                    // into a bag is already visible to everyone else as the
                    // bag's own sync. What rides here is the *reconcile* —
                    // the sender predicted this drag and is waiting to be
                    // told to keep it or roll it back — so it goes to the
                    // one client that predicted it and to no one else.
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // that player left this tick
                    };
                    // `inventory::addr`'s pack, unpacked. The sim and the
                    // wire agree on the order (from kind, from slot, to
                    // kind, to slot) and `test_event_roles` holds the sim
                    // half of that agreement to the sentence in `world.rs`.
                    let (kind_a, slot_a, kind_b, slot_b) = if ev.code == EV_MOVED {
                        addr_parts(ev.b)
                    } else {
                        addr_parts(ev.c)
                    };
                    let encoded = if ev.code == EV_MOVED {
                        encode_event_moved(
                            kind_a,
                            slot_a,
                            kind_b,
                            slot_b,
                            (ev.c >> 16) as u16,
                            ev.c as u16,
                            &mut self.ev_buf,
                        )
                    } else {
                        encode_event_move_refused(
                            ev.b as u8,
                            kind_a,
                            slot_a,
                            kind_b,
                            slot_b,
                            &mut self.ev_buf,
                        )
                    };
                    match encoded {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_BAG_REMOVED => {
                    // NOW.md §5b: the wire field is two bits and the
                    // reason domain tops out at BAG_GONE_MAX. Since the
                    // §5b decode pass the encoder bounds the DOMAIN too
                    // (`encode_event_bag_removed` refuses `why == 3`), so
                    // this pump check is the belt to that suspender, into
                    // the same counter the encoder's own range check uses.
                    // The arm no longer moves any walk state (the cursor
                    // reset it once guarded is gone, below), so all it
                    // spares is the encode; the unit test
                    // `bag_removed_refuses_the_reason_the_sim_cannot_mean`
                    // pins both.
                    if ev.b > BAG_GONE_MAX {
                        ShardStats::bump(&stats.encode_range_errors);
                        continue;
                    }
                    // Broadcast to everyone, unfiltered (an absence is the
                    // one thing no walk re-derives), and **no walk restart**
                    // — the bag walk reads tail-down, so the entry the
                    // swap-remove moved is one it already sent
                    // (`drip_client`). Unlike a piece's removal this one
                    // names no place to aim at (`held_tiles`): the bag is
                    // gone from the store and the event is its id, which
                    // says where only to a client that was told the bag.
                    match encode_event_bag_removed(ev.a, ev.b as u8, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_DOOR => {
                    // Aimed like the placement that put the door there
                    // (`EV_DEPLOY_PLACED`'s predicate, owner exempt). A
                    // client that walked away keeps its stale record, and
                    // that is safe by the re-arm argument: to come back
                    // inside `AOI_ENTER` it must move past the re-arm
                    // distance, the re-arm re-walks everything in range,
                    // and a walk record overwrites the door's open and lock
                    // bits (`DeploySet::insert`, `seal_for`) before the
                    // player can reach it.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let (level, loc) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8);
                    // Where the door is: a door in a doorway the grid
                    // cannot name is addressed by the doorway's spelled id,
                    // no place at all (`interest::deploy_cell`).
                    let rec = self.world.deploys.find(cx, cz, level, loc).copied();
                    let owner = rec.map_or(0, |d| d.owner);
                    let (acx, acz) =
                        rec.map_or((cx, cz), |d| interest::deploy_cell(&d, &self.world.pieces));
                    let at = interest::cell_cm(acx, acz);
                    let (open, locked) = (ev.b & 1 != 0, ev.b & 2 != 0);
                    let has_lock = ev.b & 4 != 0;
                    // Which kind of lock, off the store at encode (v120):
                    // the sim's event carries only the three bits.
                    let keyed = has_lock && self.world.deploys.lock_keyed(cx, cz, level, loc);
                    match encode_event_door(
                        cx,
                        cz,
                        level,
                        loc,
                        open,
                        locked,
                        has_lock,
                        keyed,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                let c = &self.clients[slot];
                                if !c.connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.deploy_events_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_KNOCK => {
                    // A knock reaches the **neighbourhood**, which is what
                    // the reference means by it (`DOORS.md` §4): the one
                    // channel a locked-out player has to the person
                    // inside. The point of the event is still that
                    // somebody *other* than the sender hears it.
                    //
                    // ⚠ **This paragraph used to argue against filtering
                    // and the argument did not survive its own radius.**
                    // It said AOI'ing would silence "a defender asleep on
                    // the far side of their own base" — but the band is
                    // `PIECE_INTEREST_CM`, 208 m, and a base spans tens of
                    // metres, so that defender is four to seven times
                    // inside it. What the unfiltered version actually did
                    // was toast *"knock knock"* on every screen on the
                    // island for every knock anywhere on it — `hud.rs`
                    // says the quiet part, that it fires "for a door
                    // across the base as readily as the one in front of
                    // you", and there is no owner check anywhere to stop
                    // it at your own base's edge.
                    //
                    // A knock is an instant, so this filter needs no
                    // argument. `EV_DOOR` and `EV_OVEN` beside it are
                    // *state* on records a client keeps once told, and
                    // filtering those is safe only by the re-arm argument
                    // `EV_DOOR` gives: a walk restates the state before the
                    // player is back in range of it.
                    //
                    // **Still open and the operator's**: whether the OWNER
                    // should hear their own door knocked from anywhere on
                    // the island. That is a game question, not a routing
                    // one, and nothing here has an owner check to hang it
                    // on. `NOW.md` §0fan.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let (level, loc) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8);
                    // `EV_DOOR`'s reading of where the door is.
                    let (acx, acz) = self
                        .world
                        .deploys
                        .find(cx, cz, level, loc)
                        .map_or((cx, cz), |d| interest::deploy_cell(d, &self.world.pieces));
                    let at = interest::cell_cm(acx, acz);
                    match encode_event_knock(cx, cz, level, loc, ev.c, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.point_event_visible(slot, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_OVEN => {
                    // A lit fire is a world fact and is visible from
                    // outside the base it is in, so it is aimed exactly as
                    // a door's state is (`EV_DOOR`'s predicate and its
                    // re-arm argument, owner exempt) — not broadcast, which
                    // was every furnace struck on the island, with the
                    // striker's id, on every screen. The burn state does
                    // not ride on `DeployRec` (`oven.rs`), so the deploy
                    // walk restates it after each batch for every converter
                    // in it: a joiner, a resync or a re-arm sees it as it is.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let level = (ev.b >> 16) as u8;
                    let loc = (ev.b >> 8) as u8;
                    let lit = ev.b & 1 != 0;
                    let rec = self.world.deploys.find(cx, cz, level, loc).copied();
                    let owner = rec.map_or(0, |d| d.owner);
                    let (acx, acz) =
                        rec.map_or((cx, cz), |d| interest::deploy_cell(&d, &self.world.pieces));
                    let at = interest::cell_cm(acx, acz);
                    // The presser hears its own id; everyone else hears that
                    // a hand did it (`OVEN_BY_SOMEONE`), which is all the
                    // client asks of `by`.
                    let by = ev.c;
                    let mut own = [0u8; 32];
                    let own_len = if by != 0 {
                        match encode_event_oven(cx, cz, level, loc, lit, by, &mut own) {
                            Ok(n) => n,
                            Err(_) => {
                                ShardStats::bump(&stats.encode_range_errors);
                                continue;
                            }
                        }
                    } else {
                        0
                    };
                    let shown = if by != 0 { OVEN_BY_SOMEONE } else { 0 };
                    match encode_event_oven(cx, cz, level, loc, lit, shown, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.deploy_events_skipped);
                                    continue;
                                }
                                let bytes = if by != 0 && self.clients[slot].id == by {
                                    &own[..own_len]
                                } else {
                                    &self.ev_buf[..len]
                                };
                                if send(Lane::Event, slot, bytes) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_WIRE => {
                    // A wire laid or a part's taken up (`power.rs`): a world
                    // fact aimed as a fire's flame is, at the clients that
                    // hold the part it leaves (owner exempt).
                    let (cx, cz, level, loc) = sim_core::deploy::box_addr(ev.a);
                    let rec = self.world.deploys.find(cx, cz, level, loc).copied();
                    let owner = rec.map_or(0, |d| d.owner);
                    let (acx, acz) =
                        rec.map_or((cx, cz), |d| interest::deploy_cell(&d, &self.world.pieces));
                    let at = interest::cell_cm(acx, acz);
                    let set = ev.c >> 16 & 1 != 0;
                    let (out, inp) = ((ev.c >> 8) as u8, ev.c as u8);
                    let (to, out, inp) = if set { (ev.b, out, inp) } else { (0, 0, 0) };
                    match protocol::encode_event_wire(ev.a, to, out, inp, set, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.deploy_events_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_PLANT => {
                    // Farming v2: the record as it stands at drain, found
                    // by the index hint (verified by id) or by a scan. A
                    // plant gone again this tick has its own EV_PLANT_GONE.
                    let entries = self.world.farm.entries();
                    let rec = match entries.get(ev.c as usize) {
                        Some(r) if r.id == ev.a => Some(*r),
                        _ => self.world.farm.index_of_id(ev.a).map(|i| entries[i]),
                    };
                    let Some(rec) = rec else {
                        continue;
                    };
                    let wp = protocol::WirePlant::of(&rec, &self.world.cook.farm);
                    let at = interest::body_cm(rec.qx, rec.qz);
                    match protocol::encode_event_plant(&wp, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                let c = &self.clients[slot];
                                if !c.connected {
                                    continue;
                                }
                                // The plant walk's predicate (owner
                                // exempt), against the same anchor: a
                                // stage turned after a client's walk can
                                // only reach it here.
                                if !self.owned_event_visible(slot, rec.owner, at) {
                                    ShardStats::bump(&stats.plant_events_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    // The plant walk re-derives it.
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_PLANT_GONE => {
                    // Broadcast, so a removal never leaves a ghost on a
                    // client the upsert was filtered from.
                    match protocol::encode_event_plant_gone(ev.a, ev.b as u8, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SHOT => {
                    // Broadcast **to the interest set**, `EV_SWING`'s
                    // posture and — after this was checked rather than
                    // assumed — its reason too. A client that misses one
                    // loses a tracer and nothing else: the arrow itself is
                    // the sim's, and the hit arrives on its own events
                    // whether the shot was drawn or not.
                    //
                    // **The obvious objection is that a projectile
                    // travels**, so unlike a swing it could matter to
                    // somebody who cannot see the hand that loosed it. It
                    // does not, for two independent reasons, and the first
                    // alone is sufficient. `render/tracer.rs` already
                    // refuses a shot whose shooter it holds no body for —
                    // *"Nothing to hang it on, so it is dropped rather
                    // than drawn from the origin"* — and that is the same
                    // set this filter reads, so nothing that was ever
                    // drawn stops being drawn. And the arithmetic agrees:
                    // the longest reach in `content/weapons.toml`, the
                    // crossbow's metal arrow lobbed (`v²/g`, 151 m), is
                    // inside an `AOI_ENTER_CM` of 176 m, so a shot from
                    // outside a client's interest cannot land a projectile
                    // within 25 m of it on flat ground.
                    // `content/tests/content.rs` gates that second reason,
                    // because it is a relationship between a content
                    // number and a limit and nothing else was holding it.
                    // A gun's round puts its fine pitch in the top byte.
                    let (yaw, pitch, fine) =
                        ((ev.b >> 8) as u16, ev.b as u8, (ev.b >> 24) as u8 as i8);
                    let (speed, drop) = ((ev.c >> 16) as u16, ev.c as u16);
                    let sh = Self::world_slot_of(&self.world, ev.a);
                    // A gun is heard past the interest set (v113): out to
                    // `GUN_REPORT_CM` a client that holds no body for the
                    // shooter is told a gun went off, and where (snapped,
                    // past the class-S radius: `ShardCore::reports`). A
                    // silenced one is not (`world::SHOT_QUIET`).
                    let report = match sh {
                        Some(w)
                            if protocol::shot_is_gun(speed, drop)
                                && !protocol::shot_is_quiet(speed, drop)
                                && self.world.tick >= self.report_from[w] =>
                        {
                            self.report_from[w] = self.world.tick + GUN_REPORT_TICKS;
                            let b = self.world.players[w].body;
                            Self::reports(REPORT_GUN, b.qx, b.qy, b.qz)
                        }
                        _ => None,
                    };
                    match encode_event_shot(ev.a, yaw, pitch, fine, speed, drop, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.body_event_visible(slot, ev.a, sh) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    if let Some(r) = report.as_ref() {
                                        if self.send_report(slot, r, GUN_REPORT_CM, send) {
                                            ShardStats::bump(&stats.ev_sent);
                                        }
                                    }
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SENTRY_LOCK => {
                    // A town sentry's or a player turret's lock-on beep, to
                    // the clients that have the gun in interest — the target
                    // always among them, since it stands within the gun's
                    // reach. Not a whole-population fan-in
                    // (`BODY_BROADCAST_ARMS`): each gun locks at most once a
                    // look.
                    match protocol::encode_event_sentry_lock(ev.a, ev.b, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.roster_event_visible(slot, ev.a) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SWING => {
                    // Broadcast **to the interest set**, which is the whole
                    // of the routing: an arm that moved is a fact about a
                    // body other people are drawing, so the audience is
                    // exactly the clients drawing that body.
                    // `body_event_visible` states the three pass-throughs;
                    // the filter is legitimate here — where
                    // `EV_PIECE_REMOVED`'s refuses one — because a swing is
                    // an instant and leaves no residue to be wrong about.
                    // `EV_HIT`'s arm below sends to one slot and drops field
                    // `a` at encode; copy that here and the feature is a
                    // body standing still for everybody, with every other
                    // gate green — which is why `gather_wire.rs`'s
                    // `a_swing_reaches_every_client_not_just_the_swinger`
                    // exists. (That citation named a `swing_wire.rs` that was
                    // never written, for one commit: the exact dead-citation
                    // class `CLAUDE.md` says to `ls` before writing.)
                    //
                    // ⚠ **This paragraph used to say the opposite of the
                    // code.** It claimed the swing went to everyone EXCEPT
                    // the hand that swung; the loop had no such skip and a
                    // named gate pinned the copy. The copy stays — it is one
                    // message per event, not one per client, and the client
                    // discards it by itself (`bodies::stream` skips
                    // `core.player_id`) — and the sentence is now the one
                    // the code implements.
                    //
                    // ⚠ **What this does NOT bound.** Post-filter peak
                    // fan-in per client is `AOI_RANK_EXIT`. Co-located
                    // swingers — a raid, i.e. the case where everyone
                    // swings at once — are all inside each other's
                    // interest, so the filter is a no-op there by
                    // construction. It buys the dispersed shard, which is
                    // every other minute of play.
                    //
                    // This arm is one of `BODY_BROADCAST_ARMS`, and that
                    // count is what `EVENT_RING_CAP` is sized from — it
                    // was equal to a single band until `EV_SHOT` became
                    // the second such arm at wire v54 and overflowed it.
                    let sw = Self::world_slot_of(&self.world, ev.a);
                    match encode_event_swing(ev.a, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.body_event_visible(slot, ev.a, sw) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_HOWL => {
                    // A pack call, to the clients drawing the animal that
                    // made it: the roster's own interest set (`m_interest`),
                    // which is the audience a snapshot of that animal has.
                    // Before a client's interest has settled it hears every
                    // howl, the fail-open every broadcast arm here takes.
                    let Some(s) = mob::slot_of_id(ev.a) else {
                        ShardStats::bump(&stats.encode_range_errors);
                        continue;
                    };
                    match protocol::encode_event_howl(ev.a, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if self.interest_settled(slot) && !self.clients[slot].m_interest[s]
                                {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_IMPACT => {
                    // Broadcast, `EV_SHOT`'s posture one arm up and for a
                    // longer reason: a shot is a world fact for as long as
                    // it is in the air, and the mark it leaves is one for
                    // as long as anybody walks past it.
                    //
                    // **`c` is read back signed and that is the whole
                    // subtlety here.** The sim packs `qy as u32` — the
                    // two's-complement bit pattern of a coordinate that
                    // goes negative below datum — so `ev.c as i32` is the
                    // reinterpretation that undoes it. Reading it
                    // unsigned would put every riverbed impact 42,000 km
                    // up and the encoder would refuse it, which is the
                    // failure being loud rather than wrong; `a`'s cell is
                    // plain because the island starts at zero.
                    let (surf, kind, qx) = sim_core::world::impact_parts(ev.a);
                    let qz = ev.b as i32;
                    let qy = ev.c as i32;
                    // Filtered on the **point**, not on a body — see
                    // `point_event_visible`. A mark is the one thing in
                    // this arm's family a client can place without holding
                    // anything, so this filter removes a decal that would
                    // otherwise have been spawned, and it is worth it: the
                    // pool is fixed and evicts, so a sub-pixel impact past
                    // the band takes a slot from a mark at the player's
                    // feet.
                    let at = interest::body_cm(qx, qz);
                    // A blast is heard far past the interest set (v113),
                    // the reference's map-wide explosion at this island's
                    // scale: out to `BLAST_REPORT_CM`, snapped past the
                    // class-S radius (`ShardCore::reports`).
                    let report = (kind == sim_core::ranged::IMPACT_BLAST)
                        .then(|| Self::reports(REPORT_BLAST, qx, qy, qz))
                        .flatten();
                    match encode_event_impact(qx, qy, qz, surf, kind, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.point_event_visible(slot, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    if let Some(r) = report.as_ref() {
                                        if self.send_report(slot, r, BLAST_REPORT_CM, send) {
                                            ShardStats::bump(&stats.ev_sent);
                                        }
                                    }
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_AUTH => {
                    // The opposite posture, one event apart: a grant is
                    // true of exactly one player, so it goes to that
                    // player and to nobody else. A broadcast here would
                    // publish a base's access list to the shard.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let (level, loc) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8);
                    let grant = ev.b as u8;
                    // The keypad's beep is the exception, and it carries
                    // none of the grant: whoever stands near hears a code
                    // go in, as they would see the door open after it.
                    if grant != sim_core::lock::GRANT_NONE {
                        self.hear(ev.c, DEED_KEYPAD, NO_ITEM);
                    }
                    let Some(slot) = self.client_slot_of(ev.c) else {
                        continue;
                    };
                    match encode_event_auth(cx, cz, level, loc, grant, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                self.clients[slot].ev_resync();
                                ShardStats::bump(&stats.ev_resyncs);
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_STRUCT_HIT => {
                    ShardStats::bump(&stats.struct_hits);
                    // The crew hears of it on the companion, killing blow
                    // included.
                    self.note_raid(
                        (ev.a >> 16) as u16,
                        ev.a as u16,
                        (ev.b >> 16) as u8,
                        (ev.b >> 8) as u8,
                    );
                    // A structure still standing after a raid swing: the
                    // address, what it took, what is left. Aimed like a
                    // placement — the wall is a world fact, and anyone in
                    // earshot of the base should see it come apart, while a
                    // raid 500 m off is nobody's radar. The hp it restates
                    // is restated again by the walk a re-arm runs (`EV_DOOR`'s
                    // argument). No sync walk moves: nothing left the store.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let deploy = ev.b & STRUCT_DEPLOY_BIT != 0;
                    let (level, loc, row) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8, ev.b as u8);
                    let (damage, left) = ((ev.c >> 16) as u16, ev.c as u16);
                    // The killing blow: the sim announces it (the raid gates
                    // count it), and the removal right behind it is what the
                    // wire says. The encoder refuses a zero-hp hit by
                    // design, so sending it only counted a range error per
                    // structure destroyed.
                    if left == 0 {
                        continue;
                    }
                    let Some((owner, at)) = self.struct_at(deploy, cx, cz, level, loc) else {
                        continue;
                    };
                    match encode_event_struct_hit(
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                        row,
                        damage,
                        left,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_PIECE_REPAIRED => {
                    // The mirror of the arm above, unpacked with the same
                    // shifts because the sim packs it the same way, and
                    // aimed for the same reason: a wall coming back up is
                    // news to the person outside it, not only to the person
                    // who paid. No sync walk moves — the address held this
                    // row before and holds it after.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let deploy = ev.b & STRUCT_DEPLOY_BIT != 0;
                    let (level, loc, row) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8, ev.b as u8);
                    let (healed, hp) = ((ev.c >> 16) as u16, ev.c as u16);
                    let Some((owner, at)) = self.struct_at(deploy, cx, cz, level, loc) else {
                        continue;
                    };
                    match encode_event_piece_repaired(
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                        row,
                        healed,
                        hp,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_CHARGE_PLACED => {
                    ShardStats::bump(&stats.charges_armed);
                    // `EV_PIECE_REPAIRED`'s arm, unpacked with the same
                    // shifts because the sim packs the address the same
                    // way. Aimed at everyone near, and here that is not
                    // merely the cheaper choice — a burning fuse is the one
                    // piece of news the *defender* needs more than the
                    // actor, and unicasting it to the raider would be a raid
                    // nobody can answer; a defender at the base is inside
                    // the radius, and the owner of a charged deployable is
                    // told from anywhere. No sync walk moves: a charge is
                    // not in either store, so the address holds what it held.
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let deploy = ev.b & STRUCT_DEPLOY_BIT != 0;
                    let (level, loc, row) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8, ev.b as u8);
                    let fuse = ev.c as u16;
                    let Some((owner, at)) = self.struct_at(deploy, cx, cz, level, loc) else {
                        continue;
                    };
                    match encode_event_charge_placed(
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                        row,
                        fuse,
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.owned_event_visible(slot, owner, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_FIRE => {
                    // A fire hurts whoever walks into it, so every client
                    // that could walk there should know where one burns —
                    // and until when, so it can put it out. Aimed at the
                    // point, not broadcast: a client can walk nowhere it is
                    // not first re-armed for, and a re-arm owes it the fires
                    // in its new range (`fires_owed`). A douse missed from
                    // afar leaves a fire drawn until its own `until`.
                    let (ticks, qx) = sim_core::world::fire_parts(ev.a);
                    let (qz, qy) = (ev.b as i32, ev.c as i32);
                    let until = (self.world.tick as u32).wrapping_add(u32::from(ticks));
                    let at = interest::body_cm(qx, qz);
                    match encode_event_fire(qx, qy, qz, until, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.point_event_visible(slot, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_PIECE_REMOVED | EV_DEPLOY_REMOVED => {
                    let piece = ev.code == EV_PIECE_REMOVED;
                    if !piece {
                        self.owe_bags_if_bag(ev.c, ev.b as u8);
                    }
                    let (cx, cz) = ((ev.a >> 16) as u16, ev.a as u16);
                    let (level, loc) = ((ev.b >> 16) as u8, (ev.b >> 8) as u8);
                    // The cell the walks and placements marked it at: its
                    // own, or for an address that spells an id, the cell of
                    // the piece it names while that still stands (a door
                    // taken out of a freeform doorway). A spelled id whose
                    // piece is gone names no place, so it still goes to
                    // everyone — an id says nothing about where.
                    let tile = match sim_core::build::spelled_id(cx, cz, level, loc) {
                        None => Some((cx, cz)),
                        Some(_) => self
                            .world
                            .pieces
                            .find(cx, cz, level, loc)
                            .map(|r| (r.cx, r.cz)),
                    };
                    // A shop told to clients far from it (`shops_told`) goes
                    // from every map at once.
                    let key = sim_core::deploy::box_key(cx, cz, level, loc);
                    let shop = (!piece)
                        .then(|| self.shops_told.iter().position(|&k| k == key))
                        .flatten()
                        .map(|i| self.shops_told.swap_remove(i))
                        .is_some();
                    match encode_event_removed(piece, cx, cz, level, loc, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                // An owner's own deployable reaches it by id:
                                // its walks send it those from anywhere and
                                // mark no tile for them (`drip_client`).
                                // `drop_deploy` names the owner in `c`.
                                let own = !piece && ev.c == self.clients[slot].id;
                                if !own
                                    && !shop
                                    && tile
                                        .is_some_and(|(x, z)| !self.clients[slot].holds_tile(x, z))
                                {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                // **No walk restarts here any more**, piece
                                // or deployable (`NOW.md` §0n1 item 2). A
                                // restart is correct under the store's
                                // swap-remove and its *cost* is unbounded:
                                // a full walk is `store_len / batch` ticks,
                                // and removals arriving faster than that
                                // walk a client back to zero indefinitely —
                                // a raid or a decay sweep clears that bar
                                // easily, and the client-side symptom, a
                                // world that never finishes arriving, does
                                // not read as a network problem
                                // (`reference/NETWORK.md` §9.2.1). Both
                                // walks read their store from the tail down
                                // instead, where the entry a swap-remove
                                // moves is always one already sent, so a
                                // removal costs them nothing and each
                                // clamps its own cursor where it reads it
                                // (`drip_client` carries the argument).
                                //
                                // **A removal is not aimed at the anchor, it
                                // is aimed at what the client may hold**
                                // (`held_tiles`). A placement a client is
                                // not told about costs it nothing — it has
                                // no record to be wrong about — but a
                                // removal it is not told about is a wall
                                // that stands in its world forever, because
                                // nothing re-derives an absence: the walk
                                // sends what IS there and has no way to say
                                // what stopped being. So the test is not
                                // "is it near" but "was it ever told about
                                // this tile": a superset (a no-op removal)
                                // is safe, and a client 500 m from a raid it
                                // never saw is not handed every wall that
                                // falls in it — the killing blow is the one
                                // `EV_STRUCT_HIT` never says.
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_STOCK => {
                    let Some(slot) = self.client_slot_of(ev.a) else {
                        continue; // feeder left this tick
                    };
                    let (cx, cz) = ((ev.b >> 16) as u16, ev.b as u16);
                    let level = ev.c as u8;
                    let Some(hi) = self
                        .world
                        .deploys
                        .hearths()
                        .iter()
                        .position(|h| h.cx == cx && h.cz == cz && h.level == level)
                    else {
                        continue; // hearth decayed in the same tick
                    };
                    let hr = self.world.deploys.hearths()[hi];
                    // Only the crew reads the stock and the bill. To anyone
                    // else they are the base's decay clock, which a stranger
                    // would otherwise read for the price of one plank fed
                    // (the feed itself still lands: a gift is not a grief).
                    if !hr.crew.contains(ev.a) {
                        continue;
                    }
                    if let Some(len) = self.encode_stock(hi, stats) {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            self.clients[slot].stock_hearth = Some((cx, cz, level));
                        } else {
                            // The next feed re-announces; cosmetic.
                            self.clients[slot].ev_resync();
                            ShardStats::bump(&stats.ev_resyncs);
                        }
                    }
                }
                EV_NODE_STAGE => {
                    // Aimed at the node, like the harvest below: a swing
                    // that wears ore is somebody standing at it.
                    let cell = [((ev.a >> 16) as u16, ev.a as u16, ev.b as u8)];
                    let at = interest::scatter_cell_cm(cell[0].0, cell[0].1);
                    match protocol::encode_event_node_stage(true, &cell, &mut self.ev_buf) {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if !self.point_event_visible(slot, at) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                EV_SLOT_HARVESTED | EV_SLOT_RESPAWNED | EV_STUMP_GRUBBED => {
                    let cx = (ev.a >> 16) as u16;
                    let cz = ev.a as u16;
                    // A tree comes back as a sapling (tree growth v0): `c`
                    // says so and `b` is the tick it is grown by.
                    let encoded = if ev.code == EV_SLOT_HARVESTED {
                        encode_event_slot_change(true, cx, cz, &mut self.ev_buf)
                    } else if ev.code == EV_STUMP_GRUBBED {
                        protocol::encode_event_stump_grubbed(cx, cz, &mut self.ev_buf)
                    } else {
                        protocol::encode_event_slot_respawned(
                            cx,
                            cz,
                            (ev.c != 0).then_some(ev.b),
                            &mut self.ev_buf,
                        )
                    };
                    // A harvest and a grub are somebody's hands at the node,
                    // so they are aimed at it: a map-wide feed of them was a
                    // gatherer radar. The harvested walk restarts on every
                    // re-arm and restates both before a client is back in
                    // range (`EV_DOOR`'s argument). A respawn stays
                    // broadcast: it is the clock's, not a hand's, and it is
                    // the absence a re-arm's walk cannot say (it re-sends
                    // what is harvested, never what stopped being), so a
                    // stump a client holds would stand until a resync.
                    let aimed =
                        (ev.code != EV_SLOT_RESPAWNED).then(|| interest::scatter_cell_cm(cx, cz));
                    match encoded {
                        Ok(len) => {
                            for slot in 0..MAX_PLAYERS {
                                if !self.clients[slot].connected {
                                    continue;
                                }
                                if aimed.is_some_and(|at| !self.point_event_visible(slot, at)) {
                                    ShardStats::bump(&stats.ev_interest_skipped);
                                    continue;
                                }
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                } else {
                                    self.clients[slot].ev_resync();
                                    ShardStats::bump(&stats.ev_resyncs);
                                }
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                _ => {}
            }
        }
        // A bow drawn: the aim going down with a draw weapon in hand, the
        // edge the drawer's own client creaks on (`viewmodel`'s draw).
        for w in 0..MAX_PLAYERS {
            let (id, drawing) = {
                let p = &self.world.players[w];
                let bow = self
                    .world
                    .combat
                    .held_ranged(sim_core::combat::held_item(p))
                    .is_some_and(|d| d.draw_ticks > 0 && !d.hitscan);
                let aiming = p.frame.buttons & sim_core::input::BTN_AIM != 0;
                (p.id, p.active && !p.dead && !p.wounded && aiming && bow)
            };
            if drawing && !self.drawing[w] {
                self.hear(id, DEED_DRAW, NO_ITEM);
            }
            self.drawing[w] = drawing;
        }
        self.flush_heard(stats, send);
        if self.world.events.dropped > 0 {
            // The ring refused events this tick; whatever they announced,
            // the sync walk re-derives (limits.rs event-ring policy).
            //
            // **Counted in two places, because the cause and the
            // consequence are different questions.** `EventQueue::dropped`
            // is reset by `clear()` on the first line of the next
            // `World::tick`, so unless it is folded in here the fact that
            // the sim outran its per-tick event budget leaves no trace at
            // all — only a shard-wide resync that reads exactly like a
            // hundred connections falling behind at once. `ev_resyncs`
            // keeps counting the total so nothing watching it changes
            // meaning; `ev_resyncs_dropped` is the share this branch owns.
            ShardStats::add(&stats.ev_sim_dropped, self.world.events.dropped as u64);
            for slot in 0..MAX_PLAYERS {
                if self.clients[slot].connected {
                    self.clients[slot].ev_resync();
                    ShardStats::bump(&stats.ev_resyncs);
                    ShardStats::bump(&stats.ev_resyncs_dropped);
                }
            }
        }
        // The per-connection drips run in `tick`, after this returns — they
        // used to close this function, and moved so the spectator mirror
        // (which wraps this function's `send`) forwards the sim's facts and
        // never a connection's own walk state (`NETCODE.md` §2.3).
    }

    /// Queue a deed the clients near `body` should hear. One per body per
    /// flush — the bound the flush's fan-in is counted on — so a second in
    /// the same tick is dropped.
    fn hear(&mut self, body: u32, deed: u8, item: u16) {
        let n = self.heard_len;
        if n == self.heard.len() || self.heard[..n].iter().any(|h| h.0 == body) {
            return;
        }
        self.heard[n] = (body, deed, item);
        self.heard_len = n + 1;
    }

    /// Send this tick's heard deeds: each to the clients drawing that body
    /// (the class-D filter, so a raid fans in at most `AOI_RANK_EXIT` a
    /// tick, the third arm `BODY_BROADCAST_ARMS` counts) and standing within
    /// `ACT_HEAR_CM` of it. Never back to the hands that did it: they hear
    /// their own deed off its own-fact.
    fn flush_heard(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        for i in 0..self.heard_len {
            let (body, deed, item) = self.heard[i];
            let Some(w) = Self::world_slot_of(&self.world, body) else {
                continue; // gone this tick
            };
            let at = self.world.players[w].body;
            let len = match encode_event_heard(body, deed, item, &mut self.ev_buf) {
                Ok(len) => len,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    continue;
                }
            };
            for slot in 0..MAX_PLAYERS {
                if !self.clients[slot].connected || self.clients[slot].id == body {
                    continue;
                }
                if !self.body_event_visible(slot, body, Some(w)) {
                    ShardStats::bump(&stats.ev_interest_skipped);
                    continue;
                }
                let Some(to) = self.live_wslot(slot) else {
                    continue;
                };
                let p = self.world.players[to].body;
                let dx = (p.qx - at.qx) as i64 * 3;
                let dz = (p.qz - at.qz) as i64 * 3;
                if dx * dx + dz * dz > ACT_HEAR_CM * ACT_HEAR_CM {
                    continue;
                }
                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                    ShardStats::bump(&stats.ev_sent);
                } else {
                    self.clients[slot].ev_resync();
                    ShardStats::bump(&stats.ev_resyncs);
                }
            }
        }
        self.heard_len = 0;
    }

    /// Owe player `owner` their own-bag list (`SUB_BAGS`, NOW §0die 2) when
    /// deploy row `row` is a bag — one of theirs was just placed or taken
    /// down. Their own connection and every seat watching them (a seat's
    /// `id` is its target's, `NETCODE.md` §2.3) hear the whole list from
    /// the next drip, so a tick that moves several of one owner's bags
    /// still sends it once. The row is a `u8` off the event and the table
    /// is `MAX_DEPLOY_DEFS` long, hence `get`.
    fn owe_bags_if_bag(&mut self, owner: u32, row: u8) {
        let bag = self
            .world
            .deploy
            .defs
            .get(row as usize)
            .is_some_and(|d| d.arch == ARCH_BAG);
        if bag {
            self.owe_bags(owner);
        }
    }

    /// Owe player `owner`'s connection and every seat watching them their
    /// own-bag list on the next drip: a bag of theirs moved or was spent.
    fn owe_bags(&mut self, owner: u32) {
        for c in self.clients.iter_mut() {
            if c.connected && c.id == owner {
                c.bags_owed = true;
            }
        }
    }

    /// Resolve which connection slot player `id` belongs to. The shard mints
    /// ids with the connection slot in the low bits (`net.rs`), so that slot
    /// is asked first; anything else (a test's arbitrary id) takes the scan.
    fn client_slot_of(&self, id: u32) -> Option<usize> {
        let guess = protocol::player_id_slot(id);
        if guess < MAX_PLAYERS && self.clients[guess].connected && self.clients[guess].id == id {
            return Some(guess);
        }
        (0..MAX_PLAYERS).find(|&s| self.clients[s].connected && self.clients[s].id == id)
    }

    /// Vending machine `i` (an index into the box store) as player `viewer`
    /// is shown it (`SUB_SHOP`): its offers, how many of each item it holds,
    /// the coin, and whether `viewer` may stock it and set its offers.
    pub fn shop_view(&self, i: usize, viewer: u32) -> protocol::ShopView {
        let deploys = &self.world.deploys;
        let Some(b) = deploys.boxes().get(i) else {
            return protocol::ShopView::default();
        };
        let key = sim_core::deploy::box_key(b.cx, b.cz, b.level, b.loc);
        let mut view = protocol::ShopView {
            key,
            coin: self.world.deploy.shop_coin,
            may_edit: sim_core::shop::may_edit(&self.world.pieces, deploys, i, viewer),
            ..Default::default()
        };
        for (row, o) in view.rows.iter_mut().zip(deploys.shops().offers(key)) {
            if o.live() {
                *row = protocol::ShopRow {
                    item: o.item,
                    lot: o.lot,
                    price: o.price,
                    have: sim_core::shop::count_in(&b.items, o.item).min(u16::MAX as u32) as u16,
                };
            }
        }
        view
    }

    /// Auto turret `i` (an index into the box store) as player `viewer` is
    /// shown it (`SUB_TURRET`): its list and mode, and whether `viewer` has
    /// its building privilege (`turret::spares`).
    pub fn turret_view(&self, i: usize, viewer: u32) -> protocol::TurretView {
        let deploys = &self.world.deploys;
        let Some(b) = deploys.boxes().get(i) else {
            return protocol::TurretView::default();
        };
        let key = sim_core::deploy::box_key(b.cx, b.cz, b.level, b.loc);
        let (x, z) = b.xz();
        let rec = deploys.turret_recs().get(key, b.owner);
        let mut view = protocol::TurretView {
            key,
            may_edit: sim_core::turret::spares(&self.world.pieces, deploys, b.owner, x, z, viewer),
            peacekeeper: rec.peacekeeper,
            n: rec.auth.len() as u8,
            powered: self.world.power.feeds(
                key,
                self.world
                    .deploys
                    .find(b.cx, b.cz, b.level, b.loc)
                    .map_or(0, |d| self.world.power_def.def(d.row).draw_rw),
            ),
            power_in: self.world.power.grid.input(key),
            ..Default::default()
        };
        view.auth[..rec.auth.len()].copy_from_slice(rec.auth.members());
        let def = &self.world.turret_def;
        if let Some(g) = sim_core::turret::gun_in(def, deploys, Some(i)) {
            let g = def.guns[g];
            view.gun = g.item;
            view.ammo = g.ammo;
            view.rounds =
                sim_core::turret::rounds_in(deploys, Some(i), g.ammo).min(u16::MAX as u32) as u16;
        }
        view
    }

    /// Hearth `hi`'s stock ack into `ev_buf`: each row's item, what the
    /// hearth holds and what a day charges (wire v89) — the sweep's own
    /// arithmetic over the claim cache the tick just refreshed (upkeep v2's
    /// readout). A walk of the piece store with an O(1) answer for the
    /// base's own pieces, asked per feed press and by the crew vital's
    /// push, which [`crew_vital_due`] holds to a couple of connections a tick.
    /// `None` (counted) when the rows would not encode.
    fn encode_stock(&mut self, hi: usize, stats: &ShardStats) -> Option<usize> {
        let hr = self.world.deploys.hearths()[hi];
        let bill = sim_core::upkeep::bill(
            &self.world.deploy,
            &self.world.build,
            &self.world.pieces,
            &self.world.deploys,
            hi,
        );
        let mut rows = [(0u16, 0u32, 0u32); HEARTH_STOCK_ROWS];
        let n = (self.world.deploy.mat_count as usize).min(HEARTH_STOCK_ROWS);
        for (m, row) in rows.iter_mut().enumerate().take(n) {
            *row = (self.world.deploy.mats[m], hr.stock[m], bill[m]);
        }
        match encode_event_stock(hr.cx, hr.cz, hr.level, &rows[..n], &mut self.ev_buf) {
            Ok(len) => Some(len),
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                None
            }
        }
    }

    /// One owed standings board to `slot`, the lowest first: the board's
    /// top rows and where this player stands on it.
    /// False when the ring refused it: the rest of the drip waits too.
    fn drip_standing(
        &mut self,
        slot: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) -> bool {
        // A spectator seat watches a body; it is ranked on nothing.
        let owed = self.standings_owed.get(slot).copied().unwrap_or(0);
        if owed == 0 {
            return true;
        }
        let b = owed.trailing_zeros() as u8;
        let key = self.key_str(slot);
        let board = self.standings.board(b);
        let mine = key.as_deref().and_then(|k| board.of(k));
        let wipe = if b == crate::standings::BOARD_LAST {
            self.standings.hall.last_wipe
        } else {
            self.standings.wipe
        };
        let mut wire = protocol::StandingBoard {
            board: b,
            wipe: wipe.min(u16::MAX as u32) as u16,
            ranked: board.ranked.min(u16::MAX as u32) as u16,
            my_rank: mine.map_or(0, |m| m.0.min(u16::MAX as u32) as u16),
            my_score: mine.map_or(0, |m| m.1.min(u32::MAX as u64) as u32),
            ..protocol::StandingBoard::EMPTY
        };
        // Each row with the wallet behind it, so a click opens a profile.
        // `/standings.json` already names it; a guest or a dev key has none.
        for (i, (name, score)) in board.top.iter().enumerate() {
            let wallet = board
                .top_keys
                .get(i)
                .filter(|k| crate::standings::is_wallet(k))
                .and_then(|k| protocol::Address::from_hex(k.as_bytes()))
                .unwrap_or(protocol::Address::GUEST);
            wire.push_wallet(name, (*score).min(u32::MAX as u64) as u32, wallet);
        }
        // The purse: what each place pays, what this wallet would take now,
        // and its minutes against the minimum (`standings::Prizes`). On the
        // last-wipe board, what it won.
        let clamp = |v: u64| v.min(u32::MAX as u64) as u32;
        let prizes = &self.standings.prizes;
        if b == crate::standings::BOARD_LAST {
            let hall = &self.standings.hall;
            if let Some(won) = key.as_deref().and_then(|k| hall.last_paid.get(k)) {
                wire.set_purse(&hall.last_ticker, &[]);
                wire.my_prize = clamp(*won);
            }
        } else if prizes.armed() {
            let places: Vec<u32> = prizes.places[b as usize]
                .iter()
                .map(|&a| clamp(a))
                .collect();
            wire.set_purse(&prizes.ticker, &places);
            wire.my_prize = key
                .as_deref()
                .map_or(0, |k| clamp(self.standings.would_win(b, k)));
            wire.min_minutes = prizes.min_minutes.min(u16::MAX as u32) as u16;
            wire.my_minutes = key
                .as_deref()
                .and_then(|k| self.standings.row_of(k))
                .map_or(0, |r| r.played.min(u16::MAX as u32) as u16);
        }
        match protocol::encode_event_standing(&wire, &mut self.ev_buf) {
            Ok(len) => {
                if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                    return false;
                }
                self.standings_owed[slot] &= !(1 << b);
                ShardStats::bump(&stats.ev_sent);
            }
            Err(_) => {
                self.standings_owed[slot] &= !(1 << b);
                ShardStats::bump(&stats.encode_range_errors);
            }
        }
        true
    }

    /// Whom each agent serves now (`EventMsg::Crew`, v154): the player its
    /// commander's wallet is, while they are connected, a person (not an
    /// agent) and on its team; else nobody. A mark that moved is owed to
    /// every client. Allocation-free; once a second.
    fn refresh_crews(&mut self) {
        for slot in 0..MAX_PLAYERS {
            let want = self.commanders[slot];
            let me = &self.clients[slot];
            let of = if !me.connected || !self.standings_agent[slot] || want.is_guest() {
                0
            } else {
                let mates = self.teams.team_of(me.id);
                (0..MAX_PLAYERS)
                    .find(|&s| {
                        let c = &self.clients[s];
                        s != slot
                            && c.connected
                            && !self.standings_agent[s]
                            && self.tags[s].id == c.id
                            && self.tags[s].address == want
                            && mates.contains(&c.id)
                    })
                    .map_or(0, |s| self.clients[s].id)
            };
            if of != self.crew_of[slot] {
                self.crew_of[slot] = of;
                for c in self.clients.iter_mut() {
                    c.crews_owed.insert(slot);
                }
            }
        }
    }

    /// The tick's team verbs (`team.rs`) and map marks, then, once a
    /// second, the bodies that left the world leave their teams.
    fn pump_teams(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        for slot in 0..MAX_PLAYERS {
            if let Some((op, target)) = self.clients[slot].pending_team.take() {
                self.team_op(slot, op, target, stats, send);
            }
        }
        // After the verbs, so a set goes to the team as it stands now.
        for slot in 0..MAX_PLAYERS {
            if let Some(pins) = self.clients[slot].pending_pins.take() {
                self.relay_pins(slot, &pins, stats, send);
            }
        }
        let tick = self.world.tick;
        if tick.is_multiple_of(sim_core::limits::TICK_HZ as u64) {
            self.refresh_crews();
            let world = &self.world;
            let clients = &self.clients[..MAX_PLAYERS];
            self.teams.prune(tick, |id| {
                world.presence_of(id) != sim_core::world::PRESENCE_GONE
                    // A woken body's new id, the tick before its body lands.
                    || clients.iter().any(|c| c.connected && c.id == id)
            });
        }
        // A kept set ends with its owner's team (a leave, a kick, the last
        // one out, a prune): the client sends nothing while it has no team,
        // so it could never correct a set kept past that, and the next team
        // starts from none of theirs.
        for slot in 0..MAX_PLAYERS {
            let c = &self.clients[slot];
            if c.pins.n > 0 && self.teams.team_of(c.id).is_empty() {
                self.clients[slot].pins = protocol::PinSet::NONE;
            }
        }
    }

    /// Connection `slot`'s map marks to each teammate connected now, and
    /// nobody else (v157, Rust's team markers): encoded once, on the bare
    /// `send`, so a spectator watching a mate never sees them (`fan_out`'s
    /// confidence rule; `team_only` says so too). The set is kept on the
    /// connection while it has a team, for a mate who joins or comes onto
    /// the team later (`drip_team_pins`); one sent with no team goes nowhere
    /// and is not kept (`pump_teams` drops a kept set when the team ends).
    /// A ring that refuses is owed the set again: the drip sends a kept set
    /// with marks in it.
    fn relay_pins(
        &mut self,
        slot: usize,
        pins: &protocol::PinSet,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        if !self.clients[slot].connected {
            return;
        }
        self.clients[slot].pins = *pins;
        let from = self.clients[slot].id;
        let mates = self.teams.team_of(from);
        if mates.is_empty() {
            self.clients[slot].pins = protocol::PinSet::NONE;
            return;
        }
        let len = match protocol::encode_event_team_pins(from, pins, &mut self.ev_buf) {
            Ok(len) => len,
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                return;
            }
        };
        for to in 0..MAX_PLAYERS {
            let c = &self.clients[to];
            if to == slot || !c.connected || c.id == from || !mates.contains(&c.id) {
                continue;
            }
            let told = &mut self.clients[to].pins_told;
            if send(Lane::Event, to, &self.ev_buf[..len]) {
                ShardStats::bump(&stats.ev_sent);
                if !told.contains(&from) {
                    let at = told.iter().position(|&id| id == 0).unwrap_or(0);
                    told[at] = from;
                }
            } else {
                ShardStats::bump(&stats.chat_undelivered);
                for id in told.iter_mut().filter(|id| **id == from) {
                    *id = 0;
                }
            }
        }
    }

    /// The kept marks (`relay_pins`) of each mate connection `slot`'s team
    /// view shows who it has not been sent yet: a joiner sees its mates'
    /// marks, and they see its, without anyone changing a mark. Read off
    /// the view the client holds, so a set never names a mate before the
    /// view that shows them, and an empty set is not sent (there is nothing
    /// to show). A mate who left the view is forgotten, so coming back onto
    /// the team sends their marks again. `false` stops the drip for the
    /// tick.
    fn drip_team_pins(
        &mut self,
        slot: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) -> bool {
        let me = self.clients[slot].id;
        let Some(view) = self.clients[slot].last_team else {
            return true;
        };
        let members = view.members();
        for id in self.clients[slot].pins_told.iter_mut() {
            if *id != 0 && !members.iter().any(|m| m.id == *id) {
                *id = 0;
            }
        }
        for m in members {
            if m.id == 0 || m.id == me || self.clients[slot].pins_told.contains(&m.id) {
                continue;
            }
            // A mate asleep keeps no marks here: told, so the search runs
            // once a member and not every tick. Their next session is a
            // new id or sends its own set.
            let pins = (0..MAX_PLAYERS)
                .find(|&s| self.clients[s].connected && self.clients[s].id == m.id)
                .map_or(protocol::PinSet::NONE, |s| self.clients[s].pins);
            if pins.n > 0 {
                let len = match protocol::encode_event_team_pins(m.id, &pins, &mut self.ev_buf) {
                    Ok(len) => len,
                    Err(_) => {
                        ShardStats::bump(&stats.encode_range_errors);
                        continue;
                    }
                };
                if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                    return false;
                }
                ShardStats::bump(&stats.ev_sent);
            }
            let told = &mut self.clients[slot].pins_told;
            let at = told.iter().position(|&id| id == 0).unwrap_or(0);
            told[at] = m.id;
        }
        true
    }

    /// One team verb from connection `slot`, from the action lane or a
    /// `/team` line. A refusal is said to the asker; a success needs no
    /// word, because the team view that follows is the answer.
    fn team_op(
        &mut self,
        slot: usize,
        op: u8,
        target: u32,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        use crate::team::Refused;
        let actor = self.clients[slot].id;
        let me = self
            .live_wslot(slot)
            .map(|w| &self.world.players[w])
            .filter(|p| !p.dead && !p.sleeping)
            .map(|p| p.body);
        let tick = self.world.tick;
        let world = &self.world;
        let teams = &mut self.teams;
        let done = teams.op(actor, op, target, tick, |t| {
            let me = me.ok_or(Refused::NoOne)?;
            if t & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(Refused::NoOne);
            }
            let w = Self::world_slot_of(world, t).ok_or(Refused::NoOne)?;
            let p = &world.players[w];
            if p.dead || p.sleeping {
                return Err(Refused::NoOne);
            }
            let dx = (p.body.qx - me.qx) as i64 * 3;
            let dz = (p.body.qz - me.qz) as i64 * 3;
            if dx * dx + dz * dz > crate::team::INVITE_REACH_CM * crate::team::INVITE_REACH_CM {
                return Err(Refused::TooFar);
            }
            Ok(())
        });
        if let Err(why) = done {
            self.answer(slot, why.line().to_string(), stats, send);
        }
    }

    /// What a teammate looks like on the wire: their state and where they
    /// stand, in whole metres.
    fn team_member(world: &World, id: u32) -> (u8, u16, u16) {
        let Some(w) = Self::world_slot_of(world, id) else {
            return (protocol::TEAM_ASLEEP, 0, 0);
        };
        let p = &world.players[w];
        let state = if p.sleeping {
            protocol::TEAM_ASLEEP
        } else if p.dead || p.wounded {
            protocol::TEAM_DEAD
        } else {
            protocol::TEAM_AWAKE
        };
        let m = |q: i32| ((q as i64 * 3) / 100).clamp(0, protocol::TEAM_POS_MAX_M as i64) as u16;
        (state, m(p.body.qx), m(p.body.qz))
    }

    /// Connection `slot`'s team (wire v108): sent when who, leader, state or
    /// invite moves, and when only positions do, no oftener than
    /// `team::MOVE_TICKS`. `false` stops the drip for the tick.
    fn drip_team(
        &mut self,
        slot: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) -> bool {
        let tick = self.world.tick;
        let world = &self.world;
        let view = self
            .teams
            .view(self.clients[slot].id, tick, |m| Self::team_member(world, m));
        let c = &self.clients[slot];
        let due = match &c.last_team {
            None => true,
            Some(last) if *last == view => false,
            Some(last) => {
                !crate::team::moved_only(last, &view)
                    || tick >= c.team_sent_at + crate::team::MOVE_TICKS
            }
        };
        if !due {
            return true;
        }
        match protocol::encode_event_team(&view, &mut self.ev_buf) {
            Ok(len) => {
                if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                    return false;
                }
                self.clients[slot].last_team = Some(view);
                self.clients[slot].team_sent_at = tick;
                ShardStats::bump(&stats.ev_sent);
            }
            Err(_) => ShardStats::bump(&stats.encode_range_errors),
        }
        true
    }

    /// A shop sent to clients far from it (`shops_told`) that has nothing for
    /// sale any more goes from their maps, as one taken down does. Whoever
    /// owns it or stands by it holds the machine itself and keeps it.
    fn close_shops(
        &mut self,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        let mut i = 0;
        while let Some(&key) = self.shops_told.get(i) {
            let (cx, cz, level, loc) = sim_core::deploy::box_addr(key);
            let rec = self.world.deploys.find(cx, cz, level, loc).copied();
            if rec.is_some_and(|r| self.for_sale(&r).is_some()) {
                i += 1;
                continue;
            }
            self.shops_told.swap_remove(i);
            // One taken down has said so already.
            let Some(rec) = rec else { continue };
            let Ok(len) = encode_event_removed(false, cx, cz, level, loc, &mut self.ev_buf) else {
                ShardStats::bump(&stats.encode_range_errors);
                continue;
            };
            for slot in 0..MAX_PLAYERS {
                let c = &self.clients[slot];
                let near =
                    interest::deploy_in_interest(c.piece_anchor_cm, c.id, &rec, &self.world.pieces);
                if !c.connected || !c.piece_anchor_valid || near {
                    continue;
                }
                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                    ShardStats::bump(&stats.ev_sent);
                } else {
                    self.clients[slot].ev_resync();
                    ShardStats::bump(&stats.ev_resyncs);
                }
            }
        }
    }

    /// The box key of a vending machine with something for sale, `None` for
    /// anything else.
    fn for_sale(&self, rec: &DeployRec) -> Option<u32> {
        let arch = self.world.deploy.defs.get(rec.row as usize)?.arch;
        if arch != sim_core::deploy::ARCH_VENDING {
            return None;
        }
        let key = sim_core::deploy::box_key(rec.cx, rec.cz, rec.level, rec.loc);
        let offers = self.world.deploys.shops().offers(key);
        offers.iter().any(|o| o.live()).then_some(key)
    }

    /// A piece or deployable at build cell `(cx, cz)` went to connection
    /// `slot` (`ClientNetState::held_tiles`). A seat's walk marks its
    /// target's map too: removals are routed on the players' maps and reach
    /// a seat only through the mirror, so the target's has to cover whatever
    /// the seat was walked — or the seat keeps a wall that fell.
    fn mark_held(&mut self, slot: usize, cx: u16, cz: u16) {
        self.clients[slot].mark_tile(cx, cz);
        let seat = slot
            .checked_sub(MAX_PLAYERS)
            .and_then(|i| self.watching.get(i).copied().flatten());
        if let Some(seat) = seat {
            self.clients[seat.target].mark_tile(cx, cz);
        }
    }

    /// Arm connection `slot`'s class-S anchor where its body stands, or
    /// re-arm it there once the body is `PIECE_REARM_CM` from it
    /// (`interest.rs`). No body, no anchor: the walks hold.
    ///
    /// A spectator seat **follows its target's anchor** instead, re-arming
    /// whenever it moves. The seat hears the mirror, which the target's
    /// anchor filtered, so its restating walks have to measure from the same
    /// point or a state change dropped for the target is never restated for
    /// the seat (`EV_DOOR`'s re-arm argument). The targets' drips run first
    /// in `tick`, so a seat re-arms in the tick its target does.
    fn arm_walks(&mut self, slot: usize, stats: &ShardStats) {
        // A seat hears removals only through its target's map: when that
        // map is forgotten (`ClientNetState::held_epoch`), the seat re-walks
        // its pieces and deployables from a reset too, re-marking the map
        // as it goes (`mark_held`), or a wall that fell in a forgotten tile
        // would stand on the seat's screen.
        let seat = slot
            .checked_sub(MAX_PLAYERS)
            .and_then(|i| self.watching.get(i).copied().flatten());
        if let Some(seat) = seat {
            let epoch = self.clients[seat.target].held_epoch;
            let c = &mut self.clients[slot];
            if c.seen_held_epoch != epoch {
                c.seen_held_epoch = epoch;
                c.piece_sync_cursor = 0;
                c.piece_sync_reset = true;
                c.deploy_sync_cursor = 0;
                c.deploy_sync_reset = true;
            }
        }
        let Some(w) = self.live_wslot(slot) else {
            return;
        };
        let body = self.world.players[w].body;
        let followed = slot
            .checked_sub(MAX_PLAYERS)
            .and_then(|i| self.watching.get(i).copied().flatten())
            .map(|seat| &self.clients[seat.target])
            .filter(|t| t.piece_anchor_valid)
            .map(|t| t.piece_anchor_cm);
        let here = followed.unwrap_or(interest::body_cm(body.qx, body.qz));
        let len = self.world.pieces.len();
        let lives = self.world.slot_lives.len();
        let c = &mut self.clients[slot];
        let moved = match followed {
            Some(at) => c.piece_anchor_cm != at,
            None => {
                interest::d2_cm(c.piece_anchor_cm, here)
                    > interest::PIECE_REARM_CM * interest::PIECE_REARM_CM
            }
        };
        if !c.piece_anchor_valid {
            c.piece_anchor_cm = here;
            c.piece_anchor_valid = true;
        } else if moved {
            // Re-arm from the tail, and **without** the reset bit: the
            // client keeps every piece it has been told about and the
            // address-keyed apply dedups whatever arrives twice. A
            // re-arm mid-walk cannot livelock the way a removal
            // restart could — a full-store walk is 32 ticks and a
            // sprinter covers 5.9 m of the 32 m that triggers this
            // (`interest::PIECE_SCAN_BATCH` carries the arithmetic).
            //
            // The deployable and backpack walks share the anchor, so
            // they re-arm with it: a record the old anchor skipped may
            // be in range of the new one.
            c.piece_anchor_cm = here;
            c.piece_sync_cursor = len;
            c.deploy_sync_cursor = self.world.deploys.len();
            c.bag_sync_cursor = self.world.backpacks.len();
            c.plant_sync_cursor = self.world.farm.len();
            // So do the stores whose events are aimed at a point: the
            // harvested set from the tail, without its reset (the client
            // takes a repeat as a no-op), and the fires in the new range.
            // The loose stacks restart **with** theirs, so the client's
            // mirror is the ground in range and not every stack it ever
            // walked past.
            c.sync_cursor = lives;
            c.fires_owed = true;
            c.gitem_sync_cursor = 0;
            c.gitem_sync_reset = true;
            ShardStats::bump(&stats.piece_walk_rearms);
        }
    }

    /// One client's drip work: catalog batch, harvested-set sync batch,
    /// inventory diff — each at most one message per tick, so per-client
    /// event work is bounded regardless of world size. A refused push
    /// stops this client's drip for the tick (the ring is full; the same
    /// state re-offers next tick).
    fn drip_client(
        &mut self,
        slot: usize,
        stats: &ShardStats,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) {
        // First, before anything here can return on a full ring: the
        // anchor every class-S filter and walk measures from. Armed below
        // the early returns, a client that kept its own ring full kept it
        // unarmed, and an unarmed anchor used to pass every event.
        self.arm_walks(slot, stats);
        if !self.drip_standing(slot, stats, send) || !self.drip_bank(slot, stats, send) {
            return;
        }
        if slot < MAX_PLAYERS
            && (!self.drip_team(slot, stats, send) || !self.drip_team_pins(slot, stats, send))
        {
            return;
        }
        let assist = self.live_wslot(slot).map_or((0, 0, 0), |wslot| {
            let p = &self.world.players[wslot];
            if p.assist_by != 0 {
                (p.assist_by, p.id, p.assist_ticks)
            } else if p.assist_target != 0 {
                Self::world_slot_of(&self.world, p.assist_target)
                    .filter(|&target| self.world.players[target].assist_by == p.id)
                    .map_or((0, 0, 0), |target| {
                        let q = &self.world.players[target];
                        (p.id, q.id, q.assist_ticks)
                    })
            } else {
                (0, 0, 0)
            }
        });
        if assist != self.clients[slot].last_assist {
            match encode_event_assist(assist.0, assist.1, assist.2, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].last_assist = assist;
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Wet and cold (weather v0): the owner's per-cent readout when it
        // moves. A client with no live body (dead, not yet joined) owes
        // nothing and keeps its last reading until one exists.
        if let Some(wslot) = self.live_wslot(slot) {
            let expo = sim_core::exposure::readout(
                &self.world.survival.exposure,
                &self.world.players[wslot],
            );
            if self.world.survival.exposure.armed() && Some(expo) != self.clients[slot].last_expo {
                match protocol::encode_event_exposure(&expo, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].last_expo = Some(expo);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // Until when the owner is hostile (wire v89): the SAFE ZONE chip's
        // other half. `tick + hostile` holds still while the timer runs
        // down, so this sends on an attack (or the timer's end), not per
        // tick.
        if let Some(wslot) = self.live_wslot(slot) {
            let left = self.world.players[wslot].hostile as u32;
            let until = if left == 0 {
                0
            } else {
                (self.world.tick as u32).wrapping_add(left)
            };
            if self.clients[slot].last_hostile != Some(until) {
                match protocol::encode_event_hostile(until, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].last_hostile = Some(until);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // Whose ground the body stands on (wire v159), when it moves: what
        // the BUILDING BLOCKED chip says. A dead body keeps its last answer.
        if (self.world.tick + slot as u64).is_multiple_of(CLAIM_TICKS) {
            let here = self
                .live_wslot(slot)
                .filter(|&w| !self.world.players[w].dead)
                .map(|w| {
                    let b = self.world.players[w].body;
                    self.world.deploys.claim_at(
                        b.qx as f32 * sim_core::movement::POS_XZ_Q,
                        b.qz as f32 * sim_core::movement::POS_XZ_Q,
                        self.clients[slot].id,
                    )
                });
            if let Some((yours, blocked)) = here {
                if self.clients[slot].last_claim != here {
                    match protocol::encode_event_claim(yours, blocked, &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                self.clients[slot].last_claim = here;
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                return;
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
            }
            // The hearth this client holds a reading of is no longer its
            // own: the crew was cleared by another hand, or it came down.
            // An empty `Stock` takes the reading back, and the mark the map
            // draws off it; the crew vital may then name another.
            let c = &self.clients[slot];
            let lost = c.stock_hearth.filter(|&at| {
                !self
                    .world
                    .deploys
                    .hearths()
                    .iter()
                    .any(|h| (h.cx, h.cz, h.level) == at && h.crew.contains(c.id))
            });
            if let Some((cx, cz, level)) = lost {
                match encode_event_stock(cx, cz, level, &[], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].stock_hearth = None;
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // THE GATE's respawn point (wire v92), for the death screen: 0 while
        // locked, else the tick it is next free (1 when it never rested).
        if let Some(wslot) = self.live_wslot(slot) {
            let p = &self.world.players[wslot];
            let ready_at = if p.gate_spawn {
                (p.gate_spawn_at as u32).max(1)
            } else {
                0
            };
            if self.clients[slot].last_gate_spawn != Some(ready_at) {
                match protocol::encode_event_gate_spawn(ready_at, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].last_gate_spawn = Some(ready_at);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // The sky and the clock (weather v0): the whole record whenever it
        // differs from what this client last heard, which is also how a
        // fresh join and a resync hear it.
        let env = self.world.env;
        if self.clients[slot].last_env != Some(env) {
            match protocol::encode_event_env(&env, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].last_env = Some(env);
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // What the island has been told of (`sim_core::beacon`), a slot when
        // it differs: a joiner hears of a crate already down.
        for index in 0..sim_core::limits::MAX_BEACONS {
            let b = protocol::WireBeacon::of(&self.world.beacons.b[index]);
            let cold = match b {
                None if index == sim_core::beacon::BEACON_COFFER => self.world.coffer_cold(),
                _ => 0,
            };
            let now = (b, cold);
            if self.clients[slot].last_beacons[index] == Some(now) {
                continue;
            }
            match protocol::encode_event_beacon(index as u8, b.as_ref(), cold, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].last_beacons[index] = Some(now);
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // The fires burning (wire v94) in range, to a fresh join, after a
        // resync and on a re-arm: the event as each was lit reached only who
        // was near. All again on a full lane; the client keeps one per
        // point. Held, like every aimed walk, until there is an anchor.
        let c = &self.clients[slot];
        if c.fires_owed && c.piece_anchor_valid {
            let anchor = c.piece_anchor_cm;
            for f in self.world.fires.entries() {
                if !interest::point_in_interest(anchor, interest::body_cm(f.qx, f.qz)) {
                    continue;
                }
                match encode_event_fire(f.qx, f.qy, f.qz, f.until as u32, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
            self.clients[slot].fires_owed = false;
        }

        // The owner's own bags, whole (`SUB_BAGS`, NOW §0die 2), whenever
        // they are owed: a fresh join, a resync, the tick one of them was
        // placed or taken down (`owe_bags_if_bag`), and a wake that spent
        // one (`EV_RESPAWN`, so its `ready` bit is fresh). Not only at a death
        // any more — the map tags your beds off this list while you live,
        // and a list from your last death misses every bed since. A seat
        // runs it too, against its target's id, as it runs every drip. One
        // store scan, only on a tick that owes it.
        if self.clients[slot].bags_owed {
            let mut anchors = [BagAnchor::default(); BAG_CAP];
            let n = self.world.deploys.own_bags(
                &self.world.deploy,
                self.clients[slot].id,
                self.world.tick,
                &mut anchors,
            );
            match encode_event_bags(&anchors[..n], &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
            self.clients[slot].bags_owed = false;
        }

        // The death screen on the server (v116), after the bags it is built
        // around. The marker whenever it is not what this client last heard
        // (a join, a resync; a death sends it itself, ahead of the
        // broadcast). The screen itself once per join or resync, and only
        // for a body that is already dead — logged off on it, or killed
        // asleep (`World::take_over`); a death while connected is the
        // broadcast's. A join still queued has no body yet and owes on.
        if let Some(wslot) = self.live_wslot(slot) {
            let p = self.world.players[wslot];
            if self.clients[slot].last_death_mark != Some(p.death_at) {
                match encode_event_death_mark(p.death_at, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].last_death_mark = Some(p.death_at);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
            if self.clients[slot].dead_owed {
                if p.dead {
                    match encode_event_dead(
                        p.death_by,
                        p.death_cause,
                        p.death_item,
                        p.death_range_cm,
                        p.alive_s(),
                        &mut self.ev_buf,
                    ) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            } else {
                                return;
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                self.clients[slot].dead_owed = false;
            }
        }

        // The crew HUD vital (NOW §0up 3): a body standing in a claim it is
        // crew of is re-told that hearth's stock and bill every
        // `CREW_VITAL_TICKS`, the feed ack's own message (`EventMsg::Stock`),
        // so the HUD can say UPKEEP 1D 4H / BASE DECAYING without a press.
        // Phased by slot, so a full shard pays at most one bill a tick. A
        // full ring skips one push; the next is ten seconds off. A seat runs
        // it against its target's body and id, as it runs every drip.
        //
        // A client that holds no hearth's reading is told one of its own
        // from anywhere, once: the map marks it.
        if crew_vital_due(self.world.tick, slot) {
            let here = self.live_wslot(slot).and_then(|w| {
                let b = self.world.players[w].body;
                let (x, z) = (
                    b.qx as f32 * sim_core::movement::POS_XZ_Q,
                    b.qz as f32 * sim_core::movement::POS_XZ_Q,
                );
                // Where two of your claims overlap, the hearth the client
                // already holds answers while it still covers you.
                let c = &self.clients[slot];
                self.world
                    .deploys
                    .crew_hearth_at(x, z, c.id, c.stock_hearth)
            });
            let c = &self.clients[slot];
            let hi = here.or_else(|| {
                let mut all = self.world.deploys.hearths().iter();
                all.position(|h| c.stock_hearth.is_none() && h.crew.contains(c.id))
            });
            let stock = hi.and_then(|hi| self.encode_stock(hi, stats).map(|len| (hi, len)));
            if let Some((hi, len)) = stock {
                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                    ShardStats::bump(&stats.ev_sent);
                    let h = self.world.deploys.hearths()[hi];
                    self.clients[slot].stock_hearth = Some((h.cx, h.cz, h.level));
                } else {
                    return;
                }
            }
        }

        // Catalog: names first — toasts and hotbar labels want them early.
        let c = &self.clients[slot];
        if self.catalog.count > 0 && c.catalog_cursor < self.catalog.count as usize {
            match encode_event_catalog(&self.catalog, c.catalog_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].catalog_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }
        // Then one description line a tick, skipping items with none, once
        // the names are all there (`SUB_ITEM_DESC`).
        let c = &self.clients[slot];
        let n = self.catalog.count as usize;
        if c.catalog_cursor >= n && c.desc_cursor < n {
            let mut i = c.desc_cursor;
            while i < n && self.item_descs.get(i).is_empty() {
                i += 1;
            }
            if i < n {
                match protocol::encode_event_item_desc(
                    i as u16,
                    self.item_descs.get(i),
                    &mut self.ev_buf,
                ) {
                    Ok(len) => {
                        if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                            return;
                        }
                        ShardStats::bump(&stats.ev_sent);
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
            self.clients[slot].desc_cursor = i + 1;
        }

        // Skin rows (skins v0), the item catalog's drip shape: the store
        // screen and every skinned item's look read them.
        let c = &self.clients[slot];
        let sk = &self.skin_catalog;
        if sk.count > 0 && c.skins_cursor < sk.count as usize {
            match protocol::encode_event_skins(sk, c.skins_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].skins_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // The town's vendor offers (wire v85), the skins' drip shape.
        let c = &self.clients[slot];
        let vc = &self.world.vend;
        if vc.count > 0 && c.vend_cursor < vc.count as usize {
            let names: [&[u8]; sim_core::limits::MAX_VENDORS] = core::array::from_fn(|i| {
                self.vendor_names
                    .get(i)
                    .map(|n| n.as_bytes())
                    .unwrap_or(&[])
            });
            match protocol::encode_event_vend_offers(vc, &names, c.vend_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].vend_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // The works (wire v95): each row once, the vendor drip's shape, then
        // each work's state whenever what this player sees of it moves —
        // the quota, the tank, their own share, the unlocks held.
        let wc = &self.world.works_def;
        let k = self.clients[slot].work_cursor;
        if k < wc.count as usize {
            let def = wc.defs[k];
            let names = &self.unlock_names;
            let un = |u: u8| -> &[u8] {
                match u {
                    0 => &[],
                    u => names.get(u as usize - 1).map_or(&[], |n| n.as_bytes()),
                }
            };
            let name = self.work_names.get(k).map_or(&[][..], |n| n.as_bytes());
            match protocol::encode_event_work_def(
                wc,
                k,
                name,
                un(def.floor),
                un(def.ceiling),
                &mut self.ev_buf,
            ) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].work_cursor += 1;
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    self.clients[slot].work_cursor += 1;
                }
            }
        } else {
            let id = self.clients[slot].id;
            for k in 0..wc.count as usize {
                let w = self.world.works.w[k];
                let seen = crate::client::WorkSeen {
                    state: w.state,
                    fuel: w.fuel,
                    got: w.got,
                    mine: w.points_of(id),
                    unlocks: self.world.works.unlocks,
                    lights_at: if w.state == sim_core::works::WORK_COUNTDOWN {
                        w.lit_at
                    } else {
                        0
                    },
                };
                if self.clients[slot].last_works[k] == Some(seen) {
                    continue;
                }
                match protocol::encode_event_work_state(
                    k as u8,
                    &w,
                    wc.defs[k].n_inputs,
                    seen.mine,
                    seen.unlocks,
                    &mut self.ev_buf,
                ) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            self.clients[slot].last_works[k] = Some(seen);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // The arc's alphabet, once (wire v96).
        if !self.clients[slot].alphabet_sent && !self.arc_text.alphabet.is_empty() {
            match protocol::encode_event_alphabet(
                self.arc_text.alphabet.as_bytes(),
                &mut self.ev_buf,
            ) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].alphabet_sent = true;
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    self.clients[slot].alphabet_sent = true;
                }
            }
        }
        // Where every speaker, stone and lock stands (wire v96), one a tick:
        // speakers, then inscriptions, then mechanisms.
        let (lc, mc) = (&self.world.lore_def, &self.world.mech_def);
        let (ns, ni, nm) = (
            lc.n_speakers as usize,
            lc.n_inscriptions as usize,
            mc.count as usize,
        );
        let at = self.clients[slot].arc_cursor;
        if at < ns + ni + nm {
            let r = if at < ns {
                let sp = &self.arc_text.speakers[at];
                let titles: Vec<&[u8]> = sp.topics.iter().map(|t| t.title.as_bytes()).collect();
                let mut offers = [protocol::TopicOffer::default(); sim_core::lore::MAX_TOPICS];
                for (o, t) in offers.iter_mut().zip(&sp.topics) {
                    *o = topic_offer(t, &self.world.skins);
                }
                protocol::encode_event_arc_place(
                    protocol::ARC_SPEAKER,
                    at as u8,
                    ns as u8,
                    &lc.speakers[at].spot,
                    sp.name.as_bytes(),
                    &titles,
                    &offers[..titles.len().min(sim_core::lore::MAX_TOPICS)],
                    0,
                    0,
                    &mut self.ev_buf,
                )
            } else if at < ns + ni {
                let k = at - ns;
                protocol::encode_event_arc_place(
                    protocol::ARC_INSCRIPTION,
                    k as u8,
                    ni as u8,
                    &lc.inscriptions[k].spot,
                    &[],
                    &[],
                    &[],
                    0,
                    0,
                    &mut self.ev_buf,
                )
            } else {
                let k = at - ns - ni;
                let def = &mc.defs[k];
                protocol::encode_event_arc_place(
                    protocol::ARC_MECH,
                    k as u8,
                    nm as u8,
                    &def.spot,
                    self.arc_text.mech_names[k].as_bytes(),
                    &[],
                    &[],
                    def.dials,
                    def.values,
                    &mut self.ev_buf,
                )
            };
            match r {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].arc_cursor += 1;
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    self.clients[slot].arc_cursor += 1;
                }
            }
        }
        // Each mechanism's dials, whenever they move, to a player near it.
        // One farther off hears only whether it rests, its dials left as it
        // last saw them: the turn before a solve shows the answer but for
        // one notch, and sent to every client it read this wipe's answer to
        // the whole shard. The interest radius (208 m) is far past reading a
        // drum's notch, so this is shorter; at the lock the drums are seen
        // turning anyway.
        const DIAL_SHOW_CM: i64 = 3_000;
        let here = self.live_wslot(slot).map(|w| {
            let b = self.world.players[w].body;
            interest::body_cm(b.qx, b.qz)
        });
        for k in 0..self.world.mech_def.count as usize {
            let def = self.world.mech_def.defs[k];
            let m = self.world.arc.mechs[k];
            let near = here
                .zip(sim_core::spot::world(&self.world.haven, &def.spot))
                .is_some_and(|(at, (x, _, z))| {
                    let lock = ((x * 100.0) as i64, (z * 100.0) as i64);
                    interest::d2_cm(at, lock) <= DIAL_SHOW_CM * DIAL_SHOW_CM
                });
            let last = self.clients[slot].last_dials[k];
            let dials = if near {
                m.dials
            } else {
                last.map_or([0; sim_core::limits::MAX_DIALS], |(d, _)| d)
            };
            let seen = (dials, m.rest_until > self.world.tick);
            if last == Some(seen) {
                continue;
            }
            match protocol::encode_event_arc_dials(
                k as u8,
                &dials[..def.dials as usize],
                seen.1,
                &mut self.ev_buf,
            ) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].last_dials[k] = Some(seen);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }
        // This connection's own body: the slot `interest_for` settled, else
        // the lookup.
        let own = self
            .live_wslot(slot)
            .or_else(|| Self::world_slot_of(&self.world, self.clients[slot].id));
        // The glyphs this player reads, whenever the mask moves.
        if let Some(wslot) = own {
            let mask = self.world.players[wslot].glyphs;
            if self.clients[slot].last_glyphs != Some(mask) {
                match protocol::encode_event_glyphs(mask, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            self.clients[slot].last_glyphs = Some(mask);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // The ziggurat's open doors (wire v86), whenever they move.
        let bits = self.world.card_door_bits as u8;
        if self.clients[slot].last_doors != Some(bits) {
            match protocol::encode_event_card_doors(bits, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].last_doors = Some(bits);
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // What this player owns, whenever the sim's copy moves (a join's
        // first read, a refresh, a new session's reset to none).
        if let Some(wslot) = own {
            let owned = self.world.players[wslot].skins;
            if self.clients[slot].last_skins != Some(owned) {
                match protocol::encode_event_skins_owned(&owned, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].last_skins = Some(owned);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // Who everyone is (v85): up to `TAG_DRIP_PER_TICK` owed tags a tick,
        // lowest slot first; an empty slot clears without spending one. The
        // bit clears only when the push is accepted, so a full ring delays a
        // name and never loses one.
        let mut sent = 0;
        while sent < TAG_DRIP_PER_TICK {
            let Some(i) = self.clients[slot].tags_owed.first() else {
                break;
            };
            let row = self.tags.get(i).copied().unwrap_or_default();
            if row.id == 0 {
                self.clients[slot].tags_owed.remove(i);
                continue;
            }
            sent += 1;
            match protocol::encode_event_tag(
                row.id,
                &row.address,
                &row.name,
                row.pic,
                &row.guild,
                &mut self.ev_buf,
            ) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].tags_owed.remove(i);
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    self.clients[slot].tags_owed.remove(i);
                    ShardStats::bump(&stats.encode_range_errors);
                }
            }
        }

        // Who is a program (v107): `tags_owed`'s drip. A slot whose tenant
        // is not an agent (or is not here) owes nothing and clears for free;
        // the id sent is this tenancy's, so a later tenant of the slot is
        // never marked by it.
        let mut sent = 0;
        while sent < TAG_DRIP_PER_TICK {
            let Some(i) = self.clients[slot].agents_owed.first() else {
                break;
            };
            let target = self.clients.get(i).filter(|c| c.connected).map(|c| c.id);
            let Some(id) = target.filter(|_| self.standings_agent.get(i) == Some(&true)) else {
                self.clients[slot].agents_owed.remove(i);
                continue;
            };
            sent += 1;
            match protocol::encode_event_agent(id, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].agents_owed.remove(i);
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    self.clients[slot].agents_owed.remove(i);
                    ShardStats::bump(&stats.encode_range_errors);
                }
            }
        }

        // Whom each agent serves (v154): `agents_owed`'s drip. Only an agent
        // here is told about; the id is this tenancy's, so a later tenant
        // of the slot is never marked by it.
        let mut sent = 0;
        while sent < TAG_DRIP_PER_TICK {
            let Some(i) = self.clients[slot].crews_owed.first() else {
                break;
            };
            let target = self.clients.get(i).filter(|c| c.connected).map(|c| c.id);
            let Some(id) = target.filter(|_| self.standings_agent.get(i) == Some(&true)) else {
                self.clients[slot].crews_owed.remove(i);
                continue;
            };
            sent += 1;
            match protocol::encode_event_crew(id, self.crew_of[i], &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        self.clients[slot].crews_owed.remove(i);
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        return;
                    }
                }
                Err(_) => {
                    self.clients[slot].crews_owed.remove(i);
                    ShardStats::bump(&stats.encode_range_errors);
                }
            }
        }

        // What every body wears (v98): `tags_owed`'s shape, up to
        // `WORN_DRIP_PER_TICK` a tick. An empty world slot, or a body that
        // has never worn anything, has nothing to say. Only bodies this
        // client draws are told (`worn_visible`); the rest stay owed until
        // they are, so a crowd that comes into view at once (a respawn, a
        // teleport) is owed together and dressed in a few ticks, not one
        // body a tick.
        let visible = self.worn_visible(slot);
        for _ in 0..WORN_DRIP_PER_TICK {
            let Some(i) = self.clients[slot].worn_owed.and(&visible).first() else {
                break;
            };
            let (id, items, skins) = self.worn_seen[i];
            if id == 0 || !self.worn_dressed.contains(i) {
                self.clients[slot].worn_owed.remove(i);
            } else {
                match protocol::encode_event_worn(id, &items, &skins, &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            self.clients[slot].worn_owed.remove(i);
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            return;
                        }
                    }
                    Err(_) => {
                        self.clients[slot].worn_owed.remove(i);
                        ShardStats::bump(&stats.encode_range_errors);
                    }
                }
            }
        }

        // Recipe rows, same drip shape (the craft menu's data).
        let c = &self.clients[slot];
        let cc = &self.world.craft;
        if cc.recipe_count > 0 && c.recipes_cursor < cc.recipe_count as usize {
            match encode_event_recipes(cc, c.recipes_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].recipes_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Research rows, same drip shape (the tech tree panel's data).
        let c = &self.clients[slot];
        let rc = &self.world.research;
        if rc.row_count > 0 && c.research_cursor < rc.row_count as usize {
            match encode_event_research_rows(rc, c.research_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].research_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Piece-def rows, same drip shape (the build menu's data).
        let c = &self.clients[slot];
        let bc = &self.world.build;
        if bc.piece_count > 0 && c.piece_defs_cursor < bc.piece_count as usize {
            match encode_event_piece_defs(bc, c.piece_defs_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].piece_defs_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Harvested-set walk (join sync / resync, and every re-arm),
        // drip-fed, and read from the **tail down** like the piece walk
        // below, for its reason: the store swap-removes on every respawn and
        // every sapling that finishes, and the entry that moves is always the
        // tail, which this walk has already said (it may land in the owed
        // region and be said twice, a no-op) or, before the walk has said
        // anything, is still owed. Read upward, the moved tail could land
        // behind the cursor — a harvest missed while far off, skipped on the
        // walk back and drawn standing until its respawn, 20–45 min.
        // `sync_cursor` is the count still owed, `[0, sync_cursor)`; a reset
        // walk that has not started owes the whole store.
        //
        // The same window carries the regrowing trees (tree growth v0) in a
        // second message: a late joiner has to know a sapling is a sapling,
        // and when it will be grown, or it would walk through what it sees
        // as a full tree's trunk. Sent after the harvested batch, so a
        // reset has cleared both of the client's sets before any arrive.
        //
        // And the worn ore nodes in a third: a node half mined before the
        // joiner arrived is drawn half mined (`SUB_NODE_STAGE`).
        //
        // **Aimed**, like the piece walk below and from its anchor: what a
        // node's life says is where somebody gathered, so only the nodes in
        // range are said, and a re-arm owes the whole store again
        // (`arm_walks`) for the ones the new range holds. Held until there
        // is an anchor.
        let c = &self.clients[slot];
        let lives = &self.world.slot_lives;
        let anchor = c.piece_anchor_cm;
        let owed = if c.sync_reset {
            lives.len()
        } else {
            c.sync_cursor.min(lives.len())
        };
        if c.piece_anchor_valid && (c.sync_reset || owed > 0) {
            let mut cells = [(0u16, 0u16); SLOT_SYNC_BATCH];
            let mut grubbed = 0u64;
            let mut grows = [(0u16, 0u16, 0u32); protocol::GROW_SYNC_BATCH];
            let mut stages = [(0u16, 0u16, 0u8); protocol::NODE_STAGE_BATCH];
            let mut n_cells = 0usize;
            let mut n_grows = 0usize;
            let mut n_stages = 0usize;
            let mut scanned = 0usize;
            let entries = lives.entries();
            let w = &self.world;
            while scanned < owed
                && scanned < SYNC_SCAN_PER_TICK
                && n_cells < SLOT_SYNC_BATCH
                && n_grows < protocol::GROW_SYNC_BATCH
                && n_stages < protocol::NODE_STAGE_BATCH
            {
                let e = entries[owed - 1 - scanned];
                scanned += 1;
                if !interest::point_in_interest(anchor, interest::scatter_cell_cm(e.cx, e.cz)) {
                    continue;
                }
                if e.respawn_at != 0 {
                    cells[n_cells] = (e.cx, e.cz);
                    if e.hits == sim_core::gather::STUMP_GRUBBED {
                        grubbed |= 1 << n_cells;
                    }
                    n_cells += 1;
                } else if e.grown_at != 0 {
                    grows[n_grows] = (e.cx, e.cz, e.grown_at as u32);
                    n_grows += 1;
                } else if let Some(st) =
                    sim_core::gather::worn_stage(w.seed, &w.scatter, &w.haven, &w.gather, &e)
                {
                    stages[n_stages] = (e.cx, e.cz, st);
                    n_stages += 1;
                }
            }
            // A window whose second send is refused goes again whole next
            // tick; the client's sets take a repeat as a no-op.
            let reset = c.sync_reset;
            let mut said = true;
            if reset || n_cells > 0 {
                match encode_event_slot_sync(reset, &cells[..n_cells], grubbed, &mut self.ev_buf) {
                    Ok(len) => {
                        if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                            return;
                        }
                        ShardStats::bump(&stats.ev_sent);
                        // The reset is away, so the count starts here: a
                        // refusal below leaves this window owed, not done.
                        let c = &mut self.clients[slot];
                        c.sync_reset = false;
                        c.sync_cursor = owed;
                    }
                    Err(_) => {
                        ShardStats::bump(&stats.encode_range_errors);
                        said = false;
                    }
                }
            }
            if said && n_grows > 0 {
                match protocol::encode_event_slot_grow_sync(&grows[..n_grows], &mut self.ev_buf) {
                    Ok(len) => {
                        if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                            return;
                        }
                        ShardStats::bump(&stats.ev_sent);
                    }
                    Err(_) => {
                        ShardStats::bump(&stats.encode_range_errors);
                        said = false;
                    }
                }
            }
            if said && n_stages > 0 {
                match protocol::encode_event_node_stage(
                    false,
                    &stages[..n_stages],
                    &mut self.ev_buf,
                ) {
                    Ok(len) => {
                        if !send(Lane::Event, slot, &self.ev_buf[..len]) {
                            return;
                        }
                        ShardStats::bump(&stats.ev_sent);
                    }
                    Err(_) => {
                        ShardStats::bump(&stats.encode_range_errors);
                        said = false;
                    }
                }
            }
            // Past this window: its harvested, growing and worn entries are
            // said, and the rest of the standing damage had nothing to say.
            if said {
                self.clients[slot].sync_cursor = owed - scanned;
            }
        }

        // Placed-piece walk (join sync / resync), drip-fed like the
        // harvested set — and read from the **tail down**, which is the
        // one thing here worth understanding.
        //
        // The store swap-removes: taking entry `i` out moves the store's
        // *last* entry into the hole. A walk reading upward cannot survive
        // that, because the entry that moved can land below the cursor,
        // where the walk will never look again — so every removal had to
        // zero the cursor and re-send the world from scratch. Correct, and
        // unbounded: a full walk is `len / PIECE_SYNC_BATCH` ticks and a
        // raid removes pieces faster than that, so a client under one
        // could be walked back to the start every tick and never converge
        // at all (`reference/NETWORK.md` §9.2.1).
        //
        // Downward, the entry a swap-remove moves is always one this walk
        // has **already sent** — it comes off the tail, and the tail is
        // where the walk starts. It can only land in the not-yet-sent
        // region, where it is sent a second time and the client's
        // address-keyed apply dedups it, exactly as it dedups a piece that
        // also arrived by broadcast. So no removal can hide an entry from
        // the walk, the cursor only ever needs clamping to the store that
        // is actually there, and the walk finishes in a bounded number of
        // ticks no matter what a raid does. `piece_walk_completes` is what
        // says it finished.
        //
        // `piece_sync_cursor` therefore counts entries **still owed** —
        // `[0, cursor)` is what the client has not been sent — and
        // `piece_sync_reset` doubles as "this walk has not started", since
        // a fresh join and `ev_resync` both leave the cursor at 0, which is
        // also what a *finished* walk holds.
        //
        // What the walk no longer re-derives is an append. A piece placed
        // after the walk started lands on the tail, above the cursor, and
        // reaches the client as the EV_PIECE_PLACED broadcast that every
        // placement pushes — a refused push there calls `ev_resync`, which
        // re-arms this walk from the new tail, and a dropped event ring
        // does the same for everyone. That is the trade the paragraph
        // above buys. The deployable and backpack walks below make it too
        // (`NOW.md` §0n1 item 2), on the same seam: every runtime insert
        // into either store pushes its placement event (`deploy::
        // place_deploy`, `Backpacks::stand_up`), and the only other inserts
        // are boot-time (`stand_authored`, `restore`), before anyone is
        // connected.
        //
        // **And it is aimed** (class-S interest v0, `interest.rs`). The
        // walk streams what is within `PIECE_INTEREST_CM` of the anchor it
        // was armed at and skips the rest, so a joiner pays for the base
        // it landed beside rather than for every structure on the island;
        // walking `PIECE_REARM_CM` out from under that anchor re-arms the
        // walk at the new position, which is the class-D hysteresis band
        // spent as this walk's margin. The two rates are separate on
        // purpose: `PIECE_SCAN_BATCH` entries are *looked at* per tick, of
        // which at most `PIECE_SYNC_BATCH` are *said*, and a window that
        // says nothing still advances — silence is the filter working.
        //
        // The anchor itself is armed and re-armed by `arm_walks`, at the top
        // of this drip.
        let c = &self.clients[slot];
        let pieces = self.world.pieces.entries();
        let anchor = c.piece_anchor_cm;
        let owed = if c.piece_sync_reset {
            pieces.len()
        } else {
            c.piece_sync_cursor.min(pieces.len())
        };
        // No body to aim from (the join command is still queued): hold the
        // walk rather than aim it at the origin. It is owed a reset batch
        // either way, and this is a one-tick window.
        if c.piece_anchor_valid && (c.piece_sync_reset || owed > 0) {
            let window = PIECE_SCAN_BATCH.min(owed);
            // The band is filled HERE and stored nowhere (`PieceRec::dmg`).
            // A stack copy of the batch, not an allocation — wall 2 counts
            // the tick and this is `PIECE_SYNC_BATCH` records deep.
            let mut wire = [(PieceRec::default(), Frame::ZERO); PIECE_SYNC_BATCH];
            let mut n = 0usize;
            let mut scanned = 0usize;
            // Scanned from the TOP of the owed region down, because the
            // cursor names a contiguous prefix: stopping early has to
            // leave `[0, owed − scanned)` owed, and only a downward scan
            // makes what was consumed adjacent to what was already sent.
            for src in pieces[owed - window..owed].iter().rev() {
                scanned += 1;
                if !interest::rec_in_interest(anchor, src) {
                    continue;
                }
                // Every record names a live building (`Pieces`' contract).
                let frame = self
                    .world
                    .pieces
                    .frame(src.bld)
                    .copied()
                    .unwrap_or(Frame::ZERO);
                wire[n] = (*src, frame);
                wire[n].0.dmg = damage_band(src.hp, piece_hp_max(&self.world.build, src.row));
                n += 1;
                if n == PIECE_SYNC_BATCH {
                    break;
                }
            }
            // Turned back to store order, so a batch with nothing filtered
            // out of it is the same bytes this walk has always sent.
            wire[..n].reverse();
            let reset = c.piece_sync_reset;
            // Its removals are owed wherever this batch puts a record.
            for (r, _) in &wire[..n] {
                self.mark_held(slot, r.cx, r.cz);
            }
            let rest = owed - scanned;
            let done = |c: &mut ClientNetState| {
                c.piece_sync_reset = false;
                c.piece_sync_cursor = rest;
                // Counted where the cursor moves, not where the scan ran: a
                // refused ring push re-offers this same window next tick,
                // and a counter that bumped on the offer would report the
                // filter doing work it has not done yet.
                ShardStats::add(&stats.piece_sync_skipped, (scanned - n) as u64);
                if rest == 0 {
                    // The client now holds every piece the store had
                    // within its anchor's radius when this walk began.
                    // Counted here and nowhere else: an empty world — or
                    // one whose every piece is out of range — completes on
                    // the reset batch alone, which is the honest answer to
                    // "has this client got the world yet".
                    ShardStats::bump(&stats.piece_walk_completes);
                }
            };
            if n > 0 || reset {
                match encode_event_piece_sync(reset, &wire[..n], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            done(&mut self.clients[slot]);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            } else {
                // The whole window was out of range: no message, and the
                // walk still advances. This is the byte the filter saves.
                done(&mut self.clients[slot]);
            }
        }

        // Deploy-def rows, same drip shape (the deploy menu's data), and
        // the fire's warmth reach the HUD confirms a fire with (wire v102).
        let c = &self.clients[slot];
        let dc = &self.world.deploy;
        let heat = self.world.survival.exposure.heat_radius_cm;
        if dc.def_count > 0 && c.deploy_defs_cursor < dc.def_count as usize {
            match encode_event_deploy_defs(dc, heat, c.deploy_defs_cursor, &mut self.ev_buf) {
                Ok((len, took)) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].deploy_defs_cursor += took;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Placed-deployable walk (join sync / resync): the piece walk
        // above, line for line, over `world.deploys` (`NOW.md` §0n1 item
        // 2). Tail-down, so a decay removal mid-walk costs it nothing and
        // the cursor only needs clamping; aimed from the same anchor, so a
        // joiner pays for the deployables it landed beside. The one
        // difference is the owner's exemption (`interest::
        // owned_in_interest`): a client's own deployables are always owed,
        // because its map draws its beds wherever it stands.
        let c = &self.clients[slot];
        let deploys = self.world.deploys.entries();
        let anchor = c.piece_anchor_cm;
        let viewer = c.id;
        let owed = if c.deploy_sync_reset {
            deploys.len()
        } else {
            c.deploy_sync_cursor.min(deploys.len())
        };
        if c.piece_anchor_valid && (c.deploy_sync_reset || owed > 0) {
            let window = PIECE_SCAN_BATCH.min(owed);
            // The band, filled at the boundary — `PieceRec::dmg`'s note.
            let mut wire = [DeployRec::default(); DEPLOY_SYNC_BATCH];
            // Which of them burn right now. The lit bit is told only when it
            // changes (`EV_OVEN`), and only to clients in range, so a fire
            // lit before this client joined (or resynced) would stay dark
            // and cold on its screen until someone toggled it — and one put
            // out while it was away would burn there. Sent after the batch
            // it rides with: every converter's state, `Some(lit)`, except
            // that a reset batch, after which the client holds no fire, need
            // not say which are out.
            let mut lit = [None::<bool>; DEPLOY_SYNC_BATCH];
            let mut n = 0usize;
            let mut scanned = 0usize;
            for src in deploys[owed - window..owed].iter().rev() {
                scanned += 1;
                if !interest::deploy_in_interest(anchor, viewer, src, &self.world.pieces) {
                    // A shop is on everybody's map (`ui::map`), from
                    // anywhere: at most `MAX_SHOPS` extra records.
                    let Some(key) = self.for_sale(src) else {
                        continue;
                    };
                    if !self.shops_told.contains(&key) {
                        self.shops_told.push(key);
                    }
                }
                let dst = &mut wire[n];
                *dst = *src;
                dst.dmg = damage_band(src.hp, deploy_hp_max(&self.world.deploy, src.row));
                dst.keyed = src.has_lock
                    && self
                        .world
                        .deploys
                        .lock_keyed(src.cx, src.cz, src.level, src.loc);
                let oven = self
                    .world
                    .deploys
                    .oven_index(sim_core::deploy::box_key(
                        src.cx, src.cz, src.level, src.loc,
                    ))
                    .map(|i| self.world.deploys.oven_states()[i]);
                // A light's glow and a turret's lamp ride the same bit
                // (`power::Grid::lit`).
                lit[n] = oven
                    .filter(|o| o.is_converter())
                    .map(|o| o.lit)
                    .or_else(|| {
                        self.world.power.grid.lit(sim_core::deploy::box_key(
                            src.cx, src.cz, src.level, src.loc,
                        ))
                    });
                n += 1;
                if n == DEPLOY_SYNC_BATCH {
                    break;
                }
            }
            wire[..n].reverse();
            lit[..n].reverse();
            let reset = c.deploy_sync_reset;
            // Marked at the cell the predicate above measured, and only for
            // a record the anchor sent. The owner's exemption walks its own
            // from anywhere, and marking those tiles would hand it every
            // removal around them: a cheap bed beside a base would be a raid
            // radar on it. Its own removals reach it by id instead, and a
            // far shop's by `shops_told` (`route_events`).
            for d in &wire[..n] {
                let (x, z) = interest::deploy_cell(d, &self.world.pieces);
                if interest::point_in_interest(anchor, interest::cell_cm(x, z)) {
                    self.mark_held(slot, x, z);
                }
            }
            let rest = owed - scanned;
            let done = |c: &mut ClientNetState| {
                c.deploy_sync_reset = false;
                c.deploy_sync_cursor = rest;
                ShardStats::add(&stats.deploy_sync_skipped, (scanned - n) as u64);
                if rest == 0 {
                    ShardStats::bump(&stats.deploy_walk_completes);
                }
            };
            if n > 0 || reset {
                match encode_event_deploy_sync(reset, &wire[..n], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            done(&mut self.clients[slot]);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
                for (d, &l) in wire[..n].iter().zip(&lit[..n]) {
                    let on = match l {
                        Some(on) if on || !reset => on,
                        _ => continue,
                    };
                    let Ok(len) =
                        encode_event_oven(d.cx, d.cz, d.level, d.loc, on, 0, &mut self.ev_buf)
                    else {
                        ShardStats::bump(&stats.encode_range_errors);
                        continue;
                    };
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                    } else {
                        self.clients[slot].ev_resync();
                        ShardStats::bump(&stats.ev_resyncs);
                        return;
                    }
                }
                // The wires out of every part in the batch (`power.rs`), the
                // lit bits' reason: the walk carries no wire, and a joiner
                // would see a base's parts standing unwired.
                for d in wire[..n].iter() {
                    let key = sim_core::deploy::box_key(d.cx, d.cz, d.level, d.loc);
                    for w in self.world.deploys.power().wires() {
                        if w.from != key {
                            continue;
                        }
                        let Ok(len) = protocol::encode_event_wire(
                            w.from,
                            w.to,
                            w.out,
                            w.inp,
                            true,
                            &mut self.ev_buf,
                        ) else {
                            ShardStats::bump(&stats.encode_range_errors);
                            continue;
                        };
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                        } else {
                            self.clients[slot].ev_resync();
                            ShardStats::bump(&stats.ev_resyncs);
                            return;
                        }
                    }
                }
            } else {
                done(&mut self.clients[slot]);
            }
        }

        // Standing-backpack walk (join sync / resync): the deployable walk
        // again, over `world.backpacks` — tail-down, aimed, the owner
        // exempt. The exemption is what keeps a death bag on its owner's
        // map after a respawn far away and a resync (`ui/map.rs` finds
        // `own_bag` by id in this mirror). A carcass bag's owner is a
        // roster id, which no client is.
        let c = &self.clients[slot];
        let bags = self.world.backpacks.entries();
        let owed = if c.bag_sync_reset {
            bags.len()
        } else {
            c.bag_sync_cursor.min(bags.len())
        };
        if c.piece_anchor_valid && (c.bag_sync_reset || owed > 0) {
            let window = PIECE_SCAN_BATCH.min(owed);
            let mut batch = [WireBag::default(); BAG_SYNC_BATCH];
            let mut n = 0usize;
            let mut scanned = 0usize;
            for b in bags[owed - window..owed].iter().rev() {
                scanned += 1;
                if !interest::bag_in_interest(anchor, viewer, b) {
                    continue;
                }
                batch[n] = WireBag::of(b);
                n += 1;
                if n == BAG_SYNC_BATCH {
                    break;
                }
            }
            batch[..n].reverse();
            let rest = owed - scanned;
            let done = |c: &mut ClientNetState| {
                c.bag_sync_reset = false;
                c.bag_sync_cursor = rest;
                ShardStats::add(&stats.bag_sync_skipped, (scanned - n) as u64);
                if rest == 0 {
                    ShardStats::bump(&stats.bag_walk_completes);
                }
            };
            if n > 0 || c.bag_sync_reset {
                match encode_event_bag_sync(c.bag_sync_reset, &batch[..n], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            done(&mut self.clients[slot]);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            } else {
                done(&mut self.clients[slot]);
            }
        }

        // Loose-stack walk (ground items v0), drip-fed and read upward.
        //
        // **Keyed on the store's fingerprint rather than on an event**,
        // which is the one thing this walk does differently and the
        // reason is in `grounditem.rs`: a scatter and a despawn are both
        // silent, because litter does not deserve the reliable lane.
        // `(next_id, len)` is complete — every insert bumps `next_id`, so
        // a barrel that dropped one stack while a player took another
        // still reads as a change where a length would not.
        //
        // **Growth alone does not restart it.** Every insert appends and
        // bumps `next_id`, so when both moved by the same amount nothing
        // was removed, every record already sent is where it was, and the
        // walk carries on to the new tail. Landed arrows are loose stacks
        // (`spent.rs`): a fight lands them tick after tick, and a restart
        // per landing would never reach the newest ones.
        let c = &self.clients[slot];
        let fp = (
            self.world.ground_items.next_id(),
            self.world.ground_items.len(),
        );
        if c.gitem_seen != fp {
            let (seen_id, seen_len) = c.gitem_seen;
            let grew = fp.1 > seen_len && fp.0.wrapping_sub(seen_id) as usize == fp.1 - seen_len;
            let c = &mut self.clients[slot];
            if !grew {
                c.gitem_sync_cursor = 0;
                c.gitem_sync_reset = true;
            }
            c.gitem_seen = fp;
        }
        //
        // **And aimed**, from the class-S anchor like the walks above: a
        // stack says what was dropped and where (a death's spill, a throw's
        // origin), so only the ones in range are said and the rest are
        // scanned past. A re-arm restarts it with its reset (`arm_walks`),
        // so the client's set is the ground in range — it already takes a
        // reset on every take or despawn anywhere. Held until there is an
        // anchor.
        let c = &self.clients[slot];
        let n_gitems = self.world.ground_items.len();
        if c.piece_anchor_valid && (c.gitem_sync_reset || c.gitem_sync_cursor < n_gitems) {
            let anchor = c.piece_anchor_cm;
            let entries = self.world.ground_items.entries();
            let mut at = c.gitem_sync_cursor.min(n_gitems);
            let mut n = 0usize;
            let mut batch = [WireGItem::default(); GITEM_SYNC_BATCH];
            let mut scanned = 0usize;
            while at < n_gitems && n < GITEM_SYNC_BATCH && scanned < PIECE_SCAN_BATCH {
                let g = &entries[at];
                at += 1;
                scanned += 1;
                if !interest::point_in_interest(anchor, interest::body_cm(g.qx, g.qz)) {
                    continue;
                }
                let toss = self.world.ground_items.toss_of(g.id, self.world.tick);
                batch[n] = WireGItem::of(g).tossed(toss);
                n += 1;
            }
            if n > 0 || c.gitem_sync_reset {
                match encode_event_gitem_sync(c.gitem_sync_reset, &batch[..n], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            let c = &mut self.clients[slot];
                            c.gitem_sync_reset = false;
                            c.gitem_sync_cursor = at;
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            } else {
                // Nothing in range in this window: no message, and the
                // walk still advances.
                self.clients[slot].gitem_sync_cursor = at;
            }
        }

        // Plant walk (farming v2, wire v135): the deployable walk's shape
        // over `world.farm` — tail-down, aimed from the same anchor, the
        // planter exempt. Tail-down is what makes the store's swap-remove
        // harmless: a record moved below the cursor is sent again (the
        // client upserts by id), and one moved above it was already sent.
        // A plant planted after the walk began arrives as its EV_PLANT.
        let c = &self.clients[slot];
        let plants = self.world.farm.entries();
        let owed = if c.plant_sync_reset {
            plants.len()
        } else {
            c.plant_sync_cursor.min(plants.len())
        };
        if c.piece_anchor_valid && (c.plant_sync_reset || owed > 0) {
            let window = PIECE_SCAN_BATCH.min(owed);
            let mut batch = [protocol::WirePlant::default(); protocol::PLANT_SYNC_BATCH];
            let mut n = 0usize;
            let mut scanned = 0usize;
            for p in plants[owed - window..owed].iter().rev() {
                scanned += 1;
                let at = interest::body_cm(p.qx, p.qz);
                if !interest::owned_in_interest(anchor, viewer, p.owner, at) {
                    continue;
                }
                batch[n] = protocol::WirePlant::of(p, &self.world.cook.farm);
                n += 1;
                if n == protocol::PLANT_SYNC_BATCH {
                    break;
                }
            }
            batch[..n].reverse();
            let rest = owed - scanned;
            let done = |c: &mut ClientNetState| {
                c.plant_sync_reset = false;
                c.plant_sync_cursor = rest;
                ShardStats::add(&stats.plant_sync_skipped, (scanned - n) as u64);
                if rest == 0 {
                    ShardStats::bump(&stats.plant_walk_completes);
                }
            };
            if n > 0 || c.plant_sync_reset {
                match protocol::encode_event_plant_sync(
                    c.plant_sync_reset,
                    &batch[..n],
                    &mut self.ev_buf,
                ) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            done(&mut self.clients[slot]);
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            } else {
                done(&mut self.clients[slot]);
            }
        }

        // Arrows-in-bodies walk (wire v94): the spent store's entries that
        // have a host, drip-fed like the loose stacks. Keyed on the store's
        // change stamp: an arrow going into a body or coming out of one
        // restarts it, and nothing else moves what it sends — an arrow in a
        // body is drawn off the body, so its riding along costs no bytes.
        let stamp = self.world.spent.stamp();
        if self.clients[slot].lodged_seen != stamp {
            let c = &mut self.clients[slot];
            c.lodged_seen = stamp;
            c.lodged_sync_cursor = 0;
            c.lodged_sync_reset = true;
        }
        let c = &self.clients[slot];
        let spent = self.world.spent.entries();
        if c.lodged_sync_reset || c.lodged_sync_cursor < spent.len() {
            let mut batch = [WireLodged::default(); LODGED_SYNC_BATCH];
            let (mut n, mut at) = (0, c.lodged_sync_cursor.min(spent.len()));
            while at < spent.len() && n < LODGED_SYNC_BATCH {
                if spent[at].host != 0 {
                    batch[n] = WireLodged::of(&spent[at]);
                    n += 1;
                }
                at += 1;
            }
            if n > 0 || c.lodged_sync_reset {
                match encode_event_lodged_sync(c.lodged_sync_reset, &batch[..n], &mut self.ev_buf) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            let c = &mut self.clients[slot];
                            c.lodged_sync_reset = false;
                            c.lodged_sync_cursor = at;
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            } else {
                self.clients[slot].lodged_sync_cursor = at;
            }
        }

        // The open container's contents — unicast, and re-proved every
        // tick rather than trusted from the open.
        //
        // This is the whole security argument for the message, so it is
        // written here rather than left to the reader: an open grants
        // nothing. Every tick the server resolves the handle again and
        // spends the *same* `in_reach` the move verb will spend, on the
        // same quantized body position, against the same store — and, for
        // a box, the same `lock_passes` at the same plane address
        // (`World::move_item`'s `CONT_BOX` arm; `DOORS.md` §9.8). A forged
        // open of a box across the map resolves and fails reach, so it
        // yields the close below and not one slot. A real open of a box
        // the player then walks away from does the same. A locked box a
        // stranger opens — or one that locks while their panel is up —
        // does the same again, deliberately through the same close and
        // not a new refusal: the sim already refuses every mutation, and
        // a view that kept streaming a locked box's slots read-only would
        // be raid intelligence the lock exists to hide. The set of
        // containers a client can see is therefore exactly the set it can
        // move items in — which is the quantize-both-sides law applied to
        // containers, and the reason a refusal can never disagree with
        // what the panel was drawn from.
        let c = &self.clients[slot];
        if c.own_wslot != usize::MAX && c.open_cont_kind != CONT_SELF {
            let (kind, handle) = (c.open_cont_kind, c.open_cont_handle);
            let p = &self.world.players[c.own_wslot];
            // A corpse resolves nothing. `World::die` keeps the slot, the
            // body and the position — that is what the death screen is
            // made of — so reach and the lock both still say yes at the
            // address the player fell on, and the subscription would go on
            // paying. Nothing on the death path shuts it: `die` writes no
            // client state, and the open is not a command the sim ever
            // hears, so this resolution is the only place that can.
            //
            // It belongs *here*, in the resolution, rather than at the
            // action: refusing the open would leave a panel opened while
            // alive streaming through the death, which is the same bug
            // wearing the fix's clothes. Falling through to `None` shuts
            // both mouths with the message that is already encoded below.
            //
            // And it is the sentence above, not a new rule: the move verb
            // resolves through `World::live_slot_of`, so a corpse moves no
            // item — a corpse that could still *see* a box would be
            // exactly the see-but-cannot-move split this view exists to
            // forbid. Dying next to your own loot must not buy you a
            // camera on the raider emptying it.
            // A box shut by its lock, rather than gone or out of reach —
            // the one close the player is owed a reason for.
            let mut lock_refused = false;
            // Another player's bag or a sleeper's pack inside THE GATE's
            // safe zone: the move verb refuses it (`REFUSE_M_SAFE`, Rust's
            // "No Looting"), so the view must not stream it either — else
            // anyone at the gate reads every parked sleeper's kit.
            let mut safe_refused = false;
            let live = if p.dead {
                None
            } else {
                match kind {
                    CONT_BAG => self
                        .world
                        .backpacks
                        .index_of_id(handle)
                        .filter(|&i| self.world.bag_reachable(i, c.own_wslot))
                        .filter(|&i| {
                            let w = &self.world;
                            let ok = w.backpacks.may_loot(i, p.id, &w.haven.town);
                            safe_refused = !ok;
                            ok
                        }),
                    CONT_BOX => self
                        .world
                        .deploys
                        .box_index(handle)
                        .filter(|&i| self.world.box_reachable(i, c.own_wslot))
                        .filter(|&i| {
                            // The box's own slot, the move path's address
                            // byte for byte: free placement puts several
                            // bodies in one cell, and slot 0's lock is not
                            // this box's. An oven carries no lock
                            // (`lockable`) and passes as bare.
                            let b = self.world.deploys.boxes()[i];
                            // A turret's rounds are shown only to the hands
                            // it answers to, as the move verb allows them
                            // (`World::move_item`): its ammo count is raid
                            // intelligence. A shop's stock is anyone's look.
                            let ok = self
                                .world
                                .deploys
                                .lock_passes(b.cx, b.cz, b.level, b.loc, p.id)
                                && (self.world.deploys.oven_states()[i].arch
                                    != sim_core::deploy::ARCH_TURRET
                                    || sim_core::shop::may_edit(
                                        &self.world.pieces,
                                        &self.world.deploys,
                                        i,
                                        p.id,
                                    ));
                            lock_refused = !ok;
                            ok
                        }),
                    // A world container resolves against the store, never
                    // against terrain: `worldcont::open` already paid the
                    // `terrain::scatter` that proved the cell, and paying
                    // it again here would be ~60 `noise2` evaluations per
                    // open panel per tick — the cold-scatter spike
                    // `occupy.rs` exists to refuse, in the one loop that
                    // runs for every connected client. It kept the floor
                    // the crate stands on (`qy`), so the storey and the
                    // line are asked here without paying it again. An unopened cell
                    // resolves to nothing, which is correct: there is no
                    // container there yet.
                    CONT_WORLD => self
                        .world
                        .world_conts
                        .index_of(handle)
                        .filter(|&i| self.world.world_cont_reachable(i, c.own_wslot)),
                    // A sleeper's pack: the move verb's own resolution, so
                    // a sleeper that woke, died or was evicted shuts it,
                    // and its own safe-zone rule (`World::move_item`).
                    CONT_BODY => self
                        .world
                        .body_loot_index(handle, c.own_wslot)
                        .filter(|&i| {
                            let b = self.world.players[i].body;
                            let ok = !sim_core::town::safe(
                                &self.world.haven.town,
                                b.qx as f32 * sim_core::movement::POS_XZ_Q,
                                b.qz as f32 * sim_core::movement::POS_XZ_Q,
                            );
                            safe_refused = !ok;
                            ok
                        }),
                    // **The body does not ride here any more.** It had
                    // this arm from armor v1 to 2026-08-28 and resolved
                    // to `Some(0)` — no store, no reach, no lock, the one
                    // kind for which every line of this resolution was a
                    // formality. That is precisely why it was moved to
                    // its own stream below (`ClientNetState::last_wear`):
                    // sharing the slot bought nothing and evicted the
                    // wear view whenever a box opened.
                    //
                    // `open_container` refuses `CONT_WEAR` outright, so
                    // this field cannot hold it and the arm is gone
                    // rather than left answering. Falling to `None` is
                    // the safe direction if it ever did: a close costs a
                    // panel that is being fed by the other stream anyway.
                    _ => None,
                }
            };
            match live {
                // Gone, out of reach, or behind a lock that does not know
                // this hand. Same message every way, and deliberately:
                // "the bag despawned", "you walked away" and "it locked"
                // are one fact to a panel, which is that it must shut. The
                // client is told rather than left holding a view the
                // server has stopped feeding — a stale panel is where a
                // player drags into a container that is not there and
                // reads the refusal as the game breaking.
                None => {
                    // The lock says why, ahead of the close: `E` on a box
                    // that does not know you was a panel that shut with no
                    // word, where a drag into it already said this.
                    if lock_refused {
                        if let Ok(len) = encode_event_deploy_refused(
                            sim_core::deploy::REFUSE_D_OWNER as u8,
                            &mut self.ev_buf,
                        ) {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                    }
                    // And the safe zone, as the move verb says it: the
                    // client's "No Looting" toast.
                    if safe_refused {
                        if let Ok(len) = encode_event_move_refused(
                            sim_core::inventory::REFUSE_M_SAFE as u8,
                            kind,
                            0,
                            CONT_SELF,
                            0,
                            &mut self.ev_buf,
                        ) {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                            }
                        }
                    }
                    match encode_event_cont_sync(CONT_SELF, 0, true, &[], &mut self.ev_buf) {
                        Ok(len) => {
                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                ShardStats::bump(&stats.ev_sent);
                                self.clients[slot].close_container();
                                self.clients[slot].cont_shown = false;
                            } else {
                                return;
                            }
                        }
                        Err(_) => ShardStats::bump(&stats.encode_range_errors),
                    }
                }
                Some(i) => {
                    let width = slots_in(kind);
                    let mut now = [ItemStack::default(); INV_SLOTS];
                    // **Through `World::cont_slot`, never a store directly.**
                    // This read used to be its own two-way dispatch —
                    // `if kind == CONT_BAG { backpacks } else { deploys }`
                    // — which was correct while two ground kinds existed
                    // and became a silent defect the day a third landed:
                    // `CONT_WORLD` fell through the `else` and indexed
                    // `deploys.box_slot` with a `world_conts` index, so
                    // the pad's crate drew a deploy box's contents. It
                    // never panicked (64 world containers index safely
                    // into 1 024 deploys) and no gate named `CONT_WORLD`
                    // here, so world containers v0 shipped with its panel
                    // wired to the wrong store and every wall green. The
                    // kinds are wire `u8`s and cannot be matched
                    // exhaustively, so the defence is arithmetic having
                    // one owner: `cont_slot` is that owner, and the drip
                    // asks it rather than answering again.
                    //
                    // `own_wslot` was passed for the `CONT_SELF` arm the
                    // drip can never reach — the honest argument rather
                    // than a placeholder, so the call would stay correct
                    // if that guard ever moved. **It is load-bearing as
                    // of armor v1** and that is worth recording: the fifth
                    // kind is `CONT_WEAR`, which reads `players[slot].worn`,
                    // so this argument now selects a body on every wear
                    // drip. Passing a placeholder here would have been
                    // free for four kinds and drawn every player the wrong
                    // armor on the fifth.
                    for (s, out) in now.iter_mut().enumerate().take(width) {
                        *out = self.world.cont_slot(c.own_wslot, kind, s as u8, i);
                    }
                    // At most `width` slots can differ and `width` is at
                    // most `INV_SLOTS`, which is `CONT_SYNC_BATCH` — so the
                    // diff never overflows the message and never needs a
                    // cursor. That is why this walk has no `reset` to
                    // restart, unlike every sync above it.
                    let mut changed = [InvSlot::default(); CONT_SYNC_BATCH];
                    let mut n_changed = 0usize;
                    for (s, (now, last)) in now.iter().zip(c.last_cont.iter()).enumerate() {
                        if now != last {
                            changed[n_changed] = InvSlot {
                                slot: s as u8,
                                stack: *now,
                            };
                            n_changed += 1;
                        }
                    }
                    // An open sends even when nothing changed: "you opened
                    // an empty box" is a fact, and a panel with no message
                    // behind it is a panel that never draws.
                    if c.open_cont_reset || n_changed > 0 {
                        match encode_event_cont_sync(
                            kind,
                            handle,
                            c.open_cont_reset,
                            &changed[..n_changed],
                            &mut self.ev_buf,
                        ) {
                            Ok(len) => {
                                if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                    ShardStats::bump(&stats.ev_sent);
                                    let c = &mut self.clients[slot];
                                    let opened = c.open_cont_reset;
                                    c.open_cont_reset = false;
                                    c.last_cont = now;
                                    c.cont_shown = true;
                                    // The lid, heard by whoever is near —
                                    // once, off the player's own open: a
                                    // seat mirroring it (`sync_seat_container`)
                                    // opened nothing in the world.
                                    if opened && slot < MAX_PLAYERS {
                                        let id = c.id;
                                        let deed = if kind == CONT_BAG || kind == CONT_BODY {
                                            DEED_OPEN_BAG
                                        } else {
                                            DEED_OPEN_BOX
                                        };
                                        self.hear(id, deed, NO_ITEM);
                                    }
                                    // Whether what was opened is burning,
                                    // told to the hand that opened it: the
                                    // lit bit is broadcast only when it
                                    // changes (`EV_OVEN`), so a fire lit
                                    // before this client arrived would
                                    // otherwise offer TURN ON while it
                                    // burns. Absolute, so a repeat is free.
                                    // `i` indexes the box store only for
                                    // a box: a bag's or a crate's index is
                                    // into its own store.
                                    let st = (opened && kind == CONT_BOX)
                                        .then(|| self.world.deploys.oven_states().get(i).copied())
                                        .flatten()
                                        .filter(|st| {
                                            st.is_converter()
                                                || st.arch == sim_core::deploy::ARCH_RESEARCH
                                        });
                                    if let Some(st) = st {
                                        let b = self.world.deploys.boxes()[i];
                                        if let Ok(len) = encode_event_oven(
                                            b.cx,
                                            b.cz,
                                            b.level,
                                            b.loc,
                                            st.lit,
                                            0,
                                            &mut self.ev_buf,
                                        ) {
                                            if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                                ShardStats::bump(&stats.ev_sent);
                                            }
                                        }
                                    }
                                } else {
                                    return;
                                }
                            }
                            Err(_) => ShardStats::bump(&stats.encode_range_errors),
                        }
                    }
                    // A vending machine's offers and stock (`shop.rs`), owed
                    // to whoever has it open: on the open, and again whenever
                    // what the shop panel shows moves.
                    // An auto turret's list, the same way (`turret.rs`).
                    if kind == CONT_BOX && self.world.deploys.turret_index(handle).is_some() {
                        let viewer = self.world.players[self.clients[slot].own_wslot].id;
                        let view = self.turret_view(i, viewer);
                        if self.clients[slot].last_turret != Some(view) {
                            match protocol::encode_event_turret(&view, &mut self.ev_buf) {
                                Ok(len) => {
                                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                        ShardStats::bump(&stats.ev_sent);
                                        self.clients[slot].last_turret = Some(view);
                                    } else {
                                        return;
                                    }
                                }
                                Err(_) => ShardStats::bump(&stats.encode_range_errors),
                            }
                        }
                    }
                    if kind == CONT_BOX && self.world.deploys.vending_index(handle).is_some() {
                        let viewer = self.world.players[self.clients[slot].own_wslot].id;
                        let view = self.shop_view(i, viewer);
                        if self.clients[slot].last_shop != Some(view) {
                            match protocol::encode_event_shop(&view, &mut self.ev_buf) {
                                Ok(len) => {
                                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                                        ShardStats::bump(&stats.ev_sent);
                                        self.clients[slot].last_shop = Some(view);
                                    } else {
                                        return;
                                    }
                                }
                                Err(_) => ShardStats::bump(&stats.encode_range_errors),
                            }
                        }
                    }
                }
            }
        } else if c.open_cont_kind == CONT_SELF && c.cont_shown {
            // The client shut it. Say so back (see `ActionMsg::Container`).
            match encode_event_cont_sync(CONT_SELF, 0, true, &[], &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].cont_shown = false;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // **The body, beside the container and never instead of it.**
        //
        // `CONT_WEAR` used to ride the subscription above, so opening a
        // box evicted the wear view and the route from a looted helmet to
        // a head was: take it, close the box, open the inventory, drag
        // again (`NOW.md` §0eq item 4). It rides its own stream now, for
        // the reason `ClientNetState::last_wear` states: it is the one
        // `is_own` kind, so it has no handle to resolve, no reach to
        // re-prove and no lock to pass — the whole resolution the block
        // above spends its length on says `Some(0)` for this kind and
        // always did. What is left when that is gone is a two-slot diff.
        //
        // It is deliberately not gated on a panel being up. A view the
        // client did not ask for costs nothing while nothing changes —
        // the shadow below sends only differences — and gating it on an
        // open would put back the press, the race and the eviction in one
        // step. The quantize-both-sides law is untouched: a wear move is
        // refused on `players[slot].worn`, which is the array this drip
        // reads, so the panel and the refusal cannot disagree.
        //
        // A dead player still has a body and it is still fed. Unlike a
        // box there is nothing here that can despawn, lock or move out of
        // reach, so `None` would name no fact — and the death screen's
        // panel showing what the corpse is wearing is the truth.
        let c = &self.clients[slot];
        if c.own_wslot != usize::MAX {
            let wslot = c.own_wslot;
            let mut now = [ItemStack::default(); WEAR_SLOTS];
            // Through `World::cont_slot` for the reason spelled at length
            // above: the arithmetic that turns a kind and a slot into a
            // stack has one owner, and a second reader of `worn` here
            // would be the `CONT_WORLD` defect waiting to happen again.
            // The handle is 0 and means it — this kind resolves to the
            // body of `wslot` and to nothing else.
            for (s, out) in now.iter_mut().enumerate() {
                *out = self.world.cont_slot(wslot, CONT_WEAR, s as u8, 0);
            }
            let c = &self.clients[slot];
            let mut changed = [InvSlot::default(); CONT_SYNC_BATCH];
            let mut n_changed = 0usize;
            for (s, (now, last)) in now.iter().zip(c.last_wear.iter()).enumerate() {
                if now != last {
                    changed[n_changed] = InvSlot {
                        slot: s as u8,
                        stack: *now,
                    };
                    n_changed += 1;
                }
            }
            if c.wear_reset || n_changed > 0 {
                match encode_event_cont_sync(
                    CONT_WEAR,
                    0,
                    c.wear_reset,
                    &changed[..n_changed],
                    &mut self.ev_buf,
                ) {
                    Ok(len) => {
                        if send(Lane::Event, slot, &self.ev_buf[..len]) {
                            ShardStats::bump(&stats.ev_sent);
                            let c = &mut self.clients[slot];
                            c.wear_reset = false;
                            c.last_wear = now;
                        } else {
                            return;
                        }
                    }
                    Err(_) => ShardStats::bump(&stats.encode_range_errors),
                }
            }
        }

        // Inventory diff against the last successfully queued copy.
        let c = &self.clients[slot];
        if c.own_wslot == usize::MAX {
            return; // join still queued; no inventory to speak of
        }
        let inv: [ItemStack; INV_SLOTS] = self.world.players[c.own_wslot].inv;
        let mut changed = [InvSlot::default(); INV_SLOTS];
        let mut n_changed = 0usize;
        for (i, (now, last)) in inv.iter().zip(c.last_inv.iter()).enumerate() {
            if now != last {
                changed[n_changed] = InvSlot {
                    slot: i as u8,
                    stack: *now,
                };
                n_changed += 1;
            }
        }
        if n_changed > 0 {
            match encode_event_inv(&changed[..n_changed], &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        self.clients[slot].last_inv = inv;
                    } else {
                        return;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }

        // Craft-queue diff against the last successfully queued copy. The
        // shadow includes the head timer: a completed unit that leaves the
        // queue shape identical (batch of N, next unit starts) still moves
        // `craft_done_at`, and the client re-anchors its countdown.
        let c = &self.clients[slot];
        let p = &self.world.players[c.own_wslot];
        let (jobs, done_at): ([CraftJob; CRAFT_QUEUE], u64) = (p.jobs, p.craft_done_at);
        if jobs != c.last_jobs || done_at != c.last_done_at {
            let live = jobs
                .iter()
                .position(|j| j.remaining == 0)
                .unwrap_or(CRAFT_QUEUE);
            let eta = done_at.saturating_sub(self.world.tick).min(u16::MAX as u64) as u16;
            match encode_event_craft_q(&jobs[..live], eta, &mut self.ev_buf) {
                Ok(len) => {
                    if send(Lane::Event, slot, &self.ev_buf[..len]) {
                        ShardStats::bump(&stats.ev_sent);
                        let c = &mut self.clients[slot];
                        c.last_jobs = jobs;
                        c.last_done_at = done_at;
                    }
                }
                Err(_) => ShardStats::bump(&stats.encode_range_errors),
            }
        }
    }

    /// Resolve the world slot player `id` landed in (join order is
    /// deterministic but not slot-aligned with connections). Asked per
    /// client, per swing, shot and heard deed every tick, so it goes through
    /// the sim's id → slot hint (`World::player_slot`) instead of a scan of
    /// all `MAX_PLAYERS` bodies, one cache line each.
    fn world_slot_of(world: &World, id: u32) -> Option<usize> {
        world.player_slot(id)
    }

    /// Does connection `slot`'s class-D interest array describe this tick?
    ///
    /// `interest_for` gives up before pass 1 when the connection has no
    /// live body — a join command still queued, or a world slot whose
    /// tenant changed under it — and returns **without touching
    /// `interest`**, so the array is not "empty", it is meaningless.
    /// Anything reading it as a routing filter has to ask this first, or
    /// it reads "interested in nobody" off a client that has simply not
    /// been measured yet and mutes it. Named once and used by both the
    /// producer and the consumer, so the two cannot drift.
    fn interest_settled(&self, slot: usize) -> bool {
        let c = &self.clients[slot];
        c.own_wslot != usize::MAX
            && self.world.players[c.own_wslot].active
            && self.world.players[c.own_wslot].id == c.id
    }

    /// May connection `slot` be told that body `subject` did something?
    ///
    /// The class-D interest set read as a routing filter for a
    /// **body-addressed instant** — an event whose whole payload is "this
    /// player did a visible thing", which carries no position because the
    /// snapshot already said where the body is, and which leaves no
    /// residue if it is never delivered. `EV_SWING` is the first arm to
    /// use it; `EV_SHOT` and `EV_IMPACT` are the same shape and are the
    /// intended next two, which is why this is a method rather than an
    /// expression inlined in one arm.
    ///
    /// **Only for instants.** A state change may not be filtered this way,
    /// and `EV_PIECE_REMOVED`'s arm says why at length: an absence that
    /// nothing re-derives is a wall standing in a client's world forever.
    /// An unheard swing is an arm that did not move on a screen that was
    /// not looking at it.
    ///
    /// `subject_wslot` is passed in rather than resolved here because the
    /// caller hoists it out of the per-client loop — one `world_slot_of`
    /// scan per event, not one per connection.
    ///
    /// Three pass-throughs, each load-bearing:
    ///
    /// - **The subject's own connection.** A body is never a candidate for
    ///   itself (`interest_for` pass 1: `p.id != c.id`), so
    ///   `interest[own]` is false *by construction* and filtering on it
    ///   alone would silently drop the copy the actor gets. That copy is
    ///   one message per event rather than one per client, and
    ///   `gather_wire.rs`'s `a_swing_reaches_every_client_not_just_the_swinger`
    ///   pins it.
    /// - **A roster slot** (the heli's gun): the roster's own interest,
    ///   `m_interest`, under the same unsettled rule below.
    /// - **A subject with no world slot.** Nothing to index; fail open.
    /// - **A recipient whose interest is unsettled** (above). This is the
    ///   one that bites, and it fails open: a filter that guesses is worse
    ///   than one that waits a tick. Unlike the class-S anchor
    ///   (`filter_anchor`), a client cannot hold this open — interest is
    ///   measured every tick, whatever its ring — so it lasts only while
    ///   the join is queued.
    fn body_event_visible(&self, slot: usize, subject: u32, subject_wslot: Option<usize>) -> bool {
        let c = &self.clients[slot];
        if c.id == subject {
            return true;
        }
        // A roster slot's fact — the heli's gun (`heli.rs`), which no world
        // slot names — is filtered by the roster's own interest, or a burst
        // would reach the whole island.
        if let Some(m) = mob::slot_of_id(subject) {
            return !self.interest_settled(slot) || c.m_interest[m];
        }
        let Some(w) = subject_wslot else {
            return true;
        };
        !self.interest_settled(slot) || c.interest[w]
    }

    /// Does connection `slot` have roster slot `subject` (a tagged mob id)
    /// in interest? `body_event_visible`'s roster half, for a fact that is
    /// not a body broadcast — a sentry's lock.
    fn roster_event_visible(&self, slot: usize, subject: u32) -> bool {
        match mob::slot_of_id(subject) {
            Some(m) => !self.interest_settled(slot) || self.clients[slot].m_interest[m],
            None => false,
        }
    }

    /// A far report (v113) of `kind` at body quanta `(qx, qy, qz)`, its
    /// planar place snapped to `q_m` whole metres (1 for the metre itself)
    /// and its height to a quarter of that: where it was in planar
    /// centimetres, and the encoded event. `None` for a place the report's
    /// whole-metre fields cannot carry.
    ///
    /// The height is coarsened with the plane because the client holds the
    /// terrain: an exact metre of height narrows a planar cell to a contour
    /// line, or to a base's floor.
    fn report(kind: u8, qx: i32, qy: i32, qz: i32, q_m: i64) -> Option<FarReport> {
        let at = interest::body_cm(qx, qz);
        let snap = |m: i64, q: i64| m.div_euclid(q) * q + q / 2;
        let m = |cm: i64| u16::try_from(snap(cm / 100, q_m)).ok();
        let y = i16::try_from(snap(qy as i64 / 100, (q_m / 4).max(1))).ok()?;
        let mut buf = [0u8; 16];
        let n = encode_event_report(kind, m(at.0)?, y, m(at.1)?, &mut buf).ok()?;
        Some((at, buf, n))
    }

    /// One shot's or blast's report to the metre, for a listener inside the
    /// class-S radius, and what `send_report` snaps for the rest: a far
    /// listener wants a bearing to play a far crack from (`render/audio.rs`
    /// `far_reports`) and is owed no more — the metre would be a position
    /// fix on a shooter it cannot see. `None` when it cannot be carried.
    fn reports(kind: u8, qx: i32, qy: i32, qz: i32) -> Option<FarReports> {
        Some((Self::report(kind, qx, qy, qz, 1)?, (kind, qx, qy, qz)))
    }

    /// Send `slot` the report in `r` that its distance earns, if it is
    /// within `reach_cm` at all: to the metre inside the class-S radius,
    /// past it snapped to the finest of `REPORT_FAR_Q_M` that is about an
    /// eighth of the distance. True when one was sent.
    ///
    /// Past the metre no edge is measured to the exact place, or each would
    /// be a range ring on the source that a listener could step across: the
    /// band is chosen from the centre of the coarsest cell, which every far
    /// report names, and the reach is measured to the centre of the cell
    /// this report names. Neither then says more than the report itself; the
    /// reach moves by up to that cell's half-diagonal (23 m to 90 m inside a
    /// gun's 400 m).
    fn send_report(
        &self,
        slot: usize,
        r: &FarReports,
        reach_cm: i64,
        send: &mut impl FnMut(Lane, usize, &[u8]) -> bool,
    ) -> bool {
        let ((at, fine, n), (kind, qx, qy, qz)) = *r;
        let Some(d2) = self.d2_body_cm(slot, at) else {
            return false;
        };
        let near = interest::PIECE_INTEREST_CM;
        if d2 <= near * near {
            return send(Lane::Event, slot, &fine[..n]);
        }
        let coarsest = REPORT_FAR_Q_M[REPORT_FAR_Q_M.len() - 1];
        let Some(dc2) = self.d2_body_cm(slot, Self::far_cell_cm(at, coarsest)) else {
            return false;
        };
        // The cell that is an eighth of the distance: `q` m out to `8q` m.
        let q_m = REPORT_FAR_Q_M
            .into_iter()
            .find(|&q| dc2 <= (q * 800) * (q * 800))
            .unwrap_or(coarsest);
        let Some(dq2) = self.d2_body_cm(slot, Self::far_cell_cm(at, q_m)) else {
            return false;
        };
        if dq2 > reach_cm * reach_cm {
            return false;
        }
        match Self::report(kind, qx, qy, qz, q_m) {
            Some((_, far, m)) => send(Lane::Event, slot, &far[..m]),
            None => false,
        }
    }

    /// The centre, in planar centimetres, of the `q_m` m report cell that
    /// holds `at`: the place a far report on that grid names (`report`).
    fn far_cell_cm(at: (i64, i64), q_m: i64) -> (i64, i64) {
        let c = |cm: i64| ((cm / 100).div_euclid(q_m) * q_m + q_m / 2) * 100;
        (c(at.0), c(at.1))
    }

    /// The squared planar distance, in centimetres, from `slot`'s body to
    /// `at`. `None` for a client with no body in the world, which hears
    /// nothing from afar.
    fn d2_body_cm(&self, slot: usize, at: (i64, i64)) -> Option<i64> {
        let b = self.world.players[self.live_wslot(slot)?].body;
        Some(interest::d2_cm(interest::body_cm(b.qx, b.qz), at))
    }

    /// Where connection `slot`'s class-S filters measure from: its walks'
    /// anchor, or — while that is not armed (a join, an `ev_resync`) —
    /// where its body stands now. `None` with no body at all, and the
    /// caller then sends nothing: an unarmed anchor always has reset walks
    /// owed behind it (`ClientNetState::ev_resync`, a fresh join), and they
    /// re-derive every record in range once it is armed.
    ///
    /// This used to be a fail-open — an unarmed anchor passed every event —
    /// which was a radar for as long as a client could keep its anchor
    /// unarmed, and one that throttles its own stream could do that
    /// indefinitely: the drip that arms it returned early on a full ring.
    /// The drip now arms it first (`arm_walks`), and this covers the rest.
    fn filter_anchor(&self, slot: usize) -> Option<(i64, i64)> {
        let c = &self.clients[slot];
        if c.piece_anchor_valid {
            return Some(c.piece_anchor_cm);
        }
        let b = self.world.players[self.live_wslot(slot)?].body;
        Some(interest::body_cm(b.qx, b.qz))
    }

    /// May connection `slot` be told about something that happened at
    /// world point `at_cm` (centimetres)?
    ///
    /// The **position-addressed** twin of `body_event_visible`, for an
    /// event that names a place rather than a body — `EV_IMPACT`, a knock,
    /// a fire, a node. Those cannot use class-D interest at all: an arrow's
    /// stop point is not an entity and has no world slot, so the question
    /// is a distance and the set to measure it against is the class-S
    /// anchor `EV_PIECE_PLACED` already filters on (`filter_anchor`). Same
    /// predicate, same anchor.
    ///
    /// **This one is not free the way the body filter is.** A client
    /// discards a swing or a shot it cannot hang on a body by itself
    /// (`render/tracer.rs` says so in as many words), so filtering those
    /// removes nothing that was ever drawn. A decal needs no body — it is
    /// placed at the point — so `render/decal.rs` will happily spawn one
    /// 500 m away, claim a slot from a fixed pool and **evict a mark at
    /// the player's feet for one that is sub-pixel**. That eviction is the
    /// thing this removes; the visible cost is a 0.22 m quad past 208 m,
    /// which is under a pixel at any sane field of view.
    fn point_event_visible(&self, slot: usize, at_cm: (i64, i64)) -> bool {
        self.filter_anchor(slot)
            .is_some_and(|a| interest::point_in_interest(a, at_cm))
    }

    /// `point_event_visible` with the owner's exemption
    /// (`interest::owned_in_interest`): a record of `owner`'s at `at_cm`.
    /// The owner hears it from anywhere, because its walks send it its own
    /// records from anywhere.
    fn owned_event_visible(&self, slot: usize, owner: u32, at_cm: (i64, i64)) -> bool {
        owner == self.clients[slot].id || self.point_event_visible(slot, at_cm)
    }

    /// Where the structure at address `(cx, cz, level, loc)` stands, and its
    /// owner (0 for a piece, which has none on any walk), for the class-S
    /// filters: a deployable's cell (`interest::deploy_cell`), a piece's
    /// record's cell — the walks' own readings. `None` for an address the
    /// grid cannot name (a spelled id, no place at all) whose record is
    /// already gone.
    fn struct_at(
        &self,
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    ) -> Option<(u32, (i64, i64))> {
        // A lab's seal stands nowhere near its address (`lab::seal_addr`).
        if let Some(at) = sim_core::lab::seal_of(deploy, (cx, cz, level, loc))
            .and_then(|k| sim_core::lab::seal_at(&self.world.haven.marks, k))
        {
            return Some((0, ((at.x * 100.0) as i64, (at.z * 100.0) as i64)));
        }
        if deploy {
            if let Some(d) = self.world.deploys.find(cx, cz, level, loc) {
                let (x, z) = interest::deploy_cell(d, &self.world.pieces);
                return Some((d.owner, interest::cell_cm(x, z)));
            }
        } else if let Some(r) = self.world.pieces.find(cx, cz, level, loc) {
            return Some((0, interest::cell_cm(r.cx, r.cz)));
        }
        sim_core::build::spelled_id(cx, cz, level, loc)
            .is_none()
            .then(|| (0, interest::cell_cm(cx, cz)))
    }

    /// The world slots whose wear connection `slot` may be told (v98): its
    /// own body and the bodies its class-D interest draws. A body out of
    /// interest stays owed (`worn_owed`), so it is dressed the tick it is
    /// drawn and a stranger across the island is not inventoried.
    fn worn_visible(&self, slot: usize) -> crate::client::PlayerSet {
        let mut m = crate::client::PlayerSet::EMPTY;
        if !self.interest_settled(slot) {
            return m;
        }
        let c = &self.clients[slot];
        m.insert(c.own_wslot);
        for (w, &i) in c.interest.iter().enumerate() {
            if i {
                m.insert(w);
            }
        }
        m
    }

    /// AOI v0 (DESIGN.md §5.5): **two** hysteresis bands over the same
    /// candidate field, plus the NETCODE.md §3 priority accrual for
    /// everything inside. A distance band — enter 176 m, leave 208 m — and
    /// a rank band — enter at rank < `AOI_RANK_ENTER`, leave at rank ≥
    /// `AOI_RANK_EXIT` — because a radius alone bounds the set at
    /// `MAX_PLAYERS + MAX_MOBS` and `MAX_SNAPSHOT_ENTITIES` claims to bound
    /// it at 64 (wall 4; `limits.rs` states both bands). Entities leaving
    /// the client's world — range, rank, disconnect, or slot reuse — go to
    /// the pending-removal set until an acked snapshot covers them.
    ///
    /// Three passes rather than one, and the split is forced by the rank:
    /// an entity's rank is not a property of the entity, it is its position
    /// among *all* the candidates, so nothing can be admitted until every
    /// candidate has been measured. Pass 1 measures and settles what is not
    /// a rank question (a tenant change, a death). Pass 2 turns the field
    /// into the two order statistics the bands compare against. Pass 3
    /// decides, on both bands at once, and accrues.
    /// Every connected player's interest, then every live seat's — spread
    /// over the cores on a crowded shard. One connection's set reads the
    /// world and writes only its own `ClientNetState`, so the connections
    /// are independent and the split changes no answer, only the clock:
    /// at 512 clustered bodies this pass was 63 % of a tick on one core.
    fn update_all_interest(&mut self, live: &[bool; MAX_SPECTATORS], stats: &ShardStats) {
        let world = &self.world;
        // Which side of the rock each body is on (`lab::layer`), once for
        // every connection.
        let mut layers = [sim_core::lab::OPEN; MAX_PLAYERS + MAX_MOBS];
        let marks = &world.haven.marks;
        let layer = |b: &sim_core::movement::Body| {
            use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
            sim_core::lab::layer(
                marks,
                b.qx as f32 * POS_XZ_Q,
                b.qy as f32 * POS_Y_Q,
                b.qz as f32 * POS_XZ_Q,
            )
        };
        for (l, p) in layers.iter_mut().zip(world.players.iter()) {
            if p.active {
                *l = layer(&p.body);
            }
        }
        for (l, m) in layers[MAX_PLAYERS..].iter_mut().zip(world.mobs.m.iter()) {
            if m.alive {
                *l = layer(&m.body);
            }
        }
        let layers = &layers;
        let connected = self.clients[..MAX_PLAYERS]
            .iter()
            .filter(|c| c.connected)
            .count();
        let threads = if connected < INTEREST_PARALLEL_AT {
            1
        } else {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get())
                .min(INTEREST_THREADS_MAX)
        };
        let (players, seats) = self.clients.split_at_mut(MAX_PLAYERS);
        if threads <= 1 {
            for c in players.iter_mut().filter(|c| c.connected) {
                Self::interest_for(world, layers, c, stats);
            }
        } else {
            let chunk = MAX_PLAYERS.div_ceil(threads);
            std::thread::scope(|sc| {
                let mut parts = players.chunks_mut(chunk);
                let mine = parts.next();
                for part in parts {
                    sc.spawn(move || {
                        for c in part.iter_mut().filter(|c| c.connected) {
                            Self::interest_for(world, layers, c, stats);
                        }
                    });
                }
                for c in mine.into_iter().flatten().filter(|c| c.connected) {
                    Self::interest_for(world, layers, c, stats);
                }
            });
        }
        // Spectator seats (`NETCODE.md` §2.3): a live seat measures interest
        // from the body it watches, exactly as that player's own connection
        // does — `clients[seat].id` IS the target's id.
        for (i, &l) in live.iter().enumerate() {
            if l {
                Self::interest_for(world, layers, &mut seats[i], stats);
            }
        }
    }

    fn interest_for(
        world: &World,
        layers: &[u8; MAX_PLAYERS + MAX_MOBS],
        c: &mut ClientNetState,
        stats: &ShardStats,
    ) {
        /// Packed candidate index: `< MAX_PLAYERS` is a world slot, above
        /// it a roster slot — `encode_snapshot`'s packing, for the reason
        /// it has one. Players and animals are ranked in **one** field
        /// because they compete for the same 64 records, and two fields
        /// with a merge is where the ordering would get lost.
        const CANDIDATES: usize = MAX_PLAYERS + MAX_MOBS;
        /// The rank key of a candidate that is not there. Sorts last, so a
        /// sparse shard's thresholds come out unbounded and every band
        /// decision falls through to distance — no special case needed.
        const ABSENT: i64 = i64::MAX;
        /// The rank key of a body with a lab's rock between it and this one:
        /// past every band, so one already shown leaves through the removals
        /// (an absent candidate would never be), and before `ABSENT`.
        const BURIED: i64 = ABSENT - 1;

        let settled = c.own_wslot != usize::MAX
            && world.players[c.own_wslot].active
            && world.players[c.own_wslot].id == c.id;
        if !settled {
            match Self::world_slot_of(world, c.id) {
                Some(w) => c.own_wslot = w,
                None => return, // join command still queued
            }
        }
        let own = world.players[c.own_wslot].body;
        let own_layer = layers[c.own_wslot];
        let mut overflow = false;

        // --- pass 1: measure, and settle what the rank has no say in.
        let mut d2_of = [ABSENT; CANDIDATES];
        // The same measurements again, compacted to the candidates that
        // actually exist, in index order — pass 2's field. Built here
        // rather than in a scan of its own because pass 1 already holds
        // every value it wants and every index it wants them at: a second
        // walk of `d2_of` to strip the padding is 164 loads and 164
        // branches to learn what this loop knew at the time.
        let mut ranked = [(ABSENT, u16::MAX); CANDIDATES];
        let mut n_ranked = 0usize;
        // Candidates inside the *exit* radius — the only ones the rank band
        // can have anything to say about, since the distance band already
        // holds everything past it out of the set. Counting these rather
        // than every live body is what keeps pass 2 off a shard whose
        // hundred players are spread over two kilometres.
        let mut n_near = 0usize;
        for (w, d2_out) in d2_of.iter_mut().enumerate().take(MAX_PLAYERS) {
            let p = &world.players[w];
            let live = p.active && p.id != c.id;
            if !live || c.tracked_id[w] != p.id {
                // Tenant left or changed: the id the client knew is gone.
                if c.interest[w] {
                    overflow |= !c.pending_add(c.tracked_id[w]);
                    c.interest[w] = false;
                }
                c.accum[w] = 0.0;
                c.unsent[w] = 0;
                c.tracked_id[w] = if live { p.id } else { 0 };
                if !live {
                    continue;
                }
            }
            let dx = (p.body.qx - own.qx) as i64 * 3;
            let dz = (p.body.qz - own.qz) as i64 * 3;
            *d2_out = if sim_core::lab::apart(own_layer, layers[w]) {
                BURIED
            } else {
                dx * dx + dz * dz
            };
            ranked[n_ranked] = (*d2_out, w as u16);
            n_ranked += 1;
            n_near += usize::from(*d2_out <= AOI_EXIT_CM * AOI_EXIT_CM);
        }
        // The roster, in the same field and on the same two bands. Simpler
        // than the player pass by exactly one thing: there is no tenant
        // change to detect, because a roster slot is one animal for the
        // life of the shard (client.rs). A death is therefore the only way
        // an animal leaves, and it leaves the way a disconnect does — into
        // the pending-removal set, so the client despawns it rather than
        // holding a corpse that never moves again.
        for s in 0..MAX_MOBS {
            let m = &world.mobs.m[s];
            if !m.alive {
                if c.m_interest[s] {
                    overflow |= !c.pending_add(mob::mob_id(s));
                    c.m_interest[s] = false;
                }
                c.m_accum[s] = 0.0;
                c.m_unsent[s] = 0;
                continue;
            }
            let dx = (m.body.qx - own.qx) as i64 * 3;
            let dz = (m.body.qz - own.qz) as i64 * 3;
            let mut d2 = dx * dx + dz * dz;
            // The heli is heard from far off, so its updates come as if it
            // were `HELI_AOI_SCALE` times closer, and it is on everyone's map
            // (Rust's patrol heli is), so past the enter band it is held at
            // its edge: subscribed island-wide, at a far body's rate. And it
            // ranks first ([`HELI_RANK_KEY`]), so a crowd cannot push it out.
            if s == sim_core::heli::HELI_SLOT {
                d2 = (d2 / (sim_core::heli::HELI_AOI_SCALE * sim_core::heli::HELI_AOI_SCALE))
                    .min(AOI_ENTER_CM * AOI_ENTER_CM);
            } else if sim_core::lab::apart(own_layer, layers[MAX_PLAYERS + s]) {
                d2 = BURIED;
            }
            d2_of[MAX_PLAYERS + s] = d2;
            ranked[n_ranked] = (rank_d2(s, d2), (MAX_PLAYERS + s) as u16);
            n_ranked += 1;
            n_near += usize::from(d2 <= AOI_EXIT_CM * AOI_EXIT_CM);
        }

        // --- pass 2: the two order statistics the rank band compares
        // against. `(d2, index)` is a **total** order — the index is
        // unique — so "rank < N" is exactly "key ≤ the Nth smallest key",
        // at most N candidates satisfy it, and `AOI_RANK_EXIT` is
        // therefore a hard cap on the set rather than a target.
        //
        // Skipped whole when the field is smaller than the admission rank,
        // which is the ordinary case (NETCODE.md §9: typical ~15 in the
        // set): a sort here would be work done to learn that nothing is
        // crowded out.
        //
        // **Selected, not sorted, and only over the candidates that exist.**
        // Two order statistics are wanted and a full sort computes 164 of
        // them; `select_nth_unstable` is linear where a sort is n log n, and
        // the padding — every slot with no body in it — never enters the
        // field at all. Measured 2026-08-11 on the clustered worst case
        // (`bin/profile.rs`): the sort here plus its recursion was the
        // largest single item in the whole shard profile, ~23 % of every
        // instruction the server ran, ahead of the snapshot encoder.
        //
        // Identical answers, and the two reasons are worth stating because
        // this is a hot path nothing else gates:
        //
        // 1. `ABSENT` is `i64::MAX` and a real `d2` is a squared distance in
        //    centimetres over an island 2 km across, so **every** present
        //    key sorts before **every** absent one. The k-th smallest of the
        //    whole array is therefore the k-th smallest of the present
        //    prefix, for every k below the present count.
        // 2. Past that count the old sort yielded `(ABSENT, some index)`,
        //    and pass 3 only ever compares *present* keys against it — every
        //    one of which is strictly smaller whatever that index was. So
        //    `(ABSENT, u16::MAX)` decides identically, which is the same
        //    substitution the `else` arm below has always made.
        let (enter_key, exit_key) = if n_near > AOI_RANK_ENTER {
            const ABSENT_KEY: (i64, u16) = (ABSENT, u16::MAX);
            let n = n_ranked;
            let field = &mut ranked[..n];
            // Exit first: it is the higher rank, so selecting it leaves the
            // 63 smallest keys in the prefix below it and the enter rank is
            // a second selection over that shorter run rather than the
            // whole field.
            let exit_key = if n >= AOI_RANK_EXIT {
                *field.select_nth_unstable(AOI_RANK_EXIT - 1).1
            } else {
                ABSENT_KEY
            };
            let head = n.min(AOI_RANK_EXIT - 1);
            let enter_key = if n >= AOI_RANK_ENTER {
                *field[..head].select_nth_unstable(AOI_RANK_ENTER - 1).1
            } else {
                ABSENT_KEY
            };
            (enter_key, exit_key)
        } else {
            ((ABSENT, u16::MAX), (ABSENT, u16::MAX))
        };

        // --- pass 3: both bands, then the accrual. An entity is in the set
        // when it is inside *both* enter sides, and it leaves the moment it
        // is outside *either* exit side.
        for (w, &d2) in d2_of.iter().enumerate().take(MAX_PLAYERS) {
            if d2 == ABSENT {
                continue; // not a candidate; pass 1 already settled it
            }
            let key = (d2, w as u16);
            if c.interest[w] {
                if d2 > AOI_EXIT_CM * AOI_EXIT_CM || key > exit_key {
                    c.interest[w] = false;
                    c.accum[w] = 0.0;
                    c.unsent[w] = 0;
                    overflow |= !c.pending_add(world.players[w].id);
                }
            } else if d2 <= AOI_ENTER_CM * AOI_ENTER_CM && key <= enter_key {
                c.interest[w] = true;
                c.accum[w] = 0.0;
                c.unsent[w] = 0;
                c.pending_remove(world.players[w].id);
            }
            if c.interest[w] {
                let d_m = ((d2 as f32).sqrt()) * 0.01;
                c.accum[w] += PRIORITY_W_PLAYER / (1.0 + d_m / PRIORITY_HALF_SCALE_M);
            }
        }
        for s in 0..MAX_MOBS {
            let d2 = d2_of[MAX_PLAYERS + s];
            if d2 == ABSENT {
                continue;
            }
            let key = (rank_d2(s, d2), (MAX_PLAYERS + s) as u16);
            if c.m_interest[s] {
                if d2 > AOI_EXIT_CM * AOI_EXIT_CM || key > exit_key {
                    c.m_interest[s] = false;
                    c.m_accum[s] = 0.0;
                    c.m_unsent[s] = 0;
                    overflow |= !c.pending_add(mob::mob_id(s));
                }
            } else if d2 <= AOI_ENTER_CM * AOI_ENTER_CM && key <= enter_key {
                c.m_interest[s] = true;
                c.m_accum[s] = 0.0;
                c.m_unsent[s] = 0;
                c.pending_remove(mob::mob_id(s));
            }
            if c.m_interest[s] {
                let d_m = ((d2 as f32).sqrt()) * 0.01;
                c.m_accum[s] += PRIORITY_W_MOB / (1.0 + d_m / PRIORITY_HALF_SCALE_M);
            }
        }
        if overflow {
            c.force_resync();
            ShardStats::bump(&stats.forced_resyncs);
        }
    }

    /// One player as the wire sees them.
    ///
    /// **`gc` is here for the hand and nothing else** (wire v56). `held`
    /// and `lit` are the only two fields on this record a client cannot
    /// derive for a body that is not its own: `SUB_INV` carries condition
    /// for your own bag, the `BTN_LIGHT` latch is your own input, and the
    /// content row that says a torch burns at all lives in `GatherContent`.
    /// So the server resolves both once per record, on the same values the
    /// sim ran on — the quantize-both-sides law applied to a flag.
    fn wire_entity(p: &Player, gc: &GatherContent, cc: &CombatContent) -> EntityState {
        EntityState {
            id: p.id,
            qx: p.body.qx,
            qy: p.body.qy,
            qz: p.body.qz,
            qvy: p.body.qvy,
            grounded: p.body.grounded,
            sleeping: p.sleeping,
            dead: p.dead,
            wounded: p.wounded,
            // The stance every sim rule reads (v83), so what is drawn is
            // what a shot is tested against.
            crouched: p.crouched(),
            // In a casino seat (v130); a sitter is at rest, and the wire
            // carries the bit only then.
            seated: p.seat != 0 && p.body.qvy == 0,
            yaw: p.frame.yaw,
            pitch: p.frame.pitch,
            // A downed body has dropped what it held (wounded v0 — the
            // reference's rule, `reference/WOUNDED.md` §2.3), so the hand
            // reads empty and the flame is out, whatever the hotbar says.
            // The sim skips the arm and the torch for it (`tick`'s wounded
            // branch); this is the wire agreeing.
            held: if p.wounded { None } else { Self::held_of(p) },
            lit: !p.wounded && sim_core::light::is_lit(p, gc),
            // The held item's skin (skins v0), under `held`'s rule: an
            // empty or dropped hand wears nothing.
            held_skin: if p.wounded || Self::held_of(p).is_none() {
                0
            } else {
                p.inv[p.frame.sel as usize].skin
            },
            // The attachments on the held gun (v144), under the same rule,
            // and its light while the key is down: a laser's dot and a
            // flashlight's beam are seen by everyone.
            held_mods: Self::held_mods_of(p, cc),
            beam: Self::held_mods_of(p, cc) != 0
                && p.frame.buttons & sim_core::input::BTN_LIGHT != 0,
        }
    }

    /// The attachments on the gun in this body's hand, 0 for a dropped,
    /// empty or unarmed hand. Only a gun's `data` is attachments: a
    /// vessel's is its water, and read as a mask a full waterskin wore a
    /// laser and a flashlight.
    fn held_mods_of(p: &sim_core::world::Player, cc: &CombatContent) -> u8 {
        if p.wounded {
            return 0;
        }
        Self::held_of(p)
            .and_then(|item| cc.held_ranged(item))
            .map_or(0, |d| sim_core::combat::held_gun(p).mods & d.gun.mods)
    }

    /// What is in this body's selected hotbar slot, or nothing.
    ///
    /// **Bounded here rather than trusted**, `light::is_lit`'s reason
    /// exactly: `sel` arrives from a datagram on one path and from a WAL
    /// on another, `world::apply` clamps the wire's three bits, and this
    /// is the second of the two places that must hold whichever one fed
    /// it. An empty stack is an empty hand — `count == 0` is a slot with
    /// a stale item id in it, and drawing the tool a player just spent
    /// would be the inventory lying about itself, one body over.
    ///
    /// A corpse keeps its hand. `dead` and `sleeping` are their own bits
    /// on this record and it is the client that decides what a body in
    /// either state is drawn holding — the wire says what is true, and
    /// hiding a fact here would put a render policy in the sim's answer.
    fn held_of(p: &Player) -> Option<u16> {
        let sel = p.frame.sel as usize;
        if sel >= HOTBAR_SLOTS {
            return None;
        }
        let s = p.inv[sel];
        if s.count == 0 || s.item == NO_ITEM {
            return None;
        }
        Some(s.item)
    }

    /// One animal as the same record. Four of the ten fields have no
    /// meaning here and each is answered rather than left to a default:
    /// `pitch` is zero because nothing about a pig looks up or down;
    /// `sleeping` is the brain's Sleep state — the animal lying down, which
    /// is what the client draws for it (`render/mobs.rs`) and what stops it
    /// being extrapolated, since nothing moves a sleeper. Dormancy is not
    /// that fact and does not set it: a dormant animal is merely unthought
    /// about, standing where it stopped. `dead` is false because
    /// a mob that dies is *removed* rather than left in its slot (`mob.rs`
    /// clears `alive` and the snapshot skips it), so unlike a player there
    /// is never a corpse of one on the wire to flag; `yaw` is the animal's
    /// heading, which is both where it is going and where it is facing,
    /// because a quadruped does not strafe.
    fn wire_mob(slot: usize, m: &sim_core::mob::Mob) -> EntityState {
        EntityState {
            id: mob::mob_id(slot),
            qx: m.body.qx,
            qy: m.body.qy,
            qz: m.body.qz,
            qvy: m.body.qvy,
            grounded: m.body.grounded,
            sleeping: m.state == sim_core::brain::AiState::Sleep,
            dead: false,
            wounded: false,
            // The hunt (v99): an animal never crouches, so the bit says it
            // is after someone, which is what the client's voice reads.
            crouched: matches!(
                m.state,
                sim_core::brain::AiState::Chase
                    | sim_core::brain::AiState::Attack
                    | sim_core::brain::AiState::Orbit
            ),
            seated: false,
            yaw: m.yaw,
            pitch: 0,
            // A pig has no hotbar, so the hand is empty — and `held` would
            // be *wrong* rather than merely meaningless if it were ever
            // filled: it is an index into the item catalog and a mob has no
            // inventory to index it from. The one exception is a player's
            // turret, whose gun is filled in by `fill_wire_cache`.
            held: None,
            // An animal's flame is the Verdigris in it: turned
            // (`Mob::turned`), it burns as the top tier's does.
            lit: m.turned,
            held_skin: 0,
            held_mods: 0,
            beam: false,
        }
    }

    /// Build [`Self::wire_cache`] for this tick's snapshots.
    fn fill_wire_cache(&mut self) {
        for w in 0..MAX_PLAYERS {
            let p = &self.world.players[w];
            if p.active {
                self.wire_cache[w] = Self::wire_entity(p, &self.world.gather, &self.world.combat);
            }
        }
        for slot in 0..MAX_MOBS {
            let m = &self.world.mobs.m[slot];
            if m.alive {
                let mut e = Self::wire_mob(slot, m);
                // A turret carries the gun in its box (`turret::gun_in`),
                // which the client mounts on it.
                if sim_core::turret::is_turret_slot(slot) {
                    e.held = self.world.turrets[slot - sim_core::turret::TURRET_SLOT0].carried;
                }
                self.wire_cache[MAX_PLAYERS + slot] = e;
            }
        }
    }

    /// Priority-filled snapshot for one client (DESIGN.md §5.5): removals
    /// first, then own entity, then stale-preempted and accumulator-ranked
    /// interest entities until budget or cap. Returns the encoded length,
    /// or None only on an encoder-refusal bug (counted, never panicking).
    fn encode_snapshot(&mut self, slot: usize, stats: &ShardStats) -> Option<usize> {
        let tick = self.world.tick;
        self.more_n = 0;
        let c = &mut self.clients[slot];
        if c.own_wslot == usize::MAX {
            return None; // not in the world yet: nothing to snapshot
        }

        let (age, baseline_len) = match c.baseline(tick) {
            Some((age, snap)) => {
                let n = snap.entity_count as usize;
                self.baseline_buf[..n].copy_from_slice(snap.entities());
                (age, n)
            }
            None => (0, 0),
        };
        let header = SnapshotHeader {
            tick: tick as u32,
            baseline_age: age,
            last_executed_seq: c.last_executed,
            nudge: c.nudge,
            // Both cached at consume time earlier this tick, so the header
            // reports the state the tick actually ran under (netcode v2).
            buffered_depth: c.depth_report(),
            repeat_count: c.repeat_report(),
        };
        let mut enc = match SnapshotEncoder::begin(
            &mut self.dg_buf,
            &header,
            &self.baseline_buf[..baseline_len],
        ) {
            Ok(enc) => enc,
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                return None;
            }
        };

        // Removals — only against a real baseline: a zero-state snapshot
        // clears the client's class-D map by definition (Q3 semantics), so
        // removal ids would be wasted bytes there.
        let mut n_removed = 0usize;
        if age > 0 {
            for i in 0..c.pending().len() {
                let id = c.pending()[i];
                match enc.add_removed(id) {
                    Ok(()) => {
                        self.removed_buf[n_removed] = id;
                        n_removed += 1;
                    }
                    Err(_) => break, // cap/budget: the rest stay pending
                }
            }
        }

        // Candidates: own entity first (reconciliation needs it every
        // snapshot), then interest by (stale-preempt, accumulator).
        //
        // **One list, players and animals together**, ranked by the same
        // two keys. That is the whole reason `PRIORITY_W_MOB` is a weight
        // and not a second pass: a scheme that sent every player and then
        // whatever animals fit would give the pig at your feet lower
        // priority than a player at the far edge of AOI, and the
        // accumulator exists precisely so that comparison is made on
        // distance and staleness rather than on class. The index is
        // packed — `< MAX_PLAYERS` is a world slot, above it a roster slot
        // — because the alternative is two arrays and a merge, and the
        // merge is the part that would get the ordering wrong.
        //
        // Each candidate is one `u64` whose ascending order IS the ranking
        // (`rank_key`), so the sort compares integers instead of walking a
        // three-key comparator per pair.
        const CANDIDATES: usize = MAX_PLAYERS + MAX_MOBS;
        let mut order = [0u64; CANDIDATES];
        let mut n_cand = 0usize;
        for w in 0..MAX_PLAYERS {
            if c.interest[w] && self.world.players[w].active {
                order[n_cand] = rank_key(w, c.accum[w], c.unsent[w] >= STALENESS_CEILING - 1);
                n_cand += 1;
            }
        }
        for slot in 0..MAX_MOBS {
            if c.m_interest[slot] && self.world.mobs.m[slot].alive {
                order[n_cand] = rank_key(
                    MAX_PLAYERS + slot,
                    c.m_accum[slot],
                    c.m_unsent[slot] >= STALENESS_CEILING - 1,
                );
                n_cand += 1;
            }
        }
        order[..n_cand].sort_unstable();

        let mut n_sent = 0usize;
        let own = Self::wire_entity(
            &self.world.players[c.own_wslot],
            &self.world.gather,
            &self.world.combat,
        );
        match enc.add_entity(&own) {
            Ok(()) => {
                self.sent_buf[n_sent] = own;
                n_sent += 1;
            }
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                return None;
            }
        }
        let mut sent_mask = [false; MAX_PLAYERS + MAX_MOBS];
        let mut overflow_streak = 0u32;
        for &k in order[..n_cand].iter() {
            let w = rank_slot(k);
            let e = self.wire_cache[w];
            match enc.add_entity(&e) {
                Ok(()) => {
                    self.sent_buf[n_sent] = e;
                    n_sent += 1;
                    sent_mask[w] = true;
                    overflow_streak = 0;
                }
                Err(WireError::Overflow) => {
                    overflow_streak += 1;
                    if overflow_streak >= FILL_OVERFLOW_STREAK {
                        break;
                    }
                }
                Err(WireError::Cap) => break,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                }
            }
        }

        let len = match enc.finish() {
            Ok(len) => len,
            Err(_) => {
                ShardStats::bump(&stats.encode_range_errors);
                return None;
            }
        };

        // **Overflow (wire v121): what the snapshot had no room for rides
        // up to `SNAPSHOT_PARTS - 1` more datagrams this tick**, absolute,
        // in the same priority order. Only the snapshot's own records are
        // recorded as the baseline below, so acks and deltas mean what they
        // always did; a body carried here is simply sent, for the staleness
        // bookkeeping, and arrives absolute again next tick unless it makes
        // the snapshot. A part refusing a record is a full part: the record
        // goes to the next one.
        let mut extra = 0usize;
        let mut next = 0usize;
        for part in 1..SNAPSHOT_PARTS {
            while next < n_cand && sent_mask[rank_slot(order[next])] {
                next += 1;
            }
            if next >= n_cand {
                break;
            }
            let mut more = match SnapshotEncoder::begin_more(
                &mut self.more_buf[part - 1],
                tick as u32,
                part as u8,
            ) {
                Ok(more) => more,
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    break;
                }
            };
            let mut n_part = 0usize;
            while next < n_cand {
                let w = rank_slot(order[next]);
                if sent_mask[w] {
                    next += 1;
                    continue;
                }
                let e = self.wire_cache[w];
                match more.add_entity(&e) {
                    Ok(()) => {
                        sent_mask[w] = true;
                        n_part += 1;
                        next += 1;
                    }
                    Err(WireError::Overflow) | Err(WireError::Cap) => break,
                    Err(_) => {
                        ShardStats::bump(&stats.encode_range_errors);
                        next += 1;
                    }
                }
            }
            if n_part == 0 {
                break;
            }
            match more.finish() {
                Ok(n) => {
                    self.more_len[self.more_n] = n;
                    self.more_n += 1;
                    extra += n_part;
                }
                Err(_) => {
                    ShardStats::bump(&stats.encode_range_errors);
                    break;
                }
            }
        }

        // What the fill could not carry. Counted once, here, rather than at
        // the three ways out of the loop above — an entity can be skipped by
        // an overflow and then skipped again by the break, so counting at
        // the refusal sites double-counts exactly when the budget is
        // tightest. `n_sent` includes the own entity, which is not a
        // candidate, hence the `- 1`; `extra` is what the overflow carried.
        //
        // Not an error. Shedding is the designed degradation (NETCODE.md §3:
        // shed, never fragment) and it was previously the only path by which
        // snapshot quality drops under load with nothing recording it — see
        // `stats.rs` and `reference/NETWORK.md` §9.2.3.
        //
        // The offered and carried halves are added on the same three lines
        // for the same reason and with the same `- 1`: shedding is a ratio,
        // and a shed count with no denominator cannot tell a shard that
        // offered ten million from one that offered a million and one
        // (`stats.rs` on `snap_candidates`). Counting them here rather than
        // where each is known is not tidiness — `n_cand` is final at the
        // sort above, but there is a `return None` between that and here for
        // the own-entity refusal, and a snapshot that never went out must
        // not appear in any of the three.
        let carried = n_sent.saturating_sub(1) + extra;
        let shed = n_cand.saturating_sub(carried);
        ShardStats::add(&stats.snap_candidates, n_cand as u64);
        ShardStats::add(&stats.snap_entities_sent, carried as u64);
        if shed > 0 {
            ShardStats::add(&stats.snap_entities_shed, shed as u64);
        }

        // The staleness bookkeeping, over the **candidate list** rather than
        // the whole packed index. `order[..n_cand]` *is* the interest set —
        // it was built from `c.interest`/`c.m_interest` a few lines up and
        // nothing between here and there can change either — so the slots
        // this skips are exactly the ones the `!interest` guard used to
        // skip, and it reaches at most `AOI_RANK_EXIT` entries instead of
        // `MAX_PLAYERS + MAX_MOBS`. Order does not matter: every arm writes
        // only its own slot.
        for &k in order[..n_cand].iter() {
            let w = rank_slot(k);
            let was_sent = sent_mask[w];
            if w < MAX_PLAYERS {
                if was_sent {
                    c.accum[w] = 0.0;
                    c.unsent[w] = 0;
                } else {
                    c.unsent[w] = c.unsent[w].saturating_add(1);
                }
            } else {
                let slot = w - MAX_PLAYERS;
                if was_sent {
                    c.m_accum[slot] = 0.0;
                    c.m_unsent[slot] = 0;
                } else {
                    c.m_unsent[slot] = c.m_unsent[slot].saturating_add(1);
                }
            }
        }
        c.record_sent(
            tick,
            &self.sent_buf[..n_sent],
            &self.removed_buf[..n_removed],
        );
        Some(len)
    }
}

/// NOW.md §5b, the S→C half: the two event payload domains the wire
/// carries wider than the sim means — `EV_BAG_REMOVED`'s `why` (two bits,
/// domain 0..=2) and `EV_CONSUME_REFUSED`'s `reason` (four bits, domain
/// 1..=3) — are refused at the encode boundary. The sim cannot emit either
/// forged value, which is exactly why these tests inject them into the
/// world's ring directly and drive the **real** pump: the guard exists for
/// the emitter bug that would otherwise put a meaningless fact on every
/// client's screen. Unit tests rather than a wire suite because the pump
/// is private and the seam (`world.events` is pub) needs no socket —
/// `accept_chat`'s precedent, one lane over.
#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{decode_event, EventMsg};
    use sim_core::backpack::BackpackContent;
    use sim_core::build::LOC_PLANE;

    const SEED: u64 = 0x5B_F06E;
    const PLAYER: u32 = 7;

    /// `rank_key`'s integer order is the three-key comparator it replaced,
    /// ties, signs, zeros and infinities included.
    #[test]
    fn rank_key_sorts_like_the_comparator() {
        let accums = [
            0.0f32,
            -0.0,
            1.0,
            1.0,
            0.5,
            1e-30,
            -1.0,
            37.25,
            f32::INFINITY,
            1e9,
            3.0,
        ];
        let mut tuples = Vec::new();
        for (i, &a) in accums.iter().enumerate() {
            for stale in [false, true] {
                tuples.push(((i * 2 + stale as usize) as u16, a, stale));
            }
        }
        let mut want = tuples.clone();
        want.sort_unstable_by(|a, b| b.2.cmp(&a.2).then(b.1.total_cmp(&a.1)).then(a.0.cmp(&b.0)));
        let mut keys: Vec<u64> = tuples
            .iter()
            .map(|&(w, a, s)| rank_key(w as usize, a, s))
            .collect();
        keys.sort_unstable();
        let got: Vec<u16> = keys.iter().map(|&k| rank_slot(k) as u16).collect();
        assert_eq!(got, want.iter().map(|t| t.0).collect::<Vec<_>>());
    }

    /// The crew vital's stagger (NOW §0up 3): every slot a push can go to
    /// is due exactly once a period, spread evenly — so a full shard
    /// standing in its bases pays a bill or two a tick at most.
    #[test]
    fn crew_vital_pushes_are_spread_over_the_period() {
        let period = sim_core::deploy::CREW_VITAL_TICKS;
        let slots = MAX_PLAYERS + MAX_SPECTATORS;
        let mut due_ticks = vec![0u32; period as usize];
        for slot in 0..slots {
            let due: Vec<u64> = (5 * period..6 * period)
                .filter(|&t| crew_vital_due(t, slot))
                .collect();
            assert_eq!(due.len(), 1, "slot {slot} is due once a period");
            due_ticks[(due[0] % period) as usize] += 1;
        }
        let most = slots.div_ceil(period as usize) as u32;
        assert!(
            due_ticks.iter().all(|&n| n <= most),
            "more than {most} slots share a push tick"
        );
    }

    /// Run the real event pump once, capturing every event-lane payload.
    fn pumped(core: &mut ShardCore, stats: &ShardStats) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        core.pump_events(stats, &mut |lane, _slot, bytes: &[u8]| {
            if lane == Lane::Event {
                out.push(bytes.to_vec());
            }
            true
        });
        out
    }

    /// Far reports (v113): a gunshot and a blast past the interest set
    /// reach a listener as a report out to their reach, and no further; a
    /// listener inside the set gets the shot and the impact instead.
    #[test]
    fn a_gunshot_and_a_blast_carry_past_the_interest_set_as_reports() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let ids = [PLAYER, protocol::player_id(1, 1), protocol::player_id(1, 2)];
        for (slot, &id) in ids.iter().enumerate() {
            assert!(core.connect(slot, id), "connect {slot}");
        }
        core.tick_bare(&stats, |_, _, _| true);
        let w: Vec<usize> = (0..3)
            .map(|s| core.live_wslot(s).expect("joined"))
            .collect();
        // The shooter at the middle of its coarsest report cell, which the
        // bands are measured from (`send_report`).
        let middle = |q: i32| ((i64::from(q) * 3 / 100).div_euclid(256) * 256 + 128) as f32;
        let b = core.world.players[w[0]].body;
        core.world.players[w[0]].body =
            sim_core::movement::Body::at(SEED, &core.world.haven, middle(b.qx), middle(b.qz));
        let me = core.world.players[w[0]].body;
        // 300 m and 600 m off: past the 208 m interest radius both; inside
        // a gun's 400 m one of them; inside a blast's 1500 m both.
        for (i, m) in [(1, 300), (2, 600)] {
            core.world.players[w[i]].body.qx = me.qx;
            core.world.players[w[i]].body.qz = me.qz + m * 100 / 3;
        }
        for _ in 0..3 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        core.world.tick(&[]);
        // Where the shot is heard from, settled.
        let me = core.world.players[w[0]].body;
        let blast = sim_core::world::impact_a(0, sim_core::ranged::IMPACT_BLAST, me.qx);
        core.world
            .events
            .push(EV_IMPACT, blast, me.qz as u32, me.qy as u32);
        // A rifle round as shipped: it flies.
        let round = |quiet| sim_core::world::shot_bullet_c(12_500, 10, 170_000, quiet);
        core.world.events.push(EV_SHOT, PLAYER, 0, round(false));
        let mut sent: Vec<(usize, EventMsg)> = Vec::new();
        core.pump_events(&stats, &mut |lane, slot, bytes: &[u8]| {
            if lane == Lane::Event {
                if let Ok(msg) = decode_event(bytes) {
                    sent.push((slot, msg));
                }
            }
            true
        });
        // Both listeners are past the class-S radius, so neither is told the
        // metre: the place is snapped to a cell about an eighth of the
        // distance — 64 m at 300 m, 128 m at 600 m — and the height to a
        // quarter of that.
        let snap = |m: i64, q: i64| m.div_euclid(q) * q + q / 2;
        let reports = |slot: usize, q: i64| -> Vec<u8> {
            sent.iter()
                .filter_map(|(s, m)| match m {
                    EventMsg::Report { kind, x, y, z } if *s == slot => {
                        assert_eq!(*x as i64, snap(me.qx as i64 * 3 / 100, q));
                        assert_eq!(*z as i64, snap(me.qz as i64 * 3 / 100, q));
                        assert_eq!(*y as i64, snap(me.qy as i64 / 100, (q / 4).max(1)));
                        Some(*kind)
                    }
                    _ => None,
                })
                .collect()
        };
        let near = |slot: usize| {
            sent.iter()
                .filter(|(s, m)| {
                    *s == slot && matches!(m, EventMsg::Shot { .. } | EventMsg::Impact { .. })
                })
                .count()
        };
        assert_eq!(near(0), 2, "the shooter hears it at hand");
        assert!(reports(0, 1).is_empty());
        let mut at300 = reports(1, 64);
        at300.sort();
        assert_eq!(at300, [protocol::REPORT_GUN, protocol::REPORT_BLAST]);
        assert_eq!(near(1), 0);
        assert_eq!(
            reports(2, 128),
            [protocol::REPORT_BLAST],
            "a gun stops at 400 m"
        );

        // Held down, one report a `GUN_REPORT_TICKS`; silenced, none.
        let told = |core: &mut ShardCore, quiet: bool| {
            core.world.tick(&[]);
            core.world.events.push(EV_SHOT, PLAYER, 0, round(quiet));
            pumped(core, &stats)
                .iter()
                .filter(|b| matches!(decode_event(b), Ok(EventMsg::Report { .. })))
                .count()
        };
        let auto: Vec<usize> = (0..13).map(|_| told(&mut core, false)).collect();
        assert_eq!(auto, [0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 1, 0]);
        let quiet: usize = (0..13).map(|_| told(&mut core, true)).sum();
        assert_eq!(quiet, 0, "a silenced gun is not reported");
    }

    /// A far report's band is no range ring on the source (`send_report`):
    /// two blasts in one coarsest cell, 254 m and 346 m from a listener, are
    /// both snapped to the grid the cell's centre 300 m off earns. Measured
    /// to the exact place, the nearer came on the 32 m grid, and stepping
    /// across that edge told the listener how far the source was.
    #[test]
    fn a_far_reports_band_is_no_range_ring_on_the_source() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        assert!(core.connect(0, PLAYER));
        core.tick_bare(&stats, |_, _, _| true);
        let w = core.live_wslot(0).expect("joined");
        // The middle of a coarsest cell, and the listener 300 m off it.
        let (cx, cz) = (2176.0f32, 2176.0f32);
        core.world.players[w].body =
            sim_core::movement::Body::at(SEED, &core.world.haven, cx, cz + 300.0);
        for _ in 0..3 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        core.world.tick(&[]);
        let q = |m: f32| (m * 100.0 / 3.0) as i32;
        let dzs = [46.0f32, -46.0];
        for dz in dzs {
            let a = sim_core::world::impact_a(0, sim_core::ranged::IMPACT_BLAST, q(cx));
            core.world.events.push(EV_IMPACT, a, q(cz + dz) as u32, 0);
        }
        let mut got = Vec::new();
        core.pump_events(&stats, &mut |lane, slot, bytes: &[u8]| {
            if lane == Lane::Event && slot == 0 {
                if let Ok(EventMsg::Report { x, z, .. }) = decode_event(bytes) {
                    got.push((i64::from(x), i64::from(z)));
                }
            }
            true
        });
        // `report`'s snap, of the metre the body quanta name.
        let on64 = |m: f32| (i64::from(q(m)) * 3 / 100).div_euclid(64) * 64 + 32;
        let want: Vec<_> = dzs.iter().map(|&dz| (on64(cx), on64(cz + dz))).collect();
        assert_eq!(got, want, "a band edge sits on the source");
    }

    /// A fuse on a lab's seal is told to whoever is by the seal, not to the
    /// corner of the map its address names (`lab::seal_addr`).
    #[test]
    fn a_fuse_on_a_seal_is_heard_at_the_seal() {
        use sim_core::lab;
        const SHIPPED: u64 = 20_260_731;
        let told = |far: bool| {
            let stats = ShardStats::default();
            let mut core = Box::new(ShardCore::new(SHIPPED));
            assert!(core.connect(0, PLAYER));
            core.tick_bare(&stats, |_, _, _| true);
            let w = core.live_wslot(0).expect("joined");
            let marks = core.world.haven.marks;
            let k = (0..sim_core::limits::MAX_LABS)
                .find(|&k| lab::seal_at(&marks, k).is_some())
                .expect("a seal");
            let (x, y, z) = lab::seal_at(&marks, k).unwrap().off(4.0, 0.0);
            let (x, y, z) = if far { (6.0, 0.0, 6.0) } else { (x, y, z) };
            core.world.players[w].body = sim_core::movement::Body {
                qx: sim_core::movement::quant_xz(x),
                qy: sim_core::movement::quant_y(y),
                qz: sim_core::movement::quant_xz(z),
                qvy: 0,
                grounded: true,
            };
            for _ in 0..3 {
                core.tick_bare(&stats, |_, _, _| true);
            }
            let (cx, cz, level, loc) = lab::seal_addr(k);
            core.world.tick(&[]);
            core.world.events.push(
                EV_CHARGE_PLACED,
                sim_core::gather::cell_key(cx, cz),
                STRUCT_DEPLOY_BIT | u32::from(level) << 16 | u32::from(loc) << 8,
                300,
            );
            let mut heard = false;
            core.pump_events(&stats, &mut |lane, slot, bytes: &[u8]| {
                heard |= lane == Lane::Event
                    && slot == 0
                    && matches!(decode_event(bytes), Ok(EventMsg::ChargePlaced { .. }));
                true
            });
            heard
        };
        assert!(told(false), "the hall never heard the fuse");
        assert!(!told(true), "told in the corner of the map");
    }

    /// A core with one connected client, its join landed, and the event
    /// ring drained to empty so a test's injected event is the only sim
    /// event the next pump sees.
    fn quiet_core(stats: &ShardStats) -> ShardCore {
        let mut core = ShardCore::new(SEED);
        assert!(core.connect(0, PLAYER), "connect");
        core.tick_bare(stats, |_, _, _| true);
        // A direct world tick clears the ring; with no content armed and
        // nobody moving, nothing refills it.
        core.world.tick(&[]);
        assert!(core.world.events.is_empty(), "ring quiet after setup");
        core
    }

    /// `/hall blank` through the chat lane: a stranger's changes nothing, and
    /// an admin's takes the name off the stone at once.
    #[test]
    fn an_admin_blanks_a_name_on_the_stone() {
        const ADMIN: &str = "0x00112233445566778899aabbccddeeff00112233";
        const OTHER: &str = "0xffeeddccbbaa99887766554433221100ffeeddcc";
        let dir = std::env::temp_dir().join(format!("gates-blank-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("world.bin");
        let hall = format!("crown\t1\t1\t2\ntook\t1\t{OTHER}\tRude Bob\ntook\t1\t{ADMIN}\tHAZEL\n");
        std::fs::write(crate::standings::hall_path(&base), hall).unwrap();
        let stats = std::sync::Arc::new(ShardStats::default());
        let mut core = ShardCore::new(SEED);
        core.standings = crate::standings::Standings::open(
            Default::default(),
            Default::default(),
            Some(&base),
            2,
        );
        core.tell_last_crown();
        assert_eq!(core.arc_text.last_crown, "RUDEBOB HAZEL");
        core.install_admins(crate::admin::Admins::parse(ADMIN).unwrap());
        for (slot, key) in [ADMIN, OTHER].into_iter().enumerate() {
            let id = protocol::player_id(1, slot);
            let key = PlayerKey::new(key.as_bytes());
            assert!(core.connect_as(slot, id, key, None).is_some());
        }
        core.tick_bare(&stats, |_, _, _| true);
        let (tx, _rx) = rtrb::RingBuffer::new(64);
        let mut log = crate::anomaly::Sink::new(tx, stats.clone());
        for (slot, after) in [(1, "RUDEBOB HAZEL"), (0, "HAZEL AND 1 MORE")] {
            core.push_chat(
                slot,
                ChatMsg {
                    channel: protocol::Channel::Global,
                    text: protocol::ChatText::sanitize(b"/hall blank rude bob").unwrap(),
                },
            );
            let mut save_now = false;
            let mut ops = Ops {
                log: &mut log,
                admin_tx: None,
                admin_answers: None,
                save_now: &mut save_now,
            };
            let mut said = String::new();
            core.tick(&stats, &mut ops, |lane, _, bytes| {
                if let (Lane::Event, Ok(EventMsg::Chat { text, .. })) = (lane, decode_event(bytes))
                {
                    said.push_str(&String::from_utf8_lossy(text.unmarked().as_bytes()));
                }
                true
            });
            assert_eq!(core.arc_text.last_crown, after);
            assert_eq!(said.contains("rude bob blanked in 1 place"), slot == 0);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Every line of the shard's own with a player in it marks the name, so
    /// one that hides what is marked (streamer mode) shows none, and still
    /// says the rest: the join lines, `/top`, the leaders, the crown's hour,
    /// the wipe's last word and an admin's answers, off the wire.
    #[test]
    fn the_shards_lines_mark_every_name_in_them() {
        use client_core::named::{unmark, with_names};
        const ADMIN: &str = "0x00112233445566778899aabbccddeeff00112233";
        const OTHER: &str = "0xffeeddccbbaa99887766554433221100ffeeddcc";
        const NAMELESS: &str = "0xabcdef0123456789abcdef0123456789abcdef01";
        let dir = std::env::temp_dir().join(format!("gates-marks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("world.bin");
        let hall = format!(
            "podium\t1\t0\t1\t900\t{NAMELESS}\t\ncrown\t1\t1\t9\n\
             took\t1\t{OTHER}\tQUILL\ntook\t1\t{NAMELESS}\tMARROW\n"
        );
        std::fs::write(crate::standings::hall_path(&base), hall).unwrap();
        std::fs::write(crate::standings::last_path(&base), "wipe\t1\t10\n").unwrap();
        let stats = std::sync::Arc::new(ShardStats::default());
        let mut core = ShardCore::new(SEED);
        core.standings = crate::standings::Standings::open(
            Default::default(),
            Default::default(),
            Some(&base),
            2,
        );
        core.install_admins(crate::admin::Admins::parse(ADMIN).unwrap());
        let id = protocol::player_id(1, 0);
        let key = PlayerKey::new(ADMIN.as_bytes());
        assert!(core.connect_as(0, id, key, None).is_some());
        core.tick_bare(&stats, |_, _, _| true);

        core.standings.deed(OTHER, "QUILL", 1_200, None);
        core.standings.rebuild();
        core.standings_tell[0] = 1;
        let long = |i| (format!("0x{i:040x}"), format!("TALLOW OF THE {i:02}"));
        let crown = crate::standings::Crown {
            went: true,
            count: 20,
            took: (0..16).map(long).collect(),
            fed: vec![(OTHER.into(), 4, "QUILL".into())],
        };
        for ends in [true, false] {
            core.standings_say
                .extend(ShardCore::crown_lines(&crown, ends));
        }
        let last = core.standings.final_lines();
        let leads = core.standings.leader_line(crate::standings::BOARD_ISLAND);
        core.standings_say.extend(last);
        core.standings_say.push(format!("leads: {leads}"));
        let flag = crate::cheat::Flag {
            who: 259,
            check: crate::cheat::Check::Snap,
            a: 5,
            b: 12,
            c: 41,
        };
        let name = protocol::Name::new("QUILL").unwrap();
        core.suspects.push(core.world.tick, flag, name);

        let (tx, _rx) = rtrb::RingBuffer::new(64);
        let mut log = crate::anomaly::Sink::new(tx, stats.clone());
        let mut lines: Vec<String> = Vec::new();
        for typed in ["/top", "/suspects", "/hall blank marrow"] {
            core.push_chat(
                0,
                ChatMsg {
                    channel: protocol::Channel::Global,
                    text: protocol::ChatText::sanitize(typed.as_bytes()).unwrap(),
                },
            );
            let mut save_now = false;
            let mut ops = Ops {
                log: &mut log,
                admin_tx: None,
                admin_answers: None,
                save_now: &mut save_now,
            };
            core.tick(&stats, &mut ops, |lane, _, bytes| {
                if let (Lane::Event, Ok(EventMsg::Chat { from, text, .. })) =
                    (lane, decode_event(bytes))
                {
                    assert_eq!(from, 0);
                    lines.push(String::from_utf8(text.as_bytes().to_vec()).unwrap());
                }
                true
            });
        }
        let prefix = &OTHER[..14];
        let key = PlayerKey::new(OTHER.as_bytes()).unwrap();
        let typed = protocol::admin::WalletPrefix::parse(prefix).unwrap();
        lines.push(crate::admin::banned_line(259, &key));
        lines.push(crate::admin::unban_line(&typed, &Ok(key)));
        lines.push(crate::admin::unban_line(
            &typed,
            &Err(crate::admin::UnbanMiss::None),
        ));

        let hidden: Vec<String> = lines
            .iter()
            .map(|l| with_names(l, |_| "SOMEBODY".into()))
            .collect();
        let real = ["QUILL", "MARROW", "marrow", "TALLOW", "0xabcd", "ffeedd"];
        for l in &hidden {
            assert!(!real.iter().any(|n| l.contains(n)), "{l:?} names a player");
        }
        for want in [
            "[server] wipe 1 went to SOMEBODY",
            "[server] the crown took SOMEBODY, SOMEBODY and 7 more",
            "[server] ISLAND SOMEBODY 1,200",
            "[server] leads: ISLAND SOMEBODY 1,200",
            "[server] island goes to SOMEBODY 1,200",
            "[server] fed most by SOMEBODY",
            "[server] #259 SOMEBODY snap 5/12 41deg 0s ago",
            "[server] SOMEBODY blanked in 1 place",
            "banned 259 (SOMEBODY)",
        ] {
            assert!(hidden.iter().any(|l| l == want), "{want:?} in {hidden:#?}");
        }
        // Nothing is lost to who may read them.
        let plain = lines.iter().map(|l| unmark(l)).collect::<Vec<_>>();
        for want in real {
            assert!(
                plain.iter().any(|l| l.contains(want)),
                "{want} in {plain:?}"
            );
        }
        for i in 0..16 {
            let name = long(i).1;
            assert_eq!(plain.iter().filter(|l| l.contains(&name)).count(), 2);
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// `/suspects`: an admin hears the window's flags a line each, newest
    /// first, or that there are none, and the act is logged; a stranger hears
    /// nothing and the refusal is logged, as for `/kick`.
    #[test]
    fn suspects_answers_the_admin_alone_newest_first() {
        use crate::anomaly::{Kind, Record};
        use crate::cheat::{Check, Flag};
        const ADMIN: &str = "0x00112233445566778899aabbccddeeff00112233";
        const OTHER: &str = "0xffeeddccbbaa99887766554433221100ffeeddcc";
        let stats = std::sync::Arc::new(ShardStats::default());
        let mut core = ShardCore::new(SEED);
        core.install_admins(crate::admin::Admins::parse(ADMIN).unwrap());
        let key = |s: &str| PlayerKey::new(s.as_bytes()).unwrap();
        let (me, them) = (protocol::player_id(1, 0), protocol::player_id(1, 1));
        assert!(core.connect_as(0, me, Some(key(ADMIN)), None).is_some());
        assert!(core.connect_as(1, them, Some(key(OTHER)), None).is_some());
        core.tick_bare(&stats, |_, _, _| true);

        let (tx, mut rx) = rtrb::RingBuffer::<Record>::new(64);
        let mut log = crate::anomaly::Sink::new(tx, stats.clone());
        let mut ask = |core: &mut ShardCore, slot: usize| -> Vec<(usize, String)> {
            core.push_chat(
                slot,
                ChatMsg {
                    channel: protocol::Channel::Global,
                    text: protocol::ChatText::sanitize(b"/suspects").unwrap(),
                },
            );
            let mut save_now = false;
            let mut ops = Ops {
                log: &mut log,
                admin_tx: None,
                admin_answers: None,
                save_now: &mut save_now,
            };
            let mut heard = Vec::new();
            core.tick(&stats, &mut ops, |lane, to, bytes| {
                if let (Lane::Event, Ok(EventMsg::Chat { text, .. })) = (lane, decode_event(bytes))
                {
                    let text = String::from_utf8_lossy(text.unmarked().as_bytes()).into_owned();
                    heard.push((to, text));
                }
                true
            });
            heard
        };
        let logged = |rx: &mut rtrb::Consumer<Record>| {
            std::iter::from_fn(|| rx.pop().ok())
                .filter(|r| matches!(r.kind, Kind::AdminAct | Kind::AdminRefused))
                .map(|r| (r.kind, r.what, r.who, r.a))
                .collect::<Vec<_>>()
        };
        let verb = crate::admin::VERB_SUSPECTS;

        assert_eq!(
            ask(&mut core, 0),
            [(0, "[server] no suspects in the last 5 min".to_string())]
        );
        assert_eq!(logged(&mut rx), [(Kind::AdminAct, verb, me, 0)]);

        let flag = |check, a, b, c| Flag {
            who: them,
            check,
            a,
            b,
            c,
        };
        let bob = protocol::Name::new("Bob").unwrap();
        core.suspects.push(0, flag(Check::Snap, 5, 12, 41), bob);
        core.suspects
            .push(1, flag(Check::Wall, 3, me as i64, 42), bob);
        assert_eq!(
            ask(&mut core, 0),
            [
                (
                    0,
                    format!("[server] #{them} Bob wall_track 3 on #{me} 42m 0s ago")
                ),
                (0, format!("[server] #{them} Bob snap 5/12 41deg 0s ago")),
            ]
        );
        assert_eq!(logged(&mut rx), [(Kind::AdminAct, verb, me, 2)]);

        let heard = ask(&mut core, 1);
        assert!(heard.is_empty(), "a stranger hears nothing: {heard:?}");
        assert_eq!(logged(&mut rx), [(Kind::AdminRefused, verb, them, 0)]);
    }

    /// The standings are tallied per wallet off the sim's own events: a
    /// keyed player's deposit lights the fixture work, and the WORKS board
    /// credits what they gave and the deed, under their platform name; the
    /// drip then carries the board to them with their rank on it.
    /// THE OUTFITTER's gift: a wallet that asks having played its minutes
    /// is given the season's skins once and told so (before them, to come
    /// back), asking again says it has them, a guest is told to
    /// sign in, and the platform's later answer adds to the gift rather
    /// than replacing it.
    #[test]
    fn the_outfitter_gives_a_wallet_its_skins_once() {
        use content::bake::{ArcText, Gift, SpeakerText, TopicText, When};
        use sim_core::skin::{SkinDef, SkinSet};
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.lore_def = sim_core::lore::LoreContent::probe_fixture();
        for (i, catalog) in [7u16, 8, 1].into_iter().enumerate() {
            core.world.skins.defs[i] = SkinDef {
                catalog,
                covers: 0,
                unlock: false,
            };
        }
        core.world.skins.count = 3;
        let mut founder = SkinSet::EMPTY;
        founder.insert(0);
        founder.insert(1);
        core.arc_text = ArcText {
            speakers: vec![SpeakerText {
                name: "THE OUTFITTER".into(),
                topics: vec![
                    TopicText {
                        title: "LOOKS".into(),
                        gift: None,
                        price: None,
                        lines: vec![(When::Always, "a look".into())],
                    },
                    TopicText {
                        title: "THE GIFT".into(),
                        gift: Some(founder),
                        price: None,
                        lines: vec![
                            (When::Gift(Gift::Guest), "sign in".into()),
                            (When::Gift(Gift::Early), "come back".into()),
                            (When::Gift(Gift::Owned), "you have them".into()),
                            (When::Gift(Gift::Given), "these are yours".into()),
                        ],
                    },
                ],
            }],
            ..ArcText::default()
        };
        let key = PlayerKey::new(format!("0x{:040x}", 0xa1).as_bytes()).unwrap();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        assert!(core.connect_as(1, 257, None, None).is_some());
        core.tag_join(1, 257, None);
        core.tick_bare(&stats, |_, _, _| true);
        let spot = core.world.lore_def.speakers[0].spot;
        let (x, _, z) = sim_core::spot::world(&core.world.haven, &spot).expect("a town");
        for id in [256, 257] {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].body =
                sim_core::movement::Body::at(SEED, &core.world.haven, x, z);
        }
        // What was said, and what the asking came to on the wire.
        let ask = |core: &mut ShardCore, id: u32, slot: usize| -> (String, u8) {
            assert!(core.queue(Command::Arc {
                id,
                op: sim_core::lore::OP_TALK,
                target: 0,
                arg: 1,
            }));
            let mut said = (String::new(), u8::MAX);
            for _ in 0..3 {
                core.tick_bare(&stats, |lane, to, bytes| {
                    if lane == Lane::Event && to == slot {
                        if let Ok(EventMsg::ArcText {
                            text, len, gift, ..
                        }) = decode_event(bytes)
                        {
                            said = (String::from_utf8_lossy(&text[..len as usize]).into(), gift);
                        }
                    }
                    true
                });
            }
            said
        };
        let said = |text: &str, gift: u8| (text.to_string(), gift);
        let owned = |core: &ShardCore, id: u32| {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].skins
        };
        // A wallet that has not played its minutes is told to come back,
        // as a plain answer: it is signed in, and the guest's code would
        // turn every offer on the client into "sign in".
        assert_eq!(
            ask(&mut core, 256, 0),
            said("come back", protocol::ARC_GIFT_NONE)
        );
        assert!(owned(&core, 256).is_empty() && core.gifts.is_empty());
        let wallet = format!("0x{:040x}", 0xa1);
        for _ in 0..crate::gifts::GIFT_MIN_MINUTES {
            core.standings.minute(&wallet, "", false);
        }
        assert_eq!(
            ask(&mut core, 256, 0),
            said("these are yours", protocol::ARC_GIFT_GIVEN)
        );
        assert_eq!(owned(&core, 256), founder);
        assert_eq!(
            ask(&mut core, 256, 0),
            said("you have them", protocol::ARC_GIFT_OWNED)
        );
        assert_eq!(
            ask(&mut core, 257, 1),
            said("sign in", protocol::ARC_GIFT_GUEST)
        );
        assert!(owned(&core, 257).is_empty());
        // The platform answers late with the one paid skin it holds.
        let mut paid = SkinSet::EMPTY;
        paid.insert(2);
        core.skins_owned(0, 256, paid);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(owned(&core, 256), founder.union(paid));
        assert_eq!(core.gifts.len(), 1);
    }

    /// The Pill rides beside what the platform says: neither read's answer
    /// takes the other's away, and neither does a gift.
    #[test]
    fn a_solana_item_is_added_to_the_platform_answer_not_swapped_for_it() {
        use sim_core::skin::{SkinDef, SkinSet};
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        for i in 0..4 {
            core.world.skins.defs[i] = SkinDef {
                catalog: i as u16 + 1,
                covers: 0,
                unlock: false,
            };
        }
        core.world.skins.count = 4;
        let key = PlayerKey::new(format!("0x{:040x}", 0xa1).as_bytes()).unwrap();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        let owned = |core: &ShardCore| {
            let w = ShardCore::world_slot_of(&core.world, 256).expect("seated");
            core.world.players[w].skins
        };
        let (mut paid, mut pill) = (SkinSet::EMPTY, SkinSet::EMPTY);
        paid.insert(2);
        pill.insert(3);

        core.skins_solana(0, 256, pill);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(owned(&core), pill, "before the platform answers");
        core.skins_owned(0, 256, paid);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(owned(&core), paid.union(pill), "the platform's keeps it");
        core.skins_owned(0, 256, SkinSet::EMPTY);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(owned(&core), pill, "a skin sold on leaves the Pill");
        core.skins_solana(0, 256, SkinSet::EMPTY);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(owned(&core).is_empty(), "a Pill sent on goes");
        // Somebody else's id is a stale answer: dropped.
        core.skins_solana(0, 999, pill);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(owned(&core).is_empty());
    }

    /// A lock's dials go only to a player near it: the turn before a solve
    /// shows the answer but for one notch. One far off hears only whether
    /// it rests, and hears that from anywhere.
    #[test]
    fn a_locks_dials_reach_only_the_players_near_it() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.mech_def = sim_core::mech::MechContent::probe_fixture();
        core.arc_text.mech_names = vec!["THE LOCK".into()];
        assert!(core.connect(0, 256) && core.connect(1, 257));
        core.tick_bare(&stats, |_, _, _| true);
        let spot = core.world.mech_def.defs[0].spot;
        let (x, _, z) = sim_core::spot::world(&core.world.haven, &spot).expect("a town");
        for (id, off) in [(256, 5.0), (257, 300.0)] {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].body =
                sim_core::movement::Body::at(SEED, &core.world.haven, x + off, z);
        }
        let heard = |core: &mut ShardCore| {
            let mut out = [None; 2];
            for _ in 0..3 {
                core.tick_bare(&stats, |lane, to, bytes| {
                    if lane == Lane::Event && to < 2 {
                        if let Ok(EventMsg::ArcDials { dials, resting, .. }) = decode_event(bytes) {
                            out[to] = Some((dials[0], resting));
                        }
                    }
                    true
                });
            }
            out
        };
        heard(&mut core);
        core.world.arc.mechs[0].dials[0] = 3;
        assert_eq!(
            heard(&mut core),
            [Some((3, false)), None],
            "a turn went to a player far from the lock"
        );
        core.world.arc.mechs[0].rest_until = core.world.tick + 1_000;
        assert_eq!(
            heard(&mut core),
            [Some((3, true)), Some((0, true))],
            "the rest went out with the dials, or not to everyone"
        );
    }

    /// THE OUTFITTER's priced gift (the Abyss Rug): a wallet short of the
    /// price is told so and keeps its junk; one that has it pays once and is
    /// owed a token (`mints.rs`), owning nothing until the platform shows
    /// it; asking meanwhile costs nothing; the token settles the sale; sent
    /// on, it is not sold again this wipe; a guest pays nothing, nor does a
    /// wallet under the sale's minutes, even one that falls under them
    /// while its payment is out.
    #[test]
    fn the_outfitter_sells_an_unlock_for_junk() {
        use content::bake::{ArcText, Gift, SpeakerText, TopicText, When};
        use sim_core::gather::ItemStack;
        use sim_core::skin::{SkinDef, SkinSet};
        const JUNK: u16 = 2;
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.gather = sim_core::gather::GatherContent::probe_fixture();
        core.world.lore_def = sim_core::lore::LoreContent::probe_fixture();
        core.world.skins.defs[0] = SkinDef {
            catalog: 10,
            covers: 0,
            unlock: true,
        };
        core.world.skins.count = 1;
        let mut rug = SkinSet::EMPTY;
        rug.insert(0);
        let topic = |title: &str, gift, price, lines| TopicText {
            title: title.into(),
            gift,
            price,
            lines,
        };
        core.arc_text = ArcText {
            speakers: vec![SpeakerText {
                name: "THE OUTFITTER".into(),
                topics: vec![
                    topic("LOOKS", None, None, vec![(When::Always, "a look".into())]),
                    topic(
                        "THE RUG",
                        Some(rug),
                        Some((JUNK, 100)),
                        vec![
                            (When::Gift(Gift::Guest), "sign in".into()),
                            (When::Gift(Gift::Early), "come back".into()),
                            (When::Gift(Gift::Owned), "you have it".into()),
                            (When::Gift(Gift::Short), "you are short".into()),
                            (When::Gift(Gift::Waiting), "on its way".into()),
                            (When::Gift(Gift::Given), "it is yours".into()),
                        ],
                    ),
                ],
            }],
            ..ArcText::default()
        };
        let key = PlayerKey::new(format!("0x{:040x}", 0xb2).as_bytes()).unwrap();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        assert!(core.connect_as(1, 257, None, None).is_some());
        core.tag_join(1, 257, None);
        let key3 = PlayerKey::new(format!("0x{:040x}", 0xb3).as_bytes()).unwrap();
        assert!(core.connect_as(2, 258, Some(key3), None).is_some());
        core.tag_join(2, 258, Some(&key3));
        core.tick_bare(&stats, |_, _, _| true);
        let spot = core.world.lore_def.speakers[0].spot;
        let (x, _, z) = sim_core::spot::world(&core.world.haven, &spot).expect("a town");
        for id in [256, 257, 258] {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].body =
                sim_core::movement::Body::at(SEED, &core.world.haven, x, z);
        }
        let carry = |core: &mut ShardCore, id: u32, count: u16| {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].inv = [ItemStack::default(); sim_core::limits::INV_SLOTS];
            core.world.players[w].inv[0] = ItemStack {
                item: JUNK,
                count,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            };
        };
        let junk = |core: &ShardCore, id: u32| {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            sim_core::craft::inv_count(&core.world.players[w].inv, JUNK)
        };
        let owned = |core: &ShardCore, id: u32| {
            let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
            core.world.players[w].skins
        };
        // What was said, and what the asking came to (wire v130).
        let talk = |core: &mut ShardCore, id: u32| {
            assert!(core.queue(Command::Arc {
                id,
                op: sim_core::lore::OP_TALK,
                target: 0,
                arg: 1,
            }));
        };
        let hear = |core: &mut ShardCore, slot: usize| -> (String, u8) {
            let mut said = (String::new(), u8::MAX);
            for _ in 0..4 {
                core.tick_bare(&stats, |lane, to, bytes| {
                    if lane == Lane::Event && to == slot {
                        if let Ok(EventMsg::ArcText {
                            text, len, gift, ..
                        }) = decode_event(bytes)
                        {
                            said = (String::from_utf8_lossy(&text[..len as usize]).into(), gift);
                        }
                    }
                    true
                });
            }
            said
        };
        let ask = |core: &mut ShardCore, id: u32, slot: usize| {
            talk(core, id);
            hear(core, slot)
        };
        let said = |text: &str, gift: u8| (text.to_string(), gift);
        // The sale's floor is the exchange's when that is higher than the
        // gift's, and a wallet under it keeps its junk.
        core.standings.exits.min_minutes = 120;
        let wallet = format!("0x{:040x}", 0xb2);
        carry(&mut core, 256, 150);
        for _ in 0..2 {
            assert_eq!(
                ask(&mut core, 256, 0),
                said("come back", protocol::ARC_GIFT_NONE)
            );
            assert_eq!(junk(&core, 256), 150, "nothing taken");
            for _ in 0..crate::gifts::GIFT_MIN_MINUTES {
                core.standings.minute(&wallet, "", false);
            }
        }
        while core.played_of(&wallet) < 120 {
            core.standings.minute(&wallet, "", false);
        }
        carry(&mut core, 256, 60);
        assert_eq!(
            ask(&mut core, 256, 0),
            said("you are short", protocol::ARC_GIFT_SHORT)
        );
        assert_eq!(junk(&core, 256), 60, "nothing taken");
        assert!(owned(&core, 256).is_empty());
        carry(&mut core, 256, 150);
        assert_eq!(
            ask(&mut core, 256, 0),
            said("it is yours", protocol::ARC_GIFT_GIVEN)
        );
        assert_eq!(junk(&core, 256), 50, "the price, once");
        assert!(
            owned(&core, 256).is_empty(),
            "the token is the proof, not the sale"
        );
        assert_eq!(core.mints.len(), 1);
        assert!(core.gifts.is_empty());
        assert_eq!(
            ask(&mut core, 256, 0),
            said("on its way", protocol::ARC_GIFT_WAITING)
        );
        assert_eq!(junk(&core, 256), 50, "waiting pays nothing");
        // The minter sent it; the platform's read shows the token.
        core.skins_owned(0, 256, rug);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(owned(&core, 256), rug);
        assert!(core.mints.is_empty(), "settled");
        assert_eq!(
            ask(&mut core, 256, 0),
            said("you have it", protocol::ARC_GIFT_OWNED)
        );
        assert_eq!(junk(&core, 256), 50, "an owner pays nothing");
        // Sold on: the next read lacks it, and so does the body.
        core.skins_owned(0, 256, SkinSet::EMPTY);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(owned(&core, 256).is_empty());
        // Sent on, it is not sold to this wallet again this wipe: a token
        // a hundred junk, over and over, would be a way out with no cap.
        carry(&mut core, 256, 150);
        assert_eq!(
            ask(&mut core, 256, 0),
            said("you have it", protocol::ARC_GIFT_OWNED)
        );
        assert_eq!(junk(&core, 256), 150, "nothing taken");
        assert!(core.mints.is_empty());
        carry(&mut core, 257, 150);
        assert_eq!(
            ask(&mut core, 257, 1),
            said("sign in", protocol::ARC_GIFT_GUEST)
        );
        assert_eq!(junk(&core, 257), 150, "a guest pays nothing");
        assert!(owned(&core, 257).is_empty());
        // The wipe closes while a payment is out: the sale asks again, and
        // the price goes back with the early line.
        let third = format!("0x{:040x}", 0xb3);
        for _ in 0..120 {
            core.standings.minute(&third, "", false);
        }
        carry(&mut core, 258, 150);
        talk(&mut core, 258);
        for _ in 0..4 {
            if core.clients[2].paying {
                break;
            }
            core.tick_bare(&stats, |_, _, _| true);
        }
        assert!(core.clients[2].paying, "the payment is out");
        let exits = core.standings.exits;
        core.standings = crate::standings::Standings::off();
        core.standings.exits = exits;
        assert_eq!(
            hear(&mut core, 2),
            said("come back", protocol::ARC_GIFT_NONE)
        );
        assert_eq!(junk(&core, 258), 150, "the price came back");
        assert!(core.mints.is_empty() && owned(&core, 258).is_empty());
    }

    #[test]
    fn a_deposit_lands_on_the_givers_wallet_and_rides_the_wire() {
        use sim_core::gather::{GatherContent, ItemStack};
        use sim_core::works::{WorksContent, ARG_ALL, OP_DEPOSIT, WORK_LIT, WORK_OPEN};
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.gather = GatherContent::probe_fixture();
        core.world.works_def = WorksContent::probe_fixture();
        core.work_names = vec!["THE KILN".into()];
        core.standings.rules = crate::standings::Rules {
            given_pct: 200,
            lit_points: 300,
            worth: vec![100, 250],
            ..crate::standings::Rules::default()
        };
        core.standings.prizes = crate::standings::Prizes {
            ticker: "ELO".into(),
            places: [vec![], vec![200, 100], vec![], vec![]],
            min_minutes: 0,
            agents: false,
        };
        let key = PlayerKey::new(format!("0x{:040x}", 0xa1).as_bytes()).unwrap();
        let wallet = core::str::from_utf8(key.as_bytes()).unwrap().to_string();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        core.tick_bare(&stats, |_, _, _| true);
        core.set_face(
            0,
            256,
            protocol::Name::new("Ash").unwrap(),
            0,
            protocol::Guild::NONE,
        );
        let w = ShardCore::world_slot_of(&core.world, 256).expect("seated");
        let spot = core.world.works_def.defs[0].spot;
        let (x, _, z) = sim_core::spot::world(&core.world.haven, &spot).expect("a town");
        let p = &mut core.world.players[w];
        p.body = sim_core::movement::Body::at(SEED, &core.world.haven, x, z);
        let stack = |item, count| ItemStack {
            item,
            count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        p.inv[0] = stack(0, 6);
        p.inv[1] = stack(1, 2);
        for _ in 0..sim_core::works::WORKS_PERIOD_TICKS {
            if core.world.works.w[0].state == WORK_OPEN {
                break;
            }
            core.tick_bare(&stats, |_, _, _| true);
        }
        assert!(core.queue(Command::Arc {
            id: 256,
            op: OP_DEPOSIT,
            target: 0,
            arg: ARG_ALL,
        }));
        let mut boards = Vec::new();
        // Past one rebuild (every five seconds) and its drip.
        for _ in 0..6 * sim_core::limits::TICK_HZ as u64 {
            core.tick_bare(&stats, |lane, _, bytes| {
                if lane == Lane::Event {
                    if let Ok(EventMsg::Standing(b)) = decode_event(bytes) {
                        boards.push(b);
                    }
                }
                true
            });
        }
        assert_eq!(core.world.works.w[0].state, WORK_LIT);
        let row = core.standings.row_of(&wallet).expect("the giver is ranked");
        // 6 × 1.00 + 2 × 2.50, doubled; and the lighting deed at act 2.
        assert_eq!((row.given, row.deeds), (2_200, 60_000));
        assert_eq!(row.label, "Ash");
        assert_eq!(core.standings.deeds()[0].1, "lit THE KILN");
        core.standings.rebuild();
        assert_eq!(
            core.standings
                .board(crate::standings::BOARD_WORKS)
                .of(&wallet),
            Some((1, 622))
        );
        let works = boards
            .iter()
            .rev()
            .find(|b| b.board == crate::standings::BOARD_WORKS)
            .expect("the works board was dripped");
        assert_eq!((works.my_rank, works.my_score, works.n), (1, 622, 1));
        assert_eq!(works.name(0), "Ash");
        // The purse rides with it: first place pays 200, and that is what
        // this wallet would take now.
        assert_eq!(works.ticker(), "ELO");
        assert_eq!(&works.prizes[..works.n_prizes as usize], &[200, 100]);
        assert_eq!(works.my_prize, 200);
    }

    /// Extraction end to end: a wallet's EXTRACT becomes `Command::Extract`
    /// carrying its allowance, the sim takes no more than that, the fee
    /// burns, the wallet is credited, and `SUB_BANK` says so. A second try
    /// past the cap takes nothing.
    #[test]
    fn extraction_credits_the_wallet_up_to_its_cap() {
        use sim_core::gather::{GatherContent, ItemStack};
        use sim_core::works::{WorksContent, ARG_ALL, OP_DEPOSIT, OP_EXTRACT, WORK_OPEN};
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.gather = GatherContent::probe_fixture();
        let mut wc = WorksContent::probe_fixture();
        wc.extract_unlock = 1;
        wc.coin = 2;
        core.world.works_def = wc;
        core.standings.exits = crate::standings::Exits {
            cap: 300,
            fee_pct: 10,
            min_minutes: 0,
        };
        let key = PlayerKey::new(format!("0x{:040x}", 0xb2).as_bytes()).unwrap();
        let wallet = core::str::from_utf8(key.as_bytes()).unwrap().to_string();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        core.tick_bare(&stats, |_, _, _| true);
        let w = ShardCore::world_slot_of(&core.world, 256).expect("seated");
        let spot = core.world.works_def.defs[0].spot;
        let (x, _, z) = sim_core::spot::world(&core.world.haven, &spot).expect("a town");
        let p = &mut core.world.players[w];
        p.body = sim_core::movement::Body::at(SEED, &core.world.haven, x, z);
        let stack = |item, count| ItemStack {
            item,
            count,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        p.inv[0] = stack(0, 6);
        p.inv[1] = stack(1, 2);
        p.inv[2] = stack(2, 500);
        for _ in 0..sim_core::works::WORKS_PERIOD_TICKS {
            if core.world.works.w[0].state == WORK_OPEN {
                break;
            }
            core.tick_bare(&stats, |_, _, _| true);
        }
        assert!(core.queue(Command::Arc {
            id: 256,
            op: OP_DEPOSIT,
            target: 0,
            arg: ARG_ALL,
        }));
        core.tick_bare(&stats, |_, _, _| true);
        let mut bank = None;
        let mut run = |core: &mut ShardCore, ticks: u64| {
            for _ in 0..ticks {
                core.tick_bare(&stats, |lane, _, bytes| {
                    if lane == Lane::Event {
                        if let Ok(EventMsg::Bank(b)) = decode_event(bytes) {
                            bank = Some(b);
                        }
                    }
                    true
                });
            }
        };
        let extract = ActionMsg::Arc {
            op: OP_EXTRACT,
            target: 0,
            arg: 0,
        };
        core.push_action(0, extract);
        run(&mut core, 4);
        let row = core.standings.row_of(&wallet).expect("credited");
        assert_eq!((row.taken, row.extracted), (300, 270), "the cap, less 10%");
        assert_eq!(
            sim_core::craft::inv_count(&core.world.players[w].inv, 2),
            200,
            "the rest stays in the pack"
        );
        // Past the cap: the action goes through as a zero allowance.
        core.push_action(0, extract);
        run(&mut core, 2 * sim_core::limits::TICK_HZ as u64);
        let row = core.standings.row_of(&wallet).unwrap();
        assert_eq!(row.taken, 300, "nothing more left");
        let b = bank.expect("the way out was dripped");
        assert_eq!(
            (b.work, b.open, b.fee_pct, b.cap, b.taken, b.credited),
            (0, true, 10, 300, 300, 270)
        );
    }

    /// The end of a scheduled wipe, second by second: the storm at twelve
    /// minutes, the night at ten and still night at the wipe, each asked for
    /// once; a full command buffer asked again; an admin's wipe never.
    #[test]
    fn the_last_sky_closes_once_before_the_schedules_own_wipe() {
        use crate::wipe::{Clock, Schedule, LAST_NIGHT_S, LAST_STORM_S};
        use sim_core::limits::TICK_HZ;
        use sim_core::weather::{day_tick, KEEP_TIME, KEEP_WEATHER, STORM};
        let at = 7 * 86_400;
        let week = Some(Schedule::days(7, 0));
        let seed = |core: &mut ShardCore| {
            core.wipe = Clock::new(week, 2, 1, at - 3_000);
            core.world.tick = 1_234_567;
        };
        let skies = |core: &ShardCore| -> Vec<(u8, u16)> {
            core.queued[..core.queued_len]
                .iter()
                .filter_map(|c| match c {
                    Command::AdminEnv { weather, time_pm } => Some((*weather, *time_pm)),
                    _ => None,
                })
                .collect()
        };
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        seed(&mut core);
        let mut asked = Vec::new();
        for left in (0..=LAST_STORM_S + 5).rev() {
            core.wipe_poll(at - left);
            asked.extend(skies(&core).into_iter().map(|s| (left, s)));
            core.tick_bare(&stats, |_, _, _| true);
            if left == LAST_NIGHT_S {
                // Dark at once, and dark until the hour: no dawn breaks.
                for t in [0, LAST_NIGHT_S * TICK_HZ as u64] {
                    let day = day_tick(core.world.tick + t, &core.world.env);
                    assert!(sim_core::world::is_night(day), "{t} ticks in");
                }
            }
        }
        assert_eq!(
            asked,
            [
                (LAST_STORM_S, (STORM, KEEP_TIME)),
                (LAST_NIGHT_S, (KEEP_WEATHER, 875)),
            ]
        );
        assert_eq!(core.world.env.mode, STORM, "the storm holds to the end");

        // A full buffer drops nothing: the next second asks again.
        let mut core = Box::new(ShardCore::new(SEED));
        seed(&mut core);
        while core.queue_env(KEEP_WEATHER, KEEP_TIME) {}
        core.wipe_poll(at - LAST_STORM_S);
        assert!(!skies(&core).contains(&(STORM, KEEP_TIME)));
        core.tick_bare(&stats, |_, _, _| true);
        core.wipe_poll(at - LAST_STORM_S + 1);
        assert_eq!(skies(&core), [(STORM, KEEP_TIME)]);

        // An admin's wipe has no sky of its own.
        let mut core = Box::new(ShardCore::new(SEED));
        seed(&mut core);
        core.wipe.admin(at - 3_000, 20, false);
        for left in (0..=1_200).rev() {
            core.wipe_poll(at - 1_800 - left);
        }
        assert!(skies(&core).is_empty());
    }

    /// How a wipe ends, on a posted schedule: the finale has its hour 75 to
    /// 85 s before the wipe whenever it is fed, follows the wipe when the
    /// shard's ticks fall behind, takes who is standing on it, and moves
    /// nothing: not the wipe, not a board, not a point.
    #[test]
    fn the_finale_goes_on_the_wipes_hour_and_moves_nothing() {
        use crate::wipe::{Clock, Schedule};
        use sim_core::gather::{GatherContent, ItemStack};
        use sim_core::limits::TICK_HZ;
        use sim_core::movement::{POS_XZ_Q, POS_Y_Q};
        use sim_core::works::{self, WorksContent, ARG_ALL, OP_DEPOSIT};
        const HZ: u64 = TICK_HZ as u64;
        let stats = ShardStats::default();
        let wipe_at = 7 * 86_400u64;
        let week = Some(Schedule::days(7, 0));
        // The last minutes of a week; `fed` says when, if ever, the
        // last of the quota goes in, `lost` how many seconds of ticks the
        // shard drops on the way.
        let run = |fed: Option<u64>, lost: u64, schedule: bool| {
            let mut core = Box::new(ShardCore::new(SEED));
            core.world.gather = GatherContent::probe_fixture();
            let mut wc = WorksContent::probe_fixture();
            let d = &mut wc.defs[0];
            d.act = works::ACT_FINALE;
            d.spot.site = sim_core::spot::SITE_ZIGGURAT;
            d.spot.y_cm = 2_500;
            (d.floor, d.ceiling, d.fuel_max, d.burn_per_hour) = (0, 0, 0, 0);
            let hour = 3_600 * HZ;
            (d.opens_at, d.fallback_at, d.countdown) = (144 * hour, 168 * hour, 24 * hour);
            core.world.works_def = wc;
            core.work_names = vec!["THE BROKEN CROWN".into()];
            core.standings.rules = crate::standings::Rules {
                given_pct: 200,
                lit_points: 300,
                worth: vec![100, 250],
                ..crate::standings::Rules::default()
            };
            let from = 420;
            // A sweep's phase late, so the authored hour falls inside the run.
            core.world.tick = 168 * hour - from * HZ + works::WORKS_PERIOD_TICKS / 10;
            let mut now = wipe_at - from;
            core.wipe = Clock::new(week.filter(|_| schedule), 2, 1, now);
            core.post_finale(now);
            let posted = core.wipe.next();
            // Four bodies: one on the crown awake, one asleep there, one on
            // the stairs under it, one guest on it.
            let z = core.world.haven.ziggurat;
            for (slot, name) in ["HAZEL", "ROOK", "FLINT", ""].into_iter().enumerate() {
                let id = 256 + slot as u32;
                let key = PlayerKey::new(format!("0x{id:040x}").as_bytes()).unwrap();
                let key = (slot < 3).then_some(key);
                assert!(core.connect_as(slot, id, key, None).is_some());
                core.tag_join(slot, id, key.as_ref());
                core.tick_bare(&stats, |_, _, _| true);
                if let Some(n) = protocol::Name::new(name).filter(|_| slot < 3) {
                    core.set_face(slot, id, n, 0, protocol::Guild::NONE);
                }
                let w = ShardCore::world_slot_of(&core.world, id).expect("seated");
                let p = &mut core.world.players[w];
                let (lz, up) = [(2.0, 25.0), (2.0, 25.0), (-10.0, 22.5), (2.0, 25.0)][slot];
                let (x, wz) = sim_core::kit::to_world(&z.placed(), slot as f32, lz);
                p.body.qx = (x / POS_XZ_Q) as i32;
                p.body.qz = (wz / POS_XZ_Q) as i32;
                p.body.qy = ((z.floor_y + up) / POS_Y_Q) as i32 + 1;
            }
            let giver = ShardCore::world_slot_of(&core.world, 256).unwrap();
            for (i, n) in [(0usize, 50u16), (1, 50)] {
                core.world.players[giver].inv[i] = ItemStack {
                    item: i as u16,
                    count: n,
                    ..ItemStack::EMPTY
                };
            }
            let (mut said, mut went, mut rows) = (Vec::new(), None, 0);
            while now < wipe_at {
                now += 1;
                core.wipe_poll(now);
                assert_eq!(core.wipe.next(), posted, "nothing moves the wipe");
                if fed.is_some_and(|left| wipe_at - now == left) {
                    assert!(core.queue(Command::Arc {
                        id: 256,
                        op: OP_DEPOSIT,
                        target: 0,
                        arg: ARG_ALL,
                    }));
                }
                if wipe_at - now == 90 {
                    // Asleep where it stands, the sim's own way.
                    assert!(core.queue(Command::Leave { id: 257 }));
                }
                // A stall drops ticks, the wall clock does not wait.
                let ticks = if wipe_at - now > 200 && wipe_at - now <= 200 + lost {
                    0
                } else {
                    HZ
                };
                for _ in 0..ticks {
                    core.tick_bare(&stats, |lane, slot, bytes| {
                        if lane == Lane::Event && slot == 0 {
                            match decode_event(bytes) {
                                Ok(EventMsg::Chat { text, .. }) => {
                                    let text = text.unmarked();
                                    said.push(String::from_utf8(text.as_bytes().into()).unwrap())
                                }
                                Ok(EventMsg::WorkDef { def, .. }) => {
                                    rows += 1;
                                    assert_eq!(def.ends, schedule);
                                }
                                _ => {}
                            }
                        }
                        true
                    });
                    let state = core.world.works.w[0].state;
                    let over = fed.map_or(works::WORK_SEALED, |_| works::WORK_LIT);
                    if went.is_none() && core.world.works.w[0].lit_at > 0 && state == over {
                        went = Some(wipe_at - now);
                    }
                }
            }
            (core, said, went, rows)
        };
        let has = |said: &[String], what: &str| said.iter().any(|l| l.contains(what));
        for (fed, lost) in [(Some(100), 0), (Some(400), 120)] {
            let (mut core, said, went, rows) = run(fed, lost, true);
            let left = went.expect("it went");
            assert!((50..=86).contains(&left), "{left} s before the wipe");
            assert_eq!(
                rows,
                usize::from(lost > 0),
                "every client told its new hour"
            );
            assert!(has(&said, "IT WENT. It took HAZEL, and 1 more"), "{said:?}");
            assert!(has(&said, "fed most by HAZEL"), "{said:?}");
            assert!(!has(&said, "FLINT") && !has(&said, "ROOK"), "{said:?}");
            // Eight things given and the last of a quota: no score.
            let row = core.standings.row_of(&format!("0x{:040x}", 256)).unwrap();
            assert_eq!((row.given, row.deeds), (0, 0));
            assert_eq!(core.standings.deeds()[0].1, "fed THE BROKEN CROWN");
            // What the hall will keep: the guest counted, not named.
            let file = core.standings.text();
            let hazel = format!("0x{:040x}", 256);
            assert!(
                file.contains(&format!(
                    "crown\t1\t2\ntook\t{hazel}\tHAZEL\nfed\t{hazel}\t"
                )),
                "{file}"
            );
            assert_eq!(file.matches("took\t").count(), 1, "{file}");
            core.standings.rebuild();
            for b in 0..4 {
                assert!(core.standings.board(b).top.is_empty(), "board {b}");
            }
        }
        let (core, said, went, _) = run(None, 0, true);
        assert!(core.standings.text().contains("crown\t0\t0\n"));
        assert!((50..=86).contains(&went.expect("it went dark")));
        assert!(
            has(&said, "NOTHING WENT") && !has(&said, "IT WENT"),
            "{said:?}"
        );
        // No wipe posted: the hour content wrote, and nobody is taken.
        let (core, said, went, _) = run(Some(300), 0, false);
        assert_eq!(went, Some(0), "its own hour");
        assert!(has(&said, "IT WENT. Up there: HAZEL"), "{said:?}");
        let file = core.standings.text();
        assert!(file.contains("crown\t1\t0\n") && !file.contains("took\t"));
        assert!(!core.world.works_def.defs[0].ends);
    }

    /// An admin puts the posted wipe off, the crown has its hour anyway, and
    /// a cancel hands the wipe back to the schedule: it wakes for that one.
    #[test]
    fn a_finale_that_had_its_hour_wakes_for_the_next_posted_wipe() {
        use crate::wipe::{Clock, Schedule};
        use sim_core::works::{self, WorksContent};
        const HZ: u64 = sim_core::limits::TICK_HZ as u64;
        let stats = ShardStats::default();
        let week = 7 * 86_400u64;
        let mut core = Box::new(ShardCore::new(SEED));
        let mut wc = WorksContent::probe_fixture();
        let d = &mut wc.defs[0];
        d.act = works::ACT_FINALE;
        d.set_window(168 * 3_600 * HZ, 24 * 3_600 * HZ);
        core.world.works_def = wc;
        core.world.tick = (week - 120) * HZ;
        core.wipe = Clock::new(Some(Schedule::days(7, 0)), 2, 1, week - 120);
        core.post_finale(week - 120);
        let first = core.world.works_def.defs[0].fallback_at;
        let run = |core: &mut ShardCore, from: u64, to: u64| {
            for now in from..to {
                core.wipe_poll(now);
                for _ in 0..HZ {
                    core.tick_bare(&stats, |_, _, _| true);
                }
            }
        };
        core.wipe.admin(week - 120, 120, false);
        run(&mut core, week - 120, week + 60);
        assert_eq!(core.world.works_def.defs[0].fallback_at, first);
        assert!(core.world.works.w[0].lit_at >= first, "it had its hour");

        assert!(core.wipe.cancel(week + 60));
        run(&mut core, week + 60, week + 80);
        let d = core.world.works_def.defs[0];
        let left = d.fallback_at - core.world.tick;
        let lead = (week - 80) * HZ - left;
        assert!((70 * HZ..=90 * HZ).contains(&lead), "{lead} ticks before");
        assert_eq!(d.fallback_at - d.opens_at, 24 * 3_600 * HZ);
        assert_eq!(core.world.works.w[0], works::Work::default(), "asleep");
    }

    /// `dev_finale`: the crown wakes at boot, fed or not, its hour where the
    /// key put it, and the posted wipe does not pull it back.
    #[test]
    fn a_staged_finale_keeps_the_hour_it_was_given() {
        use crate::wipe::{Clock, Schedule};
        use sim_core::works::{self, WorksContent};
        let stats = ShardStats::default();
        for (fed, over) in [(true, works::WORK_LIT), (false, works::WORK_SEALED)] {
            let mut core = Box::new(ShardCore::new(SEED));
            let mut wc = WorksContent::probe_fixture();
            wc.defs[0].act = works::ACT_FINALE;
            core.world.works_def = wc;
            core.wipe = Clock::new(Some(Schedule::days(7, 0)), 2, 1, 1_000);
            core.stage_finale(fed, 60);
            let waking = if fed {
                works::WORK_COUNTDOWN
            } else {
                works::WORK_OPEN
            };
            for s in 0..=60 {
                core.wipe_poll(1_000 + s);
                for _ in 0..sim_core::limits::TICK_HZ {
                    core.tick_bare(&stats, |_, _, _| true);
                }
                if s == 40 {
                    assert_eq!(core.world.works.w[0].state, waking);
                }
            }
            assert_eq!(core.world.works.w[0].state, over, "fed {fed}");
        }
    }

    /// A standings minute is played only by a wallet that moved or acted in
    /// it, alive and awake: parked alts earn no `extract_min_minutes`. The
    /// walk is the body's, measured from where the last minute found it; an
    /// act is an outcome the sim reported for the player's own verb. Input
    /// bits that go nowhere, a look into a bag, a verb sent blind or refused,
    /// a queue landing on its own and an item handed over are not play.
    #[test]
    fn a_minute_counts_only_when_it_was_played() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.gather = GatherContent::probe_fixture();
        core.world.craft = sim_core::craft::CraftContent::probe_fixture();
        let key = PlayerKey::new(format!("0x{:040x}", 0xc3).as_bytes()).unwrap();
        let wallet = core::str::from_utf8(key.as_bytes()).unwrap().to_string();
        assert!(core.connect_as(0, 256, Some(key), None).is_some());
        core.tag_join(0, 256, Some(&key));
        core.tick_bare(&stats, |_, _, _| true);
        let played = |core: &ShardCore| core.standings.row_of(&wallet).map_or(0, |r| r.played);
        let mut seq = 0u16;
        let mut walk = |core: &mut ShardCore| {
            let mut dg = InputDatagram::new(0, 0, 4);
            for _ in 0..4 {
                seq += 1;
                dg.push(sim_core::input::InputFrame {
                    seq,
                    move_z: 127,
                    ..Default::default()
                })
                .unwrap();
            }
            core.push_input(0, &dg);
            for _ in 0..6 {
                core.tick_bare(&stats, |_, _, _| true);
            }
        };
        let w = ShardCore::world_slot_of(&core.world, 256).expect("seated");
        let step = |core: &mut ShardCore, metres: f32| {
            core.world.players[w].body.qx += (metres / sim_core::movement::POS_XZ_Q) as i32;
        };
        core.standings_minute();
        assert_eq!(played(&core), 0, "connected and parked");
        walk(&mut core);
        core.standings_minute();
        assert_eq!(played(&core), 0, "a few frames of walking bits, a step");
        step(&mut core, MINUTE_WALK_M + 1.0);
        core.standings_minute();
        assert_eq!(played(&core), 1, "walked");
        core.standings_minute();
        assert_eq!(played(&core), 1, "the walk is spent with its minute");
        core.push_action(
            0,
            ActionMsg::Container {
                kind: sim_core::inventory::CONT_BAG,
                cont: 0,
            },
        );
        core.tick_bare(&stats, |_, _, _| true);
        core.standings_minute();
        assert_eq!(played(&core), 1, "a look into a bag");
        // Whether the sim said `code` to the player this tick.
        let said = |core: &ShardCore, code: u8| {
            core.world
                .events
                .entries()
                .iter()
                .any(|e| e.code == code && e.a == 256)
        };
        // The stock client's blind verbs: a drink, run or refused, and a
        // reload an empty hand refuses.
        core.push_action(0, ActionMsg::Drink);
        core.tick_bare(&stats, |_, _, _| true);
        core.push_action(0, ActionMsg::Reload);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(said(&core, EV_RELOAD_REFUSED), "an empty hand");
        core.standings_minute();
        assert_eq!(played(&core), 1, "a refused action is not play");
        let craft = ActionMsg::Craft {
            recipe: 0,
            count: 1,
            skin: sim_core::skin::NO_SKIN,
        };
        core.push_action(0, craft);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(said(&core, EV_CRAFT_REFUSED), "no inputs");
        core.standings_minute();
        assert_eq!(played(&core), 1, "a craft the sim refused");
        core.world.players[w].inv[0] = ItemStack {
            item: 0,
            count: 3,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        core.push_action(0, craft);
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(core.world.players[w].jobs[0].remaining, 1, "queued");
        core.standings_minute();
        assert_eq!(played(&core), 2, "a craft the sim queued");
        for _ in 0..4 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        assert_eq!(core.world.players[w].jobs[0].remaining, 0, "landed");
        core.standings_minute();
        assert_eq!(played(&core), 2, "a queue landing on its own");
        // A swing that paid, as the sim reports it.
        core.world.events.push(EV_GATHER, 256, 2 << 16 | 1, 0);
        core.note_standings(0);
        core.standings_minute();
        assert_eq!(played(&core), 3, "an outcome the sim reported");
        // Another hand gives this one wood: the receipt is the giver's act.
        assert!(core.connect(1, 257), "the giver");
        core.tick_bare(&stats, |_, _, _| true);
        let g = ShardCore::world_slot_of(&core.world, 257).expect("seated");
        let t = core.world.players[w].body;
        let pos = sim_core::movement::POS_XZ_Q;
        core.world.players[g].body = sim_core::movement::Body::at(
            SEED,
            &core.world.haven,
            t.qx as f32 * pos,
            t.qz as f32 * pos - 1.5,
        );
        core.world.players[g].inv[3] = ItemStack {
            item: 2,
            count: 30,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        // The giver's look at the taker's chest (`tests/give.rs`'s aim).
        let a = core.world.players[g].body;
        let rise = (t.qy - a.qy) as f32 * sim_core::movement::POS_Y_Q + 0.3 - 1.6;
        let pitch = (0..=255u8)
            .max_by(|&x, &y| {
                let ((xc, xs), (yc, ys)) = (sim_core::pitch_dir(x), sim_core::pitch_dir(y));
                (xc * 1.5 + xs * rise).total_cmp(&(yc * 1.5 + ys * rise))
            })
            .unwrap();
        let mut dg = InputDatagram::new(0, 0, 4);
        for seq in 1..=4 {
            dg.push(sim_core::input::InputFrame {
                seq,
                pitch,
                ..Default::default()
            })
            .unwrap();
        }
        core.push_input(1, &dg);
        for _ in 0..6 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        core.push_action(
            1,
            ActionMsg::Give {
                slot: 3,
                count: 5,
                target: 256,
            },
        );
        core.tick_bare(&stats, |_, _, _| true);
        assert!(said(&core, EV_GATHER), "the wood arrived");
        assert_eq!(core.world.players[g].inv[3].count, 25, "and left the giver");
        core.standings_minute();
        assert_eq!(played(&core), 3, "an item handed over");
        step(&mut core, MINUTE_WALK_M + 1.0);
        core.world.players[w].dead = true;
        core.standings_minute();
        assert_eq!(played(&core), 3, "dead");
    }

    /// Tags (v85): each player learns who every tagged player is, a name
    /// read for a slot's previous tenant is dropped, and a late joiner is
    /// caught up one tag per tick.
    #[test]
    fn every_player_learns_every_tagged_player_and_a_late_joiner_catches_up() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let key = |n: u8| PlayerKey::new(format!("0x{:040x}", n).as_bytes()).unwrap();
        for (slot, id, n) in [(0usize, 256u32, 0xa1u8), (1, 257, 0xb2)] {
            assert!(core.connect_as(slot, id, Some(key(n)), None).is_some());
            core.tag_join(slot, id, Some(&key(n)));
        }
        core.set_face(
            0,
            256,
            protocol::Name::new("Ash").unwrap(),
            7,
            protocol::Guild::NONE,
        );
        core.set_face(
            1,
            999,
            protocol::Name::new("Nope").unwrap(),
            1,
            protocol::Guild::NONE,
        );
        let tags = |core: &mut ShardCore| {
            let mut got = Vec::new();
            core.tick_bare(&stats, |lane, slot, bytes| {
                if lane == Lane::Event {
                    if let Ok(EventMsg::Tag { id, name, pic, .. }) = decode_event(bytes) {
                        got.push((slot, id, name.as_str().to_string(), pic));
                    }
                }
                true
            });
            got
        };
        let mut seen = Vec::new();
        for _ in 0..4 {
            seen.extend(tags(&mut core));
        }
        for slot in [0, 1] {
            assert!(seen.contains(&(slot, 256, "Ash".into(), 7)), "{seen:?}");
            assert!(seen.contains(&(slot, 257, String::new(), 0)), "{seen:?}");
        }
        assert!(!seen.iter().any(|t| t.2 == "Nope"), "a stale id is dropped");

        assert!(core.connect_as(2, 258, Some(key(0xc3)), None).is_some());
        core.tag_join(2, 258, Some(&key(0xc3)));
        let first = tags(&mut core);
        assert_eq!(
            first.iter().filter(|t| t.0 == 2).count(),
            3,
            "up to TAG_DRIP_PER_TICK a tick"
        );
        let mut late: Vec<u32> = first.iter().filter(|t| t.0 == 2).map(|t| t.1).collect();
        for _ in 0..3 {
            late.extend(tags(&mut core).iter().filter(|t| t.0 == 2).map(|t| t.1));
        }
        late.sort_unstable();
        assert_eq!(late, vec![256, 257, 258]);
    }

    /// An agent's own name is its tag's until the platform names its
    /// wallet; an empty platform read keeps it; a person never gets one.
    #[test]
    fn an_agent_is_tagged_by_its_own_name_until_the_platform_names_it() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let key = |n: u8| PlayerKey::new(format!("0x{:040x}", n).as_bytes()).unwrap();
        let flint = protocol::Name::new("flint").unwrap();
        for (slot, id, n, name) in [
            (0usize, 256u32, 0xa1u8, flint),
            (1, 257, 0xb2, protocol::Name::EMPTY),
        ] {
            assert!(core.connect_as(slot, id, Some(key(n)), None).is_some());
            core.tag_join(slot, id, Some(&key(n)));
            core.name_agent(slot, name);
        }
        let names = |core: &mut ShardCore| {
            let mut got = Vec::new();
            for _ in 0..4 {
                core.tick_bare(&stats, |lane, _, bytes| {
                    if lane == Lane::Event {
                        if let Ok(EventMsg::Tag { id, name, .. }) = decode_event(bytes) {
                            got.push((id, name.as_str().to_string()));
                        }
                    }
                    true
                });
            }
            got
        };
        let seen = names(&mut core);
        assert!(seen.contains(&(256, "flint".into())), "{seen:?}");
        assert!(
            seen.contains(&(257, String::new())),
            "a person is not named: {seen:?}"
        );
        core.set_face(0, 256, protocol::Name::EMPTY, 0, protocol::Guild::NONE);
        core.set_face(1, 257, protocol::Name::EMPTY, 0, protocol::Guild::NONE);
        assert!(
            core.tags[0].name == flint,
            "an empty platform read keeps it"
        );
        assert!(core.tags[1].name.is_empty());
        core.set_face(
            0,
            256,
            protocol::Name::new("Ash").unwrap(),
            0,
            protocol::Guild::NONE,
        );
        assert_eq!(
            core.tags[0].name.as_str(),
            "Ash",
            "the platform's name wins"
        );
    }

    /// Agent marks (v107): a guest agent is marked to everyone, a human
    /// beside it is not, a late joiner catches up, and the slot's next
    /// tenant is never marked for its predecessor.
    #[test]
    fn every_player_learns_who_is_an_agent_guest_or_not() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let marks = |core: &mut ShardCore| {
            let mut got = Vec::new();
            for _ in 0..4 {
                core.tick_bare(&stats, |lane, slot, bytes| {
                    if lane == Lane::Event {
                        if let Ok(EventMsg::Agent { id }) = decode_event(bytes) {
                            got.push((slot, id));
                        }
                    }
                    true
                });
            }
            got
        };
        for (slot, id, agent) in [(0usize, 256u32, true), (1, 257, false)] {
            assert!(core.connect_as(slot, id, None, None).is_some());
            core.note_agent(slot, agent);
        }
        let seen = marks(&mut core);
        assert!(
            seen.contains(&(0, 256)) && seen.contains(&(1, 256)),
            "{seen:?}"
        );
        assert!(!seen.iter().any(|m| m.1 == 257), "a human is not marked");

        assert!(core.connect_as(2, 258, None, None).is_some());
        core.note_agent(2, false);
        assert_eq!(marks(&mut core), vec![(2, 256)], "the late joiner, once");

        core.disconnect(0);
        assert!(core.connect_as(0, 512, None, None).is_some());
        core.note_agent(0, false);
        assert!(core.connect_as(3, 259, None, None).is_some());
        core.note_agent(3, false);
        assert!(marks(&mut core).is_empty(), "a human tenant of the slot");
    }

    /// Crew marks (v154): an agent naming a commander is marked `crew of`
    /// them only while that wallet is a connected person on its team; the
    /// mark goes to every client as it moves, and back to nobody when the
    /// team breaks.
    #[test]
    fn an_agent_is_marked_its_commanders_crew_only_while_on_their_team() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let marks = |core: &mut ShardCore| {
            let mut got = Vec::new();
            for _ in 0..(2 * sim_core::limits::TICK_HZ) {
                core.tick_bare(&stats, |lane, slot, bytes| {
                    if lane == Lane::Event {
                        if let Ok(EventMsg::Crew { id, of }) = decode_event(bytes) {
                            got.push((slot, id, of));
                        }
                    }
                    true
                });
            }
            got
        };
        let boss = protocol::Address([0x33; protocol::ADDRESS_BYTES]);
        let hex = boss.to_hex();
        let key = crate::store::PlayerKey::new(&hex).unwrap();
        assert!(core.connect_as(0, 256, None, None).is_some());
        core.note_agent(0, true);
        core.note_commander(0, boss);
        assert!(core.connect_as(1, 257, None, None).is_some());
        core.tag_join(1, 257, Some(&key));
        core.note_agent(1, false);
        // A person naming a commander names nobody.
        core.note_commander(1, boss);
        assert_eq!(core.commanders[1], protocol::Address::GUEST);
        let seen = marks(&mut core);
        assert!(
            seen.iter().all(|m| m.1 == 256 && m.2 == 0),
            "not on a team: {seen:?}"
        );
        let tick = core.world.tick;
        core.teams
            .op(257, protocol::TEAM_OP_INVITE, 256, tick, |_| Ok(()))
            .unwrap();
        core.teams
            .op(256, protocol::TEAM_OP_ACCEPT, 257, tick, |_| Ok(()))
            .unwrap();
        let seen = marks(&mut core);
        assert!(
            seen.contains(&(0, 256, 257)) && seen.contains(&(1, 256, 257)),
            "{seen:?}"
        );
        let tick = core.world.tick;
        core.teams
            .op(256, protocol::TEAM_OP_LEAVE, 0, tick, |_| Ok(()))
            .unwrap();
        let seen = marks(&mut core);
        assert!(
            seen.contains(&(1, 256, 0)),
            "off the team, nobody's: {seen:?}"
        );
    }

    /// **A client eating every tick eats about once a second** (`pace.rs`).
    /// The lane is thirty actions a second and a mouthful is not: the ask
    /// that comes early waits in the hand, so a stack is not gone in one.
    #[test]
    fn a_client_eating_every_tick_eats_about_once_a_second() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        core.world.survival = sim_core::survival::SurvivalContent::probe_fixture();
        assert!(core.connect(0, PLAYER));
        core.tick_bare(&stats, |_, _, _| true);
        let w = core.live_wslot(0).unwrap();
        // The fixture's item 0 heals, so a full body never refuses it.
        core.world.players[w].inv[0] = ItemStack {
            item: 0,
            count: 60,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        for _ in 0..90 {
            if core.wants_action(0) {
                core.push_action(0, ActionMsg::Consume { slot: 0 });
            }
            core.tick_bare(&stats, |_, _, _| true);
        }
        let eaten = 60 - core.world.players[w].inv[0].count;
        assert!(
            (3..=4).contains(&eaten),
            "{eaten} eaten in three seconds of asking every tick"
        );
    }

    #[test]
    fn rotation_event_overflow_resyncs_each_clients_final_stair() {
        use client_core::core::{ClientCore, APPLIED_PIECE_RESET};
        use sim_core::build::{SHAPE_STAIRS, STAIR_LOCS};
        use sim_core::limits::MAX_EVENTS_PER_TICK;

        const BUILD_SEED: u64 = 20_260_731;
        const CELL: u16 = 682;
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(BUILD_SEED));
        core.world.dev_spawn = Some((2048.0, 2048.0));
        core.world.gather = GatherContent::probe_fixture();
        core.world.build = BuildContent::probe_fixture();
        let row = core.world.build.piece_count;
        core.world.build.pieces[row as usize] = sim_core::build::PieceDef {
            shape: SHAPE_STAIRS,
            ..core.world.build.pieces[1]
        };
        core.world.build.piece_count += 1;
        let mut mirrors = [
            ClientCore::new(BUILD_SEED, PLAYER, 0),
            ClientCore::new(BUILD_SEED, PLAYER + 1, 0),
        ];
        for (slot, id) in [PLAYER, PLAYER + 1].into_iter().enumerate() {
            assert!(core.connect(slot, id));
        }
        let mut receive = |lane, slot: usize, bytes: &[u8]| {
            if lane == Lane::Event {
                mirrors[slot].on_stream(bytes).unwrap();
            }
            true
        };
        core.tick_bare(&stats, &mut receive);
        let builder = core.live_wslot(0).unwrap();
        core.world.players[builder].inv[0] = ItemStack {
            item: 0,
            count: 20,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        };
        for (row, loc) in [(0, LOC_PLANE), (row, STAIR_LOCS[0])] {
            core.push_action(
                0,
                ActionMsg::Place {
                    row,
                    cx: CELL,
                    cz: CELL,
                    level: 0,
                    loc,
                    freehand: false,
                    plate: 0,
                },
            );
            // Two placements a tick apart: the second waits out the build
            // pace in the hand (`pace.rs`) before it lands.
            for _ in 0..=crate::pace::gap(crate::pace::Kind::Build) {
                core.tick_bare(&stats, &mut receive);
            }
        }
        assert_eq!(core.world.pieces.len(), 2);
        // Directly exercise the sim command ceiling: more than half the
        // event cap in paired rotations. An odd count leaves a different
        // final orientation from the prefix the event ring can retain.
        let turns = MAX_COMMANDS_PER_TICK - 1;
        assert!(turns * 2 > MAX_EVENTS_PER_TICK);
        let commands: Vec<_> = (0..turns)
            .map(|turn| Command::Rotate {
                id: PLAYER,
                cx: CELL,
                cz: CELL,
                level: 0,
                loc: STAIR_LOCS[turn % STAIR_LOCS.len()],
            })
            .collect();
        core.world.tick(&commands);
        assert!(core.world.events.dropped > 0);
        let last = STAIR_LOCS[turns % STAIR_LOCS.len()];
        assert!(core.world.pieces.find(CELL, CELL, 0, last).is_some());
        let mut flags = [0u32; 2];
        core.pump_events(&stats, &mut |lane, slot, bytes| {
            if lane == Lane::Event {
                flags[slot] |= mirrors[slot].on_stream(bytes).unwrap();
            }
            true
        });
        for (slot, mirror) in mirrors.iter().enumerate() {
            assert_ne!(flags[slot] & APPLIED_PIECE_RESET, 0);
            assert_eq!(mirror.pieces.len(), core.world.pieces.len());
            assert!(mirror.pieces.entries().iter().any(|r| r.loc == last));
            assert_eq!(
                mirror.pieces.cols().get(CELL, CELL),
                core.world.pieces.cols().get(CELL, CELL)
            );
        }
        assert_eq!(ShardStats::get(&stats.ev_resyncs_dropped), 2);
        assert_eq!(
            ShardStats::get(&stats.ev_sim_dropped),
            core.world.events.dropped as u64
        );
    }

    #[test]
    fn bag_removed_refuses_the_reason_the_sim_cannot_mean() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        // A real bag in the store, and a client whose walk over it has
        // finished. No removal restarts the bag walk any more (it reads
        // tail-down, `drip_client`), so the walk state must come through
        // both the refused event and the real one untouched.
        core.world.backpack = BackpackContent::probe_fixture();
        let one = [ItemStack {
            item: 0,
            count: 1,
            cond: 0,
            skin: 0,
            ..ItemStack::EMPTY
        }; INV_SLOTS];
        let w = &mut core.world;
        w.backpacks
            .stand_up(&w.backpack, 0, 0, 0, PLAYER, &one, 0, &mut w.events)
            .expect("bag stands");
        core.world.tick(&[]); // flush the EV_BAG_DROPPED it pushed
        assert!(core.world.events.is_empty(), "ring quiet again");
        core.clients[0].bag_sync_cursor = 0;
        core.clients[0].bag_sync_reset = false;

        // Just outside the domain: why == 3 fits the two-bit field, so
        // the encoder alone would put it on the wire.
        core.world
            .events
            .push(EV_BAG_REMOVED, 42, BAG_GONE_MAX + 1, 0);
        let range_before = ShardStats::get(&stats.encode_range_errors);
        let sent = pumped(&mut core, &stats);
        assert!(
            !sent
                .iter()
                .any(|b| matches!(decode_event(b), Ok(EventMsg::BagRemoved { .. }))),
            "a why the sim cannot mean crossed the wire"
        );
        assert_eq!(
            ShardStats::get(&stats.encode_range_errors),
            range_before + 1,
            "the refusal is a count"
        );
        assert_eq!(
            core.clients[0].bag_sync_cursor, 0,
            "the walk cursor moved for a refused event"
        );
        assert!(!core.clients[0].bag_sync_reset, "same, the reset flag");

        // Just inside: why == BAG_GONE_MAX still crosses, and it restarts
        // nothing.
        core.world.tick(&[]);
        core.world.events.push(EV_BAG_REMOVED, 42, BAG_GONE_MAX, 0);
        let sent = pumped(&mut core, &stats);
        let removed = sent
            .iter()
            .filter_map(|b| match decode_event(b) {
                Ok(EventMsg::BagRemoved { id, why }) => Some((id, why)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(removed, vec![(42, BAG_GONE_MAX as u8)]);
        assert_eq!(
            ShardStats::get(&stats.encode_range_errors),
            range_before + 1,
            "the in-domain reason is not counted as refused"
        );
        assert!(
            core.clients[0].bag_sync_cursor == 0 && !core.clients[0].bag_sync_reset,
            "a removal restarted the bag walk"
        );
    }

    #[test]
    fn consume_refused_refuses_the_reason_the_sim_cannot_mean() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);

        // Just outside both ends of the domain: zero (the refusal that
        // refuses to say why) and REFUSE_C_MAX + 1 (fits the four-bit
        // field, so the encoder's width check alone would pass it).
        let range_before = ShardStats::get(&stats.encode_range_errors);
        core.world.events.push(EV_CONSUME_REFUSED, PLAYER, 0, 0);
        core.world
            .events
            .push(EV_CONSUME_REFUSED, PLAYER, REFUSE_C_MAX + 1, 0);
        let sent = pumped(&mut core, &stats);
        assert!(
            !sent
                .iter()
                .any(|b| matches!(decode_event(b), Ok(EventMsg::ConsumeRefused { .. }))),
            "a reason the sim cannot mean crossed the wire"
        );
        assert_eq!(
            ShardStats::get(&stats.encode_range_errors),
            range_before + 2,
            "both refusals are counts"
        );

        // Just inside: REFUSE_C_MAX itself still crosses.
        core.world.tick(&[]);
        core.world
            .events
            .push(EV_CONSUME_REFUSED, PLAYER, REFUSE_C_MAX, 0);
        let sent = pumped(&mut core, &stats);
        let reasons = sent
            .iter()
            .filter_map(|b| match decode_event(b) {
                Ok(EventMsg::ConsumeRefused { reason }) => Some(reason),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(reasons, vec![REFUSE_C_MAX as u8]);
        assert_eq!(
            ShardStats::get(&stats.encode_range_errors),
            range_before + 2,
            "the in-domain reason is not counted as refused"
        );
    }

    /// A killing blow's `EV_STRUCT_HIT` (hp left 0) stays off the wire and
    /// out of the fault counters: the removal behind it says the piece is
    /// gone. A hit that leaves hp still crosses.
    #[test]
    fn a_killing_struct_hit_is_the_removals_to_say() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let range_before = ShardStats::get(&stats.encode_range_errors);
        // The cell under the player: a hit is told to the clients near it.
        let b = core.world.players[core.live_wslot(0).expect("joined")].body;
        let key = ((b.qx as u32 * 3 / 300) << 16) | (b.qz as u32 * 3 / 300);
        core.world.events.push(EV_STRUCT_HIT, key, 0, 10 << 16);
        core.world
            .events
            .push(EV_STRUCT_HIT, key, 0, (10 << 16) | 90);
        let sent = pumped(&mut core, &stats);
        let lefts = sent
            .iter()
            .filter_map(|b| match decode_event(b) {
                Ok(EventMsg::StructHit { left, .. }) => Some(left),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(lefts, vec![90], "only the hit that left hp crossed");
        assert_eq!(
            ShardStats::get(&stats.encode_range_errors),
            range_before,
            "a destroyed structure is not an encode fault"
        );
    }

    /// `EV_GATHER`'s and `EV_CRAFT_DONE`'s `c` is what went to the ground
    /// (NOW §0sp2), and the route copies it into the wire's `dropped`: the
    /// spill toast's count comes from nowhere else, so a route that dropped
    /// `c` would say "0 dropped" with every gate on the codec green.
    #[test]
    fn gather_and_craft_done_carry_what_spilled() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        core.world.events.push(EV_GATHER, PLAYER, (3 << 16) | 4, 5);
        core.world
            .events
            .push(EV_CRAFT_DONE, PLAYER, (3 << 16) | 4, 5);
        let sent = pumped(&mut core, &stats);
        let got = sent
            .iter()
            .filter_map(|b| match decode_event(b) {
                Ok(m @ (EventMsg::Gather { .. } | EventMsg::CraftDone { .. })) => Some(m),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            got,
            vec![
                EventMsg::Gather {
                    item: 3,
                    added: 4,
                    dropped: 5
                },
                EventMsg::CraftDone {
                    item: 3,
                    added: 4,
                    dropped: 5
                },
            ]
        );
    }

    /// Everything `fan_out` sent, per connection slot, in order.
    fn fanned(core: &mut ShardCore, stats: &ShardStats) -> Vec<Vec<Vec<u8>>> {
        let mut out = vec![Vec::new(); MAX_CONNS];
        let live = core.live_seats();
        let mut log = crate::anomaly::Sink::off();
        let mut save_now = false;
        let mut ops = Ops {
            log: &mut log,
            admin_tx: None,
            admin_answers: None,
            save_now: &mut save_now,
        };
        core.fan_out(&live, stats, &mut ops, &mut |lane, slot, bytes: &[u8]| {
            if lane == Lane::Event {
                out[slot].push(bytes.to_vec());
            }
            true
        });
        out
    }

    /// **A seat hears exactly what its target hears, and nothing a stranger
    /// hears** (`NETCODE.md` §2.3). Two players, one watched: the target's
    /// own-facts and the broadcast it was shown reach the seat byte for byte
    /// and in order; the other player's own-facts reach neither.
    #[test]
    fn a_seat_hears_every_fact_its_target_hears_and_no_strangers() {
        const OTHER: u32 = PLAYER + 1;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        assert!(core.connect(1, OTHER));
        core.tick_bare(&stats, |_, _, _| true);
        let seat = MAX_PLAYERS + 3;
        assert!(core.connect_spectator(seat, PLAYER, 0), "seated");
        core.tick_bare(&stats, |_, _, _| true);
        core.world.tick(&[]);
        assert!(core.world.events.is_empty());

        // Own-facts for each player, and one broadcast.
        core.world.events.push(EV_HEALTH, PLAYER, 55, 100);
        core.world.events.push(EV_HEALTH, OTHER, 11, 100);
        core.world.events.push(EV_GATHER, PLAYER, (3 << 16) | 9, 0);
        core.world.events.push(EV_GATHER, OTHER, (4 << 16) | 2, 0);
        // A respawn: the node arm's one broadcast (a harvest is aimed).
        core.world
            .events
            .push(EV_SLOT_RESPAWNED, (40 << 16) | 41, 0, 0);
        let out = fanned(&mut core, &stats);
        assert!(
            out[0].len() >= 3,
            "the target heard its facts: {:?}",
            out[0]
        );
        assert_eq!(out[seat], out[0], "the seat must hear exactly the target");
        assert_ne!(out[1], out[0], "the stranger heard different facts");
        // And spelled out, so a mirror that forwarded EVERY player's copy
        // (the stranger's too) could not pass by coincidence of ordering.
        let healths: Vec<u16> = out[seat]
            .iter()
            .filter_map(|b| match decode_event(b) {
                Ok(EventMsg::Health { hp, .. }) => Some(hp),
                _ => None,
            })
            .collect();
        assert_eq!(healths, vec![55], "only the target's own health");
        // No seat that watches nobody is spoken to.
        for (i, msgs) in out.iter().enumerate().skip(MAX_PLAYERS) {
            if i != seat {
                assert!(msgs.is_empty(), "seat slot {i} heard {msgs:?}");
            }
        }
    }

    /// **A seat never hears its target's team channel.** The target's
    /// teammate typed to the team, not to a watcher of the agent beside them
    /// (`team_only`); a global line still reaches the seat as before.
    #[test]
    fn a_seat_never_hears_its_targets_team_channel() {
        const OTHER: u32 = PLAYER + 1;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        assert!(core.connect(1, OTHER));
        core.tick_bare(&stats, |_, _, _| true);
        let seat = MAX_PLAYERS + 2;
        assert!(core.connect_spectator(seat, PLAYER, 0), "seated");
        core.tick_bare(&stats, |_, _, _| true);
        core.teams
            .op(PLAYER, protocol::TEAM_OP_INVITE, OTHER, 0, |_| Ok(()))
            .unwrap();
        core.teams
            .op(OTHER, protocol::TEAM_OP_ACCEPT, PLAYER, 0, |_| Ok(()))
            .unwrap();
        let chats = |msgs: &[Vec<u8>]| -> Vec<protocol::Channel> {
            msgs.iter()
                .filter_map(|b| match decode_event(b) {
                    Ok(EventMsg::Chat { channel, .. }) => Some(channel),
                    _ => None,
                })
                .collect()
        };
        for channel in [protocol::Channel::Team, protocol::Channel::Global] {
            core.world.tick(&[]);
            core.push_chat(
                1,
                ChatMsg {
                    channel,
                    text: protocol::chat::ChatText::sanitize(b"meet at the hill").unwrap(),
                },
            );
            let out = fanned(&mut core, &stats);
            assert_eq!(chats(&out[0]), vec![channel], "the target hears it");
            let heard = chats(&out[seat]);
            match channel {
                protocol::Channel::Team => assert!(heard.is_empty(), "team line mirrored"),
                _ => assert_eq!(heard, vec![channel], "a global line still reaches the seat"),
            }
        }
    }

    /// **A seat whose target left is fed nothing — not the next tenant of the
    /// target's slot.** Connection slots are reused and a reused slot's new
    /// player has a new id; without the id check a seat would be handed a
    /// stranger's own-facts and view. A privacy defect, not a cosmetic one.
    #[test]
    fn a_seat_whose_target_left_hears_nothing_from_the_slots_next_tenant() {
        const NEXT: u32 = PLAYER + 0x100;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let seat = MAX_PLAYERS;
        assert!(core.connect_spectator(seat, PLAYER, 0));
        core.tick_bare(&stats, |_, _, _| true);
        // The target leaves and a stranger takes its connection slot.
        let _ = core.disconnect(0);
        core.tick_bare(&stats, |_, _, _| true);
        assert!(core.connect(0, NEXT));
        core.tick_bare(&stats, |_, _, _| true);
        core.world.tick(&[]);
        core.world.events.push(EV_HEALTH, NEXT, 42, 100);
        let out = fanned(&mut core, &stats);
        assert!(!out[0].is_empty(), "the new tenant hears its own facts");
        assert!(
            out[seat].is_empty(),
            "the seat heard a stranger: {:?}",
            out[seat]
        );
        // Nor does it get the stranger's view: a whole tick sends it nothing.
        let mut to_seat = 0;
        core.tick_bare(&stats, |_, slot, _| {
            to_seat += usize::from(slot == seat);
            true
        });
        assert_eq!(to_seat, 0, "an orphaned seat was sent {to_seat} messages");
        assert_eq!(
            core.spectators(),
            1,
            "still seated until the accept loop closes it"
        );
        assert_eq!(core.connected(), 1, "and never counted as a player");
    }

    /// **A new seat hears its target's join facts first** — health, vitals
    /// and the research mask, from the body, ahead of its first drip on the
    /// same ordered lane. A player hears these once, as events at its join;
    /// without this a late watcher's HUD would read zero until the next
    /// hunger tick happened to announce them.
    #[test]
    fn a_new_seat_is_told_its_targets_join_facts_before_anything_else() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let w = core.live_wslot(0).expect("the target has a body");
        core.world.players[w].hp = 61;
        core.world.players[w].hp_max = 100;
        core.world.players[w].known = 0b1011;
        let seat = MAX_PLAYERS + 2;
        assert!(core.connect_spectator(seat, PLAYER, 0));
        let mut first = Vec::new();
        core.tick_bare(&stats, |lane, slot, bytes| {
            if lane == Lane::Event && slot == seat {
                first.push(decode_event(bytes).expect("decodes"));
            }
            true
        });
        let hp_max = core.world.players[w].hp_max;
        assert!(
            matches!(first.first(), Some(EventMsg::Health { hp: 61, max }) if *max == hp_max),
            "the seat's first fact must be its target's health: {:?}",
            first.first()
        );
        assert!(
            matches!(first.get(1), Some(EventMsg::Vitals { .. })),
            "{first:?}"
        );
        assert!(
            matches!(
                first.get(2),
                Some(EventMsg::Known {
                    word: 0,
                    bits: 0b1011
                })
            ),
            "{first:?}"
        );
        assert!(
            matches!(first.get(3), Some(EventMsg::Known { word: 1, bits: 0 })),
            "{first:?}"
        );
        // Owed once: the next tick does not repeat it.
        let mut again = 0;
        core.tick_bare(&stats, |lane, slot, bytes| {
            if lane == Lane::Event && slot == seat {
                again += usize::from(matches!(decode_event(bytes), Ok(EventMsg::Health { .. })));
            }
            true
        });
        assert_eq!(again, 0, "the catch-up is owed once, not every tick");
    }

    /// A seat's datagrams are acks: frames that reach `push_input` anyway
    /// (past the net side's refusal) become nothing the tick can execute.
    #[test]
    fn a_seat_never_buffers_an_input_frame() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let seat = MAX_PLAYERS + 1;
        assert!(core.connect_spectator(seat, PLAYER, 0));
        let mut dg = InputDatagram::new(0, 0, 4);
        for seq in 1..=5u16 {
            dg.push(sim_core::input::InputFrame {
                seq,
                move_z: 127,
                ..Default::default()
            })
            .unwrap();
        }
        core.push_input(seat, &dg);
        assert!(
            core.clients[seat].consume_input().is_none(),
            "a seat buffered a frame"
        );
        assert!(!core.wants_action(seat), "a seat's hand is never open");
    }

    /// A seat is refused for a target that is not (or no longer) that id on
    /// that slot, and for a slot that is not a seat.
    #[test]
    fn a_seat_is_refused_for_the_wrong_target_or_slot() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        assert!(
            !core.connect_spectator(MAX_PLAYERS, PLAYER + 1, 0),
            "wrong id"
        );
        assert!(
            !core.connect_spectator(MAX_PLAYERS, PLAYER, 1),
            "empty slot"
        );
        assert!(
            !core.connect_spectator(5, PLAYER, 0),
            "a player slot is not a seat"
        );
        assert!(
            !core.connect_spectator(MAX_CONNS, PLAYER, 0),
            "past the seats"
        );
        assert_eq!(core.spectators(), 0);
    }

    /// **A seat reads its target's public chat and never its team chat.**
    /// An agent's feed is live, and its human teammate types the base's code
    /// on the team channel: the target hears it, a stranger watching the
    /// target must not. A global line is the room's and still mirrors.
    #[test]
    fn a_seat_reads_its_targets_public_chat_but_never_its_team_chat() {
        const MATE: u32 = PLAYER + 1;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        assert!(core.connect(1, MATE));
        core.tick_bare(&stats, |_, _, _| true);
        let seat = MAX_PLAYERS + 2;
        assert!(core.connect_spectator(seat, PLAYER, 0), "seated");
        core.tick_bare(&stats, |_, _, _| true);
        let tick = core.world.tick;
        core.teams
            .op(PLAYER, protocol::TEAM_OP_INVITE, MATE, tick, |_| Ok(()))
            .expect("invited");
        core.teams
            .op(MATE, protocol::TEAM_OP_ACCEPT, PLAYER, tick, |_| Ok(()))
            .expect("accepted");
        let line = |channel, text: &str| ChatMsg {
            channel,
            text: protocol::ChatText::sanitize(text.as_bytes()).expect("a clean line"),
        };
        let chats = |out: &[Vec<Vec<u8>>], slot: usize| {
            out[slot]
                .iter()
                .filter(|b| matches!(decode_event(b), Ok(EventMsg::Chat { .. })))
                .count()
        };

        core.push_chat(1, line(protocol::Channel::Team, "the code is 4821"));
        let out = fanned(&mut core, &stats);
        assert_eq!(chats(&out, 0), 1, "the target hears its mate's team line");
        assert_eq!(chats(&out, seat), 0, "a seat read its target's team chat");

        core.push_chat(1, line(protocol::Channel::Global, "hello"));
        let out = fanned(&mut core, &stats);
        assert_eq!(chats(&out, 0), 1);
        assert_eq!(chats(&out, seat), 1, "a global line no longer mirrors");
    }

    /// **Events that name a place reach the clients near it, and an unarmed
    /// anchor measures from the body.** A fire, a harvest and a worn node
    /// at the player's feet reach it and not a client 500 m off — whose
    /// anchor a resync has just dropped, the window that used to pass every
    /// event to anyone (a client throttling its own ring could hold it open).
    /// A respawn is the clock's and still reaches both.
    #[test]
    fn point_events_reach_the_near_client_and_an_unarmed_anchor_is_no_radar() {
        const FAR: u32 = PLAYER + 1;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        assert!(core.connect(1, FAR));
        core.tick_bare(&stats, |_, _, _| true);
        let me = core.world.players[core.live_wslot(0).expect("joined")].body;
        let wf = core.live_wslot(1).expect("joined");
        core.world.players[wf].body.qx = me.qx;
        core.world.players[wf].body.qz = me.qz + 500 * 100 / 3;
        core.tick_bare(&stats, |_, _, _| true);
        core.clients[1].ev_resync();
        assert!(!core.clients[1].piece_anchor_valid);
        core.world.tick(&[]);
        let (cx, cz) = ((me.qx * 3 / 800) as u16, (me.qz * 3 / 800) as u16);
        let ck = sim_core::gather::cell_key(cx, cz);
        core.world.events.push(
            EV_FIRE,
            sim_core::world::fire_a(300, me.qx),
            me.qz as u32,
            me.qy as u32,
        );
        core.world.events.push(EV_SLOT_HARVESTED, ck, 0, 0);
        core.world.events.push(EV_NODE_STAGE, ck, 1, 0);
        core.world.events.push(EV_SLOT_RESPAWNED, ck, 0, 0);
        let mut heard = [Vec::new(), Vec::new()];
        core.route_events(&stats, &mut |lane, slot, bytes: &[u8]| {
            if lane == Lane::Event && slot < 2 {
                match decode_event(bytes) {
                    Ok(EventMsg::Fire { .. }) => heard[slot].push("fire"),
                    Ok(EventMsg::SlotHarvested { .. }) => heard[slot].push("harvested"),
                    Ok(EventMsg::NodeStage { .. }) => heard[slot].push("stage"),
                    Ok(EventMsg::SlotRespawned { .. }) => heard[slot].push("respawned"),
                    _ => {}
                }
            }
            true
        });
        assert_eq!(heard[0], ["fire", "harvested", "stage", "respawned"]);
        assert_eq!(heard[1], ["respawned"], "a client 500 m off was told");
    }

    /// **A seat walks from its target's anchor.** The mirror it hears was
    /// filtered on the target's anchor, so its restating walks must measure
    /// from the same point: seated after the target has wandered 20 m from
    /// where it armed (inside the re-arm distance), the seat takes that
    /// anchor, not the body's, and re-arms with it when the target does.
    #[test]
    fn a_seat_walks_from_its_targets_anchor() {
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let w = core.live_wslot(0).expect("joined");
        let armed = core.clients[0].piece_anchor_cm;
        assert!(core.clients[0].piece_anchor_valid);
        core.world.players[w].body.qx += 20 * 100 / 3;
        core.tick_bare(&stats, |_, _, _| true);
        let seat = MAX_PLAYERS + 1;
        assert!(core.connect_spectator(seat, PLAYER, 0), "seated");
        core.tick_bare(&stats, |_, _, _| true);
        assert_eq!(core.clients[0].piece_anchor_cm, armed, "20 m re-armed");
        assert_eq!(core.clients[seat].piece_anchor_cm, armed);

        core.world.players[w].body.qx += 30 * 100 / 3;
        core.tick_bare(&stats, |_, _, _| true);
        assert_ne!(
            core.clients[0].piece_anchor_cm, armed,
            "50 m never re-armed"
        );
        assert_eq!(
            core.clients[seat].piece_anchor_cm,
            core.clients[0].piece_anchor_cm
        );
    }

    /// **A harvest missed while far off is said on the walk back, whatever
    /// a respawn swaps under the walk.** The harvested walk restates what an
    /// aimed `EV_SLOT_HARVESTED` dropped, and the store swap-removes on every
    /// respawn: read upward, a rock respawning behind the cursor moved the
    /// newest harvest (the tail) behind it too, and the node stood on the
    /// client's screen until its own respawn. Three windows' worth of stumps
    /// keep the walk going long enough for the swap to land mid-walk.
    #[test]
    fn a_harvest_missed_far_off_survives_a_respawn_swap_on_the_walk_back() {
        use sim_core::terrain::Occupant;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let w = core.live_wslot(0).expect("joined");
        let home = core.world.players[w].body;
        let (hx, hz) = ((home.qx * 3 / 800) as u16, (home.qz * 3 / 800) as u16);
        core.world.players[w].body.qz = home.qz + 500 * 100 / 3;
        for _ in 0..3 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        // Behind the far client's back, at home: a rock first (index 0),
        // the stumps, then the harvest it must be told (the tail).
        let later = core.world.tick + 100_000;
        let lives = &mut core.world.slot_lives;
        let events = &mut core.world.events;
        assert!(lives.harvest(hx, hz, Occupant::Rock, later, events));
        for i in 0..3 * SLOT_SYNC_BATCH as u16 {
            let cell = (hx + 1 + i % 16, hz + i / 16);
            assert!(lives.harvest(cell.0, cell.1, Occupant::Rock, later, events));
        }
        let missed = (hx - 3, hz - 3);
        assert!(lives.harvest(missed.0, missed.1, Occupant::Rock, later, events));

        // Walk back: the first tick re-arms and says one window; then the
        // rock respawns, swap-removing index 0.
        core.world.players[w].body.qx = home.qx;
        core.world.players[w].body.qz = home.qz;
        let mut said = Vec::new();
        for t in 0..8 {
            if t == 1 {
                let now = core.world.tick;
                let events = &mut core.world.events;
                assert!(core
                    .world
                    .slot_lives
                    .harvest(hx, hz, Occupant::Rock, now, events));
            }
            core.tick_bare(&stats, |lane, slot, bytes| {
                if lane == Lane::Event && slot == 0 {
                    if let Ok(EventMsg::SlotSync { cells, count, .. }) = decode_event(bytes) {
                        said.extend_from_slice(&cells[..count as usize]);
                    }
                }
                true
            });
        }
        assert!(
            core.world.slot_lives.find(hx, hz).is_none(),
            "the rock never respawned, so no swap landed under the walk"
        );
        assert!(
            said.contains(&missed),
            "a harvest made while the client was far was never said on its walk back"
        );
        assert_eq!(core.clients[0].sync_cursor, 0, "the walk never finished");
    }

    /// **A respawn wave mid-walk that shrinks the store under the cursor is
    /// clamped, and the harvest at the bottom is still said.** The missed
    /// harvest is the store's first entry, so the walk reaches it last; the
    /// wave lands after the first window and swap-removes half the store,
    /// leaving fewer entries than the cursor still owes. Read unclamped, the
    /// next window indexes past the store and takes the shard down.
    #[test]
    fn a_respawn_wave_under_the_harvested_cursor_is_clamped() {
        use sim_core::terrain::Occupant;
        let stats = ShardStats::default();
        let mut core = quiet_core(&stats);
        let w = core.live_wslot(0).expect("joined");
        let home = core.world.players[w].body;
        let (hx, hz) = ((home.qx * 3 / 800) as u16, (home.qz * 3 / 800) as u16);
        core.world.players[w].body.qz = home.qz + 500 * 100 / 3;
        for _ in 0..3 {
            core.tick_bare(&stats, |_, _, _| true);
        }
        assert!(core.world.slot_lives.is_empty());
        // Behind the far client's back: the missed harvest (index 0), the
        // rocks the wave takes (1..=128), then stumps that stay (129..=256).
        let later = core.world.tick + 100_000;
        let missed = (hx - 3, hz - 3);
        let doomed = |i: u16| (hx + 1 + i % 16, hz + i / 16);
        let stump = |i: u16| (hx + 1 + i % 16, hz + 8 + i / 16);
        {
            let (lives, events) = (&mut core.world.slot_lives, &mut core.world.events);
            assert!(lives.harvest(missed.0, missed.1, Occupant::Rock, later, events));
            for i in 0..128 {
                let (x, z) = doomed(i);
                assert!(lives.harvest(x, z, Occupant::Rock, later, events));
            }
            for i in 0..128 {
                let (x, z) = stump(i);
                assert!(lives.harvest(x, z, Occupant::Rock, later, events));
            }
        }
        let len = core.world.slot_lives.len();
        assert_eq!(len, 257);

        // Walk back: the first tick re-arms and says the top window; then
        // the doomed rocks respawn, and the store drops below the cursor.
        core.world.players[w].body.qx = home.qx;
        core.world.players[w].body.qz = home.qz;
        let mut said = Vec::new();
        for t in 0..8 {
            if t == 1 {
                assert_eq!(core.clients[0].sync_cursor, len - SLOT_SYNC_BATCH);
                let now = core.world.tick;
                let (lives, events) = (&mut core.world.slot_lives, &mut core.world.events);
                for i in 0..128 {
                    let (x, z) = doomed(i);
                    assert!(lives.harvest(x, z, Occupant::Rock, now, events));
                }
            }
            core.tick_bare(&stats, |lane, slot, bytes| {
                if lane == Lane::Event && slot == 0 {
                    if let Ok(EventMsg::SlotSync { cells, count, .. }) = decode_event(bytes) {
                        said.extend_from_slice(&cells[..count as usize]);
                    }
                }
                true
            });
            if t == 1 {
                let left = core.world.slot_lives.len();
                assert_eq!(left, 129, "the wave never landed");
                assert!(
                    len - SLOT_SYNC_BATCH > left,
                    "the store never fell under the cursor"
                );
                assert_eq!(
                    core.clients[0].sync_cursor,
                    left - SLOT_SYNC_BATCH,
                    "the cursor was not clamped to the store"
                );
            }
        }
        assert!(
            said.contains(&missed),
            "the harvest at the bottom was never said"
        );
        assert!((0..128).all(|i| said.contains(&stump(i))));
        assert_eq!(core.clients[0].sync_cursor, 0, "the walk never finished");
    }

    /// A full eviction memo gives up its oldest put, never a newer one, and
    /// a key filed twice holds one row (its newer record).
    #[test]
    fn a_full_evict_memo_drops_its_oldest_put() {
        let key = |n: usize| PlayerKey::new(format!("victim-{n}").as_bytes()).unwrap();
        let save = |n: usize| PlayerSave {
            hp: n as u16,
            ..PlayerSave::EMPTY
        };
        // As many rows as the store: a hundred throwaway evictions (the
        // world's worth) push nobody out.
        let cap = crate::store::MAX_SAVED_PLAYERS;
        let mut memo = EvictMemo::new();
        for n in 0..cap {
            memo.put(&key(n), save(n));
        }
        memo.put(&key(3), save(10_000));
        assert_eq!(memo.find(&key(3)), Some(save(10_000)), "re-filed in place");
        assert_eq!(memo.find(&key(0)), Some(save(0)));
        memo.put(&key(cap), save(cap));
        assert_eq!(memo.find(&key(0)), None, "the oldest put goes");
        assert_eq!(memo.find(&key(1)), Some(save(1)));
        assert_eq!(memo.find(&key(cap)), Some(save(cap)));
        memo.forget(&key(1));
        assert_eq!(memo.find(&key(1)), None);
    }

    /// **Churn cannot push a real victim's id out** (the session#1
    /// finding). A settled wallet's row outlives any number of throwaway
    /// evictions after it, even with the table full; and a full table of
    /// settled rows files no throwaway at all.
    #[test]
    fn evicted_ids_keep_a_settled_row_through_throwaway_churn() {
        let key = |s: String| PlayerKey::new(s.as_bytes()).unwrap();
        let cap = crate::store::MAX_SAVED_PLAYERS;
        let mut ids = EvictIds::default();
        let victim = key("victim".into());
        ids.put(&victim, 0x0105, true);
        for n in 0..cap + 500 {
            ids.put(&key(format!("sybil-{n}")), 0x1000 + n as u32, false);
        }
        assert_eq!(ids.find(&victim), Some(0x0105), "churned out");
        assert_eq!(
            ids.find(&key("sybil-0".into())),
            None,
            "oldest throwaway goes"
        );
        assert_eq!(
            ids.find(&key(format!("sybil-{}", cap + 499))),
            Some(0x1000 + cap as u32 + 499)
        );
        // A table of settled rows: a throwaway is not filed over it, a
        // settled newcomer takes the oldest.
        let mut full = EvictIds::default();
        for n in 0..cap {
            full.put(&key(format!("real-{n}")), n as u32 + 1, true);
        }
        full.put(&key("throwaway".into()), 9, false);
        assert_eq!(full.find(&key("throwaway".into())), None);
        assert_eq!(full.find(&key("real-0".into())), Some(1));
        full.put(&key("settled".into()), 10, true);
        assert_eq!(full.find(&key("settled".into())), Some(10));
        assert_eq!(full.find(&key("real-0".into())), None);
        full.forget(&key("settled".into()));
        assert_eq!(full.find(&key("settled".into())), None);
    }

    /// The ids survive a restart through their file: written whole, oldest
    /// first, read back for the rows the boot's `keep` accepts, and a
    /// broken line costs only itself.
    #[test]
    fn evicted_ids_round_trip_through_their_file() {
        let key = |s: &str| PlayerKey::new(s.as_bytes()).unwrap();
        let mut path = std::env::temp_dir();
        path.push(format!("gates-evicted-{}.world", std::process::id()));
        let file = evict_ids_path(&path);
        let _ = std::fs::remove_file(&file);
        let mut ids = EvictIds::open(Some(file.clone()));
        let msg = ids.take_write().expect("a fresh table writes once");
        assert!(msg.text.is_empty());
        assert!(ids.take_write().is_none(), "nothing moved since");
        ids.put(&key("0xaa"), 0x0201, true);
        ids.put(&key("0xbb"), 0x0302, false);
        ids.put(&key("0xcc"), 0x0403, true);
        let msg = ids.take_write().expect("rows moved");
        assert_eq!(msg.path, file);
        std::fs::write(&file, format!("{}not a row\n", msg.text)).unwrap();

        let mut back = EvictIds::open(Some(file.clone()));
        // The boot's rule stands in: 0x0403 is worn by a body again.
        let n = back.load(|id| id != 0x0403).expect("reads");
        assert_eq!(n, 2);
        assert_eq!(back.find(&key("0xaa")), Some(0x0201));
        assert_eq!(back.find(&key("0xbb")), Some(0x0302));
        assert_eq!(back.find(&key("0xcc")), None);
        // The settled flag came back too: a throwaway cannot take its row.
        assert!(back.entries.iter().flatten().any(|r| r.1 == 0x0201 && r.3));
        let _ = std::fs::remove_file(&file);
        assert_eq!(EvictIds::open(Some(file)).load(|_| true).unwrap(), 0);
    }

    /// `world_slot_of` reads the sim's id → slot hint, which is only a
    /// hint: through joins, leaves into sleep, a death written straight
    /// into `players` and its respawn, a takeover that hands a sleeper the
    /// new connection's id, an eviction, and a return that rekeys the
    /// evicted id's things, it names the slot the scan it replaced named,
    /// for every id the shard ever minted and for ids no player wears.
    #[test]
    fn world_slot_of_answers_as_the_scan_through_churn() {
        let stats = ShardStats::default();
        let mut core = Box::new(ShardCore::new(SEED));
        let key = |n: u8| PlayerKey::new(format!("0x{:040x}", n).as_bytes()).unwrap();
        let id = |gen: u32, s: usize| protocol::player_id(gen, s);
        let mut minted: Vec<u32> = Vec::new();
        let check = |core: &ShardCore, minted: &[u32], when: &str| {
            let mob = sim_core::limits::MOB_ID_TAG;
            let strays = [0, 1, mob, mob | 3, sim_core::world::STRUCT_VICTIM];
            for &who in minted.iter().chain(strays.iter()) {
                let scan = core
                    .world
                    .players
                    .iter()
                    .position(|p| p.active && p.id == who);
                assert_eq!(
                    ShardCore::world_slot_of(&core.world, who),
                    scan,
                    "{when}: id {who:#x}"
                );
            }
        };
        let tick = |core: &mut ShardCore| core.tick_bare(&stats, |_, _, _| true);

        for s in 0..4 {
            assert!(core
                .connect_as(s, id(1, s), Some(key(s as u8 + 1)), None)
                .is_some());
            minted.push(id(1, s));
        }
        check(&core, &minted, "joins queued");
        tick(&mut core);
        check(&core, &minted, "joined");

        core.disconnect(1);
        core.disconnect(2);
        tick(&mut core);
        assert_eq!(core.world.sleepers(), 2);
        check(&core, &minted, "two asleep");

        let w = ShardCore::world_slot_of(&core.world, id(1, 0)).expect("seated");
        core.world.players[w].dead = true;
        core.world.players[w].hp = 0;
        check(&core, &minted, "a corpse");
        core.push_action(0, ActionMsg::Respawn { on_bag: false });
        tick(&mut core);
        assert!(!core.world.players[w].dead, "respawned");
        check(&core, &minted, "respawned");

        // Wallet 2 comes back to its sleeper: the body takes the new id.
        assert!(core.connect_as(1, id(2, 1), Some(key(2)), None).is_some());
        minted.push(id(2, 1));
        tick(&mut core);
        assert_eq!(ShardCore::world_slot_of(&core.world, id(1, 1)), None);
        check(&core, &minted, "taken over");

        for s in 4..MAX_PLAYERS {
            assert!(core.connect(s, id(1, s)), "filler {s}");
            minted.push(id(1, s));
        }
        tick(&mut core);
        check(&core, &minted, "full");

        // A stranger on a full shard evicts wallet 3's sleeper.
        let (_, gone) = core
            .connect_as(2, id(2, 2), Some(key(0xee)), None)
            .expect("admitted");
        assert_eq!(gone.expect("keyed victim").0, key(3));
        minted.push(id(2, 2));
        tick(&mut core);
        assert_eq!(core.world.evictions, 1);
        check(&core, &minted, "evicted");

        // Wallet 3 returns through a filler's freed connection, evicting the
        // filler's sleeper and rekeying its old id's things to the new one.
        core.disconnect(5);
        tick(&mut core);
        assert!(core.connect_as(5, id(2, 5), Some(key(3)), None).is_some());
        minted.push(id(2, 5));
        tick(&mut core);
        assert_eq!(core.world.evictions, 2);
        assert!(ShardCore::world_slot_of(&core.world, id(2, 5)).is_some());
        check(&core, &minted, "back after eviction");
    }
}
