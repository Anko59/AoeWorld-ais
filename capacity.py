"""Measure shared Actions capacity immediately before a ranked dispatch."""
import os

if __package__:
    from . import worker
else:
    import worker


def free_runners():
    busy = 0
    home = "Anko59/AoeWorld"
    for repo in (home, worker.REPO):
        api = f"repos/{repo}/actions/runs"
        # Pending and waiting runs are held by concurrency or approval, not runners.
        for state in ("queued", "in_progress"):
            runs = worker.api(f"{api}?status={state}&per_page=100")
            if runs["total_count"] != len(runs["workflow_runs"]):
                return 0
            for run in runs["workflow_runs"]:
                if repo == home and str(run["id"]) == os.environ.get("GITHUB_RUN_ID"):
                    continue  # this decision job releases its machine before the games start
                jobs = worker.api(f"{api}/{int(run['id'])}/jobs?per_page=100")
                if jobs["total_count"] != len(jobs["jobs"]):
                    return 0
                busy += sum(job["status"] in ("queued", "in_progress") for job in jobs["jobs"])
    return 20 - busy


def allowance():
    """The Captains trial keeps ten runners available for CI."""
    return lanes(free_runners())


def lanes(free):
    return 6 if free >= 16 else max(0, min(4, free - 10))


def ranked_allowance():
    free = free_runners()
    if free < 2:
        return 0
    # Keep a pair playing during busy CI. Extra lanes still leave ten for CI.
    return max(2, lanes(free))
