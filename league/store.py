"""Where the league keeps everything: one directory outside Git, plain files, safe to read any time."""

import datetime
import json
import os
import re
from pathlib import Path

ROOT = Path(os.environ.get("AOE_LEAGUE_ROOT", Path.home() / "Work/evidence/ai-tournament"))
CANDIDATES = ROOT / "candidates"
WORK = ROOT / "work"
ENGINE = (ROOT / "engine").resolve()
MAPS = (ROOT / "maps").resolve()
ALONE = "AOE_LEAGUE_ALONE" in os.environ  # in a guest's container, which is the sandbox and has none of the league's own tools
GAMES = ROOT / "games"
EVENTS = ROOT / "events"
RESULTS = ROOT / "results"
RUN = ROOT / "run"


def now():
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def slug(title):
    """A title as a part of an id."""
    return re.sub(r"[^a-z0-9]+", "_", title.lower()).strip("_")[:28].strip("_")


def read(path, default=None):
    try:
        return json.loads(Path(path).read_text())
    except (FileNotFoundError, json.JSONDecodeError):
        return default


def write(path, value):
    """Replace a JSON file whole: a reader or a crash never meets half of it."""
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    fresh = path.with_name(path.name + ".new")
    fresh.write_text(json.dumps(value, indent=1))
    fresh.replace(path)


def append(name, row):
    RESULTS.mkdir(parents=True, exist_ok=True)
    with open(RESULTS / name, "a") as out:
        out.write(json.dumps(row) + "\n")


def lines(path):
    try:
        text = Path(path).read_text()
    except FileNotFoundError:
        return []
    rows = []
    for line in text.splitlines():
        try:
            rows.append(json.loads(line))
        except json.JSONDecodeError:
            continue  # the last line of a file cut by a crash
    return rows


def candidates():
    found = {}
    for path in sorted(CANDIDATES.glob("*/candidate.json")):
        card = read(path)
        if card:
            found[card["id"]] = card
    return found


def workspace(ident):
    """Only a scheduler-issued single directory name can be reset or recovered."""
    if not re.fullmatch(r"[a-zA-Z0-9_-]+", ident):
        raise ValueError("invalid job id")
    path = WORK / ident
    if path.is_symlink():
        raise ValueError("job workspace is a symlink")
    return path


def checkpoint(ident):
    """Author sandboxes have write access to WORK/<id>, never to this directory."""
    return ROOT / "assignments" / (workspace(ident).name + ".json")


def save(card):
    write(CANDIDATES / card["id"] / "candidate.json", card)


def control():
    """What was asked for with `pause`, `resume`, `stop` and `set`: `workers` games at once, `beside`
    a running game server, `mutators` at once with `minutes` and `plays` practice games each. Who they are is in `roster.json`.
    `leave`: megabytes that somebody else needs free for a while. `large`: 0 while no game of 50 realms may start.
    `kept`: the places for practice games, of all. `pacts`: 0 while no AI may make
    alliances; at 1 only those of one family may not."""
    settings = {"state": "run", "workers": 8, "beside": 2, "mutators": 3, "minutes": 60, "plays": 12, "round": 1, "leave": 0, "large": 1, "kept": 2, "pacts": 1}
    settings.update(read(ROOT / "control.json", {}))
    return settings


def set_control(**changes):
    write(ROOT / "control.json", {**control(), **changes})


def free_memory():
    for line in open("/proc/meminfo"):
        if line.startswith("MemAvailable"):
            return int(line.split()[1]) // 1024
    return 0


def guest():
    """Whether somebody runs a game server on this machine, the owner above all: any process of
    that name counts, so nobody has to tell the league that he plays."""
    for name in Path("/proc").glob("[0-9]*/comm"):
        try:
            if name.read_text().strip() == "aoe-server":
                return True
        except OSError:
            continue
    return False
