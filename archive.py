"""Small rolling scoreboard. Only the main ranked workflow is a source of scores."""
import collections
import io
import json
import os
import re
import subprocess
import zipfile
from pathlib import Path

if __package__:
    from . import automatic, capacity, ranked, worker
else:
    import automatic
    import capacity
    import ranked
    import worker

API = f"repos/{worker.REPO}/actions"
WORKFLOW = API + "/workflows/ranked.yml"
EVENTS = ("push", "workflow_dispatch", "schedule")
LIMIT = 256 << 20  # 90 days of hourly 50-game draws including twenty public seat IDs per game


def source(run):
    return (run["head_repository"]["full_name"] == worker.REPO and run["head_branch"] == "main"
            and run["path"] == ".github/workflows/ranked.yml" and run["event"] in EVENTS)


def trusted(run):
    return source(run) and run["status"] == "completed" and run["conclusion"] in ("success", "failure", "timed_out")


def recent():
    page = 1
    while True:
        runs = worker.api(f"{WORKFLOW}/runs?branch=main&status=completed&per_page=100&page={page}")["workflow_runs"]
        yield from (r for r in runs if trusted(r))
        if len(runs) < 100:
            break
        page += 1


def artifacts(run):
    response = worker.api(f"{API}/runs/{int(run['id'])}/artifacts?per_page=100")
    return {a["name"]: a for a in response["artifacts"] if not a["expired"]}


def read(artifact, filename):
    if not 0 < artifact["size_in_bytes"] <= LIMIT:
        raise ValueError("Oversized decision artifact")
    data = subprocess.run(["gh", "api", f"{API}/artifacts/{int(artifact['id'])}/zip"],
                          check=True, capture_output=True, timeout=90).stdout
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        if archive.namelist() != [filename] or archive.getinfo(filename).file_size > LIMIT:
            raise ValueError("Unexpected scoreboard")
        return json.loads(archive.read(filename))


def score_rows(decision, files):
    for lane in range(decision["lanes"]):
        # A failed sibling cannot invalidate this lane. Both uploads follow a successful game step.
        if f"ranked-{lane}" not in files or f"scores-{lane}" not in files:
            continue
        assigned = ranked.assigned(decision, decision["engine"], decision["batch"], False, lane)
        scores = read(files[f"scores-{lane}"], "scores.json")
        for score in scores:
            name = score["id"]
            if name not in assigned or len(score["fitness"]) != 20:
                raise ValueError("Score from a different game")
            game = decision["games"][name]
            yield dict(id=name, seats=game["seats"], series=game["series"], stage=game["stage"],
                       planned=game["minutes"], wide=bool(game["arena"].get("wide")), arena=game["arena"]["name"],
                       engine=decision["revision"], ended=score["ended"], fitness=score["fitness"],
                       finished_at=score["finished_at"], no_pacts=not game["pacts"])


def previous():
    for run in recent():
        files = artifacts(run)
        if "decision" not in files:
            continue
        decision = read(files["decision"], "decision.json")
        return decision, list(score_rows(decision, files))
    return {}, []


def choose():
    last, results = previous()
    data = json.loads(Path("automatic.json").read_text()) if Path("automatic.json").exists() else None
    arenas = json.loads(Path("arenas.json").read_text())
    sha = os.environ["GITHUB_SHA"]
    if not data or not ranked.available(worker, data["engine"]):
        if not last or not ranked.available(worker, last["engine"]):
            raise RuntimeError("No matching image yet")
        data, arenas, sha = last["data"], last["arenas"], last["kit"]
    if not re.fullmatch("[0-9a-f]{40}", sha):
        raise ValueError("Invalid kit commit")
    excluded = set(data.get("rejected", []))
    rows = [g for g in automatic.combine(data["scores"], last.get("history", []), results) if g["id"] not in excluded]
    batch = f"{int(os.environ['GITHUB_RUN_ID']):016x}"
    decision = automatic.decide(data, rows, arenas, batch)
    lanes = min(automatic.LANES, len(decision["games"]), capacity.allowance()) if decision["games"] else 0
    published = {row["id"] for row in data["scores"]}
    decision.update(lanes=lanes, kit=sha, data=data, arenas=arenas, history=[g for g in rows if g["id"] not in published])
    Path("decision.json").write_text(json.dumps(decision, allow_nan=False, separators=(",", ":")))
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("kit=" + sha, "lanes=" + json.dumps(list(range(lanes))), "batch=" + batch, sep="\n", file=out)
    print(status(decision), "Runners:", lanes, "Games counted:", len(rows))
    print("Regions:", collections.Counter(automatic.pick.region(g["arena"]) for g in decision["games"].values()))


def status(decision):
    if decision["certain"]:
        text = "ranking certain"
    elif decision["games"]:
        text = f"{len(decision['games'])} games still to play before the next check"
    else:
        text = "waiting for eligible opponents or maps"
    when = decision["last"] or "no finished games yet"
    return f"Ranked games · {text} · last finish {when}"


if __name__ == "__main__":
    choose()
