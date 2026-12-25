//! Admin commands, parsed out of a chat line — **and that is the whole
//! transport decision** (`ALPHA.md` §3's admin lane, admin v0).
//!
//! A command arrives as an ordinary `KIND_CHAT` frame. Nothing on the wire
//! moves: no kind code, no subtype, no `PROTO_VER` bump, no golden. The
//! client needs no build to gain the lane — typing `/kick 259` in the chat
//! box already sends everything the server needs, which also means an
//! admin on an older client is still an admin.
//!
//! It is the reference game's own shape, arrived at from the other end:
//! their console takes text, and a command is a *sentence a person types*
//! rather than a packet a UI builds. The alternative — a `KIND_ADMIN`
//! message with typed fields — would spend a wire version on making the
//! client responsible for a syntax the server has to re-validate anyway.
//!
//! ## The rules this file exists to keep
//!
//! - **Parsing is pure and total.** Any 48 bytes in, `Option` out; a
//!   malformed command is `None` and never a panic. Every field is bounded
//!   by the parse, so a dispatcher downstream is handed numbers it can
//!   use rather than strings it must check.
//! - **It says nothing about permission.** A `Some` here means "this line
//!   is shaped like a command", never "this player may run it" — the
//!   allowlist lives server-side beside the wallets (`server/src/admin.rs`)
//!   and this crate has no business knowing who anybody is.
//! - **`/bug` is in the same table on purpose.** It is not an admin verb —
//!   anyone may file one (`ALPHA.md` §4) — but it is the same *shape*: a
//!   slash line the server acts on rather than relays. Splitting the two
//!   parsers would be two places for a leading slash to mean something.
//!
//! ## Targets are ids, not wallets
//!
//! `/kick 259` names a player by the id the death screen and the chat
//! prefix already show. A 42-character wallet would not fit a 48-byte
//! chat line beside a verb, and an admin reading a name off their own
//! screen is the interaction that actually happens. A **ban** still has
//! to outlive the session, so the server resolves the id to the wallet it
//! already holds — the admin types what they can see and the server
//! records what it can enforce.
//!
//! **`/unban` is the one verb that cannot take an id**: the player it names
//! is not on the shard, so no id exists. It takes the front of the wallet
//! instead ([`WalletPrefix`]), which `/ban`'s answer prints for exactly this.
//! A whole wallet does not fit (`/unban 0x` + 40 hex is 49 bytes), so the
//! `0x` is optional and six digits is enough; the server lifts a ban only
//! when one banned wallet matches. `/unban guests` lifts every guest
//! address ban at once.

use crate::ChatText;

/// The longest note `/bug` carries, bytes. Bounded by the chat line it
/// arrives in, so this is a slice of an already-sanitized text rather
/// than a second cap to keep in step.
pub const BUG_NOTE_MAX: usize = ChatText::CAP;

/// The fewest hex digits `/unban` takes: 24 bits, so two wallets sharing a
/// prefix by chance is one in sixteen million per pair. Ambiguity is still
/// refused server-side; this only keeps a stray `/unban 0` from being one.
pub const UNBAN_HEX_MIN: usize = 6;
/// A whole address's hex digits, the most a prefix can be.
pub const UNBAN_HEX_MAX: usize = 40;

/// The front of a wallet's hex, as `/unban` takes it: lowercase, no `0x`,
/// [`UNBAN_HEX_MIN`]`..=`[`UNBAN_HEX_MAX`] digits. Fixed bytes so the command
/// stays `Copy` and crosses the admin ring by value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalletPrefix {
    hex: [u8; UNBAN_HEX_MAX],
    len: u8,
}

impl WalletPrefix {
    /// One typed word, `0x` optional and any case. `None` for anything that
    /// is not hex or is outside the length bounds.
    pub fn parse(word: &str) -> Option<Self> {
        let digits = word
            .strip_prefix("0x")
            .or_else(|| word.strip_prefix("0X"))
            .unwrap_or(word)
            .as_bytes();
        if !(UNBAN_HEX_MIN..=UNBAN_HEX_MAX).contains(&digits.len())
            || !digits.iter().all(u8::is_ascii_hexdigit)
        {
            return None;
        }
        let mut hex = [0u8; UNBAN_HEX_MAX];
        for (out, b) in hex.iter_mut().zip(digits) {
            *out = b.to_ascii_lowercase();
        }
        Some(Self {
            hex,
            len: digits.len() as u8,
        })
    }

    /// The digits, lowercase ASCII, without the `0x`.
    pub fn as_bytes(&self) -> &[u8] {
        &self.hex[..self.len as usize]
    }
}

/// One parsed slash line.
///
/// Deliberately small and `Copy`: it crosses from the parse to the
/// dispatcher by value, like every other record in this crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminCmd {
    /// Drop this player's connection now. Their body stays as a sleeper —
    /// a kick is not a wipe.
    Kick { id: u32 },
    /// Kick, and remember the wallet so the next join is refused. A guest
    /// has none: the server bans the address it joined from, for guests.
    Ban { id: u32 },
    /// Forget the one banned wallet that starts with `prefix`.
    Unban { prefix: WalletPrefix },
    /// `/unban guests`: lift every guest address ban (a `/ban` on a guest
    /// bans the address it joined from, for the shard's uptime).
    UnbanGuests,
    /// A line from the house, to everybody, marked as the server's.
    Say { text: ChatText },
    /// Put the caller at another player's feet. Self-targeted movement
    /// only — an admin goes to the trouble, never the other way round,
    /// because teleporting a *player* is a verb with no counter-play.
    Teleport { id: u32 },
    /// Put `count` of item row `item` in the caller's own pockets.
    Give { item: u16, count: u16 },
    /// Write the world now rather than at the next cadence.
    SaveNow,
    /// Force the sky: a `sim_core::weather` preset code, or
    /// `weather::MODE_AUTO` to hand it back to the schedule — the
    /// reference's `weather.load` / `weather.reset`.
    Weather { mode: u8 },
    /// Move the day clock to a point in the day, per mille of `day_frac`
    /// (0 dawn, `DAY_PORTION` dusk) — the reference's `env.time`.
    Time { frac_pm: u16 },
    /// `/wipe <minutes>|now [bp]`: end this world `minutes` from now, with
    /// a countdown in chat (`server::wipe`). `bp` makes it a blueprint wipe
    /// whatever the cadence says.
    Wipe { minutes: u16, blueprints: bool },
    /// `/wipe cancel`: drop an admin's pending wipe (the schedule stays).
    WipeCancel,
    /// Bare `/wipe`: anyone may ask when the next one is.
    WipeWhen,
    /// `/restart <minutes>|now`: stop the shard `minutes` from now, with a
    /// countdown in chat, the world and every player flushed; the supervisor
    /// starts it again, on whatever build was staged meanwhile. A deploy that
    /// warns the island instead of dropping it (`server::wipe::Restart`).
    Restart { minutes: u16 },
    /// `/restart cancel`: drop a pending restart.
    RestartCancel,
    /// Not an admin verb: anyone may file one. The tick and the filer's
    /// position are stamped by the server, so the note is all a player
    /// has to type (`ALPHA.md` §4).
    Bug { note: ChatText },
    /// `/brain`: what the nearest animal is thinking — its state, target,
    /// hp and range — said to the asker only (`NOW.md` §0m item 8).
    Brain,
    /// `/who`: the connected player ids, said to the asker only.
    Who,
    /// `/suspects` (or `/sus`): the cheat checks' flags in their window —
    /// who, which check, its numbers and how long ago — newest first, said
    /// to the asking admin only. Admin-only: a flag is evidence about a
    /// named player, never a public accusation.
    Suspects,
    /// `/hall blank <name>`: take a name off everything earlier wipes left,
    /// the stone in THE GATE's street included (`server::standings`).
    HallBlank { name: ChatText },
    /// `/top` (or `/standings`, `/lb`): the wipe's standings and where the
    /// asker stands, said to the asker only. Anyone may ask.
    Top,
    /// `/ach` (or `/achievements`): the asker's achievements, set by set,
    /// said to the asker only. Anyone may ask.
    Achievements,
    /// `/team <verb> [id]` (wire v108): the team verbs the action lane
    /// carries (`ActionMsg::Team`), typed. Anyone may. `target` is 0 where
    /// none was given; a leading `#` on the id is the chat's own label.
    Team { op: u8, target: u32 },
    /// `/lang <code>|off` (wire v138): the language this player's captions
    /// are translated into (`lang.rs`), 0 for none. Anyone may. `quiet` is
    /// the client's own `/lang <code> auto` at join, which the server does
    /// not answer.
    Lang { lang: u8, quiet: bool },
    /// Bare `/lang`, or a code not in the list: which language, and the list.
    LangWhat,
    /// `/arena` (v153): go to this game's arena server, from inside the
    /// town's safe zone, on a handoff. Anyone may.
    Arena,
    /// `/kill` (or `/suicide`, `/respawn`): give up this body and pick where
    /// to wake. Anyone may.
    Kill,
    /// `/leave` (v153): on the arena, go back to the server you came from.
    /// Anyone may.
    Leave,
}

/// Is this line addressed to the server at all? Cheap enough to ask
/// before the parse, and it is the predicate the fan-out uses to decide
/// whether a line is chat.
#[inline]
pub fn is_command(text: &ChatText) -> bool {
    text.as_bytes().first() == Some(&b'/')
}

/// Parse a slash line, or `None` if it is not one this server knows.
///
/// **An unknown verb is `None` and the line is NOT relayed as chat** —
/// see the dispatcher. Typing `/kik 259` at a griefer should read as a
/// command that failed, never as a public message announcing what you
/// were trying to do.
pub fn parse(text: &ChatText) -> Option<AdminCmd> {
    if !is_command(text) {
        return None;
    }
    // Valid UTF-8 by `ChatText`'s construction, and control characters are
    // already refused there, so a split on spaces is total. Slicing at 1 is
    // safe on a char boundary because `is_command` just proved byte 0 is an
    // ASCII slash.
    let line = core::str::from_utf8(text.as_bytes()).ok()?;
    // **The verb and its tail are split ONCE, and the tail is what is left
    // over rather than a byte offset computed from the verb's length.**
    // That arithmetic was a bug: with a space after the slash — `/ say hi`,
    // which `ChatText::sanitize` permits because it only trims the ENDS —
    // `1 + verb.len()` pointed into the middle of the tail and `/ say hi`
    // broadcast "y hi". Deriving the remainder cannot drift that way, and
    // it also cannot land mid-character.
    let body = line[1..].trim_start_matches(' ');
    let (verb, rest) = match body.split_once(' ') {
        Some((v, r)) => (v, r),
        None => (body, ""),
    };
    let mut parts = rest.split(' ').filter(|s| !s.is_empty());
    match verb {
        "kick" => Some(AdminCmd::Kick {
            id: parts.next()?.parse().ok()?,
        }),
        "ban" => Some(AdminCmd::Ban {
            id: parts.next()?.parse().ok()?,
        }),
        "unban" => {
            let word = parts.next()?;
            if parts.next().is_some() {
                return None;
            }
            // Not hex, so never a wallet's front.
            if let "guests" | "guest" = word {
                return Some(AdminCmd::UnbanGuests);
            }
            Some(AdminCmd::Unban {
                prefix: WalletPrefix::parse(word)?,
            })
        }
        "tp" => Some(AdminCmd::Teleport {
            id: parts.next()?.parse().ok()?,
        }),
        "give" => {
            let item = parts.next()?.parse().ok()?;
            // A bare `/give 7` means one, which is what a person means.
            let count = match parts.next() {
                Some(c) => c.parse().ok()?,
                None => 1,
            };
            // Zero is a no-op dressed as a verb; refuse it at the parse so
            // the dispatcher never has to have an opinion.
            (count > 0).then_some(AdminCmd::Give { item, count })
        }
        "team" => {
            let op = match parts.next()? {
                "invite" | "inv" => crate::TEAM_OP_INVITE,
                "accept" | "join" | "yes" => crate::TEAM_OP_ACCEPT,
                "decline" | "no" => crate::TEAM_OP_DECLINE,
                "leave" | "quit" => crate::TEAM_OP_LEAVE,
                "kick" => crate::TEAM_OP_KICK,
                "promote" | "lead" => crate::TEAM_OP_PROMOTE,
                _ => return None,
            };
            let target = match parts.next() {
                None => 0,
                Some(w) => w.strip_prefix('#').unwrap_or(w).parse().ok()?,
            };
            (parts.next().is_none()).then_some(AdminCmd::Team { op, target })
        }
        "lang" | "language" => {
            let lang = match parts.next() {
                None => return Some(AdminCmd::LangWhat),
                Some("off" | "none") => 0,
                Some(code) => match crate::lang_of(code) {
                    Some(lang) => lang,
                    None => return Some(AdminCmd::LangWhat),
                },
            };
            let quiet = match parts.next() {
                None => false,
                Some("auto") => true,
                Some(_) => return None,
            };
            (parts.next().is_none()).then_some(AdminCmd::Lang { lang, quiet })
        }
        "save" => Some(AdminCmd::SaveNow),
        "brain" => Some(AdminCmd::Brain),
        "who" => Some(AdminCmd::Who),
        "suspects" | "sus" => (parts.next().is_none()).then_some(AdminCmd::Suspects),
        "top" | "standings" | "lb" | "leaderboard" => Some(AdminCmd::Top),
        "hall" => {
            let name = rest.trim_start().strip_prefix("blank ")?;
            Some(AdminCmd::HallBlank {
                name: ChatText::sanitize(name.as_bytes())?,
            })
        }
        "arena" | "ranked" => (parts.next().is_none()).then_some(AdminCmd::Arena),
        "kill" | "suicide" | "respawn" => (parts.next().is_none()).then_some(AdminCmd::Kill),
        "leave" | "back" => (parts.next().is_none()).then_some(AdminCmd::Leave),
        "ach" | "achievements" => Some(AdminCmd::Achievements),
        "wipe" => match parts.next() {
            None => Some(AdminCmd::WipeWhen),
            Some("cancel") => (parts.next().is_none()).then_some(AdminCmd::WipeCancel),
            Some(when) => {
                // A day out at most: a countdown longer than that is a
                // schedule, and the schedule is `shard.toml`'s.
                let minutes: u16 = match when {
                    "now" => 0,
                    m => m.parse().ok().filter(|&m| m <= 24 * 60)?,
                };
                let blueprints = match parts.next() {
                    None => false,
                    Some("bp") => true,
                    Some(_) => return None,
                };
                (parts.next().is_none()).then_some(AdminCmd::Wipe {
                    minutes,
                    blueprints,
                })
            }
        },
        "restart" => match parts.next()? {
            "cancel" => (parts.next().is_none()).then_some(AdminCmd::RestartCancel),
            when => {
                // An hour out at most: a restart is a deploy's minutes, and
                // anything longer is a wipe's schedule or a mistake.
                let minutes: u16 = match when {
                    "now" => 0,
                    m => m.parse().ok().filter(|&m| m <= 60)?,
                };
                (parts.next().is_none()).then_some(AdminCmd::Restart { minutes })
            }
        },
        "weather" => {
            use sim_core::weather::*;
            let mode = match parts.next()? {
                "auto" | "reset" => MODE_AUTO,
                "clear" => CLEAR,
                "overcast" | "cloudy" => OVERCAST,
                "fog" => FOG,
                "rain" => RAIN_MILD,
                "heavy" => RAIN_HEAVY,
                "storm" => STORM,
                _ => return None,
            };
            Some(AdminCmd::Weather { mode })
        }
        "time" => {
            // Named hours on the day's own curve: dawn is 0, dusk is
            // `DAY_PORTION`, noon halfway between, midnight halfway
            // through the night. A bare fraction is taken as it is.
            let day = (sim_core::limits::DAY_PORTION * 1000.0) as u16;
            let frac_pm = match parts.next()? {
                "dawn" | "sunrise" => 20,
                "morning" => day / 4,
                "noon" => day / 2,
                "afternoon" => day * 3 / 4,
                "dusk" | "sunset" => day - 20,
                "night" | "midnight" => day + (1000 - day) / 2,
                f => {
                    let v: f32 = f.parse().ok()?;
                    if !(0.0..1.0).contains(&v) {
                        return None;
                    }
                    (v * 1000.0) as u16
                }
            };
            Some(AdminCmd::Time { frac_pm })
        }
        // The tail of these two is free text, so it is the remainder
        // whole — never rejoined from the split, which would eat the runs
        // of spaces a person typed. Re-sanitized so it is a `ChatText` by
        // the same rule the whole line was; `None` for an empty tail,
        // because a `/say` with nothing to say is not a command.
        "say" => ChatText::sanitize(rest.as_bytes()).map(|text| AdminCmd::Say { text }),
        "bug" => ChatText::sanitize(rest.as_bytes()).map(|note| AdminCmd::Bug { note }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> ChatText {
        ChatText::sanitize(s.as_bytes()).expect("a legal chat line")
    }

    #[test]
    fn restart_parses() {
        assert_eq!(
            parse(&text("/restart 2")),
            Some(AdminCmd::Restart { minutes: 2 })
        );
        assert_eq!(
            parse(&text("/restart now")),
            Some(AdminCmd::Restart { minutes: 0 })
        );
        assert_eq!(
            parse(&text("/restart cancel")),
            Some(AdminCmd::RestartCancel)
        );
        for bad in ["/restart", "/restart 61", "/restart soon", "/restart 2 now"] {
            assert_eq!(parse(&text(bad)), None, "{bad}");
        }
    }

    /// It takes nobody's name: `/kill 259` is a typo, not a death.
    #[test]
    fn kill_is_only_ever_yourself() {
        for ok in ["/kill", "/suicide", "/respawn"] {
            assert_eq!(parse(&text(ok)), Some(AdminCmd::Kill), "{ok}");
        }
        assert_eq!(parse(&text("/kill 259")), None);
    }

    #[test]
    fn lang_parses() {
        let es = crate::lang_of("es").unwrap();
        assert_eq!(
            parse(&text("/lang es")),
            Some(AdminCmd::Lang {
                lang: es,
                quiet: false
            })
        );
        assert_eq!(
            parse(&text("/lang pt-BR auto")),
            Some(AdminCmd::Lang {
                lang: crate::lang_of("pt").unwrap(),
                quiet: true
            })
        );
        assert_eq!(
            parse(&text("/lang off")),
            Some(AdminCmd::Lang {
                lang: 0,
                quiet: false
            })
        );
        assert_eq!(parse(&text("/lang")), Some(AdminCmd::LangWhat));
        assert_eq!(parse(&text("/lang klingon")), Some(AdminCmd::LangWhat));
        assert_eq!(parse(&text("/lang es now")), None);
    }

    #[test]
    fn team_parses() {
        use crate::{TEAM_OP_ACCEPT, TEAM_OP_KICK, TEAM_OP_LEAVE};
        assert_eq!(
            parse(&text("/team leave")),
            Some(AdminCmd::Team {
                op: TEAM_OP_LEAVE,
                target: 0
            })
        );
        assert_eq!(
            parse(&text("/team kick #259")),
            Some(AdminCmd::Team {
                op: TEAM_OP_KICK,
                target: 259
            })
        );
        assert_eq!(
            parse(&text("/team accept 7")),
            Some(AdminCmd::Team {
                op: TEAM_OP_ACCEPT,
                target: 7
            })
        );
        for bad in ["/team", "/team dance", "/team kick ash", "/team kick 1 2"] {
            assert_eq!(parse(&text(bad)), None, "{bad}");
        }
    }

    #[test]
    fn wipe_parses() {
        let blank = |name: &[u8]| {
            let name = ChatText::sanitize(name).unwrap();
            Some(AdminCmd::HallBlank { name })
        };
        assert_eq!(parse(&text("/hall blank HAZEL")), blank(b"HAZEL"));
        assert_eq!(parse(&text("/hall blank  Big Al")), blank(b"Big Al"));
        for bad in ["/hall", "/hall blank", "/hall HAZEL", "/hall blankHAZEL"] {
            assert_eq!(parse(&text(bad)), None, "{bad}");
        }
        assert_eq!(parse(&text("/wipe")), Some(AdminCmd::WipeWhen));
        assert_eq!(parse(&text("/top")), Some(AdminCmd::Top));
        assert_eq!(parse(&text("/lb")), Some(AdminCmd::Top));
        assert_eq!(parse(&text("/arena")), Some(AdminCmd::Arena));
        assert_eq!(parse(&text("/ranked")), Some(AdminCmd::Arena));
        assert_eq!(parse(&text("/leave")), Some(AdminCmd::Leave));
        assert_eq!(parse(&text("/arena now")), None);
        assert_eq!(parse(&text("/ach")), Some(AdminCmd::Achievements));
        assert_eq!(parse(&text("/achievements")), Some(AdminCmd::Achievements));
        assert_eq!(parse(&text("/wipe cancel")), Some(AdminCmd::WipeCancel));
        assert_eq!(
            parse(&text("/wipe 10")),
            Some(AdminCmd::Wipe {
                minutes: 10,
                blueprints: false
            })
        );
        assert_eq!(
            parse(&text("/wipe now bp")),
            Some(AdminCmd::Wipe {
                minutes: 0,
                blueprints: true
            })
        );
        for bad in ["/wipe 1441", "/wipe soon", "/wipe 5 maybe", "/wipe 5 bp x"] {
            assert_eq!(parse(&text(bad)), None, "{bad}");
        }
    }

    #[test]
    fn weather_and_time_parse() {
        use sim_core::weather::{MODE_AUTO, STORM};
        assert_eq!(
            parse(&text("/weather storm")),
            Some(AdminCmd::Weather { mode: STORM })
        );
        assert_eq!(
            parse(&text("/weather auto")),
            Some(AdminCmd::Weather { mode: MODE_AUTO })
        );
        assert_eq!(parse(&text("/weather snow")), None);
        assert_eq!(parse(&text("/weather")), None);
        assert_eq!(
            parse(&text("/time 0.25")),
            Some(AdminCmd::Time { frac_pm: 250 })
        );
        assert_eq!(parse(&text("/time 1.5")), None);
        let Some(AdminCmd::Time { frac_pm }) = parse(&text("/time midnight")) else {
            panic!("midnight parses");
        };
        let night = (sim_core::limits::DAY_PORTION * 1000.0) as u16;
        assert!(frac_pm > night && frac_pm < 1000);
    }

    #[test]
    fn suspects_parses_bare() {
        assert_eq!(parse(&text("/suspects")), Some(AdminCmd::Suspects));
        assert_eq!(parse(&text("/sus")), Some(AdminCmd::Suspects));
        assert_eq!(parse(&text("/ sus")), Some(AdminCmd::Suspects));
        for bad in ["/suspects 259", "/sus all", "/suspect"] {
            assert_eq!(parse(&text(bad)), None, "{bad}");
        }
    }

    #[test]
    fn the_verbs_parse_with_their_arguments() {
        assert_eq!(parse(&text("/kick 259")), Some(AdminCmd::Kick { id: 259 }));
        assert_eq!(parse(&text("/ban 260")), Some(AdminCmd::Ban { id: 260 }));
        assert_eq!(
            parse(&text("/tp 261")),
            Some(AdminCmd::Teleport { id: 261 })
        );
        assert_eq!(
            parse(&text("/give 7 30")),
            Some(AdminCmd::Give { item: 7, count: 30 })
        );
        assert_eq!(parse(&text("/save")), Some(AdminCmd::SaveNow));
    }

    /// `/unban` takes the front of a wallet, `0x` optional and any case, and
    /// both spellings land on the same lowercase digits; a whole address's
    /// 40 digits still fit the line.
    #[test]
    fn unban_takes_a_wallet_prefix() {
        let want = WalletPrefix::parse("0011aabbcc").unwrap();
        assert_eq!(want.as_bytes(), b"0011aabbcc");
        for line in [
            "/unban 0011aabbcc",
            "/unban 0x0011AABBCC",
            "/unban  0X0011aaBBcc",
        ] {
            assert_eq!(
                parse(&text(line)),
                Some(AdminCmd::Unban { prefix: want }),
                "{line:?}"
            );
        }
        let line = "/unban 00112233445566778899aabbccddeeff00112233";
        let Some(AdminCmd::Unban { prefix }) = parse(&text(line)) else {
            panic!("a whole address parses");
        };
        assert_eq!(prefix.as_bytes(), &line.as_bytes()[7..]);
        assert_eq!(parse(&text("/unban guests")), Some(AdminCmd::UnbanGuests));
        assert_eq!(parse(&text("/unban  guest")), Some(AdminCmd::UnbanGuests));
        for bad in [
            "/unban",
            "/unban guests now",
            "/unban 12345",                                     // too short
            "/unban 0x12345",                                   // too short past the 0x
            "/unban zzzzzz",                                    // not hex
            "/unban 00112233 x",                                // a trailing word
            "/unban 00112233445566778899aabbccddeeff001122334", // 41 digits
            "/unban 0x",
        ] {
            assert_eq!(parse(&text(bad)), None, "{bad:?}");
        }
    }

    /// A bare `/give` means one of the thing, and a zero count is refused
    /// rather than executed as nothing.
    #[test]
    fn give_defaults_to_one_and_refuses_zero() {
        assert_eq!(
            parse(&text("/give 7")),
            Some(AdminCmd::Give { item: 7, count: 1 })
        );
        assert_eq!(parse(&text("/give 7 0")), None);
    }

    /// The free-text tail keeps what was typed, spaces included, and an
    /// empty one is not a command.
    #[test]
    fn the_text_verbs_keep_their_tail() {
        let Some(AdminCmd::Say { text: t }) = parse(&text("/say wipe in 5 minutes")) else {
            panic!("say did not parse");
        };
        assert_eq!(t.as_bytes(), b"wipe in 5 minutes");
        let Some(AdminCmd::Bug { note }) = parse(&text("/bug fell through the floor")) else {
            panic!("bug did not parse");
        };
        assert_eq!(note.as_bytes(), b"fell through the floor");
        assert_eq!(parse(&text("/say")), None);
        assert_eq!(parse(&text("/bug   ")), None);
    }

    /// Every rejection path, and the property that matters about all of
    /// them: a line that is not a command this server knows parses to
    /// `None` rather than to something.
    #[test]
    fn nonsense_is_refused_and_never_panics() {
        for s in [
            "hello",             // not a command at all
            "/",                 // no verb
            "/kik 259",          // unknown verb
            "/kick",             // missing argument
            "/kick abc",         // unparseable id
            "/kick 99999999999", // past a u32
            "/give abc 1",
            "/give 7 99999",
            "//",
            "/ 259",
        ] {
            assert_eq!(parse(&text(s)), None, "{s:?} should not parse");
        }
    }

    /// Extra spaces between a verb and its argument are a person typing,
    /// not a syntax error.
    #[test]
    fn runs_of_spaces_between_arguments_are_forgiven() {
        assert_eq!(
            parse(&text("/kick   259")),
            Some(AdminCmd::Kick { id: 259 })
        );
    }

    /// **A space after the slash is a person typing too, and it used to
    /// corrupt the tail.** The first cut computed the free-text tail as
    /// `1 + verb.len()` bytes into the line, which is only right when the
    /// verb starts at byte 1 — so `/ say hi` broadcast "y hi" and
    /// `/  say hello` broadcast "ay hello". Found by review; the
    /// regression is cheap to pin.
    #[test]
    fn a_space_after_the_slash_does_not_eat_the_tail() {
        for line in ["/say hi", "/ say hi", "/   say hi"] {
            let Some(AdminCmd::Say { text: t }) = parse(&text(line)) else {
                panic!("{line:?} did not parse as a say");
            };
            assert_eq!(t.as_bytes(), b"hi", "{line:?} mangled its tail");
        }
        assert_eq!(parse(&text("/ kick 259")), Some(AdminCmd::Kick { id: 259 }));
    }

    /// Multi-byte UTF-8 anywhere in the line must not panic — this parse
    /// runs on a `ChatText`, which permits any non-control UTF-8, and a
    /// panic on the sim thread is a shard crash any player could trigger
    /// by typing in chat.
    #[test]
    fn multibyte_text_never_panics() {
        for s in [
            "/say h\u{e9}llo w\u{f6}rld",
            "/\u{65e5}\u{672c}\u{8a9e}",
            "/ \u{65e5}\u{672c}\u{8a9e} \u{5f15}\u{6570}",
            "/say \u{1f525}\u{1f525}",
            "/kick \u{65e5}\u{672c}\u{8a9e}",
            "/give \u{4e03} 7",
            "/\u{65e5}",
            "/ ",
            "/  ",
        ] {
            // The assertion is that this RETURNS rather than panicking;
            // what it returns is each verb's own business above.
            let _ = parse(&text(s));
        }
        // And the one that must still work with a multi-byte tail.
        let Some(AdminCmd::Say { text: t }) = parse(&text("/say h\u{e9}llo")) else {
            panic!("a multi-byte tail must survive");
        };
        assert_eq!(t.as_bytes(), "h\u{e9}llo".as_bytes());
    }

    /// `is_command` and `parse` must agree about the leading slash, or a
    /// line could be withheld from chat by one and refused by the other —
    /// which is how a command would silently vanish.
    #[test]
    fn is_command_brackets_the_parser() {
        assert!(is_command(&text("/kick 259")));
        assert!(is_command(&text("/nonsense")));
        assert!(!is_command(&text("hello")));
        assert!(!is_command(&text("no /slash here")));
        // Anything the parser accepts, `is_command` must have admitted.
        assert!(parse(&text("hello")).is_none());
    }
}
