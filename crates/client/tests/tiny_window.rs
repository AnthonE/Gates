//! Every screen lays out in a window of any size.
//!
//! A minimised window is 0×0 on Windows (`WM_SIZE`), a canvas in a hidden
//! frame is 1×1, and both reach `ui_layout_system`. taffy hands a stretched
//! child `container − margins`, unfloored, and Bevy clamps the node's corners
//! to half that: `clamp(0.0, -51.0)` was the settings footer at 150 %
//! scaling (#607).
//!
//! **The rule for a new screen**: a row with children, inside a column, with
//! side margins and no width of its own, sets `min_width: Val::Px(0.0)`; a
//! column inside a row, with margins above or below, sets `min_height`.

use bevy::camera::{ComputedCameraValues, RenderTargetInfo};
use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::state::app::StatesPlugin;
use client::film::Recording;
use client::render::panels::{self, Panel, Ui};
use client::render::screen::{Connecting, Direct, Menu, Nav, Screen};
use client::render::settings::{self, Settings, CATEGORIES};
use client::render::{binds, icons::Icons, *};
use client::ui::hub::Section;
use client::Session;

const SEED: u64 = 20_260_731;

/// Physical pixels and the display's scale: a player's window, a small one, a
/// canvas not laid out yet, and a minimised window at the four scales Windows
/// offers most.
const SIZES: [(u32, u32, f32); 8] = [
    (1280, 720, 1.0),
    (320, 240, 1.0),
    (160, 120, 1.5),
    (1, 1, 1.0),
    (0, 0, 1.0),
    (0, 0, 1.25),
    (0, 0, 1.5),
    (0, 0, 2.0),
];

fn target((w, h, scale_factor): (u32, u32, f32)) -> Option<RenderTargetInfo> {
    Some(RenderTargetInfo {
        physical_size: UVec2::new(w, h),
        scale_factor,
    })
}

fn app() -> App {
    let mut app = App::new();
    app.set_error_handler(bevy::ecs::error::ignore);
    app.add_plugins((
        MinimalPlugins,
        StatesPlugin,
        bevy::transform::TransformPlugin,
        bevy::asset::AssetPlugin::default(),
        bevy::input::InputPlugin,
        bevy::window::WindowPlugin {
            primary_window: None,
            ..default()
        },
        bevy::image::ImagePlugin::default(),
        bevy::text::TextPlugin,
        bevy::ui::UiPlugin,
    ));
    app.insert_state(Screen::Menu);
    app.world_mut().spawn((
        Camera2d,
        IsDefaultUiCamera,
        Camera {
            computed: ComputedCameraValues {
                target_info: target(SIZES[0]),
                ..default()
            },
            ..default()
        },
    ));
    ui::build_fonts(&mut app);
    ui::build_marks(&mut app);
    panels::ring::build_rings(&mut app);
    app.insert_resource(Direct("127.0.0.1:4433".into()));
    app.insert_resource(Menu::new("127.0.0.1:4433", None));
    app.insert_resource(boot::Warmup::new(false, None, true));
    app.insert_resource(Icons::default());
    app.insert_non_send_resource(Connecting {
        addr: "game.elopros.com:61234".into(),
        ..default()
    });
    app.insert_non_send_resource(travel::Travelling::default());
    app.init_resource::<binds::Binds>()
        .init_resource::<Settings>()
        .init_resource::<disconnected::Reason>()
        .init_resource::<menu::Picked>()
        .init_resource::<hub::HubState>()
        .init_resource::<menu::MyFace>()
        .init_resource::<locker::Locker>()
        .init_resource::<ui::ScrollMemo>()
        .init_resource::<screen::Browse>()
        .init_resource::<screen::Who>()
        .init_resource::<friends::Friends>()
        .init_resource::<faces::Pics>()
        .init_resource::<map::Island>()
        .init_resource::<map::MapPins>()
        .init_resource::<map::MapCursor>()
        .init_resource::<map::MapCamera>()
        .init_resource::<input::Look>()
        .init_resource::<death::Answer>()
        .init_resource::<pause::Chosen>()
        .init_resource::<blight::Blight>()
        .init_resource::<verbs::Near>();
    let (session, _) = Session::replay(Recording {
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
    app.insert_resource(WorldId::with_haven(SEED, *session.core.haven()));
    app.insert_non_send_resource(Net {
        session,
        sel: 0,
        light: false,
        stance: Default::default(),
        farm_sent: None,
    });
    app
}

type Build = Box<dyn Fn(&mut App)>;

fn screens() -> Vec<(String, Build)> {
    let mut out: Vec<(String, Build)> = Vec::new();
    macro_rules! screen {
        ($name:expr, $sys:path) => {
            out.push((
                $name.into(),
                Box::new(|app| app.world_mut().run_system_once($sys).expect($name)),
            ))
        };
    }
    screen!("boot", boot::setup);
    screen!("loading", loading::setup);
    screen!("travelling", travel::setup);
    screen!("disconnected", disconnected::setup);
    screen!("paused", pause::setup);
    screen!("map", map::setup);
    screen!("dead", death::setup);
    screen!("hud", hud::setup);
    screen!("arc_hud", arc_hud::setup);
    screen!("chat", chat::setup);
    screen!("report", report::setup);
    for nav in [
        Nav::Play,
        Nav::Friends,
        Nav::Inventory,
        Nav::Hub(Section::News),
        Nav::Hub(Section::Store),
        Nav::Hub(Section::Workshop),
    ] {
        out.push((
            format!("menu {nav:?}"),
            Box::new(move |app| {
                app.world_mut().resource_mut::<screen::Browse>().nav = nav;
                app.world_mut()
                    .run_system_once(menu::setup)
                    .expect("the menu builds");
            }),
        ));
    }
    for (cat, name) in CATEGORIES.iter().enumerate() {
        for back in [Screen::Menu, Screen::Paused] {
            out.push((
                format!("settings {name}, back to {back:?}"),
                Box::new(move |app| {
                    let mut s = app.world_mut().resource_mut::<Settings>();
                    s.cat = cat;
                    s.back = back.clone();
                    app.world_mut()
                        .run_system_once(settings::setup)
                        .expect("settings build");
                }),
            ));
        }
    }
    // Not Talk or Read: with no speaker and no stone in the session they draw
    // nothing.
    for panel in [
        Panel::Inventory,
        Panel::Craft,
        Panel::Wheel,
        Panel::Hammer,
        Panel::Tech,
        Panel::Vendor,
        Panel::Work,
        Panel::Island,
        Panel::Team,
        Panel::Shop,
        Panel::BigWheel,
        Panel::Slots,
        Panel::Profile,
        Panel::Contacts,
    ] {
        out.push((
            format!("panel {panel:?}"),
            Box::new(move |app| {
                let mut ui = Ui::default();
                ui.panel = panel;
                ui.status = "a line of status long enough to wrap in a narrow column".into();
                (ui.tech_tier, ui.tech_tab) = (3, 1);
                ui.selected = Some(0);
                ui.pick = Some((0, 0));
                ui.dirty = true;
                app.insert_resource(ui);
                app.world_mut()
                    .run_system_once(panels::rebuild)
                    .expect("the panel builds");
            }),
        ));
    }
    out
}

/// What is wrong with the screen that is up, laid out at `size`.
fn lay_out(app: &mut App, size: (u32, u32, f32)) -> Option<String> {
    let world = app.world_mut();
    for mut c in world.query::<&mut Camera>().iter_mut(world) {
        c.computed.target_info = target(size);
    }
    // Twice: text is measured by the first pass and wrapped by the second.
    app.update();
    app.update();
    let world = app.world_mut();
    let sides: Vec<f32> = world
        .query::<&ComputedNode>()
        .iter(world)
        .map(|n| n.size().min_element())
        .collect();
    let least = sides.iter().copied().fold(f32::MAX, f32::min);
    (sides.is_empty() || least < 0.0).then(|| format!("{} nodes, a side of {least}", sides.len()))
}

/// Take the last screen down, so one app serves them all.
fn clear(app: &mut App) {
    let world = app.world_mut();
    let roots: Vec<Entity> = world
        .query_filtered::<Entity, (With<Node>, Without<ChildOf>)>()
        .iter(world)
        .collect();
    for e in roots {
        world.despawn(e);
    }
    app.update();
}

#[test]
fn every_screen_lays_out_in_a_window_of_any_size() {
    let mut bad = Vec::new();
    let mut held: Option<App> = None;
    for (name, build) in screens() {
        // A panic poisons the app: that screen is done, and the next starts a
        // fresh one.
        let mut a = held.take().unwrap_or_else(app);
        let mut at = SIZES[0];
        let laid = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            build(&mut a);
            for size in SIZES {
                at = size;
                if let Some(why) = lay_out(&mut a, size) {
                    return Some(why);
                }
            }
            None
        }));
        let why = match laid {
            Ok(why) => {
                clear(&mut a);
                held = Some(a);
                why
            }
            Err(_) => Some("it panicked (above)".into()),
        };
        if let Some(why) = why {
            bad.push(format!("{name} at {at:?}: {why}"));
        }
    }
    assert!(bad.is_empty(), "{} did not:\n{}", bad.len(), bad.join("\n"));
}

/// Seven rows of the Esc menu, with the lines over and under them, stand
/// inside a 720 px window: the wordmark was cut at the top and the hint at the
/// foot.
#[test]
fn the_esc_menu_stands_inside_a_720_window() {
    let mut a = app();
    let (_, build) = screens()
        .into_iter()
        .find(|(n, _)| n == "paused")
        .expect("the Esc menu is a screen");
    build(&mut a);
    assert_eq!(lay_out(&mut a, SIZES[0]), None);
    let world = a.world_mut();
    let mut words = 0;
    for (text, node, at) in world
        .query::<(&Text, &ComputedNode, &UiGlobalTransform)>()
        .iter(world)
    {
        if text.0.is_empty() {
            continue;
        }
        words += 1;
        let half = node.size().y * 0.5;
        let y = at.translation.y;
        assert!(
            y - half >= 0.0 && y + half <= SIZES[0].1 as f32,
            "{:?} runs from {} to {}",
            text.0,
            y - half,
            y + half
        );
    }
    assert!(words >= 14, "{words} lines: the rows are not all there");
}

/// An unlock pops up beside the strip and clear of the craft page, in the
/// narrowest window drawn at full size and in a 1280 one: it ran under the
/// recipe's pane, on the page the crafting ones are earned at.
#[test]
fn an_unlock_covers_neither_the_strip_nor_the_craft_page() {
    let mut a = app();
    let (_, craft) = screens()
        .into_iter()
        .find(|(n, _)| n == "panel Craft")
        .expect("the craft panel is a screen");
    craft(&mut a);
    let text = |s: &str| protocol::ChatText::sanitize(s.as_bytes());
    // The longest name of the set, over the longest line.
    let unlock = protocol::Achieved {
        set: false,
        name: text("Acquire 50 Low Grade Fuel").unwrap(),
        desc: text("Give to one of the island's works"),
        icon: None,
        done: 39,
        total: 40,
    };
    let world = a.world_mut();
    world
        .run_system_once(move |mut c: Commands| achievement::spawn_popup(&mut c, &unlock, None))
        .expect("the popup spawns");
    world
        .query_filtered::<&mut Node, With<achievement::PopRoot>>()
        .single_mut(world)
        .expect("one popup")
        .right = Val::Px(achievement::INSET_PX);
    let rect =
        |n: &ComputedNode, at: &UiGlobalTransform| Rect::from_center_size(at.translation, n.size());
    for width in [web::UI_FULL_WIDTH_PX as u32, 1280] {
        assert_eq!(lay_out(&mut a, (width, 720, 1.0)), None);
        let world = a.world_mut();
        let (n, at) = world
            .query_filtered::<(&ComputedNode, &UiGlobalTransform), With<achievement::PopRoot>>()
            .single(world)
            .expect("one popup");
        let pop = rect(n, at);
        assert!(pop.width() > 200.0 && pop.height() > 60.0, "{pop:?}");
        assert!(pop.min.y >= 0.0 && pop.max.x <= width as f32, "{pop:?}");
        let (mut tabs, mut painted) = (0, 0);
        for (n, at, bg, tab) in world
            .query_filtered::<(
                &ComputedNode,
                &UiGlobalTransform,
                &BackgroundColor,
                Has<panels::TabGo>,
            ), (Without<panels::PanelRoot>, Without<achievement::PopRoot>)>()
            .iter(world)
        {
            if bg.0.alpha() == 0.0 || n.size().min_element() <= 0.0 {
                continue;
            }
            painted += 1;
            tabs += tab as u32;
            let r = rect(n, at);
            assert!(r.intersect(pop).is_empty(), "{pop:?} is over {r:?}");
        }
        assert!(tabs == 4 && painted > 10, "{tabs} tabs, {painted} painted");
    }
}
