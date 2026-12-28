//! `cargo run -p client --features render --bin gates -- [addr] [--capture <dir>]`
//! — the desktop client with a window on it (`RENDER.md`).
//!
//! **Bevy draws; it does not decide.** `sim-core` is the authority and carries
//! the walls — zero allocation in the tick, no `HashMap` iteration, replay
//! determinism — and `ClientCore` owns prediction and interpolation. Every
//! system under `client::render` reads those and writes transforms. The day
//! world state starts living in Bevy components is the day those walls stop
//! meaning anything, and nothing in CI would catch it, so the boundary is a
//! rule rather than a preference: **no gameplay state in the ECS.**
//!
//! `--capture <dir>` runs the probe harness instead of a player: settle on
//! observable state, warm the pipelines, shoot a fixed vantage list, exit,
//! leaving a `manifest.json` of what was logged while it shot.
//!
//! `--server` and `--identity` are how the **elo launcher** starts this
//! binary — a depot's launch block names them (`ci/depot.py`). Parsing lives
//! in `client::args` so the two binaries cannot disagree about a flag.

use bevy::prelude::*;
use client::args::{self, Parsed};
use client::elo::Player;
use client::render::screen::Who;
use client::render::{GatesRenderPlugin, Net, Rt, Start, WorldId};
use client::{client_endpoint, Session};

fn main() -> AppExit {
    // **First, before anything can panic.** A crash writes the same document
    // a player's `F7` writes, into the same directory, and then hands off to
    // the hook it displaced so the message and the backtrace still print —
    // `render::report::install_panic_hook` explains why it chains rather than
    // replaces. Installed on a capture run too, unlike every other key and
    // socket this client owns: this one writes no frame and opens nothing, and
    // a probe that dies is exactly when the file is worth having.
    client::render::report::install_panic_hook();

    let a = match args::parse(std::env::args().skip(1)) {
        Parsed::Run(a) => *a,
        Parsed::Help => {
            println!("{}", args::USAGE);
            return AppExit::Success;
        }
        Parsed::Bad(why) => {
            eprintln!("gates: {why}\n\n{}", args::USAGE);
            std::process::exit(2);
        }
    };
    #[cfg(target_os = "linux")]
    if let Some(why) = x11_missing() {
        eprintln!("gates: {why}");
        std::process::exit(1);
    }
    let server = a.server.clone();
    let capture = a.capture.clone();
    // A reused `--capture` directory's manifest is the last run's: gone
    // before the connect below, which can still fail and exit without
    // writing this run's (`render::capture::Capture::begin` writes it).
    if let Some(dir) = &capture {
        client::render::capture::forget_manifest(dir);
    }
    // **Who connects before the window, and who does not.**
    //
    // Only `--capture` does, now. The probe harness is a gate: a client that
    // draws a world it is not connected to lies for its first few frames, and
    // a harness that could photograph a half-finished handshake is a harness
    // whose frames depend on the network. So its connect stays a hard
    // precondition here.
    //
    // **A launcher join used to be the other one, and that was the defect.**
    // `--server` meant the player had already chosen, so the client connected
    // here and `exit(1)`'d on failure — into a terminal a double-clicked game
    // does not have, after a black window that had not opened yet. It goes
    // through `Screen::Boot` now: the window comes up first, the splash says
    // what it is doing, and the connect runs in `Screen::Connecting`, which
    // has owned a timeout, an Esc and a failure arm that names the reason
    // since it existed. The player is still not asked to choose twice —
    // `chosen` carries that — they are just allowed to survive a dead shard.
    // `--spectate` connects before the window too, for the capture run's
    // reason inverted: a watcher has no menu to pick from — its seat is the
    // whole of what it asked for — so a refusal belongs on the terminal that
    // typed the flag, with the shard's own sentence.
    let straight_in = capture.is_some() || a.spectate.is_some();

    // `--film`: the tape is the world, loaded before the window for the
    // capture run's reason — a broken shot list or a stale tape belongs on
    // the terminal that typed the flag.
    // `--clip` is a film whose shot list is a clip style's, its shots kept
    // beside the tape and joined into one video when the run ends.
    let clip = a.clip.as_deref().map(|tape| {
        let style = a.style.as_deref().unwrap_or(client::clip::STYLES[0]);
        let json = client::clip::script(style).unwrap_or_default();
        let mut script = client::render::film::Script::parse(&json).unwrap_or_else(|e| {
            eprintln!("gates: clip style {style}: {e}");
            std::process::exit(2);
        });
        script.recording = tape.to_path_buf();
        script.out = tape.with_extension("shots");
        if let Some(px) = a.max_height {
            script.fit_height(px);
        }
        (script, tape.with_extension("mp4"))
    });
    let cut = clip.as_ref().map(|(s, out)| (s.out.clone(), out.clone()));
    let film = a.film.as_deref().map(|path| {
        client::render::film::Script::load(path).unwrap_or_else(|e| {
            eprintln!("gates: {e}");
            std::process::exit(2);
        })
    });
    let film = film.or(clip.map(|c| c.0)).map(|mut script| {
        let tape = std::fs::File::open(&script.recording)
            .and_then(|f| client::film::read(&mut std::io::BufReader::new(f)))
            .unwrap_or_else(|e| {
                eprintln!("gates: {}: {e}", script.recording.display());
                std::process::exit(2);
            });
        script.anchor(tape.end_ms() / 1000.0);
        println!(
            "gates: filming {} shot(s) from {} ({:.0} s of tape)",
            script.shots.len(),
            script.recording.display(),
            tape.end_ms() / 1000.0
        );
        let (session, replay) = Session::replay(tape);
        (script, session, replay)
    });

    // The launcher handshake used to be here too, before the window, because
    // it is a blocking round trip over a local socket and must never happen
    // inside a frame. It still must not; it happens on a thread from the boot
    // splash instead (`render/boot.rs`), which is the same rule with a window
    // already up. A capture run resolves it here and asks nobody, because a
    // gate that reaches for a socket outside the repo is a gate whose result
    // depends on what else is running on the box.
    let who = match a.identity.as_deref() {
        Some(id) => Player::Declared(id.to_string()),
        None => Player::Anonymous,
    };
    if straight_in || a.no_launcher {
        println!("gates: {}", who.line());
    }

    let address = match a.address() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("gates: {e}");
            std::process::exit(1);
        }
    };
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let session = straight_in.then(|| {
        rt.block_on(async {
            let endpoint = client_endpoint(&server, a.cert_hash.as_deref()).unwrap_or_else(|e| {
                eprintln!("gates: {e}");
                std::process::exit(1);
            });
            let joined = match a.spectate {
                Some(target) => Session::watch(&endpoint, &server, target).await,
                None => Session::connect(&endpoint, &server, address, client::elo::sign_siwe).await,
            };
            joined.unwrap_or_else(|e| {
                match client::elo::take_refusal() {
                    Some(launcher) => eprintln!("gates: {e} ({launcher})"),
                    None => eprintln!("gates: {e}"),
                }
                std::process::exit(1);
            })
        })
    });
    // A film's session is the tape's, built above; `--film` refuses every
    // flag that would have connected one.
    let (film, session) = match film {
        Some((script, replayed, replay)) => (Some((script, replay)), Some(replayed)),
        None => (None, session),
    };
    let straight_in = straight_in || film.is_some();
    if let Some(s) = &session {
        match &s.watching {
            Some(w) => println!("gates: {}", client::ui::spectate::label(w)),
            None => println!(
                "gates: in the world — player {} seed {} tick {}",
                s.welcome.player_id, s.welcome.seed, s.welcome.tick
            ),
        }
    }

    // **The asset loader's thread gets a deep stack.** `bevy_gltf` blocks on
    // a scope while a model's textures load, and while it waits the IO thread
    // runs the next queued load, which blocks on its own scope: one nested
    // set of frames per model in flight. With ~60 models at boot and one IO
    // thread (a 4-core box), that overflowed the default 2 MiB and aborted
    // the client before its first frame whenever the CPU was busy enough for
    // the loads to queue up. Same thread count Bevy picks; `TaskPoolPlugin`
    // keeps a pool that already exists.
    bevy::tasks::IoTaskPool::get_or_init(|| {
        bevy::tasks::TaskPoolBuilder::default()
            .num_threads((bevy::tasks::available_parallelism() / 4).clamp(1, 4))
            .stack_size(32 << 20)
            .thread_name("IO Task Pool".to_string())
            .build()
    });

    let mut app = App::new();
    app.set_error_handler(client::render::on_error);
    // **The asset root is the executable's directory, not the working one.**
    // Bevy resolved `textures/rock_albedo.jpg` to `target/debug/assets/...`
    // and logged `Path not found` — while the renderer carried on drawing a
    // white fallback, so three successive material changes measured
    // BYTE-IDENTICAL statistics and looked like physics. That is the shape of
    // this whole class: a missing texture is not an error the image shows you.
    //
    // Resolved here rather than by a symlink so the same binary works from a
    // repo checkout and from a shipped layout with `assets/` beside the exe.
    let mut assets = AssetPlugin::default();
    if let Ok(cwd) = std::env::current_dir() {
        let repo = cwd.join("assets");
        if repo.is_dir() {
            assets.file_path = repo.to_string_lossy().into_owned();
        }
    }
    let mut window = WindowPlugin {
        primary_window: Some(Window {
            title: "Gates".into(),
            // WM_CLASS on X11, app_id on Wayland: what a desktop entry matches.
            name: Some("gates".into()),
            ..default()
        }),
        ..default()
    };
    if let Some((script, _)) = &film {
        // The frame is the film's, not the box's: exactly the shot list's
        // size (times its supersample), and never resized by a window manager.
        let (w, h) = script.window();
        window.primary_window = Some(Window {
            title: "gates — film".into(),
            resolution: bevy::window::WindowResolution::new(w, h).with_scale_factor_override(1.0),
            resizable: false,
            ..default()
        });
    }
    // bevy_audio's rodio stream would open the device a second time and mix
    // nothing: the engine owns the device through cpal (`render/audio_out.rs`).
    let mut plugins = DefaultPlugins
        .build()
        .disable::<bevy::audio::AudioPlugin>()
        // Nothing in the game reads a gamepad, and gilrs' Windows thread
        // panics on a pad unplugged as it is first read: a false crash report.
        .disable::<bevy::gilrs::GilrsPlugin>()
        .set(assets)
        .set(window);
    if capture.is_some() {
        // Every warning and error the client logs goes into the probe's
        // `manifest.json` as well as to the terminal — the `Path not found`
        // above reached only the terminal, and the frame did not show it.
        plugins = plugins.set(bevy::log::LogPlugin {
            custom_layer: client::render::capture::log_layer,
            ..default()
        });
    }
    app.add_plugins(plugins);
    if let Some((script, replay)) = film {
        // One frame is 1/fps of screen time however long lavapipe took to
        // draw it — the film's frame clock (`render::film`).
        app.insert_resource(bevy::time::TimeUpdateStrategy::ManualDuration(
            std::time::Duration::from_secs_f64(1.0 / script.fps as f64),
        ));
        app.insert_resource(client::render::film::Film::new(script, replay));
    }
    app.insert_resource(Who(who));
    // The runtime outlives every session, which is why it is its own
    // resource now: on the menu path there is no session yet to hold it.
    app.insert_non_send_resource(Rt(rt));

    if let Some(session) = session {
        app.insert_resource(WorldId {
            blight_salt: session.welcome.blight_salt,
            ..WorldId::with_haven(session.welcome.seed, *session.core.haven())
        });
        app.insert_non_send_resource(Net {
            session,
            sel: 0,
            light: false,
            stance: Default::default(),
            farm_sent: None,
        });
    }
    // The pin rides to the connect screen with the address it belongs to.
    if let Some(hash) = &a.cert_hash {
        app.insert_resource(client::render::screen::Pin {
            addr: server.clone(),
            hash: hash.clone(),
        });
    }
    let start = Start {
        direct: server,
        servers_url: a.servers_url.clone(),
        connected: straight_in,
        // The bit the menu turns on: an address the launcher chose must not be
        // second-guessed by a screen asking the player to choose again. It is
        // separate from `connected` now, because the two stopped being the
        // same thing the moment the launcher's connect became a state.
        chosen: straight_in || a.server_given,
        identity: a.identity.clone(),
        no_launcher: a.no_launcher,
        no_hud: a.no_hud || a.film.is_some() || a.clip.is_some(),
        pin_hour: a.pin_hour_pm.map(|pm| pm as f32 / 1000.0),
        pin_weather: a.pin_weather,
    };
    if let Some(step) = a.guide_step {
        app.insert_resource(client::render::guide::Stage(step));
    }
    app.add_plugins(GatesRenderPlugin { start, capture });
    app.add_systems(Update, window_icon);
    // **Returned, not discarded.** `App::run` hands back an `AppExit`, which
    // implements `Termination` — dropping it means a capture run that failed
    // its own file check still exits 0, and a gate reading that exit code
    // would call it a pass. Measured: with the return discarded, a capture
    // that wrote five of six vantages printed "1 of 6 vantages did not reach
    // disk" and exited 0 anyway.
    let exit = app.run();
    if let (Some((shots, out)), true) = (cut, exit.is_success()) {
        match client::clip::cut(&shots, &out) {
            Ok(()) => println!("gates: clip → {}", out.display()),
            Err(e) => {
                eprintln!("gates: {e}");
                return AppExit::error();
            }
        }
    }
    exit
}

/// The Gates sigil on the window and the taskbar: the same plate as the
/// store's `gates-square.jpg`, cut from `art/gates/gates-sigil.png` in
/// the platform repo (`crates/client/icon/`). Bevy 0.18 has no icon field, so it goes
/// on the winit window the first frame that window exists. X11 and Windows
/// draw it; Wayland and macOS read an icon from the desktop entry or bundle.
fn window_icon(
    mut done: Local<bool>,
    primary: Query<Entity, With<bevy::window::PrimaryWindow>>,
    _main_thread: bevy::ecs::system::NonSendMarker,
) {
    if *done {
        return;
    }
    let Ok(entity) = primary.single() else {
        return;
    };
    bevy::winit::WINIT_WINDOWS.with_borrow(|windows| {
        let Some(w) = windows.get_window(entity) else {
            return;
        };
        *done = true;
        match icon() {
            Some(icon) => w.set_window_icon(Some(icon)),
            None => warn!("window icon did not decode; the window keeps the default"),
        }
    });
}

fn icon() -> Option<winit::window::Icon> {
    let bytes: &[u8] = include_bytes!("../../icon/gates-256.png");
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let frame = reader.next_frame(&mut buf).ok()?;
    buf.truncate(frame.buffer_size());
    let rgba = match frame.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return None,
    };
    winit::window::Icon::from_rgba(rgba, frame.width, frame.height).ok()
}

/// The X11 library winit `dlopen`s for the keyboard, asked for before the
/// window: without it winit panics deep in its X11 backend (#524), and that
/// is a crash report for a package the player has not installed. Under
/// Wayland winit does not need it.
#[cfg(target_os = "linux")]
fn x11_missing() -> Option<&'static str> {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        return None;
    }
    // SAFETY: loading a system library whose initialisers are the
    // distribution's; winit loads this same one a moment later.
    let found = ["libxkbcommon-x11.so.0", "libxkbcommon-x11.so"]
        .into_iter()
        .any(|name| unsafe { libloading::Library::new(name) }.is_ok());
    (!found).then_some(
        "this system is missing libxkbcommon-x11, which the window needs on X11. \
         Install it (Debian/Ubuntu: `sudo apt install libxkbcommon-x11-0`; \
         Fedora: `sudo dnf install libxkbcommon-x11`; Arch: `sudo pacman -S libxkbcommon-x11`) \
         and start the game again.",
    )
}
