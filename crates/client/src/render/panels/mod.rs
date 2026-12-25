//! The in-game menus, drawn.
//!
//! Distinct from `render::ui`, which is the chrome the full-screen MENU
//! screens share: `ui` is what a player sees *instead of* the world, this is
//! what they see *on top of* it. The palette below borrows `ui`'s type and
//! rules so the two read as one product.
//!
//! Three screens, one rule: **everything with arithmetic in it lives in
//! `crate::ui`** (pure, headless, gated by `crates/client/tests/ui.rs`) and
//! everything here is nodes, colours and pointer plumbing. That split is
//! `RENDER.md` §1's "Bevy draws, it does not decide" applied to the one
//! surface where it is easiest to break — a menu has a drag, a price and an
//! angle in it, and all three are testable only if they are not inside a
//! system.
//!
//! | screen | key | reference frame |
//! |---|---|---|
//! | inventory page | `Tab` (or `I`) toggles, `Q` switches, `Esc` closes | the reference `inventory.jpeg` |
//! | crafting page | `Q` toggles, `Tab` switches, `Esc` closes | the reference `crafting.png` |
//! | container | the inventory page, opened by the sim | `storageandtoolchest.jpeg` |
//! | hearth | the inventory page with the upkeep column (`hearth.rs`), opened by `E` | the reference's tool cupboard |
//! | build wheel | hold right, building plan in hand | the radial in the operator's second frame |
//! | hammer wheel | hold right, hammer in hand | the reference's second radial ("right click when equipped for more options") |
//!
//! ## Two things this deliberately does not do
//!
//! **It does not open under `--capture`.** These systems are registered only
//! on a non-capture run. A probe harness that could open a panel is a visual
//! gate whose frames depend on which key was last pressed, and the capture
//! path drives itself specifically so that nothing is ever halfway through
//! anything. The cost is that no gate photographs these panels — which is
//! the same hole `NOW.md` §0v item 3 names from the other side, since
//! `ci/gates.sh` does not build `--features render` at all.
//!
//! **It does not predict.** A drag draws a ghost under the cursor and sends
//! a move; the grids redraw from `ClientCore`'s authoritative view and never
//! from what the drag hoped would happen. The reference's own worst bug on
//! this verb is a container state that diverged from the server's, and the
//! cheapest way not to diverge is to have no second copy at all.

use bevy::prelude::*;

// Both search boxes share one cap — see `crate::ui::MAX_QUERY_CHARS`.
use crate::ui::MAX_QUERY_CHARS;

use crate::ui::craft::Cat;
use crate::ui::slots::Drag;
use sim_core::gather::ItemStack;

pub mod arc;
pub mod casino;
pub mod contacts;
pub mod craft;
pub mod hearth;
pub mod inv;
pub mod kit;
pub mod lore;
pub mod profile;
pub mod ring;
pub mod shop;
pub mod team;
pub mod tech;
pub mod turret;
pub mod vendor;
pub mod wheel;

/// Which menu is up. One at a time: the wheel is a hold and the inventory
/// is a toggle, so they cannot both be open without a rule about which one
/// the pointer belongs to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Panel {
    #[default]
    None,
    /// The `Tab` page: your pack and belt, your body, and on the right
    /// either quick craft or whatever you are looting (Rust's inventory).
    Inventory,
    /// The `Q` page: the crafting menu on its own — the category rail,
    /// the recipe grid, the detail pane and the queue (Rust's crafting).
    /// It was the top half of the inventory screen until 2026-09-25.
    Craft,
    /// The build wheel, up while right is held with the building plan.
    /// Latches its choice; releasing keeps it.
    Wheel,
    /// The hammer's wheel, up while right is held with the hammer.
    /// Latches nothing: releasing **fires** the hovered verb (`keys`),
    /// which is the two wheels' one deliberate difference.
    Hammer,
    /// The tech tree, opened by `E` at a workbench (tech tree v0). A
    /// toggle like the inventory, closed by Escape; Tab swaps to the
    /// inventory rather than stacking on it.
    Tech,
    /// A town kiosk's offers (`E` at a kiosk, `vendor.rs`).
    Vendor,
    /// A work's terminal (`E` at one, `arc.rs`): its quota, its tank.
    Work,
    /// The island's works and the act (`O`, `arc.rs`).
    Island,
    /// A speaker's topics and their answer (`E` at one, `lore.rs`).
    Talk,
    /// An inscription in the ancients' glyphs (`E` at one, `lore.rs`).
    Read,
    /// Your team and its verbs (`M`, `team.rs`): leave, promote, kick,
    /// join or decline an invite.
    Team,
    /// A player's vending machine (`E` at one, `shop.rs`): its offers, and
    /// for its owner's crew the editor. The machine is the open container.
    Shop,
    /// THE GATE's big wheel (`E` at a terminal, `casino.rs`): the colours,
    /// your stakes, the clock.
    BigWheel,
    /// One of THE GATE's slot machines (`E` at one, `casino.rs`).
    Slots,
    /// A player's profile card (`profile.rs`): a click on a name in the
    /// standings or the chat. Escape goes back to where the click was.
    Profile,
    /// The players you have met (`contacts.rs`, Rust's CONTACTS): the third
    /// button in the strip across the inventory and crafting pages.
    Contacts,
}

impl Panel {
    /// Does this panel own the pointer? A panel that does releases the
    /// cursor and takes look and movement away from `input::gather` — a
    /// player dragging an item is not also turning around.
    pub fn grabs_pointer(self) -> bool {
        !matches!(self, Panel::None)
    }

    /// This panel as `ui::nav` sees it.
    pub fn page(self) -> crate::ui::nav::Page {
        use crate::ui::nav::Page;
        match self {
            Panel::None => Page::Closed,
            Panel::Inventory => Page::Inventory,
            Panel::Craft => Page::Crafting,
            Panel::Island => Page::Island,
            Panel::Contacts => Page::Contacts,
            Panel::Team => Page::Team,
            Panel::Wheel
            | Panel::Hammer
            | Panel::Tech
            | Panel::Vendor
            | Panel::Work
            | Panel::Talk
            | Panel::Read
            | Panel::Shop
            | Panel::BigWheel
            | Panel::Slots
            | Panel::Profile => Page::Other,
        }
    }

    /// The panel a `ui::nav` answer lands on; `None` for `Other`, which no
    /// key or tab ever answers.
    pub fn of_page(page: crate::ui::nav::Page) -> Option<Panel> {
        use crate::ui::nav::Page;
        match page {
            Page::Closed => Some(Panel::None),
            Page::Inventory => Some(Panel::Inventory),
            Page::Crafting => Some(Panel::Craft),
            Page::Island => Some(Panel::Island),
            Page::Contacts => Some(Panel::Contacts),
            Page::Team => Some(Panel::Team),
            Page::Other => None,
        }
    }
}

/// Everything the menus hold that is not on the wire.
///
/// Note what is **not** here: no inventory, no container, no recipe list, no
/// queue. Those live in `ClientCore` and are read fresh every rebuild. What
/// is here is the player's own view state — which filter, which row, how
/// many — plus the change-detection snapshots that decide when to rebuild.
#[derive(Resource)]
pub struct Ui {
    pub panel: Panel,
    /// The drag in flight, if the pointer is down on a slot.
    pub drag: Option<Drag>,
    /// Left rail selection.
    pub cat: Cat,
    /// The search box's contents.
    pub query: String,
    /// Whether the search box has the keyboard. **Only while it does is a
    /// letter a letter**: Rust's search field is clicked into (and goes
    /// amber), and every other letter on these pages is a key — `Q` shuts
    /// the crafting page, `P` re-skins, `I` opens the pack. The box used to
    /// take every printable key the whole time the screen was up, which is
    /// why no letter could close anything.
    pub search_focus: bool,
    /// Starred recipes. A local latch — the reference's FAVOURITE is one
    /// too, and nothing on our wire carries a favourite.
    pub favs: Vec<u16>,
    /// The recipe the detail pane is showing.
    pub selected: Option<u16>,
    /// The quantity stepper, always ≥ 1.
    pub count: u16,
    /// The slot the inventory page's item card shows, `(CONT_*, slot)` —
    /// Rust's left-click select. Read live every redraw, so a slot that
    /// empties draws no card rather than a stale one.
    pub pick: Option<(u8, usize)>,
    /// How far the recipe grid is scrolled, px. Kept here because the grid
    /// is respawned on every redraw, and a fresh node scrolls to the top: a
    /// player who scrolled down and clicked a recipe was thrown back up to
    /// the first row on every click. Zeroed when the list itself changes
    /// (a new bucket or a new search), where the old offset means nothing.
    pub browser_scroll: f32,
    /// The skin the next craft of `selected` is minted in (skins v0): a
    /// catalog id, 0 for the item's own look. Reset with every new pick,
    /// the stepper's reason.
    pub skin: u16,
    /// The one line under the title that says what just happened — a
    /// refusal, a full action lane, a craft that went in. Never empty for
    /// long, and never silently empty: a panel that cannot say why it did
    /// nothing is the dark-panel defect.
    pub status: String,
    /// The wheel's latched choice: an index into `ui::build::SHAPES`.
    /// Latched rather than momentary, so releasing the wheel over nothing
    /// keeps what was chosen last.
    ///
    /// **There is no `material` beside it since 2026-08-07.** The blueprint
    /// places one rung and the hammer climbs the ladder, which is the
    /// reference's split — `ui::build::PLACE_MATERIAL` has the argument.
    pub shape: usize,
    /// Which segment the open wheel's pointer is over this frame — the
    /// shape wheel's (`ui::build::SHAPES`) or the hammer's
    /// (`ui::hammer::VERBS`), whichever is up. For the hammer's it is also
    /// what the release fires, which is why `keys` reads it before
    /// `wheel::track` clears it.
    pub hover: Option<usize>,
    /// The last grade bought on the hammer's wheel (`ui::hammer::picked`),
    /// which `U` repeats.
    pub last_grade: Option<u8>,
    /// The building skin picked for each grade on the hammer's wheel, by
    /// material (`ui::hammer::grade_skins`; 0 is the grade's own
    /// look). Kept per grade across wheel opens, as the reference does.
    pub grade_skin: [u8; 4],
    /// The tech tree's selected node — a recipe index, the sidebar's
    /// subject (tech tree v0).
    pub tech_sel: Option<u16>,
    /// The rung of the bench the tree was opened at: the highest tab, and
    /// the rung the panel's reach check holds it to (`keys` closes the tree
    /// when no bench that high stands within the station radius). The sim
    /// still re-derives the demanded rung per node.
    pub tech_tier: u8,
    /// The tab on show — one bench tier's tree, `1..=tech_tier`
    /// (`ui::techtree::tabs`). Opens on the bench's own tier.
    pub tech_tab: u8,
    /// The kiosk (= vendor index) the vendor panel shows.
    pub vendor: u8,
    /// The work the work panel shows.
    pub work: u8,
    /// The speaker the talk panel shows, and the stone the read panel does.
    pub talk: u8,
    pub read: u8,
    /// The island page's tab: 0 the works, 1 the journal.
    pub island_tab: u8,
    /// The panel Escape goes back to from a profile card: the island, when
    /// the card was opened from its standings.
    pub profile_back: Panel,
    /// The card was opened from the chat composer, which had already let the
    /// pointer go: take it back when the last panel shuts, as closing chat
    /// does (`profile::relock`).
    pub profile_relock: bool,
    /// The contacts page: which ones it lists, the one picked (a wallet),
    /// and which page of cards.
    pub contacts_filter: crate::contacts::Filter,
    pub contacts_sel: Option<String>,
    pub contacts_page: usize,
    /// The note being written on a contact, `(wallet, draft)`: while it is
    /// `Some` the note box has the keyboard, the search box's rule. Enter
    /// sets `note_save`, which `contacts::clicks` writes to the book.
    pub contact_note: Option<(String, String)>,
    pub note_save: bool,
    /// When this client saw the open research table start (research table
    /// v1) — the wait bar's clock, fed every frame by `inv::table_clock`.
    /// `ui::research::TableClock` says why a start has to be SEEN.
    pub table_clock: crate::ui::research::TableClock,
    /// Rebuild the panel's node tree on the next frame.
    pub dirty: bool,
    /// A sound the last press asked for (an item set down, dropped, the
    /// craft started), played and cleared by `audio::panel_sounds`.
    pub sound: Option<crate::sound::Cue>,
    /// When the open panel opened (`Time::elapsed_secs`), for [`pop_in`].
    pub opened: f32,
    /// The kiosk's per-row counts, by offer index (`vendor::VEND_MAX`).
    pub vend_n: [u8; sim_core::limits::MAX_VEND_OFFERS],
    /// The vending machine the shop panel shows (its box key), whether the
    /// server has been seen showing it, the editor's draft `(item, lot,
    /// price)` per row and the machine they were drafted from, and the last
    /// shop answer read (`shop::sync_status`).
    pub shop_key: u32,
    pub shop_open_seen: bool,
    pub shop_draft: [(u16, u16, u16); sim_core::limits::SHOP_ROWS],
    pub shop_draft_key: u32,
    pub shop_seq: u32,
    /// The casino (`casino.rs`): the slot machine open, its multiplier, the
    /// wheel's stake (an index into its stepper), and the bet, pay and spin
    /// answers already read.
    pub slot_machine: u8,
    pub slot_mult: u8,
    pub wheel_stake: u8,
    pub casino_seq: (u32, u32, u32),
    /// Whether the wheel's bets were open at the last look, so the panel
    /// redraws its BET buttons as the window turns.
    pub casino_open: bool,
    /// The sleeping bag being given, `(cx, cz, level)`, while the TEAM screen
    /// is up for it (`E` on your own bag, `verbs::use_aimed`): each
    /// teammate's row carries a GIVE BAG button. Cleared when the screen
    /// shuts (`team::clicks`), so `M` opens the plain screen.
    pub bag_give: Option<(u16, u16, u8)>,
    /// Change detection against the core. A menu that rebuilt every frame
    /// would allocate a node tree per frame for a screen that changes when
    /// a player clicks — so the rebuild is driven by these snapshots, and
    /// a still screen costs one comparison.
    pub(crate) seen: Seen,
}

/// The core state the open panel last drew, so a rebuild happens when it
/// changes and not otherwise.
#[derive(Default)]
pub(crate) struct Seen {
    /// `(item, count, cond)` per slot. **Condition is in the key**, and it
    /// was not until the durability pip landed: a panel that redraws on
    /// `(item, count)` alone cannot see a tool wear, so the bar it drew
    /// would keep claiming a condition the stack no longer has. Nothing
    /// wears while this screen is open in v0 — you cannot swing through it
    /// — so this is not a defect being fixed but the door being shut before
    /// repair or wear-on-hit walks through it.
    ///
    /// **And the skin** (skins v0), for condition's reason one field on: a
    /// re-skin changes nothing else about a slot, so a key without it would
    /// leave the old look drawn.
    pub inv: [ItemStack; sim_core::limits::INV_SLOTS],
    pub cont: [ItemStack; sim_core::limits::INV_SLOTS],
    /// The **body**, watched separately from `cont` since the two views
    /// split (`NOW.md` §0eq item 4). It has to be here rather than
    /// folded into `cont`: the wear panel is drawn on every inventory
    /// screen now, so a helmet arriving on a head while no ground
    /// container is open changes nothing else on this list, and the
    /// paperdoll would keep drawing the slot it had before.
    pub worn: [ItemStack; sim_core::limits::WEAR_SLOTS],
    /// The owned skin set and how much of the skin catalog has dripped: the
    /// craft panel's picker draws from both.
    pub skins_owned: sim_core::skin::SkinSet,
    /// `ClientCore::skins_gen` at the last redraw: any catalog drip,
    /// a reprice included.
    pub skins_have: u32,
    pub cont_kind: u8,
    pub cont_handle: u32,
    pub jobs: [(u8, u8); sim_core::limits::CRAFT_QUEUE],
    pub jobs_count: u8,
    pub recipes_have: u16,
    pub pieces_have: u16,
    pub deploys_have: u16,
    pub hammer_target: Option<crate::ui::structure::Target>,
    /// The blueprint mask (tech tree v0). Without it a node clicked to
    /// `Known` only redraws because the junk left `inv` — and a FREE
    /// node, which content permits, would not redraw at all.
    pub known: u128,
    /// The research drip's watermark, `recipes_have`'s reason exactly.
    pub research_have: u16,
    /// Whether the open container is lit — a research table running
    /// (research table v1), a camp fire burning. Its slots do not change
    /// when it starts, only the lit bit does, so without this the table's
    /// line would keep saying PRESS BEGIN over a table that had begun and
    /// a fire's switch would keep saying TURN ON over a fire that burns.
    pub cont_lit: bool,
    /// `ClientCore::arc.gen` at the last redraw: a work's row or state
    /// arriving (the work and island screens draw from it).
    pub arc_gen: u32,
    /// `ClientCore::lore.gen` at the last redraw: a place, an answer, a dial
    /// or a glyph arriving.
    pub lore_gen: u32,
    /// `ClientCore::standings_gen` at the last redraw: a board arriving.
    pub standings_gen: u32,
    /// `ClientCore::team_gen` at the last redraw: the team changing.
    pub team_gen: u32,
    /// `ClientCore::bank_gen` at the last redraw: the way out moving.
    pub bank_gen: u32,
    /// `ClientCore::shop_gen` at the last redraw: a machine's offers or a
    /// shop answer arriving.
    pub shop_gen: u32,
    /// `ClientCore::turret_gen` at the last redraw: a turret's list moving.
    pub turret_gen: u32,
    /// `ClientCore::casino_gen` at the last redraw.
    pub casino_gen: u32,
    /// The profile card's and the friends list's generations at the last
    /// redraw: a read landing, or a friends op answering.
    pub profile_gen: (u64, u64),
    /// `render::contacts::Contacts::gen` at the last redraw.
    pub contacts_gen: u64,
    /// The latched hearth stock ack — address, live rows, rows — so the
    /// hearth's column redraws when a feed, a take or the decay moves it.
    pub stock: StockSeen,
}

/// The hearth stock ack as `Seen` keys it: address, live rows, rows.
pub(crate) type StockSeen = (
    (u16, u16, u8),
    u8,
    [(u16, u32, u32); sim_core::limits::HEARTH_STOCK_ROWS],
);

impl Default for Ui {
    fn default() -> Self {
        Self {
            panel: Panel::None,
            drag: None,
            cat: Cat::All,
            query: String::new(),
            search_focus: false,
            favs: Vec::new(),
            selected: None,
            count: 1,
            pick: None,
            browser_scroll: 0.0,
            skin: 0,
            status: String::new(),
            shape: 0,
            hover: None,
            last_grade: None,
            grade_skin: [0; 4],
            tech_sel: None,
            tech_tier: 1,
            vendor: 0,
            work: 0,
            talk: 0,
            read: 0,
            island_tab: 0,
            profile_back: Panel::None,
            profile_relock: false,
            contacts_filter: crate::contacts::Filter::All,
            contacts_sel: None,
            contacts_page: 0,
            contact_note: None,
            note_save: false,
            tech_tab: 1,
            table_clock: crate::ui::research::TableClock::default(),
            dirty: false,
            sound: None,
            opened: 0.0,
            vend_n: [1; sim_core::limits::MAX_VEND_OFFERS],
            shop_key: 0,
            shop_open_seen: false,
            shop_draft: [(0, 1, 1); sim_core::limits::SHOP_ROWS],
            shop_draft_key: 0,
            shop_seq: 0,
            slot_machine: 0,
            slot_mult: 1,
            wheel_stake: 2,
            casino_seq: (0, 0, 0),
            casino_open: false,
            bag_give: None,
            seen: Seen::default(),
        }
    }
}

impl Ui {
    /// Say something on the status line and redraw it.
    pub fn say(&mut self, what: impl Into<String>) {
        self.status = what.into();
        self.dirty = true;
    }
}

/// A button that lights while the pointer is on it: `ui`'s, so a panel and
/// a menu cannot light differently. The panels had no hover state at first,
/// and nothing on them answered the pointer until a click round-tripped
/// through a redraw.
pub use super::ui::Hover;

/// The card a panel draws on. [`pop_in`] grows it in as the panel opens.
#[derive(Component)]
pub struct PanelBody;

/// How long a panel takes to arrive, seconds.
const POP_S: f32 = 0.14;
/// What a panel grows from.
const POP_FROM: f32 = 0.965;

/// A panel opening grows its card in from a hair small and fades its scrim
/// up, over [`POP_S`]. Timed from the OPEN, not from the spawn: every panel
/// is despawned and rebuilt when what it draws changes (`rebuild`), and a
/// card that popped on every rebuild would twitch on every click.
pub fn pop_in(
    time: Res<Time>,
    mut ui: ResMut<Ui>,
    mut last: Local<Panel>,
    mut settled: Local<bool>,
    mut bodies: Query<&mut UiTransform, With<PanelBody>>,
    mut roots: Query<&mut BackgroundColor, With<PanelRoot>>,
) {
    let now = time.elapsed_secs();
    if ui.panel != *last {
        if *last == Panel::None {
            ui.opened = now;
            *settled = false;
        }
        *last = ui.panel;
    }
    if *settled {
        return;
    }
    let t = ((now - ui.opened) / POP_S).clamp(0.0, 1.0);
    let k = crate::ui::ease::out_cubic(t);
    let scale = Vec2::splat(POP_FROM + (1.0 - POP_FROM) * k);
    for mut xf in &mut bodies {
        xf.scale = scale;
    }
    let scrim = SCRIM.with_alpha(SCRIM.alpha() * (0.35 + 0.65 * k));
    for mut bg in &mut roots {
        // Only the panels' own scrim fades, and it lands on SCRIM itself on
        // the last step. It used to skip that step (the last write was the
        // previous frame's partial alpha, and nothing finished it), so a
        // slow frame left the world barely dimmed until the next redraw.
        if bg.0.with_alpha(SCRIM.alpha()) == SCRIM && bg.0 != scrim {
            bg.0 = scrim;
        }
    }
    *settled = t >= 1.0;
}

/// The HUD under a page steps aside: the compass and the arc banner under
/// anything but a wheel (the strip sits where they do, and a tall panel's
/// heading — Rust hides its compass the same way), the hotbar on the inventory page, whose belt row stands in its
/// place, and under any panel or wheel the crosshair, the prompt and the
/// hand's line: the mouse is the panel's, and none of the three is true of it.
/// The Esc menu and the settings take the top and the hand's marks too, and
/// whoever the crown took has no belt and no need of a warning. (Nor hands:
/// `mods::draw` puts those away, the one writer of the rig's visibility.)
#[allow(clippy::type_complexity)]
pub fn hud_under_pages(
    ui: Res<Ui>,
    screen: Res<State<super::Screen>>,
    mut top: Query<&mut Visibility, With<super::hud::HudTop>>,
    mut bar: Query<&mut Visibility, (With<super::hud::HotbarRow>, Without<super::hud::HudTop>)>,
    mut hand: Query<
        &mut Visibility,
        (
            With<super::hud::HudHand>,
            Without<super::hud::HotbarRow>,
            Without<super::hud::HudTop>,
        ),
    >,
    crown: Option<Res<super::crown::Crown>>,
    mut body: Query<
        &mut Visibility,
        (
            With<super::hud::HudVitals>,
            Without<super::hud::HudHand>,
            Without<super::hud::HotbarRow>,
            Without<super::hud::HudTop>,
        ),
    >,
) {
    let page = ui.panel.page();
    let taken = crown.is_some_and(|c| c.ride().is_some());
    let show = |hidden: bool| {
        if hidden {
            Visibility::Hidden
        } else {
            Visibility::Inherited
        }
    };
    let away = matches!(
        screen.get(),
        super::Screen::Paused | super::Screen::Settings
    );
    // A wheel leaves the sky; every other panel wants the room.
    let wheel = matches!(ui.panel, Panel::None | Panel::Wheel | Panel::Hammer);
    let want_top = show(away || !wheel);
    for mut v in &mut top {
        if *v != want_top {
            *v = want_top;
        }
    }
    let want_bar = show(taken || page == crate::ui::nav::Page::Inventory);
    for mut v in &mut bar {
        if *v != want_bar {
            *v = want_bar;
        }
    }
    let want_hand = show(taken || away || ui.panel != Panel::None);
    for mut v in &mut hand {
        if *v != want_hand {
            *v = want_hand;
        }
    }
    let want_body = show(taken);
    for mut v in &mut body {
        if *v != want_body {
            *v = want_body;
        }
    }
}

/// What a cell is called, for [`tooltip`]: set on a filled inventory slot,
/// a recipe and a queue job when they are built.
///
/// **A cell is a picture, and a picture you do not recognise is a
/// question** a 44 px cell has no room to answer. Rust answers it with the
/// item's name on its info panel; this answers it under the pointer.
#[derive(Component, Clone)]
pub struct Tip(pub String);

/// The tooltip's box and its line — one of each, spawned with the
/// inventory screen and moved to the pointer by [`tooltip`].
#[derive(Component)]
pub struct TipBox;
#[derive(Component)]
pub struct TipText;

/// Put the hovered cell's name beside the pointer, or hide it. Not during a
/// drag: the thing in your hand is already captioned (`inv::spawn_ghost`).
#[allow(clippy::type_complexity)]
pub fn tooltip(
    ui: Res<Ui>,
    window: Query<&Window, With<bevy::window::PrimaryWindow>>,
    scale: Res<UiScale>,
    tips: Query<(&Interaction, &Tip, Option<&inv::SlotCell>)>,
    mut boxes: Query<(&mut Node, &ComputedNode), With<TipBox>>,
    mut texts: Query<&mut Text, With<TipText>>,
) {
    let Ok((mut node, computed)) = boxes.single_mut() else {
        return;
    };
    let tip = if ui.drag.is_some() {
        None
    } else {
        tips.iter()
            .find(|(i, _, _)| matches!(i, Interaction::Hovered))
            // The slot the item card is showing needs no second caption.
            .filter(|(_, _, c)| c.is_none_or(|c| ui.pick != Some((c.kind, c.slot))))
            .map(|(_, t, _)| t)
    };
    let win = window.single().ok();
    let at = win.and_then(|w| {
        crate::render::ui::cursor(w, &scale).map(|p| (p, w.width() / scale.0, w.height() / scale.0))
    });
    let (Some(tip), Some((p, w, h))) = (tip, at) else {
        if node.display != Display::None {
            node.display = Display::None;
        }
        return;
    };
    if let Ok(mut text) = texts.single_mut() {
        if text.0 != tip.0 {
            text.0.clone_from(&tip.0);
        }
    }
    // Below and right of the pointer, flipped to the other side of it where
    // that would run off the window — measured off last frame's layout.
    let size = computed.size() * computed.inverse_scale_factor();
    let x = if p.x + 14.0 + size.x > w - 4.0 {
        p.x - 10.0 - size.x
    } else {
        p.x + 14.0
    };
    let y = if p.y + 18.0 + size.y > h - 4.0 {
        p.y - 8.0 - size.y
    } else {
        p.y + 18.0
    };
    if node.left != Val::Px(x) {
        node.left = Val::Px(x);
    }
    if node.top != Val::Px(y) {
        node.top = Val::Px(y);
    }
    if node.display != Display::Flex {
        node.display = Display::Flex;
    }
}

/// The tooltip's nodes, hidden until [`tooltip`] has something to say.
pub fn spawn_tip(root: &mut ChildSpawnerCommands) {
    root.spawn((
        TipBox,
        Node {
            position_type: PositionType::Absolute,
            padding: UiRect::axes(Val::Px(7.0), Val::Px(3.0)),
            border: UiRect::all(Val::Px(1.0)),
            display: Display::None,
            ..default()
        },
        BackgroundColor(Color::srgba(0.09, 0.085, 0.075, 0.96)),
        BorderColor::all(LINE),
        GlobalZIndex(45),
        Pickable::IGNORE,
    ))
    .with_children(|b| {
        b.spawn((
            TipText,
            Text::new(""),
            font_bold(12.0),
            TextColor(TEXT),
            Pickable::IGNORE,
        ));
    });
}

/// A button in the strip across the top of both pages: the page it opens.
#[derive(Component)]
pub struct TabGo(pub Panel);

/// The strip's buttons at rest and lit — Rust's: a lighter grey than the
/// cells, translucent, with no edge, so the strip reads as navigation and
/// not as three more slots.
const STRIP_BG: Color = Color::srgba(0.345, 0.333, 0.310, 0.74);
const STRIP_HOT: Color = Color::srgba(0.455, 0.439, 0.408, 0.88);

/// The strip across the top of every page — Rust's CONTACTS · CRAFTING ·
/// CLAN, ours ISLAND · CRAFTING · TEAM, with the page you are on handing its
/// seat to INVENTORY (`ui::nav::strip`). Each button carries its key on its
/// right, where Rust puts the button's glyph: the keys are the faster way
/// back, and a button that teaches its key teaches it.
pub fn page_tabs(root: &mut ChildSpawnerCommands, ui: &Ui) {
    use crate::ui::nav;
    let open = ui.panel.page();
    root.spawn(Node {
        flex_direction: FlexDirection::Row,
        column_gap: Val::Px(STRIP_GAP),
        ..default()
    })
    .with_children(|row| {
        if !nav::has_strip(open) {
            return;
        }
        for page in nav::strip(open) {
            let Some(panel) = Panel::of_page(page) else {
                continue;
            };
            row.spawn((
                Button,
                TabGo(panel),
                Node {
                    width: Val::Px(STRIP_BUTTON_W),
                    height: Val::Px(STRIP_BUTTON_H),
                    padding: UiRect::horizontal(Val::Px(14.0)),
                    justify_content: JustifyContent::SpaceBetween,
                    align_items: AlignItems::Center,
                    ..default()
                },
                BackgroundColor(STRIP_BG),
                Hover::on(STRIP_BG).hot(STRIP_HOT),
            ))
            .with_children(|t| {
                t.spawn((
                    Text::new(nav::label(page)),
                    font_bold(17.0),
                    TextColor(TEXT),
                    Pickable::IGNORE,
                ));
                t.spawn((
                    Text::new(nav::key_hint(page)),
                    font_bold(11.0),
                    TextColor(TEXT_DIM),
                    super::binds::Keyed(nav::key_hint(page).to_string()),
                    Pickable::IGNORE,
                ));
            });
        }
    });
}

/// One strip button, px: wide enough for INVENTORY and its key at 720p,
/// three of them well inside the narrowest window.
pub const STRIP_BUTTON_W: f32 = 176.0;
pub const STRIP_BUTTON_H: f32 = 34.0;
const STRIP_GAP: f32 = 10.0;
/// The strip end to end, px: one button per page but the open one.
pub const STRIP_W: f32 = {
    let n = crate::ui::nav::SEATS.len() as f32;
    n * STRIP_BUTTON_W + (n - 1.0) * STRIP_GAP
};

/// Where the strip across the top of both pages sits, px from the top of the
/// window. **Pinned**, so the button to the other page is where the last
/// page's was: the crafting page is taller than the inventory page, and
/// centring each page whole put the button 60 px apart on the two, so it
/// jumped out from under the pointer that had just clicked it. Rust's strip
/// does not move either.
pub const STRIP_TOP_PX: f32 = 64.0;
/// The foot of the window the HUD's hotbar owns, px. A page's body is
/// centred in the room between the strip and it.
pub const HOTBAR_CLEAR_PX: f32 = 64.0;

/// The frame both pages share: the scrim, the strip pinned at the top, and
/// under it the status line over the page's `body`, centred in the room
/// that is left.
pub fn page_root(commands: &mut Commands, ui: &Ui, body: impl FnOnce(&mut ChildSpawnerCommands)) {
    page_frame(commands, ui, Seat::Centre, true, body);
}

/// Where a page's body sits in the room under the strip.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Seat {
    /// Centred between the strip and the HUD's hotbar.
    Centre,
    /// Standing on the foot of the window, where the hotbar was: the
    /// inventory page, whose belt row IS the hotbar while it is up (the HUD's
    /// steps aside, `hud_under_pages`). Anchored at the foot, so the item
    /// card grows upward and never shoves the grids out from under the
    /// pointer that clicked.
    OnHotbar,
}

/// The foot a [`Seat::OnHotbar`] page keeps clear, px: the hint line's
/// breathing room off the window's edge.
const FOOT_PX: f32 = 6.0;

/// [`page_root`] with its two choices open: where the body sits
/// ([`Seat`]), and whether the frame draws the status line (a kit card draws
/// its own, in its header).
pub fn page_frame(
    commands: &mut Commands,
    ui: &Ui,
    seat: Seat,
    status: bool,
    body: impl FnOnce(&mut ChildSpawnerCommands),
) {
    let (justify, foot) = match seat {
        Seat::Centre => (JustifyContent::Center, HOTBAR_CLEAR_PX),
        Seat::OnHotbar => (JustifyContent::FlexEnd, FOOT_PX),
    };
    commands
        .spawn((
            PanelRoot,
            Node {
                position_type: PositionType::Absolute,
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: UiRect {
                    top: Val::Px(STRIP_TOP_PX),
                    bottom: Val::Px(foot),
                    ..default()
                },
                row_gap: Val::Px(8.0),
                ..default()
            },
            BackgroundColor(SCRIM),
        ))
        .with_children(|root| {
            page_tabs(root, ui);
            root.spawn((
                PanelBody,
                Node {
                    flex_grow: 1.0,
                    // Held to the room under the strip rather than grown to
                    // its content, so a kit card's `max_height` has a height
                    // to be a share of (the island page ran over the hotbar).
                    min_height: Val::Px(0.0),
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    justify_content: justify,
                    row_gap: Val::Px(8.0),
                    ..default()
                },
            ))
            .with_children(|zone| {
                if status {
                    status_line(zone, ui);
                }
                body(zone);
            });
            spawn_tip(root);
        });
}

/// The one line under the tabs that says what just happened (`Ui::status`).
/// Always drawn, even empty: a line that appears and disappears makes the
/// page jump when it does.
pub fn status_line(root: &mut ChildSpawnerCommands, ui: &Ui) {
    root.spawn((
        Text::new(if ui.status.is_empty() {
            " ".into()
        } else {
            ui.status.clone()
        }),
        font(13.0),
        TextColor(STATUS),
    ));
}

/// The root of whichever panel is open. Despawned wholesale on a rebuild —
/// the same shape `menu::rebuild_on_new_rows` uses, and for the same reason:
/// a screen rebuilt from one function cannot drift from itself.
#[derive(Component)]
#[require(GlobalZIndex(PANEL_Z))]
pub struct PanelRoot;

/// Over the HUD, said outright: two roots with no z are stacked in whatever
/// order their archetypes were made, and the HUD's banner came out over a
/// stall's heading.
pub const PANEL_Z: i32 = 10;
const _: () = assert!(PANEL_Z < super::ui::SCREEN_Z);

/// The stack under the cursor while a drag is in flight. Its own root, not
/// part of `PanelRoot`, so a rebuild underneath it does not make the thing
/// in your hand flicker.
#[derive(Component)]
pub struct GhostRoot;

// ---- the palette ---------------------------------------------------------
// **Type and rules come from `render::ui`, the menu chrome's palette**, so a
// player who opens the Esc menu and then their inventory is reading the same
// product. Only what a panel needs and a full-screen menu does not is
// declared here — a panel is drawn OVER a lit world, so it owns the
// translucency and the cell states, and nothing else. Proposed defaults,
// `DECISIONS.md` §open "menu skin v0".

// The FACE comes from there too, and for a stronger reason than the colours:
// a panel drawn in a different typeface from the Esc menu behind it does not
// read as the same product at all. `ui::font_bold` is the common case — the
// reference game's own UI default is `RobotoCondensed-Bold.ttf` — and
// `ui::font` is for prose.
pub use super::ui::{font, font_bold, ACCENT, DIM as TEXT_DIM, RULE as LINE, TEXT};

/// Panel body — `#2b2723` off `crafting.png`'s recipe grid. Nearly opaque,
/// so text over a lit world stays readable; the reference's is translucent
/// over a *blurred* world, which we do not have and which is what lets it
/// sit lower.
pub const PANEL_BG: Color = Color::srgba(0.169, 0.153, 0.137, 0.97);
/// An inventory-page region (your body, your pack, quick craft, what you
/// are looting): Rust draws these with no frame at all, the heading and
/// the cells over the dimmed world, and so does this. One constant so the
/// regions agree if they ever take a ground again.
pub const REGION_BG: Color = Color::NONE;
/// The screen-wide scrim behind a panel: near-black, Rust's. 0.88 rather
/// than the 0.72 it was because Bevy blends UI in linear light, where 0.72
/// took a sunlit beach from 0.55 to 0.31 — the world read through every
/// page at half strength. At 0.88 it sits near 0.2, there but out of the way.
pub const SCRIM: Color = Color::srgba(0.047, 0.041, 0.035, 0.88);
/// An empty cell. The reference's grid cells are the panel with a hairline,
/// not a lighter block — the ITEM is what carries the value there, which is
/// why our text-only cells need more separation than its do.
pub const CELL_BG: Color = Color::srgba(0.220, 0.204, 0.184, 0.92);
/// A cell holding something — `#47433c`, the detail pane's value.
pub const CELL_FULL: Color = Color::srgba(0.278, 0.263, 0.235, 0.96);
/// The cell the pointer is over, and the drag's source.
pub const CELL_HOVER: Color = Color::srgba(0.369, 0.353, 0.329, 0.98);
/// The slot the item card is showing (`Ui::pick`): a step up from a full
/// cell, under a light edge.
pub const CELL_PICK: Color = Color::srgba(0.333, 0.322, 0.290, 0.97);
pub const LINE_PICK: Color = Color::srgba(0.90, 0.88, 0.82, 0.85);
/// The belt slot in your hand — Rust's selection blue (≈#1F5D8D), filled,
/// on the HUD's hotbar and on the inventory's belt row alike.
pub const CELL_SEL: Color = Color::srgba(0.122, 0.365, 0.553, 0.88);
/// A filled cell holding a **blueprint** (research table v1): the paper's
/// blue, under the picture of the thing it teaches — the reference draws a
/// blueprint as its item on blueprint paper, and a sheet on the stone-grey
/// every other stack wears would read as the item itself.
pub const PAPER_BG: Color = Color::srgba(0.141, 0.259, 0.412, 0.96);
/// The status line's ink on every page — what just happened, refusals
/// included. One colour everywhere: it was green on the pages (the station
/// badge's, so a refusal read as an approval), amber on the cards and grey
/// on the kiosk.
pub const STATUS: Color = Color::srgba(0.93, 0.87, 0.70, 0.95);
/// The one hot line: a selected cell, the head of the queue, an armed button.
pub const LINE_HOT: Color = Color::srgba(0.98, 0.86, 0.55, 0.95);
/// A price the player cannot pay, and the reference's own colour for it.
pub const TEXT_SHORT: Color = Color::srgb(0.86, 0.36, 0.30);
/// The station badge — `#9abc5c`, the green of `WORKBENCH LEVEL 1 REQUIRED`.
/// It was a mustard yellow, which is not a colour on the reference panel.
pub const BADGE: Color = Color::srgb(0.604, 0.737, 0.361);

// ---- the three vitals, measured off `crafting.png`'s bottom-right stack --
//
// Health, water, food. The reference draws them as **filled bars with an
// icon**, not as text, and these are the fills.
/// Health — `#8cb640`.
pub const VITAL_HP: Color = Color::srgb(0.549, 0.714, 0.251);
/// Water — `#4e97d0`.
pub const VITAL_WATER: Color = Color::srgb(0.306, 0.592, 0.816);
/// Food — `#c36f36`.
pub const VITAL_FOOD: Color = Color::srgb(0.765, 0.435, 0.212);
/// The trough a vital bar sits in.
pub const VITAL_TROUGH: Color = Color::srgba(0.106, 0.098, 0.086, 0.72);

// ---- the durability pip (`NOW.md` §0dur item 1) ----------------------------
//
// A cell's second number, drawn as a bar rather than a digit: a fraction of a
// maximum, which is the same statement the vitals stack makes, so it is drawn
// in the same two colours rather than in a third pair nobody measured.
// `ui::slots::pip_fraction` owns *whether* there is a bar; these own what it
// looks like. Proposed defaults (`DECISIONS.md` §open, "durability pip v0").
//
// **One colour, no threshold tier.** A green-to-red ramp at some fraction is
// the obvious embellishment and it would be an invented knob: nothing in
// `reference/DURABILITY.md` sources a warning band, and the state that
// actually matters — a dead tool — is already distinct without one, because a
// pristine item draws no bar at all and a dead one draws the trough empty.
/// The durability pip's fill.
pub const PIP_FILL: Color = VITAL_HP;
/// The trough it sits in — the vitals' own, so an empty bar reads as empty
/// rather than as a cell with a dark edge.
pub const PIP_TROUGH: Color = VITAL_TROUGH;
/// The pip's height, px. Thin on purpose: at [`CELL_PX`] the bar shares the
/// bottom edge with the count badge, and anything taller starts competing
/// with the icon for the cell it is annotating.
pub const PIP_H_PX: f32 = 3.0;

/// A recipe cell on the crafting page, px. Proposed default, same
/// `DECISIONS.md` row.
///
/// **Sized against 720p, which is the constraint that decides it** — Bevy's
/// default window is 1280×720. It was 44 px while the crafting menu shared
/// one column with your thirty slots; on its own page (Rust's split,
/// 2026-09-25) the browser and the detail pane get the height [`PANEL_H`]
/// states, and the cell grew with them.
pub const CELL_PX: f32 = 50.0;
pub const CELL_GAP_PX: f32 = 4.0;

/// A slot on the inventory page — your pack, your belt, your body and the
/// container you are looting. Bigger than a recipe cell because the page is
/// only slots: Rust's slots are ~80 px at 1080p, and 58 at 720p keeps a
/// picture 48 px across, where a thin tool still reads.
pub const SLOT_PX: f32 = 58.0;

/// Height of the crafting page's browser and detail pane, px — the two tall
/// things, and so the ones that pay for the rest of the 720p budget. The
/// strip is pinned [`STRIP_TOP_PX`] down and the HUD's hotbar owns the
/// bottom [`HOTBAR_CLEAR_PX`], which leaves ~590: the strip 34, the status
/// line 16, the queue 56, the hint 16 and five 8 px gaps leave this. At 470
/// the hint line sat on the hotbar (measured off a 720p frame, 2026-09-25).
pub const PANEL_H: f32 = 424.0;

/// Columns in the recipe browser. Eight rather than the inventory's six —
/// the recipe list is longer than an inventory and is read by name, not by
/// slot number.
pub const BROWSER_COLS: u16 = 8;

/// The recipe grid's own height inside [`PANEL_H`], leaving room for the
/// search box under it. **The grid scrolls**: content grows with
/// `content/recipes.toml` and a browser sized to today's recipes is a
/// browser that silently hides the next one.
pub const BROWSER_GRID_H: f32 = PANEL_H - 62.0;

/// Pixels of scroll per wheel line. Proposed default, same `DECISIONS.md`
/// row.
pub const SCROLL_PX_PER_LINE: f32 = 26.0;

/// Register the menus. Called from `GatesRenderPlugin` on a non-capture run
/// only — see the module note.
pub fn register(app: &mut App) {
    app.init_resource::<Ui>()
        .add_systems(
            Update,
            (
                keys,
                (inv::drag_pointer, inv::belt_keys, inv::hover_loot).chain(),
                inv::skin_keys,
                inv::table_clicks,
                (
                    inv::fire_clicks,
                    inv::take_all_clicks,
                    turret::clicks,
                    inv::info_clicks,
                    hearth::clicks,
                )
                    .chain(),
                (craft::clicks, craft::skin_store).chain(),
                craft::scroll,
                tech::clicks,
                tech::scroll,
                (vendor::clicks, shop::clicks, shop::follow, casino::clicks).chain(),
                (
                    arc::clicks,
                    team::clicks,
                    (
                        profile::opens,
                        profile::chat_opens,
                        profile::clicks,
                        contacts::clicks,
                        profile::relock,
                    )
                        .chain(),
                ),
                arc::tabs,
                lore::clicks,
                wheel::track,
                sync_refusals,
                inv::table_clock,
                rebuild,
                inv::ghost_follow,
                pop_in,
                tooltip,
            )
                .chain()
                // **Before `pause::open`, and that ordering is load-bearing.**
                // Escape means "close what is on top of the world" before it
                // means "open the Esc menu", and both systems read the same
                // `just_pressed`. `keys` clears the press when it consumed it, so
                // one Escape is one action — without the ordering, closing a
                // panel and opening the pause screen would happen on the same
                // key, in the same frame.
                .before(super::pause::open)
                .after(super::verbs::resolve)
                .run_if(in_state(super::Screen::InWorld)),
        )
        // On every screen the world is up behind, not the world's own alone:
        // the Esc menu's lines sat on the compass and the banner.
        .add_systems(
            Update,
            hud_under_pages.after(rebuild).run_if(super::world_running),
        )
        // The tree's status line hears the sim — a node learned, or why not.
        // After the drain, because it reads this frame's `Feed`; before the
        // rebuild, so the sentence is on the board drawn this frame.
        .add_systems(
            Update,
            (
                tech::sync_status,
                craft::sync_status,
                vendor::sync_status,
                shop::sync_status,
                casino::sync_status,
                arc::sync_status,
                lore::sync_status,
            )
                .after(super::feed::drain)
                .before(rebuild)
                .run_if(in_state(super::Screen::InWorld)),
        )
        // The queue strip's countdown and progress, every frame and in place
        // — they move every frame and a redraw is for things that do not.
        // After the clock, so the strip and the HUD bar agree to the second.
        .add_systems(
            Update,
            craft::queue_tick
                .after(super::hud::craft_clock)
                .after(rebuild)
                .run_if(in_state(super::Screen::InWorld)),
        )
        // The hours a work's screens name, every frame and in place.
        .add_systems(
            Update,
            arc::tick
                .after(rebuild)
                .run_if(in_state(super::Screen::InWorld)),
        )
        // The casino's clock and turning reels, every frame and in place.
        .add_systems(
            Update,
            casino::tick
                .after(rebuild)
                .run_if(in_state(super::Screen::InWorld)),
        )
        // A panel is only ever drawn over a running world, so leaving `InWorld`
        // takes its nodes with it. Nothing here is a `WorldEntity` — these are
        // menu nodes, not world ones — so `world_teardown` would not have.
        .add_systems(OnExit(super::Screen::InWorld), close)
        // Leaving the shard resets the whole view state, and that is not
        // tidiness: `selected` and `favs` are RECIPE INDICES, and the next shard
        // bakes its own content. Carrying them across would silently point a
        // favourite at a different recipe.
        .add_systems(OnEnter(super::Screen::Menu), forget);
}

/// Shut the panels and drop their nodes.
#[allow(clippy::type_complexity)]
pub fn close(
    mut commands: Commands,
    mut ui: ResMut<Ui>,
    roots: Query<Entity, Or<(With<PanelRoot>, With<GhostRoot>)>>,
) {
    ui.panel = Panel::None;
    ui.status.clear();
    ui.drag = None;
    ui.pick = None;
    ui.dirty = false;
    for e in roots.iter() {
        commands.entity(e).despawn();
    }
}

/// Forget everything that was true of the shard we just left.
pub fn forget(mut ui: ResMut<Ui>) {
    *ui = Ui::default();
}

/// Open, close, and the keys that belong to a panel rather than to the
/// world. Runs before `input::gather`'s own key reads by being earlier in
/// the chain; `gather` then skips look and movement while a panel is up.
///
/// `keyboard` is `ResMut` for one reason: **a key this consumed must not
/// reach the system after it.** Escape closes an open panel and is cleared;
/// Escape with nothing open is left alone and `pause::open` takes it.
#[allow(clippy::too_many_arguments)]
pub fn keys(
    mut ui: ResMut<Ui>,
    mut net: NonSendMut<super::Net>,
    mut toast: ResMut<super::hud::Toast>,
    mut keyboard: ResMut<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    // The hammer wheel's release fires at the aimed structure — the same
    // `Near` the keyboard verbs read, resolved before this system so a
    // removed or upgraded structure cannot leave a stale wheel target.
    near: Res<super::verbs::Near>,
    mut chars: MessageReader<bevy::input::keyboard::KeyboardInput>,
    tabs: Query<(&Interaction, &TabGo), Changed<Interaction>>,
    // A watcher's last seen open container, and whether the inventory is up
    // because of it (the seat block below).
    mut follow: Local<((u8, u32), bool)>,
    binds: Res<super::binds::Binds>,
    guide: Option<Res<super::guide::Guide>>,
) {
    use super::binds::Action;
    // **The wheel is held RIGHT, and only by an item that owns one.**
    //
    // It was `B`, held, whatever was in your hand. Both halves were wrong
    // against the reference, whose wiki says it for each item in as many
    // words — *"right click when equipped for more options"* — and whose
    // building interface is entirely held-item modal. `crate::ui::hold` has
    // the argument and the reason binding away from the swing is free
    // (neither item has an attack: the hammer's damage total is 0).
    let core = &net.session.core;
    let hand = crate::ui::hold::held_in_hand(&core.catalog, &core.inv, net.sel);
    // Down, no panel: the hands are gone (wounded v0) and an open panel
    // zeroes movement, which would also stop the crawl to the door.
    let down = core.wounded;
    let holding_wheel = !down && hand.opens_a_wheel() && mouse.pressed(MouseButton::Right);
    // The two pages a ground container is open behind: the inventory, and
    // the vending machine's shop panel (which hands the box to the
    // inventory to be stocked, and keeps it open across the switch).
    let cont_page = |p: Panel| matches!(p, Panel::Inventory | Panel::Shop);
    let was_inventory = cont_page(ui.panel);
    if down {
        if binds.just_pressed(Action::Inventory, &keyboard, &mouse)
            || binds.just_pressed(Action::Crafting, &keyboard, &mouse)
        {
            toast.warn(crate::ui::wounded::HANDS_LINE);
        }
        if ui.panel != Panel::None {
            // Not `Hammer -> None` through the wheel arm below, which would
            // fire whatever the wheel was over.
            ui.panel = Panel::None;
            ui.drag = None;
            ui.hover = None;
            ui.search_focus = false;
            ui.dirty = true;
        }
        if was_inventory {
            super::verbs::close_container(&mut net, &mut toast);
        }
        // Forced shut: a page the follow raised is not up any more, so a
        // later close must not shut one the watcher opens for themselves.
        follow.1 = false;
        chars.clear();
        return;
    }

    // **A watcher's inventory follows its player's container** (NOW §5sp).
    // The seat is fed whatever its target has open, and a box behind a shut
    // inventory is a box nobody sees, so it raises the page the way `E`
    // raised the player's own (`verbs::open_panel`: only over no panel), and
    // shuts it with the container if that is what raised it.
    if net.session.watching.is_some() {
        // The raised page stops being the follow's once it is down — the
        // watcher shut it or switched away, or something forced it shut —
        // so a later close never shuts an inventory the watcher opened.
        if follow.1 && ui.panel != Panel::Inventory {
            follow.1 = false;
        }
        let open = (core.cont_kind, core.cont_handle);
        if open != follow.0 {
            follow.0 = open;
            if crate::ui::slots::looting(open.0) {
                if ui.panel == Panel::None {
                    ui.panel = Panel::Inventory;
                    ui.dirty = true;
                    follow.1 = true;
                }
            } else {
                if follow.1 && ui.panel == Panel::Inventory {
                    ui.panel = Panel::None;
                    ui.drag = None;
                    ui.dirty = true;
                }
                follow.1 = false;
            }
        }
    }

    // **`Q` and `E` pick the building skin on the hammer's wheel** (the
    // reference's arrangement): over a grade's wedge they step
    // that grade's looks. Taken while the wheel is up either way, so `Q`
    // does not open the crafting page out from under a held wheel.
    if ui.panel == Panel::Hammer {
        let step = if keyboard.just_pressed(KeyCode::KeyQ) {
            -1
        } else if keyboard.just_pressed(KeyCode::KeyE) {
            1
        } else {
            0
        };
        if step != 0 {
            keyboard.clear_just_pressed(KeyCode::KeyQ);
            keyboard.clear_just_pressed(KeyCode::KeyE);
            let verb = ui
                .hover
                .and_then(|i| crate::ui::hammer::VERBS.get(i).copied());
            if let Some(crate::ui::hammer::Verb::Grade(material)) = verb {
                let m = material as usize % ui.grade_skin.len();
                ui.grade_skin[m] = crate::ui::hammer::step_skin(ui.grade_skin[m], step, material);
                ui.dirty = true;
            }
        }
    }
    // **Two pages, Rust's two keys.** `Tab` is the inventory and `Q` is the
    // crafting menu; each key shuts its own page and switches from the
    // other (`ui::nav::press`), and a tab in the strip across the top of
    // both is a click that switches and never shuts (`ui::nav::click`).
    // `I` is `Tab`'s alias, as it always was here.
    //
    // **The letters can do this now because the search box stopped taking
    // them.** It used to capture every printable key while the screen was
    // up, so a letter that closed the screen would have closed it mid-word
    // and only `Tab` and `Esc` could close anything. The box takes the
    // keyboard only while it is clicked into (`Ui::search_focus`, Rust's
    // amber field), and while it does, `Q` and `I` are letters.
    // A contact's note box takes the keyboard the same way (`contacts.rs`).
    let noting = ui.panel == Panel::Contacts && ui.contact_note.is_some();
    let typing = (ui.panel == Panel::Craft && ui.search_focus) || noting;
    // While the search box has the keyboard only binds that type nothing
    // (Tab, by default) still work: a letter there is a letter.
    let pressed = |a: Action| {
        if typing {
            binds.just_pressed_typing(a, &keyboard, &mouse)
        } else {
            binds.just_pressed(a, &keyboard, &mouse)
        }
    };
    let page = ui.panel.page();
    let mut want = tabs
        .iter()
        .find(|(i, _)| **i == Interaction::Pressed)
        .map(|(_, t)| crate::ui::nav::click(t.0.page()));
    if pressed(Action::Inventory) {
        want = Some(crate::ui::nav::press(page, crate::ui::nav::Page::Inventory));
    } else if pressed(Action::Crafting) {
        want = Some(crate::ui::nav::press(page, crate::ui::nav::Page::Crafting));
    }
    // `R` on the inventory page unloads the gun in your hand — the
    // reference's *Unload Ammo*, which lives on its inventory screen too.
    // `verbs::keys` stands down while this page owns the pointer, so the
    // key reloads nowhere else at the same time.
    if ui.panel == Panel::Inventory && !down && pressed(Action::Reload) {
        super::verbs::unload_held(&net, &mut toast);
    }
    // `O`: the island (`ARC.md` F4), and `M`: the team (`team.rs`). Pages
    // like the other two since they joined the strip, so the same rule
    // toggles them and switches between them.
    if pressed(Action::Island) {
        want = Some(crate::ui::nav::press(page, crate::ui::nav::Page::Island));
    } else if pressed(Action::TeamScreen) {
        want = Some(crate::ui::nav::press(page, crate::ui::nav::Page::Team));
    }
    if let Some(to) = want.and_then(Panel::of_page) {
        if to != ui.panel {
            ui.panel = to;
            ui.drag = None;
            ui.search_focus = false;
            ui.pick = None;
            ui.status.clear();
            ui.dirty = true;
            // The crafting page opens on a recipe, never on an empty pane:
            // the one the first-hour guide is asking for, if it is.
            let asked = guide.as_ref().and_then(|g| g.wants);
            if to == Panel::Craft && asked.is_some() {
                ui.cat = Cat::All;
                ui.query.clear();
                ui.browser_scroll = 0.0;
                if ui.selected != asked {
                    ui.selected = asked;
                    ui.count = 1;
                    ui.skin = 0;
                }
            } else if to == Panel::Craft && ui.selected.is_none() {
                let mut shown = Vec::new();
                crate::ui::craft::rows(
                    &core.recipes,
                    &core.inv,
                    &core.catalog,
                    &ui.favs,
                    core.known(),
                    ui.cat,
                    &ui.query,
                    &mut shown,
                );
                ui.selected =
                    crate::ui::craft::first_pick(&shown, |r| craft::makeable_here(core, r));
                ui.count = 1;
                ui.skin = 0;
            }
        }
    }

    if keyboard.just_pressed(KeyCode::Escape) && ui.panel != Panel::None {
        // Out of the search box first: Esc there means "stop typing", and
        // a second one shuts the page.
        if ui.search_focus {
            ui.search_focus = false;
        } else if noting {
            // Out of the note without keeping it.
            ui.contact_note = None;
        } else if ui.panel == Panel::Profile {
            ui.panel = ui.profile_back;
            ui.profile_back = Panel::None;
            ui.status.clear();
        } else {
            ui.panel = Panel::None;
            ui.drag = None;
            ui.pick = None;
        }
        ui.dirty = true;
        // Consumed: `pause::open` runs after this and would otherwise read
        // the same press and open the Esc menu behind the panel that just
        // closed.
        keyboard.clear_just_pressed(KeyCode::Escape);
    }

    // Leaving the inventory page — for the crafting page, or shut — closes
    // whatever container was open on it.
    //
    // **The server's idea of an open container outlives the panel drawing
    // it.** A container left open is one the sim keeps syncing to a screen
    // nobody is looking at, and — worse — the next `E` on a different box
    // arrives while the old one is still the open one, which is exactly the
    // container-state divergence `CLAUDE.md` names as the reference's own
    // worst bug on this verb. The close is sent when the panel that owned it
    // goes away, whichever key did it.
    if was_inventory && !cont_page(ui.panel) {
        super::verbs::close_container(&mut net, &mut toast);
    }

    // **Opening the panel no longer opens the body, because the body is
    // never shut.** Armor v1 sent an `ACT_CONTAINER(CONT_WEAR, 0)` here,
    // gated on the key rather than on the panel becoming visible, so that
    // `E` on a box — which also raises this panel — did not put two
    // container opens in one tick and let the box win or lose by
    // ordering. That whole hazard is gone with the shared slot: the wear
    // view has its own stream and is dripped unconditionally, so there is
    // nothing to open, nothing to race, and no ordering to depend on
    // (`NOW.md` §0eq item 4). The reference's arrangement is unchanged —
    // `inventory.jpeg` draws the worn slots as part of the inventory
    // screen rather than as a panel of their own, so there is still no
    // key to bind and none is invented.

    // The wheel wins over nothing and loses to the screens a key or an `E`
    // opened: a player with the inventory, the tree or a kiosk open who
    // brushes the button is not asking for a wheel on top of it. A screen
    // missing from this list is shut by the arm below the frame after it
    // opens, which is how every kiosk in THE GATE stayed shut.
    if !matches!(
        ui.panel,
        Panel::Inventory
            | Panel::Craft
            | Panel::Tech
            | Panel::Vendor
            | Panel::Work
            | Panel::Island
            | Panel::Talk
            | Panel::Read
            | Panel::Team
            | Panel::Shop
            | Panel::BigWheel
            | Panel::Slots
            | Panel::Profile
            | Panel::Contacts
    ) {
        let want = if holding_wheel {
            // One wheel per item (`crate::ui::hold`'s table). Opening the
            // OTHER item's wheel would place with the wrong verb, which is
            // why the hammer opened nothing until it had its own.
            match hand {
                crate::ui::hold::Held::Plan => Panel::Wheel,
                crate::ui::hold::Held::Hammer => Panel::Hammer,
                crate::ui::hold::Held::Wire
                | crate::ui::hold::Held::Signal
                | crate::ui::hold::Held::Other => Panel::None,
            }
        } else {
            Panel::None
        };
        if want != ui.panel {
            // Releasing the shape wheel commits whatever it was over — the
            // latch lives in `ui.shape`, which `wheel::track` has already
            // written, so there is nothing to resolve here.
            //
            // **Releasing the hammer's wheel FIRES what it was over** —
            // the deliberate difference (`NOW.md` §0p2 item 1): an action
            // is done once, not kept. The hover is last frame's
            // `wheel::track` answer, i.e. the wedge the highlight is
            // showing; `None` (dead centre, past the rim, or Escape's
            // close re-opening on the held button) fires nothing, which is
            // how a player backs out. Only the released wheel fires —
            // swapping hotbar slots mid-hold transitions Hammer→Wheel and
            // is not a release.
            if ui.panel == Panel::Hammer && want == Panel::None {
                if let Some(seg) = ui.hover {
                    let core = &net.session.core;
                    let bought = crate::ui::hammer::VERBS.get(seg).and_then(|&v| {
                        crate::ui::hammer::picked(
                            v,
                            near.0.as_ref(),
                            &core.piece_defs,
                            core.piece_defs_have,
                            &core.inv,
                        )
                    });
                    ui.last_grade = bought.or(ui.last_grade);
                    super::verbs::hammer_fire(&net, &near.0, seg, &mut toast);
                }
            }
            ui.panel = want;
            ui.hover = None;
            ui.dirty = true;
        }
    }

    // Typing into the search box — only while it has the keyboard, which is
    // only on the crafting page. Enter hands the keyboard back, as Esc does
    // above.
    if typing && ui.panel == Panel::Craft {
        let mut changed = false;
        for ev in chars.read() {
            if !ev.state.is_pressed() {
                continue;
            }
            match &ev.logical_key {
                bevy::input::keyboard::Key::Backspace => {
                    ui.query.pop();
                    changed = true;
                }
                bevy::input::keyboard::Key::Enter => {
                    ui.search_focus = false;
                    ui.dirty = true;
                }
                bevy::input::keyboard::Key::Character(s) => {
                    // A bound on a field a player types into: wall 4 is
                    // about client-driven paths, and this is one.
                    for c in s.chars().filter(|c| !c.is_control()) {
                        if ui.query.chars().count() < MAX_QUERY_CHARS {
                            ui.query.push(c);
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if changed {
            ui.browser_scroll = 0.0;
            ui.dirty = true;
        }
    } else if noting {
        let (mut save, mut changed) = (false, false);
        if let Some((_, draft)) = ui.contact_note.as_mut() {
            for ev in chars.read() {
                if !ev.state.is_pressed() {
                    continue;
                }
                use bevy::input::keyboard::Key;
                changed = true;
                match &ev.logical_key {
                    Key::Backspace => {
                        draft.pop();
                    }
                    Key::Enter => save = true,
                    Key::Space => draft.push(' '),
                    Key::Character(s) => draft.extend(s.chars().filter(|c| !c.is_control())),
                    _ => changed = false,
                }
            }
            // Capped as it is typed, so the box never shows what will not
            // be kept.
            if draft.chars().count() > crate::contacts::MAX_NOTE_CHARS {
                *draft = draft
                    .chars()
                    .take(crate::contacts::MAX_NOTE_CHARS)
                    .collect();
            }
        }
        ui.note_save |= save;
        if changed {
            ui.dirty = true;
        }
    } else {
        // Drain, so a keystroke pressed while the box did not have the
        // keyboard does not arrive in it the moment it does.
        chars.clear();
    }

    // **The tree is a thing you stand at a bench to read.** When no bench of
    // the rung it was opened at stands within the station radius any more —
    // demolished, picked up, burned — it closes, on the sim's own scan at the
    // sim's own radius (`ui::techtree::bench_in_reach`), so it never offers a
    // button `research::unlock` would refuse for want of a bench. Movement is
    // zeroed while a panel is up, so a walk-off is not the case this catches;
    // the bench leaving is.
    let core = &net.session.core;
    if ui.panel == Panel::Tech
        && !crate::ui::techtree::bench_in_reach(
            core.deploys.entries(),
            &core.deploy_defs,
            core.predict.position(),
            ui.tech_tier,
        )
    {
        ui.panel = Panel::None;
        ui.tech_sel = None;
        ui.dirty = true;
        toast.warn("workbench out of reach");
    }
    // A work's terminal, the same way.
    if ui.panel == Panel::Work && !arc::work_in_reach(core, ui.work) {
        ui.panel = Panel::None;
        ui.dirty = true;
    }
    // A speaker or a stone, the same way.
    let lore_k = if ui.panel == Panel::Talk {
        ui.talk
    } else {
        ui.read
    };
    if matches!(ui.panel, Panel::Talk | Panel::Read) && !lore::lore_in_reach(core, ui.panel, lore_k)
    {
        ui.panel = Panel::None;
        ui.dirty = true;
    }
}

/// Put the sim's own refusals on the status line.
///
/// `move_seq` is a counter the core bumps on every answered move and
/// `last_move_refused` is the reason latched beside it, so the counter is
/// what makes a repeated identical refusal visible — two failed drags onto a
/// full box are two events, and a panel that compared only the reason (or
/// the move's address, which repeats with the drag) would show the second
/// one as nothing happening.
pub fn sync_refusals(
    mut ui: ResMut<Ui>,
    net: NonSend<super::Net>,
    mut toast: ResMut<super::hud::Toast>,
    mut seen: Local<u32>,
) {
    let core = &net.session.core;
    if core.move_seq == *seen {
        return;
    }
    *seen = core.move_seq;
    // THE GATE's "No Looting" is Rust's popup, not a panel line: the loot
    // verb that hears it may have no panel open at all. A give's full pack
    // is the same shape — `B` opens no panel.
    if matches!(
        core.last_move_refused as u32,
        sim_core::inventory::REFUSE_M_SAFE | sim_core::inventory::REFUSE_M_GIVE
    ) {
        toast.warn(crate::ui::slots::refusal_text(core.last_move_refused));
    }
    if core.last_move_refused > 0 {
        let open = crate::ui::oven::converter_open(
            core.cont_kind,
            core.cont_handle,
            core.deploys.entries(),
            &core.deploy_defs,
            core.deploy_defs_have,
        );
        let spoken =
            crate::ui::slots::spoken_kind(core.cont_kind, core.cont_handle, core.bags.entries());
        inv::note_refusal(&mut ui, core.last_move_refused, open, spoken);
    }
}

/// Rebuild the open panel when something it draws has changed.
///
/// One despawn and one build, never a diff: the panel is ~120 nodes and it
/// changes when a player clicks or a sync lands, so the simple shape is also
/// the cheap one. What is NOT cheap is rebuilding a still screen, which is
/// what `Seen` exists to prevent.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn rebuild(
    mut commands: Commands,
    mut ui: ResMut<Ui>,
    net: NonSend<super::Net>,
    roots: Query<Entity, With<PanelRoot>>,
    // `Option`, because `icons::load` is a `Startup` system and a panel can
    // in principle be asked for before it has run. A missing registry draws
    // the labels it drew before rather than an empty ring.
    icons: Option<Res<super::icons::Icons>>,
    near: Res<super::verbs::Near>,
    portrait: Option<Res<super::portrait::Portrait>>,
    hearth: Option<Res<super::verbs::HearthView>>,
    who: Option<Res<super::screen::Who>>,
    (card, friends, book, world): (
        Option<Res<super::profile::Profile>>,
        Option<Res<super::friends::Friends>>,
        Option<Res<super::contacts::Contacts>>,
        // What stands at an open world container's cell (a vault's title).
        Option<Res<super::WorldId>>,
    ),
) {
    let core = &net.session.core;

    detect_changes(&mut ui, core, near.0);
    profile::watch(&mut ui, card.as_deref(), friends.as_deref());
    contacts::watch(&mut ui, book.as_deref());
    if hearth.as_ref().is_some_and(|h| h.is_changed()) && ui.panel != Panel::None {
        ui.dirty = true;
    }

    if !ui.dirty {
        return;
    }
    ui.dirty = false;

    for e in roots.iter() {
        commands.entity(e).despawn();
    }

    match ui.panel {
        // What it said goes with it: a box opened next said what the furnace
        // had refused.
        Panel::None => ui.status.clear(),
        Panel::Inventory => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            inv::build_screen(
                &mut commands,
                &ui,
                core,
                icons,
                net.sel,
                portrait.as_deref(),
                hearth.as_ref().and_then(|h| h.0),
                world.as_deref(),
            )
        }
        Panel::Craft => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            craft::build_screen(&mut commands, &ui, core, icons)
        }
        Panel::Wheel => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            wheel::build_screen(&mut commands, &ui, core, icons)
        }
        Panel::Hammer => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            wheel::build_hammer_screen(&mut commands, &ui, core, near.0.as_ref(), icons)
        }
        Panel::Tech => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            tech::build_screen(&mut commands, &ui, core, icons)
        }
        Panel::Vendor => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            vendor::build_screen(&mut commands, &ui, core, icons)
        }
        Panel::Work => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            arc::build_work(&mut commands, &ui, core, icons)
        }
        Panel::Profile => profile::build(
            &mut commands,
            &ui,
            core,
            card.as_deref(),
            friends.as_deref(),
        ),
        Panel::Contacts => {
            contacts::build_screen(&mut commands, &ui, book.as_deref(), friends.as_deref())
        }
        Panel::Island => {
            arc::build_island(&mut commands, &ui, core, friends.as_deref().map(|f| &f.set))
        }
        Panel::Talk => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            // Signed out: the launcher has no wallet for this player.
            let guest = who.is_some_and(|w| {
                w.0.address()
                    .and_then(|a| protocol::Address::from_hex(a.as_bytes()))
                    .is_none_or(|a| a.is_guest())
            });
            lore::build_talk(&mut commands, &ui, core, icons, guest)
        }
        Panel::Read => lore::build_read(&mut commands, &ui, core),
        Panel::Team => team::build_team(&mut commands, &ui, core),
        Panel::Shop => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            shop::build_screen(&mut commands, &ui, core, icons)
        }
        Panel::BigWheel | Panel::Slots => {
            let fallback = super::icons::Icons::default();
            let icons = icons.as_deref().unwrap_or(&fallback);
            if ui.panel == Panel::BigWheel {
                casino::build_wheel(&mut commands, &ui, core, icons)
            } else {
                casino::build_slots(&mut commands, &ui, core, icons)
            }
        }
    }
}

/// Observe only the facts panels draw, including the current hammer target.
fn detect_changes(
    ui: &mut Ui,
    core: &client_core::core::ClientCore,
    near: Option<crate::ui::structure::Target>,
) {
    // Change detection against the core's authoritative view.
    if ui.panel != Panel::None {
        let inv = core.inv;
        let cont = core.cont;
        let worn = core.worn;
        let cont_lit = inv::open_cont_lit(core);
        if inv != ui.seen.inv
            || cont != ui.seen.cont
            || worn != ui.seen.worn
            || core.cont_kind != ui.seen.cont_kind
            || core.cont_handle != ui.seen.cont_handle
            || core.jobs != ui.seen.jobs
            || core.jobs_count != ui.seen.jobs_count
            || core.recipes_have != ui.seen.recipes_have
            || core.piece_defs_have != ui.seen.pieces_have
            || core.deploy_defs_have != ui.seen.deploys_have
            || (ui.panel == Panel::Hammer && near != ui.seen.hammer_target)
            || core.known() != ui.seen.known
            || core.research_have != ui.seen.research_have
            || cont_lit != ui.seen.cont_lit
            || core.skins_owned != ui.seen.skins_owned
            || core.skins_gen != ui.seen.skins_have
            || core.arc.gen != ui.seen.arc_gen
            || core.lore.gen != ui.seen.lore_gen
            || (ui.panel == Panel::Island && core.standings_gen != ui.seen.standings_gen)
            || (ui.panel == Panel::Work && core.bank_gen != ui.seen.bank_gen)
            || (ui.panel == Panel::Team && core.team_gen != ui.seen.team_gen)
            || (ui.panel == Panel::Shop && core.shop_gen != ui.seen.shop_gen)
            || (ui.panel == Panel::Inventory && core.turret_gen != ui.seen.turret_gen)
            || (matches!(ui.panel, Panel::BigWheel | Panel::Slots)
                && core.casino_gen != ui.seen.casino_gen)
            || (core.stock_addr, core.stock_count, core.stock) != ui.seen.stock
        {
            ui.seen.inv = inv;
            ui.seen.cont = cont;
            ui.seen.worn = worn;
            ui.seen.cont_kind = core.cont_kind;
            ui.seen.cont_handle = core.cont_handle;
            ui.seen.jobs = core.jobs;
            ui.seen.jobs_count = core.jobs_count;
            ui.seen.recipes_have = core.recipes_have;
            ui.seen.pieces_have = core.piece_defs_have;
            ui.seen.deploys_have = core.deploy_defs_have;
            ui.seen.hammer_target = near;
            ui.seen.known = core.known();
            ui.seen.research_have = core.research_have;
            ui.seen.cont_lit = cont_lit;
            ui.seen.skins_owned = core.skins_owned;
            ui.seen.skins_have = core.skins_gen;
            ui.seen.arc_gen = core.arc.gen;
            ui.seen.lore_gen = core.lore.gen;
            ui.seen.standings_gen = core.standings_gen;
            ui.seen.bank_gen = core.bank_gen;
            ui.seen.team_gen = core.team_gen;
            ui.seen.shop_gen = core.shop_gen;
            ui.seen.turret_gen = core.turret_gen;
            ui.seen.casino_gen = core.casino_gen;
            ui.seen.stock = (core.stock_addr, core.stock_count, core.stock);
            ui.dirty = true;
        }
    }
}

#[cfg(test)]
mod hammer_refresh_tests {
    use super::*;
    use crate::ui::structure::{Store, Target};
    use client_core::core::ClientCore;

    #[test]
    fn a_stationary_open_hammer_refreshes_on_target_damage_removal_and_new_defs() {
        let mut core = ClientCore::new(1, 0, 0);
        let mut ui = Ui {
            panel: Panel::Hammer,
            ..Ui::default()
        };
        let target = Target {
            store: Store::Piece,
            cx: 7,
            cz: 9,
            level: 1,
            loc: 1,
            row: 0,
            dmg: 0,
            hp: 500,
            hp_max: 500,
            side: Some(true),
        };
        detect_changes(&mut ui, &core, Some(target));
        assert!(ui.dirty);
        ui.dirty = false;
        detect_changes(&mut ui, &core, Some(target));
        assert!(!ui.dirty, "a still wheel must not rebuild every frame");
        let damaged = Target { dmg: 1, ..target };
        detect_changes(&mut ui, &core, Some(damaged));
        assert!(ui.dirty, "repair becomes available while the wheel is open");
        ui.dirty = false;
        let turned = Target {
            side: Some(false),
            ..damaged
        };
        detect_changes(&mut ui, &core, Some(turned));
        assert!(ui.dirty);
        ui.dirty = false;
        detect_changes(&mut ui, &core, None);
        assert!(ui.dirty, "a removed target must not keep its name or price");
        ui.dirty = false;
        core.deploy_defs_have = 1;
        detect_changes(&mut ui, &core, None);
        assert!(ui.dirty);
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;

    #[test]
    fn hammer_target_resolution_and_panel_schedule_have_no_ordering_cycle() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, bevy::state::app::StatesPlugin));
        app.init_state::<crate::render::Screen>();
        register(&mut app);
        app.add_systems(
            Update,
            (
                crate::render::input::place_eye,
                crate::render::verbs::resolve.after(crate::render::input::place_eye),
                crate::render::verbs::keys.after(crate::render::verbs::resolve),
                crate::render::pause::open,
                crate::render::chat::keys.before(keys),
            ),
        );
        let world = app.world_mut();
        world.schedule_scope(Update, |world, schedule| {
            schedule
                .initialize(world)
                .expect("target resolution must precede the wheel without a cycle");
        });
    }
}
