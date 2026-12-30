"""Run from the public kit. Only the host talks to the guest's fork."""
import argparse
import base64
import concurrent.futures
import gzip
import hashlib
import json
import math
import os
import random
import re
import secrets
import signal
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

REPO = "Anko59/AoeWorld-ais"
LIMIT = 24 << 20
MAX_FAILURES = 3
GAME_ERRORS = (RuntimeError, OSError, subprocess.SubprocessError)
# A missing or malformed response from the fork can also lack a required field.
UPLOAD_ERRORS = GAME_ERRORS + (json.JSONDecodeError, KeyError, TypeError, AttributeError)
SAVE = re.compile(r"[0-9]{1,24}-start\.(json|save)")


def inside(name):
    from league import games, store
    from league.guest import serve

    serve.prepare()
    serve.confined()
    if games.CIVILISATIONS.exists():
        raise SystemExit("Workers use only the general civilisation")
    plan = queue()
    spec = plan["games"][name]
    if "revision" in plan:
        check_draw(spec, plan["revision"])
        spec["observe"] = True
    played, row = serve.Desk().game(spec)
    if not row or row["failed"]:
        raise RuntimeError("Game did not finish cleanly")
    line = games.stored(name)
    if spec.get("observe"):
        # Keep the actual score made by this engine. Never derive it from a place or a win.
        store.write(serve.WORK / "score.json", dict(id=name, fitness=row["fitness"], finished_at=row["finished_at"], ended=row["ended"]))
        try:
            counts = store.read(played.dir / "game.metrics.json")
            sample = observation(spec, plan["revision"], line, counts)
            store.write(serve.WORK / "observation.json", sample)
        except (OSError, KeyError, TypeError, ValueError):
            print(f"No usable observation for {name}", file=sys.stderr)
    folder, = (store.ROOT / "recordings").glob(f"*/{name}")
    files = {p.name: base64.b64encode(p.read_bytes()).decode() for p in folder.iterdir()
             if p.is_file() and (p.name == "orders.jsonl" or SAVE.fullmatch(p.name))}
    if "orders.jsonl" not in files or len(files) != 3:
        raise RuntimeError("No recording")
    # No logs, environment, commands, candidate files or caller-supplied paths.
    report = {key: line[key] for key in ("result", "seats", "programs", "realm_names", "provinces")}
    with gzip.open(serve.WORK / "return.gz", "wt") as out:
        json.dump([report, files], out, allow_nan=False)


def check_draw(spec, revision):
    if (not re.fullmatch("[0-9a-f]{40}", revision) or not spec["public"] or spec["final"]
            or spec["purpose"] != "league" or not spec["record"] or spec["arena"].get("save")
            or "reference" not in spec["seats"] or spec.get("seat_civilisations")):
        raise ValueError("Expected a complete public draw with a reference seat")


def observation(spec, revision, line, counts):
    from league import games

    ticks = line["result"]["ended_at_tick"]
    if ticks != counts["ticks"] or ticks <= 0 or line["programs"]["civilisations"] != [None] * len(spec["seats"]):
        raise ValueError("Wrong observation")
    scenes = counts.pop("scenes", [])
    packed = {}
    for scene in scenes:
        data = gzip.compress(json.dumps(scene, separators=(",", ":")).encode(), compresslevel=1, mtime=0)
        code = base64.b64encode(data).decode()
        if sum(map(len, packed.values())) + len(code) < 950_000:
            packed[str(scene["tick"])] = code
    result = hashlib.sha256(json.dumps(line["result"], sort_keys=True, allow_nan=False).encode()).hexdigest()
    return dict(id=spec["id"], engine=revision, map=spec["arena"]["name"], size=len(spec["seats"]),
                result=result, scenes=packed,
                ais=spec["seats"], game_minutes=ticks / games.TICK_HZ / 60, **counts)


def queue():
    return json.loads(Path("upcoming.json").read_text())


def api(path, body=None, method="POST"):
    args = ["gh", "api", path]
    if body:
        args += ["--method", method, "--input", "-"]
    result = subprocess.run(args, input=json.dumps(body) if body else None, capture_output=True, text=True, timeout=60)
    if result.returncode:
        if "HTTP 404" in result.stderr:
            return None
        raise RuntimeError(result.stderr[:300])
    return json.loads(result.stdout)


class Branch:
    def __init__(self, batch):
        user = api("user")
        login = user["login"]
        self.root = f"repos/{login}/AoeWorld-ais/git/"
        self.who = dict(name=login, email=f"{user['id']}+{login}@users.noreply.github.com")
        self.branch = "heads/lend-" + batch
        self.refresh()

    def refresh(self):
        previous = api(self.root + "ref/" + self.branch)
        self.head = previous["object"]["sha"] if previous else None
        previous_tree = api(self.root + "trees/" + self.head) if self.head else {}
        self.tree = previous_tree.get("sha")
        self.done = {e["path"] for e in previous_tree.get("tree", [])}
        self.uncertain = False

    def send(self, name, data):
        if not data:
            raise ValueError("Empty recording")
        if len(data) > LIMIT:
            raise ValueError("Recording too large")
        # A lost reply can hide a successful ref update. Reconcile before
        # retrying or sending the next game, never force the branch.
        if self.uncertain:
            self.refresh()
        if name in self.done:
            return
        blob = api(self.root + "blobs", dict(encoding="base64", content=base64.b64encode(data).decode()))
        entry = dict(path=name, mode="100644", type="blob", sha=blob["sha"])
        tree = api(self.root + "trees", dict(tree=[entry], **({"base_tree": self.tree} if self.tree else {})))
        parent = self.head or api(f"repos/{REPO}/commits/main")["sha"]
        commit = api(self.root + "commits", dict(message=name, parents=[parent], tree=tree["sha"], author=self.who, committer=self.who))
        self.uncertain = True
        if self.head:
            changed = api(self.root + "refs/" + self.branch, dict(sha=commit["sha"], force=False), "PATCH")
        else:
            changed = api(self.root + "refs", dict(ref="refs/" + self.branch, sha=commit["sha"]))
        self.head = changed["object"]["sha"]
        self.tree = tree["sha"]
        self.done.add(name)
        self.uncertain = False
        print("Sent", name, flush=True)


def play(slot, name, engine, stop, deadline):
    folder, container = slot
    args = ["docker", "run", "--rm", "--init", "--name", container, "--network", "none", "--cpus=1",
            "--cap-drop", "ALL", "--security-opt", "no-new-privileges", "--user", f"{os.getuid()}:{os.getgid()}",
            "-e", "AOE_ENGINE=" + engine]
    for item in ("worker.py", "upcoming.json", "maps", "ais", "arenas.json", "games.jsonl"):
        args += ["-v", f"{Path.cwd() / item}:/kit/{item}:ro"]
    for item in (".work", "games", "mine"):
        (folder / item).mkdir(parents=True, exist_ok=True)
        args += ["-v", f"{folder / item}:/kit/{item}"]
    if stop.is_set() or time.monotonic() >= deadline:
        return None
    with subprocess.Popen([*args, "aoeworld-ai-kit:" + engine, "python3", "/kit/worker.py", "--inside", name]) as process:
        while process.poll() is None:
            if stop.wait(0.5) or time.monotonic() >= deadline:
                subprocess.run(["docker", "rm", "-f", container], timeout=30)
                return None
        if process.returncode:
            raise RuntimeError(f"Unable to play {name}")
    return (folder / ".work/return.gz").read_bytes()


def upload(branch, name, data, stop, deadline):
    for attempt in range(3):
        if stop.is_set() or time.monotonic() >= deadline:
            return False
        try:
            branch.send(name, data)
            return True
        except UPLOAD_ERRORS as error:
            delay = attempt + 1
            if attempt == 2 or time.monotonic() + delay >= deadline:
                raise RuntimeError(f"upload failed ({type(error).__name__})") from error
            if stop.wait(delay):
                return False


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--cores", type=int)
    parser.add_argument("--hours", type=float)
    parser.add_argument("--inside", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.inside:
        return inside(args.inside)
    if not args.cores or args.cores < 1 or not args.hours or not math.isfinite(args.hours) or args.hours <= 0:
        parser.error("give positive --cores and --hours")
    deadline = time.monotonic() + args.hours * 3600
    stop = threading.Event()
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda *_: stop.set())
    plan = queue()
    if not plan["games"]:
        raise SystemExit("No games available. Try ./tool update later.")
    engine = Path("engine.txt").read_text().split()[0]
    if plan["engine"] != engine or not re.fullmatch("[0-9a-f]{16}", engine):
        raise SystemExit("Update the kit first")
    batch = plan["batch"]
    if not re.fullmatch("[0-9a-f]{16}", batch) or any(not re.fullmatch(f"lend-{batch}-[0-9]+-[0-9]+", name)
                                                      or spec["id"] != name for name, spec in plan["games"].items()):
        raise SystemExit("Invalid game list")
    try:
        branch = Branch(batch)
    except UPLOAD_ERRORS as error:
        raise SystemExit("Cannot read the lending branch. Check GitHub access and the network.") from error
    failures = 0
    # No exclusive claim. Another machine can finish any interrupted game, even during a pause.
    todo = list(set(plan["games"]) - branch.done)
    random.shuffle(todo)
    with tempfile.TemporaryDirectory(dir=Path.home()) as root, concurrent.futures.ThreadPoolExecutor(min(args.cores, 50)) as pool:
        slots = [(Path(root) / str(i), "aoe-lend-" + secrets.token_hex(8)) for i in range(min(args.cores, len(todo)))]
        active = {}
        try:
            while not stop.is_set() and time.monotonic() < deadline and (active or todo):
                while slots and todo:
                    name, slot = todo.pop(), slots.pop()
                    active[pool.submit(play, slot, name, engine, stop, deadline)] = (slot, name)
                done, _ = concurrent.futures.wait(active, timeout=1, return_when=concurrent.futures.FIRST_COMPLETED)
                for future in done:
                    slot, name = active.pop(future)
                    slots.append(slot)
                    try:
                        data = future.result()
                        if data is None or not upload(branch, name, data, stop, deadline):
                            return
                    except GAME_ERRORS + (ValueError,) as error:
                        reason = " ".join(str(error).splitlines())[:300]
                        print(f"Skipping {name}: {reason}", file=sys.stderr, flush=True)
                        failures += 1
                        if failures >= MAX_FAILURES:
                            raise SystemExit(f"Stopping after {failures} consecutive failures. "
                                             "Check Docker, Landlock and GitHub access.")
                    else:
                        failures = 0
        finally:
            stop.set()


if __name__ == "__main__":
    main()
