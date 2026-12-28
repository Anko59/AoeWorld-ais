"""How AIs did from the very same starts, and against the old AI, and what their thinking costs. The strength itself is `pick.Estimate`."""

import math

from . import pick


def counted(games):
    """The games as they count. Where relatives were allied with each other, as they could be until 26 December, those AIs (`pacts`
    of its row) are strangers: a family that wins together says nothing of what one is worth. The others still compare.
    A game without any pact (`no_pacts`) counts for its final only: in the others friendship is a strength."""
    masked = lambda game: [pick.STRANGER if name in game["pacts"] else name for name in game["seats"]]
    return [{**game, "seats": masked(game)} if game.get("pacts") else game for game in games if not game.get("no_pacts")]


def starts(games):
    """How each AI does from each start, next to the others that had the very same one.

    The games of one series have the same map and the same seed, and the AIs move round the seats, so a
    seat of a series is one start that several AIs played. A score is its
    fitness (`games.fitness`, 0 to 1). `lead` is that score less the mean of the other AIs from the same start."""
    table = {}
    for game in games:
        if not game.get("series"):
            continue
        for index, name in enumerate(game["seats"]):
            if name == pick.STRANGER:
                continue
            score = game["fitness"][index]
            table.setdefault((game["series"], game["arena"], index), {}).setdefault(name, []).append(score)
    found = {}
    for (_, arena, _), by_name in table.items():
        means = {name: sum(scores) / len(scores) for name, scores in by_name.items()}
        for name, score in means.items():
            rest = [s for other, s in means.items() if other != name]
            if rest:
                found.setdefault(name, []).append((score, score - sum(rest) / len(rest), arena))
    out = {}
    for name, rows in found.items():
        rows.sort()
        leads = sorted(row[1] for row in rows)
        out[name] = {
            "starts": len(rows),
            "best": {"score": round(rows[-1][0], 3), "map": rows[-1][2]},
            "typical": round(rows[len(rows) // 2][0], 3),
            "worst": {"score": round(rows[0][0], 3), "map": rows[0][2]},
            "lead": round(sum(leads) / len(leads), 3),
        }
    return out


# How many standard errors a 95 % range is wide to each side, by the number of maps less one.
WIDE = [12.71, 4.30, 3.18, 2.78, 2.57, 2.45, 2.36, 2.31, 2.26, 2.23, 2.20, 2.18, 2.16, 2.14, 2.13]


def versus(games, anchor="reference", bad=False):
    """Each AI against `anchor` from the very same starts: {id: lead, own, anchor, range, starts, maps}.

    A start is a seat of a series, as in `starts`. `lead` is the mean over series of the difference in fitness. Starts of one map hang together, so the 95 % range counts maps, not starts.
    `bad` keeps the third of each series' starts where the *other* AIs did worst: picking them by the
    two that are compared would make one of them look better than it is."""
    series = {}
    for game in games:
        if game.get("series"):
            for index, name in enumerate(game["seats"]):
                if name == pick.STRANGER:
                    continue
                seats = series.setdefault(game["series"], {}).setdefault(index, {})
                seats.setdefault(name, []).append(game["fitness"][index])
    mean, out = lambda values: sum(values) / len(values), {}
    for name in sorted({n for seats in series.values() for by in seats.values() for n in by} - {anchor}):
        rows = []
        for seats in series.values():
            both = [{n: mean(s) for n, s in by.items()} for by in seats.values() if name in by and anchor in by]
            if bad:
                others = [(mean([s for n, s in by.items() if n not in (name, anchor)]), i) for i, by in enumerate(both) if len(by) > 2]
                both = [both[i] for _, i in sorted(others)[: math.ceil(len(others) / 3)]]
            if both:
                rows.append((mean([by[name] for by in both]), mean([by[anchor] for by in both]), len(both)))
        if not rows:
            continue
        leads, count = [a - b for a, b, _ in rows], len(rows)
        wide = None
        if count > 2:
            spread = math.sqrt(sum((lead - mean(leads)) ** 2 for lead in leads) / (count - 1) / count)
            wide = (WIDE[count - 2] if count - 2 < len(WIDE) else 2.0) * spread
        out[name] = {
            "lead": mean(leads), "own": mean([a for a, _, _ in rows]), "anchor": mean([b for _, b, _ in rows]),
            "range": (mean(leads) - wide, mean(leads) + wide) if wide is not None else (None, None),
            "starts": sum(n for _, _, n in rows), "maps": len(rows),
        }
    return out


# Thinking time never adds to strength, but it counts: each level has its own best AI. The levels are microseconds a decision
# at two decisions a second. A game of 200 realms, one of them a player, must keep its ten ticks a second with one AI in all the
# other seats: 199 light ones think with a quarter of one processor thread, middle ones with half, and the rest belongs to the
# game. Heavy ones are for games with few of them; over HEAVY a duel already ends an AI.
REALMS = 199
LEVELS = {"light": 600, "middle": 1_200, "heavy": 25_000}
HEAVY = LEVELS["heavy"]
LIGHTER = 2 / 3  # of the time: so much less is a reason to keep a copy that is as strong


def thinking(card, large, small):
    """Writes on the card what its decisions cost: the middle one of its large games, and of its duels only before the first
    large one. A duel says too much: there the winner soon has half of a map."""
    local = [(game, seat) for game, seat in large if not game.get("remote")]
    costs = sorted(game["cpu_us"][seat] for game, seat in local or small if not game.get("remote"))
    if not costs:
        return
    cost, hz = costs[len(costs) // 2], card.get("decision_hz", 2.0)
    # Beside its server load, measured by hand.
    card["cost"] = {**card.get("cost", {}), "cpu_us_per_decision": cost, "thread_of_199": round(REALMS * hz * cost / 1e6, 3)}
    card["weight"] = next((level for level, most in LEVELS.items() if cost * hz / 2 <= most), "heavy")


def share(card):
    """The part of one processor thread that 199 realms of this AI think with."""
    return card.get("cost", {}).get("thread_of_199", 0)


def judged(cards, estimate, draws):
    """({id: its chances to be among the best five and the best of those that think no more than it}, [the ids of those]
    for each level that has an AI). So a heavy AI ends no lighter one, and must itself be stronger than they are."""
    odds, pools, pool = {}, [], []
    for level in LEVELS:
        if own := [c["id"] for c in cards if c.get("weight", "light") == level]:
            pools.append(pool := [*pool, *own])
            found = pick.chances(estimate, pool, draws)
            odds |= {name: found[name] for name in own}
    return odds, pools


def best(league):
    """{level: the strongest AI of it}; a level that has none is left out."""
    by = {}
    for name in league.living():
        by.setdefault(league.cards[name].get("weight", "light"), []).append(name)
    return {level: max(by[level], key=lambda name: league.rated(name)[0]) for level in LEVELS if level in by}


def lighter(card, other):
    """Whether it thinks clearly less than the other, both measured."""
    return 0 < share(card) <= LIGHTER * share(other)


def copied(original, card):
    """Why a near-copy goes."""
    return f"plays like {original['name']}{', which thinks less,' * lighter(original, card)} and is not clearly better"
