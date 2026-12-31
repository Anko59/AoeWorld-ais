#!/bin/sh
# The AI tournament's tool for guests (README.md). Plain sh: a Mac has no newer bash and no GNU tools.
# Your assistant only writes requests into .work and reads the answers there, so its sandbox needs no change.
# `start` runs in a Terminal of yours: it keeps the container going and does what needs the network.
FROM=$(pwd -P)
cd "$(dirname "$0")" || exit 1
HERE=$(pwd -P)
WORK=.work
STATE=$HOME/.aoeworld-ai-kit  # what this program writes itself: not in this folder, where an assistant could put a link in its place
GAME=Anko59/AoeWorld  # the public results are there
HOME_REPO=Anko59/AoeWorld-ais  # this folder came from there, and AIs go there
NAME=aoeworld-ai-kit
PORT=8377  # as in watch.py
[ -d $WORK ] || mkdir $WORK

say() { printf '%s\n' "$*"; }
bad() { say "PROBLEM: $1"; say "   Repair it with: $2"; WRONG=1; }

# Only letters and digits are taken: this folder is open to your assistant.
image() { ENGINE=$(head -1 engine.txt | tr -cd 0-9a-f); IMAGE=aoeworld-ai-kit:$ENGINE; }

# `submit` needs a fork under your account. This tries it for real, once: makes it, puts an empty test branch there, reads it, deletes it.
fork_works() {
  login=$(cat "$STATE/login")
  [ "$(cat "$STATE/forked" 2>/dev/null)" != "$login" ] || { say "ok: your fork takes branches"; return; }
  if make_fork && base=$(gh api "repos/$HOME_REPO/commits/main" --jq .sha) && branch=test-$(date +%s) &&
    again gh api --method POST "repos/$fork/git/refs" -f "ref=refs/heads/$branch" -f "sha=$base" &&
    [ "$(gh api "repos/$fork/git/ref/heads/$branch" --jq .object.sha)" = "$base" ] && gh api --method DELETE "repos/$fork/git/refs/heads/$branch"; then
    echo "$login" > "$STATE/forked"
    say "ok: your fork $fork takes branches"
  else
    say "note: no fork on GitHub could be made or written to, see $STATE/fork.log. All else works; \`submit\` then packs your AI as a file you can send us."
  fi 2> "$STATE/fork.log"
}

make_fork() {
  fork=$login/${HOME_REPO#*/}
  [ "$fork" = $HOME_REPO ] || gh api --method POST "repos/$HOME_REPO/forks" --jq .full_name > /dev/null
}

# A new fork needs a moment before it answers.
again() {
  count=0
  until "$@" > "$STATE/again"; do
    count=$((count + 1))
    [ $count -lt 10 ] || return 1
    sleep 6
  done
}

doctor() {
  WRONG=0
  image
  mkdir -p "$STATE"
  for place in $WORK mine games; do
    if [ -L $place ]; then bad "$place is a link to another place; containers would write there." "rm $place"
    else mkdir -p $place; fi
  done
  case "$HERE" in
    "$HOME"/*) ;;
    *) bad "this folder is outside your home folder, and Colima shows only that to containers." "mv \"$HERE\" \"$HOME/\"" ;;
  esac
  if ! command -v gh >/dev/null 2>&1; then bad "the GitHub program gh is missing." "brew install gh"
  elif [ -s "$STATE/login" ] && gh api "repos/$HOME_REPO" >/dev/null 2>&1; then say "ok: GitHub, as $(cat "$STATE/login")"
  elif ! gh api user --jq .login > "$STATE/login.new" 2>/dev/null; then bad "gh is not logged in to GitHub, or there is no network." "gh auth login"
  else mv "$STATE/login.new" "$STATE/login"; say "ok: GitHub, as $(cat "$STATE/login")"; fi
  [ ! -s "$STATE/login" ] || fork_works
  if ! command -v docker >/dev/null 2>&1; then bad "the docker program is missing." "brew install colima docker"
  elif ! docker info >/dev/null 2>&1; then
    if command -v colima >/dev/null 2>&1; then bad "Colima is not started." "colima start --cpu 4 --memory 6 --disk 40"
    else bad "docker is there, but nothing runs containers." "brew install colima && colima start --cpu 4 --memory 6 --disk 40"; fi
  else
    memory=$(docker info --format '{{.MemTotal}}' | sed 's/......$//')
    if [ "$memory" -lt 3700 ]; then bad "containers have only $memory MB of memory; compiling an AI needs 4 GB." "colima stop && colima start --cpu 4 --memory 6"
    else say "ok: containers, with $memory MB of memory"; fi
    if docker image inspect "$IMAGE" >/dev/null 2>&1; then
      say "ok: the tournament's image is here"
      if docker run --rm --network none -v "$HERE:/kit:ro" "$IMAGE" test -f /kit/engine.txt 2>/dev/null; then say "ok: containers see this folder"
      else bad "containers do not see this folder." "colima stop && colima start --mount \"$HERE:w\""; fi
      free=$(docker run --rm --network none "$IMAGE" df -Pm /league | awk 'NR==2 {print $4}')
      [ "${free:-0}" -gt 3000 ] || bad "containers have only ${free:-0} MB of disk left." "docker system prune"
    else say "to come: \`./tool start\` fetches the tournament's image, about 1 GB"; fi
  fi
  if [ -s $WORK/civilisations.json ]; then say "ok: the civilisations of the game"
  else say "note: without the private file of civilisations your practice gives every realm the same general one, and you cannot play counted games (worker)."; fi
  if [ $WRONG = 0 ]; then say "ALL GOOD."; else say "Repair the first PROBLEM, then run ./tool doctor again."; fi
  return $WRONG
}

fetch_image() {
  image
  docker image inspect "$IMAGE" >/dev/null 2>&1 && return 0
  arch=$(docker version --format '{{.Server.Arch}}')
  case "$arch" in aarch64) arch=arm64 ;; x86_64) arch=amd64 ;; esac
  say "Fetching the tournament's image for $arch, about 1 GB. This is done once."
  rm -rf "$STATE/image" && mkdir "$STATE/image"
  run=$(gh api "repos/$HOME_REPO/actions/artifacts?name=guest-kit-$arch-$ENGINE" --jq \
    '[.artifacts[] | select(.expired | not) | select(.workflow_run.head_branch == "'"${AOE_KIT_BRANCH:-main}"'" and .workflow_run.head_repository_id == .workflow_run.repository_id)][0].workflow_run.id')
  case "$run" in "" | null) say "PROBLEM: there is no image for this version. Run ./tool update; if it says the same after an hour, please tell us."; return 1 ;; esac
  gh run download "$run" -R $HOME_REPO -n "guest-kit-$arch-$ENGINE" -D "$STATE/image" || { say "PROBLEM: the image could not be fetched. Repair it with: ./tool start"; return 1; }
  docker load -i "$STATE/image/image.tar.gz" && docker tag "aoeworld-ai-kit:$arch" "$IMAGE"
  code=$?
  rm -rf "$STATE/image"
  return $code
}

# What the container asked the network for. It can ask for these two things only. All that goes in and out goes through
# `docker exec`, from and to a place in the container: nothing that is in this folder is believed or written here.
network() {
  case "$(docker exec $NAME sh -c 'cat /league/box/want 2>/dev/null; rm -f /league/box/want /kit/.work/network')" in
    submit) send ;;
    status) gh api -H 'Accept: application/vnd.github.raw' "repos/$GAME/contents/results.json?ref=ai-results" > "$STATE/results.json" && put results.json ;;
    *) return ;;
  esac > "$STATE/said" 2>&1
  printf 'code %s\n' $? >> "$STATE/said"
  put said
}

put() { docker exec -i $NAME sh -c 'cat > "/league/box/$1.new" && mv "/league/box/$1.new" "/league/box/$1"' sh "$1" < "$STATE/$1"; }

# An AI goes into a fork of yours, on a branch of its own, and from there into a pull request.
send() {
  login=$(cat "$STATE/login")
  title=$(docker exec $NAME cat /league/box/title) && docker exec $NAME cat /league/box/send.json > "$STATE/send.json" || return 1
  branch=ai-$(date +%Y%m%d-%H%M%S)
  make_fork || return 1
  base=$(gh api "repos/$HOME_REPO/commits/main" --jq .sha) || return 1
  under=$(gh api "repos/$HOME_REPO/commits/main" --jq .commit.tree.sha) || return 1
  sed "1,2s/@BASE@/$under/" "$STATE/send.json" > "$STATE/tree.json"
  again gh api --method POST "repos/$fork/git/trees" --input "$STATE/tree.json" --jq .sha || return 1
  tree=$(cat "$STATE/again")
  commit=$(gh api --method POST "repos/$fork/git/commits" -f "message=An AI by $login" -f "tree=$tree" -f "parents[]=$base" --jq .sha) || return 1
  gh api --method POST "repos/$fork/git/refs" -f "ref=refs/heads/$branch" -f "sha=$commit" --jq .ref || return 1
  gh api --method POST "repos/$HOME_REPO/pulls" -f "title=$title" -f "head=$login:$branch" -f base=main \
    -f "body=Sent by ./tool submit. The tournament reads it and answers here." --jq .html_url || return 1
  echo "commit $commit"
}

runs() { [ "$(docker inspect -f '{{.State.Running}}' $NAME 2>/dev/null)" = true ]; }

start() {
  doctor || return 1
  fetch_image || return 1
  docker rm -f $NAME >/dev/null 2>&1
  rm -f $WORK/request $WORK/network $WORK/alive $WORK/ready
  docker run -d --init --name $NAME --network none --cap-drop ALL --security-opt no-new-privileges \
    --user "$(id -u):$(id -g)" -e "AOE_LOGIN=$(cat "$STATE/login")" -e "AOE_ENGINE=$ENGINE" -v "$HERE:/kit:ro" -v "$HERE/$WORK:/kit/$WORK" \
    -v "$HERE/mine:/kit/mine" -v "$HERE/games:/kit/games" "$IMAGE" >/dev/null || return 1
  trap 'docker rm -f $NAME >/dev/null 2>&1; rm -f $WORK/alive; say "Stopped."; exit 0' INT TERM HUP
  while [ ! -f $WORK/ready ]; do
    sleep 1
    runs && continue
    docker logs $NAME 2>&1 | tail -20
    say "PROBLEM: the container ended at once. Please send us the lines above."
    return 1
  done
  say "READY. Leave this window open and work with your assistant in another one. Ctrl-C stops it."
  while runs; do
    count=0
    while [ $count -lt 15 ]; do
      [ ! -f $WORK/network ] || network
      sleep 1
      count=$((count + 1))
    done
  done
  docker logs $NAME 2>&1 | tail -20
  say "PROBLEM: the container ended. Repair it with: ./tool start"
  return 1
}

# Shows a recorded game in your browser. For you, in a Terminal: it starts a container that has a port, on this computer only, and in which
# no AI runs. The recording is taken only from its own place and the art only read: neither can be a link that an assistant left there.
watch() {
  game=$(printf '%s' "$1" | tr -cd 'A-Za-z0-9-')
  place=$(ls -d "$WORK/recordings"/*/"$game" 2>/dev/null | tail -1)
  if [ -z "$game" ] || [ ! -f "$place/orders.jsonl.gz" ]; then
    say "Which game? The last $(ls -d "$WORK/recordings"/*/* 2>/dev/null | wc -l | tr -d ' ') games of ./tool play can be watched:"
    ls -d "$WORK/recordings"/*/* 2>/dev/null | sed 's|.*/|   |'
    return 1
  fi
  [ "$(cd "$place" && pwd -P)" = "$HERE/$place" ] && [ -z "$(find "$place" "$HERE/maps" -type l)" ] || { say "PROBLEM: $place or maps has a link to another place."; return 1; }
  image
  made=$(basename "$(dirname "$place")" | tr -cd 0-9a-f)
  # A recording's folder has the first twelve characters of its image's name.
  tag=$(docker image ls --format '{{.Tag}}' aoeworld-ai-kit 2>/dev/null | grep "^$made" | head -1)
  [ -n "$tag" ] || {
    [ "${ENGINE#"$made"}" != "$ENGINE" ] || { say "PROBLEM: this game was played on an older version, whose image is gone. Play a new one: only its own version can show it."; return 1; }
    say "PROBLEM: the tournament's image is not here. Repair it with: ./tool start"; return 1; }
  set --  # the civilisations and the art, as docker's words
  [ ! -s "$WORK/civilisations.json" ] || [ -L "$WORK/civilisations.json" ] || set -- -v "$HERE/$WORK/civilisations.json:/civilisations.json:ro"
  case "$ART" in "" | /*) ;; *) ART=$FROM/$ART ;; esac
  if [ -n "$ART" ]; then
    [ ! -d "$ART/local-assets" ] || ART=$ART/local-assets
    [ -d "$ART/packs" ] || { say "PROBLEM: $ART has no folder packs: that is not the game's art."; return 1; }
    set -- "$@" -v "$(cd "$ART" && pwd -P):/league/watch/local-assets:ro"
  fi
  docker rm -f $NAME-watch >/dev/null 2>&1
  trap 'docker rm -f $NAME-watch >/dev/null 2>&1; say "Stopped."; exit 0' INT TERM HUP
  docker run -d --init --name $NAME-watch -p "127.0.0.1:$PORT:$PORT" --cap-drop ALL --security-opt no-new-privileges --user "$(id -u):$(id -g)" \
    -v "$HERE/maps:/kit/maps:ro" -v "$HERE/$place:/game:ro" "$@" "aoeworld-ai-kit:$tag" python3 -m league.guest.watch >/dev/null || {
    docker rm -f $NAME-watch >/dev/null 2>&1; say "PROBLEM: the container did not start. If its port $PORT is taken, close what uses it."; return 1; }
  while :; do
    page=$(docker logs $NAME-watch 2>/dev/null | sed -n 's/^PAGE //p')
    [ -z "$page" ] || break
    [ "$(docker inspect -f '{{.State.Running}}' $NAME-watch 2>/dev/null)" = true ] || {
      docker logs $NAME-watch 2>&1 | tail -20; docker rm -f $NAME-watch >/dev/null 2>&1
      say "PROBLEM: the game's server ended at once. Please send us the lines above."; return 1; }
    sleep 1
  done
  if docker logs $NAME-watch 2>/dev/null | grep -q '^ART no'; then
    [ -z "$ART" ] || say "PROBLEM: containers do not see $ART: it must be in your home folder, with everything that was in the archive."
    say "Without the game's art all is drawn as plain figures."
  fi
  say "READY: http://127.0.0.1:$PORT$page"
  say "Pause, speed and the minute to go to are in the panel on the page. Ctrl-C here ends it."
  if command -v open >/dev/null 2>&1; then open "http://127.0.0.1:$PORT$page"
  elif command -v xdg-open >/dev/null 2>&1; then xdg-open "http://127.0.0.1:$PORT$page" >/dev/null 2>&1; fi
  while [ "$(docker inspect -f '{{.State.Running}}' $NAME-watch 2>/dev/null)" = true ]; do sleep 2; done
  docker logs $NAME-watch 2>&1 | tail -5
  docker rm -f $NAME-watch >/dev/null 2>&1
  say "The game's server ended."
  return 1
}

answer() {
  count=0
  while [ $count -lt "$1" ]; do
    [ -f $WORK/request ] || { cat $WORK/answer 2>/dev/null || say "Nothing was asked."; return; }
    [ -n "$(find $WORK/alive -mmin -2 2>/dev/null)" ] || { say "The tool does not run. Ask the person to run ./tool start in a Terminal and leave it open."; return 1; }
    sleep 1
    count=$((count + 1))
  done
  say "Not finished yet: $(cat $WORK/doing 2>/dev/null), for $(cat $WORK/waited 2>/dev/null || echo 0) seconds so far. This is normal, nothing is wrong: compiling takes a minute or a few, a large game over an hour. Run ./tool wait again, as often as it takes. Do not end your work before the answer is here."
}

ask() {
  [ ! -f $WORK/request ] || { say "Your last request is still running. Run ./tool wait"; return 1; }
  rm -f $WORK/answer
  printf '%s\0' "$@" > $WORK/request.new && mv $WORK/request.new $WORK/request
  answer 45
}

main() {
  case "$1" in
    start) start ;;
    worker) shift; doctor && fetch_image && exec python3 -I worker.py "$@" ;;
    doctor) doctor ;;
    watch) ART=$3; watch "$2" ;;
    update) git pull --ff-only && say "Up to date. Run ./tool start again." ;;
    wait) answer "${2:-45}" ;;
    check | copy | play | losses | games | orders | report | query | state | notes | submit | status | same) ask "$@" ;;
    *) say "usage: ./tool start | worker --cores N --hours H | doctor | update | watch <game> [folder with the game's art]     (for you, in a Terminal)"
       say "       ./tool check | copy <id> | play [opponent] [duel|ffa4|ffa8|ffa20] | wait [seconds] | losses [id] | games [id]"
       say "       ./tool query <game> \"SELECT ...\" | state <game> <minute> <realm> | notes | orders | report <kind> <text> [game minute realm unit|x,y] | submit | status" ;;
  esac
}
main "$@"
exit
