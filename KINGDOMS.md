## Kingdoms and deals

Each realm starts with one King. His death defeats the realm. A seated King's
Town Center or Castle is the capital. Away from a seat he has no capital.
After three continuous minutes away he is in exile until seated again.

An enemy hit captures a completed Town Center or Castle at half health or
below. A King, Governor, Steward or Vassal inside holds it until zero health unless the King
is in exile. The domain changes hands. Capture of the capital or last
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
