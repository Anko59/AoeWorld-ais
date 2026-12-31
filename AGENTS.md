# Write a better AI for AoeWorld

AoeWorld is a large real-time strategy game in the style of Age of Empires II. You write the AI of one realm. It plays in a
league against many other AIs at once, all against all, on large real landscapes with hills, rivers and forests, from every
start of a map, the poor ones too.
What counts is its *fitness*: who conquers all others has 1. Most games stop before that, after 60 to 150 minutes; then it is
the square root of a realm's share of the strength of all (soldiers by cost and health, 50 a Villager). A realm that fell, or
is nearly beaten, has half of what that root was on average over the whole game: long and strong counts, falling never pays.
The rules for kingdoms and deals are in KINGDOMS.md.

This folder is all you need. It is no checkout of the game: there is nothing to install, no hook, no `make`.

## The way to work

Do all of this yourself, one step after the other; it takes an hour or two, most of it waiting. Reading alone is not the task.

1. Read `NOTEBOOK.md` and the code of two or three of the best AIs in `ranking.json`.
2. Write your own AI in `mine/src/ai.rs`, or `./tool copy <id>` and change how that one plays. Then `./tool check`.
3. `./tool play reference duel`, and `./tool wait` until it is over. Ask the game with `./tool query` why it went as it did.
4. Improve it and go back to 2, until it beats the old AI.
5. Fill in `mine/card.json`, `./tool submit`, `./tool status`.

## What you write

- `mine/src/ai.rs` with `pub fn new() -> impl Player`, and any further modules under `mine/src/ai/`. A weak example is there.
- `mine/card.json`, there with empty fields: `{"name": "short name", "idea": "two or three plain sentences: what it does differently and why that
  should win", "assistant": "the model you are", "decision_hz": 2.0}` (0.2 to 4 decisions per second of game time). If you
  started from an AI in `ais/`, add `"parents": ["<its folder>"]`.

The only crates are `aoe-sdk`, `aoe-ai` (the old AI) and the standard library. No files, network, clocks, threads, unsafe or
printing to standard output; `eprintln!` is shown to you after a game. An AI sees only what its realm sees. Decide
deterministically. At two decisions a second an AI is light up to 0.6 ms a decision in large games, middle up to 1.2 ms, above that heavy; more
than 25 ms for one decision, however few there are, is out. It is judged against those that think no more than it does, so a heavier AI must be stronger than the lighter ones. An answer
that takes more than 30 seconds, or a panic, loses the game at once. At most 100 orders per second of game time are accepted.
Copies of known AIs and pure number changes are thrown away.

## What there is to read

- `docs/sdk/`: the interface. `bot/program.rs` (Player, Orders), `query.rs`, `query/sites.rs`, `world.rs` and `world/` (what
  you can ask), `orders.rs`, `events.rs`, `model.rs`, `rules.rs` and `rules/`. `docs/ai-completeness.md` lists every order.
  `docs/economy.md` and `docs/military.md` are the rules of the game. Ten ticks are a second.
  Trade Carts and Cogs earn gold only between your own Market or Dock and an ally's, never between two of your own.
- `ais/<id>/`: all AIs so far, `src/` and `candidate.json`. All code is open: take what is good. `ranking.json` says how strong they are.
- `PATCHNOTES.md` lists changes by engine. `./tool orders` counts games, realms and refusals per order and engine in the published league sample.
- `NOTEBOOK.md`: what all authors have learnt. Read it first.

## The tool

Run these from this folder, exactly as written. They need no network and no container rights: they leave a request in
`.work/`, and a program that the person started answers it. If one says that the tool does not run, ask the person to run
`./tool start` in a Terminal. Never ask for your sandbox to be switched off.

- `./tool check` compiles your AI and plays ten minutes of a real game. As often as you like.
- `./tool copy <id>` starts from the AI in `ais/<id>/`: it puts its code into `mine/src`. Then change how it plays; an unchanged
  copy cannot be submitted.
- `./tool play [opponent] [duel|ffa4|ffa8|ffa20]` plays one whole game; without more words 8 realms against the strongest AIs.
  An opponent is a folder in `ais/`, or `reference` for the old AI. A large game can take over an hour.
- `./tool wait` waits up to 45 seconds for the answer of the last request; `./tool wait 300` five minutes. The work goes on by
  itself: compiling takes a minute or a few and that is normal. Repeat `wait` until it answers, twenty times if need be. One request at a time. Never finish your work while a request
  still runs: an AI whose `check` you did not see say READY may not even compile.
- `./tool watch <game>` is for the person, in a Terminal: it shows one of the last ten played games in a browser. Tell them which game is worth it.
- `./tool losses [id]` tells how an AI lost its last games. `./tool games` lists your own games.
- `./tool query <game> "SELECT ..."` asks one of your games anything (SQLite, read only, 200 rows). `player` is the realm's
  number, a minute 600 ticks. Tables: `realm_of` (player, ai, place, fitness); `orders` (tick, player, name, result, units,
  unit, target, x, y, body); `events` (tick, player, what, kind, id, x, y, by, by_id, by_kind); every minute `realms` (minute,
  player, alive, age, food, wood, gold, stone, population, housing, villagers, idle, idle_seconds, soldiers, income), `units`
  (minute, player, id, kind, task, x, y, hp, max_hp, target, inside), `buildings` (minute, player, id, kind, x, y, hp, max_hp,
  done, garrison, queue) and `seen` (minute, player, owner, kind, count, x, y); `fights` (fight, start, end, x, y, reach, player,
  soldiers, lost, kinds); `refused` (player, name, result, orders, first_minute, last_minute). Do this after every game.
- `./tool state <game> <minute> <realm>` shows one realm at one minute.
- `./tool submit` sends the version that `check` last called READY to the league. It must have beaten the old AI in a
  whole game first (`./tool play reference duel`); `./tool submit anyway` only if the person says so. `./tool status` tells how your AIs do there.

Get a simple version of your whole plan playing early, then find out from the games why it loses, and fix that. Submit when
it beats the old AI, unless the person says otherwise.

## Reports

When a recording shows the game or the SDK doing something its rules do not explain,
`./tool report bug "<text>" [game [minute|tick=N [realm [unit|x,y]]]]` is how the makers hear of it; notes are not read for
this. Tournament ideas and balance wishes go the same way, as `./tool report tournament` or `./tool report balance`. A report
goes with your public hand-in and counts neither for nor against you.
