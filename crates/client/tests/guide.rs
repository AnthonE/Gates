//! The first-hour guide's own wiring: the session it reads, the clicks and
//! placements it takes for the player's, and the card it draws. The words and
//! the ladder are `ui::guide`'s tests.
//!
//! The world is real, the shard is not: `Session::replay` builds an ordinary
//! `Session`, and what a shard would drip goes through `on_stream`.

#![cfg(feature = "render")]

use std::time::Duration;

use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use bevy::time::TimePlugin;
use client::film::{Recording, Replay};
use client::render::binds::Binds;
use client::render::feed::{self, Feed};
use client::render::guide::{self, Guide, GuideCard, Row};
use client::render::hud::Toast;
use client::render::input::Look;
use client::render::panels::{Panel, Ui};
use client::render::rig::DayPin;
use client::render::settings::Settings;
use client::render::{Eye, Net, Screen};
use client::ui::guide::{Step, ALL};
use client::Session;
use client_core::core::ClientCore;
use protocol::MAX_EVENT_MSG_BYTES;
use sim_core::build::{PieceRec, BUILD_CELL_M, LOC_NONE, LOC_PLANE, MAT_TWIG, SHAPE_FOUNDATION};
use sim_core::deploy::{DeployRec, ARCH_HEARTH};
use sim_core::gather::ItemStack;

const SEED: u64 = 7;
const AT: [f32; 2] = [1500.0, 1500.0];

fn core(app: &mut App) -> &mut ClientCore {
    &mut app
        .world_mut()
        .non_send_resource_mut::<Net>()
        .into_inner()
        .session
        .core
}

/// Stand the body at `(x, z)`, this tick and the one before it.
fn feet(app: &mut App, x: f32, z: f32) {
    use sim_core::movement::quant_xz;
    core(app)
        .predict
        .adopt_authoritative(&protocol::EntityState {
            qx: quant_xz(x),
            qz: quant_xz(z),
            ..default()
        });
}

/// A joined session with the shipped tables in, standing at [`AT`] with a
/// plan in slot 3 and enough in the pack for a hatchet and a bag.
fn boot() -> (App, Replay) {
    let mut app = App::new();
    app.add_plugins((MinimalPlugins.build().disable::<TimePlugin>(), StatesPlugin))
        .insert_state(Screen::InWorld)
        .insert_resource(Time::<()>::default())
        .insert_resource(DayPin::capture())
        .insert_resource(Eye {
            placed: true,
            ..default()
        })
        .init_resource::<Feed>()
        .init_resource::<Look>()
        .init_resource::<Binds>()
        .init_resource::<Settings>()
        .init_resource::<Ui>()
        .init_resource::<Guide>()
        .init_resource::<Toast>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>();
    let (session, replay) = Session::replay(Recording {
        welcome: protocol::Welcome {
            player_id: 1,
            seed: SEED,
            tick: 0,
            dev: true,
            blight_salt: 0,
        },
        watch: None,
        entries: Vec::new(),
    });
    app.insert_non_send_resource(Net {
        session,
        sel: 0,
        light: false,
        stance: Default::default(),
        farm_sent: None,
    });
    let content = content::Content::load_dir(std::path::Path::new("../../content")).unwrap();
    let item = |id: &str| content.item_index(id).unwrap();
    {
        let core = core(&mut app);
        core.recipes = content.bake_craft().unwrap();
        core.recipes_have = core.recipes.recipe_count;
        core.piece_defs = content.bake_building().unwrap();
        core.piece_defs_have = core.piece_defs.piece_count;
        core.deploy_defs = content.bake_deployables().unwrap();
        core.deploy_defs_have = core.deploy_defs.def_count;
        for it in &content.items {
            core.catalog
                .set(
                    item(&it.id) as usize,
                    it.name.as_bytes(),
                    protocol::ItemRow::default(),
                )
                .unwrap();
        }
        core.catalog.count = content.items.len() as u16;
        let pack = [
            ("item.bat", 1),
            ("item.torch", 1),
            ("item.building_plan", 1),
            ("item.wood", 1000),
            ("item.stone", 200),
            ("item.cloth", 60),
        ];
        for (slot, (id, count)) in pack.into_iter().enumerate() {
            core.inv[slot] = ItemStack {
                item: item(id),
                count,
                cond: 1,
                ..ItemStack::EMPTY
            };
        }
    }
    feet(&mut app, AT[0], AT[1]);
    app.add_systems(Startup, (guide::forget, guide::setup));
    app.add_systems(
        Update,
        (
            feed::drain,
            guide::key,
            guide::watch,
            guide::think,
            guide::draw,
        )
            .chain(),
    );
    (app, replay)
}

fn run(app: &mut App, secs: f32) {
    for _ in 0..(secs * 10.0) as u32 {
        app.world_mut()
            .resource_mut::<Time>()
            .advance_by(Duration::from_millis(100));
        app.update();
    }
}

/// The card's title and body, or `None` while it is hidden.
fn card(app: &mut App) -> Option<(String, String)> {
    let world = app.world_mut();
    let node = world
        .query_filtered::<&Node, With<GuideCard>>()
        .single(world)
        .expect("one card");
    if node.display == Display::None {
        return None;
    }
    let mut rows = world.query::<(&Row, &Text)>();
    let mut read = |want: Row| {
        rows.iter(world)
            .find(|(r, _)| **r == want)
            .map(|(_, t)| t.0.clone())
            .unwrap()
    };
    Some((read(Row::Title), read(Row::How)))
}

/// A twig foundation the shard says went up `dx` metres east of the feet, in
/// a building turned off the grid, as a base put down by eye always is.
fn foundation(app: &mut App, id: u32, dx: f32) {
    let core = core(app);
    let row = core.piece_defs.pieces[..core.piece_defs.piece_count as usize]
        .iter()
        .position(|p| p.shape == SHAPE_FOUNDATION && p.material == MAT_TWIG)
        .unwrap();
    let frame = sim_core::frame::Frame::new(
        (((AT[0] + dx) * 100.0) as i32, (AT[1] * 100.0) as i32),
        0,
        5000,
    );
    let rec = PieceRec {
        id,
        bld: id as u16,
        loc: LOC_NONE,
        row: row as u8,
        hp: 10,
        sock: sim_core::sock::from_grid(500, 500, 500, 500, LOC_PLANE).unwrap(),
        ..PieceRec::default()
    };
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let len = protocol::encode_event_piece_placed(&rec, &frame, &mut buf).unwrap();
    core.on_stream(&buf[..len]).unwrap();
}

#[test]
fn the_card_follows_the_player_and_sets_the_crafting_page() {
    let (mut app, _replay) = boot();
    run(&mut app, 1.0);
    assert_eq!(card(&mut app), None, "the join is still dripping");
    run(&mut app, 2.0);
    assert_eq!(card(&mut app).unwrap().0, "WALK INLAND");

    for i in 0..30 {
        feet(&mut app, AT[0] - 30.0 + i as f32, AT[1]);
        run(&mut app, 0.1);
    }
    let lit = card(&mut app).unwrap();
    assert_eq!(lit.0, "WALK INLAND", "a finished step stays up a moment");
    run(&mut app, 2.0);
    // The wood and stone were in the pack all along.
    let (title, how) = card(&mut app).unwrap();
    assert_eq!(title, "MAKE A STONE HATCHET");
    assert!(how.contains("200 wood and 100 stone"), "{how}");
    let hatchet = {
        let core = core(&mut app);
        let want = core.recipes.recipes[..core.recipes.recipe_count as usize]
            .iter()
            .position(|r| core.catalog.name(r.output as usize) == b"Stone Hatchet");
        want.unwrap() as u16
    };
    assert_eq!(app.world().resource::<Guide>().wants, Some(hatchet));

    app.world_mut().resource_mut::<Ui>().panel = Panel::Inventory;
    run(&mut app, 0.5);
    assert_eq!(card(&mut app), None, "a page owns the screen");
    app.world_mut().resource_mut::<Ui>().panel = Panel::None;
    run(&mut app, 0.5);
    assert!(card(&mut app).is_some());
    app.world_mut().resource_mut::<Settings>().toggle_guide();
    run(&mut app, 0.5);
    assert_eq!(card(&mut app), None, "hidden");
    assert_eq!(app.world().resource::<Guide>().wants, None);
}

/// A click with the plan makes the piece that follows it this player's. One
/// that goes up unasked, or across the field, is somebody else's.
#[test]
fn only_a_piece_that_answers_a_click_is_yours() {
    let (mut app, _replay) = boot();
    app.world_mut().resource_mut::<Settings>().guide_done = Step::Foundation.bit() - 1;
    run(&mut app, 3.0);
    assert_eq!(card(&mut app).unwrap().0, "PUT A FOUNDATION DOWN");
    foundation(&mut app, 1, 3.0);
    run(&mut app, 2.0);
    assert_eq!(card(&mut app).unwrap().0, "PUT A FOUNDATION DOWN");

    app.world_mut().non_send_resource_mut::<Net>().sel = 2;
    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    foundation(&mut app, 2, 30.0);
    run(&mut app, 0.5);
    assert_eq!(card(&mut app).unwrap().0, "PUT A FOUNDATION DOWN");
    foundation(&mut app, 3, -3.0);
    run(&mut app, 2.0);
    let (title, how) = card(&mut app).unwrap();
    assert_eq!(title, "WALL IT IN");
    assert!(
        how.contains("3 walls, a doorway and a floor on top"),
        "{how}"
    );
    let done = app.world().resource::<Settings>().guide_done;
    assert!(done & Step::Foundation.bit() != 0, "and it is remembered");
}

/// Placing a hearth sends no stock, so the step goes by the placement: the
/// card must not ask for another one until the shard next speaks of it.
#[test]
fn a_hearth_is_done_the_moment_it_stands() {
    let (mut app, _replay) = boot();
    app.world_mut().resource_mut::<Settings>().guide_done = Step::Hearth.bit() - 1;
    let content = content::Content::load_dir(std::path::Path::new("../../content")).unwrap();
    core(&mut app).inv[3] = ItemStack {
        item: content.item_index("item.hearth").unwrap(),
        count: 1,
        ..ItemStack::EMPTY
    };
    app.world_mut().non_send_resource_mut::<Net>().sel = 3;
    run(&mut app, 3.0);
    assert_eq!(card(&mut app).unwrap().0, "PUT THE HEARTH INSIDE");

    app.world_mut()
        .resource_mut::<ButtonInput<MouseButton>>()
        .press(MouseButton::Left);
    run(&mut app, 0.1);
    let core = core(&mut app);
    core.inv[3] = ItemStack::EMPTY;
    let row = core.deploy_defs.defs[..core.deploy_defs.def_count as usize]
        .iter()
        .position(|d| d.arch == ARCH_HEARTH)
        .unwrap();
    let rec = DeployRec {
        cx: (AT[0] / BUILD_CELL_M) as u16,
        cz: (AT[1] / BUILD_CELL_M) as u16,
        loc: LOC_PLANE,
        row: row as u8,
        hp: 10,
        ..DeployRec::default()
    };
    let mut buf = [0u8; MAX_EVENT_MSG_BYTES];
    let len = protocol::encode_event_deploy_placed(&rec, &mut buf).unwrap();
    core.on_stream(&buf[..len]).unwrap();
    assert_eq!(core.stock_count, 0);
    for _ in 0..30 {
        run(&mut app, 0.1);
        let title = card(&mut app).map(|c| c.0);
        assert_ne!(title.as_deref(), Some("MAKE A HEARTH"));
    }
    let done = app.world().resource::<Settings>().guide_done;
    assert!(done & Step::Hearth.bit() != 0);
}

/// [F1] on the last word takes it away and leaves the guide finished.
#[test]
fn the_key_dismisses_the_last_word() {
    let (mut app, _replay) = boot();
    app.world_mut().resource_mut::<Settings>().guide_done = ALL & !Step::Walk.bit();
    run(&mut app, 3.0);
    for i in 0..30 {
        feet(&mut app, AT[0] - 30.0 + i as f32, AT[1]);
        run(&mut app, 0.1);
    }
    run(&mut app, 2.0);
    assert_eq!(card(&mut app).unwrap().0, "THAT IS THE START");
    let press = |app: &mut App| {
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::F1);
        run(app, 0.1);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .reset_all();
    };
    press(&mut app);
    assert_eq!(card(&mut app), None);
    run(&mut app, 1.0);
    assert_eq!(card(&mut app), None);
    let s = app.world().resource::<Settings>();
    assert_eq!(s.guide_done & ALL, ALL, "still finished");
    // The next one is somebody asking for it again.
    press(&mut app);
    assert!(app.world().resource::<Settings>().guide_showing());
}
