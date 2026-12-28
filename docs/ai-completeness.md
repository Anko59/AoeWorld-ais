# What an AI can do and see

The aim: an AI program can do everything a human player can. This page compares what the browser can send and is
shown with what a program written on `aoe-sdk` can (compared by name against the wire messages on 2026-12-22, in
`crates/protocol/src/gameplay/commands.rs` and `gameplay.rs`). A new command or view for humans belongs in the SDK in the same change.

## Orders

| A human can | `aoe_sdk::Order` |
| --- | --- |
| move, queue moves, patrol, attack, attack-move, stop | `Move`, `MoveTo`, `QueueMove`, `Patrol`, `Attack`, `FormationMove`, `Stop` |
| one click for a whole selection | `MoveSelection`, `AttackSelection`, `GatherSelection`, `GarrisonSelection`, `DropOffSelection`, `Patrol`, `TrainBatch` |
| formations, stances, automatic scouting | `SetFormation`, `SetStance`, `AutoScout` |
| gather, farm, reseed, hunt | `Gather`, `Farm`, `FarmReseed`, `Hunt` |
| build, walls, bridges, help build, cancel | `Build`, `BuildWall`, `BuildBridge`, `Construct`, `CancelConstruction` |
| train, research, cancel, gather points | `Train`, `TrainBatch`, `Research`, `CancelProduction`, `SetRally` |
| delete own units and buildings | `Delete` |
| shelter, let out, Town Bell, back to work | `Garrison`, `Ungarrison`, `TownBell`, `BackToWork` |
| transports, relics | `Load`, `Unload`, `Relic` |
| Market, trade, tribute | `MarketBuy`, `MarketSell`, `MarketTrade`, `Trade`, `AlliedTrade`, `Tribute` |
| diplomacy, [deals](hierarchy/deals.md), chat, flares, allied victory | `Deal`, `Diplomacy`, `DiplomacyMessage`, `Chat`, `AlliedFlare`, `AlliedVictory` |
| Steward, Vassal, General, Governor, Abbot, Ranger | `Steward...`, `Vassal...`, `General...`, `Governor...`, `Abbot...`, `Ranger...` |

Trade Carts need a Market in another realm allied to yours or under a truce.
Trade Cogs need a Dock there. Without a partner they wait and earn nothing.

No order of a human is missing. The Rust SDK has them all; the Python binding lacks the group orders, Town Bell,
back to work, patrol, delete, chat, flares, trade with allies or truce partners, and allied victory.

Units, buildings and technologies are not a list of their own for AIs: `Train`, `Build` and `Research` take the same
`UnitKind`, `BuildingKind` and `Tech` as the game, `rules` has their costs and requirements, and
`World::civilisation` has what the realm's own civilisation changes.

## Sight

| A human sees | An AI |
| --- | --- |
| own units, visible units and buildings, remembered buildings | yes |
| animals, projectiles, resources with their amounts, fog, terrain and heights where explored | yes |
| relics, diplomacy, offers and truces, chat, flares, scoreboard, allied markets | yes |
| queued moves of its units | yes |
| **borders: whose land is where** (`Holdings`) | **no** |
| **where each Steward and Vassal works** (`OfficeZone`) | **no**; a unit names its Steward (`managed_by`) |
| **alerts of its managers** (`HierarchyAlerts`) | **no**; attacks are events, the rest must be worked out from the world |
| **the minimap's counts of units and buildings by area** (`Minimap`) | **no** |

An AI is sent its whole explored realm at once, a human only the part on screen. An AI has no pictures or sounds and does
not need them. It may give 100 orders per second of game time, a human 10.

Not checked: whether every order has been used by an AI in a real game. The four gaps of sight are open work.
