#!/usr/bin/env bash
# Write the compressed twins of a staged page's models: `x.glb.gz` and, where
# the box has `brotli`, `x.glb.br` beside each `.glb` over 64 KB.
#
#   ./ci/web_twins.sh <staged dir>       # ci/build_web.sh runs it last
#
# The origin serves a twin in place of the file it sits beside
# (`gzip_static`, `brotli_static`: the wasm modules go out that way), so a
# model costs no CPU per request. A twin over 90% of its model is dropped:
# most of a small tool is JPEG, and that is not worth a second file. `gzip -n`
# and brotli are both deterministic, so an unchanged model keeps its twins
# byte for byte.
set -euo pipefail
dir="${1:?usage: web_twins.sh <staged dir>}"
floor=65536

br=0
if command -v brotli >/dev/null; then br=1; else
  echo "   brotli: not installed, models get .gz twins only (apt install brotli)"
fi

# One model: write both twins, keep the ones that earn it.
twin() {
  local f="$1" raw t
  raw=$(stat -c%s "$f")
  gzip -9 -n -c "$f" > "$f.gz"
  if [ "$2" = 1 ]; then brotli -q 9 -w 24 -f -o "$f.br" "$f"; fi
  for t in "$f.gz" "$f.br"; do
    [ -f "$t" ] || continue
    if [ $(($(stat -c%s "$t") * 10)) -gt $((raw * 9)) ]; then rm "$t"; fi
  done
}
export -f twin
find "$dir" -name '*.glb' -size +"${floor}c" -print0 \
  | xargs -0 -r -P "$(nproc)" -I{} bash -euo pipefail -c 'twin "$1" "$2"' _ {} "$br"

# What a browser downloads for every model, by the encoding it accepts.
total() {
  local n=0 sum=0 f t
  while IFS= read -r -d '' f; do
    t="$f"
    if [ -n "$1" ] && [ -f "$f$1" ]; then t="$f$1"; n=$((n + 1)); fi
    sum=$((sum + $(stat -c%s "$t")))
  done < <(find "$dir" -name '*.glb' -print0)
  echo "$sum $n"
}
read -r raw _ < <(total "")
[ "$raw" -gt 0 ] || { echo "web_twins: no .glb under $dir" >&2; exit 1; }
printf "   models: %d bytes raw\n" "$raw"
for e in .gz .br; do
  read -r sum n < <(total "$e")
  [ "$n" -eq 0 ] || printf "   models: %d bytes with their %d %s twins (%d%%)\n" "$sum" "$n" "$e" $((sum * 100 / raw))
done
