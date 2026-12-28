"""Twenty independent reference duels, using only the public kit and its maps."""

import hashlib
import json

from league import games
from league.guest import serve


def main():
    serve.WORK.mkdir(exist_ok=True)
    serve.prepare()
    serve.confined()
    if games.CIVILISATIONS.exists():
        raise SystemExit("Use a fresh kit without private rules")
    desk = serve.Desk()
    arenas = desk.arenas["duel"]
    with (serve.WORK / "parity.txt").open("x") as output:
        for index in range(20):
            spec = dict(serve.FIXED, id=f"same-{index}", seed=index + 1, arena=arenas[index % len(arenas)])
            played, row = desk.game(spec)
            if not row:
                raise RuntimeError(played.errors())
            result = games.stored(spec["id"])["result"]
            digest = hashlib.sha256(json.dumps(result, sort_keys=True, allow_nan=False).encode()).hexdigest()
            print(index + 1, digest, file=output, flush=True)
            print(index + 1, digest, flush=True)


if __name__ == "__main__":
    main()
