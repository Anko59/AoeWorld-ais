# Village economy

Open the [village controls](village-interface.md) to train villagers, build
drop-off sites and set orders. Keep the Town Center queue clear before
advancing. Build two different qualifying building types for each age.

- [Feudal](economy/feudal.md) unlocks the Market and Blacksmith.
- [Castle](economy/castle.md) lets you train a [Steward](economy/steward.md)
  to run a town and a [Captain](gameplay/captain.md) to lead soldiers.
- [Imperial](economy/imperial.md) opens the last upgrades.
- On a river, try [bank fishing](fishing.md) or build a [Dock](navy.md).

## Military food upkeep

Check the food bill per minute in the HUD before expanding your army.
A shortage stops new military training and halves attack cooldown progress.
Prepaid queues continue. Restore deliveries before ordering reinforcements.

## Wood upkeep of buildings

Budget wood for buildings over an hour old. Keep extra wood for repairs,
farms and replacement drop-off sites.

## Roads and bridges

Drag a line of up to 64 explored, clear tiles. Shift appends construction.
A finished road speeds up land units on it, including enemy troops.

Drag between two explored banks to build a bridge. With an Engineer in
the founding crew, the bridge is wooden. Villagers alone and orders placed
without builders start stone bridges. Changing builders and repairing a
bridge preserve the material. Both cost 25 wood and 5 stone per water tile
and have 1,200 HP. Use the F6 Roads & bridges layer to inspect crossings.

## Technology prices

A technology costs the source's price in the Dark and Feudal Ages, four times
it in the Castle Age and twelve times it in the Imperial Age, whatever the size
of the realm. Age advances, Spies and research times are unchanged. The one
rule is `TechRules::priced`, which every row of the `Catalogue` passes. A
civilisation's discounts and the neighbour discount then apply to that price.
The score still counts the source's price. A civilisation's technology whose
effects the game does not apply is not offered.

## Production queue

Clear a blocked training queue by adding housing or freeing an exit tile.
Cancel an entry to refund its original cost. In Rust, send `Order::CancelProduction`
with the building ID and the entry ID from its production queue. Set `batch` to
`false` for one entry or `true` for up to five matching waiting units.

## Defensive Vassal

Garrison a Vassal in an owned Castle to build defences and roads. Leave
some soldiers idle if you want the Vassal to recruit them. A Captain's
soldiers and manually commanded units keep their orders.

## Wildlife

[Regional wildlife](assets/wildlife.md) varies with the habitat of each herd.
Lead owned livestock with a move order. Villagers use bows to hunt game.
The arrow deals damage on impact. Defensive quarry fights back.
