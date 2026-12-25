# The AI tournament on your own computer

Your coding assistant writes an AI for AoeWorld, tries it here in real games and sends it to the tournament:
<https://anko59.github.io/AoeWorld/ai.html>. You need a Mac or Linux, about 10 GB of disk, 6 GB of memory for containers,
`git`, `gh` (logged in to GitHub) and `docker` (on a Mac, Colima gives it).

    gh repo clone Anko59/AoeWorld-ais ~/aoeworld-ai
    cd ~/aoeworld-ai
    ./tool start

`start` checks your computer first. If something is missing it says what, and the one command that repairs it. Leave its window
open. Then open your assistant in another window, in the same folder. It reads `AGENTS.md`. Its normal sandbox is enough: all it
does is write files in this folder. Do not give it more rights.

The first `./tool check` takes a few minutes, and shows whether all works on your computer. We cannot try
an Apple processor with Colima together; the repository's Actions show what was tried.

All AIs run in a container without network, and there each program is confined: it can read nothing of yours and write nothing.
What your assistant can change is this folder, the program `tool` included; `git status` shows whether it did. `submit` makes a fork of this repository under your GitHub account and opens a
pull request with `mine/src/ai.rs`, the files under `mine/src/ai/` and `mine/card.json`, nothing else. That is public, and
cannot be taken back. The tournament takes AIs only from people its owner has put on a list; it reads your pull request within
minutes, answers there, and takes at most six a day from you. `./tool update` fetches the newest AIs; your own folder `mine/`
stays as it is.

`game.tar.xz` is the source of the game your image is built from; `engine.txt` says which version. One thing in it is
known to be wrong and gets repaired: in the events of a game, a building razed by slow siege may be named `removed`, without
who did it.

If something fails, send us what `./tool doctor` prints and what `docker logs aoeworld-ai-kit` prints.

All code here is under the MIT licence (`LICENSE`). The maps are made from open data: ETOPO 2022 (NOAA, public domain), HYDE 3.2.1 (DANS, CC BY 4.0), HydroSHEDS (WWF), Natural
Earth (public domain) and a potential-biome map (CC BY-SA 4.0). The sources of each are in its package, `source_locks`.
