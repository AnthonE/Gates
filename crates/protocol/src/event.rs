//! The reliable event lane, S→C (NETCODE.md §2: the bidi stream carries
//! "chunk event fan-out · chat · transactions" — this module is that
//! lane's v1 schema, opened by the gather slice). One datagram-style kind
//! (`KIND_EVENT`) with a subtype field: gather payouts, own-inventory
//! updates, scatter-slot harvested/respawned facts, the batched
//! harvested-set join sync, and the item-name catalog.
//!
//! Everything here rides length-prefixed frames on the handshake bidi
//! stream (ordered + reliable), so there is no ack/baseline machinery:
//! a message arrives exactly once, in order, or the connection is dead.
//! Encode and decode are total and allocation-free like the datagrams —
//! the client decodes server bytes, the server encodes on the sim thread.

use crate::bits::{BitReader, BitWriter, WireError};
use crate::chat::{read_text, write_text, Channel, ChatText};
use crate::loc_max;
use crate::pins::PinSet;
use crate::{
    expect_zero_padding, BUILD_CELL_BITS, BUILD_LEVEL_BITS, BUILD_LOC_BITS, DEPLOY_ROW_BITS,
    DMG_BAND_BITS, KIND_BITS, KIND_EVENT, PIECE_ROW_BITS, PLATE_BIAS, PLATE_BITS, POS_XZ_BITS,
    POS_Y_BIAS, POS_Y_BITS,
};
use sim_core::backpack::BackpackRec;
use sim_core::build::{
    BuildContent, PieceDef, PieceRec, DMG_BANDS, LOC_EDGE_ZLO, LOC_NONE, LOC_RISER_XLO, MAT_METAL,
    SHAPE_TRI_FLOOR_FRAME,
};
use sim_core::collide::{Part, PART_BITS};
use sim_core::combat::{ARMOR_MAX_PCT, HURT_SECTORS, WEAR_NONE};
use sim_core::craft::{CraftContent, CraftJob, RecipeDef, CLASS_MAX, CLASS_OTHER, STATION_MAX};
use sim_core::deploy::{
    BagAnchor, DeployContent, DeployDef, DeployRec, ARCH_MAX, BAG_CAP, MATTER_MAX, PLACE_FRAME,
};
use sim_core::frame::Frame;
use sim_core::gather::ItemStack;
use sim_core::inventory::{slots_in, CONT_MAX, CONT_SELF};
use sim_core::lattice::LPt;
use sim_core::limits::{
    CRAFT_QUEUE, HEARTH_STOCK_ROWS, INV_SLOTS, KNOWN_WORDS, MAX_BUILD_COORD, MAX_BUILD_SOCKETS,
    MAX_DEPLOY_COSTS, MAX_DEPLOY_DEFS, MAX_ITEM_DEFS, MAX_PIECE_COSTS, MAX_PIECE_DEFS, MAX_RECIPES,
    MAX_RECIPE_INPUTS, MAX_RESEARCH_ROWS, WEAR_SLOTS,
};
use sim_core::research::{ResearchRow, NO_RECIPE};
use sim_core::sock::Sock;

/// Longest event-lane message. Sized by the worst subtypes (a full
/// ground-stack batch ≈ 315 B; a full catalog batch ≈ 284 B since v102 —
/// 29 header bits and seven rows of 320, held by the assert at
/// `CATALOG_ROW_MAX_BITS` and `catalog_batches_walk_the_table_within_cap`)
/// with headroom; the client-side framer refuses past it. 448 since v144:
/// a box of thirty loaded guns is 30 × 102 bits once a stack carries its
/// data.
/// Registered in DECISIONS.md §open.
pub const MAX_EVENT_MSG_BYTES: usize = 448;

/// Harvested cells one sync message carries (join sync is drip-fed, one
/// message per client per tick — server core). Overflow policy: the next
/// message continues the walk.
pub const SLOT_SYNC_BATCH: usize = 64;
// The slot sync's grubbed bits are one `u64`.
const _: () = assert!(SLOT_SYNC_BATCH <= 64);

/// Regrowing trees one grow-sync message carries (tree growth v0): eight
/// bytes a tree, 32 of them in 258 — inside `MAX_EVENT_MSG_BYTES` with room.
pub const GROW_SYNC_BATCH: usize = 32;

/// Worn ore nodes one stage message carries: a live crumble is one, the join
/// walk fills it. 33 bits a node, 32 of them in 136 B.
pub const NODE_STAGE_BATCH: usize = 32;

/// Item names one catalog message carries. Four since v144: a worst-case
/// row is 557 bits with a gun's handling, v131's damage, v135's fifth oven
/// arch, v137's pour and v144's spread and round, and five of them would
/// pass `MAX_EVENT_MSG_BYTES` (the assert at `CATALOG_ROW_MAX_BITS`).
pub const CATALOG_BATCH: usize = 4;

/// Skin rows one skin-catalog message carries. A row is at most
/// 16 + 16 + 24 + 2 + 32 + 1 + 64 + 5 + 24 × 8 = 352 bits since a painted
/// skin's texture hash rode along (v110), so six are ≈ 264 B — inside
/// `MAX_EVENT_MSG_BYTES`, and `skin_batches_fit_the_message_cap` measures
/// it rather than trusting this sum.
pub const SKIN_BATCH: usize = 6;

/// Longest work name on the wire (`SUB_WORK_DEF`).
pub const WORK_NAME_BYTES: usize = 20;
/// Longest speaker, topic or mechanism name on the wire (`SUB_ARC_PLACE`).
pub const ARC_NAME_BYTES: usize = 24;
/// Longest line a speaker says or a stone holds (`SUB_ARC_TEXT`).
pub const ARC_TEXT_BYTES: usize = 280;
/// `SUB_ARC_PLACE` kinds.
pub const ARC_SPEAKER: u8 = 0;
pub const ARC_INSCRIPTION: u8 = 1;
pub const ARC_MECH: u8 = 2;
/// What asking a gift topic came to (`SUB_ARC_TEXT`, wire v130): none for
/// a plain answer, else one of `content::bake::Gift`'s outcomes.
pub const ARC_GIFT_NONE: u8 = 0;
pub const ARC_GIFT_GUEST: u8 = 1;
pub const ARC_GIFT_OWNED: u8 = 2;
pub const ARC_GIFT_GIVEN: u8 = 3;
pub const ARC_GIFT_SHORT: u8 = 4;
pub const ARC_GIFT_WAITING: u8 = 5;

/// A gift topic (`content/arc.toml` `gift`, wire v130): the skins asking
/// it hands over, by catalog id, and what it costs, `count` 0 being free.
/// A plain topic is the default, `gift: false`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TopicOffer {
    pub gift: bool,
    pub n: u8,
    pub catalogs: [u16; sim_core::lore::MAX_GIFT_ROWS],
    /// The price's item row and count.
    pub item: u16,
    pub count: u16,
}

impl TopicOffer {
    pub fn catalogs(&self) -> &[u16] {
        &self.catalogs[..(self.n as usize).min(sim_core::lore::MAX_GIFT_ROWS)]
    }

    /// Asking takes a price from the pack.
    pub fn priced(&self) -> bool {
        self.gift && self.count > 0
    }
}
/// Longest unlock name on the wire.
pub const UNLOCK_NAME_BYTES: usize = 16;

/// Vendor offers one message carries (`sim_core::vend`, wire v86). A row is
/// 3 + 4 × 16 + 5 bits plus the vendor's name on its first row (≤ 16
/// bytes), so eight are well inside `MAX_EVENT_MSG_BYTES`.
pub const VEND_BATCH: usize = 8;
/// Longest vendor name on the wire.
pub const VENDOR_NAME_BYTES: usize = 16;

/// Loose ground stacks one sync message carries (ground items v0).
/// A lying stack is 118 bits; the widest record — a stack still flying,
/// carrying a condition and a skin (v114) — is 190, so thirteen of those
/// are 311 B, inside `MAX_EVENT_MSG_BYTES` (sixteen were, until the skin
/// took 17 bits a record, and fourteen until the throw took 41): the assert at
/// `GITEM_SYNC_COUNT_BITS` and `gitem_sync_widest_batch_fits_the_cap`
/// hold it there. Overflow policy: the next message
/// continues the walk, exactly as the bag walk does — and the walk
/// restarts whenever the store moves, which for litter is often, so a
/// batch much larger than this would spend a tick's lane on a set the
/// next barrel invalidates. Proposed default, DECISIONS.md §open (ground
/// items v0).
pub const GITEM_SYNC_BATCH: usize = 13;

/// Plants one sync message carries (wire v135, farming v2). A record is
/// [`PLANT_REC_BITS`] = 111 bits, so sixteen are ~225 B, inside
/// `MAX_EVENT_MSG_BYTES`; the assert at `PLANT_SYNC_COUNT_BITS` holds it.
/// Overflow policy: the next message continues the walk.
pub const PLANT_SYNC_BATCH: usize = 16;

/// Arrows in bodies one sync message carries (wire v94): the body, the
/// round, where in it the arrow went in and which way. Fifteen bytes a
/// record, so sixteen are ~240 B, inside `MAX_EVENT_MSG_BYTES`. Overflow policy: the
/// next message continues the walk, as the loose stacks' does, and the walk
/// restarts whenever an arrow goes into a body or comes out of one.
pub const LODGED_SYNC_BATCH: usize = 16;

/// Recipe rows one recipes message carries (a full row is ~22 B; four
/// keep the drip well under the message cap).
pub const RECIPE_BATCH: usize = 4;

/// Research rows one research-rows message carries (tech tree v0). A row
/// is 6 B flat, so four ride far under the cap; the batch matches
/// `RECIPE_BATCH` because the two tables drip side by side on join.
pub const RESEARCH_BATCH: usize = 4;

/// Placed-piece records one sync message carries (a record is at most 214
/// bits since v134 carries its id, its building's frame and its footprint;
/// eleven keep the batch ≈ 296 B, under the message cap, and the assert at
/// `PIECE_REC_BITS` holds it there). The join walk is drip-fed like the
/// harvested-set sync.
pub const PIECE_SYNC_BATCH: usize = 11;

/// Piece-def rows one defs message carries (a full row is ~11 B).
pub const PIECE_DEFS_BATCH: usize = 6;

/// Placed-deployable records one sync message carries (a record is 89
/// bits — address, row, state, damage, the pose, the beds and since v102
/// the exact hp; 24 keep the batch ≈ 270 B, under the 320 B message cap,
/// held by the assert at `DEPLOY_REC_BITS`). The join walk is drip-fed
/// like the piece sync.
pub const DEPLOY_SYNC_BATCH: usize = 24;

/// Deploy-def rows one defs message carries (a full row is ~5 B).
pub const DEPLOY_DEFS_BATCH: usize = 8;

/// Death-backpack records one sync message carries (a record is 80 bits
/// — id + the three position quanta; 16 keep the batch ≈ 162 B, well
/// under the message cap). The join walk is drip-fed like the deploy
/// sync, and for the same reason: a bag standing when you arrive must be
/// there when you look, without a burst at the door.
pub const BAG_SYNC_BATCH: usize = 16;

/// Longest item display name on the wire; the catalog bake refuses past
/// it (content names are short by construction — CONTENT.md §2).
pub const MAX_ITEM_NAME_BYTES: usize = 24;

/// Slots one container-sync message carries. Not a drip constant like the
/// syncs above it, and that is the point: the widest container is
/// `INV_SLOTS` and a slot is 53 bits (v42 added 16 of condition), so a
/// *whole* container is ≈ 205 B —
/// comfortably inside `MAX_EVENT_MSG_BYTES` — and a cursor would buy a
/// second walk to restart, a second reset flag to get wrong, and a window
/// in which a panel is drawn half full. One message, one truth.
pub const CONT_SYNC_BATCH: usize = INV_SLOTS;

/// Widened 5 → 6 with `PROTO_VER` 13 (piece damage v0): the struct-hit
/// subtype was the 31st of the 32 a 5-bit field holds, which left one code
/// and no room for the unknown-subtype probe to have anything to probe.
/// One bit on every event message, taken while the goldens were being
/// regenerated anyway — the cheapest moment there will ever be.
///
/// Widened 6 → 7 with `PROTO_VER` 76 (the pack call) for the same reason:
/// the howl was the 64th of the 64 a 6-bit field holds, and weather v0 had
/// just spent 60–62.
const SUB_BITS: u32 = 7;
const SUB_GATHER: u32 = 0;
const SUB_INV: u32 = 1;
const SUB_SLOT_HARVESTED: u32 = 2;
const SUB_SLOT_RESPAWNED: u32 = 3;
const SUB_SLOT_SYNC: u32 = 4;
const SUB_CATALOG: u32 = 5;
const SUB_WEAK_MARK: u32 = 6;
const SUB_CRAFT_Q: u32 = 7;
const SUB_CRAFT_DONE: u32 = 8;
const SUB_CRAFT_REFUSED: u32 = 9;
const SUB_RECIPES: u32 = 10;
const SUB_PIECE_PLACED: u32 = 11;
const SUB_PIECE_SYNC: u32 = 12;
const SUB_BUILD_REFUSED: u32 = 13;
const SUB_PIECE_DEFS: u32 = 14;
const SUB_DEPLOY_PLACED: u32 = 15;
const SUB_DEPLOY_SYNC: u32 = 16;
const SUB_DEPLOY_REFUSED: u32 = 17;
const SUB_DEPLOY_DEFS: u32 = 18;
const SUB_PIECE_REMOVED: u32 = 19;
const SUB_DEPLOY_REMOVED: u32 = 20;
const SUB_STOCK: u32 = 21;
const SUB_DOOR: u32 = 22;
const SUB_CHAT: u32 = 23;
const SUB_HIT: u32 = 24;
const SUB_HEALTH: u32 = 25;
const SUB_DEATH: u32 = 26;
const SUB_BAG_DROPPED: u32 = 27;
const SUB_BAG_SYNC: u32 = 28;
const SUB_BAG_REMOVED: u32 = 29;
const SUB_STRUCT_HIT: u32 = 30;
/// The survival clock's three (wire v14, survival.rs). `SUB_VITALS` is the
/// meter pair; the other two are the eat verb's acknowledgement and its
/// refusal, which follow craft/build/deploy's posture that a verb which
/// did nothing says so rather than swallowing the press.
const SUB_VITALS: u32 = 31;
const SUB_CONSUMED: u32 = 32;
const SUB_CONSUME_REFUSED: u32 = 33;
/// The drink verb's acknowledgement (wire v15, survival.rs). Its refusal
/// rides `SUB_CONSUME_REFUSED` — one refusal channel for the whole
/// survival module, because the HUD's answer to every one of them is the
/// same line — but the acknowledgement is its own subtype: a drink from a
/// salt sea *costs* hp, and `SUB_HEALTH` is absolute, so a client that
/// only heard the new hp could not name what took it.
const SUB_DRANK: u32 = 34;
/// `SUB_DRANK`'s kind (v137): a mouthful, a vessel filled, one poured out.
const DRANK_KIND_BITS: u32 = 2;
const DRANK_KIND_DRINK: u32 = 0;
const DRANK_KIND_FILL: u32 = 1;
const DRANK_KIND_POUR: u32 = 2;
/// The death screen closed and a body woke (wire v16, world.rs). 36th of
/// the 64 a 6-bit field holds, so no other event message moved for it.
const SUB_RESPAWN: u32 = 35;
/// The move acknowledgement and its refusal (wire v17, `inventory.rs`).
/// 37th and 38th of the sixty-four v13's width holds, so nothing moved.
const SUB_MOVED: u32 = 36;
const SUB_MOVE_REFUSED: u32 = 37;
/// An open container's contents (wire v19). 39th of the sixty-four, so
/// nothing moved for it.
///
/// **The first S→C message addressed to one client on purpose rather than
/// by accident.** Every other unicast on this lane is an own-fact — your
/// gather, your health, your refusal — and is unicast because nobody else
/// would want it. This one is unicast because everybody else *would*: a
/// box's contents fanned out to AOI is a raider reading a base's stock
/// from outside its walls, which is ESP with a nicer name, plus a
/// bandwidth bill for a panel nobody has open. The audience is exactly
/// the client that asked, for exactly as long as the server can still
/// prove it is in reach.
const SUB_CONT_SYNC: u32 = 38;
/// A piece was bought back to full (`EV_PIECE_REPAIRED`, wire v20).
/// Broadcast, and `SUB_STRUCT_HIT`'s mirror image field for field, so the
/// two writers of a client's hp mirror read the same.
const SUB_PIECE_REPAIRED: u32 = 39;
/// A charge was planted and its fuse is burning (`EV_CHARGE_PLACED`, wire
/// v23). Broadcast, and that is the whole point of it: a burning fuse is
/// the one fact in this game the *defender* needs more urgently than the
/// actor. `SUB_PIECE_REPAIRED`'s address layout, with the fuse where its
/// `healed`/`hp` pair sits.
const SUB_CHARGE_PLACED: u32 = 40;
/// The oven at the address is now lit or out (oven v0, `sim-core/oven.rs`).
/// `SUB_DOOR`'s shape minus the `loc` — an oven stands on the plane, never
/// on an edge — plus the actor, because "who lit this" is the one thing a
/// door's event does not have to carry and a fire's does: zero means the
/// fire ran out of fuel and snuffed itself, and a client that could not
/// tell that from a hand on the switch would owe a toast it should not
/// print.
const SUB_OVEN: u32 = 41;
/// Somebody knocked (lock v1, wire v30). Broadcast, `SUB_DOOR`'s address
/// with a player id where its three state bits sit.
const SUB_KNOCK: u32 = 42;
/// A correct code (lock v1, wire v30). **Own-fact**, and the reason it is
/// its own subtype rather than a fourth bit on `SUB_DOOR`: `SUB_DOOR` is a
/// broadcast, and a grant is true of exactly one recipient.
const SUB_AUTH: u32 = 43;
/// The highest live subtype, named rather than counted — `world.rs`'s
/// `EV_MAX` discipline applied to the wire half.
///
/// `trailing_garbage_and_unknown_subtype_are_malformed` probes "the first
/// unused subtype", and it had that written as `SUB_RESPAWN + 1`. Two
/// subtypes landed above `SUB_RESPAWN` and the probe silently became a
/// probe of a **live** code — it caught it here only because the new
/// decoder arm rejected its all-zero payload, which is luck, not a gate.
/// Deriving the probe from this constant is what makes it stay a probe.
/// A blueprint learned (research v0). Own-fact, `SUB_AUTH`'s posture:
/// what a rival has unlocked is their tech level and nobody else's
/// business.
const SUB_RESEARCH: u32 = 44;
/// A research request bounced, with its `research::REFUSE_R_*` reason.
const SUB_RESEARCH_REFUSED: u32 = 45;
/// The whole known-blueprint mask, restated. Sent on join and on any
/// change rather than only as a delta, for the reason `structures.rs`
/// reads the mirror rather than the deltas: a client that missed one
/// `SUB_RESEARCH` would grey a recipe the player has paid for, forever,
/// with no event left to correct it. Sixty-four bits is cheaper than that
/// failure and it makes the state unloseable by construction.
///
/// **One 64-bit word of it per message since v123** (Rust's tree items took
/// the mask to 128 bits): a word index, then the word. Each message is still
/// the whole of its word, so a lost one is repaired by the next statement of
/// that word, and the sim states both at every door (`research::state_known`).
const SUB_KNOWN: u32 = 46;
/// The word index `SUB_KNOWN` leads with: `KNOWN_WORDS` of them.
const KNOWN_WORD_BITS: u32 = 1;
const _: () = assert!(KNOWN_WORDS <= 1 << KNOWN_WORD_BITS);
/// An arrow left a bow (`sim-core/ranged.rs`, wire v33). Broadcast — an
/// arrow in the air is a world fact like a door swinging.
///
/// The five fields are exactly what redraws the sim's own arc and nothing
/// more: the shooter (whose snapshot position, plus the constant eye
/// height both sides know, is the origin), the two aim angles, and the
/// round's speed and drop. `client-core` holds no content tables, so the
/// ballistics have to cross; carrying them also means the tracer
/// integrates the same integers the sim did rather than approximating
/// them. See `world.rs`'s `EV_SHOT` for the full argument.
const SUB_SHOT: u32 = 47;
/// Research rows `first..first+count`, dripped like the recipe table
/// (wire v38, tech tree v0) — the tree panel's data: what each node
/// costs, which recipe it unlocks, and the `requires` edge the graph is
/// drawn from. The coin item rides every batch header rather than its
/// own message: three spare bytes against a subtype nobody else needs.
const SUB_RESEARCH_ROWS: u32 = 48;
/// A gather swing the node refused (wire v42, `EV_GATHER_REFUSED`).
/// Own-fact, `SUB_CONSUME_REFUSED`'s posture — a button that did nothing
/// says so — and it carries the **held item** beside the reason, because
/// the sentence the HUD owes is *a torch cannot fell a tree*, not "bare
/// hands" (`NOW.md` §0kit item 2). 50th of the 64 a 6-bit field holds.
const SUB_GATHER_REFUSED: u32 = 49;
/// **Your own bags**, whole, with each one's cooldown state (wire v43,
/// bag choice v0). Own-fact and `SUB_KNOWN`'s posture in both halves.
///
/// *Own*, because `DeployRec::owner` is deliberately not on the wire, so
/// the deploy mirror a client already holds says where every bed on the
/// island is and cannot say which are its own. The death screen has to
/// know — a screen that offers "wake on your bag" to a player who has
/// never placed one is a button that always lands on a beach — and the
/// alternative to this message is an owner id on every deployable anyone
/// can see, which hands a raider the census.
///
/// *Whole*, because a delta of a set this small buys nothing and can be
/// lost: a client that missed one placement would offer a bag it does not
/// have, or hide one it does, with no event left to correct it. Eight
/// entries is `BAG_CAP`, which placement already enforces.
///
/// *When*: at a join and after a resync, on the tick one of the owner's
/// bags is placed, taken down or spent by a wake on it, and on their
/// death, ahead of the `Death`.
///
/// The `ready` bit is a **snapshot at send**, not a subscription: a
/// cooldown lapses on a clock that emits nothing. `world.rs`'s respawn is
/// still the authority and still falls back to the beach, and the client
/// says which anchor answered (`ui::death::woke`), so a stale bit costs a
/// sentence rather than a wrong place to wake up. A bag that is not ready
/// carries its seconds to go after the bit (v115, `BagAnchor::wait_s`), and
/// the client counts them down itself: the death screen's timer.
/// **50, not 49** — see `PROTO_VER`'s v43 note. This landed on a branch
/// as 49 with `PROTO_VER` 42, and the gather refusal above landed on the
/// trunk as the same two numbers. Two layouts under one version is
/// `worldsave.rs`'s format-3 collision, and it takes the same cure: the
/// trunk's number stands and this takes the next one neither claimed.
const SUB_BAGS: u32 = 50;
/// Where an arrow stopped, and on what kind of surface (wire v45,
/// `sim-core/ranged.rs`). Broadcast, `SUB_SHOT`'s posture: a scuff in the
/// world is a world fact, and unlike the shot it outlives the moment —
/// somebody walking past later is the second audience.
///
/// **The position is absolute and in the entity lane's own quanta**, which
/// is the whole of why this message is four fields and not seven. A mark
/// is placed once and never moves, so there is no baseline to delta
/// against and no interpolation to feed; and reusing `POS_XZ_BITS` /
/// `POS_Y_BITS` / `POS_Y_BIAS` means the window check here is the one
/// `write_bag` already performs, rather than a second opinion about where
/// the island is.
///
/// `surf` is two bits and the fourth value is refused at decode — the
/// posture `SEL_BITS` takes for hotbar 6–7. Three kinds is what the sim's
/// stop test can answer (`ranged::SURF_*`); a fourth would be a new
/// question asked on the hot path, not a spare code waiting here.
const SUB_IMPACT: u32 = 51;
/// A body swung, and every client drawing that body needs to know.
///
/// One `u32` and nothing else — no position, because every body's place is
/// already in the snapshot, and no outcome, because the arm moves whether
/// or not the swing found anything. `SUB_SHOT` is the shape this copies:
/// a broadcast cosmetic fact about someone else's hands.
const SUB_SWING: u32 = 52;
/// `EV_HURT` (v57): the victim's half of a landed blow — a direction and a
/// magnitude, unicast to the person it happened to. `SUB_HIT` is the other
/// half and goes to the other person; the two are deliberately separate
/// subtypes rather than one with an audience flag, because the audience is
/// the server's decision and nothing on the wire should be able to claim it.
const SUB_HURT: u32 = 53;
/// `EV_RELOAD` (v59): how full your own magazine is, and how many rounds
/// the last fill took out of the pack.
///
/// **Own-fact, unicast**, and that is a disclosure call rather than a fan-out
/// one: how many rounds the player across the valley has left is exactly
/// what tells you when to push them, so a broadcast of it would be a
/// wallhack that the client could not choose not to draw. `SUB_HIT` and
/// `SUB_HURT` two lines up split for the same reason and it is stated there.
///
/// Loaded AND ceiling on every message, never a delta: `client-core` holds
/// no content tables, so a client told only "four" cannot draw `4/6`, and a
/// dropped increment would leave the HUD claiming rounds the sim does not
/// have until the player found out by pulling the trigger. `SUB_KNOWN`'s
/// self-healing shape (`world.rs`'s `EV_RELOAD` doc says it in full).
const SUB_RELOAD: u32 = 54;
/// `EV_RELOAD_REFUSED` (v59): why a reload did nothing, and — on the dry
/// click — the authoritative statement that the magazine is at zero.
///
/// `SUB_GATHER_REFUSED`'s shape with one field more. The count travels
/// because the trigger pulled on an empty cylinder arrives *here* rather
/// than as a shot, so without it the HUD would have to infer emptiness from
/// a shot that never came, which is the same silence as a dropped datagram.
const SUB_RELOAD_REFUSED: u32 = 55;
/// `EV_WOUNDED` (v63): you went down — the ticks until the roll and the
/// chance of getting up at it, per mille. Own-fact, `SUB_RESPAWN`'s
/// audience: the one body on the ground. The two numbers are the whole of
/// the screen (`reference/WOUNDED.md` §2.5 — the reference showed neither
/// for eight years and then made showing them a feature); the client
/// counts the first down at the tick rate it already runs and prints the
/// second as it was read at the fall (`sim-core/world.rs` `EV_WOUNDED`).
const SUB_WOUNDED: u32 = 56;
/// `EV_RECOVERED` (v63): you got up — the chance the roll beat, per mille,
/// and the hp you stand with. Own-fact, `SUB_WOUNDED`'s audience. The
/// other end of the crawl is `SUB_DEATH`, which is broadcast, and the
/// asymmetry is the point: a kill is the feed's business, a recovery is
/// yours.
const SUB_RECOVERED: u32 = 57;
/// One batch of the loose-stack walk (ground items v0, wire v65) — what a
/// smashed barrel left lying on the island. `BAG_SYNC`'s shape one store
/// over, plus the two fields a bag deliberately does not carry: **what the
/// stack is and how many**, because a loose stack has no panel to open and
/// the client has to draw and name the thing itself.
const SUB_GITEM_SYNC: u32 = 58;
/// Help progress/clear state, visible only to the two participants (v66).
const SUB_ASSIST: u32 = 59;
/// The admin's say over the sky and the clock (weather v0, wire v75): the
/// whole `sim_core::weather::Env`, broadcast when it changes and on join.
/// The schedule itself never crosses — it is a function of the seed and
/// the tick every client already holds.
const SUB_ENV: u32 = 60;
/// The owner's wet and cold (weather v0, wire v75): per cent each, and
/// whether the cold is hurting. Own-fact, `SUB_VITALS`' audience, sent when
/// the per-cent reading moves.
const SUB_EXPOSURE: u32 = 61;
/// The regrowing trees a late joiner needs (tree growth v0, wire v75):
/// `(cx, cz, grown_at)` batches, walked after the harvested set's reset.
const SUB_SLOT_GROW_SYNC: u32 = 62;
/// `EV_HOWL` (v76): a pack animal called its pack. The animal's tagged
/// roster id and nothing else — `SUB_SWING`'s shape: where the animal is,
/// the snapshot already says; that the call went up, only this can.
const SUB_HOWL: u32 = 63;
/// The skin catalog (skins v0, wire v77), dripped at join beside the item
/// catalog: each row's catalog id, the item it fits, its tint, its price if
/// it has one, and its name.
const SUB_SKINS: u32 = 64;
/// What skins the owner owns (skins v0): a bitset over catalog rows,
/// `sim_core::skin::SkinSet` exactly, sent whenever the sim's copy moves.
const SUB_SKINS_OWNED: u32 = 65;
/// Who a player id is: proven address, platform name, picture (v85).
const SUB_TAG: u32 = 66;
/// The town's vendor offers (wire v86), dripped at join: rows
/// `first..first + count` of `total`, each naming its vendor (kiosk), what
/// it takes and what it gives; a vendor's first row carries its name.
const SUB_VEND_OFFERS: u32 = 67;
/// A trade went through (own-fact): the offer and how many times.
const SUB_VEND: u32 = 68;
/// A trade was refused (own-fact): why, and which offer.
const SUB_VEND_REFUSED: u32 = 69;
/// The ziggurat's card doors that stand open (wire v87), a bit per door:
/// sent to everyone when the set changes and to a joiner.
const SUB_CARD_DOORS: u32 = 70;
/// A swipe was refused (own-fact): why, and which door.
const SUB_SWIPE_REFUSED: u32 = 71;
/// Until when you are hostile (own-fact, wire v89): the low 32 bits of the
/// tick town protection returns, 0 when it has. Sent when it moves.
const SUB_HOSTILE: u32 = 72;
/// A town sentry locked on to a player (wire v92, `sim_core::sentry`): which
/// gun, and who. The beep before it fires, to everyone who has the gun in
/// interest.
const SUB_SENTRY_LOCK: u32 = 73;
/// THE GATE's respawn point (own-fact, wire v92): 0 while locked, else the
/// low 32 bits of the tick it is next free (now or earlier means ready).
const SUB_GATE_SPAWN: u32 = 74;
/// Somebody else's hands, heard (wire v93): a reload, a meal or a dressing,
/// a drink, a keypad taking a code, a box or a bag opened, a bow drawn. The body, what it
/// did ([`DEED_RELOAD`]…), and for a meal the item, so a bandage is not
/// heard as a bite. Sent only to clients drawing that body and within
/// earshot of it (`sim_core::limits::ACT_HEAR_CM`).
///
/// **The sound of the act and nothing about it.** The own-facts it is heard
/// from stay unicast — how many rounds went in (`SUB_RELOAD`), whose code a
/// lock now knows (`SUB_AUTH`), what is in the box — because each of those
/// is intelligence. That something clicked, at a body you can already see
/// and close enough to hear, is what Rust plays to everyone near.
const SUB_HEARD: u32 = 75;
/// The arrows standing in bodies (wire v94): which body, and where in it
/// and which way in its own frame (`sim_core::spent::lodge_pose`), so a
/// client draws them on the players and animals it can see. A walk like the
/// loose stacks', restarted whenever an arrow goes in or comes out.
const SUB_LODGED_SYNC: u32 = 76;
/// Which arrow your bow looses (own-fact, wire v94): the weapon and the
/// round, `NO_ITEM` for none carried — the kind `R` picked, or the next one
/// along once that runs out (`sim_core::world::EV_AMMO`).
const SUB_AMMO: u32 = 77;
/// A fire burning on the ground (wire v94): where, in body quanta like
/// `SUB_IMPACT`, and the tick it goes out — what a fire arrow leaves
/// (`sim_core::fire`). Broadcast.
const SUB_FIRE: u32 = 78;
/// One work's definition (wire v95, `sim_core::works`), dripped at join:
/// where it stands, its act and hours, its quota and tank, and the names of
/// it and its unlocks.
const SUB_WORK_DEF: u32 = 79;
/// One work's state now (wire v95): sealed, open, lit or counting down
/// (v156, and the tick it lights), its tank, its quota
/// so far, the receiver's own share, and every unlock the island holds.
/// Per client, sent when it moves and to a joiner.
const SUB_WORK_STATE: u32 = 80;
/// A work changed (wire v95, `EV_WORK`): opened, lit, lit by its fallback
/// hour, went to embers, rekindled — and by whom. Broadcast.
const SUB_WORK: u32 = 81;
/// An arc verb was refused (own-fact, wire v95): why, the op and its target.
const SUB_ARC_REFUSED: u32 = 82;
/// Where a speaker, an inscription or a mechanism stands, and its name — a
/// speaker's topics, a mechanism's dials (wire v96), dripped at join.
const SUB_ARC_PLACE: u32 = 83;
/// A speaker's answer or an inscription's text (own-fact, wire v96): what the
/// server composed for the player who stood there and asked.
const SUB_ARC_TEXT: u32 = 84;
/// A mechanism's dials and whether it is resting (wire v96): per client,
/// when they move and to a joiner.
const SUB_ARC_DIALS: u32 = 85;
/// The glyphs you read (own-fact, wire v96), when the mask moves.
const SUB_GLYPHS: u32 = 86;
/// A mechanism was solved, and by whom (wire v96). Broadcast.
const SUB_MECH_SOLVED: u32 = 87;
/// The ancients' alphabet (wire v96), once at join.
const SUB_ALPHABET: u32 = 88;
/// What a player's body is wearing (wire v98): the item in each wear slot,
/// `NO_ITEM` for none — so other clients draw the hood, the helmet, the
/// poncho on the body — and each piece's skin (v102). Never `count` or
/// `cond`. Sent to everyone when it changes and in full to a joiner, one
/// per tick (`SUB_TAG`'s drip).
const SUB_WORN: u32 = 89;
/// One plant (wire v135, farming v2, sim `EV_PLANT` / `EV_PLANT_GONE`): a
/// gone bit, then a [`WirePlant`], or the id and why it left. An upsert is
/// aimed at the clients whose interest holds the plant; a removal is
/// broadcast, so it never leaves a ghost. Code 90 was crops v1's planter
/// beds, which this replaced.
const SUB_PLANT: u32 = 90;
/// A felled tree's stump was grubbed out (wire v101, sim
/// `EV_STUMP_GRUBBED`): the cell, broadcast. A joiner reads the same fact
/// off the slot sync's per-cell bit.
const SUB_STUMP_GRUBBED: u32 = 91;
/// One item's description line (wire v103, `NOW.md` §0cq 7): the index and
/// up to `MAX_ITEM_DESC_BYTES` of text, dripped once to a joiner after the
/// catalog, one a tick.
const SUB_ITEM_DESC: u32 = 92;
/// One board of the wipe's standings (wire v104, `server::standings`): its
/// top rows, how many are ranked, where the receiver stands, and the purse:
/// what each place pays in which coin, what the receiver would take now, and
/// their minutes played against the minimum a purse needs. Per client, when
/// the boards move and to a joiner, one board a tick.
const SUB_STANDING: u32 = 93;
/// The receiver's way out (wire v104, `server::standings`, `WORLD.md` §4):
/// which work is the exchange, whether it is open, whether the island pays
/// out at all (v105), its fee, the coin, and
/// this wallet's cap, what it has put through and what was credited this
/// wipe. Own-fact, at join and when any of it moves.
const SUB_BANK: u32 = 94;
/// Ore nodes crumbled past a stage (wire v106, sim `EV_NODE_STAGE`): each
/// cell and the stage it is drawn at. Broadcast one at a time as they
/// crumble, and walked to a joiner after the harvested set.
const SUB_NODE_STAGE: u32 = 95;
/// Player `id` declared itself an agent at its hello (wire v107,
/// `HELLO_AGENT`): guests and wallets alike, so every client can mark it.
const SUB_AGENT: u32 = 96;
/// The receiver's own team (wire v108, `server::team`): its leader, its
/// members with each one's state and a 1 m position, and an invite waiting
/// on the receiver. Own-fact: sent when it changes and, while anyone is on
/// it, as its members move.
const SUB_TEAM: u32 = 97;
/// A gunshot or a blast heard from past the receiver's interest set (wire
/// v113): what it was and where, to the metre, and nothing about who. The
/// shard sends it out to `GUN_REPORT_CM` / `BLAST_REPORT_CM`; nearer, the
/// shot rides `EV_SHOT` on its body and the blast its impact.
const SUB_REPORT: u32 = 98;
/// You are dead, and were before this connection reached the body (wire
/// v116): the death screen again, for its owner only. See `EventMsg::Dead`.
const SUB_DEAD: u32 = 99;
/// Where your body last fell (wire v116): Rust's death marker. Own-fact. See
/// `EventMsg::DeathMark`.
const SUB_DEATH_MARK: u32 = 100;
/// A vending machine's offers and stock as the receiver sees it (wire v118,
/// `sim_core::shop`): sent when the receiver opens one, and again whenever
/// what it shows changes while it is open. See [`ShopView`].
const SUB_SHOP: u32 = 101;
/// The receiver's shop press answered (wire v118, `EV_SHOP` /
/// `EV_SHOP_REFUSED`): the machine, the op, the row, the lots, and the
/// refusal code, 0 for done.
const SUB_SHOP_RESULT: u32 = 102;
/// An achievement earned, or a set of them finished (wire v119,
/// `server::achievements`). Own-fact. See `EventMsg::Achievement`.
const SUB_ACHIEVEMENT: u32 = 103;
/// THE GATE's wheel starts to turn (wire v123, `EV_WHEEL_SPIN`): the round
/// and where it will land. Broadcast. See `EventMsg::WheelSpin`.
const SUB_WHEEL_SPIN: u32 = 104;
/// The receiver's wheel bet answered (wire v123, `EV_WHEEL_BET` /
/// `EV_WHEEL_REFUSED`). See `EventMsg::WheelBet`.
const SUB_WHEEL_BET: u32 = 105;
/// What the wheel paid the receiver as it stopped (wire v123,
/// `EV_WHEEL_PAID`). See `EventMsg::WheelPaid`.
const SUB_WHEEL_PAID: u32 = 106;
/// The receiver's pull of a slot machine's lever answered (wire v123,
/// `EV_SLOTS` / `EV_SLOTS_REFUSED`). See `EventMsg::Slots`.
const SUB_SLOTS: u32 = 107;
/// One batch of the plant walk (wire v135, farming v2): a reset bit, a
/// count and up to [`PLANT_SYNC_BATCH`] records, at join and after a
/// resync or a piece-anchor re-arm.
const SUB_PLANT_SYNC: u32 = 108;
/// Words as text, for one receiver (wire v138, `server::scribe`): what a
/// player near them said out loud, or a line translated into their
/// language. See [`Caption`].
const SUB_CAPTION: u32 = 109;
/// An auto turret as its viewer sees it (wire v146, `sim_core::turret`):
/// owed to whoever has its box open, on the open and whenever it moves.
/// See [`TurretView`].
const SUB_TURRET: u32 = 110;
/// A wire laid, or every wire on a part taken up (wire v150,
/// `sim_core::world::EV_WIRE`). See `EventMsg::Wire`.
const SUB_WIRE: u32 = 111;
/// Agent `id` serves player `of`, a person on its team (wire v154,
/// `ActionMsg::Commander`); `of` 0 when it serves nobody now. The game
/// draws `(agent, crew of <of's name>)`. To every session as it moves, and
/// to a joiner for each agent there.
const SUB_CREW: u32 = 112;
/// A player healed another standing (wire v157, `sim_core::world::
/// EV_HEALED`): who healed whom, and with what — a syringe, or a bandage
/// as its wrap landed. To its two players only: the one healed and the
/// healer. See `EventMsg::Healed`.
const SUB_HEALED: u32 = 113;
/// A teammate's whole set of map marks (wire v157, `ActionMsg::Pins`): whose,
/// and the set (`pins::PinSet`), empty when they took them all down.
/// Team-only: relayed by the shard to the sender's team and nobody else,
/// never the spectator mirror. See `EventMsg::TeamPins`.
const SUB_TEAM_PINS: u32 = 114;
/// A teammate gave the receiver one of their sleeping bags (wire v157,
/// `sim_core::world::EV_BAG_GIVEN`): who. Own-fact to the receiver; the
/// bag itself arrives on their own-bag list (`SUB_BAGS`). See
/// `EventMsg::BagGiven`.
const SUB_BAG_GIVEN: u32 = 115;
/// One slot of the island's announced things (wire v159,
/// `sim_core::beacon`): a supply plane, called or not, and what it drops.
/// Broadcast as a slot changes, and to a joiner for each in use. See
/// `EventMsg::Beacon`.
const SUB_BEACON: u32 = 116;
const BEACON_INDEX_BITS: u32 = 2;
const _: () = assert!(sim_core::limits::MAX_BEACONS <= 1 << BEACON_INDEX_BITS);
/// Whose ground you stand on (own-fact, wire v159): a claim of a crew you
/// are on, and one you are not. Sent when it moves. See `EventMsg::Claim`.
const SUB_CLAIM: u32 = 117;
const SUB_MAX: u32 = SUB_CLAIM;
/// Widths of a wire's ports (`sim_core::power::ports`).
const WIRE_PORT_OUT_BITS: u32 = 2;
const WIRE_PORT_IN_BITS: u32 = 1;
const _: () = assert!(sim_core::power::MAX_OUTS <= 1 << WIRE_PORT_OUT_BITS);
const _: () = assert!(sim_core::power::MAX_INS <= 1 << WIRE_PORT_IN_BITS);
/// Widths of the casino's event fields.
const WHEEL_SEGMENT_BITS: u32 = 5;
const CASINO_CODE_BITS: u32 = 4;
const _: () = assert!(sim_core::casino::WHEEL_SEGMENTS <= 1 << WHEEL_SEGMENT_BITS);
const _: () = assert!(sim_core::casino::REFUSE_CA_MAX < 1 << CASINO_CODE_BITS);
/// Rows a standings board carries.
pub const STANDING_TOP: usize = 5;
/// The boards: island, works, hoard, fight, and last wipe's island.
pub const STANDING_BOARDS: u8 = 5;
/// The longest name on a board: the platform's (`NAME_MAX_BYTES`).
pub const STANDING_NAME_BYTES: usize = crate::NAME_MAX_BYTES;
/// The longest prize ticker (`ELO`, `JUNK`, `ORBS`).
pub const STANDING_TICKER_BYTES: usize = 8;
const _: () = assert!(STANDING_TOP < 8 && STANDING_NAME_BYTES < 32);
const _: () = assert!(STANDING_TICKER_BYTES < 16);

/// One standings board as the wire carries it (`SUB_STANDING`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandingBoard {
    /// `0..STANDING_BOARDS`.
    pub board: u8,
    /// The wipe it ranks (for the last-wipe board, that wipe's number).
    pub wipe: u16,
    /// How many have a score on it.
    pub ranked: u16,
    /// Where the receiver stands, 1-based; 0 for unranked.
    pub my_rank: u16,
    pub my_score: u32,
    /// Rows used, best first.
    pub n: u8,
    pub scores: [u32; STANDING_TOP],
    /// Printable ASCII, `names[i][..name_lens[i]]`.
    pub names: [[u8; STANDING_NAME_BYTES]; STANDING_TOP],
    pub name_lens: [u8; STANDING_TOP],
    /// The wallet behind row `i` (wire v132), `Address::GUEST` for a row
    /// that has none: what a click on a row opens a profile by. The shard's
    /// own `/standings.json` already names it.
    pub wallets: [crate::Address; STANDING_TOP],
    /// The purse's coin, capitals, `ticker[..ticker_len]`; empty for none.
    pub ticker: [u8; STANDING_TICKER_BYTES],
    pub ticker_len: u8,
    /// What place `i + 1` pays, for the first `n_prizes` places.
    pub n_prizes: u8,
    pub prizes: [u32; STANDING_TOP],
    /// What the receiver would take if the wipe ended now (on the last-wipe
    /// board: what they won).
    pub my_prize: u32,
    /// The receiver's minutes played this wipe, and the minimum a purse
    /// pays on.
    pub my_minutes: u16,
    pub min_minutes: u16,
}

impl StandingBoard {
    pub const EMPTY: Self = StandingBoard {
        board: 0,
        wipe: 0,
        ranked: 0,
        my_rank: 0,
        my_score: 0,
        n: 0,
        scores: [0; STANDING_TOP],
        names: [[0; STANDING_NAME_BYTES]; STANDING_TOP],
        name_lens: [0; STANDING_TOP],
        wallets: [crate::Address::GUEST; STANDING_TOP],
        ticker: [0; STANDING_TICKER_BYTES],
        ticker_len: 0,
        n_prizes: 0,
        prizes: [0; STANDING_TOP],
        my_prize: 0,
        my_minutes: 0,
        min_minutes: 0,
    };

    /// The purse's coin, or empty.
    pub fn ticker(&self) -> &str {
        let len = (self.ticker_len as usize).min(STANDING_TICKER_BYTES);
        core::str::from_utf8(&self.ticker[..len]).unwrap_or("")
    }

    /// Set the purse: its coin (capitals, cut to the wire's length) and what
    /// each place pays, best first.
    pub fn set_purse(&mut self, ticker: &str, places: &[u32]) {
        let mut len = 0;
        for b in ticker.bytes().filter(u8::is_ascii_uppercase) {
            if len == STANDING_TICKER_BYTES {
                break;
            }
            self.ticker[len] = b;
            len += 1;
        }
        self.ticker_len = len as u8;
        self.n_prizes = places.len().min(STANDING_TOP) as u8;
        for (p, a) in self.prizes.iter_mut().zip(places) {
            *p = *a;
        }
    }

    /// Row `i`'s name.
    pub fn name(&self, i: usize) -> &str {
        let len = self.name_lens.get(i).copied().unwrap_or(0) as usize;
        self.names
            .get(i)
            .and_then(|n| core::str::from_utf8(&n[..len.min(STANDING_NAME_BYTES)]).ok())
            .unwrap_or("?")
    }

    /// Row `i`'s wallet, `None` for a guest or a key that is no wallet.
    pub fn wallet(&self, i: usize) -> Option<crate::Address> {
        self.wallets
            .get(i)
            .copied()
            .filter(|a| i < self.n as usize && !a.is_guest())
    }

    /// [`Self::push`], and the wallet behind the row.
    pub fn push_wallet(&mut self, name: &str, score: u32, wallet: crate::Address) -> bool {
        let i = self.n as usize;
        if !self.push(name, score) {
            return false;
        }
        self.wallets[i] = wallet;
        true
    }

    /// Put row `n`: a name (cut to the wire's length, non-printables
    /// dropped) and its score. False when the board is full.
    pub fn push(&mut self, name: &str, score: u32) -> bool {
        let i = self.n as usize;
        if i >= STANDING_TOP {
            return false;
        }
        let mut len = 0;
        for b in name.bytes().filter(|b| (0x20..=0x7E).contains(b)) {
            if len == STANDING_NAME_BYTES {
                break;
            }
            self.names[i][len] = b;
            len += 1;
        }
        self.name_lens[i] = len as u8;
        self.scores[i] = score;
        self.n += 1;
        true
    }
}

/// The receiver's way out (`SUB_BANK`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BankView {
    /// The exchange's work index, `BANK_NO_WORK` for none on this shard.
    pub work: u8,
    /// Lit: coin may leave.
    pub open: bool,
    /// The island pays out at all (`extract_cap` > 0, wire v105). With `cap`
    /// 0 it tells a guest, who has no wallet to pay, from an island that
    /// pays nobody.
    pub pays: bool,
    /// Per cent burnt on the way out, 0..=100.
    pub fee_pct: u8,
    /// The item that leaves (JUNK).
    pub coin: u16,
    /// What this wallet may put through this wipe (0: nothing leaves).
    pub cap: u32,
    /// What it has put through, before the fee.
    pub taken: u32,
    /// What it was credited, after the fee.
    pub credited: u32,
}

/// `BankView::work` when the shard has no exchange.
pub const BANK_NO_WORK: u8 = 0xFF;

impl Default for StandingBoard {
    fn default() -> Self {
        Self::EMPTY
    }
}
/// The longest item description, bytes: one line in the craft pane, and an
/// event under `MAX_STREAM_MSG_BYTES` with its header.
pub const MAX_ITEM_DESC_BYTES: usize = 96;
/// Width of a description's length: 0..=127.
const DESC_LEN_BITS: u32 = 7;
const _: () = assert!(MAX_ITEM_DESC_BYTES < (1 << DESC_LEN_BITS));
/// A grow-sync batch's count: 1..=`GROW_SYNC_BATCH` in six bits.
const GROW_SYNC_COUNT_BITS: u32 = 6;
/// A node-stage batch's count: 1..=`NODE_STAGE_BATCH` in six bits.
const NODE_STAGE_COUNT_BITS: u32 = 6;
const _: () = assert!(NODE_STAGE_BATCH < (1 << NODE_STAGE_COUNT_BITS));
/// An ore node's stage: `0..sim_core::gather::ORE_STAGES`.
const NODE_STAGE_BITS: u32 = 2;
const _: () = assert!((sim_core::gather::ORE_STAGES as u32) <= (1 << NODE_STAGE_BITS));
/// Width of an exposure reading: per cent, 0..=100 in seven bits.
const EXPOSURE_PCT_BITS: u32 = 7;
/// Width of each per-mille weather field: 0..=1000 in ten bits.
const WX_PM_BITS: u32 = 10;
/// Width of the recovery chance on both wounded messages: per mille, so
/// 0..=1000 in ten bits. `sim_core::wound::recover_chance_pm` tops out at
/// 450 by construction; the field is sized to the unit rather than to
/// today's ceiling so a re-tuned bonus cannot outgrow the wire in silence.
const CHANCE_PM_BITS: u32 = 10;
const CHANCE_PM_MAX: u32 = 1000;
const _: () = assert!(CHANCE_PM_MAX < (1 << CHANCE_PM_BITS));
/// Width of `SUB_IMPACT`'s surface field, and how many values it may say.
///
/// **`SURF_KINDS` is derived from the sim's own last kind rather than
/// typed**, which is the point of it existing: a fourth `SURF_*` added in
/// `ranged.rs` makes the assert below fail to compile here, in the crate
/// that would otherwise have truncated it into a live code. A hand-kept
/// mirror of another crate's surface goes stale — `CLAUDE.md` says so
/// twice, once about a doc comment and once about a grep — so this one is
/// read rather than remembered.
const SURF_BITS: u32 = 2;
const SURF_KINDS: u32 = sim_core::ranged::SURF_BUILT as u32 + 1;
const _: () = assert!(
    SURF_KINDS <= (1 << SURF_BITS),
    "a surface kind past the field width would decode as a different one"
);
/// Width of `SUB_IMPACT`'s weapon-kind field (wire v77): arrow, bullet,
/// melee, blast — derived from the sim's own last kind, `SURF_KINDS`' way.
const IMPACT_KIND_BITS: u32 = 2;
const IMPACT_KINDS: u32 = sim_core::ranged::IMPACT_BLAST as u32 + 1;
const _: () = assert!(
    IMPACT_KINDS <= (1 << IMPACT_KIND_BITS),
    "an impact kind past the field width would decode as a different one"
);
/// And the field must hold it. A subtype declared past `SUB_BITS` would
/// truncate on the way out and decode as a *different, live* code — the
/// worst shape of wire drift there is, since both ends would agree on
/// bytes that mean two different things. Compile-time, so it is checked in
/// every build rather than only where a test happens to look.
const _: () = assert!(
    SUB_MAX < (1 << SUB_BITS),
    "an event subtype past the field width would truncate into a live code"
);
/// Container-kind and slot widths on the event lane, deliberately the
/// same two the action lane spends (`lib.rs`: `CONT_KIND_BITS`,
/// `ACTION_SLOT_BITS`). An acknowledgement that could not express an
/// address the client is allowed to *ask* for would be a reconcile hole,
/// so the two lanes carry the address identically or neither is sound.
///
/// **Three since wire v51** (armor v1). The pair was exactly full at v37
/// and `CONT_WEAR` is the kind that had to widen it. Both lanes moved in
/// the one commit for the reason this paragraph already gives: widening
/// only the action lane would let a client ask for an address the
/// acknowledgement could not name back.
const CONT_KIND_BITS: u32 = 3;
const MOVE_SLOT_BITS: u32 = 5;
/// Move-refusal reason width — `inventory::REFUSE_M_*` runs `1..=7` and
/// zero is reserved as "no reason", refused at both ends the way
/// `SUB_CONSUME_REFUSED` already refuses its own zero.
const REFUSE_M_BITS: u32 = 4;
/// Death-cause width (`sim_core::world::DEATH_BY_*`). Widened 2 → 3 at
/// wire v36: the two-bit field had been saturated since v24 (hand, clock,
/// salt, arrow), so the next cause — the mob's bite — was a widening
/// rather than a spare code, exactly as the const block below promised.
/// Three bits hold eight; the unspent values are forgeable and both the
/// encoder and the decoder refuse them — the hotbar selector's posture. A
/// cause is a *closed* set the sim owns: a ninth way to die is the next
/// wire change, which is the point of wall 6.
const DEATH_CAUSE_BITS: u32 = 4;
/// **Derived, never restated.** This was the literal `2`, and a literal
/// here is a copy of a fact that lives in another crate — which is exactly
/// how the 2026-08-05 FAIL shipped: the sim grew `DEATH_BY_ARROW = 3`, the
/// literal stayed 2, and every arrow kill hit the `Err(Range)` arm below.
/// Nothing caught it, because nothing *could*: the golden pins layout and
/// no layout moved. Taking the bound from the sim's own ledger makes the
/// two ends impossible to disagree — a new cause changes this constant on
/// the next build rather than on the next reader's memory.
const DEATH_CAUSE_MAX: u8 = sim_core::world::DEATH_BY_MAX;
/// And the field must hold it — `SUB_MAX`'s compile-time posture, applied
/// to the domain. A cause past `DEATH_CAUSE_BITS` would truncate on the
/// way out and decode as a *different, live* cause: both ends agreeing on
/// bytes that mean two different deaths. Compile-time, so widening the
/// sim's ledger past the field cannot reach a test run — it stops `cargo
/// build`, and the message says which bump was forgotten.
const _: () = assert!(
    (DEATH_CAUSE_MAX as u32) < (1 << DEATH_CAUSE_BITS),
    "sim_core::world::DEATH_BY_MAX no longer fits DEATH_CAUSE_BITS — a new \
     death cause needs the field widened, PROTO_VER bumped and the goldens \
     regenerated in this same commit (CLAUDE.md wall 6)"
);

/// Consume-refusal reason width (`survival::REFUSE_C_*`: three codes
/// today, and zero is reserved as "no reason", which the codec refuses).
const REFUSE_C_BITS: u32 = 4;
/// **Derived, never restated** — `DEATH_CAUSE_MAX`'s posture, for the same
/// reason: a literal here is a copy of a fact that lives in `survival.rs`,
/// and both the encoder and the decoder bound the reason against this, so
/// a copy that drifted would refuse a refusal the sim actually issued.
const REFUSE_C_MAX: u32 = sim_core::survival::REFUSE_C_MAX;
const _: () = assert!(
    REFUSE_C_MAX < (1 << REFUSE_C_BITS),
    "survival::REFUSE_C_MAX no longer fits REFUSE_C_BITS — a new consume \
     refusal needs the field widened, PROTO_VER bumped and the goldens \
     regenerated in this same commit (CLAUDE.md wall 6)"
);
/// Gather-refusal reason width (`gather::REFUSE_G_*`: two codes today,
/// zero reserved as "no reason", refused at both ends — `REFUSE_C_BITS`'s
/// posture exactly).
const REFUSE_G_BITS: u32 = 4;
/// Reload-refusal reason width (`ranged::REFUSE_RL_*`: six codes today,
/// zero reserved as "no reason", refused at both ends — `REFUSE_C_BITS`'s
/// posture exactly).
const REFUSE_RL_BITS: u32 = 3;
const _: () = assert!(
    sim_core::ranged::REFUSE_RL_MAX < (1 << REFUSE_RL_BITS),
    "ranged::REFUSE_RL_MAX no longer fits REFUSE_RL_BITS — a new reload \
     refusal needs the field widened, PROTO_VER bumped and the goldens \
     regenerated in this same commit (CLAUDE.md wall 6)"
);
/// Build-refusal reason width (`build::REFUSE_B_*`: ten codes today, and
/// zero is a live one — `REFUSE_B_PIECE`).
///
/// It was the literal `8` at both ends until v20, which meant the one
/// refusal enumeration with the most members was the one enumeration the
/// domain gate could not see: `every_enumeration_width_is_classified`
/// scrapes `*_BITS` names, and a bare literal has no name to scrape. Same
/// bytes, same width — what changes is that adding an eleventh reason now
/// has a gate to answer to.
const REFUSE_B_BITS: u32 = 8;
/// Craft-refusal reason width (`craft::REFUSE_CR_*`, zero live). A full byte
/// since v0; both ends refuse anything past `REFUSE_CR_MAX` (NOW.md §5b).
const REFUSE_CR_BITS: u32 = 8;
const _: () = assert!(sim_core::craft::REFUSE_CR_MAX < (1 << REFUSE_CR_BITS));
/// Deploy-refusal reason width (`deploy::REFUSE_D_*`, zero live): the craft
/// row's posture.
const REFUSE_D_BITS: u32 = 8;
const _: () = assert!(sim_core::deploy::REFUSE_D_MAX < (1 << REFUSE_D_BITS));
const INV_COUNT_BITS: u32 = 5;
const INV_SLOT_BITS: u32 = 5;
const SYNC_COUNT_BITS: u32 = 7;
/// A catalog total or first index: 0..=`MAX_ITEM_DEFS` (160) in eight bits
/// (seven until v135, when the catalog outgrew 127 rows).
const CATALOG_TOTAL_BITS: u32 = 8;
const _: () = assert!(MAX_ITEM_DEFS < (1 << CATALOG_TOTAL_BITS));
const CATALOG_COUNT_BITS: u32 = 4;
const NAME_LEN_BITS: u32 = 5;
/// A skin-catalog index or total: 0..=`MAX_SKINS` (256) in nine bits.
const SKIN_TOTAL_BITS: u32 = 9;
const SKIN_COUNT_BITS: u32 = 4;
const _: () = assert!(sim_core::limits::MAX_SKINS < (1 << SKIN_TOTAL_BITS));
const _: () = assert!(SKIN_BATCH < (1 << SKIN_COUNT_BITS));
/// A skin row's coin: [`COIN_NONE`] (not on sale yet), ELO or ORBS.
const COIN_BITS: u32 = 2;
/// A catalog row's `armor_pct` (v52). Seven bits carries 0..=127 over a
/// `combat::ARMOR_MAX_PCT` of 90, and both ends range-check against that
/// constant rather than against the width — a widened cap must move the
/// refusal, not silently start truncating.
const ARMOR_PCT_BITS: u32 = 7;
/// A catalog row's `wear_slot` (v52): `WEAR_NONE` through `WEAR_FACE`.
/// Three bits over `WEAR_SLOTS + 1` live values (clothing v1: seven slots).
const WEAR_SLOT_BITS: u32 = 3;
/// A catalog row's warmth (clothing v1): `armor.toml`'s `cold_pct`, ±100,
/// eight bits two's complement.
const WARMTH_BITS: u32 = 8;
/// A catalog row's ward against the Verdigris: `fel_pct`, 0..=100.
const WARD_BITS: u32 = 7;
// `WEAR_SLOTS` live slots plus `WEAR_NONE`, so the ledger's largest value
// is `WEAR_SLOTS` itself and that is what has to be representable.
const _: () = assert!(WEAR_SLOTS < (1usize << WEAR_SLOT_BITS));
const _: () = assert!(ARMOR_MAX_PCT < (1u32 << ARMOR_PCT_BITS));
/// An `EV_HURT` bearing sector (v57). Four bits over
/// `combat::HURT_SECTORS` of them, and the assert below is what makes
/// widening the disclosure a wire decision instead of a silent truncation
/// to the low nibble — a sector 16 that arrived as sector 0 would point a
/// hurt player due north for every attacker in the world.
const HURT_SECTOR_BITS: u32 = 4;
const _: () = assert!((HURT_SECTORS as u32) <= (1u32 << HURT_SECTOR_BITS));
const CRAFT_Q_COUNT_BITS: u32 = 3;
/// A `research::REFUSE_R_*` reason: seven values since v38 (the tree
/// verb's parent and bench), and the decoder range-checks rather than
/// trusting the width — the `BAG_GONE_BITS` posture.
const RESEARCH_REFUSE_BITS: u32 = 3;
/// 7 → 8 at v123: `MAX_RECIPES` went 64 → 128, and a total of 128 needs the
/// eighth bit.
const RECIPE_TOTAL_BITS: u32 = 8;
const RECIPE_COUNT_BITS: u32 = 3;
/// The research drip's header widths — the recipe drip's, because
/// `MAX_RESEARCH_ROWS == MAX_RECIPES` (`limits.rs` ties them).
const RESEARCH_TOTAL_BITS: u32 = 8;
const _: () = assert!(MAX_RECIPES < 1 << RECIPE_TOTAL_BITS);
const _: () = assert!(MAX_RESEARCH_ROWS < 1 << RESEARCH_TOTAL_BITS);
const RESEARCH_COUNT_BITS: u32 = 3;
/// Craft time crosses as raw ticks (the value the sim runs), not seconds
/// — no cadence coupling; 24 bits cover the bake's ceiling (65535 s ×
/// TICK_HZ ≈ 2 M ticks) with headroom.
const RECIPE_TICKS_BITS: u32 = 24;
/// Widened 2 → 3 at v38: the bench ladder made five stations
/// (`none | workbench1..3 | furnace`) and two bits held four. This is
/// the width that turned `PROTO_VER`, and it moves every recipe row in
/// `SUB_RECIPES` — the goldens moved with it in the same commit.
const STATION_BITS: u32 = 3;
const N_INPUTS_BITS: u32 = 3;
const PIECE_SYNC_COUNT_BITS: u32 = 6;
const PIECE_DEFS_TOTAL_BITS: u32 = 7;
const PIECE_DEFS_COUNT_BITS: u32 = 3;
/// The table's repair percent on `SUB_PIECE_DEFS` (wire v102), and the item
/// repair percent on `SUB_RECIPES` (v157). Content validates
/// `repair_cost_pct` and `item_repair_cost_pct` to 1..=100 and an unbaked
/// table is 0, which crosses as itself; seven bits hold 100, so 101..=127
/// are forgeable and both ends refuse them.
const REPAIR_PCT_BITS: u32 = 7;
const REPAIR_PCT_MAX: u16 = 100;
const _: () = assert!(REPAIR_PCT_MAX < (1 << REPAIR_PCT_BITS));
/// Widened 3 → 4 in wire v40 (triangles v0): catalogue v1 had saturated
/// the 3-bit field — its own domain pin said the triangles could not
/// land without this line. Circulation widens it again to five bits in v72;
/// both ends range-check against `SHAPE_TRI_FLOOR_FRAME`.
const SHAPE_BITS: u32 = 5;
const MATERIAL_BITS: u32 = 2;
const N_COSTS_BITS: u32 = 2;
/// A deployable's repair-cost row count. Wider than `N_COSTS_BITS` because
/// a deployable is priced from its *recipe*, so the ceiling is
/// `MAX_DEPLOY_COSTS` (= `MAX_RECIPE_INPUTS`, 4) rather than a piece's 2 —
/// and unlike a piece, zero is a live value here: a deployable content
/// quotes no recipe for bakes unpriced and `build::repair` refuses it.
const DEPLOY_COSTS_BITS: u32 = 3;
const DEPLOY_SYNC_COUNT_BITS: u32 = 5;
/// A structure's exact hp on the piece and deploy records (wire v102): the
/// stores' own `u16` at its full width, so every hp the sim can hold
/// crosses as itself and there is no value past it to refuse.
const STRUCT_HP_BITS: u32 = u16::BITS;
/// A piece's id (freeform W2): every id an address can spell
/// (`sim_core::build::MAX_PIECE_ID`), so the width is the range check.
pub(crate) const PIECE_ID_BITS: u32 = 26;
/// A building row, `MAX_BUILDINGS` exactly.
pub(crate) const BUILDING_BITS: u32 = 12;
/// A frame's origin, signed centimetres biased by half the width: ±5.2 km,
/// the island and its sea.
pub(crate) const ORIGIN_CM_BITS: u32 = 20;
/// A frame's floor band, signed and biased: ±1 km at half a metre.
pub(crate) const FRAME_BAND_BITS: u32 = 12;
/// A footprint's kind (`sim_core::sock::FOOT_*`).
pub(crate) const FOOT_BITS: u32 = 3;
/// One lattice coefficient, signed and biased: every one that
/// `LPt::fits` (`lattice::LATTICE_MAX_COEF`).
pub(crate) const COEF_BITS: u32 = 16;
/// A footprint's direction, under twelve.
pub(crate) const SOCK_DIR_BITS: u32 = 4;
const _: () = assert!(1 << PIECE_ID_BITS == sim_core::build::MAX_PIECE_ID);
const _: () = assert!(1 << BUILDING_BITS == sim_core::limits::MAX_BUILDINGS);
const _: () = assert!(sim_core::lattice::LATTICE_MAX_COEF < 1 << (COEF_BITS - 1));
/// The widths `write_piece_rec` puts down at most: id, building, frame,
/// the grid bit, the footprint (the longer of a grid address and a
/// lattice one), level, row, facing, band, plate, and the exact hp.
const PIECE_REC_BITS: usize = (PIECE_ID_BITS
    + BUILDING_BITS
    + 2 * ORIGIN_CM_BITS
    + FRAME_BAND_BITS
    + 16
    + 1
    + FOOT_BITS
    + 4 * COEF_BITS
    + SOCK_DIR_BITS
    + BUILD_LEVEL_BITS
    + PIECE_ROW_BITS
    + 1
    + DMG_BAND_BITS
    + PLATE_BITS
    + STRUCT_HP_BITS) as usize;
const _: () =
    assert!(FOOT_BITS + 4 * COEF_BITS + SOCK_DIR_BITS >= 2 * BUILD_CELL_BITS + BUILD_LOC_BITS);
/// `write_deploy_rec`'s: address, row, the four state bits (v120's key
/// bit the fourth), band, the pose's three bytes, the exact hp (v102) and,
/// at most, the skin (v143: a bit, then the id when there is one).
const DEPLOY_REC_BITS: usize = (2 * BUILD_CELL_BITS
    + BUILD_LEVEL_BITS
    + BUILD_LOC_BITS
    + DEPLOY_ROW_BITS
    + 4
    + DMG_BAND_BITS
    + 3 * 8
    + STRUCT_HP_BITS
    + 1
    + 16) as usize;
// A full batch of either store's records still fits one message (v102's hp
// took 16 bits a record): a field added after it must shrink the batch first.
const _: () = assert!(
    (KIND_BITS + SUB_BITS + 1 + PIECE_SYNC_COUNT_BITS) as usize + PIECE_SYNC_BATCH * PIECE_REC_BITS
        <= MAX_EVENT_MSG_BYTES * 8
);
const _: () = assert!(
    (KIND_BITS + SUB_BITS + 1 + DEPLOY_SYNC_COUNT_BITS) as usize
        + DEPLOY_SYNC_BATCH * DEPLOY_REC_BITS
        <= MAX_EVENT_MSG_BYTES * 8
);
const DEPLOY_DEFS_TOTAL_BITS: u32 = 7;
const _: () = assert!(MAX_DEPLOY_DEFS < 1 << DEPLOY_DEFS_TOTAL_BITS);
const DEPLOY_DEFS_COUNT_BITS: u32 = 4;
/// Widened 3 → 4 in wire v31: `ARCH_RECYCLER` = 8 is the ninth archetype
/// (recycler v0) and three bits held exactly eight. Seven of the sixteen
/// values are now forgeable, so the decoder range-checks the field — the
/// same shape `PLACEMENT_BITS` took one version earlier, and for the same
/// reason: a width with slack is a width that has to be policed.
/// Widened 4 → 5 in wire v97 for `ARCH_BARRICADE` = 16, and 5 → 6 in v159
/// for `ARCH_DOUBLE_DOOR` = 32.
const ARCH_BITS: u32 = 6;
/// Widened 2 → 3 in wire v28: `PLACE_DOOR` is the fifth placement class
/// (lock v1) and two bits held exactly four. Three of the eight values
/// are now forgeable, so the decoder range-checks the field, which two
/// bits never had to.
const PLACEMENT_BITS: u32 = 3;
/// A deployable's `MATTER_*` (wire v102). Saturated, like `PLACE_*` was at
/// two bits: all four values are live, so none is forgeable and the decoder
/// needs no domain check. A fifth matter widens it.
const MATTER_BITS: u32 = 2;
const STOCK_COUNT_BITS: u32 = 3;
const BAG_SYNC_COUNT_BITS: u32 = 5;
/// Width of the loose-stack batch count. Five bits for `GITEM_SYNC_BATCH`'s
/// 16, same as the bag's and with the same spare — the batch is what the
/// drip sends per tick, not what the store holds.
const GITEM_SYNC_COUNT_BITS: u32 = 5;
const _: () = assert!(GITEM_SYNC_BATCH < (1usize << GITEM_SYNC_COUNT_BITS));
/// The widest loose-stack record `write_gitem` can put down: id, the three
/// position quanta, item and count, then the stuck direction, the
/// condition, the skin and the throw, each behind its own bit — and the
/// direction and the throw never both (`write_gitem` refuses it), so only
/// the wider of the two is counted.
const GITEM_REC_MAX_BITS: usize = 32
    + 2 * POS_XZ_BITS as usize
    + POS_Y_BITS as usize
    + 16
    + 16
    + 2
    + if 24 > TOSS_BITS as usize {
        24
    } else {
        TOSS_BITS as usize
    }
    + (1 + 16)
    + (1 + 16);
// A full batch of the widest records still fits one message (v102's skin
// shrank it 16 → 14, leaving fifteen bytes): a field added to the record
// must shrink the batch first.
const _: () = assert!(
    (KIND_BITS + SUB_BITS + 1 + GITEM_SYNC_COUNT_BITS) as usize
        + GITEM_SYNC_BATCH * GITEM_REC_MAX_BITS
        <= MAX_EVENT_MSG_BYTES * 8
);
/// A plant record's fields (wire v135, farming v2): the look, the stage, the
/// spot (0..6 in a bed, `farm::SPOT_GROUND` on the ground), the genome
/// (base 5, six slots), the health band (0..=10) and the plant-sync batch
/// count. Each is tied to its sim-core bound by an assert here.
const PLANT_LOOK_BITS: u32 = 3;
const PLANT_STAGE_BITS: u32 = 3;
const PLANT_SPOT_BITS: u32 = 4;
const PLANT_GENES_BITS: u32 = 14;
const PLANT_BAND_BITS: u32 = 4;
const PLANT_GONE_BITS: u32 = 3;
const PLANT_SYNC_COUNT_BITS: u32 = 5;
const _: () = assert!((sim_core::farm::LOOK_COUNT as u32) <= 1 << PLANT_LOOK_BITS);
const _: () = assert!((sim_core::farm::STAGE_DYING as u32) < 1 << PLANT_STAGE_BITS);
const _: () = assert!((sim_core::farm::SPOT_GROUND as u32) < 1 << PLANT_SPOT_BITS);
const _: () = assert!(sim_core::farm::GENOME_VALUES <= 1 << PLANT_GENES_BITS);
const _: () = assert!(10 < 1 << PLANT_BAND_BITS);
const _: () = assert!((sim_core::farm::GONE_UPROOTED as u32) < 1 << PLANT_GONE_BITS);
const _: () = assert!(PLANT_SYNC_BATCH < (1usize << PLANT_SYNC_COUNT_BITS));
/// One [`WirePlant`]: id, look, stage, spot, genes, band, the dry bit and
/// the soil point's three quanta — 111 bits.
pub const PLANT_REC_BITS: usize = (32
    + PLANT_LOOK_BITS
    + PLANT_STAGE_BITS
    + PLANT_SPOT_BITS
    + PLANT_GENES_BITS
    + PLANT_BAND_BITS
    + 1
    + 2 * POS_XZ_BITS
    + POS_Y_BITS) as usize;
const _: () = assert!(PLANT_REC_BITS == 111);
// A full batch still fits one message: a field added to the record must
// shrink the batch first.
const _: () = assert!(
    (KIND_BITS + SUB_BITS + 1 + PLANT_SYNC_COUNT_BITS) as usize + PLANT_SYNC_BATCH * PLANT_REC_BITS
        <= MAX_EVENT_MSG_BYTES * 8
);
/// Width of the lodged-arrow batch count — `GITEM_SYNC_COUNT_BITS`' shape.
const LODGED_SYNC_COUNT_BITS: u32 = 5;
const _: () = assert!(LODGED_SYNC_BATCH < (1usize << LODGED_SYNC_COUNT_BITS));
/// Own-bag count (`SUB_BAGS`). `BAG_CAP` is 8 and a *count* of 8 needs
/// four bits, so 9..15 are forgeable and the decoder refuses them —
/// `CONT_COUNT_BITS`' posture, written down because "8 fits in three
/// bits" is the off-by-one that would truncate a full rack of bags to
/// none and make the death screen quietly stop offering them.
const BAGS_COUNT_BITS: u32 = 4;
const _: () = assert!(
    BAG_CAP < (1 << BAGS_COUNT_BITS),
    "an own-bag count past the field width would truncate a full rack to zero"
);
/// Container-sync slot count. `CONT_SYNC_BATCH` is `INV_SLOTS` = 30, so
/// six bits hold it and the count itself is bounded by the decoder rather
/// than by the width — 31..63 are forgeable and refuse, the way `SUB_INV`
/// refuses a count past `INV_SLOTS`.
const CONT_COUNT_BITS: u32 = 6;
/// Why a bag left: `sim_core::backpack::BAG_GONE_*`, three values today,
/// so the fourth pattern the width holds is forgeable and both ends
/// refuse it against the derived bound below.
const BAG_GONE_BITS: u32 = 2;
/// **Derived, never restated** — `REFUSE_C_MAX`'s posture exactly.
const BAG_GONE_MAX: u32 = sim_core::backpack::BAG_GONE_MAX;
const _: () = assert!(
    BAG_GONE_MAX < (1 << BAG_GONE_BITS),
    "backpack::BAG_GONE_MAX no longer fits BAG_GONE_BITS — a new bag-gone \
     reason needs the field widened, PROTO_VER bumped and the goldens \
     regenerated in this same commit (CLAUDE.md wall 6)"
);

/// One changed inventory slot on the wire.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InvSlot {
    pub slot: u8,
    pub stack: ItemStack,
}

/// One catalog row's non-name columns.
///
/// **A struct rather than three more positional parameters to
/// [`ItemCatalog::set`].** `set(i, n, 0, 10, 1)` and `set(i, n, 0, 1, 10)`
/// both compile and mean different things — the right value in the wrong
/// position, which is the defect class `sim-core/tests/event_roles.rs`
/// exists against on the event lane and which a byte-golden is blind to by
/// construction (CLAUDE.md: *a byte-golden is blind to what a field
/// means*). Named fields make the swap a compile error instead.
///
/// `armor_pct` and `wear_slot` are one fact split across two columns and
/// the split is checked rather than assumed: a row with no slot
/// (`combat::WEAR_NONE`) carrying a reduction is a state the sim cannot
/// mean — `combat::worn_pct` only pays a piece in the slot its baked row
/// names — so both the encoder and the decoder refuse the pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemRow {
    /// Condition ceiling in u16 hundredths; 0 ⇒ carries no condition.
    pub cond_max: u16,
    /// Damage reduction this piece pays **in its own slot**, whole
    /// percent, ≤ `combat::ARMOR_MAX_PCT`.
    pub armor_pct: u8,
    /// `combat::WEAR_NONE` (not armor), or `WEAR_HEAD` through `WEAR_FACE`
    /// — one-based, so a zeroed row is inert rather than a headpiece.
    pub wear_slot: u8,
    /// The share of the cold this piece keeps out, whole percent; negative
    /// draws it in (`armor.toml` `cold_pct`, clothing v1). What the wear
    /// panel's WARMTH line sums.
    pub warmth_pct: i8,
    /// The share of the Verdigris it wards off, whole percent (`fel_pct`).
    pub ward_pct: u8,
    /// The stack ceiling — `GatherContent::stack_max_of`, the number
    /// `inventory::plan_move` measures every merge against. 0 ⇒ the item
    /// has no ladder (`REFUSE_M_UNSTACKABLE`), which is also what a row
    /// past the drip watermark reads as, so a client must treat 0 as *I
    /// do not know this yet* rather than as a fact.
    ///
    /// **v64, and for this table's recurring reason:** the client links
    /// no content crate, so a number it must reason about rides here or
    /// does not exist. What could not be done without it is a quick-move
    /// — the panel picking the destination slot itself — because
    /// `plan_move` refuses a partial merge (`count > room` is
    /// `REFUSE_M_NO_ROOM`, never a clamp), so choosing a slot means
    /// measuring `cap - dst.count` first. Without the column the panel
    /// could only ever aim at an empty slot, which is a right-click that
    /// scatters five stacks of wood across five slots beside the pile it
    /// should have joined.
    pub stack_max: u16,
    /// What eating one unit pays (v81): `survival::ConsumableDef`'s food,
    /// water and hp, all 0 for anything the eat verb refuses. The client
    /// needs the fact to make a left click with food in hand EAT rather
    /// than swing (`ui::hold`), and the numbers to say what it will do.
    pub food: u16,
    pub water: u16,
    pub health: u16,
    /// The draw (v82, `combat::RangedDef::draw_ticks`): ticks the right
    /// mouse must be held before a shot will loose, 0 for anything that
    /// fires from the hip or does not fire. With [`ItemRow::nock_ticks`] it
    /// is what lets the client hold `BTN_AIM` for the right item and draw
    /// the bow reaching full draw on the tick the sim will let it loose.
    /// Ticks in a byte: the sim's own resolution, and 8.5 s is a ceiling
    /// no draw nears (the bake refuses one that would not fit).
    pub draw_ticks: u8,
    /// The cadence after a loose, in ticks — `RangedDef::rate_ticks` on a
    /// weapon that draws, 0 on everything else. A draw held through it is
    /// ready when it ends (`ranged::draw`).
    pub nock_ticks: u8,
    /// What the item is to each converter (v89,
    /// `oven::CookContent::packed_roles`): fuel, input, output, three bits
    /// per archetype in `oven::ROLE_ARCHES` order; read one with
    /// `oven::unpack_roles`. The camp fire's slots each take one section's
    /// items, and the client needs this to send wood to FUEL and meat to
    /// INPUT on a right-click.
    pub oven: u16,
    /// A weapon the safe zone holsters (v92, `combat::drawn_weapon`): the
    /// client lowers it in THE GATE and says why a click there does nothing.
    pub holster: bool,
    /// Medicine that stands a downed body up (v99,
    /// `survival::SurvivalContent::revives`): with it in hand, `E` on a
    /// downed body injects rather than starting the hand revive.
    pub revive: bool,
    /// Ticks it takes in the hands before it lands (v136,
    /// `survival::ConsumableDef::use_ticks`, Rust's `MedicalTool`): a
    /// bandage is held, a click wraps it on, and the client draws the wrap
    /// for this long. 0 is eaten at once, off the belt key.
    pub use_ticks: u8,
    /// A water vessel with water in it (v137, the water pass,
    /// `SurvivalContent::vessel_full`): the right mouse pours it out.
    pub pour: bool,
    /// What the item is for the craft rail (v102, `craft::CLASS_*`):
    /// CONSTRUCTION, TOOLS, AMMO and the rest. 0 is `CLASS_OTHER`, which is
    /// also what a row past the drip watermark reads as.
    pub class: u8,
    /// What one hit of it takes off a body (v131): the ranged row's
    /// `damage` for a gun or a bow (per pellet — a shotgun's card multiplies
    /// by [`GunRow::pellets`]), else the melee swing's, else a throwable's;
    /// 0 for anything that does not hit. The client draws it on the item
    /// card (Rust's DAMAGE) and decides nothing with it. Full width, the
    /// sim's own `u16`.
    pub damage: u16,
    /// A melee weapon that is thrown (v157, `combat::HurlDef`, the spear):
    /// the ticks the right mouse must be held before a click throws it, 0
    /// for anything that is not thrown. The client holds `BTN_AIM` for it
    /// as for a bow (`render::input`) and takes no swing while it is held.
    pub hurl_ticks: u8,
    /// What refills it (v159, `craft::ChargeDef`): the item index + 1, 0 for
    /// anything that takes no charge. Its condition is its charge then, and
    /// the item card's Repair spends one of these.
    pub charged_by: u8,
    /// A grenade (v159, `combat::CombatContent::held_lob`): it is the left
    /// button that is held those ticks, and it goes when they are up. A
    /// loose stack of one with a `cond` is live ([`Self::live`]).
    pub lob: bool,
    /// How a gun handles (v126, `combat::Gun`), for the client to kick its
    /// own view on the shot it fires and to draw it the instant the trigger
    /// breaks rather than a round trip later. `None` on all but firearms.
    pub gun: Option<GunRow>,
    /// What an attachment is (v144, `combat::ModDef` and the client's half
    /// of the content row). `None` on all but attachments.
    pub attach: Option<ModRow>,
}

/// A weapon attachment, as the client needs it: its bit of a gun's mask and
/// the slot it takes, the cone shares (the crosshair), the kick's share,
/// how far the sights narrow the view, and the three things it shows — a
/// silencer's quiet, a laser's dot, a flashlight's beam.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModRow {
    pub bit: u8,
    pub group: u8,
    pub aim_pct: u16,
    pub hip_pct: u16,
    pub recoil_pct: u16,
    pub zoom_pct: u8,
    pub quiet: bool,
    pub laser: bool,
    pub light: bool,
}

/// The widths of [`ModRow`] on the wire.
const MOD_BIT_W: u32 = 3;
const MOD_GROUP_W: u32 = 2;
const MOD_PCT_W: u32 = 9;
const MOD_ZOOM_W: u32 = 7;
const MOD_ROW_BITS: usize = (MOD_BIT_W + MOD_GROUP_W + 3 * MOD_PCT_W + MOD_ZOOM_W + 3) as usize;
const _: () = assert!(sim_core::limits::MAX_MODS <= 1 << MOD_BIT_W);

impl ModRow {
    /// Fits its widths: what `content::validate` holds an attachment to.
    fn coherent(&self) -> bool {
        (self.bit as usize) < sim_core::limits::MAX_MODS
            && self.group <= sim_core::combat::MOD_MAGAZINE
            && [self.aim_pct, self.hip_pct, self.recoil_pct]
                .iter()
                .all(|&p| p < 1 << MOD_PCT_W)
            && self.zoom_pct < 1 << MOD_ZOOM_W
    }
}

/// A firearm's handling, as the client needs it (`sim_core::combat::Gun`):
/// its cadence in ticks, the trigger, the pellets, the cone (hundredths of
/// a degree of apex, through the sights and added from the hip) and the
/// per-shot view kick from the hip (pitch up, yaw right; hundredths of a
/// degree) with the share of it the sights keep.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GunRow {
    pub rate_ticks: u8,
    /// Ticks a reload holds the gun (`RangedDef::reload_ticks`).
    pub reload_ticks: u16,
    pub semi: bool,
    pub pellets: u8,
    pub aim: u16,
    pub hip: u16,
    pub recoil_pitch: [u16; 2],
    pub recoil_yaw: [i16; 2],
    pub ads_recoil_pct: u8,
    /// The exact cadence, 256ths of a tick (v144, `RangedDef::rate_sub`);
    /// 0 keeps `rate_ticks`.
    pub rate_sub: u16,
    /// The cone added on the move, and the bloom: added per shot, its cap,
    /// how long it holds and how long it bleeds (v144, `combat::Gun`) —
    /// what the crosshair spreads by.
    pub moving: u16,
    pub per_shot: u16,
    pub max: u16,
    pub recover_ticks: u16,
    pub delay_ticks: u16,
    /// A shotgun's pellets' own spread about the shot's line (v144).
    pub pellet: u16,
    /// The first round's muzzle speed out of this barrel, mm/tick, and its
    /// drop, mm/tick² (v144): what your own tracer flies at. 0 is instant.
    pub speed_mmpt: u16,
    pub drop_mmpt2: u8,
    /// The attachments it takes (v144, `combat::Gun::mods`): one bit per
    /// attachment row, so the item card offers only what fits.
    pub mods: u8,
}

/// The widths of [`GunRow`] on the wire: a gun row is these and a presence
/// bit; a row with no gun is the presence bit alone.
const GUN_PELLET_BITS: u32 = 5;
const GUN_CONE_BITS: u32 = 13;
const GUN_RECOIL_BITS: u32 = 12;
const GUN_RELOAD_BITS: u32 = 11;
/// A bloom's hold and bleed, ticks: 1 023 is 34 s, past `validate`'s minute
/// rounded to ticks only by a content typo.
const GUN_BLOOM_TICK_BITS: u32 = 10;
const GUN_DROP_BITS: u32 = sim_core::world::SHOT_DROP_BITS;
const GUN_ROW_BITS: usize = (8
    + GUN_RELOAD_BITS
    + 1
    + GUN_PELLET_BITS
    + 2 * GUN_CONE_BITS
    + 4 * GUN_RECOIL_BITS
    + 7
    + 16
    + 4 * GUN_CONE_BITS
    + 2 * GUN_BLOOM_TICK_BITS
    + GUN_CONE_BITS
    + 16
    + GUN_DROP_BITS
    + 8) as usize;
const _: () = assert!(sim_core::limits::MAX_PELLETS < 1 << GUN_PELLET_BITS);

impl GunRow {
    /// Fits its widths: what `content::validate` holds a gun to (cones to
    /// 45°, kicks to 20°, pellets to `MAX_PELLETS`).
    fn coherent(&self) -> bool {
        (1..=sim_core::limits::MAX_PELLETS as u8).contains(&self.pellets)
            && self.aim < 1 << GUN_CONE_BITS
            && self.hip < 1 << GUN_CONE_BITS
            && self
                .recoil_pitch
                .iter()
                .all(|&p| p < 1 << (GUN_RECOIL_BITS - 1))
            && self
                .recoil_yaw
                .iter()
                .all(|&y| y.unsigned_abs() < 1 << (GUN_RECOIL_BITS - 1))
            && self.ads_recoil_pct <= 100
            && self.rate_ticks > 0
            && self.reload_ticks < 1 << GUN_RELOAD_BITS
            && [self.moving, self.per_shot, self.max, self.pellet]
                .iter()
                .all(|&c| c < 1 << GUN_CONE_BITS)
            && self.recover_ticks < 1 << GUN_BLOOM_TICK_BITS
            && self.delay_ticks < 1 << GUN_BLOOM_TICK_BITS
            && u32::from(self.drop_mmpt2) < 1 << GUN_DROP_BITS
    }
}

/// Width of [`ItemRow::oven`].
const OVEN_ROLE_BITS: u32 = sim_core::oven::PACKED_ROLE_BITS;
const _: () = assert!(OVEN_ROLE_BITS <= 16);
/// Width of [`ItemRow::class`]: ten classes in four bits, so 10..15 are
/// forgeable and both ends refuse them against `CLASS_MAX`.
const ITEM_CLASS_BITS: u32 = 4;
const _: () = assert!(CLASS_MAX < (1 << ITEM_CLASS_BITS));
/// The widest catalog row: a full name, then every column in `ItemRow`'s
/// order.
const CATALOG_ROW_MAX_BITS: usize = (NAME_LEN_BITS as usize + 8 * MAX_ITEM_NAME_BYTES)
    + 16
    + (ARMOR_PCT_BITS + WEAR_SLOT_BITS) as usize
    + 16
    + 3 * 16
    + 2 * 8
    + OVEN_ROLE_BITS as usize
    + 3
    + ITEM_CLASS_BITS as usize
    + 16
    + 8
    + 1
    + 1
    + GUN_ROW_BITS
    + 1
    + MOD_ROW_BITS;
// A full batch of the widest rows fits one message. v102's class nibble is
// what took `CATALOG_BATCH` from 8 to 7: eight rows had filled the cap to
// the byte. A column added to the row must shrink the batch first.
const _: () = assert!(
    (KIND_BITS + SUB_BITS + 2 * CATALOG_TOTAL_BITS + CATALOG_COUNT_BITS) as usize
        + CATALOG_BATCH * CATALOG_ROW_MAX_BITS
        <= MAX_EVENT_MSG_BYTES * 8
);

impl ItemRow {
    pub const EMPTY: Self = Self {
        cond_max: 0,
        armor_pct: 0,
        wear_slot: 0,
        warmth_pct: 0,
        ward_pct: 0,
        stack_max: 0,
        food: 0,
        water: 0,
        health: 0,
        draw_ticks: 0,
        nock_ticks: 0,
        oven: 0,
        holster: false,
        revive: false,
        use_ticks: 0,
        pour: false,
        class: CLASS_OTHER,
        damage: 0,
        hurl_ticks: 0,
        charged_by: 0,
        lob: false,
        gun: None,
        attach: None,
    };

    /// Does a right mouse draw this item before it looses?
    pub fn draws(&self) -> bool {
        self.draw_ticks > 0
    }

    /// Is this thrown: a melee weapon the right mouse winds up, or a
    /// grenade the left does ([`Self::lob`])?
    pub fn hurls(&self) -> bool {
        self.hurl_ticks > 0
    }

    /// The item that refills this one, if one does.
    pub fn charge_cell(&self) -> Option<u16> {
        self.charged_by.checked_sub(1).map(u16::from)
    }

    /// Is a loose stack of this carrying `cond` a grenade with its fuse
    /// burning (`GroundItemRec::lit`)?
    pub fn live(&self, cond: u16) -> bool {
        self.lob && cond != 0
    }

    /// Does the eat verb accept this item? `ConsumableDef::is_food`'s rule
    /// on the same three numbers — less its `fel`, which the catalog does not
    /// carry; the content refuses a fel-only row, so the two agree on every
    /// row that ships.
    pub fn eats(&self) -> bool {
        self.food > 0 || self.water > 0 || self.health > 0
    }

    /// Is this pair one the sim could mean? A reduction with no slot pays
    /// nobody, so it is refused at both ends of the wire rather than
    /// silently dripped into a client that would add it to a total.
    ///
    /// **And durability V7 is checked here since v64**: a condition
    /// ceiling on a stack of more than one is a row `content`'s own
    /// validator refuses (`content/src/validate.rs`, V7, *first because
    /// everything else leans on it*), and it is the invariant
    /// `inventory::resolve` names as the reason a merge is never asked to
    /// reconcile two conditions. Now that the ceiling is on the wire, a
    /// forged row saying *this hatchet stacks to 30* would make a client
    /// aim a quick-move at a merge the sim will refuse — so both ends
    /// refuse the row instead. A `stack_max` of 0 stays legal: that is
    /// the inert row every undelivered index reads as.
    pub fn coherent(&self) -> bool {
        self.wear_slot as usize <= WEAR_SLOTS
            && self.armor_pct as u32 <= ARMOR_MAX_PCT
            && (self.wear_slot != WEAR_NONE
                || (self.armor_pct == 0 && self.warmth_pct == 0 && self.ward_pct == 0))
            && (-100..=100).contains(&self.warmth_pct)
            && self.ward_pct <= 100
            && (self.cond_max == 0 || self.stack_max <= 1)
            // A nock is the cadence of a weapon that draws; on anything
            // else it is a number nothing reads.
            && (self.nock_ticks == 0 || self.draw_ticks > 0)
            && (!self.lob || (self.hurl_ticks > 0 && self.cond_max == 0))
            && u32::from(self.oven) < 1 << OVEN_ROLE_BITS
            && self.class <= CLASS_MAX
            && self.charged_by as usize <= MAX_ITEM_DEFS
            && self.gun.is_none_or(|g| g.coherent())
            && self.attach.is_none_or(|m| m.coherent())
    }
}

/// The item-index → display-name table (the mapping `content::bake`
/// promises the wire ships). Server bakes it at boot; the client fills
/// its copy from catalog messages. Fixed storage, `MAX_ITEM_DEFS` rows.
///
/// v46 added `cond_max` — the item's condition ceiling in the same u16
/// hundredths `ItemStack::cond` rides the container lanes in — because the
/// client held condition with nothing to divide it by (NOW.md §0dur.1: the
/// catalog dripped names only, no def table carried a ceiling, and the
/// client links no content crate). 0 means the item carries no condition,
/// the same convention `content` and the sim use.
///
/// v52 added `armor_pct` and `wear_slot` for the same reason one version
/// later, and the reason is worth restating because it keeps recurring:
/// **the client links no content crate**, so a fact it must draw has to
/// ride this table or not exist. `combat::worn_pct` was read on every hit
/// and carried by no message, so a blunted hit and a soft one were
/// identical on screen and the wear panel could not say what a set was
/// worth (NOW.md §0eq.2). Two columns, nine bits a row.
///
/// v64 added `stack_max` for the third turn of the same argument, and the
/// field's own doc has the case. Sixteen bits a row, and the batch's
/// worst case is what the note on [`MAX_EVENT_MSG_BYTES`] tracks.
///
/// v81 added the eat columns (`food`, `water`, `health`), the fourth turn:
/// which items are food lives in `content/consumables.toml`, and the belt
/// could not eat from a left click without knowing.
///
/// v82 added the draw (`draw_ticks`, `nock_ticks`), the fifth: the right
/// mouse draws a bow, and the client has to know which items draw and when
/// the draw is full.
///
/// v89 added `oven`, the sixth: which section of a camp fire an item goes
/// in.
///
/// v102 added `class`: which bucket of the craft rail a recipe for the item
/// sits in, the reference's CONSTRUCTION … AMMO.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemCatalog {
    pub names: [[u8; MAX_ITEM_NAME_BYTES]; MAX_ITEM_DEFS],
    pub lens: [u8; MAX_ITEM_DEFS],
    pub rows: [ItemRow; MAX_ITEM_DEFS],
    pub count: u16,
}

impl ItemCatalog {
    pub const EMPTY: Self = Self {
        names: [[0; MAX_ITEM_NAME_BYTES]; MAX_ITEM_DEFS],
        lens: [0; MAX_ITEM_DEFS],
        rows: [ItemRow::EMPTY; MAX_ITEM_DEFS],
        count: 0,
    };

    /// Install one row. Refuses empty, oversize, out-of-table, or an
    /// incoherent [`ItemRow`] — the server's bake path turns this into a
    /// refused boot. The columns ride in a struct parameter rather than a
    /// second setter so the compiler refuses a row installed without them
    /// (the omission that kept `cond_max` off the wire for four versions).
    pub fn set(&mut self, idx: usize, name: &[u8], row: ItemRow) -> Result<(), WireError> {
        if idx >= MAX_ITEM_DEFS
            || name.is_empty()
            || name.len() > MAX_ITEM_NAME_BYTES
            || !row.coherent()
        {
            return Err(WireError::Range);
        }
        self.names[idx][..name.len()].copy_from_slice(name);
        self.names[idx][name.len()..].fill(0);
        self.lens[idx] = name.len() as u8;
        self.rows[idx] = row;
        Ok(())
    }

    pub fn name(&self, idx: usize) -> &[u8] {
        if idx < MAX_ITEM_DEFS {
            &self.names[idx][..self.lens[idx] as usize]
        } else {
            &[]
        }
    }

    /// One item index's columns; the inert row out of table, so every
    /// reader below inherits the 0-means-nothing convention.
    pub fn row(&self, idx: usize) -> ItemRow {
        if idx < MAX_ITEM_DEFS {
            self.rows[idx]
        } else {
            ItemRow::EMPTY
        }
    }

    /// The condition ceiling for one item index; 0 out of table, matching
    /// the 0-means-no-condition convention in table.
    pub fn cond_max(&self, idx: usize) -> u16 {
        self.row(idx).cond_max
    }

    /// The reduction this item pays in the slot it names; 0 for anything
    /// that is not armor.
    pub fn armor_pct(&self, idx: usize) -> u8 {
        self.row(idx).armor_pct
    }

    /// The slot this item is worn in — `combat::WEAR_NONE` for everything
    /// that is not armor.
    pub fn wear_slot(&self, idx: usize) -> u8 {
        self.row(idx).wear_slot
    }

    /// The cold this piece keeps out, whole percent (negative draws it in).
    pub fn warmth_pct(&self, idx: usize) -> i8 {
        self.row(idx).warmth_pct
    }

    /// The share of the Verdigris this piece wards off, whole percent.
    pub fn ward_pct(&self, idx: usize) -> u8 {
        self.row(idx).ward_pct
    }

    /// The stack ceiling for one item index; 0 out of table and 0 for a
    /// row that has not dripped in yet, matching the inert-row
    /// convention. A reader deciding where a stack may go must treat 0 as
    /// "unknown", never as "unstackable" — the two are indistinguishable
    /// here by construction, and only one of them is safe to act on.
    pub fn stack_max(&self, idx: usize) -> u16 {
        self.row(idx).stack_max
    }

    /// The craft rail's class for one item index (`craft::CLASS_*`);
    /// `CLASS_OTHER` out of table and for a row not yet dripped in.
    pub fn class(&self, idx: usize) -> u8 {
        self.row(idx).class
    }
}

impl Default for ItemCatalog {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// A skin row's coin: not on sale yet.
pub const COIN_NONE: u8 = 0;
/// Priced in ELO.
pub const COIN_ELO: u8 = 1;
/// Priced in ORBS.
pub const COIN_ORBS: u8 = 2;
/// Priced in JUNK, the play coin: skins are bought with JUNK (v124).
pub const COIN_JUNK: u8 = 3;

/// One skin as the client draws and sells it (skins v0): the id items
/// carry, the item row it fits, its tint, and its price if it has one.
/// Everything the store screen and the renderer need, because the client
/// links no content crate (the argument `ItemRow` makes three times over).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SkinRow {
    /// `ItemStack::skin`'s value for an item wearing this skin. Never 0.
    pub catalog: u16,
    /// The item row it fits.
    pub covers: u16,
    /// sRGB multiply over the item's own colours.
    pub tint: [u8; 3],
    /// [`COIN_NONE`], [`COIN_ELO`], [`COIN_ORBS`] or [`COIN_JUNK`].
    pub coin: u8,
    /// Bare amount in `coin`; 0 exactly when `coin` is [`COIN_NONE`].
    pub price: u32,
    /// A painted skin (v110): the first 8 bytes of its PNG's sha256, the
    /// name the platform serves it by and the check the client makes on
    /// what it downloads. All zero for a tint-only skin.
    pub texture: [u8; 8],
    /// An unlock, not a look (v128, `sim_core::skin::SkinDef::unlock`):
    /// owning the row is what lets a player craft `covers`. Never worn,
    /// so never painted.
    pub unlock: bool,
}

impl SkinRow {
    /// Whether this skin is a painted picture rather than a tint.
    pub fn painted(&self) -> bool {
        self.texture != [0; 8]
    }

    /// A row the wire can mean: a real catalog id on a real item, and a
    /// price that is either both halves or neither.
    pub fn coherent(&self) -> bool {
        self.catalog != 0
            && (self.covers as usize) < MAX_ITEM_DEFS
            && self.coin <= COIN_JUNK
            && ((self.coin == COIN_NONE) == (self.price == 0))
            && !(self.unlock && self.painted())
    }
}

/// Every item's description line, by item index (`SUB_ITEM_DESC`). Filled
/// by the server at boot and by the client as the lines arrive; an empty
/// line is an item with none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ItemDescs {
    pub text: [[u8; MAX_ITEM_DESC_BYTES]; MAX_ITEM_DEFS],
    pub lens: [u8; MAX_ITEM_DEFS],
}

impl ItemDescs {
    pub const EMPTY: Self = Self {
        text: [[0; MAX_ITEM_DESC_BYTES]; MAX_ITEM_DEFS],
        lens: [0; MAX_ITEM_DEFS],
    };

    /// Install item `idx`'s line. Refuses one past the table or too long;
    /// an empty line clears it.
    pub fn set(&mut self, idx: usize, text: &[u8]) -> Result<(), WireError> {
        if idx >= MAX_ITEM_DEFS || text.len() > MAX_ITEM_DESC_BYTES {
            return Err(WireError::Range);
        }
        self.text[idx][..text.len()].copy_from_slice(text);
        self.text[idx][text.len()..].fill(0);
        self.lens[idx] = text.len() as u8;
        Ok(())
    }

    /// Item `idx`'s line; empty out of table or when it has none.
    pub fn get(&self, idx: usize) -> &[u8] {
        if idx < MAX_ITEM_DEFS {
            &self.text[idx][..self.lens[idx] as usize]
        } else {
            &[]
        }
    }
}

/// The skin catalog, in content order: row `i` here is bit `i` of the
/// owned set (`sim_core::skin::SkinSet`). Fixed storage, `MAX_SKINS` rows,
/// filled by the server at boot and by the client from `SUB_SKINS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkinCatalog {
    pub names: [[u8; MAX_ITEM_NAME_BYTES]; sim_core::limits::MAX_SKINS],
    pub lens: [u8; sim_core::limits::MAX_SKINS],
    pub rows: [SkinRow; sim_core::limits::MAX_SKINS],
    pub count: u16,
}

impl SkinCatalog {
    pub const EMPTY: Self = Self {
        names: [[0; MAX_ITEM_NAME_BYTES]; sim_core::limits::MAX_SKINS],
        lens: [0; sim_core::limits::MAX_SKINS],
        rows: [SkinRow {
            catalog: 0,
            covers: 0,
            tint: [0; 3],
            coin: 0,
            price: 0,
            texture: [0; 8],
            unlock: false,
        }; sim_core::limits::MAX_SKINS],
        count: 0,
    };

    /// Install row `idx`. Refuses an empty or oversize name, a row past the
    /// table, or an incoherent [`SkinRow`].
    pub fn set(&mut self, idx: usize, name: &[u8], row: SkinRow) -> Result<(), WireError> {
        if idx >= sim_core::limits::MAX_SKINS
            || name.is_empty()
            || name.len() > MAX_ITEM_NAME_BYTES
            || !row.coherent()
        {
            return Err(WireError::Range);
        }
        self.names[idx][..name.len()].copy_from_slice(name);
        self.names[idx][name.len()..].fill(0);
        self.lens[idx] = name.len() as u8;
        self.rows[idx] = row;
        Ok(())
    }

    pub fn name(&self, idx: usize) -> &[u8] {
        if idx < sim_core::limits::MAX_SKINS {
            &self.names[idx][..self.lens[idx] as usize]
        } else {
            &[]
        }
    }

    /// The live rows, in catalog order.
    pub fn rows(&self) -> &[SkinRow] {
        &self.rows[..(self.count as usize).min(sim_core::limits::MAX_SKINS)]
    }

    /// The row index of catalog id `catalog`, if this table has it.
    pub fn index_of(&self, catalog: u16) -> Option<usize> {
        if catalog == 0 {
            return None;
        }
        self.rows().iter().position(|r| r.catalog == catalog)
    }
}

impl Default for SkinCatalog {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// One decoded event-lane message. Fixed storage; unused tails stay zero
/// so equality is well-defined (the goldens compare decoded values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventMsg {
    /// Announced slot `index` as it stands, or `None` when it is over
    /// (`SUB_BEACON`). `cold` is an idle coffer's
    /// (`sim_core::beacon::coffer_cold`): the tick it can next be forced, 0
    /// for now and for every other slot.
    Beacon {
        index: u8,
        beacon: Option<WireBeacon>,
        cold: u32,
    },
    /// The world's stored sky and clock (`SUB_ENV`). `fade_end` crosses as
    /// the low 32 bits of the tick, the snapshot header's own width.
    Env(sim_core::weather::Env),
    /// The owner's wet, cold and heat, per cent, whether either is hurting
    /// them, their comfort, per cent, and the air they stand in, whole °C
    /// (`SUB_EXPOSURE`; comfort wire v111, the heat and the air v112,
    /// climate v0).
    Exposure {
        wet_pct: u8,
        cold_pct: u8,
        heat_pct: u8,
        hurting: bool,
        comfort_pct: u8,
        air_c: i8,
        /// The Verdigris' meter, per cent, and whether it is costing hp
        /// (wire v113, `exposure::corrode`).
        fel_pct: u8,
        fel_hurting: bool,
        /// The open wound, hp it still owes (wire v136, `Player::bleed`).
        bleed: u8,
        /// The breath left, per cent, and whether the water is costing hp
        /// (wire v137, `World::breathe`).
        breath_pct: u8,
        drowning: bool,
        /// Minutes left on each tea, by `exposure::BREW_*` (wire v139,
        /// clothing v1).
        brew_min: [u8; sim_core::exposure::BREW_KINDS],
    },
    /// Absolute hand-revive progress for its two participants. All-zero
    /// fields clear a prior hold; recovery is the existing `Recovered` fact.
    /// Neither side accumulates network arrivals.
    Assist {
        helper: u32,
        target: u32,
        ticks: u16,
    },
    /// Own gather payout: `added` units of `item` landed (or 0 — full
    /// inventory), and `dropped` units did not fit and went to the feet
    /// (wire v102; both nonzero is a partial spill, `added == 0` with
    /// `dropped > 0` a whole one or a give-back). The toast, not the
    /// truth: `Inv` is authoritative.
    Gather { item: u16, added: u16, dropped: u16 },
    /// A gather swing bounced (wire v42): `item` is what was held —
    /// `sim_core::gather::NO_ITEM` means bare hands — and `reason` is a
    /// `sim_core::gather::REFUSE_G_*` code. The item crosses so the HUD
    /// can name the torch instead of saying "bare hands" (`SUB_GATHER_REFUSED`).
    GatherRefused { item: u16, reason: u8 },
    /// Authoritative own-inventory slots that changed since last sent.
    Inv {
        slots: [InvSlot; INV_SLOTS],
        count: u8,
    },
    /// A scatter slot was exhausted — the node vanishes until respawn.
    SlotHarvested { cx: u16, cz: u16 },
    /// A harvested slot's timer arrived — the node stands again. A tree
    /// comes back as a sapling (tree growth v0): `grown_at` is the tick,
    /// low 32 bits, it is full-grown by. `None` for anything that stands
    /// back up whole.
    SlotRespawned {
        cx: u16,
        cz: u16,
        grown_at: Option<u32>,
    },
    /// One batch of the regrowing-tree walk (tree growth v0): each cell and
    /// the tick it is full-grown by.
    SlotGrowSync {
        cells: [(u16, u16, u32); GROW_SYNC_BATCH],
        count: u8,
    },
    /// A felled tree's stump was grubbed out: the cell stays harvested
    /// until the sapling, with nothing standing in it.
    StumpGrubbed { cx: u16, cz: u16 },
    /// Ore nodes and the stage each is drawn at (`SUB_NODE_STAGE`). `live`
    /// is a crumble that just happened; clear, the join walk saying what
    /// was already so.
    NodeStage {
        live: bool,
        cells: [(u16, u16, u8); NODE_STAGE_BATCH],
        count: u8,
    },
    /// One board of the wipe's standings.
    Standing(StandingBoard),
    /// The receiver's way out through the exchange.
    Bank(BankView),
    /// One item's description line: `text[..len]`, UTF-8.
    ItemDesc {
        item: u16,
        len: u8,
        text: [u8; MAX_ITEM_DESC_BYTES],
    },
    /// One batch of the harvested-cell walk. `reset` (first batch of a
    /// join or an event-lane resync) clears the client's set first. Bit `i`
    /// of `grubbed` says `cells[i]`'s stump is gone (wire v101).
    SlotSync {
        reset: bool,
        cells: [(u16, u16); SLOT_SYNC_BATCH],
        grubbed: u64,
        count: u8,
    },
    /// Item display names `first..first+count` of a `total`-row table.
    /// Each name is followed by its [`ItemRow`] — the condition ceiling
    /// (v46) the pip divides by, and since v52 the reduction and slot the
    /// wear panel adds up. The columns ride in the struct rather than as
    /// three parallel arrays so a reader cannot pair row *i*'s ceiling
    /// with row *j*'s slot.
    Catalog {
        total: u8,
        first: u8,
        count: u8,
        names: [[u8; MAX_ITEM_NAME_BYTES]; CATALOG_BATCH],
        lens: [u8; CATALOG_BATCH],
        rows: [ItemRow; CATALOG_BATCH],
    },
    /// Own weak-spot mark after a landed hit (swinger-only): the node's
    /// cell, the next mark heading (u8 over the shared 256-entry yaw LUT,
    /// pointing node → stand point), and whether that hit was a weak hit.
    WeakMark {
        cx: u16,
        cz: u16,
        mark8: u8,
        weak_hit: bool,
    },
    /// Authoritative own craft queue after a change: `count` live jobs
    /// (dense, head first) as (recipe index, units remaining), plus the
    /// head unit's remaining ticks at send time (the client counts down
    /// locally between messages).
    CraftQ {
        jobs: [(u8, u8); CRAFT_QUEUE],
        count: u8,
        eta_ticks: u16,
    },
    /// One craft unit completed: `added` units of `item` landed (0 = full
    /// inventory — the loss is announced) and `dropped` went to the feet
    /// (wire v102, `Gather`'s field). The toast; `Inv` is the truth.
    CraftDone { item: u16, added: u16, dropped: u16 },
    /// A blueprint was learned: `recipe` is now craftable by this player,
    /// and `cost` is what it actually burned (research.rs).
    Research { recipe: u16, cost: u16 },
    /// A research request bounced: `reason` is a
    /// `sim_core::research::REFUSE_R_*` code.
    ResearchRefused { reason: u8 },
    /// One 64-bit word of the blueprints this player knows, as a bitmask
    /// over recipe indices `64 * word ..`. The whole word, not a delta —
    /// see `SUB_KNOWN`.
    Known { word: u8, bits: u64 },
    /// Every bag **this player** has placed, whole, with each one's
    /// cooldown state at send time — the death screen's data. See
    /// `SUB_BAGS` for why it is its own message and not a column on the
    /// deploy record everybody sees.
    Bags {
        bags: [BagAnchor; BAG_CAP],
        count: u8,
    },
    /// A craft request bounced: `reason` is a `sim_core::craft::REFUSE_*`
    /// code (unknown values render as a generic refusal).
    CraftRefused { reason: u8 },
    /// Recipe rows `first..first+count` of a `total`-row table — the
    /// craft menu's data, dripped like the item catalog. Rows decode to
    /// the same `RecipeDef` the sim runs (craft time crosses as ticks).
    /// `repair_pct` is `CraftContent::repair_pct` (v157), on every batch
    /// like `PieceDefs`' price: the item card quotes a bench repair with it
    /// (`craft::repair_cost`).
    Recipes {
        total: u8,
        first: u8,
        count: u8,
        repair_pct: u16,
        rows: [RecipeDef; RECIPE_BATCH],
    },
    /// Research rows `first..first+count` of a `total`-row table — the
    /// tech tree panel's data, dripped like the recipe table. Rows decode
    /// to the same `ResearchRow` the sim runs, and `coin` is
    /// `ResearchContent::coin`, so the panel can price a node against
    /// the player's own stacks.
    ///
    /// `blueprint` and `table_ticks` are the research table's two numbers
    /// (wire v73, research table v1): which item is paper — so a panel can
    /// name a sheet by what it teaches rather than as "Blueprint" — and how
    /// long a research runs, so the table's panel can draw the wait. Every
    /// batch carries them, like `coin`, so there is no first-batch rule to
    /// get wrong.
    ResearchRows {
        total: u8,
        first: u8,
        count: u8,
        coin: u16,
        blueprint: u16,
        table_ticks: u16,
        rows: [ResearchRow; RESEARCH_BATCH],
    },
    /// A building piece landed (broadcast — pieces are world facts like
    /// slot changes). The record is the sim's own `PieceRec`, with the
    /// frame of the building it stands in (v134).
    PiecePlaced { rec: PieceRec, frame: Frame },
    /// One batch of the placed-piece walk (join sync / event-lane resync).
    /// `reset` clears the client's piece set first. `frames[i]` is
    /// `recs[i]`'s building's.
    PieceSync {
        reset: bool,
        recs: [PieceRec; PIECE_SYNC_BATCH],
        frames: [Frame; PIECE_SYNC_BATCH],
        count: u8,
    },
    /// A place request bounced: `reason` is a `sim_core::build::REFUSE_B_*`
    /// code (unknown values render as a generic refusal).
    BuildRefused { reason: u8 },
    /// Piece-def rows `first..first+count` of a `total`-row table — the
    /// build menu's data, dripped like the recipe table. Rows decode to
    /// the same `PieceDef` the sim runs. `repair_pct` is the table's
    /// `BuildContent::repair_pct` (wire v102), on every batch: with it and
    /// a record's hp a client quotes a repair exactly
    /// (`sim_core::build::repair_quote`).
    PieceDefs {
        total: u8,
        first: u8,
        count: u8,
        repair_pct: u16,
        rows: [PieceDef; PIECE_DEFS_BATCH],
    },
    /// A deployable landed (broadcast — world facts like pieces). The
    /// wire carries address + row + state, pose, beds and (since v102) hp;
    /// owner/uh stay sim-side, so decoded records hold their defaults there.
    DeployPlaced { rec: DeployRec },
    /// One batch of the placed-deployable walk (join sync / resync).
    DeploySync {
        reset: bool,
        recs: [DeployRec; DEPLOY_SYNC_BATCH],
        count: u8,
    },
    /// A deploy or feed request bounced: `reason` is a
    /// `sim_core::deploy::REFUSE_D_*` code.
    DeployRefused { reason: u8 },
    /// Deploy-def rows `first..first+count` of a `total`-row table — the
    /// deployable menu's data, dripped like the piece defs.
    /// `heat_radius_cm` is how far a lit fire's warmth reaches
    /// (`ExposureContent::heat_radius_cm`, wire v102), on every batch: with
    /// it the HUD confirms a fire the way it confirms a roof
    /// (`sim_core::exposure::fire_reaches`). Zero warms nothing.
    DeployDefs {
        total: u8,
        first: u8,
        count: u8,
        heat_radius_cm: u16,
        rows: [DeployDef; DEPLOY_DEFS_BATCH],
    },
    /// A structure at the address took damage and is still standing
    /// (broadcast). `deploy` picks the store the address names — the door
    /// in a doorway and the doorway itself share one address. `left` is
    /// the hp remaining, absolute like `Health` and for the same reason:
    /// a client that misses one hit hears the whole truth from the next.
    /// Destruction never arrives here; it arrives as `PieceRemoved` /
    /// `DeployRemoved`, so a client that only learns removals still ends
    /// in the right state.
    StructHit {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        damage: u16,
        left: u16,
    },
    /// The structure at the address was bought back to full (broadcast).
    /// `StructHit`'s mirror image, down to the leading `deploy` bit and
    /// the row width it selects: `healed` is what the payment restored,
    /// `hp` where the structure now stands. `row` rides along so a client
    /// that has not yet walked this address can place it without waiting.
    PieceRepaired {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        row: u8,
        healed: u16,
        hp: u16,
    },
    /// A satchel charge is stuck to the structure at the address and will
    /// blow in `fuse` ticks (broadcast). `PieceRepaired`'s address, field
    /// for field, so a client already drawing hits and mends on a wall
    /// learns no new layout to draw a countdown on one.
    ///
    /// `fuse` is what remains, not the tick it fires on: a client that
    /// joined mid-fuse has no shared tick origin to subtract from. It is
    /// never zero — a zero-fuse charge is refused at bake — so a zero here
    /// is forged and refuses at both ends.
    ChargePlaced {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        row: u8,
        fuse: u16,
    },
    /// Decay or a raid removed the piece at the address (broadcast;
    /// in-progress piece walks restart server-side).
    PieceRemoved {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Decay (or its supporting piece's removal) removed the deployable
    /// at the address.
    DeployRemoved {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// The door at the address changed state (broadcast — a door is a
    /// world fact like the piece it sits in). All three bits are the
    /// state after the action, never a delta: a client that missed one
    /// hears the truth from the next one.
    ///
    /// `has_lock` says a code lock is bolted on and `locked` says it is
    /// armed; the two are separate because "bare", "bolted but open to
    /// all" and "shut" are three different prompts and a client that
    /// could not tell the first two apart would offer a keypad at a door
    /// with no keypad (lock v1).
    ///
    /// `keyed` says the lock is a key lock (v120): a padlock with no
    /// keypad, so neither the drawing nor the prompt may offer one.
    ///
    /// **Who the lock remembers is not on the wire, and neither is the
    /// code.** The client presses and learns from the outcome, which is
    /// `DESIGN.md` §5.6's own mispredict example — the alternative is a
    /// broadcast that differs per recipient.
    Door {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        open: bool,
        locked: bool,
        has_lock: bool,
        keyed: bool,
    },
    /// Somebody knocked on the door at the address (broadcast). The one
    /// event in this enum whose *whole* purpose is to be heard by people
    /// it is not addressed to: a knock is what a locked-out player has
    /// instead of a door (`reference/DOORS.md` §4).
    ///
    /// No state and no reason field — it says somebody is at the door and
    /// deliberately not whether they were refused for want of a code, a
    /// list or a lock.
    Knock {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        by: u32,
    },
    /// A correct code: the lock at the address now remembers **you**, at
    /// `grant` (`sim_core::lock::GRANT_*`). Own-fact, like `Health` — a
    /// client learns its own rights and nothing about anyone else's, so
    /// the remembered list never leaves the sim as a list.
    Auth {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        grant: u8,
    },
    /// The oven at the address is now `lit` (broadcast). Absolute, never
    /// a delta, for `Door`'s reason. `by` is the hand that pressed, or 0
    /// when the fire ran dry on its own.
    Oven {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        lit: bool,
        by: u32,
    },
    /// A plant was planted or changed stage, dryness or health band (wire
    /// v135, farming v2): the whole record, absolute.
    Plant(WirePlant),
    /// Plant `id` left the island (broadcast): `reason` is a
    /// `sim_core::farm::GONE_*`.
    PlantGone { id: u32, reason: u8 },
    /// One batch of the plant walk. `reset` clears the client's set first.
    PlantSync {
        reset: bool,
        recs: [WirePlant; PLANT_SYNC_BATCH],
        count: u8,
    },
    /// A round left `shooter`'s weapon, aimed at (`yaw`, `pitch`)
    /// (broadcast).
    ///
    /// No origin and no item — the client reconstructs the first from the
    /// shooter's snapshot and does not need the second to draw a shaft.
    ///
    /// **`speed_mmpt == 0` means the shot did not fly** (wire v54), and
    /// then `drop_mmpt2` is not a drop: it is the **reach in decimetres**.
    /// One event covers both kinds of ranged weapon because the two
    /// readings are never both meaningful — a flight needs a gravity and a
    /// beam needs a length — and a projectile cannot leave a muzzle at
    /// rest, so the discriminating pattern costs no field. The field names
    /// keep the flight's spelling because renaming them to something
    /// neutral would make every bow call site read worse to make one gun
    /// call site read better.
    Shot {
        shooter: u32,
        yaw: u16,
        pitch: u8,
        /// `pitch`'s fraction in 256ths of a step (v126,
        /// `sim_core::input::InputFrame::pitch_fine`): where a gun's round
        /// went, its cone applied, at the precision it was aimed with.
        pitch_fine: i8,
        speed_mmpt: u16,
        drop_mmpt2: u16,
    },
    /// An arrow stopped here, on this kind of surface (broadcast, wire
    /// v44). Position in the entity lane's quanta — 3 cm in x/z, 1 cm in
    /// y — and `surf` is a `sim_core::ranged::SURF_*`.
    ///
    /// No shooter and no item, `Shot`'s omissions for `Shot`'s reason: a
    /// mark in the world is the same mark whoever made it, and the client
    /// that wants to know whose arrow it was already heard the shot.
    Impact {
        qx: i32,
        qy: i32,
        qz: i32,
        surf: u8,
        /// What struck it — a `sim_core::ranged::IMPACT_*` (wire v77).
        kind: u8,
    },
    /// A body swung (wire v47). The swinger's entity id and nothing else:
    /// the receiver already knows where that body is and which way it
    /// faces, and what it could not know is that the arm moved, because a
    /// client never receives another player's input frame.
    ///
    /// Outcome-free on purpose — it fires on a whiff as well as a hit, and
    /// the whiff is the commoner of the two. `EV_HIT` is the hit fact and
    /// is unicast to the attacker.
    Swing { swinger: u32 },
    /// A pack animal howled for its pack (wire v76): its tagged roster id.
    /// The pack answers in the sim; this is the sound, so a client can put
    /// the howl on the animal that made it rather than on a timer.
    Howl { mob: u32 },
    /// One batch of the skin catalog (skins v0): rows `first..first +
    /// count` of `total`, in catalog order.
    Skins {
        total: u16,
        first: u16,
        count: u8,
        names: [[u8; MAX_ITEM_NAME_BYTES]; SKIN_BATCH],
        lens: [u8; SKIN_BATCH],
        rows: [SkinRow; SKIN_BATCH],
    },
    /// The skins the owner owns, as the sim holds them: bit `i` is row `i`
    /// of the skin catalog.
    SkinsOwned { owned: sim_core::skin::SkinSet },
    /// One batch of the vendor offers (wire v86).
    VendOffers {
        total: u16,
        first: u16,
        count: u8,
        rows: [sim_core::vend::VendOffer; VEND_BATCH],
        names: [[u8; VENDOR_NAME_BYTES]; VEND_BATCH],
        lens: [u8; VEND_BATCH],
    },
    /// Your trade went through: offer `offer`, `times` over.
    Vend { offer: u8, times: u8 },
    /// Your trade was refused (`sim_core::vend::REFUSE_V_*`).
    VendRefused { code: u8, offer: u8 },
    /// The card doors open now, bit `d` for door `d`.
    CardDoors { bits: u8 },
    /// Your swipe was refused (`sim_core::monument::REFUSE_S_*`).
    SwipeRefused { code: u8, door: u8 },
    /// Until when you are hostile: the low 32 bits of the tick the town's
    /// protection returns (`sim_core::combat::HOSTILE_TICKS` after your last
    /// attack on a player), or 0 when you are not.
    Hostile { until: u32 },
    /// Whose ground your body stands on (`Deploys::claim_at`): `yours` in a
    /// claim you are crew of, `blocked` in one you are not. Both where they
    /// overlap, and then nothing may be built.
    Claim { yours: bool, blocked: bool },
    /// Town sentry `sentry` (its roster id, `sim_core::sentry`) locked on
    /// to player `target`: it fires `lock_ms` later.
    SentryLock { sentry: u32, target: u32 },
    /// THE GATE's respawn point: 0 while locked, else the low 32 bits of
    /// the tick it is next free for you.
    GateSpawn { ready_at: u32 },
    /// Another body's hands, heard (wire v93): who, what (`DEED_*`), and
    /// for a meal the item. A sound and nothing else.
    Heard { body: u32, deed: u8, item: u16 },
    /// A gunshot or a blast from far off (wire v113): `REPORT_*`, and where
    /// in whole metres. A sound and nothing else.
    Report { kind: u8, x: u16, y: i16, z: u16 },
    /// Which arrow your bow looses (wire v94): the weapon it is for and the
    /// round, `NO_ITEM` when you carry none of its kinds.
    Ammo { weapon: u16, round: u16 },
    /// A fire burning on the ground (wire v94): its point in body quanta,
    /// `Impact`'s, and the low 32 bits of the tick it goes out.
    Fire {
        qx: i32,
        qy: i32,
        qz: i32,
        until: u32,
    },
    /// Work `index` of `total` (wire v95): its baked row, its name and the
    /// names of its floor and ceiling unlocks.
    WorkDef {
        total: u8,
        index: u8,
        def: sim_core::works::WorkDef,
        name: [u8; WORK_NAME_BYTES],
        name_len: u8,
        floor_name: [u8; UNLOCK_NAME_BYTES],
        floor_len: u8,
        ceiling_name: [u8; UNLOCK_NAME_BYTES],
        ceiling_len: u8,
        /// The knob its ceiling turns while it burns
        /// (`sim_core::works::KNOB_*`, wire v132), [`NO_BOOST`] for none,
        /// and to what per cent.
        boost_knob: u8,
        boost_pct: u16,
        /// Ticks between the convoys that feed it (wire v159), 0 for none
        /// (`sim_core::convoy::next_out`).
        convoy_every: u32,
    },
    /// Work `index` now (wire v95): `sim_core::works::WORK_*`, its tank, the
    /// first `n` quota lines so far, the receiver's share (basis points of a
    /// quota, saturating at 20 bits) and every unlock the island holds.
    WorkState {
        index: u8,
        state: u8,
        /// While `state` is `WORK_COUNTDOWN` (wire v156), the tick it
        /// lights; 0 otherwise.
        lights_at: u32,
        fuel: u32,
        n: u8,
        got: [u32; sim_core::limits::MAX_WORK_INPUTS],
        mine: u32,
        unlocks: u32,
    },
    /// Work `index` changed: `sim_core::works::WORK_EV_*`, by player `by`
    /// (0 when nobody did it).
    Work { index: u8, what: u8, by: u32 },
    /// Your arc verb was refused (`sim_core::works::REFUSE_A_*`).
    ArcRefused { code: u8, op: u8, target: u8 },
    /// Arc object `index` of `total` of `kind` (`ARC_SPEAKER`…, wire v96):
    /// where it stands, its name, a speaker's topic titles and which of
    /// them are gifts (v130), a mechanism's dials and notches.
    ArcPlace {
        kind: u8,
        index: u8,
        total: u8,
        spot: sim_core::spot::Spot,
        name: [u8; ARC_NAME_BYTES],
        name_len: u8,
        n_topics: u8,
        topics: [[u8; ARC_NAME_BYTES]; sim_core::lore::MAX_TOPICS],
        topic_lens: [u8; sim_core::lore::MAX_TOPICS],
        offers: [TopicOffer; sim_core::lore::MAX_TOPICS],
        dials: u8,
        values: u8,
    },
    /// What speaker `index` said on `topic`, or inscription `index`'s text,
    /// and what asking a gift topic came to (`ARC_GIFT_*`, v130).
    ArcText {
        kind: u8,
        index: u8,
        topic: u8,
        gift: u8,
        text: [u8; ARC_TEXT_BYTES],
        len: u16,
    },
    /// Mechanism `mech`'s first `n` dials, and whether it rests.
    ArcDials {
        mech: u8,
        n: u8,
        dials: [u8; sim_core::limits::MAX_DIALS],
        resting: bool,
    },
    /// The glyphs you read.
    Glyphs { mask: u64 },
    /// Mechanism `mech` was solved by `by`.
    MechSolved { mech: u8, by: u32 },
    /// The ancients' alphabet, one character per glyph.
    Alphabet {
        text: [u8; sim_core::limits::MAX_GLYPHS],
        len: u8,
    },
    /// The feed ack: the hearth's stock rows after the transfer, aligned
    /// to the baked upkeep-material list — (item index, units, what a day
    /// charges in it; one hour's charge until wire v89). The third column
    /// is upkeep v2's readout: `sim_core::upkeep::lasts` over the second
    /// and third is how many hours the base is protected.
    Stock {
        cx: u16,
        cz: u16,
        level: u8,
        rows: [(u16, u32, u32); HEARTH_STOCK_ROWS],
        count: u8,
    },
    /// One chat line, relayed (`chat.rs`). `from` is the speaker's player
    /// id — there are no names yet, and the sender's own line comes back
    /// through this same path, so the echo is the delivery receipt.
    /// `channel` is which one it arrived on; the server has already
    /// decided this recipient is entitled to hear it, so it is a label
    /// for the client to render, never a filter for it to apply.
    Chat {
        from: u32,
        channel: Channel,
        text: ChatText,
    },
    /// Who player `id` is (v85): the shard's **proven** address and the name
    /// and picture that wallet set on the platform (`/api/face/{wallet}`).
    /// `name` may be empty (nothing set, or the read has not landed) and
    /// `pic` is the first four bytes of the picture's sha256, 0 for none —
    /// the client builds the picture's url from the address and uses `pic`
    /// to tell a changed picture from a cached one. `guild` (v152) is the
    /// guild tag that wallet wears on the platform, [`crate::Guild::NONE`]
    /// for none.
    ///
    /// Sent to every connected session when learned, and in full to a late
    /// joiner, a few per tick. The low bits of `id` are the connection slot
    /// (`player_id_slot`), which is how a client files it. Never a guest's
    /// and never an animal's: both ends refuse one.
    Tag {
        id: u32,
        address: crate::Address,
        name: crate::Name,
        pic: u32,
        guild: crate::Guild,
    },
    /// Player `id` is a program (v107): it declared `HELLO_AGENT` at its
    /// hello. Self-declared, never inferred. Unlike [`EventMsg::Tag`] a
    /// guest gets one too, because agents often play as guests. Sent to
    /// every session when the agent joins and in full to a late joiner, one
    /// per tick; never for id 0 or an animal, and both ends refuse one. An
    /// id names one tenancy of a slot, so a new tenant is never marked by
    /// an old one's event.
    Agent { id: u32 },
    /// Agent `id` serves player `of` (v154), 0 for nobody — see `SUB_CREW`.
    Crew { id: u32, of: u32 },
    /// The receiver's team (v108) — see [`TeamView`].
    Team(TeamView),
    /// Teammate `from`'s whole set of map marks (v157), which replaces the
    /// one they sent before; an empty set takes theirs off your map. Never
    /// from nobody or an animal, and both ends refuse one.
    TeamPins { from: u32, pins: PinSet },
    /// A vending machine's offers as the receiver sees them (v118) — see
    /// [`ShopView`].
    Shop(ShopView),
    /// An auto turret as the receiver sees it (v146) — see [`TurretView`].
    Turret(TurretView),
    /// A wire (v150, `sim_core::power`): `set`, the wire from output `out`
    /// of the part at box address `from` to input `inp` of the part at `to`
    /// is laid; else every wire on the part at `from` is taken up (`to`,
    /// `out` and `inp` zero).
    Wire {
        from: u32,
        to: u32,
        out: u8,
        inp: u8,
        set: bool,
    },
    /// The receiver's shop press at machine `key` (v118): `op` and `row` as
    /// sent, `times` lots for a buy, and `code` a `sim_core::shop::REFUSE_SH_*`
    /// or 0 when it went through.
    ShopResult {
        key: u32,
        op: u8,
        row: u8,
        times: u8,
        code: u8,
    },
    /// THE GATE's wheel starts to turn (v123): round `round`
    /// (`sim_core::casino::wheel_phase`) lands on `segment`
    /// (`sim_core::casino::WHEEL`) when it stops.
    WheelSpin { round: u32, segment: u8 },
    /// The receiver's bet on wheel colour `colour` (v123): `code` 0 and
    /// `stake` the whole of theirs on it this round, or a
    /// `sim_core::casino::REFUSE_CA_*` and the stake asked.
    WheelBet { colour: u8, stake: u16, code: u8 },
    /// The wheel stopped (v123): the receiver had `staked` on it and it paid
    /// them `paid`, 0 for a loss.
    WheelPaid { staked: u32, paid: u32 },
    /// The receiver pulled slot machine `machine`'s lever at ×`mult` (v123):
    /// `code` 0 and the reels (`sim_core::casino::pack_reels`) and what they
    /// pay as they stop, or a `sim_core::casino::REFUSE_CA_*` and zeroes.
    Slots {
        machine: u8,
        mult: u8,
        code: u8,
        reels: u16,
        pay: u32,
    },
    /// What player `id` wears (v98): the item in each wear slot, `NO_ITEM`
    /// for an empty one, and each piece's skin (v102), zero for none and
    /// always zero on an empty slot. Appearance only, for drawing the body.
    Worn {
        id: u32,
        items: [u16; WEAR_SLOTS],
        skins: [u16; WEAR_SLOTS],
    },
    /// Your shot landed on `victim` for `damage`, on `part` (combat.rs).
    /// The attacker's fact and the attacker's alone — a hitmarker, not a
    /// health readout; the victim's own `Health` is the truth about the
    /// victim, and it goes only to them.
    ///
    /// `part` is the rung the ladder priced the blow at (v58), and it is
    /// carried rather than inferred because `damage` alone cannot say it:
    /// a x0.5 leg hit from a strong weapon and a x1 chest hit from a weak
    /// one are the same number, and the client does not hold the victim's
    /// armor or the shooter's row to divide it back out. A swing sends
    /// `Part::Chest`, which is the identity rung and what melee actually
    /// pays.
    Hit {
        victim: u32,
        part: Part,
        damage: u16,
    },
    /// Something took `damage` off you, and it came from `sector`
    /// (`sim_core::combat::bearing_sector`, clockwise from north, absolute
    /// world bearing). The victim's fact and the victim's alone — the
    /// mirror of `Hit`, and the only thing on this wire that tells a body
    /// which way to turn. Quantized to sectors on purpose: enough to face,
    /// not enough to aim (`sim_core::world`, `EV_HURT`). `head`: the blow
    /// crossed your head, and you hear Rust's headshot crunch (v121).
    Hurt { sector: u8, damage: u16, head: bool },
    /// A magazine changed: `loaded` of `ceiling` now sit in the weapon, and
    /// `took` rounds left the pack to put them there. `took` is not the
    /// difference the client could compute — a partial reload off a nearly
    /// empty pack takes fewer than the cylinder wanted, and the toast the
    /// player is owed says how many they got.
    Reload {
        loaded: u16,
        ceiling: u16,
        took: u16,
    },
    /// A reload (or a trigger pull on an empty magazine) did nothing.
    /// `item` names the hand so the sentence can be *a bow has no
    /// magazine*; `loaded`/`ceiling` restate the count, which is the whole
    /// point on the dry-click path.
    ReloadRefused {
        item: u16,
        reason: u8,
        loaded: u16,
        ceiling: u16,
    },
    /// Your hp after something changed it, and the max it is measured
    /// against. Absolute, never a delta: a client that misses one hears
    /// the whole truth from the next, exactly like `Door`.
    Health { hp: u16, max: u16 },
    /// Your food and water, and the ceilings they are measured against.
    /// Absolute for exactly `Health`'s reason — a client that misses one
    /// hears the whole truth from the next, so no client-side meter can
    /// drift away from the sim's (survival.rs).
    Vitals {
        food: u16,
        water: u16,
        max_food: u16,
        max_water: u16,
    },
    /// You ate the item in `slot`. Own-fact: the acknowledgement the HUD
    /// plays the ramp off, and the reason a client never has to guess
    /// whether a press landed.
    Consumed { item: u16, slot: u8 },
    /// The eat did nothing, and why (`sim_core::survival::REFUSE_C_*`).
    /// A refused *drink* arrives here too — one refusal channel for the
    /// whole survival module.
    ConsumeRefused { reason: u8 },
    /// You drank, `water` units went into the meter, and `hp_cost` came
    /// out of your health for it. Own-fact, and the pair is what makes it
    /// worth a subtype: the meter and the hp both travel absolutely on
    /// their own events, so this one exists to say *why* they moved
    /// together (survival.rs).
    Drank { water: u16, hp_cost: u16 },
    /// A water vessel in your hand changed (wire v137, the water pass, on
    /// `SUB_DRANK`'s subtype): filled — `poured` false, with the sea's salt
    /// when `salt` — or poured out, which put out `doused` fires and reached
    /// `watered` planters (dried them, with salt water). Own-fact.
    Vessel {
        poured: bool,
        salt: bool,
        doused: u16,
        watered: u16,
    },
    /// `victim` was killed by `killer` — broadcast, because a death is a
    /// world fact like a placement, and the kill feed the reference frames
    /// carry bottom-left is built from exactly this.
    ///
    /// Widened in v16 to carry what the death screen is made of:
    /// `cause` is a `sim_core::world::DEATH_BY_*` code, `item` the weapon
    /// in the killer's hand (`NO_ITEM` when the world did it), `range_cm`
    /// how far the blow landed from. **Still no position**: a death that
    /// told everyone where it happened would hand every raider a map pin to
    /// the base they just cleared. Who, with what, from how far. The victim
    /// alone is told where, by `DeathMark` (v116), ahead of this.
    ///
    /// Broadcast rather than own-fact for the same reason it always was —
    /// a kill feed reports kills nobody saw — and the extra three fields
    /// broadcast with it because they are the feed's content too: "killed
    /// you with a rock from 2 m" is the line, for everyone.
    ///
    /// `alive_s` (v115) is how long the victim's body had been standing, in
    /// whole seconds — the death screen's "alive for", Rust's first field.
    /// Server-side truth (`Player::born`), because a client that joined
    /// onto its own sleeper cannot know when that body woke.
    Death {
        victim: u32,
        killer: u32,
        cause: u8,
        item: u16,
        range_cm: u16,
        alive_s: u32,
    },
    /// You are dead, and were before this connection reached the body (v116):
    /// you logged off on the death screen, or were killed asleep. `Death`'s
    /// facts for the death screen, said again to its owner alone at a join
    /// and after a resync, never to the kill feed: re-announcing `Death`
    /// would tell the whole shard about a killing that happened while its
    /// victim was away. `alive_s` is `None` when the server did not time
    /// that life (a corpse restored from disk keeps neither clock).
    Dead {
        killer: u32,
        cause: u8,
        item: u16,
        range_cm: u16,
        alive_s: Option<u32>,
    },
    /// Where your body last fell (v116), in body quanta (`SUB_FIRE`'s
    /// absolute x and z): Rust's death marker, which the death screen pins
    /// and the compass and the map keep showing after the respawn, until the
    /// next death moves it. Own-fact: sent ahead of your `Death`, at a join
    /// and after a resync. `None` when the server has no death of yours on
    /// record.
    DeathMark { at: Option<(i32, i32)> },
    /// You earned an achievement, or finished a set of them (v119). Own-fact,
    /// sent once, at the unlock: the popup's whole content.
    Achievement(Achieved),
    /// Words as text (v138): see [`Caption`].
    Caption(Caption),
    /// You woke up: `on_bag` is true if one of your own sleeping bags
    /// answered, false if the beach ring did. Own-fact, and the one message
    /// that closes the death screen.
    ///
    /// Carries no position on purpose — the snapshot has always carried
    /// that and still does. What it carries is the thing a coordinate
    /// cannot say: *which anchor answered*. Ask for a bag inside its
    /// five-minute cooldown and the ring answers instead (world.rs), and a
    /// player who is not told that has no way to learn it except by
    /// looking around at a beach they did not choose.
    Respawn { on_bag: bool },
    /// You went down (wounded v0, wire v63): `ticks` until the roll and the
    /// `chance_pm` of getting up at it, per mille. Own-fact — the body on
    /// the ground, and only it; everyone else learns it from the `wounded`
    /// bit on the snapshot. What the client owes on it is a clock and a
    /// number, not a screen: the crawl is played from `InWorld`.
    Wounded { ticks: u16, chance_pm: u16 },
    /// You got up: the `chance_pm` the roll beat and the `hp` you stand
    /// with. Own-fact, `Wounded`'s audience. The failed roll arrives as
    /// `Death`, exactly as the blow would have.
    Recovered { chance_pm: u16, hp: u16 },
    /// Player `by` healed player `to`, standing, with `item` (v157): a
    /// syringe, or a bandage as its wrap landed. Sent to those two only:
    /// the one healed reads who healed them, the healer whom they healed.
    /// A downed body helped up hears `Recovered` and not this. Never from
    /// or to nobody or an animal, never a player on themself, and both
    /// ends refuse one.
    Healed { by: u32, to: u32, item: u16 },
    /// Player `by` gave you one of their sleeping bags (v157, Rust's assign
    /// bag). Own-fact to the receiver; the bag rides `Bags`. Never from
    /// nobody or an animal, and both ends refuse one.
    BagGiven { by: u32 },
    /// A death backpack landed at a world position — broadcast, because a
    /// bag on the ground is a world fact like a placement. What is inside
    /// is deliberately absent: v0 has no container UI, the take is
    /// all-that-fits, and shipping every stack to every client would put
    /// the whole shard's loot on every wire for a thing most of them will
    /// never reach.
    BagDropped {
        id: u32,
        qx: i32,
        qy: i32,
        qz: i32,
        kind: u8,
    },
    /// One batch of the standing-bag walk (join sync / event-lane
    /// resync). `reset` clears the client's bag set first.
    BagSync {
        reset: bool,
        recs: [WireBag; BAG_SYNC_BATCH],
        count: u8,
    },
    /// One batch of the loose-stack walk (ground items v0). `reset` clears
    /// the client's set first, and the walk restarts whenever the store
    /// moves — which for litter is every barrel, so a client's set is
    /// rebuilt rather than diffed.
    GItemSync {
        reset: bool,
        recs: [WireGItem; GITEM_SYNC_BATCH],
        count: u8,
    },
    /// One batch of the arrows-in-bodies walk (wire v94). `reset` clears
    /// the client's set first; the walk restarts whenever an arrow goes
    /// into a body or comes out of one.
    LodgedSync {
        reset: bool,
        recs: [WireLodged; LODGED_SYNC_BATCH],
        count: u8,
    },
    /// The contents of the container this client has open — the answer to
    /// `ActionMsg::Container`, and the only message on the lane whose
    /// audience is a single client by design rather than by relevance.
    ///
    /// `kind` and `cont` are the same pair the action carried, echoed back
    /// so a client can never apply a batch to the wrong panel: two opens
    /// in flight, a close that crossed an open, or a container that went
    /// away and came back at the same address all read as a mismatch the
    /// client can drop, instead of as slots landing in a box the player
    /// already walked away from.
    ///
    /// `kind == CONT_SELF` is the **close**: nothing is open, the panel
    /// shuts. It arrives unasked-for whenever the server can no longer
    /// prove the opener is in reach of what they opened — walked away,
    /// bag looted out from under them, box raided down — so a panel never
    /// outlives the reach the move verb will judge against.
    ///
    /// `reset` says "this is the whole container, forget what you had";
    /// without it the batch is a diff of the slots that changed since the
    /// last one. An emptied slot crosses as a real change (item 0,
    /// count 0), so a diff can say "that is gone" and not only "that is
    /// new".
    ContSync {
        kind: u8,
        cont: u32,
        reset: bool,
        slots: [InvSlot; CONT_SYNC_BATCH],
        count: u8,
    },
    /// The bag is gone, and why (`sim_core::backpack::BAG_GONE_*`):
    /// despawned, emptied by a take, or evicted by a full store. The
    /// reason is on the wire so the client can tell "someone got there
    /// first" from "you were too slow" — the same information the kill
    /// feed gives about a death.
    BagRemoved { id: u32, why: u8 },
    /// A move landed, own-fact (`inventory.rs`). The address it landed on,
    /// how many moved, and the item that left the source slot.
    ///
    /// The item is the reconcile hook and the reason this is not just an
    /// "ok". A move here is all-or-nothing, so address + count is the
    /// entire diff — *provided* the client's picture of the source slot
    /// was right. `item` is how it finds out it was not: an id it did not
    /// predict means the container drifted and the panel redraws, instead
    /// of the client carrying a divergence forever the way a silently
    /// partial move would leave one.
    Moved {
        from_kind: u8,
        from_slot: u8,
        to_kind: u8,
        to_slot: u8,
        count: u16,
        item: u16,
    },
    /// A move was refused, and why (`sim_core::inventory::REFUSE_M_*`).
    ///
    /// The address rides along and that is the whole point: with it the
    /// client rolls back exactly the drag it predicted; without it the
    /// only safe response to a refusal is to resync a container. This is
    /// also the message that exists so the *other* answer never has to be
    /// given — the reference shipped this failure as the server dropping
    /// the client three times in half an hour (`inventory.rs`).
    MoveRefused {
        reason: u8,
        from_kind: u8,
        from_slot: u8,
        to_kind: u8,
        to_slot: u8,
    },
}

fn begin(buf: &mut [u8], subtype: u32) -> Result<BitWriter<'_>, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_EVENT, KIND_BITS)?;
    w.write(subtype, SUB_BITS)?;
    Ok(w)
}

pub fn encode_event_gather(
    item: u16,
    added: u16,
    dropped: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_GATHER)?;
    w.write(item as u32, 16)?;
    w.write(added as u32, 16)?;
    w.write(dropped as u32, 16)?;
    Ok(w.finish())
}

/// The gather refusal (wire v42). `reason` is a `gather::REFUSE_G_*` code:
/// zero is reserved as "no reason" and refused here exactly as
/// `encode_event_consume_refused` refuses its own zero; anything past the
/// sim's ledger is a bug at this end and refused the same way. `item` is
/// unbounded 16 bits on purpose — `NO_ITEM` (0xFFFF) is a live value
/// meaning bare hands, so the field carries the whole `u16` domain the
/// inventory already speaks.
pub fn encode_event_gather_refused(
    item: u16,
    reason: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if reason == 0 || (reason as u32) > sim_core::gather::REFUSE_G_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_GATHER_REFUSED)?;
    w.write(item as u32, 16)?;
    w.write(reason as u32, REFUSE_G_BITS)?;
    Ok(w.finish())
}

/// A magazine's new state. `ceiling` must be nonzero: a weapon with no
/// magazine cannot raise this, and a zero would draw `4/0`.
pub fn encode_event_reload(
    loaded: u16,
    ceiling: u16,
    took: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    // Refused at the encoder, not clamped. A count over its own ceiling is
    // a server bug and the whole value of the pair travelling together is
    // that the client never has to decide which half to believe.
    if ceiling == 0 || loaded > ceiling || took > ceiling {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RELOAD)?;
    w.write(loaded as u32, 16)?;
    w.write(ceiling as u32, 16)?;
    w.write(took as u32, 16)?;
    Ok(w.finish())
}

/// Why a reload did nothing, plus the count it did nothing to.
///
/// `ceiling` may be zero here and only here: `REFUSE_RL_HAND` is raised by
/// a hand holding no magazine at all, so there is no ceiling to state and
/// the client draws no readout rather than `0/0`.
pub fn encode_event_reload_refused(
    item: u16,
    reason: u8,
    loaded: u16,
    ceiling: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if reason == 0 || (reason as u32) > sim_core::ranged::REFUSE_RL_MAX {
        return Err(WireError::Range);
    }
    if loaded > ceiling {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RELOAD_REFUSED)?;
    w.write(item as u32, 16)?;
    w.write(reason as u32, REFUSE_RL_BITS)?;
    w.write(loaded as u32, 16)?;
    w.write(ceiling as u32, 16)?;
    Ok(w.finish())
}

/// `slots` must be non-empty and within `INV_SLOTS` rows/indices — an
/// empty update is a server bug, not a message.
/// One stack in an inventory or a box (v144): item, count, condition and
/// skin, then its data (`ItemStack::data`) behind a presence bit, so a
/// stack that remembers nothing pays one bit for the field.
fn write_stack(w: &mut BitWriter, s: &ItemStack) -> Result<(), WireError> {
    w.write(s.item as u32, 16)?;
    w.write(s.count as u32, 16)?;
    w.write(s.cond as u32, 16)?;
    w.write(s.skin as u32, 16)?;
    w.write_bit(s.data != 0)?;
    if s.data != 0 {
        w.write(s.data, 32)?;
    }
    Ok(())
}

fn read_stack(r: &mut BitReader) -> Result<ItemStack, WireError> {
    let mut s = ItemStack {
        item: r.read(16)? as u16,
        count: r.read(16)? as u16,
        cond: r.read(16)? as u16,
        skin: r.read(16)? as u16,
        ..ItemStack::EMPTY
    };
    if r.read_bit()? {
        s.data = r.read(32)?;
        // Set says there is data, and zero is the absence of it.
        if s.data == 0 {
            return Err(WireError::Malformed);
        }
    }
    Ok(s)
}

pub fn encode_event_inv(slots: &[InvSlot], buf: &mut [u8]) -> Result<usize, WireError> {
    if slots.is_empty() || slots.len() > INV_SLOTS {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_INV)?;
    w.write(slots.len() as u32, INV_COUNT_BITS)?;
    for s in slots {
        if s.slot as usize >= INV_SLOTS {
            return Err(WireError::Range);
        }
        w.write(s.slot as u32, INV_SLOT_BITS)?;
        write_stack(&mut w, &s.stack)?;
    }
    Ok(w.finish())
}

pub fn encode_event_slot_change(
    harvested: bool,
    cx: u16,
    cz: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !harvested {
        return encode_event_slot_respawned(cx, cz, None, buf);
    }
    let mut w = begin(buf, SUB_SLOT_HARVESTED)?;
    w.write(cx as u32, 16)?;
    w.write(cz as u32, 16)?;
    Ok(w.finish())
}

/// A slot stood back up — whole, or as a sapling growing until `grown_at`.
pub fn encode_event_slot_respawned(
    cx: u16,
    cz: u16,
    grown_at: Option<u32>,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_SLOT_RESPAWNED)?;
    w.write(cx as u32, 16)?;
    w.write(cz as u32, 16)?;
    w.write_bit(grown_at.is_some())?;
    if let Some(g) = grown_at {
        w.write(g, 32)?;
    }
    Ok(w.finish())
}

/// One batch of regrowing trees. Never empty: the harvested walk's reset
/// is what clears a client's set, so an empty batch would say nothing.
pub fn encode_event_slot_grow_sync(
    cells: &[(u16, u16, u32)],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cells.is_empty() || cells.len() > GROW_SYNC_BATCH {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_SLOT_GROW_SYNC)?;
    w.write(cells.len() as u32, GROW_SYNC_COUNT_BITS)?;
    for &(cx, cz, g) in cells {
        w.write(cx as u32, 16)?;
        w.write(cz as u32, 16)?;
        w.write(g, 32)?;
    }
    Ok(w.finish())
}

/// One batch of worn ore nodes: `(cx, cz, stage)`, `live` for a crumble that
/// just happened. Never empty, and a stage past `ORE_STAGES` is refused.
pub fn encode_event_node_stage(
    live: bool,
    cells: &[(u16, u16, u8)],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cells.is_empty() || cells.len() > NODE_STAGE_BATCH {
        return Err(WireError::Cap);
    }
    if cells.iter().any(|c| c.2 >= sim_core::gather::ORE_STAGES) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_NODE_STAGE)?;
    w.write_bit(live)?;
    w.write(cells.len() as u32, NODE_STAGE_COUNT_BITS)?;
    for &(cx, cz, st) in cells {
        w.write(cx as u32, 16)?;
        w.write(cz as u32, 16)?;
        w.write(st as u32, NODE_STAGE_BITS)?;
    }
    Ok(w.finish())
}

/// A batch may be empty only with `reset` — the "your set is now empty"
/// resync message; an empty non-reset batch says nothing. Bit `i` of
/// `grubbed` rides after `cells[i]`; a bit past the batch is refused.
pub fn encode_event_slot_sync(
    reset: bool,
    cells: &[(u16, u16)],
    grubbed: u64,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cells.len() > SLOT_SYNC_BATCH || (cells.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    if cells.len() < 64 && grubbed >> cells.len() != 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SLOT_SYNC)?;
    w.write_bit(reset)?;
    w.write(cells.len() as u32, SYNC_COUNT_BITS)?;
    for (i, &(cx, cz)) in cells.iter().enumerate() {
        w.write(cx as u32, 16)?;
        w.write(cz as u32, 16)?;
        w.write_bit(grubbed >> i & 1 != 0)?;
    }
    Ok(w.finish())
}

/// Item `item`'s description line. Refuses an item past the table, an
/// empty line and one past `MAX_ITEM_DESC_BYTES`.
pub fn encode_event_item_desc(item: u16, text: &[u8], buf: &mut [u8]) -> Result<usize, WireError> {
    if item as usize >= MAX_ITEM_DEFS || text.is_empty() || text.len() > MAX_ITEM_DESC_BYTES {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ITEM_DESC)?;
    w.write(item as u32, 16)?;
    w.write(text.len() as u32, DESC_LEN_BITS)?;
    for &b in text {
        w.write(b as u32, 8)?;
    }
    Ok(w.finish())
}

/// The receiver's way out. Refuses a fee past 100.
pub fn encode_event_bank(b: &BankView, buf: &mut [u8]) -> Result<usize, WireError> {
    if b.fee_pct > 100 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_BANK)?;
    w.write(b.work as u32, 8)?;
    w.write_bit(b.open)?;
    w.write_bit(b.pays)?;
    w.write(b.fee_pct as u32, 7)?;
    w.write(b.coin as u32, 16)?;
    w.write(b.cap, 32)?;
    w.write(b.taken, 32)?;
    w.write(b.credited, 32)?;
    Ok(w.finish())
}

/// One standings board, to one client. Refuses a board past the five, more
/// rows than `STANDING_TOP`, and a name the wire cannot carry.
pub fn encode_event_standing(b: &StandingBoard, buf: &mut [u8]) -> Result<usize, WireError> {
    if b.board >= STANDING_BOARDS || b.n as usize > STANDING_TOP {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_STANDING)?;
    w.write(b.board as u32, 3)?;
    w.write(b.wipe as u32, 16)?;
    w.write(b.ranked as u32, 16)?;
    w.write(b.my_rank as u32, 16)?;
    w.write(b.my_score, 32)?;
    let tlen = b.ticker_len as usize;
    if tlen > STANDING_TICKER_BYTES
        || !b.ticker[..tlen].iter().all(u8::is_ascii_uppercase)
        || b.n_prizes as usize > STANDING_TOP
    {
        return Err(WireError::Range);
    }
    w.write(tlen as u32, 4)?;
    for &c in &b.ticker[..tlen] {
        w.write(c as u32, 8)?;
    }
    w.write(b.n_prizes as u32, 3)?;
    for &p in &b.prizes[..b.n_prizes as usize] {
        w.write(p, 32)?;
    }
    w.write(b.my_prize, 32)?;
    w.write(b.my_minutes as u32, 16)?;
    w.write(b.min_minutes as u32, 16)?;
    w.write(b.n as u32, 3)?;
    for i in 0..b.n as usize {
        let len = b.name_lens[i] as usize;
        let name = &b.names[i][..len.min(STANDING_NAME_BYTES)];
        if len > STANDING_NAME_BYTES || !name.iter().all(|c| (0x20..=0x7E).contains(c)) {
            return Err(WireError::Range);
        }
        w.write(b.scores[i], 32)?;
        w.write(len as u32, 5)?;
        for &c in name {
            w.write(c as u32, 8)?;
        }
        let wallet = b.wallets[i];
        w.write(!wallet.is_guest() as u32, 1)?;
        if !wallet.is_guest() {
            crate::write_address(&mut w, &wallet)?;
        }
    }
    Ok(w.finish())
}

/// A felled tree's stump at (`cx`, `cz`) was grubbed out (broadcast).
pub fn encode_event_stump_grubbed(cx: u16, cz: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_STUMP_GRUBBED)?;
    w.write(cx as u32, 16)?;
    w.write(cz as u32, 16)?;
    Ok(w.finish())
}

/// Encode up to `CATALOG_BATCH` names starting at `first`. Returns the
/// byte length and how many names rode along; the caller's cursor
/// advances by that count.
pub fn encode_event_catalog(
    catalog: &ItemCatalog,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = catalog.count as usize;
    if total > MAX_ITEM_DEFS || first >= total {
        return Err(WireError::Range);
    }
    let count = CATALOG_BATCH.min(total - first);
    let mut w = begin(buf, SUB_CATALOG)?;
    w.write(total as u32, CATALOG_TOTAL_BITS)?;
    w.write(first as u32, CATALOG_TOTAL_BITS)?;
    w.write(count as u32, CATALOG_COUNT_BITS)?;
    for idx in first..first + count {
        let name = catalog.name(idx);
        if name.is_empty() || name.len() > MAX_ITEM_NAME_BYTES {
            return Err(WireError::Range);
        }
        w.write(name.len() as u32, NAME_LEN_BITS)?;
        for &b in name {
            w.write(b as u32, 8)?;
        }
        let row = catalog.row(idx);
        // `set` already refused an incoherent row, so a table that reaches
        // here holds only pairs the sim can mean. Re-checked anyway: this
        // is the last place before the bytes leave, and a field written
        // wider than its width truncates silently.
        if !row.coherent() {
            return Err(WireError::Range);
        }
        w.write(row.cond_max as u32, 16)?;
        w.write(row.armor_pct as u32, ARMOR_PCT_BITS)?;
        w.write(row.wear_slot as u32, WEAR_SLOT_BITS)?;
        // The warmth and the ward (clothing v1).
        w.write(row.warmth_pct as u8 as u32, WARMTH_BITS)?;
        w.write(row.ward_pct as u32, WARD_BITS)?;
        // Sixteen, like `cond_max` above it and unlike the two bitfields
        // between them: the value is a `u16` in `GatherContent`, so a
        // full-width field is the one shape that needs no range check and
        // cannot truncate a ceiling into a smaller one. Ten bits would
        // hold today's largest authored stack (1,000) and would silently
        // become wrong the day content names 1,024.
        w.write(row.stack_max as u32, 16)?;
        // The eat columns (v81), full width for the same reason.
        w.write(row.food as u32, 16)?;
        w.write(row.water as u32, 16)?;
        w.write(row.health as u32, 16)?;
        // The draw (v82): bytes, because they are ticks.
        w.write(row.draw_ticks as u32, 8)?;
        w.write(row.nock_ticks as u32, 8)?;
        // The oven roles (v89).
        w.write(row.oven as u32, OVEN_ROLE_BITS)?;
        // The safe zone's holster (v92).
        w.write_bit(row.holster)?;
        // The revive (v99).
        w.write_bit(row.revive)?;
        // The use in the hands (v136): ticks in a byte, the draw's posture.
        w.write(row.use_ticks as u32, 8)?;
        // The pour (v137).
        w.write_bit(row.pour)?;
        // The craft rail's class (v102).
        w.write(row.class as u32, ITEM_CLASS_BITS)?;
        // The damage a hit does (v131), full width.
        w.write(row.damage as u32, 16)?;
        // The throw's windup (v157): ticks in a byte, the draw's posture.
        w.write(row.hurl_ticks as u32, 8)?;
        // What refills it (v159), an item + 1.
        w.write(row.charged_by as u32, 8)?;
        // Whether it is a grenade (v159).
        w.write_bit(row.lob)?;
        // A gun's handling (v126), behind a presence bit.
        w.write_bit(row.gun.is_some())?;
        if let Some(g) = row.gun {
            w.write(g.rate_ticks as u32, 8)?;
            w.write(g.reload_ticks as u32, GUN_RELOAD_BITS)?;
            w.write_bit(g.semi)?;
            w.write(g.pellets as u32, GUN_PELLET_BITS)?;
            w.write(g.aim as u32, GUN_CONE_BITS)?;
            w.write(g.hip as u32, GUN_CONE_BITS)?;
            for p in g.recoil_pitch {
                w.write(p as u32, GUN_RECOIL_BITS)?;
            }
            for y in g.recoil_yaw {
                w.write(
                    (y as u16 as u32) & ((1 << GUN_RECOIL_BITS) - 1),
                    GUN_RECOIL_BITS,
                )?;
            }
            w.write(g.ads_recoil_pct as u32, 7)?;
            // v144: the cadence's remainder, the spread, the round.
            w.write(g.rate_sub as u32, 16)?;
            for c in [g.moving, g.per_shot, g.max] {
                w.write(c as u32, GUN_CONE_BITS)?;
            }
            w.write(g.recover_ticks as u32, GUN_BLOOM_TICK_BITS)?;
            w.write(g.delay_ticks as u32, GUN_BLOOM_TICK_BITS)?;
            w.write(g.pellet as u32, GUN_CONE_BITS)?;
            w.write(g.speed_mmpt as u32, 16)?;
            w.write(g.drop_mmpt2 as u32, GUN_DROP_BITS)?;
            w.write(g.mods as u32, 8)?;
        }
        // An attachment (v144), behind a presence bit.
        w.write_bit(row.attach.is_some())?;
        if let Some(m) = row.attach {
            w.write(m.bit as u32, MOD_BIT_W)?;
            w.write(m.group as u32, MOD_GROUP_W)?;
            for p in [m.aim_pct, m.hip_pct, m.recoil_pct] {
                w.write(p as u32, MOD_PCT_W)?;
            }
            w.write(m.zoom_pct as u32, MOD_ZOOM_W)?;
            w.write_bit(m.quiet)?;
            w.write_bit(m.laser)?;
            w.write_bit(m.light)?;
        }
    }
    Ok((w.finish(), count))
}

pub fn encode_event_weak_mark(
    cx: u16,
    cz: u16,
    mark8: u8,
    weak_hit: bool,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_WEAK_MARK)?;
    w.write(cx as u32, 16)?;
    w.write(cz as u32, 16)?;
    w.write(mark8 as u32, 8)?;
    w.write_bit(weak_hit)?;
    Ok(w.finish())
}

/// `jobs` is the dense live prefix of a player's queue (empty ⇒ "queue
/// cleared"). Refuses a job the wire's widths can't carry: a dead job
/// (`remaining == 0`), a remaining over u8, or a recipe outside the table.
pub fn encode_event_craft_q(
    jobs: &[CraftJob],
    eta_ticks: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if jobs.len() > CRAFT_QUEUE {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_CRAFT_Q)?;
    w.write(jobs.len() as u32, CRAFT_Q_COUNT_BITS)?;
    for j in jobs {
        if j.remaining == 0 || j.remaining > u8::MAX as u16 || j.recipe as usize >= MAX_RECIPES {
            return Err(WireError::Range);
        }
        w.write(j.recipe as u32, 8)?;
        w.write(j.remaining as u32, 8)?;
    }
    w.write(eta_ticks as u32, 16)?;
    Ok(w.finish())
}

pub fn encode_event_craft_done(
    item: u16,
    added: u16,
    dropped: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_CRAFT_DONE)?;
    w.write(item as u32, 16)?;
    w.write(added as u32, 16)?;
    w.write(dropped as u32, 16)?;
    Ok(w.finish())
}

pub fn encode_event_research(recipe: u16, cost: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if recipe as usize >= MAX_RECIPES {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RESEARCH)?;
    w.write(recipe as u32, 16)?;
    w.write(cost as u32, 16)?;
    Ok(w.finish())
}

pub fn encode_event_research_refused(reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if reason as u32 > sim_core::research::REFUSE_R_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RESEARCH_REFUSED)?;
    w.write(reason as u32, RESEARCH_REFUSE_BITS)?;
    Ok(w.finish())
}

/// One word of the blueprint mask: `word` 0 is recipes 0..64, 1 is 64..128.
pub fn encode_event_known(word: u8, bits: u64, buf: &mut [u8]) -> Result<usize, WireError> {
    if word as usize >= KNOWN_WORDS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_KNOWN)?;
    w.write(word as u32, KNOWN_WORD_BITS)?;
    // Two halves rather than a 64-bit write: `BitWriter::write` takes a
    // `u32`, and splitting here keeps the one place that knows the word is
    // wider than the writer's next to the one place that reassembles it.
    w.write((bits & 0xFFFF_FFFF) as u32, 32)?;
    w.write((bits >> 32) as u32, 32)?;
    Ok(w.finish())
}

/// Your own bags, whole (wire v42). An **empty list is legal and load-
/// bearing**: it is how a client is told it has no bag left to wake on,
/// which is the state the death screen changes shape for. Every other
/// batch encoder in this file refuses an empty body because emptiness
/// there means "nothing to say"; here it is the thing being said.
pub fn encode_event_bags(bags: &[BagAnchor], buf: &mut [u8]) -> Result<usize, WireError> {
    if bags.len() > BAG_CAP {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_BAGS)?;
    w.write(bags.len() as u32, BAGS_COUNT_BITS)?;
    for b in bags {
        if b.cx as usize >= MAX_BUILD_COORD
            || b.cz as usize >= MAX_BUILD_COORD
            || b.level as usize >= MAX_BUILD_SOCKETS
        {
            return Err(WireError::Range);
        }
        // `ready` and `wait_s` say one thing twice (`BagAnchor::wait_s`),
        // and a pair that disagrees is a sim bug, refused rather than sent.
        if b.ready != (b.wait_s == 0) {
            return Err(WireError::Range);
        }
        w.write(b.cx as u32, BUILD_CELL_BITS)?;
        w.write(b.cz as u32, BUILD_CELL_BITS)?;
        w.write(b.level as u32, BUILD_LEVEL_BITS)?;
        w.write_bit(b.ready)?;
        if !b.ready {
            w.write(b.wait_s as u32, 16)?;
        }
    }
    Ok(w.finish())
}

pub fn encode_event_craft_refused(reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if reason as u32 > sim_core::craft::REFUSE_CR_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CRAFT_REFUSED)?;
    w.write(reason as u32, REFUSE_CR_BITS)?;
    Ok(w.finish())
}

/// Encode up to `RECIPE_BATCH` baked recipe rows starting at `first`.
/// Returns the byte length and how many rows rode along. Row shapes the
/// bake refuses (zero ticks, zero output, too many inputs) refuse here
/// too — this encoder only ever sees baked tables.
pub fn encode_event_recipes(
    cc: &CraftContent,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = cc.recipe_count as usize;
    if total > MAX_RECIPES || first >= total {
        return Err(WireError::Range);
    }
    let count = RECIPE_BATCH.min(total - first);
    if cc.repair_pct > REPAIR_PCT_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RECIPES)?;
    w.write(total as u32, RECIPE_TOTAL_BITS)?;
    w.write(first as u32, RECIPE_TOTAL_BITS)?;
    w.write(count as u32, RECIPE_COUNT_BITS)?;
    // The item repair price (v157), the piece drip's width and ceiling.
    w.write(cc.repair_pct as u32, REPAIR_PCT_BITS)?;
    for def in cc.recipes[first..first + count].iter() {
        if def.ticks == 0
            || def.ticks >= (1 << RECIPE_TICKS_BITS)
            || def.out_count == 0
            || def.out_count > u8::MAX as u16
            || def.station > STATION_MAX
            || def.n_inputs == 0
            || def.n_inputs as usize > MAX_RECIPE_INPUTS
        {
            return Err(WireError::Range);
        }
        w.write(def.output as u32, 16)?;
        w.write(def.out_count as u32, 8)?;
        w.write(def.ticks, RECIPE_TICKS_BITS)?;
        w.write(def.station as u32, STATION_BITS)?;
        // One bit, and it has to cross: a client that did not know a
        // recipe was locked would offer it, take the press, and be told
        // "you have not learned this" by a server the player cannot see.
        // The craft panel greys it instead (research v0).
        w.write_bit(def.blueprint)?;
        // The world gate (wire v95, `sim_core::works`): the unlock code the
        // recipe waits on, so the panel can say which work must burn.
        if def.unlock as usize > sim_core::limits::MAX_UNLOCKS {
            return Err(WireError::Range);
        }
        w.write(def.unlock as u32, 6)?;
        w.write(def.n_inputs as u32, N_INPUTS_BITS)?;
        for &(item, per) in def.inputs.iter().take(def.n_inputs as usize) {
            w.write(item as u32, 16)?;
            w.write(per as u32, 16)?;
        }
    }
    Ok((w.finish(), count))
}

/// Encode up to `RESEARCH_BATCH` baked research rows starting at
/// `first` (tech tree v0) — `encode_event_recipes`' shape on the
/// research table. A recipe index rides 8 bits (`MAX_RECIPES` is 64);
/// `requires` rides the same width with `0xFF` as the wire's spelling of
/// [`sim_core::research::NO_RECIPE`], which no live recipe can reach.
pub fn encode_event_research_rows(
    rc: &sim_core::research::ResearchContent,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = rc.row_count as usize;
    if total > MAX_RESEARCH_ROWS || first >= total {
        return Err(WireError::Range);
    }
    let count = RESEARCH_BATCH.min(total - first);
    let mut w = begin(buf, SUB_RESEARCH_ROWS)?;
    w.write(total as u32, RESEARCH_TOTAL_BITS)?;
    w.write(first as u32, RESEARCH_TOTAL_BITS)?;
    w.write(count as u32, RESEARCH_COUNT_BITS)?;
    w.write(rc.coin as u32, 16)?;
    // The table's paper and its wait (v73). Sixteen bits each, the sim's
    // own widths: an item index and a `u16` of ticks. `NO_ITEM` crosses as
    // itself and means "no paper" on both sides.
    w.write(rc.blueprint as u32, 16)?;
    w.write(rc.table_ticks as u32, 16)?;
    for row in rc.rows[first..first + count].iter() {
        let requires_ok = row.requires == NO_RECIPE || (row.requires as usize) < MAX_RECIPES;
        if (row.recipe as usize) >= MAX_RECIPES || !requires_ok {
            return Err(WireError::Range);
        }
        w.write(row.item as u32, 16)?;
        w.write(row.recipe as u32, 8)?;
        w.write(row.cost as u32, 16)?;
        let req = if row.requires == NO_RECIPE {
            0xFF
        } else {
            row.requires as u32
        };
        w.write(req, 8)?;
    }
    Ok((w.finish(), count))
}

/// A signed value in `bits`, biased by half the width; `Range` past it.
pub(crate) fn write_signed(w: &mut BitWriter, v: i32, bits: u32) -> Result<(), WireError> {
    let half = 1i32 << (bits - 1);
    if v < -half || v >= half {
        return Err(WireError::Range);
    }
    w.write((v + half) as u32, bits)
}

pub(crate) fn read_signed(r: &mut BitReader, bits: u32) -> Result<i32, WireError> {
    Ok(r.read(bits)? as i32 - (1i32 << (bits - 1)))
}

/// A lattice footprint: its kind, its four coefficients and its direction.
pub(crate) fn write_sock(w: &mut BitWriter, s: &Sock) -> Result<(), WireError> {
    if s.dir as u32 >= 1 << SOCK_DIR_BITS || s.foot as u32 >= 1 << FOOT_BITS {
        return Err(WireError::Range);
    }
    w.write(s.foot as u32, FOOT_BITS)?;
    for v in [s.at.a, s.at.b, s.at.c, s.at.d] {
        write_signed(w, v, COEF_BITS)?;
    }
    w.write(s.dir as u32, SOCK_DIR_BITS)
}

/// [`write_sock`]'s twin; a footprint the lattice cannot hold is a forgery.
pub(crate) fn read_sock(r: &mut BitReader) -> Result<Sock, WireError> {
    let foot = r.read(FOOT_BITS)? as u8;
    let mut c = [0i32; 4];
    for v in c.iter_mut() {
        *v = read_signed(r, COEF_BITS)?;
    }
    let sock = Sock {
        foot,
        at: LPt::new(c[0], c[1], c[2], c[3]),
        dir: r.read(SOCK_DIR_BITS)? as u8,
    };
    if !sim_core::support::on_lattice(&sock) {
        return Err(WireError::Malformed);
    }
    Ok(sock)
}

/// One placed-piece record on the wire (`PIECE_REC_BITS` at most), shared
/// by the placed broadcast and the sync batches, with the frame of the
/// building it stands in (freeform W2, v134). A piece the grid names
/// crosses its grid address and the far end finds its footprint from the
/// frame (`sock::from_grid`); any other crosses its footprint and the far
/// end files it under the cell its middle stands in (`build::anchor_cell`)
/// — both what the shard's store holds, derived the way the store derives
/// them. Refuses anything outside the widths — this encoder only ever sees
/// sim records.
/// The facing bit is the soft side's (hard/soft v0, wire v39): the client
/// labels the side a player is looking at, so the bit rides every record
/// the way a door's open bit does.
fn write_piece_rec(w: &mut BitWriter, rec: &PieceRec, frame: &Frame) -> Result<(), WireError> {
    if rec.cx as usize >= MAX_BUILD_COORD
        || rec.cz as usize >= MAX_BUILD_COORD
        || rec.level as usize >= MAX_BUILD_SOCKETS
        || (rec.on_grid() && rec.loc > LOC_RISER_XLO)
        || rec.row as usize >= MAX_PIECE_DEFS
        || rec.facing > 1
        || rec.id >= sim_core::build::MAX_PIECE_ID
        || rec.bld as usize >= sim_core::limits::MAX_BUILDINGS
        || rec.sock.dir as u32 >= 1 << SOCK_DIR_BITS
        || rec.sock.foot as u32 >= 1 << FOOT_BITS
    {
        return Err(WireError::Range);
    }
    w.write(rec.id, PIECE_ID_BITS)?;
    w.write(rec.bld as u32, BUILDING_BITS)?;
    write_signed(w, frame.origin_cm.0, ORIGIN_CM_BITS)?;
    write_signed(w, frame.origin_cm.1, ORIGIN_CM_BITS)?;
    write_signed(w, frame.band, FRAME_BAND_BITS)?;
    w.write(frame.yaw as u32, 16)?;
    w.write_bit(rec.on_grid())?;
    if rec.on_grid() {
        w.write(rec.cx as u32, BUILD_CELL_BITS)?;
        w.write(rec.cz as u32, BUILD_CELL_BITS)?;
        w.write(rec.loc as u32, BUILD_LOC_BITS)?;
    } else {
        write_sock(w, &rec.sock)?;
    }
    w.write(rec.level as u32, BUILD_LEVEL_BITS)?;
    w.write(rec.row as u32, PIECE_ROW_BITS)?;
    w.write_bit(rec.facing != 0)?;
    // The damage band (wire v44). `dmg` is a wire field the store does not
    // maintain — `PieceRec::dmg` says so — so a caller that forgets to fill
    // it sends 0, which draws an untouched wall. `server::core` fills it at
    // the one place it builds these; `tests/protocol_golden.rs` §dmg holds
    // the round trip.
    w.write((rec.dmg & (DMG_BANDS - 1)) as u32, DMG_BAND_BITS)?;
    // The column's plate (build plate v1, wire v49), biased into
    // `PLATE_BITS`. Unlike `dmg` this IS sim state and the store maintains
    // it — a record that arrives with the wrong plate draws the whole base
    // on the wrong floor, which is why it rides every record rather than a
    // per-column lane: a column's plate arrives with its pieces and leaves
    // with its last one, so there is no third message to forget.
    w.write(
        (rec.plate as i32 + PLATE_BIAS).clamp(0, (1 << PLATE_BITS) - 1) as u32,
        PLATE_BITS,
    )?;
    // The exact hp (wire v102), which the store does maintain. The band
    // stays beside it — a renderer draws damage from the band without the
    // defs drip — and this is what the hammer prices a repair from
    // (`build::repair_quote`), where a band could only bound it. No new
    // secret: `StructHit` already tells the island `left` on every blow.
    w.write(rec.hp as u32, STRUCT_HP_BITS)?;
    Ok(())
}

fn read_piece_rec(r: &mut BitReader) -> Result<(PieceRec, Frame), WireError> {
    let id = r.read(PIECE_ID_BITS)?;
    let bld = r.read(BUILDING_BITS)? as u16;
    let origin = (
        read_signed(r, ORIGIN_CM_BITS)?,
        read_signed(r, ORIGIN_CM_BITS)?,
    );
    let band = read_signed(r, FRAME_BAND_BITS)?;
    let frame = Frame::new(origin, band, r.read(16)? as u16);
    let rec = if r.read_bit()? {
        let (cx, cz) = (
            r.read(BUILD_CELL_BITS)? as u16,
            r.read(BUILD_CELL_BITS)? as u16,
        );
        let loc = r.read(BUILD_LOC_BITS)? as u8;
        // A grid address names a footprint only in a frame on the grid.
        let sock = sim_core::build::grid_origin(&frame)
            .and_then(|(ox, oz)| sim_core::sock::from_grid(ox, oz, cx, cz, loc))
            .ok_or(WireError::Malformed)?;
        PieceRec {
            cx,
            cz,
            loc,
            sock,
            ..PieceRec::default()
        }
    } else {
        let sock = read_sock(r)?;
        let (cx, cz) = sim_core::build::anchor_cell(&frame, &sock);
        PieceRec {
            cx,
            cz,
            loc: LOC_NONE,
            sock,
            ..PieceRec::default()
        }
    };
    let rec = PieceRec {
        id,
        bld,
        level: r.read(BUILD_LEVEL_BITS)? as u8,
        row: r.read(PIECE_ROW_BITS)? as u8,
        ..rec
    };
    let rec = PieceRec {
        facing: r.read_bit()? as u8,
        // Every one of the eight values `DMG_BAND_BITS` can carry is legal,
        // so this needs no range check — the width is the check.
        dmg: r.read(DMG_BAND_BITS)? as u8,
        plate: (r.read(PLATE_BITS)? as i32 - PLATE_BIAS) as i8,
        hp: r.read(STRUCT_HP_BITS)? as u16,
        ..rec
    };
    // Coord/level/facing widths are exact; the row can be forged (the loc
    // and the footprint were checked where they were read).
    if rec.row as usize >= MAX_PIECE_DEFS {
        return Err(WireError::Malformed);
    }
    Ok((rec, frame))
}

pub fn encode_event_piece_placed(
    rec: &PieceRec,
    frame: &Frame,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_PIECE_PLACED)?;
    write_piece_rec(&mut w, rec, frame)?;
    Ok(w.finish())
}

/// A batch may be empty only with `reset` — the "your piece set is now
/// empty" resync message, same contract as the slot sync. Each record
/// rides with its building's frame.
pub fn encode_event_piece_sync(
    reset: bool,
    recs: &[(PieceRec, Frame)],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > PIECE_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_PIECE_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, PIECE_SYNC_COUNT_BITS)?;
    for (rec, frame) in recs {
        write_piece_rec(&mut w, rec, frame)?;
    }
    Ok(w.finish())
}

pub fn encode_event_build_refused(reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_BUILD_REFUSED)?;
    w.write(reason as u32, REFUSE_B_BITS)?;
    Ok(w.finish())
}

/// A piece bought back to full: the address, how much life the payment
/// restored, and what it stands at now.
///
/// `hp` rides along rather than being implied by "full", because a client
/// that has not received the piece-defs drip for this row does not know
/// what full is — the same reason `StructHit` sends `left` instead of a
/// delta alone. `healed == 0` is refused at both ends: the sim never
/// announces a repair that bought nothing, and a decoder that accepted one
/// would let a forged frame zero a client's hp mirror for free.
// Its mirror `encode_event_struct_hit` carries the same allow for the same
// reason: an address is four fields before any payload, and bundling them
// into a struct here would put a second definition of "an address" beside
// the one `PieceRec` already is.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_piece_repaired(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    row: u8,
    healed: u16,
    hp: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    // `encode_event_struct_hit`'s row-width rule, verbatim: a deployable
    // row is four bits and a piece row eight, so the bit that names the
    // store also sizes the field after it.
    let row_bits = if deploy {
        DEPLOY_ROW_BITS
    } else {
        PIECE_ROW_BITS
    };
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
        || (row as u32) >= (1 << row_bits)
        || healed == 0
        || hp == 0
        || healed > hp
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_PIECE_REPAIRED)?;
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(row as u32, row_bits)?;
    w.write(healed as u32, 16)?;
    w.write(hp as u32, 16)?;
    Ok(w.finish())
}

/// Encode a planted charge. `encode_event_piece_repaired`'s address
/// prologue verbatim — including the row-width rule the store bit selects
/// — with one 16-bit fuse where its two payload fields sit.
///
/// `fuse == 0` is refused at both ends for `healed == 0`'s reason: the sim
/// cannot announce a charge that blows the instant it is planted (the bake
/// refuses a zero fuse), so a zero on the wire is forged, and a client
/// that accepted one would draw a countdown that never counts.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_charge_placed(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    row: u8,
    fuse: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let row_bits = if deploy {
        DEPLOY_ROW_BITS
    } else {
        PIECE_ROW_BITS
    };
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
        || (row as u32) >= (1 << row_bits)
        || fuse == 0
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CHARGE_PLACED)?;
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(row as u32, row_bits)?;
    w.write(fuse as u32, 16)?;
    Ok(w.finish())
}

/// Encode up to `PIECE_DEFS_BATCH` baked piece rows starting at `first`.
/// Returns the byte length and how many rows rode along. Row shapes the
/// bake refuses (hp 0, too many costs) refuse here too.
pub fn encode_event_piece_defs(
    bc: &BuildContent,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = bc.piece_count as usize;
    if total > MAX_PIECE_DEFS || first >= total {
        return Err(WireError::Range);
    }
    let count = PIECE_DEFS_BATCH.min(total - first);
    let mut w = begin(buf, SUB_PIECE_DEFS)?;
    w.write(total as u32, PIECE_DEFS_TOTAL_BITS)?;
    w.write(first as u32, PIECE_DEFS_TOTAL_BITS)?;
    w.write(count as u32, PIECE_DEFS_COUNT_BITS)?;
    // The repair percent (wire v102), on every batch so no order of the
    // drip leaves a client holding rows and no price. With it and each
    // record's hp the hammer names a repair's exact cost; without it, all
    // it could say was "cost depends on damage". Zero is an unbaked table,
    // and a client quotes nothing for it, as `build::repair` refuses.
    if bc.repair_pct > REPAIR_PCT_MAX {
        return Err(WireError::Range);
    }
    w.write(bc.repair_pct as u32, REPAIR_PCT_BITS)?;
    for def in bc.pieces[first..first + count].iter() {
        // `SHAPE_TRI_FLOOR_FRAME` is the top code (circulation, wire v72).
        if def.shape > SHAPE_TRI_FLOOR_FRAME
            || def.material > MAT_METAL
            || def.hp == 0
            || def.n_costs == 0
            || def.n_costs as usize > MAX_PIECE_COSTS
        {
            return Err(WireError::Range);
        }
        w.write(def.shape as u32, SHAPE_BITS)?;
        w.write(def.material as u32, MATERIAL_BITS)?;
        w.write(def.hp as u32, 16)?;
        w.write(def.n_costs as u32, N_COSTS_BITS)?;
        for &(item, units) in def.costs.iter().take(def.n_costs as usize) {
            w.write(item as u32, 16)?;
            w.write(units as u32, 16)?;
        }
    }
    Ok((w.finish(), count))
}

/// One placed-deployable record on the wire (`DEPLOY_REC_BITS`), shared by
/// the placed broadcast and the sync batches — the address, the row, the
/// state bits, the damage band, since v102 the exact hp (v100's planter
/// beds left at v135: plants ride `SUB_PLANT`), and since wire v89 the **pose** (free
/// placement): the offset from the cell centre and the facing, a byte each,
/// so the client draws and collides the deployable where the sim placed it. Every width is exact, so only
/// sim-impossible addresses need refusing at encode. The trailing three
/// bits are open, locked and has-lock state. Open is the door's alone;
/// locked and has-lock ride for every lockable archetype — a door or a
/// box (`sim_core::deploy::lockable`) — and all three are 0 for the rest,
/// so they cost three bits and save a second lane for the join walk (a
/// client that walked in must see which doors stand open, and which
/// leaves stand locked or carry a keypad at all).
fn write_deploy_rec(w: &mut BitWriter, rec: &DeployRec) -> Result<(), WireError> {
    if rec.cx as usize >= MAX_BUILD_COORD
        || rec.cz as usize >= MAX_BUILD_COORD
        || rec.level as usize >= MAX_BUILD_SOCKETS
        // Every four-bit loc is a deploy address since v89: the two
        // straight edges hold inserts, the rest are body slots.
        || rec.loc > loc_max(true)
        || rec.row as usize >= MAX_DEPLOY_DEFS
    {
        return Err(WireError::Range);
    }
    w.write(rec.cx as u32, BUILD_CELL_BITS)?;
    w.write(rec.cz as u32, BUILD_CELL_BITS)?;
    w.write(rec.level as u32, BUILD_LEVEL_BITS)?;
    w.write(rec.loc as u32, BUILD_LOC_BITS)?;
    w.write(rec.row as u32, DEPLOY_ROW_BITS)?;
    w.write_bit(rec.open)?;
    w.write_bit(rec.locked)?;
    w.write_bit(rec.has_lock)?;
    // Key lock or code lock (v120).
    w.write_bit(rec.keyed)?;
    // The damage band (wire v44) — `write_piece_rec`'s note applies here.
    w.write((rec.dmg & (DMG_BANDS - 1)) as u32, DMG_BAND_BITS)?;
    // The pose (v89). Three whole bytes, so every value is a legal pose and
    // the width is the range check.
    w.write(rec.pose.ox as u8 as u32, 8)?;
    w.write(rec.pose.oz as u8 as u32, 8)?;
    w.write(rec.pose.yaw as u32, 8)?;
    // The exact hp (v102) — `write_piece_rec`'s note applies.
    w.write(rec.hp as u32, STRUCT_HP_BITS)?;
    // The skin it was placed in (v143), the ground item's shape.
    w.write_bit(rec.skin != 0)?;
    if rec.skin != 0 {
        w.write(rec.skin as u32, 16)?;
    }
    // **No plate here, deliberately** (build plate v1). A deployable stands
    // on a piece or on bare ground, and in the first case the piece record
    // for its own column already carries the plate — so a second copy on
    // this record would be a field two messages could disagree about, for a
    // column the renderer can look up in the mirror it already keeps
    // (`render/structures.rs` reads `ClientCore::cols`). The ordering hazard
    // that buys — a deploy arriving before its column's pieces — is closed
    // on the render side by treating the plate as redraw state, the way the
    // door's own open bit is.
    Ok(())
}

fn read_deploy_rec(r: &mut BitReader) -> Result<DeployRec, WireError> {
    let rec = DeployRec {
        cx: r.read(BUILD_CELL_BITS)? as u16,
        cz: r.read(BUILD_CELL_BITS)? as u16,
        level: r.read(BUILD_LEVEL_BITS)? as u8,
        loc: r.read(BUILD_LOC_BITS)? as u8,
        row: r.read(DEPLOY_ROW_BITS)? as u8,
        open: r.read_bit()?,
        locked: r.read_bit()?,
        has_lock: r.read_bit()?,
        keyed: r.read_bit()?,
        // Width is the range check — see `read_piece_rec`.
        dmg: r.read(DMG_BAND_BITS)? as u8,
        pose: sim_core::footprint::Pose {
            ox: r.read(8)? as u8 as i8,
            oz: r.read(8)? as u8 as i8,
            yaw: r.read(8)? as u8,
        },
        hp: r.read(STRUCT_HP_BITS)? as u16,
        skin: if r.read_bit()? { r.read(16)? as u16 } else { 0 },
        ..DeployRec::default()
    };
    // An insert hangs in its doorway at the centre pose; one that claims
    // to stand anywhere else is a record no sim wrote.
    if rec.loc > loc_max(true)
        || (sim_core::deploy::is_edge_loc(rec.loc) && rec.pose != sim_core::footprint::Pose::CENTRE)
    {
        return Err(WireError::Malformed);
    }
    Ok(rec)
}

pub fn encode_event_deploy_placed(rec: &DeployRec, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_DEPLOY_PLACED)?;
    write_deploy_rec(&mut w, rec)?;
    Ok(w.finish())
}

/// A batch may be empty only with `reset` — the same contract as the
/// piece sync.
pub fn encode_event_deploy_sync(
    reset: bool,
    recs: &[DeployRec],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > DEPLOY_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_DEPLOY_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, DEPLOY_SYNC_COUNT_BITS)?;
    for rec in recs {
        write_deploy_rec(&mut w, rec)?;
    }
    Ok(w.finish())
}

pub fn encode_event_deploy_refused(reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if reason as u32 > sim_core::deploy::REFUSE_D_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DEPLOY_REFUSED)?;
    w.write(reason as u32, REFUSE_D_BITS)?;
    Ok(w.finish())
}

/// Encode up to `DEPLOY_DEFS_BATCH` baked deployable rows starting at
/// `first`. Returns the byte length and how many rows rode along. Row
/// shapes the bake refuses (hp 0, out-of-range codes) refuse here too.
/// `heat_radius_cm` is the exposure table's fire reach
/// (`ExposureContent::heat_radius_cm`), which rides the header.
pub fn encode_event_deploy_defs(
    dc: &DeployContent,
    heat_radius_cm: u16,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = dc.def_count as usize;
    if total > MAX_DEPLOY_DEFS || first >= total {
        return Err(WireError::Range);
    }
    let count = DEPLOY_DEFS_BATCH.min(total - first);
    let mut w = begin(buf, SUB_DEPLOY_DEFS)?;
    w.write(total as u32, DEPLOY_DEFS_TOTAL_BITS)?;
    w.write(first as u32, DEPLOY_DEFS_TOTAL_BITS)?;
    w.write(count as u32, DEPLOY_DEFS_COUNT_BITS)?;
    // A fire's warmth reach (wire v102), on every batch for the repair
    // percent's reason. The rows say which deployables are fires and the
    // oven events which are lit; this is the one number of the warmth rule
    // a client did not hold, so its WET and COLD chips could confirm a roof
    // and never a fire (`NOW.md` §0wx item 3). Full width, every value
    // content can bake.
    w.write(heat_radius_cm as u32, 16)?;
    for def in dc.defs[first..first + count].iter() {
        if def.arch > ARCH_MAX || def.placement > PLACE_FRAME || def.hp == 0 {
            return Err(WireError::Range);
        }
        if def.n_costs as usize > MAX_DEPLOY_COSTS || def.matter > MATTER_MAX {
            return Err(WireError::Range);
        }
        w.write(def.arch as u32, ARCH_BITS)?;
        w.write(def.placement as u32, PLACEMENT_BITS)?;
        w.write(def.hp as u32, 16)?;
        // What it is made of, so a client says what a blow on it sounds
        // and looks like (wire v102; it guessed from the archetype before).
        w.write(def.matter as u32, MATTER_BITS)?;
        w.write(def.item as u32, 16)?;
        // The repair price, the same way `SUB_PIECE_DEFS` carries a
        // piece's. Without it a client can quote what a wall costs to mend
        // and not what a door costs, which is the half of the verb a raid
        // actually meets. Zero rows is legal and means unpriced.
        w.write(def.n_costs as u32, DEPLOY_COSTS_BITS)?;
        for &(item, units) in def.costs.iter().take(def.n_costs as usize) {
            w.write(item as u32, 16)?;
            w.write(units as u32, 16)?;
        }
    }
    Ok((w.finish(), count))
}

/// One landed raid swing: the address, what it took, and what is left.
/// `deploy` picks which store the address names.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_struct_hit(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    row: u8,
    damage: u16,
    left: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let row_bits = if deploy {
        DEPLOY_ROW_BITS
    } else {
        PIECE_ROW_BITS
    };
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
        || (row as u32) >= (1 << row_bits)
        || left == 0
    {
        // `left == 0` is out of range on purpose: a structure at zero hp
        // is a removal, and removals ride their own subtype.
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_STRUCT_HIT)?;
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(row as u32, row_bits)?;
    w.write(damage as u32, 16)?;
    w.write(left as u32, 16)?;
    Ok(w.finish())
}

/// A decay or raid removal at a grid address — `piece` picks which store.
pub fn encode_event_removed(
    piece: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
        || loc > loc_max(!piece)
    {
        return Err(WireError::Range);
    }
    let sub = if piece {
        SUB_PIECE_REMOVED
    } else {
        SUB_DEPLOY_REMOVED
    };
    let mut w = begin(buf, sub)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

/// The feed ack: `rows` are the hearth's live stock rows, aligned to the
/// baked upkeep-material list, each `(item, units, bill)` — `bill` is what
/// a day charges in that material for everything the hearth covers
/// (`sim_core::upkeep::bill`, per day since wire v89). Empty takes the reading
/// back: that hearth is no longer the client's.
pub fn encode_event_stock(
    cx: u16,
    cz: u16,
    level: u8,
    rows: &[(u16, u32, u32)],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if rows.len() > HEARTH_STOCK_ROWS {
        return Err(WireError::Cap);
    }
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_STOCK)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(rows.len() as u32, STOCK_COUNT_BITS)?;
    for &(item, units, bill) in rows {
        w.write(item as u32, 16)?;
        w.write(units, 32)?;
        w.write(bill, 32)?;
    }
    Ok(w.finish())
}

/// The door at the address is now `open` and `locked` (broadcast).
/// Absolute state, not a toggle: two of these crossing never leave a
/// client inverted, and one lane carries the whole door so a client never
/// holds half of it.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_door(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    open: bool,
    locked: bool,
    has_lock: bool,
    keyed: bool,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !door_addr_ok(cx, cz, level, loc) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DOOR)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write_bit(open)?;
    w.write_bit(locked)?;
    w.write_bit(has_lock)?;
    w.write_bit(keyed)?;
    Ok(w.finish())
}

/// The address every door-lane message shares. One predicate, because
/// three encoders refusing on three copies of the same four comparisons
/// is three chances for one of them to drift.
fn door_addr_ok(cx: u16, cz: u16, level: u8, loc: u8) -> bool {
    (cx as usize) < MAX_BUILD_COORD
        && (cz as usize) < MAX_BUILD_COORD
        && (level as usize) < MAX_BUILD_SOCKETS
        // A grid doorway's edge, or a doorway the grid cannot name, whose
        // address spells its id (freeform W4).
        && (loc <= LOC_EDGE_ZLO || loc == LOC_NONE)
}

/// Somebody knocked on the door at the address (broadcast, lock v1).
pub fn encode_event_knock(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    by: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !door_addr_ok(cx, cz, level, loc) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_KNOCK)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(by, 32)?;
    Ok(w.finish())
}

/// Width of a grant (`sim_core::lock::GRANT_*`): three values in two bits,
/// so the fourth is forgeable and the decoder refuses it.
const LOCK_GRANT_BITS: u32 = 2;
/// Width of the access op (`sim_core::deploy::ACCESS_OP_*`). **Widened
/// 3 → 4 in wire v29**: the hearth's three crew ops joined the lock's six
/// in one space, and three bits hold eight. Seven of the sixteen values
/// are now forgeable, so the decoder range-checks rather than trusting
/// the field.
///
/// **Declared here rather than beside its encoder in `lib.rs`**, which is
/// where the C→S action lane lives, and that is on purpose: the
/// wire-domain gate below reads *this file* for the widths it bounds, so a
/// width declared one module away would be a domain with no gate — which
/// is the exact 2026-08-05 shape that gate exists for.
pub(crate) const ACCESS_OP_BITS: u32 = 4;
/// Width of a four-digit code (0..=9999). A **magnitude**, not a domain —
/// the value is a number a player types, not a member of an enumeration —
/// so it is classified in `MAGNITUDES` below. Fourteen bits leave
/// 10 000..=16 383 forgeable, hence the decode-side check in `lib.rs`.
pub(crate) const LOCK_CODE_BITS: u32 = 14;

/// The lock at the address now remembers the recipient, at `grant`
/// (own-fact, lock v1).
pub fn encode_event_auth(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    grant: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !door_addr_ok(cx, cz, level, loc) || grant > sim_core::lock::GRANT_FULL {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_AUTH)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(grant as u32, LOCK_GRANT_BITS)?;
    Ok(w.finish())
}

/// The oven at the address is now `lit` (broadcast) — see
/// `EventMsg::Oven`. The `loc` is the oven's body slot (wire v89, free
/// placement): one cell can hold two fires, so the cell alone stopped
/// naming one.
pub fn encode_event_oven(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    lit: bool,
    by: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= MAX_BUILD_COORD
        || cz as usize >= MAX_BUILD_COORD
        || level as usize >= MAX_BUILD_SOCKETS
        || loc > loc_max(true)
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_OVEN)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write_bit(lit)?;
    w.write(by, 32)?;
    Ok(w.finish())
}

/// An arrow left a bow — the tracer's whole input (wire v33).
///
/// The angles ride as **16 and 8 bits, separately** — the same two widths
/// the input frame spends on its way in (`lib.rs`), so a shot goes back
/// out at exactly the precision it was aimed with. Deliberately not one
/// packed word: the sim packs them into `EV_SHOT.b` because a `SimEvent`
/// has only three fields to spend, and a packed word is where a swap of
/// the halves hides. The wire has room, so it unpacks them.
pub fn encode_event_shot(
    shooter: u32,
    yaw: u16,
    pitch: u8,
    pitch_fine: i8,
    speed_mmpt: u16,
    drop_mmpt2: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    // **This refusal narrowed at v54 rather than went away, and the
    // difference is the whole of the spare-bit reading.** It used to be
    // `speed_mmpt == 0`, on the argument that a round with no speed is not
    // a round and a zero would hang a tracer at the shooter's eye forever.
    // Zero speed now *means* something — an instantaneous shot, where the
    // second `u16` stops being a drop and becomes a reach in decimetres —
    // so the pattern that stayed nonsense is the one where both are zero:
    // a beam of no length, which is exactly as undrawable as the hanging
    // tracer was. `content::validate` refuses a weapon with no reach at the
    // door, so this is unreachable with anything shipped, which is what
    // lets it stay a hard refusal instead of a clamp.
    if shot_is_instant(speed_mmpt) && drop_mmpt2 == 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SHOT)?;
    w.write(shooter, 32)?;
    w.write(yaw as u32, 16)?;
    w.write(pitch as u32, 8)?;
    w.write(pitch_fine as u8 as u32, 8)?;
    w.write(speed_mmpt as u32, 16)?;
    w.write(drop_mmpt2 as u32, 16)?;
    Ok(w.finish())
}

/// Did this shot fly, or was it instantaneous?
///
/// **The v54 spare-bit reading, in one place so its three readers cannot
/// disagree about it.** `EventMsg::Shot` covers both kinds of ranged
/// weapon, and everything that separates them is this predicate: a
/// projectile cannot leave a muzzle at rest, so a zero muzzle speed is the
/// sim saying *there was no flight*, and `drop_mmpt2` stops being a drop
/// and becomes a reach in decimetres.
///
/// Three callers, and the point of naming it is that they are in three
/// crates: the encoder's range check here, `render/tracer.rs` (which must
/// not fly it — a zero velocity is a streak that hangs at the muzzle for
/// four seconds and burns one of sixteen slots), and `render/audio.rs`
/// (which picks the gunshot cue over the bowshot by it, since no item
/// crosses the wire). A `== 0` written out at each of those is three
/// chances to write `!= 0`.
pub fn shot_is_instant(speed_mmpt: u16) -> bool {
    speed_mmpt == 0
}

/// Did this shot fly as a **bullet** — a firearm round with travel time and
/// drop (`sim_core::bullet`) — rather than as an arrow? The second `u16`
/// then carries `world::SHOT_BULLET`, the reach and the drop
/// (`world::shot_bullet_c`), where an arrow's is its drop alone.
pub fn shot_is_bullet(speed_mmpt: u16, low: u16) -> bool {
    !shot_is_instant(speed_mmpt) && u32::from(low) & sim_core::world::SHOT_BULLET != 0
}

/// A gunshot of either kind — instant or a bullet — as opposed to an arrow:
/// what the mixer picks the gunshot cue by and the arrow tracer skips.
pub fn shot_is_gun(speed_mmpt: u16, low: u16) -> bool {
    shot_is_instant(speed_mmpt) || shot_is_bullet(speed_mmpt, low)
}

/// A bullet's drop, mm/tick², out of its shot's second `u16`.
pub fn bullet_drop(low: u16) -> u16 {
    low & ((1 << sim_core::world::SHOT_DROP_BITS) - 1)
}

/// A bullet's reach, millimetres, out of its shot's second `u16`.
pub fn bullet_reach_mm(low: u16) -> u32 {
    use sim_core::world::{SHOT_DROP_BITS, SHOT_REACH_BITS, SHOT_REACH_UNIT_MM};
    ((u32::from(low) >> SHOT_DROP_BITS) & ((1 << SHOT_REACH_BITS) - 1)) * SHOT_REACH_UNIT_MM
}

/// Was this bullet fired from a silenced gun (`world::SHOT_QUIET`)? Heard
/// at a bow's radius and drawn with no flash.
pub fn shot_is_quiet(speed_mmpt: u16, low: u16) -> bool {
    shot_is_bullet(speed_mmpt, low) && u32::from(low) & sim_core::world::SHOT_QUIET != 0
}

/// Where an arrow stopped: a point in the entity lane's quanta and what
/// kind of surface it met (`SUB_IMPACT`).
///
/// **The window check is `write_bag`'s, verbatim and deliberately.** These
/// are the same quanta a body's position crosses in, so "is this point on
/// the island" has one answer here and there is no reason for this
/// encoder to hold a second. A stop point outside the window is the sim
/// surfacing a bug — refused, not wrapped into somebody's base.
///
/// A `surf` past [`SURF_KINDS`] is refused for the reason the field is two
/// bits wide at all: a fourth kind that truncated would decode as a live
/// one and paint bark on open ground, which is the quiet half of wire
/// drift rather than the loud half.
pub fn encode_event_impact(
    qx: i32,
    qy: i32,
    qz: i32,
    surf: u8,
    kind: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !(0..(1i64 << POS_XZ_BITS)).contains(&(qx as i64))
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(qz as i64))
        || !(0..(1i64 << POS_Y_BITS)).contains(&(qy as i64 + POS_Y_BIAS as i64))
        || surf as u32 >= SURF_KINDS
        || kind as u32 >= IMPACT_KINDS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_IMPACT)?;
    w.write(qx as u32, POS_XZ_BITS)?;
    w.write((qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
    w.write(qz as u32, POS_XZ_BITS)?;
    w.write(surf as u32, SURF_BITS)?;
    w.write(kind as u32, IMPACT_KIND_BITS)?;
    Ok(w.finish())
}

/// One swing, as the wire carries it: who. Thirty-two bits, the same width
/// `Shot` spends on its shooter, because an entity id is an entity id and a
/// narrower field here would be a second opinion about how many bodies
/// there can be.
pub fn encode_event_swing(swinger: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_SWING)?;
    w.write(swinger, 32)?;
    Ok(w.finish())
}

/// A pack animal's howl. Refuses an id that is not a roster id — a howl
/// from a player would be a sim bug, and the wire never clamps one.
pub fn encode_event_howl(mob: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if sim_core::mob::slot_of_id(mob).is_none() {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_HOWL)?;
    w.write(mob, 32)?;
    Ok(w.finish())
}

/// Encode up to `SKIN_BATCH` skin rows starting at `first`. Returns the
/// length and how many rows went, the item catalog's drip shape.
pub fn encode_event_skins(
    catalog: &SkinCatalog,
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = catalog.count as usize;
    if total > sim_core::limits::MAX_SKINS || first >= total {
        return Err(WireError::Range);
    }
    let count = SKIN_BATCH.min(total - first);
    let mut w = begin(buf, SUB_SKINS)?;
    w.write(total as u32, SKIN_TOTAL_BITS)?;
    w.write(first as u32, SKIN_TOTAL_BITS)?;
    w.write(count as u32, SKIN_COUNT_BITS)?;
    for idx in first..first + count {
        let row = catalog.rows[idx];
        let name = catalog.name(idx);
        if !row.coherent() || name.is_empty() || name.len() > MAX_ITEM_NAME_BYTES {
            return Err(WireError::Range);
        }
        w.write(row.catalog as u32, 16)?;
        w.write(row.covers as u32, 16)?;
        for c in row.tint {
            w.write(c as u32, 8)?;
        }
        w.write(row.coin as u32, COIN_BITS)?;
        if row.coin != COIN_NONE {
            w.write(row.price, 32)?;
        }
        w.write(row.painted() as u32, 1)?;
        if row.painted() {
            for b in row.texture {
                w.write(b as u32, 8)?;
            }
        }
        w.write(row.unlock as u32, 1)?;
        w.write(name.len() as u32, NAME_LEN_BITS)?;
        for &b in name {
            w.write(b as u32, 8)?;
        }
    }
    Ok((w.finish(), count))
}

/// Encode up to `VEND_BATCH` vendor offers starting at `first`. `names`
/// is each vendor's name, kiosk order; a vendor's first offer carries it.
pub fn encode_event_vend_offers(
    vc: &sim_core::vend::VendContent,
    names: &[&[u8]],
    first: usize,
    buf: &mut [u8],
) -> Result<(usize, usize), WireError> {
    let total = vc.count as usize;
    if total > sim_core::limits::MAX_VEND_OFFERS || first >= total {
        return Err(WireError::Range);
    }
    let count = VEND_BATCH.min(total - first);
    let mut w = begin(buf, SUB_VEND_OFFERS)?;
    w.write(total as u32, 7)?;
    w.write(first as u32, 7)?;
    w.write(count as u32, 4)?;
    for idx in first..first + count {
        let o = vc.offers[idx];
        w.write(o.vendor as u32, 3)?;
        w.write(o.pay as u32, 16)?;
        w.write(o.pay_n as u32, 16)?;
        w.write(o.get as u32, 16)?;
        w.write(o.get_n as u32, 16)?;
        if o.unlock as usize > sim_core::limits::MAX_UNLOCKS {
            return Err(WireError::Range);
        }
        w.write(o.unlock as u32, 6)?;
        let lead = idx == 0 || vc.offers[idx - 1].vendor != o.vendor;
        let name: &[u8] = if lead {
            names.get(o.vendor as usize).copied().unwrap_or(&[])
        } else {
            &[]
        };
        if name.len() > VENDOR_NAME_BYTES {
            return Err(WireError::Range);
        }
        w.write(name.len() as u32, 5)?;
        for &b in name {
            w.write(b as u32, 8)?;
        }
    }
    Ok((w.finish(), count))
}

/// Your trade went through.
pub fn encode_event_vend(offer: u8, times: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if times == 0 || times > sim_core::vend::VEND_TIMES_MAX || offer as usize >= 128 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_VEND)?;
    w.write(offer as u32, 7)?;
    w.write(times as u32, 5)?;
    Ok(w.finish())
}

/// Your trade was refused.
pub fn encode_event_vend_refused(code: u8, offer: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if code == 0 || code as u32 > sim_core::vend::REFUSE_V_MAX || offer as usize >= 128 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_VEND_REFUSED)?;
    w.write(code as u32, 3)?;
    w.write(offer as u32, 7)?;
    Ok(w.finish())
}

/// The doors open now: the card doors, and the lab's (wire v158,
/// `sim_core::lab::DOOR_BITS`).
pub fn encode_event_card_doors(bits: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if bits as u32 >= 1 << sim_core::lab::DOOR_BITS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CARD_DOORS)?;
    w.write(bits as u32, sim_core::lab::DOOR_BITS as u32)?;
    Ok(w.finish())
}

/// Until when you are hostile (wire v89).
pub fn encode_event_hostile(until: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_HOSTILE)?;
    w.write(until, 32)?;
    Ok(w.finish())
}

/// Whose ground the receiver stands on — see `EventMsg::Claim`.
pub fn encode_event_claim(yours: bool, blocked: bool, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_CLAIM)?;
    w.write_bit(yours)?;
    w.write_bit(blocked)?;
    Ok(w.finish())
}

/// Width of a gun's index among the town's sentries and then the players'
/// turrets (v143; the sentries alone were 2 bits, so a turret's lock never
/// left the shard).
const SENTRY_BITS: u32 = 7;
const LOCK_GUNS: usize = sim_core::sentry::SENTRIES + sim_core::limits::MAX_TURRETS;
const _: () = assert!(LOCK_GUNS <= 1 << SENTRY_BITS);

/// A town sentry or a player's turret locked on to a player (wire v92,
/// turrets v143): the gun travels as its index among the sentries, then
/// the turrets, never as a free roster id.
pub fn encode_event_sentry_lock(
    sentry: u32,
    target: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let Some(slot) = sim_core::mob::slot_of_id(sentry) else {
        return Err(WireError::Range);
    };
    let k = if sim_core::sentry::is_sentry_slot(slot) {
        slot - sim_core::sentry::SENTRY_SLOT0
    } else if sim_core::turret::is_turret_slot(slot) {
        sim_core::sentry::SENTRIES + slot - sim_core::turret::TURRET_SLOT0
    } else {
        return Err(WireError::Range);
    };
    let mut w = begin(buf, SUB_SENTRY_LOCK)?;
    w.write(k as u32, SENTRY_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

/// THE GATE's respawn point, as the owner should see it (wire v92).
pub fn encode_event_gate_spawn(ready_at: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_GATE_SPAWN)?;
    w.write(ready_at, 32)?;
    Ok(w.finish())
}

/// What a [`SUB_HEARD`] says a body did. A magazine filled from the pack.
pub const DEED_RELOAD: u8 = 0;
/// Something eaten or a wound dressed; the item says which.
pub const DEED_MEAL: u8 = 1;
/// A drink.
pub const DEED_DRINK: u8 = 2;
/// A lock or a hearth took a code.
pub const DEED_KEYPAD: u8 = 3;
/// A box or a crate opened.
pub const DEED_OPEN_BOX: u8 = 4;
/// A backpack on the ground opened.
pub const DEED_OPEN_BAG: u8 = 5;
/// A bow drawn: the aim going down with a draw weapon in hand.
pub const DEED_DRAW: u8 = 6;
/// The last deed the wire knows; a higher one is refused at both ends.
pub const DEED_MAX: u8 = DEED_DRAW;
const DEED_BITS: u32 = 3;
const _: () = assert!((DEED_MAX as u32) < (1 << DEED_BITS));

/// Somebody's hands, heard: the body, the deed, and the item a meal was
/// (any other deed sends `u16::MAX`). Refuses a deed past [`DEED_MAX`].
pub fn encode_event_heard(
    body: u32,
    deed: u8,
    item: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if deed > DEED_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_HEARD)?;
    w.write(body, 32)?;
    w.write(deed as u32, DEED_BITS)?;
    w.write(item as u32, 16)?;
    Ok(w.finish())
}

/// A [`SUB_REPORT`]'s gunshot.
pub const REPORT_GUN: u8 = 0;
/// A [`SUB_REPORT`]'s blast.
pub const REPORT_BLAST: u8 = 1;
/// The last report kind the wire knows; a higher one is refused at both ends.
pub const REPORT_MAX: u8 = REPORT_BLAST;
const REPORT_BITS: u32 = 2;
const REPORT_XZ_BITS: u32 = 13;
const REPORT_Y_BITS: u32 = 10;
/// `y` rides biased: −128..=895 m.
const REPORT_Y_BIAS: i32 = 128;
const _: () = assert!((REPORT_MAX as u32) < (1 << REPORT_BITS));
const _: () = assert!(sim_core::terrain::ISLAND_SIZE as u32 <= (1 << REPORT_XZ_BITS));

/// A far gunshot or blast at `(x, y, z)` metres. Refuses a kind past
/// [`REPORT_MAX`] and a place the fields cannot carry.
pub fn encode_event_report(
    kind: u8,
    x: u16,
    y: i16,
    z: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let yb = y as i32 + REPORT_Y_BIAS;
    if kind > REPORT_MAX
        || x as u32 >= 1 << REPORT_XZ_BITS
        || z as u32 >= 1 << REPORT_XZ_BITS
        || !(0..1 << REPORT_Y_BITS).contains(&yb)
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_REPORT)?;
    w.write(kind as u32, REPORT_BITS)?;
    w.write(x as u32, REPORT_XZ_BITS)?;
    w.write(yb as u32, REPORT_Y_BITS)?;
    w.write(z as u32, REPORT_XZ_BITS)?;
    Ok(w.finish())
}

/// Which arrow your bow looses — see `EventMsg::Ammo`.
pub fn encode_event_ammo(weapon: u16, round: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_AMMO)?;
    w.write(weapon as u32, 16)?;
    w.write(round as u32, 16)?;
    Ok(w.finish())
}

/// A fire burning on the ground — see `EventMsg::Fire`. Refuses a point off
/// the wire's windows, as `encode_event_impact` does.
pub fn encode_event_fire(
    qx: i32,
    qy: i32,
    qz: i32,
    until: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !(0..(1i64 << POS_XZ_BITS)).contains(&(qx as i64))
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(qz as i64))
        || !(0..(1i64 << POS_Y_BITS)).contains(&(qy as i64 + POS_Y_BIAS as i64))
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_FIRE)?;
    w.write(qx as u32, POS_XZ_BITS)?;
    w.write((qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
    w.write(qz as u32, POS_XZ_BITS)?;
    w.write(until, 32)?;
    Ok(w.finish())
}

/// Work `k`'s definition, with its name and its unlocks' names.
pub fn encode_event_work_def(
    wc: &sim_core::works::WorksContent,
    k: usize,
    name: &[u8],
    floor_name: &[u8],
    ceiling_name: &[u8],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let Some(d) = wc.get(k) else {
        return Err(WireError::Range);
    };
    if name.len() > WORK_NAME_BYTES
        || floor_name.len() > UNLOCK_NAME_BYTES
        || ceiling_name.len() > UNLOCK_NAME_BYTES
        || d.spot.site > sim_core::spot::SITE_MAX
        || d.act > 7
        || d.opens_at > u32::MAX as u64
        || d.fallback_at > u32::MAX as u64
        || d.countdown > u32::MAX as u64
        || d.floor as usize > sim_core::limits::MAX_UNLOCKS
        || d.ceiling as usize > sim_core::limits::MAX_UNLOCKS
        || d.fuel_max >= 1 << 20
        || d.burn_per_hour >= 1 << 20
        || d.n_inputs as usize > sim_core::limits::MAX_WORK_INPUTS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WORK_DEF)?;
    w.write(wc.count as u32, 4)?;
    w.write(k as u32, 3)?;
    w.write(d.spot.site as u32, 4)?;
    w.write(d.spot.nth as u32, 8)?;
    w.write(d.spot.x_cm as u16 as u32, 16)?;
    w.write(d.spot.y_cm as u16 as u32, 16)?;
    w.write(d.spot.z_cm as u16 as u32, 16)?;
    w.write(d.act as u32, 3)?;
    w.write(d.opens_at as u32, 32)?;
    w.write(d.fallback_at as u32, 32)?;
    w.write(d.countdown as u32, 32)?;
    w.write(d.ends as u32, 1)?;
    w.write(d.floor as u32, 6)?;
    w.write(d.ceiling as u32, 6)?;
    w.write(d.fuel as u32, 16)?;
    w.write(d.fuel_max, 20)?;
    w.write(d.burn_per_hour, 20)?;
    w.write(d.n_inputs as u32, 3)?;
    for i in d.inputs.iter().take(d.n_inputs as usize) {
        if i.need >= 1 << 24 {
            return Err(WireError::Range);
        }
        w.write(i.item as u32, 16)?;
        w.write(i.need, 24)?;
    }
    for text in [name, floor_name, ceiling_name] {
        w.write(text.len() as u32, 5)?;
        for &b in text {
            w.write(b as u32, 8)?;
        }
    }
    // What its ceiling does while it burns (wire v132): the first effect on
    // that unlock, so a terminal can say "furnaces smelt 2x as fast" rather
    // than the unlock's bare name.
    let boost = wc
        .effects
        .iter()
        .take(wc.n_effects as usize)
        .find(|e| d.ceiling != sim_core::works::NO_UNLOCK && e.unlock == d.ceiling);
    w.write(boost.is_some() as u32, 1)?;
    if let Some(e) = boost {
        if e.knob > sim_core::works::KNOB_MAX || e.pct as u32 >= 1 << BOOST_PCT_BITS {
            return Err(WireError::Range);
        }
        w.write(e.knob as u32, BOOST_KNOB_BITS)?;
        w.write(e.pct as u32, BOOST_PCT_BITS)?;
    }
    let every = if k == wc.convoy_work as usize && wc.convoy_carriers > 0 {
        u32::try_from(wc.convoy_every).map_err(|_| WireError::Range)?
    } else {
        0
    };
    w.write((every > 0) as u32, 1)?;
    if every > 0 {
        w.write(every, 32)?;
    }
    Ok(w.finish())
}

/// Widths of a work's boost (`EventMsg::WorkDef::boost_knob`).
const BOOST_KNOB_BITS: u32 = 3;
const BOOST_PCT_BITS: u32 = 11;
const _: () = assert!((sim_core::works::KNOB_MAX as u32) < 1 << BOOST_KNOB_BITS);
/// `EventMsg::WorkDef::boost_knob` for a work whose ceiling turns nothing.
pub const NO_BOOST: u8 = 0xFF;

/// Work `index`'s state, as the receiver sees it.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_work_state(
    index: u8,
    work: &sim_core::works::Work,
    n_inputs: u8,
    mine: u32,
    unlocks: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if index as usize >= sim_core::limits::MAX_WORKS
        || work.state > sim_core::works::WORK_STATE_MAX
        || n_inputs as usize > sim_core::limits::MAX_WORK_INPUTS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WORK_STATE)?;
    w.write(index as u32, 3)?;
    w.write(work.state as u32, 2)?;
    // Counting down (wire v156): the tick it lights.
    if work.state == sim_core::works::WORK_COUNTDOWN {
        w.write(work.lit_at.min(u32::MAX as u64) as u32, 32)?;
    }
    w.write(work.fuel.min((1 << 20) - 1), 20)?;
    w.write(n_inputs as u32, 3)?;
    for g in work.got.iter().take(n_inputs as usize) {
        w.write((*g).min((1 << 24) - 1), 24)?;
    }
    w.write(mine.min((1 << 20) - 1), 20)?;
    w.write(unlocks, 32)?;
    Ok(w.finish())
}

/// A work changed.
pub fn encode_event_work(index: u8, what: u8, by: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if index as usize >= sim_core::limits::MAX_WORKS
        || what == 0
        || what as u32 > sim_core::works::WORK_EV_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WORK)?;
    w.write(index as u32, 3)?;
    w.write(what as u32, 3)?;
    w.write(by, 32)?;
    Ok(w.finish())
}

/// Your arc verb was refused.
pub fn encode_event_arc_refused(
    code: u8,
    op: u8,
    target: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if code == 0 || code as u32 > sim_core::works::REFUSE_A_MAX || op >= 16 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ARC_REFUSED)?;
    w.write(code as u32, 4)?;
    w.write(op as u32, 4)?;
    w.write(target as u32, 8)?;
    Ok(w.finish())
}

/// Arc object `index` of `total` of `kind`: where it stands and what it is
/// called; `topics` for a speaker, with `offers` saying which are gifts (a
/// topic past the end of `offers` is plain), `(dials, values)` for a
/// mechanism.
#[allow(clippy::too_many_arguments)]
pub fn encode_event_arc_place(
    kind: u8,
    index: u8,
    total: u8,
    spot: &sim_core::spot::Spot,
    name: &[u8],
    topics: &[&[u8]],
    offers: &[TopicOffer],
    dials: u8,
    values: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if kind > ARC_MECH
        || index >= 32
        || total > 32
        || spot.site > sim_core::spot::SITE_MAX
        || name.len() > ARC_NAME_BYTES
        || topics.len() > sim_core::lore::MAX_TOPICS
        || topics.iter().any(|t| t.len() > ARC_NAME_BYTES)
        || offers.len() > topics.len()
        || offers.iter().any(|o| {
            o.n as usize > sim_core::lore::MAX_GIFT_ROWS || (!o.gift && *o != TopicOffer::default())
        })
        || dials as usize > sim_core::limits::MAX_DIALS
        || values > sim_core::mech::MAX_VALUES
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ARC_PLACE)?;
    w.write(kind as u32, 2)?;
    w.write(index as u32, 5)?;
    w.write(total as u32, 6)?;
    w.write(spot.site as u32, 4)?;
    w.write(spot.nth as u32, 8)?;
    w.write(spot.x_cm as u16 as u32, 16)?;
    w.write(spot.y_cm as u16 as u32, 16)?;
    w.write(spot.z_cm as u16 as u32, 16)?;
    w.write(name.len() as u32, 5)?;
    for &b in name {
        w.write(b as u32, 8)?;
    }
    match kind {
        ARC_SPEAKER => {
            w.write(topics.len() as u32, 3)?;
            for (i, t) in topics.iter().enumerate() {
                w.write(t.len() as u32, 5)?;
                for &b in *t {
                    w.write(b as u32, 8)?;
                }
                let o = offers.get(i).copied().unwrap_or_default();
                w.write(o.gift as u32, 1)?;
                if o.gift {
                    w.write(o.n as u32, 3)?;
                    for &c in o.catalogs() {
                        w.write(c as u32, 16)?;
                    }
                    w.write(o.count as u32, 16)?;
                    if o.count > 0 {
                        w.write(o.item as u32, 16)?;
                    }
                }
            }
        }
        ARC_MECH => {
            w.write(dials as u32, 3)?;
            w.write(values as u32, 4)?;
        }
        _ => {}
    }
    Ok(w.finish())
}

/// What a speaker said, or what a stone holds — to the one who asked; and
/// what asking a gift topic came to (`ARC_GIFT_*`).
pub fn encode_event_arc_text(
    kind: u8,
    index: u8,
    topic: u8,
    gift: u8,
    text: &[u8],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if kind > ARC_MECH
        || index >= 32
        || topic >= 8
        || gift > ARC_GIFT_WAITING
        || text.len() > ARC_TEXT_BYTES
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ARC_TEXT)?;
    w.write(kind as u32, 2)?;
    w.write(index as u32, 5)?;
    w.write(topic as u32, 3)?;
    w.write(gift as u32, 3)?;
    w.write(text.len() as u32, 9)?;
    for &b in text {
        w.write(b as u32, 8)?;
    }
    Ok(w.finish())
}

/// A mechanism's dials.
pub fn encode_event_arc_dials(
    mech: u8,
    dials: &[u8],
    resting: bool,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if mech as usize >= sim_core::limits::MAX_MECHS
        || dials.len() > sim_core::limits::MAX_DIALS
        || dials.iter().any(|&d| d >= 16)
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ARC_DIALS)?;
    w.write(mech as u32, 3)?;
    w.write(dials.len() as u32, 3)?;
    for &d in dials {
        w.write(d as u32, 4)?;
    }
    w.write_bit(resting)?;
    Ok(w.finish())
}

/// The glyphs you read.
pub fn encode_event_glyphs(mask: u64, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_GLYPHS)?;
    w.write(mask as u32, 32)?;
    w.write((mask >> 32) as u32, 32)?;
    Ok(w.finish())
}

/// A mechanism was solved.
pub fn encode_event_mech_solved(mech: u8, by: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if mech as usize >= sim_core::limits::MAX_MECHS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_MECH_SOLVED)?;
    w.write(mech as u32, 3)?;
    w.write(by, 32)?;
    Ok(w.finish())
}

/// What player `id` wears ([`EventMsg::Worn`]). Never an animal's.
///
/// Each slot is its item, then (v102) a bit and, when set, the piece's
/// skin — `WireGItem`'s optional-field shape, so an unskinned outfit costs
/// one bit a slot. A skin on an empty slot is a picture of nothing.
pub fn encode_event_worn(
    id: u32,
    items: &[u16; WEAR_SLOTS],
    skins: &[u16; WEAR_SLOTS],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if id & sim_core::limits::MOB_ID_TAG != 0
        || items
            .iter()
            .zip(skins)
            .any(|(&i, &s)| i == sim_core::gather::NO_ITEM && s != 0)
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WORN)?;
    w.write(id, 32)?;
    for (&item, &skin) in items.iter().zip(skins) {
        w.write(item as u32, 16)?;
        w.write_bit(skin != 0)?;
        if skin != 0 {
            w.write(skin as u32, 16)?;
        }
    }
    Ok(w.finish())
}

/// The ancients' alphabet.
pub fn encode_event_alphabet(text: &[u8], buf: &mut [u8]) -> Result<usize, WireError> {
    if text.len() > sim_core::limits::MAX_GLYPHS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ALPHABET)?;
    w.write(text.len() as u32, 7)?;
    for &b in text {
        w.write(b as u32, 8)?;
    }
    Ok(w.finish())
}

/// Your swipe was refused.
pub fn encode_event_swipe_refused(code: u8, door: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if code == 0
        || code as u32 > sim_core::monument::REFUSE_S_MAX
        || door as usize >= sim_core::monument::CARD_DOORS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SWIPE_REFUSED)?;
    w.write(code as u32, 2)?;
    w.write(door as u32, 2)?;
    Ok(w.finish())
}

/// The owner's skin set, every word of it.
pub fn encode_event_skins_owned(
    owned: &sim_core::skin::SkinSet,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_SKINS_OWNED)?;
    for word in owned.0 {
        w.write(word as u32, 32)?;
        w.write((word >> 32) as u32, 32)?;
    }
    Ok(w.finish())
}

/// The attacker's hitmarker: `damage` landed on `victim`.
/// One standing backpack as the wire carries it: identity and where it
/// is, nothing else. Owner, expiry and contents stay sim-side — the
/// client needs to draw it and reach for it, and knowing whose it was or
/// how long it has left would be information the sim never promised.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireBag {
    pub id: u32,
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    /// What the bag looks like (wire v84): [`BAG_KIND_PACK`] for a
    /// player's or a box's, `1 + species` for a killed animal's, which
    /// the client draws as the carcass lying where it fell, or
    /// [`BAG_KIND_BODY`] for a player's corpse (v110). Derived from the
    /// bag's owner (an animal's is its tagged roster id), so the sim stores
    /// nothing new and the owner itself still never crosses.
    pub kind: u8,
}

/// A backpack's look: a pack.
pub const BAG_KIND_PACK: u8 = 0;
/// A player's corpse (`backpack::CORPSE_OWNER`, v110): drawn as a fallen
/// body, butchered like a carcass. Its "species" is `MOB_KINDS`, one past
/// the animals.
pub const BAG_KIND_BODY: u8 = 1 + sim_core::mob::MOB_KINDS as u8;
/// An opened crate the island was told about (`backpack::SUPPLY_OWNER`,
/// v159): anyone's, take-only, and no animal.
pub const BAG_KIND_CRATE: u8 = BAG_KIND_BODY + 1;
/// The width of [`WireBag::kind`]: a pack, one kind per species, the body
/// and the crate.
const BAG_KIND_BITS: u32 = 4;
const _: () = assert!(
    (BAG_KIND_CRATE as u32) < (1 << BAG_KIND_BITS),
    "a new species no longer fits BAG_KIND_BITS — widen it, bump PROTO_VER \
     and regenerate the goldens in this same commit (CLAUDE.md wall 6)"
);

impl WireBag {
    /// The sim's record, narrowed to what crosses.
    pub fn of(b: &BackpackRec) -> Self {
        Self {
            id: b.id,
            qx: b.qx,
            qy: b.qy,
            qz: b.qz,
            kind: if b.owner == sim_core::backpack::CORPSE_OWNER {
                BAG_KIND_BODY
            } else if b.owner == sim_core::backpack::SUPPLY_OWNER {
                BAG_KIND_CRATE
            } else {
                sim_core::mob::slot_of_id(b.owner)
                    .map_or(BAG_KIND_PACK, |slot| 1 + sim_core::mob::kind_of(slot))
            },
        }
    }

    /// The species of the animal this bag is the carcass of, if any —
    /// `MOB_KINDS` for a player's corpse ([`Self::is_body`]). A pack and a
    /// crate are nobody's body.
    pub fn species(&self) -> Option<u8> {
        self.kind.checked_sub(1).filter(|_| !self.is_crate())
    }

    /// A supply crate ([`BAG_KIND_CRATE`]).
    pub fn is_crate(&self) -> bool {
        self.kind == BAG_KIND_CRATE
    }

    /// A player's corpse ([`BAG_KIND_BODY`]).
    pub fn is_body(&self) -> bool {
        self.kind == BAG_KIND_BODY
    }
}

/// One of the island's announced things (`sim_core::beacon::Beacon`), its
/// ticks the low 32 bits the snapshot header carries and its bag only
/// whether there is one. Everything a client draws of it is a closed form of
/// this and the tick ([`WireBeacon::beacon`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireBeacon {
    pub at: u32,
    pub opens_at: u32,
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub yaw: u8,
    pub open: bool,
}

impl WireBeacon {
    /// The sim's record narrowed, or `None` for an empty slot or a coffer at
    /// rest.
    pub fn of(b: &sim_core::beacon::Beacon) -> Option<Self> {
        b.told().then_some(Self {
            at: b.at as u32,
            opens_at: b.opens_at as u32,
            qx: b.qx,
            qy: b.qy,
            qz: b.qz,
            yaw: b.yaw,
            open: b.bag != 0,
        })
    }

    /// The record the flight's closed forms take.
    pub fn beacon(&self) -> sim_core::beacon::Beacon {
        sim_core::beacon::Beacon {
            at: self.at as u64,
            opens_at: self.opens_at as u64,
            qx: self.qx,
            qy: self.qy,
            qz: self.qz,
            yaw: self.yaw,
            bag: self.open as u32,
        }
    }
}

/// One loose stack on the ground, narrowed to what crosses (ground items
/// v0, wire v65).
///
/// **`item` and `count` ride where a bag's do not**, and the asymmetry is
/// the whole difference between the two stores: a bag is a container you
/// open, so its contents answer a `ContSync` when you do, and shipping
/// them unasked would put the shard's loot on every wire. A loose stack
/// has nothing to open — the client draws the thing itself and the prompt
/// names it — so those two fields ARE the object. `cond` rides too since
/// v102, as an optional field: a blueprint's target lives in it
/// (`research::blueprint_target`), so without it a sheet on the ground
/// could only say "Blueprint", never which one. And `skin`, the same way
/// (v102): a skinned rifle dropped on the ground is still drawn skinned.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireGItem {
    pub id: u32,
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    pub item: u16,
    pub count: u16,
    /// A stuck arrow's flight direction (`GroundItemRec::dir`, wire v94):
    /// the position is where it went in, and the client stands it there at
    /// this angle. Zero for a stack lying on the ground.
    pub dir: [i8; 3],
    /// The stack's `ItemStack::cond` (wire v102): a blueprint's target plus
    /// one, a tool's condition left in hundredths of a point (not its wear),
    /// zero for litter that carries none and for a dead tool — which costs
    /// one bit on the wire.
    pub cond: u16,
    /// The stack's `ItemStack::skin` (wire v102): the skin's catalog id,
    /// zero for none (one bit on the wire). The client draws it if its skin
    /// catalog knows it (`ui::skins::tint_of`), else plain.
    pub skin: u16,
    /// The throw it is still flying on (wire v114): a dropped stack leaves
    /// the hand and lands where this record says, and a client draws the
    /// flight between (`sim_core::grounditem::toss_at`). Sent only while it
    /// flies, one bit otherwise, and never with a stuck arrow's `dir`.
    pub toss: Option<WireToss>,
}

/// A throw in flight on the wire: the low byte of the tick it left the hand
/// (a client puts it back beside its own clock — a flight is under three
/// seconds and the byte wraps at eight and a half) and where the hand was
/// relative to the landing, in body quanta (`sim_core::grounditem::Toss`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireToss {
    pub born_lo: u8,
    pub from: [i16; 3],
}

impl WireToss {
    pub fn of(t: &sim_core::grounditem::Toss) -> Self {
        Self {
            born_lo: t.born as u8,
            from: t.from,
        }
    }
}

/// The toss block's widths: a byte of tick, then the hand's offset across,
/// up and across, signed. Tied to the sim's own limits on what it keeps.
const TOSS_BORN_BITS: u32 = 8;
const TOSS_XZ_BITS: u32 = 10;
const TOSS_Y_BITS: u32 = 12;
const TOSS_BITS: u32 = TOSS_BORN_BITS + 2 * TOSS_XZ_BITS + TOSS_Y_BITS;
const _: () = assert!((1i32 << (TOSS_XZ_BITS - 1)) - 1 == sim_core::grounditem::TOSS_XZ_MAX_Q);
const _: () = assert!((1i32 << (TOSS_Y_BITS - 1)) - 1 == sim_core::grounditem::TOSS_Y_MAX_Q);

impl WireGItem {
    pub fn of(g: &sim_core::grounditem::GroundItemRec) -> Self {
        Self {
            id: g.id,
            qx: g.qx,
            qy: g.qy,
            qz: g.qz,
            item: g.stack.item,
            count: g.stack.count,
            dir: g.dir,
            cond: g.stack.cond,
            skin: g.stack.skin,
            toss: None,
        }
    }

    /// The same record with the throw it is flying on, if any
    /// (`GroundItems::toss_of`).
    pub fn tossed(mut self, t: Option<sim_core::grounditem::Toss>) -> Self {
        self.toss = t.as_ref().map(WireToss::of);
        self
    }

    /// Whether this is an arrow stuck where it went in.
    pub fn stuck(&self) -> bool {
        self.dir != [0; 3]
    }
}

/// One plant on the wire (wire v135, farming v2, `sim_core::farm::PlantRec`):
/// what a client draws and what its prompt reads — the look, the stage,
/// the spot, the genome (Rust's look-at readout, so every looker sees it),
/// the health band, whether it is dry, and the soil point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WirePlant {
    pub id: u32,
    /// `farm::LOOK_*`.
    pub look: u8,
    /// `farm::STAGE_*`.
    pub stage: u8,
    /// 0..6 in a bed, `farm::SPOT_GROUND` on the ground.
    pub spot: u8,
    /// Base-5 digits, slot 0 lowest (`farm::gene`).
    pub genes: u16,
    /// Average health / 100, 0..=10.
    pub band: u8,
    pub dry: bool,
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
}

impl WirePlant {
    pub fn of(rec: &sim_core::farm::PlantRec, fc: &sim_core::farm::FarmContent) -> Self {
        Self {
            id: rec.id,
            look: fc.crop(rec.crop).map_or(0, |c| c.look),
            stage: rec.stage,
            spot: rec.spot,
            genes: rec.genes,
            band: rec.band(),
            dry: rec.flags & sim_core::farm::FL_DRY != 0,
            qx: rec.qx,
            qy: rec.qy,
            qz: rec.qz,
        }
    }

    /// The soil point, metres.
    pub fn pos(&self) -> (f32, f32, f32) {
        (
            self.qx as f32 * sim_core::movement::POS_XZ_Q,
            self.qy as f32 * sim_core::movement::POS_Y_Q,
            self.qz as f32 * sim_core::movement::POS_XZ_Q,
        )
    }

    /// In a planter's bed, not on the ground.
    pub fn in_bed(&self) -> bool {
        self.spot != sim_core::farm::SPOT_GROUND
    }

    /// Every field inside what the sim can hold.
    fn in_range(&self) -> bool {
        self.id != 0
            && self.look < sim_core::farm::LOOK_COUNT
            && self.stage <= sim_core::farm::STAGE_DYING
            && (self.spot < sim_core::farm::PLANTER_SPOTS
                || self.spot == sim_core::farm::SPOT_GROUND)
            && (self.genes as u32) < sim_core::farm::GENOME_VALUES
            && self.band <= 10
    }
}

fn write_plant(w: &mut BitWriter, p: &WirePlant) -> Result<(), WireError> {
    if !p.in_range()
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(p.qx as i64))
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(p.qz as i64))
        || !(0..(1i64 << POS_Y_BITS)).contains(&(p.qy as i64 + POS_Y_BIAS as i64))
    {
        return Err(WireError::Range);
    }
    w.write(p.id, 32)?;
    w.write(p.look as u32, PLANT_LOOK_BITS)?;
    w.write(p.stage as u32, PLANT_STAGE_BITS)?;
    w.write(p.spot as u32, PLANT_SPOT_BITS)?;
    w.write(p.genes as u32, PLANT_GENES_BITS)?;
    w.write(p.band as u32, PLANT_BAND_BITS)?;
    w.write_bit(p.dry)?;
    w.write(p.qx as u32, POS_XZ_BITS)?;
    w.write((p.qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
    w.write(p.qz as u32, POS_XZ_BITS)?;
    Ok(())
}

fn read_plant(r: &mut BitReader) -> Result<WirePlant, WireError> {
    let p = WirePlant {
        id: r.read(32)?,
        look: r.read(PLANT_LOOK_BITS)? as u8,
        stage: r.read(PLANT_STAGE_BITS)? as u8,
        spot: r.read(PLANT_SPOT_BITS)? as u8,
        genes: r.read(PLANT_GENES_BITS)? as u16,
        band: r.read(PLANT_BAND_BITS)? as u8,
        dry: r.read_bit()?,
        qx: r.read(POS_XZ_BITS)? as i32,
        qy: r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS,
        qz: r.read(POS_XZ_BITS)? as i32,
    };
    if !p.in_range() {
        return Err(WireError::Malformed);
    }
    Ok(p)
}

/// One plant, planted or changed — see `EventMsg::Plant`.
pub fn encode_event_plant(p: &WirePlant, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_PLANT)?;
    w.write_bit(false)?;
    write_plant(&mut w, p)?;
    Ok(w.finish())
}

/// Plant `id` left (`farm::GONE_*`) — see `EventMsg::PlantGone`.
pub fn encode_event_plant_gone(id: u32, reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if id == 0 || reason > sim_core::farm::GONE_UPROOTED {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_PLANT)?;
    w.write_bit(true)?;
    w.write(id, 32)?;
    w.write(reason as u32, PLANT_GONE_BITS)?;
    Ok(w.finish())
}

/// One batch of the plant walk — the loose stacks' shape. An empty batch
/// is legal only as a `reset`: *no plant stands now*.
pub fn encode_event_plant_sync(
    reset: bool,
    recs: &[WirePlant],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > PLANT_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_PLANT_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, PLANT_SYNC_COUNT_BITS)?;
    for p in recs {
        write_plant(&mut w, p)?;
    }
    Ok(w.finish())
}

/// One arrow standing in a body (wire v94): the body's id — a player's, or
/// an animal's (`sim_core::mob::mob_id`) — the round it is, so `E` can name
/// what it pulls out, and where in it it went in and which way, in that
/// body's own frame (`sim_core::spent::SpentRec`'s `off`, centimetres, and
/// `dir`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WireLodged {
    pub host: u32,
    pub item: u16,
    pub off: [i16; 3],
    pub dir: [i8; 3],
}

impl WireLodged {
    pub fn of(a: &sim_core::spent::SpentRec) -> Self {
        Self {
            host: a.host,
            item: a.round,
            off: a.off,
            dir: a.dir,
        }
    }
}

/// An arrow in nothing is not in a body: a zero host is the encoder
/// inventing one.
fn write_lodged(w: &mut BitWriter, a: &WireLodged) -> Result<(), WireError> {
    if a.host == 0 || a.item as usize >= MAX_ITEM_DEFS {
        return Err(WireError::Range);
    }
    w.write(a.host, 32)?;
    w.write(a.item as u32, 16)?;
    for v in a.off {
        w.write(v as u16 as u32, 16)?;
    }
    for d in a.dir {
        w.write(d as u8 as u32, 8)?;
    }
    Ok(())
}

fn read_lodged(r: &mut BitReader) -> Result<WireLodged, WireError> {
    let mut a = WireLodged {
        host: r.read(32)?,
        item: r.read(16)? as u16,
        ..WireLodged::default()
    };
    for v in a.off.iter_mut() {
        *v = r.read(16)? as u16 as i16;
    }
    for d in a.dir.iter_mut() {
        *d = r.read(8)? as u8 as i8;
    }
    if a.host == 0 {
        return Err(WireError::Malformed);
    }
    Ok(a)
}

/// A loose stack's position rides the same windows a bag's and a body's do
/// — the same quanta — and a stack outside the island is a server bug
/// surfacing, refused here rather than drawn in somebody's base. `count`
/// of zero is refused too: an empty stack is a record the sim cannot hold
/// (`GroundItems::scatter` skips them), so it would be the encoder
/// inventing one.
fn write_gitem(w: &mut BitWriter, g: &WireGItem) -> Result<(), WireError> {
    if !(0..(1i64 << POS_XZ_BITS)).contains(&(g.qx as i64))
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(g.qz as i64))
        || !(0..(1i64 << POS_Y_BITS)).contains(&(g.qy as i64 + POS_Y_BIAS as i64))
        || g.count == 0
        || g.item as usize >= MAX_ITEM_DEFS
    {
        return Err(WireError::Range);
    }
    w.write(g.id, 32)?;
    w.write(g.qx as u32, POS_XZ_BITS)?;
    w.write((g.qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
    w.write(g.qz as u32, POS_XZ_BITS)?;
    // Sixteen, like every other item id on this lane (`encode_event_inv`,
    // the catalog, the slot syncs) rather than a narrower field derived
    // from `MAX_ITEM_DEFS`: one width for one meaning, so a table that
    // grows past a packed field cannot silently truncate an id.
    w.write(g.item as u32, 16)?;
    w.write(g.count as u32, 16)?;
    // A stuck arrow's direction (v94): one bit, and the three bytes only
    // when it is set, so a lying stack costs one bit more than it did.
    w.write_bit(g.stuck())?;
    if g.stuck() {
        for d in g.dir {
            w.write(d as u8 as u32, 8)?;
        }
    }
    // The condition (v102), the same shape: a bit, and sixteen only when
    // there is one, so litter pays one bit and a sheet names what it teaches.
    w.write_bit(g.cond != 0)?;
    if g.cond != 0 {
        w.write(g.cond as u32, 16)?;
    }
    // The skin (v102), the same shape again: a dropped skinned item keeps
    // its look, and plain litter pays one bit for it.
    w.write_bit(g.skin != 0)?;
    if g.skin != 0 {
        w.write(g.skin as u32, 16)?;
    }
    // The throw (v114), the same shape once more, and never beside a stuck
    // arrow's angle: a thing thrown lies, and the batch's room is sized on
    // the two being exclusive (`GITEM_REC_MAX_BITS`).
    w.write_bit(g.toss.is_some())?;
    if let Some(t) = g.toss {
        let in_range = |v: i16, bits: u32| {
            let half = 1i32 << (bits - 1);
            (-(half - 1)..half).contains(&(v as i32))
        };
        if g.stuck()
            || !in_range(t.from[0], TOSS_XZ_BITS)
            || !in_range(t.from[1], TOSS_Y_BITS)
            || !in_range(t.from[2], TOSS_XZ_BITS)
        {
            return Err(WireError::Range);
        }
        w.write(t.born_lo as u32, TOSS_BORN_BITS)?;
        let signed = |w: &mut BitWriter, v: i16, bits: u32| {
            w.write((v as i32 + (1 << (bits - 1))) as u32, bits)
        };
        signed(w, t.from[0], TOSS_XZ_BITS)?;
        signed(w, t.from[1], TOSS_Y_BITS)?;
        signed(w, t.from[2], TOSS_XZ_BITS)?;
    }
    Ok(())
}

fn read_gitem(r: &mut BitReader) -> Result<WireGItem, WireError> {
    let mut g = WireGItem {
        id: r.read(32)?,
        qx: r.read(POS_XZ_BITS)? as i32,
        qy: r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS,
        qz: r.read(POS_XZ_BITS)? as i32,
        item: r.read(16)? as u16,
        count: r.read(16)? as u16,
        dir: [0; 3],
        cond: 0,
        skin: 0,
        toss: None,
    };
    if r.read_bit()? {
        for d in g.dir.iter_mut() {
            *d = r.read(8)? as u8 as i8;
        }
        // Set says stuck, and a stuck arrow points somewhere.
        if !g.stuck() {
            return Err(WireError::Malformed);
        }
    }
    if r.read_bit()? {
        g.cond = r.read(16)? as u16;
        // Set says there is a condition, and zero is the absence of one.
        if g.cond == 0 {
            return Err(WireError::Malformed);
        }
    }
    if r.read_bit()? {
        g.skin = r.read(16)? as u16;
        // And zero is no skin, for the same reason.
        if g.skin == 0 {
            return Err(WireError::Malformed);
        }
    }
    if r.read_bit()? {
        // A stuck arrow is not flying: the encoder refuses both.
        if g.stuck() {
            return Err(WireError::Malformed);
        }
        let born_lo = r.read(TOSS_BORN_BITS)? as u8;
        let mut signed = |bits: u32| -> Result<i16, WireError> {
            Ok((r.read(bits)? as i32 - (1 << (bits - 1))) as i16)
        };
        let from = [
            signed(TOSS_XZ_BITS)?,
            signed(TOSS_Y_BITS)?,
            signed(TOSS_XZ_BITS)?,
        ];
        g.toss = Some(WireToss { born_lo, from });
    }
    // The client's own door: a zero count would draw a picture of nothing
    // and offer a prompt that takes nothing.
    if g.count == 0 {
        return Err(WireError::Malformed);
    }
    Ok(g)
}

/// A bag's position must sit inside the same windows an entity's does —
/// they are the same quanta, and a bag outside the island is a server bug
/// surfacing, refused here rather than wrapped into someone's base.
fn write_bag(w: &mut BitWriter, b: &WireBag) -> Result<(), WireError> {
    if !(0..(1i64 << POS_XZ_BITS)).contains(&(b.qx as i64))
        || !(0..(1i64 << POS_XZ_BITS)).contains(&(b.qz as i64))
        || !(0..(1i64 << POS_Y_BITS)).contains(&(b.qy as i64 + POS_Y_BIAS as i64))
    {
        return Err(WireError::Range);
    }
    w.write(b.id, 32)?;
    w.write(b.qx as u32, POS_XZ_BITS)?;
    w.write((b.qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
    w.write(b.qz as u32, POS_XZ_BITS)?;
    if b.kind > BAG_KIND_CRATE {
        return Err(WireError::Range);
    }
    w.write(b.kind as u32, BAG_KIND_BITS)?;
    Ok(())
}

fn read_bag(r: &mut BitReader) -> Result<WireBag, WireError> {
    let b = WireBag {
        id: r.read(32)?,
        qx: r.read(POS_XZ_BITS)? as i32,
        qy: r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS,
        qz: r.read(POS_XZ_BITS)? as i32,
        kind: r.read(BAG_KIND_BITS)? as u8,
    };
    Ok(b)
}

pub fn encode_event_bag_dropped(b: &WireBag, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_BAG_DROPPED)?;
    write_bag(&mut w, b)?;
    Ok(w.finish())
}

/// A batch may be empty only with `reset` — the same contract as the
/// piece and deploy syncs.
pub fn encode_event_bag_sync(
    reset: bool,
    recs: &[WireBag],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > BAG_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_BAG_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, BAG_SYNC_COUNT_BITS)?;
    for b in recs {
        write_bag(&mut w, b)?;
    }
    Ok(w.finish())
}

/// One batch of the loose-stack walk — `encode_event_bag_sync`'s shape one
/// store over. An empty batch is legal only as a `reset`, which is how the
/// server says *the ground is clear now* without a record to point at.
pub fn encode_event_gitem_sync(
    reset: bool,
    recs: &[WireGItem],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > GITEM_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_GITEM_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, GITEM_SYNC_COUNT_BITS)?;
    for g in recs {
        write_gitem(&mut w, g)?;
    }
    Ok(w.finish())
}

/// One batch of the arrows-in-bodies walk — the loose stacks' shape. An
/// empty batch is legal only as a `reset`: *no arrow is in anybody now*.
pub fn encode_event_lodged_sync(
    reset: bool,
    recs: &[WireLodged],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recs.len() > LODGED_SYNC_BATCH || (recs.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let mut w = begin(buf, SUB_LODGED_SYNC)?;
    w.write_bit(reset)?;
    w.write(recs.len() as u32, LODGED_SYNC_COUNT_BITS)?;
    for a in recs {
        write_lodged(&mut w, a)?;
    }
    Ok(w.finish())
}

/// The open container's contents — see `EventMsg::ContSync`.
///
/// Three refusals, and each one is a server bug the caller wants told
/// about rather than a client fact:
///
/// 1. A kind past `CONT_MAX`.
/// 2. A close (`CONT_SELF`) that carries a handle or a slot. A close says
///    "nothing is open"; contents attached to it would be contents with no
///    container, and the client would have to invent a rule for them.
/// 3. A slot index past **that kind's** container. This is tighter than
///    the move action's bound, which checks every slot against `INV_SLOTS`
///    even for a seven-slot wear, and the asymmetry is deliberate: on the
///    action lane a tight check would make an over-wide slot a *frame*
///    error, and a frame error ends the session — the disconnect the whole
///    verb exists to avoid — so the sim answers it with a refusal event
///    instead. Here the server is the author. A wear slot 17 leaving this
///    encoder is not a forged client, it is us, and the honest response is
///    `Range` into `encode_range_errors` rather than a slot the client
///    stores somewhere no reader will ever look at again.
///
/// A batch may be empty only with `reset` — the bag-sync contract, and it
/// is what makes "you opened an empty box" and "the box you opened is now
/// empty" sayable at all.
pub fn encode_event_cont_sync(
    kind: u8,
    cont: u32,
    reset: bool,
    slots: &[InvSlot],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if kind > CONT_MAX {
        return Err(WireError::Range);
    }
    if kind == CONT_SELF && (cont != 0 || !slots.is_empty() || !reset) {
        return Err(WireError::Range);
    }
    if slots.len() > CONT_SYNC_BATCH || (slots.is_empty() && !reset) {
        return Err(WireError::Cap);
    }
    let width = slots_in(kind);
    let mut w = begin(buf, SUB_CONT_SYNC)?;
    w.write(kind as u32, CONT_KIND_BITS)?;
    w.write(cont, 32)?;
    w.write_bit(reset)?;
    w.write(slots.len() as u32, CONT_COUNT_BITS)?;
    for s in slots {
        if s.slot as usize >= width {
            return Err(WireError::Range);
        }
        w.write(s.slot as u32, INV_SLOT_BITS)?;
        write_stack(&mut w, &s.stack)?;
    }
    Ok(w.finish())
}

/// The bag's exit, with its `backpack::BAG_GONE_*` reason. Bounded by the
/// sim's ledger and not by the width — the posture every refusal encoder
/// here takes (`REFUSE_M_MAX`, `REFUSE_G_MAX`, `REFUSE_C_MAX`). It checked
/// only the width until 2026-08-17, which left `why == 3` — a value the
/// ledger has no name for — encodable; nothing ever sent it (the sim
/// cannot emit one), so closing it moves no golden.
pub fn encode_event_bag_removed(id: u32, why: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if (why as u32) > BAG_GONE_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_BAG_REMOVED)?;
    w.write(id, 32)?;
    w.write(why as u32, BAG_GONE_BITS)?;
    Ok(w.finish())
}

/// The move acknowledgement — see `EventMsg::Moved`. The four address
/// parts cross in the order the verb is spoken (from, then to), matching
/// `sim_core::inventory::addr`'s pack, so a transposition here reads as a
/// move in the opposite direction rather than as a different slot — which
/// is what `test_event_roles` asserts on the sim side.
pub fn encode_event_moved(
    from_kind: u8,
    from_slot: u8,
    to_kind: u8,
    to_slot: u8,
    count: u16,
    item: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if from_kind > sim_core::inventory::CONT_MAX
        || to_kind > sim_core::inventory::CONT_MAX
        || from_slot as usize >= sim_core::limits::INV_SLOTS
        || to_slot as usize >= sim_core::limits::INV_SLOTS
        || count == 0
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_MOVED)?;
    w.write(from_kind as u32, CONT_KIND_BITS)?;
    w.write(from_slot as u32, MOVE_SLOT_BITS)?;
    w.write(to_kind as u32, CONT_KIND_BITS)?;
    w.write(to_slot as u32, MOVE_SLOT_BITS)?;
    w.write(count as u32, 16)?;
    w.write(item as u32, 16)?;
    Ok(w.finish())
}

/// A refused move — see `EventMsg::MoveRefused`. A zero reason refuses for
/// `encode_event_consume_refused`'s reason: a refusal that refuses to say
/// why is the silence the whole announced-refusal posture exists to end.
///
/// The address is **not** range-checked, and that is deliberate: the
/// commonest refusal is `REFUSE_M_SLOT`, whose entire content is an
/// address the sim just rejected as out of range. An encoder that refused
/// to carry it would make the one refusal a desynced client most needs
/// unsendable. The widths clamp instead — kinds and slots are masked to
/// what the field holds, which is the same information the client needs to
/// find the drag it predicted.
pub fn encode_event_move_refused(
    reason: u8,
    from_kind: u8,
    from_slot: u8,
    to_kind: u8,
    to_slot: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if reason == 0 || (reason as u32) > sim_core::inventory::REFUSE_M_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_MOVE_REFUSED)?;
    w.write(reason as u32, REFUSE_M_BITS)?;
    w.write(
        (from_kind as u32) & ((1 << CONT_KIND_BITS) - 1),
        CONT_KIND_BITS,
    )?;
    w.write(
        (from_slot as u32) & ((1 << MOVE_SLOT_BITS) - 1),
        MOVE_SLOT_BITS,
    )?;
    w.write(
        (to_kind as u32) & ((1 << CONT_KIND_BITS) - 1),
        CONT_KIND_BITS,
    )?;
    w.write(
        (to_slot as u32) & ((1 << MOVE_SLOT_BITS) - 1),
        MOVE_SLOT_BITS,
    )?;
    Ok(w.finish())
}

/// The attacker's half: `damage` landed on `victim`, on `part`.
///
/// `part` is a [`Part`] and not a raw pair of bits on purpose — the two
/// spare bits `EV_HIT`'s payload had are only spare while the value in
/// them is one of three, and a `u8` parameter here would push that check
/// out to every caller. The server unpacks `world::hit_part` and hands
/// over a type that cannot be a fourth rung.
pub fn encode_event_hit(
    victim: u32,
    part: Part,
    damage: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_HIT)?;
    w.write(victim, 32)?;
    w.write(part.bits() as u32, PART_BITS)?;
    w.write(damage as u32, 16)?;
    Ok(w.finish())
}

/// The victim's half: `damage` arrived from `sector`.
///
/// `sector` is range-checked rather than masked. The field is four bits and
/// `HURT_SECTORS` is sixteen, so today the two agree exactly and this can
/// only fire on a sim that started making a value it did not declare — which
/// is precisely the case where silently keeping the low nibble would put an
/// arrow marker on the wrong side of a player's screen and no gate anywhere
/// would notice.
pub fn encode_event_hurt(
    sector: u8,
    damage: u16,
    head: bool,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if sector >= HURT_SECTORS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_HURT)?;
    w.write(sector as u32, HURT_SECTOR_BITS)?;
    w.write(damage as u32, 16)?;
    w.write(head as u32, 1)?;
    Ok(w.finish())
}

/// The owner's health, absolute. `hp > max` is a server bug surfacing —
/// refused here rather than rendered as an over-full bar.
pub fn encode_event_health(hp: u16, max: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if hp > max {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_HEALTH)?;
    w.write(hp as u32, 16)?;
    w.write(max as u32, 16)?;
    Ok(w.finish())
}

/// The meter pair, absolute. A meter above its own ceiling is refused
/// rather than clamped: it can only mean the encoder and the sim disagree
/// about the content, and a clamp would hide that behind a plausible bar.
pub fn encode_event_vitals(
    food: u16,
    water: u16,
    max_food: u16,
    max_water: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if food > max_food || water > max_water {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_VITALS)?;
    w.write(food as u32, 16)?;
    w.write(water as u32, 16)?;
    w.write(max_food as u32, 16)?;
    w.write(max_water as u32, 16)?;
    Ok(w.finish())
}

/// The eat acknowledgement. `slot` crosses in the inventory-slot width the
/// inv message already uses, so a slot past the sim's array is unencodable
/// rather than merely wrong.
pub fn encode_event_consumed(item: u16, slot: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CONSUMED)?;
    w.write(item as u32, 16)?;
    w.write(slot as u32, INV_SLOT_BITS)?;
    Ok(w.finish())
}

/// The eat refusal (`sim_core::survival::REFUSE_C_*`). Reason zero is not a
/// reason — a refusal that cannot say why is the silence this event exists
/// to replace — and anything past the sim's own ledger is a bug at this
/// end; both are refused at the encoder, the posture every other refusal
/// encoder here already takes (`REFUSE_M_MAX`, `REFUSE_G_MAX`).
pub fn encode_event_consume_refused(reason: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if reason == 0 || (reason as u32) > REFUSE_C_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CONSUME_REFUSED)?;
    w.write(reason as u32, REFUSE_C_BITS)?;
    Ok(w.finish())
}

/// The drink acknowledgement. A drink that moved no water and cost no hp
/// is not a drink — it is the refusal path, which has its own event — so
/// the encoder refuses the all-zero pair for `encode_event_consume_refused`'s
/// reason: an acknowledgement that acknowledges nothing is the silence
/// these events exist to replace.
pub fn encode_event_drank(water: u16, hp_cost: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if water == 0 && hp_cost == 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DRANK)?;
    w.write(DRANK_KIND_DRINK, DRANK_KIND_BITS)?;
    w.write(water as u32, 16)?;
    w.write(hp_cost as u32, 16)?;
    w.write_bit(false)?;
    Ok(w.finish())
}

/// A vessel filled or poured out — see `EventMsg::Vessel`. Rides the
/// drink's subtype behind its kind field (v137), so the survival module's
/// own-facts stay one family on the wire.
pub fn encode_event_vessel(
    poured: bool,
    salt: bool,
    doused: u16,
    watered: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !poured && (doused != 0 || watered != 0) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DRANK)?;
    w.write(
        if poured {
            DRANK_KIND_POUR
        } else {
            DRANK_KIND_FILL
        },
        DRANK_KIND_BITS,
    )?;
    w.write(doused as u32, 16)?;
    w.write(watered as u32, 16)?;
    w.write_bit(salt)?;
    Ok(w.finish())
}

/// A death, broadcast — with what the death screen and the kill feed both
/// need to say a sentence rather than a name. `cause` is a
/// `sim_core::world::DEATH_BY_*` code; the width is the range check, so a
/// forged one cannot decode.
pub fn encode_event_death(
    victim: u32,
    killer: u32,
    cause: u8,
    item: u16,
    range_cm: u16,
    alive_s: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cause > DEATH_CAUSE_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DEATH)?;
    w.write(victim, 32)?;
    w.write(killer, 32)?;
    w.write(cause as u32, DEATH_CAUSE_BITS)?;
    w.write(item as u32, 16)?;
    w.write(range_cm as u32, 16)?;
    w.write(alive_s, 32)?;
    Ok(w.finish())
}

/// The death screen said again to its owner, own-fact — see
/// `EventMsg::Dead`. `Death`'s fields and range check, without the victim
/// (it is the receiver) and with the life's length behind a bit.
pub fn encode_event_dead(
    killer: u32,
    cause: u8,
    item: u16,
    range_cm: u16,
    alive_s: Option<u32>,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cause > DEATH_CAUSE_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_DEAD)?;
    w.write(killer, 32)?;
    w.write(cause as u32, DEATH_CAUSE_BITS)?;
    w.write(item as u32, 16)?;
    w.write(range_cm as u32, 16)?;
    w.write_bit(alive_s.is_some())?;
    if let Some(s) = alive_s {
        w.write(s, 32)?;
    }
    Ok(w.finish())
}

/// One unlock, as the popup draws it (`EventMsg::Achievement`, v119).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Achieved {
    /// A set finished rather than one achievement earned.
    pub set: bool,
    pub name: ChatText,
    /// What it was for; `None` for a set.
    pub desc: Option<ChatText>,
    /// The icon's file stem (`assets/icons/<stem>.png`), if it has one.
    pub icon: Option<ChatText>,
    /// The set's progress counting this one: `done` of `total`.
    pub done: u8,
    pub total: u8,
}

/// An achievement earned — see [`EventMsg::Achievement`].
pub fn encode_event_achievement(a: &Achieved, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_ACHIEVEMENT)?;
    w.write_bit(a.set)?;
    write_text(&mut w, &a.name)?;
    for t in [a.desc, a.icon] {
        w.write_bit(t.is_some())?;
        if let Some(t) = t {
            write_text(&mut w, &t)?;
        }
    }
    w.write(a.done as u32, 8)?;
    w.write(a.total as u32, 8)?;
    Ok(w.finish())
}

/// Where the receiver last fell, own-fact — see `EventMsg::DeathMark`. A
/// position off the entity lane's window is refused, `SUB_IMPACT`'s check.
pub fn encode_event_death_mark(at: Option<(i32, i32)>, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_DEATH_MARK)?;
    w.write_bit(at.is_some())?;
    if let Some((qx, qz)) = at {
        if !(0..(1i64 << POS_XZ_BITS)).contains(&(qx as i64))
            || !(0..(1i64 << POS_XZ_BITS)).contains(&(qz as i64))
        {
            return Err(WireError::Range);
        }
        w.write(qx as u32, POS_XZ_BITS)?;
        w.write(qz as u32, POS_XZ_BITS)?;
    }
    Ok(w.finish())
}

/// A body woke up, own-fact — see `EventMsg::Respawn`.
pub fn encode_event_respawn(on_bag: bool, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_RESPAWN)?;
    w.write_bit(on_bag)?;
    Ok(w.finish())
}

/// A body went down, own-fact — see `EventMsg::Wounded`. A chance past
/// one thousand per mille is a sim bug surfacing and is refused rather
/// than sent as a certainty the roll cannot honour.
pub fn encode_event_wounded(
    ticks: u16,
    chance_pm: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if chance_pm as u32 > CHANCE_PM_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WOUNDED)?;
    w.write(ticks as u32, 16)?;
    w.write(chance_pm as u32, CHANCE_PM_BITS)?;
    Ok(w.finish())
}

/// Absolute help state for a participant; all-zero fields clear a prior hold.
pub fn encode_event_assist(
    helper: u32,
    target: u32,
    ticks: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if ticks > sim_core::assist::ASSIST_TICKS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ASSIST)?;
    w.write(helper, 32)?;
    w.write(target, 32)?;
    w.write(ticks as u32, 16)?;
    Ok(w.finish())
}

/// The world's sky and clock — see `EventMsg::Env`. Refuses an `Env` the
/// decoder would refuse, so a bad value never reaches the wire.
pub fn encode_event_env(env: &sim_core::weather::Env, buf: &mut [u8]) -> Result<usize, WireError> {
    if !env.valid() {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_ENV)?;
    w.write(env.mode as u32, 3)?;
    w.write(env.fade_end as u32, 32)?;
    let f = env.from;
    for v in [f.cloud, f.dark, f.rain, f.fog, f.wind, f.thunder] {
        w.write(v as u32, WX_PM_BITS)?;
    }
    w.write(f.wind_dir as u32, 8)?;
    w.write(env.day_offset, 32)?;
    Ok(w.finish())
}

/// Announced slot `index` — see `EventMsg::Beacon`; `cold` crosses only with
/// an empty one. Refuses a record the decoder would refuse.
pub fn encode_event_beacon(
    index: u8,
    beacon: Option<&WireBeacon>,
    cold: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if index as usize >= sim_core::limits::MAX_BEACONS || beacon.is_some_and(|b| !b.beacon().sane())
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_BEACON)?;
    w.write(index as u32, BEACON_INDEX_BITS)?;
    w.write_bit(beacon.is_some())?;
    if let Some(b) = beacon {
        w.write(b.at, 32)?;
        w.write(b.opens_at, 32)?;
        w.write(b.qx as u32, POS_XZ_BITS)?;
        w.write((b.qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
        w.write(b.qz as u32, POS_XZ_BITS)?;
        w.write(b.yaw as u32, 8)?;
        w.write_bit(b.open)?;
    } else {
        w.write_bit(cold != 0)?;
        if cold != 0 {
            w.write(cold, 32)?;
        }
    }
    Ok(w.finish())
}

/// The owner's wet, cold, heat and air — see `EventMsg::Exposure`.
pub fn encode_event_exposure(
    x: &sim_core::exposure::Readout,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if x.wet_pct > 100
        || x.cold_pct > 100
        || x.comfort_pct > 100
        || x.heat_pct > 100
        || x.fel_pct > 100
        || x.bleed > 100
        || x.breath_pct > 100
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_EXPOSURE)?;
    w.write(x.wet_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write(x.cold_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write_bit(x.hurting)?;
    w.write(x.comfort_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write(x.heat_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write(x.air_c as u8 as u32, 8)?;
    w.write(x.fel_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write_bit(x.fel_hurting)?;
    w.write(x.bleed as u32, EXPOSURE_PCT_BITS)?;
    w.write(x.breath_pct as u32, EXPOSURE_PCT_BITS)?;
    w.write_bit(x.drowning)?;
    for m in x.brew_min {
        w.write(m as u32, 8)?;
    }
    Ok(w.finish())
}

/// A player id a heal or a bag can name: somebody, and not an animal.
fn is_player_id(id: u32) -> bool {
    id != 0 && id & sim_core::limits::MOB_ID_TAG == 0
}

/// Player `by` healed player `to` with `item` — see `EventMsg::Healed`.
pub fn encode_event_healed(
    by: u32,
    to: u32,
    item: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if !is_player_id(by) || !is_player_id(to) || by == to {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_HEALED)?;
    w.write(by, 32)?;
    w.write(to, 32)?;
    w.write(item as u32, 16)?;
    Ok(w.finish())
}

/// Player `by` gave the receiver a sleeping bag — see `EventMsg::BagGiven`.
pub fn encode_event_bag_given(by: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if !is_player_id(by) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_BAG_GIVEN)?;
    w.write(by, 32)?;
    Ok(w.finish())
}

/// A body got up, own-fact — see `EventMsg::Recovered`.
pub fn encode_event_recovered(chance_pm: u16, hp: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if chance_pm as u32 > CHANCE_PM_MAX {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_RECOVERED)?;
    w.write(chance_pm as u32, CHANCE_PM_BITS)?;
    w.write(hp as u32, 16)?;
    Ok(w.finish())
}

/// Relay one chat line to one recipient. The text is already sanitized
/// (`ChatText` has no other constructor), so this cannot put a line on
/// the wire the C→S decoder would have refused.
pub fn encode_event_chat(
    from: u32,
    channel: Channel,
    text: &ChatText,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_CHAT)?;
    w.write(from, 32)?;
    channel.write(&mut w)?;
    write_text(&mut w, text)?;
    Ok(w.finish())
}

/// Who player `id` is — see [`EventMsg::Tag`].
pub fn encode_event_tag(
    id: u32,
    address: &crate::Address,
    name: &crate::Name,
    pic: u32,
    guild: &crate::Guild,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if address.is_guest() || id & sim_core::limits::MOB_ID_TAG != 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_TAG)?;
    w.write(id, 32)?;
    crate::write_address(&mut w, address)?;
    crate::write_name(&mut w, name)?;
    w.write(pic, 32)?;
    crate::write_guild(&mut w, guild)?;
    Ok(w.finish())
}

/// Player `id` declared itself an agent — see [`EventMsg::Agent`].
/// Agent `id` serves player `of` (0 for nobody) — see [`EventMsg::Crew`].
pub fn encode_event_crew(id: u32, of: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if id == 0 || id & sim_core::limits::MOB_ID_TAG != 0 || of & sim_core::limits::MOB_ID_TAG != 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CREW)?;
    w.write(id, 32)?;
    w.write(of, 32)?;
    Ok(w.finish())
}

pub fn encode_event_agent(id: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if id == 0 || id & sim_core::limits::MOB_ID_TAG != 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_AGENT)?;
    w.write(id, 32)?;
    Ok(w.finish())
}

/// The most players a team holds on the wire. Rust's default
/// (`relationshipmanager.maxteamsize` = 8); a shard may set a smaller cap
/// (`shard.toml` `team_max`), never a larger one.
pub const TEAM_MAX: usize = 8;
/// Bits for a member's count, 0..=`TEAM_MAX`.
const TEAM_COUNT_BITS: u32 = 4;
const _: () = assert!(TEAM_MAX < (1 << TEAM_COUNT_BITS));
/// A member's position, whole metres on each axis: the island is 4096 m
/// across, so 12 bits hold all of it. A map dot and a far marker need no
/// finer; a teammate close enough to need more is in the snapshot.
const TEAM_POS_BITS: u32 = 12;
/// The largest coordinate that fits.
pub const TEAM_POS_MAX_M: u16 = (1 << TEAM_POS_BITS) - 1;
/// A member is up and playing.
pub const TEAM_AWAKE: u8 = 0;
/// A member's body is asleep: they left, it stays.
pub const TEAM_ASLEEP: u8 = 1;
/// A member is dead, or downed and waiting on the death screen.
pub const TEAM_DEAD: u8 = 2;
const TEAM_STATE_BITS: u32 = 2;
const TEAM_STATE_MAX: u8 = TEAM_DEAD;

/// One teammate as the receiver is shown them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamMember {
    pub id: u32,
    /// `TEAM_AWAKE`, `TEAM_ASLEEP` or `TEAM_DEAD`.
    pub state: u8,
    pub x_m: u16,
    pub z_m: u16,
}

/// The receiver's own team (v108). `leader == 0` is no team, and then
/// `count` is 0. The receiver is one of the members. `invite` is the
/// player whose invite waits on the receiver, 0 for none — it can be set
/// with or without a team of one's own.
///
/// Rust shows a teammate on the map wherever they are, so this crosses
/// interest management on purpose: a member's position is owed to the team
/// whatever the snapshot carries. Nothing else of theirs is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TeamView {
    pub leader: u32,
    pub invite: u32,
    pub count: u8,
    pub members: [TeamMember; TEAM_MAX],
}

impl TeamView {
    pub const NONE: Self = Self {
        leader: 0,
        invite: 0,
        count: 0,
        members: [TeamMember {
            id: 0,
            state: 0,
            x_m: 0,
            z_m: 0,
        }; TEAM_MAX],
    };

    /// The live members.
    pub fn members(&self) -> &[TeamMember] {
        &self.members[..(self.count as usize).min(TEAM_MAX)]
    }

    /// Is `id` on this team?
    pub fn has(&self, id: u32) -> bool {
        id != 0 && self.members().iter().any(|m| m.id == id)
    }

    /// The shape both ends hold a view to: a leader who is a member, no
    /// team without a leader, no empty or repeated member, every state and
    /// coordinate in range, and a zeroed tail.
    fn valid(&self) -> bool {
        let n = self.count as usize;
        if n > TEAM_MAX || (self.leader == 0) != (n == 0) || (n > 0 && !self.has(self.leader)) {
            return false;
        }
        for (i, m) in self.members.iter().enumerate() {
            if i >= n {
                if *m != TeamMember::default() {
                    return false;
                }
                continue;
            }
            if m.id == 0
                || m.state > TEAM_STATE_MAX
                || m.x_m > TEAM_POS_MAX_M
                || m.z_m > TEAM_POS_MAX_M
                || self.members[..i].iter().any(|o| o.id == m.id)
            {
                return false;
            }
        }
        true
    }

    fn read(r: &mut BitReader) -> Result<Self, WireError> {
        let mut v = Self::NONE;
        v.leader = r.read(32)?;
        v.invite = r.read(32)?;
        v.count = r.read(TEAM_COUNT_BITS)? as u8;
        if v.count as usize > TEAM_MAX {
            return Err(WireError::Malformed);
        }
        for m in v.members.iter_mut().take(v.count as usize) {
            m.id = r.read(32)?;
            m.state = r.read(TEAM_STATE_BITS)? as u8;
            m.x_m = r.read(TEAM_POS_BITS)? as u16;
            m.z_m = r.read(TEAM_POS_BITS)? as u16;
        }
        if !v.valid() {
            return Err(WireError::Malformed);
        }
        Ok(v)
    }
}

/// Teammate `from`'s map marks — see `EventMsg::TeamPins`.
pub fn encode_event_team_pins(
    from: u32,
    pins: &PinSet,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if from == 0 || from & sim_core::limits::MOB_ID_TAG != 0 {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_TEAM_PINS)?;
    w.write(from, 32)?;
    pins.write(&mut w)?;
    Ok(w.finish())
}

/// The receiver's team — see [`TeamView`].
pub fn encode_event_team(view: &TeamView, buf: &mut [u8]) -> Result<usize, WireError> {
    if !view.valid() {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_TEAM)?;
    w.write(view.leader, 32)?;
    w.write(view.invite, 32)?;
    w.write(view.count as u32, TEAM_COUNT_BITS)?;
    for m in view.members() {
        w.write(m.id, 32)?;
        w.write(m.state as u32, TEAM_STATE_BITS)?;
        w.write(m.x_m as u32, TEAM_POS_BITS)?;
        w.write(m.z_m as u32, TEAM_POS_BITS)?;
    }
    Ok(w.finish())
}

/// One offer row of a vending machine as a client is shown it: `lot` of
/// `item` for `price` of the coin, and `have`, how many of `item` the machine
/// holds now (saturating). `lot == 0` is an empty row, all zeros.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShopRow {
    pub item: u16,
    pub lot: u16,
    pub price: u16,
    pub have: u16,
}

impl ShopRow {
    /// The offer this row shows, as a buy names it (`ShopAct::Buy::terms`).
    pub fn terms(&self) -> sim_core::shop::ShopOffer {
        sim_core::shop::ShopOffer {
            item: self.item,
            lot: self.lot,
            price: self.price,
        }
    }

    pub fn live(&self) -> bool {
        self.lot > 0
    }

    /// Whole lots the machine can sell now.
    pub fn lots(&self) -> u16 {
        self.have.checked_div(self.lot).unwrap_or(0)
    }
}

/// A vending machine (`sim_core::deploy::ARCH_VENDING`) as the receiver sees
/// it (v118): its box key, the coin its prices are in, whether the receiver
/// may stock it and set its offers (its owner or the crew of its claim), and
/// its `SHOP_ROWS` offer rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShopView {
    pub key: u32,
    pub coin: u16,
    pub may_edit: bool,
    pub rows: [ShopRow; sim_core::limits::SHOP_ROWS],
}

impl ShopView {
    /// The shape both ends hold a view to: a real key, canonical empty rows,
    /// items in the table.
    pub fn valid(&self) -> bool {
        self.key != 0
            && self.rows.iter().all(|r| {
                (r.item as usize) < MAX_ITEM_DEFS
                    && (r.lot > 0 || (r.item == 0 && r.price == 0 && r.have == 0))
            })
    }
}

/// An auto turret (`sim_core::deploy::ARCH_TURRET`) as the receiver sees it
/// (v146): its box key, whether the receiver has its building privilege
/// (`turret::spares`: may put themselves on, clear it and set its mode),
/// (v147) whether it keeps the peace, and its authorize list in the order
/// it was added to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TurretView {
    pub key: u32,
    pub may_edit: bool,
    pub peacekeeper: bool,
    pub n: u8,
    pub auth: [u32; sim_core::limits::TURRET_AUTH_CAP],
    /// (v148) The gun in its weapon slot it fires, 0 for none; the round
    /// that gun spends, 0 for none; and how many of it the ammo slots hold.
    pub gun: u16,
    pub ammo: u16,
    pub rounds: u16,
    /// (v150) Whether its draw is met (`power::Power::feeds`), and the rW
    /// reaching it.
    pub powered: bool,
    pub power_in: u16,
}

impl TurretView {
    /// The listed ids.
    pub fn listed(&self) -> &[u32] {
        &self.auth[..(self.n as usize).min(self.auth.len())]
    }

    /// The shape both ends hold a view to: a real key, a count in range and
    /// a zeroed tail.
    pub fn valid(&self) -> bool {
        self.key != 0
            && (self.n as usize) <= self.auth.len()
            && self.auth[self.n as usize..].iter().all(|&id| id == 0)
            && (self.gun as usize) < MAX_ITEM_DEFS
            && (self.ammo as usize) < MAX_ITEM_DEFS
            && (self.gun != 0 || (self.ammo == 0 && self.rounds == 0))
    }
}

/// Bits of [`TurretView::n`].
const TURRET_AUTH_BITS: u32 = 4;
const _: () = assert!(sim_core::limits::TURRET_AUTH_CAP < 1 << TURRET_AUTH_BITS);

/// An auto turret to its viewer — see [`EventMsg::Turret`].
pub fn encode_event_turret(view: &TurretView, buf: &mut [u8]) -> Result<usize, WireError> {
    if !view.valid() {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_TURRET)?;
    w.write(view.key, 32)?;
    w.write_bit(view.may_edit)?;
    w.write_bit(view.peacekeeper)?;
    w.write(view.n as u32, TURRET_AUTH_BITS)?;
    for &id in view.listed() {
        w.write(id, 32)?;
    }
    w.write(view.gun as u32, 16)?;
    w.write(view.ammo as u32, 16)?;
    w.write(view.rounds as u32, 16)?;
    w.write_bit(view.powered)?;
    w.write(view.power_in as u32, 16)?;
    Ok(w.finish())
}

/// A wire laid or a part's taken up — see [`EventMsg::Wire`].
pub fn encode_event_wire(
    from: u32,
    to: u32,
    out: u8,
    inp: u8,
    set: bool,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if from == 0
        || (set && to == 0)
        || (!set && (to != 0 || out != 0 || inp != 0))
        || out as usize >= sim_core::power::MAX_OUTS
        || inp as usize >= sim_core::power::MAX_INS
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WIRE)?;
    w.write_bit(set)?;
    w.write(from, 32)?;
    if set {
        w.write(to, 32)?;
        w.write(out as u32, WIRE_PORT_OUT_BITS)?;
        w.write(inp as u32, WIRE_PORT_IN_BITS)?;
    }
    Ok(w.finish())
}

/// A vending machine's offers to its viewer — see [`EventMsg::Shop`].
pub fn encode_event_shop(view: &ShopView, buf: &mut [u8]) -> Result<usize, WireError> {
    if !view.valid() {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SHOP)?;
    w.write(view.key, 32)?;
    w.write(view.coin as u32, 16)?;
    w.write_bit(view.may_edit)?;
    for r in view.rows.iter() {
        w.write_bit(r.live())?;
        if r.live() {
            w.write(r.item as u32, 16)?;
            w.write(r.lot as u32, 16)?;
            w.write(r.price as u32, 16)?;
            w.write(r.have as u32, 16)?;
        }
    }
    Ok(w.finish())
}

/// A shop press answered — see [`EventMsg::ShopResult`].
pub fn encode_event_shop_result(
    key: u32,
    op: u8,
    row: u8,
    times: u8,
    code: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    const _: () = assert!(sim_core::shop::REFUSE_SH_MAX < 16);
    const _: () = assert!(sim_core::shop::SHOP_TIMES_MAX < 32);
    if op > sim_core::shop::SHOP_OP_MAX
        || row as usize >= sim_core::limits::SHOP_ROWS
        || times > sim_core::shop::SHOP_TIMES_MAX
        || code as u32 > sim_core::shop::REFUSE_SH_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SHOP_RESULT)?;
    w.write(key, 32)?;
    w.write(op as u32, 2)?;
    w.write(row as u32, 3)?;
    w.write(times as u32, 5)?;
    w.write(code as u32, 4)?;
    Ok(w.finish())
}

/// The wheel starts to turn — see [`EventMsg::WheelSpin`].
pub fn encode_event_wheel_spin(
    round: u32,
    segment: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if segment as usize >= sim_core::casino::WHEEL_SEGMENTS {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WHEEL_SPIN)?;
    w.write(round, 32)?;
    w.write(segment as u32, WHEEL_SEGMENT_BITS)?;
    Ok(w.finish())
}

/// A wheel bet answered — see [`EventMsg::WheelBet`].
pub fn encode_event_wheel_bet(
    colour: u8,
    stake: u16,
    code: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if colour as usize >= sim_core::casino::WHEEL_COLOURS
        || code as u32 > sim_core::casino::REFUSE_CA_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_WHEEL_BET)?;
    w.write(colour as u32, 3)?;
    w.write(stake as u32, 16)?;
    w.write(code as u32, CASINO_CODE_BITS)?;
    Ok(w.finish())
}

/// The wheel's pay — see [`EventMsg::WheelPaid`].
pub fn encode_event_wheel_paid(staked: u32, paid: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = begin(buf, SUB_WHEEL_PAID)?;
    w.write(staked, 32)?;
    w.write(paid, 32)?;
    Ok(w.finish())
}

/// A slot machine's lever answered — see [`EventMsg::Slots`].
pub fn encode_event_slots(
    machine: u8,
    mult: u8,
    code: u8,
    reels: u16,
    pay: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if machine as usize >= sim_core::town::SLOT_SPOTS.len()
        || mult > sim_core::casino::SLOT_MULT_MAX
        || code as u32 > sim_core::casino::REFUSE_CA_MAX
        || reels as u32 >= 1 << (3 * sim_core::casino::REEL_BITS)
    {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_SLOTS)?;
    w.write(machine as u32, 2)?;
    w.write(mult as u32, 3)?;
    w.write(code as u32, CASINO_CODE_BITS)?;
    w.write(reels as u32, 3 * sim_core::casino::REEL_BITS)?;
    w.write(pay, 32)?;
    Ok(w.finish())
}

/// Words as text, for one receiver (wire v138, `server::scribe`).
///
/// - `voice`: what player `from` said out loud near the receiver, as a
///   transcript. `line` numbers that player's utterances, so a translation
///   that follows replaces the words as said.
/// - not `voice`: a chat line `from` typed on `channel`, translated. `line`
///   is [`caption_key`] of the line as typed, so the client finds the line
///   it translates.
///
/// `lang` is the language the text was translated *from* (`lang.rs`), 0
/// for the words as said; a translation is always into the receiver's own
/// language. A transcript longer than one line goes as several, each after
/// the first with `more` set.
///
/// Like chat, a caption is never sim state: the shard makes it from voice
/// it relays and lines it fans out, and it reaches no world and no WAL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caption {
    pub from: u32,
    pub line: u16,
    pub voice: bool,
    pub more: bool,
    pub channel: Channel,
    pub lang: u8,
    pub text: ChatText,
}

/// The key a translated chat line names its original by: FNV-1a of the
/// line's bytes, folded to 16 bits. Both ends compute it from the same
/// sanitized text.
pub fn caption_key(text: &ChatText) -> u16 {
    let mut h: u32 = 0x811c_9dc5;
    for &b in text.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h ^ (h >> 16)) as u16
}

/// Words as text — see [`Caption`]. A typed line's caption is always a
/// translation (`lang` set); a language past [`crate::LANG_MAX`] is refused.
pub fn encode_event_caption(c: &Caption, buf: &mut [u8]) -> Result<usize, WireError> {
    if c.lang > crate::LANG_MAX || (!c.voice && c.lang == 0) {
        return Err(WireError::Range);
    }
    let mut w = begin(buf, SUB_CAPTION)?;
    w.write(c.from, 32)?;
    w.write(c.line as u32, 16)?;
    w.write_bit(c.voice)?;
    w.write_bit(c.more)?;
    c.channel.write(&mut w)?;
    w.write(c.lang as u32, crate::LANG_BITS)?;
    write_text(&mut w, &c.text)?;
    Ok(w.finish())
}

/// Total decode of one event-lane message: arbitrary bytes in, `Ok` or a
/// `WireError` out, never a panic — same contract as the datagrams.
pub fn decode_event(buf: &[u8]) -> Result<EventMsg, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_EVENT {
        return Err(WireError::Malformed);
    }
    let msg = match r.read(SUB_BITS)? {
        SUB_GATHER => EventMsg::Gather {
            item: r.read(16)? as u16,
            added: r.read(16)? as u16,
            dropped: r.read(16)? as u16,
        },
        SUB_RELOAD => {
            let loaded = r.read(16)? as u16;
            let ceiling = r.read(16)? as u16;
            let took = r.read(16)? as u16;
            // The encoder's bound, restated at the door. A forged pair
            // whose halves disagree is the one thing a self-healing full
            // statement cannot repair — it would draw `9/6` and stay wrong
            // until the next reload — so it is refused rather than clamped.
            if ceiling == 0 || loaded > ceiling || took > ceiling {
                return Err(WireError::Malformed);
            }
            EventMsg::Reload {
                loaded,
                ceiling,
                took,
            }
        }
        SUB_RELOAD_REFUSED => {
            let item = r.read(16)? as u16;
            let reason = r.read(REFUSE_RL_BITS)? as u8;
            let loaded = r.read(16)? as u16;
            let ceiling = r.read(16)? as u16;
            // Zero is refused and the upper end deliberately is not —
            // `SUB_GATHER_REFUSED`'s posture below, for its reason: a shard
            // newer than this client may legitimately send a reason it has
            // no word for, and the client prints `code N` rather than
            // dropping the frame.
            if reason == 0 || loaded > ceiling {
                return Err(WireError::Malformed);
            }
            EventMsg::ReloadRefused {
                item,
                reason,
                loaded,
                ceiling,
            }
        }
        SUB_GATHER_REFUSED => {
            let item = r.read(16)? as u16;
            let reason = r.read(REFUSE_G_BITS)? as u8;
            // Zero is refused (`SUB_CONSUME_REFUSED`'s posture exactly);
            // the upper end is deliberately NOT bounded here, also that
            // refusal's posture — a shard newer than this client can
            // legitimately send a reason it has no word for, and the
            // client's table prints it as `code N` instead of dropping
            // the frame (the domain table's stated forgery-slack call).
            if reason == 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::GatherRefused { item, reason }
        }
        SUB_INV => {
            let count = r.read(INV_COUNT_BITS)? as usize;
            if count == 0 || count > INV_SLOTS {
                return Err(WireError::Malformed);
            }
            let mut slots = [InvSlot::default(); INV_SLOTS];
            for s in slots.iter_mut().take(count) {
                let slot = r.read(INV_SLOT_BITS)? as u8;
                if slot as usize >= INV_SLOTS {
                    return Err(WireError::Malformed);
                }
                *s = InvSlot {
                    slot,
                    stack: read_stack(&mut r)?,
                };
            }
            EventMsg::Inv {
                slots,
                count: count as u8,
            }
        }
        SUB_SLOT_HARVESTED => EventMsg::SlotHarvested {
            cx: r.read(16)? as u16,
            cz: r.read(16)? as u16,
        },
        SUB_SLOT_RESPAWNED => {
            let cx = r.read(16)? as u16;
            let cz = r.read(16)? as u16;
            let grown_at = if r.read_bit()? {
                Some(r.read(32)?)
            } else {
                None
            };
            EventMsg::SlotRespawned { cx, cz, grown_at }
        }
        SUB_SLOT_GROW_SYNC => {
            let count = r.read(GROW_SYNC_COUNT_BITS)? as usize;
            if count == 0 || count > GROW_SYNC_BATCH {
                return Err(WireError::Malformed);
            }
            let mut cells = [(0u16, 0u16, 0u32); GROW_SYNC_BATCH];
            for c in cells.iter_mut().take(count) {
                *c = (r.read(16)? as u16, r.read(16)? as u16, r.read(32)?);
            }
            EventMsg::SlotGrowSync {
                cells,
                count: count as u8,
            }
        }
        SUB_NODE_STAGE => {
            let live = r.read_bit()?;
            let count = r.read(NODE_STAGE_COUNT_BITS)? as usize;
            if count == 0 || count > NODE_STAGE_BATCH {
                return Err(WireError::Malformed);
            }
            let mut cells = [(0u16, 0u16, 0u8); NODE_STAGE_BATCH];
            for c in cells.iter_mut().take(count) {
                *c = (
                    r.read(16)? as u16,
                    r.read(16)? as u16,
                    r.read(NODE_STAGE_BITS)? as u8,
                );
                if c.2 >= sim_core::gather::ORE_STAGES {
                    return Err(WireError::Malformed);
                }
            }
            EventMsg::NodeStage {
                live,
                cells,
                count: count as u8,
            }
        }
        SUB_SLOT_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(SYNC_COUNT_BITS)? as usize;
            if count > SLOT_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut cells = [(0u16, 0u16); SLOT_SYNC_BATCH];
            let mut grubbed = 0u64;
            for (i, c) in cells.iter_mut().take(count).enumerate() {
                *c = (r.read(16)? as u16, r.read(16)? as u16);
                if r.read_bit()? {
                    grubbed |= 1 << i;
                }
            }
            EventMsg::SlotSync {
                reset,
                cells,
                grubbed,
                count: count as u8,
            }
        }
        SUB_STUMP_GRUBBED => EventMsg::StumpGrubbed {
            cx: r.read(16)? as u16,
            cz: r.read(16)? as u16,
        },
        SUB_BANK => {
            let b = BankView {
                work: r.read(8)? as u8,
                open: r.read_bit()?,
                pays: r.read_bit()?,
                fee_pct: r.read(7)? as u8,
                coin: r.read(16)? as u16,
                cap: r.read(32)?,
                taken: r.read(32)?,
                credited: r.read(32)?,
            };
            if b.fee_pct > 100 {
                return Err(WireError::Malformed);
            }
            EventMsg::Bank(b)
        }
        SUB_STANDING => {
            let mut b = StandingBoard {
                board: r.read(3)? as u8,
                wipe: r.read(16)? as u16,
                ranked: r.read(16)? as u16,
                my_rank: r.read(16)? as u16,
                my_score: r.read(32)?,
                ..StandingBoard::EMPTY
            };
            let tlen = r.read(4)? as usize;
            if tlen > STANDING_TICKER_BYTES {
                return Err(WireError::Malformed);
            }
            for c in b.ticker.iter_mut().take(tlen) {
                *c = r.read(8)? as u8;
                if !c.is_ascii_uppercase() {
                    return Err(WireError::Malformed);
                }
            }
            b.ticker_len = tlen as u8;
            b.n_prizes = r.read(3)? as u8;
            if b.n_prizes as usize > STANDING_TOP {
                return Err(WireError::Malformed);
            }
            for p in b.prizes.iter_mut().take(b.n_prizes as usize) {
                *p = r.read(32)?;
            }
            b.my_prize = r.read(32)?;
            b.my_minutes = r.read(16)? as u16;
            b.min_minutes = r.read(16)? as u16;
            b.n = r.read(3)? as u8;
            if b.board >= STANDING_BOARDS || b.n as usize > STANDING_TOP {
                return Err(WireError::Malformed);
            }
            for i in 0..b.n as usize {
                b.scores[i] = r.read(32)?;
                let len = r.read(5)? as usize;
                if len > STANDING_NAME_BYTES {
                    return Err(WireError::Malformed);
                }
                for c in b.names[i].iter_mut().take(len) {
                    *c = r.read(8)? as u8;
                    if !(0x20..=0x7E).contains(c) {
                        return Err(WireError::Malformed);
                    }
                }
                b.name_lens[i] = len as u8;
                if r.read(1)? == 1 {
                    b.wallets[i] = crate::read_address(&mut r)?;
                    if b.wallets[i].is_guest() {
                        return Err(WireError::Malformed);
                    }
                }
            }
            EventMsg::Standing(b)
        }
        SUB_ITEM_DESC => {
            let item = r.read(16)? as u16;
            let len = r.read(DESC_LEN_BITS)? as usize;
            if item as usize >= MAX_ITEM_DEFS || len == 0 || len > MAX_ITEM_DESC_BYTES {
                return Err(WireError::Malformed);
            }
            let mut text = [0u8; MAX_ITEM_DESC_BYTES];
            for b in text.iter_mut().take(len) {
                *b = r.read(8)? as u8;
            }
            EventMsg::ItemDesc {
                item,
                len: len as u8,
                text,
            }
        }
        SUB_CATALOG => {
            let total = r.read(CATALOG_TOTAL_BITS)? as usize;
            let first = r.read(CATALOG_TOTAL_BITS)? as usize;
            let count = r.read(CATALOG_COUNT_BITS)? as usize;
            if total > MAX_ITEM_DEFS || count == 0 || count > CATALOG_BATCH || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let mut names = [[0u8; MAX_ITEM_NAME_BYTES]; CATALOG_BATCH];
            let mut lens = [0u8; CATALOG_BATCH];
            let mut rows = [ItemRow::EMPTY; CATALOG_BATCH];
            for i in 0..count {
                let len = r.read(NAME_LEN_BITS)? as usize;
                if len == 0 || len > MAX_ITEM_NAME_BYTES {
                    return Err(WireError::Malformed);
                }
                for b in names[i].iter_mut().take(len) {
                    *b = r.read(8)? as u8;
                }
                lens[i] = len as u8;
                rows[i] = ItemRow {
                    cond_max: r.read(16)? as u16,
                    armor_pct: r.read(ARMOR_PCT_BITS)? as u8,
                    wear_slot: r.read(WEAR_SLOT_BITS)? as u8,
                    warmth_pct: r.read(WARMTH_BITS)? as u8 as i8,
                    ward_pct: r.read(WARD_BITS)? as u8,
                    stack_max: r.read(16)? as u16,
                    food: r.read(16)? as u16,
                    water: r.read(16)? as u16,
                    health: r.read(16)? as u16,
                    draw_ticks: r.read(8)? as u8,
                    nock_ticks: r.read(8)? as u8,
                    oven: r.read(OVEN_ROLE_BITS)? as u16,
                    holster: r.read_bit()?,
                    revive: r.read_bit()?,
                    use_ticks: r.read(8)? as u8,
                    pour: r.read_bit()?,
                    class: r.read(ITEM_CLASS_BITS)? as u8,
                    damage: r.read(16)? as u16,
                    hurl_ticks: r.read(8)? as u8,
                    charged_by: r.read(8)? as u8,
                    lob: r.read_bit()?,
                    gun: if r.read_bit()? {
                        let rate_ticks = r.read(8)? as u8;
                        let reload_ticks = r.read(GUN_RELOAD_BITS)? as u16;
                        let semi = r.read_bit()?;
                        let pellets = r.read(GUN_PELLET_BITS)? as u8;
                        let aim = r.read(GUN_CONE_BITS)? as u16;
                        let hip = r.read(GUN_CONE_BITS)? as u16;
                        let p0 = r.read(GUN_RECOIL_BITS)? as u16;
                        let p1 = r.read(GUN_RECOIL_BITS)? as u16;
                        // Twelve-bit two's complement, sign-extended.
                        let sx = |v: u32| {
                            ((v << (32 - GUN_RECOIL_BITS)) as i32 >> (32 - GUN_RECOIL_BITS)) as i16
                        };
                        let y0 = sx(r.read(GUN_RECOIL_BITS)?);
                        let y1 = sx(r.read(GUN_RECOIL_BITS)?);
                        let ads_recoil_pct = r.read(7)? as u8;
                        let rate_sub = r.read(16)? as u16;
                        let moving = r.read(GUN_CONE_BITS)? as u16;
                        let per_shot = r.read(GUN_CONE_BITS)? as u16;
                        let max = r.read(GUN_CONE_BITS)? as u16;
                        let recover_ticks = r.read(GUN_BLOOM_TICK_BITS)? as u16;
                        let delay_ticks = r.read(GUN_BLOOM_TICK_BITS)? as u16;
                        let pellet = r.read(GUN_CONE_BITS)? as u16;
                        let speed_mmpt = r.read(16)? as u16;
                        let drop_mmpt2 = r.read(GUN_DROP_BITS)? as u8;
                        let mods = r.read(8)? as u8;
                        Some(GunRow {
                            rate_ticks,
                            reload_ticks,
                            semi,
                            pellets,
                            aim,
                            hip,
                            recoil_pitch: [p0, p1],
                            recoil_yaw: [y0, y1],
                            ads_recoil_pct,
                            rate_sub,
                            moving,
                            per_shot,
                            max,
                            recover_ticks,
                            delay_ticks,
                            pellet,
                            speed_mmpt,
                            drop_mmpt2,
                            mods,
                        })
                    } else {
                        None
                    },
                    attach: if r.read_bit()? {
                        let bit = r.read(MOD_BIT_W)? as u8;
                        let group = r.read(MOD_GROUP_W)? as u8;
                        let aim_pct = r.read(MOD_PCT_W)? as u16;
                        let hip_pct = r.read(MOD_PCT_W)? as u16;
                        let recoil_pct = r.read(MOD_PCT_W)? as u16;
                        let zoom_pct = r.read(MOD_ZOOM_W)? as u8;
                        Some(ModRow {
                            bit,
                            group,
                            aim_pct,
                            hip_pct,
                            recoil_pct,
                            zoom_pct,
                            quiet: r.read_bit()?,
                            laser: r.read_bit()?,
                            light: r.read_bit()?,
                        })
                    } else {
                        None
                    },
                };
                // Both fields fit their widths by construction; what the
                // width cannot say is that 91 % is over the cap or that a
                // reduction with no slot pays nobody. A client that
                // installed either would draw a total the server will
                // never charge (`combat::worn_pct`).
                if !rows[i].coherent() {
                    return Err(WireError::Malformed);
                }
            }
            EventMsg::Catalog {
                total: total as u8,
                first: first as u8,
                count: count as u8,
                names,
                lens,
                rows,
            }
        }
        SUB_WEAK_MARK => EventMsg::WeakMark {
            cx: r.read(16)? as u16,
            cz: r.read(16)? as u16,
            mark8: r.read(8)? as u8,
            weak_hit: r.read_bit()?,
        },
        SUB_CRAFT_Q => {
            let count = r.read(CRAFT_Q_COUNT_BITS)? as usize;
            if count > CRAFT_QUEUE {
                return Err(WireError::Malformed);
            }
            let mut jobs = [(0u8, 0u8); CRAFT_QUEUE];
            for j in jobs.iter_mut().take(count) {
                let recipe = r.read(8)? as u8;
                let remaining = r.read(8)? as u8;
                if recipe as usize >= MAX_RECIPES || remaining == 0 {
                    return Err(WireError::Malformed);
                }
                *j = (recipe, remaining);
            }
            EventMsg::CraftQ {
                jobs,
                count: count as u8,
                eta_ticks: r.read(16)? as u16,
            }
        }
        SUB_CRAFT_DONE => EventMsg::CraftDone {
            item: r.read(16)? as u16,
            added: r.read(16)? as u16,
            dropped: r.read(16)? as u16,
        },
        SUB_CRAFT_REFUSED => {
            let reason = r.read(REFUSE_CR_BITS)?;
            if reason > sim_core::craft::REFUSE_CR_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::CraftRefused {
                reason: reason as u8,
            }
        }
        SUB_RECIPES => {
            let total = r.read(RECIPE_TOTAL_BITS)? as usize;
            let first = r.read(RECIPE_TOTAL_BITS)? as usize;
            let count = r.read(RECIPE_COUNT_BITS)? as usize;
            let repair_pct = r.read(REPAIR_PCT_BITS)? as u16;
            if total > MAX_RECIPES
                || count == 0
                || count > RECIPE_BATCH
                || first + count > total
                || repair_pct > REPAIR_PCT_MAX
            {
                return Err(WireError::Malformed);
            }
            let mut rows = [RecipeDef::INERT; RECIPE_BATCH];
            for row in rows.iter_mut().take(count) {
                let output = r.read(16)? as u16;
                let out_count = r.read(8)? as u16;
                let ticks = r.read(RECIPE_TICKS_BITS)?;
                let station = r.read(STATION_BITS)? as u8;
                let blueprint = r.read_bit()?;
                let unlock = r.read(6)? as u8;
                let n_inputs = r.read(N_INPUTS_BITS)? as u8;
                if out_count == 0
                    || ticks == 0
                    || unlock as usize > sim_core::limits::MAX_UNLOCKS
                    || station > STATION_MAX
                    || n_inputs == 0
                    || n_inputs as usize > MAX_RECIPE_INPUTS
                {
                    return Err(WireError::Malformed);
                }
                let mut inputs = [(0u16, 0u16); MAX_RECIPE_INPUTS];
                for input in inputs.iter_mut().take(n_inputs as usize) {
                    *input = (r.read(16)? as u16, r.read(16)? as u16);
                }
                *row = RecipeDef {
                    output,
                    out_count,
                    ticks,
                    station,
                    blueprint,
                    unlock,
                    n_inputs,
                    inputs,
                };
            }
            EventMsg::Recipes {
                total: total as u8,
                first: first as u8,
                count: count as u8,
                repair_pct,
                rows,
            }
        }
        // The research lane's three S→C arms. They did not exist from v32
        // through v37: the encoders landed with research v0 and the
        // decoder's `_ => Malformed` ate every one of them, so a client
        // never saw a research toast, a refusal sentence or a `Known`
        // restate — and nothing said so, because no golden pinned these
        // bytes and the role gate checks payloads at the sim, not the
        // codec. Found by the v38 fixtures the moment they existed, which
        // is the argument for pinning a lane in the same commit that
        // opens it.
        SUB_RESEARCH => {
            let recipe = r.read(16)? as u16;
            let cost = r.read(16)? as u16;
            if recipe as usize >= MAX_RECIPES {
                return Err(WireError::Malformed);
            }
            EventMsg::Research { recipe, cost }
        }
        SUB_RESEARCH_REFUSED => {
            let reason = r.read(RESEARCH_REFUSE_BITS)? as u8;
            if reason as u32 > sim_core::research::REFUSE_R_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::ResearchRefused { reason }
        }
        SUB_KNOWN => {
            let word = r.read(KNOWN_WORD_BITS)? as u8;
            if word as usize >= KNOWN_WORDS {
                return Err(WireError::Malformed);
            }
            let lo = r.read(32)?;
            let hi = r.read(32)?;
            EventMsg::Known {
                word,
                bits: (hi as u64) << 32 | lo as u64,
            }
        }
        SUB_BAGS => {
            // `BAGS_COUNT_BITS` holds 0..=15 and `BAG_CAP` is 8, so the
            // four values above the cap are forgeable and refuse here —
            // the hotbar selector's posture, and the reason a count is
            // never trusted straight into an index.
            let count = r.read(BAGS_COUNT_BITS)? as usize;
            if count > BAG_CAP {
                return Err(WireError::Malformed);
            }
            let mut bags = [BagAnchor::default(); BAG_CAP];
            for b in bags.iter_mut().take(count) {
                let cx = r.read(BUILD_CELL_BITS)? as u16;
                let cz = r.read(BUILD_CELL_BITS)? as u16;
                let level = r.read(BUILD_LEVEL_BITS)? as u8;
                let ready = r.read_bit()?;
                // The wait rides only on a bag that is cooling (v115), and
                // a cooling bag with no wait is the pair the encoder refuses.
                let wait_s = if ready { 0 } else { r.read(16)? as u16 };
                if !ready && wait_s == 0 {
                    return Err(WireError::Malformed);
                }
                *b = BagAnchor {
                    cx,
                    cz,
                    level,
                    ready,
                    wait_s,
                };
            }
            EventMsg::Bags {
                bags,
                count: count as u8,
            }
        }
        SUB_RESEARCH_ROWS => {
            let total = r.read(RESEARCH_TOTAL_BITS)? as usize;
            let first = r.read(RESEARCH_TOTAL_BITS)? as usize;
            let count = r.read(RESEARCH_COUNT_BITS)? as usize;
            if total > MAX_RESEARCH_ROWS
                || count == 0
                || count > RESEARCH_BATCH
                || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let coin = r.read(16)? as u16;
            let blueprint = r.read(16)? as u16;
            let table_ticks = r.read(16)? as u16;
            let mut rows = [ResearchRow::INERT; RESEARCH_BATCH];
            for row in rows.iter_mut().take(count) {
                let item = r.read(16)? as u16;
                let recipe = r.read(8)? as u16;
                let cost = r.read(16)? as u16;
                let req = r.read(8)? as u16;
                // 0xFF is the wire's NO_RECIPE; anything else must name a
                // live recipe index or the row is forged.
                let requires = if req == 0xFF { NO_RECIPE } else { req };
                if recipe as usize >= MAX_RECIPES
                    || (requires != NO_RECIPE && requires as usize >= MAX_RECIPES)
                {
                    return Err(WireError::Malformed);
                }
                *row = ResearchRow {
                    item,
                    recipe,
                    cost,
                    requires,
                };
            }
            EventMsg::ResearchRows {
                total: total as u8,
                first: first as u8,
                count: count as u8,
                coin,
                blueprint,
                table_ticks,
                rows,
            }
        }
        SUB_PIECE_PLACED => {
            let (rec, frame) = read_piece_rec(&mut r)?;
            EventMsg::PiecePlaced { rec, frame }
        }
        SUB_PIECE_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(PIECE_SYNC_COUNT_BITS)? as usize;
            if count > PIECE_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [PieceRec::default(); PIECE_SYNC_BATCH];
            let mut frames = [Frame::ZERO; PIECE_SYNC_BATCH];
            for (rec, frame) in recs.iter_mut().zip(frames.iter_mut()).take(count) {
                (*rec, *frame) = read_piece_rec(&mut r)?;
            }
            EventMsg::PieceSync {
                reset,
                recs,
                frames,
                count: count as u8,
            }
        }
        SUB_BUILD_REFUSED => EventMsg::BuildRefused {
            reason: r.read(REFUSE_B_BITS)? as u8,
        },
        SUB_PIECE_REPAIRED => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let row = r.read(if deploy {
                DEPLOY_ROW_BITS
            } else {
                PIECE_ROW_BITS
            })? as u8;
            let healed = r.read(16)? as u16;
            let hp = r.read(16)? as u16;
            // The encoder's own refusals, restated: the loc is bounded by
            // the STORE the bit named (v40), and a zero heal, a zero
            // ceiling, or a heal past the ceiling are all forgeable and
            // all would corrupt an hp mirror. `row` needs no bound — the
            // width the bit selected is exactly its domain, which is why
            // the field is read at that width rather than masked after.
            if loc > loc_max(deploy) || healed == 0 || hp == 0 || healed > hp {
                return Err(WireError::Malformed);
            }
            EventMsg::PieceRepaired {
                deploy,
                cx,
                cz,
                level,
                loc,
                row,
                healed,
                hp,
            }
        }
        SUB_CHARGE_PLACED => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let row = r.read(if deploy {
                DEPLOY_ROW_BITS
            } else {
                PIECE_ROW_BITS
            })? as u8;
            let fuse = r.read(16)? as u16;
            // The encoder's refusals, restated — `PieceRepaired`'s arm
            // exactly, minus the pair it does not carry. `row` needs no
            // bound: the width the store bit selected is its domain.
            if loc > loc_max(deploy) || fuse == 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::ChargePlaced {
                deploy,
                cx,
                cz,
                level,
                loc,
                row,
                fuse,
            }
        }
        SUB_PIECE_DEFS => {
            let total = r.read(PIECE_DEFS_TOTAL_BITS)? as usize;
            let first = r.read(PIECE_DEFS_TOTAL_BITS)? as usize;
            let count = r.read(PIECE_DEFS_COUNT_BITS)? as usize;
            if total > MAX_PIECE_DEFS
                || count == 0
                || count > PIECE_DEFS_BATCH
                || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let repair_pct = r.read(REPAIR_PCT_BITS)? as u16;
            if repair_pct > REPAIR_PCT_MAX {
                return Err(WireError::Malformed);
            }
            let mut rows = [PieceDef::INERT; PIECE_DEFS_BATCH];
            for row in rows.iter_mut().take(count) {
                let shape = r.read(SHAPE_BITS)? as u8;
                let material = r.read(MATERIAL_BITS)? as u8;
                let hp = r.read(16)? as u16;
                let n_costs = r.read(N_COSTS_BITS)? as u8;
                if shape > SHAPE_TRI_FLOOR_FRAME
                    || material > MAT_METAL
                    || hp == 0
                    || n_costs == 0
                    || n_costs as usize > MAX_PIECE_COSTS
                {
                    return Err(WireError::Malformed);
                }
                let mut costs = [(0u16, 0u16); MAX_PIECE_COSTS];
                for cost in costs.iter_mut().take(n_costs as usize) {
                    *cost = (r.read(16)? as u16, r.read(16)? as u16);
                }
                *row = PieceDef {
                    shape,
                    material,
                    hp,
                    n_costs,
                    costs,
                };
            }
            EventMsg::PieceDefs {
                total: total as u8,
                first: first as u8,
                count: count as u8,
                repair_pct,
                rows,
            }
        }
        SUB_DEPLOY_PLACED => EventMsg::DeployPlaced {
            rec: read_deploy_rec(&mut r)?,
        },
        SUB_DEPLOY_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(DEPLOY_SYNC_COUNT_BITS)? as usize;
            if count > DEPLOY_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [DeployRec::default(); DEPLOY_SYNC_BATCH];
            for rec in recs.iter_mut().take(count) {
                *rec = read_deploy_rec(&mut r)?;
            }
            EventMsg::DeploySync {
                reset,
                recs,
                count: count as u8,
            }
        }
        SUB_DEPLOY_REFUSED => {
            let reason = r.read(REFUSE_D_BITS)?;
            if reason > sim_core::deploy::REFUSE_D_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::DeployRefused {
                reason: reason as u8,
            }
        }
        SUB_DEPLOY_DEFS => {
            let total = r.read(DEPLOY_DEFS_TOTAL_BITS)? as usize;
            let first = r.read(DEPLOY_DEFS_TOTAL_BITS)? as usize;
            let count = r.read(DEPLOY_DEFS_COUNT_BITS)? as usize;
            if total > MAX_DEPLOY_DEFS
                || count == 0
                || count > DEPLOY_DEFS_BATCH
                || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let heat_radius_cm = r.read(16)? as u16;
            let mut rows = [DeployDef::INERT; DEPLOY_DEFS_BATCH];
            for row in rows.iter_mut().take(count) {
                let arch = r.read(ARCH_BITS)? as u8;
                let placement = r.read(PLACEMENT_BITS)? as u8;
                let hp = r.read(16)? as u16;
                let matter = r.read(MATTER_BITS)? as u8;
                let item = r.read(16)? as u16;
                let n_costs = r.read(DEPLOY_COSTS_BITS)? as u8;
                if arch > ARCH_MAX
                    || placement > PLACE_FRAME
                    || hp == 0
                    || n_costs as usize > MAX_DEPLOY_COSTS
                {
                    return Err(WireError::Malformed);
                }
                let mut costs = [(0u16, 0u16); MAX_DEPLOY_COSTS];
                for cost in costs.iter_mut().take(n_costs as usize) {
                    *cost = (r.read(16)? as u16, r.read(16)? as u16);
                }
                *row = DeployDef {
                    arch,
                    placement,
                    hp,
                    matter,
                    item,
                    n_costs,
                    costs,
                };
            }
            EventMsg::DeployDefs {
                total: total as u8,
                first: first as u8,
                count: count as u8,
                heat_radius_cm,
                rows,
            }
        }
        SUB_STRUCT_HIT => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let _row = r.read(if deploy {
                DEPLOY_ROW_BITS
            } else {
                PIECE_ROW_BITS
            })?;
            let damage = r.read(16)? as u16;
            let left = r.read(16)? as u16;
            if loc > loc_max(deploy) || left == 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::StructHit {
                deploy,
                cx,
                cz,
                level,
                loc,
                damage,
                left,
            }
        }
        sub @ (SUB_PIECE_REMOVED | SUB_DEPLOY_REMOVED) => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            // The subtype IS the store bit here, and the store bounds the
            // loc (v40).
            if loc > loc_max(sub == SUB_DEPLOY_REMOVED) {
                return Err(WireError::Malformed);
            }
            if sub == SUB_PIECE_REMOVED {
                EventMsg::PieceRemoved { cx, cz, level, loc }
            } else {
                EventMsg::DeployRemoved { cx, cz, level, loc }
            }
        }
        SUB_STOCK => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let count = r.read(STOCK_COUNT_BITS)? as usize;
            if count > HEARTH_STOCK_ROWS {
                return Err(WireError::Malformed);
            }
            let mut rows = [(0u16, 0u32, 0u32); HEARTH_STOCK_ROWS];
            for row in rows.iter_mut().take(count) {
                *row = (r.read(16)? as u16, r.read(32)?, r.read(32)?);
            }
            EventMsg::Stock {
                cx,
                cz,
                level,
                rows,
                count: count as u8,
            }
        }
        // Address + state, every width exact — nothing to forge.
        SUB_DOOR => {
            let m = EventMsg::Door {
                cx: r.read(BUILD_CELL_BITS)? as u16,
                cz: r.read(BUILD_CELL_BITS)? as u16,
                level: r.read(BUILD_LEVEL_BITS)? as u8,
                loc: r.read(BUILD_LOC_BITS)? as u8,
                open: r.read_bit()?,
                locked: r.read_bit()?,
                has_lock: r.read_bit()?,
                keyed: r.read_bit()?,
            };
            // A door hangs on a straight edge and nowhere else (v40).
            if matches!(m, EventMsg::Door { loc, .. } if loc > loc_max(true)) {
                return Err(WireError::Malformed);
            }
            m
        }
        SUB_SHOT => {
            let m = EventMsg::Shot {
                shooter: r.read(32)?,
                yaw: r.read(16)? as u16,
                pitch: r.read(8)? as u8,
                pitch_fine: r.read(8)? as u8 as i8,
                speed_mmpt: r.read(16)? as u16,
                drop_mmpt2: r.read(16)? as u16,
            };
            // The encoder's refusal, mirrored, and it narrowed with it at
            // v54: a zero speed is now the *instant* reading and the low
            // field is a reach, so what no honest sender produces is a beam
            // of no length. Same posture as the address ranges above.
            if matches!(
                m,
                EventMsg::Shot {
                    speed_mmpt: 0,
                    drop_mmpt2: 0,
                    ..
                }
            ) {
                return Err(WireError::Malformed);
            }
            m
        }
        SUB_SWING => EventMsg::Swing {
            swinger: r.read(32)?,
        },
        SUB_HOWL => {
            let mob = r.read(32)?;
            if sim_core::mob::slot_of_id(mob).is_none() {
                return Err(WireError::Malformed);
            }
            EventMsg::Howl { mob }
        }
        SUB_SKINS => {
            let total = r.read(SKIN_TOTAL_BITS)? as usize;
            let first = r.read(SKIN_TOTAL_BITS)? as usize;
            let count = r.read(SKIN_COUNT_BITS)? as usize;
            if total > sim_core::limits::MAX_SKINS
                || count == 0
                || count > SKIN_BATCH
                || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let mut names = [[0u8; MAX_ITEM_NAME_BYTES]; SKIN_BATCH];
            let mut lens = [0u8; SKIN_BATCH];
            let mut rows = [SkinRow::default(); SKIN_BATCH];
            for i in 0..count {
                let catalog = r.read(16)? as u16;
                let covers = r.read(16)? as u16;
                let tint = [r.read(8)? as u8, r.read(8)? as u8, r.read(8)? as u8];
                let coin = r.read(COIN_BITS)? as u8;
                let price = if coin == COIN_NONE { 0 } else { r.read(32)? };
                let mut texture = [0u8; 8];
                if r.read(1)? == 1 {
                    for b in texture.iter_mut() {
                        *b = r.read(8)? as u8;
                    }
                    // A painted flag over an all-zero hash names nothing.
                    if texture == [0; 8] {
                        return Err(WireError::Malformed);
                    }
                }
                let unlock = r.read(1)? == 1;
                rows[i] = SkinRow {
                    catalog,
                    covers,
                    tint,
                    coin,
                    price,
                    texture,
                    unlock,
                };
                // A zero id, an item past the table, a fourth coin or a
                // coin priced at nothing: rows no server can mean.
                if !rows[i].coherent() {
                    return Err(WireError::Malformed);
                }
                let len = r.read(NAME_LEN_BITS)? as usize;
                if len == 0 || len > MAX_ITEM_NAME_BYTES {
                    return Err(WireError::Malformed);
                }
                for b in names[i].iter_mut().take(len) {
                    *b = r.read(8)? as u8;
                }
                lens[i] = len as u8;
            }
            EventMsg::Skins {
                total: total as u16,
                first: first as u16,
                count: count as u8,
                names,
                lens,
                rows,
            }
        }
        SUB_VEND_OFFERS => {
            let total = r.read(7)? as usize;
            let first = r.read(7)? as usize;
            let count = r.read(4)? as usize;
            if total > sim_core::limits::MAX_VEND_OFFERS
                || count == 0
                || count > VEND_BATCH
                || first + count > total
            {
                return Err(WireError::Malformed);
            }
            let mut rows = [sim_core::vend::VendOffer::default(); VEND_BATCH];
            let mut names = [[0u8; VENDOR_NAME_BYTES]; VEND_BATCH];
            let mut lens = [0u8; VEND_BATCH];
            for i in 0..count {
                let vendor = r.read(3)? as u8;
                let o = sim_core::vend::VendOffer {
                    vendor,
                    pay: r.read(16)? as u16,
                    pay_n: r.read(16)? as u16,
                    get: r.read(16)? as u16,
                    get_n: r.read(16)? as u16,
                    unlock: r.read(6)? as u8,
                };
                if vendor as usize >= sim_core::limits::MAX_VENDORS
                    || o.unlock as usize > sim_core::limits::MAX_UNLOCKS
                    || o.pay as usize >= MAX_ITEM_DEFS
                    || o.get as usize >= MAX_ITEM_DEFS
                    || o.pay_n == 0
                    || o.get_n == 0
                {
                    return Err(WireError::Malformed);
                }
                rows[i] = o;
                let len = r.read(5)? as usize;
                if len > VENDOR_NAME_BYTES {
                    return Err(WireError::Malformed);
                }
                for b in names[i].iter_mut().take(len) {
                    *b = r.read(8)? as u8;
                }
                lens[i] = len as u8;
            }
            EventMsg::VendOffers {
                total: total as u16,
                first: first as u16,
                count: count as u8,
                rows,
                names,
                lens,
            }
        }
        SUB_VEND => {
            let offer = r.read(7)? as u8;
            let times = r.read(5)? as u8;
            if times == 0 || times > sim_core::vend::VEND_TIMES_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Vend { offer, times }
        }
        SUB_VEND_REFUSED => {
            let code = r.read(3)? as u8;
            let offer = r.read(7)? as u8;
            if code == 0 || code as u32 > sim_core::vend::REFUSE_V_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::VendRefused { code, offer }
        }
        SUB_CARD_DOORS => EventMsg::CardDoors {
            bits: r.read(sim_core::lab::DOOR_BITS as u32)? as u8,
        },
        SUB_HOSTILE => EventMsg::Hostile { until: r.read(32)? },
        SUB_CLAIM => EventMsg::Claim {
            yours: r.read_bit()?,
            blocked: r.read_bit()?,
        },
        SUB_SENTRY_LOCK => {
            let k = r.read(SENTRY_BITS)? as usize;
            let slot = if k < sim_core::sentry::SENTRIES {
                sim_core::sentry::SENTRY_SLOT0 + k
            } else if k < LOCK_GUNS {
                sim_core::turret::TURRET_SLOT0 + k - sim_core::sentry::SENTRIES
            } else {
                return Err(WireError::Malformed);
            };
            EventMsg::SentryLock {
                sentry: sim_core::mob::mob_id(slot),
                target: r.read(32)?,
            }
        }
        SUB_GATE_SPAWN => EventMsg::GateSpawn {
            ready_at: r.read(32)?,
        },
        SUB_HEARD => {
            let body = r.read(32)?;
            let deed = r.read(DEED_BITS)? as u8;
            if deed > DEED_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Heard {
                body,
                deed,
                item: r.read(16)? as u16,
            }
        }
        SUB_AMMO => EventMsg::Ammo {
            weapon: r.read(16)? as u16,
            round: r.read(16)? as u16,
        },
        SUB_REPORT => {
            let kind = r.read(REPORT_BITS)? as u8;
            if kind > REPORT_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Report {
                kind,
                x: r.read(REPORT_XZ_BITS)? as u16,
                y: (r.read(REPORT_Y_BITS)? as i32 - REPORT_Y_BIAS) as i16,
                z: r.read(REPORT_XZ_BITS)? as u16,
            }
        }
        SUB_FIRE => EventMsg::Fire {
            qx: r.read(POS_XZ_BITS)? as i32,
            qy: r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS,
            qz: r.read(POS_XZ_BITS)? as i32,
            until: r.read(32)?,
        },
        SUB_WORK_DEF => {
            let total = r.read(4)? as u8;
            let index = r.read(3)? as u8;
            let mut def = sim_core::works::WorkDef {
                spot: sim_core::spot::Spot {
                    site: r.read(4)? as u8,
                    nth: r.read(8)? as u8,
                    x_cm: r.read(16)? as u16 as i16,
                    y_cm: r.read(16)? as u16 as i16,
                    z_cm: r.read(16)? as u16 as i16,
                },
                act: r.read(3)? as u8,
                opens_at: r.read(32)? as u64,
                fallback_at: r.read(32)? as u64,
                countdown: r.read(32)? as u64,
                ends: r.read(1)? == 1,
                floor: r.read(6)? as u8,
                ceiling: r.read(6)? as u8,
                fuel: r.read(16)? as u16,
                fuel_max: r.read(20)?,
                burn_per_hour: r.read(20)?,
                n_inputs: r.read(3)? as u8,
                ..Default::default()
            };
            if total as usize > sim_core::limits::MAX_WORKS
                || index >= total
                || def.spot.site > sim_core::spot::SITE_MAX
                || def.floor as usize > sim_core::limits::MAX_UNLOCKS
                || def.ceiling as usize > sim_core::limits::MAX_UNLOCKS
                || def.fuel as usize >= MAX_ITEM_DEFS
                || def.n_inputs as usize > sim_core::limits::MAX_WORK_INPUTS
            {
                return Err(WireError::Malformed);
            }
            for i in def.inputs.iter_mut().take(def.n_inputs as usize) {
                i.item = r.read(16)? as u16;
                i.need = r.read(24)?;
                if i.item as usize >= MAX_ITEM_DEFS || i.need == 0 {
                    return Err(WireError::Malformed);
                }
            }
            let mut name = [0u8; WORK_NAME_BYTES];
            let mut floor_name = [0u8; UNLOCK_NAME_BYTES];
            let mut ceiling_name = [0u8; UNLOCK_NAME_BYTES];
            let mut lens = [0u8; 3];
            for (j, text) in [&mut name[..], &mut floor_name[..], &mut ceiling_name[..]]
                .into_iter()
                .enumerate()
            {
                let len = r.read(5)? as usize;
                if len > text.len() {
                    return Err(WireError::Malformed);
                }
                for b in text.iter_mut().take(len) {
                    *b = r.read(8)? as u8;
                }
                lens[j] = len as u8;
            }
            let (boost_knob, boost_pct) = if r.read(1)? == 1 {
                let knob = r.read(BOOST_KNOB_BITS)? as u8;
                let pct = r.read(BOOST_PCT_BITS)? as u16;
                if knob > sim_core::works::KNOB_MAX {
                    return Err(WireError::Malformed);
                }
                (knob, pct)
            } else {
                (NO_BOOST, 100)
            };
            let convoy_every = if r.read(1)? == 1 { r.read(32)? } else { 0 };
            EventMsg::WorkDef {
                total,
                index,
                def,
                name,
                name_len: lens[0],
                floor_name,
                floor_len: lens[1],
                ceiling_name,
                ceiling_len: lens[2],
                boost_knob,
                boost_pct,
                convoy_every,
            }
        }
        SUB_WORK_STATE => {
            let index = r.read(3)? as u8;
            let state = r.read(2)? as u8;
            let lights_at = if state == sim_core::works::WORK_COUNTDOWN {
                r.read(32)?
            } else {
                0
            };
            let fuel = r.read(20)?;
            let n = r.read(3)? as u8;
            if state > sim_core::works::WORK_STATE_MAX
                || n as usize > sim_core::limits::MAX_WORK_INPUTS
            {
                return Err(WireError::Malformed);
            }
            let mut got = [0u32; sim_core::limits::MAX_WORK_INPUTS];
            for g in got.iter_mut().take(n as usize) {
                *g = r.read(24)?;
            }
            EventMsg::WorkState {
                index,
                state,
                lights_at,
                fuel,
                n,
                got,
                mine: r.read(20)?,
                unlocks: r.read(32)?,
            }
        }
        SUB_WORK => {
            let index = r.read(3)? as u8;
            let what = r.read(3)? as u8;
            if what == 0 || what as u32 > sim_core::works::WORK_EV_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Work {
                index,
                what,
                by: r.read(32)?,
            }
        }
        SUB_ARC_REFUSED => {
            let code = r.read(4)? as u8;
            let op = r.read(4)? as u8;
            let target = r.read(8)? as u8;
            if code == 0 || code as u32 > sim_core::works::REFUSE_A_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::ArcRefused { code, op, target }
        }
        SUB_ARC_PLACE => {
            let kind = r.read(2)? as u8;
            let index = r.read(5)? as u8;
            let total = r.read(6)? as u8;
            let spot = sim_core::spot::Spot {
                site: r.read(4)? as u8,
                nth: r.read(8)? as u8,
                x_cm: r.read(16)? as u16 as i16,
                y_cm: r.read(16)? as u16 as i16,
                z_cm: r.read(16)? as u16 as i16,
            };
            if kind > ARC_MECH || index >= total || spot.site > sim_core::spot::SITE_MAX {
                return Err(WireError::Malformed);
            }
            let mut name = [0u8; ARC_NAME_BYTES];
            let name_len = r.read(5)? as usize;
            if name_len > ARC_NAME_BYTES {
                return Err(WireError::Malformed);
            }
            for b in name.iter_mut().take(name_len) {
                *b = r.read(8)? as u8;
            }
            let mut topics = [[0u8; ARC_NAME_BYTES]; sim_core::lore::MAX_TOPICS];
            let mut topic_lens = [0u8; sim_core::lore::MAX_TOPICS];
            let mut offers = [TopicOffer::default(); sim_core::lore::MAX_TOPICS];
            let (mut n_topics, mut dials, mut values) = (0u8, 0u8, 0u8);
            match kind {
                ARC_SPEAKER => {
                    n_topics = r.read(3)? as u8;
                    if n_topics as usize > sim_core::lore::MAX_TOPICS {
                        return Err(WireError::Malformed);
                    }
                    for ((t, len), o) in topics
                        .iter_mut()
                        .zip(topic_lens.iter_mut())
                        .zip(offers.iter_mut())
                        .take(n_topics as usize)
                    {
                        let l = r.read(5)? as usize;
                        if l > ARC_NAME_BYTES {
                            return Err(WireError::Malformed);
                        }
                        for b in t.iter_mut().take(l) {
                            *b = r.read(8)? as u8;
                        }
                        *len = l as u8;
                        if r.read(1)? == 1 {
                            o.gift = true;
                            o.n = r.read(3)? as u8;
                            if o.n as usize > sim_core::lore::MAX_GIFT_ROWS {
                                return Err(WireError::Malformed);
                            }
                            for c in o.catalogs.iter_mut().take(o.n as usize) {
                                *c = r.read(16)? as u16;
                            }
                            o.count = r.read(16)? as u16;
                            if o.count > 0 {
                                o.item = r.read(16)? as u16;
                            }
                        }
                    }
                }
                ARC_MECH => {
                    dials = r.read(3)? as u8;
                    values = r.read(4)? as u8;
                    if dials as usize > sim_core::limits::MAX_DIALS
                        || values > sim_core::mech::MAX_VALUES
                    {
                        return Err(WireError::Malformed);
                    }
                }
                _ => {}
            }
            EventMsg::ArcPlace {
                kind,
                index,
                total,
                spot,
                name,
                name_len: name_len as u8,
                n_topics,
                topics,
                topic_lens,
                offers,
                dials,
                values,
            }
        }
        SUB_ARC_TEXT => {
            let kind = r.read(2)? as u8;
            let index = r.read(5)? as u8;
            let topic = r.read(3)? as u8;
            let gift = r.read(3)? as u8;
            let len = r.read(9)? as usize;
            if kind > ARC_MECH || gift > ARC_GIFT_WAITING || len > ARC_TEXT_BYTES {
                return Err(WireError::Malformed);
            }
            let mut text = [0u8; ARC_TEXT_BYTES];
            for b in text.iter_mut().take(len) {
                *b = r.read(8)? as u8;
            }
            EventMsg::ArcText {
                kind,
                index,
                topic,
                gift,
                text,
                len: len as u16,
            }
        }
        SUB_ARC_DIALS => {
            let mech = r.read(3)? as u8;
            let n = r.read(3)? as u8;
            if n as usize > sim_core::limits::MAX_DIALS {
                return Err(WireError::Malformed);
            }
            let mut dials = [0u8; sim_core::limits::MAX_DIALS];
            for d in dials.iter_mut().take(n as usize) {
                *d = r.read(4)? as u8;
            }
            EventMsg::ArcDials {
                mech,
                n,
                dials,
                resting: r.read_bit()?,
            }
        }
        SUB_GLYPHS => {
            let lo = r.read(32)? as u64;
            let hi = r.read(32)? as u64;
            EventMsg::Glyphs {
                mask: lo | hi << 32,
            }
        }
        SUB_MECH_SOLVED => EventMsg::MechSolved {
            mech: r.read(3)? as u8,
            by: r.read(32)?,
        },
        SUB_WORN => {
            let id = r.read(32)?;
            if id & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(WireError::Malformed);
            }
            let mut items = [sim_core::gather::NO_ITEM; WEAR_SLOTS];
            let mut skins = [0u16; WEAR_SLOTS];
            for (item, skin) in items.iter_mut().zip(skins.iter_mut()) {
                *item = r.read(16)? as u16;
                if r.read_bit()? {
                    *skin = r.read(16)? as u16;
                    // Set over zero, or over an empty slot, is a record
                    // the encoder never writes.
                    if *skin == 0 || *item == sim_core::gather::NO_ITEM {
                        return Err(WireError::Malformed);
                    }
                }
            }
            EventMsg::Worn { id, items, skins }
        }
        SUB_ALPHABET => {
            let len = r.read(7)? as usize;
            if len > sim_core::limits::MAX_GLYPHS {
                return Err(WireError::Malformed);
            }
            let mut text = [0u8; sim_core::limits::MAX_GLYPHS];
            for b in text.iter_mut().take(len) {
                *b = r.read(8)? as u8;
            }
            EventMsg::Alphabet {
                text,
                len: len as u8,
            }
        }
        SUB_SWIPE_REFUSED => {
            let code = r.read(2)? as u8;
            let door = r.read(2)? as u8;
            if code == 0
                || code as u32 > sim_core::monument::REFUSE_S_MAX
                || door as usize >= sim_core::monument::CARD_DOORS
            {
                return Err(WireError::Malformed);
            }
            EventMsg::SwipeRefused { code, door }
        }
        SUB_SKINS_OWNED => {
            let mut owned = sim_core::skin::SkinSet::EMPTY;
            for word in owned.0.iter_mut() {
                let lo = r.read(32)? as u64;
                let hi = r.read(32)? as u64;
                *word = lo | (hi << 32);
            }
            EventMsg::SkinsOwned { owned }
        }
        SUB_HURT => {
            // The width and the domain are the same size today, so nothing
            // here can be out of range — and it is written as a checked read
            // anyway, because the encoder's refusal above is only half a
            // guarantee: it binds our sender, not the next one.
            let sector = r.read(HURT_SECTOR_BITS)? as u8;
            if sector >= HURT_SECTORS {
                return Err(WireError::Malformed);
            }
            EventMsg::Hurt {
                sector,
                damage: r.read(16)? as u16,
                head: r.read(1)? != 0,
            }
        }
        SUB_IMPACT => {
            let qx = r.read(POS_XZ_BITS)? as i32;
            let qy = r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS;
            let qz = r.read(POS_XZ_BITS)? as i32;
            let surf = r.read(SURF_BITS)?;
            let kind = r.read(IMPACT_KIND_BITS)?;
            // The encoder's refusal, mirrored: a value past what the sim
            // makes is a sender this build does not understand.
            if surf >= SURF_KINDS || kind >= IMPACT_KINDS {
                return Err(WireError::Malformed);
            }
            EventMsg::Impact {
                qx,
                qy,
                qz,
                surf: surf as u8,
                kind: kind as u8,
            }
        }
        SUB_PLANT => {
            if r.read_bit()? {
                let id = r.read(32)?;
                let reason = r.read(PLANT_GONE_BITS)? as u8;
                if id == 0 || reason > sim_core::farm::GONE_UPROOTED {
                    return Err(WireError::Malformed);
                }
                EventMsg::PlantGone { id, reason }
            } else {
                EventMsg::Plant(read_plant(&mut r)?)
            }
        }
        SUB_PLANT_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(PLANT_SYNC_COUNT_BITS)? as usize;
            if count > PLANT_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [WirePlant::default(); PLANT_SYNC_BATCH];
            for p in recs.iter_mut().take(count) {
                *p = read_plant(&mut r)?;
            }
            EventMsg::PlantSync {
                reset,
                recs,
                count: count as u8,
            }
        }
        SUB_OVEN => EventMsg::Oven {
            cx: r.read(BUILD_CELL_BITS)? as u16,
            cz: r.read(BUILD_CELL_BITS)? as u16,
            level: r.read(BUILD_LEVEL_BITS)? as u8,
            // Width-exact: every four-bit loc is a deploy slot or an edge.
            loc: r.read(BUILD_LOC_BITS)? as u8,
            lit: r.read_bit()?,
            by: r.read(32)?,
        },
        SUB_KNOCK => {
            let m = EventMsg::Knock {
                cx: r.read(BUILD_CELL_BITS)? as u16,
                cz: r.read(BUILD_CELL_BITS)? as u16,
                level: r.read(BUILD_LEVEL_BITS)? as u8,
                loc: r.read(BUILD_LOC_BITS)? as u8,
                by: r.read(32)?,
            };
            // A knock lands on a door's address — the deploy bound (v40).
            if matches!(m, EventMsg::Knock { loc, .. } if loc > loc_max(true)) {
                return Err(WireError::Malformed);
            }
            m
        }
        // The grant is two bits holding three values, so the fourth is
        // forgeable and refused rather than clamped — a client told it
        // holds rights the sim never granted would draw an open door it
        // cannot open.
        SUB_AUTH => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let grant = r.read(LOCK_GRANT_BITS)? as u8;
            if grant > sim_core::lock::GRANT_FULL {
                return Err(WireError::Malformed);
            }
            EventMsg::Auth {
                cx,
                cz,
                level,
                loc,
                grant,
            }
        }
        // The relay is held to the sender's own rule: `read_text`
        // sanitizes or refuses, so a client never renders a line the
        // server would not have accepted.
        SUB_TAG => {
            let id = r.read(32)?;
            let address = crate::read_address(&mut r)?;
            let name = crate::read_name(&mut r)?;
            let pic = r.read(32)?;
            let guild = crate::read_guild(&mut r)?;
            if address.is_guest() || id & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::Tag {
                id,
                address,
                name,
                pic,
                guild,
            }
        }
        SUB_AGENT => {
            let id = r.read(32)?;
            if id == 0 || id & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::Agent { id }
        }
        SUB_CREW => {
            let id = r.read(32)?;
            let of = r.read(32)?;
            if id == 0 || (id | of) & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::Crew { id, of }
        }
        SUB_HEALED => {
            let by = r.read(32)?;
            let to = r.read(32)?;
            let item = r.read(16)? as u16;
            if !is_player_id(by) || !is_player_id(to) || by == to {
                return Err(WireError::Malformed);
            }
            EventMsg::Healed { by, to, item }
        }
        SUB_BAG_GIVEN => {
            let by = r.read(32)?;
            if !is_player_id(by) {
                return Err(WireError::Malformed);
            }
            EventMsg::BagGiven { by }
        }
        SUB_TEAM => EventMsg::Team(TeamView::read(&mut r)?),
        SUB_TEAM_PINS => {
            let from = r.read(32)?;
            if from == 0 || from & sim_core::limits::MOB_ID_TAG != 0 {
                return Err(WireError::Malformed);
            }
            EventMsg::TeamPins {
                from,
                pins: PinSet::read(&mut r)?,
            }
        }
        SUB_SHOP => {
            let mut view = ShopView {
                key: r.read(32)?,
                coin: r.read(16)? as u16,
                may_edit: r.read_bit()?,
                ..Default::default()
            };
            for row in view.rows.iter_mut() {
                if r.read_bit()? {
                    *row = ShopRow {
                        item: r.read(16)? as u16,
                        lot: r.read(16)? as u16,
                        price: r.read(16)? as u16,
                        have: r.read(16)? as u16,
                    };
                    if row.lot == 0 {
                        return Err(WireError::Malformed);
                    }
                }
            }
            if !view.valid() {
                return Err(WireError::Malformed);
            }
            EventMsg::Shop(view)
        }
        SUB_WIRE => {
            let set = r.read_bit()?;
            let from = r.read(32)?;
            let (to, out, inp) = if set {
                (
                    r.read(32)?,
                    r.read(WIRE_PORT_OUT_BITS)? as u8,
                    r.read(WIRE_PORT_IN_BITS)? as u8,
                )
            } else {
                (0, 0, 0)
            };
            if from == 0
                || (set && to == 0)
                || out as usize >= sim_core::power::MAX_OUTS
                || inp as usize >= sim_core::power::MAX_INS
            {
                return Err(WireError::Malformed);
            }
            EventMsg::Wire {
                from,
                to,
                out,
                inp,
                set,
            }
        }
        SUB_TURRET => {
            let mut view = TurretView {
                key: r.read(32)?,
                may_edit: r.read_bit()?,
                peacekeeper: r.read_bit()?,
                n: r.read(TURRET_AUTH_BITS)? as u8,
                ..Default::default()
            };
            if view.n as usize > view.auth.len() {
                return Err(WireError::Malformed);
            }
            for k in 0..view.n as usize {
                view.auth[k] = r.read(32)?;
            }
            view.gun = r.read(16)? as u16;
            view.ammo = r.read(16)? as u16;
            view.rounds = r.read(16)? as u16;
            view.powered = r.read_bit()?;
            view.power_in = r.read(16)? as u16;
            if !view.valid() {
                return Err(WireError::Malformed);
            }
            EventMsg::Turret(view)
        }
        SUB_SHOP_RESULT => {
            let key = r.read(32)?;
            let op = r.read(2)? as u8;
            let row = r.read(3)? as u8;
            let times = r.read(5)? as u8;
            let code = r.read(4)? as u8;
            if op > sim_core::shop::SHOP_OP_MAX
                || row as usize >= sim_core::limits::SHOP_ROWS
                || times > sim_core::shop::SHOP_TIMES_MAX
                || code as u32 > sim_core::shop::REFUSE_SH_MAX
            {
                return Err(WireError::Malformed);
            }
            EventMsg::ShopResult {
                key,
                op,
                row,
                times,
                code,
            }
        }
        SUB_CHAT => {
            let from = r.read(32)?;
            let channel = Channel::read(&mut r)?;
            EventMsg::Chat {
                from,
                channel,
                text: read_text(&mut r)?,
            }
        }
        SUB_HIT => {
            let victim = r.read(32)?;
            // Range-checked, not masked — `PART_BITS` holds four values
            // and the ladder prices three, so the fourth is refused here
            // rather than folded onto a rung it did not mean. The
            // `HURT_SECTOR_BITS` posture: a marker on the wrong rung
            // teaches the player the wrong thing about their aim, which
            // is worse than no marker.
            let Some(part) = Part::from_bits(r.read(PART_BITS)? as u8) else {
                return Err(WireError::Malformed);
            };
            EventMsg::Hit {
                victim,
                part,
                damage: r.read(16)? as u16,
            }
        }
        SUB_HEALTH => {
            let hp = r.read(16)? as u16;
            let max = r.read(16)? as u16;
            if hp > max {
                return Err(WireError::Malformed);
            }
            EventMsg::Health { hp, max }
        }
        SUB_VITALS => {
            let food = r.read(16)? as u16;
            let water = r.read(16)? as u16;
            let max_food = r.read(16)? as u16;
            let max_water = r.read(16)? as u16;
            if food > max_food || water > max_water {
                return Err(WireError::Malformed);
            }
            EventMsg::Vitals {
                food,
                water,
                max_food,
                max_water,
            }
        }
        SUB_CONSUMED => {
            let item = r.read(16)? as u16;
            let slot = r.read(INV_SLOT_BITS)? as u8;
            if slot as usize >= INV_SLOTS {
                return Err(WireError::Malformed);
            }
            EventMsg::Consumed { item, slot }
        }
        // Zero is "no reason" and 4..=15 name nothing in the sim's ledger
        // — both are refused, not passed through. Narrowed 2026-08-17 with
        // **no version turn**: see the narrowing rule at `PROTO_VER`
        // (lib.rs) — the encoder never let these values out, so no
        // compliant peer's bytes change meaning.
        SUB_CONSUME_REFUSED => {
            let reason = r.read(REFUSE_C_BITS)? as u8;
            if reason == 0 || (reason as u32) > REFUSE_C_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::ConsumeRefused { reason }
        }
        SUB_DRANK => {
            let kind = r.read(DRANK_KIND_BITS)?;
            let a = r.read(16)? as u16;
            let b = r.read(16)? as u16;
            let salt = r.read_bit()?;
            match kind {
                DRANK_KIND_DRINK => {
                    if (a == 0 && b == 0) || salt {
                        return Err(WireError::Malformed);
                    }
                    EventMsg::Drank {
                        water: a,
                        hp_cost: b,
                    }
                }
                DRANK_KIND_FILL if a == 0 && b == 0 => EventMsg::Vessel {
                    poured: false,
                    salt,
                    doused: 0,
                    watered: 0,
                },
                DRANK_KIND_POUR => EventMsg::Vessel {
                    poured: true,
                    salt,
                    doused: a,
                    watered: b,
                },
                _ => return Err(WireError::Malformed),
            }
        }
        SUB_DEATH => {
            let victim = r.read(32)?;
            let killer = r.read(32)?;
            let cause = r.read(DEATH_CAUSE_BITS)? as u8;
            if cause > DEATH_CAUSE_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Death {
                victim,
                killer,
                cause,
                item: r.read(16)? as u16,
                range_cm: r.read(16)? as u16,
                alive_s: r.read(32)?,
            }
        }
        SUB_DEAD => {
            let killer = r.read(32)?;
            let cause = r.read(DEATH_CAUSE_BITS)? as u8;
            if cause > DEATH_CAUSE_MAX {
                return Err(WireError::Malformed);
            }
            let item = r.read(16)? as u16;
            let range_cm = r.read(16)? as u16;
            let alive_s = if r.read_bit()? {
                Some(r.read(32)?)
            } else {
                None
            };
            EventMsg::Dead {
                killer,
                cause,
                item,
                range_cm,
                alive_s,
            }
        }
        SUB_WHEEL_SPIN => {
            let round = r.read(32)?;
            let segment = r.read(WHEEL_SEGMENT_BITS)? as u8;
            if segment as usize >= sim_core::casino::WHEEL_SEGMENTS {
                return Err(WireError::Malformed);
            }
            EventMsg::WheelSpin { round, segment }
        }
        SUB_WHEEL_BET => {
            let colour = r.read(3)? as u8;
            let stake = r.read(16)? as u16;
            let code = r.read(CASINO_CODE_BITS)? as u8;
            if colour as usize >= sim_core::casino::WHEEL_COLOURS
                || code as u32 > sim_core::casino::REFUSE_CA_MAX
            {
                return Err(WireError::Malformed);
            }
            EventMsg::WheelBet {
                colour,
                stake,
                code,
            }
        }
        SUB_WHEEL_PAID => EventMsg::WheelPaid {
            staked: r.read(32)?,
            paid: r.read(32)?,
        },
        SUB_SLOTS => {
            let machine = r.read(2)? as u8;
            let mult = r.read(3)? as u8;
            let code = r.read(CASINO_CODE_BITS)? as u8;
            let reels = r.read(3 * sim_core::casino::REEL_BITS)? as u16;
            let pay = r.read(32)?;
            if machine as usize >= sim_core::town::SLOT_SPOTS.len()
                || mult > sim_core::casino::SLOT_MULT_MAX
                || code as u32 > sim_core::casino::REFUSE_CA_MAX
            {
                return Err(WireError::Malformed);
            }
            EventMsg::Slots {
                machine,
                mult,
                code,
                reels,
                pay,
            }
        }
        SUB_CAPTION => {
            let from = r.read(32)?;
            let line = r.read(16)? as u16;
            let voice = r.read_bit()?;
            let more = r.read_bit()?;
            let channel = Channel::read(&mut r)?;
            let lang = r.read(crate::LANG_BITS)? as u8;
            if lang > crate::LANG_MAX || (!voice && lang == 0) {
                return Err(WireError::Malformed);
            }
            EventMsg::Caption(Caption {
                from,
                line,
                voice,
                more,
                channel,
                lang,
                text: read_text(&mut r)?,
            })
        }
        SUB_ACHIEVEMENT => {
            let set = r.read_bit()?;
            let name = read_text(&mut r)?;
            let desc = if r.read_bit()? {
                Some(read_text(&mut r)?)
            } else {
                None
            };
            let icon = if r.read_bit()? {
                Some(read_text(&mut r)?)
            } else {
                None
            };
            EventMsg::Achievement(Achieved {
                set,
                name,
                desc,
                icon,
                done: r.read(8)? as u8,
                total: r.read(8)? as u8,
            })
        }
        SUB_DEATH_MARK => {
            let at = if r.read_bit()? {
                let qx = r.read(POS_XZ_BITS)? as i32;
                let qz = r.read(POS_XZ_BITS)? as i32;
                Some((qx, qz))
            } else {
                None
            };
            EventMsg::DeathMark { at }
        }
        SUB_MOVED => {
            let from_kind = r.read(CONT_KIND_BITS)? as u8;
            let from_slot = r.read(MOVE_SLOT_BITS)? as u8;
            let to_kind = r.read(CONT_KIND_BITS)? as u8;
            let to_slot = r.read(MOVE_SLOT_BITS)? as u8;
            let count = r.read(16)? as u16;
            let item = r.read(16)? as u16;
            if from_kind > sim_core::inventory::CONT_MAX
                || to_kind > sim_core::inventory::CONT_MAX
                || from_slot as usize >= sim_core::limits::INV_SLOTS
                || to_slot as usize >= sim_core::limits::INV_SLOTS
                || count == 0
            {
                return Err(WireError::Malformed);
            }
            EventMsg::Moved {
                from_kind,
                from_slot,
                to_kind,
                to_slot,
                count,
                item,
            }
        }
        SUB_MOVE_REFUSED => {
            let reason = r.read(REFUSE_M_BITS)? as u8;
            // The reason is checked and the address is not — see
            // `encode_event_move_refused`: a `REFUSE_M_SLOT` refusal
            // exists precisely to carry an address the sim rejected.
            if reason == 0 || (reason as u32) > sim_core::inventory::REFUSE_M_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::MoveRefused {
                reason,
                from_kind: r.read(CONT_KIND_BITS)? as u8,
                from_slot: r.read(MOVE_SLOT_BITS)? as u8,
                to_kind: r.read(CONT_KIND_BITS)? as u8,
                to_slot: r.read(MOVE_SLOT_BITS)? as u8,
            }
        }
        SUB_RESPAWN => EventMsg::Respawn {
            on_bag: r.read_bit()?,
        },
        SUB_WOUNDED => {
            let ticks = r.read(16)? as u16;
            let chance_pm = r.read(CHANCE_PM_BITS)? as u16;
            // Ten bits hold 1023 and the unit stops at 1000: the encoder
            // refuses the gap on our side, and this refuses it from the
            // next sender's.
            if chance_pm as u32 > CHANCE_PM_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Wounded { ticks, chance_pm }
        }
        SUB_EXPOSURE => {
            let wet_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let cold_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let hurting = r.read_bit()?;
            let comfort_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let heat_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let air_c = r.read(8)? as u8 as i8;
            let fel_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let fel_hurting = r.read_bit()?;
            let bleed = r.read(EXPOSURE_PCT_BITS)? as u8;
            let breath_pct = r.read(EXPOSURE_PCT_BITS)? as u8;
            let drowning = r.read_bit()?;
            let mut brew_min = [0u8; sim_core::exposure::BREW_KINDS];
            for m in brew_min.iter_mut() {
                *m = r.read(8)? as u8;
            }
            if wet_pct > 100
                || cold_pct > 100
                || comfort_pct > 100
                || heat_pct > 100
                || fel_pct > 100
                || bleed > 100
                || breath_pct > 100
            {
                return Err(WireError::Malformed);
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
                brew_min,
                breath_pct,
                drowning,
            }
        }
        SUB_ENV => {
            let mode = r.read(3)? as u8;
            let fade_end = r.read(32)? as u64;
            let mut pm = [0u16; 6];
            for v in pm.iter_mut() {
                *v = r.read(WX_PM_BITS)? as u16;
            }
            let wind_dir = r.read(8)? as u8;
            let day_offset = r.read(32)?;
            let env = sim_core::weather::Env {
                mode,
                fade_end,
                from: sim_core::weather::Wx {
                    cloud: pm[0],
                    dark: pm[1],
                    rain: pm[2],
                    fog: pm[3],
                    wind: pm[4],
                    thunder: pm[5],
                    wind_dir,
                },
                day_offset,
            };
            if !env.valid() {
                return Err(WireError::Malformed);
            }
            EventMsg::Env(env)
        }
        SUB_BEACON => {
            let index = r.read(BEACON_INDEX_BITS)? as u8;
            let mut cold = 0;
            let beacon = if r.read_bit()? {
                let b = WireBeacon {
                    at: r.read(32)?,
                    opens_at: r.read(32)?,
                    qx: r.read(POS_XZ_BITS)? as i32,
                    qy: r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS,
                    qz: r.read(POS_XZ_BITS)? as i32,
                    yaw: r.read(8)? as u8,
                    open: r.read_bit()?,
                };
                if b.at == 0 || !b.beacon().sane() {
                    return Err(WireError::Malformed);
                }
                Some(b)
            } else {
                if r.read_bit()? {
                    cold = r.read(32)?;
                    if cold == 0 {
                        return Err(WireError::Malformed);
                    }
                }
                None
            };
            if index as usize >= sim_core::limits::MAX_BEACONS {
                return Err(WireError::Malformed);
            }
            EventMsg::Beacon {
                index,
                beacon,
                cold,
            }
        }
        SUB_ASSIST => {
            let helper = r.read(32)?;
            let target = r.read(32)?;
            let ticks = r.read(16)? as u16;
            if ticks > sim_core::assist::ASSIST_TICKS {
                return Err(WireError::Malformed);
            }
            EventMsg::Assist {
                helper,
                target,
                ticks,
            }
        }
        SUB_RECOVERED => {
            let chance_pm = r.read(CHANCE_PM_BITS)? as u16;
            let hp = r.read(16)? as u16;
            if chance_pm as u32 > CHANCE_PM_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::Recovered { chance_pm, hp }
        }
        SUB_BAG_DROPPED => {
            let b = read_bag(&mut r)?;
            EventMsg::BagDropped {
                id: b.id,
                qx: b.qx,
                qy: b.qy,
                qz: b.qz,
                kind: b.kind,
            }
        }
        SUB_BAG_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(BAG_SYNC_COUNT_BITS)? as usize;
            if count > BAG_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [WireBag::default(); BAG_SYNC_BATCH];
            for rec in recs.iter_mut().take(count) {
                *rec = read_bag(&mut r)?;
            }
            EventMsg::BagSync {
                reset,
                recs,
                count: count as u8,
            }
        }
        SUB_GITEM_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(GITEM_SYNC_COUNT_BITS)? as usize;
            if count > GITEM_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [WireGItem::default(); GITEM_SYNC_BATCH];
            for rec in recs.iter_mut().take(count) {
                *rec = read_gitem(&mut r)?;
            }
            EventMsg::GItemSync {
                reset,
                recs,
                count: count as u8,
            }
        }
        SUB_LODGED_SYNC => {
            let reset = r.read_bit()?;
            let count = r.read(LODGED_SYNC_COUNT_BITS)? as usize;
            if count > LODGED_SYNC_BATCH || (count == 0 && !reset) {
                return Err(WireError::Malformed);
            }
            let mut recs = [WireLodged::default(); LODGED_SYNC_BATCH];
            for rec in recs.iter_mut().take(count) {
                *rec = read_lodged(&mut r)?;
            }
            EventMsg::LodgedSync {
                reset,
                recs,
                count: count as u8,
            }
        }
        SUB_CONT_SYNC => {
            let kind = r.read(CONT_KIND_BITS)? as u8;
            let cont = r.read(32)?;
            let reset = r.read_bit()?;
            let count = r.read(CONT_COUNT_BITS)? as usize;
            // Every refusal the encoder makes, made again — this decoder
            // is the client's, and a server it does not trust is exactly
            // the case a codec is written total for.
            if kind > CONT_MAX
                || count > CONT_SYNC_BATCH
                || (count == 0 && !reset)
                || (kind == CONT_SELF && (cont != 0 || count != 0 || !reset))
            {
                return Err(WireError::Malformed);
            }
            let width = slots_in(kind);
            let mut slots = [InvSlot::default(); CONT_SYNC_BATCH];
            for s in slots.iter_mut().take(count) {
                let slot = r.read(INV_SLOT_BITS)? as u8;
                if slot as usize >= width {
                    return Err(WireError::Malformed);
                }
                *s = InvSlot {
                    slot,
                    stack: read_stack(&mut r)?,
                };
            }
            EventMsg::ContSync {
                kind,
                cont,
                reset,
                slots,
                count: count as u8,
            }
        }
        // The width's fourth value names no `BAG_GONE_*` and is refused —
        // `SUB_CONSUME_REFUSED`'s narrowing, same date, same no-bump
        // reasoning (the narrowing rule at `PROTO_VER`, lib.rs). Until
        // then a forged `why == 3` decoded intact and reached the HUD as
        // a value no rule owns.
        SUB_BAG_REMOVED => {
            let id = r.read(32)?;
            let why = r.read(BAG_GONE_BITS)? as u8;
            if (why as u32) > BAG_GONE_MAX {
                return Err(WireError::Malformed);
            }
            EventMsg::BagRemoved { id, why }
        }
        _ => return Err(WireError::Malformed),
    };
    expect_zero_padding(&mut r)?;
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bag's look comes off its owner (v84): an animal's tagged roster
    /// id names its species, anyone else's bag is a pack.
    #[test]
    fn a_bag_is_a_carcass_exactly_when_an_animal_owned_it() {
        use sim_core::mob::{kind_of, mob_id};
        let mut b = BackpackRec {
            id: 1,
            owner: 7,
            ..BackpackRec::default()
        };
        assert_eq!(WireBag::of(&b).kind, BAG_KIND_PACK);
        assert_eq!(WireBag::of(&b).species(), None);
        for slot in [0usize, 1, 2, 5] {
            b.owner = mob_id(slot);
            assert_eq!(WireBag::of(&b).species(), Some(kind_of(slot)));
        }
        b.owner = sim_core::backpack::SUPPLY_OWNER;
        assert!(WireBag::of(&b).is_crate());
        assert_eq!(WireBag::of(&b).species(), None);
    }
    use sim_core::combat::{WEAR_BODY, WEAR_HEAD};
    use sim_core::inventory::CONT_WEAR;
    use sim_core::inventory::{CONT_BAG, CONT_BOX};
    use sim_core::limits::{BOX_SLOTS, WEAR_SLOTS};

    #[test]
    fn gather_and_slot_change_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_gather(7, 13, 4, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::Gather {
                item: 7,
                added: 13,
                dropped: 4
            }
        );
        let len = encode_event_slot_change(true, 130, 77, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::SlotHarvested { cx: 130, cz: 77 }
        );
        let len = encode_event_slot_change(false, 130, 77, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::SlotRespawned {
                cx: 130,
                cz: 77,
                grown_at: None
            }
        );
        let len = encode_event_slot_respawned(130, 77, Some(0xDEAD_BEEF), &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::SlotRespawned {
                cx: 130,
                cz: 77,
                grown_at: Some(0xDEAD_BEEF)
            }
        );
    }

    /// **The container sync carries condition** (item durability v0, gate
    /// 8) — on both lanes that carry slots, proven by roundtrip equality
    /// against the INPUT and deliberately not against a fixture: the
    /// golden was regenerated from this same encoder, so zeroing the
    /// `cond` write would regenerate a matching golden and stay green
    /// there, while this check reads 0 where it wrote 4 660 and goes red.
    #[test]
    fn a_worn_slot_crosses_both_lanes_with_its_condition() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let worn = InvSlot {
            slot: 3,
            stack: ItemStack {
                item: 7,
                count: 1,
                cond: 0x1234,
                // And a skin (skins v0), for the same reason: a round trip
                // against the input reads 0 where a dropped write loses it.
                skin: 0x0A0B,
                ..ItemStack::EMPTY
            },
        };
        let len = encode_event_inv(&[worn], &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::Inv { slots, .. } => {
                assert_eq!(
                    slots[0].stack.cond, 0x1234,
                    "SUB_INV dropped the condition — a worn tool arrives whole"
                );
                assert_eq!(slots[0].stack.skin, 0x0A0B, "SUB_INV dropped the skin");
            }
            other => panic!("wrong variant: {other:?}"),
        }
        let len = encode_event_cont_sync(CONT_BAG, 5, false, &[worn], &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ContSync { slots, .. } => {
                assert_eq!(
                    slots[0].stack.cond, 0x1234,
                    "SUB_CONT_SYNC dropped the condition — a worn tool in a \
                     container arrives whole"
                );
                assert_eq!(
                    slots[0].stack.skin, 0x0A0B,
                    "SUB_CONT_SYNC dropped the skin — a looted skinned rifle \
                     would draw plain"
                );
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn inv_round_trips_and_refuses_bad_shapes() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut slots = [InvSlot::default(); INV_SLOTS];
        for (i, s) in slots.iter_mut().enumerate() {
            *s = InvSlot {
                slot: i as u8,
                stack: ItemStack {
                    item: i as u16,
                    count: 100 + i as u16,
                    cond: 200 + i as u16,
                    skin: 300 + i as u16,
                    ..ItemStack::EMPTY
                },
            };
        }
        let len = encode_event_inv(&slots, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::Inv { slots: got, count } => {
                assert_eq!(count as usize, INV_SLOTS);
                assert_eq!(got, slots);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert_eq!(encode_event_inv(&[], &mut buf), Err(WireError::Cap));
        let bad = [InvSlot {
            slot: INV_SLOTS as u8,
            stack: ItemStack::default(),
        }];
        assert_eq!(encode_event_inv(&bad, &mut buf), Err(WireError::Range));
    }

    #[test]
    fn slot_sync_full_batch_fits_the_cap() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let cells: [(u16, u16); SLOT_SYNC_BATCH] =
            core::array::from_fn(|i| (i as u16, (i * 3) as u16));
        let len = encode_event_slot_sync(true, &cells, u64::MAX, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::SlotSync {
                reset,
                cells: got,
                grubbed,
                count,
            } => {
                assert!(reset);
                assert_eq!(count as usize, SLOT_SYNC_BATCH);
                assert_eq!(got, cells);
                assert_eq!(grubbed, u64::MAX);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // Empty is only a message when it resets.
        assert!(encode_event_slot_sync(true, &[], 0, &mut buf).is_ok());
        assert_eq!(
            encode_event_slot_sync(false, &[], 0, &mut buf),
            Err(WireError::Cap)
        );
        // A grubbed bit past the batch names no cell.
        assert_eq!(
            encode_event_slot_sync(false, &cells[..3], 0b1000, &mut buf),
            Err(WireError::Range)
        );
    }

    /// **A reduction with no slot is a state the sim cannot mean, and it
    /// is refused at three doors rather than drawn.** `combat::worn_pct`
    /// pays a piece only in the slot its baked row names, so a row saying
    /// "20 %, nowhere" would put a number on the wear panel that the
    /// server will never subtract from a hit — the two ends disagreeing
    /// about protection, which is the container-divergence shape one lane
    /// over. `set` refuses it, the encoder re-refuses it, and a decoder
    /// handed the bytes anyway calls them malformed.
    #[test]
    fn a_reduction_with_no_slot_never_reaches_a_panel() {
        let mut cat = ItemCatalog::EMPTY;
        cat.count = 1;
        assert_eq!(
            cat.set(
                0,
                b"Ghost Plate",
                ItemRow {
                    cond_max: 0,
                    armor_pct: 20,
                    wear_slot: WEAR_NONE,
                    stack_max: 1,
                    ..ItemRow::EMPTY
                },
            ),
            Err(WireError::Range),
            "a reduction that pays in no slot was installed"
        );
        assert_eq!(
            cat.set(
                0,
                b"Overplate",
                ItemRow {
                    cond_max: 0,
                    armor_pct: ARMOR_MAX_PCT as u8 + 1,
                    wear_slot: WEAR_BODY,
                    stack_max: 1,
                    ..ItemRow::EMPTY
                },
            ),
            Err(WireError::Range),
            "a reduction over the sim's own cap was installed"
        );
        assert_eq!(
            cat.set(
                0,
                b"Third Slot",
                ItemRow {
                    cond_max: 0,
                    armor_pct: 10,
                    wear_slot: WEAR_SLOTS as u8 + 1,
                    stack_max: 1,
                    ..ItemRow::EMPTY
                },
            ),
            Err(WireError::Range),
            "a slot the body does not have was installed"
        );

        // The encoder's own door: a table smuggled past `set` by a direct
        // field write still cannot reach the wire.
        cat.set(
            0,
            b"Plate",
            ItemRow {
                cond_max: 0,
                armor_pct: 20,
                wear_slot: WEAR_BODY,
                stack_max: 1,
                ..ItemRow::EMPTY
            },
        )
        .unwrap();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        assert!(encode_event_catalog(&cat, 0, &mut buf).is_ok());
        cat.rows[0].wear_slot = WEAR_NONE;
        assert_eq!(
            encode_event_catalog(&cat, 0, &mut buf),
            Err(WireError::Range),
            "the encoder shipped a pair the sim cannot mean"
        );

        // And the decoder's, against bytes this crate cannot produce.
        // The slot bits are LOCATED rather than counted: encode the same
        // row twice differing only in `wear_slot` (2 = `10` against 1 =
        // `01`, so both bits move) and XOR the two messages. Clearing that
        // mask leaves `armor_pct` untouched and the slot at `WEAR_NONE` —
        // a hand-counted bit offset would be a second copy of the layout
        // and would rot the next time a field lands above it.
        // Head (001) and shirt (110) share no bit, so the mask is every bit
        // of the three-bit field (clothing v1).
        cat.rows[0].wear_slot = sim_core::combat::WEAR_SHIRT;
        let (len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        let body = buf;
        cat.rows[0].wear_slot = WEAR_HEAD;
        let (head_len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        assert_eq!(head_len, len, "the two slots encode at different widths");
        let mut forged = body;
        let mut moved = 0u32;
        for i in 0..len {
            let mask = body[i] ^ buf[i];
            moved += mask.count_ones();
            forged[i] = body[i] & !mask;
        }
        assert_eq!(
            moved, WEAR_SLOT_BITS,
            "changing only the slot moved {moved} bits, not the field's own width"
        );
        assert_eq!(
            decode_event(&forged[..len]),
            Err(WireError::Malformed),
            "the decoder installed a reduction that pays in no slot"
        );
    }

    /// Durability V7 on the wire (v64): a condition ceiling on a stack of
    /// more than one is refused by `set`, by the encoder, and by the
    /// decoder against bytes this crate cannot produce.
    ///
    /// The invariant is `content`'s (validator V7, *first because
    /// everything else leans on it*) and `inventory::resolve` names it as
    /// the reason a merge is never asked to reconcile two conditions. It
    /// only became the wire's business at v64, when the ceiling arrived
    /// here: a row claiming *this hatchet stacks to 30* makes a client
    /// measure 29 units of room in a slot holding one hatchet and aim a
    /// quick-move at it, and the sim answers `REFUSE_M_NO_ROOM` — a
    /// refusal the panel drew as obviously fine.
    ///
    /// **The forged bytes are LOCATED, not counted** — the same technique
    /// the wear-slot half of `a_reduction_with_no_slot_never_reaches_a_panel`
    /// uses, and for the same reason: a hand-counted bit offset is a
    /// second copy of the layout and rots the next time a column lands
    /// above this one.
    #[test]
    fn a_condition_on_a_stack_of_more_than_one_is_refused_at_both_ends() {
        let mut cat = ItemCatalog::EMPTY;
        cat.count = 1;
        assert_eq!(
            cat.set(
                0,
                b"Stacking Hatchet",
                ItemRow {
                    cond_max: 5_000,
                    armor_pct: 0,
                    wear_slot: WEAR_NONE,
                    stack_max: 30,
                    ..ItemRow::EMPTY
                },
            ),
            Err(WireError::Range),
            "a condition item that stacks past one was installed"
        );

        // Locate `stack_max`'s bits: two encodings of one row differing in
        // nothing else, XORed. Both are cond-free, so both are coherent
        // and the encoder will produce them.
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let plain = ItemRow {
            cond_max: 0,
            armor_pct: 0,
            wear_slot: WEAR_NONE,
            stack_max: 1,
            ..ItemRow::EMPTY
        };
        cat.set(0, b"Hatchet", plain).unwrap();
        let (one_len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        let one = buf;
        cat.set(
            0,
            b"Hatchet",
            ItemRow {
                stack_max: u16::MAX,
                ..plain
            },
        )
        .unwrap();
        let (wide_len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        assert_eq!(
            one_len, wide_len,
            "the two ceilings encode at different widths"
        );
        let mut mask = [0u8; MAX_EVENT_MSG_BYTES];
        let mut moved = 0u32;
        for i in 0..one_len {
            mask[i] = one[i] ^ buf[i];
            moved += mask[i].count_ones();
        }
        assert_eq!(
            moved, 15,
            "1 and u16::MAX differ in fifteen bits; the mask found {moved}, \
             so it is not the ceiling's field alone"
        );

        // A legal V7 row — a condition, a stack of one — encodes, and the
        // same bits set on top of it claim a stack of 65,535 with the
        // condition still on it. Nothing in this crate can produce that
        // message; the decoder still has to refuse it.
        cat.set(
            0,
            b"Hatchet",
            ItemRow {
                cond_max: 5_000,
                stack_max: 1,
                ..plain
            },
        )
        .unwrap();
        let (len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        assert_eq!(len, one_len, "the V7 row moved the layout");
        assert!(
            decode_event(&buf[..len]).is_ok(),
            "a condition item stacking to one is the shape content ships"
        );
        for i in 0..len {
            buf[i] ^= mask[i];
        }
        assert_eq!(
            decode_event(&buf[..len]),
            Err(WireError::Malformed),
            "a condition ceiling on a stack of 65,535 was installed from the wire"
        );
    }

    /// The class nibble (v102) holds sixteen patterns over ten classes. The
    /// six past `CLASS_MAX` are refused by `set` and, located by XOR rather
    /// than counted (the V7 test's technique), by the decoder.
    #[test]
    fn a_class_past_the_ledger_is_refused_at_both_ends() {
        let mut cat = ItemCatalog::EMPTY;
        cat.count = 1;
        let row = |class| ItemRow {
            class,
            stack_max: 1,
            ..ItemRow::EMPTY
        };
        assert_eq!(
            cat.set(0, b"Trap", row(CLASS_MAX + 1)),
            Err(WireError::Range),
            "a class past the ledger was installed"
        );
        let mut encode = |class| {
            let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
            cat.set(0, b"Spear", row(class)).unwrap();
            let (len, _) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
            (len, buf)
        };
        let (len, zero) = encode(CLASS_OTHER);
        let (len3, three) = encode(0b0011);
        let (len_top, mut top) = encode(CLASS_MAX);
        assert_eq!((len, len), (len3, len_top), "a class moved the layout");
        match decode_event(&top[..len]).unwrap() {
            EventMsg::Catalog { rows, .. } => assert_eq!(rows[0].class, CLASS_MAX),
            other => panic!("wrong variant: {other:?}"),
        }
        // The top class with its two low bits flipped is one past it.
        assert_eq!(CLASS_MAX ^ 0b0011, CLASS_MAX + 1);
        for i in 0..len {
            top[i] ^= zero[i] ^ three[i];
        }
        assert_eq!(
            decode_event(&top[..len]),
            Err(WireError::Malformed),
            "a class past the ledger was installed from the wire"
        );
    }

    /// The widest speaker — every name full and every topic a priced gift
    /// of the most rows — fits one message, and a plain topic stays plain.
    #[test]
    fn a_speaker_of_priced_gifts_fits_one_message() {
        use sim_core::lore::{MAX_GIFT_ROWS, MAX_TOPICS};
        let name = [b'N'; ARC_NAME_BYTES];
        let title = [b'T'; ARC_NAME_BYTES];
        let topics = [&title[..]; MAX_TOPICS];
        let mut offers = [TopicOffer {
            gift: true,
            n: MAX_GIFT_ROWS as u8,
            catalogs: [u16::MAX; MAX_GIFT_ROWS],
            item: u16::MAX,
            count: u16::MAX,
        }; MAX_TOPICS];
        offers[0] = TopicOffer::default();
        let spot = sim_core::spot::Spot {
            site: sim_core::spot::SITE_MAX,
            nth: u8::MAX,
            x_cm: i16::MIN,
            y_cm: i16::MAX,
            z_cm: -1,
        };
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_arc_place(
            ARC_SPEAKER,
            31,
            32,
            &spot,
            &name,
            &topics,
            &offers,
            0,
            0,
            &mut buf,
        )
        .unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ArcPlace {
                n_topics,
                offers: o,
                ..
            } => {
                assert_eq!(n_topics as usize, MAX_TOPICS);
                assert_eq!(o, offers);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // A plain topic carrying a price is not a thing the wire can say.
        let bad = [TopicOffer {
            count: 5,
            ..TopicOffer::default()
        }];
        assert!(encode_event_arc_place(
            ARC_SPEAKER,
            0,
            1,
            &spot,
            &name,
            &topics[..1],
            &bad,
            0,
            0,
            &mut buf
        )
        .is_err());
    }

    /// The skin drip's worst case — every row priced (the widest coin
    /// arm) with a full-width name — fits the message cap, walks the whole
    /// table, and round-trips row for row.
    #[test]
    fn skin_batches_fit_the_message_cap_and_walk_the_table() {
        let mut cat = SkinCatalog::EMPTY;
        let n = SKIN_BATCH + 3;
        for i in 0..n {
            let name = [b'a' + (i as u8 % 26); MAX_ITEM_NAME_BYTES];
            let row = SkinRow {
                catalog: u16::MAX - i as u16,
                covers: (MAX_ITEM_DEFS - 1 - i) as u16,
                tint: [255, i as u8, 0],
                coin: if i % 2 == 0 { COIN_ELO } else { COIN_ORBS },
                price: u32::MAX - i as u32,
                // Every row painted: the worst case the batch is sized for.
                texture: [0xA5, i as u8, 1, 2, 3, 4, 5, 0xFF],
                unlock: false,
            };
            cat.set(i, &name, row).unwrap();
        }
        cat.count = n as u16;
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut first = 0;
        while first < n {
            let (len, took) = encode_event_skins(&cat, first, &mut buf).unwrap();
            assert!(len <= MAX_EVENT_MSG_BYTES, "a batch of {took} is {len} B");
            match decode_event(&buf[..len]).unwrap() {
                EventMsg::Skins {
                    total,
                    first: f,
                    count,
                    names,
                    lens,
                    rows,
                } => {
                    assert_eq!((total as usize, f as usize), (n, first));
                    for i in 0..count as usize {
                        assert_eq!(rows[i], cat.rows[first + i]);
                        assert_eq!(&names[i][..lens[i] as usize], cat.name(first + i));
                    }
                }
                other => panic!("wrong variant: {other:?}"),
            }
            first += took;
        }
        assert_eq!(
            encode_event_skins(&cat, n, &mut buf),
            Err(WireError::Range),
            "past the end is a server bug, not a message"
        );
    }

    /// A row no server can mean is refused at both ends: a zero id, a price
    /// with no coin, a coin with no price, a fourth coin.
    #[test]
    fn an_incoherent_skin_row_never_crosses() {
        let ok = SkinRow {
            catalog: 4,
            covers: 2,
            tint: [1, 2, 3],
            coin: COIN_NONE,
            price: 0,
            texture: [0; 8],
            unlock: false,
        };
        assert!(ok.coherent());
        assert!(SkinRow { unlock: true, ..ok }.coherent(), "an unlock row");
        for bad in [
            SkinRow { catalog: 0, ..ok },
            SkinRow { price: 5, ..ok },
            SkinRow {
                coin: COIN_ELO,
                ..ok
            },
            SkinRow {
                coin: COIN_JUNK + 1,
                price: 5,
                ..ok
            },
            SkinRow {
                covers: MAX_ITEM_DEFS as u16,
                ..ok
            },
            // An unlock is never worn, so a picture on one names nothing.
            SkinRow {
                unlock: true,
                texture: [1; 8],
                ..ok
            },
        ] {
            assert!(!bad.coherent(), "{bad:?}");
            let mut cat = SkinCatalog::EMPTY;
            assert_eq!(cat.set(0, b"x", bad), Err(WireError::Range));
        }
        // And from the wire side: a hand-built message carrying catalog 0.
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut w = begin(&mut buf, SUB_SKINS).unwrap();
        w.write(1, SKIN_TOTAL_BITS).unwrap();
        w.write(0, SKIN_TOTAL_BITS).unwrap();
        w.write(1, SKIN_COUNT_BITS).unwrap();
        w.write(0, 16).unwrap(); // catalog 0: "no skin" is not a row
        w.write(2, 16).unwrap();
        for _ in 0..3 {
            w.write(9, 8).unwrap();
        }
        w.write(COIN_NONE as u32, COIN_BITS).unwrap();
        w.write(0, 1).unwrap(); // not painted
        w.write(0, 1).unwrap(); // not an unlock
        w.write(1, NAME_LEN_BITS).unwrap();
        w.write(b'x' as u32, 8).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
        // A painted flag over an all-zero hash names no picture (v110).
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut w = begin(&mut buf, SUB_SKINS).unwrap();
        w.write(1, SKIN_TOTAL_BITS).unwrap();
        w.write(0, SKIN_TOTAL_BITS).unwrap();
        w.write(1, SKIN_COUNT_BITS).unwrap();
        w.write(4, 16).unwrap();
        w.write(2, 16).unwrap();
        for _ in 0..3 {
            w.write(9, 8).unwrap();
        }
        w.write(COIN_NONE as u32, COIN_BITS).unwrap();
        w.write(1, 1).unwrap();
        for _ in 0..8 {
            w.write(0, 8).unwrap();
        }
        w.write(1, NAME_LEN_BITS).unwrap();
        w.write(b'x' as u32, 8).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
    }

    #[test]
    fn catalog_batches_walk_the_table_within_cap() {
        let mut cat = ItemCatalog::EMPTY;
        cat.count = 11;
        for i in 0..11usize {
            // Worst-width names so the cap check is honest; ceilings mix
            // zero (no condition) with the full u16 corner, and the armor
            // columns mix both slots with the not-armor row so the batch
            // exercises every value the widths carry.
            let name = [b'a' + (i as u8 % 26); MAX_ITEM_NAME_BYTES];
            let row = ItemRow {
                cond_max: if i % 2 == 0 { 0 } else { u16::MAX - i as u16 },
                armor_pct: if i % 3 == 0 { 0 } else { ARMOR_MAX_PCT as u8 },
                wear_slot: if i % 3 == 0 {
                    WEAR_NONE
                } else {
                    (i % WEAR_SLOTS + 1) as u8
                },
                // The warmth's two corners and the ward's (v130), on worn
                // rows only.
                warmth_pct: match i % 3 {
                    0 => 0,
                    1 => -100,
                    _ => 100,
                },
                ward_pct: if i % 3 == 0 { 0 } else { 100 },
                // The width's corner on every row `coherent` lets carry
                // one (v64): this test's job is the message CAP, so the
                // ceiling column wants its widest legal value here, and
                // V7 pins the odd rows — the ones given a condition
                // above — to a stack of 1.
                stack_max: if i % 2 == 0 { u16::MAX } else { 1 },
                // The eat columns (v81) at their corners, distinct per row
                // so a transposed pair shows up in the round trip below.
                food: u16::MAX - i as u16,
                water: u16::MAX - 2 * i as u16,
                health: u16::MAX - 3 * i as u16,
                // The draw (v82) at its corner, distinct per row.
                draw_ticks: u8::MAX - i as u8,
                nock_ticks: u8::MAX - 2 * i as u8,
                // The oven roles (v89) at the width's corner.
                oven: (1 << OVEN_ROLE_BITS) - 1 - i as u16,
                holster: i % 2 == 0,
                revive: i % 3 == 0,
                use_ticks: u8::MAX - 3 * i as u8,
                pour: i % 4 == 1,
                // The class (v102) from the ledger's top down, distinct per
                // row in the batch.
                class: CLASS_MAX - (i as u8 % (CLASS_MAX + 1)),
                // The damage (v131) at the width's corner, distinct per row.
                damage: u16::MAX - 5 * i as u16,
                // The throw's windup (v157) at the byte's corner.
                hurl_ticks: u8::MAX - 7 * i as u8,
                // The charge (v159) at the item index's corner.
                charged_by: MAX_ITEM_DEFS as u8 - i as u8,
                lob: i % 4 == 2,
                gun: None,
                attach: None,
            };
            cat.set(i, &name, row).unwrap();
        }
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_catalog(&cat, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES, "{len} B over the cap");
        assert_eq!(took, CATALOG_BATCH);
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::Catalog {
                total,
                first,
                count,
                names,
                lens,
                rows,
            } => {
                assert_eq!((total, first, count), (11, 0, CATALOG_BATCH as u8));
                assert_eq!(&names[0][..lens[0] as usize], cat.name(0));
                for (i, &row) in rows.iter().enumerate().take(CATALOG_BATCH) {
                    assert_eq!(row, cat.row(i), "a column drifted at row {i}");
                }
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // The rest, a batch at a time, to the table's end.
        let mut first = took;
        while first < 11 {
            let (_, more) = encode_event_catalog(&cat, first, &mut buf).unwrap();
            assert!((1..=CATALOG_BATCH).contains(&more));
            first += more;
        }
        assert_eq!(first, 11);
        assert_eq!(
            encode_event_catalog(&cat, 11, &mut buf),
            Err(WireError::Range)
        );
    }

    #[test]
    fn weak_mark_round_trips_both_flag_states() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for weak_hit in [false, true] {
            let len = encode_event_weak_mark(0x0141, 0x0087, 0xC3, weak_hit, &mut buf).unwrap();
            assert_eq!(
                decode_event(&buf[..len]).unwrap(),
                EventMsg::WeakMark {
                    cx: 0x0141,
                    cz: 0x0087,
                    mark8: 0xC3,
                    weak_hit,
                }
            );
        }
    }

    #[test]
    fn craft_q_round_trips_and_refuses_bad_jobs() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let jobs = [
            CraftJob {
                recipe: 3,
                remaining: 99,
                skin: 0,
            },
            CraftJob {
                recipe: 0,
                remaining: 1,
                skin: 0,
            },
        ];
        let len = encode_event_craft_q(&jobs, 1234, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::CraftQ {
                jobs: got,
                count,
                eta_ticks,
            } => {
                assert_eq!(count, 2);
                assert_eq!(&got[..2], &[(3, 99), (0, 1)]);
                assert_eq!(eta_ticks, 1234);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // Empty is the "queue cleared" message.
        let len = encode_event_craft_q(&[], 0, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::CraftQ { count, .. } => assert_eq!(count, 0),
            other => panic!("wrong variant: {other:?}"),
        }
        // A dead job, an over-u8 remaining, an out-of-table recipe: Range.
        for bad in [
            CraftJob {
                recipe: 0,
                remaining: 0,
                skin: 0,
            },
            CraftJob {
                recipe: 0,
                remaining: 256,
                skin: 0,
            },
            CraftJob {
                recipe: MAX_RECIPES as u16,
                remaining: 1,
                skin: 0,
            },
        ] {
            assert_eq!(
                encode_event_craft_q(&[bad], 0, &mut buf),
                Err(WireError::Range)
            );
        }
    }

    #[test]
    fn craft_done_and_refused_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_craft_done(9, 3, 2, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::CraftDone {
                item: 9,
                added: 3,
                dropped: 2
            }
        );
        let len = encode_event_craft_refused(4, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::CraftRefused { reason: 4 }
        );
    }

    #[test]
    fn recipes_batches_walk_the_table_within_cap() {
        let cc = CraftContent::probe_fixture();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_recipes(&cc, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        assert_eq!(took, 3, "fixture has 3 rows, all fit one batch");
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::Recipes {
                total,
                first,
                count,
                repair_pct,
                rows,
            } => {
                assert_eq!((total, first, count), (3, 0, 3));
                assert_eq!(repair_pct, cc.repair_pct, "the price rides along");
                assert_eq!(rows[0], cc.recipes[0], "decode rebuilds the sim row");
                assert_eq!(rows[1], cc.recipes[1]);
                assert_eq!(rows[2], cc.recipes[2]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert_eq!(
            encode_event_recipes(&cc, 3, &mut buf),
            Err(WireError::Range),
            "cursor past the table refuses"
        );
        // A row the bake would refuse (zero ticks) refuses here.
        let mut bad = cc;
        bad.recipes[1].ticks = 0;
        assert_eq!(
            encode_event_recipes(&bad, 0, &mut buf),
            Err(WireError::Range)
        );
        // So does a repair price past a whole recipe.
        let mut dear = cc;
        dear.repair_pct = REPAIR_PCT_MAX + 1;
        assert_eq!(
            encode_event_recipes(&dear, 0, &mut buf),
            Err(WireError::Range)
        );
    }

    #[test]
    fn recipes_full_batch_fits_the_cap() {
        // Worst shape: RECIPE_BATCH rows, every input row live at u16 max.
        let mut cc = CraftContent::EMPTY;
        cc.recipe_count = RECIPE_BATCH as u16 + 1;
        for i in 0..cc.recipe_count as usize {
            cc.recipes[i] = RecipeDef {
                output: u16::MAX,
                out_count: 255,
                ticks: 65_535 * sim_core::limits::TICK_HZ,
                station: STATION_MAX,
                // Set, because this is the worst-shape batch test and the
                // bit is one more bit per row: a fixture that left it
                // false would size the batch against a packet the game can
                // actually send one bit wider (research v0).
                blueprint: true,
                // The widest world gate, for the blueprint's reason.
                unlock: sim_core::limits::MAX_UNLOCKS as u8,
                n_inputs: MAX_RECIPE_INPUTS as u8,
                inputs: [(u16::MAX, u16::MAX); MAX_RECIPE_INPUTS],
            };
        }
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_recipes(&cc, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        assert_eq!(took, RECIPE_BATCH);
        let (_, took2) = encode_event_recipes(&cc, took, &mut buf).unwrap();
        assert_eq!(took + took2, cc.recipe_count as usize);
    }

    /// A grid record as the store holds it, in a grid building whose origin
    /// is the world's: its footprint is the one its address names.
    fn grid_rec(cx: u16, cz: u16, level: u8, loc: u8, row: u8) -> (PieceRec, Frame) {
        let frame = Frame::new((0, 0), -3, 0);
        let rec = PieceRec {
            cx,
            cz,
            level,
            loc,
            row,
            id: 4_242,
            bld: 9,
            sock: sim_core::sock::from_grid(0, 0, cx, cz, loc).unwrap(),
            ..PieceRec::default()
        };
        (rec, frame)
    }

    /// A record the grid cannot name — a triangle in a turned building —
    /// filed under the cell its middle stands in, as the store files it.
    fn free_rec(at: LPt, dir: u8, frame: Frame) -> PieceRec {
        let sock = Sock::tri_from(at, dir);
        let (cx, cz) = sim_core::build::anchor_cell(&frame, &sock);
        PieceRec {
            cx,
            cz,
            level: 2,
            loc: LOC_NONE,
            row: 5,
            id: sim_core::build::MAX_PIECE_ID - 1,
            bld: sim_core::limits::MAX_BUILDINGS as u16 - 1,
            sock,
            ..PieceRec::default()
        }
    }

    #[test]
    fn piece_placed_and_build_refused_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (rec, frame) = grid_rec(341, 682, 3, LOC_EDGE_ZLO, 17);
        let len = encode_event_piece_placed(&rec, &frame, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::PiecePlaced { rec, frame }
        );
        // A piece the grid cannot name crosses its footprint.
        let turned = Frame::new((150_000, -2_000), 400, 9_001);
        let tri = free_rec(LPt::new(6 * 400, -6 * 30, 6 * 7, 0), 3, turned);
        let len = encode_event_piece_placed(&tri, &turned, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::PiecePlaced {
                rec: tri,
                frame: turned
            }
        );
        // A record the sim could never hold refuses at encode.
        let bad = PieceRec {
            row: MAX_PIECE_DEFS as u8,
            ..rec
        };
        assert_eq!(
            encode_event_piece_placed(&bad, &frame, &mut buf),
            Err(WireError::Range)
        );
        let len = encode_event_build_refused(4, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::BuildRefused { reason: 4 }
        );
    }

    /// Every plate the sim can produce survives the wire, sign and all
    /// (build plate v1, wire v49).
    ///
    /// **A signed field on a bit writer is where a round trip earns its
    /// keep.** `plate` is written biased and read back by subtracting the
    /// bias, and every way of getting that wrong — the wrong bias, an
    /// unsigned read, a width one bit short — is silent on the value 0, which
    /// is what every fixture in `goldens.rs` carries and what an untouched
    /// column has. A base drawn a storey off the one it is walked on is what
    /// a dropped sign looks like in play.
    #[test]
    fn a_plate_round_trips_through_its_whole_sign() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for plate in -(sim_core::build::PLATE_SINK_MAX_BANDS as i8)
            ..=sim_core::build::PLATE_RISE_MAX_BANDS as i8
        {
            let (rec, frame) = grid_rec(341, 682, 3, LOC_EDGE_ZLO, 17);
            let rec = PieceRec { plate, ..rec };
            let len = encode_event_piece_placed(&rec, &frame, &mut buf).unwrap();
            assert_eq!(
                decode_event(&buf[..len]).unwrap(),
                EventMsg::PiecePlaced { rec, frame },
                "plate {plate} did not survive the wire"
            );
        }
        // And the whole width, past the knobs: the field is deliberately
        // wider than today's limits (`PLATE_BITS` says why), so the values
        // between them and the width must not alias onto legal ones.
        let mut seen = std::collections::BTreeSet::new();
        for plate in -PLATE_BIAS as i8..PLATE_BIAS as i8 {
            let (rec, frame) = grid_rec(1, 1, 0, sim_core::build::LOC_PLANE, 0);
            let rec = PieceRec { plate, ..rec };
            let len = encode_event_piece_placed(&rec, &frame, &mut buf).unwrap();
            let EventMsg::PiecePlaced { rec: back, .. } = decode_event(&buf[..len]).unwrap() else {
                panic!("not a placement")
            };
            assert!(
                seen.insert(back.plate),
                "plate {plate} aliased onto another"
            );
        }
        assert_eq!(seen.len(), 1 << PLATE_BITS);
    }

    #[test]
    fn piece_sync_full_batch_fits_the_cap() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        // Every field at a live value, the hp (v102) across its whole width,
        // and every record the wider kind — a footprint, not an address —
        // so the batch is the worst case.
        let frame = Frame::new((-524_288, 524_287), -2_048, u16::MAX);
        let recs: [(PieceRec, Frame); PIECE_SYNC_BATCH] = core::array::from_fn(|i| {
            let k = i as i32;
            let rec = free_rec(
                LPt::new(-16_380 + 6 * k, 16_374, -6 * k, 6 * k),
                (i % 4) as u8,
                frame,
            );
            let rec = PieceRec {
                level: (i % MAX_BUILD_SOCKETS) as u8,
                row: (i % MAX_PIECE_DEFS) as u8,
                hp: u16::MAX - i as u16 * 2047,
                ..rec
            };
            (rec, frame)
        });
        let len = encode_event_piece_sync(true, &recs, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::PieceSync {
                reset,
                recs: got,
                frames,
                count,
            } => {
                assert!(reset);
                assert_eq!(count as usize, PIECE_SYNC_BATCH);
                for (i, (rec, frame)) in recs.iter().enumerate() {
                    assert_eq!((got[i], frames[i]), (*rec, *frame));
                }
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // Empty is only a message when it resets.
        assert!(encode_event_piece_sync(true, &[], &mut buf).is_ok());
        assert_eq!(
            encode_event_piece_sync(false, &[], &mut buf),
            Err(WireError::Cap)
        );
    }

    /// The loose-stack batch at its widest (v114): every record a stack
    /// still flying AND carrying a condition and a skin, every field at the
    /// top of its range — and the same batch as arrows stuck where they
    /// went in, the throw's narrower twin. Both must encode inside the
    /// message cap and come back whole — the const assert beside
    /// `GITEM_SYNC_COUNT_BITS` sums the widths, this measures the bytes.
    #[test]
    fn gitem_sync_widest_batch_fits_the_cap() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let flying: [WireGItem; GITEM_SYNC_BATCH] = core::array::from_fn(|i| WireGItem {
            id: u32::MAX - i as u32,
            qx: (1 << POS_XZ_BITS) - 1,
            qy: (1 << POS_Y_BITS) - 1 - POS_Y_BIAS,
            qz: (1 << POS_XZ_BITS) - 1 - i as i32,
            item: (MAX_ITEM_DEFS - 1 - i) as u16,
            count: u16::MAX,
            dir: [0; 3],
            cond: u16::MAX - i as u16,
            skin: u16::MAX - 2 * i as u16,
            toss: Some(WireToss {
                born_lo: u8::MAX - i as u8,
                from: [
                    -(sim_core::grounditem::TOSS_XZ_MAX_Q as i16),
                    sim_core::grounditem::TOSS_Y_MAX_Q as i16 - i as i16,
                    sim_core::grounditem::TOSS_XZ_MAX_Q as i16,
                ],
            }),
        });
        let stuck: [WireGItem; GITEM_SYNC_BATCH] = core::array::from_fn(|i| WireGItem {
            dir: [-128, 127, -(i as i8) - 1],
            toss: None,
            ..flying[i]
        });
        for recs in [flying, stuck] {
            let len = encode_event_gitem_sync(true, &recs, &mut buf).unwrap();
            assert!(len <= MAX_EVENT_MSG_BYTES);
            match decode_event(&buf[..len]).unwrap() {
                EventMsg::GItemSync {
                    reset,
                    recs: got,
                    count,
                } => {
                    assert!(reset);
                    assert_eq!(count as usize, GITEM_SYNC_BATCH);
                    assert_eq!(got, recs);
                }
                other => panic!("wrong variant: {other:?}"),
            }
        }

        // Litter pays one bit for the condition it does not have, and a
        // sheet's target survives the trip.
        let lying = WireGItem {
            id: 9,
            qx: 100,
            qz: 200,
            item: 3,
            count: 1,
            ..WireGItem::default()
        };
        let sheet = WireGItem { cond: 42, ..lying };
        let bare = encode_event_gitem_sync(false, &[lying], &mut buf).unwrap();
        let with = encode_event_gitem_sync(false, &[sheet], &mut buf).unwrap();
        assert!(with > bare, "the condition took no room");
        match decode_event(&buf[..with]).unwrap() {
            EventMsg::GItemSync { recs, count, .. } => {
                assert_eq!(count, 1);
                assert_eq!(recs[0], sheet);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // Forged by hand: the condition bit set over a zero condition. The
        // encoder never writes it (zero IS no condition), so the decoder
        // refuses it rather than holding a record two spellings can mean.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_GITEM_SYNC, SUB_BITS).unwrap();
        w.write_bit(false).unwrap();
        w.write(1, GITEM_SYNC_COUNT_BITS).unwrap();
        w.write(9, 32).unwrap();
        w.write(100, POS_XZ_BITS).unwrap();
        w.write(POS_Y_BIAS as u32, POS_Y_BITS).unwrap();
        w.write(200, POS_XZ_BITS).unwrap();
        w.write(3, 16).unwrap();
        w.write(1, 16).unwrap();
        w.write_bit(false).unwrap();
        w.write_bit(true).unwrap();
        w.write(0, 16).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));

        // The skin (v102), the condition's twin: a dropped skinned item
        // crosses wearing it, beside a condition or alone, and costs plain
        // litter one bit.
        for rec in [
            WireGItem {
                skin: 0x0A61,
                ..lying
            },
            WireGItem {
                skin: 0x0A61,
                ..sheet
            },
        ] {
            let with = encode_event_gitem_sync(false, &[rec], &mut buf).unwrap();
            assert!(with > bare, "the skin took no room");
            match decode_event(&buf[..with]).unwrap() {
                EventMsg::GItemSync { recs, count, .. } => {
                    assert_eq!(count, 1);
                    assert_eq!(recs[0], rec);
                }
                other => panic!("wrong variant: {other:?}"),
            }
        }
        // And forged the same way: the skin bit set over a zero skin.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_GITEM_SYNC, SUB_BITS).unwrap();
        w.write_bit(false).unwrap();
        w.write(1, GITEM_SYNC_COUNT_BITS).unwrap();
        w.write(9, 32).unwrap();
        w.write(100, POS_XZ_BITS).unwrap();
        w.write(POS_Y_BIAS as u32, POS_Y_BITS).unwrap();
        w.write(200, POS_XZ_BITS).unwrap();
        w.write(3, 16).unwrap();
        w.write(1, 16).unwrap();
        w.write_bit(false).unwrap();
        w.write_bit(false).unwrap();
        w.write_bit(true).unwrap();
        w.write(0, 16).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
    }

    /// The throw (v114) crosses whole with every sign and costs a lying
    /// stack one bit, and neither end holds one beside a stuck arrow's
    /// angle or with the hand further off than the sim keeps.
    #[test]
    fn gitem_toss_roundtrips_and_refuses_a_bad_shape() {
        use sim_core::grounditem::{TOSS_XZ_MAX_Q as XZ, TOSS_Y_MAX_Q as Y};
        let (xz, y) = (XZ as i16, Y as i16);
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let lying = WireGItem {
            id: 9,
            qx: 100,
            qz: 200,
            item: 3,
            count: 1,
            ..WireGItem::default()
        };
        let bare = encode_event_gitem_sync(false, &[lying], &mut buf).unwrap();
        for from in [[-xz, -y, xz], [xz, y, -xz], [0, -1, 0], [-1, 0, 1]] {
            let rec = WireGItem {
                toss: Some(WireToss {
                    born_lo: 0xA5,
                    from,
                }),
                ..lying
            };
            let with = encode_event_gitem_sync(false, &[rec], &mut buf).unwrap();
            assert!(with > bare, "the throw took no room");
            match decode_event(&buf[..with]).unwrap() {
                EventMsg::GItemSync { recs, count, .. } => {
                    assert_eq!(count, 1);
                    assert_eq!(recs[0], rec);
                }
                other => panic!("wrong variant: {other:?}"),
            }
        }
        let thrown = |from| WireGItem {
            toss: Some(WireToss { born_lo: 1, from }),
            ..lying
        };
        for from in [[xz + 1, 0, 0], [0, -y - 1, 0], [0, 0, -xz - 1]] {
            let far = encode_event_gitem_sync(false, &[thrown(from)], &mut buf);
            assert_eq!(far, Err(WireError::Range), "{from:?}");
        }
        let stuck = WireGItem {
            dir: [0, -1, 127],
            ..thrown([0; 3])
        };
        assert_eq!(
            encode_event_gitem_sync(false, &[stuck], &mut buf),
            Err(WireError::Range)
        );
        // Forged by hand: a stuck arrow's angle with the throw's bit after.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_GITEM_SYNC, SUB_BITS).unwrap();
        w.write_bit(false).unwrap();
        w.write(1, GITEM_SYNC_COUNT_BITS).unwrap();
        w.write(9, 32).unwrap();
        w.write(100, POS_XZ_BITS).unwrap();
        w.write(POS_Y_BIAS as u32, POS_Y_BITS).unwrap();
        w.write(200, POS_XZ_BITS).unwrap();
        w.write(3, 16).unwrap();
        w.write(1, 16).unwrap();
        w.write_bit(true).unwrap();
        for d in [0u32, 0xFF, 0x7F] {
            w.write(d, 8).unwrap();
        }
        w.write_bit(false).unwrap();
        w.write_bit(false).unwrap();
        w.write_bit(true).unwrap();
        w.write(1, TOSS_BORN_BITS).unwrap();
        for bits in [TOSS_XZ_BITS, TOSS_Y_BITS, TOSS_XZ_BITS] {
            w.write(1 << (bits - 1), bits).unwrap();
        }
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
    }

    /// A team (v108) crosses whole, and neither end takes a shape the
    /// shard cannot mean: a leader who is not a member, a member twice, a
    /// position off the island's 12 bits, or members with no leader.
    #[test]
    fn team_roundtrips_and_refuses_a_bad_shape() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let full = {
            let mut v = TeamView::NONE;
            v.leader = 0x0100_0001;
            v.count = TEAM_MAX as u8;
            for (i, m) in v.members.iter_mut().enumerate() {
                *m = TeamMember {
                    id: 0x0100_0001 + i as u32,
                    state: (i % 3) as u8,
                    x_m: TEAM_POS_MAX_M,
                    z_m: i as u16,
                };
            }
            v
        };
        for view in [TeamView::NONE, full, {
            let mut v = TeamView::NONE;
            v.invite = 77;
            v
        }] {
            let len = encode_event_team(&view, &mut buf).unwrap();
            assert_eq!(decode_event(&buf[..len]), Ok(EventMsg::Team(view)));
        }
        let mut no_leader = full;
        no_leader.leader = 9;
        let mut twice = full;
        twice.members[1].id = twice.members[0].id;
        let mut far = full;
        far.members[2].x_m = TEAM_POS_MAX_M + 1;
        let mut headless = full;
        headless.leader = 0;
        let mut ghost = TeamView::NONE;
        ghost.members[0].id = 5;
        for bad in [no_leader, twice, far, headless, ghost] {
            assert_eq!(encode_event_team(&bad, &mut buf), Err(WireError::Range));
        }
    }

    /// A teammate's marks (v157) cross with whose they are, an empty set
    /// included, and neither end takes a set from nobody or an animal or
    /// past the cap.
    #[test]
    fn team_pins_name_their_owner() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut pins = PinSet::NONE;
        let from = crate::player_id(3, 7);
        let len = encode_event_team_pins(from, &pins, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]),
            Ok(EventMsg::TeamPins { from, pins })
        );
        for i in 0..crate::PINS_MAX as u16 {
            let pin = crate::WirePin::new(4000 + i, 9, 1, 2, "MEET").unwrap();
            assert!(pins.push(pin));
        }
        let len = encode_event_team_pins(from, &pins, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]),
            Ok(EventMsg::TeamPins { from, pins })
        );
        let mob = sim_core::limits::MOB_ID_TAG | 1;
        for by in [0, mob] {
            assert_eq!(
                encode_event_team_pins(by, &pins, &mut buf),
                Err(WireError::Range)
            );
            let mut w = begin(&mut buf, SUB_TEAM_PINS).unwrap();
            w.write(by, 32).unwrap();
            w.write(0, 3).unwrap();
            let len = w.finish();
            assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
        }
        let mut w = begin(&mut buf, SUB_TEAM_PINS).unwrap();
        w.write(from, 32).unwrap();
        w.write(crate::PINS_MAX as u32 + 1, 3).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
    }

    /// A heal by another player (v157) crosses with the healer, the one
    /// healed and the item, and neither end takes one from or to nobody or
    /// an animal, or a player on themself.
    #[test]
    fn healed_names_the_healer_the_healed_and_the_item() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_healed(0x0001_2307, 0x0000_0402, 0x0102, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]),
            Ok(EventMsg::Healed {
                by: 0x0001_2307,
                to: 0x0000_0402,
                item: 0x0102
            })
        );
        let mob = sim_core::limits::MOB_ID_TAG | 1;
        for (by, to) in [(0, 7), (mob, 7), (7, 0), (7, mob), (7, 7)] {
            assert_eq!(
                encode_event_healed(by, to, 1, &mut buf),
                Err(WireError::Range),
                "{by:#x} -> {to:#x}"
            );
            let mut w = begin(&mut buf, SUB_HEALED).unwrap();
            w.write(by, 32).unwrap();
            w.write(to, 32).unwrap();
            w.write(1, 16).unwrap();
            let len = w.finish();
            assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
        }
    }

    /// A bag given (v157) crosses with its giver, and neither end takes
    /// one from nobody or an animal.
    #[test]
    fn bag_given_names_the_giver() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_bag_given(0x0001_2307, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]),
            Ok(EventMsg::BagGiven { by: 0x0001_2307 })
        );
        let mob = sim_core::limits::MOB_ID_TAG | 1;
        for by in [0, mob] {
            assert_eq!(encode_event_bag_given(by, &mut buf), Err(WireError::Range));
            let mut w = begin(&mut buf, SUB_BAG_GIVEN).unwrap();
            w.write(by, 32).unwrap();
            let len = w.finish();
            assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
        }
    }

    /// An agent's crew mark (v154) crosses with its commander or none, and
    /// neither end takes one for nobody or an animal.
    #[test]
    fn crew_marks_an_agent_with_its_commander_or_none() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for of in [0x0000_0402, 0] {
            let len = encode_event_crew(0x0001_2307, of, &mut buf).unwrap();
            assert_eq!(
                decode_event(&buf[..len]),
                Ok(EventMsg::Crew {
                    id: 0x0001_2307,
                    of
                })
            );
        }
        let mob = sim_core::limits::MOB_ID_TAG | 1;
        assert_eq!(encode_event_crew(0, 1, &mut buf), Err(WireError::Range));
        assert_eq!(encode_event_crew(mob, 1, &mut buf), Err(WireError::Range));
        assert_eq!(encode_event_crew(1, mob, &mut buf), Err(WireError::Range));
    }

    /// An agent's mark (v107) crosses for a guest-shaped id, and neither
    /// end takes one for nobody or for an animal.
    #[test]
    fn agent_marks_a_guest_and_refuses_nobody_and_animals() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let id = 0x0001_2307;
        let len = encode_event_agent(id, &mut buf).unwrap();
        assert_eq!(decode_event(&buf[..len]), Ok(EventMsg::Agent { id }));
        let mob = sim_core::limits::MOB_ID_TAG | 7;
        for bad in [0, mob] {
            assert_eq!(encode_event_agent(bad, &mut buf), Err(WireError::Range));
            // Forged: the encoder would not write it, so the decoder will
            // not take it either.
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_EVENT, KIND_BITS).unwrap();
            w.write(SUB_AGENT, SUB_BITS).unwrap();
            w.write(bad, 32).unwrap();
            let n = w.finish();
            assert_eq!(decode_event(&buf[..n]), Err(WireError::Malformed));
        }
    }

    /// A worn piece's skin crosses (v102) so a skinned tunic is drawn
    /// skinned on the body; an unskinned slot costs a bit; and a skin on an
    /// empty slot is refused both ways, as is the bit set over a zero.
    #[test]
    fn worn_carries_each_pieces_skin() {
        use sim_core::gather::NO_ITEM;
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let id = 0x0100_0007;
        let mut items = [NO_ITEM; WEAR_SLOTS];
        let mut skins = [0u16; WEAR_SLOTS];
        items[0] = 41;
        items[WEAR_SLOTS - 1] = 40;
        let bare = encode_event_worn(id, &items, &skins, &mut buf).unwrap();
        skins[WEAR_SLOTS - 1] = 0x0B72;
        let len = encode_event_worn(id, &items, &skins, &mut buf).unwrap();
        assert!(len > bare, "the skin took no room");
        assert_eq!(
            decode_event(&buf[..len]),
            Ok(EventMsg::Worn { id, items, skins })
        );

        let mut empty = items;
        empty[WEAR_SLOTS - 1] = NO_ITEM;
        assert_eq!(
            encode_event_worn(id, &empty, &skins, &mut buf),
            Err(WireError::Range),
            "a skin on an empty slot"
        );
        // Forged: the same, and a set bit over a zero skin.
        for (item, skin) in [(NO_ITEM, 0x0B72u32), (40, 0)] {
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_EVENT, KIND_BITS).unwrap();
            w.write(SUB_WORN, SUB_BITS).unwrap();
            w.write(id, 32).unwrap();
            for _ in 0..WEAR_SLOTS {
                w.write(item as u32, 16).unwrap();
                w.write_bit(true).unwrap();
                w.write(skin, 16).unwrap();
            }
            let len = w.finish();
            assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
        }
    }

    #[test]
    fn piece_defs_batches_walk_the_table_within_cap() {
        let bc = BuildContent::probe_fixture();
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_piece_defs(&bc, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        // Seven rows since twig v0, against a six-row batch — so the
        // fixture no longer fits one message and this test walks the
        // cursor, which it never did before and which is the thing the
        // batching exists for.
        assert_eq!(took, PIECE_DEFS_BATCH, "the first batch is full");
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::PieceDefs {
                total,
                first,
                count,
                repair_pct,
                rows,
            } => {
                assert_eq!((total, first, count), (7, 0, PIECE_DEFS_BATCH as u8));
                assert_eq!(repair_pct, bc.repair_pct, "the price rides along");
                assert_eq!(rows[0], bc.pieces[0], "decode rebuilds the sim row");
                assert_eq!(rows[PIECE_DEFS_BATCH - 1], bc.pieces[PIECE_DEFS_BATCH - 1]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // The remainder rides the second batch, and the cursor lands it at
        // the row the first one stopped on.
        let (len, took) = encode_event_piece_defs(&bc, PIECE_DEFS_BATCH, &mut buf).unwrap();
        assert_eq!(took, 1, "one row left over");
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::PieceDefs {
                total,
                first,
                count,
                repair_pct,
                rows,
            } => {
                assert_eq!((total, first, count), (7, PIECE_DEFS_BATCH as u8, 1));
                assert_eq!(repair_pct, bc.repair_pct, "on every batch, not the first");
                assert_eq!(rows[0], bc.pieces[PIECE_DEFS_BATCH]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert_eq!(
            encode_event_piece_defs(&bc, 7, &mut buf),
            Err(WireError::Range),
            "cursor past the table refuses"
        );
        // A row the bake would refuse (hp 0) refuses here.
        let mut bad = bc;
        bad.pieces[1].hp = 0;
        assert_eq!(
            encode_event_piece_defs(&bad, 0, &mut buf),
            Err(WireError::Range)
        );
        // So does a percent content would refuse; an unbaked 0 crosses.
        let mut bad = bc;
        bad.repair_pct = REPAIR_PCT_MAX + 1;
        assert_eq!(
            encode_event_piece_defs(&bad, 0, &mut buf),
            Err(WireError::Range)
        );
        let mut unbaked = bc;
        unbaked.repair_pct = 0;
        let (len, _) = encode_event_piece_defs(&unbaked, 0, &mut buf).unwrap();
        assert!(matches!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::PieceDefs { repair_pct: 0, .. }
        ));
        // A forged 101..=127 is refused at decode: the percent sits right
        // after the header, so overwrite it in a real frame.
        let (len, _) = encode_event_piece_defs(&bc, 0, &mut buf).unwrap();
        let mut forged = buf;
        let at =
            (KIND_BITS + SUB_BITS + 2 * PIECE_DEFS_TOTAL_BITS + PIECE_DEFS_COUNT_BITS) as usize;
        for b in 0..REPAIR_PCT_BITS as usize {
            let bit = at + b;
            forged[bit / 8] |= 0x80 >> (bit % 8);
        }
        assert_eq!(decode_event(&forged[..len]), Err(WireError::Malformed));
        // The full 18-row alpha shape drips in three batches.
        let mut full = BuildContent::EMPTY;
        full.piece_count = 18;
        for i in 0..18 {
            full.pieces[i] = PieceDef {
                shape: (i % 6) as u8,
                material: (i % 4) as u8,
                hp: u16::MAX,
                n_costs: MAX_PIECE_COSTS as u8,
                costs: [(u16::MAX, u16::MAX); MAX_PIECE_COSTS],
            };
        }
        let (len, took) = encode_event_piece_defs(&full, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        assert_eq!(took, PIECE_DEFS_BATCH);
        let (_, took2) = encode_event_piece_defs(&full, took, &mut buf).unwrap();
        let (_, took3) = encode_event_piece_defs(&full, took + took2, &mut buf).unwrap();
        assert_eq!(took + took2 + took3, 18);
    }

    #[test]
    fn deploy_placed_sync_and_refused_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let rec = DeployRec {
            cx: 341,
            cz: 682,
            level: 1,
            loc: sim_core::build::LOC_PLANE,
            row: 7,
            hp: 1234,
            skin: 22,
            ..DeployRec::default()
        };
        let len = encode_event_deploy_placed(&rec, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::DeployPlaced { rec },
            "hp crosses (v102); owner/uh stay sim-side and decode as defaults"
        );
        // A record the sim could never hold refuses at encode.
        let bad = DeployRec {
            row: MAX_DEPLOY_DEFS as u8,
            ..rec
        };
        assert_eq!(
            encode_event_deploy_placed(&bad, &mut buf),
            Err(WireError::Range)
        );

        // A full sync batch fits the cap; empty only resets.
        let recs: [DeployRec; DEPLOY_SYNC_BATCH] = core::array::from_fn(|i| DeployRec {
            cx: i as u16 * 41,
            cz: 1023 - i as u16,
            level: (i % MAX_BUILD_SOCKETS) as u8,
            loc: (i % 4) as u8,
            row: (i % MAX_DEPLOY_DEFS) as u8,
            hp: u16::MAX - i as u16 * 2731,
            // Every record skinned: the widest batch still fits (v143).
            skin: u16::MAX - i as u16,
            ..DeployRec::default()
        });
        let len = encode_event_deploy_sync(true, &recs, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::DeploySync {
                reset,
                recs: got,
                count,
            } => {
                assert!(reset);
                assert_eq!(count as usize, DEPLOY_SYNC_BATCH);
                assert_eq!(got, recs);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert!(encode_event_deploy_sync(true, &[], &mut buf).is_ok());
        assert_eq!(
            encode_event_deploy_sync(false, &[], &mut buf),
            Err(WireError::Cap)
        );

        let len = encode_event_deploy_refused(7, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::DeployRefused { reason: 7 }
        );
    }

    #[test]
    fn deploy_defs_batches_walk_the_table_within_cap() {
        let dc = DeployContent::probe_fixture();
        let heat = sim_core::exposure::ExposureContent::probe_fixture().heat_radius_cm;
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let (len, took) = encode_event_deploy_defs(&dc, heat, 0, &mut buf).unwrap();
        assert!(len <= MAX_EVENT_MSG_BYTES);
        assert_eq!(took, 8, "fixture has 8 rows, all fit one batch");
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::DeployDefs {
                total,
                first,
                count,
                heat_radius_cm,
                rows,
            } => {
                assert_eq!((total, first, count), (8, 0, 8));
                assert_eq!(heat_radius_cm, heat, "the fire's reach rides along");
                assert_eq!(rows[0], dc.defs[0], "decode rebuilds the sim row");
                assert_eq!(rows[3], dc.defs[3]);
                // The oven row (oven v0), the code lock (lock v1), the
                // recycler (recycler v0) and the research table (research
                // v0) — the fixture's newest, and therefore the ones a
                // batch walk would drop off the end. The last two carry
                // archetypes that did not fit the old three-bit field, so
                // this is where an `ARCH_BITS` left at 3 would surface.
                assert_eq!(rows[4], dc.defs[4]);
                assert_eq!(rows[5], dc.defs[5]);
                assert_eq!(rows[6], dc.defs[6]);
                assert_eq!(rows[7], dc.defs[7]);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        assert_eq!(
            encode_event_deploy_defs(&dc, heat, 8, &mut buf),
            Err(WireError::Range),
            "cursor past the table refuses"
        );
        // A row the bake would refuse (hp 0) refuses here.
        let mut bad = dc;
        bad.defs[1].hp = 0;
        assert_eq!(
            encode_event_deploy_defs(&bad, heat, 0, &mut buf),
            Err(WireError::Range)
        );
        // A cost count past the table refuses too — the decoder bounds it
        // at `MAX_DEPLOY_COSTS`, so an encoder that wrote more would emit
        // a message its own reader calls malformed.
        let mut wide = dc;
        wide.defs[0].n_costs = MAX_DEPLOY_COSTS as u8 + 1;
        assert_eq!(
            encode_event_deploy_defs(&wide, heat, 0, &mut buf),
            Err(WireError::Range)
        );
        // A matter past the ledger refuses rather than wrapping into a
        // live one in `MATTER_BITS`.
        let mut odd = dc;
        odd.defs[2].matter = MATTER_MAX + 1;
        assert_eq!(
            encode_event_deploy_defs(&odd, heat, 0, &mut buf),
            Err(WireError::Range)
        );

        // The worst batch this subtype can emit still fits the cap: a full
        // `DEPLOY_DEFS_BATCH` of rows each carrying the maximum cost rows.
        // The price rows are new in v21 and they are the widest part of the
        // row, so the cap needs asserting rather than assuming.
        let mut full = DeployContent::EMPTY;
        full.def_count = DEPLOY_DEFS_BATCH as u16;
        for (n, row) in full.defs.iter_mut().take(DEPLOY_DEFS_BATCH).enumerate() {
            *row = DeployDef {
                arch: sim_core::deploy::ARCH_BOX,
                placement: sim_core::deploy::PLACE_ANY,
                hp: u16::MAX,
                matter: sim_core::deploy::MATTER_MAX,
                item: u16::MAX,
                n_costs: MAX_DEPLOY_COSTS as u8,
                costs: [(u16::MAX, u16::MAX); MAX_DEPLOY_COSTS],
            };
            let _ = n;
        }
        let (len, took) = encode_event_deploy_defs(&full, u16::MAX, 0, &mut buf).unwrap();
        assert_eq!(took, DEPLOY_DEFS_BATCH, "a full batch rides");
        assert!(
            len <= MAX_EVENT_MSG_BYTES,
            "a full priced deploy-defs batch is {len} B against a \
             {MAX_EVENT_MSG_BYTES} B cap"
        );
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::DeployDefs {
                heat_radius_cm,
                rows,
                ..
            } => {
                assert_eq!(heat_radius_cm, u16::MAX, "the reach's top survives");
                assert_eq!(
                    rows[DEPLOY_DEFS_BATCH - 1],
                    full.defs[DEPLOY_DEFS_BATCH - 1]
                )
            }
            other => panic!("wrong variant: {other:?}"),
        }
        // Every row at the declared cap must survive the complete batched walk.
        let mut full = DeployContent::EMPTY;
        full.def_count = MAX_DEPLOY_DEFS as u16;
        for i in 0..MAX_DEPLOY_DEFS {
            full.defs[i] = DeployDef {
                arch: (i % 10) as u8,
                placement: (i % 4) as u8,
                hp: u16::MAX,
                matter: (i % 4) as u8,
                item: u16::MAX,
                ..DeployDef::INERT
            };
        }
        let mut first = 0;
        while first < MAX_DEPLOY_DEFS {
            let (len, took) = encode_event_deploy_defs(&full, heat, first, &mut buf).unwrap();
            assert!(len <= MAX_EVENT_MSG_BYTES);
            assert_eq!(took, DEPLOY_DEFS_BATCH.min(MAX_DEPLOY_DEFS - first));
            match decode_event(&buf[..len]).unwrap() {
                EventMsg::DeployDefs {
                    first: start,
                    count,
                    heat_radius_cm,
                    rows,
                    ..
                } => {
                    assert_eq!(start as usize, first);
                    assert_eq!(heat_radius_cm, heat, "on every batch, not the first");
                    assert_eq!(count as usize, took);
                    assert_eq!(&rows[..took], &full.defs[first..first + took]);
                }
                other => panic!("wrong variant: {other:?}"),
            }
            first += took;
        }
        assert_eq!(first, MAX_DEPLOY_DEFS);
    }

    #[test]
    fn removals_and_stock_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for piece in [true, false] {
            let len = encode_event_removed(piece, 341, 682, 2, LOC_EDGE_ZLO, &mut buf).unwrap();
            let want = if piece {
                EventMsg::PieceRemoved {
                    cx: 341,
                    cz: 682,
                    level: 2,
                    loc: LOC_EDGE_ZLO,
                }
            } else {
                EventMsg::DeployRemoved {
                    cx: 341,
                    cz: 682,
                    level: 2,
                    loc: LOC_EDGE_ZLO,
                }
            };
            assert_eq!(decode_event(&buf[..len]).unwrap(), want);
        }
        assert_eq!(
            encode_event_removed(true, 2048, 0, 0, 0, &mut buf),
            Err(WireError::Range)
        );

        // The raid's progress message, both stores (the row field is a
        // different width in each), and every out-of-range face of it.
        for deploy in [false, true] {
            let row = if deploy { 15 } else { 31 };
            let len =
                encode_event_struct_hit(deploy, 341, 682, 2, LOC_EDGE_ZLO, row, 40, 710, &mut buf)
                    .unwrap();
            assert_eq!(
                decode_event(&buf[..len]).unwrap(),
                EventMsg::StructHit {
                    deploy,
                    cx: 341,
                    cz: 682,
                    level: 2,
                    loc: LOC_EDGE_ZLO,
                    damage: 40,
                    left: 710,
                }
            );
        }
        assert_eq!(
            encode_event_struct_hit(false, 2048, 0, 0, 0, 0, 1, 1, &mut buf),
            Err(WireError::Range),
            "cell past the grid"
        );
        assert_eq!(
            encode_event_struct_hit(false, 0, 0, MAX_BUILD_SOCKETS as u8, 0, 0, 1, 1, &mut buf),
            Err(WireError::Range),
            "level past the grid"
        );
        // The loc bound is the STORE's since v40: the piece side reaches
        // the diagonals, the deploy side still ends at the straight edges
        // — a deploy hit on a triangle address is a forged address.
        assert_eq!(
            encode_event_struct_hit(
                false,
                0,
                0,
                0,
                sim_core::build::LOC_NONE + 1,
                0,
                1,
                1,
                &mut buf
            ),
            Err(WireError::Range),
            "loc past the piece store's (LOC_NONE, v134)"
        );
        // Every four-bit loc names a deploy since v89 (the body slots),
        // so the value a piece reads as a triangle half is a slot here.
        assert!(
            encode_event_struct_hit(
                true,
                0,
                0,
                0,
                sim_core::build::LOC_TRI_XLO_ZLO,
                0,
                1,
                1,
                &mut buf
            )
            .is_ok(),
            "a deploy hit names any body slot"
        );
        assert_eq!(
            encode_event_struct_hit(true, 0, 0, 0, 0, MAX_DEPLOY_DEFS as u8, 1, 1, &mut buf),
            Err(WireError::Range),
            "a deploy row past the declared table"
        );
        assert_eq!(
            encode_event_struct_hit(false, 0, 0, 0, 0, 0, 40, 0, &mut buf),
            Err(WireError::Range),
            "zero hp left is a removal, and removals have their own subtype"
        );

        // Stock at the row cap round-trips; past it refuses.
        let rows = [
            (0u16, 2_000u32, 7u32),
            (5, 0, 0),
            (9, 123_456, u32::MAX),
            (63, u32::MAX, 1),
        ];
        let len = encode_event_stock(341, 682, 0, &rows, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::Stock {
                cx,
                cz,
                level,
                rows: got,
                count,
            } => {
                assert_eq!((cx, cz, level), (341, 682, 0));
                assert_eq!(count as usize, HEARTH_STOCK_ROWS);
                assert_eq!(got, rows);
            }
            other => panic!("wrong variant: {other:?}"),
        }
        let too_many = [(0u16, 0u32, 0u32); HEARTH_STOCK_ROWS + 1];
        assert_eq!(
            encode_event_stock(0, 0, 0, &too_many, &mut buf),
            Err(WireError::Cap)
        );
    }

    /// The container sync's shape, both ways, plus every refusal it owes.
    ///
    /// The refusals are the point rather than the round trip. This message
    /// has a field whose value changes what the *other* fields are allowed
    /// to be — `kind == CONT_SELF` is a close, and a close carries no
    /// handle and no slots — and that is exactly the shape that decays
    /// into "well, the client ignores those anyway". So each illegal
    /// combination is asserted here on both the encoder and the decoder;
    /// a future edit that relaxes one end alone fails on the other.
    #[test]
    fn cont_sync_round_trips_and_refuses_every_illegal_shape() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let rows = [
            InvSlot {
                slot: 0,
                stack: ItemStack {
                    item: 9,
                    count: 4,
                    cond: 0,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
            InvSlot {
                slot: 11,
                stack: ItemStack {
                    item: 21,
                    count: 60,
                    cond: 7_500,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            },
        ];

        // A box diff.
        let len = encode_event_cont_sync(CONT_BOX, 0x0011_2233, false, &rows, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ContSync {
                kind,
                cont,
                reset,
                slots,
                count,
            } => {
                assert_eq!(
                    (kind, cont, reset, count),
                    (CONT_BOX, 0x0011_2233, false, 2)
                );
                assert_eq!(&slots[..2], &rows);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // A bag reset carrying the widest slot index there is.
        let wide = [InvSlot {
            slot: (INV_SLOTS - 1) as u8,
            stack: ItemStack {
                item: 3,
                count: 1,
                cond: 42,
                skin: 0,
                ..ItemStack::EMPTY
            },
        }];
        let len = encode_event_cont_sync(CONT_BAG, 7, true, &wide, &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ContSync {
                kind, reset, slots, ..
            } => {
                assert_eq!((kind, reset), (CONT_BAG, true));
                assert_eq!(slots[0], wide[0]);
            }
            other => panic!("wrong variant: {other:?}"),
        }

        // The close, and the empty-batch contract it rests on.
        let len = encode_event_cont_sync(CONT_SELF, 0, true, &[], &mut buf).unwrap();
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ContSync {
                kind, cont, count, ..
            } => assert_eq!((kind, cont, count), (CONT_SELF, 0, 0)),
            other => panic!("wrong variant: {other:?}"),
        }

        // A kind past the live set.
        assert_eq!(
            encode_event_cont_sync(CONT_MAX + 1, 1, true, &[], &mut buf),
            Err(WireError::Range)
        );
        // A close that names a container, holds slots, or is not a reset —
        // the three ways the one cross-field rule can be broken.
        assert_eq!(
            encode_event_cont_sync(CONT_SELF, 5, true, &[], &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_event_cont_sync(CONT_SELF, 0, true, &rows, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_event_cont_sync(CONT_SELF, 0, false, &[], &mut buf),
            Err(WireError::Range)
        );
        // An empty batch that is not a reset says nothing.
        assert_eq!(
            encode_event_cont_sync(CONT_BAG, 1, false, &[], &mut buf),
            Err(WireError::Cap)
        );
        // Past the batch.
        let too_many = [InvSlot::default(); CONT_SYNC_BATCH + 1];
        assert_eq!(
            encode_event_cont_sync(CONT_BAG, 1, true, &too_many, &mut buf),
            Err(WireError::Cap)
        );
        // A slot inside `INV_SLOTS` but past **this kind's** container.
        // This is the tightness the action lane deliberately does not have
        // (see `encode_event_cont_sync`), so it needs its own assertion —
        // the same slot is legal one line down under a box. How wide the box
        // in question is, only the sim knows (`deploy::box_slots`).
        let past_wear = [InvSlot {
            slot: WEAR_SLOTS as u8,
            stack: ItemStack {
                item: 1,
                count: 1,
                cond: 0,
                skin: 0,
                ..ItemStack::EMPTY
            },
        }];
        assert_eq!(
            encode_event_cont_sync(CONT_WEAR, 1, true, &past_wear, &mut buf),
            Err(WireError::Range)
        );
        assert!(encode_event_cont_sync(CONT_BOX, 1, true, &past_wear, &mut buf).is_ok());

        // And the decoder refuses the same shapes off the wire, because a
        // client that trusted the encoder's checks would be trusting a
        // server it has no reason to. Forged by hand: a close whose handle
        // is not zero.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_CONT_SYNC, SUB_BITS).unwrap();
        w.write(CONT_SELF as u32, CONT_KIND_BITS).unwrap();
        w.write(0xDEAD_BEEF, 32).unwrap();
        w.write_bit(true).unwrap();
        w.write(0, CONT_COUNT_BITS).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));

        // A box batch whose slot is past `BOX_SLOTS`.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_CONT_SYNC, SUB_BITS).unwrap();
        w.write(CONT_BOX as u32, CONT_KIND_BITS).unwrap();
        w.write(1, 32).unwrap();
        w.write_bit(true).unwrap();
        w.write(1, CONT_COUNT_BITS).unwrap();
        w.write(BOX_SLOTS as u32, INV_SLOT_BITS).unwrap();
        w.write(1, 16).unwrap();
        w.write(1, 16).unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));

        // A count past the batch — forgeable because the width holds 63
        // and the batch is 30.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_CONT_SYNC, SUB_BITS).unwrap();
        w.write(CONT_BAG as u32, CONT_KIND_BITS).unwrap();
        w.write(1, 32).unwrap();
        w.write_bit(true).unwrap();
        w.write(CONT_SYNC_BATCH as u32 + 1, CONT_COUNT_BITS)
            .unwrap();
        let len = w.finish();
        assert_eq!(decode_event(&buf[..len]), Err(WireError::Malformed));
    }

    /// A whole container fits one message — the claim `CONT_SYNC_BATCH`
    /// makes when it refuses to be a drip constant. If this ever fails,
    /// the answer is a cursor, not a wider cap.
    #[test]
    fn a_full_container_fits_one_message() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let mut rows = [InvSlot::default(); CONT_SYNC_BATCH];
        for (i, r) in rows.iter_mut().enumerate() {
            *r = InvSlot {
                slot: i as u8,
                stack: ItemStack {
                    item: (i as u16) + 1,
                    count: u16::MAX,
                    cond: u16::MAX,
                    skin: 0,
                    ..ItemStack::EMPTY
                },
            };
        }
        let len = encode_event_cont_sync(CONT_BAG, u32::MAX, true, &rows, &mut buf).unwrap();
        assert!(
            len <= MAX_EVENT_MSG_BYTES,
            "a full container is {len} B against a {MAX_EVENT_MSG_BYTES} B cap"
        );
        assert_eq!(CONT_SYNC_BATCH, INV_SLOTS, "the widest container is a bag");
        match decode_event(&buf[..len]).unwrap() {
            EventMsg::ContSync { slots, count, .. } => {
                assert_eq!(count as usize, CONT_SYNC_BATCH);
                assert_eq!(slots, rows);
            }
            other => panic!("wrong variant: {other:?}"),
        }
    }

    #[test]
    fn trailing_garbage_and_unknown_subtype_are_malformed() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let len = encode_event_gather(1, 2, 0, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len + 1]),
            Err(WireError::Malformed),
            "spare byte after a valid message must fail the strict tail"
        );
        // kind EVENT + the first unused subtype — 30 became struct-hit,
        // 31–33 the survival clock's three, 34 the drink, 35 the respawn
        // and 36–37 the move pair, so this moves up with every new
        // subtype, exactly as intended. The 5 → 6 widening at v13 leaves
        // 26 codes free after it, so the probe keeps one of its own for a
        // long time.
        //
        // Off `SUB_MAX` and not off whichever subtype was last when this
        // was written: as `SUB_RESPAWN + 1` it had already drifted onto a
        // live code, which turns "the decoder refuses unknown subtypes"
        // into "the decoder refuses this one message with a short payload".
        const UNUSED_SUB: u32 = SUB_MAX + 1;
        const { assert!(UNUSED_SUB < 1 << SUB_BITS, "the probe must fit the field") };
        let raw = [
            (KIND_EVENT | (UNUSED_SUB << KIND_BITS)) as u8,
            (UNUSED_SUB >> (8 - KIND_BITS)) as u8,
        ];
        assert_eq!(decode_event(&raw[..2]), Err(WireError::Malformed));
        // And the top of the widened field is unknown too — a decoder that
        // masked the new bit off would fall into a live subtype here.
        let top = (1u32 << SUB_BITS) - 1;
        let raw = [
            (KIND_EVENT | (top << KIND_BITS)) as u8,
            (top >> (8 - KIND_BITS)) as u8,
        ];
        assert_eq!(decode_event(&raw[..2]), Err(WireError::Malformed));
    }

    /// A door hung in a doorway the grid cannot name rides the door lane
    /// under its doorway's spelled id (freeform W4): its swing, a knock on
    /// it and a grant on its lock all round-trip.
    #[test]
    fn a_posed_door_rides_the_door_lane() {
        let (cx, cz, level, loc) = sim_core::build::spell_id(70_001);
        assert_eq!(loc, LOC_NONE);
        let mut buf = [0u8; 64];
        let len =
            encode_event_door(cx, cz, level, loc, true, false, true, false, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::Door {
                cx,
                cz,
                level,
                loc,
                open: true,
                locked: false,
                has_lock: true,
                keyed: false,
            }
        );
        let len = encode_event_knock(cx, cz, level, loc, 9, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::Knock {
                cx,
                cz,
                level,
                loc,
                by: 9
            }
        );
        let len =
            encode_event_auth(cx, cz, level, loc, sim_core::lock::GRANT_FULL, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::Auth {
                cx,
                cz,
                level,
                loc,
                grant: sim_core::lock::GRANT_FULL
            }
        );
        // Any other loc past the edges is still no door's.
        assert!(encode_event_door(cx, cz, level, 4, true, false, false, false, &mut buf).is_err());
        // And the hand on it goes out: a use, and a code at its lock.
        let len = crate::encode_action_use(cx, cz, level, loc, &mut buf).unwrap();
        assert_eq!(
            crate::decode_action(&buf[..len]).unwrap(),
            crate::ActionMsg::Use { cx, cz, level, loc }
        );
        let len = crate::encode_action_access(cx, cz, level, loc, 0, 1234, &mut buf).unwrap();
        assert!(matches!(
            crate::decode_action(&buf[..len]).unwrap(),
            crate::ActionMsg::Access { loc: l, .. } if l == loc
        ));
    }
}

/// The wire's value domains, gated against the sim's — the half wall 6
/// does not reach.
///
/// `test_protocol_golden` pins **layout**: which field, how wide, in what
/// order. Every constant below is a *domain* — which values a field of
/// already-fixed width is allowed to carry — and a domain can drift
/// without moving one byte of layout. `sim-core` grows a ninth archetype
/// or a fourth death cause, the encoder's range check still reads the old
/// bound, and the golden is green because the packet it pins never
/// contained the new value. The only witness is `Err(Range)` at runtime,
/// on the exact path a player notices and a test suite does not.
///
/// That is not a hypothetical; it is a judged **FAIL** on 2026-08-05.
/// `DEATH_BY_ARROW = 3` landed against `DEATH_CAUSE_MAX = 2`, every arrow
/// kill failed to encode, the server counted the range error and sent
/// nothing, and the victim's client never learned it had died. Golden
/// green, replay green, clippy green. `reference/FINDINGS.md` §1 measured
/// the same class in the reference ecosystem — ~27 Oxide commits
/// correcting a payload that had already shipped wrong, against an
/// `MSILHash` that is the exact analogue of our golden and caught none of
/// them.
///
/// So this reads the sim's constant blocks as text and checks each domain
/// still fits the field that carries it. It reads **every module of
/// `sim-core`**, not the one file a domain is declared in: the first cut
/// of this gate read one file per domain, and a
/// `pub const DEATH_BY_ARROW: u8 = 3;` appended to `combat.rs` left all
/// of it green while `encode_event_death` still returned `Err(Range)` —
/// the identical failure, one module over, with the gate written to catch
/// it watching the wrong file. A domain is the set of values the sim can
/// emit, and the sim is the crate.
///
/// Parsing source is the deliberate
/// choice `event_roles.rs` documents and it is the same reason here: the
/// fact under assertion is *what the constant block contains*, and no
/// amount of importing can see a constant the importer was never told
/// about. `use sim_core::deploy::*` would not notice `ARCH_TURRET`;
/// reading the block does.
#[cfg(test)]
mod wire_domains {
    use super::*;

    /// One coupled pair: a `sim-core` value domain, and the wire field
    /// this module spends on it.
    struct Domain {
        /// Named in the failure, so a red gate says which pair drifted.
        what: &'static str,
        /// Where the domain is declared, and where the width is.
        sim_site: &'static str,
        wire_site: &'static str,
        /// The module this domain is declared in, e.g. `"world.rs"`.
        ///
        /// Not where the gate *looks* — it reads every module in
        /// `SOURCES` — but where the domain is allowed to live. Scraping
        /// one file was the hole: on 2026-08-05 a stray
        /// `pub const DEATH_BY_ARROW: u8 = 3;` in `combat.rs` left all
        /// three checks below green while `encode_event_death` still
        /// refused cause 3, which is the original failure one module
        /// over. The crate-wide read catches the value; this field is
        /// what makes the red name the file.
        home: &'static str,
        /// `pub const <prefix>NAME<ty> = <literal>;` — the shape scraped.
        /// The type is part of the match on purpose: it is what keeps
        /// `craft.rs`'s `STATION_RADIUS_M: f32 = 5.0` out of `STATION_*`,
        /// a real collision and the only cross-type one in the ten.
        prefix: &'static str,
        ty: &'static str,
        /// Members that name the ledger rather than sit in it. These are
        /// declared as an alias (`CONT_MAX = CONT_WORLD` today), so they
        /// would fail the literal parse below — skipping them is not a
        /// convenience, it is the difference between a gate and a panic.
        exempt: &'static [&'static str],
        /// Below this the parser has stopped seeing the block and the
        /// gate is reading nothing. A gate that silently stops looking is
        /// worse than one that fails.
        min_members: u32,
        /// The width the wire spends, in bits.
        bits: u32,
        /// The largest value the sim can emit **today**, pinned.
        ///
        /// The fit check below is necessary and not sufficient. A fourth
        /// death cause is `3`, and `3` fits `DEATH_CAUSE_BITS` — so
        /// widening the domain into spare headroom passes every numeric
        /// check while changing what a bit pattern *means*: a value both
        /// ends previously refused as forged is now a live fact. `lib.rs`
        /// is explicit that this is a wire change — "a widened meaning is
        /// a wire change even when the layout is byte-identical, and
        /// PROTO_VER is the only thing that catches a mismatched build" —
        /// and no golden can see it, because the golden pins packets that
        /// never carried the new value. Pinning the maximum is what makes
        /// the widening require a sentence from whoever does it.
        live_max: u32,
    }

    /// One `sim-core` module, read at compile time.
    struct Module {
        file: &'static str,
        src: &'static str,
    }

    /// Every module of `sim-core`, so a domain member cannot hide in one
    /// the table forgot.
    ///
    /// `include_str!` needs a literal path, so this list cannot be a
    /// glob — which makes a stale list the obvious next hole, and
    /// `the_source_table_covers_the_whole_crate` below is what closes it:
    /// it reads `lib.rs`'s own `mod` declarations and fails if this table
    /// and that list disagree in either direction.
    const SOURCES: &[Module] = &[
        Module {
            file: "assist.rs",
            src: include_str!("../../sim-core/src/assist.rs"),
        },
        Module {
            file: "spot.rs",
            src: include_str!("../../sim-core/src/spot.rs"),
        },
        Module {
            file: "works.rs",
            src: include_str!("../../sim-core/src/works.rs"),
        },
        Module {
            file: "lore.rs",
            src: include_str!("../../sim-core/src/lore.rs"),
        },
        Module {
            file: "mech.rs",
            src: include_str!("../../sim-core/src/mech.rs"),
        },
        Module {
            file: "genome.rs",
            src: include_str!("../../sim-core/src/genome.rs"),
        },
        Module {
            file: "sentry.rs",
            src: include_str!("../../sim-core/src/sentry.rs"),
        },
        Module {
            file: "turret.rs",
            src: include_str!("../../sim-core/src/turret.rs"),
        },
        Module {
            file: "power.rs",
            src: include_str!("../../sim-core/src/power.rs"),
        },
        Module {
            file: "shop.rs",
            src: include_str!("../../sim-core/src/shop.rs"),
        },
        Module {
            file: "casino.rs",
            src: include_str!("../../sim-core/src/casino.rs"),
        },
        Module {
            file: "seat.rs",
            src: include_str!("../../sim-core/src/seat.rs"),
        },
        Module {
            file: "genome.rs",
            src: include_str!("../../sim-core/src/genome.rs"),
        },
        Module {
            file: "lib.rs",
            src: include_str!("../../sim-core/src/lib.rs"),
        },
        Module {
            file: "wound.rs",
            src: include_str!("../../sim-core/src/wound.rs"),
        },
        Module {
            file: "weather.rs",
            src: include_str!("../../sim-core/src/weather.rs"),
        },
        Module {
            file: "exposure.rs",
            src: include_str!("../../sim-core/src/exposure.rs"),
        },
        Module {
            file: "backpack.rs",
            src: include_str!("../../sim-core/src/backpack.rs"),
        },
        Module {
            file: "bots.rs",
            src: include_str!("../../sim-core/src/bots.rs"),
        },
        Module {
            file: "blight.rs",
            src: include_str!("../../sim-core/src/blight.rs"),
        },
        Module {
            file: "boulder.rs",
            src: include_str!("../../sim-core/src/boulder.rs"),
        },
        Module {
            file: "cliff.rs",
            src: include_str!("../../sim-core/src/cliff.rs"),
        },
        Module {
            file: "landmark.rs",
            src: include_str!("../../sim-core/src/landmark.rs"),
        },
        Module {
            file: "build.rs",
            src: include_str!("../../sim-core/src/build.rs"),
        },
        Module {
            file: "charge.rs",
            src: include_str!("../../sim-core/src/charge.rs"),
        },
        Module {
            file: "face.rs",
            src: include_str!("../../sim-core/src/face.rs"),
        },
        Module {
            file: "light.rs",
            src: include_str!("../../sim-core/src/light.rs"),
        },
        Module {
            file: "persist.rs",
            src: include_str!("../../sim-core/src/persist.rs"),
        },
        Module {
            file: "research.rs",
            src: include_str!("../../sim-core/src/research.rs"),
        },
        Module {
            file: "rewind.rs",
            src: include_str!("../../sim-core/src/rewind.rs"),
        },
        Module {
            file: "pitch_lut.rs",
            src: include_str!("../../sim-core/src/pitch_lut.rs"),
        },
        Module {
            file: "poles.rs",
            src: include_str!("../../sim-core/src/poles.rs"),
        },
        Module {
            file: "ranged.rs",
            src: include_str!("../../sim-core/src/ranged.rs"),
        },
        Module {
            file: "reach.rs",
            src: include_str!("../../sim-core/src/reach.rs"),
        },
        Module {
            file: "claim.rs",
            src: include_str!("../../sim-core/src/claim.rs"),
        },
        Module {
            file: "beacon.rs",
            src: include_str!("../../sim-core/src/beacon.rs"),
        },
        Module {
            file: "climate.rs",
            src: include_str!("../../sim-core/src/climate.rs"),
        },
        Module {
            file: "circulation.rs",
            src: include_str!("../../sim-core/src/circulation.rs"),
        },
        Module {
            file: "collide.rs",
            src: include_str!("../../sim-core/src/collide.rs"),
        },
        Module {
            file: "combat.rs",
            src: include_str!("../../sim-core/src/combat.rs"),
        },
        Module {
            file: "convoy.rs",
            src: include_str!("../../sim-core/src/convoy.rs"),
        },
        Module {
            file: "craft.rs",
            src: include_str!("../../sim-core/src/craft.rs"),
        },
        Module {
            file: "deploy.rs",
            src: include_str!("../../sim-core/src/deploy.rs"),
        },
        Module {
            file: "depot.rs",
            src: include_str!("../../sim-core/src/depot.rs"),
        },
        Module {
            file: "face.rs",
            src: include_str!("../../sim-core/src/face.rs"),
        },
        Module {
            file: "farm.rs",
            src: include_str!("../../sim-core/src/farm.rs"),
        },
        Module {
            file: "find.rs",
            src: include_str!("../../sim-core/src/find.rs"),
        },
        Module {
            file: "fire.rs",
            src: include_str!("../../sim-core/src/fire.rs"),
        },
        Module {
            file: "fmath.rs",
            src: include_str!("../../sim-core/src/fmath.rs"),
        },
        Module {
            file: "footprint.rs",
            src: include_str!("../../sim-core/src/footprint.rs"),
        },
        Module {
            file: "frame.rs",
            src: include_str!("../../sim-core/src/frame.rs"),
        },
        Module {
            file: "lattice.rs",
            src: include_str!("../../sim-core/src/lattice.rs"),
        },
        Module {
            file: "space.rs",
            src: include_str!("../../sim-core/src/space.rs"),
        },
        Module {
            file: "attach.rs",
            src: include_str!("../../sim-core/src/attach.rs"),
        },
        Module {
            file: "building.rs",
            src: include_str!("../../sim-core/src/building.rs"),
        },
        Module {
            file: "bullet.rs",
            src: include_str!("../../sim-core/src/bullet.rs"),
        },
        Module {
            file: "sock.rs",
            src: include_str!("../../sim-core/src/sock.rs"),
        },
        Module {
            file: "support.rs",
            src: include_str!("../../sim-core/src/support.rs"),
        },
        Module {
            file: "hull.rs",
            src: include_str!("../../sim-core/src/hull.rs"),
        },
        Module {
            file: "cells_oracle.rs",
            src: include_str!("../../sim-core/src/cells_oracle.rs"),
        },
        Module {
            file: "gather.rs",
            src: include_str!("../../sim-core/src/gather.rs"),
        },
        Module {
            file: "genome.rs",
            src: include_str!("../../sim-core/src/genome.rs"),
        },
        Module {
            file: "heli.rs",
            src: include_str!("../../sim-core/src/heli.rs"),
        },
        Module {
            file: "grounditem.rs",
            src: include_str!("../../sim-core/src/grounditem.rs"),
        },
        Module {
            file: "grounditem.rs",
            src: include_str!("../../sim-core/src/grounditem.rs"),
        },
        Module {
            file: "input.rs",
            src: include_str!("../../sim-core/src/input.rs"),
        },
        Module {
            file: "inventory.rs",
            src: include_str!("../../sim-core/src/inventory.rs"),
        },
        Module {
            file: "limits.rs",
            src: include_str!("../../sim-core/src/limits.rs"),
        },
        Module {
            file: "lock.rs",
            src: include_str!("../../sim-core/src/lock.rs"),
        },
        Module {
            file: "roster.rs",
            src: include_str!("../../sim-core/src/roster.rs"),
        },
        Module {
            file: "skin.rs",
            src: include_str!("../../sim-core/src/skin.rs"),
        },
        Module {
            file: "loot.rs",
            src: include_str!("../../sim-core/src/loot.rs"),
        },
        Module {
            file: "melee.rs",
            src: include_str!("../../sim-core/src/melee.rs"),
        },
        Module {
            file: "mob.rs",
            src: include_str!("../../sim-core/src/mob.rs"),
        },
        Module {
            file: "brain.rs",
            src: include_str!("../../sim-core/src/brain.rs"),
        },
        Module {
            file: "genome.rs",
            src: include_str!("../../sim-core/src/genome.rs"),
        },
        Module {
            file: "nav.rs",
            src: include_str!("../../sim-core/src/nav.rs"),
        },
        Module {
            file: "noise.rs",
            src: include_str!("../../sim-core/src/noise.rs"),
        },
        Module {
            file: "movement.rs",
            src: include_str!("../../sim-core/src/movement.rs"),
        },
        Module {
            file: "occupy.rs",
            src: include_str!("../../sim-core/src/occupy.rs"),
        },
        Module {
            file: "oven.rs",
            src: include_str!("../../sim-core/src/oven.rs"),
        },
        Module {
            file: "probe.rs",
            src: include_str!("../../sim-core/src/probe.rs"),
        },
        Module {
            file: "rng.rs",
            src: include_str!("../../sim-core/src/rng.rs"),
        },
        Module {
            file: "spent.rs",
            src: include_str!("../../sim-core/src/spent.rs"),
        },
        Module {
            file: "survival.rs",
            src: include_str!("../../sim-core/src/survival.rs"),
        },
        Module {
            file: "trust.rs",
            src: include_str!("../../sim-core/src/trust.rs"),
        },
        Module {
            file: "kit.rs",
            src: include_str!("../../sim-core/src/kit.rs"),
        },
        Module {
            file: "lab.rs",
            src: include_str!("../../sim-core/src/lab.rs"),
        },
        Module {
            file: "monument.rs",
            src: include_str!("../../sim-core/src/monument.rs"),
        },
        Module {
            file: "town.rs",
            src: include_str!("../../sim-core/src/town.rs"),
        },
        Module {
            file: "vend.rs",
            src: include_str!("../../sim-core/src/vend.rs"),
        },
        Module {
            file: "terrain.rs",
            src: include_str!("../../sim-core/src/terrain.rs"),
        },
        Module {
            file: "upkeep.rs",
            src: include_str!("../../sim-core/src/upkeep.rs"),
        },
        Module {
            file: "world.rs",
            src: include_str!("../../sim-core/src/world.rs"),
        },
        Module {
            file: "worldcont.rs",
            src: include_str!("../../sim-core/src/worldcont.rs"),
        },
        Module {
            file: "worldsave.rs",
            src: include_str!("../../sim-core/src/worldsave.rs"),
        },
        Module {
            file: "yaw_lut.rs",
            src: include_str!("../../sim-core/src/yaw_lut.rs"),
        },
    ];

    /// Every domain this module bounds. Widths are the private consts
    /// above, so this table cannot drift from the encoder — it *is* the
    /// encoder's constants.
    ///
    /// Note the two shapes of headroom, both deliberate and both stated
    /// so a later reader does not "tidy" one into the other. `PLACE_*`
    /// saturates its two bits exactly (0..=3, all live), so no value is
    /// forgeable and the decoder needs no domain check. `REFUSE_C_*` and
    /// `BAG_GONE_*` do **not** saturate — and since 2026-08-17 both ends
    /// refuse the slack against the sim's own `*_MAX` (the wire act
    /// NOW.md §5b owed; `the_refusal_slack_refuses_at_both_ends` is the
    /// gate, and the narrowing rule at `PROTO_VER` is why no version
    /// turned for it).
    const DOMAINS: &[Domain] = &[
        Domain {
            what: "footprint kind",
            sim_site: "sock.rs FOOT_*",
            wire_site: "FOOT_BITS",
            home: "sock.rs",
            prefix: "pub const FOOT_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 5,
            bits: FOOT_BITS,
            // 4 = FOOT_TRI_RISER at v134 (freeform W2), the flight on a
            // triangle; `support::on_lattice` refuses past it.
            live_max: 4,
        },
        Domain {
            what: "death cause",
            sim_site: "world.rs DEATH_BY_*",
            wire_site: "DEATH_CAUSE_BITS",
            home: "world.rs",
            prefix: "pub const DEATH_BY_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 7,
            bits: DEATH_CAUSE_BITS,
            // 4 = DEATH_BY_MOB and 5 = DEATH_BY_CHARGE, the meanings the
            // v36 field widening was minted for — pin moved in the same
            // merge window as the bump, once per cause. 6 =
            // DEATH_BY_BULLET at v53, which is the third time this pin has
            // moved and the second time it did the job it exists for: it
            // is what refused a firearm cause at hitscan v0, and it let
            // this one through only because arrow recovery v1 spent the
            // bump it demanded. 7 = DEATH_BY_COLD at v75 (weather v0),
            // the last value the three bits hold. 8 = DEATH_BY_FALL at v97,
            // the widening to four. 9 = DEATH_BY_HEAT at v112 (climate v0).
            // 10 = DEATH_BY_FEL at v113 (the Verdigris). 11 =
            // DEATH_BY_CACTUS at v122. 12 = DEATH_BY_SPIKES at v123. 13 =
            // DEATH_BY_BLEED at v136. 14 = DEATH_BY_DROWN at v137 (the water
            // pass).
            live_max: 14,
        },
        Domain {
            what: "move refusal",
            sim_site: "inventory.rs REFUSE_M_*",
            wire_site: "REFUSE_M_BITS",
            home: "inventory.rs",
            prefix: "pub const REFUSE_M_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 9,
            bits: REFUSE_M_BITS,
            // 8 -> 9 at wire v51 (armor v1): `REFUSE_M_WEAR` is the
            // reason a wear slot gives for "that is not what goes here",
            // and the pin fired on it exactly as its message promised.
            //
            // 9 -> 10 at wire v64 (loot-only containers): a world crate
            // takes nothing a player hands it, and `REFUSE_M_NO_INPUT`
            // is what it answers. Not one bit moved — four bits held ten
            // as comfortably as they held nine — so this pin is the whole
            // of why the version turned. What a v63 client does with the
            // tenth is the quiet failure this row exists to price: the
            // decoder answers `Malformed`, `on_stream` counts it and
            // returns `Err`, and the client drops the message
            // (`client/src/lib.rs`'s `if let Ok(flags)`). So the drag
            // snaps back with no refusal, no toast and no line — the
            // dark-panel defect, arriving as a version skew rather than
            // as a bug in the panel.
            //
            // 10 -> 12 at wire v73 (research table v1): the table's slot
            // rule (`REFUSE_M_TABLE`) and its lock while it runs
            // (`REFUSE_M_BUSY`). Four bits still hold them with three to
            // spare; the version turned for the header the same commit
            // grew, and this pin would have demanded it on its own.
            //
            // 12 -> 13 at wire v92: `REFUSE_M_SAFE`, THE GATE's "No
            // Looting" — another player's bag in the safe zone.
            //
            // 13 -> 14 at wire v102: `REFUSE_M_GIVE`, a give with no room
            // in the receiver's pack.
            // 14 -> 15 at wire v148: `REFUSE_M_TURRET`, the turret panel's
            // slots.
            live_max: 15,
        },
        Domain {
            what: "wear slot",
            sim_site: "combat.rs WEAR_*",
            wire_site: "WEAR_SLOT_BITS",
            home: "combat.rs",
            prefix: "pub const WEAR_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 4,
            bits: WEAR_SLOT_BITS,
            // `WEAR_FEET` since v123 (Rust's boots). One-based, so the
            // ledger is NONE/HEAD/BODY/FEET and the width is full — the
            // headroom this row guarded was spent on the feet, so a fifth
            // slot widens `WEAR_SLOT_BITS` and bumps the wire. It did at
            // v130 (clothing v1): legs, hands, shirt and face, 3 → 7 in
            // three bits, full again.
            live_max: 7,
        },
        Domain {
            what: "consume refusal",
            sim_site: "survival.rs REFUSE_C_*",
            wire_site: "REFUSE_C_BITS",
            home: "survival.rs",
            prefix: "pub const REFUSE_C_",
            ty: ": u32 = ",
            // `REFUSE_C_MAX` names the ledger rather than sitting in it.
            // It is a literal upstream only because this exempt row did
            // not exist when it landed (`survival.rs` says so); with the
            // row here, `sim-core` is free to alias it like `DEATH_BY_MAX`,
            // and this module reads the constant itself — not the scrape —
            // wherever it bounds the field.
            exempt: &["MAX"],
            min_members: 9,
            bits: REFUSE_C_BITS,
            // 9 at v159: a signal's five (`beacon::call`).
            live_max: 9,
        },
        Domain {
            what: "casino refusal",
            sim_site: "casino.rs REFUSE_CA_*",
            wire_site: "CASINO_CODE_BITS",
            home: "casino.rs",
            prefix: "pub const REFUSE_CA_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 5,
            bits: CASINO_CODE_BITS,
            live_max: 5,
        },
        Domain {
            what: "reload refusal",
            sim_site: "ranged.rs REFUSE_RL_*",
            wire_site: "REFUSE_RL_BITS",
            home: "ranged.rs",
            prefix: "pub const REFUSE_RL_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 6,
            bits: REFUSE_RL_BITS,
            live_max: 6,
        },
        Domain {
            what: "gather refusal",
            sim_site: "gather.rs REFUSE_G_*",
            wire_site: "REFUSE_G_BITS",
            home: "gather.rs",
            prefix: "pub const REFUSE_G_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 2,
            bits: REFUSE_G_BITS,
            live_max: 2,
        },
        Domain {
            what: "build refusal",
            sim_site: "build.rs REFUSE_B_*",
            wire_site: "REFUSE_B_BITS",
            home: "build.rs",
            prefix: "pub const REFUSE_B_",
            ty: ": u32 = ",
            exempt: &[],
            min_members: 17,
            bits: REFUSE_B_BITS,
            // 15 at wire v92: `REFUSE_B_SAFE`, no charge planted in THE
            // GATE or on its stations. 16 at v137: `REFUSE_B_SWIMMING`.
            live_max: 16,
        },
        Domain {
            what: "craft refusal",
            sim_site: "craft.rs REFUSE_CR_*",
            wire_site: "REFUSE_CR_BITS",
            home: "craft.rs",
            prefix: "pub const REFUSE_CR_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 9,
            bits: REFUSE_CR_BITS,
            live_max: 8,
        },
        Domain {
            what: "deploy refusal",
            sim_site: "deploy.rs REFUSE_D_*",
            wire_site: "REFUSE_D_BITS",
            home: "deploy.rs",
            prefix: "pub const REFUSE_D_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 29,
            bits: REFUSE_D_BITS,
            // 19 -> 25 at v135: farming v2's six. 26 at v137:
            // `REFUSE_D_SWIMMING`. 28 at v140: `REFUSE_D_OWN_CAP` and
            // `REFUSE_D_BAG_SPENT`.
            // 28 -> 31 at wire v150: a wire too long, a port it cannot
            // take, a loop (`REFUSE_D_WIRE_*`).
            live_max: 31,
        },
        Domain {
            what: "container kind",
            sim_site: "inventory.rs CONT_*",
            wire_site: "CONT_KIND_BITS",
            home: "inventory.rs",
            prefix: "pub const CONT_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 5,
            bits: CONT_KIND_BITS,
            // Moved 2 -> 3 at wire v37 (world containers v0), which is
            // the case this pin was written for: no field widened and no
            // fixture's bytes moved, but value 3 stopped being forged and
            // started being the crate on the haven pad. That saturated
            // the domain, and the note here said the next kind could not
            // land without a widening.
            //
            // It did, at v51 (armor v1): `CONT_WEAR` is 4, the field went
            // 2 -> 3 bits, and every fixture carrying a container address
            // re-keyed. So this pin has now fired for real, in both of
            // its jobs — the fit assert refused the fifth kind under two
            // bits, and this `live_max` refused it under three until the
            // widening was deliberate. v110 took 5 for `CONT_BODY` (a
            // sleeper's pack); 6..7 are forgeable and refuse at both ends.
            live_max: 5,
        },
        Domain {
            what: "piece shape",
            sim_site: "build.rs SHAPE_*",
            wire_site: "SHAPE_BITS",
            home: "build.rs",
            prefix: "pub const SHAPE_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 21,
            bits: SHAPE_BITS,
            // Moved 5 -> 7 at wire v38 (catalogue v1), saturating the
            // 3-bit field exactly as this pin then warned; v40 is the
            // widening it priced — `SHAPE_BITS` 3 -> 4 for the three
            // triangle shapes (`reference/BUILDING.md` §9.14). The floor
            // frame takes code 11 at v67. Half/low walls add 12/13 at v71;
            // circulation ends at 20 in v72. The decoder checks the tail.
            live_max: 20,
        },
        Domain {
            what: "piece material",
            sim_site: "build.rs MAT_*",
            wire_site: "MATERIAL_BITS",
            home: "build.rs",
            prefix: "pub const MAT_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 4,
            bits: MATERIAL_BITS,
            live_max: 3,
        },
        Domain {
            what: "research refusal",
            sim_site: "research.rs REFUSE_R_*",
            wire_site: "RESEARCH_REFUSE_BITS",
            home: "research.rs",
            prefix: "pub const REFUSE_R_",
            ty: ": u32 = ",
            exempt: &["MAX"],
            min_members: 8,
            bits: RESEARCH_REFUSE_BITS,
            // 6 -> 7 at wire v73 (research table v1): `REFUSE_R_BUSY`, a
            // table already running. It saturates the three-bit field, so
            // the next research reason is a widening and a turn.
            live_max: 7,
        },
        Domain {
            what: "deploy archetype",
            sim_site: "deploy.rs ARCH_*",
            wire_site: "ARCH_BITS",
            home: "deploy.rs",
            prefix: "pub const ARCH_",
            ty: ": u8 = ",
            // The bound itself, `ARCH_MAX`, is not an archetype.
            exempt: &["MAX"],
            // 17 → 18 at wire v99: `ARCH_PLANTER`; 19 at v103: `ARCH_TURRET`;
            // 20 at v118: `ARCH_VENDING`; 22 at v123: the barbed barricade and
            // the floor spikes; 23 at v126: the rug; 24 at v135: the water
            // catcher.
            min_members: 24,
            bits: ARCH_BITS,
            // 23 -> 30 at wire v150: electricity's seven parts; -> 32 at v159:
            // the large box, the double doors and the ladder.
            live_max: 33,
        },
        Domain {
            what: "deploy matter",
            sim_site: "deploy.rs MATTER_*",
            wire_site: "MATTER_BITS",
            home: "deploy.rs",
            prefix: "pub const MATTER_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 4,
            bits: MATTER_BITS,
            live_max: 3,
        },
        Domain {
            what: "item class",
            sim_site: "craft.rs CLASS_*",
            wire_site: "ITEM_CLASS_BITS",
            home: "craft.rs",
            prefix: "pub const CLASS_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 10,
            bits: ITEM_CLASS_BITS,
            live_max: 9,
        },
        Domain {
            what: "deploy placement",
            sim_site: "deploy.rs PLACE_*",
            wire_site: "PLACEMENT_BITS",
            home: "deploy.rs",
            prefix: "pub const PLACE_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 7,
            bits: PLACEMENT_BITS,
            live_max: 6,
        },
        Domain {
            what: "craft station",
            sim_site: "craft.rs STATION_*",
            wire_site: "STATION_BITS",
            home: "craft.rs",
            prefix: "pub const STATION_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 5,
            bits: STATION_BITS,
            live_max: 4,
        },
        Domain {
            what: "lock grant",
            sim_site: "lock.rs GRANT_*",
            wire_site: "LOCK_GRANT_BITS",
            home: "lock.rs",
            prefix: "pub const GRANT_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 3,
            bits: LOCK_GRANT_BITS,
            live_max: 2,
        },
        Domain {
            what: "impact surface",
            sim_site: "ranged.rs SURF_*",
            wire_site: "SURF_BITS",
            home: "ranged.rs",
            prefix: "pub const SURF_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 3,
            bits: SURF_BITS,
            // A fourth kind fits the two bits, which is exactly why this
            // pin is not the same claim as the fit check: `SURF_BITS`'
            // spare value is currently *refused* at both ends, and a
            // widening that quietly made it live would turn a forged byte
            // into a fact. Moving this is a deliberate act, once per kind.
            live_max: 2,
        },
        Domain {
            what: "impact kind",
            sim_site: "ranged.rs IMPACT_*",
            wire_site: "IMPACT_KIND_BITS",
            home: "ranged.rs",
            prefix: "pub const IMPACT_",
            ty: ": u8 = ",
            exempt: &[],
            min_members: 4,
            bits: IMPACT_KIND_BITS,
            live_max: 3,
        },
        Domain {
            what: "access op",
            sim_site: "deploy.rs ACCESS_OP_*",
            wire_site: "ACCESS_OP_BITS",
            home: "deploy.rs",
            prefix: "pub const ACCESS_OP_",
            ty: ": u8 = ",
            exempt: &["MAX"],
            min_members: 9,
            bits: ACCESS_OP_BITS,
            live_max: 13,
        },
        Domain {
            what: "bag-removal reason",
            sim_site: "backpack.rs BAG_GONE_*",
            wire_site: "BAG_GONE_BITS",
            home: "backpack.rs",
            prefix: "pub const BAG_GONE_",
            ty: ": u32 = ",
            // The ledger's name, not a member — the consume-refusal row's
            // note in full.
            exempt: &["MAX"],
            min_members: 3,
            bits: BAG_GONE_BITS,
            live_max: 2,
        },
        Domain {
            what: "work boost knob",
            sim_site: "works.rs KNOB_*",
            wire_site: "BOOST_KNOB_BITS",
            home: "works.rs",
            prefix: "pub const KNOB_",
            ty: ": u8 = ",
            // `KNOB_MAX` names the ledger. Six knobs in three bits at v156
            // (the open Gate's `KNOB_NOTICE_PCT`).
            exempt: &["MAX"],
            min_members: 6,
            bits: BOOST_KNOB_BITS,
            live_max: 5,
        },
    ];

    /// Scrape one domain's live members out of **every** module.
    ///
    /// Crate-wide, not per-file, and that is the whole point: a domain is
    /// a set of values the sim can emit, and the sim is the crate. Which
    /// file a member sits in is a fact about tidiness; whether the value
    /// exists at all is a fact about the wire. Reading `d.home` alone
    /// answered the second question with the first one's evidence.
    ///
    /// Deliberately line-oriented and not block-terminated: four of the
    /// ten families interleave doc comments between members, so a scan
    /// that stops at the first non-`const` line reads two of `world.rs`'s
    /// three causes and calls the domain covered.
    fn members(d: &Domain) -> Vec<(&'static str, u32, &'static str)> {
        let mut found = Vec::new();
        for m in SOURCES {
            for line in m.src.lines() {
                let Some(rest) = line.trim().strip_prefix(d.prefix) else {
                    continue;
                };
                let Some((name, value)) = rest.split_once(d.ty) else {
                    continue;
                };
                if d.exempt.contains(&name) {
                    continue;
                }
                let value = value.trim_end_matches(';');
                let v: u32 = value.parse().unwrap_or_else(|_| {
                    panic!(
                        "{}: {}{} in {} is declared as `{value}`, which is \
                         not a literal. This gate reads the constant block \
                         as text to learn the domain's range; a non-literal \
                         member makes that range unknowable, so either give \
                         it a literal or add it to `exempt` because it names \
                         the ledger rather than sitting in it.",
                        d.what, d.prefix, name, m.file
                    )
                });
                found.push((name, v, m.file));
            }
        }
        found
    }

    /// Every sim-side domain still fits the wire field that carries it.
    ///
    /// This is the assertion that would have failed the 2026-08-05 FAIL at
    /// `cargo test` instead of at a player's death screen.
    #[test]
    fn every_domain_fits_its_wire_field() {
        for d in DOMAINS {
            let found = members(d);

            assert!(
                found.len() as u32 >= d.min_members,
                "{}: only {} members parsed out of {} — the constant \
                 block's shape changed and this gate is now reading \
                 nothing, which is worse than failing. Fix the scrape \
                 before trusting the green.",
                d.what,
                found.len(),
                d.sim_site
            );

            // A domain lives in exactly one module. The scrape above is
            // crate-wide, so a stray member is already counted in
            // `highest` and will trip the pins below — but it would trip
            // them with a number and no address. This says the file.
            for (name, v, file) in &found {
                assert_eq!(
                    *file, d.home,
                    "{}: {}{} = {v} is declared in {file}, and this domain's \
                     home is {}. The value is on the wire either way — the \
                     scrape reads the whole crate precisely because the \
                     2026-08-05 failure was a death cause added one module \
                     away from the block that bounds it. Move it to {}, or \
                     move the domain's home here and say which in the same \
                     commit.",
                    d.what, d.prefix, name, d.home, d.home
                );
            }

            let highest = found.iter().map(|(_, v, _)| *v).max().unwrap();
            let capacity = 1u32 << d.bits;
            assert!(
                highest < capacity,
                "{}: {} declares a value {highest}, and {} is {} bits — \
                 which holds 0..={}. The encoder would refuse every event \
                 carrying it with Err(Range), the server would count the \
                 error and send nothing, and the client would never learn \
                 the fact happened. Widen the field, bump PROTO_VER and \
                 regenerate the goldens in this same commit (CLAUDE.md \
                 wall 6) — a widened meaning is a wire change even when no \
                 layout moves (lib.rs).",
                d.what,
                d.sim_site,
                d.wire_site,
                d.bits,
                capacity - 1
            );

            // And the domain has not been widened into spare headroom.
            // This is the check the fit test above cannot make: a fourth
            // death cause fits two bits, so every numeric wall stays green
            // while a pattern both ends refused as forged becomes a live
            // fact. That is a wire change with no layout change, which is
            // the one thing wall 6's byte-golden is structurally blind to.
            assert_eq!(
                highest, d.live_max,
                "{}: {} now tops out at {highest}, pinned here as {}. If \
                 that is deliberate it is still a wire change — a value \
                 both ends used to refuse is now meaningful, so an old \
                 client and a new server disagree about a packet whose \
                 bytes are identical. Bump PROTO_VER, regenerate the \
                 goldens and move this pin, all in this same commit \
                 (CLAUDE.md wall 6; lib.rs on widened meanings).",
                d.what, d.sim_site, d.live_max
            );
        }
    }

    /// The table itself must stay honest about which domains exist.
    ///
    /// The count is not one of convenience: it is every private `*_BITS`
    /// in this module that bounds a `sim-core` enumeration rather than a
    /// length, an index or a quantity. (It is written once, below, and
    /// **not** restated here — this paragraph said "ten" against a pinned
    /// sixteen, which is the hand-kept-mirror drift `CLAUDE.md` names
    /// twice, in a doc comment attached to the pin itself.) Widths like `INV_COUNT_BITS` or
    /// `NAME_LEN_BITS` bound a *magnitude* the sim computes and are not
    /// domains — they have no constant block to drift against.
    ///
    /// Note what this does **not** do: it fires when the table changes
    /// size, so it catches a row removed or added, and it cannot catch a
    /// width that never asked for a row. `every_enumeration_width_is_classified`
    /// is the gate for that, and it is the stronger of the two — this one
    /// is kept because a pinned count states the ledger's size as a fact
    /// somebody chose, which a scrape derives and therefore cannot assert.
    #[test]
    fn the_domain_table_states_its_own_coverage() {
        assert_eq!(
            // 17 -> 18 at wire v59 (reload v1): `REFUSE_RL_BITS` is a
            // field width spent on `ranged::REFUSE_RL_*`, so it owes a
            // row, and this assert is what asked for it. 18 -> 19 at v77:
            // `IMPACT_KIND_BITS` over `ranged::IMPACT_*`. 19 -> 21: the
            // craft and deploy refusals, a byte each since v0 (§5b).
            // 21 -> 22 at v102: `MATTER_BITS` over `deploy::MATTER_*`,
            // and 22 -> 23 in the same turn: `ITEM_CLASS_BITS` over
            // `craft::CLASS_*`. 23 -> 24 at v123: `CASINO_CODE_BITS` over
            // `casino::REFUSE_CA_*`. 24 -> 25 at v132: `BOOST_KNOB_BITS`
            // over `works::KNOB_*`. 25 -> 26 at v134: `FOOT_BITS` over
            // `sock::FOOT_*`.
            DOMAINS.len(),
            26,
            "the wire-domain table changed size. Every entry is a field \
             width spent on a sim-core enumeration; add the new pair here \
             in the same commit that adds the width, or state why the \
             width bounds a magnitude rather than a domain."
        );
    }

    /// `SOURCES` is the whole crate, checked against `lib.rs`'s own list.
    ///
    /// The crate-wide scrape is only as wide as this table, and
    /// `include_str!` takes a literal path, so the table is hand-written
    /// and a new `sim-core` module is one `mod` line away from being
    /// invisible to every domain check above — the same hole again, one
    /// level up. `lib.rs` has to declare the module for it to compile, so
    /// that declaration is the thing to check against.
    #[test]
    fn the_source_table_covers_the_whole_crate() {
        const LIB: &str = include_str!("../../sim-core/src/lib.rs");

        let mut declared = Vec::new();
        for line in LIB.lines() {
            let t = line.trim();
            let Some(rest) = t
                .strip_prefix("pub mod ")
                .or_else(|| t.strip_prefix("mod "))
            else {
                continue;
            };
            // `mod foo;` only — an inline `mod tests {` is not a file.
            let Some(name) = rest.strip_suffix(';') else {
                continue;
            };
            declared.push(name);
        }

        assert!(
            declared.len() >= 20,
            "only {} `mod` declarations parsed out of sim-core/src/lib.rs — \
             the declaration shape changed and this gate is reading nothing, \
             which is worse than failing.",
            declared.len()
        );

        for name in &declared {
            assert!(
                SOURCES
                    .iter()
                    .any(|m| m.file.strip_suffix(".rs") == Some(name)),
                "sim-core declares `mod {name};` and SOURCES has no row for \
                 it, so every domain check in this module is blind to \
                 {name}.rs. A domain member declared there would pass all \
                 ten pins and still be refused by the encoder at runtime — \
                 that is the 2026-08-05 failure. Add the include_str! row."
            );
        }

        // And no stale rows: a deleted module leaves a path that still
        // compiles only until it does not, and a renamed one silently
        // narrows the scrape back to where it started.
        for m in SOURCES {
            let stem = m.file.strip_suffix(".rs").unwrap();
            assert!(
                stem == "lib" || declared.contains(&stem),
                "SOURCES lists {} and sim-core/src/lib.rs declares no \
                 `mod {stem};`. Either the module was renamed and the \
                 scrape is now reading a file nothing imports, or this row \
                 is stale — remove it or fix the name.",
                m.file
            );
        }
    }

    /// Every width this module spends is classified as a domain or a
    /// magnitude — by scraping the widths, not by counting the table.
    ///
    /// `the_domain_table_states_its_own_coverage` pins `DOMAINS.len()`,
    /// which fires only when the table *changes size*. It cannot make a
    /// newly added width acquire a row: spend `TOOL_TIER_BITS` on a new
    /// `sim-core` enumeration, bound it nowhere, and the count is still
    /// ten and still green. So this reads this file's own `*_BITS` block
    /// and forces each width into one of two named sets. A width that is
    /// in neither fails, and the fix is a sentence either way.
    /// The fourth value `PART_BITS` can hold is not a rung, and the decoder
    /// refuses it rather than folding it onto one (v58).
    ///
    /// **This is the pin that makes a fourth rung a wire decision.** `Part`
    /// is an enum, so `DOMAINS` cannot scrape a member block off it the way
    /// it does off a `pub const DEATH_BY_*` block — the growth guard is
    /// therefore a compile-time assert beside the enum (`collide.rs`) and
    /// this value pin here. Add an arm (`NOW.md` §0hs item 2) and this test
    /// goes red, which is the point: it forces the question *does the
    /// marker still fit two bits* instead of silently drawing an arm hit as
    /// a chest hit.
    ///
    /// Refusing rather than masking is the `HURT_SECTOR_BITS` posture. A
    /// marker on the wrong rung teaches a player the wrong thing about
    /// their aim, which is worse than no marker at all.
    #[test]
    fn a_part_the_ladder_does_not_price_is_refused() {
        let mut buf = [0u8; 64];

        // Built with the encoder's own layout rather than by patching a
        // byte at a guessed offset: kind, subtype, victim, part, damage.
        // A shape change here is a compile error, not a test that keeps
        // passing while it corrupts the wrong field.
        let write = |part: u32, buf: &mut [u8]| -> usize {
            let mut w = BitWriter::new(buf);
            w.write(KIND_EVENT, KIND_BITS).unwrap();
            w.write(SUB_HIT, SUB_BITS).unwrap();
            w.write(4_242, 32).unwrap();
            w.write(part, PART_BITS).unwrap();
            w.write(25, 16).unwrap();
            w.finish()
        };

        // First prove the harness builds a message the decoder accepts, so
        // the refusal below cannot be passing for an unrelated reason —
        // the vacuous-gate trap in its usual clothes.
        let len = write(Part::Head.bits() as u32, &mut buf);
        assert_eq!(
            decode_event(&buf[..len]).unwrap(),
            EventMsg::Hit {
                victim: 4_242,
                part: Part::Head,
                damage: 25
            },
            "the hand-built message must be the one the encoder makes, or \
             the refusal below proves nothing"
        );
        assert_eq!(
            &buf[..len],
            {
                let mut enc = [0u8; 64];
                let n = encode_event_hit(4_242, Part::Head, 25, &mut enc).unwrap();
                enc[..n].to_vec()
            }
            .as_slice(),
            "the hand-built layout has drifted from `encode_event_hit`"
        );

        // Now the value the ladder does not price.
        let len = write(3, &mut buf);
        assert!(
            matches!(decode_event(&buf[..len]), Err(WireError::Malformed)),
            "a part of 3 is not a rung and must be refused, never folded \
             onto Chest — it decoded as {:?}",
            decode_event(&buf[..len])
        );

        // And every value that IS a rung still round-trips, so the check
        // above cannot be satisfied by refusing everything.
        for part in Part::ALL {
            let len = write(part.bits() as u32, &mut buf);
            assert_eq!(
                decode_event(&buf[..len]).unwrap(),
                EventMsg::Hit {
                    victim: 4_242,
                    part,
                    damage: 25
                },
                "{part:?} must survive the wire"
            );
        }
    }

    #[test]
    fn every_enumeration_width_is_classified() {
        const WIRE_SRC: &str = include_str!("event.rs");

        /// Widths that bound a *magnitude* — a length, an index, a count,
        /// a duration — computed by the sim rather than chosen from a
        /// constant block. These have no domain to drift against, which
        /// is exactly why they are listed by name rather than by rule:
        /// the distinction is a judgement, and it should be made once,
        /// here, by whoever adds the width.
        const MAGNITUDES: &[&str] = &[
            "SUB_BITS",
            // A turret view's list length (v146), bounded by
            // `TURRET_AUTH_CAP`, const-asserted beside the width.
            "TURRET_AUTH_BITS",
            // A wire's ports (v150), bounded by `power::MAX_OUTS` and
            // `MAX_INS`, const-asserted beside the widths.
            "WIRE_PORT_OUT_BITS",
            "WIRE_PORT_IN_BITS",
            // What a `SUB_DRANK` says (v137, the water pass): the wire's own
            // three kinds — a mouthful, a fill, a pour — and the decoder
            // refuses the fourth. Not a sim-core enumeration.
            "DRANK_KIND_BITS",
            // A piece record's freeform half (v134): its id, bounded by
            // `build::MAX_PIECE_ID`, and its building, `MAX_BUILDINGS` —
            // both const-asserted equal to their widths; a frame's origin
            // and band, signed magnitudes refused past their widths at
            // encode; a lattice coefficient, `LATTICE_MAX_COEF`
            // const-asserted inside it; a footprint's direction, under
            // twelve, refused by `support::on_lattice` at decode.
            "PIECE_ID_BITS",
            "BUILDING_BITS",
            "ORIGIN_CM_BITS",
            "FRAME_BAND_BITS",
            "COEF_BITS",
            "SOCK_DIR_BITS",
            // A work's boost (v132): a per cent, which content bounds to
            // 1..=1000 and the encoder refuses past the width.
            "BOOST_PCT_BITS",
            // A team (v108): its member count, bounded by the wire's own
            // `TEAM_MAX` (const-asserted beside the width); a member's
            // state, the wire's own three, refused past `TEAM_STATE_MAX`;
            // and a whole-metre coordinate, bounded by `TEAM_POS_MAX_M`
            // on both ends. None is a sim-core enumeration.
            "TEAM_COUNT_BITS",
            "TEAM_STATE_BITS",
            "TEAM_POS_BITS",
            // A far report (v113): the wire's own two kinds, refused past
            // `REPORT_MAX` at both ends (const-asserted beside the width);
            // and a whole-metre place, the island's side const-asserted
            // inside the x/z width, y refused outside its biased range.
            "REPORT_BITS",
            "REPORT_XZ_BITS",
            "REPORT_Y_BITS",
            // An item description's length (v103): bounded by
            // `MAX_ITEM_DESC_BYTES`, const-asserted beside the width.
            "DESC_LEN_BITS",
            // Which deed a `SUB_HEARD` names (v93): the wire's own short
            // list, bounded by `DEED_MAX`, which a const-assert beside the
            // width guards, and both ends refuse past it.
            "DEED_BITS",
            // A gun's index among the town's sentries then the turrets (v92,
            // v143): bounded by `SENTRIES + MAX_TURRETS`, which a
            // const-assert beside the width guards, and the decoder refuses
            // past it.
            "SENTRY_BITS",
            // A bag's look (v84): `1 + species` over the count `MOB_KINDS`,
            // then the body (v110) and the crate (v159), which a const-assert
            // beside the width guards.
            "BAG_KIND_BITS",
            // An announced slot (v159), bounded by `limits::MAX_BEACONS`,
            // const-asserted beside the width.
            "BEACON_INDEX_BITS",
            // A per-mille chance (wounded v0): a unit, not an enumeration.
            // `wound::recover_chance_pm` tops out at 450 by arithmetic and
            // the field holds 1000, so a re-tuned bonus cannot outgrow it
            // without also breaking the unit; the encoder refuses past
            // 1000 either way.
            "CHANCE_PM_BITS",
            // Per-mille weather fields (weather v0): a unit, not an
            // enumeration — `Wx::in_range` bounds them at 1000 on both ends.
            "WX_PM_BITS",
            // Per-cent wet and cold readings: units, bounded at 100.
            "EXPOSURE_PCT_BITS",
            // The repair percent (v102): a unit, bounded at 100 by content
            // and by `REPAIR_PCT_MAX` on both ends.
            "REPAIR_PCT_BITS",
            // A structure's exact hp (v102): a magnitude at the stores'
            // own `u16` width, so it cannot be outgrown.
            "STRUCT_HP_BITS",
            // A grow-sync batch length, bounded by `GROW_SYNC_BATCH`.
            "GROW_SYNC_COUNT_BITS",
            // A node-stage batch length, bounded by `NODE_STAGE_BATCH`, and
            // the stage, bounded by sim-core's `gather::ORE_STAGES` — a
            // count, guarded by the compile-time assert beside the width.
            "NODE_STAGE_COUNT_BITS",
            "NODE_STAGE_BITS",
            "MOVE_SLOT_BITS",
            "INV_COUNT_BITS",
            "INV_SLOT_BITS",
            "SYNC_COUNT_BITS",
            "CATALOG_TOTAL_BITS",
            "CATALOG_COUNT_BITS",
            "NAME_LEN_BITS",
            "CRAFT_Q_COUNT_BITS",
            "RECIPE_TOTAL_BITS",
            // The blueprint mask's word index, bounded by sim-core's
            // `KNOWN_WORDS` and the assert beside the width.
            "KNOWN_WORD_BITS",
            "RECIPE_COUNT_BITS",
            "RESEARCH_TOTAL_BITS",
            "RESEARCH_COUNT_BITS",
            "RECIPE_TICKS_BITS",
            "N_INPUTS_BITS",
            "PIECE_SYNC_COUNT_BITS",
            "PIECE_DEFS_TOTAL_BITS",
            "PIECE_DEFS_COUNT_BITS",
            "N_COSTS_BITS",
            "DEPLOY_COSTS_BITS",
            "DEPLOY_SYNC_COUNT_BITS",
            "DEPLOY_DEFS_TOTAL_BITS",
            "DEPLOY_DEFS_COUNT_BITS",
            "STOCK_COUNT_BITS",
            "BAG_SYNC_COUNT_BITS",
            // The loose-stack batch (ground items v0): a length bounded by
            // `GITEM_SYNC_BATCH`, which is this module's own constant and
            // not a sim-core enumeration — so a magnitude, exactly like
            // the bag batch beside it, and guarded the same way by the
            // compile-time assert at the declaration.
            "GITEM_SYNC_COUNT_BITS",
            // The lodged-arrow batch (wire v94), the loose stacks' twin.
            "LODGED_SYNC_COUNT_BITS",
            // A plant record (wire v135): the look, stage, spot, genome,
            // band and gone reason, each bounded by a sim-core count or
            // last value (`farm::LOOK_COUNT`, `STAGE_DYING`, `SPOT_GROUND`,
            // `GENOME_VALUES`, `GONE_UPROOTED`) through a compile-time
            // assert at the declaration, and the batch length.
            "PLANT_LOOK_BITS",
            "PLANT_STAGE_BITS",
            "PLANT_SPOT_BITS",
            "PLANT_GENES_BITS",
            "PLANT_BAND_BITS",
            "PLANT_GONE_BITS",
            "PLANT_SYNC_COUNT_BITS",
            // A count bounded by `BAG_CAP`, which is a sim-core *cap* and
            // not an enumeration — `INV_COUNT_BITS`' and
            // `STOCK_COUNT_BITS`' shape, so it is classified with them.
            // What guards it against the cap being raised is the
            // compile-time assert beside the declaration, which is the
            // guard a DOMAINS row would have bought and cheaper.
            "BAGS_COUNT_BITS",
            "CONT_COUNT_BITS",
            "LOCK_CODE_BITS",
            // The skin catalog drip (skins v0): an index bounded by
            // `limits::MAX_SKINS`, a batch length bounded by `SKIN_BATCH`,
            // and the coin, a closed three-value set this module owns
            // (`COIN_NONE`/`COIN_ELO`/`COIN_ORBS`) rather than a sim-core
            // enumeration. All three are guarded by compile-time asserts or
            // `SkinRow::coherent` at both ends.
            "SKIN_TOTAL_BITS",
            "SKIN_COUNT_BITS",
            "COIN_BITS",
            // A percentage bounded by `combat::ARMOR_MAX_PCT`, which is a
            // sim-core *cap* and not an enumeration — `BAGS_COUNT_BITS`'
            // shape exactly, and classified with it for the same reason.
            // Raising the cap is guarded by the compile-time assert beside
            // the declaration; there is no member list to count.
            "ARMOR_PCT_BITS",
            // A worn piece's warmth (±100) and ward (0..=100), per cent of
            // what content states, range-checked by `ItemRow::coherent` at
            // both ends (clothing v1). Magnitudes, `ARMOR_PCT_BITS`' shape.
            "WARMTH_BITS",
            "WARD_BITS",
            // A bearing sector bounded by `combat::HURT_SECTORS`, which is
            // a sim-core *count* and not an enumeration — there is no
            // member block to scrape, only a compile-time assert beside the
            // declaration. `ARMOR_PCT_BITS`' shape, classified with it.
            "HURT_SECTOR_BITS",
            // The oven roles (v89): a bit set whose width IS sim-core's
            // `oven::PACKED_ROLE_BITS`, read rather than restated, so a
            // converter added to `ROLE_ARCHES` widens the field with it;
            // `ItemRow::coherent` refuses a value past it at both ends.
            "OVEN_ROLE_BITS",
            // The throw (v114): a tick's low byte, which wraps by design
            // (a flight is shorter than the byte's span), and the hand's
            // offset, bounded by `grounditem::TOSS_XZ_MAX_Q`/`TOSS_Y_MAX_Q`,
            // sim-core *caps* tied by compile-time asserts at the
            // declaration; `TOSS_BITS` is their sum.
            "TOSS_BORN_BITS",
            "TOSS_XZ_BITS",
            "TOSS_Y_BITS",
            "TOSS_BITS",
            // The wheel's segment (v123), an index bounded by
            // `casino::WHEEL_SEGMENTS`, a sim-core *count* tied by a
            // compile-time assert at the declaration.
            "WHEEL_SEGMENT_BITS",
            // A gun's handling (v126): a pellet count bounded by
            // `limits::MAX_PELLETS` (a compile-time assert at the
            // declaration), and cones and kicks that `content::validate`
            // holds to 45° and 20°, magnitudes `GunRow::coherent` refuses
            // past at both ends.
            "GUN_PELLET_BITS",
            "GUN_CONE_BITS",
            "GUN_RECOIL_BITS",
            "GUN_RELOAD_BITS",
            // v144: a bloom's hold and bleed in ticks (`validate` caps both
            // at a minute; `GunRow::coherent` refuses past the width) and a
            // bullet's drop, `world::SHOT_DROP_BITS` — `bake_ranged` refuses
            // a firearm round that drops past it.
            "GUN_BLOOM_TICK_BITS",
            "GUN_DROP_BITS",
        ];

        let mut widths = Vec::new();
        for line in WIRE_SRC.lines() {
            // An optional `pub(crate)` first: two of these widths are
            // spent by the C→S encoder in `lib.rs` and declared here so
            // this gate can see them at all. A scrape that only read
            // private consts would have skipped exactly the widths that
            // needed a reason to live in this file.
            let line = line.trim();
            let line = line.strip_prefix("pub(crate) ").unwrap_or(line);
            let Some(rest) = line.strip_prefix("const ") else {
                continue;
            };
            let Some((name, _)) = rest.split_once(": u32 = ") else {
                continue;
            };
            if !name.ends_with("_BITS") {
                continue;
            }
            widths.push(name);
        }

        assert!(
            widths.len() >= 33,
            "only {} `*_BITS` widths parsed out of event.rs — the \
             declaration shape changed and this gate is reading nothing.",
            widths.len()
        );

        for name in &widths {
            let is_domain = DOMAINS.iter().any(|d| d.wire_site == *name);
            let is_magnitude = MAGNITUDES.contains(name);
            assert!(
                is_domain != is_magnitude,
                "{name} is {}. Every width this module spends is one of \
                 two things: a *domain*, bounding a sim-core enumeration \
                 that can grow past it (add a DOMAINS row, and the ten \
                 pins there start guarding it), or a *magnitude*, bounding \
                 a length or index the sim computes (add it to MAGNITUDES \
                 above). A width in neither is the 2026-08-05 failure with \
                 nothing watching for it; a width in both is a table that \
                 contradicts itself.",
                if is_domain {
                    "both a DOMAINS row and a listed magnitude"
                } else {
                    "in neither DOMAINS nor MAGNITUDES"
                }
            );
        }

        // Every DOMAINS row names a width that actually exists — a typo
        // or a renamed const would otherwise leave a row guarding nothing
        // while still counting toward the ten.
        for d in DOMAINS {
            assert!(
                widths.contains(&d.wire_site),
                "{}: DOMAINS names its width `{}` and event.rs declares no \
                 such `const {}: u32`. The row is guarding a field that \
                 does not exist under that name.",
                d.what,
                d.wire_site,
                d.wire_site
            );
        }
    }

    /// The one domain whose bound is *derived* rather than restated stays
    /// derived, and the largest live value actually survives the encoder.
    ///
    /// The numeric checks above are necessary and not sufficient: they
    /// prove the value fits the field, not that the range check in
    /// `encode_event_death` agrees. This drives the real encoder with the
    /// highest cause the sim can produce and asserts bytes came out — the
    /// judge's own reproduction of the FAIL, kept as a gate rather than a
    /// report.
    #[test]
    fn the_highest_live_death_cause_encodes() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for cause in 0..=sim_core::world::DEATH_BY_MAX {
            let n = encode_event_death(7, 9, cause, 3, 250, 60, &mut buf).unwrap_or_else(|e| {
                panic!(
                    "death cause {cause} is live in the sim and the wire \
                     refused it ({e:?}). This is the 2026-08-05 failure \
                     exactly: the victim's client never learns it died, so \
                     the death screen never opens and the body is parked \
                     until it is killed again."
                )
            });
            match decode_event(&buf[..n]) {
                Ok(EventMsg::Death { cause: got, .. }) => assert_eq!(
                    got, cause,
                    "death cause {cause} did not survive the round trip"
                ),
                other => panic!("death cause {cause} decoded as {other:?}"),
            }
        }

        // And the first pattern past the domain is still refused at both
        // ends — the closed-set posture the domain comment claims.
        let forged = sim_core::world::DEATH_BY_MAX + 1;
        if (forged as u32) < (1 << DEATH_CAUSE_BITS) {
            assert_eq!(
                encode_event_death(7, 9, forged, 3, 250, 60, &mut buf),
                Err(WireError::Range),
                "cause {forged} is not a live death and the encoder let it \
                 through — the domain is no longer closed"
            );
        }
    }

    /// The two non-saturating refusal domains refuse their slack at BOTH
    /// ends (NOW.md §5b, decode side). `BAG_GONE_*` tops out at 2 in a
    /// 2-bit field and `REFUSE_C_*` at 3 in a 4-bit one, so `why == 3` and
    /// `reason` 4..=15 fit the width while naming nothing in the sim's
    /// ledger. Until 2026-08-17 the decoder passed them through intact —
    /// a value no rule owns, handed to the HUD — and `encode_event_bag_
    /// removed` checked only the width. Both bounds now derive from the
    /// sim's own `*_MAX` (`the_highest_live_death_cause_encodes`' posture),
    /// and the forged patterns are `Malformed`, which the client's pump
    /// counts and drops (`ClientCore::on_stream`) — never a panic, never a
    /// disconnect. Forged by hand because the encoder refuses them.
    #[test]
    fn the_refusal_slack_refuses_at_both_ends() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];

        // Every live bag-removal reason still round-trips…
        for why in 0..=sim_core::backpack::BAG_GONE_MAX {
            let len = encode_event_bag_removed(11, why as u8, &mut buf).unwrap();
            match decode_event(&buf[..len]).unwrap() {
                EventMsg::BagRemoved { id: 11, why: got } => assert_eq!(got as u32, why),
                other => panic!("why {why} decoded as {other:?}"),
            }
        }
        // …the encoder refuses the first pattern past the ledger (it fits
        // the width, which is exactly why the check must be the domain)…
        let forged_why = sim_core::backpack::BAG_GONE_MAX + 1;
        const { assert!(sim_core::backpack::BAG_GONE_MAX + 1 < (1 << BAG_GONE_BITS)) };
        assert_eq!(
            encode_event_bag_removed(11, forged_why as u8, &mut buf),
            Err(WireError::Range),
            "why {forged_why} names no BAG_GONE_* and the encoder let it through"
        );
        // …and the decoder refuses it off the wire, because a client that
        // trusted the encoder's checks would be trusting a server it has
        // no reason to.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_EVENT, KIND_BITS).unwrap();
        w.write(SUB_BAG_REMOVED, SUB_BITS).unwrap();
        w.write(11, 32).unwrap();
        w.write(forged_why, BAG_GONE_BITS).unwrap();
        let len = w.finish();
        assert_eq!(
            decode_event(&buf[..len]),
            Err(WireError::Malformed),
            "a forged why == {forged_why} must be refused, not passed through"
        );

        // The consume refusal: every value the width holds past the
        // ledger — the whole 4..=15 forgery range — is `Malformed`.
        for reason in (sim_core::survival::REFUSE_C_MAX + 1)..(1 << REFUSE_C_BITS) {
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_EVENT, KIND_BITS).unwrap();
            w.write(SUB_CONSUME_REFUSED, SUB_BITS).unwrap();
            w.write(reason, REFUSE_C_BITS).unwrap();
            let len = w.finish();
            assert_eq!(
                decode_event(&buf[..len]),
                Err(WireError::Malformed),
                "reason {reason} names no REFUSE_C_* and decoded anyway"
            );
        }
        // The encoder half already held (`encode_event_consume_refused`);
        // pinned here so the two ends are asserted side by side.
        assert_eq!(
            encode_event_consume_refused((sim_core::survival::REFUSE_C_MAX + 1) as u8, &mut buf),
            Err(WireError::Range)
        );
        // And the live set still crosses.
        for reason in 1..=sim_core::survival::REFUSE_C_MAX {
            let len = encode_event_consume_refused(reason as u8, &mut buf).unwrap();
            assert_eq!(
                decode_event(&buf[..len]).unwrap(),
                EventMsg::ConsumeRefused {
                    reason: reason as u8
                }
            );
        }

        // Craft and deploy refusals: zero is live, so only the tail past
        // each ledger is forged — refused at both ends.
        type Enc = fn(u8, &mut [u8]) -> Result<usize, WireError>;
        type Msg = fn(u8) -> EventMsg;
        let rows: [(u32, u32, Enc, Msg); 2] = [
            (
                SUB_CRAFT_REFUSED,
                sim_core::craft::REFUSE_CR_MAX,
                encode_event_craft_refused,
                |reason| EventMsg::CraftRefused { reason },
            ),
            (
                SUB_DEPLOY_REFUSED,
                sim_core::deploy::REFUSE_D_MAX,
                encode_event_deploy_refused,
                |reason| EventMsg::DeployRefused { reason },
            ),
        ];
        for (sub, max, encode, msg) in rows {
            for reason in 0..=max {
                let len = encode(reason as u8, &mut buf).unwrap();
                assert_eq!(decode_event(&buf[..len]).unwrap(), msg(reason as u8));
            }
            assert_eq!(encode((max + 1) as u8, &mut buf), Err(WireError::Range));
            for reason in (max + 1)..256 {
                let mut w = BitWriter::new(&mut buf);
                w.write(KIND_EVENT, KIND_BITS).unwrap();
                w.write(sub, SUB_BITS).unwrap();
                w.write(reason, 8).unwrap();
                let len = w.finish();
                assert_eq!(
                    decode_event(&buf[..len]),
                    Err(WireError::Malformed),
                    "sub {sub}: reason {reason} is past the ledger and decoded anyway"
                );
            }
        }
    }

    /// **Every encoder must have a decoder**, checked against this file's
    /// own source rather than against a list somebody maintains.
    ///
    /// `SUB_KNOWN` shipped at research v0 with `encode_event_known`, a
    /// `EventMsg::Known` variant, a server that called it on every
    /// purchase and a `ClientCore` handler waiting for it — and no arm in
    /// `decode_event`. Every one of those frames came back `Malformed`, so
    /// the client's blueprint mask was never set by anything, for the whole
    /// life of the feature. Nothing caught it. `test_protocol_golden` pins
    /// what the encoder emits and an encoder with no reader is byte-perfect;
    /// the round-trip tests above cover the subtypes somebody remembered to
    /// write a round trip for, which is exactly the set that was never the
    /// problem.
    ///
    /// So the check is structural. Every `begin(buf, SUB_X)` in this file
    /// names a subtype the encoder can produce; every `SUB_X =>` names one
    /// the decoder can read. The first set must be a subset of the second,
    /// and a half-built subtype is red the moment its encoder lands.
    /// A bare Rust identifier — letters, digits and underscores, nothing
    /// else. What separates a real `SUB_*` constant from a fragment of a
    /// string literal or a grouped match pattern.
    fn is_ident(s: &str) -> bool {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }

    #[test]
    fn every_encoder_has_a_decoder() {
        const SRC: &str = include_str!("event.rs");

        let mut encoded: Vec<&str> = Vec::new();
        let mut decoded: Vec<&str> = Vec::new();
        for line in SRC.lines() {
            let line = line.trim();
            // Comments are not code, and this gate's own prose names both
            // shapes it scans for — it found itself on the first run.
            if line.starts_with("//") {
                continue;
            }
            // The encoder side: `let mut w = begin(buf, SUB_X)?;`
            if let Some(i) = line.find("begin(buf, SUB_") {
                let rest = &line[i + "begin(buf, ".len()..];
                if let Some((name, _)) = rest.split_once(')') {
                    // An identifier only. This gate's own source contains
                    // the string literal it scans for, so the second thing
                    // it found was a fragment of itself — `SUB_"`.
                    if is_ident(name) {
                        encoded.push(name);
                    }
                }
            }
            // The decoder side: `SUB_X => …`, the match arms.
            if line.starts_with("SUB_") {
                if let Some((name, _)) = line.split_once(" =>") {
                    if is_ident(name) {
                        decoded.push(name);
                    }
                }
            }
        }

        assert!(
            encoded.len() > 20,
            "the encoder scan found only {} subtypes — the `begin(buf, …)` \
             shape changed and this gate is now checking nothing",
            encoded.len()
        );
        assert!(
            decoded.len() > 20,
            "the decoder scan found only {} arms — the match's shape \
             changed and this gate is now checking nothing",
            decoded.len()
        );

        for name in &encoded {
            assert!(
                decoded.contains(name),
                "{name} has an encoder and no arm in `decode_event`, so \
                 every frame it produces decodes as `Malformed` and the \
                 fact it carries never reaches a client. This is exactly \
                 how SUB_KNOWN shipped dead. Add the arm in the same \
                 commit as the encoder."
            );
        }
    }

    /// And the mask itself round-trips, both halves, through the real
    /// encoder and the real decoder — the check whose absence let the
    /// missing arm hide. A mask with only low bits set would pass with the
    /// two halves swapped.
    #[test]
    fn known_decodes_to_the_mask_that_was_encoded() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        for word in [0u8, 1] {
            for bits in [0u64, 1, 1 << 3 | 1 << 40, 1 << 63, u64::MAX] {
                let len = encode_event_known(word, bits, &mut buf).unwrap();
                assert_eq!(
                    decode_event(&buf[..len]).unwrap(),
                    EventMsg::Known { word, bits },
                    "word {word} of the blueprint mask, {bits:#x}, did not survive the wire"
                );
            }
        }
        // A word past the mask is refused at both ends.
        assert_eq!(
            encode_event_known(KNOWN_WORDS as u8, 1, &mut buf),
            Err(WireError::Range)
        );
    }
}

#[cfg(test)]
mod assist_bounds {
    use super::*;
    #[test]
    fn progress_has_one_domain_on_both_sides_of_the_wire() {
        let mut buf = [0; 32];
        for ticks in [0, 1, sim_core::assist::ASSIST_TICKS] {
            let n = encode_event_assist(11, 22, ticks, &mut buf).unwrap();
            assert_eq!(
                decode_event(&buf[..n]).unwrap(),
                EventMsg::Assist {
                    helper: 11,
                    target: 22,
                    ticks
                }
            );
        }
        for ticks in [sim_core::assist::ASSIST_TICKS + 1, u16::MAX] {
            assert_eq!(
                encode_event_assist(11, 22, ticks, &mut buf),
                Err(WireError::Range)
            );
            let mut w = begin(&mut buf, SUB_ASSIST).unwrap();
            w.write(11, 32).unwrap();
            w.write(22, 32).unwrap();
            w.write(ticks as u32, 16).unwrap();
            let n = w.finish();
            assert_eq!(decode_event(&buf[..n]), Err(WireError::Malformed));
        }
    }
}

#[cfg(test)]
mod plant_bounds {
    use super::*;

    fn corn() -> WirePlant {
        WirePlant {
            id: 9,
            look: sim_core::farm::LOOK_CORN,
            stage: sim_core::farm::STAGE_SAPLING,
            spot: 2,
            genes: 77,
            band: 10,
            dry: false,
            qx: 1_000,
            qy: 300,
            qz: 2_000,
        }
    }

    #[test]
    fn a_plant_and_its_removal_round_trip() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let p = corn();
        let n = encode_event_plant(&p, &mut buf).unwrap();
        assert_eq!(decode_event(&buf[..n]).unwrap(), EventMsg::Plant(p));
        let n = encode_event_plant_gone(9, sim_core::farm::GONE_UPROOTED, &mut buf).unwrap();
        assert_eq!(
            decode_event(&buf[..n]).unwrap(),
            EventMsg::PlantGone { id: 9, reason: 4 }
        );
        let ground = WirePlant {
            spot: sim_core::farm::SPOT_GROUND,
            ..p
        };
        let n = encode_event_plant_sync(false, &[p, ground], &mut buf).unwrap();
        let EventMsg::PlantSync { reset, recs, count } = decode_event(&buf[..n]).unwrap() else {
            panic!("not a plant sync");
        };
        assert!(!reset && count == 2 && recs[0] == p && recs[1] == ground);
        // An empty batch says only "clear": never without the reset.
        assert!(encode_event_plant_sync(true, &[], &mut buf).is_ok());
        assert_eq!(
            encode_event_plant_sync(false, &[], &mut buf),
            Err(WireError::Cap)
        );
    }

    #[test]
    fn a_plant_no_sim_holds_is_refused_both_ways() {
        let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
        let bad = [
            WirePlant { id: 0, ..corn() },
            WirePlant {
                look: sim_core::farm::LOOK_COUNT,
                ..corn()
            },
            WirePlant { spot: 6, ..corn() },
            WirePlant { spot: 14, ..corn() },
            WirePlant {
                genes: sim_core::farm::GENOME_VALUES as u16,
                ..corn()
            },
            WirePlant { band: 11, ..corn() },
        ];
        for p in bad {
            assert_eq!(
                encode_event_plant(&p, &mut buf),
                Err(WireError::Range),
                "{p:?}"
            );
            // The same record hand-written past the encoder's check.
            let mut w = begin(&mut buf, SUB_PLANT).unwrap();
            w.write_bit(false).unwrap();
            w.write(p.id, 32).unwrap();
            w.write(p.look as u32, PLANT_LOOK_BITS).unwrap();
            w.write(p.stage as u32, PLANT_STAGE_BITS).unwrap();
            w.write(p.spot as u32, PLANT_SPOT_BITS).unwrap();
            w.write(p.genes as u32, PLANT_GENES_BITS).unwrap();
            w.write(p.band as u32, PLANT_BAND_BITS).unwrap();
            w.write_bit(p.dry).unwrap();
            w.write(p.qx as u32, POS_XZ_BITS).unwrap();
            w.write((p.qy + POS_Y_BIAS) as u32, POS_Y_BITS).unwrap();
            w.write(p.qz as u32, POS_XZ_BITS).unwrap();
            let n = w.finish();
            assert_eq!(decode_event(&buf[..n]), Err(WireError::Malformed), "{p:?}");
        }
        assert_eq!(
            encode_event_plant_gone(9, sim_core::farm::GONE_UPROOTED + 1, &mut buf),
            Err(WireError::Range)
        );
    }
}
