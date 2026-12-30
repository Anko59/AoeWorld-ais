"""Measure shared Actions capacity immediately before a ranked dispatch."""
import os

if __package__:
    from . import worker
else:
    import worker


def allowance():
    busy = 0
    for repo in ("Anko59/AoeWorld", worker.REPO):
        api = f"repos/{repo}/actions/runs"
        for state in ("queued", "waiting", "pending", "requested", "in_progress"):
            runs = worker.api(f"{api}?status={state}&per_page=100")
            if runs["total_count"] != len(runs["workflow_runs"]):
                return 0
            if state != "in_progress" and runs["total_count"]:
                return 0
            for run in runs["workflow_runs"]:
                if repo == worker.REPO and str(run["id"]) == os.environ.get("GITHUB_RUN_ID"):
                    continue  # this decision job releases its machine before the games start
                jobs = worker.api(f"{api}/{int(run['id'])}/jobs?per_page=100")
                if not jobs["total_count"] or jobs["total_count"] != len(jobs["jobs"]):
                    return 0
                for job in jobs["jobs"]:
                    if job["status"] == "completed":
                        continue
                    if job["status"] != "in_progress" or not job.get("runner_name"):
                        return 0
                    busy += 1
    free = 20 - busy
    return 6 if free >= 16 else max(0, min(4, free - 10))
