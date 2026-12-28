//! What a browser build does where the desktop has a window and a menu.
//!
//! Two things, and both are wasm-only in EFFECT while being compiled on every
//! target — the arithmetic is gated natively (`tests/web.rs`) and the systems
//! are registered under `run_if(|| cfg!(target_arch = "wasm32"))` in
//! `render/mod.rs`, the same shape as `tree::swap_by_distance`, so a native
//! build carries a no-op body rather than a `cfg` hole a test cannot see.
//!
//! ## The surface, and the number a page cannot exceed
//!
//! WebGL2's `max_texture_dimension_2d` is **2048** (`downlevel_webgl2_
//! defaults`; WebGPU's is 8192, [`surface_cap_px`]), and wgpu REFUSES
//! `configure_surface` above it — a 1080p
//! display at devicePixelRatio 2 asks for 3840 and gets no frame and no error
//! a player can read (`findings/web-build-20260909.md` §15.8). Bevy passes
//! the window's resolution straight through with only `.max(1)`.
//!
//! The first browser build pinned the canvas at 1280 × 720 with a scale
//! override of 1.0, which never exceeds the cap and never fills a window
//! either; on a retina display winit then drew it at 640 CSS pixels. What
//! replaces it is one function, [`fit`], and a page-side stretch:
//!
//!   1. The backing store is the viewport in device pixels, scaled DOWN
//!      uniformly until both axes are inside the cap.
//!   2. winit sizes the canvas's CSS box at `backing / devicePixelRatio`
//!      (its `ResizeObserver` on the device-pixel content box is what sets
//!      the backing store, so the CSS box has to be exactly that), and the
//!      canvas is then stretched back over the viewport with a CSS
//!      `transform: scale(stretch)`.
//!
//! **Why a transform and not a bigger CSS box.** `MouseEvent.offsetX` is in
//! the element's OWN coordinate space — a browser maps the pointer through
//! the inverse transform — so winit's pointer arithmetic (`offset × dpr`)
//! keeps landing inside the backing store, and Bevy's UI, laid out at
//! `backing / dpr` logical pixels, is hit where it is drawn. A CSS box wider
//! than the backing store would break exactly that: the observer would grow
//! the backing store past the cap, and the pointer would land off by the
//! ratio. A transform is invisible to the observer and to `offsetX` both.
//!
//! What it costs, said out loud: on a display where the cap binds, the frame
//! is drawn at fewer device pixels than the display has and the UI is
//! magnified by `stretch` along with it. On every display under 2048 device
//! pixels a side, `stretch` is exactly 1.0 and nothing here changes a pixel.
//!
//! ## The page is the menu
//!
//! `Screen::Menu` is a dead end in a browser: nothing draws it (`menu` is
//! `cfg`'d off wasm32), and the `Session` is one-shot there —
//! `world_teardown` drops `Net`, which drops the `WebTransport`, and a page
//! cannot re-dial without the wallet handshake it did before Bevy started.
//! `AppExit` is no better: Bevy's wasm runner simply stops scheduling frames,
//! which is a frozen canvas. Both were written up at `render/mod.rs` as the
//! two runtime gaps the desktop-front-end cut created. [`hand_back`] is the
//! answer the architecture already implied: leaving the world hands control
//! to the PAGE — `window.gatesLeft(status)` if the page installed one, else a
//! reload — and the page draws whatever it wants a player to see next.

use std::sync::atomic::{AtomicUsize, Ordering};

use bevy::prelude::*;
use bevy::window::{CursorGrabMode, CursorOptions, PrimaryWindow};

/// WebGL2's largest surface on either axis, device pixels.
///
/// `downlevel_webgl2_defaults().max_texture_dimension_2d` — the swapchain is
/// a texture and this is its ceiling. Not a knob: it is the backend's, and
/// a page that asks for more draws nothing.
pub const SURFACE_CAP_PX: u32 = 2048;

/// WebGPU's: `Limits::default().max_texture_dimension_2d`, the 8192 every
/// WebGPU adapter guarantees. No display a page will meet reaches it, so
/// under WebGPU the stretch below is 1.0 and the backing store is the
/// viewport.
pub const WEBGPU_SURFACE_CAP_PX: u32 = 8192;

/// The cap of the module this is: [`SURFACE_CAP_PX`] under WebGL2,
/// [`WEBGPU_SURFACE_CAP_PX`] otherwise.
pub const fn surface_cap_px() -> u32 {
    if cfg!(webgl2) {
        SURFACE_CAP_PX
    } else {
        WEBGPU_SURFACE_CAP_PX
    }
}

/// The canvas the page handed Bevy, as the CSS selector it was named by.
///
/// Inserted by `client-web`'s `Gates::play` so [`follow_viewport`] can find
/// the element winit is drawing into and set its transform; absent on the
/// desktop, where the system never runs.
#[derive(Resource, Clone, Debug)]
pub struct Canvas(pub String);

/// How a viewport fits inside the surface cap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fit {
    /// The backing store, device pixels — never over [`SURFACE_CAP_PX`] on
    /// either axis, and the viewport's own aspect.
    pub physical: (u32, u32),
    /// Device pixels per CSS pixel of the VIEWPORT this backing store gives:
    /// `devicePixelRatio` while the cap does not bind, less once it does.
    pub scale: f32,
    /// The CSS `transform: scale()` that takes the canvas winit sizes at
    /// `physical / devicePixelRatio` back over the whole viewport:
    /// `devicePixelRatio / scale`, so exactly `1.0` while the cap does not
    /// bind.
    pub stretch: f32,
}

/// Fit a viewport of `css_w × css_h` CSS pixels at `dpr` inside WebGL2's
/// cap, [`SURFACE_CAP_PX`]; [`fit_within`] for another.
pub fn fit(css_w: f32, css_h: f32, dpr: f32) -> Fit {
    fit_within(css_w, css_h, dpr, SURFACE_CAP_PX)
}

/// Fit a viewport of `css_w × css_h` CSS pixels at `dpr` inside `cap_px`.
///
/// Uniform: one scale for both axes, the smaller of `dpr` and what each axis
/// allows, so the aspect is the viewport's. Rounded to whole device pixels
/// and clamped once more after rounding, so a viewport whose long side is
/// exactly the cap's worth cannot round past it. A non-finite or
/// non-positive `dpr` is taken as 1.0 — a page can report one before layout.
pub fn fit_within(css_w: f32, css_h: f32, dpr: f32, cap_px: u32) -> Fit {
    let css_w = if css_w.is_finite() {
        css_w.max(1.0)
    } else {
        1.0
    };
    let css_h = if css_h.is_finite() {
        css_h.max(1.0)
    } else {
        1.0
    };
    let dpr = if dpr.is_finite() && dpr > 0.0 {
        dpr
    } else {
        1.0
    };
    let cap = cap_px as f32;
    let scale = dpr.min(cap / css_w).min(cap / css_h);
    let px = |css: f32| ((css * scale).round() as u32).clamp(1, cap_px);
    Fit {
        physical: (px(css_w), px(css_h)),
        scale,
        stretch: dpr / scale,
    }
}

/// Below this many CSS pixels on its short side, a viewport scales the UI
/// down with it ([`ui_scale`]).
pub const UI_FULL_SIZE_PX: f32 = 680.0;
/// …and below this many across: the inventory page beside an open box is
/// 1,242 wide.
pub const UI_FULL_WIDTH_PX: f32 = 1250.0;
/// The smallest [`ui_scale`] — past it the HUD's text stops being readable.
pub const UI_SCALE_MIN: f32 = 0.75;

/// Bevy's `UiScale` for a viewport of `css_w × css_h` CSS pixels, or a
/// desktop window's logical ones (`ui::fit_window`).
///
/// The UI is laid out in fixed pixels sized for a desktop window, and in an
/// X post's frame (about 516 CSS pixels square, the player card) the hotbar
/// runs into the meters. So a short side under [`UI_FULL_SIZE_PX`], or a
/// width under [`UI_FULL_WIDTH_PX`], shrinks the whole UI in proportion,
/// never below [`UI_SCALE_MIN`]; anything at or over both, and a viewport a
/// page reported before layout, is exactly 1.0.
pub fn ui_scale(css_w: f32, css_h: f32) -> f32 {
    let short = css_w.min(css_h);
    if !short.is_finite() || short <= 0.0 {
        return 1.0;
    }
    (short / UI_FULL_SIZE_PX)
        .min(css_w / UI_FULL_WIDTH_PX)
        .clamp(UI_SCALE_MIN, 1.0)
}

/// Say so when WebGPU refuses something, which it does quietly.
///
/// Under WebGL2 an invalid pipeline or bind group panics inside wgpu-core
/// and the page sees a dead module. Under WebGPU the browser logs a warning
/// (and stops logging after a few) and the frame that held it is not drawn:
/// Bevy submits a frame in one call, so one refused pipeline is a black or
/// frozen canvas with nothing a player can read. Bevy installs no handler,
/// so this one logs every error and hands it to the page
/// (`window.gatesGpuError(message, kind)`), which decides: `"lost"` means
/// nothing will draw again and the page reloads into the WebGL2 module,
/// `"error"` is a refusal the page reports and remembers. A device destroyed
/// on purpose (the tab unloading) is neither.
#[cfg(all(target_arch = "wasm32", not(webgl2)))]
pub fn watch_gpu(device: &wgpu::Device) {
    device.on_uncaptured_error(std::sync::Arc::new(|e: wgpu::Error| {
        let msg = e.to_string();
        bevy::log::error!("webgpu: {msg}");
        gpu_trouble(&msg, "error");
    }));
    device.set_device_lost_callback(|reason, msg| {
        if reason == wgpu::DeviceLostReason::Destroyed {
            return;
        }
        let msg = format!("device lost ({reason:?}): {msg}");
        bevy::log::error!("webgpu: {msg}");
        gpu_trouble(&msg, "lost");
    });
}

/// `window.gatesGpuError(message, kind)`, if the page installed one.
#[cfg(all(target_arch = "wasm32", not(webgl2)))]
fn gpu_trouble(msg: &str, kind: &str) {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(window) = web_sys::window() else {
        return;
    };
    let hook = js_sys::Reflect::get(&window, &JsValue::from_str("gatesGpuError"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    if let Some(f) = hook {
        let _ = f.call2(&window, &JsValue::from_str(msg), &JsValue::from_str(kind));
    }
}

/// The page's viewport this frame: `(css_w, css_h, devicePixelRatio)`.
#[cfg(target_arch = "wasm32")]
pub fn viewport() -> Option<(f32, f32, f32)> {
    let w = web_sys::window()?;
    let num = |v: Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue>| {
        v.ok().and_then(|v| v.as_f64()).map(|f| f as f32)
    };
    Some((
        num(w.inner_width())?,
        num(w.inner_height())?,
        w.device_pixel_ratio() as f32,
    ))
}

/// Keep the backing store fitted to the viewport and the canvas stretched
/// over it. Runs every frame on wasm32; a DOM read of three numbers, and a
/// write only when the fit moved.
///
/// The scale factor override Bevy was given at startup (`devicePixelRatio`
/// then) is deliberately NOT moved here: `bevy_winit` re-derives the
/// physical size from the logical one when the factor changes, in the same
/// pass that applies a new physical size, and the two together land on the
/// wrong number for a frame. A DPR that changes mid-session (a window dragged
/// between displays) therefore costs a UI-scale change and nothing else —
/// the backing store is corrected by this system on the next frame, and the
/// pointer stays consistent because winit and Bevy scale by the same
/// factor whichever it is.
pub fn follow_viewport(
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    canvas: Option<Res<Canvas>>,
    ui: Option<ResMut<UiScale>>,
    mut last: Local<Option<Fit>>,
) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (&mut windows, &canvas, &ui, &mut last);
    }
    #[cfg(target_arch = "wasm32")]
    {
        let Some((w, h, dpr)) = viewport() else {
            return;
        };
        let want = fit_within(w, h, dpr, surface_cap_px());
        if *last == Some(want) {
            return;
        }
        let Ok(mut window) = windows.single_mut() else {
            return;
        };
        let (pw, ph) = want.physical;
        let had = (
            window.resolution.physical_width(),
            window.resolution.physical_height(),
        );
        if had != (pw, ph) {
            window.resolution.set_physical_resolution(pw, ph);
        }
        if let Some(canvas) = canvas.as_deref() {
            stretch_canvas(&canvas.0, want.stretch);
        }
        if let Some(mut ui) = ui {
            ui.0 = ui_scale(w, h);
        }
        // Once per change, so a console can say what the surface did when a
        // frame does not look like the window.
        bevy::log::info!(
            "web: viewport {w}x{h} @ {dpr} -> store {pw}x{ph} (was {}x{}), stretch {}",
            had.0,
            had.1,
            want.stretch
        );
        *last = Some(want);
    }
}

/// Set the canvas's CSS transform so the box winit sized at
/// `physical / devicePixelRatio` covers the viewport again.
#[cfg(target_arch = "wasm32")]
pub fn stretch_canvas(selector: &str, stretch: f32) {
    use wasm_bindgen::JsCast;
    let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector(selector).ok().flatten())
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    let style = el.style();
    let _ = style.set_property("transform-origin", "0 0");
    let _ = style.set_property("transform", &format!("scale({stretch})"));
}

/// Hand control back to the page: `window.gatesLeft(status)` if the page
/// installed one, else a reload.
///
/// The page owns what a player sees after leaving — it is the menu on this
/// target — and a reload is the honest fallback because the `Session` is
/// one-shot and a second `play` on the same canvas would be a second `App`
/// over the first's context.
#[cfg(target_arch = "wasm32")]
pub fn hand_back(status: &str) {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(window) = web_sys::window() else {
        return;
    };
    let hook = js_sys::Reflect::get(&window, &JsValue::from_str("gatesLeft"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    match hook {
        Some(f) => {
            let _ = f.call1(&window, &JsValue::from_str(status));
        }
        None => {
            let _ = window.location().reload();
        }
    }
}

/// Whether the page is playing inside an X post: the player card's frame
/// (`client-web/web/app.js` EMBED), which the page marks `window.gatesInPost`
/// when it finds itself framed. Two things follow, and both were measured in
/// a frame carrying X's own sandbox attributes:
///
/// - **The world is looked around by dragging.** The frame is sandboxed
///   without `allow-pointer-lock`, so the browser refuses every
///   `requestPointerLock`. Bevy still records the grab it asked for, and the
///   camera turned whenever the cursor crossed the frame and stopped dead at
///   its edge. `input::gather` turns the view only while a mouse button is
///   held, and every owner that takes the pointer back leaves the cursor on
///   screen.
/// - **It opens in the post, not fullscreen** (`settings::load`). The frame
///   may go fullscreen, and the default did so the moment PLAY was pressed.
///
/// Always `false` natively.
pub fn in_post() -> bool {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::JsValue;
        web_sys::window()
            .and_then(|w| js_sys::Reflect::get(&w, &JsValue::from_str("gatesInPost")).ok())
            .is_some_and(|v| v.is_truthy())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        false
    }
}

/// Whether the page has an element in fullscreen right now
/// (`document.fullscreenElement`). The browser's own F11 fullscreen is not
/// one. `None` natively, where Bevy's `Window::mode` is the truth.
pub fn browser_fullscreen() -> Option<bool> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.document())
            .map(|d| d.fullscreen_element().is_some())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// Whether the page holds the pointer lock (`document.pointerLockElement`).
/// `None` natively, where the window's own grab mode is the truth.
pub fn pointer_locked() -> Option<bool> {
    #[cfg(target_arch = "wasm32")]
    {
        web_sys::window()
            .and_then(|w| w.document())
            .map(|d| d.pointer_lock_element().is_some())
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        None
    }
}

/// `PostUpdate` on wasm32: keep the window's grab mode honest about the
/// page's lock (`ui::pointer::BrowserLock`). Esc, or the tab losing focus,
/// lets go of the lock without the game hearing a key, so in the world that
/// opens the Esc menu, the way Esc does on the desktop. A request the page
/// refused frees the cursor instead of leaving it hidden over a dead view.
///
/// **Fullscreen comes back with the pointer.** FULLSCREEN (on by default) is
/// how the browser game is played, and a page can only enter it inside a
/// click's few seconds: a boot that took longer never got there, and Esc
/// outside Chromium's keyboard lock leaves it along with the pointer. So the
/// click that captures the pointer, or the one on Resume, puts it back. One
/// frame AFTER the lock is asked for, never with it: a fullscreen request
/// spends the click, and a lock asked for after it is refused for want of
/// one (measured in Chromium).
///
/// Never inside an X post: the frame has no pointer lock to give, the window
/// says `Locked` by design and the view drags (`in_post`).
pub fn follow_pointer_lock(
    mut cursor: Query<&mut CursorOptions, With<PrimaryWindow>>,
    screen: Option<Res<State<super::Screen>>>,
    mut next: ResMut<NextState<super::Screen>>,
    settings: Res<super::settings::Settings>,
    canvas: Option<Res<Canvas>>,
    mut lock: Local<crate::ui::pointer::BrowserLock>,
) {
    use crate::ui::pointer::LockFix;
    if in_post() {
        return;
    }
    let Some(has) = pointer_locked() else {
        return;
    };
    let Ok(mut c) = cursor.single_mut() else {
        return;
    };
    let want = c.grab_mode == CursorGrabMode::Locked;
    match lock.step(want, has) {
        LockFix::Keep => {}
        // Written even though it already reads `None`: the write is the
        // change Bevy acts on, and acting is `exitPointerLock()` again.
        LockFix::Unlock => c.grab_mode = CursorGrabMode::None,
        LockFix::Refused => {
            c.grab_mode = CursorGrabMode::None;
            c.visible = true;
        }
        LockFix::Taken => {
            c.grab_mode = CursorGrabMode::None;
            c.visible = true;
            if screen.is_some_and(|s| *s.get() == super::Screen::InWorld) {
                next.set(super::Screen::Paused);
            }
        }
    }
    if lock.asked_last_frame() && settings.fullscreen && browser_fullscreen() == Some(false) {
        if let Some(canvas) = canvas {
            request_fullscreen(&canvas.0);
        }
    }
}

/// Put the canvas named by `selector` in fullscreen, as winit does. Refused
/// outside a click's few seconds, and the refusal is swallowed: the next
/// capture asks again.
fn request_fullscreen(selector: &str) {
    #[cfg(target_arch = "wasm32")]
    {
        use wasm_bindgen::{closure::Closure, JsCast, JsValue};
        thread_local! {
            static IGNORE: Closure<dyn FnMut(JsValue)> = Closure::new(|_| ());
        }
        let Some(el) = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector(selector).ok().flatten())
        else {
            return;
        };
        let ask = js_sys::Reflect::get(&el, &JsValue::from_str("requestFullscreen"))
            .ok()
            .and_then(|f| f.dyn_into::<js_sys::Function>().ok());
        if let Some(Ok(p)) = ask.map(|f| f.call0(&el)) {
            if let Ok(p) = p.dyn_into::<js_sys::Promise>() {
                IGNORE.with(|f| {
                    let _ = p.catch(f);
                });
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = selector;
}

/// Frames the app draws before the page's handoff overlay is taken down.
/// The overlay sits above the canvas until then, so the first frames (a
/// surface that has been configured but not drawn, a clear with no UI on it
/// yet) are never what the player sees.
pub const REVEAL_FRAMES: u32 = 3;

/// `Update` on wasm32: once this app has drawn [`REVEAL_FRAMES`] frames,
/// tell the page (`window.gatesShown()`), which fades its handoff out. If
/// the page has no such hook, hide `#handoff` directly. Fires once.
pub fn reveal(mut frames: Local<u32>) {
    if *frames > REVEAL_FRAMES {
        return;
    }
    *frames += 1;
    if *frames > REVEAL_FRAMES {
        #[cfg(target_arch = "wasm32")]
        tell_page_shown();
    }
}

#[cfg(target_arch = "wasm32")]
fn tell_page_shown() {
    use wasm_bindgen::{JsCast, JsValue};
    let Some(window) = web_sys::window() else {
        return;
    };
    let hook = js_sys::Reflect::get(&window, &JsValue::from_str("gatesShown"))
        .ok()
        .and_then(|v| v.dyn_into::<js_sys::Function>().ok());
    match hook {
        Some(f) => {
            let _ = f.call0(&window);
        }
        None => {
            if let Some(el) = window
                .document()
                .and_then(|d| d.get_element_by_id("handoff"))
                .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
            {
                el.set_hidden(true);
            }
        }
    }
}

/// `OnEnter(Screen::Menu)` on wasm32: there is no menu to draw, so the page
/// takes over, told why (`Menu::status` — "left <shard>", "left while the
/// world was loading", the disconnect's reason).
pub fn leave_to_page(menu: Res<super::Menu>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = &menu;
    }
    #[cfg(target_arch = "wasm32")]
    hand_back(&menu.status);
}

/// `Last` on wasm32: an `AppExit` would freeze the canvas, so it hands back
/// instead. Reads the message rather than consuming it — Bevy's runner reads
/// the same buffer through its own cursor — and fires once.
pub fn exit_to_page(mut exits: MessageReader<AppExit>, mut done: Local<bool>) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = (&mut exits, &mut done);
    }
    #[cfg(target_arch = "wasm32")]
    {
        if *done {
            return;
        }
        if exits.read().next().is_some() {
            *done = true;
            hand_back("quit");
        }
    }
}

/// One line every `HEAP_REPORT_S` seconds on wasm32: the wasm heap, the
/// asset counts and the entity count. Seconds and not frames, because a
/// software rasterizer draws well under a frame a second and a count of
/// frames then says nothing for minutes.
///
/// **The number a tab dies on, kept in the console.** A page has one 32-bit
/// heap that never shrinks, and an allocation that fails there is a bare
/// `RuntimeError: unreachable` with no message (`std::alloc::rust_oom` →
/// abort), which the first browser runs read as a winit bug because winit's
/// `RefCell` was what the trap left borrowed. The heap is readable from the
/// page (`gatesWasm.memory.buffer.byteLength`) but not what is IN it; the
/// counts here are the cheapest split of that, and the memory size comes
/// off `memory_size` rather than the page so the line is one source.
pub const HEAP_REPORT_S: f32 = 2.0;

/// How many bytes of the page's heap are in use, as the module's allocator
/// counts them (`client-web`, which owns it).
pub static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

/// The report, `Update` on wasm32 (`render/mod.rs`).
#[allow(clippy::too_many_arguments)]
pub fn heap_report(
    images: Res<Assets<Image>>,
    meshes: Res<Assets<Mesh>>,
    materials: Res<Assets<StandardMaterial>>,
    // The engine's side of the seam rather than an asset count: what has
    // landed, what the ledger has sounding, what the audio thread last
    // reported (`Diag`: its own live count, its blocks, the ring's backlog,
    // whether it is alive) and what the frame buffer dropped — readable
    // without `AudioPlugin`, which a page does not use.
    bank: Res<super::audio::Bank>,
    engine: Res<super::audio::Engine>,
    entities: Query<Entity>,
    time: Res<Time>,
    // The input-side message buffers, whose length is this frame's and the
    // last frame's arrivals: a source that spams them shows here as a count.
    motion: Res<Messages<bevy::input::mouse::MouseMotion>>,
    cursor: Res<Messages<bevy::window::CursorMoved>>,
    raw: Res<Messages<bevy::winit::RawWinitWindowEvent>>,
    mut due: Local<f32>,
) {
    *due += time.delta_secs();
    if *due < HEAP_REPORT_S {
        return;
    }
    *due = 0.0;
    #[cfg(target_arch = "wasm32")]
    let heap_mb = core::arch::wasm32::memory_size(0) as f64 * 65536.0 / 1e6;
    #[cfg(not(target_arch = "wasm32"))]
    let heap_mb = 0.0;
    // The heap never shrinks, so what is alive in it now is a second number.
    // And what the main world still holds of the pictures: their pixels are
    // the GPU's once they are up, and a copy kept here is the heap.
    let live_mb = LIVE_BYTES.load(Ordering::Relaxed) as f64 / 1e6;
    let kept: usize = images
        .iter()
        .filter_map(|(_, i)| i.data.as_ref())
        .map(Vec::len)
        .sum();
    bevy::log::info!(
        "web: heap {heap_mb:.0} MB, {live_mb:.0} alive, {:.0} of it pictures · images {} · meshes {} · materials {} · audio {} installed \
         {} live {} thread {} blocks {} backlog alive {} {} dropped · entities {} · motion {} · \
         cursor {} · raw {} · dt {:.0} ms",
        kept as f64 / 1e6,
        images.len(),
        meshes.len(),
        materials.len(),
        bank.count(),
        engine.live.count(),
        engine.diag.live_thread,
        engine.diag.stats.blocks,
        engine.diag.backlog,
        engine.diag.alive,
        engine.dropped,
        entities.iter().count(),
        motion.len(),
        cursor.len(),
        raw.len(),
        time.delta_secs() * 1000.0
    );
}
