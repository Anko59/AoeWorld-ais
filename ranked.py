"""Public runner. The image download is the only step that needs a read token."""
import concurrent.futures
import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


def available(worker, engine):
    name = "guest-kit-amd64-" + engine
    root = f"repos/{worker.REPO}/actions/"
    for entry in worker.api(root + "artifacts?name=" + name)["artifacts"]:
        run = entry["workflow_run"]
        if entry["expired"] or run["head_branch"] != "main" or run["head_repository_id"] != run["repository_id"]:
            continue
        source = worker.api(root + "runs/" + str(run["id"]))
        if source["path"] != ".github/workflows/kit.yml" or source["event"] not in ("push", "schedule", "workflow_dispatch"):
            continue
        return run["id"]


def image(worker, engine):
    name = "guest-kit-amd64-" + engine
    if run_id := available(worker, engine):
        with tempfile.TemporaryDirectory() as folder:
            subprocess.run(["gh", "run", "download", str(run_id), "-R", worker.REPO, "-n", name, "-D", folder], check=True)
            subprocess.run(["docker", "load", "-i", folder + "/image.tar.gz"], check=True)
            subprocess.run(["docker", "tag", "aoeworld-ai-kit:amd64", "aoeworld-ai-kit:" + engine], check=True)
        return
    raise RuntimeError("The published kit has no matching main-branch image")


def assigned(plan, engine, batch, pilot, lane):
    if plan["engine"] != engine or not re.fullmatch("[a-f0-9]{16}", batch) or plan["batch"] != batch:
        raise ValueError("The kit moved on")
    names = list(plan["games"])
    for name in names:
        spec = plan["games"][name]
        if (not re.fullmatch(f"lend-{batch}-[0-9]+-[0-9]+", name) or name != spec["id"] or not spec["public"]
                or spec["final"] or spec["arena"].get("save") or spec["stage"] != "ffa20" or len(spec["seats"]) != 20):
            raise ValueError("Invalid public game")
    if pilot:
        return names[:2]
    lanes = plan["lanes"]
    if not 0 <= lane < lanes <= 6:
        raise ValueError("Invalid lane")
    return names[lane::lanes]


def collect(folder, name, revision):
    path = folder / ".work/observation.json"
    if not path.is_file() or path.is_symlink() or path.stat().st_size > 1024 * 1024:
        return
    try:
        sample = json.loads(path.read_bytes())
    except ValueError:
        return
    if isinstance(sample, dict) and sample.get("id") == name and sample.get("engine") == revision:
        out = Path("observations")
        out.mkdir(exist_ok=True)
        (out / (name + ".json")).write_text(json.dumps(sample))


def pinned():
    """The one file of civilisations that counts, by its BLAKE3; the download refuses any other."""
    return (Path(__file__).resolve().parents[4] / "gates/benchmark/civilisations.blake3").read_text().split()[0]


def play(worker, engine):
    plan = json.loads(Path("ranked.json").read_text())
    plan["catalogue"] = plan.get("data", {}).get("catalogue")
    if plan["catalogue"] != pinned():
        raise SystemExit("The kit's civilisations are not the ones pinned here")
    private = worker.catalogue()
    scores = []
    names = assigned(plan, engine, os.environ["BATCH"], False, int(os.environ["LANE"]))
    Path("upcoming.json").write_text(json.dumps(plan))
    deadline = time.monotonic() + 85 * 60
    stop = threading.Event()
    out = Path("returns")
    out.mkdir()
    free = int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1])
    width = 2 if free >= 8 * 1024**2 else 1

    def games(slot):
        todo = names[slot::width]
        retried = set()
        while todo:
            name = todo.pop(0)
            if time.monotonic() >= deadline:
                return
            print("Starting", name, flush=True)
            with tempfile.TemporaryDirectory() as folder:
                place = (Path(folder), "aoe-ranked-" + secrets.token_hex(8))
                try:
                    data = worker.play(place, name, engine, stop, deadline, private)
                except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                    # A public log: the class and the step, never the words of an error.
                    print(f"{name} failed: {getattr(error, 'where', type(error).__name__ + ' on the host')}", file=sys.stderr, flush=True)
                    if name not in retried:
                        retried.add(name)
                        todo.append(name)
                    continue
                if data and len(data) <= worker.LIMIT:
                    score = json.loads((place[0] / ".work/score.json").read_text())
                    if score["id"] != name or len(score["fitness"]) != 20 or not all(score["civilisations"]):
                        raise ValueError("Mismatched fitness")
                    (out / name).write_bytes(data)
                    scores.append(score)
                    collect(place[0], name, plan["revision"])
                    print("Finished", name, flush=True)

    with concurrent.futures.ThreadPoolExecutor(width) as pool:
        list(pool.map(games, range(width)))
    Path("scores.json").write_text(json.dumps(scores, allow_nan=False))
    if not any(out.iterdir()):
        raise RuntimeError("No complete games")


if __name__ == "__main__":
    import worker

    key = hashlib.sha256(Path("game.tar.xz").read_bytes()).hexdigest()[:16]
    if Path("engine.txt").read_text().split()[0] != key:
        raise SystemExit("Engine mismatch")
    {"image": image, "play": play}[sys.argv[1]](worker, key)
