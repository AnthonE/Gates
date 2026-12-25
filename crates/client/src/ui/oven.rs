//! The camp fire, as the client reads it — the pure half.
//!
//! The sim sections a fire's slots the way Rust does (`sim_core::oven::
//! layout`: one fuel slot, one on the grill, two for what comes off it) and
//! refuses a stack in the wrong one (`REFUSE_M_OVEN`). What is decided here,
//! headless, is what the panel draws and where a gesture sends a stack, off
//! the roles the item catalog carries (`ItemRow::oven`, wire v89) and the
//! sim's own [`slot_takes`]; `render::panels::inv` only draws it.

use core::ops::Range;

use protocol::event::ItemCatalog;
use sim_core::deploy::{box_key, DeployContent, DeployRec};
use sim_core::gather::ItemStack;
use sim_core::inventory::{is_own, CONT_BOX, CONT_SELF, CONT_WEAR, REFUSE_M_OVEN};
use sim_core::limits::{ACTION_RING_CAP, INV_SLOTS, WEAR_SLOTS};
use sim_core::oven::{
    layout, slot_takes, unpack_roles, OvenLayout, ROLE_FUEL, ROLE_INPUT, ROLE_OUTPUT,
};

use crate::ui::slots::{
    apply, move_args, quick_move, quick_move_stack, refusal_text, slots_in, Grab, MoveArgs, Quick,
};

/// The open container's archetype and sections, if it is a sectioned
/// converter — the camp fire. Resolved off the deploy sync the way
/// `slots::box_item_at` names a box, under the same def watermark.
pub fn fire_open(
    kind: u8,
    handle: u32,
    deploys: &[DeployRec],
    defs: &DeployContent,
    defs_have: u16,
) -> Option<(u8, OvenLayout)> {
    if kind != CONT_BOX || handle == 0 {
        return None;
    }
    deploys.iter().find_map(|d| {
        if box_key(d.cx, d.cz, d.level, d.loc) != handle || u16::from(d.row) >= defs_have {
            return None;
        }
        let arch = defs.defs[d.row as usize].arch;
        layout(arch).map(|l| (arch, l))
    })
}

/// The open container's archetype, if it converts at all — the fire, the
/// furnace, the recycler (`OvenState::arch_converts`), sectioned or not.
pub fn converter_open(
    kind: u8,
    handle: u32,
    deploys: &[DeployRec],
    defs: &DeployContent,
    defs_have: u16,
) -> Option<u8> {
    if kind != CONT_BOX || handle == 0 {
        return None;
    }
    deploys.iter().find_map(|d| {
        if box_key(d.cx, d.cz, d.level, d.loc) != handle || u16::from(d.row) >= defs_have {
            return None;
        }
        let arch = defs.defs[d.row as usize].arch;
        sim_core::oven::OvenState::arch_converts(arch).then_some(arch)
    })
}

/// What a planter says to a seed dragged into it (farming v2): its one slot
/// is the water tank, and a seed goes in the soil by hand.
pub const PLANT_BY_HAND: &str = "plant seeds by hand: hold one, left click a bed";

/// `REFUSE_M_OVEN` in words, for the converter that said it.
pub fn oven_refusal(arch: u8) -> &'static str {
    match arch {
        sim_core::deploy::ARCH_FURNACE => "a furnace takes wood and ore",
        sim_core::deploy::ARCH_RECYCLER => "the recycler only takes what it can break down",
        sim_core::deploy::ARCH_PLANTER => PLANT_BY_HAND,
        sim_core::deploy::ARCH_CATCHER => "a water catcher takes a waterskin",
        _ => refusal_text(REFUSE_M_OVEN as u8),
    }
}

/// One band of the fire panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Fuel,
    Input,
    Output,
}

impl Section {
    /// Top to bottom, the way the fire works: what burns, what cooks, what
    /// comes off.
    pub const ALL: [Section; 3] = [Section::Fuel, Section::Input, Section::Output];

    pub fn label(self) -> &'static str {
        match self {
            Section::Fuel => "FUEL",
            Section::Input => "INPUT",
            Section::Output => "OUTPUT",
        }
    }

    /// The band's name on a converter of `arch`: a planter's beds and its
    /// harvest, a catcher's skin slot, every other converter's FUEL, INPUT
    /// and OUTPUT.
    pub fn label_for(self, arch: u8) -> &'static str {
        match (arch, self) {
            (sim_core::deploy::ARCH_PLANTER, Section::Fuel) => "WATER",
            (sim_core::deploy::ARCH_PLANTER, Section::Input) => "PLANTED",
            (sim_core::deploy::ARCH_PLANTER, Section::Output) => "HARVEST",
            (sim_core::deploy::ARCH_CATCHER, Section::Fuel) => "WATER",
            _ => self.label(),
        }
    }

    pub fn slots(self, l: OvenLayout) -> Range<usize> {
        match self {
            Section::Fuel => l.fuel_slots(),
            Section::Input => l.input_slots(),
            Section::Output => l.output_slots(),
        }
    }

    /// Does a stack in this band burn or cook while the fire is lit? The
    /// output only sits: what came off the grill stays as it came off.
    pub fn works(self) -> bool {
        self != Section::Output
    }
}

/// The section a slot belongs to, or `None` past the layout.
pub fn section_of(l: OvenLayout, slot: usize) -> Option<Section> {
    Section::ALL
        .into_iter()
        .find(|s| s.slots(l).contains(&slot))
}

/// What `item` is to a converter of `arch`, or `None` while its catalog row
/// has not dripped in — an undelivered row reads as zeroes, which would say
/// "a fire has no use for this" about wood.
pub fn roles_of(catalog: &ItemCatalog, arch: u8, item: u16) -> Option<u8> {
    if catalog.name(item as usize).is_empty() {
        return None;
    }
    Some(unpack_roles(catalog.row(item as usize).oven, arch))
}

/// Will `slot` of the fire take `item` — the sim's own [`slot_takes`],
/// asked of the catalog's roles. `None` when only the sim can say.
pub fn takes(catalog: &ItemCatalog, arch: u8, slot: usize, item: u16) -> Option<bool> {
    roles_of(catalog, arch, item).map(|r| slot_takes(arch, slot, r))
}

/// The band a right-click sends an item to: the fire's fuel to FUEL; what
/// the fire makes to OUTPUT, so a cooked meal goes back beside the others
/// rather than onto the grill to burn; what it cooks to INPUT.
pub fn home(roles: u8) -> Option<Section> {
    if roles & ROLE_FUEL != 0 {
        Some(Section::Fuel)
    } else if roles & ROLE_OUTPUT != 0 {
        Some(Section::Output)
    } else if roles & ROLE_INPUT != 0 {
        Some(Section::Input)
    } else {
        None
    }
}

/// The line a drop into the wrong band says: where the item does go, or
/// the sim's own sentence for something a fire has no use for.
pub fn wrong_band(roles: u8) -> &'static str {
    match home(roles) {
        Some(Section::Fuel) => "that goes in FUEL",
        Some(Section::Input) => "that goes in INPUT",
        Some(Section::Output) => "that goes in OUTPUT",
        None => refusal_text(REFUSE_M_OVEN as u8),
    }
}

/// A drag the fire will refuse, said before the round trip: the stack
/// landing in a fire slot that does not take it — the destination, or the
/// fire slot a whole-stack swap would push the destination's stack into.
/// `None` when the move is fine or only the sim can say.
#[allow(clippy::too_many_arguments)]
pub fn drop_refusal(
    catalog: &ItemCatalog,
    arch: u8,
    from_kind: u8,
    from_slot: usize,
    to_kind: u8,
    to_slot: usize,
    src: ItemStack,
    dst: ItemStack,
    units: u16,
) -> Option<&'static str> {
    let refuses = |slot: usize, item: u16| {
        roles_of(catalog, arch, item)
            .filter(|&r| !slot_takes(arch, slot, r))
            .map(|r| {
                // A planter's INPUT band has no slots: a seed goes in by hand.
                if arch == sim_core::deploy::ARCH_PLANTER && home(r) == Some(Section::Input) {
                    PLANT_BY_HAND
                } else {
                    wrong_band(r)
                }
            })
    };
    if to_kind == CONT_BOX && src.count > 0 {
        if let Some(why) = refuses(to_slot, src.item) {
            return Some(why);
        }
    }
    let swap = dst.count > 0
        && (dst.item != src.item || dst.skin != src.skin || dst.cond != src.cond)
        && units == src.count;
    if from_kind == CONT_BOX && swap {
        return refuses(from_slot, dst.item);
    }
    None
}

/// Where a right-click sends a stack with a camp fire open.
///
/// Out of the fire it is the ordinary quick-move, into the pack. Into it,
/// the stack goes to its own band ([`home`]): onto a stack of the same item
/// with room, else into an empty slot there. Something the fire has no use
/// for is refused in the sim's words.
#[allow(clippy::too_many_arguments)]
pub fn fire_quick_move(
    handle: u32,
    arch: u8,
    l: OvenLayout,
    from_kind: u8,
    from_slot: usize,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack; INV_SLOTS],
    worn: &[ItemStack],
) -> Quick {
    if !is_own(from_kind) {
        return quick_move(
            CONT_BOX, handle, from_kind, from_slot, catalog, inv, cont, worn,
        );
    }
    let src = match from_kind {
        CONT_SELF => inv.get(from_slot),
        CONT_WEAR => worn.get(from_slot),
        _ => None,
    }
    .copied()
    .unwrap_or_default();
    if src.count == 0 {
        return Quick::Refused("there is nothing in that slot");
    }
    let Some(roles) = roles_of(catalog, arch, src.item) else {
        return Quick::Refused("that item is not known yet - try again in a moment");
    };
    let Some(band) = home(roles) else {
        return Quick::Refused(refusal_text(REFUSE_M_OVEN as u8));
    };
    let cap = catalog.stack_max(src.item as usize);
    let mut empty = None;
    let mut pick = None;
    for s in band.slots(l) {
        let there = cont[s];
        if there.count == 0 {
            empty = empty.or(Some(s));
        } else if there.item == src.item && there.skin == src.skin && there.cond == src.cond {
            let room = cap.saturating_sub(there.count);
            if room > 0 {
                pick = Some((s, Grab::Fit(room)));
                break;
            }
        }
    }
    let Some((to_slot, grab)) = pick.or(empty.map(|s| (s, Grab::All))) else {
        let planter = arch == sim_core::deploy::ARCH_PLANTER;
        return Quick::Refused(match band {
            Section::Fuel if planter => "the planter is already watered",
            Section::Fuel if arch == sim_core::deploy::ARCH_CATCHER => {
                "the catcher already holds a skin"
            }
            Section::Fuel => "the fire's fuel slot is full",
            Section::Input if planter => PLANT_BY_HAND,
            Section::Input => "the grill is full",
            Section::Output if planter => "the harvest is full",
            Section::Output => "the fire's output is full",
        });
    };
    match move_args(
        handle, from_kind, from_slot, CONT_BOX, to_slot, grab, inv, cont, worn,
    ) {
        Some(args) => Quick::Send(args),
        None => Quick::Refused("that move cannot be addressed from here"),
    }
}

/// What a right-click that would crowd a converter's products out says.
pub const NO_ROOM_FOR_PRODUCTS: &str = "leave room for what it makes - take a stack out first";

/// The empty slots a right-click with `roles` must leave in an open converter.
/// A recycler pays up to two things for one part and pays both or neither, so
/// a box of inputs with less room than that never starts. A furnace needs one
/// for its product, and one for wood while it holds none.
fn floor_slots(catalog: &ItemCatalog, arch: u8, roles: u8, cont: &[ItemStack]) -> usize {
    if roles & (ROLE_FUEL | ROLE_INPUT | ROLE_OUTPUT) == 0 {
        // Not its business: the sim says so in its own words.
        return 0;
    }
    match arch {
        sim_core::deploy::ARCH_RECYCLER => 2,
        sim_core::deploy::ARCH_FURNACE => {
            let fuelled = cont.iter().any(|t| {
                t.count > 0 && roles_of(catalog, arch, t.item).is_some_and(|r| r & ROLE_FUEL != 0)
            });
            // The first wood always goes in: nothing smelts without it.
            match (roles & ROLE_FUEL != 0, fuelled) {
                (true, fuelled) => usize::from(fuelled),
                (false, fuelled) => 1 + usize::from(!fuelled),
            }
        }
        _ => 0,
    }
}

/// A right-click from the pack into an open converter with no sections
/// (`arch`: furnace, recycler, generator): the load spread over its slots
/// ([`spread`]), or the plain container's plan short of the slots its products
/// need ([`floor_slots`]). The moves land in `out`, as [`quick_move_stack`]'s
/// do, and the flag says whether they are the spread.
#[allow(clippy::too_many_arguments)]
pub fn converter_quick_move(
    arch: u8,
    cont_handle: u32,
    from_slot: usize,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack; INV_SLOTS],
    worn: &[ItemStack],
    out: &mut Vec<MoveArgs>,
) -> (Quick, bool) {
    *out = spread(arch, cont_handle, from_slot, catalog, inv, cont, worn);
    if let Some(&first) = out.first() {
        return (Quick::Send(first), true);
    }
    let (mut to_inv, mut to_cont) = (*inv, *cont);
    let mut body = [ItemStack::default(); WEAR_SLOTS];
    let n = worn.len().min(WEAR_SLOTS);
    body[..n].copy_from_slice(&worn[..n]);
    let plan = quick_move_stack(
        CONT_BOX,
        cont_handle,
        CONT_SELF,
        from_slot,
        catalog,
        &mut to_inv,
        &mut to_cont,
        &mut body[..n],
        out,
    );
    let box_slots = &cont[..slots_in(CONT_BOX)];
    let roles = inv
        .get(from_slot)
        .and_then(|s| roles_of(catalog, arch, s.item))
        .unwrap_or(0);
    let empties = box_slots.iter().filter(|t| t.count == 0).count();
    let mut room = empties.saturating_sub(floor_slots(catalog, arch, roles, box_slots));
    let fits = out
        .iter()
        .position(|m| {
            let fresh = box_slots
                .get(m.to_slot as usize)
                .is_some_and(|t| t.count == 0);
            if fresh && room == 0 {
                return true;
            }
            room -= usize::from(fresh);
            false
        })
        .unwrap_or(out.len());
    if fits == 0 && !out.is_empty() {
        out.clear();
        return (Quick::Refused(NO_ROOM_FOR_PRODUCTS), false);
    }
    out.truncate(fits);
    (plan, false)
}

/// The slots a spread load keeps for what is not its input: a furnace's wood,
/// product and charcoal; a recycler's scrap, metal, cloth and rope.
fn kept_slots(arch: u8) -> usize {
    if arch == sim_core::deploy::ARCH_RECYCLER {
        4
    } else {
        3
    }
}

/// A right-clicked load, spread over the slots of an open furnace or recycler
/// (`arch`): every slot of one works at once, on its own clock
/// (`sim_core::oven::sweep`), so eight stacks of ore smelt in an eighth of
/// the time and wood that one does.
///
/// The load is levelled over the slots that already hold the same thing and
/// the empty ones, short of the empty slots the products still need
/// ([`kept_slots`], and never fewer than [`floor_slots`]: a furnace with
/// nowhere to put its metal stops). A recycler takes a mixed load, so one kind
/// of part gets no more than half of what is free. At most the action lane's
/// depth of moves. Empty for anything that is not an input, and for no slot to
/// spread to: [`converter_quick_move`] answers those.
pub fn spread(
    arch: u8,
    cont_handle: u32,
    from_slot: usize,
    catalog: &ItemCatalog,
    inv: &[ItemStack; INV_SLOTS],
    cont: &[ItemStack; INV_SLOTS],
    worn: &[ItemStack],
) -> Vec<MoveArgs> {
    // How many slots the open converter has.
    let width = slots_in(CONT_BOX);
    let mut out = Vec::new();
    let src = inv.get(from_slot).copied().unwrap_or_default();
    // 0 is a row that has not dripped in, not a ceiling.
    let cap = catalog.stack_max(src.item as usize);
    let input = |item: u16| {
        roles_of(catalog, arch, item).is_some_and(|r| r & ROLE_INPUT != 0 && r & ROLE_FUEL == 0)
    };
    if src.count == 0 || cap == 0 || !input(src.item) {
        return out;
    }
    // Every other thing in there: a fuel or a product is one kept slot
    // already spoken for, another ore is one more product to come. (A
    // recycler's parts all pay the same few things.)
    let recycler = arch == sim_core::deploy::ARCH_RECYCLER;
    let mut kept = kept_slots(arch);
    for (s, there) in cont.iter().enumerate().take(width) {
        if there.count == 0
            || there.item == src.item
            || cont[..s]
                .iter()
                .any(|t| t.count > 0 && t.item == there.item)
        {
            continue;
        }
        let roles = roles_of(catalog, arch, there.item).unwrap_or(0);
        if input(there.item) {
            kept += usize::from(!recycler);
        } else if roles & (ROLE_FUEL | ROLE_OUTPUT) != 0 {
            kept = kept.saturating_sub(1);
        }
    }
    let empties = cont[..width].iter().filter(|t| t.count == 0).count();
    let roles = roles_of(catalog, arch, src.item).unwrap_or(0);
    kept = kept.max(floor_slots(catalog, arch, roles, &cont[..width]));
    let mut fresh = empties.saturating_sub(kept);
    if recycler {
        let held = cont[..width]
            .iter()
            .filter(|t| t.count > 0 && t.item == src.item)
            .count();
        fresh = (fresh + held).div_ceil(2).saturating_sub(held).min(fresh);
    }
    let same =
        (0..width).filter(|&s| cont[s].count > 0 && cont[s].count < cap && cont[s].joins(&src));
    let empty = (0..width).filter(|&s| cont[s].count == 0).take(fresh);
    let slots: Vec<usize> = same.chain(empty).take(ACTION_RING_CAP).collect();

    // The highest level the load brings them all up to, then one more each
    // for what is left over.
    let load = u32::from(src.count);
    let need = |level: u16| -> u32 {
        slots
            .iter()
            .map(|&s| u32::from(level.saturating_sub(cont[s].count)))
            .sum()
    };
    let (mut level, mut top) = (0u16, cap);
    while level < top {
        let mid = top - (top - level) / 2;
        if need(mid) <= load {
            level = mid;
        } else {
            top = mid - 1;
        }
    }
    let mut over = load - need(level);
    let (mut inv, mut cont) = (*inv, *cont);
    let mut body = [ItemStack::default(); WEAR_SLOTS];
    let n = worn.len().min(WEAR_SLOTS);
    body[..n].copy_from_slice(&worn[..n]);
    for s in slots {
        let mut give = level.saturating_sub(cont[s].count);
        if over > 0 && cont[s].count <= level && level < cap {
            give += 1;
            over -= 1;
        }
        let grab = Grab::Fit(give);
        // Nothing to give this one: `move_args` refuses a count of zero.
        let Some(args) = move_args(
            cont_handle,
            CONT_SELF,
            from_slot,
            CONT_BOX,
            s,
            grab,
            &inv,
            &cont,
            &body[..n],
        ) else {
            continue;
        };
        apply(&args, &mut inv, &mut cont, &mut body[..n]);
        out.push(args);
    }
    out
}

/// Does this slot of the fire burn or cook right now — the flame the panel
/// draws on it. Only while lit, only on a stack, and never in the output.
pub fn burning(l: OvenLayout, slot: usize, stack: ItemStack, lit: bool) -> bool {
    lit && stack.count > 0 && section_of(l, slot).is_some_and(Section::works)
}

/// The fire's slots past its layout that still hold something — a save
/// from before the fire had sections. The panel draws them so they can be
/// taken out; nothing can be put back.
pub fn leftovers(l: OvenLayout, cont: &[ItemStack]) -> Range<usize> {
    let end = cont
        .iter()
        .take(sim_core::limits::BOX_SLOTS)
        .rposition(|s| s.count > 0)
        .map_or(0, |i| i + 1);
    l.slots()..end.max(l.slots())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::deploy::ARCH_FIRE;
    use sim_core::oven::FIRE_LAYOUT;

    const WOOD: u16 = 1;
    const RAW: u16 = 2;
    const COOKED: u16 = 3;
    const CHAR: u16 = 4;
    const ROCK: u16 = 5;

    /// The shipped shape of the roles: wood is fuel at both burners, raw
    /// meat cooks at a fire, cooked meat is what a fire makes and what it
    /// burns further, charcoal is made, a rock is nothing.
    fn catalog() -> ItemCatalog {
        let mut c = ItemCatalog::EMPTY;
        c.count = 6;
        let rows: [(&[u8], u16, u16); 5] = [
            (b"Wood", WOOD, 0b001_001),
            (b"Raw Meat", RAW, 0b010),
            (b"Cooked Meat", COOKED, 0b110),
            (b"Charcoal", CHAR, 0b100_100),
            (b"Rock", ROCK, 0),
        ];
        for (name, i, oven) in rows {
            let row = protocol::ItemRow {
                stack_max: 100,
                oven,
                ..protocol::ItemRow::EMPTY
            };
            c.set(i as usize, name, row).unwrap();
        }
        c
    }

    fn stack(item: u16, count: u16) -> ItemStack {
        ItemStack {
            item,
            count,
            ..Default::default()
        }
    }

    fn quick(inv: &[ItemStack; INV_SLOTS], cont: &[ItemStack; INV_SLOTS], from: usize) -> Quick {
        fire_quick_move(
            0x10,
            ARCH_FIRE,
            FIRE_LAYOUT,
            CONT_SELF,
            from,
            &catalog(),
            inv,
            cont,
            &[],
        )
    }

    fn sent_to(q: Quick) -> (u8, u16) {
        match q {
            Quick::Send(a) => (a.to_slot, a.count),
            other => panic!("not sent: {other:?}"),
        }
    }

    /// A right-click puts each thing where it belongs: wood in the fire,
    /// raw meat on the grill, a cooked meal and the charcoal in the output.
    #[test]
    fn a_right_click_sends_each_stack_to_its_band() {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        let cont = [ItemStack::default(); INV_SLOTS];
        inv[6] = stack(WOOD, 50);
        inv[7] = stack(RAW, 4);
        inv[8] = stack(COOKED, 2);
        inv[9] = stack(CHAR, 9);
        inv[10] = stack(ROCK, 3);
        assert_eq!(sent_to(quick(&inv, &cont, 6)), (0, 50), "wood → FUEL");
        assert_eq!(sent_to(quick(&inv, &cont, 7)), (1, 4), "raw → INPUT");
        assert_eq!(sent_to(quick(&inv, &cont, 8)), (2, 2), "cooked → OUTPUT");
        assert_eq!(sent_to(quick(&inv, &cont, 9)), (2, 9), "charcoal → OUTPUT");
        assert_eq!(
            quick(&inv, &cont, 10),
            Quick::Refused(refusal_text(REFUSE_M_OVEN as u8)),
            "a rock is refused in the sim's words"
        );
    }

    /// Onto the stack already there, as much as fits; a full band says so.
    #[test]
    fn a_right_click_tops_up_and_says_when_a_band_is_full() {
        let mut inv = [ItemStack::default(); INV_SLOTS];
        let mut cont = [ItemStack::default(); INV_SLOTS];
        inv[6] = stack(WOOD, 50);
        cont[0] = stack(WOOD, 90);
        assert_eq!(
            sent_to(quick(&inv, &cont, 6)),
            (0, 10),
            "the room, not the stack"
        );
        cont[0] = stack(WOOD, 100);
        assert_eq!(
            quick(&inv, &cont, 6),
            Quick::Refused("the fire's fuel slot is full")
        );
        inv[7] = stack(CHAR, 1);
        cont[2] = stack(COOKED, 1);
        assert_eq!(
            sent_to(quick(&inv, &cont, 7)),
            (3, 1),
            "the second output slot"
        );
    }

    /// The drag says what a release would be refused for, both ways.
    #[test]
    fn a_drop_in_the_wrong_band_names_the_right_one() {
        let c = catalog();
        let at = |to_slot, item| {
            drop_refusal(
                &c,
                ARCH_FIRE,
                CONT_SELF,
                6,
                CONT_BOX,
                to_slot,
                stack(item, 5),
                ItemStack::default(),
                5,
            )
        };
        assert_eq!(at(1, WOOD), Some("that goes in FUEL"));
        assert_eq!(at(0, RAW), Some("that goes in INPUT"));
        assert_eq!(at(2, RAW), Some("that goes in INPUT"));
        assert_eq!(at(1, CHAR), Some("that goes in OUTPUT"));
        assert_eq!(at(4, WOOD), Some("that goes in FUEL"), "past the layout");
        assert_eq!(at(0, WOOD), None);
        assert_eq!(at(1, COOKED), None, "it may go on the grill, to burn");
        // Taking cooked meat out onto a rock: the swap would put the rock in
        // the output.
        assert_eq!(
            drop_refusal(
                &c,
                ARCH_FIRE,
                CONT_BOX,
                2,
                CONT_SELF,
                6,
                stack(COOKED, 2),
                stack(ROCK, 1),
                2,
            ),
            Some(refusal_text(REFUSE_M_OVEN as u8))
        );
        // An undripped row: only the sim can say.
        assert_eq!(at(1, 40), None);
    }

    #[test]
    fn the_flame_is_on_the_fuel_and_the_grill_only_while_lit() {
        let l = FIRE_LAYOUT;
        let s = stack(WOOD, 1);
        assert!(burning(l, 0, s, true));
        assert!(burning(l, 1, s, true));
        assert!(!burning(l, 2, s, true), "the output only sits");
        assert!(!burning(l, 0, s, false), "out is out");
        assert!(!burning(l, 1, ItemStack::default(), true));
    }

    #[test]
    fn leftovers_are_whatever_sits_past_the_layout() {
        let l = FIRE_LAYOUT;
        let mut cont = [ItemStack::default(); INV_SLOTS];
        assert!(leftovers(l, &cont).is_empty());
        cont[1] = stack(RAW, 1);
        assert!(leftovers(l, &cont).is_empty());
        cont[7] = stack(WOOD, 3);
        assert_eq!(leftovers(l, &cont), 4..8);
    }

    const ORE: u16 = 6;
    const FRAGS: u16 = 7;
    const SULFUR: u16 = 8;
    /// A row that has not dripped in.
    const LATER: u16 = 9;

    /// [`catalog`] with a furnace's ore, its metal and another ore.
    fn smelting() -> ItemCatalog {
        let mut c = catalog();
        for (name, i, oven) in [
            (&b"Metal Ore"[..], ORE, 0b010_000),
            (b"Metal Fragments", FRAGS, 0b100_000),
            (b"Sulfur Ore", SULFUR, 0b010_000),
        ] {
            let row = protocol::ItemRow {
                stack_max: 1000,
                oven,
                ..protocol::ItemRow::EMPTY
            };
            c.set(i as usize, name, row).unwrap();
        }
        c.count = 9;
        c
    }

    /// Spread `load` over a furnace holding `held`, played as the sim plays
    /// it: each slot's count after, what is left in the pack, and the moves.
    fn load(load: ItemStack, held: &[(usize, ItemStack)]) -> (Vec<u16>, u16, usize) {
        let mut inv = [ItemStack::EMPTY; INV_SLOTS];
        let mut cont = [ItemStack::EMPTY; INV_SLOTS];
        inv[9] = load;
        for &(s, st) in held {
            cont[s] = st;
        }
        let c = smelting();
        let arch = sim_core::deploy::ARCH_FURNACE;
        let moves = spread(arch, 0x10, 9, &c, &inv, &cont, &[]);
        for m in &moves {
            let cap = c.stack_max(inv[9].item as usize);
            let (src, dst) = (inv[9], cont[m.to_slot as usize]);
            assert_eq!((m.bag, m.from_slot, m.to_kind), (0x10, 9, CONT_BOX));
            assert!((m.to_slot as usize) < slots_in(CONT_BOX));
            sim_core::inventory::plan_move(cap, src, dst, m.count).expect("the sim takes it");
            apply(m, &mut inv, &mut cont, &mut []);
        }
        let counts = cont[..slots_in(CONT_BOX)].iter().map(|s| s.count);
        (counts.collect(), inv[9].count, moves.len())
    }

    #[test]
    fn a_load_of_ore_goes_over_the_slots_level() {
        // Into an empty furnace: eight slots, and four left for the wood,
        // the metal and the charcoal.
        let (counts, left, moves) = load(stack(ORE, 1000), &[]);
        assert_eq!(counts, [125, 125, 125, 125, 125, 125, 125, 125, 0, 0, 0, 0]);
        assert_eq!((left, moves), (0, 8));
        // Into one that is running already, the wood and coal in the way.
        let (counts, left, moves) = load(
            stack(ORE, 1000),
            &[(0, stack(WOOD, 90)), (3, stack(CHAR, 20))],
        );
        assert_eq!(
            counts,
            [90, 125, 125, 20, 125, 125, 125, 125, 125, 125, 0, 0]
        );
        assert_eq!((left, moves), (0, 8));
        // A few go one to a slot.
        assert_eq!(load(stack(ORE, 3), &[]).0[..4], [1, 1, 1, 0]);
        assert_eq!(load(stack(ORE, 3), &[]).2, 3);
        // What does not divide is one more each for the first of them.
        assert_eq!(
            load(stack(ORE, 1003), &[]).0[..8],
            [126, 126, 126, 125, 125, 125, 125, 125]
        );
    }

    #[test]
    fn a_top_up_brings_an_uneven_load_level() {
        // Three slots of ore with only the kept ones free beside them: the
        // full one is left alone.
        let mut held = vec![
            (0, stack(ORE, 1000)),
            (1, stack(ORE, 40)),
            (2, stack(ORE, 10)),
        ];
        held.extend((3..10).map(|s| (s, stack(ROCK, 1))));
        let (counts, left, _) = load(stack(ORE, 50), &held);
        assert_eq!(counts[..3], [1000, 50, 50]);
        assert_eq!(left, 0);
        // More than they have room for stays in the pack.
        let (counts, left, _) = load(stack(ORE, 1000), &[(0, stack(ORE, 900))]);
        assert_eq!(counts[..8], [900, 143, 143, 143, 143, 143, 143, 142]);
        assert_eq!(left, 0);
    }

    #[test]
    fn a_furnace_keeps_a_slot_for_what_it_makes() {
        // Wood, coal and metal from the last load, and a different ore now:
        // its own metal still needs somewhere to go.
        let mut held = vec![
            (0, stack(WOOD, 90)),
            (1, stack(CHAR, 20)),
            (2, stack(FRAGS, 300)),
        ];
        held.extend((3..9).map(|s| (s, stack(ORE, 5))));
        let (counts, ..) = load(stack(SULFUR, 100), &held);
        assert_eq!(counts[9..], [50, 50, 0]);
        // Full of other things: nothing planned, and the caller's own move
        // says so.
        let full: Vec<_> = (0..12).map(|s| (s, stack(ROCK, 1))).collect();
        assert_eq!(load(stack(ORE, 1000), &full).2, 0);
    }

    /// Right-click each of `loads` in turn into a box holding `held`: the box
    /// after, and what each one answered.
    fn click_in(
        arch: u8,
        c: &ItemCatalog,
        held: &[ItemStack],
        loads: &[ItemStack],
    ) -> (Vec<ItemStack>, Vec<Quick>) {
        let mut cont = [ItemStack::EMPTY; INV_SLOTS];
        cont[..held.len()].copy_from_slice(held);
        let mut said = Vec::new();
        for &l in loads {
            let mut inv = [ItemStack::EMPTY; INV_SLOTS];
            inv[9] = l;
            let mut moves = Vec::new();
            let (q, _) = converter_quick_move(arch, 0x10, 9, c, &inv, &cont, &[], &mut moves);
            assert_eq!(matches!(q, Quick::Send(_)), !moves.is_empty());
            for m in &moves {
                apply(m, &mut inv, &mut cont, &mut []);
            }
            said.push(q);
        }
        (cont[..slots_in(CONT_BOX)].to_vec(), said)
    }

    fn empties(cont: &[ItemStack]) -> usize {
        cont.iter().filter(|t| t.count == 0).count()
    }

    #[test]
    fn a_mixed_load_leaves_a_recycler_room_for_what_it_makes() {
        let arch = sim_core::deploy::ARCH_RECYCLER;
        let mut c = catalog();
        for i in 6..14 {
            let row = protocol::ItemRow {
                stack_max: 20,
                oven: 0b010_000_000,
                ..protocol::ItemRow::EMPTY
            };
            c.set(i, format!("Part {i}").as_bytes(), row).unwrap();
        }
        c.count = 14;
        // An ordinary trip: gears, springs, pipes, road signs, sheet metal.
        let trip = [8, 5, 4, 3, 2].map(|n| 14 - n).map(|i| stack(i, i));
        let (cont, said) = click_in(arch, &c, &[], &trip);
        assert!(said.iter().all(|q| matches!(q, Quick::Send(_))), "{said:?}");
        for l in trip {
            let held: u16 = cont
                .iter()
                .filter(|t| t.item == l.item)
                .map(|t| t.count)
                .sum();
            assert_eq!(held, l.count, "part {} went in whole", l.item);
        }
        assert!(empties(&cont) >= 2, "{cont:?}");
        // The first of them still goes over several slots.
        assert_eq!(cont.iter().filter(|t| t.item == trip[0].item).count(), 4);

        // However many kinds follow, the last two slots stay free and the
        // press says why.
        let all: Vec<_> = (6..14).map(|i| stack(i, 20)).collect();
        let (cont, said) = click_in(arch, &c, &[], &all);
        assert_eq!(empties(&cont), 2);
        assert_eq!(said.last(), Some(&Quick::Refused(NO_ROOM_FOR_PRODUCTS)));
        // Nor does one kind pressed again and again take the box over.
        let (cont, _) = click_in(arch, &c, &[], &[stack(6, 20); 12]);
        assert!(empties(&cont) >= 2, "{cont:?}");
    }

    #[test]
    fn a_furnace_always_has_room_for_wood_and_for_metal() {
        let arch = sim_core::deploy::ARCH_FURNACE;
        let c = smelting();
        // Ore of two kinds, over and over: a slot for the wood and one more.
        let ores: Vec<_> = (0..12)
            .map(|i| stack(if i % 2 == 0 { ORE } else { SULFUR }, 1000))
            .collect();
        let (cont, said) = click_in(arch, &c, &[], &ores);
        assert_eq!(empties(&cont), 2);
        assert_eq!(said.last(), Some(&Quick::Refused(NO_ROOM_FOR_PRODUCTS)));
        // The wood goes in, and more of it does not take the last slot.
        let (cont, said) = click_in(arch, &c, &cont, &[stack(WOOD, 1000); 3]);
        assert!(matches!(said[0], Quick::Send(_)));
        assert_eq!(empties(&cont), 1);
        assert_eq!(said[2], Quick::Refused(NO_ROOM_FOR_PRODUCTS));
        // The first wood goes in even where it takes the last slot.
        let packed = [stack(ORE, 1000); 11];
        let (cont, _) = click_in(arch, &c, &packed, &[stack(WOOD, 90)]);
        assert_eq!(empties(&cont), 0);
    }

    #[test]
    fn only_a_known_input_is_spread() {
        assert_eq!(load(stack(WOOD, 90), &[]).2, 0, "wood burns in one slot");
        assert_eq!(load(stack(FRAGS, 90), &[]).2, 0, "nor what it makes");
        assert_eq!(load(stack(LATER, 90), &[]).2, 0, "nor an unknown row");
        assert_eq!(load(ItemStack::EMPTY, &[]).2, 0);
    }
}
