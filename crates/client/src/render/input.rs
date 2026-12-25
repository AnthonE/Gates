//! Keyboard and mouse into `ClientCore::set_input`, and the eye out of the
//! predictor.
//!
//! **The one door.** This is the only place in the render path that writes
//! anything the sim will read, and it writes exactly one thing: an input
//! frame. Everything else in `render/` is a pure read of the core or of
//! `sim_core`.
//!
//! Quantization is the browser's, to the bit, because **both sides must
//! quantize or prediction drifts by rounding** (`CLAUDE.md` traps, the
//! quantize-both-sides law): yaw is a `u16` where 0 faces +Z and increasing
//! turns toward +X, pitch is a `u8` with 128 level, and the move axes are
//! `i8`.
//!
//! **The signs are not this file's to choose.** Which way a mouse push and a
//! strafe key point is [`crate::look`]'s, because both were inverted and the
//! arithmetic that says so has to be callable without a window. This file
//! reads keys and calls that module; it does not know which way is right.
//!
//! ## Two angles, and which one everything reads
//!
//! Free look (hold `Left Alt`) is the only thing in this client that lets the
//! camera point somewhere the body is not. It is implemented as a strict
//! split rather than a mode flag consulted in several places, because the
//! failure it invites is a crosshair that disagrees with the server:
//!
//! - **[`Look::yaw`] / [`Look::pitch`] are the BODY's.** They go on the wire,
//!   and every question with a sim answer in it reads them — `set_input`
//!   here, `verbs::resolve`'s pick, the build ghost, the compass strip, the
//!   map's bearing. Free look does not move them at all.
//! - **[`Look::free_yaw`] / [`Look::free_pitch`] are the head's offset**, and
//!   exactly one line adds them to anything: [`place_eye`], on the way into
//!   [`Eye`], which is what the camera and the listener are drawn from.
//!
//! So the invariant is checkable by grep rather than by reasoning: a reader of
//! `Look` follows the body, a reader of `Eye` follows the head, and there is
//! no third case. A capture run pins `frozen`, which disables the mode
//! outright and leaves `place_eye`'s sum an identity — the visual frames
//! cannot move because of this.

use bevy::input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit};
use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};
use sim_core::input::{
    BTN_AIM, BTN_ASSIST, BTN_CROUCH, BTN_JUMP, BTN_LIGHT, BTN_PRIMARY, BTN_SPRINT,
};

use crate::look::{self, FREE_LOOK_YAW_LIMIT, MOUSE_RAD_PER_PX, PITCH_LIMIT};

use super::binds::{Action, Binds, HOTBAR};
use super::{Eye, Net, EYE_HEIGHT};

/// Free-running view angles, radians. Not sim state: the sim gets the
/// quantized copy below and this is what the camera is drawn from.
///
/// **[`Look::yaw`] and [`Look::pitch`] are the BODY's**, and that is the whole
/// of the free-look design. Everything that talks to the sim — `set_input`
/// below, `verbs::resolve`'s pick, the build ghost — reads those two and is
/// therefore untouched by free look and cannot drift from what the server
/// will do. The head's offset lives in the two fields under them and is added
/// in exactly once, by [`place_eye`], on its way to the camera.
#[derive(Resource, Default)]
pub struct Look {
    pub yaw: f32,
    pub pitch: f32,
    /// The head's yaw offset from the body while free look is held, radians.
    /// Zero whenever it is not.
    pub free_yaw: f32,
    /// The head's pitch offset from the body while free look is held.
    pub free_pitch: f32,
    /// Set by capture mode, which drives the view itself.
    pub frozen: bool,
}

pub use crate::look::{pitch_u8, yaw_u16};

// Ten sources and two `Local`s. Every source is distinct: the session, the
// free view, the cursor, the settings, two input maps, the accumulated motion,
// the accumulated scroll, the sound queue, whether a panel has the pointer,
// and where a swing goes. The two locals are the pointer's edge memory — see
// the cursor block.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn gather(
    mut net: NonSendMut<Net>,
    mut look: ResMut<Look>,
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    // Paired with the zoom because this system is at Bevy's sixteen.
    (settings, zoom, bite, crown): (
        Res<super::settings::Settings>,
        Option<Res<super::viewmodel::DrawZoom>>,
        Option<Res<super::verbs::Bite>>,
        Option<Res<super::crown::Crown>>,
    ),
    aimed: Option<Res<super::verbs::Aimed>>,
    screen: Option<Res<State<super::Screen>>>,
    (keys, binds): (Res<ButtonInput<KeyCode>>, Res<Binds>),
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    // `Option`, because a capture run does not register the menus at all —
    // and a probe harness that could open one is a gate whose frames depend
    // on a keystroke (`render/panels/mod.rs`).
    ui: Option<Res<super::panels::Ui>>,
    // Same shape as `ui`, and the same reason it is optional: a capture run
    // registers neither.
    chat: Option<Res<super::chat::Chat>>,
    reports: Option<Res<super::report::Reports>>,
    // The inverse of the two above: present ONLY on a capture run, absent in
    // every player's client. `capture::drive` runs `.before` this system, so
    // the intent read here was decided this frame and not last one.
    cap: Option<Res<super::capture::Capture>>,
    // The door keypad takes the digits while it is up (`verbs::keypad_keys`)
    // and deliberately grabs no pointer, so nothing above sees it.
    pad: Option<Res<super::verbs::Pad>>,
    // The pointer's memory across frames. A `Local` holding a pure type from
    // `ui::` rather than loose booleans, for that module's reason: the defect
    // it fixes is a SEQUENCE, and a sequence inside a system can only be
    // checked by a windowed run.
    mut pointer: Local<crate::ui::pointer::Pointer>,
) {
    // **A spectator seat drives nothing** (wire v73): no input frame, no look,
    // no pointer lock. The core would ignore `set_input` anyway
    // (`ClientCore::spectator`); returning here keeps the mouse free, since a
    // watcher has nothing to aim, and keeps every key a player binds from
    // doing anything a watcher could mistake for control.
    if net.session.watching.is_some() {
        return;
    }
    // An in-game panel owns the pointer while it is up: the cursor comes
    // back, the view stops turning, and the movement axes go to zero. A
    // player dragging an item across a container is not also walking into a
    // wall — and the alternative, sending the keys anyway, means every letter
    // typed into the search box is also a step.
    //
    // **The panels are the only pointer owner left in this file.** The Esc
    // menu is a whole `Screen` and `gather` does not run on it; a panel is
    // drawn over a running world, so the world's own input has to stand down
    // while one is open, and this is where that happens.
    // **The chat composer counts.** Without it, typing "we should build here"
    // walks you forward, swings twice, eats whatever is in slot 3 and opens
    // the inventory. A text field is a text field whether it is inside a
    // panel or floating over the world.
    let panel_open = ui.map(|u| u.panel.grabs_pointer()).unwrap_or(false)
        || chat.map(|c| c.open()).unwrap_or(false)
        || reports.map(|r| r.open).unwrap_or(false);

    // **Free look: the head turns and the body does not.** Held `Left Alt`
    // parks the wire angles where they are and spends the mouse on a camera
    // offset instead, so a player can look over a shoulder while still
    // running — and, the half that matters, while still aiming where the body
    // faces. That is not a compromise forced by the wire; it is what the verb
    // means. A free look that moved the aim would just be a slower look.
    //
    // **The rule is one line: everything that talks to the sim reads the
    // body, and only the camera reads the head.** `Look`'s header states
    // which fields are which, and `place_eye` is the single place the offset
    // is added in.
    //
    // Not frozen (a capture run drives the view itself) and not while a panel
    // owns the pointer. The offset is dropped the instant any of that stops
    // being true, so releasing returns the view to the body rather than
    // stranding a player looking sideways with no key held.
    let free = !look.frozen && !panel_open && binds.pressed(Action::FreeLook, &keys, &mouse);
    if !free {
        look.free_yaw = 0.0;
        look.free_pitch = 0.0;
    }

    // Pointer lock on click — the browser client's contract, which players
    // already know from every other game. **Releasing it on Escape is no
    // longer here**: Escape opens the Esc menu (`pause::open`), and that
    // screen owns letting the pointer go and taking it back, because a
    // released pointer with no menu under it was a state the player could not
    // tell from a hang. A panel is the same rule one level down — it releases
    // the pointer because it has something under it to click.
    //
    // **And it has to TAKE IT BACK, which is what this block was missing.**
    // Reported by the operator, 2026-08-16, on the build wheel: *"used the
    // window to pick pieces and close it my mouse was still up and i couldnt
    // look around right without clicking"*. The release above had no matching
    // restore anywhere, so the only route back to mouse-look was the
    // `just_pressed(Left)` arm at the top — and with a building plan in hand
    // that click **places a piece**. The workaround for a stuck cursor was to
    // build something.
    //
    // The other two pointer owners already got this right and are the
    // precedent rather than an invention: `chat::close` re-locks with the
    // comment *"so getting out of chat does not need a click that would also
    // swing the axe"*, and `pause` takes it back on resume. Panels were the
    // one release in the client with no partner.
    //
    // **Restored on the edge, and only if the player had it.** A fresh world
    // is uncaptured until the first click — the contract the settings screen
    // advertises as *"click to capture the pointer"* — so opening and closing
    // a panel before ever clicking must not silently capture it.
    //
    // The whole decision is `ui::pointer::Pointer::step`, which is pure and
    // enumerates its transitions in a test. This block does exactly what it
    // is told and knows nothing about the rule.
    //
    // **Stepped before the window is asked for, not inside the `if let`.**
    // The state machine tracks an edge, so it has to advance on every frame
    // this system runs — including a frame where the query finds no window.
    // Stepping inside would stall the edge exactly when it is hardest to
    // notice, and the pointer would come back stuck on the next real frame.
    let locked = cursor
        .single()
        .map(|c| c.grab_mode == CursorGrabMode::Locked)
        .unwrap_or(false);
    let clicked = mouse.just_pressed(MouseButton::Left);
    let want = pointer.step(locked, panel_open, clicked);
    // The click that captures the pointer is not also a use
    // (`Pointer::swallow`). Cleared here, before `place_eye` and so before
    // every verb that reads the press: the plan's placement, a deployable's,
    // the hammer's repair, a meal. The held half keeps the swing out below.
    let swallowed = pointer.swallow(
        locked,
        panel_open,
        clicked,
        mouse.pressed(MouseButton::Left),
    );
    if swallowed && clicked {
        mouse.clear_just_pressed(MouseButton::Left);
    }
    // **Inside an X post the pointer cannot be captured** (`web::in_post`):
    // the view turns while a button is held, as every web 3D viewer does it,
    // and the cursor stays on screen to show where a drag starts. The left
    // button still swings while it drags, so looking without swinging is the
    // right button.
    let drag = super::web::in_post();
    let turning = !drag || mouse.pressed(MouseButton::Left) || mouse.pressed(MouseButton::Right);
    if let Ok(mut c) = cursor.single_mut() {
        match want {
            crate::ui::pointer::Grab::Lock => {
                c.grab_mode = CursorGrabMode::Locked;
                c.visible = drag;
            }
            crate::ui::pointer::Grab::Release => {
                c.grab_mode = CursorGrabMode::None;
                c.visible = true;
            }
            crate::ui::pointer::Grab::Leave => {}
        }
        // On the held map the mouse moves the map's crosshair (`map::aim`).
        let on_map = screen
            .as_ref()
            .is_some_and(|s| *s.get() == super::Screen::Map);
        if !look.frozen
            && !panel_open
            && !on_map
            && c.grab_mode == CursorGrabMode::Locked
            && turning
        {
            let d = motion.delta;
            // Sensitivity scales the free-running radians BEFORE the
            // quantization below, never the quantization itself — see
            // `settings`'s header. Invert flips the pitch delta only; a yaw
            // inversion is not a setting any reference offers.
            // A narrowed view turns as much slower as it is narrower, so the
            // world moves under the crosshair at the same speed on screen.
            let narrow = zoom.as_deref().map_or(0.0, |z| z.0.clamp(0.0, 0.9));
            let rad = MOUSE_RAD_PER_PX * settings.sensitivity * (1.0 - narrow);
            if free {
                // The head. Same sensitivity and the same sign as the body —
                // `look::free_yaw_after` shares `yaw_after`'s subtraction and
                // a test pins the two together, because a mode that turned
                // the other way would be this module's original bug hiding
                // somewhere nobody re-checks.
                look.free_yaw =
                    crate::look::free_yaw_after(look.free_yaw, d.x, rad, FREE_LOOK_YAW_LIMIT);
                look.free_pitch = crate::look::free_pitch_after(
                    look.free_pitch,
                    look.pitch,
                    d.y,
                    rad,
                    settings.invert_look,
                    PITCH_LIMIT,
                );
            } else {
                look.yaw = crate::look::yaw_after(look.yaw, d.x, rad);
                look.pitch = crate::look::pitch_after(
                    look.pitch,
                    d.y,
                    rad,
                    settings.invert_look,
                    PITCH_LIMIT,
                );
            }
        }
    }
    // Whoever the crown took looks where they like and does nothing else: the
    // body they left on the pad stands there until the island ends.
    let taken = crown.is_some_and(|c| c.ride().is_some());
    if panel_open || taken {
        // The input frame still goes out — the sim needs one every tick and
        // a client that stopped sending would be a client standing still for
        // a different reason. It goes out EMPTY of movement and buttons,
        // with the view angles unchanged, which is exactly "standing here".
        //
        // **Empty except the torch**, and that exception is the difference
        // between a latch and a keypress. `sel` already survives this path
        // for the same reason: opening a bag does not change what is in
        // your hand, and it must not blow out the flame you are reading by
        // — which is precisely when a player opens one.
        //
        // **And the crouch, as it was when the panel opened** (v83): a player
        // looting a box from behind cover stays down, and Ctrl inside the
        // inventory is its "grab one" modifier, not a stance.
        net.stance.run = false;
        let sel = net.sel;
        let lit = if net.light { BTN_LIGHT } else { 0 };
        let crouch = net.session.core.buttons() & BTN_CROUCH;
        net.session.core.set_input(
            lit | crouch,
            yaw_u16(look.yaw),
            pitch_u8(look.pitch),
            0,
            0,
            sel,
        );
        net.session
            .core
            .set_pitch_fine(crate::look::pitch_fine(look.pitch));
        return;
    }

    // Physical intent — forward and rightward, as the player means them.
    // Turning that into the wire's axes is `look::move_axes`, which is where
    // the sim's left-handed `move_x` is answered for.
    let mut fwd = 0i32;
    let mut right = 0i32;
    if binds.pressed(Action::Forward, &keys, &mouse) {
        fwd += 1;
    }
    if binds.pressed(Action::Back, &keys, &mouse) {
        fwd -= 1;
    }
    if binds.pressed(Action::Right, &keys, &mouse) {
        right += 1;
    }
    if binds.pressed(Action::Left, &keys, &mouse) {
        right -= 1;
    }
    // **Auto-run**: forward and sprint, held down by its key until that key,
    // forward or back is pressed, or anything takes the legs.
    let running = net.stance.run(
        binds.just_pressed(Action::AutoRun, &keys, &mouse),
        binds.just_pressed(Action::Forward, &keys, &mouse)
            || binds.just_pressed(Action::Back, &keys, &mouse),
    );
    if running {
        fwd = 1;
    }
    // The door keypad types with letters (`S` is its SET), so the body
    // stands still while it is up rather than stepping back on every code.
    if pad.as_ref().is_some_and(|p| p.0.is_open()) {
        fwd = 0;
        right = 0;
        net.stance.run = false;
    }
    // **The probe drives here or it does not drive at all.** A capture run
    // with a verb pass hands its intent in through the same two axes and
    // the same button mask a keyboard produces, so the frame it photographs
    // went through the whole path — prediction, quantization, the wire —
    // rather than through a private door into `set_input`. When the probe
    // is only looking (every frame of the vantage pass, and every frame of
    // a real player's session) this is `None` and nothing below changes.
    let probe = cap.and_then(|c| c.intent);
    let (move_x, move_z) = match probe {
        // The probe speaks the wire's axes directly, because it needs the
        // analog range a keyboard cannot produce — `capture::Intent` says
        // why in full.
        Some(i) => (i.move_x, i.move_z),
        None => look::move_axes(fwd, right),
    };

    let mut buttons = probe.map_or(0u8, |i| i.buttons);
    if binds.pressed(Action::Sprint, &keys, &mouse) || net.stance.run {
        buttons |= BTN_SPRINT;
    }
    if binds.pressed(Action::Jump, &keys, &mouse) {
        buttons |= BTN_JUMP;
    }
    // **Crouch is a stance** (v83): slower (`movement::step`, which the
    // predictor runs too), a lower eye and a shorter hit volume
    // (`Player::crouched`), quieter steps, and the sneak the animal brain
    // listens for (`sim-core/src/brain.rs`).
    //
    // Ctrl or `Z` by default: in the browser build Ctrl+W — crouch and walk
    // forward — closes the tab, and no page can stop it
    // (`client-web/web/app.js` guards the close; `Z` is the key that never
    // asks it).
    //
    // Held, or a toggle by the setting. In the water the key is a dive
    // (`movement::step`), and a dive is always held.
    let swimming = sim_core::movement::swimming_at(net.session.core.predict.position()[1]);
    if net.stance.crouch(
        settings.crouch_toggle,
        swimming,
        binds.just_pressed(Action::Crouch, &keys, &mouse),
        binds.pressed(Action::Crouch, &keys, &mouse),
    ) {
        buttons |= BTN_CROUCH;
    }
    // Hotbar 1–6. `set_input` clamps into range, so an out-of-range key
    // cannot reach the wire.
    //
    // **A food slot's key eats and does not select** — Rust's belt: the
    // mushrooms are never "held", pressing their key eats one and the torch
    // or the gun stays in your hand (`verbs::keys` sends the eat, off the
    // same test). And **not while the door keypad is up**: typing 1234 into
    // a lock used to walk the hand across four slots as well.
    let mut sel = net.sel;
    let typing = pad.as_ref().is_some_and(|p| p.0.is_open());
    for (i, a) in HOTBAR.iter().enumerate() {
        let core = &net.session.core;
        let food = core
            .inv
            .get(i)
            .is_some_and(|&s| crate::ui::hold::eats_on_key(&core.catalog, s));
        if binds.just_pressed(*a, &keys, &mouse) && !typing && !food {
            sel = i as u8;
        }
    }
    // The wheel walks the same six slots, and it wraps
    // (`ui::slots::hotbar_scrolled` owns the arithmetic and the direction).
    //
    // **The units are not interchangeable and that is the whole subtlety.**
    // A mouse reports `Line` — one notch is `y = ±1`, and a fast spin really
    // is several slots, so the magnitude is honoured. A trackpad reports
    // `Pixel`, tens of units per flick, and honouring THAT magnitude would
    // sweep the whole bar off one gesture; it gets one slot per frame in the
    // direction of travel instead. `panels/craft.rs` converts the other way —
    // lines into pixels — because it is scrolling a list and cares about
    // distance. This cares about counting.
    //
    // Below the panel guard above, so a wheel over an open crafting list
    // still scrolls the list rather than also changing what is in your hand.
    let notches = match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y.round() as i32,
        MouseScrollUnit::Pixel => scroll.delta.y.signum() as i32,
    };
    if notches != 0 {
        // Negated: a wheel pushed away from the player reads `+y` and walks
        // toward slot 1.
        sel = crate::ui::slots::hotbar_scrolled(sel, -notches);
    }
    net.sel = sel;
    // Read after the slot keys above, so a click in the same frame as a
    // slot switch acts on the item now in hand, not the one just put away.
    let core = &net.session.core;
    // **The swing is held-item modal** (`ui::hold::Click`): left click
    // places with a plan, repairs with a hammer, places a deployable
    // (`ghost::deploy_key`), and eats food or reads a blueprint
    // (`verbs::keys`). Only a tool, a weapon or an empty hand swings —
    // otherwise the same press would place a foundation, or eat a mushroom,
    // AND send a gather at whatever is in front of you.
    let swings = crate::ui::hold::click_in_hand(
        &core.catalog,
        &core.research,
        &core.deploy_defs,
        core.deploy_defs_have,
        &core.inv,
        sel,
    )
    .swings();
    // A press that placed a lock (or anything) is not also a punch once the
    // slot it emptied leaves the hand bare (`Pointer::spent`).
    let spent = pointer.spent(
        mouse.just_pressed(MouseButton::Left),
        mouse.pressed(MouseButton::Left),
        swings,
    );
    // **A light is struck with the right hand** — the reference's own
    // binding for a torch — and with `F`, the flashlight key a player
    // reaches for. Right-click is already held-item modal in this
    // client: `panels/mod.rs` opens the build wheel with it when the hand
    // `opens_a_wheel`, and `ghost.rs` cancels a placement with it. A torch
    // does neither, so the gesture is free exactly where it is wanted.
    //
    // Gated on the row declaring a light rather than on `swings`, so a
    // right-click with a hatchet toggles nothing at all instead of
    // flipping a latch nobody can see.
    let holds_light = crate::ui::hold::held_model_in_hand(&core.catalog, &core.inv, sel)
        .is_some_and(|i| crate::ui::hold::HELD_MODELS[i].light.is_some());
    // A spent torch is a stick: it strikes nothing, and a latch left set on
    // it would light the next torch put in that hand with no click at all.
    let fuel = core
        .inv
        .get(sel as usize)
        .is_some_and(|s| s.count > 0 && s.cond > 0);
    // **Down (wounded v0): no swing, no sprint, no jump** — the sim strips
    // the same three bits from a downed body's frame (`wound::crawl_frame`)
    // and so does the predictor, so stripping them here changes no
    // prediction; what it changes is the viewmodel's swing cadence and the
    // swing cue below, both of which read the byte this sends rather than
    // the mouse. A downed player clicking hears nothing and sees no arm,
    // which is the truth.
    let downed = core.wounded;
    // **No weapon is drawn in THE GATE** (Rust's safe zone): the sim lets
    // nothing fire there (`combat::holstered`), so the arm does not swing
    // and the bow does not draw — `hud::holster_hint` says why.
    // Nor from the water: a swimmer shoots nothing (`combat::waterlogged`).
    // Nor while a bandage is wrapped on: the sim holds the hands until it
    // lands (`survival::hands_busy`) and cancels the swing at the strike,
    // so an arm that swung would swing at nothing.
    let holstered =
        core.holstered() || core.waterlogged() || bite.as_deref().is_some_and(|b| b.wrap.busy());
    if swings && !spent && !downed && !holstered && !swallowed && mouse.pressed(MouseButton::Left) {
        buttons |= BTN_PRIMARY;
    }
    // **A bow is drawn with the right hand** (the reference's binding): held,
    // the draw runs; let go, it relaxes. The sim looses only from a full
    // draw (`ranged::draw`) and a drawn bow walks (`movement::step`), so the
    // sprint bit goes with it here as well — the predictor reads the same
    // byte. Right-click is free with a bow: it opens no wheel and lights
    // nothing. Only with the pointer captured: a right click that frees a
    // window is not a draw.
    //
    // **A gun is aimed down its sights the same way**, on the same bit: the
    // sim reads `BTN_AIM` only as "walk, do not sprint" for a weapon that
    // does not draw, which is the reference's own cost of aiming, and the
    // narrowed view is this side's (`viewmodel::animate`, `ADS_ZOOM`).
    //
    // **A spear is wound up to throw the same way** (Rust's): held, the
    // windup runs and a click throws it rather than swinging
    // (`ranged::hurl`), and the body walks as a drawn bow does. Not from the
    // water: a swimmer's spear only swings (`hurl` refuses it there), so an
    // aim held would hide from the arm a swing the sim takes.
    let draws = crate::ui::hold::draw_in_hand(&core.catalog, &core.inv, sel).is_some()
        || crate::ui::hold::sights_in_hand(&core.catalog, &core.inv, sel)
        || (crate::ui::hold::hurl_in_hand(&core.catalog, &core.inv, sel) && !swimming);
    if draws && !downed && !holstered && locked && mouse.pressed(MouseButton::Right) {
        buttons |= BTN_AIM;
        buttons &= !BTN_SPRINT;
    }
    // **A full water vessel is poured with the right hand** (the reference's
    // right mouse; the water pass, `World::pour`) on the same bit: the sim
    // pours once and the vessel is empty after, so a held button is one pour.
    let pours = core
        .inv
        .get(sel as usize)
        .filter(|s| s.count > 0)
        .and_then(|s| core.catalog.rows.get(s.item as usize))
        .is_some_and(|r| r.pour);
    if pours && !downed && locked && mouse.pressed(MouseButton::Right) {
        buttons |= BTN_AIM;
    }
    // **The swing is no longer heard here.** From audio v0 to 2026-09-13
    // this block played `Cue::Swing` on `just_pressed`, on the argument that
    // only this system knows a panel is not eating the click — true, and
    // the `BTN_PRIMARY` bit above already carries that knowledge to the sim
    // and to everything that reads `ClientCore::buttons`. What it got wrong
    // is the CADENCE: a press is not a swing. The sim takes one swing per
    // `SWING_INTERVAL_TICKS` however fast the button is worked, and the arm
    // (`viewmodel::animate`) draws exactly those, so a player spamming the
    // button heard a whoosh per click over an arm that moved once — the
    // operator's *"sound doesnt sync with animation if i spam attack"*. The
    // cue and the score's bump now fire where the stroke starts, so the
    // sound is a fact about the arm and not about the mouse.

    // After the immutable borrow above. The latch **persists across a slot
    // change**: switch to a rock and the flame is not burning (the sim's
    // `is_lit` fails on fact 2, this side's `lit_model_in_hand` on the same
    // one), switch back and it is. The alternative — clearing it on every
    // swap — would make a torch something you re-light after every swing
    // of an axe, which is not the tradeoff `ALPHA.md` §1 is asking for.
    // Head under the sea: the sim reads no flame there (`light::submerged`,
    // the same line from the same feet), so the latch lets go — surfacing
    // is a dark torch until it is struck again, as the reference's is.
    let under = {
        let [_, feet, _] = core.predict.render_position();
        feet + sim_core::light::FLAME_EYE_M < sim_core::terrain::SEA_LEVEL
    };
    // Burnt out, knocked down (a downed body drops what it held, and
    // getting up does not light it again by itself) or under water: the
    // latch lets go.
    if (holds_light && !fuel) || downed || under {
        net.light = false;
    }
    // Not while down or under: the sim reads no flame there
    // (`light::is_lit`), so a latch flipped there would be a light only
    // this screen draws.
    // The torch key strikes it too (§0ctl 3, the flashlight key). The
    // ghost's use of the same key needs the plan in hand, and a hand holding
    // a torch is not holding it.
    let strike =
        mouse.just_pressed(MouseButton::Right) || binds.just_pressed(Action::Torch, &keys, &mouse);
    if holds_light && fuel && !downed && !under && strike {
        net.light = !net.light;
    }
    if net.light {
        buttons |= BTN_LIGHT;
    }
    if !downed
        && binds.pressed(Action::Interact, &keys, &mouse)
        && screen
            .as_ref()
            .is_some_and(|s| *s.get() == super::Screen::InWorld)
        && aimed
            .as_ref()
            .is_some_and(|a| a.0.verb == crate::ui::interact::Verb::Assist)
        && net.session.core.held_revive_slot().is_none()
    {
        buttons |= BTN_ASSIST;
    }
    if downed {
        buttons &= !(BTN_SPRINT | BTN_JUMP);
        net.stance = Default::default();
    }

    net.session.core.set_input(
        buttons,
        yaw_u16(look.yaw),
        pitch_u8(look.pitch),
        move_x,
        move_z,
        sel,
    );
    net.session
        .core
        .set_pitch_fine(crate::look::pitch_fine(look.pitch));
}

/// One network frame per rendered frame, then place the eye.
///
/// The local body comes from the PREDICTOR so it answers input on the frame
/// it was pressed; every other body comes from the interpolator at the render
/// tick, so it is smooth and late rather than jittery and early. `pump` never
/// awaits — a frame that waits on a socket is a dropped frame.
///
/// **The predictor is not a position until the server has given it one.**
/// `Predictor::started` is false from the welcome — which carries a seed and
/// no spawn — until the first snapshot carrying our own entity, and until
/// then `render_position()` returns `Body::default()`'s, the world origin.
/// That is a real place on this island rather than a sentinel, so writing it
/// would silently aim every ring builder at a neighbourhood the server never
/// named. The flag is what `render::world_placed` gates the whole `Stream`
/// set on; `pos` is simply left at whatever it was, which on a fresh connect
/// is `Eye::default()` and on a reconnect is `world_teardown`'s reset.
pub fn place_eye(
    mut net: NonSendMut<Net>,
    mut eye: ResMut<Eye>,
    mut look: ResMut<Look>,
    time: Res<Time>,
    crown: Option<Res<super::crown::Crown>>,
    // The false→true edge, logged once. A wait with no observable is a wait
    // nobody can tell from a hang, and this one gates the whole world.
    mut announced: Local<bool>,
) {
    let dt_ms = time.delta_secs_f64() * 1000.0;
    net.session.pump(dt_ms);

    eye.placed = net.session.core.predict.started;
    if !eye.placed {
        // Cleared here so a reconnect announces its own placement:
        // `world_teardown` resets `Eye`, but it cannot reach a `Local`.
        *announced = false;
        return;
    }

    // **The eye's own reader, and it is not `render_position`.** The
    // predictor steps at 30 Hz; every frame between two ticks would otherwise
    // redraw the camera at the same place, which is a staircase at 60 fps and
    // a smear at 144 (`Predictor::eye_position` carries the whole argument).
    // Everything that resolves a VERB still reads `render_position` —
    // `render::verbs` must pick on the position the sim will answer for.
    let [x, y, z] = net.session.core.eye_position();
    if !*announced {
        *announced = true;
        info!("gates: the shard placed us at {x:.1}, {y:.1}, {z:.1} — building the world");
    }
    // **The fall, and the getting up** (wounded v0, `render/wounded.rs`):
    // one-pole toward the wire's fact, so the camera drops fast and settles
    // slowly, and comes back up the same way. A `Local` would do, but the
    // roll in `rig::follow_eye` wants the same fraction, so it lives on
    // `Eye`. Frame-rate independent by the exponent, not by a per-frame
    // step.
    // A corpse's eyes stay where they fell — Devblog 53's *"for a few
    // seconds you'll continue to see through your ragdoll corpse eyes"* —
    // so a failed roll does not lift the camera back to standing height
    // behind the death screen; the respawn does.
    let core = &net.session.core;
    let want = if core.wounded || core.dead { 1.0 } else { 0.0 };
    let k = 1.0 - (-time.delta_secs() / super::wounded::WOUND_DROP_S).exp();
    eye.down += (want - eye.down) * k;
    // **Crouch** (v83): the same one-pole toward the stance the sim reads,
    // and the two compose — a crouched body knocked down falls from the
    // crouched eye to the crawl's, not from standing.
    let want = if core.crouched() { 1.0 } else { 0.0 };
    let k = 1.0 - (-time.delta_secs() / super::CROUCH_EASE_S).exp();
    eye.crouch += (want - eye.crouch) * k;
    // **Seated** (v130): toward the sitting clip's eye, the same way.
    let want = if core.seated() { 1.0 } else { 0.0 };
    let k = 1.0 - (-time.delta_secs() / super::SEAT_EASE_S).exp();
    eye.seat += (want - eye.seat) * k;
    let base = EYE_HEIGHT - (EYE_HEIGHT - super::CROUCH_EYE_M) * eye.crouch;
    let base = base - (base - super::SEAT_EYE_M) * eye.seat;
    let height = base - (base - super::wounded::CRAWL_EYE_M) * eye.down;
    eye.height = height;
    // Whoever the crown took goes up with it.
    let ride = crown.and_then(|c| c.ride()).unwrap_or(0.0);
    eye.pos = Vec3::new(x, y + height + ride, z);
    // **A spectator looks where the watched body looks** (wire v73): the
    // body's angles come off the interpolated wire record, not off a mouse,
    // and they are written into `Look` so every reader of the body's
    // bearing — the compass, the map — follows the watched player too. The
    // position above already came from the same sample
    // (`ClientCore::eye_position`).
    if let Some(v) = net.session.core.spectate_view() {
        look.yaw = crate::look::yaw_of_wire(v.yaw);
        look.pitch = crate::look::pitch_of_wire(v.pitch);
        look.free_yaw = 0.0;
        look.free_pitch = 0.0;
    }
    // **The one place the head's offset is added to the body's angles.**
    // Both are zero unless free look is held, so this is the identity it has
    // always been the rest of the time. Adding it anywhere else — or reading
    // `Eye` for anything the sim will answer for — is what would put the
    // crosshair somewhere the server does not agree with.
    eye.yaw = look.yaw + look.free_yaw;
    eye.pitch = look.pitch + look.free_pitch;
}

/// `PostUpdate`, desktop: a locked pointer stays where it was locked.
///
/// winit cannot truly lock the pointer on Windows or X11, so Bevy falls back
/// to confining it: hidden, it still wanders the window under the mouse, and
/// a panel that frees it shows it wherever it drifted. Held at the spot it
/// had when the lock began, it comes back where the player left it. The look
/// reads raw motion (`AccumulatedMouseMotion`), which a warp does not touch.
pub fn pin_locked_cursor(
    mut windows: Query<(&mut Window, &CursorOptions), With<PrimaryWindow>>,
    mut anchor: Local<Option<Vec2>>,
) {
    let Ok((mut win, c)) = windows.single_mut() else {
        return;
    };
    if c.grab_mode != CursorGrabMode::Locked || super::web::in_post() {
        *anchor = None;
        return;
    }
    // Unfocused, the OS has let go; dragging it back would fight the desktop.
    if !win.focused {
        return;
    }
    let at = win.cursor_position();
    let pin = *anchor
        .get_or_insert_with(|| at.unwrap_or_else(|| Vec2::new(win.width(), win.height()) * 0.5));
    if at.is_some_and(|p| p.distance_squared(pin) > 0.25) {
        win.set_cursor_position(Some(pin));
    }
}
