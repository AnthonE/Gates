//! The HUD and the viewmodel — `ART.md` §6 and §8's last bullet.
//!
//! "A frame with no viewmodel and no HUD reads as a flythrough, which the
//! blind reader has named on every capture so far." It is the cheapest scored
//! criterion in the art rubric and the one the browser client had first, so
//! the native client is not shipping captures without it.
//!
//! The reference set's shape, measured off the reference set: a **bottom-centre
//! hotbar** with item cells, a **right-side vitals stack** with numbers —
//! small, unobtrusive, never centred — and a **held item** in the lower
//! right of frame.
//!
//! Every number drawn here is the server's. `hp_max` or `max_food` at zero
//! means no such message has ever arrived — a shard whose content disarms
//! combat or has no `[survival]` section never sends one — and the rule that
//! `core.rs` states for those fields is honoured: draw nothing rather than
//! draw an empty bar for a player who cannot be hurt.

use bevy::input::mouse::AccumulatedMouseMotion;
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use sim_core::collide::Part;
use sim_core::limits::HOTBAR_SLOTS;

use super::verbs::Aimed;
use super::Net;
use crate::net::PathMeter;

/// How long a toast stays up, seconds. Cosmetic (`DECISIONS.md` §open,
/// client cosmetics). A clock is fine here and would not be in a gate: this
/// is a fade, not an assertion (`CLAUDE.md`, "a gate that waits on a clock
/// is not a gate").
pub const TOAST_SECS: f32 = 3.0;

/// How many announce lines are on screen at once, newest at the bottom.
///
/// **The cap is the point, not the count.** One frame can produce a refusal,
/// a kill, two gathers and two spills; the sink used to be one `String` and
/// last-writer-wins, so five of those six were computed, formatted and
/// thrown away. Overflow policy, stated as wall 4 asks: **drop-oldest-note,
/// then drop-oldest, counted** ([`Toast::dropped`]) — the victim is the
/// oldest [`Rank::Note`], and only an all-alarm stack falls back to the
/// oldest line outright. A push is never refused either way: the newest fact
/// is the one a player is reacting to, and a queue that dropped the newest
/// would be a queue that hides the thing that just happened. [`Toast::push`]
/// is where the rule lives.
///
/// Four rows stack up from just above the hotbar and stay well under the
/// prompt (`the_stack_sits_on_the_hotbar_under_the_prompt`).
///
/// **It multiplies with [`TOAST_ROW_DIM`]**, which is why raising it is not
/// free: at 8 the deepest row draws at alpha zero and the cap would hold a
/// line nothing can show (`every_row_the_cap_holds_can_be_seen`).
pub const TOAST_LINES: usize = 4;

/// Where the newest announce line sits, px off the bottom, and the step up
/// to the next one. Bottom centre over the hotbar, where Rust puts its game
/// tips: the stack used to hang just under the crosshair (58% down), right
/// in the middle of the view. Px off the BOTTOM like the hotbar it sits on,
/// so the two keep their gap at any window size. Clears the ammo count
/// (`HOTBAR_BOTTOM_PX + HOTBAR_CELL_PX + 8` plus its 22 px line).
const TOAST_BOTTOM_PX: f32 = HOTBAR_BOTTOM_PX + HOTBAR_CELL_PX + 38.0;
const TOAST_PITCH_PX: f32 = 20.0;

/// Where the stack's top ends, readout included, px off the bottom: what
/// a centred line that must not sit on the toasts stands above.
pub const ANNOUNCE_TOP_PX: f32 = TOAST_BOTTOM_PX + (TOAST_LINES as f32 + 1.0) * TOAST_PITCH_PX;

/// Where the keypad stands, px off the bottom: on the hotbar, which is
/// where the announce stack lives, so the stack climbs over it while it is
/// open ([`lift_announce`]).
const OVERLAY_BOTTOM_PX: f32 = 76.0;

/// How much dimmer each row is than the newer one below it. The stack has to read
/// as a stack — without it four equal lines are a paragraph, and the eye has
/// no reason to start at the new one. Cosmetic (as above).
const TOAST_ROW_DIM: f32 = 0.16;

/// The announce stack's own type size, px. Named because the geometry tests
/// measure its line box.
const TOAST_FONT_PX: f32 = 14.0;

/// The centre prompt: where it sits and how big it is. The announce stack's
/// top must stay under it.
const PROMPT_TOP_PCT: f32 = 54.0;
const PROMPT_FONT_PX: f32 = 15.0;

/// The crosshair's centre and the `(dx, dy, w, h)` of its four ticks. The
/// tick table is here rather than inline in [`setup`] because the other half
/// of the same claim — *without reaching the crosshair* — is a question
/// about how far the bottom tick reaches, which is arithmetic over this
/// table and not a number anybody should retype.
const CROSSHAIR_CENTRE_PCT: f32 = 50.0;
const CROSSHAIR_TICKS: [(f32, f32, f32, f32); 4] = [
    (0.0, -9.0, 2.0, 7.0),
    (0.0, 9.0, 2.0, 7.0),
    (-9.0, 0.0, 7.0, 2.0),
    (9.0, 0.0, 7.0, 2.0),
];

/// The hotbar's two numbers: how far its row floats off the bottom edge, and
/// how tall a cell is. Named for the same reason as the prompt's — the
/// readout has to clear them, and a clearance is arithmetic between two
/// things that must both be visible to it.
///
/// They are px off the BOTTOM, and so is the announce stack that sits on them.
const HOTBAR_BOTTOM_PX: f32 = 18.0;
const HOTBAR_CELL_PX: f32 = 54.0;
const HOTBAR_GAP_PX: f32 = 4.0;
/// The picture inside a belt cell, px: most of the cell, as Rust's are.
const HOTBAR_ICON_PX: f32 = 44.0;
/// A hotbar slot at rest: Rust's flat translucent grey, no edge.
const SLOT_BG: Color = Color::srgba(0.36, 0.36, 0.34, 0.42);
/// The slot in your hand: Rust's selection blue, translucent over the world
/// (sampled off the reference frame, composite ≈ #3C5266).
const SLOT_SEL: Color = Color::srgba(0.27, 0.40, 0.53, 0.72);
/// A belt cell's count, and the same digits on the blue of the hand.
const SLOT_COUNT: Color = Color::srgba(0.93, 0.92, 0.88, 0.95);
const SLOT_COUNT_SEL: Color = Color::srgba(0.74, 0.84, 0.95, 1.0);
/// The condition bar up a belt cell's left edge, px wide.
const SLOT_COND_W: f32 = 3.0;

/// The vitals column, px: an icon square and its bar, Rust's proportions.
/// The notices and chips over the bars are the same width, so the column
/// is one clean edge on both sides.
const VITAL_ICON_PX: f32 = VITAL_BAR_H;
const VITAL_ROW_GAP: f32 = 6.0;
const VITAL_ROW_W: f32 = VITAL_ICON_PX + 2.0 + VITAL_BAR_W;
/// The vitals' own trough and icon square: faint, so the fill is the thing
/// read and the world shows through the rest.
const VITAL_TROUGH: Color = Color::srgba(0.07, 0.07, 0.06, 0.40);
const VITAL_ICON_BG: Color = Color::srgba(0.07, 0.07, 0.06, 0.30);
const VITAL_ICON_INK: Color = Color::srgba(0.93, 0.93, 0.90, 0.80);
/// A softer shadow than [`super::ui::TEXT_SHADOW`] for digits on a pale
/// bar: enough to lift them, not enough to outline them.
const SOFT_SHADOW: TextShadow = TextShadow {
    offset: Vec2::splat(1.0),
    color: Color::srgba(0.0, 0.0, 0.0, 0.35),
};

/// Rust's notices sit over the vitals and are this wide — the column's
/// width, which is set by an item name having to fit.
const NOTICE_W: f32 = VITAL_ROW_W;
/// An item notice: Rust's olive (≈#506133), translucent.
const NOTICE_BG: Color = Color::srgba(0.314, 0.380, 0.200, 0.86);
const NOTICE_TEXT: Color = Color::srgba(0.96, 0.96, 0.92, 1.0);
const NOTICE_AMOUNT: Color = Color::srgba(0.80, 0.93, 0.62, 1.0);
/// The craft bar: Rust's blue, the trough and the progress over it.
const CRAFT_BAR_BG: Color = Color::srgba(0.122, 0.420, 0.627, 0.45);
const CRAFT_BAR_FILL: Color = Color::srgba(0.122, 0.420, 0.627, 0.92);

/// How long the hitmarker flashes, seconds. Short on purpose — it is
/// confirmation, not a readout.
pub const HITMARK_SECS: f32 = 0.25;

/// How far a landed hit throws each crosshair tick out along its own arm,
/// px, at the instant it lands: the marker changes *shape* and not only
/// colour, as the reference's does (`NOW.md` §0hs item 3). A colour alone
/// is the one cue a player with a colour-blind eye, or a red sky, loses.
///
/// Three steps — a hit, a headshot, a kill — and the ordering is the
/// property, not the pixels: the louder the blow, the wider the marker. The
/// limb rung shares the body's push on purpose; its colour already says
/// *weaker*, and a marker that shrank toward rest would read as a miss
/// ([`CROSSHAIR_HIT_LIMB`]'s whole argument). Cosmetics.
pub const HIT_PUSH_PX: f32 = 3.0;
pub const HIT_PUSH_HEAD_PX: f32 = 5.0;
pub const HIT_PUSH_KILL_PX: f32 = 7.0;
const _: () = assert!(HIT_PUSH_PX < HIT_PUSH_HEAD_PX && HIT_PUSH_HEAD_PX < HIT_PUSH_KILL_PX);

/// How long a hit's damage number stays beside the crosshair, seconds —
/// long enough to read, which the marker's quarter second is not.
pub const HIT_NUMBER_SECS: f32 = 0.8;

// ---- the hurt arc ------------------------------------------------------
//
// The mark that says *someone is over there and they just hit you*. Wire
// v57's `EV_HURT` is what feeds it; before that a body being shot learned
// only that its hp had fallen, which is the same sentence starvation writes.
//
// Drawn as an arc of blocks on a circle around the crosshair rather than as
// a rotated wedge, and the reason is arithmetic rather than taste: Bevy's UI
// has no arc primitive, so `panels/ring.rs` bakes its wedges into a texture
// at plugin-build time, and a mark that must point in sixteen directions
// would need sixteen of them or a rotation this file has never asked a UI
// node for. Five square children on a circle need neither, and their
// placement is a pure function this file can test without a window.

/// How long a hurt mark holds before it is gone, seconds.
///
/// Long next to `HITMARK_SECS` on purpose and by an order of magnitude: a
/// hitmarker confirms something you already knew you did, and this one is
/// the only thing on screen telling you where to turn. It has to survive
/// the turn.
pub const HURT_MARK_SECS: f32 = 1.4;
// A compile error rather than a test, because it is a relation between two
// constants and nothing at runtime can change it: the mark that says where to
// turn must outlive the one that confirms what you already did.
const _: () = assert!(HURT_MARK_SECS > HITMARK_SECS);
/// How far off the crosshair the arc sits, px, and how big one of its
/// blocks is. Outside the prompt line and well inside the hotbar.
const HURT_RADIUS_PX: f32 = 116.0;
const HURT_BLOCK_PX: f32 = 7.0;
/// How many blocks the arc is made of, and the angle between two of them.
/// Five at 7° spans 28° — a little wider than the 22.5° sector it reports,
/// so the arc reads as *about there* rather than as a claim of precision the
/// sector does not have.
pub const HURT_ARC_MARKS: usize = 5;
const HURT_ARC_STEP_DEG: f32 = 7.0;
/// The damage at which a mark is drawn at full strength. Below it the arc
/// fades toward `HURT_ALPHA_MIN` of its colour, so a graze and a rifle round
/// do not read the same (`DECISIONS.md` §open, hurt direction v0).
const HURT_FULL_DMG: f32 = 35.0;
const HURT_ALPHA_MIN: f32 = 0.45;
/// The fraction of `HURT_MARK_SECS` the arc holds at full strength before
/// it starts to go. A mark that fades from the first frame is dimmest
/// exactly while the player is still hunting for it.
const HURT_HOLD_FRAC: f32 = 0.5;
/// The arc's colour. Cosmetics (`DECISIONS.md` §open, client cosmetics),
/// and deliberately `CROSSHAIR_HIT`'s red rather than a second one: the
/// palette already says "flesh took damage" in exactly this hue.
const HURT_MARK_COLOR: Color = Color::srgba(0.98, 0.30, 0.24, 0.92);
/// How many directions the ring can show at once.
///
/// Was one until 2026-08-30, which was the honest v0 and the wrong number
/// the moment a fight has two people in it: two attackers on opposite sides
/// collapsed to whichever blow the sim resolved second, so the ring was
/// right about one real threat and silent about the other exactly when
/// knowing about both mattered most.
///
/// **Three, and the ceiling is legibility rather than cost** — twenty nodes
/// on the crosshair is nothing, and the ring itself is the scarce surface.
/// Each arc spans 28° of a 360° ring, so three can be told apart at any
/// spacing and a fourth starts to read as *everywhere*, which says the same
/// thing as nothing at all. Three also covers what the sim can actually
/// stage in one frame short of a gang-up: two attackers and a bear.
/// Overflow evicts the arc with the least time left — the oldest threat,
/// which is the one most likely to be dead or behind you (`Toast::hurt`).
/// A knob (`DECISIONS.md` §open, hurt direction v1).
pub const HURT_ARCS: usize = 3;

/// One live direction on the ring.
///
/// `left` counts down from [`HURT_MARK_SECS`], `from` is the absolute world
/// bearing sector it points at, and `weight` is how solid to draw it,
/// [`HURT_ALPHA_MIN`]..=1, from the damage that arrived. Per-arc rather
/// than shared: three blows do not land together, and a mark that inherited
/// a neighbour's clock would vanish while its attacker was still shooting.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct HurtArc {
    pub left: f32,
    pub from: u8,
    pub weight: f32,
}

/// Where the arc's blocks sit, px from the crosshair centre, for a blow that
/// arrived on world bearing `sector` seen by a body facing `facing_deg`.
///
/// The screen angle is `sector's bearing − facing`, which is the whole
/// reason `EV_HURT` carries an **absolute** bearing: the subtraction happens
/// here, every frame, against the yaw the client is drawing with, so the
/// mark stays on the attacker while the player turns rather than sliding
/// with them. Zero is up and the angle grows clockwise —
/// `panels/wheel.rs`'s convention, and `ui::build::pick`'s.
///
/// `facing_deg` is a compass bearing (`crate::look::bearing_deg`), so both
/// sides of the subtraction are clockwise-from-north and the axes are
/// `look::bearing_of`'s. That agreement with the sim's integer twin is
/// checked by `the_compass_walks_the_sims_bearing` and
/// `the_arc_points_at_the_attacker_and_not_at_north`, both in this file's
/// own test module — this line named `tests/hurt_arc.rs` until 2026-08-30
/// and **no such file has ever existed**, which is the dead-citation shape
/// `CLAUDE.md` warns about: the doc read as covered while the reader had no
/// way to check without an `ls`.
pub fn hurt_arc_px(sector: u8, facing_deg: f32) -> [(f32, f32); HURT_ARC_MARKS] {
    let bearing = sector as f32 * (360.0 / sim_core::combat::HURT_SECTORS as f32);
    let centre = bearing - facing_deg;
    let mut out = [(0.0, 0.0); HURT_ARC_MARKS];
    for (i, o) in out.iter_mut().enumerate() {
        let off = i as f32 - (HURT_ARC_MARKS - 1) as f32 * 0.5;
        let a = (centre + off * HURT_ARC_STEP_DEG).to_radians();
        *o = (HURT_RADIUS_PX * a.sin(), -HURT_RADIUS_PX * a.cos());
    }
    out
}

/// A block of a hurt arc: which arc, then which block along it.
///
/// Two indices rather than one flat run, because the pair is what the
/// drawing system needs — the arc index picks the direction and the block
/// index picks the offset within it, and flattening them would put the
/// division back at the read site every frame.
#[derive(Component)]
pub struct HurtMark(pub usize, pub usize);

/// Point the hurt arc at whatever last hit you, and fade it out.
///
/// Reads [`Toast`] and never writes it: the latch is `feedback`'s, one
/// system earlier, for the single-owner reason `feed.rs`'s header gives.
/// Runs whether or not a mark is live, because the frame after the last one
/// expires is the frame that has to blank it.
pub fn hurt_arc(
    toast: Res<Toast>,
    look: Res<super::input::Look>,
    mut marks: Query<(&HurtMark, &mut Node, &mut BackgroundColor)>,
) {
    let facing = crate::look::bearing_deg(look.yaw);
    // One placement solve per live arc, reused by its blocks. The query
    // arrives in whatever order the ECS holds the entities, so computing it
    // per mark would run the same trig `HURT_ARC_MARKS` times for each arc.
    let mut alpha = [0.0f32; HURT_ARCS];
    let mut at = [[(0.0f32, 0.0f32); HURT_ARC_MARKS]; HURT_ARCS];
    for (i, arc) in toast.hurts.iter().enumerate() {
        if arc.left <= 0.0 {
            continue; // stays at zero alpha; its blocks get blanked below
        }
        let t = (arc.left / HURT_MARK_SECS).clamp(0.0, 1.0);
        alpha[i] = arc.weight * (t / HURT_HOLD_FRAC).min(1.0);
        if alpha[i] > 0.0 {
            at[i] = hurt_arc_px(arc.from, facing);
        }
    }
    for (mark, mut node, mut bg) in marks.iter_mut() {
        let arc = mark.0.min(HURT_ARCS - 1);
        let want = HURT_MARK_COLOR.with_alpha(HURT_MARK_COLOR.alpha() * alpha[arc]);
        // An invisible block is recoloured and not moved: the frame after
        // the last one expires is the frame that has to blank it, and
        // placing a mark nobody can see is the trig of a whole arc for
        // nothing.
        if alpha[arc] > 0.0 {
            let (x, y) = at[arc][mark.1.min(HURT_ARC_MARKS - 1)];
            node.left = Val::Px(x - HURT_BLOCK_PX * 0.5);
            node.top = Val::Px(y - HURT_BLOCK_PX * 0.5);
        }
        if bg.0 != want {
            bg.0 = want;
        }
    }
}

// ---- the announce stack's geometry --------------------------------------

/// Where announce row `row` sits, px off the bottom. Row 0 is the newest and
/// sits lowest; older rows climb.
fn toast_row_bottom_px(row: usize) -> f32 {
    TOAST_BOTTOM_PX + row as f32 * TOAST_PITCH_PX
}

/// Where the pinned readout sits: one pitch above the highest row the stack
/// can hold, whether or not that row is live, so a line arriving never
/// moves the number being watched.
fn readout_bottom_px() -> f32 {
    toast_row_bottom_px(TOAST_LINES)
}

/// Lift the announce stack over the keypad while it is open, so a "wrong
/// code" is not drawn behind the panel it is about. Layout lands a frame
/// late, so the lift does too.
#[allow(clippy::type_complexity)]
pub fn lift_announce(
    over: Query<&ComputedNode, With<PadRoot>>,
    mut rows: Query<(&ToastLine, &mut Node), Without<ReadoutLine>>,
    mut readout: Query<&mut Node, (With<ReadoutLine>, Without<ToastLine>)>,
) {
    let top = over
        .iter()
        .map(|c| OVERLAY_BOTTOM_PX + c.size().y * c.inverse_scale_factor() + 8.0)
        .fold(0.0, f32::max);
    let lift = (top - toast_row_bottom_px(0)).max(0.0);
    for (row, mut node) in &mut rows {
        let want = Val::Px(toast_row_bottom_px(row.0) + lift);
        if node.bottom != want {
            node.bottom = want;
        }
    }
    for mut node in &mut readout {
        let want = Val::Px(readout_bottom_px() + lift);
        if node.bottom != want {
            node.bottom = want;
        }
    }
}

/// What row `row`'s alpha is scaled by — 1.0 at the newest, one
/// [`TOAST_ROW_DIM`] step per row up. Clamped at zero, which is also the
/// value [`every_row_the_cap_holds_can_be_seen`] refuses to reach.
fn toast_row_dim(row: usize) -> f32 {
    (1.0 - TOAST_ROW_DIM * row as f32).max(0.0)
}

/// A text node's line box, px.
///
/// **Read off Bevy's own default rather than written down as 1.2.** In Bevy
/// 0.18 `LineHeight` stopped being a `TextFont` field and became a required
/// component of `Text` in its own right, and nothing in this crate sets one —
/// so every HUD line takes the default, and a bump that moves it must move
/// this with it. A literal here would go quietly wrong at exactly that
/// moment.
///
/// `#[cfg(test)]` because the RUNTIME never needs it — Bevy lays the text out
/// and this only says what Bevy will do. The two functions below it are the
/// same: they derive a consequence of the shipped constants for the gate to
/// assert, which is the opposite of a gate computing its own answer.
#[cfg(test)]
fn line_box_px(font_size: f32) -> f32 {
    match bevy::text::LineHeight::default() {
        bevy::text::LineHeight::Px(px) => px,
        bevy::text::LineHeight::RelativeToFont(scale) => scale * font_size,
    }
}

/// A vitals bar, px. The reference's 1080p frame draws an icon square and a
/// bar ~183 × 20; ours is a little wider so the notices over it fit an item
/// name. The height is what makes the icon square square.
pub const VITAL_BAR_W: f32 = 190.0;
pub const VITAL_BAR_H: f32 = 20.0;

/// What a line is worth when the sink is full.
///
/// **Not importance in the abstract — recoverability.** A line is an
/// [`Rank::Alarm`] when the fact it carries exists nowhere else the moment
/// the line is gone: a refusal (the sim said no, and nothing but this
/// sentence records that it did), a spill (your loot is on the floor and the
/// only other clue is a bag you have to notice underfoot), a charge going
/// live (a clock somebody else started). A [`Rank::Note`] is recoverable by
/// looking — a gather and a craft are in the pack, the hearth's stock is in
/// its panel, a kill is somebody else's news.
///
/// **Why the sink needs this at all.** Until now the only ordering the
/// overflow policy had was *insertion*, and insertion order was set by which
/// system happened to run first: `feedback` wrote refusals before payouts,
/// so drop-oldest ate the refusal and kept the mushrooms. That made the
/// write order load-bearing without saying so anywhere — the next
/// `toast.say` added at the top of a system would silently re-rank
/// everything below it, and there are 35 of them across five files. Rank is
/// the same decision written down where the eviction can read it.
#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rank {
    /// Recoverable by looking. Eaten first when the cap bites.
    #[default]
    Note,
    /// Gone with the line. Survives a flood of notes.
    Alarm,
}

/// One announce line, with its own clock.
#[derive(Default)]
pub struct Say {
    /// The line as drawn, repeat suffix and all.
    text: String,
    /// What the cap does to this line when it has to eat one.
    rank: Rank,
    /// Bytes of `text` that are the sentence itself. The repeat suffix is
    /// rewritten from here, so the fifth swing at a tree costs no allocation
    /// — a `String` grown once and truncated back, never a new one. The
    /// client is a hot path too (`CLAUDE.md`, "no per-frame allocations").
    base: usize,
    /// Seconds left before this line goes.
    left: f32,
    /// How many times this exact sentence was said while it was up.
    reps: u16,
}

impl Say {
    /// The line as it should appear on screen.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Seconds left. The fade reads it; nothing asserts on it.
    pub fn left(&self) -> f32 {
        self.left
    }

    pub fn reps(&self) -> u16 {
        self.reps
    }

    /// What the cap would do to this line. Read by the tests; the eviction
    /// reads the field directly.
    pub fn rank(&self) -> Rank {
        self.rank
    }
}

/// What just happened in the world: a refusal, a full action lane, a verb
/// that found nothing, a gather, a spill, a death.
///
/// **A bounded queue, not a line.** Until 2026-08-14 this was one `String`
/// and one timer, so `feedback` wrote gathers, crafts, refusals, knocks,
/// kills and spills into the same slot in a fixed order and the player saw
/// whichever spoke last. That was not cosmetic: chopping a shipped tree with
/// a full pack pushes two `EV_GATHER` zeros (wood and the mushroom
/// secondary, `content/gatherables.toml`), so the one thing the spill line
/// exists to say — *your wood went on the floor* — was overwritten by the
/// mushrooms every time. Every fact in `Feed` is already bounded and
/// drained once; only the sink was one slot.
///
/// Distinct from `panels::Ui::status`, which says what happened *in a panel*
/// and is only on screen while one is open. Every refusal the sim announces
/// used to reach this client and stop — `pop_hit`, `pop_toast`,
/// `pop_craft_refusal`, `pop_build_refusal` and `pop_deploy_refusal` had zero
/// call sites in the whole render path.
#[derive(Resource)]
pub struct Toast {
    /// Oldest first. `len` of these are live; the rest are spent slots kept
    /// for their allocation.
    lines: [Say; TOAST_LINES],
    len: usize,
    /// Lines the cap ate, ever. Wall 4 wants an overflow policy *and* a way
    /// to see it fire; a drop nobody counts is a drop nobody can find.
    dropped: u32,
    /// Lines the cap ate that the player never saw, in the current burst —
    /// reset when the stack next empties, because that is when the burst is
    /// over and there is nothing left on screen for a count to qualify.
    ///
    /// `dropped` is the lifetime counter and stays one: it is evidence for a
    /// test. This is the one the HUD draws, and the two are different
    /// questions ("has the cap ever bitten" vs "how much am I not being
    /// told right now").
    unseen: u16,
    /// [`Self::unseen`] as drawn, rewritten only when the count moves.
    ///
    /// The draw loop runs every frame and the count changes on an overflow,
    /// so formatting it at the draw site would be a per-frame `format!` on
    /// the client's hot path (`CLAUDE.md`: no per-frame allocations). Same
    /// trick as `Say::base` one level out — a `String` grown once and
    /// rewritten in place.
    overflow: String,
    /// Seconds left on the hitmarker, counted down beside the text because
    /// the two are the same kind of thing: a brief confirmation the player
    /// reads without looking away from the crosshair.
    pub hit_left: f32,
    /// The rung that hit landed on (v58), or `None` for a wall — which is
    /// what picks the marker's colour. See [`mark_colour`].
    pub hit_part: Option<Part>,
    /// That hit killed: the marker is in its widest shape ([`Toast::kill`]).
    pub hit_kill: bool,
    /// Who the blow that lit the marker landed on (`Feed::hit_victims`, the
    /// frame's last), or `None` for a wall: the one death that may widen it.
    pub hit_victim: Option<u32>,
    /// The live hurt arcs — `hit_*`'s pair from the other side of the blow
    /// (wire v57), one entry per direction currently being pointed at.
    ///
    /// A fixed array, all `HURT_ARCS` of it always present: an expired arc
    /// is one with `left <= 0.0`, not an absent one, so the drawing system
    /// has a slot to blank rather than an entity to despawn on a fight's
    /// hot path.
    pub hurts: [HurtArc; HURT_ARCS],
}

impl Default for Toast {
    fn default() -> Self {
        Self {
            lines: std::array::from_fn(|_| Say::default()),
            len: 0,
            dropped: 0,
            unseen: 0,
            overflow: String::new(),
            hit_left: 0.0,
            hit_part: None,
            hit_kill: false,
            hit_victim: None,
            hurts: [HurtArc::default(); HURT_ARCS],
        }
    }
}

impl Toast {
    /// Add a recoverable line ([`Rank::Note`]) — a gather, a craft, a kill.
    pub fn say(&mut self, what: impl Into<String>) {
        self.push(Rank::Note, what.into());
    }

    /// Add a line whose fact dies with it ([`Rank::Alarm`]) — a refusal, a
    /// spill, a charge going live. The cap eats every note on the stack
    /// before it touches one of these.
    pub fn warn(&mut self, what: impl Into<String>) {
        self.push(Rank::Alarm, what.into());
    }

    /// Add a line. A repeat of the newest live line refreshes it and counts
    /// instead of spending a slot: ten swings at a tree must not push a
    /// refusal off the stack, and "+1 × WOOD ×10" is more honest than ten
    /// identical rows anyway.
    ///
    /// **Overflow is drop-oldest-note, then drop-oldest** (wall 4 wants the
    /// policy stated): the victim is the oldest [`Rank::Note`] on the stack,
    /// and only when every live line is an [`Rank::Alarm`] does it fall back
    /// to the oldest line outright. A push is never refused — the newest
    /// fact is the one being reacted to, so a queue that dropped the newest
    /// would hide the thing that just happened.
    ///
    /// Note that this is the only ordering rank has any say in. **Drawing
    /// order stays recency**: rank picks what leaves, never where a survivor
    /// sits, so a frame that does not overflow looks exactly as it did
    /// before rank existed.
    ///
    /// **A repeat can only raise a line's rank, never lower it.** The fast
    /// path returns without spending a slot, so it is the one write that
    /// does not set the rank the eviction reads — and a sentence that
    /// arrives once as recoverable and again as an alarm is an alarm, since
    /// the second arrival is a fact that dies with the line whatever the
    /// first one was. The reverse would be worse than the bug it fixes: an
    /// alarm demoted by a later note would put a refusal back on the menu
    /// the cap eats from.
    fn push(&mut self, rank: Rank, what: String) {
        if self.len > 0 {
            let top = &mut self.lines[self.len - 1];
            if top.text[..top.base] == what {
                top.left = TOAST_SECS;
                top.reps = top.reps.saturating_add(1);
                if rank == Rank::Alarm {
                    top.rank = rank;
                }
                top.text.truncate(top.base);
                use std::fmt::Write as _;
                let _ = write!(top.text, "  ×{}", top.reps);
                return;
            }
        }
        if self.len == TOAST_LINES {
            // The oldest note, or the oldest line if the whole stack is
            // alarms. Rotating from the victim rather than from 0 shifts
            // only what is above it and parks the freed slot at the end,
            // which is where the push below expects to find one.
            let victim = (0..self.len)
                .find(|&i| self.lines[i].rank == Rank::Note)
                .unwrap_or(0);
            self.lines[victim..].rotate_left(1);
            self.len -= 1;
            self.dropped = self.dropped.saturating_add(1);
            self.unseen = self.unseen.saturating_add(1);
            self.write_overflow();
        }
        let slot = &mut self.lines[self.len];
        slot.text.clear();
        slot.text.push_str(&what);
        slot.base = slot.text.len();
        slot.rank = rank;
        slot.left = TOAST_SECS;
        slot.reps = 1;
        self.len += 1;
    }

    /// Rewrite the drawn overflow marker. Called on the two edges `unseen`
    /// moves on — an eviction and the stack emptying — never per frame.
    fn write_overflow(&mut self) {
        self.overflow.clear();
        if self.unseen > 0 {
            use std::fmt::Write as _;
            let _ = write!(self.overflow, "   …+{} more", self.unseen);
        }
    }

    /// Count every line's clock down and retire the ones that ran out.
    ///
    /// Expiry is by timer rather than by position: the newest line's clock
    /// is refreshed by a repeat, so "oldest first" is an insertion order and
    /// not a promise about which runs out first.
    pub fn tick(&mut self, dt: f32) {
        let mut keep = 0;
        for r in 0..self.len {
            self.lines[r].left = (self.lines[r].left - dt).max(0.0);
            if self.lines[r].left > 0.0 {
                self.lines.swap(keep, r);
                keep += 1;
            }
        }
        for slot in self.lines[keep..].iter_mut() {
            slot.text.clear();
            slot.base = 0;
            slot.left = 0.0;
            slot.reps = 0;
        }
        self.len = keep;
        if self.len == 0 && self.unseen > 0 {
            // The burst is over: nothing is on screen for "+N more" to
            // qualify, so the count goes with the lines it was counting.
            // `dropped` does not — that one is evidence, not a readout.
            self.unseen = 0;
            self.write_overflow();
        }
        if self.hit_left > 0.0 {
            self.hit_left = (self.hit_left - dt).max(0.0);
        }
        for arc in self.hurts.iter_mut() {
            if arc.left > 0.0 {
                arc.left = (arc.left - dt).max(0.0);
            }
        }
    }

    /// The line drawn in row `row`, newest first. `None` past the live end,
    /// which is the empty row the HUD blanks rather than leaves stale.
    pub fn row(&self, row: usize) -> Option<&Say> {
        if row >= self.len {
            return None;
        }
        Some(&self.lines[self.len - 1 - row])
    }

    /// How many lines are up.
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// What row `row` draws: the line, and the overflow marker if this is
    /// where it rides.
    ///
    /// **The marker is appended to the last live row, never drawn over it.**
    /// The cheap alternative — replace the bottom row's sentence with
    /// "…+N more" — costs a fact to report that facts were lost, and after
    /// the rank change it would cost the *wrong* one: eviction keeps an
    /// alarm by making it the oldest survivor, so the bottom row is exactly
    /// where a rescued refusal ends up. A suffix hides nothing, needs no
    /// fifth row (there is none — the readout sits at
    /// [`readout_bottom_px`]), and does not move
    /// anything the eye is already on.
    pub fn row_parts(&self, row: usize) -> Option<(&Say, &str)> {
        let say = self.row(row)?;
        let last = row + 1 == self.len;
        Some((say, if last { self.overflow.as_str() } else { "" }))
    }

    /// The overflow marker as drawn — `"   …+2 more"`, or empty when the cap
    /// has not bitten in this burst.
    pub fn overflow(&self) -> &str {
        &self.overflow
    }

    /// How many lines the cap has eaten. Never reset — it is a counter, not
    /// a state.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }

    /// A blow of yours landed on `part` (`None` = a wall), on `victim`
    /// (`None` = a wall too). The number it did is [`hit_number`]'s, off the
    /// feed.
    ///
    /// The rung is latched with the clock and not merged with whatever was
    /// there: the marker is a statement about the shot the player just
    /// took, and a headshot four frames ago must not colour a leg hit now.
    /// The victim is latched with it, for [`Toast::kill`].
    pub fn hit(&mut self, part: Option<Part>, victim: Option<u32>) {
        self.hit_left = HITMARK_SECS;
        self.hit_part = part;
        self.hit_kill = false;
        self.hit_victim = victim;
    }

    /// `victim` died at your hand: if the blow on the marker was the one on
    /// them, it takes its kill shape on a fresh clock.
    ///
    /// **Only a hot marker is promoted, and only by its own victim.** A
    /// death credited to you is not always a blow you just landed — a body
    /// you put down can bleed out a minute later, while you are shooting
    /// someone else — and the marker is a statement about the shot just
    /// taken. The killing blow's `EV_HIT` is pushed before the world's
    /// `EV_DEATH` and both ride the same ordered event lane, so a death that
    /// *is* a shot always finds its hit, and its victim, already on the
    /// crosshair. A frame whose blows landed on two bodies latches the last
    /// of them; a kill of the other one keeps the plain marker.
    pub fn kill(&mut self, victim: u32) {
        if self.hit_left > 0.0 && self.hit_victim == Some(victim) {
            self.hit_left = HITMARK_SECS;
            self.hit_kill = true;
        }
    }

    /// Something hurt you, from `sector`, for `damage`.
    ///
    /// Restarts the clock rather than adding to it: a second blow from the
    /// same direction should read as *still happening*, not as a mark that
    /// outlives the fight by twice as long.
    ///
    /// **Which slot** is the whole of this function's judgement, and it is
    /// three rules in order:
    ///
    /// 1. **The same bearing refreshes its own arc.** A rifle firing four
    ///    times from the north is one threat and must stay one mark — if it
    ///    took a slot per blow it would evict every other direction on the
    ///    ring inside a second, which is the failure mode the single arc
    ///    already had, arrived at from the opposite direction.
    /// 2. **Otherwise an expired slot**, in order, so a quiet ring fills
    ///    from the top and the arc indices stay stable across a fight
    ///    rather than shuffling under the blocks that draw them.
    /// 3. **Otherwise the arc with the least time left.** Three live
    ///    directions and a fourth blow is a real choice about which threat
    ///    to stop reporting, and the oldest is the one most likely to be
    ///    dead, behind you, or already turned toward. It is never the new
    ///    blow that loses: the thing that just hit you is the thing you
    ///    most need to know about.
    ///
    /// Weight is taken from the new blow rather than kept at the maximum
    /// seen, so an arc that has stopped being hit hard dims while it is
    /// still being hit — a rifle that becomes a fist reads as a fight
    /// turning, which is true.
    pub fn hurt(&mut self, sector: u8, damage: u16) {
        let weight = HURT_ALPHA_MIN
            + (1.0 - HURT_ALPHA_MIN) * (damage as f32 / HURT_FULL_DMG).clamp(0.0, 1.0);
        let mut slot = 0usize;
        let mut worst = f32::INFINITY;
        for (i, arc) in self.hurts.iter().enumerate() {
            if arc.left > 0.0 && arc.from == sector {
                slot = i;
                break; // rule 1 wins outright
            }
            if arc.left < worst {
                worst = arc.left;
                slot = i;
            }
        }
        self.hurts[slot] = HurtArc {
            left: HURT_MARK_SECS,
            from: sector,
            weight,
        };
    }
}

/// The crosshair's resting colour, and the colour a landed hit flashes it.
/// Cosmetics (`DECISIONS.md` §open, client cosmetics).
const CROSSHAIR: Color = Color::srgba(0.94, 0.93, 0.89, 0.72);
const CROSSHAIR_HIT: Color = Color::srgba(0.98, 0.42, 0.30, 0.95);
/// The head rung (v58): hotter and brighter than the identity, and pushed
/// toward gold rather than further into red — red is already spent on "a
/// hit", so a *redder* red would be a difference of degree where the player
/// needs a difference of kind.
const CROSSHAIR_HIT_HEAD: Color = Color::srgba(1.00, 0.84, 0.36, 1.00);
/// The limb rung (v58): the identity, desaturated and dimmed — but only
/// partway, and this is the number the whole item turns on. A x0.5 blow is
/// already easy to misread as a MISS, so the failure to avoid is a marker
/// that fades toward the resting crosshair. It stays plainly hotter than
/// [`CROSSHAIR`] and plainly cooler than [`CROSSHAIR_HIT`].
const CROSSHAIR_HIT_LIMB: Color = Color::srgba(0.80, 0.55, 0.44, 0.92);

/// The marker's colour for a rung: three symbols, one per rung of the
/// ladder, and the resting crosshair when nothing has landed.
///
/// A free function rather than a `match` inside the system so a headless
/// test can drive it — the system needs a Bevy `World` and this is the only
/// judgement in it.
pub fn mark_colour(hot: bool, part: Option<Part>) -> Color {
    if !hot {
        return CROSSHAIR;
    }
    match part {
        Some(Part::Head) => CROSSHAIR_HIT_HEAD,
        Some(Part::Limb) => CROSSHAIR_HIT_LIMB,
        // A wall shares the hitmarker ring and has no rung; it took the
        // unscaled blow, so it reads as the identity — which is exactly
        // what it read as before there were rungs.
        Some(Part::Chest) | None => CROSSHAIR_HIT,
    }
}

/// How far out the ticks stand, px, with `hit_left` seconds on the marker:
/// the rung's full push ([`HIT_PUSH_PX`] and its two louder steps) the
/// instant the blow lands, gliding back to rest as the clock runs out.
///
/// Eased (`f·(2−f)`) rather than linear, so the shape holds while it is
/// being read and closes as the colour goes — one event ending, not a
/// slow drift inward that outlives the flash it belongs to.
pub fn hit_push_px(hit_left: f32, part: Option<Part>, kill: bool) -> f32 {
    let full = if kill {
        HIT_PUSH_KILL_PX
    } else if part == Some(Part::Head) {
        HIT_PUSH_HEAD_PX
    } else {
        HIT_PUSH_PX
    };
    let f = (hit_left / HITMARK_SECS).clamp(0.0, 1.0);
    full * f * (2.0 - f)
}

/// Where tick `i` of [`CROSSHAIR_TICKS`] sits, `(left, top)` px off the
/// aim point, pushed `push` px outward along its own arm. The spawn and
/// the marker both place it through here, so at rest the two cannot
/// disagree about where a tick lives.
fn tick_offset(i: usize, push: f32) -> (f32, f32) {
    let (dx, dy, w, h) = CROSSHAIR_TICKS[i];
    let len = (dx * dx + dy * dy).sqrt();
    // A tick on the aim point itself has no arm to travel along.
    let (ux, uy) = if len > 0.0 {
        (dx / len, dy / len)
    } else {
        (0.0, 0.0)
    };
    (dx - w * 0.5 + ux * push, dy - h * 0.5 + uy * push)
}

/// The bodies this frame's feed says you killed: you are named the killer
/// and you are not the body. `killer == victim` is how the world spells a
/// death nobody dealt (cold, salt, the clock), so a suicide is not a kill
/// either.
fn own_kills(deaths: &[(u32, u32)], own: u32) -> impl Iterator<Item = u32> + '_ {
    deaths
        .iter()
        .filter(move |&&(victim, killer)| killer == own && victim != own)
        .map(|&(victim, _)| victim)
}

/// A hotbar cell, by index.
#[derive(Component)]
pub struct Cell(usize);

/// The picture in a hotbar cell. Index-aligned with [`Cell`] rather than
/// found by parent lookup: the row is spawned once and never reordered, so an
/// index is stable and a hierarchy walk per frame is not worth its cost.
#[derive(Component)]
pub struct CellIcon(usize);

/// The stack count over a hotbar cell's icon.
#[derive(Component)]
pub struct CellCount(usize);

/// The durability pip's trough under a hotbar cell's icon — hidden outright
/// for a slot whose item carries no condition or has not been worn yet, which
/// is `ui::slots::pip_fraction`'s `None`.
///
/// Index-aligned like [`CellIcon`], and spawned once for every cell rather
/// than added and removed as tools come and go: a hotbar cell's contents
/// change every time the player picks something up, and a per-frame spawn is
/// an allocation on the frame path for a bar that is three pixels tall.
#[derive(Component)]
pub struct CellPip(usize);

/// The fill inside [`CellPip`]'s trough. Its width is the fraction.
#[derive(Component)]
pub struct CellPipFill(usize);

/// Which vital a row draws. The reference's order top-to-bottom, which is
/// also its colour order: green, blue, orange.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Vital {
    Hp,
    Water,
    Food,
}

/// The pale bar behind a vital's fill: what it read a moment ago.
#[derive(Component)]
pub struct VitalLag(pub Vital);

/// The lag bar's ink: the fill's ghost, not a fourth colour.
const VITAL_LAG: Color = Color::srgba(0.96, 0.92, 0.84, 0.42);
/// How long a loss holds before the lag bar drains after it, seconds.
const LAG_HOLD_S: f32 = 0.35;

/// The vitals' bars, moving: the fill eases to the vital instead of
/// snapping, and a loss leaves the pale lag bar where the fill was, which
/// holds a beat and then drains — the chunk a hit took, seen.
///
/// Its own system rather than a loop in [`update`] for the clock: `update`
/// writes what the core says, and this owns how fast the bar gets there.
pub fn vital_motion(
    net: NonSend<Net>,
    time: Res<Time>,
    mut state: Local<Option<[(f32, f32, f32); 3]>>,
    mut fills: Query<(&VitalFill, &mut Node), Without<VitalLag>>,
    mut lags: Query<(&VitalLag, &mut Node), Without<VitalFill>>,
) {
    let core = &net.session.core;
    let dt = time.delta_secs();
    // Clamped, because the server is authoritative and a vital over its
    // stated maximum is a bar that would run off its trough rather than a
    // reason to disbelieve the number beside it.
    let frac = |v: Vital| {
        let (value, max) = v.read(core);
        if max > 0 {
            (value as f32 / max as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }
    };
    let all = [Vital::Hp, Vital::Water, Vital::Food];
    // The first frame starts where the vitals are, not at an empty bar
    // filling up on join.
    let st = state.get_or_insert_with(|| all.map(|v| (frac(v), frac(v), 0.0)));
    for (i, v) in all.into_iter().enumerate() {
        let target = frac(v);
        let (shown, lag, hold) = &mut st[i];
        if target < *shown - 1e-4 {
            *hold = LAG_HOLD_S;
        }
        *shown = crate::ui::ease::approach(*shown, target, 18.0, dt);
        if *lag <= *shown {
            *lag = *shown;
        } else if *hold > 0.0 {
            *hold -= dt;
        } else {
            *lag = crate::ui::ease::approach(*lag, *shown, 5.0, dt);
        }
    }
    let idx = |v: Vital| all.iter().position(|a| *a == v).unwrap_or(0);
    for (fill, mut node) in &mut fills {
        let want = Val::Percent(st[idx(fill.0)].0 * 100.0);
        if node.width != want {
            node.width = want;
        }
    }
    for (lag, mut node) in &mut lags {
        let want = Val::Percent(st[idx(lag.0)].1 * 100.0);
        if node.width != want {
            node.width = want;
        }
    }
}

/// The hotbar slot you just picked pops: a short bump in scale, so the
/// hand's change reads at the edge of the eye.
pub fn hotbar_pop(
    net: NonSend<Net>,
    time: Res<Time>,
    mut last: Local<Option<(u8, f32)>>,
    mut cells: Query<(&Cell, &mut UiTransform)>,
) {
    let now = time.elapsed_secs();
    let sel = net.sel;
    match *last {
        Some((s, _)) if s == sel => {}
        // The first frame is where the hand already was: no pop on join.
        None => *last = Some((sel, f32::NEG_INFINITY)),
        Some(_) => *last = Some((sel, now)),
    }
    let Some((sel, at)) = *last else { return };
    let t = (now - at) / 0.18;
    for (cell, mut xf) in &mut cells {
        let scale = if cell.0 == sel as usize {
            crate::ui::ease::pop(t, 0.10)
        } else {
            1.0
        };
        if xf.scale.x != scale {
            xf.scale = Vec2::splat(scale);
        }
    }
}

impl Vital {
    /// The vital's value and its maximum. A maximum of 0 means no `Vitals`
    /// message has ever arrived, which is not the same as a zeroed vital —
    /// see the module header.
    fn read(self, core: &client_core::core::ClientCore) -> (u16, u16) {
        match self {
            Vital::Hp => (core.hp, core.hp_max),
            Vital::Water => (core.water, core.max_water),
            Vital::Food => (core.food, core.max_food),
        }
    }

    /// The baked icon's file stem.
    ///
    /// **The glyph was a placeholder that named itself as one and outlived
    /// three icon passes.** `+`, `~` and `*` sat in the bottom-right corner of
    /// every frame of play beside three carefully measured coloured bars,
    /// which is `ART.md` §2 rule 1's complaint arriving through the interface
    /// rather than through a material — the bars were authored and the thing
    /// labelling them was typography.
    ///
    /// And it kept coming back after the icons landed: a join straight into a
    /// shard (`--server`, the launcher's) builds the HUD on the `Loading`
    /// transition, which runs before `Startup` and so before `icons::load`
    /// has made its `Icons`. [`setup`] asks the asset server for the file
    /// itself, which exists from the first frame and hands back the same
    /// handle `icons::load` will.
    fn icon_stem(self) -> &'static str {
        match self {
            Vital::Hp => "vital_hp",
            Vital::Water => "vital_water",
            Vital::Food => "vital_food",
        }
    }

    /// The bar's fill. Paler and translucent next to the panels' opaque
    /// `VITAL_*`: these sit on the world, and the reference's composite over
    /// grass reads ≈ #A4B285, #8CA0B2 and #B79C80.
    fn fill(self) -> Color {
        match self {
            Vital::Hp => Color::srgba(0.70, 0.78, 0.52, 0.86),
            Vital::Water => Color::srgba(0.56, 0.66, 0.77, 0.86),
            Vital::Food => Color::srgba(0.80, 0.65, 0.50, 0.86),
        }
    }

    /// The number on the bar: a pale tint of the fill, as the reference's.
    fn ink(self) -> Color {
        match self {
            Vital::Hp => Color::srgb(0.91, 0.96, 0.80),
            Vital::Water => Color::srgb(0.86, 0.92, 1.0),
            Vital::Food => Color::srgb(0.96, 0.86, 0.76),
        }
    }
}

/// A wet or cold chip over the vitals (weather v0): the reference's
/// `WET 36%` and a cold warning that turns red while the cold is taking hp.
#[derive(Component, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExposureChip {
    Wet,
    Cold,
    /// The desert's noon (climate v0): hot, and what cools you.
    Hot,
    /// Inside THE GATE's safe zone (`sim_core::town::safe`).
    Safe,
    /// Standing in your own base: how long its hearth keeps it, or that it
    /// is decaying (the crew HUD vital, `ui::hearth::vital`).
    Upkeep,
    /// Whose ground you stand on (`EventMsg::Claim`): Rust's BUILDING
    /// BLOCKED and BUILDING PRIVILEGE.
    Claim,
    /// Rust's COMFORT chip: shown while a fire (and company at it) gives
    /// any, because comfort is what makes the body mend past 60 %.
    Comfort,
    /// The Verdigris' meter (`exposure::corrode`): shown while it reads any,
    /// red while it is costing hp, saying what stops it.
    Verdigris,
    /// Rust's BLEEDING: an open wound (`Player::bleed`) costing hp until a
    /// bandage closes it.
    Bleeding,
    /// The held breath (water pass, `World::breathe`): shown while any is
    /// spent, red once the water is costing hp.
    Breath,
    /// The teas working in the body and the minutes they have left
    /// (clothing v1).
    Tea,
}

const SAFE_CHIP: Color = Color::srgba(0.18, 0.52, 0.30, 0.85);
const HOSTILE_CHIP: Color = Color::srgba(0.70, 0.16, 0.14, 0.9);

/// How far past THE GATE's safe zone the hostile chip still shows, metres —
/// Rust's icon "only appears within 200 m of a safe zone", which is the
/// distance at which it decides anything: walking in would get you shot.
const HOSTILE_CHIP_M: f32 = 200.0;

/// The safe-zone chip's words and whether they are a warning, or `None`
/// away from the town. Attacking a player makes you hostile for five
/// minutes (`sim_core::combat::HOSTILE_TICKS`), and THE GATE's sentries
/// shoot a hostile player inside — so near the town the chip says so
/// instead of promising a safety you do not have.
fn safe_chip(
    in_town: bool,
    near_town: bool,
    hostile_ticks: u32,
    holstered: bool,
) -> Option<(String, bool)> {
    if hostile_ticks > 0 && (in_town || near_town) {
        let secs = hostile_ticks.div_ceil(sim_core::limits::TICK_HZ);
        let line = if in_town {
            format!(
                "HOSTILE · THE SENTRIES WILL FIRE {}:{:02}",
                secs / 60,
                secs % 60
            )
        } else {
            format!(
                "HOSTILE {}:{:02} · STAY OUT OF THE GATE",
                secs / 60,
                secs % 60
            )
        };
        return Some((line, true));
    }
    if !in_town {
        return None;
    }
    if holstered {
        return Some(("SAFE ZONE · WEAPON HOLSTERED".to_string(), false));
    }
    Some(("SAFE ZONE".to_string(), false))
}

/// The claim chip's words and whether they are a warning. Somebody else's
/// ground says so whatever you hold, and wins where the two overlap: any
/// foreign claim refuses. Your own is said only while `builds` — the plan, the
/// hammer or a deployable in hand — and not under `upkeep`, which says it
/// already.
fn claim_chip(
    (yours, blocked): (bool, bool),
    builds: bool,
    upkeep: bool,
) -> Option<(&'static str, bool)> {
    if blocked {
        Some(("BUILDING BLOCKED", true))
    } else if yours && builds && !upkeep {
        Some(("BUILDING PRIVILEGE", false))
    } else {
        None
    }
}

/// What the hand's line adds to a ghost with no complaint of its own while
/// you stand on somebody's ground. The ghost stays green: it stands up to
/// a reach away, and its red is always a true refusal. Nothing for a ladder
/// (`arch`, of a held deployable): that goes up on anyone's ground.
fn claimed(blocked: bool, arch: Option<u8>) -> &'static str {
    if blocked && arch != Some(sim_core::deploy::ARCH_LADDER) {
        "  — CLAIMED BY A HEARTH"
    } else {
        ""
    }
}

const UPKEEP_CHIP: Color = Color::srgba(0.46, 0.34, 0.16, 0.85);
const WET_CHIP: Color = Color::srgba(0.16, 0.36, 0.62, 0.85);
const COLD_CHIP: Color = Color::srgba(0.42, 0.58, 0.70, 0.85);
const HOT_CHIP: Color = Color::srgba(0.80, 0.44, 0.12, 0.88);
const FREEZE_CHIP: Color = Color::srgba(0.70, 0.16, 0.14, 0.9);
const COMFORT_CHIP: Color = Color::srgba(0.36, 0.52, 0.18, 0.85);
const FEL_CHIP: Color = Color::srgba(0.12, 0.42, 0.10, 0.88);
const BLEED_CHIP: Color = Color::srgba(0.62, 0.06, 0.08, 0.92);

/// What the BLEEDING chip says left of the hp it still owes: Rust's word,
/// and what stops it.
pub fn bleed_line() -> String {
    "BLEEDING · BANDAGE IT".to_string()
}

const TEA_CHIP: Color = Color::srgba(0.42, 0.30, 0.18, 0.85);

/// What the tea chip says: the teas working, by `sim_core::exposure::BREW_*`,
/// and the minutes left — on the right for one tea, beside each name for
/// more. `None` when nothing is brewing.
pub fn tea_line(brew_min: &[u8; sim_core::exposure::BREW_KINDS]) -> Option<(String, String)> {
    const NAMES: [&str; sim_core::exposure::BREW_KINDS] = ["WARMING", "COOLING", "WARDING"];
    let on: Vec<(u8, &str)> = brew_min
        .iter()
        .zip(NAMES)
        .filter(|(m, _)| **m > 0)
        .map(|(m, n)| (*m, n))
        .collect();
    match on.as_slice() {
        [] => None,
        [(m, n)] => Some((format!("{n} TEA"), format!("{m}M"))),
        many => Some((
            many.iter()
                .map(|(m, n)| format!("{n} {m}M"))
                .collect::<Vec<_>>()
                .join(" · "),
            "TEA".to_string(),
        )),
    }
}

/// The worn warmth under which the COLD chip says to dress warmer: about a
/// burlap tunic and hood.
pub const DRESS_WARMER_PCT: i32 = 40;

/// What the Verdigris chip says left of its meter: and while it hurts, the
/// way out. The player-facing name only — never the code's `fel`.
pub fn fel_line(hurting: bool) -> &'static str {
    if hurting {
        "VERDIGRIS · GET OUT OF THE GREEN"
    } else {
        "VERDIGRIS"
    }
}

/// The world around the body, as the exposure chips read it: the client's
/// own sky (`weather::WeatherNow`), never a second opinion of the sim's.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ExposureWorld {
    pub rain: f32,
    pub wind: f32,
    /// 0 by day, 1 deep in the night.
    pub night: f32,
    /// A roof overhead (`collide::roofed`, the rain's own question).
    pub sheltered: bool,
    pub underwater: bool,
    /// In a lit fire's warmth (`ClientCore::near_fire`, the sim's own
    /// `exposure::fire_reaches` on the client's mirrors).
    pub fire: bool,
    /// How much of what falls is snow, `0..1` (snow v0).
    pub snow: f32,
}

/// What is falling, as a chip names it.
fn falling(w: ExposureWorld) -> &'static str {
    if w.snow > 0.5 {
        "SNOW"
    } else {
        "RAIN"
    }
}

/// What the WET chip says left of its percentage (`NOW.md` §0wx item 3):
/// why — the rain on an open body, the sea, or drying out, fast beside a
/// fire. Rain on an open body soaks it fire or no fire (`exposure::step`),
/// so the rain still wins there.
pub fn wet_line(w: ExposureWorld) -> String {
    let why = if w.underwater {
        "IN THE WATER"
    } else if w.rain > 0.05 && !w.sheltered {
        falling(w)
    } else if w.fire {
        "DRYING BY A FIRE"
    } else if w.sheltered {
        "DRYING UNDER A ROOF"
    } else {
        "DRYING"
    };
    format!("WET · {why}")
}

/// The spill line: `n` units of `label` that did not fit and fell at the
/// feet (`Feed::spills`).
pub fn spill_line(n: u16, label: &str) -> String {
    format!("pack full — {n} × {label} dropped at your feet")
}

/// What the COLD chip says: the strongest cause it can see, and that a roof
/// or a fire is helping when there is one. Freezing names what stops it,
/// less what the body already has. A fire is said to help, never to have
/// won: soaked at night in the rain in the road sign jacket, a fire alone
/// still leaves the body past `hurt_at` (`content/balance.toml`).
pub fn cold_line(hurting: bool, wet_pct: u8, w: ExposureWorld) -> String {
    let open = !w.sheltered;
    let why = if w.rain > 0.05 && open {
        falling(w)
    } else if w.wind > 0.4 && open {
        "WIND"
    } else if wet_pct >= 30 {
        "WET CLOTHES"
    } else if w.night > 0.5 {
        "NIGHT"
    } else {
        "EXPOSED"
    };
    match (hurting, w.fire, w.sheltered) {
        (true, true, true) => "FREEZING · BY A FIRE · UNDER A ROOF".to_string(),
        (true, true, false) => format!("FREEZING · {why} · BY A FIRE · NOW A ROOF"),
        (true, false, true) => "FREEZING · UNDER A ROOF · NOW A FIRE".to_string(),
        (true, false, false) => format!("FREEZING · {why} · FIND A FIRE OR A ROOF"),
        (false, true, true) => format!("COLD · {why} · FIRE AND ROOF HELP"),
        (false, true, false) => format!("COLD · {why} · FIRE HELPS"),
        (false, false, true) => format!("COLD · {why} · ROOF HELPS"),
        (false, false, false) => format!("COLD · {why}"),
    }
}

/// What the HOT chip says left of the air's temperature (climate v0): what
/// cools a body — shade, the water, getting wet. Heatstroke while it is
/// taking hp, and Rust's `TOO HOT` until then.
pub fn hot_line(hurting: bool, wet_pct: u8, w: ExposureWorld) -> String {
    let help = if w.underwater {
        "THE WATER COOLS YOU"
    } else if w.sheltered {
        "SHADE HELPS"
    } else if wet_pct >= 30 {
        "WET HELPS"
    } else {
        "FIND SHADE OR WATER"
    };
    let what = if hurting { "HEATSTROKE" } else { "TOO HOT" };
    format!("{what} · {help}")
}

/// The COLD chip's hint when what is worn keeps little out (clothing v1):
/// the answer a fire and a roof are not.
fn dress_warmer(core: &client_core::core::ClientCore) -> &'static str {
    if crate::ui::slots::worn_warmth(&core.catalog, &core.worn) < DRESS_WARMER_PCT {
        " · DRESS WARMER"
    } else {
        ""
    }
}

/// The words on the left of a chip.
#[derive(Component)]
pub struct ChipLabel(pub ExposureChip);

/// The number on the right of a chip — Rust's `42°c`, `36%` — or nothing.
#[derive(Component)]
pub struct ChipValue(pub ExposureChip);

impl ExposureChip {
    /// Top to bottom over the vitals. The base's upkeep heads the stack
    /// (NOW §0up 3): it is about the base, not the body.
    const ALL: [ExposureChip; 11] = [
        ExposureChip::Breath,
        ExposureChip::Upkeep,
        ExposureChip::Claim,
        ExposureChip::Safe,
        ExposureChip::Wet,
        ExposureChip::Cold,
        ExposureChip::Hot,
        ExposureChip::Verdigris,
        ExposureChip::Tea,
        ExposureChip::Comfort,
        ExposureChip::Bleeding,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

/// What one chip says this frame: shown, its words, its number, its ink.
type ChipSaid = (bool, String, String, Color);

/// Keep the wet and cold chips on what the server last said. Hidden while
/// there is nothing to say — dry, and warm enough not to mention. The
/// upkeep chip likewise: shown while the shard keeps re-telling you your
/// hearth's stock, which it does only inside your own claim.
///
/// Drawn as Rust draws them: a row the vitals' width, the words on the
/// left and the number on the right (`TOO HOT ……… 42°C`).
#[allow(clippy::type_complexity)]
pub fn exposure(
    net: NonSend<super::Net>,
    sky: Option<Res<super::weather::WeatherNow>>,
    mut chips: Query<(&ExposureChip, &mut Node, &mut BackgroundColor)>,
    mut labels: Query<(&ChipLabel, &mut Text), Without<ChipValue>>,
    mut values: Query<(&ChipValue, &mut Text), Without<ChipLabel>>,
) {
    let core = &net.session.core;
    let mut w = sky.map_or_else(ExposureWorld::default, |n| ExposureWorld {
        rain: n.rain,
        wind: n.wind,
        night: n.night,
        sheltered: n.sheltered,
        underwater: n.underwater,
        fire: false,
        snow: n.snow,
    });
    // Asked only while a chip could say it: the walk is over the lit set,
    // small, but it is a frame-rate reader.
    if core.wet_pct > 0 || core.cold_pct >= 25 || core.cold_hurting {
        w.fire = core.near_fire();
    }
    // One `hurting` bit answers for both; a body is never past both at once,
    // so the larger of the two is the one hurting.
    let hot = core.heat_pct > core.cold_pct;
    let air = core.air_c;
    let stock = &core.stock[..(core.stock_count as usize).min(core.stock.len())];
    let upkeep = crate::ui::hearth::vital(stock, core.stock_age()).filter(|_| core.claim.0);
    let hidden = || (false, String::new(), String::new(), WET_CHIP);
    let say = |chip: ExposureChip| -> ChipSaid {
        match chip {
            ExposureChip::Wet if core.wet_pct > 0 => {
                (true, wet_line(w), format!("{}%", core.wet_pct), WET_CHIP)
            }
            ExposureChip::Comfort if core.comfort_pct > 0 => (
                true,
                "COMFORT".to_string(),
                format!("{}%", core.comfort_pct),
                COMFORT_CHIP,
            ),
            // The one chip that costs hp says what stops it.
            ExposureChip::Cold if core.cold_hurting && !hot => (
                true,
                format!("{}{}", cold_line(true, core.wet_pct, w), dress_warmer(core)),
                format!("{air}°C"),
                FREEZE_CHIP,
            ),
            ExposureChip::Cold if core.cold_pct >= 25 => (
                true,
                format!(
                    "{}{}",
                    cold_line(false, core.wet_pct, w),
                    if core.cold_pct >= 50 {
                        dress_warmer(core)
                    } else {
                        ""
                    }
                ),
                format!("{air}°C"),
                COLD_CHIP,
            ),
            ExposureChip::Hot if core.cold_hurting && hot => (
                true,
                hot_line(true, core.wet_pct, w),
                format!("{air}°C"),
                FREEZE_CHIP,
            ),
            ExposureChip::Hot if core.heat_pct >= 25 => (
                true,
                hot_line(false, core.wet_pct, w),
                format!("{air}°C"),
                HOT_CHIP,
            ),
            ExposureChip::Safe => {
                let [x, _, z] = core.eye_position();
                let town = &core.haven().town;
                let in_town = sim_core::town::safe(town, x, z);
                let near_town = sim_core::town::safe(town, x, z)
                    || sim_core::town::reserves(
                        town,
                        x,
                        z,
                        HOSTILE_CHIP_M + sim_core::town::SAFE_HALF_M
                            - sim_core::town::RESERVE_HALF_M,
                    );
                match safe_chip(in_town, near_town, core.hostile_left(), core.holstered()) {
                    Some((line, false)) => (true, line, String::new(), SAFE_CHIP),
                    Some((line, true)) => (true, line, String::new(), HOSTILE_CHIP),
                    None => hidden(),
                }
            }
            ExposureChip::Verdigris if core.fel_pct > 0 => (
                true,
                fel_line(core.fel_hurting).to_string(),
                format!("{}%", core.fel_pct),
                if core.fel_hurting {
                    FREEZE_CHIP
                } else {
                    FEL_CHIP
                },
            ),
            // The hp the wound still owes is the chip's number.
            ExposureChip::Bleeding if core.bleed > 0 => {
                (true, bleed_line(), format!("{} HP", core.bleed), BLEED_CHIP)
            }
            ExposureChip::Breath if core.drowning => (
                true,
                "DROWNING — SURFACE".to_string(),
                format!("{}%", core.breath_pct),
                FREEZE_CHIP,
            ),
            ExposureChip::Breath if core.breath_pct < 100 => (
                true,
                "BREATH".to_string(),
                format!("{}%", core.breath_pct),
                WET_CHIP,
            ),
            ExposureChip::Tea => match tea_line(&core.brew_min) {
                Some((line, left)) => (true, line, left, TEA_CHIP),
                None => hidden(),
            },
            ExposureChip::Claim => {
                use crate::ui::hold::{click_of, Click};
                let held = core.inv[(net.sel as usize).min(core.inv.len().saturating_sub(1))];
                let builds = matches!(
                    click_of(
                        &core.catalog,
                        &core.research,
                        &core.deploy_defs,
                        core.deploy_defs_have,
                        held,
                    ),
                    Click::Build | Click::Repair | Click::Deploy
                );
                match claim_chip(core.claim, builds, upkeep.is_some()) {
                    Some((line, true)) => (true, line.to_string(), String::new(), FREEZE_CHIP),
                    Some((line, false)) => (true, line.to_string(), String::new(), SAFE_CHIP),
                    None => hidden(),
                }
            }
            ExposureChip::Upkeep => {
                match upkeep.clone() {
                    // `UPKEEP 7H 30M`: the clock is the chip's number.
                    Some((line, false)) => match line.split_once(' ') {
                        Some((what, left)) => {
                            (true, what.to_string(), left.to_string(), UPKEEP_CHIP)
                        }
                        None => (true, line, String::new(), UPKEEP_CHIP),
                    },
                    Some((line, true)) => (true, line, String::new(), FREEZE_CHIP),
                    None => hidden(),
                }
            }
            _ => hidden(),
        }
    };
    let said: [ChipSaid; 11] = ExposureChip::ALL.map(say);
    for (chip, mut node, mut bg) in &mut chips {
        let (show, _, _, colour) = &said[chip.index()];
        // Out of the layout, not just invisible: a hidden chip that still
        // took its row left a gap between the vitals and the notices over
        // them.
        let want_display = if *show { Display::Flex } else { Display::None };
        if node.display != want_display {
            node.display = want_display;
        }
        if bg.0 != *colour {
            bg.0 = *colour;
        }
    }
    for (label, mut text) in &mut labels {
        let (show, want, _, _) = &said[label.0.index()];
        if *show && text.0 != *want {
            text.0.clone_from(want);
        }
    }
    for (value, mut text) in &mut values {
        let (show, _, want, _) = &said[value.0.index()];
        if *show && text.0 != *want {
            text.0.clone_from(want);
        }
    }
}

/// The row for one vital — hidden wholesale when its maximum is 0, which is
/// the "draw nothing rather than an empty bar" rule this module has always
/// held, moved from a string to a `Display`.
#[derive(Component)]
pub struct VitalRow(pub Vital);

/// The coloured part of a bar. Its width is the vital, as a percentage.
#[derive(Component)]
pub struct VitalFill(pub Vital);

/// The number drawn inside the bar.
#[derive(Component)]
pub struct VitalNum(pub Vital);

/// What the build wheel last chose. Drawn beside the hotbar because a
/// selection nothing shows is a selection the player cannot trust — the
/// wheel latches a piece and does not place one yet (`render/ui/wheel.rs`),
/// so this line is the whole of its visible effect.
#[derive(Component)]
pub struct Plan;

/// The centre-screen verb hint: `[E] OPEN BOX`, and the compass strip's
/// neighbour in the reference frames. **This is how a player learns the
/// island has verbs at all** — a key nothing advertises is a key nobody
/// presses.
#[derive(Component)]
pub struct PromptLine;

/// A crop's readout under the prompt (farming v2): `CORN SAPLING · 80% · `,
/// then the six genes as spans, G/Y/H green and W/X red, then
/// ` · NEEDS WATER` when it thirsts. Empty unless the pick is a crop.
#[derive(Component)]
pub struct PlantInfoLine;

/// One span of [`PlantInfoLine`]: 0..6 the genes, 6 the thirst.
#[derive(Component)]
pub struct PlantInfoSpan(pub usize);

/// A gene's colour on the readout: the good letters green, the bad red.
const GENE_GOOD: Color = Color::srgb(0.45, 0.9, 0.4);
const GENE_BAD: Color = Color::srgb(0.95, 0.38, 0.32);

/// One row of the announce stack, under the prompt. Row 0 is the newest and
/// sits where the single toast line always sat; the rest run downward.
#[derive(Component)]
pub struct ToastLine(pub usize);

/// The pinned readout, under the toast: the WHERE half of the two latched
/// address-carrying signals (`NOW.md` §0x item 6) — the wall being broken
/// and the live charge. Its own line because the toast is an announce
/// surface any gather can stomp, and a raid's progress line vanishing
/// under `+2 × Wood` was the defect.
#[derive(Component)]
pub struct ReadoutLine;

/// What the readout line is holding. `ClientCore::struct_hit` and
/// `::charge_placed` are latches carrying the LAST of their kind, so this
/// resource — filled off `Feed`'s freshness bits — is what turns "latest"
/// into "live": the wall refreshes on every hit and fades like a toast,
/// the charge counts down from the fuse the wire named and clears at zero.
#[derive(Resource, Default)]
pub struct Readout {
    /// The wall's cell, hp pair, and seconds left on the surface.
    wall: Option<(u16, u16)>,
    wall_left: u16,
    wall_max: u16,
    wall_secs: f32,
    /// The charge's cell and seconds to detonation. Cleared at zero — the
    /// blast's own `EV_STRUCT_HIT` takes the surface back over.
    charge: Option<(u16, u16)>,
    charge_secs: f32,
    /// A clock that ran out, waiting [`FIZZLE_GRACE_S`] for its blast. No
    /// blast at it by then means the charge went out (a dud,
    /// `sim_core::charge::dud`) — the one way this side learns it.
    fizzle: Option<(u16, u16)>,
    fizzle_secs: f32,
}

/// How long a run-out clock waits for its blast before calling it a dud:
/// the fuse's last tick plus a round trip, with room.
pub const FIZZLE_GRACE_S: f32 = 2.0;

/// What a dud says: why nothing blew, and what to do about it.
pub const FIZZLE_LINE: &str = "THE CHARGE WENT OUT  ·  PICK IT UP AND PLANT IT AGAIN";

/// Did a blast land at the charge in build cell `(cx, cz)` — within a few
/// metres of the cell's middle, the room a charge on any of its edges takes?
pub fn blast_at(impacts: &[client_core::core::Impact], cx: u16, cz: u16) -> bool {
    let half = sim_core::build::BUILD_CELL_M * 0.5;
    let (mx, mz) = (
        cx as f32 * sim_core::build::BUILD_CELL_M + half,
        cz as f32 * sim_core::build::BUILD_CELL_M + half,
    );
    impacts.iter().any(|i| {
        let (x, z) = (
            i.qx as f32 * sim_core::movement::POS_XZ_Q,
            i.qz as f32 * sim_core::movement::POS_XZ_Q,
        );
        i.kind == sim_core::ranged::IMPACT_BLAST && (x - mx).powi(2) + (z - mz).powi(2) < 36.0
    })
}

/// The crosshair's four ticks. A frame with no crosshair reads as a
/// flythrough for the same reason `ART.md` §8 says one with no viewmodel
/// does, and it is the only thing on screen that says where a swing goes.
#[derive(Component)]
pub struct Crosshair;

/// The hitmarker: the crosshair's ticks, recoloured and pushed outward for
/// a quarter second when a swing lands. Carries the tick's index into
/// [`CROSSHAIR_TICKS`], which is the arm it is pushed along.
#[derive(Component)]
pub struct HitMark(pub u8);

/// The damage a hit did, up and right of the crosshair ([`hit_number`]).
#[derive(Component)]
pub struct HitNumber;

/// What [`hit_number`] is showing: seconds left, the number, the part.
#[derive(Default)]
pub struct HitShown {
    left: f32,
    damage: u16,
    part: Option<Part>,
}

/// The number a hit did, beside the crosshair: the marker says *that* it
/// landed, this says how hard. The frame's total (`Feed::damage`), so a
/// spread of pellets reads as the one blow it was, coloured by the best
/// part it reached as the marker is. Reads the feed; pops nothing.
pub fn hit_number(
    feed: Res<super::feed::Feed>,
    time: Res<Time>,
    mut shown: Local<HitShown>,
    mut q: Query<(&mut Text, &mut TextColor, &mut Visibility), With<HitNumber>>,
) {
    use std::fmt::Write;
    let fresh = feed.hits > 0 && feed.damage > 0;
    if fresh {
        shown.left = HIT_NUMBER_SECS;
        shown.part = feed.hit_part;
    } else {
        shown.left = (shown.left - time.delta_secs()).max(0.0);
    }
    for (mut text, mut colour, mut vis) in &mut q {
        let want = if shown.left > 0.0 {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        // Rewritten only when the number moves: a `String` built per frame
        // is an allocation per frame on the client's hot path.
        if fresh && (feed.damage != shown.damage || text.0.is_empty()) {
            text.0.clear();
            let _ = write!(text.0, "{}", feed.damage);
        }
        // Full for most of its life, fading over the last half.
        let alpha = (shown.left / HIT_NUMBER_SECS * 2.0).min(1.0);
        colour.0 = mark_colour(true, shown.part).with_alpha(alpha);
    }
    if fresh {
        shown.damage = feed.damage;
    }
}

/// The compass strip: the bearing, and your nearest map mark after it.
#[derive(Component)]
pub struct Compass;

/// The HUD's top-centre block — the compass, its marker row and the arc
/// banner. A page's strip sits where it does, so it steps aside while one
/// is up (`panels::hud_under_pages`), as Rust's compass does.
#[derive(Component)]
pub struct HudTop;

/// The hotbar's row. On the inventory page the belt row is the hotbar
/// (Rust's arrangement), so this one steps aside while it is up.
#[derive(Component)]
pub struct HotbarRow;

/// What the hand's aim draws: the crosshair, the prompt under it and the line
/// bottom left. None of it is up while a panel has the mouse.
#[derive(Component)]
pub struct HudHand;

/// The vitals, their chips and the notices over them.
#[derive(Component)]
pub struct HudVitals;

/// Rust's death marker on the compass (operator, 2026-10-15): your last
/// death, a skull riding the marker row over the bearing number at its
/// bearing, with how far. Shown from the respawn until the next death moves
/// it (`ClientCore::death_marker`); the placement is
/// `ui::death::compass_mark`'s.
#[derive(Component)]
pub struct DeathMark;

/// The skull's disc, dimmed while the death is behind you.
#[derive(Component)]
pub struct DeathMarkDisc;

/// How far the death is, beside the skull.
#[derive(Component)]
pub struct DeathMarkText;

// ---- the compass tape ---------------------------------------------------
//
// Rust's: a tape across the top centre, a tick every 5°, a number every 10°,
// the eight points lettered with a ▼ over each, the middle notched and both
// ends fading out. Spawned once as a pool of ticks that slide along under a
// still middle; a tick that slides off one end comes back on the other with
// the next bearing's words.

/// How far either side of the middle the tape reaches, px —
/// `ui::death::COMPASS_HALF_SPAN_DEG` of bearing, so a mark on the row
/// under it and the number over it agree.
const COMPASS_HALF_SPAN_PX: f32 = 230.0;
const COMPASS_PX_PER_DEG: f32 = COMPASS_HALF_SPAN_PX / crate::ui::death::COMPASS_HALF_SPAN_DEG;
/// A tick every this many degrees, and the pool that covers the span.
const COMPASS_TICK_DEG: i32 = 5;
const COMPASS_TICKS: usize =
    (2.0 * crate::ui::death::COMPASS_HALF_SPAN_DEG) as usize / COMPASS_TICK_DEG as usize + 3;
/// How many of the eight points can be on the tape at once.
const COMPASS_POINTS: usize = (2.0 * crate::ui::death::COMPASS_HALF_SPAN_DEG) as usize / 45 + 1;
/// Where a tick starts, where the words under it start, and how tall the
/// tape is.
const COMPASS_TICK_TOP: f32 = 4.0;
const COMPASS_LABEL_TOP: f32 = 12.0;
const COMPASS_TAPE_H: f32 = 32.0;
/// A tick's box, wide enough for `350` centred under it, and the ▼'s
/// widest row. Both are placed by their left edge, off the middle.
const COMPASS_TICK_BOX: f32 = 40.0;
const COMPASS_POINT_W: f32 = 9.0;
/// A tick on a tenth degree and one on a fifth, px tall.
const COMPASS_TICK_TALL: f32 = 7.0;
const COMPASS_TICK_SHORT: f32 = 4.0;
/// How far out, as a fraction of the half span, the tape starts to fade.
const COMPASS_FADE_FROM: f32 = 0.55;
/// The tape's ink: Rust's off-white, a touch translucent.
const COMPASS_INK: Color = Color::srgba(0.95, 0.94, 0.90, 0.92);

/// The marker row, under the tape: its top and a mark's size.
const COMPASS_MARK_TOP: f32 = COMPASS_TAPE_H + 2.0;
const COMPASS_MARK_PX: f32 = 16.0;
/// Where the compass and its marker row end, px off the top: what a banner
/// under the compass stands below.
pub const COMPASS_BOTTOM_PX: f32 = COMPASS_MARK_TOP + COMPASS_MARK_PX;
/// How far off the middle marks held at an end of the row may pile up, px:
/// clear of the lines top left and the achievement top right.
const COMPASS_PILE_PX: f32 = 380.0;
/// The skull's red, the death screen's pin.
use super::death::SKULL as DEATH_MARK_INK;

/// One tick of the tape's pool, and the two things it carries.
#[derive(Component)]
pub struct TapeTick(usize);
#[derive(Component)]
pub struct TapeTickMark(usize);
#[derive(Component)]
pub struct TapeLabel(usize);

/// One of the ▼s over the eight points.
#[derive(Component)]
pub struct TapePoint(usize);
#[derive(Component)]
pub struct TapePointInk(usize);

/// A map mark riding the marker row (Rust pins your marks to the compass):
/// its badge in the mark's colour and its three characters and distance.
/// Slots `0..PINS_MAX` are your own; the last is your team's nearest
/// (v157), in the team's green.
#[derive(Component)]
pub struct PinMark(usize);
/// The marker row's mark slots: your own, and the team's nearest.
const COMPASS_PINS: usize = crate::ui::map::PINS_MAX + 1;
#[derive(Component)]
pub struct PinMarkBadge(usize);
#[derive(Component)]
pub struct PinMarkText(usize);

/// An announced thing's pin (`sim_core::beacon`), for its slot, on the same
/// row: how far, and how long until it opens.
#[derive(Component)]
pub struct BeaconPin(usize);
#[derive(Component)]
pub struct BeaconPinIcon(usize);
#[derive(Component)]
pub struct BeaconPinText(usize);

/// The eight points' letters, by bearing.
fn point_name(bearing: i32) -> Option<&'static str> {
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let b = bearing.rem_euclid(360);
    (b % 45 == 0).then(|| POINTS[(b / 45) as usize])
}

/// What the tape writes under a tick: a letter on the eight points, the
/// bearing on every other tenth degree, nothing on the fives.
fn tape_label(bearing: i32) -> Option<String> {
    let b = bearing.rem_euclid(360);
    match point_name(b) {
        Some(p) => Some(p.to_string()),
        None if b % 10 == 0 => Some(b.to_string()),
        None => None,
    }
}

/// Where pool tick `k` sits for a body facing `facing_deg`: the bearing it
/// stands for, and its offset off the middle in degrees (negative is left).
/// The pool starts one tick short of the left end, so it always covers the
/// whole span whatever the heading.
fn tape_tick(facing_deg: f32, k: usize) -> (i32, f32) {
    let left = facing_deg - crate::ui::death::COMPASS_HALF_SPAN_DEG;
    let first = (left / COMPASS_TICK_DEG as f32).floor() as i32 * COMPASS_TICK_DEG;
    let bearing = first + k as i32 * COMPASS_TICK_DEG;
    (bearing, bearing as f32 - facing_deg)
}

/// The tape's alpha at `off_deg` off the middle: full through the middle,
/// gone at the ends.
fn tape_fade(off_deg: f32) -> f32 {
    let t = (off_deg.abs() / crate::ui::death::COMPASS_HALF_SPAN_DEG).min(1.0);
    let f = ((t - COMPASS_FADE_FROM) / (1.0 - COMPASS_FADE_FROM)).clamp(0.0, 1.0);
    1.0 - f * f * (3.0 - 2.0 * f)
}

/// The netcode readout under the build stamp: reconcile confirm rate and the
/// live smoothing offset.
///
/// **It exists because these numbers were computed and shown nowhere, and a
/// half-metre defect lived in them for the life of the code.**
/// `Predictor` has counted `confirmations` and `mispredictions` on every
/// snapshot since M0 and no surface ever read either; `error_magnitude()`'s
/// own doc says "HUD/diagnostics" and no HUD called it. The offset that put a
/// tree's trunk a foot to the side of the thing that stopped you
/// (`ClientCore::advance`) would have been one glance to spot, because the
/// number was right there and growing. Same justification as the build stamp
/// it sits under: its job is to be legible in a screenshot pasted into a bug
/// report, not to be part of the frame a player looks at.
#[derive(Component)]
pub struct NetLine;

/// The two top-left diagnostics — the build stamp and [`NetLine`] — as one set.
///
/// **They were in every frame this project has ever produced.** Both were
/// spawned unconditionally with no toggle and no run condition, so
/// `0.2.0-g<sha>` and `net 99.87% ok · 3 miss · err 0.04 m` sat in the corner
/// of every capture the visual judge scored, every screenshot the operator
/// posted, and every `.png` an F7 report attached. Their own doc comments say
/// the job is *"to be legible in a screenshot pasted into a bug report"* — and
/// that job moved when bug reports v0 landed: `render/report.rs` writes
/// `VERSION`/`GIT_SHA`/`PROTO_VER` and the netcode counters into the `.md` and
/// the `.json` beside the frame, so the document carries the build whether or
/// not the pixels do. What was left was the cost with none of the reason.
///
/// Hidden by default, F4 shows them. Same shape as `collider_debug`'s F3 and
/// for the same stated reason: making an invisible thing visible on a keypress
/// is the other half of "the operator boots the game and looks", and it asserts
/// nothing, so `CLAUDE.md`'s ban on a replacement pixel gate is untouched.
#[derive(Component)]
pub struct Diagnostic;

/// Are the top-left diagnostics up? Off by default and never persisted — the
/// whole defect this fixes is that they shipped in frames nobody chose to put
/// them in, and a toggle that survived a restart would do it again.
#[derive(Resource, Default)]
pub struct ShowDiagnostics(pub bool);

/// F4 toggles. F3 is the collider overlay, F7 files a report and F12 takes a
/// screenshot, so this is the next free one.
pub fn toggle_diagnostics(
    keys: Res<ButtonInput<KeyCode>>,
    mut show: ResMut<ShowDiagnostics>,
    mut q: Query<&mut Visibility, With<Diagnostic>>,
) {
    if !keys.just_pressed(KeyCode::F4) {
        return;
    }
    show.0 = !show.0;
    let want = if show.0 {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut v in &mut q {
        *v = want;
    }
}

/// The code lock's keypad, drawn — the root of [`pad_overlay`]'s small
/// panel. Spawned and despawned by the system itself, so it lives here in
/// the HUD (over the world, pointer-free) and not in `panels::` (which
/// would grab the pointer, the one thing a keypad must not do —
/// `crate::ui::keypad` has the argument).
#[derive(Component)]
pub struct PadRoot;

/// The bow's readout — the arrow it looses and how many the pack holds,
/// blank for any other hand. A gun's rounds are in its own belt cell, where
/// Rust draws them (`update`).
///
/// **Above the hotbar and right of centre**: the number belongs near the
/// hand it describes and away from the crosshair, because a count under the
/// reticle is read on every shot whether or not the player asked.
#[derive(Component)]
pub struct AmmoText;

pub fn setup(mut commands: Commands, server: Res<AssetServer>) {
    // Off the asset server rather than `icons::Icons`, which does not exist
    // yet on a join straight into a shard ([`Vital::icon_stem`]).
    let glyph = |stem: &str| -> Handle<Image> { server.load(format!("icons/{stem}.png")) };
    // The bow's readout, sitting one line above the hotbar and to the right
    // of it. Spawned empty and left that way by `update` for every hand
    // that is not a bow.
    commands.spawn((
        super::WorldEntity,
        AmmoText,
        Text::new(""),
        super::ui::font_bold(22.0),
        TextColor(Color::srgba(0.97, 0.95, 0.88, 0.95)),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(HOTBAR_BOTTOM_PX + HOTBAR_CELL_PX + 8.0),
            // Right of the six centred cells rather than over them: three
            // cells is half the strip, and the gap is the strip's own.
            left: Val::Percent(50.0),
            margin: UiRect::left(Val::Px(
                HOTBAR_CELL_PX * HOTBAR_SLOTS as f32 * 0.5 + HOTBAR_GAP_PX * 3.0 + 8.0,
            )),
            ..default()
        },
        Pickable::IGNORE,
    ));

    // The hotbar: six cells, bottom centre. Rust's belt: flat translucent
    // tiles with no edge, the hand's one blue, a condition bar up the left
    // side and the count bottom right.
    commands
        .spawn((
            super::WorldEntity,
            HotbarRow,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(HOTBAR_BOTTOM_PX),
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                column_gap: Val::Px(HOTBAR_GAP_PX),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|row| {
            for i in 0..HOTBAR_SLOTS {
                row.spawn((
                    Cell(i),
                    Node {
                        width: Val::Px(HOTBAR_CELL_PX),
                        height: Val::Px(HOTBAR_CELL_PX),
                        // The count sits bottom-right over the icon, which is
                        // the arrangement every inventory in the genre uses
                        // and the the one the reference `inventory` shows.
                        justify_content: JustifyContent::FlexEnd,
                        align_items: AlignItems::FlexEnd,
                        ..default()
                    },
                    BackgroundColor(SLOT_BG),
                ))
                .with_children(|cell| {
                    // The icon fills the cell and is spawned EMPTY: a handle
                    // is set by `fill_cells` when the slot has something in
                    // it. Absolute so the count can overlap it rather than
                    // being laid out beside it.
                    let inset = (HOTBAR_CELL_PX - HOTBAR_ICON_PX) * 0.5;
                    cell.spawn((
                        CellIcon(i),
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(inset + SLOT_COND_W * 0.5),
                            top: Val::Px(inset - 1.0),
                            width: Val::Px(HOTBAR_ICON_PX),
                            height: Val::Px(HOTBAR_ICON_PX),
                            ..default()
                        },
                        ImageNode {
                            image: Handle::default(),
                            // A colour picture (`icons.rs`), drawn as it is.
                            color: super::icons::PICTURE,
                            ..default()
                        },
                        Visibility::Hidden,
                        Pickable::IGNORE,
                    ));
                    // The slot's key, top left and dim — Rust's "show belt
                    // bar binds". A food slot's key EATS rather than selects
                    // (`ui::hold::eats_on_key`), so which key is which cell
                    // is now worth a glance.
                    cell.spawn((
                        SlotKey(i),
                        Text::new((i + 1).to_string()),
                        super::ui::font_bold(10.0),
                        TextColor(Color::srgba(0.97, 0.95, 0.88, 0.50)),
                        super::ui::TEXT_SHADOW,
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(SLOT_COND_W + 3.0),
                            top: Val::Px(1.0),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                    cell.spawn((
                        CellCount(i),
                        Text::new(""),
                        super::ui::font_bold(14.0),
                        TextColor(SLOT_COUNT),
                        // Over a colour picture, a count needs its shadow.
                        super::ui::TEXT_SHADOW,
                        Node {
                            position_type: PositionType::Absolute,
                            right: Val::Px(4.0),
                            bottom: Val::Px(1.0),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                    // The condition bar: up the cell's left edge, Rust's
                    // place for it, spawned hidden and shown by `update` for
                    // a worn tool only. Same three states as the inventory
                    // panel's pip, decided by the same numbers — the hotbar
                    // and the bag must never disagree about how worn the
                    // thing in your hand is.
                    cell.spawn((
                        CellPip(i),
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(0.0),
                            top: Val::Px(0.0),
                            bottom: Val::Px(0.0),
                            width: Val::Px(SLOT_COND_W),
                            ..default()
                        },
                        BackgroundColor(super::panels::PIP_TROUGH),
                        Visibility::Hidden,
                        Pickable::IGNORE,
                    ))
                    .with_children(|trough| {
                        trough.spawn((
                            CellPipFill(i),
                            Node {
                                position_type: PositionType::Absolute,
                                left: Val::Px(0.0),
                                right: Val::Px(0.0),
                                bottom: Val::Px(0.0),
                                height: Val::Percent(0.0),
                                ..default()
                            },
                            BackgroundColor(super::panels::PIP_FILL),
                            Pickable::IGNORE,
                        ));
                    });
                });
            }
        });

    // The vitals stack: right side, small, never centred — and **bars, not
    // text**. the reference `crafting.png` draws three filled bars with an icon
    // square each, bottom right; ours read `HP 100/100` in a column, which is
    // a debug readout wearing a HUD's position. A bar is also the only one of
    // the two that answers the question a player actually asks mid-fight,
    // which is "how much is left" and not "what integer is it".
    commands
        .spawn((
            super::WorldEntity,
            HudVitals,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(18.0),
                right: Val::Px(20.0),
                flex_direction: FlexDirection::Column,
                // Flush right, so a chip with a long sentence grows to the
                // left rather than pushing the bars off the edge.
                align_items: AlignItems::FlexEnd,
                row_gap: Val::Px(VITAL_ROW_GAP),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|stack| {
            // Rust's notices, over the vitals where Rust stacks them: what
            // just arrived (`ui::notices`), newest on top, then the craft
            // bar. Spawned once and hidden; `pickups` and `craft_bar` fill
            // them in place, so a gather costs no node.
            for i in 0..crate::ui::notices::NOTICE_ROWS {
                stack
                    .spawn((
                        NoticeRow(i),
                        notice_node(),
                        BackgroundColor(NOTICE_BG),
                        Pickable::IGNORE,
                    ))
                    .with_children(|row| {
                        // Hidden until `pickups` hands it a picture: a
                        // default handle draws Bevy's white placeholder.
                        row.spawn((
                            NoticeIcon(i),
                            notice_icon_node(),
                            ImageNode::default(),
                            Visibility::Hidden,
                            Pickable::IGNORE,
                        ));
                        row.spawn((
                            NoticeName(i),
                            Text::new(""),
                            super::ui::font_bold(12.0),
                            TextColor(NOTICE_TEXT),
                            Node {
                                flex_grow: 1.0,
                                ..default()
                            },
                            Pickable::IGNORE,
                        ));
                        row.spawn((
                            NoticeAmount(i),
                            Text::new(""),
                            super::ui::font_bold(12.0),
                            TextColor(NOTICE_AMOUNT),
                            Pickable::IGNORE,
                        ));
                    });
            }
            stack
                .spawn((
                    CraftBar,
                    notice_node(),
                    BackgroundColor(CRAFT_BAR_BG),
                    Pickable::IGNORE,
                ))
                .with_children(|bar| {
                    bar.spawn((
                        CraftBarFill,
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(0.0),
                            top: Val::Px(0.0),
                            width: Val::Percent(0.0),
                            height: Val::Percent(100.0),
                            ..default()
                        },
                        BackgroundColor(CRAFT_BAR_FILL),
                        Pickable::IGNORE,
                    ));
                    bar.spawn((
                        CraftBarIcon,
                        notice_icon_node(),
                        ImageNode::default(),
                        Visibility::Hidden,
                        Pickable::IGNORE,
                    ));
                    bar.spawn((
                        CraftBarName,
                        Text::new(""),
                        super::ui::font_bold(12.0),
                        TextColor(NOTICE_TEXT),
                        Node {
                            flex_grow: 1.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                    bar.spawn((
                        CraftBarEta,
                        Text::new(""),
                        super::ui::font_bold(12.0),
                        TextColor(NOTICE_TEXT),
                        Pickable::IGNORE,
                    ));
                });
            // The status chips (weather v0 and on): Rust's full-width rows
            // over the bars, `TOO HOT` on the left and `42°C` on the right,
            // hidden until there is something to say.
            for chip in ExposureChip::ALL {
                stack.spawn((
                    chip,
                    BackgroundColor(WET_CHIP),
                    Node {
                        min_width: Val::Px(VITAL_ROW_W),
                        height: Val::Px(VITAL_BAR_H + 2.0),
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::SpaceBetween,
                        column_gap: Val::Px(12.0),
                        padding: UiRect::horizontal(Val::Px(7.0)),
                        display: Display::None,
                        ..default()
                    },
                    Pickable::IGNORE,
                    children![
                        (
                            ChipLabel(chip),
                            Text::new(""),
                            super::ui::font_bold(13.0),
                            TextColor(Color::srgba(0.98, 0.95, 0.92, 0.95)),
                            SOFT_SHADOW,
                            Pickable::IGNORE,
                        ),
                        (
                            ChipValue(chip),
                            Text::new(""),
                            super::ui::font_bold(14.0),
                            TextColor(Color::srgba(0.98, 0.95, 0.92, 0.95)),
                            SOFT_SHADOW,
                            Pickable::IGNORE,
                        ),
                    ],
                ));
            }
            for v in [Vital::Hp, Vital::Water, Vital::Food] {
                stack
                    .spawn((
                        VitalRow(v),
                        Node {
                            flex_direction: FlexDirection::Row,
                            column_gap: Val::Px(2.0),
                            align_items: AlignItems::Center,
                            ..default()
                        },
                    ))
                    .with_children(|row| {
                        // The icon square, left of the bar.
                        //
                        // Pale on a faint square, as the reference draws its
                        // `+`, cup and fork: the bar carries the colour, the
                        // cell is a *label* for it, and an icon inked in the
                        // fill's own hue read as a fourth swatch.
                        row.spawn((
                            Node {
                                width: Val::Px(VITAL_ICON_PX),
                                height: Val::Px(VITAL_ICON_PX),
                                justify_content: JustifyContent::Center,
                                align_items: AlignItems::Center,
                                ..default()
                            },
                            BackgroundColor(VITAL_ICON_BG),
                            children![(
                                ImageNode::new(glyph(v.icon_stem())).with_color(VITAL_ICON_INK),
                                Node {
                                    width: Val::Px(VITAL_ICON_PX - 5.0),
                                    height: Val::Px(VITAL_ICON_PX - 5.0),
                                    ..default()
                                },
                                Pickable::IGNORE,
                            )],
                        ));
                        // The bar: a trough, the fill over it, and the number
                        // over both. Only the fill's width animates.
                        row.spawn((
                            Node {
                                width: Val::Px(VITAL_BAR_W),
                                height: Val::Px(VITAL_BAR_H),
                                align_items: AlignItems::Center,
                                ..default()
                            },
                            BackgroundColor(VITAL_TROUGH),
                            children![
                                // Behind the fill: where it was a moment
                                // ago, draining after it ([`vital_motion`]).
                                (
                                    VitalLag(v),
                                    Node {
                                        position_type: PositionType::Absolute,
                                        left: Val::Px(0.0),
                                        top: Val::Px(0.0),
                                        width: Val::Percent(0.0),
                                        height: Val::Percent(100.0),
                                        ..default()
                                    },
                                    BackgroundColor(VITAL_LAG),
                                ),
                                (
                                    VitalFill(v),
                                    Node {
                                        position_type: PositionType::Absolute,
                                        left: Val::Px(0.0),
                                        top: Val::Px(0.0),
                                        width: Val::Percent(0.0),
                                        height: Val::Percent(100.0),
                                        ..default()
                                    },
                                    BackgroundColor(v.fill()),
                                ),
                                (
                                    VitalNum(v),
                                    Node {
                                        margin: UiRect::left(Val::Px(7.0)),
                                        ..default()
                                    },
                                    Text::new(""),
                                    super::ui::font_bold(14.0),
                                    TextColor(v.ink()),
                                    SOFT_SHADOW,
                                ),
                            ],
                        ));
                    });
            }
        });

    // The build plan, bottom left. Only ever text: the piece it names is a
    // client-side latch, not sim state.
    //
    // `WorldEntity` like its two neighbours: leaving a shard is a state change
    // now, and a HUD line that outlived the world would be drawn over the
    // server list.
    commands.spawn((
        super::WorldEntity,
        HudHand,
        Plan,
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(20.0),
            left: Val::Px(22.0),
            // Wrapped short of the belt in the middle: the build line runs
            // under it on a small window.
            right: Val::Percent(50.0),
            margin: UiRect::right(Val::Px(
                HOTBAR_CELL_PX * HOTBAR_SLOTS as f32 * 0.5 + HOTBAR_GAP_PX * 3.0 + 12.0,
            )),
            ..default()
        },
        Text::new(""),
        super::ui::font_bold(14.0),
        TextColor(Color::srgba(0.86, 0.83, 0.76, 0.80)),
        super::ui::TEXT_SHADOW,
        Pickable::IGNORE,
    ));

    // The build stamp, top left — the one free corner (the compass owns top
    // centre, the hotbar bottom centre, the vitals bottom right, the plan
    // bottom left).
    //
    // **Static text, spawned once and never updated**, because the value is a
    // compile-time constant: there is no system for it and nothing per-frame
    // to pay. Dim and 11 px on purpose — its job is to be readable in a
    // screenshot somebody pastes into a bug report, not to be part of the
    // frame a player is looking at. `protocol::version::BUILD_ID` is the same
    // string the shard's boot line prints and the same one `ci/depot.py`
    // names an install directory with, so a report, a depot receipt and a
    // server log all say one thing.
    commands.spawn((
        super::WorldEntity,
        Diagnostic,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(10.0),
            left: Val::Px(12.0),
            ..default()
        },
        Text::new(protocol::version::BUILD_ID),
        super::ui::font(11.0),
        TextColor(Color::srgba(0.86, 0.83, 0.76, 0.45)),
        super::ui::TEXT_SHADOW,
        // Hidden until F4. See [`ShowDiagnostics`].
        Visibility::Hidden,
        Pickable::IGNORE,
    ));

    // The connection warning, top-left, hidden while the link is healthy.
    commands.spawn((
        super::WorldEntity,
        ConnWarn,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(40.0),
            left: Val::Px(12.0),
            ..default()
        },
        Text::new(""),
        super::ui::font(14.0),
        TextColor(Color::srgb(1.0, 0.72, 0.25)),
        super::ui::TEXT_SHADOW,
        Visibility::Hidden,
        Pickable::IGNORE,
    ));

    // The netcode readout, directly under the build stamp and dimmer still —
    // see [`NetLine`] for why it exists at all.
    commands.spawn((
        super::WorldEntity,
        NetLine,
        Diagnostic,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(24.0),
            left: Val::Px(12.0),
            ..default()
        },
        Text::new(""),
        super::ui::font(11.0),
        TextColor(Color::srgba(0.86, 0.83, 0.76, 0.35)),
        super::ui::TEXT_SHADOW,
        Visibility::Hidden,
        Pickable::IGNORE,
    ));

    // The crosshair: four ticks around a gap, never a dot. A dot vanishes
    // against light ground and a full cross hides the thing you are aiming
    // at; the reference uses ticks for both reasons.
    commands
        .spawn((
            super::WorldEntity,
            HudHand,
            Node {
                position_type: PositionType::Absolute,
                left: Val::Percent(CROSSHAIR_CENTRE_PCT),
                top: Val::Percent(CROSSHAIR_CENTRE_PCT),
                width: Val::Px(0.0),
                height: Val::Px(0.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|c| {
            for (i, &(_, _, w, h)) in CROSSHAIR_TICKS.iter().enumerate() {
                let (left, top) = tick_offset(i, 0.0);
                c.spawn((
                    Crosshair,
                    HitMark(i as u8),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(left),
                        top: Val::Px(top),
                        width: Val::Px(w),
                        height: Val::Px(h),
                        ..default()
                    },
                    BackgroundColor(CROSSHAIR),
                    Pickable::IGNORE,
                ));
            }
            // The damage number, up and right of the ticks, hidden until a
            // hit lands ([`hit_number`]).
            c.spawn((
                HitNumber,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(14.0),
                    top: Val::Px(-30.0),
                    ..default()
                },
                Text::new(""),
                super::ui::font(15.0),
                TextColor(CROSSHAIR_HIT),
                super::ui::TEXT_SHADOW,
                Visibility::Hidden,
                Pickable::IGNORE,
            ));
            // The hurt arc rides the same centred wrapper — it is measured from
            // the same point, so hanging it anywhere else would be two places
            // that have to agree about where the middle of the screen is.
            // Spawned once and moved, never respawned: a mark that appears and
            // disappears is a spawn on a fight's hot path.
            for (arc, i) in (0..HURT_ARCS).flat_map(|a| (0..HURT_ARC_MARKS).map(move |i| (a, i))) {
                c.spawn((
                    HurtMark(arc, i),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(-HURT_BLOCK_PX * 0.5),
                        top: Val::Px(-HURT_BLOCK_PX * 0.5),
                        width: Val::Px(HURT_BLOCK_PX),
                        height: Val::Px(HURT_BLOCK_PX),
                        ..default()
                    },
                    BackgroundColor(HURT_MARK_COLOR.with_alpha(0.0)),
                    Pickable::IGNORE,
                ));
            }
        });

    // The centre prompt sits just BELOW the crosshair rather than on it: text
    // over the aim point is text in the way of the thing it is describing.
    // The toasts go further down, over the hotbar.
    commands.spawn((
        super::WorldEntity,
        HudHand,
        PromptLine,
        Node {
            position_type: PositionType::Absolute,
            top: Val::Percent(PROMPT_TOP_PCT),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        },
        Text::new(""),
        super::ui::font_bold(PROMPT_FONT_PX),
        TextColor(Color::srgba(0.96, 0.94, 0.88, 0.92)),
        super::ui::TEXT_SHADOW,
        TextLayout::new_with_justify(Justify::Center),
        Pickable::IGNORE,
    ));
    // A crop's readout, a line under the prompt (farming v2).
    commands
        .spawn((
            super::WorldEntity,
            HudHand,
            PlantInfoLine,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Percent(PROMPT_TOP_PCT + 3.2),
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Text::new(""),
            super::ui::font(PROMPT_FONT_PX - 2.0),
            TextColor(Color::srgba(0.9, 0.9, 0.84, 0.88)),
            super::ui::TEXT_SHADOW,
            TextLayout::new_with_justify(Justify::Center),
            Pickable::IGNORE,
        ))
        .with_children(|c| {
            for k in 0..=sim_core::farm::GENE_SLOTS {
                c.spawn((
                    PlantInfoSpan(k),
                    TextSpan::new(""),
                    super::ui::font_bold(PROMPT_FONT_PX - 2.0),
                    TextColor(Color::srgba(0.9, 0.9, 0.84, 0.88)),
                ));
            }
        });
    // The announce stack. Absolutely positioned per row rather than a flex
    // column: every row then has a fixed home whether or not the ones above
    // it are live, so a line arriving does not shove the readout — a number
    // being watched must not move under the eye watching it.
    for row in 0..TOAST_LINES {
        commands.spawn((
            super::WorldEntity,
            ToastLine(row),
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(toast_row_bottom_px(row)),
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Text::new(""),
            super::ui::font(TOAST_FONT_PX),
            TextColor(Color::srgba(0.98, 0.82, 0.55, 0.0)),
            super::ui::TEXT_SHADOW,
            TextLayout::new_with_justify(Justify::Center),
            Pickable::IGNORE,
        ));
    }

    // The pinned readout, over the whole stack (cosmetics as the toast's:
    // same family, one step up the screen). Bold where the toast is not,
    // because it is a number being watched rather than a sentence being
    // noticed.
    commands.spawn((
        super::WorldEntity,
        ReadoutLine,
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(readout_bottom_px()),
            width: Val::Percent(100.0),
            justify_content: JustifyContent::Center,
            ..default()
        },
        Text::new(""),
        super::ui::font_bold(14.0),
        TextColor(Color::srgba(0.98, 0.82, 0.55, 0.0)),
        super::ui::TEXT_SHADOW,
        TextLayout::new_with_justify(Justify::Center),
        Pickable::IGNORE,
    ));

    // The compass tape, top centre (Rust's): a zero-width anchor at the
    // screen's middle that every tick is placed off by `compass`. Spawned
    // with the pool's ticks hidden; the first frame lays them out.
    commands
        .spawn((
            super::WorldEntity,
            Compass,
            HudTop,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(0.0),
                left: Val::Percent(50.0),
                width: Val::Px(0.0),
                height: Val::Px(COMPASS_TAPE_H),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|tape| {
            for k in 0..COMPASS_TICKS {
                tape.spawn((
                    TapeTick(k),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        top: Val::Px(0.0),
                        width: Val::Px(COMPASS_TICK_BOX),
                        height: Val::Px(COMPASS_TAPE_H),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    Visibility::Hidden,
                    Pickable::IGNORE,
                ))
                .with_children(|tick| {
                    tick.spawn((
                        TapeTickMark(k),
                        Node {
                            position_type: PositionType::Absolute,
                            top: Val::Px(COMPASS_TICK_TOP),
                            width: Val::Px(1.0),
                            height: Val::Px(4.0),
                            ..default()
                        },
                        BackgroundColor(COMPASS_INK),
                        Pickable::IGNORE,
                    ));
                    tick.spawn((
                        TapeLabel(k),
                        Node {
                            margin: UiRect::top(Val::Px(COMPASS_LABEL_TOP)),
                            ..default()
                        },
                        Text::new(""),
                        super::ui::font_bold(12.0),
                        TextColor(COMPASS_INK),
                        super::ui::TEXT_SHADOW,
                        TextLayout::new_with_justify(Justify::Center),
                        Pickable::IGNORE,
                    ));
                });
            }
            // The ▼s over the eight points: four rows of a shrinking bar.
            for p in 0..COMPASS_POINTS {
                tape.spawn((
                    TapePoint(p),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        top: Val::Px(COMPASS_TICK_TOP - 1.0),
                        width: Val::Px(COMPASS_POINT_W),
                        flex_direction: FlexDirection::Column,
                        align_items: AlignItems::Center,
                        ..default()
                    },
                    Visibility::Hidden,
                    Pickable::IGNORE,
                ))
                .with_children(|tri| {
                    for w in [COMPASS_POINT_W, 7.0, 5.0, 3.0, 1.0] {
                        tri.spawn((
                            TapePointInk(p),
                            Node {
                                width: Val::Px(w),
                                height: Val::Px(1.0),
                                flex_shrink: 0.0,
                                ..default()
                            },
                            BackgroundColor(COMPASS_INK),
                            Pickable::IGNORE,
                        ));
                    }
                });
            }
            // The middle: Rust's small dark notch with a light rim, over the
            // tick it stands on.
            tape.spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(-2.0),
                    top: Val::Px(1.0),
                    width: Val::Px(4.0),
                    height: Val::Px(10.0),
                    border: UiRect::all(Val::Px(1.0)),
                    ..default()
                },
                BackgroundColor(Color::srgba(0.05, 0.05, 0.05, 0.65)),
                BorderColor::all(Color::srgba(0.95, 0.94, 0.90, 0.85)),
                Pickable::IGNORE,
            ));
        });

    // The marker row under the tape, Rust's arrangement: marks ride a row at
    // their bearing. Your last death and your map marks; a zero-width anchor
    // at the screen's middle that each mark is placed off by `death_mark`
    // and `compass_pins`.
    commands
        .spawn((
            super::WorldEntity,
            HudTop,
            Node {
                position_type: PositionType::Absolute,
                top: Val::Px(COMPASS_MARK_TOP),
                left: Val::Percent(50.0),
                width: Val::Px(0.0),
                height: Val::Px(COMPASS_MARK_PX),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|row| {
            // Your marks, then one more: the nearest of your team's (v157).
            for i in 0..COMPASS_PINS {
                row.spawn((
                    PinMark(i),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        top: Val::Px(0.0),
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(4.0),
                        ..default()
                    },
                    Visibility::Hidden,
                    Pickable::IGNORE,
                ))
                .with_children(|mark| {
                    mark.spawn((
                        PinMarkBadge(i),
                        Node {
                            width: Val::Px(COMPASS_MARK_PX - 4.0),
                            height: Val::Px(COMPASS_MARK_PX - 4.0),
                            flex_shrink: 0.0,
                            border: UiRect::all(Val::Px(1.0)),
                            border_radius: BorderRadius::all(Val::Px(2.0)),
                            ..default()
                        },
                        BackgroundColor(Color::WHITE),
                        BorderColor::all(Color::srgba(0.0, 0.0, 0.0, 0.6)),
                        Pickable::IGNORE,
                    ));
                    mark.spawn((
                        PinMarkText(i),
                        Text::new(""),
                        super::ui::font_bold(12.0),
                        TextColor(Color::srgba(0.95, 0.93, 0.88, 0.9)),
                        super::ui::TEXT_SHADOW,
                        Pickable::IGNORE,
                    ));
                });
            }
            for i in 0..sim_core::limits::MAX_BEACONS {
                row.spawn((
                    BeaconPin(i),
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(0.0),
                        top: Val::Px(0.0),
                        flex_direction: FlexDirection::Row,
                        align_items: AlignItems::Center,
                        column_gap: Val::Px(4.0),
                        ..default()
                    },
                    Visibility::Hidden,
                    Pickable::IGNORE,
                ))
                .with_children(|mark| {
                    mark.spawn((
                        BeaconPinIcon(i),
                        ImageNode::new(glyph(crate::ui::beacon::icon(i).0)),
                        Node {
                            width: Val::Px(COMPASS_MARK_PX),
                            height: Val::Px(COMPASS_MARK_PX),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                    mark.spawn((
                        BeaconPinText(i),
                        Text::new(""),
                        TextLayout::new_with_no_wrap(),
                        super::ui::font_bold(12.0),
                        TextColor(Color::srgba(0.95, 0.93, 0.88, 0.9)),
                        super::ui::TEXT_SHADOW,
                        Pickable::IGNORE,
                    ));
                });
            }
            row.spawn((
                DeathMark,
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Px(0.0),
                    top: Val::Px(0.0),
                    flex_direction: FlexDirection::Row,
                    align_items: AlignItems::Center,
                    column_gap: Val::Px(4.0),
                    ..default()
                },
                Visibility::Hidden,
                Pickable::IGNORE,
            ))
            .with_children(|mark| {
                mark.spawn((
                    DeathMarkDisc,
                    Node {
                        width: Val::Px(COMPASS_MARK_PX),
                        height: Val::Px(COMPASS_MARK_PX),
                        flex_shrink: 0.0,
                        border: UiRect::all(Val::Px(1.0)),
                        border_radius: BorderRadius::MAX,
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        ..default()
                    },
                    BackgroundColor(DEATH_MARK_INK),
                    BorderColor::all(Color::srgba(1.0, 1.0, 1.0, 0.85)),
                    Pickable::IGNORE,
                ))
                .with_children(|disc| {
                    disc.spawn((
                        ImageNode::new(glyph("map_death")),
                        Node {
                            width: Val::Px(COMPASS_MARK_PX * 0.7),
                            height: Val::Px(COMPASS_MARK_PX * 0.7),
                            ..default()
                        },
                        Pickable::IGNORE,
                    ));
                });
                mark.spawn((
                    DeathMarkText,
                    Text::new(""),
                    super::ui::font_bold(12.0),
                    TextColor(Color::srgba(0.95, 0.93, 0.88, 0.9)),
                    super::ui::TEXT_SHADOW,
                    Pickable::IGNORE,
                ));
            });
        });

    // The viewmodel used to be spawned here, as two untextured `Cuboid`s
    // welded rigidly to the camera. It is `render::viewmodel` now — a textured
    // tool plus bob, sway and swing — because it stopped being a static prop
    // and became a thing with state, and `hud.rs` is the HUD.
}

/// Redraw from the core. Cheap enough per frame: six background colours and
/// one string.
#[allow(clippy::type_complexity)]
// Eight, and the eighth arrived with the aiming refusal: the vitals stack grew
// three queries of its own on `main` in the same window. Each is a distinct
// source this frame reads, which is the same justification `ghost::track`
// carries for its own count.
#[allow(clippy::too_many_arguments)]
pub fn update(
    net: NonSend<Net>,
    mut cells: Query<(&Cell, &mut BackgroundColor)>,
    mut icons: Query<(&CellIcon, &mut ImageNode, &mut Visibility)>,
    mut counts: Query<(&CellCount, &mut Text, &mut TextColor), (Without<Plan>, Without<VitalNum>)>,
    mut ammo: Query<
        &mut Text,
        (
            With<AmmoText>,
            Without<Plan>,
            Without<VitalNum>,
            Without<CellCount>,
        ),
    >,
    mut pips: Query<(&CellPip, &mut Visibility), Without<CellIcon>>,
    mut pip_fills: Query<
        (&CellPipFill, &mut Node),
        (Without<VitalFill>, Without<VitalRow>, Without<Cell>),
    >,
    art: Res<super::icons::Icons>,
    mut plan: Query<&mut Text, (With<Plan>, Without<VitalNum>)>,
    mut rows: Query<(&VitalRow, &mut Node), (Without<VitalFill>, Without<Cell>)>,
    mut nums: Query<(&VitalNum, &mut Text), Without<Plan>>,
    // `Option`, because a capture run does not register the menus at all.
    ui: Option<Res<super::panels::Ui>>,
    ghost: Option<Res<super::ghost::Ghost>>,
    binds: Res<super::binds::Binds>,
    sow: Option<Res<super::farm_ghost::PlantAimed>>,
    // The bandage being wrapped on (`ui::wrap`) and the clock it reads,
    // for the hand's line: one param, the system is at Bevy's sixteen.
    wrap: (Option<Res<super::verbs::Bite>>, Res<Time>),
) {
    let core = &net.session.core;

    // The magazine. `mag()` answers `(0, 0)` for a hand with no magazine
    // AND for one whose magazine was last stated for a different item, so
    // this needs no held-item test of its own — the staleness rule lives in
    // one place (`ClientCore::mag_item`) rather than being re-derived by
    // every reader. Drawn as Rust draws it: the rounds loaded, in the gun's
    // own belt cell where its count would be (below).
    let (loaded, ceiling) = core.mag();

    // The readout over the belt: the round a bow looses or a gun is loaded
    // with is a choice (`R`; on a gun, `R` on a full magazine), and the cell
    // has no room to name it.
    if let Ok(mut text) = ammo.single_mut() {
        let want = if ceiling != 0 {
            // A gun's count is in its cell; the line names what it fires.
            core.bow_round().map_or(String::new(), |round| {
                crate::ui::craft::item_label(&core.catalog, round).to_uppercase()
            })
        } else if let Some(round) = core.bow_round() {
            // A bow's readout is the arrow it looses and how many of it
            // the pack holds — `R` picks the next kind (Rust's ammo pick).
            let n: u32 = core
                .inv
                .iter()
                .filter(|s| s.count > 0 && s.item == round)
                .map(|s| u32::from(s.count))
                .sum();
            format!(
                "{} {n}",
                crate::ui::craft::item_label(&core.catalog, round).to_uppercase()
            )
        } else {
            String::new()
        };
        // Written only when it changed: `Text` is change-detected and the
        // hotbar counts beside it take the same care, because a string
        // rewritten every frame re-lays out the node every frame.
        if text.0 != want {
            text.0 = want;
        }
    }

    if let (Ok(mut text), Some(ui)) = (plan.single_mut(), ui.as_ref()) {
        use crate::ui::build::{material_label, row_for, shape_label, PLACE_MATERIAL, SHAPES};
        let shape = SHAPES[ui.shape.min(SHAPES.len() - 1)];
        let material = PLACE_MATERIAL;
        // Named only when the content actually has that piece — the wheel
        // draws a dead segment for a pair the shard did not bake, and the
        // HUD must not contradict it.
        // **The refusal is shown while AIMING, not after the press.** The
        // ghost has always known why it is red — `place::verdict` returns the
        // same sentence the server's refusal would carry — and until now that
        // string was only spoken by `ghost::place_key`, i.e. after the player
        // had already spent the click. A red box with no reason teaches
        // nothing; "TOO FAR" or "NO ROOM" beside it teaches the rule. The storey is
        // here because it is AIMED now (aimed level v0) — what the crosshair
        // resolved is what the click builds, and the readout is how a player
        // learns that looking at a wall's top means the storey above it.
        // A held deployable claims the line ahead of the build latch: the
        // hand decides what the mouse means (`ui::hold`), and its ghost has
        // a verdict to say while AIMING — the same grammar the build ghost
        // uses below, red reason and all, so a preview that has gone red
        // names the sim's own sentence before the click spends the item.
        //
        // **The line is the hand's, not the build latch's.** It used to read
        // the plan's line, wheel hint and all, whatever you held — a
        // mushroom, a torch, a gun — naming a wheel only the plan opens and
        // saying nothing about what the thing in your hand does. It now
        // follows `ui::hold::Click`: the plan builds, a deployable places,
        // and everything else gets `hold::hand_hint` (eat, read, repair, the
        // torch's light), or nothing for a hand that only swings.
        let held = core.inv[(net.sel as usize).min(core.inv.len().saturating_sub(1))];
        let click = crate::ui::hold::click_of(
            &core.catalog,
            &core.research,
            &core.deploy_defs,
            core.deploy_defs_have,
            held,
        );
        let out = if click == crate::ui::hold::Click::Deploy {
            let name = core
                .catalog
                .name(held.item as usize)
                .iter()
                .map(|b| (*b as char).to_ascii_uppercase())
                .collect::<String>();
            let why = match ghost.as_ref().map(|g| g.deploy_verdict) {
                Some(crate::ui::place::DeployVerdict::No(w)) if !w.is_empty() => w,
                _ => "",
            };
            // `R` turns only what stands freely; a door, a lock or an
            // insert goes where its doorway or box says. Kept while red,
            // when a turn is often what makes it fit.
            let def =
                crate::ui::structure::row_for_item(&core.deploy_defs, core.deploy_defs_have, held)
                    .map(|row| core.deploy_defs.defs[row as usize]);
            let turns = def.is_some_and(|d| {
                matches!(
                    d.placement,
                    sim_core::deploy::PLACE_GROUND
                        | sim_core::deploy::PLACE_FOUNDATION
                        | sim_core::deploy::PLACE_ANY
                )
            });
            let claimed = claimed(core.claim.1, def.map(|d| d.arch));
            match (why.is_empty(), turns) {
                (true, true) => {
                    format!("PLACE  {name}   (left click · [R] turn){claimed}")
                }
                (true, false) => format!("PLACE  {name}   (left click){claimed}"),
                (false, true) => format!("PLACE  {name}  — {}   ([R] turn)", why.to_uppercase()),
                (false, false) => format!("PLACE  {name}  — {}", why.to_uppercase()),
            }
        } else if click == crate::ui::hold::Click::Plant {
            // A seed says where its ghost stands: a bed, soft ground, or
            // why the ground would refuse it.
            crate::ui::hold::plant_hint(
                &core.catalog,
                &core.research,
                held,
                sow.as_ref().map_or_else(Default::default, |s| s.0),
            )
        } else if click != crate::ui::hold::Click::Build {
            // The flame the sim reads: a downed body has dropped its torch.
            let lit = net.light && !core.wounded && !core.dead;
            let (bite, time) = &wrap;
            let wrapping = bite
                .as_deref()
                .and_then(|b| b.wrap.left(time.elapsed_secs_f64()));
            match wrapping {
                Some(left) => format!(
                    "WRAPPING  {}  {left:.1} s   (switch away to stop)",
                    crate::ui::craft::item_label(&core.catalog, held.item).to_uppercase()
                ),
                None => crate::ui::hold::hand_hint(&core.catalog, &core.research, click, held, lit),
            }
        } else {
            match row_for(&core.piece_defs, shape, material) {
                Some(_) => {
                    let why = match ghost.as_ref().map(|g| g.verdict) {
                        Some(crate::ui::place::Verdict::No(w)) if !w.is_empty() => w,
                        _ => "",
                    };
                    let level =
                        sim_core::build::level_y(ghost.as_ref().map(|g| g.level).unwrap_or(0))
                            / sim_core::build::LEVEL_H_M;
                    // How far off its own ground the drawn floor stands
                    // (build plate v1's plate, or foundation height v0's
                    // request where nothing else decides) — said in metres,
                    // because a band is the sim's unit and half a metre is
                    // the player's. Silent at zero, which is the common
                    // case and the one that needs no reading.
                    let plate = ghost.as_ref().map(|g| g.plate).unwrap_or(0);
                    let height = if plate != 0 {
                        format!("  {:+.1} m", plate as f32 * sim_core::build::BUILD_BASE_Q_M)
                    } else {
                        String::new()
                    };
                    // The height keys are named on the shapes they mean
                    // something for: a foundation starting a plate. On a
                    // wall the nudge is sent and ignored, and a hint about
                    // it there would teach a key that does nothing.
                    let keys = if shape == sim_core::build::SHAPE_FOUNDATION_STEPS {
                        "(left click places · hold right mouse: shapes · [R]/[F] rotate · SHIFT+[R]/[F] height)"
                    } else if matches!(
                        shape,
                        sim_core::build::SHAPE_FOUNDATION | sim_core::build::SHAPE_TRI_FOUNDATION
                    ) {
                        "(left click places · hold right mouse: shapes · [R]/[F] height)"
                    } else if sim_core::circulation::is_riser(shape) {
                        "(left click places · hold right mouse: shapes · [R]/[F] rotate)"
                    } else {
                        "(left click places · hold right mouse: shapes)"
                    };
                    if why.is_empty() {
                        format!(
                            "BUILD  {} {}  L{}{}   {}{}",
                            material_label(material),
                            shape_label(shape),
                            level,
                            height,
                            keys,
                            claimed(core.claim.1, None)
                        )
                    } else {
                        format!(
                            "BUILD  {} {}  L{}{}  — {}",
                            material_label(material),
                            shape_label(shape),
                            level,
                            height,
                            why.to_uppercase()
                        )
                    }
                }
                None => "BUILD  -   (left click places · hold right mouse: shapes)".to_string(),
            }
        };
        // Written against the default keys; the player's own go in here.
        let out = binds.relabel(&out);
        if text.0 != out {
            text.0 = out;
        }
    }

    // The cells' contents. Separate loops from the selection highlight below
    // because they answer different questions and touch different components
    // — the highlight is `net.sel`, this is the inventory mirror.
    for (icon, mut img, mut vis) in icons.iter_mut() {
        let stack = core.inv.get(icon.0).copied().unwrap_or_default();
        // A blueprint shows the thing it teaches and a skinned item wears its
        // skin's tint, as their cells on the inventory page do — the belt and
        // the page disagreed about both.
        let shown = sim_core::research::blueprint_target(&core.research, stack)
            .map_or(stack, |t| sim_core::gather::ItemStack { item: t, ..stack });
        // A skin with a model of its own shows its own picture.
        let skinned = (stack.count > 0)
            .then(|| art.skin(stack.skin))
            .flatten()
            .map(|h| (h, Color::WHITE));
        let plain = || {
            let [tr, tg, tb] =
                crate::ui::skins::tint_of(&core.skins, stack.skin).unwrap_or([1.0, 1.0, 1.0]);
            crate::ui::icons::icon_stem(&core.catalog, shown)
                .and_then(|s| art.verb(s))
                .map(|h| (h, Color::srgb(tr, tg, tb)))
        };
        match skinned.or_else(plain) {
            Some((h, tint)) => {
                if img.color != tint {
                    img.color = tint;
                }
                if img.image != h {
                    img.image = h;
                }
                // Through `set_if_neq`: a bare write marks every cell
                // changed every frame, and visibility propagation re-walks it.
                vis.set_if_neq(Visibility::Inherited);
            }
            // Hidden rather than cleared: an `ImageNode` with a default handle
            // draws Bevy's white placeholder square, which is a filled cell
            // claiming to hold something.
            None => {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
    }
    for (slot, mut text, mut ink) in counts.iter_mut() {
        let stack = core.inv.get(slot.0).copied().unwrap_or_default();
        let held = slot.0 == net.sel as usize;
        // A count of 1 is not drawn: every cell would carry a "1" and the
        // digit stops meaning "how many" and starts being decoration. Rust
        // writes a stack `x3`, and the gun in your hand its rounds, bare.
        let want = if held && ceiling != 0 {
            let mut s = String::new();
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("{loaded}"));
            s
        } else if stack.count > 1 {
            let mut s = String::new();
            let _ = std::fmt::Write::write_fmt(&mut s, format_args!("x{}", stack.count));
            s
        } else {
            String::new()
        };
        if text.0 != want {
            text.0 = want;
        }
        let want_ink = if held { SLOT_COUNT_SEL } else { SLOT_COUNT };
        if ink.0 != want_ink {
            ink.0 = want_ink;
        }
    }

    // The durability pip. Two loops for one bar because the trough carries the
    // visibility and the fill carries the width, and Bevy will not hand one
    // system `&mut` on the same component twice.
    //
    // `pip_fraction` is the whole rule and it is not restated here: the
    // hotbar's job is to hand it the same two numbers the inventory panel
    // does, so the bar under the thing in your hand and the bar under the same
    // stack in the bag are one decision drawn twice.
    for (pip, mut vis) in pips.iter_mut() {
        let stack = core.inv.get(pip.0).copied().unwrap_or_default();
        let worn = stack.count > 0
            && crate::ui::slots::pip_fraction(
                stack.cond,
                core.catalog.cond_max(stack.item as usize),
            )
            .is_some();
        let want = if worn {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
    }
    for (fill, mut node) in pip_fills.iter_mut() {
        let stack = core.inv.get(fill.0).copied().unwrap_or_default();
        let frac =
            crate::ui::slots::pip_fraction(stack.cond, core.catalog.cond_max(stack.item as usize))
                .unwrap_or(0.0);
        // Up the cell's left edge, so the fraction is a height.
        let want = Val::Percent(frac * 100.0);
        if node.height != want {
            node.height = want;
        }
    }

    // **The slot in your hand is a blue tile**, Rust's own mark for it,
    // where ours was an amber hairline that a colour picture drowned. No
    // edge on any cell: the reference's belt is flat tiles. Written only on
    // a change: this runs every frame and a rewrite is a re-extract.
    for (cell, mut bg) in cells.iter_mut() {
        let selected = cell.0 == net.sel as usize;
        let want_bg = if selected { SLOT_SEL } else { SLOT_BG };
        if bg.0 != want_bg {
            *bg = BackgroundColor(want_bg);
        }
    }

    // The vitals: a row is hidden outright when its maximum is 0, the fill is
    // the fraction, and the number is the value. Same rule the string version
    // held — draw nothing rather than an empty bar for a player who cannot be
    // hurt — expressed as a `Display` instead of an absent line.
    for (row, mut node) in rows.iter_mut() {
        let (_, max) = row.0.read(core);
        let want = if max > 0 {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != want {
            node.display = want;
        }
    }
    for (num, mut text) in nums.iter_mut() {
        let (value, _) = num.0.read(core);
        let out = value.to_string();
        if text.0 != out {
            text.0 = out;
        }
    }
}

/// THE GATE's rules, said out loud (Rust's safe zone): a line on the way in
/// and out of the zone, a sentry locking on to you, and why a click with a
/// weapon in hand does nothing there (`input::gather` sends no swing).
#[allow(clippy::too_many_arguments)]
pub fn gate_watch(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    mouse: Res<ButtonInput<MouseButton>>,
    ui: Option<Res<super::panels::Ui>>,
    screen: Option<Res<State<super::Screen>>>,
    mut toast: ResMut<Toast>,
    mut sound: ResMut<super::audio::Sound>,
    mut was_in: Local<Option<bool>>,
    // Whether THE GATE's respawn point was ours last frame.
    mut knew: Local<Option<bool>>,
) {
    let core = &net.session.core;
    if core.dead {
        *was_in = None;
        *knew = None;
        return;
    }
    let known = core.gate_spawn_left().is_some();
    let [x, _, z] = core.eye_position();
    let in_town = sim_core::town::safe(&core.haven().town, x, z);
    match *was_in {
        Some(false) if in_town => {
            toast.say(if core.hostile_left() > 0 {
                "THE GATE - you are hostile, and the sentries will fire"
            } else {
                "THE GATE - safe zone: no weapons, no killing, no looting, no sleeping"
            });
            sound.play(crate::sound::mixer::Request::own(
                crate::sound::Cue::GateChime,
            ));
        }
        Some(true) if !in_town => {
            toast.say("you left THE GATE's safe zone");
            sound.play(crate::sound::mixer::Request::own(
                crate::sound::Cue::GateChime,
            ));
        }
        _ => {}
    }
    *was_in = Some(in_town);
    // Reaching the town once unlocks waking there, and nothing else says so
    // until a death screen offers it. A join hears of an old unlock a moment
    // late, which is the same edge, so only one made here is news.
    if *knew == Some(false) && known && in_town {
        toast.say("THE GATE knows you now - if you die, you can wake here");
    }
    *knew = Some(known);
    for &(gun, target) in feed.sentry_locks() {
        if target == core.player_id {
            toast.warn(if super::sentry::is_turret(gun) {
                "an auto turret has locked on to you"
            } else {
                "a sentry has locked on to you - you are hostile"
            });
        }
    }
    let in_world = screen.is_some_and(|s| *s.get() == super::Screen::InWorld);
    let panel_open = ui.is_some_and(|u| u.panel != super::panels::Panel::None);
    if in_world && !panel_open && mouse.just_pressed(MouseButton::Left) {
        if core.holstered() {
            toast.warn("you can't draw a weapon in a safe zone");
        } else if core.waterlogged() {
            toast.warn("you can't shoot while swimming");
        }
    }
}

/// What a vessel fact says (the water pass, `World::pour`): filled, and with
/// what, or poured out, and what the water reached.
pub fn vessel_line((poured, salt, doused, watered): (bool, bool, u16, u16)) -> String {
    if !poured {
        return if salt {
            "filled it with salt water — boil it at a fire to drink it".to_string()
        } else {
            "filled it with fresh water".to_string()
        };
    }
    let mut out = "poured it out".to_string();
    if doused > 0 {
        let s = if doused == 1 { "" } else { "s" };
        out.push_str(&format!(", put out {doused} fire{s}"));
    }
    if watered > 0 {
        let s = if watered == 1 { "" } else { "s" };
        if salt {
            out.push_str(&format!(" — the salt spoiled {watered} planter{s}"));
        } else {
            out.push_str(&format!(", watered {watered} planter{s}"));
        }
    }
    out
}

/// Drain the core's feedback rings into the toast, and count the timers down.
///
/// **Every one of these had zero readers before this slice.** The sim has
/// announced hits, refusals and gather toasts since M1; `ClientCore` decoded
/// them into bounded rings; the native client popped none of them, so a
/// refused craft, a refused placement and a landed hit were all silence.
///
/// A ring is drained to EMPTY each frame rather than one entry per frame:
/// they are small (`TOAST_RING`) and a backlog drip-fed at frame rate would
/// still be showing the first refusal after the tenth.
/// The surge toast's watch (`ui::arc::SurgeWatch`): a resource rather than a
/// `Local`, so every session starts it over ([`forget_surge`]) and a rejoin
/// whose arc is synced before the HUD's first frame is not heard as a surge.
#[derive(Resource, Default)]
pub struct Surge(pub crate::ui::arc::SurgeWatch);

/// A new session: no baseline, nothing armed.
pub fn forget_surge(mut surge: ResMut<Surge>) {
    surge.0 = Default::default();
}

#[allow(clippy::too_many_arguments)]
pub fn feedback(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    mut toast: ResMut<Toast>,
    hearth_view: Res<super::verbs::HearthView>,
    time: Res<Time>,
    ghost: Option<Res<super::ghost::Ghost>>,
    mut marks: Query<(&HitMark, &mut BackgroundColor, &mut Node)>,
    mut lines: Query<(&ToastLine, &mut Text, &mut TextColor)>,
    mut surge: ResMut<Surge>,
    gf: Option<Res<super::gunfeel::GunFeel>>,
    cams: Query<&Projection, With<super::rig::EyeCam>>,
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
) {
    let core = &net.session.core;
    // The sim refuses ground the world keeps for itself with the occupied
    // spot's code; the ghost aimed there knows which of the two it was.
    let reserved = ghost.as_ref().is_some_and(|g| {
        g.verdict == crate::ui::place::Verdict::No(crate::ui::place::RESERVED_LINE)
            || g.deploy_verdict
                == crate::ui::place::DeployVerdict::No(crate::ui::place::RESERVED_LINE)
    });

    // **Read, never popped.** `render::feed::drain` is the one caller of
    // `pop_*` in the client; this used to pop the rings itself, and the audio
    // systems popped the same ones — two correct halves that merged cleanly
    // and left the game silent. `feed.rs`'s header has the whole story.

    // Hits first: the marker is the only feedback with a deadline on it.
    if feed.hits > 0 {
        toast.hit(feed.hit_part, feed.hit_victims().last().copied());
    }
    // And whether it killed, which is the marker's widest shape. Read off
    // the same broadcast deaths the kill feed below says, after the hit so
    // the blow that killed is already the one on the crosshair.
    for victim in own_kills(feed.deaths(), core.player_id) {
        toast.kill(victim);
    }
    // And the same blow from the other end — every direction it came from,
    // not just the last one. `Feed::hurt_from` is a list precisely so that a
    // reader cannot mistake north for silence *or* two attackers for one:
    // an empty slice is the quiet frame, and each entry is already merged
    // by bearing, so a burst from one gun is one call here rather than four.
    for h in feed.hurt_from() {
        toast.hurt(h.from, h.damage);
    }
    // The crawl's two sentences (wounded v0). The standing readout is
    // `render/wounded.rs`'s; these are the moments either side of it.
    if let Some((ticks, chance_pm)) = feed.wounded {
        toast.warn(crate::ui::wounded::down_line(ticks, chance_pm));
    }
    if let Some((chance_pm, hp)) = feed.recovered {
        toast.say(crate::ui::wounded::up_line(chance_pm, hp));
    }

    // Refusals. Each store answers a different verb, and the reason codes are
    // integers by wall 3 — turning one into a sentence is the client's job
    // and `refusal_text` is where the whole mapping lives.
    for (which, code, item) in feed.refusals() {
        toast.warn(match which {
            super::feed::Refused::Craft => crate::ui::refusals::craft(code),
            super::feed::Refused::Build
                if reserved && code as u32 == sim_core::build::REFUSE_B_SPOT =>
            {
                crate::ui::place::RESERVED_LINE.to_string()
            }
            super::feed::Refused::Deploy
                if reserved && code as u32 == sim_core::deploy::REFUSE_D_SPOT =>
            {
                crate::ui::place::RESERVED_LINE.to_string()
            }
            super::feed::Refused::Build => crate::ui::refusals::build(code),
            super::feed::Refused::Deploy => crate::ui::refusals::deploy_after(code, net.farm_sent),
            super::feed::Refused::Research => crate::ui::refusals::research(code),
            super::feed::Refused::Vend => crate::ui::refusals::vend(code),
            super::feed::Refused::Swipe => crate::ui::refusals::swipe(code),
            super::feed::Refused::Consume => crate::ui::refusals::consume(code),
            // The one refusal whose sentence names the held item: "your
            // Torch cannot harvest this", or bare hands when nothing was.
            super::feed::Refused::Gather => {
                let held = if item == sim_core::gather::NO_ITEM {
                    "bare hands".to_string()
                } else {
                    format!("your {}", crate::ui::craft::item_label(&core.catalog, item))
                };
                crate::ui::refusals::gather(code, &held)
            }
            // The second, on the same terms: *a rock takes no magazine*,
            // *no ammunition left for your Revolver*. `NO_ITEM` is reachable
            // here where it is not on a gather — `REFUSE_RL_HAND` fires
            // from an empty hand — so the bare-hands phrase is not a
            // fallback but a real case.
            super::feed::Refused::Reload => {
                let held = if item == sim_core::gather::NO_ITEM {
                    "bare hands".to_string()
                } else {
                    format!("your {}", crate::ui::craft::item_label(&core.catalog, item))
                };
                crate::ui::refusals::reload(code, &held)
            }
            super::feed::Refused::Arc => crate::ui::refusals::arc(code),
        });
    }

    // A work changed (`ARC.md`): the whole island hears it, because what a
    // work gives it gives everybody.
    for &(index, what, by) in feed.work_events() {
        // The crown's hour is the title card's to say (`render/title_card.rs`).
        if crate::ui::arc::on_card(&core.arc, index, what) {
            continue;
        }
        let convoy = what as u32 == sim_core::works::WORK_EV_CONVOY;
        let who = (by != 0 && !convoy).then(|| crate::ui::names::shown(core, by));
        if let Some(line) = crate::ui::arc::feed_line(
            &core.arc,
            index,
            what,
            by,
            who.as_deref(),
            crate::ui::arc::aboard(core),
        ) {
            toast.say(line);
        }
    }
    // A supply plane, its crate down, its crate open (wire v159), the coffer
    // on the ziggurat: the whole island hears it.
    for &(slot, what) in feed.beacon_events() {
        let line = core.beacons[slot as usize]
            .as_ref()
            .and_then(|b| crate::ui::beacon::toast(slot, what, b, core.server_tick_est()));
        if let Some(line) = line {
            toast.say(line);
        }
    }
    // The fel tier climbed on a live work (`ui::arc::SurgeWatch`): the
    // Verdigris jumps outward. After the work's own line, so it sits on top.
    if surge.0.step(&core.arc, !feed.work_events().is_empty()) {
        toast.warn(crate::ui::arc::SURGE_LINE);
    }
    // A lock opened somewhere (`ARC.md` F7): heard across the island.
    for &(mech, by) in feed.mech_solves() {
        let name = core
            .lore
            .mechs
            .get(mech as usize)
            .filter(|m| m.known)
            .map_or("A LOCK", |m| m.name());
        let who = crate::ui::names::shown(core, by);
        toast.say(format!("{name} OPENED — {who} read the stones"));
    }
    // Another player healed us standing (wire v157): who. A downed body
    // helped up is told it got up instead (`Recovered`).
    for &(by, _item) in feed.healed_by() {
        toast.say(crate::ui::interact::healed_by_line(core, by));
    }
    // And the healer whom: their "used" line names only the item.
    for &(to, _item) in feed.heals_given() {
        toast.say(crate::ui::interact::healed_line(core, to));
    }
    // A teammate gave us a sleeping bag (wire v157): who. The bag itself
    // is on the death screen and the map already.
    for &by in feed.bags_given() {
        toast.say(crate::ui::team::bag_given_line(core, by));
    }

    // A blueprint learned — the research verbs' LANDED half, whose refused
    // half is the `Refused::Research` arm above. `Feed::learned` had no reader
    // at all until 2026-09-22, so a table research or a tree unlock that
    // worked was silent everywhere but the craft panel's LOCKED label going
    // away (which, for the tree, it also did not — `research::unlock` never
    // restated the mask).
    for &(recipe, _coin) in feed.learned() {
        let item = core
            .recipes
            .recipes
            .get(recipe as usize)
            .map_or(sim_core::gather::NO_ITEM, |d| d.output);
        toast.say(format!(
            "learned {}",
            crate::ui::craft::item_label(&core.catalog, item)
        ));
    }

    // The consume verbs' LANDED half (`NOW.md` §0eat). The refused half is in
    // the loop above and rides the queue, so the mixer's refusal cue answers
    // a dry shoreline for free. A ring since 2026-08-15: this read the
    // `last_eat` latch off `Feed::applied`, and two answers in one drain
    // window collapsed — a landed eat vanished under a refusal that arrived
    // in the same frame, which `KeyJ` + `KeyH` in one frame produces.
    //
    // Why say anything: a bandage that worked and a bandage that was refused
    // looked identical from the chair. The only evidence of the first was the
    // hp bar creeping for four seconds and the only evidence of the second was
    // nothing at all.
    for &(item, _slot) in feed.consumed() {
        // The slot was the sender's own claim and tells a player nothing
        // they did not just click, so only the item is named.
        let label = crate::ui::craft::item_label(&core.catalog, item);
        // "used", not "ate": the same verb spends a bandage, and a bandage is
        // what the session that found this was holding.
        //
        // `say`, not `warn`: by `Rank`'s own rule this is recoverable by
        // looking — the item left the pack and the meters moved — which puts
        // it beside the gather and craft lines rather than beside a refusal.
        toast.say(format!("used {label}"));
    }
    if feed.reloaded > 0 {
        // "loaded 6", not "reloaded": the number is what the player did
        // not know — a partial fill off a nearly empty pack takes fewer
        // rounds than the cylinder wanted, and the readout above the
        // hotbar states the result while this states the cost.
        //
        // `say`, not `warn`, by `Rank`'s rule: the rounds left the pack
        // and the readout moved, so it is recoverable by looking.
        toast.say(format!("loaded {}", feed.reloaded));
    }
    if feed.applied & client_core::core::APPLIED_DRANK != 0 {
        // `water restored << 16 | hp it cost`. The cost is the sea being salt
        // (`survival::drink`), and naming it is the difference between a
        // mechanic and a bug report — a body that drank its last points of
        // health away otherwise just dies. Nought is the fresh-water case and
        // says nothing about hp rather than saying `-0`.
        let water = core.last_drink >> 16;
        let cost = core.last_drink & 0xffff;
        toast.say(if let Some(v) = core.last_vessel {
            vessel_line(v)
        } else if cost > 0 {
            format!("drank: +{water} water, -{cost} hp")
        } else {
            format!("drank: +{water} water")
        });
    }
    // Knocks and grants (lock v1). A knock is broadcast, so this fires
    // for a door across the base as readily as the one in front of you —
    // that is the feature, not a leak: the news a defender needs is
    // exactly "somebody is at a door", and which door is on the event.
    for _ in feed.knocks() {
        toast.say("*knock knock*".to_string());
    }
    for &(cx, cz, level, loc, grant) in feed.auths() {
        // Whose list moved is the address's archetype: a hearth's crew or a
        // lock's memory (they share `EV_AUTH`, hearth crew v1). Read off the
        // mirror, which still holds the hearth after a leave.
        let at_hearth = core.deploys.entries().iter().any(|r| {
            (r.cx, r.cz, r.level, r.loc) == (cx, cz, level, loc)
                && (r.row as u16) < core.deploy_defs_have
                && core.deploy_defs.defs[r.row as usize].arch == sim_core::deploy::ARCH_HEARTH
        });
        toast.say(auth_line(grant, at_hearth).to_string());
    }
    // What the hearth is holding, after you feed it. `stock` is a latched
    // ROW TABLE rather than one value, so the same freshness rule applies —
    // and `stock_count` is how many of the rows are live, which is why the
    // slice is taken rather than the array walked whole. Only an ack that
    // grew the stock speaks: the crew vital's push re-sends the same rows
    // every ten seconds in your base, and the chip says those.
    if feed.applied & client_core::core::APPLIED_STOCK != 0 && core.stock_grew {
        let rows = &core.stock[..(core.stock_count as usize).min(core.stock.len())];
        // The panel says it better when it is up on this hearth.
        let shown = hearth_view.0 == Some(core.stock_addr);
        if let Some(line) = stock_line(rows, &core.catalog).filter(|_| !shown) {
            toast.say(line);
        }
    }

    // A charge going live, anywhere you can see. This is BROADCAST rather
    // than own-fact, and `APPLIED2_CHARGE`'s own doc says why that is the
    // point: "the charge you most need drawn is the one you did not plant."
    // Word 1, not word 0 — word 0 is full.
    if feed.applied2 & client_core::core::APPLIED2_CHARGE != 0 {
        let (_, _, _, _, _, fuse) = core.charge_placed;
        if let Some(line) = charge_line(fuse) {
            toast.warn(line);
        }
    }

    // The wall being broken used to toast here and moved to [`readout`]:
    // a toast is replaced by whatever speaks next, so mid-raid the one
    // number a raider was watching vanished under every gather — and the
    // toast never said WHERE, which is the half `struct_hit` carries that
    // nothing drew. The charge's announce stays: it is a one-shot warning,
    // which is what a toast is; the readout is its clock.

    // The kill feed. Every death on the shard reaches this ring, and until
    // now the only reader was the mixer (`render::audio`) — so a death was
    // AUDIBLE and invisible, which is the half of `NOW.md` §0x item 6 that
    // cost nothing to close because the fact was already drained and sitting
    // in `Feed`.
    //
    // **Our own death is skipped, and it is in this ring.** `ClientCore`
    // buffers `(victim, killer)` for every `EV_DEATH` unconditionally and
    // only *then* asks whether the victim was us, so the death SCREEN
    // (`core.dead` + the `own_death_*` fields, `ui::death`) and this line
    // are fed by the same event. Without the skip a player would be told
    // they died twice, once in a sentence written for someone watching.
    //
    // No cause here: the ring carries `(victim, killer)` and nothing else,
    // so the feed says who, and the screen — which does have the cause, the
    // weapon and the range — says how.
    for &(victim, killer) in feed.deaths() {
        // A roster id is an animal or a machine, named by its kind — never
        // the wire's tagged number.
        let name = |id: u32| match sim_core::mob::slot_of_id(id).map(sim_core::mob::kind_of) {
            _ if super::sentry::is_turret(id) => "an auto turret".to_string(),
            Some(sim_core::mob::MOB_SENTRY) => "THE GATE's sentry".to_string(),
            Some(sim_core::mob::MOB_HELI) => "the attack helicopter".to_string(),
            Some(sim_core::mob::MOB_WOLF) => "a wolf".to_string(),
            Some(sim_core::mob::MOB_STRAY) => "a stray".to_string(),
            Some(sim_core::mob::MOB_CARRIER) => "a carrier".to_string(),
            Some(sim_core::mob::MOB_LURCHER) => "a lurcher".to_string(),
            Some(sim_core::mob::MOB_WARDEN) => "the warden".to_string(),
            Some(_) => "a pig".to_string(),
            None => crate::ui::names::shown(core, id),
        };
        if let Some(line) = kill_line_for(victim, killer, core.player_id, name) {
            toast.say(line);
        }
    }

    // Gathers and finished crafts are not said here any more: they are
    // Rust's item notices over the vitals ([`pickups`]), with the picture
    // and the running total, and this lane keeps refusals, kills and spills.
    // Last, so it is the top row: `Toast` is a queue now and nothing is
    // discarded, but the newest line is the brightest and the one the eye
    // starts at, and of everything that can land in one frame this is the
    // one the player most needs. Gathering into a full pack used to print
    // nothing at all, so the only signal was a bag appearing underfoot; then
    // it printed one spill and swallowed the other, which is worse, because
    // a wrong sentence is read as the whole truth.
    //
    // `warn`, not `say`: the bag underfoot is the only other record of this,
    // so the line is the fact. The write order above no longer decides that
    // — `Rank` does — and this loop stays last for where it draws, not for
    // what survives.
    //
    // The amount is the wire's `dropped` (v102), so a partial spill says
    // how much of the stack hit the floor beside its `+N` notice.
    // "at your feet" is where `world.rs`'s `drain_spill` stands the bag up;
    // a merge into a bag already standing puts it within the same reach.
    for &(item, n) in feed.spills() {
        let label = crate::ui::craft::item_label(&core.catalog, item);
        toast.warn(spill_line(n, &label));
    }

    // ---- the timers -----------------------------------------------------
    // Every line runs its own clock and the expired ones are retired here,
    // AFTER this frame's says — a line that arrived and expired in the same
    // frame is not a thing, and a `dt` applied before the push would make
    // one.
    toast.tick(time.delta_secs());

    let hot = toast.hit_left > 0.0;
    let want = mark_colour(hot, toast.hit_part);
    // A gun in the hand spreads the ticks with its cone, Rust's crosshair;
    // a hit throws them out further on top.
    let fov = cams.single().ok().and_then(|p| match p {
        Projection::Perspective(p) => Some(p.fov),
        _ => None,
    });
    let spread = match (gf.as_deref(), fov, windows.single().ok()) {
        (Some(g), Some(fov), Some(w)) => super::gunfeel::spread_px(g.cone_cdeg, fov, w.height()),
        _ => 0.0,
    };
    let push = hit_push_px(toast.hit_left, toast.hit_part, toast.hit_kill) + spread;
    for (mark, mut bg, mut node) in marks.iter_mut() {
        if bg.0 != want {
            bg.0 = want;
        }
        // Written only when it moves: a still crosshair is most frames, and
        // a `Node` touched every frame is a relayout every frame.
        let (left, top) = tick_offset(mark.0 as usize, push);
        let (left, top) = (Val::Px(left), Val::Px(top));
        if node.left != left || node.top != top {
            node.left = left;
            node.top = top;
        }
    }

    for (row, mut text, mut color) in lines.iter_mut() {
        // Fade over the last second rather than vanishing, so a line that
        // ran out reads as spent and not as a flicker. Each row dims a step
        // further than the one above so the stack reads newest-first, and an
        // empty row is blanked rather than left holding stale news.
        let (want, extra, alpha) = match toast.row_parts(row.0) {
            Some((say, extra)) => (
                say.text(),
                extra,
                say.left().min(1.0) * toast_row_dim(row.0),
            ),
            None => ("", "", 0.0),
        };
        // Compared against the two halves rather than a composed `String`:
        // this runs every frame for every row and the equal case is the
        // common one, so building the answer to ask the question would be a
        // per-frame allocation on the client's hot path.
        let same = text.0.len() == want.len() + extra.len()
            && text.0.starts_with(want)
            && text.0.ends_with(extra);
        if !same {
            text.0.clear();
            text.0.push_str(want);
            text.0.push_str(extra);
        }
        color.0 = color.0.with_alpha(alpha);
    }
}

/// The pinned readout: the WHERE of the two latched signals (`NOW.md` §0x
/// item 6). Until this landed, `struct_hit` and `charge_placed` reached
/// the toast, which said WHAT honestly and dropped the address half on
/// the floor. This line persists instead: the wall's fraction refreshes
/// on every hit with the bearing and distance of the wall it names, and
/// the charge is a ticking CLOCK counted down client-side from the fuse
/// the wire carried — with the bearing a defender actually runs on, since
/// the charge most worth drawing is the one somebody else planted.
///
/// A second reader of `Feed`, which is the architecture doing its job
/// (`feed.rs`: a reader is a `Res<_>` and cannot consume anything — no
/// `pop_*` here, `tests/sound.rs` greps). The world-space anchors — a
/// number at the wall itself, a clock on the charge mesh — are still not
/// built; this is the HUD half, and `charge_deploy` stays unread until
/// the mesh half wants it.
pub fn readout(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    time: Res<Time>,
    mut ro: ResMut<Readout>,
    mut toast: ResMut<Toast>,
    mut lines: Query<(&mut Text, &mut TextColor), With<ReadoutLine>>,
) {
    let core = &net.session.core;
    // Latch on the freshness bits, never on the fields being non-zero —
    // they hold the LAST of their kind forever (`Feed::applied`'s doc).
    // This player's own blows only (wire v77): the island-wide
    // `APPLIED_STRUCT_HIT` is anyone's raid anywhere.
    if feed.applied2 & client_core::core::APPLIED2_OWN_STRUCT_HIT != 0 {
        let (cx, cz, level, loc, left, max) = core.own_struct_hit;
        // `max == 0` is the defs-not-arrived state and pins nothing: the
        // same honesty rule the toast held (`struct_hit_line`'s doc).
        if max > 0 {
            ro.wall = Some(cell_of(core, (cx, cz, level, loc)));
            ro.wall_left = left;
            ro.wall_max = max;
            ro.wall_secs = TOAST_SECS;
        }
    }
    if feed.applied2 & client_core::core::APPLIED2_CHARGE != 0 {
        let (cx, cz, level, loc, _, fuse) = core.charge_placed;
        if fuse > 0 {
            ro.charge = Some(cell_of(core, (cx, cz, level, loc)));
            ro.charge_secs = fuse as f32 / sim_core::limits::TICK_HZ as f32;
        }
    }

    // The clocks. Cosmetic fades and a countdown mirror, not a gate — the
    // detonation itself is the sim's, and arrives as its own events.
    let dt = time.delta_secs();
    ro.wall_secs = (ro.wall_secs - dt).max(0.0);
    if ro.wall_secs == 0.0 {
        ro.wall = None;
    }
    ro.charge_secs = (ro.charge_secs - dt).max(0.0);
    if ro.charge_secs == 0.0 {
        if let Some(at) = ro.charge.take() {
            ro.fizzle = Some(at);
            ro.fizzle_secs = FIZZLE_GRACE_S;
        }
    }
    // The blast cancels the wait; the wait running out without one is a dud.
    if let Some((cx, cz)) = ro.fizzle {
        if blast_at(feed.impacts(), cx, cz) {
            ro.fizzle = None;
        } else {
            ro.fizzle_secs = (ro.fizzle_secs - dt).max(0.0);
            if ro.fizzle_secs == 0.0 {
                ro.fizzle = None;
                toast.warn(FIZZLE_LINE);
            }
        }
    }

    let Ok((mut text, mut color)) = lines.single_mut() else {
        return;
    };
    let [px, _, pz] = core.predict.render_position();
    // The clock outranks the wall on the one line: it is rarer, it is
    // fatal, and it is bounded by its own fuse — the wall's timer keeps
    // running underneath and the fraction is back when the charge clears.
    let (want, alpha) = if let Some((cx, cz)) = ro.charge {
        (
            charge_readout(ro.charge_secs, &whereabouts(px, pz, cx, cz)),
            1.0,
        )
    } else if let Some((cx, cz)) = ro.wall {
        (
            struct_readout(ro.wall_left, ro.wall_max, &whereabouts(px, pz, cx, cz)),
            // The toast's own fade: full until the last second, then out.
            ro.wall_secs.min(1.0),
        )
    } else {
        (None, 0.0)
    };
    let want = want.unwrap_or_default();
    if text.0 != want {
        text.0 = want;
    }
    color.0 = color.0.with_alpha(alpha);
}

/// Keep [`NetLine`] current: the reconcile confirm rate and the live
/// smoothing offset.
///
/// Reads the predictor rather than any render-side mirror, because the whole
/// point is to show what the netcode itself believes. `mispredictions` is
/// printed as a rate rather than a count: a count grows forever and stops
/// being readable, while the rate is the number that says whether prediction
/// is working — measured at 100.00 % on a clean wire and 99.68 % at 10 %
/// packet loss (`server/tests/client_loop.rs`), so anything meaningfully
/// under that is a real signal and not noise.
///
/// `err` is the one that would have caught the accumulation bug: it belongs
/// at zero except for the moment after a correction.
/// **Sampled at 4 Hz, and the error is a PEAK rather than an instant.**
///
/// Two reasons, and they point the same way. `format!` allocates, and
/// `CLAUDE.md` holds the client to the sim thread's no-per-frame-allocation
/// discipline — a string built 60 to 144 times a second to be compared
/// against itself is exactly the shape that rule is about. And a number
/// redrawn every frame is unreadable anyway; the HUD already runs on a
/// 250 ms cadence (`DECISIONS.md`, client render cosmetics) for that reason.
///
/// The peak is what makes the slow cadence safe. A correction decays inside
/// ~200 ms, so an instantaneous sample at 4 Hz would usually catch a healthy
/// zero and print it right through the event worth seeing. Holding the
/// maximum since the last print means a transient cannot fall between two
/// samples — which matters, because the defect this row exists to expose is
/// exactly one that shows up as an offset the eye can see and the sample rate
/// cannot.
///
/// Beside the ping, the transport's own counters (`NOW.md` §0tx item 3):
/// loss on what this client sends (`up`: the only direction an endpoint can
/// detect; the shard's `net_lost_packets` is the other) and the bytes the
/// shard is sending, both smoothed over ~2 s by [`PathMeter`].
///
/// In front of all of it, the frame rate and the worst frame since the last
/// print ([`FrameMeter`]): what a graphics row costs, read with the row open.
pub fn net_line(
    net: NonSend<super::Net>,
    // Real time, not virtual: virtual clamps a frame at 250 ms, and the
    // worst-frame reading exists to show a hitch at its real length.
    time: Res<Time<Real>>,
    mut since: Local<f32>,
    mut peak: Local<f32>,
    mut meter: Local<PathMeter>,
    mut frames: Local<FrameMeter>,
    mut line: Query<&mut Text, With<NetLine>>,
) {
    // A new `Net` is a new session (`render::mod` removes it on the way
    // out): its counters start over, and so does the meter.
    if net.is_added() {
        meter.reset();
    }
    let p = &net.session.core.predict;
    *peak = peak.max(p.error_magnitude());
    let dt = time.delta_secs();
    frames.tick(dt);
    *since += dt;
    if *since < NET_LINE_PERIOD_S {
        return;
    }
    let path = meter.update(net.session.path_counts(), *since);
    let (fps, worst_ms) = frames.take(*since);
    *since = 0.0;
    let Ok(mut text) = line.single_mut() else {
        return;
    };
    let total = p.confirmations + p.mispredictions;
    if total == 0 {
        return;
    }
    let ping = net
        .session
        .rtt_ms()
        .map_or_else(|| "ping --".to_string(), |ms| format!("ping {ms:.0} ms"));
    let path = match (path.loss_pct, path.down_kbs) {
        (Some(loss), Some(down)) => format!("loss {loss:.1}% up · down {down:.0} kB/s"),
        _ => "loss --".to_string(),
    };
    // The second row is netcode v2's own gauges (`NOW.md` §0nc item 2): the
    // server's input-buffer depth and starved-tick repeats off the newest
    // snapshot, the playout delay and arrival jitter the client steers on,
    // the sub-quantum corrections, and snapshots the ring dropped.
    let core = &net.session.core;
    text.0 = format!(
        "{fps:.0} fps · worst {worst_ms:.1} ms · {ping} · {path} · net {:.2}% ok · {} miss · err {:.2} m\n\
         buf {} · rep {} · playout {:.1} t · jit {:.1} ms · minor {} · drop {}",
        100.0 * p.confirmations as f64 / total as f64,
        p.mispredictions,
        *peak,
        core.view.buffered_depth,
        core.view.repeat_count,
        core.playout_ticks(),
        core.jitter_ms,
        p.corrections_minor,
        net.session.datagrams_dropped(),
    );
    *peak = 0.0;
}

/// Rust's "connection problem" warning: an amber line top-left, up only
/// while the link is bad — no fresh snapshot for [`CONN_STALL_S`], upstream
/// loss at [`CONN_LOSSY_PCT`], or a round trip past [`CONN_SLOW_MS`]. Always
/// on screen when it applies, unlike the F4 diagnostics, because it is the
/// one net fact a player has to act on.
#[derive(Component)]
pub struct ConnWarn;

/// Seconds without a newly applied snapshot before [`conn_warn`] speaks: 45
/// ticks, far past any jitter buffer, so a healthy link never trips it.
pub const CONN_STALL_S: f32 = 1.5;
/// A round trip past this is called out too.
pub const CONN_SLOW_MS: f32 = 250.0;
/// Upstream loss (percent, [`PathMeter`]'s ~2 s smoothing) at which the line
/// speaks. A taste number: prediction measured 99.68 % confirmed at 10 %
/// loss (`server/tests/client_loop.rs`), so 5 % is a link worth naming well
/// before it is one the player can feel.
///
/// Read off [`crate::net::PathReading::settled_loss_pct`], so a window too
/// young to hold [`PathMeter::SETTLED_SENT`] packets says nothing — and at
/// that size one loss must stay under this line, or a single drop right
/// after connect would flash it.
pub const CONN_LOSSY_PCT: f32 = 5.0;
const _: () = assert!(100.0 / PathMeter::SETTLED_SENT < CONN_LOSSY_PCT);

/// What [`ConnWarn`] says, or `None` for a healthy link. A stall outranks
/// loss, which outranks ping: each is the likelier cause of the next.
pub fn conn_warning(stalled_s: f32, rtt_ms: Option<f32>, loss_pct: Option<f32>) -> Option<String> {
    if stalled_s >= CONN_STALL_S {
        return Some(format!(
            "CONNECTION PROBLEM  ·  no update for {stalled_s:.0} s"
        ));
    }
    if let Some(loss) = loss_pct.filter(|&l| l >= CONN_LOSSY_PCT) {
        return Some(format!("PACKET LOSS  ·  {loss:.0}%"));
    }
    match rtt_ms {
        Some(ms) if ms >= CONN_SLOW_MS => Some(format!("HIGH PING  ·  {ms:.0} ms")),
        _ => None,
    }
}

/// Keep [`ConnWarn`] current, at [`NET_LINE_PERIOD_S`]'s cadence.
pub fn conn_warn(
    net: NonSend<super::Net>,
    time: Res<Time>,
    mut seen: Local<(u64, f32, f32)>,
    mut meter: Local<PathMeter>,
    mut q: Query<(&mut Text, &mut Visibility), With<ConnWarn>>,
) {
    if net.is_added() {
        meter.reset();
    }
    let (applied, stalled, since) = &mut *seen;
    let dt = time.delta_secs();
    let now = net.session.core.snapshots_applied;
    if now != *applied {
        *applied = now;
        *stalled = 0.0;
    } else {
        *stalled += dt;
    }
    *since += dt;
    if *since < NET_LINE_PERIOD_S {
        return;
    }
    // Its own meter rather than `net_line`'s: both see the same counters on
    // the same frames, and one more 4 Hz `stats()` is cheaper than a
    // resource to share a reading through.
    let loss = meter
        .update(net.session.path_counts(), *since)
        .settled_loss_pct();
    *since = 0.0;
    let want = if net.session.live() {
        conn_warning(*stalled, net.session.rtt_ms(), loss)
    } else {
        None
    };
    for (mut text, mut vis) in &mut q {
        match &want {
            Some(line) => {
                if text.0 != *line {
                    text.0.clone_from(line);
                }
                vis.set_if_neq(Visibility::Inherited);
            }
            None => {
                vis.set_if_neq(Visibility::Hidden);
            }
        }
    }
}

/// A belt cell's key label. Follows the player's binds (`slot_keys`).
#[derive(Component)]
pub struct SlotKey(usize);

/// Redraw the belt's key labels when the binds change. Run in every world
/// state; it does nothing on a frame the binds did not move.
pub fn slot_keys(
    binds: Res<super::binds::Binds>,
    mut labels: Query<(&SlotKey, &mut Text)>,
    added: Query<(), Added<SlotKey>>,
) {
    if !binds.is_changed() && added.is_empty() {
        return;
    }
    for (slot, mut text) in labels.iter_mut() {
        let Some(a) = super::binds::HOTBAR.get(slot.0) else {
            continue;
        };
        let want = match binds.key(*a) {
            "UNBOUND" => "",
            k => k,
        };
        if text.0 != want {
            text.0 = want.to_string();
        }
    }
}

/// How often [`net_line`] rebuilds its string. The HUD's own cadence
/// (`DECISIONS.md`, client render cosmetics: "HUD 250 ms").
const NET_LINE_PERIOD_S: f32 = 0.25;

/// Frames since [`net_line`]'s last print, and the slowest of them.
///
/// The worst frame rather than an average beside the rate, because a hitch
/// is what a player feels and a 250 ms mean hides it. The only reader of
/// native frame cost in the client (`NOW.md` §0u item 2).
#[derive(Default)]
pub struct FrameMeter {
    frames: u32,
    worst_s: f32,
}

impl FrameMeter {
    fn tick(&mut self, dt: f32) {
        self.frames += 1;
        self.worst_s = self.worst_s.max(dt);
    }

    /// Frames per second over `window_s` and the worst frame in
    /// milliseconds, then empty for the next window.
    fn take(&mut self, window_s: f32) -> (f32, f32) {
        let fps = self.frames as f32 / window_s.max(f32::EPSILON);
        let worst_ms = self.worst_s * 1000.0;
        *self = Self::default();
        (fps, worst_ms)
    }
}

/// The centre prompt.
// Each source is a distinct input: the two picks, the swing, the near
// structure, the pad and the text node — plus the give key's pick and the
// clock its hold runs on, and what says whether the pointer is captured.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn prompt(
    // The catalog arrived with `Verb::Take` (ground items v0): a loose
    // stack's prompt names the item, and the name lives here.
    net: NonSend<super::Net>,
    aimed: Res<Aimed>,
    swung: Res<super::verbs::Swung>,
    in_weak: Res<super::verbs::InWeak>,
    near: Res<super::verbs::Near>,
    pad: Res<super::verbs::Pad>,
    give: Res<super::verbs::Give>,
    time: Res<Time>,
    mut prompts: Query<&mut Text, With<PromptLine>>,
    binds: Res<super::binds::Binds>,
    cursor: Query<&CursorOptions, With<PrimaryWindow>>,
    (mouse, motion): (Res<ButtonInput<MouseButton>>, Res<AccumulatedMouseMotion>),
    (ui, look, screen, chat): (
        Option<Res<super::panels::Ui>>,
        Res<super::input::Look>,
        Res<State<super::Screen>>,
        Option<Res<super::chat::Chat>>,
    ),
    mut dragged: Local<bool>,
) {
    let core = &net.session.core;
    let free = *screen.get() == super::Screen::InWorld
        && ui.is_none_or(|u| u.panel == super::panels::Panel::None)
        && !chat.is_some_and(|c| c.open())
        && !core.spectating()
        && !core.dead
        && !look.frozen;
    *dragged |= free
        && motion.delta != Vec2::ZERO
        && (mouse.pressed(MouseButton::Left) || mouse.pressed(MouseButton::Right));
    let locked = cursor
        .single()
        .is_ok_and(|c| c.grab_mode == CursorGrabMode::Locked);
    let look_line = crate::ui::pointer::capture_line(free, locked, super::web::in_post(), *dragged);
    if let Ok(mut text) = prompts.single_mut() {
        // `E` outranks the swing, and the swing is drawn only where `E` is
        // silent. That ordering is the browser's and it is not arbitrary: a
        // box standing against a tree is both openable and choppable, and a
        // player who pressed `E` on a prompt that named a swing would spend
        // the wrong verb. One prompt, and the key it names is the key that
        // acts on it.
        // The keypad outranks both, and for the ordering's own reason
        // turned up a level: while four digits are being typed, `E` and
        // the swing are not what the keys mean, so a prompt naming them
        // would name the wrong verb (lock v1, `crate::ui::keypad`). The
        // pad itself is [`pad_overlay`]'s panel now, so this line goes
        // quiet rather than saying the same thing twice.
        // The side line is last: it names no key, so anything that does
        // outranks it.
        let want = if pad.0.is_open() {
            String::new()
        } else if let Some(line) = look_line {
            line.to_string()
        } else if aimed.0.verb == crate::ui::interact::Verb::Assist
            && net.session.core.assist.0 == net.session.core.player_id
            && net.session.core.assist.1 == aimed.0.handle
            && net.session.core.assist.2 > 0
        {
            let remaining =
                sim_core::assist::ASSIST_TICKS.saturating_sub(net.session.core.assist.2);
            format!(
                "HELPING UP · {:.1} s · HOLD [E] · STAY STILL",
                remaining as f32 / sim_core::limits::TICK_HZ as f32
            )
        } else if let Some(slot) = net
            .session
            .core
            .held_revive_slot()
            .filter(|_| aimed.0.verb == crate::ui::interact::Verb::Assist)
        {
            let item = net.session.core.inv[slot as usize].item;
            format!(
                "[E] INJECT {}",
                crate::ui::craft::item_label(&net.session.core.catalog, item).to_uppercase()
            )
        } else if aimed.0.verb == crate::ui::interact::Verb::Heal {
            // The one `E` line that names a person, so it is composed here
            // where the names are (`ui::names`), as the give key's is.
            let core = &net.session.core;
            let who = crate::ui::names::shown(core, aimed.0.handle);
            crate::ui::interact::heal_prompt(&core.catalog, aimed.0.item, &who)
        } else {
            match aimed.0.prompt(&net.session.core.catalog) {
                // A kiosk names its stall, so six counters are six shops
                // before any panel opens.
                s if aimed.0.verb == crate::ui::interact::Verb::Trade => {
                    let name = net.session.core.vendor_name(aimed.0.handle as usize);
                    match core::str::from_utf8(name) {
                        Ok(n) if !n.is_empty() => format!("{s}  ·  {n}"),
                        _ => s,
                    }
                }
                // And a terminal its work, which its panel is headed by.
                s if aimed.0.verb == crate::ui::interact::Verb::Work => {
                    let mut works = net.session.core.arc.known();
                    works
                        .find(|(k, w)| *k == aimed.0.handle as usize && !w.name().is_empty())
                        .map_or(s, |(_, w)| format!("[E] {}", w.name()))
                }
                s if !s.is_empty() => s,
                _ => match swing_prompt_weak(&swung.0, in_weak.0) {
                    s if !s.is_empty() => s,
                    _ if near.1 => crate::ui::structure::SEAL_LINE.to_string(),
                    _ => side_line(&near.0),
                },
            }
        };
        // The give key names its own line (`B`, `verbs::Give`): beside an
        // `E` prompt when there is one, over the swing and side lines when
        // there is not, and alone while the hold runs — the countdown is
        // the one thing the player is watching then.
        let quiet = pad.0.is_open() || look_line.is_some();
        let want = match give.pick.filter(|_| !quiet) {
            Some(p) => {
                let core = &net.session.core;
                let who = crate::ui::names::shown(core, p.target);
                let left = give.hold.left(time.elapsed_secs_f64());
                let line = crate::ui::interact::give_prompt(&p, &core.catalog, &who, left);
                if left.is_none() && !aimed.0.is_none() {
                    format!("{want}  ·  {line}")
                } else {
                    line
                }
            }
            None => want,
        };
        // The invite key names its own line (`N`, wire v108), after the rest.
        let want = match give
            .invite
            .filter(|_| !quiet && give.hold.left(0.0).is_none())
        {
            Some(target) => {
                let who = crate::ui::names::shown(&net.session.core, target);
                let line = crate::ui::team::invite_prompt(&who);
                if want.is_empty() {
                    line
                } else {
                    format!("{want}  ·  {line}")
                }
            }
            None => want,
        };
        // Every line above names the default keys; the player's own go in
        // here, once, rather than at each of the places that build one.
        let want = binds.relabel(&want);
        if text.0 != want {
            text.0 = want;
        }
    }
}

/// Slide the compass tape under its still middle: each pool tick takes the
/// bearing it now stands for, its words when that moved, and its fade
/// toward the ends; the ▼s ride the eight points in view.
///
/// The heading is [`crate::look::bearing_deg`], the map's own, so the tape
/// and the map's arrow are one fact drawn twice and not two samples a frame
/// apart.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn compass(
    look: Res<super::input::Look>,
    mut shown: Local<[Option<i32>; COMPASS_TICKS]>,
    fresh: Query<(), Added<TapeLabel>>,
    mut ticks: Query<(&TapeTick, &mut Node, &mut Visibility)>,
    mut marks: Query<(&TapeTickMark, &mut Node, &mut BackgroundColor), Without<TapeTick>>,
    mut labels: Query<(&TapeLabel, &mut Text, &mut TextFont, &mut TextColor)>,
    mut points: Query<
        (&TapePoint, &mut Node, &mut Visibility),
        (Without<TapeTick>, Without<TapeTickMark>),
    >,
    mut inks: Query<(&TapePointInk, &mut BackgroundColor), Without<TapeTickMark>>,
) {
    let span = crate::ui::death::COMPASS_HALF_SPAN_DEG;
    let facing = crate::look::bearing_deg(look.yaw);
    // A HUD rebuilt for the next session starts with empty words.
    if !fresh.is_empty() {
        *shown = [None; COMPASS_TICKS];
    }
    let mut at = [(0i32, 0.0f32); COMPASS_TICKS];
    for (k, a) in at.iter_mut().enumerate() {
        *a = tape_tick(facing, k);
    }
    let tick = |k: usize| at[k.min(COMPASS_TICKS - 1)];

    for (t, mut node, mut vis) in &mut ticks {
        let (_, off) = tick(t.0);
        let on = off.abs() <= span;
        let want = if on {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        let left = Val::Px(off * COMPASS_PX_PER_DEG - COMPASS_TICK_BOX * 0.5);
        if on && node.left != left {
            node.left = left;
        }
    }
    for (m, mut node, mut bg) in &mut marks {
        let (b, off) = tick(m.0);
        let b = b.rem_euclid(360);
        let tall = b % 10 == 0;
        let h = if tall {
            COMPASS_TICK_TALL
        } else {
            COMPASS_TICK_SHORT
        };
        let w = if tall { 2.0 } else { 1.0 };
        // A point wears its ▼ instead of a tick.
        let alpha = if point_name(b).is_some() {
            0.0
        } else {
            tape_fade(off) * if tall { 1.0 } else { 0.7 }
        };
        let (top, left) = (
            Val::Px(COMPASS_TICK_TOP + (COMPASS_TICK_TALL - h) * 0.5),
            Val::Px((COMPASS_TICK_BOX - w) * 0.5),
        );
        if node.height != Val::Px(h) || node.left != left {
            node.height = Val::Px(h);
            node.width = Val::Px(w);
            node.top = top;
            node.left = left;
        }
        let ink = COMPASS_INK.with_alpha(COMPASS_INK.alpha() * alpha);
        if bg.0 != ink {
            bg.0 = ink;
        }
    }
    for (l, mut text, mut font, mut colour) in &mut labels {
        let k = l.0.min(COMPASS_TICKS - 1);
        let (b, off) = at[k];
        if shown[k] != Some(b) {
            shown[k] = Some(b);
            text.0 = tape_label(b).unwrap_or_default();
            // The four winds largest, the four between them next, numbers
            // smallest — Rust's `N` stands over its neighbours.
            let size = match point_name(b) {
                Some(_) if b.rem_euclid(90) == 0 => 17.0,
                Some(_) => 14.0,
                None => 12.0,
            };
            if font.font_size != size {
                font.font_size = size;
            }
        }
        let ink = COMPASS_INK.with_alpha(COMPASS_INK.alpha() * tape_fade(off));
        if colour.0 != ink {
            colour.0 = ink;
        }
    }

    // The eight points in view, left to right.
    let first = ((facing - span) / 45.0).ceil() as i32 * 45;
    let mut point_at = [None; COMPASS_POINTS];
    for (p, slot) in point_at.iter_mut().enumerate() {
        let off = (first + 45 * p as i32) as f32 - facing;
        if off.abs() <= span {
            *slot = Some(off);
        }
    }
    for (p, mut node, mut vis) in &mut points {
        let at = point_at[p.0.min(COMPASS_POINTS - 1)];
        let want = if at.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        if let Some(off) = at {
            let left = Val::Px(off * COMPASS_PX_PER_DEG - COMPASS_POINT_W * 0.5);
            if node.left != left {
                node.left = left;
            }
        }
    }
    for (p, mut bg) in &mut inks {
        let alpha = point_at[p.0.min(COMPASS_POINTS - 1)].map_or(0.0, tape_fade);
        let ink = COMPASS_INK.with_alpha(COMPASS_INK.alpha() * alpha);
        if bg.0 != ink {
            bg.0 = ink;
        }
    }
}

/// Your map marks on the compass's marker row, the way the reference pins
/// them: the mark's colour at its bearing, its label's three characters (or
/// its number) and how far. Dimmed and held at the nearer end while it is
/// behind you, as the death marker is. After them, the nearest of your
/// team's marks (v157), in the team's green, with its label's three
/// characters or the mate's initial.
#[allow(clippy::type_complexity)]
pub fn compass_pins(
    net: NonSend<super::Net>,
    look: Res<super::input::Look>,
    pins: Option<Res<super::map::MapPins>>,
    mut marks: Query<(&PinMark, &mut Node, &mut Visibility)>,
    mut badges: Query<(&PinMarkBadge, &mut BackgroundColor)>,
    mut texts: Query<(&PinMarkText, &mut Text, &mut TextColor)>,
) {
    let core = &net.session.core;
    let [x, _, z] = core.predict.render_position();
    let facing = crate::look::bearing_deg(look.yaw);
    let pins = pins.as_ref().map(|p| &p.0);
    let team = crate::ui::map::TeamPins::gather(core.team_pins(), core.player_id)
        .nearest(x, z)
        .map(|(p, _)| p);
    // The mark in slot `i`: where it rides, how it looks, and whose — 0 for
    // your own.
    let mark = |i: usize| {
        if i == crate::ui::map::PINS_MAX {
            let p = team?;
            return Some((
                crate::ui::death::compass_mark(facing, (x, z), p.at),
                p.style,
                p.owner,
            ));
        }
        let p = pins?;
        let &to = p.marks().get(i)?;
        Some((
            crate::ui::death::compass_mark(facing, (x, z), to),
            p.style(i),
            0,
        ))
    };
    for (pin, mut node, mut vis) in &mut marks {
        let m = mark(pin.0);
        let want = if m.is_some() && !core.dead {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        };
        if *vis != want {
            *vis = want;
        }
        if let Some((m, _, _)) = m {
            let left = Val::Px(m.across * COMPASS_HALF_SPAN_PX - COMPASS_MARK_PX * 0.5);
            if node.left != left {
                node.left = left;
            }
        }
    }
    for (pin, mut bg) in &mut badges {
        let Some((m, style, owner)) = mark(pin.0) else {
            continue;
        };
        let alpha = if m.off_row { 0.45 } else { 1.0 };
        let want = if owner != 0 {
            super::team::MATE_INK.with_alpha(alpha)
        } else {
            let [r, g, b] = style.rgb();
            Color::srgba_u8(r, g, b, (alpha * 255.0) as u8)
        };
        if bg.0 != want {
            bg.0 = want;
        }
    }
    for (pin, mut text, mut ink) in &mut texts {
        let Some((m, style, owner)) = mark(pin.0) else {
            continue;
        };
        let d = crate::ui::death::short_distance(m.dist_m);
        let want = match (style.compass_label(), owner) {
            ("", 0) => format!("{} {d}", pin.0 + 1),
            ("", owner) => {
                let who = crate::ui::names::shown(core, owner);
                format!("{} {d}", crate::ui::map::mate_initial(&who))
            }
            (l, _) => format!("{l} {d}"),
        };
        if text.0 != want {
            text.0 = want;
        }
        let a = if m.off_row { 0.45 } else { 0.9 };
        if ink.0.alpha() != a {
            ink.0 = ink.0.with_alpha(a);
        }
    }
}

/// The announced things on the compass: each at its bearing, with how far and
/// how long until it opens. Dimmed and held at the nearer end while it is
/// behind you, as every mark on the row is.
#[allow(clippy::type_complexity)]
pub fn beacon_pins(
    net: NonSend<super::Net>,
    look: Res<super::input::Look>,
    mut marks: Query<(&BeaconPin, &mut Node, &mut Visibility)>,
    mut icons: Query<(&BeaconPinIcon, &mut ImageNode)>,
    mut texts: Query<(&BeaconPinText, &mut Text, &mut TextColor)>,
) {
    let core = &net.session.core;
    if core.beacons.iter().all(|b| b.is_none()) {
        for (_, _, mut vis) in &mut marks {
            vis.set_if_neq(Visibility::Hidden);
        }
        return;
    }
    let [x, _, z] = core.predict.render_position();
    let facing = crate::look::bearing_deg(look.yaw);
    let tick = core.server_tick_est();
    let pin = |i: usize| {
        let b = core.beacons[i].as_ref()?;
        if !crate::ui::beacon::marked(i, b, tick) {
            return None;
        }
        let (bx, _, bz) = b.beacon().pos();
        Some((b, crate::ui::death::compass_mark(facing, (x, z), (bx, bz))))
    };
    for (p, mut node, mut vis) in &mut marks {
        let at = pin(p.0).filter(|_| !core.dead);
        vis.set_if_neq(if at.is_some() {
            Visibility::Inherited
        } else {
            Visibility::Hidden
        });
        if let Some((_, m)) = at {
            let left = Val::Px(m.across * COMPASS_HALF_SPAN_PX - COMPASS_MARK_PX * 0.5);
            if node.left != left {
                node.left = left;
            }
        }
    }
    for (p, mut icon) in &mut icons {
        if let Some((_, m)) = pin(p.0) {
            let [r, g, b] = crate::ui::beacon::icon(p.0).1;
            let want = Color::srgba(r, g, b, if m.off_row { 0.45 } else { 1.0 });
            if icon.color != want {
                icon.color = want;
            }
        }
    }
    for (p, mut text, mut ink) in &mut texts {
        let Some((b, m)) = pin(p.0) else {
            continue;
        };
        let want = crate::ui::beacon::pin_text(p.0, b, tick, m.dist_m);
        if text.0 != want {
            text.0 = want;
        }
        let a = if m.off_row { 0.45 } else { 0.9 };
        if ink.0.alpha() != a {
            ink.0 = ink.0.with_alpha(a);
        }
    }
}

/// Marks whose bearings are close stand side by side on the row instead of
/// over each other, and those behind you out past its ends. A transform, so
/// that each mark's own system goes on writing where it truly lies.
#[allow(clippy::type_complexity)]
pub fn spread_marks(
    mut marks: Query<
        (
            &Node,
            &ComputedNode,
            &ComputedUiRenderTargetInfo,
            &Visibility,
            &mut UiTransform,
        ),
        Or<(With<PinMark>, With<BeaconPin>, With<DeathMark>)>,
    >,
) {
    let mut at = [(0.0, 0.0); COMPASS_PINS + sim_core::limits::MAX_BEACONS + 1];
    let mut edge = COMPASS_PILE_PX;
    for ((node, laid, screen, vis, _), at) in marks.iter().zip(&mut at) {
        edge = edge.min(screen.logical_size().x * 0.5);
        if let (Val::Px(left), true) = (node.left, *vis != Visibility::Hidden) {
            *at = (left, laid.size().x * laid.inverse_scale_factor());
        }
    }
    let end = |across: f32| across * COMPASS_HALF_SPAN_PX - COMPASS_MARK_PX * 0.5;
    let shift = crate::ui::death::stand_clear(at, (end(-1.0), end(1.0)), edge);
    for ((.., mut turn), px) in marks.iter_mut().zip(shift) {
        turn.set_if_neq(UiTransform::from_translation(Val2::px(px, 0.0)));
    }
}

/// Write a crop's readout under the prompt from the `E` pick (farming v2).
pub fn plant_info(
    aimed: Res<Aimed>,
    pad: Res<super::verbs::Pad>,
    mut line: Query<&mut Text, With<PlantInfoLine>>,
    mut spans: Query<(&PlantInfoSpan, &mut TextSpan, &mut TextColor)>,
) {
    let Ok(mut text) = line.single_mut() else {
        return;
    };
    let pick = &aimed.0;
    let show = pick.verb == crate::ui::interact::Verb::Plant && !pad.0.is_open();
    let head = if show {
        pick.info_head()
    } else {
        String::new()
    };
    if text.0 != head {
        text.0 = head;
    }
    let genes = sim_core::farm::letters(pick.plant.genes);
    for (span, mut t, mut col) in &mut spans {
        let (want, colour) = if !show {
            (String::new(), None)
        } else if span.0 < sim_core::farm::GENE_SLOTS {
            let c = genes[span.0];
            let good = matches!(c, b'G' | b'Y' | b'H');
            (
                (c as char).to_string(),
                Some(if good { GENE_GOOD } else { GENE_BAD }),
            )
        } else if pick.plant.dry {
            (" · NEEDS WATER".to_string(), None)
        } else {
            (String::new(), None)
        };
        if t.0 != want {
            t.0 = want;
        }
        if let Some(c) = colour {
            if col.0 != c {
                col.0 = c;
            }
        }
    }
}

/// Place the death marker on the compass's row each frame: off the middle
/// by its bearing from you against your heading, dimmed and held at the
/// nearer end while it is behind you, with how far beside it. Hidden with
/// no death this session and on the death screen itself.
pub fn death_mark(
    net: NonSend<super::Net>,
    look: Res<super::input::Look>,
    mut shown: Local<Option<(u32, bool)>>,
    mut mark: Query<(&mut Node, &mut Visibility), With<DeathMark>>,
    mut disc: Query<&mut BackgroundColor, With<DeathMarkDisc>>,
    mut text: Query<(&mut Text, &mut TextColor), With<DeathMarkText>>,
) {
    let core = &net.session.core;
    let Ok((mut node, mut vis)) = mark.single_mut() else {
        return;
    };
    let Some(at) = core.death_marker.filter(|_| !core.dead) else {
        if *vis != Visibility::Hidden {
            *vis = Visibility::Hidden;
        }
        // A HUD rebuilt for the next session starts with empty words.
        *shown = None;
        return;
    };
    let [x, _, z] = core.predict.render_position();
    let m = crate::ui::death::compass_mark(crate::look::bearing_deg(look.yaw), (x, z), at);
    let left = Val::Px(m.across * COMPASS_HALF_SPAN_PX - COMPASS_MARK_PX * 0.5);
    if node.left != left {
        node.left = left;
    }
    if *vis != Visibility::Inherited {
        *vis = Visibility::Inherited;
    }
    // The words and the dimming change when the metre does, not each frame.
    let key = if m.dist_m < 1000.0 {
        m.dist_m.round() as u32
    } else {
        1_000_000 + (m.dist_m / 100.0).round() as u32
    };
    if *shown == Some((key, m.off_row)) {
        return;
    }
    *shown = Some((key, m.off_row));
    let alpha = if m.off_row { 0.45 } else { 1.0 };
    if let Ok(mut bg) = disc.single_mut() {
        bg.0 = DEATH_MARK_INK.with_alpha(alpha);
    }
    if let Ok((mut t, mut ink)) = text.single_mut() {
        t.0 = crate::ui::death::short_distance(m.dist_m);
        ink.0 = ink.0.with_alpha(0.9 * alpha);
    }
}

/// The keypad, as a small panel in the house grammar (`NOW.md` §0z item 3).
///
/// **Pointer-free is the bar**: this is presentation, not a mouse flow.
/// The pad stays a resource beside [`super::verbs::Pad`] and its keys stay
/// `verbs::keypad_keys`'s; nothing here is clickable, the cursor stays
/// locked, and the world keeps rendering behind it. What changed is only
/// that four digits and seven ops are a panel above the hotbar instead of
/// one line through the middle of the door you are standing at.
///
/// Everything drawn is [`crate::ui::keypad`]'s own arithmetic —
/// [`Keypad::cells`] for the digit boxes, `OPS_HINT` for the key line, the
/// buffer's `len` for the cursor — so the overlay says exactly what the
/// old HUD line said ([`Keypad::line`] composes the same pieces, and the
/// unit tests hold them together).
///
/// Rebuilt only when the pad changes; a `Keypad` is sixteen bytes and the
/// compare is the cost of a still frame.
///
/// [`Keypad::cells`]: crate::ui::keypad::Keypad::cells
/// [`Keypad::line`]: crate::ui::keypad::Keypad::line
pub fn pad_overlay(
    mut commands: Commands,
    pad: Res<super::verbs::Pad>,
    roots: Query<Entity, With<PadRoot>>,
    mut seen: Local<Option<crate::ui::keypad::Keypad>>,
) {
    if *seen == Some(pad.0) {
        return;
    }
    *seen = Some(pad.0);
    for e in roots.iter() {
        commands.entity(e).despawn();
    }
    if !pad.0.is_open() {
        return;
    }

    // Cosmetics ride the toast's row (`DECISIONS.md` §open, client
    // cosmetics); the palette is `panels`'s, so a keypad and an inventory
    // read as one product. Bottom-centred at the wheel hint's own hotbar
    // clearance — the centre of the screen stays on the door.
    use super::panels::{CELL_BG, CELL_FULL, LINE, LINE_HOT, PANEL_BG, TEXT_DIM};
    let cells = pad.0.cells();
    let cursor = pad.0.len();
    commands
        .spawn((
            super::WorldEntity,
            PadRoot,
            Node {
                position_type: PositionType::Absolute,
                bottom: Val::Px(OVERLAY_BOTTOM_PX),
                width: Val::Percent(100.0),
                justify_content: JustifyContent::Center,
                ..default()
            },
            Pickable::IGNORE,
        ))
        .with_children(|row| {
            row.spawn((
                Node {
                    flex_direction: FlexDirection::Column,
                    align_items: AlignItems::Center,
                    padding: UiRect::all(Val::Px(10.0)),
                    row_gap: Val::Px(6.0),
                    border: UiRect::all(Val::Px(1.0)),
                    ..default()
                },
                BackgroundColor(PANEL_BG),
                BorderColor::all(LINE),
                Pickable::IGNORE,
            ))
            .with_children(|panel| {
                panel.spawn((
                    Text::new(if pad.0.keyed { "KEY LOCK" } else { "CODE" }),
                    super::ui::font_bold(13.0),
                    TextColor(TEXT_DIM),
                    Pickable::IGNORE,
                ));
                // The four digit cells. Typed digits in the clear — the
                // HUD line never masked them and the panel keeps its
                // information; the next empty cell wears the hot line, so
                // where the fifth keystroke would be dropped is visible.
                // A key lock has no keypad and draws none.
                if !pad.0.keyed {
                    panel
                        .spawn((
                            Node {
                                flex_direction: FlexDirection::Row,
                                column_gap: Val::Px(6.0),
                                ..default()
                            },
                            Pickable::IGNORE,
                        ))
                        .with_children(|digits| {
                            for (i, c) in cells.iter().enumerate() {
                                digits.spawn((
                                    Node {
                                        width: Val::Px(30.0),
                                        height: Val::Px(36.0),
                                        justify_content: JustifyContent::Center,
                                        align_items: AlignItems::Center,
                                        border: UiRect::all(Val::Px(1.0)),
                                        ..default()
                                    },
                                    BackgroundColor(if c.is_some() { CELL_FULL } else { CELL_BG }),
                                    BorderColor::all(if i == cursor { LINE_HOT } else { LINE }),
                                    Pickable::IGNORE,
                                    children![(
                                        // Dots in streamer mode: a code on
                                        // stream is a door opened for a viewer.
                                        Text::new(match c {
                                            Some(_) if crate::ui::streamer::on() => "•".to_string(),
                                            Some(d) => d.to_string(),
                                            None => String::new(),
                                        }),
                                        super::ui::font_bold(18.0),
                                        TextColor(Color::srgb(0.98, 0.97, 0.95)),
                                    )],
                                ));
                            }
                        });
                }
                panel.spawn((
                    Text::new(pad.0.hint()),
                    super::ui::font(11.0),
                    TextColor(TEXT_DIM),
                    Pickable::IGNORE,
                ));
            });
        });
}

/// The swing prompt, plus the weak-spot cue when the player is standing in
/// the sector the server announced for this node.
///
/// **The cue is the whole teaching surface for the mechanic.** The bonus has
/// been in the sim since gather v0 and the mark has been on the wire and
/// decoded for as long, with nothing drawing it — so a player could only
/// discover it by noticing that some swings paid more, which is not
/// discoverable at all. The suffix is deliberately on the same line as the
/// verb rather than a second element: it is a property of the swing you are
/// about to take, not a separate thing happening.
fn swing_prompt_weak(pick: &crate::ui::interact::SwingPick, in_weak: bool) -> String {
    let base = swing_prompt(pick);
    if base.is_empty() || !in_weak {
        return base;
    }
    format!("{base}  ·  WEAK SPOT")
}

/// Which face of the nearest sided piece the player stands on (hard/soft
/// v0) — the damage rule's one line of legibility. `side` was computed by
/// `sim_core::build::soft_side`, the same comparison `World::chip`
/// prices the swing with, so this label cannot disagree with the bill;
/// shapes with no sides (and deployables) carry `None` and stay silent.
fn side_line(near: &Option<crate::ui::structure::Target>) -> String {
    match near.as_ref().and_then(|t| t.side) {
        Some(true) => "SOFT SIDE".to_string(),
        Some(false) => "HARD SIDE".to_string(),
        None => String::new(),
    }
}

/// What a fed hearth holds and how long it keeps its base standing, or
/// `None` when it holds nothing and is charged nothing.
///
/// The rows are `(item, units, bill)` — `bill` what one upkeep period
/// charges in that material (upkeep v2, wire v74) — and the count is
/// authoritative. Saying "0 ×" for a thing that is not there is the
/// dark-panel defect this repo has a rule against, so an empty row is
/// skipped; an empty hearth **with a bill** says so, because that is the
/// one reading a player most needs and the reference's cupboard leads
/// with it (*"Your base is not protected and is decaying."*).
///
/// The hours are `sim_core::upkeep::lasts`, the sim's own reading: the
/// least of the billed materials, since the first one to run out is the
/// first part of the base to rot.
fn stock_line(rows: &[(u16, u32, u32)], catalog: &protocol::event::ItemCatalog) -> Option<String> {
    let mut parts = Vec::new();
    let mut stock = [0u32; sim_core::limits::HEARTH_STOCK_ROWS];
    let mut bill = [0u32; sim_core::limits::HEARTH_STOCK_ROWS];
    let n = rows.len().min(stock.len());
    for (m, &(item, units, charge)) in rows.iter().take(n).enumerate() {
        (stock[m], bill[m]) = (units, charge);
        if units == 0 {
            continue;
        }
        parts.push(format!(
            "{units} × {}",
            crate::ui::craft::item_label(catalog, item)
        ));
    }
    let held = if parts.is_empty() {
        "EMPTY".to_string()
    } else {
        parts.join(", ")
    };
    match sim_core::upkeep::lasts(&stock[..n], &bill[..n]) {
        None if parts.is_empty() => None,
        None => Some(format!("HEARTH: {held}")),
        Some(0) => Some(format!("HEARTH: {held}  ·  NOT PROTECTED — DECAYING")),
        Some(h) => Some(format!("HEARTH: {held}  ·  PROTECTED {}", periods_label(h))),
    }
}

/// What an `EV_AUTH` says. At a hearth it is crew standing — joined,
/// whether by `L` or by the right code at its keypad (hearth lock v0), or
/// left — and anywhere else it is a lock remembering a hand. The leave used
/// to read "the lock remembers you as a guest", because a crew leave is the
/// one `EV_AUTH` carrying no grant and the old line's else-branch caught it.
fn auth_line(grant: u8, at_hearth: bool) -> &'static str {
    match (at_hearth, grant) {
        (true, sim_core::lock::GRANT_NONE) => "you left the hearth's crew",
        (true, sim_core::lock::GRANT_FULL) => "you're on the hearth's crew",
        // A guest code at a hearth's lock is remembered and opens nothing:
        // the crew is the full code's alone.
        (true, _) => "a guest code opens nothing at a hearth",
        (false, sim_core::lock::GRANT_FULL) => "the lock remembers you",
        (false, sim_core::lock::GRANT_GUEST) => "the lock remembers you as a guest",
        (false, _) => "the lock forgets you",
    }
}

/// Upkeep periods as a player reads a clock: hours, and days past a day.
/// One period is one hour (`sim_core::deploy::UPKEEP_PERIOD_TICKS` at the
/// sim's tick rate), which `a_hearth_says_how_long_its_base_lasts` pins.
fn periods_label(h: u32) -> String {
    if h >= 24 {
        format!("{}D {}H", h / 24, h % 24)
    } else {
        format!("{h}H")
    }
}

/// What a planted charge says, or `None` for a fuse of zero.
///
/// Seconds, not ticks: the fuse crosses the wire in ticks because the sim
/// counts in them, and `TICK_HZ` is the sim's own constant rather than a
/// number invented here. A player has no use for 240 and every use for 8.
///
/// **This is the warning, not a countdown.** A live timer ticking down on the
/// wall itself is a world-space element and is not built; what this buys is
/// the thing a defender actually needs first — that a charge exists at all,
/// and roughly how long they have. Said plainly here rather than implied,
/// because a toast that looked like a timer and did not move would be worse
/// than none.
fn charge_line(fuse_ticks: u16) -> Option<String> {
    if fuse_ticks == 0 {
        return None;
    }
    let hz = sim_core::limits::TICK_HZ as u16;
    // Round up: a fuse of one tick is "1s" and never "0s", for
    // `struct_hit_line`'s reason — a live thing must not read as finished.
    let secs = fuse_ticks.div_ceil(hz);
    Some(format!("CHARGE PLANTED  ·  {secs}s"))
}

/// What a hit on a structure says, or `None` when there is nothing honest to
/// say yet.
///
/// A raid is the one place in this game where a player spends real minutes
/// against a number they cannot see: before this, a wall took swings and
/// answered with nothing at all, so "is this working" was unanswerable except
/// by the wall eventually falling. The fraction is the answer.
///
/// `max == 0` is the defs-not-arrived state and draws nothing — a percentage
/// over an unknown maximum is worse than silence, and `ClientCore::struct_hit`
/// says so where the field is declared.
fn struct_hit_line(left: u16, max: u16) -> Option<String> {
    if max == 0 {
        return None;
    }
    let left = left.min(max);
    let pct = (left as u32 * 100).div_ceil(max as u32);
    Some(if left == 0 {
        "STRUCTURE DOWN".to_string()
    } else {
        format!("{left}/{max}  ·  {pct}%")
    })
}

/// Where a build cell stands relative to the player: an eight-point
/// bearing and a rounded distance, e.g. `NE 23M`. Planar, like every
/// reach test on the sim side.
///
/// **It CALLS [`crate::look::bearing_of`] rather than sharing its
/// convention**, and that is the 2026-08-15 row's whole argument made
/// structural. This function used to run its own `atan2` and say in a
/// comment that it agreed with the compass strip; when the compass was
/// found to be mirrored, the tree therefore had two sites to flip and
/// fixing one would have left the other reflected — half a switch, which
/// `CLAUDE.md`'s mingw entry says is worse than none. One conversion now,
/// so there is nothing left to keep in step.
fn whereabouts(px: f32, pz: f32, cx: u16, cz: u16) -> String {
    let half = sim_core::build::BUILD_CELL_M * 0.5;
    let dx = cx as f32 * sim_core::build::BUILD_CELL_M + half - px;
    let dz = cz as f32 * sim_core::build::BUILD_CELL_M + half - pz;
    let dist = (dx * dx + dz * dz).sqrt();
    format!("{} {:.0}M", point8(dx, dz), dist)
}

/// The nearest of the eight compass points to the way `(dx, dz)` leads.
pub fn point8(dx: f32, dz: f32) -> &'static str {
    const POINTS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
    let deg = crate::look::bearing_of(dx, dz);
    POINTS[(((deg / 45.0) + 0.5) as usize) % 8]
}

/// The wall readout: [`struct_hit_line`]'s fraction plus where the wall
/// stands. Composed rather than restated, so the honesty rules up there —
/// `max == 0` says nothing, a standing wall never reads 0% — hold here by
/// construction.
fn struct_readout(left: u16, max: u16, whereat: &str) -> Option<String> {
    Some(format!("{}  ·  {}", struct_hit_line(left, max)?, whereat))
}

/// The charge clock's line, or `None` once it is spent. Ceiling, for
/// [`charge_line`]'s stated reason — a live thing must not read as
/// finished, so the line says `1s` until the instant it is gone.
fn charge_readout(secs_left: f32, whereat: &str) -> Option<String> {
    if secs_left <= 0.0 {
        return None;
    }
    let secs = secs_left.ceil() as u32;
    Some(format!("CHARGE  ·  {secs}s  ·  {whereat}"))
}

/// One kill-feed line for a `(victim, killer)` pair.
///
/// `killer == victim` is how the ring reports a death nobody dealt — the
/// clock, the sea, or a player's own hand — because the wire pair carries no
/// cause. The feed says who; the death screen says how.
fn kill_line(victim: u32, killer: u32, name: impl Fn(u32) -> String) -> Option<String> {
    Some(if killer == victim {
        format!("{} died", name(victim))
    } else {
        format!("{} killed {}", name(killer), name(victim))
    })
}

/// [`kill_line`], but silent for our own death: it is in the same ring, and
/// `ui::death` already owns that sentence with the cause and the range.
fn kill_line_for(
    victim: u32,
    killer: u32,
    own: u32,
    name: impl Fn(u32) -> String,
) -> Option<String> {
    if victim == own {
        return None;
    }
    kill_line(victim, killer, name)
}

/// What the crosshair says for a swing pick, or `""` for a whiff.
///
/// `[LMB]` rather than a verb name because the swing is a button, and the
/// button is the thing the player has to connect the text to — the same
/// reasoning `Pick::prompt` uses for naming `[E]`. The label is the pick's
/// own (`SwingPick::label`): the scatter's, or a carcass's butchering.
fn swing_prompt(pick: &crate::ui::interact::SwingPick) -> String {
    let label = pick.label();
    if label.is_empty() {
        String::new()
    } else {
        format!("[LMB] {label}")
    }
}

/// One of Rust's item notices over the vitals, by row — row 0 is the
/// newest (`ui::notices::Notices::rows`).
#[derive(Component)]
pub struct NoticeRow(usize);

/// The picture in a notice row.
#[derive(Component)]
pub struct NoticeIcon(usize);

/// The item's name in a notice row, in caps.
#[derive(Component)]
pub struct NoticeName(usize);

/// `+26 (845)` in a notice row: what arrived and what is now held.
#[derive(Component)]
pub struct NoticeAmount(usize);

/// The craft bar: the head of the queue while the menu is closed.
#[derive(Component)]
pub struct CraftBar;

/// The craft bar's progress fill.
#[derive(Component)]
pub struct CraftBarFill;

/// The craft bar's picture of what is being made.
#[derive(Component)]
pub struct CraftBarIcon;

/// `WOODEN SPEAR (x2)` on the craft bar.
#[derive(Component)]
pub struct CraftBarName;

/// The head unit's countdown on the craft bar.
#[derive(Component)]
pub struct CraftBarEta;

/// A notice or craft-bar row: a vital row's height, hidden until used.
fn notice_node() -> Node {
    Node {
        width: Val::Px(NOTICE_W),
        height: Val::Px(VITAL_BAR_H),
        flex_direction: FlexDirection::Row,
        align_items: AlignItems::Center,
        column_gap: Val::Px(5.0),
        padding: UiRect::horizontal(Val::Px(3.0)),
        display: Display::None,
        ..default()
    }
}

fn notice_icon_node() -> Node {
    Node {
        width: Val::Px(VITAL_BAR_H - 2.0),
        height: Val::Px(VITAL_BAR_H - 2.0),
        flex_shrink: 0.0,
        ..default()
    }
}

/// The head of the craft queue, counted down on this side between the
/// server's `CraftQ`s (`ui::craft::CraftClock`). One clock for both
/// readers — the craft bar here and the queue strip in the craft panel —
/// so the two can never show different seconds.
#[derive(Resource, Default)]
pub struct CraftTimer(pub crate::ui::craft::CraftClock);

/// Restart the clock whenever the server restates the queue.
///
/// On the REAL clock, not the game's: `Time<Virtual>` caps a frame at a
/// quarter second, so a hitch would slow a countdown the server keeps on
/// the wall clock.
pub fn craft_clock(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    time: Res<Time<Real>>,
    mut timer: ResMut<CraftTimer>,
) {
    if feed.applied & client_core::core::APPLIED_CRAFT_Q == 0 {
        return;
    }
    let core = &net.session.core;
    let head = (core.jobs_count > 0).then(|| core.jobs[0]);
    timer
        .0
        .heard(head, core.craft_eta_ticks, time.elapsed_secs_f64());
}

/// The craft bar over the vitals: Rust's blue bar, `WOODEN SPEAR (x2)` and
/// `24s`, with the item's picture and the unit's progress as its fill.
///
/// It exists for the moment the menu is closed — Devblog 62's *"see how long
/// is left on your craft without having to keep opening the inventory
/// menu"* — and it stays up over the inventory page, as Rust's does, since
/// that page's quick craft queues without drawing the queue. It hides only
/// on the crafting page, whose strip says the same thing. Strings are
/// rebuilt only when what they say moves: the job, or the whole second.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn craft_bar(
    net: NonSend<Net>,
    time: Res<Time<Real>>,
    timer: Res<CraftTimer>,
    art: Res<super::icons::Icons>,
    ui: Option<Res<super::panels::Ui>>,
    mut drawn: Local<Option<((u8, u8, u8), u32)>>,
    mut bar: Query<&mut Node, (With<CraftBar>, Without<CraftBarFill>)>,
    mut fill: Query<&mut Node, (With<CraftBarFill>, Without<CraftBar>)>,
    mut icon: Query<(&mut ImageNode, &mut Visibility), With<CraftBarIcon>>,
    mut name: Query<&mut Text, (With<CraftBarName>, Without<CraftBarEta>)>,
    mut eta: Query<&mut Text, (With<CraftBarEta>, Without<CraftBarName>)>,
) {
    let core = &net.session.core;
    let menu_open = ui
        .as_ref()
        .is_some_and(|u| u.panel == super::panels::Panel::Craft);
    let head = (core.jobs_count > 0 && !menu_open).then(|| core.jobs[0]);
    let Ok(mut node) = bar.single_mut() else {
        return;
    };
    let want = if head.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != want {
        node.display = want;
    }
    let Some((recipe, remaining)) = head else {
        *drawn = None;
        return;
    };
    let now = time.elapsed_secs_f64();
    if let Ok(mut f) = fill.single_mut() {
        let w = Val::Percent(timer.0.progress(now) * 100.0);
        if f.width != w {
            f.width = w;
        }
    }
    let more = core.jobs_count.saturating_sub(1);
    let job = (recipe, remaining, more);
    let left = timer.0.left(now);
    let secs = left.max(0.0).ceil() as u32;
    let last = *drawn;
    *drawn = Some((job, secs));
    if last.map(|(_, s)| s) != Some(secs) {
        if let Ok(mut t) = eta.single_mut() {
            t.0 = crate::ui::craft::countdown_label(left);
        }
    }
    if last.map(|(j, _)| j) == Some(job) {
        return;
    }
    let output = core
        .recipes
        .recipes
        .get(recipe as usize)
        .map(|d| d.output)
        .unwrap_or(0);
    let label = crate::ui::craft::item_label(&core.catalog, output);
    if let Ok((mut img, mut vis)) = icon.single_mut() {
        match art.item(&label) {
            Some(h) => {
                img.image = h;
                *vis = Visibility::Inherited;
            }
            None => *vis = Visibility::Hidden,
        }
    }
    let label = label.to_uppercase();
    if let Ok(mut t) = name.single_mut() {
        t.0 = match (remaining > 1, more > 0) {
            (true, true) => format!("{label} (x{remaining}) +{more}"),
            (true, false) => format!("{label} (x{remaining})"),
            (false, true) => format!("{label} +{more}"),
            (false, false) => label,
        };
    }
}

/// What just arrived in the inventory (`ui::notices`), drawn as Rust draws
/// it: an olive row over the vitals per item, its picture, its name, and
/// `+26 (845)` — the amount and what you now hold — fading out.
#[derive(Resource, Default)]
pub struct Pickups(pub crate::ui::notices::Notices);

/// What a notice row last drew, so its strings are rebuilt only when the
/// row's item, amount or holding moves — not every frame of its fade.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct NoticeDrawn {
    item: Option<u16>,
    gained: u32,
    held: u32,
}

/// Feed the notice stack from this frame's gathers and finished crafts,
/// age it, and draw it into the rows `setup` spawned.
#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub fn pickups(
    net: NonSend<Net>,
    feed: Res<super::feed::Feed>,
    time: Res<Time>,
    art: Res<super::icons::Icons>,
    mut pickups: ResMut<Pickups>,
    mut drawn: Local<[NoticeDrawn; crate::ui::notices::NOTICE_ROWS]>,
    mut rows: Query<(&NoticeRow, &mut Node, &mut BackgroundColor)>,
    mut pics: Query<(&NoticeIcon, &mut ImageNode, &mut Visibility)>,
    mut names: Query<(&NoticeName, &mut Text, &mut TextColor), Without<NoticeAmount>>,
    mut amounts: Query<(&NoticeAmount, &mut Text, &mut TextColor), Without<NoticeName>>,
) {
    for &(item, count) in feed.gathered() {
        pickups.0.add(item, count);
    }
    for &(item, count) in feed.crafted() {
        pickups.0.add(item, count);
    }
    pickups.0.tick(time.delta_secs());
    let core = &net.session.core;
    let live = pickups.0.rows();

    // Which rows' words moved since the last frame.
    let mut item_moved = [false; crate::ui::notices::NOTICE_ROWS];
    let mut amount_moved = [false; crate::ui::notices::NOTICE_ROWS];
    for (i, was) in drawn.iter_mut().enumerate() {
        let now = live.get(i).map_or(NoticeDrawn::default(), |n| NoticeDrawn {
            item: Some(n.item),
            gained: n.gained,
            held: sim_core::craft::inv_count(&core.inv, n.item),
        });
        item_moved[i] = now.item != was.item;
        amount_moved[i] = now != *was;
        *was = now;
    }
    let fade =
        |c: Color, i: usize| c.with_alpha(c.alpha() * live.get(i).map_or(0.0, |n| n.alpha()));

    for (row, mut node, mut bg) in rows.iter_mut() {
        let want = if row.0 < live.len() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != want {
            node.display = want;
        }
        let c = fade(NOTICE_BG, row.0);
        if bg.0 != c {
            bg.0 = c;
        }
    }
    for (pic, mut img, mut vis) in pics.iter_mut() {
        let Some(n) = live.get(pic.0) else { continue };
        if item_moved[pic.0] {
            match art.item(&crate::ui::craft::item_label(&core.catalog, n.item)) {
                Some(h) => {
                    img.image = h;
                    *vis = Visibility::Inherited;
                }
                None => *vis = Visibility::Hidden,
            }
        }
        let c = fade(super::icons::PICTURE, pic.0);
        if img.color != c {
            img.color = c;
        }
    }
    for (label, mut text, mut colour) in names.iter_mut() {
        let Some(n) = live.get(label.0) else { continue };
        if item_moved[label.0] {
            text.0 = crate::ui::craft::item_label(&core.catalog, n.item).to_uppercase();
        }
        let c = fade(NOTICE_TEXT, label.0);
        if colour.0 != c {
            colour.0 = c;
        }
    }
    for (amount, mut text, mut colour) in amounts.iter_mut() {
        let i = amount.0;
        if i >= live.len() {
            continue;
        }
        if amount_moved[i] {
            text.0 = crate::ui::notices::amount_label(drawn[i].gained, drawn[i].held);
        }
        let c = fade(NOTICE_AMOUNT, i);
        if colour.0 != c {
            colour.0 = c;
        }
    }
}

/// The cell an event's piece address stands in: the address's own, or —
/// for a spelled id (freeform W2, `build::spell_id`) — the cell the mirror
/// files that piece under — or, for a lab's seal, the cell it stands over.
fn cell_of(
    core: &client_core::core::ClientCore,
    (cx, cz, level, loc): (u16, u16, u8, u8),
) -> (u16, u16) {
    if let Some(at) = sim_core::lab::seal_of(true, (cx, cz, level, loc))
        .and_then(|k| sim_core::lab::seal_at(&core.haven().marks, k))
    {
        let cell = |v: f32| sim_core::build::build_cell_of(v).max(0) as u16;
        return (cell(at.x), cell(at.z));
    }
    if sim_core::build::spelled_id(cx, cz, level, loc).is_none() {
        return (cx, cz);
    }
    core.pieces
        .find(cx, cz, level, loc)
        .map_or((cx, cz), |r| (r.cx, r.cz))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The connection line's order (`NOW.md` §0tx item 3): a stall beats
    /// loss, loss at the threshold beats a high ping, loss under it is
    /// silent, and a page with no loss reading still hears about its ping.
    #[test]
    fn the_connection_line_names_loss_between_a_stall_and_a_ping() {
        let lossy = Some(CONN_LOSSY_PCT);
        let slow = Some(CONN_SLOW_MS + 50.0);
        assert!(conn_warning(CONN_STALL_S, slow, lossy)
            .unwrap()
            .starts_with("CONNECTION PROBLEM"));
        assert_eq!(
            conn_warning(0.0, slow, lossy).as_deref(),
            Some("PACKET LOSS  ·  5%")
        );
        assert_eq!(conn_warning(0.0, Some(40.0), Some(4.9)), None);
        assert!(conn_warning(0.0, slow, Some(4.9))
            .unwrap()
            .starts_with("HIGH PING"));
        assert!(conn_warning(0.0, slow, None)
            .unwrap()
            .starts_with("HIGH PING"));
        assert_eq!(conn_warning(0.0, None, None), None);
    }

    /// The HOT chip names the air and what cools you, shade first.
    #[test]
    fn the_hot_chip_says_what_cools_you() {
        let open = ExposureWorld::default();
        let shade = ExposureWorld {
            sheltered: true,
            ..Default::default()
        };
        assert_eq!(hot_line(false, 0, open), "TOO HOT · FIND SHADE OR WATER");
        assert_eq!(hot_line(true, 0, shade), "HEATSTROKE · SHADE HELPS");
        assert_eq!(hot_line(false, 50, open), "TOO HOT · WET HELPS");
    }

    /// The exposure chips say why (`NOW.md` §0wx item 3), and a roof that
    /// is working is said to be working.
    #[test]
    fn the_exposure_chips_say_why() {
        let open_rain = ExposureWorld {
            rain: 0.8,
            ..Default::default()
        };
        assert_eq!(wet_line(open_rain), "WET · RAIN");
        let roofed = ExposureWorld {
            sheltered: true,
            ..open_rain
        };
        assert_eq!(wet_line(roofed), "WET · DRYING UNDER A ROOF");
        assert_eq!(cold_line(false, 0, open_rain), "COLD · RAIN");
        // Where the air freezes it is snow that falls (snow v0).
        let open_snow = ExposureWorld {
            snow: 1.0,
            ..open_rain
        };
        assert_eq!(wet_line(open_snow), "WET · SNOW");
        assert_eq!(cold_line(false, 0, open_snow), "COLD · SNOW");
        assert_eq!(
            cold_line(false, 50, roofed),
            "COLD · WET CLOTHES · ROOF HELPS"
        );
        let night = ExposureWorld {
            night: 1.0,
            ..Default::default()
        };
        assert_eq!(cold_line(false, 0, night), "COLD · NIGHT");
        assert!(cold_line(true, 0, night).contains("FIND A FIRE OR A ROOF"));
        assert!(cold_line(true, 0, roofed).contains("NOW A FIRE"));
        // A fire is confirmed the way the roof is (§0wx item 3): it dries
        // you unless the rain is on you, and it helps against the cold.
        let fire_rain = ExposureWorld {
            fire: true,
            ..open_rain
        };
        assert_eq!(wet_line(fire_rain), "WET · RAIN");
        let fire_roofed = ExposureWorld {
            fire: true,
            ..roofed
        };
        assert_eq!(wet_line(fire_roofed), "WET · DRYING BY A FIRE");
        assert_eq!(cold_line(false, 0, fire_rain), "COLD · RAIN · FIRE HELPS");
        assert_eq!(
            cold_line(false, 50, fire_roofed),
            "COLD · WET CLOTHES · FIRE AND ROOF HELP"
        );
        assert_eq!(
            cold_line(true, 0, fire_rain),
            "FREEZING · RAIN · BY A FIRE · NOW A ROOF"
        );
        assert_eq!(
            cold_line(true, 0, fire_roofed),
            "FREEZING · BY A FIRE · UNDER A ROOF"
        );
    }

    /// **The defect this queue exists for, in the shipped world.** A tree
    /// carries a secondary (`content/gatherables.toml`: wood, then
    /// mushrooms), so one swing into a full pack pushes two `EV_GATHER`
    /// zeros and `feedback` says two spill lines in one frame. The single
    /// slot showed the second and ate the first, so the player was told
    /// about the mushrooms and never about the wood — the one fact the
    /// feature was built to deliver.
    ///
    /// Red before the queue: with `say` as an overwrite, `row(1)` is `None`.
    #[test]
    fn both_spills_of_one_swing_survive_the_frame() {
        let mut t = Toast::default();
        t.say(spill_line(30, "WOOD"));
        t.say(spill_line(3, "MUSHROOMS"));
        assert_eq!(t.len(), 2, "two facts in one frame must be two lines");
        // Newest first: the row the eye starts at is the last thing said.
        assert_eq!(
            t.row(0).map(Say::text),
            Some("pack full — 3 × MUSHROOMS dropped at your feet")
        );
        assert_eq!(
            t.row(1).map(Say::text),
            Some("pack full — 30 × WOOD dropped at your feet"),
            "the earlier line of the same frame must still be on screen"
        );
        assert_eq!(
            t.row(2).map(Say::text),
            None,
            "and nothing beyond the live end"
        );
        assert_eq!(t.dropped(), 0, "nothing was over the cap");
    }

    /// The cap holds and says so. **Every line here is a `say`, so the whole
    /// stack is notes and drop-oldest-note IS drop-oldest** — this case
    /// exercises the common half of the policy (`TOAST_LINES`' doc), not the
    /// all-alarm fallback, which `a_flood_of_notes_cannot_push_the_refusal_off`
    /// and `an_all_alarm_stack_still_drops_the_oldest` own. What it holds either
    /// way: the newest fact is the one being reacted to, so the queue may
    /// never refuse the new line in favour of an old one.
    #[test]
    fn the_stack_is_bounded_and_drops_the_oldest() {
        let mut t = Toast::default();
        for i in 0..TOAST_LINES + 2 {
            t.say(format!("line {i}"));
        }
        assert_eq!(t.len(), TOAST_LINES, "the cap is the cap");
        assert_eq!(t.dropped(), 2, "and the two it ate are counted");
        let newest = format!("line {}", TOAST_LINES + 1);
        assert_eq!(
            t.row(0).map(Say::text),
            Some(newest.as_str()),
            "the newest survives"
        );
        assert_eq!(
            t.row(TOAST_LINES - 1).map(Say::text),
            Some("line 2"),
            "the oldest two went, in order"
        );
        assert_eq!(t.row(TOAST_LINES).map(Say::text), None);
    }

    /// **The refusal is the line the cap used to eat first.** `feedback`
    /// wrote refusals before payouts, so on a frame with more facts than
    /// rows the sentence the player asked for by pressing a key was the
    /// oldest and went first, while four gathers it could read off its own
    /// pack stayed. That was not a policy anybody chose — it was insertion
    /// order standing in for importance.
    ///
    /// Red before rank: with drop-oldest the refusal is gone and `row(3)` is
    /// `line 1`.
    #[test]
    fn a_flood_of_notes_cannot_push_the_refusal_off() {
        let mut t = Toast::default();
        t.warn("you do not have the parts");
        for i in 0..TOAST_LINES + 1 {
            t.say(format!("+1 × WOOD {i}"));
        }
        assert_eq!(t.len(), TOAST_LINES, "the cap still holds");
        assert_eq!(
            t.row(TOAST_LINES - 1).map(Say::text),
            Some("you do not have the parts"),
            "the alarm survives every note, and stays the oldest"
        );
        assert_eq!(
            t.row(TOAST_LINES - 1).map(Say::rank),
            Some(Rank::Alarm),
            "and it is an alarm that kept it, not luck"
        );
        assert_eq!(t.dropped(), 2, "the two notes it ate are counted");
        assert_eq!(
            t.row(0).map(Say::text),
            Some(format!("+1 × WOOD {}", TOAST_LINES).as_str()),
            "drawing order is still recency — the newest note is on top"
        );
    }

    /// Rank picks the victim; it does not refuse the push. A stack that is
    /// all alarms falls back to drop-oldest, because the newest fact is the
    /// one being reacted to and a sink that rejected it would hide the thing
    /// that just happened.
    ///
    /// Red if the fallback refused instead: `row(0)` would be the fourth
    /// alarm, not the fifth.
    #[test]
    fn an_all_alarm_stack_still_drops_the_oldest() {
        let mut t = Toast::default();
        for i in 0..TOAST_LINES + 1 {
            t.warn(format!("refused {i}"));
        }
        assert_eq!(t.len(), TOAST_LINES, "the cap is the cap for alarms too");
        assert_eq!(t.dropped(), 1);
        assert_eq!(
            t.row(0).map(Say::text),
            Some(format!("refused {}", TOAST_LINES).as_str()),
            "the newest alarm landed"
        );
        assert_eq!(
            t.row(TOAST_LINES - 1).map(Say::text),
            Some("refused 1"),
            "and the oldest one went"
        );
    }

    /// **The sink says how much it is not telling you.** `dropped` was
    /// written by the cap and read by nothing but a test, so a frame that
    /// lost two facts looked exactly like a frame that lost none. The marker
    /// rides the last live row as a suffix rather than replacing a sentence:
    /// after the rank change the bottom row is precisely where a rescued
    /// alarm sits, so drawing over it would eat the line the policy above
    /// exists to keep.
    ///
    /// Red before the marker: `overflow()` is `""` and `row_parts` does not
    /// exist.
    #[test]
    fn the_sink_says_how_many_it_ate_and_covers_nothing() {
        let mut t = Toast::default();
        t.warn("you do not have the parts");
        for i in 0..TOAST_LINES + 1 {
            t.say(format!("+1 × WOOD {i}"));
        }
        assert_eq!(
            t.overflow(),
            "   …+2 more",
            "two notes went, and it says so"
        );

        let (say, extra) = t.row_parts(TOAST_LINES - 1).expect("the last live row");
        assert_eq!(
            say.text(),
            "you do not have the parts",
            "nothing is covered"
        );
        assert_eq!(extra, "   …+2 more", "the marker rides the last live row");

        for row in 0..TOAST_LINES - 1 {
            assert_eq!(
                t.row_parts(row).map(|(_, e)| e),
                Some(""),
                "and only that row"
            );
        }
        assert!(
            t.row_parts(TOAST_LINES).is_none(),
            "past the live end, nothing"
        );
    }

    /// The marker is a state and the counter is evidence, so they clear on
    /// different schedules: `unseen` goes when the stack empties — the burst
    /// is over and there is nothing left for a count to qualify — and
    /// `dropped` never does.
    ///
    /// Red if the reset were dropped, or if it reset `dropped` with it.
    #[test]
    fn the_marker_clears_when_the_stack_does_and_the_counter_does_not() {
        let mut t = Toast::default();
        for i in 0..TOAST_LINES + 2 {
            t.say(format!("line {i}"));
        }
        assert_eq!(t.overflow(), "   …+2 more");

        t.tick(TOAST_SECS + 0.1);
        assert_eq!(t.len(), 0, "every line ran out");
        assert_eq!(t.overflow(), "", "so the marker has nothing to qualify");
        assert_eq!(t.dropped(), 2, "but the cap did bite, and that is evidence");

        t.say("+1 × WOOD");
        assert_eq!(
            t.row_parts(0).map(|(_, e)| e),
            Some(""),
            "a fresh burst starts unmarked"
        );
    }

    /// A repeat refreshes and counts rather than spending a slot. Ten swings
    /// at a tree would otherwise flush every other fact off the stack, which
    /// is the single-slot defect wearing a queue's clothes.
    #[test]
    fn a_repeat_counts_instead_of_spending_a_slot() {
        let mut t = Toast::default();
        t.say("nothing in reach");
        t.say("+1 × WOOD");
        t.say("+1 × WOOD");
        t.say("+1 × WOOD");
        assert_eq!(t.len(), 2, "three identical swings are one line");
        assert_eq!(t.row(0).map(Say::text), Some("+1 × WOOD  ×3"));
        assert_eq!(t.row(0).map(Say::reps), Some(3));
        // The suffix is rewritten from the sentence, never appended to the
        // last render of it — `×2×3×4` is the bug this guards.
        t.say("+1 × WOOD");
        assert_eq!(t.row(0).map(Say::text), Some("+1 × WOOD  ×4"));
        // And the refusal it must not have evicted is still there.
        assert_eq!(t.row(1).map(Say::text), Some("nothing in reach"));
        // A different sentence takes its own row even if the old one is up.
        t.say("+1 × STONE");
        assert_eq!(t.len(), 3);
        assert_eq!(t.row(1).map(Say::text), Some("+1 × WOOD  ×4"));
    }

    /// **A repeat raises a line's rank and never lowers it.** The fast path
    /// is the one write that returns without touching the field the eviction
    /// reads, so a sentence first said as a note stayed evictable no matter
    /// how it arrived the second time. Not reachable on today's call sites —
    /// no string is produced by both a `say` and a `warn` — which is exactly
    /// why it needs a gate rather than a comment: the next `warn` that
    /// borrows a payout's wording would re-open it silently.
    ///
    /// Red without the two-line upgrade in `push`: the flood eats the line
    /// and `row(TOAST_LINES - 1)` is a note.
    #[test]
    fn a_repeat_can_only_raise_a_lines_rank() {
        let mut t = Toast::default();
        t.say("your pack is full");
        t.warn("your pack is full");
        assert_eq!(t.len(), 1, "it is still one line");
        assert_eq!(t.row(0).map(Say::reps), Some(2), "and it still counted");
        assert_eq!(
            t.row(0).map(Say::rank),
            Some(Rank::Alarm),
            "the alarm arrival wins — the fact dies with the line either way"
        );
        // The upgrade is worth what the eviction pays for it, so prove it
        // there rather than on the field alone.
        for i in 0..TOAST_LINES {
            t.say(format!("+1 × WOOD {i}"));
        }
        assert_eq!(
            t.row(TOAST_LINES - 1).map(Say::text),
            Some("your pack is full  ×2"),
            "and it survives the flood it would have been eaten by"
        );

        // The other direction: an alarm is never demoted by a later note,
        // which would put a refusal back on the menu the cap eats from.
        let mut t = Toast::default();
        t.warn("you do not have the parts");
        t.say("you do not have the parts");
        assert_eq!(
            t.row(0).map(Say::rank),
            Some(Rank::Alarm),
            "a note repeat cannot demote an alarm"
        );
    }

    /// Each line runs its own clock, and the survivors close ranks. Only a
    /// repeat can refresh a line, and only the newest can be repeated, so
    /// the queue always retires from the front — but `tick` retires by
    /// TIMER, and this proves the compaction rather than the assumption.
    #[test]
    fn every_line_keeps_its_own_clock() {
        let mut t = Toast::default();
        t.say("old news");
        t.tick(TOAST_SECS - 0.5);
        t.say("fresh news");
        assert_eq!(t.len(), 2);
        // Half a second later the first is out of clock and the second is
        // not, and the second must slide up into row 0's brightness.
        t.tick(0.6);
        assert_eq!(t.len(), 1, "the expired line went");
        assert_eq!(t.row(0).map(Say::text), Some("fresh news"));
        assert!(t.row(0).unwrap().left() > 0.0);
        assert_eq!(t.dropped(), 0, "an expiry is not an overflow");
        // Run the rest of its clock out and the stack is empty, not stale.
        t.tick(TOAST_SECS);
        assert!(t.is_empty());
        assert_eq!(t.row(0).map(Say::text), None);
    }

    /// A blast at the charge's cell cancels the dud wait; a blast a cell
    /// over, or a bullet at the charge, does not.
    #[test]
    fn only_a_blast_at_the_charge_answers_its_clock() {
        use client_core::core::Impact;
        let q = |m: f32| (m / sim_core::movement::POS_XZ_Q) as i32;
        let cell = sim_core::build::BUILD_CELL_M;
        let at = |x: f32, z: f32, kind| Impact {
            qx: q(x),
            qy: 0,
            qz: q(z),
            surf: 0,
            kind,
        };
        let blast = sim_core::ranged::IMPACT_BLAST;
        let (cx, cz) = (100u16, 200u16);
        let (x, z) = (cx as f32 * cell, cz as f32 * cell + cell * 0.5);
        assert!(blast_at(&[at(x, z, blast)], cx, cz), "on its edge");
        assert!(
            !blast_at(&[at(x + 3.0 * cell, z, blast)], cx, cz),
            "three cells over"
        );
        assert!(!blast_at(&[at(x, z, blast - 1)], cx, cz), "not a blast");
        assert!(!blast_at(&[], cx, cz));
    }

    /// The hitmarker keeps its own, shorter clock, and a talkative frame
    /// must not extend it — it is confirmation, not a readout.
    #[test]
    fn the_hitmarker_is_not_a_toast() {
        let mut t = Toast::default();
        t.hit(Some(Part::Head), Some(3));
        t.say("+1 × WOOD");
        assert_eq!(t.hit_part, Some(Part::Head));
        t.tick(HITMARK_SECS + 0.01);
        assert_eq!(t.hit_left, 0.0, "the marker is off");
        assert_eq!(t.len(), 1, "…while the line it landed with is still up");
    }

    /// Three rungs are three colours, and none of them is the resting
    /// crosshair (v58).
    ///
    /// The whole of `NOW.md` §0hs item 3 on the screen side: a x0.5 blow
    /// and a x2 blow drew the identical marker, so the ladder was
    /// arithmetic the player could not perceive. The assertions are about
    /// *distinctness* rather than about which colour is which — the hues
    /// are a taste call (`DECISIONS.md` §open) and will move; that they
    /// are four different things is the property.
    #[test]
    fn every_rung_draws_its_own_marker() {
        let hot: Vec<Color> = [Some(Part::Head), Some(Part::Chest), Some(Part::Limb), None]
            .into_iter()
            .map(|p| mark_colour(true, p))
            .collect();
        // A wall (`None`) reads as the identity: it took the unscaled blow
        // and has no head to miss. Three distinct symbols, not four.
        assert_eq!(hot[1], hot[3], "a wall reads as the identity rung");
        assert!(
            hot[0] != hot[1] && hot[1] != hot[2] && hot[0] != hot[2],
            "the three rungs must not share a colour, or the marker cannot \
             teach the difference it exists to teach: {hot:?}"
        );
        // And every one of them is plainly not the resting crosshair. The
        // failure this guards is the limb rung being dimmed toward the
        // idle state until it reads as a MISS, which is the exact
        // misreading the item is about.
        for (i, c) in hot.iter().enumerate() {
            assert_ne!(
                *c,
                mark_colour(false, None),
                "rung {i} is indistinguishable from the resting crosshair"
            );
        }
        // Cold is cold whatever landed: an expired marker does not keep a
        // rung's colour on the crosshair.
        for part in [Some(Part::Head), Some(Part::Chest), Some(Part::Limb), None] {
            assert_eq!(
                mark_colour(false, part),
                CROSSHAIR,
                "an expired marker must return to the resting crosshair"
            );
        }
    }

    /// **The marker changes shape, not only colour** (`NOW.md` §0hs item
    /// 3): every tick is thrown out along its own arm on a hit, further on a
    /// headshot and further again on a kill, and is back exactly where the
    /// spawn put it once the clock runs out.
    #[test]
    fn the_hitmarker_pushes_its_ticks_out() {
        // At rest the marker is the crosshair, to the pixel the spawn used.
        for (i, &(dx, dy, w, h)) in CROSSHAIR_TICKS.iter().enumerate() {
            assert_eq!(tick_offset(i, 0.0), (dx - w * 0.5, dy - h * 0.5));
        }
        for part in [Some(Part::Head), Some(Part::Chest), Some(Part::Limb), None] {
            for kill in [false, true] {
                assert_eq!(hit_push_px(0.0, part, kill), 0.0, "cold is at rest");
            }
        }
        // The full push the instant it lands, and it only ever closes.
        assert_eq!(hit_push_px(HITMARK_SECS, None, false), HIT_PUSH_PX);
        assert_eq!(
            hit_push_px(HITMARK_SECS, Some(Part::Limb), false),
            HIT_PUSH_PX
        );
        let mut last = f32::INFINITY;
        for step in (0..=10).rev() {
            let p = hit_push_px(HITMARK_SECS * step as f32 / 10.0, Some(Part::Head), false);
            assert!(
                p <= last,
                "the push grew as the clock ran down: {p} > {last}"
            );
            last = p;
        }
        // The ladder, read as shape: a kill outranks the headshot it was.
        let body = hit_push_px(HITMARK_SECS, Some(Part::Chest), false);
        let head = hit_push_px(HITMARK_SECS, Some(Part::Head), false);
        let kill = hit_push_px(HITMARK_SECS, Some(Part::Head), true);
        assert!(
            0.0 < body && body < head && head < kill,
            "{body} {head} {kill}"
        );
        // Each tick moves straight out along its own arm: further from the
        // aim point, and not at all across it.
        for (i, &(dx, dy, _, _)) in CROSSHAIR_TICKS.iter().enumerate() {
            let (l0, t0) = tick_offset(i, 0.0);
            let (l1, t1) = tick_offset(i, kill);
            let (mx, my) = (l1 - l0, t1 - t0);
            assert!(
                (mx * dx + my * dy) > 0.0,
                "tick {i} did not move outward: ({mx}, {my})"
            );
            assert!(
                (mx * dy - my * dx).abs() < 1e-4,
                "tick {i} slid sideways off its arm: ({mx}, {my})"
            );
            assert!(((mx * mx + my * my).sqrt() - kill).abs() < 1e-4);
        }
    }

    /// A kill promotes the marker that is up, and only by the body that
    /// marker's blow landed on: a death credited to you a minute after the
    /// blow (a bleed-out) is not a shot, nor is it the shot you are landing
    /// on someone else when it comes, and the next hit is a statement about
    /// itself, not the last kill.
    #[test]
    fn a_kill_widens_the_marker_that_is_up() {
        let mut t = Toast::default();
        t.kill(3);
        assert!(!t.hit_kill && t.hit_left == 0.0, "a cold marker stays cold");
        t.hit(Some(Part::Chest), Some(3));
        t.tick(HITMARK_SECS * 0.5);
        // Someone you hit earlier bleeds out under this marker: not its kill.
        t.kill(4);
        assert!(!t.hit_kill, "another body's death widened this blow");
        assert!(t.hit_left < HITMARK_SECS);
        t.kill(3);
        assert!(t.hit_kill);
        assert_eq!(
            t.hit_left, HITMARK_SECS,
            "the kill shape gets its own clock"
        );
        t.hit(Some(Part::Limb), Some(3));
        assert!(!t.hit_kill, "a fresh hit is not the last one's kill");
        // A wall's marker has no victim, so no death widens it.
        t.hit(None, None);
        t.kill(3);
        assert!(!t.hit_kill, "a wall hit took a kill shape");

        // Whose death is a kill: yours on someone else, never your own, and
        // never one the world dealt (`killer == victim`).
        let me = 7;
        let kills = |d: &[(u32, u32)]| own_kills(d, me).collect::<Vec<_>>();
        assert_eq!(kills(&[(3, me)]), [3]);
        assert_eq!(kills(&[(3, 9), (4, me)]), [4]);
        assert!(kills(&[(3, 9)]).is_empty(), "someone else's kill");
        assert!(kills(&[(me, 9)]).is_empty(), "your own death");
        assert!(kills(&[(me, me)]).is_empty(), "the cold, not a kill");
        assert!(kills(&[]).is_empty());
    }

    /// The hurt arc keeps its own clock, longer than the hitmarker's,
    /// and the weight it is drawn at rises with the blow.
    #[test]
    fn the_hurt_arc_holds_longer_than_the_hitmarker() {
        // The ordering itself is asserted at compile time beside the
        // constant; this is about what the clock does with it.
        let mut t = Toast::default();
        t.hurt(3, 40);
        assert_eq!(t.hurts[0].from, 3);
        let heavy = t.hurts[0].weight;
        assert!(
            (heavy - 1.0).abs() < 1e-6,
            "a blow at or past HURT_FULL_DMG draws at full weight, got {heavy}"
        );
        // The same bearing again refreshes its own arc rather than taking a
        // second one — four shots from one gun is one threat.
        t.hurt(3, 1);
        assert_eq!(
            t.hurts.iter().filter(|a| a.left > 0.0).count(),
            1,
            "a second blow from the same sector must not open a second arc"
        );
        assert!(
            t.hurts[0].weight < heavy && t.hurts[0].weight >= HURT_ALPHA_MIN,
            "a graze is fainter than a rifle round and never invisible, \
             got {}",
            t.hurts[0].weight
        );
        t.tick(HITMARK_SECS + 0.01);
        assert!(
            t.hurts[0].left > 0.0,
            "still up when a hitmarker would be gone"
        );
        t.tick(HURT_MARK_SECS);
        assert_eq!(t.hurts[0].left, 0.0, "and gone on its own clock");
    }

    /// **Two attackers on opposite sides are two arcs**, which is the whole
    /// of what hurt direction v1 is (`NOW.md` §0hrt item 2).
    ///
    /// Under v0 this test's second assertion read `8` — the latch kept one
    /// sector and the north attacker vanished the instant the south one
    /// fired. Asserted as a *set* rather than by slot, because which slot a
    /// direction lands in is `Toast::hurt`'s business and not a promise to
    /// anyone.
    #[test]
    fn two_attackers_are_two_arcs() {
        let mut t = Toast::default();
        t.hurt(0, 20);
        t.hurt(8, 20);
        let mut live: Vec<u8> = t
            .hurts
            .iter()
            .filter(|a| a.left > 0.0)
            .map(|a| a.from)
            .collect();
        live.sort_unstable();
        assert_eq!(
            live,
            vec![0, 8],
            "a blow from the north and one from the south are two threats \
             and must be two marks — under one arc the second overwrote the \
             first and the player turned toward whichever the sim happened \
             to resolve last"
        );
        // Each runs its own clock: the older one goes first, and the newer
        // one is still up after it does.
        t.tick(HURT_MARK_SECS * 0.5);
        t.hurt(4, 20);
        t.tick(HURT_MARK_SECS * 0.6);
        let live: Vec<u8> = t
            .hurts
            .iter()
            .filter(|a| a.left > 0.0)
            .map(|a| a.from)
            .collect();
        assert_eq!(
            live,
            vec![4],
            "the two older arcs ran out on their own clocks and the newer \
             one did not — a shared timer would have retired all three \
             together or none of them"
        );
    }

    /// A fourth direction evicts the **oldest**, never the newest.
    ///
    /// The one real choice in `Toast::hurt`'s third rule. The thing that
    /// just hit you is the thing you most need to know about, so a full
    /// ring must not refuse a new blow; and the arc with the least time
    /// left is the threat most likely to be dead, behind you, or already
    /// turned toward.
    #[test]
    fn a_full_ring_drops_the_oldest_and_never_the_newest() {
        let mut t = Toast::default();
        for i in 0..HURT_ARCS {
            t.hurt(i as u8 * 2, 20);
            // Stagger the clocks so "oldest" is a fact rather than a tie.
            t.tick(0.01);
            assert_eq!(
                t.hurts.iter().filter(|a| a.left > 0.0).count(),
                i + 1,
                "{} distinct bearings must open {} arcs",
                i + 1,
                i + 1
            );
        }
        // "Oldest" by the clock, not by slot: which slot a direction lands
        // in is `Toast::hurt`'s business, and reading it off the array order
        // would be this test agreeing with the implementation about a thing
        // neither of them promises.
        let oldest = t
            .hurts
            .iter()
            .min_by(|a, b| a.left.total_cmp(&b.left))
            .expect("the ring is never empty")
            .from;
        t.hurt(15, 20);
        let live: Vec<u8> = t
            .hurts
            .iter()
            .filter(|a| a.left > 0.0)
            .map(|a| a.from)
            .collect();
        assert_eq!(
            live.len(),
            HURT_ARCS,
            "the ring holds {HURT_ARCS} and a fourth blow must not grow it"
        );
        assert!(
            live.contains(&15),
            "the blow that just landed is the one that must be on screen"
        );
        assert!(
            !live.contains(&oldest),
            "sector {oldest} had the least time left and is the one that \
             should have gone; the ring dropped something else"
        );
    }

    /// The sim's integer bearing and this client's float one are the same
    /// bearing.
    ///
    /// **This is the gate the sector exists to earn.** `sim-core` may not
    /// call `atan2` (wall 1), so `combat::bearing_sector` decides sixteen
    /// sectors with four `i64` compares against scaled tangents, and there
    /// is no way to look at that function and see whether its quadrants are
    /// wired the right way round. `look::bearing_of` is the same question
    /// answered in floats, by the module that owns the axes — so the check
    /// is the angular error between them, which is boundary-safe (a sample
    /// sitting exactly on a sector edge may round either way and is still
    /// inside half a sector) and does not care how either one is spelled.
    ///
    /// Proven red: flipping the east sign in `bearing_sector` puts the
    /// error at 180° for every off-axis sample; swapping either of its two
    /// southern quadrant arms puts it past 45°.
    #[test]
    fn the_integer_bearing_and_the_float_bearing_are_the_same_bearing() {
        let half = 360.0 / sim_core::combat::HURT_SECTORS as f32 * 0.5;
        let mut n = 0;
        for dx in -20i64..=20 {
            for dz in -20i64..=20 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let sector = sim_core::combat::bearing_sector(dx * 137, dz * 137);
                assert!(
                    sector < sim_core::combat::HURT_SECTORS,
                    "sector {sector} is outside the domain the wire's four \
                     bits carry"
                );
                let want = crate::look::bearing_of(dx as f32, dz as f32);
                let got = sector as f32 * (360.0 / sim_core::combat::HURT_SECTORS as f32);
                let err = ((got - want + 180.0).rem_euclid(360.0) - 180.0).abs();
                assert!(
                    err <= half + 1e-3,
                    "({dx}, {dz}): the sim says sector {sector} ({got}°) and \
                     look::bearing_of says {want}° — {err}° apart, past the \
                     {half}° a sixteenth of a circle allows"
                );
                n += 1;
            }
        }
        assert_eq!(n, 41 * 41 - 1, "the sweep stopped early");
    }

    /// The arc lands where the attacker is on screen, not where they are in
    /// the world.
    ///
    /// The subtraction in [`hurt_arc_px`] is the whole point of `EV_HURT`
    /// carrying an absolute bearing, and it has two ways to be wrong that
    /// look identical at rest: the wrong sign (the mark mirrors as you turn)
    /// and the wrong zero (it sits a quarter-turn off). Facing four
    /// directions at one attacker separates both.
    #[test]
    fn the_arc_points_at_the_attacker_and_not_at_north() {
        let step = 360.0 / sim_core::combat::HURT_SECTORS as f32;
        let mid = HURT_ARC_MARKS / 2;
        // An attacker due east of us, sector 4 of 16.
        let sector = 4u8;
        let bearing = sector as f32 * step;
        for (facing, want, what) in [
            (bearing, (0.0, -HURT_RADIUS_PX), "looking straight at them"),
            (
                bearing - 90.0,
                (HURT_RADIUS_PX, 0.0),
                "they are on our right",
            ),
            (
                bearing + 90.0,
                (-HURT_RADIUS_PX, 0.0),
                "they are on our left",
            ),
            (bearing + 180.0, (0.0, HURT_RADIUS_PX), "they are behind us"),
        ] {
            let at = hurt_arc_px(sector, facing);
            let (x, y) = at[mid];
            assert!(
                (x - want.0).abs() < 0.01 && (y - want.1).abs() < 0.01,
                "{what}: the arc's middle block is at ({x:.2}, {y:.2}), \
                 wanted ({:.2}, {:.2}). Screen y grows DOWN, so straight \
                 ahead is negative.",
                want.0,
                want.1
            );
            // Every block is on the circle, and they are laid out in order
            // rather than piled at one end.
            for (i, &(bx, by)) in at.iter().enumerate() {
                let r = (bx * bx + by * by).sqrt();
                assert!(
                    (r - HURT_RADIUS_PX).abs() < 0.01,
                    "block {i} is {r} from the centre, not {HURT_RADIUS_PX}"
                );
            }
            let spread = (HURT_ARC_MARKS - 1) as f32 * HURT_ARC_STEP_DEG;
            assert!(
                spread > step,
                "the arc spans {spread}°, which is narrower than the {step}° \
                 sector it reports — it would claim precision the wire does \
                 not carry"
            );
        }
    }

    /// `E` outranks the swing and the swing fills the silence. Asserted
    /// here because it is an ORDERING, and an ordering is the one thing a
    /// compile cannot check — the browser shipped this as sixteen swept
    /// combinations in a gate that no longer exists.
    /// The charge warning. Ticks are the wire's unit and seconds are the
    /// player's; `TICK_HZ` does the conversion and is the sim's own.
    #[test]
    fn a_charge_warns_in_seconds() {
        let hz = sim_core::limits::TICK_HZ as u16;
        assert_eq!(charge_line(0), None, "no fuse is not a charge");
        assert_eq!(
            charge_line(hz * 8),
            Some("CHARGE PLANTED  ·  8s".to_string())
        );
        // A fuse about to blow must not read as already blown.
        assert_eq!(charge_line(1), Some("CHARGE PLANTED  ·  1s".to_string()));
        // And a part-second rounds up rather than down.
        assert_eq!(
            charge_line(hz + 1),
            Some("CHARGE PLANTED  ·  2s".to_string())
        );
    }

    /// The hearth readout. An empty hearth says nothing rather than "0 ×".
    #[test]
    fn a_hearth_lists_what_it_holds() {
        let cat = catalog_with_names(&[(3, "WOOD"), (4, "CLOTH")]);
        assert_eq!(stock_line(&[], &cat), None, "no rows must say nothing");
        assert_eq!(
            stock_line(&[(3, 0, 0)], &cat),
            None,
            "a zero row is not a holding"
        );
        assert_eq!(
            stock_line(&[(3, 120, 0)], &cat),
            Some("HEARTH: 120 × WOOD".to_string())
        );
        assert_eq!(
            stock_line(&[(3, 120, 0), (4, 5, 0)], &cat),
            Some("HEARTH: 120 × WOOD, 5 × CLOTH".to_string())
        );
        // A zero row between two live ones is skipped, not printed empty.
        assert_eq!(
            stock_line(&[(3, 120, 0), (4, 0, 0)], &cat),
            Some("HEARTH: 120 × WOOD".to_string())
        );
    }

    /// The grant toast names whose list moved, and a crew leave no longer
    /// reads as a guest pass.
    #[test]
    fn an_auth_says_whose_list_moved() {
        use sim_core::lock::{GRANT_FULL, GRANT_GUEST, GRANT_NONE};
        assert_eq!(auth_line(GRANT_FULL, true), "you're on the hearth's crew");
        assert_eq!(auth_line(GRANT_NONE, true), "you left the hearth's crew");
        assert_eq!(
            auth_line(GRANT_GUEST, true),
            "a guest code opens nothing at a hearth"
        );
        assert_eq!(auth_line(GRANT_FULL, false), "the lock remembers you");
        assert_eq!(
            auth_line(GRANT_GUEST, false),
            "the lock remembers you as a guest"
        );
    }

    /// Somebody's ground is always said, your own only with something to
    /// build in hand and nothing else saying it, and a foreign claim over
    /// yours still blocks.
    #[test]
    fn the_claim_chip_blocks_before_it_boasts() {
        let blocked = Some(("BUILDING BLOCKED", true));
        for yours in [false, true] {
            for builds in [false, true] {
                assert_eq!(claim_chip((yours, true), builds, true), blocked);
            }
        }
        let own = (true, false);
        assert_eq!(
            claim_chip(own, true, false),
            Some(("BUILDING PRIVILEGE", false))
        );
        assert_eq!(claim_chip(own, false, false), None);
        assert_eq!(claim_chip(own, true, true), None, "UPKEEP says it");
        assert_eq!(claim_chip((false, false), true, false), None);
    }

    /// The hand's line warns of a refusal, and a ladder is not refused.
    #[test]
    fn a_ladder_in_hand_is_not_warned_off_a_claim() {
        use sim_core::deploy::{ARCH_BOX, ARCH_LADDER};
        assert_eq!(claimed(true, Some(ARCH_LADDER)), "");
        for arch in [None, Some(ARCH_BOX)] {
            assert!(claimed(true, arch).contains("CLAIMED"));
            assert_eq!(claimed(false, arch), "");
        }
    }

    /// Upkeep v2's readout: the hours are the least billed material's, an
    /// empty hearth with a bill says it is decaying, and a day reads as one.
    #[test]
    fn the_safe_zone_chip_owns_up_to_hostility() {
        assert_eq!(safe_chip(false, false, 0, false), None);
        assert_eq!(
            safe_chip(false, false, 900, false),
            None,
            "far from the town it says nothing"
        );
        assert_eq!(
            safe_chip(true, true, 0, false),
            Some(("SAFE ZONE".to_string(), false))
        );
        assert_eq!(
            safe_chip(true, true, 0, true),
            Some(("SAFE ZONE · WEAPON HOLSTERED".to_string(), false))
        );
        let hz = sim_core::limits::TICK_HZ;
        assert_eq!(
            safe_chip(true, true, 102 * hz, false),
            Some(("HOSTILE · THE SENTRIES WILL FIRE 1:42".to_string(), true))
        );
        assert_eq!(
            safe_chip(true, true, 1, false),
            Some(("HOSTILE · THE SENTRIES WILL FIRE 0:01".to_string(), true)),
            "the last tick still warns"
        );
        // Within 200 m of the zone (Rust's rule), the warning before you
        // walk in.
        assert_eq!(
            safe_chip(false, true, 300 * hz, false),
            Some(("HOSTILE 5:00 · STAY OUT OF THE GATE".to_string(), true))
        );
    }

    #[test]
    fn a_hearth_says_how_long_its_base_lasts() {
        // The label's unit is the sim's period, which is one hour.
        assert_eq!(
            sim_core::deploy::UPKEEP_PERIOD_TICKS,
            3600 * sim_core::limits::TICK_HZ as u64,
            "an upkeep period stopped being an hour — relabel `periods_label`"
        );
        let cat = catalog_with_names(&[(3, "WOOD"), (4, "CLOTH")]);
        // Bills are a day's charge (wire v89).
        assert_eq!(
            stock_line(&[(3, 120, 240), (4, 50, 120)], &cat),
            Some("HEARTH: 120 × WOOD, 50 × CLOTH  ·  PROTECTED 10H".to_string()),
            "the cloth lasts ten periods and it runs out first"
        );
        assert_eq!(
            stock_line(&[(3, 600, 240)], &cat),
            Some("HEARTH: 600 × WOOD  ·  PROTECTED 2D 12H".to_string())
        );
        assert_eq!(
            stock_line(&[(3, 120, 240), (4, 0, 120)], &cat),
            Some("HEARTH: 120 × WOOD  ·  NOT PROTECTED — DECAYING".to_string()),
            "one billed material missing is a base already rotting"
        );
        assert_eq!(
            stock_line(&[(3, 0, 10)], &cat),
            Some("HEARTH: EMPTY  ·  NOT PROTECTED — DECAYING".to_string()),
            "an empty hearth with a bill is the reading that matters most"
        );
    }

    fn catalog_with_names(rows: &[(usize, &str)]) -> protocol::event::ItemCatalog {
        let mut c = protocol::event::ItemCatalog::EMPTY;
        let mut top = 0;
        for &(idx, name) in rows {
            c.set(idx, name.as_bytes(), protocol::ItemRow::EMPTY)
                .unwrap();
            top = top.max(idx);
        }
        c.count = (top + 1) as u16;
        c
    }

    /// The structure readout. `max == 0` must stay silent — that is the
    /// defs-not-arrived state, and a percentage over an unknown maximum is
    /// the lie `ClientCore::struct_hit`'s own doc warns against.
    #[test]
    fn a_struct_hit_reads_out_or_stays_quiet() {
        assert_eq!(struct_hit_line(0, 0), None, "no defs yet must say nothing");
        assert_eq!(struct_hit_line(900, 0), None, "…even with hp in hand");
        assert_eq!(
            struct_hit_line(875, 1750),
            Some("875/1750  ·  50%".to_string())
        );
        assert_eq!(struct_hit_line(0, 1750), Some("STRUCTURE DOWN".to_string()));
        // A wall one point from falling must not round to 0% and read as
        // down when it is still standing — the round is up for that reason.
        assert_eq!(
            struct_hit_line(1, 1750),
            Some("1/1750  ·  1%".to_string()),
            "a standing wall must never report 0%"
        );
        // And a full wall is 100%, not 101%.
        assert_eq!(
            struct_hit_line(1750, 1750),
            Some("1750/1750  ·  100%".to_string())
        );
        // hp above max is a server bug; clamp rather than print >100%.
        assert_eq!(
            struct_hit_line(9999, 1750),
            Some("1750/1750  ·  100%".to_string())
        );
    }

    /// The side label (hard/soft v0): says which face you are on for a
    /// sided piece, and nothing at all otherwise — a sideless shape must
    /// not read as "HARD" when the truth is "has no sides".
    #[test]
    fn the_side_line_names_the_face_or_stays_quiet() {
        use crate::ui::structure::{Store, Target};
        let t = |side| {
            Some(Target {
                store: Store::Piece,
                cx: 0,
                cz: 0,
                level: 0,
                loc: 2,
                row: 0,
                // Undamaged; this test is about the side label and nothing
                // else reads the band (wire v44).
                dmg: 0,
                hp: 10,
                hp_max: 10,
                side,
            })
        };
        assert_eq!(side_line(&t(Some(true))), "SOFT SIDE");
        assert_eq!(side_line(&t(Some(false))), "HARD SIDE");
        assert_eq!(side_line(&t(None)), "");
        assert_eq!(side_line(&None), "");
    }

    /// The kill-feed line, as a pure function of the pair the ring carries.
    /// Extracted so the sentence has a gate: the system around it needs a
    /// live `Net`, and a sentence assembled inside a Bevy system is one no
    /// headless test can read back (`ui::death`'s header, same argument).
    #[test]
    fn the_kill_feed_names_who_and_skips_our_own() {
        // A stranger killed by another stranger.
        let name = |id: u32| {
            if id == 4 {
                "Ash".to_string()
            } else {
                format!("#{id}")
            }
        };
        assert_eq!(kill_line(9, 4, name), Some("Ash killed #9".to_string()));
        // Self-inflicted, or the world: the ring gives killer == victim.
        assert_eq!(kill_line(9, 9, name), Some("#9 died".to_string()));
        // Ours never reaches the feed — the death SCREEN owns it, and the
        // same EV_DEATH feeds both.
        assert_eq!(kill_line_for(9, 4, 9, name), None);
        assert_eq!(kill_line_for(9, 9, 9, name), None);
    }

    #[test]
    fn e_outranks_the_swing_and_the_swing_fills_the_silence() {
        use crate::ui::interact::{Pick, SwingPick, Verb};
        use sim_core::terrain::Occupant;

        let silent = Pick::default();
        assert_eq!(
            silent.prompt(&protocol::ItemCatalog::EMPTY),
            "",
            "a whiffed E must say nothing"
        );

        // Where E is silent, the swing speaks.
        let at = |o: u8| SwingPick {
            occupant: o,
            ..Default::default()
        };
        assert_eq!(swing_prompt(&at(Occupant::Tree as u8)), "[LMB] CHOP TREE");
        assert_eq!(
            swing_prompt(&at(Occupant::BarrelSlot as u8)),
            "[LMB] SMASH BARREL"
        );
        // A blade at a carcass names the cut (§0ray 2).
        let carcass = SwingPick {
            carcass: Some(sim_core::mob::MOB_WOLF),
            bag: 9,
            ..Default::default()
        };
        assert_eq!(swing_prompt(&carcass), "[LMB] BUTCHER WOLF");

        // Where E has something, it wins — the caller takes E's string first
        // and never reaches the swing. This asserts E is non-empty for every
        // verb, which is the precondition that makes that `match` correct.
        for v in [Verb::Door, Verb::Bag, Verb::Box, Verb::Hearth] {
            let p = Pick {
                verb: v,
                ..Default::default()
            };
            assert!(
                !p.prompt(&protocol::ItemCatalog::EMPTY).is_empty(),
                "{v:?} must claim the prompt"
            );
        }

        // And a swing at nothing is silent rather than "[LMB] ".
        assert_eq!(swing_prompt(&at(0)), "");
        assert_eq!(swing_prompt(&at(Occupant::Rock as u8)), "");
    }

    /// The readout's WHERE. North is `+Z` and east is `-X`
    /// (`DECISIONS.md` 2026-08-15), a build cell is 3 m, and the distance is
    /// measured to the cell's centre — the same point every reach test on the
    /// sim side measures to.
    #[test]
    fn the_readout_names_where_the_wall_stands() {
        let half = sim_core::build::BUILD_CELL_M * 0.5;
        // Standing on cell (0,0)'s centre: cell (3,0) is 9 m due WEST
        // (+X), cell (0,3) is 9 m due north (+Z).
        assert_eq!(whereabouts(half, half, 3, 0), "W 9M");
        assert_eq!(whereabouts(half, half, 0, 3), "N 9M");
        assert_eq!(whereabouts(half, half, 3, 3), "NW 13M");
        // From the far side the bearing flips.
        let (px, pz) = (
            6.0 * sim_core::build::BUILD_CELL_M + half,
            6.0 * sim_core::build::BUILD_CELL_M + half,
        );
        assert_eq!(whereabouts(px, pz, 6, 3), "S 9M");
        assert_eq!(whereabouts(px, pz, 3, 6), "E 9M");
        // Underfoot must not panic or NaN; it reads as zero metres.
        assert!(whereabouts(half, half, 0, 0).ends_with("0M"));
    }

    /// The wall line keeps `struct_hit_line`'s honesty (composed, not
    /// restated), and the clock never says `0s` while it is live.
    #[test]
    fn the_pinned_lines_stay_honest() {
        assert_eq!(
            struct_readout(875, 0, "E 3M"),
            None,
            "no defs yet must pin nothing"
        );
        assert_eq!(
            struct_readout(875, 1750, "E 3M"),
            Some("875/1750  ·  50%  ·  E 3M".to_string())
        );
        assert_eq!(
            struct_readout(0, 1750, "E 3M"),
            Some("STRUCTURE DOWN  ·  E 3M".to_string())
        );
        assert_eq!(charge_readout(0.0, "NE 9M"), None, "a spent clock is gone");
        assert_eq!(charge_readout(-1.0, "NE 9M"), None);
        assert_eq!(
            charge_readout(0.2, "NE 9M"),
            Some("CHARGE  ·  1s  ·  NE 9M".to_string()),
            "about to blow is 1s, never 0s"
        );
        assert_eq!(
            charge_readout(7.01, "NE 9M"),
            Some("CHARGE  ·  8s  ·  NE 9M".to_string()),
            "a part-second rounds up, like the announce toast's"
        );
    }

    #[test]
    fn the_compass_walks_the_sims_bearing() {
        // Yaw 0 is +Z is north. Yaw turns the view LEFT (`look.rs`'s header),
        // and east is `-X`, so a quarter turn lands on WEST.
        // The tick nearest the middle: the wire's yaw is coarser than a
        // degree, so the heading is rarely a whole one.
        let middle = |yaw: f32| {
            let facing = crate::look::bearing_deg(yaw);
            (0..COMPASS_TICKS)
                .map(|k| tape_tick(facing, k))
                .min_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                .and_then(|(b, _)| tape_label(b))
        };
        assert_eq!(middle(0.0).as_deref(), Some("N"));
        assert_eq!(middle(std::f32::consts::FRAC_PI_2).as_deref(), Some("W"));
        assert_eq!(middle(std::f32::consts::PI).as_deref(), Some("S"));
        assert_eq!(
            middle(3.0 * std::f32::consts::FRAC_PI_2).as_deref(),
            Some("E")
        );
        // And it wraps rather than reading 360.
        assert_eq!(middle(std::f32::consts::TAU - 0.001).as_deref(), Some("N"));
    }

    /// The tape's pool covers the whole span at any heading — a tick
    /// short at either end is a gap that opens as the player turns — and
    /// its words are Rust's: letters on the eight points, numbers on the
    /// tens, nothing on the fives.
    #[test]
    fn the_tape_covers_its_span_and_says_rusts_words() {
        let span = crate::ui::death::COMPASS_HALF_SPAN_DEG;
        for tenth in 0..3600 {
            let facing = tenth as f32 * 0.1;
            let offs: Vec<f32> = (0..COMPASS_TICKS).map(|k| tape_tick(facing, k).1).collect();
            assert!(offs[0] <= -span, "{facing}: starts at {}", offs[0]);
            assert!(
                offs[COMPASS_TICKS - 1] >= span,
                "{facing}: ends at {}",
                offs[COMPASS_TICKS - 1]
            );
        }
        assert_eq!(tape_label(0).as_deref(), Some("N"));
        assert_eq!(tape_label(360).as_deref(), Some("N"));
        assert_eq!(tape_label(-45).as_deref(), Some("NW"));
        assert_eq!(tape_label(45).as_deref(), Some("NE"));
        assert_eq!(tape_label(40).as_deref(), Some("40"));
        assert_eq!(tape_label(350).as_deref(), Some("350"));
        assert_eq!(tape_label(35), None);
        // Faded out at the ends, solid through the middle.
        assert_eq!(tape_fade(0.0), 1.0);
        assert_eq!(tape_fade(span), 0.0);
    }

    // ---- the announce stack's geometry ----------------------------------
    //
    // **`NOW.md` §0tq's last bullet, and the merge-gate judge's ranked fix 3
    // of pass -12: nobody has looked at the arithmetic.** Three passes landed
    // announce work — the stack, the spill line, the rank and the `…+N more`
    // marker — and every one of them ended on the same sentence.
    //
    // What these gate is the part of "looking" that a person is BAD at and a
    // machine is good at: whether four boxes of a known size, placed at known
    // offsets in a window of a known height, land on top of each other or
    // on top of something else. What they deliberately do not gate is whether
    // the result reads well, which is a person's job and which `CLAUDE.md`
    // forbids automating for a reason it paid for once already.

    /// The height the client actually opens at.
    ///
    /// **Read off Bevy rather than written down as 720.** The client sets no
    /// `WindowPlugin` (`bin/gates.rs` overrides `AssetPlugin` and nothing
    /// else), so the window it gets is the dependency's default — and a
    /// `--capture` run pins itself windowed (`render/mod.rs`), which is why
    /// every PNG the probe has ever written is this tall. A literal here
    /// would keep passing through a Bevy bump that moved the default out from
    /// under the layout.
    fn opening_height_px() -> f32 {
        Window::default().resolution.physical_height() as f32
    }

    /// How far the lowest crosshair tick reaches below the aim point, px —
    /// at its widest, a kill's push, because the marker is the crosshair
    /// too and a prompt it lands on is a prompt in the way for that frame.
    fn crosshair_reach_px() -> f32 {
        (0..CROSSHAIR_TICKS.len())
            .map(|i| tick_offset(i, HIT_PUSH_KILL_PX).1 + CROSSHAIR_TICKS[i].3)
            .fold(f32::MIN, f32::max)
    }

    /// The stack sits on the hotbar and stays under the prompt. Every box
    /// is measured in px off the bottom at the window the client opens at.
    #[test]
    fn the_stack_sits_on_the_hotbar_under_the_prompt() {
        let h = opening_height_px();
        let pct = |p: f32| p / 100.0 * h;
        let toast_box = line_box_px(TOAST_FONT_PX);

        // The prompt stays off the crosshair: text over the aim point is
        // text in the way of the thing it describes.
        let crosshair_bottom = pct(CROSSHAIR_CENTRE_PCT) + crosshair_reach_px();
        let prompt_top = pct(PROMPT_TOP_PCT);
        assert!(
            prompt_top > crosshair_bottom,
            "the prompt sits on the crosshair: prompt {prompt_top} vs tick {crosshair_bottom}"
        );

        // The newest row clears the hotbar and the ammo count beside it.
        let ammo_top = HOTBAR_BOTTOM_PX + HOTBAR_CELL_PX + 8.0 + line_box_px(22.0);
        assert!(
            toast_row_bottom_px(0) >= ammo_top,
            "row 0 sits on the hotbar's ammo count: {} vs {ammo_top}",
            toast_row_bottom_px(0)
        );

        // Rows climb, one whole line box at a time.
        assert!(
            TOAST_PITCH_PX >= toast_box,
            "a row's box ({toast_box} px) is taller than the step to the next ({TOAST_PITCH_PX} px)"
        );
        for row in 1..TOAST_LINES {
            assert!(
                toast_row_bottom_px(row) > toast_row_bottom_px(row - 1),
                "row {row} is not above row {}",
                row - 1
            );
        }

        // The readout clears the highest row the cap can hold.
        let last_row_top = toast_row_bottom_px(TOAST_LINES - 1) + toast_box;
        assert!(
            readout_bottom_px() >= last_row_top,
            "the readout overlaps the highest row: {} vs {last_row_top}",
            readout_bottom_px()
        );

        // And the whole stack stays under the prompt.
        let stack_top = h - (readout_bottom_px() + toast_box);
        let prompt_bottom = prompt_top + line_box_px(PROMPT_FONT_PX);
        assert!(
            stack_top > prompt_bottom,
            "the stack climbs into the prompt: stack top {stack_top} vs prompt bottom {prompt_bottom}"
        );
    }

    /// **Every row the cap holds must be a row something can be seen in.**
    /// [`TOAST_LINES`] and [`TOAST_ROW_DIM`] multiply, and nothing said so:
    /// at the shipped 4 × 0.16 the deepest row draws at 0.52, but at 7 rows
    /// it is 0.04 and at 8 it is exactly zero — a queue that accepts a line,
    /// counts it as delivered and renders it invisible, which is worse than
    /// the drop it replaced because `dropped` would not move either.
    ///
    /// The floor asserted is *greater than zero*, not a legibility number.
    /// Whether 0.52 is dim enough to read is a look, and a look is the
    /// operator's — this is only the half that can be wrong arithmetically.
    #[test]
    fn every_row_the_cap_holds_can_be_seen() {
        for row in 0..TOAST_LINES {
            assert!(
                toast_row_dim(row) > 0.0,
                "row {row} of {TOAST_LINES} draws at alpha {} — the cap holds \
                 a line nothing can show",
                toast_row_dim(row)
            );
        }
        // Newest brightest, and each step a real step: equal rows are the
        // paragraph `TOAST_ROW_DIM` exists to break up.
        assert_eq!(toast_row_dim(0), 1.0, "the newest line is undimmed");
        for row in 1..TOAST_LINES {
            assert!(
                toast_row_dim(row) < toast_row_dim(row - 1),
                "row {row} is not dimmer than the newer row before it"
            );
        }
    }

    /// The spawns read the geometry rather than computing their own spot.
    #[test]
    fn the_spawn_reads_the_geometry_rather_than_recomputing_it() {
        let src = include_str!("hud.rs");
        // Needles assembled at runtime so this test does not match itself.
        let placed = ["Val::", "Px("].concat();
        let raw = ["TOAST_", "BOTTOM_PX"].concat();
        for (n, line) in src.lines().enumerate() {
            assert!(
                !(line.contains(&placed) && line.contains(&raw)),
                "hud.rs:{} computes its own row spot — call \
                 toast_row_bottom_px/readout_bottom_px instead:\n  {}",
                n + 1,
                line.trim()
            );
        }
        assert!(src.contains(&["Val::Px(toast_row_", "bottom_px(row))"].concat()));
        assert!(src.contains(&["Val::Px(readout_", "bottom_px())"].concat()));
    }
}
