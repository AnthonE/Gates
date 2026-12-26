//! The two radial menus: the plan's shape wheel and the hammer's action
//! wheel.
//!
//! Each is held open on right-click by the item that owns it
//! (`crate::ui::hold`); the shape wheel releases to keep whatever it was
//! last over, the hammer's releases to FIRE it. The geometry is
//! [`crate::ui::build`]'s and the picking is
//! [`crate::ui::build::pick`] / [`crate::ui::hammer::pick`] — **not**
//! Bevy's node hit-testing, and that is the design rather than an accident:
//!
//! - a wedge is not a rectangle, so node picking would need one collider per
//!   segment and would still be wrong at the corners;
//! - the angle arithmetic is the part that can be subtly wrong (off by half
//!   a segment, or clockwise where the labels are anticlockwise), and it is
//!   only testable if a test can call it without a window;
//! - the labels then become pure decoration, and decoration cannot disagree
//!   with the selection, because it is not what is asked.
//!
//! So the ring nodes are drawn from `segment_angle` and the pointer is
//! resolved by `pick`, and `crates/client/tests/ui.rs` drives both.
//!
//! ## What choosing does, and what it does not do yet
//!
//! It latches the piece. It does **not** place one: the native client has no
//! build ghost — nothing draws the cell you are aiming at, nothing colours
//! it by whether the sim would accept it — and placing a piece the player
//! cannot see the destination of spends materials on a guess. Selection and
//! placement are two slices and this is the first; `NOW.md` carries the
//! second, which is where `encode_action_place`'s cell, level and location
//! arguments get their aiming.
//!
//! The latch is visible: the HUD draws the chosen piece, so the wheel's
//! effect is on screen rather than in a field nothing reads.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use client_core::core::ClientCore;

use super::{font, font_bold, ring, Panel, Ui, BADGE, TEXT_DIM, TEXT_SHORT};
use crate::render::icons::Icons;
use crate::ui::arc::thousands;
use crate::ui::build::{
    affordable, costs, material_label, row_for, segment_angle, shape_blurb, shape_icon,
    shape_label, Cost, Rings, PLACE_MATERIAL, SHAPES,
};
use crate::ui::craft::item_label;
use crate::ui::hammer;

/// The wheel's live wedge ink, on a glyph, a centre icon and the chosen wedge
/// alike: our green (`ui::MARK`), where the reference build wheel is red.
const WHEEL_INK: Color = crate::render::ui::MARK;

/// The centre readout's icon, px: the reference draws the chosen piece large
/// over its name, about a quarter of the centre across.
const READOUT_ICON: f32 = 72.0;

/// Follow the pointer over whichever wheel is up.
///
/// The shape wheel **latches** what it is over — the reference's own feel:
/// the centre readout updates as the thumb sweeps, so the price is visible
/// *before* the commitment, and releasing is just letting go. The hammer's
/// wheel latches nothing: its verbs fire on release (`panels::keys` reads
/// the hover this system last wrote), and a latched "demolish" would be an
/// armed verb living in a field nothing shows.
pub fn track(mut ui: ResMut<Ui>, window: Query<&Window, With<PrimaryWindow>>, scale: Res<UiScale>) {
    if ui.panel != Panel::Wheel && ui.panel != Panel::Hammer {
        if ui.hover.is_some() {
            ui.hover = None;
        }
        return;
    }
    let Ok(window) = window.single() else { return };
    let Some(p) = crate::render::ui::cursor(window, &scale) else {
        return;
    };
    let cx = window.width() / scale.0 * 0.5;
    let cy = window.height() / scale.0 * 0.5;
    // Bevy's UI y grows downward; `pick` is written in the orientation the
    // trigonometry is readable in, so the flip happens here, once.
    let (dx, dy) = (p.x - cx, -(p.y - cy));
    let hover = match ui.panel {
        Panel::Wheel => crate::ui::build::pick(dx, dy, Rings::default()),
        _ => crate::ui::hammer::pick(dx, dy, Rings::default()),
    };

    if hover == ui.hover {
        return;
    }
    ui.hover = hover;
    if ui.panel == Panel::Wheel {
        if let Some(i) = hover {
            ui.shape = i;
        }
    }
    ui.dirty = true;
}

/// Draw the wheel.
///
/// **The shape is the reference's, since 2026-08-07.** It was a flat dark
/// disc with rounded label boxes floating on it — the operator's word was
/// *"worse than even avg programmer art"*, and the diagnosis is structural
/// rather than a colour: `building.jpeg` is a **cream annulus cut into
/// wedges** with a line-art glyph in each and the world showing through the
/// middle, and no arrangement of rectangles is that. The annulus is now a
/// baked texture ([`super::ring`]) and the labels are icons.
pub fn build_screen(commands: &mut Commands, ui: &Ui, core: &ClientCore, icons: &Icons) {
    let rings = Rings::default();
    let shape = SHAPES[ui.shape.min(SHAPES.len() - 1)];
    let material = PLACE_MATERIAL;
    let row = row_for(&core.piece_defs, shape, material);

    commands
        .spawn((
            super::PanelRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            // Barely there. The reference dims the world a little and blurs
            // it; we have no blur, and a heavy scrim in its place would hide
            // the base you are aiming the piece at.
            BackgroundColor(Color::srgba(0.055, 0.047, 0.039, 0.30)),
        ))
        .with_children(|root| {
            // The wheel box: centred by half-percent offsets and negative
            // margins, so every child can be placed in its local pixels.
            // **No background** — the middle is the world, as it is in the
            // reference, and the dark plate that used to sit here is what
            // made the whole thing read as a dialog box.
            root.spawn(Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(50.0),
                top: Val::Percent(50.0),
                margin: UiRect {
                    left: Val::Px(-rings.rim),
                    top: Val::Px(-rings.rim),
                    ..default()
                },
                width: Val::Px(rings.rim * 2.0),
                height: Val::Px(rings.rim * 2.0),
                ..default()
            })
            .with_children(|box_| {
                // The annulus, then the two chosen wedges over it. Three
                // draws for a shape Bevy UI cannot express in nodes.
                plate(box_, rings, ring::BASE);
                plate(
                    box_,
                    rings,
                    ring::SHAPE_HI[ui.shape.min(SHAPES.len() - 1)].clone(),
                );

                // The readout sits in the dead centre, over the world — on a
                // soft disc rather than bare.
                //
                // **This is not the old dialog plate coming back.** That was
                // opaque and covered the whole wheel, which is what made it
                // read as a box; this is the dead zone only, at 0.45, and it
                // exists because the reference *blurs* the world behind its
                // centre and we have no blur. Measured the hard way: the
                // first cut had the sea horizon running straight through the
                // word "Foundation".
                box_.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(rings.rim - rings.dead),
                        top: Val::Px(rings.rim - rings.dead),
                        width: Val::Px(rings.dead * 2.0),
                        height: Val::Px(rings.dead * 2.0),
                        padding: UiRect::all(Val::Px(10.0)),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        row_gap: Val::Px(2.0),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.04, 0.036, 0.032, 0.72)),
                    Pickable::IGNORE,
                ))
                .with_children(|c| readout(c, ui, core, shape, material, row, icons));

                for (i, s) in SHAPES.iter().enumerate() {
                    let on = i == ui.shape;
                    let live = row_for(&core.piece_defs, *s, material).is_some();
                    glyph(
                        box_,
                        rings,
                        (rings.dead + rings.rim) * 0.5,
                        segment_angle(i, SHAPES.len()),
                        42.0,
                        icons.shape(shape_icon(*s)),
                        shape_label(*s),
                        on,
                        live,
                    );
                }
            });

            // **Clear of the hotbar.** At 40 px this ran straight through the
            // cells behind it — the hotbar sits at `bottom: 18` and is 46 px
            // tall plus its 2 px border, so anything under 68 collides. 76
            // leaves a hair of gap. Found by looking at a frame, which is the
            // only thing that finds this class of defect.
            root.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    bottom: Val::Px(76.0),
                    width: Val::Percent(100.0),
                    justify_content: JustifyContent::Center,
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .with_children(|b| {
                b.spawn((
                    Text::new(
                        "the ring picks the shape   -   let go to keep it   \
                         -   left click places it",
                    ),
                    // Over the bare world, where the pages have a scrim.
                    font_bold(12.0),
                    TextColor(super::TEXT),
                    crate::render::ui::TEXT_SHADOW,
                ));
            });
        });
}

/// Draw the hammer's wheel — the second radial (`NOW.md` §0p2 item 1).
///
/// The same annulus as the shape wheel, a wedge a verb (`ui::hammer::VERBS`),
/// and one deliberate difference the drawing makes visible: **the highlight
/// is only up while a segment is hovered**, because the highlight is the
/// answer to "what will the release do" and this wheel fires on release
/// rather than latching. No wedge lit, nothing fires.
///
/// The wedges carry icons (`ui::hammer::verb_icon`), as the shape wheel's
/// do. They were text until 2026-08-09 — `glyph`'s label fallback, which is
/// still the path when a stem has no file — and four words in four wedges is
/// the reading, not scanning, defect `render::icons` was written about.
pub fn build_hammer_screen(
    commands: &mut Commands,
    ui: &Ui,
    core: &ClientCore,
    near: Option<&crate::ui::structure::Target>,
    icons: &Icons,
) {
    let rings = Rings::default();
    // The row the aimed piece becomes in `material`.
    let row_to = |material| {
        near.and_then(|t| hammer::upgrade_row(t, &core.piece_defs, core.piece_defs_have, material))
    };

    commands
        .spawn((
            super::PanelRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                ..default()
            },
            // The shape wheel's scrim, for the shape wheel's reason: the
            // structure this wheel acts on has to stay visible under it.
            BackgroundColor(Color::srgba(0.055, 0.047, 0.039, 0.30)),
        ))
        .with_children(|root| {
            root.spawn(Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(50.0),
                top: Val::Percent(50.0),
                margin: UiRect {
                    left: Val::Px(-rings.rim),
                    top: Val::Px(-rings.rim),
                    ..default()
                },
                width: Val::Px(rings.rim * 2.0),
                height: Val::Px(rings.rim * 2.0),
                ..default()
            })
            .with_children(|box_| {
                plate(box_, rings, ring::HAMMER_BASE);
                if let Some(i) = ui.hover {
                    let i = i.min(hammer::VERBS.len() - 1);
                    plate(box_, rings, ring::HAMMER_HI[i].clone());
                }

                // The centre readout: the verb the release would fire, or
                // what to do when none is chosen. Same soft disc as the
                // shape wheel's, same reason (no blur to sit on).
                box_.spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(rings.rim - rings.dead),
                        top: Val::Px(rings.rim - rings.dead),
                        width: Val::Px(rings.dead * 2.0),
                        height: Val::Px(rings.dead * 2.0),
                        padding: UiRect::all(Val::Px(10.0)),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        row_gap: Val::Px(2.0),
                        border_radius: BorderRadius::MAX,
                        ..default()
                    },
                    BackgroundColor(Color::srgba(0.04, 0.036, 0.032, 0.72)),
                    Pickable::IGNORE,
                ))
                .with_children(|c| {
                    // Clamped once: the readout's words and its glyph have to
                    // name the same verb, and two copies of the same bound is
                    // how they would come to disagree.
                    let verb = ui
                        .hover
                        .map(|i| hammer::VERBS[i.min(hammer::VERBS.len() - 1)]);
                    let action =
                        verb.map(|v| hammer::act(v, near, &core.piece_defs, core.piece_defs_have));
                    // The grade the wedge upgrades to, and the look
                    // `Q` and `E` have picked for it (`hammer::GradeSkin`).
                    let grade = match action {
                        Some(hammer::Act::Upgrade { material, .. }) => Some((
                            material,
                            ui.grade_skin[material as usize % ui.grade_skin.len()],
                        )),
                        _ => None,
                    };
                    let name = match grade {
                        Some((m, pick)) => format!("Upgrade to {}", hammer::skin_name(m, pick)),
                        None => verb.map(hammer::label).unwrap_or("Hammer").to_string(),
                    };
                    // The chosen verb's own glyph over its name, the way the
                    // shape wheel's `readout` puts the piece's over its. Only
                    // while a wedge is hovered: with nothing chosen there is
                    // no verb to draw, and the ring behind is already showing
                    // every verb.
                    if let Some(image) = verb.and_then(|v| icons.verb(hammer::verb_icon(v))) {
                        c.spawn((
                            Node {
                                width: Val::Px(34.0),
                                height: Val::Px(34.0),
                                ..default()
                            },
                            ImageNode {
                                image,
                                color: WHEEL_INK,
                                ..default()
                            },
                            Pickable::IGNORE,
                        ));
                    }
                    // The title, between the reference's `Q` and `E` chips
                    // when the grade has looks to pick from.
                    let skins = grade.is_some_and(|(m, _)| !hammer::grade_skins(m).is_empty());
                    c.spawn((
                        Node {
                            flex_direction: FlexDirection::Row,
                            align_items: AlignItems::Center,
                            column_gap: Val::Px(6.0),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ))
                    .with_children(|row| {
                        if skins {
                            key_chip(row, "\u{2039} Q");
                        }
                        row.spawn((
                            Text::new(name),
                            font_bold(17.0),
                            TextColor(Color::srgb(0.99, 0.98, 0.96)),
                            Pickable::IGNORE,
                        ));
                        if skins {
                            key_chip(row, "E \u{203a}");
                        }
                    });
                    c.spawn((
                        Text::new(hammer::target_name(
                            near,
                            &core.piece_defs,
                            core.piece_defs_have,
                            &core.deploy_defs,
                            core.deploy_defs_have,
                            &core.catalog,
                        )),
                        font_bold(12.0),
                        TextColor(BADGE),
                        Pickable::IGNORE,
                    ));
                    // The repair's bill (wire v102), the rows
                    // `build::repair` takes for the hp last reported — a
                    // floor, since decay drains hp unannounced
                    // (`hammer::repair_line`). `None` until the hp, the row
                    // and the percent are all known.
                    let repair = match action {
                        Some(hammer::Act::Repair { .. }) => near.and_then(|t| {
                            hammer::repair_rows(
                                t,
                                &core.piece_defs,
                                core.piece_defs_have,
                                &core.deploy_defs,
                                core.deploy_defs_have,
                                &core.inv,
                            )
                        }),
                        _ => None,
                    };
                    let line = match action {
                        Some(hammer::Act::Say(why)) => why.to_string(),
                        Some(hammer::Act::Upgrade { material, .. }) => {
                            hammer::grade_blurb(material).into()
                        }
                        Some(hammer::Act::Repair { .. }) => {
                            hammer::repair_line(near, repair.map(|(_, n)| n))
                        }
                        _ => verb.map(hammer::blurb).unwrap_or("sweep to a verb").into(),
                    };
                    c.spawn((
                        Node {
                            max_width: Val::Px(150.0),
                            ..default()
                        },
                        Text::new(line),
                        font(11.0),
                        TextColor(TEXT_DIM),
                        Pickable::IGNORE,
                    ));
                    // A picked skin is the client's alone until pieces carry
                    // one (`hammer::GradeSkin`), and the wheel says so rather
                    // than let a player pay for a look that does not land.
                    if let Some((m, _)) = grade.filter(|(_, pick)| *pick != 0) {
                        c.spawn((
                            Node {
                                max_width: Val::Px(170.0),
                                ..default()
                            },
                            Text::new(format!(
                                "preview only: skins are not live yet, \
                                 this builds plain {}",
                                crate::ui::build::material_label(m)
                            )),
                            font(10.0),
                            TextColor(BADGE),
                            TextLayout::new_with_justify(Justify::Center),
                            Pickable::IGNORE,
                        ));
                    }
                    if let Some(row) = grade.and_then(|(m, _)| row_to(m)) {
                        let (lines, n) = costs(&core.piece_defs, row, &core.inv);
                        cost_lines(c, core, &lines[..n]);
                    }
                    if let Some((lines, n)) = repair {
                        cost_lines(c, core, &lines[..n]);
                    }
                });

                for (i, v) in hammer::VERBS.iter().enumerate() {
                    glyph(
                        box_,
                        rings,
                        (rings.dead + rings.rim) * 0.5,
                        segment_angle(i, hammer::VERBS.len()),
                        38.0,
                        icons.verb(hammer::verb_icon(*v)),
                        hammer::label(*v),
                        ui.hover == Some(i),
                        // A grade you cannot pay for is dim too, and still
                        // fires: the refusal says what is short.
                        match hammer::act(*v, near, &core.piece_defs, core.piece_defs_have) {
                            hammer::Act::Say(_) => false,
                            hammer::Act::Upgrade { material, .. } => row_to(material)
                                .is_some_and(|row| affordable(&core.piece_defs, row, &core.inv)),
                            _ => true,
                        },
                    );
                }
            });

            // The hint line, at the shape wheel's own hotbar clearance.
            root.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    bottom: Val::Px(76.0),
                    width: Val::Percent(100.0),
                    justify_content: JustifyContent::Center,
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .with_children(|b| {
                b.spawn((
                    Text::new(
                        "the ring picks the verb   -   release fires it   \
                         -   Q / E pick the upgrade's skin   \
                         -   let go over the centre to cancel",
                    ),
                    // Over the bare world, where the pages have a scrim.
                    font_bold(12.0),
                    TextColor(super::TEXT),
                    crate::render::ui::TEXT_SHADOW,
                ));
            });
        });
}

/// A key's chip beside the hammer's title: our green, dark ink, the way the
/// reference sets its `Q` and `E`.
fn key_chip(parent: &mut ChildSpawnerCommands, key: &str) {
    parent
        .spawn((
            Node {
                padding: UiRect::axes(Val::Px(5.0), Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(WHEEL_INK),
            Pickable::IGNORE,
        ))
        .with_children(|chip| {
            chip.spawn((
                Text::new(key.to_string()),
                font_bold(11.0),
                TextColor(crate::render::ui::GO_INK),
                Pickable::IGNORE,
            ));
        });
}

/// One full-size ring texture, laid over the wheel box. The textures span
/// `ring::REACH` of the rim, so a chosen wedge can run past it; the node is
/// that much larger and centred on the box.
fn plate(parent: &mut ChildSpawnerCommands, rings: Rings, image: Handle<Image>) {
    let r = rings.rim * ring::REACH;
    parent.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(rings.rim - r),
            top: Val::Px(rings.rim - r),
            width: Val::Px(r * 2.0),
            height: Val::Px(r * 2.0),
            ..default()
        },
        ImageNode::new(image),
        // The wheel is picked by arithmetic, never by nodes.
        Pickable::IGNORE,
    ));
}

/// One glyph on a ring, placed along its segment's centre angle.
///
/// The icon is tinted rather than swapped: white-on-transparent PNGs mean a
/// chosen wedge (white glyph on green), an ordinary wedge (green glyph on cream)
/// and a dead one are three colours of one texture. Falls back to the label
/// when no icon was baked — an empty wedge is the dark-panel defect.
#[allow(clippy::too_many_arguments)]
fn glyph(
    parent: &mut ChildSpawnerCommands,
    rings: Rings,
    radius: f32,
    angle: f32,
    size: f32,
    icon: Option<Handle<Image>>,
    text: &str,
    selected: bool,
    live: bool,
) {
    // Same convention as `pick`: 0 is up and the angle grows clockwise.
    let x = rings.rim + radius * angle.sin();
    let y = rings.rim - radius * angle.cos();
    // On the chosen wedge the ground is green, so the glyph goes near-white;
    // everywhere else the ground is cream and the glyph is the same green.
    let tint = if !live {
        Color::srgba(0.55, 0.50, 0.47, 0.55)
    } else if selected {
        Color::srgb(0.99, 0.97, 0.95)
    } else {
        WHEEL_INK
    };

    let mut node = parent.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(x - size * 0.5),
            top: Val::Px(y - size * 0.5),
            width: Val::Px(size),
            height: Val::Px(size),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            ..default()
        },
        Pickable::IGNORE,
    ));
    match icon {
        Some(image) => {
            node.insert((
                ImageNode {
                    image,
                    color: tint,
                    ..default()
                },
                Pickable::IGNORE,
            ));
        }
        None => {
            node.with_children(|c| {
                c.spawn((
                    Text::new(text.to_string()),
                    font_bold(11.0),
                    TextColor(tint),
                    Pickable::IGNORE,
                ));
            });
        }
    }
}

/// The centre: what is chosen, what it is for, what it costs.
///
/// The reference's arrangement, top to bottom: the chosen piece's own icon
/// large, its name, the one-line blurb, then — set apart below — the price,
/// `25 x Wood (2,213)`.
#[allow(clippy::too_many_arguments)]
fn readout(
    parent: &mut ChildSpawnerCommands,
    _ui: &Ui,
    core: &ClientCore,
    shape: u8,
    material: u8,
    row: Option<u16>,
    icons: &Icons,
) {
    if let Some(image) = icons.shape(shape_icon(shape)) {
        parent.spawn((
            Node {
                width: Val::Px(READOUT_ICON),
                height: Val::Px(READOUT_ICON),
                margin: UiRect::bottom(Val::Px(4.0)),
                ..default()
            },
            ImageNode {
                image,
                color: WHEEL_INK,
                ..default()
            },
            Pickable::IGNORE,
        ));
    }
    parent.spawn((
        Text::new(shape_label(shape).to_string()),
        font_bold(20.0),
        TextColor(Color::srgb(0.99, 0.98, 0.96)),
        TextLayout::new_with_justify(Justify::Center),
        Pickable::IGNORE,
    ));
    parent.spawn((
        Node {
            max_width: Val::Px(190.0),
            ..default()
        },
        Text::new(shape_blurb(shape).to_string()),
        font_bold(13.0),
        TextColor(TEXT_DIM),
        TextLayout::new_with_justify(Justify::Center),
        Pickable::IGNORE,
    ));
    // The gap the reference leaves between what a piece is and what it costs.
    parent.spawn((
        Node {
            height: Val::Px(18.0),
            ..default()
        },
        Pickable::IGNORE,
    ));

    let Some(row) = row else {
        parent.spawn((
            Text::new(
                format!("no {} {}", material_label(material), shape_label(shape)).to_lowercase(),
            ),
            font(11.0),
            TextColor(TEXT_SHORT),
            Pickable::IGNORE,
        ));
        return;
    };

    let (lines, n) = costs(&core.piece_defs, row, &core.inv);
    cost_lines(parent, core, &lines[..n]);
}

/// A price as the readouts draw it, one line a row: units, item, and what
/// the pack holds, short rows in the short colour. Shared by the shape
/// wheel's placement, the hammer's upgrade and its repair, so the three
/// prices read alike.
fn cost_lines(parent: &mut ChildSpawnerCommands, core: &ClientCore, lines: &[Cost]) {
    for line in lines {
        parent.spawn((
            Text::new(format!(
                "{} x {} ({})",
                thousands(line.units),
                item_label(&core.catalog, line.item),
                thousands(line.have)
            )),
            font_bold(11.0),
            TextColor(if line.short() { TEXT_SHORT } else { TEXT_DIM }),
            Pickable::IGNORE,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::structure::{Store, Target};
    use bevy::ecs::system::RunSystemOnce;
    use sim_core::build::{BuildContent, PieceDef, LOC_EDGE_XLO, MAT_STONE, MAT_WOOD, SHAPE_WALL};

    /// A wood wall and its stone row, and the wood wall aimed at, half hp.
    fn wall() -> (ClientCore, Target) {
        let mut core = ClientCore::new(1, 0, 0);
        core.piece_defs = BuildContent::EMPTY;
        core.piece_defs.piece_count = 2;
        core.piece_defs_have = 2;
        core.piece_defs.repair_pct = 100;
        core.piece_defs.pieces[0] = PieceDef {
            shape: SHAPE_WALL,
            material: MAT_WOOD,
            hp: 500,
            n_costs: 1,
            costs: [(3, 10), (0, 0)],
        };
        core.piece_defs.pieces[1] = PieceDef {
            material: MAT_STONE,
            n_costs: 1,
            costs: [(2, 37), (0, 0)],
            ..core.piece_defs.pieces[0]
        };
        let target = Target {
            store: Store::Piece,
            cx: 7,
            cz: 9,
            level: 1,
            loc: LOC_EDGE_XLO,
            row: 0,
            dmg: 1,
            hp: 250,
            hp_max: 500,
            side: Some(true),
        };
        (core, target)
    }

    /// Every line of text the hammer wheel draws for `ui`.
    fn words(ui: Ui, core: ClientCore, target: Target) -> Vec<String> {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.world_mut()
            .run_system_once(move |mut commands: Commands| {
                build_hammer_screen(&mut commands, &ui, &core, Some(&target), &Icons::default());
            })
            .unwrap();
        let world = app.world_mut();
        world
            .query::<&Text>()
            .iter(world)
            .map(|t| t.0.clone())
            .collect()
    }

    #[test]
    fn every_hammer_verb_builds_real_nodes_with_a_target_and_upgrade_price() {
        for verb in hammer::VERBS {
            let (core, target) = wall();
            let ui = Ui {
                panel: Panel::Hammer,
                hover: hammer::VERBS.iter().position(|v| *v == verb),
                ..Ui::default()
            };
            let words = words(ui, core, target);
            assert!(
                words.iter().any(|s| s == "Wood Wall"),
                "{verb:?}: {words:?}"
            );
            if verb == hammer::Verb::Grade(MAT_STONE) {
                // The wedge names its grade, between the `Q` and `E` chips,
                // and the price.
                assert!(words.iter().any(|s| s == "Upgrade to Stone"), "{words:?}");
                assert!(words.iter().any(|s| s.ends_with(" Q")), "{words:?}");
                assert!(
                    words
                        .iter()
                        .any(|s| s.starts_with("37 ") && s.ends_with("(0)")),
                    "{words:?}"
                );
            } else {
                assert!(words.iter().any(|s| s == hammer::label(verb)));
            }
            if verb == hammer::Verb::Repair {
                // Half of a 10-unit wall's hp is 5 units — the bill for the
                // hp reported, not "cost depends on damage", and said as a
                // floor because decay can have taken more since.
                assert!(
                    words
                        .iter()
                        .any(|s| s == "Restores 250+ HP to 500 · costs at least"),
                    "{words:?}"
                );
                assert!(
                    words
                        .iter()
                        .any(|s| s.starts_with("5 ") && s.ends_with("(0)")),
                    "{words:?}"
                );
            }
        }
    }

    /// A look picked with `Q`/`E` titles its grade's wedge, and the wheel
    /// says it is a preview while pieces cannot carry one.
    #[test]
    fn a_picked_building_skin_titles_the_upgrade_and_says_it_is_a_preview() {
        let (core, target) = wall();
        let mut ui = Ui {
            panel: Panel::Hammer,
            hover: hammer::VERBS
                .iter()
                .position(|v| *v == hammer::Verb::Grade(MAT_STONE)),
            ..Ui::default()
        };
        ui.grade_skin[MAT_STONE as usize] = 2;
        let words = words(ui, core, target);
        let name = hammer::grade_skins(MAT_STONE)[1].name;
        assert!(
            words.iter().any(|s| *s == format!("Upgrade to {name}")),
            "{words:?}"
        );
        assert!(
            words.iter().any(|s| s.contains("builds plain Stone")),
            "{words:?}"
        );
    }
}
