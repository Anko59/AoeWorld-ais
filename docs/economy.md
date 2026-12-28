# Village economy

[Buildable bridges](economy/bridges.md) describe the Feudal crossing extension, costs, navigation and native art IDs.

The authoritative rules live in
[`VILLAGE_RULES`](../crates/simulation/src/game_world/economy.rs).
It is the current gameplay table for starting resources, villagers, footprint,
population counts, villager movement/carrying/gathering and training.
Village Scout Cavalry uses DE age-dependent speed; population-only diagnostics
retain their configured movement speed.

Map activation first runs the existing certified start search, then performs
bounded local placement for the Town Center and free perimeter spawn tiles.
The scout keeps the primary unit id. Site ranking prefers inland footprints
with real trees within twelve tiles: at most 384 fine/grid sites and 12,000
memoized map samples within the existing 32-tile search radius. Remaining
footprints form a deterministic bounded fallback. Placement preserves the scout's
found position when it is within eight tiles of the chosen center; otherwise it
starts on the perimeter. Footprints cannot cover
units, resources, water, other buildings or the map boundary. They participate
in map route planning, passability and diagonal collision.

Map starts top up reachable resources within fifteen tiles to 7–8 berry
bushes, four gold nodes, five stone nodes and 12–13 trees. The seed and village
coordinates independently choose directions, distances and noise-shaped cluster
members. Berries stay 5–10 tiles from the TC center, ores 7–14, woodlines 7–15,
and up to three supplemental stragglers 3–6. Existing reachable resources in
the eligible band count toward these guarantees; additional natural resources
are left intact. Stragglers top up the combined 3–15-tile wood budget.
A cardinal graph certifies gathering access to every new and existing node and
preserves every reachable center exit after each cluster. A cluster may not seal
any free tile into a pocket, and a one-tile patch must touch a solid neighbour,
so no villager is boxed in by a start kit. Each kind tries at most
128 anchors and two noise shapes per patch. Constrained terrain splits a group
into smaller patches until its quota is full or no legal tile remains.
No resource or terrain is removed. Activation still requires reachable
perimeter tiles for the villagers and scout. Genuinely impossible terrain may
produce a partial kit, reported by `GameWorld::partial_starting_kits` and
`POST /match`. The fairness bands describe complete starts, not these reported
exceptions or extra resources elsewhere in the surrounding landscape.

The guaranteed budget is 1,200–1,300 wood (±4% of midpoint), exactly 12,800 gold (four sites of 3,200 each)
and 1,750 stone. Berry plus wildlife food is 2,875–3,040 (±2.8% of midpoint);
boar/deer/sheep counts are coupled rather than varied independently. These are
initial harvestable amounts before ordinary animal decay. Seed and coordinates
fully determine placement; there is no added per-tick generation work.

Restored overlays retain the original kit, including exhausted nodes. Starting
nodes share the overlay's 1,048,576-entry limit and have a separate 16,533-node
startup bound (up to 33 per complete kit across 501 seats). Starting resource
identities use bit 37 for the namespace, bits 38–39 for kind and bits 40–42 for
tree family (1–4 only for wood, zero otherwise). Coordinates retain their natural
resource fields. Variants are deterministically derived from coordinates.
Supplemental trees use the same raw vegetation class, biome fallback and mixed
stand selector as neighboring forests, including trees inside start clearings.
Both renderers read that family from the identity instead of imposing pine art.
Initial entries do not increment the depletion revision. Snapshots and deltas
retain the full identity, amount and authoritative collision state.

Gather commands require an owned villager and a live map or starting resource
node. A villager walks to a passable adjacent tile and earns integer gathering
credits from game ticks. Each complete resource unit uses the existing prepared
depletion transaction. Stored-map services persist that transaction before
committing it or adding to the carried load. A refused save discards the failed
attempt's credits and pauses retries for one game second.

Gather jobs reserve their node while approaching, working and returning. Trees
take at most two workers; one-tile ore deposits and berry bushes have eight
perimeter slots, deer four, and sheep/boar eight. Blocked or occupied tiles can
reduce those limits. Assignment and replacement prefer available same-kind
nodes; failed deferred approaches trigger at most eight replacement searches,
using locally certified work tiles. Cancellation and death release reservations. Counts use
an index by target, and work-tile occupancy uses the existing exact tile index.

Full loads and loads from exhausted nodes return to the nearest reachable owned
Town Center perimeter. Deposits change only the matching resource stockpile.
The job resumes the same node; after exhaustion it searches for a same-kind
node within the rules table's Euclidean radius around the exhausted node.
Wood, gold, stone and berry replacements rank that local work area from the perimeter
of the drop-off actually used, with resource identity breaking ties. A bounded
1,024-tile land flood excludes disconnected work spots before at most eight
attempts at nodes with a free place, each with at most eight perimeter-route admissions, also capped
by the shared route budget. This keeps the worker in its reachable forest or
deposit area
while preferring the side nearest its Lumber Camp, Mining Camp or Town Center.
A woodcutter with no tree left in that radius looks once more, twice as far from
the last tree, because a wood's edge moves away as it is cut.
Without a replacement or after a terminal resource-route failure it becomes
idle. A return trip remembers failed perimeter tiles and tries other owned
drop-off tiles. Exhausting them ends the job while preserving the carried load.
Without an owned drop-off yet, it keeps the load and retries on game time.
A deposit or a new order clears the trip's failed choices. Changing resource
kind discards the carried load; a plain Move cancels the job while keeping the
load.

### Production queue

Train and research require a completed, owned building that offers the order.
Each building has one queue of up to 15 entries for units and technologies.
Acceptance prepays the cost. Only the head advances, and a unit at the head can
wait for housing or a free passable exit tile. A technology at the head needs
no population space. Cancelling an entry refunds its original cost, including
any discount that applied when it was queued. Cancellation names the entry by
its stable ID within the building.

The Rust SDK exposes `Building.state.production_queue` and accepts
`Order::CancelProduction` with the building and entry IDs. Python exposes
`Building.production_queue` as ordered tuples of
`(entry_id, unit_kind, technology, progress_ticks, total_ticks)`. Each entry has
either a unit kind or a technology. Call `client.cancel_production(building,
entry_id)` for one entry, or set `batch=True` to remove up to five matching
waiting units. `queue_length` counts both kinds.

New workers follow the building's rally point. At a used-up node they take the nearest of
its kind within ten tiles (trees: twenty, as woodcutters do). Unless a Steward employs them,
they do what its builders do next at an own finished camp or mill, and at a farm with a farmer
take the nearest free farm within ten tiles. Animal rallies keep their food job once a carcass
is gone and search the same bounded cells; shepherds and hunters do not switch professions.

Gather, Train, Research and CancelProduction share Move's
bounded per-session/global command queue, sequencing and role checks. Snapshot
and tick subscription revisions also cover player stockpile/population and
building footprint/queue/progress. Per-session residents produce sparse changes;
failed delivery disconnects rather than losing a state delta. Resource revisions
continue through the independent bounded overlay feed. Reconnect/resync sends
complete current state. Wire collection and value bounds live in the protocol
crate; changing a gameplay value beyond those bounds also changes that current
wire contract and its golden fixtures in place.

The uniform compatibility start has stockpiles; immutable-map resource nodes
are available after activating a resource-bearing map. The [village interface](village-interface.md) presents current player/building
state and dispatches these commands. The server remains the economy authority.

Focused validation is `make duel-check HARNESS_DUEL_BASE=<merge base>` followed
by `make test-wasm` and `make test-e2e`. Economy tests cover exact tick rates,
all resource deposits, depletion/replacement, persistence refusal, training,
placement/collision, replay, wire fixtures/bounds and service lifecycle. The
headless test records its observed deposits and training in
`.cache/economy/headless.log` for the local narrated demonstration.
Synthetic evidence does not qualify finished RTS performance or hardware.

## Military food upkeep

Each living military unit eats by its price, from one food per game minute up
(`food_upkeep_weight`). A civilisation's own units eat like a Militia, its own
ships like a Galley. Scouts, Monks,
Generals and warships count, including troops in shelters or transports.
Civilian and management units are exempt. Fractional food accrues each tick,
carries through save and load, and is deducted when it reaches a whole food.

The food HUD shows the current bill per minute. Missing a payment triggers a
shortage until food returns. New military training is refused and prepaid
queues continue. Attack cooldowns progress at half speed during a shortage
and resume normal speed when food is credited. Missed whole-food payments
are forgiven.

A training button says what one unit eats a minute, and what the five of a
Shift click eat. While the army eats more than came in during the last minute,
the food in the top bar says how long the stock lasts (`food_lasts` in the
client's `hud/header.rs`); it says nothing when that is a day or more.

## Wood upkeep of buildings

A building is free for 60 minutes of game time after its completion, then costs
2 % of its own wood price a minute (#2586), taken each game second in whole wood.
Free for ever are houses, mills, lumber and mining camps, a civilisation's own
drop-off, farms and fish traps, walls, gates, roads, bridges, foundations and
buildings without a wood price. A captured or upgraded building keeps its age.

Upkeep never takes the last 100 wood, so a farm or a camp can always be laid.
Below that the missing wood is forgiven, but the buildings that cost upkeep,
except Town Centers, train and research at half speed until the bill has been
paid in full for ten seconds. The bill is one sum a player
(`economy/state/wood.rs`); Stewards subtract a minute of it from the wood they
compare with the other resources, and the AI players put one more villager on
wood for each 14 of it.

## Dark Age buildings

Every building value lives in one table,
[`BUILDING_RULES`](../crates/simulation/src/game_world/economy/buildings.rs)
(cost, build seconds, hit points, size, line of sight, accepted
resources, trainable units, requirement). Fix a number there and the rules,
tests and wire follow. Values are Age of Empires II: Definitive Edition's.

| Building | Cost | Time | HP | Size | Role |
|---|---|---|---|---|---|
| House | 25 wood | 25 s | 550 | 2x2 | Residential building |
| Lumber Camp | 100 wood | 35 s | 600 | 2x2 | wood drop-off |
| Mining Camp | 100 wood | 35 s | 600 | 2x2 | gold and stone drop-off |
| Mill | 100 wood | 35 s | 600 | 2x2 | food drop-off |
| Farm | 60 wood | 15 s | 480 | 5x5 | 140 food, needs a Mill, walked on |
| Barracks | 175 wood | 50 s | 1200 | 3x3 | infantry training queue |
| Palisade Wall | 2 wood a tile | 6 s a tile | 250 | 1x1 | blocks movement |
| Outpost | 25 wood, 5 stone | 15 s | 500 | 1x1 | line of sight 20 |
| Stone Wall (Feudal) | 5 stone a tile | 5 s a tile | 1800 | 1x1 | blocks movement, armour 8/10 |
| Stone Gate (Feudal) | 30 stone | 70 s | 2750 | 4x1 | opens for its owner, armour 6/6 |

Build and BuildWall orders name villagers and a tile. The server validates the
footprint (every tile explored by the owner, inside the map, passable, free of resources, units and buildings),
the owner, the requirement and the cost, then charges the cost and creates a
foundation (`ConstructionState::UnderConstruction`, hp 1 growing with progress).
A foundation blocks movement like the finished building (a farm never does).
An untouched foundation gives no sight, though its owner still knows it exists.
Sight starts with the first builder's work and grows with construction progress
to the building's LOS (radius rounded up to whole tiles). Fog toggles and LOS
research use the same rule. Orders on never-seen ground return
`RejectedUnexploredPlacement`; explored grey fog permits placement.
Farm builders report the authoritative `Seeding` task and use the DE seed
animation while working; other construction and repairs report `Building`.
Approaching workers keep their movement task.
Builders walk to a tile beside it; each tick the foundation gains `builders + 2`
of `3 x base seconds x tick rate` work, the AoE II rule `base x 3 / (n + 2)`: one
builder takes the base time, three take three fifths of it. On completion, builders follow their queued foundations first. A farm builder
then farms its completed farm; other builders seek the nearest unfinished owned
foundation within ten tiles of their position. Distance
is measured to the nearest footprint tile; ties use entity ID, and the nearest
four approaches are tried. Without another foundation, builders beside a new
camp or mill gather the nearest matching resource, and farm builders farm.
Holding Shift while placing keeps the same building armed and appends orders
(up to 32 pending foundations per builder). Each accepted foundation is charged
immediately; a refused placement leaves existing work and queues intact.
Releasing Shift, right-clicking, Escape, or losing window focus ends repeated
placement. Ghosts use the building sprite at half opacity, tinted red for an
invalid footprint; farms use their crop field and walls their segment sprites.
A Move order
abandons construction; `ConstructOrder` sends villagers back to an unfinished
foundation the player owns, at no charge. Cancelling a
foundation refunds the cost in proportion to the work not yet done (all of it
before any progress). One wall order (`BuildWallOrder` names a palisade or stone `kind`) lays at most 64
segments, all or none.

Population has no global gameplay ceiling. Completed owned Town Centers and
Houses support 5 each; Castles support 20. Foundations add no space. Destroying
housing removes its space without killing existing units. Space uses a saturating
32-bit sum; entity storage remains memory-bounded. Training needs a completed building
whose table lists the unit (`trainable_units`); the Barracks trains Militia
(50 food, 20 gold, 21 s, measured in the licensed DE dat; cancelling refunds both). A returning villager walks to the nearest completed
owned building that accepts its load (`nearest_dropoff`).

A farm holds 140 food from placement, but only a completed one can be worked,
by one villager standing on it (`UnitTask::Farming`). Farmers work at 0.53 food/s
against the farm's separate 0.40 food/s production; see the DAT audit in
[Feudal economy](economy/feudal.md#technologies). It
returns each 10-food load to the nearest food drop-off, and when the 140th
unit is delivered the farm building is removed unless a reseed is prepaid. A farm
with no food left is also removed when its farmer is ordered away (Move, build,
farm or gather) before delivering; a farm with food left stays workable.
An owned completed Mill holds up to 99 prepaid reseeds. Add pays the Farm's
60 wood cost immediately; remove refunds it. After delivering the final load,
the same farmer consumes one entry from the nearest owned Mill with a queue,
rebuilds the farm in place over the normal 15 seconds, then resumes farming.
This completion follows the same farm-first rule: nearby foundations cannot
take the farmer away and interrupt subsequent prepaid reseeds. The queue remains
finite and consumes exactly one prepaid entry per rebuild.
The rebuilt farm uses the owner's current farm-food technology. Destroying a
Mill loses its unused queue. The Mill panel displays the server's queue count
and add/remove availability; `FarmReseedOrder` and `farm_reseeds` carry it over
the ordinary authenticated protocol and reconnect snapshots.
Per-tick job work scales with active builders and gatherers. Slot lookups are
indexed; replacement keeps the ten-tile (twenty for trees), 1,024-flood-tile and eight-node bounds
(at most eight perimeter admissions per node).
Simultaneous construction completions collect builder memberships once, rather
than scanning every builder per completed site. Synthetic tests cover 100 seats'
20,000 reservations and 20,000 completion memberships; they do not qualify full
RTS performance or dedicated hardware.

Wire: `BuildOrder`, `BuildWallOrder`, `ConstructOrder`, `CancelConstructionOrder` and
`FarmOrder`;
each building state carries `construction`, `progress_permille`, `hp`, `max_hp`,
`los` and `food_remaining`; `UnitTask` gains `Building` and `Farming`. Hit
points are authoritative state for the combat track to change.

Auto-scout is a per-cavalry toggle. Built-in cavalry lines qualify by kind;
imported units qualify by their DE unit class (12, 36 or 47), so Steppe Lancers
and Camel Scouts qualify too. The server sends each unit's `can_auto_scout`
flag, and the client button and the order check both use it.
A scout rides from goal to goal on the border of the known land and chooses the next one a tile before it
arrives, so it does not stop. It reads map regions (connected ground of a 32×32 chunk) in the order a walk
reaches them and weighs the way, how much is dark round the goal (a crumb counts as 32 tiles farther), 48 tiles
of distance to the goals of the player's other scouts, and 12 tiles for turning back. Tiles it cannot see are never
goals; whether a half-known chunk is connected is read from the map, as every move order does. A scout begins
to search on its own tick, one in a quarter of a second (at once in or after a ride or a hit), and reads 32 regions a tick.
When it finds nothing, that answers its other scouts on the same land for 20 seconds. A ride that ended early, or did not get on for ten seconds, is not tried again for a minute. A hit scout neither fights nor stops: it rides on
another way and keeps 14 tiles off that place for 90 seconds. When only such ground is left it leaves the danger
and waits, looking again every 20 seconds. With no dark ground in reach it waits 20 seconds too, as a way may have
opened behind its search; after a second such search it is idle and looks again after 40, then every 80 seconds.
Move, Stop, attack, death and removal clear the toggle and its search memory; card and button show all this.

Start activation also surveys the whole map on a bounded coarse lattice,
ranking connected sampled lowlands before elevation and centre distance.
On low-relief maps, an already certified inland center can return early after
an elevation-only survey of the same whole-map lattice. Its resource-aware
clearance, reachable-area and exit certificates remain mandatory. Mountainous
maps retain the connected lowland search.
Shore avoidance, gentle slopes and reachable area relax in stages; every
returned start remains the center of a resource-aware clear area of at least
5×5 tiles. A cancellable exact fallback checks at most every possible 4×4
origin, requiring that clearance and room beside the footprint for units. The
coarse lattice is a preference, not a claim of a certified route between samples.

Natural ore patches use one jittered cluster per 384×192 tiles for gold and
192×96 for stone (at most eight candidates per cell, before terrain/access
filtering). A quarter of the gold cells have no patch; the others hold 2–4
tiles, since gold never runs out (#2112);
forage and stone patches hold 4–8. Each gold tile takes five miners
(`GOLD_MINERS_PER_TILE`); a sixth is sent to a free gold tile nearby or refused the order.
Decorative rocks retain relief influence, with less lowland dirt
clutter and small loose-rock art; they carry no resources. Every live
resource blocks navigation; gathering stands beside it, and a zero remaining
amount removes the sprite and collision, including after reconnect.

Source river station intervals are not crossing evidence. Rendered river
water is impassable; no bridge or ford is inferred from those intervals.

## Technologies and ages

Every technology lives in one table,
[`TECH_RULES`](../crates/simulation/src/game_world/research/table.rs): the
researching building, cost, seconds, requirement and effect. A player's `age`
(Dark, Feudal) and `researched` bitset (`1 << tech`) are player state on the wire;
technology entries carry their identity and ticks in the production queue.

| Tech | Building | Cost | Time | Effect |
|---|---|---|---|---|
| Loom | Town Center | 50 gold | 25 s | villagers +15 HP, +1 melee and +2 pierce armour |
| Town Watch | Town Center | 75 food | 25 s | requires Feudal; building line of sight +4 (`los`) |
| Feudal Age | Town Center | 500 food | 130 s | age becomes Feudal; needs 2 completed types of Barracks, Mill, Lumber Camp, Mining Camp |

Research checks age, completed technology prerequisites, required buildings,
the shared queue limit and available resources when accepted. A technology can
be queued only once per player, even when several buildings offer it.
Cancelling it releases the reservation and refunds its cost.
Houses, walls and outposts never count for the Feudal
Age; Docks count alongside the other economic and military buildings. Loom raises `max_hp` and
`hp` together, so a damaged villager keeps the damage taken; new villagers
start with it, and `GameWorld::unit_armour` adds it to the combat table's armour.
Town Watch raises `los` of existing and later buildings. Feudal unlocks the buildings and economy technologies described in
[Feudal economy](economy/feudal.md). Work per tick is bounded by the building count.

Dark Age building melee/pierce armour from AoE II DE: House -2/7; Mill,
Lumber Camp, Mining Camp and Barracks 0/7; Palisade Wall 2/5; Outpost and
Farm 0/0. Town Center remains 3/5. Negative melee armour increases damage.
## Wildlife and hunting

`WILDLIFE_RULES` in `game_world/wildlife/table.rs` is the animal data table:
sheep 7 HP / 100 food, deer 5 / 140, boar 75 / 340 / 7 attack,
wolf 25 HP / 3 attack / no food. Shepherds gather at 0.33 food/second;
hunters at 0.41, compared with foragers' 0.31. These are the DE values used
by this implementation; no original game assets are needed.

`HuntOrder { unit_ids, animal_id }` assigns owned living villagers. Hunting
uses 3 damage with a two-second period, at one tile for sheep and four tiles
for bow hunting. A new command
replaces the hunt. Death cancels the worker's job. Dead animals keep a body
for one second, then remain carcasses. Hunters automatically gather their
food and deliver ten-food loads through the normal reachable food drop-off
selection: owned completed Town Centers or Mills only. Sheep use Shepherding;
other animals use Hunting. Unattended carcasses decay at 0.25 food/second
(sheep/deer) or 0.40 (boar). A worker assigned to the carcass, including its
return trip, keeps it attended; decay resumes when the last job is cancelled.

Neutral sheep convert within two tiles to the nearest living unit's player;
ties use player then entity id. Owned sheep stay owned. Deer flee within
four tiles at 1.0 tile/second, versus villagers' 0.8. Boar retaliate against
the last villager to hit them and stop chasing beyond eight tiles of home.
Wolves acquire villagers within six tiles. Movement is fixed point and tests
terrain, diagonal crossings and building collision; animals do not block tiles.
Animal acquisition uses distance without occlusion. Its `sight_tiles` is an AI
range, separate from the unit's fog `los_tiles`. Hunt targets are explicit;
combat AttackOrder targets live units, buildings and animals. Owned sheep
accept MoveOrder for herding.

The map generator has no animal hooks. Village initialization therefore places
a seeded local kit: either eight sheep, three boar and six deer or seven sheep,
four boar and four deer. The two kits contain 2,660 or 2,620 food, plus
one wolf. Sheep spawn 3–6 tiles from the TC center, boar/deer 9–15 and wolves
16–20. Herds use irregular noise-ranked positions around seeded anchors. All
animals must lie in the TC's connected land region, so water, cliffs and sealed
forest pockets cannot hide a start herd. Constrained starts may omit animals
when their distance band has no free reachable tile. Each start places its
founding wildlife before filling the extra boar and deer slots. Those extra
animals and newborns have their own sequence of entity IDs, so recruiting
animals does not change the order in which units and buildings get IDs.

Herds recover to the number placed at the start. A surviving deer herd has
one birth every four game minutes, sheep every five and boar every six. A
newborn needs a free tile beside a survivor and inherits its herd. An empty
herd is gone permanently. Save files preserve both members and deadlines.
Births and tree regrowth leave building footprints, work and arrival
reservations, and the exit ring around training and garrison buildings free.
Planned foundations reserve their exits too.

A forest can be cleared while villagers work it. Regrowth can begin at
least ten game minutes after the last tree falls in the patch. Gathering
and return trips suspend growth throughout the original patch. A cut tile
needs a living cardinal neighbor to return. A new tree starts with 10 wood
and gains up to 10 every two game minutes. It can seed the next edge of the
original footprint. Occupied or reserved ground defers the first growth
stage. A fully cleared patch cannot seed itself. Standalone resource
overlays preserve the remaining time, and full saves rescale it when the
server tick rate changes.

Live animals occupy an eight-tile spatial index. Each tick probes a fixed
neighborhood around living units and advances only candidate animals and
active chases/flights (including target cleanup), plus bounded hunt jobs (80).
Distant idle animals add no tick work, verified
with equal counters for 10 and 1,000 distant sheep. Carcass lifecycle/decay uses
an ordered due-time index, so only due carcasses are visited. Storage is capped
at 4,096 animals. Replay hashes include animal state, cooldowns, fractional
movement/decay, due times and hunt jobs.

The appended `WildlifeState` wire variant carries the complete, bounded animal
set for the subscription region at its revision and tick; it replaces the
previous set, including removals on panning. Subscribe/resync always sends it;
ticks send it when that set changes. `HuntOrder` and worker task variants are
appended, preserving existing enum indexes and golden fixtures. The headless
wire scenario writes `.cache/wildlife/scenario.log`. The client uses the current
[native unit and wildlife animations](assets/units.md) for combat and hunting.

Fog is authoritative player knowledge; see [fog of war](fog-of-war.md) for
storage, observation rules, wire bounds and source values.
Dark Age [fishing](fishing.md) adds shore/deep fish, the Dock and naval Fishing
Ships. The local DAT sources, rates, bounded water routing, append-only wire
values and reproducible coast scenario are documented there.

## Feudal economy and buildings

[Feudal rules and sources](economy/feudal.md) lists the DE building stats,
economy research, age gating, age-up art, the accelerated local demo and limits.
The [Feudal military](military.md) adds rosters, attack classes, delayed ranged
hits, Blacksmith equipment and native unit/projectile art.

Hunters and shepherds reuse the ten-tile replacement radius after exhausting
an animal, including after returning food when its carcass has disappeared.
Shepherds choose owned sheep; hunters choose deer or boar, alive or as carcasses.
They use the existing wildlife cell index, rank by squared distance then entity
identity, and never switch to berries or other food professions. Carcasses stay
indexed until removed; only visible prey or owned sheep can be selected. The
simulation reports local search cell/candidate counts in `WildlifeStats`.

The [Castle Age](economy/castle.md) adds the next generic age, defensive Castle,
Monastery, University, Siege Workshop, unit lines, economic and military research,
local deterministic splash, healing and Ballistics.
The [Imperial Age](economy/imperial.md) completes the generic tech tree with
Champion, Halberdier, Arbalester, Paladin, Hussar, Siege Ram and Onager lines,
the third Blacksmith tier and three economy upgrades.
[Generic technologies](economy/generic-techs.md) add the remaining Barracks,
Archery Range, Stable, University, Monastery, Castle and Market research, and
Monk conversion.

The [Steward](economy/steward.md) is trained at a Town Center and has a fixed
home zone within 100 walking tiles. It builds Houses before population space runs out.

## Defensive Vassal

Garrison a Vassal in an owned Castle to plan defenses and infrastructure in
its territory. The Vassal can recruit up to 20 idle own military units.
General army members and manually commanded soldiers stay out of recruitment.

The Vassal pays for a bounded pipeline of foundations while preserving 200
food, 200 wood, 100 gold, and 200 stone. Far-view land placement uses the same
shared construction queue. It prefers nearby idle villagers and can borrow
unloaded Steward gatherers, preserving their resource job for after construction.
The queue adds builders up to half the player's living villagers and borrows
at most a quarter from active gathering. It allows one builder for small
villages. It counts far-view Farm foundations toward the construction limit
and lets Stewards seed their other farms while those slots are full. Remaining
work sets the number requested for each site. Owner orders using explicitly
selected builders take precedence.

The Castle panel shows planned, current, and finished work, along with how
many defenders in each squad are holding, moving, or attacking. Pausing stops
new placement while shared builders finish foundations already paid for.
Upgraded towers still serve their sites, and a replan keeps paid work available.
Visible enemies inside the 100-walking-tile zone raise an alert. Its defenders
engage them. Friendly Generals within 32 tiles of the Castle respond when a
land path to the threat is confirmed. Once the threat leaves, surviving
Generals resume their saved march or return to their previous position.
A newer owner march or stop takes precedence.

## Roads

Roads are Dark Age dirt tracks: 1 wood per tile, two seconds for one villager,
100 HP, no collision. Drag a line (up to 64 tiles), as for walls; Shift appends
construction. Every tile must be explored, walkable and free of structures or
resources. The whole line is validated before spending. Completed tiles give
all land units, including enemies, 60% more movement speed while their centres
occupy the tile; a group takes the pace of the tile under its anchor. Land
nobody watches gives the same. Foundations and demolished roads give no bonus.
Marches of soldiers, and trips of villagers and traders over 12 tiles, go by a
road when the way to it, along it and on from it takes less time than the way
without it. An empty road index skips tile lookups.

The close view paints the pack's native dirt sheet into the shared terrain;
the far map's F6 Roads & bridges layer shows known roads and crossings. Vassals
plan a connected trunk from the Castle to Town Centers, production buildings,
camps and gates. Route searches resume in bounded work slices. Where the
trunk needs a river crossing, the bridge foundation enters the shared
construction queue before its approach roads.
