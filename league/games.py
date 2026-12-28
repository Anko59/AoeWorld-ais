"""One headless game between seat programs, and what it says."""

import gzip
import json
import math
import os
import shutil
import signal
import subprocess
import sys
import time
from pathlib import Path

from . import store, style
from .authors import cost

TICK_HZ = 10
# Memory limit in MB, seats, longest game in minutes of game time and wall limit in seconds.
STAGES = {
    "duel": {"memory": 500, "seats": 2, "minutes": 120, "wall": 1200},
    "ffa4": {"memory": 600, "seats": 4, "minutes": 120, "wall": 1800},
    "ffa8": {"memory": 900, "seats": 8, "minutes": 150, "wall": 3600},
    "ffa20": {"memory": 1500, "seats": 20, "minutes": 90, "wall": 7200},
    "ffa50": {"memory": 3000, "seats": 50, "minutes": 150, "wall": 18000},
}
HEIGHTS = 0.1  # of a map's tiles must lie higher or lower than the most common level; without heights hills decide nothing
LIVED = 0.5  # of what a realm held on average over a game counts, where it holds less at the end
LEAST_REALMS, ENDS = 8, 12  # that must be left at the end of a game for others to go on from it; how many ends are kept of a size
LARGE = 50  # realms: such a game takes over an hour
STOPS_MB, GOES_ON_MB = 4000, 5000  # of free memory: with less it stands still, and from so much on it starts or goes on
PRACTICE = [stage for stage in STAGES if stage != "ffa50"]  # what an author may play: one of fifty takes too long
FINAL_MINUTES = 150  # a final runs longer: it proves who is stronger, the ranking only sorts
PATIENCE = 6 if store.ALONE else 1  # times the wall limit: a container on an old Mac took over ten times as long as the league's machine
SEAT_MEMORY = 1 << 30
LONGEST_LOG = 64 << 20
MOST_RECORDED = 3 << 30  # bytes of all recordings together
CONFINE = Path(__file__).parent / "guest" / "confine.py"  # what bwrap is here, on a guest's computer
CIVILISATIONS = store.ROOT / "civilisations.json"  # private game data: a copy of the owner's import


def sandbox(program, *arguments):
    """The command line of one seat: no network, no files but its own program, no other process."""
    command = ["prlimit", f"--as={SEAT_MEMORY}", "--core=0", "--"]
    if store.ALONE:
        return [*command, "python3", "-I", str(CONFINE), str(program), *arguments]
    command += ["bwrap", "--unshare-all"]
    command += ["--die-with-parent", "--clearenv", "--cap-drop", "ALL", "--proc", "/proc"]
    command += ["--ro-bind", "/usr", "/usr", "--symlink", "usr/lib", "/lib"]
    command += ["--symlink", "usr/lib64", "/lib64", "--ro-bind", str(program), "/bot"]
    return command + ["/bot", *arguments]


def ancestors(cards, name):
    """The AIs that `name` goes back to: itself when it was written from nothing. The old AI is only its own ancestor."""
    seen, todo, first = set(), [name], []
    while todo:
        one = todo.pop(0)
        if one not in seen:
            seen.add(one)
            parents = [p for p in cards[one].get("parents", []) if p in cards and p != "reference"]
            todo[:0] = parents
            first += [] if parents else [one]
    return first


def seat(card):
    """The seat entry of a candidate: its own program, or the old AI."""
    home = Path(card.get("home", store.CANDIDATES / card["id"]))
    if (home / "bot").exists():
        command = sandbox(home / "bot")
    elif card["id"] == "reference":
        command = sandbox(store.ENGINE / "aoe-harness", "ai-seat")
    else:
        raise FileNotFoundError(f"{card['id']} has no program")
    return {"command": command, "decision_hz": card.get("decision_hz", 2.0)}


def capped(scope, memory):
    """Runs a command as a systemd scope with a hard memory limit and at most one processor,
    behind everything else on the machine."""
    if store.ALONE:
        return []
    limits = [f"MemoryMax={memory}M", "MemorySwapMax=0", "CPUQuota=100%", "CPUWeight=20"]
    command = ["systemd-run", "--user", "--scope", "--quiet", "--collect", "--slice=league.slice", f"--unit={scope}"]
    return command + [word for limit in limits for word in ("-p", limit)] + ["nice", "-n", "15"]


def used(scope):
    """The most memory the scope has used, in MB; 0 when it is gone."""
    user = f"user-{os.getuid()}.slice/user@{os.getuid()}.service"
    try:
        return int(Path(f"/sys/fs/cgroup/user.slice/{user}/league.slice/{scope}/memory.peak").read_text()) >> 20
    except (FileNotFoundError, OSError, ValueError):
        return 0


def recording(name):
    """An empty place for a recorded game, under the engine's revision: only that one plays it again. What a
    game that was ended before its time left there goes."""
    revision = store.read(store.ENGINE / "engine.json", {}).get("commit", "unknown")
    folder = store.ROOT / "recordings" / revision[:12] / name
    shutil.rmtree(folder, ignore_errors=True)
    folder.parent.mkdir(parents=True, exist_ok=True)
    return folder


def keep_recordings():
    """The oldest recordings go when all together take too much, before the chooser of films has seen to it. Those of a
    final stay, and so does one of a game that is not over."""
    folders = sorted((store.ROOT / "recordings").glob("*/*"), key=lambda p: p.stat().st_mtime)
    sizes = [sum(f.stat().st_size for f in folder.rglob("*") if f.is_file()) for folder in folders]
    total = sum(sizes)
    for folder, size in zip(folders, sizes):
        played = store.GAMES / f"{folder.name}.json.gz"
        if total <= MOST_RECORDED or not played.exists():
            continue
        with gzip.open(played, "rt") as text:
            if not json.load(text)["spec"].get("final", True):
                shutil.rmtree(folder)
                total -= size


def scoped(what, scope, *more):
    """Asks systemd to do something with a scope; a guest's container has neither."""
    if not store.ALONE:
        subprocess.run(["systemctl", "--user", what, *more, scope], capture_output=True)


def end_all():
    subprocess.run(["systemctl", "--user", "stop", "league.slice"], capture_output=True)


class Game:
    """A running game. `spec`: id, stage, arena, seats (candidate ids in seat order), seed."""

    def __init__(self, spec, cards):
        self.spec = spec
        self.dir = store.RUN / spec["id"]
        self.dir.mkdir(parents=True, exist_ok=True)
        stage, arena = STAGES[spec["stage"]], spec["arena"]
        store.write(self.dir / "seats.json", [{**seat(cards[name]), "families": spec.get("families", {}).get(name) or ancestors(cards, name)} for name in spec["seats"]])
        minutes = spec.get("minutes", stage["minutes"])
        executable = "study-harness" if spec.get("seat_civilisations") else "aoe-harness"
        command = [str(store.ENGINE / executable), "ai-games", "--games", "1"]
        command += ["--source-package", str(store.MAPS / f"{arena['package']}.json")]
        command += ["--cut", ",".join(str(n) for n in arena["cut"])]
        if start := arena.get("save"):
            command += ["--from-end", str(ends_kept() / start["file"])]
        command += ["--seats", str(len(spec["seats"])), "--seed", str(spec["seed"])]
        command += ["--ticks", str(minutes * 60 * TICK_HZ), "--workers", "1"]
        # Generous, because the machine is shared: only a program that hangs takes this long. An AI in
        # a league game has shown before that it answers, and its game may be frozen for hours.
        command += ["--answer-seconds", "36000" if spec["purpose"] == "league" else "30", "--programs", str(self.dir / "seats.json"), "--out", str(self.dir / "game.json")]
        if not spec.get("pacts", True):
            command += ["--no-pacts"]
        if CIVILISATIONS.exists() and not start and not spec.get("public"):  # a realm that goes on has its own already
            command += ["--civilisations", str(CIVILISATIONS)]
            if ids := spec.get("seat_civilisations"):
                command += ["--seat-civilisations", ",".join(map(str, ids))]
        store.EVENTS.mkdir(parents=True, exist_ok=True)
        command += ["--events", str(self.dir / "events.tsv.gz")]
        if spec["purpose"] == "league" and not spec.get("final") and not spec.get("public"):  # its maps stay unseen
            command += ["--save-end", str(self.dir / "end")]
        if spec.get("record"):
            command += ["--record", str(recording(spec["id"]))]
        self.log = open(self.dir / "log", "ab")
        self.started, self.began = time.time(), store.now()
        self.limit, self.late = stage["wall"] * PATIENCE, False
        # A scope of its own, so a pause or a limit ends the game with all its seats, and no game
        # takes more than its share of the machine.
        self.scope = f"league-{spec['id']}.scope"
        environment = {"PATH": "/usr/bin:/bin", "HOME": "/nonexistent", "RUST_LOG": "warn"}
        environment["XDG_RUNTIME_DIR"] = f"/run/user/{os.getuid()}"
        self.memory, self.frozen = 0, None
        self.process = subprocess.Popen(
            capped(self.scope, spec["arena"].get("memory", stage["memory"])) + command, stdout=self.log, stderr=self.log, env=environment, start_new_session=True
        )

    def done(self):
        if self.process.poll() is not None:
            return True
        self.memory = max(self.memory, used(self.scope))
        if os.fstat(self.log.fileno()).st_size > LONGEST_LOG:
            os.ftruncate(self.log.fileno(), 0)  # an AI that writes without end
        if not self.frozen and time.time() - self.started > self.limit:
            self.late = True
            self.kill()
            return True
        return False

    def freeze(self):
        """Stops it where it is; only its memory stays taken. Its clock stops too."""
        scoped("freeze", self.scope)
        self.frozen = time.time()

    def thaw(self):
        scoped("thaw", self.scope)
        self.started += time.time() - self.frozen
        self.frozen = None

    def played(self):
        """Seconds it has run so far, those in which it was frozen left out."""
        return (self.frozen or time.time()) - self.started

    def kill(self):
        scoped("kill", self.scope, "--signal=KILL")
        try:
            os.killpg(self.process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        self.process.wait()

    def interrupted(self):
        """Whether somebody asked it to end (its memory limit kills it instead): no fault of an AI."""
        return self.process.returncode == -signal.SIGTERM

    def errors(self, size=4000):
        with open(self.dir / "log", "rb") as log:
            log.seek(max(0, log.seek(0, os.SEEK_END) - size))
            return log.read().decode(errors="replace")

    def record(self):
        """The finished game, or `None` when it broke without a result."""
        try:
            line = json.loads((self.dir / "game.json").read_text())
        except (FileNotFoundError, json.JSONDecodeError):
            if self.spec.get("record"):
                recording(self.spec["id"])  # nobody films half a game, and no other game would remove it
            return None
        store.GAMES.mkdir(parents=True, exist_ok=True)
        with gzip.open(store.GAMES / f"{self.spec['id']}.json.gz", "wt") as out:
            json.dump({"spec": self.spec, **line}, out)
        if (told := self.dir / "events.tsv.gz").exists():
            shutil.move(told, store.EVENTS / f"{self.spec['id']}.tsv.gz")
        if (self.dir / "end.json").exists():
            keep_end(self.spec, line, self.dir)
        row = summary(self.spec, line, round(time.time() - self.started, 1), self.began)
        from .authors.results import nearest
        row["nearest"] = nearest(store.EVENTS / f"{self.spec['id']}.tsv.gz", [s["player"] for s in line["programs"]["seats"]])
        return {**row, "memory_mb": self.memory}


def cheapest(entries):
    """The game that costs least to play again: practice first, then a ranked one that has run the shortest, and one of
    the largest size only when nothing else is left."""
    order = lambda game: (game.spec["purpose"] == "league", STAGES[game.spec["stage"]]["seats"] >= LARGE, game.played())
    return min(entries, key=lambda entry: order(entry[0]))


def waits(game, free):
    """Whether a game of the largest size has to stand still for want of memory: it grows for hours, so it stops well before
    the machine's guard ends anything (at 2.5 GB), and goes on only when there is plenty again."""
    return STAGES[game.spec["stage"]]["seats"] >= LARGE and free < (GOES_ON_MB if game.frozen else STOPS_MB)


def heights(relief):
    """The share of the tiles that do not lie on the most common level, the sea's or a plateau's."""
    return 1 - max(relief.values()) / sum(relief.values()) if relief else 0.0


def place(arena):
    return f"{arena['package'][:16]} {arena['cut']}"


def hilly(arena):
    """Whether the league may play on a map: only where the game itself was seen to have heights, whatever its name says."""
    return store.read(store.ROOT / "heights.json", {}).get(place(arena), 0) >= HEIGHTS


def playable(arena):
    """Whether a series may go on: its map has heights, and the end it starts from is one of the engine in use."""
    return hilly(arena) and ("save" not in arena or (ends_kept() / arena["save"]["file"]).exists())


def maps():
    """The maps of `arenas.json` that have heights."""
    return {stage: [a for a in rows if hilly(a)] for stage, rows in store.read(store.ROOT / "arenas.json", {}).items()}


def measure_maps(note):
    """Starts a game of a minute on each map nobody has measured yet, and says which ones are not played because they are flat."""
    known = store.read(store.ROOT / "heights.json", {})
    for arena in [a for rows in store.read(store.ROOT / "arenas.json", {}).values() for a in rows]:
        if place(arena) not in known:
            if not (found := relief(arena)):
                note(f"no game on {arena['name']}: the game did not start there; the next start of the league tries again")
                continue
            known[place(arena)] = round(heights(found), 3)
            store.write(store.ROOT / "heights.json", known)
        if known[place(arena)] < HEIGHTS:
            note(f"no game on {arena['name']}: only {known[place(arena)]:.0%} of it lies higher or lower than the rest, and {HEIGHTS:.0%} must")
    if bare := [stage for stage, rows in maps().items() if not rows]:
        sys.exit(f"no map with heights is left for {', '.join(bare)}: add one to arenas.json")


def relief(arena):
    """How many tiles lie on each level, as the game has them."""
    out = store.RUN / "map.json"
    out.unlink(missing_ok=True)
    command = [str(store.ENGINE / "aoe-harness"), "ai-games", "--games", "1", "--seats", "2", "--ticks", str(60 * TICK_HZ), "--workers", "1", "--source-package",
               str(store.MAPS / f"{arena['package']}.json"), "--cut", ",".join(map(str, arena["cut"])), "--out", str(out)]
    subprocess.run(capped("league-map.scope", arena.get("memory", STAGES["ffa20"]["memory"])) + command, capture_output=True, timeout=600)
    return store.read(out, {}).get("cut", {}).get("relief", {})  # a map on which no game starts has none


def ends_kept():
    """Where the ends of games lie: only the engine that wrote one can go on from it."""
    return store.ROOT / "ends" / store.read(store.ENGINE / "engine.json", {}).get("commit", "unknown")[:12]


def ends(stage):
    """The ends of earlier games of a size, as maps to play on, the oldest first."""
    return [end for file in sorted(ends_kept().glob("*.json")) if (end := store.read(file, {})).get("stage") == stage]


def begun(game):
    """What to say of a game that did not start from scratch."""
    return f" (on from minute {game['from_minute']} of another game)" if game.get("from_minute") else ""


def realm(game, seat):
    """The number a seat's realm has in everything the game wrote: in one that goes on from another it is not the seat."""
    return game["players"][seat] if "players" in game else seat


def realms(series):
    """How many play in the games of a series."""
    return series["arena"].get("save", {}).get("realms") or STAGES[series["stage"]]["seats"]


def keep_end(spec, line, folder):
    """Keeps how a game stood at its end, for others to go on from, when enough realms are left; the oldest one goes
    when there are many, unless a series still plays on it."""
    told, home = store.read(folder / "end.json", {}), ends_kept()
    if line["result"]["winners"] or len(told["seats"]) < LEAST_REALMS:
        return
    home.mkdir(parents=True, exist_ok=True)
    shutil.move(folder / "end", home / f"{spec['id']}.end")
    start = {"file": f"{spec['id']}.end", "minute": round(told["tick"] / TICK_HZ / 60), "realms": len(told["seats"])}
    store.write(home / f"{spec['id']}.json", {**spec["arena"], "stage": spec["stage"], "save": start})
    used = {s["arena"].get("save", {}).get("file") for s in store.read(store.ROOT / "series.json", [])}
    for old in [end["save"]["file"] for end in ends(spec["stage"])][:-ENDS]:
        if old not in used:
            (home / old).unlink(missing_ok=True)
            (home / old).with_suffix(".json").unlink()


def fallen(line):
    """{seat: the tick at which it was out}: conquered, or its program failed."""
    out = {}
    # A game that goes on from another has only the realms that were left there: a player is not its seat.
    seat_of = {seat["player"]: i for i, seat in enumerate(line["programs"]["seats"])}
    for fall in line["result"]["elimination_order"]:
        out[seat_of[fall["player"]]] = fall["tick"]
    for index, seat_report in enumerate(line["programs"]["seats"]):
        if "forfeit" in seat_report:
            tick = seat_report["forfeit"][0]
            out[index] = min(out.get(index, tick), tick)
    return out


def places(line):
    """1 is best, equal means tied. Whoever lasts longer is ahead; a program that failed is out
    from the moment it failed; the realms still standing at the time limit share the place."""
    result, count, out = line["result"], line["seats"], fallen(line)
    winners = {i for i, seat in enumerate(line["programs"]["seats"]) if seat["player"] in result["winners"]}
    lasted = [float("inf") if i not in out else out[i] for i in range(count)]
    if winners:
        lasted = [
            float("inf") if i in winners else min(lasted[i], result["ended_at_tick"])
            for i in range(count)
        ]
    return [1 + sum(other > mine for other in lasted) for mine in lasted]


def strength(seat):
    """What a realm is worth at one moment: its soldiers by their cost and health, and 50 a Villager."""
    return seat["features"]["military"] + 50 * seat["census"].get("Villager", 0) if seat.get("alive", True) else 0.0


def fitness(line):
    """How well each realm did, 0 to 1. Who conquers all the others has 1. Any other has the larger of two: what it holds at
    the end, the square root of its share of the strength of all, 0 once it is out; and `LIVED` of that root's average over the
    whole game. So a realm that fell counts by how strong it was and how long, and falling never pays."""
    out, ranks, roots = fallen(line), places(line), []
    for row in line["result"]["series"]:
        held = [0.0 if row["tick"] >= out.get(i, math.inf) else strength(seat) for i, seat in enumerate(row["seats"])]
        roots.append([math.sqrt(h / (sum(held) or 1)) for h in held])
    lived = [LIVED * sum(row[i] for row in roots) / len(roots) for i in range(line["seats"])]
    if line["result"]["winners"] or ranks.count(1) == 1:
        return [1.0 if place == 1 else round(own, 4) for place, own in zip(ranks, lived)]
    return [round(max(end, own), 4) for end, own in zip(roots[-1], lived)]


def summary(spec, line, wall, began):
    result, programs = line["result"], line["programs"]
    last = result["series"][-1]["seats"]
    failed = [
        {"seat": i, "minute": round(s["forfeit"][0] / TICK_HZ / 60, 1), "reason": s["forfeit"][1]}
        for i, s in enumerate(programs["seats"])
        if "forfeit" in s
    ]
    begun = spec["arena"].get("save", {}).get("minute", 0)
    standing = sum(place == 1 for place in places(line))
    return {
        "id": spec["id"],
        "round": spec["round"],
        "stage": spec["stage"],
        "purpose": spec.get("purpose", "league"),
        "arena": spec["arena"]["name"],
        "water": bool(spec["arena"].get("water")),
        "seed": spec["seed"],
        "finished_at": store.now(),
        "seats": spec["seats"],
        "series": spec.get("series"),
        "turn": spec.get("turn"),
        "places": places(line),
        "fitness": fitness(line),
        **({"counts": spec["counts"]} if "counts" in spec else {}),  # a practice game that does
        "ended": "won" if standing == 1 else "time_limit",
        "game_minutes": round(result["ended_at_tick"] / TICK_HZ / 60 - begun, 1),
        "from_minute": begun,  # 0: from scratch
        **({"players": [seat["player"] for seat in programs["seats"]]} if begun else {}),
        "wide": bool(spec["arena"].get("wide")),
        "planned": spec.get("minutes"),
        **({} if spec.get("pacts", True) else {"no_pacts": True}),
        "wall_seconds": wall,
        **cost.sample(spec, line),
        "began_at": began,
        "failed": failed,
        "score": [round(row["closeness"], 3) for row in last],
        "kills": [int(row["features"]["kills"]) for row in last],
        "lost": [int(row["features"]["losses"]) for row in last],
        "orders": [seat.get("orders", 0) for seat in programs["seats"]],
        "waste": programs["waste"],
        "civilisations": programs["civilisations"],
        "cpu_us": [
            round(s["cpu_micros"] / max(s["decisions"], 1)) for s in programs["seats"]
        ],
        "styles": [style.measure(result["series"], i, TICK_HZ) for i in range(line["seats"])],
    }


def measured(row):
    """A stored game with the style numbers of today's code."""
    if all(set(numbers) == style.NAMES for numbers in row["styles"]):
        return row
    with gzip.open(store.GAMES / f"{row['id']}.json.gz", "rt") as text:
        series = json.load(text)["result"]["series"]
    return {**row, "styles": [style.measure(series, i, TICK_HZ) for i in range(len(row["seats"]))]}


def stored(name):
    with gzip.open(store.GAMES / f"{name}.json.gz", "rt") as text:
        return json.load(text)


def story(line_or_id, seat_index, step=5):
    """A readable timeline of one seat against the best other seat, for the mutators."""
    if isinstance(line_or_id, str):
        line_or_id = stored(line_or_id)
    line, rows = line_or_id, []
    for sample in line["result"]["series"][::step]:
        minute = round(sample["tick"] / TICK_HZ / 60)
        mine = sample["seats"][seat_index]
        others = [s for i, s in enumerate(sample["seats"]) if i != seat_index]
        best = max(others, key=lambda s: s["closeness"])
        rows.append(f"minute {minute:3}: you {state(mine)}\n            best other {state(best)}")
    return "\n".join(rows)


def state(row):
    census, features = row["census"], row["features"]
    soldiers = {k: v for k, v in census.items() if style.branch(k)}
    rest = {k: v for k, v in census.items() if not style.branch(k) and k != "Villager"}
    age = ["Dark", "Feudal", "Castle", "Imperial"][int(features["age"])]
    alive = "" if row["alive"] else " ELIMINATED"
    return (
        f"{age} Age, {census.get('Villager', 0)} Villagers, soldiers {short(soldiers)}, "
        f"other {short(rest)}, stock {int(features['banked'])}, income/min {int(features['income'])}, "
        f"kills {int(features['kills'])}, lost {int(features['losses'])}{alive}"
    )


def short(counts):
    return " ".join(f"{k}:{v}" for k, v in sorted(counts.items(), key=lambda kv: -kv[1])) or "none"
