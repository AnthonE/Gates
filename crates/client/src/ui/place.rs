//! Where a placement would go, and whether the sim would take it.
//!
//! The build wheel latched a piece and could not place one: `NOW.md` §0w
//! item 1 — *"nothing draws the cell being aimed at or colours it by whether
//! the sim would accept it, and `encode_action_place` needs a cell, a level
//! and a location this client cannot aim."* This is that aiming, and the
//! acceptance guess that colours the ghost.
//!
//! Pure, in `ui/`, gated in the code tier — the usual reason, plus one
//! specific to this file: **the anchor is a positional payload**. The reach
//! both `place` and `repair` gate on is measured to a corner of the cell that
//! depends on `loc`, and swapping two terms leaves every byte-golden green
//! while the client refuses at a distance the server would accept. So the
//! anchor is not reimplemented here at all — `sim_core::build::anchor` is
//! called directly, which is why that function stopped being `pub(crate)` in
//! the same commit.
//!
//! ## What the verdict is, and what it is not
//!
//! [`verdict`] is the sim's own `build::check_place` asked of this client's
//! mirror, so the ghost's colour is the server's answer: every rule, in the
//! server's order, except a hearth's claim (crew lists never ride the wire)
//! and a full world, which stay the server's alone.

use sim_core::build::{
    anchor, band_of_ground, build_cell_of, column_floor_y, terrain_band, BuildContent, PieceRec,
    BUILD_CELL_M, BUILD_REACH_M, LEVEL_H_M, LOC_DIAG_A, LOC_DIAG_B, LOC_EDGE_XLO, LOC_EDGE_ZLO,
    LOC_PLANE, LOC_RISER, LOC_TRI_XHI_ZHI, LOC_TRI_XHI_ZLO, LOC_TRI_XLO_ZHI, LOC_TRI_XLO_ZLO,
    PLATE_RISE_MAX_BANDS, PLATE_SINK_MAX_BANDS, REFUSE_B_SPOT, SHAPE_DOORWAY, SHAPE_FOUNDATION,
    SHAPE_FRAME, SHAPE_HALF_WALL, SHAPE_LOW_WALL, SHAPE_TRI_FLOOR, SHAPE_TRI_FOUNDATION,
    SHAPE_TRI_ROOF, SHAPE_WALL, SHAPE_WINDOW,
};
use sim_core::craft::inv_count;
use sim_core::deploy::{
    box_key, holds_items, loc_fits_placement, lockable, socket_shape, DeployContent, DeployRec,
    ARCH_LOCK, PLACE_ANY, PLACE_DOOR, PLACE_DOORWAY, PLACE_FOUNDATION, PLACE_FRAME, PLACE_GROUND,
    PLACE_WINDOW,
};
use sim_core::footprint::Pose;
use sim_core::gather::ItemStack;
use sim_core::limits::{INV_SLOTS, MAX_BUILD_COORD, MAX_BUILD_SOCKETS};

/// The ghost's word for ground the world keeps for itself — THE GATE, the
/// depot, a landmark, the ziggurat (`terrain::build_reserved`). The sim
/// answers it with the occupied spot's code, and "spot taken" over an empty
/// plaza read as a bug.
pub const RESERVED_LINE: &str = "no building here";

/// How far ahead of the feet the ghost is aimed when the LOOK ray finds
/// nothing to land on (sky, sea, past range), metres.
///
/// PROPOSED — `DECISIONS.md` §open ("build aim distance v0"), carried over
/// from `web/src/main.js`'s `buildTarget`. Comfortably inside
/// `BUILD_REACH_M` (5 m) so an aimed cell is one the sim will accept on
/// reach, with room for the anchor being up to half a cell further than the
/// centre.
///
/// Until 2026-08-15 this was the ONLY aim: the ghost sat at a fixed 3.5 m
/// from the feet along the yaw, pitch ignored, so the crosshair pointed at
/// one cell and the ghost stood in another — the player in that day's
/// playtest was reading `SPOT TAKEN` off a ghost parked behind the gap
/// they were looking at. [`aim_from_look`] is the aim now; this is its
/// fallback.
pub const AIM_AHEAD_M: f32 = 3.5;

/// The look-ray march step, metres. At 0.25 the resolved point is well
/// under a tenth of a cell off the true intersection, and the march is at
/// most 32 terrain samples on the frame path — the same order the movement
/// step already pays. Proposed default, `DECISIONS.md` §open ("build base
/// lattice v0").
pub const AIM_STEP_M: f32 = 0.25;

/// How far past build reach the march bothers looking before falling back,
/// metres. Same §open row.
pub const AIM_RANGE_M: f32 = BUILD_REACH_M + 3.0;

/// What the look ray met — the fact the storey is read off (aimed level v0,
/// `DECISIONS.md` §open).
///
/// **The reference has no level key, and that is the reason ours went.**
/// Its placement is socket-based: a floor ghost aimed at the top of a wall
/// takes the wall's top socket, a wall aimed at a floor's edge stands on it,
/// and the storey is never typed — it is whatever the piece you are looking
/// at implies (`reference/BUILDING.md` §7d). Ours was `R`/`F` on a
/// client-side latch, live only while the wheel was up, and the 2026-09-04
/// playtest's *"i cant build a second story"* is what a storey nobody can
/// find looks like. So the storey is aimed now, the way the cell already
/// was: what the ray met says which one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Met {
    /// Bare terrain.
    Ground,
    /// The walk surface of a built plane, a stair tread or a solid
    /// deployable's top, at this storey.
    Floor(u8),
    /// The face of an edge piece — wall, doorway, window or frame — at
    /// this storey. A plane or an edge piece aimed here goes ON TOP of it
    /// (the wall-top socket); stairs stand beside it.
    Wall(u8),
    HalfWall(u8),
    LowWall(u8),
    /// A built neighbour's level plane, crossed inside a cell that holds
    /// no plane at that storey — the floor socket: aim at the edge of a
    /// floor from above or below and the next tile continues it.
    Socket(u8),
    /// Nothing inside the march: the aim is the fixed projection ahead of
    /// the feet, and the storey is the one the feet stand on.
    Nothing,
}

/// Where the look ray landed, and what it landed on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aim {
    /// The planar aim point [`target_at`] addresses, clamped to reach.
    pub at: (f32, f32),
    pub met: Met,
    /// The storey the feet stand on — what [`Met::Nothing`] resolves to, so
    /// looking at the sky from an upper floor still builds on that floor.
    pub standing: u8,
    /// Same-storey continuation selected by a hit below an edge midpoint.
    pub beside: Option<Target>,
}

impl Aim {
    /// The storey a piece of `shape` is placed at from here.
    ///
    /// A foundation is the piece that stands on the ground and is pinned to
    /// level 0 whatever was met (`target_at` pins it again). Everything else
    /// reads the socket: a wall's face means the storey above it for a plane
    /// or another edge piece — a floor on the wall, a wall on the wall — and
    /// the wall's own storey for stairs, which stand on a plane beside it
    /// rather than on the wall.
    pub fn level_for(&self, shape: u8) -> u8 {
        let top = MAX_BUILD_SOCKETS as u8 - 1;
        if matches!(
            shape,
            SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION | sim_core::build::SHAPE_FOUNDATION_STEPS
        ) {
            return 0;
        }
        match self.met {
            Met::Ground => 0,
            Met::Floor(l) | Met::Socket(l) => l.min(top),
            Met::Wall(l) | Met::HalfWall(l) | Met::LowWall(l) => {
                if sim_core::circulation::is_riser(shape)
                    || (self.beside.is_some()
                        && matches!(
                            shape,
                            SHAPE_WALL
                                | SHAPE_HALF_WALL
                                | SHAPE_LOW_WALL
                                | SHAPE_DOORWAY
                                | SHAPE_WINDOW
                                | SHAPE_FRAME
                        ))
                {
                    l.min(top)
                } else {
                    sim_core::build::level_step(
                        l,
                        match self.met {
                            Met::HalfWall(_) => 1,
                            Met::LowWall(_) => 0,
                            _ => 2,
                        },
                    )
                    .unwrap_or(l)
                    .min(top)
                }
            }
            Met::Nothing => self.standing.min(top),
        }
    }

    /// Resolve the build socket from the same hit that selects its storey.
    pub fn target_for(&self, shape: u8) -> Target {
        if matches!(
            shape,
            SHAPE_WALL
                | SHAPE_HALF_WALL
                | SHAPE_LOW_WALL
                | SHAPE_DOORWAY
                | SHAPE_WINDOW
                | SHAPE_FRAME
        ) {
            if let Some(target) = self.beside {
                return target;
            }
        }
        target_at(self.at.0, self.at.1, shape, self.level_for(shape))
    }

    /// The storey a doorway-class deployable resolves to: the doorway's own,
    /// so a door aimed at its frame lands in it and not a storey up.
    pub fn level_for_deploy(&self) -> u8 {
        let top = MAX_BUILD_SOCKETS as u8 - 1;
        match self.met {
            Met::Ground => 0,
            Met::Floor(l) | Met::Socket(l) | Met::Wall(l) | Met::HalfWall(l) | Met::LowWall(l) => {
                l.min(top)
            }
            Met::Nothing => self.standing.min(top),
        }
    }
}

/// Where the LOOK ray meets the world — the planar aim point for
/// [`target_at`], clamped to [`BUILD_REACH_M`] around the feet, and the
/// storey it implies.
///
/// The march tests each step's segment against three things in a fixed
/// order, and the order is the socket rule:
///
/// 1. **An edge piece's face.** The segment crossing a cell boundary where
///    the predictor's own collision index (`ClientCore::cols`) holds an edge
///    piece at the crossing's storey is [`Met::Wall`], and the aim point is
///    the step BEFORE the crossing — the side the ray came from, so a floor
///    aimed at a wall from inside a room goes over the room. Tested on the
///    boundary itself rather than the slab, because a 0.25 m step can
///    straddle a 0.24 m slab entirely.
/// 2. **A floor socket.** A built orthogonal neighbour's level plane, at a
///    storey this cell has no plane of its own at, crossed by the segment
///    in either direction, is [`Met::Socket`]: aim at the edge of your floor
///    from on top of it, or up at it from the ground, and the next tile
///    continues it. Level 0 is excluded — the ground resolves that storey
///    by itself, and a level-0 crossing would drag the aim point back toward
///    the neighbour and shrink the freehand band (`freehand_from_aim`
///    measures it from the shared edge).
/// 3. **The ground**, which is what it always was: raw terrain, or a piece
///    surface via `collide::piece_ground`, whichever is higher; a piece
///    surface is [`Met::Floor`] at its storey.
///
/// `eye`/`dir` are the camera's own (the tracer's ray convention, so the
/// ghost agrees with where a shot goes); `feet` is the body, whose storey
/// answers when nothing is met. Pure and bevy-free so the whole aim is
/// testable headless.
pub fn aim_from_look(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    eye: [f32; 3],
    dir: [f32; 3],
    feet: [f32; 3],
) -> Aim {
    aim_from_look_step(seed, haven, cols, eye, dir, feet, AIM_STEP_M)
}

/// [`aim_from_look`] at a march step of the caller's choosing — the free
/// deployable aim marches at [`DEPLOY_AIM_STEP_M`] so the box lands under
/// the crosshair rather than up to a step past it.
pub fn aim_from_look_step(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    eye: [f32; 3],
    dir: [f32; 3],
    feet: [f32; 3],
    step: f32,
) -> Aim {
    let standing = standing_level(seed, haven, cols, feet);
    let planar_feet = (feet[0], feet[2]);
    let mut prev = eye;
    let mut t = step;
    while t <= AIM_RANGE_M {
        let p = [
            eye[0] + dir[0] * t,
            eye[1] + dir[1] * t,
            eye[2] + dir[2] * t,
        ];
        if let Some((met, beside)) = edge_crossed(seed, haven, cols, prev, p) {
            return Aim {
                at: clamp_to_reach(planar_feet, (prev[0], prev[2])),
                met,
                standing,
                beside,
            };
        }
        // The walls the grid cannot name (freeform): a triangle's sides,
        // a turned base's.
        if let Some((_, h)) = cols.hulls().posed_edge_crossed(prev, p) {
            let met = match h.shape {
                SHAPE_HALF_WALL => Met::HalfWall(h.level),
                SHAPE_LOW_WALL => Met::LowWall(h.level),
                _ => Met::Wall(h.level),
            };
            return Aim {
                at: clamp_to_reach(planar_feet, (prev[0], prev[2])),
                met,
                standing,
                beside: None,
            };
        }
        let socket = socket_crossed(seed, haven, cols, prev, p)
            .or_else(|| cols.hulls().posed_socket_crossed(prev, p, SOCKET_BAND_M));
        if let Some((level, s)) = socket {
            let x = prev[0] + (p[0] - prev[0]) * s;
            let z = prev[2] + (p[2] - prev[2]) * s;
            return Aim {
                at: clamp_to_reach(planar_feet, (x, z)),
                met: Met::Socket(level),
                standing,
                beside: None,
            };
        }
        let terrain = sim_core::terrain::ground(seed, haven, p[0], p[2]);
        // The highest built surface at or below the step's START, so the
        // hit is a crossing — the ray came from above it and is now at or
        // under it. `piece_ground` answers surfaces up to `STEP_UP` over
        // the feet it is given, which is the right lid for a body and the
        // wrong one for a ray: fed the ray's own height it declared a hit
        // half a metre under every ceiling, so a ray aimed at a wall's top
        // from inside a roofed room met the roof one step short of the wall.
        let piece = sim_core::collide::piece_ground(
            seed,
            haven,
            cols,
            p[0],
            p[2],
            prev[1] - sim_core::movement::STEP_UP,
        );
        if p[1] <= terrain.max(piece) {
            let met = if piece > terrain {
                Met::Floor(level_of(seed, haven, cols, p[0], p[2], piece))
            } else {
                Met::Ground
            };
            return Aim {
                at: clamp_to_reach(planar_feet, (p[0], p[2])),
                met,
                standing,
                beside: None,
            };
        }
        prev = p;
        t += step;
    }
    let planar = (dir[0] * dir[0] + dir[2] * dir[2]).sqrt().max(1e-3);
    Aim {
        at: clamp_to_reach(
            planar_feet,
            (
                feet[0] + dir[0] / planar * AIM_AHEAD_M,
                feet[2] + dir[2] / planar * AIM_AHEAD_M,
            ),
        ),
        met: Met::Nothing,
        standing,
        beside: None,
    }
}

/// Is (cx, cz) a cell the grid can name?
fn in_grid(cx: i32, cz: i32) -> bool {
    (0..MAX_BUILD_COORD as i32).contains(&cx) && (0..MAX_BUILD_COORD as i32).contains(&cz)
}

/// The column's level-0 floor, the sim's own rule against the mirror's
/// stored plate — an unbuilt column answers the terrain rule.
fn column_floor(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    cx: u16,
    cz: u16,
) -> f32 {
    column_floor_y(seed, haven, cx, cz, cols.plate(cx, cz).unwrap_or(0))
}

/// The storey of a built surface at height `y` over (x, z): how many storeys
/// it stands above the column's own floor.
fn level_of(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    x: f32,
    z: f32,
    y: f32,
) -> u8 {
    // A slab the grid cannot name knows its own storey (freeform W4).
    if let Some(level) = cols.hulls().posed_level(x, z, y) {
        return level;
    }
    let (cx, cz) = (build_cell_of(x), build_cell_of(z));
    if !in_grid(cx, cz) {
        return 0;
    }
    let base = column_floor(seed, haven, cols, cx as u16, cz as u16);
    // A plane's surface is `base + level · LEVEL_H_M` to the bit
    // (`collide::piece_ground` adds the same two terms), so the quotient is
    // already the integer; the nudge is for a stair tread or a solid
    // deployable's top, which sit between storeys and belong to the one
    // below — and for the top of the tread, which is the next storey's base.
    let halves = (((y - base) / (LEVEL_H_M * 0.5) + 0.05)
        .floor()
        .clamp(0.0, (MAX_BUILD_SOCKETS - 1) as f32)) as u8;
    halves / 2 + (halves % 2) * sim_core::limits::MAX_BUILD_LEVELS as u8
}

/// The storey the feet stand on: the highest standable built surface under
/// them (`collide::piece_ground`'s step rule, so a slab a step above the
/// feet counts and a ceiling does not), or 0 on bare ground.
pub fn standing_level(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    feet: [f32; 3],
) -> u8 {
    let s = sim_core::collide::piece_ground(seed, haven, cols, feet[0], feet[2], feet[1]);
    if s > sim_core::collide::NO_SURFACE {
        level_of(seed, haven, cols, feet[0], feet[2], s)
    } else {
        0
    }
}

/// The storey of the edge piece the segment `a → b` crossed, if it crossed
/// one: a cell boundary the segment spans, in the column that boundary is
/// canonical to (`build.rs`: low-x / low-z), at the storey of the crossing's
/// height. When both an x and a z boundary are crossed in one step, the
/// nearer crossing answers.
fn edge_crossed(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    a: [f32; 3],
    b: [f32; 3],
) -> Option<(Met, Option<Target>)> {
    let (ax, bx) = (build_cell_of(a[0]), build_cell_of(b[0]));
    let (az, bz) = (build_cell_of(a[2]), build_cell_of(b[2]));
    let mut best: Option<(f32, (Met, Option<Target>))> = None;
    if ax != bx {
        let bound = ax.max(bx);
        let s = (bound as f32 * BUILD_CELL_M - a[0]) / (b[0] - a[0]);
        let y = a[1] + (b[1] - a[1]) * s;
        let cz = build_cell_of(a[2] + (b[2] - a[2]) * s);
        if let Some(l) = edge_level_at(
            seed,
            haven,
            cols,
            bound,
            cz,
            LOC_EDGE_XLO,
            y,
            a[2] + (b[2] - a[2]) * s,
        ) {
            best = Some((s, l));
        }
    }
    if az != bz {
        let bound = az.max(bz);
        let s = (bound as f32 * BUILD_CELL_M - a[2]) / (b[2] - a[2]);
        let y = a[1] + (b[1] - a[1]) * s;
        let cx = build_cell_of(a[0] + (b[0] - a[0]) * s);
        if let Some(l) = edge_level_at(
            seed,
            haven,
            cols,
            cx,
            bound,
            LOC_EDGE_ZLO,
            y,
            a[0] + (b[0] - a[0]) * s,
        ) {
            if best.is_none_or(|(bs, _)| s < bs) {
                best = Some((s, l));
            }
        }
    }
    best.map(|(_, l)| l)
}

/// The storey of an edge piece on the named boundary at height `y`, if one
/// stands there. Every edge shape counts — a doorway's opening included,
/// because the piece is what the crosshair is on, hole or not: aim through
/// a doorway and the doorway is what a floor goes over.
#[allow(clippy::too_many_arguments)]
fn edge_level_at(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    cx: i32,
    cz: i32,
    loc: u8,
    y: f32,
    along: f32,
) -> Option<(Met, Option<Target>)> {
    if !in_grid(cx, cz) {
        return None;
    }
    let (cx, cz) = (cx as u16, cz as u16);
    let m = cols.get(cx, cz);
    let mask = if loc == LOC_EDGE_XLO {
        m.half_xlo | m.low_xlo | m.walls_xlo | m.doors_xlo | m.wins_xlo | m.frames_xlo
    } else {
        m.half_zlo | m.low_zlo | m.walls_zlo | m.doors_zlo | m.wins_zlo | m.frames_zlo
    };
    if mask == 0 {
        return None;
    }
    let rel = y - column_floor(seed, haven, cols, cx, cz);
    if rel < 0.0 {
        return None;
    }
    let l = (0..MAX_BUILD_SOCKETS as u8).find(|&l| {
        let bottom = sim_core::build::level_y(l);
        mask & (1 << l) != 0 && rel >= bottom && rel < bottom + m.edge_height(loc, l)
    })?;
    let (half, low) = m.partial_edges(loc);
    let met = if half & (1 << l) != 0 {
        Met::HalfWall(l)
    } else if low & (1 << l) != 0 {
        Met::LowWall(l)
    } else {
        Met::Wall(l)
    };
    // An opening keeps its own insert/top sockets. Only a solid wall's
    // lower face asks to continue the wall run beside it.
    let walls = if loc == LOC_EDGE_XLO {
        m.walls_xlo | m.half_xlo | m.low_xlo
    } else {
        m.walls_zlo | m.half_zlo | m.low_zlo
    };
    let beside = if walls & (1 << l) != 0
        && rel - sim_core::build::level_y(l) < m.edge_height(loc, l) * 0.5
    {
        let start = if loc == LOC_EDGE_XLO { cz } else { cx } as f32 * BUILD_CELL_M;
        let high = along - start >= BUILD_CELL_M * 0.5;
        let step = |v: u16| {
            if high {
                v.checked_add(1).filter(|v| (*v as usize) < MAX_BUILD_COORD)
            } else {
                v.checked_sub(1)
            }
        };
        if loc == LOC_EDGE_XLO {
            step(cz).map(|cz| Target {
                cx,
                cz,
                level: l,
                loc,
            })
        } else {
            step(cx).map(|cx| Target {
                cx,
                cz,
                level: l,
                loc,
            })
        }
    } else {
        None
    };
    Some((met, beside))
}

/// How far past the shared edge a neighbour's level plane still catches the
/// ray as that neighbour's floor socket, metres (aimed level v0, `DECISIONS.md`
/// §open).
///
/// **Without a band the socket is greedy in one specific way.** From an upper
/// floor the eye is 1.6 m over the plane, so every downward aim that reaches
/// the ground crosses the plane on the way — and any crossing inside the
/// adjacent cell would read as "continue my floor", which made the ground
/// beside a base unreachable from its first storey: `tests/storey.rs`'
/// `bare_ground_is_the_first_storey` found it, with the ray to a spot nine
/// metres out crossing the plane 1.65 m past the edge. The reference's
/// sockets attract within a radius for the same reason. One metre past the
/// edge is a pitch of about 32° from the cell's centre — "looking at the edge
/// of my floor" is 47° — and a spot on the ground five metres out is 17°.
pub const SOCKET_BAND_M: f32 = 1.0;

/// The floor socket the segment `a → b` crossed, if any: `(storey, s)` with
/// `s` the fraction along the segment. A built orthogonal neighbour's level
/// plane at a storey ≥ 1 this cell has no plane at, crossed in either
/// direction within [`SOCKET_BAND_M`] of the edge the two cells share; the
/// nearest crossing answers.
fn socket_crossed(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    cols: &sim_core::collide::ColIndex,
    a: [f32; 3],
    b: [f32; 3],
) -> Option<(u8, f32)> {
    if a[1] == b[1] {
        return None;
    }
    let (cx, cz) = (build_cell_of(b[0]), build_cell_of(b[2]));
    if !in_grid(cx, cz) {
        return None;
    }
    let (cx, cz) = (cx as u16, cz as u16);
    let here = cols.get(cx, cz);
    let here_planes = here.planes
        | here.floor_frames
        | here.tri_xlo_zlo
        | here.tri_xhi_zlo
        | here.tri_xlo_zhi
        | here.tri_xhi_zhi;
    let mut best: Option<(u8, f32)> = None;
    let (x0, z0) = (cx as f32 * BUILD_CELL_M, cz as f32 * BUILD_CELL_M);
    // Each entry is a neighbour address and how far a point in this cell is
    // from the edge the two share. Same checked arithmetic and range guard as
    // `plate_for`'s own scan: this runs on an address a look ray produced.
    type Edge = fn(f32, f32, f32, f32) -> f32;
    let edges: [(Option<u16>, Option<u16>, Edge); 4] = [
        (cx.checked_sub(1), Some(cz), |x, _z, x0, _z0| x - x0),
        (cx.checked_add(1), Some(cz), |x, _z, x0, _z0| {
            x0 + BUILD_CELL_M - x
        }),
        (Some(cx), cz.checked_sub(1), |_x, z, _x0, z0| z - z0),
        (Some(cx), cz.checked_add(1), |_x, z, _x0, z0| {
            z0 + BUILD_CELL_M - z
        }),
    ];
    for (nx, nz, past_edge) in edges {
        let (Some(nx), Some(nz)) = (nx, nz) else {
            continue;
        };
        if !in_grid(nx as i32, nz as i32) {
            continue;
        }
        let n = cols.get(nx, nz);
        let planes = n.planes
            | n.floor_frames
            | n.tri_xlo_zlo
            | n.tri_xhi_zlo
            | n.tri_xlo_zhi
            | n.tri_xhi_zhi;
        if planes == 0 {
            continue;
        }
        let nbase = column_floor(seed, haven, cols, nx, nz);
        for level in 1..MAX_BUILD_SOCKETS as u8 {
            let bit = 1u16 << level;
            if planes & bit == 0 || here_planes & bit != 0 {
                continue;
            }
            let plane_y = nbase + sim_core::build::level_y(level);
            let s = (plane_y - a[1]) / (b[1] - a[1]);
            if !(0.0..=1.0).contains(&s) {
                continue;
            }
            // The crossing has to be inside THIS cell, not the step's end:
            // a segment that also crosses a boundary is the neighbour's.
            let x = a[0] + (b[0] - a[0]) * s;
            let z = a[2] + (b[2] - a[2]) * s;
            if build_cell_of(x) != cx as i32 || build_cell_of(z) != cz as i32 {
                continue;
            }
            if past_edge(x, z, x0, z0) > SOCKET_BAND_M {
                continue;
            }
            if best.is_none_or(|(_, bs)| s < bs) {
                best = Some((level, s));
            }
        }
    }
    best
}

/// Pull an aim point back onto the reach circle around the feet. The ghost
/// never parks past what the sim could accept; at the rim the verdict
/// still speaks (an anchor can sit past the point that resolved it).
fn clamp_to_reach(feet: (f32, f32), p: (f32, f32)) -> (f32, f32) {
    clamp_within(feet, p, BUILD_REACH_M)
}

/// [`clamp_to_reach`] at any radius.
fn clamp_within(feet: (f32, f32), p: (f32, f32), r: f32) -> (f32, f32) {
    let (dx, dz) = (p.0 - feet.0, p.1 - feet.1);
    let d2 = dx * dx + dz * dz;
    if d2 <= r * r {
        return p;
    }
    let s = r / d2.sqrt();
    (feet.0 + dx * s, feet.1 + dz * s)
}

/// A resolved build address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub cx: u16,
    pub cz: u16,
    pub level: u8,
    pub loc: u8,
}

/// Which cell, level and location a shape would occupy, aimed from the feet
/// along the yaw at the fixed fallback distance. The projection half of
/// [`target_at`], kept because a caller with no look ray (and the tests
/// that pin the addressing rules) still wants the old behaviour.
pub fn target(x: f32, z: f32, fx: f32, fz: f32, shape: u8, level: u8) -> Target {
    target_at(x + fx * AIM_AHEAD_M, z + fz * AIM_AHEAD_M, shape, level)
}

/// Which cell, level and location a shape would occupy for an aim POINT —
/// wherever that point came from (the look-ray march, or [`target`]'s
/// fixed projection).
///
/// The `loc` rule is the grid's, not a preference: **edge pieces are
/// canonical to a cell's low-x or low-z boundary** (`build.rs`), so the same
/// physical edge is never addressable twice. Aiming at the +x edge of cell
/// N means the low-x edge of cell N+1, which is what the `cx += 1` arm below
/// is doing — it is a re-address, not an off-by-one.
///
/// A foundation is pinned to level 0 whatever level it is given: it is
/// the piece that stands on the ground by definition, and letting the level
/// stepper lift one is how a player spends materials on a refusal.
pub fn target_at(ax: f32, az: f32, shape: u8, level: u8) -> Target {
    target_at_with(ax, az, shape, level, true)
}

/// [`target_at`] with the diagonals out of the running: the straight edge
/// a wall aimed across a cell with no triangle to stand on resolves to.
pub fn target_at_straight(ax: f32, az: f32, shape: u8, level: u8) -> Target {
    target_at_with(ax, az, shape, level, false)
}

/// Whether a diagonal at `t` has something to stand on in the mirror — a
/// triangle whose hypotenuse it is, at its storey, or an edge piece in the
/// same slot below it (`build::supported`'s diagonal arm, read off the
/// records). Only a diagonal asks; any other loc answers `true`.
pub fn diag_borne(taken: &[PieceRec], t: Target) -> bool {
    if !matches!(t.loc, LOC_DIAG_A | LOC_DIAG_B) {
        return true;
    }
    let (t1, t2) = sim_core::build::diag_pair(t.loc);
    taken.iter().any(|r| {
        (r.cx, r.cz) == (t.cx, t.cz)
            && ((r.level == t.level && (r.loc == t1 || r.loc == t2))
                || (r.level < t.level && r.loc == t.loc))
    })
}

/// How far the aim point has to go past the line between two addresses
/// before the ghost lets go of the one it holds (`NOW.md` §0fb item 8).
/// Without it a crosshair resting on a cell boundary flickers the ghost a
/// whole 3 m cell back and forth with every pixel of mouse noise. A tenth
/// of a cell: far enough to swallow the noise, near enough that a sweep
/// across the grid still reads as following the crosshair.
pub const HOLD_M: f32 = 0.3;

/// `fresh`, unless `held` (the address drawn last frame) still resolves
/// within [`HOLD_M`] of the aim point `at` through `resolve`: then `held`.
///
/// Shape-blind on purpose: `resolve` is whatever chain picked `fresh`
/// (`target_at`, the straight-edge fallback), so a plane, an edge, a
/// diagonal and a triangle half all get the same band without a rule each.
/// A change of storey is never held back: the storey is what the ray met,
/// and holding it would draw a piece at a level the crosshair has left.
pub fn hold_target(
    at: (f32, f32),
    fresh: Target,
    held: Option<Target>,
    resolve: impl Fn((f32, f32)) -> Target,
) -> Target {
    let Some(held) = held.filter(|h| *h != fresh && h.level == fresh.level) else {
        return fresh;
    };
    const D: f32 = HOLD_M * std::f32::consts::FRAC_1_SQRT_2;
    const PROBES: [(f32, f32); 8] = [
        (HOLD_M, 0.0),
        (-HOLD_M, 0.0),
        (0.0, HOLD_M),
        (0.0, -HOLD_M),
        (D, D),
        (D, -D),
        (-D, D),
        (-D, -D),
    ];
    if PROBES
        .iter()
        .any(|&(dx, dz)| resolve((at.0 + dx, at.1 + dz)) == held)
    {
        held
    } else {
        fresh
    }
}

fn target_at_with(ax: f32, az: f32, shape: u8, level: u8, diag: bool) -> Target {
    let max = (MAX_BUILD_COORD - 1) as i32;
    let mut cx = build_cell_of(ax).clamp(0, max);
    let mut cz = build_cell_of(az).clamp(0, max);

    let mut loc = LOC_PLANE;
    if matches!(
        shape,
        SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL | SHAPE_DOORWAY | SHAPE_WINDOW | SHAPE_FRAME
    ) {
        // Which boundary of this cell the aim point is nearest — and for
        // the WALL alone, the two diagonals compete on the same terms
        // (triangles v0): their perpendicular distances, in the same
        // cell-fraction units, so aiming at the middle of a cell reaches
        // for a diagonal and aiming at a boundary reaches for it exactly
        // as before. The √2 is the projection, precomputed.
        let fxc = ax / BUILD_CELL_M - cx as f32;
        let fzc = az / BUILD_CELL_M - cz as f32;
        let m = fxc.min(1.0 - fxc).min(fzc).min(1.0 - fzc);
        if m == fxc {
            loc = LOC_EDGE_XLO;
        } else if m == 1.0 - fxc {
            cx = (cx + 1).min(max);
            loc = LOC_EDGE_XLO;
        } else if m == fzc {
            loc = LOC_EDGE_ZLO;
        } else {
            cz = (cz + 1).min(max);
            loc = LOC_EDGE_ZLO;
        }
        if diag && matches!(shape, SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL) {
            const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let da = (fzc - fxc).abs() * INV_SQRT2;
            let db = (fxc + fzc - 1.0).abs() * INV_SQRT2;
            if da < m && da <= db {
                loc = LOC_DIAG_A;
                cx = build_cell_of(ax).clamp(0, max);
                cz = build_cell_of(az).clamp(0, max);
            } else if db < m {
                loc = LOC_DIAG_B;
                cx = build_cell_of(ax).clamp(0, max);
                cz = build_cell_of(az).clamp(0, max);
            }
        }
    } else if matches!(
        shape,
        SHAPE_TRI_FOUNDATION
            | SHAPE_TRI_FLOOR
            | SHAPE_TRI_ROOF
            | sim_core::build::SHAPE_TRI_FLOOR_FRAME
    ) {
        // The half whose centroid is nearest the aim point — the anchors
        // are the sim's own (`build::anchor` at thirds), so the ghost's
        // pick and the reach the server measures agree by construction.
        let mut best = f32::MAX;
        for cand in [
            LOC_TRI_XLO_ZLO,
            LOC_TRI_XHI_ZLO,
            LOC_TRI_XLO_ZHI,
            LOC_TRI_XHI_ZHI,
        ] {
            let (tx, tz) = anchor(cx as u16, cz as u16, cand);
            let d2 = (ax - tx) * (ax - tx) + (az - tz) * (az - tz);
            if d2 < best {
                best = d2;
                loc = cand;
            }
        }
    } else if sim_core::circulation::is_riser(shape) {
        loc = LOC_RISER;
    }

    Target {
        cx: cx as u16,
        cz: cz as u16,
        level: if matches!(
            shape,
            SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION | sim_core::build::SHAPE_FOUNDATION_STEPS
        ) {
            0
        } else {
            level.min(MAX_BUILD_SOCKETS as u8 - 1)
        },
        loc,
    }
}

/// What the client can tell about a placement before sending it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing this client can see refuses it.
    Ok,
    /// One of the four the client can check. The string is the same sentence
    /// the server's refusal would carry (`ui::refusals`), so a ghost that
    /// guessed and a refusal that arrived read identically.
    No(&'static str),
}

/// A verdict nobody has computed yet is a refusal with nothing to say —
/// **not** `Ok`. A `Default` that meant "the sim would take this" would draw
/// a green ghost on the frame before anything had been checked.
impl Default for Verdict {
    fn default() -> Self {
        Verdict::No("")
    }
}

impl Verdict {
    pub fn ok(self) -> bool {
        self == Verdict::Ok
    }

    pub fn why(self) -> &'static str {
        match self {
            Verdict::Ok => "",
            Verdict::No(s) => s,
        }
    }
}

/// Everything the local pre-check reads.
pub struct Site<'a> {
    pub seed: u64,
    /// The solved authored sites, for `terrain::ground`. Beside `seed`
    /// because the pair is what names an island's *carved* surface, and the
    /// ghost has to predict against the same surface `build::place` will
    /// validate on — one of them reading raw terrain is a ghost that says
    /// yes where the server says no.
    pub haven: &'a sim_core::terrain::Haven,
    /// The player's feet, world XZ.
    pub at: (f32, f32),
    /// The client's mirror of the store `build::place` reads — the sim's own
    /// `Pieces`, so the verdict is the sim's own rules over it (freeform W2):
    /// which building a placement joins, what bears it, what it overlaps.
    pub store: &'a sim_core::build::Pieces,
    pub content: &'a BuildContent,
    pub inv: &'a [ItemStack; INV_SLOTS],
}

/// Whether the sim would take this placement: `build::grid_site` and
/// `build::check_site`, the server's own rules in the server's own order,
/// asked of this client's mirror. The hearth claim is the one rule the mirror cannot hold (crew lists
/// never ride the wire), so it answers no and the server keeps that word.
pub fn verdict(
    t: Target,
    row: u16,
    _shape: u8,
    site: &Site<'_>,
    freehand: bool,
    want: i8,
) -> Verdict {
    match check(t, row, site, freehand, want) {
        Ok(_) => Verdict::Ok,
        Err(no) => no,
    }
}

/// [`verdict`], keeping what an accepted placement would be: the plate it
/// stands at and the side its soft face shows — what a piece drawn before the
/// server answers needs (`ClientCore::predict_place`).
pub fn check(
    t: Target,
    row: u16,
    site: &Site<'_>,
    freehand: bool,
    want: i8,
) -> Result<sim_core::build::Placement, Verdict> {
    let shape = site
        .content
        .pieces
        .get(row as usize)
        .filter(|_| row < site.content.piece_count)
        .map_or(0, |d| d.shape);
    sim_core::build::grid_site(
        site.seed, site.haven, site.store, t.cx, t.cz, t.level, t.loc, shape, freehand, want,
    )
    .and_then(|s| check_site_on(site, row, &s))
    .map_err(|why| match why {
        // The sim answers reserved ground with the occupied spot's code;
        // over an empty plaza "spot taken" reads as a bug.
        REFUSE_B_SPOT
            if {
                let (ax, az) = anchor(t.cx, t.cz, t.loc);
                sim_core::terrain::build_reserved(site.haven, ax, az, BUILD_CELL_M * 1.5)
            } =>
        {
            Verdict::No(RESERVED_LINE)
        }
        // Something built stands there: say what (the reference, Nov 2026,
        // "Blocked by X" in place of "Cannot build in this area").
        REFUSE_B_SPOT if piece_in_the_way(site, t).is_some() => {
            Verdict::No(piece_in_the_way(site, t).unwrap_or("spot taken"))
        }
        // Indexed rather than formatted: `Verdict::No` carries a
        // `&'static str`, and the table row IS the sentence the server's
        // refusal would arrive with.
        why => Verdict::No(
            super::refusals::BUILD
                .get(why as usize)
                .copied()
                .unwrap_or("refused"),
        ),
    })
}

/// "Blocked by X" for the piece standing where `t` would go: the one at its
/// address, or for a flight of stairs any flight in its cell and storey
/// (they share the riser's volume whichever way they turn). `None` when the
/// mirror shows nothing there, and the server's own sentence stands.
fn piece_in_the_way(site: &Site<'_>, t: Target) -> Option<&'static str> {
    let at = |loc: u8| site.store.find(t.cx, t.cz, t.level, loc);
    let rec = at(t.loc).or_else(|| {
        if sim_core::build::STAIR_LOCS.contains(&t.loc) {
            sim_core::build::STAIR_LOCS.iter().find_map(|&l| at(l))
        } else {
            None
        }
    })?;
    let shape = site.content.pieces.get(rec.row as usize)?.shape;
    Some(blocked_by_piece(shape))
}

/// The sentence for a built piece in the way, by shape. Static so a
/// `Verdict` can carry it, and lower-case to read like the server's lines.
pub fn blocked_by_piece(shape: u8) -> &'static str {
    use sim_core::build::{
        SHAPE_FLOOR, SHAPE_FLOOR_FRAME, SHAPE_FOUNDATION, SHAPE_FOUNDATION_STEPS, SHAPE_RAMP,
        SHAPE_ROOF, SHAPE_STAIRS, SHAPE_STAIRS_L, SHAPE_STAIRS_SPIRAL, SHAPE_STAIRS_TRI_SPIRAL,
        SHAPE_STAIRS_U, SHAPE_TRI_FLOOR_FRAME,
    };
    match shape {
        SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION => "blocked by a foundation",
        SHAPE_WALL | SHAPE_HALF_WALL | SHAPE_LOW_WALL => "blocked by a wall",
        SHAPE_DOORWAY => "blocked by a doorway",
        SHAPE_WINDOW => "blocked by a window",
        SHAPE_FRAME => "blocked by a wall frame",
        SHAPE_FLOOR | SHAPE_TRI_FLOOR => "blocked by a floor",
        SHAPE_FLOOR_FRAME | SHAPE_TRI_FLOOR_FRAME => "blocked by a floor frame",
        SHAPE_ROOF | SHAPE_TRI_ROOF => "blocked by a roof",
        SHAPE_STAIRS
        | SHAPE_STAIRS_L
        | SHAPE_STAIRS_U
        | SHAPE_STAIRS_SPIRAL
        | SHAPE_STAIRS_TRI_SPIRAL
        | SHAPE_FOUNDATION_STEPS => "blocked by stairs",
        SHAPE_RAMP => "blocked by a ramp",
        _ => "spot taken",
    }
}

/// How far from a refused footprint's centre a deployable is taken as the
/// thing in its way, metres: about the widest footprint there is.
const BLOCKER_NEAR_M: f32 = 2.5;

/// The sentence for a deployable in the way, by archetype.
pub fn blocked_by_deploy(arch: u8) -> &'static str {
    use sim_core::deploy::*;
    match arch {
        ARCH_BAG => "blocked by a sleeping bag",
        ARCH_HEARTH => "blocked by a hearth",
        ARCH_BOX | ARCH_BOX_LARGE => "blocked by a box",
        ARCH_FIRE => "blocked by a fire",
        ARCH_FURNACE => "blocked by a furnace",
        ARCH_WORKBENCH | ARCH_WORKBENCH2 | ARCH_WORKBENCH3 => "blocked by a workbench",
        ARCH_DOOR | ARCH_GARAGE_DOOR | ARCH_DOUBLE_DOOR => "blocked by a door",
        ARCH_RECYCLER => "blocked by a recycler",
        ARCH_RESEARCH => "blocked by a research table",
        ARCH_WINDOW_BARS | ARCH_WINDOW_GLASS | ARCH_WINDOW_SHUTTER => "blocked by a window",
        ARCH_BARRICADE | ARCH_BARRICADE_BARBED => "blocked by a barricade",
        ARCH_PLANTER => "blocked by a planter",
        ARCH_TURRET => "blocked by a turret",
        ARCH_VENDING => "blocked by a vending machine",
        ARCH_FLOOR_SPIKES => "blocked by floor spikes",
        ARCH_RUG => "blocked by a rug",
        ARCH_LADDER => "blocked by a ladder",
        ARCH_CATCHER => "blocked by a water catcher",
        ARCH_GENERATOR => "blocked by a generator",
        ARCH_SOLAR => "blocked by a solar panel",
        ARCH_BATTERY => "blocked by a battery",
        ARCH_SWITCH | ARCH_SPLITTER | ARCH_COMBINER => "blocked by a power part",
        ARCH_LIGHT => "blocked by a light",
        _ => "spot taken",
    }
}

/// How far round the aim the ghost looks for something to snap to on a
/// building's lattice (freeform W2), metres: a cell and a bit either way.
pub const SNAP_NEAR_M: f32 = 6.0;

/// Where a placement the grid cannot name goes (freeform W2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LatticeAim {
    /// On a standing building's lattice (`ActionMsg::PlaceAt`).
    At {
        bld: u16,
        sock: sim_core::sock::Sock,
    },
    /// A foundation starting a building of its own (`ActionMsg::PlaceFree`):
    /// its frame's origin and turn.
    Free {
        x_cm: i32,
        z_cm: i32,
        yaw: u16,
        tri: bool,
    },
}

/// Whether the ghost places on a lattice rather than on the grid, and
/// where (freeform W2). A triangle always does: it snaps beside what stands
/// near ([`sim_core::build::snap`]). A foundation, square or triangle, with
/// nothing near starts a building of its own with its middle on the aim,
/// facing `yaw` (the look's) — any base at any angle. Anything else does
/// where the nearest free footprint beside what stands near is in a
/// building turned off the grid, within a cell of the aim; or is one the
/// grid cannot name — a wall on a triangle's side — and is nearer the aim
/// than the grid's own address, so a square base on the grid builds on as
/// it always has.
pub fn lattice_aim(
    store: &sim_core::build::Pieces,
    shape: u8,
    level: u8,
    aim: (f32, f32),
    grid: Target,
    turn: u8,
    yaw: u16,
) -> Option<LatticeAim> {
    use sim_core::sock::{FOOT_TRI, FOOT_TRI_RISER};
    let tri = matches!(sim_core::support::foot_of(shape), FOOT_TRI | FOOT_TRI_RISER);
    let snapped = sim_core::build::snap(store, shape, level, aim.0, aim.1, SNAP_NEAR_M, turn);
    if let Some(s) = snapped {
        let frame = store.frame(s.bld)?;
        let named = sim_core::build::grid_name(frame, &s.sock).is_some();
        let (gx, gz) = anchor(grid.cx, grid.cz, grid.loc);
        let g = ((gx - aim.0) * (gx - aim.0) + (gz - aim.1) * (gz - aim.1)).sqrt();
        // A building turned off the grid can never be joined through a
        // grid address, so within a cell of its free socket that socket is
        // the aim's, however near a grid cell's middle happens to be.
        let turned = sim_core::build::grid_origin(frame).is_none();
        if tri || (!named && s.dist_m < g) || (turned && s.dist_m <= BUILD_CELL_M) {
            return Some(LatticeAim::At {
                bld: s.bld,
                sock: s.sock,
            });
        }
        // Near a grid base, the grid's address; out past a turned one's
        // reach, a foundation starts a building of its own.
        if !turned {
            return None;
        }
    }
    if !((tri && sim_core::support::grounded(shape)) || shape == sim_core::build::SHAPE_FOUNDATION)
    {
        return None;
    }
    // The body `build::free_site` lays has its first corner on the origin:
    // step back from the aim to its middle.
    let probe = sim_core::frame::Frame::new((0, 0), 0, yaw);
    let mid = if tri {
        sim_core::sock::Sock::tri_from(sim_core::lattice::LPt::ZERO, 0).at
    } else {
        sim_core::sock::Sock::square_from(sim_core::lattice::LPt::ZERO, 0).at
    };
    let (ox, oz) = probe.to_world(mid);
    Some(LatticeAim::Free {
        x_cm: ((aim.0 - ox) * 100.0).round() as i32,
        z_cm: ((aim.1 - oz) * 100.0).round() as i32,
        yaw,
        tri,
    })
}

/// The site a lattice aim names, by the sim's own constructors.
pub fn lattice_site(
    site: &Site<'_>,
    aim: LatticeAim,
    level: u8,
    want: i8,
) -> Result<sim_core::build::Site, u32> {
    match aim {
        LatticeAim::At { bld, sock } => sim_core::build::lattice_site(site.store, bld, level, sock),
        LatticeAim::Free {
            x_cm,
            z_cm,
            yaw,
            tri,
        } => sim_core::build::free_site(
            site.seed,
            site.haven,
            site.store,
            (x_cm, z_cm),
            yaw,
            tri,
            want,
        ),
    }
}

/// [`check`] for a lattice aim: the sim's rules over the mirror, and the
/// verdict in the refusal table's words.
pub fn check_lattice(
    site: &Site<'_>,
    row: u16,
    aim: LatticeAim,
    level: u8,
    want: i8,
) -> Result<(sim_core::build::Site, sim_core::build::Placement), Verdict> {
    let at = lattice_site(site, aim, level, want).map_err(refusal)?;
    let placed = check_site_on(site, row, &at).map_err(refusal)?;
    Ok((at, placed))
}

/// A build refusal code in the words the server's refusal would carry.
fn refusal(why: u32) -> Verdict {
    Verdict::No(
        super::refusals::BUILD
            .get(why as usize)
            .copied()
            .unwrap_or("refused"),
    )
}

/// The plate a placement at `t` would take, or 0 where the rule refuses —
/// what the GHOST draws at.
///
/// A refusal still has to draw something: the ghost's whole job on a hillside
/// is to show you the base is too high or too low before you press, and a
/// hidden ghost says nothing. Zero is the column's own ground, which is where
/// an unlatched foundation would stand — so a red ghost on `too far below the
/// floor` sits on the terrain under it with the base it could not reach
/// visibly above, which is the picture that explains the refusal.
pub fn ghost_plate(site: &Site<'_>, t: Target, shape: u8, freehand: bool, want: i8) -> i8 {
    sim_core::build::grid_site(
        site.seed, site.haven, site.store, t.cx, t.cz, t.level, t.loc, shape, freehand, want,
    )
    .ok()
    .and_then(|s| s.frame(site.store).copied())
    .map_or(0, |f| {
        let ground = sim_core::build::terrain_band(site.seed, site.haven, t.cx, t.cz);
        (f.band - ground).clamp(i8::MIN as i32, i8::MAX as i32) as i8
    })
}

/// `build::check_site` over the mirror, for a site already resolved — the
/// grid's or the lattice's. The hearth claim is the server's to answer.
pub fn check_site_on(
    site: &Site<'_>,
    row: u16,
    at: &sim_core::build::Site,
) -> Result<sim_core::build::Placement, u32> {
    sim_core::build::check_site(
        site.seed,
        site.haven,
        site.content,
        site.store,
        site.at,
        site.inv,
        row,
        at,
        |_, _| false,
    )
}

/// The band a placement at `t` ASKS for (foundation height v0,
/// `DECISIONS.md` §open): the band of the ground under the crosshair, plus
/// the `R`/`F` nudge, expressed against the column's own terrain band and
/// held to the window the sim holds it to.
///
/// **The aimed half is the reference's mechanic.** Its foundation ghost
/// follows the crosshair's terrain hit, so on a slope aiming at the high
/// side of a cell lifts the piece and aiming at the low side drops it, and
/// "finding a flat spot" is a skill its guides teach (`reference/BUILDING.md`
/// §7d). Ours quantizes that to the lattice: a cell whose ground spans a
/// band boundary shows the ghost step half a metre as the crosshair sweeps
/// it, which is coarser than theirs and steadier. **The nudge is what their
/// players asked for** and never got — a key to set the height on flat
/// ground, where an aim cannot. Both are bounded by half a wall
/// (`PLATE_RISE_MAX_BANDS` / `PLATE_SINK_MAX_BANDS`), which is the latch's
/// own window: a base started high is one the latch could have carried
/// there.
///
/// Sent with every placement, because the client cannot know which of
/// `plate_for`'s cases the server's store is in; the sim hears it only where
/// nothing else decides — a first foundation, or a freehand one.
pub fn plate_request(site: &Site<'_>, t: Target, aim: (f32, f32), nudge: i8) -> i8 {
    let aimed = band_of_ground(sim_core::terrain::ground(
        site.seed, site.haven, aim.0, aim.1,
    ));
    let here = terrain_band(site.seed, site.haven, t.cx, t.cz);
    (aimed - here + nudge as i32).clamp(-PLATE_SINK_MAX_BANDS, PLATE_RISE_MAX_BANDS) as i8
}

/// How near the shared edge with a BUILT neighbour the aim has to fall for
/// the placement to take that neighbour's floor — the snap band, and the
/// whole user interface of freehand placement v0 (`DECISIONS.md` §open).
///
/// **The reference has no freehand key, and that is the finding this is built
/// on** (2026-08-22, `reference/BUILDING.md` §7c.3). Placement there is
/// continuous: a piece is ATTRACTED to a socket when you aim near one, and
/// you get a freehand piece by aiming where no socket catches it. There is no
/// button to hold, which is exactly why their own guides call the technique
/// "tricky and non-intuitive" and teach it with the logs on a twig foundation
/// and the compass tics as visual guides.
///
/// That does not port as-is, because **ours is address-based**: `Place`
/// carries a cell, so there is no "near" — a cell is either the neighbour's
/// or the next one over, and `plate_for`'s latch fires on exact adjacency.
/// What survives is that the continuous aim point is still there:
/// [`aim_from_look`] marches the look ray to a real `(f32, f32)` and
/// [`target_at`] quantizes it away. The sub-cell remainder is the freehand
/// input the model was missing, so the bit is aimed rather than typed and the
/// ghost shows it — which is the operator's own memory of the reference
/// (2026-08-22) expressed against a grid.
///
/// **Two thirds of a cell, so snapping is what HAPPENS and freehand is what
/// you DO.** A base that is one plate is the common case build plate v1
/// landed for, and a placement declining it is advanced tech; the default has
/// to favour the first. At `BUILD_CELL_M` 3 m the near 2 m snap and the far
/// 1 m is freehand, so a player not thinking about it never leaves the plate
/// and a player who is aims at the far edge and watches the ghost drop.
/// Derived rather than typed, so a cell resize moves both — which is also
/// why the KNOB is the fraction and the metres are arithmetic off it
/// (`DECISIONS.md` §open pins `SNAP_BAND_FRAC`; a registry cannot pin a
/// constant whose initializer is an expression, and making the metres the
/// knob would have meant typing 2.0 and letting it drift from the cell).
pub const SNAP_BAND_FRAC: f32 = 2.0 / 3.0;

/// [`SNAP_BAND_FRAC`] in metres, against the cell it is a fraction of.
pub const SNAP_BAND_M: f32 = BUILD_CELL_M * SNAP_BAND_FRAC;

/// Whether a placement at `t` aimed at `aim` declines the plate latch.
///
/// True when the aim lands further than [`SNAP_BAND_M`] from the shared edge
/// of EVERY built orthogonal neighbour — you did not reach toward the base,
/// so you get your own ground. False when no neighbour is built at all,
/// because there is then no latch to decline and a bit flipping with the
/// crosshair over open ground would be noise on the wire and in the replay.
///
/// **A cell wedged between two built columns can never go freehand**: the
/// band is two thirds measured from each side, so the two overlap and no
/// point in the cell clears both. Deliberate — an interior cell of somebody's
/// base is the one place a second floor height has nothing to mean.
///
/// Pure, and mirrors nothing the sim computes: the server cannot re-derive
/// this because it never sees the aim, which is why the bit crosses the wire
/// (`protocol::ActionMsg::Place`).
pub fn freehand_from_aim(site: &Site<'_>, t: Target, aim: (f32, f32)) -> bool {
    let x0 = t.cx as f32 * BUILD_CELL_M;
    let z0 = t.cz as f32 * BUILD_CELL_M;
    // Each entry is a neighbour address and the aim's distance to the edge
    // it shares with this cell. Same checked arithmetic and same range guard
    // as `plate_for`'s own scan, because this runs on an address a look ray
    // produced and `u16::MAX + 1` is a debug panic on a path a player aims at.
    let edges = [
        (t.cx.checked_sub(1), Some(t.cz), aim.0 - x0),
        (t.cx.checked_add(1), Some(t.cz), x0 + BUILD_CELL_M - aim.0),
        (Some(t.cx), t.cz.checked_sub(1), aim.1 - z0),
        (Some(t.cx), t.cz.checked_add(1), z0 + BUILD_CELL_M - aim.1),
    ];
    let mut latchable = false;
    for (nx, nz, d) in edges {
        let (Some(nx), Some(nz)) = (nx, nz) else {
            continue;
        };
        if (nx as usize) >= MAX_BUILD_COORD || (nz as usize) >= MAX_BUILD_COORD {
            continue;
        }
        if site.store.cols().plate(nx, nz).is_none() {
            continue;
        }
        latchable = true;
        if d <= SNAP_BAND_M {
            return false;
        }
    }
    latchable
}

// ---------------------------------------------------------------------------
// The deploy half — WHETHER, not just WHERE (`NOW.md` §0u item 2)
// ---------------------------------------------------------------------------

/// What the client can tell about a deploy placement before sending it.
///
/// Two states, not three, and the missing `Ok` is the point: `REFUSE_D_CLAIM`
/// needs the hearth crew lists and the claim walk over the sim's own stores,
/// and neither is client-visible (the wire's deploy record carries no owner
/// and no crew — `protocol::event::write_deploy_rec`). So "nothing this
/// client can check refuses it" can never be promoted to "the sim will take
/// it", and a variant that said so would be a green ghost on a claim refusal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeployVerdict {
    /// One of the refusals the client can mirror, computed by the sim's own
    /// predicates on the client's own mirror. The sentence is the refusal
    /// table's row for the sim's constant (`ui::refusals::DEPLOY`), so the
    /// guess and the refusal that would follow it read identically.
    ///
    /// A red is always a true refusal — every check here is one the sim runs
    /// the same way — but not always the FIRST sentence the server would say:
    /// the sim refuses a foreign claim before support, and the claim is the
    /// one rung this client cannot see.
    No(&'static str),
    /// Nothing this client can check refuses it — **not** "the sim would
    /// take it" (see the type doc). Also the state nobody has computed yet:
    /// the default that coloured would be a verdict nobody earned.
    #[default]
    Unknown,
}

impl DeployVerdict {
    pub fn refused(self) -> bool {
        matches!(self, DeployVerdict::No(_))
    }

    pub fn why(self) -> &'static str {
        match self {
            DeployVerdict::No(s) => s,
            DeployVerdict::Unknown => "",
        }
    }
}

/// Which address the held deployable is aimed at, from its placement class.
///
/// Door and lock classes resolve an EDGE the way a wall
/// does — `place_deploy` requires the doorway piece at the identical
/// address, so aiming it at the cell body could only ever refuse
/// (`loc_fits_placement`). Everything else stands on the cell body at
/// level 0, which is `deploy_key`'s original plane-shape target. `level`
/// is the aimed storey for doors and locks. Ground/foundation body deploys
/// use level 0; [`deploy_target_on`] also resolves locks on existing boxes.
pub fn deploy_target(x: f32, z: f32, fx: f32, fz: f32, placement: u8, level: u8) -> Target {
    if matches!(
        placement,
        PLACE_DOORWAY | PLACE_DOOR | PLACE_WINDOW | PLACE_FRAME
    ) {
        target(x, z, fx, fz, SHAPE_DOORWAY, level)
    } else {
        target(x, z, fx, fz, SHAPE_FOUNDATION, 0)
    }
}

/// [`deploy_target`] for an aim POINT — the look-ray variant, split the
/// way [`target_at`] is and for the same caller.
pub fn deploy_target_at(ax: f32, az: f32, placement: u8, level: u8) -> Target {
    if matches!(
        placement,
        PLACE_DOORWAY | PLACE_DOOR | PLACE_WINDOW | PLACE_FRAME
    ) {
        target_at(ax, az, SHAPE_DOORWAY, level)
    } else {
        target_at(ax, az, SHAPE_FOUNDATION, 0)
    }
}

/// A held lock can attach to a box as well as a door. A door at the edge
/// the ray met wins; otherwise a lockable body in the aimed cell keeps the
/// old plane target. The build ray can pass through a box's side and meet
/// the floor behind it, so restricting this to the box footprint would
/// silently remove that existing placement route.
pub fn deploy_target_on(
    aim: &Aim,
    placement: u8,
    deploys: &[DeployRec],
    defs: &DeployContent,
    have: u16,
) -> Target {
    let level = aim.level_for_deploy();
    let edge = deploy_target_at(aim.at.0, aim.at.1, placement, level);
    if placement == PLACE_DOOR {
        if matches!(aim.met, Met::Wall(_))
            && deploys.iter().any(|rec| {
                rec.cx == edge.cx
                    && rec.cz == edge.cz
                    && rec.level == edge.level
                    && rec.loc == edge.loc
                    && (rec.row as u16) < have.min(defs.def_count)
                    && lockable(defs.defs[rec.row as usize].arch)
            })
        {
            return edge;
        }
        // A box or a hearth stands anywhere in its cell (free placement):
        // the lockable body nearest the aim point, within a short reach of
        // its rectangle, is the one the lock goes on.
        let mut best: Option<(f32, Target)> = None;
        for rec in deploys {
            if rec.level != level
                || sim_core::deploy::is_edge_loc(rec.loc)
                || rec.row as u16 >= have.min(defs.def_count)
            {
                continue;
            }
            let arch = defs.defs[rec.row as usize].arch;
            if !lockable(arch) {
                continue;
            }
            let Some(r) = rec.rect(arch) else {
                continue;
            };
            let d2 = r.dist2(aim.at.0, aim.at.1);
            if d2 > LOCK_AIM_SLACK_M * LOCK_AIM_SLACK_M || best.is_some_and(|(b, _)| d2 >= b) {
                continue;
            }
            best = Some((
                d2,
                Target {
                    cx: rec.cx,
                    cz: rec.cz,
                    level,
                    loc: rec.loc,
                },
            ));
        }
        if let Some((_, t)) = best {
            return t;
        }
    }
    edge
}

/// How far from a box's rectangle the aim point may land and still bolt a
/// held lock onto it, metres — the ray meets the floor just short of a box
/// it was pointed at.
pub const LOCK_AIM_SLACK_M: f32 = 0.6;

/// The march step a body deployable's aim runs at, metres. Finer than the
/// build grid's [`AIM_STEP_M`]: a cell snaps away a quarter metre of slop,
/// a freely placed box shows it as a box a quarter metre off the crosshair.
pub const DEPLOY_AIM_STEP_M: f32 = 0.05;

/// How far inside build reach a body deployable's aim is held, metres. The
/// pose quantizes the point by up to half a step per axis, so a ghost held
/// at the rim itself rounded past it about half the time and drew red
/// "out of reach" while the crosshair rested on ground the sim would take;
/// a tenth also covers the drawn feet trailing the sim's.
pub const DEPLOY_REACH_SLACK_M: f32 = 0.1;

/// Where a body deployable aimed by `aim` would stand (free placement): the
/// cell and offset the aim point quantizes to (`footprint::quantize`, the
/// sim's own rounding), the storey the ray met, and a facing that turns its
/// front toward the feet — the reference's default — plus `turn` quarter
/// turns from the rotate key. `None` off the grid.
pub fn body_aim(aim: &Aim, feet: (f32, f32), turn: u8) -> Option<(Target, Pose)> {
    let (x, z) = clamp_within(feet, aim.at, BUILD_REACH_M - DEPLOY_REACH_SLACK_M);
    let (cx, cz, ox, oz) = sim_core::footprint::quantize(x, z)?;
    let (dx, dz) = (feet.0 - x, feet.1 - z);
    let face = if dx * dx + dz * dz > 1e-6 {
        let turns = dx.atan2(dz) / std::f32::consts::TAU;
        (turns * 256.0).round().rem_euclid(256.0) as u8
    } else {
        0
    };
    let yaw = face.wrapping_add(turn.wrapping_mul(64));
    Some((
        Target {
            cx,
            cz,
            level: aim.level_for_deploy(),
            loc: LOC_PLANE,
        },
        Pose { ox, oz, yaw },
    ))
}

/// The doorway, window or frame the grid cannot name (freeform W4) whose
/// middle is nearest the aim on the aimed storey, within a cell's reach of
/// it — or, for a lock, the door hung in one — if it is nearer than the
/// grid's own target `grid`. What a door in hand reaches for on a
/// triangle's side.
pub fn posed_insert_target(
    store: &sim_core::build::Pieces,
    site: &DeploySite<'_>,
    placement: u8,
    aim: (f32, f32),
    level: u8,
    grid: Target,
) -> Option<Target> {
    let near2 = BUILD_CELL_M * BUILD_CELL_M;
    let grid_mid = sim_core::deploy::edge_mid(site.cols, grid.cx, grid.cz, grid.level, grid.loc);
    let d2 = |(x, z): (f32, f32)| (x - aim.0) * (x - aim.0) + (z - aim.1) * (z - aim.1);
    let mut best: Option<(f32, Target)> = None;
    let mut offer = |at: (u16, u16, u8, u8)| {
        let d = d2(sim_core::deploy::edge_mid(
            site.cols, at.0, at.1, at.2, at.3,
        ));
        if d <= near2 && d < d2(grid_mid) && best.is_none_or(|(b, _)| d < b) {
            best = Some((
                d,
                Target {
                    cx: at.0,
                    cz: at.1,
                    level: at.2,
                    loc: at.3,
                },
            ));
        }
    };
    if placement == sim_core::deploy::PLACE_DOOR {
        // A door's address spells its doorway's id, level bits and all:
        // the storey is the doorway's.
        for d in site.deploys {
            if d.loc == sim_core::build::LOC_NONE
                && store
                    .find(d.cx, d.cz, d.level, d.loc)
                    .is_some_and(|r| r.level == level)
            {
                offer((d.cx, d.cz, d.level, d.loc));
            }
        }
    } else {
        let want = socket_shape(placement)?;
        for r in store.entries() {
            let known = (r.row as u16) < site.piece_have.min(site.piece_defs.piece_count);
            if !r.on_grid()
                && r.level == level
                && known
                && site.piece_defs.pieces[r.row as usize].shape == want
            {
                offer(r.target());
            }
        }
    }
    best.map(|(_, t)| t)
}

/// How near a wall or a floor's side a ladder's ghost turns square to it,
/// metres from the aim point.
pub const LADDER_SQUARE_M: f32 = 1.0;

/// A ladder's pose turned square to the nearest wall or floor's side on its
/// storey, facing the player's side of it: [`body_aim`] turns a front at the
/// feet, and a ladder set crooked against a wall is not flush with it. As
/// aimed when nothing is near.
pub fn square_ladder(site: &DeploySite<'_>, t: Target, pose: Pose, turn: u8) -> Pose {
    let (x, z) = sim_core::footprint::centre(t.cx, t.cz, pose);
    let r = LADDER_SQUARE_M;
    let mut best: Option<(f32, (f32, f32))> = None;
    site.cols.hulls().near(x - r, z - r, x + r, z + r, |h| {
        if h.level != t.level {
            return false;
        }
        let (pts, n) = h.footprint();
        for k in 0..n {
            let (a, b) = (pts[k], pts[(k + 1) % n]);
            let (ex, ez) = (b.0 - a.0, b.1 - a.1);
            let len2 = ex * ex + ez * ez;
            // Not the ends of a wall: its sides are what a ladder leans on.
            if len2 < 1.0 {
                continue;
            }
            let u = (((x - a.0) * ex + (z - a.1) * ez) / len2).clamp(0.0, 1.0);
            let (dx, dz) = (x - (a.0 + ex * u), z - (a.1 + ez * u));
            let d2 = dx * dx + dz * dz;
            if d2 <= r * r && best.is_none_or(|(b, _)| d2 < b) {
                best = Some((d2, (ez, -ex)));
            }
        }
        false
    });
    let Some((_, (nx, nz))) = best else {
        return pose;
    };
    let toward = (site.at.0 - x) * nx + (site.at.1 - z) * nz;
    let side = if toward < 0.0 { -1.0 } else { 1.0 };
    let turns = (nx * side).atan2(nz * side) / std::f32::consts::TAU;
    Pose {
        yaw: ((turns * 256.0).round().rem_euclid(256.0) as u8).wrapping_add(turn.wrapping_mul(64)),
        ..pose
    }
}

/// How far a body deployable's ghost may slide back toward the player to
/// clear what it was aimed into, metres ([`body_slide`]).
pub const DEPLOY_SLIDE_MAX_M: f32 = 1.2;

/// The coarse step [`body_slide`] walks before it bisects, metres.
const DEPLOY_SLIDE_STEP_M: f32 = 0.05;

/// A body deployable aimed into a wall or another deployable, slid back
/// along the line to the feet until it clears — so a box aimed at a wall
/// stands flush against it instead of drawing red inside it. A SPOT or a
/// SUPPORT refusal slides: aimed at a wall on a foundation's edge, the box
/// first hangs past the floor under the wall, then overlaps the wall, then
/// clears. Any other refusal (terrain, bad ground) is true of where the
/// slide reached, so it stops there and keeps the aimed pose. The facing
/// never changes. The check is the sim's own `deploy::body_site`, so a slid
/// pose is one the server takes.
pub fn body_slide(
    site: &DeploySite<'_>,
    placement: u8,
    arch: u8,
    t: Target,
    pose: Pose,
) -> (Target, Pose) {
    let at = |x: f32, z: f32| -> Option<(Target, Pose)> {
        let (cx, cz, ox, oz) = sim_core::footprint::quantize(x, z)?;
        Some((
            Target { cx, cz, ..t },
            Pose {
                ox,
                oz,
                yaw: pose.yaw,
            },
        ))
    };
    // `Ok(true)` clear, `Ok(false)` still in the wall or off the floor under
    // it, `Err` a refusal the slide does not get past.
    let clear = |(t, pose): (Target, Pose)| -> Result<bool, ()> {
        match sim_core::deploy::body_site(
            site.seed,
            site.haven,
            site.cols,
            site.deploys,
            site.deploy_defs,
            placement,
            arch,
            t.cx,
            t.cz,
            t.level,
            pose,
        ) {
            Ok(_) => Ok(true),
            Err(sim_core::deploy::REFUSE_D_SPOT | sim_core::deploy::REFUSE_D_SUPPORT) => Ok(false),
            Err(_) => Err(()),
        }
    };
    if clear((t, pose)) != Ok(false) {
        return (t, pose);
    }
    let (x0, z0) = sim_core::footprint::centre(t.cx, t.cz, pose);
    let (dx, dz) = (site.at.0 - x0, site.at.1 - z0);
    let len = (dx * dx + dz * dz).sqrt();
    if len < 1e-3 {
        return (t, pose);
    }
    let (ux, uz) = (dx / len, dz / len);
    // Never onto the feet: the box would stand in the placer.
    let max = DEPLOY_SLIDE_MAX_M.min(len - 0.3);
    let (mut lo, mut s) = (0.0, DEPLOY_SLIDE_STEP_M);
    while s <= max {
        let Some(p) = at(x0 + ux * s, z0 + uz * s) else {
            break;
        };
        match clear(p) {
            Ok(true) => {
                // Bisect back toward the obstacle, so the box sits flush
                // rather than up to a step short of it.
                let mut hi = s;
                for _ in 0..4 {
                    let mid = (lo + hi) * 0.5;
                    match at(x0 + ux * mid, z0 + uz * mid).map(clear) {
                        Some(Ok(true)) => hi = mid,
                        _ => lo = mid,
                    }
                }
                return at(x0 + ux * hi, z0 + uz * hi).unwrap_or(p);
            }
            Ok(false) => lo = s,
            Err(()) => break,
        }
        s += DEPLOY_SLIDE_STEP_M;
    }
    (t, pose)
}

/// Everything the deploy pre-check reads — the client's mirror, whole.
pub struct DeploySite<'a> {
    pub seed: u64,
    /// The predictor's collision index (`ClientCore::pieces.cols()`) —
    /// what a body deployable's support and clearance are read off, by the
    /// sim's own `deploy::body_site`.
    pub cols: &'a sim_core::collide::ColIndex,
    /// The solved authored sites — see `Site::haven`, same reason.
    pub haven: &'a sim_core::terrain::Haven,
    /// The player's feet, world XZ.
    pub at: (f32, f32),
    /// The placed-piece mirror (support lives here).
    pub pieces: &'a [PieceRec],
    pub piece_defs: &'a BuildContent,
    /// Rows of `piece_defs` that have dripped in.
    pub piece_have: u16,
    /// The placed-deployable mirror (occupancy and lock targets live here).
    pub deploys: &'a [DeployRec],
    pub deploy_defs: &'a DeployContent,
    /// Rows of `deploy_defs` that have dripped in.
    pub deploy_have: u16,
    pub inv: &'a [ItemStack; INV_SLOTS],
}

impl DeploySite<'_> {
    fn deploy_at(&self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<&DeployRec> {
        self.deploys
            .iter()
            .find(|r| r.cx == cx && r.cz == cz && r.level == level && r.loc == loc)
    }

    /// The piece an address names — its grid address, or its spelled id
    /// (`build::spell_id`, freeform W2).
    fn piece_at(&self, cx: u16, cz: u16, level: u8, loc: u8) -> Option<&PieceRec> {
        self.pieces
            .iter()
            .find(|r| r.target() == (cx, cz, level, loc))
    }
}

/// The deploy refusals a client can see for itself, in `place_deploy`'s own
/// order, each computed the way the sim computes it.
///
/// ## The split, stated (the module's honesty rule)
///
/// **Mirrored** — a pure function of state the mirror holds, answered by the
/// sim's own functions (`loc_fits_placement`, `box_key`, `cell_center`,
/// `foundation_terrain_ok`, `lockable`, `lock::holds`, `inv_count`) plus the
/// address lookups the mirror exists for: `REFUSE_D_KIND`, `REFUSE_D_SPOT`,
/// `REFUSE_D_REACH`, `REFUSE_D_SUPPORT`, `REFUSE_D_TERRAIN`,
/// `REFUSE_D_HAS_LOCK`, `REFUSE_D_COST`.
///
/// **Unknown, and why** — the verdict stays [`DeployVerdict::Unknown`] and
/// the ghost stays neutral for: `REFUSE_D_CLAIM` (needs every hearth's crew
/// list, which the wire never carries) and `REFUSE_D_OVERLAP` (the claim
/// walk is `claim::reach` over the sim's own `Pieces` store — calling it on
/// the mirror would mean either duplicating the flood fill here or reshaping
/// sim code, both forbidden); `REFUSE_D_BAG_CAP` (counts bags by owner, and
/// the wire's deploy record carries no owner); `REFUSE_D_FULL` (the server's
/// store lengths — the same "world capacity is the server's alone" the build
/// verdict declares). A support answer that hangs on an undripped def row is
/// Unknown too, for the reason `structures::stream` skips those rows.
pub fn deploy_verdict(t: Target, pose: Pose, row: u8, site: &DeploySite<'_>) -> DeployVerdict {
    // KIND. A row past the declared table is refused outright; a declared
    // row that has not dripped in yet is one this client cannot judge.
    if (row as u16) >= site.deploy_defs.def_count {
        return DeployVerdict::No("no such deployable");
    }
    let have = site.deploy_have.min(site.deploy_defs.def_count);
    if (row as u16) >= have {
        return DeployVerdict::Unknown;
    }
    let def = &site.deploy_defs.defs[row as usize];
    if def.hp == 0 {
        return DeployVerdict::No("no such deployable");
    }
    let body = matches!(def.placement, PLACE_GROUND | PLACE_FOUNDATION | PLACE_ANY);

    // SPOT. The loc rule is the sim's own function; an insert or a lock
    // wants the address it names (empty, or holding its door), and a body
    // deployable wants a free slot in its cell — `place_deploy`'s order.
    if !loc_fits_placement(def.placement, t.loc) || (!body && pose != Pose::CENTRE) {
        return DeployVerdict::No("spot taken");
    }
    // Taken: name what stands there (the reference, Nov 2026, "Blocked by
    // X") — the record at the aimed address, or for a body deployable the
    // first of the cell's slots that is filled.
    let occupant = if body {
        sim_core::deploy::BODY_LOCS
            .iter()
            .find_map(|&l| site.deploy_at(t.cx, t.cz, t.level, l))
    } else if def.placement != PLACE_DOOR {
        site.deploy_at(t.cx, t.cz, t.level, t.loc)
    } else {
        None
    };
    if (!body && occupant.is_some())
        || (body
            && sim_core::deploy::BODY_LOCS.iter().all(|&l| {
                site.deploy_at(t.cx, t.cz, t.level, l).is_some()
                    || (holds_items(def.arch) && box_key(t.cx, t.cz, t.level, l) == 0)
            }))
    {
        let why = occupant
            .and_then(|r| site.deploy_defs.defs.get(r.row as usize))
            .map_or("spot taken", |d| blocked_by_deploy(d.arch));
        return DeployVerdict::No(why);
    }

    // REACH, measured to the sim's own point via the sim's own function —
    // where the deployable's centre will stand, or for a lock on a box or a
    // hearth, where that stands (`place_deploy`'s own rule).
    let (ax, az) = match site.deploy_at(t.cx, t.cz, t.level, t.loc) {
        Some(host) if def.placement == PLACE_DOOR && !sim_core::deploy::is_edge_loc(t.loc) => {
            host.xz()
        }
        _ if t.loc == sim_core::build::LOC_NONE => {
            sim_core::deploy::edge_mid(site.cols, t.cx, t.cz, t.level, t.loc)
        }
        _ => sim_core::footprint::centre(t.cx, t.cz, pose),
    };
    if sim_core::terrain::build_reserved(site.haven, ax, az, BUILD_CELL_M * 1.5) {
        return DeployVerdict::No(RESERVED_LINE);
    }
    let (dx, dz) = (ax - site.at.0, az - site.at.1);
    if dx * dx + dz * dz > BUILD_REACH_M * BUILD_REACH_M {
        return DeployVerdict::No("out of reach");
    }

    // REFUSE_D_CLAIM sits here in the sim's ladder and is Unknown (module
    // doc) — so every red below is still a true refusal, just possibly not
    // the first sentence the server would say.

    // SUPPORT / TERRAIN / clearance for a body deployable: the sim's own
    // `body_site`, asked of the mirror's collision index and records.
    if body {
        if let Err(code) = sim_core::deploy::body_site(
            site.seed,
            site.haven,
            site.cols,
            site.deploys,
            site.deploy_defs,
            def.placement,
            def.arch,
            t.cx,
            t.cz,
            t.level,
            pose,
        ) {
            // A footprint that crosses another deployable's: name the
            // nearest one on this floor ("Blocked by X").
            if code == sim_core::deploy::REFUSE_D_SPOT {
                let near = site
                    .deploys
                    .iter()
                    .filter(|r| r.level == t.level)
                    .map(|r| {
                        let (x, z) = r.xz();
                        ((x - ax).powi(2) + (z - az).powi(2), r)
                    })
                    .filter(|(d, _)| *d < BLOCKER_NEAR_M * BLOCKER_NEAR_M)
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .and_then(|(_, r)| site.deploy_defs.defs.get(r.row as usize));
                if let Some(d) = near {
                    return DeployVerdict::No(blocked_by_deploy(d.arch));
                }
            }
            return DeployVerdict::No(super::refusals::DEPLOY[code as usize]);
        }
    }
    match def.placement {
        PLACE_DOORWAY | PLACE_WINDOW | PLACE_FRAME => match site
            .piece_at(t.cx, t.cz, t.level, t.loc)
        {
            None => return DeployVerdict::No("needs support"),
            Some(r) => {
                if (r.row as u16) >= site.piece_have.min(site.piece_defs.piece_count) {
                    return DeployVerdict::Unknown; // shape not dripped yet
                }
                if Some(site.piece_defs.pieces[r.row as usize].shape) != socket_shape(def.placement)
                {
                    return DeployVerdict::No("needs support");
                }
            }
        },
        PLACE_DOOR => match site.deploy_at(t.cx, t.cz, t.level, t.loc) {
            None => return DeployVerdict::No("needs support"),
            Some(r) => {
                if (r.row as u16) >= have {
                    return DeployVerdict::Unknown; // target's arch not dripped
                }
                if !lockable(site.deploy_defs.defs[r.row as usize].arch) {
                    return DeployVerdict::No("needs support");
                }
            }
        },
        PLACE_GROUND | PLACE_FOUNDATION | PLACE_ANY => {}
        // The sim's `_ => false` arm: an unknown class never stands.
        _ => return DeployVerdict::No("needs support"),
    }

    // The lock's extra rungs, in the sim's order. Its store is not
    // mirrored, but the `has_lock` bit on the record it bolts to is kept in
    // lockstep by every lock verb — that bit IS the wire's view of the
    // store. `MAX_LOCKS` (REFUSE_D_FULL) stays Unknown.
    if def.arch == ARCH_LOCK {
        if site
            .deploy_at(t.cx, t.cz, t.level, t.loc)
            .is_some_and(|r| r.has_lock)
        {
            return DeployVerdict::No("that door already has a lock");
        }
        if !sim_core::lock::holds(site.inv, def.item) {
            return DeployVerdict::No("item not in inventory");
        }
        return DeployVerdict::Unknown;
    }

    // REFUSE_D_OVERLAP, the hearth cap, the bag cap and the box-store cap
    // sit here in the sim's ladder and are Unknown (module doc).

    // COST: the deployable's own item, counted the way the sim counts it.
    if inv_count(site.inv, def.item) < 1 {
        return DeployVerdict::No("item not in inventory");
    }

    DeployVerdict::Unknown
}

#[cfg(test)]
mod tests {
    use super::*;
    use sim_core::build::{foundation_terrain_ok, PieceDef, PieceRec, BUILD_CELL_M, MAT_TWIG};
    use sim_core::deploy::{cell_center, ARCH_BOX};

    fn empty_inv() -> [ItemStack; INV_SLOTS] {
        [ItemStack::default(); INV_SLOTS]
    }

    /// A table with one free piece at row 0, so `affordable` is not the thing
    /// under test unless a test means it to be.
    fn free_table(shape: u8) -> BuildContent {
        let mut c = BuildContent::EMPTY;
        c.pieces[0] = PieceDef {
            shape,
            material: MAT_TWIG,
            hp: 100,
            n_costs: 0,
            costs: [(0, 0); sim_core::limits::MAX_PIECE_COSTS],
        };
        c.piece_count = 1;
        c
    }

    /// A mirror holding grid pieces, each in a grid building of its own on
    /// its own ground — what the server sends for a lone piece.
    fn mirror(
        seed: u64,
        haven: &sim_core::terrain::Haven,
        pieces: &[(u16, u16, u8, u8)],
    ) -> sim_core::build::Pieces {
        let mut store = sim_core::build::Pieces::new();
        for (i, &(cx, cz, loc, shape)) in pieces.iter().enumerate() {
            let rec = PieceRec {
                cx,
                cz,
                loc,
                id: 1 + i as u32,
                bld: i as u16,
                sock: sim_core::sock::from_grid(cx, cz, cx, cz, loc).expect("a grid address"),
                ..PieceRec::default()
            };
            let frame = sim_core::build::grid_frame(seed, haven, cx, cz);
            assert!(store.mirror_put(rec, frame, |_| Some(shape)));
        }
        store
    }

    /// §0fb item 8: a crosshair resting on a boundary does not flicker the
    /// ghost a cell back and forth, a real move across lets go, and a
    /// change of storey is never held back.
    #[test]
    fn the_ghost_holds_its_cell_until_the_aim_is_clearly_past_the_boundary() {
        let resolve = |p: (f32, f32)| target_at(p.0, p.1, SHAPE_FOUNDATION, 0);
        let edge = BUILD_CELL_M * 2.0; // cell 1 | cell 2 in x
        let z = BUILD_CELL_M * 1.5;
        let left = resolve((edge - 0.05, z));
        // Just over the line: still the cell it was drawn in.
        let at = (edge + HOLD_M * 0.5, z);
        assert_ne!(resolve(at), left);
        assert_eq!(hold_target(at, resolve(at), Some(left), resolve), left);
        // Well past it: the new cell.
        let at = (edge + HOLD_M * 1.5, z);
        assert_eq!(
            hold_target(at, resolve(at), Some(left), resolve),
            resolve(at)
        );
        // Nothing held (a ghost just shown): the aim's own cell.
        let at = (edge + 0.01, z);
        assert_eq!(hold_target(at, resolve(at), None, resolve), resolve(at));
        // Another storey is never held, however near.
        let up = |p: (f32, f32)| target_at(p.0, p.1, SHAPE_WALL, 1);
        let fresh = up(at);
        let below = Target { level: 0, ..fresh };
        assert_eq!(hold_target(at, fresh, Some(below), up), fresh);
    }

    #[test]
    fn a_plane_lands_in_the_cell_the_aim_falls_in() {
        // Facing +Z from the origin: 3.5 m ahead is inside cell z = 1.
        let t = target(1.5, 1.5, 0.0, 1.0, SHAPE_FOUNDATION, 0);
        assert_eq!(t.loc, LOC_PLANE);
        assert_eq!(t.cz, ((1.5 + AIM_AHEAD_M) / BUILD_CELL_M) as u16);
    }

    /// The re-address, and the reason the grid has it: the +x edge of one
    /// cell IS the low-x edge of the next, and only one of the two names it.
    #[test]
    fn a_plus_x_edge_is_addressed_as_the_next_cells_low_x_edge() {
        // Stand just below a cell boundary in x and aim +x across it.
        let boundary = 6.0f32; // cell 2's low-x edge
        let t = target(boundary - AIM_AHEAD_M + 0.1, 1.5, 1.0, 0.0, SHAPE_WALL, 0);
        assert_eq!(t.loc, LOC_EDGE_XLO);
        // Whatever cell it picked, the anchor must sit on a cell boundary in
        // x — which is what LOC_EDGE_XLO means.
        let (ax, _) = anchor(t.cx, t.cz, t.loc);
        assert!(
            (ax / BUILD_CELL_M).fract().abs() < 1e-4,
            "anchor {ax} is not on a boundary"
        );
    }

    #[test]
    fn a_wall_always_lands_on_a_canonical_edge_or_a_diagonal() {
        // Sweep the circle; every wall address must be canonical — a west
        // or north edge, or (triangles v0) one of the cell's own two
        // diagonals, which are unshared by construction. What must never
        // appear is an east/south alias of a neighbour's edge.
        for i in 0..64 {
            let a = i as f32 * std::f32::consts::TAU / 64.0;
            let t = target(40.0, 40.0, a.sin(), a.cos(), SHAPE_WALL, 2);
            assert!(
                matches!(t.loc, LOC_EDGE_XLO | LOC_EDGE_ZLO | LOC_DIAG_A | LOC_DIAG_B),
                "bearing {i} gave loc {}",
                t.loc
            );
        }
        // Aimed at a cell's middle, the wall reaches for a diagonal —
        // the aim point (10.5, 10.4) sits a hair off cell (3, 3)'s centre,
        // far from every boundary and nearly on diagonal A's line.
        let t = target(10.5 - AIM_AHEAD_M, 10.4, 1.0, 0.0, SHAPE_WALL, 0);
        assert!(
            t.loc == LOC_DIAG_A || t.loc == LOC_DIAG_B,
            "mid-cell aim gave loc {}",
            t.loc
        );
        // Aimed at a boundary, the straight edge still wins.
        let t = target(9.05 - AIM_AHEAD_M, 10.5, 1.0, 0.0, SHAPE_WALL, 0);
        assert_eq!(
            t.loc, LOC_EDGE_XLO,
            "boundary aim must stay a straight edge"
        );
    }

    #[test]
    fn a_triangle_lands_on_the_half_the_aim_is_inside() {
        // Aim near each quarter of cell (3, 3) (metres 9..12): the pick is
        // the half whose centroid is nearest, which contains the aim.
        let cases = [
            ((10.0, 10.0), LOC_TRI_XLO_ZLO),
            ((11.0, 10.0), LOC_TRI_XHI_ZLO),
            ((10.0, 11.0), LOC_TRI_XLO_ZHI),
            ((11.0, 11.0), LOC_TRI_XHI_ZHI),
        ];
        for ((ax, az), want) in cases {
            let t = target(ax - AIM_AHEAD_M, az, 1.0, 0.0, SHAPE_TRI_FOUNDATION, 0);
            assert_eq!(
                t.loc, want,
                "aim ({ax}, {az}) picked loc {} not {want}",
                t.loc
            );
            assert_eq!((t.cx, t.cz), (3, 3));
        }
    }

    #[test]
    fn stairs_take_the_riser_and_planes_take_the_plane() {
        assert_eq!(
            target(9.0, 9.0, 0.0, 1.0, sim_core::build::SHAPE_STAIRS, 1).loc,
            LOC_RISER
        );
        assert_eq!(
            target(9.0, 9.0, 0.0, 1.0, SHAPE_FOUNDATION, 1).loc,
            LOC_PLANE
        );
    }

    /// A foundation is the piece that stands on the ground. Letting the level
    /// stepper lift one is how a player spends materials on a refusal.
    #[test]
    fn a_foundation_ignores_the_working_level() {
        assert_eq!(target(9.0, 9.0, 0.0, 1.0, SHAPE_FOUNDATION, 5).level, 0);
        assert_eq!(target(9.0, 9.0, 0.0, 1.0, SHAPE_WALL, 5).level, 5);
    }

    /// Aiming off the island must not wrap into a cell that names somewhere
    /// real — the `box_key` shift trap, in the other place this client turns
    /// a coordinate into an address.
    #[test]
    fn the_grid_is_clamped_at_both_ends() {
        let t = target(0.0, 0.0, -1.0, -1.0, SHAPE_FOUNDATION, 0);
        assert_eq!((t.cx, t.cz), (0, 0));
        let far = MAX_BUILD_COORD as f32 * BUILD_CELL_M * 2.0;
        let t = target(far, far, 1.0, 1.0, SHAPE_FOUNDATION, 0);
        assert!((t.cx as usize) < MAX_BUILD_COORD && (t.cz as usize) < MAX_BUILD_COORD);
    }

    #[test]
    fn the_level_is_clamped_to_the_grids_ceiling() {
        let t = target(9.0, 9.0, 0.0, 1.0, SHAPE_WALL, 250);
        assert!((t.level as usize) < MAX_BUILD_SOCKETS);
    }

    #[test]
    fn every_foundation_preview_refuses_bad_ground() {
        let seed = 20260731;
        let haven = sim_core::terrain::haven(seed);
        let store = sim_core::build::Pieces::new();
        let inv = empty_inv();
        for (shape, loc) in [
            (SHAPE_FOUNDATION, LOC_PLANE),
            (sim_core::build::SHAPE_FOUNDATION_STEPS, LOC_RISER),
        ] {
            let t = Target {
                loc,
                ..Target::default()
            };
            let at = anchor(t.cx, t.cz, loc);
            assert!(!foundation_terrain_ok(seed, &haven, at.0, at.1));
            let content = free_table(shape);
            let site = Site {
                seed,
                haven: &haven,
                at,
                store: &store,
                content: &content,
                inv: &inv,
            };
            assert_eq!(
                verdict(t, 0, shape, &site, false, 0),
                Verdict::No("bad ground")
            );
        }
    }

    #[test]
    fn depot_reservation_refuses_both_previews_before_reach_or_cost() {
        let seed = 20260731;
        let haven = sim_core::terrain::haven(seed);
        let depot = haven
            .minor
            .iter()
            .find(|w| sim_core::depot::is_depot(w))
            .unwrap();
        let t = Target {
            cx: (depot.x / BUILD_CELL_M) as u16,
            cz: (depot.z / BUILD_CELL_M) as u16,
            level: 0,
            loc: LOC_PLANE,
        };
        let content = free_table(SHAPE_FOUNDATION);
        let inv = empty_inv();
        let cols = sim_core::collide::ColIndex::new();
        let store = sim_core::build::Pieces::new();
        let site = Site {
            seed,
            haven: &haven,
            at: (0.0, 0.0),
            store: &store,
            content: &content,
            inv: &inv,
        };
        assert_eq!(
            verdict(t, 0, SHAPE_FOUNDATION, &site, false, 0),
            Verdict::No(RESERVED_LINE)
        );
        let mut defs = DeployContent::EMPTY;
        defs.def_count = 1;
        defs.defs[0].hp = 100;
        defs.defs[0].placement = PLACE_GROUND;
        let deploy = DeploySite {
            seed,
            haven: &haven,
            cols: &cols,
            at: (0.0, 0.0),
            pieces: &[],
            piece_defs: &content,
            piece_have: 1,
            deploys: &[],
            deploy_defs: &defs,
            deploy_have: 1,
            inv: &inv,
        };
        assert_eq!(
            deploy_verdict(t, Pose::CENTRE, 0, &deploy),
            DeployVerdict::No(RESERVED_LINE)
        );
    }

    #[test]
    fn a_taken_spot_is_refused_before_anything_else_is_asked() {
        // seed 1's solved sites: the ghost predicts against the carved
        // surface, so it needs the same island the sim would build.
        let haven1 = sim_core::terrain::haven(1);
        let content = free_table(SHAPE_WALL);
        let inv = empty_inv();
        let t = Target {
            cx: 3,
            cz: 3,
            level: 0,
            loc: LOC_EDGE_XLO,
        };
        let (ax, az) = anchor(t.cx, t.cz, t.loc);
        // The mirror holds the wall: the verdict is the sim's own check
        // over it.
        let store = mirror(1, &haven1, &[(3, 3, LOC_EDGE_XLO, SHAPE_WALL)]);
        let site = Site {
            seed: 1,
            haven: &haven1,
            at: (ax, az),
            store: &store,
            content: &content,
            inv: &inv,
        };
        assert_eq!(
            verdict(t, 0, SHAPE_WALL, &site, false, 0),
            Verdict::No("blocked by a wall")
        );
    }

    #[test]
    fn a_rotated_stair_preview_cannot_overlap_another_direction() {
        let haven = sim_core::terrain::haven(1);
        let content = free_table(sim_core::build::SHAPE_STAIRS);
        let inv = empty_inv();
        for placed in sim_core::build::STAIR_LOCS {
            let store = mirror(1, &haven, &[(3, 3, placed, sim_core::build::SHAPE_STAIRS)]);
            let site = Site {
                seed: 1,
                haven: &haven,
                at: (10.5, 10.5),
                store: &store,
                content: &content,
                inv: &inv,
            };
            for loc in sim_core::build::STAIR_LOCS {
                let target = Target {
                    cx: 3,
                    cz: 3,
                    level: 0,
                    loc,
                };
                assert_eq!(
                    verdict(target, 0, sim_core::build::SHAPE_STAIRS, &site, false, 0),
                    Verdict::No("blocked by stairs")
                );
            }
        }
    }

    /// Reach is measured to the anchor, so a cell whose CENTRE is in range
    /// but whose edge is not must refuse — this is the check the browser's
    /// hand-copied anchor could get silently wrong.
    #[test]
    fn reach_is_measured_to_the_anchor() {
        // seed 1's solved sites: the ghost predicts against the carved
        // surface, so it needs the same island the sim would build.
        let haven1 = sim_core::terrain::haven(1);
        let content = free_table(SHAPE_WALL);
        let inv = empty_inv();
        let t = Target {
            cx: 10,
            cz: 10,
            level: 0,
            loc: LOC_EDGE_XLO,
        };
        let (ax, az) = anchor(t.cx, t.cz, t.loc);
        // A foundation under it: a wall stands on something, and the
        // verdict is the sim's whole check, support included.
        let store = mirror(1, &haven1, &[(10, 10, LOC_PLANE, SHAPE_FOUNDATION)]);
        let site_near = Site {
            seed: 1,
            haven: &haven1,
            at: (ax, az - BUILD_REACH_M + 0.2),
            store: &store,
            content: &content,
            inv: &inv,
        };
        assert!(verdict(t, 0, SHAPE_WALL, &site_near, false, 0).ok());
        let site_far = Site {
            seed: 1,
            haven: &haven1,
            at: (ax, az - BUILD_REACH_M - 0.2),
            store: &store,
            content: &content,
            inv: &inv,
        };
        assert_eq!(
            verdict(t, 0, SHAPE_WALL, &site_far, false, 0),
            Verdict::No("out of reach")
        );
    }

    /// Every sentence the verdict can say must be one the server's own
    /// refusal table says too, or a ghost's guess and the refusal that
    /// follows it read as two different problems.
    #[test]
    fn every_verdict_sentence_is_one_the_sim_also_says() {
        for s in [
            "spot taken",
            "out of reach",
            "bad ground",
            "missing materials",
        ] {
            assert!(
                super::super::refusals::BUILD.contains(&s),
                "{s:?} is not in the build refusal table"
            );
        }
    }

    /// The deploy verdict's sentences, bound to the sim's own CONSTANTS
    /// through the refusal table — the binding no transposition survives
    /// (`refusals.rs`'s own discipline). A verdict sentence that drifted
    /// from the table would make the guess and the refusal that follows it
    /// read as two different problems.
    #[test]
    fn every_deploy_verdict_sentence_is_the_tables_row_for_its_code() {
        use sim_core::deploy::{
            REFUSE_D_COST, REFUSE_D_HAS_LOCK, REFUSE_D_KIND, REFUSE_D_REACH, REFUSE_D_SPOT,
            REFUSE_D_SUPPORT, REFUSE_D_TERRAIN,
        };
        for (code, said) in [
            (REFUSE_D_KIND, "no such deployable"),
            (REFUSE_D_SPOT, "spot taken"),
            (REFUSE_D_REACH, "out of reach"),
            (REFUSE_D_SUPPORT, "needs support"),
            (REFUSE_D_TERRAIN, "bad ground"),
            (REFUSE_D_HAS_LOCK, "that door already has a lock"),
            (REFUSE_D_COST, "item not in inventory"),
        ] {
            assert_eq!(
                super::super::refusals::deploy(code as u8),
                said,
                "the verdict's sentence for code {code} is not the table's"
            );
        }
    }

    /// A doorway-class deployable aims at an EDGE, everything else at the
    /// cell body on level 0 — the split `deploy_target` exists for, and the
    /// reason a door stopped previewing on the plane (`NOW.md` §0u item 3).
    #[test]
    fn a_door_aims_at_an_edge_and_a_box_at_the_cell_body() {
        for i in 0..16 {
            let a = i as f32 * std::f32::consts::TAU / 16.0;
            let door = deploy_target(40.0, 40.0, a.sin(), a.cos(), PLACE_DOORWAY, 1);
            assert!(
                door.loc == LOC_EDGE_XLO || door.loc == LOC_EDGE_ZLO,
                "bearing {i}: a door resolved loc {}",
                door.loc
            );
            assert_eq!(door.level, 1, "a door follows the level it is given");
            let body = deploy_target(40.0, 40.0, a.sin(), a.cos(), PLACE_GROUND, 1);
            assert_eq!(body.loc, LOC_PLANE);
            assert_eq!(body.level, 0, "a body deploy is sent at level 0");
        }
    }

    #[test]
    fn a_held_lock_targets_doors_and_boxes_at_the_aimed_storey() {
        let mut defs = DeployContent::EMPTY;
        defs.def_count = 2;
        defs.defs[0] = sim_core::deploy::DeployDef {
            arch: sim_core::deploy::ARCH_DOOR,
            ..sim_core::deploy::DeployDef::INERT
        };
        defs.defs[1] = sim_core::deploy::DeployDef {
            arch: ARCH_BOX,
            ..sim_core::deploy::DeployDef::INERT
        };
        let box_rec = DeployRec {
            cx: 7,
            cz: 9,
            level: 2,
            loc: LOC_PLANE,
            row: 1,
            ..DeployRec::default()
        };
        let door = DeployRec {
            loc: LOC_EDGE_XLO,
            row: 0,
            ..box_rec
        };
        let deploys = [
            door,
            DeployRec {
                loc: LOC_EDGE_ZLO,
                ..door
            },
            box_rec,
        ];
        let (x, z) = cell_center(7, 9);
        let aim = Aim {
            at: (x, z),
            met: Met::Floor(2),
            standing: 0,
            beside: None,
        };
        assert_eq!(
            deploy_target_on(&aim, PLACE_DOOR, &deploys, &defs, 2),
            Target {
                cx: 7,
                cz: 9,
                level: 2,
                loc: LOC_PLANE
            }
        );
        for (point, loc) in [((21.0, z), LOC_EDGE_XLO), ((x, 27.0), LOC_EDGE_ZLO)] {
            let aim = Aim {
                at: point,
                met: Met::Wall(2),
                standing: 0,
                beside: None,
            };
            assert_eq!(
                deploy_target_on(&aim, PLACE_DOOR, &deploys, &defs, 2),
                Target {
                    cx: 7,
                    cz: 9,
                    level: 2,
                    loc
                }
            );
        }
        // A box on a different storey or whose def has not arrived cannot
        // capture the lock intended for an edge.
        let lower = Aim {
            met: Met::Floor(1),
            ..aim
        };
        assert_ne!(
            deploy_target_on(&lower, PLACE_DOOR, &deploys, &defs, 2).loc,
            LOC_PLANE
        );
        assert_ne!(
            deploy_target_on(&aim, PLACE_DOOR, &deploys, &defs, 1).loc,
            LOC_PLANE
        );
    }

    /// Aimed at a wall on the slant, a ladder's ghost stands square to it and
    /// flush with its face; in the open it keeps the facing it was aimed at.
    #[test]
    fn a_ladder_stands_square_against_the_wall_it_is_aimed_at() {
        use sim_core::collide::{ColIndex, WALL_THICKNESS_M};
        use sim_core::deploy::{DeployDef, ARCH_LADDER};
        let seed = 20260731;
        let haven = sim_core::terrain::haven(seed);
        let (cx, cz) = (682u16, 682u16);
        let mut cols = ColIndex::new();
        cols.add(cx, cz, 0, LOC_PLANE, SHAPE_FOUNDATION, 0);
        cols.add(cx, cz, 0, LOC_EDGE_ZLO, SHAPE_WALL, 0);
        let mut defs = DeployContent::EMPTY;
        defs.def_count = 1;
        defs.defs[0] = DeployDef {
            arch: ARCH_LADDER,
            placement: PLACE_ANY,
            hp: 50,
            ..DeployDef::INERT
        };
        let (x, wall) = (
            (cx as f32 + 0.5) * BUILD_CELL_M,
            cz as f32 * BUILD_CELL_M - WALL_THICKNESS_M * 0.5,
        );
        let pieces = BuildContent::probe_fixture();
        let site = DeploySite {
            seed,
            haven: &haven,
            cols: &cols,
            at: (x + 1.4, wall - 1.6),
            pieces: &[],
            piece_defs: &pieces,
            piece_have: 0,
            deploys: &[],
            deploy_defs: &defs,
            deploy_have: 1,
            inv: &[ItemStack::EMPTY; INV_SLOTS],
        };
        let stand = |at: (f32, f32)| {
            let aim = Aim {
                at,
                met: Met::Wall(0),
                standing: 0,
                beside: None,
            };
            let (t, aimed) = body_aim(&aim, site.at, 0).unwrap();
            let pose = square_ladder(&site, t, aimed, 0);
            let (t, pose) = body_slide(&site, PLACE_ANY, ARCH_LADDER, t, pose);
            (t, aimed, pose)
        };
        let (t, aimed, pose) = stand((x, wall));
        assert_ne!(aimed.yaw % 64, 0, "the fixture aims on the slant");
        assert_eq!(pose.yaw % 128, 0, "square to the wall");
        let (_, z) = sim_core::footprint::centre(t.cx, t.cz, pose);
        assert!((wall - 0.1 - z).abs() < 0.03, "{} off it", wall - 0.1 - z);
        assert_eq!(
            deploy_verdict(t, pose, 0, &site),
            DeployVerdict::No("item not in inventory")
        );
        let (_, aimed, pose) = stand((x, wall - 1.2));
        assert_eq!(pose.yaw, aimed.yaw);
    }

    #[test]
    fn a_real_box_side_ray_keeps_the_lock_on_the_box_at_ground_and_upper_storeys() {
        use sim_core::collide::ColIndex;
        use sim_core::deploy::{DeployDef, ARCH_DOOR};
        let seed = 20260731;
        let haven = sim_core::terrain::haven(seed);
        let (cx, cz) = (682, 682);
        let (x, z) = cell_center(cx, cz);
        let mut defs = DeployContent::EMPTY;
        defs.def_count = 2;
        defs.defs[0] = DeployDef {
            arch: ARCH_BOX,
            ..DeployDef::INERT
        };
        defs.defs[1] = DeployDef {
            arch: ARCH_DOOR,
            ..DeployDef::INERT
        };
        for level in [0, 2] {
            let mut cols = ColIndex::new();
            // A raised plate keeps terrain below the ray; floors across the
            // approach make the real standing-level query meaningful too.
            for cell in cx - 2..=cx {
                cols.add(cell, cz, level, LOC_PLANE, sim_core::build::SHAPE_FLOOR, 3);
            }
            cols.add_solid(
                sim_core::deploy::solid_pose(
                    seed,
                    &haven,
                    &DeployRec {
                        cx,
                        cz,
                        level,
                        ..DeployRec::default()
                    },
                    ARCH_BOX,
                )
                .unwrap(),
            );
            let floor = column_floor_y(seed, &haven, cx, cz, 3) + sim_core::build::level_y(level);
            let feet = [x - 4.0, floor, z];
            let norm = (1.0f32 + 0.32 * 0.32).sqrt();
            let aim = aim_from_look(
                seed,
                &haven,
                &cols,
                [feet[0], floor + 1.6, z],
                [1.0 / norm, -0.32 / norm, 0.0],
                feet,
            );
            let (hw, _, _) = sim_core::deploy::solid_vol(ARCH_BOX).unwrap();
            assert!(
                aim.at.0 > x + hw + AIM_STEP_M,
                "fixture must hit the floor behind the side, not the top: {aim:?}"
            );
            let box_rec = DeployRec {
                cx,
                cz,
                level,
                loc: LOC_PLANE,
                ..DeployRec::default()
            };
            assert_eq!(
                deploy_target_on(&aim, PLACE_DOOR, &[box_rec], &defs, 2),
                Target {
                    cx,
                    cz,
                    level,
                    loc: LOC_PLANE
                }
            );

            // From the same room, a real ray meeting an installed door must
            // select that edge even though a lockable box shares its cell.
            cols.add(cx, cz, level, LOC_EDGE_XLO, SHAPE_DOORWAY, 3);
            let door = DeployRec {
                loc: LOC_EDGE_XLO,
                row: 1,
                ..box_rec
            };
            let aim = aim_from_look(
                seed,
                &haven,
                &cols,
                [x, floor + 1.6, z],
                [-1.0, 0.0, 0.0],
                [x, floor, z],
            );
            assert_eq!(aim.met, Met::Wall(level));
            assert_eq!(
                deploy_target_on(&aim, PLACE_DOOR, &[box_rec, door], &defs, 2),
                Target {
                    cx,
                    cz,
                    level,
                    loc: LOC_EDGE_XLO
                }
            );
        }
    }

    /// The default verdict is the NEUTRAL one. A default that refused would
    /// draw red on the frame before anything had been checked — the exact
    /// failure direction the module forbids (red on something the sim would
    /// have accepted), inverted from the build verdict's default for the
    /// inverted reason.
    #[test]
    fn a_deploy_verdict_nobody_computed_is_unknown() {
        assert_eq!(DeployVerdict::default(), DeployVerdict::Unknown);
        assert!(!DeployVerdict::default().refused());
        assert_eq!(DeployVerdict::No("spot taken").why(), "spot taken");
    }

    /// The aim is the LOOK ray. Three contracts, on the shipped island's
    /// own terrain: looking straight down aims at your own feet; looking
    /// steeply up finds no ground and falls back to the fixed projection;
    /// and no direction at all — a 16×5 sweep of bearings and pitches —
    /// parks the aim past build reach.
    #[test]
    fn the_aim_is_the_look_ray_and_never_leaves_reach() {
        // Boxed: `ColIndex` is a large fixed array, and a big struct built
        // on a test thread's stack is the wasm-shadow-stack trap's native
        // cousin (`CLAUDE.md`).
        let cols = Box::new(sim_core::collide::ColIndex::new());
        let seed = 20260731u64;
        // The carved surface the aim marches against, for this seed. Built
        // here rather than shared, so the ghost is tested against the same
        // island `terrain::ground` would give the server.
        let haven = sim_core::terrain::haven(seed);
        let (fx, fz) = (2047.5f32, 2047.5f32);
        let eye_y = sim_core::terrain::ground(seed, &haven, fx, fz) + 1.6;

        let feet = [fx, eye_y - 1.6, fz];

        // Straight down: the ray meets the ground under the eye.
        let aim = aim_from_look(seed, &haven, &cols, [fx, eye_y, fz], [0.0, -1.0, 0.0], feet);
        let (ax, az) = aim.at;
        assert!(
            (ax - fx).abs() < 1e-3 && (az - fz).abs() < 1e-3,
            "straight down aimed at ({ax}, {az}), not the feet"
        );
        assert_eq!(aim.met, Met::Ground, "bare terrain is the ground");
        assert_eq!(aim.level_for(SHAPE_WALL), 0);

        // Steeply up: no ground inside the march (the climb outruns any
        // slope), so the old fixed projection answers — at the storey the
        // feet are on, which is the ground.
        let aim = aim_from_look(seed, &haven, &cols, [fx, eye_y, fz], [0.1, 1.0, 0.0], feet);
        let (ax, az) = aim.at;
        assert!(
            (ax - (fx + AIM_AHEAD_M)).abs() < 1e-3 && (az - fz).abs() < 1e-3,
            "skyward aim fell back to ({ax}, {az}), not {AIM_AHEAD_M} ahead"
        );
        assert_eq!(aim.met, Met::Nothing);
        assert_eq!(aim.standing, 0);

        // Nothing escapes the reach circle, whatever the direction.
        for b in 0..16 {
            let a = b as f32 * std::f32::consts::TAU / 16.0;
            for p in [-1.0f32, -0.5, -0.1, 0.2, 0.8] {
                let (ax, az) = aim_from_look(
                    seed,
                    &haven,
                    &cols,
                    [fx, eye_y, fz],
                    [a.cos(), p, a.sin()],
                    feet,
                )
                .at;
                let d = ((ax - fx).powi(2) + (az - fz).powi(2)).sqrt();
                assert!(
                    d <= BUILD_REACH_M + 1e-3,
                    "bearing {b} pitch {p}: aim parked {d} out, past reach"
                );
            }
        }
    }

    /// A foundation aimed at open ground starts a building of its own,
    /// square or triangle, its middle on the aim and turned to the look —
    /// any base at any angle.
    #[test]
    fn a_lone_foundation_starts_its_own_turned_building() {
        use sim_core::build::{SHAPE_FOUNDATION, SHAPE_TRI_FOUNDATION};
        let store = sim_core::build::Pieces::new();
        let aim = (1234.5, 987.25);
        let grid = Target {
            cx: 411,
            cz: 329,
            level: 0,
            loc: LOC_PLANE,
        };
        for (shape, tri) in [(SHAPE_FOUNDATION, false), (SHAPE_TRI_FOUNDATION, true)] {
            let got = lattice_aim(&store, shape, 0, aim, grid, 0, 9_000);
            let Some(LatticeAim::Free {
                x_cm,
                z_cm,
                yaw,
                tri: t,
            }) = got
            else {
                panic!("{shape}: {got:?}");
            };
            assert_eq!((yaw, t), (9_000, tri));
            let sock = if tri {
                sim_core::sock::Sock::tri_from(sim_core::lattice::LPt::ZERO, 0)
            } else {
                sim_core::sock::Sock::square_from(sim_core::lattice::LPt::ZERO, 0)
            };
            let (mx, mz) = sim_core::frame::Frame::new((x_cm, z_cm), 0, yaw).to_world(sock.at);
            assert!(
                (mx - aim.0).abs() < 0.01 && (mz - aim.1).abs() < 0.01,
                "{shape}: middle at ({mx}, {mz})"
            );
        }
    }

    /// Beside a building turned off the grid, a foundation takes the
    /// building's own free socket though the aim sits on a grid cell's very
    /// middle: the grid could never join it to that building.
    #[test]
    fn a_turned_base_builds_on_its_own_lattice() {
        use sim_core::build::{BuildContent, Pieces, LOC_NONE, SHAPE_FOUNDATION};
        use sim_core::sock::Sock;
        let bc = BuildContent::probe_fixture();
        assert_eq!(bc.pieces[0].shape, SHAPE_FOUNDATION);
        let frame = sim_core::frame::Frame::new((123_456, 98_765), 0, 7_000);
        let core_sq = Sock::square_from(sim_core::lattice::LPt::ZERO, 0);
        let (cx, cz) = sim_core::build::anchor_cell(&frame, &core_sq);
        let mut store = Pieces::new();
        assert!(store.mirror_put(
            PieceRec {
                id: 1,
                sock: core_sq,
                row: 0,
                cx,
                cz,
                loc: LOC_NONE,
                hp: 1,
                ..PieceRec::default()
            },
            frame,
            |r| Some(bc.pieces[r as usize].shape),
        ));
        let (sides, _) = core_sq.sides();
        let (next, _) = sim_core::sock::beside(&sides[0], -sides[0].side_of(core_sq.at));
        let (mx, mz) = frame.to_world(next.at);
        let (gx, gz) = (
            sim_core::build::build_cell_of(mx) as u16,
            sim_core::build::build_cell_of(mz) as u16,
        );
        let grid = Target {
            cx: gx,
            cz: gz,
            level: 0,
            loc: LOC_PLANE,
        };
        let aim = anchor(gx, gz, LOC_PLANE);
        let got = lattice_aim(&store, SHAPE_FOUNDATION, 0, aim, grid, 0, 0);
        assert!(
            matches!(got, Some(LatticeAim::At { bld: 0, .. })),
            "the grid cell took it: {got:?}"
        );
    }

    /// The look ray meets a building turned off the grid as it meets a grid
    /// base: a wall's face is `Met::Wall` of its storey, and the air just
    /// past a turned upper floor's edge is that floor's socket — what a roof
    /// aimed at the walls, or a floor run out past its edge, takes its storey
    /// from.
    #[test]
    fn the_aim_meets_a_turned_bases_walls_and_floor_edges() {
        use sim_core::build::{band_y, BuildContent, Pieces, LOC_NONE};
        use sim_core::sock::Sock;
        let seed = 20260731u64;
        let haven = sim_core::terrain::haven(seed);
        let bc = BuildContent::probe_fixture();
        let (gx, gz) = (2047.5f32, 2047.5f32);
        let band = sim_core::build::band_of_ground(sim_core::terrain::ground(seed, &haven, gx, gz));
        let frame =
            sim_core::frame::Frame::new(((gx * 100.0) as i32, (gz * 100.0) as i32), band, 7_000);
        let sq = Sock::square_from(sim_core::lattice::LPt::ZERO, 0);
        let (sides, _) = sq.sides();
        let mut store = Pieces::new();
        // Probe fixture rows: 0 the foundation, 1 the wall, 2 the floor.
        for (id, row, level, sock) in [(1, 0, 0, sq), (2, 1, 0, sides[0]), (3, 2, 1, sq)] {
            let (cx, cz) = sim_core::build::anchor_cell(&frame, &sock);
            assert!(store.mirror_put(
                PieceRec {
                    id,
                    sock,
                    row,
                    level,
                    cx,
                    cz,
                    loc: LOC_NONE,
                    hp: 1,
                    ..PieceRec::default()
                },
                frame,
                |r| Some(bc.pieces[r as usize].shape),
            ));
        }
        let cols = store.cols();
        let floor = band_y(band);
        let (cx, cz) = frame.to_world(sq.at);
        let out = |side: Sock| {
            let (mx, mz) = frame.to_world(side.at);
            let d = ((mx - cx) * (mx - cx) + (mz - cz) * (mz - cz)).sqrt();
            ((mx, mz), ((mx - cx) / d, (mz - cz) / d))
        };

        // Outside the wall, looking level at it.
        let ((mx, mz), (ox, oz)) = out(sides[0]);
        let eye = [mx + ox * 2.5, floor + 1.6, mz + oz * 2.5];
        let feet = [eye[0], floor, eye[2]];
        let aim = aim_from_look(seed, &haven, cols, eye, [-ox, 0.0, -oz], feet);
        assert_eq!(aim.met, Met::Wall(0), "the turned wall's face");

        // Outside the open side, looking down at the air just past the
        // upper floor's edge.
        let ((mx, mz), (ox, oz)) = out(sides[2]);
        let top = floor + sim_core::build::level_y(1);
        let eye = [mx + ox * 2.0, top + 1.6, mz + oz * 2.0];
        let at = [mx + ox * 0.5, top, mz + oz * 0.5];
        let d = [at[0] - eye[0], at[1] - eye[1], at[2] - eye[2]];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let aim = aim_from_look(
            seed,
            &haven,
            cols,
            eye,
            [d[0] / n, d[1] / n, d[2] / n],
            [eye[0], top, eye[2]],
        );
        assert_eq!(aim.met, Met::Socket(1), "past the turned floor's edge");
    }
}
