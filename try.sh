#!/bin/sh
# Tries the kit the way a guest uses it (.github/workflows/kit.yml): his three commands, `check`, `play`, and one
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
asked play reference duel  # today's AI
echo "$said" | grep -q '^Place'
game=$(echo "$said" | sed -n 's/.*of game \([a-z0-9-]*\):.*/\1/p')
asked query "$game" "SELECT player, ai, place FROM realm_of"
echo "$said" | grep -q reference
asked same
echo "$said" | grep '^result' > same.txt
