//! What a crew says, in its own words: `[culture.lines]` in its character
//! file (`ops/personas/*.toml`), a line or a few for each [`Cue`], and a
//! plain one for a crew whose file has none. No model call is made for any
//! of it. When a line may be said at all is `agent::company`'s to decide.

use protocol::{ChatText, CHAT_MAX_BYTES};
use serde_json::Value;
use sim_core::limits::TICK_HZ;

/// A line as written, and as said with its blanks filled.
pub const LINE_MAX: usize = 120;
const _: () = assert!(LINE_MAX <= CHAT_MAX_BYTES);
/// The most lines one cue keeps.
pub const LINES_MAX: usize = 4;

/// A crew's quiet between two lines of its own to whoever stands near.
pub const LOCAL_REST_TICKS: u32 = 60 * TICK_HZ;
/// ...and a village's between two to the whole island.
pub const GLOBAL_REST_TICKS: u32 = 10 * 60 * TICK_HZ;
/// Nothing unasked is said this long after a person near has spoken.
pub const TALKING_TICKS: u32 = 20 * TICK_HZ;
/// One hello, one warning and one word of thanks to a person in this long.
pub const GREET_AGAIN_TICKS: u32 = 60 * 60 * TICK_HZ;
pub const WARN_AGAIN_TICKS: u32 = 10 * 60 * TICK_HZ;
pub const THANKS_AGAIN_TICKS: u32 = 10 * 60 * TICK_HZ;
/// A village answers a rival's line this seldom.
pub const TAUNT_REST_TICKS: u32 = 3 * 60 * 60 * TICK_HZ;
/// A guard's warning stands this long before the fight.
pub const WARNING_TICKS: u32 = 4 * TICK_HZ;

/// What a line is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    /// A visitor at the door.
    Greet,
    /// The same, with the crew's shop to tell of.
    Price,
    /// Somebody armed inside the ward, before the guards go for them.
    Warn,
    /// Somebody who struck the crew before.
    Again,
    /// Somebody who helped.
    Thanks,
    /// Global: about the other village.
    Taunt,
    /// Global: THE GATE opens within minutes.
    Gate,
    /// Global: a convoy, and the crew's side in it.
    Convoy,
    /// The run's empty chair, offered.
    Ask,
    /// ...taken.
    Welcome,
    /// ...and the run over.
    Bye,
    /// Asked to team up with no run on.
    Chair,
}

const CUES: usize = 12;

impl Cue {
    pub const ALL: [Cue; CUES] = [
        Cue::Greet,
        Cue::Price,
        Cue::Warn,
        Cue::Again,
        Cue::Thanks,
        Cue::Taunt,
        Cue::Gate,
        Cue::Convoy,
        Cue::Ask,
        Cue::Welcome,
        Cue::Bye,
        Cue::Chair,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Cue::Greet => "greet",
            Cue::Price => "price",
            Cue::Warn => "warn",
            Cue::Again => "again",
            Cue::Thanks => "thanks",
            Cue::Taunt => "taunt",
            Cue::Gate => "gate",
            Cue::Convoy => "convoy",
            Cue::Ask => "ask",
            Cue::Welcome => "welcome",
            Cue::Bye => "bye",
            Cue::Chair => "chair",
        }
    }

    /// The blanks a line of it must have, and the longest thing that goes in
    /// each.
    pub fn blanks(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Cue::Price => &[
                ("{lot}", "65535"),
                ("{ware}", "Metal Fragments"),
                ("{junk}", "65535"),
            ],
            Cue::Convoy => &[("{road}", "NORTH-EAST")],
            Cue::Ask => &[("{n}", "Seven"), ("{place}", "the Standing Stones")],
            _ => &[],
        }
    }

    /// What a crew with no words of its own says; nothing for what only a
    /// character would.
    fn plain(self) -> Option<&'static str> {
        Some(match self {
            Cue::Greet => "Hello. Keep your hands empty and you are welcome here.",
            Cue::Price => "Our shop sells {lot} {ware} for {junk} Junk.",
            Cue::Warn => "Put that away or turn round.",
            Cue::Again => "You again. We remember. Keep walking.",
            Cue::Thanks => "Thank you. We will remember that.",
            Cue::Ask => "{n} of us are going to {place}. Coming? Say yes.",
            Cue::Welcome => "Good. Stay close. You get a share of what we bring back.",
            Cue::Bye => "Good run. That is us home.",
            Cue::Chair => "We take nobody in. Be here when we set out and you can come along.",
            Cue::Taunt | Cue::Gate | Cue::Convoy => return None,
        })
    }
}

/// Is `line` fit to be said for `cue`: printable, short enough whatever goes
/// in its blanks, with the blanks it needs and no other, and no address.
pub fn check(cue: Cue, line: &str) -> Result<(), String> {
    let bad = |why: &str| Err(format!("{}: {why}: {line}", cue.key()));
    if line.is_empty() || !line.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return bad("not one printable line");
    }
    let (mut len, mut rest) = (line.len(), line.to_owned());
    for (blank, longest) in cue.blanks() {
        if rest.matches(blank).count() != 1 {
            return bad(&format!("needs one {blank}"));
        }
        rest = rest.replace(blank, "");
        len = len - blank.len() + longest.len();
    }
    if len > LINE_MAX || line.len() > LINE_MAX {
        return bad("over 120 bytes");
    }
    if rest.contains(['{', '}']) {
        return bad("a blank nothing fills");
    }
    let low = rest.to_ascii_lowercase();
    if low.contains("://") || low.contains("www.") || low.contains("0x") {
        return bad("an address");
    }
    // `play.example.com`: a dot with a letter hard on either side.
    if low
        .as_bytes()
        .windows(3)
        .any(|w| w[1] == b'.' && w[0].is_ascii_alphanumeric() && w[2].is_ascii_alphabetic())
    {
        return bad("an address");
    }
    Ok(())
}

/// A crew's lines, by [`Cue`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Lines([Vec<String>; CUES]);

impl Lines {
    /// `[lines]`: each key a line or a list of them.
    pub fn parse(v: &Value) -> Result<Lines, String> {
        let o = v.as_object().ok_or("a table of lines")?;
        let mut out = Lines::default();
        for (key, v) in o {
            let cue = Cue::ALL
                .into_iter()
                .find(|c| c.key() == key)
                .ok_or_else(|| format!("{key}: no such line"))?;
            let list = match v {
                Value::Array(a) => a.as_slice(),
                one => std::slice::from_ref(one),
            };
            if list.len() > LINES_MAX {
                return Err(format!("{key}: at most {LINES_MAX} lines"));
            }
            for l in list {
                let l = l.as_str().ok_or_else(|| format!("{key}: a line is text"))?;
                check(cue, l)?;
                out.0[cue as usize].push(l.into());
            }
        }
        Ok(out)
    }

    /// Its own lines for `cue`.
    pub fn own(&self, cue: Cue) -> &[String] {
        &self.0[cue as usize]
    }

    /// `self` over `under`, cue by cue.
    pub fn over(&self, under: &Lines) -> Lines {
        let mut out = under.clone();
        for (mine, o) in self.0.iter().zip(&mut out.0) {
            if !mine.is_empty() {
                o.clone_from(mine);
            }
        }
        out
    }
}

/// The line for `cue`, one of `lines` by `salt`, its blanks filled from
/// `with` in [`Cue::blanks`]' order.
pub fn line(lines: Option<&Lines>, cue: Cue, salt: u32, with: &[&str]) -> Option<ChatText> {
    let own = lines.map_or(&[][..], |l| l.own(cue));
    let text = match own.len() {
        0 => cue.plain()?,
        n => &own[salt as usize % n],
    };
    let mut out = [0u8; CHAT_MAX_BYTES];
    let mut n = 0;
    let mut put = |s: &str| {
        let to = out.get_mut(n..n + s.len())?;
        to.copy_from_slice(s.as_bytes());
        n += s.len();
        Some(())
    };
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        let (i, (blank, _)) = cue
            .blanks()
            .iter()
            .enumerate()
            .find(|(_, (b, _))| rest[at..].starts_with(b))?;
        put(&rest[..at])?;
        put(with.get(i)?)?;
        rest = &rest[at + blank.len()..];
    }
    put(rest)?;
    ChatText::sanitize(&out[..n])
}

/// How many, as a line opens with it.
pub fn count(n: usize) -> &'static str {
    [
        "None", "One", "Two", "Three", "Four", "Five", "Six", "Seven",
    ][n.min(7)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_is_short_plain_and_has_its_blanks() {
        for cue in Cue::ALL {
            if let Some(l) = cue.plain() {
                check(cue, l).unwrap();
            }
        }
        assert!(check(Cue::Greet, &"a".repeat(120)).is_ok());
        assert!(check(Cue::Greet, &"a".repeat(121)).is_err());
        assert!(check(Cue::Greet, "two\nlines").is_err());
        assert!(check(Cue::Greet, "").is_err());
        assert!(
            check(Cue::Greet, "Hello {place}.").is_err(),
            "no such blank"
        );
        assert!(
            check(Cue::Convoy, "Coming in.").is_err(),
            "a blank left out"
        );
        // Short as written, too long with the longest place in it.
        let long = format!("{{n}} to {{place}} {}", "a".repeat(100));
        assert!(long.len() <= LINE_MAX && check(Cue::Ask, &long).is_err());
        for bad in [
            "see https://a.b",
            "join play.example.com",
            "pay 0x52908400098527886E0F7030069857D2E4169EE7",
        ] {
            assert!(check(Cue::Greet, bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_crews_own_line_is_said_before_the_plain_one() {
        let v = serde_json::json!({"greet": ["A.", "B."], "ask": "{place}: {n}, and you?"});
        let own = Lines::parse(&v).unwrap();
        let said = |l: Option<&Lines>, cue, salt, with: &[&str]| {
            line(l, cue, salt, with).map(|t| String::from_utf8_lossy(t.as_bytes()).into_owned())
        };
        assert_eq!(said(Some(&own), Cue::Greet, 3, &[]).unwrap(), "B.");
        assert_eq!(
            said(Some(&own), Cue::Ask, 0, &["Three", "the Old Keep"]).unwrap(),
            "the Old Keep: Three, and you?"
        );
        assert_eq!(
            said(None, Cue::Ask, 0, &["Two", "Anvil Rock"]).unwrap(),
            "Two of us are going to Anvil Rock. Coming? Say yes."
        );
        assert_eq!(said(None, Cue::Taunt, 0, &[]), None, "nothing to say");
        assert!(Lines::parse(&serde_json::json!({"sing": "la"})).is_err());
        let under = Lines::parse(&serde_json::json!({"greet": "C.", "bye": "D."})).unwrap();
        let both = own.over(&under);
        assert_eq!(both.own(Cue::Greet).len(), 2);
        assert_eq!(both.own(Cue::Bye), ["D."]);
    }

    /// What the villages say, and the plain lines: every cue, and never a
    /// word of what the island keeps to itself (docs/WORLD.md §11).
    /// `ops/test_personas.py` holds the files to the same.
    #[test]
    fn the_villages_have_a_line_for_everything_and_keep_the_islands_secret() {
        const UNSAID: [&str; 31] = [
            "si",
            "ai",
            "agi",
            "artificial",
            "intelligence",
            "machine",
            "machines",
            "simulation",
            "simulated",
            "resurrect",
            "resurrection",
            "pilot",
            "pilots",
            "mecha",
            "gundam",
            "colony",
            "space",
            "orbit",
            "alignment",
            "earth",
            "underground",
            "underneath",
            "beneath",
            "below",
            "buried",
            "bunker",
            "factory",
            "experiment",
            "research",
            "facepunch",
            "secret",
        ];
        let kept = |l: &str| {
            let mut words = l.split(|c: char| !c.is_ascii_alphanumeric());
            words.all(|w| !UNSAID.contains(&w.to_ascii_lowercase().as_str()))
        };
        assert!(!kept("What is beneath the Ziggurat?") && kept("Hands empty, please."));
        for cue in Cue::ALL {
            assert!(cue.plain().is_none_or(kept), "{cue:?}");
        }
        for crew in ["millers", "thatchers"] {
            let file = format!(
                "{}/../../ops/personas/{crew}.toml",
                env!("CARGO_MANIFEST_DIR")
            );
            let cast = crate::character::Cast::load(std::path::Path::new(&file)).unwrap();
            let lines = cast.for_body("X-2", None, true).lines;
            for cue in Cue::ALL {
                assert!(!lines.own(cue).is_empty(), "{crew} {cue:?}");
                for l in lines.own(cue) {
                    assert!(kept(l), "{crew}: {l}");
                }
            }
        }
    }
}
