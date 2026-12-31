## Kingdoms and deals

Each realm starts with one King. His death defeats the realm. A seated King's
Town Center or Castle is the capital. Away from a seat he has no capital.
After three continuous minutes away he is in exile until seated again.

Hits never hand a completed Town Center or Castle over, and at zero health it
is destroyed. To take one, keep soldiers within 10 tiles of it for 20 seconds
with none of its owner's or a rival's soldiers there. That works at half health
or less, or at a quarter or less when a King or manager is inside and the King
is not in exile. A seat above half health is never taken. A taken seat brings
its domain. Below a quarter health soldiers stop shooting it while it can still
be taken; after 30 seconds in which nobody can take it they shoot again. Programs
cannot order a raze. A ruin below a quarter with no manager, defender or repair
burns down, except a realm's last one. Capture of the capital or last
completed seat kills the King and transfers the kingdom to the conqueror.
Governors manage provinces and can found Town Centers and set resource shares.

World::king() reports the King and capital or the tick exile begins.
Directed diplomacy requires contact. World::met_realms() lists contacts oldest first. In events, what='met' names the other realm in by.
World::diplomacy() includes deals and truces. Order::Deal supports offers,
counteroffers, acceptance, refusal and withdrawal. Either side can exchange
resources and land (domains or provinces). Terms can set a mutual stance
and a timed truce. During a truce the two realms cannot attack each other.
Related programs cannot make deals or ally. The orders table records Deal orders.

The events table records seat_captured, manager_killed, king_killed and
kingdom_taken against the losing player. In units, inside is the building ID
of a garrisoned unit. A game minute is 600 ticks.
