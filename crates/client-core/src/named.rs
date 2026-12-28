//! Names inside a sentence: the shard marks each player's name in a line of
//! its own ([`NAME_MARK`]), and a client in streamer mode swaps what is
//! marked. One place for both ends, so neither needs the other's sentences.

use protocol::chat::NAME_MARK;

/// `name` marked as one.
pub fn mark_name(name: &str) -> String {
    format!("{NAME_MARK}{}{NAME_MARK}", unmark(name))
}

/// `text` without its marks: what a person reads.
pub fn unmark(text: &str) -> String {
    text.replace(NAME_MARK, "")
}

/// `text` with every marked name put through `shown`, and no marks. A name
/// the line's cap cut the end off runs to the end.
pub fn with_names(text: &str, mut shown: impl FnMut(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, part) in text.split(NAME_MARK).enumerate() {
        if i % 2 == 1 && !part.is_empty() {
            out.push_str(&shown(part));
        } else {
            out.push_str(part);
        }
    }
    out
}
