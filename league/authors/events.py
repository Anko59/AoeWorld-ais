"""What happened in a game, for its authors to ask: every order with its verdict, every unit and building won or
lost, and each minute's whole state. The game writes a table of rows (`ai-games --events`); a question turns it into
a small database, which is read only, and `keep` throws the oldest away."""

import csv
import gzip
import re
import sqlite3
import threading
import time

from .. import games, store

TABLES = {
    "orders": "tick player name result units unit target x y body",
    "events": "tick player what kind id x y by by_id by_kind",
    "units": "minute player id kind task x y hp max_hp target inside",
    "buildings": "minute player id kind x y hp max_hp done garrison queue",
    "realms": "minute player alive age food wood gold stone population housing villagers idle idle_seconds soldiers income",
    "seen": "minute player owner kind count x y",
}
MADE = """
CREATE INDEX orders_ ON orders(player, tick); CREATE INDEX events_ ON events(player, tick);
CREATE INDEX units_ ON units(minute, player); CREATE INDEX buildings_ ON buildings(minute, player); CREATE INDEX ids_ ON units(id);
CREATE VIEW refused AS SELECT player, name, result, count(*) AS orders, min(tick) / 600 AS first_minute, max(tick) / 600 AS last_minute
  FROM orders WHERE result <> 'Accepted' GROUP BY 1, 2, 3 ORDER BY 4 DESC;
"""
ROWS, CELL, TEXT = 200, 300, 24_000  # of one answer
SECONDS = 20  # of one question
NEAR, PAUSE = 20, 300  # tiles and ticks between two losses of one fight
CIVILIANS = ", ".join(f"'{kind}'" for kind in (  # as the game counts soldiers (`is_soldier`)
    "Villager Engineer Scout Steward Vassal Governor Abbot Ranger Captain Merchant Pioneer Chancellor Marshal Admiral Spymaster "
    "HighChaplain MasterOfCoin Spy FishingShip TransportShip TradeCart TradeCog").split())
OPEN = 6  # databases that are kept
MOST_BYTES = 3 << 30  # of all event logs together
ALLOWED = {sqlite3.SQLITE_SELECT, sqlite3.SQLITE_READ, sqlite3.SQLITE_FUNCTION, sqlite3.SQLITE_RECURSIVE}
MAKING = threading.Lock()  # two authors may ask about the same game at once


def log(game):
    """The event log of a game, `None` when there is none. Names come from authors: nothing but a name is let through."""
    path = store.EVENTS / f"{game}.tsv.gz"
    return path if re.fullmatch(r"[\w-]+", game) and path.exists() else None


def database(game):
    """The game's database, made on the first question."""
    with MAKING:
        return made(game)


def made(game):
    folder = store.EVENTS / "databases"
    source = log(game)
    path = folder / f"realms-{game}-{source.stat().st_mtime_ns}.db"  # a job's checks all have one name
    if path.exists():
        path.touch()
        return path
    folder.mkdir(parents=True, exist_ok=True)
    for old in sorted(folder.glob("*.db"), key=lambda p: p.stat().st_mtime)[: 1 - OPEN]:
        old.unlink()
    fresh = folder / f"{game}.new"
    fresh.unlink(missing_ok=True)
    base = sqlite3.connect(fresh)
    base.execute("PRAGMA synchronous = OFF")
    base.execute("PRAGMA journal_mode = OFF")
    marks = {}
    for name, columns in TABLES.items():
        base.execute(f"CREATE TABLE {name} ({', '.join(f'{c} NUMERIC' for c in columns.split())})")
        marks[name] = f"INSERT INTO {name} VALUES ({', '.join('?' * len(columns.split()))})"
    waiting = {name: [] for name in TABLES}
    with gzip.open(source, "rt") as text:
        for row in csv.reader(text, delimiter="\t", quoting=csv.QUOTE_NONE):
            rows = waiting[row[0]]
            rows.append([cell or None for cell in row[1:]])
            if len(rows) == 20_000:
                base.executemany(marks[row[0]], rows)
                rows.clear()
    for name, rows in waiting.items():
        base.executemany(marks[name], rows)
    base.execute("CREATE TABLE realm_of (player INTEGER, ai TEXT, place INTEGER, fitness REAL, civilisation TEXT, water INTEGER)")
    line = games.stored(game)
    seats = zip([seat["player"] for seat in line["programs"]["seats"]], line["spec"]["seats"], games.places(line), games.fitness(line))
    civs = line["programs"].get("civilisations") or []
    water = line["spec"].get("arena", {}).get("water")
    base.executemany("INSERT INTO realm_of VALUES (?, ?, ?, ?, ?, ?)",
                     ((*row, civs[i] if i < len(civs) else None, water) for i, row in enumerate(seats)))
    base.executescript(MADE)
    fights(base)
    base.commit()
    base.close()
    fresh.rename(path)
    return path


def fights(base):
    """Losses close in place and time are one fight. A row for each side: its number, first and last tick, the middle of its
    losses, how far they lay from it, the realm, its soldiers within that reach at the full minute before, what it lost."""
    base.execute("CREATE TABLE fights (fight INTEGER, start INTEGER, end INTEGER, x INTEGER, y INTEGER, reach INTEGER, player INTEGER, "
                 "soldiers INTEGER, lost INTEGER, kinds TEXT)")
    found, going = [], []
    for loss in base.execute("SELECT tick, x, y, player, by, kind FROM events WHERE what = 'lost' AND x IS NOT NULL ORDER BY tick").fetchall():
        tick, x, y = loss[:3]
        going = [f for f in going if tick - f[-1][0] <= PAUSE]
        mine = [f for f in going if any(abs(x - o[1]) <= NEAR and abs(y - o[2]) <= NEAR for o in f if tick - o[0] <= PAUSE)]
        if not mine:
            found.append([loss])
            going.append(found[-1])
            continue
        mine[0].append(loss)
        for other in mine[1:]:  # it joins two that were apart
            mine[0].extend(other)
            other.clear()
            going = [f for f in going if f is not other]
        mine[0].sort(key=lambda o: o[0])
    number = 0
    for fight in filter(None, found):
        x, y = (round(sum(o[i] for o in fight) / len(fight)) for i in (1, 2))
        reach = max(max(abs(o[1] - x), abs(o[2] - y)) for o in fight)
        start, near = fight[0][0], reach + NEAR
        for player in sorted({o[3] for o in fight} | {o[4] for o in fight if o[4] is not None}):
            there = base.execute(f"SELECT count(*) FROM units WHERE minute = ? AND player = ? AND kind NOT IN ({CIVILIANS}) AND abs(x - ?) <= ? AND abs(y - ?) <= ?",
                                 (start // 600, player, x, near, y, near)).fetchone()[0]
            lost = [o[5] for o in fight if o[3] == player]
            base.execute("INSERT INTO fights VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
                         (number, start, fight[-1][0], x, y, reach, player, there, len(lost), ", ".join(sorted(set(lost)))))
        number += 1


def ask(game, question):
    """The answer to one SELECT over one game, as text. It can only read, and only for so long."""
    if not log(game):
        return f"No events of a game '{game[:80]}'. `tool games` lists those there are."
    base = sqlite3.connect(f"file:{database(game)}?mode=ro", uri=True)
    try:
        base.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 1_000_000)
        base.setlimit(sqlite3.SQLITE_LIMIT_COLUMN, 100)
        base.set_authorizer(lambda what, *_: sqlite3.SQLITE_OK if what in ALLOWED else sqlite3.SQLITE_DENY)
        end = time.time() + SECONDS
        base.set_progress_handler(lambda: time.time() > end, 100_000)
        found = base.execute(question)
        lines = [" | ".join(column[0] for column in found.description or ())]
        size = 0
        for row in found:  # one at a time: a row may be large
            lines.append(" | ".join("" if c is None else str(c)[:CELL] for c in row))
            size += len(lines[-1]) + 1
            if len(lines) > ROWS + 1 or size > TEXT:
                break
    except (sqlite3.Error, sqlite3.Warning) as error:
        return f"The question does not work: {error}"
    finally:
        base.close()
    said = "\n".join(lines[: ROWS + 1])
    more = len(lines) > ROWS + 1 or len(said) > TEXT
    return said[:TEXT] + (f"\n(cut: at most {ROWS} rows and {TEXT} characters; ask more precisely)" if more else f"\n({len(lines) - 1} rows)")


def answer(what, *words):
    """The answer to an author's `query` or `state`, whatever is wrong with it: the author waits for one."""
    try:
        return (ask if what == "query" else state)(*words)
    except Exception as error:  # noqa: BLE001
        return f"That did not work: {error}"


def state(game, minute, player):
    """One realm at one minute: what it has, does and sees."""
    if not (minute.isdigit() and player.isdigit()):
        return "Say `tool state <game> <minute> <realm>`, both whole numbers."
    at = f"minute = {minute} AND player = {player}"
    parts = (
        ("The realm", f"SELECT * FROM realms WHERE {at}"),
        ("Its units, by what they do and where (areas of 16 tiles)",
         f"SELECT kind, task, count(*) AS units, x / 16 * 16 AS x, y / 16 * 16 AS y, sum(hp) * 100 / sum(max_hp) AS health FROM units WHERE {at} GROUP BY 1, 2, 4, 5 ORDER BY 3 DESC LIMIT 60"),
        ("Its buildings", f"SELECT kind, x, y, hp * 100 / max_hp AS health, done, garrison, queue FROM buildings WHERE {at} ORDER BY kind LIMIT 80"),
        ("What it sees of others", f"SELECT owner, kind, sum(count) AS units, x / 32 * 32 AS x, y / 32 * 32 AS y FROM seen WHERE {at} GROUP BY 1, 2, 4, 5 ORDER BY 3 DESC LIMIT 40"),
        ("Its orders of that minute", f"SELECT name, result, count(*) AS orders, sum(units) AS units FROM orders WHERE player = {player} AND tick / 600 = {minute} GROUP BY 1, 2 ORDER BY 3 DESC"),
        ("What it lost and won in that minute", f"SELECT what, kind, count(*) AS n, by, by_kind FROM events WHERE player = {player} AND tick / 600 = {minute} GROUP BY 1, 2, 4, 5 ORDER BY 3 DESC LIMIT 40"),
    )
    return "\n\n".join(f"## {title}\n{ask(game, question)}" for title, question in parts)


def known(rows, name=None, most=40):
    """The last games that can be asked, of one AI or of all."""
    out = ["game | size | minutes | map | realm: AI (place, fitness)"]
    for game in reversed(rows):
        if (name and name not in game["seats"]) or not log(game["id"]):
            continue
        seats = [(i, ai) for i, ai in enumerate(game["seats"]) if not name or ai == name or len(game["seats"]) <= 4]
        told = ", ".join(f"{games.realm(game, i)}: {ai} ({game['places'][i]}, {game['fitness'][i]:.2f})" for i, ai in seats)
        out.append(f"{game['id']} | {len(game['seats'])} | {game['game_minutes']:.0f}{games.begun(game)} | {game['arena']} | {told}")
        if len(out) > most:
            break
    return "\n".join(out) if len(out) > 1 else "No game with events yet."


def keep():
    """The newest logs stay, as many as fit."""
    total = 0
    for path in sorted(store.EVENTS.glob("*.tsv.gz"), key=lambda p: -p.stat().st_mtime):
        total += path.stat().st_size
        if total > MOST_BYTES:
            path.unlink()
    games.keep_recordings()
