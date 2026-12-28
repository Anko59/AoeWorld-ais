"""What runs in a guest's container: answers the requests of his `tool`, one after another. Requests and answers are
files in his folder, so whoever writes them needs neither network nor any right to start containers. The container has no
network either; what must go through it, the part of `tool` outside does (`outside`). It takes that from `BOX`, a place in
the container that neither the assistant nor an AI can write to."""

import gzip
import hashlib
import io
import json
import os
import random
import re
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import traceback
from pathlib import Path

from .. import build, games, store
from ..authors import desk, events

KIT = Path(os.environ.get("AOE_KIT", "/kit"))
WORK, MINE = KIT / ".work", KIT / "mine"
BOX, TAKEN = store.ROOT / "box", store.RUN / "mine-src"  # out of reach from the folder
ME, TODAY = "mine", "reference"
HEAVY = 25_000  # microseconds of a decision, as in the league
CHECK_MINUTES = 10  # of the game a check plays
RECORDINGS = 10  # the newest games that can be watched; one takes some MB
FIXED = {"id": "same", "stage": "duel", "purpose": "league", "round": 0, "seats": [TODAY, TODAY], "seed": 7, "minutes": 10}


def doing(text):
    (WORK / "doing").write_text(text)


def prepare():
    """The league's folder in the container: its engine is there, all else comes from the guest's folder."""
    for name, place in {"candidates": KIT / "ais", "games": KIT / "games", "events": WORK / "events", "results": WORK / "results",
                        "work": WORK / "work", "recordings": WORK / "recordings"}.items():
        place.mkdir(parents=True, exist_ok=True)
        if not (store.ROOT / name).exists():
            (store.ROOT / name).symlink_to(place)
    BOX.mkdir(exist_ok=True)
    store.RUN.mkdir(exist_ok=True)
    store.MAPS.mkdir(exist_ok=True)
    for pack in KIT.glob("maps/*.tar.xz"):
        with tarfile.open(pack) as packed:
            # The image's Python is too old for `filter="data"`.
            packed.extractall(store.MAPS, [m for m in packed if m.isfile() and not m.name.startswith("/") and ".." not in m.name])
    # A recording plays only on the version of the game that made it: its image has the same name.
    store.write(store.ENGINE / "engine.json", {"commit": os.environ.get("AOE_ENGINE") or "unknown"})
    if not (MINE / "src" / "ai.rs").exists():
        (MINE / "src").mkdir(parents=True, exist_ok=True)
        shutil.copy(build.TEMPLATE / "src" / "ai.rs", MINE / "src" / "ai.rs")
    if not (MINE / "card.json").exists():
        (MINE / "card.json").write_text('{"name": "", "idea": "", "assistant": "", "decision_hz": 2.0, "parents": []}\n')
    if (WORK / "civilisations.json").exists() and not games.CIVILISATIONS.exists():
        games.CIVILISATIONS.symlink_to(WORK / "civilisations.json")


def confined():
    """Nothing starts where the programs of other people could write into this folder."""
    escaped = WORK / "escaped"
    tried = [subprocess.run([*games.sandbox("/usr/bin/" + name), *more], capture_output=True, text=True) for name, more in (("true", []), ("touch", [str(escaped)]))]
    if tried[0].returncode or not tried[1].returncode or escaped.exists():
        raise SystemExit(tried[0].stderr.strip() or "the programs of other people are not confined here")


def taken(source, target):
    """Copies an AI's source, so that what is compiled, played and sent is one and the same."""
    shutil.rmtree(target, ignore_errors=True)
    target.mkdir(parents=True)
    for file in build.sources(source):
        to = target / file.relative_to(source)
        to.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(file, to)
    return build.digest(target)


def compiled(source, target, name):
    """Compiles an AI when its program is not there for exactly this source and game; what went wrong, or `None`."""
    mark = hashlib.sha256((build.digest(source) + (store.ENGINE / "bot.lock").read_text() + str((store.ENGINE / "aoe-harness").stat().st_size)).encode()).hexdigest()
    if (target / "bot").exists() and (target / "mark").exists() and (target / "mark").read_text() == mark:
        return None
    doing(f"compiling {name}")
    target.mkdir(parents=True, exist_ok=True)
    made = build.Build(name, source, target / "bot")
    while not made.done():
        time.sleep(0.5)
    if error := made.finish():
        return error
    (target / "mark").write_text(mark)
    return None


def recorded(name):
    """Packs the recording of a game and lets the oldest ones go; whether there is one."""
    for orders in WORK.glob(f"recordings/*/{name}/orders.jsonl"):
        with open(orders, "rb") as plain, gzip.open(f"{orders}.gz", "wb") as out:
            shutil.copyfileobj(plain, out)
        orders.unlink()
    there = sorted(WORK.glob("recordings/*/*/orders.jsonl.gz"), key=lambda file: file.stat().st_mtime_ns)
    for old in there[:-RECORDINGS]:
        shutil.rmtree(old.parent)
    return any(file.parent.name == name for file in there)


class Desk:
    """The requests, with what the league's own desk wants to know about an author."""

    plays = 0
    built = None  # the digest of the source that `mine` compiled

    def __init__(self):
        self.job = {"id": ME}
        self.games = store.lines(KIT / "games.jsonl")
        self.practice = store.lines(WORK / "practice.jsonl")
        self.cards = store.candidates()
        self.arenas = store.read(KIT / "arenas.json")

    def do(self, words):
        name, said = words[0], words[1:]
        if name in ("query", "state"):
            return events.answer(name, *said)
        if name == "notes":
            return (KIT / "NOTEBOOK.md").read_text()
        if name == "losses":
            return desk.losses(self, said[0] if said else self.best()) or "No lost game of that AI is in this folder."
        if name == "games":
            return events.known([*self.games, *self.practice], said[0] if said else None)
        return getattr(self, name)(*said)

    def best(self):
        rated = store.read(KIT / "ranking.json", [])
        return rated[0]["id"] if rated else TODAY

    def mine(self):
        """Builds the guest's AI; what is wrong with it, or `None`."""
        src = MINE / "src"
        if lost := sorted(str(f.relative_to(KIT)) for f in src.rglob("*.rs") if f != src / "ai.rs" and src / "ai" not in f.parents):
            return f"{', '.join(lost[:5])} would be ignored: only mine/src/ai.rs and files under mine/src/ai/ count. Move or delete them; to start from another AI use ./tool copy <id>"
        self.built = taken(src, TAKEN)
        return build.problems(TAKEN) or compiled(TAKEN, WORK / "bots" / ME, ME)

    def known(self):
        """The AI whose code the guest's is, if it is not his own yet."""
        others = {"the example": build.TEMPLATE / "src", **{name: store.CANDIDATES / name / "src" for name in self.cards}}
        now = build.digest(MINE / "src")
        return next((name for name, src in others.items() if (src / "ai.rs").exists() and build.digest(src) == now), None)

    def copy(self, name="", *_):
        """Starts from another AI; what was there is kept."""
        if not (store.CANDIDATES / name / "src" / "ai.rs").exists() or name not in self.cards:
            return "Which one? ./tool copy <id>, a folder in ais/."
        old = MINE / f"before-copy-{time.strftime('%H%M%S')}"
        (MINE / "src").rename(old)
        taken(store.CANDIDATES / name / "src", MINE / "src")
        return (f"mine/src now holds the code of {name}; what was there is in mine/{old.name}. Change how it plays, and write your own mine/card.json "
                f"with \"parents\": [\"{name}\"]. An unchanged copy cannot be submitted.")

    def card(self, name):
        said = store.read(MINE / "card.json", {}) or {} if name == ME else self.cards.get(name, {})
        try:
            hz = min(4.0, max(0.2, float(said.get("decision_hz", 2.0))))
        except (TypeError, ValueError):
            hz = 2.0
        return {"id": name, "home": str(WORK / "bots" / name), "decision_hz": hz}

    def game(self, spec):
        """Plays one game; its row, or `None`, and what it wrote."""
        for name in dict.fromkeys(spec["seats"]):
            if name not in (ME, TODAY) and (error := compiled(store.CANDIDATES / name / "src", WORK / "bots" / name, name)):
                raise RuntimeError(f"{name} does not compile here: {error[:500]}")
        played = games.Game(spec, {name: self.card(name) for name in spec["seats"]})
        while not played.done():
            doing(f"playing {len(spec['seats'])} realms on {spec['arena']['name']} for {(time.time() - played.started) / 60:.0f} minutes")
            time.sleep(0.5)
        return played, played.record()

    def spec(self, stage, rivals, minutes=None):
        number = len(self.practice) + 1
        chance = random.Random(f"{number}-{stage}-{time.time()}")
        seats = [ME, *rivals]
        chance.shuffle(seats)
        spec = {"id": f"mine-{number}", "stage": stage, "purpose": "practice", "round": 0, "seats": seats, "seed": chance.randrange(1, 10**6),
                "arena": chance.choice(self.arenas[stage])}
        return {**spec, "minutes": minutes} if minutes else {**spec, "record": True}

    def tried(self, spec, checking):
        began = time.time()
        played, row = self.game(spec)
        if row:
            self.practice.append(row)
            won = {name: fitness for name, fitness in zip(row["seats"], row["fitness"])}
            if not checking and won.get(TODAY, 1) < won[ME]:
                store.write(WORK / "better.json", {"digest": self.built})
            with open(WORK / "practice.jsonl", "a") as out:
                out.write(json.dumps(row) + "\n")
        told = desk.tell(played, row, ME, self)
        shutil.rmtree(played.dir, ignore_errors=True)
        events.keep()
        if spec.get("record") and recorded(spec["id"]):
            told += f"\nThe person can watch this game in a browser: ./tool watch {spec['id']} <folder with the game's art>, in a Terminal."
        return (desk.verdict(row, ME, time.time() - began, HEAVY) if checking else "") + told

    def check(self):
        if wrong := self.mine():
            return f"NOT READY: {wrong}"
        said = self.tried(self.spec("duel", [TODAY], CHECK_MINUTES), True)
        ready = said.startswith("READY")
        store.write(WORK / "checked.json", {"digest": self.built, "ready": ready})
        same = self.known()
        return f"NOTE: this is still the unchanged code of {same}, not an AI of your own yet.\n{said}" if ready and same else said

    def play(self, *said):
        if wrong := self.mine():
            return f"NOT READY: {wrong}"
        stage = next((word for word in said if word in games.PRACTICE), "ffa8")
        asked = [word for word in said if word not in games.PRACTICE]
        ranking = [row["id"] for row in store.read(KIT / "ranking.json", []) if row["id"] != TODAY]
        if any(name not in self.cards and name != TODAY for name in asked):
            return f"No such opponent. Opponents are the folders in ais/ and {TODAY}, sizes are {', '.join(games.PRACTICE)}."
        rivals = list(dict.fromkeys([*asked, *ranking, TODAY]))
        return self.tried(self.spec(stage, [rivals[i % len(rivals)] for i in range(games.STAGES[stage]["seats"] - 1)]), False)

    def same(self):
        """One fixed game of the old AI against itself, as one number: the same on every computer when games are exact."""
        spec = {**FIXED, "arena": self.arenas["duel"][0]}
        civilisations, games.CIVILISATIONS = games.CIVILISATIONS, Path("/none")
        try:
            played, row = self.game(spec)
        finally:
            games.CIVILISATIONS = civilisations
        if not row:
            return f"The fixed game broke: {played.errors()}"
        result = json.dumps(games.stored(spec["id"])["result"], sort_keys=True)
        return f"result {hashlib.sha256(result.encode()).hexdigest()} after {row['game_minutes']} minutes and {sum(row['orders'])} orders"

    def outside(self, what):
        """Has the part of the tool that runs outside the container do what needs the network."""
        (BOX / "said").unlink(missing_ok=True)
        (BOX / "want").write_text(what)
        (WORK / "network").touch()  # only a bell
        for _ in range(1200):
            if (BOX / "said").exists():
                text, _, code = (BOX / "said").read_text().rpartition("code ")
                return code.strip() == "0", text.strip()
            time.sleep(0.1)
        return False, "nobody answered: is ./tool start still running?"

    def submit(self, anyway=""):
        card = store.read(MINE / "card.json")
        if not isinstance(card, dict) or not all(isinstance(card.get(key), str) and card[key].strip() for key in ("name", "idea", "assistant")):
            return "Not sent: mine/card.json must be JSON with the texts name, idea and assistant (the model that wrote it)."
        checked = store.read(WORK / "checked.json", {})
        if not checked.get("ready") or checked["digest"] != taken(MINE / "src", TAKEN):
            return "Not sent: this version was not found READY yet. Run ./tool check first."
        if same := self.known():
            return f"Not sent: this is the unchanged code of {same}. The tournament throws copies away; change how it plays."
        if anyway != "anyway" and store.read(WORK / "better.json", {}).get("digest") != checked["digest"]:
            return ("Not sent yet: this version has not beaten the old AI in a whole game. Play ./tool play reference duel, find out from the game why it "
                    "loses, and improve it. If the person wants it sent as it is: ./tool submit anyway")
        files = {str(f.relative_to(TAKEN)): f.read_text() for f in build.sources(TAKEN)}
        files["card.json"] = json.dumps({key: card[key] for key in ("name", "idea", "assistant", "decision_hz", "parents") if key in card})
        (BOX / "title").write_text(" ".join(card["name"].split())[:60])
        store.write(BOX / "send.json", {"base_tree": "@BASE@", "tree": [{"path": f"submission/{path}", "mode": "100644", "type": "blob", "content": text} for path, text in files.items()]})
        done, said = self.outside("submit")
        if not done:
            self.pack(files)
            return f"Not sent. GitHub said: {said[-600:]}\nThe AI is packed in mine/submission.tar.gz: the person can send us that file."
        sent = re.findall(r"^commit ([0-9a-f]{40})$", said, re.M)
        link = re.findall(r"^https://github\.com/\S+$", said, re.M)
        store.write(WORK / "sent.json", [*store.read(WORK / "sent.json", []), {"at": store.now(), "name": card["name"], "commit": (sent or [""])[0], "at_github": (link or [""])[0]}])
        return f"Sent: {card['name']}, {(link or [''])[0]}. The league looks every few minutes; ./tool status tells how it does."

    def pack(self, files):
        with tarfile.open(MINE / "submission.tar.gz", "w:gz") as out:
            for path, text in files.items():
                entry = tarfile.TarInfo(f"submission/{path}")
                entry.size = len(text.encode())
                out.addfile(entry, io.BytesIO(text.encode()))

    def status(self):
        done, said = self.outside("status")
        if not done:
            return f"The results could not be fetched. GitHub said: {said[-600:]}"
        found = store.read(BOX / "results.json", {})
        return told(os.environ.get("AOE_LOGIN", ""), store.read(WORK / "sent.json", []), found)


def told(login, sent, results):
    """How the guest's AIs do, from the results the league publishes."""
    ais = [one for one in results.get("ais", []) if (one.get("by") or "").lower() == login.lower()]
    alive = sorted((one["rating"] for one in results.get("ais", []) if one.get("games") and one["state"] in ("active", "champion")), reverse=True)
    lines = [f"Results of {results.get('updated', 'an unknown time')}."]
    for one in ais:
        rank = ""
        if one.get("games") and one["state"] in ("active", "champion"):
            rank = f", place {alive.index(one['rating']) + 1} of {len(alive)} with a rating of {one['rating']:.0f} after {one['games']} large games"
        lines.append(f"{one['name']}: {one['state']}{rank}. {one.get('why') or ''}")
    known = {one.get("commit") for one in ais}
    lines += [f"{one['name']}, sent {one['at']}: the league has not taken it up yet. It takes at most six a day, when it has room. {one.get('at_github', '')}"
              for one in sent if one["commit"] not in known]
    return "\n".join(lines) if len(lines) > 1 else lines[0] + " There is no AI of yours yet."


def beat():
    while True:
        (WORK / "alive").touch()
        if (WORK / "request").exists():
            (WORK / "waited").write_text(str(round(max(0, time.time() - (WORK / "request").stat().st_mtime))))
        time.sleep(5)


def main():
    WORK.mkdir(exist_ok=True)
    threading.Thread(target=beat, daemon=True).start()
    prepare()
    confined()
    work = Desk()
    (WORK / "ready").touch()
    request, answer = WORK / "request", WORK / "answer"
    print("ready", flush=True)
    while True:
        if not request.exists():
            time.sleep(0.2)
            continue
        words = request.read_text().split("\0")[:-1]
        try:
            said = work.do(words)
        except Exception as error:  # noqa: BLE001  the guest gets every trouble as an answer
            traceback.print_exc(file=sys.stderr)
            said = f"That did not work: {error}"
        fresh = WORK / "answer.new"
        fresh.write_text(said.rstrip() + "\n")
        fresh.rename(answer)
        request.unlink()


if __name__ == "__main__":
    main()
