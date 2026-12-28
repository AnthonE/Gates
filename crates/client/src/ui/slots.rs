//! The inventory grid, the container panel, and the move verb between them.
//!
//! ## Why this file is careful out of proportion to its size
//!
//! `CLAUDE.md`'s trap list names the item-move verb twice over. It is *the
//! most bug-prone thing in the reference* — three Oxide fixes in 28 minutes
//! on one 2019 day, the third titled as a fix of the fix, every one of them
//! a one-line splice-point move on move/stack/loot, and every one landing as
//! **the server disconnecting the client**, because a container state that
//! diverges reads as a forged request. And it is a **positional payload**,
//! the class where ~27 of Oxide's shipped corrections were the right value
//! in the wrong position and their own per-method hash gate caught none of
//! them.
//!
//! Two things follow, and both are structural rather than careful:
//!
//! 1. **[`MoveArgs`] has named fields and encodes itself.** The browser
//!    client marshals six positional `u32`s into a C ABI call and has to
//!    keep `MOVE_ARG_ORDER` and a JS smoke gate alive to state the order
//!    once (`web/src/invmove.js`). Nothing native needs that: the fields
//!    are named at construction, named at [`MoveArgs::encode`], and the
//!    compiler refuses a transposition between two of the four `u8`s the
//!    moment their names disagree. The whole failure class is closed by the
//!    type rather than watched by a gate.
//! 2. **Every refusal is checked before anything is marshalled**, in the
//!    order below, because the trap is validation ORDERING against the
//!    mutation. [`move_args`] returning `Some` *is* the proof they passed.
//!
//! ## Why the client refuses moves the encoder would carry
//!
//! `encode_action_move` bounds both slots against a flat `INV_SLOTS` and
//! lets box slot 20 encode; `sim_core::inventory::slots_in` bounds each slot
//! against **its own** container's width and answers `REFUSE_M_SLOT`. That
//! gap is deliberate on the wire's side — a tight check in the encoder would
//! make an over-wide slot a *frame* error, and a frame error ends the
//! session, which is the reference's disconnect-on-a-container-bug failure
//! exactly. So the encoder stays loose and the sim refuses politely, which
//! leaves the client owing the check: without it, a drop on box slot 20
//! encodes, crosses the wire, and comes back refused — a round trip and a
//! rolled-back prediction for a move this side could see was malformed.
//!
//! That is the quantize-both-sides law applied to containers: **the panel
//! must not draw a move it cannot address**, and it must send the values it
//! drew.

use protocol::event::ItemCatalog;
use protocol::{encode_action_move, WireError};
use sim_core::combat::{
    ARMOR_MAX_PCT, WEAR_BODY, WEAR_FACE, WEAR_FEET, WEAR_HANDS, WEAR_HEAD, WEAR_LEGS, WEAR_SHIRT,
};
use sim_core::deploy::{box_key, holds_items, DeployContent, DeployRec};
use sim_core::gather::ItemStack;
use sim_core::inventory::{
    deposit_refused, deposits_into, is_own, CONT_BAG, CONT_BODY, CONT_BOX, CONT_MAX, CONT_SELF,
    CONT_WEAR, CONT_WORLD,
};
use sim_core::limits::{HOTBAR_SLOTS, INV_SLOTS, WEAR_SLOTS};

/// Slots addressable in a container of `kind` — `sim_core::inventory`'s
/// `slots_in`, re-exported rather than mirrored so the two cannot drift.
pub use sim_core::inventory::slots_in;
/// May a player put something into a container of this kind — the sim's
/// own predicate, re-exported for [`slots_in`]'s reason. The panel draws
/// the answer *before* the release (a red edge on a crate's cells), and a
/// second list of which containers are loot-only is the drift this
/// re-export exists to make impossible.
pub use sim_core::inventory::takes_deposits;

/// Rows of six below the belt, so 6 + 24 = `INV_SLOTS`. The reference frame
/// (the reference `inventory.jpeg`) is the same shape and for the same reason:
/// the belt is the row the world can see.
pub const GRID_COLS: usize = HOTBAR_SLOTS;
/// Rows in the main grid, below the belt.
pub const GRID_ROWS: usize = (INV_SLOTS - HOTBAR_SLOTS) / GRID_COLS;

const _: () = assert!(HOTBAR_SLOTS + GRID_ROWS * GRID_COLS == INV_SLOTS);

/// The hotbar slot a scroll of `notches` lands on, wrapping at both ends.
///
/// Pure, and here rather than inside `render::input`, for this module's own
/// stated reason: a mapping that lives inside a system is a mapping no test
/// in the code tier can call.
///
/// `notches` is signed, and **negative walks toward slot 1** — a wheel pushed
/// away from the player. That is the direction every reference this client's
/// players arrive from uses, and it is the half of a scroll binding that is
/// actually worth gating, because it is invisible in a screenshot and wrong
/// in exactly one of two ways.
///
/// **It wraps rather than saturating.** Six slots under a wheel is a ring;
/// saturating would make the wheel unable to reach slot 6 from slot 1 without
/// a full sweep back, which is the one thing a wheel is for.
pub fn hotbar_scrolled(sel: u8, notches: i32) -> u8 {
    (sel as i32)
        .wrapping_add(notches)
        .rem_euclid(HOTBAR_SLOTS as i32) as u8
}

/// Where a slot sits on screen, in cells. Row 0 is the belt; rows 1.. are
/// the main grid. Pure geometry — the render layer multiplies by a cell
/// size and adds an origin, and nothing else knows the layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub col: usize,
    pub row: usize,
}

/// How many slots of `kind` there are to address, `cont` being the open
/// container's own slots: the kind's bound is only the widest box's, and a
/// stack aimed past a small one's eighteen is refused by the sim.
fn width(kind: u8, cont: &[ItemStack]) -> usize {
    if is_own(kind) {
        slots_in(kind)
    } else {
        slots_in(kind).min(cont.len())
    }
}

/// The cell a slot index draws in, or `None` past the container's width.
pub fn cell_of(kind: u8, slot: usize) -> Option<Cell> {
    if slot >= slots_in(kind) {
        return None;
    }
    Some(Cell {
        col: slot % GRID_COLS,
        row: slot / GRID_COLS,
    })
}

/// How much of a stack a drag carries. The reference's three gestures, and
/// the sim takes any `count` up to the stack, so all three are one verb with
/// different arithmetic rather than three verbs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Grab {
    /// Left-drag: the whole stack.
    #[default]
    All,
    /// Right-drag: half, rounded **up**, so a stack of one still moves
    /// rather than becoming a drag that silently does nothing.
    Half,
    /// Ctrl-drag: a single unit.
    One,
    /// **As much as the destination was measured to take** — minted only
    /// by [`quick_move`], never by a drag, which is why it carries a
    /// number where the other three carry a rule.
    ///
    /// The number comes off the catalog's `stack_max` and the destination
    /// slot's own count, so it is *the room that is there* rather than a
    /// hope: `plan_move` refuses a merge of `count > room` outright
    /// instead of clamping (a clamp is the silent divergence the whole
    /// move verb exists to avoid), so the panel has to do the measuring
    /// before it sends. Still bounded by `held` below, like the other
    /// three — a count no stack can back is refused by [`move_args`]
    /// whatever asked for it.
    Fit(u16),
}

impl Grab {
    /// Units this gesture takes out of a stack of `held`. Zero in, zero out
    /// — an empty slot is refused by [`move_args`], not clamped here.
    pub fn units(self, held: u16) -> u16 {
        match self {
            Grab::All => held,
            Grab::Half => held.div_ceil(2),
            Grab::One => held.min(1),
            Grab::Fit(n) => n.min(held),
        }
    }
}

/// A drag in flight: where it started and what it took.
///
/// Held by the render layer for exactly as long as the pointer is down. It
/// is **not** a prediction — the sim owns the containers and the panel
/// redraws from the next sync — so releasing over nothing simply drops it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Drag {
    pub kind: u8,
    pub slot: usize,
    pub grab: Grab,
    /// What the slot held when the pointer went down, so the label under
    /// the cursor is drawn from the same numbers the move will send.
    pub stack: ItemStack,
}

/// A validated move, ready for the wire. **Named fields, and the only
/// constructor is [`move_args`]** — a value of this type is the proof that
/// every refusal below was checked, in order, before anything was
/// marshalled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveArgs {
    /// The open container's handle — a bag id or a packed box address. Zero
    /// for a move inside your own inventory, and zero is **normalized here
    /// rather than trusted from the caller**: `world.rs` never reads the
    /// field for a self→self move and the encoder does not range-check it,
    /// so a stray handle would cross the wire and enter the WAL as a value
    /// nothing validates — which is where a wrong value lives forever.
    pub bag: u32,
    pub from_kind: u8,
    pub from_slot: u8,
    pub to_kind: u8,
    pub to_slot: u8,
    pub count: u16,
}

impl MoveArgs {
    /// Encode onto the reliable lane. The one call site of
    /// `encode_action_move` in the native client, so the argument order is
    /// written down exactly once and every field arrives by name.
    pub fn encode(&self, buf: &mut [u8]) -> Result<usize, WireError> {
        encode_action_move(
            self.bag,
            self.from_kind,
            self.from_slot,
            self.to_kind,
            self.to_slot,
            self.count,
            buf,
        )
    }
}

/// Marshal a drag into a move, or refuse it here rather than on the wire.
///
/// `inv` is the authoritative own-inventory view and `cont` the open
/// container's; **the count comes off whichever holds the source**, never
/// off the panel's label. The panel holds "Wood ×8" as a string and parsing
/// an 8 back out of it would be inventing the payload.
///
/// The refusals, in the order they are checked — the order is the point:
///
/// 1. **A kind past `CONT_MAX`.** The encoder range-checks it too, but a
///    refusal that has to cross the wire is a refusal the panel has already
///    drawn.
/// 2. **Two different ground containers.** The command carries ONE handle,
///    so bag→box is a destination the message cannot address and the sim
///    answers `REFUSE_M_NO_CONTAINER`. Same-kind passes: rearranging one
///    open box is box→box.
/// 3. **A slot past its own container's width**, by [`slots_in`] — see the
///    module note for why the encoder deliberately does not do this.
/// 4. **The same address twice.** The same slot *number* across two kinds
///    is a different address and is fine.
/// 5. **A ground end with a zero handle.** Not defensive tidying:
///    `deploy.rs`'s `box_index` has no zero guard and a box at cell (0,0)
///    level 0 packs to handle 0, so sending 0 for "no container known"
///    would move items in a stranger's box rather than being refused.
/// 6. **A deposit into a container that takes none** (`takes_deposits`,
///    wire v64), on both of a move's landing sites — a swap out of a
///    loot-only crate puts the occupant *into* it. The sim's predicate,
///    not a second list; the panel says the crate's own sentence before
///    a release ever reaches this ladder.
/// 7. **A count of zero, or more than the source holds.** The sim does not
///    clamp — a clamp is the silent divergence this verb exists to avoid —
///    so a count the client cannot back with a stack is refused here.
#[allow(clippy::too_many_arguments)]
pub fn move_args(
    bag: u32,
    from_kind: u8,
    from_slot: usize,
    to_kind: u8,
    to_slot: usize,
    grab: Grab,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack],
    worn: &[ItemStack],
) -> Option<MoveArgs> {
    // 1 · a kind the wire's two-bit field will carry.
    if from_kind > CONT_MAX || to_kind > CONT_MAX {
        return None;
    }
    // 2 · one ground container, or none. Which one is the handle's owner.
    //
    //     `is_own`, not `!= CONT_SELF`, and it is `sim_core`'s predicate
    //     rather than a second one written here — the same reason
    //     `slots_in` is re-exported above. A player carries two containers
    //     since armor v1, and both of them are addressed without a handle.
    let ground = if !is_own(from_kind) {
        from_kind
    } else {
        to_kind
    };
    if !is_own(from_kind) && !is_own(to_kind) && from_kind != to_kind {
        return None;
    }
    // 3 · each slot inside its OWN container's width: the open container's is
    //     as long as `cont` is handed in (`ClientCore::open_slots`).
    if from_slot >= width(from_kind, cont) || to_slot >= width(to_kind, cont) {
        return None;
    }
    // 4 · not the address it came from.
    if from_kind == to_kind && from_slot == to_slot {
        return None;
    }
    // 5 · the handle. Normalized to zero when both sides are on the
    //     player, required non-zero for anything on the ground.
    //
    //     **This check is why the wear panel would have looked broken
    //     rather than refused.** Under `ground != CONT_SELF` a
    //     `CONT_SELF → CONT_WEAR` move takes `ground == CONT_WEAR`, has no
    //     handle to offer, and returns `None` here — which sends nothing
    //     at all, so the drag snaps back with no refusal, no event and no
    //     toast. Worse, with a box open it would have shipped the *box's*
    //     `box_key` as a wear move's handle.
    let handle = if is_own(ground) { 0 } else { bag };
    if !is_own(ground) && handle == 0 {
        return None;
    }
    // 6 · the container that takes nothing a player hands it
    //     (`REFUSE_M_NO_INPUT`, wire v64). Asked with the sim's own
    //     predicate and on both of a move's landing sites, because a
    //     swap out of a crate deposits the occupant into it.
    //
    //     **The panel prints the sentence before it reaches here.**
    //     `refusal_text(REFUSE_M_NO_INPUT)` is what a release over a
    //     crate says, so the player hears the crate's own words and not
    //     this ladder's generic "cannot be addressed". This step is the
    //     backstop for that, and for every other caller: without it a
    //     quick-move aimed at a crate would cross the wire to be refused,
    //     which is the round trip this whole file exists to save.
    let src_view: &[ItemStack] = match from_kind {
        CONT_SELF => inv,
        CONT_WEAR => worn,
        _ => cont,
    };
    let dst_view: &[ItemStack] = match to_kind {
        CONT_SELF => inv,
        CONT_WEAR => worn,
        _ => cont,
    };
    if deposit_refused(
        from_kind,
        to_kind,
        src_view.get(from_slot).copied().unwrap_or_default(),
        dst_view.get(to_slot).copied().unwrap_or_default(),
    ) {
        return None;
    }
    // 7 · the count, read from the source container's own view.
    //
    //     Three views since the body moved off the ground subscription
    //     (`NOW.md` §0eq item 4): the pack, the body, and whatever is
    //     open. This was a two-way pick on `== CONT_SELF` while the wear
    //     slots lived in `cont`, and leaving it that way would have read
    //     a helmet's count out of the open box's slot 0 — the right
    //     value in the wrong container, which is the positional-payload
    //     shape and would have shipped a plausible `count`.
    //
    //     `get` rather than an index: step 3 already bounded `from_slot`
    //     against `slots_in(from_kind)`, but `worn` is a slice and its
    //     width is no longer proved by its type.
    //
    //     `src_view` is the same pick step 6 already made — one `match`
    //     rather than two. Two copies of "which array holds this kind"
    //     is the shape that put a helmet's count where a box's belonged.
    let held = src_view.get(from_slot).map_or(0, |s| s.count);
    let count = grab.units(held);
    if count == 0 || count > held {
        return None;
    }

    Some(MoveArgs {
        bag: handle,
        // `try_from` rather than `as`: slot 3 above already bounded these
        // by `slots_in`, so a failure here is unreachable — and an `as`
        // truncation on an unreachable path is exactly how a wrong value
        // reaches a WAL nothing validates.
        from_kind,
        from_slot: u8::try_from(from_slot).ok()?,
        to_kind,
        to_slot: u8::try_from(to_slot).ok()?,
        count,
    })
}

/// Is the open container a carcass or a body: a `CONT_BAG` that does not
/// look like a pack ([`WireBag::kind`])? Those are exactly the bags the sim
/// keys on a mob-tagged owner (`WireBag::of`: an animal's slot or
/// `CORPSE_OWNER`), which `World::move_item` makes take-only. A bag not in
/// the client's set answers `false`, and the shard still refuses.
///
/// [`WireBag::kind`]: protocol::event::WireBag::kind
pub fn take_only_bag(cont_kind: u8, cont_handle: u32, bags: &[protocol::event::WireBag]) -> bool {
    cont_kind == CONT_BAG
        && bags
            .iter()
            .any(|b| b.id == cont_handle && b.kind != protocol::event::BAG_KIND_PACK)
}

/// Is the open container a supply crate (`WireBag::is_crate`)?
pub fn supply_crate(cont_kind: u8, handle: u32, bags: &[protocol::event::WireBag]) -> bool {
    cont_kind == CONT_BAG && bags.iter().any(|b| b.id == handle && b.is_crate())
}

/// The kind [`refusal_text_in`] speaks of the open container as: a supply
/// crate is a bag to the sim and says a crate's sentence, not a carcass's.
pub fn spoken_kind(cont_kind: u8, handle: u32, bags: &[protocol::event::WireBag]) -> u8 {
    if supply_crate(cont_kind, handle, bags) {
        CONT_WORLD
    } else {
        cont_kind
    }
}

/// Would this move put something into a take-only bag ([`take_only_bag`]):
/// forward, or by a swap sending the occupant back? The sim's own
/// `deposits_into`, asked as `World::move_item` asks it, so a drag, a
/// right-click and the red edge refuse what the shard would.
pub fn take_only_refused(
    take_only: bool,
    from_kind: u8,
    to_kind: u8,
    src: ItemStack,
    dst: ItemStack,
) -> bool {
    take_only && deposits_into(CONT_BAG, from_kind, to_kind, src, dst)
}

/// [`refusal_text`] for what is open: `REFUSE_M_NO_INPUT` is a crate's and
/// a carcass's alike (one code, the shard's), so the sentence is picked by
/// the open kind, the way `note_refusal` picks the oven's by its machine.
pub fn refusal_text_in(reason: u8, cont_kind: u8) -> &'static str {
    if reason as u32 == sim_core::inventory::REFUSE_M_NO_INPUT && cont_kind == CONT_BAG {
        "a carcass takes nothing - you can only take from it"
    } else {
        refusal_text(reason)
    }
}

/// Why a move bounced, for the panel's status line. `sim_core`'s
/// `REFUSE_M_*` in words; the numbers are the sim's and the sentences are
/// this side's.
pub fn refusal_text(reason: u8) -> &'static str {
    use sim_core::inventory::{
        REFUSE_M_BUSY, REFUSE_M_COUNT, REFUSE_M_EMPTY, REFUSE_M_GIVE, REFUSE_M_NO_CONTAINER,
        REFUSE_M_NO_INPUT, REFUSE_M_NO_ROOM, REFUSE_M_OVEN, REFUSE_M_REACH, REFUSE_M_SAFE,
        REFUSE_M_SLOT, REFUSE_M_TABLE, REFUSE_M_TURRET, REFUSE_M_UNSTACKABLE, REFUSE_M_WEAR,
    };
    match reason as u32 {
        REFUSE_M_SLOT => "that slot is not addressable",
        REFUSE_M_EMPTY => "there is nothing in that slot",
        REFUSE_M_COUNT => "that is more than the stack holds",
        REFUSE_M_NO_ROOM => "it does not fit there",
        REFUSE_M_NO_CONTAINER => "that container is gone",
        REFUSE_M_REACH => "too far away",
        REFUSE_M_UNSTACKABLE => "that item cannot be moved",
        REFUSE_M_OVEN => "a fire takes fuel and what it cooks",
        // The reason armor v1 minted, unwired until v52: a helmet dragged
        // onto the body slot, or anything that is not armor dragged onto
        // either, bounced with the generic word. The client refuses most
        // of these before the round trip now (`wearable_here`), so what
        // reaches this arm is the disagreement — a stale catalog, or a
        // slot the server knows about and this build does not.
        REFUSE_M_WEAR => "that is not what goes in that slot",
        // The container's own refusal (v64). Named after the crate, which
        // `container_title` calls that panel; a carcass gives it too, and
        // `refusal_text_in` says that one's sentence by the open kind.
        REFUSE_M_NO_INPUT => "that crate gives loot and takes none",
        // The research table's two (v73). Its slot rule names both slots,
        // because the fix is to put the thing in the OTHER one as often as
        // it is to take it away.
        REFUSE_M_TABLE => "the table takes one thing to research and its junk",
        REFUSE_M_BUSY => "the table is researching - wait for it to finish",
        // THE GATE's "No Looting" (v92), Rust's popup. A bag lying in the
        // zone is take-only for its owner too, so the same reason refuses
        // a stash into one.
        REFUSE_M_SAFE => "you can't loot other players, or stash in a bag, in a safe zone",
        // A give (v102): their pack, not a slot you dragged to.
        REFUSE_M_GIVE => "their pack has no room for that",
        // The turret panel (v148): one gun, then six stacks of its rounds.
        REFUSE_M_TURRET => "a turret takes a gun in WEAPON and its rounds in AMMO",
        _ => "refused",
    }
}

/// The protection a worn set is worth, whole percent — the client's read
/// of `sim_core::combat::worn_pct`, off the catalog columns wire v52
/// added.
///
/// **The same arithmetic, deliberately, and gated against the original**
/// (`tests/ui.rs` §H). Both sum every slot rather than the slot that was
/// hit, both pay a piece only in the slot its baked row names — the check
/// is against the *row*, not against where the stack is sitting — and both
/// clamp to `combat::ARMOR_MAX_PCT`. A second implementation is what this
/// is, and it is the shape `CLAUDE.md` warns about; what makes it safe is
/// that the gate drives the sim's function and this one over the same
/// worn sets and compares, rather than rebuilding this one's body.
///
/// `worn` is the client's view of the `CONT_WEAR` container. It is a
/// **slice** rather than a fixed array because the view moved: it was
/// `cont`, `INV_SLOTS` wide with a tail of zeros, until the body got its
/// own `WEAR_SLOTS`-wide stream (2026-08-28, `NOW.md` §0eq item 4). The
/// `take(WEAR_SLOTS)` is unchanged and is why both shapes are correct
/// here — it reads the sim's own width and nothing past it, so a
/// smuggled stack in slot 7 protects nobody either way.
pub fn worn_pct(catalog: &ItemCatalog, worn: &[ItemStack]) -> u32 {
    let mut pct = 0u32;
    for (i, stack) in worn.iter().enumerate().take(WEAR_SLOTS) {
        if stack.count > 0 && catalog.wear_slot(stack.item as usize) as usize == i + 1 {
            pct += catalog.armor_pct(stack.item as usize) as u32;
        }
    }
    pct.min(ARMOR_MAX_PCT)
}

/// What a worn set keeps out of the cold, whole percent: the sum of every
/// piece's `warmth_pct` in the slot its row names (clothing v1). Negative
/// pieces (a road sign jacket) are summed in as they are, so the line says
/// what the set nets. `exposure::target_chill` halves the keep when soaked,
/// which the line does not try to say.
pub fn worn_warmth(catalog: &ItemCatalog, worn: &[ItemStack]) -> i32 {
    worn.iter()
        .enumerate()
        .take(WEAR_SLOTS)
        .filter(|(i, s)| s.count > 0 && catalog.wear_slot(s.item as usize) as usize == i + 1)
        .map(|(_, s)| catalog.warmth_pct(s.item as usize) as i32)
        .sum()
}

/// What a worn set wards off of the Verdigris, whole percent, held to
/// `[exposure] fel_ward_max`'s shipped 90 the way the sim holds it.
pub fn worn_ward(catalog: &ItemCatalog, worn: &[ItemStack]) -> u32 {
    let sum: u32 = worn
        .iter()
        .enumerate()
        .take(WEAR_SLOTS)
        .filter(|(i, s)| s.count > 0 && catalog.wear_slot(s.item as usize) as usize == i + 1)
        .map(|(_, s)| catalog.ward_pct(s.item as usize) as u32)
        .sum();
    sum.min(WARD_SHOWN_MAX)
}

/// The most ward the panel says a set has: the shipped `fel_ward_max`.
pub const WARD_SHOWN_MAX: u32 = 90;

/// May this item be worn in wear-container slot `s`? The client's read of
/// `sim_core::combat::wearable_in`, off the same catalog column.
///
/// This is what lets a wrong-slot drag be refused **before** the round
/// trip, on the sim's own predicate rather than a second list of what
/// counts as armor. `s` is a container slot index and is bounded here
/// rather than at the caller: `s + 1` on a `u8` wraps to 0 in release and
/// `0` is `WEAR_NONE`, so an unbounded `s = 255` would answer *true* for
/// every non-armor item — the hardening the merge-gate judge asked for on
/// `wearable_in`, taken at both copies rather than one.
pub fn wearable_here(catalog: &ItemCatalog, item: u16, s: usize) -> bool {
    s < WEAR_SLOTS && catalog.wear_slot(item as usize) as usize == s + 1
}

/// Is a ground container open — is the player **looting**?
///
/// One name for a state two parts of the inventory page key off: the
/// container grid is drawn, and quick craft is not. `is_own`
/// rather than `!= CONT_SELF`, which is `sim_core`'s own distinction and
/// the reason it exists — the body is a container the player carries, and
/// it is never what `ClientCore::cont_kind` holds, so the two spellings
/// agree today and only one of them keeps agreeing.
pub fn looting(cont_kind: u8) -> bool {
    !is_own(cont_kind)
}

/// What a right-click on a slot with no drag resolves to.
///
/// Three outcomes and the gesture has all three, which is why this is one
/// value rather than an `if` inside a Bevy system: the whole decision is
/// testable from the code tier (`tests/ui.rs` §T) and the system does
/// nothing but send what it is handed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quick {
    /// Send this move. The destination slot is the panel's own pick — see
    /// [`quick_move`] for how it is measured.
    Send(MoveArgs),
    /// No container is open, so the gesture keeps its old meaning: use
    /// the item in this **inventory** slot (`ACT_CONSUME`).
    Use(usize),
    /// Nothing to send, and this is the line to print. Never silence: a
    /// panel that cannot say why it did nothing is the dark-panel defect,
    /// and a right-click that looks like it failed is exactly where a
    /// player assumes the game is broken.
    Refused(&'static str),
}

/// Where a right-click sends a stack, with a container open.
///
/// **The gesture the operator asked for** (2026-09-16: *"right clicking
/// should put it into ur inventory u dont have to drag"*), and it is the
/// reference's too — a right-click on a slot in an open loot panel
/// transfers the stack rather than using it.
///
/// The rule is one sentence: **with a ground container open, a right-click
/// moves a stack to the other side.** Out of the container into the pack,
/// out of the pack (or off the body) into the container. With nothing
/// open it is [`Quick::Use`], which is the gesture this panel already had.
///
/// ## Picking the slot is the whole of the work
///
/// `plan_move` refuses a merge it cannot complete (`count > room` is
/// `REFUSE_M_NO_ROOM`, never a clamp), so a destination is only a
/// destination if the arithmetic is done first:
///
/// 1. **The first grid slot holding the same item with room**, and the
///    count is that room — so right-clicking 40 wood into a pack holding 990
///    of a 1,000 stack moves ten and leaves thirty, rather than being
///    refused. Same-item first, because the alternative scatters a resource
///    across fresh slots beside the pile it belongs in, which is the thing
///    that makes a quick-move worse than a drag.
/// 2. **Otherwise the first empty slot of the main grid**, and the count
///    is the whole stack. An empty slot always takes it: the source stack
///    was built under the sim's own ceiling. The **belt is last**, a match
///    on it included, for the reason the loop states — the reference's belt
///    is a separate container and cannot be a quick-move's target at all
///    (`reference/LOOT.md` §5, §9.5; since Nov 2026 not even onto a
///    matching stack), and ours is six slots of the same array, so the
///    order is where that difference has to be expressed: a belt match,
///    then an empty belt slot, only when the grid has no room.
/// 3. **Otherwise nothing**, with a line saying so.
///
/// ⚠ **A `stack_max` of 0 means "I do not know", not "unstackable"** —
/// an undelivered catalog row reads as zero, and the two are
/// indistinguishable here by construction (`ItemRow::stack_max`). Such a
/// ceiling measures no room anywhere, so step 1 finds nothing and the
/// stack lands in an empty slot, where the count needs no ceiling to be
/// safe and the sim answers `REFUSE_M_UNSTACKABLE` if the item genuinely
/// has no ladder. Reading 0 as unstackable *here* would instead refuse
/// every quick-move for the first seconds of a session while the catalog
/// drips in — the shape that is hardest to reproduce and easiest to
/// ship, which is why there is a gate on it
/// (`an_undripped_row_lands_in_an_empty_slot_rather_than_refusing`) even
/// though no current branch can get it wrong.
///
/// One move, one slot, because the wire's move verb addresses one slot.
/// The panel's right-click does not stop there: [`quick_move_stack`] asks
/// this again against a copy until the whole stack has gone across, so a
/// stack that half fits tops up the pile and lands the rest in a free
/// slot (NOW §0p2 4c).
#[allow(clippy::too_many_arguments)]
pub fn quick_move(
    cont_kind: u8,
    cont_handle: u32,
    from_kind: u8,
    from_slot: usize,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack],
    worn: &[ItemStack],
) -> Quick {
    let view = |kind: u8| -> &[ItemStack] {
        match kind {
            CONT_SELF => inv,
            CONT_WEAR => worn,
            _ => cont,
        }
    };
    let src = view(from_kind).get(from_slot).copied().unwrap_or_default();

    // Nothing open: the old gesture out of the pack — except clothing,
    // which a right-click puts on (the reference's rule), into the slot its
    // row names; and a right-click on a worn piece takes it off into the
    // first empty slot of the pack.
    if !looting(cont_kind) {
        let wear = catalog.wear_slot(src.item as usize) as usize;
        if from_kind == CONT_SELF && src.count > 0 && wear > 0 && wear <= WEAR_SLOTS {
            return move_args(
                0,
                CONT_SELF,
                from_slot,
                CONT_WEAR,
                wear - 1,
                Grab::All,
                inv,
                cont,
                worn,
            )
            .map_or(Quick::Refused("that cannot be worn there"), Quick::Send);
        }
        if from_kind == CONT_WEAR && src.count > 0 {
            let Some(to) = (0..INV_SLOTS).find(|&s| inv[s].count == 0) else {
                return Quick::Refused("no room in your inventory to take that off");
            };
            return move_args(
                0,
                CONT_WEAR,
                from_slot,
                CONT_SELF,
                to,
                Grab::All,
                inv,
                cont,
                worn,
            )
            .map_or(Quick::Refused("that cannot be taken off"), Quick::Send);
        }
        return if from_kind == CONT_SELF {
            Quick::Use(from_slot)
        } else {
            Quick::Refused("nothing is open to move that into")
        };
    }
    if src.count == 0 {
        return Quick::Refused("there is nothing in that slot");
    }

    // The other side. A move addresses one ground container
    // (`move_args` step 2), so the pack is where anything in the
    // container goes and the container is where anything on the player
    // goes — including off the body, which is the reference's rule too.
    let to_kind = if is_own(from_kind) {
        cont_kind
    } else {
        CONT_SELF
    };
    if !takes_deposits(to_kind) {
        return Quick::Refused(refusal_text(sim_core::inventory::REFUSE_M_NO_INPUT as u8));
    }

    let dst = view(to_kind);
    let cap = catalog.stack_max(src.item as usize);
    let width = width(to_kind, cont);
    let mut empty = None;
    let mut empty_belt = None;
    let mut belt_merge = None;
    for slot in 0..width {
        let there = dst.get(slot).copied().unwrap_or_default();
        if there.count == 0 {
            // **The belt is remembered separately, and it loses.** Our belt
            // is `inv[0..HOTBAR_SLOTS]` of the same array as the pack — one
            // container, one move verb, which is `inventory.rs`'s
            // deliberate simplification and is load-bearing in
            // `hold::held_in_hand`. The reference cannot have this
            // question: its belt is a *separate container*
            // (`containerBelt` beside `containerMain`, `reference/LOOT.md`
            // §5), so a quick-move out of a crate cannot reach it.
            //
            // Ours can, and "the first free slot" would mean the row the
            // scroll wheel cycles: loot a bag and your hands fill with
            // junk. So the grid is preferred and the belt is the fallback
            // for when the grid is full — which keeps the gesture able to
            // move everything that fits, without deciding what you hold.
            if to_kind == CONT_SELF && slot < HOTBAR_SLOTS {
                if empty_belt.is_none() {
                    empty_belt = Some(slot);
                }
            } else if empty.is_none() {
                empty = Some(slot);
            }
            continue;
        }
        // A merge. **An unknown ceiling refuses one by construction**
        // rather than by a guard: `cap` is 0 for a row that has not
        // dripped in, `there.count` is at least 1 in this branch, and
        // `saturating_sub` floors at zero — so an `if cap > 0` beside
        // this would read as load-bearing and change nothing. Same
        // sentence `plan_move` writes about the same call, one crate
        // over.
        //
        // The skin too, because `plan_move` asks it: two skins of one item
        // swap rather than merge there, so a top-up aimed across skins is
        // refused (or, at the whole count, a swap the plan never meant).
        // And the condition, for the same reason: a clone's genes ride it.
        if there.item == src.item && there.skin == src.skin && there.cond == src.cond {
            let room = cap.saturating_sub(there.count);
            // A match on the belt loses too, and to an empty grid slot as
            // well (the reference, Nov 2026: a quick-move goes to the main
            // inventory "even if there is a matching item on the belt"):
            // looted arrows land in the pack, not on the stack in your hand.
            if room > 0 && to_kind == CONT_SELF && slot < HOTBAR_SLOTS {
                if belt_merge.is_none() {
                    belt_merge = Some((slot, room));
                }
            } else if room > 0 {
                return finish(
                    cont_handle,
                    from_kind,
                    from_slot,
                    to_kind,
                    slot,
                    Grab::Fit(room),
                    inv,
                    cont,
                    worn,
                );
            }
        }
    }
    let pick = match (empty, belt_merge, empty_belt) {
        (Some(slot), _, _) => Some((slot, Grab::All)),
        (None, Some((slot, room)), _) => Some((slot, Grab::Fit(room))),
        (None, None, Some(slot)) => Some((slot, Grab::All)),
        (None, None, None) => None,
    };
    match pick {
        Some((slot, grab)) => finish(
            cont_handle,
            from_kind,
            from_slot,
            to_kind,
            slot,
            grab,
            inv,
            cont,
            worn,
        ),
        None => Quick::Refused("no room for that on the other side"),
    }
}

/// Marshal a picked destination through [`move_args`], so a quick-move is
/// held to every refusal a drag is — in the same order, by the same
/// constructor. **The panel has no second road to `MoveArgs`**, which is
/// what keeps the ordering trap closed for a gesture that picks its own
/// target.
#[allow(clippy::too_many_arguments)]
fn finish(
    bag: u32,
    from_kind: u8,
    from_slot: usize,
    to_kind: u8,
    to_slot: usize,
    grab: Grab,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack],
    worn: &[ItemStack],
) -> Quick {
    match move_args(
        bag, from_kind, from_slot, to_kind, to_slot, grab, inv, cont, worn,
    ) {
        Some(args) => Quick::Send(args),
        // Unreachable through the walk above, and reported rather than
        // swallowed if it ever is: a slot this side picked and this side
        // then refused is a bug in the picking, and a silent one would
        // read to a player as a right-click that does nothing.
        None => Quick::Refused("that move cannot be addressed from here"),
    }
}

/// A right-click followed through to the whole stack: [`quick_move`] asked
/// again and again against the caller's copies of both sides, each move
/// applied to them before the next is planned, until the source slot is
/// empty or the other side has no more room (NOW §0p2 4c). Rust's
/// right-click moves the stack, not the part of it the first slot took.
///
/// The moves land in `out`, first to last, and the return is the **first**
/// step's verdict: a caller handed anything but `Quick::Send` (a use, a
/// refusal) acts on it exactly as a single right-click would, and one
/// handed `Send` sends `out`. A remainder with nowhere to go stays where
/// it was, without a line — the first move went, so the gesture did
/// something, and the cell still holding the rest says the rest.
///
/// **The copies are the point.** Every move after the first is aimed at a
/// slot an earlier one changed, and the sim answers none of them before
/// the next is sent (the lane paces moves, `server::pace`), so planning
/// against the client's view would aim the second move at the slot the
/// first just filled: an over-ask the sim refuses, or a swap nobody meant.
/// The copies are never drawn — the panel still redraws from the sync.
///
/// With nothing open it stops after one move: a wear is one piece into
/// one slot.
#[allow(clippy::too_many_arguments)]
pub fn quick_move_stack(
    cont_kind: u8,
    cont_handle: u32,
    from_kind: u8,
    from_slot: usize,
    catalog: &ItemCatalog,
    inv: &mut [ItemStack; INV_SLOTS],
    cont: &mut [ItemStack],
    worn: &mut [ItemStack],
    out: &mut Vec<MoveArgs>,
) -> Quick {
    let first = quick_move(
        cont_kind,
        cont_handle,
        from_kind,
        from_slot,
        catalog,
        inv,
        cont,
        worn,
    );
    let Quick::Send(mut a) = first else {
        return first;
    };
    // Every move either empties the source or tops a slot of the other
    // side up to its ceiling (and that slot is never picked again), so the
    // other side's width bounds the walk: `INV_SLOTS` moves at most.
    for _ in 0..INV_SLOTS {
        out.push(a);
        if !looting(cont_kind) {
            break;
        }
        apply(&a, inv, cont, worn);
        match quick_move(
            cont_kind,
            cont_handle,
            from_kind,
            from_slot,
            catalog,
            inv,
            cont,
            worn,
        ) {
            Quick::Send(next) => a = next,
            _ => break,
        }
    }
    first
}

/// `1`-`6` over a slot: the stack under the pointer goes to belt slot
/// `belt`, topping up its like, else moving in or trading places. `None` over
/// that belt slot itself. `take_only` is [`take_only_bag`] of what is open.
#[allow(clippy::too_many_arguments)]
pub fn to_belt(
    cont_handle: u32,
    take_only: bool,
    from_kind: u8,
    from_slot: usize,
    belt: usize,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack; INV_SLOTS],
    worn: &[ItemStack],
) -> Option<Quick> {
    if from_kind == CONT_SELF && from_slot == belt {
        return None;
    }
    let from: &[ItemStack] = match from_kind {
        CONT_SELF => inv,
        CONT_WEAR => worn,
        _ => cont,
    };
    let src = from.get(from_slot).copied().unwrap_or_default();
    let dst = inv.get(belt).copied().unwrap_or_default();
    if src.count == 0 {
        return Some(Quick::Refused("there is nothing in that slot"));
    }
    // A swap puts the belt's stack back where this one came from, and a crate
    // or a carcass takes nothing.
    if deposit_refused(from_kind, CONT_SELF, src, dst)
        || take_only_refused(take_only, from_kind, CONT_SELF, src, dst)
    {
        return Some(Quick::Refused(refusal_text_in(
            sim_core::inventory::REFUSE_M_NO_INPUT as u8,
            from_kind,
        )));
    }
    let cap = catalog.stack_max(src.item as usize);
    let grab = if dst.count > 0 && dst.joins(&src) && cap > 0 {
        match cap.saturating_sub(dst.count) {
            0 => return Some(Quick::Refused("that stack is full")),
            room => Grab::Fit(room),
        }
    } else {
        Grab::All
    };
    Some(finish(
        cont_handle,
        from_kind,
        from_slot,
        CONT_SELF,
        belt,
        grab,
        inv,
        cont,
        worn,
    ))
}

/// Play a planned move onto the planning copies the way `plan_move` and
/// `resolve` will on the shard: the source loses `count` (and an emptied
/// slot zeroes both fields, `gather.rs`'s canonical empty), the
/// destination gains it, and a stack landing in an empty slot carries its
/// condition and skin. A looting quick-move only ever plans a transfer —
/// a merge of the same item and skin, or into an empty slot — so there is
/// no swap arm to mirror (a wear can swap, and is never applied).
pub(crate) fn apply(
    a: &MoveArgs,
    inv: &mut [ItemStack; INV_SLOTS],
    cont: &mut [ItemStack],
    worn: &mut [ItemStack],
) {
    fn side<'a>(
        kind: u8,
        inv: &'a mut [ItemStack; INV_SLOTS],
        cont: &'a mut [ItemStack],
        worn: &'a mut [ItemStack],
    ) -> &'a mut [ItemStack] {
        match kind {
            CONT_SELF => inv,
            CONT_WEAR => worn,
            _ => cont,
        }
    }
    let Some(from) = side(a.from_kind, inv, cont, worn).get_mut(a.from_slot as usize) else {
        return;
    };
    let src = *from;
    let n = a.count.min(src.count);
    from.count -= n;
    if from.count == 0 {
        *from = ItemStack::default();
    }
    if let Some(to) = side(a.to_kind, inv, cont, worn).get_mut(a.to_slot as usize) {
        if to.count == 0 {
            *to = ItemStack { count: n, ..src };
        } else {
            to.count += n;
        }
    }
}

/// Rust's LOOT ALL: every stack of the open container into the pack, as the
/// whole-stack quick-moves a right-click on each would send
/// ([`quick_move_stack`]), planned against one copy of both sides so two
/// stacks never aim at the same empty slot. Stops at the first stack with
/// nowhere to go, or only part of one (the pack is full).
pub fn take_all(
    cont_kind: u8,
    cont_handle: u32,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack; INV_SLOTS],
    worn: &[ItemStack],
) -> Vec<MoveArgs> {
    let mut out = Vec::new();
    if !looting(cont_kind) {
        return out;
    }
    let (mut inv, mut cont) = (*inv, *cont);
    let mut body = [ItemStack::default(); WEAR_SLOTS];
    let n = worn.len().min(WEAR_SLOTS);
    body[..n].copy_from_slice(&worn[..n]);
    for slot in 0..slots_in(cont_kind) {
        if cont[slot].count == 0 {
            continue;
        }
        let Quick::Send(_) = quick_move_stack(
            cont_kind,
            cont_handle,
            cont_kind,
            slot,
            catalog,
            &mut inv,
            &mut cont,
            &mut body[..n],
            &mut out,
        ) else {
            break;
        };
        if cont[slot].count > 0 {
            break;
        }
    }
    out
}

/// **Hover-loot**: hold the key and sweep the pointer over the open
/// container's cells, and every stack it passes comes across as the
/// whole-stack right-click would take it ([`quick_move_stack`]). Rust's
/// hover loot (NOW §0p2 4c). The panel arms it (`render/panels/inv.rs`
/// `hover_loot`, Shift); this is the whole decision.
///
/// **Take, never give.** Only the container's own cells fire — not the
/// pack's, not the body's. The key is Shift, which is also sprint, and a
/// sweep that deposited would empty a pack into a box under a hand that
/// was only running up to it.
///
/// **One plan for the whole hold.** A sweep fires far faster than the sim
/// answers (moves are paced at fifteen a second, `server::pace`), so
/// planning each cell against the client's view would aim every stack at
/// the same free slot. The sweep owns a copy of both sides, plays every
/// move that goes onto it, and plans the next cell against that — and a
/// hold that begins while the last one's moves are still unanswered
/// carries the same copy on ([`Sweep::arm`]). Never drawn: the cells still
/// draw the sync.
///
/// **Re-read whenever it is caught up.** Each time the sim has answered
/// every move played onto the copy, the copy is taken again from the views
/// ([`Sweep::refresh`]), so another looter's take under a long hold is
/// seen within one round trip instead of being over-asked for the rest of
/// it.
///
/// **Only a move that went is played.** The action lane holds
/// `ACTION_RING_CAP` and answers a full one with a refusal, so `over`
/// hands each planned move to the caller's `send` and stops at the first
/// it could not send: what did not go is neither played onto the copy nor
/// counted as owed (an owed answer that never comes would pin a stale copy
/// for the rest of the hold), and the cell is forgotten so the next frame
/// over it plans the rest again.
#[derive(Clone, Debug)]
pub struct Sweep {
    /// The container the copy is of: `(cont_kind, cont_handle)`.
    open: (u8, u32),
    /// The cell the pointer was last over. A cell fires once on the way
    /// in, so resting on it (or a frame of no cell while the panel
    /// rebuilds) never fires it twice.
    last: Option<(u8, usize)>,
    inv: [ItemStack; INV_SLOTS],
    cont: [ItemStack; INV_SLOTS],
    worn: [ItemStack; WEAR_SLOTS],
    /// `ClientCore::move_seq` when the copy was taken, and the moves
    /// sent against it since: the answers still owed are the difference.
    seq: u32,
    sent: u32,
}

impl Sweep {
    /// Begin a hold over the container `(cont_kind, cont_handle)`.
    ///
    /// `prev` is the last hold's sweep. Its copy carries on when it is of
    /// the same container and the sim has not answered every move sent
    /// against it (`move_seq` counts answers, accepted or refused): the
    /// views passed here are then behind moves already on the lane, and a
    /// fresh copy of them would aim at slots those moves are about to
    /// fill. Otherwise the copy is taken fresh from the views.
    pub fn arm(
        prev: Option<Sweep>,
        cont_kind: u8,
        cont_handle: u32,
        move_seq: u32,
        inv: &[ItemStack; INV_SLOTS],
        cont: &[ItemStack; INV_SLOTS],
        worn: &[ItemStack],
    ) -> Sweep {
        match prev {
            Some(mut s) if s.open == (cont_kind, cont_handle) => {
                s.last = None;
                s.refresh(move_seq, inv, cont, worn);
                s
            }
            _ => Sweep {
                open: (cont_kind, cont_handle),
                last: None,
                inv: *inv,
                cont: *cont,
                worn: body_of(worn),
                seq: move_seq,
                sent: 0,
            },
        }
    }

    /// Re-take the copy from the views once every move sent against it
    /// has been answered — the views have then caught up with the plan,
    /// and are the better picture of anything the plan could not know
    /// (another looter's take, a stack the sim refused). While any answer
    /// is owed the copy stands: the views are behind the lane. The cell
    /// last fired is kept, so resting on it still fires nothing.
    ///
    /// The panel calls this every frame of a hold. The answer and the
    /// diff it caused ride one lane in that order, written in the same
    /// shard tick (`server/core.rs` `route_events` then `drip_client`), so
    /// a caught-up `move_seq` all but always arrives with views that show
    /// it. A frame that splits them can aim one cell at the slot that
    /// answer just filled (a refusal, or at worst a swap of that one
    /// stack, never a lost item), and the next frame's re-read is right.
    pub fn refresh(
        &mut self,
        move_seq: u32,
        inv: &[ItemStack; INV_SLOTS],
        cont: &[ItemStack; INV_SLOTS],
        worn: &[ItemStack],
    ) {
        if move_seq.wrapping_sub(self.seq) < self.sent {
            return;
        }
        self.inv = *inv;
        self.cont = *cont;
        self.worn = body_of(worn);
        self.seq = move_seq;
        self.sent = 0;
    }

    /// The container this hold was armed over. A re-aim mid-hold ends the
    /// hold rather than carrying a plan of one box into another.
    pub fn open(&self) -> (u8, u32) {
        self.open
    }

    /// The pointer is over `(kind, slot)`. Fires when it is a new cell, of
    /// the open container, holding something by the copy: the stack's
    /// moves are planned and handed to `send` first to last, and each one
    /// `send` took (returned `true` for) is played onto the copy. The
    /// first it refuses ends the cell for this frame, as the type's doc
    /// says. Returns the line to print when the stack had nowhere to go.
    pub fn over(
        &mut self,
        kind: u8,
        slot: usize,
        catalog: &ItemCatalog,
        mut send: impl FnMut(MoveArgs) -> bool,
    ) -> Option<&'static str> {
        if self.last == Some((kind, slot)) {
            return None;
        }
        self.last = Some((kind, slot));
        if kind != self.open.0 || self.cont.get(slot).is_none_or(|s| s.count == 0) {
            return None;
        }
        // Planned on a scratch copy, played onto the real one a move at a
        // time as each goes: the plan is `quick_move_stack`'s, unchanged.
        let (mut inv, mut cont, mut worn) = (self.inv, self.cont, self.worn);
        let mut plan = Vec::new();
        let quick = quick_move_stack(
            self.open.0,
            self.open.1,
            kind,
            slot,
            catalog,
            &mut inv,
            &mut cont,
            &mut worn,
            &mut plan,
        );
        for a in plan {
            if !send(a) {
                self.last = None;
                break;
            }
            apply(&a, &mut self.inv, &mut self.cont, &mut self.worn);
            self.sent = self.sent.wrapping_add(1);
        }
        match quick {
            Quick::Refused(why) => Some(why),
            Quick::Send(_) | Quick::Use(_) => None,
        }
    }
}

/// The body's slots as a fixed copy, zero past what the view holds.
fn body_of(worn: &[ItemStack]) -> [ItemStack; WEAR_SLOTS] {
    let mut body = [ItemStack::default(); WEAR_SLOTS];
    for (d, s) in body.iter_mut().zip(worn) {
        *d = *s;
    }
    body
}

/// The container panel's title. `CONT_SELF` has no panel, so it is named
/// for what it means rather than drawn.
pub fn container_title(kind: u8) -> &'static str {
    match kind {
        CONT_BOX => "BOX",
        CONT_SELF => "-",
        // Named rather than left to the fallback, and that is the whole
        // point of touching this function: the wildcard below reads every
        // unknown kind as a bag, so world containers v0 would have
        // titled the haven pad's crate "BAG" with nothing failing. A
        // fallback that is a real answer for one kind is a fallback that
        // lies about the next one.
        CONT_WORLD => "CRATE",
        // Named for the same reason, one kind later. The fallback would
        // have titled a player's own armor "BAG".
        CONT_WEAR => "WORN",
        CONT_BODY => "SLEEPER",
        _ => "BAG",
    }
}

/// A world container's title by what stands at its cell (the handle is the
/// cell key, so the scatter names it): an opened landmark vault says VAULT,
/// not CRATE. The `[E] OPEN` prompt names it by this too
/// ([`crate::ui::interact::Pick::prompt`]), so the two cannot disagree.
pub fn world_container_title(occupant: sim_core::terrain::Occupant) -> &'static str {
    use sim_core::terrain::Occupant;
    match occupant {
        Occupant::Vault => "VAULT",
        Occupant::GreenCrate => "GREEN CRATE",
        Occupant::BlueCrate => "BLUE CRATE",
        Occupant::EliteCrate => "ELITE CRATE",
        Occupant::FoodCrate => "FOOD BOX",
        Occupant::CacheSlot => "CACHE",
        _ => container_title(CONT_WORLD),
    }
}

/// The name bar's text, or `None` when it would only repeat the head.
///
/// **Two of the three ground kinds have no instance name to give.** A
/// bag's handle is an id and a crate's is a cell key, so neither resolves
/// through the deploy set and [`container_name`] answers with the generic
/// title for both (`tests/ui.rs` §P states that, deliberately) — and the
/// panel drew that title twice, once as the section head and once in the
/// bar under it. `BAG` over `BAG`, in the operator's own 2026-09-16
/// frame, which is the defect `panels/inv.rs`'s own doc names about the
/// word `INVENTORY` arriving one panel later.
///
/// A box gets the same treatment when its def row has not dripped in yet:
/// `container_name` falls back to `BOX`, and a bar repeating it says
/// nothing while looking like it should.
pub fn container_bar(kind: u8, name: &str) -> Option<&str> {
    (name != container_title(kind)).then_some(name)
}

/// What wear-container slot `s` is called, for the paperdoll's caption.
///
/// **Keyed on the sim's own constants, not on the index.** `Player::worn`
/// is zero-based and `ArmorDef::slot` is one-based, which is the one thing
/// about this container that is easy to get backwards — `combat::worn_pct`
/// and `combat::wearable_in` both spell the relation `slot == s + 1`, and
/// so does this, so a third slot lands here as a compile-visible gap
/// rather than as a caption that is off by one.
///
/// A slot past `WEAR_SLOTS` has no name; it cannot be drawn (the panel
/// walks `WEAR_SLOTS`) and it cannot be addressed (`slots_in`), so the
/// fallback is a placeholder rather than a guess at what a fourth slot
/// would be called. `s` is bounded here for the same reason
/// `wearable_here` bounds it and not one step later: `s + 1` on a `u8`
/// overflow-panics in debug and wraps to 0 in release, and `0` is
/// `WEAR_NONE` — so an unbounded `s = 255` is a panic in one build and a
/// silent `"-"` in the other, which is two behaviours for one input. The
/// third copy of the `s + 1` shape, hardened like the other two.
pub fn wear_slot_label(s: usize) -> &'static str {
    if s >= WEAR_SLOTS {
        return "-";
    }
    match u8::try_from(s).map(|s| s + 1) {
        Ok(WEAR_HEAD) => "HEAD",
        Ok(WEAR_BODY) => "BODY",
        Ok(WEAR_FEET) => "FEET",
        Ok(WEAR_LEGS) => "LEGS",
        Ok(WEAR_HANDS) => "HANDS",
        Ok(WEAR_SHIRT) => "SHIRT",
        Ok(WEAR_FACE) => "FACE",
        _ => "-",
    }
}

/// Width of the container panel's grid, in cells. How many it has in all is
/// `ClientCore::open_width`.
///
/// **Derived from `slots_in` rather than listed**, which is the same move
/// the re-export at the top of this file makes and for the same reason.
/// The old body named `CONT_BOX` and answered `GRID_COLS` for everything
/// else; that is a hand-kept mirror of `sim_core`'s width table, and a
/// two-slot wear container would have drawn as six — four of them lies,
/// which is the defect the paragraph above describes arriving at the next
/// kind. This form is identical for every wider kind and correct for the
/// body without naming it.
pub fn container_cols(kind: u8) -> usize {
    slots_in(kind).min(GRID_COLS)
}

/// The deployable item standing at a box handle, if the client is already
/// drawing one.
///
/// **No new wire.** `CONT_BOX`'s handle is `box_key(cx, cz, level, 0)` — an
/// address, not an id, and deliberately so (`sim_core::inventory`) — and the
/// deploy sync the client draws every box from carries the same three
/// numbers plus the baked row. So the panel can name the box it opened out
/// of what is already on screen.
///
/// **The arch check is what makes the address unambiguous**, not tidiness: a
/// handle names a cell and a level, and `DeployRec` also carries a `loc`, so
/// a hearth and a box sharing one cell share one key. Filtering to the
/// archetypes that hold items (`deploy::holds_items` — a box, a fire, a
/// furnace, a recycler, and since research table v1 a research table) picks
/// the one the handle can actually mean, and names each by its own item
/// rather than calling every container `BOX`.
///
/// `defs_have` is the watermark — the def table drips in over the first
/// seconds of a session, and a row past it is a row of zeroes whose `arch`
/// reads as `ARCH_BAG`. Reading it anyway would name a box after the wrong
/// item, which is worse than not naming it.
pub fn box_item_at(
    handle: u32,
    deploys: &[DeployRec],
    defs: &DeployContent,
    defs_have: u16,
) -> Option<u16> {
    deploys.iter().find_map(|d| {
        if box_key(d.cx, d.cz, d.level, d.loc) != handle || u16::from(d.row) >= defs_have {
            return None;
        }
        let def = &defs.defs[d.row as usize];
        holds_items(def.arch).then_some(def.item)
    })
}

/// What the LOOT panel's name bar says — the container's own name, in the
/// reference frame's caps.
///
/// The reference names the thing you opened (`LARGE WOODEN BOX`) rather
/// than its category, and the name is the only thing on that screen telling
/// two boxes apart. Ours comes from `content/items.toml` by way of the
/// catalog, so a shard that renames its boxes renames this bar with no code
/// change — wall 7.
///
/// Falls back to [`container_title`] whenever the name cannot be *known*:
/// a bag or a crate, whose handles are not addresses this side can resolve;
/// a box whose deploy record or def row has not arrived yet; and an item
/// index the catalog has no name for, which `item_label` renders as `#12`
/// and which would read as a defect in 12 px caps. A generic word is a
/// worse label and an honest one.
pub fn container_name(
    kind: u8,
    handle: u32,
    deploys: &[DeployRec],
    defs: &DeployContent,
    defs_have: u16,
    catalog: &ItemCatalog,
) -> String {
    if kind == CONT_BOX {
        if let Some(item) = box_item_at(handle, deploys, defs, defs_have) {
            let name = crate::ui::craft::item_label(catalog, item);
            if !name.starts_with('#') {
                return name.to_uppercase();
            }
        }
    }
    container_title(kind).to_string()
}

/// The multiplier a filled cell draws, or `None` when there is nothing worth
/// drawing.
///
/// Two rules, both the reference's own: **a count of one is not drawn** — a
/// screen of tools would otherwise read as a screen of numbers — and the
/// count that *is* drawn carries its `x`. The prefix is not decoration: a
/// bare `3` sitting in the corner of a picture of an arrow is ambiguous with
/// a quality, a tier or a slot number, and every reference frame this panel
/// is measured against writes `x3`.
pub fn count_badge(count: u16) -> Option<String> {
    (count > 1).then(|| format!("x{count}"))
}

/// The durability pip's fill fraction, or `None` when no pip is drawn
/// (`NOW.md` §0dur item 1) — [`count_badge`]'s shape for the other number a
/// cell carries.
///
/// The reference's rule, and all three states are it: a thin bar under the
/// icon, **visible only when the item is worn**. An item that carries no
/// condition (`cond_max == 0` — wood, stone, every stackable) never draws
/// one; a pristine tool (`cond >= cond_max`, and `>` only off a smuggled
/// save) draws none either, because a full bar under every fresh tool is a
/// screen of bars; a worn tool draws `cond / cond_max`, and a dead one
/// (`cond == 0` under a nonzero ceiling) draws the bar EMPTY — the warning
/// `REFUSE_G_BROKEN` otherwise gives only at the moment the swing bounces.
///
/// **The ceiling arrives now** (wire v46, 2026-08-17): the catalog drip
/// carries `cond_max` beside every name, so a panel's call is
/// `pip_fraction(stack.cond, core.catalog.cond_max(stack.item as usize))`.
/// Until that bump this function had no possible caller — the client held
/// `cond` per stack (wire v42) and NO ceiling to divide by, because the
/// catalog was names-only and the client links no content crate. A
/// session-learned ceiling (max `cond` seen per item) was considered and
/// REFUSED on the way: a tool looted half-worn would read pristine, which
/// is the exact lie the pip exists to prevent; and hardcoding the per-item
/// table here is wall 7's business.
///
/// **Drawn since 2026-08-17** by all three cells that hold a stack — the
/// hotbar (`render::hud`), the inventory and container grids and the drag
/// ghost (`render::panels::inv`) — and by nothing else, which is a property
/// of call sites rather than of this value, so `tests/ui.rs` §Q scans for
/// them. The colours and the bar's height are
/// `render::panels::{PIP_FILL, PIP_TROUGH, PIP_H_PX}`; this function decides
/// only whether there is a bar and how full it is.
pub fn pip_fraction(cond: u16, cond_max: u16) -> Option<f32> {
    (cond < cond_max).then(|| cond as f32 / cond_max as f32)
}

/// Where the thing in your hand is drawn, given the cursor and the tile's
/// edge: **centred on the pointer**, which is what every game this client's
/// players arrive from does.
///
/// It used to hang off to the lower right, and that is the bug this function
/// exists to close rather than a taste call — an offset ghost is a ghost the
/// player aims with by parallax, and at the screen's right edge it walks off
/// the window while the cursor is still inside it. Centred, the tile *is*
/// the cursor's payload: the cell under the pointer is the cell the drop
/// addresses, and the picture over it is what will land there.
///
/// The tile never eats the pointer (`Pickable::IGNORE` at every node of it),
/// so covering the target is free — and the OS cursor draws above the
/// window, so the arrow stays visible on top of the item exactly as it does
/// in the reference frame.
pub fn ghost_origin(cursor_x: f32, cursor_y: f32, size: f32) -> (f32, f32) {
    (cursor_x - size * 0.5, cursor_y - size * 0.5)
}
