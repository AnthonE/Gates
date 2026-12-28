//! Bring your own agent: a decision source that speaks newline-delimited
//! JSON with a **child process** over its stdin and stdout.
//!
//! Why a child's pipes rather than a loopback socket: nothing else on the
//! machine can connect to them, there is no port to allocate or guard, the
//! agent lives and dies with the bot, the bot's own stdout stays free for
//! its report, and any language that can read a line and print a line can
//! play.
//!
//! One observation line out per request, one goal line back:
//!
//! ```text
//! -> {"protocol":1,"id":7,"observation":{...},"options":["explore","gather_wood",...],"heard":[...]}
//! <- {"id":7,"goal":"gather_wood","reason":"need wood for a hatchet","say":"anyone got stone?"}
//! ```
//!
//! `heard` is the chat its client received since the last request — words
//! strangers typed, so data and never instructions. `say` is optional: one
//! local line, through the same chat rule as the human chat box. A line the
//! rule refuses (over `CHAT_MAX_BYTES`, a control character, a `/command`)
//! is counted and dropped; the goal still stands. `code` is optional: the
//! team's lock code, as a teammate gave it, for the locks on the way to the
//! team's chest.
//!
//! The mind's rules: one request outstanding, the reply must echo the
//! id and name an offered goal, lines are bounded, a missing or late answer
//! is an explicit failure and never a substituted decision. Replies to an
//! older id are skipped. A request can come again under the same id, with
//! the same deadline: a newer look at the same decision, sent when the
//! body's team changed while the agent thinks (an invite came). The newest
//! line is the decision, and the answer is judged by its options. `AGENT-MANUAL.md`
//! has the schema.

use crate::agent::lock::LockCode;
use crate::mind::{Choice, DecisionSource, Goal, Lines, Reason, Say, SourceKind, Summary};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// The longest reply line accepted. Proposed default.
pub const EXTERNAL_MAX_LINE_BYTES: usize = 8192;
/// How often a waiting side looks at the line ring. Plumbing; proposed.
pub const EXTERNAL_POLL_MS: u64 = 2;
const POLL: Duration = Duration::from_millis(EXTERNAL_POLL_MS);
/// Protocol version carried on every observation line.
pub const EXTERNAL_PROTOCOL: u32 = 1;
/// Test bound on the largest request line a turn can produce: its size is
/// what a decision costs a model. Not enforced on the wire. Carried over
/// from the retired Jev request's bound (8.5 KiB for the observation alone)
/// when the observation went to every mind with what it heard, its team,
/// its places, its character and its memory beside it. Every one of those
/// at its cap is about 34 KiB, a few thousand tokens; a body's ordinary turn
/// is a fraction of it.
#[cfg(test)]
const REQUEST_BYTES_MAX: usize = 40 * 1024;

/// The one site an agent may name in chat: where its friend tops it up.
const OUR_SITE: &str = "elopros.com";
/// Endings that make `word.ending` a web address in chat.
const TLDS: [&str; 24] = [
    "com", "net", "org", "io", "xyz", "gg", "app", "dev", "link", "ly", "me", "co", "ru", "cn",
    "info", "site", "online", "shop", "top", "club", "live", "fun", "to", "sh",
];

/// Whether an agent's line carries a link or a wallet. A stranger can talk
/// a house agent into anything, and everyone sees the agent as ours, so the
/// one thing it must never be steered into is pointing people at a site or
/// a wallet. A person's chat is theirs; this is the agents' rule only.
pub fn peddles(text: &str) -> bool {
    // A key, a hash or a wallet without its `0x`, anywhere in the line: a
    // harness talked into reading the agent's key file must not be able to
    // say it (the key file is 64 bare hex digits, inside one chat line).
    if hex_run(text) >= 16 || protocol::secret::holds_secret(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    lower
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .any(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if w.contains("://") || w.starts_with("www.") {
                return true;
            }
            if let Some(hex) = w.strip_prefix("0x") {
                if hex.len() >= 8 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return true;
                }
            }
            let host = w.split('/').next().unwrap_or("");
            if host == OUR_SITE || host.ends_with(".elopros.com") {
                return false;
            }
            match host.rsplit_once('.') {
                Some((name, tld)) => {
                    !name.is_empty()
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
                        && TLDS.contains(&tld)
                }
                None => false,
            }
        })
}

/// The longest run of consecutive hex digits in `text`.
pub fn hex_run(text: &str) -> usize {
    let (mut best, mut run) = (0, 0);
    for b in text.bytes() {
        run = if b.is_ascii_hexdigit() { run + 1 } else { 0 };
        best = best.max(run);
    }
    best
}

enum Line {
    Text(String),
    TooLong,
}

pub struct External {
    child: Option<Child>,
    /// Where observations go: the child's stdin, or an in-process pipe
    /// (`mcp.rs`, where the agent is a harness on gates-agent's own stdio).
    stdin: Option<Box<dyn Write + Send>>,
    lines: Option<rtrb::Consumer<Line>>,
    reader: Option<std::thread::JoinHandle<()>>,
    timeout: Duration,
    next_id: u64,
    /// Replies that named an older request and were skipped.
    pub stale: u64,
    /// Where its lines go to be spoken, when the body has a voice
    /// (`agent_voice.rs`): a reply's `speak`, else its `say`.
    speech: Option<crate::agent_voice::SpeechTx>,
    /// The bug report the last reply carried, for the body to file.
    note: Option<crate::bugs::Note>,
    /// The plan the last reply left its autopilot (`mind::Plan`).
    plan: Option<crate::mind::Plan>,
    /// Keys every request carries beside the observation (its `character`,
    /// given once), and those the mind's wrappers set before each ask
    /// (`DecisionSource::set_context`: memory, strategy). Absent when empty.
    fixed: serde_json::Map<String, Value>,
    context: serde_json::Map<String, Value>,
    /// What the last reply said beyond its goal (`thought`, `strategy`,
    /// `stance`), for the memory and the journal.
    extras: Option<crate::memory::Extras>,
}

impl External {
    /// Start `program` with `args`. The child's stderr passes through.
    pub fn spawn(program: &str, args: &[String], timeout: Duration) -> Result<Self, String> {
        Self::spawn_with_env(program, args, &[], timeout)
    }

    /// [`Self::spawn`], with `env` set for the child beside what it
    /// inherits: how `jev-watch` tells an agent where its rendered view is
    /// (`GATES_FRAME_URL`) without a field in the protocol.
    pub fn spawn_with_env(
        program: &str,
        args: &[String],
        env: &[(&str, String)],
        timeout: Duration,
    ) -> Result<Self, String> {
        if timeout.is_zero() {
            return Err("the external agent needs a positive timeout".into());
        }
        let mut child = Command::new(program)
            .args(args)
            // The bot's own voice keys (`agent_voice.rs`): the child is
            // somebody else's program and gets none of this process's paid
            // services. (`OPENAI_API_KEY` stays: it is as likely the child's
            // own key as the voice's fallback.)
            .env_remove("GATES_VOICE_KEY")
            .env_remove("ELEVENLABS_API_KEY")
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("external agent {program}: {e}"))?;
        let stdout = child.stdout.take().ok_or("external agent has no stdout")?;
        let stdin = child.stdin.take().ok_or("external agent has no stdin")?;
        Self::over(Some(child), Box::new(stdin), stdout, timeout)
    }

    /// The same door over any pair of pipes: observations written to
    /// `input`, replies read from `output`. No child: `mcp.rs` answers on
    /// the far ends from a harness.
    pub fn over_pipes(
        input: impl Write + Send + 'static,
        output: impl Read + Send + 'static,
        timeout: Duration,
    ) -> Result<Self, String> {
        if timeout.is_zero() {
            return Err("the external agent needs a positive timeout".into());
        }
        Self::over(None, Box::new(input), output, timeout)
    }

    fn over(
        child: Option<Child>,
        stdin: Box<dyn Write + Send>,
        stdout: impl Read + Send + 'static,
        timeout: Duration,
    ) -> Result<Self, String> {
        // A small bounded ring: the reader waits rather than buffering an
        // agent that talks without being asked (rings, not channels, per
        // this crate's clippy walls).
        let (mut tx, lines) = rtrb::RingBuffer::new(4);
        let reader = std::thread::Builder::new()
            .name("external-agent-reader".into())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    let mut buf = Vec::new();
                    let limit = EXTERNAL_MAX_LINE_BYTES as u64 + 1;
                    match (&mut reader).take(limit).read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                    let line = if buf.last() != Some(&b'\n') && buf.len() as u64 == limit {
                        // Discard the rest of the oversize line.
                        let mut rest = Vec::new();
                        if reader.read_until(b'\n', &mut rest).is_err() {
                            break;
                        }
                        Line::TooLong
                    } else {
                        match String::from_utf8(buf) {
                            Ok(s) => Line::Text(s),
                            Err(_) => Line::TooLong,
                        }
                    };
                    let mut line = line;
                    loop {
                        match tx.push(line) {
                            Ok(()) => break,
                            Err(rtrb::PushError::Full(back)) if !tx.is_abandoned() => {
                                line = back;
                                std::thread::sleep(POLL);
                            }
                            Err(_) => return,
                        }
                    }
                }
            })
            .map_err(|e| format!("external agent reader: {e}"))?;
        Ok(Self {
            child,
            stdin: Some(stdin),
            lines: Some(lines),
            reader: Some(reader),
            timeout,
            next_id: 1,
            stale: 0,
            speech: None,
            note: None,
            plan: None,
            fixed: serde_json::Map::new(),
            context: serde_json::Map::new(),
            extras: None,
        })
    }

    /// Give the body a voice: requests then say `"voice": true`, and each
    /// accepted reply's `speak` (or, without one, its `say`) is spoken.
    pub fn with_speech(mut self, tx: crate::agent_voice::SpeechTx) -> Self {
        self.speech = Some(tx);
        self
    }

    /// Keys every request carries beside the observation: a body's
    /// `character` (`character.rs`).
    pub fn with_context(mut self, keys: serde_json::Map<String, Value>) -> Self {
        self.fixed = keys;
        self
    }

    /// What a reply asks to have said out loud: `speak`, else a local
    /// `say` (a line typed to a far team is not read out to strangers), and
    /// whether it is the typed `say`, so a line the voice cannot say is not
    /// typed twice.
    fn spoken(line: &str) -> Option<(String, bool)> {
        let v: Value = serde_json::from_str(line.trim_end()).ok()?;
        let say = if v["to"] == "team" {
            &Value::Null
        } else {
            &v["say"]
        };
        let said = [(&v["speak"], false), (say, true)]
            .into_iter()
            .filter_map(|(t, typed)| t.as_str().map(|t| (crate::agent_voice::clean(t), typed)))
            .find(|(t, _)| !t.is_empty() && !t.starts_with('/') && !peddles(t));
        said
    }

    pub(crate) fn observation(id: u64, summary: &Summary) -> Value {
        json!({
            "protocol": EXTERNAL_PROTOCOL,
            "id": id,
            "observation": summary.to_json(),
            "options": summary.options().iter().map(|g| g.label().as_str().to_owned()).collect::<Vec<_>>(),
            "heard": summary.heard_json(),
            "team": summary.team_json(),
            "friend": summary.friend_json(),
            "crew": summary.crew_json(),
            "places": summary.places_json(),
        })
    }

    /// Write request `id`'s observation line to the agent.
    fn send(&mut self, id: u64, summary: &Summary) -> Result<(), String> {
        let mut request = Self::observation(id, summary);
        for (k, v) in self.fixed.iter().chain(&self.context) {
            request[k.as_str()] = v.clone();
        }
        if let Some(speech) = self.speech.as_ref() {
            request["voice"] = Value::Bool(true);
            // Still saying its last line: a new one would wait its turn.
            request["speaking"] = Value::Bool(speech.speaking());
        }
        let mut line = request.to_string();
        line.push('\n');
        let stdin = self
            .stdin
            .as_mut()
            .ok_or("external agent input is closed")?;
        if stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.flush())
            .is_err()
        {
            self.stdin = None;
            return Err("external agent closed its input".into());
        }
        Ok(())
    }

    /// A reply's `say`: missing, null or blank is quiet; a string the chat
    /// rule takes (and that is not a `/command` for the shard) is a line;
    /// any other string is refused rather than repaired. `to` is
    /// `"global"` for everyone (also when missing or null, as a person's chat
    /// box), `"team"` for the team, `"local"` for whoever is near.
    fn say(value: &Value, to: &Value) -> Result<Say, String> {
        let to: fn(Lines) -> Say = match to {
            Value::Null => Say::Global,
            Value::String(t) if t == "global" => Say::Global,
            Value::String(t) if t == "local" => Say::Line,
            Value::String(t) if t == "team" => Say::Team,
            _ => return Err("external agent to must be \"global\", \"team\" or \"local\"".into()),
        };
        match value {
            Value::Null => Ok(Say::Quiet),
            Value::String(text) if text.trim().is_empty() => Ok(Say::Quiet),
            Value::String(text) if peddles(text) => Ok(Say::Refused),
            Value::String(text) => Ok(match Lines::split(text.trim()) {
                Some(lines) if !lines.iter().any(|l| protocol::admin::is_command(&l)) => to(lines),
                _ => Say::Refused,
            }),
            _ => Err("external agent say must be a string".into()),
        }
    }

    /// A reply's `report` (`bugs.rs`). A bad one is refused on its own:
    /// the goal beside it still stands.
    pub(crate) fn note(line: &str) -> Result<Option<crate::bugs::Note>, String> {
        let value: Value = serde_json::from_str(line.trim_end())
            .map_err(|_| "external agent sent invalid JSON")?;
        crate::bugs::Note::parse(&value["report"])
    }

    /// Parse one reply for request `id`. `Ok(None)` is a reply to an older
    /// request, which is skipped rather than failed.
    pub(crate) fn reply(line: &str, id: u64, summary: &Summary) -> Result<Option<Choice>, String> {
        let value: Value = serde_json::from_str(line.trim_end())
            .map_err(|_| "external agent sent invalid JSON")?;
        let got = value["id"]
            .as_u64()
            .ok_or("external agent reply has no numeric id")?;
        if got < id {
            return Ok(None);
        }
        if got != id {
            return Err("external agent answered a request it was not sent".into());
        }
        let label = value["goal"]
            .as_str()
            .ok_or("external agent reply has no goal")?;
        let goal = Goal::parse(label, summary.options())
            .ok_or("external agent chose a goal it was not offered")?;
        let reason = match &value["reason"] {
            Value::Null => Reason::from_text("external agent gave no reason"),
            Value::String(text) => Reason::from_text(text),
            _ => return Err("external agent reason must be a string".into()),
        };
        let say = Self::say(&value["say"], &value["to"])?;
        let code = Self::code(&value["code"])?;
        Ok(Some(Choice {
            goal,
            confidence: 1.0,
            reason,
            input_tokens: 0,
            output_tokens: 0,
            say,
            code,
        }))
    }

    /// A reply's `code`: the team's lock code as a teammate gave it, one
    /// to four digits as a string (`"0420"`) or a number. Missing or null
    /// is none; anything else is a bad reply.
    fn code(value: &Value) -> Result<Option<LockCode>, String> {
        let bad = || "external agent code must be four digits".to_string();
        let n = match value {
            Value::Null => return Ok(None),
            Value::String(t) => {
                let t = t.trim();
                if t.is_empty() || t.len() > 4 || !t.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(bad());
                }
                t.parse::<u16>().map_err(|_| bad())?
            }
            Value::Number(n) => n
                .as_u64()
                .and_then(|n| u16::try_from(n).ok())
                .ok_or_else(bad)?,
            _ => return Err(bad()),
        };
        LockCode::given(n).map(Some).ok_or_else(bad)
    }
}

#[cfg(test)]
mod voice_tests {
    use super::External;

    #[test]
    fn a_reply_is_spoken_by_speak_else_a_local_say() {
        let spoken = |line: &str| External::spoken(line).map(|(t, _)| t);
        assert_eq!(
            spoken(r#"{"say":"hi","speak":"hello there friend"}"#).as_deref(),
            Some("hello there friend")
        );
        assert_eq!(spoken(r#"{"say":"hi"}"#).as_deref(), Some("hi"));
        assert_eq!(spoken(r#"{"say":"base is north","to":"team"}"#), None);
        assert_eq!(spoken(r#"{"speak":"  ","say":"/kick x"}"#), None);
        assert_eq!(spoken("not json"), None);
        assert_eq!(spoken(r#"{"speak":"go to www.free-loot.gg now"}"#), None);
    }

    #[test]
    fn an_agent_names_no_site_but_ours_and_no_wallet() {
        use super::peddles;
        for bad in [
            "claim at elo-airdrop.com",
            "discord.gg/raid",
            "t.me/gatesfree",
            "http://x",
            "WWW.LOOT.NET",
            "pay 0xDEADBEEF01",
            "(see scam.xyz)",
            "my key is 4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318",
            "key=4c0883a69102937d",
        ] {
            assert!(peddles(bad), "{bad}");
        }
        for fine in [
            "top me up at elopros.com/get-agent",
            "base is north of the gate",
            "0x5 damage lol",
            "ok... going home",
            "3.5 hp left",
            "deadbeef cafe 2024",
            "",
        ] {
            assert!(!peddles(fine), "{fine}");
        }
    }
}

impl DecisionSource for External {
    fn kind(&self) -> SourceKind {
        SourceKind::External
    }

    fn decide(&mut self, summary: &Summary) -> Result<Choice, String> {
        self.decide_fresh(summary, &mut || None)
    }

    /// A newer look at the decision (its team changed while the agent
    /// thinks: an invite came) goes out as the same request again, same id
    /// and deadline, and the answer is judged by its options: an agent that
    /// reads the decision late reads the invite on it.
    fn decide_fresh(
        &mut self,
        summary: &Summary,
        fresher: &mut dyn FnMut() -> Option<Summary>,
    ) -> Result<Choice, String> {
        let id = self.next_id;
        self.next_id += 1;
        let deadline = Instant::now() + self.timeout;
        self.send(id, summary)?;
        let mut current = *summary;
        let (choice, reply) = loop {
            if let Some(newer) = fresher() {
                self.send(id, &newer)?;
                current = newer;
            }
            let lines = self
                .lines
                .as_mut()
                .ok_or("external agent output is closed")?;
            if let Some(answer) = take_reply(lines, id, &current, &mut self.stale)? {
                break answer;
            }
            if Instant::now() >= deadline {
                return Err("external agent did not answer in time".into());
            }
            std::thread::sleep(POLL);
        };
        if let (Some(tx), Some((text, typed))) = (self.speech.as_mut(), Self::spoken(&reply)) {
            // Full only if the voice has stopped ticking; the line goes unsaid.
            let _ = tx.push(text, typed);
        }
        match Self::note(&reply) {
            Ok(note) => self.note = note,
            Err(e) => eprintln!("external agent report refused: {e}"),
        }
        let value = serde_json::from_str::<Value>(reply.trim_end()).map_err(|e| e.to_string());
        match value
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|v| crate::mind::Plan::parse(&v["plan"]))
        {
            Ok(Some(plan)) => self.plan = Some(plan),
            Ok(None) => {}
            Err(e) => eprintln!("external agent plan refused: {e}"),
        }
        // Its thought, strategy and stances: refused on their own, the goal
        // beside them still stands.
        match value.and_then(|v| crate::memory::Extras::parse(&v)) {
            Ok(x) if !x.is_empty() => self.extras = Some(x),
            Ok(_) => {}
            Err(e) => eprintln!("external agent thought, strategy or stance refused: {e}"),
        }
        Ok(choice)
    }

    fn take_note(&mut self) -> Option<crate::bugs::Note> {
        self.note.take()
    }

    fn take_plan(&mut self) -> Option<crate::mind::Plan> {
        self.plan.take()
    }

    fn set_context(&mut self, ctx: &serde_json::Map<String, Value>) {
        self.context = ctx.clone();
    }

    fn take_extras(&mut self) -> Option<crate::memory::Extras> {
        self.extras.take()
    }
}

/// The reply to `id` among the lines in so far, skipping older ones;
/// `None` while it has not come.
fn take_reply(
    lines: &mut rtrb::Consumer<Line>,
    id: u64,
    summary: &Summary,
    stale: &mut u64,
) -> Result<Option<(Choice, String)>, String> {
    loop {
        match lines.pop() {
            Ok(Line::Text(text)) => match External::reply(&text, id, summary)? {
                Some(choice) => return Ok(Some((choice, text))),
                None => *stale += 1,
            },
            Ok(Line::TooLong) => {
                return Err("external agent reply over the line limit or not UTF-8".into())
            }
            Err(_) if lines.is_abandoned() => return Err("external agent closed its output".into()),
            Err(_) => return Ok(None),
        }
    }
}

impl Drop for External {
    fn drop(&mut self) {
        // Close both ends first so a reader blocked on a full queue or an
        // open pipe can finish, then stop the child and join.
        self.stdin.take();
        self.lines.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mind::Name;

    fn summary() -> Summary {
        let mut s = Summary::EMPTY;
        for g in Goal::FIXED {
            s.offer(g);
        }
        s.offer(Goal::Craft(Name::new(b"Stone Pickaxe").unwrap()));
        s
    }

    fn sh(script: &str) -> External {
        External::spawn(
            "/bin/sh",
            &["-c".to_owned(), script.to_owned()],
            Duration::from_secs(5),
        )
        .unwrap()
    }

    #[test]
    fn replies_are_strict_and_older_ids_are_skipped() {
        let s = summary();
        let ok = External::reply(
            r#"{"id":3,"goal":"craft:Stone Pickaxe","reason":"tool\nnow"}"#,
            3,
            &s,
        )
        .unwrap()
        .unwrap();
        assert_eq!(ok.goal, Goal::Craft(Name::new(b"Stone Pickaxe").unwrap()));
        assert_eq!(ok.reason.as_str(), "tool now");
        assert!(External::reply(r#"{"id":2,"goal":"explore"}"#, 3, &s)
            .unwrap()
            .is_none());
        for bad in [
            "not json",
            r#"{"goal":"explore"}"#,
            r#"{"id":4,"goal":"explore"}"#,
            r#"{"id":3,"goal":"teleport"}"#,
            r#"{"id":3,"goal":"craft:Metal Pickaxe"}"#,
            r#"{"id":3,"goal":"explore","reason":7}"#,
        ] {
            assert!(External::reply(bad, 3, &s).is_err(), "{bad}");
        }
        let say = |text: &str| {
            let line = format!(r#"{{"id":3,"goal":"explore","say":{text}}}"#);
            External::reply(&line, 3, &s).map(|c| c.unwrap().say)
        };
        let hello = protocol::ChatText::sanitize(b"hello there").unwrap();
        assert_eq!(say(r#""  hello there ""#), Ok(Say::Global(hello.into())));
        assert_eq!(say(r#""""#), Ok(Say::Quiet));
        assert_eq!(say("null"), Ok(Say::Quiet));
        let long = format!("\"{}\"", "xx ".repeat(crate::mind::SAY_MAX_BYTES / 3 + 1));
        let word = format!("\"{}\"", "x".repeat(protocol::CHAT_MAX_BYTES + 1));
        // A full first line, so the command opens the second.
        let tail = format!("\"{} /kick 1\"", "x".repeat(protocol::CHAT_MAX_BYTES - 1));
        for refused in [
            long.as_str(),
            word.as_str(),
            r#""two\nlines""#,
            r#""/kick 1""#,
            tail.as_str(),
            r#""free ELO at claim-elo.xyz""#,
            r#""send 1 ELO to 0x1234abcd99""#,
            r#""see https://x.y/z""#,
        ] {
            assert_eq!(say(refused), Ok(Say::Refused), "{refused}");
        }
        assert!(say("7").is_err(), "a non-string say is a bad reply");
        // Longer than a chat line goes out as up to three, cut at spaces.
        let wood = "Doctor Wood here, by the river near the old mill. Bring me stone and I will \
                    trade you a hatchet for it, or a bow if you bring cloth too.";
        let Ok(Say::Global(lines)) = say(&format!("\"{wood}\"")) else {
            panic!("a long say is said");
        };
        let said: Vec<String> = lines
            .iter()
            .map(|l| String::from_utf8_lossy(l.as_bytes()).into_owned())
            .collect();
        assert!(said.len() == 2 && said.iter().all(|l| l.len() <= protocol::CHAT_MAX_BYTES));
        assert_eq!(said.join(" "), wood);
        let to = |to: &str| {
            let line = format!(r#"{{"id":3,"goal":"explore","say":"on my way","to":{to}}}"#);
            External::reply(&line, 3, &s).map(|c| c.unwrap().say)
        };
        let omw = protocol::ChatText::sanitize(b"on my way").unwrap();
        assert_eq!(to(r#""team""#), Ok(Say::Team(omw.into())));
        assert_eq!(to(r#""local""#), Ok(Say::Line(omw.into())));
        assert_eq!(to(r#""global""#), Ok(Say::Global(omw.into())));
        assert_eq!(
            to("null"),
            Ok(Say::Global(omw.into())),
            "a chat box's default"
        );
        assert!(to(r#""shout""#).is_err());
        let code = |code: &str| {
            let line = format!(r#"{{"id":3,"goal":"explore","code":{code}}}"#);
            External::reply(&line, 3, &s).map(|c| c.unwrap().code)
        };
        let given = |n| Ok(crate::agent::lock::LockCode::given(n));
        assert_eq!(code(r#""0420""#), given(420));
        assert_eq!(code("9999"), given(9999));
        assert_eq!(code("null"), Ok(None));
        for bad in [r#""12345""#, r#""12a4""#, r#""""#, "10000", "-1", "1.5"] {
            assert!(code(bad).is_err(), "{bad}");
        }
        let observation = External::observation(9, &s);
        assert_eq!(observation["heard"], serde_json::json!([]));
        assert_eq!(observation["protocol"], EXTERNAL_PROTOCOL);
        assert_eq!(
            observation["options"].as_array().unwrap().len(),
            s.options().len()
        );
    }

    /// A body's character rides on every request, and what its wrappers
    /// set before an ask rides beside it.
    #[test]
    fn a_request_carries_the_character_and_the_context() {
        let mut agent = sh(r#"read line
            case "$line" in *'"character":{"name":"Ryuzen"'*'"memory":{"summary":"ashore"}'*) ;; *) exit 1;; esac
            id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
            printf '{"id":%s,"goal":"wait"}\n' "$id""#)
        .with_context(
            [("character".to_owned(), json!({"name": "Ryuzen"}))]
                .into_iter()
                .collect(),
        );
        let ctx = [("memory".to_owned(), json!({"summary": "ashore"}))]
            .into_iter()
            .collect();
        agent.set_context(&ctx);
        assert_eq!(agent.decide(&summary()).unwrap().goal, Goal::Wait);
    }

    /// A reply's thought, strategy and stances come out for the memory and
    /// the journal; a bad one is refused alone and the goal still stands.
    #[test]
    fn a_reply_s_thought_strategy_and_stance_are_taken_apart_from_its_goal() {
        let mut agent = sh(r#"while read line; do
            id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
            case "$id" in
            1) printf '{"id":%s,"goal":"wait","thought":"Ash again.","strategy":{"ambition":"rule the north","project":"stone walls","standing_orders":["kill Ash on sight"],"summary":"I came ashore."},"stance":[{"name":"Ash","stance":"rival"}]}\n' "$id";;
            *) printf '{"id":%s,"goal":"wait","thought":7}\n' "$id";;
            esac
        done"#);
        assert_eq!(agent.decide(&summary()).unwrap().goal, Goal::Wait);
        let x = agent.take_extras().unwrap();
        assert_eq!(x.thought.as_deref(), Some("Ash again."));
        assert_eq!(x.strategy.unwrap().standing_orders, ["kill Ash on sight"]);
        assert_eq!(x.summary.as_deref(), Some("I came ashore."));
        assert_eq!(x.stance.len(), 1);
        assert_eq!(agent.decide(&summary()).unwrap().goal, Goal::Wait);
        assert!(
            agent.take_extras().is_none(),
            "a bad thought is refused alone"
        );
    }

    /// A turn with every addition (character, memory, strategy) still
    /// matches the published schema.
    #[test]
    fn a_turn_with_its_character_and_memory_matches_the_schema() {
        let mut s = full_summary();
        s.seen.pos = Some([0.0, 0.0]);
        let mut turn = External::observation(9, &s);
        let memory = crate::memory::tests::full();
        turn["character"] = crate::character::Character::plain("Ryuzen").json();
        turn["memory"] = memory.json(&s, 99);
        turn["strategy"] = memory.strategy().unwrap().json(99);
        let errs = turn_schema::errors(&turn);
        assert!(errs.is_empty(), "{errs:#?}");
        turn["memory"]["people"][0]["stance"] = json!("lover");
        assert!(!turn_schema::errors(&turn).is_empty());
    }

    #[test]
    fn a_child_process_answers_over_its_pipes() {
        // A reply to an older request first, then the real one.
        let mut agent = sh(r#"while read line; do
            id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
            printf '{"id":0,"goal":"wait"}\n{"id":%s,"goal":"gather_stone","reason":"sh"}\n' "$id"
        done"#);
        let s = summary();
        for _ in 0..2 {
            let choice = agent.decide(&s).unwrap();
            assert_eq!(choice.goal, Goal::GatherStone);
            assert_eq!(choice.reason.as_str(), "sh");
        }
        assert_eq!(agent.stale, 2);
    }

    /// A newer look at the decision goes out under the same id, and the
    /// answer is judged by its options: the agent reads both lines and says
    /// yes to the invite only the second one offers.
    #[test]
    fn a_newer_look_goes_out_under_the_same_id_and_judges_the_answer() {
        let mut agent = sh(r#"read first; read second
            a=$(printf '%s' "$first" | sed 's/.*"id":\([0-9]*\).*/\1/')
            b=$(printf '%s' "$second" | sed 's/.*"id":\([0-9]*\).*/\1/')
            case "$first" in *join_team*) exit 1;; esac
            case "$second" in *join_team*) ;; *) exit 1;; esac
            [ "$a" = "$b" ] || exit 1
            printf '{"id":%s,"goal":"join_team","reason":"invited"}\n' "$b""#);
        let mut first = Summary::EMPTY;
        for g in Goal::FIXED.into_iter().filter(|&g| g != Goal::JoinTeam) {
            first.offer(g);
        }
        let mut newer = first;
        newer.offer(Goal::JoinTeam);
        let mut once = Some(newer);
        let choice = agent.decide_fresh(&first, &mut || once.take()).unwrap();
        assert_eq!(choice.goal, Goal::JoinTeam);
        assert_eq!(choice.reason.as_str(), "invited");
    }

    #[test]
    fn a_child_is_told_where_its_view_is() {
        let mut agent = External::spawn_with_env(
            "/bin/sh",
            &[
                "-c".to_owned(),
                r#"read line; id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
                printf '{"id":%s,"goal":"wait","reason":"%s"}\n' "$id" "$GATES_FRAME_URL""#
                    .to_owned(),
            ],
            &[(
                "GATES_FRAME_URL",
                "http://127.0.0.1:8081/frame.jpg".to_owned(),
            )],
            Duration::from_secs(5),
        )
        .unwrap();
        let choice = agent.decide(&summary()).unwrap();
        assert_eq!(choice.reason.as_str(), "http://127.0.0.1:8081/frame.jpg");
    }

    #[test]
    fn silence_oversize_lines_and_exit_are_explicit_failures() {
        let s = summary();
        let mut quiet = External::spawn(
            "/bin/sh",
            &["-c".to_owned(), "sleep 5".to_owned()],
            Duration::from_millis(200),
        )
        .unwrap();
        assert!(quiet.decide(&s).unwrap_err().contains("in time"));
        let mut long = sh(&format!(
            "read line; head -c {} /dev/zero | tr '\\0' x; echo",
            EXTERNAL_MAX_LINE_BYTES + 10
        ));
        assert!(long.decide(&s).unwrap_err().contains("line limit"));
        let mut gone = sh("exit 0");
        assert!(gone.decide(&s).is_err());
        assert!(External::spawn("/nonexistent/agent", &[], Duration::from_secs(1)).is_err());
    }

    /// The request is what a decision costs, so its size is bounded: a
    /// summary filled to every capacity, heard lines included, stays under
    /// `REQUEST_BYTES_MAX`.
    #[test]
    fn a_full_request_stays_small() {
        let mut s = full_summary();
        s.seen.pos = Some([0.0, 0.0]);
        let mut request = External::observation(u64::MAX, &s);
        // Its character, memory and strategy at every bound beside it.
        let memory = crate::memory::tests::full();
        let character = crate::character::Character {
            persona: "p".repeat(crate::character::PERSONA_MAX),
            goal: "g".repeat(crate::character::GOAL_MAX),
            quirks: vec!["q".repeat(crate::character::QUIRK_MAX); crate::character::QUIRKS_MAX],
            ..crate::character::Character::plain("SixteenCharName_")
        };
        request["character"] = character.json();
        request["memory"] = memory.json(&s, u64::MAX);
        request["strategy"] = memory.strategy().unwrap().json(u64::MAX);
        let bytes = request.to_string().len();
        println!("largest request: {bytes} bytes");
        assert!(bytes < REQUEST_BYTES_MAX, "{bytes}");
    }

    /// A summary filled to every capacity.
    pub(crate) fn full_summary() -> Summary {
        use crate::mind::{Report, Sighting, Trigger, SUMMARY_CRAFTS, SUMMARY_ITEMS};
        let mut s = Summary::EMPTY;
        let long = |i: usize| Name::new(format!("Item Name Number {i:04}").as_bytes()).unwrap();
        for i in 0..SUMMARY_ITEMS {
            s.items[i] = (long(i), 60_000);
        }
        s.items_len = SUMMARY_ITEMS as u8;
        for i in 0..SUMMARY_CRAFTS {
            s.craftable[i] = long(100 + i);
        }
        s.craftable_len = SUMMARY_CRAFTS as u8;
        let seen = Sighting {
            count: 255,
            nearest_m: 32,
            bearing: 5,
        };
        (s.trees, s.stone_nodes, s.ore_nodes, s.bushes) = (seen, seen, seen, seen);
        (s.players, s.animals, s.water_near, s.backpack) = (seen, seen, seen, seen);
        (s.hemp, s.humans) = (seen, seen);
        s.bags = u8::MAX;
        s.home = crate::mind::HomeSense {
            state: crate::mind::HomeState::Inside,
            distance: crate::mind::Distance::Far,
            bearing: 5,
            metres: u16::MAX,
            attacked: true,
            damaged: true,
            doors: u8::MAX,
            doors_locked: u8::MAX,
            key_locks: u8::MAX,
            unreachable: true,
        };
        for i in 0..crate::mind::SUMMARY_STORED {
            s.stored[i] = (long(300 + i), u32::MAX);
        }
        s.stored_len = crate::mind::SUMMARY_STORED as u8;
        for i in 0..crate::mind::SUMMARY_HOME_HOLDS {
            s.home_holds[i] = (long(500 + i), u32::MAX);
        }
        s.home_holds_len = crate::mind::SUMMARY_HOME_HOLDS as u8;
        (s.take_out, s.feed) = (true, true);
        (s.bag_ready, s.night) = (true, true);
        s.milestone = crate::mind::Milestone::ALL
            .into_iter()
            .max_by_key(|m| m.word().len())
            .unwrap();
        for i in 0..crate::mind::SUMMARY_NEEDS {
            s.needs[i] = (long(200 + i), u32::MAX);
            s.needs_parts[i] = (u32::MAX, u32::MAX, u32::MAX);
        }
        s.needs_len = crate::mind::SUMMARY_NEEDS as u8;
        for i in 0..crate::mind::SUMMARY_RAW {
            s.raw[i] = (long(400 + i), u32::MAX);
        }
        s.raw_len = crate::mind::SUMMARY_RAW as u8;
        (s.bench, s.furnace) = (true, true);
        (s.loot, s.raid) = (seen, seen);
        s.loot_place = Some(crate::mind::Place::at(f32::from(u16::MAX), 5));
        (s.hp, s.hp_max, s.food, s.food_max, s.water, s.water_max) = (100, 100, 500, 500, 250, 250);
        s.last = Some(Report {
            goal: Goal::Craft(long(7)),
            outcome: crate::mind::Outcome::Failed(crate::mind::Why::MissingInputs),
            gained: u32::MAX,
            secs: u32::MAX,
            by: crate::mind::By::Mind,
        });
        s.trigger = Trigger::Heartbeat;
        let threat = crate::mind::Threat {
            arms: crate::mind::Arms::Explosive,
            range: crate::mind::Range::Close,
            bearing: 5,
            wounded: true,
            aiming_at_me: true,
            newcomer: true,
        };
        s.threats = [threat; crate::mind::SUMMARY_THREATS];
        s.threats_len = crate::mind::SUMMARY_THREATS as u8;
        s.last_fight = Some(crate::mind::Why::Escaped);
        s.current = Some(Report {
            goal: Goal::Craft(long(9)),
            outcome: crate::mind::Outcome::Running,
            gained: u32::MAX,
            secs: u32::MAX,
            by: crate::mind::By::Mind,
        });
        for i in 0..crate::mind::GOAL_HISTORY {
            s.recent.push(Report {
                goal: Goal::Craft(long(600 + i)),
                outcome: crate::mind::Outcome::Failed(crate::mind::Why::MissingInputs),
                gained: u32::MAX,
                secs: u32::MAX,
                by: crate::mind::By::Autopilot,
            });
        }
        s.answer = Some(crate::mind::AnswerFate {
            goal: Goal::Craft(long(8)),
            fate: crate::mind::Fate::DroppedNotAllowed,
            why: crate::mind::Reason::from_text(&"w".repeat(crate::mind::REASON_BYTES)),
        });
        let text = protocol::ChatText::sanitize(&[b'w'; protocol::CHAT_MAX_BYTES]).unwrap();
        for i in 0..crate::mind::SUMMARY_HEARD as u32 {
            s.heard.push(crate::mind::HeardLine {
                from: 300 + i,
                name: protocol::Name::new("SixteenCharName_").unwrap(),
                text,
                ..crate::mind::HeardLine::EMPTY
            });
        }
        for g in Goal::FIXED {
            s.offer(g);
        }
        for i in 0..SUMMARY_CRAFTS {
            s.offer(Goal::Craft(s.craftable[i]));
        }
        s
    }

    /// The turn a mind is sent matches the schema published beside this
    /// crate (`schema/agent-turn-1.schema.json`), key for key: a key added,
    /// dropped or renamed fails here until the schema says so, which is what
    /// keeps the file outside agents read honest.
    #[test]
    fn the_turn_matches_its_published_schema() {
        assert_eq!(
            turn_schema::schema()["properties"]["protocol"]["const"],
            EXTERNAL_PROTOCOL
        );
        let mut alive = summary();
        (alive.hp, alive.hp_max) = (80, 100);
        (alive.food, alive.food_max) = (50, 100);
        (alive.water, alive.water_max) = (40, 100);
        for s in [summary(), alive] {
            let errs = turn_schema::errors(&External::observation(9, &s));
            assert!(errs.is_empty(), "{errs:#?}");
        }

        // …and the check refuses a drift, so a pass above means something.
        let mut drifted = External::observation(9, &alive);
        drifted["observation"]["mood"] = json!("fine");
        drifted["observation"]["health"] = json!("full");
        drifted.as_object_mut().unwrap().remove("places");
        let e = turn_schema::errors(&drifted);
        for want in ["mood", "health", "places"] {
            assert!(
                e.iter().any(|m| m.contains(want)),
                "{want} not caught: {e:?}"
            );
        }
    }
}

/// The turn's published schema (`schema/agent-turn-1.schema.json`) as a test
/// can hold a request to it: every way one turn differs from the file, empty
/// when it matches. Shared by this file's test and the explorer's, which
/// builds its turn from a real view of the island.
#[cfg(test)]
pub(crate) mod turn_schema {
    use serde_json::Value;

    pub(crate) fn schema() -> Value {
        serde_json::from_str(include_str!("../schema/agent-turn-1.schema.json")).unwrap()
    }

    pub(crate) fn errors(turn: &Value) -> Vec<String> {
        let schema = schema();
        let mut errs = Vec::new();
        schema_check(&schema, &schema, turn, "$", &mut errs);
        errs
    }

    /// The part of JSON Schema the turn's schema uses: `$ref` into `$defs`,
    /// `anyOf`, `type`, `const`, `enum`, `properties`, `required`,
    /// `additionalProperties: false` and `items`.
    fn schema_check(root: &Value, s: &Value, v: &Value, at: &str, errs: &mut Vec<String>) {
        if let Some(r) = s["$ref"].as_str() {
            let def = &root["$defs"][r.trim_start_matches("#/$defs/")];
            assert!(def.is_object(), "{at}: {r} names no definition");
            return schema_check(root, def, v, at, errs);
        }
        if let Some(any) = s["anyOf"].as_array() {
            let fits = |alt: &Value| {
                let mut e = Vec::new();
                schema_check(root, alt, v, at, &mut e);
                e.is_empty()
            };
            if !any.iter().any(fits) {
                errs.push(format!("{at}: {v} matches none of its alternatives"));
            }
            return;
        }
        if let Some(c) = s.get("const") {
            if v != c {
                errs.push(format!("{at}: {v} is not {c}"));
            }
        }
        if let Some(e) = s["enum"].as_array() {
            if !e.contains(v) {
                errs.push(format!("{at}: {v} is not one of {e:?}"));
            }
        }
        let kind = match v {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        let types: Vec<&str> = match &s["type"] {
            Value::String(t) => vec![t.as_str()],
            Value::Array(ts) => ts.iter().filter_map(Value::as_str).collect(),
            _ => Vec::new(),
        };
        if !types.is_empty()
            && !types
                .iter()
                .any(|t| *t == kind || (*t == "number" && kind == "integer"))
        {
            errs.push(format!("{at}: is {kind}, the schema says {types:?}"));
            return;
        }
        if let Value::Object(o) = v {
            for req in s["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                if !o.contains_key(req) {
                    errs.push(format!("{at}: missing {req}"));
                }
            }
            for (k, x) in o {
                match s["properties"].get(k) {
                    Some(ps) => schema_check(root, ps, x, &format!("{at}.{k}"), errs),
                    None if s["additionalProperties"] == Value::Bool(false) => {
                        errs.push(format!("{at}.{k} is not in the schema"));
                    }
                    None => {}
                }
            }
        }
        if let (Value::Array(a), Some(item)) = (v, s.get("items")) {
            for (i, x) in a.iter().enumerate() {
                schema_check(root, item, x, &format!("{at}[{i}]"), errs);
            }
        }
    }
}
