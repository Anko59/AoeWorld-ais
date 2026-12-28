"""Public series use the league's allocator but never private finals or saved realms."""
import random
import secrets

from ... import games, pick, store


def identity():
    path = store.ROOT / "kit" / "engine.txt"
    return [path.read_text().split()[0], store.read(store.ENGINE / "engine.json", {}).get("commit"), store.control()["round"]]


def upcoming(league):
    if not store.read(store.ROOT / "guests.json") or len(league.living()) < 2:
        return {}
    engine, revision, number = identity()
    if not revision or store.read(store.ROOT / "kit" / "matched.json") != [engine, revision]:
        return {}  # never grade a different engine or a kit from before lending
    league.weigh()
    gains = pick.gains(league.estimate, league.living(), league.draws, random.Random(len(league.games)), league.family)
    able = [kind for kind in gains if pick.form(kind) != "save" and league.arenas.get(pick.pool(kind))]
    if not able:
        return {}
    batch = secrets.token_hex(8)
    chance = random.Random(batch)
    rows = {}
    index = store.read(store.ROOT / "jobs.json", {}).get("series", 0)
    while len(rows) < 50:
        kind = pick.next_setting(gains, league.basis, able, chance, index)
        stage = kind.split("-")[0]
        arena = pick.in_turn(league.arenas[pick.pool(kind)], index)
        series = f"lend-{batch}-{index}"
        seed = chance.randrange(1, 10**6)
        before = []
        for turn in range(min(50 - len(rows), pick.GAMES_PER_MAP[stage])):
            names = pick.seats(league.estimate, league.living(), league.draws, chance, games.STAGES[stage]["seats"],
                               ["reference"], league.pools, league.family)
            seats = pick.seated(names, before, chance)
            before.append(seats)
            name = f"{series}-{turn:02}"
            rows[name] = dict(id=name, series=series, turn=turn, stage=stage, seats=seats, seed=seed, round=number,
                              purpose="league", arena=arena, minutes=pick.length(kind), record=True, public=True, final=False,
                              pacts=bool(store.control()["pacts"]), families={n: games.ancestors(league.cards, n) for n in seats})
        index += 1
    return dict(batch=batch, engine=engine, games=rows)


def publish(folder, plan, excluded):
    ready = {name: spec for name, spec in plan.get("games", {}).items() if not excluded.intersection(spec["seats"])}
    store.write(folder / "upcoming.json", {**plan, "games": ready})


def remember(folder):
    plan = store.read(folder / "upcoming.json")
    if plan["games"] and plan["engine"] == identity()[0]:
        store.write(store.ROOT / "lending" / (plan["batch"] + ".json"), dict(plan, identity=identity()))
