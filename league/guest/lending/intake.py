"""One account is one trust boundary. Never check out a fork or trust its game specification."""
import base64
import gzip
import io
import json
import random
import re
import subprocess
import time
import zlib

from ... import games, store
from . import plan, worker

BAD = (ValueError, KeyError, TypeError, IndexError, AttributeError, ArithmeticError, RecursionError, EOFError, OSError, zlib.error)
MAX_REPORT = 8 << 20


def allowed():
    stopped = store.read(store.ROOT / "lending" / "stopped.json", {})
    return [login for login in store.read(store.ROOT / "guests.json", [])
            if re.fullmatch("[a-zA-Z0-9-]{1,39}", login) and login.lower() not in stopped]


def unpack(data, spec):
    """Bound decompression and take just one recording, without archive paths or links."""
    with gzip.GzipFile(fileobj=io.BytesIO(data)) as packed:
        raw = packed.read((96 << 20) + 1)
    if len(raw) > 96 << 20:
        raise ValueError("inflated recording too large")
    line, files = json.loads(raw)
    if set(line) != {"programs", "seats", "result"} or len(json.dumps(line, allow_nan=False)) > MAX_REPORT:
        raise ValueError("unexpected report")
    orders = base64.b64decode(files["orders.jsonl"], validate=True)
    save = json.loads(orders.partition(b"\n")[0])["header"]["save"]
    if not re.fullmatch("[0-9]{1,24}-start", save) or set(files) != {"orders.jsonl", save + ".json", save + ".save"}:
        raise ValueError("unexpected recording")
    if json.loads(base64.b64decode(files[save + ".json"], validate=True))["id"] != save or not base64.b64decode(files[save + ".save"], validate=True):
        raise ValueError("wrong starting point")
    size = len(spec["seats"])
    programs = line["programs"]
    if line["seats"] != size or len(programs["seats"]) != size or programs["civilisations"] != [None] * size:
        raise ValueError("wrong seats")
    if len(programs["waste"]) != size or any(len(row) != 3 for row in programs["waste"]):
        raise ValueError("wrong counters")
    counters = [n for row in programs["waste"] for n in row]
    for index, seat in enumerate(programs["seats"]):
        counters.extend(seat[key] for key in ("player", "orders", "decisions", "cpu_micros"))
        if "forfeit" in seat or seat["player"] != index:
            raise ValueError("incomplete game")
    result = line["result"]
    if any(type(n) is not int or not 0 <= n < 2**63 for n in counters) or not 0 < result["ended_at_tick"] <= spec["minutes"] * 60 * games.TICK_HZ:
        raise ValueError("bad counters")
    if any(len(frame["seats"]) != size for frame in result["series"]):
        raise ValueError("wrong census")
    row = games.summary(spec, line, 0, store.now())
    row.pop("play_sample", None)  # a remote clock cannot calibrate this machine
    row["remote"] = True
    json.dumps(row, allow_nan=False)
    return line, row, files, save


def fetch(played):
    """Beside the game loop, at most ten returns at a time. Only locally issued IDs select blobs."""
    try:
        folder = store.ROOT / "lending"
        for path in sorted(folder.glob("*.json"), key=lambda p: -p.stat().st_mtime):
            if path.name == "stopped.json" or time.time() - path.stat().st_mtime > 2 * 86400:
                continue
            issued = store.read(path)
            if issued["identity"] != plan.identity():
                continue
            wanted = issued["games"].keys() - played - set(store.read(path.with_suffix(".failed"), []))
            if not wanted:
                continue
            for login in allowed():
                root = f"repos/{login}/AoeWorld-ais"
                repo = worker.api(root)
                if not repo or repo.get("parent", {}).get("full_name") != worker.REPO or repo["owner"]["login"].lower() != login.lower():
                    continue
                tree = worker.api(root + "/git/trees/lend-" + issued["batch"])
                if not tree:
                    continue
                # Wait for a full sample unless the kit has moved on or this is the last part.
                offered = {e["path"] for e in tree["tree"] if e["mode"] == "100644" and 0 < e["size"] <= worker.LIMIT}
                if len(offered & wanted) < min(10, len(wanted)) and time.time() - path.stat().st_mtime < 6 * 3600:
                    continue
                returned = {}
                for item in tree["tree"]:
                    name = item["path"]
                    if name not in offered & wanted:
                        continue
                    data = base64.b64decode(worker.api(root + "/git/blobs/" + item["sha"])["content"])
                    spec = issued["games"][name]
                    try:
                        _, row, _, _ = unpack(data, spec)
                    except BAD:
                        continue  # a malformed return must not starve other accounts
                    returned[name] = (spec, data, row)
                    if len(returned) == 10:
                        break
                if returned:
                    return login, issued["identity"], returned
    except (*BAD, RuntimeError, subprocess.TimeoutExpired) as error:
        return f"Guest games unavailable: {error}"


def look(service):
    if getattr(service, "checking", None) or getattr(service, "fetching", False) or not (store.ROOT / "lending").exists():
        return
    service.fetching = True

    def received(found):
        service.fetching = False
        if isinstance(found, str):
            service.note(found)
        elif found:
            login, identity, returned = found
            if login in allowed() and identity == plan.identity():
                service.checking = Batch(login, identity, returned, service.league.cards)

    service.beside((fetch, {row["id"] for row in service.league.games}), received)


class Batch:
    def __init__(self, login, identity, returned, cards):
        self.login, self.identity, self.returned = login, identity, returned
        own = {name for name, card in cards.items() if card["author"].get("by", "").lower() == login.lower()}
        self.checks = {name for name, (spec, _, _) in returned.items() if own.intersection(spec["seats"])}
        if others := sorted(returned.keys() - self.checks):
            self.checks.add(random.SystemRandom().choice(others))

    def finish(self, service, game, row):
        name = game.spec["id"]
        if not row:
            batch = name.split("-")[1]
            path = store.ROOT / "lending" / (batch + ".failed")
            store.write(path, [*store.read(path, []), name])
            service.note(f"Cannot verify {name} locally. Dropped this game without blocking {self.login}.")
            service.checking = None
            return
        if self.login not in allowed() or plan.identity() != self.identity:
            service.checking = None
            return
        expected, _, _, _ = unpack(self.returned[name][1], game.spec)
        if row["failed"] or games.stored(name)["result"] != expected["result"]:
            path = store.ROOT / "lending" / "stopped.json"
            store.write(path, {**store.read(path, {}), self.login.lower(): name})
            service.note(f"{name} differed here. Stopped {self.login} and discarded the batch.")
            service.checking = None
            return
        self.checks.remove(name)
        self.returned[name] = (game.spec, None, row)
        if not self.checks:
            self.release(service)
            service.checking = None

    def release(self, service):
        played = {g["id"] for g in service.league.games}
        for name, (spec, data, row) in self.returned.items():
            if name in played:
                continue
            if data:
                line, _, files, save = unpack(data, spec)
                folder = games.recording(name)
                folder.mkdir()
                (folder / (save + ".statistics")).mkdir()
                for file, value in files.items():
                    (folder / file).write_bytes(base64.b64decode(value))
                with gzip.open(store.GAMES / (name + ".json.gz"), "wt") as out:
                    json.dump(dict(line, spec=spec), out)
            service.league.add(dict(row, lender=self.login))


def start(service, running, big):
    batch = getattr(service, "checking", None)
    if not batch or any(spec.get("public") for spec in running):
        return False
    if batch.login not in allowed() or batch.identity != plan.identity():
        service.checking = None
        return False
    spec = batch.returned[next(iter(batch.checks))][0]
    if spec["stage"] == "ffa50" and (not big or any(s["stage"] == "ffa50" for s in running)):
        return False
    service.start(spec, lambda game, row: batch.finish(service, game, row))
    return True
