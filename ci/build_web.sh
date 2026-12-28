#!/usr/bin/env bash
# Build the browser client into a directory a static server can serve.
#
#   ./ci/build_web.sh [outdir]        # default: target/webdist
#
# Then serve it and open it. `http://localhost` is a secure context, which is
# what WebTransport requires of the PAGE; the shard it dials is `https://`
# either way.
#
#   python3 -m http.server 8080 --directory target/webdist
#
# **Not a gate and it never will be.** It needs `wasm-bindgen`, and what it
# produces has to be looked at in a browser — `CLAUDE.md` is explicit that no
# gate in this repo starts a browser and none should. What CI checks is that
# the crate COMPILES for the target (`ci/gates.sh`, the wasm gate); a person
# opening the page is the rest, which is the same division the native client
# has had since the visual gate was retired.
set -euo pipefail
cd "$(dirname "$0")/.."

# **Not `target/web`, and this is not cosmetic.** `[profile.web]` in the root
# `Cargo.toml` makes `target/web/` cargo's own host-artifact directory for that
# profile, so `ci/gates.sh`'s `cargo build -p client-web --profile web` drops
# `deps/`, `build/`, `examples/` and `incremental/` straight into it — AFTER
# this script has staged and left. Measured 2026-09-12: a page staged at 85 MB
# was 222 MB and 743 files once the gates had run, and the publish that nearly
# went out carried .rlib, .rmeta, .so and the absolute build paths inside the
# .d files onto a public web root. The staging directory and a profile
# directory must not be the same path.
out="${1:-target/webdist}"

# A named outdir can re-make the same mistake, so ask rather than type: the
# profile list comes out of Cargo.toml, and `debug`/`release` are cargo's own
# two whether or not they are written there.
for p in $(sed -n 's/^\[profile\.\([A-Za-z0-9_-]*\)\]$/\1/p' Cargo.toml) debug release; do
  [ "${out%/}" = "target/$p" ] && {
    echo "refusing to stage into target/$p — cargo owns that path for profile" >&2
    echo "'$p', and its artifacts would land in the page after this script exits." >&2
    exit 1
  }
done

# **The CLI and the crate must be the same version.** wasm-bindgen generates
# glue against an ABI it also emits into the module, and a mismatch produces a
# module that loads and then fails on a call — so it is checked here rather
# than discovered there. One `Cargo.lock` for the workspace is what makes the
# crate side of this a single answer (see `crates/client-web/Cargo.toml`).
command -v wasm-bindgen >/dev/null || {
  echo "wasm-bindgen is not installed. cargo install wasm-bindgen-cli --version <the one in Cargo.lock>" >&2
  exit 1
}
want="$(grep -A1 '^name = "wasm-bindgen"$' Cargo.lock | sed -n 's/^version = "\(.*\)"$/\1/p' | head -1)"
have="$(wasm-bindgen --version | awk '{print $2}')"
[ "$want" = "$have" ] || {
  echo "wasm-bindgen CLI is $have and Cargo.lock resolves $want." >&2
  echo "They generate and consume the same ABI, so they have to agree:" >&2
  echo "  cargo install wasm-bindgen-cli --version $want" >&2
  exit 1
}

# **The `web` profile, not `--release`** (root `Cargo.toml`): a page is
# downloaded and then compiled by the browser, so bytes are a cost the native
# release never pays and its profile is tuned for the wrong thing. The size
# line at the end is the measurement; `findings/web-build-20260909.md` §16
# records what each profile knob bought.
# `WEB_PROFILE=release` keeps the function names for the day a browser stack
# is the thing being read (findings §16); the default is what ships.
profile="${WEB_PROFILE:-web}"
# Where cargo puts what it builds: `CARGO_TARGET_DIR` when one is set (a
# shared cache), `target/` otherwise. Every module below is read from here.
tgt="${CARGO_TARGET_DIR:-target}"

# ── the game, twice: WebGPU and WebGL2 ──────────────────────────────────────
# Bevy picks its GPU API at COMPILE time (`crates/client/build.rs`): under
# `webgpu` every WebGL workaround in the engine is gone, so one module cannot
# serve both. The page asks the browser for a WebGPU adapter before it
# downloads anything and fetches the module that browser can draw with
# (`web/app.js`, `pickModule`): `client_web_gpu*` — the desktop's frame,
# atmosphere and all — or `client_web*`, the WebGL2 fallback. Both builds
# write the same `client_web.wasm` under `target/`, so each is bound into the
# page before the next one is built. `WEB_MODULES=webgl2` builds one (a dev
# loop; `publish_web.sh` refuses a page without both).
modules="${WEB_MODULES:-webgl2 webgpu}"
first=1
for m in $modules; do
  case "$m" in
    webgl2) stem=client_web; features=() ;;
    webgpu) stem=client_web_gpu; features=(--features webgpu) ;;
    *) echo "WEB_MODULES: unknown module '$m' (webgl2, webgpu)" >&2; exit 1 ;;
  esac
  echo "== building client-web ($m) for wasm32-unknown-unknown (profile: $profile)"
  cargo build -p client-web --profile "$profile" --target wasm32-unknown-unknown \
    ${features[@]+"${features[@]}"}
  if [ "$first" = 1 ]; then
    rm -rf "$out"
    mkdir -p "$out"
    first=0
  fi
  echo "== generating the JS glue ($stem) into $out"
  wasm-bindgen --target web --no-typescript \
    --remove-producers-section \
    --out-name "$stem" \
    --out-dir "$out" \
    "$tgt/wasm32-unknown-unknown/$profile/client_web.wasm"
  # **Prove which one was bound.** Only wgpu's WebGPU backend imports
  # `requestAdapter`; a module that has it under the WebGL2 name (a feature
  # unified in from somewhere) or lacks it under the WebGPU one is the wrong
  # page, and it would load and draw nothing rather than fail here.
  if grep -qa '__wbg_requestAdapter_' "$out/${stem}_bg.wasm"; then got=webgpu; else got=webgl2; fi
  [ "$got" = "$m" ] || {
    echo "$stem: bound a $got module where the page expects $m" >&2
    exit 1
  }
done
cp crates/client-web/web/index.html crates/client-web/web/app.js "$out/"
# **The page's script by its own hash.** The edge in front of the origin keeps
# a `.js` for hours whatever the origin says (measured: `max-age=14400` on
# app.js, audio.js and the glue, while index.html and build.json revalidate),
# so a script under a fixed name is last publish's script on this publish's
# page. index.html is the no-cache file, so it carries the hash.
appv="$(sha256sum "$out/app.js" | cut -c1-12)"
sed -i "s|src=\"app.js\"|src=\"app.js?v=$appv\"|" "$out/index.html"
[ "$(grep -c 'app.js?v=' "$out/index.html" || true)" = 1 ] || {
  echo "index.html: expected exactly one src=\"app.js\" to version" >&2; exit 1; }
# The clip page (F9 in the world: `clip.html`, `clip.js`, `mp4.js`), its
# scripts by their own hashes for app.js's reason. mp4.js is imported by
# clip.js, so it is versioned inside clip.js before clip.js is hashed.
cp crates/client-web/web/clip.html crates/client-web/web/clip.js \
  crates/client-web/web/clip-fit.js crates/client-web/web/mp4.js "$out/"
mp4v="$(sha256sum "$out/mp4.js" | cut -c1-12)"
sed -i "s|\"./mp4.js\"|\"./mp4.js?v=$mp4v\"|" "$out/clip.js"
clipv="$(sha256sum "$out/clip.js" | cut -c1-12)"
fitv="$(sha256sum "$out/clip-fit.js" | cut -c1-12)"
sed -i "s|src=\"clip.js\"|src=\"clip.js?v=$clipv\"|; s|src=\"clip-fit.js\"|src=\"clip-fit.js?v=$fitv\"|" "$out/clip.html"
[ "$(grep -c '?v=' "$out/clip.html" || true)" = 2 ] && grep -q 'mp4.js?v=' "$out/clip.js" || {
  echo "clip.html/clip.js: expected their three scripts to version" >&2; exit 1; }
# The image an X post shows for the page's link (`twitter:image` in index.html):
# a crop of `assets/menu/dusk.jpg`, our own island, with the wordmark on it.
cp crates/client-web/web/card.jpg "$out/"
# The tab and home-screen icon: the Gates sigil, the same plate the desktop
# window carries (`crates/client/icon/`).
cp crates/client-web/web/favicon.png crates/client-web/web/apple-touch-icon.png "$out/"
# The menu's face is the game's (`render/ui.rs` embeds the same two files), and
# the page's CSP is `font-src 'self'`, so they ship beside it with their licence.
mkdir -p "$out/fonts"
cp crates/client/fonts/RobotoCondensed-Regular.ttf crates/client/fonts/RobotoCondensed-Bold.ttf \
  crates/client/fonts/LICENSE-ROBOTO.txt "$out/fonts/"

# ── the audio thread's module ───────────────────────────────────────────────
# The game's sound is rendered in Rust inside an `AudioWorkletProcessor`, which
# runs in a scope with no DOM, no `fetch` and no shared memory with the page —
# so it cannot be a corner of `client_web.wasm` (that module is Bevy and the
# transport, and none of it belongs in a callback with 2.7 ms to fill 128
# frames). `crates/sound-worklet` is a second, small cdylib over `sound`.
#
# **`--target no-modules`, and that is not a preference.** The glue it emits
# defines one global and contains no `import`, so the processor is a single
# script — an `AudioWorkletGlobalScope` has no module graph worth relying on,
# and static `import` inside a worklet has been uneven across browsers for
# years. The concatenation below is what `addModule` loads; the `.wasm` beside
# it is fetched by the PAGE and its bytes posted down the port, because a
# worklet cannot fetch anything itself (`app.js` says why not a compiled Module).
echo "== building sound-worklet for the AudioWorklet (profile: $profile)"
cargo build -p sound-worklet --profile "$profile" --target wasm32-unknown-unknown
wk="$(mktemp -d)"
trap 'rm -rf "$wk"' EXIT
wasm-bindgen --target no-modules --no-typescript \
  --remove-producers-section \
  --out-dir "$wk" \
  "$tgt/wasm32-unknown-unknown/$profile/sound_worklet.wasm"
cp "$wk/sound_worklet_bg.wasm" "$out/"
# The prelude goes FIRST: it supplies the `TextDecoder` a worklet scope lacks
# and the glue constructs at top level (`audio-prelude.js` has the measurement).
cat crates/client-web/web/audio-prelude.js "$wk/sound_worklet.js" \
  crates/client-web/web/audio-processor.js > "$out/audio.js"
# The glue has to have defined the global the processor calls, or the
# concatenation is two halves that load and then do nothing — silence with a
# 200 on every request, which is this page's recurring failure shape.
grep -q "registerProcessor" "$out/audio.js" || {
  echo "audio.js lost the processor registration" >&2; exit 1; }
grep -q "wasm_bindgen" "$out/audio.js" || {
  echo "audio.js has no wasm_bindgen global - wrong --target?" >&2; exit 1; }
printf "   audio.js %d bytes, sound_worklet_bg.wasm %d bytes\n" \
  "$(stat -c%s "$out/audio.js")" "$(stat -c%s "$out/sound_worklet_bg.wasm")"

# **Play the module before shipping it, where there is a node to do it with.**
# Not a browser and not a gate (`ci/gates.sh` has never needed node), but this
# is the one check that crosses the wasm ABI for real: it replays a
# Rust-authored fixture through the staged `audio.js` and compares every
# sample against what a native `Renderer` produced. Everything it catches —
# the glue not loading outside a DOM, `initSync` taking another shape,
# `out_ptr` at the wrong array, a detached view after the bank grows memory —
# is SILENCE with every Rust gate green, which is how the browser lost its
# sound for two days in the first place. A box with no node says so and ships;
# a box with one and a failing check does not ship.
if command -v node >/dev/null; then
  echo "== checking the audio module (fixture replay, no browser)"
  fxdir="$(mktemp -d)"; trap 'rm -rf "$wk" "$fxdir"' EXIT
  cargo run -q -p sound --example worklet_fixture -- "$fxdir/fixture.bin" \
    || { echo "could not build the worklet fixture" >&2; exit 1; }
  node ci/check_worklet.mjs "$out/audio.js" "$out/sound_worklet_bg.wasm" "$fxdir/fixture.bin" \
    || { echo "the staged audio module does not render what this tree renders" >&2; exit 1; }
else
  echo "== audio module check: no node, shipping unplayed (node ci/check_worklet.mjs …)"
fi

# **The assets, staged from `git ls-files` and never from a walk.**
#
# Bevy's wasm asset reader turns `AssetPlugin::file_path` ("assets") into a
# page-relative URL, so every `asset_server.load("textures/…")` is a fetch for
# `/assets/textures/…`. Until this existed the output directory held the page
# and the module and nothing else, so that was 100% of asset requests 404ing —
# not a hosting question for later, a missing step here.
#
# ⚠ **`cp -r assets "$out/"` is the bug this repo has already paid for once.**
# `ci/depot.py` staged with `shutil.copytree` and produced a **1.6 GB** depot
# against a 124 MB one, having swept in `assets/textures/candidates/` — 1.3 GB
# of raw sourcing downloads that `.gitignore` deliberately keeps out of the
# tree, and unvetted by construction, so it was a route around the licence
# rail as well as a 13× download. Every gate was green, because an untracked
# file is invisible to all of them. `git ls-files` makes `.gitignore` the one
# author of what ships and refuses to fall back to a walk.
echo "== staging assets/ (tracked files only)"
command -v git >/dev/null || { echo "git missing - refusing to stage by walking" >&2; exit 1; }
count=0
while IFS= read -r -d '' f; do
  mkdir -p "$out/$(dirname "$f")"
  cp "$f" "$out/$f"
  count=$((count + 1))
done < <(git ls-files -z assets/)
[ "$count" -gt 0 ] || { echo "git ls-files staged nothing from assets/ - refusing" >&2; exit 1; }
printf "   %d tracked asset files, %s\n" "$count" "$(du -sh "$out/assets" | cut -f1)"

# **The web asset variant: the staged models' KTX2 maps become JPEG, or PNG
# where a map has alpha.** The UASTC transcoder is C++ and is not in the
# browser build, so every model's
# glTF load failed there as `format requires transcoding` — 47 of them, and
# the island had no rocks, nodes, sites or held items. The conversion runs
# where the transcoder exists (natively, here) over the STAGED copy, in
# place, so the tree's files and every gate over them are untouched and the
# client needs no path seam. `crates/client/src/webassets.rs` is the whole
# argument, including why level 1 (512²) and not level 0.
echo "== converting the staged models for the browser (KTX2 -> JPEG/PNG)"
cargo run -q -p client --features webassets --bin web_assets -- "$out/assets/models"

# The page warms a short list of models while the menu is up (`app.js`, WARM).
# A renamed one would 404 there in silence, so it fails here.
warm="$(sed -n '/^const WARM = \[$/,/^\];$/s/^  "\(.*\)",$/\1/p' crates/client-web/web/app.js)"
[ -n "$warm" ] || { echo "app.js: found no WARM list to check" >&2; exit 1; }
for f in $warm; do
  [ -f "$out/assets/$f" ] || { echo "app.js warms assets/$f, which is not staged" >&2; exit 1; }
done

# **`wasm-opt`, when the box has one.** binaryen is what actually shrinks a
# Bevy module (findings §16 — the profile knobs bought four percent, the
# names section was the rest). Not required: a box without it ships the
# bindgen output, and says so, rather than failing a build over a tool the
# page does not need to run. `WASM_OPT=/path/to/wasm-opt` names one that is
# not on `$PATH` — the `binaryen` npm package ships one as
# `node_modules/binaryen/bin/wasm-opt`.
opt="${WASM_OPT:-$(command -v wasm-opt || true)}"
if [ -n "$opt" ] && [ -x "$opt" ]; then
  echo "== wasm-opt -Os ($opt)"
  for m in client_web_bg client_web_gpu_bg sound_worklet_bg; do
    [ -f "$out/$m.wasm" ] || continue
    before=$(stat -c%s "$out/$m.wasm")
    # `--enable-simd` because the modules are built `+simd128`
    # (`.cargo/config.toml`), and `--enable-multivalue` because rustc's wasm32
    # target has emitted it by default since 1.82.
    "$opt" -Os --enable-bulk-memory --enable-nontrapping-float-to-int \
      --enable-mutable-globals --enable-sign-ext --enable-reference-types \
      --enable-simd --enable-multivalue \
      -o "$out/$m.wasm.opt" "$out/$m.wasm"
    mv "$out/$m.wasm.opt" "$out/$m.wasm"
    printf "   wasm-opt: %s %d -> %d bytes\n" "$m" "$before" "$(stat -c%s "$out/$m.wasm")"
  done
else
  echo "== wasm-opt: not installed, shipping the bindgen output (npm i binaryen, or WASM_OPT=…)"
fi

# The size, printed rather than asserted. `findings/web-build-20260909.md` §4.2
# is the standing warning that a web build does not beat a depot on bytes — it
# beats it on ceremony — and this number is the headless floor, with no
# renderer and no assets in it.
# Each game module's size goes into `build.json` under its name, and the page
# reads the one it is about to fetch.
mods=""
for m in client_web client_web_gpu; do
  [ -f "$out/${m}_bg.wasm" ] || continue
  gzip -9 -n -c "$out/${m}_bg.wasm" > "$out/${m}_bg.wasm.gz"
  mraw=$(stat -c%s "$out/${m}_bg.wasm")
  mgz=$(stat -c%s "$out/${m}_bg.wasm.gz")
  name=$([ "$m" = client_web_gpu ] && echo webgpu || echo webgl2)
  # The pair's own hash: the page asks for glue and module by it, so a
  # cached glue from the last publish never meets this one's module
  # (wasm-bindgen hashes the import names, and a mismatch is a LinkError).
  sha=$(cat "$out/$m.js" "$out/${m}_bg.wasm" | sha256sum | cut -c1-64)
  printf "   %s_bg.wasm  %d bytes raw, %d gzipped (%s)\n" "$m" "$mraw" "$mgz" "$name"
  mods="$mods${mods:+,}\"$name\":{\"js\":\"$m.js\",\"wasm\":\"${m}_bg.wasm\",\"wasm_bytes\":$mraw,\"wasm_gz_bytes\":$mgz,\"sha256\":\"$sha\"}"
done
raw=$(stat -c%s "$out/client_web_bg.wasm" 2>/dev/null || echo 0)
# Written beside the module rather than measured and thrown away: the
# origin's `gzip_static` (the platform's `deploy/nginx/elopros.com.conf`, the
# `/games/gates/` block) serves this file to a browser that accepts gzip —
# with the Content-Length a streaming compressor cannot send, and no CPU
# spent per request on a 34 MB file. `-n` leaves the timestamp and name out
# of the header, so an unchanged module gzips to identical bytes and
# `publish_web.sh`'s `--link-dest` hard-links it across publishes like every
# other unchanged file. Without it the origin falls back to compressing on
# the fly; without either, measured 2026-09-12, the module went over the
# wire raw.
gzip -9 -n -c "$out/sound_worklet_bg.wasm" > "$out/sound_worklet_bg.wasm.gz"
# **Brotli twins, where the box has `brotli`.** Measured 2026-10-21 on the
# WebGL2 module: 45.9 MB raw, 14.5 MB gzip -9, **10.7 MB brotli -q 11** — a
# quarter of the download. The origin serves them (`brotli_static`, seen on
# the live page 2026-12-24).
if command -v brotli >/dev/null; then
  for f in client_web_bg client_web_gpu_bg sound_worklet_bg; do
    [ -f "$out/$f.wasm" ] || continue
    brotli -q 11 -f -o "$out/$f.wasm.br" "$out/$f.wasm"
    printf "   %s.wasm.br %d bytes\n" "$f" "$(stat -c%s "$out/$f.wasm.br")"
  done
else
  echo "== brotli: not installed, no .br twins (apt install brotli)"
fi
# The models too: they are most of what a page downloads.
echo "== compressing the staged models"
ci/web_twins.sh "$out/assets/models"
# The audio pair's hash, AFTER wasm-opt has had its turn at the module: the
# page asks for `audio.js` and `sound_worklet_bg.wasm` by it (`app.js`,
# openAudio), for the reason the game modules carry theirs.
audio_sha=$(cat "$out/audio.js" "$out/sound_worklet_bg.wasm" | sha256sum | cut -c1-64)
gz=$(stat -c%s "$out/client_web_bg.wasm.gz" 2>/dev/null || echo 0)

# What the menu reads before the module arrives: the download bar's
# denominator (with gzip on the wire Content-Length is the compressed size, and
# the page counts decompressed bytes) and the build line in its footer.
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
proto="$(sed -n 's/^pub const PROTO_VER: u16 = \([0-9]*\);$/\1/p' crates/protocol/src/lib.rs)"
commit="${GATES_GIT_SHA:-$(git rev-parse --short=9 HEAD 2>/dev/null || echo unknown)}"
printf '{"version":"%s","commit":"%s","proto":%s,"wasm_bytes":%d,"wasm_gz_bytes":%d,"modules":{%s},"audio":{"sha256":"%s"}}\n' \
  "$version" "$commit" "${proto:-null}" "$raw" "$gz" "$mods" "$audio_sha" > "$out/build.json"
echo "   build.json: $(cat "$out/build.json")"

# The website's guide tab (`/games/gates/guide/` reads `play/guide.json`):
# every item, recipe and animal off this build's content, its icons the
# assets staged above.
GUIDE_BUILT="$commit" cargo run -q --release -p content --example guide_json -- content assets \
  > "$out/guide.json"
echo "   guide.json: $(stat -c%s "$out/guide.json") bytes"
echo "== done: python3 -m http.server 8080 --directory $out"
