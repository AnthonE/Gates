//! The inventory page (`Tab`): your body, your slots, the open container's,
//! and the drag between them.
//!
//! **What is on its right depends on whether a container is open.** With
//! nothing open it is quick craft (`craft::build_quick`) — Rust's short list
//! of what the pack can make right now; with a container open the container
//! takes that room (the operator, 2026-09-16: *"we shouldnt show
//! crafting"*). The full crafting menu is its own page (`Q`), one button
//! away in the strip across the top, which is Rust's split: the two used to
//! be one screen with the recipe browser stacked over these grids, and to
//! craft while looting you had to close the box.
//!
//! ## The gestures, and why five of the six are one verb
//!
//! | gesture | what it sends |
//! |---|---|
//! | left-drag | the whole stack |
//! | right-drag | half, rounded up |
//! | ctrl-left-drag | one unit |
//! | right-click, no drag, nothing open | use the item (`ACT_CONSUME`) |
//! | right-click, no drag, container open | move the whole stack across ([`crate::ui::slots::quick_move_stack`]) |
//! | hold Shift, sweep over a container's cells | take each stack passed over ([`crate::ui::slots::Sweep`]) |
//!
//! All three drags are the same wire verb with a different `count`. The
//! fifth row is the same verb again and it is the one the operator asked
//! for — *"right clicking should put it into ur inventory u dont have to
//! drag"* — and what makes it a quick-move rather than a second path is
//! that the panel picks the destination slot and then marshals it through
//! `move_args` like any drag. Both no-drag rows fall out of one `if`: a
//! right-press released on the slot it started on is a move to its own
//! address, which `move_args` refuses, and that refusal is the branch.
//! The sixth is the fifth again, fired by the pointer entering a cell
//! rather than by a click (`hover_loot`); only the fourth, the use, is a
//! different verb.
//!
//! ## The three regions are titled, and the container's says what it is
//!
//! The reference loot frame is three named blocks — the crafting button
//! across the top, `INVENTORY`, and `LOOT` over a bar naming the thing you
//! opened (`LARGE WOODEN BOX`). So the grids carry their own heads and the
//! container gets a name bar (`crate::ui::slots::container_name`, resolved
//! out of the deploy sync the client is already drawing, so no byte of wire
//! is owed for it). The name bar sits on the **container** panel — two rows
//! where yours is five — so the row is as tall as your grid either way and
//! the bar is free.
//!
//! ## What the panel is not allowed to do
//!
//! It does not move anything. A drag draws a ghost and sends a request; the
//! cells redraw from `ClientCore`'s view when the sim answers. There is no
//! optimistic copy of a container anywhere in this file, because the
//! reference's worst failure on this verb is a container state that diverged
//! from the server's — and it presented as *the player being disconnected*.
//!
//! That is also why the drag's source cell only *lights up* rather than
//! emptying. Drawing the source as empty while the tile rides the cursor is
//! the prettier lie, and it is a one-cell optimistic copy of a container —
//! exactly the thing this file refuses everywhere else.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use client_core::core::ClientCore;
use sim_core::combat::ARMOR_MAX_PCT;
use sim_core::gather::ItemStack;
use sim_core::inventory::{
    is_own, CONT_BAG, CONT_BOX, CONT_SELF, CONT_WEAR, CONT_WORLD, REFUSE_M_BUSY, REFUSE_M_MAX,
    REFUSE_M_NO_INPUT,
};
use sim_core::limits::{HOTBAR_SLOTS, INV_SLOTS, WEAR_SLOTS};
use sim_core::research::{TABLE_COIN_SLOT, TABLE_ITEM_SLOT};

use super::{
    craft, font, font_bold, GhostRoot, Panel, Ui, BADGE, CELL_BG, CELL_FULL, CELL_GAP_PX,
    CELL_HOVER, CELL_SEL, LINE, LINE_HOT, PAPER_BG, PIP_FILL, PIP_H_PX, PIP_TROUGH, SLOT_PX, TEXT,
    TEXT_DIM, TEXT_SHORT,
};
use crate::render::icons::Icons;
use crate::ui::craft::{cell_abbrev, item_label, CELL_LINE_CHARS};
use crate::ui::info;
use crate::ui::oven::{self as oven_ui, Section};
use crate::ui::research::{self as research_ui, TableLine, UseAs};
use crate::ui::slots::{
    container_bar, container_cols, container_name, container_title, count_badge, ghost_origin,
    looting, move_args, pip_fraction, quick_move_stack, refusal_text, refusal_text_in, spoken_kind,
    supply_crate, take_only_bag, take_only_refused, takes_deposits, wear_slot_label, wearable_here,
    world_container_title, worn_pct, worn_ward, worn_warmth, Drag, Grab, Quick, Sweep,
};
use sim_core::oven::OvenLayout;

/// One addressable cell. `kind` is a `CONT_*`, so the same component serves
/// your inventory and whatever container is open — the drag code never asks
/// which grid it is looking at, which is what makes cross-container drags
/// fall out rather than being a second path.
#[derive(Component, Clone, Copy)]
pub struct SlotCell {
    pub kind: u8,
    pub slot: usize,
}

/// The inventory page (`Tab`) — Rust's: your body on the left, your pack
/// in the middle with the belt along its foot, and on the right whatever
/// the page is being used for: quick craft, or the container you opened.
/// The crafting menu is its own page (`craft::build_screen`, `Q`), reached
/// by the tab strip across the top of both.
#[allow(clippy::too_many_arguments)]
pub fn build_screen(
    commands: &mut Commands,
    ui: &Ui,
    core: &ClientCore,
    icons: &Icons,
    sel: u8,
    portrait: Option<&crate::render::portrait::Portrait>,
    hearth: Option<(u16, u16, u8)>,
    world: Option<&crate::render::WorldId>,
) {
    super::page_frame(commands, ui, super::Seat::OnHotbar, true, |zone| {
        // **The body is drawn unconditionally** (`NOW.md` §0eq item 4). It
        // used to be a branch inside `container_grid`, so it appeared only
        // when `CONT_WEAR` was the open container — and a box was the open
        // container the whole time you were looting one, which made the
        // panel's own move (helmet out of a raided box, onto a head) the one
        // route it could not draw. It is fed by its own stream and is never
        // absent.
        //
        // Left to right the way Rust lays it out: what you wear, what you
        // carry, and what the page is for. With a container open that last
        // column is the container (the operator, 2026-09-16: *"we shouldnt
        // show crafting"*); with nothing open it is quick craft, and the
        // whole crafting menu is a button away.
        //
        // **The page stands on the hotbar** (`page_frame`'s FlexEnd): the
        // item card opens over your pack and grows upward, so clicking an
        // item never moves the grid out from under the pointer.
        zone.spawn(Node {
            flex_direction: FlexDirection::Row,
            column_gap: Val::Px(8.0),
            align_items: AlignItems::FlexEnd,
            ..default()
        })
        .with_children(|row| {
            wear_panel(row, core, icons, portrait);
            // The pack and what is beside it share a head: the row is as tall
            // as the taller of the two, and the pack stands at its foot.
            row.spawn(Node {
                flex_direction: FlexDirection::Row,
                column_gap: Val::Px(8.0),
                align_items: AlignItems::Stretch,
                ..default()
            })
            .with_children(|row| {
                row.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    justify_content: JustifyContent::FlexEnd,
                    ..default()
                })
                .with_children(|mid| {
                    mid.spawn(Node::default()).with_children(|pack| {
                        own_grid(pack, core, icons, sel as usize);
                        // Over the pack without being in its column, so that
                        // opening it moves neither grid.
                        pack.spawn(Node {
                            position_type: PositionType::Absolute,
                            bottom: Val::Percent(100.0),
                            margin: UiRect::bottom(Val::Px(8.0)),
                            ..default()
                        })
                        .with_children(|over| info_card(over, ui, core, icons, sel as usize));
                    });
                });
                // Off the vitals, which stay up under the page: a camp fire's
                // switch and a large box's last row were behind them.
                row.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    margin: UiRect::bottom(Val::Px(VITALS_CLEAR_PX)),
                    ..default()
                })
                .with_children(|row| {
                    if let Some(at) = hearth {
                        // A hearth is not a container; its column is the
                        // upkeep (Rust's tool cupboard, `panels::hearth`).
                        super::hearth::column(row, core, icons, at);
                    } else if open_table(core).is_some() {
                        table_grid(row, ui, core, icons);
                    } else if let Some((arch, l)) = open_fire(core) {
                        fire_grid(row, core, icons, arch, l);
                    } else if let Some(key) = super::turret::open_turret(core) {
                        turret_grid(row, core, icons, key);
                    } else if looting(core.cont_kind) {
                        container_grid(row, core, icons, world);
                    } else {
                        craft::build_quick(row, ui, core, icons);
                    }
                });
            });
        });

        zone.spawn((
            Text::new(if hearth.is_some() {
                crate::ui::hearth::HINT
            } else if open_fire(core).is_some() {
                // Rust's camp fire: each band takes its own, and the
                // switch is on the panel (`C` is the key from outside it;
                // with a panel up the verbs never see it).
                "wood in FUEL, food in INPUT   -   right-click puts it where it goes   \
                 -   TURN ON lights it   -   Tab or Esc closes"
            } else if open_converter(core).is_some() {
                // The furnace and the recycler: one grid, and the switch
                // under it that `C` throws from outside.
                "drag to move   -   right-click moves it across   \
                 -   TURN ON starts it   -   Tab or Esc closes"
            } else if open_table(core).is_some() {
                // The table's own gestures: which slot takes what, and what
                // starts it — the two things no other container asks a
                // player to know.
                "one item to research in ITEM, junk beside it   -   right-click moves it across   \
                 -   BEGIN starts it   -   Tab or Esc closes"
            } else if looting(core.cont_kind) {
                // What the gesture DOES here, which is not what it does with
                // nothing open. A hint line that names the other mode is
                // worse than no hint: it is a promise.
                "drag to move   -   right-click moves it across   \
                 -   right-drag takes half   -   ctrl-drag takes one   \
                 -   hold Shift and sweep to take   -   Tab or Esc closes"
            } else {
                // The pages' keys are on the strip now, so the hint is the
                // gestures alone.
                "click an item to inspect it   -   drag to move   -   right-drag takes half   \
                 -   ctrl-drag takes one   -   right-click uses or wears   -   P re-skins   \
                 -   Tab or Esc closes"
            }),
            font(12.0),
            TextColor(TEXT_DIM),
        ));
    });
}

/// A press on the item card's ACTIONS column.
#[derive(Component, Clone, Copy)]
pub struct InfoAct(pub info::Act);

/// How far off the row's foot the column beside the pack ends, px: the
/// vitals' three bars and two status chips over them.
const VITALS_CLEAR_PX: f32 = 112.0;

/// The card's width: the pack grid's, so it sits square over it.
const CARD_W_PX: f32 = 6.0 * SLOT_PX + 5.0 * CELL_GAP_PX + 20.0;
/// The ACTIONS column's width inside the card.
const CARD_ACTS_W_PX: f32 = 136.0;
/// The card's ground, a step under the panel, and its head a step under
/// that — Rust's item panel is the darkest thing on its screen.
const CARD_BG: Color = Color::srgba(0.133, 0.122, 0.110, 0.96);
const CARD_HEAD: Color = Color::srgba(0.098, 0.090, 0.082, 0.98);
/// The class strip: Rust's olive, the colour its card heads in.
const CARD_STRIP: Color = Color::srgba(0.388, 0.475, 0.212, 0.95);
const CARD_STRIP_TEXT: Color = Color::srgb(0.90, 0.95, 0.80);
/// An action row at rest and lit.
const ACT_BG: Color = Color::srgba(0.239, 0.224, 0.204, 0.96);
const ACT_HOT: Color = Color::srgba(0.333, 0.322, 0.290, 0.98);
/// A stat bar's fill: the panel's light ink, not a hue — a bar on this card
/// is a length, not a verdict.
const STAT_FILL: Color = Color::srgba(0.80, 0.78, 0.72, 0.85);

/// Rust's item card: the picked slot (`Ui::pick`) named over its class
/// strip, what it is for, its numbers (`ui::info::stats`) and its verbs
/// (`ui::info::actions`). Drawn from the core's view on every redraw, and
/// drawn not at all when the picked slot is empty or its container shut.
fn info_card(
    col: &mut ChildSpawnerCommands,
    ui: &Ui,
    core: &ClientCore,
    icons: &Icons,
    sel: usize,
) {
    let Some((kind, slot)) = ui.pick else {
        return;
    };
    if !(kind == CONT_SELF || kind == CONT_WEAR || (looting(kind) && kind == core.cont_kind)) {
        return;
    }
    let stack = cell_stack(core, kind, slot);
    if stack.count == 0 {
        return;
    }
    let row = core.catalog.row(stack.item as usize);
    let paper = research_ui::is_paper(&core.research, stack);
    let in_hand = kind == CONT_SELF && slot == sel;
    let loaded = (in_hand && row.gun.is_some()).then(|| core.mag().1);
    let name = research_ui::stack_label(&core.catalog, &core.research, stack);
    let strip = info::strip(
        crate::ui::craft::class_label(row.class),
        crate::ui::skins::name(&core.skins, stack.skin),
        paper,
    );
    let desc = String::from_utf8_lossy(core.item_descs.get(stack.item as usize)).into_owned();
    let mut stats = info::stats(row, stack, loaded);
    // The gun in hand's attachments, a line a slot (Rust's mod slots).
    let mut fitted = [None; 4];
    if in_hand && row.gun.is_some() {
        for (item, m) in core.mod_rows(core.held_mods()) {
            if let Some(slot) = fitted.get_mut(m.group as usize) {
                *slot = Some(m.bit);
                stats.push(info::Stat {
                    label: info::MOD_SLOT_NAMES[m.group as usize],
                    value: crate::ui::craft::item_label(&core.catalog, item),
                    frac: None,
                });
            }
        }
    }
    // A worn thing in the pack is mended at a bench, or refilled from a cell
    // (`craft::repair_item`): the card offers it and says the price, or that
    // nothing ever will.
    let mend = if kind == CONT_SELF {
        info::repair(&core.recipes, &row, stack)
    } else {
        info::Repair::Nothing
    };
    let mend_line = info::repair_line(&core.catalog, mend);
    let acts = info::actions(
        row,
        stack,
        info::Ctx {
            kind,
            looting: looting(core.cont_kind),
            paper,
            loaded_in_hand: loaded.is_some_and(|n| n > 0),
            room: split_slot(&core.inv).is_some(),
            attachable: kind == CONT_SELF && core.attachable(stack.item).is_some(),
            fitted,
            repair: matches!(mend, info::Repair::Quote { .. } | info::Repair::Charge(_)),
        },
    );
    col.spawn((
        Node {
            width: Val::Px(CARD_W_PX),
            flex_direction: FlexDirection::Column,
            border: UiRect::all(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(CARD_BG),
        BorderColor::all(LINE),
    ))
    .with_children(|card| {
        // The head: the picture, the name, and the class strip under it.
        card.spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(8.0),
                padding: UiRect::all(Val::Px(6.0)),
                ..default()
            },
            BackgroundColor(CARD_HEAD),
        ))
        .with_children(|head| {
            let art = research_ui::icon_name(&core.catalog, &core.research, stack);
            let tint = crate::ui::skins::tint_of(&core.skins, stack.skin)
                .map_or(super::super::icons::PICTURE, |[r, g, b]| {
                    Color::srgb(r, g, b)
                });
            if let Some(image) = icons.item(&art) {
                head.spawn((
                    Node {
                        width: Val::Px(34.0),
                        height: Val::Px(34.0),
                        ..default()
                    },
                    ImageNode {
                        image,
                        color: tint,
                        ..default()
                    },
                    Pickable::IGNORE,
                ));
            }
            head.spawn(Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(3.0),
                flex_grow: 1.0,
                ..default()
            })
            .with_children(|t| {
                t.spawn((
                    Text::new(name.to_uppercase()),
                    font_bold(16.0),
                    TextColor(TEXT),
                    Pickable::IGNORE,
                ));
                t.spawn((
                    Node {
                        padding: UiRect::axes(Val::Px(6.0), Val::Px(1.0)),
                        align_self: AlignSelf::FlexStart,
                        ..default()
                    },
                    BackgroundColor(CARD_STRIP),
                    Pickable::IGNORE,
                ))
                .with_children(|chip| {
                    chip.spawn((
                        Text::new(strip),
                        font_bold(10.0),
                        TextColor(CARD_STRIP_TEXT),
                        Pickable::IGNORE,
                    ));
                });
            });
            if stack.count > 1 {
                head.spawn((
                    Text::new(format!("x{}", stack.count)),
                    font_bold(14.0),
                    TextColor(TEXT_DIM),
                    Pickable::IGNORE,
                ));
            }
        });
        // What it is for, across the card: over the verbs it ran to four
        // lines, and a blade's card stood into the strip with a box open.
        if !desc.is_empty() {
            card.spawn((
                Text::new(desc),
                font(11.0),
                TextColor(TEXT_DIM),
                Node {
                    margin: UiRect::new(Val::Px(8.0), Val::Px(8.0), Val::Px(7.0), Val::Px(0.0)),
                    ..default()
                },
                Pickable::IGNORE,
            ));
        }
        // The body: the numbers on the left and its verbs on the right —
        // Rust's INFORMATION beside its ACTIONS.
        card.spawn(Node {
            flex_direction: FlexDirection::Row,
            column_gap: Val::Px(10.0),
            padding: UiRect::all(Val::Px(8.0)),
            ..default()
        })
        .with_children(|body| {
            body.spawn(Node {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                flex_basis: Val::Px(0.0),
                row_gap: Val::Px(3.0),
                ..default()
            })
            .with_children(|left| {
                card_head(left, "INFORMATION");
                if stats.is_empty() {
                    left.spawn((
                        Text::new("nothing to measure"),
                        font(11.0),
                        TextColor(TEXT_DIM),
                        Pickable::IGNORE,
                    ));
                }
                for stat in &stats {
                    stat_row(left, stat);
                }
            });
            body.spawn(Node {
                width: Val::Px(CARD_ACTS_W_PX),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(3.0),
                ..default()
            })
            .with_children(|right| {
                if !acts.is_empty() {
                    card_head(right, "ACTIONS");
                }
                for (act, label) in acts {
                    act_button(right, act, label);
                }
                if let Some(line) = mend_line {
                    right.spawn((
                        Text::new(line),
                        font(11.0),
                        TextColor(TEXT_DIM),
                        Node {
                            margin: UiRect::top(Val::Px(2.0)),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                }
            });
        });
    });
}

/// A card column's head — `INFORMATION`, `ACTIONS`.
fn card_head(parent: &mut ChildSpawnerCommands, text: &str) {
    parent.spawn((
        Text::new(text.to_string()),
        font_bold(10.0),
        TextColor(TEXT_DIM),
        Pickable::IGNORE,
    ));
}

/// One INFORMATION row: the label, the bar where the number has one, the
/// value.
fn stat_row(parent: &mut ChildSpawnerCommands, stat: &info::Stat) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(6.0),
            ..default()
        })
        .with_children(|r| {
            r.spawn((
                Node {
                    width: Val::Px(66.0),
                    justify_content: JustifyContent::FlexEnd,
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .with_children(|l| {
                l.spawn((
                    Text::new(stat.label),
                    font_bold(10.0),
                    TextColor(TEXT_DIM),
                    Pickable::IGNORE,
                ));
            });
            r.spawn((
                Node {
                    width: Val::Px(64.0),
                    height: Val::Px(6.0),
                    ..default()
                },
                BackgroundColor(if stat.frac.is_some() {
                    PIP_TROUGH
                } else {
                    Color::NONE
                }),
                Pickable::IGNORE,
            ))
            .with_children(|t| {
                if let Some(f) = stat.frac {
                    t.spawn((
                        Node {
                            width: Val::Percent(f * 100.0),
                            height: Val::Percent(100.0),
                            ..default()
                        },
                        BackgroundColor(STAT_FILL),
                        Pickable::IGNORE,
                    ));
                }
            });
            r.spawn((
                Text::new(stat.value.clone()),
                font_bold(11.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
        });
}

/// One ACTIONS row: a chevron and the verb, lit under the pointer.
fn act_button(parent: &mut ChildSpawnerCommands, act: info::Act, label: &str) {
    parent
        .spawn((
            Button,
            InfoAct(act),
            Node {
                width: Val::Percent(100.0),
                height: Val::Px(22.0),
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(6.0),
                padding: UiRect::horizontal(Val::Px(7.0)),
                ..default()
            },
            BackgroundColor(ACT_BG),
            super::Hover::on(ACT_BG).hot(ACT_HOT),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new(">"),
                font_bold(12.0),
                TextColor(if act == info::Act::Drop {
                    TEXT_SHORT
                } else {
                    BADGE
                }),
                Pickable::IGNORE,
            ));
            b.spawn((
                Text::new(label.to_string()),
                font_bold(12.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
        });
}

/// Where a split lands: the first empty slot of the pack, then of the belt
/// — the pack first, so a split does not fill the row in your hands.
fn split_slot(inv: &[ItemStack; INV_SLOTS]) -> Option<usize> {
    (HOTBAR_SLOTS..INV_SLOTS)
        .chain(0..HOTBAR_SLOTS)
        .find(|&s| inv[s].count == 0)
}

/// The item card's verbs. `Quick` is the slot's right-click (`quick`),
/// so the card and the gesture are one path; the rest are the inventory's
/// own sends.
pub fn info_clicks(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    presses: Query<(&Interaction, &InfoAct), Changed<Interaction>>,
    bite: Option<ResMut<super::super::verbs::Bite>>,
    time: Res<Time>,
    hearth: Option<Res<super::super::verbs::HearthView>>,
) {
    if ui.panel != Panel::Inventory {
        return;
    }
    let Some(act) = presses
        .iter()
        .find(|(i, _)| **i == Interaction::Pressed)
        .map(|(_, a)| a.0)
    else {
        return;
    };
    let Some((kind, slot)) = ui.pick else {
        return;
    };
    let core = &net.session.core;
    let stack = cell_stack(core, kind, slot);
    if stack.count == 0 {
        return;
    }
    match act {
        info::Act::Quick => {
            let hearth_at = hearth.as_ref().and_then(|h| h.0);
            quick(
                &mut ui,
                &net,
                kind,
                slot,
                hearth_at,
                bite,
                time.elapsed_secs_f64(),
            );
        }
        info::Act::Unload => {
            let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
            match protocol::encode_action_unload(&mut buf) {
                Ok(len) => match net.session.send_action(&buf[..len]) {
                    Ok(()) => ui.say("unloaded"),
                    Err(e) => ui.say(e.to_string()),
                },
                Err(e) => ui.say(format!("the unload would not encode ({e:?})")),
            }
        }
        info::Act::Attach => send_attach(&mut ui, &net, slot),
        info::Act::Repair => {
            if kind == CONT_SELF {
                send_repair(&mut ui, &net, slot);
            }
        }
        info::Act::Detach(bit) => {
            let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
            match protocol::encode_action_detach(bit, &mut buf) {
                Ok(len) => match net.session.send_action(&buf[..len]) {
                    Ok(()) => ui.say("attachment off"),
                    Err(e) => ui.say(e.to_string()),
                },
                Err(e) => ui.say(format!("the detach would not encode ({e:?})")),
            }
        }
        info::Act::Split => {
            let Some(to) = split_slot(&core.inv) else {
                ui.say("no room in your inventory to split that");
                return;
            };
            match move_args(
                core.cont_handle,
                kind,
                slot,
                CONT_SELF,
                to,
                Grab::Half,
                &core.inv,
                &core.cont,
                &core.worn,
            ) {
                Some(args) => {
                    send_move(&mut ui, &net, args);
                }
                None => ui.say("that stack cannot be split from here"),
            }
        }
        info::Act::Drop => {
            if kind == CONT_SELF {
                drop_item(&mut ui, &net, slot, stack.count);
            }
        }
    }
}

/// Your own 30 slots: the pack, then the belt along its foot — Rust's
/// order, and the hotbar's own place on the screen under it.
fn own_grid(row: &mut ChildSpawnerCommands, core: &ClientCore, icons: &Icons, sel: usize) {
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        section(col, "INVENTORY");
        grid(
            col,
            core,
            icons,
            CONT_SELF,
            HOTBAR_SLOTS,
            INV_SLOTS,
            HOTBAR_SLOTS,
            sel,
        );
        col.spawn((
            Node {
                width: Val::Percent(100.0),
                height: Val::Px(1.0),
                ..default()
            },
            BackgroundColor(LINE),
        ));
        // The belt is drawn apart from the pack because it is apart: it is
        // the row the world can see, and slot 0..6 is what `sel` indexes.
        grid(
            col,
            core,
            icons,
            CONT_SELF,
            0,
            HOTBAR_SLOTS,
            HOTBAR_SLOTS,
            sel,
        );
    });
}

/// The open container. Its width is the container's own
/// (`ClientCore::open_width`), not the view's: a small box drawn thirty wide
/// would be eighteen slots and twelve lies.
fn container_grid(
    row: &mut ChildSpawnerCommands,
    core: &ClientCore,
    icons: &Icons,
    world: Option<&crate::render::WorldId>,
) {
    let kind = core.cont_kind;
    // A world container is titled by what stands at its cell: a landmark's
    // vault says VAULT. With no world (the probes) it is a CRATE.
    let title = if kind == CONT_WORLD {
        crate::render::audio::scatter_occupant(world, core.cont_handle)
            .map_or(container_title(kind), world_container_title)
    } else if supply_crate(kind, core.cont_handle, core.bags.entries()) {
        let mut bags = core.bags.entries().iter();
        bags.find(|b| b.id == core.cont_handle).map_or("", |b| {
            crate::ui::beacon::name(crate::ui::beacon::slot_of(&core.beacons, b))
        })
    } else {
        container_title(kind)
    };
    // The body is not loot, and it is not drawn from here. It had a
    // branch at the top of this function until 2026-08-28, when it got
    // its own stream and its own permanent column beside this one —
    // `core.cont_kind` can no longer be `CONT_WEAR` at all, because the
    // server refuses to open the body into the ground subscription.
    let n = core.open_width();
    let name = container_name(
        kind,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
        &core.catalog,
    );
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        let converter = open_converter(core).is_some();
        if converter {
            // A converter is headed by what it is, as the table is: BOX
            // over RECYCLER said the wrong word first.
            section(col, &name);
        } else {
            section(col, title);
            if let Some(bar) = container_bar(kind, &name) {
                name_bar(col, bar);
            }
        }
        grid(col, core, icons, kind, 0, n, container_cols(kind), NO_SEL);
        if converter {
            controls(col, open_cont_lit(core), Val::Auto);
        } else {
            take_all_button(col);
        }
    });
}

/// An auto turret, in the container's seat: Rust's turret panel — its one
/// weapon slot and six ammo slots, what the gun has to fire, then its list
/// and mode (`panels::turret`). The cells are `cell()`, unchanged, at the
/// sim's own slot numbers (`turret::WEAPON_SLOT`, `turret::AMMO_SLOTS`), so
/// dragging just works; the sim refuses what a slot is not for.
fn turret_grid(row: &mut ChildSpawnerCommands, core: &ClientCore, icons: &Icons, key: u32) {
    use sim_core::turret::{AMMO_SLOTS, WEAPON_SLOT};
    let name = container_name(
        CONT_BOX,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
        &core.catalog,
    );
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        section(col, &name);
        col.spawn((Text::new("WEAPON"), font_bold(11.0), TextColor(TEXT_DIM)));
        grid(
            col,
            core,
            icons,
            CONT_BOX,
            WEAPON_SLOT,
            WEAPON_SLOT + 1,
            1,
            NO_SEL,
        );
        col.spawn((Text::new("AMMO"), font_bold(11.0), TextColor(TEXT_DIM)));
        grid(
            col,
            core,
            icons,
            CONT_BOX,
            AMMO_SLOTS.start,
            AMMO_SLOTS.end,
            AMMO_SLOTS.len(),
            NO_SEL,
        );
        // A box filled before the panel can hold stacks past its slots.
        // They are drawn so they can be taken out; nothing goes back.
        if core.cont[AMMO_SLOTS.end..sim_core::limits::STATION_SLOTS]
            .iter()
            .any(|s| s.count > 0)
        {
            col.spawn((
                Text::new("TAKE THESE OUT"),
                font_bold(11.0),
                TextColor(TEXT_DIM),
            ));
            grid(
                col,
                core,
                icons,
                CONT_BOX,
                AMMO_SLOTS.end,
                sim_core::limits::STATION_SLOTS,
                AMMO_SLOTS.len(),
                NO_SEL,
            );
        }
        super::turret::readout(col, core, key);
        super::turret::auth_block(col, core, key);
    });
}

/// The TAKE ALL button under a plain container (Rust's LOOT ALL).
#[derive(Component)]
pub struct TakeAll;

fn take_all_button(parent: &mut ChildSpawnerCommands) {
    let (rest, hot) = (CELL_BG, CELL_HOVER);
    parent
        .spawn((
            Button,
            TakeAll,
            Node {
                padding: UiRect::axes(Val::Px(14.0), Val::Px(5.0)),
                justify_content: JustifyContent::Center,
                ..default()
            },
            BackgroundColor(rest),
            super::Hover {
                idle: rest,
                over: hot,
            },
        ))
        .with_children(|b| {
            b.spawn((
                Text::new("TAKE ALL"),
                font_bold(13.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
        });
}

/// TAKE ALL: one quick-move per stack, planned up front
/// (`ui::slots::take_all`). The lane paces them (`server::pace`).
pub fn take_all_clicks(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    button: Query<&Interaction, (Changed<Interaction>, With<TakeAll>)>,
) {
    if ui.panel != Panel::Inventory || !button.iter().any(|i| *i == Interaction::Pressed) {
        return;
    }
    let core = &net.session.core;
    let moves = crate::ui::slots::take_all(
        core.cont_kind,
        core.cont_handle,
        &core.catalog,
        &core.inv,
        &core.cont,
        &core.worn,
    );
    if moves.is_empty() {
        ui.say("nothing to take, or no room for it");
        return;
    }
    // A prefix only, as the right-click's scatter: each move was planned
    // against the ones before it, so none goes after one the lane refused.
    for args in moves {
        if !send_move(&mut ui, &net, args) {
            break;
        }
    }
}

/// The open container's archetype, if it is a furnace or a recycler — a
/// converter with no sections (`ui::oven::converter_open`). The fire has
/// its own panel ([`open_fire`]).
fn open_converter(core: &ClientCore) -> Option<u8> {
    oven_ui::converter_open(
        core.cont_kind,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
    )
    .filter(|&arch| sim_core::oven::layout(arch).is_none())
}

/// The open container's address, if what is open is a **research table**
/// (research table v1) — `ui::research::table_open`, read off the deploy
/// sync the client already draws.
fn open_table(core: &ClientCore) -> Option<(u16, u16, u8, u8)> {
    research_ui::table_open(
        core.cont_kind,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
    )
    .then(|| research_ui::table_address(core.cont_handle))
}

/// Whether the open research table is running — the lit bit the core heard
/// for its address (`EV_OVEN`). `false` for anything else.
fn open_table_running(core: &ClientCore) -> bool {
    open_table(core).is_some_and(|(cx, cz, level, loc)| core.ovens().is_lit(cx, cz, level, loc))
}

/// The open container's archetype and sections, if it is a **camp fire**
/// (`ui::oven::fire_open`), read off the deploy sync the client already
/// draws.
fn open_fire(core: &ClientCore) -> Option<(u8, OvenLayout)> {
    oven_ui::fire_open(
        core.cont_kind,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
    )
}

/// The lit bit the core heard for the open container's address — a fire
/// burning, a recycler running, a research under way. `false` with nothing
/// open. `panels::detect_changes` watches it: a fire's slots do not move
/// the moment it lights, only this does.
pub(crate) fn open_cont_lit(core: &ClientCore) -> bool {
    core.cont_kind == CONT_BOX && core.cont_handle != 0 && {
        let (cx, cz, level, loc) = research_ui::table_address(core.cont_handle);
        core.ovens().is_lit(cx, cz, level, loc)
    }
}

/// The TURN ON / TURN OFF button in a camp fire's CONTROLS bar.
#[derive(Component)]
pub struct FireSwitch;

/// Width of the camp fire's bands and its CONTROLS bar: four cells, so the
/// two-cell output sits centred with room either side, Rust's proportion.
const FIRE_W_PX: f32 = 4.0 * SLOT_PX + 3.0 * CELL_GAP_PX;
/// The bands' ground, a step darker than the panel — Rust draws the fire's
/// three bands in one dark well.
pub(super) const FIRE_WELL: Color = Color::srgba(0.125, 0.114, 0.102, 0.96);
/// The switch: green to light it, red to put it out (Rust's two).
pub(super) const SWITCH_ON: Color = Color::srgb(0.36, 0.47, 0.20);
pub(super) const SWITCH_ON_HOT: Color = Color::srgb(0.43, 0.56, 0.25);
const SWITCH_OFF: Color = Color::srgb(0.64, 0.24, 0.19);
const SWITCH_OFF_HOT: Color = Color::srgb(0.75, 0.30, 0.24);
pub(super) const SWITCH_TEXT: Color = Color::srgb(0.96, 0.94, 0.89);

/// The camp fire, in the container's seat — Rust's: FUEL over INPUT over
/// OUTPUT with an arrow between each, a flame on what is burning and
/// cooking, and the CONTROLS bar with the switch at the foot.
///
/// The cells are `cell()`, unchanged, so the drag path does not know this
/// container is shaped differently: the slot indices are the sim's
/// (`oven::FIRE_LAYOUT`), and which band takes what is the sim's too
/// (`oven::slot_takes`, asked by `drag_pointer`).
fn fire_grid(
    row: &mut ChildSpawnerCommands,
    core: &ClientCore,
    icons: &Icons,
    arch: u8,
    l: OvenLayout,
) {
    let lit = open_cont_lit(core);
    let name = container_name(
        CONT_BOX,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
        &core.catalog,
    );
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        // The fire's own name as the head, the research table's reason: a
        // name bar under it would say FIRE PIT twice.
        section(col, &name);
        col.spawn((
            Node {
                width: Val::Px(FIRE_W_PX),
                flex_direction: FlexDirection::Column,
                padding: UiRect::all(Val::Px(8.0)),
                row_gap: Val::Px(2.0),
                ..default()
            },
            BackgroundColor(FIRE_WELL),
        ))
        .with_children(|well| {
            // A band with no slots is not drawn: a planter has no fuel.
            let bands = Section::ALL.into_iter().filter(|b| !b.slots(l).is_empty());
            for (k, band) in bands.enumerate() {
                if k > 0 {
                    arrow(well);
                }
                fire_band(well, core, icons, arch, l, band, lit);
            }
        });
        // A fire saved before it had sections can hold stacks past them.
        // They are drawn so they can be taken out; nothing goes back.
        let spare = oven_ui::leftovers(l, &core.cont);
        if !spare.is_empty() {
            col.spawn((
                Text::new("TAKE THESE OUT"),
                font_bold(11.0),
                TextColor(TEXT_DIM),
            ));
            grid(
                col,
                core,
                icons,
                CONT_BOX,
                spare.start,
                spare.end,
                spare.len().min(4),
                NO_SEL,
            );
        }
        // A planter is always growing: there is no switch to draw.
        if !sim_core::oven::OvenState::arch_always_on(arch) {
            controls(col, lit, Val::Px(FIRE_W_PX));
        }
    });
}

/// One band: its name over its cells, the cells centred.
fn fire_band(
    parent: &mut ChildSpawnerCommands,
    core: &ClientCore,
    icons: &Icons,
    arch: u8,
    l: OvenLayout,
    band: Section,
    lit: bool,
) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(3.0),
            ..default()
        })
        .with_children(|b| {
            b.spawn((
                Text::new(band.label_for(arch)),
                font_bold(11.0),
                TextColor(TEXT_DIM),
                Pickable::IGNORE,
            ));
            b.spawn(Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Row,
                justify_content: JustifyContent::Center,
                column_gap: Val::Px(CELL_GAP_PX),
                ..default()
            })
            .with_children(|r| {
                for slot in band.slots(l) {
                    let stack = cell_stack(core, CONT_BOX, slot);
                    cell(
                        r,
                        CONT_BOX,
                        slot,
                        stack,
                        core,
                        icons,
                        false,
                        oven_ui::burning(l, slot, stack, lit),
                    );
                }
            });
        });
}

/// The arrow between two bands: a shaft and a chevron, drawn, because the
/// panel's face has no arrow glyph.
fn arrow(parent: &mut ChildSpawnerCommands) {
    parent
        .spawn((
            Node {
                width: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: UiRect::vertical(Val::Px(1.0)),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|a| {
            a.spawn((
                Node {
                    width: Val::Px(2.0),
                    height: Val::Px(10.0),
                    ..default()
                },
                BackgroundColor(TEXT_DIM),
                Pickable::IGNORE,
            ));
            // A square with two edges, turned 45°: its corner is the head.
            a.spawn((
                Node {
                    width: Val::Px(8.0),
                    height: Val::Px(8.0),
                    margin: UiRect::top(Val::Px(-7.0)),
                    border: UiRect {
                        right: Val::Px(2.0),
                        bottom: Val::Px(2.0),
                        ..default()
                    },
                    ..default()
                },
                BorderColor::all(TEXT_DIM),
                UiTransform::from_rotation(Rot2::degrees(45.0)),
                Pickable::IGNORE,
            ));
        });
}

/// The CONTROLS bar: the switch, green to light the fire and red to put it
/// out. It sends what `C` sends (`ACT_USE` at the fire's address), so the
/// sim's answer — `REFUSE_D_FUEL` with nothing to burn — is the same.
fn controls(parent: &mut ChildSpawnerCommands, lit: bool, width: Val) {
    let (label, rest, hot) = if lit {
        ("TURN OFF", SWITCH_OFF, SWITCH_OFF_HOT)
    } else {
        ("TURN ON", SWITCH_ON, SWITCH_ON_HOT)
    };
    parent
        .spawn((
            Node {
                width,
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                padding: UiRect::axes(Val::Px(8.0), Val::Px(5.0)),
                ..default()
            },
            BackgroundColor(CELL_BG),
        ))
        .with_children(|bar| {
            bar.spawn((
                Text::new("CONTROLS"),
                font_bold(12.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
            bar.spawn((
                Button,
                FireSwitch,
                Node {
                    padding: UiRect::axes(Val::Px(14.0), Val::Px(5.0)),
                    ..default()
                },
                BackgroundColor(rest),
                super::Hover {
                    idle: rest,
                    over: hot,
                },
            ))
            .with_children(|b| {
                b.spawn((
                    Text::new(label),
                    font_bold(13.0),
                    TextColor(SWITCH_TEXT),
                    Pickable::IGNORE,
                ));
            });
        });
}

/// TURN ON / TURN OFF: a converter's switch, `ACT_USE` at its address —
/// the same action `C` sends at one. A fire with nothing in its fuel slot
/// says so instead of asking for a refusal a round trip later; a furnace's
/// fuel can sit in any slot, so the sim says it (`REFUSE_D_FUEL`), and a
/// recycler burns nothing.
pub fn fire_clicks(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    switch: Query<&Interaction, (Changed<Interaction>, With<FireSwitch>)>,
) {
    if ui.panel != Panel::Inventory || !switch.iter().any(|i| *i == Interaction::Pressed) {
        return;
    }
    let core = &net.session.core;
    if let Some((_, l)) = open_fire(core) {
        if !open_cont_lit(core) && core.cont[l.fuel_slots()].iter().all(|s| s.count == 0) {
            ui.say("put wood in FUEL to light the fire");
            return;
        }
    } else if open_converter(core).is_none() {
        return;
    }
    let (cx, cz, level, loc) = research_ui::table_address(core.cont_handle);
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_use(cx, cz, level, loc, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => ui.status.clear(),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("that would not switch ({e:?})")),
    }
}

/// The BEGIN button under a research table's slots.
#[derive(Component)]
pub struct TableBegin;

/// The wait bar's fill, whose width [`table_clock`] sets each frame.
#[derive(Component)]
pub struct TableFill;

/// Width of the table's column contents: its two captioned cells.
const TABLE_W_PX: f32 = 2.0 * SLOT_PX + 64.0;

/// The research table, in the container's seat (research table v1): its
/// two working slots captioned by what goes in them, the line saying what
/// the table will do (`ui::research::table_line` — the sim's start check,
/// read on this side), the wait while it runs, and BEGIN.
///
/// The cells are `cell()`, unchanged, so the drag path does not know this
/// container is shaped differently — the slot indices are the sim's
/// (`research::TABLE_ITEM_SLOT`, `TABLE_COIN_SLOT`) and nothing else of the
/// box is drawn, because nothing else of it takes anything.
fn table_grid(row: &mut ChildSpawnerCommands, ui: &Ui, core: &ClientCore, icons: &Icons) {
    let running = open_table_running(core);
    let line = research_ui::table_line(&core.research, &core.cont, running);
    let coin = item_label(&core.catalog, core.research.coin);
    let name = container_name(
        CONT_BOX,
        core.cont_handle,
        core.deploys.entries(),
        &core.deploy_defs,
        core.deploy_defs_have,
        &core.catalog,
    );
    let ready = matches!(line, TableLine::Ready { .. });
    let good = matches!(line, TableLine::Ready { .. } | TableLine::Done { .. });
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        // The table's own name as the head, and no name bar under it: the
        // bar exists to name a container its category cannot, and this
        // head already does — a bar would say RESEARCH TABLE twice.
        section(col, &name);
        col.spawn(Node {
            flex_direction: FlexDirection::Row,
            column_gap: Val::Px(12.0),
            ..default()
        })
        .with_children(|r| {
            for (slot, caption) in [
                (TABLE_ITEM_SLOT, "ITEM".to_string()),
                (TABLE_COIN_SLOT, coin.to_uppercase()),
            ] {
                r.spawn(Node {
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    row_gap: Val::Px(3.0),
                    ..default()
                })
                .with_children(|c| {
                    cell(
                        c,
                        CONT_BOX,
                        slot,
                        cell_stack(core, CONT_BOX, slot),
                        core,
                        icons,
                        false,
                        false,
                    );
                    c.spawn((Text::new(caption), font(10.0), TextColor(TEXT_DIM)));
                });
            }
        });
        col.spawn((
            Text::new(research_ui::table_text(&core.catalog, line, &coin)),
            font(12.0),
            TextColor(if good { BADGE } else { TEXT_DIM }),
            Node {
                max_width: Val::Px(TABLE_W_PX + 60.0),
                ..default()
            },
        ));
        // The wait, only when this client saw it start — a bar begun at
        // zero on a table opened halfway through would be a bar that lies
        // (`ui::research::TableClock`).
        if running && ui.table_clock.timed() {
            col.spawn((
                Node {
                    width: Val::Px(TABLE_W_PX),
                    height: Val::Px(PIP_H_PX * 2.0),
                    ..default()
                },
                BackgroundColor(PIP_TROUGH),
            ))
            .with_children(|t| {
                t.spawn((
                    TableFill,
                    Node {
                        width: Val::Percent(0.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    BackgroundColor(BADGE),
                ));
            });
        }
        col.spawn((
            Button,
            TableBegin,
            Node {
                padding: UiRect::axes(Val::Px(14.0), Val::Px(4.0)),
                border: UiRect::all(Val::Px(1.0)),
                align_self: AlignSelf::FlexStart,
                ..default()
            },
            BackgroundColor(if ready { BADGE } else { CELL_BG }),
            BorderColor::all(if ready { BADGE } else { LINE }),
        ))
        .with_children(|b| {
            b.spawn((
                Text::new("BEGIN"),
                font_bold(13.0),
                TextColor(if ready {
                    Color::srgb(0.08, 0.08, 0.06)
                } else {
                    TEXT_DIM
                }),
                Pickable::IGNORE,
            ));
        });
    });
}

/// BEGIN: the table's switch, `ACT_USE` at its address — the same action
/// the `C` key sends at a fire. A press on a table that is not ready says
/// why instead of sending a request the sim would refuse with the same
/// sentence a round trip later.
pub fn table_clicks(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    begin: Query<&Interaction, (Changed<Interaction>, With<TableBegin>)>,
) {
    if ui.panel != Panel::Inventory || !begin.iter().any(|i| *i == Interaction::Pressed) {
        return;
    }
    let core = &net.session.core;
    let Some((cx, cz, level, loc)) = open_table(core) else {
        return;
    };
    let line = research_ui::table_line(&core.research, &core.cont, open_table_running(core));
    if !matches!(line, TableLine::Ready { .. }) {
        let coin = item_label(&core.catalog, core.research.coin);
        ui.say(research_ui::table_text(&core.catalog, line, &coin).to_lowercase());
        return;
    }
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_use(cx, cz, level, loc, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => ui.status.clear(),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("the table would not start ({e:?})")),
    }
}

/// The table's wait, every frame: feed the clock what the core says about
/// the open table, and set the bar's fill from it. Before `rebuild` in the
/// chain, so the frame a research starts is also the frame the panel is
/// rebuilt knowing it was seen starting.
pub fn table_clock(
    time: Res<Time>,
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    mut fills: Query<&mut Node, With<TableFill>>,
) {
    let core = &net.session.core;
    let now = time.elapsed_secs();
    let (handle, running) = if ui.panel == Panel::Inventory && open_table(core).is_some() {
        (core.cont_handle, open_table_running(core))
    } else {
        (0, false)
    };
    let mut clock = ui.table_clock;
    clock.observe(handle, running, now);
    if clock != ui.table_clock {
        ui.table_clock = clock;
    }
    if let Some(f) = clock.fraction(now, core.research.table_ticks) {
        for mut node in fills.iter_mut() {
            node.width = Val::Percent(f * 100.0);
        }
    }
}

/// Height of the drawn silhouette's head block, and of its torso. Two
/// rectangles is the whole figure: `inventory.jpeg`'s paperdoll is a dim,
/// low-contrast body that exists to say *where* a slot sits on a person,
/// and at this size a detailed one would be noise. Sized so head + gap +
/// torso lines up against two 44 px cells and their captions.
const DOLL_HEAD_PX: f32 = 26.0;
const DOLL_TORSO_PX: f32 = 52.0;
const DOLL_W_PX: f32 = 40.0;
/// The portrait's height in the wear panel: with the worn row under it, the
/// column is about the pack grid beside it.
const DOLL_PORTRAIT_H_PX: f32 = 220.0;

/// The worn container, drawn as a paperdoll rather than as a grid
/// (`NOW.md` §0eq.1, off `inventory.jpeg`).
///
/// Three things a two-cell grid could not say. **Which slot is which** —
/// the cells are captioned HEAD and BODY, in the sim's own slot order
/// (`combat::WEAR_HEAD` is 1 and the array is zero-based, so container
/// slot 0 is the head; the captions are derived from that mapping, not
/// listed twice). **That they are worn on a person** — the silhouette
/// beside them, which is what the reference frame uses the middle of the
/// panel for. **What the set is worth** — the protection line, which is
/// the whole reason wire v52 exists, because until this pass the client
/// held the worn items and no number to put beside them.
///
/// The cells themselves are `cell()`, unchanged, so the drag path does not
/// know this panel is shaped differently: `drag_pointer` finds a
/// `SlotCell { kind: CONT_WEAR, slot }` by query and neither knows nor
/// cares what is drawn around it.
fn wear_panel(
    row: &mut ChildSpawnerCommands,
    core: &ClientCore,
    icons: &Icons,
    portrait: Option<&crate::render::portrait::Portrait>,
) {
    let pct = worn_pct(&core.catalog, &core.worn);
    let warmth = worn_warmth(&core.catalog, &core.worn);
    let ward = worn_ward(&core.catalog, &core.worn);
    row.spawn((
        Node {
            flex_direction: FlexDirection::Column,
            padding: UiRect::all(Val::Px(10.0)),
            row_gap: Val::Px(6.0),
            ..default()
        },
        BackgroundColor(super::REGION_BG),
    ))
    .with_children(|col| {
        section(col, container_title(CONT_WEAR));
        // You, as everyone else sees you (Triple T, `render/portrait.rs`),
        // standing over what you wear — Rust's character over its clothing
        // row. The two-block figure only until the portrait exists.
        col.spawn(Node {
            width: Val::Percent(100.0),
            height: Val::Px(DOLL_PORTRAIT_H_PX),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|stage| match portrait {
            Some(p) => {
                stage.spawn(crate::render::portrait::view(
                    p,
                    DOLL_PORTRAIT_H_PX * 2.0 / 3.0,
                    DOLL_PORTRAIT_H_PX,
                ));
            }
            None => silhouette(stage),
        });
        protection_bar(col, pct);
        col.spawn(Node {
            flex_direction: FlexDirection::Row,
            column_gap: Val::Px(CELL_GAP_PX),
            ..default()
        })
        .with_children(|row| {
            // Rust's seven clothing slots in the body's own order, head to
            // feet. The container slots are the sim's (`combat::WEAR_*` −
            // 1); only the drawing order is ours.
            for w in WEAR_ROW {
                wear_slot(row, core, icons, w as usize - 1);
            }
        });
        col.spawn((
            Text::new(warmth_line(warmth)),
            font_bold(11.0),
            TextColor(if warmth != 0 { TEXT } else { TEXT_DIM }),
            Pickable::IGNORE,
        ));
        if ward > 0 {
            col.spawn((
                Text::new(format!("VERDIGRIS WARD {ward}%")),
                font(10.0),
                TextColor(TEXT_DIM),
                Pickable::IGNORE,
            ));
        }
    });
}

/// The clothing row's slots, head to feet (`combat::WEAR_*`).
const WEAR_ROW: [u8; WEAR_SLOTS] = [
    sim_core::combat::WEAR_HEAD,
    sim_core::combat::WEAR_FACE,
    sim_core::combat::WEAR_SHIRT,
    sim_core::combat::WEAR_BODY,
    sim_core::combat::WEAR_HANDS,
    sim_core::combat::WEAR_LEGS,
    sim_core::combat::WEAR_FEET,
];

/// What the WARMTH line says: the set's net cold protection, Rust's Cold
/// row in the clothing panel.
pub fn warmth_line(pct: i32) -> String {
    if pct > 0 {
        format!("WARMTH +{pct}%")
    } else if pct < 0 {
        format!("WARMTH {pct}% · DRAWS THE COLD IN")
    } else {
        "WARMTH 0%".to_string()
    }
}

/// One captioned wear cell: the slot's name over the cell it addresses.
fn wear_slot(parent: &mut ChildSpawnerCommands, core: &ClientCore, icons: &Icons, slot: usize) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(2.0),
            ..default()
        })
        .with_children(|c| {
            c.spawn((
                Text::new(wear_slot_label(slot).to_string()),
                font(10.0),
                TextColor(TEXT_DIM),
                Pickable::IGNORE,
            ));
            cell(
                c,
                CONT_WEAR,
                slot,
                cell_stack(core, CONT_WEAR, slot),
                core,
                icons,
                false,
                false,
            );
        });
}

/// Head over torso, in the panel's own line colour at low contrast. Not an
/// asset: two `Node`s cost nothing, carry no licence and cannot go missing
/// from `assets/` — and `assets/models/WANTED.md` has no paperdoll row to
/// wait on.
fn silhouette(parent: &mut ChildSpawnerCommands) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            row_gap: Val::Px(3.0),
            ..default()
        })
        .with_children(|d| {
            // `border_radius` is a field on `Node` in this Bevy, not a
            // component beside it — `map.rs` and `wheel.rs` both spell it
            // this way, and spelling it the other way is a compile error
            // rather than the silent duplicate-component panic the trap
            // list warns about, which is the good half of the same rule.
            d.spawn((
                Node {
                    width: Val::Px(DOLL_HEAD_PX),
                    height: Val::Px(DOLL_HEAD_PX),
                    border_radius: BorderRadius::MAX,
                    ..default()
                },
                BackgroundColor(CELL_FULL),
                Pickable::IGNORE,
            ));
            d.spawn((
                Node {
                    width: Val::Px(DOLL_W_PX),
                    height: Val::Px(DOLL_TORSO_PX),
                    border_radius: BorderRadius::all(Val::Px(6.0)),
                    ..default()
                },
                BackgroundColor(CELL_FULL),
                Pickable::IGNORE,
            ));
        });
}

/// What the set is worth, as a word and a bar.
///
/// The bar's full width is `combat::ARMOR_MAX_PCT` and not 100, because 90
/// is the most the sim will ever subtract — a bar that filled to 100 would
/// read as "there is more armor to find" at the point where there is not.
fn protection_bar(parent: &mut ChildSpawnerCommands, pct: u32) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(3.0),
            ..default()
        })
        .with_children(|c| {
            c.spawn((
                Text::new(format!("PROTECTION {pct}%")),
                font_bold(11.0),
                TextColor(if pct > 0 { TEXT } else { TEXT_DIM }),
                Pickable::IGNORE,
            ));
            c.spawn((
                Node {
                    width: Val::Percent(100.0),
                    height: Val::Px(PIP_H_PX),
                    ..default()
                },
                BackgroundColor(PIP_TROUGH),
                Pickable::IGNORE,
            ))
            .with_children(|trough| {
                let frac = pct as f32 / ARMOR_MAX_PCT as f32;
                trough.spawn((
                    Node {
                        width: Val::Percent(frac * 100.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    BackgroundColor(PIP_FILL),
                    Pickable::IGNORE,
                ));
            });
        });
}

/// The strip under `LOOT` naming what was opened. Spans the grid because it
/// is a heading for the whole grid — a name floated over the left cell reads
/// as a label for that cell.
fn name_bar(parent: &mut ChildSpawnerCommands, name: &str) {
    parent
        .spawn((
            Node {
                width: Val::Percent(100.0),
                padding: UiRect::axes(Val::Px(6.0), Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(CELL_BG),
        ))
        .with_children(|bar| {
            bar.spawn((
                Text::new(name.to_string()),
                font_bold(12.0),
                TextColor(TEXT),
                Pickable::IGNORE,
            ));
        });
}

/// `slots` of `kind`, `cols` wide, drawn from the core's view of it.
#[allow(clippy::too_many_arguments)]
/// **The stack a cell draws from, and the only place the view is
/// picked.** Three containers reach this panel — the pack, the body and
/// whatever is open on the ground — and until 2026-08-28 there were two,
/// so the pick was `if kind == CONT_SELF { inv } else { cont }` written
/// out at four call sites. Adding the third view to three of four is a
/// silent defect of exactly the shape the trap list names: the wrong
/// container answers with a *plausible* stack, so the panel draws, the
/// drag starts, and the count shipped to the server is some other item's.
///
/// `get` rather than an index, and no clamp. The three sites this
/// replaces each ended `[slot.min(INV_SLOTS - 1)]`, which turns an
/// out-of-range slot into slot 29's contents — a lie that draws. An
/// empty stack is the honest answer and the one a cell already knows how
/// to render.
fn cell_stack(core: &ClientCore, kind: u8, slot: usize) -> ItemStack {
    let view: &[ItemStack] = match kind {
        CONT_SELF => &core.inv,
        CONT_WEAR => &core.worn,
        _ => &core.cont,
    };
    view.get(slot).copied().unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn grid(
    parent: &mut ChildSpawnerCommands,
    core: &ClientCore,
    icons: &Icons,
    kind: u8,
    from: usize,
    to: usize,
    cols: usize,
    sel: usize,
) {
    parent
        .spawn(Node {
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::px(cols as u16, SLOT_PX),
            row_gap: Val::Px(CELL_GAP_PX),
            column_gap: Val::Px(CELL_GAP_PX),
            ..default()
        })
        .with_children(|g| {
            for slot in from..to {
                let stack = cell_stack(core, kind, slot);
                cell(
                    g,
                    kind,
                    slot,
                    stack,
                    core,
                    icons,
                    kind == CONT_SELF && slot == sel,
                    false,
                );
            }
        });
}

/// One slot. `flame` hangs Rust's little fire in its corner: a camp fire's
/// fuel burning or its grill cooking (`ui::oven::burning`).
#[allow(clippy::too_many_arguments)]
fn cell(
    parent: &mut ChildSpawnerCommands,
    kind: u8,
    slot: usize,
    stack: ItemStack,
    core: &ClientCore,
    icons: &Icons,
    active: bool,
    flame: bool,
) {
    let filled = stack.count > 0;
    parent
        .spawn((
            Button,
            SlotCell { kind, slot },
            // A slot is silent under the pointer and on the press: what it
            // says is the item landing (`Cue::ItemMove`, `send_move`).
            super::super::audio::NoHover,
            super::super::audio::Quiet,
            Node {
                width: Val::Px(SLOT_PX),
                height: Val::Px(SLOT_PX),
                border: UiRect::all(Val::Px(1.0)),
                padding: UiRect::all(Val::Px(3.0)),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                overflow: Overflow::clip(),
                ..default()
            },
            BackgroundColor(resting_fill(core, stack, active)),
            BorderColor::all(LINE),
        ))
        // Its name under the pointer (`panels::tooltip`), with the skin it
        // wears and how worn it is — the two things the picture alone does
        // not say.
        .insert_if(
            super::Tip({
                let mut tip = slot_tip(core, stack);
                // The gun in your hand unloads on `R` (`panels::keys`).
                if active && core.mag().1 > 0 {
                    tip.push_str(" · R to unload");
                }
                tip
            }),
            || filled,
        )
        .with_children(|c| {
            if filled {
                // **A picture, not a word.** `Gunpowde` and `Workbenc` are
                // what a 44 px cell does to an item name, and every cell in
                // `crafting.png` is artwork. The name still exists — the
                // detail pane and the drag ghost print it — so the cell can
                // afford to be the thing rather than the label for it.
                //
                // A blueprint is drawn as the thing it TEACHES, on the
                // paper's blue (research table v1): twelve sheets are twelve
                // pictures, not twelve identical scrolls.
                let name = research_ui::icon_name(&core.catalog, &core.research, stack);
                // A skinned item's icon wears its skin's tint (skins v0), and
                // a swatch in the corner says it is skinned even where the
                // tint is subtle.
                let tint = crate::ui::skins::tint_of(&core.skins, stack.skin);
                if let Some([r, g, b]) = tint {
                    c.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            right: Val::Px(3.0),
                            top: Val::Px(3.0),
                            width: Val::Px(7.0),
                            height: Val::Px(7.0),
                            ..default()
                        },
                        BackgroundColor(Color::srgb(r, g, b)),
                        Pickable::IGNORE,
                    ));
                }
                match icons.look(&name, stack.skin, tint) {
                    Some((image, color)) => c.spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(4.0),
                            top: Val::Px(4.0),
                            width: Val::Px(SLOT_PX - 10.0),
                            height: Val::Px(SLOT_PX - 10.0),
                            ..default()
                        },
                        // A colour picture, drawn as it is: the skin's own
                        // where it has a model, else the item's through the
                        // skin's tint, the one colour a picture is
                        // multiplied by.
                        ImageNode {
                            image,
                            color,
                            ..default()
                        },
                        Pickable::IGNORE,
                    )),
                    // No icon baked for this item: the word, as before —
                    // abbreviated to the cell (`ui::craft::cell_abbrev`),
                    // because the clip alone cuts mid-glyph and `Gunpowde`
                    // reads as a defect. An empty cell would be the
                    // dark-panel defect.
                    None => c.spawn((
                        Text::new(cell_abbrev(&name, CELL_LINE_CHARS)),
                        font_bold(10.0),
                        TextColor(TEXT),
                        Pickable::IGNORE,
                    )),
                };
                // A count of one is not drawn, and the count that is carries
                // its `x` — both are the reference frame's own rules, and
                // `count_badge` is where they are written down and tested.
                // Bottom right and shadowed: a colour picture is busier than
                // the white glyph it replaced, and a count laid over one has
                // to stand off whatever it lands on.
                if let Some(badge) = count_badge(stack.count) {
                    c.spawn(count_node(badge));
                }
                // The other number a cell carries, and the one a player has
                // no other way to read: `cond` has been on the wire since
                // v42 and its ceiling since v46, and until now every panel
                // drew both of them nowhere.
                pip(c, stack, core);
                if flame {
                    flame_badge(c, icons);
                }
            }
        });
}

/// The flame in a burning cell's top corner — the fire pit's own picture,
/// small, or a spark of the fire's colour where no icon was baked.
fn flame_badge(parent: &mut ChildSpawnerCommands, icons: &Icons) {
    let node = Node {
        position_type: PositionType::Absolute,
        right: Val::Px(2.0),
        top: Val::Px(2.0),
        width: Val::Px(15.0),
        height: Val::Px(15.0),
        ..default()
    };
    match icons.glyph("camp_fire") {
        Some(image) => parent.spawn((node, ImageNode { image, ..default() }, Pickable::IGNORE)),
        None => parent.spawn((
            node,
            BackgroundColor(Color::srgb(0.95, 0.55, 0.15)),
            Pickable::IGNORE,
        )),
    };
}

/// No slot of this grid is in the player's hand.
const NO_SEL: usize = usize::MAX;

/// What a slot's tooltip says: its name (a blueprint's, the thing it
/// teaches), the skin it wears, and — for anything that wears out — how
/// worn it is, as the pip under it draws it.
pub fn slot_tip(
    core: &client_core::core::ClientCore,
    stack: sim_core::gather::ItemStack,
) -> String {
    let mut tip = research_ui::stack_label(&core.catalog, &core.research, stack);
    if let Some(skin) = crate::ui::skins::name(&core.skins, stack.skin) {
        tip.push_str(" · ");
        tip.push_str(&skin);
    }
    let cond_max = core.catalog.cond_max(stack.item as usize);
    if cond_max > 0 {
        let pct = (stack.cond as u32 * 100 / cond_max as u32).min(100);
        tip.push_str(&format!(" · {pct}%"));
    }
    // What eating one pays (wire v81), and how — Rust's item panel lists
    // the calories and the water; a cell only had the name.
    let row = core.catalog.row(stack.item as usize);
    if row.eats() {
        for (n, what) in [(row.food, "food"), (row.water, "water"), (row.health, "hp")] {
            if n > 0 {
                tip.push_str(&format!(" · +{n} {what}"));
            }
        }
        // With a container open the same right-click moves the stack
        // across instead (`ui::slots::quick_move`).
        if !crate::ui::slots::looting(core.cont_kind) {
            tip.push_str(" · right-click to eat");
        }
    }
    // What wearing it pays (clothing v1), Rust's protection rows: the slot,
    // the blows it takes off, the cold it keeps out, the green it wards.
    if row.wear_slot != sim_core::combat::WEAR_NONE {
        tip.push_str(&format!(
            "\n{} · protection {}%",
            wear_slot_label(row.wear_slot as usize - 1),
            row.armor_pct
        ));
        match row.warmth_pct {
            0 => {}
            w if w > 0 => tip.push_str(&format!(" · warmth +{w}%")),
            w => tip.push_str(&format!(" · draws the cold {w}%")),
        }
        if row.ward_pct > 0 {
            tip.push_str(&format!(" · verdigris {}%", row.ward_pct));
        }
    }
    // What it is for, on a line of its own (`SUB_ITEM_DESC`).
    let desc = core.item_descs.get(stack.item as usize);
    if !desc.is_empty() {
        tip.push('\n');
        tip.push_str(&String::from_utf8_lossy(desc));
    }
    tip
}

/// What a cell rests on when nothing is pointing at it: the belt slot in
/// your hand in Rust's blue (the HUD's own mark for it, so the two agree),
/// a blueprint on its paper, a stack on the filled grey, nothing on the
/// empty one. One function for the build and for `drag_pointer`, which
/// repaints it every frame: two copies of this match were two answers.
fn resting_fill(core: &ClientCore, stack: ItemStack, active: bool) -> Color {
    if active {
        CELL_SEL
    } else if stack.count == 0 {
        CELL_BG
    } else if research_ui::is_paper(&core.research, stack) {
        PAPER_BG
    } else {
        CELL_FULL
    }
}

/// A cell's stack count: Rust's corner, bottom right, shadowed off the
/// picture under it. The cell and the drag ghost draw the same one.
fn count_node(badge: String) -> impl Bundle {
    (
        Text::new(badge),
        font_bold(12.0),
        TextColor(TEXT),
        crate::render::ui::TEXT_SHADOW,
        Node {
            position_type: PositionType::Absolute,
            right: Val::Px(2.0),
            bottom: Val::Px(PIP_H_PX),
            ..default()
        },
        Pickable::IGNORE,
    )
}

/// The durability pip: a thin trough under the cell's icon with a fill, or
/// nothing at all.
///
/// `ui::slots::pip_fraction` decides all three states and the argument for
/// them is written there — the short version is that a pristine tool draws
/// nothing, because a full bar under every fresh tool is a screen of bars.
///
/// **Absolute and pinned to both side edges** rather than laid out in the
/// cell's column: the flow in a cell is the icon and the count badge, and a
/// bar taking part in it would push the badge off the corner every reference
/// frame puts it in. Pinning `left` and `right` also means the bar is the
/// cell's own width whatever the padding and border do to the content box,
/// which is what the icon's hand-fitted `SLOT_PX - 10` does not.
fn pip(parent: &mut ChildSpawnerCommands, stack: ItemStack, core: &ClientCore) {
    let Some(frac) = pip_fraction(stack.cond, core.catalog.cond_max(stack.item as usize)) else {
        return;
    };
    parent
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                bottom: Val::Px(0.0),
                height: Val::Px(PIP_H_PX),
                ..default()
            },
            BackgroundColor(PIP_TROUGH),
            Pickable::IGNORE,
        ))
        .with_children(|trough| {
            trough.spawn((
                Node {
                    width: Val::Percent(frac * 100.0),
                    height: Val::Percent(100.0),
                    ..default()
                },
                BackgroundColor(PIP_FILL),
                Pickable::IGNORE,
            ));
        });
}

/// A region head — `INVENTORY`, `LOOT`. Full `TEXT` at 15 px, not the dim
/// 12 px these were: they are the only titles this screen has now, and a
/// heading in the same weight and colour as the hint line under the grid is
/// not a heading.
fn section(parent: &mut ChildSpawnerCommands, text: &str) {
    parent.spawn((
        Text::new(text.to_string()),
        font_bold(17.0),
        TextColor(TEXT),
        // No frame under it any more: the shadow keeps it off a bright sky.
        crate::render::ui::TEXT_SHADOW,
    ));
}

/// Skins in the inventory (skins v0): `P` over an item of yours cycles
/// it through the skins you own for it and back to its own look — Rust's
/// repair-bench skin picker, at any workbench, which is our repair bench
/// (`sim_core::skin::reskin`; the sim refuses away from one and says why).
///
/// And **opening either page asks the shard to read your skins again**
/// (`ACT_SKINS_REFRESH`), which is how a skin bought in the launcher reaches
/// the game: buy, come back, press Tab or Q. The shard reads the platform at
/// most once per `server::skins::REFRESH_COOLDOWN`, so opening them often
/// costs nothing.
pub fn skin_keys(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    keyboard: Res<ButtonInput<KeyCode>>,
    cells: Query<(&SlotCell, &Interaction)>,
    mut was_open: Local<bool>,
    (mouse, binds): (
        Res<ButtonInput<MouseButton>>,
        Res<super::super::binds::Binds>,
    ),
) {
    // Either page: the skin picker is on the crafting page, the re-skin on
    // this one, and both want what was bought in the launcher.
    let open = matches!(ui.panel, Panel::Inventory | Panel::Craft);
    if open && !*was_open {
        let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
        if let Ok(len) = protocol::encode_action_skins_refresh(&mut buf) {
            // A full lane drops the ask; the next open asks again.
            let _ = net.session.send_action(&buf[..len]);
        }
    }
    *was_open = open;
    if ui.panel != Panel::Inventory
        || !binds.just_pressed(super::super::binds::Action::ChangeSkin, &keyboard, &mouse)
    {
        return;
    }
    let core = &net.session.core;
    let Some(cell) = cells
        .iter()
        .find(|(c, i)| c.kind == CONT_SELF && !matches!(i, Interaction::None))
        .map(|(c, _)| *c)
    else {
        ui.say("point at an item in your inventory to change its skin");
        return;
    };
    let stack = core.inv[cell.slot];
    if stack.count == 0 {
        return;
    }
    let next = crate::ui::skins::next_skin(&core.skins, &core.skins_owned, stack.item, stack.skin);
    if next == stack.skin {
        ui.say("you own no skins for this item - they are sold in the ITEM STORE");
        return;
    }
    // The sim's own rule, asked first so the answer is the right one: a
    // re-skin is a workbench job (`sim_core::skin::reskin`).
    let pos = core.predict.position();
    let at_bench = sim_core::deploy::best_bench_in(
        core.deploys.entries(),
        &core.deploy_defs,
        pos[0],
        pos[2],
        sim_core::craft::STATION_RADIUS_M,
    ) >= sim_core::craft::STATION_WORKBENCH1;
    if !at_bench {
        ui.say("changing a skin needs a workbench nearby");
        return;
    }
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_reskin(cell.slot as u8, next, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            // Asked, not done: the item's own cell redraws when the sim
            // agrees, and a refusal says why.
            Ok(()) => ui.say(match crate::ui::skins::name(&core.skins, next) {
                Some(name) => format!("changing skin to {name}"),
                None => "taking the skin off".to_string(),
            }),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("that skin change would not encode ({e:?})")),
    }
}

/// Press, drag, release. The only system that sends a move.
#[allow(clippy::too_many_arguments)]
pub fn drag_pointer(
    mut commands: Commands,
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    mouse: Res<ButtonInput<MouseButton>>,
    keyboard: Res<ButtonInput<KeyCode>>,
    (window, scale): (Query<&Window, With<PrimaryWindow>>, Res<UiScale>),
    mut cells: Query<(
        &SlotCell,
        &Interaction,
        &mut BorderColor,
        &mut BackgroundColor,
    )>,
    ghosts: Query<Entity, With<GhostRoot>>,
    // Where the cells are, so a release well clear of all of them drops.
    rects: Query<(&ComputedNode, &UiGlobalTransform), With<SlotCell>>,
    // `Option` for `rebuild`'s reason: `icons::load` is a `Startup` system,
    // and a ghost asked for before it has run draws the label it drew before
    // rather than an empty tile.
    icons: Option<Res<super::super::icons::Icons>>,
    // The bite clock (`verbs::Bite`): a right-click eat is a mouthful too.
    // `Option` for `icons`' reason — a capture run registers no verbs.
    bite: Option<ResMut<super::super::verbs::Bite>>,
    time: Res<Time>,
    // The hearth the page is showing, and its column: a stack released
    // over it feeds the hearth rather than dropping on the ground.
    hearth: Option<Res<super::super::verbs::HearthView>>,
    feed_zones: Query<(&ComputedNode, &UiGlobalTransform), With<super::hearth::HearthDrop>>,
) {
    if ui.panel != Panel::Inventory {
        if ui.drag.is_some() {
            ui.drag = None;
            for e in ghosts.iter() {
                commands.entity(e).despawn();
            }
        }
        // Whatever shut the page, the card goes with it: a box opened
        // later must not open on a slot picked before.
        if ui.pick.is_some() {
            ui.pick = None;
        }
        return;
    }

    let core = &net.session.core;

    // Which cell the pointer is over. `Pressed` counts as over: Bevy flips a
    // hovered node to `Pressed` while the button is down, and a drag that
    // stopped tracking its own source the moment the button went down would
    // never find a target.
    //
    // The fill is set here rather than at build time for the same reason the
    // border always was: hover changes every frame and a rebuild per frame is
    // what `Seen` exists to prevent. Which means the *resting* fill has to be
    // recomputed here too — it is a function of the core's view, not of what
    // the cell was last painted, so a cell that empties while the pointer
    // rests on it comes back to `CELL_BG` and not to whatever it was.
    let mut over: Option<SlotCell> = None;
    let fire = open_fire(core);
    let take_only = take_only_bag(core.cont_kind, core.cont_handle, core.bags.entries());
    for (cell, interaction, mut border, mut bg) in cells.iter_mut() {
        let hot = !matches!(interaction, Interaction::None);
        if hot {
            over = Some(*cell);
        }
        let source = ui
            .drag
            .map(|d| d.kind == cell.kind && d.slot == cell.slot)
            .unwrap_or(false);
        // **A wear slot says whether it will take this, before the
        // release.** The other four container kinds accept anything that
        // fits, so a border is only ever "you are over this cell"; the
        // body is the first one with an opinion about *what*, and until
        // wire v52 the client had no way to hold that opinion — the answer
        // came back as a refusal after the round trip, by which time the
        // prediction had already drawn the piece into the slot.
        //
        // Lit when it accepts (so a helmet picked up marks the head slot
        // across the panel), red only when the pointer is actually on a
        // slot that will refuse — a permanent red on every non-matching
        // slot would make dragging wood across the screen look like an
        // error.
        let takes = ui.drag.and_then(|d| {
            if cell.kind == CONT_WEAR && d.kind != CONT_WEAR {
                Some(wearable_here(&core.catalog, d.stack.item, cell.slot))
            } else if !takes_deposits(cell.kind) && d.kind != cell.kind {
                // The second kind with an opinion, and the cheapest: a
                // loot-only crate refuses every item, so the answer needs
                // no catalog and is always `false`. Drawn the same way —
                // red only under the pointer — so dragging *across* a
                // crate on the way to the pack is not a screen of errors.
                Some(false)
            } else if take_only && cell.kind == CONT_BAG && d.kind != CONT_BAG {
                // A carcass or a body is take-only too (`World::move_item`),
                // and the same red under the pointer says so.
                Some(false)
            } else if let (Some((arch, _)), CONT_BOX) = (fire, cell.kind) {
                // The third: a camp fire's band takes its own
                // (`oven::slot_takes`), so the band a stack belongs in
                // lights the moment it is picked up.
                oven_ui::takes(&core.catalog, arch, cell.slot, d.stack.item)
            } else {
                None
            }
        });
        let resting = cell_stack(core, cell.kind, cell.slot);
        // The slot the item card is showing keeps a light edge, Rust's
        // selected cell, so the card always says which stack it is about.
        let picked = resting.count > 0 && ui.pick == Some((cell.kind, cell.slot));
        let want = match takes {
            Some(true) => LINE_HOT,
            Some(false) if hot => TEXT_SHORT,
            _ if hot || source => LINE_HOT,
            _ if picked => super::LINE_PICK,
            _ => LINE,
        };
        if border.top != want {
            *border = BorderColor::all(want);
        }
        let active = cell.kind == CONT_SELF && cell.slot == net.sel as usize;
        let fill = if hot || source {
            CELL_HOVER
        } else if picked && !active {
            super::CELL_PICK
        } else {
            resting_fill(core, resting, active)
        };
        if bg.0 != fill {
            *bg = BackgroundColor(fill);
        }
    }

    // ---- press ----------------------------------------------------------
    if ui.drag.is_none() {
        let grab = if mouse.just_pressed(MouseButton::Right) {
            Some(Grab::Half)
        } else if mouse.just_pressed(MouseButton::Left) {
            Some(
                if keyboard.pressed(KeyCode::ControlLeft) || keyboard.pressed(KeyCode::ControlRight)
                {
                    Grab::One
                } else {
                    Grab::All
                },
            )
        } else {
            None
        };
        if let (Some(grab), Some(cell)) = (grab, over) {
            let stack = cell_stack(core, cell.kind, cell.slot);
            if stack.count == 0 && grab != Grab::Half && ui.pick.is_some() {
                // A click on an empty slot puts the card away.
                ui.pick = None;
                ui.dirty = true;
            }
            if stack.count > 0 {
                ui.drag = Some(Drag {
                    kind: cell.kind,
                    slot: cell.slot,
                    grab,
                    stack,
                });
                // Placed at the cursor here as well as by `ghost_follow`,
                // and that is not belt-and-braces: a spawn is deferred to
                // the end of the schedule, so a tile that waited to be
                // positioned would be drawn once at the window's top-left
                // corner before its first follow — a flash in the corner
                // every time a drag starts.
                let at = window
                    .single()
                    .ok()
                    .and_then(|w| crate::render::ui::cursor(w, &scale))
                    .map(|p| ghost_origin(p.x, p.y, SLOT_PX))
                    .unwrap_or((0.0, 0.0));
                let fallback = super::super::icons::Icons::default();
                let icons = icons.as_deref().unwrap_or(&fallback);
                spawn_ghost(&mut commands, core, icons, stack, grab, at);
            }
        }
        return;
    }

    // ---- release --------------------------------------------------------
    if mouse.pressed(MouseButton::Left) || mouse.pressed(MouseButton::Right) {
        return;
    }
    let drag = ui.drag.take().expect("checked above");
    for e in ghosts.iter() {
        commands.entity(e).despawn();
    }

    let hearth_at = hearth.as_ref().and_then(|h| h.0);
    let Some(target) = over else {
        let cursor = window
            .single()
            .ok()
            .and_then(|w| crate::render::ui::cursor(w, &scale));
        // Onto the hearth's column: feed it (Rust's drag into the cupboard).
        if let Some(at) = hearth_at.filter(|_| drag.kind == CONT_SELF) {
            if cursor.is_some_and(|p| inside_any(&feed_zones, p)) {
                feed_hearth(&mut ui, &net, at, drag.stack.item);
                return;
            }
        }
        // Released clear of every cell: Rust's drop. Between two cells is
        // not clear, so a slipped release does not throw a stack away.
        let clear = cursor.is_some_and(|p| clear_of_cells(&rects, p));
        if drag.kind == CONT_SELF && clear {
            let held = cell_stack(core, drag.kind, drag.slot).count;
            drop_item(&mut ui, &net, drag.slot, drag.grab.units(held));
        } else {
            ui.say("released over nothing - the item stayed put");
        }
        return;
    };

    // Right-press, released where it started: the **quick-move**, or the
    // use it has always been when nothing is open. Falls out of the move
    // refusing its own address rather than being a separate mode, exactly
    // as it did when `use` was the only thing it could mean.
    //
    // `Grab::Half` is the marker for "this was the right button" (the
    // press handler mints it), not a count — a quick-move measures its
    // own. Every branch of the decision is `ui::slots::quick_move`'s, so
    // this arm sends what it is handed and decides nothing.
    let table = open_table(core).is_some();
    if target.kind == drag.kind && target.slot == drag.slot {
        if drag.grab == Grab::Half {
            quick(
                &mut ui,
                &net,
                drag.kind,
                drag.slot,
                hearth_at,
                bite,
                time.elapsed_secs_f64(),
            );
        } else if ui.pick != Some((drag.kind, drag.slot)) {
            // A left click that did not drag: Rust's select. The item card
            // over the pack shows what was clicked (`info_card`).
            ui.pick = Some((drag.kind, drag.slot));
            ui.dirty = true;
        }
        return;
    }

    // A loot-only container says the crate's own sentence rather than this
    // side's generic one. `move_args` refuses the move too (its step 6),
    // so this is about the WORDS: `refusal_text` is the sim's table, so
    // the line a player reads is identical whether the panel caught it or
    // the shard did.
    if sim_core::inventory::deposit_refused(
        drag.kind,
        target.kind,
        cell_stack(core, drag.kind, drag.slot),
        cell_stack(core, target.kind, target.slot),
    ) {
        ui.say(refusal_text(REFUSE_M_NO_INPUT as u8));
        return;
    }
    // And a carcass's, the same refusal on a mob-tagged bag: a drop into
    // it, or a take onto an occupied slot that would swap the occupant in.
    if take_only_refused(
        take_only,
        drag.kind,
        target.kind,
        cell_stack(core, drag.kind, drag.slot),
        cell_stack(core, target.kind, target.slot),
    ) {
        let spoken = spoken_kind(core.cont_kind, core.cont_handle, core.bags.entries());
        ui.say(refusal_text_in(REFUSE_M_NO_INPUT as u8, spoken));
        return;
    }

    // A research table has an opinion about every drop, and the obvious
    // ones are said here rather than after a round trip: the wrong thing
    // for a slot, or any move at all while it runs. A drop INTO the item
    // slot carries one unit whatever the button — the slot holds one.
    let mut grab = drag.grab;
    if table && (drag.kind == CONT_BOX || target.kind == CONT_BOX) {
        let running = open_table_running(core);
        if target.kind == CONT_BOX && drag.kind != CONT_BOX {
            if let Some(why) = research_ui::table_drop_refusal(
                &core.research,
                running,
                target.slot,
                drag.stack.item,
            ) {
                ui.say(why);
                return;
            }
            grab = research_ui::table_grab(target.slot == TABLE_ITEM_SLOT, grab);
        } else if running {
            ui.say(refusal_text(REFUSE_M_BUSY as u8));
            return;
        }
    }

    // A camp fire's bands, said before the round trip and in words that
    // name the band the stack belongs in (`ui::oven::drop_refusal`).
    if let Some((arch, _)) = fire {
        if drag.kind == CONT_BOX || target.kind == CONT_BOX {
            let src = cell_stack(core, drag.kind, drag.slot);
            if let Some(why) = oven_ui::drop_refusal(
                &core.catalog,
                arch,
                drag.kind,
                drag.slot,
                target.kind,
                target.slot,
                src,
                cell_stack(core, target.kind, target.slot),
                grab.units(src.count),
            ) {
                ui.say(why);
                return;
            }
        }
    }

    let Some(args) = move_args(
        core.cont_handle,
        drag.kind,
        drag.slot,
        target.kind,
        target.slot,
        grab,
        &core.inv,
        core.open_slots(),
        &core.worn,
    ) else {
        // The refusals this side owns are all "the panel cannot address
        // that", and every one of them would otherwise cost a round trip and
        // a rolled-back prediction — see `ui::slots`.
        ui.say("that move cannot be addressed from here");
        return;
    };

    // The card follows a whole stack to where it went.
    if send_move(&mut ui, &net, args)
        && grab == Grab::All
        && ui.pick == Some((drag.kind, drag.slot))
    {
        ui.pick = Some((target.kind, target.slot));
        ui.dirty = true;
    }
}

/// The right-click on a slot, as one verb: a stack quick-moved across to
/// the open container (or out of it), a piece worn or taken off, or the
/// item used — and with the hearth open, a material fed to it. The drag's
/// right-press released where it started sends this, and so does the item
/// card's first action, so the card never offers a verb the gesture would
/// not do. Every branch of the decision is `ui::slots::quick_move`'s (and
/// the fire's and the table's own); this sends what it is handed.
/// Put the attachment in pack slot `slot` on the gun in hand.
/// The card's Repair: asked of the client's mirror first, in the shard's
/// order, so a press that would be refused says why instead of waiting on
/// the refusal (`skin_keys`' posture), then sent. The item's own cell
/// redraws whole when the sim agrees.
fn send_repair(ui: &mut Ui, net: &super::super::Net, slot: usize) {
    let core = &net.session.core;
    let stack = core.inv[slot];
    let mend = info::repair(&core.recipes, &core.catalog.row(stack.item as usize), stack);
    let why = match mend {
        info::Repair::Charge(cell) => info::charge_blocked(&core.inv, &core.catalog, cell),
        info::Repair::Quote { recipe, rows, n } => {
            let pos = core.predict.position();
            let best = sim_core::deploy::best_bench_in(
                core.deploys.entries(),
                &core.deploy_defs,
                pos[0],
                pos[2],
                sim_core::craft::STATION_RADIUS_M,
            );
            info::repair_blocked(
                &core.recipes,
                core.known(),
                best,
                &core.inv,
                &core.catalog,
                recipe,
                &rows[..n],
            )
        }
        info::Repair::Nothing | info::Repair::Never => {
            Some("there is nothing to repair on that".to_string())
        }
    };
    if let Some(why) = why {
        ui.say(why);
        return;
    }
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_repair_item(slot as u8, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => ui.say(format!(
                "{} {}",
                if matches!(mend, info::Repair::Charge(_)) {
                    "charging"
                } else {
                    "repairing"
                },
                research_ui::stack_label(&core.catalog, &core.research, stack)
            )),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("the repair would not encode ({e:?})")),
    }
}

fn send_attach(ui: &mut Ui, net: &super::super::Net, slot: usize) {
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_attach(slot as u8, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => ui.say("attached"),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("the attach would not encode ({e:?})")),
    }
}

fn quick(
    ui: &mut Ui,
    net: &super::super::Net,
    kind: u8,
    slot: usize,
    hearth_at: Option<(u16, u16, u8)>,
    bite: Option<ResMut<super::super::verbs::Bite>>,
    now: f64,
) {
    let core = &net.session.core;
    let stack = cell_stack(core, kind, slot);
    // An attachment the gun in hand takes goes on it, with no container
    // open to move it into (Rust's drag onto the gun's mod slot).
    if kind == CONT_SELF && !looting(core.cont_kind) && core.attachable(stack.item).is_some() {
        send_attach(ui, net, slot);
        return;
    }
    // A material right-clicked with the hearth open goes into it, the
    // way a right-click moves a stack into an open box.
    if let Some(at) = hearth_at.filter(|_| kind == CONT_SELF) {
        let known = super::hearth::known_rows(core, at);
        if known.is_some_and(|r| crate::ui::hearth::takes(r, stack.item)) {
            feed_hearth(ui, net, at, stack.item);
            return;
        }
    }
    // The plain container's plan is the whole stack, the first move and
    // every one after it (`quick_move_stack`); a fire's and a table's stay
    // one move, by their own rules.
    let mut moves = Vec::new();
    let mut spread = false;
    let quick = if let Some(arch) = open_converter(core).filter(|_| kind == CONT_SELF) {
        // A load for a furnace or a recycler goes over its slots, which all
        // work at once, and leaves room for what they make.
        let (q, over) = oven_ui::converter_quick_move(
            arch,
            core.cont_handle,
            slot,
            &core.catalog,
            &core.inv,
            core.open_slots(),
            &core.worn,
            &mut moves,
        );
        spread = over;
        q
    } else if let Some((arch, l)) = open_fire(core) {
        oven_ui::fire_quick_move(
            core.cont_handle,
            arch,
            l,
            kind,
            slot,
            &core.catalog,
            &core.inv,
            &core.cont,
            &core.worn,
        )
    } else if super::turret::open_turret(core).is_some() {
        super::turret::quick_move(
            core.cont_handle,
            kind,
            slot,
            &core.catalog,
            &core.inv,
            &core.cont,
            &core.worn,
        )
    } else if open_table(core).is_some() {
        research_ui::table_quick_move(
            core.cont_handle,
            open_table_running(core),
            kind,
            slot,
            &core.catalog,
            &core.research,
            &core.inv,
            &core.cont,
            &core.worn,
        )
    } else if is_own(kind)
        && take_only_refused(
            take_only_bag(core.cont_kind, core.cont_handle, core.bags.entries()),
            kind,
            CONT_BAG,
            stack,
            ItemStack::default(),
        )
    {
        // A right-click from the pack (or the body) aims at the open bag,
        // and a carcass, a body or a crate takes nothing.
        let spoken = spoken_kind(core.cont_kind, core.cont_handle, core.bags.entries());
        Quick::Refused(refusal_text_in(REFUSE_M_NO_INPUT as u8, spoken))
    } else {
        let (mut inv, mut cont, mut worn) = (core.inv, core.cont, core.worn);
        quick_move_stack(
            core.cont_kind,
            core.cont_handle,
            kind,
            slot,
            &core.catalog,
            &mut inv,
            &mut cont[..core.open_width()],
            &mut worn,
            &mut moves,
        )
    };
    match quick {
        Quick::Send(args) if moves.is_empty() => {
            send_move(ui, net, args);
        }
        Quick::Send(_) => {
            // Stop at a full lane: what went is a prefix of the plan, which
            // the sim can play as it stands, and the refusal stays on the
            // status line rather than being cleared by a later move that
            // did go.
            let n = moves.len();
            let went = moves.into_iter().all(|args| send_move(ui, net, args));
            if went && spread && n > 1 {
                ui.say(format!("spread over {n} slots - they all work at once"));
            }
        }
        Quick::Use(slot) => use_item(ui, net, bite, now, slot),
        Quick::Refused(why) => ui.say(why),
    }
}

/// `1`-`6` over a slot sends its stack to that belt slot
/// (`ui::slots::to_belt`). The hotbar's own binds: with this page up they
/// select nothing (`input::gather` stands down).
pub fn belt_keys(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    binds: Res<super::super::binds::Binds>,
    chat: Option<Res<super::super::chat::Chat>>,
    cells: Query<(&SlotCell, &Interaction)>,
) {
    if ui.panel != Panel::Inventory || ui.drag.is_some() || chat.is_some_and(|c| c.open()) {
        return;
    }
    let Some(belt) = super::super::binds::HOTBAR
        .iter()
        .position(|&a| binds.just_pressed(a, &keyboard, &mouse))
    else {
        return;
    };
    let Some(cell) = cells
        .iter()
        .find(|(_, i)| !matches!(i, Interaction::None))
        .map(|(c, _)| *c)
    else {
        return;
    };
    let core = &net.session.core;
    match crate::ui::slots::to_belt(
        core.cont_handle,
        take_only_bag(core.cont_kind, core.cont_handle, core.bags.entries()),
        cell.kind,
        cell.slot,
        belt,
        &core.catalog,
        &core.inv,
        &core.cont,
        &core.worn,
    ) {
        Some(Quick::Send(args)) => {
            // The card follows its stack, as a drag's does.
            if send_move(&mut ui, &net, args) && ui.pick == Some((cell.kind, cell.slot)) {
                ui.pick = Some((CONT_SELF, belt));
                ui.dirty = true;
            }
        }
        Some(Quick::Refused(why)) => ui.say(why),
        _ => {}
    }
}

/// Hover-loot (NOW §0p2 4c): hold Shift with a container open and sweep the
/// pointer over its cells, and each stack passed over comes across whole.
/// What fires and where it goes is `ui::slots::Sweep`'s; this reads the key
/// and the pointer and sends what it is handed.
///
/// **Armed by a press made with the panel up**, never by a Shift already
/// down: Shift is sprint, and a player who runs up to a box and opens it
/// still holding it has not asked for a sweep. Releasing it, a drag (or
/// any mouse press), the panel closing or the container changing ends the
/// hold, and only a fresh press re-arms it. A drag in particular ends it
/// rather than pausing it: its move is not in the sweep's copy, and a
/// paused hold would wake on the drop and fire the cell the stack was just
/// dropped on, planned against a copy that never saw the drop.
pub fn hover_loot(
    mut ui: ResMut<Ui>,
    net: NonSend<super::super::Net>,
    keyboard: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    cells: Query<(&SlotCell, &Interaction)>,
    mut sweep: Local<Option<Sweep>>,
    mut armed: Local<bool>,
) {
    let core = &net.session.core;
    let open = (core.cont_kind, core.cont_handle);
    let shift = [KeyCode::ShiftLeft, KeyCode::ShiftRight];
    // The plain container only: a fire's bands and a table's two slots have
    // their own right-click rules (`ui::oven`, `ui::research`), and a sweep
    // is that right-click.
    let plain = ui.panel == Panel::Inventory
        && looting(core.cont_kind)
        && open_fire(core).is_none()
        && open_table(core).is_none();
    if !plain {
        // The copy goes with the panel, so an answer the lane never
        // delivered cannot pin a stale one past the next open.
        *armed = false;
        *sweep = None;
        return;
    }
    if !keyboard.any_pressed(shift)
        || ui.drag.is_some()
        || mouse.pressed(MouseButton::Left)
        || mouse.pressed(MouseButton::Right)
        || (*armed && sweep.as_ref().is_some_and(|s| s.open() != open))
    {
        *armed = false;
        return;
    }
    if !*armed {
        if !keyboard.any_just_pressed(shift) {
            return;
        }
        *armed = true;
        *sweep = Some(Sweep::arm(
            sweep.take(),
            core.cont_kind,
            core.cont_handle,
            core.move_seq,
            &core.inv,
            &core.cont,
            &core.worn,
        ));
    }
    let Some(s) = sweep.as_mut() else {
        return;
    };
    s.refresh(core.move_seq, &core.inv, &core.cont, &core.worn);
    let Some((cell, _)) = cells.iter().find(|(_, i)| !matches!(i, Interaction::None)) else {
        return;
    };
    if let Some(why) = s.over(cell.kind, cell.slot, &core.catalog, |args| {
        send_move(&mut ui, &net, args)
    }) {
        ui.say(why);
    }
}

/// Feed the open hearth with what was dragged onto it. A feed puts in up
/// to 500 of every upkeep material, not just this stack, and says so; a
/// stack the hearth does not take is refused here when the crew's stock
/// ack names its materials.
fn feed_hearth(ui: &mut Ui, net: &super::super::Net, at: (u16, u16, u8), item: u16) {
    let core = &net.session.core;
    if let Some(rows) = super::hearth::known_rows(core, at) {
        if !crate::ui::hearth::takes(rows, item) {
            let names: Vec<String> = rows
                .iter()
                .map(|&(i, _, _)| item_label(&core.catalog, i).to_lowercase())
                .collect();
            ui.say(format!("the hearth only takes {}", names.join(", ")));
            return;
        }
    }
    super::hearth::feed(
        ui,
        net,
        at,
        "fed the hearth up to 500 of each material you carry",
    );
}

/// Whether `cursor` (logical px) is inside any of these nodes.
fn inside_any<F: bevy::ecs::query::QueryFilter>(
    rects: &Query<(&ComputedNode, &UiGlobalTransform), F>,
    cursor: Vec2,
) -> bool {
    rects.iter().any(|(node, at)| {
        let k = node.inverse_scale_factor();
        let centre = at.translation * k;
        let half = node.size() * k * 0.5;
        (cursor - centre).abs().cmple(half).all()
    })
}

/// How far outside the cells' bounding box a release must land to drop,
/// logical px.
const DROP_CLEAR_PX: f32 = 24.0;

/// Whether `cursor` (logical px) is outside the box around every slot cell,
/// by [`DROP_CLEAR_PX`].
fn clear_of_cells(
    rects: &Query<(&ComputedNode, &UiGlobalTransform), With<SlotCell>>,
    cursor: Vec2,
) -> bool {
    let mut lo = Vec2::splat(f32::MAX);
    let mut hi = Vec2::splat(f32::MIN);
    for (node, at) in rects.iter() {
        // Layout is in physical px; the cursor is logical.
        let k = node.inverse_scale_factor();
        let centre = at.translation * k;
        let half = node.size() * k * 0.5;
        lo = lo.min(centre - half);
        hi = hi.max(centre + half);
    }
    if lo.x > hi.x {
        return false;
    }
    let pad = Vec2::splat(DROP_CLEAR_PX);
    let (lo, hi) = (lo - pad, hi + pad);
    cursor.x < lo.x || cursor.x > hi.x || cursor.y < lo.y || cursor.y > hi.y
}

/// Drop `count` of inventory `slot` at your feet (`ACT_DROP`). Whether it
/// lands is the sim's; the inventory redraws when it does.
fn drop_item(ui: &mut Ui, net: &super::super::Net, slot: usize, count: u16) {
    let (Ok(slot), true) = (u8::try_from(slot), count > 0) else {
        return;
    };
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_drop(slot, count, &mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => {
                ui.say("dropped");
                ui.sound = Some(crate::sound::Cue::ItemDrop);
            }
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("the drop would not encode ({e:?})")),
    }
}

/// Put a validated move on the wire. **One call site for `MoveArgs::encode`
/// in this file**, shared by the drag and the quick-move, which is the same
/// reason `MoveArgs` exists at all: the argument order is written down once
/// (in `ui::slots`) and a second marshalling path here would be a second
/// place to transpose two `u8`s. `true` when the move is on the lane; a
/// refusal (a full lane, a watcher's seat) is said and is `false`.
fn send_move(ui: &mut Ui, net: &super::super::Net, args: crate::ui::slots::MoveArgs) -> bool {
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match args.encode(&mut buf) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => {
                ui.status.clear();
                // Heard on the press, not the server's answer: the hand
                // set it down, and a refusal is `Cue::Refused` after it.
                ui.sound = Some(crate::sound::Cue::ItemMove);
                return true;
            }
            Err(e) => ui.say(e.to_string()),
        },
        // An encoder refusal is a client bug, not a player one, and it is
        // reported rather than swallowed: a bad action frame ends the reader
        // task server-side, so refusing to encode keeps the bug local to the
        // panel instead of arriving as a disconnect.
        Err(e) => ui.say(format!("the move would not encode ({e:?})")),
    }
    false
}

/// Use an inventory slot: read it if it is a blueprint (`ACT_RESEARCH`,
/// research table v1), eat it otherwise (`ACT_CONSUME`). Which one is
/// `ui::research::use_as`'s call; whether it does anything is the sim's.
fn use_item(
    ui: &mut Ui,
    net: &super::super::Net,
    bite: Option<ResMut<super::super::verbs::Bite>>,
    now: f64,
    slot: usize,
) {
    let Ok(slot) = u8::try_from(slot) else {
        return;
    };
    let core = &net.session.core;
    let stack = core.inv.get(slot as usize).copied().unwrap_or_default();
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    let encoded = match research_ui::use_as(&core.research, stack) {
        UseAs::Read => protocol::encode_action_research(slot, &mut buf),
        UseAs::Consume => {
            // A bandage is held and wrapped on (Rust's `MedicalTool`), not
            // used out of the pack.
            // Nor is a plane called by a stray click on a slot.
            let signal =
                crate::ui::hold::held(&core.catalog, stack) == crate::ui::hold::Held::Signal;
            if signal || core.catalog.row(stack.item as usize).use_ticks > 0 {
                ui.say("hold it in your hand and left click to use it".to_string());
                return;
            }
            // Inside the last bite's second: not sent (`verbs::Bite`).
            if let Some(mut b) = bite {
                if !b.take(now) {
                    return;
                }
            }
            protocol::encode_action_consume(slot, &mut buf)
        }
    };
    match encoded {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => ui.status.clear(),
            Err(e) => ui.say(e.to_string()),
        },
        Err(e) => ui.say(format!("that cannot be used ({e:?})")),
    }
}

/// The thing in your hand: **a cell, under the cursor**.
///
/// It was a text pill reading `Wood x8`, hung off the pointer's lower right.
/// Two things were wrong with that and only one is cosmetic. The pill did
/// not look like the thing it came out of — every reference frame this panel
/// is measured against carries the item's own picture on the cursor, which
/// is what makes a drag legible at a glance across two grids. And an
/// *offset* payload is aimed by parallax: the cell the drop addresses is the
/// one under the pointer, and drawing the cargo somewhere else asks the
/// player to hold that correction in their head for the length of the drag.
///
/// So the ghost is a copy of the source cell — same edge, same fill, same
/// icon, same badge — sitting centred on the pointer, with the name captioned
/// under it because a silhouette is a picture of a category and the name is
/// the identity. `units` on the badge, not `stack.count`: a right-drag takes
/// half, and the tile must say what will land rather than what was there.
fn spawn_ghost(
    commands: &mut Commands,
    core: &ClientCore,
    icons: &Icons,
    stack: ItemStack,
    grab: Grab,
    at: (f32, f32),
) {
    let units = grab.units(stack.count);
    // The caption is the stack's whole name ("Revolver Blueprint"); the
    // picture is the thing it teaches, as the cell it came out of drew it.
    let name = research_ui::stack_label(&core.catalog, &core.research, stack);
    let art = research_ui::icon_name(&core.catalog, &core.research, stack);
    commands
        .spawn((
            GhostRoot,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(at.0),
                top: Val::Px(at.1),
                width: Val::Px(SLOT_PX),
                height: Val::Px(SLOT_PX),
                padding: UiRect::all(Val::Px(3.0)),
                border: UiRect::all(Val::Px(1.0)),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::SpaceBetween,
                ..default()
            },
            BackgroundColor(CELL_HOVER),
            BorderColor::all(LINE_HOT),
            // The thing in your hand must never eat a pointer event — it is
            // under the cursor by definition, so a pickable ghost would be
            // the only thing the drag could ever release onto. Every node of
            // it, not just this one: `Pickable` is per-entity, so a picked
            // child would swallow the drop the root was written to let past.
            Pickable::IGNORE,
            GlobalZIndex(50),
        ))
        .with_children(|g| {
            match icons.look(
                &art,
                stack.skin,
                crate::ui::skins::tint_of(&core.skins, stack.skin),
            ) {
                Some((image, color)) => g.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(4.0),
                        top: Val::Px(4.0),
                        width: Val::Px(SLOT_PX - 10.0),
                        height: Val::Px(SLOT_PX - 10.0),
                        ..default()
                    },
                    // The skin's look, as the cell it came out of wears it.
                    ImageNode {
                        image,
                        color,
                        ..default()
                    },
                    Pickable::IGNORE,
                )),
                // No icon baked: the abbreviated word the cell falls back to,
                // so the ghost and the cell it came out of never disagree
                // about what an item looks like.
                None => g.spawn((
                    Text::new(cell_abbrev(&name, CELL_LINE_CHARS)),
                    font_bold(10.0),
                    TextColor(TEXT),
                    Pickable::IGNORE,
                )),
            };
            if let Some(badge) = count_badge(units) {
                g.spawn(count_node(badge));
            }
            // The ghost is a copy of the source cell, and the pip is part of
            // the copy: an item carrying condition never stacks (content rule
            // V7), so `units` is the whole of it and the bar on the cursor is
            // the bar that will land.
            pip(g, stack, core);
            // Hung off the tile rather than laid out under it: an in-flow
            // caption would be as wide as the name and would recentre the
            // tile it is captioning, which is the one thing this ghost's
            // position is not allowed to depend on.
            g.spawn((
                Text::new(name),
                font(11.0),
                TextColor(TEXT_DIM),
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(SLOT_PX),
                    ..default()
                },
                Pickable::IGNORE,
            ));
        });
}

/// Keep the ghost centred on the cursor. The arithmetic is
/// [`ghost_origin`]'s, which is where the reason lives.
pub fn ghost_follow(
    window: Query<&Window, With<PrimaryWindow>>,
    scale: Res<UiScale>,
    mut ghosts: Query<&mut Node, With<GhostRoot>>,
) {
    let Ok(window) = window.single() else {
        return;
    };
    let Some(p) = crate::render::ui::cursor(window, &scale) else {
        return;
    };
    let (x, y) = ghost_origin(p.x, p.y, SLOT_PX);
    for mut node in ghosts.iter_mut() {
        crate::render::ui::place(&mut node, Val::Px(x), Val::Px(y));
    }
}

/// Turn the sim's last move refusal into the status line. Read once per
/// change: `last_move_refused` is a latch, not a queue. `open` is the open
/// converter's archetype: every converter refuses with `REFUSE_M_OVEN`, and
/// the fire's sentence on a recycler names the wrong machine. `cont_kind`
/// is what is open, for the same reason: a carcass and a crate both refuse
/// a deposit with `REFUSE_M_NO_INPUT` (`refusal_text_in`).
pub fn note_refusal(ui: &mut Ui, reason: u8, open: Option<u8>, cont_kind: u8) {
    if reason > 0 && reason as u32 <= REFUSE_M_MAX {
        match open {
            Some(arch) if reason as u32 == sim_core::inventory::REFUSE_M_OVEN => {
                ui.say(oven_ui::oven_refusal(arch))
            }
            _ => ui.say(refusal_text_in(reason, cont_kind)),
        }
    }
}
