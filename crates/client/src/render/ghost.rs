//! The build ghost: the cell you are aiming at, coloured by whether the sim
//! would take it — and the right-click that commits it.
//!
//! `NOW.md` §0w item 1: *"No build ghost, so the wheel latches and never
//! places."* The radial menu has shipped since 2026-08-06 and its own header
//! says it "latches a piece and does not place one", because **placing a
//! piece the player cannot see the destination of spends materials on a
//! guess**. This is the destination.
//!
//! All arithmetic is [`crate::ui::place`]'s. This module owns one mesh, one
//! transform, two materials and a mouse button.
//!
//! ## What the colour promises
//!
//! Green means the server will take it. `place::verdict` is the sim's own
//! `build::check_place` run on this client's mirror — spot, reach, ground,
//! plate, support, cost, in the server's order — so a red ghost is a refusal
//! the player hears before the press and nothing is sent. Two things stay the
//! server's: a hearth's claim (the wire never carries crew lists) and a full
//! world, and those still arrive on the toast.

use bevy::light::NotShadowCaster;
use bevy::prelude::*;
use client_core::core::ClientCore;
use sim_core::build::{SHAPE_FOUNDATION, SHAPE_FOUNDATION_STEPS, SHAPE_TRI_FOUNDATION, STAIR_LOCS};

use crate::look::yaw_u16;
use crate::ui::build::{row_for, PLACE_MATERIAL, SHAPES};
use crate::ui::place::{self, DeploySite, DeployVerdict, Site, Target, Verdict};

use super::hud::Toast;
use super::input::{pitch_u8, Look};
use super::panels::Ui;
use super::structures::{self, base_transform, deploy_transform};
use super::{Net, WorldId, CROUCH_EYE_M, EYE_HEIGHT};

/// Where the ghost aims, and at what: the LOOK ray — eye, yaw AND pitch —
/// marched into the world by [`place::aim_from_look`] against
/// terrain, the predictor's piece surfaces, its wall faces and its floor
/// sockets. The storey comes back with the point (aimed level v0): what the
/// ray met says which one, the way the reference's sockets do.
///
/// Until 2026-08-15 the aim was `feet + yaw · 3.5 m`, pitch discarded: the
/// crosshair rested on one cell and the ghost stood on another, which is
/// how that day's playtest read `SPOT TAKEN` off a gap. The ray is the
/// crosshair now; the fixed projection survives inside `aim_from_look` as
/// the sky/out-of-range fallback.
fn aim_point(
    seed: u64,
    haven: &sim_core::terrain::Haven,
    core: &ClientCore,
    look: &Look,
    feet: [f32; 3],
    step: f32,
) -> place::Aim {
    // The look's own angles, not the wire's 256-step tables: nothing the
    // server checks re-derives this ray (a placement carries its cell and
    // pose), and the tables made the ghost hop up to 20 cm at a time under
    // a crosshair that glides.
    let (fx, fz) = look.yaw.sin_cos();
    let (sv, ch) = look.pitch.sin_cos();
    place::aim_from_look_step(
        seed,
        haven,
        core.pieces.cols(),
        // The eye the sim would cast from: a crouched one is lower (v83).
        [
            feet[0],
            feet[1]
                + if core.crouched() {
                    CROUCH_EYE_M
                } else {
                    EYE_HEIGHT
                },
            feet[2],
        ],
        [fx * ch, sv, fz * ch],
        feet,
        step,
    )
}

/// The ghost's translucency, and its two verdicts. Cosmetics
/// (`DECISIONS.md` §open, client cosmetics).
// **Blue, not green, and that is measured off the reference's own
// behaviour rather than chosen**: its building guides describe the ghost as
// lighting up "bright blue" when it is ready to place and red or orange when
// it is not. Ours was green, which is the generic engine answer.
const GHOST_OK: Color = Color::srgba(0.34, 0.62, 0.96, 0.40);
const GHOST_NO: Color = Color::srgba(0.86, 0.28, 0.22, 0.34);
/// The deploy preview's colour. **Neutral on purpose, and re-picked after a
/// merge that silently invalidated the first choice.**
///
/// It has to be neither of the two above, because those two mean something:
/// blue is "ready to place" and red is "refused" — and while the deploy
/// ghost now computes a verdict (`place::deploy_verdict`), that verdict can
/// only ever say NO or UNKNOWN, never yes: the claim and the capacity caps
/// are the server's alone, so "nothing visible refuses it" may not wear the
/// ready colour. Neutral is the honest face of Unknown; a refused deploy
/// wears [`GHOST_NO`] like a refused piece. The first version of this
/// constant was a pale blue-grey chosen to contrast with a build ghost that
/// was GREEN at the time. The reference-blue change landed on `main` in the
/// same window and the two merged without touching a common line — leaving a
/// deploy preview a shade off the build ghost's own blue, silently promising
/// the readiness it explicitly must not. Warm bone grey instead: adjacent to
/// neither hue.
const GHOST_DEPLOY: Color = Color::srgba(0.87, 0.84, 0.76, 0.32);

/// The one ghost entity, and what it is currently showing.
#[derive(Resource, Default)]
pub struct Ghost {
    entity: Option<Entity>,
    /// Which shape the current children were built for, so they are rebuilt on
    /// a shape CHANGE and not every frame. A doorway is three children; a wall
    /// is one. Respawning them per frame would churn entities on the client's
    /// hot path for a value that changes when the player turns a wheel.
    built: Option<(u8, bool)>,
    /// The deploy preview — a separate entity from the build ghost because the
    /// two are never up at once but are driven by different systems, and one
    /// entity shared between them would need a mode flag that could disagree.
    deploy_entity: Option<Entity>,
    insert_mesh: [Option<Handle<Mesh>>; 5],
    apron_mesh: Option<Handle<Mesh>>,
    apron_entity: Option<Entity>,
    deploy_mat: Option<Handle<StandardMaterial>>,
    ok_mat: Option<Handle<StandardMaterial>>,
    no_mat: Option<Handle<StandardMaterial>>,
    mesh: Option<Handle<Mesh>>,
    /// The unit half-cell prism beside the unit cube (triangles v0) —
    /// `structures::part_mesh` builds both, so the preview's triangle is
    /// the piece's.
    tri_mesh: Option<Handle<Mesh>>,
    /// The same stepped mesh as the standing flight, normalized to unit
    /// part dimensions like the cube and prism. Built once, never per frame.
    stair_mesh: Option<Handle<Mesh>>,
    /// The storey the aim resolved this frame (aimed level v0) — a readout
    /// for the HUD, no longer a latch: `R`/`F` stepped it until 2026-09-05,
    /// and only while the wheel was up, which is a storey nobody found.
    pub level: u8,
    /// The `R`/`F` height nudge, in bands of `build::BUILD_BASE_Q_M`
    /// (foundation height v0). A client-side latch like the wheel's shape:
    /// it persists across placements, because a player raising a base
    /// wants every fresh plate raised the same.
    pub nudge: i8,
    /// Quarter turns, latched across placements like the selected shape.
    pub stair_turn: u8,
    /// The band the drawn placement ASKS for — the aimed ground's band plus
    /// [`Ghost::nudge`], from `place::plate_request` — latched beside
    /// `target` for `target`'s reason: `place_key` sends what was drawn.
    pub want: i8,
    /// The plate the ghost is drawn at: the sim's own answer to the request
    /// against the mirror (`place::ghost_plate`), so the HUD can say how
    /// far off its own ground the piece stands.
    pub plate: i8,
    /// Where it is and what it decided, so `place` acts on exactly what is
    /// drawn — the prompt-and-verb rule from `verbs`.
    pub target: Target,
    /// Set when the drawn placement is on a building's lattice rather than
    /// the grid (freeform W2, `place::lattice_aim`): what `place_key` sends
    /// instead of `target`.
    pub lattice: Option<place::LatticeAim>,
    pub verdict: Verdict,
    /// What the sim would make of `target` when `verdict` is ok — the plate
    /// and soft side the piece is drawn with before the server answers.
    pub placement: Option<sim_core::build::Placement>,
    pub row: Option<u16>,
    pub shape: u8,
    /// Whether this placement declines the plate latch (freehand placement
    /// v0). Latched beside `target` for the same reason `target` is: it is
    /// aimed, so it changes as the crosshair sweeps the cell, and `place_key`
    /// must send the bit that was DRAWN rather than re-derive one from an aim
    /// taken a frame later.
    pub freehand: bool,
    /// The deploy ghost's own latched pair, for the same rule: `deploy_key`
    /// sends the address that was drawn, and the HUD says the reason the
    /// drawing is red. Defaults are the empty address and `Unknown` —
    /// neutral, never red, on a frame nobody computed.
    pub deploy_target: Target,
    pub deploy_verdict: DeployVerdict,
    /// Where in the cell and which way the drawn deployable stands (free
    /// placement), latched beside its target for the same rule.
    pub deploy_pose: sim_core::footprint::Pose,
    /// Quarter turns from the rotate key (`R` with a deployable in hand),
    /// on top of the facing that turns its front toward you. Latched across
    /// placements, like the stair turn.
    pub deploy_turn: u8,
    /// The shape and address drawn last frame off a plain aim point (no
    /// socket snap, no lattice), for [`place::hold_target`]'s hysteresis:
    /// `None` while hidden, so a ghost coming back up starts fresh.
    held: Option<(u8, Target)>,
}

/// `R`/`F` turn a stair preview; on a foundation they raise/lower its height
/// (foundation height v0) — while the building plan is in hand and no
/// panel owns the pointer, wheel up or not. Foundation steps also accept
/// Shift+R/F for height, leaving plain R/F available for their direction.
///
/// **These two keys stepped the STOREY until 2026-09-05**, and only while
/// the wheel was up. The storey is aimed now (`place::Aim::level_for`, the
/// reference's socket rule), which freed them for the one height the aim
/// cannot always express: a first foundation on flat ground has nowhere
/// higher to aim at, and the reference's own players have asked for exactly
/// this key (`reference/BUILDING.md` §7d). The plan owns `R` here rather
/// than reload or repair — `verbs::keys` yields it while `hand.places()`,
/// which is the same modal rule that gives the hammer repair.
///
/// Bounded to the latch's own window: the sim refuses past half a wall and
/// the nudge cannot ask for what the sim will not give.
pub fn height_keys(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    binds: Res<super::binds::Binds>,
    net: NonSend<Net>,
    ui: Option<Res<Ui>>,
    mut ghost: ResMut<Ghost>,
) {
    use super::binds::Action;
    let up = binds.just_pressed(Action::Reload, &keys, &mouse);
    let down = binds.just_pressed(Action::Torch, &keys, &mouse);
    let busy = ui
        .as_ref()
        .map(|u| u.panel.grabs_pointer())
        .unwrap_or(false);
    let core = &net.session.core;
    // A deployable in hand turns its ghost a quarter turn on `R` — the
    // reference's rotate (free placement). `verbs::keys` yields the key to
    // it, as it yields it to the plan's nudge below.
    let held = core.inv[(net.sel as usize).min(core.inv.len().saturating_sub(1))];
    let deploying = crate::ui::hold::click_of(
        &core.catalog,
        &core.research,
        &core.deploy_defs,
        core.deploy_defs_have,
        held,
    ) == crate::ui::hold::Click::Deploy;
    if !busy && deploying && up {
        ghost.deploy_turn = (ghost.deploy_turn + 1) % 4;
        return;
    }
    let holding_plan = crate::ui::hold::held_in_hand(&core.catalog, &core.inv, net.sel).places();
    if busy || !holding_plan {
        return;
    }
    let shape = ui.as_ref().map(|u| SHAPES[u.shape.min(SHAPES.len() - 1)]);
    let step_height = shape == Some(SHAPE_FOUNDATION_STEPS)
        && (keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight));
    if shape.is_some_and(sim_core::circulation::is_riser) && !step_height {
        if up {
            ghost.stair_turn = (ghost.stair_turn + 1) % STAIR_LOCS.len() as u8;
        }
        if down {
            ghost.stair_turn =
                (ghost.stair_turn + STAIR_LOCS.len() as u8 - 1) % STAIR_LOCS.len() as u8;
        }
        return;
    }
    if !matches!(shape, Some(SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION)) && !step_height {
        return;
    }
    if up {
        ghost.nudge = (ghost.nudge + 1).min(sim_core::build::PLATE_RISE_MAX_BANDS as i8);
    }
    if down {
        ghost.nudge = (ghost.nudge - 1).max(-(sim_core::build::PLATE_SINK_MAX_BANDS as i8));
    }
}

/// Park the ghost over the aimed address, or hide it when there is nothing
/// to draw.
// Eight, and each is a distinct source this frame reads: the spawner, the
// ghost's own state, the two asset stores it builds into on first use, the
// seed, the session, the view, and which panel is up.
#[allow(clippy::too_many_arguments)]
pub fn track(
    mut commands: Commands,
    mut ghost: ResMut<Ghost>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    world: Res<WorldId>,
    net: NonSend<Net>,
    look: Res<Look>,
    ui: Option<Res<Ui>>,
    children: Query<&Children>,
) {
    let ghost = &mut *ghost;
    if ghost.mesh.is_none() {
        // Unit cube, half-cell prism and stepped ramp, scaled per part.
        // All carry the standard vertex layout and use the same pipeline,
        // not new specializations — the prewarm trap
        // (`CLAUDE.md`, `RENDER.md` §2) is about pipelines, not meshes.
        ghost.mesh = Some(meshes.add(Cuboid::new(1.0, 1.0, 1.0)));
        ghost.tri_mesh = Some(meshes.add(structures::part_mesh(&structures::Part {
            size: Vec3::ONE,
            offset: Vec3::ZERO,
            x_rot: 0.0,
            kind: structures::PartKind::Tri,
            role: structures::PartRole::Body,
        })));
        ghost.stair_mesh = Some(meshes.add(structures::part_mesh(&structures::Part {
            size: Vec3::ONE,
            kind: structures::PartKind::Stairs,
            ..default()
        })));
        ghost.ok_mat = Some(materials.add(translucent(GHOST_OK)));
        ghost.no_mat = Some(materials.add(translucent(GHOST_NO)));
    }

    // The wheel decides what is being placed. With it down there is no
    // pending placement and therefore nothing to aim.
    let Some(ui) = ui else {
        hide(&mut commands, ghost);
        return;
    };
    // **Shown while the PLAN is held, wheel open or not.** It used to be
    // shown only while the wheel was open, which paired with a right-click
    // place to make building a sequence of menus: hold the wheel, click
    // through it, release, repeat. The reference keeps the ghost up for as
    // long as the plan is out and places with repeated left clicks, and the
    // ghost is what makes that flow legible.
    //
    // The inventory and crafting pages still hide it: they own the pointer,
    // and a preview of a placement you cannot make is noise.
    let core = &net.session.core;
    let hand = crate::ui::hold::held_in_hand(&core.catalog, &core.inv, net.sel);
    if !hand.shows_ghost()
        || matches!(
            ui.panel,
            super::panels::Panel::Inventory | super::panels::Panel::Craft
        )
    {
        hide(&mut commands, ghost);
        return;
    }

    let shape = SHAPES[ui.shape.min(SHAPES.len() - 1)];
    let material = PLACE_MATERIAL;
    let Some(row) = row_for(&core.piece_defs, shape, material) else {
        // The content has no piece for this pair — the wheel already draws
        // that segment dead, and a ghost would contradict it.
        hide(&mut commands, ghost);
        return;
    };

    let [x, y, z] = core.predict.render_position();
    let aim = aim_point(
        world.seed,
        &world.haven,
        core,
        &look,
        [x, y, z],
        place::AIM_STEP_M,
    );
    // The storey is what the ray met (aimed level v0): the wall's face means
    // the storey above it, a floor's edge its own, bare ground the first.
    let level = aim.level_for(shape);
    let stair_loc = STAIR_LOCS[ghost.stair_turn as usize % STAIR_LOCS.len()];
    // The address a plain aim point resolves to. A wall only reaches for a
    // diagonal a triangle stands under: across a square it takes the
    // nearest straight edge instead.
    let resolve = |p: (f32, f32)| {
        let mut t = place::target_at(p.0, p.1, shape, level);
        if !place::diag_borne(core.pieces.entries(), t) {
            t = place::target_at_straight(p.0, p.1, shape, level);
        }
        if sim_core::circulation::is_riser(shape) {
            t.loc = stair_loc;
        }
        t
    };
    // A wall continuing a run beside the one aimed at (`Aim::beside`) is a
    // socket snap, not an aim point, and takes no hysteresis.
    let snapped = structures::is_edge_shape(shape) && aim.beside.is_some();
    let target = if snapped {
        let mut t = aim.target_for(shape);
        if !place::diag_borne(core.pieces.entries(), t) {
            t = place::target_at_straight(aim.at.0, aim.at.1, shape, level);
        }
        t
    } else {
        let held = ghost.held.filter(|h| h.0 == shape).map(|h| h.1);
        place::hold_target(aim.at, resolve(aim.at), held, resolve)
    };
    ghost.held = (!snapped).then_some((shape, target));
    let site = Site {
        seed: world.seed,
        haven: &world.haven,
        at: (x, z),
        store: core.pieces.store(),
        content: &core.piece_defs,
        inv: &core.inv,
    };
    // Does this aim decline the latch (freehand placement v0)? Off the
    // sub-cell remainder `target_at` discards, so the answer moves with the
    // crosshair inside one cell and the ghost's own height is the preview of
    // it — there is no key and no mode.
    let freehand = place::freehand_from_aim(&site, target, aim.at);
    // What band the placement asks for (foundation height v0): the aimed
    // ground's band plus the `R`/`F` nudge. Heard by the sim only where
    // nothing else decides the plate; sent always, because the client cannot
    // know which case the server is in.
    let mut want = place::plate_request(&site, target, aim.at, ghost.nudge);
    let checked = place::check(target, row, &site, freehand, want);
    let mut placement = checked.ok();
    let mut verdict = match checked {
        Ok(_) => Verdict::Ok,
        Err(no) => no,
    };
    // A piece may not be built through a deployable standing where it would
    // go (free placement) — the sim's own question, asked of the mirror.
    if verdict.ok()
        && sim_core::deploy::piece_crosses_deploys(
            core.pieces.cols(),
            core.deploys.entries(),
            &core.deploy_defs,
            shape,
            target.cx,
            target.cz,
            target.level,
            target.loc,
        )
    {
        verdict = Verdict::No("spot taken");
        placement = None;
    }
    // A piece this client just placed is drawn before the mirror holds it
    // (`ClientCore::predict_place`), and its spot is as taken as one that is.
    if verdict.ok()
        && core.pending_pieces().iter().any(|p| {
            (p.cx, p.cz, p.level, p.loc) == (target.cx, target.cz, target.level, target.loc)
        })
    {
        verdict = Verdict::No("spot taken");
        placement = None;
    }
    // The floor this placement would take (build plate v1) — the sim's own
    // rule, so the preview stands where the piece will and a stilt is visible
    // before the key is pressed rather than after.
    let mut plate = place::ghost_plate(&site, target, shape, freehand, want);
    // The same base point and quarter-turn `structures::spawn_piece` gives
    // the real thing, from the same function, so the ghost and the piece it
    // becomes are the same object in the same pose.
    let mut transform = base_transform(
        world.seed,
        &world.haven,
        (target.cx, target.cz, target.level, target.loc),
        plate,
    );
    // Where the footing is measured, and which drawn location the parts
    // take (`structures::parts_for`).
    let mut foot_cell = (target.cx, target.cz);
    // A foundation on a lattice is sized off its own footprint.
    let mut posed_foot: Option<(usize, f32)> = None;
    let mut part_loc = target.loc;
    // A triangle, or a wall on a triangle's side, goes on a building's
    // lattice (freeform W2): drawn in that building's frame and judged by
    // the sim's own rules for the site it names.
    ghost.lattice = None;
    if let Some(l) = place::lattice_aim(
        core.pieces.store(),
        shape,
        level,
        aim.at,
        target,
        ghost.stair_turn,
        crate::look::yaw_u16(look.yaw),
    ) {
        // A free foundation's middle is on the aim, and `free_site` reads
        // its band off the ground there: it asks for the nudge alone, where
        // the grid's request is measured from the aimed cell's ground.
        if matches!(l, place::LatticeAim::Free { .. }) {
            want = (ghost.nudge as i32).clamp(
                -sim_core::build::PLATE_SINK_MAX_BANDS,
                sim_core::build::PLATE_RISE_MAX_BANDS,
            ) as i8;
        }
        let drawn = place::lattice_site(&site, l, level, want)
            .ok()
            .and_then(|s| {
                s.frame(core.pieces.store())
                    .copied()
                    .map(|f| (f, s.addr.sock))
            });
        let Some((frame, sock)) = drawn else {
            hide(&mut commands, ghost);
            return;
        };
        match place::check_lattice(&site, row, l, level, want) {
            // Nor through a deployable, as on the grid.
            Ok((at_site, _))
                if sim_core::deploy::site_crosses_deploys(
                    core.pieces.store(),
                    core.deploys.entries(),
                    &core.deploy_defs,
                    shape,
                    &at_site,
                ) =>
            {
                verdict = Verdict::No("spot taken");
                placement = None;
            }
            Ok((_, at)) => {
                verdict = Verdict::Ok;
                placement = Some(at);
            }
            Err(no) => {
                verdict = no;
                placement = None;
            }
        }
        transform = structures::posed_transform(&frame, &sock, level);
        posed_foot = Some(structures::posed_footing(
            world.seed,
            &world.haven,
            &frame,
            &sock,
        ));
        foot_cell = sim_core::build::anchor_cell(&frame, &sock);
        let ground =
            sim_core::build::terrain_band(world.seed, &world.haven, foot_cell.0, foot_cell.1);
        plate = (frame.band - ground).clamp(i8::MIN as i32, i8::MAX as i32) as i8;
        part_loc = if structures::is_edge_shape(shape) {
            sim_core::build::LOC_EDGE_XLO
        } else {
            sim_core::build::LOC_PLANE
        };
        ghost.lattice = Some(l);
    }
    ghost.target = target;
    ghost.verdict = verdict;
    ghost.placement = placement;
    ghost.row = Some(row);
    ghost.shape = shape;
    ghost.freehand = freehand;
    ghost.level = level;
    ghost.want = want;
    ghost.plate = plate;

    let mat = if verdict.ok() {
        ghost.ok_mat.clone()
    } else {
        ghost.no_mat.clone()
    }
    .expect("built above");

    let root = match ghost.entity {
        Some(e) => {
            commands.entity(e).insert((transform, Visibility::Visible));
            e
        }
        None => {
            let e = commands
                .spawn((super::WorldEntity, transform, Visibility::Visible))
                .id();
            ghost.entity = Some(e);
            e
        }
    };

    // Rebuild the children only when the shape changes — or the aim moves a
    // wall onto or off a diagonal, which is its own part set. `despawn_related`
    // drops the previous set; a shape that keeps its part count would still
    // be rebuilt, which is fine because the trigger is a wheel turn.
    // A foundation's one part is per-ADDRESS, not per shape: the skirt depth
    // follows the terrain under the aimed cell (`structures::foundation_part`
    // — the same emit the standing piece draws, so the preview promises
    // exactly the object the click buys).
    let footing = matches!(shape, SHAPE_FOUNDATION | SHAPE_TRI_FOUNDATION).then(|| {
        let tri = shape == SHAPE_TRI_FOUNDATION;
        match posed_foot {
            Some((_, depth)) => structures::footing_part(depth, tri),
            None => structures::foundation_part(
                world.seed,
                &world.haven,
                foot_cell.0,
                foot_cell.1,
                tri,
                plate,
            ),
        }
    });
    let diagonal = matches!(
        shape,
        sim_core::build::SHAPE_WALL
            | sim_core::build::SHAPE_HALF_WALL
            | sim_core::build::SHAPE_LOW_WALL
    ) && matches!(
        part_loc,
        sim_core::build::LOC_DIAG_A | sim_core::build::LOC_DIAG_B
    );

    if ghost.built != Some((shape, diagonal)) {
        ghost.built = Some((shape, diagonal));
        commands.entity(root).despawn_related::<Children>();
        ghost.apron_entity = None;
        let mesh = ghost.mesh.clone().expect("built above");
        let tri = ghost.tri_mesh.clone().expect("built above");
        let stairs = ghost.stair_mesh.clone().expect("built above");
        // The shared table (`structures::parts_for`): one unit mesh — the
        // cube, prism or stepped ramp — scaled per part, where the
        // piece will use a real-size mesh. Same sizes, same offsets, same
        // pitch, one emit site. The ghost draws BOTH corner posts of an edge
        // piece where the standing piece draws the ones it owns: a preview
        // over an existing post is translucent, and a preview missing one
        // would promise a bare corner. The foundations' parts are the
        // per-address footing computed above instead of the table's
        // fixed-thickness fallback arm.
        let (mut parts, n) = structures::parts_for(shape, part_loc);
        if let Some(part) = footing {
            parts[0] = part;
        }
        commands.entity(root).with_children(|c| {
            for part in &parts[..n] {
                let unit = match part.kind {
                    structures::PartKind::Box => mesh.clone(),
                    structures::PartKind::Tri => tri.clone(),
                    structures::PartKind::Stairs => stairs.clone(),
                    structures::PartKind::Circulation(_) | structures::PartKind::TriFrame => {
                        meshes.add(structures::part_mesh(part))
                    }
                };
                c.spawn((
                    Mesh3d(unit),
                    MeshMaterial3d(mat.clone()),
                    // **The header has always claimed "no shadow" and the code
                    // never said so.** A translucent mesh still casts one in
                    // Bevy unless this component is present, so the ghost was
                    // laying a hard shadow on the ground it hovers over —
                    // exactly the "darkens the ground" the comment promised it
                    // would not do. A comment is not an implementation.
                    NotShadowCaster,
                    part.transform().with_scale(part.size),
                ));
            }
        });
    } else {
        // Same shape, so the verdict colour can have moved — and for a
        // foundation, the footing's depth with the aimed cell.
        //
        // Iterated in place rather than collected into a `Vec`: the collect
        // was a heap allocation on every frame the build plan is held, which
        // is the client's one stated hot-path rule (`CLAUDE.md` traps). The
        // borrow it was dodging is `children` against `commands`, and those
        // are two different system parameters — nothing needed dodging.
        if let Ok(kids) = children.get(root) {
            for k in kids.iter() {
                commands.entity(k).insert(MeshMaterial3d(mat.clone()));
                if let Some(part) = footing {
                    commands
                        .entity(k)
                        .insert(part.transform().with_scale(part.size));
                }
            }
        }
    }
    let foot_drop = sim_core::collide::edge_foot_drop(
        world.seed,
        &world.haven,
        core.pieces.cols(),
        target.cx,
        target.cz,
        target.level,
        target.loc,
        plate,
    );
    // Off the grid the column index knows nothing under the edge.
    let foot_drop = if ghost.lattice.is_some() {
        0.0
    } else {
        foot_drop
    };
    let apron = if structures::is_edge_shape(shape)
        && matches!(
            part_loc,
            sim_core::build::LOC_EDGE_XLO | sim_core::build::LOC_EDGE_ZLO
        ) {
        structures::edge_apron_transform(level, foot_drop)
    } else {
        None
    };
    if let Some(transform) = apron {
        let mesh = ghost
            .apron_mesh
            .get_or_insert_with(|| {
                let (parts, n) = structures::apron_parts(structures::PostOwn::BOTH);
                meshes.add(structures::parts_mesh(&parts[..n]))
            })
            .clone();
        if let Some(e) = ghost.apron_entity {
            commands
                .entity(e)
                .insert((transform, MeshMaterial3d(mat), Visibility::Visible));
        } else {
            let e = commands
                .spawn((
                    Mesh3d(mesh),
                    MeshMaterial3d(mat),
                    NotShadowCaster,
                    transform,
                    Visibility::Visible,
                    ChildOf(root),
                ))
                .id();
            ghost.apron_entity = Some(e);
        }
    } else if let Some(e) = ghost.apron_entity {
        commands.entity(e).insert(Visibility::Hidden);
    }
}

/// **Left**-click places what the ghost is showing, while the plan is held.
///
/// Two things about this were backwards until 2026-08-07, and both were
/// checked against the reference before moving:
///
/// - it was **right**-click, which is the reference's *menu* button, not its
///   place button. Its building guides are unambiguous: hold right for the
///   radial, left click to place.
/// - it only fired **while the wheel was open**, so placing meant holding
///   the wheel open and clicking through it. The reference closes the wheel,
///   keeps the ghost, and places with repeated left clicks — which is what
///   makes building a base a flow rather than a sequence of menus.
///
/// Left click is free to mean this because the building plan has no attack.
///
/// It acts on the ghost's own latched target rather than re-aiming, so what
/// was drawn is what is sent.
pub fn place_key(
    mouse: Res<ButtonInput<MouseButton>>,
    ghost: Res<Ghost>,
    mut net: NonSendMut<Net>,
    mut toast: ResMut<Toast>,
    ui: Option<Res<Ui>>,
) {
    // Not while any panel owns the pointer: a left click on the wheel is a
    // wedge being chosen, and a left click in the inventory is a drag.
    let busy = ui
        .map(|u| u.panel != super::panels::Panel::None)
        .unwrap_or(false);
    let holding_plan =
        crate::ui::hold::held_in_hand(&net.session.core.catalog, &net.session.core.inv, net.sel)
            .places();
    // Down, the hands are gone: `verbs::keys` says so, and a place sent
    // from here would be dropped by the sim without a word.
    if busy || !holding_plan || net.session.core.wounded || !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let Some(row) = ghost.row else {
        return;
    };
    // The verdict is the sim's own `check_place` on this client's mirror, so
    // a red ghost is a placement the server would refuse: say why and send
    // nothing. The one rule it cannot see (a hearth's claim) answers green,
    // so the server still has the last word there.
    if let Verdict::No(why) = ghost.verdict {
        if !why.is_empty() {
            toast.warn(why);
        }
        return;
    }
    let t = ghost.target;
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    // A lattice placement (freeform W2) is sent as itself and drawn when
    // its broadcast lands: a pending piece is filed by its grid address.
    if let Some(l) = ghost.lattice {
        let sent = match l {
            place::LatticeAim::At { bld, sock } => {
                protocol::encode_action_place_at(row, bld, ghost.level, &sock, &mut buf)
            }
            place::LatticeAim::Free {
                x_cm,
                z_cm,
                yaw,
                tri,
            } => {
                protocol::encode_action_place_free(row, x_cm, z_cm, yaw, tri, ghost.want, &mut buf)
            }
        };
        match sent {
            Ok(len) => {
                if let Err(e) = net.session.send_action(&buf[..len]) {
                    toast.warn(e.to_string());
                }
            }
            Err(e) => toast.warn(format!("that placement would not encode ({e:?})")),
        }
        return;
    }
    match protocol::encode_action_place(
        row,
        t.cx,
        t.cz,
        t.level,
        t.loc,
        ghost.freehand,
        ghost.want,
        &mut buf,
    ) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            // Drawn now, not a round trip from now: the verdict was the
            // sim's own check, so this is the piece the broadcast will name.
            Ok(()) => {
                if let Some(at) = ghost.placement {
                    let hp = net
                        .session
                        .core
                        .piece_defs
                        .pieces
                        .get(row as usize)
                        .map_or(0, |d| d.hp);
                    net.session.core.predict_place(sim_core::build::PieceRec {
                        cx: t.cx,
                        cz: t.cz,
                        level: t.level,
                        loc: t.loc,
                        row: row as u8,
                        facing: at.facing,
                        hp,
                        uh: 0,
                        dmg: 0,
                        plate: at.plate,
                        ..Default::default()
                    });
                }
            }
            Err(e) => toast.warn(e.to_string()),
        },
        Err(e) => toast.warn(format!("that placement would not encode ({e:?})")),
    }
}

/// Park a translucent preview over where the held deployable would land —
/// and say WHETHER, where that is honestly computable (`NOW.md` §0u item 2).
///
/// **The deploy path had no ghost at all, and `deploy_key`'s own header says
/// why that matters**: "the client does not try to guess which, because
/// guessing wrong costs the player the item." A build placement the sim
/// refuses costs a click; a deployable placed at the wrong address costs the
/// box. The build ghost has existed since `NOW.md` §0w item 1 and this half
/// was never built, so the riskier of the two verbs was the blind one.
///
/// **The colour split, and the honesty rule behind it.** The verdict is
/// [`place::deploy_verdict`] — the sim's own predicates run on the client's
/// own mirror, never a copy of them (its doc states which `REFUSE_D_*`
/// reasons are mirrored and which the mirror genuinely cannot hold: the
/// hearth claim needs crew lists the wire never carries, the caps are the
/// server's store lengths). A mirrored NO draws [`GHOST_NO`] with the
/// refusal's own sentence on the HUD line; everything else stays the neutral
/// [`GHOST_DEPLOY`], because "nothing visible refuses it" may never wear the
/// ready blue — that would promise a claim check nobody can run, the exact
/// mirror of the module header's forbidden direction.
///
/// **A door previews in its edge** (`NOW.md` §0u item 3): a doorway-class
/// deployable aims an edge address (`place::deploy_target`) and the box is
/// posed by `structures::deploy_transform` — the one emit site the standing
/// deployable uses — so the preview stands exactly where the placed door
/// will, in the doorway rather than on the cell body.
// Nine, and each is a distinct source this frame reads — the same shape and
// the same justification `track` above carries.
#[allow(clippy::too_many_arguments)]
pub fn deploy_track(
    mut commands: Commands,
    mut ghost: ResMut<Ghost>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    world: Res<WorldId>,
    net: NonSend<Net>,
    look: Res<Look>,
    ui: Option<Res<Ui>>,
    chat: Option<Res<super::chat::Chat>>,
    ring: Res<structures::StructRing>,
) {
    let ghost = &mut *ghost;
    if ghost.deploy_mat.is_none() {
        ghost.deploy_mat = Some(materials.add(translucent(GHOST_DEPLOY)));
        if ghost.mesh.is_none() {
            ghost.mesh = Some(meshes.add(Cuboid::new(1.0, 1.0, 1.0)));
        }
        // The red is shared with the build ghost, but either system can be
        // the first to need it (a player can hold a box before ever holding
        // the plan), so both build it on first use.
        if ghost.no_mat.is_none() {
            ghost.no_mat = Some(materials.add(translucent(GHOST_NO)));
        }
    }
    let busy = ui
        .map(|u| u.panel != super::panels::Panel::None)
        .unwrap_or(false)
        || chat.map(|c| c.open()).unwrap_or(false);
    if busy {
        hide_deploy(&mut commands, ghost);
        return;
    }
    let core = &net.session.core;
    let held = core.inv[(net.sel as usize).min(core.inv.len() - 1)];
    let Some(row) =
        crate::ui::structure::row_for_item(&core.deploy_defs, core.deploy_defs_have, held)
    else {
        // Not holding a deployable — the same silence `deploy_key` keeps.
        hide_deploy(&mut commands, ghost);
        return;
    };
    // `row_for_item` returns a u8 row; the def table is a slice. Bounded
    // rather than trusted: `deploy_defs` is drip-fed on join (`RENDER.md` §8),
    // so a row can name a def that has not arrived yet.
    let Some(def) = core.deploy_defs.defs.get(row as usize) else {
        hide_deploy(&mut commands, ghost);
        return;
    };
    let arch = def.arch as usize;
    let size = super::structures::deploy_size(arch);
    let insert = match arch as u8 {
        sim_core::deploy::ARCH_WINDOW_BARS => Some(0),
        sim_core::deploy::ARCH_GARAGE_DOOR => Some(1),
        sim_core::deploy::ARCH_WINDOW_GLASS => Some(2),
        sim_core::deploy::ARCH_WINDOW_SHUTTER => Some(3),
        sim_core::deploy::ARCH_DOUBLE_DOOR => Some(4),
        _ => None,
    };
    let mesh = if let Some(i) = insert {
        ghost.insert_mesh[i]
            .get_or_insert_with(|| meshes.add(structures::insert_mesh(arch as u8)))
            .clone()
    } else {
        ghost.mesh.clone().expect("built above")
    };

    let [x, y, z] = core.predict.render_position();
    let body = matches!(
        def.placement,
        sim_core::deploy::PLACE_GROUND
            | sim_core::deploy::PLACE_FOUNDATION
            | sim_core::deploy::PLACE_ANY
    );
    let site = DeploySite {
        seed: world.seed,
        haven: &world.haven,
        cols: core.pieces.cols(),
        at: (x, z),
        pieces: core.pieces.entries(),
        piece_defs: &core.piece_defs,
        piece_have: core.piece_defs_have,
        deploys: core.deploys.entries(),
        deploy_defs: &core.deploy_defs,
        deploy_have: core.deploy_defs_have,
        inv: &core.inv,
    };
    let (t, pose, transform, mesh) = if body {
        // Free placement: wherever the crosshair lands, on whatever storey
        // it met, facing the player and turned by `R` — and drawn by the
        // same function the placed deployable will be drawn by, with its
        // own model, so the preview IS the thing.
        let aim = aim_point(
            world.seed,
            &world.haven,
            core,
            &look,
            [x, y, z],
            place::DEPLOY_AIM_STEP_M,
        );
        let Some((t, pose)) = place::body_aim(&aim, (x, z), ghost.deploy_turn) else {
            hide_deploy(&mut commands, ghost);
            return;
        };
        let pose = if def.arch == sim_core::deploy::ARCH_LADDER {
            place::square_ladder(&site, t, pose, ghost.deploy_turn)
        } else {
            pose
        };
        let (t, pose) = place::body_slide(&site, def.placement, def.arch, t, pose);
        let probe = sim_core::deploy::DeployRec {
            cx: t.cx,
            cz: t.cz,
            level: t.level,
            loc: t.loc,
            pose,
            row,
            ..Default::default()
        };
        let model = ring.deploy_mesh(arch as u8);
        let transform = match model {
            Some(_) => structures::body_transform(
                world.seed,
                &world.haven,
                core.pieces.cols(),
                &probe,
                arch as u8,
            ),
            // No model yet: the unit cube, scaled to the deployable's box.
            None => structures::body_feet(
                world.seed,
                &world.haven,
                core.pieces.cols(),
                &probe,
                arch as u8,
            )
            .mul_transform(Transform::from_xyz(0.0, size.y * 0.5, 0.0).with_scale(size)),
        };
        (t, pose, transform, model.unwrap_or(mesh))
    } else {
        let aim = aim_point(
            world.seed,
            &world.haven,
            core,
            &look,
            [x, y, z],
            place::AIM_STEP_M,
        );
        // A lock goes on the box or hearth the crosshair is on — the
        // hammer's own pick (`structure::seen_deploy`) — before the floor
        // point a ray past a free-placed box lands on.
        let seen = if arch as u8 == sim_core::deploy::ARCH_LOCK {
            let (fx, fz) = sim_core::yaw_dir(yaw_u16(look.yaw));
            let (ch, sv) = sim_core::pitch_dir(pitch_u8(look.pitch));
            let eye_y = y + if core.crouched() {
                CROUCH_EYE_M
            } else {
                EYE_HEIGHT
            };
            let span = |rec: &sim_core::deploy::DeployRec, a: u8| {
                super::verbs::body_span(Some(&world), core, rec, a)
            };
            crate::ui::structure::seen_deploy(
                world.seed,
                &world.haven,
                core.pieces.cols(),
                (x, z),
                &crate::ui::interact::Sight {
                    eye: [x, eye_y, z],
                    dir: [fx * ch, sv, fz * ch],
                    span: &span,
                    reach: None,
                    lying: None,
                },
                core.deploys.entries(),
                &core.deploy_defs,
                core.deploy_defs_have,
            )
            .filter(|s| sim_core::deploy::lockable(core.deploy_defs.defs[s.row as usize].arch))
        } else {
            None
        };
        // A doorway-class deployable resolves an edge at the storey the aim
        // met — a door aimed at its doorway's frame lands in that doorway,
        // whatever storey it is on (aimed level v0); a lock finds the door
        // or the box it bolts to.
        let t = match seen {
            Some(s) => Target {
                cx: s.cx,
                cz: s.cz,
                level: s.level,
                loc: s.loc,
            },
            None => place::deploy_target_on(
                &aim,
                def.placement,
                core.deploys.entries(),
                &core.deploy_defs,
                core.deploy_defs_have,
            ),
        };
        // A doorway on a triangle's side, or a door hung in one (freeform
        // W4), when it is nearer the aim than the grid's.
        let t = if seen.is_none() {
            place::posed_insert_target(
                core.pieces.store(),
                &site,
                def.placement,
                aim.at,
                t.level,
                t,
            )
            .unwrap_or(t)
        } else {
            t
        };
        // A lock on a free-placed box or hearth is drawn on its front, half
        // way up, where it stands — not at its cell's centre.
        let host = if arch as u8 == sim_core::deploy::ARCH_LOCK
            && !sim_core::deploy::is_edge_loc(t.loc)
        {
            core.deploys
                .entries()
                .iter()
                .find(|r| (r.cx, r.cz, r.level, r.loc) == (t.cx, t.cz, t.level, t.loc))
                .filter(|r| (r.row as u16) < core.deploy_defs_have.min(core.deploy_defs.def_count))
        } else {
            None
        };
        let transform = match host {
            Some(h) => {
                let ha = core.deploy_defs.defs[h.row as usize].arch;
                let hs = structures::deploy_size(ha as usize);
                structures::body_feet(world.seed, &world.haven, core.pieces.cols(), h, ha)
                    .mul_transform(
                        Transform::from_xyz(0.0, hs.y * 0.5, (hs.z + size.z) * 0.5)
                            .with_scale(size),
                    )
            }
            // The one pose site (`structures::deploy_transform`, closed):
            // the ghost and the deployable it becomes are the same box in
            // the same place — for a door, in the doorway's edge.
            None => deploy_transform(
                world.seed,
                &world.haven,
                core.pieces.cols(),
                (t.cx, t.cz, t.level, t.loc),
                arch as u8,
                false,
                core.pieces.cols().plate(t.cx, t.cz).unwrap_or(0),
            )
            .with_scale(if insert.is_some() { Vec3::ONE } else { size }),
        };
        (t, sim_core::footprint::Pose::CENTRE, transform, mesh)
    };
    let verdict = place::deploy_verdict(t, pose, row, &site);
    ghost.deploy_target = t;
    ghost.deploy_pose = pose;
    ghost.deploy_verdict = verdict;

    let mat = if verdict.refused() {
        ghost.no_mat.clone()
    } else {
        ghost.deploy_mat.clone()
    }
    .expect("built above");

    match ghost.deploy_entity {
        Some(e) => {
            commands.entity(e).insert((
                transform,
                Mesh3d(mesh.clone()),
                MeshMaterial3d(mat),
                Visibility::Visible,
            ));
        }
        None => {
            let e = commands
                .spawn((
                    super::WorldEntity,
                    Mesh3d(mesh),
                    MeshMaterial3d(mat),
                    NotShadowCaster,
                    transform,
                ))
                .id();
            ghost.deploy_entity = Some(e);
        }
    }
}

fn hide_deploy(commands: &mut Commands, ghost: &mut Ghost) {
    if let Some(e) = ghost.deploy_entity {
        commands.entity(e).insert(Visibility::Hidden);
    }
    // A hidden ghost has no verdict: the HUD line must not keep saying a
    // reason about an aim that is no longer drawn.
    ghost.deploy_verdict = DeployVerdict::Unknown;
}

/// **Left** click places the held deployable — the reference's binding and
/// the building plan's (`place_key`), so every placement in the game is one
/// button. Right click still places too: it was this verb's only button
/// until the belt went click-modal (`ui::hold::Click`), and taking it away
/// would strand the players who learned it. Neither can swing any more
/// (`input::gather`), so a box in hand is never swung at a tree.
///
/// Without this a box, a bag and a furnace cannot be put down at all — which
/// keeps the container panel and respawn-on-bag unreachable however well they
/// are drawn. `DeployDef::item` is the item placement consumes, so the held
/// hotbar slot IS the choice and no second wheel is owed; the reference does
/// it exactly this way.
///
/// It acts on the ghost's own latched target rather than re-aiming —
/// `place_key`'s rule, "what was drawn is what is sent" — which is what lets
/// a door be sent at the doorway EDGE its preview stands in
/// (`place::deploy_target`; `deploy_track` runs earlier in the same chain
/// under the same guards, so the latch is this frame's). The local verdict
/// stays advisory exactly as the build one is: a red ghost still sends, and
/// the sentence rides the toast so the press teaches the rule.
pub fn deploy_key(
    mouse: Res<ButtonInput<MouseButton>>,
    net: NonSend<Net>,
    ghost: Res<Ghost>,
    mut toast: ResMut<Toast>,
    ui: Option<Res<Ui>>,
    chat: Option<Res<super::chat::Chat>>,
) {
    let busy = ui
        .map(|u| u.panel != super::panels::Panel::None)
        .unwrap_or(false)
        || chat.map(|c| c.open()).unwrap_or(false);
    let pressed = mouse.just_pressed(MouseButton::Left) || mouse.just_pressed(MouseButton::Right);
    if busy || !pressed || net.session.core.wounded {
        return;
    }
    let core = &net.session.core;
    let held = core.inv[(net.sel as usize).min(core.inv.len() - 1)];
    let Some(row) =
        crate::ui::structure::row_for_item(&core.deploy_defs, core.deploy_defs_have, held)
    else {
        return; // not holding a deployable; nothing to say about it
    };
    let t = ghost.deploy_target;
    let mut buf = [0u8; protocol::MAX_STREAM_MSG_BYTES];
    match protocol::encode_action_deploy(
        row as u16,
        t.cx,
        t.cz,
        t.level,
        t.loc,
        ghost.deploy_pose,
        &mut buf,
    ) {
        Ok(len) => match net.session.send_action(&buf[..len]) {
            Ok(()) => {
                if let DeployVerdict::No(why) = ghost.deploy_verdict {
                    if !why.is_empty() {
                        toast.warn(why);
                    }
                }
            }
            Err(e) => toast.warn(e.to_string()),
        },
        Err(e) => toast.warn(format!("that deployable would not encode ({e:?})")),
    }
}

/// Drop the ghost when the world goes.
pub fn forget(mut ghost: ResMut<Ghost>) {
    *ghost = Ghost::default();
}

fn hide(commands: &mut Commands, ghost: &mut Ghost) {
    if let Some(e) = ghost.entity {
        commands.entity(e).insert(Visibility::Hidden);
    }
    ghost.held = None;
}

fn translucent(base_color: Color) -> StandardMaterial {
    StandardMaterial {
        base_color,
        alpha_mode: AlphaMode::Blend,
        // Unlit: a ghost that took the sun would read as a real piece in
        // some orientations and as a stain in others, and it is a readout
        // rather than a thing in the world.
        unlit: true,
        // No shadow and no depth write, so it never darkens the ground it is
        // hovering over or occludes the piece it would replace.
        double_sided: true,
        cull_mode: None,
        ..default()
    }
}
