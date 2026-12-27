//! A town that shoots back. Every roof has its own alarm: where raiders come near, Villagers of the
//! neighbourhood go in before contact, for each of them is an arrow, and nobody is brought back to
//! the field while a blade stands there. A roof that was full or could not be reached is not asked
//! again for a while: 440 orders for four full houses were counted elsewhere (r3_143).
//! (After the guard of r3_137.)
use super::{Ai, Ask, Turn, dangerous, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, CommandResult, EntityId, Order, TileCoord, Unit, UnitKind as U,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Shelter {
    /// Villagers on their way to a roof: which one, and until when.
    runners: BTreeMap<EntityId, (EntityId, u64)>,
    /// Roofs that let nobody out before, and roofs that take nobody before.
    safe: BTreeMap<EntityId, u64>,
    shut: BTreeMap<EntityId, u64>,
    /// Villagers walking away, and until when nobody calls them.
    escape: BTreeMap<EntityId, u64>,
}

impl Ai {
    pub(super) fn roof_refused(&mut self, roof: EntityId, result: CommandResult, now: u64, hz: u64) {
        let wait = if result == CommandResult::RejectedUnreachable { 40 } else { 9 };
        self.shelter.shut.insert(roof, now + wait * hz);
        self.shelter.runners.retain(|_, (id, _)| *id != roof);
    }

    pub(super) fn refuge(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        foes: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let (now, hz) = (turn.now, turn.hz);
        let here: BTreeSet<EntityId> = villagers.iter().map(Unit::id).collect();
        let guard = &mut self.shelter;
        guard.escape.retain(|_, t| *t > now);
        guard.shut.retain(|_, t| *t > now);
        guard.runners.retain(|id, (_, t)| *t > now && here.contains(id));
        busy.extend(guard.runners.keys().copied());
        busy.extend(guard.escape.keys().copied());
        // Scouts who ride in pairs, or where somebody just died, are raiders too (r3_109).
        let bled = !self.worker_losses.is_empty();
        let blades: Vec<TileCoord> = foes
            .iter()
            .filter(|e| dangerous(turn.world, e) || (bled && e.is_military()))
            .map(Unit::tile)
            .take(200)
            .collect();
        let mut places: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
            })
            .collect();
        // The strongest threatened roof is filled first.
        places.sort_by_key(|b| match b.kind() {
            B::Castle => 0,
            B::TownCenter => 1,
            _ => 2,
        });
        let guards: Vec<TileCoord> = if blades.is_empty() {
            Vec::new()
        } else {
            turn.world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::tile).collect()
        };
        let mut room: Vec<(EntityId, TileCoord, usize, usize)> = Vec::new();
        for b in places {
            let at = b.center();
            let threat = blades.iter().filter(|e| near(**e, at, 16)).take(30).count();
            let inside = b.garrison().iter().filter(|g| g.kind == U::Villager).count();
            if threat > 0 {
                self.shelter.safe.insert(b.id(), now + 6 * hz);
            } else if inside > 0
                && self.shelter.safe.get(&b.id()).is_none_or(|t| *t < now)
                && turn.sent < 26
            {
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other("work"));
                self.shelter.safe.insert(b.id(), now + 5 * hz);
            }
            if blades.is_empty() || self.shelter.shut.contains_key(&b.id()) {
                continue;
            }
            let coming = self.shelter.runners.values().filter(|(id, _)| *id == b.id()).count();
            let occupied = b.garrison().len() + coming;
            let mut free = usize::from(b.garrison_capacity()).saturating_sub(occupied);
            // Our men are there and more than they are: work goes on.
            let held = guards.iter().filter(|g| near(**g, at, 16)).count() > threat + threat / 2 + 2;
            if threat > 1 && !held && free > 0 && turn.sent < 24 {
                let arrows: usize = match b.kind() {
                    B::Castle => 16,
                    B::TownCenter => 10,
                    _ => 5,
                };
                let n = free.min(arrows.min(2 + threat * 2).saturating_sub(occupied));
                let mut hands: Vec<(i64, EntityId)> = villagers
                    .iter()
                    .filter(|v| near(v.tile(), at, 11) && !busy.contains(&v.id()))
                    .map(|v| (distance_squared(v.tile(), at), v.id()))
                    .collect();
                hands.sort_unstable();
                let units: Vec<EntityId> = hands.into_iter().take(n).map(|p| p.1).collect();
                if !units.is_empty() {
                    free -= units.len();
                    for id in &units {
                        busy.insert(*id);
                        self.shelter.runners.insert(*id, (b.id(), now + 15 * hz));
                    }
                    let order = Order::GarrisonSelection { units, building: b.id() };
                    self.send(turn, order, Ask::Roof(b.id()));
                }
            }
            room.push((b.id(), at, free, threat));
        }
        if blades.is_empty() {
            return;
        }
        let mut under: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut away: Vec<(EntityId, TileCoord)> = Vec::new();
        for v in villagers {
            let at = v.tile();
            if busy.contains(&v.id()) {
                continue;
            }
            let threats = blades.iter().filter(|e| near(**e, at, 8)).count();
            if threats == 0 || guards.iter().filter(|g| near(**g, at, 9)).count() > threats {
                continue;
            }
            self.start.menaced = now;
            self.start.raid_at = Some(at);
            let enemy = blades
                .iter()
                .min_by_key(|e| (distance_squared(**e, at), **e))
                .copied()
                .unwrap_or(at);
            let roof = room
                .iter_mut()
                .filter(|(_, r, n, _)| {
                    // Not past the blades: whoever runs through them never arrives.
                    *n > 0 && near(*r, at, 24) && !near(*r, enemy, 3)
                })
                .min_by_key(|(id, r, _, n)| (distance_squared(*r, at) + *n as i64 * 2, *id));
            if let Some((id, _, left, _)) = roof {
                *left -= 1;
                busy.insert(v.id());
                self.shelter.runners.insert(v.id(), (*id, now + 22 * hz));
                under.entry(*id).or_default().push(v.id());
            } else {
                // No roof: away from the blades, to another town of ours if one is quiet.
                let goal = room
                    .iter()
                    .filter(|(_, r, _, n)| {
                        *n == 0 && near(*r, at, 60) && distance_squared(*r, enemy) > distance_squared(*r, at)
                    })
                    .min_by_key(|(id, r, _, _)| (distance_squared(*r, at), *id))
                    .map_or_else(|| toward(at, enemy, -12), |(_, r, _, _)| *r);
                away.push((v.id(), goal));
            }
        }
        for (building, units) in under {
            self.send(turn, Order::GarrisonSelection { units, building }, Ask::Roof(building));
        }
        // Villagers take no formation order (r3_141): each one is told for himself.
        for (unit, goal) in away.into_iter().take(12) {
            busy.insert(unit);
            self.shelter.escape.insert(unit, now + 6 * hz);
            let to = self.standable(turn.world, if near(goal, home, 3) { toward(home, goal, 5) } else { goal });
            self.send(turn, Order::Move { unit, to }, Ask::Goal(to));
        }
    }
}
