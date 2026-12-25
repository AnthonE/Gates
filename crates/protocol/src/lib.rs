//! Packet schemas, bit-level codec, quantization tables, golden tests.
//! Shared native/wasm. Zero game logic (DESIGN.md §4) — the sim's types
//! (`InputFrame`, the quantized body fields) come from `sim-core`; this
//! crate only says how they cross the wire.
//!
//! Two datagram schemas. The widths below are the wire as it stands at
//! [`PROTO_VER`] — not the v0 sketch DESIGN.md §5.4/§5.5 and NETCODE.md §3
//! describe, which several bumps have since moved. The kind field is
//! [`KIND_BITS`] wide, widened 3 → 4 at v27. This block is the only
//! end-to-end statement of either layout, so it is what anyone costing a
//! worst-case packet reads; `test_module_header_states_the_real_kind_width`
//! checks it against the constant, because a byte-golden compares bytes the
//! same encoder produced and can never notice the prose drifting.
//!
//! **Input, C→S** — `kind:4 · snapshot_ack:16 · ack_bits:32 ·
//! playout_ticks:4 · frame_count:4`, then if any frames:
//! `first_seq:16` and per frame `buttons:8 · yaw:16 · pitch:8 · move_x:8 ·
//! move_z:8 · sel:3` (hotbar selector 0–5; 6–7 refuse as malformed).
//! Frames are the client's unacked tail, oldest first, seq-consecutive by
//! construction (seq rides the wire once).
//!
//! **Snapshot, S→C** — `kind:4 · tick:32 · baseline_age:8 ·
//! last_executed_seq:16 · nudge:2 · buffered_depth:4 · repeat_count:3 ·
//! removed_count:7 · entity_count:7`,
//! then removed ids (`u32` each), then entity records. `baseline_age == 0`
//! is the canonical zero-state (NETCODE.md §3, the Quake-3 move): every
//! record absolute, no baseline needed. Otherwise records may delta
//! against the client's state at `tick − baseline_age`.
//!
//! **Snapshot overflow, S→C** (v121) — `kind:4 · tick:32 · part:2 ·
//! entity_count:7`, then absolute entity records only. What one snapshot
//! datagram could not carry, sent the same tick in up to
//! `SNAPSHOT_PARTS - 1` more datagrams: no removals, no header levels, never
//! a delta and never a baseline, so acks and deltas mean exactly what they
//! did. A client applies one only on top of that tick's snapshot.
//!
//! Encode and decode both live on hot paths, so both are allocation-free
//! and total: every failure is a `WireError`, never a panic — decode eats
//! arbitrary bytes (client-driven on the server side), and the golden
//! suite flips bits to prove it.

#![forbid(unsafe_code)]
/// Admin commands, parsed out of a chat line — no wire bytes of their own
/// (`admin.rs`'s header has the transport argument).
pub mod admin;
pub mod auth;
pub mod bits;
pub mod chat;
pub mod event;
pub mod goldens;
pub mod lang;
pub mod pins;
pub mod secret;
pub mod version;
pub mod voice;

pub use auth::{
    companion_message, siwe_message, siwe_message_for, siws_message_for, Address, Auth, Challenge,
    Handoff, Pass, Signature, SolanaKey, SolanaProof, SolanaSignature, ADDRESS_BYTES, DOMAIN_MAX,
    HANDOFF_CARRY_MAX, HANDOFF_TOKEN_MAX, NONCE_BYTES, PASS_MAX, SIGNATURE_BYTES, SIGN_WAIT_SECS,
    SIWE_MESSAGE_MAX, SOLANA_ADDRESS_MAX, SOLANA_KEY_BYTES, SOLANA_SIGNATURE_BYTES,
};
pub use bits::WireError;
use bits::{BitReader, BitWriter};
pub use chat::{decode_chat, encode_chat, Channel, ChatMsg, ChatText, CHAT_MAX_BYTES};
pub use event::{
    bullet_drop, bullet_reach_mm, decode_event, encode_event_agent, encode_event_assist,
    encode_event_auth, encode_event_bag_dropped, encode_event_bag_given, encode_event_bag_removed,
    encode_event_bag_sync, encode_event_bags, encode_event_beacon, encode_event_build_refused,
    encode_event_card_doors, encode_event_catalog, encode_event_charge_placed, encode_event_chat,
    encode_event_claim, encode_event_consume_refused, encode_event_consumed,
    encode_event_cont_sync, encode_event_craft_done, encode_event_craft_q,
    encode_event_craft_refused, encode_event_crew, encode_event_dead, encode_event_death,
    encode_event_death_mark, encode_event_deploy_defs, encode_event_deploy_placed,
    encode_event_deploy_refused, encode_event_deploy_sync, encode_event_door, encode_event_drank,
    encode_event_env, encode_event_exposure, encode_event_gate_spawn, encode_event_gather,
    encode_event_gather_refused, encode_event_gitem_sync, encode_event_healed, encode_event_health,
    encode_event_heard, encode_event_hit, encode_event_hostile, encode_event_howl,
    encode_event_hurt, encode_event_impact, encode_event_inv, encode_event_knock,
    encode_event_known, encode_event_move_refused, encode_event_moved, encode_event_node_stage,
    encode_event_oven, encode_event_piece_defs, encode_event_piece_placed,
    encode_event_piece_repaired, encode_event_piece_sync, encode_event_recipes,
    encode_event_recovered, encode_event_reload, encode_event_reload_refused, encode_event_removed,
    encode_event_research, encode_event_research_refused, encode_event_research_rows,
    encode_event_respawn, encode_event_sentry_lock, encode_event_shot, encode_event_skins,
    encode_event_skins_owned, encode_event_slot_change, encode_event_slot_grow_sync,
    encode_event_slot_respawned, encode_event_slot_sync, encode_event_stock,
    encode_event_struct_hit, encode_event_stump_grubbed, encode_event_swing,
    encode_event_swipe_refused, encode_event_tag, encode_event_vend, encode_event_vend_offers,
    encode_event_vend_refused, encode_event_vessel, encode_event_vitals, encode_event_weak_mark,
    encode_event_worn, encode_event_wounded, shot_is_bullet, shot_is_gun, shot_is_instant,
    shot_is_quiet, EventMsg, GunRow, InvSlot, ItemCatalog, ItemRow, ModRow, SkinCatalog, SkinRow,
    WireBag, WireBeacon, WireGItem, WireToss, BAG_KIND_BODY, BAG_KIND_CRATE, BAG_KIND_PACK,
    BAG_SYNC_BATCH, CATALOG_BATCH, COIN_ELO, COIN_JUNK, COIN_NONE, COIN_ORBS, CONT_SYNC_BATCH,
    DEPLOY_DEFS_BATCH, DEPLOY_SYNC_BATCH, GITEM_SYNC_BATCH, GROW_SYNC_BATCH, MAX_EVENT_MSG_BYTES,
    MAX_ITEM_NAME_BYTES, NODE_STAGE_BATCH, PIECE_DEFS_BATCH, PIECE_SYNC_BATCH, RECIPE_BATCH,
    RESEARCH_BATCH, SKIN_BATCH, SLOT_SYNC_BATCH, VENDOR_NAME_BYTES, VEND_BATCH,
};
pub use event::{caption_key, encode_event_caption, Caption};
pub use event::{encode_event_achievement, Achieved};
pub use event::{
    encode_event_alphabet, encode_event_arc_dials, encode_event_arc_place,
    encode_event_arc_refused, encode_event_arc_text, encode_event_glyphs, encode_event_mech_solved,
    encode_event_work, encode_event_work_def, encode_event_work_state, TopicOffer, ARC_GIFT_GIVEN,
    ARC_GIFT_GUEST, ARC_GIFT_NONE, ARC_GIFT_OWNED, ARC_GIFT_SHORT, ARC_GIFT_WAITING,
    ARC_INSCRIPTION, ARC_MECH, ARC_NAME_BYTES, ARC_SPEAKER, ARC_TEXT_BYTES, NO_BOOST,
    UNLOCK_NAME_BYTES, WORK_NAME_BYTES,
};
pub use event::{
    encode_event_ammo, encode_event_fire, encode_event_lodged_sync, WireLodged, LODGED_SYNC_BATCH,
};
pub use event::{encode_event_bank, BankView, BANK_NO_WORK};
pub use event::{encode_event_item_desc, ItemDescs, MAX_ITEM_DESC_BYTES};
pub use event::{
    encode_event_plant, encode_event_plant_gone, encode_event_plant_sync, WirePlant,
    PLANT_REC_BITS, PLANT_SYNC_BATCH,
};
pub use event::{encode_event_report, REPORT_BLAST, REPORT_GUN, REPORT_MAX};
pub use event::{encode_event_shop, encode_event_shop_result, ShopRow, ShopView};
pub use event::{
    encode_event_slots, encode_event_wheel_bet, encode_event_wheel_paid, encode_event_wheel_spin,
};
pub use event::{
    encode_event_standing, StandingBoard, STANDING_BOARDS, STANDING_NAME_BYTES,
    STANDING_TICKER_BYTES, STANDING_TOP,
};
pub use event::{
    encode_event_team, encode_event_team_pins, TeamMember, TeamView, TEAM_ASLEEP, TEAM_AWAKE,
    TEAM_DEAD, TEAM_MAX, TEAM_POS_MAX_M,
};
pub use event::{encode_event_turret, encode_event_wire, TurretView};
pub use event::{
    DEED_DRAW, DEED_DRINK, DEED_KEYPAD, DEED_MAX, DEED_MEAL, DEED_OPEN_BAG, DEED_OPEN_BOX,
    DEED_RELOAD,
};
pub use lang::{lang_code, lang_name, lang_of, LANGS, LANG_BITS, LANG_MAX};
pub use pins::{
    pin_label_byte, PinSet, WirePin, PINS_MAX, PIN_COLOURS, PIN_ICONS, PIN_LABEL_MAX, PIN_POS_MAX_M,
};
use sim_core::input::InputFrame;
use sim_core::limits::{HOTBAR_SLOTS, MAX_INPUT_FRAMES, MAX_ITEM_DEFS, MAX_SNAPSHOT_ENTITIES};
pub use sim_core::shop::ShopAct;
pub use voice::{
    decode_voice, decode_voice_up, encode_voice, encode_voice_up, VoiceFrame, VOICE_DATAGRAM_MAX,
    VOICE_END, VOICE_MAX_BYTES,
};

/// Wire protocol version. Bumps only with a packet-layout change and
/// regenerated goldens in the same commit (CLAUDE.md wall 6). v1 added
/// the reliable event lane (`KIND_EVENT`, `event.rs`). v2 added the
/// hotbar selector to every input frame and the weak-mark event subtype.
/// v3 added the C→S action lane (`KIND_ACTION`: craft request / cancel on
/// the bidi stream) and the craft event subtypes (queue, done, refused,
/// recipe catalog). v4 added the build lane: the place action and the
/// piece event subtypes (placed, join sync, refused, piece-def catalog).
/// v5 added the deployable lane — deploy-place and feed actions (the
/// action subtype field widened 2 → 3 bits), the deploy event subtypes
/// (placed, join sync, refused, def catalog, stock ack) and the
/// piece/deploy removal broadcasts (the event subtype field widened
/// 4 → 5 bits). v6 added the door lane: the use action (address only)
/// and the door event subtype, and every placed-deployable record on the
/// wire grew its open bit — so a v5 deploy record parses off-by-one from
/// here on, the hello gate refuses the pair. v7 added the welcome's `dev`
/// bit: the shard states whether it is a dev shard, which is what gates
/// the client's dev affordances. v8 added the lock lane: the lock action
/// (address + the absolute bit), the door event grew its locked bit, and
/// every placed-deployable record on the wire grew one too — so a v7
/// deploy record parses off-by-one from here on, exactly like v6's open
/// bit, and the hello gate refuses the pair. v9 added the upgrade lane:
/// the upgrade action (address + the target material), which fills the
/// last code the 3-bit action subtype field had left. No S→C layout
/// moved — an upgrade re-rows an address, which is what the piece-placed
/// broadcast already says. v10 added the chat lane: `KIND_CHAT` C→S (the
/// last code the 3-bit kind field had left) and the chat event subtype
/// S→C — chat is player-authored text, not a sim command, so it gets a
/// kind of its own rather than an action subtype it could not have had
/// anyway. v11 added the combat lane: three event subtypes (hit, health,
/// death) for melee v0 — no datagram layout moved, because a player's hp
/// is not on the snapshot. That is deliberate and it is the cheap half of
/// the choice: hp is an own-fact for the player it belongs to and a
/// one-shot broadcast when it reaches zero, so it rides the reliable lane
/// at the moment it changes instead of costing every entity record a
/// field on every tick. When remote health bars or a downed state need it
/// continuously, that is a snapshot-widening bump of its own, not a
/// retrofit of this one. v12 added the death-backpack lane: the loot
/// action — the ninth, which widened the action subtype field 3 → 4 bits,
/// so **every C→S action message moved by one bit** — and three event
/// subtypes (bag dropped, join sync, removed). No datagram layout moved:
/// a bag is class-S furniture on the reliable lane, not a snapshot
/// entity, for the same reason a placed deployable is. v13 added the raid
/// lane: the struct-hit event subtype, the 31st — which is why the same
/// bump **widened the event subtype field 5 → 6 bits, moving every S→C
/// event message by one bit.** Taking the widening here rather than at 32
/// is deliberate: it costs one bit in a commit already regenerating every
/// golden, where taking it later costs the same bit in a commit that also
/// has to be about something else, and stopping at 31 would leave the
/// unknown-subtype probe with nothing unused to probe. No datagram layout
/// moved — a wall's hp is not on the snapshot, for melee v0's reason: it
/// changes on a swing, not on a tick. v14 added the survival clock
/// (survival.rs): the eat action — the tenth, which fits the field v12
/// widened, so **no action message moved** — and three event subtypes,
/// vitals / consumed / consume-refused, the 32nd through 34th, which fit
/// the field v13 widened, so **no event message moved either.** That is
/// the whole return on taking both widenings early. No datagram layout
/// moved: the meter pair is an own-fact on the reliable lane like hp, not
/// a snapshot field, and for the same reason — it changes on a drain
/// step, and a client that misses one hears the whole truth from the
/// next. v15 gave thirst its real answer (survival.rs `drink`): the drink
/// action — the eleventh, which fits the field v12 widened, so **no
/// action message moved** — and one event subtype, `drank`, the 35th,
/// which fits the field v13 widened, so **no event message moved
/// either.** The drink action is payload-free for `Loot`'s reason: the
/// sim reads the heightfield under the sender's own feet, so there is no
/// target here to forge and no way to drink from an ocean you are not
/// standing at. `Drank` is its own subtype rather than a `Consumed` with
/// an empty item, because the sea is salt and costs hp: `Health` is
/// absolute and states the number without the cause, so a client that
/// only heard the health drop could not tell a drink from a knife.
/// v16 gave death a screen and a choice (ALPHA.md §1's respawn flow). The
/// body no longer wakes by itself, so three things moved and all three fit
/// fields earlier versions widened: the respawn action — the **twelfth**,
/// inside v12's 4-bit field, so no action message moved — carrying one bit
/// for the choice (beach or your own bag); the `respawn` event, the
/// **36th** subtype, inside v13's 6-bit field, so no other event message
/// moved either; and `Death`, which widened from (victim, killer) to carry
/// the cause, the weapon and the range. That last one is the only layout
/// change in the version, and it is the whole point of it: ALPHA.md §1
/// specifies "who/what killed you — **range and weapon**, no map
/// position", and a kill feed that can only say *who* cannot say it. The
/// three extra fields are read off the victim's own record at encode, the
/// way a bag's position is — the corpse is still in its slot until the
/// player answers, which is what makes that safe. Fixtures are keyed
/// `v16_*`.
/// v17 added the move verb — the first way a player can say *which* item
/// (`inventory.rs`). Three messages, all inside fields earlier versions
/// widened, so nothing existing moved a bit: the move action, the
/// **thirteenth**, inside v12's 4-bit subtype; and the `moved` and
/// `move_refused` events, the **37th** and **38th** subtypes, inside v13's
/// 6-bit field. The action is the widest on its lane at nine bytes,
/// because it carries a 32-bit container id unconditionally rather than
/// conditionally on the kinds — a total decoder is worth five bytes on a
/// reliable stream that sends one of these per drag. Fixtures are keyed
/// `v17_*`.
/// v18 made the deployed box a container (`CONT_BOX`, `inventory.rs`).
/// **Not one bit moved and not one fixture's bytes changed but the
/// hello's** — the kind field has been two bits since v17 and its third
/// value was reserved for exactly this. The version moves anyway, and
/// that is the point of wall 6 rather than an exception to it: the same
/// nine bytes that meant `Malformed` on a v17 server now mean "move it
/// into the box at this address", so a v18 client against a v17 server
/// would have its drags declined by the frame reader — the disconnect the
/// move verb exists to never cause. A widened *meaning* is a wire change
/// even when the layout is byte-identical, and `PROTO_VER` is the only
/// thing that catches a mismatched build. Fixtures are keyed `v18_*`.
/// v19 opened a container to the client that opened it (`event.rs`
/// `SUB_CONT_SYNC`, `server/core.rs`'s container view). Two messages, both
/// inside fields earlier versions widened: the container action, the
/// **fourteenth** of v12's sixteen, and the contents sync, the **39th** of
/// v13's sixty-four. Nothing existing moved a bit.
///
/// It is the first S→C message whose *audience* is one client rather than
/// everyone in AOI, and that is the design, not an optimization: a
/// container's contents fanned out to the neighbourhood is an ESP feed —
/// a raider reading a base's boxes from outside its walls — so the sync
/// goes only to the client holding the container open, and only while the
/// server can still prove that client is in reach of it. Fixtures are
/// keyed `v19_*`.
///
/// v20 gave a base a second direction to move in: the repair verb
/// (`build.rs`). Two messages, both inside fields earlier versions
/// widened — the repair action, the **fifteenth** of v12's sixteen and the
/// last free one, and `SUB_PIECE_REPAIRED`, the **40th** of v13's
/// sixty-four. Nothing existing moved a bit; the version turns because a
/// subtype that used to be `Malformed` now decodes, and both ends must
/// agree on which.
///
/// The event is deliberately `EV_STRUCT_HIT`'s mirror image and packs its
/// numbers the same way, so a client's hp mirror gains a second writer
/// rather than a second rule. Fixtures are keyed `v20_*`.
///
/// v21 let the repair verb reach a deployable — the door, which is what a
/// raid actually comes through. Both of v20's repair messages grew the one
/// bit that says which store the address names, because a door stands *in*
/// its doorway and the two share an address exactly. This is not a new
/// idea on this wire: `SUB_STRUCT_HIT` has carried the same leading bit,
/// for the same reason, since damage first had to say what it hit — repair
/// now reaches precisely what damage reaches and says so identically.
///
/// No field moved and no subtype was added. The version turns because two
/// payloads grew a bit, which is the case wall 6 exists for: a v20 client
/// reading a v21 repair would take the bit as the top of `cx` and mend an
/// address a kilometre away. Fixtures are keyed `v21_*`.
///
/// v22 gave the player the vertical: jump (`sim-core/input.rs` `BTN_JUMP`,
/// `movement.rs`). **This is v18's case in its purest form yet — not one bit
/// of any payload moved, and of the seventy fixtures exactly one changed a
/// byte: the hello, which carries the version itself.** `buttons` has been a
/// full unmasked octet since v0 (`encode_input` writes 8, `decode_input`
/// reads 8), so bit 3 was already crossing the wire intact and was simply
/// ignored on arrival; nothing about the layout is different.
///
/// The version turns because the *meaning* did, and here the mismatch is
/// worse than v18's declined drag. `movement::step` is shared verbatim by the
/// server and `client-core`'s predictor — that sharing IS the
/// quantize-both-sides law (`NETCODE.md` §3) — so a v22 client against a v21
/// server would predict an arc the server never simulates and be hard-snapped
/// back to the ground on every press. Not a refused action but a permanent,
/// silent, per-press misprediction, which is the exact failure `PROTO_VER`
/// exists to convert into a handshake refusal.
///
/// v23 — **the raid verb** (`charge.rs`). Two additions, in the two
/// directions: `ACT_THROW` on the action lane (plant the held throwable at
/// an address, `encode_action_repair`'s layout to the bit) and
/// `SUB_CHARGE_PLACED` on the event lane (a fuse is burning at an
/// address). No existing message moved a bit — this is the v14/v15/v19
/// shape of turn, a new subtype in each direction rather than a widened
/// field.
///
/// It still turns the version, and not as a formality. A v22 client
/// against a v23 server would receive `SUB_CHARGE_PLACED` and decode it as
/// an unknown subtype — malformed, so the whole batch is dropped, taking
/// every event that shared the datagram with it. The failure would present
/// as walls losing hp with no cause drawn and bags vanishing unannounced,
/// which is exactly the class of silent divergence the handshake refusal
/// exists to convert into a clean "wrong version".
///
/// It also spends the last action code: `ACT_MAX` is now full at 15, so
/// v24's action, if it has one, is the width bump.
///
/// v26 — **sleepers.** One bit on `EntityState`, written unconditionally in
/// both the absolute and the delta encoder beside `grounded`: this body is
/// in the world and nobody is driving it (`sim-core/world.rs`
/// `Player::sleeping`, `reference/SAVES.md` §9.1).
///
/// The cheapest turn in this list by bits and one of the least optional by
/// consequence. A v25 client against a v26 server reads every entity record
/// one bit short from `grounded` onward — the velocity flag lands on the
/// sleeping bit, the look angle on the velocity, and a body's *position*
/// survives while its motion and facing become garbage. That is worse than
/// a refused message: it decodes, so nothing reports an error, and the
/// symptom is bodies twitching at wrong angles rather than a version
/// mismatch anyone can read. Exactly the drift wall 6 exists to convert
/// into a handshake refusal.
///
/// Fixtures are keyed `v26_*` — all 74 renamed, four regenerated: the three
/// snapshot cases, which are the only fixtures whose bytes carry an entity
/// record, and the hello, which is the one message that puts the version
/// number itself on the wire.
///
/// v27 — **identity, proved.** The session token is gone from `Hello` and
/// two stream messages replace it: `Challenge` (a 32-byte server nonce and a
/// timestamp) and `Auth` (a 20-byte address and a 65-byte signature). The
/// shard recovers the signer of a SIWE message it rebuilt itself, so the
/// player key is now an Ethereum address — stable across sessions, which the
/// token never was, and verified rather than asserted, which the token never
/// was either. `crates/server/src/auth.rs` has the argument.
///
/// It cost the two structural changes this list has been avoiding.
/// [`KIND_BITS`] widened 3 → 4, moving **every** message by one bit, because
/// all eight codes were spent and a handshake step cannot subtype a message
/// the peer does not yet trust. And [`MAX_STREAM_MSG_BYTES`] went 64 → 128,
/// because an address plus a signature is 85 bytes.
///
/// A v26 client against a v27 server is refused at the version gate, which
/// is the good case and the whole reason that gate reads the version before
/// anything else: every byte after the kind field moved, so there is no
/// interpretation of a v26 frame that a v27 server could take.
///
/// Fixtures are keyed `v27_*` — all 74 renamed and regenerated (the kind
/// width touches every one), plus two new: `v27_challenge` and `v27_auth`.
///
/// v28 — **the oven** (`sim-core/src/oven.rs`): the `SUB_OVEN` event
/// subtype, the 42nd of v13's 64, and `REFUSE_M_BITS` 3 → 4 for the eighth
/// move refusal, `REFUSE_M_OVEN`. Fixtures keyed `v28_*`.
///
/// v29 put animals on the snapshot lane (`sim-core/src/mob.rs`), and it is
/// the cheapest kind of version turn and the most easily got wrong. **Not
/// one bit of layout moved**: an animal is a class-D body exactly as a
/// player is, so it rides the record that already exists, and what says
/// which is which is the high bit of the id (`limits::MOB_ID_TAG`) — a bit
/// the player-id allocator was quietly capable of setting and is now
/// masked out of (`server/net.rs`).
///
/// The version turns anyway, on **v18's precedent stated one screen up**:
/// *a widened meaning is a wire change even when the layout is
/// byte-identical.* The consequence here is worse than v18's declined drag
/// and about as bad as v22's mispredicted jump — a v28 client against a v29
/// server parses every animal as a player and draws a human being standing
/// in a field, walking at half speed and facing wherever the pig is going.
/// It would look like a bug in the renderer forever. The handshake refusing
/// the pairing is the correct outcome, and it is the only mechanism that
/// can produce it.
///
/// The alternative — a `kind` field on `EntityState` — was rejected on
/// cost: it spends bits on every record of every snapshot, including the
/// overwhelming majority that are players, to carry a value that never
/// changes for the life of an entity and that the id already distinguishes.
/// Fixtures are keyed `v29_*`: all renamed, and exactly **one** differs in
/// bytes from its v28 self — `v29_hello`, which carries the version number.
/// That single changed file is what a bump with no layout change looks
/// like, and it is worth looking at: a diff here with more than one file in
/// it would mean the layout moved after all.
///
/// v31 — **the recycler** (recycler v0). One layout change and it is the
/// expensive kind: `ARCH_BITS` widened 3 → 4, because `ARCH_RECYCLER` = 8
/// is the ninth archetype and three bits held exactly eight. Every
/// `SUB_DEPLOY_DEFS` row moved by a bit, both range checks moved to the new
/// ceiling, and all 82 goldens regenerated. A v30 client against a v31
/// server would read every deployable definition one bit short from the
/// archetype onward — placement landing on hp, hp on the item id — so the
/// handshake refusal is doing real work here rather than being a
/// formality.
///
/// v32 — **research** (research v0). Three changes, none of them a width:
/// `ACT_RESEARCH` = 17 is the eighteenth action and the first to spend one
/// of the fifteen codes `ACT_DEMOLISH`'s bump bought; `SUB_RESEARCH`,
/// `SUB_RESEARCH_REFUSED` and `SUB_KNOWN` are three new event subtypes
/// (44–46 of sixty-four); and `SUB_RECIPES` grew **one bit** per row for
/// `RecipeDef::blueprint`, which is the layout move that makes this a
/// turn rather than an additive version. A v31 client would read a recipe
/// row a bit short from `n_inputs` onward and offer a craft ladder whose
/// ingredient lists are garbage.
///
/// v30 — **the code lock, the crew, and demolish**, landed in one turn
/// because they merged from one branch (lock v1 + hearth crew v1 +
/// demolish v1; `reference/DOORS.md` and `reference/BUILDING.md`). Five
/// layout changes:
///
/// - **`ACTION_SUB_BITS` widened 4 → 5**, so every C→S action message
///   moved by one bit and every C→S golden regenerated. This is the price
///   `ACT_THROW`'s comment quoted at v23 and it finally came due:
///   `ACT_MAX` was full at 15, and `ACT_DEMOLISH` addresses two stores
///   with a leading bit rather than asking an access question, so unlike
///   the two verbs before it it could not fold into an op field.
/// - `ACT_LOCK` is now **`ACT_ACCESS`** and carries a 4-bit op plus a
///   14-bit code where its one `locked` bit was. Nine verbs on one action
///   code — the lock's six and the hearth's three crew ops — because they
///   are one question, *who may do this here*, and which store an op
///   addresses is the sim's branch and not the wire's.
/// - `SUB_DOOR` and the placed-deployable record each grew a `has_lock`
///   bit (the record is 32 bits now). "Bare", "bolted" and "shut" are
///   three prompts, and two bits could only say two of them.
/// - Two new S→C subtypes: `SUB_KNOCK` (42, broadcast) and `SUB_AUTH`
///   (43, own-fact). Both inside what v13's widening to `SUB_BITS` = 6
///   already bought, so no field moved for them.
/// - `PLACEMENT_BITS` widened 2 → 3 for `PLACE_DOOR`, the fifth placement
///   class. It rides only the deploy-defs batch.
///
/// Also, and it is a wire change for v18's stated precedent even though
/// no field moved for it: `REFUSE_B_*` grew two reasons (window spent,
/// nothing there) and `REFUSE_D_*` grew six (no lock, has lock, wrong
/// code, locked out, list full, not empty).
///
/// Fixtures are keyed `v30_*` — all renamed and every C→S action
/// regenerated, plus the hello and the three door/deploy-carrying cases,
/// plus three new: `v30_action_demolish`, `v30_knock` and `v30_auth`.
///
/// **v33 — the arrow becomes visible.** One new event subtype,
/// `SUB_SHOT = 47`, carrying the shooter, the two aim angles and the
/// round's speed and drop (`sim-core`'s `EV_SHOT`). Nothing widened and
/// nothing moved: it is a subtype added at the top of a 6-bit field with
/// sixteen values still free, so every other fixture's bytes are
/// unchanged and only the version they are keyed under moves.
///
/// It is a version bump anyway, and that is the rule working rather than
/// an inconvenience. A v32 client handed a `SUB_SHOT` datagram reads an
/// unknown subtype and treats the whole message as malformed; the bump is
/// what makes that a refused handshake instead of a client that silently
/// drops every shot on the shard.
///
/// **It was authored as v31 and landed as v33**, because research v0 took
/// 32 and `SUB_RESEARCH`/`_REFUSED`/`SUB_KNOWN` took 44–46 while this
/// branch was open — a head-on collision on both numbering axes, and the
/// exact case `CLAUDE.md`'s "protocol and limits.rs never land from two
/// branches in one merge window" names. Renumbering above them at the
/// merge is the resolution; nothing about either feature moved.
///
/// Fixtures are keyed `v33_*`, plus one new: `v33_event_shot`.
///
/// v34 put **twig** under wood on the material ladder (`build.rs`
/// `MAT_TWIG = 0`), which renumbered wood, stone and metal to 1, 2 and 3.
/// **`MATERIAL_BITS` did not move** — it has been 2 since v4 and 2 bits
/// hold four rungs exactly, so not one field widened and not one message
/// changed shape. What changed is what the *values* mean: a `1` in that
/// field was wood on a v33 shard and is twig-plus-one on a v34 one, so a
/// v33 client would read every piece in the world one rung stronger than
/// it is and price its own upgrades against the wrong row. That is v18's
/// case exactly — a widened meaning inside an unchanged layout — and it
/// is the case `PROTO_VER` exists for, because no byte-golden can see it.
///
/// **Three** fixtures move their bytes, and the third is the one that
/// proves the rest: `action_upgrade` climbs to metal, which is now 3;
/// `event_piece_defs`'s max-everything row was re-pointed at 3 so the
/// **top** of the field is pinned by a fixture that actually writes it;
/// and `hello`, which carries `PROTO_VER` itself and would move on any
/// bump. The other 80 are byte-identical under a new name — which is the
/// point, because a renumber that left them alone is exactly the shape of
/// wire change a byte-golden cannot see.
///
/// It is also the first bump whose *cause* was caught by a test rather
/// than by a reviewer: `wire_domains::every_domain_fits_its_wire_field`
/// pins each domain's live maximum and failed on `MAT_*` topping out at 3
/// where it was pinned at 2, with the bump, the regeneration and the pin
/// move all named in its message. The pin is now 3.
///
/// Fixtures are keyed `v34_*`. None added, none removed — 83, as v33.
///
/// v35 puts the **release** on the wire beside the protocol: `Hello` grows
/// `ver` (the packed semver, [`version::VER`]) and `build` (a 64-bit digest
/// of the build id), so a shard can refuse a client that is too old to be
/// right about something that is not a byte, and can name the exact build
/// in its log when it does not. `REFUSE_BUILD` is the new no.
///
/// **This is the bump that admits `PROTO_VER` was answering two questions.**
/// It is the exact wire gate and it is deliberately stingy — it moves only
/// on a layout change, so two releases a month apart can share it. That is
/// right for "can these parse each other's bytes" and useless for "is this
/// client old enough to mispredict", which is a question about the *release*
/// and had no field to ask it in. `version.rs`'s header carries the three
/// numbers and which one gates what.
///
/// One fixture moves and it is the only one that could: `hello`, which is
/// the one message that carries the version — 16 bits of `proto_ver`, now
/// followed by 32 of `ver` and 64 of `build`. Every other fixture is
/// byte-identical under a new name. A v34 client is refused at the gate that
/// reads the first 16 bits, which is unmoved and still the first thing
/// parsed, so the older build meets a posted reason rather than a
/// mis-parse — the property `REFUSE_VERSION`'s own doc claims and the reason
/// the version is the first field in the first message.
///
/// Fixtures are keyed `v35_*`. None added, none removed — 83, as v34.
///
/// **v36 — the death-cause field widened 2 → 3 bits** (`event.rs`
/// `DEATH_CAUSE_BITS`). The two-bit field had been saturated since v24;
/// the mob's bite is the fifth cause and needed the third bit, and wall 6
/// prices that as a bump with regenerated goldens rather than a silent
/// re-read of the same bytes. Only `event_death` changes shape; every
/// other fixture is byte-identical under a new name. Fixtures are keyed
/// `v36_*` — 83 still.
///
/// **v37 — the container-kind field spends its last value** (world
/// containers v0, `sim_core::inventory::CONT_WORLD`). `CONT_KIND_BITS` has
/// been 2 since v18 and only three of its four values were containers;
/// value 3 decoded as `Malformed` at both ends. It is now the authored
/// world container — the haven pad's crate, a waystation's cache — named
/// by `gather::cell_key(cx, cz)`.
///
/// **Not one field moved.** No width changed, no message grew, and every
/// pre-existing fixture is byte-identical under a new name. What changed
/// is the *accepted value set* on three messages (`ACT_CONTAINER`,
/// `ACT_MOVE`, `SUB_CONT_SYNC`), and that is a compatibility break in one
/// direction — a v37 client's crate open is `Malformed` to a v36 server —
/// which is exactly what the version number is for. Bumping on a value
/// set rather than a layout is the conservative reading of wall 6, and
/// the right one: "the wire never drifts by accident" is about what the
/// two ends agree a byte *means*, not only about where it sits.
///
/// Fixtures are keyed `v37_*` — **86**, three added: the open, the
/// withdrawal and the opening sync, all on kind 3. Three and not one for
/// the reason `goldens::action_move_box` records in its own doc: when the
/// third kind landed, only its open was pinned, and the bytes meaning
/// "take it out" went a whole version unchecked.
///
/// **⚠ 38, 39 and 40 were claimed by two branches at once, and none of
/// the three means one thing.** Two lanes bumped in parallel on
/// 2026-08-15: the trunk spent **38** on the bench ladder + tech tree
/// (`STATION_BITS` 2 → 3 — every recipe row in `SUB_RECIPES` moved — the
/// furnace re-coded 2 → 4, deploy archetypes 10/11 went live,
/// `ACT_UNLOCK` and `SUB_RESEARCH_ROWS` landed, and five fixtures joined:
/// the unlock, the research-rows drip, and the three research-lane events
/// unpinned since v32). The building branch spent **38, 39 and 40** on
/// catalogue v1 (shape codes 6/7 legalised), hard/soft v0 (the facing
/// bit on both piece records — a layout change), and triangles v0
/// (`SHAPE_BITS` 3 → 4, `BUILD_LOC_BITS` 2 → 4, every loc read
/// range-checked by the store it addresses via `loc_max`). Two different
/// layouts both called 38 is `worldsave.rs`'s format-3 collision exactly,
/// and it takes the same cure:
///
/// **v41 is the merge** — both branches' layouts in one wire, under the
/// next number neither claimed. No fixture keyed v38–v40 was ever
/// authoritative on this trunk.
///
/// Fixtures are keyed `v41_*` — **91**.
///
/// **v42 — every inventory slot carries its condition** (item durability
/// v0, DECISIONS.md 2026-08-15). `InvSlot` grows `cond`, 16 bits after
/// `count`, on both messages that carry slots — `SUB_INV` and
/// `SUB_CONT_SYNC` — so a worn tool draws worn in the hand and in every
/// container without a byte of new message: condition rides the existing
/// diff, +2 B per slot, worst case 206 B against `MAX_EVENT_MSG_BYTES` on
/// the reliable stream where no datagram clamp applies. And the gather
/// refusal stops being silent: `SUB_GATHER_REFUSED` is the 50th subtype,
/// carrying the held item and a `gather::REFUSE_G_*` reason, so a torch
/// swung at a tree finally says *a torch cannot fell a tree* (`NOW.md`
/// §0kit item 2 — the same wire window, taken together on purpose).
///
/// Fixtures are keyed `v42_*` — **93**, one added: the gather refusal.
/// (The v41 note above says 91 and the tree said 92 — the count drifted
/// the way counts in prose do; the number the gate pins is
/// `protocol_golden.rs`'s.) The four `v37_*.bin` orphans (superseded by
/// the v41 rename and never deleted) go with this bump, unreachable match
/// arms and all.
///
/// **v43 adds `SUB_BAGS`** (bag choice v0): the own-fact list of the bags
/// *you* placed, with each one's cooldown state, so the death screen can
/// offer the anchor a player actually has instead of a button that always
/// resolves to a beach. A pure addition — no existing layout moved — but a
/// subtype the old decoder answers `Malformed` to, which is a wire change
/// and takes a number.
///
/// **43 and not 42, and the reason is this file's own recurring one.** It
/// was written as 42 with `SUB_BAGS = 49` on a branch, while the durability
/// slice above took exactly those two numbers on the trunk. Two different
/// layouts both called 42 is the v38–v40 collision six paragraphs up and
/// `worldsave.rs`'s format-3 collision one crate over; the cure is the same
/// each time — **the trunk's number stands, and the branch takes the next
/// one neither claimed.** So `SUB_BAGS` is 50 and no fixture keyed `v42_*`
/// carrying a bag list was ever authoritative.
///
/// v44 widened two records rather than adding a message: both
/// `write_piece_rec` and `write_deploy_rec` gained a 3-bit damage band
/// (`DMG_BAND_BITS`), so every fixture carrying a piece or deploy record
/// moved by bits without changing shape. That is the cheapest kind of bump
/// and also the easiest to land by accident, which is exactly what
/// `test_protocol_golden` is for.
///
/// **v45 adds `SUB_IMPACT`** (surface marks v0): where an arrow stopped
/// and what kind of surface it met. It is the first message on this lane
/// carrying a **signed** coordinate — `qy` rides `POS_Y_BIAS` exactly as a
/// body's does, because an arrow can stop below datum and a mark in a
/// riverbed is a mark.
///
/// **45 and not 44, and this file's recurring paragraph gets another
/// entry.** Surface marks were written as 44 with `SUB_IMPACT = 51` on a
/// branch, while the damage band above took 44 on the trunk — the third
/// time a branch and the trunk have claimed one number (v38–v40, then v43,
/// now this), and the cure has not changed: **the trunk's number stands,
/// and the branch takes the next one neither claimed.** The two changes are
/// otherwise independent — a widened record and a new subtype touch nothing
/// in common, which is precisely why both sides stayed green in isolation
/// and why the collision is about the *number* rather than the bytes. No
/// fixture keyed `v44_*` carrying an impact was ever authoritative.
///
/// **v46 widens the catalog row** (durability pip, NOW.md §0dur.1): each
/// dripped item row carries its condition ceiling as a u16 after the name,
/// in the same hundredths `ItemStack::cond` rides the container lanes in.
/// The client has held per-slot condition since v42 with nothing to divide
/// it by — the catalog dripped names only, no def table carried a ceiling,
/// and the client links no content crate — so `ui::slots::pip_fraction`'s
/// landed contract had no caller. Every row moves by 16 bits, so the old
/// decoder misreads rather than refuses: exactly the silent drift this
/// number exists to make loud.
///
/// Fixtures are keyed `v46_*` — **95**, none added: one (the catalog)
/// moved bytes, the rest were renamed with the bump.
///
/// ---
///
/// **The narrowing rule — what does NOT turn this number** (decided
/// 2026-08-17, NOW.md §5b). A *widened meaning* turns the version even
/// when no byte moves: v22 made a button bit meant, v34 renumbered what a
/// material value names, v37 made a container kind live — in each, bytes
/// both ends previously refused (or ignored) became facts, so two builds
/// sharing a number would disagree about a packet. A **narrowed
/// acceptance** is the reverse and does not turn it: refusing at decode a
/// value the sim's ledger has no name for — `SUB_BAG_REMOVED`'s
/// `why == 3`, `SUB_CONSUME_REFUSED`'s 4..=15 — changes the handling of
/// bytes **no compliant peer can produce** (the encoder refuses them, and
/// the sim cannot emit them), so the set of frames two v45 builds
/// exchange is byte-for-byte identical before and after, and every golden
/// stays untouched. The narrowing is enforcement of the version's
/// existing meaning, not a change to it. Two corollaries hold the rule
/// honest: the bound must be the *domain*, derived from the sim's ledger
/// (`event.rs` `BAG_GONE_MAX` / `REFUSE_C_MAX`), never the width — a
/// width check narrows nothing; and the moment a narrowed value is
/// minted as meaningful, that is the widening above and takes the bump
/// (`every_domain_fits_its_wire_field`'s `live_max` pin is what demands
/// the sentence).
///
/// **A fixture's INPUT is not the wire either** (decided 2026-08-18,
/// NOW.md §5c). Widening a golden's fuzz draw — `input_full`'s `buttons`
/// from `next_bounded(4)` to the whole octet — moves fixture bytes and
/// turns nothing here: no encoder, no decoder, no field width and no
/// subtype number changed, and a `goldens.rs` constructor is linked by
/// exactly two callers, `gen_goldens` and `test_protocol_golden`, so the
/// frames two v46 builds exchange are identical before and after. What
/// moved is which values the test feeds an encoder, which is the test's
/// coverage. Bumping for it would refuse every installed client over a
/// difference no packet can express, and spend this number's one signal
/// on a test edit. v37's four *added* fixtures set the precedent with no
/// bump; the difference here is that existing bytes MOVED, which is why
/// `goldens.rs`'s header requires such a regenerate to be its own commit
/// and never to share a diff with an encoder change.
/// **v47 (2026-08-18): one new event subtype, `SUB_SWING` = 52.** A remote
/// body had no wire fact to animate from: `EV_HIT` is unicast to the
/// attacker and drops field `a` at encode, and a *miss* — the commonest
/// swing in the game — crossed nothing at all, so another player swinging
/// at you was a body standing perfectly still (`NOW.md` §0sw). A new
/// subtype is a layout change and takes the bump; the 95 existing fixtures
/// re-key and one is appended.
///
/// **v48 (2026-08-18): one more bit on `EntityState`, `dead`.** v26's
/// change exactly, one state over, and it is here for the same kind of
/// reason. A killed player keeps their slot, their position and their
/// facing until they leave the death screen (`sim-core/world.rs` `die`
/// says why: the screen is waiting on the body), and not one bit of that
/// record said so — so the client drew a corpse standing at idle, and the
/// single most important thing to be able to read in a fight, *is that
/// person still in it*, was answerable only from the kill feed. Written
/// unconditionally in both encoders beside `sleeping`.
///
/// The failure a stale client suffers is v26's, one bit further along:
/// everything from `dead` onward reads short, so velocity and facing
/// become garbage while position survives — it decodes, so nothing
/// reports an error. That is the drift wall 6 converts into a handshake
/// refusal. All 96 fixtures re-key; the three snapshot cases are the only
/// ones whose bytes carry an entity record, and the hello carries the
/// version itself.
///
/// **v49 (2026-08-21): four more bits on the piece record, `plate`** (build
/// plate v1). A column's level-0 floor stopped being a pure function of
/// (seed, cell): the first foundation of a base pins a height and its
/// neighbours latch to it, so the offset from the column's own terrain band
/// is a CHOICE and has to cross. It rides `write_piece_rec` rather than a
/// per-column lane, because a column's plate arrives with its pieces and
/// leaves with its last one — there is no third message to forget, and no
/// removal broadcast to write. The deploy record deliberately does NOT carry
/// it (`write_deploy_rec` says why): the piece record for the same column
/// already does.
///
/// The failure a stale client suffers is the family's usual one, and it is
/// the loud kind rather than the quiet kind: everything after `dmg` reads
/// short, so the record's tail is garbage, and — worse than garbage — a
/// client that decoded a v49 stream as v48 would put every base back on the
/// terrain it was stilted over, dropping half of them into hillsides. All 96
/// fixtures re-key; every one carrying a piece record moves bytes.
///
/// **v50 (freehand placement v0, `d57dbe0`) left no paragraph here.** Said
/// rather than quietly fixed, because the gap is the evidence: this list is
/// maintained by hand and nothing gates it, so it is a history that can skip
/// a row without any test noticing. Read `git log -S` for the authority.
///
/// **v51 (2026-08-28): `CONT_KIND_BITS` 2 → 3, one wider field on both
/// lanes** (armor v1). Not a new message and not a new column — the
/// *container-kind field itself* grew a bit, because `CONT_WEAR` is the
/// fifth kind and v37 spent the last of four. Wearing is a move into it
/// (`reference/ARMOR.md` §9.2), so this one bit is the entire wire cost of
/// equipment: no `ACT_EQUIP`, no wear-sync message, no second mutation path
/// into container state.
///
/// The failure a stale client suffers is the **quiet** kind, and it is worth
/// naming as the exception to the run of loud ones above. The field sits
/// mid-message on `ACT_MOVE`, `ACT_CONTAINER`, `EV_MOVED`, `EV_MOVE_REFUSED`
/// and `EV_CONT_SYNC`, so a v50 client reading a v51 stream does not read
/// short — it reads *shifted*: every slot index, count and item id after the
/// kind is off by one bit, which decodes cleanly into wrong numbers. A move
/// acknowledgement would land on the wrong slot and a container sync would
/// fill a panel with plausible garbage. Nothing errors; the two ends simply
/// disagree about a container, which is the trap-list disconnect arriving by
/// the other road. That is exactly what the handshake refusal is for. All 96
/// fixtures re-key and every one carrying a **non-zero** container address
/// moves bytes — `action_container_close` is the exception and it is the
/// instructive one: a close encodes `kind = CONT_SELF` with an all-zero
/// handle, so widening the field shifted zeros into zeros and 41 bits and
/// 42 bits both round to the same six. Four are appended for the new kind,
/// taking the set to 100.
///
/// **v52 (2026-08-28): two columns on the catalog row** (equipment
/// readout). `ItemCatalog` and `EV_CATALOG` carry `armor_pct` and
/// `wear_slot` beside `cond_max`, nine bits per row, and `set` takes an
/// `ItemRow` rather than a fourth and fifth positional argument.
///
/// The reason is v46's, one version later and worth stating as a pattern
/// rather than an incident: **the client links no content crate**, so any
/// fact a panel must draw either rides the catalog drip or does not exist
/// on that side of the wire at all. `combat::worn_pct` was read on every
/// hit and carried by nothing, so armor v1 shipped a wear container the
/// player could fill and a screen that could not say what filling it was
/// worth. This is also what lets the client refuse a wrong-slot drag
/// before the round trip, on the sim's own predicate rather than a second
/// list of what is armor.
///
/// A stale client's failure here is **loud**, unlike v51's: the row grew
/// nine bits mid-message, so a v51 reader takes the next row's name length
/// out of this row's armor bits and reads a length of 0 or one over the
/// cap within a batch or two — `WireError::Malformed`, not plausible
/// garbage. All 100 fixtures re-key; `event_catalog` is the only one whose
/// bytes move for a reason other than the version prefix, and none are
/// added or removed.
///
/// **v54 — a firearm announces itself, and not one bit was added to say
/// so.** `EventMsg::Shot`'s layout is byte-identical; what changed is that
/// `speed_mmpt == 0` acquired a meaning (*instantaneous*, low field = reach
/// in decimetres) where it had been refused as malformed on both sides.
/// That refusal is why this is a version turn and not a free change: a v53
/// reader does not ignore the new pattern, it rejects the whole event as
/// `Malformed`, so a v53 client against a v54 shard would drop every rifle
/// report and keep every arrow. `input.rs`'s v22 note is the precedent for
/// a bump with no layout change — the golden that moves is `hello`, which
/// carries this number, and nothing else in the 100 shifts a byte.
///
/// **v55 — a torch can be put out, and it burns while it is not** (torch
/// fuel v0, `sim-core/light.rs`). `BTN_LIGHT` takes bit 4 of the input
/// frame's `buttons` octet, which is `input.rs`'s v22 case exactly: the
/// field was already eight bits wide and unmasked, so **no byte moves** —
/// what changed is that a bit crossed as garbage before and is a verb now.
///
/// It is a version turn for v22's reason turned around. `server/net.rs`'s
/// `accept_input` drops any datagram carrying a bit outside `BTN_MASK` and
/// counts it as forgery, so a **v55 client against a v54 shard has every
/// frame it lights a torch in thrown away** — not a missing feature, a
/// movement stall for as long as the key is held. The handshake refusing
/// the pairing is the only correct outcome, and it is why joining
/// `BTN_MASK` and turning this number are one commit.
///
/// Nothing else on the wire learns about a flame: it is derived from the
/// latch, the item's content row and its `cond`, all three of which both
/// ends already hold, so there is no `lit` field anywhere and the golden
/// that moves is `hello`.
///
/// v56 put the **hand on the entity record**: `EntityState` gains `held`
/// (the content item id in the body's selected hotbar slot, or nothing —
/// `HELD_BITS` seven, `HELD_NONE` the sentinel) and `lit` (`sim-core`'s
/// `light::is_lit`, resolved server-side). Both were derivable for your
/// own body and unknowable for anyone else's: `SUB_INV` is your bag, the
/// `BTN_LIGHT` latch is your input, and nothing about another player's
/// hand had ever crossed. The absolute record grows eight bits; the delta
/// grows one, behind a `hand_changed` flag beside `look_changed`, because
/// eight is worth gating and one is not (`EntityState::held`'s doc has the
/// arithmetic, and `sleeping`'s has the other side of it). Worst case is
/// `snapshot_cap`, 64 absolute records — still inside
/// `DATAGRAM_BUDGET_BYTES`, and `test_snapshot_cap_within_budget` is the
/// gate that says so rather than this sentence.
/// v57 gave the **victim** a fact. A landed blow raised `EV_HIT` to the
/// attacker and `EV_HEALTH` to the body, and `EV_HEALTH` is an absolute
/// number with no author and no direction — so being shot, bitten, and
/// starving all read the same on the receiving screen, and the one thing a
/// player needs in that second (*which way do I turn*) was the one thing the
/// wire never carried. `EV_HURT` is the mirror of `EV_HIT`: a `SUB_HURT` of
/// twenty bits — a four-bit bearing sector and the damage — unicast to the
/// victim, one packet per landed blow to exactly one recipient. It is
/// deliberately not the bystander broadcast `DECISIONS.md` §open
/// ("attacker-side flinch v0") refuses; that refusal is about fan-out and
/// this has none.
/// v58 told the attacker **where** it landed. The ladder has paid x2 /
/// x1 / x0.5 off the body part a shot crossed since limb band v0, and the
/// wire carried only the product — so a leg hit and a graze were the same
/// number, a headshot read as luck, and aim was the one thing in this
/// game a player could not learn by playing it. `SUB_HIT` grows by two
/// bits: `sim_core::collide::Part`, spent as the width that lives beside
/// the enum rather than a wire-side copy of it. The bits were already
/// there — `EV_HIT`'s `c` is a `u16` damage in a `u32` field — so this
/// costs the packet two bits and the payload nothing.
///
/// The fourth value those two bits can hold is **refused** by the decoder
/// rather than folded onto `Chest`. That is what makes a fourth rung (an
/// arm, `NOW.md` §0hs item 2) a wire decision: it reddens
/// `a_part_the_ladder_does_not_price_is_refused` instead of quietly
/// drawing an arm hit as a chest hit.
///
/// **v59 — the magazine (reload v1).** Three additions and no field moved:
/// `ACT_RELOAD` on the action lane, `SUB_RELOAD` and `SUB_RELOAD_REFUSED`
/// on the event lane. A bump for an *addition* rather than a layout move,
/// and `goldens.rs`'s rule is why — the subtype space's meaning changed,
/// so a v58 client reaching a v59 shard would decode a reload refusal as
/// `Malformed` and a v58 shard would answer `ACT_RELOAD` the same way,
/// which is a firearm that silently never reloads rather than a mismatch
/// anyone sees. `PROTO_VER` is exact-match gated precisely so neither side
/// has to guess.
///
/// **v60 — netcode v2, slice 1 (the stop-snap kill; DECISIONS.md
/// 2026-08-31).** One layout move: the snapshot header gains
/// `buffered_depth:4` and `repeat_count:3` between `nudge` and the counts
/// — the server's input-buffer gauge and its starved-reuse counter, the
/// two numbers the client's clock controller steers on where it used to
/// follow `nudge`'s 2-bit quantization. Behind the same bump (no wire
/// shape of their own): a starved tick now feeds the sim the last real
/// frame *decayed* rather than verbatim, and a throttle tick executes
/// BOTH consumed frames (`Command::InputPair`) — the consumed-but-never-
/// stepped older frame was one guaranteed misprediction per throttle
/// tick, felt as the client snapping on every stop.
///
/// **v61 — netcode v2, slice 5 (the playout report).** One layout move on
/// the input datagram: the dead `first_client_tick:32` — read by nothing
/// on the server since M0 — becomes `playout_ticks:4`, the client's
/// current adaptive interpolation delay, so lag-comp favour prices the
/// delay each client actually renders at instead of assuming the old
/// constant (`stats::favour_for`; the claim is clamped to the shared
/// `PLAYOUT_MIN/MAX_TICKS` rails at the mint). Every input datagram gets
/// 28 bits shorter. Snapshot layout unchanged.
///
/// **v62 — foundation height v0 (the asked band).** One layout move:
/// `ActionMsg::Place` gains `plate:4` after the freehand bit — the band the
/// placer asked for, biased by `PLATE_BIAS` exactly as the piece record's
/// own field is. The sim hears it only where nothing else decides the plate
/// (a first foundation, or a freehand one) and refuses it past half a wall
/// either way (`build::plate_for`); a placement that sends 0 behaves as
/// every placement did under v61. Nothing else moved.
///
/// **v63 — wounded v0 (a body falls down instead of dying;
/// `reference/WOUNDED.md` §9).** One layout move and two additions.
/// `EntityState` gains `wounded:1` after `dead`, unconditional in both
/// encoders for `dead`'s reason (v48): it is a state a body entering AOI
/// has to be able to learn, and it flips too rarely to be worth a change
/// flag. On the event lane, `SUB_WOUNDED` (the clock in ticks and the odds
/// per mille — the two numbers the reference put on screen in 2023) and
/// `SUB_RECOVERED` (the odds it beat and the hp it stands with), both
/// own-fact, unicast to the one body they are about. `EV_DEATH` moved from
/// the kill sites into `World::die` behind the same bump with no wire shape
/// of its own: a lethal blow is no longer always a death, so the feed hears
/// the corpse and not the blow. Every snapshot fixture moves by one bit per
/// entity; `hello` carries the version.
///
/// **v64 — the loot-only container and the stack ceiling** (the operator's
/// three inventory calls, `DECISIONS.md` 2026-09-16). Two changes, one
/// layout move between them.
///
/// `ItemRow` gains `stack_max:16` — the catalog's fourth column, for the
/// reason v46 and v52 already record: the client links no content crate, so
/// a number it must *reason* about rides this table or does not exist. The
/// number here is `GatherContent::stack_max_of`, and what could not be done
/// without it is the panel choosing a destination slot by itself
/// (`ui::slots::quick_move`): `plan_move` refuses a partial merge rather
/// than clamping, so picking a slot means measuring `cap - dst.count`
/// first, and a client with no `cap` can only ever aim at an empty one.
/// `ItemRow::coherent` now also refuses a condition ceiling on a stack of
/// more than one (durability V7), which both ends check because a forged
/// row would aim a quick-move at a merge the sim will refuse.
///
/// `REFUSE_M_NO_INPUT` = 10 is the tenth move refusal and moves **no bit**:
/// `REFUSE_M_BITS` has been 4 since v28 and held nine. It turns the version
/// on v18's precedent, stated two screens up — *a widened meaning is a wire
/// change even when the layout is byte-identical* — and `event.rs`'s
/// `DOMAINS` pin is the thing that forced this sentence to be written. The
/// consequence it protects against is small and silent: a v63 client
/// answers `Malformed` to the tenth reason, drops the message, and shows a
/// drag snapping back with no word about why.
///
/// Fixtures are keyed `v64_*`: all 107 renamed, and **two** differ in bytes
/// from their v63 selves — `v64_event_catalog` (the new column, eight rows
/// of it) and `v64_hello` (the version number). A third file in that diff
/// would mean the layout moved somewhere nobody looked.
///
/// **v65 — ground items v0** (the operator, 2026-09-16: *"lets cook it"*).
/// One addition and no layout move: `SUB_GITEM_SYNC` (58 of the 64 the
/// six-bit subtype field holds), the loose-stack walk — `SUB_BAG_SYNC`'s
/// shape one store over, plus the two fields a bag deliberately does not
/// carry. A bag's contents answer a `ContSync` when you open it; a loose
/// stack has nothing to open, so **what it is and how many** ARE the
/// object and ride the record. `cond` stays behind: nothing on screen
/// reads a loose stack's condition, and durability V7 makes a
/// condition-carrying stack a stack of one, so the pip has nothing to
/// divide.
///
/// Nothing else moved — no action opcode (`Command::Pickup` was arrow
/// recovery's and takes a loose stack first), no event code (a take pays
/// in `EV_GATHER`, a scatter is silent), and no existing message's bytes.
/// Fixtures are keyed `v65_*`: all 107 renamed plus **one new**, and
/// exactly two of the renamed differ in bytes — none, in fact, beyond
/// `v65_hello`, which carries the version. A third file in that diff
/// would mean the layout moved somewhere nobody looked.
///
/// ⚠ **The save format moved in the same slice** (13 → 14,
/// `worldsave.rs`), which `PROTO_VER` says nothing about and a reader of
/// this list would not otherwise see: the new store is hashed, so it is
/// saved, so a live shard's `island.world` no longer loads — a wipe, and
/// an operator act.
/// v66 adds hand revive: Assist selects a body, BTN_ASSIST holds the input,
/// and the Assist event states the server's progress to both participants.
/// Existing layouts retain their widths; the meaning of button bit 5 changes.
/// v67 admits three oriented stair sockets and the floor-frame shape.
/// Field widths stay fixed; these previously refused values change meaning.
/// v68 adds hammer rotation: an address-only action flips an edge facing
/// or turns a stair. Existing removal/placement records carry the result;
/// no field width changes and no client-selected orientation crosses.
/// v69 adds window-bar and garage-door archetypes and their socket classes.
/// Existing field widths suffice; older peers must not interpret the new domains.
/// v70 adds glass and shutters. Deploy rows widen to 5 bits and definition
/// totals to 6, admitting the 32-row bounded catalogue. Closed window panes
/// stop shots where bars leave gaps; shutters use the existing door event.
/// v71 admits half/low walls and half-storey addresses. Levels widen to
/// 4 bits while codes 0..7 keep their old height; 8..15 add half a storey.
/// Piece-definition totals widen to 7 bits for the extended catalogue.
/// v72 adds circulation shapes through triangular floor frame; shape codes
/// widen from four bits to five. All previous codes keep their meaning.
/// v73 is the timed research table (research table v1). The research-rows
/// header grows by the paper's item and the table's wait (32 bits); move
/// refusals admit 11 (`REFUSE_M_TABLE`) and 12 (`REFUSE_M_BUSY`) and
/// research refusals 7 (`REFUSE_R_BUSY`), all inside their existing widths;
/// and `ACT_RESEARCH` keeps its bytes and changes its meaning — it reads
/// the blueprint in a slot, where it used to research the sample in one.
/// A v72 client would draw the tree from rows read 32 bits short.
/// v74 puts the hearth's upkeep bill on the feed ack (upkeep v2's readout):
/// each stock row gains a 32-bit per-period charge after its units, so a
/// client can say how long a base is protected. Nothing else moved — no
/// action, no event code, no other message's bytes; the hearth lock rides
/// the access action and door event it already had. **Landed on its branch
/// as v73, beside research table v1's v73 on `main`** — two layouts under
/// one number is the wire drifting by accident (wall 6), so the merge took
/// the next number and regenerated every fixture from the merged encoder.
/// Against `main`'s v73 exactly two fixtures differ in bytes: `hello` (the
/// version) and `event_stock` (the bill).
/// v75 is weather v0: `SUB_ENV` (60) carries the admin's sky and clock,
/// `SUB_EXPOSURE` (61) the owner's wet and cold, `SUB_SLOT_GROW_SYNC` (62)
/// the regrowing trees a late joiner needs; the slot-respawn event grows a
/// sapling bit and the tick it is grown by; and the death cause admits 7
/// (`DEATH_BY_COLD`) inside its three bits.
/// v76 adds the pack call: `SUB_HOWL` (63) carries the tagged roster id
/// of an animal that howled for its pack (`EV_HOWL`, the animal brain).
/// It would have been the 64th of the 64 codes `SUB_BITS` = 6 holds, which
/// leaves the unknown-subtype probe nothing to probe — v13's situation
/// exactly — so `SUB_BITS` widens 6 → 7 and every event message moves by
/// one bit. Landed on its branch as v75, beside weather v0's v75 on
/// `main`; the merge took the next number and regenerated every fixture.
/// v77 is skins v0 (`sim_core::skin`): every stack on the inventory and
/// container lanes carries its 16-bit skin after its condition, the craft
/// action names the skin to mint in, `ACT_RESKIN` (23) and
/// `ACT_SKINS_REFRESH` (24) join the action lane, `SUB_SKINS` (64) drips
/// the skin catalog and `SUB_SKINS_OWNED` (65) states the owner's set, and
/// an entity's hand carries the held item's skin beside its id.
/// v77: `SUB_IMPACT` names what struck (`IMPACT_KIND_BITS`: arrow, bullet,
/// melee, blast), and a charge going off is an impact too. Landed on its
/// branch as v76, beside the pack call's; the merge took the next number.
/// v78 moves no byte. The impact kind and skins v0 each merged as v77, a
/// minute apart, so `main` built one v77 without skins and one with them —
/// two layouts under one number. The number moves so the two can never
/// meet on one link.
/// v79 — spectators and declared agents (operator, 2026-09-22; `NETCODE.md`
/// §2.3). [`Hello`] grows three things after `build`: an 8-bit `flags` field
/// (`HELLO_AGENT`, `HELLO_WATCHABLE`, `HELLO_SPECTATE`; any other bit is
/// refused), a 160-bit `target` address present **only** when
/// `HELLO_SPECTATE` is set, and a self-declared [`Name`] (5-bit length,
/// 0..=16 printable ASCII bytes; a spectator's must be empty). One new stream
/// kind, [`KIND_WATCH`] = 10, S→C to a spectator right after its welcome.
/// Three refusal codes (`REFUSE_WATCH`, `REFUSE_WATCH_FULL`,
/// `REFUSE_WATCH_ENDED`) are values in the old `u8`. Landed on its branch as
/// v73, beside research table v1's v73 on `main`; the merge took the next
/// number and regenerated every fixture.
///
/// v80 — the 4,096 m island (operator, 2026-09-28: "the world as big as we
/// can get"). `POS_XZ_BITS` 17 → 18 and `BUILD_CELL_BITS` 10 → 11: 17 bits
/// of 3 cm reached 3,932 m and 10 bits of 3 m cells reached 3,072 m.
/// v81 — the belt eats. Each catalog row grows three 16-bit eat columns
/// after `stack_max` (`ItemRow::food`, `water`, `health`: what one unit of
/// the item pays when eaten, 0 for anything the eat verb refuses), so a
/// client knows a left click with food in hand is a meal and not a swing.
/// Landed on its branch as v80, beside the 4,096 m island's v80 on `main`;
/// the merge took the next number and regenerated every fixture.
/// v82 — the bow is drawn (`reference/PROJECTILES.md` §6). Input bit 6 means
/// `BTN_AIM`, the right mouse held with a weapon that draws, and joins
/// `BTN_MASK`; no layout moves, but a v81 server would refuse the bit as
/// forged. Each catalog row grows two bytes after `health`
/// (`ItemRow::draw_ticks`, `nock_ticks`) so a client knows what draws and
/// when the draw is full.
/// v83 — crouch is a stance (slower, a lower eye, a shorter hit volume).
/// `EntityState` gains `crouched:1` after `wounded`, unconditional in both
/// encoders for `wounded`'s reason (v63): a body entering AOI has to learn
/// it. Input bit 1 (`BTN_CROUCH`) now feeds `movement::step`, so a v82
/// client would mispredict every crouched step. Every snapshot fixture
/// moves by one bit per entity; `hello` carries the version.
/// v84 — a killed animal leaves its carcass. `WireBag` (the bag drop and
/// the bag sync) gains `kind:2` after `qz`: a pack, or `1 + species` for
/// an animal's death bag, which the client draws as the body. Derived from
/// the bag's owner; nothing new is stored.
/// v85 — `EventMsg::Tag`: who a player id is (proven address, the name and
/// picture that wallet set on the platform), so chat, the kill feed and
/// nametags can say a name instead of `#259`.
/// v86 — THE GATE, the town's vendors: `ACT_VEND` (25) trades at a kiosk,
/// `SUB_VEND_OFFERS` (67) drips the offers at join, `SUB_VEND` (68) and
/// `SUB_VEND_REFUSED` (69) answer the trader.
/// v87 — the Black Ziggurat's card doors: `ACT_SWIPE` (26) swipes a card or
/// pulls a lever, `SUB_CARD_DOORS` (70) mirrors which doors stand open,
/// `SUB_SWIPE_REFUSED` (71) answers the swiper.
/// v88 — the attack helicopter (`sim-core/src/heli.rs`), and a roster of 256
/// slots whose density decides how many take part (`mob::targets`). No
/// layout moves: the heli is the roster's last slot (`mob::HELI_SLOT`,
/// species `MOB_HELI`), an entity record flying up to 140 m, and its gun is
/// an `EV_SHOT` from that mob id. A v87 client knows 64 slots and no heli.
/// v89 — the camp fire is Rust's: one fuel slot, one input, two outputs
/// (`oven::FIRE_LAYOUT`). Each catalog row grows a 9-bit `oven` column after
/// `nock_ticks` (`ItemRow::oven`: fuel/input/output per converter), so a
/// client knows which section of a fire an item goes in.
/// v89 — `SUB_HOSTILE` (72): until when you are hostile, so the SAFE ZONE
/// chip stops lying after you attack someone. The `Stock` ack's bill column
/// is a day's charge rather than an hour's. A kick or a watch ending posts
/// its `Refuse` on the event lane before the connection closes.
/// v90 — free placement: a body deployable stands anywhere in its cell. The
/// deploy record and `ACT_DEPLOY` gain the pose (offset from the cell centre
/// and facing, three bytes); a deploy `loc` is any four-bit value (body
/// slots beside the two edges); `SUB_OVEN` gains the oven's `loc`.
/// v91 — a bush is picked with `E`, not swung at: `ACT_PICK` (27) names the
/// bush's cell key, and a swing passes through a bush. A v90 client would
/// still offer `[LMB] PICK BUSH` at a bush its swing can no longer reach.
/// v92 — THE GATE made Rust's safe zone: catalog rows grow a `holster` bit
/// (no weapon is drawn in the zone), `SUB_SENTRY_LOCK` (73) is a town
/// sentry's lock-on beep, `SUB_GATE_SPAWN` (74) the town respawn point's
/// state, `ACT_RESPAWN_GATE` (28) wakes there, and two refusal reasons
/// (`REFUSE_M_SAFE`, no looting; `REFUSE_B_SAFE`, no charges). The town's
/// sentries ride the roster's slots below the heli's (`MOB_SENTRY`).
/// v93 — `SUB_HEARD` (75): another body's reload, meal, drink, keypad,
/// container open or bow draw, to the clients in earshot, so those make a
/// sound at the body that made them. A v92 client has no subtype 75.
/// v94 — an arrow sticks where it went in: `WireGItem` gains a bit after
/// `count`, and when it is set, the direction the arrow was flying (three
/// signed bytes), so a client draws it standing in the trunk, the wall or
/// the dirt at the angle it flew rather than lying on the ground. And
/// `SUB_LODGED_SYNC` (76) walks the arrows standing in bodies — which body,
/// where in it and which way — so they are drawn on the players and
/// animals they hit. `SUB_AMMO` (77) tells an archer which arrow their bow
/// looses, and `SUB_FIRE` (78) where a fire arrow's fire burns and until when.
/// v94 — the bush column grows three plants (`terrain::plant_of`): a shrub
/// that is scenery, a berry bush, and hemp (`Occupant` 16). `ACT_PICK`
/// picks hemp too and `EV_SLOT_HARVESTED` can name it. A v93 client mirrors
/// every one as a bush and would offer a pick on scenery.
/// v95 — the arc (`ARC.md`, `sim_core::works`). `ACT_ARC` (29) carries
/// every arc verb as an op, a target and an argument. `SUB_WORK_DEF` (79)
/// drips each work's row and names at join, `SUB_WORK_STATE` (80) each
/// work's state per client, `SUB_WORK` (81) broadcasts a work changing and
/// `SUB_ARC_REFUSED` (82) answers a refused verb. A recipe row and a vendor
/// offer each carry the world unlock they wait on (six bits after the
/// blueprint bit, and after `get_n`).
/// v96 — speakers, stones and locks (`ARC.md` F5–F7). `ACT_ARC` grows
/// three ops (talk, read, turn). `SUB_ARC_PLACE` (83) drips where each
/// speaker, inscription and mechanism stands, `SUB_ARC_TEXT` (84) answers a
/// word or a read, `SUB_ARC_DIALS` (85) carries a mechanism's dials,
/// `SUB_GLYPHS` (86) the glyphs you read, `SUB_MECH_SOLVED` (87) a lock
/// opening and `SUB_ALPHABET` (88) the ancients' alphabet.
/// v97 — drop an item. `ACT_DROP` (30) carries an inventory slot and a
/// count; the sim drops it in a bag at your feet.
/// v98 — what a body wears. `SUB_WORN` (89) carries a player's id and the
/// item in each wear slot, so other clients draw what they wear.
/// v99 — medicine on another player. `ACT_TREAT` (31, the last five-bit
/// code) carries an inventory slot and the target's id; the sim stands a
/// downed body up if the item revives, and (since, with no wire change) a
/// syringe or a bandage heals a standing one (`Command::Treat`, v157's
/// `SUB_HEALED`). The item catalog row
/// grows a `revive` bit after `holster`, so the client offers the verb. On
/// an animal's record `crouched` now means the brain's hunt (chase, attack
/// or orbit), so a client voices a hunting animal and not a grazing one.
/// v100 — crops v1. The placed-deployable record grows a `grow` byte (two
/// bits a planter bed) after the pose, and `SUB_PLANTER` (90) broadcasts a
/// planter's beds when they change, so every client draws the crop.
/// v101 — a grubbed stump. `SUB_STUMP_GRUBBED` (91) broadcasts that a felled
/// tree's stump was grubbed out, and each slot-sync cell carries a bit
/// saying the same, so no client draws or offers a stump that is gone. And
/// the hearth gives back: `ACT_FEED` ends in a take bit, and a set one is
/// followed by the stock row its crew takes out (`ActionMsg::TakeStock`).
/// v102 — a spill says how much: `SUB_GATHER` and `SUB_CRAFT_DONE` end in a
/// `dropped` u16, the units that did not fit and went to the feet. And a
/// give: `ACT_GIVE` (32) carries a slot, a count and the receiver's id
/// (`Command::Give`), the thirty-third action, so `ACTION_SUB_BITS` widened
/// 5 → 6 and every action message moved by one bit; `SUB_MOVE_REFUSED`
/// grows a reason (`REFUSE_M_GIVE`, 14: no room in their pack). And a
/// loose stack carries its condition: `WireGItem` ends in a bit and, when
/// set, the stack's `cond` u16, so a blueprint sheet on the ground can say
/// what it teaches. And a `SUB_DEPLOY_DEFS` row carries its `matter` (two
/// bits after hp, `sim_core::deploy::MATTER_*`), so a client stops guessing
/// what a deployable is made of from its archetype. And an item catalog
/// row ends in its `class` (four bits after `revive`, `craft::CLASS_*`), so
/// the craft rail groups by the reference's classes; `CATALOG_BATCH` went
/// 8 → 7 to keep a full batch under the cap. And a repair's exact price:
/// the placed-piece and placed-deployable records end in the structure's
/// `hp` (16 bits, after the plate and after the beds), and `SUB_PIECE_DEFS`
/// carries the table's `repair_pct` (7 bits after the header), so the
/// hammer quotes `build::repair_quote` instead of "cost depends on damage".
/// And a fire's warmth reach: `SUB_DEPLOY_DEFS` carries the exposure
/// table's `heat_radius_cm` (16 bits after the header), so the WET and COLD
/// chips confirm a fire the way they confirm a roof (`exposure::fire_reaches`).
/// And a skin: `WireGItem` ends in a bit and, when set, the stack's `skin`
/// u16 (`GITEM_SYNC_BATCH` went 16 → 14 to keep a full batch under the cap),
/// and each `SUB_WORN` slot follows its item with the same, so a dropped or
/// worn skinned item keeps its look.
/// v103 — unload: `ACT_UNLOAD` (33) empties the held weapon's magazine into
/// the pack (`Command::Unload`), and `REFUSE_RL_UNLOADED` (6) says there
/// was nothing in it. And `SUB_ITEM_DESC` (92) drips each item's
/// description line to a joiner, and `ACT_FASTTRACK` (34) pulls a queued
/// craft to the head. And `ARCH_TURRET` (18) is a deploy archetype both
/// ends admit.
/// v104 — the standings: `SUB_STANDING` (93) carries one board of the
/// wipe's standings to one client (`server::standings`): which board, the
/// wipe, how many are ranked, the receiver's rank and score, the purse (a
/// ticker and what each place pays), what the receiver would take now, their
/// minutes played against the purse's minimum, and up to `STANDING_TOP`
/// named rows. And `SUB_BANK` (94), the receiver's way out through THE
/// EXCHANGE: open or not, fee, coin, cap, taken, credited. `ACT_ARC` gains
/// op 5, `OP_EXTRACT`, and `REFUSE_A_SHUT` (9) and `REFUSE_A_CAP` (10)
/// join the arc refusals.
/// v105 — `SUB_BANK` gains `pays`, one bit after `open`: the island pays out
/// at all, so a guest (cap 0, nothing to pay) is told to sign in rather than
/// that the island pays nothing.
/// v106 — ore nodes crumble through stages: `SUB_NODE_STAGE` (95) carries
/// `(cx, cz, stage)` batches, one per crumble broadcast and walked to a
/// joiner after the harvested set.
/// v107 — who is a program: `SUB_AGENT` (96) carries a player id that
/// declared `HELLO_AGENT`, guest or wallet, so chat, the kill feed, the death
/// screen and the nametag can mark it (`PLAYERS.md`).
/// v108 — teams (Rust's `RelationshipManager`): `ACT_TEAM` (35) carries a
/// `TEAM_OP_*` and a player id (invite, accept, decline, leave, kick,
/// promote), `SUB_TEAM` (97) carries the receiver's own team (leader,
/// members with state and a 1 m position, a pending invite), and chat's
/// one channel bit becomes two (`chat::Channel`: local, global, team).
/// v109 — `ACT_PICKUP` carries a 32-bit stack id, the one the crosshair is
/// on (0 for none): the sim takes it while it is in reach, else the nearest.
/// v110 — container kind 5, `CONT_BODY`: a sleeper's pack, named by its
/// player id, opened and moved like a bag. A bag's look widens to three
/// bits for `BAG_KIND_BODY`, a player's corpse.
/// v110 — painted skins: each `SUB_SKINS` row carries a flag and, when set,
/// the first 8 bytes of its PNG's sha256 (`SkinRow::texture`); a message
/// carries six rows, down from eight.
/// v111 — comfort (Rust's metabolism): `SUB_EXPOSURE` carries the owner's
/// comfort, per cent, after the hurting bit.
/// v112 — climate v0: `SUB_EXPOSURE` carries the owner's heat and the air in
/// whole °C after the comfort, and the death cause admits 9 (`DEATH_BY_HEAT`).
/// v113 — a page's SIWE proof names the shard it dialled in its `URI:` line
/// (`siwe_message_for`); the domain line stays the page's. No layout moved,
/// but the signed text did, and a shard that cannot rebuild it refuses every
/// browser sign-in — so the page and the shard turn together.
/// v113 — proximity voice: `KIND_VOICE` (11) datagrams both ways, one Opus
/// frame each (`voice.rs`); the server relays a talker's frame only to
/// players inside `VOICE_RADIUS_CM`. And far reports: `SUB_REPORT` tells a
/// client a gunshot or a blast went off past its interest set, and where,
/// to the metre (`GUN_REPORT_CM`, `BLAST_REPORT_CM`).
/// v114 — a dropped stack is thrown: a loose-stack record still in the air
/// carries its throw (`WireToss`: a tick byte and the hand's offset), one
/// bit when it is not, and a sync message carries thirteen, down from
/// fourteen.
/// v115 — the death screen: `SUB_DEATH` carries `alive_s`, the victim's
/// seconds since its body stood up, after the range ("alive for"); and a
/// `SUB_BAGS` entry that is not ready carries its seconds to go after the
/// ready bit (`BagAnchor::wait_s`), the cooling bag's timer.
/// v116 — the death screen on the server: `SUB_DEATH_MARK` (100) tells a
/// player where their body last fell, ahead of their `Death` and at every
/// join (Rust's death marker), and `SUB_DEAD` (99) says the death screen
/// again to an owner who comes back to a body that is already dead.
/// v117 — the Verdigris: `SUB_EXPOSURE` carries the owner's corruption, per
/// cent, and whether it is hurting, after the air; the death cause admits 10
/// (`DEATH_BY_FEL`); and it spreads: `Welcome` carries the wipe's blight salt
/// after the dev bit, and `MAX_ITEM_DEFS` is 112 (the held field's seven bits
/// still hold it beside `HELD_NONE`).
/// v118 — the compound shop: `ACT_SHOP` (36) sets, clears or buys an offer at
/// a player's vending machine (`ARCH_VENDING`, 19, which both ends admit);
/// `SUB_SHOP` (101) tells the viewer a machine's offers and stock, and
/// `SUB_SHOP_RESULT` (102) answers the presser.
/// v119 — achievements: `SUB_ACHIEVEMENT` (103) tells a player they earned
/// one, or finished a set: its name, its line, its icon's stem and the set's
/// progress, own-fact, the in-game popup (`server::achievements`).
/// v120 — key locks: `SUB_DOOR` and the placed-deployable record each grew
/// a `keyed` bit after `has_lock`, so a client draws a padlock and offers no
/// keypad at a key lock.
/// v121 — scale. The stores' caps raised: 32,768 pieces, 4,096
/// deployables, 1,024 containers, 512 hearths, 2,048 locks, and
/// `MAX_ITEM_DEFS` 127 (the held field's seven bits still hold it beside
/// `HELD_NONE`); no field moved, but a client's mirrors are sized by the
/// caps, so both ends must agree on them. And snapshot overflow:
/// `KIND_SNAPSHOT_MORE` (12) carries, the same tick, the bodies a snapshot
/// had no room for, so a client's interest set is `SNAPSHOT_PARTS` × 64
/// rather than 64.
/// v121 — Rust's headshot crunch: `SUB_HURT` carries a head bit after the
/// damage, set when the blow crossed the victim's head.
/// v122 — the desert's cactus: `terrain::Occupant::Cactus` is solid and
/// swung at for cloth, so both ends must draw the same cacti to predict the
/// same walk; and the death cause admits 11 (`DEATH_BY_CACTUS`).
/// v123 — Rust's tree items: `MAX_RECIPES` 64 → 128, so the recipe and
/// research drips' totals ride 8 bits, and `SUB_KNOWN` states one 64-bit word
/// of the 128-bit blueprint mask behind a word index. And Rust's barbed
/// barricade and floor spikes: two archetypes (20, 21) both ends admit, and
/// the death cause admits 12 (`DEATH_BY_SPIKES`).
/// v124 — skins priced in JUNK: a `SkinRow`'s coin admits 3 (`COIN_JUNK`),
/// the play coin skins are bought with.
/// v125 — THE GATE's casino (`sim_core::casino`): `ACT_WHEEL` (37) stakes junk
/// on a colour of the big wheel and `ACT_SLOTS` (38) pulls a slot machine's
/// lever; `SUB_WHEEL_SPIN` (104) tells everyone where the wheel will land,
/// `SUB_WHEEL_BET` (105) and `SUB_WHEEL_PAID` (106) answer a bettor, and
/// `SUB_SLOTS` (107) a spinner.
/// v126 — the Abyss Rug: a deploy archetype (22, `ARCH_RUG`) both ends
/// admit, a flat cloth floor piece whose row's comfort warms a body with no
/// fire.
/// v127 — guns v1: an input frame carries `pitch_fine` (8 bits after
/// `pitch`), so a shot is aimed finer than `pitch`'s 0.7° steps; and a
/// firearm's `EV_SHOT` names where the round went (its cone applied, the
/// fine pitch in `b`'s top byte) and how far it flew (`c`, decimetres).
/// v128 — unlocks (Rust's Frog Boots): a skin row carries an `unlock` bit
/// (owning it is what lets a player craft its item, `SkinRow::unlock`), and
/// a craft may be refused `REFUSE_CR_OWNED`.
/// v129 — a chat line holds 120 bytes (`CHAT_MAX_BYTES`, 48 before), its
/// length 7 bits.
/// v130 — a speaker's offers: `SUB_ARC_PLACE` says per topic whether it is a
/// gift, the skins it hands over and its price (`TopicOffer`), and
/// `SUB_ARC_TEXT` says what asking one came to (`ARC_GIFT_*`, 3 bits after
/// the topic), so the talk panel draws an offer as a card with a button.
/// v131 — a catalog row carries `damage` (16 bits after `class`): what one
/// hit of the item takes off a body, for the inventory's item card.
/// v132 — names you can click: a standings row carries its wallet (a bit,
/// then 20 bytes when set), and a work's definition what its ceiling does
/// while it burns (a bit, then the knob in 3 bits and its per cent in 11).
/// v133 — the casino's seats (`sim_core::seat`): `ACT_SIT` sits in a seat
/// or stands up, and `EntityState` gains `seated`: a bit after `crouched` in
/// a delta record, and after the at-rest flag in an absolute one, only when
/// at rest, so the full snapshot still fits its datagram.
/// v134 — freeform W2: a piece record carries its id, its building and that
/// building's frame, and its lattice footprint when the grid cannot name it
/// (a grid bit picks); a piece address may be `LOC_NONE`, its id spelled in
/// the other fields. `PIECE_SYNC_BATCH` 32 → 11.
/// v135 — farming v2 (`sim_core::farm`), the water catcher and the wild
/// crops, which counted 130..=132 on their own branch before main took
/// 130..=134:
/// - a deploy refusal admits 20..=25 (`REFUSE_D_PLANT_*`,
///   `REFUSE_D_PLANTS_FULL`). The deploy record loses v100's `grow` byte and
///   `SUB_PLANTER` is gone: `SUB_PLANT` (90) carries one plant or its removal
///   and `SUB_PLANT_SYNC` (108) the join walk. `ACT_PLANT` (41) plants a seed
///   from an inventory slot in a bed spot (or on the ground) and `ACT_TEND`
///   (42) picks, clones, clears or waters one.
/// - catalog headroom and the water catcher: `MAX_ITEM_DEFS` is 160, so the
///   held field (`HELD_BITS`) and the catalog's total and first ride 8 bits
///   (`HELD_NONE` is 255); a deploy archetype admits 23 (`ARCH_CATCHER`); and
///   a catalog row's oven roles carry five arches (`OVEN_ROLE_BITS` 15). A
///   record with no baseline to be a delta of (a zero-state snapshot, an
///   overflow datagram) no longer spends the is_delta bit, which keeps the
///   zero-state cap of 64 moving bodies inside `DATAGRAM_BUDGET_BYTES`.
/// - wild corn/pumpkin occupants: both ends must scatter the same.
///   `terrain::Occupant::WildCorn` (29) and `WildPumpkin` (30) grow out of a
///   shrub by a lake, and the client draws its scatter itself, so a client
///   that does not plant them stands a shrub where the server picks a crop.
///
/// v136 — Rust's bandage and bleeding: an item row carries `use_ticks` (a
/// held use, the bandage's wrap) after `revive`, `SUB_EXPOSURE` the open
/// wound's `bleed` after the Verdigris, and the death cause admits 13
/// (`DEATH_BY_BLEED`).
/// v137 — the water pass: bodies swim and float (`movement::swimming`), so
/// both ends must step the same water; the death cause admits 14
/// (`DEATH_BY_DROWN`); `SUB_EXPOSURE` carries the breath left and whether
/// the water is costing hp, after the wound; a catalog row carries `pour`
/// after `use_ticks`; `SUB_DRANK` says what kind of drink it was (a
/// mouthful, a fill, a pour: `EventMsg::Vessel` for the last two); and
/// a build refusal admits 16 and a deploy refusal 26 (`*_SWIMMING`), a
/// consume refusal 4 (`REFUSE_C_SALT`).
/// v138 — captions: `SUB_CAPTION` carries what a nearby player said out
/// loud as text, or a line translated into the receiver's language
/// (`lang.rs`).
/// v139 — a shop buy names the offer it was shown (`ACT_SHOP` buy carries
/// item, lot and price after `times`); a row rewritten since is refused.
/// v139 — clothing v1: seven wear slots (`WEAR_SLOTS` 3 → 7: legs, hands,
/// shirt, face), so `EventMsg::Worn` carries seven and a catalog row's
/// `wear_slot` is three bits; the row carries its `warmth_pct` and
/// `ward_pct` for the wear panel; and `SUB_EXPOSURE` carries the minutes
/// left on each tea after the breath.
/// v140 — a deploy refusal admits 27 and 28 (`REFUSE_D_OWN_CAP`, one hand's
/// share of the containers or turrets; `REFUSE_D_BAG_SPENT`, a bag still
/// cooling down).
/// v141 — a delta record names its entity by its row in the acked baseline
/// (`BASELINE_IX_BITS`, 6) instead of its 32-bit id: is_delta leads a record
/// whenever there is a baseline, then the row and the flags for a delta or
/// the id and the absolute fields otherwise. A record with no baseline
/// (zero-state, overflow) is unchanged. About a quarter of every moving
/// body's record, and nothing a decoder could not already check.
/// v142 — a Solana account signs in: an auth frame leads with a tag byte,
/// 0 for the Ethereum proof (address + 65-byte signature, unchanged after the
/// tag) and 1 for a `SolanaProof` (32-byte Ed25519 key + 64-byte signature
/// over `siws_message_for`). `REFUSE_LINK` (11) says the shard could not read
/// whether that Solana account is linked to an Ethereum one.
/// v143 — placed things keep their skin: the placed-deployable record ends
/// with a bit and, when set, the 16-bit skin catalog id it was placed from.
/// v144 — bullets fly (`sim_core::bullet`): a firearm's `SUB_SHOT` carries
/// its round's speed in the first `u16` as an arrow's does, and in the
/// second `world::SHOT_BULLET`, the reach (2 m units) and the drop
/// (`shot_is_bullet`, `bullet_reach_mm`, `bullet_drop`), and a silenced
/// gun's `world::SHOT_QUIET` (`shot_is_quiet`), where an arrow's second
/// `u16` is its drop alone; actions 43 and 44 put an attachment on the gun
/// in hand and take one off (`ActionMsg::Attach`, `ActionMsg::Detach`);
/// a catalog row carries an attachment's `ModRow` after its gun handling; a catalog `GunRow` carries the exact
/// cadence (`rate_sub`), the spread (`moving`, the bloom, `pellet`) and the
/// first round's muzzle speed and drop after `ads_recoil_pct`; a stack in
/// `SUB_INV` and `SUB_CONT_SYNC` closes with its data behind a presence bit
/// (`ItemStack::data`: a gun's attachments, rounds and round); a snapshot's
/// hand closes with the held gun's attachments and its light behind
/// another (`EntityState::held_mods`, `beam`); `MAX_EVENT_MSG_BYTES` 448.
/// v145 — main's v143, carried to the wipe: `SUB_SENTRY_LOCK` names a
/// player's turret too (the gun's index is 7 bits over the town's sentries
/// then the turrets, was 2), and a turret's record carries the gun in its
/// box as its `held` item.
/// v146 — the turret's own list: access ops 9–11 put yourself on an auto
/// turret's authorize list, take yourself off and clear it
/// (`ACCESS_OP_TURRET_*`), and `SUB_TURRET` (110) tells whoever has its box
/// open the list and whether they may change it (`TurretView`).
/// v147 — peacekeeper: access ops 12 and 13 set an auto turret to keep the
/// peace or attack all (`ACCESS_OP_TURRET_PEACEKEEPER`, `_ATTACK_ALL`), and
/// `TurretView` carries the mode after `may_edit`.
/// v148 — the turret panel: a move refusal admits 15 (`REFUSE_M_TURRET`, a
/// turret slot given what it is not for: its first takes a gun, the next six
/// that gun's rounds), and `TurretView` closes with the gun in its weapon
/// slot, that gun's round and the rounds its ammo slots hold.
/// v149 — up to 192 recipes (`MAX_RECIPES`, was 128): a recipe index and
/// the drip's total still cross in 8 bits, and blueprint recipes rank first
/// so the 128-bit blueprint mask still covers every one.
/// v150 — electricity (`sim_core::power`): a deploy row crosses in 6 bits
/// (`MAX_DEPLOY_DEFS` 64); action 45 runs a wire or takes a part's up
/// (`ActionMsg::Wire`, `Unwire`); `SUB_WIRE` (111) tells a wire laid or a
/// part's taken up (`EventMsg::Wire`); a deploy refusal admits 29–31 (a wire
/// too long, a port it cannot take, a loop); and `TurretView` closes with
/// whether the turret is fed and the rW reaching it.
/// v151 — a player signed in to Elo Pros joins with a pass: auth tag 2, a
/// 16-bit length, then the pass's bytes as elo issued them (`Pass`, at most
/// `PASS_MAX`). The auth frame alone may run to `MAX_AUTH_MSG_BYTES`.
/// v152 — `EventMsg::Tag` closes with the player's guild tag ([`Guild`]):
/// the tag that wallet wears on Elo Pros and its emblem colour, or none.
/// v153 — moving between this game's servers: auth tag 3 is a handoff (a
/// 16-bit length and the token, a 16-bit length and the bytes it carries;
/// `Handoff`), and `KIND_TRAVEL` (13) tells a client to take one to another
/// server. `MAX_AUTH_MSG_BYTES` grows to hold the longest handoff, and a
/// client reads every frame after the welcome at `MAX_S2C_STREAM_BYTES`.
/// v154 — an agent's commander: `HELLO_COMMANDER` (bit 3, with
/// `HELLO_AGENT`) puts the wallet it serves in the hello's `target`, and
/// `SUB_CREW` (112) marks agent `id` as the crew of player `of` while that
/// wallet is a person on its team, `of` 0 for none (`EventMsg::Crew`).
///
/// v155: a player id is `generation << PLAYER_SLOT_BITS | slot` with ten
/// slot bits (was eight), so a shard can seat more than 256. No layout moved;
/// a v154 client would read every slot past 255 as the wrong player.
///
/// v156 — a work can count down (THE SEVERED GATE, `ARC.md` act III):
/// `SUB_WORK_DEF` carries its `countdown` in ticks after `fallback_at`,
/// `SUB_WORK_STATE` admits `WORK_COUNTDOWN` (3) and then the tick it lights,
/// `SUB_WORK` admits `WORK_EV_COUNTDOWN` (6), an arc refusal admits
/// `REFUSE_A_COUNTING` (11), and a work's boost may name `KNOB_NOTICE_PCT`.
///
/// v157 — a craft cancel (`ACT_CANCEL`) closes with the recipe the click saw
/// at its index, in 8 bits as `ACT_FASTTRACK`'s does, so a queue that moved
/// under it refuses instead of cancelling the next job. And `SUB_HEALED`
/// (113) tells a player another healed standing who did it and with what,
/// and the healer whom (`EventMsg::Healed`: healer, healed, item). Action
/// 46 mends the worn item in an inventory slot at a workbench (`ActionMsg::RepairItem`), and `SUB_RECIPES` carries the
/// table's item repair percent after its header (`CraftContent::repair_pct`).
/// Action 47 gives a sleeping bag of yours to a teammate
/// (`ActionMsg::BagGive`): its address and their id. Action 48 sends your
/// whole set of map marks (`ActionMsg::Pins`, `pins::PinSet`), and
/// `SUB_TEAM_PINS` (114) relays it to each teammate with your id
/// (`EventMsg::TeamPins`). `SUB_BAG_GIVEN` (115) tells a bag's receiver who
/// gave it (`EventMsg::BagGiven`). A catalog row carries `hurl_ticks` after its
/// `damage`: the windup a thrown spear needs (`combat::HurlDef`).
///
/// v158 — a fourth species, the stray (`mob::MOB_STRAY`, roster slots
/// `mob::STRAY_SLOT0..` below the turrets'): `mob::kind_of` answers it for
/// those slots, the heli's and the sentries' kinds move up one (4, 5), and a
/// bag's look admits `1 + MOB_STRAY` (4) for its carcass, so a player's
/// corpse is `BAG_KIND_BODY` 5. No layout moved.
///
/// Still v158 (the same wipe): a fifth species, the convoy's carrier
/// (`mob::MOB_CARRIER`, slots `mob::CARRIER_SLOT0..` below the strays'),
/// moves the heli's and the sentries' kinds up one more (5, 6) and
/// `BAG_KIND_BODY` to 6, and `SUB_WORK` admits `WORK_EV_CONVOY` (7), its
/// `by` a `works::CONVOY_*` code rather than a player.
///
/// Still v158: `SUB_CARD_DOORS` carries 4 bits, the lab's
/// door (`lab::LAB_DOOR_BIT`) after the three card doors, and the strays'
/// block grows by the lab's dwellers (`mob::LAB_SLOT0`), moving the
/// carriers' slots down by as many.
///
/// v159 — the batch for the 31 December wipe. Every wire change in it rides
/// this one number.
///
/// `SUB_WORK_DEF` carries one bit after `countdown`: the island ends
/// `works::LAST_LEAD_TICKS` after this work's hour (`WorkDef::ends`). It ends
/// with a bit and, set, the 32-bit ticks between the convoys that feed it.
///
/// A convoy's `SUB_WORK` says which road over the low byte of its `by`
/// (`sim_core::convoy::point`).
///
/// `SUB_BEACON` (116) carries one of the island's announced things
/// (`WireBeacon`, `sim_core::beacon`), and a bag's look admits
/// `BAG_KIND_CRATE`.
///
/// `SUB_CLAIM` (117) says whose ground you stand on (`EventMsg::Claim`).
///
/// `SUB_CARD_DOORS` is 7 bits (`lab::DOOR_BITS`): a seal a lab after the
/// labs' one door bit; and three labs' dwellers move the strays' and the
/// carriers' slots down by 12.
///
/// A deployable's archetype is 6 bits (`ARCH_BITS`): the large box (31),
/// the double doors (32) and the ladder (33).
///
/// Two species live in the labs (`mob::MOB_LURCHER`, `mob::MOB_WARDEN`): the
/// heli's and the sentries' kinds move up two (7, 8), a bag's look widens to
/// four bits, and `BAG_KIND_BODY` and `BAG_KIND_CRATE` move to 8 and 9.
///
/// A catalog row carries `charged_by` in 8 bits after `hurl_ticks`: the item
/// that refills it, plus one (`craft::ChargeDef`). Then one bit: whether what
/// is thrown is a grenade (`ItemRow::lob`).
pub const PROTO_VER: u16 = 159;

/// Low bits of a player id that name its connection slot (v155). The rest,
/// below `limits::MOB_ID_TAG`, are the slot's claim generation.
pub const PLAYER_SLOT_BITS: u32 = 10;
pub const PLAYER_SLOT_MASK: u32 = (1 << PLAYER_SLOT_BITS) - 1;
const _: () = assert!(sim_core::limits::MAX_PLAYERS <= 1 << PLAYER_SLOT_BITS);

/// The id slot `slot` mints at `generation`.
#[inline]
pub const fn player_id(generation: u32, slot: usize) -> u32 {
    (generation << PLAYER_SLOT_BITS) | slot as u32
}

/// The connection slot a player id was minted in.
#[inline]
pub const fn player_id_slot(id: u32) -> usize {
    (id & PLAYER_SLOT_MASK) as usize
}

/// The claim generation a player id was minted at.
#[inline]
pub const fn player_id_gen(id: u32) -> u32 {
    id >> PLAYER_SLOT_BITS
}

/// Bits naming a delta record's baseline row (v141): every baseline is a
/// snapshot the encoder sent, so it has at most `MAX_SNAPSHOT_ENTITIES`.
const BASELINE_IX_BITS: u32 = 6;
const _: () = assert!(MAX_SNAPSHOT_ENTITIES <= 1 << BASELINE_IX_BITS);

/// This game's slug in the elo catalog.
///
/// It lives here rather than only in the client because it reaches the
/// **signed bytes**: the launcher takes the name from the SDK's `hello` and
/// writes it into the SIWE statement, so the shard has to spell it the same
/// way to recompute what it verifies. Two constants would be two chances to
/// disagree, and the symptom of disagreeing is every login failing while both
/// sides look right. `client::elo::SLUG` re-exports this one.
pub const SLUG: &str = "gates";

/// Datagram kind field width.
///
/// **Widened 3 → 4 at v27**, which moved every message on the wire by one
/// bit. Not a decision taken lightly and not one with an alternative: all
/// eight 3-bit codes were spent (the `KIND_CHAT` comment below said the next
/// lane would have to subtype an existing kind), and SIWE needs *two* new
/// stream messages that cannot subtype anything — a challenge the server
/// sends before it knows who the client is, and an auth the client sends
/// before it is anybody. Subtyping either would mean smuggling a handshake
/// step inside a message the peer has to already trust.
///
/// The cost is one bit per datagram, paid on the snapshot lane where it
/// matters most; `test_snapshot_cap_within_budget` still passes, which is
/// the check that says it fits.
pub const KIND_BITS: u32 = 4;
pub const KIND_INPUT: u32 = 0;
pub const KIND_SNAPSHOT: u32 = 1;
/// Stream-lane message kinds (the bidi handshake, DESIGN.md §5.9). Same
/// kind space as the datagrams above — [`KIND_BITS`] wide, so the codes
/// below run past the eight a kind field once held; stream messages ride
/// length-prefixed (u16 LE) frames on the reliable lane, never datagrams.
pub const KIND_HELLO: u32 = 2;
pub const KIND_WELCOME: u32 = 3;
pub const KIND_REFUSE: u32 = 4;
/// S→C reliable event-lane messages (`event.rs`): subtyped, so the whole
/// lane spends one kind.
pub const KIND_EVENT: u32 = 5;
/// C→S reliable action messages (craft request / cancel): subtyped like
/// the event lane, riding the same bidi stream in length-prefixed frames
/// (the server's 64 B `read_frame` acceptance).
pub const KIND_ACTION: u32 = 6;
/// C→S chat lines (`chat.rs`), on the same bidi stream in the same
/// length-prefixed frames. Chat is player-authored text, never a sim
/// command, so it rides its own kind instead of the action lane's
/// subtype space — which had no code left for it regardless. This is the
/// last code the 3-bit kind field held. The bump it warned about is what
/// v27 paid for SIWE — see [`KIND_BITS`] for why the two handshake
/// messages below could not subtype an existing kind instead.
pub const KIND_CHAT: u32 = 7;
/// S→C: the SIWE nonce, sent once per connection between the hello and the
/// welcome (`auth.rs`).
pub const KIND_CHALLENGE: u32 = 8;
/// C→S: the address and the signature over the challenge (`auth.rs`).
pub const KIND_AUTH: u32 = 9;
/// S→C, to a **spectator only**, immediately after its welcome (v73): who it
/// is watching ([`Watch`]). Its own kind rather than a welcome field so that a
/// player's welcome — the message every other path reads — did not move.
pub const KIND_WATCH: u32 = 10;
/// Proximity voice, a datagram both ways (v113, `voice.rs`): C→S the
/// talker's own Opus frame, S→C the server's relay of it with the talker's
/// id in front.
pub const KIND_VOICE: u32 = 11;
/// S→C datagram (v121): the bodies a tick's snapshot had no room for
/// ([`SnapshotEncoder::begin_more`], [`decode_snapshot_more`]).
pub const KIND_SNAPSHOT_MORE: u32 = 12;
/// S→C, reliable, a player's last frame on this shard (v153): go to another
/// of this game's servers, with a handoff ([`Travel`]). The connection
/// closes after it.
pub const KIND_TRAVEL: u32 = 13;
/// Width of a snapshot overflow datagram's part number: part 0 is the
/// snapshot itself, so this names up to three more.
pub const SNAPSHOT_PART_BITS: u32 = 2;

/// Longest stream-lane message payload the handshake accepts. Overflow
/// policy: refuse (`Malformed`) — a hello has no business being big.
///
/// **64 → 128 at v27.** `Auth` carries a 20-byte address and a 65-byte
/// signature, which is 85 bytes before framing and does not fit in 64. The
/// new number is the next round one above what the largest handshake
/// message needs, and it is still small enough that a client cannot make
/// the server allocate anything interesting by lying about a length.
pub const MAX_STREAM_MSG_BYTES: usize = 128;

/// Longest auth frame (C→S) the handshake accepts — the one handshake message
/// allowed past [`MAX_STREAM_MSG_BYTES`] (v151), because an Elo Pros pass is a
/// few hundred bytes where a signature is 85. Read once per join, into a
/// buffer of this size; every other handshake frame keeps the smaller ceiling.
/// **640 → 1344 at v153** for the handoff: its token is the platform's up to
/// 1024 bytes, and it carries up to `HANDOFF_CARRY_MAX` beside it.
pub const MAX_AUTH_MSG_BYTES: usize = 1344;
// The kind, the tag, the length and the longest pass fit the auth ceiling.
const _: () =
    assert!((KIND_BITS as usize + 8 + 16 + 8 * PASS_MAX).div_ceil(8) <= MAX_AUTH_MSG_BYTES);
// …and so do the longest handoff and its carry.
const _: () = assert!(
    (KIND_BITS as usize + 8 + 16 + 8 * HANDOFF_TOKEN_MAX + 16 + 8 * HANDOFF_CARRY_MAX).div_ceil(8)
        <= MAX_AUTH_MSG_BYTES
);

/// The longest server address a travel message names, `host:port`.
pub const TRAVEL_ADDR_MAX: usize = 128;
/// The longest travel message (v153): the address and a whole handoff.
pub const MAX_TRAVEL_MSG_BYTES: usize = 1472;
const _: () = assert!(
    (KIND_BITS as usize
        + 8
        + 8 * TRAVEL_ADDR_MAX
        + 16
        + 8 * HANDOFF_TOKEN_MAX
        + 16
        + 8 * HANDOFF_CARRY_MAX)
        .div_ceil(8)
        <= MAX_TRAVEL_MSG_BYTES
);
/// The ceiling a client reads every S→C frame at once it is welcomed (v153):
/// an event, a refusal, or the one travel message a session may end on.
pub const MAX_S2C_STREAM_BYTES: usize = if MAX_TRAVEL_MSG_BYTES > event::MAX_EVENT_MSG_BYTES {
    MAX_TRAVEL_MSG_BYTES
} else {
    event::MAX_EVENT_MSG_BYTES
};

const FRAME_COUNT_BITS: u32 = 4;
const COUNT_BITS: u32 = 7;
/// Hotbar selector width: 3 bits hold 0–5; 6–7 are refused at decode.
const SEL_BITS: u32 = 3;

// Position on the wire, absolute records (DESIGN.md §5.5 quanta: 3 cm x/z,
// 1 cm y; widths + biases registered in DECISIONS.md §open, pinned by
// `test_protocol_golden`):
// x/z: 18 bits of 3 cm quanta = 0..7864 m, covers ISLAND_SIZE 4096 m (v80;
//      17 bits reached 3932 m, short of it).
// y: 14 bits of 1 cm quanta biased −20.48 m = −20.48..+143.35 m, covers
//    sea floor −12 m through ridge ~60 m with fall headroom.
// vy: 14 bits of 1 cm/s quanta biased −81.92 m/s = ±81.9 m/s, covers
//     TERMINAL_VELOCITY 50 (NETCODE §3's ±16 figure predates the spoken
//     terminal; the at-rest bit elides it entirely when still).
pub const POS_XZ_BITS: u32 = 18;
pub const POS_Y_BITS: u32 = 14;
pub const POS_Y_BIAS: i32 = 2048;
// The heli flies no higher than the y window carries (`heli::Y_CEIL_Q`).
const _: () = assert!(sim_core::heli::Y_CEIL_Q < (1 << POS_Y_BITS) - POS_Y_BIAS);
pub const VEL_BITS: u32 = 14;
pub const VEL_BIAS: i32 = 8192;

/// Width of the held-item field on an entity record (v56; 8 bits since v135).
///
/// Eight bits because seven do not fit the sentinel: `MAX_ITEM_DEFS` is
/// 160, past the 127 ids seven bits hold beside "empty hand", which needs
/// a value the ids cannot take. Derived-adjacent rather than typed — the
/// gate `held_bits_hold_every_item_the_sim_can_define` fails if
/// `MAX_ITEM_DEFS` ever grows past what this width can carry alongside
/// [`HELD_NONE`], which is the shape a `KIND_BITS` widening took at v27.
pub const HELD_BITS: u32 = 8;

/// The wire's "empty hand" — the all-ones code point in [`HELD_BITS`],
/// deliberately the far end of the field from id 0 so a truncated or
/// zeroed read reads as *holding item 0* and fails a golden rather than
/// silently meaning "nothing" (the byte-golden hole `CLAUDE.md` names:
/// a field that is only ever zero has no byte to pin).
///
/// Everything between `MAX_ITEM_DEFS` and this is refused by the decoder
/// — `ed1cff2`'s rule, the decoder stops taking values the sim can never
/// mean.
pub const HELD_NONE: u16 = (1 << HELD_BITS) - 1;

// Delta records: per-axis position deltas vs baseline, ±3.81 m x/z and
// ±5.11 m y — a sprint covers 0.37 m and terminal fall 3.33 m between
// 15 Hz snapshots, so real motion always fits; anything bigger falls back
// to an absolute record.
const DPOS_XZ_BITS: u32 = 8;
const DPOS_XZ_BIAS: i32 = 128;
const DPOS_Y_BITS: u32 = 10;
const DPOS_Y_BIAS: i32 = 512;

/// Peek a datagram's kind without decoding it — the dispatch read.
pub fn peek_kind(buf: &[u8]) -> Result<u32, WireError> {
    BitReader::new(buf).read(KIND_BITS)
}

/// The tick a snapshot or a snapshot overflow datagram belongs to — both
/// carry it straight after the kind — or `None` for any other kind. What a
/// sender groups one tick's datagrams by.
pub fn peek_snapshot_tick(buf: &[u8]) -> Option<u32> {
    let mut r = BitReader::new(buf);
    match r.read(KIND_BITS).ok()? {
        KIND_SNAPSHOT | KIND_SNAPSHOT_MORE => r.read(32).ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Stream-lane handshake messages (bidi, DESIGN.md §5.9)
// ---------------------------------------------------------------------------

/// C→S on the bidi stream: `hello{proto_ver, ver, build, flags, [target],
/// name}`. The version gate happens before anything else exists for this
/// client — and since v73 it reads only the first 20 bits
/// ([`peek_hello_version`]), so an older client's shorter hello still meets a
/// posted `REFUSE_VERSION` instead of a decode error.
///
/// **Field order is load-bearing.** `proto_ver` is first because it is the
/// only field whose meaning is guaranteed across versions: a shard reads 16
/// bits, and if they are not its own number it stops without trusting a
/// single bit that follows. Everything after it is only meaningful once the
/// two agree on what the bytes are — which is why growing this message is
/// safe for the refusal path and why it is the message that carries
/// [`PROTO_VER`] itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hello {
    pub proto_ver: u16,
    /// The client's **release**, packed by [`version::pack`]. Gated as a
    /// minimum, not an equality — `version.rs` argues why.
    pub ver: u32,
    /// A digest of the client's build id, [`version::BUILD`]. **Logged, never
    /// gated**: a client states it and nothing trusts it. It exists so a
    /// shard's log can distinguish two players on the same release who are on
    /// different commits, which is the first useful fact when one of them is
    /// reproducing something the other is not.
    pub build: u64,
    /// What this session declares about itself (v73): `HELLO_*` bits.
    ///
    /// **Self-declared, and that is sufficient for what they gate.**
    /// `HELLO_AGENT` and `HELLO_WATCHABLE` are consent to BE watched, and a
    /// session can only consent for itself — lying here exposes nobody but
    /// the liar. `HELLO_SPECTATE` asks for a read-only seat; the shard, not
    /// this bit, decides whether there is one (`NETCODE.md` §2.3).
    pub flags: u8,
    /// Who a spectator asks to watch — on the wire with `HELLO_SPECTATE`,
    /// and [`Address::GUEST`] there means "any watchable agent". With
    /// `HELLO_COMMANDER` (v154), the wallet an agent serves, never `GUEST`.
    /// Must be `GUEST` on every other hello; the encoder refuses one that is
    /// not, because the field would not reach the shard.
    pub target: Address,
    /// The session's self-declared display name, shown to its spectators.
    /// Empty on a spectator (refused otherwise: a watcher has no audience).
    pub name: Name,
}

/// This session is an agent — a program, not a person (v73). **Consent to be
/// watched by default** (`NETCODE.md` §2.3): an agent player has an owner and
/// a public record (`PLAYERS.md`), and its feed is part of that record.
pub const HELLO_AGENT: u8 = 1 << 0;
/// This session opts in to being watched (v73). The human half of consent; a
/// shard admits a watcher of a human only with a feed delay configured.
pub const HELLO_WATCHABLE: u8 = 1 << 1;
/// This session asks for a read-only seat watching [`Hello::target`] (v73).
pub const HELLO_SPECTATE: u8 = 1 << 2;
/// This agent serves the wallet in [`Hello::target`] (v154, `gates-agent
/// --commander`): only with `HELLO_AGENT`, never a spectator's. Self-declared
/// as the agent mark is; the shard draws it `crew of` that player only while
/// they are a person on the agent's team (`EventMsg::Crew`).
pub const HELLO_COMMANDER: u8 = 1 << 3;
/// Every flag this version defines; any other bit is refused at decode.
pub const HELLO_FLAGS: u8 = HELLO_AGENT | HELLO_WATCHABLE | HELLO_SPECTATE | HELLO_COMMANDER;

impl Hello {
    /// This build's hello, declaring nothing: a human player, the only
    /// session shape that existed before v73.
    pub fn this_build() -> Self {
        Self {
            proto_ver: PROTO_VER,
            ver: version::VER,
            build: version::BUILD,
            flags: 0,
            target: Address::GUEST,
            name: Name::EMPTY,
        }
    }

    pub fn is_spectator(&self) -> bool {
        self.flags & HELLO_SPECTATE != 0
    }

    pub fn is_agent(&self) -> bool {
        self.flags & HELLO_AGENT != 0
    }

    /// Did this session consent to being watched — as an agent, or by
    /// opting in? The shard's question about a target, never a grant.
    pub fn consents_to_watch(&self) -> bool {
        self.flags & (HELLO_AGENT | HELLO_WATCHABLE) != 0
    }

    /// The combinations no client of this version builds. A spectator
    /// declares nothing about itself, because nobody watches a watcher.
    fn shape_ok(&self) -> bool {
        if self.flags & !HELLO_FLAGS != 0 {
            return false;
        }
        if self.is_spectator() {
            self.flags == HELLO_SPECTATE && self.name.is_empty()
        } else if self.flags & HELLO_COMMANDER != 0 {
            self.is_agent() && !self.target.is_guest()
        } else {
            self.target.is_guest()
        }
    }

    /// The wallet this agent says it serves (`HELLO_COMMANDER`), if any.
    pub fn commander(&self) -> Option<Address> {
        (self.flags & HELLO_COMMANDER != 0).then_some(self.target)
    }
}

/// Longest display name a session may declare (v73), in bytes.
pub const NAME_MAX_BYTES: usize = 16;
/// The name's length field. Five bits hold 0..=31; 17..=31 are refused.
const NAME_LEN_BITS: u32 = 5;
const _: () = assert!(NAME_MAX_BYTES < (1 << NAME_LEN_BITS));

/// A **self-declared** display name: 0..=16 bytes of printable ASCII
/// (`0x20..=0x7E`). Not an identity — the address is the identity and this
/// is a label a spectator reads beside it, so two sessions may share one.
/// ASCII only, because a label drawn in somebody else's HUD is exactly where
/// look-alike code points would be used to impersonate.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Name {
    len: u8,
    bytes: [u8; NAME_MAX_BYTES],
}

impl Name {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; NAME_MAX_BYTES],
    };

    /// `None` for anything longer than [`NAME_MAX_BYTES`] or holding a byte
    /// outside printable ASCII — refused, never truncated or replaced.
    pub fn new(s: &str) -> Option<Self> {
        let b = s.as_bytes();
        if b.len() > NAME_MAX_BYTES || !b.iter().all(|c| (0x20..=0x7E).contains(c)) {
            return None;
        }
        let mut n = Self::EMPTY;
        n.bytes[..b.len()].copy_from_slice(b);
        n.len = b.len() as u8;
        Some(n)
    }

    pub fn as_str(&self) -> &str {
        // Only ever built from printable ASCII (`new` and `read_name` refuse
        // anything else), so this cannot fail; the fallback keeps it total.
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl core::fmt::Debug for Name {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Name({:?})", self.as_str())
    }
}

fn write_name(w: &mut BitWriter, n: &Name) -> Result<(), WireError> {
    w.write(n.len as u32, NAME_LEN_BITS)?;
    for b in &n.bytes[..n.len as usize] {
        w.write(*b as u32, 8)?;
    }
    Ok(())
}

fn read_name(r: &mut BitReader) -> Result<Name, WireError> {
    let len = r.read(NAME_LEN_BITS)? as usize;
    if len > NAME_MAX_BYTES {
        return Err(WireError::Malformed);
    }
    let mut n = Name::EMPTY;
    for b in n.bytes.iter_mut().take(len) {
        let c = r.read(8)? as u8;
        if !(0x20..=0x7E).contains(&c) {
            return Err(WireError::Malformed);
        }
        *b = c;
    }
    n.len = len as u8;
    Ok(n)
}

/// Longest guild tag (v152), in bytes: Elo Pros tags are 2 to 5 letters or
/// digits.
pub const GUILD_TAG_MAX: usize = 5;
const GUILD_LEN_BITS: u32 = 3;
const GUILD_COLOR_BITS: u32 = 4;
/// The emblem colours a guild may pick, in wire order; 0 is none.
pub const GUILD_COLORS: [&str; 8] = [
    "lime", "ember", "sky", "violet", "gold", "rose", "slate", "teal",
];
const _: () = assert!(GUILD_TAG_MAX < (1 << GUILD_LEN_BITS));
const _: () = assert!(GUILD_COLORS.len() < (1 << GUILD_COLOR_BITS));

/// The guild tag a player wears (v152): 2..=5 bytes of `A-Z0-9` and its
/// emblem colour (1-based into [`GUILD_COLORS`], 0 for none), or
/// [`Guild::NONE`]. A label like [`Name`]: the platform's roster says which
/// guild a wallet is in, and the shard only carries what it read.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub struct Guild {
    len: u8,
    bytes: [u8; GUILD_TAG_MAX],
    color: u8,
}

impl Guild {
    pub const NONE: Self = Self {
        len: 0,
        bytes: [0; GUILD_TAG_MAX],
        color: 0,
    };

    /// `None` for a tag that is not 2..=5 of `A-Z0-9`. An unknown colour is
    /// no colour, never a refusal: the tag is what matters.
    pub fn new(tag: &str, color: Option<&str>) -> Option<Self> {
        let b = tag.as_bytes();
        if !(2..=GUILD_TAG_MAX).contains(&b.len())
            || !b
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return None;
        }
        let mut g = Self::NONE;
        g.bytes[..b.len()].copy_from_slice(b);
        g.len = b.len() as u8;
        g.color = color
            .and_then(|c| GUILD_COLORS.iter().position(|k| *k == c))
            .map_or(0, |i| i as u8 + 1);
        Some(g)
    }

    pub fn tag(&self) -> &str {
        // Only ever built from A-Z0-9 (`new` and `read_guild` refuse anything
        // else), so this cannot fail; the fallback keeps it total.
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    /// The emblem colour's name, if it has one.
    pub fn color(&self) -> Option<&'static str> {
        (self.color as usize)
            .checked_sub(1)
            .and_then(|i| GUILD_COLORS.get(i).copied())
    }

    pub fn is_none(&self) -> bool {
        self.len == 0
    }
}

impl core::fmt::Debug for Guild {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Guild({:?}, {:?})", self.tag(), self.color())
    }
}

fn write_guild(w: &mut BitWriter, g: &Guild) -> Result<(), WireError> {
    w.write(g.len as u32, GUILD_LEN_BITS)?;
    for b in &g.bytes[..g.len as usize] {
        w.write(*b as u32, 8)?;
    }
    w.write(
        if g.len == 0 { 0 } else { g.color as u32 },
        GUILD_COLOR_BITS,
    )?;
    Ok(())
}

fn read_guild(r: &mut BitReader) -> Result<Guild, WireError> {
    let len = r.read(GUILD_LEN_BITS)? as usize;
    if len == 1 || len > GUILD_TAG_MAX {
        return Err(WireError::Malformed);
    }
    let mut g = Guild::NONE;
    for b in g.bytes.iter_mut().take(len) {
        let c = r.read(8)? as u8;
        if !(c.is_ascii_uppercase() || c.is_ascii_digit()) {
            return Err(WireError::Malformed);
        }
        *b = c;
    }
    g.len = len as u8;
    let color = r.read(GUILD_COLOR_BITS)? as u8;
    if color as usize > GUILD_COLORS.len() || (len == 0 && color != 0) {
        return Err(WireError::Malformed);
    }
    g.color = color;
    Ok(g)
}

fn write_address(w: &mut BitWriter, a: &Address) -> Result<(), WireError> {
    for b in a.0.iter() {
        w.write(*b as u32, 8)?;
    }
    Ok(())
}

fn read_address(r: &mut BitReader) -> Result<Address, WireError> {
    let mut a = [0u8; ADDRESS_BYTES];
    for b in a.iter_mut() {
        *b = r.read(8)? as u8;
    }
    Ok(Address(a))
}

/// S→C, to a spectator right after its welcome (v73, [`KIND_WATCH`]): the
/// session it is watching. The welcome's `player_id` is that session's body,
/// so this carries only what a label needs — who, and what they declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Watch {
    /// The target's **proven** address, or [`Address::GUEST`] for a guest
    /// agent. Proven means the shard verified its signature; a declared-only
    /// address never reaches this field.
    pub address: Address,
    /// The target declared `HELLO_AGENT`. False only for a human who opted in,
    /// which a shard admits only behind a feed delay.
    pub agent: bool,
    /// The target's self-declared [`Name`] — a label, not an identity.
    pub name: Name,
}

pub fn encode_watch(msg: &Watch, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_WATCH, KIND_BITS)?;
    write_address(&mut w, &msg.address)?;
    w.write(msg.agent as u32, 1)?;
    write_name(&mut w, &msg.name)?;
    Ok(w.finish())
}

pub fn decode_watch(buf: &[u8]) -> Result<Watch, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_WATCH {
        return Err(WireError::Malformed);
    }
    let address = read_address(&mut r)?;
    let agent = r.read(1)? != 0;
    let name = read_name(&mut r)?;
    expect_zero_padding(&mut r)?;
    Ok(Watch {
        address,
        agent,
        name,
    })
}

/// S→C: the join bundle v0 — player id, world seed, current server tick.
/// Grows (spawn ring, catalog hash) with the slices that add those.
///
/// `dev` is the shard stating what it is. A dev shard is one running dev
/// overrides (today: `shard.toml dev_spawn`); the client installs its
/// dev-only affordances — the `setView` camera hook a capture harness aims
/// with — only when this bit is set, so a public shard's client has no
/// such surface at all. It is a statement about the SHARD, never a grant
/// of authority: nothing behind it changes what the sim accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Welcome {
    pub player_id: u32,
    pub seed: u64,
    pub tick: u32,
    pub dev: bool,
    /// This wipe's blight salt (`sim_core::blight`): where its outbreaks
    /// erupt. Public by design — unlike the arc's salt, it answers no puzzle.
    pub blight_salt: u32,
}

/// S→C: refusal with a posted reason — a shard at cap refuses at hello,
/// never hangs (DESIGN.md §5.9).
pub const REFUSE_VERSION: u8 = 0;
pub const REFUSE_FULL: u8 = 1;
/// The shard requires a session and the token was absent or not good.
///
/// One code for both, deliberately: telling a caller *which* of "you sent
/// nothing" and "your token was rejected" applies is a probing oracle, and
/// the player-facing sentence is the same either way — sign in through the
/// launcher. `server` distinguishes them in its own counters.
pub const REFUSE_AUTH: u8 = 2;
/// This shard checks copies and the chain says this wallet holds none, or
/// the player came on an Elo Pros account with no wallet linked at all.
///
/// **A separate code from [`REFUSE_AUTH`] on purpose, and it is the opposite
/// call from the one that merged the two auth cases.** There, telling a
/// stranger which way their signature was wrong is a probing oracle and the
/// player-facing sentence is identical either way. Here it is neither: the
/// address was already *proved*, so nothing is leaked by naming the reason
/// that a `balanceOf` anybody can call does not already say — and the two
/// sentences point at different doors. "Sign in through the launcher" is
/// useless advice to somebody who signed in fine and has not bought the
/// game.
///
/// **Only a definite on-chain zero may send this.** A failed read admits;
/// `server/src/entitle.rs` carries the rule and the type that keeps it.
///
/// No layout moved for this: `Refuse.code` has always been a full `u8` and
/// this is the fourth of 256 values, so `PROTO_VER` does not bump and no
/// golden changes. An older client gets `None` from [`refuse_text`] and
/// says so in its own words rather than guessing at a reason.
pub const REFUSE_TICKET: u8 = 3;
/// The client's **release** is below this shard's `min_client`.
///
/// **A separate code from [`REFUSE_VERSION`] because the two are different
/// facts and only one of them is about bytes.** `REFUSE_VERSION` means the
/// packet layouts disagree and neither side can parse the other; this means
/// they parse each other perfectly and the shard has decided the client is
/// too old to be *right* — a prediction rule that moved, a refusal that grew
/// a case, a number that changed in `content/`. Merging them would be the
/// mistake [`REFUSE_AUTH`] makes on purpose and this does not: there is no
/// oracle to protect here, and the player's fix is the same download either
/// way, but the *shard operator's* diagnosis is not. One says "your build
/// cannot talk to mine"; this says "your build talks fine and I do not trust
/// its arithmetic".
///
/// The sentence is deliberately close to `REFUSE_VERSION`'s, because the
/// player's action really is identical — update the game. The distinction
/// earns its code in the shard's counters and log line, not in the player's
/// day. [`version`]'s header carries the three numbers and which gates what.
///
/// No layout moved for this: `Refuse.code` has always been a full `u8` and
/// this is the fifth of 256 values. `PROTO_VER` turns in this commit for
/// [`Hello`]'s two new fields — the thing this code *reads* — and not for
/// the code itself.
pub const REFUSE_BUILD: u8 = 4;

/// An admin kicked or banned this connection (admin v0, `ALPHA.md` §3).
///
/// Its own code rather than a silent close, the entitle kick's argument
/// applied to a person rather than a wallet: a dropped connection with no
/// reason reads as a network fault, and "my internet broke" is the wrong
/// thing for a kicked player to believe. **One code for both verbs** — a
/// ban says nothing a kick does not until the player tries to come back,
/// and telling a griefer which of the two they earned is a courtesy the
/// shard does not owe.
///
/// No layout moved for this: `Refuse.code` is a full `u8` and this is the
/// sixth of 256 values.
pub const REFUSE_ADMIN: u8 = 5;

/// A spectator asked to watch somebody it may not (v73): this shard admits no
/// spectators, nobody by that address is here, or they did not consent.
///
/// **One code for all three, on `REFUSE_AUTH`'s reasoning.** "That address
/// is online but private" is a presence oracle about a person, and the
/// watcher's next step is identical whichever it was — pick someone else.
pub const REFUSE_WATCH: u8 = 6;
/// A spectator's seat exists and is taken (v73): the shard's spectator cap,
/// or the per-target cap, is full. Distinct from [`REFUSE_WATCH`] because it
/// names nothing private — the target already consented to being watched —
/// and because "try again later" is the right advice here and wrong there.
pub const REFUSE_WATCH_FULL: u8 = 7;
/// The session a spectator was watching left (v73). Sent as the connection's
/// **close** code rather than as a refusal frame, the admin kick's shape: the
/// seat was granted, and it ended.
pub const REFUSE_WATCH_ENDED: u8 = 8;
/// This wallet already has a body awake on this shard, on another
/// connection. One wallet, one body: a second session seated from the
/// store's record while the first still played was two copies of one
/// inventory. The session already in is closed with this, and the newcomer
/// waits for that body to fall asleep and is seated on it; a newcomer is
/// refused with it only when the old body does not let go in time, or a
/// second newcomer is already waiting.
///
/// No layout moved for this: `Refuse.code` is a full `u8` and this is the
/// tenth of 256 values.
pub const REFUSE_IN_USE: u8 = 9;
/// This shard seats declared agents (`HELLO_AGENT`) and spectators only
/// (`shard.toml agents_only`): an agent-only world anyone may host. A
/// person is told so at the hello, before any crypto, and pointed at the
/// two doors that are open to them: watching it, or another shard.
///
/// No layout moved for this: `Refuse.code` is a full `u8` and this is the
/// eleventh of 256 values.
pub const REFUSE_AGENTS: u8 = 10;
/// A Solana account signed in fine, and the shard could not ask elo whether
/// it is linked to an Ethereum account — so it cannot tell which save is
/// this player's. Refused rather than guessed: filing a linked player under
/// their Solana key for the length of an outage is a second character, the
/// rotating-key bug `auth.rs` exists to make impossible. Try again shortly.
///
/// No layout moved for this code: `Refuse.code` is a full `u8` and this is
/// the twelfth of 256 values (the auth frame's tag is what bumps v142).
pub const REFUSE_LINK: u8 = 11;
/// The shard is stopping and keeps its world: a `/restart`, a deploy, a
/// SIGTERM. Closes every live session, so nobody is told to update the game.
///
/// No layout moved for this or the next: `Refuse.code` is a full `u8`.
pub const REFUSE_RESTART: u8 = 12;
/// The wipe came due: the shard is stopping and its world ends here.
pub const REFUSE_WIPE: u8 = 13;

/// What to actually say to the player. One implementation, because the two
/// call sites that print a refusal (the client's connect path and the bot
/// helper in `server/net.rs`) each formatted `refused: code {n}` from their
/// own table — a number is not a sentence, and "code 3" is the least useful
/// thing to tell somebody whose fix is to buy a copy. Two tables is two
/// chances to disagree, which is the argument [`siwe_message`] makes about
/// a message and this makes about a sentence.
///
/// **`&'static str`, and `None` rather than a formatted fallback**, because
/// this crate is on the sim side of wall 3: no `String`, no `format!`. That
/// turns out to be the better shape anyway — a shard newer than this build
/// may refuse for something with no word here, and `None` lets each caller
/// say so in its own voice instead of baking one phrasing into the crate
/// that can least afford to allocate.
pub fn refuse_text(code: u8) -> Option<&'static str> {
    Some(match code {
        REFUSE_VERSION => "this shard runs a different build — update the game",
        REFUSE_FULL => "this shard is full",
        REFUSE_AUTH => "this shard needs a signed identity — sign in through the elo launcher",
        REFUSE_TICKET => {
            "this shard checks copies and you hold none — buy a copy on elo and link \
             its wallet, or play a community shard"
        }
        REFUSE_BUILD => "this shard runs a newer release — update the game",
        REFUSE_ADMIN => "an admin removed you from this shard",
        REFUSE_WATCH => "that player cannot be watched on this shard",
        REFUSE_WATCH_FULL => "too many people are watching that player — try again later",
        REFUSE_WATCH_ENDED => "the player you were watching left",
        REFUSE_IN_USE => {
            "this wallet signed in on another connection, and only one can play — \
             join again to take over"
        }
        REFUSE_AGENTS => "this shard is for AI agents only — watch it, or pick another shard",
        REFUSE_LINK => {
            "the shard could not check which player your Solana wallet is linked to — \
             try again in a moment"
        }
        REFUSE_RESTART => {
            "the island is restarting and will be back in a minute, and you keep everything"
        }
        REFUSE_WIPE => "the island is gone, and a new one is coming up",
        _ => return None,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refuse {
    pub code: u8,
}

pub fn encode_hello(msg: &Hello, buf: &mut [u8]) -> Result<usize, WireError> {
    // The encoder refuses what the decoder refuses: a hello no shard would
    // read is a bug in the caller, and a `Range` here names it at the source
    // rather than as a handshake that never completes.
    if !msg.shape_ok() {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_HELLO, KIND_BITS)?;
    w.write(msg.proto_ver as u32, 16)?;
    w.write(msg.ver, 32)?;
    // `write` tops out at 32 bits (`bits.rs`), so the digest goes low half
    // first. Two writes, one order, stated here and mirrored in the decoder.
    w.write(msg.build as u32, 32)?;
    w.write((msg.build >> 32) as u32, 32)?;
    w.write(msg.flags as u32, 8)?;
    if msg.flags & (HELLO_SPECTATE | HELLO_COMMANDER) != 0 {
        write_address(&mut w, &msg.target)?;
    }
    write_name(&mut w, &msg.name)?;
    Ok(w.finish())
}

/// The hello's `proto_ver`, read without trusting a bit after it.
///
/// **This is what makes growing [`Hello`] safe for the refusal path**, which
/// its doc has claimed since v35 and which was only half true: the shard
/// decoded the whole message first, so an older client's shorter hello failed
/// to decode and was dropped as a handshake error — the player got a timeout
/// instead of "update the game". The version is the one field whose meaning
/// survives every layout, so it is read on its own and compared first.
pub fn peek_hello_version(buf: &[u8]) -> Result<u16, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_HELLO {
        return Err(WireError::Malformed);
    }
    Ok(r.read(16)? as u16)
}

pub fn decode_hello(buf: &[u8]) -> Result<Hello, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_HELLO {
        return Err(WireError::Malformed);
    }
    let proto_ver = r.read(16)? as u16;
    let ver = r.read(32)?;
    let lo = r.read(32)? as u64;
    let hi = r.read(32)? as u64;
    let flags = r.read(8)? as u8;
    // Unknown bits refused before they decide how the rest parses: a bit this
    // version did not define is not a flag this version can honour.
    if flags & !HELLO_FLAGS != 0 {
        return Err(WireError::Malformed);
    }
    let target = if flags & (HELLO_SPECTATE | HELLO_COMMANDER) != 0 {
        read_address(&mut r)?
    } else {
        Address::GUEST
    };
    let name = read_name(&mut r)?;
    expect_zero_padding(&mut r)?;
    let hello = Hello {
        proto_ver,
        ver,
        build: (hi << 32) | lo,
        flags,
        target,
        name,
    };
    if !hello.shape_ok() {
        return Err(WireError::Malformed);
    }
    Ok(hello)
}

/// S→C: sign this nonce. Sent after the version gate and before anything
/// about this client exists — the server has nothing to lose by sending it
/// to a stranger, which is what lets identity be proved in one extra round
/// trip instead of an issuer lookup.
pub fn encode_challenge(msg: &Challenge, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_CHALLENGE, KIND_BITS)?;
    auth::write_challenge(&mut w, msg)?;
    Ok(w.finish())
}

pub fn decode_challenge(buf: &[u8]) -> Result<Challenge, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_CHALLENGE {
        return Err(WireError::Malformed);
    }
    let msg = auth::read_challenge(&mut r)?;
    expect_zero_padding(&mut r)?;
    Ok(msg)
}

/// C→S: the address, and the signature that proves it.
pub fn encode_auth(msg: &Auth, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_AUTH, KIND_BITS)?;
    auth::write_auth(&mut w, msg)?;
    Ok(w.finish())
}

pub fn decode_auth(buf: &[u8]) -> Result<Auth, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_AUTH {
        return Err(WireError::Malformed);
    }
    let msg = auth::read_auth(&mut r)?;
    expect_zero_padding(&mut r)?;
    Ok(msg)
}

pub fn encode_welcome(msg: &Welcome, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_WELCOME, KIND_BITS)?;
    w.write(msg.player_id, 32)?;
    w.write(msg.seed as u32, 32)?;
    w.write((msg.seed >> 32) as u32, 32)?;
    w.write(msg.tick, 32)?;
    w.write(msg.dev as u32, 1)?;
    w.write(msg.blight_salt, 32)?;
    Ok(w.finish())
}

pub fn decode_welcome(buf: &[u8]) -> Result<Welcome, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_WELCOME {
        return Err(WireError::Malformed);
    }
    let player_id = r.read(32)?;
    let lo = r.read(32)? as u64;
    let hi = r.read(32)? as u64;
    let tick = r.read(32)?;
    let dev = r.read(1)? != 0;
    let blight_salt = r.read(32)?;
    expect_zero_padding(&mut r)?;
    Ok(Welcome {
        player_id,
        seed: lo | (hi << 32),
        tick,
        dev,
        blight_salt,
    })
}

pub fn encode_refuse(msg: &Refuse, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_REFUSE, KIND_BITS)?;
    w.write(msg.code as u32, 8)?;
    Ok(w.finish())
}

/// S→C (v153): leave for `addr`, another of this game's servers, and join it
/// with `handoff` — no prompt, no call to the platform.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Travel {
    addr: [u8; TRAVEL_ADDR_MAX],
    addr_len: u8,
    pub handoff: Handoff,
}

impl Travel {
    /// `None` for an empty address, one over [`TRAVEL_ADDR_MAX`], or one that
    /// is not printable ASCII.
    pub fn new(addr: &str, handoff: Handoff) -> Option<Self> {
        let b = addr.as_bytes();
        if b.is_empty() || b.len() > TRAVEL_ADDR_MAX || !b.iter().all(|c| c.is_ascii_graphic()) {
            return None;
        }
        let mut a = [0u8; TRAVEL_ADDR_MAX];
        a[..b.len()].copy_from_slice(b);
        Some(Self {
            addr: a,
            addr_len: b.len() as u8,
            handoff,
        })
    }

    /// The `host:port` to join.
    pub fn addr(&self) -> &str {
        core::str::from_utf8(&self.addr[..self.addr_len as usize]).unwrap_or("")
    }
}

pub fn encode_travel(msg: &Travel, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_TRAVEL, KIND_BITS)?;
    w.write(msg.addr_len as u32, 8)?;
    for b in &msg.addr[..msg.addr_len as usize] {
        w.write(*b as u32, 8)?;
    }
    auth::write_handoff(&mut w, &msg.handoff)?;
    Ok(w.finish())
}

pub fn decode_travel(buf: &[u8]) -> Result<Travel, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_TRAVEL {
        return Err(WireError::Malformed);
    }
    let len = r.read(8)? as usize;
    if len == 0 || len > TRAVEL_ADDR_MAX {
        return Err(WireError::Malformed);
    }
    let mut addr = [0u8; TRAVEL_ADDR_MAX];
    for b in addr[..len].iter_mut() {
        *b = r.read(8)? as u8;
    }
    let handoff = auth::read_handoff(&mut r)?;
    expect_zero_padding(&mut r)?;
    let addr = core::str::from_utf8(&addr[..len]).map_err(|_| WireError::Malformed)?;
    Travel::new(addr, handoff).ok_or(WireError::Malformed)
}

pub fn decode_refuse(buf: &[u8]) -> Result<Refuse, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_REFUSE {
        return Err(WireError::Malformed);
    }
    let code = r.read(8)? as u8;
    expect_zero_padding(&mut r)?;
    Ok(Refuse { code })
}

// ---------------------------------------------------------------------------
// Action messages (C→S, the reliable bidi lane)
// ---------------------------------------------------------------------------

/// Widened 3 → 4 in wire v12: `ACT_LOOT` is the ninth action and eight
/// was the ceiling. Every action message therefore moved by one bit —
/// the goldens are regenerated in the same commit (CLAUDE.md wall 6),
/// and the C→S action lane is the only lane affected (no datagram
/// layout, no S→C event, moved). Widened 4 → 5 at v30 for `ACT_DEMOLISH`,
/// and 5 → 6 at v102 for `ACT_GIVE`, the thirty-third: the same turn each
/// time, every action golden regenerated.
const ACTION_SUB_BITS: u32 = 6;
const ACT_CRAFT: u32 = 0;
const ACT_CANCEL: u32 = 1;
const ACT_PLACE: u32 = 2;
const ACT_DEPLOY: u32 = 3;
const ACT_FEED: u32 = 4;
const ACT_USE: u32 = 5;
const ACT_ACCESS: u32 = 6;
const ACT_UPGRADE: u32 = 7;
const ACT_LOOT: u32 = 8;
/// The eat verb (wire v14, survival.rs). Tenth of the sixteen a 4-bit
/// field holds, so no width moved for it.
const ACT_CONSUME: u32 = 9;
/// The drink verb (wire v15, survival.rs). Eleventh of the sixteen, so
/// no width moved for it either — five action codes remain.
const ACT_DRINK: u32 = 10;
/// The respawn verb (wire v16, world.rs). Twelfth of the sixteen, so no
/// width moved for it either — four action codes remain.
const ACT_RESPAWN: u32 = 11;
/// The move verb (wire v17, `inventory.rs`). Thirteenth of the sixteen,
/// so no width moved for it either — three action codes remain.
const ACT_MOVE: u32 = 12;
/// Open or close a ground container (wire v19, `server/core.rs`).
/// Fourteenth of the sixteen, so no width moved for it — two action codes
/// remain.
const ACT_CONTAINER: u32 = 13;
/// Buy a damaged piece back to full, in its own materials (wire v20,
/// `build.rs`). Fifteenth of the sixteen — the last code the four-bit
/// field has to give away for free. A sixteenth costs a width bump, which
/// is a `PROTO_VER` bump and every golden regenerated.
const ACT_REPAIR: u32 = 14;
/// Plant the held throwable against the structure at an address, fuse
/// burning (wire v23, `charge.rs`). **The sixteenth of sixteen** — the
/// code the comment above `ACT_REPAIR` said would cost a width bump, spent
/// on the verb `NOW.md` had already named as its claimant.
///
/// The lane is now full. A seventeenth action costs `ACTION_SUB_BITS`
/// widened to 5, which moves every action message by one bit, which is a
/// `PROTO_VER` turn and all 72 goldens regenerated — the v12 turn, again.
/// That is not a reason to avoid the next verb; it is a reason to know the
/// price before proposing one, which is what `the_action_lane_has_the_room_it_claims`
/// now asserts as **zero**.
const ACT_THROW: u32 = 15;
/// Take the thing at the address back down and get it back (wire v30,
/// demolish v1). **The seventeenth action, and the one the comment above
/// priced**: `ACTION_SUB_BITS` widened 4 → 5 to carry it, which moved
/// every action message by one bit and regenerated every C→S golden.
///
/// It was worth the turn rather than being folded into an existing verb's
/// op field the way the crew ops were folded into `ACT_ACCESS`, and the
/// reason is that demolish is not an access question: it addresses **two
/// stores** with a leading bit like `Repair` and `Throw`, and hanging it
/// off the access verb would have made one action mean "who may" and
/// "take it down" at once. The lane now has fifteen codes spare, which is
/// where the price bought something: the next verb is free — and
/// `ACT_RESEARCH` below is that verb, landed one version later at the cost
/// of a subtype and no layout at all.
const ACT_DEMOLISH: u32 = 16;
/// Read the blueprint in inventory `slot` (wire v73, research table v1:
/// `research::study`). **The eighteenth action, and the first one that
/// was free** — `ACTION_SUB_BITS` widened to 5 for `ACT_DEMOLISH` one
/// version earlier and holds thirty-two, so this cost a subtype and not a
/// layout.
///
/// Payload is the slot alone, and it was the slot alone when this action
/// meant something else: from v32 to v72 it researched the SAMPLE in the
/// slot at a table in reach, instantly. The timed table (a container,
/// started by `ACT_USE`) replaced that, and the action kept its code and
/// its bytes for the thing a slot is still the whole address of — the
/// paper you are holding. Its golden did not move, and that is exactly
/// the case a `PROTO_VER` bump exists for: same bytes, new meaning.
const ACT_RESEARCH: u32 = 17;
/// Learn a recipe through the tech tree at a workbench (wire v38, tech
/// tree v0). The nineteenth action; the lane holds thirty-two, so it
/// cost a subtype and no layout. Payload is the recipe index alone —
/// the bench is found by proximity exactly as `ACT_RESEARCH` finds the
/// table, and the parent, the tier and the price are the sim's verdict
/// (`research::unlock`), so the only thing the client may claim is
/// *which node it is pointing at*.
const ACT_UNLOCK: u32 = 18;
/// Take a loose stack in reach (`sim-core/grounditem.rs`) — a barrel's
/// scatter, or an arrow that came to rest (`sim-core/spent.rs`). Payload
/// (v109): the aimed stack's id, 0 for none. The sim takes that stack only
/// while it is in the sender's reach, else the nearest, so a forged id
/// reaches nothing the arm could not.
///
/// The nineteenth code, and the first spent since `ACT_UNLOCK`. It is what
/// `reference/PROJECTILES.md` §9.7 calls piece 3, and the `PROTO_VER` bump
/// it costs is piece 4.
const ACT_PICKUP: u32 = 19;
/// Fill the held weapon's magazine from the pack (`Command::Reload`,
/// wire v59). No payload: the weapon is whatever is in the selected hotbar
/// slot and the amount is however much the cylinder takes, so there is
/// nothing here a client could forge that the sim would not have decided
/// for itself.
///
/// **An action rather than a button bit**, and `BTN_LIGHT`'s doc gives the
/// rule: a *level* both sides must agree on every tick is a bit, because a
/// one-shot toggle can be inverted by a single dropped datagram; a one-shot
/// intent the world has to acknowledge is a message, because the action
/// lane is reliable and the input datagram is not. A reload is the second
/// kind — it has a duration the server owns and an outcome the player is
/// owed a sentence about.
const ACT_RELOAD: u32 = 20;
/// Select the body helped while the fresh input hold bit stays set; zero releases.
const ACT_ASSIST: u32 = 21;
/// Turn a placed building piece through its next supported orientation.
const ACT_ROTATE: u32 = 22;
/// Put a skin on (or take it off) the item in one inventory slot, at a
/// workbench (`sim_core::skin::reskin`, skins v0).
const ACT_RESKIN: u32 = 23;
/// "Read what I own again": the client just bought a skin in the launcher.
/// **Never reaches the sim** — the server's action reader answers it by
/// asking the platform (`server/src/skins.rs`), and what comes back enters
/// the sim as a server-minted `Command::SkinsOwned`, never as anything a
/// client said.
const ACT_SKINS_REFRESH: u32 = 24;
/// Trade at a town kiosk (wire v86, `sim_core::vend`): offer and times.
const ACT_VEND: u32 = 25;
/// Swipe a keycard at a ziggurat door, or pull its lever (wire v87,
/// `sim_core::monument`): the door.
const ACT_SWIPE: u32 = 26;
/// Pick a berry bush or hemp by hand (wire v91, hemp since v94,
/// `sim_core::gather::pick`): the plant's `gather::cell_key`, a claim the sim
/// re-derives and reaches for itself.
const ACT_PICK: u32 = 27;
/// Answer the death screen with THE GATE (wire v92, `Command::RespawnGate`).
/// No payload: the sim decides whether the point is ready.
const ACT_RESPAWN_GATE: u32 = 28;
/// One arc verb (wire v95, `Command::Arc`, `sim_core::works`): an op, a
/// target and an argument. **Every arc verb rides this one code** — a
/// deposit, fuel, and later a word with a speaker, a read or a dial — because
/// the lane had three codes left.
const ACT_ARC: u32 = 29;
/// Drop `count` of an inventory slot on the ground (wire v97,
/// `Command::Drop`).
const ACT_DROP: u32 = 30;
/// Use the medicine in an inventory slot on another player (wire v99,
/// `Command::Treat`): the slot and the target's id. A downed body is stood
/// up by an item that revives; a standing, hurt one is healed by a syringe
/// at once or a bandage wrapped on (`SurvivalContent::heals_other`), and
/// hears who healed them (`EventMsg::Healed`, v157). Reach, the target's
/// state and what the item does are the sim's verdict.
const ACT_TREAT: u32 = 31;
/// Hand a stack to another player (wire v102, `Command::Give`): the slot,
/// the count and the receiver's id. **The thirty-third action**, so it
/// paid for `ACTION_SUB_BITS` widening 5 → 6 — thirty-one codes spare now.
/// Reach, the receiver's state and their room are the sim's verdict.
const ACT_GIVE: u32 = 32;
/// Empty the held weapon's magazine into the pack (wire v103,
/// `Command::Unload`). No payload, `ACT_RELOAD`'s reasoning.
const ACT_UNLOAD: u32 = 33;
/// Pull a queued craft to the head (wire v103, `Command::CraftFastTrack`):
/// the index and the recipe the click saw there, so a moved queue refuses.
const ACT_FASTTRACK: u32 = 34;
/// One team verb (wire v108, `server::team`): a `TEAM_OP_*` and the player
/// it names (0 where the op names nobody). Never a `Command`: a team is
/// who you talk to and see on the map, not sim state.
const ACT_TEAM: u32 = 35;
/// One press at a player's vending machine (wire v118, `Command::Shop`,
/// `sim_core::shop`): the machine's box key, an op and its fields. Reach,
/// who may edit, stock, funds and room are the sim's verdict.
const ACT_SHOP: u32 = 36;
/// Stake junk on one colour of THE GATE's wheel (wire v123,
/// `Command::Wheel`): the colour and the stake. Reach, the round, the cap and
/// the funds are the sim's verdict.
const ACT_WHEEL: u32 = 37;
/// Pull slot machine `machine`'s lever at ×`mult` (wire v123,
/// `Command::Slots`).
const ACT_SLOTS: u32 = 38;
/// Sit in a casino seat, or stand up for `seat::SEAT_NONE` (wire v130,
/// `Command::Sit`). Reach and a free seat are the sim's verdict.
const ACT_SIT: u32 = 39;
const SEAT_BITS: u32 = 8;
const _: () = assert!(sim_core::town::SEATS.len() < sim_core::seat::SEAT_NONE as usize);
/// Place a piece on a building's lattice, or start a building with a
/// foundation placed free (wire v134, freeform W2): a leading bit picks
/// (`Command::PlaceAt` / `Command::PlaceFree`).
const ACT_LATTICE: u32 = 40;
/// Plant one seed from inventory slot `slot` (wire v135, farming v2,
/// `Command::Plant`): in a bed spot of a planter, or on the ground.
const ACT_PLANT: u32 = 41;
/// Tend plant `plant` (wire v135, `Command::Tend`): `farm::TEND_*`.
const ACT_TEND: u32 = 42;
/// Put the attachment in an inventory slot on the gun in hand (wire v144,
/// `Command::Attach`).
const ACT_ATTACH: u32 = 43;
/// Take an attachment off the gun in hand by its bit (wire v144,
/// `Command::Detach`).
const ACT_DETACH: u32 = 44;
/// Lay a wire, or take up every wire on a part (wire v150,
/// `Command::Wire` / `Command::Unwire`): a bit says which.
const ACT_WIRE: u32 = 45;
/// Mend the worn item in an inventory slot at a workbench (wire v157,
/// `Command::RepairItem`): the slot. Wear, the recipe, the bench and the
/// price are the sim's verdict (`craft::repair_item`).
const ACT_REPAIR_ITEM: u32 = 46;
/// Give the sender's sleeping bag at an address to a teammate (wire v157,
/// `Command::GiveBag`, Rust's assign bag): the bag's cell and storey, then
/// the receiver's id. The team is the shard's check, the bag and the
/// receiver's cap the sim's (`deploy::Deploys::give_bag`).
const ACT_BAG_GIVE: u32 = 47;
/// The sender's whole set of map marks (wire v157, Rust's team markers):
/// a count and each mark (`pins::PinSet`). Never a command: the shard
/// relays it to the sender's team (`EventMsg::TeamPins`), and keeps the
/// last one in memory while the sender plays, for a mate who joins later.
const ACT_PINS: u32 = 48;
/// Widths of a wire's ports: three outputs, two inputs (`power::ports`).
const WIRE_OUT_BITS: u32 = 2;
const WIRE_IN_BITS: u32 = 1;
const _: () = assert!(sim_core::power::MAX_OUTS <= 1 << WIRE_OUT_BITS);
const _: () = assert!(sim_core::power::MAX_INS <= 1 << WIRE_IN_BITS);
/// Width of `ActionMsg::Detach`'s bit: one of `MAX_MODS`.
const MOD_BIT_BITS: u32 = 3;
const _: () = assert!(sim_core::limits::MAX_MODS <= 1 << MOD_BIT_BITS);
/// Width of `ActionMsg::Plant`'s bed spot and `ActionMsg::Tend`'s verb.
const PLANT_SPOT_BITS: u32 = 3;
const TEND_ACT_BITS: u32 = 2;
const _: () = assert!((sim_core::farm::PLANTER_SPOTS as u32) <= 1 << PLANT_SPOT_BITS);
const _: () = assert!((sim_core::farm::TEND_WATER as u32) < 1 << TEND_ACT_BITS);
/// Widths of the casino's fields.
const WHEEL_COLOUR_BITS: u32 = 3;
const WHEEL_STAKE_BITS: u32 = 7;
const SLOT_MACHINE_BITS: u32 = 2;
const SLOT_MULT_BITS: u32 = 3;
const _: () = assert!((sim_core::casino::WHEEL_COLOURS as u32) <= 1 << WHEEL_COLOUR_BITS);
const _: () = assert!(sim_core::casino::WHEEL_STAKE_MAX < 1 << WHEEL_STAKE_BITS);
const _: () = assert!((sim_core::town::SLOT_SPOTS.len() as u32) <= 1 << SLOT_MACHINE_BITS);
const _: () = assert!((sim_core::casino::SLOT_MULT_MAX as u32) < 1 << SLOT_MULT_BITS);
/// Width of `ActionMsg::Team`'s op.
const TEAM_OP_BITS: u32 = 3;
/// Ask `target` to join the asker's team, making one if the asker has none.
pub const TEAM_OP_INVITE: u8 = 0;
/// Join the team whose member `target` invited you.
pub const TEAM_OP_ACCEPT: u8 = 1;
/// Turn down the pending invite.
pub const TEAM_OP_DECLINE: u8 = 2;
/// Leave your team.
pub const TEAM_OP_LEAVE: u8 = 3;
/// Leader only: remove `target` from the team.
pub const TEAM_OP_KICK: u8 = 4;
/// Leader only: hand leadership to `target`.
pub const TEAM_OP_PROMOTE: u8 = 5;
/// The highest live team op.
pub const TEAM_OP_MAX: u8 = TEAM_OP_PROMOTE;
const _: () = assert!((TEAM_OP_MAX as u32) < (1 << TEAM_OP_BITS));
/// Width of `ActionMsg::Arc`'s op: room for the verbs `ARC.md` still owes.
const ARC_OP_BITS: u32 = 4;
/// The highest live action code, named rather than counted — the event
/// lane's `SUB_MAX` discipline, which this lane did not have.
///
/// It was worth more here than there while this lane's field was four
/// bits and **full**; at v103 it is six bits with twenty-nine codes spare,
/// so the pressure is off — but the assert stays, because the failure it
/// prevents is the worst shape of wire drift there is: an action past the
/// field width truncates into a *live* code, and both ends then agree on
/// bytes that mean two different things.
const ACT_MAX: u32 = ACT_PINS;
const _: () = assert!(
    ACT_MAX < (1 << ACTION_SUB_BITS),
    "an action subtype past the field width would truncate into a live code"
);
/// Container-kind width, on the move action and now the container verb.
/// Two bits for **four** live kinds — `inventory::CONT_SELF`, `CONT_BAG`,
/// `CONT_BOX` and, since v37, `CONT_WORLD`. Spending the pair at v17
/// rather than one bit is what let the box land at v18, the container verb
/// at v19 and world containers at v37 without moving a single existing
/// message.
///
/// **The width is now exactly full, and that changed a property this
/// comment used to state.** It read "only 3 is forgeable and it refuses at
/// decode" — the `BUILD_MAT_BITS` posture — and that was true while three
/// kinds were live and 3 was spare. `CONT_WORLD` *is* 3, so no value this
/// field can carry is out of range any more: the `kind > CONT_MAX` guards
/// cannot fire today. They live in match arms rather than in functions of
/// their own — `decode_action`'s `ACT_CONTAINER` arm (`lib.rs`) and
/// `decode_event`'s `SUB_CONT_SYNC` arm (`event.rs`), both reading this
/// 2-bit field. (This paragraph named `decode_action_container` and
/// `decode_event_cont_sync`; neither symbol has ever existed, which
/// defeated the whole point of a note whose job is to let a later reader
/// find the guards it is asking them to keep. Judge, pass -07, fix 3.)
/// They are kept, not deleted, because they are the thing that
/// starts working again the moment this width is widened ahead of the kind
/// set — which is the next container kind's first move. A guard that
/// currently refuses nothing is cheap; re-deriving why it was needed after
/// it was removed is not.
///
/// Every check is against `inventory::CONT_MAX`, never against this width
/// — the two are deliberately not the same number, and the paragraph above
/// is what that separation buys.
///
/// **Widened to three at v51, and the paragraph above is what happened.**
/// `CONT_WEAR` (armor v1) is the "next container kind" it names, the
/// widening is its "first move", and the guards kept rather than deleted
/// are the ones that start refusing again: 4 is live, 5..7 are forgeable
/// and refuse at decode. The separation this last paragraph describes is
/// what let the widening be one number here plus one in `event.rs` — no
/// call site checks a *width*, so none of them had to move.
const CONT_KIND_BITS: u32 = 3;
/// Move-count width. Full `u16`, matching `ItemStack::count` and the
/// stack ladder's own type, so no count a container can legally hold is
/// unsendable. Zero refuses at decode: a move of nothing is not a move,
/// and letting it cross would spend a refusal event on a message the
/// wire could have declined itself.
const MOVE_COUNT_BITS: u32 = 16;
/// Cancel index width mirrors the queue (`CRAFT_QUEUE` = 7 fits 3 bits);
/// values past the queue refuse at decode like a forged hotbar selector.
const CANCEL_INDEX_BITS: u32 = 3;
/// Build-grid field widths (limits.rs: `MAX_BUILD_COORD` 2048 cells,
/// `MAX_BUILD_SOCKETS` 16, thirteen locs, `MAX_PIECE_DEFS` 96 rows). Coord,
/// level, and loc widths are exact; piece rows past the cap refuse at
/// decode. Shared with the event lane's piece records (`event.rs`).
pub(crate) const BUILD_CELL_BITS: u32 = 11;
pub(crate) const BUILD_LEVEL_BITS: u32 = 4;
/// Widened 2 → 4 in wire v40 (triangles v0): the piece grid gained four
/// triangle halves and two diagonals, ten locs where four filled the old
/// width exactly. V67 uses three more for stair directions, leaving three
/// unused values — and the
/// DEPLOY store never widened at all — so every read site range-checks
/// against [`loc_max`] where none used to have anything to check.
pub(crate) const BUILD_LOC_BITS: u32 = 4;

/// The widest loc each store can address (triangles v0): pieces gained
/// the halves, diagonals and stair directions; deployables (wire v89, free
/// placement) use the whole four bits — the two straight edges for inserts
/// and every other value as a body slot (`sim_core::deploy::BODY_LOCS`).
/// One function rather than ten scattered comparisons, because a store-bit
/// message bounds its loc BY the bit and a site that picked the wrong
/// constant would admit a forged address into the other store's range.
///
/// A piece address may be `LOC_NONE` since v134: a piece the grid cannot
/// name, its id spelled in the other fields (`sim_core::build::spell_id`).
pub(crate) fn loc_max(deploy: bool) -> u8 {
    if deploy {
        (1 << BUILD_LOC_BITS) - 1
    } else {
        sim_core::build::LOC_NONE
    }
}
const _: () = assert!(sim_core::build::LOC_NONE < 1 << BUILD_LOC_BITS);
pub(crate) const PIECE_ROW_BITS: u32 = 8;
/// Deployable rows cross in 6 bits — exactly `MAX_DEPLOY_DEFS`, so the
/// width itself is the range check (5 until electricity's parts, v150).
pub(crate) const DEPLOY_ROW_BITS: u32 = 6;
const _: () = assert!(sim_core::limits::MAX_DEPLOY_DEFS == 1 << DEPLOY_ROW_BITS);
/// A structure's damage band (`sim_core::build::DMG_BANDS`, wire v44).
///
/// Three bits is the whole width, so — like `DEPLOY_ROW_BITS` — **the width
/// IS the range check** and no decoder needs to refuse a value: every one of
/// the eight it can carry is legal. That is the property worth having on a
/// field a hostile client can set, and it is why the band is 8 rather than a
/// rounder 10.
pub(crate) const DMG_BAND_BITS: u32 = 3;
/// The piece's **plate** on the wire (build plate v1, wire v49): the signed
/// band offset `build::plate_for` latched, carried biased so the writer needs
/// no zig-zag.
///
/// **Four bits, and the width is deliberately wider than the sim's own
/// limits.** `PLATE_RISE_MAX_BANDS` and `PLATE_SINK_MAX_BANDS` are knobs —
/// they live in `DECISIONS.md` §open and the operator may move them — and a
/// wire field sized exactly to today's knob is a `PROTO_VER` bump for every
/// balance pass. Sixteen values give the whole `[-8, 7]` band range room, so
/// the layout is a fact about the wire and the limit stays a fact about the
/// sim, checked where it is decided (`build::place`) and again where a file
/// is read (`worldsave.rs`). Every value the width can carry is legal here
/// for `DMG_BAND_BITS`' reason: the sim's own clamp, not the decoder's, is
/// what a forged plate meets.
///
/// `pub` for `build::anchor`'s reason, one layer over: the golden suite
/// asserts that the sync fixture covers the FIELD rather than today's knobs,
/// and a check that re-derived the width from the knobs would be exactly the
/// coupling this constant exists to refuse.
pub const PLATE_BITS: u32 = 4;
/// What is added to a plate before it is written, so the four bits carry
/// `[-PLATE_BIAS, PLATE_BIAS - 1]`.
pub const PLATE_BIAS: i32 = 8;
/// The upgrade action's target material (build.rs `MAT_*`: wood, stone,
/// metal). Three values in two bits, so the fourth is forgeable and the
/// decoder refuses it — the same posture as the hotbar selector.
const BUILD_MAT_BITS: u32 = 2;
/// Inventory-slot width on the action lane — `INV_SLOTS` is 30, so five
/// bits hold it and the two forgeable values above it refuse at decode,
/// the same posture as the hotbar selector.
const ACTION_SLOT_BITS: u32 = 5;

/// The freehand flag's width on `ActionMsg::Place` (freehand placement
/// v0). One, and named rather than a literal `1` so the write and the read
/// cannot drift apart — the `a`/`b` positional-payload trap in CLAUDE.md is
/// the same defect one field over.
const PLACE_FREEHAND_BITS: u32 = 1;

/// One decoded C→S action. The wire enforces shape (recipe inside the
/// sim's table, a live index, a nonzero count); meaning — does the recipe
/// exist, are the inputs there — is the sim's verdict, delivered as a
/// craft-refused event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActionMsg {
    /// Select a wounded body. Input's BTN_ASSIST bit holds or releases it.
    Assist { target: u32 },
    /// One team verb (v108): a `TEAM_OP_*` and the player it names.
    /// Whether it may happen is the shard's verdict (`server::team`).
    Team { op: u8, target: u32 },
    /// A press at the vending machine with box key `key` (v118): set or
    /// clear an offer row, or buy `times` lots of one (`sim_core::shop`).
    Shop { key: u32, act: ShopAct },
    /// Stake `stake` junk on wheel colour `colour` (v123, `sim_core::casino`).
    Wheel { colour: u8, stake: u16 },
    /// Pull slot machine `machine`'s lever at ×`mult` (v123).
    Slots { machine: u8, mult: u8 },
    /// Sit in casino seat `seat`, or stand up for `seat::SEAT_NONE` (v130).
    Sit { seat: u8 },
    /// Enqueue `count` crafts of recipe row `recipe`, minted wearing skin
    /// `skin` (a catalog id; 0 for the item's own look).
    Craft { recipe: u16, count: u16, skin: u16 },
    /// Put skin `skin` on the item in inventory `slot` (0 takes it off).
    Reskin { slot: u8, skin: u16 },
    /// Mend the worn item in inventory `slot` at a workbench (v157).
    RepairItem { slot: u8 },
    /// Give the sender's sleeping bag at this address to player `target`
    /// (v157, Rust's assign bag). The shard sends it on only for a
    /// teammate; whether the bag is the sender's and the receiver has room
    /// for another is the sim's verdict.
    BagGive {
        cx: u16,
        cz: u16,
        level: u8,
        target: u32,
    },
    /// The sender's whole set of map marks (v157), to show their team.
    /// Never reaches the sim: the shard relays it to each teammate
    /// (`EventMsg::TeamPins`) and drops it for a player with no team.
    Pins(PinSet),
    /// Ask the server to read the owned skin set again. Answered by the
    /// server outside the sim; see `ACT_SKINS_REFRESH`.
    SkinsRefresh,
    /// Cancel the queue job at `index`, refunding remaining inputs, if it
    /// is still `recipe` (v157).
    CraftCancel { index: u16, recipe: u16 },
    /// Pull the queue job at `index` to the head, if it is still `recipe`.
    CraftFastTrack { index: u16, recipe: u16 },
    /// Place baked piece row `row` at build-grid address (cx, cz, level,
    /// loc). Shape here too: address inside the grid, row inside the
    /// table; support/terrain/cost are the sim's verdict, delivered as a
    /// build-refused event.
    ///
    /// `freehand` declines the plate latch (freehand placement v0,
    /// `DECISIONS.md` 2026-08-22): the column takes its OWN terrain band
    /// instead of adopting a built orthogonal neighbour's floor. It has to
    /// cross the wire and cannot be re-derived — which neighbour is built
    /// is a fact about the store the server already has, but whether the
    /// player WANTED that floor is a fact only the client holds. One bit,
    /// because the alternative is the server guessing an intent.
    ///
    /// It cannot lift a piece off a floor its column already holds
    /// (`build::plate_for` case 1 is untouched), so a wall still cannot
    /// base itself a band off the floor it stands on. Declining is about
    /// starting a NEW plate beside an old one, which is the reference's
    /// own shape — their walls take a socket too
    /// (`reference/BUILDING.md` §7c.3).
    Place {
        row: u16,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        freehand: bool,
        /// The band the placer asked for (foundation height v0): heard by
        /// the sim only where nothing else decides the plate — a first
        /// foundation, or a freehand one — and refused past
        /// `build::PLATE_RISE_MAX_BANDS` / `PLATE_SINK_MAX_BANDS`. Four
        /// biased bits (`PLATE_BITS`), the piece record's own field, so
        /// the wire carries the whole `[-8, 7]` and a forged band is the
        /// sim's refusal rather than the decoder's truncation. Cannot be
        /// re-derived for the freehand bit's reason: how high the player
        /// WANTED the floor is a fact only the client holds.
        plate: i8,
    },
    /// Place baked piece row `row` on standing building `bld`'s lattice at
    /// footprint `sock`, socket `level` (v134, freeform W2): what the grid
    /// cannot name. The wire refuses a footprint the lattice cannot hold;
    /// everything else is the sim's verdict.
    PlaceAt {
        row: u16,
        bld: u16,
        level: u8,
        sock: sim_core::sock::Sock,
    },
    /// Start a building with a foundation placed free (v134): its frame's
    /// origin on the foundation's first corner at world (`x_cm`, `z_cm`),
    /// turned `yaw`, the triangle when `tri`, `plate` the asked band
    /// (`Place`'s).
    PlaceFree {
        row: u16,
        x_cm: i32,
        z_cm: i32,
        yaw: u16,
        tri: bool,
        plate: i8,
    },
    /// Place baked deployable row `row` at the grid address. Same
    /// contract: the wire enforces shape, the sim delivers meaning as a
    /// deploy-refused event. `pose` (wire v89, free placement) is where in
    /// the cell a body deployable stands and which way it faces; three
    /// whole bytes, so every value is one the sim may judge.
    Deploy {
        row: u16,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        pose: sim_core::footprint::Pose,
    },
    /// Feed the hearth at the address from the sender's inventory.
    Feed { cx: u16, cz: u16, level: u8 },
    /// Take stock row `row` back out of the hearth at the address — its
    /// crew only, refused by the sim (v101, the feed action's take bit).
    TakeStock {
        cx: u16,
        cz: u16,
        level: u8,
        row: u8,
    },
    /// Use the deployable at the address — today that means toggling a
    /// door open/closed. Address only: the wire never carries the state
    /// the client wants, because a toggle raced against another player's
    /// toggle would then fight; the sim flips what it has and announces.
    Use {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Repair the structure at the address back to its baked hp (repair
    /// v0). Address plus one bit, for `Use`'s reason turned around: the
    /// amount is the sim's arithmetic over its own store, so nothing about
    /// *how much* crosses and nothing about how much can be forged.
    ///
    /// `deploy` picks the store the address names — `StructHit`'s bit, for
    /// `StructHit`'s reason: the door in a doorway and the doorway itself
    /// share one address, so a verb that guessed would mend the wrong one.
    Repair {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Plant the held throwable against the structure at the address
    /// (charge v0, `charge.rs`). `Repair`'s fields exactly, including the
    /// leading store bit and for its reason.
    ///
    /// Nothing about the charge crosses — not what it takes off a wall,
    /// not how long it burns, not which item is spent. All three are the
    /// held throwable's content row, read server-side, so a client can
    /// choose *where* to plant and nothing else. It is the same posture
    /// `Repair` takes toward the heal amount, applied to a verb where
    /// getting it wrong would let a forged frame pick its own blast.
    Throw {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Take the thing at the address back down and get it back (demolish
    /// v1). `Repair`'s shape exactly, leading store bit included and for
    /// its reason: a door and its doorway share one address, so a verb
    /// that guessed would take the wrong one.
    ///
    /// Nothing about *what comes back* crosses — the refund is the
    /// content row's own cost, read server-side — which is `Repair`'s
    /// posture toward the heal amount applied to a verb where getting it
    /// wrong would let a forged frame pay itself.
    Demolish {
        deploy: bool,
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Rotate a building piece once. The sim derives the next orientation
    /// and checks the grace window, privilege, reach and collision.
    Rotate {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
    },
    /// Run one access op at the address — **who may do this here**. This
    /// one *does* carry state, and for the same reason `Use` doesn't: an
    /// access press is a deliberate setting, so two racing presses must
    /// agree on the result rather than swap it. Who is remembered is the
    /// sim's verdict.
    ///
    /// **One action with an op field, not nine actions**, and that is a
    /// wire economy decision rather than a taste one: `ACT_MAX` was full
    /// at 15 in `ACTION_SUB_BITS` = 4, so a second access verb would have
    /// cost a width bump on *every* C→S message. Four bits of op inside
    /// this payload cost four bits on this message alone.
    ///
    /// Ops 0..=5 address the code lock on a door and 6..=8 the hearth's
    /// crew (`sim_core::deploy::ACCESS_OP_*`). Which store an op means is
    /// the **sim's** branch, not the wire's — the decoder bounds the field
    /// and carries the address, and nothing here knows what stands there.
    ///
    /// `code` is range-checked here (0..=9999, or `lock::CODE_NONE` for
    /// "clear the guest code") because it is the one field with a
    /// forgeable value that the sim compares for equality — a code past
    /// the digit space could never be entered by a keypad and so could
    /// never be unset by one either. The op is range-checked for the
    /// ordinary reason: four bits hold sixteen values and nine are spent.
    Access {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        op: u8,
        code: u16,
    },
    /// Upgrade the piece at the address into `material` — the rung, not a
    /// step, for the same reason `Lock` carries state: two presses racing
    /// must agree on the result. Whether that rung is above the piece's
    /// own, and whether the sender can pay, are the sim's verdict.
    Upgrade {
        cx: u16,
        cz: u16,
        level: u8,
        loc: u8,
        material: u8,
    },
    /// Open the nearest death backpack in reach and take what fits
    /// (backpack.rs). **Payload-free, and deliberately**: every other
    /// action names a grid address because the thing it acts on has one,
    /// and a bag does not — it lies wherever a body fell. The sim picks
    /// the nearest bag inside the same reach a feed and a door use, so
    /// there is no id here to forge, no address to aim past a wall, and
    /// no way to loot something the sender is not standing on.
    Loot,
    /// Take a loose stack in reach — a barrel's scatter or a landed arrow
    /// (`sim-core/grounditem.rs`, `sim-core/spent.rs`). `target` is the
    /// stack id the crosshair is on, 0 for none (v109); the sim falls back
    /// to the nearest when it is gone or out of reach.
    Pickup { target: u32 },
    /// Eat what is in inventory slot `slot` (survival.rs). The slot is
    /// shape-checked here — past the sim's array it does not decode — and
    /// everything else is the sim's verdict: an empty hand, a stack of
    /// wood, and a full pair of meters all come back as a consume-refused
    /// event rather than as a wire error.
    Consume { slot: u8 },
    /// Drop `count` of inventory slot `slot` on the ground (wire v97). The
    /// slot is shape-checked here; an empty one is the sim's no-op.
    Drop { slot: u8, count: u16 },
    /// Use inventory slot `slot` on player `target` (wire v99): stand them
    /// up if they are down and it revives, heal them if they stand and it
    /// is a syringe or a bandage. The slot is shape-checked here;
    /// everything else is the sim's verdict.
    Treat { slot: u8, target: u32 },
    /// Hand `count` of inventory slot `slot` to player `target` (wire
    /// v102). Slot and a nonzero count are shape-checked here; reach, the
    /// receiver and their room are the sim's verdict.
    Give { slot: u8, count: u16, target: u32 },
    /// Trade at a town kiosk (wire v86): offer `offer` of the vendor
    /// catalog, `times` over (1..=`VEND_TIMES_MAX`). Everything past the
    /// shape is the sim's verdict.
    Vend { offer: u8, times: u8 },
    /// Swipe at ziggurat door `door` (wire v87); reach and card are the
    /// sim's verdict.
    Swipe { door: u8 },
    /// Plant one seed from inventory slot `slot` (wire v135, farming v2).
    /// The slot rides the wire, so the seed planted is the one the click
    /// named; the item, the spot, reach and room are the sim's verdict.
    Plant { slot: u8, target: PlantTarget },
    /// Tend plant `plant` with `act` (`sim_core::farm::TEND_*`, wire v135).
    /// Stage, reach and the held skin are the sim's verdict.
    Tend { plant: u32, act: u8 },
    /// Pick the plant at cell key `cell` (wire v91). `Container`'s
    /// `CONT_WORLD` posture: the cell is a claim, and what stands there and
    /// whether it is in reach are the sim's verdict.
    Pick { cell: u32 },
    /// Wake at THE GATE (wire v92): the town's respawn point, if this
    /// player has been there and it is off its cooldown — else a beach.
    RespawnGate,
    /// One arc verb (wire v95): `op` (`sim_core::works::OP_*`) on `target`
    /// with `arg`. Reach, state and what is carried are the sim's verdict.
    Arc { op: u8, target: u8, arg: u8 },
    /// Learn the blueprint for what is in inventory `slot` (research.rs).
    /// `Consume`'s shape exactly, and for the same reason: the slot is the
    /// sender's claim and the sim is the verdict, so a forged index is a
    /// refusal rather than a disconnect.
    Research { slot: u8 },
    /// Learn recipe row `recipe` through the tech tree, at a workbench
    /// (tech tree v0). The recipe index is the sender's claim and the
    /// sim is the verdict — an ungated recipe, an unlearned parent and a
    /// forged index all land as announced refusals.
    Unlock { recipe: u16 },
    /// Drink from the water at your feet (survival.rs). **Payload-free
    /// for `Loot`'s reason, and a stronger one**: the only thing a drink
    /// acts on is the heightfield, which is a pure function of the seed
    /// both sides already hold, so the sim asks it directly under the
    /// sender's own body. There is no position here to forge, no reach to
    /// stretch, and no way to drink an ocean from a hilltop.
    Drink,
    /// Fill the held weapon's magazine from the pack (`Command::Reload`).
    /// No payload for `Drink`'s reason: the sim already knows the hand and
    /// the amount, so there is nothing here to forge.
    Reload,
    /// Empty the held weapon's magazine into the pack (`Command::Unload`).
    /// No payload, `Reload`'s reasoning.
    Unload,
    /// Put the attachment in inventory slot `slot` on the gun in hand
    /// (wire v144, `Command::Attach`). The slot is shape-checked here and
    /// the rest is the sim's verdict.
    Attach { slot: u8 },
    /// Take attachment `bit` off the gun in hand (wire v144,
    /// `Command::Detach`).
    Detach { bit: u8 },
    /// Run a wire from output `out` of the part at box address `from` to
    /// input `inp` of the part at `to` (wire v150, `Command::Wire`).
    Wire {
        from: u32,
        out: u8,
        to: u32,
        inp: u8,
    },
    /// Take up every wire on the part at box address `key` (wire v150,
    /// `Command::Unwire`).
    Unwire { key: u32 },
    /// Answer the death screen: `on_bag` asks to wake on the nearest of
    /// your own ready sleeping bags, false asks for a beach (ALPHA.md §1,
    /// "choose beach or a bag").
    ///
    /// One bit, and no bag id — the same posture `Loot` takes, for the same
    /// reason and one more. A bag has no grid address to name, the sim
    /// already picks the nearest ready one from where the body fell, and a
    /// forgeable id here would let a client wake on somebody else's bag.
    /// What the bit *does* buy is the only half of the choice a client can
    /// hold an opinion about: whether to go back to the fight you just lost
    /// or leave it. Sent by a live body it does nothing (world.rs).
    Respawn { on_bag: bool },
    /// The death screen's pick of one bag by address (wire v97): rides
    /// `ACT_RESPAWN` with its "named" bit set. Whether the bag is the
    /// sender's and ready is the sim's verdict (`claim_bag_at`).
    RespawnAt { cx: u16, cz: u16, level: u8 },
    /// Move `count` items from one slot to another (`inventory.rs`).
    ///
    /// **The one action that carries a target id**, and the exception is
    /// the point of the verb. `Loot` and `Respawn` refuse an id because
    /// the sim can pick the nearest thing itself and a forgeable id would
    /// let a client reach a bag that is not theirs; here the whole verb
    /// *is* the choice, so the id crosses and the sim spends a reach check
    /// on it instead — which is the same defence, moved from "you cannot
    /// name it" to "you cannot name it from over there".
    ///
    /// `cont` is the **one** ground container this move touches, and what
    /// it holds depends on the kind naming it: a bag id for `CONT_BAG`, a
    /// packed `box_key(cx, cz, level, 0)` address for `CONT_BOX`. Zero and
    /// ignored for a move inside your own inventory. One handle for both
    /// sides is why a bag→box move is refused rather than encoded — see
    /// `REFUSE_M_NO_CONTAINER`.
    ///
    /// Shape is the wire's business (a kind inside the live ones, a slot
    /// inside `INV_SLOTS`, a nonzero count); whether the item is there,
    /// whether it fits and whether the container is in reach is the sim's
    /// verdict, delivered as a move-refused event. The slot bound here is
    /// the widest container's — a box has fewer slots and the sim refuses
    /// the difference, because the wire must not need a content table to
    /// decode a frame.
    Move {
        cont: u32,
        from_kind: u8,
        from_slot: u8,
        to_kind: u8,
        to_slot: u8,
        count: u16,
    },
    /// Open a ground container, or close whatever is open (wire v19).
    ///
    /// **One field, three meanings, and no combination to validate.** The
    /// obvious shape is an `open: bool` beside a kind, and it is the wrong
    /// one: two fields that must agree is two fields a forged frame can
    /// disagree, and then the decoder owns a rule instead of a range.
    /// Here `kind` alone says it — `CONT_SELF` is "nothing is open", which
    /// is not a pun on the enum but the literal statement the server
    /// stores, and `CONT_BAG` / `CONT_BOX` name the thing. The only cross-
    /// field rule left is that a close carries no handle, and that is a
    /// zero check rather than a state machine.
    ///
    /// `cont` is the same handle `Move` carries and means the same thing:
    /// a bag id for `CONT_BAG`, a packed `box_key(cx, cz, level, 0)` for
    /// `CONT_BOX`. Deliberately the same field in the same order, because
    /// a client that can name a container to open must name it *identically*
    /// to open it and to move inside it — a second addressing scheme is
    /// how the reference's move verb bled (`inventory.rs`).
    ///
    /// **This grants nothing.** It is a subscription, not a permission:
    /// `inventory::CONT_BAG` states that reach is checked when the move
    /// resolves and never when a panel opened, and this message does not
    /// bend that. The server re-proves reach every tick before it sends a
    /// single slot, so a forged open of a box across the map yields no
    /// contents, and a real open of a box you then walk away from stops
    /// yielding them. Nothing here reaches the sim, nothing here enters
    /// the WAL, and `World::state_hash` never sees it.
    Container { kind: u8, cont: u32 },
}

/// Where `ActionMsg::Plant` puts the seed: a spot in the bed of the planter
/// whose box key is `host`, or the ground at position quanta `(qx, qz)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlantTarget {
    Bed { host: u32, spot: u8 },
    Ground { qx: i32, qz: i32 },
}

/// The plant verb — see `ActionMsg::Plant`. A bed spot past the planter's
/// six, a host that is the ground's own marker, or a ground point off the
/// position window is refused here, as the decoder refuses it.
pub fn encode_action_plant(
    slot: u8,
    target: PlantTarget,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_PLANT, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    match target {
        PlantTarget::Bed { host, spot } => {
            if host == sim_core::farm::HOST_GROUND || spot >= sim_core::farm::PLANTER_SPOTS {
                return Err(WireError::Range);
            }
            w.write_bit(false)?;
            w.write(host, 32)?;
            w.write(spot as u32, PLANT_SPOT_BITS)?;
        }
        PlantTarget::Ground { qx, qz } => {
            let window = 0..(1i64 << POS_XZ_BITS);
            if !window.contains(&(qx as i64)) || !window.contains(&(qz as i64)) {
                return Err(WireError::Range);
            }
            w.write_bit(true)?;
            w.write(qx as u32, POS_XZ_BITS)?;
            w.write(qz as u32, POS_XZ_BITS)?;
        }
    }
    Ok(w.finish())
}

/// The tend verb — see `ActionMsg::Tend`. Plant 0 is no plant.
pub fn encode_action_tend(plant: u32, act: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if plant == 0 || act > sim_core::farm::TEND_WATER {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_TEND, ACTION_SUB_BITS)?;
    w.write(plant, 32)?;
    w.write(act as u32, TEND_ACT_BITS)?;
    Ok(w.finish())
}

/// The container verb — see `ActionMsg::Container`. A kind past
/// `CONT_MAX` and a close carrying a handle are both refused here, so the
/// decoder's checks and the encoder's are the same two.
pub fn encode_action_container(kind: u8, cont: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if kind > sim_core::inventory::CONT_MAX || (kind == sim_core::inventory::CONT_SELF && cont != 0)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_CONTAINER, ACTION_SUB_BITS)?;
    w.write(kind as u32, CONT_KIND_BITS)?;
    w.write(cont, 32)?;
    Ok(w.finish())
}

/// The move verb — see `ActionMsg::Move`. Range-checks every field it can
/// (kinds, slots, a nonzero count) so a client bug is a local `Range`
/// rather than a frame the server declines by ending the session: a bad
/// action frame kills the reader task (`server/src/net.rs`), which is
/// exactly the disconnect this verb is written to never cause.
pub fn encode_action_move(
    cont: u32,
    from_kind: u8,
    from_slot: u8,
    to_kind: u8,
    to_slot: u8,
    count: u16,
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
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_MOVE, ACTION_SUB_BITS)?;
    w.write(cont, 32)?;
    w.write(from_kind as u32, CONT_KIND_BITS)?;
    w.write(from_slot as u32, ACTION_SLOT_BITS)?;
    w.write(to_kind as u32, CONT_KIND_BITS)?;
    w.write(to_slot as u32, ACTION_SLOT_BITS)?;
    w.write(count as u32, MOVE_COUNT_BITS)?;
    Ok(w.finish())
}

/// Answer the death screen — see `ActionMsg::Respawn`.
pub fn encode_action_respawn(on_bag: bool, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RESPAWN, ACTION_SUB_BITS)?;
    w.write_bit(on_bag)?;
    w.write_bit(false)?;
    Ok(w.finish())
}

/// `ActionMsg::RespawnAt` — wake on the bag at this address (wire v97).
pub fn encode_action_respawn_at(
    cx: u16,
    cz: u16,
    level: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RESPAWN, ACTION_SUB_BITS)?;
    w.write_bit(true)?;
    w.write_bit(true)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    Ok(w.finish())
}

/// The reload verb. No payload — see `ActionMsg::Reload`.
pub fn encode_action_assist(target: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_ASSIST, ACTION_SUB_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

pub fn encode_action_reload(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RELOAD, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

/// The unload verb. No payload — see `ActionMsg::Unload`.
pub fn encode_action_unload(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_UNLOAD, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

/// Put an attachment on the gun in hand — see `ActionMsg::Attach`.
pub fn encode_action_attach(slot: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_ATTACH, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    Ok(w.finish())
}

/// Take an attachment off the gun in hand — see `ActionMsg::Detach`.
pub fn encode_action_detach(bit: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if bit as usize >= sim_core::limits::MAX_MODS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_DETACH, ACTION_SUB_BITS)?;
    w.write(bit as u32, MOD_BIT_BITS)?;
    Ok(w.finish())
}

/// Run a wire — see [`ActionMsg::Wire`].
pub fn encode_action_wire(
    from: u32,
    out: u8,
    to: u32,
    inp: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if from == 0
        || to == 0
        || out as usize >= sim_core::power::MAX_OUTS
        || inp as usize >= sim_core::power::MAX_INS
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_WIRE, ACTION_SUB_BITS)?;
    w.write_bit(false)?;
    w.write(from, 32)?;
    w.write(out as u32, WIRE_OUT_BITS)?;
    w.write(to, 32)?;
    w.write(inp as u32, WIRE_IN_BITS)?;
    Ok(w.finish())
}

/// Take up a part's wires — see [`ActionMsg::Unwire`].
pub fn encode_action_unwire(key: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if key == 0 {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_WIRE, ACTION_SUB_BITS)?;
    w.write_bit(true)?;
    w.write(key, 32)?;
    Ok(w.finish())
}

/// The drink verb. No payload — see `ActionMsg::Drink`.
pub fn encode_action_drink(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_DRINK, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

/// The read verb (research table v1): learn the blueprint in `slot`.
/// `slot` rides the inventory-slot width the event lane already uses, so
/// the width itself is the range check.
pub fn encode_action_research(slot: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RESEARCH, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    Ok(w.finish())
}

/// The tree verb. `recipe` rides the craft verb's own 8-bit recipe
/// width, bounded the same way against `MAX_RECIPES`.
pub fn encode_action_unlock(recipe: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if recipe as usize >= sim_core::limits::MAX_RECIPES {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_UNLOCK, ACTION_SUB_BITS)?;
    w.write(recipe as u32, 8)?;
    Ok(w.finish())
}

pub fn encode_action_consume(slot: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_CONSUME, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_drop(slot: u8, count: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS || count == 0 {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_DROP, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    w.write(count as u32, MOVE_COUNT_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_treat(slot: u8, target: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_TREAT, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

pub fn encode_action_give(
    slot: u8,
    count: u16,
    target: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS || count == 0 {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_GIVE, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    w.write(count as u32, MOVE_COUNT_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

/// One team verb — see [`ActionMsg::Team`].
pub fn encode_action_team(op: u8, target: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    if op > TEAM_OP_MAX {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_TEAM, ACTION_SUB_BITS)?;
    w.write(op as u32, TEAM_OP_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

/// A vending machine press — see [`ActionMsg::Shop`]. Refuses a row past
/// `SHOP_ROWS`, a set with no lot or an item past the table, a buy of no lots
/// or past `SHOP_TIMES_MAX`, and the null key.
pub fn encode_action_shop(key: u32, act: ShopAct, buf: &mut [u8]) -> Result<usize, WireError> {
    if key == 0 || !shop_act_ok(&act) {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_SHOP, ACTION_SUB_BITS)?;
    w.write(key, 32)?;
    w.write(act.op() as u32, 2)?;
    w.write(act.row() as u32, 3)?;
    match act {
        ShopAct::Set {
            item, lot, price, ..
        } => {
            w.write(item as u32, 16)?;
            w.write(lot as u32, 16)?;
            w.write(price as u32, 16)?;
        }
        ShopAct::Clear { .. } => {}
        ShopAct::Buy { times, terms, .. } => {
            w.write(times as u32, 5)?;
            w.write(terms.item as u32, 16)?;
            w.write(terms.lot as u32, 16)?;
            w.write(terms.price as u32, 16)?;
        }
    }
    Ok(w.finish())
}

/// A wheel bet — see [`ActionMsg::Wheel`]. Refuses a colour past the wheel's
/// and a stake of nothing or past `WHEEL_STAKE_MAX`.
pub fn encode_action_wheel(colour: u8, stake: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if !wheel_ok(colour, stake) {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_WHEEL, ACTION_SUB_BITS)?;
    w.write(colour as u32, WHEEL_COLOUR_BITS)?;
    w.write(stake as u32, WHEEL_STAKE_BITS)?;
    Ok(w.finish())
}

fn wheel_ok(colour: u8, stake: u16) -> bool {
    (colour as usize) < sim_core::casino::WHEEL_COLOURS
        && stake > 0
        && stake as u32 <= sim_core::casino::WHEEL_STAKE_MAX
}

/// A slot machine's lever — see [`ActionMsg::Slots`]. Refuses a machine past
/// the town's and a multiplier outside 1 to `SLOT_MULT_MAX`.
pub fn encode_action_slots(machine: u8, mult: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if !slots_ok(machine, mult) {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_SLOTS, ACTION_SUB_BITS)?;
    w.write(machine as u32, SLOT_MACHINE_BITS)?;
    w.write(mult as u32, SLOT_MULT_BITS)?;
    Ok(w.finish())
}

/// A seat — see [`ActionMsg::Sit`]. Refuses a seat past the town's.
pub fn encode_action_sit(seat: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if !sit_ok(seat) {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_SIT, ACTION_SUB_BITS)?;
    w.write(seat as u32, SEAT_BITS)?;
    Ok(w.finish())
}

fn sit_ok(seat: u8) -> bool {
    seat == sim_core::seat::SEAT_NONE || (seat as usize) < sim_core::town::SEATS.len()
}

fn slots_ok(machine: u8, mult: u8) -> bool {
    (machine as usize) < sim_core::town::SLOT_SPOTS.len()
        && mult > 0
        && mult <= sim_core::casino::SLOT_MULT_MAX
}

/// The shape both ends hold a shop press to.
fn shop_act_ok(act: &ShopAct) -> bool {
    const _: () = assert!(sim_core::limits::SHOP_ROWS <= 8);
    const _: () = assert!(sim_core::shop::SHOP_TIMES_MAX < 32);
    if act.row() as usize >= sim_core::limits::SHOP_ROWS {
        return false;
    }
    match *act {
        ShopAct::Set { item, lot, .. } => lot > 0 && (item as usize) < MAX_ITEM_DEFS,
        ShopAct::Clear { .. } => true,
        ShopAct::Buy { times, terms, .. } => {
            times > 0
                && times <= sim_core::shop::SHOP_TIMES_MAX
                && terms.lot > 0
                && (terms.item as usize) < MAX_ITEM_DEFS
        }
    }
}

pub fn encode_action_loot(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_LOOT, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

/// `ActionMsg::Pickup` — take the aimed loose stack (`target`, a stack id),
/// or the nearest in reach when `target` is 0 or gone.
pub fn encode_action_pickup(target: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_PICKUP, ACTION_SUB_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

pub fn encode_action_craft(
    recipe: u16,
    count: u16,
    skin: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if recipe as usize >= sim_core::limits::MAX_RECIPES
        || count == 0
        || count > sim_core::limits::CRAFT_COUNT_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_CRAFT, ACTION_SUB_BITS)?;
    w.write(recipe as u32, 8)?;
    w.write(count as u32, 8)?;
    // Full width: any catalog id is a legal claim, and the sim is the
    // verdict on whether it is one this player may wear on this item.
    w.write(skin as u32, 16)?;
    Ok(w.finish())
}

/// `ActionMsg::Reskin` — put skin `skin` on the item in inventory `slot`,
/// or take its skin off with 0.
pub fn encode_action_reskin(slot: u8, skin: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RESKIN, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    w.write(skin as u32, 16)?;
    Ok(w.finish())
}

/// `ActionMsg::RepairItem` — mend the worn item in inventory `slot`.
pub fn encode_action_repair_item(slot: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if slot as usize >= sim_core::limits::INV_SLOTS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_REPAIR_ITEM, ACTION_SUB_BITS)?;
    w.write(slot as u32, ACTION_SLOT_BITS)?;
    Ok(w.finish())
}

/// `ActionMsg::BagGive` — give the bag at this address to `target`.
pub fn encode_action_bag_give(
    cx: u16,
    cz: u16,
    level: u8,
    target: u32,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || target == 0
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_BAG_GIVE, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(target, 32)?;
    Ok(w.finish())
}

/// `ActionMsg::Pins` — the sender's whole set of map marks.
pub fn encode_action_pins(set: &PinSet, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_PINS, ACTION_SUB_BITS)?;
    set.write(&mut w)?;
    Ok(w.finish())
}

/// `ActionMsg::Vend` — trade offer `offer`, `times` over.
pub fn encode_action_vend(offer: u8, times: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if offer as usize >= sim_core::limits::MAX_VEND_OFFERS
        || times == 0
        || times > sim_core::vend::VEND_TIMES_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_VEND, ACTION_SUB_BITS)?;
    w.write(offer as u32, 7)?;
    w.write(times as u32, 5)?;
    Ok(w.finish())
}

/// `ActionMsg::Swipe` — swipe at card door `door`.
pub fn encode_action_swipe(door: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if door as usize >= sim_core::monument::CARD_DOORS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_SWIPE, ACTION_SUB_BITS)?;
    w.write(door as u32, 2)?;
    Ok(w.finish())
}

/// `ActionMsg::Pick` — pick the plant at cell key `cell`.
/// `ActionMsg::Arc` — one arc verb.
pub fn encode_action_arc(op: u8, target: u8, arg: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    if op as u32 >= 1 << ARC_OP_BITS {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_ARC, ACTION_SUB_BITS)?;
    w.write(op as u32, ARC_OP_BITS)?;
    w.write(target as u32, 8)?;
    w.write(arg as u32, 8)?;
    Ok(w.finish())
}

/// `ActionMsg::RespawnGate` — payload-free.
pub fn encode_action_respawn_gate(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_RESPAWN_GATE, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_pick(cell: u32, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_PICK, ACTION_SUB_BITS)?;
    w.write(cell, 32)?;
    Ok(w.finish())
}

/// `ActionMsg::SkinsRefresh` — payload-free, the whole frame is a kind and
/// a subtype.
pub fn encode_action_skins_refresh(buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_SKINS_REFRESH, ACTION_SUB_BITS)?;
    Ok(w.finish())
}

/// Fast-track the queue job at `index`, which the click saw as `recipe`.
pub fn encode_action_fasttrack(
    index: u16,
    recipe: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if index as usize >= sim_core::limits::CRAFT_QUEUE
        || recipe as usize >= sim_core::limits::MAX_RECIPES
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_FASTTRACK, ACTION_SUB_BITS)?;
    w.write(index as u32, CANCEL_INDEX_BITS)?;
    w.write(recipe as u32, 8)?;
    Ok(w.finish())
}

/// Cancel the queue job at `index`, which the click saw as `recipe` (v157:
/// the recipe rides as `encode_action_fasttrack`'s does, for its reason).
pub fn encode_action_cancel(index: u16, recipe: u16, buf: &mut [u8]) -> Result<usize, WireError> {
    if index as usize >= sim_core::limits::CRAFT_QUEUE
        || recipe as usize >= sim_core::limits::MAX_RECIPES
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_CANCEL, ACTION_SUB_BITS)?;
    w.write(index as u32, CANCEL_INDEX_BITS)?;
    w.write(recipe as u32, 8)?;
    Ok(w.finish())
}

#[allow(clippy::too_many_arguments)]
pub fn encode_action_place(
    row: u16,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    freehand: bool,
    plate: i8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if row as usize >= sim_core::limits::MAX_PIECE_DEFS
        || cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(false)
        || (plate as i32) < -PLATE_BIAS
        || (plate as i32) >= PLATE_BIAS
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_PLACE, ACTION_SUB_BITS)?;
    w.write(row as u32, PIECE_ROW_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    // Width-exact: a bool has two values and the field has two, so unlike
    // the row and the loc above there is nothing here to forge.
    w.write(freehand as u32, PLACE_FREEHAND_BITS)?;
    // The asked band, biased like the piece record's plate (v62). Also
    // width-exact after the range check above: sixteen values, sixteen
    // codes, and whether a band is ACCEPTABLE is the sim's verdict.
    w.write((plate as i32 + PLATE_BIAS) as u32, PLATE_BITS)?;
    Ok(w.finish())
}

/// A lattice placement (`ActionMsg::PlaceAt`).
pub fn encode_action_place_at(
    row: u16,
    bld: u16,
    level: u8,
    sock: &sim_core::sock::Sock,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if row as usize >= sim_core::limits::MAX_PIECE_DEFS
        || bld as usize >= sim_core::limits::MAX_BUILDINGS
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_LATTICE, ACTION_SUB_BITS)?;
    w.write_bit(false)?;
    w.write(row as u32, PIECE_ROW_BITS)?;
    w.write(bld as u32, event::BUILDING_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    event::write_sock(&mut w, sock)?;
    Ok(w.finish())
}

/// A free foundation (`ActionMsg::PlaceFree`).
#[allow(clippy::too_many_arguments)]
pub fn encode_action_place_free(
    row: u16,
    x_cm: i32,
    z_cm: i32,
    yaw: u16,
    tri: bool,
    plate: i8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if row as usize >= sim_core::limits::MAX_PIECE_DEFS
        || (plate as i32) < -PLATE_BIAS
        || (plate as i32) >= PLATE_BIAS
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_LATTICE, ACTION_SUB_BITS)?;
    w.write_bit(true)?;
    w.write(row as u32, PIECE_ROW_BITS)?;
    event::write_signed(&mut w, x_cm, event::ORIGIN_CM_BITS)?;
    event::write_signed(&mut w, z_cm, event::ORIGIN_CM_BITS)?;
    w.write(yaw as u32, 16)?;
    w.write_bit(tri)?;
    w.write((plate as i32 + PLATE_BIAS) as u32, PLATE_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_deploy(
    row: u16,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    pose: sim_core::footprint::Pose,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if row as usize >= sim_core::limits::MAX_DEPLOY_DEFS
        || cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(true)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_DEPLOY, ACTION_SUB_BITS)?;
    w.write(row as u32, DEPLOY_ROW_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(pose.ox as u8 as u32, 8)?;
    w.write(pose.oz as u8 as u32, 8)?;
    w.write(pose.yaw as u32, 8)?;
    Ok(w.finish())
}

pub fn encode_action_feed(cx: u16, cz: u16, level: u8, buf: &mut [u8]) -> Result<usize, WireError> {
    encode_hearth_stock(cx, cz, level, None, buf)
}

/// Take stock row `row` back out of the hearth at the address (v101): the
/// feed action with its take bit set and the row after it.
pub fn encode_action_take_stock(
    cx: u16,
    cz: u16,
    level: u8,
    row: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    encode_hearth_stock(cx, cz, level, Some(row), buf)
}

/// Width of a hearth stock row (`limits::HEARTH_STOCK_ROWS`).
const STOCK_ROW_BITS: u32 = 2;
const _: () = assert!(sim_core::limits::HEARTH_STOCK_ROWS <= 1 << STOCK_ROW_BITS);

fn encode_hearth_stock(
    cx: u16,
    cz: u16,
    level: u8,
    take: Option<u8>,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || take.is_some_and(|r| r as usize >= sim_core::limits::HEARTH_STOCK_ROWS)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_FEED, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write_bit(take.is_some())?;
    if let Some(row) = take {
        w.write(row as u32, STOCK_ROW_BITS)?;
    }
    Ok(w.finish())
}

pub fn encode_action_use(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        // The deploy store's whole range, as the decoder reads it: a body
        // slot, a doorway's edge, or a doorway the grid cannot name.
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(true)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_USE, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_repair(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_REPAIR, ACTION_SUB_BITS)?;
    // Leading, like `encode_event_struct_hit`'s: the bit that says which
    // store an address means is written before the address, both ways.
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

/// Plant the held throwable at the address. `encode_action_repair`'s
/// layout to the bit — same leading store bit, same four address fields,
/// same absence of any payload — because it is the same address said the
/// same way. The two are deliberately not one encoder with a mode flag:
/// the subtype *is* the mode, and a shared body would put the two verbs
/// one transposed argument apart at every call site.
pub fn encode_action_throw(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_THROW, ACTION_SUB_BITS)?;
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

use event::{ACCESS_OP_BITS, LOCK_CODE_BITS};

/// How *no code* travels. `lock::CODE_NONE` is `u16::MAX` and does not fit
/// [`LOCK_CODE_BITS`], so it rides as the all-ones pattern of that width;
/// the two spellings meet here and in [`wire_code`] alone, and nowhere in
/// the sim.
const LOCK_CODE_WIRE_NONE: u32 = (1 << LOCK_CODE_BITS) - 1;

/// Sim code → wire code. `None` for a value the keypad could never
/// produce, which the encoder turns into `WireError::Range`.
fn wire_code(code: u16) -> Option<u32> {
    if code == sim_core::lock::CODE_NONE {
        return Some(LOCK_CODE_WIRE_NONE);
    }
    (code <= sim_core::lock::CODE_MAX).then_some(code as u32)
}

/// Wire code → sim code. `None` for the forgeable band above 9999.
fn sim_code(raw: u32) -> Option<u16> {
    if raw == LOCK_CODE_WIRE_NONE {
        return Some(sim_core::lock::CODE_NONE);
    }
    (raw <= sim_core::lock::CODE_MAX as u32).then_some(raw as u16)
}

pub fn encode_action_access(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    op: u8,
    code: u16,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let Some(raw) = wire_code(code) else {
        return Err(WireError::Range);
    };
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(true)
        || op > sim_core::deploy::ACCESS_OP_MAX
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_ACCESS, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(op as u32, ACCESS_OP_BITS)?;
    w.write(raw, LOCK_CODE_BITS)?;
    Ok(w.finish())
}

/// Take the thing at the address back down (demolish v1).
pub fn encode_action_demolish(
    deploy: bool,
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(deploy)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_DEMOLISH, ACTION_SUB_BITS)?;
    w.write_bit(deploy)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

/// Rotate the building piece at an address; deployables have no rotate verb.
pub fn encode_action_rotate(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(false)
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_ROTATE, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    Ok(w.finish())
}

pub fn encode_action_upgrade(
    cx: u16,
    cz: u16,
    level: u8,
    loc: u8,
    material: u8,
    buf: &mut [u8],
) -> Result<usize, WireError> {
    if cx as usize >= sim_core::limits::MAX_BUILD_COORD
        || cz as usize >= sim_core::limits::MAX_BUILD_COORD
        || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
        || loc > loc_max(false)
        || material > sim_core::build::MAT_METAL
    {
        return Err(WireError::Range);
    }
    let mut w = BitWriter::new(buf);
    w.write(KIND_ACTION, KIND_BITS)?;
    w.write(ACT_UPGRADE, ACTION_SUB_BITS)?;
    w.write(cx as u32, BUILD_CELL_BITS)?;
    w.write(cz as u32, BUILD_CELL_BITS)?;
    w.write(level as u32, BUILD_LEVEL_BITS)?;
    w.write(loc as u32, BUILD_LOC_BITS)?;
    w.write(material as u32, BUILD_MAT_BITS)?;
    Ok(w.finish())
}

/// Total decode of one C→S action frame — client-driven bytes, so the
/// same never-panic contract as the input datagrams.
pub fn decode_action(buf: &[u8]) -> Result<ActionMsg, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_ACTION {
        return Err(WireError::Malformed);
    }
    let msg = match r.read(ACTION_SUB_BITS)? {
        ACT_CRAFT => {
            let recipe = r.read(8)? as u16;
            let count = r.read(8)? as u16;
            if recipe as usize >= sim_core::limits::MAX_RECIPES
                || count == 0
                || count > sim_core::limits::CRAFT_COUNT_MAX
            {
                return Err(WireError::Malformed);
            }
            let skin = r.read(16)? as u16;
            ActionMsg::Craft {
                recipe,
                count,
                skin,
            }
        }
        ACT_RESKIN => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            let skin = r.read(16)? as u16;
            ActionMsg::Reskin { slot, skin }
        }
        ACT_REPAIR_ITEM => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            ActionMsg::RepairItem { slot }
        }
        ACT_BAG_GIVE => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let target = r.read(32)?;
            if cx as usize >= sim_core::limits::MAX_BUILD_COORD
                || cz as usize >= sim_core::limits::MAX_BUILD_COORD
                || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
                || target == 0
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::BagGive {
                cx,
                cz,
                level,
                target,
            }
        }
        ACT_PINS => ActionMsg::Pins(PinSet::read(&mut r)?),
        ACT_SKINS_REFRESH => ActionMsg::SkinsRefresh,
        ACT_VEND => {
            let offer = r.read(7)? as u8;
            let times = r.read(5)? as u8;
            if offer as usize >= sim_core::limits::MAX_VEND_OFFERS
                || times == 0
                || times > sim_core::vend::VEND_TIMES_MAX
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::Vend { offer, times }
        }
        ACT_SWIPE => {
            let door = r.read(2)? as u8;
            if door as usize >= sim_core::monument::CARD_DOORS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Swipe { door }
        }
        ACT_PICK => ActionMsg::Pick { cell: r.read(32)? },
        ACT_PLANT => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            let target = if r.read_bit()? {
                PlantTarget::Ground {
                    qx: r.read(POS_XZ_BITS)? as i32,
                    qz: r.read(POS_XZ_BITS)? as i32,
                }
            } else {
                let host = r.read(32)?;
                let spot = r.read(PLANT_SPOT_BITS)? as u8;
                if host == sim_core::farm::HOST_GROUND || spot >= sim_core::farm::PLANTER_SPOTS {
                    return Err(WireError::Malformed);
                }
                PlantTarget::Bed { host, spot }
            };
            ActionMsg::Plant { slot, target }
        }
        ACT_TEND => {
            let plant = r.read(32)?;
            let act = r.read(TEND_ACT_BITS)? as u8;
            if plant == 0 {
                return Err(WireError::Malformed);
            }
            ActionMsg::Tend { plant, act }
        }
        ACT_RESPAWN_GATE => ActionMsg::RespawnGate,
        ACT_ARC => ActionMsg::Arc {
            op: r.read(ARC_OP_BITS)? as u8,
            target: r.read(8)? as u8,
            arg: r.read(8)? as u8,
        },
        ACT_CANCEL => {
            let index = r.read(CANCEL_INDEX_BITS)? as u16;
            let recipe = r.read(8)? as u16;
            if index as usize >= sim_core::limits::CRAFT_QUEUE
                || recipe as usize >= sim_core::limits::MAX_RECIPES
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::CraftCancel { index, recipe }
        }
        ACT_PLACE => {
            let row = r.read(PIECE_ROW_BITS)? as u16;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            // Coord/level widths are exact; the row and — since the loc
            // field widened past its ten live values (v40) — the loc can
            // both be forged.
            let freehand = r.read(PLACE_FREEHAND_BITS)? != 0;
            // Every code is a band (v62): the window is the sim's to refuse.
            let plate = (r.read(PLATE_BITS)? as i32 - PLATE_BIAS) as i8;
            if row as usize >= sim_core::limits::MAX_PIECE_DEFS || loc > loc_max(false) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Place {
                row,
                cx,
                cz,
                level,
                loc,
                freehand,
                plate,
            }
        }
        ACT_LATTICE => {
            let free = r.read_bit()?;
            let row = r.read(PIECE_ROW_BITS)? as u16;
            if row as usize >= sim_core::limits::MAX_PIECE_DEFS {
                return Err(WireError::Malformed);
            }
            if free {
                let x_cm = event::read_signed(&mut r, event::ORIGIN_CM_BITS)?;
                let z_cm = event::read_signed(&mut r, event::ORIGIN_CM_BITS)?;
                let yaw = r.read(16)? as u16;
                let tri = r.read_bit()?;
                let plate = (r.read(PLATE_BITS)? as i32 - PLATE_BIAS) as i8;
                ActionMsg::PlaceFree {
                    row,
                    x_cm,
                    z_cm,
                    yaw,
                    tri,
                    plate,
                }
            } else {
                // The building and level widths are exact; the footprint is
                // refused where the lattice cannot hold it.
                let bld = r.read(event::BUILDING_BITS)? as u16;
                let level = r.read(BUILD_LEVEL_BITS)? as u8;
                let sock = event::read_sock(&mut r)?;
                ActionMsg::PlaceAt {
                    row,
                    bld,
                    level,
                    sock,
                }
            }
        }
        ACT_DEPLOY => {
            // Every field is width-exact: rows are 5 bits = MAX_DEPLOY_DEFS,
            // every four-bit loc is a deploy address (v89), and a pose is
            // three whole bytes. What the values MEAN is the sim's verdict.
            let row = r.read(DEPLOY_ROW_BITS)? as u16;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let pose = sim_core::footprint::Pose {
                ox: r.read(8)? as u8 as i8,
                oz: r.read(8)? as u8 as i8,
                yaw: r.read(8)? as u8,
            };
            ActionMsg::Deploy {
                row,
                cx,
                cz,
                level,
                loc,
                pose,
            }
        }
        ACT_FEED => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            if r.read_bit()? {
                let row = r.read(STOCK_ROW_BITS)? as u8;
                if row as usize >= sim_core::limits::HEARTH_STOCK_ROWS {
                    return Err(WireError::Malformed);
                }
                ActionMsg::TakeStock { cx, cz, level, row }
            } else {
                ActionMsg::Feed { cx, cz, level }
            }
        }
        // Address only; the sim refuses an address holding no door. The
        // loc is bounded to the deploy store's range — a door never hangs
        // on a diagonal (v40).
        ACT_USE => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            if loc > loc_max(true) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Use { cx, cz, level, loc }
        }
        // Address + one bit — and deliberately no amount: how much hp is
        // missing and what that costs are the server's facts, so there is
        // no number here for a client to choose. The bit picks the store,
        // and the STORE bounds the loc (v40): a deploy repair past the
        // straight edges is a forged address.
        ACT_REPAIR => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            if loc > loc_max(deploy) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Repair {
                deploy,
                cx,
                cz,
                level,
                loc,
            }
        }
        // The repair arm's twin, bound for bound — including the loc's
        // store-picked bound (v40). The verb's other refusals stay facts
        // about the world (is there a wall there, is it in reach, is a
        // charge in your hand), and those are the sim's to state, not the
        // decoder's to guess.
        ACT_THROW => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            if loc > loc_max(deploy) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Throw {
                deploy,
                cx,
                cz,
                level,
                loc,
            }
        }
        // Address + op + code. The two payload fields are the only ones
        // on the C→S lane whose bit width holds values the sim has no
        // meaning for, so both are refused here rather than clamped —
        // whether the sender is *allowed* the op stays the sim's verdict.
        ACT_ACCESS => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let op = r.read(ACCESS_OP_BITS)? as u8;
            let raw = r.read(LOCK_CODE_BITS)?;
            let (Some(code), true) = (
                sim_code(raw),
                op <= sim_core::deploy::ACCESS_OP_MAX && loc <= loc_max(true),
            ) else {
                return Err(WireError::Malformed);
            };
            ActionMsg::Access {
                cx,
                cz,
                level,
                loc,
                op,
                code,
            }
        }
        ACT_UPGRADE => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            let material = r.read(BUILD_MAT_BITS)? as u8;
            // The material's fourth value and the loc's tail (v40) are
            // both forgeable.
            if material > sim_core::build::MAT_METAL || loc > loc_max(false) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Upgrade {
                cx,
                cz,
                level,
                loc,
                material,
            }
        }
        ACT_DEMOLISH => {
            let deploy = r.read_bit()?;
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            if loc > loc_max(deploy) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Demolish {
                deploy,
                cx,
                cz,
                level,
                loc,
            }
        }
        ACT_ROTATE => {
            let cx = r.read(BUILD_CELL_BITS)? as u16;
            let cz = r.read(BUILD_CELL_BITS)? as u16;
            let level = r.read(BUILD_LEVEL_BITS)? as u8;
            let loc = r.read(BUILD_LOC_BITS)? as u8;
            if loc > loc_max(false) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Rotate { cx, cz, level, loc }
        }
        ACT_LOOT => ActionMsg::Loot,
        ACT_PICKUP => ActionMsg::Pickup {
            target: r.read(32)?,
        },
        ACT_CONSUME => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Consume { slot }
        }
        ACT_DROP => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            let count = r.read(MOVE_COUNT_BITS)? as u16;
            if slot as usize >= sim_core::limits::INV_SLOTS || count == 0 {
                return Err(WireError::Malformed);
            }
            ActionMsg::Drop { slot, count }
        }
        ACT_TREAT => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            let target = r.read(32)?;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Treat { slot, target }
        }
        ACT_GIVE => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            let count = r.read(MOVE_COUNT_BITS)? as u16;
            let target = r.read(32)?;
            if slot as usize >= sim_core::limits::INV_SLOTS || count == 0 {
                return Err(WireError::Malformed);
            }
            ActionMsg::Give {
                slot,
                count,
                target,
            }
        }
        ACT_RESEARCH => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Research { slot }
        }
        ACT_UNLOCK => {
            let recipe = r.read(8)? as u16;
            if recipe as usize >= sim_core::limits::MAX_RECIPES {
                return Err(WireError::Malformed);
            }
            ActionMsg::Unlock { recipe }
        }
        ACT_DRINK => ActionMsg::Drink,
        ACT_RELOAD => ActionMsg::Reload,
        ACT_UNLOAD => ActionMsg::Unload,
        ACT_ATTACH => {
            let slot = r.read(ACTION_SLOT_BITS)? as u8;
            if slot as usize >= sim_core::limits::INV_SLOTS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Attach { slot }
        }
        ACT_DETACH => {
            let bit = r.read(MOD_BIT_BITS)? as u8;
            if bit as usize >= sim_core::limits::MAX_MODS {
                return Err(WireError::Malformed);
            }
            ActionMsg::Detach { bit }
        }
        ACT_WIRE => {
            if r.read_bit()? {
                let key = r.read(32)?;
                if key == 0 {
                    return Err(WireError::Malformed);
                }
                ActionMsg::Unwire { key }
            } else {
                let from = r.read(32)?;
                let out = r.read(WIRE_OUT_BITS)? as u8;
                let to = r.read(32)?;
                let inp = r.read(WIRE_IN_BITS)? as u8;
                if from == 0
                    || to == 0
                    || out as usize >= sim_core::power::MAX_OUTS
                    || inp as usize >= sim_core::power::MAX_INS
                {
                    return Err(WireError::Malformed);
                }
                ActionMsg::Wire { from, out, to, inp }
            }
        }
        ACT_FASTTRACK => {
            let index = r.read(CANCEL_INDEX_BITS)? as u16;
            let recipe = r.read(8)? as u16;
            if index as usize >= sim_core::limits::CRAFT_QUEUE
                || recipe as usize >= sim_core::limits::MAX_RECIPES
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::CraftFastTrack { index, recipe }
        }
        ACT_ASSIST => ActionMsg::Assist {
            target: r.read(32)?,
        },
        ACT_SHOP => {
            let key = r.read(32)?;
            let op = r.read(2)? as u8;
            let row = r.read(3)? as u8;
            let act = match op {
                sim_core::shop::SHOP_OP_SET => ShopAct::Set {
                    row,
                    item: r.read(16)? as u16,
                    lot: r.read(16)? as u16,
                    price: r.read(16)? as u16,
                },
                sim_core::shop::SHOP_OP_CLEAR => ShopAct::Clear { row },
                sim_core::shop::SHOP_OP_BUY => ShopAct::Buy {
                    row,
                    times: r.read(5)? as u8,
                    terms: sim_core::shop::ShopOffer {
                        item: r.read(16)? as u16,
                        lot: r.read(16)? as u16,
                        price: r.read(16)? as u16,
                    },
                },
                _ => return Err(WireError::Malformed),
            };
            if key == 0 || !shop_act_ok(&act) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Shop { key, act }
        }
        ACT_WHEEL => {
            let colour = r.read(WHEEL_COLOUR_BITS)? as u8;
            let stake = r.read(WHEEL_STAKE_BITS)? as u16;
            if !wheel_ok(colour, stake) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Wheel { colour, stake }
        }
        ACT_SLOTS => {
            let machine = r.read(SLOT_MACHINE_BITS)? as u8;
            let mult = r.read(SLOT_MULT_BITS)? as u8;
            if !slots_ok(machine, mult) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Slots { machine, mult }
        }
        ACT_SIT => {
            let seat = r.read(SEAT_BITS)? as u8;
            if !sit_ok(seat) {
                return Err(WireError::Malformed);
            }
            ActionMsg::Sit { seat }
        }
        ACT_TEAM => {
            let op = r.read(TEAM_OP_BITS)? as u8;
            if op > TEAM_OP_MAX {
                return Err(WireError::Malformed);
            }
            ActionMsg::Team {
                op,
                target: r.read(32)?,
            }
        }
        ACT_RESPAWN => {
            let on_bag = r.read_bit()?;
            if r.read_bit()? {
                let cx = r.read(BUILD_CELL_BITS)? as u16;
                let cz = r.read(BUILD_CELL_BITS)? as u16;
                let level = r.read(BUILD_LEVEL_BITS)? as u8;
                if !on_bag
                    || cx as usize >= sim_core::limits::MAX_BUILD_COORD
                    || cz as usize >= sim_core::limits::MAX_BUILD_COORD
                    || level as usize >= sim_core::limits::MAX_BUILD_SOCKETS
                {
                    return Err(WireError::Malformed);
                }
                ActionMsg::RespawnAt { cx, cz, level }
            } else {
                ActionMsg::Respawn { on_bag }
            }
        }
        ACT_MOVE => {
            let cont = r.read(32)?;
            let from_kind = r.read(CONT_KIND_BITS)? as u8;
            let from_slot = r.read(ACTION_SLOT_BITS)? as u8;
            let to_kind = r.read(CONT_KIND_BITS)? as u8;
            let to_slot = r.read(ACTION_SLOT_BITS)? as u8;
            let count = r.read(MOVE_COUNT_BITS)? as u16;
            // Two bits hold three kinds and five hold thirty slots, so both
            // have forgeable values above the live range; a zero count is
            // forgeable too. The same-slot ask is *not* refused here — it
            // is a legal shape and an illegal move, so the sim owns it and
            // answers with a reason the player can be shown. A box slot
            // past that box's own width takes the same route:
            // the shape is legal, the address is not, and the sim says so.
            if from_kind > sim_core::inventory::CONT_MAX
                || to_kind > sim_core::inventory::CONT_MAX
                || from_slot as usize >= sim_core::limits::INV_SLOTS
                || to_slot as usize >= sim_core::limits::INV_SLOTS
                || count == 0
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::Move {
                cont,
                from_kind,
                from_slot,
                to_kind,
                to_slot,
                count,
            }
        }
        ACT_CONTAINER => {
            let kind = r.read(CONT_KIND_BITS)? as u8;
            let cont = r.read(32)?;
            // Two bits held three kinds until v37, when `CONT_WORLD` took
            // value 3 and saturated the field — so the `kind > CONT_MAX`
            // below refuses nothing today and is kept for the widening
            // that makes it live again (`CONT_KIND_BITS`, and the
            // saturation assert in this file's `action_container` test).
            // The handle is *not* range-checked and deliberately: a bag id and
            // a packed box address have no shape a decoder could tell apart
            // from a wrong one, and "that container does not exist" is a
            // fact only the sim's stores hold. The server answers it by
            // sending no contents, never by refusing the frame — refusing
            // it here would end the session, which is the disconnect the
            // container verbs exist to never cause (`inventory.rs`).
            //
            // What *is* checked is the one cross-field rule: a close names
            // no container. A handle riding a `CONT_SELF` close is a client
            // that thinks it is opening something, and letting it decode
            // would leave the two ends disagreeing about what is open.
            if kind > sim_core::inventory::CONT_MAX
                || (kind == sim_core::inventory::CONT_SELF && cont != 0)
            {
                return Err(WireError::Malformed);
            }
            ActionMsg::Container { kind, cont }
        }
        _ => return Err(WireError::Malformed),
    };
    expect_zero_padding(&mut r)?;
    Ok(msg)
}

// ---------------------------------------------------------------------------
// Input datagram (C→S)
// ---------------------------------------------------------------------------

/// One input datagram: the Gaffer ack header plus the client's unacked
/// input tail (NETCODE.md §3). Frames are seq-consecutive, oldest first;
/// `push` enforces it so the wire can carry one seq for all of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputDatagram {
    /// Newest snapshot tick **applied** (low 16 bits, wrap-compare). An
    /// ack means applied, not merely received: a stale snapshot the client
    /// discarded is never acked, so the server's mirror of what the client
    /// knows (its delta baseline) folds exactly the acked set.
    pub snapshot_ack: u16,
    /// Bit n set ⇒ snapshot tick `snapshot_ack − n − 1` also applied.
    pub ack_bits: u32,
    /// The client's current playout delay in ticks — how far in the past
    /// it renders remote bodies — **4 bits, saturating at 15** (netcode v2
    /// S5, wire v61). The server clamps it to the shared rails
    /// (`PLAYOUT_MIN/MAX_TICKS`) before lag-comp favour prices it, so a
    /// forged value buys nothing an honest client at max jitter would not
    /// get. This replaced `first_client_tick:32` — a field nothing on the
    /// server ever read, kept only because removing it was a layout
    /// change; a bump that adds a field is the one free moment to reclaim
    /// one, and 28 of its bits come off every input datagram with it.
    pub playout_ticks: u8,
    frames: [InputFrame; MAX_INPUT_FRAMES],
    frame_count: u8,
}

impl InputDatagram {
    pub fn new(snapshot_ack: u16, ack_bits: u32, playout_ticks: u8) -> Self {
        Self {
            snapshot_ack,
            ack_bits,
            playout_ticks: playout_ticks.min(0xF),
            frames: [InputFrame::default(); MAX_INPUT_FRAMES],
            frame_count: 0,
        }
    }

    /// Append the next unacked frame. Refuses past `MAX_INPUT_FRAMES`
    /// (policy: the *client* drops its oldest before pushing — the cap is
    /// on the datagram, not the intent) and refuses a seq gap (`Malformed`)
    /// because the wire reconstructs seqs from the first one.
    pub fn push(&mut self, frame: InputFrame) -> Result<(), WireError> {
        let n = self.frame_count as usize;
        if n >= MAX_INPUT_FRAMES {
            return Err(WireError::Cap);
        }
        if n > 0 && frame.seq != self.frames[n - 1].seq.wrapping_add(1) {
            return Err(WireError::Malformed);
        }
        self.frames[n] = frame;
        self.frame_count += 1;
        Ok(())
    }

    pub fn frames(&self) -> &[InputFrame] {
        &self.frames[..self.frame_count as usize]
    }
}

pub fn encode_input(dg: &InputDatagram, buf: &mut [u8]) -> Result<usize, WireError> {
    let mut w = BitWriter::new(buf);
    w.write(KIND_INPUT, KIND_BITS)?;
    w.write(dg.snapshot_ack as u32, 16)?;
    w.write(dg.ack_bits, 32)?;
    w.write(dg.playout_ticks.min(0xF) as u32, 4)?;
    let frames = dg.frames();
    w.write(frames.len() as u32, FRAME_COUNT_BITS)?;
    if let Some(first) = frames.first() {
        w.write(first.seq as u32, 16)?;
        for f in frames {
            if f.sel as usize >= HOTBAR_SLOTS {
                return Err(WireError::Range);
            }
            w.write(f.buttons as u32, 8)?;
            w.write(f.yaw as u32, 16)?;
            w.write(f.pitch as u32, 8)?;
            w.write(f.pitch_fine as u8 as u32, 8)?;
            w.write(f.move_x as u8 as u32, 8)?;
            w.write(f.move_z as u8 as u32, 8)?;
            w.write(f.sel as u32, SEL_BITS)?;
        }
    }
    Ok(w.finish())
}

/// **The button octet decodes whole, and that is a decision, not an
/// omission** (NOW.md §5b / §5c, decided 2026-08-17). Bits 4–7 name no
/// button (`sim_core::input::BTN_MASK`) and the domain refusal lives one
/// layer up, in the server's `accept_input` (`server/net.rs`), which
/// drops the whole datagram and counts it **attributably**
/// (`input_dg_forged`) — refusing here would re-route that to the generic
/// decode-error counter and tell the operator nothing about forgery,
/// while dropping exactly the same datagram. Masking the bits off here is
/// the one wrong answer: a silently narrowed octet is the silent
/// reinterpretation this repo's posture forbids, and it would hide the
/// forgery the wall exists to count
/// (`an_unmeant_button_bit_survives_the_codec_unmasked` pins this).
///
/// `sel` is different on purpose, not by neglect: 6–7 are unencodable
/// (`encode_input` refuses them), so the decode refusal mirrors the
/// encode refusal exactly — the codec staying total over its own output.
/// `buttons` has no encode-side mask because a *new* button bit is a
/// `PROTO_VER` bump with no layout change (`input.rs`'s v22 note), and
/// the codec is the one layer that should not have to know which bits
/// are meant this version.
pub fn decode_input(buf: &[u8]) -> Result<InputDatagram, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_INPUT {
        return Err(WireError::Malformed);
    }
    let snapshot_ack = r.read(16)? as u16;
    let ack_bits = r.read(32)?;
    let playout_ticks = r.read(4)? as u8;
    let count = r.read(FRAME_COUNT_BITS)? as usize;
    if count > MAX_INPUT_FRAMES {
        return Err(WireError::Malformed);
    }
    let mut dg = InputDatagram::new(snapshot_ack, ack_bits, playout_ticks);
    if count > 0 {
        let first_seq = r.read(16)? as u16;
        for i in 0..count {
            let frame = InputFrame {
                seq: first_seq.wrapping_add(i as u16),
                buttons: r.read(8)? as u8,
                yaw: r.read(16)? as u16,
                pitch: r.read(8)? as u8,
                pitch_fine: r.read(8)? as u8 as i8,
                move_x: r.read(8)? as u8 as i8,
                move_z: r.read(8)? as u8 as i8,
                sel: r.read(SEL_BITS)? as u8,
            };
            if frame.sel as usize >= HOTBAR_SLOTS {
                return Err(WireError::Malformed);
            }
            // Cannot fail: count ≤ cap, seqs consecutive by construction.
            dg.push(frame)?;
        }
    }
    expect_zero_padding(&mut r)?;
    Ok(dg)
}

// ---------------------------------------------------------------------------
// Snapshot datagram (S→C)
// ---------------------------------------------------------------------------

/// The time-dilation nudge, 2 bits in every snapshot header (NETCODE.md §4,
/// the Overwatch scheme).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Nudge {
    #[default]
    Ok = 0,
    Faster = 1,
    Slower = 2,
    HardResync = 3,
}

impl Nudge {
    fn from_bits(v: u32) -> Self {
        match v {
            1 => Nudge::Faster,
            2 => Nudge::Slower,
            3 => Nudge::HardResync,
            _ => Nudge::Ok,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotHeader {
    /// Server tick, low 32 bits (4.5 years at 30 Hz before wrap).
    pub tick: u32,
    /// 0 ⇒ zero-state baseline (all records absolute); else the baseline
    /// is the client's acked state at `tick − baseline_age`. The sent-state
    /// ring is 32 snapshots ≈ 64 ticks (NETCODE.md §3), well inside u8.
    pub baseline_age: u8,
    /// Newest input seq the sim executed for this client — drives
    /// prediction reconciliation (DESIGN.md §5.6).
    pub last_executed_seq: u16,
    pub nudge: Nudge,
    /// Post-consume input-buffer depth this tick, **4 bits, saturating at
    /// 15** (netcode v2). The buffer caps at `INPUT_BUFFER_CAP` (16), so
    /// the one unrepresentable value reads as its neighbor — a stated
    /// policy on a gauge, not the silent range clamp this codec refuses
    /// for sim values: 15 already means "far past every threshold that
    /// matters" (`INPUT_THROTTLE_DEPTH` is 6). The client's dilation
    /// controller steers on this number where it used to follow `nudge`'s
    /// 2-bit quantization of it.
    pub buffered_depth: u8,
    /// Consecutive ticks the sim has covered for a missing frame by
    /// re-running the last real one decayed (`sim_core::input::decay_frame`)
    /// — **3 bits, saturating at 7**, and ≥ `DECAY_STEPS` (3) means the
    /// stand-in is fully spent and the body stands still. Zero on every
    /// fed tick. Diagnostics and honesty, not control: the client cannot
    /// replay ghosts it may never hear about (a starved link is a lossy
    /// link), so reconcile absorbs them instead.
    pub repeat_count: u8,
}

/// One class-D entity as the wire sees it: the quantized body (the sim
/// runs on exactly these values — NETCODE.md §3) plus view yaw/pitch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityState {
    pub id: u32,
    /// Position in world-absolute quanta (3 cm x/z, 1 cm y — `movement.rs`).
    pub qx: i32,
    pub qy: i32,
    pub qz: i32,
    /// Vertical velocity in 1 cm/s quanta; 0 rides the at-rest bit.
    pub qvy: i32,
    pub grounded: bool,
    /// **Nobody is driving this body.** One bit, sent on every record —
    /// absolute and delta alike, beside `grounded` — because it is the
    /// difference between a player and a target and a client that guessed
    /// wrong about it would draw the wrong thing at the one moment it
    /// matters.
    ///
    /// Deliberately not delta-gated behind a `changed` flag like the look
    /// angle. It flips exactly twice in a body's life (a disconnect, a
    /// return), so a change flag would spend a bit to save a bit and add a
    /// state the decoder could get out of step on; unconditional is one
    /// bit, always right, and reads the same in both encoders.
    pub sleeping: bool,
    /// **This body has been killed and has not respawned yet.** One bit,
    /// sent on every record beside [`Self::sleeping`] and for the same
    /// reason at one remove: a corpse keeps its slot, its position and its
    /// facing until its owner leaves the death screen (`sim-core/world.rs`
    /// `die` — the screen is waiting on it), so without this bit a client
    /// draws a killed player standing idle. The one thing a fight has to
    /// be able to read is whether the person in front of you is still in
    /// it, and every other fact on this record says "yes".
    ///
    /// Unconditional rather than delta-gated, exactly as `sleeping` is: it
    /// flips twice per death, so a change flag would spend a bit to save a
    /// bit and add a state the decoder could fall out of step on.
    ///
    /// **A corpse is not a target and that is what makes it safe to draw
    /// lying down.** `combat::strike`, `ranged` and `charge`'s blast all
    /// skip `hp == 0`, and players do not collide with each other, so the
    /// pose the client picks for this bit cannot disagree with any volume
    /// the server tests — which is the objection that keeps a *sleeper*
    /// standing (`client/render/anim.rs`).
    pub dead: bool,
    /// **This body is down and not dead** (wounded v0, wire v63): a lethal
    /// blow from an eligible source laid it on the ground for most of a
    /// minute (`sim-core/wound.rs`; `reference/WOUNDED.md` §9). One bit,
    /// sent on every record beside [`Self::dead`] and for its reason at
    /// one remove: the body keeps its slot, its position and its facing,
    /// moves at a crawl, and without this bit a client draws it walking
    /// upright at a third of a walk's speed — which reads as lag, not as
    /// a person on the ground you could finish or spare.
    ///
    /// Unconditional rather than delta-gated, exactly as `sleeping` and
    /// `dead` are: it flips twice per down at most, so a change flag would
    /// spend a bit to save a bit. A state and not an event for `dead`'s
    /// reason too — a body entering AOI mid-crawl has to be able to learn
    /// it, and `EV_WOUNDED` is own-fact and already spent.
    ///
    /// **A downed body IS a target**, unlike a corpse: it has hp, the
    /// funnel debits it, and the next lethal blow makes the corpse. The
    /// client's pose for this bit is the fallen one, and the sim still
    /// tests the standing capsule against it — the same gap `sleeping`
    /// has, accepted the same way for a body that lasts under a minute.
    pub wounded: bool,
    /// **This body is crouched** (wire v83): `sim_core::world::Player::
    /// crouched` — the crouch held, on its feet, alive and upright. The sim
    /// scores hits against a crouch's shorter cylinder, so a client drawing
    /// it standing would show a head where no head is. Unconditional beside
    /// [`Self::wounded`], for its reason: a body entering AOI mid-crouch has
    /// to be able to learn it.
    ///
    /// **On an animal (v99) it is the brain's hunt** — `AiState::Chase`,
    /// `Attack` or `Orbit` — because an animal never crouches and the client
    /// voices a hunting animal differently from a grazing one
    /// (`sound::voice`). A widened meaning, so the version turned.
    pub crouched: bool,
    /// **This body sits in a casino seat** (wire v130,
    /// `sim_core::world::Player::seat`): the client draws it sitting, facing
    /// the seat it is on, which is the seat at its feet. Carried for
    /// [`Self::crouched`]'s reason; a sitter is at rest (`qvy == 0`), and an
    /// absolute record spends the bit only then.
    pub seated: bool,
    pub yaw: u16,
    pub pitch: u8,
    /// **What this body is holding**, as the content item id in its
    /// selected hotbar slot, or `None` for an empty hand.
    ///
    /// The item id and not a model index, because the alternative is a
    /// *client* table on the wire: `client/ui/hold.rs`'s `HELD_MODELS` is
    /// keyed on the normalised display name and its doc already refuses
    /// this — "an item→model id on the wire, which is wall 6 for a fact
    /// the client can already derive". The catalog crosses the wire
    /// already, so an id is a fact both ends hold and a row index is a
    /// second authority for the same thing.
    ///
    /// **`Option` rather than a sentinel, and that is the field's one
    /// design decision.** `EntityState::default()` fills a baseline buffer
    /// in two places (`server/core.rs`, and every golden's zero baseline),
    /// and a `u16` sentinel would have to be *typed* into each of them —
    /// a derived `Default` would say `held: 0`, which is not "empty hand",
    /// it is item id 0. The wire still spends a sentinel
    /// ([`HELD_NONE`]) because bits have no niche; the type is what keeps
    /// the default honest.
    ///
    /// Delta-gated behind one `hand_changed` bit, unlike
    /// [`Self::sleeping`] and [`Self::dead`] — and the difference is
    /// arithmetic, not taste. Those are one bit each, so a change flag
    /// would spend a bit to save a bit; this pair is eight, so the flag
    /// spends one to save eight on every record of every body that did
    /// not switch hotbar slots this snapshot, which is nearly all of them.
    /// Same shape as `look_changed`, which is here for the same reason.
    pub held: Option<u16>,
    /// **And it is on fire.** `sim-core/light.rs` `is_lit` — the latch,
    /// the content row and the fuel, resolved server-side once a tick.
    ///
    /// Derived on the server and sent, rather than derived on the client
    /// from [`Self::held`], because two of `is_lit`'s three facts are
    /// *not* on this record: the `BTN_LIGHT` latch is the holder's own
    /// input and the stack's `cond` is the holder's own inventory.
    /// `SUB_INV` carries condition for your own bag and nobody else's, so
    /// a client asked to derive this would have to guess, and the guess it
    /// would make is "a torch is always lit" — which is the whole of
    /// `ALPHA.md` §1's disclosure running backwards.
    pub lit: bool,
    /// The skin the held item wears (`ItemStack::skin`, skins v0): a
    /// catalog id, 0 for its own look. The third hand fact, behind the same
    /// `hand_changed` flag, and a **presence bit** ahead of the id — nearly
    /// every hand on the island is unskinned, so it costs one bit there and
    /// seventeen only where someone paid for it. Meaningless with an empty
    /// hand, and sent as 0 then.
    pub held_skin: u16,
    /// The attachments on the held gun (v144, `combat::GunState::mods`):
    /// a bit per catalog `ModRow`, so a scope, a silencer, a laser or a
    /// light is drawn on someone else's rifle. Behind a presence bit like
    /// the skin: an unmodded hand pays one bit.
    pub held_mods: u8,
    /// The gun's light key is down (`BTN_LIGHT`), with attachments on it:
    /// its lasersight's dot and its flashlight's beam show, to everyone, as
    /// Rust's do. Only with `held_mods`, so one hand has one encoding.
    pub beam: bool,
}

impl EntityState {
    /// The zero record: at the origin, on the ground, awake, alive,
    /// **empty-handed and unlit**.
    ///
    /// A `const` and not only a `Default` because the baseline buffers are
    /// fixed arrays (`server/core.rs`, `goldens.rs`) and one of them wants
    /// to be built in a const context; both spellings resolve here, so
    /// there is one place that decides what an unfilled record claims.
    pub const EMPTY: Self = Self {
        id: 0,
        qx: 0,
        qy: 0,
        qz: 0,
        qvy: 0,
        grounded: false,
        sleeping: false,
        dead: false,
        wounded: false,
        crouched: false,
        seated: false,
        yaw: 0,
        pitch: 0,
        held: None,
        lit: false,
        held_skin: 0,
        held_mods: 0,
        beam: false,
    };
}

impl Default for EntityState {
    /// **Hand-written, and that is the point** — see [`Self::held`]. A
    /// derived `Default` fills `held` with `Some`-shaped nothing in the
    /// `u16` spelling this field deliberately does not use; here the empty
    /// hand is the default because [`Self::EMPTY`] says so once.
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Incremental snapshot encoder — the priority-fill loop's tool
/// (DESIGN.md §5.5): removals first, then entities best-first; an
/// `Overflow` cleanly rolls back the record that didn't fit and the
/// caller sheds it (it stays accumulated and wins soon). The budget IS
/// the buffer: hand it `DATAGRAM_BUDGET_BYTES` and overflow is the gate.
pub struct SnapshotEncoder<'a, 'b> {
    w: BitWriter<'a>,
    baseline: &'b [EntityState],
    has_baseline: bool,
    /// Open-addressed id → baseline record, built once in `begin`. Slot
    /// holds `index + 1`; 0 is empty, which is why the table can be bytes
    /// (`MAX_SNAPSHOT_ENTITIES` is 64, so an index+1 never reaches 255).
    ///
    /// **This replaces a linear scan of the baseline per entity, which was
    /// quadratic in the one number the whole snapshot design caps.** Every
    /// `add_entity` used to walk the baseline looking for the same id;
    /// a full snapshot against a full baseline is 64 × 64 comparisons, per
    /// client, at the snapshot cadence — measured 2026-08-11 as ~10 % of
    /// every instruction the shard executed at `MAX_PLAYERS`
    /// (`server/src/bin/profile.rs`).
    ///
    /// **No byte on the wire moves**, which is the only reason it may
    /// land: this changes how the baseline record is *found*, never what is
    /// written once it is found, so `test_protocol_golden` is the proof.
    /// Duplicate ids — which a snapshot cannot hold, but the type does not
    /// forbid — resolve to the same record `iter().find` returned: inserts
    /// walk the probe chain in order, so the earliest occupies the earlier
    /// slot and a lookup meets it first.
    bl_index: [u8; BASELINE_INDEX_SLOTS],
    removed_count_at: usize,
    entity_count_at: usize,
    removed: u32,
    entities: u32,
    entity_started: bool,
    /// An overflow datagram ([`Self::begin_more`]): no removed count to
    /// patch, and no removals to take.
    more: bool,
}

/// Slots in `SnapshotEncoder::bl_index`: a power of two at twice
/// `MAX_SNAPSHOT_ENTITIES`, so the table never passes half load and the
/// probe stays short. Derived, not a knob.
const BASELINE_INDEX_SLOTS: usize = MAX_SNAPSHOT_ENTITIES * 2;
const _: () = assert!(
    BASELINE_INDEX_SLOTS.is_power_of_two() && MAX_SNAPSHOT_ENTITIES < 255,
    "the baseline index masks with SLOTS-1 and stores index+1 in a byte"
);

/// Home slot for an entity id. The Fibonacci mix `collide::ColIndex` and
/// `occupy::SlotCache` already use, for the reason they use it: player ids
/// are minted `player_id(generation, slot)` and mob ids share a high tag, so
/// the low bits alone would pile a whole class onto one line.
#[inline]
fn bl_home(id: u32) -> usize {
    (id.wrapping_mul(2_654_435_761) >> 16) as usize & (BASELINE_INDEX_SLOTS - 1)
}

impl<'a, 'b> SnapshotEncoder<'a, 'b> {
    /// `baseline` is the client's acked entity set at `tick −
    /// baseline_age`. Zero-state (`baseline_age == 0`) has no entities by
    /// definition, so a non-empty baseline with it is refused — that
    /// mismatch is a server bug surfacing, not a case to paper over.
    pub fn begin(
        buf: &'a mut [u8],
        header: &SnapshotHeader,
        baseline: &'b [EntityState],
    ) -> Result<Self, WireError> {
        if header.baseline_age == 0 && !baseline.is_empty() {
            return Err(WireError::Malformed);
        }
        // A baseline is a snapshot that was **sent**, and `add_entity`
        // refuses past `MAX_SNAPSHOT_ENTITIES`, so a longer one cannot
        // exist and is a caller bug. Refused rather than truncated, for
        // the reason above it: silently indexing the first 64 and letting
        // the tail encode absolute would still produce a legal datagram,
        // which is exactly how a caller with a broken baseline would never
        // find out. It is also what makes `bl_index`'s half-load argument a
        // checked precondition instead of a comment.
        if baseline.len() > MAX_SNAPSHOT_ENTITIES {
            return Err(WireError::Cap);
        }
        let mut w = BitWriter::new(buf);
        w.write(KIND_SNAPSHOT, KIND_BITS)?;
        w.write(header.tick, 32)?;
        w.write(header.baseline_age as u32, 8)?;
        w.write(header.last_executed_seq as u32, 16)?;
        w.write(header.nudge as u32, 2)?;
        w.write(header.buffered_depth.min(0xF) as u32, 4)?;
        w.write(header.repeat_count.min(0x7) as u32, 3)?;
        let removed_count_at = w.bit_pos();
        w.write(0, COUNT_BITS)?;
        let entity_count_at = w.bit_pos();
        w.write(0, COUNT_BITS)?;
        // The baseline index, filled only when there is a baseline to index
        // — a zero-state snapshot has none by definition and would pay a
        // table for nothing. The length check above is what bounds the fill
        // at half the table's slots, so an empty slot always exists and
        // both probe loops terminate.
        let has_baseline = header.baseline_age != 0;
        let mut bl_index = [0u8; BASELINE_INDEX_SLOTS];
        if has_baseline {
            for (i, e) in baseline.iter().enumerate() {
                let mut ix = bl_home(e.id);
                while bl_index[ix] != 0 {
                    ix = (ix + 1) & (BASELINE_INDEX_SLOTS - 1);
                }
                bl_index[ix] = (i + 1) as u8;
            }
        }
        Ok(Self {
            w,
            baseline,
            has_baseline,
            bl_index,
            removed_count_at,
            entity_count_at,
            removed: 0,
            entities: 0,
            entity_started: false,
            more: false,
        })
    }

    /// A snapshot overflow datagram for `tick` (v121): part `part` of the
    /// tick, `1 ..= 3`, carrying absolute records only. The module header
    /// has the layout and why it never deltas.
    pub fn begin_more(buf: &'a mut [u8], tick: u32, part: u8) -> Result<Self, WireError> {
        if part == 0 || part as u32 >= 1 << SNAPSHOT_PART_BITS {
            return Err(WireError::Range);
        }
        let mut w = BitWriter::new(buf);
        w.write(KIND_SNAPSHOT_MORE, KIND_BITS)?;
        w.write(tick, 32)?;
        w.write(part as u32, SNAPSHOT_PART_BITS)?;
        let entity_count_at = w.bit_pos();
        w.write(0, COUNT_BITS)?;
        Ok(Self {
            w,
            baseline: &[],
            has_baseline: false,
            bl_index: [0; BASELINE_INDEX_SLOTS],
            removed_count_at: 0,
            entity_count_at,
            removed: 0,
            entities: 0,
            entity_started: false,
            more: true,
        })
    }

    /// Which baseline record carries `id`, or `None`. What
    /// `baseline.iter().find(|b| b.id == id)` answered, in a probe.
    ///
    /// An index rather than the record, so the caller can copy the record
    /// out and stop borrowing `self` — `encode_delta` needs `&mut self`,
    /// and `EntityState` is `Copy` precisely so that costs nothing. The
    /// probe terminates because `begin` never inserts more than
    /// `MAX_SNAPSHOT_ENTITIES` entries into twice as many slots, so an
    /// empty slot always exists to stop on.
    #[inline]
    fn baseline_ix(&self, id: u32) -> Option<usize> {
        let mut ix = bl_home(id);
        loop {
            let slot = self.bl_index[ix];
            if slot == 0 {
                return None;
            }
            let i = slot as usize - 1;
            if self.baseline[i].id == id {
                return Some(i);
            }
            ix = (ix + 1) & (BASELINE_INDEX_SLOTS - 1);
        }
    }

    /// An entity that left the interest set. Must precede every
    /// `add_entity` (wire order); capped like the set itself.
    pub fn add_removed(&mut self, id: u32) -> Result<(), WireError> {
        if self.entity_started || self.more {
            return Err(WireError::Order);
        }
        if self.removed as usize >= MAX_SNAPSHOT_ENTITIES {
            return Err(WireError::Cap);
        }
        let mark = self.w.bit_pos();
        if let Err(e) = self.w.write(id, 32) {
            self.w.rewind_to(mark);
            return Err(e);
        }
        self.removed += 1;
        Ok(())
    }

    /// Add one entity, delta-encoded against the baseline when it's there
    /// and the motion fits the delta widths, absolute otherwise. On
    /// `Overflow` the record is rolled back whole; the encoder stays
    /// usable (a smaller record may still fit).
    pub fn add_entity(&mut self, e: &EntityState) -> Result<(), WireError> {
        self.entity_started = true;
        if self.entities as usize >= MAX_SNAPSHOT_ENTITIES {
            return Err(WireError::Cap);
        }
        check_ranges(e)?;
        let mark = self.w.bit_pos();
        if let Err(err) = self.encode_entity(e) {
            self.w.rewind_to(mark);
            return Err(err);
        }
        self.entities += 1;
        Ok(())
    }

    fn encode_entity(&mut self, e: &EntityState) -> Result<(), WireError> {
        if self.has_baseline {
            if let Some(i) = self.baseline_ix(e.id) {
                let b = self.baseline[i];
                let dx = e.qx as i64 - b.qx as i64;
                let dy = e.qy as i64 - b.qy as i64;
                let dz = e.qz as i64 - b.qz as i64;
                let fits = |d: i64, bias: i32, bits: u32| -> bool {
                    d + bias as i64 >= 0 && d + (bias as i64) < (1i64 << bits)
                };
                if fits(dx, DPOS_XZ_BIAS, DPOS_XZ_BITS)
                    && fits(dy, DPOS_Y_BIAS, DPOS_Y_BITS)
                    && fits(dz, DPOS_XZ_BIAS, DPOS_XZ_BITS)
                {
                    return self.encode_delta(e, &b, i, dx, dy, dz);
                }
            }
            self.w.write_bit(false)?; // is_delta
        }
        self.w.write(e.id, 32)?;
        self.encode_absolute(e)
    }

    fn encode_delta(
        &mut self,
        e: &EntityState,
        b: &EntityState,
        row: usize,
        dx: i64,
        dy: i64,
        dz: i64,
    ) -> Result<(), WireError> {
        let pos_changed = dx != 0 || dy != 0 || dz != 0;
        let vel_changed = e.qvy != b.qvy;
        let look_changed = e.yaw != b.yaw || e.pitch != b.pitch;
        // One flag over both hand facts, not two. They move together in
        // every case that matters — a hotbar switch changes what is held
        // and puts the flame out in the same tick — and a torch that
        // burns out changes `lit` alone, which is one flag either way.
        let hand_changed = e.held != b.held
            || e.lit != b.lit
            || e.held_skin != b.held_skin
            || e.held_mods != b.held_mods
            || e.beam != b.beam;
        // is_delta, the baseline row, then the ten flags in one write:
        // LSB-first, so packing them low bit first is the same bits as
        // writing each in turn.
        self.w.write(1 | (row as u32) << 1, 1 + BASELINE_IX_BITS)?;
        let flags = [
            pos_changed,
            vel_changed,
            look_changed,
            hand_changed,
            e.grounded,
            e.sleeping,
            e.dead,
            e.wounded,
            e.crouched,
            e.seated,
        ];
        self.w.write(pack_bits(&flags), flags.len() as u32)?;
        if pos_changed {
            self.w
                .write((dx + DPOS_XZ_BIAS as i64) as u32, DPOS_XZ_BITS)?;
            self.w
                .write((dy + DPOS_Y_BIAS as i64) as u32, DPOS_Y_BITS)?;
            self.w
                .write((dz + DPOS_XZ_BIAS as i64) as u32, DPOS_XZ_BITS)?;
        }
        if vel_changed {
            self.write_vel(e.qvy)?;
        }
        if look_changed {
            self.w.write(e.yaw as u32, 16)?;
            self.w.write(e.pitch as u32, 8)?;
        }
        if hand_changed {
            self.write_hand(e)?;
        }
        Ok(())
    }

    /// The absolute fields after the id. Where a delta could stand, the
    /// caller has already written is_delta = 0 ahead of the id; a
    /// zero-state snapshot and an overflow datagram have no baseline, so
    /// every record is absolute and the bit says nothing (v135: the bit the
    /// 8-bit held field needed back to keep the zero-state cap inside the
    /// budget).
    fn encode_absolute(&mut self, e: &EntityState) -> Result<(), WireError> {
        self.w.write(e.qx as u32, POS_XZ_BITS)?;
        self.w.write((e.qy + POS_Y_BIAS) as u32, POS_Y_BITS)?;
        self.w.write(e.qz as u32, POS_XZ_BITS)?;
        let flags = [e.grounded, e.sleeping, e.dead, e.wounded, e.crouched];
        self.w.write(pack_bits(&flags), flags.len() as u32)?;
        self.write_vel(e.qvy)?;
        // A sitter is at rest (`check_ranges`), so the bit rides behind the
        // at-rest flag and a moving body's record costs what it always did.
        if e.qvy == 0 {
            self.w.write_bit(e.seated)?;
        }
        self.w.write(e.yaw as u32, 16)?;
        self.w.write(e.pitch as u32, 8)?;
        self.write_hand(e)?;
        Ok(())
    }

    /// The hand, both facts, in the order the decoder reads them.
    /// `check_ranges` has already refused an id this field cannot hold,
    /// so the `unwrap_or` below is the sentinel and never a truncation.
    fn write_hand(&mut self, e: &EntityState) -> Result<(), WireError> {
        self.w
            .write(e.held.unwrap_or(HELD_NONE) as u32, HELD_BITS)?;
        self.w.write_bit(e.lit)?;
        // One bit for "anything more" (v144), so the plain hand nearly
        // every body carries costs what it did before attachments: the
        // worst-case keyframe sits a byte under the datagram budget.
        let extras = e.held_skin != 0 || e.held_mods != 0;
        self.w.write_bit(extras)?;
        if extras {
            self.w.write_bit(e.held_skin != 0)?;
            if e.held_skin != 0 {
                self.w.write(e.held_skin as u32, 16)?;
            }
            self.w.write_bit(e.held_mods != 0)?;
            if e.held_mods != 0 {
                self.w.write(e.held_mods as u32, 8)?;
                self.w.write_bit(e.beam)?;
            }
        }
        Ok(())
    }

    fn write_vel(&mut self, qvy: i32) -> Result<(), WireError> {
        let at_rest = qvy == 0;
        self.w.write_bit(at_rest)?;
        if !at_rest {
            self.w.write((qvy + VEL_BIAS) as u32, VEL_BITS)?;
        }
        Ok(())
    }

    /// Patch the counts, return the encoded byte length.
    pub fn finish(mut self) -> Result<usize, WireError> {
        if !self.more {
            self.w
                .patch(self.removed_count_at, self.removed, COUNT_BITS)?;
        }
        self.w
            .patch(self.entity_count_at, self.entities, COUNT_BITS)?;
        Ok(self.w.finish())
    }
}

/// Flags packed first-is-lowest, the order `BitWriter` lays bits down.
#[inline]
fn pack_bits(flags: &[bool]) -> u32 {
    flags
        .iter()
        .enumerate()
        .fold(0, |acc, (i, &f)| acc | (f as u32) << i)
}

/// Absolute-record range check, up front so a `Range` refusal never needs
/// a rollback and delta eligibility never hides an unencodable state.
fn check_ranges(e: &EntityState) -> Result<(), WireError> {
    let in_window = |v: i64, bias: i32, bits: u32| -> bool {
        v + bias as i64 >= 0 && v + (bias as i64) < (1i64 << bits)
    };
    if !in_window(e.qx as i64, 0, POS_XZ_BITS)
        || !in_window(e.qy as i64, POS_Y_BIAS, POS_Y_BITS)
        || !in_window(e.qz as i64, 0, POS_XZ_BITS)
        || !in_window(e.qvy as i64, VEL_BIAS, VEL_BITS)
    {
        return Err(WireError::Range);
    }
    // The hand, checked here for the reason the header states: up front,
    // so a `Range` refusal never needs a rollback. An id at or past
    // `MAX_ITEM_DEFS` is not a truncation risk — it would fit eight bits
    // — it is a value the sim cannot mean, and the decoder refuses the
    // same band, so the two ends agree about what is representable.
    if e.held.is_some_and(|h| h as usize >= MAX_ITEM_DEFS) {
        return Err(WireError::Range);
    }
    // A sitter is at rest: the absolute record carries `seated` only then.
    if e.seated && e.qvy != 0 {
        return Err(WireError::Range);
    }
    // A beam rides the attachments; with none it has no spelling.
    if e.beam && e.held_mods == 0 {
        return Err(WireError::Range);
    }
    Ok(())
}

/// Whole-snapshot convenience over the incremental encoder — the shape
/// tests and goldens use. `Overflow` here is an error, not a shed: callers
/// that need the fill loop use `SnapshotEncoder` directly.
pub fn encode_snapshot(
    header: &SnapshotHeader,
    removed: &[u32],
    entities: &[EntityState],
    baseline: &[EntityState],
    buf: &mut [u8],
) -> Result<usize, WireError> {
    let mut enc = SnapshotEncoder::begin(buf, header, baseline)?;
    for &id in removed {
        enc.add_removed(id)?;
    }
    for e in entities {
        enc.add_entity(e)?;
    }
    enc.finish()
}

/// A decoded snapshot: reconstructed absolute states (deltas already
/// applied onto the baseline) plus the removed-id list. Fixed storage;
/// unused tail slots stay `Default` so equality is well-defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub header: SnapshotHeader,
    removed: [u32; MAX_SNAPSHOT_ENTITIES],
    removed_count: u8,
    entities: [EntityState; MAX_SNAPSHOT_ENTITIES],
    entity_count: u8,
}

impl Snapshot {
    pub fn removed(&self) -> &[u32] {
        &self.removed[..self.removed_count as usize]
    }

    pub fn entities(&self) -> &[EntityState] {
        &self.entities[..self.entity_count as usize]
    }
}

/// A decoded snapshot overflow datagram (v121): which tick and part, and its
/// absolute records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotMore {
    pub tick: u32,
    pub part: u8,
    entities: [EntityState; MAX_SNAPSHOT_ENTITIES],
    entity_count: u8,
}

impl SnapshotMore {
    pub fn entities(&self) -> &[EntityState] {
        &self.entities[..self.entity_count as usize]
    }
}

/// Decode a snapshot overflow datagram. Total like [`decode_snapshot`];
/// every record is absolute and spends no `is_delta` bit (v135), since
/// there is no baseline to read a delta against.
pub fn decode_snapshot_more(buf: &[u8]) -> Result<SnapshotMore, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_SNAPSHOT_MORE {
        return Err(WireError::Malformed);
    }
    let tick = r.read(32)?;
    let part = r.read(SNAPSHOT_PART_BITS)? as u8;
    let entity_count = r.read(COUNT_BITS)? as usize;
    if part == 0 || entity_count > MAX_SNAPSHOT_ENTITIES {
        return Err(WireError::Malformed);
    }
    let mut more = SnapshotMore {
        tick,
        part,
        entities: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
        entity_count: entity_count as u8,
    };
    for slot in more.entities.iter_mut().take(entity_count) {
        *slot = decode_entity(&mut r, 0, &[])?;
    }
    expect_zero_padding(&mut r)?;
    Ok(more)
}

/// Header-only read, so a receiver can pick the baseline snapshot
/// (`tick − baseline_age`) out of its applied ring before the full
/// `decode_snapshot` call. Reads exactly the header bits; the body goes
/// untouched.
pub fn peek_snapshot_header(buf: &[u8]) -> Result<SnapshotHeader, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_SNAPSHOT {
        return Err(WireError::Malformed);
    }
    read_snapshot_header(&mut r)
}

fn read_snapshot_header(r: &mut BitReader) -> Result<SnapshotHeader, WireError> {
    Ok(SnapshotHeader {
        tick: r.read(32)?,
        baseline_age: r.read(8)? as u8,
        last_executed_seq: r.read(16)? as u16,
        nudge: Nudge::from_bits(r.read(2)?),
        buffered_depth: r.read(4)? as u8,
        repeat_count: r.read(3)? as u8,
    })
}

/// Decode against the baseline the header names — the **sent content** of
/// the snapshot at `tick − baseline_age`, which the client holds because
/// it applied (and therefore acked) that snapshot. Entities absent from
/// that snapshot arrive absolute; nothing is ever folded across snapshots,
/// so both sides hold byte-identical baselines by construction. Total:
/// arbitrary bytes in, `Ok` or a `WireError` out, never a panic.
pub fn decode_snapshot(buf: &[u8], baseline: &[EntityState]) -> Result<Snapshot, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_SNAPSHOT {
        return Err(WireError::Malformed);
    }
    let header = read_snapshot_header(&mut r)?;
    let removed_count = r.read(COUNT_BITS)? as usize;
    let entity_count = r.read(COUNT_BITS)? as usize;
    if removed_count > MAX_SNAPSHOT_ENTITIES || entity_count > MAX_SNAPSHOT_ENTITIES {
        return Err(WireError::Malformed);
    }
    let mut snap = Snapshot {
        header,
        removed: [0; MAX_SNAPSHOT_ENTITIES],
        removed_count: removed_count as u8,
        entities: [EntityState::default(); MAX_SNAPSHOT_ENTITIES],
        entity_count: entity_count as u8,
    };
    for slot in snap.removed.iter_mut().take(removed_count) {
        *slot = r.read(32)?;
    }
    for slot in snap.entities.iter_mut().take(entity_count) {
        *slot = decode_entity(&mut r, header.baseline_age, baseline)?;
    }
    expect_zero_padding(&mut r)?;
    Ok(snap)
}

fn decode_entity(
    r: &mut BitReader,
    baseline_age: u8,
    baseline: &[EntityState],
) -> Result<EntityState, WireError> {
    // No baseline, no delta and no bit (`encode_absolute`).
    let is_delta = baseline_age != 0 && r.read_bit()?;
    if !is_delta {
        let id = r.read(32)?;
        let qx = r.read(POS_XZ_BITS)? as i32;
        let qy = r.read(POS_Y_BITS)? as i32 - POS_Y_BIAS;
        let qz = r.read(POS_XZ_BITS)? as i32;
        let grounded = r.read_bit()?;
        let sleeping = r.read_bit()?;
        let dead = r.read_bit()?;
        let wounded = r.read_bit()?;
        let crouched = r.read_bit()?;
        let qvy = read_vel(r)?;
        let seated = if qvy == 0 { r.read_bit()? } else { false };
        let mut e = EntityState {
            id,
            qx,
            qy,
            qz,
            qvy,
            grounded,
            sleeping,
            dead,
            wounded,
            crouched,
            seated,
            yaw: r.read(16)? as u16,
            pitch: r.read(8)? as u8,
            held: read_held(r)?,
            lit: r.read_bit()?,
            held_skin: 0,
            held_mods: 0,
            beam: false,
        };
        (e.held_skin, e.held_mods, e.beam) = read_hand_extras(r)?;
        return Ok(e);
    }
    // A delta is read only against a baseline (`is_delta` above), and names
    // its row in it (v141).
    let row = r.read(BASELINE_IX_BITS)? as usize;
    let b = baseline.get(row).ok_or(WireError::Malformed)?;
    let mut e = *b;
    let pos_changed = r.read_bit()?;
    let vel_changed = r.read_bit()?;
    let look_changed = r.read_bit()?;
    let hand_changed = r.read_bit()?;
    e.grounded = r.read_bit()?;
    e.sleeping = r.read_bit()?;
    e.dead = r.read_bit()?;
    e.wounded = r.read_bit()?;
    e.crouched = r.read_bit()?;
    e.seated = r.read_bit()?;
    if pos_changed {
        // wrapping: baseline values are the decoder's own prior state, but
        // totality on arbitrary bytes must hold regardless.
        e.qx =
            b.qx.wrapping_add(r.read(DPOS_XZ_BITS)? as i32 - DPOS_XZ_BIAS);
        e.qy = b.qy.wrapping_add(r.read(DPOS_Y_BITS)? as i32 - DPOS_Y_BIAS);
        e.qz =
            b.qz.wrapping_add(r.read(DPOS_XZ_BITS)? as i32 - DPOS_XZ_BIAS);
    }
    if vel_changed {
        e.qvy = read_vel(r)?;
    }
    if look_changed {
        e.yaw = r.read(16)? as u16;
        e.pitch = r.read(8)? as u8;
    }
    if hand_changed {
        e.held = read_held(r)?;
        e.lit = r.read_bit()?;
        (e.held_skin, e.held_mods, e.beam) = read_hand_extras(r)?;
    }
    Ok(e)
}

/// The hand's extras (v144): one bit, then the skin and the held gun's
/// attachments (with its light) each behind their own. "More" with neither
/// is a second spelling of a plain hand and is refused.
fn read_hand_extras(r: &mut BitReader) -> Result<(u16, u8, bool), WireError> {
    if !r.read_bit()? {
        return Ok((0, 0, false));
    }
    let skin = read_held_skin(r)?;
    let (mods, beam) = read_held_mods(r)?;
    if skin == 0 && mods == 0 {
        return Err(WireError::Malformed);
    }
    Ok((skin, mods, beam))
}

/// The held gun's attachments and its light: a presence bit, then the mask
/// and the beam. A present 0 is a second spelling of "none" and is refused.
fn read_held_mods(r: &mut BitReader) -> Result<(u8, bool), WireError> {
    if !r.read_bit()? {
        return Ok((0, false));
    }
    match r.read(8)? as u8 {
        0 => Err(WireError::Malformed),
        m => Ok((m, r.read_bit()?)),
    }
}

/// The held item's skin: a presence bit, then the id. A present 0 is a
/// second spelling of "no skin" and is refused, so one hand has one
/// encoding.
fn read_held_skin(r: &mut BitReader) -> Result<u16, WireError> {
    if !r.read_bit()? {
        return Ok(0);
    }
    match r.read(16)? as u16 {
        0 => Err(WireError::Malformed),
        v => Ok(v),
    }
}

/// The held-item field, with the band the sim cannot mean refused.
///
/// `MAX_ITEM_DEFS..HELD_NONE` is 95 unreachable code points and a decoder
/// that accepted them would hand the renderer an id no catalog row
/// answers — a silent empty hand at best, and at worst a lookup that
/// depends on which crate's bounds check runs first.
fn read_held(r: &mut BitReader) -> Result<Option<u16>, WireError> {
    let v = r.read(HELD_BITS)? as u16;
    if v == HELD_NONE {
        return Ok(None);
    }
    if v as usize >= MAX_ITEM_DEFS {
        return Err(WireError::Range);
    }
    Ok(Some(v))
}

fn read_vel(r: &mut BitReader) -> Result<i32, WireError> {
    if r.read_bit()? {
        Ok(0)
    } else {
        Ok(r.read(VEL_BITS)? as i32 - VEL_BIAS)
    }
}

/// Strict tail: only byte padding may remain, and it must be zero — a
/// packet with trailing garbage never passes as valid.
pub(crate) fn expect_zero_padding(r: &mut BitReader) -> Result<(), WireError> {
    let rem = r.remaining_bits();
    if rem >= 8 {
        return Err(WireError::Malformed);
    }
    if rem > 0 && r.read(rem as u32)? != 0 {
        return Err(WireError::Malformed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::limits::DATAGRAM_BUDGET_BYTES;

    /// The tail of an `ACT_*` name, for `every_action_encoder_has_a_decoder`.
    /// Anything with punctuation in it is an expression that merely mentions
    /// a code, not a declaration of one.
    fn is_action_ident(s: &str) -> bool {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_uppercase() || c == '_')
    }

    fn ent(id: u32) -> EntityState {
        EntityState {
            id,
            qx: 34_000,
            qy: 900,
            qz: 34_000,
            qvy: 0,
            grounded: true,
            sleeping: false,
            dead: false,
            wounded: false,
            crouched: false,
            seated: false,
            yaw: 0x1234,
            pitch: 7,
            held: None,
            lit: false,
            held_skin: 0,
            held_mods: 0,
            beam: false,
        }
    }

    /// A buy carries the offer it was pressed against (v139), every field of
    /// it, and a buy naming no lot does not encode (the decoder asks the same
    /// `shop_act_ok`).
    #[test]
    fn a_shop_buy_round_trips_the_offer_it_saw() {
        let act = ShopAct::Buy {
            row: (sim_core::limits::SHOP_ROWS - 1) as u8,
            times: sim_core::shop::SHOP_TIMES_MAX,
            terms: sim_core::shop::ShopOffer {
                item: (MAX_ITEM_DEFS - 1) as u16,
                lot: 0xFFFF,
                price: 0xA5C3,
            },
        };
        let mut buf = [0u8; 32];
        let n = encode_action_shop(0xDEAD_BEEF, act, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]).unwrap(),
            ActionMsg::Shop {
                key: 0xDEAD_BEEF,
                act
            }
        );
        let no_lot = ShopAct::Buy {
            row: 0,
            times: 1,
            terms: sim_core::shop::ShopOffer {
                item: 0,
                lot: 0,
                price: 1,
            },
        };
        assert!(encode_action_shop(1, no_lot, &mut buf).is_err());
    }

    /// A cancel carries the recipe it saw at its index (v157), as a
    /// fast-track does: the last index and the last recipe round-trip, and
    /// an index or a recipe past its table neither encodes nor decodes.
    #[test]
    fn a_cancel_round_trips_the_recipe_it_saw() {
        let (last_i, last_r) = (
            (sim_core::limits::CRAFT_QUEUE - 1) as u16,
            (sim_core::limits::MAX_RECIPES - 1) as u16,
        );
        let mut buf = [0u8; 8];
        let n = encode_action_cancel(last_i, last_r, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]).unwrap(),
            ActionMsg::CraftCancel {
                index: last_i,
                recipe: last_r
            }
        );
        assert_eq!(
            encode_action_cancel(last_i + 1, 0, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_action_cancel(0, last_r + 1, &mut buf),
            Err(WireError::Range)
        );
        // A forged recipe past the table: the same frame with the 8-bit
        // field written by hand.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_CANCEL, ACTION_SUB_BITS).unwrap();
        w.write(0, CANCEL_INDEX_BITS).unwrap();
        w.write(last_r as u32 + 1, 8).unwrap();
        let n = w.finish();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn wire_widths_cover_the_sim() {
        use sim_core::movement::{POS_XZ_Q, POS_Y_Q, TERMINAL_VELOCITY, VEL_Q};
        use sim_core::terrain::{AMPLITUDE, ISLAND_SIZE};
        // x/z: the whole island fits the absolute width.
        assert!(((ISLAND_SIZE / POS_XZ_Q) as i64) < (1i64 << POS_XZ_BITS));
        // y: bias reaches below any sea floor; ceiling clears the relief.
        assert!((POS_Y_BIAS as f32) * POS_Y_Q >= 12.0);
        assert!(((1 << POS_Y_BITS) - POS_Y_BIAS) as f32 * POS_Y_Q > AMPLITUDE);
        // vy: terminal velocity fits with headroom.
        assert!((VEL_BIAS as f32) * VEL_Q > TERMINAL_VELOCITY);
    }

    #[test]
    fn zero_state_refuses_a_baseline() {
        let hdr = SnapshotHeader {
            tick: 1,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let baseline = [ent(1)];
        let mut buf = [0u8; 64];
        assert!(matches!(
            SnapshotEncoder::begin(&mut buf, &hdr, &baseline),
            Err(WireError::Malformed)
        ));
    }

    /// A snapshot overflow datagram (v121) of 64 moving bodies, every
    /// record absolute and no skin in hand, still fits one datagram,
    /// round-trips, and the decoder refuses what it can never mean: part 0
    /// and the snapshot's own kind. (Since v135 a record here spends no
    /// is_delta bit, so it cannot be a delta at all; that bit is what paid
    /// for the held field's eighth.)
    #[test]
    fn a_full_overflow_datagram_fits_and_round_trips() {
        let mut buf = [0u8; sim_core::limits::DATAGRAM_BUDGET_BYTES];
        let mut more = SnapshotEncoder::begin_more(&mut buf, 7_777, 2).unwrap();
        let mut sent = Vec::new();
        for i in 0..MAX_SNAPSHOT_ENTITIES as u32 {
            let e = EntityState {
                id: 0x100 + i,
                qx: 1_000 + i as i32 * 37,
                qy: 50,
                qz: 2_000 + i as i32 * 11,
                qvy: -40,
                yaw: (i * 999) as u16,
                pitch: 100,
                held: Some((i % 100) as u16),
                ..EntityState::default()
            };
            more.add_entity(&e).unwrap();
            sent.push(e);
        }
        assert_eq!(more.add_removed(1), Err(WireError::Order));
        let len = more.finish().unwrap();
        assert!(len <= sim_core::limits::DATAGRAM_BUDGET_BYTES);
        let got = decode_snapshot_more(&buf[..len]).unwrap();
        assert_eq!((got.tick, got.part), (7_777, 2));
        assert_eq!(got.entities(), &sent[..]);
        assert_eq!(peek_snapshot_tick(&buf[..len]), Some(7_777));

        assert!(
            SnapshotEncoder::begin_more(&mut buf, 1, 0).is_err(),
            "part 0 is the snapshot"
        );
        assert!(
            SnapshotEncoder::begin_more(&mut buf, 1, 4).is_err(),
            "two bits"
        );
        // A snapshot, whose records may be deltas, is not an overflow.
        let header = SnapshotHeader {
            tick: 9,
            baseline_age: 1,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut snap = SnapshotEncoder::begin(&mut buf, &header, &sent[..1]).unwrap();
        snap.add_entity(&sent[0]).unwrap();
        let n = snap.finish().unwrap();
        assert!(
            decode_snapshot_more(&buf[..n]).is_err(),
            "a snapshot is not an overflow"
        );
    }

    /// A baseline longer than a snapshot can carry is a caller bug, and the
    /// encoder says so rather than indexing what fits. The cap is also what
    /// keeps `bl_index` under half load, so this is the gate on the probe
    /// terminating as well as on the refusal.
    ///
    /// Both sides, because a refusal that also refuses the legal case is a
    /// worse bug than the one it prevents: exactly `MAX_SNAPSHOT_ENTITIES`
    /// is the largest baseline the fill can produce and it must be accepted.
    #[test]
    fn a_baseline_longer_than_a_snapshot_is_refused() {
        let hdr = SnapshotHeader {
            tick: 1,
            baseline_age: 1,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
        let full: Vec<EntityState> = (0..MAX_SNAPSHOT_ENTITIES as u32).map(ent).collect();
        assert!(
            SnapshotEncoder::begin(&mut buf, &hdr, &full).is_ok(),
            "a full baseline is what the fill loop produces every snapshot"
        );
        let over: Vec<EntityState> = (0..MAX_SNAPSHOT_ENTITIES as u32 + 1).map(ent).collect();
        assert!(matches!(
            SnapshotEncoder::begin(&mut buf, &hdr, &over),
            Err(WireError::Cap)
        ));
    }

    /// The baseline lookup is an index now, not a scan, and the delta it
    /// picks has to be the record `iter().find` would have picked. Every id
    /// in a full baseline, looked up through the real encode path: a probe
    /// that lost one would encode absolute, which is legal on the wire and
    /// therefore invisible to a golden — so the byte length is what tells.
    #[test]
    fn every_baseline_id_is_found_by_the_index() {
        let hdr = SnapshotHeader {
            tick: 2,
            baseline_age: 1,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        // Ids shaped like the shard's: `player_id(generation, slot)` for
        // players and the mob tag above them, so the probe meets the same
        // clustering the real table does.
        let baseline: Vec<EntityState> = (0..MAX_SNAPSHOT_ENTITIES as u32)
            .map(|i| {
                ent(if i < 40 {
                    player_id(1, i as usize)
                } else {
                    0x4000_0000 | i
                })
            })
            .collect();
        let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &baseline).expect("begin");
        for b in &baseline {
            // Identical to its baseline record: a found delta writes is_delta,
            // its 6-bit baseline row (the 32-bit id until v141) and ten flag
            // bits and nothing else.
            assert_eq!(enc.add_entity(b), Ok(()), "entity {} did not fit", b.id);
        }
        let len = enc.finish().expect("finish");
        // 64 entities × (1 is_delta + 6 row bits + 10 flags) plus the
        // header. An at-rest absolute record is 1 is_delta + 32 + 88 (17 +
        // 14 + 17 + 5 flags + 1 at-rest + 1 seated + 16 + 8 + `HELD_BITS` +
        // 1 lit), so a single missed lookup adds 104 bits and this bound
        // catches it.
        let head_bits = KIND_BITS + 32 + 8 + 16 + 2 + 4 + 3 + COUNT_BITS * 2;
        let want = (head_bits as usize + MAX_SNAPSHOT_ENTITIES * 17).div_ceil(8);
        assert_eq!(
            len, want,
            "the encoder wrote {len} B where {want} B is every entity delta-coded \
             — a baseline id the index failed to find fell back to absolute"
        );
    }

    /// **The width is a claim about `sim-core`, so it is checked against
    /// `sim-core`.** `HELD_BITS` is eight because seven hold 127 ids and
    /// `MAX_ITEM_DEFS` is 160; if `MAX_ITEM_DEFS` ever grows past what
    /// this field can carry alongside `HELD_NONE`, that is a wire
    /// widening and a `PROTO_VER` turn, exactly as `KIND_BITS` was at
    /// v27 — and it must fail here rather than silently truncating an id
    /// into another item.
    #[test]
    fn held_bits_hold_every_item_the_sim_can_define() {
        assert!(
            MAX_ITEM_DEFS <= HELD_NONE as usize,
            "MAX_ITEM_DEFS is {MAX_ITEM_DEFS}, which does not fit \
             {HELD_BITS} bits beside the {HELD_NONE} sentinel"
        );
        // And the sentinel is genuinely out of the sim's reach, not just
        // at its edge: an id equal to `HELD_NONE` would decode as an
        // empty hand.
        assert!(HELD_NONE as usize >= MAX_ITEM_DEFS);
    }

    /// **An unfilled record is empty-handed**, which is the whole reason
    /// `held` is an `Option` and not a `u16` with a typed sentinel. Two
    /// baseline buffers in this repo are `[EntityState::default(); N]`
    /// (`server/core.rs`, every golden's zero baseline) and a derived
    /// `Default` would fill them with `held: 0` — a real item id.
    #[test]
    fn an_unfilled_record_is_empty_handed() {
        assert_eq!(EntityState::default().held, None);
        assert!(!EntityState::default().lit);
        assert_eq!(EntityState::default(), EntityState::EMPTY);
    }

    /// **The hand survives both encoder paths, and the delta gate is
    /// checked for its EFFECT and not only its correctness.**
    ///
    /// `CLAUDE.md`'s water-carry trap is the reason for the second half:
    /// a `hand_changed` flag that were always `true` would produce
    /// bit-identical *values* on the other side and buy nothing, and
    /// every round-trip assertion here would still pass. So the size is
    /// asserted too, and asserted **exactly** — eight records at a time,
    /// so the eight bits each one saves come to a whole byte and the
    /// tail padding cancels instead of hiding the difference.
    #[test]
    fn the_hand_survives_both_encoder_paths() {
        let hdr = SnapshotHeader {
            tick: 7,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        // Eight bodies, so a per-record bit difference lands on a byte
        // boundary. The first three carry the cases that matter on the
        // absolute path: an item with the flame on, an item with it off,
        // and an empty hand — so neither field can be read as the other.
        let mut want: Vec<EntityState> = (1..=8).map(ent).collect();
        want[0].held = Some(41);
        want[0].lit = true;
        want[1].held = Some(6);
        want[2].held = None;
        let mut buf = [0u8; 512];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        for e in &want {
            enc.add_entity(e).unwrap();
        }
        let len = enc.finish().unwrap();
        let got = decode_snapshot(&buf[..len], &[]).unwrap();
        assert_eq!(got.entities(), &want[..], "absolute path");

        // Delta, against those eight as the baseline.
        let hdr = SnapshotHeader {
            baseline_age: 1,
            ..hdr
        };
        let encode = |set: &[EntityState]| -> usize {
            let mut buf = [0u8; 512];
            let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &want).unwrap();
            for e in set {
                enc.add_entity(e).unwrap();
            }
            let len = enc.finish().unwrap();
            let got = decode_snapshot(&buf[..len], &want).unwrap();
            assert_eq!(got.entities(), set, "delta path");
            len
        };
        // Nothing moved: eight floor records.
        let still = encode(&want);
        // Every hand moved, one per kind of change, cycling so all three
        // directions are covered and every record pays the field.
        let moved: Vec<EntityState> = want
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut e = *e;
                match i % 3 {
                    0 => e.lit = !e.lit,               // the flame alone
                    1 => e.held = Some(7),             // the item alone
                    _ => e.held = e.held.xor(Some(9)), // to and from empty
                }
                e
            })
            .collect();
        let hands = encode(&moved);
        // Ten bits a record since v135: the eight-bit id, the flame, and
        // the skin's presence bit (none of these hands is skinned). Eight
        // records are 80 bits, so exactly ten bytes.
        assert_eq!(
            hands - still,
            10,
            "eight changed hands cost {} B over eight unchanged ones, not 10 \
             — ten bits per record is the field, so this is the gate on the \
             flag doing anything at all",
            hands - still
        );
        // …and the floor itself: an unchanged record is 17 bits, is_delta,
        // the 6-bit baseline row (v141) and ten flags. If it is 24 the
        // hand is not gated and every still body pays for it on every
        // snapshot. Eight records are whole bytes, so they are measured
        // against none.
        let none = encode(&[]);
        assert_eq!(still - none, 17, "the unchanged floor moved");
    }

    /// **The encoder refuses an item id the sim cannot mean**, up front,
    /// so a `Range` never needs a rollback — `check_ranges`' contract,
    /// extended to the field v56 added.
    #[test]
    fn an_item_id_past_the_catalog_is_refused_not_truncated() {
        let hdr = SnapshotHeader {
            tick: 1,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut buf = [0u8; 128];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        let mut bad = ent(1);
        bad.held = Some(MAX_ITEM_DEFS as u16);
        assert_eq!(enc.add_entity(&bad), Err(WireError::Range));
        // The last legal id still fits, so the bound is exact rather than
        // conservative.
        let mut ok = ent(2);
        ok.held = Some(MAX_ITEM_DEFS as u16 - 1);
        assert_eq!(enc.add_entity(&ok), Ok(()));
    }

    /// **And the decoder refuses the same band**, which is the half a
    /// hostile datagram reaches. `MAX_ITEM_DEFS..HELD_NONE` is 95 code
    /// points no catalog row answers; accepting one hands the renderer an
    /// id whose behaviour depends on which crate's bounds check runs
    /// first.
    ///
    /// Driven at `read_held` rather than through a patched packet, and
    /// the reason is that `read_held` is the **only** reader of this
    /// field — both `decode_entity` paths call it and nothing else does
    /// (`grep`), so an exhaustive sweep here is an exhaustive sweep of
    /// the wire. What a packet-level test would add is coverage of the
    /// field's *position*, and that is what the goldens pin.
    #[test]
    fn the_decoder_refuses_the_unreachable_item_band() {
        let read = |v: u16| -> Result<Option<u16>, WireError> {
            let mut buf = [0u8; 4];
            let n = {
                let mut w = BitWriter::new(&mut buf);
                w.write(v as u32, HELD_BITS).expect("the field fits");
                w.finish()
            };
            read_held(&mut BitReader::new(&buf[..n]))
        };
        // Every unreachable code point.
        for v in MAX_ITEM_DEFS as u16..HELD_NONE {
            assert_eq!(read(v), Err(WireError::Range), "id {v} was accepted");
        }
        // Both ends of the legal range are taken, so the bound is exact
        // and not conservative in either direction.
        assert_eq!(read(0), Ok(Some(0)));
        assert_eq!(
            read(MAX_ITEM_DEFS as u16 - 1),
            Ok(Some(MAX_ITEM_DEFS as u16 - 1))
        );
        // And the sentinel is an empty hand rather than an id.
        assert_eq!(read(HELD_NONE), Ok(None));
    }

    #[test]
    fn removals_precede_entities() {
        let hdr = SnapshotHeader {
            tick: 1,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut buf = [0u8; 128];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        enc.add_entity(&ent(1)).unwrap();
        assert_eq!(enc.add_removed(9), Err(WireError::Order));
    }

    #[test]
    fn out_of_range_state_is_refused_not_clamped() {
        let hdr = SnapshotHeader {
            tick: 1,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut buf = [0u8; 128];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        let mut bad = ent(1);
        bad.qx = -1;
        assert_eq!(enc.add_entity(&bad), Err(WireError::Range));
        bad = ent(2);
        bad.qy = (1 << POS_Y_BITS) - POS_Y_BIAS;
        assert_eq!(enc.add_entity(&bad), Err(WireError::Range));
    }

    #[test]
    fn overflow_sheds_the_record_and_the_rest_still_decodes() {
        let hdr = SnapshotHeader {
            tick: 42,
            baseline_age: 0,
            last_executed_seq: 5,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        // Room for the header and one absolute record, not two.
        let mut buf = [0u8; 28];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        enc.add_entity(&ent(1)).unwrap();
        assert_eq!(enc.add_entity(&ent(2)), Err(WireError::Overflow));
        let len = enc.finish().unwrap();
        let snap = decode_snapshot(&buf[..len], &[]).unwrap();
        assert_eq!(snap.entities(), &[ent(1)]);
        assert_eq!(snap.removed(), &[] as &[u32]);
    }

    #[test]
    fn input_push_enforces_the_cap_and_seq_run() {
        let mut dg = InputDatagram::new(7, 0, 100);
        let mut f = InputFrame {
            seq: 40,
            ..InputFrame::default()
        };
        dg.push(f).unwrap();
        f.seq = 42; // gap
        assert_eq!(dg.push(f), Err(WireError::Malformed));
        f.seq = 41;
        dg.push(f).unwrap();
        for i in 0..MAX_INPUT_FRAMES as u16 - 2 {
            f.seq = 42 + i;
            dg.push(f).unwrap();
        }
        f.seq = 40 + MAX_INPUT_FRAMES as u16;
        assert_eq!(dg.push(f), Err(WireError::Cap));
    }

    #[test]
    fn input_seq_wraps_across_u16() {
        let mut dg = InputDatagram::new(0, 0, 9);
        for i in 0..4u16 {
            let f = InputFrame {
                seq: 0xFFFE_u16.wrapping_add(i),
                ..InputFrame::default()
            };
            dg.push(f).unwrap();
        }
        let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
        let len = encode_input(&dg, &mut buf).unwrap();
        let back = decode_input(&buf[..len]).unwrap();
        assert_eq!(back, dg);
        assert_eq!(back.frames()[3].seq, 1);
    }

    #[test]
    fn trailing_garbage_is_malformed() {
        let dg = InputDatagram::new(1, 2, 3);
        let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
        let len = encode_input(&dg, &mut buf).unwrap();
        // One spare byte after a valid packet must fail the strict tail.
        assert_eq!(decode_input(&buf[..len + 1]), Err(WireError::Malformed));
    }

    /// An unmeant button bit crosses the codec intact — pinned, because
    /// both wrong answers are one edit away (`decode_input`'s doc has the
    /// decision). Masking bit 7 off here would hide the forgery the
    /// server's domain wall exists to count (`accept_input`,
    /// `input_dg_forged`); refusing it here would re-route that counter to
    /// the generic `input_dg_bad` and tell the operator nothing. The codec
    /// carries the octet whole; the *meaning* wall is the server's.
    #[test]
    fn an_unmeant_button_bit_survives_the_codec_unmasked() {
        let mut dg = InputDatagram::new(1, 2, 3);
        let f = InputFrame {
            seq: 9,
            buttons: sim_core::input::BTN_MASK | (1 << 7),
            ..InputFrame::default()
        };
        dg.push(f).unwrap();
        let mut buf = [0u8; DATAGRAM_BUDGET_BYTES];
        let len = encode_input(&dg, &mut buf).unwrap();
        let back = decode_input(&buf[..len]).unwrap();
        assert_eq!(
            back.frames()[0].buttons,
            sim_core::input::BTN_MASK | (1 << 7),
            "the codec narrowed or dropped a button bit — the refusal \
             belongs to accept_input, where it is counted as forged"
        );
    }

    /// The container action's shape, and the two things it refuses.
    ///
    /// The handle is deliberately *not* refused for any value, including
    /// `u32::MAX`, and that is asserted rather than left to inference: it
    /// is the difference between "the server sends you nothing" and "the
    /// server ends your session", and the second is the disconnect the
    /// reference's own move verb kept causing (`inventory.rs`).
    #[test]
    fn container_action_round_trips_and_refuses_only_its_two_shapes() {
        use sim_core::inventory::{CONT_BAG, CONT_BOX, CONT_MAX, CONT_SELF, CONT_WORLD};
        let mut buf = [0u8; 64];

        for (kind, cont) in [
            (CONT_BAG, 1u32),
            (CONT_BOX, 0x0123_2E85),
            (CONT_WORLD, 0x0093_005C),
            (CONT_BAG, u32::MAX),
            (CONT_SELF, 0),
        ] {
            let len = encode_action_container(kind, cont, &mut buf).unwrap();
            assert_eq!(
                decode_action(&buf[..len]).unwrap(),
                ActionMsg::Container { kind, cont },
                "kind {kind} handle {cont}"
            );
            assert_eq!(peek_kind(&buf[..len]).unwrap(), KIND_ACTION);
        }

        // A kind past the live set.
        assert_eq!(
            encode_action_container(CONT_MAX + 1, 0, &mut buf),
            Err(WireError::Range)
        );
        // A close that names a container.
        assert_eq!(
            encode_action_container(CONT_SELF, 1, &mut buf),
            Err(WireError::Range)
        );
        // **That day came: wire v51 (armor v1) widened the field to three
        // bits for `CONT_WEAR`, and the forged case below is writable
        // again** — which is the whole reason the assert that used to
        // stand here was written as an assert instead of a deletion. It
        // went red on the widening commit and pointed at this paragraph.
        //
        // So the field now has headroom, and headroom is a thing a
        // decoder has to refuse rather than pass along: 5, 6 and 7 encode
        // fine as bit patterns and name no container. Every one of them
        // is checked, not just the first, because the guard being
        // defended is `kind > CONT_MAX` and an off-by-one there —
        // `>=`, or a mask — passes exactly one of these three.
        assert!(
            (CONT_MAX as u32) < (1 << CONT_KIND_BITS) - 1,
            "the container-kind field is saturated again; the forged-kind \
             cases below cannot fire and must be replaced by the assert \
             this paragraph describes"
        );
        for forged in (CONT_MAX as u32 + 1)..(1 << CONT_KIND_BITS) {
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_ACTION, KIND_BITS).unwrap();
            w.write(ACT_CONTAINER, ACTION_SUB_BITS).unwrap();
            w.write(forged, CONT_KIND_BITS).unwrap();
            w.write(0, 32).unwrap();
            let len = w.finish();
            assert_eq!(
                decode_action(&buf[..len]),
                Err(WireError::Malformed),
                "forged container kind {forged} decoded"
            );
        }

        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_CONTAINER, ACTION_SUB_BITS).unwrap();
        w.write(CONT_SELF as u32, CONT_KIND_BITS).unwrap();
        w.write(1, 32).unwrap();
        let len = w.finish();
        assert_eq!(decode_action(&buf[..len]), Err(WireError::Malformed));
    }

    /// The action subtype field's spare room, stated as a number.
    ///
    /// `ACT_MAX`'s compile-time assert proves nothing *truncates*; this
    /// says how close the lane is to needing a width bump, so the pass
    /// that spends the last code has to change a line that says so rather
    /// than discover it.
    ///
    /// It worked exactly as intended twice. The throw verb (v23) spent the
    /// last four-bit code and moved this count to **zero**; the two passes
    /// after it then read the price and *dodged* it — the lock's six ops
    /// and the hearth's three both went into `ACT_ACCESS`'s op field
    /// instead of taking action codes. The demolish verb (v30) is the one
    /// that could not dodge, because it addresses two stores rather than
    /// asking an access question, so it paid the bump: five bits, every
    /// action message a bit longer, every C→S golden regenerated. The
    /// count was **fifteen** at v30, and `ACT_RESEARCH` spent the first
    /// of them at v32 — which is the shape this assert exists to make
    /// visible: a verb landing is supposed to move a number in a comment,
    /// not slip in against a stale one.
    /// Skins v0's three actions round-trip, and a re-skin slot past the
    /// pack is refused at both ends.
    #[test]
    fn the_skin_actions_round_trip() {
        let mut buf = [0u8; 16];
        let n = encode_action_craft(3, 2, 0xBEEF, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::Craft {
                recipe: 3,
                count: 2,
                skin: 0xBEEF
            })
        );
        let n = encode_action_reskin(29, 7, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::Reskin { slot: 29, skin: 7 })
        );
        assert_eq!(
            encode_action_reskin(sim_core::limits::INV_SLOTS as u8, 7, &mut buf),
            Err(WireError::Range)
        );
        let n = encode_action_skins_refresh(&mut buf).unwrap();
        assert_eq!(decode_action(&buf[..n]), Ok(ActionMsg::SkinsRefresh));
    }

    /// The bench repair (v157) round-trips its slot, and a slot past the
    /// pack is refused at both ends.
    #[test]
    fn the_repair_item_action_round_trips() {
        let mut buf = [0u8; 16];
        let last = sim_core::limits::INV_SLOTS as u8 - 1;
        let n = encode_action_repair_item(last, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::RepairItem { slot: last })
        );
        assert_eq!(
            encode_action_repair_item(last + 1, &mut buf),
            Err(WireError::Range)
        );
        // The slot field holds more than the pack: a forged one is refused.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_REPAIR_ITEM, ACTION_SUB_BITS).unwrap();
        w.write(last as u32 + 1, ACTION_SLOT_BITS).unwrap();
        let n = w.finish();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
    }

    /// The bag give (v157) round-trips its address and receiver at the
    /// field edges, and an address past the grid or a zero receiver is
    /// refused at both ends.
    #[test]
    fn the_bag_give_action_round_trips() {
        let mut buf = [0u8; 32];
        let cx = sim_core::limits::MAX_BUILD_COORD as u16 - 1;
        let level = sim_core::limits::MAX_BUILD_SOCKETS as u8 - 1;
        let n = encode_action_bag_give(cx, 3, level, 0xDEAD_BEEF, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::BagGive {
                cx,
                cz: 3,
                level,
                target: 0xDEAD_BEEF
            })
        );
        assert_eq!(
            encode_action_bag_give(cx + 1, 3, 0, 7, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_action_bag_give(1, 3, level + 1, 7, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_action_bag_give(1, 3, 0, 0, &mut buf),
            Err(WireError::Range)
        );
        // A forged zero receiver is refused on the way in.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_BAG_GIVE, ACTION_SUB_BITS).unwrap();
        w.write(1, BUILD_CELL_BITS).unwrap();
        w.write(3, BUILD_CELL_BITS).unwrap();
        w.write(0, BUILD_LEVEL_BITS).unwrap();
        w.write(0, 32).unwrap();
        let n = w.finish();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
    }

    /// A set of map marks (v157) round-trips at its field edges, empty
    /// included, and neither end takes a set past the cap, a mark out of
    /// range or a label byte past printable ASCII.
    #[test]
    fn the_pins_action_round_trips() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let mut set = PinSet::NONE;
        let n = encode_action_pins(&set, &mut buf).unwrap();
        assert_eq!(decode_action(&buf[..n]), Ok(ActionMsg::Pins(set)));
        for i in 0..PINS_MAX as u16 {
            let pin = WirePin::new(
                PIN_POS_MAX_M - i,
                i,
                PIN_COLOURS - 1,
                (i % PIN_ICONS as u16) as u8,
                &"~ZZ RAID 9"[..(i as usize * 2).min(PIN_LABEL_MAX)],
            )
            .unwrap();
            assert!(set.push(pin));
        }
        let n = encode_action_pins(&set, &mut buf).unwrap();
        assert_eq!(decode_action(&buf[..n]), Ok(ActionMsg::Pins(set)));
        // Out of range on the way out.
        let mut bad = set;
        bad.pins[1].colour = PIN_COLOURS;
        assert_eq!(encode_action_pins(&bad, &mut buf), Err(WireError::Range));
        let mut bad = set;
        bad.n = PINS_MAX as u8 + 1;
        assert_eq!(encode_action_pins(&bad, &mut buf), Err(WireError::Range));
        // Forged on the way in: six marks, a control byte in a label, and a
        // label that ends in a space.
        let forge = |n: u32, ch: u32| {
            let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_ACTION, KIND_BITS).unwrap();
            w.write(ACT_PINS, ACTION_SUB_BITS).unwrap();
            w.write(n, 3).unwrap();
            for _ in 0..n {
                w.write(7, 12).unwrap();
                w.write(9, 12).unwrap();
                w.write(0, 3).unwrap();
                w.write(0, 3).unwrap();
                w.write(2, 4).unwrap();
                w.write(b'A' as u32, 7).unwrap();
                w.write(ch, 7).unwrap();
            }
            let len = w.finish();
            decode_action(&buf[..len])
        };
        assert!(matches!(forge(1, b'B' as u32), Ok(ActionMsg::Pins(_))));
        assert_eq!(
            forge(PINS_MAX as u32 + 1, b'B' as u32),
            Err(WireError::Malformed)
        );
        assert_eq!(forge(1, 0x07), Err(WireError::Malformed));
        assert_eq!(forge(1, b' ' as u32), Err(WireError::Malformed));
    }

    /// A skinned hand survives both snapshot paths, and a present-zero
    /// skin — a second spelling of "no skin" — is refused.
    #[test]
    fn a_skinned_hand_crosses_and_a_present_zero_does_not() {
        let hdr = SnapshotHeader {
            tick: 7,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut base: Vec<EntityState> = (1..=3).map(ent).collect();
        base[0].held = Some(41);
        base[0].held_skin = 0x0A61;
        base[1].held = Some(6);
        let mut buf = [0u8; 512];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        for e in &base {
            enc.add_entity(e).unwrap();
        }
        let len = enc.finish().unwrap();
        let got = decode_snapshot(&buf[..len], &[]).unwrap();
        assert_eq!(got.entities(), &base[..], "absolute path carries the skin");
        // Delta: the skin alone changes (a re-skin in hand), and the skin
        // comes off — both must move the hand flag.
        let mut next = base.clone();
        next[0].held_skin = 0;
        next[1].held_skin = 0x0B72;
        let hdr = SnapshotHeader {
            baseline_age: 1,
            ..hdr
        };
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &base).unwrap();
        for e in &next {
            enc.add_entity(e).unwrap();
        }
        let len = enc.finish().unwrap();
        let got = decode_snapshot(&buf[..len], &base).unwrap();
        assert_eq!(got.entities(), &next[..], "delta path carries the skin");

        let mut buf = [0u8; 64];
        let mut w = BitWriter::new(&mut buf);
        w.write_bit(true).unwrap();
        w.write(0x0A61, 16).unwrap();
        w.write_bit(true).unwrap();
        w.write(0, 16).unwrap();
        let n = w.finish();
        let mut r = BitReader::new(&buf[..n]);
        assert_eq!(read_held_skin(&mut r), Ok(0x0A61));
        assert_eq!(read_held_skin(&mut r), Err(WireError::Malformed));
    }

    /// A scoped, lit rifle crosses both snapshot paths with a skin beside
    /// it and without one; the beam alone, or "more" with nothing after it,
    /// has no spelling.
    #[test]
    fn a_modded_hand_crosses_and_a_bare_beam_does_not() {
        let hdr = SnapshotHeader {
            tick: 7,
            baseline_age: 0,
            last_executed_seq: 0,
            nudge: Nudge::Ok,
            buffered_depth: 0,
            repeat_count: 0,
        };
        let mut base: Vec<EntityState> = (1..=3).map(ent).collect();
        base[0].held = Some(41);
        base[0].held_mods = 0b1000_0010;
        base[0].beam = true;
        base[1].held = Some(6);
        base[1].held_skin = 0x0A61;
        base[1].held_mods = 0b1;
        let mut buf = [0u8; 512];
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        for e in &base {
            enc.add_entity(e).unwrap();
        }
        let len = enc.finish().unwrap();
        let got = decode_snapshot(&buf[..len], &[]).unwrap();
        assert_eq!(got.entities(), &base[..], "absolute path carries the mods");
        let mut next = base.clone();
        next[0].beam = false;
        next[1].held_mods = 0;
        next[2].held = Some(9);
        next[2].held_mods = 0b100;
        let hdr = SnapshotHeader {
            baseline_age: 1,
            ..hdr
        };
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &base).unwrap();
        for e in &next {
            enc.add_entity(e).unwrap();
        }
        let len = enc.finish().unwrap();
        let got = decode_snapshot(&buf[..len], &base).unwrap();
        assert_eq!(got.entities(), &next[..], "delta path carries the mods");

        let mut bare = ent(1);
        bare.beam = true;
        let mut enc = SnapshotEncoder::begin(&mut buf, &hdr, &[]).unwrap();
        assert_eq!(enc.add_entity(&bare), Err(WireError::Range));

        let mut buf = [0u8; 8];
        let mut w = BitWriter::new(&mut buf);
        w.write_bit(true).unwrap();
        w.write_bit(false).unwrap();
        w.write_bit(false).unwrap();
        let n = w.finish();
        let mut r = BitReader::new(&buf[..n]);
        assert_eq!(read_hand_extras(&mut r), Err(WireError::Malformed));
    }

    #[test]
    fn the_action_lane_has_the_room_it_claims() {
        // Hammer rotation (v68) spent code 22; skins v0 (v77) spends 23 and
        // 24 (re-skin, refresh); the town's vendors (v86) spend 25 and the
        // ziggurat's doors (v87) 26, the bush pick (v91) 27 and THE GATE's
        // respawn point (v92) 28, the arc's one verb (v95) 29, drop
        // (v97) 30 and treat (v99) 31 filled the five-bit field, give
        // (v102) 32 widened `ACTION_SUB_BITS` to six, unload (v103) 33
        // and fast-track 34, teams (v108) 35, the shop (v118) 36, and the
        // casino's wheel and slots (v123) 37 and 38, its seats (v133) 39,
        // freeform building's lattice placement (v134) 40, and farming v2's
        // plant and tend (v135) 41 and 42, the attachments (v144) 43 and 44,
        // the wire (v150) 45, the bench repair (v157) 46, the bag give
        // (v157) 47, and the team's map marks (v157) 48.
        assert_eq!(ACT_MAX, ACT_PINS);
        assert_eq!(
            (1 << ACTION_SUB_BITS) - 1 - ACT_MAX,
            15,
            "the spare action codes moved — say so where the count is written"
        );
    }

    /// A lattice placement round-trips both ways it can be made, and a
    /// footprint the lattice cannot hold is refused at decode (v134).
    #[test]
    fn the_lattice_placements_round_trip() {
        use sim_core::lattice::LPt;
        use sim_core::sock::Sock;
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let sock = Sock::tri_from(LPt::new(-6 * 40, 6 * 3, 0, 6 * 900), 3);
        let n = encode_action_place_at(17, 4_095, 6, &sock, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::PlaceAt {
                row: 17,
                bld: 4_095,
                level: 6,
                sock
            })
        );
        let n = encode_action_place_free(3, -2_000, 409_000, 0xC0DE, true, -3, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::PlaceFree {
                row: 3,
                x_cm: -2_000,
                z_cm: 409_000,
                yaw: 0xC0DE,
                tri: true,
                plate: -3
            })
        );
        // Half a side off the lattice: a forged footprint.
        let off = Sock {
            at: LPt::new(3, 0, 0, 0),
            ..Sock::square_from(LPt::ZERO, 0)
        };
        let n = encode_action_place_at(17, 0, 0, &off, &mut buf).unwrap();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn plant_and_tend_round_trip_and_refuse_what_no_sim_takes() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        for (slot, target) in [
            (0, PlantTarget::Bed { host: 1, spot: 0 }),
            (
                29,
                PlantTarget::Bed {
                    host: 0x00AB_CDEF,
                    spot: 5,
                },
            ),
            (
                7,
                PlantTarget::Ground {
                    qx: 0,
                    qz: (1 << POS_XZ_BITS) - 1,
                },
            ),
        ] {
            let n = encode_action_plant(slot, target, &mut buf).unwrap();
            assert_eq!(
                decode_action(&buf[..n]),
                Ok(ActionMsg::Plant { slot, target })
            );
        }
        for (slot, target) in [
            (30, PlantTarget::Bed { host: 1, spot: 0 }),
            (0, PlantTarget::Bed { host: 1, spot: 6 }),
            (
                0,
                PlantTarget::Bed {
                    host: sim_core::farm::HOST_GROUND,
                    spot: 0,
                },
            ),
            (0, PlantTarget::Ground { qx: -1, qz: 0 }),
            (
                0,
                PlantTarget::Ground {
                    qx: 0,
                    qz: 1 << POS_XZ_BITS,
                },
            ),
        ] {
            assert_eq!(
                encode_action_plant(slot, target, &mut buf),
                Err(WireError::Range)
            );
        }
        // A seventh bed spot, written past the encoder.
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_PLANT, ACTION_SUB_BITS).unwrap();
        w.write(3, ACTION_SLOT_BITS).unwrap();
        w.write_bit(false).unwrap();
        w.write(5, 32).unwrap();
        w.write(6, PLANT_SPOT_BITS).unwrap();
        let n = w.finish();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));

        for act in 0..=sim_core::farm::TEND_WATER {
            let n = encode_action_tend(42, act, &mut buf).unwrap();
            assert_eq!(
                decode_action(&buf[..n]),
                Ok(ActionMsg::Tend { plant: 42, act })
            );
        }
        assert_eq!(encode_action_tend(0, 0, &mut buf), Err(WireError::Range));
        assert_eq!(encode_action_tend(1, 4, &mut buf), Err(WireError::Range));
    }

    #[test]
    fn team_roundtrips_and_refuses_an_unknown_op() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        for op in 0..=TEAM_OP_MAX {
            let n = encode_action_team(op, 0x0102_0304, &mut buf).unwrap();
            assert_eq!(
                decode_action(&buf[..n]),
                Ok(ActionMsg::Team {
                    op,
                    target: 0x0102_0304
                })
            );
        }
        assert_eq!(
            encode_action_team(TEAM_OP_MAX + 1, 1, &mut buf),
            Err(WireError::Range)
        );
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_ACTION, KIND_BITS).unwrap();
        w.write(ACT_TEAM, ACTION_SUB_BITS).unwrap();
        w.write(TEAM_OP_MAX as u32 + 1, TEAM_OP_BITS).unwrap();
        w.write(1, 32).unwrap();
        let n = w.finish();
        assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn treat_roundtrips_and_refuses_a_forged_slot() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let n = encode_action_treat(7, 0xDEAD_BEEF, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::Treat {
                slot: 7,
                target: 0xDEAD_BEEF
            })
        );
        assert!(encode_action_treat(sim_core::limits::INV_SLOTS as u8, 1, &mut buf).is_err());
    }

    #[test]
    fn give_roundtrips_and_refuses_a_forged_slot_or_a_zero_count() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let n = encode_action_give(29, 0xFFFF, 0xDEAD_BEEF, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::Give {
                slot: 29,
                count: 0xFFFF,
                target: 0xDEAD_BEEF
            })
        );
        let inv = sim_core::limits::INV_SLOTS as u8;
        assert!(encode_action_give(inv, 1, 1, &mut buf).is_err());
        assert!(encode_action_give(3, 0, 1, &mut buf).is_err());
        // The decoder refuses what the encoder will not write: a slot past
        // the pack and a zero count, hand-built on the wire.
        for (slot, count) in [(inv as u32, 1), (3, 0)] {
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_ACTION, KIND_BITS).unwrap();
            w.write(ACT_GIVE, ACTION_SUB_BITS).unwrap();
            w.write(slot, ACTION_SLOT_BITS).unwrap();
            w.write(count, MOVE_COUNT_BITS).unwrap();
            w.write(7, 32).unwrap();
            let n = w.finish();
            assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
        }
    }

    #[test]
    fn drop_roundtrips_and_refuses_a_zero_count() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let n = encode_action_drop(5, 300, &mut buf).unwrap();
        assert_eq!(
            decode_action(&buf[..n]),
            Ok(ActionMsg::Drop {
                slot: 5,
                count: 300
            })
        );
        assert!(encode_action_drop(5, 0, &mut buf).is_err());
        assert!(encode_action_drop(sim_core::limits::INV_SLOTS as u8, 1, &mut buf).is_err());
    }

    #[test]
    fn rotate_addresses_roundtrip_and_forged_locs_refuse() {
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let cx = (sim_core::limits::MAX_BUILD_COORD - 1) as u16;
        let level = (sim_core::limits::MAX_BUILD_SOCKETS - 1) as u8;
        for loc in 0..=loc_max(false) {
            let n = encode_action_rotate(cx, 0, level, loc, &mut buf).unwrap();
            assert_eq!(
                decode_action(&buf[..n]),
                Ok(ActionMsg::Rotate {
                    cx,
                    cz: 0,
                    level,
                    loc
                })
            );
            for truncated in 0..n {
                assert!(decode_action(&buf[..truncated]).is_err());
            }
        }
        for (x, z, l, loc) in [
            (cx + 1, 0, 0, 0),
            (0, cx + 1, 0, 0),
            (0, 0, level + 1, 0),
            (0, 0, 0, loc_max(false) + 1),
        ] {
            assert_eq!(
                encode_action_rotate(x, z, l, loc, &mut buf),
                Err(WireError::Range)
            );
        }
        for loc in (loc_max(false) as u32 + 1)..(1 << BUILD_LOC_BITS) {
            let mut w = BitWriter::new(&mut buf);
            w.write(KIND_ACTION, KIND_BITS).unwrap();
            w.write(ACT_ROTATE, ACTION_SUB_BITS).unwrap();
            w.write(0, BUILD_CELL_BITS).unwrap();
            w.write(0, BUILD_CELL_BITS).unwrap();
            w.write(0, BUILD_LEVEL_BITS).unwrap();
            w.write(loc, BUILD_LOC_BITS).unwrap();
            let n = w.finish();
            assert_eq!(decode_action(&buf[..n]), Err(WireError::Malformed));
        }
    }

    /// **Every action this crate can encode, it can also decode.**
    ///
    /// `event.rs`'s `every_encoder_has_a_decoder` in the other direction,
    /// and it exists because that one was written *late*: `SUB_RESEARCH`,
    /// `SUB_RESEARCH_REFUSED` and `SUB_KNOWN` shipped at v32 with
    /// encoders, `EventMsg` variants and `ClientCore` handlers, and **no
    /// `decode_event` arm**, so every research frame the server ever sent
    /// came back `Malformed`. The sim was right, the handler was right,
    /// and the verb was dead. Nothing asked the same question of the
    /// action lane, which is the one the *player* pushes on.
    ///
    /// This side is green the day it lands — 18 codes encoded, 18 arms —
    /// so it is a wall rather than a bug report. That is the point: the
    /// event lane got its gate only after two verbs had already crossed
    /// dead, and the cheapest moment to write the symmetric one is before
    /// the nineteenth action rather than after it.
    ///
    /// Scans its own source, because a list of codes typed twice is what
    /// is being prevented. Encoder shape is `w.write(ACT_X,
    /// ACTION_SUB_BITS)?` — matched on the `w.write(ACT_` prefix
    /// specifically, so the `ACT_MAX < (1 << ACTION_SUB_BITS)` fit assert
    /// is not mistaken for an encode. Decoder shape is a match arm whose
    /// trimmed line opens `ACT_X =>`. Codes are deduped: two functions
    /// legitimately write `ACT_CONTAINER` (open and close).
    #[test]
    fn every_action_encoder_has_a_decoder() {
        const SRC: &str = include_str!("lib.rs");

        let mut encoded: Vec<&str> = Vec::new();
        let mut decoded: Vec<&str> = Vec::new();
        for line in SRC.lines() {
            let line = line.trim();
            // Comments are not code — this gate's own prose names both
            // shapes it scans for, which is how the sibling gate in
            // `event.rs` found itself on its first run.
            if line.starts_with("//") {
                continue;
            }
            if let Some(rest) = line.strip_prefix("w.write(ACT_") {
                if let Some((name, _)) = rest.split_once(',') {
                    if is_action_ident(name) && !encoded.contains(&name) {
                        encoded.push(name);
                    }
                }
            }
            if let Some(rest) = line.strip_prefix("ACT_") {
                if let Some((name, _)) = rest.split_once(" =>") {
                    if is_action_ident(name) && !decoded.contains(&name) {
                        decoded.push(name);
                    }
                }
            }
        }

        assert!(
            encoded.len() > 15,
            "the encoder scan found only {} action codes — the \
             `w.write(ACT_..., ACTION_SUB_BITS)` shape changed and this gate \
             is now checking nothing",
            encoded.len()
        );
        assert!(
            decoded.len() > 15,
            "the decoder scan found only {} arms — `decode_action`'s match \
             shape changed and this gate is now checking nothing",
            decoded.len()
        );

        for name in &encoded {
            assert!(
                decoded.contains(name),
                "ACT_{name} has an encoder and no arm in `decode_action`, so \
                 every frame the client sends for it decodes as `Malformed` \
                 and the verb is dead on arrival — the shape `SUB_RESEARCH` \
                 shipped in on the event lane at v32"
            );
        }
    }

    /// **Every `REFUSE_*` code this crate declares has a real sentence.**
    ///
    /// Inherited from `client::ui::refusals`, which carried a hand-written
    /// copy of these strings and a gate that counted the constants here.
    /// The copy is gone (one implementation, both sides — the argument
    /// `siwe_message` makes two hundred lines up), so the gate comes with
    /// it: this crate now owns the words and owns the check that a new code
    /// cannot reach a player as `code N`.
    ///
    /// Reads its own source, because the alternative is a list of constants
    /// typed twice — which is the thing being prevented.
    #[test]
    fn every_refusal_code_has_a_sentence() {
        let src = include_str!("lib.rs");
        let declared: Vec<&str> = src
            .lines()
            .filter_map(|l| l.trim_start().strip_prefix("pub const REFUSE_"))
            .filter_map(|l| l.split(':').next())
            .collect();
        assert!(
            declared.len() >= 4,
            "the scan found {} codes, so it is not reading this file",
            declared.len()
        );
        for (code, name) in [
            (REFUSE_VERSION, "REFUSE_VERSION"),
            (REFUSE_FULL, "REFUSE_FULL"),
            (REFUSE_AUTH, "REFUSE_AUTH"),
            (REFUSE_TICKET, "REFUSE_TICKET"),
            (REFUSE_BUILD, "REFUSE_BUILD"),
            (REFUSE_ADMIN, "REFUSE_ADMIN"),
            (REFUSE_WATCH, "REFUSE_WATCH"),
            (REFUSE_WATCH_FULL, "REFUSE_WATCH_FULL"),
            (REFUSE_WATCH_ENDED, "REFUSE_WATCH_ENDED"),
            (REFUSE_IN_USE, "REFUSE_IN_USE"),
            (REFUSE_AGENTS, "REFUSE_AGENTS"),
            (REFUSE_LINK, "REFUSE_LINK"),
            (REFUSE_RESTART, "REFUSE_RESTART"),
            (REFUSE_WIPE, "REFUSE_WIPE"),
        ] {
            assert!(
                refuse_text(code).is_some(),
                "{name} has no sentence — a player would meet it as a bare number"
            );
        }
        assert_eq!(
            declared.len(),
            14,
            "a REFUSE_* code was added ({declared:?}) — give it a sentence in \
             `refuse_text` and a row in this list, or a player meets it as a number"
        );
    }

    /// **The hello's bytes, laid out by hand rather than by the encoder.**
    ///
    /// `test_protocol_golden` cannot make this statement and it is worth
    /// understanding why: the fixture was *written by the encoder*, so at the
    /// moment a field is added the golden agrees with whatever the encoder
    /// did, including writing the digest's halves the wrong way round. It
    /// catches drift from that day forward and is blind on the day itself —
    /// CLAUDE.md's byte-golden trap, which cost the reference ecosystem ~27
    /// shipped-wrong payloads, and the reason `tests/event_roles.rs` exists
    /// for the event lane.
    ///
    /// So this builds the bits from the spec in [`Hello`]'s doc — kind, then
    /// 16 of `proto_ver`, then 32 of `ver`, then the digest **low half
    /// first** — and asserts the encoder agrees. A swapped pair of halves
    /// round-trips through `decode_hello` perfectly and fails here.
    #[test]
    fn the_hello_writes_its_fields_where_the_doc_says() {
        let msg = Hello {
            proto_ver: 0xABCD,
            ver: 0x1234_5678,
            build: 0x0011_2233_4455_6677,
            flags: HELLO_AGENT | HELLO_WATCHABLE,
            target: Address::GUEST,
            name: Name::new("jev").unwrap(),
        };
        let mut got = [0u8; MAX_STREAM_MSG_BYTES];
        let len = encode_hello(&msg, &mut got).expect("encodes");

        // Little-endian bit packing, LSB-first within each byte (`bits.rs`),
        // so a 4-bit kind followed by 16 bits of version lands on a nibble
        // boundary and every field after it is nibble-aligned too.
        let mut want = [0u8; MAX_STREAM_MSG_BYTES];
        let mut w = BitWriter::new(&mut want);
        w.write(KIND_HELLO, KIND_BITS).unwrap();
        w.write(0xABCD, 16).unwrap();
        w.write(0x1234_5678, 32).unwrap();
        w.write(0x4455_6677, 32).unwrap(); // build, low half
        w.write(0x0011_2233, 32).unwrap(); // build, high half
        w.write(0b011, 8).unwrap(); // flags: agent | watchable
                                    // No target: it rides only on a spectator's hello.
        w.write(3, 5).unwrap(); // name length
        for c in b"jev" {
            w.write(*c as u32, 8).unwrap();
        }
        let want_len = w.finish();

        assert_eq!(len, want_len, "the hello changed length");
        assert_eq!(
            &got[..len],
            &want[..want_len],
            "the hello's fields are not where `Hello`'s doc says they are"
        );

        // And the field the refusal path depends on is still the first one
        // parsed, so a client of any other version meets a posted reason
        // instead of a mis-parse.
        assert_eq!(decode_hello(&got[..len]).unwrap(), msg);
        assert_eq!(peek_hello_version(&got[..len]).unwrap(), 0xABCD);
    }

    /// The spectator's hello, laid out by hand: the target sits between the
    /// flags and the (empty) name, and only because `HELLO_SPECTATE` is set.
    #[test]
    fn a_spectator_hello_carries_its_target_after_the_flags() {
        let mut t = [0u8; ADDRESS_BYTES];
        for (i, b) in t.iter_mut().enumerate() {
            *b = 0xA0 ^ i as u8;
        }
        let msg = Hello {
            proto_ver: PROTO_VER,
            ver: 7,
            build: 9,
            flags: HELLO_SPECTATE,
            target: Address(t),
            name: Name::EMPTY,
        };
        let mut got = [0u8; MAX_STREAM_MSG_BYTES];
        let len = encode_hello(&msg, &mut got).expect("encodes");
        let mut want = [0u8; MAX_STREAM_MSG_BYTES];
        let mut w = BitWriter::new(&mut want);
        w.write(KIND_HELLO, KIND_BITS).unwrap();
        w.write(PROTO_VER as u32, 16).unwrap();
        w.write(7, 32).unwrap();
        w.write(9, 32).unwrap();
        w.write(0, 32).unwrap();
        w.write(HELLO_SPECTATE as u32, 8).unwrap();
        for b in t {
            w.write(b as u32, 8).unwrap();
        }
        w.write(0, 5).unwrap();
        let want_len = w.finish();
        assert_eq!(&got[..len], &want[..want_len]);
        let back = decode_hello(&got[..len]).unwrap();
        assert_eq!(back, msg);
        assert!(back.is_spectator() && !back.consents_to_watch());
    }

    /// **The shapes no client builds are refused at both ends.** Each is a
    /// value a forged hello could carry to confuse the shard about what the
    /// session is: an unknown flag, a watcher that also claims to be watched,
    /// a watcher with a name, a target on a player's hello, a name that is
    /// too long or not printable ASCII.
    #[test]
    fn the_hello_refuses_every_shape_no_client_builds() {
        let base = Hello::this_build();
        let mut buf = [0u8; MAX_STREAM_MSG_BYTES];
        let mut someone = [0u8; ADDRESS_BYTES];
        someone[3] = 7;
        for bad in [
            Hello {
                flags: 1 << 4,
                ..base
            },
            // A commander only from an agent, never a spectator, and always
            // naming somebody.
            Hello {
                flags: HELLO_COMMANDER,
                target: Address(someone),
                ..base
            },
            Hello {
                flags: HELLO_AGENT | HELLO_COMMANDER,
                ..base
            },
            Hello {
                flags: HELLO_SPECTATE | HELLO_COMMANDER,
                target: Address(someone),
                ..base
            },
            Hello {
                flags: HELLO_SPECTATE | HELLO_AGENT,
                ..base
            },
            Hello {
                flags: HELLO_SPECTATE | HELLO_WATCHABLE,
                ..base
            },
            Hello {
                flags: HELLO_SPECTATE,
                name: Name::new("x").unwrap(),
                ..base
            },
            Hello {
                target: Address(someone),
                ..base
            },
        ] {
            assert_eq!(
                encode_hello(&bad, &mut buf),
                Err(WireError::Range),
                "{bad:?} must not encode"
            );
            // And a hand-built frame of the same shape must not decode. Built
            // with the bit writer because the encoder above refuses it.
            let mut raw = [0u8; MAX_STREAM_MSG_BYTES];
            let mut w = BitWriter::new(&mut raw);
            w.write(KIND_HELLO, KIND_BITS).unwrap();
            w.write(bad.proto_ver as u32, 16).unwrap();
            w.write(bad.ver, 32).unwrap();
            w.write(bad.build as u32, 32).unwrap();
            w.write((bad.build >> 32) as u32, 32).unwrap();
            w.write(bad.flags as u32, 8).unwrap();
            if bad.flags & (HELLO_SPECTATE | HELLO_COMMANDER) != 0 {
                for b in bad.target.0 {
                    w.write(b as u32, 8).unwrap();
                }
            }
            w.write(bad.name.len() as u32, 5).unwrap();
            for b in bad.name.as_str().bytes() {
                w.write(b as u32, 8).unwrap();
            }
            let n = w.finish();
            // A player hello with a target has nowhere to put it on the wire,
            // so its hand-built twin IS a valid player hello; every other
            // shape here must be refused.
            if bad.target.is_guest() || bad.is_spectator() || bad.flags & HELLO_COMMANDER != 0 {
                assert_eq!(
                    decode_hello(&raw[..n]),
                    Err(WireError::Malformed),
                    "{bad:?} must not decode"
                );
            }
        }
        assert!(Name::new("seventeen-letters").is_none(), "17 bytes");
        assert!(Name::new("tab\there").is_none(), "control byte");
        assert!(Name::new("jév").is_none(), "not ASCII");
        assert_eq!(Name::new("sixteen-letters!").unwrap().len(), 16);
        // A declared length past the cap is refused rather than clamped.
        let mut raw = [0u8; MAX_STREAM_MSG_BYTES];
        let mut w = BitWriter::new(&mut raw);
        w.write(KIND_HELLO, KIND_BITS).unwrap();
        w.write(PROTO_VER as u32, 16).unwrap();
        w.write(0, 32).unwrap();
        w.write(0, 32).unwrap();
        w.write(0, 32).unwrap();
        w.write(0, 8).unwrap();
        w.write(17, 5).unwrap();
        for _ in 0..17 {
            w.write(b'a' as u32, 8).unwrap();
        }
        let n = w.finish();
        assert_eq!(decode_hello(&raw[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn a_guild_tag_is_two_to_five_of_a_z_0_9_and_a_forged_one_is_refused() {
        let g = Guild::new("OWL", Some("teal")).unwrap();
        assert_eq!((g.tag(), g.color()), ("OWL", Some("teal")));
        assert_eq!(Guild::new("RVN2", Some("plaid")).unwrap().color(), None);
        for bad in ["", "A", "TOOLONG", "owl", "O-L", "ÖWL"] {
            assert!(Guild::new(bad, None).is_none(), "{bad:?}");
        }
        let round = |g: &Guild| {
            let mut raw = [0u8; 16];
            let mut w = BitWriter::new(&mut raw);
            write_guild(&mut w, g).unwrap();
            let n = w.finish();
            read_guild(&mut BitReader::new(&raw[..n]))
        };
        assert_eq!(round(&g), Ok(g));
        assert_eq!(round(&Guild::NONE), Ok(Guild::NONE));
        // A one-byte tag, a lowercase byte, a colour past the list: refused.
        for (len, byte, color) in [(1u32, b'A', 0u32), (3, b'a', 0), (3, b'A', 9)] {
            let mut raw = [0u8; 16];
            let mut w = BitWriter::new(&mut raw);
            w.write(len, GUILD_LEN_BITS).unwrap();
            for _ in 0..len {
                w.write(byte as u32, 8).unwrap();
            }
            w.write(color, GUILD_COLOR_BITS).unwrap();
            let n = w.finish();
            assert_eq!(
                read_guild(&mut BitReader::new(&raw[..n])),
                Err(WireError::Malformed)
            );
        }
    }

    /// **An older client's hello still meets the version gate.** A v78 hello
    /// stops after `build`; the v79 decoder refuses it, and the peek does not,
    /// which is the whole reason the shard peeks first.
    #[test]
    fn a_pre_v79_hello_is_read_for_its_version_only() {
        let mut raw = [0u8; MAX_STREAM_MSG_BYTES];
        let mut w = BitWriter::new(&mut raw);
        w.write(KIND_HELLO, KIND_BITS).unwrap();
        w.write(78, 16).unwrap();
        w.write(1_000, 32).unwrap();
        w.write(0x1111, 32).unwrap();
        w.write(0x2222, 32).unwrap();
        let n = w.finish();
        assert!(decode_hello(&raw[..n]).is_err(), "the old layout");
        assert_eq!(peek_hello_version(&raw[..n]), Ok(78));
    }

    /// The watch message round-trips and pins its field order by hand.
    #[test]
    fn the_watch_message_writes_its_fields_where_the_doc_says() {
        let mut a = [0u8; ADDRESS_BYTES];
        for (i, b) in a.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(11).wrapping_add(1);
        }
        let msg = Watch {
            address: Address(a),
            agent: true,
            name: Name::new("jev").unwrap(),
        };
        let mut got = [0u8; MAX_STREAM_MSG_BYTES];
        let len = encode_watch(&msg, &mut got).unwrap();
        let mut want = [0u8; MAX_STREAM_MSG_BYTES];
        let mut w = BitWriter::new(&mut want);
        w.write(KIND_WATCH, KIND_BITS).unwrap();
        for b in a {
            w.write(b as u32, 8).unwrap();
        }
        w.write(1, 1).unwrap();
        w.write(3, 5).unwrap();
        for c in b"jev" {
            w.write(*c as u32, 8).unwrap();
        }
        let want_len = w.finish();
        assert_eq!(&got[..len], &want[..want_len]);
        assert!(len <= MAX_STREAM_MSG_BYTES);
        assert_eq!(decode_watch(&got[..len]).unwrap(), msg);
        assert_eq!(peek_kind(&got[..len]), Ok(KIND_WATCH));
    }

    /// Two codes reading the same is a player who cannot tell which no they
    /// got — and the ticket/auth pair is the one that would actually collide,
    /// because both are "the shard would not let me in".
    #[test]
    fn no_two_refusals_read_the_same() {
        let all = [
            REFUSE_VERSION,
            REFUSE_FULL,
            REFUSE_AUTH,
            REFUSE_TICKET,
            REFUSE_BUILD,
            REFUSE_ADMIN,
            REFUSE_WATCH,
            REFUSE_WATCH_FULL,
            REFUSE_WATCH_ENDED,
            REFUSE_IN_USE,
            REFUSE_AGENTS,
            REFUSE_LINK,
            REFUSE_RESTART,
            REFUSE_WIPE,
        ];
        for (i, a) in all.iter().enumerate() {
            for b in all.iter().skip(i + 1) {
                assert_ne!(
                    refuse_text(*a).expect("gated above"),
                    refuse_text(*b).expect("gated above"),
                    "codes {a} and {b}"
                );
            }
        }
    }

    /// The layout claim in `REFUSE_TICKET`'s own doc: it is a value in a
    /// field that was always eight bits wide, so nothing about the wire
    /// moved and `PROTO_VER` does not bump. If this ever fails, the doc
    /// comment is lying and the golden needs regenerating.
    #[test]
    fn a_new_refusal_code_does_not_move_the_wire() {
        let mut a = [0u8; 8];
        let mut b = [0u8; 8];
        let la = encode_refuse(&Refuse { code: REFUSE_AUTH }, &mut a).unwrap();
        let lb = encode_refuse(
            &Refuse {
                code: REFUSE_TICKET,
            },
            &mut b,
        )
        .unwrap();
        assert_eq!(la, lb, "a refusal is a fixed-width frame whatever the code");
        assert_eq!(decode_refuse(&b[..lb]).unwrap().code, REFUSE_TICKET);
        // And an older build's code still decodes to itself, which is what
        // makes this backward-compatible rather than merely small.
        assert_eq!(decode_refuse(&a[..la]).unwrap().code, REFUSE_AUTH);
    }
}
