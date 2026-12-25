//! The arc's words and numbers (`ARC.md`): what the HUD banner, the ISLAND
//! page and a work's terminal say. Pure functions of `ClientCore::arc` and
//! the server-tick estimate, so `tests/ui.rs` holds them without a window.

use client_core::arc::{ArcView, WorkView};
use client_core::core::ClientCore;
use sim_core::limits::TICK_HZ;
use sim_core::works::{
    CONVOY_IN, CONVOY_OUT, LAST_LEAD_TICKS, WORK_COUNTDOWN, WORK_EV_CONVOY, WORK_EV_COUNTDOWN,
    WORK_EV_EMBERS, WORK_EV_FALLBACK, WORK_EV_LIT, WORK_EV_OPENED, WORK_EV_REKINDLED, WORK_LIT,
    WORK_OPEN, WORK_SEALED,
};

/// Ticks an hour.
const HOUR: f64 = 3600.0 * TICK_HZ as f64;
/// Ticks a minute.
const MINUTE: f64 = 60.0 * TICK_HZ as f64;

// ---- by ear: the countdown's toll and the score's answer ----------------------
// Opening values, not measured against anything: the operator tunes them by
// ear. [`Toll`] and [`frame_score_answer`] read them.

/// What a countdown tolls with ([`Toll`]): THE GATE's soft two-note bell.
pub const TOLL_CUE: crate::sound::Cue = crate::sound::Cue::GateChime;
/// The toll's gain, on the bell's own row: far off, under the chime a work
/// event rings at full.
pub const TOLL_GAIN: f32 = 0.6;
/// The last minutes of a countdown toll once a minute, where the hours
/// before them toll once an hour. 0 tolls the hours alone.
pub const TOLL_LAST_MIN: u32 = 5;
/// The first hour a countdown tolls: a day of hourly bells is noise.
pub const TOLL_FROM_H: u32 = 6;
const _: () = assert!(
    TOLL_LAST_MIN < 60 && TOLL_FROM_H > 0,
    "the minute marks sit under the last hour's"
);
/// The song the score answers THE SEVERED GATE opening with, over whatever
/// plays ([`frame_score_answer`], `sound::music::Director::answer`): the
/// uneasy one.
pub const GATE_TRACK: crate::sound::music::Track = crate::sound::music::TENSE_TRACK;

/// The act's name (`ARC.md` §2).
pub fn act_title(act: u8) -> &'static str {
    match act {
        0 | 1 => "ACT I · RATS",
        2 => "ACT II · POWER",
        3 => "ACT III · THE GATE",
        _ => "ACT IV · DESCENT",
    }
}

/// Whole hours from `now` to `at`, rounded up, 0 once it has passed.
pub fn hours_until(at: u64, now: f64) -> u32 {
    let left = at as f64 - now;
    if left <= 0.0 {
        0
    } else {
        (left / HOUR).ceil() as u32
    }
}

/// "in 9 h", "in 3 d 4 h", or "now".
pub fn span(hours: u32) -> String {
    match hours {
        0 => "now".into(),
        h if h < 48 => format!("in {h} h"),
        h => format!("in {} d {} h", h / 24, h % 24),
    }
}

/// Minutes, rounded up, as "1 h 20 m", "2 h" or "12 m".
fn hours_minutes(left: f64) -> String {
    let m = (left / MINUTE).ceil().max(0.0) as u32;
    match (m / 60, m % 60) {
        (0, m) => format!("{m} m"),
        (h, 0) => format!("{h} h"),
        (h, m) => format!("{h} h {m} m"),
    }
}

/// When the next convoy for `w` sets out (`sim_core::convoy::next_out`), if
/// one will: only while it takes deposits, and it stops that a countdown's
/// length before its own hour.
pub fn next_convoy(w: &WorkView, now: f64) -> Option<String> {
    let at = sim_core::convoy::next_out(
        w.def.opens_at,
        u64::from(w.convoy_every),
        now.max(0.0) as u64,
    )?;
    let shut = w.def.fallback_at.saturating_sub(w.def.countdown);
    (w.state == WORK_OPEN && at < shut)
        .then(|| format!("NEXT CONVOY IN {}", hours_minutes(at as f64 - now)))
}

/// "in 5 h", then through the last hour "in 41:07", then "now".
fn until(at: u64, now: f64) -> String {
    let left = at as f64 - now;
    if left > HOUR {
        span(hours_until(at, now))
    } else if left > 0.0 {
        format!("in {}", clock(left))
    } else {
        "now".into()
    }
}

/// Ticks as `41:07`.
fn clock(left: f64) -> String {
    let s = (left / TICK_HZ as f64).ceil() as u32;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Where the wipe's finale (THE BROKEN CROWN, `sim_core::works`) stands. Its
/// hour is one tick for everybody, so this side reads it off its own clock
/// and never waits for the event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finale {
    /// Asleep until its last day.
    Waiting,
    /// Taking deposits.
    Feeding,
    /// Fed, and counting down to its hour.
    Fed,
    /// Its hour came and it went.
    Went,
    /// Its hour came and it was not fed.
    Failed,
}

/// [`Finale`] of `w`, or `None` for every other work.
pub fn finale(w: &WorkView, now: f64) -> Option<Finale> {
    let over = now >= w.def.fallback_at as f64;
    w.def.is_finale().then_some(match w.state {
        WORK_LIT => Finale::Went,
        WORK_COUNTDOWN if over => Finale::Went,
        WORK_COUNTDOWN => Finale::Fed,
        _ if over => Finale::Failed,
        WORK_OPEN => Finale::Feeding,
        _ => Finale::Waiting,
    })
}

/// The finale and the ticks until the island ends, once it is in its last
/// hour: the server hangs the finale on the wipe (`WorkDef::ends`), so its
/// row is the wipe's own clock. Gone a minute past the end, which a wipe an
/// admin moved can outlive.
fn last_hour(arc: &ArcView, now: f64) -> Option<(&WorkView, f64)> {
    let (_, w) = arc.known().find(|(_, w)| w.def.ends)?;
    let left = (w.def.fallback_at + LAST_LEAD_TICKS) as f64 - now;
    (-MINUTE..=HOUR).contains(&left).then_some((w, left))
}

/// Whether this player is on the crown, by the sim's own rule for whom it
/// takes: up there, awake and on their feet.
pub fn aboard(core: &ClientCore) -> bool {
    let [x, y, z] = core.predict.position();
    !core.dead
        && !core.wounded
        && !core.spectating()
        && sim_core::monument::on_crown(&core.haven().ziggurat, x, y, z)
}

/// The tank, per cent of full.
pub fn tank_pct(w: &WorkView) -> u32 {
    if w.def.fuel_max == 0 {
        0
    } else {
        (w.fuel as u64 * 100 / w.def.fuel_max as u64) as u32
    }
}

/// One line under a work's name: where it stands and what comes next.
pub fn state_line(w: &WorkView, now: f64) -> String {
    if let Some(f) = finale(w, now) {
        let at = until(w.def.fallback_at, now);
        return match f {
            Finale::Waiting => format!("SEALED · wakes {}", until(w.def.opens_at, now)),
            Finale::Feeding => format!("{}% · its hour is {at}", w.progress_pm() / 10),
            Finale::Fed => format!("FED · goes {at}"),
            Finale::Went => "IT WENT".into(),
            Finale::Failed => "NOTHING WENT · it was not fed".into(),
        };
    }
    match w.state {
        WORK_SEALED => format!("SEALED · opens {}", span(hours_until(w.def.opens_at, now))),
        WORK_OPEN => format!(
            "{}% · lights itself {}",
            w.progress_pm() / 10,
            span(hours_until(w.def.fallback_at, now))
        ),
        WORK_COUNTDOWN => format!(
            "COUNTING DOWN · opens {}",
            span(hours_until(w.lights_at as u64, now))
        ),
        WORK_LIT if w.def.fuel_max == 0 => "OPEN · for the rest of the wipe".into(),
        WORK_LIT if w.fuel > 0 => format!("BURNING · tank {}%", tank_pct(w)),
        WORK_LIT => "EMBERS · its tank is dry".into(),
        _ => String::new(),
    }
}

/// What a counting work's bar says beside it.
pub fn countdown_label(w: &WorkView, now: f64) -> String {
    match finale(w, now) {
        Some(Finale::Fed) => format!("GOES {}", until(w.def.fallback_at, now).to_uppercase()),
        Some(_) => "IT WENT".into(),
        None => format!(
            "OPENS {}",
            span(hours_until(w.lights_at as u64, now)).to_uppercase()
        ),
    }
}

/// How far a countdown has run, per mille: 0 the moment it starts, 1000 as
/// it lights. `None` for a work not counting down.
pub fn countdown_pm(w: &WorkView, now: f64) -> Option<u32> {
    if w.state != WORK_COUNTDOWN || w.def.countdown == 0 {
        return None;
    }
    let from = w.lights_at as f64 - w.def.countdown as f64;
    let done = ((now - from) / w.def.countdown as f64).clamp(0.0, 1.0);
    Some((done * 1000.0) as u32)
}

/// What the work's unlocks give, for everybody.
pub fn gives_line(w: &WorkView) -> String {
    let (f, c) = (w.floor_name(), w.ceiling_name());
    match (f.is_empty(), c.is_empty()) {
        (false, false) => format!("{f} for the wipe · {c} while it burns"),
        (false, true) => format!("{f} for the wipe"),
        (true, false) => format!("{c} while it burns"),
        (true, true) => String::new(),
    }
}

/// A work's three steps, Rust's monument progression read left to right.
pub const STEPS: [&str; 3] = ["SEALED", "OPEN", "BURNING"];

/// Where a work stands on [`STEPS`]: the step it is on (0..3), and the third
/// step's own word, which is EMBERS once a lit work's tank has run dry, and
/// how a finale's hour went.
pub fn step(w: &WorkView, now: f64) -> (usize, &'static str) {
    match finale(w, now) {
        Some(Finale::Waiting) => return (0, "FED"),
        Some(Finale::Feeding) => return (1, "FED"),
        Some(Finale::Fed) => return (2, "FED"),
        Some(Finale::Went) => return (2, "WENT"),
        Some(Finale::Failed) => return (2, "DARK"),
        None => {}
    }
    let last = if w.state == WORK_COUNTDOWN {
        "COUNTING"
    } else if w.def.fuel_max == 0 {
        // A work with no tank (the Gate) is open or it is not.
        "OPEN"
    } else if w.state == WORK_LIT && w.fuel == 0 {
        "EMBERS"
    } else {
        STEPS[2]
    };
    let at = match w.state {
        WORK_SEALED => 0,
        WORK_OPEN => 1,
        _ => 2,
    };
    (at, last)
}

/// The one sentence that says what to do at this work right now.
pub fn todo_line(w: &WorkView, now: f64) -> String {
    if let Some(f) = finale(w, now) {
        let at = until(w.def.fallback_at, now);
        return match f {
            Finale::Waiting => format!(
                "It wakes {}. Gather what it takes in the meantime.",
                until(w.def.opens_at, now)
            ),
            Finale::Feeding => format!(
                "Anyone can put things in. Fill every bar before its hour, {at}, and it \
                 goes. Leave one short and nothing does."
            ),
            Finale::Fed => format!(
                "It is fed and nothing more goes in. It goes {at}, no sooner and no later. \
                 Be standing up here when it does, or don't."
            ),
            Finale::Went => "It went.".into(),
            Finale::Failed => "Its hour came and it was not fed. Nothing went.".into(),
        };
    }
    match w.state {
        WORK_SEALED => format!(
            "It opens {}. Gather what it takes in the meantime.",
            span(hours_until(w.def.opens_at, now))
        ),
        WORK_OPEN => format!(
            "Anyone can put things in. Fill every bar and it lights for the whole \
             island, or it wakes by itself {} with an empty tank.",
            span(hours_until(w.def.fallback_at, now))
        ),
        WORK_COUNTDOWN if w.def.met(&w.got) => format!(
            "Its quota is met and nothing more goes in. It opens {} for the whole island.",
            span(hours_until(w.lights_at as u64, now))
        ),
        WORK_COUNTDOWN => format!(
            "Nobody filled it, so it opens on its own hour, {}.",
            span(hours_until(w.lights_at as u64, now))
        ),
        WORK_LIT if w.def.fuel_max > 0 && w.fuel == 0 => format!(
            "Its tank is dry, so the boost is off. It relights on {} or more in one go.",
            thousands(sim_core::works::rekindle_min(&w.def))
        ),
        WORK_LIT if w.def.fuel_max > 0 => {
            "Burning. Keep the tank fed and the boost stays on for everyone.".into()
        }
        WORK_LIT => "Open for the rest of the wipe.".into(),
        _ => String::new(),
    }
}

/// `2x`, `1.5x`, `1.25x`: per cent as a multiplier.
pub fn times(pct: u16) -> String {
    let (whole, frac) = (pct / 100, pct % 100);
    match frac {
        0 => format!("{whole}x"),
        f if f % 10 == 0 => format!("{whole}.{}x", f / 10),
        f => format!("{whole}.{f:02}x"),
    }
}

/// What a work's burn does, in a player's words: `furnaces smelt 2x as
/// fast`. `None` when its ceiling turns no knob.
pub fn boost_line(w: &WorkView) -> Option<String> {
    use sim_core::works::{
        KNOB_EXTRACT_PCT, KNOB_GATHER_PCT, KNOB_HEAL_PCT, KNOB_NOTICE_PCT, KNOB_RESEARCH_PCT,
        KNOB_SMELT_PCT,
    };
    let pct = w.boost_pct;
    if w.boost_knob == protocol::NO_BOOST || pct == 0 || pct == 100 {
        return None;
    }
    let what = match w.boost_knob {
        KNOB_SMELT_PCT => "furnaces smelt",
        KNOB_HEAL_PCT => "wounds heal",
        KNOB_RESEARCH_PCT => "research tables study",
        KNOB_GATHER_PCT => "every swing gathers",
        KNOB_EXTRACT_PCT => "the exchange lets out",
        KNOB_NOTICE_PCT => "every animal hears",
        _ => return None,
    };
    let how = match w.boost_knob {
        KNOB_GATHER_PCT | KNOB_EXTRACT_PCT => "as much",
        KNOB_NOTICE_PCT => "as far",
        _ => "as fast",
    };
    Some(if pct > 100 {
        format!("{what} {} {how}", times(pct))
    } else {
        format!("{what} at {pct}%")
    })
}

/// The items unlock `u` lets anyone make or buy, in content order and once
/// each: the recipes that wait on it, then the kiosk offers.
pub fn unlocked_items(
    u: u8,
    recipes: &sim_core::craft::CraftContent,
    vend: &sim_core::vend::VendContent,
) -> Vec<u16> {
    let mut out: Vec<u16> = Vec::new();
    if u == sim_core::works::NO_UNLOCK {
        return out;
    }
    let made = recipes
        .recipes
        .iter()
        .take(recipes.recipe_count as usize)
        .filter(|r| r.unlock == u)
        .map(|r| r.output);
    let sold = vend
        .offers
        .iter()
        .take(vend.count as usize)
        .filter(|o| o.unlock == u)
        .map(|o| o.get);
    for item in made.chain(sold) {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

/// One quota line's count: `41,200 / 60,000`.
pub fn quota_count(got: u32, need: u32) -> String {
    format!("{} / {}", thousands(got.min(need)), thousands(need))
}

/// What is still owed on one quota line: `18,800 more`, or `DONE`.
pub fn quota_left(got: u32, need: u32) -> String {
    match need.saturating_sub(got) {
        0 => "DONE".into(),
        n => format!("{} more", thousands(n)),
    }
}

/// This player's share of a work, in words, or `None` before they gave.
pub fn share_line(w: &WorkView) -> Option<String> {
    (w.mine > 0).then(|| format!("YOUR SHARE {}.{}%", w.mine / 100, (w.mine % 100) / 10))
}

/// The HUD banner: the act, and the work that matters most right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Banner {
    pub title: String,
    pub line: String,
    /// The bar under it, per mille; `None` draws no bar.
    pub pm: Option<u32>,
}

/// The work the banner follows: one counting down, else an open one with
/// the most paid in, else the next to open, else the lit one burning lowest.
/// A finale's opening leads only in the day before it, or it would hide a
/// dry tank half the week, and one whose hour is over never does.
/// A lit work with no tank (the open Gate) leads only when nothing else is
/// lit: it reads 0% and would hold the banner for the rest of the wipe, so
/// an act-II tank running dry would never show.
pub fn focus(arc: &ArcView, now: f64) -> Option<(usize, &WorkView)> {
    let known = || {
        arc.known().filter(|(_, w)| match finale(w, now) {
            Some(Finale::Failed) => false,
            Some(Finale::Waiting) => w.def.opens_at as f64 - now <= 24.0 * HOUR,
            _ => true,
        })
    };
    let counting = known()
        .filter(|(_, w)| w.state == WORK_COUNTDOWN)
        .min_by_key(|(_, w)| w.lights_at);
    if counting.is_some() {
        return counting;
    }
    let open = known()
        .filter(|(_, w)| w.state == WORK_OPEN)
        .max_by_key(|(_, w)| w.progress_pm());
    if open.is_some() {
        return open;
    }
    let sealed = known()
        .filter(|(_, w)| w.state == WORK_SEALED)
        .min_by_key(|(_, w)| w.def.opens_at);
    if sealed.is_some() {
        return sealed;
    }
    let lit = || known().filter(|(_, w)| w.state == WORK_LIT);
    lit()
        .filter(|(_, w)| w.def.fuel_max > 0)
        .min_by_key(|(_, w)| tank_pct(w))
        .or_else(|| lit().next())
}

/// The banner. The last hour of an island is the finale's, under the time
/// that is left.
pub fn banner(arc: &ArcView, now: f64) -> Option<Banner> {
    let last = last_hour(arc, now);
    let (w, title) = match last {
        Some((w, left)) if left > 0.0 => (w, format!("THE ISLAND ENDS IN {}", clock(left))),
        Some((w, _)) => (w, "THE ISLAND ENDS NOW".into()),
        None => (focus(arc, now)?.1, act_title(arc.act()).into()),
    };
    let pm = match w.state {
        WORK_COUNTDOWN => countdown_pm(w, now),
        WORK_OPEN => Some(w.progress_pm()),
        WORK_LIT if w.def.fuel_max > 0 => Some(tank_pct(w) * 10),
        _ => None,
    };
    Some(Banner {
        title,
        line: format!("{} · {}", w.name(), state_line(w, now)),
        pm,
    })
}

/// The sentence a work changing deserves, to everybody. `who` is the
/// player's name when the server named one and it is known here.
pub fn event_line(arc: &ArcView, index: u8, what: u8, who: Option<&str>) -> Option<String> {
    let w = arc.works.get(index as usize).filter(|w| w.known)?;
    let name = w.name();
    let by = who
        .map(|n| format!(" — {n} put the last in"))
        .unwrap_or_default();
    let tankless = w.def.fuel_max == 0;
    // The Gate opening unseals the landmarks' vaults, by the rule the sim
    // opens them by (`works::gate_open_of`).
    let vaults = if is_the_gate(w) { VAULTS_CLAUSE } else { "" };
    Some(match what as u32 {
        WORK_EV_OPENED if tankless => format!("{name} WAKES — bring what it needs"),
        WORK_EV_OPENED => format!("{name} IS OPEN — bring what it needs"),
        WORK_EV_COUNTDOWN if who.is_some() => format!("{name} IS COUNTING DOWN{by}"),
        WORK_EV_COUNTDOWN => format!("{name} IS COUNTING DOWN — it opens on its own hour"),
        WORK_EV_LIT if tankless => format!("{name} HAS OPENED{vaults}"),
        WORK_EV_LIT => format!("{name} BURNS{by}"),
        WORK_EV_FALLBACK if tankless => format!("{name} HAS OPENED ON ITS OWN{vaults}"),
        WORK_EV_FALLBACK => format!("{name} WOKE ON ITS OWN — its tank is empty"),
        WORK_EV_EMBERS => format!("{name} HAS GONE TO EMBERS"),
        WORK_EV_REKINDLED => format!("{name} IS FED AGAIN"),
        _ => return None,
    })
}

/// The line a work's event `(index, what, by)` off the feed deserves:
/// [`convoy_line`] for a convoy, whose `by` is not a player, [`finale_line`]
/// for the finale, by whether this player was `aboard` ([`aboard`]), and
/// [`event_line`] with `who` for everything else.
pub fn feed_line(
    arc: &ArcView,
    index: u8,
    what: u8,
    by: u32,
    who: Option<&str>,
    aboard: bool,
) -> Option<String> {
    let w = arc.works.get(index as usize).filter(|w| w.known)?;
    if what as u32 == WORK_EV_CONVOY {
        convoy_line(arc, index, by)
    } else if w.def.is_finale() {
        finale_line(w, what, who, aboard)
    } else {
        event_line(arc, index, what, who)
    }
}

/// Whether a work's change is one the title card says (`ui::crown`): how the
/// finale's hour went.
pub fn on_card(arc: &ArcView, index: u8, what: u8) -> bool {
    let w = arc.works.get(index as usize);
    matches!(what as u32, WORK_EV_LIT | WORK_EV_EMBERS)
        && w.is_some_and(|w| w.known && w.def.is_finale())
}

/// What the finale's change says to a player `aboard` it or not. On an
/// island with no wipe posted it goes and nobody is taken.
fn finale_line(w: &WorkView, what: u8, who: Option<&str>, aboard: bool) -> Option<String> {
    let name = w.name();
    Some(match what as u32 {
        WORK_EV_OPENED => format!("{name} WAKES — bring what it needs"),
        WORK_EV_COUNTDOWN => match who {
            Some(n) => format!("{name} IS COUNTING DOWN — {n} put the last in"),
            None => format!("{name} IS COUNTING DOWN"),
        },
        WORK_EV_LIT if !w.def.ends => format!("{name} WENT"),
        WORK_EV_LIT if aboard => "IT TOOK YOU".into(),
        WORK_EV_LIT => "IT WENT WITHOUT YOU".into(),
        WORK_EV_EMBERS => format!("NOTHING WENT — {name} was not fed"),
        _ => return None,
    })
}

/// A convoy (`sim_core::convoy`) set out for work `index` (`CONVOY_OUT`), or
/// the last of one came in with its load (`CONVOY_IN`). One setting out
/// says which way out of town its road runs, over the low byte.
pub fn convoy_line(arc: &ArcView, index: u8, by: u32) -> Option<String> {
    let w = arc.works.get(index as usize).filter(|w| w.known)?;
    let name = w.name();
    Some(match by & 0xff {
        CONVOY_OUT => {
            let road = POINTS.get((by >> 8) as usize)?;
            format!("A CONVOY IS ON THE {road} ROAD TO {name} — see it in, or take what it carries")
        }
        CONVOY_IN => format!("THE CONVOY IS IN AT {name}"),
        _ => return None,
    })
}

/// The compass by eighths, as `sim_core::convoy::point` counts them.
pub const POINTS: [&str; 8] = [
    "NORTH",
    "NORTH-EAST",
    "EAST",
    "SOUTH-EAST",
    "SOUTH",
    "SOUTH-WEST",
    "WEST",
    "NORTH-WEST",
];

/// What [`event_line`] adds when the Gate opens.
pub const VAULTS_CLAUSE: &str = " — the landmarks' vaults are unsealed";

/// Whether `w` is THE SEVERED GATE: the work of its act with no tank, open or
/// not. Its lighting is what unseals the vaults ([`VAULTS_CLAUSE`]) and what
/// the score answers ([`frame_score_answer`]).
fn is_the_gate(w: &WorkView) -> bool {
    w.def.fuel_max == 0 && w.def.act == sim_core::works::ACT_GATE
}

/// The song a frame's `events` (the feed's `(work, what, who)`) ask of the
/// score: [`GATE_TRACK`] when THE SEVERED GATE opens, paid or on its own
/// hour, else nothing. A work whose row has not arrived is as silent here
/// as its line.
pub fn frame_score_answer(
    arc: &ArcView,
    events: &[(u8, u8, u32)],
) -> Option<crate::sound::music::Track> {
    let opens = events.iter().any(|&(index, what, _)| {
        matches!(what as u32, WORK_EV_LIT | WORK_EV_FALLBACK)
            && arc
                .works
                .get(index as usize)
                .is_some_and(|w| w.known && is_the_gate(w))
    });
    opens.then_some(GATE_TRACK)
}

/// The toll mark a countdown with `left` ticks to go has passed, in minutes
/// left at the mark: the whole hour at or above `left` (60, 120, …), or in
/// its last [`TOLL_LAST_MIN`] minutes the whole minute (1, 2, …). Before its
/// last [`TOLL_FROM_H`] hours every reading is the one mark over them. A mark is
/// passed the moment `left` reaches it, so a countdown starting at 6 h
/// stands on 360. 0 once it is due: the opening is its own sound
/// ([`work_cue`]), never a toll.
pub fn toll_mark(left: f64) -> u32 {
    let min = left / MINUTE;
    if min <= 0.0 {
        0
    } else if min <= TOLL_LAST_MIN as f64 {
        min.ceil() as u32
    } else {
        ((min / 60.0).ceil() as u32).min(TOLL_FROM_H + 1) * 60
    }
}

/// A slot of [`Toll`] with no reading.
const UNREAD: u32 = u32::MAX;

/// When a countdown tolls ([`TOLL_CUE`]): once at each of the last
/// [`TOLL_FROM_H`] whole hours before its work opens, and once a minute in its last [`TOLL_LAST_MIN`],
/// so everyone hears it coming (`content/arc.toml`, THE GATE's *"It is
/// counting. Hear that?"*). Fixed-size: one mark per work, no allocation.
#[derive(Clone, Copy, Debug)]
pub struct Toll {
    /// Per work, the last [`toll_mark`] read while it counted down.
    last: [u32; sim_core::limits::MAX_WORKS],
}

impl Default for Toll {
    fn default() -> Self {
        Self {
            last: [UNREAD; sim_core::limits::MAX_WORKS],
        }
    }
}

impl Toll {
    /// One frame: the toll to play, if a countdown passed a mark since the
    /// last. `now` is the server-tick estimate. A countdown's first reading
    /// is taken silently (its start is thunder, and a join mid-countdown
    /// passed no mark), and so is every reading until the arc is synced. A
    /// mark tolls once: the estimate settling back over it does not toll it
    /// again, and a frame that leaps several marks tolls one.
    pub fn step(&mut self, arc: &ArcView, now: f64) -> Option<crate::sound::mixer::Request> {
        if !arc.synced() {
            *self = Self::default();
            return None;
        }
        let mut toll = false;
        for (i, (w, last)) in arc.works.iter().zip(self.last.iter_mut()).enumerate() {
            if i >= arc.count as usize || !w.known || w.state != WORK_COUNTDOWN {
                *last = UNREAD;
                continue;
            }
            // Never more left than the countdown's own length: a clock
            // estimate trailing the deposit tick would read a paid
            // countdown (which starts on a whole hour) an hour up, and toll
            // that hour right behind the start's thunder.
            let left = (w.lights_at as f64 - now).min(w.def.countdown as f64);
            let mark = toll_mark(left);
            if *last == UNREAD {
                *last = mark;
            } else if mark < *last {
                toll |= mark > 0;
                *last = mark;
            }
        }
        toll.then(|| crate::sound::mixer::Request::own(TOLL_CUE).with_gain(TOLL_GAIN))
    }
}

/// The sound a work changing makes, heard island-wide like its line. The
/// Gate opening and a countdown starting are thunder (the THE GATE speaker:
/// *"It is counting. Hear that?"*); a work waking, burning or fed again is
/// the chime; a tank going dry is silent, and only a finale that nobody fed
/// goes dark with no tank, which is thunder. `tankless` is the work's
/// `def.fuel_max == 0`.
pub fn work_cue(what: u8, tankless: bool) -> Option<crate::sound::Cue> {
    use crate::sound::Cue;
    match what as u32 {
        WORK_EV_COUNTDOWN => Some(Cue::Thunder),
        WORK_EV_LIT | WORK_EV_FALLBACK | WORK_EV_EMBERS if tankless => Some(Cue::Thunder),
        WORK_EV_OPENED | WORK_EV_LIT | WORK_EV_REKINDLED => Some(Cue::GateChime),
        _ => None,
    }
}

/// The one work cue a frame plays for `events` (the feed's `(work, what,
/// who)`), thunder over the chime, and the crown going over both. A work whose row has not arrived is as
/// silent as its line.
pub fn frame_work_cue(arc: &ArcView, events: &[(u8, u8, u32)]) -> Option<crate::sound::Cue> {
    events
        .iter()
        .filter_map(|&(index, what, _)| {
            let w = arc.works.get(index as usize).filter(|w| w.known)?;
            if w.def.is_finale() && what as u32 == WORK_EV_LIT {
                return Some(crate::sound::Cue::CrownGoes);
            }
            work_cue(what, w.def.fuel_max == 0)
        })
        .max_by_key(|&c| match c {
            crate::sound::Cue::CrownGoes => 2,
            crate::sound::Cue::Thunder => 1,
            _ => 0,
        })
}

/// The one lock-solve cue a frame plays for `solves` (the feed's
/// `(mechanism, who)`), heard island-wide like its line. `Cue::Unlock` is
/// positional (the keypad's click, at the door) and the mixer refuses a
/// positional cue with no place, so the solve is placed at `ears`: the
/// listener's own position, full gain and centred, wherever the lock was.
pub fn solve_request(solves: &[(u8, u32)], ears: [f32; 3]) -> Option<crate::sound::mixer::Request> {
    (!solves.is_empty()).then(|| crate::sound::mixer::Request::at(crate::sound::Cue::Unlock, ears))
}

/// What the island hears when its fel tier climbs (`sim_core::blight::SURGE`):
/// the front jumps outward at once.
pub const SURGE_LINE: &str = "THE VERDIGRIS SURGES";

/// When to say [`SURGE_LINE`]: a climb in the fel tier that a live work
/// event caused, never the climb a join's drip reads as the states land.
#[derive(Default)]
pub struct SurgeWatch {
    tier: Option<u8>,
    /// Frames left in which a climb counts as this event's.
    armed: u8,
}

/// Frames a work event keeps [`SurgeWatch`] armed: the event and the state
/// that climbs the tier ride one lane, but may land a frame or two apart.
pub const SURGE_ARM_FRAMES: u8 = 30;

impl SurgeWatch {
    /// One frame: whether the surge is news. `work_event` is whether a work
    /// changed this frame. Until every row has had its state the watch holds
    /// no baseline (and forgets one across a rejoin); the first whole reading
    /// is taken silently.
    pub fn step(&mut self, arc: &ArcView, work_event: bool) -> bool {
        if !arc.synced() {
            *self = Self::default();
            return false;
        }
        let t = arc.fel_tier();
        let Some(prev) = self.tier else {
            self.tier = Some(t);
            self.armed = 0;
            return false;
        };
        if work_event {
            self.armed = SURGE_ARM_FRAMES;
        }
        let rose = t > prev && self.armed > 0;
        self.armed = if t > prev {
            0
        } else {
            self.armed.saturating_sub(1)
        };
        self.tier = Some(t);
        rose
    }
}

/// What a recipe or an offer waiting on unlock `u` says: which work must
/// burn, or a plain line before its row has arrived.
pub fn locked_line(arc: &ArcView, u: u8) -> Option<String> {
    if arc.holds(u) {
        return None;
    }
    Some(match arc.granter(u) {
        Some((_, w)) => format!("NEEDS {} TO BURN — [O] ISLAND", w.name()),
        None => "THE ISLAND CANNOT MAKE THIS YET — [O] ISLAND".into(),
    })
}

// ---- the standings (`server::standings`, wire v104) ----------------------------

/// Board `b`'s name, in `SUB_STANDING` order.
pub fn board_title(board: u8) -> &'static str {
    match board {
        0 => "THE ISLAND",
        1 => "THE WORKS",
        2 => "THE HOARD",
        3 => "THE FIGHT",
        _ => "LAST WIPE",
    }
}

/// What a board ranks, in one line.
pub fn board_blurb(board: u8) -> &'static str {
    match board {
        0 => "all of it on one scale: given, held, and the fights won",
        1 => "what you gave the works, and the deeds; a raid cannot take it back",
        2 => "what your bases hold now, split across the crew; it freezes at the wipe",
        3 => "players killed",
        _ => "where the last island ended",
    }
}

/// `12,345`.
pub fn thousands(n: u32) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A row's score as the board counts it: kills on THE FIGHT, points
/// elsewhere.
pub fn board_score(board: u8, score: u32) -> String {
    match (board, score) {
        (3, 1) => "1 kill".into(),
        (3, n) => format!("{} kills", thousands(n)),
        (_, n) => thousands(n),
    }
}

/// Where this player stands on a board, or the way onto it.
pub fn standing_you(b: &protocol::StandingBoard) -> String {
    if b.my_rank == 0 {
        return match b.board {
            1 => "YOU  unranked — feed a work at its terminal".into(),
            2 => "YOU  unranked — a hearth, and boxes in its claim".into(),
            4 => "YOU  were not on the last island".into(),
            _ => "YOU  unranked".into(),
        };
    }
    let verb = if b.board == 4 { "finished" } else { "stand" };
    format!(
        "YOU  {verb} #{} of {} · {}",
        b.my_rank,
        b.ranked,
        board_score(b.board, b.my_score)
    )
}

/// A board's heading: its name, and the wipe it ranks once one landed.
pub fn board_heading(b: &protocol::StandingBoard, board: u8) -> String {
    if b.wipe == 0 {
        board_title(board).into()
    } else {
        format!("{} · WIPE {}", board_title(board), b.wipe)
    }
}

/// A board's purse: `PURSE  #1 500 · #2 300 · #3 100 ORBS`, or `None` when
/// it pays nothing.
pub fn purse_line(b: &protocol::StandingBoard) -> Option<String> {
    if b.n_prizes == 0 || b.ticker().is_empty() {
        return None;
    }
    let places: Vec<String> = b.prizes[..b.n_prizes as usize]
        .iter()
        .enumerate()
        .map(|(i, a)| format!("#{} {}", i + 1, thousands(*a)))
        .collect();
    Some(format!("PURSE  {} {}", places.join(" · "), b.ticker()))
}

/// What the purse means for this player: what they won (last wipe), what
/// they would take now, how long they must still play, or how far to climb.
pub fn prize_you(b: &protocol::StandingBoard) -> Option<String> {
    let ticker = b.ticker();
    if b.board == 4 {
        return (b.my_prize > 0 && !ticker.is_empty()).then(|| {
            format!(
                "YOU WON {} {ticker} — it goes to your wallet",
                thousands(b.my_prize)
            )
        });
    }
    if b.n_prizes == 0 || ticker.is_empty() {
        return None;
    }
    Some(if b.my_minutes < b.min_minutes {
        let left = b.min_minutes - b.my_minutes;
        format!(
            "play {left} more minute{} this wipe to be paid",
            if left == 1 { "" } else { "s" }
        )
    } else if b.my_prize > 0 {
        format!(
            "if the wipe ended now: {} {ticker} to your wallet",
            thousands(b.my_prize)
        )
    } else {
        format!("climb into the top {} to be paid", b.n_prizes)
    })
}

// ---- the way out (`SUB_BANK`, `WORLD.md` §4) ----------------------------------

/// THE EXCHANGE's state line, and what it means for this wallet.
pub fn exit_lines(b: &protocol::BankView) -> (String, String) {
    if !b.open {
        return (
            "NOTHING LEAVES UNTIL IT IS LIT".into(),
            "light it, and the JUNK you carry here goes to your wallet".into(),
        );
    }
    if b.cap == 0 && b.pays {
        return (
            "SIGN IN WITH A WALLET TO TAKE JUNK OUT".into(),
            "a guest has no wallet to pay".into(),
        );
    }
    if b.cap == 0 {
        return ("THIS ISLAND PAYS NOTHING OUT".into(), String::new());
    }
    (
        format!(
            "{} / {} JUNK OUT THIS WIPE · FEE {}%",
            thousands(b.taken),
            thousands(b.cap),
            b.fee_pct
        ),
        if b.credited > 0 {
            format!(
                "{} JUNK credited — paid to your wallet after the wipe",
                thousands(b.credited)
            )
        } else {
            "what you put through is paid to your wallet after the wipe".into()
        },
    )
}

/// `1,200 more may leave`, or why none may.
pub fn exit_room(b: &protocol::BankView) -> String {
    match b.cap.saturating_sub(b.taken) {
        0 if b.cap > 0 => "your limit is reached".into(),
        0 => String::new(),
        n => format!("{} more may leave", thousands(n)),
    }
}

/// Whether EXTRACT does anything now.
pub fn can_extract(b: &protocol::BankView, carry: u32) -> bool {
    b.open && carry > 0 && b.taken < b.cap
}
