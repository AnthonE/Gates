#!/usr/bin/env bash
# Copy in what the games own: the particles from this repo's crates/fx, and
# the mixer from oneshot's crates/mix (a checkout beside Gates, or its path).
set -euo pipefail
cd "$(dirname "$0")"
cp ../crates/fx/src/{atlas,pool,recipe,v3}.rs bevy_popfx/src/
oneshot=${1:-../../oneshot}
if [[ -d $oneshot ]]; then
  cp "$oneshot/crates/mix/src/lib.rs" bevy_worklet_audio/src/mixer.rs
  ./build_mixer.sh
else
  echo "no oneshot at $oneshot: the mixer is left as it is"
fi
