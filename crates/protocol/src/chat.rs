//! Chat, both directions (ALPHA.md §1: "global text + 20 m local,
//! profanity untouched, rate-limited server-side, on the bidi lane";
//! DESIGN.md §5.9 and NETCODE.md §2 both list chat on the reliable
//! stream). C→S is its own kind (`KIND_CHAT`); S→C rides the event lane
//! as a subtype, like every other fan-out.
//!
//! Chat is the only **player-authored** payload on the wire, so it is the
//! one place bytes arrive that no schema constrains. The rule here: a
//! line is sanitized at both edges — the encoder refuses to build a bad
//! one, the decoder refuses to accept one — so nothing downstream (the
//! sim thread, the fan-out, the browser DOM) ever holds text that failed
//! the check. Sanitizing is idempotent and the decoder refuses a line it
//! would have changed, so the wire form is canonical: one line, one
//! encoding, which is what makes the golden mean something.
//!
//! Text is a fixed `[u8; CHAT_MAX_BYTES]`, never a `String` — the fan-out
//! runs on the sim thread (CLAUDE.md wall 3), and the protocol crate is
//! under the sim's discipline besides.
//!
//! **Chat is not sim state.** It never becomes a `Command`, never enters
//! `World`, and never reaches the WAL — so a replay reproduces a round
//! without reproducing what anyone typed, and determinism cannot depend
//! on it. That is the whole reason this module exists beside the action
//! lane instead of inside it.

use crate::bits::{BitReader, BitWriter, WireError};
use crate::{expect_zero_padding, KIND_BITS, KIND_CHAT};

/// Longest chat line on the wire, in UTF-8 bytes. 48 until v129, which cut
/// players and agents off mid-sentence (operator, 2026-10-20: "we should
/// allow more text in the chat"). Bounded by the server's own C→S frame
/// acceptance (`MAX_STREAM_MSG_BYTES`, 128): 120 text bytes plus the
/// 13-bit header encode to 122 B. The assert below holds it.
pub const CHAT_MAX_BYTES: usize = 120;

/// The shard's chat token bucket (`server/net.rs`): `CHAT_BURST` lines
/// back to back, then one more every `CHAT_REFILL_MS`. Here rather than in
/// the shard so a client that paces itself (`server/explorer.rs`, an agent
/// that speaks) paces to the same number. Not a wire field.
pub const CHAT_BURST: u32 = 3;
pub const CHAT_REFILL_MS: u64 = 2_000;

/// Length field width: 7 bits hold 0..127, covering `CHAT_MAX_BYTES`.
/// A forged length past the cap is refused at decode.
const CHAT_LEN_BITS: u32 = 7;

const _: () = assert!(CHAT_MAX_BYTES < 1 << CHAT_LEN_BITS);
// A full line's C→S frame fits what the shard reads off the stream.
const _: () = assert!(
    (KIND_BITS + CHANNEL_BITS + CHAT_LEN_BITS) as usize + 8 * CHAT_MAX_BYTES
        <= 8 * crate::MAX_STREAM_MSG_BYTES
);

/// One sanitized chat line: fixed bytes, no allocation, `Copy` so it
/// crosses rings by value like every other wire record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatText {
    bytes: [u8; CHAT_MAX_BYTES],
    len: u8,
}

impl Default for ChatText {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ChatText {
    pub const EMPTY: Self = Self {
        bytes: [0; CHAT_MAX_BYTES],
        len: 0,
    };

    /// [`CHAT_MAX_BYTES`], reachable through the type — so a caller that
    /// slices a line (`admin::BUG_NOTE_MAX`) states its bound in terms of
    /// the thing it is slicing rather than restating the number.
    pub const CAP: usize = CHAT_MAX_BYTES;

    /// The line's bytes — valid UTF-8 by construction (`sanitize` is the
    /// only way to build a non-empty one).
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Trim and validate a raw line. `None` ⇒ refuse, never repair past
    /// the trim: empty, over-long, not UTF-8, carrying a control
    /// character (which is how a chat line would otherwise smuggle a
    /// newline into a log or a terminal), or holding something shaped like
    /// a wallet's private key or recovery phrase. Profanity is untouched —
    /// survival chat is survival chat (ALPHA.md §1).
    pub fn sanitize(raw: &[u8]) -> Option<Self> {
        // ASCII whitespace only: every byte of a multi-byte UTF-8
        // sequence is ≥ 0x80, so trimming here can never split a
        // codepoint and leave the `from_utf8` below to catch it.
        let mut a = 0;
        let mut b = raw.len();
        while a < b && raw[a].is_ascii_whitespace() {
            a += 1;
        }
        while b > a && raw[b - 1].is_ascii_whitespace() {
            b -= 1;
        }
        let s = &raw[a..b];
        if s.is_empty() || s.len() > CHAT_MAX_BYTES {
            return None;
        }
        let text = core::str::from_utf8(s).ok()?;
        if text.chars().any(refused_char) {
            return None;
        }
        // A private key or a recovery phrase never goes out to a shard full
        // of strangers (`secret`).
        if crate::secret::holds_secret(text) {
            return None;
        }
        let mut out = Self::EMPTY;
        out.bytes[..s.len()].copy_from_slice(s);
        out.len = s.len() as u8;
        Some(out)
    }

    /// The line without the shard's name marks ([`NAME_MARK`]).
    pub fn unmarked(&self) -> Self {
        let mut out = Self::EMPTY;
        for c in core::str::from_utf8(self.as_bytes()).unwrap_or("").chars() {
            if c != NAME_MARK {
                let n = out.len();
                out.len += c.encode_utf8(&mut out.bytes[n..]).len() as u8;
            }
        }
        out
    }
}

/// A character no line may carry ([`ChatText::sanitize`]): a control, or
/// one that hides or reorders text. The composer refuses the key with this,
/// so what can be typed and what will send stay one set.
pub fn refused_char(c: char) -> bool {
    c.is_control() || hides_or_reorders(c)
}

/// A character that is invisible or turns the text around it: the bidi
/// embeddings, overrides, isolates and marks, and the zero-width space, word
/// joiner and byte-order mark, the blank fillers and line separators, and
/// the tag characters and non-emoji variation selectors (which smuggle
/// text a person cannot see to an agent that reads the bytes). A line
/// carrying one can draw as something it does not say — a name reversed
/// into another, a gap that is not there. The zero-width joiners and the
/// emoji selectors (U+FE0E, U+FE0F) stay: emoji and several scripts are
/// spelled with them.
pub fn hides_or_reorders(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{061C}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{180E}'
            | '\u{200B}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FE00}'..='\u{FE0D}'
            | '\u{FEFF}'
            | '\u{FFA0}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{E0000}'..='\u{E007F}'
            | '\u{E0100}'..='\u{E01EF}'
    )
}

/// What the shard puts each side of a player's name in a line of its own, so
/// a client can hide the name without knowing the sentence (streamer mode).
/// The combining grapheme joiner: it draws as nothing and [`refused_char`]
/// passes it, so a client that never heard of it shows the line as it reads.
/// A platform name is ASCII and holds none. `client_core::named` puts it on
/// and reads it.
pub const NAME_MARK: char = '\u{034F}';

/// Who a line is for (wire v108; one bit, global or not, before). The
/// server enforces what each means: the local radius, everyone, or the
/// speaker's team (`server::team`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
    #[default]
    Local,
    Global,
    Team,
}

/// Width of a channel on the wire: room for one more.
const CHANNEL_BITS: u32 = 2;

impl Channel {
    pub(crate) fn write(self, w: &mut BitWriter) -> Result<(), WireError> {
        let code = match self {
            Channel::Local => 0,
            Channel::Global => 1,
            Channel::Team => 2,
        };
        w.write(code, CHANNEL_BITS)
    }

    pub(crate) fn read(r: &mut BitReader) -> Result<Self, WireError> {
        match r.read(CHANNEL_BITS)? {
            0 => Ok(Channel::Local),
            1 => Ok(Channel::Global),
            2 => Ok(Channel::Team),
            _ => Err(WireError::Malformed),
        }
    }

    /// Everyone on the shard.
    pub fn is_global(self) -> bool {
        self == Channel::Global
    }
}

/// One decoded C→S chat frame. `channel` is the sender's choice; the
/// server enforces what it means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatMsg {
    pub channel: Channel,
    pub text: ChatText,
}

/// Encode a C→S chat line. Refuses (`Range`) anything `sanitize` rejects,
/// so a client can never put a line on the wire the server would only
/// throw away.
pub fn encode_chat(raw: &[u8], channel: Channel, buf: &mut [u8]) -> Result<usize, WireError> {
    let text = ChatText::sanitize(raw).ok_or(WireError::Range)?;
    let mut w = BitWriter::new(buf);
    w.write(KIND_CHAT, KIND_BITS)?;
    channel.write(&mut w)?;
    w.write(text.len() as u32, CHAT_LEN_BITS)?;
    for &b in text.as_bytes() {
        w.write(b as u32, 8)?;
    }
    Ok(w.finish())
}

/// Total decode of one C→S chat frame — client-driven bytes, so the same
/// never-panic contract as the input datagrams and the action lane.
///
/// A frame whose text `sanitize` would have altered is `Malformed`, not
/// silently repaired: the wire carries canonical lines, and a peer that
/// skipped the encoder gets refused rather than relayed.
pub fn decode_chat(buf: &[u8]) -> Result<ChatMsg, WireError> {
    let mut r = BitReader::new(buf);
    if r.read(KIND_BITS)? != KIND_CHAT {
        return Err(WireError::Malformed);
    }
    let channel = Channel::read(&mut r)?;
    let text = read_text(&mut r)?;
    expect_zero_padding(&mut r)?;
    Ok(ChatMsg { channel, text })
}

/// The shared line body: length, bytes, sanitize-or-refuse. Used by both
/// directions so a relayed line is held to exactly the rule the sender's
/// line was.
pub(crate) fn read_text(r: &mut BitReader) -> Result<ChatText, WireError> {
    let len = r.read(CHAT_LEN_BITS)? as usize;
    if len == 0 || len > CHAT_MAX_BYTES {
        return Err(WireError::Malformed);
    }
    let mut raw = [0u8; CHAT_MAX_BYTES];
    for b in raw.iter_mut().take(len) {
        *b = r.read(8)? as u8;
    }
    let text = ChatText::sanitize(&raw[..len]).ok_or(WireError::Malformed)?;
    if text.len() != len {
        return Err(WireError::Malformed); // sanitize changed it: not canonical
    }
    Ok(text)
}

pub(crate) fn write_text(w: &mut BitWriter, text: &ChatText) -> Result<(), WireError> {
    if text.is_empty() {
        return Err(WireError::Range);
    }
    w.write(text.len() as u32, CHAT_LEN_BITS)?;
    for &b in text.as_bytes() {
        w.write(b as u32, 8)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(s: &str) -> ChatText {
        ChatText::sanitize(s.as_bytes()).expect("clean line")
    }

    #[test]
    fn sanitize_trims_and_keeps_utf8() {
        let t = line("  hearth is up  ");
        assert_eq!(t.as_bytes(), b"hearth is up");
        let t = line("wall's at 4 — bring stone");
        assert_eq!(t.len(), "wall's at 4 — bring stone".len());
        // Emoji keep their selector and joiner.
        line("gg \u{2764}\u{FE0F} \u{1F468}\u{200D}\u{1F373}");
    }

    #[test]
    fn sanitize_refuses_the_bad_shapes() {
        assert!(ChatText::sanitize(b"").is_none());
        assert!(ChatText::sanitize(b"   ").is_none());
        assert!(ChatText::sanitize(&[b'a'; CHAT_MAX_BYTES + 1]).is_none());
        assert!(ChatText::sanitize(b"two\nlines").is_none());
        assert!(ChatText::sanitize(b"bell\x07").is_none());
        assert!(ChatText::sanitize(&[0xff, 0xfe]).is_none());
        // A private key or a recovery phrase (`secret`).
        let key = b"my key 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        assert!(ChatText::sanitize(key).is_none());
        let phrase = "legal winner thank year wave sausage worth useful legal winner thank yellow";
        assert!(ChatText::sanitize(phrase.as_bytes()).is_none());
        // Exactly at the cap is fine.
        assert!(ChatText::sanitize(&[b'a'; CHAT_MAX_BYTES]).is_some());
        // Text that draws as something it does not say: a right-to-left
        // override, an isolate, a zero-width space, a byte-order mark.
        for hidden in [
            "\u{202E}nimda",
            "a\u{2067}b",
            "pay\u{200B}me",
            "\u{FEFF}hi",
            "gg\u{E0069}\u{E0067}",
            "\u{3164}",
            "a\u{2028}b",
            "x\u{E0100}",
        ] {
            assert!(
                ChatText::sanitize(hidden.as_bytes()).is_none(),
                "{hidden:?}"
            );
        }
        // The joiners that spell emoji and scripts stay.
        assert!(ChatText::sanitize("👩\u{200D}🚀".as_bytes()).is_some());
    }

    #[test]
    fn round_trip() {
        let mut buf = [0u8; 160];
        for channel in [Channel::Local, Channel::Global, Channel::Team] {
            let n = encode_chat(b"raid at the north wall", channel, &mut buf).expect("encode");
            let msg = decode_chat(&buf[..n]).expect("decode");
            assert_eq!(msg.channel, channel);
            assert_eq!(msg.text.as_bytes(), b"raid at the north wall");
        }
    }

    #[test]
    fn encode_refuses_what_sanitize_refuses() {
        let mut buf = [0u8; 160];
        assert_eq!(
            encode_chat(b"  ", Channel::Local, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_chat(b"a\nb", Channel::Local, &mut buf),
            Err(WireError::Range)
        );
        assert_eq!(
            encode_chat(&[b'x'; CHAT_MAX_BYTES + 1], Channel::Local, &mut buf),
            Err(WireError::Range)
        );
    }

    #[test]
    fn decode_refuses_a_non_canonical_line() {
        // Hand-built frame carrying an untrimmed line — the encoder can't
        // produce this, so only a forging peer can.
        let mut buf = [0u8; 160];
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_CHAT, KIND_BITS).unwrap();
        w.write(0, CHANNEL_BITS).unwrap();
        let raw = b" hi ";
        w.write(raw.len() as u32, CHAT_LEN_BITS).unwrap();
        for &b in raw {
            w.write(b as u32, 8).unwrap();
        }
        let n = w.finish();
        assert_eq!(decode_chat(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn decode_refuses_a_forged_control_char() {
        let mut buf = [0u8; 160];
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_CHAT, KIND_BITS).unwrap();
        w.write(1, CHANNEL_BITS).unwrap();
        let raw = b"a\x1b[2Jb";
        w.write(raw.len() as u32, CHAT_LEN_BITS).unwrap();
        for &b in raw {
            w.write(b as u32, 8).unwrap();
        }
        let n = w.finish();
        assert_eq!(decode_chat(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn decode_refuses_a_forged_length() {
        let mut buf = [0u8; 160];
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_CHAT, KIND_BITS).unwrap();
        w.write(0, CHANNEL_BITS).unwrap();
        w.write(127, CHAT_LEN_BITS).unwrap(); // past CHAT_MAX_BYTES
        for _ in 0..127 {
            w.write(b'a' as u32, 8).unwrap();
        }
        let n = w.finish();
        assert_eq!(decode_chat(&buf[..n]), Err(WireError::Malformed));
    }

    #[test]
    fn a_full_line_fits_the_stream_frame() {
        let mut buf = [0u8; crate::MAX_STREAM_MSG_BYTES];
        let n = encode_chat(&[b'z'; CHAT_MAX_BYTES], Channel::Global, &mut buf)
            .expect("cap line encodes");
        assert!(n <= crate::MAX_STREAM_MSG_BYTES);
    }

    #[test]
    fn decode_refuses_the_unused_channel() {
        let mut buf = [0u8; 160];
        let mut w = BitWriter::new(&mut buf);
        w.write(KIND_CHAT, KIND_BITS).unwrap();
        w.write(3, CHANNEL_BITS).unwrap();
        w.write(2, CHAT_LEN_BITS).unwrap();
        w.write(b'h' as u32, 8).unwrap();
        w.write(b'i' as u32, 8).unwrap();
        let n = w.finish();
        assert_eq!(decode_chat(&buf[..n]), Err(WireError::Malformed));
    }
}
