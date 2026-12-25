//! The Esc menu — the intro screen, seen from inside the world.
//!
//! **It is deliberately the same object.** Same title, same row width, same
//! hover, same "press its number" contract; only the verbs differ. A player
//! who has used the server list already knows how to use this, and the two
//! screens cannot drift apart in style because they share `ui`.
//!
//! **What it fixes.** `MENUS.md` §3 has carried "Escape / options — MISSING:
//! no settings, no disconnect, no keybind list" since the audit was written,
//! and `NOW.md` §0v item 4 named the half that had become possible: the intro
//! screen is now somewhere to *return* to, so leaving the world is a state
//! change rather than an exit. Esc used to do exactly one thing in the world —
//! release the pointer — and nothing at all could take a player back to the
//! server list without killing the process.
//!
//! **Three things it is careful about.**
//!
//!   · **The input frame is zeroed on the way in.** The predictor keeps
//!     applying the last frame it was given, so pausing while holding W would
//!     otherwise walk the player through the menu — and the server, which
//!     never sees a "paused", would agree with it. The pause is a client
//!     screen, not a sim state, and this is the price of that being true.
//!   · **The world keeps pumping.** `input::place_eye` runs in this state:
//!     the session must keep reading or the connection stalls and the snapshot
//!     backlog becomes a teleport the moment the player resumes.
//!   · **The pointer comes back, and goes away again on resume.** The lock is
//!     the browser client's contract and players know it from every other
//!     game; what was missing was the second half.

use bevy::prelude::*;
use bevy::window::{CursorOptions, PrimaryWindow};

use super::screen::{Connecting, Menu, Screen};
use super::settings::Settings;
use super::{ui, Net};

/// Everything this screen owns.
#[derive(Component)]
#[require(GlobalZIndex(super::ui::SCREEN_Z))]
pub struct PauseRoot;

/// The friends block under the invite: who of your Elo Pros friends is on,
/// and where. Rewritten when `Friends::gen` moves (a read lands while the
/// menu is up), never rebuilt.
#[derive(Component)]
pub struct PauseFriends;

/// How many friends the block names before "+ n more".
const FRIEND_ROWS: usize = 6;

/// Under the friends block: a JOIN for each friend who invited you, and an
/// INVITE for each friend not on this server (Steam's "Invite to game").
/// Rebuilt with the block.
#[derive(Component)]
pub struct PauseFriendRows;

/// A press on one of [`PauseFriendRows`]' buttons.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum PauseFriend {
    Invite(protocol::Address),
    Join(protocol::Address),
}

/// A verb. Ordered as drawn, and the order is the reference's: the way back
/// into the game first, the way out of it last.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verb {
    Resume,
    Island,
    Settings,
    Report,
    Respawn,
    Disconnect,
    Quit,
}

/// The rows, with the line drawn under each one. The detail line is not
/// decoration: `Disconnect` and `Quit` are one row apart and do very
/// different things, and the intro screen's own rows established that a row
/// says what it is.
pub const VERBS: [(Verb, &str, &str); 7] = [
    (Verb::Resume, "Resume", "back to the world"),
    (
        Verb::Island,
        "Island",
        "the server's progress: works, standings, journal - [O] in the world",
    ),
    (
        Verb::Settings,
        "Settings",
        "view, controls, screen - and the keybind list",
    ),
    (
        Verb::Report,
        "Report a bug",
        "say what broke - it is sent with a screenshot of the world (F7 anywhere)",
    ),
    (Verb::Respawn, "Respawn", RESPAWN_DETAIL),
    (Verb::Disconnect, "Disconnect", LEAVE),
    (Verb::Quit, "Quit", "close the game"),
];

const LEAVE: &str = "leave the shard and go back to the server list";
/// The same row for a guest, whom the shard does not remember.
const LEAVE_GUEST: &str = "you are a guest: this body and this base are gone when you leave";
const RESPAWN_DETAIL: &str =
    "die here and choose where to wake - what you carry stays on the ground";

/// How long the first press on Respawn stays armed, seconds.
const ARMED_S: f64 = 4.0;

/// The rows this screen draws: Respawn only while there is a body of yours to
/// give up. A row's number is its place here.
fn rows(alive: bool) -> impl Iterator<Item = &'static (Verb, &'static str, &'static str)> {
    VERBS
        .iter()
        .filter(move |(verb, ..)| alive || *verb != Verb::Respawn)
}

/// Let go of the pointer and stop the player walking. Runs on entering the
/// state, before anything is drawn.
pub fn enter(
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    look: Res<super::input::Look>,
    net: Option<NonSendMut<Net>>,
) {
    ui::free_cursor(&mut cursor);
    // The header's first bullet. Yaw and pitch are kept — they are where the
    // player is looking, not something they are doing — and the buttons and
    // both move axes go to zero. Quantized through `input`'s own two
    // functions, never a second copy: a paused frame that rounded yaw
    // differently would be a frame the server and the predictor disagree
    // about, which is the quantize-both-sides law with the stakes hidden.
    //
    // **Except the torch**, `input::gather`'s panel rule: the world does not
    // stop for this menu, and zeroing the latch put the flame out for the
    // sim and every other player while this screen kept drawing it lit.
    if let Some(mut net) = net {
        net.stance.run = false;
        let sel = net.sel;
        let lit = if net.light {
            sim_core::input::BTN_LIGHT
        } else {
            0
        };
        net.session.core.set_input(
            lit,
            super::input::yaw_u16(look.yaw),
            super::input::pitch_u8(look.pitch),
            0,
            0,
            sel,
        );
    }
}

pub fn setup(
    mut commands: Commands,
    connecting: NonSend<Connecting>,
    net: Option<NonSend<Net>>,
    mut chosen: ResMut<Chosen>,
) {
    *chosen = Chosen {
        alive: net
            .as_ref()
            .is_some_and(|n| !n.session.core.dead && n.session.watching.is_none()),
        ..default()
    };
    // Rust's logout warning: a body left asleep in a safe zone is killed
    // after twenty minutes (`world::SAFE_SLEEP_TICKS`), and leaving from
    // here leaves it asleep.
    let sleep_warning = net.as_ref().is_some_and(|n| {
        let core = &n.session.core;
        let [x, _, z] = core.eye_position();
        !core.dead && sim_core::town::safe(&core.haven().town, x, z)
    });
    let guest = net.as_ref().is_some_and(|n| n.session.guest);
    let addr = if connecting.addr.is_empty() {
        String::new()
    } else {
        format!(
            "connected to {}",
            crate::ui::streamer::server(&connecting.addr)
        )
    };

    // The invite. Drawn rather than copied to a clipboard because a clipboard
    // is a dependency this client does not have, and drawn *here* because
    // this is the screen a player is already on when they go to tell someone
    // where they are. `deeplink::link_for` is the one place the shareable
    // form is written, so what is on screen is what the parser accepts.
    //
    // **A link is only as good as the address it carries**, and a loopback one
    // is not shareable — a friend who follows `elo://join/gates/127.0.0.1:4433`
    // arrives at their own machine. Say nothing rather than offer a link that
    // is wrong for everyone but the person reading it.
    //
    // A browser build shares the play page instead (`deeplink::web_link_for`):
    // a tab has no launcher to open `elo://`, and the friend reading the link
    // in a browser may have none either.
    #[cfg(target_arch = "wasm32")]
    let link_for = crate::deeplink::web_link_for;
    #[cfg(not(target_arch = "wasm32"))]
    let link_for = crate::deeplink::link_for;
    let invite = match connecting.addr.rsplit_once(':').map(|(h, _)| h) {
        // Streamer mode: a viewer could follow the link (`ui::streamer`).
        Some(host) if is_shareable(host) && crate::ui::streamer::on() => {
            "invite link hidden (streamer mode)".to_string()
        }
        Some(host) if is_shareable(host) => format!("invite  {}", link_for(&connecting.addr)),
        _ => String::new(),
    };

    // No camera: the world's `Camera3d` is up, and the UI draws against it.
    commands
        .spawn((
            PauseRoot,
            // Not opaque: the world is still there and the player has not
            // left it. A dim wash is what says "paused" rather than "loading".
            ui::screen(Color::srgba(0.055, 0.047, 0.039, 0.86)),
        ))
        .with_children(|root| {
            // The same mark the splash, the menu and the loading screen
            // carry — the Esc menu is the front screen seen from inside the
            // world, so it must not be the one place the identity changes.
            root.spawn(ui::wordmark());
            root.spawn((
                ui::label(addr, 14.0, ui::DIM),
                Node {
                    margin: UiRect::bottom(Val::Px(2.0)),
                    ..default()
                },
            ));
            root.spawn((
                ui::label(invite, 13.0, ui::FAINT),
                Node {
                    margin: UiRect::bottom(Val::Px(14.0)),
                    ..default()
                },
            ));
            root.spawn((
                PauseFriends,
                ui::label(String::new(), 13.0, ui::FRIEND),
                Node {
                    max_width: Val::Px(560.0),
                    margin: UiRect::bottom(Val::Px(6.0)),
                    ..default()
                },
            ));
            root.spawn((
                PauseFriendRows,
                Node {
                    flex_direction: FlexDirection::Row,
                    flex_wrap: FlexWrap::Wrap,
                    justify_content: JustifyContent::Center,
                    column_gap: Val::Px(6.0),
                    row_gap: Val::Px(6.0),
                    max_width: Val::Px(620.0),
                    margin: UiRect::bottom(Val::Px(14.0)),
                    ..default()
                },
            ));

            if sleep_warning {
                root.spawn((
                    ui::strong(
                        "You are in THE GATE's safe zone. Leave now and you sleep here - \
                         a sleeper in a safe zone is killed after 20 minutes.",
                        14.0,
                        Color::srgb(0.95, 0.42, 0.36),
                    ),
                    Node {
                        max_width: Val::Px(460.0),
                        margin: UiRect::bottom(Val::Px(12.0)),
                        ..default()
                    },
                ));
            }
            for (i, (verb, name, detail)) in rows(chosen.alive).enumerate() {
                let detail = match verb {
                    Verb::Disconnect if guest => LEAVE_GUEST,
                    _ => *detail,
                };
                ui::verb_line(root, i + 1, name, detail, *verb);
            }

            root.spawn((
                ui::label(
                    "click a row, or press its number    -    Esc resumes",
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

/// The friends block's text: the online ones, else what the read said.
fn friend_lines(friends: &super::friends::Friends) -> String {
    match &friends.view {
        Some(v) => {
            let mut lines = crate::friends::online_lines(v, crate::shot::now_secs(), FRIEND_ROWS);
            if cfg!(not(target_arch = "wasm32")) && !v.friends.is_empty() {
                lines.push("whisper a friend anywhere: /w <name> <message>, /r to reply".into());
            }
            if !friends.status.is_empty() {
                lines.push(friends.status.clone());
            }
            lines.join("\n")
        }
        None if friends.me.is_some() => friends.status.clone(),
        None => String::new(),
    }
}

/// The buttons under the block: who invited you, newest first, then the
/// friends you could invite, online first, each list capped.
fn friend_buttons(
    friends: &super::friends::Friends,
    here: &str,
    rows: &[crate::ui::servers::Listing],
) -> Vec<(String, PauseFriend)> {
    let Some(v) = &friends.view else {
        return Vec::new();
    };
    let on_here = |a: &protocol::Address| {
        crate::friends::join_target(v, a, rows).is_ok_and(|addr| addr == here)
    };
    let mut out = Vec::new();
    for f in v.invites_in.iter().take(FRIEND_ROWS) {
        if let Some(a) = f.address().filter(|a| !on_here(a)) {
            out.push((format!("JOIN {}", f.label()), PauseFriend::Join(a)));
        }
    }
    let invitable = v.friends.iter().filter_map(|f| {
        let a = f.address()?;
        (!on_here(&a)).then(|| (format!("INVITE {}", f.label()), PauseFriend::Invite(a)))
    });
    out.extend(invitable.take(FRIEND_ROWS));
    out
}

/// Redraw the friends block when the list moved.
#[allow(clippy::too_many_arguments)]
pub fn friends_block(
    mut commands: Commands,
    friends: Option<Res<super::friends::Friends>>,
    mut shown: Local<Option<u64>>,
    fresh: Query<(), Added<PauseFriends>>,
    mut text: Query<&mut Text, With<PauseFriends>>,
    holder: Query<Entity, With<PauseFriendRows>>,
    connecting: NonSend<Connecting>,
    menu: Res<Menu>,
) {
    let Some(friends) = friends else {
        return;
    };
    // A screen just built draws on its first frame whatever the count says.
    if *shown == Some(friends.gen) && fresh.is_empty() {
        return;
    }
    *shown = Some(friends.gen);
    let body = friend_lines(&friends);
    for mut t in &mut text {
        if t.0 != body {
            t.0.clone_from(&body);
        }
    }
    let buttons = friend_buttons(&friends, &connecting.addr, &menu.rows);
    for e in &holder {
        commands
            .entity(e)
            .despawn_related::<Children>()
            .with_children(|r| {
                for (label, pick) in &buttons {
                    let join = matches!(pick, PauseFriend::Join(_));
                    r.spawn((ui::button(200.0, join), *pick))
                        .with_children(|b| {
                            b.spawn(ui::strong(label.clone(), 12.0, ui::TITLE));
                        });
                }
            });
    }
}

/// A press on a friend's button: send the invite, or leave this world for
/// theirs (the menu dials it, `friends::on_menu`).
pub fn friend_click(
    rows: Query<(&Interaction, &PauseFriend), Changed<Interaction>>,
    mut friends: Option<ResMut<super::friends::Friends>>,
    mut menu: ResMut<Menu>,
    mut next: ResMut<NextState<Screen>>,
    connecting: NonSend<Connecting>,
) {
    let Some(friends) = friends.as_deref_mut() else {
        return;
    };
    for (interaction, pick) in rows.iter() {
        if *interaction != Interaction::Pressed {
            continue;
        }
        match *pick {
            #[cfg(not(target_arch = "wasm32"))]
            PauseFriend::Invite(a) => {
                friends.act(crate::friends::Op::Invite, &super::friends::hex(a))
            }
            #[cfg(target_arch = "wasm32")]
            PauseFriend::Invite(_) => friends
                .say("Invites are sent from the desktop game - share the link above instead."),
            PauseFriend::Join(a) => {
                let got = match &friends.view {
                    Some(v) => crate::friends::join_target(v, &a, &menu.rows),
                    None => Err("your friends list has not loaded yet".into()),
                };
                match got {
                    Ok(addr) if addr == connecting.addr => {
                        friends.say("You're already on their server.")
                    }
                    Ok(addr) => {
                        menu.status = format!(
                            "left {} to join a friend",
                            crate::ui::streamer::server(&connecting.addr)
                        );
                        friends.pending_join = Some(addr);
                        next.set(Screen::Menu);
                    }
                    Err(why) => friends.say(why),
                }
            }
        }
    }
}

/// Mouse and keyboard, into one chosen verb.
///
/// A resource rather than two handlers acting directly, for the reason
/// `menu::Picked` exists: two input paths that each performed their own state
/// change could both fire in one frame.
#[derive(Resource, Default)]
pub struct Chosen {
    pub verb: Option<Verb>,
    /// Whether Respawn was drawn: what the digits count.
    alive: bool,
    /// Until when a second press on Respawn does it.
    armed: Option<f64>,
}

pub fn click(rows: Query<(&Interaction, &Verb), Changed<Interaction>>, mut chosen: ResMut<Chosen>) {
    for (interaction, verb) in rows.iter() {
        if *interaction == Interaction::Pressed {
            chosen.verb = Some(*verb);
        }
    }
}

pub fn keys(
    keyboard: Res<ButtonInput<KeyCode>>,
    mut chosen: ResMut<Chosen>,
    reports: Option<Res<super::report::Reports>>,
) {
    // The report composer is typing (F7 works on this screen too): a digit in
    // a sentence about a bug is not a menu choice.
    if reports.is_some_and(|r| r.open) {
        return;
    }
    if keyboard.just_pressed(KeyCode::Escape) {
        chosen.verb = Some(Verb::Resume);
        return;
    }
    let drawn = rows(chosen.alive).count();
    if let Some((verb, ..)) =
        ui::digit_pressed(&keyboard, drawn).and_then(|i| rows(chosen.alive).nth(i))
    {
        chosen.verb = Some(*verb);
    }
}

/// Act on the verb.
#[allow(clippy::too_many_arguments)]
pub fn act(
    mut chosen: ResMut<Chosen>,
    mut next: ResMut<NextState<Screen>>,
    mut settings: ResMut<Settings>,
    mut menu: ResMut<Menu>,
    mut panels: ResMut<super::panels::Ui>,
    connecting: NonSend<Connecting>,
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    mut exit: MessageWriter<AppExit>,
    reports: Option<ResMut<super::report::Reports>>,
    net: Option<NonSend<Net>>,
    time: Res<Time>,
) {
    let now = time.elapsed_secs_f64();
    let Some(verb) = chosen.verb.take() else {
        return;
    };
    match verb {
        Verb::Resume => {
            // Take the pointer back, so resuming does not need a click that
            // would also swing the axe. Not for a spectator, who has nothing
            // to aim and whose mouse `input::gather` leaves free.
            if !net.is_some_and(|n| n.session.watching.is_some()) {
                ui::lock_cursor(&mut cursor);
            }
            next.set(Screen::InWorld);
        }
        Verb::Island => {
            // Back into the world with the island page up, the way `O` opens
            // it; the pointer stays free because a panel owns it.
            panels.panel = super::panels::Panel::Island;
            panels.drag = None;
            panels.search_focus = false;
            panels.dirty = true;
            next.set(Screen::InWorld);
        }
        Verb::Settings => {
            settings.back = Screen::Paused;
            settings.dirty = false;
            next.set(Screen::Settings);
        }
        Verb::Report => {
            // Back into the world with the composer up, the way `Island`
            // opens its panel: the screenshot taken on Enter is then the
            // world the player is describing, not this menu over it.
            if let Some(mut reports) = reports {
                reports.open_composer();
                super::ui::free_cursor(&mut cursor);
            }
            next.set(Screen::InWorld);
        }
        Verb::Respawn => {
            if chosen.armed.is_none_or(|until| now > until) {
                chosen.armed = Some(now + ARMED_S);
                return;
            }
            // The death screen comes up from the world; a refusal (the wait)
            // is said in chat.
            if let Some(net) = net {
                let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
                if let Ok(len) = protocol::encode_chat(b"/kill", protocol::Channel::Local, &mut buf)
                {
                    let _ = net.session.send_action(&buf[..len]);
                }
            }
            ui::lock_cursor(&mut cursor);
            next.set(Screen::InWorld);
        }
        Verb::Disconnect => {
            // The status line is the intro screen's one job: say why the
            // player is looking at it. "You left" is a reason like any other.
            menu.status = if connecting.addr.is_empty() {
                "left the world".to_string()
            } else {
                format!("left {}", crate::ui::streamer::server(&connecting.addr))
            };
            next.set(Screen::Menu);
        }
        Verb::Quit => {
            exit.write(AppExit::Success);
        }
    }
}

/// The Respawn row's detail while its first press is armed, and its own again
/// once that lapses.
pub fn armed(
    chosen: Res<Chosen>,
    time: Res<Time>,
    rows: Query<(&Verb, &Children)>,
    mut text: Query<&mut Text>,
) {
    let on = chosen.armed.is_some_and(|t| time.elapsed_secs_f64() <= t);
    let want = if on {
        "press again to do it"
    } else {
        RESPAWN_DETAIL
    };
    for (verb, children) in &rows {
        let detail = children.last().filter(|_| *verb == Verb::Respawn);
        if let Some(mut t) = detail.and_then(|e| text.get_mut(*e).ok()) {
            if t.0 != want {
                t.0 = want.to_string();
            }
        }
    }
}

/// Would a link to this host mean anything to someone else?
///
/// Loopback and the unspecified address resolve to *the reader's own machine*,
/// so a link carrying one is not merely useless — it is actively wrong, and it
/// fails in the most confusing way available (the friend's client connects to
/// nothing, or to their own dev shard). A private-range address is a narrower
/// case and is deliberately allowed: two people on one LAN is a real way to
/// play this, and the address is correct for exactly the audience most likely
/// to be handed it.
fn is_shareable(host: &str) -> bool {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    !(h.is_empty()
        || h.eq_ignore_ascii_case("localhost")
        || h == "::"
        || h == "::1"
        || h == "0.0.0.0"
        // 127.0.0.0/8, all of it — 127.0.0.1 is the common one and
        // 127.0.1.1 is what a Debian box calls itself.
        || h.strip_prefix("127.")
            .is_some_and(|rest| rest.split('.').count() == 3))
}

/// Esc from the world opens this screen. Lives here rather than in `input`
/// because the verb belongs to the pause menu — `input::gather` used to own
/// Escape and did exactly one thing with it, releasing the pointer, which is
/// now this state's job to do properly.
pub fn open(keyboard: Res<ButtonInput<KeyCode>>, mut next: ResMut<NextState<Screen>>) {
    if keyboard.just_pressed(KeyCode::Escape) {
        next.set(Screen::Paused);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_drawn_row_has_a_key_that_reaches_it() {
        // The intro screen's rule, applied here: a bind the player is told
        // about must work, and a row the keyboard cannot reach is a row half
        // the players will not use. `keys` walks one digit a verb (its array
        // is sized by `VERBS.len()`, so a sixth verb without a digit is a
        // compile error), and digits stop at 9.
        assert!(VERBS.len() <= 9);
        // ...and no verb is drawn twice, which would make a digit ambiguous.
        for (i, a) in VERBS.iter().enumerate() {
            for b in VERBS.iter().skip(i + 1) {
                assert_ne!(a.0, b.0, "{:?} is drawn twice", a.0);
            }
        }
    }

    #[test]
    fn an_invite_is_offered_only_when_it_would_work_for_someone_else() {
        // The dev shard is the address this screen sees most often, and a
        // link to it is wrong for every reader but the one looking at it.
        for mine in [
            "127.0.0.1",
            "127.0.1.1",
            "localhost",
            "LOCALHOST",
            "0.0.0.0",
            "::1",
            "::",
            "",
        ] {
            assert!(!is_shareable(mine), "{mine:?} is not shareable");
        }
        for theirs in [
            "game.elopros.com",
            "10.0.0.4",
            "192.168.1.20",
            "203.0.113.7",
        ] {
            assert!(is_shareable(theirs), "{theirs:?} is shareable");
        }
        // A bracketed v6 literal arrives with its brackets on, from the same
        // `rsplit_once(':')` that produces every other host here (the last
        // colon: a v6 literal is full of them).
        assert!(!is_shareable("[::1]"));
        assert!(is_shareable("[2001:db8::1]"));
    }

    #[test]
    fn the_drawn_invite_is_a_link_the_parser_accepts() {
        // The screen and the parser must not be able to disagree about the
        // shareable form — this is what keeps `link_for` the single writer.
        let link = crate::deeplink::link_for("game.elopros.com:61234");
        assert_eq!(
            crate::deeplink::parse(&link)
                .expect("drawn link parses")
                .addr,
            "game.elopros.com:61234"
        );
    }

    #[test]
    fn resume_is_first_and_quit_is_last() {
        // Ordering is not cosmetic here: Esc picks `VERBS[0]` by way of
        // `Verb::Resume`, and the row nearest the pointer's rest position
        // should not be the one that closes the game.
        // Whether or not the Respawn row is drawn.
        for alive in [true, false] {
            assert_eq!(rows(alive).next().map(|r| r.0), Some(Verb::Resume));
            assert_eq!(rows(alive).last().map(|r| r.0), Some(Verb::Quit));
            assert_eq!(rows(alive).any(|r| r.0 == Verb::Respawn), alive);
        }
        assert_eq!(VERBS[0].0, Verb::Resume);
        assert_eq!(VERBS[VERBS.len() - 1].0, Verb::Quit);
    }
}
