"""A fork returns data for a game already chosen here. No score until its batch passes."""
import base64
import gzip
import json
from types import SimpleNamespace

import pytest
from league import games, pick, store
from league.guest.lending import intake, plan, worker


@pytest.fixture
def home(monkeypatch, tmp_path):
    monkeypatch.setattr(store, "ROOT", tmp_path)
    monkeypatch.setattr(store, "GAMES", tmp_path / "games")
    monkeypatch.setattr(store, "ENGINE", tmp_path / "engine")
    store.GAMES.mkdir()
    store.write(tmp_path / "guests.json", ["Guest"])
    (tmp_path / "kit").mkdir()
    (tmp_path / "kit/engine.txt").write_text("0123456789abcdef")
    store.write(store.ENGINE / "engine.json", {"commit": "abc"})
    store.write(tmp_path / "kit/matched.json", plan.identity()[:2])
    return tmp_path


def test_public_series_use_league_picker_without_finals_or_saves(home, monkeypatch):
    cards = {"reference": {"author": {}}, "one": {"author": {}}}
    league = SimpleNamespace(weigh=lambda: None, living=lambda: list(cards), cards=cards, basis={}, estimate=None,
                             games=[], draws=[], family=str, pools=[], arenas={"ffa20": [{"name": "public"}], "final": [{}]})
    monkeypatch.setattr(pick, "gains", lambda *args: {"ffa20-90": 1, "ffa20-60-save": 10})
    monkeypatch.setattr(pick, "seats", lambda *args: list(cards) * 10)
    public = plan.upcoming(league)
    assert len(public["games"]) == 50
    assert all(s["arena"]["name"] == "public" and s["minutes"] == 90 and s["record"] for s in public["games"].values())
    plan.publish(home, public, {"one"})
    assert not store.read(home / "upcoming.json")["games"]


def bundle(save="123-start"):
    def encoded(data):
        return base64.b64encode(data).decode()

    files = {"orders.jsonl": encoded(json.dumps({"header": {"save": save}}).encode()),
             save + ".json": encoded(json.dumps({"id": save}).encode()), save + ".save": encoded(b"snapshot")}
    seat = dict(player=0, orders=1, decisions=2, cpu_micros=3)
    programs = dict(seats=[seat], waste=[[0, 0, 0]], civilisations=[None])
    line = dict(programs=programs, seats=1, result=dict(ended_at_tick=60, series=[dict(seats=[{}])]))
    return gzip.compress(json.dumps([line, files]).encode())


def test_no_branch_path_is_extracted(home):
    with pytest.raises(ValueError, match="unexpected recording"):
        intake.unpack(bundle("../123-start"), {})
    assert not (home / "123-start.save").exists()


def test_only_allowlisted_fork_and_locally_issued_blobs_are_read(home, monkeypatch):
    public = dict(batch="issued", engine=plan.identity()[0], games={"expected": dict(id="expected", seats=["ai"], minutes=1)})
    plan.publish(home, public, set())
    plan.remember(home)
    asked = []

    def api(path):
        asked.append(path)
        if path.endswith("AoeWorld-ais"):
            return dict(owner=dict(login="Guest"), parent=dict(full_name=worker.REPO))
        if "/trees/" in path:
            return dict(tree=[dict(path=name, mode="100644", sha=name, size=1) for name in ("extra", "expected")])
        return dict(content=base64.b64encode(bundle()).decode())

    monkeypatch.setattr(worker, "api", api)
    monkeypatch.setattr(games, "summary", lambda spec, *_: dict(id=spec["id"]))
    login, _, returned = intake.fetch(set())
    assert login == "Guest" and list(returned) == ["expected"]
    assert asked == ["repos/Guest/AoeWorld-ais" + suffix for suffix in ("", "/git/trees/lend-issued", "/git/blobs/expected")]
    asked.clear()
    assert intake.fetch({"expected"}) is None and not asked
    store.write(home / "guests.json", [])
    assert intake.fetch(set()) is None and not asked


@pytest.mark.parametrize("match", [True, False])
def test_one_random_replay_and_all_own_games_gate_the_whole_batch(home, monkeypatch, match):
    monkeypatch.setattr(games, "summary", lambda spec, *_: dict(id=spec["id"]))
    monkeypatch.setattr(intake.random.SystemRandom, "choice", lambda self, names: "0")
    cards = {"guest": {"author": {"by": "guest"}}, "other": {"author": {}}}
    returned = {str(i): (dict(id=str(i), seats=["guest" if i == 9 else "other"], minutes=1), bundle(), dict(id=str(i))) for i in range(10)}
    batch = intake.Batch("Guest", plan.identity(), returned, cards)
    assert batch.checks == {"0", "9"}
    accepted = []
    service = SimpleNamespace(league=SimpleNamespace(games=[], add=accepted.append), checking=batch, note=lambda text: None)
    line = intake.unpack(bundle(), returned["0"][0])[0]
    monkeypatch.setattr(games, "stored", lambda name: line if name == "0" or match else {"result": {}})
    for name in ("0", "9"):
        assert not accepted
        batch.finish(service, SimpleNamespace(spec=returned[name][0]), dict(id=name, failed=[]))
    assert service.checking is None
    if match:
        assert len(accepted) == 10 and (home / "recordings/abc/1/orders.jsonl").exists()
        assert intake.allowed() == ["Guest"]
    else:
        assert not accepted and not intake.allowed() and not list(store.GAMES.iterdir())


def test_no_guest_program_without_landlock(monkeypatch):
    from league.guest import serve

    monkeypatch.setattr(serve, "prepare", lambda: None)
    monkeypatch.setattr(serve, "confined", refuse)
    monkeypatch.setattr(worker, "queue", lambda: pytest.fail("read game before confinement"))
    with pytest.raises(SystemExit, match="Landlock"):
        worker.inside("x")


def refuse():
    raise SystemExit("Landlock unavailable")


def test_stopped_worker_never_starts_another_container(tmp_path, monkeypatch):
    import threading

    stopped = threading.Event()
    stopped.set()
    monkeypatch.setattr(worker.subprocess, "Popen", lambda *a: pytest.fail("started after stop"))
    assert worker.play((tmp_path, "slot"), "game", "engine", stopped, float("inf")) is None


def test_fork_branch_preserves_the_previous_tree_and_never_forces(monkeypatch):
    sent = []

    def api(path, body=None, method="POST"):
        if path == "user":
            return dict(login="Guest", id=42)
        if path.endswith("ref/heads/lend-a"):
            return dict(object=dict(sha="commit"))
        if path.endswith("trees/commit"):
            return dict(sha="tree", tree=[dict(path="first")])
        sent.append((path, body, method))
        return dict(sha="new", object=dict(sha="new"))

    monkeypatch.setattr(worker, "api", api)
    branch = worker.Branch("a")
    assert branch.done == {"first"}
    branch.send("second", b"report")
    assert sent[1][1]["base_tree"] == "tree" and sent[2][1]["parents"] == ["commit"]
    assert sent[-1] == ("repos/Guest/AoeWorld-ais/git/refs/heads/lend-a", dict(sha="new", force=False), "PATCH")


def test_lent_games_cannot_recalibrate_local_costs():
    from league import rating

    card = {}
    local, remote = {"cpu_us": [150]}, {"cpu_us": [9000], "remote": True}
    rating.thinking(card, [(remote, 0)], [(remote, 0), (local, 0)])
    assert card["weight"] == "light"
    rows = [dict(stage="ffa20", planned=90, seats=[], remote=True, wall_seconds=0)] * 10
    assert pick.learned(rows)[0]["ffa20-90"] == pick.SETTINGS["ffa20-90"]


@pytest.mark.parametrize("failure", ["game", "upload"])
def test_one_failed_game_does_not_cancel_other_slots_or_the_queue(tmp_path, monkeypatch, failure):
    import threading

    batch = "0123456789abcdef"
    names = [f"lend-{batch}-0-0{i}" for i in range(3)]
    monkeypatch.chdir(tmp_path)
    (tmp_path / "engine.txt").write_text(batch)
    monkeypatch.setattr(worker, "queue", lambda: dict(engine=batch, batch=batch, games={n: dict(id=n) for n in names}))
    monkeypatch.setattr(worker.sys, "argv", ["worker", "--cores", "2", "--hours", "1"])
    monkeypatch.setattr(worker.signal, "signal", lambda *_: None)
    monkeypatch.setattr(worker.random, "shuffle", lambda todo: todo.sort(reverse=True))
    sent, last = [], threading.Event()
    def send(name, data):
        if name == names[0]:
            raise RuntimeError("upload failed")
        sent.append(name)

    monkeypatch.setattr(worker, "Branch", lambda _: SimpleNamespace(done=set(), send=send))

    def play(slot, name, engine, stop, deadline):
        if name == names[0]:
            if failure == "game":
                raise RuntimeError("AI forfeited")
            return b"game"
        if name == names[2]:
            last.set()
        assert last.wait(5) and not stop.is_set()
        return b"game"

    monkeypatch.setattr(worker, "play", play)
    worker.main()
    assert sorted(sent) == names[1:]


def test_broken_local_replay_is_not_requested_again(home, monkeypatch):
    name = "lend-issued-0-00"
    plan.publish(home, dict(batch="issued", engine=plan.identity()[0], games={name: dict(id=name, seats=["ai"])}), set())
    plan.remember(home)
    batch = intake.Batch("Guest", plan.identity(), {name: (dict(seats=["ai"]), None, None)}, {})
    service = SimpleNamespace(checking=batch, note=lambda _: None)
    batch.finish(service, SimpleNamespace(spec=dict(id=name)), None)
    monkeypatch.setattr(worker, "api", lambda *_: pytest.fail("fetched a broken game again"))
    assert service.checking is None and intake.allowed() == ["Guest"] and intake.fetch(set()) is None
