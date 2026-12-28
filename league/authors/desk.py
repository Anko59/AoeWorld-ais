"""What the league tells an author about its games."""

from .. import games


def losses(league, name, most=4):
    """The stories of the last games an AI lost."""
    mine = [g for g in league.games if name in g["seats"]]
    lost = [g for g in mine if g["places"][g["seats"].index(name)] > 1][-most:]
    return "\n\n".join(
        f"Game {g['id']}, {g['stage']} on {g['arena']}, realm {games.realm(g, g['seats'].index(name))}, place {g['places'][g['seats'].index(name)]} of {len(g['seats'])}, "
        f"against {', '.join(sorted({n for n in g['seats'] if n != name}))}\n"
        + games.story(g["id"], g["seats"].index(name)) for g in lost)


def verdict(row, me, seconds, heavy):
    """The first lines of a check: what would end this AI before it is judged."""
    seat = row["seats"].index(me) if row else 0
    wrong = []
    if not row or any(f["seat"] == seat for f in row["failed"]):
        wrong.append("it fails in a real game")
    elif not row["orders"][seat]:
        wrong.append("it gives no orders at all")
    elif row["cpu_us"][seat] > heavy:
        wrong.append(f"it computes {row['cpu_us'][seat] / 1000:.0f} ms per decision, over {heavy / 1000:.0f} is out")
    said = f"NOT READY: {'; '.join(wrong)}." if wrong else "READY: it compiles, answers in time and survives a real game."
    return f"{said} (checked in {seconds:.0f} seconds after compiling)\n\n"


def tell(game, row, me, mutator):
    said = "\n".join(game.errors(20000).splitlines()[-60:])
    if not row:
        why = f"was stopped, because it took over {game.limit // 60} minutes of real time" if game.late else "broke"
        return f"The game {why}:\n{said}"
    seat = row["seats"].index(me)
    failed = [f"minute {f['minute']}: {f['reason']}" for f in row["failed"] if f["seat"] == seat]
    lines = [
        f"Place {1 + sum(f > row['fitness'][seat] for f in row['fitness'])} of {len(row['seats'])} by fitness: {row['fitness'][seat]:.2f}, "
        f"the best other {max(f for i, f in enumerate(row['fitness']) if i != seat):.2f}, after {row['game_minutes']} minutes "
        f"({'somebody won' if row['ended'] == 'won' else 'time limit'}) on {row['arena']} "
        f"against {', '.join(n for n in row['seats'] if n != me)}.",
        f"You were realm {games.realm(row, seat)} of game {row['id']}: available through `tool query` and `tool state`.",
        f"Computing: {row['cpu_us'][seat]} microseconds per decision.",
    ]
    if mutator.job.get("plays"):
        lines.append(f"Games left: {mutator.job['plays'] - mutator.plays}.")
    if failed:
        lines.append(f"YOUR PROGRAM FAILED and lost at once: {failed[0]}")
    lines += ["", games.story(row["id"], seat), "", "What your program wrote with eprintln!:", said]
    return "\n".join(lines)


def read(league, mutator, command, said, me):
    from . import events, results, study

    if command == "settings":
        mutator.answer(study.settings(league))
    elif command == "split":
        mutator.answer(results.split(league, said))
    elif command == "notes":
        mutator.answer(league.notebook())
    elif command == "note":
        if said.strip():
            league.write_down(me, said)
        mutator.answer("Written down for everybody." if said.strip() else "Say what: tool note \"...\"")
    elif command == "losses":
        name = said
        mutator.answer(losses(league, name) or "No lost game of that AI yet.")
    elif command == "games":
        mutator.answer(events.known([*league.games, *mutator.practice], said or None))
    else:
        return False
    return True
