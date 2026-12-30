//! World state, the command buffer, the tick, and `state_hash` (DESIGN.md
//! §4/§7). Fixed-capacity everything: no allocation anywhere in this module,
//! at construction or in the tick. All mutation flows through `Command`s
//! applied in submission order, then players step in slot order — the fixed
//! order determinism requires.

use crate::backpack::{BackpackContent, Backpacks};
use crate::build::{self, BuildContent, Pieces};
use crate::combat::{self, CombatContent};
use crate::craft::{self, CraftContent, CraftJob};
use crate::deploy::{self, DeployContent, Deploys};
use crate::fmath::floor_i32;
use crate::gather::{self, cell_key, GatherContent, ItemStack, SlotLives, Swing, NO_CELL, NO_ITEM};
use crate::input::InputFrame;
use crate::inventory;
use crate::limits::{
    BOX_SLOTS, CRAFT_QUEUE, HOTBAR_SLOTS, INV_SLOTS, MAX_ARROWS, MAX_COMMANDS_PER_TICK,
    MAX_EVENTS_PER_TICK, MAX_PLAYERS, MAX_REMOVALS_PER_TICK, STATE_HASH_INTERVAL, WEAR_SLOTS,
};
use crate::loot::LootContent;
use crate::melee;
use crate::mob;
use crate::movement::{self, quant_xz, quant_y, Body, POS_XZ_Q, POS_Y_Q};
use crate::persist::PlayerSave;
use crate::ranged;
use crate::rng::cell_hash;
use crate::survival::{self, SurvivalContent};
use crate::terrain::{self, ScatterTable};
use crate::trust::{TrustLedger, TrustRow, TrustSeat};
use crate::yaw_lut::yaw_dir;
use xxhash_rust::xxh3::Xxh3;

/// Noise channel reserved for spawn-point selection.
const CH_SPAWN: u32 = 96;

/// Beach spawn ring (DECISIONS.md §open, "beach spawn ring"). Every number
/// here is a documented default, none of them spoken.
///
/// The ray bracket is geometry, not taste: the continent falloff puts the
/// coastline at `CONTINENT_RADIUS` ± wobble with a 160 m edge, so land is
/// solid well inside 640 m and the sea floor is below the target well
/// before 1024 m — which is also the largest radius that keeps every
/// bearing's outer probe inside the 2048 m island square (an axis bearing
/// lands exactly on its edge).
const SPAWN_CANDIDATES: i32 = 48;
const SPAWN_RAY_INNER: f32 = terrain::ISLAND_SIZE * 0.3125;
const SPAWN_RAY_OUTER: f32 = terrain::ISLAND_SIZE * 0.5;
/// Where on the beach to stand: above `movement::WADE_GROUND_MAX` (0.4 m,
/// so a fresh spawn is on sand and not wading) and below the 2 m beach mask.
const SPAWN_TARGET_H: f32 = 1.2;
/// 384 m of bracket halved 12 times = under 10 cm of shoreline resolution.
const SPAWN_BISECT_ITERS: i32 = 12;
/// The walkability shape used by foundations and the old placeholder alike.
const SPAWN_MAX_SLOPE: f32 = 1.0;
/// Clearance from any scatter slot center, metres.
///
/// **Raised 4.0 → 4.5 when the tree pool gained a second, wider species**
/// (operator, 2026-08-10: *"im fine with raising the sim or whatever we got
/// the juice i think"*). The derivation, which is now checked rather than
/// merely stated: the widest thing a tree presents at body height (its
/// trunk — since the trees tripled in height on 2026-10-13 the lowest limbs
/// are 8 m up) at the largest scale `scatter` rolls (`SLOT_SCALE_MAX`, 1.1),
/// plus `CAPSULE_RADIUS_M` (0.4) of touching distance, plus standing room so
/// a spawn does not open with a trunk filling the frame.
///
/// **This used to credit `ci/pine_shape.mjs` with closing that arithmetic, and
/// that gate does not exist** — it went with the browser client, so the
/// derivation was a dead citation of the exact kind `CLAUDE.md` says to
/// assume about any `.mjs` a doc comment names. It is closed in Rust now, by
/// `crates/client/tests/tree.rs::a_fresh_spawn_stands_clear_of_the_widest_tree`
/// — the client is the crate that can see both the mesh and this constant.
/// `pub` for that reason and no other.
pub const SPAWN_CLEAR_M: f32 = 4.5;

/// How often a stuck arrow asks whether it is still in something, in ticks
/// (`World::unstick_arrows`): once a second.
const UNSTICK_EVERY_TICKS: u64 = crate::limits::TICK_HZ as u64;

/// Integer event codes (CLAUDE.md wall 3) — the sim's outbound facts, one
/// ring per tick, drained by the server after `tick` returns.
/// EV_GATHER: a = player id, b = item index << 16 | units actually added
/// (0 = the pack was full and every unit went to the ground; the loss is
/// announced, never silent — `EV_CRAFT_DONE` has said this since it
/// landed and this one now says it too), c = units that did not fit and
/// went to the spill at the feet (wire v102: a partial spill is `b`'s low
/// half > 0 *and* c > 0, one event for both halves; a give-back's
/// `World::announce_spill` is zero added and c the item's spilled total).
/// Read it as "these units entered your inventory", not as "a node paid":
/// looting a backpack (backpack.rs) announces its take the same way, and
/// deliberately — the client's `+N Item` toast is the right feedback for
/// both, and loot pays in the currency gathering already pays in.
///
/// **Every producer owes the zero its meaning.** All of them only push when
/// something was actually owed — `gather::swing` guards on `pay > 0` and
/// on `sec_pay > 0`, `backpack`'s loot walk skips a slot it took nothing
/// from, a give (`World::give`, to the receiver) refuses before it pushes
/// when nothing fit — so a zero here is never "nothing happened". A new
/// producer that pushes an unowed zero silently turns the client's "pack
/// full" line into a lie, which is why the guards are stated rather than
/// assumed.
pub const EV_GATHER: u8 = 1;
/// EV_SLOT_HARVESTED: a = cell key (cx << 16 | cz), b = terrain occupant
/// ordinal (`terrain::Occupant as u32`) — *what* stopped standing there,
/// not which row of the gather table it came from. It read "gatherable
/// index" while only nodes could be exhausted, and that was the same
/// number minus one; a barrel has no gather row at all, so the event now
/// names the occupant and covers both. The wire is unaffected either way:
/// the server sends the cell alone (`encode_event_slot_change`) and the
/// client re-derives the occupant from shared worldgen.
pub const EV_SLOT_HARVESTED: u8 = 2;
/// EV_SLOT_RESPAWNED: a = cell key, b = the tick a sapling is grown by (low
/// 32 bits), c = 1 when a tree came back as a sapling. Both 0 for anything
/// that comes back whole.
pub const EV_SLOT_RESPAWNED: u8 = 3;
/// EV_WEAK_MARK: a = player id, b = cell key, c = weak-hit bit << 8 |
/// next mark heading (u8 over the 256-entry yaw LUT). Swinger-only fact:
/// the mark is per-player (gather.rs).
pub const EV_WEAK_MARK: u8 = 4;
/// EV_CRAFT_DONE: a = player id, b = item index << 16 | units actually
/// added (0 = full inventory; the loss is announced, never silent), c =
/// units that did not fit and went to the feet (`EV_GATHER`'s c).
pub const EV_CRAFT_DONE: u8 = 5;
/// EV_CRAFT_REFUSED: a = player id, b = `craft::REFUSE_*` reason code.
pub const EV_CRAFT_REFUSED: u8 = 6;
/// EV_PIECE_PLACED: a = build cell key (cx << 16 | cz), b = level << 16 |
/// loc << 8 | piece row.
pub const EV_PIECE_PLACED: u8 = 7;
/// EV_BUILD_REFUSED: a = player id, b = `build::REFUSE_B_*` reason code.
pub const EV_BUILD_REFUSED: u8 = 8;
/// EV_DEPLOY_PLACED: a = build cell key, b = level << 16 | loc << 8 |
/// row, c = owner player id.
pub const EV_DEPLOY_PLACED: u8 = 9;
/// EV_DEPLOY_REFUSED: a = player id, b = `deploy::REFUSE_D_*` reason.
pub const EV_DEPLOY_REFUSED: u8 = 10;
/// EV_PIECE_REMOVED: a = build cell key, b = level << 16 | loc << 8 | row
/// (the wire broadcasts and restarts in-progress walks). One code for all
/// three ways a piece leaves the world — decay's sweep, a raid swing, and
/// the structural collapse either of them can start (build.rs
/// `collapse_from`) — because a client redraws the same way for each.
pub const EV_PIECE_REMOVED: u8 = 11;
/// EV_DEPLOY_REMOVED: a = build cell key, b = level << 16 | loc << 8 | row,
/// c = owner player id (sim-side, like the placement's: the wire record is
/// the address alone).
pub const EV_DEPLOY_REMOVED: u8 = 12;
/// EV_STOCK: a = feeder player id, b = hearth cell key, c = level — the
/// feed ack; the wire reads the hearth's stock from the world at encode.
pub const EV_STOCK: u8 = 13;
/// EV_DOOR: a = build cell key, b = level << 16 | loc << 8 | has_lock << 2
/// | locked << 1 | open, c = the player whose action changed it. The
/// door's whole state, absolute, whether the toggle, the lock or the
/// keypad moved it (lock v1). Broadcast — door state is a world fact like
/// a placement. The three bits are the door as the world sees it and
/// nothing more: no code, no owner and no remembered list is on this
/// lane, because none of it is a client's to know. A **box's** lock rides
/// the same lane (locks on boxes): the event is addressed, and a box's
/// `open` bit is simply always 0.
pub const EV_DOOR: u8 = 14;
/// EV_HIT: a = attacker player id, b = victim player id, c = the part in
/// the high bits over the damage dealt (`hit_c`, v58).
/// The attacker's fact — the hitmarker, not the truth; EV_HEALTH is what
/// the victim's bar reads (combat.rs).
///
/// `c` is **packed**, and that is the whole of the "two spare bits" this
/// event had: `a` is what the server routes on and `b` already carries a
/// mob tag in its own high bits (`mob::mob_id`), so the only field with
/// room was the damage — a `u16` sitting in a `u32`. Read it with
/// [`hit_part`] and [`hit_damage`], never by hand.
///
/// Why the part rides here at all: the ladder pays x2 / x1 / x0.5 off
/// where the line crossed the cylinder, and until v58 the wire carried
/// only the product. A halved number is easier to misread as a miss than
/// a doubled one is to read as a skull, so aim was unlearnable in play —
/// three rungs of arithmetic with no way to perceive any of them.
pub const EV_HIT: u8 = 15;

/// Where the part sits in [`EV_HIT`]'s `c`. Sixteen, because the damage
/// below it is a `u16` and occupies the whole low half.
pub const HIT_PART_SHIFT: u32 = 16;

/// `EV_HIT`'s victim for a blow on a structure: no body, the attacker's
/// hitmarker only (`client_core::core::NO_VICTIM`'s value).
pub const STRUCT_VICTIM: u32 = u32::MAX;

/// Where `EV_IMPACT`'s weapon kind sits in `a`: below the surface's byte,
/// above `qx` (`POS_XZ_BITS` = 17 of the low 20).
pub const IMPACT_KIND_SHIFT: u32 = 20;

/// `EV_IMPACT`'s `a`: surface << 24 | weapon kind << 20 | x quanta.
pub fn impact_a(surf: u8, kind: u8, qx: i32) -> u32 {
    (surf as u32) << 24 | ((kind as u32) & 0xF) << IMPACT_KIND_SHIFT | (qx as u32 & 0xF_FFFF)
}

/// The three parts of an `EV_IMPACT`'s `a`: (surface, weapon kind, x).
pub fn impact_parts(a: u32) -> (u8, u8, i32) {
    (
        (a >> 24) as u8,
        ((a >> IMPACT_KIND_SHIFT) & 0xF) as u8,
        (a & 0xF_FFFF) as i32,
    )
}

/// Where `EV_FIRE`'s burn time sits in `a`, above `qx`.
pub const FIRE_TICKS_SHIFT: u32 = 20;

/// `EV_FIRE`'s `a`: ticks it burns << 20 | x quanta. Twelve bits of ticks
/// is 136 s, past the 120 `content` lets a fire burn.
pub fn fire_a(ticks: u16, qx: i32) -> u32 {
    (u32::from(ticks) & 0xFFF) << FIRE_TICKS_SHIFT | (qx as u32 & 0xF_FFFF)
}

/// The two parts of an `EV_FIRE`'s `a`: (ticks it burns, x).
pub fn fire_parts(a: u32) -> (u16, i32) {
    ((a >> FIRE_TICKS_SHIFT) as u16, (a & 0xF_FFFF) as i32)
}

/// Pack an `EV_HIT` payload: the part above the damage it already scaled.
#[inline]
pub fn hit_c(part: crate::collide::Part, damage: u16) -> u32 {
    ((part.bits() as u32) << HIT_PART_SHIFT) | damage as u32
}

/// The rung out of an `EV_HIT` payload.
///
/// Total, unlike [`crate::collide::Part::from_bits`], because the only
/// producer is [`hit_c`] and a value it cannot make is a sim bug rather
/// than an untrusted input — `Chest` is the identity rung and the
/// documented fallback, so a garbled read costs the marker its colour and
/// never its existence. The wire does **not** inherit this leniency; the
/// decoder range-checks (`protocol::event`).
#[inline]
pub fn hit_part(c: u32) -> crate::collide::Part {
    crate::collide::Part::from_bits(((c >> HIT_PART_SHIFT) & 0b11) as u8)
        .unwrap_or(crate::collide::Part::Chest)
}

/// [`EV_HURT`]'s `c` bit for a blow that crossed the victim's head: what
/// the victim hears as Rust's headshot crunch. Above the `u16` damage.
pub const HURT_HEAD: u32 = 1 << 16;

/// `EV_HURT`'s `c`: the damage, with [`HURT_HEAD`] for a head blow.
#[inline]
pub fn hurt_c(part: crate::collide::Part, damage: u16) -> u32 {
    let head = if part == crate::collide::Part::Head {
        HURT_HEAD
    } else {
        0
    };
    head | damage as u32
}

/// The scaled damage out of an `EV_HIT` payload.
#[inline]
pub fn hit_damage(c: u32) -> u16 {
    (c & 0xffff) as u16
}
/// EV_HEALTH: a = player id, b = hp after the change, c = max hp. Own-fact,
/// absolute: a client that misses one hears the whole truth from the next.
pub const EV_HEALTH: u8 = 16;
/// EV_DEATH: a = the player who died, b = the player who killed them
/// (equal to `a` if that ever becomes possible; today nothing but another
/// hand can kill). Broadcast — a death is a world fact like a placement.
pub const EV_DEATH: u8 = 17;
/// EV_BAG_DROPPED: a = container id, b = the container's owner — the
/// player whose body it came off for a death bag, the smasher for a
/// barrel's loot, the dead animal's tagged mob id for a corpse bag
/// (`backpack::stand_up`). Broadcast — a container on the ground is a
/// world fact like a placement; the wire reads its position out of the
/// store at encode, the way a hearth's stock is read (backpack.rs), and
/// carries no owner at all, so `b` is a sim-side fact only.
pub const EV_BAG_DROPPED: u8 = 18;
/// EV_BAG_REMOVED: a = backpack id, b = `backpack::BAG_GONE_*` (despawn,
/// emptied, evicted). Broadcast, and it restarts in-progress bag sync
/// walks the same way a piece/deploy removal does.
pub const EV_BAG_REMOVED: u8 = 19;
/// EV_STRUCT_HIT: a = build cell key, b = `STRUCT_DEPLOY_BIT` | level << 16
/// | loc << 8 | row, c = damage dealt << 16 | hp left. The raid's progress
/// bar — a wall that shows nothing under thirty swings reads as an
/// invulnerable wall, so this is the one place a structure's hp crosses
/// the wire (build.rs otherwise keeps hp sim-only). Destruction still
/// arrives as EV_PIECE_REMOVED / EV_DEPLOY_REMOVED; this never carries it.
pub const EV_STRUCT_HIT: u8 = 20;
/// EV_VITALS: a = player id, b = food << 16 | water, c = max food << 16 |
/// max water. Own-fact and absolute, for exactly `EV_HEALTH`'s reason — a
/// client that misses one hears the whole truth from the next, so no
/// client-side meter can drift away from the sim's (survival.rs).
pub const EV_VITALS: u8 = 21;
/// EV_CONSUMED: a = player id, b = item index << 16 | inventory slot. The
/// eat acknowledgement — own-fact, and the client's cue to play the ramp.
pub const EV_CONSUMED: u8 = 22;
/// EV_CONSUME_REFUSED: a = player id, b = `survival::REFUSE_C_*`. A button
/// that eats the input and says nothing is indistinguishable from a broken
/// one, so every refusal is announced (craft/build/deploy's posture).
pub const EV_CONSUME_REFUSED: u8 = 23;
/// EV_DRANK: a = player id, b = `survival::drank_b(kind, n)`: a mouthful
/// (`DRANK_DRINK`, n the water units restored, c = hp the drink cost), a
/// vessel filled (`DRANK_FILL`, n 1 for salt) or one poured out
/// (`DRANK_POUR`, n the fires it put out, c the planters it reached, with
/// `survival::POURED_SALT` set for salt water). Own-fact, and it exists for the cost: `EV_HEALTH` is absolute and
/// states the new number without naming what took it, so a client that
/// heard only the health drop could not tell a mouthful of sea from a
/// knife (survival.rs). A refused drink rides `EV_CONSUME_REFUSED` — one
/// refusal channel for the whole module.
pub const EV_DRANK: u8 = 24;
/// EV_RESPAWN: a = player id, b = 1 if the body woke on its own sleeping
/// bag, 0 if the spawn ring answered instead. Own-fact, announced by
/// `World::wake` on every respawn without exception, so "where did I wake
/// and why" is a fact the sim states rather than one a reader infers by
/// comparing a position against a bag list.
///
/// On the wire since v16, and the reason it is worth a subtype is the
/// death screen: the body no longer wakes by itself, so this is the one
/// message that says the screen may close. It still carries no position —
/// the snapshot does that, as it always did — only which anchor answered,
/// because "the bag was spent, you are on a beach" is a fact the player
/// needs and cannot read off a coordinate.
pub const EV_RESPAWN: u8 = 25;
/// EV_MOVED: a = player id, b = the move's address
/// (`inventory::addr`: from kind << 24 | from slot << 16 | to kind << 8 |
/// to slot), c = count moved << 16 | the item that left the `from` slot.
///
/// Own-fact, and it names what the sender asked for rather than the whole
/// container, because a move here is all-or-nothing: the address plus the
/// count plus the item is the entire difference between the state the
/// client predicted and the state the sim now holds. `c`'s item is the
/// reconcile hook — a client whose picture of the source slot was stale
/// gets an item id it did not expect and knows to redraw, instead of
/// silently carrying a divergence the way a partial move would leave one.
/// A swap reads as the same event; the client asked for a whole stack onto
/// an occupied slot and already holds both sides of the exchange.
pub const EV_MOVED: u8 = 26;
/// EV_MOVE_REFUSED: a = player id, b = `inventory::REFUSE_M_*` reason,
/// c = the move's address, exactly as `EV_MOVED.b` packs it.
///
/// `b` is the reason and `c` the address — the order every other refusal
/// in this lane uses (`EV_DEPLOY_REFUSED`, `EV_CONSUME_REFUSED`), so the
/// field a reader reaches for first is the same one across the lane.
///
/// The address rides along, and that is the point of the event: it is what
/// lets a client roll back the one move it predicted rather than resync a
/// container. This is the disconnect that never happens — see
/// `inventory.rs`, where the reference's three-fixes-in-half-an-hour day
/// is written down.
pub const EV_MOVE_REFUSED: u8 = 27;
/// EV_PIECE_REPAIRED: a = build cell key (cx << 16 | cz), b =
/// `STRUCT_DEPLOY_BIT` | level << 16 | loc << 8 | row, c = healed << 16 |
/// hp now.
///
/// `b` carries `EV_STRUCT_HIT`'s bit in `EV_STRUCT_HIT`'s position and
/// with its meaning: the address names the deployable store rather than
/// the piece store. A door stands in its doorway and the two share one
/// address, so the event has to say which one was mended for the same
/// reason the hit has to say which one was struck.
///
/// `a` and `b` are otherwise `EV_PIECE_PLACED`'s exactly, because it is
/// the same address said the same way; `c` is `EV_STRUCT_HIT`'s — its `c` is
/// `dealt << 16 | left`, and a repair is that event's opposite, so the two
/// halves of a wall's life story pack their numbers in the same order. A
/// client that mirrors hp off `EV_STRUCT_HIT` reads this with the same
/// shifts and no new rule.
///
/// Broadcast, not unicast: a wall's hp is a world fact, and the attacker
/// standing outside it has more use for the news than the owner does.
pub const EV_PIECE_REPAIRED: u8 = 28;

/// EV_CHARGE_PLACED: a = build cell key (cx << 16 | cz), b =
/// `STRUCT_DEPLOY_BIT` | level << 16 | loc << 8 | row, c = fuse ticks
/// until the blast.
///
/// `a` and `b` are `EV_PIECE_REPAIRED`'s exactly — the same address said
/// the same way, store bit at 24 — so a client that can draw a hit or a
/// mend on a wall can stick a charge to it with no new layout to learn.
///
/// `c` is the fuse **remaining**, not the tick it fires on. A client has
/// no shared tick origin to subtract an absolute deadline from, and a
/// countdown is what it draws either way; the sim keeps the deadline
/// (`charge::ChargeRec::fires_at`) because a deadline cannot drift and a
/// decremented counter can.
///
/// Broadcast, not unicast, and that is the point of the event: a burning
/// fuse is the one piece of news in this game that the *defender* needs
/// more than the actor does. The blast itself has no event of its own — it
/// arrives as `EV_STRUCT_HIT` from `charge::tick_fuses`, which is the same
/// news a swing makes and is already drawn.
pub const EV_CHARGE_PLACED: u8 = 29;

/// An oven's fire went in or out (`oven.rs`). `a` = `cell_key(cx, cz)`,
/// `b` = `level << 16 | loc << 8 | lit` (the body slot, since a cell may
/// hold two fires), `c` = the hand that pressed, or **0 when
/// the oven ran dry and snuffed itself** — a fact with no actor behind
/// it, the posture `EV_SLOT_RESPAWNED` already takes. **A research table
/// announces on it too** (research table v1): lit is a research running,
/// and the landing is the snuff, with no actor for the same reason.
///
/// Absolute, never a delta, for the reason `EV_DOOR` is: a client that
/// toggled optimistically is confirmed or corrected by the same event,
/// and two presses racing must not leave the two sides disagreeing about
/// which way the fire ended up. Broadcast, like the door: a lit fire is
/// visible from outside the base it is in, so hiding it from the
/// neighbourhood would make the sim disagree with the picture.
pub const EV_OVEN: u8 = 30;
/// EV_KNOCK: a = build cell key, b = level << 16 | loc << 8, c = the
/// player who knocked. Broadcast, and that **is** the feature: a knock is
/// the only channel a locked-out player has to the person inside
/// (`reference/DOORS.md` §4, shipped by the reference in Nov 2014). It
/// rides the refusal path — every press the lock turns away knocks — so
/// there is no verb to forge and nothing to rate-limit beyond the reach
/// check the press already paid.
///
/// No state, nothing persisted, no field for *why*: a knock says somebody
/// is at the door and deliberately not who is allowed through it.
pub const EV_KNOCK: u8 = 31;
/// EV_AUTH: a = build cell key, b = level << 16 | loc << 8 | grant, c =
/// the player now remembered (`lock::GRANT_*`). **Own-fact** — the sender
/// learns their own rights and nobody learns anyone else's, which is the
/// same posture `EV_HEALTH` takes and the reason a lock's remembered list
/// never crosses the wire as a list.
///
/// Only a *correct* code produces one; a wrong one is
/// `EV_DEPLOY_REFUSED` with `REFUSE_D_CODE`, so the two outcomes are two
/// codes and a client cannot mistake silence for a grant.
pub const EV_AUTH: u8 = 32;

/// EV_RESEARCH: a = the player who learned it, b = recipe index, c = the
/// coin THIS verb burned — the node's price for a tree unlock, and 0 for a
/// blueprint read (research table v1: the paper was paid for at the table,
/// possibly by somebody else). **Own-fact** — what a player knows is
/// personal (`research.rs`), so nobody else's client has any use for it
/// and broadcasting what a rival has unlocked would be handing out their
/// tech level for free.
///
/// The cost rides `c` rather than being looked up, because it is what the
/// player just paid and the table can change under a shard: an ack that
/// re-derived the price would tell them a number they were not charged.
pub const EV_RESEARCH: u8 = 33;
/// EV_RESEARCH_REFUSED: a = the player who asked, b = a
/// `research::REFUSE_R_*` reason. Own-fact, `EV_CRAFT_REFUSED`'s shape
/// exactly: a verb that refuses says why, in an integer, to the one hand
/// that pressed.
pub const EV_RESEARCH_REFUSED: u8 = 34;

/// EV_SHOT: a = the shooter's player id, b = yaw << 8 | pitch, c =
/// speed mm/tick << 16 | drop mm/tick². **Broadcast** — an arrow in the
/// air is a world fact like a door swinging, and it is the one fact in
/// combat that everyone near it needs and only the shooter had.
///
/// **`speed == 0` reads as *instantaneous*, and then the low half is the
/// reach in decimetres rather than a drop** (wire v54, `DECISIONS.md`
/// §open). A projectile cannot leave the muzzle at rest, so that pattern
/// was unreachable rather than merely unused, which is what makes it
/// spendable: it costs no field and it partitions the event into the two
/// things a ranged weapon can be. A flight is re-flown from
/// `(speed, drop)`; a beam is drawn from `(yaw, pitch, reach)` and gone
/// the same frame. Until v54 a firearm raised no `EV_SHOT` at all, so it
/// announced itself only by what it *reached* and a gunfight had no
/// sound, no flash and no line — the disclosure the reference gets from
/// audio at a hundred metres (`reference/AUDIO.md` §9).
///
/// **The payload is what a tracer needs and not one field more, and the
/// omissions are the design.** No origin: the client knows where the
/// shooter is from the snapshot, and `ranged::ARROW_EYE_MM` above the feet
/// is a constant on both sides. No item: an arrow is an arrow to look at,
/// and the day a fire arrow must *look* different is the day this earns a
/// field. What it does carry is the ballistics, because `client-core`
/// holds no content tables at all — it is a wire and prediction layer, so
/// speed and drop have to cross or the client cannot draw the curve.
///
/// Carrying them has a better reason than necessity, though. The
/// trajectory is a pure function of `(origin, yaw, pitch, speed, drop)`,
/// so a client handed all five integrates **the same arc the sim did** —
/// the quantize-both-sides law (CLAUDE.md's trap list) applied to a
/// tracer. The drawn arrow is not an approximation of the real one that
/// drifts over a second of flight; it is the same arithmetic.
///
/// This is deliberately **not** the reference game's model, and §9.1 of
/// `reference/PROJECTILES.md` is why: theirs lets the client own the
/// projectile and audits it with thirteen tolerance convars. Here the
/// client owns a *picture* of a projectile the server already fired, and
/// a forged one changes nothing but what its author sees.
pub const EV_SHOT: u8 = 35;

/// `EV_SHOT.c`'s low half carries this bit for a **bullet** (`bullet.rs`):
/// a firearm round that flies. The high half is its speed in mm/tick, as an
/// arrow's; the low half is this bit, the reach in [`SHOT_REACH_UNIT_MM`]
/// above [`SHOT_DROP_BITS`], and the drop in mm/tick² below them. An arrow's
/// drop never reaches this bit (`bake_ammo` holds a bow round's drop under
/// it), so the three readings — beam, arrow, bullet — partition the event.
pub const SHOT_BULLET: u32 = 0x8000;
/// A bullet from a silenced gun (`combat::CombatContent::quiet`): heard at
/// a bow's radius, drawn with no flash.
pub const SHOT_QUIET: u32 = 0x4000;
/// Width of a bullet's drop in `EV_SHOT.c` (mm/tick², up to 63).
pub const SHOT_DROP_BITS: u32 = 6;
/// Width of a bullet's reach in `EV_SHOT.c`, in [`SHOT_REACH_UNIT_MM`].
pub const SHOT_REACH_BITS: u32 = 8;
/// The unit of a bullet's reach in `EV_SHOT.c`: two metres, eight bits, so
/// up to 510 m — past the interest band every gun stops inside.
pub const SHOT_REACH_UNIT_MM: u32 = 2000;

/// `EV_SHOT.c` for a bullet at `speed` mm/tick, `drop` mm/tick², flying at
/// most `reach_mm`, `quiet` if silenced.
pub fn shot_bullet_c(speed: u16, drop: u16, reach_mm: u32, quiet: bool) -> u32 {
    let reach = (reach_mm / SHOT_REACH_UNIT_MM).min((1 << SHOT_REACH_BITS) - 1);
    u32::from(speed) << 16
        | SHOT_BULLET
        | if quiet { SHOT_QUIET } else { 0 }
        | reach << SHOT_DROP_BITS
        | u32::from(drop).min((1 << SHOT_DROP_BITS) - 1)
}

/// EV_KNOWN: a = the player who holds it, b = bits 0..32 of the blueprint
/// mask, c = bits 32..64. **Own-fact** — a blueprint is personal, so only
/// the hand that holds it hears this. [`EV_KNOWN_HI`] states bits 64..128
/// right behind it (`research::state_known` pushes the pair).
///
/// The whole mask, never a delta, and the reason is the one `SUB_KNOWN`
/// was already written for: a dropped increment would grey a recipe the
/// player has paid JUNK for, with no later event able to correct it. A
/// full statement of the fact is self-healing — the next one repairs
/// every loss before it.
///
/// **It fires at the doors, not only at the purchase, and that is the
/// whole point of the code existing.** `Player::known` is sim state that
/// survives a death and a restore, but nothing on the wire ever said so:
/// the server synthesised `SUB_KNOWN` from `EV_RESEARCH` alone, so a
/// player who researched on Monday, logged out and came back on Tuesday
/// was told nothing, and their craft panel greyed six recipes they owned
/// until they bought a seventh. Three doors emit it — `seat`, `take_over`
/// and `wake` — because those are the three places a body starts being
/// driven, and a fact stated at only two of them is a fact that depends
/// on how you arrived.
///
/// Two `u32`s for one 64-bit word because an event field is a `u32`. Low
/// first: `b` is `word as u32` and `c` is `(word >> 32) as u32`, which is
/// the order `encode_event_known` puts them back together in.
pub const EV_KNOWN: u8 = 36;

/// EV_GATHER_REFUSED: a = player id, b = held item index << 16 |
/// `gather::REFUSE_G_*` reason. Own-fact, `EV_CRAFT_REFUSED`'s posture: a
/// button that did nothing says so. The high half names the **held item**
/// (`NO_ITEM` = bare hands) rather than only a reason, because the
/// sentence the client owes is *a torch cannot fell a tree* — hotbar 2 is
/// one key from the rock, and a new player pressing `2` at a tree used to
/// get nothing at all (`NOW.md` §0kit item 2). Bounded by the swing
/// cadence: at most one per `SWING_INTERVAL_TICKS` per player.
pub const EV_GATHER_REFUSED: u8 = 37;

/// EV_IMPACT: a = [`impact_a`]`(ranged::SURF_*, ranged::IMPACT_*, x)` — the
/// surface, what struck it (arrow, bullet, melee, blast) and the point's x in
/// `POS_XZ_Q` quanta; b = its z in the same, c = its y in `POS_Y_Q` quanta
/// **as a signed `i32` reinterpreted** — an arrow can stop below sea level,
/// and this is the one field in the lane that can be negative.
///
/// Since wire v77 it also fires where a charge went off (`IMPACT_BLAST`), so
/// every client in range draws the blast. A blow on flesh is still `EV_HIT`
/// alone: a broadcast per hit is a fan-out no rank cap bounds, and the
/// population storm (`server/tests/snapshot_budget.rs`) overflows on it.
///
/// **Broadcast**, `EV_SHOT`'s posture and its reason: where an arrow
/// landed is a world fact, and the mark it leaves is visible to anyone who
/// walks past it later. A client that misses one loses a scuff.
///
/// **It fires only where something met the WORLD, never where it met
/// flesh.** `ranged::step` resolves a body first and leaves by another
/// door, so flesh is `EV_HIT` and this is everything else — the two are
/// exclusive and a reader never has to ask which kind of mark to make.
///
/// **Three producers since 2026-08-28, and it was never really an arrow's
/// fact.** `ranged::step` pushes it where an arrow stopped, `gather::land`
/// where a landed melee swing bit an occupant, and `World::tick`'s swing arm
/// where one stopped on a built piece or a solid deployable (it was
/// `combat::piece_mark` until melee aim v1 gave the swing a ray). The fact
/// is *a surface was struck at this point*, which belongs to none of the
/// three verbs, so a mark on a tree and a mark on a plank each cost no wire
/// byte, no `PROTO_VER` bump and no client line — `render/decal.rs` was
/// already the single reader and cannot tell them apart, which is the test
/// of whether reuse was honest rather than convenient. **The third one is
/// why the first two were worth reusing**: the shard had taken the right hp
/// off the right record for an arrow, a bullet, four wall orientations and
/// nine deployable archetypes while a raider could not see any of it
/// (`NOW.md` §0mk item 1; the merge-gate judge's second ranked gap,
/// 2026-08-28), and closing that was one emit site rather than an event.
///
/// A swing that lands on NOTHING pushes nothing, on all three paths: the
/// mark sits past the node's tool refusal, past `raid`'s target pick and
/// past its store lookup, so a torch waved at a tree leaves the bark clean
/// and a swing at empty air leaves the base unmarked.
///
/// The position is here rather than read back out of a store at encode
/// (`EV_BAG_DROPPED`'s trick) because on the arrow path there is nothing
/// left to read — the arrow's slot is freed on the same line that pushes
/// this — and on the swing path the point is not a thing at all, only the
/// place where two things touched. An impact is a fact about a moment, not
/// about a thing that persists, which is also why nothing about it is
/// saved — see `worldsave.rs` for what is.
pub const EV_IMPACT: u8 = 38;

/// EV_TRUST: a = the player who acted, b = the counterparty — the player
/// whose record the verb answered to, c = `TRUST_*` verb << 8 |
/// `PRESENCE_*`.
///
/// **The trust ledger's own row** (`PLAYERS.md` §the four walls, wall 3).
/// Every other event in this lane says what happened to a *thing*; this
/// one says what happened between two *people*, and it carries the one
/// field none of the others has room for: whether the counterparty was
/// online when it happened. That field is what the agent-player
/// measurement turns on, it is ordinary game state a human client already
/// sees standing there, and it cannot be added later — a shard-hour
/// logged without it is a shard-hour that cannot answer the question.
///
/// **Sim-side only, and deliberately.** Nothing encodes it, so no wire
/// byte moves (wall 6 is untouched) — and that is the design, not an
/// omission being deferred. Broadcasting "this base's owner is asleep"
/// would hand every client a fact it has to *walk to a base and watch*
/// to learn, which is `PLAYERS.md` wall 1's affordance rule failing on
/// the human side first. The record is the server's to keep, the way a
/// bag's position is the server's to read at encode.
///
/// **It fires when the verb answered to somebody else's record**, and the
/// filter is one rule in one place (`World::log_trust`): a verb on your
/// own door, your own hearth, your own box creates no trust relationship,
/// so `counterparty == actor` is silent. So is `counterparty == 0` (no
/// player placed it) and so is a `mob::mob_id` (a boar's corpse bag is
/// loot, not a counterparty).
///
/// **Two copies, and only one of them is the record.** This event still
/// rides the drop-newest event ring, where each trust verb costs two seats
/// (its own addressed event plus this one), and under a saturated tick it
/// drops like any other passenger. It is the one passenger a resync cannot
/// re-derive: every other event is a fact about *state*, and this is a fact
/// about a *moment*. So since trust ledger v1 the same row also lands in
/// `World::trust` (`trust.rs`), a ring sized to the most rows a tick can
/// make, and **that** copy is what the shard drains and logs. This one
/// stays for the role checks and the tick-mate join in
/// `tests/event_roles.rs`, and it is allowed to drop.
///
/// **No address.** Three fields are spent on who/whom/what, and the
/// address is not lost: every push here rides the same tick as the verb's
/// own addressed event — `EV_DOOR` for a leaf, `EV_AUTH` for a grant or a
/// crew seat, `EV_MOVED` for a container, the receiver's `EV_GATHER` for a
/// give — so a reader joins the two by tick and loses nothing. That is a
/// claim, so each of the causes in `tests/event_roles.rs` asserts its
/// verb's own event is on the tick beside the trust row.
pub const EV_TRUST: u8 = 39;

/// EV_SWING: a = the swinging player's id, or a biting animal's tagged id
/// (`mob::mob_id`), b = 0, c = 0.
///
/// **Broadcast**, `EV_SHOT`'s posture and its reason: a swing is a fact
/// about a body that other clients are drawing, and a client that misses
/// one loses an arc. It carries no position, because it does not need to —
/// every body's place is already in the snapshot, and the one thing a
/// remote client cannot derive is *that the arm moved*, since it never
/// receives another player's input frame.
///
/// **Outcome-free, and that is the whole point.** It fires once per swing
/// on a hit AND on a whiff, from the only line in the tree that runs
/// exactly once per swing regardless of what the swing found:
/// `gather::swing`'s cadence gate. Every later exit — a refusal, a free
/// arm handed on to flesh, a smashed barrel — is downstream of a decision
/// the swinger has already committed to with their arm. A fact that only
/// fires when something was hit is not a swing fact; it is a hit fact, and
/// this lane already has one (`EV_HIT`), which is unicast to the attacker
/// and drops field `a` at encode precisely because it is theirs alone.
///
/// **`b` and `c` are zero and stay zero until something reads them.** The
/// held item would be cheap in bits and would make an a/b transposition
/// detectable by `event_roles.rs`'s own discipline, but nothing draws a
/// different arc for a rock than for a hatchet yet, and a field nobody
/// reads is a field nobody maintains (`validate.rs` names that shape).
pub const EV_SWING: u8 = 40;

/// EV_HURT: a = victim player id, b = the world bearing sector from the
/// victim toward whatever hurt them, c = damage dealt, with [`HURT_HEAD`]
/// set over it when the blow crossed the head (v121; [`hurt_c`]).
///
/// **The victim's fact, and the mirror of `EV_HIT`.** A hit has two people
/// in it and the wire only ever told one of them: `EV_HIT` is unicast to
/// the attacker (its own doc says so, and it drops field `a` at encode for
/// that reason), so the whole of being shot was `EV_HEALTH` — an absolute
/// number, with no direction and no author. You could not tell a sniper
/// from a bear from starving. This is the other half, unicast to `a`.
///
/// **Five routes raise it, and the two that do not are named rather than
/// forgotten.** A swing (`combat::strike`), an arrow and a bullet
/// (`ranged`), a bite (the mob loop below) and a blast (`charge::detonate`)
/// all point somewhere; starvation (`survival`) and the keypad shock
/// (`deploy`) do not, because neither has a direction to point at. That
/// split is the load-bearing part and it is gated rather than written down
/// here alone: `tests/damage_routes.rs`'s `ROUTES` table carries an
/// announce column, so a **new** damage route is born announced or born
/// exempt with a reason, the same way it is already born reduced or
/// unreduced. The bite and the blast were silent until 2026-08-30, which
/// is what that column exists to stop happening again.
///
/// **`b` is a sector, not an angle, and that is a disclosure decision.**
/// `combat::HURT_SECTORS` of them, 22.5° each, clockwise from north on
/// `look::bearing_of`'s axes (+Z north, −X east). It is enough to turn
/// toward and not enough to aim with, which is the same reasoning
/// `reference/VOICE.md` §9.1 applies to a voice radius: a client handed a
/// precise position it did not earn is a wallhack whatever the UI does
/// with it. Absolute rather than relative to the victim's own facing, so
/// the client subtracts its own yaw at draw time and the mark stays
/// anchored in the world while the player turns to look.
///
/// **Not a broadcast.** `DECISIONS.md` §open ("attacker-side flinch v0")
/// refuses a bystander flinch on fan-out grounds — one message per landed
/// blow per player, unfiltered, on a fight's hottest path — and that
/// refusal stands. This is one message per landed blow to exactly one
/// recipient, the person it happened to.
pub const EV_HURT: u8 = 41;

/// Which trust-bearing verb `EV_TRUST.c` is about, in its high byte.
///
/// A leaf someone else placed, worked by this hand (`deploy::use_door`).
/// The counterparty is the **deployable's** owner and not the lock's: the
/// thing worked is the door, a lock may be bolted on by another hand
/// entirely, and "who placed this leaf" is the question a raid record
/// wants answered.
pub const TRUST_DOOR: u8 = 1;
/// An access list someone else owns, exercised by this hand — a correct
/// code on their lock (`lock::Outcome::Authorized`) or a crew op on their
/// hearth (`deploy::crew_op`). One value for both, because `EV_AUTH` is
/// already one event for both: "who may do this here" is one question
/// whichever `Roster` answers it (`reference/BUILDING.md` §1 fact 1).
pub const TRUST_AUTH: u8 = 2;
/// A container someone else owns, moved through by this hand — a box, an
/// oven or a bag (`World::move_item`), or a bag emptied by `Command::Loot`.
/// A world container has no owner and is therefore never this: nobody's
/// crate is nobody's trust.
pub const TRUST_CONT: u8 = 3;
/// A stack handed from this hand into another player's pack
/// (`Command::Give`). The counterparty is the **receiver**: the act is
/// the giver's, and the record it answers to is the pack it filled. The
/// receiver is always awake — a give needs a standing body to aim at — so
/// what this row measures is who gives to whom, not who was watching.
pub const TRUST_GIVE: u8 = 4;
/// The highest verb above, named rather than counted — `EV_MAX`'s
/// discipline applied to a value domain, exactly as `DEATH_BY_MAX` is.
///
/// The difference from `DEATH_BY_MAX` is worth stating, because it is the
/// reason this one is cheaper: a new `DEATH_BY_*` is refused by an
/// encoder at runtime and nothing sees it until a death screen fails to
/// open. Nothing encodes `EV_TRUST`, so a new verb here cannot be refused
/// by the wire — which means the only thing standing between a new value
/// and an unclassified log column is this constant and the ledger that
/// reads it (`event_roles.rs`).
///
/// `PLAYERS.md`'s verb list names a fourth — **give** — and it waited,
/// deliberately, for the verb: a `TRUST_GIVE` declared before
/// `Command::Give` existed would have been a value with no cause. It
/// landed in the same commit as the verb.
pub const TRUST_VERB_MAX: u8 = TRUST_GIVE;

/// Whether the counterparty was online, in `EV_TRUST.c`'s low byte.
///
/// A body with a client driving it. A player on the death screen is
/// **awake**: they are watching, and the whole question this field asks is
/// whether the act was witnessed.
pub const PRESENCE_AWAKE: u8 = 1;
/// A sleeper — the body is standing in the world and nobody is behind it
/// (`Player::sleeping`). This is the value the measurement is for, and the
/// same bit offline raiding already runs on.
pub const PRESENCE_ASLEEP: u8 = 2;
/// No body at all: the id names nobody in the world, because the slot was
/// freed. Its own value rather than folded into `ASLEEP`, because they are
/// different facts about the counterparty and folding them would let the
/// record say a player was reachable when their body was gone.
pub const PRESENCE_GONE: u8 = 3;
/// The highest presence above, `TRUST_VERB_MAX`'s discipline for the low
/// byte. Zero is deliberately not a value here: `EV_TRUST.c` is two
/// packed fields, and a zero in either half is a half that reads the same
/// as a field nobody wrote.
pub const PRESENCE_MAX: u8 = PRESENCE_GONE;

/// EV_RELOAD: a = player id, b = rounds now loaded << 16 | the magazine's
/// ceiling (`ranged::mag_pair`), c = rounds taken from the pack — **zero
/// on a shot**, which is how one code says both halves of the fact.
/// **Own-fact** — how full your cylinder is is yours, and a broadcast of it
/// would be a wallhack that told the shard when to push you.
///
/// The pair rather than the delta, and `EV_KNOWN`'s reason word for word: a
/// dropped increment would leave the HUD claiming rounds the sim does not
/// have, with no later event able to correct it, and the player would find
/// out by pulling the trigger in a fight. A full statement of the fact is
/// self-healing — the next one repairs every loss before it — which is also
/// why the *ceiling* travels on every event instead of once at a catalog
/// drip: `client-core` holds no content tables, so a client handed only the
/// loaded count cannot draw `4/6`.
///
/// `c` is what actually left the pack, which is not `magazine` and not the
/// difference the client could compute: a partial reload off a nearly-empty
/// pack takes fewer rounds than the cylinder wanted, and the toast the
/// player is owed says how many they got. **Zero partitions the event into
/// its two causes** — a fill (`c > 0`, worth a sound and a toast) and a
/// spend (`c == 0`, worth only the readout ticking down) — which is
/// `EV_SHOT`'s `speed == 0` trick one lane over, and spendable for the same
/// reason: a fill that moved no rounds is not a fill, so the pattern was
/// unreachable before it was given a meaning.
///
/// **It fires on the shot as well as on the reload, and that is what makes
/// the readout authoritative rather than predicted.** The alternative was
/// for the client to decrement its own count on `EV_SHOT` — but `EV_SHOT`
/// is a broadcast and `client-core` has no notion of which body is its own,
/// so "was that me" would have had to be invented, and a count the client
/// maintains is a count that drifts silently the first time a datagram is
/// lost. One own-fact event per shot to one recipient is cheaper than that
/// bug, and it costs less than the broadcast `EV_SHOT` beside it.
pub const EV_RELOAD: u8 = 42;

/// EV_RELOAD_REFUSED: a = player id, b = held item index << 16 |
/// `ranged::REFUSE_RL_*` reason, c = rounds now loaded << 16 | the
/// magazine's ceiling. Own-fact, `EV_GATHER_REFUSED`'s posture and its
/// packing: a button that did nothing says so, and the high half of `b`
/// names the **held item** rather than only a reason, because the sentence
/// the client owes is *a bow has no magazine* and not *refused*.
///
/// **It carries the count too, and that is the half that matters.** The
/// dry click — a trigger pulled on an empty cylinder — arrives here rather
/// than as a shot, so this event is the authoritative statement that the
/// magazine is at zero. Without `c` the HUD would have to infer emptiness
/// from a shot that never came, which is the same silence as a dropped
/// datagram.
///
/// Bounded by the weapon's cadence on that path (`ranged::hitscan` pays
/// `rate_ticks` before refusing) and by one action per client per tick on
/// the reload path, so a held trigger cannot flood the lane.
pub const EV_RELOAD_REFUSED: u8 = 43;

/// EV_WOUNDED: a = player id, b = ticks until the roll, c = chance of
/// getting up at that roll, per mille (`wound::recover_chance_pm`, read
/// off the meters as the body fell, or 1000 with a recovery item on the
/// belt). Own-fact, `EV_HEALTH`'s audience: the
/// one body that went down is the only one this concerns, and every other
/// client learns it from the `wounded` bit on the snapshot (wire v63).
///
/// **The two numbers are the screen** — the reference showed neither for
/// eight years and then made showing them a feature (`reference/WOUNDED.md`
/// §2.5): a timer you can see is a decision you can make. `b` is in ticks
/// and not seconds because the client counts down at the tick rate it
/// already runs; `c` is the chance *now*, and the sim re-reads the meters
/// at the roll, so the number can drift a point or two over the minute
/// (`WOUNDED.md` §9.4 says so rather than sending it again).
///
/// Bounded by the funnel: one per lethal blow per body, and a body that is
/// already down cannot go down again (`World::down_or_die`).
pub const EV_WOUNDED: u8 = 44;

/// EV_RECOVERED: a = player id, b = the chance the roll was made against,
/// per mille (1000 for a hand revive or belt-item rescue), c = the hp the
/// body stands up with. Own-fact, `EV_WOUNDED`'s
/// audience and its posture: the one message that says the crawl ended
/// upright rather than in `EV_DEATH`. `c` is what the vitals bar will read
/// next and rides here rather than only on a following `EV_HEALTH` because
/// the sentence the client owes is *you got up, with this much* and one
/// event should be able to say it.
///
/// One per recovery, at most once per `wound::WOUND_MIN_TICKS` per body.
pub const EV_RECOVERED: u8 = 45;

/// Hand-revive progress, addressed to helper and target: a = helper id,
/// b = wounded target id, c = elapsed ticks (0 cancels, ASSIST_TICKS completes).
pub const EV_ASSIST: u8 = 46;

/// EV_HOWL: a = the howling animal's tagged roster id (`mob::mob_id`), b
/// and c are zero. A pack animal found someone and called its pack
/// (`brain::sense`; the reference wolf's howl) — the pack answers off the
/// roster, and this is the sound of it. **Broadcast to the clients that
/// have that animal in interest**: it is a fact about a body they are
/// drawing, and the one moment a howl means *they are coming*.
pub const EV_HOWL: u8 = 47;

/// The highest code above, named rather than counted: the event codes are
/// `1..=EV_MAX` with no gaps, and `test_event_roles`'s coverage ledger
/// scans that range. It lived in that test as a literal `25`, which meant a
/// twenty-sixth code could land and read as classified while nothing had
/// classified it. Tying it to the last constant closes half of that; the
/// other half is the ledger's own `every_event_code_is_in_range`, which
/// parses this file and fails if a code is declared past this line.
/// EV_VEND: a = trader id, b = the offer index (`vend::VendContent`), c =
/// how many times. Own-fact: the trader's toast; the pack arrives on the
/// inventory lane like any other change.
pub const EV_VEND: u8 = 48;

/// EV_VEND_REFUSED: a = trader id, b = `vend::REFUSE_V_*`, c = the offer.
pub const EV_VEND_REFUSED: u8 = 49;

/// EV_SWIPE: a = player id, b = the card door (`monument::DOORS`), c = 1
/// from the inside lever, 0 with a card. Every client hears the door through
/// the open-door mirror, not this.
pub const EV_SWIPE: u8 = 50;

/// EV_SWIPE_REFUSED: a = player id, b = `monument::REFUSE_S_*`, c = door.
pub const EV_SWIPE_REFUSED: u8 = 51;

/// EV_SENTRY_LOCK: a = the sentry's roster id (`sentry.rs`), b = the player
/// it locked on, c = 0. Broadcast to the clients that have the gun in
/// interest — the beep before it fires — and the target's warning.
pub const EV_SENTRY_LOCK: u8 = 52;

/// EV_AMMO: a = player id, b = the held weapon's item << 16 | the round it
/// now looses (`NO_ITEM` when it carries none), c = 0. Own-fact: which
/// arrow a bow fires — the one the archer picked with `R`, or the next one
/// along once that runs out (Rust's ammo pick and its auto-switch).
pub const EV_AMMO: u8 = 53;

/// EV_FIRE: a = [`fire_a`]`(ticks it burns, x)`, b = z, c = y as a signed
/// `i32` — body quanta, `EV_IMPACT`'s. A fire arrow came down and a fire is
/// burning there (`fire.rs`). **Broadcast**: a fire hurts whoever walks
/// into it, so everyone in the world should see it.
pub const EV_FIRE: u8 = 54;

/// EV_WORK: a = the work (`works.rs`), b = `works::WORK_EV_*`, c = the
/// player who lit or rekindled it, a convoy's code and road
/// (`works::WORK_EV_CONVOY`), 0 otherwise. **Broadcast**: a work
/// opening, lighting or going to embers changes the shard for everybody.
pub const EV_WORK: u8 = 55;

/// EV_ARC_REFUSED: a = player id, b = `works::REFUSE_A_*`, c = op << 8 |
/// target. Own-fact.
pub const EV_ARC_REFUSED: u8 = 56;

/// EV_ARC_DID: a = player id, b = the op (`lore::OP_TALK`, `lore::OP_READ`,
/// `mech::OP_TURN`, `beacon::OP_CRACK`), c = target << 8 | arg. Own-fact: the server answers a
/// word or a read with its text (`lore.rs`); a turn moves the dials the
/// mechanism drip carries.
pub const EV_ARC_DID: u8 = 57;

/// EV_MECH_SOLVED: a = the mechanism (`mech.rs`), b = who solved it, c = 0.
/// **Broadcast**: a lock opening is heard across the island.
pub const EV_MECH_SOLVED: u8 = 58;

/// EV_PLANT: a = plant id, b = stage << 8 | flags, c = its store index at
/// push time (a hint the server verifies). A plant was planted, or changed
/// stage, dryness or health band (`farm.rs`). **Aimed** at the clients whose
/// interest holds it.
pub const EV_PLANT: u8 = 59;

/// EV_STUMP_GRUBBED: a = cell key, b = 0, c = 0. A felled tree's stump was
/// grubbed out (`gather::STUMP_GRUBBED`): the slot stays harvested until the
/// sapling, but nothing stands there now. **Broadcast**, `EV_SLOT_HARVESTED`'s
/// posture: every client stops drawing the stump and offering a swing at it.
pub const EV_STUMP_GRUBBED: u8 = 60;

/// EV_GAVE: a = player id, b = item << 16 | work, c = units. One per quota
/// line a deposit took from, one for fuel into a tank, and one per line for
/// an escort's part of a carrier's load (`works.rs`).
/// Server-only: it rides no wire, and the standings value it
/// (`server::standings`), which the works' bounded ledger cannot do for
/// every giver.
pub const EV_GAVE: u8 = 61;

/// EV_EXTRACTED: a = player id, b = the exchange (work index), c = units of
/// coin taken (`works::extract`). Server-only: the standings credit the
/// wallet, which the sim never sees.
pub const EV_EXTRACTED: u8 = 62;

/// EV_NODE_STAGE: a = cell key, b = the stage the ore node is drawn at now
/// (`1..gather::ORE_STAGES`), c = terrain occupant ordinal. An ore node
/// crumbled past a quarter of its budget (`gather::ore_stage`): the reference
/// swaps a node to a smaller, broken-down mesh at each stage and masks the
/// swap with a burst of rock. **Broadcast**, `EV_SLOT_HARVESTED`'s posture:
/// how far a node is mined is visible to anyone looking at it.
pub const EV_NODE_STAGE: u8 = 63;

/// EV_SHOP: a = player id, b = the vending machine's box key, c = op << 16
/// | row << 8 | times (`shop::ShopAct::packed`). A shop press went through:
/// an offer set or cleared, or a purchase. Own-fact: the presser's answer;
/// the pack and the machine's slots arrive on their own lanes.
pub const EV_SHOP: u8 = 64;

/// EV_SHOP_REFUSED: a = player id, b = the box key, c = `shop::REFUSE_SH_*`
/// << 24 | op << 16 | row << 8 | times. Own-fact.
pub const EV_SHOP_REFUSED: u8 = 65;

/// EV_KNOWN_HI: [`EV_KNOWN`] for the mask's second word, bits 64..128
/// (Rust's tree items widened it past 64 recipes): a = the holder, b =
/// bits 64..96, c = bits 96..128. Own-fact, and a whole word like its twin,
/// so a lost one is repaired by the next statement.
pub const EV_KNOWN_HI: u8 = 66;

/// EV_WHEEL_BET: a = player id, b = the colour (`casino::WHEEL_PAYS`), c =
/// the player's whole stake on it this round. Own-fact; the junk leaves on
/// the inventory lane.
pub const EV_WHEEL_BET: u8 = 67;

/// EV_WHEEL_REFUSED: a = player id, b = `casino::REFUSE_CA_*`, c = colour <<
/// 16 | the stake asked. Own-fact.
pub const EV_WHEEL_REFUSED: u8 = 68;

/// EV_WHEEL_SPIN: a = the round (`casino::wheel_phase`, low 32 bits), b =
/// the segment it will land on (`casino::WHEEL`), c = 0. The bets just shut
/// and the wheel starts to turn — only in a round someone staked on.
/// **Broadcast**: one wheel, everyone sees it.
pub const EV_WHEEL_SPIN: u8 = 69;

/// EV_WHEEL_PAID: a = player id, b = everything they staked this round, c =
/// what the wheel paid them (0 for a loss). Own-fact, one per bettor as the
/// wheel stops.
pub const EV_WHEEL_PAID: u8 = 70;

/// EV_SLOTS: a = player id, b = machine << 8 | multiplier, c = the reels
/// (`casino::pack_reels`) | the payout << 12. The lever was pulled; the
/// reels stop and pay `casino::SLOT_SPIN_TICKS` later. Own-fact.
pub const EV_SLOTS: u8 = 71;

/// EV_SLOTS_REFUSED: a = player id, b = `casino::REFUSE_CA_*`, c = machine
/// << 8 | multiplier. Own-fact.
pub const EV_SLOTS_REFUSED: u8 = 72;

/// EV_PAID: a = player id, b = `PAID_*` (the price left the pack, or it
/// was short, or no live body was there to pay, and nothing moved), c = the
/// server's tag (`Command::Pay`). Server-only: the shard answers it with
/// what was bought, or the seller's word for short.
pub const EV_PAID: u8 = 73;
/// `EV_PAID.b`.
pub const PAID_SHORT: u32 = 0;
pub const PAID_DONE: u32 = 1;
pub const PAID_NO_BODY: u32 = 2;

/// EV_PLANT_GONE: a = plant id, b = `farm::GONE_*`, c = the hand that
/// picked, cloned or cleared it, 0 otherwise. **Broadcast**, so a removal
/// never leaves a ghost on a far client.
pub const EV_PLANT_GONE: u8 = 74;

/// EV_WIRE (`power.rs`): a = the part a wire leaves, b = the part it
/// reaches, c = `1 << 16 | out << 8 | inp` for a wire laid; or a = a part
/// and b = c = 0 for every wire on it taken up. Aimed at the clients that
/// hold the part `a`, as a door's state is.
pub const EV_WIRE: u8 = 75;

/// EV_HEALED: a = the player healed, b = the player who healed them, c =
/// the item. A syringe or a bandage on a standing teammate landed
/// (`World::spend_treat`: the syringe at once, the bandage as its wrap
/// lands), so the one healed is told by whom — `EV_CONSUMED` tells only
/// the healer what they spent. Aimed at `a` and `b` alone: on the wire
/// the healer is told whom too. A downed body helped up hears
/// `EV_RECOVERED` instead, and a refused or put-away heal says nothing.
/// One per heal that spent an item.
pub const EV_HEALED: u8 = 76;

/// EV_BAG_GIVEN: a = the player who gave the bag, b = the player who has it
/// now, c = its address (`deploy::box_key`). A sleeping bag changed hands
/// (`Command::GiveBag`, Rust's assign bag): from this tick it is `b`'s to
/// wake on and `a`'s no longer. What it moves is both players' own-bag
/// lists (`SUB_BAGS`), and the receiver `b` is told who gave it
/// (`SUB_BAG_GIVEN`). One per give that landed; a refusal is
/// `EV_DEPLOY_REFUSED`.
pub const EV_BAG_GIVEN: u8 = 77;

pub const EV_MAX: u8 = EV_BAG_GIVEN;

/// Why a body fell (`Player::death_cause`). Sim state on the record rather
/// than fields on `EV_DEATH`, whose three are already spent — the server
/// reads the cause, the weapon and the range back out of the store when it
/// encodes the death, exactly the way a bag's position is read out of the
/// backpack store at encode (`EV_BAG_DROPPED`). The deferred respawn is
/// what makes that safe: the corpse is still in its slot until the player
/// answers the screen, so the facts are always there to read.
///
/// Another player's hand. `death_by` is the killer, `death_item` the
/// weapon they held, `death_range_cm` how far the blow landed from —
/// ALPHA.md §1's "who/what killed you — range and weapon, no map position".
pub const DEATH_BY_HAND: u8 = 0;
/// The survival clock finished the job: starving, dried out, or both
/// stacked (survival.rs). `death_by` is the player's own id.
pub const DEATH_BY_CLOCK: u8 = 1;
/// A mouthful of sea water on the last points of health (survival.rs).
/// Its own cause and not the clock's, for `EV_DRANK`'s reason: a death the
/// player *pressed a key for* is a different sentence from one that
/// happened to them.
pub const DEATH_BY_SALT: u8 = 2;
/// A shot (ranged.rs) — an arrow, and since hitscan v0 a bullet too. Its
/// own cause and not `DEATH_BY_HAND`'s for the same reason `DEATH_BY_SALT`
/// is not the clock's: the sentence the death screen builds is "who, with
/// what, from how far", and 34 m is a different fact about a fight from
/// 1.6 m. `death_item` is the bow or the gun, never the round — the weapon
/// is what the killer held, and it is what makes the shared sentence exact
/// ("shot you with the revolver" / "shot you with the bow").
///
/// **The name is the arrow's because the value is, and a firearm sharing
/// it is a deliberate refusal rather than an oversight.** A seventh cause
/// would fit `DEATH_CAUSE_BITS` (3 bits, six values spent) and move no
/// layout, and it is still a **wire change**: an eighth bit pattern both
/// ends currently refuse as forged would become a live fact, so an old
/// client and a new server would disagree about a packet whose bytes are
/// identical. `protocol`'s `every_domain_fits_its_wire_field` pins
/// `live_max` for exactly that and says so in its own failure — it was
/// what refused `DEATH_BY_BULLET` when hitscan v0 tried to add one. The
/// bump, the goldens and the pin land together or not at all (wall 6), and
/// this slice does not bump. Renaming this constant is refused for a
/// different reason: `event_roles.rs` and `protocol/src/event.rs` narrate
/// the 2026-08-05 failure by this name, and a rename would falsify three
/// histories to tidy one word.
///
/// **That refusal was conditional and the condition is now met.** It said
/// the bump, the goldens and the pin land together or not at all and that
/// *that* slice did not bump; arrow recovery v1 bumps, so
/// `DEATH_BY_BULLET` lands in this merge window on that bump, exactly the
/// way `DEATH_BY_MOB` and `DEATH_BY_CHARGE` did on v36's. This constant is
/// the arrow's again, and now only the arrow's.
pub const DEATH_BY_ARROW: u8 = 3;
/// An animal's bite (mob.rs — the pig that fights back). `death_by` is
/// the roster slot's **tagged** id (`mob::mob_id`), which is how the
/// death screen knows to name a species instead of printing a player
/// number; `death_item` is `NO_ITEM`, because a boar holds nothing. The
/// fifth cause, and the one the 2 → 3 bit widening at wire v36 was for.
pub const DEATH_BY_MOB: u8 = 4;
/// A satchel blast (charge.rs — satchel blast v0). `death_by` is the
/// planter, who may be the victim: standing at your own bomb is a
/// sentence of its own on the death screen. `death_item` is `NO_ITEM` —
/// the bomb already went with the plant — and `death_range_cm` is the
/// distance from the epicentre, which is the whole story of a blast
/// death the way range is of an arrow's.
pub const DEATH_BY_CHARGE: u8 = 5;

/// The highest cause above, named rather than counted — `EV_MAX`'s
/// discipline applied to a *value domain* instead of a code ledger.
///
/// The difference matters, because this is the half wall 6 does not cover.
/// `test_protocol_golden` pins the **layout** of `EV_DEATH`, and a fourth
/// cause moves no layout: `DEATH_CAUSE_BITS` is 2, three values are spent,
/// and the fourth bit pattern is already on the wire being *refused* by
/// both ends. So a new `DEATH_BY_*` lands with the golden green, the
/// replay green (the event ring is not in `state_hash`) and clippy green
/// (every cause is a `u8`) — and the encoder returns `Err(Range)` for
/// every death by that cause, forever. The server counts the error and
/// drops the packet, so the victim is a corpse whose death screen never
/// opens.
///
/// That is not hypothetical: it is the shape of a judged **FAIL** on
/// 2026-08-05, reproduced executably by the judge before it was believed.
/// Protocol derives `DEATH_CAUSE_MAX` from this constant rather than
/// restating it, and `death_causes_are_a_closed_ledger` parses this file
/// so a cause declared past this line fails loudly instead of silently.
/// A widened *meaning* is still a wire change (`protocol/src/lib.rs`) —
/// this makes the widening impossible to do by accident, not permitted.
/// (And it was not an accident when it happened: `DEATH_BY_MOB` is the
/// cause that saturated the two-bit field, and wire v36 widened it;
/// `DEATH_BY_CHARGE` landed in the same merge window on the same bump.)
/// A firearm's hitscan round (`ranged::hitscan`). `death_by` is the
/// shooter, `death_item` the weapon, `death_range_cm` the distance the
/// shot crossed — the same three facts an arrow death carries, which is
/// why this is a seventh *cause* and not a seventh event.
///
/// **The seventh, and it was refused once.** `DEATH_BY_ARROW`'s doc holds
/// the refusal in full: a cause fits `DEATH_CAUSE_BITS` with room to
/// spare, but minting one turns a bit pattern both ends currently refuse
/// as forged into a live fact, so an old client and a new server would
/// disagree about a packet whose bytes are identical. That is a wire
/// change with no layout move — the hardest kind to notice — and the
/// answer is the `PROTO_VER` bump, the regenerated goldens and the
/// `live_max` pin in one commit. Until arrow recovery v1 there was no
/// bump to ride, and a firearm kill told the victim they were shot with
/// an arrow for twenty-three days.
pub const DEATH_BY_BULLET: u8 = 6;
/// The cold took them (weather v0, `exposure.rs`): chilled past what the
/// body can hold, wet or in the night or both. The eighth cause and the
/// last one the three-bit field holds — the next is a widening.
pub const DEATH_BY_COLD: u8 = 7;
/// The fall (wire v97, `World::fall`): landed harder than a body takes.
/// The first cause past three bits; the field is four now.
pub const DEATH_BY_FALL: u8 = 8;
/// The heat took them (climate v0, `exposure.rs`): the desert's noon in
/// warm clothes, dry, with no shade.
pub const DEATH_BY_HEAT: u8 = 9;
/// The Verdigris took them (`exposure::corrode`): they stood in the
/// corruption until it ate through them.
pub const DEATH_BY_FEL: u8 = 10;
/// A cactus pricked them to death (wire v122, [`World::prick_cacti`]):
/// they kept walking into one.
pub const DEATH_BY_CACTUS: u8 = 11;
/// A barbed barricade or floor spikes cut them to death (wire v123,
/// [`World::prick_deploys`]).
pub const DEATH_BY_SPIKES: u8 = 12;
/// An open wound took the last hp (`Player::bleed`, survival.rs).
pub const DEATH_BY_BLEED: u8 = 13;
/// The water took them (water pass, [`World::breathe`]): they stayed under
/// past their breath.
pub const DEATH_BY_DROWN: u8 = 14;
pub const DEATH_BY_MAX: u8 = DEATH_BY_DROWN;

/// A cactus pricks a body pressed against it (`terrain::Occupant::Cactus`):
/// this much health once a [`CACTUS_PERIOD_TICKS`], before armour. Ours —
/// the reference publishes no figure — a little over a fire's two, since
/// you walked into it.
pub const CACTUS_HP: u16 = 3;
/// A cactus pricks once a second, on the world's own stride, as a fire
/// burns.
pub const CACTUS_PERIOD_TICKS: u64 = crate::limits::TICK_HZ as u64;
/// How near counts as pressed against one, metres past touching: the trunk
/// holds a capsule off at touching, so contact is within a hand of it.
pub const CACTUS_TOUCH_M: f32 = 0.1;
/// What a barbed barricade cuts off a body pressed against it, and floor
/// spikes off one standing on them, once a [`CACTUS_PERIOD_TICKS`] before
/// armour. Ours: Rust's pages say both hurt and print no number. Above the
/// cactus's 3 because a barricade is built to hurt; the spikes more, because
/// a trap you stand in is the point of them.
pub const BARBED_HP: u16 = 5;
pub const SPIKES_HP: u16 = 8;
/// How high above the board a body still stands on spikes, metres: a hop
/// clears them, a stride does not.
pub const SPIKES_TOP_M: f32 = 0.3;

/// Fall damage (Rust's): landing faster than `FALL_SAFE_MPS` costs
/// `FALL_HP_PER_MPS` hp for every m/s over it. At this sim's gravity
/// (20 m/s²) a 4 m drop is free, about 8 m costs half a naked body, and
/// about 14 m kills. Landing in the sea deeper than `FALL_SEA_CM` costs nothing.
pub const FALL_SAFE_MPS: f32 = 12.6;
pub const FALL_HP_PER_MPS: f32 = 9.0;
pub const FALL_SEA_CM: f32 = 80.0;

/// Water poured from a vessel lands this far ahead of the feet and splashes
/// this far round, metres (the reference's water ball: 2.5 m).
pub const POUR_AHEAD_M: f32 = 1.5;
pub const POUR_RADIUS_M: f32 = 2.5;

/// Drowning bites this often, ticks: five times a second, so the ramp reads
/// as a ramp on the health bar ([`World::breathe`]).
pub const DROWN_PERIOD_TICKS: u64 = 6;
/// Surfacing gives the whole breath back over this many ticks: the
/// reference's oxygen refills in a second.
pub const AIR_BACK_TICKS: u16 = 30;

/// Where in the day/night cycle a tick falls, `0.0..1.0` — 0 is dawn,
/// `limits::DAY_PORTION` is dusk (day/night v0, `DECISIONS.md` §open).
///
/// A pure function of the tick, deliberately (`limits::DAY_TICKS`' doc has
/// the argument): the client derives it from the smoothed tick estimate it
/// already keeps, so no wire byte carries it, and gameplay that reads the
/// clock calls this same function on the sim's own tick and stays
/// deterministic for free.
///
/// **The sim reads it now** — [`is_night`] is the door, and `brain::sense`
/// walked through it (nocturnal senses, 2026-08-14). The bet this doc used
/// to hedge on has been called: the curve is a divergence surface today,
/// not just a look, which is why `is_night` exists as one comparison rather
/// than as a threshold each caller writes for itself.
///
/// Wall 1: one modulo and one division, no trig — the sun curve the
/// renderer builds from this is the renderer's own.
pub fn day_frac(tick: u64) -> f32 {
    use crate::limits::{DAY_PHASE_TICKS, DAY_TICKS};
    ((tick.wrapping_add(DAY_PHASE_TICKS)) % DAY_TICKS) as f32 / DAY_TICKS as f32
}

/// Is this tick after dusk? The one place the day/night boundary is a
/// comparison, for both the sim and the renderer.
///
/// It exists because the renderer's bird layer had already open-coded the
/// threshold (`render/audio.rs` compared `day_frac` against `DAY_PORTION`
/// itself), and the moment the sim wanted the same answer a second hand-
/// written `<` would be a determinism surface keyed off a boundary two
/// files could disagree about. Both call this now, so a species is
/// nocturnal on exactly the ticks the birds stop, by construction rather
/// than by two matching literals.
///
/// `render/rig.rs::sun_elevation` still names `DAY_PORTION` and is
/// deliberately not a caller: it takes a *fraction*, not a tick, and uses
/// the constant as the breakpoint between two half-sine arcs rather than
/// as a question about an hour. Same number, different job.
///
/// Dusk itself (`frac == DAY_PORTION`) is night — the half-open convention
/// the renderer's own curve already used, so the sun is at the horizon on
/// the first night tick and not on the last day one.
pub fn is_night(tick: u64) -> bool {
    day_frac(tick) >= crate::limits::DAY_PORTION
}

/// How far through its month (`limits::MOON_DAYS`) the moon is at
/// `day_tick` (the day clock, `weather::day_tick`), `0.0..1.0`: 0 is new,
/// ½ full. One modulo and one division, like [`day_frac`], so a campfire
/// sees one moon without a byte on the wire.
///
/// It runs on with the clock rather than stepping once a day: a step at
/// dawn would jump the night's light while the sun is still under the
/// horizon, and a night only moves it a sixty-fourth of the month.
///
/// Day 0's midnight is the full moon. Every night was drawn under a full
/// disk before the moon had phases, so a fresh world's first night, and
/// every capture pinned to day 0, keep the moon the night was tuned under.
pub fn moon_phase(day_tick: u64) -> f32 {
    use crate::limits::{DAY_PHASE_TICKS, DAY_PORTION, DAY_TICKS, MOON_DAYS};
    const MONTH: u64 = DAY_TICKS * MOON_DAYS;
    // Dawn to midnight, halfway through the night.
    const MIDNIGHT: u64 = (DAY_TICKS as f32 * (1.0 + DAY_PORTION) * 0.5) as u64;
    let t = day_tick
        .wrapping_add(DAY_PHASE_TICKS)
        .wrapping_add(MONTH + MONTH / 2 - MIDNIGHT)
        % MONTH;
    t as f32 / MONTH as f32
}

/// Bit 24 of `EV_STRUCT_HIT`'s `b`: the address names the deployable store
/// (a door, a box) rather than the piece store. Level, loc and row are all
/// 8-bit fields below it, so bit 24 is the first free one.
pub const STRUCT_DEPLOY_BIT: u32 = 1 << 24;

#[derive(Clone, Copy, Debug, Default)]
pub struct SimEvent {
    pub code: u8,
    pub a: u32,
    pub b: u32,
    pub c: u32,
}

/// Per-tick event ring (limits.rs: MAX_EVENTS_PER_TICK, drop newest,
/// counted). Derived output, not sim state — it stays out of state_hash
/// the way `last_hash` does.
pub struct EventQueue {
    entries: [SimEvent; MAX_EVENTS_PER_TICK],
    len: usize,
    /// Events refused by a full ring since the last clear (diagnostic).
    pub dropped: u32,
}

impl EventQueue {
    pub fn push(&mut self, code: u8, a: u32, b: u32, c: u32) {
        if self.len == MAX_EVENTS_PER_TICK {
            self.dropped += 1;
            return;
        }
        self.entries[self.len] = SimEvent { code, a, b, c };
        self.len += 1;
    }

    pub fn entries(&self) -> &[SimEvent] {
        &self.entries[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
        self.dropped = 0;
    }
}

impl Default for EventQueue {
    fn default() -> Self {
        Self {
            entries: [SimEvent::default(); MAX_EVENTS_PER_TICK],
            len: 0,
            dropped: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Player {
    pub id: u32,
    pub active: bool,
    pub body: Body,
    /// Last applied input — sim state, so input-reuse replays for free.
    pub frame: InputFrame,
    /// 6 hotbar + 24 backpack (ALPHA.md §1). A join starts empty — the
    /// naked spawn punches its first resources (gatherables' hand rows).
    pub inv: [ItemStack; INV_SLOTS],
    /// Worn equipment, **indexed by slot**: `[0]` is the head and `[1]` the
    /// body (`combat::WEAR_HEAD`/`WEAR_BODY`, one-based in the baked row).
    /// A piece in the wrong index protects nobody — `combat::worn_pct`
    /// checks the baked slot against the array index rather than trusting
    /// the placement — which is what holds "one piece per slot" up before
    /// any verb exists to enforce it.
    ///
    /// **Written by the move verb since armor v1** (wire v51). This said
    /// "nothing in the sim writes this yet, and that is the honest state
    /// of it" from 2026-08-19, and priced the fix: a `CONT_WEAR` kind, a
    /// `CONT_KIND_BITS` widening, a `PROTO_VER` bump. That is what landed,
    /// so the writers are now `move_item` (through `set_cont_slot`), a
    /// save, and tests — in that order of importance.
    ///
    /// The invariant above still does the work it always did, and now it
    /// has a second enforcer rather than none: `worn_pct` ignores a piece
    /// in the wrong index, and `combat::wearable_in` refuses to put one
    /// there. Both are spelled `slot == index + 1`, deliberately.
    pub worn: [ItemStack; WEAR_SLOTS],
    /// Tick the next swing is allowed at (gather.rs cadence).
    ///
    /// **Reload v1 pays here too, deliberately.** A reload sets this
    /// forward by `RangedDef::reload_ticks`, so the one field already
    /// shared by gather, melee and both ranged paths is also the beat you
    /// are helpless for: a reload stops a swing and a swing stops a
    /// reload, with no second clock to keep in step and nothing new in
    /// the hash.
    pub next_swing: u64,
    /// The tick a taken swing lands on, or 0 for none: the strike the swing
    /// animation draws, `gather::STRIKE_DELAY_TICKS` after the arm moved.
    /// Sub-second, so hashed and not saved (arrows in flight are the
    /// precedent): a world loaded mid-swing comes back with the arm at rest.
    pub strike_at: u64,
    /// The hotbar slot the swing was taken with: a swap during the wind-up
    /// drops the blow.
    pub strike_sel: u8,
    /// The lag-comp favour the swing was taken under, spent when the strike
    /// tick itself brings none (a starved tick).
    pub strike_favour: u8,
    /// The gun's aim-cone penalty, hundredths of a degree (`combat::Gun`):
    /// what sustained fire has added, as of [`Player::shot_at`]. Neither
    /// hashed nor saved — a restart lets the barrel settle.
    pub bloom: u16,
    /// The tick of this body's last gunshot, which `bloom` bleeds from.
    pub shot_at: u64,
    /// When the gun may fire next, in 256ths of a tick
    /// (`RangedDef::rate_sub`): the exact moment `next_swing` rounds up.
    /// Neither hashed nor saved, `bloom`'s rule.
    pub shot_due: u64,
    /// A semi-automatic fired on this pull, so the trigger has to come up
    /// before it fires again (`combat::Gun::semi`). Neither hashed nor saved.
    pub trigger_spent: bool,
    /// The tick a bow's draw carries on to: `ranged::draw` writes `tick + 1`
    /// on every tick it finds a drawn weapon in hand, and a bow it finds on
    /// any other tick — moved into the selected slot, back out of the safe
    /// zone, up off the ground — starts its draw then, aim held or not.
    /// Neither hashed nor saved, `trigger_spent`'s rule: what it changes is
    /// `next_swing`, which is both.
    pub draw_on: u64,
    /// What that draw or windup was with: another weapon's is not carried
    /// on (`ranged::carries_on`).
    pub draw_with: u16,
    /// Weak-spot chase: the cell this player last landed a hit on
    /// (`NO_CELL` = none) and the mark there — its heading in the low byte,
    /// which way round it travels in `gather::WS_MARK_CCW`. Sim state.
    pub ws_cell: u32,
    pub ws_mark: u16,
    /// Craft queue, dense with the head at 0 (craft.rs). Sim state.
    pub jobs: [CraftJob; CRAFT_QUEUE],
    /// Tick the head job's current unit completes at; 0 = idle.
    pub craft_done_at: u64,
    /// Blueprints this player has researched: bit `i` = recipe `i`
    /// (research.rs). Sim state, saved with the player, and the reason
    /// `Player` carries a mask rather than a set — one shift on the craft
    /// path, nothing to iterate, nothing to allocate.
    /// The ancients' glyphs this player can read (`lore.rs`): bit `g` is
    /// glyph `g` of `content/arc.toml`'s alphabet. Known, like `known`: a
    /// death does not take it, and the player file keeps it.
    pub glyphs: u64,
    pub known: u128,
    /// Hit points. A join grants `CombatContent::player_hp`, so inert
    /// content leaves this 0 and nothing can be killed (combat.rs).
    pub hp: u16,
    /// The hp this body was granted at join — the ceiling a heal clamps to
    /// (survival.rs). Carried on the player rather than read back out of
    /// `CombatContent` so a heal is correct without the survival module
    /// having to learn the combat table.
    pub hp_max: u16,
    /// How many times this player has died. Sim state, and not only a
    /// counter: it walks the spawn ring's candidate sequence forward, so
    /// two deaths are two different beaches (`spawn_pos_n`).
    pub deaths: u16,
    /// The survival clock (survival.rs). Food and water only ever fall;
    /// eating puts them back. `*_acc` are the rational accumulators that
    /// make each rate exact — sim state, because a replay that resumed
    /// mid-span with a zeroed remainder would drift.
    pub food: u16,
    pub water: u16,
    pub food_acc: u32,
    pub water_acc: u32,
    /// Starvation damage accumulator, cleared the moment either meter is
    /// refilled — a partial minute is forgiven, never banked.
    pub hurt_acc: u32,
    /// The in-flight heal from a consumed row: hp still owed, the total the
    /// rate is computed from, the span in ticks, and the accumulator.
    pub heal_rem: u16,
    pub heal_total: u16,
    pub heal_span: u32,
    pub heal_acc: u32,
    /// The death screen. `true` between the tick this body fell and the
    /// `Command::Respawn` that answers — ALPHA.md §1's respawn flow is a
    /// *choice* ("choose beach or a bag"), and a choice needs somewhere to
    /// wait. A dead body keeps its slot, its position and its death, and
    /// nothing else: it takes no input, runs no clock, swings at nothing,
    /// crafts nothing and cannot be hit again (`combat::strike` already
    /// skips `hp == 0`). It is not a timer — no clock releases it, because
    /// the one thing this state is for is that the player decides.
    ///
    /// `hp == 0` would nearly serve as the predicate and deliberately does
    /// not: inert content grants `player_hp == 0` at the door, so every
    /// body in an unarmed world would read as a corpse.
    pub dead: bool,
    /// What the death screen says. Written once at the death site, read by
    /// the server at encode and cleared by the wake — see `DEATH_BY_HAND`.
    pub death_by: u32,
    pub death_cause: u8,
    pub death_item: u16,
    pub death_range_cm: u16,
    /// **Nobody is driving this body, and it is still here.** A `Leave`
    /// used to clear `active`, which deleted the body outright and made a
    /// disconnect the safest thing a player could do — the design the
    /// reference game's own Devblog 7 says it *replaced*
    /// (`reference/SAVES.md` §1, §9.1). A sleeper stays in the world: it
    /// stands, it takes no input, its metabolism runs, and it can be
    /// killed. Offline raiding is not a feature built on top of this; it
    /// is what this bit *is*.
    ///
    /// Still `active` on purpose. Every predicate that asks "is there a
    /// body here" — `combat::strike`'s target scan, `ranged`'s, the
    /// snapshot's interest filter, `state_hash` — must answer yes, and the
    /// one thing that must NOT is the input path. So the bit is read where
    /// agency is decided (`tick`) and nowhere else, which is why adding it
    /// changed no target scan.
    pub sleeping: bool,
    /// The tick this body fell asleep, and the only reason it is stored:
    /// slots are `MAX_PLAYERS` and sleepers hold them, so a shard with
    /// every slot asleep must still admit a player (wall 4 — every store
    /// has a cap and a stated overflow policy). The policy is **evict the
    /// longest-asleep**, and this is the key it is ordered by. The scan
    /// lives on the server (`ShardCore::evict_victim` — two-phase eviction,
    /// so the victim's save is taken before the body is removed), which
    /// reads this field through the world it owns.
    ///
    /// Sim state, so it is hashed: it is what the server's pick is ordered
    /// by, and a shard that drifted on it would nominate a different
    /// victim on its next replayed session.
    pub slept_at: u64,
    /// **Down, not dead** (wounded v0, `wound.rs`; `reference/WOUNDED.md`
    /// §9). A lethal blow from an eligible source lays the body here
    /// instead of in `dead`: it keeps its slot, its inventory and its
    /// position, moves on `wound::crawl_frame` and nothing else, refuses
    /// every verb `live_slot_of` guards, and waits on `wound_until`.
    ///
    /// Read where agency is decided (`tick`, `live_slot_of`) and by the
    /// wire (`EntityState::wounded`), exactly as `sleeping` is. Hashed:
    /// two shards that disagree about whether a body is standing disagree
    /// about every tick after.
    ///
    /// While this is set, `death_by` / `death_cause` / `death_item` /
    /// `death_range_cm` hold the blow that put the body down — the same
    /// four facts the death screen is made of, written early, because a
    /// failed roll is that death and `die` needs them then. `wound_tick`
    /// clears them on a recovery.
    pub wounded: bool,
    /// The tick the roll happens (`wound::recovers`): `wounded`'s clock.
    /// Zero when standing. Hashed with it.
    pub wound_until: u64,
    /// The tick until which a second lethal blow kills outright rather
    /// than laying the body down again — `wound::REWOUND_TICKS` after a
    /// recovery (Devblog 71's minute; `WOUNDED.md` §2.7). Zero means no
    /// window, which is why it is an *until* and not a *since*: a *since*
    /// of zero would read as "recovered at tick 0" and refuse every fresh
    /// body its first wound for the shard's first minute. Hashed.
    pub rewound_until: u64,
    /// Connection-local hand intent and target-owned progress. Hashed, but
    /// discarded on leave/death/restore: a save cannot keep a key held.
    pub assist_target: u32,
    pub assist_by: u32,
    pub assist_ticks: u16,
    /// The sub-point remainder of a burning torch (torch fuel v0,
    /// `light.rs`). Hundredths×ticks, drained against `light::BURN_DEN`.
    ///
    /// The **only** state a flame has, because a flame is derived rather
    /// than stored — `light::is_lit` reads the latch, the content row and
    /// the fuel, and there is no `lit` bit for the two ends of the wire to
    /// disagree about. This is here for the reason `food_acc` is: a
    /// remainder that reset on a restore would hand back a fraction of a
    /// torch on every reconnect, which is a small exploit and an exact-
    /// arithmetic bug (`persist.rs`).
    pub light_acc: u32,
    /// Wet and cold (weather v0, `exposure.rs`), per mille: how soaked the
    /// body is, how chilled, and the partial hp the cold is owed. Hashed and
    /// kept by the world save; a body restored from the player store comes
    /// back dry, like a body that woke.
    pub wet: u16,
    pub chill: u16,
    pub cold_acc: u32,
    /// The heat the body is in, per mille, and the air it stands in,
    /// deci-degrees (climate v0). **Derived, not state**: the exposure step
    /// writes both each second from the air before it reads them, so like
    /// `hostile` they are neither hashed nor saved; a restart only blanks
    /// the HUD's reading for that second. A body's doors read the air
    /// up front (`seed_air`), since the client draws snow off it.
    pub heat: u16,
    pub air_dc: i16,
    /// The Verdigris' meter, per mille, and the partial hp it is owed
    /// (`exposure::corrode`). Hashed and kept by the world save like the
    /// cold's; a body restored from the player store comes back clean.
    pub fel: u16,
    pub fel_acc: u32,
    /// The teas in the body (Rust's, `exposure::Brew`), one per kind:
    /// warming, cooling, warding. Counted down a second at a time by the
    /// exposure step. Hashed and world-saved; not kept by the player store.
    pub brew: [crate::exposure::Brew; crate::exposure::BREW_KINDS],
    /// Ticks the mouth has been under water, less what surfacing gave back:
    /// 0 is a full breath (`World::breathe`). Hashed, not saved — a load is
    /// a breath, as `bloom` settles over one.
    pub under: u16,
    /// The skins this player owns (`skin.rs`), as the server last heard it
    /// from the platform: Rust's Steam inventory, held by the game only so
    /// the two verbs that put a skin on can ask it. Set by
    /// `Command::SkinsOwned` and nothing else. **Session state**: a new
    /// connection (`seat`, `take_over`) starts with none until the server
    /// says otherwise, and a death or a respawn carries it, because it
    /// belongs to the person and not the body. Hashed and world-saved like
    /// every other field a command writes.
    pub skins: crate::skin::SkinSet,
    /// Standing in the town's safe zone this tick (`town::safe`), refreshed
    /// at the top of every tick from the body. Derived, so neither hashed
    /// nor saved.
    pub safe: bool,
    /// The crown went with this body on it, and the island is in its last
    /// minute (`works::TAKEN_TICKS`): nothing hurts it and it hurts nobody,
    /// or IT TOOK YOU would end on a death screen. Derived with `safe`.
    pub taken: bool,
    /// Ticks left hostile (`combat::HOSTILE_TICKS`): set by any attack on a
    /// player, and while it runs the safe zone does not protect this body.
    /// Carried through a death (Rust's rule); neither hashed nor saved — a
    /// restart forgives.
    pub hostile: u16,
    /// Comfort, per mille (`exposure.rs`, Rust's): what a lit fire and
    /// company at it give, followed at `comfort_per_s`. Raises how far and
    /// how fast the body mends on its own.
    pub comfort: u16,
    /// Seconds since this body last lost hp (`combat::debit` zeroes it);
    /// regen waits on `regen_calm_s` of it, Rust's `SecondsSinceAttacked`.
    ///
    /// Neither is hashed nor saved, for `hostile`'s reason: both are clocks
    /// over the body that rebuild in seconds, and the hp they move is
    /// hashed already.
    pub calm: u16,
    /// The open wound, in hp it still owes (Rust's `bleeding`, up to
    /// `survival::BLEED_MAX`): a hit opens it (`combat::hurt`), the survival
    /// clock bleeds it out, a bandage closes it. Going down closes it too
    /// (Rust: you do not bleed out while wounded). `bleed_acc` is the
    /// clock's remainder.
    ///
    /// A use in the hands (Rust's `MedicalTool`, `survival::begin_use`): the
    /// tick it lands (0 for none), the slot and item it will spend, and the
    /// hand that was up when it began. Switching hands cancels it.
    /// `use_target` is the player it is being wrapped on, by id (0 for this
    /// body itself): a bandage on a teammate (`World::treat`), landed by
    /// `World::land_treat` rather than `survival::tick_use`.
    ///
    /// None of these is hashed or saved, for `hostile`'s reason: the hp a
    /// wound takes and the item a use spends are hashed when they move, and
    /// a restart forgives a wound and ends every session's use.
    pub bleed: u16,
    pub bleed_acc: u32,
    pub use_at: u64,
    pub use_slot: u8,
    pub use_sel: u8,
    pub use_item: u16,
    pub use_target: u32,
    /// THE GATE's respawn point is unlocked: set the first time this player
    /// stands in the town (Rust's Outpost spawn point). Carried through a
    /// death; not saved.
    pub gate_spawn: bool,
    /// The tick THE GATE's respawn point is next free for this player
    /// (`GATE_SPAWN_COOLDOWN_TICKS` after the last use). Carried through a
    /// death; not saved.
    pub gate_spawn_at: u64,
    /// The tick this body stood up: a fresh join, a wake, or a restore. The
    /// corpse keeps it so the server can say on the death screen how long
    /// the life lasted (Rust's "alive for"). Not saved: a restored body
    /// starts its clock at the restore.
    pub born: u64,
    /// The tick this body fell, 0 while it stands. With `born` it is the
    /// "alive for" the server says again to an owner who comes back to the
    /// corpse later (logged off on the death screen, or killed asleep).
    /// Also 0 on a corpse restored from disk: neither clock is saved, so
    /// that life's length is not this world's to say. Not saved and not
    /// hashed, for `born`'s reasons.
    pub died: u64,
    /// Where this player last fell, in body quanta: Rust's death marker. The
    /// death screen's skull, then the compass's and the map's after the
    /// respawn, until the next death moves it. The server tells the owner at
    /// every join (`SUB_DEATH_MARK`), so it lives here and not in a client's
    /// memory. Not saved and not hashed: a restart forgets it, except on a
    /// body restored dead, whose corpse marks itself.
    pub death_at: Option<(i32, i32)>,
    /// The casino seat this body sits in (`seat.rs`), one past its index in
    /// `town::SEATS`; 0 standing. Hashed; not saved: a restart, a death, a
    /// sleep or a wound stands everybody up.
    pub seat: u8,
}

impl Player {
    /// The state of the gun in hand (`combat::held_gun`).
    pub fn gun(&self) -> crate::combat::GunState {
        crate::combat::held_gun(self)
    }

    /// Change the state of the gun in hand; nothing for an empty hand.
    pub fn set_gun(&mut self, f: impl FnOnce(&mut crate::combat::GunState)) {
        let mut g = self.gun();
        f(&mut g);
        crate::combat::set_held_gun(self, g);
    }

    /// Crouched, as every rule that cares reads it (v83): the frame holds
    /// `BTN_CROUCH`, the body stands on something, and it is alive, awake
    /// and not downed. Derived, never stored — `frame` and `body` are
    /// already hashed and saved, so the stance costs no format. A corpse
    /// or a sleeper keeps a stale frame, which is why the flags are here.
    #[inline]
    pub fn crouched(&self) -> bool {
        self.frame.buttons & crate::input::BTN_CROUCH != 0
            && self.body.grounded
            && !self.dead
            && !self.sleeping
            && !self.wounded
    }

    /// How long the life that ended at `died` lasted, in whole seconds: the
    /// death screen's "alive for". `None` when this world did not time it.
    pub fn alive_s(&self) -> Option<u32> {
        (self.died != 0).then(|| {
            let secs = self.died.saturating_sub(self.born) / crate::limits::TICK_HZ as u64;
            secs.min(u32::MAX as u64) as u32
        })
    }
}

/// How long a sleeper may lie in the town's safe zone before it is killed:
/// 20 minutes, Rust's rule ("sleepers are automatically killed after 20
/// minutes inside a safe zone").
pub const SAFE_SLEEP_TICKS: u64 = 20 * 60 * crate::limits::TICK_HZ as u64;

/// How long THE GATE's respawn point rests after a player wakes there:
/// 30 minutes, Rust's Outpost spawn point.
pub const GATE_SPAWN_COOLDOWN_TICKS: u64 = 30 * 60 * crate::limits::TICK_HZ as u64;

impl Default for Player {
    fn default() -> Self {
        Self {
            id: 0,
            active: false,
            body: Body::default(),
            frame: InputFrame::default(),
            inv: [ItemStack::default(); INV_SLOTS],
            worn: [ItemStack::default(); WEAR_SLOTS],
            next_swing: 0,
            strike_at: 0,
            strike_sel: 0,
            strike_favour: 0,
            // `NO_ITEM` and not 0, for the reason `RangedDef::ammo` is
            // `NO_ITEM`-padded: item 0 is a real item, so a zeroed round
            // array would say every empty magazine holds one.
            bloom: 0,
            shot_at: 0,
            shot_due: 0,
            trigger_spent: false,
            draw_on: 0,
            draw_with: NO_ITEM,
            ws_cell: NO_CELL,
            ws_mark: 0,
            jobs: [CraftJob::default(); CRAFT_QUEUE],
            craft_done_at: 0,
            known: 0,
            glyphs: 0,
            hp: 0,
            hp_max: 0,
            deaths: 0,
            food: 0,
            water: 0,
            food_acc: 0,
            water_acc: 0,
            hurt_acc: 0,
            heal_rem: 0,
            heal_total: 0,
            heal_span: 0,
            heal_acc: 0,
            dead: false,
            death_by: 0,
            death_cause: 0,
            death_item: NO_ITEM,
            death_range_cm: 0,
            sleeping: false,
            slept_at: 0,
            wounded: false,
            wound_until: 0,
            rewound_until: 0,
            assist_target: 0,
            assist_by: 0,
            assist_ticks: 0,
            light_acc: 0,
            wet: 0,
            chill: 0,
            cold_acc: 0,
            heat: 0,
            air_dc: 0,
            fel: 0,
            fel_acc: 0,
            brew: [crate::exposure::Brew::NONE; crate::exposure::BREW_KINDS],
            under: 0,
            skins: crate::skin::SkinSet::EMPTY,
            safe: false,
            taken: false,
            hostile: 0,
            comfort: 0,
            calm: 0,
            bleed: 0,
            bleed_acc: 0,
            use_at: 0,
            use_slot: 0,
            use_sel: 0,
            use_item: NO_ITEM,
            use_target: 0,
            gate_spawn: false,
            gate_spawn_at: 0,
            born: 0,
            died: 0,
            death_at: None,
            seat: 0,
        }
    }
}

/// Every mutation the sim accepts. The WAL is exactly this stream plus the
/// tick numbers (DESIGN.md §7).
#[derive(Clone, Copy, Debug)]
// `JoinAs` carries a `PlayerSave` BY VALUE, and that is `persist.rs`'s own
// stated contract — "`Copy` and POD like every other record that crosses a
// boundary here, so it rides a `Command` and an SPSC ring without an
// allocation." Boxing it to please the variant-size lint would put an
// allocation on the command path and a deallocation inside the tick that
// consumes it, which is the exact traffic wall 2's counting allocator
// exists to refuse. The size is priced, not accidental.
#[allow(clippy::large_enum_variant)]
pub enum Command {
    /// Select a body for a held hand revive. BTN_ASSIST controls the hold.
    Assist {
        id: u32,
        target: u32,
    },
    /// Use the medicine in inventory slot `slot` on `target`, a body the
    /// sender is aiming at in hand reach (`NOW.md` §0wnd item 1): on a
    /// downed one an item with `revive` (the syringe) stands it up at once
    /// and heals it; on a standing one a syringe heals at once and a
    /// bandage is wrapped on (`World::treat_standing`).
    Treat {
        id: u32,
        slot: u8,
        target: u32,
    },
    /// Hand up to `count` of inventory slot `slot` to `target`, a standing,
    /// awake player the sender is aiming at in hand reach (`World::give`,
    /// `NOW.md` §5d). What fits in their pack moves; the rest stays put.
    Give {
        id: u32,
        slot: u8,
        count: u16,
        target: u32,
    },
    Join {
        id: u32,
    },
    /// Join **as a saved character** — the restore, and it rides the command
    /// stream rather than being read out of a file by the sim.
    ///
    /// That is the whole reason this variant exists instead of a `World`
    /// method the server could call: the WAL is "exactly this stream plus
    /// the tick numbers" (below), so a join that loaded state through a side
    /// channel would replay as a *fresh* spawn and every hash after it would
    /// differ. Carrying the record makes the stream self-contained — a
    /// replay restores what the session restored, byte for byte, with no
    /// file to still be there.
    ///
    /// It costs the enum its size: `PlayerSave` is 188 bytes, so `Command`
    /// grows from 16 to ~192 and the two `MAX_COMMANDS_PER_TICK` buffers
    /// with it (~45 kB each, measured — `ShardCore` was 443 kB). Paid
    /// knowingly; the alternative was a determinism hole.
    JoinAs {
        id: u32,
        save: PlayerSave,
    },
    /// The connection ended. **This does not remove the body** — it puts
    /// it to sleep (`Player::sleeping`), which is the whole of
    /// `reference/SAVES.md` §9.1 in one arm.
    Leave {
        id: u32,
    },
    /// Take over a sleeping body: seat connection `id` onto the sleeper
    /// currently carrying id `sleeper`.
    ///
    /// Two ids because the sim has no idea who anybody is. A player id is
    /// `generation << 10 | slot`, minted per connection and meaningless
    /// across two of them (`persist.rs` says so from the other side), so
    /// the identity that survives a disconnect is the server's opaque
    /// `PlayerKey` and it deliberately never enters this crate. The server
    /// resolves key → sleeper id outside the sim and names both here, which
    /// is what keeps the command stream self-contained: a replay wakes the
    /// same body without a key table still existing.
    ///
    /// **A miss is legal and ordinary**, not an error to report: the
    /// sleeper may have been evicted for slot pressure since the server
    /// last saw it. `ShardCore` checks first and falls back to `JoinAs`,
    /// and this arm re-checks anyway, because a WAL replayed against a
    /// world that evicted differently must not seat a body from nothing.
    Wake {
        id: u32,
        sleeper: u32,
    },
    /// Remove the sleeping body `id` — **the second phase of two-phase
    /// eviction**, and the only way a body ever vacates its slot (death
    /// does not: the corpse keeps it while the death screen waits).
    ///
    /// `seat` used to evict the longest-asleep sleeper on its own authority
    /// when a join found no free slot. That was right for the world and
    /// wrong for persistence (`reference/SAVES.md` §9.2): the store's
    /// record for the victim was frozen at the moment they left, so a
    /// sleeper raided *after* that and then evicted came back from the
    /// stale record — the raid quietly undone. Only the server can take a
    /// current save off the live body, so the order has to be: pick the
    /// victim, take its save, **then** queue this, then the join — and the
    /// policy (longest-asleep, `ShardCore::evict_victim`) moved to the
    /// server with the save. The id travels here so a replayed stream
    /// evicts the same body (wall 5); `evictions` is hashed and counts it.
    ///
    /// A miss — `id` names nobody, or a body that is awake — is legal and
    /// a no-op, `Wake`'s posture: a WAL replayed against a world that
    /// diverged must refuse rather than delete a body somebody is driving.
    /// **Not reachable from the wire**: no `ActionMsg` maps to a command in
    /// this family (a client must not be able to evict anybody) — it is
    /// minted by `ShardCore::connect_as` alone, beside `Join` and `Leave`.
    Evict {
        id: u32,
    },
    /// Everything filed under player id `from` — bags, locks, cupboards,
    /// turrets — is `to`'s now: the same wallet, back in a new body after
    /// its old one was evicted (`ShardCore::connect_as`). A takeover does
    /// the same inside `Wake`. Server-minted beside the join, never from the
    /// wire. A miss — `from` still wears a body, or `to` wears none — is a
    /// no-op, `Wake`'s posture for a replay against a diverged world.
    Rekey {
        from: u32,
        to: u32,
    },
    /// Move `id`'s body to `to`'s feet — the admin lane's travel verb
    /// (admin v0, `ALPHA.md` §3).
    ///
    /// **Not reachable from the wire**, `Evict`'s posture and for a
    /// stronger reason: no `ActionMsg` maps here, so a client cannot ask
    /// for it however it forges its bytes, and the only mint site is the
    /// server's admin dispatch behind a wallet allowlist. It is a
    /// `Command` rather than a poke at `world.players` from outside
    /// because **the WAL is the command stream** (`Command::JoinAs`'
    /// argument): a body that moved by side channel would replay as a
    /// body that never moved, and every hash after it would differ. An
    /// admin act being *visible in a replay* is also what `ALPHA.md` §3
    /// asks for in the same breath as the lane.
    ///
    /// A miss — either id naming nobody live — is a legal no-op, `Wake`'s
    /// posture, because a WAL replayed against a world that diverged must
    /// refuse rather than teleport somebody into a hole.
    ///
    /// The destination is the *target's* body, not a coordinate, and that
    /// is the whole safety story: an arbitrary xyz would need bounds, a
    /// walkability check and a "you are now inside a rock" answer;
    /// somewhere a player is already standing is known-good ground.
    AdminTeleport {
        id: u32,
        to: u32,
    },
    /// Put `count` of item row `item` in `id`'s inventory — the admin
    /// lane's other verb, `AdminTeleport`'s posture in every respect
    /// (not wire-reachable, minted only behind the allowlist, a command
    /// so it replays).
    ///
    /// Overflow is `gather::inv_add`'s documented policy and not this
    /// command's business: a full inventory keeps what fits.
    AdminGive {
        id: u32,
        item: u16,
        count: u16,
    },
    /// Give up this body (`/kill`): the server queues it for the player who
    /// asked, once a minute. Downed, whoever downed it keeps the kill. A
    /// corpse, a sleeper or nobody is a no-op.
    Suicide {
        id: u32,
    },
    /// Take `count` of `item` from a live body's pack, all or none, and say
    /// which (`EV_PAID`, carrying `tag` back). The shard's price for what it
    /// sells off the books, an unlock THE OUTFITTER records (`gifts.rs`).
    ///
    /// **Not reachable from the wire**, `AdminGive`'s posture: the server
    /// queues it when a priced gift topic is asked. A command rather than a
    /// write from outside because the WAL is the command stream.
    Pay {
        id: u32,
        item: u16,
        count: u16,
        tag: u32,
    },
    /// The sky and the clock — the admin lane's `/weather` and `/time`
    /// (the reference's `weather.load` and `env.time`), `AdminTeleport`'s
    /// posture: minted only behind the allowlist, a command so it replays.
    ///
    /// `weather` is `weather::MODE_AUTO` or a preset code, or
    /// `weather::KEEP_WEATHER` to leave the sky alone; `time_pm` is where in
    /// the day to put the clock, per mille of `day_frac`, or
    /// `weather::KEEP_TIME`. Out-of-range values are a legal no-op.
    AdminEnv {
        weather: u8,
        time_pm: u16,
    },
    /// The shard's posted wipe falls on world tick `tick`: the finale's hour
    /// moves to it (`works::WorksContent::end_at`). The server's own, never a
    /// client's, sent when its ticks have drifted off the wall clock.
    WipeAt {
        tick: u64,
    },
    /// One client input frame, plus how many ticks of lag compensation the
    /// server is willing to grant this player's verbs *this tick*.
    ///
    /// `favour` is **not on the wire** and never will be: it is minted
    /// server-side from the client's `snapshot_ack` (slice 5,
    /// `findings/lagcomp-design-20260818.md` §2.2), so a client cannot ask
    /// for a rewind depth. Every non-server construction — bots, probes,
    /// tests, a replayed WAL — passes `0`, which is the present tick and
    /// therefore the pre-lag-compensation behaviour bit for bit.
    ///
    /// It rides on the command rather than on `Player` on purpose: the
    /// value is spent inside one tick, so storing it would be storing a
    /// fact `state_hash` has to answer for. `apply` clamps it into a
    /// tick-local array — the `removals` precedent, see `World::tick`.
    Input {
        id: u32,
        frame: InputFrame,
        favour: u8,
    },
    /// Two frames in one tick — the input-buffer throttle's catch-up
    /// (`server/client.rs consume_input`: a buffer past
    /// `INPUT_THROTTLE_DEPTH` consumes two frames in one tick to drain).
    /// Both must MOVE the body: the client's prediction ring stepped every
    /// seq exactly once, so a consumed-but-unexecuted frame is a
    /// guaranteed reconcile mismatch — the shipped consume-2-execute-1
    /// shape was one tick of walking silently dropped on every throttle
    /// tick, and it read as a snap (netcode v2, DECISIONS.md 2026-08-31).
    ///
    /// `prev` is the OLDER frame and steps movement first, movement only —
    /// exactly what the client's predictor did with it (`predict.rs` steps
    /// nothing but `movement::step`). `frame` is the newer: it steps
    /// second, it is the tick's stored frame, and the verbs, the wire and
    /// any later starved reuse see it alone — bit-identical to the frame
    /// having arrived by itself. A separate variant rather than an
    /// `Option` on `Input`, so the hundred-odd existing constructions
    /// (bots, tests, a replayed WAL) keep meaning what they said.
    InputPair {
        id: u32,
        prev: InputFrame,
        frame: InputFrame,
        favour: u8,
    },
    /// Enqueue `count` crafts of recipe row `recipe` (craft.rs validates
    /// and refuses by event, never by panic), minted wearing skin `skin`
    /// (`skin::NO_SKIN` for the item's own look; `craft::enqueue` checks
    /// the player owns it).
    Craft {
        id: u32,
        recipe: u16,
        count: u16,
        skin: u16,
    },
    /// Put skin `skin` on the item in `id`'s inventory `slot`, or take it
    /// off with `skin::NO_SKIN` (`skin::reskin`, at a workbench). The slot
    /// and the skin are the sender's claim and the sim is the verdict.
    Reskin {
        id: u32,
        slot: u8,
        skin: u16,
    },
    /// Mend the worn item in `id`'s inventory `slot` back to whole at a
    /// workbench, for a share of its recipe (`craft::repair_item`). The slot
    /// is the sender's claim and the sim is the verdict.
    RepairItem {
        id: u32,
        slot: u8,
    },
    /// Give `id`'s sleeping bag at (`cx`, `cz`, `level`) to player `target`
    /// (Rust's assign bag, `World::give_bag`): from then on it is theirs to
    /// wake on. The shard mints it only for a teammate (`server::team`);
    /// the sim checks the rest — a standing giver, a seated receiver who is
    /// not the giver, the giver's own bag at that address, and room under
    /// the receiver's `BAG_CAP`.
    GiveBag {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        target: u32,
    },
    /// What skins `id` owns, as the server read it off the platform
    /// (`server/src/skins.rs`), replacing whatever the sim held.
    ///
    /// **Not reachable from the wire**, `AdminGive`'s posture: no
    /// `ActionMsg` maps here, so a client cannot claim a skin however it
    /// forges its bytes. The server mints it after a join and after every
    /// refresh it reads. A command rather than a write from outside because
    /// what a player owns decides what a craft mints, and the WAL is the
    /// command stream: a replay has to own what the session owned.
    SkinsOwned {
        id: u32,
        owned: crate::skin::SkinSet,
    },
    /// Read the blueprint in inventory `slot` (`research::study`, research
    /// table v1): learn the recipe its paper names, anywhere, for nothing.
    /// Until v1 this learned from any researchable sample at a table in
    /// reach, instantly; the timed table replaced that, and the command
    /// kept its name and shape because the wire's `ACT_RESEARCH` did.
    /// The slot is the sender's claim and the sim is the verdict: a forged
    /// index, an empty hand and a stack of wood all land on the same
    /// announced refusal, exactly as `Consume`'s does.
    Research {
        id: u32,
        slot: u8,
    },
    /// Learn recipe row `recipe` through the tech tree (tech tree v0):
    /// at a workbench of the node's tier, along the `requires` graph,
    /// paying the row's coin — no sample needed (research.rs says why
    /// the two verbs stay asymmetric). The recipe index is the sender's
    /// claim and the sim is the verdict, as `Research`'s slot is.
    Unlock {
        id: u32,
        recipe: u16,
    },
    /// Cancel the queue job at `index`, refunding its remaining inputs, if
    /// it is still a job of `recipe` (`craft::cancel`, wire v157).
    CraftCancel {
        id: u32,
        index: u16,
        recipe: u16,
    },
    /// Pull the queue job at `index` to the head (`craft::fast_track`), if
    /// it is still a job of `recipe` — the reference's `FastTrackTask`.
    CraftFastTrack {
        id: u32,
        index: u16,
        recipe: u16,
    },
    /// Place baked building-piece row `row` at grid address (cx, cz,
    /// level, loc) (build.rs validates and refuses by event, never by
    /// panic).
    ///
    /// `freehand` declines the plate latch — see [`build::plate_for`]. It
    /// rides the command rather than being re-derived because the server
    /// knows which neighbour is built and cannot know which floor the
    /// player wanted (freehand placement v0).
    Place {
        id: u32,
        row: u16,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        freehand: bool,
        /// The band the placer asked for, heard only where nothing else
        /// decides the plate — a first foundation, or a freehand one
        /// (`build::plate_for`, foundation height v0). Bands of
        /// `build::BUILD_BASE_Q_M` over the column's own ground, refused
        /// past half a wall either way.
        plate: i8,
    },
    /// Place baked piece row `row` on standing building `bld`'s lattice, at
    /// footprint `sock` on socket `level` (freeform W2, `build::place_at`):
    /// what the grid cannot name — a triangle, anything in a building
    /// turned off the grid — and what it can, by the same rules.
    PlaceAt {
        id: u32,
        row: u16,
        bld: u16,
        level: u8,
        sock: crate::sock::Sock,
    },
    /// Start a building with a foundation placed free (freeform W2,
    /// `build::place_free`): its frame's origin on the foundation's first
    /// corner at world (`x_cm`, `z_cm`), turned `yaw`; `tri` asks for the
    /// triangle; `plate` is `Place`'s asked band over its ground.
    PlaceFree {
        id: u32,
        row: u16,
        x_cm: i32,
        z_cm: i32,
        yaw: u16,
        tri: bool,
        plate: i8,
    },
    /// Place baked deployable row `row` at grid address (deploy.rs
    /// validates and refuses by event, never by panic). `pose` is where in
    /// the cell a body deployable stands and which way it faces (free
    /// placement); an insert or a lock sends the centre.
    PlaceDeploy {
        id: u32,
        row: u16,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        pose: crate::footprint::Pose,
    },
    /// Feed the hearth at the address from the feeder's inventory
    /// (deploy.rs).
    Feed {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
    },
    /// Take stock row `row` back out of the hearth at the address, a feed's
    /// chunk at a time — its crew only (`deploy::take_stock`).
    TakeStock {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        row: u8,
    },
    /// Toggle the door at the address open/closed (deploy.rs validates
    /// and refuses by event, never by panic).
    Use {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Take the thing at the address back down and get it back —
    /// **demolish v1**. `deploy` picks the store, `Repair`'s bit for
    /// `Repair`'s reason: a door and its doorway share one address.
    ///
    /// The two halves are deliberately different verbs wearing one
    /// command. A **piece** comes down only inside its grace window and
    /// refunds whole (`build::demolish`); a **deployable** comes up any
    /// time you may build there and returns its item (`deploy::pick_up`).
    /// The reference draws the line in the same place and for the same
    /// reason: a box is furniture, a wall is a base.
    Demolish {
        id: u32,
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Turn an existing stair flight or flip an edge's hard/soft facing
    /// inside the original placement's demolish window.
    Rotate {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Run one access op at the address — **who may do this here**.
    /// `deploy::ACCESS_OP_*` names the nine: 0..=5 against the code lock
    /// on a door (`deploy::lock_op`), 6..=8 against the hearth's crew
    /// (`deploy::crew_op`). One command with an op field rather than nine,
    /// because the wire's action space was full at fifteen in four bits.
    ///
    /// Both halves validate and refuse by event, never by panic, and both
    /// re-check the op and the code the wire already checked — a replayed
    /// frame reaches the sim without passing a decoder.
    Access {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        op: u8,
        code: u16,
    },
    /// Upgrade the piece at the address into `material` — same shape, same
    /// address, a rung up the ladder (build.rs validates and refuses by
    /// event, never by panic).
    Upgrade {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        material: u8,
    },
    /// Repair the structure at the address back to its baked hp, paid in
    /// its own materials (build.rs validates and refuses by event). No
    /// amount crosses the wire: how much is missing is the server's fact,
    /// so a client cannot ask to be healed by a number it chose.
    ///
    /// `deploy` picks the store, because a door and its doorway share an
    /// address — the sender's bit, carried through unexamined, because
    /// which of the two a player aimed at is not something the server can
    /// recover after the fact.
    Repair {
        id: u32,
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Plant the held throwable against the structure at the address, with
    /// its content fuse burning (`charge.rs`). `Repair`'s fields exactly,
    /// including the store bit and for the same reason — and, like
    /// `Repair`, no amount and no fuse crosses: what the charge takes off
    /// and how long it burns are the throwable's content row, so neither
    /// is a number a client can choose.
    ///
    /// The one thing this verb does *not* inherit from `Repair` is its
    /// claim check. See `charge::place`.
    Throw {
        id: u32,
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Take everything that fits from the nearest backpack in reach
    /// (backpack.rs). No target crosses: the pick is the sim's, the same
    /// shape a swing's is.
    Loot {
        id: u32,
    },
    /// Take a loose stack in reach (`grounditem.rs`) — a barrel's
    /// scatter, or an arrow that came to rest (`spent.rs`).
    ///
    /// `target` is the stack id the crosshair is on (0 for none): taken if
    /// it is still in reach, else the nearest, as before. Reach is the
    /// sim's, so a forged id can name nothing the sender is not standing at.
    Pickup {
        id: u32,
        target: u32,
    },
    /// Open the authored world container at cell key `cont`
    /// (`worldcont.rs`) — the haven pad's crate, a waystation's cache.
    ///
    /// **The only container verb that enters the sim at all.** Opening a
    /// bag or a box is pure server-side subscription (`open_container`):
    /// the contents already exist, so a view of them changes no state and
    /// mints no command. A world container's contents do *not* exist until
    /// somebody opens it — the roll is the state change — so this one has
    /// to be a `Command`, has to be in the WAL, and has to be in
    /// `state_hash`. A replay that skipped it would replay a shard whose
    /// crates were all still full.
    ///
    /// Payload is the cell key alone, and the sim treats it as a claim:
    /// `terrain::scatter` re-derives what actually stands there, so a
    /// handle naming an empty meadow opens nothing. Reach is re-proved
    /// here and again on every tick the panel is open.
    OpenWorldCont {
        id: u32,
        cont: u32,
    },
    /// Pick the berry bush or hemp at cell key `cell` (`gather::cell_key`) by
    /// hand — the `E` verb (`gather::pick`). `OpenWorldCont`'s shape: the
    /// cell is a claim, the sim re-derives what stands there through the
    /// scatter memo and refuses anything that is not a standing plant a hand
    /// picks, in reach.
    Pick {
        id: u32,
        cell: u32,
    },
    /// Plant one unit of inventory slot `slot` (farming v2, `farm.rs`): in
    /// spot `spot` of the planter whose box key is `host`, or in the open
    /// ground at `(qx, qz)` (`movement::quant_xz`) when `host` is
    /// `farm::HOST_GROUND` (`farm::ground_ok`). The slot
    /// rides the wire, so the seed planted is the one the click named.
    Plant {
        id: u32,
        slot: u8,
        host: u32,
        spot: u8,
        qx: i32,
        qz: i32,
    },
    /// Tend plant `plant` (`farm::TEND_*`): pick it, take a clone, clear a
    /// dead one, or water it from the held skin. Anyone in reach may.
    Tend {
        id: u32,
        plant: u32,
        act: u8,
    },
    /// Move `count` items between two slots (`inventory.rs`). `cont` names
    /// the one ground container this move touches — a bag id for
    /// `CONT_BAG`, a packed `deploy::box_key` address for `CONT_BOX`, a
    /// packed `gather::cell_key` for `CONT_WORLD`, zero when the move is
    /// inside the sender's own inventory.
    ///
    /// Unlike `Loot`, this one *does* carry a target, and it has to: the
    /// whole verb is the player choosing which slot, which is the choice
    /// `Loot` takes away by moving everything that fits. What the sim
    /// keeps is the verdict — a forged kind, a slot past the container, a
    /// container out of reach and a count past the stack all land on the
    /// same announced `EV_MOVE_REFUSED`, and none of them on a dropped
    /// session.
    Move {
        id: u32,
        cont: u32,
        from_kind: u8,
        from_slot: u8,
        to_kind: u8,
        to_slot: u8,
        count: u16,
    },
    /// Eat what is in inventory slot `slot` (survival.rs). The slot is the
    /// sender's claim and the sim is the verdict: a forged index, an empty
    /// hand and a stack of wood all land on the same announced refusal.
    Consume {
        id: u32,
        slot: u8,
    },
    /// Drop `count` of inventory slot `slot` on the ground (Rust's drop).
    /// It is thrown out of the hand along the look and lands as a loose
    /// stack (`grounditem::throw_spot`, `GroundItems::toss`), its own model
    /// on every screen. Where there is nowhere to land it (the sea), or
    /// content has loose stacks off, it goes into a bag at your feet as it
    /// always did (`backpack::spill_at`). An empty slot does nothing.
    Drop {
        id: u32,
        slot: u8,
        count: u16,
    },
    /// Trade at one of the town's kiosks (`vend.rs`): offer `offer`,
    /// `times` over. The sim checks reach, funds and room.
    Vend {
        id: u32,
        offer: u8,
        times: u8,
    },
    /// A press at a player's vending machine (`shop.rs`), the one at box
    /// address `key`: set or clear an offer, or buy. The sim checks the
    /// machine, reach, who may edit, stock, funds and room.
    Shop {
        id: u32,
        key: u32,
        act: crate::shop::ShopAct,
    },
    /// Lay a wire (`power::connect`): from a part's output to another's
    /// input, the wire tool in hand.
    Wire {
        id: u32,
        wire: crate::power::WireRec,
    },
    /// Take up every wire on the part at box address `key`
    /// (`power::unwire`).
    Unwire {
        id: u32,
        key: u32,
    },
    /// Put `stake` junk on one colour of THE GATE's wheel (`casino.rs`). The
    /// sim checks the terminal, the round, the cap and the funds.
    Wheel {
        id: u32,
        colour: u8,
        stake: u16,
    },
    /// Pull slot machine `machine`'s lever at ×`mult` (`casino.rs`).
    Slots {
        id: u32,
        machine: u8,
        mult: u8,
    },
    /// Sit in casino seat `seat`, or stand up for `seat::SEAT_NONE`
    /// (`seat.rs`). The sim checks the reach and that the seat is free.
    Sit {
        id: u32,
        seat: u8,
    },
    /// Swipe a keycard at one of the ziggurat's doors, or pull its inside
    /// lever (`monument.rs`). The sim checks reach and the card.
    Swipe {
        id: u32,
        door: u8,
    },
    /// One arc verb (`works.rs`, `ARC.md`): `op` on `target` with `arg` —
    /// a deposit toward a work's quota, or fuel into its tank. The sim
    /// checks reach, the work's state and what is carried.
    Arc {
        id: u32,
        op: u8,
        target: u8,
        arg: u8,
    },
    /// Put up to `max` carried coin through the exchange `target`
    /// (`works::extract`). `max` is the wallet's allowance this wipe, which
    /// only the server knows, so it rides here rather than in the sim.
    Extract {
        id: u32,
        target: u8,
        max: u32,
    },
    /// Drink from the water under your own feet (survival.rs). No target
    /// and no position: the heightfield is a pure function of the seed,
    /// so the sim asks it where the body already is.
    Drink {
        id: u32,
    },
    /// Answer the death screen (ALPHA.md §1: "choose beach or a bag").
    /// `on_bag` asks for the nearest of the sender's own ready sleeping
    /// bags; the ring answers when it is false, and also when it is true
    /// and no bag of theirs is ready — a request the world cannot fill is
    /// a beach, never a refusal, because a player stuck on a death screen
    /// has left the game. From a live body it does nothing at all.
    Respawn {
        id: u32,
        on_bag: bool,
    },
    /// Answer the death screen with one of your bags by address (wire v97):
    /// that bag if it is yours and ready, else the nearest ready one, else
    /// a beach — `Respawn`'s promise, with the player's pick first.
    RespawnAt {
        id: u32,
        cx: u16,
        cz: u16,
        level: u8,
    },
    /// Answer the death screen with THE GATE: wake in the town's market
    /// street (Rust's Outpost spawn point), if this player has been there
    /// and the point is off its 30-minute cooldown — otherwise a beach,
    /// never a refusal, for `Respawn`'s reason.
    RespawnGate {
        id: u32,
    },
    /// Fill the held weapon's magazine from the pack (`ranged::reload`).
    ///
    /// No target and no count: the weapon is whatever is in the selected
    /// hotbar slot and the amount is however much the cylinder takes, so
    /// there is nothing here a client could forge that the sim would not
    /// have decided for itself. That is deliberate and it is why this is
    /// an action rather than a button bit — a reload is a one-shot intent
    /// with a *duration*, and `BTN_LIGHT`'s doc gives the rule: a level
    /// both sides must agree on every tick is a bit, and a one-shot the
    /// world has to acknowledge is a message.
    Reload {
        id: u32,
    },
    /// Empty the held weapon's magazine into the pack (`ranged::unload`).
    /// No payload, `Reload`'s reasoning: the sim reads the hand it has.
    Unload {
        id: u32,
    },
    /// Put the attachment in inventory `slot` on the gun in hand
    /// (`attach::attach`, Rust's weapon mods). The slot is the sender's
    /// claim and the sim is the verdict; a refusal moves nothing.
    Attach {
        id: u32,
        slot: u8,
    },
    /// Take attachment `bit` (`CombatContent::mods`) off the gun in hand,
    /// into the pack (`attach::detach`).
    Detach {
        id: u32,
        bit: u8,
    },
}

/// Rows in [`SlotHint`]: a power of two at least twice `MAX_PLAYERS`, so the
/// table never passes half load.
const SLOT_HINT_ROWS: usize = (2 * MAX_PLAYERS).next_power_of_two();
const _: () = assert!(MAX_PLAYERS < u16::MAX as usize);

/// Player id → slot (`World::slot_of`): open addressing on the id's
/// Fibonacci hash, rebuilt in slot order at the top of every tick (the first
/// slot wins, as the scan's `position` does) and topped up when a join seats
/// a body. It knows nothing about how the server mints ids — it hashes
/// them — and it is only ever a hint: `slot_of` checks the row against
/// `players` before it believes it.
struct SlotHint {
    ids: [u32; SLOT_HINT_ROWS],
    /// Slot + 1; 0 is an empty row.
    slots: [u16; SLOT_HINT_ROWS],
}

impl SlotHint {
    const EMPTY: Self = Self {
        ids: [0; SLOT_HINT_ROWS],
        slots: [0; SLOT_HINT_ROWS],
    };

    #[inline]
    fn home(id: u32) -> usize {
        (id.wrapping_mul(0x9E37_79B1) >> (32 - SLOT_HINT_ROWS.trailing_zeros())) as usize
            & (SLOT_HINT_ROWS - 1)
    }

    fn get(&self, id: u32) -> Option<usize> {
        let mut i = Self::home(id);
        loop {
            match self.slots[i] {
                0 => return None,
                s if self.ids[i] == id => return Some(s as usize - 1),
                _ => i = (i + 1) & (SLOT_HINT_ROWS - 1),
            }
        }
    }

    /// File `id` at `slot`. A rebuild keeps the first slot an id met; a
    /// join (`overwrite`) replaces whatever row a departed holder left.
    fn file(&mut self, id: u32, slot: usize, overwrite: bool) {
        let mut i = Self::home(id);
        while self.slots[i] != 0 {
            if self.ids[i] == id {
                if overwrite {
                    self.slots[i] = slot as u16 + 1;
                }
                return;
            }
            i = (i + 1) & (SLOT_HINT_ROWS - 1);
        }
        self.ids[i] = id;
        self.slots[i] = slot as u16 + 1;
    }

    fn put(&mut self, id: u32, slot: usize) {
        self.file(id, slot, true);
    }

    fn rebuild(&mut self, players: &[Player]) {
        self.slots.fill(0);
        for (s, p) in players.iter().enumerate() {
            if p.active {
                self.file(p.id, s, false);
            }
        }
    }
}

pub struct World {
    pub seed: u64,
    pub tick: u64,
    /// Boxed: 816 B × `MAX_PLAYERS` is too much for wasm's stack.
    pub players: Box<[Player; MAX_PLAYERS]>,
    pub scatter: ScatterTable,
    /// The haven pad site (TERRAIN.md §1 stage 8). Resolved once here
    /// because it is a bounded argmax over the road ring — world init,
    /// never a tick (CLAUDE.md wall 2). Derived purely from `seed`, so it
    /// is not state: a replay recomputes the identical site.
    pub haven: terrain::Haven,
    /// Baked gather rules (gather.rs). Construction input like `seed`:
    /// inert until the boot path installs the table baked from
    /// `content/*.toml`, before the first tick. The WAL pins the content
    /// hash it was baked from when the WAL file format lands.
    pub gather: GatherContent,
    /// Baked recipe rules (craft.rs). Construction input like `gather`.
    pub craft: CraftContent,
    /// Baked building-piece rules (build.rs). Construction input too.
    pub build: BuildContent,
    /// Baked deployable rules + upkeep globals (deploy.rs). Construction
    /// input too.
    pub deploy: DeployContent,
    /// Baked fuel + cook rows (oven.rs). Construction input too; the
    /// inert default leaves every fire cold, which is the game that
    /// existed before the module.
    pub cook: crate::oven::CookContent,
    /// Baked research rules (research.rs). Construction input, like every
    /// other content table; `EMPTY` teaches nothing.
    pub research: crate::research::ResearchContent,
    /// Baked skin catalog (`skin.rs`). Construction input like every other
    /// table; `EMPTY` fits no skin on anything, so every craft that names
    /// one refuses and every item wears its own look.
    pub skins: crate::skin::SkinContent,
    /// The town's vendor offers (`content/sites.toml`, `vend.rs`).
    pub vend: crate::vend::VendContent,
    /// The works and their effects (`works.rs`, `content/arc.toml`).
    /// Construction input; `EMPTY` holds no works and gates nothing.
    pub works_def: crate::works::WorksContent,
    /// The works' state and the unlocks they hold — sim state, hashed once
    /// any work moves and saved. Boxed for `mobs`' stack reason.
    pub works: Box<crate::works::Works>,
    /// Speakers and inscriptions, and the mechanisms (`lore.rs`, `mech.rs`):
    /// construction input, `EMPTY` holding none.
    pub lore_def: crate::lore::LoreContent,
    pub mech_def: crate::mech::MechContent,
    /// The world's secret and the mechanisms' dials — sim state, hashed once
    /// it is not fresh and saved. The salt is never sent to a client.
    pub arc: Box<crate::mech::ArcState>,
    /// The keycard item each card door takes (`monument::DOORS`), baked
    /// from content; `NO_ITEM` opens nothing.
    pub cards: [u16; crate::monument::CARD_DOORS],
    /// When each card door shuts, a tick (0 = shut). Transient: neither
    /// hashed nor saved — a loaded world's doors are shut.
    pub card_doors: [u64; crate::monument::CARD_DOORS],
    /// The labs' seals (`lab::Seal`): what is left of each and until when it
    /// stands open. Hashed once one has been hurt, and saved.
    pub seals: [crate::lab::Seal; crate::limits::MAX_LABS],
    /// `card_doors` as `kit::blocks_local`'s open mask, refreshed at the top
    /// of the tick, on a swipe and when a seal blows.
    pub card_door_bits: u32,
    /// Baked melee rows + max hp (combat.rs). Construction input too; the
    /// inert default leaves the world unable to hurt anyone.
    pub combat: CombatContent,
    /// Baked backpack despawn ladder (backpack.rs). Construction input
    /// too; the inert default means death destroys instead of dropping.
    pub backpack: BackpackContent,
    /// Baked survival meters + consumable rows (survival.rs). Construction
    /// input too; the inert default leaves the world without a clock, which
    /// is the game that existed before the module.
    pub survival: SurvivalContent,
    /// What a fresh character is granted (`content/balance.toml`
    /// `[[spawn_kit]]`). `EMPTY` is the default and means a naked spawn.
    pub spawn_kit: inventory::SpawnKit,
    /// Baked loot tables (loot.rs). Construction input too; the inert
    /// default leaves barrels standing, because a barrel that broke into
    /// nothing would be worse than one that does not break.
    pub loot: LootContent,
    /// Baked animal species (mob.rs). Construction input too; the inert
    /// default gives every species zero hit points and no slot ever
    /// hatches, so a content set with no `mobs.toml` rows is a shard
    /// without wildlife rather than a shard with invisible wildlife.
    pub mob: mob::MobContent,
    /// Bred brains for the roster (`brain::Nets`, `genome.rs`): content
    /// like `mob`, installed at boot, empty by default so every animal
    /// thinks by its rule table. Boxed: a net is a few kilobytes.
    pub nets: Box<crate::brain::Nets>,
    /// The attack helicopter's baked numbers (`heli.rs`). Construction
    /// input like `mob`; inert by default, so it never arrives in a world
    /// nobody armed — the shard's boot arms it (`server::net`).
    pub heli_def: crate::heli::HeliDef,
    /// The attack helicopter's brain — sim state, hashed whenever it is
    /// not `Default`. Its body is the roster's `heli::HELI_SLOT`.
    pub heli: crate::heli::Heli,
    /// The supply drop's timetable (`beacon.rs`): inert by default, armed by
    /// the shard's boot like the heli.
    pub beacon_def: crate::beacon::BeaconDef,
    /// What the island has been told of — sim state, saved, and hashed
    /// whenever a slot is in use.
    pub beacons: crate::beacon::Beacons,
    /// Who walks beside each carrier of the convoy out now (`convoy.rs`).
    pub escorts: [crate::convoy::Escorts; crate::limits::MAX_CONVOY],
    /// THE GATE's sentries' baked numbers (`sentry.rs`): inert by default,
    /// armed by the shard's boot like the heli.
    pub sentry_def: crate::sentry::SentryDef,
    /// The sentries' brains — sim state, hashed whenever one is not
    /// `Default`. Their bodies are the roster's `sentry::SENTRY_SLOT0..`.
    pub sentries: [crate::sentry::Sentry; crate::sentry::SENTRIES],
    /// Player auto turrets (`turret.rs`): the gun and its round, baked from
    /// `[turret]`; `TurretDef::INERT` holds every turret silent.
    pub turret_def: crate::turret::TurretDef,
    /// Electricity's numbers (`power.rs`, `deployables.toml` `[power]`);
    /// `PowerContent::EMPTY` asks no part for anything.
    pub power_def: crate::power::PowerContent,
    /// The solve, this period's and the last (`power::Power`). Derived from
    /// the deploy store and the wires each period, hashed while it holds a
    /// part, never saved.
    pub power: crate::power::Power,
    /// The turret table — derived from the deploy store each look, hashed
    /// while live, never saved. Bodies are `turret::TURRET_SLOT0..`.
    pub turrets: [crate::turret::Turret; crate::limits::MAX_TURRETS],
    /// The animal roster — sim state, hashed. Homes are drawn from the
    /// seed at construction beside `haven` and never move; everything else
    /// in it is a tick's business.
    ///
    /// Boxed, the same one-allocation-at-construction posture `backpacks`,
    /// `slot_cache` and `arrows` take: `World` is ~440 kB and is built on
    /// the stack (`ShardCore::new`, every wire test, `probe.rs`).
    ///
    /// **This roster overflowed the wasm shadow stack when it landed inline,
    /// and two branches found that wall on the same day from opposite
    /// ends.** `test_parity_wasm` died as `memory access out of bounds`
    /// inside `Deploys::new` — a constructor neither branch had touched —
    /// because rustc's 1 MiB default had the gate at ~99%. The oven found it
    /// with 8 kB of container state; this found it with 3.5 kB of animals.
    /// The durable fix is theirs and it is `.cargo/config.toml`, which now
    /// states a 4 MiB shadow stack instead of inheriting one. Boxing stays
    /// because it is the right posture for a fixed-capacity store on a
    /// stack-built `World`, not because it is what holds that gate up.
    /// Nothing here allocates in the tick.
    pub mobs: Box<mob::Mobs>,
    /// The roster's path-search scratch (`nav.rs`) — **not state**: it
    /// holds nothing between two searches (every cell is re-probed under a
    /// fresh generation stamp) and its budget refills every tick, so it is
    /// neither hashed nor saved, `slot_cache`'s posture. What a search hands
    /// back lives on the mob and is hashed there.
    pub nav: Box<crate::nav::Nav>,
    /// What the animals can hear (`noise.rs`): the last few shots, strikes
    /// and blasts. Derived from the tick's own events — not hashed, not
    /// saved, the event queue's posture.
    pub noises: Box<crate::noise::Noises>,
    /// Placed building pieces — sim state, hashed.
    pub pieces: Pieces,
    /// Placed deployables + the hearth list — sim state, hashed.
    pub deploys: Deploys,
    /// Planted satchel charges with a fuse burning — sim state, hashed.
    /// Its entries are on the heap (`MAX_LIVE_CHARGES` is a share a seat,
    /// × 24 B ≈ 29 kB), boxed once at construction like `backpacks` next
    /// door.
    pub charges: crate::charge::Charges,
    /// Fires fire arrows left burning — sim state, hashed. Inline for
    /// `charges`' reason, 2 kB.
    pub fires: crate::fire::Fires,
    /// Death backpacks standing on the ground — sim state, hashed.
    /// Boxed, and for one reason: the store is 38 kB of fixed capacity and
    /// `World` is built on the stack (`ShardCore::new`, every wire test),
    /// where it was already within ~600 kB of a 2 MB thread limit. One
    /// construction-time allocation — the same posture `ShardCore` takes
    /// for its client array — keeps `World`'s stack footprint where this
    /// slice found it. Nothing here allocates in the tick (wall 2).
    pub backpacks: Box<Backpacks>,
    /// Where every body stood for the last `REWIND_TICKS` ticks
    /// (`rewind.rs`) — lag compensation's store, and the **one field on
    /// `World` that is neither hashed nor saved**.
    ///
    /// It is derived from state that already is both: the row for tick `T`
    /// is a copy of poses `state_hash` covered at `T`, so two shards
    /// agreeing on every hash from tick 0 hold identical rings by
    /// construction. That is `Pieces::cols`' argument (*"Derived, never
    /// hashed"*) and the event ring's, and it is why hashing this would be
    /// adding a second name for a fact the hash already carries.
    ///
    /// Not saved either, on `worldsave.rs`'s arrows-in-flight precedent —
    /// but unlike `cols` it is **not reconstructible at load**, so what
    /// keeps wall 5 whole is `Rewind::pose_at`'s fallback to the live body
    /// on a stamp that is not the tick asked for. Read that module's header
    /// before touching it; the fallback looks like a rough edge and is the
    /// design.
    ///
    /// **Read by `combat::strike` since slice 4** of
    /// `findings/lagcomp-design-20260818.md` §7 — the melee target scan
    /// resolves against `pose_at` at the tick's granted `favour` — and by
    /// **`ranged::hitscan` since the gun's slice**, which closes the
    /// asymmetry the line here used to describe: for one pass melee
    /// rewound and the firearm did not, so the only fight decided by ping
    /// was the ranged one, where lead error is largest.
    ///
    /// `ranged::step` still resolves against present-tick bodies and that
    /// is now a **refusal with a type behind it** (`ranged::Pose::Live`),
    /// not an omission: an arrow in the store was launched on an earlier
    /// tick. Its *launch* aim is the one question left and it is in
    /// `DECISIONS.md` §open rather than in a findings note nobody re-reads.
    pub rewind: crate::rewind::Rewind,
    /// Authored world containers a player has opened — sim state, hashed
    /// (`worldcont.rs`). Boxed inside, for `backpacks`' reason: 64 records
    /// of `INV_SLOTS` stacks is ~8.7 kB of fixed capacity on a stack-built
    /// `World`. Nothing here allocates in the tick, and nothing here runs
    /// in the tick at all — a world container is touched only by the verb
    /// that opens it and the move that empties it.
    pub world_conts: crate::worldcont::WorldConts,
    /// Loose stacks on the ground (`grounditem.rs`: what a smashed barrel
    /// leaves behind). Sim state, hashed and saved, and — like
    /// `world_conts` — it costs the tick nothing but one bounded expiry
    /// sweep over the live entries.
    pub ground_items: crate::grounditem::GroundItems,
    /// Every living plant (`farm.rs`). Sim state, hashed and saved.
    pub farm: crate::farm::Farm,
    /// Upkeep/decay sweep cursors (deploy.rs) — sim state, hashed.
    pub sweep_piece: u32,
    pub sweep_deploy: u32,
    /// Standing-support sweep cursor (build.rs `support_sweep`) — sim
    /// state, hashed. The backstop behind `MAX_COLLAPSE_PIECES`: a
    /// cascade capped mid-fall leaves pieces standing on nothing, and this
    /// cursor is what finds them on a later tick.
    pub sweep_support: u32,
    /// How many sleeping bodies this world has evicted to free a slot
    /// (`Command::Evict`). Wall 4 asks every cap for a stated overflow
    /// policy, and a policy nobody can measure is the mood the walls list
    /// warns about — this is the number that says whether "evict the
    /// longest-asleep" ever fires in practice or is dead code guarding an
    /// unreachable case.
    ///
    /// Hashed, though it drives nothing. An eviction is the one sim event
    /// whose evidence is an *absence*: the body is simply not in the player
    /// scan any more, and two shards that evicted different bodies at
    /// different ticks would still hash the survivors identically for as
    /// long as the two victims were standing still. The counter is what
    /// makes that divergence loud on the tick it happens.
    pub evictions: u64,
    /// The admin's say over the sky and the day clock (`weather::Env`):
    /// a forced preset and a clock offset. Sim state — hashed, saved, and
    /// broadcast when it changes. `Default` is the schedule untouched.
    pub env: crate::weather::Env,
    /// Sparse harvested/damaged slot records (TERRAIN.md §2).
    pub slot_lives: SlotLives,
    /// Memo of `terrain::scatter` behind the occupant collision query
    /// (occupy.rs). **Not sim state and deliberately not hashed** — a memo of
    /// a pure function, where which lines happen to be resident changes only
    /// how long an answer took, never the answer. Boxed for the reason
    /// `backpacks` is: `World` is built on the stack and this is 24 kB of
    /// fixed capacity. One allocation at construction, none in the tick.
    pub slot_cache: Box<crate::occupy::SlotCache>,
    /// Player id → slot, the hint in front of `slot_of`'s scan. Derived,
    /// never hashed or saved, boxed for `slot_cache`'s reason.
    slot_hint: Box<SlotHint>,
    /// Every arrow in the air (ranged.rs). Boxed for `slot_cache`'s
    /// reason — `World` is built on the stack and this is fixed capacity
    /// that only grows with `MAX_ARROWS`. One allocation at construction,
    /// none in the tick.
    pub arrows: Box<ranged::Arrows>,
    /// Firearm rounds in flight (`bullet.rs`). Hashed, not saved — the
    /// arrows' rule: a restart drops a fraction of a second of flight.
    pub bullets: crate::bullet::Bullets,
    /// Arrows that have landed and can be taken back — sim state, hashed
    /// and **saved**, which is the pair's whole distinction (`spent.rs`).
    /// One field up is a trajectory between two ticks and `worldsave.rs`
    /// drops it on purpose; this is an item lying on a hillside, and
    /// dropping it across a restart would delete ammunition a player
    /// earned. Boxed for `slot_cache`'s reason.
    pub spent: Box<crate::spent::SpentArrows>,
    /// This tick's outbound events; cleared at tick start.
    pub events: EventQueue,
    /// This tick's trust rows (`trust.rs`), cleared at tick start beside
    /// `events` and sized so that no tick can overflow it. Derived output:
    /// not hashed, not saved, drained by the shard after every tick.
    pub trust: TrustLedger,
    /// Hash stamped every `STATE_HASH_INTERVAL` ticks (0 until the first).
    pub last_hash: u64,
    /// Dev-only fixed spawn override in meters (DECISIONS.md §open). None
    /// (the default) is the shipping behavior: scattered `spawn_pos`. Set
    /// only from `shard.toml dev_spawn` — it exists so a test can put two
    /// clients inside AOI range on demand. Config, not state: it is world
    /// construction input like `seed`, so it stays out of `state_hash`;
    /// when the WAL file format lands, it pins into the header beside the
    /// seed so replays reproduce the spawns they were played under.
    pub dev_spawn: Option<(f32, f32)>,
    /// This wipe's blight salt (`blight.rs`): drawn by the server for each
    /// new world like `arc.salt`, but public — it only says where this
    /// wipe's outbreaks erupt, and every client draws them from it. 0 until
    /// the server draws one.
    pub blight_salt: u32,
    /// The outbreaks that salt draws ([`crate::blight::Plan`]): derived,
    /// rebuilt by [`World::set_blight_salt`], never saved or hashed.
    pub blight: crate::blight::Plan,
    /// The wheel's stakes this round and the slot machines' spins
    /// (`casino.rs`) — sim state, hashed while any is held, never saved.
    /// Boxed for `mobs`' stack reason.
    pub casino: Box<crate::casino::Casino>,
}

impl World {
    pub fn new(seed: u64) -> Self {
        Self::with_haven(seed, terrain::haven(seed))
    }

    /// [`World::new`] with the seed's haven already solved: `terrain::haven`
    /// is a pure function of the seed that costs most of a second, and a
    /// process building many worlds of one seed (a breeding run, the arena's
    /// bouts) solves it once. `haven` must be `terrain::haven(seed)`.
    pub fn with_haven(seed: u64, haven: terrain::Haven) -> Self {
        let blight = crate::blight::Plan::new(seed, 0, &haven);
        Self {
            seed,
            tick: 0,
            players: crate::boxed_array(Player::default()),
            scatter: ScatterTable::alpha_default(),
            mob: mob::MobContent::EMPTY,
            nets: Box::default(),
            heli_def: crate::heli::HeliDef::INERT,
            heli: crate::heli::Heli::default(),
            beacon_def: crate::beacon::BeaconDef::INERT,
            beacons: crate::beacon::Beacons::default(),
            escorts: Default::default(),
            sentry_def: crate::sentry::SentryDef::INERT,
            sentries: [crate::sentry::Sentry::default(); crate::sentry::SENTRIES],
            turret_def: crate::turret::TurretDef::INERT,
            power_def: crate::power::PowerContent::EMPTY,
            power: crate::power::Power::new(),
            turrets: [crate::turret::Turret::default(); crate::limits::MAX_TURRETS],
            // After `haven`, because a home is rejected against the two
            // authored sites (mob.rs `home_of`).
            mobs: Box::new(mob::Mobs::new(seed, &haven)),
            nav: Box::new(crate::nav::Nav::new()),
            noises: Box::new(crate::noise::Noises::new()),
            haven,
            gather: GatherContent::EMPTY,
            craft: CraftContent::EMPTY,
            build: BuildContent::EMPTY,
            deploy: DeployContent::EMPTY,
            cook: crate::oven::CookContent::EMPTY,
            research: crate::research::ResearchContent::EMPTY,
            skins: crate::skin::SkinContent::EMPTY,
            vend: crate::vend::VendContent::EMPTY,
            works_def: crate::works::WorksContent::EMPTY,
            works: Box::default(),
            lore_def: crate::lore::LoreContent::EMPTY,
            mech_def: crate::mech::MechContent::EMPTY,
            arc: Box::default(),
            cards: [crate::gather::NO_ITEM; crate::monument::CARD_DOORS],
            card_doors: [0; crate::monument::CARD_DOORS],
            seals: [crate::lab::Seal::default(); crate::limits::MAX_LABS],
            card_door_bits: 0,
            combat: CombatContent::EMPTY,
            backpack: BackpackContent::EMPTY,
            survival: SurvivalContent::EMPTY,
            spawn_kit: inventory::SpawnKit::EMPTY,
            loot: LootContent::EMPTY,
            pieces: Pieces::new(),
            deploys: Deploys::new(),
            charges: crate::charge::Charges::new(),
            fires: crate::fire::Fires::new(),
            backpacks: Box::new(Backpacks::new()),
            rewind: crate::rewind::Rewind::new(),
            world_conts: crate::worldcont::WorldConts::new(),
            ground_items: crate::grounditem::GroundItems::new(),
            farm: crate::farm::Farm::new(),
            sweep_piece: 0,
            sweep_deploy: 0,
            sweep_support: 0,
            evictions: 0,
            env: crate::weather::Env::default(),
            slot_lives: SlotLives::new(),
            slot_cache: Box::new(crate::occupy::SlotCache::shard()),
            slot_hint: Box::new(SlotHint::EMPTY),
            arrows: Box::new(ranged::Arrows::new()),
            bullets: crate::bullet::Bullets::new(),
            spent: Box::new(crate::spent::SpentArrows::new()),
            events: EventQueue::default(),
            trust: TrustLedger::new(),
            last_hash: 0,
            dev_spawn: None,
            blight_salt: 0,
            blight,
            casino: Box::default(),
        }
    }

    /// The beach spawn ring (TERRAIN.md §1 stage 6 — **beach** is the spawn
    /// zone; DESIGN.md §2 — "spawn naked on a beach of a seeded island").
    ///
    /// One candidate = one hashed bearing off the island center, then a
    /// bisection along that ray for the shoreline crossing at
    /// `SPAWN_TARGET_H`. The crossing lands in the beach band by
    /// construction, and the beach band sits *below* the forest band, so a
    /// spawn there is clear of trees structurally — not by rejection-
    /// sampling a forest, which is what the placeholder did and why fresh
    /// spawns stood inside scatter.
    ///
    /// What still gets rejected is local: a cliff shore (slope), and the
    /// beach's own scatter — barrels wash up, bushes and rocks sit there
    /// (TERRAIN.md §1's beach row), and a neighbouring cell one metre
    /// uphill is already meadow or forest and may hold a tree.
    ///
    /// Bounded and allocation-free: at most `SPAWN_CANDIDATES` bearings,
    /// each a fixed `SPAWN_BISECT_ITERS` halvings and a fixed 3×3 scatter
    /// scan. Two documented fallbacks, both gated as unreachable by
    /// `spawn_ring_lands_on_a_clear_beach`: the first merely-walkable shore
    /// point if every candidate's ground is occupied, and the island center
    /// if no bearing brackets a shore at all.
    pub fn spawn_pos(&self, id: u32) -> (f32, f32) {
        self.spawn_pos_n(id, 0)
    }

    /// The spawn ring at generation `gen` — `gen` 0 is the join, and each
    /// death walks it forward one. The generation shifts which candidate
    /// bearings are drawn (`gen · SPAWN_CANDIDATES` further along the same
    /// hashed sequence), so waking up after a death is a different beach
    /// without a second selector, a second constant, or a second ring.
    pub fn spawn_pos_n(&self, id: u32, gen: u32) -> (f32, f32) {
        if let Some(p) = self.dev_spawn {
            return p;
        }
        let c = terrain::ISLAND_SIZE * 0.5;
        let base = (gen as i32).wrapping_mul(SPAWN_CANDIDATES);
        let mut relaxed: Option<(f32, f32)> = None;
        let mut attempt = 0i32;
        while attempt < SPAWN_CANDIDATES {
            let h = cell_hash(self.seed, id as i32, base.wrapping_add(attempt), CH_SPAWN);
            attempt += 1;
            // Index the 256-entry yaw LUT: a bearing, no trig (wall 1).
            // `yaw_dir` indexes by the high byte, so shift the draw up.
            let (dx, dz) = yaw_dir(((h & 0xFF) as u16) << 8);

            // Bracket the crossing, or this bearing has no shore in range:
            // inland must be above the target and the outer radius below it.
            let mut lo = SPAWN_RAY_INNER;
            let mut hi = SPAWN_RAY_OUTER;
            if terrain::height(self.seed, c + dx * lo, c + dz * lo) <= SPAWN_TARGET_H
                || terrain::height(self.seed, c + dx * hi, c + dz * hi) > SPAWN_TARGET_H
            {
                continue;
            }
            let mut i = 0i32;
            while i < SPAWN_BISECT_ITERS {
                let mid = (lo + hi) * 0.5;
                if terrain::height(self.seed, c + dx * mid, c + dz * mid) > SPAWN_TARGET_H {
                    lo = mid;
                } else {
                    hi = mid;
                }
                i += 1;
            }

            // `lo` is the landward side of the crossing: above the target,
            // within a bisection width of it. A gentle shore therefore
            // lands just inside the beach band; a cliff shore overshoots
            // it, and the slope check is what refuses that.
            let x = c + dx * lo;
            let z = c + dz * lo;
            let hy = terrain::height(self.seed, x, z);
            if hy >= terrain::BEACH_MAX_H || terrain::slope(self.seed, x, z) >= SPAWN_MAX_SLOPE {
                continue;
            }
            // Nobody wakes up in the Verdigris: where it reaches the sea,
            // that stretch of beach is not a spawn.
            if terrain::fel(self.seed, x, z) > 0.0 {
                continue;
            }
            // Nor naked in the snow: the arctic's beaches are a walk away,
            // not a wake (snowcaps v0).
            if terrain::arctic(self.seed, x, z) >= terrain::COLD_BIOME_AT {
                continue;
            }
            if relaxed.is_none() {
                relaxed = Some((x, z));
            }
            if self.scatter_clear(x, z) {
                return (x, z);
            }
        }
        relaxed.unwrap_or((c, c))
    }

    /// True if no scatter slot stands within `SPAWN_CLEAR_M` of (x, z).
    ///
    /// Scans the 3×3 cell block around the point, which is conservative
    /// for any clearance under 9 m: a slot two cells out has its center at
    /// least 2·`CELL_SIZE` = 16 m from this cell's center, the point sits
    /// at most half a cell (4 m) from that center, and jitter moves a slot
    /// at most 3 m — so 16 − 4 − 3 = 9 m of unavoidable distance.
    fn scatter_clear(&self, x: f32, z: f32) -> bool {
        // The rock formations and the landmarks are not scatter, and a beach
        // boulder is exactly where a spawn ring lands.
        if crate::boulder::covers(self.seed, &self.haven, x, z, SPAWN_CLEAR_M)
            || crate::landmark::at(&self.haven.marks, x, z, SPAWN_CLEAR_M).is_some()
        {
            return false;
        }
        let cx = floor_i32(x / terrain::CELL_SIZE);
        let cz = floor_i32(z / terrain::CELL_SIZE);
        let mut ox = -1i32;
        while ox <= 1 {
            let mut oz = -1i32;
            while oz <= 1 {
                let s = terrain::scatter(self.seed, &self.scatter, &self.haven, cx + ox, cz + oz);
                oz += 1;
                if s.occupant == terrain::Occupant::None {
                    continue;
                }
                let sx = s.x - x;
                let sz = s.z - z;
                if sx * sx + sz * sz < SPAWN_CLEAR_M * SPAWN_CLEAR_M {
                    return false;
                }
            }
            ox += 1;
        }
        true
    }

    /// The slot holding player `id`. Every command and every hit asks this,
    /// so it probes [`SlotHint`] first; a row is believed only if that slot
    /// still holds the id, and anything else (a stale row, a test that wrote
    /// `players` directly) falls through to the scan, so the answer is the
    /// scan's either way.
    fn slot_of(&self, id: u32) -> Option<usize> {
        if let Some(s) = self.slot_hint.get(id) {
            if self.players[s].active && self.players[s].id == id {
                return Some(s);
            }
        }
        self.players.iter().position(|p| p.active && p.id == id)
    }

    /// [`Self::slot_of`] for the server, which asks it per client and per
    /// event every tick: the slot holding player `id` — awake, asleep, down
    /// or a corpse — or `None`. `0` and an animal's or a structure's id
    /// (`MOB_ID_TAG` set) are never a player's and would miss the hint into
    /// the full scan, so they answer at once. A pure read: the hint is the
    /// tick's, and nothing here writes it.
    pub fn player_slot(&self, id: u32) -> Option<usize> {
        if id == 0 || id & crate::limits::MOB_ID_TAG != 0 {
            return None;
        }
        self.slot_of(id)
    }

    /// The slot of a player who is **standing**. A corpse keeps its slot
    /// while the death screen waits on it, so every verb that acts on the
    /// world resolves through this instead of `slot_of` — otherwise a body
    /// on the death screen could still craft, build, feed a hearth, lock a
    /// door and drink, which is a dead player playing the game.
    ///
    /// Three commands deliberately use `slot_of` instead: `Respawn`, which
    /// only a corpse may send, `Input`, which is the client's own frame
    /// and keeps flowing so prediction and the server agree about a body
    /// that is standing still (the tick zeroes what it acts on), and
    /// `SkinsOwned`, which is a fact about the person and not the body.
    pub fn live_slot_of(&self, id: u32) -> Option<usize> {
        self.slot_of(id)
            .filter(|&s| !self.players[s].dead && !self.players[s].wounded)
    }

    /// The slot of a player who is **conscious** — standing or down, but
    /// not a corpse. What a downed body may still do is the reference's
    /// short list (`reference/WOUNDED.md` §2.3): move slowly, look, and
    /// work a door. `Command::Use` resolves through this so a crawler can
    /// reach the door of their own base; everything that spends a hand
    /// stays on `live_slot_of`.
    pub fn awake_slot_of(&self, id: u32) -> Option<usize> {
        self.slot_of(id).filter(|&s| !self.players[s].dead)
    }

    /// Was this player online — [`PRESENCE_AWAKE`], [`PRESENCE_ASLEEP`] or
    /// [`PRESENCE_GONE`] (`EV_TRUST`'s low byte).
    ///
    /// The linear scan is `slot_of`'s, and deliberately not a smarter
    /// lookup: a player id is minted `generation << 10 | slot` by the
    /// **server**, and sim-core does not know that — deriving a slot from
    /// an id here would be this crate learning a convention it is not
    /// allowed to depend on, and it would be silently wrong the first time
    /// the minter changes. `MAX_PLAYERS` compares on a door press is
    /// bounded work in a tick that already did a reach check.
    ///
    /// A corpse reads awake on purpose: the death screen is a player
    /// watching, and the question this answers is whether the act had a
    /// witness.
    pub fn presence_of(&self, id: u32) -> u8 {
        match self.players.iter().find(|p| p.active && p.id == id) {
            None => PRESENCE_GONE,
            Some(p) if p.sleeping => PRESENCE_ASLEEP,
            Some(_) => PRESENCE_AWAKE,
        }
    }

    /// Push one `EV_TRUST` row: `actor` exercised `verb` against a record
    /// `counterparty` owns, and this is whether they were there to see it.
    ///
    /// **The one place the "is this a counterparty at all" rule lives**,
    /// so the four emit sites cannot disagree about it. Three ids are not
    /// counterparties and each is silent for its own reason:
    ///
    /// - `0` — nobody placed it. Every deployable in the world today comes
    ///   from a player (`NOW.md` §4b), so this is the authored-site case
    ///   arriving early rather than a live path; it is here because the
    ///   record must not gain a row whose subject is the number zero the
    ///   day one lands.
    /// - `actor` — your own door, your own hearth, your own box. A verb on
    ///   your own thing creates no trust relationship, and logging it would
    ///   bury the rows that are the measurement under the rows that are
    ///   ordinary play.
    /// - a `mob::mob_id` — a corpse bag carries the dead animal's tagged
    ///   id where a player's would be (`EV_BAG_DROPPED`). A boar is not a
    ///   counterparty, and without this check every skinned carcass would
    ///   log one against a player number that does not exist.
    ///
    /// **It spends the command's `seat`**, which is what bounds the trust
    /// ring (`trust.rs`): a seat is moved in by value, so a second call for
    /// one command does not compile. A silent return drops the seat unspent.
    ///
    /// One row, two rings, built once: the event is packed *from* the row,
    /// so the lossy announcement and the record cannot disagree.
    /// A butchering swing that reached a carcass (`melee::Reached::Carcass`):
    /// one cut at the held tool's `[butcher]` rate, then the tool's wear. A
    /// tool at condition zero is no tool, as on a node (`gather::land`).
    fn butcher(
        &mut self,
        i: usize,
        held: u16,
        c: melee::CarcassHit,
        spill: &mut [ItemStack; INV_SLOTS],
    ) {
        let Some(row) = self.mob.butcher_for(held) else {
            return;
        };
        let sel = self.players[i].frame.sel as usize;
        if self.players[i].inv[sel].cond == 0 && self.gather.cond_max_of(held) > 0 {
            self.events.push(
                EV_GATHER_REFUSED,
                self.players[i].id,
                ((held as u32) << 16) | gather::REFUSE_G_BROKEN,
                0,
            );
            return;
        }
        // What the body was born holding, and only that, is cut at the
        // blade's rate: the species' rows and a site guard's, or a player
        // corpse's share. A carrier's load is never cut. The move verb keeps a carcass take-only; this is
        // the second lock on the same door.
        let Some(owner) = self.backpacks.entries().get(c.bag).map(|b| b.owner) else {
            return;
        };
        let (mc, bc) = (&self.mob, &self.backpack);
        let grown = |item: u16| {
            let born = |r: &ItemStack| r.item == item && r.count > 0 && r.item != NO_ITEM;
            if owner == crate::backpack::CORPSE_OWNER {
                return bc.body.iter().any(born);
            }
            let Some(slot) = crate::mob::slot_of_id(owner) else {
                return false;
            };
            // A carrier's rows are its convoy load, not meat: a blade at
            // 150% on them made killing a column pay better than seeing it
            // in. The load is taken by hand, at face value.
            if crate::mob::is_carrier_slot(slot) {
                return false;
            }
            let guard: &[ItemStack] = if crate::mob::guard_site_of(slot).is_some() {
                &mc.guard_loot
            } else {
                &[]
            };
            let def = mc.def(crate::mob::kind_of(slot));
            def.loot.iter().chain(guard).any(born)
        };
        let cut = self.backpacks.butcher(
            c.bag,
            &self.gather,
            row.pct,
            grown,
            &mut self.players[i],
            spill,
            &mut self.events,
        );
        if cut && row.wear > 0 {
            let s = &mut self.players[i].inv[sel];
            s.cond = s.cond.saturating_sub(row.wear);
        }
    }

    /// One landed blow's wear on the weapon that dealt it — the melee row's
    /// `condition_loss` (`CombatContent::wear_of`; the torch's, NOW §0tl 3).
    /// Called by the three arms whose blow did something: a body hit, an
    /// animal hit, a built thing chipped. A whiff, a scuff in the dirt and
    /// a refused swing wear nothing, `gather::land`'s rule and its reason (a
    /// `SUB_INV` diff on every empty swing), and a node hit is the node's
    /// own `(tool, node)` wear, so no blow is billed twice.
    ///
    /// `held` is the swing's read of the selected slot and is checked
    /// again: an item with no condition (`cond_max_of == 0`) has a `cond`
    /// that may mean something else (the research paper's target), so it
    /// is never touched. `saturating_sub` for the node's reason: the last
    /// point is spent, never owed.
    fn wear_weapon(&mut self, i: usize, held: u16) {
        let wear = self.combat.wear_of(held);
        if wear == 0 || self.gather.cond_max_of(held) == 0 {
            return;
        }
        let sel = self.players[i].frame.sel as usize;
        let s = &mut self.players[i].inv[sel];
        if s.count > 0 && s.item == held {
            s.cond = s.cond.saturating_sub(wear);
        }
    }

    fn log_trust(&mut self, seat: TrustSeat, actor: u32, counterparty: u32, verb: u8) {
        // The tag covers every body and crate that is nobody's: an animal, a
        // corpse, the supply drop.
        if counterparty == 0
            || counterparty == actor
            || counterparty & crate::limits::MOB_ID_TAG != 0
        {
            return;
        }
        let row = TrustRow {
            actor,
            counterparty,
            verb,
            presence: self.presence_of(counterparty),
        };
        self.events
            .push(EV_TRUST, row.actor, row.counterparty, row.packed());
        self.trust.push(seat, row);
    }

    /// One slot of whichever container `kind` names, by value. `ci` is the
    /// resolved ground-container index and is only read when the kind is a
    /// ground container — the caller has already proved it resolves.
    ///
    /// **`pub` because it is the only answer to "what is in slot `s` of
    /// this kind", and a second answer is a shipped defect.** It was
    /// private until 2026-08-14, so the server's per-tick container drip
    /// could not call it and re-implemented the dispatch as a two-way
    /// `if kind == CONT_BAG { backpacks } else { deploys }`
    /// (`server/core.rs`). That was correct for the two kinds alive when
    /// it was written and silently wrong the moment a third landed:
    /// `CONT_WORLD` fell through the `else` and read `deploys.box_slot`
    /// with a `world_conts` index — an index that is always in range
    /// (`MAX_WORLD_CONTS` 64 < 1 024 deploys) and therefore never panics,
    /// so opening the pad's crate drew a *deploy box's* contents with
    /// every gate green. The kinds are wire `u8` constants, so no
    /// exhaustive `match` can be made to catch the next one; the only
    /// structural defence is that there is one function, and it is this
    /// one. Call it — do not re-derive it.
    pub fn cont_slot(&self, slot: usize, kind: u8, s: u8, ci: usize) -> ItemStack {
        match kind {
            inventory::CONT_BAG => self.backpacks.slot(ci, s as usize),
            inventory::CONT_BOX => self.deploys.box_slot(ci, s as usize),
            inventory::CONT_WORLD => self.world_conts.slot(ci, s as usize),
            // Armor v1. This arm is exactly the defect the paragraph above
            // describes, caught before it shipped rather than after: the
            // `_` fallback is `inv`, so a `CONT_WEAR` reaching it would
            // read and write the *inventory* array under a wear address —
            // in range, never a panic, green everywhere, and the helmet
            // you dragged onto your head would land in backpack slot 0.
            // The wrong store here is a *plausible* store, which is what
            // makes it worse than the `CONT_WORLD` case above it.
            // `container_wire`'s wear test is the mutant proof.
            inventory::CONT_WEAR => self.players[slot].worn[s as usize],
            // A sleeper's pack: `ci` is the sleeper's slot, not the looter's.
            inventory::CONT_BODY => self.players[ci].inv[s as usize],
            _ => self.players[slot].inv[s as usize],
        }
    }

    /// The mirror of `cont_slot`, and the only place a move writes.
    fn set_cont_slot(&mut self, slot: usize, kind: u8, s: u8, ci: usize, v: ItemStack) {
        match kind {
            inventory::CONT_BAG => self.backpacks.set_slot(ci, s as usize, v),
            inventory::CONT_BOX => self.deploys.set_box_slot(ci, s as usize, v),
            // The one kind whose write needs the clock: emptying the last
            // stack arms the refill timer, and the jitter is the barrel's
            // own so a crate and a barrel come back on one schedule
            // (`gather::RESPAWN_*`, DECISIONS.md §open "node/barrel
            // respawn 20–45 min" — reused, not re-spoken).
            inventory::CONT_WORLD => {
                let c = self.world_conts.entries()[ci];
                let refill = crate::worldcont::refill_ticks(
                    gather::respawn_seed(self.seed, self.arc.salt),
                    c.cx,
                    c.cz,
                    self.tick,
                );
                self.world_conts
                    .set_slot(ci, s as usize, v, self.tick, refill);
            }
            inventory::CONT_WEAR => self.players[slot].worn[s as usize] = v,
            inventory::CONT_BODY => self.players[ci].inv[s as usize] = v,
            _ => self.players[slot].inv[s as usize] = v,
        }
    }

    /// The slot of the sleeper `id` that `looter` may take from right now
    /// ([`inventory::CONT_BODY`]): asleep and alive, somebody else, and in
    /// the bag's reach (`backpack::LOOT_REACH_M`, planar). `None` otherwise,
    /// which is `REFUSE_M_NO_CONTAINER` to the move verb and a closed panel
    /// to the server's drip.
    pub fn body_loot_index(&self, id: u32, looter: usize) -> Option<usize> {
        let i = self.sleeper_slot(id)?;
        let (v, p) = (&self.players[i], self.players.get(looter)?);
        if i == looter || v.dead || v.hp == 0 {
            return None;
        }
        let dx = (v.body.qx - p.body.qx) as f32 * POS_XZ_Q;
        let dz = (v.body.qz - p.body.qz) as f32 * POS_XZ_Q;
        let r = crate::backpack::LOOT_REACH_M;
        let cols = self.pieces.cols();
        let at = crate::reach::Target::lying(
            self.seed,
            &self.haven,
            cols,
            (v.body.qx, v.body.qy, v.body.qz),
        );
        (dx * dx + dz * dz <= r * r
            && crate::reach::clear(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                p,
                at,
            ))
        .then_some(i)
    }

    /// The eye and the feet the player in `slot` reaches from (`reach.rs`).
    fn hand(&self, slot: usize) -> ((f32, f32, f32), f32) {
        let p = &self.players[slot];
        (crate::reach::eye(p), crate::reach::feet_y(p))
    }

    /// Whether the player in `slot` sees the door (or locked box) at `addr`
    /// on their own storey (`reach::clear_door`). The planar reach is the
    /// verb's own.
    fn door_seen(&self, slot: usize, addr: (u16, u16, u8, u8)) -> bool {
        let (eye, feet) = self.hand(slot);
        crate::reach::clear_door(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            self.card_door_bits,
            &self.deploy,
            &self.deploys,
            addr,
            eye,
            feet,
        )
    }

    /// Whether the player in `slot` sees the hearth on `(cx, cz, level)` on
    /// their own storey (`reach::clear_door`, a body deployable aimed at its
    /// middle): the feed, the take and the crew ops are worked where the
    /// cupboard is, never through its room's wall or floor — a stranger at a
    /// sealed base's wall joined a bare hearth inside it that way. True when
    /// no hearth stands there: the verb's own refusal names that.
    fn hearth_seen(&self, slot: usize, cx: u16, cz: u16, level: u8) -> bool {
        match self
            .deploys
            .hearths()
            .iter()
            .find(|h| h.cx == cx && h.cz == cz && h.level == level)
        {
            Some(h) => self.door_seen(slot, (cx, cz, level, h.loc)),
            None => true,
        }
    }

    /// Whether the player in `slot` may put deployable `row` down where a
    /// `PlaceDeploy` names it: in plain sight (the thing as it would stand,
    /// or the door or box a lock bolts onto), claimed ground or not — Rust's
    /// rule. A base with no hearth yet is nobody's claim, and a hand outside
    /// its walls dropped a cupboard (the claim over the whole building) or a
    /// bag (a respawn inside) through them. Nor does a claim stand in for
    /// sight: a claim is any hearth's whose base reaches within the cushion,
    /// so a raider's own hearth on a foundation beside a hearthless base
    /// claimed that base for them, and a bag, box or lock then went in
    /// through its wall. A builder furnishes from inside. True for a request
    /// `place_deploy` refuses on its own terms.
    fn deploy_seen(
        &self,
        slot: usize,
        row: u16,
        at: (u16, u16, u8, u8),
        pose: crate::footprint::Pose,
    ) -> bool {
        let (cx, cz, level, loc) = at;
        let Some(def) = self.deploy.defs[..self.deploy.def_count as usize].get(row as usize) else {
            return true;
        };
        let cols = self.pieces.cols();
        // A spot `place_deploy` refuses anyway keeps its own reason: a body
        // pushed into a wall is "no room", not "out of sight".
        let body = matches!(
            def.placement,
            deploy::PLACE_GROUND | deploy::PLACE_FOUNDATION | deploy::PLACE_ANY
        );
        if body
            && deploy::body_site(
                self.seed,
                &self.haven,
                cols,
                self.deploys.entries(),
                &self.deploy,
                def.placement,
                def.arch,
                cx,
                cz,
                level,
                pose,
            )
            .is_err()
        {
            return true;
        }
        let (rec, arch) = if def.placement == deploy::PLACE_DOOR {
            let Some(host) = self.deploys.find(cx, cz, level, loc) else {
                return true;
            };
            let Some(hd) = self.deploy.defs.get(host.row as usize) else {
                return true;
            };
            (*host, hd.arch)
        } else {
            let rec = deploy::DeployRec {
                cx,
                cz,
                level,
                loc,
                pose,
                row: row as u8,
                ..deploy::DeployRec::default()
            };
            (rec, def.arch)
        };
        let (eye, feet) = self.hand(slot);
        // The line alone, no storey rule: a door hung on the doorway a storey
        // up from the ground is honest building; a wall or a floor in the way
        // is what a placement must not pass.
        let t = crate::reach::Target {
            storey: false,
            ..crate::reach::Target::deploy(self.seed, &self.haven, cols, &rec, arch, (eye.0, eye.2))
        };
        crate::reach::clear_from(
            self.seed,
            &self.haven,
            cols,
            self.card_door_bits,
            eye,
            feet,
            t,
        )
    }

    /// Whether the player in `slot` sees what a charge would be planted on
    /// (`reach.rs`): a deployable on the line alone (no storey rule), a piece when
    /// the first thing built on the line to it is that piece. Planar reach
    /// alone let a raider at the outer wall plant on the cupboard, the box
    /// or the inner wall behind it. True when nothing stands at the address:
    /// `charge::place` names that refusal.
    fn charge_seen(&self, slot: usize, deploy: bool, addr: (u16, u16, u8, u8)) -> bool {
        if let Some(at) = self.seal_named(deploy, addr) {
            let (eye, _) = self.hand(slot);
            return crate::reach::sight(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                eye,
                at.off(crate::lab::SEAL_FACE_M, 1.1),
            );
        }
        if deploy {
            let Some(rec) = self.deploys.find(addr.0, addr.1, addr.2, addr.3) else {
                return true;
            };
            let Some(def) = self.deploy.defs.get(rec.row as usize) else {
                return true;
            };
            let (eye, feet) = self.hand(slot);
            let cols = self.pieces.cols();
            // The line alone, as for a piece (`reach::clear_piece`) and as
            // `deploy_seen` places it: a door or a box a storey up in plain
            // sight is a raider's to reach from the ground; a wall or a floor
            // in the way still refuses.
            let t = crate::reach::Target {
                storey: false,
                ..crate::reach::Target::deploy(
                    self.seed,
                    &self.haven,
                    cols,
                    rec,
                    def.arch,
                    (eye.0, eye.2),
                )
            };
            return crate::reach::clear_from(
                self.seed,
                &self.haven,
                cols,
                self.card_door_bits,
                eye,
                feet,
                t,
            );
        }
        let Some(i) = self.pieces.find_index(addr.0, addr.1, addr.2, addr.3) else {
            return true;
        };
        let (eye, _) = self.hand(slot);
        crate::reach::clear_piece(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            self.card_door_bits,
            &self.build,
            &self.pieces,
            i,
            eye,
        )
    }

    /// Whether the player in `slot` reaches entry `i` of the box store — a
    /// box, an oven, a research table: the planar `BUILD_REACH_M`, then the
    /// same storey and nothing built in the way (`reach.rs`). The move verb
    /// and the server's container view ask exactly this.
    pub fn box_reachable(&self, i: usize, slot: usize) -> bool {
        let Some(p) = self.players.get(slot) else {
            return false;
        };
        self.deploys.box_in_reach(i, p)
            && crate::reach::clear_box(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                &self.deploy,
                &self.deploys,
                i,
                crate::reach::eye(p),
                crate::reach::feet_y(p),
            )
    }

    /// [`Self::box_reachable`] for bag `i`.
    pub fn bag_reachable(&self, i: usize, slot: usize) -> bool {
        let (Some(p), Some(b)) = (self.players.get(slot), self.backpacks.entries().get(i)) else {
            return false;
        };
        let at = crate::reach::Target::lying(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            (b.qx, b.qy, b.qz),
        );
        self.backpacks.in_reach(i, p)
            && crate::reach::clear(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                p,
                at,
            )
    }

    /// [`Self::box_reachable`] for loose stack `i`.
    pub fn ground_item_reachable(&self, i: usize, slot: usize) -> bool {
        let (Some(p), Some(g)) = (self.players.get(slot), self.ground_items.entries().get(i))
        else {
            return false;
        };
        let at = crate::reach::Target::stack(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            self.card_door_bits,
            g,
        );
        self.ground_items.in_reach(i, p)
            && crate::reach::clear(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                p,
                at,
            )
    }

    /// [`Self::box_reachable`] for plant `i` (`farm.rs`): the eye within
    /// `gather::PICK_REACH_M` of the nearest point of its pick cylinder, and
    /// then a bed plant's planter in reach, or a ground plant in plain sight.
    pub fn plant_reachable(&self, i: usize, slot: usize) -> bool {
        let (Some(p), Some(rec)) = (self.players.get(slot), self.farm.entries().get(i)) else {
            return false;
        };
        let look = self.cook.farm.crop(rec.crop).map_or(0, |c| c.look);
        if !crate::farm::in_pick_reach(look, rec.stage, rec.pos(), crate::reach::eye(p)) {
            return false;
        }
        if rec.host == crate::farm::HOST_GROUND {
            let at = crate::reach::Target::lying(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                (rec.qx, rec.qy, rec.qz),
            );
            crate::reach::clear(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                p,
                at,
            )
        } else {
            // A bed's planter, not whatever box took its address after a
            // raid or decay: that plant is stale until self-heal uproots it.
            self.deploys
                .box_index(rec.host)
                .filter(|&b| self.deploys.oven_states()[b].arch == deploy::ARCH_PLANTER)
                .is_some_and(|b| self.box_reachable(b, slot))
        }
    }

    /// `Command::Plant`'s body: a bed spot in a planter in reach, or the
    /// open ground at `q` when `host` is `farm::HOST_GROUND`.
    fn plant(
        &mut self,
        slot: usize,
        inv_slot: u8,
        host: u32,
        spot: u8,
        q: (i32, i32),
    ) -> Result<(), u32> {
        if host == crate::farm::HOST_GROUND {
            return self.plant_ground(slot, inv_slot, q);
        }
        let Some(b) = self
            .deploys
            .box_index(host)
            .filter(|&b| self.deploys.oven_states()[b].arch == deploy::ARCH_PLANTER)
        else {
            return Err(deploy::REFUSE_D_SPOT);
        };
        if !self.box_reachable(b, slot) {
            return Err(deploy::REFUSE_D_REACH);
        }
        let rec = self.deploys.boxes()[b];
        // The floor the planter is drawn, collides and is reached at, so
        // the soil a plant roots in is the bed's (on bare ground the lowest
        // terrain under it, not the column's band).
        let feet = deploy::box_base_y(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            &rec,
            deploy::ARCH_PLANTER,
        );
        let secret = self.secret_seed();
        crate::farm::plant_bed(
            &self.cook.farm,
            self.seed,
            secret,
            self.tick,
            &mut self.farm,
            &rec,
            feet,
            &mut self.players[slot],
            inv_slot as usize,
            spot,
            &mut self.events,
        )
        .map(|_| ())
    }

    /// `Command::Plant` on the open ground (`farm::ground_ok`): a seed in the
    /// named slot, the soil point within a hand's reach of the eye and in
    /// plain sight of it, then the ground, the soil, the spacing and the caps.
    fn plant_ground(&mut self, slot: usize, inv_slot: u8, q: (i32, i32)) -> Result<(), u32> {
        let fc = &self.cook.farm;
        let p = &self.players[slot];
        let stack = p.inv.get(inv_slot as usize).copied().unwrap_or_default();
        if stack.count == 0 || fc.crop_of_item(stack.item).is_none() {
            return Err(deploy::REFUSE_D_PLANT_ITEM);
        }
        let (x, z) = (
            q.0 as f32 * crate::movement::POS_XZ_Q,
            q.1 as f32 * crate::movement::POS_XZ_Q,
        );
        let y = terrain::ground(self.seed, &self.haven, x, z);
        let cols = self.pieces.cols();
        let at = crate::reach::Target::lying(
            self.seed,
            &self.haven,
            cols,
            (q.0, crate::movement::quant_y(y), q.1),
        );
        if !crate::farm::in_sow_reach((x, y, z), crate::reach::eye(p))
            || !crate::reach::clear(self.seed, &self.haven, cols, self.card_door_bits, p, at)
        {
            return Err(deploy::REFUSE_D_REACH);
        }
        // The scatter as the seed draws it (`farm::ground_clear`).
        let mut occ = crate::occupy::Occupants {
            table: &self.scatter,
            haven: &self.haven,
            harvested: &crate::occupy::Pristine,
            cache: &mut self.slot_cache,
            doors: self.card_door_bits,
        };
        let (soil, y) = crate::farm::ground_ok(
            fc,
            self.seed,
            &self.haven,
            &mut occ,
            &self.pieces,
            &self.deploys,
            &self.farm,
            p.id,
            x,
            z,
        )?;
        let secret = self.secret_seed();
        crate::farm::plant_ground(
            &self.cook.farm,
            self.seed,
            secret,
            self.tick,
            &mut self.farm,
            &mut self.players[slot],
            inv_slot as usize,
            q,
            soil,
            y,
            &mut self.events,
        )
        .map(|_| ())
    }

    /// Seeds from eating (Rust's): what eating `item` leaves in the eater's
    /// hand, its row's `leaves_pm` of the time, rolled on the eater and the
    /// tick. Into the pack, sparing the held hotbar slot if the meal emptied
    /// it (so the next click there eats or does nothing, never sows), and
    /// what will not fit in a bag at the feet.
    fn leave_seed(&mut self, slot: usize, item: u16) {
        let Some(def) = self.survival.row(item) else {
            return;
        };
        if def.leaves == NO_ITEM || def.leaves_pm == 0 {
            return;
        }
        let pid = self.players[slot].id;
        let roll = crate::rng::splitmix64(
            crate::rng::cell_hash(self.secret_seed(), pid as i32, 0, crate::farm::CH_LEAVES)
                ^ self.tick,
        ) % 1000;
        if roll >= u64::from(def.leaves_pm) {
            return;
        }
        let mut spill = [ItemStack::default(); INV_SLOTS];
        let held = self.players[slot].frame.sel as usize;
        let added = crate::gather::inv_add_spilling_sparing(
            &mut self.players[slot].inv,
            &mut spill,
            def.leaves,
            1,
            self.gather.stack_max_of(def.leaves),
            0,
            held,
        );
        self.events.push(
            EV_GATHER,
            pid,
            ((def.leaves as u32) << 16) | added as u32,
            (1 - added) as u32,
        );
        self.drain_spill(slot, &mut spill);
    }

    /// `Command::Tend`'s body.
    fn tend(&mut self, slot: usize, plant: u32, act: u8) -> Result<(), u32> {
        let Some(i) = self.farm.index_of_id(plant) else {
            return Err(deploy::REFUSE_D_SPOT);
        };
        if !self.plant_reachable(i, slot) {
            return Err(deploy::REFUSE_D_REACH);
        }
        let mut spill = [ItemStack::default(); INV_SLOTS];
        let r = crate::farm::tend(
            &self.cook.farm,
            &self.gather,
            &mut self.farm,
            &mut self.deploys,
            &mut self.players[slot],
            i,
            act,
            &mut spill,
            &mut self.events,
        );
        self.drain_spill(slot, &mut spill);
        r
    }

    /// [`Self::box_reachable`] for world container `i` — the pad's crate, a
    /// waystation's cache, a ziggurat room's crate: the planar arm
    /// (`WorldConts::in_reach`), then the same storey and nothing in the
    /// way, measured to the floor `open` read off `terrain::scatter`. The
    /// move verb and the server's container view ask exactly this.
    pub fn world_cont_reachable(&self, i: usize, slot: usize) -> bool {
        let (Some(p), Some(c)) = (self.players.get(slot), self.world_conts.entries().get(i)) else {
            return false;
        };
        let o = crate::worldcont::occupant_of(c.table as usize);
        let at = crate::reach::Target::world_cont((c.qx, c.qy, c.qz), o);
        self.world_conts.in_reach(i, p)
            && crate::reach::clear(
                self.seed,
                &self.haven,
                self.pieces.cols(),
                self.card_door_bits,
                p,
                at,
            )
    }

    /// The move verb's one mutating body. Everything it decides is decided
    /// by `inventory.rs`, which cannot write; everything it writes is
    /// below the last `return`, and there are exactly two writes.
    ///
    /// Read the shape rather than the lines: the source and destination
    /// stacks are read out **by value** (`ItemStack` is `Copy`), so the
    /// planner is never handed a reference into a container and the two
    /// sides cannot alias even when both are the same array — which is the
    /// ordinary case, since arranging your own hotbar is `CONT_SELF` to
    /// `CONT_SELF`. That is also why the same-slot ask is refused up front
    /// instead of being allowed to fall through as a no-op: with copies, a
    /// slot moved onto itself would be written twice and the second write
    /// would win, which is a dupe.
    ///
    /// Every exit before the writes announces itself. There is no silent
    /// path and no path that ends the session.
    //
    // (This block sat on `cont_slot` until 2026-08-14 — a doc comment
    // attaches to the item that follows it, and an intervening helper had
    // been added above `move_item` without moving it down.)
    #[allow(clippy::too_many_arguments)]
    fn move_item(
        &mut self,
        seat: TrustSeat,
        slot: usize,
        cont: u32,
        from_kind: u8,
        from_slot: u8,
        to_kind: u8,
        to_slot: u8,
        count: u16,
    ) {
        let pid = self.players[slot].id;
        let addr = inventory::addr(from_kind, from_slot, to_kind, to_slot);

        // 1. Is that an address at all? Kind, both slot indices against
        //    *their own* container's size, and the move-onto-itself case.
        //    Nothing has been read yet.
        if from_kind > inventory::CONT_MAX
            || to_kind > inventory::CONT_MAX
            || from_slot as usize >= inventory::slots_in(from_kind)
            || to_slot as usize >= inventory::slots_in(to_kind)
            || (from_kind == to_kind && from_slot == to_slot)
        {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_SLOT, addr);
            return;
        }

        // 2. Resolve the ground container, if either side names one. The
        //    command carries **one** handle, so at most one side may be a
        //    ground container — two different ones is a destination the
        //    message cannot address, not a rule about what players may do
        //    (`REFUSE_M_NO_CONTAINER`).
        //    "Ground" is `!is_own`, not `!= CONT_SELF`: since armor v1 a
        //    player carries two containers, and a wear slot has no handle
        //    to be named by and nothing to be out of reach of. Spelled the
        //    old way, `CONT_SELF` -> `CONT_WEAR` would have been read as a
        //    move into a ground container, handed whatever handle the
        //    command carried, and refused as `REFUSE_M_NO_CONTAINER`.
        if !inventory::is_own(from_kind) && !inventory::is_own(to_kind) && from_kind != to_kind {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_CONTAINER, addr);
            return;
        }
        let ground = if !inventory::is_own(from_kind) {
            from_kind
        } else {
            to_kind
        };
        // A container that left the world and a container out of arm's
        // reach are separate reasons because they are separate
        // player-facing facts: one means "it is gone", the other "walk
        // back". Both kinds answer them the same way — a bag by id, a box
        // by packed address — which is the whole of what a third kind
        // costs here.
        let cont_idx = match ground {
            inventory::CONT_BAG => {
                let Some(i) = self.backpacks.index_of_id(cont) else {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_CONTAINER, addr);
                    return;
                };
                if !self.bag_reachable(i, slot) {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_REACH, addr);
                    return;
                }
                // No looting in the safe zone: another player's bag there
                // is theirs alone (Rust's rule).
                if !self.backpacks.may_loot(i, pid, &self.haven.town) {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_SAFE, addr);
                    return;
                }
                Some(i)
            }
            inventory::CONT_BOX => {
                let Some(i) = self.deploys.box_index(cont) else {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_CONTAINER, addr);
                    return;
                };
                if !self.box_reachable(i, slot) {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_REACH, addr);
                    return;
                }
                // The lock's question, asked where the box actually opens
                // (locks on boxes, `DOORS.md` §9.8). The move verb IS the
                // box's open path — the container view is a subscription
                // that grants nothing — so this one check gates deposit
                // and withdrawal alike, on both halves of a move. The box
                // stands on the plane (`loc_fits_placement`), so its lock
                // shares `box_key`'s triple plus `LOC_PLANE`; an oven at
                // the same shape of address can carry no lock (`lockable`)
                // and passes as bare. The refusal is the locked door's
                // own, not a move reason: the panel draws server truth and
                // predicted nothing to roll back (`ui/slots.rs`), and
                // *this lock does not know you* is one sentence whichever
                // verb it refused.
                let b = self.deploys.boxes()[i];
                if !self.deploys.lock_passes(b.cx, b.cz, b.level, b.loc, pid) {
                    self.events
                        .push(EV_DEPLOY_REFUSED, pid, deploy::REFUSE_D_OWNER, 0);
                    return;
                }
                // The box's own width: `slots_in` bounds the widest, and a
                // stack in a slot this one does not have would be lost. Both
                // sides, since a move inside the box names two of its slots.
                let width = self.deploys.box_width(i);
                if (from_kind == inventory::CONT_BOX && from_slot as usize >= width)
                    || (to_kind == inventory::CONT_BOX && to_slot as usize >= width)
                {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_SLOT, addr);
                    return;
                }
                // A vending machine's stock and takings, and a turret's
                // rounds, move only for the hands the machine answers to
                // (`turret::spares`): anyone may look at a shop and buy, but
                // nobody the gun would shoot may unload it by hand.
                let arch = self.deploys.oven_states()[i].arch;
                if (arch == deploy::ARCH_VENDING || arch == deploy::ARCH_TURRET)
                    && !crate::shop::may_edit(&self.pieces, &self.deploys, i, pid)
                {
                    self.events
                        .push(EV_DEPLOY_REFUSED, pid, deploy::REFUSE_D_OWNER, 0);
                    return;
                }
                Some(i)
            }
            // A world container resolves by cell key, and — unlike a bag
            // and a box — a handle that resolves to nothing is the
            // *ordinary* case rather than a lost container: it means
            // nobody has opened this crate yet, so no record exists. The
            // move still refuses. `open` is the only path that mints one,
            // because minting is where the loot is rolled, and rolling
            // from inside the move verb would let a client skip the reach
            // and occupant checks that `open` is made of.
            inventory::CONT_WORLD => {
                let Some(i) = self.world_conts.index_of(cont) else {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_CONTAINER, addr);
                    return;
                };
                if !self.world_cont_reachable(i, slot) {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_REACH, addr);
                    return;
                }
                Some(i)
            }
            // A sleeper's pack, by its player id. No looting in THE GATE's
            // safe zone, as for a bag lying there.
            inventory::CONT_BODY => {
                let Some(i) = self.body_loot_index(cont, slot) else {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_CONTAINER, addr);
                    return;
                };
                let b = self.players[i].body;
                if crate::town::safe(
                    &self.haven.town,
                    b.qx as f32 * POS_XZ_Q,
                    b.qz as f32 * POS_XZ_Q,
                ) {
                    self.events
                        .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_SAFE, addr);
                    return;
                }
                Some(i)
            }
            _ => None,
        };
        // Safe past the guard above: `cont_idx` is `Some` whenever either
        // kind is a ground container, and the zero is never indexed
        // otherwise.
        let ci = cont_idx.unwrap_or(0);
        // A research table that is running holds what it holds until the
        // research lands (research table v1, `REFUSE_M_BUSY`) — in or out,
        // whatever the arithmetic would have said, which is why it is asked
        // before anything is planned. `table` is also the next check's
        // question, so it is resolved once.
        let table = ground == inventory::CONT_BOX && self.deploys.table_index(cont).is_some();
        if table && self.deploys.oven_states()[ci].lit {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_BUSY, addr);
            return;
        }

        // 3. Read both sides as copies.
        let src = self.cont_slot(slot, from_kind, from_slot, ci);
        // An oven takes, in each slot, what that slot is for (`oven.rs`,
        // `inventory::REFUSE_M_OVEN`): fuel, what it cooks, what it made,
        // and on a camp fire each in its own section. Asked here, of the
        // *source item*, after the address resolves and before anything is
        // planned: a rule about what may enter a container is a property of
        // this world's content, which `plan_move` has no access to and
        // deliberately never will (it decides arithmetic, and only
        // arithmetic). Rearranging inside the oven is asked too, because a
        // fire's slots are not interchangeable.
        let oven_arch = (ground == inventory::CONT_BOX && self.deploys.oven_index(cont).is_some())
            .then(|| self.deploys.oven_states()[ci].arch);
        if let Some(arch) = oven_arch {
            if to_kind == inventory::CONT_BOX
                && src.count > 0
                && !self.cook.accepts_at(arch, to_slot as usize, src.item)
            {
                self.events
                    .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_OVEN, addr);
                return;
            }
        }
        // A turret's box is its panel (`turret::slot_takes`): one gun and
        // six stacks of rounds, each slot what it is for.
        let turret = ground == inventory::CONT_BOX && self.deploys.turret_index(cont).is_some();
        if turret
            && to_kind == inventory::CONT_BOX
            && src.count > 0
            && !crate::turret::slot_takes(&self.turret_def, to_slot as usize, src.item)
        {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_TURRET, addr);
            return;
        }
        let dst = self.cont_slot(slot, to_kind, to_slot, ci);
        // A wear slot takes the piece that goes in it and nothing else
        // (`CanWearItem`, `combat::wearable_in`). Asked here for the same
        // reason the oven is: it is a rule about what a container accepts,
        // which is a property of content, and `plan_move` decides
        // arithmetic and only arithmetic.
        //
        // **Both landing sites, not just the destination.** A move's
        // result is two writes, and when the destination is occupied
        // `plan_move` answers SWAP — so `dst` travels backwards into
        // `from_slot`. Check only the forward half and a body piece
        // dragged from the body slot onto a helmet puts the helmet in the
        // body slot: refused in one direction, admitted in the other, by
        // one verb. The source side is guarded on `dst.count > 0` because
        // that is exactly when a swap can happen; an empty destination
        // falls through to `plan_move`'s own ladder with the reason it
        // would have given anyway, and `src.count > 0` leaves an empty
        // source to `REFUSE_M_EMPTY` rather than answering it here.
        let wear_refused = (to_kind == inventory::CONT_WEAR
            && src.count > 0
            && !combat::wearable_in(&self.combat, src.item, to_slot))
            || (from_kind == inventory::CONT_WEAR
                && dst.count > 0
                && !combat::wearable_in(&self.combat, dst.item, from_slot));
        // A full-body suit fills the other slots (`combat::wear_clashes`),
        // the same two landing sites.
        let worn = &self.players[slot].worn;
        let wear_refused = wear_refused
            || (to_kind == inventory::CONT_WEAR
                && src.count > 0
                && combat::wear_clashes(&self.combat, worn, src.item, to_slot))
            || (from_kind == inventory::CONT_WEAR
                && dst.count > 0
                && combat::wear_clashes(&self.combat, worn, dst.item, from_slot));
        if wear_refused {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_WEAR, addr);
            return;
        }
        // A loot-only container takes nothing a player hands it
        // (`inventory::takes_deposits`, wire v64 — today that is
        // `CONT_WORLD` alone). Asked here for the third time on this
        // verb, after the wear slot and the oven, because it is the same
        // question those two are: what may enter this container. It is
        // the cheapest of the three — a kind, no content behind it — and
        // `deposit_refused` carries the case for *which* container, which
        // is the refill timer: one deposited stack disarms it
        // (`worldcont::set_slot` keys the timer on the record going
        // empty), so without this a single player parks one wood in the
        // haven pad's crate and that crate never pays anybody again.
        //
        // **Both landing sites**, which is the trap the wear check above
        // states in full and the reason this arrives beside it rather
        // than a version later: a take OUT of a crate onto an occupied
        // slot is a SWAP, and a swap puts the occupant *into* the crate.
        if inventory::deposit_refused(from_kind, to_kind, src, dst) {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_INPUT, addr);
            return;
        }
        // A carcass is take-only too, as the reference's corpses are: a
        // mob-tagged owner (`may_loot`'s rule) — an animal's, a guard's, a
        // player's corpse, wreckage. Load-bearing, not tidiness: a cut pays
        // a carcass's stack at the blade's rate (`World::butcher`, 150% for
        // a metal hatchet), so a stack parked in one came back half again.
        // Both landing sites, as above.
        if ground == inventory::CONT_BAG
            && self.backpacks.entries()[ci].owner & crate::limits::MOB_ID_TAG != 0
            && inventory::deposits_into(inventory::CONT_BAG, from_kind, to_kind, src, dst)
        {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_NO_INPUT, addr);
            return;
        }
        // A bag in THE GATE's safe zone is take-only, its owner's hand
        // included: nobody else may loot it there (`may_loot`), so a fresh
        // spill bag refilled by moves every lifetime was a locker no raider
        // could reach. Takes and rearranging inside it stay, so the owner
        // can still empty it. Both landing sites, as above.
        if ground == inventory::CONT_BAG
            && inventory::deposits_into(inventory::CONT_BAG, from_kind, to_kind, src, dst)
        {
            let b = &self.backpacks.entries()[ci];
            if crate::town::safe(
                &self.haven.town,
                b.qx as f32 * POS_XZ_Q,
                b.qz as f32 * POS_XZ_Q,
            ) {
                self.events
                    .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_SAFE, addr);
                return;
            }
        }

        // 4. Plan. This is the whole of the validation, and it holds no
        //    reference to anything it could damage.
        let cap = self.gather.stack_max_of(src.item);
        let plan = match inventory::plan_move(cap, src, dst, count) {
            Ok(p) => p,
            Err(why) => {
                self.events.push(EV_MOVE_REFUSED, pid, why, addr);
                return;
            }
        };
        // The oven's other landing site: a SWAP out of one puts the
        // destination's old stack into the oven slot the source left, which
        // was a way to put anything into a fire by taking something out.
        if let Some(arch) = oven_arch {
            if plan == inventory::MovePlan::Swap
                && from_kind == inventory::CONT_BOX
                && !self.cook.accepts_at(arch, from_slot as usize, dst.item)
            {
                self.events
                    .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_OVEN, addr);
                return;
            }
        }
        // And its swap: the stack a turret slot gives back must fit there.
        if turret
            && plan == inventory::MovePlan::Swap
            && from_kind == inventory::CONT_BOX
            && dst.count > 0
            && !crate::turret::slot_takes(&self.turret_def, from_slot as usize, dst.item)
        {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_TURRET, addr);
            return;
        }
        let (new_src, new_dst) = inventory::resolve(plan, src, dst);
        // What a research table's slot may hold (`research::table_accepts`)
        // is asked of the RESOLVED writes, on both landing sites: a swap
        // puts the destination's old stack in the source, and a merge can
        // make one unit two. The wear check asks its question before the
        // plan because its answer depends only on the item; this one
        // depends on the count the plan produces.
        if table
            && ((to_kind == inventory::CONT_BOX
                && !crate::research::table_accepts(&self.research, to_slot, new_dst))
                || (from_kind == inventory::CONT_BOX
                    && !crate::research::table_accepts(&self.research, from_slot, new_src)))
        {
            self.events
                .push(EV_MOVE_REFUSED, pid, inventory::REFUSE_M_TABLE, addr);
            return;
        }

        // 5. Mutate. Every check is behind us and both writes always land.
        self.set_cont_slot(slot, from_kind, from_slot, ci, new_src);
        self.set_cont_slot(slot, to_kind, to_slot, ci, new_dst);
        self.events.push(
            EV_MOVED,
            pid,
            addr,
            ((count as u32) << 16) | src.item as u32,
        );
        // Whose container this was — the trust row for the move verb
        // (`EV_TRUST`). Read here rather than at the top, because it must
        // be read after the move succeeded and before `drop_if_empty`
        // below can take the bag's record out from under it.
        //
        // A world container is deliberately absent: a loot crate is
        // nobody's, so a hand in one answers to nobody. `CONT_SELF` to
        // `CONT_SELF` leaves `ground` at `CONT_SELF` and falls through the
        // same way — arranging your own hotbar is not a relationship.
        let owner = match ground {
            inventory::CONT_BOX => Some(self.deploys.boxes()[ci].owner),
            inventory::CONT_BAG => Some(self.backpacks.entries()[ci].owner),
            inventory::CONT_BODY => Some(self.players[ci].id),
            _ => None,
        };
        if let Some(owner) = owner {
            self.log_trust(seat, pid, owner, TRUST_CONT);
        }
        // A bag a withdrawal emptied leaves by `loot_nearest`'s route, so
        // the wire sees one removal contract however it was emptied. A box
        // does **not** take that route and that is the difference between
        // the two: a bag is litter with a timer, a box is furniture you
        // paid for and placed. Emptying one leaves it standing.
        if ground == inventory::CONT_BAG {
            self.backpacks.drop_if_empty(ci, &mut self.events);
        }
        // A crate this move emptied leaves the world until it refills, as
        // the reference's does — the picture stops promising loot that is
        // not there. Asked after BOTH writes, so shuffling a crate's last
        // stack between its own slots never blinks it out.
        if ground == inventory::CONT_WORLD {
            self.vanish_if_emptied(ci);
        }
    }

    /// Harvest an emptied world container until one tick before its refill
    /// (`SlotLives::harvest`): the respawn sweep runs after the commands, so
    /// the open that arrives on `refill_at` finds it standing and rolls it.
    fn vanish_if_emptied(&mut self, ci: usize) {
        let c = self.world_conts.entries()[ci];
        if !c.is_empty() || c.refill_at <= self.tick + 1 {
            return;
        }
        let occ = crate::worldcont::occupant_of(c.table as usize);
        if occ == crate::terrain::Occupant::None {
            return;
        }
        self.slot_lives
            .harvest(c.cx, c.cz, occ, c.refill_at - 1, &mut self.events);
    }

    /// Lay down the arrows that are due (`spent::settle`): one that stuck
    /// stays where it went in (`grounditem::stick_at`), the rest fall onto
    /// the surface under them (`grounditem::rest_at`), each a loose stack
    /// of its round, or lost in deep water.
    fn settle_arrows(&mut self) {
        if self.spent.is_empty() {
            return;
        }
        let (seed, tick) = (self.seed, self.tick);
        let haven = &self.haven;
        let cols = self.pieces.cols();
        let mut occ = crate::occupy::Occupants {
            doors: self.card_door_bits,
            table: &self.scatter,
            haven,
            harvested: &self.slot_lives,
            cache: &mut self.slot_cache,
        };
        let (bc, gc, ground) = (&self.backpack, &self.gather, &mut self.ground_items);
        crate::spent::settle(
            &mut self.spent,
            tick,
            &self.players,
            &self.mobs,
            |round, x, y, z, dir| {
                let (x, y, z) = (x as f32 / 1000.0, y as f32 / 1000.0, z as f32 / 1000.0);
                let at = if dir == [0; 3] {
                    crate::grounditem::rest_at(seed, haven, cols, &mut occ, x, y, z)
                } else {
                    crate::grounditem::stick_at(x, y, z)
                };
                let Some(at) = at else {
                    return;
                };
                let stack = ItemStack {
                    item: round,
                    count: 1,
                    cond: gc.cond_max_of(round),
                    skin: 0,
                    ..ItemStack::EMPTY
                };
                ground.drop_one(bc, at, stack, tick, dir);
            },
        );
    }

    /// Lay down each thrown weapon that came down this tick (`ranged::hurl`):
    /// stuck where it went in when it met the world, else fallen onto the
    /// surface under where it stopped — out of a body or an animal, that is
    /// at their feet — as a loose stack of itself, or lost in deep water as
    /// an arrow is. A grenade lies there with its fuse burning
    /// (`GroundItems::light`), and one whose fuse ran out in the air blows
    /// there, or falls as a dud.
    fn land_hurls(&mut self) {
        if self.arrows.hurls().is_empty() {
            return;
        }
        let (seed, secret, tick) = (self.seed, self.secret_seed(), self.tick);
        let cols = self.pieces.cols();
        let mut occ = crate::occupy::Occupants {
            doors: self.card_door_bits,
            table: &self.scatter,
            haven: &self.haven,
            harvested: &self.slot_lives,
            cache: &mut self.slot_cache,
        };
        for i in 0..self.arrows.hurls().len() {
            let mut h = self.arrows.hurls()[i];
            let grenade = self.combat.held_lob(h.stack.item).map(|(_, d)| d);
            if let Some(d) = grenade.filter(|_| h.stack.cond == 0) {
                let owner = h.stack.data;
                if !crate::charge::fizzles(secret, d.dud_pct, (h.qx, h.qy, h.qz), tick, owner) {
                    // Up out of a slab it sank into, or it sees nobody.
                    let q = |mm: i32| quant_xz(mm as f32 / 1000.0);
                    let up = crate::reach::Target::stuck_in(
                        &self.haven,
                        self.card_door_bits,
                        (q(h.qx), quant_y(h.qy as f32 / 1000.0), q(h.qz)),
                        [0; 3],
                    );
                    let qy = ((up.base_y + up.mid) * 1000.0) as i32;
                    self.arrows.lit_mut().boom(crate::ranged::Boom {
                        qx: h.qx,
                        qy: h.qy.max(qy),
                        qz: h.qz,
                        owner,
                        item: h.stack.item,
                        blast: d.into(),
                        struck: None,
                        eye_mm: Some(0),
                    });
                    continue;
                }
                h.stack.data = 0;
            }
            let (x, y, z) = (
                h.qx as f32 / 1000.0,
                h.qy as f32 / 1000.0,
                h.qz as f32 / 1000.0,
            );
            let at = if h.dir == [0; 3] {
                crate::grounditem::rest_at(seed, &self.haven, cols, &mut occ, x, y, z)
            } else {
                crate::grounditem::stick_at(x, y, z)
            };
            let Some(at) = at else {
                continue;
            };
            if grenade.is_some() && h.stack.cond != 0 {
                let from = (quant_xz(x), quant_y(y), quant_xz(z));
                self.ground_items
                    .light(&self.backpack, at, h.stack, tick, from);
            } else {
                self.ground_items
                    .drop_one(&self.backpack, at, h.stack, tick, h.dir);
            }
        }
        self.arrows.clear_hurls();
    }

    /// Hand each grenade on the ground whose fuse runs out this tick to
    /// `blow_rockets`; `expire_due` takes the stack away later in the same
    /// tick. A dud goes out instead and is anybody's (`GroundItems::fizzle`).
    fn arm_lobs(&mut self) {
        let (secret, tick) = (self.secret_seed(), self.tick);
        for i in 0..self.ground_items.len() {
            let g = self.ground_items.entries()[i];
            if !g.lit || g.expires > tick {
                continue;
            }
            let Some((_, d)) = self.combat.held_lob(g.stack.item) else {
                continue;
            };
            let owner = g.stack.data;
            if crate::charge::fizzles(secret, d.dud_pct, (g.qx, g.qy, g.qz), tick, owner) {
                self.ground_items.fizzle(i, &self.backpack, tick);
                continue;
            }
            let mm = |q: i32, m: f32| (q as f32 * m * 1000.0) as i32;
            self.arrows.lit_mut().boom(crate::ranged::Boom {
                qx: mm(g.qx, POS_XZ_Q),
                qy: mm(g.qy, POS_Y_Q),
                qz: mm(g.qz, POS_XZ_Q),
                owner,
                item: g.stack.item,
                blast: d.into(),
                struck: None,
                eye_mm: Some(crate::ranged::LOB_EYE_MM),
            });
        }
    }

    /// The floor at (`x`, `z`) under a struck thing a body walks over;
    /// `None` for anything else struck, or on bare ground.
    fn floor_under(
        &self,
        s: &crate::ranged::Struck,
        x: f32,
        z: f32,
    ) -> Option<crate::collide::PieceHit> {
        if !s.low {
            return None;
        }
        let (cx, cz, level, loc) = (s.at.cx, s.at.cz, s.at.level, s.at.loc);
        let rec = &self.deploys.entries()[self.deploys.find_index(cx, cz, level, loc)?];
        let (rx, rz) = rec.xz();
        let cols = self.pieces.cols();
        let y = crate::deploy::built_floor(self.seed, &self.haven, cols, cx, cz, level, rx, rz)?;
        let at = (x, y, z);
        crate::collide::shot_floor(self.seed, &self.haven, cols, at, crate::ranged::ARROW_R_M)
    }

    /// Blow up each exploding round that came down this tick where it
    /// stopped (`charge::blast`), and each grenade whose fuse ran out, which
    /// walls and shut doors stop (its `eye`), then lay down its dead and land its
    /// animals the way a fuse's are (`charge::tick_fuses`' caller).
    fn blow_rockets(&mut self, removals: &mut usize) {
        if self.arrows.booms().is_empty() {
            return;
        }
        let (seed, tick) = (self.seed, self.tick);
        let mut kills = crate::charge::BlastKills::new();
        let mut mobs = crate::charge::BlastMobs::new();
        // What each of the dead was killed with, beside `kills`.
        let mut with = [NO_ITEM; MAX_PLAYERS];
        let mut n = 0;
        for i in 0..self.arrows.booms().len() {
            let b = self.arrows.booms()[i];
            let (x, y, z) = (
                b.qx as f32 / 1000.0,
                b.qy as f32 / 1000.0,
                b.qz as f32 / 1000.0,
            );
            let cell = (
                crate::build::build_cell_of(x).clamp(0, crate::limits::MAX_BUILD_COORD as i32 - 1)
                    as u16,
                crate::build::build_cell_of(z).clamp(0, crate::limits::MAX_BUILD_COORD as i32 - 1)
                    as u16,
            );
            self.noises.push(crate::noise::Noise {
                qx: crate::movement::quant_xz(x),
                qy: crate::movement::quant_y(y),
                qz: crate::movement::quant_xz(z),
                sound: crate::noise::Sound::Blast,
                at: tick,
            });
            let blast = crate::charge::Blast {
                at: (x, y, z),
                cell,
                // A floor is struck through what lies on it: a rug takes the
                // splash and saves the floor nothing.
                struck: b.struck.map(|s| match self.floor_under(&s, x, z) {
                    Some(p) => (p.cx, p.cz, p.level, p.loc, false),
                    None => (s.at.cx, s.at.cz, s.at.level, s.at.loc, s.deploy),
                }),
                structure: b.blast.structure,
                damage: b.blast.damage,
                blast_cm: b.blast.blast_cm,
                owner: b.owner,
                mark_lift: 0.0,
            };
            crate::charge::blast(
                b.eye_mm.map(|up| (x, y + f32::from(up) / 1000.0, z)),
                self.card_door_bits,
                seed,
                &self.haven,
                &self.build,
                &self.deploy,
                &self.combat,
                &blast,
                &mut self.pieces,
                &mut self.deploys,
                &mut self.players,
                removals,
                &mut kills,
                &self.mobs,
                &mut mobs,
                &mut self.events,
            );
            while n < kills.entries().len() {
                with[n] = b.item;
                n += 1;
            }
        }
        self.arrows.clear_booms();
        self.hurt_seals(&mobs.seals);
        for (&(victim, owner, range_cm), &item) in kills.entries().iter().zip(&with) {
            let slot = victim as usize;
            if self.players[slot].active && self.players[slot].hp == 0 && !self.players[slot].dead {
                self.die(slot, owner, DEATH_BY_CHARGE, item, range_cm);
            }
        }
        for slot in 0..crate::limits::MAX_MOBS {
            let dmg = mobs.dmg[slot];
            if dmg == 0 {
                continue;
            }
            let by = self.live_slot_of(mobs.by[slot]);
            mob::hurt_slot(
                &self.backpack,
                &self.mob_now(),
                tick,
                by,
                &self.players,
                &mut self.mobs,
                &mut self.backpacks,
                &mut self.events,
                slot,
                dmg,
            );
        }
    }

    /// Light a fire where each fire round came down this tick: dropped
    /// onto whatever a body could stand on below it, and not at all in the
    /// sea (`fire.rs`).
    fn light_fires(&mut self) {
        if self.arrows.lit().is_empty() {
            return;
        }
        let (seed, tick) = (self.seed, self.tick);
        let cols = self.pieces.cols();
        let mut occ = crate::occupy::Occupants {
            doors: self.card_door_bits,
            table: &self.scatter,
            haven: &self.haven,
            harvested: &self.slot_lives,
            cache: &mut self.slot_cache,
        };
        for l in self.arrows.lit() {
            let (x, y, z) = (
                l.qx as f32 / 1000.0,
                l.qy as f32 / 1000.0,
                l.qz as f32 / 1000.0,
            );
            let Some((qx, qy, qz)) =
                crate::grounditem::rest_at(seed, &self.haven, cols, &mut occ, x, y, z)
            else {
                continue;
            };
            if (qy as f32 * POS_Y_Q) < terrain::SEA_LEVEL {
                continue;
            }
            self.fires.light(crate::fire::FireRec {
                qx,
                qy,
                qz,
                until: tick + u64::from(l.ticks),
                owner: l.owner,
                item: l.item,
                range_cm: l.range_cm,
            });
            self.events
                .push(EV_FIRE, fire_a(l.ticks, qx), qz as u32, qy as u32);
        }
        self.arrows.clear_lit();
    }

    /// Every cactus takes [`CACTUS_HP`] off each player pressed against it,
    /// once a second: the 3×3 cells round the body, through the slot memo the
    /// step just read, and a cactus swung down to nothing pricks no one.
    fn prick_cacti(&mut self) {
        if !self.tick.is_multiple_of(CACTUS_PERIOD_TICKS) {
            return;
        }
        let seed = self.seed;
        for j in 0..MAX_PLAYERS {
            let v = &self.players[j];
            if !v.active || v.dead || v.hp == 0 || combat::protected(v) {
                continue;
            }
            let (x, y, z) = (
                v.body.qx as f32 * POS_XZ_Q,
                v.body.qy as f32 * POS_Y_Q,
                v.body.qz as f32 * POS_XZ_Q,
            );
            let h = crate::collide::hit_height_m(v.crouched());
            let (pcx, pcz) = (
                crate::fmath::floor_i32(x / terrain::CELL_SIZE),
                crate::fmath::floor_i32(z / terrain::CELL_SIZE),
            );
            let mut prick: Option<(f32, f32)> = None;
            for dz in -terrain::OCCUPANT_PROBE_CELLS..=terrain::OCCUPANT_PROBE_CELLS {
                for dx in -terrain::OCCUPANT_PROBE_CELLS..=terrain::OCCUPANT_PROBE_CELLS {
                    let (cx, cz) = (pcx + dx, pcz + dz);
                    let slot = self
                        .slot_cache
                        .slot(seed, &self.scatter, &self.haven, cx, cz);
                    if slot.occupant != terrain::Occupant::Cactus
                        || self.slot_lives.standing_pm(cx as u16, cz as u16) == 0
                    {
                        continue;
                    }
                    // The volume that stops the body, arms and all, a hand
                    // wider.
                    if terrain::slot_blocks(
                        &slot,
                        x,
                        z,
                        y,
                        crate::collide::CAPSULE_RADIUS_M + CACTUS_TOUCH_M,
                        h,
                    ) {
                        prick = Some((slot.x, slot.z));
                    }
                }
            }
            let Some((sx, sz)) = prick else {
                continue;
            };
            let from = combat::bearing_sector(
                i64::from((sx / POS_XZ_Q) as i32 - self.players[j].body.qx),
                i64::from((sz / POS_XZ_Q) as i32 - self.players[j].body.qz),
            );
            let v = &mut self.players[j];
            let hurt = combat::hurt(&self.combat, v, CACTUS_HP);
            let (vid, left, vmax) = (v.id, u32::from(hurt.left), u32::from(v.hp_max));
            self.events
                .push(EV_HURT, vid, u32::from(from), u32::from(CACTUS_HP));
            self.events.push(EV_HEALTH, vid, left, vmax);
            if hurt.died {
                self.down_or_die(j, vid, DEATH_BY_CACTUS, NO_ITEM, 0, false);
            }
        }
    }

    /// Every barbed barricade cuts [`BARBED_HP`] off each player pressed
    /// against it, and floor spikes [`SPIKES_HP`] off each one standing on
    /// them, once a second — the cactus's pass, over the deploy store. One
    /// cut per body a pass, the worst it touches: two barricades side by side
    /// are one wall to the body pressed into their seam. No owner on the
    /// death: a trap is the ground's doing, as a cactus is.
    ///
    /// The scan is the store once (bounded by `MAX_DEPLOYS`) and the players
    /// per trap, and it allocates nothing: the per-body worst is a fixed
    /// array on the stack.
    fn prick_deploys(&mut self) {
        use crate::deploy::{body_base_y, ARCH_BARRICADE_BARBED, ARCH_FLOOR_SPIKES};
        if !self.tick.is_multiple_of(CACTUS_PERIOD_TICKS) {
            return;
        }
        // The worst cut owed each slot, and where it came from.
        let mut owed = [(0u16, 0.0f32, 0.0f32); MAX_PLAYERS];
        let (seed, haven, cols) = (self.seed, &self.haven, self.pieces.cols());
        let have = usize::from(self.deploy.def_count);
        for rec in self.deploys.entries() {
            let Some(def) = self.deploy.defs[..have].get(usize::from(rec.row)) else {
                continue;
            };
            let (hp, arch) = match def.arch {
                ARCH_BARRICADE_BARBED => (BARBED_HP, def.arch),
                ARCH_FLOOR_SPIKES => (SPIKES_HP, def.arch),
                _ => continue,
            };
            let Some(rect) = rec.rect(arch) else {
                continue;
            };
            let base = body_base_y(seed, haven, cols, rec, arch);
            for (j, v) in self.players.iter().enumerate() {
                if !v.active || v.dead || v.hp == 0 || combat::protected(v) {
                    continue;
                }
                let (x, y, z) = (
                    v.body.qx as f32 * POS_XZ_Q,
                    v.body.qy as f32 * POS_Y_Q,
                    v.body.qz as f32 * POS_XZ_Q,
                );
                let cut = if arch == ARCH_FLOOR_SPIKES {
                    rect.contains(x, z) && y >= base - 0.1 && y <= base + SPIKES_TOP_M
                } else {
                    let reach = crate::collide::CAPSULE_RADIUS_M + CACTUS_TOUCH_M;
                    let top = crate::deploy::solid_vol(arch).map_or(0.0, |(_, h, _)| h);
                    rect.dist2(x, z) <= reach * reach
                        && y < base + top
                        && y + crate::collide::hit_height_m(v.crouched()) > base
                };
                if cut && hp > owed[j].0 {
                    owed[j] = (hp, rect.x, rect.z);
                }
            }
        }
        for (j, &(hp, sx, sz)) in owed.iter().enumerate() {
            if hp == 0 {
                continue;
            }
            let from = combat::bearing_sector(
                i64::from((sx / POS_XZ_Q) as i32 - self.players[j].body.qx),
                i64::from((sz / POS_XZ_Q) as i32 - self.players[j].body.qz),
            );
            let v = &mut self.players[j];
            let hurt = combat::hurt(&self.combat, v, hp);
            let (vid, left, vmax) = (v.id, u32::from(hurt.left), u32::from(v.hp_max));
            self.events
                .push(EV_HURT, vid, u32::from(from), u32::from(hp));
            self.events.push(EV_HEALTH, vid, left, vmax);
            if hurt.died {
                self.down_or_die(j, vid, DEATH_BY_SPIKES, NO_ITEM, 0, false);
            }
        }
    }

    /// Every fire takes [`crate::fire::FIRE_HP`] off each player and animal
    /// in its reach, once a second — the archer's doing, so a death by one is
    /// theirs, with the bow, from as far as the arrow flew.
    fn burn_fires(&mut self) {
        use crate::fire::{FIRE_HP, FIRE_PERIOD_TICKS};
        if self.fires.is_empty() || !self.tick.is_multiple_of(FIRE_PERIOD_TICKS) {
            return;
        }
        for fi in 0..self.fires.len() {
            let f = self.fires.entries()[fi];
            for j in 0..MAX_PLAYERS {
                let v = &self.players[j];
                if !v.active || v.dead || v.hp == 0 || combat::protected(v) {
                    continue;
                }
                let (x, y, z) = (
                    v.body.qx as f32 * POS_XZ_Q,
                    v.body.qy as f32 * POS_Y_Q,
                    v.body.qz as f32 * POS_XZ_Q,
                );
                let h = crate::collide::hit_height_m(v.crouched());
                if !f.reaches(x, y, z, crate::collide::CAPSULE_RADIUS_M, h) {
                    continue;
                }
                let from = combat::bearing_sector(
                    i64::from(f.qx - v.body.qx),
                    i64::from(f.qz - v.body.qz),
                );
                let v = &mut self.players[j];
                let hurt = combat::burn(&self.combat, v, FIRE_HP);
                let (vid, left, vmax) = (v.id, u32::from(hurt.left), u32::from(v.hp_max));
                self.events
                    .push(EV_HURT, vid, u32::from(from), u32::from(FIRE_HP));
                self.events.push(EV_HEALTH, vid, left, vmax);
                if hurt.died {
                    self.down_or_die(j, f.owner, DEATH_BY_ARROW, f.item, f.range_cm, false);
                }
            }
            for slot in 0..self.mobs.m.len() {
                let m = &self.mobs.m[slot];
                if !m.alive || m.hp == 0 {
                    continue;
                }
                let def = self.mob.def(m.kind);
                let (x, y, z) = (
                    m.body.qx as f32 * POS_XZ_Q,
                    m.body.qy as f32 * POS_Y_Q,
                    m.body.qz as f32 * POS_XZ_Q,
                );
                let (r, h) = (
                    f32::from(def.body_r_cm) * 0.01,
                    f32::from(def.body_h_cm) * 0.01,
                );
                if !f.reaches(x, y, z, r, h) {
                    continue;
                }
                let by = self.live_slot_of(f.owner);
                mob::hurt_slot(
                    &self.backpack,
                    &self.mob_now(),
                    self.tick,
                    by,
                    &self.players,
                    &mut self.mobs,
                    &mut self.backpacks,
                    &mut self.events,
                    slot,
                    FIRE_HP,
                );
            }
        }
    }

    /// Pull the nearest arrow standing in a body out of it, into `slot`'s
    /// pack — when one is in reach (`LOOT_REACH_M`, planar, to the body's
    /// feet; your own body is at none) and no loose stack is nearer, which
    /// is what `E` takes then. `true` when an arrow came out.
    fn pull_arrow(&mut self, slot: usize, spill: &mut [ItemStack; INV_SLOTS]) -> bool {
        use crate::backpack::LOOT_REACH_M;
        use crate::movement::POS_XZ_Q;
        let p = &self.players[slot];
        let (px, pz) = (p.body.qx as f32 * POS_XZ_Q, p.body.qz as f32 * POS_XZ_Q);
        let (eye, feet) = self.hand(slot);
        let (seed, haven, cols, doors) = (
            self.seed,
            &self.haven,
            self.pieces.cols(),
            self.card_door_bits,
        );
        // The nearest arrow standing in a body the hand reaches — aimed at
        // the body's middle, so it is not pulled through a wall or a floor.
        let arrows = self.spent.entries();
        let mut cand = [(0.0f32, 0u16); crate::limits::MAX_SPENT_ARROWS];
        let mut n = 0;
        for (i, a) in arrows.iter().enumerate() {
            if a.host == 0 {
                continue;
            }
            let (dx, dz) = (a.qx as f32 / 1000.0 - px, a.qz as f32 / 1000.0 - pz);
            let d2 = dx * dx + dz * dz;
            if d2 <= LOOT_REACH_M * LOOT_REACH_M {
                cand[n] = (d2, i as u16);
                n += 1;
            }
        }
        let Some(i) = crate::reach::nearest_clear(&mut cand[..n], |i| {
            let a = &arrows[i];
            let at = crate::reach::Target::body(
                a.qx as f32 / 1000.0,
                a.qy as f32 / 1000.0,
                a.qz as f32 / 1000.0,
            );
            crate::reach::clear_from(seed, haven, cols, doors, eye, feet, at)
        }) else {
            return false;
        };
        let a = &arrows[i];
        let (dx, dz) = (a.qx as f32 / 1000.0 - px, a.qz as f32 / 1000.0 - pz);
        let d2 = dx * dx + dz * dz;
        let clear = |g: &crate::grounditem::GroundItemRec| {
            let at = crate::reach::Target::stack(seed, haven, cols, doors, g);
            crate::reach::clear_from(seed, haven, cols, doors, eye, feet, at)
        };
        if let Some(g) = self.ground_items.nearest_where(p, clear) {
            let g = self.ground_items.entries()[g];
            let (dx, dz) = (g.qx as f32 * POS_XZ_Q - px, g.qz as f32 * POS_XZ_Q - pz);
            if dx * dx + dz * dz <= d2 {
                return false;
            }
        }
        let Some(rec) = self.spent.take_at(i) else {
            return false;
        };
        let gc = &self.gather;
        let p = &mut self.players[slot];
        let took = gather::inv_add_spilling_skinned(
            &mut p.inv,
            spill,
            rec.round,
            1,
            gc.stack_max_of(rec.round),
            gc.cond_max_of(rec.round),
            0,
        );
        // `take_nearest`'s announcement: into the pack, or to the feet.
        self.events.push(
            EV_GATHER,
            p.id,
            ((rec.round as u32) << 16) | took as u32,
            1 - took as u32,
        );
        true
    }

    /// A stuck arrow falls when what it is stuck in goes — a tree felled, a
    /// wall broken, a door swung open (`ranged::still_stuck`). Each one is
    /// asked once every `UNSTICK_EVERY_TICKS`, staggered by its id, so a
    /// volley in one trunk does not all ask on one tick.
    fn unstick_arrows(&mut self) {
        let (seed, tick) = (self.seed, self.tick);
        let haven = &self.haven;
        let cols = self.pieces.cols();
        let mut occ = crate::occupy::Occupants {
            doors: self.card_door_bits,
            table: &self.scatter,
            haven,
            harvested: &self.slot_lives,
            cache: &mut self.slot_cache,
        };
        let (bc, ground) = (&self.backpack, &mut self.ground_items);
        let mut i = 0;
        while i < ground.len() {
            let g = ground.entries()[i];
            if g.dir == [0; 3] || (u64::from(g.id) + tick) % UNSTICK_EVERY_TICKS != 0 {
                i += 1;
                continue;
            }
            let (x, y, z) = (
                g.qx as f32 * crate::movement::POS_XZ_Q,
                g.qy as f32 * crate::movement::POS_Y_Q,
                g.qz as f32 * crate::movement::POS_XZ_Q,
            );
            let at_mm = (x * 1000.0, y * 1000.0, z * 1000.0);
            if ranged::still_stuck(seed, haven, cols, &mut occ, at_mm, g.dir) {
                i += 1;
                continue;
            }
            let to = crate::grounditem::rest_at(seed, haven, cols, &mut occ, x, y, z);
            let before = ground.len();
            let expires = tick + u64::from(bc.stack_life_ticks(g.stack.item));
            ground.fall(i, to, expires);
            // A lost one was swap-removed: this index holds the next.
            if ground.len() == before {
                i += 1;
            }
        }
    }

    /// When the ziggurat's coffer can next be forced (`beacon::coffer_cold`).
    pub fn coffer_cold(&self) -> u32 {
        crate::beacon::coffer_cold(
            &self.beacon_def.coffer,
            self.works.act(&self.works_def),
            self.works_def.finale().map(|(_, d)| d),
            &self.beacons.b[crate::beacon::BEACON_COFFER],
            self.tick,
        )
    }

    /// The seed with the arc's secret folded in (`mech::ArcState::salt`,
    /// drawn by the server and never sent): the key for every draw a player
    /// could otherwise time from the public seed and the tick it chose — a
    /// gun's cone, a crate's or barrel's roll, a sown seed's genes, a charge's
    /// dud, a meal's seed. Terrain, scatter and anything a client draws
    /// itself keep `self.seed`. A world nobody salted reads back `self.seed`
    /// exactly, so no pinned hash moves.
    ///
    /// A PRF of the salt (`rng::salted`, SipHash-2-4), not a mix of it: what
    /// a player reads back off these draws can at most name this seed, never
    /// the salt the casino and the mechs also key on. The cone, the one draw
    /// that shows ~20 bits a shot, keys a PRF on its own channel of the salt
    /// (`CH_CONE_KEY`, `ranged::hitscan_in`), so naming this seed names no
    /// shot.
    #[inline]
    pub fn secret_seed(&self) -> u64 {
        crate::rng::salted(self.seed, self.arc.salt, CH_SECRET_SEED)
    }

    /// Seat this wipe's blight salt and redraw its outbreaks from it.
    pub fn set_blight_salt(&mut self, salt: u32) {
        self.blight_salt = salt;
        self.blight = crate::blight::Plan::new(self.seed, salt, &self.haven);
    }

    /// The spread right now (`blight.rs`): the heart's front for this hour
    /// and tier, every outbreak alive and every hot spot burning.
    pub fn blight_now(&self) -> crate::blight::Now {
        crate::blight::now(
            &self.blight,
            &self.haven,
            self.tick,
            self.works.fel_tier(&self.works_def),
        )
    }

    /// The species table in the island's current fel tier (`mob::FelTier`,
    /// `works::fel_tier_of`): what every bite, blow and think reads, so an
    /// animal hatched on wipe day is weak and wary and the same species is
    /// hardened once the works burn. The hit volumes stay content's.
    pub fn mob_now(&self) -> mob::MobContent {
        self.mob
            .at_tier(self.works.fel_tier(&self.works_def))
            .roused(self.notice_pct())
    }

    /// How far animals notice, per cent, under the island's unlocks
    /// (`works::KNOB_NOTICE_PCT`, the open Gate's).
    pub fn notice_pct(&self) -> u32 {
        crate::works::knob_pct(
            &self.works_def,
            self.works.unlocks,
            crate::works::KNOB_NOTICE_PCT,
        )
    }

    /// Land the shots `ranged` found meeting animals (`ranged::MobShot`):
    /// the same `mob::hurt_slot` a swing lands through, so a shot animal
    /// flees, turns on its shooter and drops its corpse exactly as a
    /// struck one does. The shooter is re-resolved by id — an arrow can
    /// outlive its archer's slot — and a hit with nobody behind it still
    /// lands.
    fn land_mob_shots(&mut self, hits: &[ranged::MobShot]) {
        for h in hits {
            let by = self.live_slot_of(h.by);
            mob::hurt_slot(
                &self.backpack,
                &self.mob_now(),
                self.tick,
                by,
                &self.players,
                &mut self.mobs,
                &mut self.backpacks,
                &mut self.events,
                h.slot,
                h.damage,
            );
        }
    }

    /// Charge one shot's structure damage to the piece **or deployable** it
    /// stopped on — `ranged`'s half of the raid verb, written here for the
    /// reason `Chip` states: the shot pass holds the collision index, and
    /// this holds both stores, the content and the tick's removal budget.
    ///
    /// **The address is re-resolved, never carried as an index.** Between
    /// the walk that found this piece and this line sit the rest of the
    /// arrows, every other player's bullet and — on the arrow pass — the
    /// bodies `die` has already laid down, any of which can drop a piece
    /// and swap-remove another into its slot (`Pieces::remove_at`). A hit
    /// whose address no longer holds a piece is simply no longer a hit; the
    /// shot still stopped there and still drew its `EV_IMPACT`.
    ///
    /// **Hard and soft sides apply exactly as they do to a swing**
    /// (hard/soft v0): a shot meeting a sided piece on its hard face lands
    /// `HARD_SIDE_STRUCTURE` whatever fired it. Sharing the law rather than
    /// restating it is the point — otherwise a bow pays a price a hatchet
    /// pays or does not, depending on which file was written first. That
    /// sharing is literal since 2026-08-28: both call
    /// `build::structure_price`, where ranged structure damage v0 had
    /// copied the three lines and *said* they were shared. **Since melee
    /// aim v1 (2026-09-05) they are not even two callers**: a swing bills
    /// through here too, so the only thing that differs is whose position
    /// names the side — the swinger's stance, or where the shot came from,
    /// and `Chip::from_x`/`from_z` is that one field.
    ///
    /// **A deployable takes it flat, and that is not an omission.** The
    /// deploy arm pays no side price and spends no removal budget because
    /// neither exists for it anywhere else: `charge::detonate` hands
    /// `damage_deploy` the raw number too (as `combat::raid`'s
    /// `Target::Deploy` arm did before the ray), a box has no facing to be on the
    /// wrong side of, and `drop_deploy` collapses nothing so there is no
    /// cascade for a budget to bound. Adding either here would make a shot
    /// the one verb in the game that prices a furnace differently.
    ///
    /// Bounded: one `find_index` walk and one damage write per chip, and
    /// the chip array is capped at `MAX_ARROWS`. The removal budget is the
    /// same allowance a swing spends, so an arrow cannot drop a piece past
    /// the cap that bounds every other remover.
    fn chip(&mut self, c: &ranged::Chip, removals: &mut usize) {
        // **A door in its doorway takes the hit, not the frame it hangs
        // in.** `collide::shot_stop` answers a shut door by blocking the
        // whole edge and returns the EDGE's address, which is the doorway
        // piece's — so until melee aim v1 a bullet into a closed door was
        // billed to the doorway, and the door was a vault to anything but a
        // swing (`combat::raid` gave the deployable the tie by hand). Now
        // every blow comes through here, so the tie is settled here, once:
        // a deployable hanging at exactly the struck EDGE address is the
        // thing that was hit. Edges only, and that is load-bearing rather
        // than tidy: a bench is a deployable at its cell's PLANE address,
        // and a shot that passes the bench and lands on the slab under it
        // stops at that same plane address — `tests/chip.rs` fires exactly
        // that shot and the bench must stay whole. Nothing but a door ever
        // hangs on an edge, so an edge tie only ever finds a door — the
        // breach point the whole raid ladder is priced around.
        // A doorway the grid cannot name is struck at its spelled id, which
        // its door shares (freeform W4); no other piece's spelled id holds
        // a deployable.
        let on_edge = deploy::is_edge_loc(c.hit.loc);
        let deploy = c.deploy
            || (on_edge
                && self
                    .deploys
                    .find_index(c.hit.cx, c.hit.cz, c.hit.level, c.hit.loc)
                    .is_some());
        if deploy {
            // Same re-resolve, other store — `charge::detonate`'s two-arm
            // shape, and for its stated reason: an address cannot go
            // stale, an index can.
            let Some(i) = self
                .deploys
                .find_index(c.hit.cx, c.hit.cz, c.hit.level, c.hit.loc)
            else {
                return;
            };
            let rec = self.deploys.entries()[i];
            // The town's stations do not break, so they mark nothing.
            if rec.owner != deploy::WORLD_OWNER {
                self.struct_hitmarker(c.by, c.structure.min(rec.hp));
            }
            // A blow on a turret is an attack (`turret.rs` §Peacekeeper):
            // its striker is hostile, so a peacekeeper turret answers it.
            if (rec.row as usize) < self.deploy.defs.len()
                && self.deploy.defs[rec.row as usize].arch == deploy::ARCH_TURRET
            {
                if let Some(s) = self.slot_of(c.by) {
                    self.players[s].hostile = crate::combat::HOSTILE_TICKS;
                }
            }
            deploy::damage_deploy(
                &self.deploy,
                &mut self.pieces,
                &mut self.deploys,
                i,
                c.structure,
                &mut self.events,
            );
            return;
        }
        let Some(i) = self
            .pieces
            .find_index(c.hit.cx, c.hit.cz, c.hit.level, c.hit.loc)
        else {
            return;
        };
        let rec = self.pieces.entries()[i];
        let amount = crate::build::structure_price(
            &self.pieces,
            &rec,
            self.build.pieces[rec.row as usize].shape,
            c.from_x,
            c.from_z,
            c.structure,
        );
        self.struct_hitmarker(c.by, amount.min(rec.hp));
        deploy::damage_piece(
            &self.deploy,
            &self.build,
            &mut self.pieces,
            &mut self.deploys,
            i,
            amount,
            removals,
            &mut self.events,
        );
    }

    /// The striker's own hitmarker for a blow on a structure: `EV_HIT` with
    /// no victim, routed to the attacker alone. `EV_STRUCT_HIT` is the
    /// island's fact about the wall and no longer lights anyone's crosshair.
    fn struct_hitmarker(&mut self, by: u32, dealt: u16) {
        if dealt == 0 {
            return;
        }
        self.events.push(
            EV_HIT,
            by,
            STRUCT_VICTIM,
            hit_c(crate::collide::Part::Chest, dealt),
        );
    }

    /// The survival clock's step for body `i`, and the death it ends in:
    /// `true` when it died this tick and the slot is a corpse now.
    fn clock(&mut self, i: usize) -> bool {
        if self.players[i].taken {
            return false;
        }
        let cause = match survival::step(&self.survival, &mut self.players[i], &mut self.events) {
            survival::Step::Died => DEATH_BY_CLOCK,
            survival::Step::BledOut => DEATH_BY_BLEED,
            survival::Step::Quiet | survival::Step::Changed => return false,
        };
        let id = self.players[i].id;
        self.die(i, id, cause, NO_ITEM, 0);
        true
    }

    /// A lethal blow landed: lay the body down, or make the corpse.
    ///
    /// **Every kill site goes through here, and the choice is the
    /// reference's** (`wound::wounds` — a predicate on the hit, not on the
    /// player): a swing, a bite and a body shot put a body on the ground
    /// for `wound::span_ticks` with `WOUNDED_HP` left; a headshot, a blast,
    /// the clock and the sea call `die` as they always did. Three more
    /// things send a blow straight to `die` whatever dealt it — a body
    /// already down (the second blow is the finishing one), a sleeper
    /// (nobody is there to crawl, and the reference refuses it too), and
    /// a body inside its `rewound_until` window (Devblog 71's minute).
    ///
    /// The fall writes hp — the one write to a player's hp outside the
    /// funnel that is not a heal, classified in `tests/damage_routes.rs`
    /// as exactly that: the funnel took the body to zero on this blow and
    /// this hands a little back to be lost again. `EV_HEALTH` follows so
    /// the bar reads the crawl's hp and not the zero the emit site just
    /// announced; `EV_WOUNDED` carries the clock and the odds.
    #[allow(clippy::too_many_arguments)]
    fn down_or_die(
        &mut self,
        slot: usize,
        by: u32,
        cause: u8,
        item: u16,
        range_cm: u16,
        head: bool,
    ) {
        let p = &self.players[slot];
        let eligible = crate::wound::wounds(cause, head)
            && !p.wounded
            && !p.sleeping
            && !p.dead
            && self.tick >= p.rewound_until;
        if !eligible {
            self.die(slot, by, cause, item, range_cm);
            return;
        }
        let (id, hp_max) = (p.id, p.hp_max);
        let span = crate::wound::span_ticks(self.seed, id, self.tick);
        let chance = if self.survival.belt_recovery_slot(p).is_some() {
            1000
        } else {
            crate::wound::recover_chance_pm(
                p.food,
                p.water,
                self.survival.max_food,
                self.survival.max_water,
            )
        };
        let q = &mut self.players[slot];
        q.wounded = true;
        q.wound_until = self.tick + span as u64;
        q.hp = crate::wound::WOUNDED_HP;
        // Rust: you do not bleed out while down (Devblog 54), and what was
        // in the hands fell with you.
        q.bleed = 0;
        q.bleed_acc = 0;
        survival::clear_use(q);
        q.death_by = by;
        q.death_cause = cause;
        q.death_item = item;
        q.death_range_cm = range_cm;
        self.events.push(EV_WOUNDED, id, span, chance);
        self.events.push(
            EV_HEALTH,
            id,
            crate::wound::WOUNDED_HP as u32,
            hp_max as u32,
        );
    }

    fn recover(&mut self, slot: usize, chance: u32) {
        let q = &mut self.players[slot];
        q.wounded = false;
        q.wound_until = 0;
        q.rewound_until = self.tick + crate::wound::REWOUND_TICKS;
        q.death_by = 0;
        q.death_cause = 0;
        q.death_item = NO_ITEM;
        q.death_range_cm = 0;
        q.assist_by = 0;
        q.assist_ticks = 0;
        self.events.push(EV_RECOVERED, q.id, chance, q.hp as u32);
    }

    /// A syringe on a downed body (`Command::Treat`): the item must revive,
    /// the target must be down, awake and aimed at in hand reach with
    /// nothing in the way (`assist::ASSIST_REACH_M`, the hand revive's own
    /// reach and occluder test). One unit is spent, the body stands as a won
    /// roll stands it, and the item's heal starts on it. An item that does
    /// not revive is refused as `consume` refuses a non-food; a target out
    /// of reach is silent, as an out-of-reach hand revive is.
    ///
    /// A standing, awake target is [`Self::treat_standing`]'s instead: a
    /// syringe or a bandage on a hurt teammate.
    fn treat(&mut self, slot: usize, inv: usize, target: u32) {
        if let Some(t) = self
            .slot_of(target)
            .filter(|&t| self.standing_other(slot, t))
        {
            self.treat_standing(slot, inv, t);
            return;
        }
        let id = self.players[slot].id;
        let stack = self.players[slot].inv.get(inv).copied().unwrap_or_default();
        let def = self.survival.row(stack.item);
        let Some(def) = def.filter(|_| stack.count > 0 && self.survival.revives(stack.item)) else {
            self.events
                .push(EV_CONSUME_REFUSED, id, survival::REFUSE_C_NOT_FOOD, 0);
            return;
        };
        let Some(t) = self.slot_of(target).filter(|&t| {
            let q = &self.players[t];
            t != slot && q.active && q.wounded && !q.dead && !q.sleeping
        }) else {
            return;
        };
        if !self.reaches_body(slot, t) {
            return;
        }
        let s = &mut self.players[slot].inv[inv];
        s.count -= 1;
        if s.count == 0 {
            *s = ItemStack::default();
        }
        self.events
            .push(EV_CONSUMED, id, ((stack.item as u32) << 16) | inv as u32, 0);
        self.recover(t, 1000);
        let heal_pct = crate::works::knob_pct(
            &self.works_def,
            self.works.unlocks,
            crate::works::KNOB_HEAL_PCT,
        );
        survival::start_heal(def, &mut self.players[t], heal_pct);
    }

    /// Whether `t` is a standing, awake player who is not `slot` itself —
    /// the body a heal on someone else and a give are aimed at.
    fn standing_other(&self, slot: usize, t: usize) -> bool {
        let q = &self.players[t];
        t != slot && q.active && !q.wounded && !q.dead && !q.sleeping
    }

    /// A syringe or a bandage on a standing teammate (`Command::Treat`,
    /// Rust's medical tool used on another player): the item must heal
    /// another (`SurvivalContent::heals_other` — the medkit stays
    /// self-only, refused as a non-food is), and the target must be aimed
    /// at in hand reach with nothing in the way (`reaches_body`, silent
    /// otherwise). A target at full hp with no wound is `REFUSE_C_FULL` to
    /// the healer and spends nothing.
    ///
    /// A syringe lands at once: one is spent and its bleed and heal go on
    /// the target (`survival::medicate`), never its food or water. A
    /// bandage is wrapped on in the healer's hands exactly as one on
    /// themselves is (`survival::begin_use`), and [`Self::land_treat`]
    /// spends it on its tick — the wrap is never skipped on someone else,
    /// or two players could heal each other faster than either can heal
    /// themselves.
    fn treat_standing(&mut self, slot: usize, inv: usize, t: usize) {
        let id = self.players[slot].id;
        let stack = self.players[slot].inv.get(inv).copied().unwrap_or_default();
        let Some(def) = self
            .survival
            .row(stack.item)
            .filter(|_| stack.count > 0 && self.survival.heals_other(stack.item))
        else {
            self.events
                .push(EV_CONSUME_REFUSED, id, survival::REFUSE_C_NOT_FOOD, 0);
            return;
        };
        if !self.reaches_body(slot, t) {
            return;
        }
        let q = &self.players[t];
        if q.hp >= q.hp_max && q.bleed == 0 {
            self.events
                .push(EV_CONSUME_REFUSED, id, survival::REFUSE_C_FULL, 0);
            return;
        }
        if def.use_ticks > 0 {
            let (tick, to) = (self.tick, self.players[t].id);
            let p = &mut self.players[slot];
            let idle = p.use_at == 0;
            if !survival::begin_use(&self.survival, inv, p, tick) {
                self.events
                    .push(EV_CONSUME_REFUSED, id, survival::REFUSE_C_NOT_FOOD, 0);
            } else if idle {
                // A second press mid-wrap does nothing (`begin_use`), so
                // only a wrap this press began is aimed at the target.
                p.use_target = to;
            }
            return;
        }
        self.spend_treat(slot, inv, stack.item, t, def);
    }

    /// The bandage being wrapped on a teammate lands, or is put away. The
    /// hand switched or the item gone cancels it as `survival::tick_use`
    /// does; on its tick the target is checked again — still standing,
    /// awake, in reach and hurt — and only then is one spent. A failed
    /// check spends nothing: a target who walked off, went down or was
    /// healed meanwhile is the healer's wrap wasted, never their bandage.
    fn land_treat(&mut self, i: usize) {
        let p = &self.players[i];
        let inv = p.use_slot as usize;
        let s = p.inv.get(inv).copied().unwrap_or_default();
        if p.frame.sel != p.use_sel || s.count == 0 || s.item != p.use_item {
            survival::clear_use(&mut self.players[i]);
            return;
        }
        if self.tick < p.use_at {
            return;
        }
        let target = p.use_target;
        survival::clear_use(&mut self.players[i]);
        let Some(t) = self.slot_of(target).filter(|&t| self.standing_other(i, t)) else {
            return;
        };
        if !self.reaches_body(i, t) {
            return;
        }
        let q = &self.players[t];
        if q.hp >= q.hp_max && q.bleed == 0 {
            let id = self.players[i].id;
            self.events
                .push(EV_CONSUME_REFUSED, id, survival::REFUSE_C_FULL, 0);
            return;
        }
        if let Some(def) = self.survival.row(s.item) {
            self.spend_treat(i, inv, s.item, t, def);
        }
    }

    /// Spend one of `item` from `slot`'s pack slot `inv` on `t`: the
    /// healer hears `EV_CONSUMED` (who used it, the item and the slot, as
    /// their own eat says it), the target hears `EV_HEALED` (by whom), and
    /// the target's bleed and heal start.
    fn spend_treat(
        &mut self,
        slot: usize,
        inv: usize,
        item: u16,
        t: usize,
        def: survival::ConsumableDef,
    ) {
        let id = self.players[slot].id;
        let s = &mut self.players[slot].inv[inv];
        s.count -= 1;
        if s.count == 0 {
            *s = ItemStack::default();
        }
        self.events
            .push(EV_CONSUMED, id, ((item as u32) << 16) | inv as u32, 0);
        self.events
            .push(EV_HEALED, self.players[t].id, id, item as u32);
        let heal_pct = crate::works::knob_pct(
            &self.works_def,
            self.works.unlocks,
            crate::works::KNOB_HEAL_PCT,
        );
        survival::medicate(def, &mut self.players[t], heal_pct);
    }

    /// Hand up to `count` of inventory slot `inv` to `target`
    /// (`Command::Give`): a standing, awake player — not down, not dead, not
    /// a sleeper, not yourself — aimed at in hand reach with nothing in the
    /// way (`reaches_body`, the syringe's test). What fits in their pack
    /// moves, top-ups first exactly as a payout lands (`inv_add_skinned`,
    /// so a stack keeps its condition and its skin), and the rest stays in
    /// the giver's slot — nothing spills, because a give is a hand-over and
    /// not a drop. The receiver hears `EV_GATHER` (the "+N Item" line) and
    /// the ledger keeps `TRUST_GIVE`.
    ///
    /// A target out of reach or in the wrong state is silent, as a syringe
    /// out of reach is; a pack with no room for any of it is
    /// `REFUSE_M_GIVE`, because the giver pressed a key and is owed why
    /// nothing left their hand. That refusal is a fact about the receiver
    /// told to the giver — their pack had no room for this item — and it is
    /// said on purpose: it is what a hand held out and not taken shows face
    /// to face, and nothing else about their pack is said.
    fn give(&mut self, seat: TrustSeat, slot: usize, inv: usize, count: u16, target: u32) {
        let id = self.players[slot].id;
        let stack = self.players[slot].inv.get(inv).copied().unwrap_or_default();
        if stack.count == 0 || count == 0 {
            return;
        }
        let Some(t) = self
            .slot_of(target)
            .filter(|&t| self.standing_other(slot, t))
        else {
            return;
        };
        if !self.reaches_body(slot, t) {
            return;
        }
        let n = count.min(stack.count);
        // A copy out and back rather than two live borrows of `players`:
        // 30 stacks by value, no allocation.
        let mut pack = self.players[t].inv;
        let added = gather::inv_add_stack(
            &mut pack,
            ItemStack { count: n, ..stack },
            self.gather.stack_max_of(stack.item),
        );
        if added == 0 {
            let addr = inventory::addr(
                inventory::CONT_SELF,
                inv as u8,
                inventory::CONT_SELF,
                inv as u8,
            );
            self.events
                .push(EV_MOVE_REFUSED, id, inventory::REFUSE_M_GIVE, addr);
            return;
        }
        self.players[t].inv = pack;
        let s = &mut self.players[slot].inv[inv];
        s.count -= added;
        if s.count == 0 {
            *s = ItemStack::default();
        }
        let to = self.players[t].id;
        self.events
            .push(EV_GATHER, to, ((stack.item as u32) << 16) | added as u32, 0);
        self.log_trust(seat, id, to, TRUST_GIVE);
    }

    /// Give the bag at `at` from the standing player in `slot` to `target`
    /// (`Command::GiveBag`). The receiver must be seated — awake, asleep or
    /// on the death screen, since a bag is where they will wake next — and
    /// not the giver; anything else is silent, as a give to nobody is. The
    /// bag and the receiver's cap are `Deploys::give_bag`'s verdict, told to
    /// the giver as `EV_DEPLOY_REFUSED`; a landed give is `EV_BAG_GIVEN`.
    fn give_bag(&mut self, slot: usize, at: (u16, u16, u8), target: u32) {
        let id = self.players[slot].id;
        if target == id || self.slot_of(target).is_none() {
            return;
        }
        match self.deploys.give_bag(&self.deploy, id, at, target) {
            Ok(rec) => self.events.push(
                EV_BAG_GIVEN,
                id,
                target,
                crate::deploy::box_key(rec.cx, rec.cz, rec.level, rec.loc),
            ),
            Err(reason) => self.events.push(EV_DEPLOY_REFUSED, id, reason, 0),
        }
    }

    /// Whether `helper`'s look reaches `target`'s body inside hand reach
    /// with nothing in the way — the hand revive's test, shared with a
    /// syringe and a give.
    fn reaches_body(&mut self, helper: usize, target: usize) -> bool {
        let (p, q) = (&self.players[helper], &self.players[target]);
        let ray = crate::assist::ray(&p.body, &p.frame, p.crouched());
        let Some(enter) = crate::assist::aimed(&ray, &q.body) else {
            return false;
        };
        let n = (ray.len_mm / crate::limits::ARROW_STEP_MM as f32) as usize + 1;
        let (stop, _, _) = crate::ranged::world_stop(
            self.seed,
            &self.haven,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            ray.o,
            ray.s,
            n,
            n,
            0.0,
        );
        enter < stop
    }

    /// Validate before and after the player/combat steps. No slot ordering
    /// can complete a revive after its helper moved or was hit this tick.
    fn assist_valid(&mut self, helper: usize, target: usize) -> bool {
        let (p, q) = (&self.players[helper], &self.players[target]);
        if helper == target
            || !p.active
            || p.sleeping
            || p.dead
            || p.wounded
            || !p.body.grounded
            || !crate::assist::holding(&p.frame)
            || !q.active
            || q.dead
            || !q.wounded
            || q.sleeping
            || p.assist_target != q.id
        {
            return false;
        }
        self.reaches_body(helper, target)
    }

    /// A down body's clock, one tick: nothing until `wound_until`, then the
    /// roll. Returns `true` if the roll made a corpse (the slot has been
    /// rebuilt and the caller must not touch it again this tick).
    ///
    /// The odds are re-read off the meters *now* rather than kept from the
    /// fall — the reference's "based on your food and water levels" is a
    /// statement about the roll, and a body that drank on the way down
    /// (it cannot, today, but the rule should not depend on that) would
    /// otherwise be rolled against a stale number. A recovery clears the
    /// four downing facts: the screen they were kept for never opened.
    fn wound_tick(&mut self, slot: usize) -> bool {
        let p = self.players[slot];
        if self.tick < p.wound_until || p.taken {
            return false;
        }
        let chance = crate::wound::recover_chance_pm(
            p.food,
            p.water,
            self.survival.max_food,
            self.survival.max_water,
        );
        if crate::wound::recovers(self.seed, p.id, self.tick, chance) {
            self.recover(slot, chance);
            return false;
        }
        // Roll first: a natural recovery keeps the kit. Only the belt may
        // pay for a failed roll, and it pays one unit without starting the
        // consumable's ordinary heal. The body stands with its crawl hp.
        if let Some(inv) = self.survival.belt_recovery_slot(&p) {
            let stack = &mut self.players[slot].inv[inv];
            let item = stack.item;
            stack.count -= 1;
            if stack.count == 0 {
                *stack = ItemStack::default();
            }
            self.events
                .push(EV_CONSUMED, p.id, ((item as u32) << 16) | inv as u32, 0);
            self.recover(slot, 1000);
            return false;
        }
        self.die(
            slot,
            p.death_by,
            p.death_cause,
            p.death_item,
            p.death_range_cm,
        );
        true
    }

    /// Death, v3: the body falls **and stays down**. What you were carrying
    /// is lying where you fell, the kill is already counted and announced
    /// (combat.rs, survival.rs), and the consequence splits in two — this
    /// half drops the backpack and puts the body on the death screen;
    /// `wake` is the other half and only a `Command::Respawn` reaches it.
    ///
    /// **The wait is the feature.** ALPHA.md §1's respawn flow is "death
    /// screen (who/what killed you — range and weapon, no map position),
    /// choose beach or a bag" — three nouns, and a *choice*. v2 wired the
    /// bag and picked for the player: the nearest ready one always won, so
    /// a body killed at its own doorstep by the raider still standing in it
    /// woke up in that raider's reach with nothing in hand, over and over,
    /// until the bag's cooldown ran out. Choosing the beach is how you
    /// leave a fight you have already lost, and it is the whole reason the
    /// screen has two buttons rather than one.
    ///
    /// No timer releases this state. A body waiting on the screen costs
    /// exactly what a standing one costs — its slot, bounded by
    /// `MAX_PLAYERS` like everything else — and inventing a "you have been
    /// dead long enough" span would be inventing a knob nobody spoke.
    ///
    /// What the corpse keeps is its id, its death count, its position, its
    /// facing and the five facts the screen is made of. Everything else is
    /// `Player::default()` — the inventory went into the bag, and the craft
    /// queue, the heal and the weak-spot chase are destroyed here for the
    /// reasons `wake` records below.
    fn die(&mut self, slot: usize, by: u32, cause: u8, item: u16, range_cm: u16) {
        // A copy of the body as it fell: the bag is built from it after
        // the slot is already being written, and `Player` is `Copy`.
        let mut body = self.players[slot];
        // Fallen in a card doorway: out at the reader now, where the sweep
        // puts the corpse when the leaf shuts on it (`card_door_sweep`), so
        // the bag, the corpse and the death marker go with it. A bag's
        // address is sent once (`Backpacks::stand_up`) and never moves, so
        // one dropped in the leaf was sealed in the stone behind the door.
        let zig = self.haven.ziggurat;
        crate::monument::out_of_leaves(&zig, u32::MAX, &mut body.body);
        // **The announcement and the count live here** (wounded v0), and
        // not at the eight sites that reach the funnel. Until 2026-09-13
        // every kill site pushed `EV_DEATH` itself on the funnel's `died`
        // and `combat::debit` counted the death — which was right while a
        // lethal debit and a corpse were the same event. They are not any
        // more: a lethal blow from an eligible source lays the body down
        // (`down_or_die`), and a kill feed that announced every such blow
        // would credit a kill to a raider whose victim got up a minute
        // later. A death is a corpse, so the corpse's builder says it and
        // counts it, once, and the broadcast lands before the bag drop
        // below for a reason the client owns: `own_bag_pending` is armed
        // by `Death` and spent by the first `BagDropped` after it.
        self.events.push(EV_DEATH, body.id, by, 0);
        let deaths = body.deaths.saturating_add(1);
        self.backpacks
            .drop_for(&self.backpack, &body, self.tick, &mut self.events);
        // The corpse lies behind the feet, where the fallen body's middle
        // is, so the backpack at the feet is its own thing to aim at. Same
        // height as the feet: a body that fell on a floor lies on it.
        let (fx, fz) = crate::yaw_lut::yaw_dir(body.frame.yaw);
        let back = crate::backpack::CORPSE_BACK_M;
        let mut corpse = movement::Body {
            qx: movement::quant_xz(body.body.qx as f32 * POS_XZ_Q - fx * back),
            qy: body.body.qy,
            qz: movement::quant_xz(body.body.qz as f32 * POS_XZ_Q - fz * back),
            ..movement::Body::default()
        };
        // Feet beside a doorway and the middle in it: the corpse goes out
        // at the reader too.
        crate::monument::out_of_leaves(&zig, u32::MAX, &mut corpse);
        let at = (corpse.qx, corpse.qy, corpse.qz);
        self.backpacks
            .drop_corpse(&self.backpack, at, self.tick, &mut self.events);
        self.players[slot] = Player {
            id: body.id,
            active: true,
            body: body.body,
            frame: body.frame,
            hp: 0,
            hp_max: body.hp_max,
            deaths,
            dead: true,
            death_by: by,
            death_cause: cause,
            death_item: item,
            death_range_cm: range_cm,
            // **Carried, and this is the line the whole slice rests on.**
            // `..Player::default()` would clear it, and a killed sleeper
            // that stopped being a sleeper is one the server can no longer
            // find at the owner's next join — so it would fall through to
            // `JoinAs` and hand them back the record they left with, alive,
            // with everything they were carrying. Offline raiding would
            // cost the raider a fight and pay them nothing.
            sleeping: body.sleeping,
            slept_at: body.slept_at,
            // Carried for a different reason, and it is the one this
            // spread had already got wrong once. The backpack takes the
            // inventory, so a corpse holding nothing is correct — but a
            // blueprint is not carried, it is *known*, and `..default()`
            // cleared it here at the instant of death, one door before
            // `wake` could have carried it. Fixing only `wake` would have
            // looked right and shipped a zero.
            //
            // Found 2026-08-15 by `event_roles.rs`'s `known_names_the_
            // holder…`, which starves a body for real rather than setting
            // `dead` by hand — the hand-set version of the same test
            // passed, because it never came through this function.
            known: body.known,
            glyphs: body.glyphs,
            // Carried for `known`'s reason: what a player owns is not in
            // their pockets, so a death does not take it (`skin.rs`).
            skins: body.skins,
            // Rust's rule: hostility "persists across death in an attempt
            // to prevent griefing" — dying is not a way back into the town.
            hostile: body.hostile,
            // THE GATE's respawn point and its cooldown are the person's.
            gate_spawn: body.gate_spawn,
            gate_spawn_at: body.gate_spawn_at,
            // The corpse keeps the life's start and its end, so the server
            // can say how long it lasted, at the death and to an owner who
            // comes back to it later. `max(1)`: 0 means untimed.
            born: body.born,
            died: self.tick.max(1),
            // Rust's death marker: where the feet were, which is where the
            // backpack lies. `wake` carries it into the next life.
            death_at: Some((body.body.qx, body.body.qz)),
            ..Player::default()
        };
        // **What it was wearing goes into the bag with what it was
        // carrying**, and that is the decision `tests/persist.rs`'s field
        // ledger forces into a test rather than into a reviewer's
        // attention. Armor as loot is what makes killing an armored player
        // worth doing; a corpse that keeps its plates is a body nobody
        // fights for. So `worn` is *not* named in the literal above —
        // `..Player::default()` clears it, exactly as it clears `inv` —
        // and this is where it lands instead.
        //
        // Through `drain_spill` rather than by widening `drop_for`'s
        // buffer, and the difference is whether an item can be destroyed.
        // A bag holds `INV_SLOTS`, a full pocket plus two plates is
        // `INV_SLOTS + WEAR_SLOTS`, and merging into the array `drop_for`
        // copies wholesale would drop whatever did not fit. `spill_at`
        // merges into the bag standing in reach — the one the line above
        // just stood up, at distance zero — and stands a second one up for
        // the remainder, so the pack being full costs the killer a walk
        // and never an item. It is the same drain the six existing
        // producers use; this is the seventh, and it is named here for the
        // reason `backpack.rs`'s header names the others.
        let mut shed = [ItemStack::default(); INV_SLOTS];
        shed[..WEAR_SLOTS].copy_from_slice(&body.worn);
        // The guns go with the rest of the pack, loaded and wearing their
        // attachments: both are the gun's own (`combat::GunState`), so the
        // killer loots this rifle as it was fired.
        self.drain_spill(slot, &mut shed);
    }

    /// The other half: you wake up naked **on your own bag if you asked for
    /// one and one of yours is ready**, and on a different beach otherwise.
    ///
    /// **Where that body stands is the difference between building a base
    /// and having one.** Before this, `deploy.rs` placed sleeping bags,
    /// capped them per owner, hashed them into the WAL and decayed them,
    /// and nothing anywhere read one at a death: every death evicted a
    /// player to a blind ring point with no map and no compass to walk
    /// back by, so every session ended where its first death landed (the
    /// merge-gate judge's ranked gap 1,
    /// `findings/archive-prestamp/pass-20260803-064506-04-judge.md`).
    ///
    /// The bag is asked first and the ring is the fallback, which is also
    /// the order of the two `dev_spawn` obeys: `dev_spawn` pins the *ring*
    /// (its doc says so, and `browser_smoke` used it to put two tabs on
    /// one beach), and a bag is not the ring. A shard pinned for testing
    /// still honours a bag its player placed, which is the behaviour the
    /// player would report a bug about otherwise.
    ///
    /// The craft queue and the weak-spot chase are destroyed at the death
    /// and stay destroyed here, deliberately: a queued craft is a promise
    /// to a body that no longer exists, and its inputs were already spent
    /// when it was queued — refunding them into the bag would pay the
    /// killer twice for one farm. Only carried items drop, which is what
    /// DESIGN.md §2 says.
    ///
    /// Content that never armed the ladder (`base_ticks == 0`) still
    /// destroys the inventory outright, which is what this did before the
    /// backpack existed — an inert table can add a rule but must never
    /// silently change one.
    ///
    /// The input frame survives on purpose: it is the client's, not the
    /// world's, and resetting `seq` would lie to prediction about which
    /// input the sim last executed.
    /// Whether this body may wake at THE GATE now: the town stands, the
    /// player has been there, the point is off its cooldown, and they are
    /// not hostile — the sentries would only shoot them where they stood.
    pub fn gate_spawn_ready(&self, p: &Player) -> bool {
        self.haven.town.live && p.gate_spawn && p.hostile == 0 && self.tick >= p.gate_spawn_at
    }

    /// Where a player woken at THE GATE stands: the market street south of
    /// the gate, spread across its width by id so two wakes do not stack.
    fn gate_spawn_pos(&self, id: u32) -> (f32, f32) {
        let (lx, lz) = crate::town::SPAWN_STREET;
        let lx = lx - 3.0 + (id % 7) as f32;
        crate::kit::to_world(&self.haven.town.placed(), lx, lz)
    }

    /// A new body: at THE GATE when asked and ready (Rust's Outpost spawn
    /// point — a request it cannot fill is a beach, never a refusal), else
    /// on the nearest own ready bag when asked, else on the ring.
    fn wake(&mut self, slot: usize, on_bag: bool, at_gate: bool, pick: Option<(u16, u16, u8)>) {
        let body = self.players[slot];
        let (id, deaths, frame) = (body.id, body.deaths, body.frame);
        let gate = at_gate && self.gate_spawn_ready(&body);
        // Nearest own ready bag to where the body fell; the scan spends it
        // for `BAG_COOLDOWN_TICKS`, so a chain of deaths inside one
        // cooldown walks the player's other bags and then the ring. Asked
        // only when the player asked: a bag the beach button did not want
        // must not be spent, or the choice would cost the same either way.
        let (fx, fz) = (
            body.body.qx as f32 * movement::POS_XZ_Q,
            body.body.qz as f32 * movement::POS_XZ_Q,
        );
        let bag = if on_bag && !gate {
            match pick {
                Some(at) => self
                    .deploys
                    .claim_bag_at(&self.deploy, id, at, fx, fz, self.tick),
                None => self.deploys.claim_bag(&self.deploy, id, fx, fz, self.tick),
            }
        } else {
            None
        };
        let woke = match bag {
            _ if gate => {
                let (x, z) = self.gate_spawn_pos(id);
                Body::at(self.seed, &self.haven, x, z)
            }
            Some(rec) => deploy::bag_wake_body(self.seed, &self.haven, self.pieces.cols(), &rec),
            None => {
                let (x, z) = self.spawn_pos_n(id, deaths as u32);
                Body::at(self.seed, &self.haven, x, z)
            }
        };
        let hp = self.combat.player_hp;
        // `known` is the fifth thing a body carries through a death, and
        // it is carried for the same reason `deaths` is: both are ledgers
        // of what the player *did*, not of what they were holding when
        // they fell. A blueprint is bought with JUNK, and JUNK is the
        // scarcest thing on the shard.
        //
        // **It was not carried until 2026-08-15, so dying deleted every
        // blueprint you had paid for.** The mask landed at research v0
        // into `Player`, `Default`, `PlayerSave`, `state_hash` and
        // `worldsave.rs`, and the `..Player::default()` below answered
        // "no, a body does not keep that" without anybody deciding it —
        // the spread's silence is the whole defect. Death is the most
        // common event in the game, so this was the JUNK sink emptying
        // itself on a timer. The gates are `research.rs`'s
        // `a_blueprint_survives_a_death`, `persist.rs`'s
        // `the_carried_decisions_survive_a_real_death`, and
        // `event_roles.rs`'s
        // `known_names_the_holder_then_the_mask_low_half_first`;
        // `persist.rs`'s `every_player_field_is_classified_across_a_death`
        // is why the next field cannot land here silently.
        //
        // (This comment named a `combat.rs` test that has never existed —
        // corrected 2026-08-15. A citation is a claim that something is
        // enforced, so an invented one reads as covered while nothing
        // checks it, which is `CLAUDE.md`'s dead-citation ⚠ exactly. The
        // check when you write one is `ls`, or a grep for the `fn`.)
        let known = body.known;
        self.players[slot] = Player {
            id,
            active: true,
            body: woke,
            frame,
            hp,
            hp_max: hp,
            deaths,
            known,
            glyphs: body.glyphs,
            // The owned skins survive the new body, as `known` does.
            skins: body.skins,
            // Hostility survives the death (Rust's rule, `die`'s note).
            hostile: body.hostile,
            gate_spawn: body.gate_spawn,
            gate_spawn_at: if gate {
                self.tick + GATE_SPAWN_COOLDOWN_TICKS
            } else {
                body.gate_spawn_at
            },
            // A new body, a new life.
            born: self.tick,
            // The marker outlives the corpse: the compass still points at
            // the backpack after the respawn.
            death_at: body.death_at,
            ..Player::default()
        };
        // The new body has no past: a shot favoured back across the death
        // must not find the old one's last steps (`Rewind::forget`).
        self.rewind.forget(slot);
        // A player who starved does not respawn already starving.
        survival::grant(&self.survival, &mut self.players[slot]);
        // **And a player who died does not respawn unable to play**
        // (DECISIONS.md 2026-08-15; `NOW.md` §0die mechanism 3).
        //
        // The kit was fresh-arm-only until here, and `inventory.rs` gave
        // the reason: re-granting "would be an item printer". That was
        // correct arithmetic against a kit worth 900 wood, 500 stone and
        // 100 metal frags, and it is void against one worth a rock and a
        // torch — 10 stone of craftable tools, which is less than one
        // swing of the node the rock opens. What the old reasoning bought
        // instead was the compound §0die names: the inventory drops into a
        // bag where you fell, the bag despawns on its rarity timer, and no
        // kit ever comes back — so one death ended a session for good.
        //
        // **`wake` is where a new body is built**, and this sits beside
        // `survival::grant` for exactly its reason: both restore the floor
        // a body needs to be playable, and neither restores anything the
        // player earned. So the rule is *once per BODY*, not once per
        // character and not once per login.
        //
        // ⚠ **`Command::Respawn` is not the only caller, and a comment
        // here said it was until 2026-08-15.** `grep -n '\.wake(' ` on this
        // file returns two: the respawn command and `seat`'s restore arm
        // when the save is `dead` (a record from the store, which keeps no
        // corpse). Both rebuild the body from `..Player::default()`, so both
        // are new bodies and both are paid: `tests/bag_respawn.rs` and
        // `server/tests/spawn_kit.rs` drive `Command::Respawn`;
        // `persist.rs::a_dead_save_wakes_holding_the_spawn_kit` drives the
        // dead restore. A takeover of a dead sleeper no longer wakes: the
        // owner gets the death screen and answers it with a respawn, which
        // `sleepers.rs` gates in
        // `a_takeover_of_a_dead_body_respawns_holding_the_spawn_kit`.
        //
        // A returning login whose save is ALIVE is the different door and
        // still grants nothing, because a saved character keeps what it
        // saved.
        //
        // It writes slots in order and does not merge, so a bag-spawn
        // respawn that already looted itself gets its slot-0 and slot-1
        // overwritten. That is `grant_kit`'s documented shape rather than
        // an oversight here; the alternative — merging — would make the
        // grant depend on what you were carrying, which is the item
        // printer this comment is about.
        inventory::grant_kit(&self.spawn_kit, &mut self.players[slot]);
        self.seed_air(slot);
        self.events.push(EV_RESPAWN, id, bag.is_some() as u32, 0);
        let fresh = &self.players[slot];
        self.events
            .push(EV_HEALTH, id, fresh.hp as u32, fresh.hp_max as u32);
        survival::announce_vitals(&self.survival, &self.players[slot], &mut self.events);
        self.announce_known(slot);
    }

    /// **The one door into the world for a player**, and there are two
    /// commands behind it: `Join` seats a fresh character, `JoinAs` seats a
    /// saved one. One function rather than two arms, because a second
    /// player-creation path is how the two drift — a field added to the
    /// fresh spawn and forgotten on the restore is a bug no gate here can
    /// see, since both produce a legal `Player`.
    ///
    /// A restore writes the saved fields and **defaults everything the save
    /// does not carry** (`persist.rs` says which and why): the input frame,
    /// the swing cooldown, the weak-spot chase and the craft timer are all
    /// `Player::default()`'s, and the craft timer is then re-armed against
    /// the *current* tick, because the queue survives a restart and its
    /// absolute completion tick cannot.
    fn seat(&mut self, id: u32, save: Option<PlayerSave>) {
        if self.slot_of(id).is_some() {
            return;
        }
        // A genuinely empty slot, or a silent refusal. Eviction is no
        // longer this function's call: it used to take the longest-asleep
        // sleeper on its own authority here, which was right for the world
        // and wrong for persistence — the victim's record was frozen at
        // their leave, so a sleeper raided and then evicted came back from
        // the stale record (`reference/SAVES.md` §9.2's one remaining
        // hole). The server now picks the victim, takes a current save off
        // the live body, and queues `Command::Evict` *ahead of* the join
        // that needs the slot (`ShardCore::connect_as`) — so by the time a
        // legitimate full-shard join reaches this line, the slot is free.
        //
        // A join with no free slot and no eviction ahead of it is refused
        // silently, exactly as a shard full of awake players always was:
        // the accept path already hard-caps connections at the shard
        // limit, so this is a WAL replayed against a diverged world or a
        // server that mis-counted, and neither may seat a body over one
        // that is standing.
        let Some(slot) = self.players.iter().position(|p| !p.active) else {
            return;
        };
        self.slot_hint.put(id, slot);
        match save {
            None => {
                let (x, z) = self.spawn_pos(id);
                let hp = self.combat.player_hp;
                self.players[slot] = Player {
                    id,
                    active: true,
                    body: Body::at(self.seed, &self.haven, x, z),
                    hp,
                    hp_max: hp,
                    born: self.tick,
                    ..Player::default()
                };
                survival::grant(&self.survival, &mut self.players[slot]);
                // The spawn kit, on the FRESH arm only — of this door. A
                // restore keeps what it saved; re-granting on every LOGIN
                // would be an item printer, which is the same reason
                // `survival::grant` is here and not below the match.
                //
                // ⚠ **A respawn is not a login and grants it too** since
                // 2026-08-15 (`wake`, above). Read the two together before
                // moving either: the rule is not "once per character", it
                // is "once per body" — a fresh body gets the floor it needs
                // to play, and a body that already exists gets nothing.
                // Death makes a new body; a login does not.
                //
                // ⚠ **"a restore gets nothing" is true of a LIVE restore
                // only**, which the arm below is not alone in being. A save
                // marked `dead` falls through `Some(s)` and then calls
                // `wake` (~60 lines down), so it takes the kit — correctly,
                // because declining the death screen is choosing the beach
                // and that is a new body. Stated because the sentence above
                // read as covering every restore until 2026-08-15, and the
                // counterexample sits inside the same `match`.
                inventory::grant_kit(&self.spawn_kit, &mut self.players[slot]);
            }
            Some(s) => {
                // Every field named, and no `..Player::default()` — this
                // is `worldsave.rs`'s discipline, moved here because this
                // door had the bug that one was written to prevent.
                //
                // `known` was missing from this list. `PlayerSave` carried
                // the blueprint mask correctly, the codec round-tripped it,
                // and the spread then quietly answered `known: 0` — so a
                // keyed player reconnecting after a restart lost every
                // blueprint they had paid JUNK for, with `test_replay`
                // blind to it (its stream has no `JoinAs`) and
                // `a_blueprint_survives_a_save_and_a_load` blind to it too
                // (it exercises the codec and never seats a world).
                //
                // Named rather than spread, so **a field added to
                // `PlayerSave` stops compiling here** and whoever adds it
                // has to decide whether a returning body remembers it. The
                // default silently answered "no" once already.
                //
                // The fields the save does not carry are still
                // `Player::default()`'s, and deliberately: the input frame,
                // the swing cooldown, the weak-spot chase, the craft timer
                // (re-armed below), the death record and the sleep flags.
                // They are written out here rather than spread so that the
                // list is a decision instead of an omission.
                self.players[slot] = Player {
                    id,
                    active: true,
                    body: s.body,
                    inv: s.inv,
                    // You log off in your armor, you log in in your armor
                    // — `hp`'s sentence, and the alternative would make
                    // closing the game a way to lose a plate.
                    worn: s.worn,
                    jobs: s.jobs,
                    known: s.known,
                    glyphs: s.glyphs,
                    hp: s.hp,
                    hp_max: s.hp_max,
                    deaths: s.deaths,
                    food: s.food,
                    water: s.water,
                    food_acc: s.food_acc,
                    water_acc: s.water_acc,
                    hurt_acc: s.hurt_acc,
                    light_acc: s.light_acc,
                    heal_rem: s.heal_rem,
                    heal_total: s.heal_total,
                    heal_span: s.heal_span,
                    heal_acc: s.heal_acc,
                    // Not from the save, by design (`persist.rs` says
                    // which and why). `dead` is read below rather than
                    // stored: a body that logged off dead wakes on a
                    // beach, so `wake` owns that record, not this one.
                    dead: false,
                    // From the save (wounded v0, store format 6): a body
                    // that was down when its record was taken comes back
                    // down, with its clock. Usually moot — a leaver's body
                    // stays in the world as a sleeper and the roll resolves
                    // there — but a record taken by the autosave sweep mid-
                    // crawl and restored after a wipe of the world would
                    // otherwise stand the player up for free, and `persist.rs`
                    // says why that is the wrong direction.
                    wounded: s.wounded,
                    wound_until: s.wound_until,
                    rewound_until: s.rewound_until,
                    assist_target: 0,
                    assist_by: 0,
                    assist_ticks: 0,
                    frame: InputFrame::default(),
                    next_swing: 0,
                    strike_at: 0,
                    strike_sel: 0,
                    strike_favour: 0,
                    // From the save (store format 9): the rounds were
                    // debited from the pack at the reload, so a record
                    // that forgot them would make logging off a way to
                    // lose a loaded cylinder.
                    // The gun's cone and trigger settle over a restart.
                    bloom: 0,
                    shot_at: 0,
                    shot_due: 0,
                    trigger_spent: false,
                    draw_on: 0,
                    draw_with: NO_ITEM,
                    // Dry and warm: the store's record is a body that left
                    // the world, and it comes back the way a body wakes.
                    wet: 0,
                    chill: 0,
                    cold_acc: 0,
                    heat: 0,
                    air_dc: 0,
                    fel: 0,
                    fel_acc: 0,
                    brew: [crate::exposure::Brew::NONE; crate::exposure::BREW_KINDS],
                    under: 0,
                    // `NO_CELL`, not zero: the weak-spot chase names a
                    // cell and cell 0 is a real one, so a `0` here would
                    // restore a player already half-way through chasing
                    // the weak spot on whatever stands at the origin.
                    ws_cell: NO_CELL,
                    ws_mark: 0,
                    craft_done_at: 0,
                    death_by: 0,
                    death_cause: 0,
                    death_item: NO_ITEM,
                    death_range_cm: 0,
                    sleeping: false,
                    slept_at: 0,
                    // Not from the save: the platform owns what a player
                    // owns (`persist.rs`'s header), and the server states
                    // it after this join (`Command::SkinsOwned`).
                    skins: crate::skin::SkinSet::EMPTY,
                    safe: false,
                    taken: false,
                    hostile: 0,
                    comfort: 0,
                    calm: 0,
                    bleed: 0,
                    bleed_acc: 0,
                    use_at: 0,
                    use_slot: 0,
                    use_sel: 0,
                    use_item: NO_ITEM,
                    use_target: 0,
                    gate_spawn: false,
                    gate_spawn_at: 0,
                    // The save does not carry it: the clock starts here.
                    born: self.tick,
                    died: 0,
                    // Not even for a dead save: a wipe's survivor is one
                    // (`server::wipe::survivor`), and its body is nowhere.
                    death_at: None,
                    seat: 0,
                };
                // A record taken in a card doorway comes back to a door
                // that may be shut.
                self.out_of_shut_leaves(slot);
                craft::rearm(
                    &self.craft,
                    &self.deploy,
                    &self.deploys,
                    self.tick,
                    &mut self.players[slot],
                );
                if s.dead {
                    // A dead record from the store: the corpse is gone (its
                    // sleeper was evicted, or a wipe made this survivor), so
                    // there is no death screen left to come back to — a body
                    // still in the world comes back to its own through
                    // `take_over`. The beach: `wake` re-derives the whole
                    // body from the spawn ring at `deaths` and announces
                    // everything this function would have, so it is the
                    // exit and not a step (`PlayerSave::dead`).
                    self.wake(slot, false, false, None);
                    return;
                }
            }
        }
        // Say it at the door. Health is only ever announced when it
        // changes, so without this a player has no vitals until the first
        // thing that hurts them — which is the one moment a bar is no use.
        // The meters are announced at the door for the same reason.
        self.seed_air(slot);
        let (hp, hp_max) = (self.players[slot].hp, self.players[slot].hp_max);
        if hp > 0 {
            self.events.push(EV_HEALTH, id, hp as u32, hp_max as u32);
        }
        survival::announce_vitals(&self.survival, &self.players[slot], &mut self.events);
        self.announce_known(slot);
    }

    /// State the blueprint mask, whole. The third thing said at a door,
    /// for the same reason as the first two: `known` is only ever
    /// announced when it changes, so without this a returning player has
    /// no blueprints until they buy one — and that is the one moment a
    /// greyed-out recipe they already own is worst.
    ///
    /// **Unconditional, unlike `EV_HEALTH` above.** An empty mask is a
    /// fact too, and the interesting case is a client-core reused across
    /// two characters: a stale mask left standing would offer recipes the
    /// new body has not earned, and the craft gate would then refuse them
    /// at the sim. Saying `0` out loud costs one event per door and makes
    /// the client's copy a statement rather than a residue.
    fn announce_known(&mut self, slot: usize) {
        let (id, mask) = (self.players[slot].id, self.players[slot].known);
        crate::research::state_known(&mut self.events, id, mask);
    }

    /// The slot holding the sleeping body `id`, or `None` — the sleeper
    /// was evicted, killed into a slot somebody else took, or never
    /// existed. A pure read, and the server's whole test before it commits
    /// to `Command::Wake` rather than `JoinAs`.
    pub fn sleeper_slot(&self, id: u32) -> Option<usize> {
        self.slot_of(id).filter(|&s| self.players[s].sleeping)
    }

    /// Whether a sleeping body by this id is still in the world.
    pub fn is_sleeper(&self, id: u32) -> bool {
        self.sleeper_slot(id).is_some()
    }

    /// How many bodies are asleep right now — the population the eviction
    /// policy is drawn from, and a stat the server publishes.
    pub fn sleepers(&self) -> usize {
        self.players
            .iter()
            .filter(|p| p.active && p.sleeping)
            .count()
    }

    /// Every player id the world files anything under, through `f`: each
    /// body's own, the killer on each corpse, every owner — a bag's, a
    /// cupboard's, a box's, a lock's, a turret's, a death bag's, a planted
    /// charge's, a fire's, a plant's — every cupboard crew and lock list,
    /// each arrow lodged in a body, and each works credit. [`World::rekey`]
    /// moves a player's things with them to a new connection id through it,
    /// and the server reads the highest id a saved world still holds through
    /// it (`worldfile::id_floor`), so the two cannot disagree about what a
    /// player owns.
    ///
    /// Arrows in flight and the per-tick scratch are not visited: they live
    /// for a moment, are not saved, and miss the move at worst by one hit.
    pub fn remap_player_ids(&mut self, f: &mut impl FnMut(u32) -> u32) {
        for p in self.players.iter_mut().filter(|p| p.active) {
            p.id = f(p.id);
            p.death_by = f(p.death_by);
        }
        self.deploys.map_ids(f);
        // The turret table caches its deployable's owner and never
        // refreshes a live entry: one left behind shoots its own owner.
        for t in self.turrets.iter_mut() {
            t.owner = f(t.owner);
        }
        for b in self.backpacks.entries_mut() {
            b.owner = f(b.owner);
        }
        self.charges.map_ids(f);
        self.fires.map_ids(f);
        self.spent.map_ids(f);
        for w in self.works.w.iter_mut() {
            w.map_ids(f);
        }
        // A ground plant's owner is its cap's key (`farm::ground_ok`).
        self.farm.map_ids(f);
    }

    /// Everything `from` owns is `to`'s: the same player, back on a new
    /// connection id (`take_over`, `Command::Rekey`). A player id is minted
    /// per connection, so without this every reconnect would orphan every
    /// bag, lock, cupboard and turret its player ever placed. The wallet
    /// behind both ids is the server's to know, never the sim's.
    fn rekey(&mut self, from: u32, to: u32) {
        if from == 0 || to == 0 || from == to {
            return;
        }
        self.remap_player_ids(&mut |id| if id == from { to } else { id });
    }

    /// Seat a returning connection onto the body it left behind.
    ///
    /// **The body wins over the record, and that is the point of the
    /// slice.** A player whose sleeper was killed while they were away
    /// comes back to a dead body, not to the state their leave-save
    /// recorded — restoring the record here is precisely the hole that
    /// would make offline raiding pay nothing.
    ///
    /// **A dead sleeper stays dead** (Rust's rule): logged off on the death
    /// screen, or killed asleep, the owner comes back to the death screen
    /// and chooses — a bag, THE GATE or the beach — with the corpse's facts
    /// still on the record. The server says them to this connection alone
    /// (`SUB_DEAD`), never as `EV_DEATH`: that is the shard-wide kill feed,
    /// and re-emitting it at a join would announce a fresh killing of
    /// somebody who had just logged in. Until 2026-10-15 this woke the body
    /// on a beach instead, which spent the choice for the player.
    fn take_over(&mut self, id: u32, sleeper: u32) {
        let Some(slot) = self.sleeper_slot(sleeper) else {
            return;
        };
        // Refuse only if `id` already names a **different** body. The
        // obvious guard — "refuse if this id is in the world" — is wrong,
        // and wrong in a case that is not exotic: **`id == sleeper` is the
        // ordinary path after a restart.** A player id is
        // `generation << 10 | slot`, and a restart resets the slot table, so
        // the first connection into slot 0 is minted the same id the body
        // saved in slot 0 already carries. That guard turned every
        // first-reconnect-after-a-restart into a silent no-op: the takeover
        // was counted, the wake command was queued, and the body stayed
        // asleep while the player sat in an empty world.
        //
        // Found by `server/tests/world_persist.rs`, which is the only test
        // that has both halves — a saved world and a fresh id space — and
        // could not have been found by either alone.
        if self.slot_of(id).is_some_and(|other| other != slot) {
            return;
        }
        // The body and everything it owns take the new id together: its
        // bags, locks and cupboards are the player's, not the connection's.
        // A death of its own doing (the clock, a fall, a charge it planted)
        // names it too, and the death screen says "Yourself" by comparing.
        self.rekey(sleeper, id);
        let p = &mut self.players[slot];
        p.id = id;
        p.sleeping = false;
        p.slept_at = 0;
        // The frame is the new connection's to fill. Unlike a respawn —
        // which keeps it, because the same client is still holding the same
        // mouse — a takeover is a different session whose input seq starts
        // at 0, and a stale `seq` would tell prediction the sim had already
        // executed inputs this client has not sent (`persist.rs` says the
        // same thing about restoring one from a file).
        p.frame = InputFrame::default();
        // And the owned skins are the new session's to state (`skin.rs`):
        // none until the server reads them again, so a skin sold while the
        // body slept cannot be put on by the sleeper's old answer.
        p.skins = crate::skin::SkinSet::EMPTY;
        // Asleep in a card doorway across a restart: the door shut on it.
        self.out_of_shut_leaves(slot);
        if self.players[slot].dead {
            // Nothing to announce: a corpse has no vitals, and the respawn
            // that answers the screen announces the new body's.
            return;
        }
        // The craft queue survived the sleep; its completion tick did not
        // survive being an absolute number in a world that kept ticking
        // without the player. Re-armed against now, exactly as `JoinAs`
        // does — one rule, two doors.
        craft::rearm(
            &self.craft,
            &self.deploy,
            &self.deploys,
            self.tick,
            &mut self.players[slot],
        );
        // A sleeper's air is as old as its sleep: read it afresh.
        self.seed_air(slot);
        let (hp, hp_max) = (self.players[slot].hp, self.players[slot].hp_max);
        if hp > 0 {
            self.events.push(EV_HEALTH, id, hp as u32, hp_max as u32);
        }
        survival::announce_vitals(&self.survival, &self.players[slot], &mut self.events);
        // The body kept its mask — a takeover never rebuilt the record,
        // which is why this door was the one that did not lose it. The
        // announcement is owed anyway: the *connection* is new even when
        // the body is not, so the client arriving through it knows
        // nothing until told.
        self.announce_known(slot);
    }

    /// The world-side half of two-phase eviction: remove the sleeping body
    /// `id`, exactly as `seat`'s own-authority eviction used to — the slot
    /// goes inactive and the eviction is counted (`evictions` is hashed, so
    /// two shards that evicted different bodies diverge loudly). Everything
    /// else in the record is residue the next `seat` overwrites, invisible
    /// until then because every read of a player — `state_hash` included —
    /// filters on `active` first.
    ///
    /// Only a **sleeping** body: the server picks victims from the sleeper
    /// population, and a replayed stream whose world diverged must refuse
    /// to delete a body somebody is driving (`Command::Evict` says why a
    /// miss is legal).
    fn evict(&mut self, id: u32) {
        let Some(slot) = self.sleeper_slot(id) else {
            return;
        };
        self.players[slot].active = false;
        self.evictions += 1;
    }

    /// Re-apply every door's shut bit to the collision index, after a world
    /// load has replaced both stores.
    ///
    /// **Doors are the seam between the two stores, and the only piece of
    /// derived state a load can get wrong quietly.** A door is a
    /// *deployable* record carrying `open`; what it blocks is a *piece* —
    /// the doorway it was placed in — whose closed-ness lives as a bit in
    /// `Pieces::cols`. `Pieces::restore` rebuilds that index from the piece
    /// records alone and cannot know about doors, so without this pass every
    /// door on the shard comes back walkable while the wire still draws it
    /// shut: a raid that costs nothing, visible to any player, invisible to
    /// `state_hash` (the index is never hashed) and unreachable by any gate
    /// that only compares two runs of the same binary.
    ///
    /// A door places closed, so the bit is `!open` and not `open` — the
    /// same expression `deploy.rs`'s use-toggle writes, deliberately
    /// duplicated rather than shared, because the toggle owns *when* and
    /// this owns *from what*.
    /// The lock's two mirror bits are re-derived in the same pass and for
    /// the same reason (lock v1). `DeployRec::has_lock` and
    /// `DeployRec::locked` are a *view* of `lock.rs`'s store, and a saved
    /// view is a saved cache: the file could carry a locked door whose
    /// lock is not in the file's lock section, and the shard would draw a
    /// locked door that the access check waves everyone through. Deriving
    /// them here means the store is the only thing the save has to get
    /// right, which is the same argument that keeps `Pieces::cols` out of
    /// the file entirely. Every lockable archetype gets the derivation —
    /// a **box** carries the same lock as a door (locks on boxes,
    /// `DOORS.md` §9.8); only the door touches the collision index,
    /// because only a door has a leaf that blocks.
    pub fn rebuild_doors(&mut self) {
        for i in 0..self.deploys.len() {
            let d = self.deploys.entries()[i];
            let arch = self.deploy.defs[d.row as usize].arch;
            if crate::deploy::edge_insert(arch) {
                self.pieces
                    .set_insert(d.cx, d.cz, d.level, d.loc, arch, !d.open);
            }
            // The solid row is the shut bit's twin and derived the same
            // way (deploy collision v0): `Pieces::restore` cleared the
            // index, so every standing body deploy re-blocks here or a
            // loaded shard's furniture is walk-through until re-placed.
            if let Some(solid) = crate::deploy::solid_pose(self.seed, &self.haven, &d, arch) {
                self.pieces.add_solid(solid);
            }
            if !crate::deploy::lockable(arch) {
                continue;
            }
            let lock = self
                .deploys
                .locks()
                .iter()
                .find(|l| l.cx == d.cx && l.cz == d.cz && l.level == d.level && l.loc == d.loc)
                .copied();
            self.deploys
                .set_lock_mirror(i, lock.is_some(), lock.is_some_and(|l| l.locked));
        }
    }

    /// Load a world from a save blob — **the boot path, and only the boot
    /// path** (`worldsave.rs` has the argument in full).
    ///
    /// Call after the content tables are installed and before the first
    /// `tick`. The loaded world is the *origin* of a run, not a mutation
    /// inside one, which is what keeps wall 5 intact without the state
    /// having to ride a command the way `Command::JoinAs` does: there is no
    /// stream yet for it to be inconsistent with.
    ///
    /// On refusal the world is untouched — every field is decoded and
    /// checked before anything is written — so a shard whose save is
    /// corrupt starts a fresh world rather than half of somebody's base.
    pub fn load(&mut self, blob: &[u8]) -> Result<(), crate::worldsave::WorldSaveError> {
        crate::worldsave::decode_into(self, blob)
    }

    /// Bring every stored stack's condition within its item's ceiling, and
    /// say how many moved. **Boot-only, and only after a balance edit**: the
    /// server calls it when the world file was written under other numbers
    /// on the same content layout, so a lowered `condition_max` is the
    /// innocent explanation for an over-ceiling stack (`server/src/cond.rs`
    /// has the policy). Like `load`, it runs before tick 0, so the world it
    /// leaves is the origin of the run.
    pub fn clamp_conditions(&mut self) -> u32 {
        let gc = &self.gather;
        let mut moved = 0u32;
        let mut clamp = |stacks: &mut [ItemStack]| {
            for s in stacks.iter_mut() {
                // A seed's genes and a blueprint's target are data, not
                // wear: the ceiling is what the item may carry.
                let max = gc.cond_cap_of(s.item);
                if s.count > 0 && s.cond > max {
                    s.cond = max;
                    moved += 1;
                }
            }
        };
        for p in self.players.iter_mut().filter(|p| p.active) {
            clamp(&mut p.inv);
            clamp(&mut p.worn);
        }
        for b in self.deploys.boxes_mut() {
            clamp(&mut b.items);
        }
        for b in self.backpacks.entries_mut() {
            clamp(&mut b.items);
        }
        for c in self.world_conts.entries_mut() {
            clamp(&mut c.items);
        }
        moved
    }

    /// This world as a save blob, into a caller-owned buffer at least
    /// [`crate::worldsave::WORLD_SAVE_MAX_BYTES`] long. A pure read, for
    /// the reason [`Self::save_of`] is one.
    pub fn save_world(&self, out: &mut [u8]) -> Result<usize, crate::worldsave::WorldSaveError> {
        crate::worldsave::encode(self, out)
    }

    /// What this shard would remember about `id` if the connection ended
    /// now. `None` ⇒ nobody by that id is in the world.
    ///
    /// **A pure read, and that is the whole design.** The server takes one
    /// at a leave, at a shutdown and on its autosave sweep, and none of
    /// those is a command — so none of them may change the world, or a
    /// replay of the same WAL would diverge from the shard that wrote it
    /// (wall 5). Everything that mutates stays on the `Command` path; this
    /// only looks.
    pub fn save_of(&self, id: u32) -> Option<PlayerSave> {
        self.slot_of(id).map(|s| PlayerSave::of(&self.players[s]))
    }

    /// **The one drain.** Hand whatever a verb could not fit into the
    /// player in `slot` to the ground under that body, merging into a bag
    /// already in reach before minting one. `spill` comes back empty; an
    /// all-empty buffer costs a scan of `INV_SLOTS` and nothing else.
    ///
    /// This is a function rather than two copies of nine lines because the
    /// number of producers went from two to six this pass (a node's yield,
    /// a finished craft, and the four give-backs of `NOW.md` §0sp2), and
    /// **a container with a single-consumer contract needs an owner named
    /// in code** — `CLAUDE.md`'s clean-merge trap, which cost this repo a
    /// silent audio outage when two lanes each added a reader to a ring
    /// that hands each fact over once. The producers write; this drains;
    /// nothing else calls `spill_at`.
    ///
    /// The fall-point is always the body, never the object given back.
    /// `build::demolish`'s doc carries the argument in full: every one of
    /// the six producers refuses beyond `BUILD_REACH_M`, and
    /// `backpack::LOOT_REACH_M` *is* `BUILD_REACH_M`, so the object's own
    /// address is inside the merge reach of the feet by construction and
    /// choosing between them cannot change what a player finds.
    ///
    /// `self.tick` and `World::tick`'s local `tick` are the same value —
    /// the local is bound after the command loop and nothing advances the
    /// field mid-tick — so this reads identically from `apply` and from the
    /// player loop. A bag's expiry would otherwise depend on which caller
    /// stood it up, which the state hash would see.
    fn drain_spill(&mut self, slot: usize, spill: &mut [ItemStack; INV_SLOTS]) {
        if spill.iter().all(|s| s.count == 0) {
            return;
        }
        let (owner, sx, sy, sz) = {
            let p = &self.players[slot];
            (
                p.id,
                p.body.qx,
                p.body.qy + crate::backpack::BAG_Y_OFFSET_Q,
                p.body.qz,
            )
        };
        let tick = self.tick;
        self.backpacks.spill_at(
            &self.backpack,
            &self.gather,
            sx,
            sy,
            sz,
            owner,
            spill,
            tick,
            &self.haven.town,
            &mut self.events,
        );
    }

    /// THE GATE's casino, once a tick after the commands (`casino.rs`): the
    /// wheel starts to turn as its bets shut and pays on the round's last
    /// tick, and a slot machine pays as its reels stop.
    fn casino_step(&mut self) {
        use crate::casino::{wheel_paid, wheel_phase, wheel_segment, SlotSpin, WheelSeat};
        let (round, phase) = wheel_phase(self.tick);
        // The wheel turns for money: a round nobody staked on is silent.
        if phase == crate::casino::WHEEL_OPEN_TICKS && self.casino.seated().next().is_some() {
            let seg = wheel_segment(self.seed, self.arc.salt, round);
            self.events.push(EV_WHEEL_SPIN, round as u32, seg as u32, 0);
        }
        if phase == crate::casino::WHEEL_ROUND_TICKS - 1 {
            let seg = wheel_segment(self.seed, self.arc.salt, round);
            for i in 0..self.casino.seats.len() {
                let seat = self.casino.seats[i];
                if seat.id == 0 {
                    continue;
                }
                self.casino.seats[i] = WheelSeat::default();
                let paid = wheel_paid(&seat, seg);
                self.casino_pay(seat.id, paid);
                self.events
                    .push(EV_WHEEL_PAID, seat.id, seat.staked(), paid);
            }
        }
        for k in 0..self.casino.slots.len() {
            let s = self.casino.slots[k];
            if s.id != 0 && self.tick >= s.done_at {
                self.casino.slots[k] = SlotSpin::default();
                self.casino_pay(s.id, s.pay);
            }
        }
    }

    /// Pay `amount` junk to player `id`: into the pack, and what does not
    /// fit into a bag at their feet — all of it, for a body on the death
    /// screen. A player gone from the island forfeits it.
    fn casino_pay(&mut self, id: u32, amount: u32) {
        let coin = self.deploy.shop_coin;
        if amount == 0 || coin == crate::deploy::NO_SHOP_COIN {
            return;
        }
        let Some(slot) = self.slot_of(id) else {
            return;
        };
        let (cap, cond) = (
            self.gather.stack_max_of(coin),
            self.gather.cond_max_of(coin),
        );
        let amount = amount.min(u16::MAX as u32) as u16;
        let mut spill = [ItemStack::default(); INV_SLOTS];
        let dead = self.players[slot].dead;
        if dead {
            crate::gather::inv_add(&mut spill, coin, amount, cap, cond);
        } else {
            crate::gather::inv_add_spilling(
                &mut self.players[slot].inv,
                &mut spill,
                coin,
                amount,
                cap,
                cond,
            );
            self.announce_spill(slot, &spill);
        }
        self.drain_spill(slot, &mut spill);
    }

    /// Tell the player a give-back (cancel, refund, pick-up, unbolt) spilled
    /// at their feet: `EV_GATHER` with zero added and c the units dropped,
    /// the "pack full — N × Item" line. One event per distinct item, its
    /// stacks summed (a big refund spills as several stacks of one item).
    /// Not inside `drain_spill`: the per-tick gather/craft drain already
    /// announces, and the death shed has nobody to tell.
    fn announce_spill(&mut self, slot: usize, spill: &[ItemStack; INV_SLOTS]) {
        let pid = self.players[slot].id;
        let mut said = [(0u16, 0u32); crate::limits::SPILL_TOASTS_MAX];
        let mut n = 0;
        for s in spill.iter().filter(|s| s.count > 0) {
            if let Some(e) = said[..n].iter_mut().find(|e| e.0 == s.item) {
                e.1 += s.count as u32;
            } else if n < said.len() {
                said[n] = (s.item, s.count as u32);
                n += 1;
            }
        }
        for &(item, units) in &said[..n] {
            // The zero is owed: these units left for the ground (`EV_GATHER`).
            let c = units.min(u16::MAX as u32);
            self.events.push(EV_GATHER, pid, (item as u32) << 16, c);
        }
    }

    /// One frame's non-wire sanitation — `sel` falls back, unknown button
    /// bits are masked. The wire refuses both at decode/accept; a non-wire
    /// command (bot, test, WAL) is clamped instead, and the stored frame is
    /// hashed, so a bit no verb reads must never reach it (NOW.md §5b).
    /// One spelling for `Input` and `InputPair`, so the pair cannot drift
    /// into a laxer door.
    fn sanitize_frame(mut frame: InputFrame) -> InputFrame {
        if frame.sel as usize >= HOTBAR_SLOTS {
            frame.sel = 0;
        }
        frame.buttons &= crate::input::BTN_MASK;
        frame
    }

    /// Install a player's new input frame, and start a bow's draw on the
    /// frame's edge (`ranged::draw`): the aim just pressed, or the hand
    /// changed with it held, puts the shot a full draw away. The relaxed
    /// bow's own push covers the ordinary case; this is the one it cannot
    /// see — a weapon brought up already drawn, which would otherwise loose
    /// on its first tick in the hand.
    fn take_frame(&mut self, slot: usize, frame: InputFrame) {
        use crate::input::BTN_AIM;
        let frame = Self::sanitize_frame(frame);
        let tick = self.tick;
        let p = &mut self.players[slot];
        if frame.buttons & BTN_AIM != 0
            && (p.frame.buttons & BTN_AIM == 0 || p.frame.sel != frame.sel)
        {
            let held = p
                .inv
                .get(frame.sel as usize)
                .filter(|s| s.count > 0)
                .map_or(crate::gather::NO_ITEM, |s| s.item);
            if let Some(def) = self.combat.held_ranged(held) {
                p.next_swing = p.next_swing.max(tick + u64::from(def.draw_ticks));
            }
        }
        p.frame = frame;
    }

    /// `seat` is this command's right to one trust row (`trust.rs`). The
    /// trust-bearing arms (a door, an access op, a container move or loot, a
    /// give) move it into `log_trust`; every other arm drops it unspent.
    fn apply(
        &mut self,
        cmd: &Command,
        seat: TrustSeat,
        removals: &mut usize,
        favour: &mut [u8; MAX_PLAYERS],
        catchup: &mut [Option<InputFrame>; MAX_PLAYERS],
    ) {
        match *cmd {
            Command::Assist { id, target } => {
                if let Some(slot) = self.live_slot_of(id) {
                    self.players[slot].assist_target = target;
                }
            }
            Command::Treat {
                id,
                slot: inv,
                target,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    self.treat(slot, inv as usize, target);
                }
            }
            Command::Give {
                id,
                slot: inv,
                count,
                target,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    self.give(seat, slot, inv as usize, count, target);
                }
            }
            Command::Join { id } => self.seat(id, None),
            Command::JoinAs { id, save } => self.seat(id, Some(save)),
            Command::Leave { id } => {
                // A second `Leave` for a body already asleep is a no-op: it
                // must not restamp `slept_at`, or a duplicate would move a
                // sleeper to the back of the eviction queue.
                if let Some(slot) = self.slot_of(id).filter(|&s| !self.players[s].sleeping) {
                    let now = self.tick;
                    let p = &mut self.players[slot];
                    p.sleeping = true;
                    p.assist_target = 0;
                    p.assist_by = 0;
                    p.assist_ticks = 0;
                    p.slept_at = now;
                    // The last input this body was carrying is dropped down
                    // to its facing. The step below zeroes a sleeper's frame
                    // anyway, so this changes no motion — what it changes is
                    // what the *state* says: a body nobody is driving must
                    // not be recorded as still holding W, or every hash of
                    // it reads as a player mid-sprint.
                    p.frame = InputFrame {
                        seq: p.frame.seq,
                        yaw: p.frame.yaw,
                        pitch: p.frame.pitch,
                        sel: p.frame.sel,
                        ..InputFrame::default()
                    };
                }
            }
            Command::Wake { id, sleeper } => self.take_over(id, sleeper),
            Command::Evict { id } => self.evict(id),
            Command::Rekey { from, to } => {
                if self.slot_of(from).is_none() && self.slot_of(to).is_some() {
                    self.rekey(from, to);
                }
            }
            Command::AdminTeleport { id, to } => {
                // Both bodies resolved before either is touched, and a
                // miss on either is a no-op: `Wake`'s rule, because a WAL
                // replayed against a diverged world must refuse rather
                // than move somebody somewhere nobody is standing.
                if let (Some(from), Some(dest)) = (self.live_slot_of(id), self.live_slot_of(to)) {
                    if from != dest {
                        let body = self.players[dest].body;
                        self.players[from].body = body;
                    }
                }
            }
            Command::Suicide { id } => {
                if let Some(slot) = self.awake_slot_of(id) {
                    let p = self.players[slot];
                    if p.wounded {
                        self.die(
                            slot,
                            p.death_by,
                            p.death_cause,
                            p.death_item,
                            p.death_range_cm,
                        );
                    } else if !p.sleeping {
                        self.die(slot, id, DEATH_BY_HAND, NO_ITEM, 0);
                    }
                }
            }
            Command::AdminGive { id, item, count } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // An unknown row is refused rather than stored: the
                    // stack cap is read off the item table, and an index
                    // past it would be a stack with no rule.
                    if (item as usize) < self.gather.stack_max.len() {
                        let cap = self.gather.stack_max[item as usize];
                        if cap > 0 {
                            let cond = self.gather.cond_max[item as usize];
                            crate::gather::inv_add(
                                &mut self.players[slot].inv,
                                item,
                                count,
                                cap,
                                cond,
                            );
                        }
                    }
                }
            }
            Command::Pay {
                id,
                item,
                count,
                tag,
            } => {
                // Always answered, so the server never waits on a body that
                // died or left between the asking and the paying.
                let outcome = match self.live_slot_of(id) {
                    Some(slot) => {
                        let inv = &mut self.players[slot].inv;
                        if count > 0 && crate::craft::inv_count(inv, item) >= u32::from(count) {
                            crate::craft::inv_take(inv, item, u32::from(count));
                            PAID_DONE
                        } else {
                            PAID_SHORT
                        }
                    }
                    None => PAID_NO_BODY,
                };
                self.events.push(EV_PAID, id, outcome, tag);
            }
            Command::WipeAt { tick } => self.works_def.end_at(tick),
            Command::AdminEnv { weather, time_pm } => {
                let (seed, tick) = (self.seed, self.tick);
                if weather <= crate::weather::PRESET_MAX {
                    self.env.force(seed, tick, weather);
                }
                if time_pm < 1000 {
                    self.env.set_time(tick, time_pm);
                }
            }
            Command::Input {
                id,
                frame,
                favour: want,
            } => {
                if let Some(slot) = self.slot_of(id) {
                    // Clamped, not refused. `pose_at` is already total over
                    // `back` — an out-of-range depth falls back to the live
                    // body — so this is not a safety check but a statement
                    // of the ceiling in one place, next to the ring it
                    // indexes. `REWIND_MAX_TICKS` is 250 ms floored to
                    // whole ticks (`limits.rs`), and the clamp direction is
                    // the conservative one: a forged favour buys the
                    // shooter *less* help, never more.
                    //
                    // Written on `slot_of`, not `live_slot_of`, for the
                    // same reason the frame below is: the arm is one
                    // condition, and a sleeper's verbs do not run anyway.
                    favour[slot] = want.min(crate::rewind::Rewind::max_back());
                    self.take_frame(slot, frame);
                }
            }
            Command::InputPair {
                id,
                prev,
                frame,
                favour: want,
            } => {
                if let Some(slot) = self.slot_of(id) {
                    // `Input`'s arm, with the older frame set aside for the
                    // movement pass. The catch-up is a tick-local exactly
                    // as `favour` is and for `favour`'s reason: it is spent
                    // inside this tick, and a `World` field would put a
                    // network condition into `state_hash`. Here it arrives
                    // in the command, so a replayed WAL reproduces the
                    // double step bit for bit.
                    favour[slot] = want.min(crate::rewind::Rewind::max_back());
                    let prev = Self::sanitize_frame(prev);
                    catchup[slot] = Some(prev);
                    // The older frame's buttons never act, so a click that
                    // rode only in it — a tap the client sent while the
                    // buffer ran deep — would vanish while the client's arm
                    // swung. It acts in the newer frame instead, a tick
                    // late, when the hand has not changed between them.
                    let mut frame = frame;
                    if prev.sel == frame.sel {
                        frame.buttons |= prev.buttons & crate::input::BTN_PRIMARY;
                    }
                    self.take_frame(slot, frame);
                }
            }
            Command::Craft {
                id,
                recipe,
                count,
                skin,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    craft::enqueue(
                        &self.craft,
                        &self.gather,
                        &self.skins,
                        self.works.unlocks,
                        &self.deploy,
                        &self.deploys,
                        self.tick,
                        &mut self.players[slot],
                        recipe,
                        count,
                        skin,
                        &mut self.events,
                    );
                }
            }
            Command::Reskin { id, slot, skin } => {
                if let Some(s) = self.live_slot_of(id) {
                    crate::skin::reskin(
                        &self.skins,
                        &self.deploy,
                        &self.deploys,
                        &mut self.players[s],
                        slot,
                        skin,
                        &mut self.events,
                    );
                }
            }
            Command::GiveBag {
                id,
                cx,
                cz,
                level,
                target,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    self.give_bag(slot, (cx, cz, level), target);
                }
            }
            Command::RepairItem { id, slot } => {
                if let Some(s) = self.live_slot_of(id) {
                    craft::repair_item(
                        &self.craft,
                        &self.gather,
                        &self.deploy,
                        &self.deploys,
                        &mut self.players[s],
                        slot,
                        &mut self.events,
                    );
                }
            }
            Command::SkinsOwned { id, owned } => {
                // Any body carrying the id, awake or asleep: a refresh can
                // land while its owner is still on the death screen, and
                // the set belongs to the person either way.
                if let Some(s) = self.slot_of(id) {
                    self.players[s].skins = owned;
                }
            }
            Command::Research { id, slot } => {
                if let Some(s) = self.live_slot_of(id) {
                    crate::research::study(
                        &self.research,
                        &mut self.players[s],
                        slot,
                        &mut self.events,
                    );
                }
            }
            Command::Unlock { id, recipe } => {
                if let Some(s) = self.live_slot_of(id) {
                    crate::research::unlock(
                        &self.research,
                        &self.craft,
                        &self.deploy,
                        &self.deploys,
                        &mut self.players[s],
                        recipe,
                        &mut self.events,
                    );
                }
            }
            Command::CraftFastTrack { id, index, recipe } => {
                if let Some(slot) = self.live_slot_of(id) {
                    craft::fast_track(
                        &self.craft,
                        &self.deploy,
                        &self.deploys,
                        self.tick,
                        &mut self.players[slot],
                        index,
                        recipe,
                    );
                }
            }
            Command::CraftCancel { id, index, recipe } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    craft::cancel(
                        &self.craft,
                        &self.gather,
                        &self.deploy,
                        &self.deploys,
                        self.tick,
                        &mut self.players[slot],
                        index,
                        recipe,
                        &mut spill,
                    );
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::Place {
                id,
                row,
                cx,
                cz,
                level,
                loc,
                freehand,
                plate,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // A piece may not be built through a deployable that
                    // stands where it would go (free placement). Asked here
                    // because the build verb does not hold the deploy table;
                    // the refusal is the build verb's own "spot taken".
                    let blocked = (row < self.build.piece_count)
                        && deploy::piece_crosses_deploys(
                            self.pieces.cols(),
                            self.deploys.entries(),
                            &self.deploy,
                            self.build.pieces[row as usize].shape,
                            cx,
                            cz,
                            level,
                            loc,
                        );
                    if blocked {
                        self.events
                            .push(EV_BUILD_REFUSED, id, build::REFUSE_B_SPOT, 0);
                    } else {
                        build::place(
                            self.seed,
                            &self.haven,
                            &self.build,
                            &self.deploys,
                            &mut self.pieces,
                            &mut self.players[slot],
                            self.tick,
                            row,
                            cx,
                            cz,
                            level,
                            loc,
                            freehand,
                            plate,
                            &mut self.events,
                        );
                    }
                }
            }
            Command::PlaceAt {
                id,
                row,
                bld,
                level,
                sock,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // `Place`'s rule: never through a deployable.
                    let blocked = row < self.build.piece_count
                        && build::lattice_site(&self.pieces, bld, level, sock).is_ok_and(|site| {
                            deploy::site_crosses_deploys(
                                &self.pieces,
                                self.deploys.entries(),
                                &self.deploy,
                                self.build.pieces[row as usize].shape,
                                &site,
                            )
                        });
                    if blocked {
                        self.events
                            .push(EV_BUILD_REFUSED, id, build::REFUSE_B_SPOT, 0);
                        return;
                    }
                    build::place_at(
                        self.seed,
                        &self.haven,
                        &self.build,
                        &self.deploys,
                        &mut self.pieces,
                        &mut self.players[slot],
                        self.tick,
                        row,
                        bld,
                        level,
                        sock,
                        &mut self.events,
                    );
                }
            }
            Command::PlaceFree {
                id,
                row,
                x_cm,
                z_cm,
                yaw,
                tri,
                plate,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let blocked = row < self.build.piece_count
                        && build::free_site(
                            self.seed,
                            &self.haven,
                            &self.pieces,
                            (x_cm, z_cm),
                            yaw,
                            tri,
                            plate,
                        )
                        .is_ok_and(|site| {
                            deploy::site_crosses_deploys(
                                &self.pieces,
                                self.deploys.entries(),
                                &self.deploy,
                                self.build.pieces[row as usize].shape,
                                &site,
                            )
                        });
                    if blocked {
                        self.events
                            .push(EV_BUILD_REFUSED, id, build::REFUSE_B_SPOT, 0);
                        return;
                    }
                    build::place_free(
                        self.seed,
                        &self.haven,
                        &self.build,
                        &self.deploys,
                        &mut self.pieces,
                        &mut self.players[slot],
                        self.tick,
                        row,
                        (x_cm, z_cm),
                        yaw,
                        tri,
                        plate,
                        &mut self.events,
                    );
                }
            }
            Command::PlaceDeploy {
                id,
                row,
                cx,
                cz,
                level,
                loc,
                pose,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    if !self.deploy_seen(slot, row, (cx, cz, level, loc), pose) {
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                    } else {
                        deploy::place_deploy(
                            self.seed,
                            &self.haven,
                            &self.deploy,
                            &self.build,
                            &mut self.pieces,
                            &mut self.deploys,
                            &mut self.players[slot],
                            self.tick,
                            row,
                            cx,
                            cz,
                            level,
                            loc,
                            pose,
                            &mut self.events,
                        );
                    }
                }
            }
            Command::Feed { id, cx, cz, level } => {
                if let Some(slot) = self.live_slot_of(id) {
                    if !self.hearth_seen(slot, cx, cz, level) {
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                        return;
                    }
                    deploy::feed(
                        &self.deploy,
                        &mut self.deploys,
                        &mut self.players[slot],
                        cx,
                        cz,
                        level,
                        &mut self.events,
                    );
                }
            }
            Command::TakeStock {
                id,
                cx,
                cz,
                level,
                row,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    if !self.hearth_seen(slot, cx, cz, level) {
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                        return;
                    }
                    deploy::take_stock(
                        &self.deploy,
                        &self.gather,
                        &mut self.deploys,
                        &mut self.players[slot],
                        (cx, cz, level),
                        row,
                        &mut self.events,
                    );
                }
            }
            Command::Use {
                id,
                cx,
                cz,
                level,
                loc,
            } => {
                // `awake_slot_of`, not `live_slot_of`: a door is the one
                // verb a downed body keeps (wounded v0).
                if let Some(slot) = self.awake_slot_of(id) {
                    // One key, three verbs, picked by what stands at the
                    // address — the reference's own E menu, where a door
                    // offers open/close and a fire offers ignite/
                    // extinguish. They can never collide: a door lives on
                    // a doorway's edge address and an oven on the plane,
                    // and a research table is a container that is not a
                    // converter (`Deploys::table_index`), so this is a
                    // lookup and not a guess about what the player aimed
                    // at. Which asks first is immaterial: at most one of
                    // them answers for any address.
                    // Down, only the door: research and the oven are hand
                    // work, which `live_slot_of` refuses everywhere else.
                    let down = self.players[slot].wounded;
                    let (eye, feet) = self.hand(slot);
                    let (seed, haven, cols, doors, content) = (
                        self.seed,
                        &self.haven,
                        self.pieces.cols(),
                        self.card_door_bits,
                        &self.deploy,
                    );
                    let reach = |d: &Deploys, i: usize| {
                        crate::reach::clear_box(seed, haven, cols, doors, content, d, i, eye, feet)
                    };
                    let lit = !down
                        && (crate::research::begin(
                            &self.research,
                            &mut self.deploys,
                            &self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                            &mut self.events,
                            reach,
                        ) || crate::oven::toggle(
                            &self.cook,
                            &mut self.deploys,
                            &self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                            &mut self.events,
                            reach,
                        ) || crate::power::toggle(
                            &self.deploy,
                            &self.pieces,
                            &mut self.deploys,
                            &self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                            &mut self.events,
                        ));
                    // A door in plain sight and on this storey, the box
                    // store's rule (`reach.rs`): not through a floor, not
                    // from the room above.
                    let seen = lit
                        || crate::reach::clear_door(
                            seed,
                            haven,
                            cols,
                            doors,
                            content,
                            &self.deploys,
                            (cx, cz, level, loc),
                            eye,
                            feet,
                        );
                    if !seen {
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                    } else if !lit {
                        let owner = deploy::use_door(
                            &self.deploy,
                            &mut self.pieces,
                            &mut self.deploys,
                            &mut self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                            &mut self.events,
                        );
                        // The trust row rides here rather than inside the
                        // verb, and that is the whole reason the verb
                        // returns an owner instead of pushing the event:
                        // `use_door` holds `&mut players[slot]`, so it
                        // cannot also read the roster the presence
                        // question is asked of. One borrow later, this can.
                        if let Some(owner) = owner {
                            self.log_trust(seat, id, owner, TRUST_DOOR);
                        }
                    }
                }
            }
            Command::Demolish {
                id,
                deploy,
                cx,
                cz,
                level,
                loc,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    // A planter with plants in it comes up empty or not at
                    // all, a box's rule (farming v2).
                    let key = deploy::box_key(cx, cz, level, loc);
                    let planted = deploy
                        && self.farm.has_host(key)
                        && self.deploys.box_index(key).is_some_and(|b| {
                            self.deploys.oven_states()[b].arch == deploy::ARCH_PLANTER
                        });
                    // Both arms take what the hand can see, the use verb's
                    // rule: an unlocked bag or turret was lifted through a
                    // wall, a wall taken down from the far side of another.
                    let (eye, _) = self.hand(slot);
                    let seen = if deploy {
                        self.door_seen(slot, (cx, cz, level, loc))
                    } else {
                        crate::reach::sees_piece(
                            self.seed,
                            &self.haven,
                            &self.pieces,
                            self.card_door_bits,
                            (cx, cz, level, loc),
                            eye,
                        )
                    };
                    if !seen {
                        if deploy {
                            self.events
                                .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                        } else {
                            self.events
                                .push(EV_BUILD_REFUSED, id, build::REFUSE_B_REACH, 0);
                        }
                    } else if planted {
                        // Only a hand that could lift it hears it is planted.
                        let why = deploy::pick_up_hand(
                            &self.deploy,
                            &self.pieces,
                            &self.deploys,
                            &self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                        )
                        .err()
                        .unwrap_or(deploy::REFUSE_D_NOT_EMPTY);
                        self.events.push(EV_DEPLOY_REFUSED, id, why, 0);
                    } else if deploy {
                        deploy::pick_up(
                            &self.deploy,
                            &self.gather,
                            &mut self.pieces,
                            &mut self.deploys,
                            &mut self.players[slot],
                            self.tick,
                            cx,
                            cz,
                            level,
                            loc,
                            &mut self.events,
                            &mut spill,
                        );
                    } else {
                        build::demolish(
                            &self.deploy,
                            &self.build,
                            &self.gather,
                            &mut self.pieces,
                            &mut self.deploys,
                            &mut self.players[slot],
                            self.tick,
                            cx,
                            cz,
                            level,
                            loc,
                            removals,
                            &mut self.events,
                            &mut spill,
                        );
                    }
                    // A planter that came up takes nothing of the farm's
                    // with it (pick_up refuses a planted one; this is the
                    // eager half of `farm::step`'s self-heal).
                    if deploy && self.farm.has_host(key) && self.deploys.box_index(key).is_none() {
                        self.farm.uproot_host(key, &mut self.events);
                    }
                    // One buffer for both arms: they are two verbs behind
                    // one command and at most one of them ran.
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::Rotate {
                id,
                cx,
                cz,
                level,
                loc,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    build::rotate(
                        &self.build,
                        &self.deploys,
                        &mut self.pieces,
                        &self.players[slot],
                        self.tick,
                        cx,
                        cz,
                        level,
                        loc,
                        &mut self.events,
                    );
                }
            }
            Command::Access {
                id,
                cx,
                cz,
                level,
                loc,
                op,
                code,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // The one branch: a crew op addresses the hearth on
                    // the cell body, every other op addresses the lock on
                    // a door's edge. `deploy::op_is_crew` is the split,
                    // written once so the wire's range check and this
                    // cannot disagree about which store an op means.
                    // One `TRUST_AUTH` for both stores, because `EV_AUTH`
                    // is already one event for both — the crew and the
                    // lock's list are the same `Roster` answering the same
                    // question.
                    if deploy::op_is_turret(op) {
                        // An auto turret's list (`turret::auth_op`): worked
                        // where its box is opened, under the box's reach.
                        match self
                            .deploys
                            .turret_index(deploy::box_key(cx, cz, level, loc))
                        {
                            Some(i) if self.box_reachable(i, slot) => crate::turret::auth_op(
                                &self.pieces,
                                &mut self.deploys,
                                i,
                                &self.players[slot],
                                op,
                                &mut self.events,
                            ),
                            Some(_) => {
                                self.events
                                    .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0)
                            }
                            None => {
                                self.events
                                    .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_KIND, 0)
                            }
                        }
                    } else if deploy::op_is_crew(op) && !self.hearth_seen(slot, cx, cz, level) {
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                    } else if deploy::op_is_crew(op) {
                        let owner = deploy::crew_op(
                            &mut self.deploys,
                            &self.players[slot],
                            cx,
                            cz,
                            level,
                            op,
                            &mut self.events,
                        );
                        if let Some(owner) = owner {
                            self.log_trust(seat, id, owner, TRUST_AUTH);
                        }
                    } else if !self.door_seen(slot, (cx, cz, level, loc)) {
                        // The use verb's sight rule: a lock is worked where
                        // its door is, never through a floor.
                        self.events
                            .push(EV_DEPLOY_REFUSED, id, deploy::REFUSE_D_REACH, 0);
                    } else {
                        let mut spill = [ItemStack::default(); INV_SLOTS];
                        let owner = deploy::lock_op(
                            &self.deploy,
                            &self.gather,
                            self.pieces.cols(),
                            &mut self.deploys,
                            &mut self.players[slot],
                            cx,
                            cz,
                            level,
                            loc,
                            op,
                            code,
                            self.tick,
                            &mut self.events,
                            &mut spill,
                        );
                        self.announce_spill(slot, &spill);
                        self.drain_spill(slot, &mut spill);
                        if let Some(owner) = owner {
                            self.log_trust(seat, id, owner, TRUST_AUTH);
                        }
                    }
                }
            }
            Command::Upgrade {
                id,
                cx,
                cz,
                level,
                loc,
                material,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    build::upgrade(
                        &self.build,
                        &self.deploys,
                        &mut self.pieces,
                        &mut self.players[slot],
                        cx,
                        cz,
                        level,
                        loc,
                        material,
                        &mut self.events,
                    );
                }
            }
            Command::Repair {
                id,
                deploy,
                cx,
                cz,
                level,
                loc,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    build::repair(
                        &self.build,
                        &self.deploy,
                        &mut self.deploys,
                        &mut self.pieces,
                        &mut self.players[slot],
                        deploy,
                        cx,
                        cz,
                        level,
                        loc,
                        &mut self.events,
                    );
                }
            }
            Command::Throw {
                id,
                deploy,
                cx,
                cz,
                level,
                loc,
            } => {
                // A charge is not thrown from hands wrapping a bandage.
                if let Some(slot) = self
                    .live_slot_of(id)
                    .filter(|&s| !survival::hands_busy(&self.players[s]))
                {
                    if !self.charge_seen(slot, deploy, (cx, cz, level, loc)) {
                        self.events
                            .push(EV_BUILD_REFUSED, id, crate::build::REFUSE_B_REACH, 0);
                    } else {
                        let seal = self
                            .seal_named(deploy, (cx, cz, level, loc))
                            .map(|at| (at.x, at.z));
                        crate::charge::place(
                            &self.build,
                            &self.deploy,
                            &self.combat,
                            &mut self.charges,
                            &self.deploys,
                            &self.pieces,
                            &mut self.players[slot],
                            self.tick,
                            deploy,
                            cx,
                            cz,
                            level,
                            loc,
                            seal,
                            &mut self.events,
                        );
                    }
                }
            }
            Command::Vend { id, offer, times } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let town = self.haven.town;
                    crate::vend::trade(
                        &self.vend,
                        &self.gather,
                        self.works.unlocks,
                        &town,
                        &mut self.players[slot],
                        offer as usize,
                        times,
                        &mut self.events,
                    );
                }
            }
            Command::Wheel { id, colour, stake } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let town = self.haven.town;
                    crate::casino::bet(
                        &mut self.casino,
                        &town,
                        self.deploy.shop_coin,
                        self.tick,
                        &mut self.players[slot],
                        colour,
                        stake,
                        &mut self.events,
                    );
                }
            }
            Command::Slots { id, machine, mult } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let town = self.haven.town;
                    crate::casino::spin(
                        &mut self.casino,
                        &town,
                        self.deploy.shop_coin,
                        self.seed,
                        self.arc.salt,
                        self.tick,
                        &mut self.players[slot],
                        machine,
                        mult,
                        &mut self.events,
                    );
                }
            }
            Command::Sit { id, seat } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let town = self.haven.town;
                    crate::seat::sit(&town, &mut *self.players, slot, seat);
                }
            }
            Command::Wire { id, wire } => {
                if let Some(slot) = self.live_slot_of(id) {
                    crate::power::connect(
                        &self.deploy,
                        &self.power_def,
                        &self.pieces,
                        &mut self.deploys,
                        &self.players[slot],
                        wire,
                        &mut self.events,
                    );
                }
            }
            Command::Unwire { id, key } => {
                if let Some(slot) = self.live_slot_of(id) {
                    crate::power::unwire(
                        &self.deploy,
                        &self.pieces,
                        &mut self.deploys,
                        &self.players[slot],
                        key,
                        &mut self.events,
                    );
                }
            }
            Command::Shop { id, key, act } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let reach = self
                        .deploys
                        .vending_index(key)
                        .map(|i| self.box_reachable(i, slot));
                    crate::shop::apply(
                        &self.deploy,
                        &self.gather,
                        &self.pieces,
                        &mut self.deploys,
                        &mut self.players[slot],
                        key,
                        act,
                        reach,
                        &mut self.events,
                    );
                }
            }
            Command::Extract { id, target, max } => {
                if let Some(slot) = self.live_slot_of(id) {
                    crate::works::extract(
                        &self.works_def,
                        &self.works,
                        &self.haven,
                        &mut self.players[slot],
                        target,
                        max,
                        &mut self.events,
                    );
                }
            }
            Command::Arc {
                id,
                op,
                target,
                arg,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    match op {
                        crate::lore::OP_TALK | crate::lore::OP_READ => crate::lore::act(
                            &self.lore_def,
                            &self.haven,
                            &mut self.players[slot],
                            op,
                            target,
                            arg,
                            &mut self.events,
                        ),
                        crate::mech::OP_TURN => crate::mech::act(
                            &self.mech_def,
                            &mut self.arc,
                            &self.haven,
                            self.seed,
                            self.tick,
                            &self.gather,
                            &mut self.players[slot],
                            target,
                            arg,
                            &mut self.events,
                        ),
                        crate::beacon::OP_CRACK => crate::beacon::crack(
                            &self.beacon_def.coffer,
                            &self.haven,
                            self.tick,
                            self.works.act(&self.works_def),
                            self.works_def.finale().map(|(_, d)| d),
                            &self.players[slot],
                            &mut self.beacons.b[crate::beacon::BEACON_COFFER],
                            &mut self.events,
                        ),
                        _ => crate::works::act(
                            &self.works_def,
                            &mut self.works,
                            &self.haven,
                            self.tick,
                            &mut self.players[slot],
                            op,
                            target,
                            arg,
                            &mut self.events,
                        ),
                    }
                }
            }
            Command::Swipe { id, door } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let z = self.haven.ziggurat;
                    // The lever is pulled from where it can be seen: not
                    // through its own shut door (`monument::swipe`).
                    let (eye, _) = self.hand(slot);
                    let (seed, haven, cols, bits) = (
                        self.seed,
                        &self.haven,
                        self.pieces.cols(),
                        self.card_door_bits,
                    );
                    crate::monument::swipe(
                        &z,
                        &self.cards,
                        &mut self.card_doors,
                        self.tick,
                        &mut self.players[slot],
                        door as usize,
                        &mut self.events,
                        |to| crate::reach::sight(seed, haven, cols, bits, eye, to),
                    );
                    self.card_door_bits = self.door_bits();
                }
            }
            Command::Consume { id, slot: inv } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // A bandage takes its time in the hands
                    // (`survival::begin_use`); food goes down at once.
                    let tick = self.tick;
                    let eaten = self.players[slot]
                        .inv
                        .get(inv as usize)
                        .filter(|s| s.count > 0)
                        .map_or(NO_ITEM, |s| s.item);
                    if eaten != NO_ITEM && eaten == self.beacon_def.signal {
                        crate::beacon::call(
                            self.seed,
                            self.arc.salt,
                            &self.haven,
                            tick,
                            self.works_def.over(),
                            &self.beacon_def,
                            &mut self.players[slot],
                            inv as usize,
                            &self.pieces,
                            &self.deploys,
                            &mut crate::occupy::Occupants {
                                doors: self.card_door_bits,
                                table: &self.scatter,
                                haven: &self.haven,
                                harvested: &self.slot_lives,
                                cache: &mut self.slot_cache,
                            },
                            &mut self.beacons.b[crate::beacon::BEACON_SIGNAL],
                            &mut self.events,
                        );
                    } else if !survival::begin_use(
                        &self.survival,
                        inv as usize,
                        &mut self.players[slot],
                        tick,
                    ) && survival::consume(
                        &self.survival,
                        inv as usize,
                        &mut self.players[slot],
                        &mut self.events,
                        crate::works::knob_pct(
                            &self.works_def,
                            self.works.unlocks,
                            crate::works::KNOB_HEAL_PCT,
                        ),
                    ) {
                        self.leave_seed(slot, eaten);
                    }
                }
            }
            Command::Drop {
                id,
                slot: inv,
                count,
            } => {
                let i = inv as usize;
                if let Some(slot) = self.live_slot_of(id).filter(|_| {
                    // A disarmed backpack module would destroy the drop.
                    self.backpack.base_ticks != 0 && i < INV_SLOTS && count > 0
                }) {
                    let p = &mut self.players[slot];
                    let n = count.min(p.inv[i].count);
                    if n > 0 {
                        let thrown = ItemStack {
                            count: n,
                            ..p.inv[i]
                        };
                        p.inv[i].count -= n;
                        if p.inv[i].count == 0 {
                            p.inv[i] = ItemStack::default();
                        }
                        // Thrown out of the hand to where the sim says it
                        // lands; the flight is a closed form every client
                        // draws alike (`grounditem.rs`'s header).
                        let (body, crouched, yaw, pitch) = {
                            let p = &self.players[slot];
                            (p.body, p.crouched(), p.frame.yaw, p.frame.pitch)
                        };
                        let seed = self.seed;
                        let tick = self.tick;
                        let eye_m = ranged::eye_mm(crouched) as f32 / ranged::MM_PER_M;
                        let haven = &self.haven;
                        let cols = self.pieces.cols();
                        let mut occ = crate::occupy::Occupants {
                            doors: self.card_door_bits,
                            table: &self.scatter,
                            haven,
                            harvested: &self.slot_lives,
                            cache: &mut self.slot_cache,
                        };
                        let throw = crate::grounditem::throw_spot(
                            seed,
                            haven,
                            cols,
                            &mut occ,
                            (body.qx, body.qy, body.qz),
                            eye_m,
                            yaw,
                            pitch,
                        );
                        // Nowhere to land (the sea), or loose stacks
                        // disarmed by content: the bag at the feet.
                        let laid = throw.map_or(0, |(from, rest)| {
                            self.ground_items
                                .toss(&self.backpack, rest, thrown, tick, from)
                        });
                        if laid == 0 {
                            let mut spill = [ItemStack::default(); INV_SLOTS];
                            spill[0] = thrown;
                            self.drain_spill(slot, &mut spill);
                        }
                    }
                }
            }
            Command::Drink { id } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // The one verb that can kill the player who pressed it.
                    // Handled exactly as a clock death and a combat death
                    // are — the callee counts it and announces it, the
                    // caller lays the body down — because `die` needs the
                    // whole world and the verb needs one player.
                    let seed = self.seed;
                    let id = self.players[slot].id;
                    if survival::drink(
                        &self.survival,
                        seed,
                        &mut self.players[slot],
                        &mut self.events,
                    ) == survival::Step::Died
                    {
                        self.die(slot, id, DEATH_BY_SALT, NO_ITEM, 0);
                    }
                }
            }
            Command::Loot { id } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let town = self.haven.town;
                    let (eye, feet) = self.hand(slot);
                    let (seed, haven, cols, doors) = (
                        self.seed,
                        &self.haven,
                        self.pieces.cols(),
                        self.card_door_bits,
                    );
                    let looted = self.backpacks.loot_nearest_where(
                        &self.gather,
                        &town,
                        &mut self.players[slot],
                        &mut self.events,
                        |q| {
                            let at = crate::reach::Target::lying(seed, haven, cols, q);
                            crate::reach::clear_from(seed, haven, cols, doors, eye, feet, at)
                        },
                    );
                    // A bag is a container someone else owns (`TRUST_CONT`):
                    // emptying it with `Loot` is the act `move_item` logs for
                    // one stack, so it mints the same row. Nothing taken is
                    // nothing moved, and `log_trust` drops your own bag and a
                    // carcass's.
                    if let Some(l) = looted.filter(|l| l.took) {
                        self.log_trust(seat, id, l.owner, TRUST_CONT);
                    }
                }
            }
            Command::Pickup { id, target } => {
                if let Some(slot) = self.live_slot_of(id) {
                    // The nearest loose stack in reach — a barrel's scatter
                    // or a landed arrow, which is a loose stack the tick it
                    // comes to rest (`spent.rs`) — or an arrow standing in a
                    // body in reach, your own included, when that is nearer:
                    // Rust's can be pulled out by anyone, and a player clears
                    // their own with `E`. The prompt `E` draws names exactly
                    // what this takes.
                    // An aimed stack still in reach wins outright: the
                    // prompt named it.
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    let aimed = self
                        .ground_items
                        .index_of_id(target)
                        .filter(|&i| self.ground_item_reachable(i, slot));
                    if let Some(i) = aimed {
                        self.ground_items.take_at(
                            i,
                            &self.gather,
                            &mut self.players[slot],
                            &mut spill,
                            &mut self.events,
                        );
                    } else if !self.pull_arrow(slot, &mut spill) {
                        let (eye, feet) = self.hand(slot);
                        let (seed, haven, cols, doors) = (
                            self.seed,
                            &self.haven,
                            self.pieces.cols(),
                            self.card_door_bits,
                        );
                        self.ground_items.take_nearest_where(
                            &self.gather,
                            &mut self.players[slot],
                            &mut spill,
                            &mut self.events,
                            |g| {
                                let at = crate::reach::Target::stack(seed, haven, cols, doors, g);
                                crate::reach::clear_from(seed, haven, cols, doors, eye, feet, at)
                            },
                        );
                    }
                    // A take into a full pack spills at the feet, the same
                    // drain every other payout uses — six producers, one
                    // drain (`backpack.rs`).
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::OpenWorldCont { id, cont } => {
                // An emptied crate is out of the world until it refills.
                let (cx, cz) = ((cont >> 16) as u16, (cont & 0xFFFF) as u16);
                let gone = self.slot_lives.is_harvested(cx, cz);
                if let Some(slot) = self.live_slot_of(id).filter(|_| !gone) {
                    let loot_seed = self.secret_seed();
                    self.world_conts.open(
                        self.seed,
                        loot_seed,
                        &self.scatter,
                        &self.haven,
                        self.pieces.cols(),
                        self.card_door_bits,
                        &self.loot,
                        &self.gather,
                        self.tick,
                        (cont >> 16) as u16,
                        (cont & 0xFFFF) as u16,
                        &self.players[slot],
                        self.works.gate_open(&self.works_def),
                    );
                }
            }
            Command::Pick { id, cell } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let (cx, cz) = ((cell >> 16) as u16, (cell & 0xFFFF) as u16);
                    let s = self.slot_cache.slot(
                        self.seed,
                        &self.scatter,
                        &self.haven,
                        cx as i32,
                        cz as i32,
                    );
                    // In sight of the hand, as every other hand verb is
                    // (`reach::clear_from`): a plant or a pile standing
                    // inside a base was picked through its wall.
                    let (eye, feet) = self.hand(slot);
                    let at = crate::reach::Target::lying(
                        self.seed,
                        &self.haven,
                        self.pieces.cols(),
                        (quant_xz(s.x), quant_y(s.y), quant_xz(s.z)),
                    );
                    let seen = gather::pickable(s.occupant)
                        && crate::reach::clear_from(
                            self.seed,
                            &self.haven,
                            self.pieces.cols(),
                            self.card_door_bits,
                            eye,
                            feet,
                            at,
                        );
                    if seen {
                        let mut spill = [ItemStack::default(); INV_SLOTS];
                        gather::pick(
                            gather::respawn_seed(self.seed, self.arc.salt),
                            self.tick,
                            &self.gather,
                            &mut self.slot_lives,
                            &mut self.events,
                            &mut self.players[slot],
                            &mut spill,
                            cx,
                            cz,
                            &s,
                        );
                        self.drain_spill(slot, &mut spill);
                    }
                }
            }
            Command::Plant {
                id,
                slot: inv_slot,
                host,
                spot,
                qx,
                qz,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    if let Err(why) = self.plant(slot, inv_slot, host, spot, (qx, qz)) {
                        self.events.push(EV_DEPLOY_REFUSED, id, why, 0);
                    }
                }
            }
            Command::Tend { id, plant, act } => {
                if let Some(slot) = self.live_slot_of(id) {
                    if let Err(why) = self.tend(slot, plant, act) {
                        self.events.push(EV_DEPLOY_REFUSED, id, why, 0);
                    }
                }
            }
            Command::Move {
                id,
                cont,
                from_kind,
                from_slot,
                to_kind,
                to_slot,
                count,
            } => {
                if let Some(slot) = self.live_slot_of(id) {
                    self.move_item(
                        seat, slot, cont, from_kind, from_slot, to_kind, to_slot, count,
                    );
                }
            }
            Command::RespawnGate { id } => {
                // `Respawn`'s authority exactly: only a corpse may ask.
                if let Some(slot) = self.slot_of(id) {
                    if self.players[slot].dead {
                        self.wake(slot, false, true, None);
                    }
                }
            }
            Command::Respawn { id, on_bag } => {
                // `slot_of`, not `live_slot_of`: this is the one verb only
                // a corpse may send, and the `dead` test below is the whole
                // of its authority. A press from a standing body — a
                // duplicate, a forged one, a second click on a screen that
                // already closed — does nothing at all rather than moving a
                // live player to a beach.
                if let Some(slot) = self.slot_of(id) {
                    if self.players[slot].dead {
                        self.wake(slot, on_bag, false, None);
                    }
                }
            }
            Command::RespawnAt { id, cx, cz, level } => {
                // `Respawn`'s authority: only a corpse may ask, and the bag
                // named must be its own (`claim_bag_at`).
                if let Some(slot) = self.slot_of(id) {
                    if self.players[slot].dead {
                        self.wake(slot, true, false, Some((cx, cz, level)));
                    }
                }
            }
            Command::Reload { id } => {
                // `live_slot_of`: a corpse and a sleeper do not reload,
                // for the reason `hitscan` restates the same rule — the
                // arm belongs to a body somebody is driving.
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    ranged::reload(
                        self.tick,
                        &self.combat,
                        &self.gather,
                        &mut self.events,
                        &mut self.players[slot],
                        &mut spill,
                    );
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::Unload { id } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    ranged::unload(
                        self.tick,
                        &self.combat,
                        &self.gather,
                        &mut self.events,
                        &mut self.players[slot],
                        &mut spill,
                    );
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::Attach { id, slot: inv } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    crate::attach::attach(
                        &self.combat,
                        &self.gather,
                        &mut self.events,
                        &mut self.players[slot],
                        inv,
                        &mut spill,
                    );
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
            Command::Detach { id, bit } => {
                if let Some(slot) = self.live_slot_of(id) {
                    let mut spill = [ItemStack::default(); INV_SLOTS];
                    crate::attach::detach(
                        &self.combat,
                        &self.gather,
                        &mut self.events,
                        &mut self.players[slot],
                        bit,
                        &mut spill,
                    );
                    self.announce_spill(slot, &spill);
                    self.drain_spill(slot, &mut spill);
                }
            }
        }
    }

    /// One fixed tick: apply at most `MAX_COMMANDS_PER_TICK` commands in
    /// order (overflow policy: defer — the caller keeps the tail), step
    /// every active player in slot order (move, then swing), release due
    /// respawns, stamp the hash on cadence.
    /// One second of wet and cold for slot `i`, on its staggered tick
    /// (weather v0, `exposure.rs`). True when the cold killed the body —
    /// the caller's `continue`, as for the survival clock.
    fn expose(&mut self, i: usize, tick: u64, wx: &crate::weather::Wx, night: bool) -> bool {
        if !self.survival.exposure.armed()
            || self.players[i].taken
            || !(tick + i as u64).is_multiple_of(crate::limits::EXPOSURE_PERIOD_TICKS)
        {
            return false;
        }
        let day_tick = crate::weather::day_tick(tick, &self.env);
        let inp = self.exposure_inputs(i, wx, night, day_tick);
        // The Verdigris first, on its own accumulator: a body can be cold and
        // corroded in one second, and either can kill it.
        let corroded = crate::exposure::corrode(
            &self.survival.exposure,
            &inp,
            &mut self.players[i],
            &mut self.events,
        );
        if corroded == survival::Step::Died {
            let id = self.players[i].id;
            self.die(i, id, DEATH_BY_FEL, NO_ITEM, 0);
            return true;
        }
        let step = crate::exposure::step(
            &self.survival.exposure,
            &inp,
            &mut self.players[i],
            &mut self.events,
        );
        if step == survival::Step::Died {
            let p = &self.players[i];
            let ec = &self.survival.exposure;
            let cause = if p.chill <= ec.hurt_at && p.heat > ec.heat_hurt_at {
                DEATH_BY_HEAT
            } else {
                DEATH_BY_COLD
            };
            let id = p.id;
            self.die(i, id, cause, NO_ITEM, 0);
            return true;
        }
        crate::exposure::burn(
            &self.survival.exposure,
            self.survival.max_food,
            self.survival.max_water,
            &mut self.players[i],
        );
        // The teas steep down a second (clothing v1).
        crate::exposure::steep(&mut self.players[i]);
        false
    }

    /// Pour out the full vessel slot `i` holds (water pass, the reference's
    /// right mouse): it lands [`POUR_AHEAD_M`] ahead and splashes
    /// [`POUR_RADIUS_M`] round, putting out every fire it reaches — a lit
    /// camp fire or furnace, a fire arrow's — and watering what grows there
    /// (`farm::pour`), or with salt water, emptying its tank. The vessel is empty after. False when
    /// the hand holds no full vessel, so the right mouse means nothing here.
    fn pour(&mut self, i: usize) -> bool {
        let p = &self.players[i];
        let sel = p.frame.sel as usize;
        let held = p.inv.get(sel).copied().unwrap_or_default();
        let Some((_, water)) = self
            .survival
            .vessel_water(&held)
            .filter(|(_, w)| held.count == 1 && w.ml > 0)
        else {
            return false;
        };
        let salt = water.salt;
        let (fx, fz) = crate::yaw_lut::yaw_dir(p.frame.yaw);
        let x = p.body.qx as f32 * POS_XZ_Q + fx * POUR_AHEAD_M;
        let z = p.body.qz as f32 * POS_XZ_Q + fz * POUR_AHEAD_M;
        let y = p.body.qy as f32 * POS_Y_Q;
        let id = p.id;
        let r = POUR_RADIUS_M;
        let (eye, feet) = self.hand(i);
        let (seed, cols, doors) = (self.seed, self.pieces.cols(), self.card_door_bits);
        let events = &mut self.events;
        let mut doused = self.fires.douse(x, y, z, r, |f| {
            events.push(EV_FIRE, fire_a(0, f.qx), f.qz as u32, f.qy as u32);
        });
        // The splash reaches only what a hand at the pourer reaches, the
        // press's own rule (`reach::clear_box`: in sight, on its storey).
        // Planar alone, a pour from outside a wall or through a floor put
        // out every furnace and salted every planter within 4 m.
        let mut seen = [0u64; crate::limits::MAX_BOXES.div_ceil(64)];
        for (j, (b, st)) in self
            .deploys
            .boxes()
            .iter()
            .zip(self.deploys.oven_states())
            .enumerate()
        {
            let (bx, bz) = b.xz();
            let (dx, dz) = (bx - x, bz - z);
            if ((crate::oven::OvenState::arch_heats(st.arch) && st.lit)
                || st.arch == deploy::ARCH_PLANTER)
                && dx * dx + dz * dz <= r * r
                && crate::reach::clear_box(
                    seed,
                    &self.haven,
                    cols,
                    doors,
                    &self.deploy,
                    &self.deploys,
                    j,
                    eye,
                    feet,
                )
            {
                seen[j / 64] |= 1 << (j % 64);
            }
        }
        let sees_box = |j: usize| seen[j / 64] >> (j % 64) & 1 != 0;
        let (boxes, ovens) = self.deploys.oven_parts_mut();
        for (j, (b, st)) in boxes.iter().zip(ovens.iter_mut()).enumerate() {
            if crate::oven::OvenState::arch_heats(st.arch) && st.lit && sees_box(j) {
                st.lit = false;
                crate::oven::announce(b.cx, b.cz, b.level, b.loc, false, id, &mut self.events);
                doused += 1;
            }
        }
        let haven = &self.haven;
        let sees_ground = |q: (i32, i32, i32)| {
            let at = crate::reach::Target::lying(seed, haven, cols, q);
            crate::reach::clear_from(seed, haven, cols, doors, eye, feet, at)
        };
        let (boxes, ovens) = self.deploys.oven_parts_mut();
        let watered = crate::farm::pour(
            &self.cook.farm,
            &mut self.farm,
            boxes,
            ovens,
            (x, z),
            r,
            (self.cook.farm.wu_of(water.ml), salt),
            sees_box,
            sees_ground,
        );
        self.players[i].inv[sel].data = 0;
        let c = u32::from(watered) | if salt { survival::POURED_SALT } else { 0 };
        self.events.push(
            EV_DRANK,
            id,
            survival::drank_b(survival::DRANK_POUR, doused),
            c,
        );
        true
    }

    /// Breath for slot `i`, every tick (water pass): a mouth under the
    /// surface spends a tick of air and one out of it gets the whole breath
    /// back in about a second. Past half the air gone the water costs hp, on
    /// [`DROWN_PERIOD_TICKS`], ramping to `drown_hp_per_s` at none — the
    /// reference's oxygen, which kills a full body in about 12 s. True when
    /// it killed the body, the caller's `continue`.
    fn breathe(&mut self, i: usize) -> bool {
        let ec = &self.survival.exposure;
        let air = ec.air_ticks;
        let p = &mut self.players[i];
        if air == 0 {
            return false;
        }
        let feet = p.body.qy as f32 * movement::POS_Y_Q;
        if !movement::mouth_under(feet) {
            p.under = p.under.saturating_sub((air / AIR_BACK_TICKS).max(1));
            return false;
        }
        p.under = (p.under + 1).min(air);
        let half = air / 2;
        if p.under <= half || !(self.tick + i as u64).is_multiple_of(DROWN_PERIOD_TICKS) {
            return false;
        }
        let span = u32::from(air - half).max(1);
        let per_s = u32::from(ec.drown_hp_per_s) * u32::from(p.under - half).min(span) / span;
        let dmg = (per_s * DROWN_PERIOD_TICKS as u32 / crate::limits::TICK_HZ).max(1) as u16;
        let took = combat::hurt_unreduced(p, dmg);
        let (id, hp, hp_max) = (p.id, u32::from(p.hp), u32::from(p.hp_max));
        self.events.push(EV_HEALTH, id, hp, hp_max);
        if took.died {
            self.die(i, id, DEATH_BY_DROWN, NO_ITEM, 0);
            return true;
        }
        false
    }

    /// Fall damage for slot `i`, whose body was `before` ahead of the step
    /// just taken. Called after EVERY `movement::step` a body takes, so a
    /// throttle tick's two steps each answer for their own landing. True
    /// when the landing downed or killed it — the caller's `continue`, as
    /// for the cold.
    ///
    /// A landing is a fall the step stopped: onto ground the body stands
    /// on, or onto a face, which stops it dead (`qvy` 0) but slides it
    /// rather than standing it (`movement::face_fall`), so `grounded` alone
    /// let a drop onto any cliff land free. A rung caught in a fall stops it
    /// the same way. Nothing else zeroes a falling body's speed: gravity
    /// always adds, a ceiling only stops a rise, and water is the sea check
    /// below.
    fn fall(&mut self, i: usize, before: movement::Body) -> bool {
        let body = self.players[i].body;
        let landed = body.grounded || (before.qvy < 0 && body.qvy == 0);
        if before.grounded || !landed {
            return false;
        }
        // The speed going in: last tick's fall plus this tick's gravity.
        let speed = -(before.qvy as f32 * movement::VEL_Q) + movement::GRAVITY * movement::DT;
        if speed <= FALL_SAFE_MPS {
            return false;
        }
        let feet = body.qy as f32 * movement::POS_Y_Q;
        if (crate::terrain::SEA_LEVEL - feet) * 100.0 > FALL_SEA_CM {
            return false;
        }
        let dmg = ((speed - FALL_SAFE_MPS) * FALL_HP_PER_MPS).min(u16::MAX as f32) as u16;
        let p = self.players[i];
        if survival::fall(&mut self.players[i], dmg, &mut self.events) == survival::Step::Died {
            if p.wounded {
                // A downed body's drop only finishes what its downer
                // started: credited under the stored facts, as the
                // bleed-out credits them (`wound_tick`), not to the body.
                self.die(i, p.death_by, p.death_cause, p.death_item, p.death_range_cm);
            } else {
                self.down_or_die(i, p.id, DEATH_BY_FALL, NO_ITEM, 0, false);
            }
            return true;
        }
        false
    }

    /// Read the air at slot `i`'s feet into its `air_dc` now (snow v0), the
    /// reading its first exposure step would take. Called at each door a
    /// body comes through: that step is up to a second away on its stagger,
    /// and until it runs the owner's readout would carry the default's 0 °C,
    /// which the client draws as snow.
    fn seed_air(&mut self, i: usize) {
        let wx = crate::weather::now(self.seed, self.tick, &self.env);
        let day_tick = crate::weather::day_tick(self.tick, &self.env);
        let b = self.players[i].body;
        let x = b.qx as f32 * crate::movement::POS_XZ_Q;
        let z = b.qz as f32 * crate::movement::POS_XZ_Q;
        let feet = b.qy as f32 * crate::movement::POS_Y_Q;
        self.players[i].air_dc = crate::climate::air_dc(
            &self.survival.exposure.air,
            self.seed,
            x,
            z,
            feet - crate::terrain::SEA_LEVEL,
            day_tick,
            &wx,
        );
    }

    /// What the world is doing to slot `i`'s body this second: the weather,
    /// the hour and the air, a roof, the sea at its feet, a fire, a torch.
    pub fn exposure_inputs(
        &self,
        i: usize,
        wx: &crate::weather::Wx,
        night: bool,
        day_tick: u64,
    ) -> crate::exposure::Inputs {
        let p = &self.players[i];
        let x = p.body.qx as f32 * crate::movement::POS_XZ_Q;
        let z = p.body.qz as f32 * crate::movement::POS_XZ_Q;
        let feet = p.body.qy as f32 * crate::movement::POS_Y_Q;
        let roofed = crate::collide::roofed(self.seed, &self.haven, self.pieces.cols(), x, z, feet);
        let sea = crate::terrain::SEA_LEVEL;
        let depth_cm = if feet < sea {
            ((sea - feet) * 100.0).min(u16::MAX as f32) as u16
        } else {
            0
        };
        let ec = &self.survival.exposure;
        let fire = self.near_fire(x, z, feet);
        // The Verdigris at the feet, none on the beach: the coast is
        // survivable even where the corruption reaches the sea. Read only
        // when the meter is armed, so a world without it pays nothing.
        // The heart, the creep and the outbreaks fill it at one rate and the
        // hot spots at their own (`blight.rs`); the vents are the heart's.
        let (fel_pm, hot_pm) = if ec.fel_rise_per_s == 0 || feet < crate::terrain::BEACH_MAX_H {
            (0, 0)
        } else {
            // Read at the ground, not the feet: the coast's fade and the
            // ridges' hold are the terrain's, as the client draws them, so a
            // second storey on a beach or a tower in the front's path is in
            // the same green as the ground under it.
            let now = self.blight_now();
            if crate::blight::within_reach(&now, x, z) {
                let ground = crate::terrain::ground(self.seed, &self.haven, x, z);
                let d = crate::blight::depth(&now, self.seed, x, z, ground);
                ((d.fel * 1000.0) as u16, (d.hot * 1000.0) as u16)
            } else {
                (0, 0)
            }
        };
        let vent = fel_pm >= (crate::terrain::FEL_VENT_AT * 1000.0) as u16
            && crate::terrain::fel(self.seed, x, z) >= crate::terrain::FEL_VENT_AT
            && crate::terrain::fel_vent_near(self.seed, x, z);
        let (by_fire, awake, asleep) = match fire {
            Some(at) if ec.fire_comfort > 0 => {
                let (awake, asleep) = self.company_at(i, at);
                (true, awake, asleep)
            }
            _ => (false, 0, 0),
        };
        let furnish = self.furnish_comfort(x, z, feet);
        let comfort = crate::exposure::comfort_target(ec, by_fire, awake, asleep, furnish);
        // Rust's rain is halved over arid ground (clothing v1).
        let arid_pm = (crate::terrain::aridity(self.seed, x, z) * 1000.0).clamp(0.0, 1000.0) as u16;
        crate::exposure::Inputs {
            rain: crate::weather::local_rain(wx.rain, arid_pm),
            wind: wx.wind,
            night,
            roofed,
            depth_cm,
            fire: fire.is_some(),
            torch: crate::light::is_lit(p, &self.gather),
            comfort,
            max_food: self.survival.max_food,
            max_water: self.survival.max_water,
            air_dc: crate::climate::air_dc(
                &self.survival.exposure.air,
                self.seed,
                x,
                z,
                feet - sea,
                day_tick,
                wx,
            ),
            fel_pm,
            vent,
            hot_pm,
        }
    }

    /// The first lit fire (a campfire, a furnace) near enough to warm a
    /// body standing here, as its `(cx, cz, level, pose)`. Planar reach
    /// from the content, and within a storey (`exposure::fire_reaches`,
    /// which the client's HUD asks too).
    fn near_fire(
        &self,
        x: f32,
        z: f32,
        feet: f32,
    ) -> Option<(u16, u16, u8, crate::footprint::Pose)> {
        let r = self.survival.exposure.heat_radius_cm;
        if r == 0 {
            return None;
        }
        let cols = self.pieces.cols();
        self.deploys
            .boxes()
            .iter()
            .zip(self.deploys.oven_states())
            .filter(|(_, st)| st.lit && crate::oven::OvenState::arch_heats(st.arch))
            .map(|(b, _)| (b.cx, b.cz, b.level, b.pose))
            .find(|&at| {
                crate::exposure::fire_reaches(self.seed, &self.haven, cols, r, at, x, z, feet)
            })
    }

    /// The comfort the furnishings near a body standing here give it, per
    /// mille: the best of the placed deployables whose item has a `furnish`
    /// value (a rug), within its own `furnish_radius_cm` and a storey
    /// (`exposure::fire_reaches`, the fire's reach rule). Two rugs are one
    /// rug's worth: the max, never the sum. Zero when no content row has any.
    pub fn furnish_comfort(&self, x: f32, z: f32, feet: f32) -> u16 {
        let ec = &self.survival.exposure;
        if ec.furnish.iter().all(|&c| c == 0) {
            return 0;
        }
        let have = usize::from(self.deploy.def_count);
        let cols = self.pieces.cols();
        let mut best = 0u16;
        for rec in self.deploys.entries() {
            let Some(def) = self.deploy.defs[..have].get(usize::from(rec.row)) else {
                continue;
            };
            let item = usize::from(def.item);
            let (Some(&c), Some(&r)) = (ec.furnish.get(item), ec.furnish_radius_cm.get(item))
            else {
                continue;
            };
            if c <= best || r == 0 {
                continue;
            }
            let at = (rec.cx, rec.cz, rec.level, rec.pose);
            if crate::exposure::fire_reaches(self.seed, &self.haven, cols, r, at, x, z, feet) {
                best = c;
            }
        }
        best
    }

    /// The other bodies in the same fire's warmth as slot `i`: `(awake,
    /// asleep)`. Rust's campfire comfort rises with company — a quarter a
    /// body, an eighth a sleeper. The dead are not company.
    fn company_at(&self, i: usize, at: (u16, u16, u8, crate::footprint::Pose)) -> (u32, u32) {
        let r = self.survival.exposure.heat_radius_cm;
        let cols = self.pieces.cols();
        let (mut awake, mut asleep) = (0u32, 0u32);
        for (j, q) in self.players.iter().enumerate() {
            if j == i || !q.active || q.dead {
                continue;
            }
            let qx = q.body.qx as f32 * crate::movement::POS_XZ_Q;
            let qz = q.body.qz as f32 * crate::movement::POS_XZ_Q;
            let qf = q.body.qy as f32 * crate::movement::POS_Y_Q;
            if crate::exposure::fire_reaches(self.seed, &self.haven, cols, r, at, qx, qz, qf) {
                if q.sleeping {
                    asleep += 1;
                } else {
                    awake += 1;
                }
            }
        }
        (awake, asleep)
    }

    /// Stand the town's public stations (`town::STATIONS`) as owner-0
    /// deployables. The shard calls it once at boot, after its content is
    /// installed and any save loaded, before the first tick — the origin of
    /// a run, like the load (a replay of the run seeds the same way).
    /// Idempotent, so a loaded world that already holds them is left alone.
    pub fn seed_authored(&mut self) {
        let town = self.haven.town;
        if !town.live {
            return;
        }
        for k in 0..crate::town::STATIONS.len() {
            let Some((name, x, z)) = crate::town::station_world(&town, k) else {
                continue;
            };
            let arch = match name {
                "workbench" => crate::deploy::ARCH_WORKBENCH,
                "research" => crate::deploy::ARCH_RESEARCH,
                "recycler" => crate::deploy::ARCH_RECYCLER,
                _ => continue,
            };
            let cx = (x / crate::build::BUILD_CELL_M) as u16;
            let cz = (z / crate::build::BUILD_CELL_M) as u16;
            crate::deploy::stand_authored(
                self.seed,
                &self.haven,
                &self.deploy,
                &mut self.pieces,
                &mut self.deploys,
                arch,
                cx,
                cz,
                self.tick,
            );
        }
    }

    /// Whether a finale that ends the island has gone and still has whoever
    /// is on the crown.
    fn crown_went(&self) -> bool {
        self.works_def.finale().is_some_and(|(k, d)| {
            let since = self.tick.checked_sub(d.fallback_at);
            d.ends
                && self.works.w[k].state == crate::works::WORK_LIT
                && since.is_some_and(|t| t < crate::works::TAKEN_TICKS)
        })
    }

    /// The town's safe zone, once a tick before anything acts: who stands in
    /// it, who the crown has ([`Player::taken`]), hostility running down, THE GATE's respawn point unlocking for
    /// whoever reaches the town, and a sleeper left inside past
    /// `SAFE_SLEEP_TICKS` killed — Rust's rule, "sleepers are automatically
    /// killed after 20 minutes inside a safe zone". The kill is the
    /// sentries', so the kill feed and the corpse say who did it.
    fn safe_zone(&mut self) {
        let town = self.haven.town;
        let sweep = self.tick.is_multiple_of(crate::limits::TICK_HZ as u64);
        let armed = self.sentry_def.armed();
        let mut overslept = [false; MAX_PLAYERS];
        let (zig, went) = (self.haven.ziggurat, self.crown_went());
        for (i, p) in self.players.iter_mut().enumerate() {
            if !p.active {
                continue;
            }
            let x = p.body.qx as f32 * crate::movement::POS_XZ_Q;
            let z = p.body.qz as f32 * crate::movement::POS_XZ_Q;
            p.safe = crate::town::safe(&town, x, z);
            p.taken = went && {
                let feet = p.body.qy as f32 * crate::movement::POS_Y_Q;
                crate::monument::on_crown(&zig, x, feet, z)
            };
            // Hostility runs down on the clock, asleep or not — except a
            // sleeper's inside the zone, which waits for its owner. Else a
            // fight at the gate ended by running in and logging off before
            // the sentries fired: the guns ignore a sleeper, and the owner
            // woke five minutes later protected.
            if !(p.sleeping && p.safe) {
                p.hostile = p.hostile.saturating_sub(1);
            }
            if p.safe && !p.dead && !p.sleeping {
                p.gate_spawn = true;
            }
            // And a hostile one at once while the guns are armed: the
            // guns ignore a sleeper and restart their lock at each wake, so
            // short reconnects burned the frozen hostility down unshot.
            overslept[i] = sweep
                && p.safe
                && p.sleeping
                && !p.dead
                && ((armed && p.hostile > 0)
                    || self.tick.saturating_sub(p.slept_at) >= SAFE_SLEEP_TICKS);
        }
        for (i, kill) in overslept.iter().enumerate() {
            if *kill {
                let by = mob::mob_id(crate::sentry::SENTRY_SLOT0);
                self.die(i, by, DEATH_BY_MOB, NO_ITEM, 0);
            }
        }
    }

    /// The card doors, once a tick: a door whose time is up does not shut on
    /// a body in its doorway (it waits a second and tries again).
    ///
    /// Only a live, awake body holds it. A sleeper or a corpse left in the
    /// doorway held it for the rest of the wipe (a corpse stays `active`
    /// where it fell), so one swipe, or a walk in behind a swiper and a
    /// logout, opened the card loop to everyone. When the door shuts, any
    /// body its leaf would hold goes out to the reader (`out_of_leaf`).
    fn card_door_sweep(&mut self) {
        let z = self.haven.ziggurat;
        if !z.live {
            return;
        }
        for d in 0..crate::monument::CARD_DOORS {
            let until = self.card_doors[d];
            if until == 0 || self.tick < until {
                continue;
            }
            let blocked = self.players.iter().any(|p| {
                p.active && !p.dead && !p.sleeping && {
                    let x = p.body.qx as f32 * crate::movement::POS_XZ_Q;
                    let wz = p.body.qz as f32 * crate::movement::POS_XZ_Q;
                    let feet = p.body.qy as f32 * crate::movement::POS_Y_Q;
                    crate::monument::in_doorway(&z, d, x, wz, feet)
                }
            });
            if blocked {
                self.card_doors[d] = self.tick + crate::limits::TICK_HZ as u64;
                continue;
            }
            self.card_doors[d] = 0;
            for p in self.players.iter_mut().filter(|p| p.active) {
                crate::monument::out_of_leaf(&z, d, &mut p.body);
            }
        }
        self.card_door_bits = self.door_bits();
    }

    /// The open mask every collision reads (`kit::blocks_local`): the card
    /// doors swiped open, the labs' while THE SEVERED GATE is open
    /// (`lab::door_bits`), and a seal that has been blown.
    fn door_bits(&self) -> u32 {
        let mut bits = crate::monument::open_bits(&self.card_doors, self.tick)
            | crate::lab::door_bits(self.works.gate_open(&self.works_def));
        for (k, s) in self.seals.iter().enumerate() {
            if s.open_until != 0 {
                bits |= crate::lab::seal_bit(k);
            }
        }
        bits
    }

    /// The shut seal a charge's address names, if this island has it.
    fn seal_named(&self, deploy: bool, addr: (u16, u16, u8, u8)) -> Option<crate::lab::SealAt> {
        let k = crate::lab::seal_of(deploy, addr)?;
        if self.seals[k].open_until != 0 {
            return None;
        }
        crate::lab::seal_at(&self.haven.marks, k)
    }

    /// Take a tick's blasts off the shut seals; one that has had enough
    /// stands open for `SealDef::open_ticks`.
    fn hurt_seals(&mut self, owed: &[u16; crate::limits::MAX_LABS]) {
        let def = self.works_def.seal;
        for (s, &dmg) in self.seals.iter_mut().zip(owed) {
            if dmg == 0 || def.hp == 0 || s.open_until != 0 {
                continue;
            }
            s.dmg = s.dmg.saturating_add(dmg);
            s.hurt_at = self.tick;
            if s.dmg >= def.hp {
                s.dmg = 0;
                s.open_until = self.tick + u64::from(def.open_ticks.max(1));
            }
        }
        self.card_door_bits = self.door_bits();
    }

    /// The labs' seals, once a tick, [`Self::card_door_sweep`]'s rules. One
    /// whose time is up waits a little (`lab::SEAL_GRACE_TICKS`) while
    /// somebody awake is past it or in its doorway, then shuts whole, puts
    /// whoever is left there out in the hall, and has its keeper standing
    /// behind it again. A shut one has nobody awake past it, so only a breach
    /// ever opens it, and it forgets damage that was not followed up.
    fn seal_sweep(&mut self) {
        for k in 0..crate::limits::MAX_LABS {
            let Some(at) = crate::lab::seal_at(&self.haven.marks, k) else {
                continue;
            };
            let was = self.seals[k];
            if was.open_until == 0 {
                if was.dmg > 0
                    && self.tick >= was.hurt_at + u64::from(self.works_def.seal.mend_ticks)
                {
                    self.seals[k] = crate::lab::Seal::default();
                }
                for slot in 0..MAX_PLAYERS {
                    if self.past_seal(k, slot) {
                        self.put_in_hall(&at, slot);
                    }
                }
                continue;
            }
            if self.tick < was.open_until {
                continue;
            }
            let held = (0..MAX_PLAYERS).any(|slot| {
                let p = &self.players[slot];
                self.past_seal(k, slot)
                    || p.active
                        && !p.dead
                        && !p.sleeping
                        && self
                            .off_seal(k, slot)
                            .is_some_and(|d| d <= crate::collide::CAPSULE_RADIUS_M)
            });
            if held && self.tick < was.open_until + crate::lab::SEAL_GRACE_TICKS {
                continue;
            }
            self.seals[k] = crate::lab::Seal::default();
            for slot in 0..MAX_PLAYERS {
                if self.players[slot].active {
                    self.out_of_seal(k, &at, slot);
                }
            }
            if let Some(i) = crate::lab::keeper(k) {
                self.keeper_back(mob::LAB_SLOT0 + i);
            }
        }
    }

    /// Whether `slot` is somebody awake in what lab `k`'s seal keeps.
    fn past_seal(&self, k: usize, slot: usize) -> bool {
        let p = &self.players[slot];
        p.active && !p.dead && !p.sleeping && {
            let (x, y, z) = p.body.at_m();
            crate::lab::in_vault(&self.haven.marks, k, x, y, z)
        }
    }

    /// How far a body's middle is off lab `k`'s seal, metres.
    fn off_seal(&self, k: usize, slot: usize) -> Option<f32> {
        let (x, y, z) = self.players[slot].body.at_m();
        crate::lab::seal_dist(&self.haven.marks, k, x, y + 0.9, z)
    }

    /// Put a body a shut seal may not hold out in front of it: one in its
    /// leaf, which would walk on through (`monument::out_of_leaf` has why),
    /// and one that woke past it, or a night asleep in there would be worth
    /// a breach.
    fn out_of_seal(&mut self, k: usize, at: &crate::lab::SealAt, slot: usize) {
        let in_leaf = self
            .off_seal(k, slot)
            .is_some_and(|d| d < crate::collide::CAPSULE_RADIUS_M);
        if in_leaf || self.past_seal(k, slot) {
            self.put_in_hall(at, slot);
        }
    }

    /// Stand a body in the hall, a metre in front of a seal.
    fn put_in_hall(&mut self, at: &crate::lab::SealAt, slot: usize) {
        let (x, y, z) = at.off(1.0, 0.0);
        self.players[slot].body = crate::movement::Body {
            qx: crate::movement::quant_xz(x),
            qy: crate::movement::quant_y(y),
            qz: crate::movement::quant_xz(z),
            qvy: 0,
            grounded: true,
        };
    }

    /// Stand a seal's keeper up at its post, whole, wherever it was.
    fn keeper_back(&mut self, slot: usize) {
        if !self.mobs.m[slot].homed || !self.works.gate_open(&self.works_def) {
            return;
        }
        let def = self.mob_now().def(self.mobs.m[slot].kind);
        if def.hp > 0 {
            mob::post(self.seed, &self.haven, slot, &mut self.mobs.m[slot], &def);
        }
    }

    /// A body arriving in the world (a restore, a sleeper woken) out of any
    /// shut card door's leaf, and out from behind a shut seal. `card_doors`
    /// is not saved, so after a restart every door is shut on whoever slept
    /// in its doorway.
    fn out_of_shut_leaves(&mut self, slot: usize) {
        let z = self.haven.ziggurat;
        crate::monument::out_of_leaves(&z, !self.card_door_bits, &mut self.players[slot].body);
        for k in 0..crate::limits::MAX_LABS {
            if self.seals[k].open_until != 0 {
                continue;
            }
            if let Some(at) = crate::lab::seal_at(&self.haven.marks, k) {
                self.out_of_seal(k, &at, slot);
            }
        }
    }

    pub fn tick(&mut self, commands: &[Command]) {
        self.slot_hint.rebuild(&*self.players);
        self.events.clear();
        self.trust.clear(self.tick);
        self.safe_zone();
        self.card_door_sweep();
        self.seal_sweep();
        // Every tick, not only after a sweep: the labs' bit follows the Gate.
        self.card_door_bits = self.door_bits();
        // The tick's structural removal budget is minted **before** the
        // commands rather than after them, because since demolish v1 a
        // command can take a piece out of the store and seed a cascade —
        // so the verbs and the sweep spend one allowance between them.
        // Two budgets would be two caps and therefore no cap.
        let mut removals = MAX_REMOVALS_PER_TICK;
        // How far back each slot's verbs may look this tick, in ticks.
        //
        // Minted here beside `removals` and for the same reason: it is
        // spent and forgotten inside one tick, so it is a tick-local and
        // never a `World` field. Storing it would put a latency-derived
        // number into `state_hash` and `persist.rs`, and a replay of the
        // same command stream would then have to reproduce a network
        // condition — which is the determinism violation wall 5 forbids.
        // Here the favour arrives *in the command*, so the WAL already
        // carries everything a replay needs.
        //
        // Zero is the floor and the default, in three places at once: a
        // slot nobody sent an input for this tick, a slot whose input
        // arrived with `favour: 0`, and every non-server construction of
        // `Command::Input`. Zero means `pose_at` returns the live body,
        // which is the behaviour that predates lag compensation.
        let mut favour = [0u8; MAX_PLAYERS];
        // The throttle's older frame, per slot — `favour`'s shape, minted
        // and spent inside this one tick for `favour`'s stated reason (a
        // `World` field here would hash a network condition). ~1.4 KB of
        // stack, zero allocation; wasm's shadow stack holds it with three
        // orders of magnitude to spare.
        let mut catchup: [Option<InputFrame>; MAX_PLAYERS] = [None; MAX_PLAYERS];
        for cmd in commands.iter().take(MAX_COMMANDS_PER_TICK) {
            // The trust ring's bound, link 2 (`trust.rs`): one seat per
            // applied command, minted here and nowhere else.
            let seat = self.trust.seat();
            self.apply(cmd, seat, &mut removals, &mut favour, &mut catchup);
        }
        self.casino_step();
        // Every column the commands opened gets its terrain band memoized
        // before the walks below ask for floors (`ColIndex::fill_bands`) —
        // a compare on a tick that built nothing.
        self.pieces.fill_bands(self.seed, &self.haven);
        // One helper per target. Existing ownership wins; otherwise lowest
        // slot wins. Two hands never add their time together.
        let mut assisting = [None; MAX_PLAYERS];
        let before: [_; MAX_PLAYERS] =
            core::array::from_fn(|i| (self.players[i].body, self.players[i].hp));
        for (target, chosen) in assisting.iter_mut().enumerate() {
            if !self.players[target].active || !self.players[target].wounded {
                continue;
            }
            let previous = self.slot_of(self.players[target].assist_by);
            if let Some(helper) = previous.filter(|&h| self.assist_valid(h, target)) {
                *chosen = Some(helper);
            } else {
                for helper in 0..MAX_PLAYERS {
                    if self.assist_valid(helper, target) {
                        *chosen = Some(helper);
                        break;
                    }
                }
            }
            if chosen.is_some() {
                // Suspend exactly the time held. An interrupted attempt leaves
                // the remaining wound window intact rather than rolling now.
                self.players[target].wound_until += 1;
            }
        }
        let seed = self.seed;
        let secret = self.secret_seed();
        let tick = self.tick;
        // A sapling's size is measured at this tick (tree growth v0).
        self.slot_lives.set_now(tick);
        // A worn ore node stands at its stage's height (`ORE_STAGE_TOP_PM`).
        self.slot_lives.set_ore_hits(&self.gather);
        // The weather and the hour this tick (weather v0): the players'
        // exposure reads them in the loop below, the animals after it.
        let wx = crate::weather::now(seed, tick, &self.env);
        let day_tick = crate::weather::day_tick(tick, &self.env);
        let night = is_night(day_tick);
        // The tick's structural removal budget, spent by every path that
        // takes a piece out of the store — a raider's killing blow below,
        // the decay sweep, the support backstop, and every cascade they
        // seed. A tick-local, reset here with the ring it protects: a
        // removal that finds it empty is deferred to a later tick, never
        // dropped, so this bounds latency and not what comes down.
        //
        // Deliberately not a `World` field. It is spent and forgotten
        // inside one tick exactly as `events` is, and a store that lives
        // across ticks is a store `state_hash` has to answer for. Minted
        // at the top of `tick` since demolish v1 — see there.
        // Slot order, and inside a slot: move, swing, craft. The swing is
        // one arm — `gather::swing` gets first claim on it (a tree in
        // reach is always the nearer target) and hands it on only when
        // nothing standing absorbed it.
        // Iterated over the favour array rather than `0..MAX_PLAYERS`, which
        // is the same slot order — the array is exactly `MAX_PLAYERS` wide
        // and is never written inside this loop, only by `apply` above.
        for (i, &granted) in favour.iter().enumerate() {
            if !self.players[i].active {
                continue;
            }
            // Only a live, awake, standing-up body sits (`seat.rs`).
            {
                let p = &mut self.players[i];
                if p.dead || p.sleeping || p.wounded {
                    p.seat = 0;
                }
            }
            // A body on the death screen is still a body: it falls and it
            // settles, so a player killed off a roof lands on the ground
            // the screen's next respawn will not be measured from. What it
            // does not do is act — the frame is zeroed rather than the step
            // skipped, and that ordering is what keeps the client's own
            // predictor in agreement about a corpse it can still see.
            if self.players[i].dead {
                let frame = InputFrame {
                    seq: self.players[i].frame.seq,
                    yaw: self.players[i].frame.yaw,
                    pitch: self.players[i].frame.pitch,
                    sel: self.players[i].frame.sel,
                    ..InputFrame::default()
                };
                movement::step_scaled(
                    seed,
                    &self.haven,
                    self.pieces.cols(),
                    &mut crate::occupy::Occupants {
                        doors: self.card_door_bits,
                        table: &self.scatter,
                        haven: &self.haven,
                        harvested: &self.slot_lives,
                        cache: &mut self.slot_cache,
                    },
                    &mut self.players[i].body,
                    &frame,
                    1.0,
                );
                continue;
            }
            // A sleeper: alive, in the world, and driving nothing.
            //
            // The clock runs — that is what "keeps its metabolism" costs,
            // and it is the reason logging off is no longer free: a body
            // left standing long enough starves, dies where it stands and
            // drops its bag through the same `die` every other death takes.
            // What it does not do is act, so the arm, the craft queue and
            // the bow are all skipped and the frame handed to `movement` is
            // zeroed rather than the step skipped — the same shape the
            // death screen above uses, and for the same reason: a body that
            // stopped falling when its owner disconnected would hang in the
            // air over a base that decayed out from under it. The same for
            // a ladder's rungs, which a sleeper, a corpse and a downed body
            // have no hands on (`movement::step_scaled`).
            if self.players[i].sleeping {
                gather::strike_due(tick, &mut self.players[i]);
                // Nobody is holding the bandage any more.
                survival::clear_use(&mut self.players[i]);
                if self.clock(i) {
                    continue;
                }
                // A sleeper that was down when its owner left keeps its
                // clock: the roll comes at `wound_until` exactly as it
                // would have with them watching, because logging off
                // must not be a way to stop the die from being cast.
                if self.players[i].wounded && self.wound_tick(i) {
                    continue;
                }
                let frame = InputFrame {
                    seq: self.players[i].frame.seq,
                    yaw: self.players[i].frame.yaw,
                    pitch: self.players[i].frame.pitch,
                    sel: self.players[i].frame.sel,
                    ..InputFrame::default()
                };
                let falling = self.players[i].body;
                movement::step_scaled(
                    seed,
                    &self.haven,
                    self.pieces.cols(),
                    &mut crate::occupy::Occupants {
                        doors: self.card_door_bits,
                        table: &self.scatter,
                        haven: &self.haven,
                        harvested: &self.slot_lives,
                        cache: &mut self.slot_cache,
                    },
                    &mut self.players[i].body,
                    &frame,
                    1.0,
                );
                // It lands as hard as it would have awake: logging off
                // mid-fall must not be a parachute.
                if self.fall(i, falling) {
                    continue;
                }
                // A sleeper floats, but one left on a sunken floor drowns.
                self.breathe(i);
                continue;
            }
            // Down (wounded v0): the clock, the roll, the crawl, and none
            // of the verbs. The clock first for the live body's reason
            // below; the roll before the step so a body that dies on it
            // does not also crawl a tick; the crawl on the same frame the
            // client's predictor crawls (`wound::crawl_frame`), which is
            // what keeps the two agreeing about a body on the ground. The
            // arm, the bow, the craft queue and the torch are skipped as
            // a sleeper's are — a downed player has dropped what they
            // held, and `held` on the wire says so (`server/core.rs`).
            if self.players[i].wounded {
                gather::strike_due(tick, &mut self.players[i]);
                if self.clock(i) {
                    continue;
                }
                // Wet and cold (weather v0): a body on the ground in the
                // rain is exactly the body that should be feeling it.
                if self.expose(i, tick, &wx, night) {
                    continue;
                }
                if self.wound_tick(i) {
                    continue;
                }
                // A downed body falls as hard as a standing one, step by
                // step as the live branch below does.
                let mut falling = self.players[i].body;
                if let Some(prev) = catchup[i] {
                    let prev = crate::wound::crawl_frame(&prev);
                    movement::step_scaled(
                        seed,
                        &self.haven,
                        self.pieces.cols(),
                        &mut crate::occupy::Occupants {
                            doors: self.card_door_bits,
                            table: &self.scatter,
                            haven: &self.haven,
                            harvested: &self.slot_lives,
                            cache: &mut self.slot_cache,
                        },
                        &mut self.players[i].body,
                        &prev,
                        1.0,
                    );
                    if self.fall(i, falling) {
                        continue;
                    }
                    falling = self.players[i].body;
                }
                let frame = crate::wound::crawl_frame(&self.players[i].frame);
                movement::step_scaled(
                    seed,
                    &self.haven,
                    self.pieces.cols(),
                    &mut crate::occupy::Occupants {
                        doors: self.card_door_bits,
                        table: &self.scatter,
                        haven: &self.haven,
                        harvested: &self.slot_lives,
                        cache: &mut self.slot_cache,
                    },
                    &mut self.players[i].body,
                    &frame,
                    1.0,
                );
                if self.fall(i, falling) {
                    continue;
                }
                // A body down in the water still has to breathe.
                self.breathe(i);
                continue;
            }
            // The clock runs before the arm. A body that starves this tick
            // does not also get to swing on it — and running the clock
            // first is what makes the death below the tick's last word
            // about this slot, exactly as a combat death is.
            if self.clock(i) {
                continue;
            }
            // Wet and cold (weather v0), on the clock's footing: before the
            // arm, so a body the cold kills does not also swing.
            if self.expose(i, tick, &wx, night) {
                continue;
            }
            // The bandage being wrapped lands, or was put away. One being
            // wrapped on a teammate is the world's: it needs their body.
            if self.players[i].use_target != 0 {
                self.land_treat(i);
            } else if self.players[i].use_at != 0 {
                let heal_pct = crate::works::knob_pct(
                    &self.works_def,
                    self.works.unlocks,
                    crate::works::KNOB_HEAL_PCT,
                );
                survival::tick_use(
                    &self.survival,
                    &mut self.players[i],
                    &mut self.events,
                    self.tick,
                    heal_pct,
                );
            }
            // The torch burns on the same footing as the metabolism, and
            // deliberately beside it: both are clocks that spend something
            // the player is carrying, and both run before the arm so a
            // flame that dies this tick is dead for this tick's swing too.
            //
            // Only the live path. `light::is_lit` refuses a sleeper and a
            // corpse on its own, so this placement is not what makes that
            // true — but a body nobody is driving holds a stale frame, and
            // the cheapest way to never spend an absent player's inventory
            // is to not run the sweep over them.
            crate::light::step(&mut self.players[i], &self.gather);
            // The throttle's catch-up: the OLDER of two consumed frames
            // steps first, movement only — the client's predictor stepped
            // it exactly once through the same `movement::step`, so this
            // is what keeps the per-seq ring bit-identical across a
            // throttle tick. Only the live branch honors it: a corpse and
            // a sleeper step a zeroed frame, and stepping one twice would
            // double a tick of gravity for a body nobody is driving.
            // The verbs below never see it — the older frame's buttons
            // never act, exactly as they never acted when the throttle
            // silently dropped it.
            let start = self.players[i].body;
            let mut falling = start;
            if let Some(prev) = catchup[i] {
                movement::step(
                    seed,
                    &self.haven,
                    self.pieces.cols(),
                    &mut crate::occupy::Occupants {
                        doors: self.card_door_bits,
                        table: &self.scatter,
                        haven: &self.haven,
                        harvested: &self.slot_lives,
                        cache: &mut self.slot_cache,
                    },
                    &mut self.players[i].body,
                    &prev,
                );
                // Each step answers for its own landing. The older frame
                // can land the body and the newer jump or walk it straight
                // back off, and one check across both saw only the air.
                if self.fall(i, falling) {
                    continue;
                }
                falling = self.players[i].body;
            }
            let frame = self.players[i].frame;
            movement::step(
                seed,
                &self.haven,
                self.pieces.cols(),
                &mut crate::occupy::Occupants {
                    doors: self.card_door_bits,
                    table: &self.scatter,
                    haven: &self.haven,
                    harvested: &self.slot_lives,
                    cache: &mut self.slot_cache,
                },
                &mut self.players[i].body,
                &frame,
            );
            crate::seat::stand_if_moved(&mut self.players[i], &start);
            if self.fall(i, falling) {
                continue;
            }
            if self.breathe(i) {
                continue;
            }
            // The right mouse with a full vessel in hand pours it out (the
            // water pass). Once: the vessel is empty after, and holding the
            // button over an empty one means nothing.
            if self.players[i].frame.buttons & crate::input::BTN_AIM != 0 {
                self.pour(i);
            }
            // A drawn bow takes the arm before the gather scan sees it.
            // `gather::swing` searches the 3×3 cell ring for a node and
            // absorbs the swing into it, which is precisely what would eat
            // an archer's shot for the crime of standing next to a tree —
            // and standing next to a tree is where an archer stands. The
            // bow answers first or it does not work at all.
            // What a full pack could not hold this tick. Written by
            // `gather::swing` and `craft::step`, drained once below into a
            // bag at this body's feet — one fixed drain point, because two
            // producers each standing their own bag up is the shape
            // CLAUDE.md's single-consumer trap is about.
            let mut spill = [ItemStack::default(); INV_SLOTS];
            // A drawn bow takes the arm before the swing is even cast — the
            // old reason survives the new pick: an archer stands next to a
            // tree. Otherwise the cadence gate decides, and a taken swing is
            // ONE cast along the look ray (`melee::cast`): whatever the arm
            // meets first is what it hit, and exactly one of the arms below
            // lands it. There is no node → player → animal → structure order
            // any more; `melee.rs`'s header has the argument.
            let mut swung = gather::Swing::Absorbed;
            // **No weapon can be drawn in the safe zone** (Rust's rule): a
            // spear, a bow, a gun or a charge in hand there does nothing at
            // all, so nothing leaves the zone to hurt anyone outside it.
            // The client holsters it on screen (`ItemRow::holster`).
            // Nor fired from the water: a swimmer keeps only melee.
            // Nor anything while a bandage is wrapped on (`hands_busy`).
            // Nor by a body the crown has: it hurts nobody.
            let holstered = combat::holstered(&self.combat, &self.gather, &self.players[i])
                || self.players[i].taken
                || combat::waterlogged(&self.combat, &self.players[i])
                || survival::hands_busy(&self.players[i]);
            // A thrown spear comes down as a loose stack, and a throw never
            // evicts one (`limits::DROP_HEADROOM`), so it needs the room.
            let room = self.backpack.base_ticks != 0
                && self.ground_items.len()
                    < crate::limits::MAX_GROUND_ITEMS - crate::limits::DROP_HEADROOM;
            // The spear aimed takes the arm as a drawn bow does; a plain
            // click with it still swings (`ranged::hurl`).
            let took_arm = holstered
                || ranged::hurl(
                    tick,
                    &self.combat,
                    &mut self.arrows,
                    &mut self.events,
                    &mut self.players[i],
                    room,
                )
                || ranged::draw(
                    tick,
                    &self.combat,
                    &mut self.arrows,
                    &mut self.events,
                    &mut self.players[i],
                );
            // The arm moves now and lands `STRIKE_DELAY_TICKS` later, on the
            // tick the swing animation strikes, against what the swinger is
            // looking at THEN — their aim and their favour at the strike,
            // not at the click. Judged at the click, a sprinting body was
            // 1.3 m from where the weapon was drawn landing.
            if took_arm {
                let p = &mut self.players[i];
                p.strike_at = 0;
                p.strike_sel = 0;
                p.strike_favour = 0;
            } else if gather::take_swing(tick, &mut self.events, &mut self.players[i]) {
                let p = &mut self.players[i];
                survival::exert(&self.survival, p);
                p.strike_at = tick + gather::STRIKE_DELAY_TICKS;
                p.strike_sel = p.frame.sel;
                p.strike_favour = granted;
            }
            let taken_favour = self.players[i].strike_favour;
            if !took_arm && gather::strike_due(tick, &mut self.players[i]) {
                let back = if granted > 0 { granted } else { taken_favour };
                let (body, crouched, yaw, pitch, held) = {
                    let p = &self.players[i];
                    (
                        p.body,
                        p.crouched(),
                        p.frame.yaw,
                        p.frame.pitch,
                        combat::held_item(p),
                    )
                };
                let reaches = melee::Reaches::for_hand_butchering(&self.combat, &self.mob, held);
                let ray = melee::ray(&body, crouched, yaw, pitch, reaches.longest());
                let reached = melee::cast(
                    seed,
                    &self.haven,
                    self.pieces.cols(),
                    &mut crate::occupy::Occupants {
                        doors: self.card_door_bits,
                        table: &self.scatter,
                        haven: &self.haven,
                        harvested: &self.slot_lives,
                        cache: &mut self.slot_cache,
                    },
                    &self.players,
                    &self.mobs,
                    &self.mob,
                    &self.backpacks,
                    i,
                    &self.rewind,
                    tick,
                    back,
                    &ray,
                    &reaches,
                );
                // A punch that met anything at all hurts the hand.
                let punched = held == NO_ITEM && !matches!(reached, melee::Reached::Nothing);
                // **A broken weapon lands no blow** (`NOW.md` §0dur 2): not
                // on a body, an animal or a wall, as a broken bow looses
                // nothing and a broken gun fires nothing. The node and the
                // carcass refuse it in their own arms (`gather::land`,
                // `butcher`). The broken tool's sentence, bounded by the
                // swing cadence; `strike_due` held the slot to the one the
                // swing was taken with.
                let sel = self.players[i].frame.sel as usize;
                let reached = match reached {
                    melee::Reached::Body { .. }
                    | melee::Reached::Mob(_)
                    | melee::Reached::World { built: Some(_), .. }
                        if self.combat.broken(self.players[i].inv[sel]) =>
                    {
                        self.events.push(
                            EV_GATHER_REFUSED,
                            self.players[i].id,
                            ((held as u32) << 16) | gather::REFUSE_G_BROKEN,
                            0,
                        );
                        melee::Reached::Nothing
                    }
                    r => r,
                };
                match reached {
                    melee::Reached::Node(hit) => {
                        swung = gather::land(
                            seed,
                            gather::respawn_seed(seed, self.arc.salt),
                            tick,
                            &self.gather,
                            &self.loot,
                            &mut self.slot_lives,
                            &mut self.events,
                            &mut self.players[i],
                            &mut spill,
                            &hit,
                            &ray,
                            crate::works::knob_pct(
                                &self.works_def,
                                self.works.unlocks,
                                crate::works::KNOB_GATHER_PCT,
                            ),
                        );
                    }
                    melee::Reached::Body { hit, stop_t } => {
                        // A burning torch hits with its heat too
                        // (`MeleeDef::lit_bonus`).
                        let lit = crate::light::is_lit(&self.players[i], &self.gather);
                        match combat::strike_body(
                            &self.combat,
                            i,
                            &hit,
                            &ray,
                            stop_t,
                            lit,
                            &mut self.players,
                            &mut self.events,
                        ) {
                            combat::Strike::Missed => {}
                            combat::Strike::Hit => self.wear_weapon(i, held),
                            combat::Strike::Killed {
                                victim,
                                item,
                                range_cm,
                            } => {
                                self.wear_weapon(i, held);
                                let by = self.players[i].id;
                                // A swing wounds whatever it hit (`wound::wounds`).
                                self.down_or_die(victim, by, DEATH_BY_HAND, item, range_cm, false);
                            }
                        }
                    }
                    melee::Reached::Mob(m) => {
                        let lit = crate::light::is_lit(&self.players[i], &self.gather);
                        if mob::strike_slot(
                            &self.combat,
                            &self.backpack,
                            &self.mob_now(),
                            tick,
                            i,
                            lit,
                            &self.players,
                            &mut self.mobs,
                            &mut self.backpacks,
                            &mut self.events,
                            m.slot,
                        ) {
                            self.wear_weapon(i, held);
                        }
                    }
                    melee::Reached::Carcass(c) => {
                        self.butcher(i, held, c, &mut spill);
                    }
                    melee::Reached::World { t, surf, built } => {
                        // The mark first, then the bill — `hitscan`'s order,
                        // so a piece that falls to this swing has its
                        // `EV_PIECE_REMOVED` behind the scuff that explains
                        // it. The point is the ray's own stop, which on a
                        // plank is up to one sample inside the face, exactly
                        // where an arrow's mark sits; `render/decal.rs`
                        // draws it facing the swinger as it draws theirs.
                        // A fist leaves no mark (operator, 2026-10-17).
                        if held != NO_ITEM {
                            let (mx, my, mz) = ray.at_m(t);
                            self.events.push(
                                EV_IMPACT,
                                impact_a(
                                    surf,
                                    ranged::IMPACT_MELEE,
                                    crate::fmath::floor_i32(mx / POS_XZ_Q),
                                ),
                                crate::fmath::floor_i32(mz / POS_XZ_Q) as u32,
                                crate::fmath::floor_i32(my / POS_Y_Q) as u32,
                            );
                        }
                        // …and the wall takes it, priced by `World::chip` —
                        // the same door a bullet's chip goes through, so the
                        // hard/soft side rule (`build::structure_price`) is
                        // written once for a swing and a shot. `melee::cast`
                        // already emptied `built` for a hand whose structure
                        // reach does not get there.
                        if let (Some(struck), Some(def)) = (built, self.combat.held_struct(held)) {
                            let chip = ranged::Chip {
                                hit: struck.at,
                                deploy: struck.deploy,
                                structure: struck.bill(def.damage, def.structure),
                                from_x: body.qx as f32 * POS_XZ_Q,
                                from_z: body.qz as f32 * POS_XZ_Q,
                                by: self.players[i].id,
                            };
                            self.chip(&chip, &mut removals);
                            self.wear_weapon(i, held);
                        }
                    }
                    melee::Reached::Nothing => {}
                }
                if punched {
                    combat::knuckles(&self.combat, &mut self.players[i], &mut self.events);
                }
            }
            craft::step(
                &self.craft,
                &self.gather,
                &self.deploy,
                &self.deploys,
                tick,
                &mut self.players[i],
                &mut self.events,
                &mut spill,
            );
            if let Swing::Smashed {
                table,
                cx,
                cz,
                qx,
                qy,
                qz,
            } = swung
            {
                // The barrel is already gone (gather.rs marked the slot and
                // announced it). What falls out is decided here, because
                // this is where the container store lives: gather owns the
                // slot bit, loot owns the table, and neither owns the other.
                //
                // An empty roll scatters nothing, and that is correct
                // rather than a lost drop: the barrel still broke, still
                // respawns on its timer, and the player still paid three
                // swings for a bad table.
                //
                // **It scatters loose stacks rather than standing a bag
                // up** (ground items v0, the operator 2026-09-16), which
                // reverses the 2026-08 row *"barrel loot lands in the
                // ground-container store"* on the condition that row
                // itself named. `qy` is unused here on purpose: each stack
                // finds its own ground height at its own landing spot
                // (`grounditem::rest_spot`), so loot can come to rest
                // downhill of the barrel rather than floating at the
                // height the barrel stood at.
                // The roll draws on the world's secret (`secret_seed`): the
                // seed, the cell and the tick are all a client's, and the
                // last swing's tick is one it chooses.
                let mut items = [ItemStack::default(); INV_SLOTS];
                let key = cell_key(cx, cz);
                self.loot
                    .roll_into(table as usize, &self.gather, secret, key, tick, &mut items);
                let _ = qy;
                self.ground_items.scatter(
                    &self.backpack,
                    seed,
                    &self.haven,
                    key,
                    qx,
                    qz,
                    &items,
                    tick,
                );
            }
            // Drain the tick's spill. **After the barrel arm, and the
            // reason changed with ground items v0**: it used to be so a
            // spill merged into the bag the barrel had just stood up at
            // arm's length. A barrel no longer stands one up, so a spill
            // in the same tick mints its own bag at the player's feet —
            // which is the same place it would have landed, one object
            // further out. The ordering is kept because a spill is still
            // the tick's last word about the pack.
            self.drain_spill(i, &mut spill);
        }
        // Fuses burn after the player loop that can light one and before
        // the sweeps that clean up after a collapse. A charge planted this
        // tick cannot fire on it — `validate` refuses `fuse_s = 0` — so
        // the ordering never lets a plant and its blast land in one tick's
        // event ring, which is what would make the fuse invisible.
        //
        // `removals` is the same allowance the swings above just spent:
        // wall 4 does not hand out a second one because the damage arrived
        // on a timer.
        // A fuse about to run out is heard before it is felt: the blast's
        // noise is recorded off the charge while its address still exists.
        for c in self.charges.entries() {
            if c.fires_at <= tick {
                let (h, p, d) = (&self.haven, &self.pieces, &self.deploys);
                let (x, z) = crate::charge::epicentre(h, p, d, c);
                self.noises.push(crate::noise::Noise {
                    qx: crate::movement::quant_xz(x),
                    qy: crate::movement::quant_y(crate::charge::floor_y(seed, h, p, d, c)),
                    qz: crate::movement::quant_xz(z),
                    sound: crate::noise::Sound::Blast,
                    at: tick,
                });
            }
        }
        let mut blast_kills = crate::charge::BlastKills::new();
        let mut blast_mobs = crate::charge::BlastMobs::new();
        let mut duds = crate::charge::Duds::new();
        crate::charge::tick_fuses(
            seed,
            secret,
            &self.haven,
            self.card_door_bits,
            &self.build,
            &self.deploy,
            &self.combat,
            &mut self.charges,
            &mut self.pieces,
            &mut self.deploys,
            &mut self.players,
            tick,
            &mut removals,
            &mut blast_kills,
            &self.mobs,
            &mut blast_mobs,
            &mut duds,
            &mut self.events,
        );
        // A charge that went out falls where it was planted, a stack of one
        // to pick up and plant again; lost only to the deep sea.
        if !duds.entries().is_empty() {
            let cols = self.pieces.cols();
            let mut occ = crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            };
            for &(item, x, y, z) in duds.entries() {
                let Some(at) =
                    crate::grounditem::rest_at(seed, &self.haven, cols, &mut occ, x, y, z)
                else {
                    continue;
                };
                let stack = ItemStack {
                    item,
                    count: 1,
                    cond: self.gather.cond_max_of(item),
                    skin: 0,
                    ..ItemStack::EMPTY
                };
                self.ground_items
                    .drop_one(&self.backpack, at, stack, tick, [0; 3]);
            }
        }
        // The blast's dead, laid down after every fuse resolved — the
        // bite buffer's split, for its reason: `die` needs the whole
        // world. The hp is already zero and the events already rang
        // inside `detonate`; this is the corpse's half.
        for &(victim, owner, range_cm) in blast_kills.entries() {
            let slot = victim as usize;
            if self.players[slot].active && self.players[slot].hp == 0 && !self.players[slot].dead {
                self.die(slot, owner, DEATH_BY_CHARGE, NO_ITEM, range_cm);
            }
        }
        self.hurt_seals(&blast_mobs.seals);
        // The blast's animals, on the arrow's path: they run or turn on
        // the planter, the planter gets the hitmarker, the dead drop meat.
        for slot in 0..crate::limits::MAX_MOBS {
            let dmg = blast_mobs.dmg[slot];
            if dmg == 0 {
                continue;
            }
            let by = self.live_slot_of(blast_mobs.by[slot]);
            mob::hurt_slot(
                &self.backpack,
                &self.mob_now(),
                tick,
                by,
                &self.players,
                &mut self.mobs,
                &mut self.backpacks,
                &mut self.events,
                slot,
                dmg,
            );
        }

        // The roster steps after the player loop and before the arrows, and
        // both sides of that are deliberate. After the players, because an
        // animal reads player positions to decide whether it is awake and
        // which way to run, and reading them mid-loop would make the answer
        // depend on the reader's slot index. Before the arrows, because a
        // shot must resolve against where the animal ended this tick — the
        // same rule the player loop's ordering states in the comment above.
        let mut bites = mob::Bites::new();
        let mut howls = mob::Howls::new();
        // Who holds a lit torch, which a wolf keeps its distance from
        // (`MobDef::fire_fear_cm`). The same predicate the light pass reads.
        let lit: [bool; MAX_PLAYERS] =
            core::array::from_fn(|i| crate::light::is_lit(&self.players[i], &self.gather));
        // The hour and the air an animal reads: the day clock under any
        // `/time`, and how far this weather lets it see.
        // The island's tier, the top tier a turned animal fights from, and
        // the spread it turns in: all on the stack (wall 2).
        let tier = self.works.fel_tier(&self.works_def);
        let roused = self.notice_pct();
        let mc = self.mob.at_tier(tier).roused(roused);
        let fel_mc = self.mob.at_tier((mob::FEL_TIERS - 1) as u8).roused(roused);
        let blight = crate::blight::now(&self.blight, &self.haven, tick, tier);
        mob::step(
            seed,
            &self.haven,
            tick,
            day_tick,
            crate::weather::sense_pm(&wx),
            &mc,
            &fel_mc,
            &blight,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &mut self.mobs,
            &self.players,
            &lit,
            &self.noises,
            &mut self.nav,
            &mut bites,
            &mut howls,
            &self.nets,
            tier,
            self.works.gate_open(&self.works_def),
        );
        // The war effort's convoy (`convoy.rs`): after the roster, so a
        // carrier walks against the same tick's animals, and before the
        // arrows, so a shot lands where it ended the tick.
        crate::convoy::step(
            seed,
            &self.haven,
            tick,
            &self.works_def,
            &mut self.works,
            &self.mob,
            &mut self.mobs,
            &mut self.escorts,
            &self.players[..],
            &mut self.nav,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &mut self.events,
        );
        // The announced things (`beacon.rs`): a plane sent, a crate opened.
        let secret = self.secret_seed();
        crate::beacon::step(
            seed,
            self.arc.salt,
            secret,
            &self.haven,
            tick,
            self.works_def.over(),
            day_tick,
            &self.beacon_def,
            &self.loot,
            &self.gather,
            &self.backpack,
            self.works.unlocks,
            &self.players[..],
            &self.pieces,
            &self.deploys,
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &mut self.beacons,
            &mut self.backpacks,
            &mut self.events,
        );
        for &slot in howls.entries() {
            self.events.push(EV_HOWL, mob::mob_id(slot as usize), 0, 0);
        }
        // The bites land after the whole roster stepped, so every animal
        // decided against one consistent tick — the borrow split `Bites`'
        // own doc names. The hp and the deaths counter go through
        // `combat::hurt`, the one debit (this loop used to hand-copy
        // "`combat::strike`'s exact damage liturgy" and said so); what
        // stays here is the half the funnel deliberately does not own —
        // EV_HURT and EV_HEALTH to the victim, EV_DEATH broadcast, and
        // `die` laying the body down with the cause the wire widened for.
        // Still no EV_HIT: a hitmarker is an attacker's fact and a pig has
        // no screen to draw one on. EV_HURT is the other side of exactly
        // that asymmetry — the victim has a screen, and until 2026-08-30
        // the only thing on it for a bear in the dark was a number going
        // down (`NOW.md` §0hrt item 5).
        for b in bites.entries() {
            let victim = b.victim as usize;
            // The animal's body, read before the victim is borrowed
            // mutably — `combat::strike` takes the attacker's position in
            // the same order and for the same borrow. Post-`mob::step`, so
            // it is where the animal was standing when it bit rather than
            // where it started the tick.
            let (mqx, mqz) = {
                let body = &self.mobs.m[b.mob_slot as usize].body;
                (body.qx as i64, body.qz as i64)
            };
            let v = &mut self.players[victim];
            if !v.active || v.hp == 0 {
                continue; // died to something else since the roster looked
            }
            // Animals do not hurt anyone in the town's safe zone.
            if crate::combat::protected(v) {
                continue;
            }
            // The bite, seen: the animal's lunge for everyone drawing it
            // (`EV_SWING` with the animal's tagged id; `render/mobs.rs`).
            self.events
                .push(EV_SWING, mob::mob_id(b.mob_slot as usize), 0, 0);
            let sector =
                crate::combat::bearing_sector(mqx - v.body.qx as i64, mqz - v.body.qz as i64);
            // The funnel, reduced: a bite is a hit.
            let crate::combat::Hurt { left, died, .. } =
                crate::combat::hurt(&self.combat, v, b.damage);
            // A turned animal's bite carries the green, warded by the worn
            // set; a bite that downed the body leaves the meter alone.
            if b.fel > 0 && !died {
                crate::exposure::infect(&self.survival.exposure, v, b.fel);
            }
            let victim_id = v.id;
            self.events
                .push(EV_HURT, victim_id, sector as u32, b.damage as u32);
            self.events.push(
                EV_HEALTH,
                victim_id,
                left as u32,
                self.combat.player_hp as u32,
            );
            if died {
                let by = mob::mob_id(b.mob_slot as usize);
                // `EV_DEATH` is `die`'s now (wounded v0) — a bite that
                // lays a body down is not a kill until the roll says so.
                self.down_or_die(victim, by, DEATH_BY_MOB, NO_ITEM, b.range_cm, false);
            }
        }

        // The heli flies after the roster, on the same final player
        // positions, and its round lands the way a bite does — through
        // `combat::hurt`, never in the town's safe zone, and a kill is
        // `DEATH_BY_MOB` from the heli's tagged id.
        let round = crate::heli::step(
            seed,
            &self.haven,
            tick,
            &self.heli_def,
            &self.combat,
            &wx,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &mut self.heli,
            &mut self.mobs.m[crate::heli::HELI_SLOT],
            &self.players,
            &mut self.events,
        );
        if let Some(r) = round {
            let victim = r.victim as usize;
            let (hqx, hqz) = {
                let body = &self.mobs.m[crate::heli::HELI_SLOT].body;
                (body.qx as i64, body.qz as i64)
            };
            let v = &mut self.players[victim];
            if v.active && v.hp > 0 && !crate::combat::protected(v) {
                let sector =
                    crate::combat::bearing_sector(hqx - v.body.qx as i64, hqz - v.body.qz as i64);
                let crate::combat::Hurt { left, died, .. } =
                    crate::combat::hurt(&self.combat, v, r.damage);
                let victim_id = v.id;
                self.events
                    .push(EV_HURT, victim_id, sector as u32, r.damage as u32);
                self.events.push(
                    EV_HEALTH,
                    victim_id,
                    left as u32,
                    self.combat.player_hp as u32,
                );
                if died {
                    let by = mob::mob_id(crate::heli::HELI_SLOT);
                    self.down_or_die(victim, by, DEATH_BY_MOB, NO_ITEM, r.range_cm, false);
                }
            }
        }

        // THE GATE's sentries (`sentry.rs`): the heli's split again — the
        // guns read the players, this lands what they hit. A round on a
        // body the zone still protects (a bystander in the line of fire)
        // does nothing; one on a hostile body hurts it and keeps it
        // hostile, the way Rust's turrets do.
        let mut rounds = [None; crate::sentry::SENTRIES];
        {
            let s0 = crate::sentry::SENTRY_SLOT0;
            crate::sentry::step(
                seed,
                &self.haven,
                tick,
                &self.sentry_def,
                self.pieces.cols(),
                &mut crate::occupy::Occupants {
                    doors: self.card_door_bits,
                    table: &self.scatter,
                    haven: &self.haven,
                    harvested: &self.slot_lives,
                    cache: &mut self.slot_cache,
                },
                &mut self.sentries,
                &mut self.mobs.m[s0..s0 + crate::sentry::SENTRIES],
                &self.players,
                &mut self.events,
                &mut rounds,
            );
        }
        for (k, round) in rounds.iter().enumerate() {
            let Some(r) = round else {
                continue;
            };
            let slot = crate::sentry::SENTRY_SLOT0 + k;
            let victim = r.victim as usize;
            let (gx, gz) = {
                let body = &self.mobs.m[slot].body;
                (body.qx as i64, body.qz as i64)
            };
            let v = &mut self.players[victim];
            if !v.active || v.hp == 0 || crate::combat::protected(v) {
                continue;
            }
            // A hit keeps the hostile hostile (Rust: each turret hit
            // restarts the clock); a bystander in the line of fire is not
            // made one by being shot.
            if v.hostile > 0 {
                v.hostile = crate::combat::HOSTILE_TICKS;
            }
            let sector =
                crate::combat::bearing_sector(gx - v.body.qx as i64, gz - v.body.qz as i64);
            let crate::combat::Hurt { left, died, .. } =
                crate::combat::hurt(&self.combat, v, r.damage);
            let victim_id = v.id;
            self.events
                .push(EV_HURT, victim_id, sector as u32, r.damage as u32);
            self.events.push(
                EV_HEALTH,
                victim_id,
                left as u32,
                self.combat.player_hp as u32,
            );
            if died {
                let by = mob::mob_id(slot);
                self.down_or_die(victim, by, DEATH_BY_MOB, NO_ITEM, r.range_cm, false);
            }
        }

        // Player turrets (`turret.rs`): the sentries' split again. A round
        // lands as a sentry's does, minus the hostile clock — a turret is
        // not the town's law, it is somebody's door.
        let mut trounds = [None; crate::limits::MAX_TURRETS];
        // Electricity before the guns, so a turret fires on this period's
        // solve (`power.rs`).
        crate::power::sweep(
            tick,
            crate::weather::day_tick(tick, &self.env),
            &self.deploy,
            &self.power_def,
            &mut self.deploys,
            &mut self.power,
            &mut self.events,
        );
        {
            let t0 = crate::turret::TURRET_SLOT0;
            crate::turret::step(
                seed,
                &self.haven,
                tick,
                &self.turret_def,
                &self.power_def,
                &self.power,
                &self.deploy,
                &self.pieces,
                &mut crate::occupy::Occupants {
                    doors: self.card_door_bits,
                    table: &self.scatter,
                    haven: &self.haven,
                    harvested: &self.slot_lives,
                    cache: &mut self.slot_cache,
                },
                &mut self.deploys,
                &mut self.turrets,
                &mut self.mobs.m[t0..t0 + crate::limits::MAX_TURRETS],
                &self.players,
                &mut self.events,
                &mut trounds,
            );
        }
        for (k, round) in trounds.iter().enumerate() {
            let Some(r) = round else {
                continue;
            };
            let slot = crate::turret::TURRET_SLOT0 + k;
            let victim = r.victim as usize;
            let (gx, gz) = {
                let body = &self.mobs.m[slot].body;
                (body.qx as i64, body.qz as i64)
            };
            let v = &mut self.players[victim];
            if !v.active || v.hp == 0 || crate::combat::protected(v) {
                continue;
            }
            let sector =
                crate::combat::bearing_sector(gx - v.body.qx as i64, gz - v.body.qz as i64);
            let crate::combat::Hurt { left, died, .. } =
                crate::combat::hurt(&self.combat, v, r.damage);
            let victim_id = v.id;
            self.events
                .push(EV_HURT, victim_id, sector as u32, r.damage as u32);
            self.events.push(
                EV_HEALTH,
                victim_id,
                left as u32,
                self.combat.player_hp as u32,
            );
            if died {
                let by = mob::mob_id(slot);
                self.down_or_die(victim, by, DEATH_BY_MOB, NO_ITEM, r.range_cm, false);
            }
        }

        // Arrows fly after the player loop, never inside it. Two reasons,
        // both structural: every body has already taken its step, so a shot
        // resolves against final positions instead of positions that are
        // final for the low slots and stale for the high ones; and nothing
        // about a hit may depend on the shooter's slot index, which it
        // would if flight ran while the loop still held one player
        // mutably. **`removals` IS spent here now** (ranged structure
        // damage v0): an arrow chips the wall it stops on, so a shot can
        // drop a piece and pays out of the same tick allowance a swing
        // does — this line said the opposite until 2026-08-28.
        let mut kills = [ranged::Kill::default(); MAX_ARROWS];
        // Reused between the two passes exactly as `kills` is, and drained
        // by each before the other fills it — one entry per arrow that
        // stopped on a piece, and `hitscan` writes at most one per player
        // under the same `MAX_PLAYERS <= MAX_ARROWS` const assert.
        let mut chips = [ranged::Chip::default(); MAX_ARROWS];
        // Shots that met an animal, landed after each pass as the chips are
        // (`mob::hurt_slot`) — at most one per player from `hitscan` and one
        // per arrow from `step`, reused between the two like `kills`.
        let mut mob_hits = [ranged::MobShot::default(); MAX_ARROWS];
        // The dials' drums an arrow can turn (`mech::shot`), and the ones it
        // did, turned after the pass.
        let drums = crate::mech::Drums::stand(&self.mech_def, seed, &self.haven);
        let mut drum_hits = [crate::mech::DrumShot::default(); MAX_ARROWS];
        // A firearm resolves here rather than in the loop above, for the
        // arrow's two reasons — final positions, and no dependence on the
        // shooter's slot index — and it goes **first** because it is the
        // only shot on this tick that was fired on it. An arrow in the
        // store was launched on an earlier one and has a tick of flight to
        // spend before it can reach anybody, so resolving the instant shot
        // ahead of it is the chronology, not a preference. `kills` is
        // reused rather than doubled: this pass writes at most one entry
        // per player, the array is drained before `step` fills it again,
        // and `ranged.rs`'s const assert holds `MAX_PLAYERS <= MAX_ARROWS`.
        let mut quarry = ranged::Quarry {
            mobs: &self.mobs,
            mc: &self.mob,
            hits: &mut mob_hits,
            n: 0,
            drums: &drums,
            struck: &mut drum_hits,
            nd: 0,
        };
        let (n_shot, n_chips) = ranged::hitscan_hunting(
            seed,
            // The cone's own channel of the salt, not `secret`: the barrel,
            // crate, gene, meal and dud draws mix `secret` through splitmix,
            // so what they show can name it, and it must not name the cone.
            crate::rng::salted(seed, self.arc.salt, CH_CONE_KEY),
            &self.haven,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            tick,
            // Lag compensation, the gun's half (`ranged::hitscan`). Melee
            // rewound one pass earlier and this did not, which left the
            // firearm as the only weapon on the shard decided by ping.
            // `favour` is the same tick-local the melee loop above spends,
            // read here by the shooter's slot — it is still never a
            // `World` field and still never in `state_hash`.
            &self.rewind,
            &favour,
            &self.combat,
            &mut self.players,
            &mut self.events,
            &mut kills,
            &mut chips,
            &mut self.bullets,
            &mut quarry,
        );
        let n_mob = quarry.n;
        self.land_mob_shots(&mob_hits[..n_mob]);
        // Chips before deaths, and the order is the tick's chronology
        // rather than a preference: a bullet reaches the wall it stops on
        // during this pass, and `die` lays a body down, drops its bag and
        // can itself take a deployable with it. Draining the shot's own
        // consequence first keeps the wall's `EV_STRUCT_HIT` adjacent to
        // the `EV_IMPACT` that explains it.
        for c in chips.iter().take(n_chips) {
            self.chip(c, &mut removals);
        }
        for k in kills.iter().take(n_shot) {
            // Was `DEATH_BY_ARROW` from hitscan v0 to arrow recovery v1,
            // under the refusal that constant's doc states and this bump
            // lifts. A rifle no longer reports an arrow.
            self.down_or_die(k.victim, k.by, DEATH_BY_BULLET, k.item, k.range_cm, k.head);
        }
        // Rounds in flight, the ones just fired among them: a bullet's first
        // tick of flight is the tick its trigger broke, so a body inside one
        // tick's reach (12 m for a rifle) is hit as soon as a hitscan's was.
        let mut quarry = ranged::Quarry {
            mobs: &self.mobs,
            mc: &self.mob,
            hits: &mut mob_hits,
            n: 0,
            drums: &drums,
            struck: &mut drum_hits,
            nd: 0,
        };
        let (n_shot, n_chips) = crate::bullet::step(
            seed,
            tick,
            &self.haven,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &self.rewind,
            &self.combat,
            &mut self.bullets,
            self.arrows.lit_mut(),
            &mut self.players,
            &mut self.events,
            &mut kills,
            &mut chips,
            Some(&mut quarry),
        );
        let n_mob = quarry.n;
        self.land_mob_shots(&mob_hits[..n_mob]);
        for c in chips.iter().take(n_chips) {
            self.chip(c, &mut removals);
        }
        for k in kills.iter().take(n_shot) {
            self.down_or_die(k.victim, k.by, DEATH_BY_BULLET, k.item, k.range_cm, k.head);
        }
        let mut quarry = ranged::Quarry {
            mobs: &self.mobs,
            mc: &self.mob,
            hits: &mut mob_hits,
            n: 0,
            drums: &drums,
            struck: &mut drum_hits,
            nd: 0,
        };
        let (n_kills, n_chips) = ranged::step_hunting(
            seed,
            self.tick,
            &self.haven,
            self.pieces.cols(),
            &mut crate::occupy::Occupants {
                doors: self.card_door_bits,
                table: &self.scatter,
                haven: &self.haven,
                harvested: &self.slot_lives,
                cache: &mut self.slot_cache,
            },
            &self.combat,
            &mut self.arrows,
            &mut self.spent,
            &mut self.players,
            &mut self.events,
            &mut kills,
            &mut chips,
            &mut quarry,
        );
        let (n_mob, n_drum) = (quarry.n, quarry.nd);
        self.land_mob_shots(&mob_hits[..n_mob]);
        for s in drum_hits.iter().take(n_drum) {
            let archer = self.live_slot_of(s.by);
            crate::mech::shot(
                &self.mech_def,
                &mut self.arc,
                seed,
                self.tick,
                &self.gather,
                *s,
                archer.map(|j| &mut self.players[j]),
                &mut self.events,
            );
        }
        for c in chips.iter().take(n_chips) {
            self.chip(c, &mut removals);
        }
        for k in kills.iter().take(n_kills) {
            self.down_or_die(k.victim, k.by, DEATH_BY_ARROW, k.item, k.range_cm, k.head);
        }
        // After the deaths those arrows caused, so an arrow in a body that
        // just died falls out where it fell.
        self.settle_arrows();
        self.land_hurls();
        self.unstick_arrows();
        self.light_fires();
        self.arm_lobs();
        self.blow_rockets(&mut removals);
        self.fires.expire_due(tick);
        self.burn_fires();
        self.prick_cacti();
        self.prick_deploys();
        {
            // A slot a base now stands over does not grow back through it.
            let (table, haven, pieces) = (&self.scatter, &self.haven, &self.pieces);
            let built_over = |cx: u16, cz: u16| {
                let slot = crate::terrain::scatter(seed, table, haven, cx as i32, cz as i32);
                let (bx, bz) = (
                    crate::build::build_cell_of(slot.x),
                    crate::build::build_cell_of(slot.z),
                );
                // The grid's pieces, and the ones it cannot name standing
                // over the cell (a triangle, a turned base).
                (0..crate::limits::MAX_BUILD_COORD as i32).contains(&bx)
                    && (0..crate::limits::MAX_BUILD_COORD as i32).contains(&bz)
                    && (pieces.cols().get(bx as u16, bz as u16).has_piece()
                        || pieces.posed_in(bx as u16, bz as u16))
            };
            let wild_until = |cx: u16, cz: u16| crate::gather::wild_grown_at(seed, cx, cz);
            self.slot_lives
                .respawn_due_unless(tick, &mut self.events, &built_over, &wild_until);
        }
        // Bags time out on the sim's clock, before the tick advances, so
        // a bag dropped at tick T with a lifetime of L is gone the tick
        // its own `expires` names and not one later.
        self.backpacks.expire_due(tick, &mut self.events);
        // Loose stacks on the same clock and in the same place, so a
        // barrel's scatter and a body's bag cannot disagree about when
        // "expires" means. Silent — a loose stack is scenery and the
        // client's next sync simply does not carry it (`grounditem.rs`).
        self.ground_items.expire_due(tick);
        deploy::upkeep_sweep(
            &self.deploy,
            &self.build,
            &mut self.pieces,
            &mut self.deploys,
            tick,
            &mut self.sweep_piece,
            &mut self.sweep_deploy,
            &mut removals,
            &mut self.events,
        );
        // Every oven whose turn this tick is: fuel down, byproduct banked,
        // what is on the fire a step closer to done (oven.rs). Before the
        // sweeps that can remove the thing it is stepping — an oven that
        // decays this tick has already spent its period, which is the
        // ordering a raid and a decay have to agree on.
        crate::oven::sweep(
            &self.cook,
            &self.gather,
            &mut self.deploys,
            tick,
            crate::works::knob_pct(
                &self.works_def,
                self.works.unlocks,
                crate::works::KNOB_SMELT_PCT,
            ),
            &mut self.events,
        );
        // The farm (`farm.rs`), on the ovens' stride and right behind them:
        // a plant grows by day under open sky — the shelter question a body
        // asks of the rain, asked at its soil — and the same rain fills the
        // planters' tanks.
        // Night by the day clock everyone sees, not the raw tick: an
        // admin `/time` moves `Env::day_offset`, and the sun with it.
        let day_tick = crate::weather::day_tick(tick, &self.env);
        let night = is_night(day_tick);
        let wx = crate::weather::now(self.seed, tick, &self.env);
        let (seed, haven, pieces) = (self.seed, &self.haven, &self.pieces);
        let feet_of = |b: &crate::deploy::BoxRec, arch: u8| {
            deploy::box_base_y(seed, haven, pieces.cols(), b, arch)
        };
        let open_sky_at =
            |x: f32, z: f32, y: f32| !crate::collide::roofed(seed, haven, pieces.cols(), x, z, y);
        let ground_open = |x: f32, z: f32, y: f32| {
            crate::farm::ground_cover(seed, haven, pieces.cols(), x, z, y).is_ok()
        };
        crate::farm::step(
            self.seed,
            &self.cook.farm,
            &self.survival.exposure.air,
            &mut self.farm,
            &mut self.deploys,
            tick,
            night,
            &wx,
            day_tick,
            &feet_of,
            &open_sky_at,
            &ground_open,
            &mut self.events,
        );
        // The research tables, on the same stride and at the same point
        // in the tick (research table v1): a table a raid takes apart this
        // tick has already spent its period, as an oven has, and its
        // contents spill uncharged when it does.
        crate::research::table_sweep(
            &self.research,
            &mut self.deploys,
            tick,
            &mut self.events,
            crate::works::knob_pct(
                &self.works_def,
                self.works.unlocks,
                crate::works::KNOB_RESEARCH_PCT,
            ),
        );
        // The works open, light themselves at their fallback hour and burn
        // (`works.rs`), once a period, off their own phase.
        if self.works_def.count > 0 {
            let online = self
                .players
                .iter()
                .filter(|p| p.active && !p.sleeping)
                .count() as u32;
            crate::works::sweep(
                &self.works_def,
                &mut self.works,
                tick,
                online,
                &mut self.events,
            );
        }
        // The structural backstop, after the sweep that can create work for
        // it: anything a capped cascade left hanging in the air comes down
        // here, one piece and its own cascade per tick (build.rs).
        build::support_sweep(
            &self.deploy,
            &self.build,
            &mut self.pieces,
            &mut self.deploys,
            &mut self.sweep_support,
            &mut removals,
            &mut self.events,
        );
        // Boxes that came apart this tick — raided in the player loop
        // above, or decayed by the sweep just now — empty onto the floor
        // they stood on. Drained here rather than at the removal because
        // that path (`deploy::drop_deploy`) holds neither the bag store
        // nor the clock, and because doing it last means one bag per box
        // however the box died.
        //
        // The same `stand_up` a corpse and a barrel use, so a broken box
        // is looted by every route that already exists and the wire sees
        // one bag contract, not a third kind of litter. An empty box
        // parks nothing (`remove_at`), so this loop is dead code on a base
        // that decayed with nothing in it.
        for i in 0..self.deploys.box_spill_len() {
            let bx = self.deploys.box_spill_at(i);
            let (x, y, z) = deploy::box_drop_pos(seed, &self.haven, self.pieces.cols(), &bx);
            let mut items = [ItemStack::default(); INV_SLOTS];
            items[..BOX_SLOTS].copy_from_slice(&bx.items);
            self.backpacks.stand_up(
                &self.backpack,
                quant_xz(x),
                quant_y(y),
                quant_xz(z),
                bx.owner,
                &items,
                tick,
                &mut self.events,
            );
        }
        self.deploys.clear_box_spill();
        // Hearths that died with stock in them buy their base time
        // (upkeep v2's grief protection). Here for the spill's reason — the
        // removal path holds neither the build table nor the clock — and
        // after every sweep that can remove one, so a hearth broken this
        // tick by any route is paid out once, this tick.
        deploy::grieve(
            &self.deploy,
            &self.build,
            &mut self.pieces,
            &mut self.deploys,
            tick,
        );
        // Every body's pose, recorded for tick `tick` — the last thing the
        // tick does, and deliberately *after* the phase note above says
        // positions are final. Three of the four `movement::step` sites are
        // in the player loop and a death, a respawn or a blast can still
        // replace a body after it, so a snapshot taken inside that loop
        // would record a pose the tick then overwrote.
        //
        // Here `self.tick` is still `T`, so row `T & (REWIND_TICKS - 1)`
        // holds end-of-tick poses for `T` and during tick `T + 1` the ring
        // answers for `T` back to `T - REWIND_TICKS + 1`. Derived output:
        // it is not hashed and not saved (`rewind.rs`).
        for (target, helper) in assisting.iter().copied().enumerate() {
            let old = self.players[target].assist_by;
            let helper = helper.filter(|&h| {
                let (body, hp) = before[h];
                let p = &self.players[h];
                body.qx == p.body.qx
                    && body.qy == p.body.qy
                    && body.qz == p.body.qz
                    && p.hp >= hp
                    && self.assist_valid(h, target)
                    && catchup[h].is_none_or(|f| crate::assist::holding(&f))
            });
            if let Some(helper) = helper {
                let id = self.players[helper].id;
                let q = &mut self.players[target];
                if q.assist_by != id {
                    q.assist_ticks = 0;
                }
                q.assist_by = id;
                q.assist_ticks += 1;
                let ticks = q.assist_ticks;
                self.events.push(EV_ASSIST, id, q.id, ticks as u32);
                if ticks == crate::assist::ASSIST_TICKS {
                    self.players[helper].assist_target = 0;
                    self.recover(target, 1000);
                }
            } else {
                let q = &mut self.players[target];
                if old != 0 {
                    self.events.push(EV_ASSIST, old, q.id, 0);
                }
                q.assist_by = 0;
                q.assist_ticks = 0;
            }
        }
        self.rewind.write_row(self.tick, &self.players);
        self.rewind.write_mobs(self.tick, &self.mobs);
        // Last, so every producer this tick has spoken: the shots, strikes
        // and hammering the animals will hear on their next thinks.
        self.noises.record(
            self.tick,
            &self.events,
            &self.players,
            &self.mobs,
            &self.pieces,
        );
        self.tick += 1;
        if self.tick.is_multiple_of(STATE_HASH_INTERVAL) {
            self.last_hash = self.state_hash();
        }
    }

    /// xxh3 over canonical sim state, allocation-free. Slot order is the
    /// canonical order. `dev_spawn` and the baked `gather` table are
    /// construction input, not state — they influence the sim the way
    /// `seed` does, and pin alongside it (seed + content hash in the WAL
    /// header). The event ring is derived output and stays out.
    pub fn state_hash(&self) -> u64 {
        let mut h = Xxh3::new();
        h.update(&self.seed.to_le_bytes());
        h.update(&self.tick.to_le_bytes());
        for p in self.players.iter() {
            if !p.active {
                continue;
            }
            let mut buf = [0u8; 48];
            buf[0..4].copy_from_slice(&p.id.to_le_bytes());
            buf[4..8].copy_from_slice(&p.body.qx.to_le_bytes());
            buf[8..12].copy_from_slice(&p.body.qy.to_le_bytes());
            buf[12..16].copy_from_slice(&p.body.qz.to_le_bytes());
            buf[16..20].copy_from_slice(&p.body.qvy.to_le_bytes());
            buf[20] = p.body.grounded as u8;
            buf[21..23].copy_from_slice(&p.frame.seq.to_le_bytes());
            buf[23] = p.frame.buttons;
            buf[24..26].copy_from_slice(&p.frame.yaw.to_le_bytes());
            buf[26] = p.frame.pitch;
            buf[27] = p.frame.move_x as u8;
            buf[28] = p.frame.move_z as u8;
            buf[29..37].copy_from_slice(&p.next_swing.to_le_bytes());
            buf[37] = p.frame.sel;
            buf[38..42].copy_from_slice(&p.ws_cell.to_le_bytes());
            buf[42..44].copy_from_slice(&p.ws_mark.to_le_bytes());
            buf[44..46].copy_from_slice(&p.hp.to_le_bytes());
            buf[46..48].copy_from_slice(&p.deaths.to_le_bytes());
            h.update(&buf);
            // A swing on its way in, in its own update rather than widening
            // the buffer above: it decides what the next ticks hit.
            h.update(&p.strike_at.to_le_bytes());
            h.update(&[p.strike_sel, p.strike_favour]);
            // `bloom`, `shot_at` and `trigger_spent` are not hashed and not
            // saved, `hostile`'s rule: a gun's cone settles in a few tenths
            // of a second and a restart lets it, and what they change (where
            // a round went) is in the hash already as the hp it took.
            // The survival clock, in its own buffer rather than widening
            // the one above — every byte of it is sim state (the
            // accumulators included: a replay resuming mid-span with a
            // zeroed remainder would drift, which is wall 5's whole point).
            let mut sv = [0u8; 24];
            sv[0..2].copy_from_slice(&p.hp_max.to_le_bytes());
            sv[2..4].copy_from_slice(&p.food.to_le_bytes());
            sv[4..6].copy_from_slice(&p.water.to_le_bytes());
            sv[6..10].copy_from_slice(&p.food_acc.to_le_bytes());
            sv[10..14].copy_from_slice(&p.water_acc.to_le_bytes());
            sv[14..18].copy_from_slice(&p.hurt_acc.to_le_bytes());
            sv[18..20].copy_from_slice(&p.heal_rem.to_le_bytes());
            sv[20..22].copy_from_slice(&p.heal_total.to_le_bytes());
            h.update(&sv);
            let mut hb = [0u8; 12];
            hb[0..4].copy_from_slice(&p.heal_span.to_le_bytes());
            hb[4..8].copy_from_slice(&p.heal_acc.to_le_bytes());
            // The torch's remainder, for the accumulators' reason exactly
            // (torch fuel v0): a replay resuming mid-point with a zeroed
            // remainder burns the next point six seconds late and every
            // one after it. There is no `lit` byte to hash beside it
            // because a flame is derived, not stored — `light.rs`.
            hb[8..12].copy_from_slice(&p.light_acc.to_le_bytes());
            h.update(&hb);
            // Wet and cold (weather v0). Skip-if-inert per body: a world
            // with exposure disarmed hashes exactly as it always did.
            if p.wet != 0 || p.chill != 0 || p.cold_acc != 0 {
                let mut xb = [0u8; 8];
                xb[0..2].copy_from_slice(&p.wet.to_le_bytes());
                xb[2..4].copy_from_slice(&p.chill.to_le_bytes());
                xb[4..8].copy_from_slice(&p.cold_acc.to_le_bytes());
                h.update(&xb);
            }
            // The Verdigris, the same way: a world nobody walked into hashes
            // as it did before it existed.
            if p.fel != 0 || p.fel_acc != 0 {
                let mut fb = [0u8; 6];
                fb[0..2].copy_from_slice(&p.fel.to_le_bytes());
                fb[2..6].copy_from_slice(&p.fel_acc.to_le_bytes());
                h.update(&fb);
            }
            // The teas (clothing v1), the same way: a body nobody brewed
            // for hashes as it did before.
            for (k, b) in p.brew.iter().enumerate().filter(|(_, b)| b.left_s > 0) {
                h.update(&[k as u8]);
                h.update(&b.to_le_bytes());
            }
            // The held breath, the same way: a world nobody swam in hashes
            // as it did before there was water to hold it under.
            if p.under != 0 {
                h.update(&p.under.to_le_bytes());
            }
            // `hostile` is not hashed and not saved: a restart forgives it,
            // like `safe` it is a clock over the body rather than a fact
            // about it, and everything it changes (hp) is hashed already.
            // `born` is not hashed and not saved either: nothing in the sim
            // reads it, it is the death screen's "alive for", and a load
            // restarts it, so hashing it would split a save/load round trip.
            // `died` and `death_at` are the same kind of thing for the same
            // screen, and skipped for the same reason.
            // The death screen, in its own buffer for the survival clock's
            // reason: every byte is sim state. `dead` most obviously — two
            // shards that disagree about whether a body is standing
            // disagree about everything downstream of it — but the four
            // facts too, because the wire encodes them off this record and
            // a replay that reproduced the position while inventing the
            // weapon would put a different sentence on a player's screen.
            //
            // `sleeping` and `slept_at` ride the same buffer for the same
            // reason. The first decides whether this body has agency at
            // all, so two shards disagreeing about it disagree about every
            // tick after; the second decides which body an eviction takes,
            // so a shard that drifted on it would delete a different
            // player.
            let mut db = [0u8; 19];
            db[0..4].copy_from_slice(&p.death_by.to_le_bytes());
            db[4] = p.dead as u8;
            db[5] = p.death_cause;
            db[6..8].copy_from_slice(&p.death_item.to_le_bytes());
            db[8..10].copy_from_slice(&p.death_range_cm.to_le_bytes());
            db[10] = p.sleeping as u8;
            db[11..19].copy_from_slice(&p.slept_at.to_le_bytes());
            h.update(&db);
            // Down (wounded v0), in its own buffer for `dead`'s reason:
            // whether a body is on the ground decides its speed, its
            // verbs and whether a roll is coming, and the two ticks beside
            // it decide when and whether the next blow is a death.
            let mut wb = [0u8; 17];
            wb[0] = p.wounded as u8;
            wb[1..9].copy_from_slice(&p.wound_until.to_le_bytes());
            wb[9..17].copy_from_slice(&p.rewound_until.to_le_bytes());
            h.update(&p.assist_target.to_le_bytes());
            h.update(&p.assist_by.to_le_bytes());
            h.update(&p.assist_ticks.to_le_bytes());
            h.update(&wb);
            h.update(&[p.seat]);
            for s in p.inv.iter() {
                h.update(&stack_bytes(s));
            }
            // What this body is wearing (armor v0), in its own loop
            // appended after the inventory rather than folded into it.
            // Two reasons and both are load-bearing. It is sim state — a
            // worn piece changes what every hit takes off, so two shards
            // that disagreed about it would disagree about a fight and
            // then about a death — and it is a **separate array**, so
            // widening the inventory's loop to cover it would make one
            // digest out of two stores and hide the next widening of
            // either.
            //
            // This is what moved `GOLDEN_FINAL_HASH` on 2026-08-19, and
            // it moved it deliberately: `worn` is per-player and always
            // present, so unlike `world.rs`'s store loops there is no
            // length prefix to fold zeroes into, and the digest changes
            // the moment the field exists whether or not anything is in
            // it. The hash is behavioural now — it says the sim carries
            // worn equipment — where before it said nothing at all.
            for s in p.worn.iter() {
                h.update(&stack_bytes(s));
            }
            // The owned skins (skins v0): a `Command::SkinsOwned` writes
            // them and they decide what the next skinned craft mints, so
            // two replays that disagreed about them would diverge there.
            h.update(&p.skins.to_le_bytes());
            let mut cb = [0u8; 24 + CRAFT_QUEUE * 6];
            cb[0..8].copy_from_slice(&p.craft_done_at.to_le_bytes());
            // The blueprint mask (research v0). It belongs here for the
            // reason `[backpack]`'s ladder had to reach `canon::hash`, one
            // layer over: a `Command::Research` mutates it, and what it
            // changes is which craft requests the sim will honour from
            // then on. Two replays of one WAL that disagreed about a
            // player's blueprints would diverge on the first gated craft
            // — silently, because every other field still matched.
            cb[8..24].copy_from_slice(&p.known.to_le_bytes());
            for (j, job) in p.jobs.iter().enumerate() {
                let at = 24 + j * 6;
                cb[at..at + 2].copy_from_slice(&job.recipe.to_le_bytes());
                cb[at + 2..at + 4].copy_from_slice(&job.remaining.to_le_bytes());
                cb[at + 4..at + 6].copy_from_slice(&job.skin.to_le_bytes());
            }
            h.update(&cb);
        }
        h.update(&(self.slot_lives.len() as u64).to_le_bytes());
        for e in self.slot_lives.entries() {
            let mut buf = [0u8; 16];
            buf[0..2].copy_from_slice(&e.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&e.cz.to_le_bytes());
            buf[4..6].copy_from_slice(&e.hits.to_le_bytes());
            buf[6] = e.occ;
            buf[8..16].copy_from_slice(&e.respawn_at.to_le_bytes());
            h.update(&buf);
            // A regrowing tree's clock (tree growth v0), only where there is
            // one, so a store with no saplings hashes as it always did.
            if e.grown_at != 0 {
                h.update(&e.grown_at.to_le_bytes());
            }
        }
        h.update(&(self.pieces.len() as u64).to_le_bytes());
        // The placement clocks, in their own pass rather than widening
        // the buffer below — they live in a parallel array precisely so
        // the wire's mirror of `PieceRec` does not carry them
        // (`build.rs`), and the digest follows the storage. State like
        // any other timer: two shards that disagree about when a wall
        // went up disagree about whether it can still be taken down.
        for t in self.pieces.placed() {
            h.update(&t.to_le_bytes());
        }
        for r in self.pieces.entries() {
            let mut buf = [0u8; 13];
            buf[0..2].copy_from_slice(&r.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&r.cz.to_le_bytes());
            buf[4] = r.level;
            buf[5] = r.loc;
            buf[6] = r.row;
            buf[7..9].copy_from_slice(&r.hp.to_le_bytes());
            buf[9..11].copy_from_slice(&r.uh.to_le_bytes());
            // The soft-side facing (hard/soft v0) in the buffer's one
            // spare byte: it prices a swing, so two shards disagreeing
            // about it disagree about a raid.
            buf[11] = r.facing;
            // The column's plate (build plate v1), which widened this
            // buffer from 12 — the first piece field that is a CHOICE
            // rather than a function of (seed, cell). Two shards that
            // disagree about it disagree about where every surface in the
            // column is, which is further than a raid's price: it is
            // whether a body is standing or falling.
            buf[12] = r.plate as u8;
            h.update(&buf);
            // Where it stands on its building's lattice (freeform W3): the
            // identity the support rules read, and the id its collision
            // row is filed under.
            let mut at = [0u8; 24];
            at[0..4].copy_from_slice(&r.id.to_le_bytes());
            at[4..6].copy_from_slice(&r.bld.to_le_bytes());
            at[6] = r.sock.foot;
            at[7] = r.sock.dir;
            for (k, c) in [r.sock.at.a, r.sock.at.b, r.sock.at.c, r.sock.at.d]
                .into_iter()
                .enumerate()
            {
                at[8 + 4 * k..12 + 4 * k].copy_from_slice(&c.to_le_bytes());
            }
            h.update(&at);
        }
        // The buildings' frames, in row order, and the id counter: two
        // shards that disagree about a frame disagree about where every
        // piece in it stands.
        h.update(&self.pieces.next_id().to_le_bytes());
        for (b, f) in self.pieces.buildings().iter() {
            h.update(&b.to_le_bytes());
            h.update(&f.origin_cm.0.to_le_bytes());
            h.update(&f.origin_cm.1.to_le_bytes());
            h.update(&f.band.to_le_bytes());
            h.update(&f.yaw.to_le_bytes());
        }
        // Arrows in the air, and deliberately on the **player** idiom
        // rather than every store's above: skip-if-inactive, with no length
        // prefix. That is not a shortcut, it is the difference between a
        // structural addition that moves `GOLDEN_FINAL_HASH` and one that
        // does not. Every `h.update(&(store.len()))` here folds eight zero
        // bytes even when the store is empty — the box store did exactly
        // that once and `tests/replay.rs`'s doc comment records the eight
        // bytes it cost. An arrow store hashed this way contributes nothing
        // until an arrow is actually fired, so the pinned replay hash stays
        // evidence that this slice changed no path the script walks.
        //
        // Safe without a count for the reason `players` is: slot order is
        // allocation order, allocation is deterministic, so two runs that
        // agree about the shot agree about the index.
        // Bullets in flight, the arrows' shape and the arrows' reason: an
        // empty store folds nothing, so no replay that fires no gun moves.
        for b in self.bullets.entries() {
            let mut buf = [0u8; 44];
            buf[0..4].copy_from_slice(&b.qx.to_le_bytes());
            buf[4..8].copy_from_slice(&b.qy.to_le_bytes());
            buf[8..12].copy_from_slice(&b.qz.to_le_bytes());
            buf[12..16].copy_from_slice(&b.vx.to_le_bytes());
            buf[16..20].copy_from_slice(&b.vy.to_le_bytes());
            buf[20..24].copy_from_slice(&b.vz.to_le_bytes());
            buf[24..28].copy_from_slice(&b.owner.to_le_bytes());
            buf[28..30].copy_from_slice(&b.round.to_le_bytes());
            buf[30..32].copy_from_slice(&b.damage.to_le_bytes());
            buf[32..34].copy_from_slice(&b.life.to_le_bytes());
            buf[34] = b.back;
            buf[36..40].copy_from_slice(&b.volley.to_le_bytes());
            buf[40..44].copy_from_slice(&b.flown.to_le_bytes());
            h.update(&buf);
        }
        for a in self.arrows.entries() {
            let mut buf = [0u8; 40];
            buf[0..4].copy_from_slice(&a.qx.to_le_bytes());
            buf[4..8].copy_from_slice(&a.qy.to_le_bytes());
            buf[8..12].copy_from_slice(&a.qz.to_le_bytes());
            buf[12..16].copy_from_slice(&a.vx.to_le_bytes());
            buf[16..20].copy_from_slice(&a.vy.to_le_bytes());
            buf[20..24].copy_from_slice(&a.vz.to_le_bytes());
            buf[24..26].copy_from_slice(&a.drop.to_le_bytes());
            buf[26..30].copy_from_slice(&a.owner.to_le_bytes());
            buf[30..32].copy_from_slice(&a.item.to_le_bytes());
            buf[32..34].copy_from_slice(&a.damage.to_le_bytes());
            buf[34..36].copy_from_slice(&a.structure.to_le_bytes());
            buf[36..38].copy_from_slice(&a.life.to_le_bytes());
            buf[38..40].copy_from_slice(&a.round.to_le_bytes());
            h.update(&buf);
            h.update(&a.flown.to_le_bytes());
            // A thrown weapon in flight is the item itself; an arrow folds
            // nothing more, so no pinned hash of a bow's flight moves.
            if a.hurled.count > 0 {
                h.update(&a.hurled.to_le());
            }
        }
        // Arrows that have landed (`spent.rs`). Length-prefixed, unlike the
        // block above — this store is dense with an explicit `len` where
        // `Arrows` is a slotted array with holes, so the count is state
        // here and an artefact there.
        //
        // **The whole block is skipped while nothing has ever landed**,
        // which is the arrow idiom's payoff kept rather than its shape:
        // a world where no arrow has hit anything folds not one byte, so
        // `GOLDEN_FINAL_HASH` stays evidence about the script it pins.
        // `evictions` is part of the condition and not only of the body,
        // because a store that filled and was then emptied by pickups has
        // a zero length and a history — and that history is the only
        // evidence an eviction leaves (`MAX_SPENT_ARROWS`, and
        // `World::evictions` one field over makes the same argument about
        // sleeping bodies).
        if !self.spent.is_empty() || self.spent.evictions() > 0 {
            h.update(&(self.spent.len() as u64).to_le_bytes());
            for e in self.spent.entries() {
                let mut buf = [0u8; 18];
                buf[0..4].copy_from_slice(&e.qx.to_le_bytes());
                buf[4..8].copy_from_slice(&e.qy.to_le_bytes());
                buf[8..12].copy_from_slice(&e.qz.to_le_bytes());
                buf[12..14].copy_from_slice(&e.round.to_le_bytes());
                buf[14..18].copy_from_slice(&e.host.to_le_bytes());
                h.update(&buf);
                h.update(&e.ready_at.to_le_bytes());
                h.update(&e.life.to_le_bytes());
                // Where in its body and which way, only when it has one, so
                // a store of arrows without folds what it always did.
                if e.off != [0; 3] || e.dir != [0; 3] {
                    for v in e.off {
                        h.update(&v.to_le_bytes());
                    }
                    h.update(&[e.dir[0] as u8, e.dir[1] as u8, e.dir[2] as u8]);
                }
            }
            h.update(&self.spent.evictions().to_le_bytes());
        }
        // The animal roster, on the arrow idiom above and for its reason:
        // **skip-if-not-alive, no length prefix**, so a world whose content
        // arms no species folds not one byte here and `GOLDEN_FINAL_HASH`
        // stays evidence about the script it pins rather than about this
        // slice landing.
        //
        // A slot's home is NOT hashed and that is the same call `haven`
        // makes one field over: it is a pure function of the seed,
        // recomputed identically by every build, so it is worldgen and not
        // state. What is hashed is everything a tick can move — including
        // `respawn_at` and `roused_until`, which are deadlines rather than
        // counters for the reason `charges` states, and `awake`, because
        // two shards that disagree about which animals are dormant will
        // disagree about every position downstream of it.
        for m in self.mobs.m.iter() {
            if !m.alive {
                continue;
            }
            let mut buf = [0u8; 40];
            buf[0..4].copy_from_slice(&m.body.qx.to_le_bytes());
            buf[4..8].copy_from_slice(&m.body.qy.to_le_bytes());
            buf[8..12].copy_from_slice(&m.body.qz.to_le_bytes());
            buf[12..16].copy_from_slice(&m.body.qvy.to_le_bytes());
            buf[16] = m.body.grounded as u8;
            buf[17] = m.kind;
            buf[18] = m.gait as u8;
            buf[19] = m.awake as u8;
            buf[20..22].copy_from_slice(&m.yaw.to_le_bytes());
            buf[22..24].copy_from_slice(&m.hp.to_le_bytes());
            buf[24..32].copy_from_slice(&m.roused_until.to_le_bytes());
            buf[32..40].copy_from_slice(&m.respawn_at.to_le_bytes());
            h.update(&buf);
            // The brain (`brain.rs`) and the route it is walking: every
            // field a think writes, because two shards that disagree about
            // a state or a corner disagree about every position after it.
            let mut b = [0u8; 48];
            b[0] = m.state as u8;
            b[1] = m.status;
            b[2] = m.target as u8;
            b[3] = m.tries;
            b[4] = m.stuck;
            b[5] = m.leg;
            b[6..8].copy_from_slice(&m.want_yaw.to_le_bytes());
            b[8..16].copy_from_slice(&m.state_until.to_le_bytes());
            b[16..24].copy_from_slice(&m.calm_until.to_le_bytes());
            b[24..28].copy_from_slice(&m.last_qx.to_le_bytes());
            b[28..32].copy_from_slice(&m.last_qz.to_le_bytes());
            b[32..36].copy_from_slice(&m.path.goal_qx.to_le_bytes());
            b[36..40].copy_from_slice(&m.path.goal_qz.to_le_bytes());
            b[40] = m.path.len;
            b[41] = m.path.next;
            b[42] = m.path.partial as u8 | (m.path.arrived as u8) << 1 | (m.path.tight as u8) << 2;
            b[43..45].copy_from_slice(&m.path.stop_cm.to_le_bytes());
            // Turned (`blight::turns`): zero for an animal in clean ground,
            // so a roster that never turns hashes as it always did.
            b[45] = m.turned as u8;
            // A bred brain's latched choice (`brain::Nets`): zero for every
            // animal no net drives, so a world without one hashes as it did.
            b[46] = m.pick;
            b[47] = (m.target >> 8) as u8;
            h.update(&b);
            if m.pressed_at != 0 {
                h.update(&m.pressed_at.to_le_bytes());
            }
            let mut poi = [0u8; 24];
            poi[0..4].copy_from_slice(&m.poi_qx.to_le_bytes());
            poi[4..8].copy_from_slice(&m.poi_qz.to_le_bytes());
            poi[8..16].copy_from_slice(&m.poi_until.to_le_bytes());
            poi[16..24].copy_from_slice(&m.hurt_at.to_le_bytes());
            h.update(&poi);
            h.update(&m.howled_at.to_le_bytes());
            h.update(&[m.ambushed as u8]);
            for k in 0..m.path.len as usize {
                h.update(&m.path.cx[k].to_le_bytes());
                h.update(&m.path.cz[k].to_le_bytes());
            }
        }
        // The heli's brain, only once it has one: an unarmed world's
        // `Heli` is `Default` and folds nothing, so no golden moves.
        if self.heli != crate::heli::Heli::default() {
            h.update(&self.heli.hash_bytes());
        }
        // The announced things, the same rule: an empty table folds nothing.
        for e in self.escorts.iter().filter(|e| e.looks > 0) {
            h.update(&e.looks.to_le_bytes());
            for (id, seen) in e.ids.iter().zip(&e.seen) {
                h.update(&id.to_le_bytes());
                h.update(&seen.to_le_bytes());
            }
        }
        if self.beacons != crate::beacon::Beacons::default() {
            for b in self.beacons.b.iter() {
                h.update(&b.to_bytes());
            }
        }
        // The labs' seals, the same rule.
        if self.seals != [crate::lab::Seal::default(); crate::limits::MAX_LABS] {
            for s in self.seals.iter() {
                h.update(&s.to_bytes());
            }
        }
        // The sentries' brains, the heli's rule: one only once it has a
        // target, so an unarmed world folds nothing.
        for g in self.sentries.iter() {
            if *g != crate::sentry::Sentry::default() {
                h.update(&g.hash_bytes());
            }
        }
        // The turret table, the same rule: an empty one folds nothing.
        for t in self.turrets.iter() {
            if *t != crate::turret::Turret::default() {
                h.update(&t.hash_bytes());
            }
        }
        // The vending machines' offers (`shop.rs`), on the arrow idiom: no
        // length prefix, so a world without a shop hashes as it did.
        for r in self.deploys.shops().entries() {
            h.update(&r.hash_bytes());
        }
        // The turrets' lists, the same idiom: a world where every turret
        // still spares its owner alone hashes as it did.
        for r in self.deploys.turret_recs().entries() {
            h.update(&r.hash_bytes());
        }
        // Electricity (`power.rs`), the same idiom: the wires and charges a
        // save carries, then the solve while it holds a part.
        for w in self.deploys.power().wires() {
            h.update(&w.bytes());
        }
        for c in self.deploys.power().cells() {
            h.update(&c.key.to_le_bytes());
            h.update(&c.charge.to_le_bytes());
        }
        self.power.grid.hash_into(&mut |b| h.update(b));
        // The casino's held stakes and running spins (`casino.rs`), on the
        // same idiom: a world nobody gambled in hashes as it did.
        for seat in self.casino.seated() {
            h.update(&seat.hash_bytes());
        }
        for (k, s) in self
            .casino
            .slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.id != 0)
        {
            h.update(&[k as u8]);
            h.update(&s.hash_bytes());
        }
        h.update(&(self.deploys.len() as u64).to_le_bytes());
        for d in self.deploys.entries() {
            let mut buf = [0u8; 20];
            buf[0..2].copy_from_slice(&d.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&d.cz.to_le_bytes());
            buf[4] = d.level;
            buf[5] = d.loc;
            buf[6] = d.row;
            buf[7..9].copy_from_slice(&d.hp.to_le_bytes());
            buf[9..11].copy_from_slice(&d.uh.to_le_bytes());
            buf[11..15].copy_from_slice(&d.owner.to_le_bytes());
            buf[15] = d.open as u8;
            buf[16] = d.locked as u8;
            // Where it stands (free placement): the pose decides where
            // its collision is, so two shards that disagree about it
            // disagree about every step taken beside it.
            buf[17] = d.pose.ox as u8;
            buf[18] = d.pose.oz as u8;
            buf[19] = d.pose.yaw;
            h.update(&buf);
            // Its skin, only when it wears one: an unskinned world hashes
            // as it did before skins could be placed (the goldens).
            if d.skin != 0 {
                h.update(&d.skin.to_le_bytes());
            }
        }
        // The code locks (lock v1). Every byte is state a shard can
        // disagree about and a raid can turn on: two shards that disagree
        // about a remembered list disagree about who is inside the base
        // ten seconds from now, and the miss counters decide whether the
        // next press is a shock or a shut keypad.
        //
        // Hashed on the **arrow** idiom — no length prefix — and that is
        // deliberate for the reason the arrow store states next door: a
        // `h.update(&len)` folds eight zero bytes even for an empty store
        // and would move `GOLDEN_FINAL_HASH` for a slice the replay
        // script never exercises. A dense store's iteration order is
        // insert order rewritten by swap-remove, and both are commands'
        // consequences, so it is as deterministic as `entries` above.
        for l in self.deploys.locks() {
            let mut buf = [0u8; 14];
            buf[0..2].copy_from_slice(&l.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&l.cz.to_le_bytes());
            buf[4] = l.level;
            buf[5] = l.loc;
            buf[6..10].copy_from_slice(&l.owner.to_le_bytes());
            buf[10..12].copy_from_slice(&l.code.to_le_bytes());
            buf[12..14].copy_from_slice(&l.guest_code.to_le_bytes());
            h.update(&buf);
            let mut sb = [0u8; 20];
            sb[0] = l.locked as u8;
            sb[1] = l.auth.len() as u8;
            sb[2] = l.guests.len() as u8;
            sb[3] = l.misses;
            sb[4..12].copy_from_slice(&l.last_miss.to_le_bytes());
            sb[12..20].copy_from_slice(&l.shut_until.to_le_bytes());
            h.update(&sb);
            // The lists themselves, whole rather than to `n_auth`: a slot
            // past the count is zeroed by `reset_lists` and by
            // `remove_at`, so folding all of it is folding state, and a
            // store that ever left residue there would be caught rather
            // than hidden.
            for id in l.auth.raw().iter().chain(l.guests.raw().iter()) {
                h.update(&id.to_le_bytes());
            }
        }
        // Burning fuses. State as plainly as anything here: two shards
        // that disagree about a live charge disagree about whether a base
        // is standing ten seconds from now, and `fires_at` is hashed
        // rather than a remaining count for the reason the record keeps a
        // deadline — the absolute tick is the fact, and a remainder is a
        // view of it that a replay resuming mid-fuse would have to rebuild.
        h.update(&(self.charges.len() as u64).to_le_bytes());
        for c in self.charges.entries() {
            let mut buf = [0u8; 25];
            buf[0..2].copy_from_slice(&c.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&c.cz.to_le_bytes());
            buf[4] = c.level;
            buf[5] = c.loc;
            buf[6] = c.deploy as u8;
            buf[7..9].copy_from_slice(&c.structure.to_le_bytes());
            // The blast's other two copied-at-plant numbers (satchel
            // blast v0): two shards disagreeing about a live charge's
            // radius disagree about which walls are standing next tick.
            buf[9..11].copy_from_slice(&c.damage.to_le_bytes());
            buf[11..13].copy_from_slice(&c.blast_cm.to_le_bytes());
            buf[13..21].copy_from_slice(&c.fires_at.to_le_bytes());
            // The planter rides the digest too: it is on the wire off this
            // record, so a replay that reproduced the blast while
            // inventing the raider would put a different name on it.
            buf[21..25].copy_from_slice(&c.owner.to_le_bytes());
            h.update(&buf);
        }
        // Fires burning: where, until when, and whose — the death a fire
        // deals is its archer's. Only when there are any, so a world without
        // one hashes as it did before fire arrows.
        if !self.fires.is_empty() {
            h.update(&(self.fires.len() as u64).to_le_bytes());
        }
        for f in self.fires.entries() {
            let mut buf = [0u8; 28];
            buf[0..4].copy_from_slice(&f.qx.to_le_bytes());
            buf[4..8].copy_from_slice(&f.qy.to_le_bytes());
            buf[8..12].copy_from_slice(&f.qz.to_le_bytes());
            buf[12..20].copy_from_slice(&f.until.to_le_bytes());
            buf[20..24].copy_from_slice(&f.owner.to_le_bytes());
            buf[24..26].copy_from_slice(&f.item.to_le_bytes());
            buf[26..28].copy_from_slice(&f.range_cm.to_le_bytes());
            h.update(&buf);
        }
        // The bag cooldowns, in their own pass rather than widening the
        // buffer above — they live in a parallel array precisely so the
        // wire's mirror of `DeployRec` does not carry them (deploy.rs), and
        // the digest follows the storage. They are state like any other
        // timer here: two shards that disagree about which bags are spent
        // disagree about where the next death wakes, and a hash that could
        // not see it would call them the same world.
        for r in self.deploys.bag_ready() {
            h.update(&r.to_le_bytes());
        }
        // ...and the deploy placement clocks, for the same reason.
        for t in self.deploys.placed() {
            h.update(&t.to_le_bytes());
        }
        h.update(&(self.deploys.hearths().len() as u64).to_le_bytes());
        for hr in self.deploys.hearths() {
            let mut buf = [0u8; 12];
            buf[0..2].copy_from_slice(&hr.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&hr.cz.to_le_bytes());
            buf[4] = hr.level;
            buf[5..9].copy_from_slice(&hr.owner.to_le_bytes());
            buf[9] = hr.loc;
            h.update(&buf);
            for s in hr.stock.iter() {
                h.update(&s.to_le_bytes());
            }
            // The crew (hearth crew v1). State as plainly as the stock is:
            // two shards that disagree about who may build inside a claim
            // disagree about whether the next foundation lands. The whole
            // backing array, tail included, for `Roster`'s stated reason —
            // residue there would be invisible state, and `remove` zeroes
            // what it vacates precisely so this fold is exact.
            h.update(&(hr.crew.len() as u32).to_le_bytes());
            for id in hr.crew.raw().iter() {
                h.update(&id.to_le_bytes());
            }
        }
        // Box contents, in the dense list's own order — which is
        // placement order rewritten by swap-remove, and deterministic for
        // the same reason `entries` above is: every insert and every
        // removal is a command's consequence, replayed in the same order.
        h.update(&(self.deploys.boxes().len() as u64).to_le_bytes());
        for bx in self.deploys.boxes() {
            let mut buf = [0u8; 13];
            buf[0..2].copy_from_slice(&bx.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&bx.cz.to_le_bytes());
            buf[4] = bx.level;
            buf[5..9].copy_from_slice(&bx.owner.to_le_bytes());
            buf[9] = bx.loc;
            buf[10] = bx.pose.ox as u8;
            buf[11] = bx.pose.oz as u8;
            buf[12] = bx.pose.yaw;
            h.update(&buf);
            for s in bx.items.iter() {
                h.update(&stack_bytes(s));
            }
        }
        // Oven state, in its own pass beside the contents for the reason
        // the bag cooldowns get one: it lives in a parallel array so the
        // container-sync message does not carry it, and the digest
        // follows the storage. It is state and not decoration — two
        // shards that disagree about which fires are lit disagree about
        // how much charcoal exists an hour from now.
        for ov in self.deploys.oven_states() {
            let mut buf = [0u8; 6];
            buf[0] = ov.arch;
            buf[1] = ov.lit as u8;
            buf[2..4].copy_from_slice(&ov.burn.to_le_bytes());
            buf[4..6].copy_from_slice(&ov.bank.to_le_bytes());
            h.update(&buf);
            for c in ov.cook.iter() {
                h.update(&c.to_le_bytes());
            }
            // A planter's or a catcher's tank (farming v2), only where there
            // is one, so a world without one hashes as it did before.
            if crate::oven::OvenState::arch_has_tank(ov.arch) {
                h.update(&ov.water.to_le_bytes());
            }
        }
        // The farm (`farm.rs`), only once it has ever held a plant (the
        // fires' idiom): every field of every plant. The hint is a lookup
        // accelerator and never folded.
        if !self.farm.is_empty() || self.farm.next_id() > 1 {
            h.update(&(self.farm.len() as u64).to_le_bytes());
            h.update(&self.farm.next_id().to_le_bytes());
            for p in self.farm.entries() {
                let mut buf = [0u8; crate::farm::PLANT_BYTES];
                crate::farm::pack(p, &mut buf);
                h.update(&buf);
            }
        }
        h.update(&(self.backpacks.len() as u64).to_le_bytes());
        for b in self.backpacks.entries() {
            let mut buf = [0u8; 28];
            buf[0..4].copy_from_slice(&b.id.to_le_bytes());
            buf[4..8].copy_from_slice(&b.qx.to_le_bytes());
            buf[8..12].copy_from_slice(&b.qy.to_le_bytes());
            buf[12..16].copy_from_slice(&b.qz.to_le_bytes());
            buf[16..20].copy_from_slice(&b.owner.to_le_bytes());
            buf[20..28].copy_from_slice(&b.expires.to_le_bytes());
            h.update(&buf);
            for s in b.items.iter() {
                h.update(&stack_bytes(s));
            }
        }
        // The id counter is state, not a cursor: a replay that reused an
        // id the first run retired would name two different bags the same
        // thing, and every downstream client keyed on it would agree with
        // neither.
        h.update(&self.backpacks.next_id().to_le_bytes());
        // Loose stacks on the ground (`grounditem.rs`). Hashed for the
        // reason every store here is: a take mutates an inventory, so two
        // replays that disagreed about where a stack lies — or about
        // whether one is still there — would disagree about what a player
        // is carrying one command later. This is why the store is also
        // *saved* (format 14) rather than swept on reboot: a world save
        // whose reload changed this digest is the thing
        // `tests/worldsave.rs` exists to refuse.
        //
        // **Skipped whole while no barrel has ever burst**, which is the
        // arrow idiom two blocks up and kept for its reason:
        // `GOLDEN_FINAL_HASH` should be evidence about the script it pins,
        // not about a store existing. `next_id > 1` is the history term —
        // monotonic, so a store that filled and was then emptied by
        // pickups still folds its bytes, exactly as `spent`'s eviction
        // counter does.
        if !self.ground_items.is_empty() || self.ground_items.next_id() > 1 {
            h.update(&(self.ground_items.len() as u64).to_le_bytes());
            for g in self.ground_items.entries() {
                // 30 bytes, and the whole `expires` in it: a truncated
                // tick would call two stacks equal right up until one of
                // them vanished, which is the trap `refill_at` names one
                // store down.
                let mut buf = [0u8; 24 + ItemStack::BYTES];
                buf[0..4].copy_from_slice(&g.id.to_le_bytes());
                buf[4..8].copy_from_slice(&g.qx.to_le_bytes());
                buf[8..12].copy_from_slice(&g.qy.to_le_bytes());
                buf[12..16].copy_from_slice(&g.qz.to_le_bytes());
                buf[16..16 + ItemStack::BYTES].copy_from_slice(&stack_bytes(&g.stack));
                buf[16 + ItemStack::BYTES..].copy_from_slice(&g.expires.to_le_bytes());
                h.update(&buf);
                // A stuck arrow's angle, only when it has one, so a store
                // of things lying on the ground folds what it always did.
                if g.dir != [0; 3] {
                    h.update(&[g.dir[0] as u8, g.dir[1] as u8, g.dir[2] as u8]);
                }
            }
            h.update(&self.ground_items.next_id().to_le_bytes());
        }
        // World containers (`worldcont.rs`). Every saved field is hashed
        // (`qy` is derived from the cell and re-derived at load, never read
        // from a file) including `refill_at`: two shards whose crates were emptied on
        // different ticks agree about the contents (both empty) and
        // disagree about *when they pay again*, which is a divergence that
        // would otherwise stay silent until the first refill.
        h.update(&(self.world_conts.len() as u64).to_le_bytes());
        for c in self.world_conts.entries() {
            let mut buf = [0u8; 21];
            buf[0..2].copy_from_slice(&c.cx.to_le_bytes());
            buf[2..4].copy_from_slice(&c.cz.to_le_bytes());
            buf[4..8].copy_from_slice(&c.qx.to_le_bytes());
            buf[8..12].copy_from_slice(&c.qz.to_le_bytes());
            buf[12] = c.table;
            buf[13..21].copy_from_slice(&c.refill_at.to_le_bytes());
            h.update(&buf);
            for s in c.items.iter() {
                h.update(&stack_bytes(s));
            }
        }
        h.update(&self.sweep_piece.to_le_bytes());
        h.update(&self.sweep_deploy.to_le_bytes());
        h.update(&self.sweep_support.to_le_bytes());
        h.update(&self.evictions.to_le_bytes());
        // Skip-if-inert: a world nobody ever forced hashes as it always did.
        if self.env != crate::weather::Env::default() {
            let e = &self.env;
            let mut buf = [0u8; 26];
            buf[0] = e.mode;
            buf[1..9].copy_from_slice(&e.fade_end.to_le_bytes());
            let f = e.from;
            for (i, v) in [f.cloud, f.dark, f.rain, f.fog, f.wind, f.thunder]
                .into_iter()
                .enumerate()
            {
                buf[9 + i * 2..11 + i * 2].copy_from_slice(&v.to_le_bytes());
            }
            buf[21] = f.wind_dir;
            buf[22..26].copy_from_slice(&e.day_offset.to_le_bytes());
            h.update(&buf);
        }
        // The works (`works.rs`), skip-if-fresh like the heli: a world whose
        // works never moved hashes as it did before they existed. `unlocks`
        // is derived from the table and not folded twice.
        if !self.works.is_fresh() {
            for w in self.works.w.iter() {
                h.update(&w.to_bytes());
            }
        }
        // The hour the wipe gave the finale, which `Command::WipeAt` moves.
        if let Some((_, d)) = self.works_def.finale().filter(|(_, d)| d.ends) {
            h.update(&d.fallback_at.to_le_bytes());
        }
        // The arc's secret and its dials (`mech.rs`), on the same terms.
        if !self.arc.is_fresh() {
            h.update(&self.arc.salt.to_le_bytes());
            for m in self.arc.mechs.iter() {
                h.update(&m.to_bytes());
            }
        }
        // The blight's salt (`blight.rs`), only once one is drawn, so a world
        // without one hashes as it always did. The outbreaks it draws are
        // derived from it and the seed, and are not folded twice.
        if self.blight_salt != 0 {
            h.update(&self.blight_salt.to_le_bytes());
        }
        // The glyphs each player reads (`lore.rs`), only where there are
        // any, so a world nobody has read in hashes as it always did.
        for p in self.players.iter().filter(|p| p.active && p.glyphs != 0) {
            h.update(&p.id.to_le_bytes());
            h.update(&p.glyphs.to_le_bytes());
        }
        h.digest()
    }
}

/// One stack as `state_hash` folds it (`ItemStack::to_le`).
fn stack_bytes(s: &ItemStack) -> [u8; ItemStack::BYTES] {
    s.to_le()
}

/// [`World::secret_seed`]'s channel of the salt (`rng::salted`), apart from
/// the respawn jitter's (`gather::respawn_seed`).
const CH_SECRET_SEED: u64 = 0x7365_6372_6574_5f73;

/// The gun cone's channel of the salt (`rng::salted`), apart from
/// [`CH_SECRET_SEED`]'s: the cone shows the most of any draw, and the draws
/// on the secret seed show enough to name that seed.
const CH_CONE_KEY: u64 = 0x636f_6e65_5f6b_6579;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain;

    /// The point and seed `ci/browser_smoke.mjs` put both tabs on. That gate
    /// is deleted; this native guard is what it was written to back up, so a
    /// worldgen change that sinks or steepens the spawn fails here.
    const SMOKE_SEED: u64 = 20260731;
    const SMOKE_SPAWN: (f32, f32) = (2048.0, 2048.0);

    /// Rust's traps (`World::prick_deploys`): floor spikes cut a body
    /// standing on them and spare one a step off the board; a barbed
    /// barricade cuts the body pressed against it and spares one an arm's
    /// length away. Each on flat ground found by the foundation test, so the
    /// body and the board stand at one height.
    #[test]
    fn traps_cut_whoever_touches_them() {
        use crate::build::{build_cell_of, foundation_terrain_ok, BUILD_CELL_M};
        use crate::collide::CAPSULE_RADIUS_M;
        use crate::deploy::{DeployContent, DeployRec, ARCH_BARRICADE_BARBED, ARCH_FLOOR_SPIKES};
        use crate::footprint::Pose;
        let seed = SMOKE_SEED;
        let haven = terrain::haven(seed);
        let n = build_cell_of(terrain::ISLAND_SIZE) as u16;
        let flat = (0..n)
            .flat_map(|cz| (0..n).map(move |cx| (cx, cz)))
            .find(|&(cx, cz)| {
                let (x, z) = crate::footprint::centre(cx, cz, Pose::CENTRE);
                terrain::height(seed, x, z) > 2.0
                    && (-2..=2).all(|k| {
                        foundation_terrain_ok(seed, &haven, x + k as f32 * BUILD_CELL_M * 0.3, z)
                            && foundation_terrain_ok(seed, &haven, x, z + k as f32 * 0.9)
                    })
            })
            .expect("a flat cell on the smoke seed");
        let barbed_off = 0.3 + CAPSULE_RADIUS_M + 0.05;
        for (arch, dz, hp, cut) in [
            (ARCH_FLOOR_SPIKES, 0.0, SPIKES_HP, true),
            (ARCH_FLOOR_SPIKES, 1.4, SPIKES_HP, false),
            (ARCH_BARRICADE_BARBED, barbed_off, BARBED_HP, true),
            (ARCH_BARRICADE_BARBED, barbed_off + 0.6, BARBED_HP, false),
        ] {
            let mut w = Box::new(World::new(seed));
            let mut dc = DeployContent::probe_fixture();
            dc.defs[1].arch = arch;
            w.deploy = dc;
            let rec = DeployRec {
                cx: flat.0,
                cz: flat.1,
                row: 1,
                hp: 100,
                pose: Pose::CENTRE,
                ..DeployRec::default()
            };
            w.deploys.restore(&[rec], &[0], &[0], &[], &[], &[], &[]);
            let (x, z) = rec.xz();
            w.dev_spawn = Some((x, z + dz));
            w.tick(&[Command::Join { id: 1 }]);
            (w.players[0].hp, w.players[0].hp_max) = (100, 100);
            w.players[0].safe = false;
            let mut hurt = 0;
            for _ in 0..CACTUS_PERIOD_TICKS * 2 {
                w.tick(&[]);
                hurt += w
                    .events
                    .entries()
                    .iter()
                    .filter(|e| e.code == EV_HURT && e.a == 1)
                    .count();
            }
            if cut {
                assert!(hurt >= 1, "arch {arch} at {dz:.2} m: never cut");
                assert!(
                    w.players[0].hp <= 100 - hp,
                    "arch {arch}: the cut did not land"
                );
            } else {
                assert_eq!(hurt, 0, "arch {arch} cut a body {dz:.2} m off");
                assert_eq!(w.players[0].hp, 100);
            }
        }
    }

    /// A rug's comfort (`World::furnish_comfort`): its row's per mille within
    /// its own reach and nothing past it, no fire needed; two rugs in reach
    /// are one rug's worth; and on top of a fire's, under the cap.
    #[test]
    fn a_rug_comforts_without_a_fire_and_does_not_stack() {
        use crate::build::{build_cell_of, foundation_terrain_ok, BUILD_CELL_M};
        use crate::deploy::{DeployContent, DeployRec, ARCH_RUG};
        use crate::exposure::comfort_target;
        use crate::footprint::Pose;
        let seed = SMOKE_SEED;
        let haven = terrain::haven(seed);
        let n = build_cell_of(terrain::ISLAND_SIZE) as u16;
        let flat = (0..n.saturating_sub(1))
            .flat_map(|cz| (0..n.saturating_sub(1)).map(move |cx| (cx, cz)))
            .find(|&(cx, cz)| {
                let (x, z) = crate::footprint::centre(cx, cz, Pose::CENTRE);
                terrain::height(seed, x, z) > 2.0
                    && (-2..=4).all(|k| {
                        foundation_terrain_ok(seed, &haven, x + k as f32 * BUILD_CELL_M * 0.5, z)
                            && foundation_terrain_ok(seed, &haven, x, z + k as f32 * 0.9)
                    })
            })
            .expect("a flat cell on the smoke seed");
        let rug = |cx: u16| DeployRec {
            cx,
            cz: flat.1,
            row: 1,
            hp: 100,
            pose: Pose::CENTRE,
            ..DeployRec::default()
        };
        let world = |recs: &[DeployRec]| {
            let mut w = Box::new(World::new(seed));
            let mut dc = DeployContent::probe_fixture();
            dc.defs[1].arch = ARCH_RUG;
            let item = usize::from(dc.defs[1].item);
            w.deploy = dc;
            w.survival.exposure.fire_comfort = 500;
            w.survival.exposure.company_comfort = 250;
            w.survival.exposure.furnish[item] = 150;
            w.survival.exposure.furnish_radius_cm[item] = 300;
            let zeros = vec![0; recs.len()];
            w.deploys.restore(recs, &zeros, &zeros, &[], &[], &[], &[]);
            w
        };
        let at = |x: f32, z: f32| (x, z, terrain::ground(seed, &haven, x, z));

        let w = world(&[rug(flat.0)]);
        let (x, z) = rug(flat.0).xz();
        let (px, pz, feet) = at(x, z + 1.0);
        assert_eq!(w.furnish_comfort(px, pz, feet), 150, "within its reach");
        let (px, pz, feet) = at(x, z + 3.2);
        assert_eq!(w.furnish_comfort(px, pz, feet), 0, "past its reach");

        // Two rugs a cell apart, a body between them: in reach of both.
        let w2 = world(&[rug(flat.0), rug(flat.0 + 1)]);
        let (px, pz, feet) = at(x + BUILD_CELL_M * 0.5, z);
        assert_eq!(w2.furnish_comfort(px, pz, feet), 150, "two rugs are one");

        // With no rug content at all the scan answers nothing.
        let mut bare = world(&[rug(flat.0)]);
        bare.survival.exposure.furnish = [0; crate::limits::MAX_ITEM_DEFS];
        let (px, pz, feet) = at(x, z);
        assert_eq!(bare.furnish_comfort(px, pz, feet), 0);

        // The sum: alone, with a fire, with a fire and a crowd (capped).
        let ec = &w.survival.exposure;
        assert_eq!(
            comfort_target(ec, false, 2, 0, 150),
            150,
            "no fire, no company"
        );
        assert_eq!(comfort_target(ec, true, 0, 0, 150), 650);
        assert_eq!(comfort_target(ec, true, 1, 0, 150), 900);
        assert_eq!(comfort_target(ec, true, 4, 0, 150), 1000, "capped");

        // And it reaches the body through `exposure_inputs`, with no fire.
        let mut w = world(&[rug(flat.0)]);
        w.dev_spawn = Some((x, z + 0.5));
        w.tick(&[Command::Join { id: 1 }]);
        let inp = w.exposure_inputs(0, &crate::weather::Wx::default(), false, 0);
        assert!(!inp.fire);
        assert_eq!(inp.comfort, 150);
    }

    /// **Wear is in `state_hash`, in all four container stores** (item
    /// durability v0, gate 4): two worlds differing ONLY in one stack's
    /// condition must hash differently — for the player inventory, a
    /// ground bag, a deployed box and a world container, each store
    /// proven alone. Proven red by omitting the `cond` bytes from any of
    /// the four `[0u8; 6]` loops above: the store whose loop was narrowed
    /// hashes the two worlds identical and its assert fires.
    #[test]
    fn condition_is_hashed_in_every_container_store() {
        use crate::backpack::BackpackRec;
        use crate::deploy::BoxRec;
        use crate::worldcont::WorldContRec;

        let base = || {
            let mut w = Box::new(World::new(SMOKE_SEED));
            w.tick(&[Command::Join { id: 7 }]);
            w
        };
        let stack = |cond: u16| ItemStack {
            item: 3,
            count: 1,
            cond,
            skin: 0,
            ..ItemStack::EMPTY
        };

        // 1. The player inventory loop.
        let mut a = base();
        let mut b = base();
        a.players[0].inv[4] = stack(100);
        b.players[0].inv[4] = stack(101);
        assert_ne!(
            a.state_hash(),
            b.state_hash(),
            "two worlds differing only in a held stack's condition hashed \
             the same — the inventory loop dropped the cond bytes"
        );

        // 2. The ground-bag loop.
        let bag = |cond: u16| {
            let mut r = BackpackRec {
                id: 1,
                qx: 100,
                qy: 50,
                qz: 100,
                owner: 7,
                expires: 999,
                items: [ItemStack::default(); INV_SLOTS],
            };
            r.items[2] = stack(cond);
            r
        };
        let mut a = base();
        let mut b = base();
        a.backpacks.restore(&[bag(100)], 2);
        b.backpacks.restore(&[bag(101)], 2);
        assert_ne!(
            a.state_hash(),
            b.state_hash(),
            "two worlds differing only in a bagged stack's condition hashed \
             the same — the backpack loop dropped the cond bytes"
        );

        // 3. The deployed-box loop. The deploy store restores empty except
        // for one box record; the record slices are all index-aligned.
        let boxed = |cond: u16| {
            let mut r = BoxRec {
                cx: 10,
                cz: 10,
                level: 0,
                owner: 7,
                items: [ItemStack::default(); crate::limits::BOX_SLOTS],
                ..BoxRec::default()
            };
            r.items[1] = stack(cond);
            r
        };
        let mut a = base();
        let mut b = base();
        a.deploys.restore(
            &[],
            &[],
            &[],
            &[],
            &[boxed(100)],
            &[crate::oven::OvenState::default()],
            &[],
        );
        b.deploys.restore(
            &[],
            &[],
            &[],
            &[],
            &[boxed(101)],
            &[crate::oven::OvenState::default()],
            &[],
        );
        assert_ne!(
            a.state_hash(),
            b.state_hash(),
            "two worlds differing only in a boxed stack's condition hashed \
             the same — the box loop dropped the cond bytes"
        );

        // 4. The world-container loop.
        let cont = |cond: u16| {
            let mut r = WorldContRec {
                cx: 20,
                cz: 20,
                qx: 5_000,
                qy: 0,
                qz: 5_000,
                table: crate::loot::LOOT_CRATE as u8,
                refill_at: 0,
                items: [ItemStack::default(); INV_SLOTS],
            };
            r.items[0] = stack(cond);
            r
        };
        let mut a = base();
        let mut b = base();
        a.world_conts.restore(&[cont(100)]);
        b.world_conts.restore(&[cont(101)]);
        assert_ne!(
            a.state_hash(),
            b.state_hash(),
            "two worlds differing only in a crated stack's condition hashed \
             the same — the world-container loop dropped the cond bytes"
        );
    }

    #[test]
    fn dev_spawn_overrides_every_join() {
        let mut w = World::new(SMOKE_SEED);
        w.dev_spawn = Some(SMOKE_SPAWN);
        w.tick(&[Command::Join { id: 7 }, Command::Join { id: 8 }]);
        for id in [7u32, 8] {
            let p = w.players.iter().find(|p| p.active && p.id == id).unwrap();
            // Body::at quantizes at 3 cm x/z: exact in quantized space.
            assert_eq!(p.body.qx, movement::quant_xz(SMOKE_SPAWN.0));
            assert_eq!(p.body.qz, movement::quant_xz(SMOKE_SPAWN.1));
        }
        // And None still scatters: two ids land apart.
        let mut w2 = World::new(SMOKE_SEED);
        w2.tick(&[Command::Join { id: 7 }, Command::Join { id: 8 }]);
        let a = w2.players[0].body;
        let b = w2.players[1].body;
        assert!(a.qx != b.qx || a.qz != b.qz);
    }

    /// The slice's whole point (NOW.md): a fresh spawn is **clear of
    /// scatter**, not merely walkable. Nothing here calls the selector's
    /// own predicate — it re-derives the facts from terrain, and scans a
    /// 5×5 cell block where `scatter_clear` scans 3×3, so a clearance
    /// radius that outgrew the scanned block would fail here rather than
    /// pass silently.
    ///
    /// Also gates both fallbacks: the island-center miss is forest (biome
    /// assert), and the relaxed merely-walkable one is by definition
    /// occupied (clearance assert). Neither can fire without reddening.
    #[test]
    fn spawn_ring_lands_on_a_clear_beach() {
        // 32 islands × 64 joins. Measured on the way in: the worst spawn
        // over 400 seeds × 64 ids took 7 of the 48 candidates, so the
        // sweep is nowhere near the fallback and a regression that starts
        // exhausting candidates shows up here as a failed assert, not as
        // a quietly worse spawn.
        for i in 0..32u64 {
            let seed = if i == 0 { SMOKE_SEED } else { i * 7919 + 3 };
            let w = World::new(seed);
            let mut quadrants = [0u32; 4];
            for id in 1..=64u32 {
                let (x, z) = w.spawn_pos(id);
                let h = terrain::height(seed, x, z);
                assert_eq!(
                    terrain::biome_at(seed, h, x, z),
                    terrain::Biome::Beach,
                    "seed {seed} id {id}: spawn ({x},{z}) height {h} is not beach"
                );
                assert!(
                    h > movement::WADE_GROUND_MAX,
                    "seed {seed} id {id}: spawn ({x},{z}) height {h} is in the wade band"
                );
                let s = terrain::slope(seed, x, z);
                assert!(s < 1.0, "seed {seed} id {id}: spawn ({x},{z}) slope {s}");

                for ox in -2..=2 {
                    for oz in -2..=2 {
                        let cx = crate::fmath::floor_i32(x / terrain::CELL_SIZE) + ox;
                        let cz = crate::fmath::floor_i32(z / terrain::CELL_SIZE) + oz;
                        let slot = terrain::scatter(seed, &w.scatter, &w.haven, cx, cz);
                        if slot.occupant == terrain::Occupant::None {
                            continue;
                        }
                        let (dx, dz) = (slot.x - x, slot.z - z);
                        let d2 = dx * dx + dz * dz;
                        assert!(
                            d2 >= SPAWN_CLEAR_M * SPAWN_CLEAR_M,
                            "seed {seed} id {id}: spawn ({x},{z}) stands {} m from a {:?} \
                             at ({},{})",
                            d2.sqrt(),
                            slot.occupant,
                            slot.x,
                            slot.z
                        );
                    }
                }

                let c = terrain::ISLAND_SIZE * 0.5;
                quadrants[(usize::from(x > c)) | (usize::from(z > c) << 1)] += 1;
            }
            // A ring, not a lucky cove: 64 ids reach every quadrant of the
            // coast. (The old placeholder would pass every assert above at
            // one point on one beach.)
            assert!(
                quadrants.iter().all(|&n| n > 0),
                "seed {seed}: spawns are not distributed around the ring: {quadrants:?}"
            );
        }
    }

    #[test]
    fn smoke_spawn_point_is_walkable() {
        let (x, z) = SMOKE_SPAWN;
        let h = terrain::height(SMOKE_SEED, x, z);
        let s = terrain::slope(SMOKE_SEED, x, z);
        assert!(
            (1.5..45.0).contains(&h) && s < 1.0,
            "browser-smoke spawn ({x},{z}) unwalkable at seed {SMOKE_SEED}: height {h} slope {s}"
        );
    }
}
