"""Small rolling scoreboard. Only the main ranked workflow is a source of scores."""
import collections
import io
import json
import os
import re
import subprocess
import time
import zipfile
from pathlib import Path

if __package__:
    from . import automatic, capacity, ranked, worker
else:
    import automatic
    import capacity
    import ranked
    import worker

# The games are played by the workflow of the game's own repository on `dev`: only it has the private file.
# The kit and its image come from the public repository of the AIs.
HOME, BRANCH, PATH = "Anko59/AoeWorld", "dev", ".github/workflows/ranked-games.yml"
API = f"repos/{HOME}/actions"
WORKFLOW = API + "/workflows/ranked-games.yml"
EVENTS = ("workflow_dispatch", "schedule")
EMPTY = 1024  # bytes: an artifact smaller than this holds no draw
LIMIT = 256 << 20  # 90 days of hourly 50-game draws including twenty public seat IDs per game


def source(run):
    return (run["head_repository"]["full_name"] == HOME and run["head_branch"] == BRANCH
            and run["path"] == PATH and run["event"] in EVENTS)


def trusted(run):
    return source(run) and run["status"] == "completed" and run["conclusion"] in ("success", "failure", "timed_out")


def collecting(run):
    return trusted(run) or (run["status"] == "in_progress" and source(run))


def recent():
    active = worker.api(f"{WORKFLOW}/runs?branch={BRANCH}&status=in_progress")
    if active:
        yield from (r for r in active["workflow_runs"] if collecting(r))
    page = 1
    while True:
        found = worker.api(f"{WORKFLOW}/runs?branch={BRANCH}&status=completed&per_page=100&page={page}")
        runs = found["workflow_runs"] if found else []  # before the workflow is on `dev`
        yield from (r for r in runs if trusted(r))
        if len(runs) < 100:
            break
        page += 1


def listing(run):
    url = f"{API}/runs/{int(run['id'])}/artifacts"
    page = 1
    while True:
        response = worker.api(f"{url}?per_page=100&page={page}")
        rows = response["artifacts"]
        yield from (a for a in rows if not a["expired"])
        if len(rows) < 100:
            return
        page += 1


def artifacts(run):
    return {a["name"]: a for a in listing(run)}


def prefix(wave):
    # The first decision remains the index by which the next run finds this one.
    return "" if wave == 1 else f"w{wave:02}-"


def batch_id(number, wave):
    # Game IDs have exactly sixteen hex digits. Reserve the high byte for the wave.
    if not 0 < number < 1 << 56 or not 1 <= wave <= 255:
        raise ValueError("Invalid run or wave")
    return f"{wave - 1:02x}{number:014x}"


def waves(files):
    found = [1] if "decision" in files else []
    for name in files:
        match = re.fullmatch(r"w([0-9]{2})-decision", name)
        if match and int(match[1]) > 1:
            found.append(int(match[1]))
    return sorted(found)


def wave_files(files, wave):
    start = prefix(wave)
    return {name[len(start):]: file for name, file in files.items()
            if name.startswith(start) and not re.match(r"w[0-9]{2}-", name[len(start):])}


def scoreboard(files, wave):
    group = wave_files(files, wave)
    decision = read(group["decision"], "decision.json")
    return decision, list(score_rows(decision, group)) if "lanes" in decision else []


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
            if name not in assigned or len(score["fitness"]) != 20 or len(score["civilisations"]) != 20 or not all(score["civilisations"]):
                raise ValueError("Score from a different game")
            game = decision["games"][name]
            yield dict(id=name, seats=game["seats"], series=game["series"], stage=game["stage"],
                       planned=game["minutes"], wide=bool(game["arena"].get("wide")), arena=game["arena"]["name"],
                       engine=decision["revision"], ended=score["ended"], fitness=score["fitness"],
                       finished_at=score["finished_at"], no_pacts=not game["pacts"], civilisations=score["civilisations"])


def previous():
    page = 1
    while True:
        rows = worker.api(f"{API}/artifacts?name=decision&per_page=100&page={page}")["artifacts"]  # newest first
        for row in rows:
            # An idle run's decision is empty, a few bytes: told from a draw without another request.
            if row["expired"] or row["size_in_bytes"] < EMPTY or row["workflow_run"]["head_branch"] != BRANCH:
                continue
            run = worker.api(f"{API}/runs/{int(row['workflow_run']['id'])}")
            if not trusted(run):
                continue
            files = artifacts(run)
            for wave in reversed(waves(files)):
                decision, results = scoreboard(files, wave)
                if "lanes" in decision:
                    return decision, results
        if len(rows) < 100:
            return {}, []
        page += 1


def idle(why, wave):
    Path("decision.json").write_text("{}")
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("kit=", "lanes=[]", "batch=", "prefix=" + prefix(wave), "again=false", sep="\n", file=out)
    print(why)


def runners(deadline):
    # Leave room for another decision job if the queue lasts longer than five hours.
    until = min(deadline, time.time() + 5 * 3600)
    waited = False
    while time.time() < until:
        if free := capacity.ranked_allowance():
            if waited:
                head = worker.api(f"repos/{worker.REPO}/git/ref/heads/main")
                if head["object"]["sha"] != os.environ["KIT_SHA"]:
                    print("New kit during the wait. Draw again before playing.")
                    return 0
            return free
        waited = True
        print("No free runners, checking again in five minutes.", flush=True)
        time.sleep(300)
    return 0


def choose(wave=1):
    started = time.time()
    data = json.loads(Path("automatic.json").read_text()) if Path("automatic.json").exists() else None
    repository = os.environ.get("GITHUB_REPOSITORY", HOME)
    if repository != HOME:
        return idle(f"These games play the civilisations: {HOME} plays them.", wave)
    if not (data and data.get("catalogue")):
        return idle("The kit does not yet play the civilisations.", wave)
    if wave == 1:
        last, results = previous()
    else:
        last, results = scoreboard(artifacts(dict(id=os.environ["GITHUB_RUN_ID"])), wave - 1)
        started = last["started"]
        if last["lanes"] and not results:
            raise RuntimeError("No lane returned a score. Stop before dispatching more games.")
    # Leave time for the last games and uploads inside roughly twenty hours.
    deadline = started + 19 * 3600
    if time.time() >= deadline:
        return idle("Time for the next run.", wave)
    arenas = json.loads(Path("arenas.json").read_text())
    # The kit's commit: in the public repository its own, else the one that was checked out.
    sha = os.environ.get("KIT_SHA") or os.environ["GITHUB_SHA"]
    if not data or not ranked.available(worker, data["engine"]):
        if not last or not ranked.available(worker, last["engine"]):
            raise RuntimeError("No matching image yet")
        data, arenas, sha = last["data"], last["arenas"], last["kit"]
    if data.get("catalogue") != ranked.pinned():
        return idle("The kit's civilisations are not the ones pinned here: the league has to publish.", wave)
    if not re.fullmatch("[0-9a-f]{40}", sha):
        raise ValueError("Invalid kit commit")
    excluded = set(data.get("rejected", []))
    rows = [g for g in automatic.combine(data["scores"], last.get("history", []), results) if g["id"] not in excluded]
    batch = batch_id(int(os.environ["GITHUB_RUN_ID"]), wave)
    decision = automatic.decide(data, rows, arenas, batch)
    lanes = min(automatic.LANES, len(decision["games"]), runners(deadline)) if decision["games"] else 0
    published = {row["id"] for row in data["scores"]}
    decision.update(started=started, lanes=lanes, kit=sha, data=data, arenas=arenas, history=[g for g in rows if g["id"] not in published])
    Path("decision.json").write_text(json.dumps(decision, allow_nan=False, separators=(",", ":")))
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print("kit=" + sha, "lanes=" + json.dumps(list(range(lanes))), "batch=" + batch, sep="\n", file=out)
        print("prefix=" + prefix(wave), file=out)
        print("again=" + str(bool(decision["games"]) and time.time() < deadline).lower(), file=out)
        if lanes:
            matrix = [dict(lane=i, kit=sha, batch=batch, prefix=prefix(wave)) for i in range(lanes)]
            print("matrix=" + json.dumps(dict(include=matrix)), file=out)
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
    job = re.fullmatch(r"draw([0-9]{2})", os.environ.get("GITHUB_JOB", ""))
    choose(int(job[1]) if job else 1)
