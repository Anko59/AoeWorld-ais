"""CPU observations for the ratings page and authors. Nothing here enters selection."""

from collections import Counter, defaultdict
from math import isfinite

from .. import store


def number(value):
    return type(value) in (float, int) and 0 <= value < 1e20 and isfinite(value)


def calibration():
    data = store.read(store.ROOT / "play-cost.json")
    if not isinstance(data, dict) or data.get("round") != store.control()["round"]:
        return None
    rates = data.get("us")
    if (not isinstance(rates, list) or len(rates) != 5
            or not all(number(rate) for rate in rates)
            or not isinstance(data.get("archive"), dict) or not isinstance(data.get("buildings"), list)
            or not all(isinstance(kind, str) for kind in data["buildings"])):
        return None
    if any(not isinstance(data.get(table, {}), dict) for table in ("march", "study")):
        return None
    return data


def sample(spec, line):
    """Trapezoids over the recorded census. Keep the two seat clocks apart."""
    if spec.get("stage") != "ffa20" or spec.get("purpose", "league") != "league" or spec["arena"].get("save"):
        return {}
    model = calibration()
    series = line["result"]["series"]
    if not model or model["round"] != spec["round"] or len(series) < 2:
        return {}
    sites = set(model["buildings"])
    rows = []
    for i, seat in enumerate(line["programs"]["seats"]):
        units = villagers = buildings = 0
        for j, frame in enumerate(series):
            span = (series[min(j + 1, len(series) - 1)]["tick"] - series[max(0, j - 1)]["tick"]) / 2
            census = frame["seats"][i]["census"]
            houses = sum(n for kind, n in census.items() if kind in sites)
            buildings += houses * span
            units += (sum(census.values()) - houses) * span
            villagers += census.get("Villager", 0) * span
        rows.append(dict(ticks=series[-1]["tick"] - series[0]["tick"], units=units, villagers=villagers,
                         buildings=buildings, orders=seat["orders"], decisions=seat["decisions"], thinking=seat["cpu_micros"]))
    return {"play_sample": rows}


FIELDS = {"ticks", "units", "villagers", "buildings", "orders", "decisions", "thinking"}


def valid(row):
    return (isinstance(row, dict) and row.keys() == FIELDS and all(map(number, row.values()))
            and row["ticks"] > 0 and row["villagers"] <= row["units"])


def report(league):
    """Use one sample per seat. Samples in the round archive carry their own game IDs."""
    model = calibration()
    if not model:
        return {}
    totals, played = defaultdict(Counter), defaultdict(set)
    seen = set()
    for game in league.games:
        if (game.get("round") != model["round"] or game.get("purpose") != "league"
                or game["stage"] != "ffa20" or game.get("from_minute") or game.get("failed")):
            continue
        rows = game.get("play_sample") or model["archive"].get(game["id"], [])
        if (not isinstance(rows, list) or len(rows) != len(game["seats"])
                or game["id"] in seen or not all(map(valid, rows))):
            continue
        seen.add(game["id"])
        for name, row in zip(game["seats"], rows):
            totals[name].update(row)
            totals[name]["seats"] += 1
            played[name].add(game["id"])
    observed = model.get("march", {}).keys() | model.get("study", {}).keys()
    by_name = {
        name: {"march": model.get("march", {}).get(name), "study": model.get("study", {}).get(name)}
        for name in observed
    }
    for name, counts in totals.items():
        ticks, units, think = counts["ticks"], counts["units"], counts["thinking"]
        if not ticks:
            continue
        factors = [ticks, counts["villagers"], units - counts["villagers"], counts["buildings"], counts["orders"]]
        server = sum(x * y for x, y in zip(factors, model["us"], strict=True))
        by_name[name] = {
            "games": len(played[name]), "seats": counts["seats"], "units": round(units / ticks, 2),
            "thinking_us_per_decision": round(think / counts["decisions"], 2) if counts["decisions"] else None,
            "think_us_tick": round(think / ticks, 2), "server_us_tick_est": round(server / ticks, 2),
            "server_us_unit_tick_est": round(server / units, 3) if units else None,
            "total_us_tick_est": round((think + server) / ticks, 2), "orders": counts["orders"],
            "orders_decision": round(counts["orders"] / counts["decisions"], 3) if counts["decisions"] else None,
            "march": model.get("march", {}).get(name), "study": model.get("study", {}).get(name),
        }
    return by_name


def figures(cost):
    if not cost or not cost.get("games"):
        return " | ".join(["—"] * 7)
    per_unit = cost["server_us_unit_tick_est"]
    decision = cost["thinking_us_per_decision"]
    return (f"{decision if decision is not None else '—'} | {cost['games']} | {cost['units']} | {cost['think_us_tick']} | {cost['server_us_tick_est']} | "
            f"{per_unit if per_unit is not None else '—'} | {cost['total_us_tick_est']}")
