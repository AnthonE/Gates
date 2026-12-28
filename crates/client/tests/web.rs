//! The browser's surface and its exit — `render/web.rs` (`NOW.md` §0web
//! items 4 and 5).
//!
//! The DOM half runs nowhere a test can reach; what is gated is the
//! arithmetic that decides the backing store, and the two registrations in
//! `render/mod.rs` that make leaving the world hand control to the page.
//! The mutants run: dropping the per-axis clamp (the retina 1080p case goes
//! red), scaling the axes separately (the aspect case goes red), and
//! deleting either registration (the source scan goes red).
#![cfg(feature = "render")]

use client::render::web::{
    fit, ui_scale, SURFACE_CAP_PX, UI_FULL_SIZE_PX, UI_FULL_WIDTH_PX, UI_SCALE_MIN,
};

/// A display under the cap is untouched: the backing store is the viewport
/// in device pixels, the scale is the ratio, and the canvas is not stretched.
#[test]
fn a_viewport_inside_the_cap_is_drawn_at_its_own_device_pixels() {
    let f = fit(1280.0, 720.0, 1.0);
    assert_eq!(f.physical, (1280, 720));
    assert_eq!(f.scale, 1.0);
    assert_eq!(f.stretch, 1.0);

    // 1024 × 768 at devicePixelRatio 2 is 2048 wide — exactly the cap.
    let f = fit(1024.0, 768.0, 2.0);
    assert_eq!(f.physical, (2048, 1536));
    assert_eq!(f.scale, 2.0);
    assert_eq!(f.stretch, 1.0);
}

/// The case that drew nothing: 1080p at devicePixelRatio 2 asks for 3840 and
/// is refused outright by WebGL2. The store is scaled down uniformly to the
/// cap on the long side and the canvas stretched back by the same factor.
#[test]
fn a_retina_1080p_display_lands_on_the_cap_and_is_stretched_back() {
    let f = fit(1920.0, 1080.0, 2.0);
    assert_eq!(f.physical.0, SURFACE_CAP_PX);
    assert_eq!(f.physical, (2048, 1152));
    assert!((f.scale - 2048.0 / 1920.0).abs() < 1e-6);
    assert!(
        (f.stretch - 2.0 / f.scale).abs() < 1e-6,
        "stretch is not dpr / scale"
    );
    assert!((f.stretch - 1.875).abs() < 1e-6);
}

/// One scale for both axes: the aspect is the viewport's, whichever side
/// binds — including a portrait phone, where the height is the long side.
#[test]
fn the_aspect_is_the_viewports_whichever_axis_binds() {
    for (w, h, dpr) in [
        (1920.0, 1080.0, 2.0),
        (390.0, 844.0, 3.0),
        (2560.0, 1440.0, 1.0),
        (3440.0, 1440.0, 1.0),
        (800.0, 600.0, 1.5),
    ] {
        let f = fit(w, h, dpr);
        let (pw, ph) = f.physical;
        assert!(
            pw <= SURFACE_CAP_PX && ph <= SURFACE_CAP_PX,
            "{w}x{h}@{dpr}: {pw}x{ph}"
        );
        let want = w / h;
        let got = pw as f32 / ph as f32;
        assert!(
            (got - want).abs() / want < 0.01,
            "{w}x{h}@{dpr}: aspect {got} against the viewport's {want}"
        );
        // The store times the stretch is the viewport in device pixels: the
        // canvas covers the page exactly.
        assert!(
            ((pw as f32 * f.stretch) - w * dpr).abs() < 2.0 * f.stretch,
            "{w}x{h}@{dpr}: stretched width {} against {}",
            pw as f32 * f.stretch,
            w * dpr
        );
    }
    let f = fit(390.0, 844.0, 3.0);
    assert_eq!(
        f.physical.1, SURFACE_CAP_PX,
        "the portrait long side is the height"
    );
}

/// Never over the cap, for any viewport and ratio a page can report, and
/// never a zero-sized store — the two refusals wgpu has for a surface.
#[test]
fn no_viewport_and_no_ratio_ever_asks_for_more_than_the_cap() {
    for w in [
        1.0f32, 320.0, 1280.0, 1920.0, 2048.0, 2049.0, 3840.0, 7680.0,
    ] {
        for h in [1.0f32, 200.0, 720.0, 1080.0, 2048.0, 2160.0, 4320.0] {
            for dpr in [0.5f32, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0] {
                let f = fit(w, h, dpr);
                let (pw, ph) = f.physical;
                assert!(
                    (1..=SURFACE_CAP_PX).contains(&pw),
                    "{w}x{h}@{dpr}: width {pw}"
                );
                assert!(
                    (1..=SURFACE_CAP_PX).contains(&ph),
                    "{w}x{h}@{dpr}: height {ph}"
                );
                assert!(
                    f.scale > 0.0 && f.scale <= dpr,
                    "{w}x{h}@{dpr}: scale {}",
                    f.scale
                );
                assert!(
                    f.stretch >= 1.0 - 1e-6,
                    "{w}x{h}@{dpr}: stretch {} shrinks",
                    f.stretch
                );
            }
        }
    }
    // A page can report nonsense before layout; nothing here may panic on it.
    let f = fit(0.0, 0.0, 0.0);
    assert_eq!(f.physical, (1, 1));
    let f = fit(f32::NAN, f32::INFINITY, f32::NAN);
    assert!(f.physical.0 >= 1 && f.physical.1 >= 1);
}

/// An X post's frame scales the UI down so the hotbar clears the meters, and a
/// window narrower than the inventory page so the page fits it; a desktop
/// window, and a viewport reported before layout, never move it.
#[test]
fn a_viewport_too_small_for_the_ui_scales_it_and_a_window_does_not() {
    let post = ui_scale(516.0, 516.0);
    assert!((UI_SCALE_MIN..0.8).contains(&post), "516 square: {post}");
    assert_eq!(ui_scale(1280.0, 720.0), 1.0);
    assert_eq!(ui_scale(1920.0, 1080.0), 1.0);
    assert_eq!(ui_scale(UI_FULL_WIDTH_PX, UI_FULL_SIZE_PX), 1.0);
    let small = ui_scale(1024.0, 600.0);
    assert!(1024.0 / small >= 1242.0, "1024 wide: {small}");
    assert_eq!(ui_scale(200.0, 200.0), UI_SCALE_MIN);
    assert_eq!(ui_scale(0.0, 0.0), 1.0);
    assert_eq!(ui_scale(f32::NAN, 720.0), 1.0);
}

/// The page is the menu: entering `Screen::Menu` and an `AppExit` both hand
/// control back to the page on wasm32, registered in `render/mod.rs` where
/// the desktop front end is cut. Read off the source, because the systems'
/// bodies are `cfg`'d and a native run cannot reach them.
#[test]
fn leaving_the_world_hands_control_to_the_page_on_wasm() {
    let src =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/render/mod.rs")).unwrap();
    let code: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let menu = code
        .find("web::leave_to_page")
        .expect("`web::leave_to_page` is not registered");
    let before = &code[menu.saturating_sub(200)..menu];
    assert!(
        before.contains("OnEnter(Screen::Menu)"),
        "`web::leave_to_page` is registered, but not on `OnEnter(Screen::Menu)`"
    );
    let exit = code
        .find("web::exit_to_page")
        .expect("`web::exit_to_page` is not registered");
    let before = &code[exit.saturating_sub(200)..exit];
    assert!(
        before.contains("Last"),
        "`web::exit_to_page` is registered, but not in `Last`"
    );
    assert!(
        code.contains("web::follow_viewport"),
        "`web::follow_viewport` is not registered — the surface would not follow the window"
    );
    // The web entry point sizes the window through `fit` and names the
    // canvas for the stretch; a page that pinned 1280 × 720 again would draw
    // a retina canvas at half size.
    let play = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../client-web/src/lib.rs"
    ))
    .unwrap();
    assert!(
        play.contains("web::fit_within(") && play.contains("web::surface_cap_px()"),
        "`Gates::play` does not size the window through `web::fit_within` at the \
         module's own cap"
    );
    assert!(
        play.contains("web::Canvas("),
        "`Gates::play` does not name the canvas for the stretch"
    );
    assert!(
        !play.contains("WindowResolution::new(1280, 720)"),
        "`Gates::play` pins the canvas at 1280 x 720 again"
    );
}

/// The asset reader's retry policy (`render/asset_fetch.rs`): a broken
/// download is tried four times in all with growing waits, and an answer
/// that will not change on a retry is given up at once.
#[test]
fn a_broken_download_is_retried_and_a_missing_file_is_not() {
    use client::render::asset_fetch::{retry_after_ms, Failed};

    for failed in [Failed::Network, Failed::Status(503), Failed::Status(429)] {
        let waits: Vec<u32> = (0..).map_while(|n| retry_after_ms(n, failed)).collect();
        assert_eq!(
            waits.len(),
            3,
            "{failed:?}: three retries, four tries in all"
        );
        assert!(
            waits.windows(2).all(|w| w[0] < w[1]),
            "{failed:?}: waits grow: {waits:?}"
        );
    }
    for failed in [404, 403, 400, 410].map(Failed::Status) {
        assert_eq!(retry_after_ms(0, failed), None, "{failed:?} is retried");
    }
    // The page's register call comes before `DefaultPlugins`: after it, the
    // AssetPlugin has already kept Bevy's panicking reader.
    let play = include_str!("../../client-web/src/lib.rs");
    let reg = play
        .find("asset_fetch::source(")
        .expect("client-web registers the reader");
    let plugins = play.find("DefaultPlugins").expect("DefaultPlugins");
    assert!(
        reg < plugins,
        "the reader is registered after DefaultPlugins"
    );
}

/// A returning player's own hatchet does not wait with everyone else's.
#[test]
fn what_the_belt_carries_is_not_held_back() {
    use client::render::asset_fetch::{later, want, wanted};
    let own = "models/held/stone_hatchet.glb";
    assert!(later(own) && !wanted("assets/models/held/stone_hatchet.glb"));
    want(own);
    want(own);
    assert!(wanted("assets/models/held/stone_hatchet.glb"));
    assert!(!wanted("assets/models/held/hatchet.glb"));
}

/// However slowly a page draws, the models that wait for the world pile up no
/// deeper than a few: every timer may fire between two of its frames, and each
/// frame makes chains for four pictures.
#[test]
fn held_back_models_go_no_faster_than_they_are_taken_in() {
    use client::render::asset_fetch::Line;
    let line = Line::new();
    let mut held: Vec<u32> = (0..100).map(|_| line.join()).collect();
    assert_eq!((line.before(held[0]), line.before(held[9])), (0, 9));
    // Its own hatchet jumps the queue, and takes nobody's turn away.
    assert!(line.go(held.pop().unwrap(), true));
    let (mut pile, mut deepest, mut frames) = (4usize, 0, 0);
    while !held.is_empty() || pile > 0 {
        line.frame(pile);
        pile = pile.saturating_sub(4);
        for _ in 0..50 {
            held.retain(|turn| {
                let went = line.go(*turn, false);
                pile += 4 * usize::from(went);
                !went
            });
        }
        deepest = deepest.max(pile);
        frames += 1;
        assert!(frames < 400, "{} never went", held.len());
    }
    assert!(deepest <= 12, "{deepest} pictures waited at once");
}

/// The page asks for every model at once, and however many arrive between two
/// of its frames, it unpacks a few of them. The town is what the loading
/// screen waits for, so it does not wait.
#[test]
fn a_page_unpacks_a_few_models_between_two_frames() {
    use client::render::asset_fetch::Line;
    let line = Line::new();
    let (mut arrived, mut pile, mut frames) = (140, 0usize, 0);
    while arrived > 0 {
        line.frame(pile);
        pile -= pile / 2;
        let before = arrived;
        while arrived > 0 && line.unpack(false) {
            arrived -= 1;
            pile += 4;
        }
        assert!(before - arrived <= 8 && pile <= 48, "{pile} at once");
        assert!(line.unpack(true), "the town waited behind the rest");
        frames += 1;
    }
    assert!(frames < 60, "{frames} frames to take 140 models in");
}

/// Which files a page may leave until the world is on screen
/// (`asset_fetch::later`). The tree itself is the table: a model added to the
/// wrong side of it shows up here.
#[test]
fn what_the_first_frame_shows_is_never_fetched_late() {
    use client::render::asset_fetch::later;
    use client::render::{props, town};

    for path in [
        "models/held/assault_rifle.glb",
        "models/held/skins/ember_hatchet.glb",
        "models/held/burlap_hood.glb",
        "assets/models/held/hammer.glb",
        "models/mob/fel/wolf_c_carcass.glb",
    ] {
        assert!(later(path), "{path} is in front of the first frame");
    }
    assert!(!later(town::TOWN_GLB), "the loading screen waits for this");
    for (what, path, _) in props::PICKUP_GLB {
        assert!(!later(path), "{what:?} lies on the ground: {path}");
    }
    // What the page warms is what it wants first.
    let js = include_str!("../../client-web/web/app.js");
    let list = js
        .split_once("const WARM = [")
        .and_then(|(_, r)| r.split_once("];"))
        .expect("app.js has its WARM list")
        .0;
    let warm: Vec<_> = list.split('"').skip(1).step_by(2).collect();
    assert!(warm.contains(&town::TOWN_GLB) && warm.contains(&"models/held/torch.glb"));
    for path in &warm {
        assert!(!later(path), "warmed and then held back: {path}");
    }

    let assets = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets"));
    for path in &warm {
        assert!(assets.join(path).is_file(), "no {path}");
    }
    // Everything outside the hand and the carcasses loads first: icons (the
    // desktop's splash waits for them), shaders, textures, sites, props.
    let mut dirs = vec![assets.to_path_buf()];
    let mut late = 0;
    while let Some(dir) = dirs.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
                continue;
            }
            let rel = p
                .strip_prefix(assets)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if later(&rel) {
                late += 1;
                assert!(
                    rel.starts_with("models/held/") || rel.ends_with("_carcass.glb"),
                    "{rel} is held back"
                );
            }
        }
    }
    assert!(late > 100, "only {late} files wait: the held models moved");
}
