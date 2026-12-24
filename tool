#!/bin/sh
# The AI tournament's tool for guests (README.md). Plain sh: a Mac has no newer bash and no GNU tools.
# Your assistant only writes requests into .work and reads the answers there, so its sandbox needs no change.
# `start` runs in a Terminal of yours: it keeps the container going and does what needs the network.
cd "$(dirname "$0")" || exit 1
HERE=$(pwd -P)
WORK=.work
GAME=Anko59/AoeWorld  # the public results are there
HOME_REPO=Anko59/AoeWorld-ais  # this folder came from there, and AIs go there
NAME=aoeworld-ai-kit
mkdir -p $WORK

say() { printf '%s\n' "$*"; }
bad() { say "PROBLEM: $1"; say "   Repair it with: $2"; WRONG=1; }

# Only letters and digits are taken: this folder is open to your assistant.
image() { ENGINE=$(head -1 engine.txt | tr -cd 0-9a-f); IMAGE=aoeworld-ai-kit:$ENGINE; }

# `submit` needs a fork under your account. This tries it for real, once: makes it, puts an empty test branch there, reads it, deletes it.
fork_works() {
  login=$(cat $WORK/login)
  [ "$(cat $WORK/forked 2>/dev/null)" != "$login" ] || { say "ok: your fork takes branches"; return; }
  if make_fork && base=$(gh api "repos/$HOME_REPO/commits/main" --jq .sha) && branch=test-$(date +%s) &&
    again gh api --method POST "repos/$fork/git/refs" -f "ref=refs/heads/$branch" -f "sha=$base" &&
    [ "$(gh api "repos/$fork/git/ref/heads/$branch" --jq .object.sha)" = "$base" ] && gh api --method DELETE "repos/$fork/git/refs/heads/$branch"; then
    echo "$login" > $WORK/forked
    say "ok: your fork $fork takes branches"
  else
    say "note: no fork on GitHub could be made or written to, see .work/fork.log. All else works; \`submit\` then packs your AI as a file you can send us."
  fi 2> $WORK/fork.log
}

make_fork() {
  fork=$login/${HOME_REPO#*/}
  [ "$fork" = $HOME_REPO ] || gh api --method POST "repos/$HOME_REPO/forks" --jq .full_name > /dev/null
}

# A new fork needs a moment before it answers.
again() {
  count=0
  until "$@" > $WORK/again; do
    count=$((count + 1))
    [ $count -lt 10 ] || return 1
    sleep 6
  done
}

doctor() {
  WRONG=0
  image
  case "$HERE" in
    "$HOME"/*) ;;
    *) bad "this folder is outside your home folder, and Colima shows only that to containers." "mv \"$HERE\" \"$HOME/\"" ;;
  esac
  if ! command -v gh >/dev/null 2>&1; then bad "the GitHub program gh is missing." "brew install gh"
  elif [ -s $WORK/login ] && gh api "repos/$HOME_REPO" >/dev/null 2>&1; then say "ok: GitHub, as $(cat $WORK/login)"
  elif ! gh api user --jq .login > $WORK/login.new 2>/dev/null; then bad "gh is not logged in to GitHub, or there is no network." "gh auth login"
  else mv $WORK/login.new $WORK/login; say "ok: GitHub, as $(cat $WORK/login)"; fi
  [ ! -s $WORK/login ] || fork_works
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
      if docker run --rm --network none -v "$HERE:/kit" "$IMAGE" test -f /kit/engine.txt 2>/dev/null; then say "ok: containers see this folder"
      else bad "containers do not see this folder." "colima stop && colima start --mount \"$HERE:w\""; fi
      free=$(docker run --rm --network none "$IMAGE" df -Pm /league | awk 'NR==2 {print $4}')
      [ "${free:-0}" -gt 3000 ] || bad "containers have only ${free:-0} MB of disk left." "docker system prune"
    else say "to come: \`./tool start\` fetches the tournament's image, about 1 GB"; fi
  fi
  if [ -s $WORK/civilisations.json ]; then say "ok: the civilisations of the game"
  else say "note: without the private file of civilisations every realm plays the same general one. The tool works all the same."; fi
  if [ $WRONG = 0 ]; then say "ALL GOOD."; else say "Repair the first PROBLEM, then run ./tool doctor again."; fi
  return $WRONG
}

fetch_image() {
  image
  docker image inspect "$IMAGE" >/dev/null 2>&1 && return 0
  arch=$(docker version --format '{{.Server.Arch}}')
  case "$arch" in aarch64) arch=arm64 ;; x86_64) arch=amd64 ;; esac
  say "Fetching the tournament's image for $arch, about 1 GB. This is done once."
  rm -rf $WORK/image && mkdir $WORK/image
  run=$(gh api "repos/$HOME_REPO/actions/artifacts?name=guest-kit-$arch-$ENGINE" --jq '[.artifacts[] | select(.expired | not)][0].workflow_run.id')
  case "$run" in "" | null) say "PROBLEM: there is no image for this version yet. Repair it with: ./tool update"; return 1 ;; esac
  gh run download "$run" -R $HOME_REPO -n "guest-kit-$arch-$ENGINE" -D $WORK/image || { say "PROBLEM: the image could not be fetched. Repair it with: ./tool start"; return 1; }
  docker load -i $WORK/image/image.tar.gz && docker tag "aoeworld-ai-kit:$arch" "$IMAGE"
  code=$?
  rm -rf $WORK/image
  return $code
}

# What the container asked the network for. It can ask for these two things only.
network() {
  rm -f $WORK/network
  case "$1" in
    submit) send ;;
    status) gh api -H 'Accept: application/vnd.github.raw' "repos/$GAME/contents/results.json?ref=ai-results" > $WORK/results.json ;;
  esac > $WORK/said.new 2>&1
  printf 'code %s\n' $? >> $WORK/said.new
  mv $WORK/said.new $WORK/said
}

# An AI goes into a fork of yours, on a branch of its own, and from there into a pull request.
send() {
  login=$(cat $WORK/login)
  branch=ai-$(date +%Y%m%d-%H%M%S)
  make_fork || return 1
  base=$(gh api "repos/$HOME_REPO/commits/main" --jq .sha) || return 1
  under=$(gh api "repos/$HOME_REPO/commits/main" --jq .commit.tree.sha) || return 1
  sed "1,2s/@BASE@/$under/" $WORK/send.json > $WORK/tree.json
  again gh api --method POST "repos/$fork/git/trees" --input $WORK/tree.json --jq .sha || return 1
  tree=$(cat $WORK/again)
  commit=$(gh api --method POST "repos/$fork/git/commits" -f "message=An AI by $login" -f "tree=$tree" -f "parents[]=$base" --jq .sha) || return 1
  gh api --method POST "repos/$fork/git/refs" -f "ref=refs/heads/$branch" -f "sha=$commit" --jq .ref || return 1
  gh api --method POST "repos/$HOME_REPO/pulls" -F "title=@$WORK/title" -f "head=$login:$branch" -f base=main \
    -f "body=Sent by ./tool submit. The tournament reads it and answers here." --jq .html_url || return 1
  echo "commit $commit"
}

runs() { [ "$(docker inspect -f '{{.State.Running}}' $NAME 2>/dev/null)" = true ]; }

start() {
  doctor || return 1
  fetch_image || return 1
  docker rm -f $NAME >/dev/null 2>&1
  rm -f $WORK/request $WORK/network $WORK/said $WORK/alive $WORK/ready
  docker run -d --init --name $NAME --network none --cap-drop ALL --security-opt no-new-privileges \
    --user "$(id -u):$(id -g)" -v "$HERE:/kit" "$IMAGE" >/dev/null || return 1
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
      [ ! -f $WORK/network ] || network "$(cat $WORK/network)"
      sleep 1
      count=$((count + 1))
    done
  done
  docker logs $NAME 2>&1 | tail -20
  say "PROBLEM: the container ended. Repair it with: ./tool start"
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
    doctor) doctor ;;
    update) git pull --ff-only && say "Up to date. Run ./tool start again." ;;
    wait) answer "${2:-45}" ;;
    check | copy | play | losses | games | query | state | notes | submit | status | same) ask "$@" ;;
    *) say "usage: ./tool start | doctor | update     (for you, in a Terminal)"
       say "       ./tool check | copy <id> | play [opponent] [duel|ffa4|ffa8|ffa20] | wait [seconds] | losses [id] | games [id]"
       say "       ./tool query <game> \"SELECT ...\" | state <game> <minute> <realm> | notes | submit | status" ;;
  esac
}
main "$@"
exit
