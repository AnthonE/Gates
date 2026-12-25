//! The involuntary disconnect — `Screen::Disconnected`.
//!
//! **What it fixes.** `NOW.md` §0v item 5: a shard that dropped the session
//! mid-play left the client sitting in a dead world. `pause::Verb::Disconnect`
//! is a verb the *player* takes; the shard taking it had no state, so the
//! world kept drawing, every verb quietly went nowhere (`SendError::Closed`
//! surfaced as a toast at best), and the only way out was knowing to press
//! Esc and guess.
//!
//! **Where the hangup is noticed.** `Session::pump` — the one place that
//! touches both receive lanes every frame — latches `Session::closed` when
//! either lane's reader task ends (`lib.rs`, `drain_lane`). [`watch`] reads
//! that latch and makes it a state change; nothing here inspects channels.
//!
//! **Why a state of its own rather than a jump to the menu.** The menu's
//! status line is one dim sentence under a title, which is the right weight
//! for "you left" — the player just chose it — and the wrong one for a world
//! that vanished out from under them. An involuntary cut lands on a screen
//! that says so and waits to be acknowledged, the reference genre's own
//! "Disconnected: reason" shape; the menu is one click past it, already
//! saying the same thing in its status line for when this screen is gone.
//!
//! **The world is torn down on entry, through the existing path.** The same
//! `world_teardown` chain `Screen::Menu` runs (that is what made this cheap —
//! `NOW.md` said so and it was right), because the session under the world is
//! dead: keeping the meshes up behind a wash, `pause`-style, would be drawing
//! a live world over a dead wire. The reason line is captured into [`Reason`]
//! *before* the transition, because teardown removes `Net` — the fact
//! outlives the thing it is about.
//!
//! **The grammar is the failed connect's**, deliberately: `poll_connect`
//! reports `"{addr}: {why}"` into the menu status, and this screen says the
//! same sentence, larger, with the two rows a player wants next. One
//! vocabulary for "the shard is not there", however you arrived at it.
//!
//! **Gated headless** (`tests/disconnect.rs`, `NOW.md` §0v menu 2): the
//! wiring lives in [`plugin`] so that test boots the SAME registrations the
//! game does, hangs up a replayed session under every state that holds one,
//! and reads the screen, the reason and the torn-down world back.

use bevy::prelude::*;
use bevy::window::{CursorOptions, PrimaryWindow};

use super::screen::{Connecting, Menu, Screen};
use super::{audio, fx, impact, input, map, ui, viewmodel, water, world_teardown, Net};

/// The whole involuntary disconnect: the watch, the entry chain, the screen.
///
/// `watch` is ungated: its guard is `Net`'s presence (the module doc says why
/// that is exactly the right set of states), and it runs after `place_eye` so
/// it reads the latch the frame's own pump set rather than last frame's.
/// Entry runs the SAME teardown chain the menu runs — the session under the
/// world is dead, so the world goes before the screen is built, not when the
/// player clicks through — and `setup` follows it in the chain so the reason
/// line it draws was captured by `watch` before `Net` went away.
///
/// The resources the entry chain borrows from other modules (the rings,
/// `audio`, `water`, `map`, …) are theirs to register; only this module's
/// own two are initialised here.
pub fn plugin(app: &mut App) {
    for screen in [Screen::Menu, Screen::Disconnected, Screen::Travelling] {
        forget_world(app, screen);
    }
    app.init_resource::<Reason>()
        .init_resource::<Chosen>()
        .add_systems(
            Update,
            (super::travel::watch, watch)
                .chain()
                .after(input::place_eye),
        )
        // ---- the hop to another server (v153) ----------------------------
        // The world goes as it does on a disconnect, then the travel screen
        // joins the next server on the handoff.
        .add_systems(
            OnEnter(Screen::Travelling),
            (world_teardown, super::travel::setup).chain(),
        )
        .add_systems(
            OnEnter(Screen::Travelling),
            (map::forget, viewmodel::forget),
        )
        .add_systems(
            OnExit(Screen::Travelling),
            ui::despawn_all::<super::travel::Root>,
        )
        .add_systems(
            Update,
            super::travel::poll.run_if(in_state(Screen::Travelling)),
        )
        .add_systems(
            OnEnter(Screen::Disconnected),
            (world_teardown, setup).chain(),
        )
        .add_systems(
            OnEnter(Screen::Disconnected),
            (map::forget, viewmodel::forget),
        )
        .add_systems(OnExit(Screen::Disconnected), ui::despawn_all::<Root>)
        .add_systems(
            Update,
            (click, keys, act)
                .chain()
                .run_if(in_state(Screen::Disconnected)),
        );
}

/// What a world leaves in resources, forgotten on the way into `screen`.
/// **One list for every screen that ends a world.** Most of the streamers
/// start over by themselves only when the seed moves, so one left out here
/// takes its cells for standing when the same island comes back, which is
/// what a restart is, and never builds them again.
fn forget_world(app: &mut App, screen: Screen) {
    app.add_systems(
        OnEnter(screen),
        (
            // The beds stop, the voices are cut and the step odometer starts
            // over; the music slots are left to ring out.
            audio::teardown,
            // The sea's caches are one island's depths.
            water::teardown,
            super::crops::teardown,
            super::far_trees::teardown,
            super::boulders::teardown,
            super::cliffs::teardown,
            impact::forget,
            fx::forget,
            super::ore::forget,
            super::portrait::undress,
        )
            .after(world_teardown),
    );
}

/// Why the player is looking at this screen, captured at the moment the
/// hangup is noticed — `Net` (and `Connecting`'s relevance) do not survive
/// into the state, so the sentence has to.
#[derive(Resource, Default)]
pub struct Reason {
    pub line: String,
    pub end: End,
}

/// What ended: a session that may come back only through the server list, or
/// a shard that said it would be back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum End {
    /// The connection died, or the shard sent this player away.
    #[default]
    Lost,
    /// The shard is restarting on the same world (`REFUSE_RESTART`).
    Restart,
    /// The wipe (`REFUSE_WIPE`), and where this player finished on THE
    /// ISLAND's board: `wipe` 0 where no board came, `rank` 0 for unranked.
    Wipe {
        wipe: u16,
        rank: u16,
        of: u16,
        score: u32,
        crown: Option<Crown>,
    },
}

/// How the crown's hour ended, for a player who was on the island.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Crown {
    Dark,
    Went,
    /// It went with them on it.
    Took,
}

impl Crown {
    /// From the works' rows at server tick `now`, and whether it had this
    /// player. `None` before its hour, and on an island it does not end.
    pub fn of(arc: &client_core::arc::ArcView, now: f64, took: bool) -> Option<Crown> {
        use crate::ui::arc::{finale, Finale};
        let (_, w) = arc.known().find(|(_, w)| w.def.ends && w.synced)?;
        match finale(w, now)? {
            Finale::Went if took => Some(Crown::Took),
            Finale::Went => Some(Crown::Went),
            Finale::Failed => Some(Crown::Dark),
            _ => None,
        }
    }

    fn line(self) -> &'static str {
        match self {
            Crown::Dark => "The crown was not fed. Nothing went.",
            Crown::Went => "The crown went without you.",
            Crown::Took => "The crown took you.",
        }
    }
}

impl End {
    fn title(self) -> &'static str {
        match self {
            End::Lost => "DISCONNECTED",
            End::Restart => "THE ISLAND WILL BE BACK",
            End::Wipe { .. } => "THE ISLAND IS GONE",
        }
    }

    /// What the crown did, under it.
    pub fn crown(self) -> Option<&'static str> {
        match self {
            End::Wipe { crown, .. } => crown.map(Crown::line),
            _ => None,
        }
    }

    /// How the wipe went for this player, over the reason.
    pub fn stood(self) -> Option<String> {
        match self {
            End::Wipe { wipe: 0, .. } | End::Lost | End::Restart => None,
            End::Wipe { wipe, rank: 0, .. } => Some(format!("WIPE {wipe} - you were not ranked")),
            End::Wipe {
                wipe,
                rank,
                of,
                score,
                ..
            } => Some(format!(
                "WIPE {wipe} - you finished #{rank} of {of}, {} points",
                crate::ui::arc::thousands(score)
            )),
        }
    }
}

/// The one sentence, in `poll_connect`'s own grammar (`"{addr}: {why}"`).
///
/// The transport cannot tell a shard that shut down from a route that died —
/// both present as the reader tasks ending — so the honest `why` is the loss
/// itself, and the useful half is naming WHICH shard hung up.
pub fn line(addr: &str) -> String {
    if addr.is_empty() {
        "the connection was lost".to_string()
    } else {
        format!("{addr}: the connection was lost")
    }
}

/// Notice the dead session and make it a state change.
///
/// Runs every frame, everywhere: the guard is `Net`'s presence, not a screen
/// list, because the set of states that can hold a session (`Loading` through
/// `Map`, and `Settings` opened from the Esc menu) is exactly the set where
/// `Net` exists — `menu::poll_connect` inserts it, `world_teardown` removes
/// it, and there is no third door. A frame after this fires, teardown has
/// removed `Net` and the guard stands the system down for good.
///
/// The menu's status is written HERE, not on the way out of the screen, so
/// the sentence is the same wherever the player reads it — and so a capture
/// or scripted run that never clicks through still leaves the truth behind.
pub fn watch(
    net: Option<NonSend<Net>>,
    connecting: NonSend<Connecting>,
    travelling: NonSend<super::travel::Travelling>,
    pad: Option<Res<super::crown::Crown>>,
    mut reason: ResMut<Reason>,
    mut menu: ResMut<Menu>,
    mut next: ResMut<NextState<Screen>>,
) {
    let Some(net) = net else {
        return;
    };
    // Sent on to another server (v153): the close that follows is the hop,
    // not a loss (`travel::watch`).
    if !net.session.closed() || travelling.underway() || net.session.has_travel() {
        return;
    }
    let code = net.session.close_code().and_then(|c| u8::try_from(c).ok());
    reason.end = match code {
        Some(protocol::REFUSE_RESTART) => End::Restart,
        Some(protocol::REFUSE_WIPE) => {
            // Board 0 is THE ISLAND. A watcher has no place on it.
            let core = &net.session.core;
            let b = &core.standings[0];
            // A body it took stands on the pad until the end, which is what
            // one that rejoined after the hour has to go by.
            let took =
                pad.is_some_and(|p| p.aboard() || (p.late() && crate::ui::arc::aboard(core)));
            End::Wipe {
                wipe: net.session.watching.map_or(b.wipe, |_| 0),
                crown: Crown::of(&core.arc, core.clock.server_est, took)
                    .filter(|_| net.session.watching.is_none()),
                rank: b.my_rank,
                of: b.ranked,
                score: b.my_score,
            }
        }
        _ => End::Lost,
    };
    // The shard's own reason when it closed with one — "the player you were
    // watching left", "an admin removed you" — rather than a bare loss.
    reason.line = match code.and_then(protocol::refuse_text) {
        Some(why) if connecting.addr.is_empty() => why.to_string(),
        Some(why) => format!("{}: {why}", crate::ui::streamer::server(&connecting.addr)),
        None => line(&crate::ui::streamer::server(&connecting.addr)),
    };
    menu.status = reason.line.clone();
    warn!("gates: {} - leaving the world", reason.line);
    next.set(Screen::Disconnected);
}

/// Everything this screen owns.
#[derive(Component)]
pub struct Root;

/// A verb. The way back first, the way out last — `pause::VERBS`' rule.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verb {
    /// Dial the same shard again. Never on its own: a paired wallet would be
    /// asked for a signature nobody pressed for.
    Rejoin,
    Back,
    Quit,
}

/// The rows, with the line drawn under each one, in the house shape the
/// intro and Esc screens established: a row says what it is. Rejoin leads
/// where the shard said it is coming back, and only on the desktop: a page
/// has no connect screen (`Screen::Connecting`), it has a reload.
pub fn verbs(end: End) -> impl Iterator<Item = (Verb, &'static str, &'static str)> {
    let detail = "the shard takes a few seconds to come up - this waits for it";
    let rejoin = match end {
        _ if cfg!(target_arch = "wasm32") => None,
        End::Lost => None,
        End::Restart => Some((Verb::Rejoin, "Go back in", detail)),
        End::Wipe { .. } => Some((Verb::Rejoin, "Wake on the new island", detail)),
    };
    rejoin.into_iter().chain([
        (
            Verb::Back,
            "Back to the server list",
            "pick a shard and rejoin",
        ),
        (Verb::Quit, "Quit", "close the game"),
    ])
}

/// Build the screen. Runs after `world_teardown` in the entry chain, so the
/// world — and its `Camera3d` — are already gone: this spawns its own 2D
/// camera the way the intro screen does, and the background is opaque
/// because there is genuinely nothing behind it.
pub fn setup(
    mut commands: Commands,
    reason: Res<Reason>,
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
) {
    // The pointer comes back: the world that held it locked is gone, and a
    // screen with rows on it that kept the cursor captive would be a screen
    // only the number keys could leave.
    ui::free_cursor(&mut cursor);

    // Off like every window `Camera2d`: Bevy keys a 2D camera's depth by
    // target alone, so one 4× camera beside the fading loading camera
    // (`Msaa::Off`) hands wgpu a pass it refuses (#492).
    commands.spawn((Camera2d, Msaa::Off, Root));
    commands
        .spawn((Root, ui::screen(ui::BG)))
        .with_children(|root| {
            root.spawn(ui::title(reason.end.title()));
            if let Some(stood) = reason.end.stood() {
                root.spawn(ui::strong(stood, 20.0, ui::TEXT));
            }
            if let Some(crown) = reason.end.crown() {
                root.spawn(ui::label(crown, 17.0, ui::TEXT));
            }
            root.spawn((
                ui::label(reason.line.clone(), 15.0, ui::DIM),
                Node {
                    max_width: Val::Px(620.0),
                    margin: UiRect::bottom(Val::Px(14.0)),
                    ..default()
                },
            ));

            if cfg!(target_arch = "wasm32") && reason.end != End::Lost {
                root.spawn(ui::strong("reload the page to wake on it", 15.0, ui::TEXT));
            }
            for (i, (verb, name, detail)) in verbs(reason.end).enumerate() {
                ui::verb_row(root, i + 1, name, detail, verb);
            }

            root.spawn((
                ui::label(
                    "click a row, or press its number    -    Esc also goes back",
                    13.0,
                    ui::FAINT,
                ),
                Node {
                    margin: UiRect::top(Val::Px(16.0)),
                    ..default()
                },
            ));
        });
}

/// Mouse and keyboard, into one chosen verb — `pause::Chosen`'s reason: two
/// input paths that each performed their own state change could both fire in
/// one frame.
#[derive(Resource, Default)]
pub struct Chosen(pub Option<Verb>);

pub fn click(rows: Query<(&Interaction, &Verb), Changed<Interaction>>, mut chosen: ResMut<Chosen>) {
    for (interaction, verb) in rows.iter() {
        if *interaction == Interaction::Pressed {
            chosen.0 = Some(*verb);
        }
    }
}

/// Esc is `Back`, not quit: the safe read of "get me out of this screen" is
/// the one that keeps the game open — the opposite of the intro screen,
/// where Esc quits, because there the player has not lost anything.
pub fn keys(keyboard: Res<ButtonInput<KeyCode>>, reason: Res<Reason>, mut chosen: ResMut<Chosen>) {
    if keyboard.just_pressed(KeyCode::Escape) {
        chosen.0 = Some(Verb::Back);
        return;
    }
    if let Some(i) = ui::digit_pressed(&keyboard, verbs(reason.end).count()) {
        chosen.0 = verbs(reason.end).nth(i).map(|v| v.0);
    }
}

/// Act on the verb. `Back` is a plain transition: the menu's own `OnEnter`
/// runs its usual chain, whose `world_teardown` finds nothing standing and
/// does nothing — the module doc says exactly this double-entry is why it
/// needs no "have we ever had a world" flag. `Rejoin` is `travel::poll`'s way
/// back: `Connecting` still holds the shard's address and whether this was a
/// watch, and the connect screen waits longer than a restart takes.
pub fn act(
    mut chosen: ResMut<Chosen>,
    mut connecting: NonSendMut<Connecting>,
    mut next: ResMut<NextState<Screen>>,
    mut exit: MessageWriter<AppExit>,
) {
    let Some(verb) = chosen.0.take() else {
        return;
    };
    match verb {
        Verb::Rejoin => {
            connecting.rx = None;
            next.set(Screen::Connecting);
        }
        Verb::Back => next.set(Screen::Menu),
        Verb::Quit => {
            exit.write(AppExit::Success);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIPE: End = End::Wipe {
        wipe: 17,
        rank: 12,
        of: 59,
        score: 1_240,
        crown: None,
    };

    #[test]
    fn a_shard_that_is_coming_back_offers_the_way_in_first() {
        // Ordering is not cosmetic: the row nearest the pointer's rest
        // position must not be the one that closes the game — `pause`'s own
        // rule, with the stakes raised because the player did not choose this
        // screen. Digits stop at 9 and a verb drawn twice has two.
        let of = |end| verbs(end).map(|v| v.0).collect::<Vec<_>>();
        assert_eq!(of(End::Lost), [Verb::Back, Verb::Quit]);
        for end in [End::Restart, WIPE] {
            assert_eq!(of(end), [Verb::Rejoin, Verb::Back, Verb::Quit]);
        }
    }

    /// One line for how its hour went, and none on an island whose crown had
    /// no hour or does not end it.
    #[test]
    fn the_crown_is_said_once_it_has_had_its_hour() {
        use sim_core::works::{ACT_FINALE, WORK_COUNTDOWN, WORK_LIT, WORK_OPEN, WORK_SEALED};
        let of = |state, now: f64, ends, took| {
            let mut arc = client_core::arc::ArcView {
                count: 1,
                ..Default::default()
            };
            let w = &mut arc.works[0];
            (w.known, w.synced, w.state) = (true, true, state);
            (w.def.act, w.def.ends, w.def.fallback_at) = (ACT_FINALE, ends, 1_000);
            Crown::of(&arc, now, took)
        };
        assert_eq!(of(WORK_LIT, 1_100.0, true, true), Some(Crown::Took));
        assert_eq!(of(WORK_LIT, 1_100.0, true, false), Some(Crown::Went));
        assert_eq!(of(WORK_SEALED, 1_100.0, true, true), Some(Crown::Dark));
        assert_eq!(of(WORK_COUNTDOWN, 900.0, true, false), None);
        assert_eq!(of(WORK_OPEN, 900.0, true, false), None);
        assert_eq!(of(WORK_LIT, 1_100.0, false, false), None);
        assert_eq!(WIPE.crown(), None);
    }

    #[test]
    fn a_wipe_says_where_you_finished() {
        assert_eq!(
            WIPE.stood().unwrap(),
            "WIPE 17 - you finished #12 of 59, 1,240 points"
        );
        let end = |wipe| End::Wipe {
            wipe,
            rank: 0,
            of: 59,
            score: 0,
            crown: None,
        };
        assert_eq!(end(17).stood().unwrap(), "WIPE 17 - you were not ranked");
        assert_eq!(end(0).stood(), None, "no board ever came");
    }

    #[test]
    fn the_reason_speaks_the_failed_connects_grammar() {
        // `menu::poll_connect` reports "{addr}: {why}"; this screen must say
        // the same sentence, so the two ways of losing a shard read as one
        // vocabulary.
        let l = line("127.0.0.1:4433");
        assert!(l.starts_with("127.0.0.1:4433: "), "{l}");
        // And an addr the client never learned still yields a sentence — a
        // reason line that could be empty is a screen that can go blank.
        assert!(!line("").is_empty());
    }
}
