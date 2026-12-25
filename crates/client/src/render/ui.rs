//! The chrome the four menu screens share: the intro, the loading screen, the
//! Esc menu and settings.
//!
//! **Why this exists at all.** The Esc menu is the intro screen seen from
//! inside the world — same title, same row list, same way out — and settings
//! is reachable from both. Three screens that are supposed to read as one
//! product had, on the first cut, three copies of the same six colours and
//! two copies of the same hover handler. A palette in one file is the cheapest
//! form of "one product", and a hover that lives here cannot disagree with
//! itself between screens.
//!
//! **Bundles, not spawn helpers.** Every constructor below returns
//! `impl Bundle` rather than taking a child-spawner: a bundle composes with
//! `children![]` and with any marker the caller wants to add, and it does not
//! pin this module to the name of Bevy's spawner type, which has been renamed
//! twice in as many releases.
//!
//! Colours are read off the reference's own options screen (the reference set,
//! and the frame the operator pasted): near-black panels a shade lighter than
//! the background, a blue selection block for the chosen category, warm
//! off-white type, and a hairline rule the same warm hue at low alpha.
//!
//! **This file also owns the FACE**, for the same reason it owns the palette,
//! and until 2026-08-07 nothing did: all 42 `TextFont` sites in the render
//! path were `..default()`, so every screen this client has was drawn in
//! Bevy's embedded debug mono. That is not a style — it is the absence of
//! one, and it is the single loudest thing separating our frames from the
//! reference's.

use bevy::asset::{uuid_handle, AssetId};
use bevy::prelude::*;
use bevy::text::{Font, FontWeight};
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

// ---- the face ------------------------------------------------------------

/// The two faces, at compile-time-known handles.
///
/// **Roboto Condensed, and that is measured rather than chosen.** The
/// reference game's own modding API names its default UI font in public
/// source: `Assets/Content/UI/Fonts/RobotoCondensed-Bold.ttf`, with
/// `RobotoCondensed-Regular` beside it and Bold as the fallback when a
/// lookup misses (`Facepunch/Rust.Community`, `CommunityEntity.UI.cs`
/// `LoadFont`). So the weight hierarchy below is theirs too: **bold is the
/// default and regular is the exception**, which is why a Rust screen reads
/// as chunky and ours read as a terminal.
///
/// Apache-2.0, © 2011 Google Inc. — `crates/client/fonts/`.
pub const SANS: Handle<Font> = uuid_handle!("6f0d1c8e-2f4a-4c7b-9a31-0d2b7c5e4a11");
pub const SANS_BOLD: Handle<Font> = uuid_handle!("6f0d1c8e-2f4a-4c7b-9a31-0d2b7c5e4a12");

/// **Embedded, not loaded from `assets/`, and both halves of that are
/// deliberate.**
///
/// A `Handle<Font>` that never resolves draws *nothing at all* — not a
/// fallback glyph, not a box. That is strictly worse than the failure this
/// repo has already been bitten by twice (a missing `jpeg` decoder made Bevy
/// draw a white texture *and keep going*, and three material changes measured
/// byte-identical before anyone read the log), because a client with no text
/// cannot report its own defect. Compiling the bytes in removes the failure
/// mode rather than gating it.
///
/// The second half is timing, and it is a trap this repo has paid for once:
/// **`OnEnter(Screen::Loading)` runs before `Startup`**, so the loading
/// screen — the first thing a connected start draws — would render its text
/// blank for as long as an asset load took. `audio::build_bank` is the same
/// shape for the same reason, and [`build_fonts`] is called beside it.
const SANS_TTF: &[u8] = include_bytes!("../../fonts/RobotoCondensed-Regular.ttf");
const SANS_BOLD_TTF: &[u8] = include_bytes!("../../fonts/RobotoCondensed-Bold.ttf");

/// Put both faces in `Assets<Font>` at plugin-build time.
///
/// It also overwrites **Bevy's own default font handle** with the bold face.
/// That is the belt to [`font`]'s braces: the gate in `tests/ui.rs` is what
/// keeps `TextFont` literals out of the render path, but a site that slips
/// past it should draw in the wrong *weight*, not in a different typeface
/// from every other word on the screen.
pub fn build_fonts(app: &mut App) {
    let mut assets = app.world_mut().resource_mut::<Assets<Font>>();
    for (id, bytes, what) in [
        (SANS.id(), SANS_TTF, "RobotoCondensed-Regular"),
        (SANS_BOLD.id(), SANS_BOLD_TTF, "RobotoCondensed-Bold"),
        (AssetId::default(), SANS_BOLD_TTF, "the engine default"),
    ] {
        let font = Font::try_from_bytes(bytes.to_vec())
            .unwrap_or_else(|e| panic!("{what} is not a readable font: {e}"));
        assets
            .insert(id, font)
            .unwrap_or_else(|e| panic!("{what} could not be registered: {e}"));
    }
}

/// A `TextFont` in the regular face. **Prose only** — a description, a hint,
/// a status line, a chat message.
pub fn font(size: f32) -> TextFont {
    TextFont {
        font: SANS,
        font_size: size,
        weight: FontWeight::NORMAL,
        ..default()
    }
}

/// The cursor in the pixels a `Node` is laid out in: the window's own, less
/// the [`UiScale`] a small window draws at.
pub fn cursor(window: &Window, scale: &UiScale) -> Option<Vec2> {
    window.cursor_position().map(|p| p / scale.0)
}

/// Draw the whole UI smaller in a window too small for it, as the page does
/// (`web::follow_viewport`).
pub fn fit_window(
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    mut scale: ResMut<UiScale>,
) {
    let Ok(w) = window.single() else { return };
    let want = super::web::ui_scale(w.width(), w.height());
    if scale.0 != want {
        scale.0 = want;
    }
}

/// A `TextFont` in the bold face — the reference's default, and ours. Every
/// label, heading, number, button and item name.
///
/// ⚠ **The weight is what picks the face, not the handle.** Bevy 0.18 hands
/// cosmic-text the handle's *family name* and `TextFont::weight` (400 unless
/// set), and both of our faces are family "Roboto Condensed" — so with the
/// weight left at its default every bold string drew in Regular, the whole
/// client long, while the browser page (`font-weight: 700`) drew the face
/// this doc names. Found 2026-10-21 setting the two front ends side by side.
pub fn font_bold(size: f32) -> TextFont {
    TextFont {
        font: SANS_BOLD,
        font_size: size,
        weight: FontWeight::BOLD,
        ..default()
    }
}

/// The drop shadow every **floating** HUD string carries. **(knob)**
///
/// **The problem it solves is that the HUD has no background and the world
/// does.** Chrome-backed strings — the hotbar count sitting in its cell, the
/// vitals number on its trough — are legible because something behind them is
/// a known colour. The strings that float over the scene are not: the toast
/// stack, the `[E]` prompt, the compass, the build plan and the chat log are
/// warm off-whites at 0.75–0.95 alpha drawn straight onto whatever the player
/// is looking at, and `ART.md` §3 measures that backdrop at a near-band mean of
/// 86 luma against a sky band of 143. So the same string is comfortable over
/// turf and gone over sky, and nothing in the client had a `TextShadow`,
/// `BoxShadow` or `Outline` anywhere.
///
/// **A shadow rather than a plate, deliberately.** A backing plate is a second
/// rectangle in the layout, and the announce stack's whole design is that each
/// row has a fixed home so an arriving line does not shove the readout — a
/// plate sized to its text reintroduces exactly the movement that geometry was
/// built to avoid. A shadow costs no layout at all.
///
/// **Offset is 1 px, not Bevy's default 4.** The default is sized for display
/// type; at the 13–15 px this HUD draws at, 4 px is a second copy of the string
/// rather than a shadow. One logical pixel down-right is the smallest offset
/// that separates a glyph from a bright background, and it is what keeps this
/// readable as the reference's flat interface rather than as an outlined
/// arcade HUD. The alpha is high because the job is contrast against a *bright*
/// backdrop; over dark ground it disappears into the ground.
pub const TEXT_SHADOW: TextShadow = TextShadow {
    offset: Vec2::splat(1.0),
    color: Color::srgba(0.0, 0.0, 0.0, 0.85),
};

// ---- the palette, re-derived 2026-08-07 ----------------------------------
//
// **Every value below is sampled off the reference `crafting.png`**, the
// reference's own inventory frame, by averaging a 7×7 patch at the named
// place. The previous palette was neither measured nor close: it was a
// **cool near-black** (`0.082,0.082,0.090` — blue the largest channel) with
// an **olive** selection, against a reference that is **warm** (R > G > B in
// every single sample) about **twice as light**, and selects in **blue**.
// That is a different family, not a near miss, and no amount of type work
// reads as the reference while the ground under it is the wrong colour.
//
// The olive it replaces was described as measured off "the reference's own
// options screen" — a frame that is not in the reference set and cannot be
// re-checked. If the options screen really does select in olive, that is a
// per-screen exception to add back once that frame is in the set and the
// measurement is recorded in `ART.md` beside the others; it is
// not the inventory's colour, and the inventory is the screen a player lives
// in. `DECISIONS.md` "menu skin v0" carries the change.
//
// **One honest caveat**: the reference panel is translucent over a blurred
// world, so a sample carries some of whatever was behind it. These are the
// composited values — which is what a player sees, and still far closer than
// an invented number.

/// The screen behind everything. Darker than any panel, so a full-screen
/// menu still reads as a layer rather than as the desktop.
pub const BG: Color = Color::srgb(0.106, 0.098, 0.086);
/// A panel sitting on the background — the settings sidebar and pane.
/// `#423e39`, the reference's category rail.
pub const PANEL: Color = Color::srgba(0.259, 0.243, 0.224, 1.0);
/// A clickable row at rest, and under the pointer. `#2b2723` / lifted.
pub const ROW_IDLE: Color = Color::srgba(0.169, 0.153, 0.137, 1.0);
pub const ROW_HOVER: Color = Color::srgba(0.278, 0.263, 0.235, 1.0);
/// The selected category — `#3982ba`, and the one saturated block on the
/// reference's inventory screen. Everything else there is warm grey, which
/// is exactly why the selection is a cool blue: it is the only hue on the
/// panel and it never has to compete.
pub const ACCENT: Color = Color::srgb(0.224, 0.510, 0.729);
pub const ACCENT_HOVER: Color = Color::srgb(0.290, 0.580, 0.800);
/// Hairline borders.
pub const RULE: Color = Color::srgba(0.75, 0.72, 0.62, 0.28);
/// The shell's two grounds, and they are the same family as `BG` rather than
/// new hues: the reference's front end is a scrim over footage, so its panels
/// are *darker* than the scene behind them and read as depth.
///
/// **Both are translucent, and that is what makes the backdrop worth having.**
/// Opaque panels cover five sixths of the frame, so footage behind them shows
/// only in the nav column — measured on the first cut, which looked like a
/// photograph peeking round a wall. The alphas are high enough that type over
/// them is unaffected and low enough that the sea moves behind the server
/// list, which is the reference's own arrangement. With no backdrop present
/// they composite over `BG`, a shade they are within a hair of anyway, so the
/// no-asset case looks exactly as it did before footage existed.
///
/// **The front end's two are the browser page's** (`--panel`, `--pane` in
/// `client-web/web/index.html`, 2026-10-21): the operator called the page
/// the better-looking of the two, so the desktop menu took its values rather
/// than the other way round. `PANE_BG` stays heavier for settings over a live
/// world, where the type has a moving scene behind it.
pub const PANEL_BG: Color = Color::srgba(0.118, 0.106, 0.094, 0.84);
pub const STAGE_BG: Color = Color::srgba(0.078, 0.071, 0.063, 0.68);
pub const PANE_BG: Color = Color::srgba(0.086, 0.078, 0.070, 0.86);
/// The front screen's one saturated colour, `#86b834`: the Gates sigil's
/// green, the browser page's PLAY button (`--go`), and the health bar's
/// family. It was Rust's red.
pub const MARK: Color = Color::srgb(0.525, 0.722, 0.204);
/// The PLAY button: `--go-hi`, `--go-ink` and `.go.wait` on the page.
pub const GO_HOVER: Color = Color::srgb(0.596, 0.800, 0.259);
pub const GO_INK: Color = Color::srgb(0.059, 0.082, 0.035);
pub const GO_WAIT: Color = Color::srgb(0.298, 0.365, 0.165);
/// A store card's ground and its price chip: the reference's store is green
/// cards on the scene (the operator's frame, 2026-10-21), darkened here so
/// our off-white type holds on it.
pub const CARD: Color = Color::srgba(0.196, 0.263, 0.133, 0.92);
pub const CARD_HOVER: Color = Color::srgba(0.247, 0.329, 0.165, 0.96);
pub const PRICE: Color = Color::srgb(0.361, 0.486, 0.149);
/// A sunken well: the server list, an inventory tile, the identity block.
pub const WELL: Color = Color::srgba(0.0, 0.0, 0.0, 0.25);
/// A nav entry at rest. Dimmer than `DIM`, because the whole effect depends
/// on the picked entry being obviously brighter than the rest.
pub const NAV_IDLE: Color = Color::srgba(0.62, 0.60, 0.57, 0.65);
/// Type, in three weights of attention.
pub const TITLE: Color = Color::srgb(0.93, 0.92, 0.90);
pub const TEXT: Color = Color::srgb(0.92, 0.90, 0.85);
pub const DIM: Color = Color::srgba(0.74, 0.72, 0.68, 0.85);
pub const FAINT: Color = Color::srgba(0.62, 0.60, 0.56, 0.80);
/// An Elo Pros friend's name — on a nametag, a chat line, a FRIENDS row. A
/// cool teal no channel ink and no state colour already uses, so a friend
/// reads as a friend in any of them.
pub const FRIEND: Color = Color::srgb(0.42, 0.86, 0.88);

/// What a button's background is at rest and under the pointer.
///
/// Carried per entity rather than assumed, because the settings sidebar's
/// selected row is the accent blue and every other button is grey, and a hover system
/// that hard-coded one pair would repaint the selection on the way past it.
#[derive(Component, Clone, Copy)]
pub struct Hover {
    pub idle: Color,
    pub over: Color,
}

impl Default for Hover {
    fn default() -> Self {
        Self {
            idle: ROW_IDLE,
            over: ROW_HOVER,
        }
    }
}

impl Hover {
    pub fn new(idle: Color, over: Color) -> Self {
        Self { idle, over }
    }

    /// A panel button: whatever it rests on, lit to the panels' cell hover.
    pub fn on(idle: Color) -> Self {
        Self {
            idle,
            over: super::panels::CELL_HOVER,
        }
    }

    /// The same, lit to a colour of its own (the kiosk's green BUY).
    pub fn hot(self, over: Color) -> Self {
        Self { over, ..self }
    }
}

/// One hover handler for every screen and every in-world panel. A button
/// with no `Hover` is simply not repainted, which is what an inert row wants.
/// Slot cells are not these: `inv::drag_pointer` paints their hover with the
/// drag's other states.
///
/// Three states, not two: a press is the lit colour pushed a shade down and
/// the button sunk a hair ([`PRESS_SCALE`]), so the hand feels the click
/// land before the screen answers it.
pub fn hover(
    mut q: Query<
        (&Interaction, &Hover, &mut BackgroundColor, &mut UiTransform),
        Changed<Interaction>,
    >,
) {
    for (interaction, h, mut bg, mut xf) in q.iter_mut() {
        let (want, scale) = match interaction {
            Interaction::None => (h.idle, 1.0),
            Interaction::Hovered => (h.over, 1.0),
            Interaction::Pressed => (pressed(h.over), PRESS_SCALE),
        };
        // Checked, so a hover that lands on the colour already drawn does
        // not mark the node changed.
        bg.set_if_neq(BackgroundColor(want));
        if xf.scale != Vec2::splat(scale) {
            xf.scale = Vec2::splat(scale);
        }
    }
}

/// How far a pressed button sinks.
pub const PRESS_SCALE: f32 = 0.96;

/// A lit colour, pressed: a fifth darker, same alpha.
pub fn pressed(c: Color) -> Color {
    let s = c.to_srgba();
    Color::srgba(s.red * 0.8, s.green * 0.8, s.blue * 0.8, s.alpha)
}

/// Release the pointer: unlocked and visible. Every screen and text field
/// that takes the mouse back from the world does this.
pub fn free_cursor(cursor: &mut Query<&mut CursorOptions, With<PrimaryWindow>>) {
    if let Ok(mut c) = cursor.single_mut() {
        c.grab_mode = CursorGrabMode::None;
        c.visible = true;
    }
}

/// Move an absolutely placed node, touching it only when it moved. Writing
/// the same value still marks the node changed, and a changed node is a
/// layout pass: a marker that tracks something every frame pays one per
/// frame for standing still.
pub fn place(node: &mut Mut<Node>, left: Val, top: Val) {
    if node.left != left || node.top != top {
        node.left = left;
        node.top = top;
    }
}

/// Take the pointer back for the world: locked, and hidden except inside an
/// X post, where the view drags and the cursor shows where (`web::in_post`).
/// Every screen and text field that hands the mouse back does this, so
/// leaving it does not need a click that would also swing.
pub fn lock_cursor(cursor: &mut Query<&mut CursorOptions, With<PrimaryWindow>>) {
    if let Ok(mut c) = cursor.single_mut() {
        c.grab_mode = CursorGrabMode::Locked;
        c.visible = super::web::in_post();
    }
}

/// Despawn every entity carrying `M`: the `OnExit` teardown of a screen
/// whose nodes all hang off roots with that marker.
pub fn despawn_all<M: Component>(mut commands: Commands, roots: Query<Entity, With<M>>) {
    for e in roots.iter() {
        commands.entity(e).despawn();
    }
}

/// The digit keys numbered rows answer to: the Esc menu, the death and
/// disconnected screens, the hearth's take-back. Fixed rather than bound,
/// because each of those screens prints the number beside its row.
pub const DIGITS: [KeyCode; 9] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
];

/// Which numbered row's digit was pressed this frame, if any, among the
/// first `rows`.
pub fn digit_pressed(keyboard: &ButtonInput<KeyCode>, rows: usize) -> Option<usize> {
    DIGITS
        .iter()
        .take(rows)
        .position(|k| keyboard.just_pressed(*k))
}

/// One numbered row of a verb screen (the Esc menu, the disconnected
/// screen): `n  Name` over a dim detail line, with the screen's own marker
/// so its click handler can find it. The digit [`digit_pressed`] reads is the
/// number drawn here.
pub fn verb_row(
    parent: &mut bevy::ecs::relationship::RelatedSpawnerCommands<'_, ChildOf>,
    n: usize,
    name: &str,
    detail: &str,
    marker: impl Bundle,
) {
    parent.spawn((row(460.0), marker)).with_children(|b| {
        b.spawn(strong(format!("{n}  {name}"), 20.0, TEXT));
        b.spawn(label(detail.to_string(), 13.0, DIM));
    });
}

/// [`verb_row`] on one line, for the Esc menu: seven of the tall ones and the
/// lines over them ran off both ends of a 720 px window.
pub fn verb_line(
    parent: &mut bevy::ecs::relationship::RelatedSpawnerCommands<'_, ChildOf>,
    n: usize,
    name: &str,
    detail: &str,
    marker: impl Bundle,
) {
    parent
        .spawn((
            Button,
            Node {
                width: Val::Px(620.0),
                padding: UiRect::axes(Val::Px(16.0), Val::Px(9.0)),
                border: UiRect::all(Val::Px(1.0)),
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(ROW_IDLE),
            BorderColor::all(RULE),
            Hover::default(),
            marker,
        ))
        .with_children(|b| {
            b.spawn((
                strong(format!("{n}  {name}"), 18.0, TEXT),
                Node {
                    width: Val::Px(150.0),
                    ..default()
                },
            ));
            b.spawn((
                label(detail.to_string(), 13.0, DIM),
                super::binds::Keyed(detail.to_string()),
            ));
        });
}

/// Where a screen drawn over the running world stands: over the HUD and any
/// panel. Said, because two roots with no z are stacked by accident.
pub const SCREEN_Z: i32 = 20;

/// A full-screen column: the root every menu screen hangs off.
///
/// Absolute and 100% on both axes so it covers whatever is behind it — which
/// in the loading screen and the Esc menu is the world, still rendering.
pub fn screen(bg: Color) -> impl Bundle {
    (screen_node(), BackgroundColor(bg))
}

/// [`screen`]'s layout, on its own, so a screen that needs ONE field
/// different can spread it (`Node { padding: …, ..ui::SCREEN_NODE }`)
/// instead of restating a full-viewport centred column.
///
/// Split out when the death screen grew a map and needed one field moved.
/// ⚠ **The obvious way to do that does not work**: `(screen(bg),
/// Node { padding })` puts two `Node`s in one bundle, and Bevy 0.18 does
/// not merge or replace them — it **panics at spawn**, at runtime, from
/// inside a command queue, with the system name elided unless the `debug`
/// feature is on. `cargo build` and every headless gate stay green. So the
/// composable half is this function, and a screen that wants a variant
/// spreads it: `Node { padding: …, ..ui::screen_node() }`.
///
/// A function rather than a `const`, because `Node` holds types with
/// destructors and a `const Node` does not compile.
pub fn screen_node() -> Node {
    Node {
        position_type: PositionType::Absolute,
        width: Val::Percent(100.0),
        height: Val::Percent(100.0),
        flex_direction: FlexDirection::Column,
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        row_gap: Val::Px(10.0),
        ..default()
    }
}

/// A screen's own heading — `YOU DIED`, `DISCONNECTED`.
///
/// **Not the wordmark**, which is [`wordmark`] and is the game's identity
/// rather than a screen's. The two were the same call until the shell landed
/// and every screen's heading was the word GATES; they are different jobs, and
/// a screen that shouts its own name where the reference shouts what just
/// happened to you is a screen that has nothing to say.
pub fn title(text: &str) -> impl Bundle {
    (
        Text::new(text.to_string()),
        font_bold(58.0),
        TextColor(TITLE),
    )
}

/// A line of prose, in the regular face. The three colours above are the
/// whole vocabulary.
///
/// **There are twelve distinct sizes across the six files that draw text**
/// (58, 30, 26, 20, 17, 16, 15, 14, 13, 12, 11, 10) and that is not a
/// hierarchy, it is what twelve independent decisions look like. Collapsing
/// it to five steps is a real improvement and it is deliberately **not**
/// taken here: the sizes were budgeted against 720p (`DECISIONS.md`, "menu
/// skin v0" — the first cut clipped a column at both ends) and nothing in
/// this repo can photograph a panel, so moving them would be tuning a number
/// with the picture unavailable. `NOW.md` carries it behind the screenshot
/// tool that would make it checkable.
pub fn label(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (Text::new(text.into()), font(size), TextColor(color))
}

/// A line of type in the bold face — a label, a heading, a number, a verb.
/// The reference's default weight, and therefore the common case.
pub fn strong(text: impl Into<String>, size: f32, color: Color) -> impl Bundle {
    (Text::new(text.into()), font_bold(size), TextColor(color))
}

/// A wide clickable row — the intro screen's shard rows and the Esc menu's
/// verbs are the same object at the same width.
pub fn row(width_px: f32) -> impl Bundle {
    (
        Button,
        Node {
            width: Val::Px(width_px),
            padding: UiRect::axes(Val::Px(16.0), Val::Px(10.0)),
            border: UiRect::all(Val::Px(1.0)),
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(3.0),
            ..default()
        },
        BackgroundColor(ROW_IDLE),
        BorderColor::all(RULE),
        Hover::default(),
    )
}

// ---- the shell ------------------------------------------------------------
//
// **The five reference frames the operator pasted are one screen, not five.**
// Main menu, PLAY GAME, NEWS, INVENTORY and WORKSHOP all draw: a wordmark
// pinned top-left, a vertical nav column under it that never moves and never
// re-orders, and — for every entry except the bare menu — a tinted control
// panel plus a wide content pane filling the rest. Picking a nav entry swaps
// what is in those two columns and touches nothing else. That single fact is
// why their front end reads as one product and why ours read as five
// unrelated screens: we had five independent full-screen states, each
// centring its own column, each rebuilding its own title.
//
// So the shell is the thing worth copying, ahead of any individual screen.
// What is deliberately NOT copied is their nav's length — NEWS, INVENTORY,
// ITEM STORE, WORKSHOP and RUST+ are five entries with a live service behind
// each, and drawing a dead one is the greyed-row dishonesty `settings.rs`
// already refuses.

/// The scene behind the front end, and the scrim over it.
///
/// **The reference plays a video here** (operator, 2026-08-09: *"rust uses a
/// video for the background if thats what ur talking about"*) — which is a
/// correction worth writing down, because the note this replaces proposed
/// rendering the island live behind the menu and that is the expensive way to
/// get the cheap thing. A backdrop is *footage*: it has no camera to drive, no
/// streaming ring to keep fed, no `WorldId` to insert and tear down, and it
/// costs one texture.
///
/// **A still, and the shape is a frame index so motion is a drop-in.** Bevy
/// decodes no video and this repo is not adding a decoder for a title screen;
/// what it does decode is images, so a loop is a sequence of them and the
/// difference between one frame and sixty is which handle this node is
/// pointing at. Sizes, since they decide it: a 1280×720 JPEG is ~200 KB, so a
/// three-second loop at 20 fps is ~12 MB in the depot for a screen a player
/// looks at for four seconds. That trade is the operator's to make, not this
/// file's, and the still is what ships until it is made.
///
/// **Absent is a supported state.** `assets/menu/dusk.jpg` may simply not
/// be there — on a source checkout, in a trimmed depot — and the menu must
/// still be a menu. Bevy draws nothing for an unresolved image handle, so the
/// `BG` behind it is what shows through and the screen looks exactly like it
/// did before backdrops existed.
///
/// The scrim is not optional and is the half that makes it a menu rather than
/// a screenshot: the reference's own frame is dark enough that its nav reads
/// as white type on near-black, and the footage is texture rather than
/// subject.
#[derive(Resource)]
pub struct Backdrop(pub Handle<Image>);

/// Where the footage lives. One path, named once, so the loader and the
/// depot's packing list cannot drift.
///
/// `dusk.jpg` since 2026-10-21: the plate the browser page draws, so both
/// front ends open on the same beach.
pub const BACKDROP_PATH: &str = "menu/dusk.jpg";

/// Ask for it at `Startup`, beside the textures and the icons — it is wanted
/// on the very first screen after the splash, and warming it while the client
/// warms everything else is free time.
pub fn load_backdrop(mut commands: Commands, server: Res<AssetServer>) {
    commands.insert_resource(Backdrop(server.load(BACKDROP_PATH)));
}

pub fn backdrop(image: Handle<Image>) -> impl Bundle {
    (
        ImageNode::new(image),
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        // Behind every panel. A negative index rather than relying on spawn
        // order, because the shell's children are spawned by three different
        // functions and "first" is not a property any of them can promise.
        ZIndex(-2),
    )
}

/// The wash over the backdrop: the browser page's (`#scene .wash` and
/// `.vignette`), heavier on the left where the nav and the panel sit and at
/// the foot, so the sun on the water shows on the right. A flat scrim at one
/// alpha hid the footage everywhere to keep the nav legible in one place.
pub fn scrim() -> impl Bundle {
    let ink = |a: f32| Color::srgba(0.055, 0.051, 0.043, a);
    let stops = |s: &[(f32, f32)]| {
        s.iter()
            .map(|&(a, at)| ColorStop::new(ink(a), Val::Percent(at)))
            .collect::<Vec<_>>()
    };
    (
        Node {
            position_type: PositionType::Absolute,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            ..default()
        },
        BackgroundGradient(vec![
            LinearGradient::to_right(stops(&[
                (0.88, 0.0),
                (0.62, 24.0),
                (0.18, 56.0),
                (0.04, 100.0),
            ]))
            .into(),
            LinearGradient::to_bottom(stops(&[
                (0.45, 0.0),
                (0.0, 18.0),
                (0.0, 52.0),
                (0.84, 100.0),
            ]))
            .into(),
            RadialGradient::new(
                UiPosition::TOP_LEFT.at_percent(64.0, 40.0),
                RadialGradientShape::FarthestCorner,
                vec![
                    ColorStop::new(Color::NONE, Val::Percent(45.0)),
                    ColorStop::new(Color::srgba(0.0, 0.0, 0.0, 0.45), Val::Percent(100.0)),
                ],
            )
            .into(),
        ]),
        ZIndex(-1),
    )
}

/// The backdrop's slow push-in, the page's `drift`: 70 s one way, eased,
/// then back. The reference plays footage here; a still that moves reads as
/// footage where one that sits does not. Read off the app's clock, so a
/// rebuild of the screen does not restart it.
pub fn drift(t: f32) -> UiTransform {
    let leg = 70.0;
    let u = (t % (2.0 * leg)) / leg;
    let u = if u > 1.0 { 2.0 - u } else { u };
    let e = u * u * (3.0 - 2.0 * u);
    UiTransform {
        translation: Val2::percent(-1.4 * e, -0.8 * e),
        scale: Vec2::splat(1.0 + 0.07 * e),
        ..default()
    }
}

/// The Gates sigil, the wordmark's mark: the plate the window, the .exe and
/// the browser tab already wear (`crates/client/icon/`).
pub const SIGIL: Handle<Image> = uuid_handle!("6f0d1c8e-2f4a-4c7b-9a31-0d2b7c5e4a13");

/// The server list's favourite star, filled and hollow. Baked rather than
/// typed: the face has no ★ or ☆ and Bevy has no fallback font, so the
/// glyphs drew as an empty box. Two shapes rather than one tinted two ways,
/// so a starred row still reads as starred in a screenshot.
pub const STAR_ON: Handle<Image> = uuid_handle!("6f0d1c8e-2f4a-4c7b-9a31-0d2b7c5e4a14");
pub const STAR_OFF: Handle<Image> = uuid_handle!("6f0d1c8e-2f4a-4c7b-9a31-0d2b7c5e4a15");

/// Put [`SIGIL`], [`STAR_ON`] and [`STAR_OFF`] in `Assets<Image>` at
/// plugin-build time. On every target: the stars are desktop-only, but the
/// sigil is in the wordmark the browser's loading screen draws.
pub fn build_marks(app: &mut App) {
    let (side, sigil) = sigil_pixels();
    let mut images = app.world_mut().resource_mut::<Assets<Image>>();
    for (handle, side, px, what) in [
        (SIGIL, side, sigil, "the sigil"),
        (STAR_ON, STAR_TEX, star_pixels(true), "the filled star"),
        (STAR_OFF, STAR_TEX, star_pixels(false), "the hollow star"),
    ] {
        images
            .insert(handle.id(), mipped(side, px))
            .unwrap_or_else(|e| panic!("{what} could not be registered: {e}"));
    }
}

/// A square RGBA8 image with its mip chain: every mark here is drawn well
/// below its size, and a single level minified that far crawls.
fn mipped(side: u32, level0: Vec<u8>) -> Image {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::ImageSampler;
    use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

    // Level 0 first, then the chain: `Image::new` checks its data against
    // one level (`sheet::image` has the story).
    let chain = super::mipmap::chain(&level0, side, side, super::mipmap::Filter::Srgb);
    let mut img = Image::new(
        Extent3d {
            width: side,
            height: side,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        level0,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    img.data = Some(chain);
    img.texture_descriptor.mip_level_count = super::mipmap::levels(side, side);
    img.sampler = ImageSampler::linear();
    img
}

/// The sigil's side and RGBA8 pixels.
fn sigil_pixels() -> (u32, Vec<u8>) {
    let bytes: &[u8] = include_bytes!("../../icon/gates-256.png");
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().expect("the sigil is a PNG");
    let mut buf = vec![0; reader.output_buffer_size().expect("the sigil's size")];
    let frame = reader.next_frame(&mut buf).expect("the sigil decodes");
    buf.truncate(frame.buffer_size());
    assert_eq!(frame.width, frame.height, "the sigil is square");
    let px = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        other => panic!("the sigil is {other:?}, not RGB or RGBA"),
    };
    (frame.width, px)
}

/// The star textures' side, px. Drawn at 16.
const STAR_TEX: u32 = 64;

/// A five-point star, white on clear (tinted where it is drawn), filled or
/// as an outline, 4x4 supersampled.
fn star_pixels(filled: bool) -> Vec<u8> {
    use std::f32::consts::{FRAC_PI_2, PI};
    const SS: u32 = 4;
    let n = STAR_TEX as f32;
    let outer = 0.47 * n;
    let inner = 0.42 * outer;
    let stroke = 0.10 * n;
    // The bottom points sit at cos 36° of the radius, so the centre drops
    // to centre the star's box rather than its circle.
    let centre = Vec2::new(0.5 * n, 0.5 * n + 0.5 * (1.0 - 0.809) * outer);
    let pts: Vec<Vec2> = (0..10)
        .map(|i| {
            let a = -FRAC_PI_2 + i as f32 * PI / 5.0;
            let r = if i % 2 == 0 { outer } else { inner };
            centre + Vec2::new(a.cos(), a.sin()) * r
        })
        .collect();
    let edges = || pts.iter().zip(pts.iter().cycle().skip(1));
    let inside = |p: Vec2| {
        edges()
            .filter(|(a, b)| {
                (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x
            })
            .count()
            % 2
            == 1
    };
    let to_edge = |p: Vec2| {
        edges()
            .map(|(&a, &b)| {
                let ab = b - a;
                let t = ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0);
                (a + ab * t).distance(p)
            })
            .fold(f32::MAX, f32::min)
    };
    let mut px = Vec::with_capacity((STAR_TEX * STAR_TEX * 4) as usize);
    for y in 0..STAR_TEX {
        for x in 0..STAR_TEX {
            let mut hit = 0u32;
            for sy in 0..SS {
                for sx in 0..SS {
                    let p = Vec2::new(
                        x as f32 + (sx as f32 + 0.5) / SS as f32,
                        y as f32 + (sy as f32 + 0.5) / SS as f32,
                    );
                    if inside(p) && (filled || to_edge(p) < stroke) {
                        hit += 1;
                    }
                }
            }
            px.extend_from_slice(&[255, 255, 255, (hit * 255 / (SS * SS)) as u8]);
        }
    }
    px
}

/// The wordmark, top-left, at the size the reference draws its own: the
/// sigil, then the word.
pub fn wordmark() -> impl Bundle {
    (
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(12.0),
            ..default()
        },
        children![
            (
                ImageNode::new(SIGIL),
                Node {
                    width: Val::Px(44.0),
                    height: Val::Px(44.0),
                    ..default()
                },
            ),
            strong("GATES", 40.0, TITLE),
        ],
    )
}

/// The front end's wordmark: the same mark with the page's line under the
/// word (`.wordmark .on`).
pub fn wordmark_on(line: &str) -> impl Bundle {
    (
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(13.0),
            ..default()
        },
        children![
            (
                ImageNode::new(SIGIL),
                Node {
                    width: Val::Px(44.0),
                    height: Val::Px(44.0),
                    ..default()
                },
            ),
            (
                Node {
                    flex_direction: FlexDirection::Column,
                    row_gap: Val::Px(6.0),
                    ..default()
                },
                children![
                    (strong("GATES", 44.0, TITLE), TEXT_SHADOW),
                    strong(line.to_string(), 11.0, FAINT),
                ],
            ),
        ],
    )
}

/// One entry in the nav column.
///
/// **Dim at rest, bright when picked** — the reference's exact treatment, and
/// the reason its menu has no buttons on it: the type *is* the button, so the
/// screen carries no chrome it does not need. `Hover` handles the pointer,
/// and the colour a nav entry rests at is carried per entity because the
/// picked one must not be repainted on the way past it (the same reason
/// [`Hover`] exists at all).
pub fn nav_item(text: &str, picked: bool) -> impl Bundle {
    (
        Button,
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            padding: UiRect::axes(Val::Px(0.0), Val::Px(7.0)),
            ..default()
        },
        // Transparent, not a panel: the nav floats over the backdrop.
        BackgroundColor(Color::NONE),
        Hover::new(Color::NONE, Color::NONE),
        children![
            // The picked entry's green bar, out in the gutter: the page's
            // `::before`. Drawn clear on the rest so every label sits on the
            // same x — the bar's margins net to zero.
            (
                Node {
                    width: Val::Px(5.0),
                    height: Val::Px(22.0),
                    margin: UiRect::new(Val::Px(-15.0), Val::Px(10.0), Val::Px(0.0), Val::Px(0.0)),
                    ..default()
                },
                BackgroundColor(if picked { MARK } else { Color::NONE }),
            ),
            strong(text.to_string(), 26.0, nav_color(picked, false)),
        ],
    )
}

/// A nav label's colour: picked is brightest, the pointer lifts the rest.
pub fn nav_color(picked: bool, over: bool) -> Color {
    match (picked, over) {
        (true, _) => TITLE,
        (false, true) => TEXT,
        (false, false) => NAV_IDLE,
    }
}

/// The tinted control column — the reference's filter panel, its YOUR ITEMS
/// column, its resource header.
///
/// **Its tint is ours, and that is stated rather than hidden.** The
/// reference's is a warm red at low alpha over the blurred scene; the frames
/// that show it are not in the reference set, so it cannot be sampled the way
/// every colour in the palette above was, and inventing a number while
/// claiming a measurement is the failure mode `ART.md` exists to prevent.
/// This is [`PANEL`] — measured, off `crafting.png` — until a frame lands
/// beside it to re-derive from.
pub fn panel(width_px: f32) -> impl Bundle {
    (
        Node {
            width: Val::Px(width_px),
            // **No `height: 100%`, and that was a real bug rather than a
            // tidy-up.** A column inside a flex ROW already fills the cross
            // axis — `align-items: stretch` is the default — and the explicit
            // percentage resolved against the wrong box, so the panel ran
            // past the bottom of the window and everything pinned to its
            // end with `margin-top: auto` went with it. Measured: the store
            // pane's OPEN IN LAUNCHER button was not on the screen at all.
            flex_direction: FlexDirection::Column,
            row_gap: Val::Px(10.0),
            padding: UiRect::all(Val::Px(20.0)),
            border: UiRect::all(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(PANEL_BG),
        BorderColor::all(RULE),
    )
}

/// The wide content column beside it.
///
/// The right padding is not cosmetic slack: without it a right-aligned column
/// — the server list's PING — sits flush against the window edge, which reads
/// as a table that has been cut off rather than one that ends. The reference
/// leaves the same margin.
pub fn pane() -> impl Bundle {
    pane_with(false)
}

/// [`pane`] with no panel beside it (the store), so it draws its own left
/// edge; beside a panel the panel's edge is the shared one.
pub fn pane_with(left_edge: bool) -> impl Bundle {
    (
        Node {
            flex_grow: 1.0,
            // Stretched by the row, not sized by a percentage — see `panel`.
            flex_direction: FlexDirection::Column,
            border: UiRect::new(
                Val::Px(if left_edge { 1.0 } else { 0.0 }),
                Val::Px(1.0),
                Val::Px(1.0),
                Val::Px(1.0),
            ),
            ..default()
        },
        BackgroundColor(STAGE_BG),
        BorderColor::all(RULE),
    )
}

/// A group heading with the page's rule running out to the right of it
/// (`.group::after`).
pub fn group_rule(text: &str) -> impl Bundle {
    (
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(8.0),
            margin: UiRect::top(Val::Px(10.0)),
            flex_shrink: 0.0,
            ..default()
        },
        children![
            strong(text.to_string(), 12.0, FAINT),
            (
                Node {
                    flex_grow: 1.0,
                    height: Val::Px(1.0),
                    ..default()
                },
                BackgroundColor(RULE),
            ),
        ],
    )
}

/// The PLAY button — the one saturated control on the screen besides the
/// wordmark, as on the page (`.go`). `ready` false is the page's `.wait`:
/// nothing to join yet.
pub fn go(ready: bool) -> impl Bundle {
    let (idle, over) = if ready {
        (MARK, GO_HOVER)
    } else {
        (GO_WAIT, GO_WAIT)
    };
    (
        Button,
        Node {
            width: Val::Percent(100.0),
            height: Val::Px(64.0),
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            row_gap: Val::Px(4.0),
            flex_shrink: 0.0,
            ..default()
        },
        BackgroundColor(idle),
        Hover::new(idle, over),
        BoxShadow::new(
            Color::srgba(0.0, 0.0, 0.0, 0.35),
            Val::Px(0.0),
            Val::Px(10.0),
            Val::Px(0.0),
            Val::Px(30.0),
        ),
    )
}

/// The ink on [`go`]: dark on the green, light on the waiting olive.
pub fn go_ink(ready: bool) -> Color {
    if ready {
        GO_INK
    } else {
        Color::srgba(0.925, 0.941, 0.878, 0.9)
    }
}

/// A small heading over a group of controls — the reference's `PLAYER SLOTS`
/// and `WIPE SCHEDULE`.
pub fn group(text: &str) -> impl Bundle {
    (
        strong(text.to_string(), 12.0, FAINT),
        Node {
            margin: UiRect::top(Val::Px(6.0)),
            ..default()
        },
    )
}

/// Empty, and it eats whatever space is left.
///
/// **This replaces `margin-top: auto`, which did not work here.** An auto
/// margin absorbs a flex container's free space only when that container's
/// main size is definite, and every column in this shell gets its height by
/// being *stretched* by the row above it — so the bars pinned to the bottom
/// of a panel were laid out against content height and ended up past the
/// window. Measured: the store pane's OPEN IN LAUNCHER button, and the line
/// explaining it, were not on the screen at all, and the server browser's
/// CLEAR FILTERS sat ~45 px short of where it belonged. A sibling that grows
/// is the same intent with no dependency on how the parent got its height.
pub fn spacer() -> Node {
    Node {
        flex_grow: 1.0,
        ..default()
    }
}

/// Pin a node to the bottom of the panel it is in, `up` pixels clear of the
/// padding box.
///
/// **Absolute, because flex measurement could not be relied on here.** Three
/// attempts at the flex version failed in sequence and each failure was
/// invisible rather than wrong-looking: `margin-top: auto` under a *stretched*
/// parent, then a `flex_grow` spacer beside it, then `flex_shrink: 0` on the
/// bar. Tinting the spacer green showed why — it ran past the bottom edge of
/// the window, so the bar was being laid out off-screen rather than
/// mis-sized, and the panel's own height came out larger than the area it
/// draws in. An absolutely positioned child is measured against the padding
/// box directly, which is the one thing in that chain that is definite.
///
/// The caller supplies `up` per element rather than nesting them in a
/// wrapper, because a wrapper whose only content is text is exactly what
/// measured zero in attempt two.
pub fn pinned_bottom(up: f32, width_px: f32) -> Node {
    Node {
        position_type: PositionType::Absolute,
        left: Val::Px(16.0),
        bottom: Val::Px(up),
        width: Val::Px(width_px),
        ..default()
    }
}

/// The box a flat button occupies. Split out from [`button`] so a *pinned*
/// one can reposition it without ending up with two `Node`s in one bundle —
/// which is a hard panic in Bevy, not a warning.
fn button_node(width_px: f32) -> Node {
    Node {
        width: Val::Px(width_px),
        // An explicit height, not padding around a measured glyph: a node
        // sized only by text measurement can come out ZERO in an
        // intrinsic-sizing pass, which is one of the two things that put a
        // whole bottom bar off the screen (see `pinned_bottom`).
        height: Val::Px(BUTTON_H),
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        flex_shrink: 0.0,
        border: UiRect::all(Val::Px(1.0)),
        ..default()
    }
}

/// How tall a flat button is. Public so a caller pinning something *above*
/// one knows the offset without guessing.
pub const BUTTON_H: f32 = 34.0;

fn button_skin(accent: bool) -> (BackgroundColor, Hover, BorderColor) {
    (
        BackgroundColor(if accent { ACCENT } else { ROW_IDLE }),
        Hover::new(
            if accent { ACCENT } else { ROW_IDLE },
            if accent { ACCENT_HOVER } else { ROW_HOVER },
        ),
        BorderColor::all(if accent { Color::NONE } else { RULE }),
    )
}

/// A wide flat button — CLEAR FILTERS, REFRESH, OPEN IN LAUNCHER.
pub fn button(width_px: f32, accent: bool) -> impl Bundle {
    let (bg, hover, edge) = button_skin(accent);
    (Button, button_node(width_px), bg, hover, edge)
}

/// The same button, pinned to the bottom of its panel — see [`pinned_bottom`]
/// for why that is absolute rather than flexed.
pub fn pinned_button(width_px: f32, accent: bool, up: f32) -> impl Bundle {
    let (bg, hover, edge) = button_skin(accent);
    let mut node = button_node(width_px);
    node.position_type = PositionType::Absolute;
    node.left = Val::Px(16.0);
    node.bottom = Val::Px(up);
    (Button, node, bg, hover, edge)
}

/// A checkable filter row — the reference's radio group drawn as a mark plus
/// a label, because a filter that is a toggle should not draw a radio.
pub fn check(on: bool) -> impl Bundle {
    (
        Button,
        Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(9.0),
            padding: UiRect::axes(Val::Px(2.0), Val::Px(5.0)),
            ..default()
        },
        BackgroundColor(Color::NONE),
        Hover::new(Color::NONE, ROW_IDLE),
        children![(
            Node {
                width: Val::Px(13.0),
                height: Val::Px(13.0),
                border: UiRect::all(Val::Px(1.0)),
                ..default()
            },
            BackgroundColor(if on { ACCENT } else { Color::NONE }),
            BorderColor::all(RULE),
        )],
    )
}

/// A table row in the content pane — the server list's, and whatever comes
/// after it. Full width, hairline-separated, hovering as one object.
pub fn table_row() -> impl Bundle {
    (
        Button,
        Node {
            width: Val::Percent(100.0),
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            column_gap: Val::Px(10.0),
            padding: UiRect::axes(Val::Px(12.0), Val::Px(9.0)),
            border: UiRect::bottom(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(ROW_IDLE),
        BorderColor::all(RULE),
        Hover::default(),
    )
}

/// A fixed-width right-aligned column — `PLAYERS` and `PING`, header and cell
/// alike, so the two cannot drift apart by being sized independently.
pub fn column(width_px: f32) -> Node {
    Node {
        width: Val::Px(width_px),
        flex_direction: FlexDirection::Column,
        align_items: AlignItems::FlexEnd,
        ..default()
    }
}

/// A small square button — the `-` and `+` either side of a numeric setting.
pub fn stepper() -> impl Bundle {
    (
        Button,
        Node {
            width: Val::Px(30.0),
            height: Val::Px(26.0),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border: UiRect::all(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(ROW_IDLE),
        BorderColor::all(RULE),
        Hover::default(),
    )
}

/// A node the mouse wheel scrolls: the front end's grids and lists.
#[derive(Component)]
pub struct Scrolls;

/// Where the open page's scroll area was left, so the menu's full rebuild
/// (a landed fetch, a poll) does not throw the player back to the top.
#[derive(Resource, Default)]
pub struct ScrollMemo(pub f32);

/// A column that scrolls on the wheel, opening at `y`.
pub fn scroll_area(y: f32) -> impl Bundle {
    (
        Node {
            flex_grow: 1.0,
            min_height: Val::Px(0.0),
            flex_direction: FlexDirection::Column,
            overflow: Overflow::scroll_y(),
            ..default()
        },
        ScrollPosition(Vec2::new(0.0, y)),
        bevy::ui::RelativeCursorPosition::default(),
        Scrolls,
    )
}

/// How far one wheel notch moves a list, px.
const WHEEL_LINE_PX: f32 = 48.0;

/// The wheel, over whichever [`Scrolls`] node the pointer is on. Bevy lays
/// out a scroll area but does not drive one.
pub fn wheel(
    mut wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    mut memo: ResMut<ScrollMemo>,
    mut q: Query<
        (
            &mut ScrollPosition,
            &bevy::ui::RelativeCursorPosition,
            &ComputedNode,
        ),
        With<Scrolls>,
    >,
) {
    use bevy::input::mouse::MouseScrollUnit;
    let dy: f32 = wheel
        .read()
        .map(|e| match e.unit {
            MouseScrollUnit::Line => e.y * WHEEL_LINE_PX,
            MouseScrollUnit::Pixel => e.y,
        })
        .sum();
    if dy == 0.0 {
        return;
    }
    for (mut pos, cursor, node) in q.iter_mut() {
        if !cursor.cursor_over() {
            continue;
        }
        let max = (node.content_size().y - node.size().y).max(0.0) * node.inverse_scale_factor();
        pos.0.y = (pos.0.y - dy).clamp(0.0, max);
        memo.0 = pos.0.y;
    }
}
