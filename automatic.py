"""The same fitness, starts and posterior as the league. Only the choice of games changes."""
import collections
import hashlib
import random
from pathlib import Path

if __package__:
    from ... import pick
else:
    import pick

TOP, CONFIDENCE, CLOSE = 10, 0.90, 30
POINTS = 1000
BATCH, LANES = 50, 6


def code():
    """What draws the games, this file and the picker. The laptop rebuilds every draw with its own, so a kit is
    played only by the same."""
    return hashlib.sha256(Path(__file__).read_bytes() + Path(pick.__file__).read_bytes()).hexdigest()


def combine(*groups):
    """The published row wins over its artifact. A score needs a clean finish."""
    rows = {}
    for group in groups:
        for g in group:
            if (g.get("failed") or g.get("cancelled") or g.get("no_pacts") or g["stage"] not in pick.RANKED
                    or g.get("ended") not in ("won", "time_limit") or not g.get("finished_at")
                    or len(g["seats"]) != len(g["fitness"]) or not all(0 <= f <= 1 for f in g["fitness"])):
                continue
            rows.setdefault(g["id"], g)
    return list(rows.values())


def questions(estimate, draws, active, fresh):
    """Joint draws preserve uncertainty shared by two AIs from the same games."""
    names = estimate.names
    indices = sorted((estimate.at[n] for n in active), key=lambda i: (-estimate.mean[i], names[i]))
    best = indices[:TOP]
    inside = collections.Counter(i for d in draws for i in sorted(indices, key=d.__getitem__, reverse=True)[:TOP])
    pairs, rivals = [], []
    for pos, i in enumerate(best):
        for j in best[pos + 1:]:
            lead = POINTS * (estimate.mean[i] - estimate.mean[j])
            if lead >= CLOSE and sum(d[i] > d[j] for d in draws) < CONFIDENCE * len(draws):
                pairs.append([names[i], names[j]])
    for i in indices:
        right = inside[i] if i in best else len(draws) - inside[i]
        if right < CONFIDENCE * len(draws) or names[i] not in fresh:
            rivals.append(names[i])
    return pairs, rivals


def assess(data, rows):
    active = sorted(data["families"])
    current = [g for g in rows if g.get("engine") == data["revision"] and pick.civilised(g)]
    # Scale the old likelihood, including the shared start correction, before the
    # usual setting error and the prior are applied. Never alter a fitness score.
    names = sorted(set(active).union(*(g["seats"] for g in rows)) - {pick.STRANGER})
    # Our question is how the AIs rank in these twenty-realm games. The last
    # column measures lasting error when predicting *fifty* realms from them.
    # Do not impose that irreducible cross-size error on a tenth-place contest
    # played in the very setting being estimated. Keep the learned scale, luck,
    # and shared starts. This changes neither published fitness nor local ratings.
    settings = {k: (*v[:3], 0) if k.startswith("ffa20-") and not pick.saved(k) else v
                for k, v in data["settings"].items()}
    model = pick.Estimate(rows, names, settings=settings,
                          weight=lambda g: pick.weight(g) if g.get("engine") == data["revision"] else pick.OLD_WEIGHT)
    draws = model.draws()
    fresh = {n for g in current for n in g["seats"]}
    pairs, rivals = questions(model, draws, active, fresh)
    return model, draws, pairs, rivals


def decide(data, rows, arenas, batch):
    model, draws, pairs, rivals = assess(data, rows)
    families = data["families"]
    active = sorted(families)
    result = dict(batch=batch, engine=data["engine"], revision=data["revision"], games={}, pairs=pairs, rivals=rivals,
                  last=max((g["finished_at"] for g in rows), default=None), certain=not (pairs or rivals))
    if result["certain"] or len(active) < 2:
        return result
    chance = random.Random(batch)
    open_pairs = pairs + [[n] for n in rivals]
    chance.shuffle(open_pairs)
    pools = {k: [a for a in v if not a.get("save")] for k, v in arenas.items() if k in ("ffa20", "ffa20-wide")}
    regions = {a["name"]: pick.region(a) for pool in pools.values() for a in pool}
    counts = collections.Counter(regions.get(g.get("arena")) for g in rows)
    busy = set(data["busy"])
    games = result["games"]
    # Reassess after one series for a single question. Never promise that
    # future scores will settle a question in a fixed number of games.
    limit = min(BATCH, len(open_pairs) * pick.GAMES_PER_MAP["ffa20"])
    while len(games) < limit:
        available = sorted(set(regions.values()) - busy)
        if not available:
            break
        least = min(counts[r] for r in available)
        region = chance.choice([r for r in available if counts[r] == least])
        busy.add(region)
        choices = [k for k, pool in pools.items() if any(pick.region(a) == region for a in pool)]
        pool = chance.choice(sorted(choices))
        arena = pick.in_turn([a for a in pools[pool] if pick.region(a) == region], least // pick.GAMES_PER_MAP["ffa20"])
        minutes = 90 if pool == "ffa20-wide" else chance.choice([60, 90, 150])
        series, seed = f"lend-{batch}-{len(games)}", chance.randrange(1, 10**6)
        before = []
        for turn in range(min(limit - len(games), pick.GAMES_PER_MAP["ffa20"])):
            focus = open_pairs[len(games) % len(open_pairs)]
            seats = pick.seats(model, active, draws, chance, always=["reference"], first=focus,
                               family=lambda n: families[n][0])
            seats = pick.seated(seats, before, chance)
            before.append(seats)
            name = f"{series}-{turn:02}"
            games[name] = dict(id=name, series=series, turn=turn, stage="ffa20", seats=seats, seed=seed, round=data["round"],
                               purpose="league", arena=arena, minutes=minutes, record=True, public=True, final=False,
                               pacts=data["pacts"], families={n: families[n] for n in seats})
    return result
