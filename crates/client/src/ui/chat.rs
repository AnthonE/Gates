//! The chat composer and the scrollback, as arithmetic.
//!
//! Chat was the one C→S message kind the native client could not send:
//! `KIND_CHAT` had no key and `pop_chat` had no reader, so the island was
//! silent in both directions. `ALPHA.md` §1 has it as global text plus a
//! 20 m local radius, and the server decides what those mean — the client
//! chooses a channel and types.
//!
//! Pure and in `ui/` because the two things that can be wrong here are both
//! arithmetic: **what `/g` does to the line that gets sent**, and **what the
//! composer does at the byte cap**. Both are testable without a window.
//!
//! ## The cap is bytes, not characters
//!
//! `CHAT_MAX_BYTES` is 120 UTF-8 *bytes* and `sanitize` refuses anything over
//! it outright — it does not truncate. A composer that counted characters
//! would let a player type 120 emoji, refuse to encode, and report nothing;
//! one that truncated bytes could split a codepoint and produce a line that
//! is not UTF-8, which `sanitize` also refuses. So [`Composer::push`] admits
//! a character only when the whole of it fits, which is the only rule that
//! keeps "what you can type" and "what will send" the same set.

use client_core::named::{mark_name, unmark, with_names};
use protocol::chat::{Channel, ChatText, CHAT_MAX_BYTES, NAME_MARK};
use protocol::Address;

/// The `/g ` prefix that sends a line to everyone instead of to the 20 m
/// radius. Consumed by the client — the server is told the channel in a
/// bit, and never sees these two characters.
pub const GLOBAL_PREFIX: &str = "/g ";
/// The `/t ` prefix that sends a line to the team (wire v108), wherever
/// they are. The client's, like `/g `.
pub const TEAM_PREFIX: &str = "/t ";

/// `/w <friend> <words>`: a whisper to an Elo Pros friend, wherever they are,
/// carried on the hive (`crate::hive`), never on the shard.
pub const WHISPER_PREFIX: &str = "/w ";
/// `/r <words>`: answer whoever whispered last.
pub const REPLY_PREFIX: &str = "/r ";

/// A typed whisper: to a friend named by the player, or a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Whispered {
    /// `/w <who> <text>`: `who` as typed (a name or a wallet).
    To(String, String),
    /// `/r <text>`.
    Reply(String),
}

/// The line as a whisper, if it is one. `/w ash` with nothing to say is a
/// whisper with no words: `Some` with an empty text, so the caller can say
/// why nothing went.
pub fn whisper(line: &str) -> Option<Whispered> {
    if let Some(rest) = line.strip_prefix(REPLY_PREFIX) {
        return Some(Whispered::Reply(rest.trim().to_string()));
    }
    if line.trim_end() == "/r" {
        return Some(Whispered::Reply(String::new()));
    }
    let rest = line
        .strip_prefix(WHISPER_PREFIX)
        .or_else(|| (line.trim_end() == "/w").then_some(""))?;
    let rest = rest.trim_start();
    let (who, text) = rest.split_once(' ').unwrap_or((rest, ""));
    Some(Whispered::To(who.to_string(), text.trim().to_string()))
}

/// Which way a whisper went, on a line in the scrollback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Whisper {
    /// A line said on the shard.
    #[default]
    No,
    /// A friend whispered this to you.
    From,
    /// You whispered this to them; the relay took it.
    To,
}

/// How many lines the scrollback holds. Bounded like every other client
/// store (wall 4); the oldest is evicted.
pub const LOG_CAP: usize = 24;

/// Characters of the line being typed that the composer bar draws (its
/// tail): about what fits the bar beside the channel and the hint.
pub const SHOWN_CHARS: usize = 40;

/// How long a line stays up with the composer shut, then how long it takes
/// to fade. Rust's chat: a line is there while it is news, and opening chat
/// brings the recent ones back.
pub const SHOW_S: f32 = 10.0;
pub const FADE_S: f32 = 1.5;

/// The line being typed.
#[derive(Debug, Clone)]
pub struct Composer {
    pub text: String,
    pub open: bool,
    /// Where an unprefixed line goes. Sticky across opens, and `Tab` cycles
    /// it, the way Rust's chat remembers Team vs Global.
    pub channel: Channel,
}

/// Chat opens on Global, Rust's own default: a line typed with nobody
/// near is otherwise a line nobody reads (operator, 2026-10-17).
impl Default for Composer {
    fn default() -> Self {
        Self {
            text: String::new(),
            open: false,
            channel: Channel::Global,
        }
    }
}

impl Composer {
    /// Add one character if the whole of it fits inside the byte cap.
    ///
    /// Returns whether it went in, so a caller can decide whether anything
    /// needs redrawing. Control characters, and the ones that hide or
    /// reorder text, are refused here rather than at encode: `sanitize`
    /// would refuse the whole line for one of them, and silently losing a
    /// typed line is worse than never accepting the key.
    pub fn push(&mut self, c: char) -> bool {
        if protocol::chat::refused_char(c) {
            return false;
        }
        if self.text.len() + c.len_utf8() > CHAT_MAX_BYTES {
            return false;
        }
        self.text.push(c);
        true
    }

    /// Remove the last character. Pops a whole codepoint, never a byte.
    pub fn backspace(&mut self) -> bool {
        self.text.pop().is_some()
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }

    /// `Tab`: Global → Team → Local → Global.
    pub fn cycle(&mut self) {
        self.channel = match self.channel {
            Channel::Global => Channel::Team,
            Channel::Team => Channel::Local,
            Channel::Local => Channel::Global,
        };
    }

    /// The channel the line would go to as typed: a `/g ` or `/t ` prefix
    /// wins over the sticky one.
    pub fn target(&self) -> Channel {
        if self.text.starts_with(GLOBAL_PREFIX) || self.text.trim_end() == "/g" {
            Channel::Global
        } else if self.text.starts_with(TEAM_PREFIX) || self.text.trim_end() == "/t" {
            Channel::Team
        } else {
            self.channel
        }
    }

    /// The typed line without its channel prefix, as drawn in the bar.
    pub fn body(&self) -> &str {
        self.text
            .strip_prefix(GLOBAL_PREFIX)
            .or_else(|| self.text.strip_prefix(TEAM_PREFIX))
            .unwrap_or(&self.text)
    }

    /// The tail of [`Composer::body`] that fits the one-line bar: a line
    /// can hold more than the bar shows, and the end is where the typing is.
    pub fn shown(&self) -> String {
        let body = self.body();
        let n = body.chars().count();
        if n <= SHOWN_CHARS {
            return body.to_string();
        }
        let tail: String = body.chars().skip(n - (SHOWN_CHARS - 1)).collect();
        format!("…{tail}")
    }

    /// How many bytes are left. Drawn beside the composer, because a cap the
    /// player cannot see is a cap that feels like a broken keyboard.
    pub fn remaining(&self) -> usize {
        CHAT_MAX_BYTES.saturating_sub(self.text.len())
    }

    /// What the composer would send: the channel, and the sanitized line.
    ///
    /// `None` when there is nothing to send — an empty line, a line that is
    /// only the prefix, or one `sanitize` refuses. The prefix is stripped
    /// **before** sanitizing so that `/g` costs the player none of their 48
    /// bytes.
    pub fn outgoing(&self) -> Option<(Channel, ChatText)> {
        let (channel, body) = if let Some(rest) = self.text.strip_prefix(GLOBAL_PREFIX) {
            (Channel::Global, rest)
        } else if let Some(rest) = self.text.strip_prefix(TEAM_PREFIX) {
            (Channel::Team, rest)
        } else if matches!(self.text.trim_end(), "/g" | "/t") {
            // `/g` alone, with nothing after it, is a channel switch with no
            // message — not a line reading "/g".
            return None;
        } else {
            (self.channel, self.text.as_str())
        };
        ChatText::sanitize(body.as_bytes()).map(|t| (channel, t))
    }
}

impl Line {
    /// The shard said it, and nobody else: a whisper from off the shard has no
    /// speaker either.
    fn is_servers(&self) -> bool {
        self.speaker == SERVER && self.whisper == Whisper::No && self.name == SERVER_NAME
    }
}

/// What the shard's own lines are signed.
const SERVER_NAME: &str = "SERVER";

/// The speaker of the shard's own lines: no body has id 0.
pub const SERVER: u32 = 0;

/// Who a line is from and what it says, for `text` said by `speaker` who is
/// called `name`. The shard's own words come as `[server] ` and the words
/// (`server::admin::server_line`), and were drawn as a player's:
/// `[Global] #0: [server] the island is restarting`.
pub fn said(speaker: u32, name: String, text: &str) -> (String, String) {
    if speaker != SERVER {
        return (name, text.to_string());
    }
    let words = text.strip_prefix("[server] ").unwrap_or(text);
    (SERVER_NAME.into(), words.to_string())
}

/// The speaker's name as drawn: [`Line::name`], or a made-up one in
/// streamer mode (`ui::streamer`). Decided at draw time, so the scrollback
/// keeps the real name and turning streamer mode off brings it back.
pub fn shown_name(line: &Line) -> String {
    shown_name_if(super::streamer::on(), line)
}

pub fn shown_name_if(streamer: bool, line: &Line) -> String {
    if !streamer || line.is_servers() {
        return line.name.clone();
    }
    let key = match line.face {
        Some((a, _)) if !a.is_guest() => {
            let hex = a.to_hex();
            core::str::from_utf8(&hex).unwrap_or("").to_string()
        }
        _ => format!("#{}", line.speaker),
    };
    let name = super::streamer::alias(&key);
    if line.name.ends_with(" (agent)") {
        format!("{name} (agent)")
    } else {
        name
    }
}

/// What a line says, as drawn. In streamer mode a player named in one of the
/// shard's own lines is a made-up name there too; what players type is theirs.
pub fn shown_words(line: &Line) -> String {
    shown_words_if(super::streamer::on(), line)
}

pub fn shown_words_if(streamer: bool, line: &Line) -> String {
    if !line.is_servers() {
        line.text.clone()
    } else if streamer {
        with_names(&line.text, super::streamer::alias)
    } else {
        unmark(&line.text)
    }
}

/// How the sentences before [`NAME_MARK`] open when a list of names follows.
const LISTS: [&str; 4] = [
    "IT WENT. It took ",
    "IT WENT. Up there: ",
    "fed most by ",
    "the crown took ",
];
const BOARDS: [&str; 4] = ["ISLAND", "WORKS", "HOARD", "FIGHT"];
/// A list ran on to a next line, bare names, once a line was past this: 110
/// bytes less the longest name and its comma.
const ROLL_FULL: usize = 110 - 2 - protocol::NAME_MAX_BYTES;
/// How soon that next line comes: the shard says them in one breath.
const ROLL_S: f64 = 1.0;

/// `words` from a shard that marks no names, its names marked by the
/// sentences it had. `rolling`: the line before was a list with no room left.
/// A line with no name in it comes back as it was.
fn mark_old(words: &str, rolling: bool) -> String {
    if let Some(names) = LISTS.iter().find_map(|h| words.strip_prefix(h)) {
        let head = &words[..words.len() - names.len()];
        return format!("{head}{}", mark_list(names));
    }
    if let Some((wipe, name)) = words
        .strip_prefix("wipe ")
        .and_then(|w| w.split_once(" went to "))
    {
        return format!("wipe {wipe} went to {}", mark_name(name));
    }
    // `leads: ISLAND ASH 1,240`, `ISLAND ASH 1,240`, `island goes to ASH 1,240`.
    let board = words.strip_prefix("leads: ").unwrap_or(words);
    let led = BOARDS.iter().find_map(|b| {
        board
            .strip_prefix(b)
            .and_then(|r| r.strip_prefix(' '))
            .or_else(|| {
                board
                    .strip_prefix(&*b.to_ascii_lowercase())
                    .and_then(|r| r.strip_prefix(" goes to "))
            })
    });
    if let Some((name, score)) = led.and_then(|r| r.rsplit_once(' ')) {
        if score.bytes().all(|c| c.is_ascii_digit() || c == b',') {
            let head = &words[..words.len() - name.len() - score.len() - 1];
            return format!("{head}{} {score}", mark_name(name));
        }
    }
    // `/suspects`: `#259 ASH snap 5/12 41deg 2m ago`.
    if let Some((id, rest)) = words.strip_prefix('#').and_then(|w| w.split_once(' ')) {
        let end = [" snap ", " head ", " wall "]
            .iter()
            .filter_map(|c| rest.rfind(c))
            .max();
        if let Some(end) = end.filter(|_| id.bytes().all(|c| c.is_ascii_digit())) {
            return format!("#{id} {}{}", mark_name(&rest[..end]), &rest[end..]);
        }
    }
    if rolling {
        return mark_list(words);
    }
    mark_wallets(words)
}

/// `ASH, ROOK and 3 more`, each name marked and the counts left alone.
fn mark_list(names: &str) -> String {
    let count = |s: &str| s.len() <= 3 && s.bytes().all(|c| c.is_ascii_digit());
    let more = |s: &str| {
        s.strip_prefix("and ")
            .and_then(|s| s.strip_suffix(" more"))
            .is_some_and(count)
    };
    let marked: Vec<String> = names
        .split(", ")
        .map(|part| {
            let last = part.rfind(" and ").filter(|&i| more(&part[i + 1..]));
            if count(part) || more(part) || part.strip_suffix(" with no name").is_some_and(count) {
                part.to_string()
            } else if let Some(i) = last {
                format!("{}{}", mark_name(&part[..i]), &part[i..])
            } else {
                mark_name(part)
            }
        })
        .collect();
    marked.join(", ")
}

/// Every wallet in `words`, whole or shortened (`0x12ab..cdef`), marked.
fn mark_wallets(words: &str) -> String {
    let mut out = String::with_capacity(words.len());
    let mut rest = words;
    while let Some(at) = rest.find("0x") {
        let hex = |c: char| c.is_ascii_hexdigit() || c == '.';
        let tail = &rest[at + 2..];
        let end = at + 2 + tail.find(|c| !hex(c)).unwrap_or(tail.len());
        out.push_str(&rest[..at]);
        if end - at >= 6 {
            out.push_str(&mark_name(&rest[at..end]));
        } else {
            out.push_str(&rest[at..end]);
        }
        rest = &rest[end..];
    }
    out + rest
}

/// One line in the scrollback.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    pub speaker: u32,
    /// What the speaker is called (`ui::names::label`), settled when the
    /// line arrived so the scrollback never renames a line under a reader.
    pub name: String,
    pub channel: Channel,
    pub text: String,
    /// The speaker's wallet and picture revision, for the avatar, settled
    /// with the name. `None` for a guest or a tag that has not landed.
    pub face: Option<(Address, u32)>,
    /// The speaker is an Elo Pros friend (or your buddy), settled with the
    /// name: the head is drawn in the friend colour.
    pub friend: bool,
    /// When it arrived, seconds on the client's clock. The fade reads it.
    pub at: f64,
    /// Words said out loud, transcribed by the shard (a caption, v138).
    pub voice: bool,
    /// The language the text was translated from, 0 for the words as said
    /// or typed (`protocol::lang`).
    pub lang: u8,
    /// Which caption this line is: the speaker's utterance number for a
    /// voice line, `protocol::caption_key` of the text for a typed one. A
    /// translation finds its line by it.
    pub key: u16,
    /// A whisper between friends rather than a line on the shard.
    pub whisper: Whisper,
}

/// The scrollback: bounded, oldest evicted.
#[derive(Debug, Default)]
pub struct Log {
    pub lines: Vec<Line>,
    /// When a shard that marks no names last filled a line with a list of
    /// them ([`mark_old`]).
    rolled: Option<f64>,
}

impl Log {
    pub fn push(&mut self, mut line: Line) {
        if line.is_servers() && !line.text.contains(NAME_MARK) {
            let rolling = self.rolled.is_some_and(|t| line.at - t <= ROLL_S);
            let full = line.text.len() > ROLL_FULL;
            let list = LISTS.iter().any(|h| line.text.starts_with(h)) || rolling;
            line.text = mark_old(&line.text, rolling);
            self.rolled = (list && full).then_some(line.at);
        }
        if self.lines.len() >= LOG_CAP {
            self.lines.remove(0);
        }
        self.lines.push(line);
    }

    /// A caption (v138), as a line: `more` continues the speaker's last
    /// piece of the same caption in the same language. A translation
    /// replaces the line it translates, the words as said or the line as
    /// typed, rather than adding a second; one with nothing to replace is
    /// a line of its own.
    pub fn caption(&mut self, line: Line, more: bool) {
        let same = |l: &Line| {
            l.speaker == line.speaker
                && l.voice == line.voice
                && l.key == line.key
                && (line.voice || l.channel == line.channel)
        };
        if more {
            if let Some(l) = self
                .lines
                .iter_mut()
                .rev()
                .find(|l| same(l) && l.lang == line.lang)
            {
                l.text.push(' ');
                l.text.push_str(&line.text);
                l.at = line.at;
                return;
            }
        } else if line.lang != 0 {
            if let Some(l) = self.lines.iter_mut().rev().find(|l| same(l)) {
                l.text = line.text;
                l.lang = line.lang;
                l.at = line.at;
                return;
            }
        }
        self.push(line);
    }

    /// The channel tag drawn before a name: Rust's `[Team]`. Local is the
    /// default and goes bare.
    pub fn tag(channel: Channel) -> &'static str {
        match channel {
            Channel::Global => "[Global]",
            Channel::Team => "[Team]",
            Channel::Local => "",
        }
    }

    /// The coloured half of a line: tag and name, then a colon. The name is
    /// the one the shard told everyone (`EventMsg::Tag`), so two players
    /// reading the same conversation read the same names. Words said out
    /// loud are `[Voice]`; a translation names the language it came from.
    pub fn head(line: &Line) -> String {
        let name = shown_name(line);
        match line.whisper {
            Whisper::From => return format!("[Whisper] {name}: "),
            Whisper::To => return format!("[To {name}]: "),
            Whisper::No => {}
        }
        let tag = if line.is_servers() {
            ""
        } else if line.voice {
            "[Voice]"
        } else {
            Self::tag(line.channel)
        };
        let from = match protocol::lang_code(line.lang) {
            Some(code) => format!(" [{code}]"),
            None => String::new(),
        };
        match tag {
            "" => format!("{name}{from}: "),
            tag => format!("{tag} {name}{from}: "),
        }
    }

    /// How visible a line `age_s` old is: whole while it is news or while
    /// the composer is open, then a fade to nothing.
    pub fn alpha(age_s: f32, open: bool) -> f32 {
        if open {
            return 1.0;
        }
        (1.0 - (age_s - SHOW_S) / FADE_S).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn composed(s: &str) -> Composer {
        Composer {
            text: s.to_string(),
            open: true,
            ..Composer::default()
        }
    }

    #[test]
    fn streamer_mode_renames_a_line_at_draw_and_keeps_it_underneath() {
        let l = Line {
            speaker: 4,
            name: "Ash".into(),
            channel: Channel::Team,
            text: "hi".into(),
            face: None,
            friend: false,
            at: 0.0,
            ..Line::default()
        };
        assert_eq!(shown_name_if(false, &l), "Ash");
        let a = shown_name_if(true, &l);
        assert_ne!(a, "Ash");
        assert_eq!(l.name, "Ash", "the scrollback keeps the real name");
    }

    #[test]
    fn a_plain_line_is_global() {
        let (channel, text) = composed("hello").outgoing().expect("sends");
        assert_eq!(channel, Channel::Global);
        assert_eq!(text.as_bytes(), b"hello");
    }

    #[test]
    fn a_whisper_names_a_friend_then_says_something() {
        use super::{whisper, Whispered};
        assert_eq!(
            whisper("/w ash meet at  the gate "),
            Some(Whispered::To("ash".into(), "meet at  the gate".into()))
        );
        assert_eq!(
            whisper("/w ash"),
            Some(Whispered::To("ash".into(), String::new()))
        );
        assert_eq!(
            whisper("/w"),
            Some(Whispered::To(String::new(), String::new()))
        );
        assert_eq!(
            whisper("/r on my way"),
            Some(Whispered::Reply("on my way".into()))
        );
        assert_eq!(whisper("/r"), Some(Whispered::Reply(String::new())));
        assert_eq!(whisper("/wave"), None);
        assert_eq!(whisper("hello /w ash"), None);
    }

    /// The names in the shard's own lines are made up in streamer mode, by its
    /// marks or, from a shard too old to mark them, by its sentences; what
    /// the line says besides stays, and off it reads as it was sent.
    #[test]
    fn streamer_mode_hides_the_names_in_the_shards_lines() {
        let heard = |log: &mut Log, text: &str, at| {
            let (name, text) = said(SERVER, "#0".into(), &format!("[server] {text}"));
            log.push(Line {
                name,
                text,
                channel: Channel::Global,
                at,
                ..Line::default()
            });
            let l = log.lines.last().unwrap();
            (shown_words_if(false, l), shown_words_if(true, l))
        };
        let made_up = super::super::streamer::alias;
        let mut log = Log::default();
        let (off, on) = heard(
            &mut log,
            &format!("it took {} and 2 more", mark_name("Zed")),
            0.0,
        );
        assert_eq!(off, "it took Zed and 2 more");
        assert_eq!(on, format!("it took {} and 2 more", made_up("Zed")));

        // As a shard before the marks said them.
        let z = made_up("Zed Q");
        let y = made_up("0x12ab..cdef");
        for (line, want) in [
            ("wipe 5 went to Zed Q", format!("wipe 5 went to {z}")),
            (
                "the crown took Zed Q, 0x12ab..cdef and 13 more",
                format!("the crown took {z}, {y} and 13 more"),
            ),
            (
                "IT WENT. It took Zed Q, 0x12ab..cdef, and 9 more",
                format!("IT WENT. It took {z}, {y}, and 9 more"),
            ),
            (
                "IT WENT. Up there: Zed Q",
                format!("IT WENT. Up there: {z}"),
            ),
            ("fed most by Zed Q", format!("fed most by {z}")),
            (
                "leads: ISLAND Zed Q 1,240",
                format!("leads: ISLAND {z} 1,240"),
            ),
            ("FIGHT Zed Q 3", format!("FIGHT {z} 3")),
            ("hoard goes to Zed Q 12", format!("hoard goes to {z} 12")),
            (
                "#259 Zed Q wall 5 on #260 40m 2m ago",
                format!("#259 {z} wall 5 on #260 40m 2m ago"),
            ),
            ("banned 257 (0x12ab..cdef)", format!("banned 257 ({y})")),
            // And what has no name in it stays.
            ("IT WENT. It took 3", "IT WENT. It took 3".into()),
            (
                "the crown took 3 with no name",
                "the crown took 3 with no name".into(),
            ),
            ("ISLAND: nobody yet", "ISLAND: nobody yet".into()),
            (
                "you: island #4 - works -",
                "you: island #4 - works -".into(),
            ),
            ("WIPE in 10 min", "WIPE in 10 min".into()),
        ] {
            assert_eq!(heard(&mut log, line, 1.0), (line.to_string(), want));
        }

        // A long list runs on to bare names, for that breath only.
        let names: Vec<String> = (10..16).map(|i| format!("LONGEST NAME {i}X")).collect();
        let (_, on) = heard(
            &mut log,
            &format!("IT WENT. It took {}", names[..5].join(", ")),
            5.0,
        );
        assert!(!on.contains("LONGEST"), "{on}");
        let (_, on) = heard(&mut log, &names[5], 5.0);
        assert_eq!(on, made_up(&names[5]));
        assert_eq!(heard(&mut log, "the works wake", 5.0).1, "the works wake");
        heard(
            &mut log,
            &format!("fed most by {}", names[..5].join(", ")),
            6.0,
        );
        assert_eq!(heard(&mut log, "the works wake", 60.0).1, "the works wake");

        // A player typing the same words is a player.
        let theirs = Line {
            speaker: 259,
            name: "Ash".into(),
            text: "wipe 5 went to Zed".into(),
            ..Line::default()
        };
        log.push(theirs.clone());
        assert_eq!(log.lines.last(), Some(&theirs));
        assert_eq!(shown_words_if(true, &theirs), "wipe 5 went to Zed");
    }

    /// The shard's lines are its own, not a player's called `#0`, whichever
    /// way streamer mode is; a player who types the prefix is still themself.
    #[test]
    fn the_shards_own_lines_are_signed_by_it() {
        use super::{said, shown_name_if};
        let line = |speaker, text| {
            let (name, text) = said(speaker, format!("#{speaker}"), text);
            Line {
                speaker,
                name,
                text,
                channel: Channel::Global,
                ..Line::default()
            }
        };
        let l = line(0, "[server] IT WENT. It took ash");
        assert_eq!(Log::head(&l), "SERVER: ");
        assert_eq!(l.text, "IT WENT. It took ash");
        assert_eq!(shown_name_if(true, &l), "SERVER");
        let l = line(259, "[server] free guns at the gate");
        assert_eq!(Log::head(&l), "[Global] #259: ");
        assert!(l.text.starts_with("[server] "));
        let from_afar = Line {
            name: "Ash".into(),
            whisper: super::Whisper::From,
            ..Line::default()
        };
        assert_ne!(shown_name_if(true, &from_afar), "Ash", "still made up");
    }

    #[test]
    fn the_team_prefix_is_stripped_like_the_global_one() {
        let (channel, text) = composed("/t on my way").outgoing().expect("sends");
        assert_eq!(channel, Channel::Team);
        assert_eq!(text.as_bytes(), b"on my way");
        assert!(composed("/t").outgoing().is_none());
        assert!(composed("/t ").outgoing().is_none());
    }

    /// The prefix is the client's and never reaches the wire — the channel
    /// crosses as a bit.
    #[test]
    fn the_global_prefix_is_stripped_and_costs_no_bytes() {
        let (channel, text) = composed("/g hello").outgoing().expect("sends");
        assert_eq!(channel, Channel::Global);
        assert_eq!(text.as_bytes(), b"hello");
    }

    #[test]
    fn a_bare_channel_switch_sends_nothing() {
        assert!(composed("/g").outgoing().is_none());
        assert!(composed("/g   ").outgoing().is_none());
        assert!(composed("/g ").outgoing().is_none());
    }

    #[test]
    fn an_empty_line_sends_nothing() {
        assert!(composed("").outgoing().is_none());
        assert!(composed("    ").outgoing().is_none());
    }

    /// The cap is bytes. A composer that counted characters would let a
    /// player type a line that then refuses to encode with nothing said.
    #[test]
    fn the_cap_is_bytes_and_admits_only_whole_characters() {
        let mut c = Composer::default();
        // 'é' is two bytes; fill to one byte short of the cap.
        while c.text.len() < CHAT_MAX_BYTES - 1 {
            assert!(c.push('a'));
        }
        assert_eq!(c.remaining(), 1);
        // Two bytes will not fit in one, and must not go in half.
        assert!(!c.push('é'));
        assert_eq!(c.text.len(), CHAT_MAX_BYTES - 1);
        // One byte still does.
        assert!(c.push('a'));
        assert_eq!(c.remaining(), 0);
        assert!(!c.push('a'));
    }

    /// Whatever the composer let you type must be something `sanitize`
    /// accepts — the whole point of enforcing the cap at the keystroke.
    #[test]
    fn anything_the_composer_accepts_will_encode() {
        let mut c = Composer::default();
        for ch in "héllo wörld ¡buenos días! ✓✓✓✓✓✓✓✓✓✓✓✓✓✓✓✓".chars()
        {
            c.push(ch);
        }
        assert!(c.text.len() <= CHAT_MAX_BYTES);
        let (_, text) = c.outgoing().expect("a non-empty line must send");
        assert!(std::str::from_utf8(text.as_bytes()).is_ok());
    }

    #[test]
    fn backspace_pops_a_codepoint_not_a_byte() {
        let mut c = composed("aé");
        assert_eq!(c.text.len(), 3);
        assert!(c.backspace());
        assert_eq!(c.text, "a");
        assert!(c.backspace());
        assert!(!c.backspace());
    }

    #[test]
    fn control_characters_are_refused_at_the_key() {
        let mut c = Composer::default();
        assert!(!c.push('\n'));
        assert!(!c.push('\t'));
        assert!(c.text.is_empty());
        // And the ones `sanitize` refuses a whole line for: a right-to-left
        // mark a Hebrew layout types is refused at the key, not lost at Enter.
        for ch in ['\u{200F}', '\u{202E}', '\u{FEFF}', '\u{200B}'] {
            assert!(!c.push(ch), "{ch:?}");
        }
        assert!(c.push('\u{200D}'), "the zero-width joiner spells emoji");
    }

    #[test]
    fn the_log_is_bounded_and_evicts_the_oldest() {
        let mut log = Log::default();
        for i in 0..LOG_CAP + 5 {
            log.push(Line {
                speaker: i as u32,
                name: format!("#{i}"),
                channel: Channel::Local,
                text: format!("line {i}"),
                face: None,
                friend: false,
                at: 0.0,
                ..Line::default()
            });
        }
        assert_eq!(log.lines.len(), LOG_CAP);
        assert_eq!(log.lines[0].text, format!("line {}", 5));
    }

    #[test]
    fn a_line_names_its_channel_and_its_speaker() {
        let l = Line {
            speaker: 4,
            name: "Ash".into(),
            channel: Channel::Team,
            text: "hi".into(),
            face: None,
            friend: false,
            at: 0.0,
            ..Line::default()
        };
        assert_eq!(Log::head(&l), "[Team] Ash: ");
        let l = Line {
            channel: Channel::Global,
            ..l
        };
        assert_eq!(Log::head(&l), "[Global] Ash: ");
        let l = Line {
            channel: Channel::Local,
            ..l
        };
        assert_eq!(Log::head(&l), "Ash: ");
        let l = Line {
            voice: true,
            lang: protocol::lang_of("es").unwrap(),
            ..l
        };
        assert_eq!(Log::head(&l), "[Voice] Ash [es]: ");
    }

    /// A transcript lands, its second piece joins it, and its translation
    /// replaces it; a typed line's translation replaces that line only.
    #[test]
    fn a_translation_replaces_the_words_it_translates() {
        let es = protocol::lang_of("es").unwrap();
        let mut log = Log::default();
        let typed = ChatText::sanitize("hola".as_bytes()).unwrap();
        let said = |text: &str, lang: u8, at: f64| Line {
            speaker: 7,
            name: "Doc".into(),
            text: text.into(),
            voice: true,
            lang,
            key: 3,
            at,
            ..Line::default()
        };
        log.push(Line {
            speaker: 7,
            text: "hola".into(),
            key: protocol::caption_key(&typed),
            ..Line::default()
        });
        log.caption(said("sígueme", 0, 1.0), false);
        log.caption(said("al río", 0, 1.0), true);
        assert_eq!(log.lines[1].text, "sígueme al río");
        log.caption(said("follow me", es, 2.0), false);
        log.caption(said("to the river", es, 2.0), true);
        assert_eq!(log.lines.len(), 2);
        assert_eq!(
            (
                log.lines[1].text.as_str(),
                log.lines[1].lang,
                log.lines[1].at
            ),
            ("follow me to the river", es, 2.0)
        );
        // The typed line's translation finds it by its key.
        log.caption(
            Line {
                speaker: 7,
                text: "hello".into(),
                lang: es,
                key: protocol::caption_key(&typed),
                ..Line::default()
            },
            false,
        );
        assert_eq!(
            (log.lines[0].text.as_str(), log.lines[0].lang),
            ("hello", es)
        );
        // A translation of something no longer in the log stands alone.
        let other = Line {
            key: 9,
            ..said("bye", es, 3.0)
        };
        log.caption(other, false);
        assert_eq!(log.lines.len(), 3);
    }

    /// `Tab` picks where an unprefixed line goes; a typed prefix still wins.
    #[test]
    fn the_sticky_channel_sends_unprefixed_lines_and_a_prefix_overrides_it() {
        let mut c = composed("hello");
        c.cycle();
        assert_eq!(c.channel, Channel::Team);
        assert_eq!(c.outgoing().map(|(ch, _)| ch), Some(Channel::Team));
        c.text = "/g hello".into();
        assert_eq!(c.target(), Channel::Global);
        assert_eq!(c.body(), "hello");
        assert_eq!(c.outgoing().map(|(ch, _)| ch), Some(Channel::Global));
        c.cycle();
        c.cycle();
        assert_eq!(c.channel, Channel::Global, "three steps go round");
        c.clear();
        c.cycle();
        assert_eq!(
            c.channel,
            Channel::Team,
            "clearing the line keeps the channel"
        );
    }

    #[test]
    fn a_line_is_whole_then_fades_unless_chat_is_open() {
        assert_eq!(Log::alpha(0.0, false), 1.0);
        assert_eq!(Log::alpha(SHOW_S, false), 1.0);
        let mid = Log::alpha(SHOW_S + FADE_S * 0.5, false);
        assert!(mid > 0.0 && mid < 1.0);
        assert_eq!(Log::alpha(SHOW_S + FADE_S, false), 0.0);
        assert_eq!(Log::alpha(1000.0, true), 1.0, "open chat shows the log");
    }
}
