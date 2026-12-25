//! The island map: the palette, the hillshade, and the two positional facts
//! that make it right side up.
//!
//! Ported from `web/src/map.js`, and pure for its reasons plus one of its
//! own — **the whole file is positional payload**. `CLAUDE.md` is explicit
//! that a byte-golden is blind to what a field means and that positional
//! payloads are where the reference ecosystem actually bled; a map has no
//! golden at all, and getting a sign wrong produces a picture that is right
//! about everything and upside down. So [`paint`] is a function a headless
//! test can call and read the pixels back out of.
//!
//! ## The palette is a claim, not a starting point
//!
//! Read off the reference `mapraw.jpg`, the one reference frame that is a map
//! and nothing else. The four ground colours are close in VALUE and far apart
//! in HUE deliberately: the reference map reads as terrain because relief does
//! the work and the biome tint is a wash over it, so a palette with strong
//! value contrast would fight the hillshade and flatten the island. Water is
//! the exception and is meant to be — a coastline you cannot find at a glance
//! is the whole failure this screen exists to fix.

use protocol::event::WireBag;
use sim_core::build::BUILD_CELL_M;
use sim_core::deploy::{BagAnchor, DeployContent, DeployRec, ARCH_BAG, ARCH_HEARTH, BAG_CAP};
use sim_core::movement::POS_XZ_Q;
use sim_core::terrain::{self, Haven, ISLAND_SIZE, MINOR_SITES, SEA_LEVEL};

/// Metres per grid square. 4096 / 256 = 16 squares a side.
pub const GRID_M: f32 = 256.0;
/// Grid squares per side.
pub const GRID_COLS: usize = (ISLAND_SIZE / GRID_M) as usize;

/// A column's letters, west to east: `A`…`Z`, then `AA`, `AB`… as the
/// reference game labels its bigger maps. Computed rather than a fixed string
/// so a bigger island gets more columns instead of an index past the end.
pub fn grid_letters(col: usize) -> String {
    let mut n = col + 1;
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(b'A' + (n % 26) as u8);
        n /= 26;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// How deep the water ramp runs before it is all floor colour, metres.
pub const DEEP_M: f32 = 12.0;

/// Beach and dune.
pub const SAND: [f32; 3] = [203.0, 185.0, 148.0];
/// The desert's sand, warmer: what [`SAND`] goes to as the ground dries
/// (`terrain::aridity`), as the world's own sand does (`ground_splat`).
pub const DESERT: [f32; 3] = [214.0, 170.0, 104.0];
/// The Verdigris: ash and dead ground, a dark green-black — what every
/// identity goes to by the ground's corruption (`terrain::fel`), as the
/// world's own ground does (`ground_splat`).
pub const FEL_GROUND: [f32; 3] = [46.0, 70.0, 42.0];
/// The snow that lies all year (`terrain::cold`), as the world's own ground
/// wears it (`ground_splat`): a cool white, blue against the haven's warm
/// fill so the island's authored destination never reads as a snowfield —
/// but under ten bluer than red, the line past which the map reads as sea.
pub const SNOW_GROUND: [f32; 3] = [222.0, 226.0, 230.0];
/// How far a fully corrupted pixel goes toward [`FEL_GROUND`]: the base map's
/// heart and the spread's overlay ([`paint_blight`]) share it, so the two
/// cannot drift apart.
pub const FEL_MIX: f32 = 0.85;
/// The hot spots on the overlay: a brighter, sicker green than the ash, so a
/// burning haven pad reads apart from the creep around it.
pub const FEL_HOT: [f32; 3] = [86.0, 132.0, 46.0];
/// Open meadow.
pub const GRASS: [f32; 3] = [109.0, 140.0, 74.0];
/// Forest litter: the same green, darker — how the reference separates wooded
/// from open ground without a second hue.
pub const LITTER: [f32; 3] = [78.0, 107.0, 58.0];
/// Rock: the alpine band and every cliff the splat law vetoes to rock.
pub const ROCK: [f32; 3] = [168.0, 152.0, 120.0];
/// The shelf, just off the beach.
pub const SEA_SHALLOW: [f32; 3] = [47.0, 106.0, 142.0];
/// Open water at [`DEEP_M`] and below.
pub const SEA_DEEP: [f32; 3] = [23.0, 50.0, 74.0];

/// The road SURFACE. **A near-NEUTRAL pale, and the neutrality is half the
/// argument.**
///
/// The four ground colours above spend two channels on purpose — hue to
/// separate the identities, value held close so the hillshade does the work.
/// That leaves exactly one channel unspent, and it is the one that says *not
/// ground*: every biome colour here is saturated and nothing else on the
/// island is. So a desaturated ribbon reads as an authored route over sand,
/// grass, litter and rock alike, without taking a hue that would read as a
/// fifth biome.
///
/// It is the LIGHT half of a light-surface-in-dark-casing pair
/// ([`ROAD_CASING`]), which is the other half of the argument and the one
/// this island forces: the ring hugs the coast, so the road spends most of
/// its length on [`SAND`] and still has to cross [`LITTER`]. Warm rather than
/// dead grey (`r > g > b`) because a blue-grey beside a beach reads as wet
/// and the eye starts looking for a river.
///
/// **Mid, not pale, and a gate is why.** The first draft of this pair put the
/// surface at `[206, 198, 184]` — nearly white, for maximum contrast against
/// grass — and `marker_fills_are_not_the_ground_palette` went red: the haven's
/// fill is `[232, 228, 218]`, so the island's one authored destination would
/// have vanished on the road that leads to it, which is exactly where its
/// marker stands. The casing below is what actually carries the road's
/// legibility; the surface only has to not be the ground, so it can afford to
/// sit where nothing else does.
pub const ROAD: [f32; 3] = [180.0, 172.0, 158.0];

/// The road CASING: the dark line the grow pass draws just outside the
/// surface.
///
/// Darker than every ground colour — [`LITTER`] is the darkest at luma 93 and
/// this is 68 — so the pair contains both extremes of the palette's value
/// range and cannot lose against either end of it. That is the whole job: a
/// single-tone road has to pick a fight with sand or with forest litter, and
/// on this island the ring road crosses both.
pub const ROAD_CASING: [f32; 3] = [74.0, 68.0, 61.0];

/// How much of [`ROAD`] the SHOULDER takes, against the ground it crosses.
///
/// **Not a taste call — it is what makes the ribbon a surface rather than a
/// drawn line.** The ring's carriageway is `ROAD_HALF_W * 2` = 8 m and the shoulder
/// 14 m; at this map's 4 m pixel that is two pixels and three and a half. Half,
/// so the two bands the terrain actually has stay legibly different, which is
/// also what a shoulder is on the ground: road, thinning.
pub const ROAD_SHOULDER_MIX: f32 = 0.5;

/// The shoulder is a BLEND and the grow is a fraction, refused at compile
/// time rather than in a test.
///
/// Both ends are silent failures that leave every road gate green. A mix of 0
/// paints nothing but the one-pixel carriageway and the ribbon breaks into
/// dashes; a mix of 1 makes the shoulder the road and deletes the distinction
/// the terrain actually has. A grow of 0 removes the widening — the only
/// reason the road is legible at map scale — and a grow of 1 makes the casing
/// as strong as the surface, so the road reads as a dark line with a light
/// core rather than as a surface with an edge.
const _: () = {
    assert!(ROAD_SHOULDER_MIX > 0.0 && ROAD_SHOULDER_MIX < 1.0);
    assert!(ROAD_GROW > 0.0 && ROAD_GROW <= 1.0);
};

/// How much coverage a road pixel hands to the pixel beside it.
///
/// The road is drawn wider than scale, which is what every printed map does
/// and the only reason a road symbol is legible at all — see [`paint`]. One
/// pixel of grow at this strength turns a 1–3 px ribbon into a 3–5 px one
/// with a casing, and the strength is below 1 so the casing reads as an edge
/// rather than as more road.
pub const ROAD_GROW: f32 = 0.85;

/// The hillshade's light, as a unit vector in world axes (**x WEST**, y up,
/// z north).
///
/// Up and to the LEFT of the image, which is north-west — the convention
/// every printed relief map uses and the one `mapraw.jpg` follows. The map's
/// north is `+z` and its east is `-x` (`DECISIONS.md` 2026-08-15 — the same
/// call the compass strip rests on), so north-west in world axes is
/// `+x, +z` and **both terms here are positive**.
///
/// Both signs are the bearing readout's fact restated in a second place,
/// which is why they moved in the 2026-08-15 commit rather than after it: a
/// map whose x term flipped and whose light did not would be lit from the
/// north-EAST, and nothing but a person looking at it would say so.
pub const LIGHT: [f32; 3] = [0.5, std::f32::consts::FRAC_1_SQRT_2, 0.5];

/// The lambert term becomes a gain: `SHADE_FLOOR + SHADE_GAIN * lambert`,
/// clamped.
///
/// **Derived, not chosen.** Flat ground has normal `(0, 1, 0)` and therefore
/// lambert `LIGHT[1]`, and flat ground must come out at the palette's own
/// colour — that is what makes the palette above a measurable claim. So
/// `floor + gain * LIGHT[1] == 1`. Fixing the gain at 0.6 (enough that a 20 m
/// ridge reads, little enough that a cliff face reaches the clamp rather than
/// black) gives the floor. The identity is asserted below rather than
/// computed here, so the assertion is not a tautology.
/// `map.js` carries this as `0.5757359312880714`, which is the `f64` the
/// identity gives. This is that number at `f32`, which is the precision the
/// browser's own canvas fill sees it at anyway.
pub const SHADE_GAIN: f32 = 0.6;
pub const SHADE_FLOOR: f32 = 0.575_735_9;
pub const SHADE_CLAMP: (f32, f32) = (0.45, 1.35);

/// The grid square a world position is in — `"H11"`, or `""` off the island.
///
/// Columns are letters west to east; rows are numbers north to south from 1.
/// **Both directions are load-bearing and both count DOWN**: our north is
/// `+z` and our east is `-x` (`DECISIONS.md` 2026-08-15), so row 1 is the
/// `+z` edge and column A is the `+x` edge — the same two flips [`paint`]
/// applies to the image, which is why they live in one file.
pub fn grid_label(x: f32, z: f32) -> String {
    if !(0.0..ISLAND_SIZE).contains(&x) || !(0.0..ISLAND_SIZE).contains(&z) {
        return String::new();
    }
    let col = (((ISLAND_SIZE - x) / GRID_M) as usize).min(GRID_COLS - 1);
    let row = (((ISLAND_SIZE - z) / GRID_M) as usize).min(GRID_COLS - 1);
    grid_cell_label(col, row)
}

/// The label a grid CELL carries — `"A1"` at the north-west corner,
/// `"P16"` at the south-east.
///
/// **Split out of [`grid_label`] rather than duplicated, and that is the
/// point of it existing at all.** The map screen prints this in all 256
/// cells and the readout above the island prints the one the player is
/// standing in; a second copy of `letter` + `row + 1` in the render layer is
/// the hand-kept mirror `CLAUDE.md` records going stale twice, and the way it
/// would fail here is the worst available: every cell labelled, the player's
/// readout labelled, and the two disagreeing by one about which square you
/// are in — a map that is right about everything and lies when you read it
/// out to somebody.
///
/// Column and row both count from the north-west, which is `+x, +z` in world
/// axes (`DECISIONS.md` 2026-08-15) — see [`grid_label`], which applies the
/// two flips, and [`paint`], which applies the same two to the image.
///
/// Letters are the horizontal axis and numbers the vertical, which is the
/// reference game's convention too (Devblog 181: *"lettered along the
/// horizontal axis, and numbered along the vertical axis"*) and therefore
/// the one a player arriving from it can already read.
pub fn grid_cell_label(col: usize, row: usize) -> String {
    let letters = grid_letters(col.min(GRID_COLS - 1));
    format!("{letters}{}", row.min(GRID_COLS - 1) + 1)
}

/// Where a world position lands on a `size`-pixel map, in pixels.
///
/// By continuous EXTENT, where [`paint`]'s flip is by sample INDEX — and the
/// only thing that makes the two agree is where the samples sit. See
/// [`paint`].
pub fn world_to_map(x: f32, z: f32, size: usize) -> (f32, f32) {
    let s = size as f32;
    (
        // East is -x and image columns grow east, so this flips too — a
        // north-up map has east on the right only if east is `-x`.
        (ISLAND_SIZE - x) / ISLAND_SIZE * s,
        // North is +z and image rows grow south, so this flips.
        (ISLAND_SIZE - z) / ISLAND_SIZE * s,
    )
}

/// [`world_to_map`] backwards, for a fraction (`size` 1): the world XZ a
/// point on the map names.
pub fn map_to_world(fx: f32, fy: f32) -> (f32, f32) {
    (ISLAND_SIZE * (1.0 - fx), ISLAND_SIZE * (1.0 - fy))
}

/// The map screen's camera: how far in, and which point of the island sits
/// at the middle of the window. Everything is a fraction of the island
/// (`world_to_map(.., 1)`) or a UI pixel, so the render layer only copies
/// numbers onto nodes.
///
/// The island fits the window's short side at zoom 1, the whole of it on
/// screen with sea either side (the reference's fully zoomed-out map), and
/// the wheel takes it to [`ZOOM_MAX`]. Zoom is about a point: the spot under
/// the crosshair stays under it while the island grows ([`Self::zoom_about`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MapView {
    /// The zoom drawn this frame, easing toward [`Self::target`].
    pub zoom: f32,
    /// Where the wheel asked the zoom to go.
    pub target: f32,
    /// The island fraction at the window's centre.
    pub cx: f32,
    pub cy: f32,
}

/// Zoomed all the way out: the island fits the window.
pub const ZOOM_MIN: f32 = 1.0;
/// Zoomed all the way in. The texture is 4 m a pixel ([`GRID_M`] / 64), so
/// at 4× a 1080-line window draws about eight screen pixels to a texel,
/// which is the most it can carry before the terrain goes to mush.
pub const ZOOM_MAX: f32 = 4.0;
/// One wheel notch multiplies the zoom by this.
pub const ZOOM_STEP: f32 = 1.25;
/// How fast the drawn zoom closes on the asked one, per second (the rate of
/// an exponential approach: a notch is 90% done in about a sixth of a second).
pub const ZOOM_EASE: f32 = 14.0;
/// How near a click has to land to a mark, in UI pixels on screen: the
/// badge's own size, whatever the zoom.
pub const PIN_PICK_PX: f32 = 12.0;

impl Default for MapView {
    fn default() -> Self {
        Self {
            zoom: ZOOM_MIN,
            target: ZOOM_MIN,
            cx: 0.5,
            cy: 0.5,
        }
    }
}

impl MapView {
    /// The island's side on screen, UI px, in a `w × h` window.
    pub fn side(&self, w: f32, h: f32) -> f32 {
        w.min(h).max(1.0) * self.zoom
    }

    /// Where the island's top-left corner sits, and its side, UI px.
    pub fn rect(&self, w: f32, h: f32) -> (f32, f32, f32) {
        let side = self.side(w, h);
        (w * 0.5 - self.cx * side, h * 0.5 - self.cy * side, side)
    }

    /// The island fraction under screen point `(sx, sy)`. Off the island is
    /// outside `0..1`, and is left there for the caller to clamp.
    pub fn to_frac(&self, w: f32, h: f32, sx: f32, sy: f32) -> (f32, f32) {
        let (l, t, side) = self.rect(w, h);
        ((sx - l) / side, (sy - t) / side)
    }

    /// The screen point an island fraction is drawn at.
    pub fn to_screen(&self, w: f32, h: f32, fx: f32, fy: f32) -> (f32, f32) {
        let (l, t, side) = self.rect(w, h);
        (l + fx * side, t + fy * side)
    }

    /// A click's reach as an island fraction ([`Pins::hit_within`]).
    pub fn pick_frac(&self, w: f32, h: f32) -> f32 {
        PIN_PICK_PX / self.side(w, h)
    }

    /// Keep the island on screen: along an axis where it is wider than the
    /// window its edge may not come inside the window's, and along one where
    /// it is narrower it sits in the middle.
    pub fn clamp(&mut self, w: f32, h: f32) {
        let side = self.side(w, h);
        let axis = |c: f32, span: f32| {
            let half = span * 0.5 / side;
            if half >= 0.5 {
                0.5
            } else {
                c.clamp(half, 1.0 - half)
            }
        };
        self.cx = axis(self.cx, w);
        self.cy = axis(self.cy, h);
    }

    /// Set the zoom to `zoom`, keeping the island point under screen point
    /// `(sx, sy)` where it is (then clamped, which can nudge it at an edge).
    pub fn zoom_about(&mut self, w: f32, h: f32, sx: f32, sy: f32, zoom: f32) {
        let (fx, fy) = self.to_frac(w, h, sx, sy);
        self.zoom = zoom.clamp(ZOOM_MIN, ZOOM_MAX);
        let side = self.side(w, h);
        // The new corner puts (fx, fy) back under (sx, sy); the centre
        // follows from the corner.
        self.cx = (w * 0.5 - (sx - fx * side)) / side;
        self.cy = (h * 0.5 - (sy - fy * side)) / side;
        self.clamp(w, h);
    }

    /// `notches` of the wheel (fractional for a trackpad) on the target.
    pub fn wheel(&mut self, notches: f32) {
        self.target = (self.target * ZOOM_STEP.powf(notches)).clamp(ZOOM_MIN, ZOOM_MAX);
    }

    /// One frame of the ease: the drawn zoom closes on the target about
    /// screen point `(sx, sy)`. Snaps the last hair so it settles.
    pub fn ease(&mut self, w: f32, h: f32, sx: f32, sy: f32, dt: f32) {
        if self.zoom == self.target {
            return;
        }
        let k = 1.0 - (-ZOOM_EASE * dt.max(0.0)).exp();
        let mut z = self.zoom + (self.target - self.zoom) * k;
        if (z - self.target).abs() < 0.002 {
            z = self.target;
        }
        self.zoom_about(w, h, sx, sy, z);
    }

    /// Slide the island by `(dx, dy)` screen px (a drag: it follows the
    /// mouse), clamped.
    pub fn pan_px(&mut self, w: f32, h: f32, dx: f32, dy: f32) {
        let side = self.side(w, h);
        self.cx -= dx / side;
        self.cy -= dy / side;
        self.clamp(w, h);
    }

    /// Centre on island fraction `(fx, fy)` as far as the clamp allows.
    pub fn centre_on(&mut self, w: f32, h: f32, fx: f32, fy: f32) {
        self.cx = fx;
        self.cy = fy;
        self.clamp(w, h);
    }
}

/// How many marks a player can put on their map (Rust's five): the wire's
/// cap, since a teammate is shown the whole set (`protocol::pins`, v157).
pub const PINS_MAX: usize = protocol::PINS_MAX;

/// How close a click must land to a mark to mean that mark, as a fraction
/// of the map's side: about the badge's own size at 640 px.
pub const PIN_PICK_FRAC: f32 = 0.018;

/// The colours a mark cycles through, sRGB bytes; the first is every new
/// mark's. Amber first because that is what a mark was before it had a
/// choice, and no red: the player's arrow is the one red thing on the map
/// (`render::map::PLAYER_INK`).
pub const PIN_COLOURS: [[u8; 3]; 6] = [
    [255, 184, 56],  // amber
    [140, 224, 90],  // green
    [102, 191, 255], // sky
    [199, 140, 255], // violet
    [255, 148, 199], // rose
    [242, 242, 235], // white
];
const _: () = assert!(PIN_COLOURS.len() == protocol::PIN_COLOURS as usize);

/// The pictures a mark cycles through: `None` is its number, the rest are
/// white silhouettes from the icon atlas (`ui::icons::STEMS`), tinted dark
/// on the mark's colour. Item pictures are full-colour and would not tint.
pub const PIN_ICONS: [Option<&str>; 6] = [
    None,
    Some("ui_star"),
    Some("map_hearth"),
    Some("backpack"),
    Some("ui_lock"),
    Some("ui_clock"),
];
const _: () = assert!(PIN_ICONS.len() == protocol::PIN_ICONS as usize);

/// A mark's label, characters. Short, because it prints under a 16 px badge.
pub const PIN_LABEL_MAX: usize = protocol::PIN_LABEL_MAX;

/// What a label prints as on the compass: the reference's three characters
/// (*"slimmed down to three characters when displayed on the compass"*,
/// `reference/MAP.md` §3).
pub const PIN_COMPASS_CHARS: usize = 3;

/// How a mark looks: its colour, its picture and its label, as indexes into
/// [`PIN_COLOURS`] and [`PIN_ICONS`] and ASCII bytes. Shown to the team as
/// it is (`Pins::wire`, [`Self::from_wire`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PinStyle {
    pub colour: u8,
    pub icon: u8,
    label: [u8; PIN_LABEL_MAX],
    label_len: u8,
}

impl PinStyle {
    /// The colour, sRGB bytes.
    pub fn rgb(&self) -> [u8; 3] {
        PIN_COLOURS[self.colour as usize % PIN_COLOURS.len()]
    }

    /// The picture's icon stem, or `None` for the mark's number.
    pub fn icon_stem(&self) -> Option<&'static str> {
        PIN_ICONS[self.icon as usize % PIN_ICONS.len()]
    }

    /// The label as typed, trailing space and all (the composer draws it).
    pub fn label_raw(&self) -> &str {
        // Only `push_label` writes it, and it takes printable ASCII only.
        std::str::from_utf8(&self.label[..self.label_len as usize]).unwrap_or("")
    }

    /// The label, or empty for none.
    pub fn label(&self) -> &str {
        self.label_raw().trim_end()
    }

    /// The label on the compass: its first three characters.
    pub fn compass_label(&self) -> &str {
        let l = self.label();
        l[..l.len().min(PIN_COMPASS_CHARS)].trim_end()
    }

    /// Type one character: printable ASCII, upper-cased like every other
    /// name on the map, no leading space, at most [`PIN_LABEL_MAX`]. False
    /// when it was refused.
    pub fn push_label(&mut self, c: char) -> bool {
        let len = self.label_len as usize;
        let ok = (c.is_ascii_graphic() || (c == ' ' && len > 0)) && len < PIN_LABEL_MAX;
        if ok {
            self.label[len] = c.to_ascii_uppercase() as u8;
            self.label_len += 1;
        }
        ok
    }

    /// A teammate's mark's look off the wire: its colour and picture, and its
    /// label typed in the way [`Self::push_label`] takes one, so it is
    /// upper-cased like every other name on the map.
    pub fn from_wire(pin: &protocol::WirePin) -> Self {
        let mut s = Self {
            colour: pin.colour % PIN_COLOURS.len() as u8,
            icon: pin.icon % PIN_ICONS.len() as u8,
            ..Self::default()
        };
        for c in pin.label().chars() {
            s.push_label(c);
        }
        s
    }

    /// Rub out the last character. False when there was none. The byte is
    /// zeroed too, so two looks with the same label compare equal.
    pub fn pop_label(&mut self) -> bool {
        let Some(len) = self.label_len.checked_sub(1) else {
            return false;
        };
        self.label[len as usize] = 0;
        self.label_len = len;
        true
    }
}

/// `i + step` around a ring of `n`, either way.
fn cycled(i: u8, step: i32, n: usize) -> u8 {
    (i as i32 + step).rem_euclid(n as i32) as u8
}

/// The marks a player put on their own map: world XZ and how each looks,
/// oldest first, for one island (`seed`) — a new island starts with none.
/// Not saved; the team sees them (`Self::wire`, [`PinShare`]), nobody else.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pins {
    seed: u64,
    at: [(f32, f32); PINS_MAX],
    style: [PinStyle; PINS_MAX],
    len: usize,
}

impl Pins {
    /// The island these marks were made on.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Forget the marks if they were made on another island.
    pub fn for_seed(&mut self, seed: u64) {
        if self.seed != seed {
            *self = Self {
                seed,
                ..Self::default()
            };
        }
    }

    /// The marks, oldest first, world XZ.
    pub fn marks(&self) -> &[(f32, f32)] {
        &self.at[..self.len]
    }

    /// How each of [`Self::marks`] looks, in the same order.
    pub fn styles(&self) -> &[PinStyle] {
        &self.style[..self.len]
    }

    /// The mark under map fraction `(fx, fy)`, if any: the nearest within
    /// [`PIN_PICK_FRAC`] on both axes, and the newest of a tie — it is the
    /// one drawn on top, so it is the one a click on the pile means.
    pub fn hit(&self, fx: f32, fy: f32) -> Option<usize> {
        self.hit_within(fx, fy, PIN_PICK_FRAC)
    }

    /// [`Self::hit`] with the reach `r` given, as a map fraction: the zoomed
    /// map keeps the reach the size of the badge ON SCREEN, so it shrinks
    /// as the island grows ([`MapView::pick_frac`]).
    pub fn hit_within(&self, fx: f32, fy: f32, r: f32) -> Option<usize> {
        let mut best: Option<(usize, f32)> = None;
        for (i, &(x, z)) in self.marks().iter().enumerate() {
            let (mx, my) = world_to_map(x, z, 1);
            let d = (mx - fx).abs().max((my - fy).abs());
            if d < r && best.is_none_or(|(_, b)| d <= b) {
                best = Some((i, d));
            }
        }
        best.map(|(i, _)| i)
    }

    /// A right click at map fraction `(fx, fy)`: take away the mark under
    /// it, or put one there — dropping the oldest when all five are down.
    /// A mark's look travels with it when an older one goes.
    pub fn toggle(&mut self, fx: f32, fy: f32) {
        self.toggle_within(fx, fy, PIN_PICK_FRAC);
    }

    /// [`Self::toggle`] with the reach given ([`Self::hit_within`]).
    pub fn toggle_within(&mut self, fx: f32, fy: f32, r: f32) {
        if let Some(i) = self.hit_within(fx, fy, r) {
            self.at.copy_within(i + 1..self.len, i);
            self.style.copy_within(i + 1..self.len, i);
            self.len -= 1;
            return;
        }
        if self.len == PINS_MAX {
            self.at.copy_within(1.., 0);
            self.style.copy_within(1.., 0);
            self.len -= 1;
        }
        self.at[self.len] = map_to_world(fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0));
        self.style[self.len] = PinStyle::default();
        self.len += 1;
    }

    /// Mark `i`'s look (the default past the end).
    pub fn style(&self, i: usize) -> PinStyle {
        self.styles().get(i).copied().unwrap_or_default()
    }

    /// Mark `i`'s look, to change it; `None` past the end.
    pub fn style_mut(&mut self, i: usize) -> Option<&mut PinStyle> {
        self.style[..self.len].get_mut(i)
    }

    /// Step mark `i` round [`PIN_COLOURS`], either way.
    pub fn cycle_colour(&mut self, i: usize, step: i32) {
        if let Some(s) = self.style_mut(i) {
            s.colour = cycled(s.colour, step, PIN_COLOURS.len());
        }
    }

    /// Step mark `i` round [`PIN_ICONS`], either way.
    pub fn cycle_icon(&mut self, i: usize, step: i32) {
        if let Some(s) = self.style_mut(i) {
            s.icon = cycled(s.icon, step, PIN_ICONS.len());
        }
    }

    /// The nearest mark to world `(x, z)`: its number (1-based, oldest
    /// first), how it looks, how far in metres and its compass bearing in
    /// degrees.
    pub fn nearest(&self, x: f32, z: f32) -> Option<(usize, PinStyle, f32, f32)> {
        self.marks()
            .iter()
            .enumerate()
            .map(|(i, &(mx, mz))| {
                let (dx, dz) = (mx - x, mz - z);
                (i, (dx * dx + dz * dz).sqrt(), dx, dz)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, d, dx, dz)| (i + 1, self.style[i], d, crate::look::bearing_of(dx, dz)))
    }

    /// The whole set as the team is shown it (`ActionMsg::Pins`, v157): each
    /// mark to the whole metre it is in, held on the island, with its
    /// colour, picture and label (trimmed).
    pub fn wire(&self) -> protocol::PinSet {
        let m = |v: f32| (v.max(0.0) as u32).min(protocol::PIN_POS_MAX_M as u32) as u16;
        let mut set = protocol::PinSet::NONE;
        for (&(x, z), s) in self.marks().iter().zip(self.styles()) {
            // `push_label` takes printable ASCII only, so a label always fits.
            if let Some(p) = protocol::WirePin::new(m(x), m(z), s.colour, s.icon, s.label()) {
                set.push(p);
            }
        }
        set
    }
}

/// Where a teammate's mark stands, world XZ: the middle of its metre, as a
/// mate's dot is drawn (`render::map::mates`).
pub fn wire_pin_at(pin: &protocol::WirePin) -> (f32, f32) {
    (f32::from(pin.x_m) + 0.5, f32::from(pin.z_m) + 0.5)
}

/// The most teammates' marks drawn: every mate's whole set.
pub const TEAM_PINS_MAX: usize = PINS_MAX * (protocol::TEAM_MAX - 1);

/// One teammate's mark as the map and the compass draw it: whose, where
/// (world XZ) and how it looks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TeamPin {
    pub owner: u32,
    pub at: (f32, f32),
    pub style: PinStyle,
}

/// Teammates' marks, every mate's set one after another in the order they
/// came (`ClientCore::team_pins`), at most [`TEAM_PINS_MAX`]; never your
/// own, even if a set of yours came back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TeamPins {
    pins: [TeamPin; TEAM_PINS_MAX],
    len: usize,
}

impl Default for TeamPins {
    fn default() -> Self {
        Self {
            pins: [TeamPin::default(); TEAM_PINS_MAX],
            len: 0,
        }
    }
}

impl TeamPins {
    /// Flatten each mate's set (`(id, set)`) into marks, skipping `me`'s.
    pub fn gather<'a>(
        sets: impl IntoIterator<Item = (u32, &'a protocol::PinSet)>,
        me: u32,
    ) -> Self {
        let mut out = Self::default();
        for (owner, set) in sets {
            if owner == 0 || owner == me {
                continue;
            }
            for pin in set.pins() {
                if out.len == TEAM_PINS_MAX {
                    return out;
                }
                out.pins[out.len] = TeamPin {
                    owner,
                    at: wire_pin_at(pin),
                    style: PinStyle::from_wire(pin),
                };
                out.len += 1;
            }
        }
        out
    }

    pub fn pins(&self) -> &[TeamPin] {
        &self.pins[..self.len]
    }

    /// The nearest to world `(x, z)`, and how far in metres.
    pub fn nearest(&self, x: f32, z: f32) -> Option<(TeamPin, f32)> {
        self.pins()
            .iter()
            .map(|p| (*p, (p.at.0 - x).hypot(p.at.1 - z)))
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }
}

/// One mark the map draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawnPin {
    /// Your own `n`th (1-based, oldest first): the one a click edits.
    Own {
        n: usize,
        at: (f32, f32),
        style: PinStyle,
    },
    /// A teammate's.
    Mate(TeamPin),
}

/// Every mark on the map in draw order, your own and your team's, each set
/// under its own cap ([`PINS_MAX`], [`TEAM_PINS_MAX`]): teammates' first, so
/// yours — the ones a click takes off or recolours — draw on top of a
/// mate's in the same place.
pub fn drawn_pins<'a>(own: &'a Pins, team: &'a TeamPins) -> impl Iterator<Item = DrawnPin> + 'a {
    let mates = team.pins().iter().map(|p| DrawnPin::Mate(*p));
    let own = own
        .marks()
        .iter()
        .zip(own.styles())
        .enumerate()
        .map(|(i, (&at, &style))| DrawnPin::Own {
            n: i + 1,
            at,
            style,
        });
    mates.chain(own)
}

/// The letter a teammate's mark carries: the first letter or digit of their
/// name as drawn, past a guild tag, upper-cased; `?` for a name with none.
pub fn mate_initial(name: &str) -> char {
    let bare = name
        .strip_prefix('[')
        .and_then(|r| r.split_once("] "))
        .map_or(name, |(_, n)| n);
    bare.chars()
        .find(|c| c.is_alphanumeric())
        .and_then(|c| c.to_uppercase().next())
        .unwrap_or('?')
}

/// How often your marks may go to the team, seconds: a burst of edits (a
/// label typed, a colour cycled round) goes as a set or two, not one a key.
pub const PIN_SHARE_S: f64 = 0.5;

/// When your marks go to your team (v157). The whole set goes whenever it
/// changes, no oftener than [`PIN_SHARE_S`], and again when somebody comes
/// onto the team awake. The shard keeps your last set while you play and
/// sends it to a joiner itself (`ShardCore::drip_team_pins`); the resend
/// only repeats it. With no team nothing goes, and the
/// next team starts from none of yours.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PinShare {
    /// What this team was last sent of yours.
    sent: protocol::PinSet,
    /// When the last send was tried, seconds.
    at: Option<f64>,
    /// The mates awake at the last look.
    awake: [u32; protocol::TEAM_MAX],
    /// Somebody came on awake since the last send.
    owed: bool,
}

impl PinShare {
    /// The set to send now, if any: `own` is your marks as the wire has them
    /// ([`Pins::wire`]), `team` the shard's last team view, `me` your id and
    /// `now` the time, seconds. Say how the send went with [`Self::sent`]
    /// or [`Self::refused`].
    pub fn due(
        &mut self,
        own: &protocol::PinSet,
        team: &protocol::TeamView,
        me: u32,
        now: f64,
    ) -> Option<protocol::PinSet> {
        let mut awake = [0u32; protocol::TEAM_MAX];
        let up = team
            .members()
            .iter()
            .filter(|m| m.id != me && m.state != protocol::TEAM_ASLEEP);
        for (slot, m) in awake.iter_mut().zip(up) {
            *slot = m.id;
        }
        if awake.iter().any(|&id| id != 0 && !self.awake.contains(&id)) {
            self.owed = true;
        }
        self.awake = awake;
        if team.count == 0 {
            self.sent = protocol::PinSet::NONE;
            self.owed = false;
            return None;
        }
        // Nobody awake to hear it: a mate who wakes is owed the set then.
        if awake.iter().all(|&id| id == 0) {
            return None;
        }
        let changed = *own != self.sent;
        if !changed && own.n == 0 {
            // Nothing of yours for a joiner to see.
            self.owed = false;
        }
        if !changed && !self.owed {
            return None;
        }
        if self.at.is_some_and(|t| now - t < PIN_SHARE_S) {
            return None;
        }
        Some(*own)
    }

    /// `set` is away, at `now`.
    pub fn sent(&mut self, set: protocol::PinSet, now: f64) {
        self.sent = set;
        self.at = Some(now);
        self.owed = false;
    }

    /// The send at `now` did not go: try again after [`PIN_SHARE_S`].
    pub fn refused(&mut self, now: f64) {
        self.at = Some(now);
    }
}

/// Paint the island into an RGBA buffer, `size × size`.
///
/// **Three positional facts, each of which has cost a pass somewhere.**
///
/// 1. Sample row `j` grows with `+z`, which is NORTH, and image row `py`
///    grows DOWNWARD, which is SOUTH. So `py = size - 1 - j`. Get it wrong
///    and the map is right about everything and upside down.
/// 2. Sample column `i` grows with `+x`, which is **WEST**
///    (`DECISIONS.md` 2026-08-15), and image column `px` grows RIGHTWARD,
///    which is east. So `px = size - 1 - i`, the same flip on the other
///    axis. Get *this* one wrong and the map is right about everything and
///    mirrored — which is what it was until 2026-08-15, undetectably,
///    because it agreed with a compass that was mirrored too.
/// 3. **Samples sit at pixel CENTRES.** A fill starting at 0 puts sample
///    `(i, j)` on the low-x, low-z corner of the pixel it fills; the pixel's
///    extent then runs from that sample to the next, so the painted island is
///    half a cell out on both axes — and on the flipped axis `world_to_map`
///    returns the boundary between two rows, and `floor` takes the southern
///    one every time. Sampling at centres puts `(i, j)` strictly inside the
///    pixel it painted, on both axes, with no boundary to tip over.
///
/// **The roads are painted here and not drawn as nodes**, and that is the
/// fourth positional fact: a road placed by the UI layer would be a second
/// projection of the same world, which is the defect the three above exist to
/// prevent. `terrain::road_band` is the law every other consumer asks — the
/// shading vertex, the scatter veto, the clutter tile — so the map answers
/// from it too and cannot draw grass down the middle of a road the ground has
/// cleared. It needs the `Haven` because a side road is SOLVED rather than
/// inverted (`terrain::road_band`'s own note); both callers hold one already.
///
/// ## The height field is sampled ONCE per pixel, not five times
///
/// **Measured, because the comment that used to sit here was not.** It said
/// "~`size²` height taps" and claimed the work was "done once, on the first
/// open, off the join path", and both halves were wrong in the same
/// direction: every pixel took five taps — its own, plus four for the central
/// differences — and at the shipped 512 that is 1.3 M taps and **525 ms in
/// release**. The map is opened by HOLDING `G` while the world runs, so that
/// is a ~16-frame freeze the first time a player reaches for it, and nothing
/// in this repo had ever timed it.
///
/// The four extra taps were each a re-computation of a neighbouring PIXEL's
/// own sample: pixel `i`'s `x + step` is pixel `i + 1`'s centre, exactly, at
/// the map's own step. So the rows are sampled into a three-row rolling
/// window with a one-cell apron and the differences read their neighbours —
/// `size² + 4size + 4` taps for the whole island, and the loop keeps
/// `O(size)` scratch rather than `O(size²)`.
///
/// **That is a 5× cut in TAPS and a 2.3× cut in TIME, and the two are worth
/// keeping apart** — 613 ms (with the road pass this slice also added) down
/// to 263. The gap is the rest of the per-pixel work, which the window does
/// not touch: `moisture` is a second noise field with no neighbour to share,
/// `splat_from` and the blend are arithmetic, and `road_band` is its own
/// ~88 ms. A "5× faster" written here would be the drift `CLAUDE.md` records
/// twice — a number that was true of one thing, quoted about another.
///
/// **It is not bit-identical to the five-tap form and does not need to be.**
/// `half + (i+1) * step` and `(half + i * step) + step` are the same real
/// number and can differ by an ulp as floats; the grid form is the more
/// regular of the two (its samples are uniformly spaced by construction) and
/// nothing downstream of a map pixel is a golden, a hash or a replay. Wall 5
/// is about sim state, and this file is not in `sim-core`.
///
/// ## The road is drawn WIDER than it is, on purpose
///
/// The carriageway is 4 m against this map's 4 m pixel, so painted at scale
/// it is a one-pixel line chasing a 6 km ring: it breaks into dashes and
/// disappears against the sand it runs on for most of its length. Drawing a
/// road wider than scale is what every printed map does and it is the reason
/// a road symbol is legible at all — so the band is sampled once per pixel
/// into a coverage field and then GROWN by one pixel in image space, which
/// costs no further height taps.
///
/// The grown edge is not painted the same colour as the middle. It is the
/// standard road symbol — a light surface inside a dark casing — and it is
/// here for a reason particular to this island rather than for tradition:
/// our ring road hugs the coast, so it spends most of its length on [`SAND`],
/// which is the lightest ground colour there is, and crosses [`LITTER`],
/// which is the darkest. A single-tone ribbon has to lose against one of
/// them. A ribbon that contains both extremes cannot.
pub fn paint(seed: u64, haven: &Haven, size: usize, out: &mut [u8]) {
    assert!(out.len() >= size * size * 4, "buffer too small for the map");
    let step = ISLAND_SIZE / size as f32;
    let half = step * 0.5;
    let inv2s = 1.0 / (2.0 * step);
    // The rolling window is `size + 2` wide: pixel column `i` is grid column
    // `i + 1`, and the two apron columns are the differences at the edges.
    let n = size + 2;
    let gx = |k: usize| half + (k as f32 - 1.0) * step;

    let mut rows = [vec![0.0f32; n], vec![0.0f32; n], vec![0.0f32; n]];
    let fill = |row: &mut Vec<f32>, j: i64| {
        let z = half + j as f32 * step;
        for (k, h) in row.iter_mut().enumerate() {
            *h = terrain::height(seed, gx(k), z);
        }
    };
    fill(&mut rows[0], -1);
    fill(&mut rows[1], 0);
    fill(&mut rows[2], 1);
    // `prev`, `cur`, `next` as indices into `rows`, rotated per row rather
    // than copied — three `Vec`s of `n` floats for the whole island.
    let (mut prev, mut cur, mut next) = (0usize, 1usize, 2usize);

    // The road's coverage and the hillshade it will be multiplied by, kept
    // for the grow pass below. Water gets `shade = 0`, which is the sentinel
    // that keeps the grown edge out of the sea: a coverage field dilated
    // without it would put a casing pixel on the water at every river mouth
    // the ring crosses.
    let mut cov = vec![0.0f32; size * size];
    let mut shade_of = vec![0.0f32; size * size];

    for j in 0..size {
        let z = half + j as f32 * step;
        let py = size - 1 - j;
        for i in 0..size {
            let x = half + i as f32 * step;
            let px = size - 1 - i;
            let h = rows[cur][i + 1];

            // Central differences at the map's own step, read off the
            // neighbours' samples. A smoothed slope rather than
            // `terrain::slope`'s ±1 m one — which is correct for a map, and is
            // also what the ground mesh feeds the splat law at its own step,
            // so the map and the world disagree no more than two chunk
            // resolutions of the world already do.
            let dhdx = (rows[cur][i + 2] - rows[cur][i]) * inv2s;
            let dhdz = (rows[next][i + 1] - rows[prev][i + 1]) * inv2s;

            let slope = (dhdx * dhdx + dhdz * dhdz).sqrt();
            // The coastline, anti-aliased: how much of this pixel is land,
            // from how far its centre stands above the waterline against the
            // rise across one pixel. A hard `h <= SEA_LEVEL` drew the coast
            // as a staircase of 4 m squares, and the zoomed map (up to 4×,
            // `MapView`) blows a staircase up into steps. No extra taps: the
            // slope is the hillshade's own.
            let land = ((h - SEA_LEVEL) / (slope * step).max(1e-3) + 0.5).clamp(0.0, 1.0);
            // Water: one ramp from shelf to floor, and NO hillshade. The sea
            // bed has relief and drawing it would put a second, competing
            // terrain inside the shape the eye is trying to read as the
            // coastline.
            let water = || {
                let t = (-h / DEEP_M).clamp(0.0, 1.0);
                (
                    SEA_SHALLOW[0] + (SEA_DEEP[0] - SEA_SHALLOW[0]) * t,
                    SEA_SHALLOW[1] + (SEA_DEEP[1] - SEA_SHALLOW[1]) * t,
                    SEA_SHALLOW[2] + (SEA_DEEP[2] - SEA_SHALLOW[2]) * t,
                )
            };
            let mut ground = || {
                let w = terrain::splat_from(h, terrain::moisture(seed, x, z), slope);
                // They sum to ~255 by construction, and "~" is the splat law's
                // own word for it — dividing by the actual sum keeps the blend
                // a true average whatever the rounding did.
                let sum = (w[0] as f32 + w[1] as f32 + w[2] as f32 + w[3] as f32).max(1.0);
                let arid = terrain::aridity(seed, x, z);
                let fel = terrain::fel(seed, x, z) * FEL_MIX;
                let cold = terrain::cold(seed, x, z, h);
                let sand = |c: usize| SAND[c] + (DESERT[c] - SAND[c]) * arid;
                let mix = |c: usize| {
                    let g = (sand(c) * w[0] as f32
                        + GRASS[c] * w[1] as f32
                        + LITTER[c] * w[2] as f32
                        + ROCK[c] * w[3] as f32)
                        / sum;
                    let g = g + (SNOW_GROUND[c] - g) * cold;
                    g + (FEL_GROUND[c] - g) * fel
                };
                let shade = hillshade(dhdx, dhdz);
                // The land mask the road pass reads stays the hard line: a
                // road never runs into a pixel whose centre is under water.
                if h > SEA_LEVEL {
                    let o = py * size + px;
                    shade_of[o] = shade;
                    cov[o] = match terrain::road_band(seed, haven, x, z) {
                        terrain::RoadBand::Off => 0.0,
                        terrain::RoadBand::Shoulder => ROAD_SHOULDER_MIX,
                        terrain::RoadBand::Carriageway => 1.0,
                    };
                }
                (mix(0) * shade, mix(1) * shade, mix(2) * shade)
            };
            let (r, g, b) = if land <= 0.0 {
                water()
            } else if land >= 1.0 {
                ground()
            } else {
                let (sr, sg, sb) = water();
                let (gr, gg, gb) = ground();
                (
                    sr + (gr - sr) * land,
                    sg + (gg - sg) * land,
                    sb + (gb - sb) * land,
                )
            };

            let o = (py * size + px) * 4;
            out[o] = r.clamp(0.0, 255.0) as u8;
            out[o + 1] = g.clamp(0.0, 255.0) as u8;
            out[o + 2] = b.clamp(0.0, 255.0) as u8;
            out[o + 3] = 255;
        }
        if j + 1 < size {
            // Rotate, then re-fill what was `prev` as the new `next`. One
            // row of taps per row of pixels.
            let done = prev;
            prev = cur;
            cur = next;
            next = done;
            fill(&mut rows[next], j as i64 + 2);
        }
    }

    paint_roads(size, &cov, &shade_of, out);
}

/// Grow the road one pixel and composite it: casing on the grown edge,
/// surface in the middle.
///
/// Image-space and therefore free of height taps, which is the whole reason
/// the widening happens here and not by supersampling the band — a 2×2
/// supersample of `road_band` costs four times the road pass's 88 ms and buys
/// a ribbon no wider, only smoother at the same one pixel.
///
/// `shade` doubles as the land mask (`0.0` is water, which no land pixel can
/// be — `SHADE_CLAMP.0` is 0.45), so the grow cannot put a casing pixel on
/// the sea where the ring runs out to a headland.
fn paint_roads(size: usize, cov: &[f32], shade: &[f32], out: &mut [u8]) {
    for y in 0..size {
        for x in 0..size {
            let o = y * size + x;
            if shade[o] <= 0.0 {
                continue; // water: the road never reaches it
            }
            // The largest coverage among the four neighbours, which is what
            // the middle of the road hands to the pixel outside it.
            let mut near = 0.0f32;
            let mut look = |dx: isize, dy: isize| {
                let (nx, ny) = (x as isize + dx, y as isize + dy);
                if nx >= 0 && ny >= 0 && (nx as usize) < size && (ny as usize) < size {
                    near = near.max(cov[ny as usize * size + nx as usize]);
                }
            };
            look(-1, 0);
            look(1, 0);
            look(0, -1);
            look(0, 1);
            let core = cov[o];
            // The casing is what the grow ADDS: a pixel already on the road
            // gets none, so the dark line lands strictly outside the surface
            // rather than under it.
            let edge = (near * ROAD_GROW - core).max(0.0);
            if core <= 0.0 && edge <= 0.0 {
                continue;
            }
            let s = shade[o];
            let p = o * 4;
            for c in 0..3 {
                let mut v = out[p + c] as f32;
                v += (ROAD_CASING[c] * s - v) * edge;
                v += (ROAD[c] * s - v) * core;
                out[p + c] = v.clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Hillshade. A heightfield's normal is `(-dh/dx, 1, -dh/dz)` before
/// normalising; the lambert term against [`LIGHT`] becomes a multiplier, so
/// the biome tint survives it as a tint. Shared by [`paint`] and the blight
/// overlay's cache, which must light the green as the base lit the ground.
pub fn hillshade(dhdx: f32, dhdz: f32) -> f32 {
    let inv = 1.0 / (dhdx * dhdx + 1.0 + dhdz * dhdz).sqrt();
    let lambert = (-dhdx * LIGHT[0] + LIGHT[1] + -dhdz * LIGHT[2]) * inv;
    (SHADE_FLOOR + SHADE_GAIN * lambert).clamp(SHADE_CLAMP.0, SHADE_CLAMP.1)
}

// ---------------------------------------------------------------------------
// The blight over the map (`sim_core::blight`): the Verdigris as it has
// spread, laid over the painted island as a second image.
//
// The base map is painted once a seed and already carries the wipe-day heart
// (`FEL_MIX`). What spreads after is an overlay, so a front that walks a few
// metres an hour costs a 256² repaint from a cache, never the base's 263 ms.

/// The overlay's side, texels: 16 m each over the island.
pub const BLIGHT_PX: usize = 256;

/// What the overlay paints from: per texel, the height and the heart's wander
/// noise (`terrain::fel_wander`), and the hillshade the base map lit it by.
/// Seed-only, so built once while the loading bar fills; `shade` 0 is water.
pub struct BlightCache {
    seed: u64,
    size: usize,
    h: Vec<f32>,
    n: Vec<f32>,
    shade: Vec<f32>,
}

impl BlightCache {
    /// The cache for `seed`, at the carved ground the sim reads the spread
    /// at (`terrain::ground`), not the raw surface the base map shades.
    pub fn new(seed: u64, haven: &Haven, size: usize) -> Self {
        let step = ISLAND_SIZE / size as f32;
        let half = step * 0.5;
        let mut lat = terrain::Lattice::new();
        let mut h = vec![0.0f32; size * size];
        let mut n = vec![0.0f32; size * size];
        for j in 0..size {
            let z = half + j as f32 * step;
            for i in 0..size {
                let x = half + i as f32 * step;
                let k = j * size + i;
                h[k] = terrain::ground_memo(&mut lat, seed, haven, x, z);
                if h[k] > SEA_LEVEL {
                    n[k] = terrain::fel_wander_memo(&mut lat, seed, x, z);
                }
            }
        }
        let inv2s = 1.0 / (2.0 * step);
        let at = |i: usize, j: usize| h[j.min(size - 1) * size + i.min(size - 1)];
        let mut shade = vec![0.0f32; size * size];
        for j in 0..size {
            for i in 0..size {
                let k = j * size + i;
                if h[k] <= SEA_LEVEL {
                    continue;
                }
                let dhdx = (at(i + 1, j) - at(i.saturating_sub(1), j)) * inv2s;
                let dhdz = (at(i, j + 1) - at(i, j.saturating_sub(1))) * inv2s;
                shade[k] = hillshade(dhdx, dhdz);
            }
        }
        BlightCache {
            seed,
            size,
            h,
            n,
            shade,
        }
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn size(&self) -> usize {
        self.size
    }
}

/// Paint the spread at `now` over the base map, RGBA: transparent where the
/// ground is no greener than the base already drew it, and only the
/// increment where it is — the base mixes the wipe-day heart in, and a full
/// overlay would darken the heart twice. Wipe day is clear everywhere.
///
/// Every land texel carries the green's colour, alpha 0 included, so a
/// stretched, filtered overlay fades at its edge instead of fringing black.
pub fn paint_blight(cache: &BlightCache, now: &sim_core::blight::Now, out: &mut [u8]) {
    use sim_core::blight;
    let size = cache.size;
    assert!(
        out.len() >= size * size * 4,
        "buffer too small for the overlay"
    );
    let step = ISLAND_SIZE / size as f32;
    let half = step * 0.5;
    for j in 0..size {
        let z = half + j as f32 * step;
        let py = size - 1 - j;
        for i in 0..size {
            let x = half + i as f32 * step;
            let px = size - 1 - i;
            let k = j * size + i;
            let o = (py * size + px) * 4;
            let s = cache.shade[k];
            let (mut tint, mut a) = (FEL_GROUND, 0.0f32);
            if s > 0.0 && blight::within_reach(now, x, z) {
                let d = blight::depth_n(now, x, z, cache.h[k], cache.n[k]);
                let f1 = FEL_MIX * d.any();
                let f0 = FEL_MIX * terrain::fel_of(terrain::fel_d2(x, z), cache.n[k]).max(0.0);
                a = ((f1 - f0) / (1.0 - f0).max(1e-3)).clamp(0.0, 1.0);
                if d.hot > d.fel {
                    tint = FEL_HOT;
                }
            }
            let s = if s > 0.0 { s } else { 1.0 };
            out[o] = (tint[0] * s).clamp(0.0, 255.0) as u8;
            out[o + 1] = (tint[1] * s).clamp(0.0, 255.0) as u8;
            out[o + 2] = (tint[2] * s).clamp(0.0, 255.0) as u8;
            out[o + 3] = (a * 255.0).round() as u8;
        }
    }
}

// ---------------------------------------------------------------------------
// The markers: the destinations, and the things on the island that are yours.
//
// A port of `web/src/map.js`'s `resolveMarks` (in git history; the layer was
// lost when the map was), plus the tier the browser could not reach: the
// haven pad and the waystations. The browser's comment says why it could not
// mark them — `terrain::haven(seed)` had no bridge export — and that blocker
// dissolved when the client became Rust: `render::WorldId` memoizes the same
// `Haven` the server resolves, so the authored tier costs a read, not a wire
// change. `NOW.md` §0a's "systems lane, one export please" is this, answered.
//
// Everything else here comes off data the client already holds: the deploy
// mirror and the standing death bags, both streamed island-wide for the 3D
// scene and `interact::resolve`. Nothing new crosses the wire.
//
// What it deliberately does NOT mark: boxes, doors, fires, furnaces,
// workbenches, locks. A base is a dozen boxes and a door per room, and
// marking them buries the two anchors a player is actually looking for
// (`DECISIONS.md`, map marker cap v0 — retired with the browser, defaults
// carried forward here). The death marker stays unbuilt: an operator call
// (`ALPHA.md` §1 has the death screen's position rule), not a lane's.

/// The most markers the map will draw. A wall (`CLAUDE.md` §4: bounded
/// everything, with a stated overflow policy), not a budget a player meets —
/// the marked archetypes are the two a base has one of, so a real map draws
/// a handful. Overflow policy: drop-newest, and the refused count is kept on
/// [`Marks`] rather than discarded — a cap that truncates silently reads as
/// "everything is drawn" when it is not. `DECISIONS.md` §open, map markers v1.
pub const MAP_MARKS_MAX: usize = 128;
/// …and a full rack of bags fits inside it with room to spare, so
/// [`resolve_wake_marks`]' drop is unreachable by an ordinary player.
/// Compile-time rather than a test for `protocol`'s reason: a cap that is
/// only correct while another crate's constant stays put is not a cap, and
/// raising `BAG_CAP` past this would make the death screen silently stop
/// drawing one of a player's own beds.
const _: () = assert!(
    BAG_CAP <= MAP_MARKS_MAX,
    "BAG_CAP outgrew the map's marker cap — a player's own bag would be dropped"
);
/// …and the whole OWN tier of [`resolve_marks`] — authored destinations,
/// the own death bag, and every own bed (at most `BAG_CAP`) — fits ahead
/// of the cap. This is what makes "the cap can never eat what is yours" a
/// property rather than a probability, and it is compile-time for the
/// assert above's reason: two of the three terms are other crates'
/// constants.
const _: () = assert!(
    3 + MINOR_SITES + sim_core::landmark::LANDMARKS + sim_core::limits::MAX_WORKS + 1 + BAG_CAP
        <= MAP_MARKS_MAX,
    "the own tier outgrew the marker cap — a player's own bed would be dropped"
);

/// What a mark is a mark OF. `None` is the zero so a stale array slot cannot
/// draw a bed — [`Marks::a`] is fixed-size and reused.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MarkKind {
    #[default]
    None,
    /// The coastal haven pad, labelled LOOKOUT since the town took the hub
    /// role.
    Haven,
    /// The town, THE GATE (`sim_core::town`): the island's safe hub.
    Town,
    /// The Black Ziggurat (`sim_core::monument`): the card-door monument.
    Monument,
    /// A waystation: the lesser tier of the same search.
    Waystation,
    /// The inland freight depot: an industrial destination.
    Depot,
    /// A landmark (`sim_core::landmark`): a ruin, a mast, a tower, a stone
    /// ring or a container yard. Named by [`Mark::name`].
    Landmark,
    /// A deployed sleeping bag: where you WAKE.
    Bed,
    /// One of **your own** bags whose cooldown has not lapsed — a bed the
    /// next death will skip over.
    ///
    /// Its own kind rather than a flag on [`MarkKind::Bed`] because the
    /// renderer's `match` is the gate: a state with no draw branch fails
    /// to compile, and a bool would have drawn a ready bag over a spent
    /// one with nothing to notice. Only [`resolve_wake_marks`] can produce
    /// it — readiness is an own-fact and the island-wide deploy mirror
    /// does not carry it (`protocol`'s `SUB_BAGS`).
    BedSpent,
    /// A hearth: the base's anchor, and what its upkeep is paid into.
    Hearth,
    /// A standing death backpack: where your stuff is.
    Backpack,
    /// A work's terminal (`ARC.md` F1): where the island is fed. Named by
    /// the work ([`Mark::label`]).
    Work,
    /// An inscribed stone (`ARC.md` F6): where glyphs are learned.
    Stone,
}

impl MarkKind {
    /// The fill, 0–255 RGB. NOT the ground palette's colours — a marker that
    /// shared one would vanish over exactly that biome, and the test below
    /// holds every fill a measured distance off every ground colour.
    ///
    /// Authored destinations share one fill; labels name the place and size
    /// distinguishes the haven. Bed, hearth and bag are the browser layer's own
    /// colours: cool blue for the thing you sleep on, ember for fire, straw
    /// for loot.
    pub fn fill(self) -> [f32; 3] {
        match self {
            // Never drawn: `Marks::count` bounds every reader. Black, so a
            // bug that draws it anyway is visible instead of plausible.
            MarkKind::None => [0.0, 0.0, 0.0],
            MarkKind::Haven | MarkKind::Waystation | MarkKind::Depot => [232.0, 228.0, 218.0],
            // Gilt: the ring over the plaza.
            MarkKind::Town => [236.0, 190.0, 96.0],
            // Lapis: the ziggurat's seams.
            MarkKind::Monument => [96.0, 140.0, 255.0],
            MarkKind::Landmark => [214.0, 206.0, 186.0],
            // A spent bag is the SAME blue as a ready one: the colour says
            // "this is a bed of yours", and the renderer's shape says
            // whether it will answer. Two blues would be the one channel a
            // player reading a small panel in a hurry cannot tell apart,
            // which is the rule this whole table is built on.
            MarkKind::Bed | MarkKind::BedSpent => [127.0, 179.0, 255.0],
            MarkKind::Hearth => [255.0, 157.0, 92.0],
            MarkKind::Backpack => [232.0, 215.0, 106.0],
            // Amber: a fire the island keeps.
            MarkKind::Work => [250.0, 176.0, 64.0],
            // Jade: the ancients' writing.
            MarkKind::Stone => [110.0, 220.0, 200.0],
        }
    }

    /// The picture a mark draws, as a file stem in `assets/icons/`.
    ///
    /// **A picture is a THIRD channel and it is the one that survives a
    /// glance.** Shape and colour already separate the kinds
    /// (`render::map::spawn_mark`), and both are abstractions a player has to
    /// have learnt: an orange diamond means hearth only once somebody has
    /// told you so. A fireplace means fireplace. The reference game's map is
    /// legible at a glance for exactly this reason and ours was a field of
    /// coloured confetti — the operator's own frame, 2026-09-16.
    ///
    /// Shape and colour are KEPT rather than replaced: an icon at 14 px is
    /// a silhouette, and a silhouette over a hillshaded island needs a badge
    /// under it to read at all. So the badge is the old marker and the icon
    /// is what is now inside it.
    ///
    /// `map_bed` and `map_hearth` are the bed's and the hearth's own
    /// silhouettes in white. They were the item files themselves until item
    /// icons became colour pictures, and a picture tinted by the badge's
    /// colour does not read; a white glyph does. `map_site` serves
    /// authored destinations; their labels distinguish haven, waystation and
    /// depot, and size distinguishes the haven.
    ///
    /// `None` only for [`MarkKind::None`], which is never drawn — every live
    /// kind has a picture, and the exhaustive `match` is what keeps that true
    /// when a kind is added. `tests/map.rs` holds each stem against what
    /// `assets/icons/` actually ships, because a stem with no file draws an
    /// empty badge and nothing else would say so.
    pub fn icon(self) -> Option<&'static str> {
        match self {
            MarkKind::None => None,
            MarkKind::Haven
            | MarkKind::Town
            | MarkKind::Monument
            | MarkKind::Waystation
            | MarkKind::Depot
            | MarkKind::Landmark => Some("map_site"),
            MarkKind::Bed | MarkKind::BedSpent => Some("map_bed"),
            MarkKind::Hearth => Some("map_hearth"),
            MarkKind::Backpack => Some("backpack"),
            MarkKind::Work => Some("ui_star"),
            MarkKind::Stone => Some("map_site"),
        }
    }

    /// The word printed under a mark, or `None` for a mark that gets none.
    ///
    /// **Only the authored tier is named, and that is the rule rather than a
    /// budget.** The reference game labels its monuments and nothing else
    /// (Devblog 149, *"Monuments are labeled on the map"*), and the reason is
    /// the one that applies here: a name is worth its clutter when it is the
    /// same name on every player's map — something you can say out loud to
    /// somebody who has never stood there. A bed is yours, a bag is where
    /// somebody died; naming those would print the same three words a dozen
    /// times over the island and bury the two places that are landmarks.
    ///
    /// The inland depot has its own name because its warehouse and through
    /// yard are a distinct destination from a coastal waystation canopy.
    pub fn site_label(self) -> Option<&'static str> {
        match self {
            MarkKind::Haven => Some("LOOKOUT"),
            MarkKind::Town => Some("THE GATE"),
            MarkKind::Monument => Some("BLACK ZIGGURAT"),
            MarkKind::Waystation => Some("WAYSTATION"),
            MarkKind::Depot => Some("DEPOT"),
            // A landmark's name is its own, on the mark (`Mark::name`), and
            // a work's is the work's (`Mark::label`). A stone is unnamed:
            // there are many, and what one says is the reason to walk there.
            MarkKind::None
            | MarkKind::Landmark
            | MarkKind::Work
            | MarkKind::Stone
            | MarkKind::Bed
            | MarkKind::BedSpent
            | MarkKind::Hearth
            | MarkKind::Backpack => None,
        }
    }
}

/// One marker, in map FRACTIONS (0..1 across the painted island) — the
/// output of [`world_to_map`] at size 1, which is how the render layer places
/// the player too, so a marker and the player cannot disagree about the
/// projection.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mark {
    pub kind: MarkKind,
    pub px: f32,
    pub py: f32,
    /// A landmark's own name; every other mark is named by its kind.
    pub name: Option<&'static str>,
    /// A name that arrived over the wire (a work's), which `name` cannot
    /// hold. Empty for every other mark.
    pub label: MarkLabel,
}

impl Mark {
    /// The name drawn under the badge, if this mark carries one: a work's
    /// wire name, a landmark's own, or the kind's site word.
    pub fn label_text(&self) -> Option<&str> {
        self.label
            .as_str()
            .or(self.name)
            .or_else(|| self.kind.site_label())
    }
}

/// Which of `marks` keep their name on a map drawn `map_px` square, with
/// names `label_px` high in a row `label_w` wide hung `badge_px / 2` under
/// each badge. Walked in resolve order — the rank the cap protects — so when
/// two names would print over each other the higher-ranked one keeps its
/// name and the other is left a bare badge. Widths are estimated (half the
/// type size a character, the condensed face's), which is what a check
/// before layout can know.
pub fn clear_labels(
    marks: &[Mark],
    map_px: f32,
    badge_px: f32,
    label_px: f32,
    label_w: f32,
) -> [bool; MAP_MARKS_MAX] {
    let mut keep = [false; MAP_MARKS_MAX];
    let mut placed: [(f32, f32, f32, f32); MAP_MARKS_MAX] = [(0.0, 0.0, 0.0, 0.0); MAP_MARKS_MAX];
    let mut n = 0;
    // Three passes: THE GATE and the works, then every other named place,
    // then the scenery landmarks — a work's name beats the ziggurat it
    // stands on and an Old Keep that happens to sit beside it, whatever
    // their rank under the cap.
    let pass = |m: &Mark| match m.kind {
        MarkKind::Town | MarkKind::Work => 0,
        MarkKind::Landmark => 2,
        _ => 1,
    };
    let order = (0..3).flat_map(|p| {
        marks
            .iter()
            .enumerate()
            .take(MAP_MARKS_MAX)
            .filter(move |(_, m)| pass(m) == p)
    });
    for (i, m) in order {
        let Some(text) = m.label_text() else {
            continue;
        };
        let raw_w = text.chars().count() as f32 * label_px * 0.5;
        let lines = (raw_w / label_w).ceil().max(1.0);
        let w = raw_w.min(label_w);
        let h = lines * label_px * 1.25;
        let (cx, top) = (m.px * map_px, m.py * map_px + badge_px * 0.5);
        let r = (cx - w * 0.5, top, cx + w * 0.5, top + h);
        let hits = placed[..n]
            .iter()
            .any(|q| r.0 < q.2 && q.0 < r.2 && r.1 < q.3 && q.1 < r.3);
        if !hits {
            keep[i] = true;
            placed[n] = r;
            n += 1;
        }
    }
    keep
}

/// A short name carried by value, so a [`Mark`] stays `Copy` and [`Marks`]
/// stays fixed storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MarkLabel {
    bytes: [u8; 24],
    len: u8,
}

impl MarkLabel {
    /// `s`, cut at a character boundary to fit.
    pub fn new(s: &str) -> Self {
        let mut l = Self::default();
        let mut n = s.len().min(l.bytes.len());
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        l.bytes[..n].copy_from_slice(&s.as_bytes()[..n]);
        l.len = n as u8;
        l
    }

    pub fn as_str(&self) -> Option<&str> {
        (self.len > 0)
            .then(|| core::str::from_utf8(&self.bytes[..self.len as usize]).ok())
            .flatten()
    }
}

/// The arc's places a map marks (`ARC.md`): every work's terminal, named,
/// and every inscribed stone. Filled by the render layer off what the
/// client has been told (`ClientCore::arc`, `ClientCore::lore`); fixed
/// storage, so a resolve allocates nothing.
#[derive(Clone, Copy, Default)]
pub struct ArcMarks {
    pub works: [(sim_core::spot::Spot, MarkLabel); sim_core::limits::MAX_WORKS],
    pub n_works: usize,
    pub stones: [sim_core::spot::Spot; sim_core::limits::MAX_INSCRIPTIONS],
    pub n_stones: usize,
}

impl ArcMarks {
    /// Every work whose row has arrived. The finale only while it is awake:
    /// before its last day the ziggurat it stands on keeps its own name.
    pub fn add_works(&mut self, arc: &client_core::arc::ArcView) {
        for (_, w) in arc.known() {
            if !w.def.is_finale() || w.state != sim_core::works::WORK_SEALED {
                self.add_work(w.def.spot, w.name());
            }
        }
    }

    pub fn add_work(&mut self, spot: sim_core::spot::Spot, name: &str) {
        if self.n_works < self.works.len() {
            self.works[self.n_works] = (spot, MarkLabel::new(name));
            self.n_works += 1;
        }
    }

    pub fn add_stone(&mut self, spot: sim_core::spot::Spot) {
        if self.n_stones < self.stones.len() {
            self.stones[self.n_stones] = spot;
            self.n_stones += 1;
        }
    }
}

/// A reusable marker set: fixed storage, a live count, and the overflow
/// count the cap refused — kept, never silent.
pub struct Marks {
    pub a: [Mark; MAP_MARKS_MAX],
    /// How many entries of `a` are live.
    pub count: usize,
    /// How many marks the cap refused. Not drawn as marks; drawn as a number.
    pub dropped: usize,
}

impl Default for Marks {
    fn default() -> Self {
        Self {
            a: [Mark::default(); MAP_MARKS_MAX],
            count: 0,
            dropped: 0,
        }
    }
}

impl Marks {
    fn push(&mut self, kind: MarkKind, x: f32, z: f32) {
        if self.count >= MAP_MARKS_MAX {
            self.dropped += 1;
            return;
        }
        // THE projection — the same call the player's own marker goes
        // through. A second copy of the north-is-up flip here is the
        // positional defect class `CLAUDE.md` names: the island correct, the
        // player correct, and your bed drawn as far south as it is north.
        let (px, py) = world_to_map(x, z, 1);
        self.a[self.count] = Mark {
            kind,
            px,
            py,
            name: None,
            label: MarkLabel::default(),
        };
        self.count += 1;
    }
}

/// Append the authored tier — the haven, the waystations and depot, THE
/// GATE, the ziggurat, the landmarks and the works: the places every
/// player's map names. [`resolve_marks`] starts with it, and the death
/// screen's map is it plus your own bags.
pub fn resolve_sites(out: &mut Marks, haven: &Haven, arc: &ArcMarks) {
    out.push(MarkKind::Haven, haven.x, haven.z);
    for w in haven.minor.iter().filter(|w| w.live) {
        let kind = if sim_core::depot::is_depot(w) {
            MarkKind::Depot
        } else {
            MarkKind::Waystation
        };
        out.push(kind, w.x, w.z);
    }
    if haven.town.live {
        out.push(MarkKind::Town, haven.town.x, haven.town.z);
    }
    if haven.ziggurat.live {
        out.push(MarkKind::Monument, haven.ziggurat.x, haven.ziggurat.z);
    }
    // The landmarks, behind the sites: named places, fewer than the cap
    // leaves room for (the assert above `MarkKind`).
    for m in haven.marks.iter().filter(|m| m.live) {
        out.push(MarkKind::Landmark, m.x, m.z);
        if out.count > 0 && out.a[out.count - 1].kind == MarkKind::Landmark {
            out.a[out.count - 1].name = Some(sim_core::landmark::name(m.kind));
        }
    }
    // The works, named: the island's shared projects, authored like the
    // sites, so inside the tier the cap can never reach (the assert above
    // `MarkKind`). A work on a seed without its site stands nowhere and is
    // not drawn (`sim_core::spot`).
    for (spot, label) in arc.works.iter().take(arc.n_works) {
        if let Some((x, _, z)) = sim_core::spot::world(haven, spot) {
            out.push(MarkKind::Work, x, z);
            if out.count > 0 && out.a[out.count - 1].kind == MarkKind::Work {
                out.a[out.count - 1].label = *label;
            }
        }
    }
}

/// Fill `out` with every marker the map draws.
///
/// Push ORDER is the drop policy: authored destinations first, so the cap
/// (drop-newest) can never cost the haven; then what is YOURS — the own
/// death bag, then your own beds; then the standing bags; then the anchors
/// off the deploy mirror. Both maps draw in reverse resolve order, so cap
/// rank and draw-on-top rank stay one rule.
///
/// Bags outrank the anchor tier deliberately (`NOW.md` §0die): the deploy
/// mirror is island-wide, so on a busy shard beds and hearths alone can fill
/// the cap — and a bag is the one mark on a clock, dropped newest, which
/// made your own bag the first thing the cap ate. `WireBag` carries no owner
/// (the server's broadcast drops the victim id at `WireBag::of`), so the map
/// cannot rank a STRANGER'S bag by whose it is — but the client can tag its
/// OWN (`ClientCore::own_bag`, the death-position join), and `own_bag` here
/// is that tag: the one bag pushed ahead of every other, directly behind the
/// authored tier, so it survives any cap the authored marks leave room in —
/// which is all of them, the compile-time assert above [`MarkKind`].
/// Stranger bags still pay the cap against each other, newest first among
/// the marks behind them. The cap itself does not move and drop-newest
/// stays stated.
///
/// `own_beds` is the same fix for the anchor tier (`NOW.md` §0die remainder
/// 1: beds did not get the ranking backpacks did). `DeployRec::owner` is
/// deliberately not on the wire, so the mirror cannot say whose a bed is —
/// but `ClientCore::own_bags()` (the `SUB_BAGS` own-fact, the death map's
/// data) can, and a mirror record matching an anchor by address
/// `(cx, cz, level)` is tagged as yours and pushed directly behind the own
/// bag, ahead of every stranger's bag and bed. The mirror stays the truth:
/// an anchor with no mirror record draws nothing (the bed was destroyed
/// since the list was sent), and readiness stays the death screen's fact —
/// [`MarkKind::BedSpent`] is still only [`resolve_wake_marks`]'s to make.
///
/// `have` is `ClientCore::deploy_defs_have`, and the guard is load-bearing:
/// an undripped row reads as `DeployDef::INERT`, whose arch is `ARCH_BAG` —
/// so without it a not-yet-known deployable is drawn as somebody's bed.
/// `interact::resolve` skips for the same reason.
#[allow(clippy::too_many_arguments)] // two own-fact tags rode in on one fix each
pub fn resolve_marks(
    out: &mut Marks,
    haven: &Haven,
    deploys: &[DeployRec],
    defs: &DeployContent,
    have: u16,
    bags: &[WireBag],
    own_bag: u32,
    own_beds: &[BagAnchor],
    arc: &ArcMarks,
) {
    out.count = 0;
    out.dropped = 0;
    resolve_sites(out, haven, arc);

    let have = have.min(defs.def_count);
    let half = BUILD_CELL_M * 0.5;
    // A mirror record that one of YOUR anchors names — same address, and
    // only for the bag archetype, so a hearth sharing the cell is not
    // swept into the tier.
    let is_own_bed = |rec: &DeployRec| {
        defs.defs[rec.row as usize].arch == ARCH_BAG
            && own_beds
                .iter()
                .any(|b| b.cx == rec.cx && b.cz == rec.cz && b.level == rec.level)
    };

    // The own bag first (zero = none, the store's own sentinel), so the cap
    // can never eat it behind a shard's worth of strangers.
    if own_bag != 0 {
        if let Some(bag) = bags.iter().find(|b| b.id == own_bag) {
            out.push(
                MarkKind::Backpack,
                bag.qx as f32 * POS_XZ_Q,
                bag.qz as f32 * POS_XZ_Q,
            );
        }
    }
    // Your own beds next — at most `BAG_CAP` of them, inside the compile-time
    // budget above, so the cap can never eat one behind a busy shard's mirror.
    for rec in deploys {
        if (rec.row as u16) >= have || !is_own_bed(rec) {
            continue;
        }
        out.push(
            MarkKind::Bed,
            rec.cx as f32 * BUILD_CELL_M + half,
            rec.cz as f32 * BUILD_CELL_M + half,
        );
    }
    // The stones, behind what is yours and ahead of strangers' things.
    for spot in arc.stones.iter().take(arc.n_stones) {
        if let Some((x, _, z)) = sim_core::spot::world(haven, spot) {
            out.push(MarkKind::Stone, x, z);
        }
    }
    for bag in bags {
        if own_bag != 0 && bag.id == own_bag {
            continue; // already pushed, ahead of the cap
        }
        // A bag carries a quantized world position, not a grid cell — it is
        // dropped where its owner died. y is the one term a map has no axis
        // for.
        out.push(
            MarkKind::Backpack,
            bag.qx as f32 * POS_XZ_Q,
            bag.qz as f32 * POS_XZ_Q,
        );
    }

    for rec in deploys {
        if (rec.row as u16) >= have {
            continue;
        }
        let kind = match defs.defs[rec.row as usize].arch {
            ARCH_BAG => MarkKind::Bed,
            ARCH_HEARTH => MarkKind::Hearth,
            // Everything else is deliberately unmarked — see the module note.
            _ => continue,
        };
        if kind == MarkKind::Bed && is_own_bed(rec) {
            continue; // already pushed, ahead of the cap
        }
        // The cell CENTRE — where `interact::resolve` measures reach to and
        // where the mesh stands. A marker on the corner sits up to half a
        // cell off the thing it names.
        out.push(
            kind,
            rec.cx as f32 * BUILD_CELL_M + half,
            rec.cz as f32 * BUILD_CELL_M + half,
        );
    }
}

/// Fill `out` with **your own bags** and nothing else — the death
/// screen's buttons on its map (bag choice v0).
///
/// A different function from [`resolve_marks`] rather than a flag on it:
/// that one draws every bed anyone placed, off the broadcast deploy mirror,
/// which cannot say whose they are; this draws the **answers to the question
/// on screen**, off the own-fact bag list, which is the only thing that can.
/// The death screen draws [`resolve_sites`] and its own skull where you
/// fell under these (`render::death`); neither is a `Mark` here, so this
/// list stays exactly the set of buttons.
///
/// The cap is [`resolve_marks`]'s and cannot be reached: `BAG_CAP` is 8
/// against [`MAP_MARKS_MAX`]'s 128. It is checked anyway, because a cap
/// that is only correct as long as another crate's constant does not move
/// is not a cap.
pub fn resolve_wake_marks(out: &mut Marks, bags: &[BagAnchor]) {
    out.count = 0;
    out.dropped = 0;
    let half = BUILD_CELL_M * 0.5;
    for b in bags {
        out.push(
            if b.ready {
                MarkKind::Bed
            } else {
                MarkKind::BedSpent
            },
            // The cell CENTRE, `resolve_marks`' metric — the two maps put
            // the same bag on the same pixel or one of them is lying.
            b.cx as f32 * BUILD_CELL_M + half,
            b.cz as f32 * BUILD_CELL_M + half,
        );
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_mark_goes_where_it_was_put_and_comes_off_where_it_is() {
        let mut p = Pins::default();
        p.for_seed(7);
        p.toggle(0.25, 0.75);
        let &[(x, z)] = p.marks() else {
            panic!("one mark: {p:?}")
        };
        let (fx, fy) = world_to_map(x, z, 1);
        assert!((fx - 0.25).abs() < 1e-5 && (fy - 0.75).abs() < 1e-5);
        // A click on it takes it off; a click beside it puts a second down.
        p.toggle(0.25 + PIN_PICK_FRAC * 0.5, 0.75);
        assert!(p.marks().is_empty());
        for i in 0..PINS_MAX + 2 {
            p.toggle(0.1 * i as f32 + 0.05, 0.5);
        }
        assert_eq!(p.marks().len(), PINS_MAX, "five at most, the oldest go");
        assert!((world_to_map(p.marks()[0].0, 0.0, 1).0 - 0.25).abs() < 1e-4);
        // Another island, no marks.
        p.for_seed(8);
        assert!(p.marks().is_empty());
    }

    #[test]
    fn two_names_never_print_over_each_other() {
        let at = |px, py, name| Mark {
            kind: MarkKind::Landmark,
            px,
            py,
            name: Some(name),
            label: MarkLabel::default(),
        };
        let marks = [
            at(0.50, 0.50, "THE GATE"),
            at(0.505, 0.505, "Old Keep"),
            at(0.80, 0.20, "Arch Rock"),
        ];
        let keep = clear_labels(&marks, 640.0, 18.0, 10.0, 84.0);
        assert_eq!(
            &keep[..3],
            &[true, false, true],
            "the second sits on the first"
        );
        // A named work beats a landmark beside it, even ranked after it.
        let mut work = at(0.505, 0.505, "THE WELLS");
        work.kind = MarkKind::Work;
        let keep = clear_labels(&[at(0.50, 0.50, "Old Keep"), work], 640.0, 18.0, 10.0, 84.0);
        assert_eq!(&keep[..2], &[false, true]);
        // And the ziggurat it stands on top of.
        let mut zig = at(0.505, 0.505, "BLACK ZIGGURAT");
        zig.kind = MarkKind::Monument;
        let keep = clear_labels(&[zig, work], 640.0, 18.0, 10.0, 84.0);
        assert_eq!(&keep[..2], &[false, true]);
    }

    #[test]
    fn a_sleeping_finale_is_not_on_the_map() {
        use sim_core::works::{WORK_COUNTDOWN, WORK_OPEN, WORK_SEALED};
        let mut view = client_core::arc::ArcView {
            count: 2,
            ..Default::default()
        };
        for w in &mut view.works[..2] {
            w.known = true;
        }
        view.works[1].def.act = 4;
        let marked = |view: &client_core::arc::ArcView| {
            let mut m = ArcMarks::default();
            m.add_works(view);
            m.n_works
        };
        assert_eq!(marked(&view), 1, "asleep, it is only the ziggurat");
        for (state, n) in [(WORK_OPEN, 2), (WORK_COUNTDOWN, 2), (WORK_SEALED, 1)] {
            view.works[1].state = state;
            assert_eq!(marked(&view), n, "state {state}");
        }
    }

    #[test]
    fn the_nearest_mark_says_how_far_and_which_way() {
        let mut p = Pins::default();
        // North of the player is +z, which is up the map (smaller fy).
        let (x, z) = (2000.0, 2000.0);
        let (fx, fy) = world_to_map(x, z + 300.0, 1);
        p.toggle(fx, fy);
        let (n, style, d, b) = p.nearest(x, z).expect("a mark");
        assert_eq!(n, 1);
        assert_eq!(style, PinStyle::default());
        assert!((d - 300.0).abs() < 1.0, "{d}");
        assert!(!(1.0..359.0).contains(&b), "due north, got {b}");
    }

    /// A mark's colour, picture and label are its own: they go with it when
    /// an older mark is cleared or pushed off the end, and a new mark starts
    /// plain rather than inheriting the slot's last look.
    #[test]
    fn a_marks_look_travels_with_it() {
        let mut p = Pins::default();
        let spot = |i: usize| (0.1 * i as f32 + 0.05, 0.5);
        for i in 0..3 {
            p.toggle(spot(i).0, spot(i).1);
        }
        // Mark 3 (index 2) gets a look; mark 1 is cleared from under it.
        p.cycle_colour(2, 2);
        p.cycle_icon(2, -1);
        for c in "hq".chars() {
            assert!(p.style_mut(2).unwrap().push_label(c));
        }
        let look = p.style(2);
        p.toggle(spot(0).0, spot(0).1);
        assert_eq!(p.marks().len(), 2);
        assert_eq!(p.style(1), look, "the look moved down with its mark");
        assert_eq!(p.hit(spot(2).0, spot(2).1), Some(1));
        // Fill to five and one more: the oldest goes, the look still follows.
        for i in 3..7 {
            p.toggle(spot(i).0, spot(i).1);
        }
        assert_eq!(p.marks().len(), PINS_MAX);
        assert_eq!(p.style(0), look, "{:?}", p.styles());
        assert_eq!(
            p.style(PINS_MAX - 1),
            PinStyle::default(),
            "new marks start plain"
        );
        assert_eq!(look.rgb(), PIN_COLOURS[2]);
        assert_eq!(look.icon_stem(), PIN_ICONS[PIN_ICONS.len() - 1]);
        // The compass reads the same look off `nearest`.
        let (x, z) = p.marks()[0];
        let (n, style, ..) = p.nearest(x, z).expect("a mark");
        assert_eq!((n, style.compass_label()), (1, "HQ"));
        // Clear it and put a mark back in its place: plain, not the old look.
        p.toggle(spot(2).0, spot(2).1);
        p.toggle(spot(2).0, spot(2).1);
        assert_eq!(p.style(PINS_MAX - 1), PinStyle::default());
        assert!(!p.styles().contains(&look));
    }

    #[test]
    fn colour_and_icon_wrap_both_ways() {
        let mut p = Pins::default();
        p.toggle(0.5, 0.5);
        p.cycle_colour(0, -1);
        assert_eq!(p.style(0).colour as usize, PIN_COLOURS.len() - 1);
        p.cycle_colour(0, 1);
        assert_eq!(p.style(0).colour, 0);
        p.cycle_icon(0, PIN_ICONS.len() as i32 + 1);
        assert_eq!(p.style(0).icon, 1);
        // Past the end is a no-op, not a panic.
        p.cycle_colour(3, 1);
        p.cycle_icon(3, 1);
        assert!(p.style_mut(3).is_none());
        // Every picture is one the atlas ships.
        for stem in PIN_ICONS.iter().flatten() {
            assert!(crate::ui::icons::STEMS.contains(stem), "{stem}");
        }
    }

    #[test]
    fn a_label_is_short_upper_case_ascii() {
        let mut s = PinStyle::default();
        assert!(!s.push_label(' '), "no leading space");
        assert!(!s.push_label('é'), "ASCII only");
        assert!(!s.push_label('\n'));
        for c in "Big rock base".chars() {
            s.push_label(c);
        }
        assert_eq!(s.label(), "BIG ROCK B");
        assert_eq!(s.label().len(), PIN_LABEL_MAX);
        assert_eq!(s.compass_label(), "BIG");
        // A trailing space is kept while typing and gone when read.
        let mut s = PinStyle::default();
        for c in "HQ ".chars() {
            s.push_label(c);
        }
        assert_eq!((s.label_raw(), s.label()), ("HQ ", "HQ"));
        let mut s = PinStyle::default();
        for c in "A B".chars() {
            s.push_label(c);
        }
        assert_eq!(s.compass_label(), "A B");
        assert!(s.pop_label() && s.pop_label());
        assert_eq!(
            s.compass_label(),
            "A",
            "trailing space trimmed on the compass"
        );
        assert!(s.pop_label() && !s.pop_label());
        assert_eq!(s.label(), "");
    }

    /// A click on two overlapping marks means the nearer, and the newer of
    /// a tie (the one drawn on top) — the same pick for clear, colour,
    /// picture and label.
    #[test]
    fn a_click_means_the_nearest_mark() {
        let mut p = Pins::default();
        p.toggle(0.5, 0.5);
        p.toggle(0.5 + PIN_PICK_FRAC * 1.5, 0.5);
        assert_eq!(p.marks().len(), 2, "outside the first's pick square");
        assert_eq!(p.hit(0.5 + PIN_PICK_FRAC * 0.6, 0.5), Some(0));
        assert_eq!(p.hit(0.5 + PIN_PICK_FRAC * 0.9, 0.5), Some(1));
        assert_eq!(p.hit(0.5, 0.5 + PIN_PICK_FRAC * 1.1), None);
    }

    use super::*;

    #[test]
    fn there_is_one_label_per_column() {
        assert_eq!(GRID_COLS, 16);
        assert_eq!(grid_letters(0), "A");
        assert_eq!(grid_letters(15), "P");
        // A bigger island keeps labelling rather than running off the end.
        assert_eq!(grid_letters(25), "Z");
        assert_eq!(grid_letters(26), "AA");
        assert_eq!(grid_letters(27), "AB");
        assert_eq!(grid_letters(52), "BA");
    }

    /// The identity `SHADE_FLOOR` is derived from, asserted rather than
    /// computed — flat ground must come out at the palette's own colour, or
    /// the palette is not a claim about anything.
    #[test]
    fn flat_ground_shades_to_exactly_one() {
        let flat = SHADE_FLOOR + SHADE_GAIN * LIGHT[1];
        assert!((flat - 1.0).abs() < 1e-6, "flat ground shades to {flat}");
    }

    /// West is `+x` and north is `+z` (`DECISIONS.md` 2026-08-15), so both
    /// terms are positive — and the assertion names the compass point rather
    /// than the sign, so it goes red if the axes are ever re-decided without
    /// this file being read.
    #[test]
    fn the_light_is_a_unit_vector_from_the_north_west() {
        let len = (LIGHT[0] * LIGHT[0] + LIGHT[1] * LIGHT[1] + LIGHT[2] * LIGHT[2]).sqrt();
        assert!((len - 1.0).abs() < 1e-6, "light is not unit: {len}");
        // A point one metre toward the light, read back as a bearing: the
        // light must stand in the north-west quadrant of the same card the
        // compass strip prints. This is `LIGHT` checked against the
        // convention's owner, not against a remembered sign.
        let deg = crate::look::bearing_of(LIGHT[0], LIGHT[2]);
        assert!(
            (270.0..360.0).contains(&deg),
            "the light bears {deg}°, which is not north-west"
        );
    }

    /// Row 1 is the `+z` edge and column A is the `+x` edge — both count
    /// DOWN, because north is `+z` and east is `-x`. Both halves of
    /// `grid_label` are load-bearing.
    #[test]
    fn a_one_is_the_north_west_corner() {
        // North-west: the largest z AND the largest x.
        assert_eq!(
            grid_label(ISLAND_SIZE - 1.0, ISLAND_SIZE - 1.0),
            "A1",
            "A1 is the north-west corner"
        );
        // Due south of it: same column, last row.
        assert_eq!(grid_label(ISLAND_SIZE - 1.0, 1.0), format!("A{GRID_COLS}"));
        // Due east of it: last column, first row.
        assert_eq!(grid_label(1.0, ISLAND_SIZE - 1.0), "P1");
    }

    /// The lettering agrees with the compass: walking east must walk up the
    /// alphabet, and the direction "east" comes from `look::bearing_of`
    /// rather than from a sign written down twice.
    #[test]
    fn the_columns_run_west_to_east() {
        let mid = ISLAND_SIZE * 0.5;
        // Two steps in the direction the compass calls east (90°).
        let east = (-1.0f32, 0.0f32);
        assert!((crate::look::bearing_of(east.0, east.1) - 90.0).abs() < 0.01);
        let a = grid_label(mid, mid);
        let b = grid_label(mid + east.0 * GRID_M, mid + east.1 * GRID_M);
        assert!(
            b.as_bytes()[0] > a.as_bytes()[0],
            "a step east went {a} → {b}, which runs the alphabet backwards"
        );
    }

    #[test]
    fn a_position_off_the_island_has_no_square() {
        assert_eq!(grid_label(-1.0, 10.0), "");
        assert_eq!(grid_label(10.0, ISLAND_SIZE), "");
    }

    /// North is up and east is right — **stated as compass points and
    /// resolved through `look::bearing_of`**, not as two world coordinates
    /// with directional variable names.
    ///
    /// The line this replaces was `px_west < px_east` over `x = 1` and
    /// `x = ISLAND_SIZE - 1`, which is a monotonicity claim wearing a
    /// compass's clothes: it is green whichever way the x term runs, so it
    /// held while the map was mirrored and would have held after a fix that
    /// mirrored it back. `NOW.md` §0gj named it; this is the version that
    /// can fail.
    #[test]
    fn the_map_is_north_up_and_east_right() {
        let c = ISLAND_SIZE * 0.5;
        let step = 100.0;
        for (name, want) in [
            ("north", 0.0f32),
            ("east", 90.0),
            ("south", 180.0),
            ("west", 270.0),
        ] {
            // The unit direction the compass gives that name, taken from the
            // owner rather than assumed here.
            let (dx, dz) = match name {
                "north" => (0.0, 1.0),
                "east" => (-1.0, 0.0),
                "south" => (0.0, -1.0),
                _ => (1.0, 0.0),
            };
            assert!(
                (crate::look::bearing_of(dx, dz) - want).abs() < 0.01,
                "{name} is not {want}° on the card"
            );
            let (px0, py0) = world_to_map(c, c, 256);
            let (px1, py1) = world_to_map(c + dx * step, c + dz * step, 256);
            match name {
                "north" => assert!(py1 < py0, "north must move UP the image"),
                "south" => assert!(py1 > py0, "south must move DOWN the image"),
                "east" => assert!(px1 > px0, "east must move RIGHT across the image"),
                _ => assert!(px1 < px0, "west must move LEFT across the image"),
            }
            // And the other axis must not move at all.
            if dx == 0.0 {
                assert_eq!(px0, px1, "{name} moved the column");
            } else {
                assert_eq!(py0, py1, "{name} moved the row");
            }
        }
    }

    /// The painted image and `world_to_map` must agree about which pixel a
    /// position is in — the half-cell bug the browser paid a pass for. A
    /// position sampled at a pixel centre must round-trip to that pixel.
    #[test]
    fn a_pixel_centre_round_trips_to_its_own_pixel() {
        let size = 64;
        let step = ISLAND_SIZE / size as f32;
        let half = step * 0.5;
        for (i, j) in [(0usize, 0usize), (17, 5), (63, 63), (31, 32)] {
            let (x, z) = (half + i as f32 * step, half + j as f32 * step);
            let (px, py) = world_to_map(x, z, size);
            assert_eq!(
                px.floor() as usize,
                size - 1 - i,
                "column for sample ({i},{j})"
            );
            assert_eq!(
                py.floor() as usize,
                size - 1 - j,
                "row for sample ({i},{j})"
            );
        }
    }

    /// The map is not upside down. Painted at a real seed, the northern half
    /// and the southern half must not be interchangeable — and specifically,
    /// the pixel `world_to_map` names for a known-land position must not be
    /// sea colour while the mirrored one is land.
    #[test]
    fn the_painted_island_matches_where_world_to_map_says_things_are() {
        let seed = 42u64;
        let size = 96usize;
        let mut buf = vec![0u8; size * size * 4];
        paint(seed, &terrain::haven(seed), size, &mut buf);

        // Find a land sample and a sea sample by asking the terrain directly,
        // then check the painted pixel at each agrees about which it is.
        let step = ISLAND_SIZE / size as f32;
        let half = step * 0.5;
        let mut checked_land = 0;
        let mut checked_sea = 0;
        for j in (0..size).step_by(7) {
            for i in (0..size).step_by(7) {
                let (x, z) = (half + i as f32 * step, half + j as f32 * step);
                let h = terrain::height(seed, x, z);
                // The coast's own pixel is shared: `paint` blends land and
                // sea within a pixel's rise of the waterline, so a sample
                // that close is neither and says nothing about orientation.
                let rise = ((terrain::height(seed, x + step, z)
                    - terrain::height(seed, x - step, z))
                .abs()
                .max(
                    (terrain::height(seed, x, z + step) - terrain::height(seed, x, z - step)).abs(),
                )) * 0.5;
                if (h - SEA_LEVEL).abs() < rise {
                    continue;
                }
                let (px, py) = world_to_map(x, z, size);
                let o = ((py as usize).min(size - 1) * size + (px as usize).min(size - 1)) * 4;
                let (r, g, b) = (buf[o] as f32, buf[o + 1] as f32, buf[o + 2] as f32);
                // Sea is the only thing here that is bluer than it is red.
                let bluish = b > r + 10.0;
                if h <= SEA_LEVEL {
                    assert!(bluish, "sea at ({x},{z}) painted {r},{g},{b}");
                    checked_sea += 1;
                } else {
                    assert!(!bluish, "land at ({x},{z}) painted {r},{g},{b}");
                    checked_land += 1;
                }
            }
        }
        // A vacuous pass is the failure mode: an island with no sea, or a
        // frame with no land, would satisfy every assertion above.
        assert!(checked_land > 20, "only {checked_land} land samples");
        assert!(checked_sea > 20, "only {checked_sea} sea samples");
    }

    #[test]
    fn every_pixel_is_opaque_and_none_is_left_black() {
        let size = 48;
        let mut buf = vec![0u8; size * size * 4];
        paint(7, &terrain::haven(7), size, &mut buf);
        for p in buf.chunks_exact(4) {
            assert_eq!(p[3], 255, "a transparent pixel");
            assert!(
                p[0] as u16 + p[1] as u16 + p[2] as u16 > 30,
                "an unpainted pixel"
            );
        }
    }

    // ---- the blight overlay ---------------------------------------------

    use sim_core::blight::{self, Plan};

    const BLIGHT_SEED: u64 = 20260731;

    fn overlay(cache: &BlightCache, now: &blight::Now) -> Vec<u8> {
        let mut out = vec![0u8; cache.size() * cache.size() * 4];
        paint_blight(cache, now, &mut out);
        out
    }

    fn opaque(buf: &[u8]) -> usize {
        buf.chunks_exact(4).filter(|p| p[3] > 0).count()
    }

    /// Wipe day IS the heart, and the base map already drew the heart: the
    /// overlay adds nothing anywhere.
    #[test]
    fn the_blight_overlay_is_clear_on_wipe_day() {
        let haven = terrain::haven(BLIGHT_SEED);
        let cache = BlightCache::new(BLIGHT_SEED, &haven, 64);
        let now = blight::now(&Plan::new(BLIGHT_SEED, 9, &haven), &haven, 0, 0);
        assert_eq!(opaque(&overlay(&cache, &now)), 0);
    }

    /// The green grows on the map as the wipe ages, and never reaches the sea.
    #[test]
    fn the_overlay_grows_with_the_wipe_and_never_paints_the_sea() {
        let haven = terrain::haven(BLIGHT_SEED);
        let cache = BlightCache::new(BLIGHT_SEED, &haven, 64);
        let plan = Plan::new(BLIGHT_SEED, 9, &haven);
        let early = overlay(&cache, &blight::now(&plan, &haven, 0, 0));
        let late = overlay(
            &cache,
            &blight::now(&plan, &haven, 168 * blight::TICKS_PER_HOUR, 2),
        );
        assert!(
            opaque(&late) > opaque(&early) + 20,
            "the overlay did not grow"
        );
        let size = cache.size();
        for j in 0..size {
            for i in 0..size {
                if cache.h[j * size + i] > SEA_LEVEL {
                    continue;
                }
                let o = ((size - 1 - j) * size + (size - 1 - i)) * 4;
                assert_eq!(late[o + 3], 0, "the overlay painted the sea at ({i},{j})");
            }
        }
    }

    /// The overlay lands where `world_to_map` puts the world, with the base
    /// map's own flips: an outbreak on known land shows on its own texel and
    /// not on the mirrored or the flipped one.
    #[test]
    fn the_blight_overlay_lands_where_world_to_map_says() {
        let haven = terrain::haven(BLIGHT_SEED);
        let size = 64;
        let cache = BlightCache::new(BLIGHT_SEED, &haven, size);
        let step = ISLAND_SIZE / size as f32;
        // The highest texel well clear of the heart, and of both centre
        // lines, so its mirror and its flip are other ground.
        let off_centre = |k: usize| (2 * k as i64 - size as i64 + 1).abs() > 12;
        let (mut best, mut at) = (f32::MIN, (0usize, 0usize));
        for j in (size / 8..7 * size / 8).filter(|j| off_centre(*j)) {
            for i in (size / 8..7 * size / 8).filter(|i| off_centre(*i)) {
                let (x, z) = (step * 0.5 + i as f32 * step, step * 0.5 + j as f32 * step);
                let (dx, dz) = (x - terrain::FEL_HEART.0, z - terrain::FEL_HEART.1);
                let h = cache.h[j * size + i];
                if dx * dx + dz * dz > 1_000.0 * 1_000.0 && h > best {
                    best = h;
                    at = (i, j);
                }
            }
        }
        assert!(
            best > terrain::BEACH_MAX_H + blight::COAST_M,
            "no inland texel"
        );
        let (x, z) = (
            step * 0.5 + at.0 as f32 * step,
            step * 0.5 + at.1 as f32 * step,
        );
        let mut now = blight::now(&Plan::new(BLIGHT_SEED, 9, &haven), &haven, 0, 0);
        now.n = 1;
        now.discs[0] = blight::Disc {
            x,
            z,
            r: 3.0 * step,
            depth: 0.8,
            hot: false,
        };
        let buf = overlay(&cache, &now);
        let (fx, fy) = world_to_map(x, z, size);
        let (px, py) = (fx as usize, fy as usize);
        let alpha = |px: usize, py: usize| buf[(py * size + px) * 4 + 3];
        assert!(alpha(px, py) > 0, "the outbreak is not on its own texel");
        assert_eq!(alpha(size - 1 - px, py), 0, "the overlay is mirrored");
        assert_eq!(alpha(px, size - 1 - py), 0, "the overlay is flipped");
    }

    // ---- the markers ----------------------------------------------------

    use sim_core::deploy::{DeployDef, ARCH_BOX, ARCH_DOOR, ARCH_FIRE};
    use sim_core::terrain::MINOR_SITES;

    /// `1 + MINOR_SITES` site marks lead every resolve — the pad plus
    /// every lesser tier, which is what `Haven::minor` holds.
    const SITES: usize = 1 + MINOR_SITES;

    /// The whole authored tier: the sites, then every live landmark.
    fn authored(haven: &Haven) -> usize {
        SITES
            + usize::from(haven.town.live)
            + usize::from(haven.ziggurat.live)
            + haven.marks.iter().filter(|m| m.live).count()
    }

    fn defs_with(arches: &[u8]) -> (DeployContent, u16) {
        let mut d = DeployContent::EMPTY;
        for (i, &arch) in arches.iter().enumerate() {
            d.defs[i] = DeployDef {
                arch,
                ..DeployDef::INERT
            };
        }
        d.def_count = arches.len() as u16;
        (d, arches.len() as u16)
    }

    fn rec_at(cx: u16, cz: u16, row: u8) -> DeployRec {
        DeployRec {
            cx,
            cz,
            row,
            ..DeployRec::default()
        }
    }

    /// A work lands in the authored tier, named, where `sim_core::spot` puts
    /// its terminal; a stone lands behind what is yours; a work on a site the
    /// seed lacks is not drawn.
    #[test]
    fn works_and_stones_are_marked_where_the_sim_stands_them() {
        use sim_core::spot::{Spot, SITE_TOWN};
        let haven = terrain::haven(20_260_731);
        let (defs, have) = defs_with(&[]);
        let at_town = Spot {
            site: SITE_TOWN,
            ..Spot::default()
        };
        // A landmark kind this seed has none of, found rather than named:
        // which kinds stand where follows the ground they stand on.
        let nowhere = (sim_core::spot::SITE_LANDMARK0..=sim_core::spot::SITE_MAX)
            .map(|site| Spot {
                site,
                ..Spot::default()
            })
            .find(|p| sim_core::spot::world(&haven, p).is_none())
            .expect("this seed lacks at least one landmark kind");
        let mut arc = ArcMarks::default();
        arc.add_work(at_town, "THE CRUCIBLE");
        arc.add_work(nowhere, "THE LOST");
        arc.add_stone(at_town);
        let mut out = Marks::default();
        resolve_marks(&mut out, &haven, &[], &defs, have, &[], 0, &[], &arc);

        let works: Vec<&Mark> = out.a[..out.count]
            .iter()
            .filter(|m| m.kind == MarkKind::Work)
            .collect();
        assert_eq!(works.len(), 1, "the work with no site is not drawn");
        assert_eq!(works[0].label.as_str(), Some("THE CRUCIBLE"));
        let (x, _, z) = sim_core::spot::world(&haven, &at_town).unwrap();
        let (px, py) = world_to_map(x, z, 1);
        assert_eq!((works[0].px, works[0].py), (px, py));
        assert_eq!(
            out.a[authored(&haven)].kind,
            MarkKind::Work,
            "in the authored tier"
        );
        assert_eq!(out.a[out.count - 1].kind, MarkKind::Stone);
        assert_eq!(
            MarkLabel::new("ÉÉÉÉÉÉÉÉÉÉÉÉÉ").as_str().map(str::len),
            Some(24)
        );
    }

    /// The authored tier is real, first, and lands where the terrain says the
    /// pad is — through the SAME projection everything else uses. This is the
    /// `NOW.md` §0a item: the one authored destination was unfindable.
    #[test]
    fn the_haven_leads_and_lands_on_its_own_pixel() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[]);
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &[],
            &defs,
            have,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(
            out.count,
            authored(&haven),
            "haven + {MINOR_SITES} lesser sites + the landmarks"
        );
        assert_eq!(out.dropped, 0);
        assert_eq!(out.a[0].kind, MarkKind::Haven);
        let (px, py) = world_to_map(haven.x, haven.z, 1);
        assert_eq!((out.a[0].px, out.a[0].py), (px, py));
        // On the island, strictly — a fraction at 0 or 1 is a pad in the sea.
        for m in &out.a[..out.count] {
            assert!(
                m.px > 0.0 && m.px < 1.0,
                "{:?} off the map: {}",
                m.kind,
                m.px
            );
            assert!(
                m.py > 0.0 && m.py < 1.0,
                "{:?} off the map: {}",
                m.kind,
                m.py
            );
        }
        for (k, m) in out.a[1..SITES].iter().enumerate() {
            let w = &haven.minor[k];
            assert_eq!(
                m.kind,
                if sim_core::depot::is_depot(w) {
                    MarkKind::Depot
                } else {
                    MarkKind::Waystation
                }
            );
            assert_eq!((m.px, m.py), world_to_map(w.x, w.z, 1));
        }
    }

    /// A bed marks the cell CENTRE — `interact::resolve`'s metric — and a bag
    /// marks its dequantized drop position, both through `world_to_map`. The
    /// bag lands FIRST after the authored tier — the rank the cap enforces.
    #[test]
    fn anchors_mark_where_the_thing_stands() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[ARCH_BAG, ARCH_HEARTH]);
        let deploys = [rec_at(100, 200, 0), rec_at(300, 400, 1)];
        let bags = [WireBag {
            id: 9,
            qx: 40_000,
            qy: 123_456, // y has no map axis; a wild value must not matter
            qz: 20_000,
            kind: 0,
        }];
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &bags,
            0,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(out.count, authored(&haven) + 3);
        let half = BUILD_CELL_M * 0.5;
        let bag = &out.a[authored(&haven)];
        assert_eq!(bag.kind, MarkKind::Backpack);
        assert_eq!(
            (bag.px, bag.py),
            world_to_map(40_000.0 * POS_XZ_Q, 20_000.0 * POS_XZ_Q, 1)
        );
        let bed = &out.a[authored(&haven) + 1];
        assert_eq!(bed.kind, MarkKind::Bed);
        assert_eq!(
            (bed.px, bed.py),
            world_to_map(100.0 * BUILD_CELL_M + half, 200.0 * BUILD_CELL_M + half, 1)
        );
        assert_eq!(out.a[authored(&haven) + 2].kind, MarkKind::Hearth);
    }

    /// Boxes, doors and fires stay off the map — the marked set is the two
    /// anchors a base has one of, not everything a base is made of.
    #[test]
    fn unmarked_archetypes_stay_off_the_map() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[ARCH_BOX, ARCH_DOOR, ARCH_FIRE]);
        let deploys = [rec_at(10, 10, 0), rec_at(11, 10, 1), rec_at(12, 10, 2)];
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );
        assert_eq!(out.count, authored(&haven), "only the authored tier");
    }

    /// An undripped row reads as `DeployDef::INERT`, whose arch is `ARCH_BAG`
    /// — so without the `have` guard a deployable this client has not been
    /// told about yet is drawn as somebody's bed.
    #[test]
    fn a_row_past_the_drip_is_not_guessed_at() {
        let haven = terrain::haven(42);
        // The defs SAY bag at row 0, but the drip has delivered nothing.
        let (defs, _) = defs_with(&[ARCH_BAG]);
        let deploys = [rec_at(10, 10, 0)];
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            0,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );
        assert_eq!(out.count, authored(&haven), "an unknown row must not mark");
    }

    /// The cap drops NEWEST, counts what it dropped, and can never cost the
    /// authored tier, which pushes first.
    #[test]
    fn the_cap_drops_newest_and_says_so() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[]);
        let over = 20;
        let bags: Vec<WireBag> = (0..MAP_MARKS_MAX + over)
            .map(|i| WireBag {
                id: i as u32,
                qx: 30_000 + i as i32,
                qy: 0,
                qz: 30_000,
                kind: 0,
            })
            .collect();
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &[],
            &defs,
            have,
            &bags,
            0,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(out.count, MAP_MARKS_MAX);
        assert_eq!(out.dropped, authored(&haven) + over);
        assert_eq!(out.a[0].kind, MarkKind::Haven, "authored is never dropped");
        // A second resolve on the same `Marks` starts clean — the reuse bug
        // the browser gated (an accumulating set draws yesterday's bags).
        resolve_marks(
            &mut out,
            &haven,
            &[],
            &defs,
            have,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );
        assert_eq!(out.count, authored(&haven));
        assert_eq!(out.dropped, 0);
    }

    /// `NOW.md` §0die: on a busy shard the deploy mirror alone can fill the
    /// cap, and bags used to push LAST — so your own bag, arriving newest,
    /// was the first mark the cap ate. `WireBag` carries no owner (the
    /// server's broadcast drops the victim id at `WireBag::of`), so the map
    /// cannot rank YOUR bag above a stranger's; what it can do is rank every
    /// bag above the anchor tier, and this holds it: the cap full of
    /// strangers' beds, the owner's bag arriving last, and the bag survives.
    #[test]
    fn a_bag_outranks_a_wall_of_strangers_beds() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[ARCH_BAG]);
        // Enough beds to fill the cap on their own.
        let deploys: Vec<DeployRec> = (0..MAP_MARKS_MAX).map(|i| rec_at(i as u16, 7, 0)).collect();
        // The owner's bag: dropped newest, handed to the resolve last.
        let bags = [WireBag {
            id: 1,
            qx: 40_000,
            qy: 0,
            qz: 20_000,
            kind: 0,
        }];
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &bags,
            0,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(out.count, MAP_MARKS_MAX);
        assert_eq!(
            out.dropped,
            authored(&haven) + 1 + deploys.len() - MAP_MARKS_MAX
        );
        let n = out.a[..out.count]
            .iter()
            .filter(|m| m.kind == MarkKind::Backpack)
            .count();
        assert_eq!(n, 1, "the bag must survive a cap full of beds");
    }

    /// The whole of §0die's ask, now that the client can tag its own bag:
    /// a cap-full of STRANGER BAGS — the one flood the bags-above-anchors
    /// rank cannot beat — and the owner's, dropped newest and handed to
    /// the resolve last, still survives, because the tagged bag is pushed
    /// directly behind the authored tier. Red under the untagged ordering
    /// (own_bag = 0 drops it: the newest bag is the first one eaten).
    #[test]
    fn the_owners_own_bag_outranks_a_shard_of_strangers_bags() {
        let haven = terrain::haven(42);
        let (defs, _) = defs_with(&[]);
        let mut bags: Vec<WireBag> = (0..MAP_MARKS_MAX)
            .map(|i| WireBag {
                id: 100 + i as u32,
                qx: 30_000 + i as i32,
                qy: 0,
                qz: 30_000,
                kind: 0,
            })
            .collect();
        bags.push(WireBag {
            id: 7,
            qx: 40_000,
            qy: 0,
            qz: 20_000,
            kind: 0,
        });
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &[],
            &defs,
            0,
            &bags,
            7,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(out.count, MAP_MARKS_MAX);
        let (px, py) = world_to_map(40_000.0 * POS_XZ_Q, 20_000.0 * POS_XZ_Q, 1);
        assert!(
            out.a[..out.count].iter().any(|m| (m.px, m.py) == (px, py)),
            "the owner's bag must survive a cap full of strangers' bags"
        );
    }

    /// The rank is not an exemption: bags still pay the cap against each
    /// other. A shard with more standing bags than slots drops the newest
    /// bag — a stranger's, the owner's, the policy cannot tell and does not
    /// bend (wall 4: the cap does not move, drop-newest stays stated).
    #[test]
    fn a_strangers_bag_is_still_cappable() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[]);
        let bags: Vec<WireBag> = (0..MAP_MARKS_MAX + 1)
            .map(|i| WireBag {
                id: i as u32,
                qx: 30_000 + i as i32,
                qy: 0,
                qz: 30_000,
                kind: 0,
            })
            .collect();
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &[],
            &defs,
            have,
            &bags,
            0,
            &[],
            &ArcMarks::default(),
        );

        assert_eq!(out.count, MAP_MARKS_MAX);
        assert_eq!(out.dropped, authored(&haven) + 1, "the overflow is counted");
        // Drop-newest with the authored tier pushed first: the last
        // The authored tier + 1 bags are all refused; the very last is the cheapest
        // to name, so the assert names it.
        let last = bags.last().unwrap();
        let (px, py) = world_to_map(last.qx as f32 * POS_XZ_Q, last.qz as f32 * POS_XZ_Q, 1);
        assert!(
            !out.a[..out.count].iter().any(|m| (m.px, m.py) == (px, py)),
            "drop-newest means the LAST bag is the one refused"
        );
    }

    /// `NOW.md` §0die remainder 1: beds did not get the ranking backpacks
    /// did. The deploy mirror cannot say whose a bed is, but the `SUB_BAGS`
    /// own-fact can — a mirror record matching an own anchor by address is
    /// pushed ahead of the stranger tier. Here a cap-full of STRANGER beds
    /// arrives first and the owner's bed is handed to the resolve last;
    /// under the unranked ordering (own_beds = &[]) it is the first mark
    /// the cap eats, and the second resolve below proves exactly that.
    #[test]
    fn your_own_bed_outranks_a_shard_of_strangers_beds() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[ARCH_BAG]);
        // Enough stranger beds to fill the cap on their own, then yours.
        let mut deploys: Vec<DeployRec> =
            (0..MAP_MARKS_MAX).map(|i| rec_at(i as u16, 7, 0)).collect();
        deploys.push(rec_at(500, 400, 0));
        let own = [anchor(500, 400, true)];
        let half = BUILD_CELL_M * 0.5;
        let (px, py) = world_to_map(500.0 * BUILD_CELL_M + half, 400.0 * BUILD_CELL_M + half, 1);

        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &[],
            0,
            &own,
            &ArcMarks::default(),
        );
        assert_eq!(out.count, MAP_MARKS_MAX);
        assert_eq!(
            out.a[..out.count]
                .iter()
                .filter(|m| (m.px, m.py) == (px, py))
                .count(),
            1,
            "the owner's bed must survive the cap, drawn exactly once"
        );
        // Directly behind the authored tier — the rank that makes the
        // survival a property, and (reverse draw order) draws it on top.
        assert_eq!(out.a[authored(&haven)].kind, MarkKind::Bed);
        assert_eq!(
            (out.a[authored(&haven)].px, out.a[authored(&haven)].py),
            (px, py)
        );

        // The same shard with no tag: drop-newest eats exactly this bed —
        // the defect this test exists to hold closed.
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );
        assert!(
            !out.a[..out.count].iter().any(|m| (m.px, m.py) == (px, py)),
            "untagged, the newest bed is the first mark the cap eats"
        );
    }

    /// The tag re-ranks, never duplicates or invents: with room for
    /// everyone the mark count is unchanged, an own anchor whose bed the
    /// mirror no longer holds draws nothing (the mirror is the truth), and
    /// a hearth is not swept into the tier by sharing an address.
    #[test]
    fn an_own_bed_is_reranked_not_redrawn() {
        let haven = terrain::haven(42);
        let (defs, have) = defs_with(&[ARCH_BAG, ARCH_HEARTH]);
        // A STRANGER's bed first in the mirror, then yours, then a hearth
        // on your bed's cell — so "yours is first" below can only pass if
        // the tag re-ranked it past the stranger's.
        let mut deploys = [rec_at(11, 20, 0), rec_at(10, 20, 0), rec_at(10, 20, 1)];
        let own = [anchor(10, 20, true), anchor(900, 900, true)];
        let mut out = Marks::default();
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            have,
            &[],
            0,
            &own,
            &ArcMarks::default(),
        );

        assert_eq!(out.count, authored(&haven) + 3, "re-ranked, not duplicated");
        assert_eq!(
            out.a[authored(&haven)].kind,
            MarkKind::Bed,
            "yours is first"
        );
        let half = BUILD_CELL_M * 0.5;
        let (px, py) = world_to_map(10.0 * BUILD_CELL_M + half, 20.0 * BUILD_CELL_M + half, 1);
        assert_eq!(
            (out.a[authored(&haven)].px, out.a[authored(&haven)].py),
            (px, py)
        );
        // The destroyed bed's anchor (900, 900) drew nothing: no mark
        // stands at its cell.
        let (gx, gy) = world_to_map(900.0 * BUILD_CELL_M + half, 900.0 * BUILD_CELL_M + half, 1);
        assert!(
            !out.a[..out.count].iter().any(|m| (m.px, m.py) == (gx, gy)),
            "an anchor with no mirror record must draw nothing"
        );
        // The hearth on the shared cell stayed a hearth in the anchor tier.
        assert_eq!(
            out.a[..out.count]
                .iter()
                .filter(|m| m.kind == MarkKind::Hearth)
                .count(),
            1
        );

        // An undripped row cannot be tagged either — the INERT-reads-as-bag
        // guard holds inside the own tier too.
        deploys[0].row = 1; // hearth row, but pretend the drip is behind
        resolve_marks(
            &mut out,
            &haven,
            &deploys,
            &defs,
            0,
            &[],
            0,
            &own,
            &ArcMarks::default(),
        );
        assert_eq!(out.count, authored(&haven), "an unknown row must not mark");
    }

    /// No marker fill may sit near a ground colour — a marker that shares
    /// one vanishes over exactly that biome. Measured, not eyeballed: every
    /// live kind keeps at least one channel 40 steps off every ground colour.
    ///
    /// [`ROAD`] is in the list because it IS one now, and it is the one that
    /// would bite hardest: the ring is where players walk, so a marker that
    /// matched it would disappear on exactly the part of the island the map
    /// is most often read about. It is also the closest call in the table —
    /// `Backpack`'s straw is 59 from `SAND` by euclidean distance and passes
    /// on the per-channel rule this test actually states, which is why the
    /// rule is per-channel and written down rather than re-derived.
    #[test]
    fn marker_fills_are_not_the_ground_palette() {
        let grounds = [
            SAND,
            GRASS,
            LITTER,
            ROCK,
            FEL_GROUND,
            FEL_HOT,
            SEA_SHALLOW,
            SEA_DEEP,
            ROAD,
        ];
        for kind in [
            MarkKind::Haven,
            MarkKind::Town,
            MarkKind::Monument,
            MarkKind::Waystation,
            MarkKind::Depot,
            MarkKind::Bed,
            MarkKind::BedSpent,
            MarkKind::Hearth,
            MarkKind::Backpack,
            MarkKind::Work,
            MarkKind::Stone,
        ] {
            let f = kind.fill();
            for g in grounds {
                let apart = (0..3).any(|c| (f[c] - g[c]).abs() >= 40.0);
                assert!(apart, "{kind:?} fill {f:?} vanishes over {g:?}");
            }
        }
    }

    // ── The roads ─────────────────────────────────────────────────────────
    //
    // Painted from `terrain::road_band` — the same law the shading vertex,
    // the scatter veto and the clutter tile ask. What is gated here is NOT
    // that law (it has `sim-core/tests/road.rs` and `side_road.rs`); it is
    // that `paint` plumbed it through: the right band at the right pixel,
    // over land only, three bands that are three different pictures.

    /// How far off neutral a colour is. The channel [`ROAD`]'s own doc says
    /// it spends — every ground identity here is saturated and the road is
    /// the only thing on the island that is not, so this reads the blend
    /// back out without needing the ground colour the blend started from.
    fn saturation(c: [f32; 3]) -> f32 {
        let max = c[0].max(c[1]).max(c[2]);
        let min = c[0].min(c[1]).min(c[2]);
        if max <= 0.0 {
            return 0.0;
        }
        (max - min) / max
    }

    /// The shard's own seed, so a number measured here is about the island a
    /// player actually walks.
    const SEED: u64 = 20260731;
    /// 8 m a pixel — the terrain cell exactly, so nothing measured is
    /// limited by the image.
    const PAINT_PX: usize = 256;

    /// Every land sample, with its band and the saturation it was painted at.
    fn road_scan() -> [(f32, usize); 3] {
        let haven = terrain::haven(SEED);
        let mut buf = vec![0u8; PAINT_PX * PAINT_PX * 4];
        paint(SEED, &haven, PAINT_PX, &mut buf);
        let step = ISLAND_SIZE / PAINT_PX as f32;
        let half = step * 0.5;
        let mut out = [(0.0f32, 0usize); 3];
        for j in 0..PAINT_PX {
            let z = half + j as f32 * step;
            for i in 0..PAINT_PX {
                let x = half + i as f32 * step;
                if terrain::height(SEED, x, z) <= SEA_LEVEL {
                    // A road may never reach the water, and both halves have
                    // to break for it to: `ring_band_in` refuses a sample
                    // below `LAND_MIN_H`, and `paint` only asks on land.
                    assert_ne!(
                        terrain::road_band(SEED, &haven, x, z),
                        terrain::RoadBand::Carriageway,
                        "a road reached the water at ({x:.0}, {z:.0})"
                    );
                    continue;
                }
                let (fx, fy) = world_to_map(x, z, PAINT_PX);
                let o = (fy as usize * PAINT_PX + fx as usize) * 4;
                let s = saturation([buf[o] as f32, buf[o + 1] as f32, buf[o + 2] as f32]);
                let k = match terrain::road_band(SEED, &haven, x, z) {
                    terrain::RoadBand::Off => 0,
                    terrain::RoadBand::Shoulder => 1,
                    terrain::RoadBand::Carriageway => 2,
                };
                out[k].0 += s;
                out[k].1 += 1;
            }
        }
        out
    }

    /// The road is on the map, it is on the land, and the island around it
    /// still has its palette.
    ///
    /// That last clause is the one doing work: every assertion about the
    /// road being NEUTRAL is satisfied by a map that lost its colour
    /// altogether, which is the `water_carry.rs` shape `CLAUDE.md` records —
    /// a gate green because the thing it measures never happened.
    #[test]
    fn the_ring_road_is_painted_and_it_is_on_the_land() {
        let bands = road_scan();
        assert!(
            bands[2].1 > 200,
            "only {} carriageway pixels — the ring road is not on the map",
            bands[2].1
        );
        let ground = bands[0].0 / bands[0].1 as f32;
        assert!(
            ground > 0.20,
            "the land off the road has a mean saturation of {ground:.3} — the \
             palette is washed out and every road assertion here is vacuous"
        );
    }

    /// Three bands, three different pictures, in the right order.
    ///
    /// A shoulder mix of 0 paints nothing and a mix of 1 makes the shoulder
    /// the road; both are green on the test above, which is why this exists.
    #[test]
    fn the_shoulder_sits_between_the_carriageway_and_the_ground() {
        let bands = road_scan();
        let mean = |k: usize| {
            assert!(bands[k].1 > 60, "band {k} has only {} samples", bands[k].1);
            bands[k].0 / bands[k].1 as f32
        };
        let (off, shoulder, road) = (mean(0), mean(1), mean(2));
        assert!(
            off > shoulder && shoulder > road,
            "saturation must fall ground -> shoulder -> carriageway: \
             {off:.3} / {shoulder:.3} / {road:.3}"
        );
    }

    // ── The grid's labels ─────────────────────────────────────────────────

    /// All 256 cells are distinct, and the cell label agrees with the
    /// readout the player reads out loud.
    ///
    /// **The agreement is the point.** The map screen prints a label in every
    /// cell and the line above the island prints the one square the player is
    /// standing in; they come off one function so a second copy in the render
    /// layer cannot drift. The way that would fail is the worst available — a
    /// map right about everything that lies by one square when you read it to
    /// somebody.
    #[test]
    fn every_cell_is_its_own_square_and_the_readout_agrees() {
        let mut seen = std::collections::HashSet::new();
        for row in 0..GRID_COLS {
            for col in 0..GRID_COLS {
                let label = grid_cell_label(col, row);
                assert!(seen.insert(label.clone()), "two cells both read {label}");
                // This cell's centre in world axes, through the two flips —
                // and it has to come back naming this cell.
                let x = ISLAND_SIZE - (col as f32 + 0.5) * GRID_M;
                let z = ISLAND_SIZE - (row as f32 + 0.5) * GRID_M;
                assert_eq!(
                    grid_label(x, z),
                    label,
                    "the readout and the cell label disagree at ({col}, {row})"
                );
            }
        }
        assert_eq!(seen.len(), GRID_COLS * GRID_COLS);
        // A1 is the north-west corner, which is the convention the compass
        // strip and both image flips rest on.
        assert_eq!(grid_cell_label(0, 0), "A1");
        assert_eq!(grid_label(ISLAND_SIZE - 1.0, ISLAND_SIZE - 1.0), "A1");
    }

    // ── The markers' pictures and names ───────────────────────────────────

    /// Every kind. The `match` is what keeps it honest: a kind added without
    /// a row here fails to compile rather than going unchecked.
    fn all_kinds() -> [MarkKind; 13] {
        let all = [
            MarkKind::None,
            MarkKind::Haven,
            MarkKind::Town,
            MarkKind::Monument,
            MarkKind::Waystation,
            MarkKind::Depot,
            MarkKind::Landmark,
            MarkKind::Bed,
            MarkKind::BedSpent,
            MarkKind::Hearth,
            MarkKind::Backpack,
            MarkKind::Work,
            MarkKind::Stone,
        ];
        for k in all {
            match k {
                MarkKind::None
                | MarkKind::Haven
                | MarkKind::Town
                | MarkKind::Monument
                | MarkKind::Waystation
                | MarkKind::Depot
                | MarkKind::Landmark
                | MarkKind::Bed
                | MarkKind::BedSpent
                | MarkKind::Hearth
                | MarkKind::Backpack
                | MarkKind::Work
                | MarkKind::Stone => {}
            }
        }
        all
    }

    /// Every drawn kind asks for a picture, and only the never-drawn one
    /// does not. That the file exists is `tests/ui.rs` §H's half — this is
    /// the half that does not need the filesystem.
    #[test]
    fn every_drawn_mark_asks_for_a_picture() {
        for k in all_kinds() {
            assert_eq!(
                k.icon().is_none(),
                k == MarkKind::None,
                "{k:?} is the wrong way round about having an icon"
            );
        }
        // The two beds share a drawing for `fill`'s reason: the colour and
        // the picture say "a bed of yours" and the WEIGHT says whether it
        // will answer.
        assert_eq!(MarkKind::Bed.icon(), MarkKind::BedSpent.icon());
        // Authored destinations share a picture; name and size distinguish
        // their place in the world.
        assert_eq!(MarkKind::Haven.icon(), MarkKind::Waystation.icon());
        assert_eq!(MarkKind::Haven.icon(), MarkKind::Depot.icon());
    }

    /// Only an authored destination is named. A label on a bed or a bag
    /// would print the same word a dozen times over the island and bury the
    /// two places that are landmarks.
    #[test]
    fn only_the_authored_tier_is_named() {
        assert_eq!(MarkKind::Depot.site_label(), Some("DEPOT"));
        for k in all_kinds() {
            assert_eq!(
                k.site_label().is_some(),
                matches!(
                    k,
                    MarkKind::Haven
                        | MarkKind::Town
                        | MarkKind::Monument
                        | MarkKind::Waystation
                        | MarkKind::Depot
                ),
                "{k:?} is the wrong way round about carrying a name"
            );
        }
    }

    /// The zero of the marker array is `None` — a stale slot cannot draw a
    /// bed, and `None` is black so drawing it anyway would be visible.
    #[test]
    fn a_stale_slot_is_nothing() {
        assert_eq!(MarkKind::default(), MarkKind::None);
        assert_eq!(Mark::default().kind, MarkKind::None);
        assert_eq!(MarkKind::None.fill(), [0.0, 0.0, 0.0]);
    }

    // ---- the death screen's map (bag choice v0) --------------------------

    fn anchor(cx: u16, cz: u16, ready: bool) -> BagAnchor {
        BagAnchor {
            cx,
            cz,
            level: 0,
            ready,
            wait_s: if ready { 0 } else { 60 },
        }
    }

    /// A ready bag and a spent one are different KINDS, so the renderer's
    /// exhaustive match has to draw them differently — a bool would have
    /// drawn one over the other with nothing to notice.
    #[test]
    fn a_spent_bag_is_not_the_same_mark_as_a_ready_one() {
        let mut out = Marks::default();
        resolve_wake_marks(&mut out, &[anchor(10, 20, true), anchor(11, 20, false)]);
        assert_eq!(out.count, 2);
        assert_eq!(out.a[0].kind, MarkKind::Bed);
        assert_eq!(out.a[1].kind, MarkKind::BedSpent);
        // …and the same blue either way: shape is the channel, not colour.
        assert_eq!(MarkKind::Bed.fill(), MarkKind::BedSpent.fill());
    }

    /// The wake marks are the bag buttons on the death screen's map and
    /// nothing else: the skull where you fell and the named places are drawn
    /// around them, never mixed into the list a click is resolved against.
    #[test]
    fn the_wake_marks_are_only_your_own_bags() {
        let mut out = Marks::default();
        resolve_wake_marks(&mut out, &[anchor(10, 20, true)]);
        assert_eq!(out.count, 1, "the wake map drew something besides the bags");
        assert!(
            out.a[..out.count]
                .iter()
                .all(|m| matches!(m.kind, MarkKind::Bed | MarkKind::BedSpent)),
            "the wake map drew a kind that is not one of your own bags"
        );
        // No bags is an empty map and not a haven ring: this screen answers
        // "where can I wake", and with no answer there is nothing to draw.
        resolve_wake_marks(&mut out, &[]);
        assert_eq!(out.count, 0);
        assert_eq!(out.dropped, 0);
    }

    /// The two maps put the same bag on the same pixel. They are separate
    /// functions over separate data — the island map reads the broadcast
    /// deploy mirror, this reads the own-fact list — and a projection that
    /// disagreed between them would be right on one screen and wrong on
    /// the other, which is the positional-payload defect class exactly.
    #[test]
    fn the_two_maps_agree_about_where_a_bag_is() {
        let (defs, have) = defs_with(&[ARCH_BAG]);
        let haven = terrain::haven(42);
        let mut island = Marks::default();
        resolve_marks(
            &mut island,
            &haven,
            &[rec_at(37, 91, 0)],
            &defs,
            have,
            &[],
            0,
            &[],
            &ArcMarks::default(),
        );
        let bed = island.a[..island.count]
            .iter()
            .find(|m| m.kind == MarkKind::Bed)
            .expect("the island map drew the bed");

        let mut wake = Marks::default();
        resolve_wake_marks(&mut wake, &[anchor(37, 91, true)]);
        assert_eq!(wake.count, 1);
        assert_eq!(
            (wake.a[0].px, wake.a[0].py),
            (bed.px, bed.py),
            "the death screen and the island map disagree about where a bag is"
        );
    }

    /// The cap holds here too. It cannot be reached today — `BAG_CAP` is 8
    /// against `MAP_MARKS_MAX`'s 64 — and it is asserted anyway, because a
    /// cap that is only correct while another crate's constant stays put is
    /// not a cap (wall 4).
    #[test]
    fn the_wake_map_is_bounded_and_says_so() {
        let over = 5;
        let bags: Vec<BagAnchor> = (0..MAP_MARKS_MAX + over)
            .map(|i| anchor((i % 1000) as u16, 7, i % 2 == 0))
            .collect();
        let mut out = Marks::default();
        resolve_wake_marks(&mut out, &bags);
        assert_eq!(out.count, MAP_MARKS_MAX);
        assert_eq!(out.dropped, over);
    }

    /// The zoomed map: the spot under the crosshair stays under it, the
    /// island never leaves the window, and the two projections invert.
    #[test]
    fn the_map_zooms_about_the_crosshair_and_keeps_the_island_on_screen() {
        let (w, h) = (1920.0, 1080.0);
        let mut v = MapView::default();
        // Zoomed out: the island fits the short side, centred.
        assert_eq!(v.rect(w, h), (420.0, 0.0, 1080.0));
        let (fx, fy) = v.to_frac(w, h, 700.0, 300.0);
        let (sx, sy) = v.to_screen(w, h, fx, fy);
        assert!((sx - 700.0).abs() < 1e-3 && (sy - 300.0).abs() < 1e-3);

        // In about a point well inside: it stays put.
        v.zoom_about(w, h, 700.0, 300.0, 2.5);
        let (gx, gy) = v.to_frac(w, h, 700.0, 300.0);
        assert!((gx - fx).abs() < 1e-4 && (gy - fy).abs() < 1e-4, "{v:?}");

        // Past the cap clamps; the island still covers the window.
        v.zoom_about(w, h, 0.0, 0.0, 99.0);
        assert_eq!(v.zoom, ZOOM_MAX);
        let (l, t, side) = v.rect(w, h);
        assert!(l <= 0.0 && t <= 0.0 && l + side >= w && t + side >= h);

        // A drag cannot pull it off either.
        v.pan_px(w, h, 1e6, -1e6);
        let (l, t, side) = v.rect(w, h);
        assert!(l <= 1e-3 && t + side >= h - 1e-3, "{v:?}");

        // Back out: re-centred on the axis it no longer fills.
        v.zoom_about(w, h, 0.0, 0.0, ZOOM_MIN);
        assert_eq!((v.cx, v.cy), (0.5, 0.5));
    }

    fn set_of(labels: &[&str]) -> protocol::PinSet {
        let mut set = protocol::PinSet::NONE;
        for (i, l) in labels.iter().enumerate() {
            assert!(set.push(protocol::WirePin::new(10 * i as u16, 7, 1, 2, l).unwrap()));
        }
        set
    }

    fn team_of(ids: &[(u32, u8)]) -> protocol::TeamView {
        let mut v = protocol::TeamView::NONE;
        v.leader = ids[0].0;
        for (i, &(id, state)) in ids.iter().enumerate() {
            v.members[i] = protocol::TeamMember {
                id,
                state,
                ..Default::default()
            };
        }
        v.count = ids.len() as u8;
        v
    }

    /// Your marks go to the team as the wire has them — to the metre, held
    /// on the island, the label trimmed — and come back looking the same.
    #[test]
    fn a_mark_crosses_to_the_team_looking_the_same() {
        let mut p = Pins::default();
        p.toggle(0.25, 0.75);
        p.toggle(0.0, 0.0);
        p.cycle_colour(0, 2);
        p.cycle_icon(0, 1);
        for c in "MEET ".chars() {
            p.style_mut(0).unwrap().push_label(c);
        }
        let set = p.wire();
        assert!(set.valid());
        assert_eq!(set.n, 2);
        let (x, z) = p.marks()[0];
        let w = set.pins()[0];
        assert_eq!((w.x_m, w.z_m), (x as u16, z as u16));
        assert_eq!(w.label(), "MEET", "trimmed");
        let back = PinStyle::from_wire(&w);
        assert_eq!(back.label(), "MEET");
        assert_eq!(
            (back.colour, back.icon),
            (p.style(0).colour, p.style(0).icon)
        );
        let (bx, bz) = wire_pin_at(&w);
        assert!((bx - x).abs() <= 1.0 && (bz - z).abs() <= 1.0);
        // The island's far corner is 4096 m, one past the wire's last metre.
        assert_eq!(set.pins()[1].x_m, protocol::PIN_POS_MAX_M);
        // A label off the wire is upper-cased like one typed.
        let low = protocol::WirePin::new(1, 1, 0, 0, "raid").unwrap();
        assert_eq!(PinStyle::from_wire(&low).label(), "RAID");
    }

    /// The map draws every mate's marks under your own, each set under its
    /// own cap, and never a set of yours that came back.
    #[test]
    fn team_marks_draw_under_your_own_within_the_cap() {
        let me = 0x101;
        let full = set_of(&["A", "B", "C", "D", "E"]);
        let sets: Vec<(u32, protocol::PinSet)> = (0..protocol::TEAM_MAX as u32 + 1)
            .map(|i| (0x200 + i, full))
            .chain([(me, full)])
            .collect();
        let team = TeamPins::gather(sets.iter().map(|(id, s)| (*id, s)), me);
        assert_eq!(team.pins().len(), TEAM_PINS_MAX, "every mate's, no more");
        assert!(team.pins().iter().all(|p| p.owner != me));
        assert_eq!(team.pins()[0].owner, 0x200, "in the order they came");
        let mut own = Pins::default();
        own.toggle(0.5, 0.5);
        let drawn: Vec<DrawnPin> = drawn_pins(&own, &team).collect();
        assert_eq!(drawn.len(), TEAM_PINS_MAX + 1);
        assert!(
            matches!(drawn.last(), Some(DrawnPin::Own { n: 1, .. })),
            "yours on top"
        );
        assert!(drawn[..TEAM_PINS_MAX]
            .iter()
            .all(|d| matches!(d, DrawnPin::Mate(_))));
        // The compass's pick: the nearest of them all.
        let few = set_of(&["NEAR", "FAR"]);
        let team = TeamPins::gather([(0x200, &few)], me);
        let (p, d) = team.nearest(0.0, 7.5).unwrap();
        assert_eq!(p.style.label(), "NEAR");
        assert!(d < 1.0);
        assert!(TeamPins::default().nearest(0.0, 0.0).is_none());
    }

    #[test]
    fn a_mates_initial_skips_their_guild_tag() {
        assert_eq!(mate_initial("rook"), 'R');
        assert_eq!(mate_initial("[GLD] nova"), 'N');
        assert_eq!(mate_initial("#1234"), '1');
        assert_eq!(mate_initial("--"), '?');
    }

    /// Your set goes when it changes, no oftener than `PIN_SHARE_S`, again
    /// when a mate comes on awake, and not at all with no team or nobody
    /// awake on it.
    #[test]
    fn your_marks_go_when_they_change_and_when_a_mate_comes_on() {
        let (me, a, b) = (1, 2, 3);
        let mut share = PinShare::default();
        let none = protocol::PinSet::NONE;
        let one = set_of(&["RAID"]);
        let two = set_of(&["RAID", "HOME"]);
        let alone = protocol::TeamView::NONE;
        // No team: nothing goes, whatever you mark.
        assert_eq!(share.due(&one, &alone, me, 0.0), None);
        // A team with A awake: the marks you already had go at once.
        let ta = team_of(&[(me, protocol::TEAM_AWAKE), (a, protocol::TEAM_AWAKE)]);
        assert_eq!(share.due(&one, &ta, me, 1.0), Some(one));
        share.sent(one, 1.0);
        assert_eq!(share.due(&one, &ta, me, 1.1), None, "unchanged");
        // A change waits out the half second, then goes.
        assert_eq!(share.due(&two, &ta, me, 1.2), None);
        assert_eq!(share.due(&two, &ta, me, 1.5), Some(two));
        share.sent(two, 1.5);
        // B joins asleep: owed nothing yet. B wakes: owed the set again.
        let tb = team_of(&[
            (me, protocol::TEAM_AWAKE),
            (a, protocol::TEAM_AWAKE),
            (b, protocol::TEAM_ASLEEP),
        ]);
        assert_eq!(share.due(&two, &tb, me, 3.0), None);
        let mut up = tb;
        up.members[2].state = protocol::TEAM_AWAKE;
        assert_eq!(share.due(&two, &up, me, 3.1), Some(two));
        share.sent(two, 3.1);
        // A refused send backs off, then tries again.
        assert_eq!(share.due(&none, &up, me, 4.0), Some(none));
        share.refused(4.0);
        assert_eq!(share.due(&none, &up, me, 4.2), None);
        assert_eq!(share.due(&none, &up, me, 4.6), Some(none));
        share.sent(none, 4.6);
        // A joiner sees nothing of an empty set: none is sent them.
        let mut more = up;
        more.members[3] = protocol::TeamMember {
            id: 4,
            ..Default::default()
        };
        more.count = 4;
        assert_eq!(share.due(&none, &more, me, 6.0), None);
        // Everyone else asleep: nobody to tell.
        let mut sleep = more;
        for m in sleep.members[1..4].iter_mut() {
            m.state = protocol::TEAM_ASLEEP;
        }
        assert_eq!(share.due(&one, &sleep, me, 7.0), None);
        // Leaving and joining a new team starts from none of yours.
        assert_eq!(share.due(&one, &alone, me, 8.0), None);
        assert_eq!(share.due(&one, &ta, me, 9.0), Some(one));
    }

    /// The wheel moves the target and the ease arrives at it, about the
    /// crosshair, and the pick reach shrinks as the island grows.
    #[test]
    fn the_wheel_eases_to_its_zoom() {
        let (w, h) = (1280.0, 720.0);
        let mut v = MapView::default();
        v.wheel(2.0);
        assert!((v.target - ZOOM_STEP * ZOOM_STEP).abs() < 1e-5);
        let far = v.pick_frac(w, h);
        for _ in 0..120 {
            v.ease(w, h, 640.0, 360.0, 1.0 / 60.0);
        }
        assert_eq!(v.zoom, v.target);
        assert!(v.pick_frac(w, h) < far);
        v.wheel(-40.0);
        assert_eq!(v.target, ZOOM_MIN);
    }
}
