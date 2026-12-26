//! The first-hour guide's card, on the left under the connection warning.
//! What it says is `ui::guide`'s; this reads the world for it, keeps what the
//! player has done in the settings file, and draws.
//!
//! **Which pieces are yours is worked out, not told**: no owner is on the
//! wire. A piece that goes up beside you within a moment of your click is
//! yours. A neighbour's that slips in costs a step ticked early.

use std::sync::Arc;

use bevy::prelude::*;
use sim_core::limits::TICK_HZ;

use super::binds::{Action, Binds};
use super::feed::{self, Feed};
use super::panels::kit::BAR_FILL;
use super::panels::{Panel, Ui};
use super::settings::Settings;
use super::{Eye, Net, Screen};
use crate::ui::guide::{self, Base, Book, Carried, Quiet, Seen, Step};
use crate::ui::hold::{held_in_hand, Click, Held};

/// `--guide-step N`: a capture run draws this card and nothing else moves it.
#[derive(Resource, Clone, Copy)]
pub struct Stage(pub usize);

/// Placements remembered. A one-room base is a dozen; the oldest goes first.
const MINE_CAP: usize = 48;
/// How near a new piece stands to be yours, metres, and how long after the
/// click: the build reach and a slow round trip, with room.
const MINE_M: f32 = 8.0;
const TRY_S: f32 = 2.0;
/// How often the card is worked out, seconds.
const THINK_S: f32 = 0.25;
/// A finished step stays up lit this long, and the last word this long.
const DONE_S: f32 = 1.2;
const END_S: f32 = 8.0;
/// The torch is mentioned for this long a night: work goes on in the dark.
const DARK_S: f32 = 25.0;
/// How long after a death the pack is worth the walk (`[backpack]`'s base).
const PACK_S: f32 = 300.0;
/// Blueprints heard of this soon after joining were known already, so the
/// player is not new.
const VETERAN_S: f32 = 10.0;
/// The first card waits for the join's drips, so a veteran never sees it.
const SETTLE_S: f32 = 2.0;
/// A step longer than this in one frame is a respawn, not a walk.
const LEAP_M: f32 = 5.0;

/// `(cx, cz, level, loc, is a deployable)`, `Feed::placed`'s shape.
type Placed = (u16, u16, u8, u8, bool);

/// What the card says now, keys already the player's own.
#[derive(Clone, Debug, Default, PartialEq)]
struct Card {
    eyebrow: String,
    title: String,
    how: String,
    bar_pm: Option<u32>,
    done: bool,
}

/// This session's half of the guide. What is done lives in [`Settings`].
#[derive(Resource, Default)]
pub struct Guide {
    /// The recipe the crafting page opens on (`panels::keys`).
    pub wants: Option<u16>,
    book: Option<Arc<Book>>,
    mine: Vec<Placed>,
    /// This player had built before this session, so what stands by their
    /// bags is theirs too: [`Self::mine`] starts every session empty.
    resumed: bool,
    walked_m: f32,
    at: Option<[f32; 2]>,
    /// Seconds a placement is still an answer to the last click.
    trying: f32,
    island: bool,
    /// Seconds since the server first placed this body, and that clock when
    /// it last fell.
    age: f32,
    fell: Option<f32>,
    dark_left: f32,
    think: f32,
    /// The step the card shows.
    step: Option<Step>,
    /// Seconds the finished step, then the last word, has left.
    lit: f32,
    ending: f32,
    card: Option<Card>,
}

/// A new session: nothing seen yet.
pub fn forget(mut guide: ResMut<Guide>, settings: Res<Settings>) {
    *guide = Guide {
        resumed: settings.guide_done & Step::Foundation.bit() != 0,
        mine: Vec::with_capacity(MINE_CAP),
        dark_left: DARK_S,
        ..default()
    };
}

/// The key hides the card, or brings it back. On the last word it only takes
/// that away: the guide is over, and starting it again is a second press.
pub fn key(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    binds: Res<Binds>,
    mut settings: ResMut<Settings>,
    mut guide: ResMut<Guide>,
    mut toast: ResMut<super::hud::Toast>,
) {
    if !binds.just_pressed(Action::Guide, &keys, &mouse) {
        return;
    }
    if guide.ending > 0.0 && !settings.guide_showing() {
        guide.ending = 0.0;
        guide.lit = 0.0;
        guide.card = None;
        return;
    }
    settings.toggle_guide();
    if !settings.guide_showing() {
        toast.say(binds.relabel("guide hidden - [F1] or the settings screen brings it back"));
    }
}

/// Every frame, because [`Feed`]'s placements last one: how far the player
/// walked, what they put up, when they fell.
#[allow(clippy::too_many_arguments)]
pub fn watch(
    net: NonSend<Net>,
    eye: Res<Eye>,
    feed: Res<Feed>,
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    binds: Res<Binds>,
    ui: Option<Res<Ui>>,
    mut guide: ResMut<Guide>,
) {
    let core = &net.session.core;
    if !eye.placed || core.spectating() {
        return;
    }
    let guide = &mut *guide;
    let dt = time.delta_secs();
    guide.age += dt;
    guide.trying -= dt;
    let [x, _, z] = core.eye_position();
    if core.dead {
        guide.fell = Some(guide.age);
        guide.at = None;
        return;
    }
    if let Some([ox, oz]) = guide.at.replace([x, z]) {
        let step = ((x - ox).powi(2) + (z - oz).powi(2)).sqrt();
        if step < LEAP_M {
            guide.walked_m += step;
        }
    }
    let panel = ui.map_or(Panel::None, |u| u.panel);
    guide.island |= panel == Panel::Island;

    let held = core.inv.get(net.sel as usize).copied().unwrap_or_default();
    let click = crate::ui::hold::click_of(
        &core.catalog,
        &core.research,
        &core.deploy_defs,
        core.deploy_defs_have,
        held,
    );
    let places = mouse.pressed(MouseButton::Left) && matches!(click, Click::Build | Click::Deploy);
    // The hammer's wheel upgrades on the right button's release.
    let hammers = mouse.just_released(MouseButton::Right)
        && held_in_hand(&core.catalog, &core.inv, net.sel) == Held::Hammer;
    if places || hammers || binds.just_pressed(Action::Upgrade, &keys, &mouse) {
        guide.trying = TRY_S;
    }
    for gone in feed.removed() {
        let at = (gone.cx, gone.cz, gone.level, gone.loc, gone.deploy);
        guide.mine.retain(|m| *m != at);
    }
    if guide.trying <= 0.0 {
        return;
    }
    for &at in feed.placed() {
        let Some((px, pz)) = stands(core, at) else {
            continue;
        };
        if (px - x).powi(2) + (pz - z).powi(2) > MINE_M * MINE_M || guide.mine.contains(&at) {
            continue;
        }
        if guide.mine.len() == MINE_CAP {
            guide.mine.remove(0);
        }
        guide.mine.push(at);
    }
}

/// Where a placement stands, world XZ.
fn stands(core: &client_core::core::ClientCore, at: Placed) -> Option<(f32, f32)> {
    let (cx, cz, level, loc, deploy) = at;
    if deploy {
        let rec = deploy_at(core, at)?;
        return Some(sim_core::deploy::rec_anchor(core.pieces.cols(), rec));
    }
    let rec = core.pieces.find(cx, cz, level, loc)?;
    Some(core.pieces.store().anchor_of(rec))
}

fn deploy_at(
    core: &client_core::core::ClientCore,
    (cx, cz, level, loc, _): Placed,
) -> Option<&sim_core::deploy::DeployRec> {
    core.deploys
        .entries()
        .iter()
        .find(|r| (r.cx, r.cz, r.level, r.loc) == (cx, cz, level, loc))
}

/// This player's base, off the mirror as it stands now, so an upgrade or a
/// lock shows the moment it lands.
fn base(core: &client_core::core::ClientCore, guide: &Guide) -> Base {
    let mut out = Base::default();
    let piece = |out: &mut Base, rec: &sim_core::build::PieceRec| {
        if (rec.row as u16) < core.piece_defs_have.min(core.piece_defs.piece_count) {
            let def = &core.piece_defs.pieces[rec.row as usize];
            out.piece(def.shape, def.material);
        }
    };
    let deploy = |out: &mut Base, rec: &sim_core::deploy::DeployRec| {
        let known = core.deploy_defs_have.min(core.deploy_defs.def_count);
        if (rec.row as u16) >= known {
            return;
        }
        match core.deploy_defs.defs[rec.row as usize].arch {
            sim_core::deploy::ARCH_DOOR
            | sim_core::deploy::ARCH_DOUBLE_DOOR
            | sim_core::deploy::ARCH_GARAGE_DOOR => out.door(rec.has_lock),
            sim_core::deploy::ARCH_HEARTH => out.hearths += 1,
            _ => {}
        }
    };
    for &at in &guide.mine {
        let (cx, cz, level, loc, is_deploy) = at;
        if is_deploy {
            if let Some(rec) = deploy_at(core, at) {
                deploy(&mut out, rec);
            }
        } else if let Some(rec) = core.pieces.find(cx, cz, level, loc) {
            piece(&mut out, rec);
        }
    }
    if guide.resumed && !core.own_bags().is_empty() {
        let half = sim_core::build::BUILD_CELL_M * 0.5;
        let by_a_bag = |(x, z): (f32, f32)| {
            core.own_bags().iter().any(|b| {
                let bx = b.cx as f32 * sim_core::build::BUILD_CELL_M + half;
                let bz = b.cz as f32 * sim_core::build::BUILD_CELL_M + half;
                (bx - x).powi(2) + (bz - z).powi(2) <= MINE_M * MINE_M
            })
        };
        for rec in core.pieces.entries() {
            let (cx, cz, level, loc) = rec.target();
            if by_a_bag(core.pieces.store().anchor_of(rec))
                && !guide.mine.contains(&(cx, cz, level, loc, false))
            {
                piece(&mut out, rec);
            }
        }
        for rec in core.deploys.entries() {
            if by_a_bag(sim_core::deploy::rec_anchor(core.pieces.cols(), rec))
                && !guide
                    .mine
                    .contains(&(rec.cx, rec.cz, rec.level, rec.loc, true))
            {
                deploy(&mut out, rec);
            }
        }
    }
    out
}

/// The shard's tables, once every row the guide reads has arrived.
fn book(core: &client_core::core::ClientCore) -> Option<Book> {
    let whole = core.recipes.recipe_count > 0
        && core.recipes_have >= core.recipes.recipe_count
        && core.piece_defs.piece_count > 0
        && core.piece_defs_have >= core.piece_defs.piece_count
        && core.catalog.count > 0
        && core.catalog.lens[..core.catalog.count as usize]
            .iter()
            .all(|n| *n > 0);
    whole
        .then(|| Book::read(&core.recipes, &core.piece_defs, &core.catalog))
        .flatten()
}

fn see(net: &Net, book: &Book, guide: &Guide, night: bool) -> Seen {
    let core = &net.session.core;
    let has = |item: u16| -> u32 {
        core.inv
            .iter()
            .filter(|s| s.item == item)
            .map(|s| s.count as u32)
            .sum()
    };
    let queued = |recipe: u16| {
        core.jobs[..core.jobs_count as usize]
            .iter()
            .any(|&(r, left)| r as u16 == recipe && left > 0)
    };
    let find =
        |items: &[u16], recipe: u16| guide::carried(items, &core.inv, net.sel, queued(recipe));
    let [x, _, z] = core.eye_position();
    let way = |tx: f32, tz: f32| {
        let (dx, dz) = (tx - x, tz - z);
        ((dx * dx + dz * dz).sqrt(), super::hud::point8(dx, dz))
    };
    let town = &core.haven().town;
    let work = core
        .arc
        .known()
        // The crown is no newcomer's errand: it lights nothing, and it stands
        // where the green burns.
        .filter(|(_, w)| w.state == sim_core::works::WORK_OPEN && !w.def.is_finale())
        .max_by_key(|(_, w)| w.progress_pm())
        .map(|(_, w)| {
            let n = w.def.n_inputs as usize;
            let takes: Vec<String> = w.def.inputs[..n]
                .iter()
                .zip(&w.got)
                .filter(|(i, got)| **got < i.need)
                .take(3)
                .map(|(i, _)| crate::ui::craft::item_label(&core.catalog, i.item).to_lowercase())
                .collect();
            (w.name().to_string(), guide::listed(&takes))
        });
    let burning = net.light && !core.wounded;
    // A torch burnt out is a stick.
    let torch = book
        .torch
        .filter(|t| {
            core.inv
                .iter()
                .any(|s| s.item == *t && s.count > 0 && s.cond > 0)
        })
        .map_or(Carried::No, |t| {
            guide::carried(&[t], &core.inv, net.sel, false)
        });
    Seen {
        walked_m: guide.walked_m,
        wood: has(book.wood),
        stone: has(book.stone),
        cloth: has(book.cloth),
        hatchet: find(&book.choppers, book.hatchet.recipe),
        bag: find(&[book.bag.output], book.bag.recipe),
        plan: find(&[book.plan.output], book.plan.recipe),
        door: find(&book.doors, book.door.recipe),
        lock: find(&book.locks, book.lock.recipe),
        hearth: find(&[book.hearth.output], book.hearth.recipe),
        bags: core.own_bags().len(),
        base: base(core, guide),
        // The shard says a hearth's stock only to its own crew.
        crewed: core.stock_count > 0 && core.stock_age() < 20 * TICK_HZ,
        gate: town.live.then(|| way(town.x, town.z)),
        gate_known: core.gate_spawn_left().is_some(),
        has_works: core.arc.known().next().is_some(),
        island_opened: guide.island,
        work,
        given: core.arc.known().any(|(_, w)| w.mine > 0),
        dark: night && guide.dark_left > 0.0 && !(burning && torch == Carried::Held),
        torch,
        thirsty: guide::low(core.water, core.max_water),
        hungry: guide::low(core.food, core.max_food),
        dropped: core
            .death_marker
            .filter(|_| core.own_bag != 0)
            .filter(|_| guide.fell.is_some_and(|f| guide.age - f < PACK_S))
            .map(|(mx, mz)| way(mx, mz)),
    }
}

/// Work the card out, four times a second.
#[allow(clippy::too_many_arguments)]
pub fn think(
    net: NonSend<Net>,
    feed: Res<Feed>,
    pin: Res<super::rig::DayPin>,
    time: Res<Time>,
    look: Res<super::input::Look>,
    screen: Res<State<Screen>>,
    ui: Option<Res<Ui>>,
    chat: Option<Res<super::chat::Chat>>,
    binds: Res<Binds>,
    stage: Option<Res<Stage>>,
    mut settings: ResMut<Settings>,
    mut guide: ResMut<Guide>,
) {
    let guide = &mut *guide;
    let core = &net.session.core;
    let dt = time.delta_secs();
    guide.think -= dt;
    guide.lit -= dt;
    guide.ending -= dt;
    if guide.think > 0.0 {
        return;
    }
    guide.think = THINK_S;
    if guide.book.is_none() {
        guide.book = book(core).map(Arc::new);
    }
    let Some(book) = guide.book.clone() else {
        return;
    };
    let dress = |l: guide::Line, done: bool| Card {
        eyebrow: if done {
            "FIRST HOUR  ·  DONE".into()
        } else {
            l.eyebrow()
        },
        title: l.title,
        how: binds.relabel(&l.how),
        bar_pm: l.bar_pm,
        done,
    };
    // A probe's frames hold still: the card it asked for, or none.
    if look.frozen {
        guide.card = stage
            .and_then(|s| guide::stage(s.0, &book))
            .map(|l| dress(l, false));
        return;
    }
    let quiet = Quiet {
        off: guide.ending <= 0.0 && !settings.guide_showing(),
        watching: core.spectating(),
        down: core.dead || core.wounded,
        busy: *screen.get() != Screen::InWorld
            || ui.is_some_and(|u| u.panel != Panel::None)
            || chat.is_some_and(|c| c.open()),
        streamer: crate::ui::streamer::on(),
    };
    if quiet.watching || quiet.off {
        guide.wants = None;
        guide.card = None;
        guide.step = None;
        return;
    }
    let mut done = settings.guide_done;
    if done == 0 && core.known() != 0 && guide.age < VETERAN_S {
        settings.guide_done = guide::ALL;
        return;
    }
    if guide.age < SETTLE_S {
        return;
    }
    let night = sim_core::world::is_night(pin.day_tick(feed.server_tick_est, &feed.env));
    if !night {
        guide.dark_left = DARK_S;
    } else if net.light {
        guide.dark_left = 0.0;
    }
    let seen = see(&net, &book, guide, night);
    if !guide::finished(done) {
        done = guide::advance(done, &seen, &book);
        if done != settings.guide_done {
            settings.guide_done = done;
            if guide.step.is_some_and(|s| done & s.bit() != 0) {
                guide.lit = DONE_S;
            }
            if guide::finished(done) {
                guide.ending = DONE_S + END_S;
            }
        }
    }
    guide.wants = guide::wants(done, &seen, &book);
    if quiet.any() {
        guide.card = None;
        guide.step = None;
        return;
    }
    if guide.lit > 0.0 {
        if let Some(card) = guide.card.as_mut() {
            "FIRST HOUR  ·  DONE".clone_into(&mut card.eyebrow);
            card.done = true;
            return;
        }
    }
    let line = if guide::finished(done) {
        Some(guide::end())
    } else {
        guide::line(done, &seen, &book)
    };
    // Only a step's own card lights up when its step is done.
    guide.step = line
        .as_ref()
        .filter(|l| l.n > 0)
        .and_then(|l| guide::STEPS.get(l.n - 1).copied());
    if seen.dark && line.as_ref().is_some_and(|l| l.n == 0) {
        guide.dark_left -= THINK_S;
    }
    guide.card = line.map(|l| dress(l, false));
}

/// The card's root, and each part that is rewritten.
#[derive(Component)]
pub struct GuideCard;
#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Eyebrow,
    Title,
    How,
}
#[derive(Component)]
pub struct Trough;
#[derive(Component)]
pub struct Fill;

const CARD_W: f32 = 340.0;
const EYEBROW: Color = Color::srgba(0.84, 0.62, 0.27, 0.9);
const EYEBROW_DONE: Color = Color::srgb(1.0, 0.84, 0.45);

pub fn setup(mut commands: Commands) {
    let row = |row: Row, font: TextFont, ink: Color| {
        (
            row,
            Text::new(""),
            font,
            TextColor(ink),
            super::ui::TEXT_SHADOW,
            Pickable::IGNORE,
        )
    };
    commands
        .spawn((
            super::WorldEntity,
            GuideCard,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(12.0),
                top: Val::Px(110.0),
                width: Val::Px(CARD_W + 20.0),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(3.0),
                padding: UiRect::axes(Val::Px(10.0), Val::Px(8.0)),
                display: Display::None,
                ..default()
            },
            // The one card a new player has to read, over snow and cloud.
            BackgroundColor(Color::srgba(0.05, 0.045, 0.04, 0.55)),
            Pickable::IGNORE,
        ))
        .with_children(|c| {
            c.spawn(row(Row::Eyebrow, super::ui::font_bold(10.0), EYEBROW));
            c.spawn(row(
                Row::Title,
                super::ui::font_bold(16.0),
                Color::srgba(0.96, 0.94, 0.88, 0.95),
            ));
            c.spawn(row(
                Row::How,
                super::ui::font(13.0),
                Color::srgba(0.90, 0.88, 0.82, 0.85),
            ));
            c.spawn((
                Trough,
                Node {
                    width: Val::Px(220.0),
                    height: Val::Px(4.0),
                    // A long line above must not squeeze it away.
                    flex_shrink: 0.0,
                    margin: UiRect::vertical(Val::Px(2.0)),
                    ..default()
                },
                BackgroundColor(super::panels::VITAL_TROUGH),
                Pickable::IGNORE,
            ))
            .with_children(|t| {
                t.spawn((
                    Fill,
                    Node {
                        width: Val::Percent(0.0),
                        height: Val::Percent(100.0),
                        ..default()
                    },
                    BackgroundColor(BAR_FILL),
                    Pickable::IGNORE,
                ));
            });
            c.spawn((
                super::binds::Keyed("[F1] HIDE".into()),
                Text::new("[F1] HIDE"),
                super::ui::font_bold(10.0),
                TextColor(Color::srgba(0.90, 0.88, 0.82, 0.45)),
                super::ui::TEXT_SHADOW,
                Pickable::IGNORE,
            ));
        });
}

/// Rewrite the card when its words, its bar or its light move.
#[allow(clippy::type_complexity)]
pub fn draw(
    guide: Res<Guide>,
    mut root: Query<&mut Node, (With<GuideCard>, Without<Fill>, Without<Trough>)>,
    mut rows: Query<(&Row, &mut Text, &mut TextColor)>,
    mut trough: Query<&mut Node, (With<Trough>, Without<GuideCard>, Without<Fill>)>,
    mut fill: Query<&mut Node, (With<Fill>, Without<GuideCard>, Without<Trough>)>,
) {
    let show = |on: bool| if on { Display::Flex } else { Display::None };
    let Ok(mut node) = root.single_mut() else {
        return;
    };
    let want = show(guide.card.is_some());
    if node.display != want {
        node.display = want;
    }
    let Some(card) = guide.card.as_ref() else {
        return;
    };
    for (row, mut text, mut ink) in &mut rows {
        let want = match row {
            Row::Eyebrow => &card.eyebrow,
            Row::Title => &card.title,
            Row::How => &card.how,
        };
        if text.0 != *want {
            text.0.clone_from(want);
        }
        if *row == Row::Eyebrow {
            let want = if card.done { EYEBROW_DONE } else { EYEBROW };
            if ink.0 != want {
                ink.0 = want;
            }
        }
    }
    if let Ok(mut t) = trough.single_mut() {
        let want = show(card.bar_pm.is_some());
        if t.display != want {
            t.display = want;
        }
    }
    if let (Ok(mut f), Some(pm)) = (fill.single_mut(), card.bar_pm) {
        let want = Val::Percent(pm as f32 / 10.0);
        if f.width != want {
            f.width = want;
        }
    }
}

/// Registered whole here so `render/mod.rs` carries one line. No HUD, no
/// guide: a plate run never calls this.
pub fn plugin(app: &mut App) {
    app.init_resource::<Guide>()
        .add_systems(OnEnter(Screen::Loading), (forget, setup))
        .add_systems(
            Update,
            (key.run_if(in_state(Screen::InWorld)), watch, think, draw)
                .chain()
                .after(feed::drain)
                .run_if(super::world_running),
        );
}
