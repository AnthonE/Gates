#!/usr/bin/env bash
# The tapes the Broken Crown trailer was shot on, each off a private shard
# with scripted agents in it. Build first (shard, gates-agent, record, gates:
# ci/film.sh does), then:
#
#   ci/film/crown-tapes.sh crown|raid|climb|lab2|drop|convoy2   # → film/NAME.rec
#   ci/film.sh shoot ci/film/crown-{land,raid,drop,door,convoy,end}.json
#   ci/film.sh bank film/bank && ci/film.sh sfx film/bank
#   ci/film.sh cut ci/film/broken-crown.json                    # add --sound to remake only the sound
#
# Shoot one list at a time: a 1080p film takes about 5 GB. `convoy2` waits an
# hour for the column to set out, which is why it runs apart. People move
# differently on every tape, so check a list's `at` against `ci/film.sh scan`.
set -euo pipefail
cd "$(dirname "$0")/../.."
BIN=target/ci
WAR="item.assault_rifle+item.holosight:1, item.rifle_ammo:128, item.armor_coffeecan_head:1, item.armor_roadsign_body:1, item.armor_hoodie_shirt:1, item.armor_pants_legs:1, item.armor_boots_feet:1, item.syringe:2"
CAMP="item.wood:1000, item.stone:1000, item.hearth:1, item.door_metal:1, item.door_wood:1, item.box_small:1, item.lock_code:1"
KOS="--scripted --temperament kos --skill good"
WAIT=0; AGENTS=""; WALK=""
case "${1:-}" in
crown)   SECS=275; AT="2353,3107"; KIT="$CAMP"; WALK="--walk 2336,3086"
         MORE='population = 10\ndev_arc_hour = 120\ndev_finale = "fed,240"\ndev_airdrop_s = 100' ;;
raid)    SECS=480; AT="2353,3107"; KIT="item.satchel_charge:1, $CAMP"; WALK="--walk 2336,3086"
         MORE='population = 10' ;;
climb)   SECS=560; AT="2440,3110"; AGENTS="--bots 8 --scripted --skill good"
         KIT="item.armor_ash_mask:1, item.armor_ash_suit:1, item.gunpowder:400, item.torch:1, item.syringe:2"
         MORE='dev_arc_hour = 150\ndev_finale = "fed,540"' ;;
lab2)    SECS=120; AT="1396,1736"; KIT="$WAR"; AGENTS="--bots 4 $KOS"; MORE='dev_arc_hour = 100' ;;
drop)    SECS=300; AT="1888,2230"; KIT="$WAR"; AGENTS="--bots 7 $KOS"; MORE='dev_arc_hour = 60\ndev_airdrop_s = 60' ;;
convoy2) SECS=560; AT="1853,900"; KIT="$WAR"; AGENTS="--bots 5 $KOS"; MORE='dev_arc_hour = 49'; WAIT=3530 ;;
*) sed -n '2,15p' "$0" | sed 's/^# \{0,1\}//'; exit 2 ;;
esac
PORT="${PORT:-4433}"; W="$(mktemp -d)"; PIDS=()
trap 'kill "${PIDS[@]}" 2>/dev/null; rm -rf "$W"' EXIT
printf 'bind = "127.0.0.1:%s"\nseed = 20260731\nrequire_auth = false\ndev_heli = false\nspectate = true\ndev_spawn = "%s"\ndev_spawn_kit = "%s"\n%b\n' \
  "$PORT" "$AT" "$KIT" "$MORE" > "$W/s.toml"
"$BIN/shard" "$W/s.toml" > "$W/shard.log" 2>&1 & PIDS+=($!)
for _ in $(seq 120); do
  grep -q '^shard up' "$W/shard.log" && break
  kill -0 "${PIDS[0]}" 2>/dev/null || { tail -3 "$W/shard.log" >&2; exit 1; }
  sleep 0.5
done
sleep "$WAIT"
if [ -n "$AGENTS" ]; then
  # shellcheck disable=SC2086
  "$BIN/gates-agent" --server "127.0.0.1:$PORT" --seconds $((SECS + 30)) $AGENTS > "$W/agents.log" 2>&1 & PIDS+=($!)
  sleep 8
fi
mkdir -p film
# shellcheck disable=SC2086
"$BIN/record" "127.0.0.1:$PORT" "film/$1.rec" "$SECS" $WALK
