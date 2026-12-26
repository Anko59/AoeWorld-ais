#!/bin/sh
# Tries the kit the way a guest uses it (.github/workflows/kit.yml): his three commands, `check`, `play`, `watch` without the art, and one
# fixed game whose result must be the same on every processor. There is no GitHub login here, so the name is given.
set -eu
cd "$(dirname "$0")"
mkdir -p .work ~/.aoeworld-ai-kit
echo guest-kit-ci > ~/.aoeworld-ai-kit/login
if command -v colima >/dev/null; then
  if ./tool doctor; then echo "doctor did not notice that Colima is not started"; exit 1; fi
  colima start --cpu 3 --memory 6 --disk 40
fi
./tool start > .work/start.log 2>&1 &
count=0
until grep -q READY .work/start.log; do
  count=$((count + 1))
  if [ $count -gt 1200 ] || grep -q PROBLEM .work/start.log; then cat .work/start.log; exit 1; fi
  sleep 1
done
cat .work/start.log
./tool doctor

asked() {
  said=$(./tool "$@")
  while [ -f .work/request ]; do said=$(./tool wait 60) || { echo "$said"; exit 1; }; done
  echo "--- $*"
  echo "$said" | head -20
}
asked check
echo "$said" | grep -q '^READY'
asked play reference duel  # the old AI
echo "$said" | grep -q '^Place'
game=$(echo "$said" | sed -n 's/.*of game \([a-z0-9-]*\):.*/\1/p')
asked query "$game" "SELECT player, ai, place FROM realm_of"
echo "$said" | grep -q reference
# The page is asked from outside the container, as his browser does it. Nobody looks at the picture here: there is no art and no graphics card.
./tool watch "$game" > .work/watch.log 2>&1 &
watch=$!
count=0
until grep -q '^READY' .work/watch.log; do
  count=$((count + 1))
  if [ $count -gt 300 ] || grep -q PROBLEM .work/watch.log; then cat .work/watch.log; exit 1; fi
  sleep 1
done
cat .work/watch.log
at=http://127.0.0.1:8377
curl -fsS "$at/?play=1&spectate=1" | grep -q '<canvas'
[ "$(curl -fsS -o /dev/null -w '%{content_type}' $at/pkg/aoe_client_bg.wasm)" = application/wasm ]
curl -fsS -X POST -H 'content-type: application/json' -d '{"tick": 6000}' $at/spectate/seek
count=0
until curl -fsS $at/spectate > .work/spectate.json && python3 -c 'import json, sys
now = json.load(open(".work/spectate.json"))
sys.exit(now["tick"] < 6000 and not now["recorded"]["ended"])'; do
  count=$((count + 1))
  [ $count -lt 300 ] || { cat .work/spectate.json; echo "the recording stands"; exit 1; }
  sleep 1
done
grep -q '"differs_at":null' .work/spectate.json  # ten minutes of the very game that was played
if curl -fsS -m 5 "http://$(uname -n):8377/health" 2>/dev/null; then echo "others in the network reach the page"; exit 1; fi
kill -TERM $watch; wait $watch || true
[ -z "$(docker ps -aq --filter name=aoeworld-ai-kit-watch)" ]
echo "watched ten minutes of $game"
asked same
echo "$said" | grep '^result' > same.txt
