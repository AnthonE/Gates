//! The native client's render path (`RENDER.md`). Compiled only under the
//! `render` feature.
//!
//! **Bevy draws; it does not decide.** Every position in here comes from one
//! of two places and there is no third: `ClientCore` (the predictor for the
//! local body, the interpolator for everyone else) or a pure `sim_core`
//! function of the seed. Nothing in this module writes gameplay state, and
//! the only thing it sends back into the sim is `ClientCore::set_input`.
//!
//! What that buys is the reason the pivot is cheap: the browser client
//! reached `terrain::height`, `splat`, `scatter` and `clutter_fill` through a
//! wasm bridge, a worker and a set of typed-array views, and every one of
//! those is a plain function call from here. The world is not ported. It is
//! the same code, called directly.

use bevy::prelude::*;
use sim_core::terrain::{self, Haven, ScatterTable};

use crate::Session;

// The browser's asset reader: Bevy's, retrying a broken download instead of
// panicking on it. The policy is pure and on every target; the reader is wasm.
pub mod asset_fetch;
// The Bevy half of the client's audio. The MODEL is `crate::sound`, which is
// pure and not feature-gated for the same reason `ui` is not: a mixer testable
// only by a windowed run with a sound card is a mixer with no gate.
pub mod audio;
// The native output: the engine inside cpal's device callback, and the flush
// that moves each frame's commands across to it. A page reaches the same
// renderer through an `AudioWorklet`, so nothing here is for wasm32.
#[cfg(not(target_arch = "wasm32"))]
pub mod audio_out;
// The native score: a decoder thread streaming whole tracks into a ring that
// `audio_out`'s callback mixes beside the engine. The page has its own.
#[cfg(not(target_arch = "wasm32"))]
pub mod music_out;
// The browser's output: the same renderer inside an `AudioWorklet`, and the
// flush that posts each frame's commands to it. `audio_out`'s twin, in the
// same shape and with the same refusal policy.
#[cfg(target_arch = "wasm32")]
pub mod audio_web;
pub mod bodies;
pub mod casino;
// Your own body, in the sun's shadow map and no camera.
pub mod own_shadow;
// The Verdigris as drawn: this wipe's outbreaks and the spread at the arc's
// tick, read once a frame for the ground, the weather and the map.
pub mod blight;
// Rebindable keys: the action table, the defaults, and the settings file's
// `bind.*` lines.
pub mod binds;
// The boot splash. The window is the first thing a double-click gets now, and
// the launcher handshake and connect happen behind it as states rather than
// before it as preconditions.
// **Desktop only.** This module reaches a local elo launcher over a unix
// socket / fetches over a blocking one / owns a tokio runtime — none of
// which a page has. In a browser the PAGE is the menu: it owns the shard
// address, the wallet and the join, and hands the Bevy app a live
// `Session`. See `render/screen.rs` for the half both targets keep.
#[cfg(not(target_arch = "wasm32"))]
pub mod boot;
pub mod boulders;
pub mod capture;
pub mod carrier;
pub mod cliff_skin;
pub mod cliffs;
// The cloud deck's shadows on the land. Native only — the browser's ground
// has no texture to spare for the deck's field (`cloud_shadow.rs`).
#[cfg(not(target_arch = "wasm32"))]
pub mod cloud_shadow;
pub mod deck;
// The trailer camera: a recorded session through a scripted lens, encoded as
// it renders — into `ffmpeg` on the desktop, into the page's encoder in a tab
// (a player's clip, `crate::clip`).
pub mod film;
pub mod icons;
// Chat. Not registered on a capture run, like the panels: a gate whose
// frames depend on whether a composer is open is not a gate.
pub mod chat;
// Proximity voice: the talk key, the microphone, each talker's lane.
pub mod clutter;
pub mod collider_debug;
pub mod voice;
// The hemisphere sky fill. `rig.rs` owns the light; this owns the arithmetic
// of what a sky-facing face and a ground-facing face each receive, because
// Bevy's `AmbientLight` cannot tell them apart and `ART.md` §4 requires that
// it can.
pub mod far_trees;
pub mod fill;
// Wind, trails, the distance fade and translucency for everything green —
// one material shared by grass, bushes and the near trees.
pub mod foliage;
// This frame's own-facts, drained from the core ONCE. Every `pop_*` call in
// the client lives in there — see its header for the merge that made that a
// rule rather than a preference.
/// THE GATE's ruin, alive: hanging fragments, arcs, motes, beacons.
pub mod crown;
pub mod feed;
pub mod fx;
pub mod gate_fx;
pub mod guards;
pub mod guise;
pub mod keepers;
// The death screen. Dying used to end the session: `dead` was set and read
// by nothing, and `ACT_RESPAWN` had no key.
/// Contacts (Rust's): the players met, their mugshots, friendly or enemy.
pub mod contacts;
pub mod death;
/// Authored depot geometry read directly from the authoritative sim kit.
pub mod depot;
#[cfg(not(target_arch = "wasm32"))]
pub mod dms;
pub mod dwellers;
pub mod faces;
/// Elo Pros friends: read when looked at, marked on nametags and chat.
pub mod friends;
/// Painted skins (wire v110): fetched by hash, drawn on their canvas.
pub mod paint;
/// A player's profile card, read when a name is clicked.
pub mod profile;
pub mod team;
// The involuntary disconnect. The shard hanging up mid-play used to leave
// the client in a dead world; `pause::Disconnect` is the verb the PLAYER
// takes, and this is the state for when the shard takes it.
pub mod disconnected;
// The one place a `reflectance` is decided. Every material in the client was
// authored 8-70x under physical because Bevy's `reflectance` is a remap
// (`F0 = 0.16 * r^2`) and not a 0..1 slider.
pub mod fresnel;
// The build ghost: the cell being aimed at, and the click that commits it.
/// Farming v2's planting ghost and left click.
pub mod farm_ghost;
pub mod ghost;
pub mod guide;
pub mod gunfeel;
pub mod mods;
// The blue wash over the piece a hammer is aimed at.
pub mod decal;
pub mod highlight;
pub mod lab;
pub mod landmarks;
pub mod lodged;
pub mod poles;
pub mod wires;
// Triple T on the menu and in the inventory.
pub mod portrait;
// The fires fire arrows leave.
pub mod arrow_fire;
pub mod town;
/// THE GATE's yard, lived in: festoons, braziers, searchlights, banners.
pub mod town_fx;
pub mod tracer;
// The monuments' stains and moss (`weathering.wgsl`).
pub mod weathering;
pub mod ziggurat;
// The launcher-backed nav entries: the title manifest's fetch, and the click
// that hands NEWS / ITEM STORE / WORKSHOP to the launcher's own window. The
// model is `crate::ui::hub`.
// Generated held-item geometry: the meshes behind `ui::hold::HeldSrc::Gen`
// rows and the viewmodel's two-primitive stand-in tool.
/// Painted skins: the items a skin can be a picture on, and their meshes.
pub mod canvas;
pub mod heldgen;
pub mod heldkit;
pub mod ik;
// The right hand's finger bones, closed on what it holds.
pub mod fingers;
// **Desktop only.** This module reaches a local elo launcher over a unix
// socket / fetches over a blocking one / owns a tokio runtime — none of
// which a page has. In a browser the PAGE is the menu: it owns the shard
// address, the wallet and the join, and hands the Bevy app a live
// `Session`. See `render/screen.rs` for the half both targets keep.
/// The two debris layers beside the chip burst (2026-09-13): the hot one and
/// the soft one, both fed off `impact::Contacts`.
#[cfg(not(target_arch = "wasm32"))]
pub mod hub;
pub mod hud;
// The arc's banner under the compass (`ARC.md` F4), and the works'
// terminals in the world.
pub mod arc_hud;
pub mod hurt_flash;
// Frost at the frame's edges while the cold bites.
pub mod frost;
// Speakers, stones and dials (`ARC.md` F5–F7).
pub mod impact;
pub mod input;
pub mod loading;
pub mod loot;
pub mod lore;
pub mod ore;
pub mod surface;
pub mod works;
// The island map. Painted from the same `terrain::splat_from` the ground
// blends by, so the map and the world are one worldgen seen two ways.
pub mod map;
// **Desktop only.** This module reaches a local elo launcher over a unix
// socket / fetches over a blocking one / owns a tokio runtime — none of
// which a page has. In a browser the PAGE is the menu: it owns the shard
// address, the wallet and the join, and hands the Bevy app a live
// `Session`. See `render/screen.rs` for the half both targets keep.
pub mod achievement;
/// The pig and the wolf as skinned fel models, tiered by the wipe.
pub mod beacons;
pub mod beasts;
/// The black coffer on the ziggurat (`sim-core/src/beacon.rs`).
pub mod coffer;
/// The attack helicopter's drawing (`sim-core/src/heli.rs`): the roster's
/// last slot, taken from `mobs` and drawn as a gunship.
pub mod heli;
/// The front end's INVENTORY and ITEM STORE grids, off the platform's skins.
#[cfg(not(target_arch = "wasm32"))]
pub mod locker;
#[cfg(not(target_arch = "wasm32"))]
pub mod menu;
pub mod mobs;
pub mod moon;
/// The app's state machine and the resources that carry it — shared by every
/// screen, and by targets that have no screens at all. See the module docs.
pub mod screen;
pub mod sentry;
/// The falling star and the rock it leaves (`sim-core/src/beacon.rs`).
pub mod star;
/// THE GATE's name on screen as you cross into its safe zone.
pub mod title_card;
pub mod town_signs;
/// Following the shard to another of this game's servers on a handoff (v153).
pub mod travel;
// The mip chains for `assets/textures/`. Bevy builds none for an ordinary
// image format, and a one-level photograph minified across the island is the
// static the operator saw. Derived off `AssetEvent::Added`, not a list.
pub mod mipmap;
// The in-game panels — inventory, crafting, the build wheel. Distinct from
// `ui`, which is the chrome the full-screen MENU screens share: `ui` is what a
// player sees instead of the world, `panels` is what they see on top of it.
pub mod embers;
pub mod fel_rim;
pub mod fel_vents;
pub mod panels;
pub mod pause;
// How many render pipelines are still compiling, for the loading gate.
pub mod pipelines;
// The POTATO rung picked for a machine that needs it: at boot, and in a
// browser from the frame rate.
pub mod potato;
pub mod prewarm;
pub mod quality;
pub mod rain;
// Rainbows over a passing shower, opposite the sun.
pub mod rainbow;
pub mod render_scale;
// Discord rich presence: which screen means what, and the handoff to the
// worker. The model — socket, framing, payloads, copy — is `crate::discord`,
// which is pure and unconditional. Dark unless `GATES_DISCORD_APP_ID` is set.
pub mod presence;
// The plants the bush column grows: shrubs, berry bushes and hemp.
/// Farming v2's plants, drawn off the plant mirror.
pub mod crops;
pub mod crows;
pub mod plants;
pub mod props;
pub mod rig;
pub mod settings;
// Light shafts through the weather's fog (`rig::day_night` drives them).
pub mod shafts;
pub mod shake;
pub mod sheet;
// Where a blow meets the drawn mesh rather than the sim's cylinder.
pub mod skin;
// A spectator seat's label (wire v73): whose view this is. Everything else a
// watcher sees is the ordinary HUD reading a core that drives nothing.
pub mod spectate;
// The clip key: `F9` hands the last half minute to a film (`crate::clip`).
pub mod clip;
// The screenshot key. Distinct from `capture`, which is the probe harness:
// this is a player pressing F12 at a moment they chose, so it settles
// nothing and never touches the view. `crate::shot` is the arithmetic half.
pub mod shot;
// The report key: `F7`, one line of typing, two files beside the screenshots.
// `crate::report` owns what goes in them; this owns nodes, keys and the live
// facts. Beside `shot` because they share a directory and a keypress.
pub mod report;
/// Bounded client-only coordinates for paint on the authoritative road.
pub mod road_markings;
pub mod sky;
pub mod stars;
// What players built. Distinct from `props`, which is the world the seed
// makes: this is the world other players made, and it arrives on the wire.
pub mod stray;
pub mod structures;
pub mod terrain_mesh;
pub mod terrain_seam;
pub mod textures;
pub mod worn;
// The ground's four identities, each with its own photograph. The first WGSL
// in the tree (`RENDER.md` R4).
pub mod ground_splat;
pub mod tree;
pub mod ui;
// Under the surface: the water's fog and the shell past it.
pub mod underwater;
// The sea: a graded volume with a swell on it. `reference/WATER.md` is the
// research, `TERRAIN.md` §4 is what it replaces.
pub mod water;
pub mod weather;
// What a browser build does where the desktop has a window and a menu: the
// surface fitted under the module's cap (WebGL2's 2048, WebGPU's 8192), and the page taking over where
// `Screen::Menu` would have drawn. Compiled everywhere, in effect on wasm32.
pub mod web;

/// How many times its per-frame build budget each ring streamer spends:
/// terrain, props, clutter, boulders and cliffs. 1 for a player, raised by a
/// film run (`film::FILM_STREAM_BOOST`), whose frames cost seconds anyway.
/// Stream-out stays at one a frame: it never holds a shot back.
static STREAM_BOOST: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);

pub fn stream_boost() -> usize {
    STREAM_BOOST.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn set_stream_boost(n: usize) {
    STREAM_BOOST.store(n.max(1), std::sync::atomic::Ordering::Relaxed);
}
// The in-world keys: what the crosshair is on, and what E/G/H do about it.
pub mod anim;
pub mod bow;
pub mod vault;
pub mod verbs;
pub mod viewmodel;
pub mod wounded;

pub use screen::{Menu, Screen};
// `Rt` is the tokio runtime and stays native-only; see `screen`'s header.
#[cfg(not(target_arch = "wasm32"))]
pub use menu::Rt;
pub use settings::Settings;

/// Marks an entity the WORLD owns, as opposed to one a menu owns.
///
/// It exists because leaving a shard is now a state change rather than an
/// `exit(1)`, and a world that is left has to actually go: every ground chunk,
/// every scatter parent, every clutter tile, every remote body, the rig, the
/// sun and the HUD — 81 root entities on the first disconnect this was measured
/// on. Marking the roots is the cheapest complete answer: each module already
/// despawns its own entities when they stream out, and this is the same
/// despawn asked for all of them at once.
///
/// **Roots only.** Everything else hangs off one of them (the viewmodel and
/// the skybox are the camera's, every prop is its chunk parent's), so a
/// recursive despawn of the marked set is the whole world and nothing else.
#[derive(Component)]
pub struct WorldEntity;

/// The connected session.
///
/// A NON-SEND resource on purpose: it owns tokio channel receivers, which are
/// `Send` but not `Sync`, so it cannot be a plain `Resource` — and that is
/// the correct shape anyway. One owner, touched from the main schedule only.
///
/// **The runtime used to live here** and now lives in `menu::Rt`, because a
/// connect attempt has to run on it *before* any session exists — and a
/// failed attempt leaves no `Net` behind to have owned it. `Rt` is inserted
/// once at startup and never removed, so the reader tasks still outlive
/// every session, which was the original reason for holding it.
pub struct Net {
    pub session: Session,
    /// The selected hotbar slot, held here because it is a client-side
    /// latch rather than a per-frame key state.
    pub sel: u8,
    /// **The torch is up** (torch fuel v0). `sel`'s neighbour in every
    /// sense: a client-side latch the player toggles, sent to the sim
    /// every frame as `BTN_LIGHT`, and never a fact the server hands back.
    ///
    /// It is intent, not state. Whether a flame is actually burning is
    /// `sim_core::light::is_lit` server-side and
    /// `viewmodel::apply_hand_light`'s three-way gate here, and both read
    /// the same three facts — this latch, the held row's `light`, and the
    /// stack's `cond`. So a torch that runs dry goes dark on both sides
    /// off the same `SUB_INV`, with nothing stored anywhere to disagree.
    pub light: bool,
    /// The movement keys latched down: a toggled crouch, auto-run.
    pub stance: crate::ui::stance::Stance,
    /// The last farm verb this client sent: a tend's act, `None` after a
    /// seed was planted. `REFUSE_D_PLANT_ITEM` answers both, and the line
    /// says which hand it was (`ui::refusals::deploy_after`).
    pub farm_sent: Option<u8>,
}

/// The world's identity, resolved once from the welcome and then read-only.
///
/// `haven` is here because it costs ~1,000 `height` taps to resolve and
/// `scatter` needs it on every cell — `terrain::scatter`'s own doc comment
/// says to hold it rather than re-resolve it, and this is the client's copy
/// of the hold `World` does server-side.
#[derive(Resource)]
pub struct WorldId {
    pub seed: u64,
    pub haven: Haven,
    pub table: ScatterTable,
    /// This wipe's blight salt from the welcome (`sim_core::blight`): where
    /// its outbreaks erupt. 0 off a session (the menu, the probes).
    pub blight_salt: u32,
}

impl WorldId {
    pub fn new(seed: u64) -> Self {
        Self::with_haven(seed, terrain::haven(seed))
    }

    /// A join's: `ClientCore::new` has already solved the haven, and solving
    /// it again cost the join hitch another 20–30 ms.
    pub fn with_haven(seed: u64, haven: Haven) -> Self {
        Self {
            seed,
            haven,
            table: ScatterTable::alpha_default(),
            blight_salt: 0,
        }
    }
}

/// Where the camera is this frame, in world metres. Written by `input`, read
/// by everything that streams around the player, so the ring builders never
/// query the camera transform and never disagree about which frame they are
/// on.
#[derive(Resource, Default)]
pub struct Eye {
    /// **Has the server told us where the player is?**
    ///
    /// False from the welcome until the first snapshot carrying our own
    /// entity, which is what `Predictor::adopt` takes the authoritative
    /// spawn from — the welcome itself carries `player_id`, `seed` and
    /// `tick`, and no position at all.
    ///
    /// It is a flag rather than an `Option<Vec3>` because the failure it
    /// prevents is not a missing value: `Predictor::body` before its first
    /// snapshot is `Body::default()`, whose position is the **world
    /// origin**, and the world origin is a real place on this island. A ring
    /// builder handed it does not fault — it builds a neighbourhood of
    /// somewhere the server never named. See [`crate::ui::load`].
    pub placed: bool,
    pub pos: Vec3,
    pub yaw: f32,
    pub pitch: f32,
    /// **How far down the body is**, 0 standing to 1 on the ground, eased
    /// by `input::place_eye` toward `ClientCore::wounded` at
    /// `wounded::WOUND_DROP_S` (wounded v0). `place_eye` spends it on the
    /// eye's height and `rig::follow_eye` on the view's roll; nothing that
    /// talks to the sim reads it, because a lowered eye is a picture and
    /// not a fact — the sim casts a swing from `ARROW_EYE_MM` regardless,
    /// and a downed body has no swing to cast.
    pub down: f32,
    /// **How crouched the camera is**, 0 standing to 1 crouched (v83),
    /// eased by `input::place_eye` toward `ClientCore::crouched` at
    /// [`CROUCH_EASE_S`]. Unlike `down` this one IS a fact the sim acts on —
    /// a crouched swing or shot leaves `ranged::CROUCH_EYE_MM` — so the ease
    /// is short: the camera must not stay high while the shot already
    /// leaves low.
    pub crouch: f32,
    /// **How seated the camera is**, 0 standing to 1 in a casino seat
    /// (v130), eased by `input::place_eye` toward `ClientCore::seated` at
    /// [`SEAT_EASE_S`]: a picture, like `down` — a seat is in the safe zone.
    pub seat: f32,
    /// The eye's height above the feet this frame, metres, after the
    /// eases. `pos.y - height` is the feet; nothing may assume
    /// [`EYE_HEIGHT`] for that, because a crouched or downed eye is lower.
    pub height: f32,
    /// Roll about the view axis, radians. Only a film writes it (`film::aim`).
    pub roll: f32,
}

/// Eye height above the capsule's feet, metres: the sim's own
/// (`ranged::ARROW_EYE_MM`), since a shot leaves from it.
pub const EYE_HEIGHT: f32 = sim_core::ranged::ARROW_EYE_MM as f32 / 1000.0;

/// A crouched eye above the feet, metres: the sim's own
/// (`ranged::CROUCH_EYE_MM`), since a crouched shot leaves from it.
pub const CROUCH_EYE_M: f32 = sim_core::ranged::CROUCH_EYE_MM as f32 / 1000.0;

/// The crouch ease's time constant, seconds: short, so the camera reaches
/// the eye the sim already fires from within a few frames.
pub const CROUCH_EASE_S: f32 = 0.06;

/// A seated eye above the feet, metres: `Sitting_Idle_Loop`'s head top,
/// lifted onto its seat (`anim::SIT_LIFT_M`), less the standing eye's
/// 0.32 m under the head's top.
pub const SEAT_EYE_M: f32 = 1.28;
/// The seat ease's time constant, seconds: sitting down takes a moment.
pub const SEAT_EASE_S: f32 = 0.18;

/// The system set the world-streaming systems run in, after the eye has been
/// placed for the frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Stream;

/// Is there a world to run this frame?
///
/// **Not a state test alone, and that is the whole point.** Every system it
/// gates reads `Net` or `WorldId`, and a missing non-send resource is a panic
/// rather than a skip — so the question has to be "does the world exist",
/// which four of the six screens can answer yes to and two cannot. `Settings`
/// is the case that forces it: opened from the Esc menu there is a live
/// session behind it, opened from the server list there is nothing at all,
/// and it is one state either way.
pub fn world_running(state: Res<State<Screen>>, world: Option<Res<WorldId>>) -> bool {
    world.is_some()
        && !matches!(
            state.get(),
            Screen::Boot
                | Screen::Menu
                | Screen::Connecting
                | Screen::Travelling
                | Screen::Disconnected
        )
}

/// Has the server told us **what** to load?
///
/// The narrower of the two questions in front of the `Stream` set, and the
/// one `world_running` cannot answer: a `WorldId` exists the moment the
/// welcome names a seed, but a seed is an island and not a place on it. Every
/// streamer in that set reads `Eye::pos` to decide which cells it owes, so
/// running one before the first snapshot builds a ring around the world
/// origin — a real location, silently the wrong one, and evicted whole one
/// packet later.
///
/// Reads `Eye` rather than the session because `Eye` is already the one place
/// the ring builders agree about where the player is (they never query the
/// camera transform, for the same reason). `input::place_eye` is chained
/// ahead of the set, so this sees this frame's answer, not last frame's.
pub fn world_placed(eye: Res<Eye>) -> bool {
    eye.placed
}

/// Drop the world: every entity it spawned, every ring that indexed them, and
/// the two resources that made it a world rather than a menu.
///
/// Runs on entering `Screen::Menu` — both the voluntary disconnect path and
/// the app's first frame — and on entering `Screen::Disconnected`, the
/// involuntary one. On the first frame it finds nothing and does nothing,
/// which is why it needs no "have we ever had a world" flag; the same
/// property is what lets `Disconnected → Menu` run it twice harmlessly.
///
/// **The rings are reset rather than drained.** Each holds a map from a cell
/// to the entity that draws it; a ring that kept its keys after the entities
/// were despawned would report a chunk resident that is not, and the next
/// world's loading screen would sit at a bar it could never fill.
// A parameter per thing the world is: its entities, the five indexes that
// point at them, and the view resources that would otherwise carry the last
// world's eye — or its keypad — into the next one.
#[allow(clippy::too_many_arguments)]
pub fn world_teardown(
    mut commands: Commands,
    entities: Query<Entity, With<WorldEntity>>,
    mut ring: ResMut<terrain_mesh::Ring>,
    mut props: ResMut<props::PropRing>,
    mut clutter: ResMut<clutter::ClutterRing>,
    mut structures: ResMut<structures::StructRing>,
    mut ghost: ResMut<ghost::Ghost>,
    mut highlight: ResMut<highlight::Highlight>,
    mut marks: ResMut<decal::Marks>,
    mut bodies: ResMut<bodies::Bodies>,
    mut herd: ResMut<mobs::Herd>,
    mut eye: ResMut<Eye>,
    mut look: ResMut<input::Look>,
    mut readout: ResMut<hud::Readout>,
    mut pad: ResMut<verbs::Pad>,
    mut hearth: ResMut<verbs::HearthView>,
) {
    // The session and the seed go whether or not a root was standing. A
    // hangup that lands before the first one spawned would otherwise leave
    // `Net` behind, and `disconnected::watch` would re-enter its screen every
    // frame (`NextState::set` re-runs a same-state transition) — the case
    // `tests/disconnect.rs` hangs up with no world on purpose. Removing what
    // is not there is a no-op, so the app's first frame is still untouched.
    commands.remove_resource::<WorldId>();
    // `Commands` cannot remove a non-send resource, the same asymmetry
    // `menu::poll_connect` goes through the world for on the way in.
    commands.queue(|world: &mut World| {
        world.remove_non_send_resource::<Net>();
    });
    let mut n = 0usize;
    for e in entities.iter() {
        commands.entity(e).despawn();
        n += 1;
    }
    if n == 0 {
        // Nothing was up: the app just started. Say nothing.
        return;
    }
    *ring = terrain_mesh::Ring::default();
    *props = props::PropRing::default();
    *clutter = clutter::ClutterRing::default();
    *structures = structures::StructRing::default();
    // The ghost holds an `Entity` from the world that just went; keeping it
    // would have the next world's first aim insert components onto a dead id.
    *ghost = ghost::Ghost::default();
    // Same reason, same shape: the hammer's wash holds an `Entity` too.
    highlight::forget_in(&mut highlight);
    // And the mark pool, whose entities are NOT `WorldEntity` — spawned at
    // `Startup`, so the despawn above walks past them and last shard's
    // bullet holes would still be standing in the next world.
    decal::forget_in(&mut commands, &mut marks);
    *bodies = bodies::Bodies::default();
    *herd = mobs::Herd::default();
    // The readout holds the LAST wall hit and charge clock — facts about
    // the world that just went, worth up to TOAST_SECS of lies in the next.
    *readout = hud::Readout::default();
    // The keypad addresses a lock in the world that just went; left open it
    // would draw over the next one and eat its digit keys.
    pad.0.close();
    hearth.0 = None;
    *eye = Eye::default();
    *look = input::Look::default();
    info!("gates: left the world - {n} root entities despawned");
}

/// How the app starts.
///
/// **`WorldId` is no longer built here**, and that is the structural change
/// the menu forced: it needs the seed, the seed comes from the welcome, and
/// the welcome does not exist until something has connected. It is inserted
/// with the session instead — by `menu::poll_connect` when the player picked
/// a shard, or by `gates.rs` when a `--server`/`--capture` run already
/// connected before the window opened. Its presence is also the question
/// `world_running` asks, which is why the two land together.
///
/// A struct rather than a two-variant enum, because the menu's inputs are
/// the same either way: **`connected` changes which screen opens first, not
/// what the menu would be made of.** The enum shape carried `direct` twice
/// and dropped `servers_url` on the connected arm, which would have left a
/// future disconnect (`NOW.md` §0v) showing "no shard list to fetch" to a
/// player who had passed one.
pub struct Start {
    /// The address the "Direct" row carries — always a real one, never empty.
    pub direct: String,
    /// The shard list to fetch, if any.
    pub servers_url: Option<String>,
    /// The session already exists, so open on the loading screen: a browser
    /// start (the page joined first), and `--capture`, `--spectate` and
    /// `--film` on the desktop. The module doc
    /// on `boot` has the argument: a probe harness must not photograph a
    /// half-finished handshake, so its connect stays a precondition, while a
    /// launcher join became a state (`chosen`) so that a dead shard lands on
    /// the server list instead of on a stderr nobody is reading.
    pub connected: bool,
    /// A shard was named on the command line or by the launcher, and the
    /// player must not be asked to pick again. The splash hands straight to
    /// `Connecting` (`crate::ui::boot::Next`).
    pub chosen: bool,
    /// `--identity`, for the launcher handshake the splash now runs.
    pub identity: Option<String>,
    /// Nothing to ask a launcher — `--no-launcher`, or a start that already
    /// resolved its player before the window.
    pub no_launcher: bool,
    /// `--no-hud`: a capture run that shoots a clean PLATE — no HUD, no
    /// viewmodel, no compass. The menu backdrop is footage
    /// (`ui::backdrop`), and a frame with a hotbar across it is not footage.
    pub no_hud: bool,
    /// `--hour`: the day fraction a capture run shoots at (noon if unset).
    pub pin_hour: Option<f32>,
    /// `--weather`: the preset a capture run shoots under (clear if unset).
    pub pin_weather: Option<u8>,
}

pub struct GatesRenderPlugin {
    pub start: Start,
    /// Where captures go, if this is a capture run.
    pub capture: Option<std::path::PathBuf>,
}

/// What a failed command, system or run condition does to the game. Bevy's
/// default is to panic, so one insert on an entity despawned that same frame
/// ended a player's session. In a release it is logged, once a name, and the
/// game carries on without it; a debug build still stops, so it gets fixed.
pub fn on_error(err: BevyError, ctx: bevy::ecs::error::ErrorContext) {
    use std::collections::BTreeSet;
    use std::sync::{Mutex, PoisonError};
    if cfg!(debug_assertions) {
        return bevy::ecs::error::panic(err, ctx);
    }
    // Bounded by the systems and command types in the binary. The browser's
    // has no names, so there the error's own words tell two failures apart,
    // without the entity ids in them.
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let what = format!("{} {}", ctx.kind(), ctx.name());
    let err = err.to_string();
    let words: String = err.lines().take(1).collect();
    let key = format!("{what} {}", words.replace(|c: char| c.is_ascii_digit(), ""));
    let mut said = SAID.lock().unwrap_or_else(PoisonError::into_inner);
    if said.len() < 256 && said.insert(key) {
        error!("gates: {what} failed: {err}");
    }
}

impl Plugin for GatesRenderPlugin {
    fn build(&self, app: &mut App) {
        // Copied out so the `run_if` closures below capture a `bool` rather
        // than borrowing `self`, which does not outlive `build`.
        let plate = self.start.no_hud;
        // **A film run is one `bin/gates.rs` (or a page's `Gates::film`)
        // inserted a `Film` into.** Read off the world rather than a plugin
        // field, so the builders that never film (`jev-watch`) do not have to
        // say so.
        let filming = app.world().contains_resource::<film::Film>();
        // **The probe's hour is pinned; a player's is the server's.** Same
        // rule as the windowed pin two fields down — a capture run takes the
        // defaults wholesale except where the box would otherwise decide what
        // the frame looks like, and until this landed the sun's height was a
        // function of how long the build took (`rig::DayPin`).
        let day_pin = if self.capture.is_some() {
            match self.start.pin_hour {
                Some(frac) => rig::DayPin::capture_at(frac),
                None => rig::DayPin::capture(),
            }
        } else {
            rig::DayPin::default()
        };
        // The probe's sky is pinned the same way (weather v0): a frame must
        // not depend on which segment of the schedule the shard booted in.
        let weather_pin = if self.capture.is_some() {
            weather::WeatherPin::capture(self.start.pin_weather)
        } else {
            weather::WeatherPin::default()
        };
        // The ground's splat material. `MaterialPlugin` is what registers the
        // pipeline and the asset type; without it the ground draws with no
        // material at all, which — as the asset-root trap in `bin/gates.rs`
        // records — is not an error the image shows you.
        app.add_plugins(MaterialPlugin::<ground_splat::GroundMaterial>::default());
        // The far treeline's cards (`far_trees.rs`).
        app.add_plugins(MaterialPlugin::<far_trees::TreeCardMaterial>::default());
        // The sea's surface (`water.rs`, `water.wgsl`).
        app.add_plugins(MaterialPlugin::<water::WaterMaterial>::default());
        weathering::plugin(app);
        foliage::plugin(app);
        pipelines::plugin(app);
        // Bevy's default clear is a mid grey that no screen in this game
        // uses. Any frame where nothing covers the clear (a pipeline still
        // compiling, a camera with no sky yet) now reads as the same warm
        // near-black as every menu and the browser page, not as a grey flash.
        app.insert_resource(ClearColor(ui::BG));
        app.init_resource::<far_trees::FarForest>();
        app.init_resource::<boulders::RockRing>();
        app.init_resource::<cliffs::CliffRing>();
        app.add_systems(Startup, far_trees::init);
        // The crops' meshes and materials (farming v2), once.
        app.add_systems(Startup, crops::build_kit);
        // The rain's streak material (weather v0, `rain.rs`).
        app.add_plugins(MaterialPlugin::<rain::RainMaterial>::default());
        app.add_plugins(MaterialPlugin::<stars::StarMaterial>::default());
        // The moon (`moon.rs`), and the sky's clouds drawn per pixel
        // (`deck.rs`): the browser's WebGL2 deck, and the cloud deck
        // everywhere the atmosphere draws.
        app.add_plugins(MaterialPlugin::<moon::MoonMaterial>::default());
        app.add_plugins(MaterialPlugin::<deck::DeckMaterial>::default());
        app.add_plugins(MaterialPlugin::<deck::CloudMaterial>::default());
        app.add_plugins(MaterialPlugin::<deck::SkyFogMaterial>::default());
        // The rainbow over the sky, under its fog (`rainbow.rs`).
        app.add_plugins(MaterialPlugin::<rainbow::RainbowMaterial>::default());
        app.add_plugins(UiMaterialPlugin::<render_scale::OpaqueFrame>::default());
        // The cold's frost on the frame (`frost.rs`).
        app.add_plugins(UiMaterialPlugin::<frost::FrostMaterial>::default());
        // The portrait's layer reaches every node its scene spawns, before
        // visibility is worked out (`portrait.rs`).
        app.add_plugins(bevy::app::HierarchyPropagatePlugin::<
            bevy::camera::visibility::RenderLayers,
        >::new(PostUpdate))
            .configure_sets(
                PostUpdate,
                bevy::app::PropagateSet::<bevy::camera::visibility::RenderLayers>::default()
                    .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
            );
        app.insert_resource(day_pin)
            .insert_resource(weather_pin)
            .init_resource::<rig::FlameGain>()
            .init_resource::<weather::WeatherNow>()
            .init_resource::<crown::Crown>()
            .init_resource::<blight::Blight>()
            .init_resource::<hud::Surge>()
            .init_resource::<shafts::Shafts>()
            .init_resource::<Eye>()
            .init_resource::<wounded::Crawl>()
            .init_resource::<collider_debug::ShowColliders>()
            .init_resource::<hud::ShowDiagnostics>()
            .init_resource::<input::Look>()
            .init_resource::<terrain_mesh::Ring>()
            .init_resource::<props::PropRing>()
            .init_resource::<clutter::ClutterRing>()
            .init_resource::<structures::StructRing>()
            .init_resource::<crops::CropRing>()
            .init_resource::<farm_ghost::PlantAimed>()
            .init_resource::<wires::WireTool>()
            .init_resource::<wires::WiresDrawn>()
            .init_resource::<bodies::Bodies>()
            .insert_resource(bodies::DrawWatched(filming))
            .init_resource::<mobs::Herd>()
            .init_resource::<beasts::Beasts>()
            .init_resource::<screen::Browse>()
            .init_resource::<screen::Who>()
            .init_resource::<friends::Friends>()
            .init_resource::<pause::Chosen>()
            .init_resource::<viewmodel::Motion>()
            .init_resource::<bow::FpBow>()
            .init_resource::<bow::DrawArm>()
            .init_resource::<viewmodel::DrawZoom>()
            .init_resource::<verbs::Aimed>()
            .init_resource::<verbs::Give>()
            .init_resource::<verbs::Swung>()
            .init_resource::<verbs::InWeak>()
            .init_resource::<verbs::Near>()
            .init_resource::<verbs::Pad>()
            .init_resource::<verbs::HearthView>()
            .init_resource::<verbs::Bite>()
            .init_resource::<death::Answer>()
            .init_resource::<ghost::Ghost>()
            .init_resource::<highlight::Highlight>()
            .init_resource::<tracer::Tracers>()
            .init_resource::<gunfeel::GunFeel>()
            .init_resource::<mods::ModView>()
            .init_resource::<lodged::Lodged>()
            .init_resource::<arrow_fire::ArrowFires>()
            .init_resource::<decal::Marks>()
            .init_resource::<impact::Chips>()
            .init_resource::<ore::Debris>()
            .init_resource::<ore::OreCuts>()
            .init_resource::<impact::Contacts>()
            .init_resource::<fx::Fx>()
            .init_resource::<hud::Toast>()
            .init_resource::<potato::Watch>()
            .init_resource::<hud::Readout>()
            .init_resource::<hud::CraftTimer>()
            .init_resource::<hud::Pickups>()
            .init_resource::<feed::Feed>()
            .init_resource::<audio::Sound>()
            .init_resource::<audio::Toll>()
            // Before `audio::build_bank` below: the bank is installed
            // through it.
            .init_resource::<audio::Engine>()
            .init_resource::<audio::LastHp>()
            .init_resource::<water::Sea>()
            .init_resource::<water::Wakes>()
            .insert_non_send_resource(screen::Connecting::default())
            .insert_non_send_resource(travel::Travelling::default());

        // Settings come off disk ONCE, here — before the first frame, so the
        // fov, vsync and volumes a player picked last run are what the first
        // frame applies (`settings::apply_view`/`apply_window` run every
        // Update). A capture run loads nothing and saves nothing: the visual
        // gate's frames must not depend on the box's config file, so it takes
        // the defaults and gets no `Disk` — which is also what makes
        // `save_on_change` a no-op there.
        // The defaults for every run; a player's run replaces them with the
        // file's below. A capture or film run keeps these, for the same
        // reason it keeps the default settings.
        app.init_resource::<binds::Binds>();
        if filming {
            // A film takes the top preset whatever this box's config file
            // says, and never paces itself: every frame is written, however
            // long it took.
            let s = Settings {
                fullscreen: false,
                vsync: false,
                max_fps: 0,
                ..Settings::with_preset(crate::config::Quality::High)
            };
            // …and past it: a frame that takes a second anyway can afford
            // the AO, shadow texels and tree detail no player's GPU is
            // asked for.
            #[cfg(not(target_arch = "wasm32"))]
            let s = Settings {
                gfx: film::cinematic(s.gfx, app.world().resource::<film::Film>().budget()),
                ..s
            };
            app.insert_resource(s);
        } else if self.capture.is_none() {
            let (settings, favourites, binds, disk) = settings::load();
            app.insert_resource(settings);
            app.insert_resource(binds);
            // The starred shards come off the same file and land on the
            // browser's own resource — a favourite is not a knob, and
            // `settings::save_on_change` is the one writer for both.
            app.insert_resource(screen::Browse {
                favourites,
                ..default()
            });
            if let Some(disk) = disk {
                app.insert_resource(disk);
            }
        } else {
            app.insert_resource(Settings {
                // The defaults, with ONE pinned: a capture run stays
                // windowed however the shipping default moves. The probe's
                // frame is the visual gate's unit, and
                // `WindowMode::BorderlessFullscreen` would size it to
                // whatever `Xvfb -screen` this box was started with — the
                // same "a frame must not depend on the box" rule that makes
                // the branch above load no file.
                fullscreen: false,
                ..default()
            });
        }

        // `Menu` is inserted either way, because a system that reads it must
        // not care which door the app came through — and the disconnect that
        // returns to it is what `pause` now spends a verb on.
        //
        // **Every start that is not a capture run opens on `Boot`.** The
        // splash is the window a double-click gets, and what it hands off to
        // is one bit — `chosen` — resolved in `crate::ui::boot` rather than
        // here. A capture run still opens on `Loading`, because its connect
        // happened before the window and its rings take ~25 frames to fill:
        // entering `InWorld` on frame one would enter a state whose `OnEnter`
        // no longer builds anything, and photograph an empty world.
        app.insert_state(if self.start.connected {
            Screen::Loading
        } else {
            Screen::Boot
        })
        .insert_resource(Menu::new(
            &self.start.direct,
            self.start.servers_url.clone(),
        ))
        .insert_resource(screen::Direct(self.start.direct.clone()));
        // `Warmup` is the splash's own state and the splash is desktop-only:
        // what it warms is a blocking `Elo::discover` round trip. A page has
        // no launcher to greet, and it has already joined before Bevy starts.
        #[cfg(not(target_arch = "wasm32"))]
        app.insert_resource(boot::Warmup::new(
            self.start.chosen,
            self.start.identity.clone(),
            // A capture run has already resolved its player and must not
            // reach for a socket outside the repo — a gate whose result
            // depends on what else is running on the box is not a gate.
            self.start.no_launcher || self.start.connected,
        ));
        // The two resources the desktop front end owns outright.
        #[cfg(not(target_arch = "wasm32"))]
        app.init_resource::<menu::Picked>()
            .init_resource::<hub::HubState>()
            .init_resource::<menu::MyFace>()
            .init_resource::<locker::Locker>()
            .init_resource::<ui::ScrollMemo>()
            .init_resource::<faces::Pics>();
        // The direct address is also what the loading and pause screens name,
        // and on a capture start nothing has been "picked" — so the field
        // those screens read is seeded here rather than left empty. Every
        // other start fills it in `boot::teardown` on the way out of the
        // splash.
        if self.start.connected {
            if let Some(mut c) = app
                .world_mut()
                .get_non_send_resource_mut::<screen::Connecting>()
            {
                c.addr = self.start.direct.clone();
            }
        }

        // Textures load at Startup rather than on entering the world: they
        // are wanted whichever screen comes first, and warming them while a
        // player reads the menu is free time the old shape did not have.
        app.add_systems(
            Startup,
            (
                textures::load,
                icons::load,
                anim::load,
                (
                    mobs::load,
                    heli::load,
                    (beacons::load, coffer::load, star::load),
                    sentry::load,
                    worn::load,
                    crows::load,
                ),
                // The held-item models. Loaded once here rather than per
                // swap: `AssetServer` dedups, but a `load` still walks and
                // hashes a path, and `viewmodel::swap` runs every frame.
                viewmodel::load_models,
                // The tracer pool. Spawned once here so the frame path
                // never spawns an entity for an arrow (`tracer.rs`).
                tracer::setup,
                // The arrows-in-bodies pool, for the same reason.
                lodged::setup,
                // And the fire arrows' fires.
                arrow_fire::setup,
                // The mark mesh: one entity, always drawn, so its pipeline
                // compiles at load rather than on the first shot of a fight.
                decal::setup,
                // The chip pool, `tracer::setup`'s reason exactly: a landed
                // blow must not spawn an entity inside a fight
                // (`impact.rs`).
                impact::setup,
                // The ore chunks, the chip pool's reason exactly.
                ore::setup,
                // The spark and dust pools, the chip pool's reason exactly.
                fx::setup,
                // The shared warm mesh. Before anything that could create a
                // material, so `prewarm::warm` never sees an `Added` it has
                // no mesh to draw against.
                prewarm::setup,
                // The menu's footage. Wanted on the first screen after the
                // splash, so it warms while everything else does.
                ui::load_backdrop,
                // Triple T's camera, its target and its lights.
                portrait::setup,
            ),
        );
        // The sound bank is generated rather than loaded (`sound/synth.rs`)
        // and is built HERE, not at `Startup`. **`OnEnter(Screen::Loading)`
        // runs before `Startup`** on a connected start — Bevy schedules the
        // first state transition with `insert_startup_before(PreStartup, …)` —
        // so a `Startup` system cannot supply a resource that an `OnEnter`
        // system reads, and `audio::setup` writes the engine's buffer. See
        // `audio::build_bank`; the first capture run after the audio slice
        // died on exactly this.
        audio::build_bank(app);
        // The output, natively: cpal's stream over the engine, opened now so
        // the commands `audio::setup` queues before the first `PostUpdate`
        // wait in the ring rather than being skipped (or, with no device, are
        // dropped and counted); `open` also writes the device rate into
        // `Engine::out_rate`, and `flush` is what moves each frame's buffer
        // across (`audio_out.rs`).
        #[cfg(not(target_arch = "wasm32"))]
        if filming {
            // A film renders its mix a frame at a time instead of letting a
            // sound card pull it, so the audio is exactly as long as the
            // picture and in step with it (`film::roll`).
            let (native, feed) = audio_out::pair(film::FILM_RATE);
            app.world_mut().resource_mut::<audio::Engine>().out_rate = film::FILM_RATE;
            app.world_mut().resource_mut::<audio::Sound>().film = true;
            app.insert_non_send_resource(native);
            app.insert_non_send_resource(film::Mix::new(feed));
            app.add_systems(PostUpdate, audio_out::flush);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !filming {
            let native = audio_out::open(app);
            // Non-send: `rtrb`'s ends are `Send` and not `Sync` (see `Native`).
            app.insert_non_send_resource(native);
            app.add_systems(PostUpdate, audio_out::flush);
        }
        // The output, in a tab: the `AudioWorklet` the page built inside the
        // PLAY click, found here and posted to every `PostUpdate`. Opened at
        // the same point as the native device and for the same reason — the
        // commands `audio::setup` queues before the first flush wait in the
        // processor's queue rather than being skipped — and `open` writes the
        // `AudioContext`'s rate into `Engine::out_rate`, which is what every
        // `Start` is built against (`audio_web.rs`).
        //
        // ⚠ **This registered `audio::clear` from the cpal seam (2026-09-14)
        // to 2026-09-16**, a system whose whole job was to empty the command
        // buffer because nothing on this target read it. The browser was
        // silent for two days with every gate green.
        // A clip in a page renders its mix a frame at a time, as a desktop
        // film does; there is no worklet to post to.
        #[cfg(target_arch = "wasm32")]
        if filming {
            app.world_mut().resource_mut::<audio::Engine>().out_rate = film::FILM_RATE;
            app.world_mut().resource_mut::<audio::Sound>().film = true;
            app.insert_non_send_resource(film::Mix::new());
            app.add_systems(PostUpdate, film::flush);
        }
        #[cfg(target_arch = "wasm32")]
        if !filming {
            let web = audio_web::open(app);
            // Non-send: a `MessagePort` and a `Closure` are `JsValue`s, which
            // are neither `Send` nor `Sync` (see `Web`).
            app.insert_non_send_resource(web);
            app.add_systems(PostUpdate, audio_web::flush);
        }
        // The build wheel's rings, rasterised once. Ten images, and the
        // reason they are not made on demand is that the wheel rebuilds every
        // time the pointer crosses a wedge — several times a second while
        // sweeping — for a thing with ten possible states.
        panels::ring::build_rings(app);
        // The two UI faces, for the same reason and at the same moment: the
        // loading screen draws text before `Startup` runs, and a font that is
        // not there yet draws NOTHING — not a fallback glyph. `ui::build_fonts`
        // has the whole argument for compiling them in.
        ui::build_fonts(app);
        // The wordmark's sigil and the server list's stars, beside the
        // faces: the menu is the first screen after the splash, and the
        // loading screen (the browser's first) carries the wordmark too.
        ui::build_marks(app);

        // ---- the desktop front end -----------------------------------
        // The splash, the menu and the connect screen, in one guarded call
        // rather than twenty `cfg`s. A browser reaches none of these states:
        // the page owns the shard address, the wallet and the join, and the
        // app starts already in `Loading` with a live `Session` (see the
        // `insert_state` above).
        #[cfg(not(target_arch = "wasm32"))]
        add_desktop_front_end(app);

        // **Two runtime gaps this cut created, both closed the way the
        // architecture implied** — written here because this is the line
        // that made them true, and no compiler or gate could see either:
        //
        // 1. `Screen::Boot` is the `#[default]` and `boot::update` is the only
        //    system that leaves it, so a wasm32 app would sit in `Boot`
        //    forever. The web entry point starts `connected`, which is what
        //    puts `insert_state` above on `Loading` — the page has already
        //    joined and holds a live `Session` before Bevy starts.
        //
        // 2. `Screen::Menu` is a DEAD END here. Three systems a browser build
        //    keeps still send players there — `loading::update` on Escape,
        //    `pause`'s quit-to-menu and `disconnected`'s Back — and on this
        //    target nothing draws it. Nor can the app re-dial: the `Session`
        //    is ONE-SHOT, because `world_teardown` drops `Net`, which drops
        //    the `WebTransport`, and a page cannot re-dial without the wallet
        //    handshake it did before Bevy started. So the page is the menu:
        //    entering `Menu` hands control back to the PAGE (`web::
        //    leave_to_page`), and an `AppExit` — which on wasm32 is a frozen
        //    canvas, not a closed window — does the same (`web::exit_to_page`).
        //    `tests/web.rs` holds these two registrations to this comment.
        app.add_systems(
            OnEnter(Screen::Menu),
            web::leave_to_page.run_if(|| cfg!(target_arch = "wasm32")),
        )
        .add_systems(
            Last,
            web::exit_to_page.run_if(|| cfg!(target_arch = "wasm32")),
        )
        // The surface under WebGL2's cap, following the viewport
        // (`web.rs`'s header). Every frame, a DOM read; a write on a change.
        // Not for a film, whose canvas is the shot list's size.
        .add_systems(
            Update,
            web::follow_viewport.run_if(move || cfg!(target_arch = "wasm32") && !filming),
        )
        // What the browser's one heap holds, every couple of seconds
        // (`web::heap_report`): the line to read when a tab dies silently.
        .add_systems(
            Update,
            web::heap_report.run_if(|| cfg!(target_arch = "wasm32")),
        )
        // The same for a desktop window dragged small.
        .add_systems(
            Update,
            ui::fit_window.run_if(move || !cfg!(target_arch = "wasm32") && !filming),
        )
        // The page's pointer lock, which Bevy never hears let go
        // (`web::follow_pointer_lock`). After every system that grabs or
        // frees the pointer this frame.
        .add_systems(
            PostUpdate,
            web::follow_pointer_lock.run_if(|| cfg!(target_arch = "wasm32")),
        )
        // A desktop lock the OS can only confine still keeps the pointer
        // where it was locked (`input::pin_locked_cursor`).
        .add_systems(
            PostUpdate,
            input::pin_locked_cursor.run_if(|| !cfg!(target_arch = "wasm32")),
        )
        // Key hints follow the player's binds, on every screen.
        .add_systems(Update, binds::keyed)
        // Take the page's handoff overlay down once this app has drawn.
        .add_systems(Update, web::reveal.run_if(|| cfg!(target_arch = "wasm32")))
        // The bank, one cue a frame, while `Synth` says some are owed —
        // which is only ever on wasm32 (`audio::SPREAD_BANK`).
        .add_systems(
            Update,
            audio::synthesize.run_if(resource_exists::<audio::Synth>),
        );

        // ---- the loading screen --------------------------------------
        // `loading::update` runs AFTER the streamers (`Stream`), so the bar
        // reports this frame's rings rather than last frame's — and so the
        // frame that finishes the ring is the frame that ends the screen.
        app.add_systems(OnEnter(Screen::Loading), loading::setup)
            .add_systems(OnExit(Screen::Loading), loading::teardown)
            .add_systems(Update, loading::fade)
            .add_systems(
                Update,
                (loading::tips, loading::belt).run_if(in_state(Screen::Loading)),
            )
            .add_systems(
                Update,
                (
                    // The island is painted here rather than on the first
                    // `G` — 263 ms in release, on a screen you open while
                    // running. `map::prepaint`'s own note has the
                    // measurement and why the loading screen is where it
                    // goes.
                    map::prepaint,
                    loading::update.after(Stream),
                )
                    .run_if(in_state(Screen::Loading)),
            );

        // ---- the Esc menu --------------------------------------------
        app.add_systems(
            OnEnter(Screen::Paused),
            (pause::enter, pause::setup).chain(),
        )
        .add_systems(OnExit(Screen::Paused), ui::despawn_all::<pause::PauseRoot>)
        .add_systems(
            Update,
            (
                pause::click,
                pause::keys,
                pause::act,
                pause::armed,
                pause::friends_block,
                pause::friend_click,
            )
                .chain()
                .run_if(in_state(Screen::Paused)),
        )
        .add_systems(Update, pause::open.run_if(in_state(Screen::InWorld)))
        .add_systems(
            Update,
            (
                verbs::hearth_close,
                verbs::pad_escape.before(verbs::keys).before(chat::keys),
            )
                .before(pause::open)
                .run_if(in_state(Screen::InWorld)),
        );

        // ---- the death screen ----------------------------------------
        // `watch` runs in `InWorld` and nowhere else: a death that lands
        // while the Esc menu is up raises the screen on resume, which is the
        // right order — two full-screen states cannot both be entered.
        app.add_systems(OnEnter(Screen::Dead), (death::enter, death::setup).chain())
            .add_systems(
                OnExit(Screen::Dead),
                (ui::despawn_all::<death::DeathRoot>, death::leave),
            )
            .add_systems(
                Update,
                (
                    death::fit,
                    death::click,
                    death::keys,
                    death::act,
                    death::refresh,
                    death::awaken,
                )
                    .chain()
                    .run_if(in_state(Screen::Dead)),
            )
            .add_systems(
                Update,
                // A film's recorder dying is the tape's business, not the
                // shot's: its camera is somewhere else entirely.
                death::watch
                    .run_if(in_state(Screen::InWorld))
                    .run_if(move || !filming),
            );

        // ---- the involuntary disconnect ------------------------------
        // The watch, the entry chain and the screen, registered in one place
        // so `tests/disconnect.rs` boots exactly this wiring headless.
        disconnected::plugin(app);

        // ---- the map -------------------------------------------------
        // **Hold `G`.** `open` is ordered after the panels and after chat,
        // and that ordering is necessary but was never sufficient — the claim
        // here used to be that a letter typed into a search box or a composer
        // is theirs because "both consume the press before this sees it", and
        // only half of that was ever true. `chat::keys` does consume it: it
        // clears the whole keyboard while the composer is up. `panels::keys`
        // clears **only `Escape`**, and the inventory search box reads
        // `KeyboardInput` messages rather than `ButtonInput`, so the press
        // survives — which is why typing `m` into the crafting search used to
        // open the map. `map::open` carries its own guard now and does not
        // rely on being downstream of anything.
        app.init_resource::<map::Island>()
            .init_resource::<map::MapPins>()
            // Your marks to your team (v157), on every screen the world runs
            // under; a new session's team starts with none of yours.
            .init_resource::<map::MapShare>()
            .add_systems(Update, map::share.run_if(world_running))
            .add_systems(OnEnter(Screen::Loading), map::share_forget)
            .init_resource::<map::MapCursor>()
            .init_resource::<map::MapCamera>()
            // The mouse is the map's while it is held: the crosshair and the
            // marks, and nothing in the world sees a click (`map::aim`). The
            // keyboard is too while a mark's label is typed (`map::label`).
            .add_systems(
                PreUpdate,
                (map::label, map::aim)
                    .chain()
                    .after(bevy::input::InputSystems)
                    .run_if(in_state(Screen::Map)),
            )
            .add_systems(
                OnEnter(Screen::Map),
                ((map::enter, map::setup).chain(), audio::map_paper),
            )
            .add_systems(
                OnExit(Screen::Map),
                (
                    (ui::despawn_all::<map::MapRoot>, map::leave),
                    audio::map_paper,
                ),
            )
            .add_systems(
                Update,
                (
                    map::view,
                    map::track,
                    map::mates,
                    map::heli,
                    map::beacons,
                    map::blight_follow,
                    map::keys,
                )
                    .chain()
                    .run_if(in_state(Screen::Map)),
            )
            .add_systems(
                Update,
                map::open
                    .after(pause::open)
                    .run_if(in_state(Screen::InWorld)),
            )
            .add_systems(
                OnEnter(Screen::Menu),
                (
                    map::forget,
                    viewmodel::forget,
                    impact::forget,
                    fx::forget,
                    ore::forget,
                ),
            );

        // ---- settings ------------------------------------------------
        // The two `apply_*` systems are deliberately NOT gated on the screen
        // being open: a setting is a property of the client, not of the panel
        // that changed it, and the camera it applies to may not exist until
        // two states later. `save_on_change` is ungated for the same reason —
        // it watches the resource, not the screen — and it self-gates on the
        // `Disk` resource, which a capture run never gets.
        app.add_systems(
            PostUpdate,
            render_scale::apply.before(bevy::camera::CameraUpdateSystems),
        );
        app.add_systems(OnEnter(Screen::Settings), settings::setup)
            .add_systems(
                OnExit(Screen::Settings),
                ui::despawn_all::<settings::SettingsRoot>,
            )
            .add_systems(
                Update,
                (
                    settings::capture,
                    settings::click,
                    settings::rebuild,
                    settings::keys,
                    settings::scroll,
                )
                    .chain()
                    .run_if(in_state(Screen::Settings)),
            )
            .add_systems(
                Update,
                (
                    settings::apply_view,
                    // F11 feeds the setting `apply_window` reads. A browser
                    // leaving fullscreen on its own does not: ON there means
                    // fullscreen while playing, and the next capture puts it
                    // back (`web::follow_pointer_lock`).
                    settings::apply_window.after(settings::fullscreen_key),
                    settings::fullscreen_key,
                    settings::follow_focus,
                    settings::save_on_change,
                    settings::mirror_streamer,
                    potato::watch.before(quality::apply),
                    // The graphics tier, and it belongs beside the other two
                    // appliers rather than in the world schedule: a player
                    // can move it from the intro screen, so it must run
                    // wherever `Settings` can change and not only in a world.
                    // Both halves are guarded on `is_changed()`, so a frame
                    // nobody touched the settings on costs two resource
                    // reads. `reband_trees` after `apply`, which is what
                    // writes the resource it watches.
                    quality::apply,
                    quality::reband_trees.after(quality::apply),
                    // Every material gets one tiny in-frustum draw when it is
                    // created, so the pipeline it needs is specialized before
                    // the event that first shows it. `retire` after `warm`,
                    // or a material created and warmed on the same frame
                    // would lose a frame of its own life to the counter.
                    prewarm::warm,
                    prewarm::warm_models,
                    prewarm::warm_sites,
                    prewarm::retire
                        .after(prewarm::warm)
                        .after(prewarm::warm_models)
                        .after(prewarm::warm_sites),
                    // Every photograph out of `assets/textures/` gets the mip
                    // chain Bevy will not build for it. `drain` after
                    // `enqueue`, so an image that finishes loading on this
                    // frame can be filtered on this frame rather than losing
                    // one to the queue. Both are no-ops on a frame where
                    // nothing loaded, which is every frame after the loading
                    // screen.
                    mipmap::enqueue,
                    mipmap::drain.after(mipmap::enqueue),
                    // Every material bound to an image that just got its
                    // chain is re-prepared, or it keeps the one-level upload
                    // forever (`mipmap::retouch`'s header).
                    mipmap::retouch.after(mipmap::drain),
                    // The ground's sixteen photographs become three texture
                    // arrays once each has its chain — after `drain`, so a
                    // chain finished this frame is stacked this frame, and
                    // the arrays exist before a world is ever entered.
                    textures::stack_ground.after(mipmap::drain),
                ),
            )
            .init_resource::<mipmap::Pending>()
            .init_resource::<mipmap::Chained>()
            .init_resource::<tree::TreeLod>()
            // **The frame cap, and it must be `Last` and unconditional.**
            // `Last` because a cap has to be the final thing a frame does —
            // registered in `Update` it would sleep before the render it is
            // pacing. Unconditional because the screen that wasted the most
            // was the MENU: Bevy's focused update mode is `Continuous`, so
            // with vsync off a still image was redrawn as fast as the
            // hardware allowed, and a cap that only ran in-world would have
            // left exactly that case uncapped.
            .init_resource::<settings::FrameDeadline>()
            .add_systems(Last, settings::limit_frames);

        // The first-hour guide's card. HUD, so not on a plate run.
        if !plate {
            guide::plugin(app);
        }

        // One hover handler for every screen that has buttons on it.
        app.add_systems(Update, ui::hover);

        // ---- the world -----------------------------------------------
        // Every one of these reads `WorldId` or `Net`, neither of which
        // exists before the welcome. `OnEnter` is what makes that safe:
        // as `Startup` systems they would have run against a resource that
        // was not there yet and panicked on the first frame of the menu.
        //
        // **They hang off `Loading`, not `InWorld`**, because the loading
        // screen is where the world is built — the rig has to be up for the
        // streamers to have somewhere to put chunks, and the 3D pass has to
        // be running for the pipelines to specialize before the player is
        // looking at the result.
        // The surge toast, the blight's moment and the countdown's toll start
        // every session over.
        app.add_systems(
            OnEnter(Screen::Loading),
            (
                hud::forget_surge,
                blight::forget,
                audio::forget_toll,
                crown::forget,
            ),
        );
        app.add_systems(
            OnEnter(Screen::Loading),
            // The sea replaced `terrain_mesh::setup_water` here: it builds one
            // eye-centred mesh and a ripple map rather than a plane, and it
            // needs nothing the rig owns.
            (rig::setup, water::setup),
        )
        // The HUD's viewmodel is parented to the camera, so it must be
        // built after the rig has spawned one.
        //
        // **A plate run spawns none of it.** Every HUD system reads its
        // entities through a guarded `single()`, so an absent HUD is a set of
        // no-ops rather than a panic — which is what makes `--no-hud` two
        // conditions here instead of a mode inside `capture.rs`. The harness
        // itself is untouched, so the gate's own frames cannot move.
        .add_systems(
            OnEnter(Screen::Loading),
            (
                hud::setup.after(rig::setup),
                // Beside the HUD, and like it absent from a plate run.
                spectate::setup,
                mods::setup,
                mods::remote_setup,
                arc_hud::setup,
                beacons::setup_words,
            )
                .run_if(move || !plate),
        )
        // Both in `Update` and NOT on the `Loading` transition — that
        // transition runs before `Startup`, so `PropMaps` does not exist yet
        // (see `viewmodel::spawn_item`). `animate` runs after `feed::drain`,
        // because the swing is triggered by a fact the drain publishes and
        // the other order reacts a frame late.
        .add_systems(
            Update,
            (
                viewmodel::spawn_item,
                // The arms wait on the rig's glTF, so they cannot spawn beside
                // the item — `dress_arms` then runs until the scene's own
                // entities exist, which is a frame or two later again.
                viewmodel::spawn_arms,
                viewmodel::dress_arms,
                viewmodel::arms_report,
                viewmodel::animate
                    .after(feed::drain)
                    .after(viewmodel::spawn_item),
                // What is in the hand. After the spawn for the obvious
                // reason; it writes only handles and visibility where
                // `animate` writes only a transform, so the two never
                // contend for one entity and need no order between them.
                viewmodel::swap.after(viewmodel::spawn_item),
                // The bow's live string and the arrow on it: the stringless
                // copy is built once the file loads, then every frame draws
                // the draw `animate` just stepped on whatever `swap` shows.
                bow::prepare,
                bow::drive.after(viewmodel::animate).after(viewmodel::swap),
                // What the hand puts into the WORLD, which is a different
                // question from what it draws — `swap` writes handles and
                // visibility on the model, this writes lumens and one offset
                // on an emitter that outlives every swap. Both read the same
                // pure row lookup, so neither has to run first.
                viewmodel::hand_light.after(viewmodel::spawn_item),
                // A deployable held as a blueprint: it rides the sway and
                // bob `animate` just stepped.
                sheet::spawn,
                sheet::drive.after(sheet::spawn).after(viewmodel::animate),
                // The weak-spot cross, off the core's latched mark and the
                // frame's sector answer — after the resolver that writes
                // `InWeak`, so the cross brightens on the frame the prompt
                // gains its suffix and not the one after.
                decal::weak_spot.after(verbs::resolve),
            )
                .run_if(world_running)
                .run_if(move || !plate),
        )
        // What a blow, a shot and a blast leave in the world. Off a plate
        // like the HUD above, but ON for a film, which has no HUD and is
        // mostly here to show exactly these.
        .add_systems(
            Update,
            (
                // The tracer's two halves. `launch` reads the drained feed,
                // so it must follow the drain for the swing's reason —
                // the other order reacts a frame late. `fly` then advances
                // whatever is live, including the shot just claimed, so a
                // tracer's first frame already shows motion.
                tracer::launch.after(feed::drain),
                tracer::fly.after(tracer::launch),
                // The mark's two halves. `mark` reads the frame's resolved
                // contacts, so it follows the resolver; `fade` then ages
                // everything and rewrites the one mark mesh if it moved.
                decal::mark.after(impact::contacts).after(fx::gun::shots),
                decal::fade.after(decal::mark),
                // The impact burst, in three halves now. `contacts` reads
                // the drained feed AND the frame's swing pick, so it follows
                // both — a burst resolved against last frame's pick is a
                // burst at the node you were looking at before you turned.
                // `strike` throws every debris layer off that one list, and
                // the three `fly`s advance whatever is live, including the
                // burst just thrown, so a blow's first frame already moves.
                impact::contacts.after(feed::drain).after(verbs::resolve),
                // A shot's flash and tracer, and the contact of a miss the
                // shard did not mark — added to the frame's list before
                // anything throws off it.
                fx::gun::shots
                    .after(impact::contacts)
                    .before(impact::strike),
                // Every world contact moved onto the drawn mesh, before any
                // layer throws off it.
                impact::snap
                    .after(fx::gun::shots)
                    .before(impact::strike)
                    .before(decal::mark),
                impact::strike.after(impact::contacts),
                impact::fly.after(impact::strike),
                fx::flash.after(impact::strike),
                // Ore nodes: a blow's shudder and chunk, a crumble, a break,
                // off the snapped contacts and the drained crumbles; then the
                // pose and the chunks in flight; and the hotspot's shimmer
                // after the resolver that writes `InWeak`.
                ore::react.after(impact::snap).after(feed::drain),
                ore::cut,
                ore::pose.after(ore::react).after(ore::cut),
                ore::fly.after(ore::react),
                ore::hotspot.after(verbs::resolve).after(ore::pose),
            )
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // The arrows standing in bodies, off the bodies this frame streamed.
        .add_systems(
            Update,
            lodged::draw
                .after(Stream)
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // The world's own effects: pieces going up and coming down (off the
        // drained feed, before the mark mesh is rewritten), and fires.
        .add_systems(
            Update,
            (
                fx::world::built.after(feed::drain).before(decal::fade),
                arrow_fire::draw.before(fx::world::fires),
                fx::world::fires,
            )
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // THE GATE's ruin (`gate_fx.rs`): built once after the town, then
        // swayed, discharged and breathed every frame; drawn after the
        // camera is final, like the particles.
        .add_systems(
            Update,
            (
                gate_fx::spawn.after(town::spawn),
                gate_fx::animate.after(town::lamps).after(gate_fx::spawn),
                town_fx::spawn.after(town::spawn),
                town_fx::animate
                    .after(town::lamps)
                    .after(town_fx::spawn)
                    .before(fx::world::fires),
            )
                .run_if(world_placed)
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // The crown's hour (`render/crown.rs`): read ahead of the input, the
        // eye and the weather, which it moves; drawn after the ziggurat it
        // stands on is dressed.
        .add_systems(
            Update,
            crown::read
                .before(input::gather)
                .before(input::place_eye)
                .before(weather::update)
                .run_if(world_running),
        )
        .add_systems(
            Update,
            (
                (crown::spawn, crown::drive)
                    .chain()
                    .after(ziggurat::dress)
                    .after(weather::update)
                    .run_if(world_placed),
                crown::white.after(crown::read),
            )
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        .add_systems(
            PostUpdate,
            (gate_fx::aim, gate_fx::draw)
                .after(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // The particles draw after the camera's transform is final for the
        // frame: a billboard faces the camera this frame renders.
        .add_systems(
            PostUpdate,
            fx::draw
                .after(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running)
                .run_if(move || !plate || filming),
        )
        // A remote's shouldered long gun, laid along its hands once the hands
        // are where this frame draws them (guns v1). Before the culling
        // reads the gun's place.
        .add_systems(
            PostUpdate,
            (bodies::aim_long_guns, mods::remote)
                .chain()
                .after(bevy::transform::TransformSystems::Propagate)
                .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility)
                .run_if(world_running),
        )
        // The fire on the torch in your own hand, in the hand's frame: the
        // same slot for the same reason, and the viewmodel's conditions.
        .add_systems(
            PostUpdate,
            viewmodel::hand_fire
                .after(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running)
                .run_if(move || !plate),
        )
        // The rig. `build` runs until the glTF is in and then costs one
        // branch; `bind` catches every `AnimationPlayer` the scene spawner
        // adds, and runs AFTER `Stream` because the body it walks up to is
        // spawned by `bodies::stream` inside that set.
        .add_systems(
            Update,
            (
                anim::build,
                anim::bind.after(Stream),
                // The hand bone, per body — `anim::bind_spine`'s trigger and
                // its climb, one bone over. After `Stream` because the body
                // it walks up to and the `Live` record it writes are both
                // `bodies::stream`'s, spawned inside that set.
                bodies::bind_hands.after(Stream),
                guards::arm.after(Stream),
                fingers::bind,
                anim::bind_spine.after(Stream),
                ik::bind_legs.after(Stream),
                anim::reshade.after(Stream),
                anim::drive.after(anim::bind),
            )
                // The menu's Triple T is a body too (`portrait.rs`).
                .run_if(world_running.or(portrait::on_menu)),
        )
        // The fel beasts (`beasts.rs`): their models load by the island's
        // tier, `bind` catches each scene's `AnimationPlayer` the way
        // `anim::bind` does a body's, and `drive` reads the gait
        // `mobs::stream` advanced inside `Stream`.
        .add_systems(
            Update,
            (
                beasts::build,
                beasts::bind.after(Stream),
                beasts::drive.after(beasts::bind),
                // The coats of the animals drawn from another's model, a
                // stray's eyes, a lurcher's ears, a warden's plates, a
                // carrier's load.
                (
                    guise::dress,
                    stray::face,
                    dwellers::ears,
                    dwellers::plates,
                    carrier::load,
                )
                    .after(beasts::bind),
                // Emitted beside the fires, before the pool is drawn.
                beasts::fel_fire
                    .after(beasts::bind)
                    .before(fx::world::fires),
            )
                .run_if(world_running),
        )
        // The Verdigris' vents: green fire where the sim's vents are.
        .add_systems(
            Update,
            fel_vents::drive
                .after(rig::day_night)
                .before(fx::world::fires)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // What other players wear (wire v98), hung on their bones.
        .add_systems(
            Update,
            (worn::bind.after(Stream), worn::dress)
                .chain()
                .run_if(world_running),
        )
        // Triple T: spawned once the rig is in, dressed in what you wear and
        // hold, filmed while a screen shows him.
        .add_systems(
            Update,
            (
                portrait::spawn,
                portrait::bind,
                portrait::idle.before(anim::drive),
                portrait::dress,
                portrait::activate,
            )
                .chain(),
        )
        .add_systems(OnEnter(Screen::Menu), portrait::undress)
        // **The spine override lives in `PostUpdate`, between the animation
        // and the propagation, and that window is the whole reason it is
        // cheap.** The clip has posed the skeleton and nothing has turned
        // local transforms into world ones yet, so turning the hips, spine
        // and head costs a few quaternion multiplies and no re-propagation.
        // Scheduled anywhere in `Update` it would either be overwritten by
        // the animation player or need the hierarchy walked again.
        .add_systems(
            PostUpdate,
            (ik::unpose_legs, anim::pose_spine, ik::pose_feet)
                .chain()
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running.or(portrait::on_menu)),
        )
        // The bow's drawing hand, in the same window and for the same
        // reason: it overrides the hold clip's left arm for the frame.
        // The first-person fist closing on what it holds: over the hold clip
        // in the same window, and before the bow's arm, which reads the bow's
        // place through this hand.
        .add_systems(
            PostUpdate,
            viewmodel::pose_hand
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate)
                .before(bow::draw_arm)
                .run_if(world_running),
        )
        // The fingers, in the same window: no clip animates them, so this is
        // their only writer.
        .add_systems(
            PostUpdate,
            fingers::pose
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running.or(portrait::on_menu)),
        )
        .add_systems(
            PostUpdate,
            bow::draw_arm
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running),
        )
        // A stray's cocked head and a lurcher's listening one, in the same
        // window: they go on over the clip.
        .add_systems(
            PostUpdate,
            (stray::cock, dwellers::listen)
                .after(bevy::app::AnimationSystems)
                .before(bevy::transform::TransformSystems::Propagate)
                .run_if(world_running),
        )
        // The cloud deck hangs on the camera, so it waits for the rig too.
        .add_systems(OnEnter(Screen::Loading), sky::setup.after(rig::setup))
        // The rain follows the camera too (weather v0).
        .add_systems(OnEnter(Screen::Loading), rain::setup.after(rig::setup))
        .add_systems(OnEnter(Screen::Loading), embers::setup.after(rain::setup))
        .add_systems(OnEnter(Screen::Loading), fel_vents::setup)
        // After the deck: the stars hide behind its field.
        .add_systems(OnEnter(Screen::Loading), stars::setup.after(sky::setup))
        .add_systems(
            OnEnter(Screen::Loading),
            (moon::setup, deck::setup).after(sky::setup),
        )
        .add_systems(OnEnter(Screen::Loading), rainbow::setup.after(sky::setup))
        .add_systems(
            OnEnter(Screen::Loading),
            underwater::setup.after(rig::setup),
        )
        // The beds, from the loading screen's first frame at zero. No camera
        // is needed: the pan is computed per start from `Eye` in `pump`.
        .add_systems(OnEnter(Screen::Loading), audio::setup)
        // **The score runs everywhere, which is why it is registered on its
        // own and not with the audio block below.** `sound::music` is a
        // gap-and-intensity director (`reference/AUDIO.md` §8) and the menus
        // are one of the two places it runs: continuous there, four to eight
        // minutes apart in a world. Nothing it touches belongs to a world —
        // no `Net`, no `Eye`, no listener — so it needs no run condition at
        // all, and a music voice is deliberately not a `WorldEntity` so a
        // piece can ring out across the transition.
        .add_systems(Update, audio::music)
        .add_systems(
            OnEnter(Screen::Menu),
            audio::music_mode(crate::sound::music::Mode::Menu),
        )
        .add_systems(
            OnEnter(Screen::Loading),
            audio::music_mode(crate::sound::music::Mode::World),
        )
        // Leaving a shard stops the beds, cuts the voices and resets the step
        // odometer; the music slots are left to ring out (`audio::teardown`).
        .add_systems(OnEnter(Screen::Menu), audio::teardown.after(world_teardown))
        // The sea's caches are one island's depths; the next island's would
        // be read off them until the eye happened to cross a snap cell.
        .add_systems(OnEnter(Screen::Menu), water::teardown.after(world_teardown))
        .add_systems(OnEnter(Screen::Menu), crops::teardown.after(world_teardown))
        .add_systems(
            OnEnter(Screen::Menu),
            far_trees::teardown.after(world_teardown),
        )
        .add_systems(
            OnEnter(Screen::Menu),
            boulders::teardown.after(world_teardown),
        )
        .add_systems(
            OnEnter(Screen::Menu),
            cliffs::teardown.after(world_teardown),
        )
        // The swell runs wherever the world runs — it is a surface, not a
        // streamer, and a sea that froze while the Esc menu was up would
        // resume with a visible jump in every wave. After `stream`: a snap
        // moves the grid centre, and the phases are folded around the centre
        // drawn this frame (`water::fold_phases`). After the weather and the
        // deck it reads, so a dive turns Snell's window on the frame the
        // underwater fog comes in.
        .add_systems(
            Update,
            (
                water::animate
                    .after(water::stream)
                    .after(weather::update)
                    .after(sky::compose)
                    .run_if(world_running),
                water::build_open_map.run_if(world_running),
                // The wakes, off the bodies this frame's stream placed, into
                // the uniform `animate` writes. Ordered against what it reads,
                // not the whole `Stream` set.
                water::lay_wakes
                    .after(bodies::stream)
                    .after(water::stream)
                    .before(water::animate)
                    .run_if(world_placed)
                    .run_if(world_running),
            ),
        )
        // The tree count cap (`reference/FORESTS.md` §8 gate 7): after the
        // streamer has spawned this frame's chunk, before `reband_trees`
        // applies the bands it may move and before a browser reads them.
        .add_systems(
            Update,
            tree::cap_swap
                .after(props::stream)
                .before(quality::reband_trees)
                .run_if(world_running),
        )
        // Bevy 0.18.1 renumbers its `VisibilityRange` table whenever one
        // range changes; this re-extracts every ranged mesh with it, so no
        // tree, bush or pole reads another's range for a frame
        // (`tree::restamp_ranges`). `Last`: after every writer this frame.
        .add_systems(Last, tree::restamp_ranges)
        // WebGL2's tree LOD, by hand: it cannot bind the table
        // `VisibilityRange` dithers by, so no tree part carries one there and
        // this swaps the near pair for the hull by distance (`tree::band`).
        .add_systems(
            Update,
            tree::swap_by_distance
                .after(tree::cap_swap)
                .run_if(|| cfg!(webgl2))
                .run_if(world_running),
        )
        // Input writes what the sim reads, so it runs on the two screens where
        // the player is still *in* the world and nowhere else: a player
        // reading a settings pane must not be swinging an axe.
        //
        // **`Map` is the second screen, and it has to be.** The map is held
        // rather than toggled now, so the player is running while it is up —
        // and `ClientCore::set_input` is a LATCH that `advance` re-emits every
        // tick. Stop feeding it and the body keeps walking on whatever keys
        // were down when the map opened, forever, until the map closes. That
        // was already a live bug on the `M` toggle (`pause::enter` and
        // `death::enter` both zero the latch on their way in; `map::enter`
        // never did) and a hold would have made it the common case instead of
        // the odd one. Keeping `gather` alive fixes it at the source: the
        // latch stays honest, and letting go of `W` stops the body.
        //
        // Only `gather`. `verbs::keys` and the ghost stay `InWorld`, so no
        // door opens and nothing is placed while the map is up.
        .add_systems(
            Update,
            input::gather
                .before(input::place_eye)
                .run_if(in_state(Screen::InWorld).or(in_state(Screen::Map))),
        )
        // The in-world verbs. `InWorld` for the same reason `gather` is: every
        // one of them spends something, and a player reading a settings pane
        // asked for none of it. `keys` runs AFTER `resolve` so the press acts
        // on the pick the prompt is currently showing — resolving twice is how
        // a prompt and its verb come to disagree.
        .add_systems(
            Update,
            (verbs::resolve, verbs::keys)
                .chain()
                .after(input::place_eye)
                .run_if(in_state(Screen::InWorld)),
        )
        // A heal on another player the sim refused puts its wrap away. On
        // the drain's run condition and after it, so each frame's refusals
        // are read once.
        .add_systems(
            Update,
            verbs::wrap_refused.after(feed::drain).run_if(world_running),
        )
        // Electricity (`sim_core::power`): the wire tool acts on this frame's
        // pick, and the cables redraw when the wires move.
        .add_systems(
            Update,
            (wires::tool, wires::guide, wires::draw)
                .after(verbs::resolve)
                .run_if(in_state(Screen::InWorld)),
        )
        // `keys` stops with the screen, so the give hold it times is dropped
        // on the way out rather than resumed, half-run, on the way back.
        .add_systems(OnExit(Screen::InWorld), verbs::drop_give_hold)
        // The build ghost. `track` before `place_key` for the same reason
        // `verbs::resolve` precedes `verbs::keys`: the click commits what is
        // drawn, so the drawing has to be this frame's.
        .add_systems(
            Update,
            (
                ghost::height_keys,
                ghost::track,
                ghost::deploy_track,
                ghost::place_key,
                ghost::deploy_key,
                // A seed in hand: the bed spot or the open ground the click
                // plants, and the click.
                farm_ghost::plant_ghost,
                // After `verbs::resolve` has answered what is aimed at, and
                // before the click that acts on it.
                highlight::track,
            )
                .chain()
                .after(input::place_eye)
                .run_if(in_state(Screen::InWorld)),
        )
        // Everything else runs wherever the world exists — loading, playing,
        // paused, or reading settings from the pause menu. `place_eye` pumps
        // the session, and a session that stops being read is a connection
        // that stalls and then teleports on resume.
        //
        // **`place_eye` pumps unconditionally; everything downstream waits
        // to be placed.** The two halves are gated differently on purpose:
        // pumping is how the snapshot that does the placing arrives, so a
        // condition that stopped it would be a deadlock, while every system
        // in `Stream` reads `Eye::pos` and would otherwise stream the world
        // origin (`world_placed`). The chain is what makes the condition
        // read this frame's pump rather than the previous frame's.
        .add_systems(
            Update,
            (
                input::place_eye,
                (
                    (
                        terrain_mesh::stream,
                        depot::spawn,
                        landmarks::spawn,
                        poles::spawn,
                        (town::spawn, ziggurat::spawn, lab::spawn),
                    ),
                    // The sea re-centres like a ring does, and for the same
                    // reason: it reads `Eye::pos`, so it belongs where the
                    // other things that read it are.
                    water::stream,
                    props::stream,
                    // The full sweep is `fellables x harvested_len` with a
                    // linear-scan membership test, so it runs on the frames
                    // the wire moved the set; `harvest_new` is the half a
                    // bit cannot cover, and costs an empty query otherwise.
                    // `harvest_new` first: a part that ARRIVES felled lies
                    // where it fell (`props::apply_fell_added`), and the sweep
                    // must not see it first and topple it again.
                    props::harvest
                        .run_if(props::harvest_changed)
                        .after(props::harvest_new),
                    props::harvest_new.after(props::stream),
                    // After `harvest`, which owns the discrete transition and
                    // arms the topple this integrates. Reversed, a tree would
                    // spend one frame at the pose the previous chop left it.
                    props::fall.after(props::harvest).after(props::harvest_new),
                    clutter::stream,
                    // Reconciles the whole piece/deploy/bag mirror, which is
                    // the right shape and the wrong cadence: it now runs only
                    // on frames the wire said something about what it draws.
                    structures::stream.run_if(structures::structures_changed),
                    // **`.after(feed::drain)`, like every other reader of a
                    // drained fact.** A swing lives for exactly the frame it
                    // was drained on, so a body that streams before the
                    // drain reads last frame's swings and misses this
                    // frame's — a dropped arc nothing would report.
                    (
                        bodies::stream,
                        (own_shadow::stream, own_shadow::hold).chain(),
                    )
                        .after(feed::drain),
                    // The heli is the roster's last slot and the town's
                    // sentries the four below it, which `mobs::stream`
                    // leaves to `heli::stream` and `sentry::stream`.
                    (
                        mobs::stream,
                        heli::stream,
                        beacons::stream,
                        coffer::stream,
                        star::stream,
                        beacons::crate_words.after(beacons::stream),
                        beacons::within,
                        sentry::stream.after(feed::drain),
                    ),
                    // The legs read the gait `mobs::stream` just advanced.
                    mobs::trot,
                    rig::follow_eye,
                    // The HUD's numbers, then how fast its bars move to them.
                    (
                        hud::update,
                        hud::vital_motion,
                        hud::hotbar_pop,
                        hud::slot_keys,
                    )
                        .chain(),
                    // The feedback surface. Under `world_running` rather than
                    // `InWorld`: a refusal that arrived while the Esc menu was
                    // up is still owed to the player, and a ring nobody drains
                    // is a ring that overflows and drops the newest.
                    // Paired into one element on purpose: the tuple below is
                    // at Bevy's twenty-one limit, and these two are the halves
                    // of one fact — `feedback` latches the blow, `hurt_arc`
                    // draws where it came from, `hit_number` says how hard.
                    (hud::feedback, hud::hurt_arc, hud::hit_number),
                    // The pinned readout: `Feed`'s second HUD reader,
                    // which the drain architecture exists to make free
                    // (`feed.rs` — a reader borrows, only the drain pops).
                    hud::readout,
                    // The centre prompt, the compass tape, then the marks
                    // riding under it, then the crop readout.
                    (
                        hud::prompt,
                        hud::compass,
                        // In order: the last parts what the others placed.
                        (
                            hud::compass_pins,
                            hud::beacon_pins,
                            hud::death_mark,
                            hud::spread_marks,
                        )
                            .chain(),
                        hud::plant_info,
                    ),
                    // The netcode readout under the build stamp. Reads the
                    // predictor's own counters, which until now were computed
                    // every snapshot and displayed nowhere — see `NetLine`.
                    (hud::net_line, hud::conn_warn),
                    // F3: draw what the SIM blocks over what the client
                    // draws. F4: the two top-left diagnostics. Neither is a
                    // gate or a probe — they do nothing until a person
                    // presses the key.
                    //
                    // **Nested, and it has to be.** Bevy implements
                    // `IntoScheduleConfigs` for tuples up to 20 elements and
                    // this set reached exactly 20; a 21st resolves to no
                    // `in_set` method at all, and the error names a
                    // twenty-one-field tuple rather than the system that
                    // overflowed it. Grouping the keypress-driven three keeps
                    // the outer arity where the trait can still see it.
                    (
                        hud::toggle_diagnostics,
                        collider_debug::toggle,
                        collider_debug::draw,
                    ),
                    // The keypad's small panel, beside the prompt that
                    // goes quiet while it is up. HUD, not `panels::` — it
                    // must not grab the pointer, so it runs on a capture
                    // build too (where the pad simply never opens).
                    // Fires light the ground beside them. Reads the lit set
                    // `EV_OVEN` already puts in `ClientCore`; no wire change.
                    (
                        structures::fire_lights,
                        structures::lamp_lights,
                        // Another player's torch, under the same night eye.
                        bodies::light_flames.after(bodies::stream),
                        town::dress,
                        landmarks::dress,
                        town::lamps,
                        landmarks::lamps,
                        town_signs::build,
                        town_signs::machines,
                        // THE GATE's casino: the stand, the cabinets, the
                        // wheel turning on the shard's clock.
                        (casino::spawn, casino::spin, casino::lights).chain(),
                        // THE GATE's guards, walked off the server's clock.
                        guards::spawn,
                        guards::walk,
                        // Its shopkeepers: Rust's, greeting and serving.
                        (keepers::spawn, keepers::act.after(feed::drain)).chain(),
                        ziggurat::dress,
                        (ziggurat::doors, lab::doors, lab::heard, lab::lamps),
                        // The sealed vaults' steel, shut until the Gate opens.
                        (vault::fit, vault::swing, vault::forget_emptied),
                        // The works' terminals (`ARC.md` F1): stood up as
                        // their rows arrive, lit by their state.
                        (works::spawn, works::light, works::animate).chain(),
                        // Speakers, stones and dials (`ARC.md` F5–F7).
                        (lore::spawn, lore::dials, lore::carve, lore::offer_marks).chain(),
                    ),
                    (hud::pad_overlay, hud::lift_announce),
                )
                    .in_set(Stream)
                    .run_if(world_placed),
            )
                .chain()
                .run_if(world_running),
        )
        // The far treeline's cards: after the prop rings, so the card mask
        // reads this frame's chunks and a card never stands beside its tree.
        .add_systems(
            Update,
            far_trees::stream
                .after(props::stream)
                .in_set(Stream)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // The crops (farming v2): noted on every frame the plant set moved,
        // drawn on the next one the world is placed for.
        .add_systems(
            Update,
            crops::note_plants.after(feed::drain).run_if(world_running),
        )
        // The crops' generated models, taken up as they finish loading.
        .add_systems(Update, crops::ready_models.before(crops::stream_crops))
        .add_systems(
            Update,
            crops::stream_crops
                .run_if(crops::crops_changed)
                .after(crops::note_plants)
                .in_set(Stream)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // Foliage: the swap after the streamers that spawn trees, bushes and
        // grass, so a new plant never draws a frame without its sway; the
        // wind and trails after the weather they read.
        .add_systems(
            Update,
            (
                foliage::swap
                    .after(props::stream)
                    .after(clutter::stream)
                    .after(crops::stream_crops),
                foliage::update.after(weather::update),
            )
                .in_set(Stream)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // The rock formations wear the near ground's material, which the
        // terrain streamer builds.
        .add_systems(
            Update,
            boulders::stream
                .after(terrain_mesh::stream)
                .in_set(Stream)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // The cliff ledges wear it too (`cliffs.rs`).
        .add_systems(
            Update,
            cliffs::stream
                .after(terrain_mesh::stream)
                .in_set(Stream)
                .run_if(world_placed)
                .run_if(world_running),
        )
        // **The one `pop_*` call site in the client.** `hud::feedback`
        // (inside `Stream`) and `audio::feed` (after it) both want this
        // frame's hits, toasts and refusals, and the core hands each fact
        // over exactly ONCE — so when both popped, the HUD drained every ring
        // and the game fell silent, with no conflict and no failing test to
        // say so. `feed::drain` fills a resource both read immutably;
        // `render/feed.rs` has the account. It is gated on `world_running`
        // rather than `world_placed` because a ring nobody drains overflows,
        // which is the reason `hud::feedback` gives for its own placement.
        //
        // **Ordered against the pump explicitly, both edges.** `place_eye`
        // pumps the session (rings filled, `applied` word raised), the drain
        // takes word and rings in one move, `Stream`'s readers see one
        // coherent frame. Until 2026-08-15 only `.before(Stream)` was stated
        // and drain-after-pump held by insertion order alone; the other
        // schedule splits the word from the facts across frames, and a
        // reader latching a stale `applied` bit beside freshly-pumped state
        // reports one fact twice — the consume rings took the data off the
        // latch for exactly that collapse, and the latched facts that remain
        // (`struct_hit`, `charge_placed`, `stock`, `last_drink`) still live
        // on the word being the same frame's as the fields.
        .add_systems(
            Update,
            feed::drain
                .after(input::place_eye)
                .before(Stream)
                .run_if(world_running),
        )
        // The local gun's shot and its kick (guns v1): after the trigger is
        // decided and before the feed drains, so every reader of the shot
        // sees it on the frame it was fired.
        .add_systems(
            Update,
            (mods::view, gunfeel::predict, mods::draw)
                .chain()
                .after(input::gather)
                .before(input::place_eye)
                .run_if(world_running),
        )
        // The craft clock, the craft bar and the item notices over the
        // vitals. After the drain: the clock restarts on this frame's
        // `CraftQ` and the notices read this frame's gathers. The clock is
        // first, so both clock readers (this bar and the craft panel's
        // queue strip) draw the same second.
        .add_systems(
            Update,
            (hud::craft_clock, hud::craft_bar, hud::pickups)
                .chain()
                .after(feed::drain)
                .run_if(world_running),
        )
        .add_systems(
            Update,
            arc_hud::update.after(feed::drain).run_if(world_running),
        )
        // The crawl's screen (wounded v0): the vignette and the two numbers.
        // After the drain for `bodies::stream`'s reason — it reads this
        // frame's `Feed::wounded` — and under `world_running` rather than
        // `InWorld` so a fall that lands with the Esc menu up still starts
        // the clock. Not in the `Stream` tuple, which is at Bevy's limit.
        .add_systems(
            Update,
            wounded::overlay
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !filming),
        )
        // The red rim on a blow (`hurt_flash.rs`), off the same drained feed.
        .add_systems(
            Update,
            hurt_flash::flash
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !filming),
        )
        .add_systems(
            Update,
            fel_rim::rim_drive
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !filming),
        )
        // The cold's frost on the frame (`frost.rs`). HUD, so not on a plate
        // run or a film.
        .add_systems(
            Update,
            frost::drive
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !plate && !filming),
        )
        // The rig follows the server's clock (day/night v0). After the
        // drain so it reads this frame's tick estimate, not last frame's.
        .add_systems(
            Update,
            rig::day_night.after(feed::drain).run_if(world_running),
        )
        .add_systems(
            Update,
            (
                moon::drive.after(sky::compose),
                deck::drive.after(rig::day_night),
            )
                .run_if(world_running),
        )
        // The blight's moment (`render/blight.rs`): after the drain, for the
        // tick it reads, and before the weather and the streamers, which read
        // the depth.
        .add_systems(
            Update,
            blight::update
                .after(feed::drain)
                .before(weather::update)
                .before(Stream)
                .run_if(world_running),
        )
        // The rainbow, off this frame's sun and rain.
        .add_systems(
            Update,
            rainbow::drive.after(weather::update).run_if(world_running),
        )
        // Crows over the dead (the reference's Nov 2026 flocks): the bags and
        // blasts this frame's drain delivered.
        .add_systems(
            Update,
            crows::drive.after(feed::drain).run_if(world_running),
        )
        // The weather (weather v0): read after the drain and before the rig
        // lights the frame from it; the deck is composed after both.
        .add_systems(
            Update,
            (
                weather::update.after(feed::drain).before(rig::day_night),
                sky::compose.after(rig::day_night),
                rain::drive.after(weather::update),
                embers::drive.after(weather::update),
                boulders::spire_glow.after(weather::update),
                stars::drive.after(sky::compose),
                underwater::drive.after(rig::day_night),
                hud::exposure,
                // THE GATE's rules on screen: in and out of the zone, a
                // sentry's lock, a holstered click. After the drain, for the
                // lock it reads.
                hud::gate_watch.after(feed::drain),
                // Your torch burning out: a hiss and a line.
                viewmodel::torch_watch.after(feed::drain),
                // A deployable's damage band, drawn on its material.
                structures::deploy_hurt.after(structures::stream),
                // A dropped stack flying out of a hand (v114), on the
                // clock the drain just read, spawned by `stream`.
                loot::fly.after(structures::stream).after(feed::drain),
                // Regrowing trees (tree growth v0), after this frame's
                // harvested set is in and after `props::harvest` has stood a
                // respawned trunk up — before it, a sapling would stand one
                // frame at the size its tree fell at.
                props::grow.after(feed::drain).after(Stream),
            )
                .run_if(world_running),
        )
        // THE GATE's title card, on the way in and out. HUD, so not on a
        // plate run.
        .add_systems(
            Update,
            title_card::card
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !plate),
        )
        // The achievement popup, top right. HUD, so not on a plate run.
        .add_systems(
            Update,
            achievement::popup
                .after(feed::drain)
                .run_if(world_running)
                .run_if(move || !plate),
        )
        // Audio runs AFTER the streamers and `pump` runs last of all: every
        // producer must have had its say before the mixer resolves the frame,
        // or a cue requested by a system scheduled later is heard a frame
        // late. `fell` in particular reads the change detection that
        // `props::harvest` writes inside `Stream`.
        .add_systems(
            Update,
            (
                // `water` first of the audio systems: it resolves the frame's
                // snapshot, and both `bed` and `pump` scale everything they
                // do by it.
                audio::water,
                audio::feed,
                // The matter struck, at the point it was struck — off the
                // contact list the debris is thrown from, and after both
                // systems that fill it: the resolver, and the gun's far-miss
                // contacts, which otherwise landed after this read on some
                // frames and made no sound.
                audio::impacts
                    .after(impact::contacts)
                    .after(fx::gun::shots)
                    .after(impact::snap),
                // The bat's tung over the same contacts (Triple T).
                audio::tungs,
                // The second positional cue: placements off the feed's
                // broadcast-only ring (the join-flood guard is the core's).
                audio::place,
                audio::hurt,
                audio::steps,
                // Everyone else's, off the interpolated bodies `Stream`
                // just moved — positional, culled by the mixer's falloff.
                audio::remote_steps,
                // …and their arms. Same slice `bodies::stream` animates
                // from, same transform it just wrote.
                audio::remote_swings,
                // …their deeds the server says were heard (a reload, a meal,
                // a lid), and what the snapshot already says their hands and
                // feet did (a draw, a landing).
                audio::remote_heard,
                audio::far_reports,
                audio::remote_hands,
                // …and every shot in earshot, at the shooter. Same slice,
                // and after it for the same reason: the transform this
                // reads is the one `bodies::stream` just wrote.
                audio::shots,
                audio::fell,
                // The herd's voices, off the animals `mobs::stream` just
                // moved — a snort, a howl or a growl, by species and range.
                audio::voices,
                // The interface: the click, the hover tick, the panels' own.
                (audio::ui_click, audio::ui_hover, audio::panel_sounds).chain(),
                audio::hands,
                // The counter after the blight's moment is read, beside the
                // fires (the tuple is at Bevy's limit).
                (
                    audio::fires,
                    audio::geiger.after(blight::update),
                    audio::heartbeat,
                )
                    .chain(),
                audio::bed,
                audio::pump,
            )
                .chain()
                .after(Stream)
                .run_if(world_running),
        );

        // The deck's shadows on the land, off the weather they are read from
        // (`cloud_shadow.rs`). Native only, as the module is.
        #[cfg(not(target_arch = "wasm32"))]
        app.add_systems(Startup, cloud_shadow::init).add_systems(
            Update,
            cloud_shadow::drive
                .after(weather::update)
                .run_if(world_running),
        );

        // Camera shake (`shake.rs`): after the camera is rewritten from `Eye`
        // and the frame's contacts are resolved, before the audio chain takes
        // this frame's thunder off the queue. Not on a capture, a plate or a
        // film: their frames are gates.
        // The camera rides the drawn swell (`water::ride`): after it is
        // rewritten from `Eye`, and after the swell is advanced. A film's too,
        // which only lifts it clear of a crest: the sea's face test needs the
        // camera above the drawn sea whenever the eye is above the line.
        app.add_systems(
            Update,
            water::ride
                .after(rig::follow_eye)
                .after(water::animate)
                .run_if(world_placed)
                .run_if(world_running),
        );
        if self.capture.is_none() && !filming && !plate {
            app.init_resource::<shake::Shake>().add_systems(
                Update,
                shake::apply
                    .after(rig::follow_eye)
                    .after(water::ride)
                    .after(impact::snap)
                    .before(audio::water)
                    .run_if(world_placed)
                    .run_if(world_running),
            );
        }

        // ---- the menus -----------------------------------------------
        // **Not on a capture run**, and that is a rule rather than a
        // convenience: a probe harness that could open a panel is a visual
        // gate whose frames depend on which key was last pressed. The cost
        // is that nothing photographs these panels — the same missing menu
        // vantage `NOW.md` §0v already names, now owed twice.
        if self.capture.is_none() && !filming {
            panels::register(app);
            chat::register(app);
            voice::register(app);
            faces::register(app);
            friends::register(app);
            #[cfg(not(target_arch = "wasm32"))]
            dms::register(app);
            profile::register(app);
            contacts::register(app);
            paint::register(app);
            team::register(app);
            // ---- the screenshot key ----------------------------------
            // **Not on a capture run either**, and for the same reason one
            // line up: the probe harness spawns its own `Screenshot`
            // entities on a fixed schedule, and a second writer of the same
            // frame is a gate whose frames depend on which key was pressed.
            //
            // No state gate, unlike almost everything else here. The menu,
            // the map and the death screen are all worth photographing, and
            // a key that works on four screens out of nine is a key a player
            // has to remember the rules for.
            app.init_resource::<shot::Shots>()
                .add_systems(Update, shot::take);
            // ---- the clip key ----------------------------------------
            // Beside the screenshot's, for its reasons: a player's key, no
            // state gate beyond having a world to clip.
            app.add_systems(Update, clip::take);

            // ---- the report key --------------------------------------
            // **Not on a capture run either**, and for the screenshot key's
            // reason exactly: filing a report shoots the frame, and a probe
            // harness with a second writer of the same frame is a gate whose
            // frames depend on which key was pressed. Registered after it so
            // the two systems are declared where a reader expects the pair.
            report::register(app);

            // ---- discord rich presence -------------------------------
            // **Not on a capture run either**, and this one is the
            // strongest case of the three: the probe would open a socket to
            // whatever Discord happens to be running on the box, which is a
            // gate whose behaviour depends on who is logged in.
            //
            // Registers nothing at all unless `GATES_DISCORD_APP_ID` names
            // an application — dark is the shipping default, because the
            // application is an operator act and there is no id in this
            // tree (`crate::discord`).
            if presence::register(app) {
                info!("discord presence: live");
            }
        }

        if let Some(dir) = &self.capture {
            let _ = std::fs::create_dir_all(dir);
            // The log `capture::log_layer` started under `LogPlugin`, which
            // built first; absent if nothing installed it.
            let log = app
                .world()
                .get_resource::<capture::CaptureLog>()
                .cloned()
                .unwrap_or_default();
            let cap = capture::Capture::new(dir.clone(), log);
            // On disk before the first frame, so a run that hangs anywhere
            // from here on still leaves a manifest, and never the last run's.
            cap.begin();
            app.insert_resource(cap);
            // Ahead of `gather`, because it owns the view on a capture run
            // and `gather` must not fight it for the same frame. Gated on
            // `world_running` rather than on `InWorld`: a capture run now
            // opens on `Loading` like every other connected start, and this
            // has to keep aiming at the first vantage while the rings fill —
            // those are the frames that warm the pipelines the shots are
            // taken on.
            app.add_systems(
                Update,
                capture::drive.before(input::gather).run_if(world_running),
            );
        }

        // The film: set the world's speed before `Time` advances, feed the
        // tape ahead of the pump, aim after the pump put the eye where the
        // recorder stood, and end the frame after the mix is flushed.
        if filming {
            app.insert_resource(input::Look {
                frozen: true,
                ..default()
            })
            .add_systems(First, film::steer.before(bevy::time::TimeSystems))
            .add_systems(
                Update,
                (
                    film::feed.before(input::place_eye),
                    // Before the drain too: everything after it (the
                    // weather's Verdigris depth, the shelter) reads `Eye`,
                    // and unordered it read the recorder's spot on some
                    // frames and flashed its sky into the shot.
                    film::aim
                        .after(input::place_eye)
                        .before(feed::drain)
                        .before(Stream),
                    film::lens.after(film::aim),
                    film::dark_boot,
                )
                    .run_if(world_running),
            );
            #[cfg(not(target_arch = "wasm32"))]
            app.add_systems(
                PostUpdate,
                film::roll.after(audio_out::flush).run_if(world_running),
            );
            #[cfg(target_arch = "wasm32")]
            app.add_systems(
                PostUpdate,
                (
                    film::roll.after(film::flush).run_if(world_running),
                    film::post.after(film::roll),
                ),
            );
        }
    }

    /// The device exists from here (`RenderPlugin::finish` put it in the
    /// main world), so what it can bind is read now: before `rig::setup`
    /// spawns the camera and `quality::apply` resolves a tier against it.
    fn finish(&self, app: &mut App) {
        let Some(device) = app
            .world()
            .get_resource::<bevy::render::renderer::RenderDevice>()
        else {
            return;
        };
        use bevy::render::render_resource::WgpuFeatures;
        let limits = device.limits();
        let features = device.features();
        let caps = quality::GpuCaps {
            sampled_textures: limits.max_sampled_textures_per_shader_stage,
            storage_textures: limits.max_storage_textures_per_shader_stage,
            float32_filterable: features.contains(WgpuFeatures::FLOAT32_FILTERABLE),
            rg11b10_renderable: features.contains(WgpuFeatures::RG11B10UFLOAT_RENDERABLE),
            dual_source_blending: features.contains(WgpuFeatures::DUAL_SOURCE_BLENDING),
        };
        quality::set_gpu_caps(caps);
        let tier = quality::effective(quality::default_gfx());
        info!(
            "gpu: {caps:?}; the default tier draws ao {:?}, taa {}, bloom {}",
            tier.ao, tier.taa, tier.bloom
        );
        #[cfg(all(target_arch = "wasm32", not(webgl2)))]
        web::watch_gpu(device.wgpu_device());
        // A browser keeps no settings file, so its default IS the session:
        // resolved again against the caps, the screen names the preset it
        // is on rather than reading CUSTOM.
        #[cfg(target_arch = "wasm32")]
        if let Some(mut s) = app.world_mut().get_resource_mut::<Settings>() {
            s.gfx = quality::effective(s.gfx);
        }
        // A capture or a film draws the frame it was asked for, whatever
        // box it runs on (CI's is often a software rasterizer).
        #[cfg(not(target_arch = "wasm32"))]
        let filming = app.world().contains_resource::<film::Film>();
        #[cfg(target_arch = "wasm32")]
        let filming = false;
        if self.capture.is_none() && !filming {
            potato::at_boot(app);
        }
    }
}

/// The splash, the menu and the connect screen — every screen a player sees
/// BEFORE there is a world, and every one of them desktop-only.
///
/// Lifted out of `build` whole so the browser cut is one decision at one call
/// site. Each system here reaches something a page does not have: `boot`
/// greets a local launcher over a unix socket, `menu` fetches a shard list
/// over a blocking one and owns the tokio runtime the connect future runs on,
/// and `hub` opens links through the launcher.
#[cfg(not(target_arch = "wasm32"))]
fn add_desktop_front_end(app: &mut App) {
    // ---- the boot splash -----------------------------------------
    // The first screen a double-click gets. `update` is the only system
    // that can leave it, and it leaves on observable state — see `boot`.
    app.add_systems(OnEnter(Screen::Boot), (boot::begin_greet, boot::setup))
        .add_systems(OnExit(Screen::Boot), boot::teardown)
        .add_systems(Update, boot::update.run_if(in_state(Screen::Boot)));

    // ---- the menu ------------------------------------------------
    // `world_teardown` first: entering the menu from a live world is the
    // disconnect path, and the menu must not be built over a world that
    // is still drawing behind it.
    app.add_systems(
        OnEnter(Screen::Menu),
        (
            world_teardown,
            menu::begin_fetch,
            friends::on_menu,
            menu::setup,
        )
            .chain(),
    )
    .add_systems(OnExit(Screen::Menu), ui::despawn_all::<menu::MenuRoot>)
    .add_systems(
        Update,
        (
            menu::poll_fetch,
            // Your platform name and picture for the identity chip.
            menu::my_face,
            // The title manifest, beside the shard list: both are
            // documents a menu waits on, both raise a dirty flag, and
            // `menu::rebuild` at the end of this chain is the one redraw.
            hub::poll,
            // The store and this wallet's skins, for INVENTORY and ITEM
            // STORE: the same documents the browser page reads.
            locker::poll,
            // The count half, after the list half: `poll_fetch` is what
            // creates the rows a poll addresses by index, and both raise
            // the one `dirty` flag `rebuild` below acts on.
            menu::begin_status_poll,
            menu::poll_status,
            ui::wheel,
            menu::nav_hover,
            menu::drift,
            menu::click,
            menu::keys,
            menu::take_pick,
            // Last, so a click, a keystroke and a landed fetch all reach
            // the screen on the frame they happen rather than the next.
            menu::rebuild,
        )
            .chain()
            .run_if(in_state(Screen::Menu)),
    )
    .add_systems(
        OnEnter(Screen::Connecting),
        (menu::begin_connect, menu::connecting_screen),
    )
    .add_systems(
        OnExit(Screen::Connecting),
        ui::despawn_all::<menu::MenuRoot>,
    )
    .add_systems(
        Update,
        menu::poll_connect.run_if(in_state(Screen::Connecting)),
    );
}
