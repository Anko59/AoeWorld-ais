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
pull request with `mine/src/ai.rs`, the files under `mine/src/ai/` and `mine/card.json`, plus any voluntary reports and their game notes. That is public, and
cannot be taken back. The tournament takes AIs only from people its owner has put on a list; it reads your pull request within
minutes, answers there, and takes at most six a day from you. `./tool update` fetches the newest AIs; your own folder `mine/`
stays as it is.

## Watch a game

The image caches city and region names from [GeoNames](https://www.geonames.org/) under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). If the download fails, games use invented names.

The last ten games of `./tool play` can be watched in your browser. This one is for you, in a Terminal:

    ./tool watch mine-3 ~/aoeworld-art

It opens a page that only this computer reaches: the whole map, pause, speed, and a field for the minute to go to. To make a film, record your
screen. The folder is the original game's art, which is not in this public repository and must not get into it; keep it in your home folder,
outside this one. It is only read. Without it all is drawn as plain figures. The server that shows the game runs in a container of its own; no AI
runs there. Tried by GitHub's machines are the server, the page's files and ten minutes of a game on x86-64, on arm64 and on a Mac with Colima; nobody has yet
looked at the picture on a Mac.

`game.tar.xz` is the source of the game your image is built from; `engine.txt` says which version. One thing in it is
known to be wrong and gets repaired: in the events of a game, a building razed by slow siege may be named `removed`, without
who did it.

If something fails, send us what `./tool doctor` prints and what `docker logs aoeworld-ai-kit` prints.

All code here is under the MIT licence (`LICENSE`). The maps are made from open data: ETOPO 2022 (NOAA, public domain), HYDE 3.2.1 (DANS, CC BY 4.0), HydroSHEDS (WWF), Natural
Earth (public domain) and a potential-biome map (CC BY-SA 4.0). The sources of each are in its package, `source_locks`.

## Lend your machine

If the owner has added your GitHub login to the list, you can run ranked games without writing an AI.
Counted games play the civilisations of the game. They need the private file of civilisations, from the owner,
at `.work/civilisations.json`. Without it you cannot play counted games; practice still works, and says that it
has no civilisations.
Use a clean kit under your home folder with Python 3.9 or newer, Docker and a working GitHub fork.
On macOS start Colima first. Allow about 4 GB of memory per core while the programs build.

    ./tool update
    ./tool worker --cores 2 --hours 4

This runs up to two games at once for up to four hours. Press Ctrl-C to stop sooner. No game is locked
to your computer. Workers take the list in random order and the league counts each game once.
A failed game is skipped. The worker retries a failed upload twice unless the recording is too large
or time is up. Other workers can still play a skipped game. After three failures in a row the worker stops.
Update before another session. One list contains up to 50 games and works while the owner is playing.

The host uses gh to publish each result and recording on a public lend- branch of your fork.
There is no pull request. The isolated games have no network and no GitHub credentials. The AIs are compiled in a
container without the file of civilisations, and no AI program can read it where it plays.
The league checks one random game per group of ten and every game with your own AI before counting
the group. A difference blocks the whole account and discards its pending results.

## League runners

A workflow of the game's own repository, `Anko59/AoeWorld`, plays them on `dev`, by schedule and by hand. It takes this repository's kit at one commit, its image and
its AIs. Each wave checks out the latest published kit and counts the preceding
wave's scores, even while the run is open. A new eligible AI prompts publication
at most once per active wave. Later hand-ins go together in the next update.
With no room, the draw checks capacity again every five minutes. A run stops
when the ranking settles or starts no more waves after 19 hours, allowing about
an hour for the last games. The workflow has room for 48 waves.

Up to six runners play twenty-realm games to settle the top ten. Each pair needs 90% confidence or a gap
under 30 points. Membership needs 90% even at the boundary. A new engine, and a game without civilisations,
counts a quarter; each AI needs a fresh start. The last working kit plays while the next image builds. The draw counts
running and queued jobs. When at least two runners are free, ranked games get at least two. The draw adds
more only when it can leave ten free for CI. Games stop after 85 minutes so reports can upload
before the job ends.
They use the same offline kit and Landlock check as a guest. One step downloads the private file of civilisations;
it alone has the key, and no AI is compiled or run there. The file never enters a cache or an artifact.
Each runner returns its reports and recordings as an artifact. The laptop replays one
randomly chosen game of the first group of each engine. A mismatch discards the group and reports a bug. After a match, both machines agree on this engine
and every later wave counts as soon as it has finished. A group with an AI that never played a large game here
is still replayed once, to measure how much the AI thinks. It has no effect on a guest account.
When runners are unavailable, ranked games wait. Only a due final plays on the laptop.
