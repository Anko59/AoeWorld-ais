"""Which game to play next: the strength of every AI with its uncertainty, and the seats that tell most.

Strength is the fitness (`games.fitness`) an AI reaches in a 20-realm game, less that of the average AI. One model
holds all finished games together: a seat's fitness is its AI's strength, less that of the others in the
game, plus how good the start is, plus luck. Games on the same map and seed share their
starts, so the model learns a start from all that had it and takes its luck out.

A game that is smaller or shorter than the longest ones misjudges the same AIs the same way every time.
"""

import math
import operator
import random

SPREAD = 0.05  # how much the true strength differs between AIs (one standard deviation)
START = 0.007  # variance of a seat's fitness from its start
SAVED_START = 0.012  # the same in a game that goes on from the end of another: some realms are far ahead there
LUCK = 0.019  # variance left when AI and start are known; the map itself adds next to nothing
# What a game of each setting, its size and its minutes, says: how much of a difference in strength shows there, the
# variance of one fitness, its core-seconds, and its lasting error: how far such games judge the same AI wrongly every
# time, in strength, compared with the biggest and longest ones. More games take the luck out, never the lasting error.
# The lengths of twenty were measured on 141 games, each cut at every length, the duel on 79, four realms on 172 practice
# games and the luck and time of eight on 31 (2026-12-25; what eight show came out as 0.8, anything up to 2.8). All else, the
# error of a game of twenty against one of fifty above all, is a guess until `learned` has games to say it. The errors of
# two settings count as independent, which flatters a change of setting a little.
SETTINGS = {
    "duel": (1.9, 0.25, 96, 0.1), "ffa4": (3.9, 0.14, 214, 0.08), "ffa8": (1.3, 0.09, 665, 0.052),
    "ffa20-60": (0.89, 0.0095, 490, 0.028), "ffa20-90": (1.0, 0.015, 730, 0.021), "ffa20-150": (1.0, LUCK, 1240, 0.015),
    # On from the end of an earlier game, 60 minutes more. In 139 games of twenty the place at minute 60 and luck decided most
    # of the end: of an AI's strength a quarter of what the whole game shows was left, from minute 90 on nothing.
    "ffa20-60-save": (0.2, 0.022, 900, 0.04), "ffa50-60-save": (0.2, 0.014, 4000, 0.03),
    # Four times the ground for each realm, 46,000 tiles as in the owner's own games: later wars, longer marches. All four are guesses.
    "ffa20-90-wide": (1.0, 0.015, 1500, 0.02),
    "ffa50-90": (0.65, 0.008, 4000, 0.025), "ffa50-150": (0.65, 0.008, 7000, 0.0),
    # Separate setting for the nightly dev engine. Its 99 ranked seats have less fitness apiece.
    "ffa100-360": (0.45, 0.004, 14400, 0.025),
}
WORLDS = {"ffa100"}
BIGGEST = "ffa50-150"  # what all others are judged by: nearest to the games the AIs are meant for
STAGES = {name.split("-")[0] for name in SETTINGS}
BEST = 5  # the first question: could it be among the best five; the second: which one is the best
GAMES_PER_MAP = {"ffa20": 8, "ffa50": 4}  # on one map and seed, then new starts
RANKED = GAMES_PER_MAP.keys() | WORLDS
EXPLORE = 8  # one series in so many has any setting, so that what the settings tell stays measured
KNOWN = 4  # games with whole results before a setting's numbers are learned from them
STRANGER = ""  # in the seats of a game: a program that is not in the league, or not yet
KIN = 2  # seats of one family in a game, where there are enough families
MOST_SEATS = 5  # of one AI in one game: more would mostly outlast each other
UNLIKELY = 0.01  # an AI with a smaller chance to be among the best five gets no more games
DRAWS = 400
# Of one game under today's engine with civilisations, what one of an older engine or without them says.
OLD_WEIGHT = 0.25


def civilised(game):
    """Whether every realm of it had a civilisation."""
    civilisations = game.get("civilisations")
    return bool(civilisations) and all(civilisations)


def weight(game):
    return 1 if civilised(game) else OLD_WEIGHT


def worth(kind):
    """What a core-second of such a game tells, for all its seats together, its lasting error left out."""
    shown, luck, seconds, _ = SETTINGS[kind]
    return (2 if kind == "duel" else int(kind.split("-")[0][3:])) * shown**2 / luck / seconds


def setting(game):
    """The setting of a game or of the plan for one. One that somebody won early counts as long
    as it could have been, which older games do not say: the longest."""
    if game["stage"] in SETTINGS:
        return game["stage"]
    minutes = game.get("planned") or (150 if game.get("ended") == "won" else game.get("game_minutes") or game.get("minutes") or 90)
    kinds = [name for name in SETTINGS if name.startswith(game["stage"] + "-") and form(name) == ("save" if game.get("from_minute") else "wide" if game.get("wide") else "")]
    return min(kinds, key=lambda name: abs(length(name) - minutes))


def length(name):
    return int(name.split("-")[1])


def form(name):
    """What is special about a setting: "save", it goes on from the end of an earlier game; "wide", its maps are larger."""
    return (name.split("-") + ["", ""])[2]


def saved(name):
    return form(name) == "save"


def pool(name):
    """The name of its maps in `arenas.json`, and of its turns through them."""
    return "-".join(part for part in (name.split("-")[0], form(name)) if part)


def scores(fitness):
    """Each seat's fitness less the mean of the others."""
    total, others = sum(fitness), len(fitness) - 1
    return [mine - (total - mine) / others for mine in fitness]


def lower(matrix):
    """The lower triangle whose square `matrix` is."""
    low = []
    for i, given in enumerate(matrix):
        line = []
        for j in range(i + 1):
            rest = given[j] - sum(map(operator.mul, line, low[j] if j < i else line))
            line.append(math.sqrt(max(rest, 1e-12)) if i == j else rest / low[j][j])
        low.append(line)
    return low


def forward(low, right):
    out = []
    for line, value in zip(low, right):
        out.append((value - sum(map(operator.mul, line, out))) / line[-1])
    return out


def lasting(precision, told, error):
    """What games say about strength when they judge each AI wrongly by `error` every time: however many they are, an AI
    is known no better than that."""
    if not error:
        return precision, told
    size = len(told)
    low = lower([[a + (i == j) / error**2 for j, a in enumerate(line)] for i, line in enumerate(precision)])
    half = [forward(low, line) for line in precision]  # symmetric: its lines are its columns
    right = forward(low, told)
    return ([[precision[i][j] - sum(map(operator.mul, half[i], half[j])) for j in range(size)] for i in range(size)],
            [told[i] - sum(map(operator.mul, half[i], right)) for i in range(size)])


class Estimate:
    """The strength of the AIs `names`: `mean`, and draws from what is still possible (`draw`)."""

    def __init__(self, games, names, chance=None, settings=None, weight=None):
        self.settings = settings or SETTINGS
        self.names, self.chance = list(names), chance or random.Random(0)
        self.at = {name: i for i, name in enumerate(self.names)}
        self.said = {}  # what the games of each setting say, by themselves
        starts = {}
        for number, game in enumerate(games):
            known = [i for i, name in enumerate(game["seats"]) if name != STRANGER]  # a stranger's seat only is no comparison
            if any(game["seats"][i] not in self.at for i in known) or game["stage"] not in STAGES or len(known) < 2:
                continue
            kind, names = setting(game), [game["seats"][i] for i in known]
            scale = weight(game) if weight else 1
            luck = self.settings[kind][1]
            for seat, row, score in zip(known, self.rows(kind, names), scores([game["fitness"][i] for i in known])):
                self.add(kind, row, score, scale / luck)
                if game["stage"] in RANKED:
                    key = (game.get("series") or game.get("counts", {}).get("beside") or number, seat, kind, scale)
                    whole = starts.setdefault(key, [0, 0.0, {}, kind, scale])
                    whole[0] += 1
                    whole[1] += score
                    for i, value in row.items():
                        whole[2][i] = whole[2].get(i, 0.0) + value
        for count, total, row, kind, scale in starts.values():  # the start's own luck, taken out
            luck, start = self.settings[kind][1], SAVED_START if saved(kind) else START
            self.add(kind, row, total, -scale * start / (luck + count * start) / luck)
        self.solve()

    def rows(self, kind, names):
        """What each seat of a game compares: its own AI with the others."""
        seats, shown = [self.at[name] for name in names], self.settings[kind][0]
        share = shown / (len(seats) - 1)
        count = {i: -share * seats.count(i) for i in set(seats)}
        return [{**count, mine: count[mine] + shown + share} for mine in seats]

    def add(self, kind, row, score, weight):
        size = len(self.names)
        precision, told = self.said.setdefault(kind, ([[0.0] * size for _ in range(size)], [0.0] * size))
        for i, a in row.items():
            told[i] += weight * a * score
            line = precision[i]
            for j, b in row.items():
                line[j] += weight * a * b

    def solve(self):
        size = len(self.names)
        self.precision = [[(i == j) / SPREAD**2 for j in range(size)] for i in range(size)]
        self.told = [0.0] * size
        for kind, (precision, told) in self.said.items():
            precision, told = lasting(precision, told, self.settings[kind][3])
            for i in range(size):
                self.told[i] += told[i]
                self.precision[i] = [a + b for a, b in zip(self.precision[i], precision[i])]
        self.low = low = lower(self.precision)
        self.columns = [[(j, low[j][i]) for j in range(i + 1, size)] for i in range(size)]
        self.diagonal = [low[i][i] for i in range(size)]
        self.mean = self.back(forward(low, self.told))

    def likely(self):
        """The logarithm of how likely the results are under these settings, but for a part that is the same for all."""
        size = len(self.names)
        out = sum(v * v for v in forward(self.low, self.told)) / 2 - sum(map(math.log, self.diagonal)) - size * math.log(SPREAD)
        for kind, (precision, told) in self.said.items():
            if error := self.settings[kind][3]:
                low = lower([[a + (i == j) / error**2 for j, a in enumerate(line)] for i, line in enumerate(precision)])
                out += sum(v * v for v in forward(low, told)) / 2 - sum(math.log(low[i][i]) for i in range(size)) - size * math.log(error)
        return out

    def doubts(self):
        """The variance of each AI's strength."""
        unit = lambda i: [float(i == j) for j in range(len(self.names))]
        return [sum(value**2 for value in forward(self.low, unit(i))) for i in range(len(self.names))]

    def back(self, right):
        out = [0.0] * len(right)
        for i in reversed(range(len(right))):
            out[i] = (right[i] - sum(value * out[j] for j, value in self.columns[i])) / self.diagonal[i]
        return out

    def draw(self):
        """One possible truth: strengths that the games so far allow, as often as they are likely."""
        return [m + d for m, d in zip(self.mean, self.back([self.chance.gauss(0, 1) for _ in self.names]))]

    def draws(self, count=DRAWS):
        return [self.draw() for _ in range(count)]


def ranked(draw, among):
    return sorted(among, key=lambda i: -draw[i])


def chances(estimate, among, draws):
    """{name: (chance to be among the best five, chance to be the best)} for the names in `among`."""
    index = [estimate.at[name] for name in among]
    top, first = dict.fromkeys(index, 0), dict.fromkeys(index, 0)
    for draw in draws:
        order = ranked(draw, index)
        first[order[0]] += 1
        for i in order[:BEST]:
            top[i] += 1
    return {estimate.names[i]: (top[i] / len(draws), first[i] / len(draws)) for i in index}


def seats(estimate, among, draws, chance, count=20, always=(), pools=(), family=None, first=()):
    """Who sits in the next game. Each seat goes to an AI about which two possible truths disagree: in turn on
    which AI is the best, and on who is among the best five. So a seat goes where the answer is still open. `pools`: the
    same questions about each of these parts of `among`, two seats for one after the other. `family`: the family of a name;
    each gets two seats, or as many as it takes to
    fill the game, and more only when nothing is open about anybody else."""
    index, out = [estimate.at[name] for name in among], [estimate.at[name] for name in always]
    most = max(min(MOST_SEATS, math.ceil(count / 4)), math.ceil(count / len(index)))
    kin = {i: family(estimate.names[i]) if family else i for i in [*index, *out]}
    room = max(KIN, math.ceil((count - len(out)) / len({kin[i] for i in index}))) if family else count
    pools, orders = [[estimate.at[name] for name in pool] for pool in pools or [among]], {}

    def order(pool):
        key = (pool, chance.randrange(len(draws)))
        if key not in orders:
            orders[key] = ranked(draws[key[1]], pools[pool])
        return orders[key]

    while len(out) < count:
        held = [kin[i] for i in out]
        free = [i for i in index if out.count(i) < most]
        apart = [i for i in free if held.count(kin[i]) < room]  # weak ones would get the seats, were it more than a wish
        grade = next((estimate.at[n] for n in first if estimate.at[n] in (apart or free) and estimate.at[n] not in out), None)
        if grade is not None:
            out.append(grade)
            continue
        pick = None
        for attempt in range(80):
            one, two = order(len(out) // 2 % len(pools)), order(len(out) // 2 % len(pools))
            if len(out) % 2:
                open_ = [one[0], two[0]] if one[0] != two[0] else []
            else:
                open_ = list(set(one[:BEST]) ^ set(two[:BEST]))
            open_ = [i for i in open_ if i in (apart if attempt < 40 else free)]
            if open_:
                pick = chance.choice(open_)
                break
        out.append(chance.choice(apart or free) if pick is None else pick)
    return [estimate.names[i] for i in out]


def next_setting(found, basis, able, chance, number):
    """The setting of the next series, of those that are possible now (`able`): the biggest games until there are enough
    to learn from, then each kind that never was played, every eighth series (`number`) any, else the one that tells most
    for its time (`gains`)."""
    able = [kind for kind in found if kind in able]
    if BIGGEST in able and basis.get(BIGGEST, {"games": 0})["games"] < KNOWN:
        return BIGGEST
    if new := [kind for kind in able if not basis.get(kind, {"games": 0})["games"]]:
        return new[0]
    return chance.choice(able) if number % EXPLORE == 0 else max(able, key=found.get)


def region(arena):
    """Where in the world a map lies; one that does not say is a region of its own."""
    return arena.get("region") or arena["name"]


def cycle(regions, number):
    """All regions in the order of their `number`th time round, the last few of the time before not among the first few."""
    order, few = list(regions), min(3, len(regions) // 3)
    random.Random(f"regions-{number}").shuffle(order)
    if number and few:
        before = list(regions)
        random.Random(f"regions-{number - 1}").shuffle(before)
        late = before[-few:]  # the swaps below never reach the end of a cycle, so this is also how it was played
        for i in range(few):
            if order[i] in late:
                j = next(j for j in range(few, len(order) - few) if order[j] not in late)
                order[i], order[j] = order[j], order[i]
    return order


def in_turn(arenas, turn):
    """The map of the `turn`th series of a size. The region comes first: each once before any comes again. Then the place
    in it: by turns one where realms start on both sides of water, and one of land, each region beginning on its own."""
    regions = sorted({region(a) for a in arenas})
    number, at = divmod(turn, len(regions))
    name = cycle(regions, number)[at]
    here = [a for a in arenas if region(a) == name]
    kinds = [kind for wet in (True, False) if (kind := [a for a in here if bool(a.get("water")) == wet])]
    pool = kinds[(number + regions.index(name)) % len(kinds)]
    return pool[number // len(kinds) % len(pool)]


def gains(estimate, among, draws, chance, family=None):
    """{setting: how much less doubt a core-hour of such games leaves}, for the AIs of whom it is open whether they are the
    best or among the best five. Small and short games are cheap, but only the biggest take their lasting error out."""
    odds = chances(estimate, among, draws)
    open_ = {estimate.at[n]: a * (1 - a) + b * (1 - b) for n, (a, b) in odds.items()}
    settings, before, out = estimate.settings, estimate.doubts(), {}
    for kind in (kind for kind in settings if kind.split("-")[0] in GAMES_PER_MAP):
        stage = kind.split("-")[0]
        after = Estimate([], estimate.names, settings=settings)
        after.said = {k: ([list(line) for line in p], list(t)) for k, (p, t) in estimate.said.items()}
        for _ in range(GAMES_PER_MAP[stage]):
            for row in after.rows(kind, seats(estimate, among, draws, chance, int(stage[3:]), family=family)):
                after.add(kind, row, 0.0, 1 / settings[kind][1])
        after.solve()
        less = sum(open_.get(i, 0) * (old - new) for i, (old, new) in enumerate(zip(before, after.doubts())))
        out[kind] = less / (GAMES_PER_MAP[stage] * settings[kind][2] / 3600)
    return out


def learned(games):
    """({setting: its numbers}, {setting: what they rest on}) as the games so far show them. Costs are what games took. How
    much of a strength shows in a setting and how wrong it is for good are the pair under which the results of the AIs that
    also played the biggest games are the most likely, beside what was thought before."""
    games = [g for g in games if g["stage"] in STAGES]
    by, settings, told = {}, dict(SETTINGS), {}
    for game in games:
        by.setdefault(setting(game), []).append(game)
    for kind, rows in by.items():
        walls = sorted(g["wall_seconds"] for g in rows if not g.get("remote"))
        if len(walls) >= KNOWN:
            shown, luck, _, error = settings[kind]
            settings[kind] = (shown, luck, walls[len(walls) // 2], error)
    biggest = by.get(BIGGEST, [])
    names = sorted({n for g in biggest for n in g["seats"]})
    for kind in settings:
        both = [g for g in by.get(kind, []) if set(g["seats"]) - {STRANGER} <= set(names)]
        told[kind] = {"games": len(by.get(kind, [])), "with_the_biggest": len(both) if kind != BIGGEST else len(biggest)}
        if kind == BIGGEST or len(biggest) < KNOWN or len(both) < KNOWN:
            continue
        shown, luck, seconds, error = settings[kind]
        found = {}
        for times in (0.5, 0.7, 1.0, 1.4, 2.0):
            for wrong in (0.5, 0.7, 1.0, 1.4, 2.0, 2.8):
                tried = {**settings, kind: (shown * times, luck, seconds, error * wrong)}
                before = -(math.log(times) ** 2 + math.log(wrong) ** 2) / (2 * math.log(2) ** 2)  # off by twice is not rare
                found[tried[kind]] = before + Estimate([*biggest, *both], names, settings=tried).likely()
        settings[kind] = max(found, key=found.get)
        told[kind]["learned"] = True
    return settings, told


def counted(basis, games):
    """`basis` with the games of each setting as they are now: `learned` takes its time and does not run after every game."""
    had, names = {}, {n for g in games if setting(g) == BIGGEST for n in g["seats"]}
    for game in games:
        rows = had.setdefault(setting(game), [0, 0])
        rows[0], rows[1] = rows[0] + 1, rows[1] + (set(game["seats"]) - {STRANGER} <= names)
    return {kind: {**row, **dict(zip(("games", "with_the_biggest"), had.get(kind, (0, 0))))} for kind, row in basis.items()}


def seated(names, before, chance):
    """The names on seats: each on starts it had least often in the games `before` on the same map and seed."""
    names, free, out = list(names), list(range(len(names))), [None] * len(names)
    chance.shuffle(names)
    for name in names:
        had = {seat: sum(game[seat] == name for game in before) for seat in free}
        least = min(had.values())
        seat = chance.choice([s for s in free if had[s] == least])
        free.remove(seat)
        out[seat] = name
    return out
