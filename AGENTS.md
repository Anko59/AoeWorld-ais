# Write a better AI for AoeWorld

AoeWorld is a large real-time strategy game in the style of Age of Empires II. You write the AI of one realm. It plays in a
league against many other AIs at once, all against all, on large real landscapes with hills, rivers and forests, from every
start of a map, the poor ones too. A realm is out when it has no Villager, no soldier and no building that trains units.
What counts is its *fitness*: who conquers all others has 1 and they have 0. Most games stop before that, after 60 to 150
minutes; then it is the square root of a realm's share of the strength of all (soldiers by cost and health, 50 a Villager).
So grow, take from others, and be strong at the end.

This folder is all you need. It is no checkout of the game: there is nothing to install, no hook, no `make`.

## What you write

- `mine/src/ai.rs` with `pub fn new() -> impl Player`, and any further modules under `mine/src/ai/`. A weak example is there.
- `mine/card.json`: `{"name": "short name", "idea": "two or three plain sentences: what it does differently and why that
  should win", "assistant": "the model you are", "decision_hz": 2.0}` (0.2 to 4 decisions per second of game time). If you
  started from an AI in `ais/`, add `"parents": ["<its folder>"]`.

The only crates are `aoe-sdk`, `aoe-ai` (today's AI) and the standard library. No files, network, clocks, threads, unsafe or
printing to standard output; `eprintln!` is shown to you after a game. An AI sees only what its realm sees. Decide
deterministically. Keep a decision under 10 ms on average even with 500 units: over 25 ms the AI is dropped, and an answer
that takes more than 30 seconds, or a panic, loses the game at once. At most 100 orders per second of game time are accepted.
Copies of known AIs and pure number changes are thrown away.

## What there is to read

- `docs/sdk/`: the interface. `bot/program.rs` (Player, Orders), `query.rs`, `query/sites.rs`, `world.rs` and `world/` (what
  you can ask), `orders.rs`, `events.rs`, `model.rs`, `rules.rs` and `rules/`. `docs/ai-completeness.md` lists every order.
  `docs/economy.md` and `docs/military.md` are the rules of the game. Ten ticks are a second.
- `ais/<id>/`: all AIs so far, `src/` and `candidate.json`. All code is open: take what is good. `ranking.json` says how strong they are.
- `NOTEBOOK.md`: what all authors have learnt. Read it first.

## The tool

Run these from this folder, exactly as written. They need no network and no container rights: they leave a request in
`.work/`, and a program that the person started answers it. If one says that the tool does not run, ask the person to run
`./tool start` in a Terminal. Never ask for your sandbox to be switched off.

- `./tool check` compiles your AI and plays ten minutes of a real game. As often as you like.
- `./tool play [opponent] [duel|ffa4|ffa8|ffa20]` plays one whole game; without more words 8 realms against the strongest AIs.
  An opponent is a folder in `ais/`, or `reference` for today's AI. A large game can take over an hour.
- `./tool wait` waits a few seconds for the answer of the last request; `./tool wait 60` a minute. A game goes on by itself:
  repeat `wait` until it answers, or think in the meantime. One request at a time. Never finish your work while a request
  still runs: an AI whose `check` you did not see say READY may not even compile.
- `./tool losses [id]` tells how an AI lost its last games. `./tool games` lists your own games.
- `./tool query <game> "SELECT ..."` asks one of your games anything (SQLite, read only, 200 rows). `player` is the realm's
  number, a minute 600 ticks. Tables: `realm_of` (player, ai, place, fitness); `orders` (tick, player, name, result, units,
  unit, target, x, y, body); `events` (tick, player, what, kind, id, x, y, by, by_id, by_kind); every minute `realms` (minute,
  player, alive, age, food, wood, gold, stone, population, housing, villagers, idle, idle_seconds, soldiers, income), `units`
  (minute, player, id, kind, task, x, y, hp, max_hp, target, inside), `buildings` (minute, player, id, kind, x, y, hp, max_hp,
  done, garrison, queue) and `seen` (minute, player, owner, kind, count, x, y); `fights` (fight, start, end, x, y, reach, player,
  soldiers, lost, kinds); `refused` (player, name, result, orders, first_minute, last_minute). Do this after every game.
- `./tool state <game> <minute> <realm>` shows one realm at one minute.
- `./tool submit` sends the version that `check` last called READY to the league. `./tool status` tells how your AIs do there.

Get a simple version of your whole plan playing early, then find out from the games why it loses, and fix that. Submit when
it beats today's AI, unless the person says otherwise.
