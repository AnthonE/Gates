//! The browser's asset reader: Bevy's, with retries, and with no `unwrap` on
//! the network.
//!
//! Bevy's `HttpWasmAssetReader` (bevy_asset 0.18 `io/wasm.rs:80`) unwraps the
//! body read, so a download that breaks after its headers arrive panics the
//! whole module. Seen on the public page on 2026-10-13: Cloudflare's HTTP/3
//! answered one file `net::ERR_QUIC_PROTOCOL_ERROR` mid-body, and the session
//! died 116 s in with `Result::unwrap()` on `TypeError: Failed to fetch`.
//!
//! This one tries a file up to four times when the failure looks transient (a
//! dropped connection, a reset body, 408, 429 or a 5xx), waiting longer each
//! time, and otherwise hands Bevy an error, which fails that one asset and
//! keeps the session alive. 403 and 404 are still "not found", as in Bevy's.
//!
//! It also keeps what the first frame does not show out of the first frame's
//! way: a page asks for every model in one burst, so while the loading screen
//! is up a [`later`] file waits for it to end. And it unpacks no more models
//! between two frames than the page can hold ([`Line`]).
//!
//! [`retry_after_ms`], [`later`] and [`Line`] are the whole policy, pure and on
//! every target, so `tests/web.rs` gates them natively. The reader itself is
//! wasm-only and `client-web` registers it as the default source before
//! `AssetPlugin`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, PoisonError};

/// How one try at a file failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// No complete response: the request or its body never arrived.
    Network,
    /// The server answered with this status.
    Status(u16),
}

/// The wait before each retry, in order. Three retries, four tries in all,
/// about 4.6 s of waiting before a file is given up on.
const BACKOFF_MS: [u32; 3] = [400, 1_200, 3_000];

/// How long to wait before trying again after try `attempt` (0-based) failed
/// this way, or `None` to give up.
pub fn retry_after_ms(attempt: u32, failed: Failed) -> Option<u32> {
    let transient = match failed {
        Failed::Network => true,
        Failed::Status(s) => s == 408 || s == 429 || (500..=599).contains(&s),
    };
    if !transient {
        return None;
    }
    BACKOFF_MS.get(attempt as usize).copied()
}

/// The held models a new body can see before it owns anything: the spawn kit,
/// and the ones that lie on the ground (`props::PICKUP_GLB`).
const FIRST_HELD: [&str; 7] = [
    "bat.glb",
    "torch.glb",
    "stone.glb",
    "metal_ore.glb",
    "sulfur_ore.glb",
    "wood.glb",
    "mushrooms.glb",
];

/// May this file arrive after the world is on screen? Every other tool,
/// weapon, garment and skin, and the carcasses: about a third of the
/// models' bytes. **Nothing the loading screen waits for may be here**, and
/// no icon: the desktop's splash waits for those.
pub fn later(path: &str) -> bool {
    match path.split_once("models/held/") {
        Some((_, name)) => !FIRST_HELD.contains(&name),
        None => path.ends_with("_carcass.glb"),
    }
}

/// Up while the loading screen is ([`hold`], [`open`]).
static HOLDING: AtomicBool = AtomicBool::new(false);

/// The loading screen is up: keep the [`later`] files back.
pub fn hold() {
    HOLDING.store(true, Ordering::Relaxed);
}

/// The world is on screen: let them go.
pub fn open() {
    HOLDING.store(false, Ordering::Relaxed);
}

/// [`later`] files this player needs at once after all ([`want`]).
static WANTED: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());

/// Let one held-back file go now: it is on the player's own belt, and a
/// returning player must not enter the world with an empty hand.
pub fn want(path: &'static str) {
    let mut wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
    if !wanted.contains(&path) {
        wanted.push(path);
    }
}

/// How fast a page takes its models in: no faster than it draws.
///
/// A model's maps are unpacked whole the moment its bytes reach the loader,
/// and each is copied again for every upload, a copy the page holds until the
/// graphics card has caught up. Left to the network, a page drawing a frame
/// every two seconds unpacked 560 maps in twenty of them, and its heap went
/// from 0.6 to 2 GB.
pub struct Line {
    asked: AtomicU32,
    gone: AtomicU32,
    /// Pictures held whole until they get their mip chain: what
    /// `mipmap::drain` found this frame, and a model's worth for each file let
    /// in since, whose pictures it has not seen yet.
    waiting: AtomicU32,
}

/// How many pictures may be waiting when the next model is unpacked.
const ROOM: u32 = 32;
/// And when the next held-back file goes, with the world already on screen:
/// one frame's worth of the mip pass.
const CALM: u32 = 4;
/// How many a model brings.
const A_MODELS_MAPS: u32 = 4;

impl Line {
    pub const fn new() -> Self {
        Self {
            asked: AtomicU32::new(0),
            gone: AtomicU32::new(0),
            waiting: AtomicU32::new(0),
        }
    }

    /// Unpack a model now? Yes at once for one the loading screen is waiting
    /// for (`first`).
    pub fn unpack(&self, first: bool) -> bool {
        let room = self.waiting.load(Ordering::Relaxed) < ROOM;
        if room || first {
            self.waiting.fetch_add(A_MODELS_MAPS, Ordering::Relaxed);
        }
        room || first
    }

    /// Join the held-back files' queue: this one's number.
    pub fn join(&self) -> u32 {
        self.asked.fetch_add(1, Ordering::Relaxed)
    }

    /// How many files are still before number `turn`.
    pub fn before(&self, turn: u32) -> u32 {
        turn.saturating_sub(self.gone.load(Ordering::Relaxed))
    }

    /// Number `turn` goes, if it may: out of turn and out of room when it is
    /// `wanted`.
    pub fn go(&self, turn: u32, wanted: bool) -> bool {
        let calm = self.waiting.load(Ordering::Relaxed) <= CALM;
        if !wanted && (self.before(turn) > 0 || !calm) {
            return false;
        }
        self.gone.fetch_add(1, Ordering::Relaxed);
        self.waiting.fetch_add(A_MODELS_MAPS, Ordering::Relaxed);
        true
    }

    /// A frame has begun with `n` pictures waiting for their chain.
    pub fn frame(&self, n: usize) {
        self.waiting.store(n as u32, Ordering::Relaxed);
    }
}

impl Default for Line {
    fn default() -> Self {
        Self::new()
    }
}

/// The page's own.
pub static LINE: Line = Line::new();

/// Did [`want`] name this file? `url` is the asset path under any root.
pub fn wanted(url: &str) -> bool {
    let wanted = WANTED.lock().unwrap_or_else(PoisonError::into_inner);
    wanted.iter().any(|p| url.ends_with(p))
}

#[cfg(target_arch = "wasm32")]
pub use wasm::{bytes, source};

#[cfg(target_arch = "wasm32")]
mod wasm {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;
    use std::sync::Arc;

    use bevy::asset::io::{
        AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, Reader, VecReader,
    };
    use bevy::log::warn;
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::JsFuture;

    use super::{later, retry_after_ms, wanted, Failed, HOLDING, LINE};
    use crate::net::web::js_err;
    use crate::render::town::TOWN_GLB;

    /// The default asset source for a page: files under `root`, relative to
    /// the page's own URL, as Bevy's reader resolves them.
    pub fn source(root: &'static str) -> AssetSourceBuilder {
        AssetSourceBuilder::new(move || {
            Box::new(RetryingReader {
                root: PathBuf::from(root),
            })
        })
    }

    struct RetryingReader {
        root: PathBuf,
    }

    /// One try: the whole body, or how it failed and why, in words.
    async fn once(url: &str) -> Result<Vec<u8>, (Failed, String)> {
        let window = web_sys::window().ok_or((Failed::Network, "no window".to_string()))?;
        let resp = JsFuture::from(window.fetch_with_str(url))
            .await
            .map_err(|e| (Failed::Network, js_err("fetch", &e)))?;
        let resp: web_sys::Response = resp
            .dyn_into()
            .map_err(|e| (Failed::Network, js_err("response", &e)))?;
        let status = resp.status();
        if status != 200 {
            return Err((Failed::Status(status), format!("HTTP {status}")));
        }
        let body = resp
            .array_buffer()
            .map_err(|e| (Failed::Network, js_err("body", &e)))?;
        let buf = JsFuture::from(body)
            .await
            .map_err(|e| (Failed::Network, js_err("body", &e)))?;
        Ok(js_sys::Uint8Array::new(&buf).to_vec())
    }

    async fn sleep_ms(ms: u32) {
        let wait = js_sys::Promise::new(&mut |resolve, _| {
            let armed = web_sys::window().and_then(|w| {
                w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms as i32)
                    .ok()
            });
            if armed.is_none() {
                let _ = resolve.call0(&JsValue::NULL);
            }
        });
        let _ = JsFuture::from(wait).await;
    }

    /// How often a held-back file looks again, and the longest it waits: a
    /// path in [`later`] that turns out to be needed costs that and no more.
    const HOLD_POLL_MS: u32 = 250;
    const HOLD_MAX_MS: u32 = 60_000;

    /// The least gap between held-back files once they go. Each is parsed and
    /// its maps decoded on the page's one thread, so a hundred at once would
    /// stall the first seconds of play.
    const HOLD_GAP_MS: u32 = 40;

    /// How often a model that has arrived looks for room to be unpacked.
    const ROOM_POLL_MS: u32 = 8;

    /// Wait out the loading screen, then for this file's turn ([`Line`]), or
    /// until the player turns out to be carrying what it draws.
    async fn wait_for_world(url: &str) {
        let mut waited = 0;
        while HOLDING.load(Ordering::Relaxed) && waited < HOLD_MAX_MS && !wanted(url) {
            sleep_ms(HOLD_POLL_MS).await;
            waited += HOLD_POLL_MS;
        }
        if waited == 0 || wanted(url) {
            return;
        }
        let turn = LINE.join();
        loop {
            // The nearer its turn, the sooner it looks again.
            sleep_ms(HOLD_GAP_MS * LINE.before(turn).clamp(1, 25)).await;
            if LINE.go(turn, wanted(url)) {
                return;
            }
        }
    }

    /// One file's whole body, with the reader's retries: `None` once it has
    /// failed for good. For the bytes the game reads itself rather than
    /// through Bevy (the sound bank's recordings, `render::audio`).
    pub async fn bytes(url: String) -> Option<Vec<u8>> {
        let mut attempt = 0;
        loop {
            let (failed, why) = match once(&url).await {
                Ok(bytes) => return Some(bytes),
                Err(e) => e,
            };
            let Some(ms) = retry_after_ms(attempt, failed) else {
                warn!("{url}: {why} ({} tries)", attempt + 1);
                return None;
            };
            sleep_ms(ms).await;
            attempt += 1;
        }
    }

    impl RetryingReader {
        async fn fetch(&self, path: PathBuf) -> Result<VecReader, AssetReaderError> {
            let url = path.to_string_lossy().into_owned();
            if later(&url) {
                wait_for_world(&url).await;
            }
            let mut attempt = 0;
            loop {
                let (failed, why) = match once(&url).await {
                    Ok(bytes) => {
                        let first = url.ends_with(TOWN_GLB);
                        while url.ends_with(".glb") && !LINE.unpack(first) {
                            sleep_ms(ROOM_POLL_MS).await;
                        }
                        return Ok(VecReader::new(bytes));
                    }
                    Err(e) => e,
                };
                let Some(ms) = retry_after_ms(attempt, failed) else {
                    return Err(match failed {
                        Failed::Status(403 | 404) => AssetReaderError::NotFound(path),
                        Failed::Status(s) => AssetReaderError::HttpError(s),
                        Failed::Network => AssetReaderError::Io(Arc::new(std::io::Error::other(
                            format!("{url}: {why} ({} tries)", attempt + 1),
                        ))),
                    });
                };
                warn!("asset {url}: {why}; retrying in {ms} ms");
                sleep_ms(ms).await;
                attempt += 1;
            }
        }
    }

    impl AssetReader for RetryingReader {
        async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
            self.fetch(self.root.join(path)).await
        }

        /// No `.meta` files ship and the page sets `AssetMetaCheck::Never`,
        /// so this is never asked; answered without a request if it is.
        async fn read_meta<'a>(
            &'a self,
            path: &'a Path,
        ) -> Result<impl Reader + 'a, AssetReaderError> {
            Err::<VecReader, _>(AssetReaderError::NotFound(self.root.join(path)))
        }

        async fn read_directory<'a>(
            &'a self,
            _path: &'a Path,
        ) -> Result<Box<PathStream>, AssetReaderError> {
            // Bevy's answer too: HTTP has no listing, so a folder is empty.
            Ok(Box::new(bevy::tasks::futures_lite::stream::empty()))
        }

        async fn is_directory<'a>(&'a self, _path: &'a Path) -> Result<bool, AssetReaderError> {
            Ok(false)
        }
    }
}
