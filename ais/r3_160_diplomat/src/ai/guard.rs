//! Defend the town where the enemy actually is. Each roof has a local
//! alarm. Send groups there before contact, including healthy workers
//! who can turn the nearest Town Center into an eleven-arrow battery.
use super::{Ai, Ask, Grid, Turn, dangerous, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind as U,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Harvest {
    runners: BTreeMap<EntityId, (EntityId, u64)>,
    safe: BTreeMap<EntityId, u64>,
    escape: BTreeMap<EntityId, u64>,
}

impl Ai {
    pub(super) fn refuge(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let view = turn.view;
        let (now, hz) = (turn.now, turn.hz);
        let guards = &mut self.harvest;
        guards.escape.retain(|_, t| *t > now);
        guards.runners.retain(|id, (_, t)| {
            *t > now && villagers.binary_search_by_key(id, Unit::id).is_ok()
        });
        busy.extend(guards.runners.keys().copied());
        busy.extend(guards.escape.keys().copied());
        let blades: Vec<_> = view.foes.iter().filter(|e| dangerous(turn.world, e))
            .map(Unit::tile).collect();
        let mut places: Vec<_> = buildings.iter()
            .filter(|b| b.complete() && matches!(b.kind(),
                B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep))
            .collect();
        // Shoot from the strongest threatened shelter first.
        places.sort_by_key(|b| match b.kind() {
            B::Castle => 0, B::TownCenter => 1, _ => 2,
        });
        let mut room = Vec::new();
        for b in places {
            let at = b.center();
            let threat = blades.iter().filter(|e| near(**e, at, 16)).take(20).count();
            let inside = b.garrison().iter().filter(|g| g.kind == U::Villager).count();
            if threat == 0 && inside > 0
                && self.harvest.safe.get(&b.id()).is_none_or(|t| *t < now)
                && turn.sent < 22
            {
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other("work"));
                self.harvest.safe.insert(b.id(), now + 5 * hz);
            }
            if threat > 0 {
                self.harvest.safe.insert(b.id(), now + 6 * hz);
            }
            if blades.is_empty() { continue; }
            let coming = self.harvest.runners.values().filter(|(id, _)| *id == b.id()).count();
            let occupied = b.garrison().len() + coming;
            let mut free = usize::from(b.garrison_capacity()).saturating_sub(occupied);
            if threat > 0 && free > 0 && turn.sent < 20 {
                let arrows: usize = match b.kind() {
                    B::Castle => 16, B::TownCenter => 10, _ => 5,
                };
                let n = free.min(arrows.min(2 + threat * 2).saturating_sub(occupied));
                let mut candidates: Vec<_> = villagers.iter()
                    .filter(|v| near(v.tile(), at, 11) && !busy.contains(&v.id()))
                    .map(|v| (distance_squared(v.tile(), at), v.id())).collect();
                candidates.sort_unstable();
                let units: Vec<_> = candidates.into_iter().take(n).map(|p| p.1).collect();
                if !units.is_empty() {
                    free -= units.len();
                    for &id in &units {
                        busy.insert(id);
                        self.harvest.runners.insert(id, (b.id(), now + 18 * hz));
                    }
                    self.send(turn, Order::GarrisonSelection { units, building: b.id() },
                        Ask::Other("shelter"));
                }
            }
            room.push((b.id(), at, free, threat));
        }
        if blades.is_empty() { return; }
        // Each villager asks the blades of his own square only, not every blade in the field.
        let index = Grid::new(10, blades.iter().copied());
        let mut shelter: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut flee: BTreeMap<TileCoord, Vec<EntityId>> = BTreeMap::new();
        for v in villagers {
            let p = v.tile();
            if busy.contains(&v.id()) { continue; }
            let Some(enemy) = index.nearest(p, 9) else { continue };
            self.start.menaced = now;
            self.start.raid_at = Some(p);
            if let Some((id, _, left, _)) = room.iter_mut()
                .filter(|(_, at, n, _)| *n > 0 && near(*at, p, 23))
                .min_by_key(|(_, at, _, n)| distance_squared(*at, p) + *n as i64 * 2)
            {
                *left -= 1;
                busy.insert(v.id());
                self.harvest.runners.insert(v.id(), (*id, now + 28 * hz));
                shelter.entry(*id).or_default().push(v.id());
            } else {
                // Pick a safe roof away from the attackers. Group escape orders
                // by destination so that a rush cannot exhaust the order budget.
                let dest = room.iter().filter(|(_, at, _, n)| *n == 0 && near(*at, p, 55)
                    && distance_squared(*at, enemy) > distance_squared(*at, p))
                    .min_by_key(|(_, at, _, _)| distance_squared(*at, p))
                    .map(|(_, at, _, _)| *at).unwrap_or_else(|| {
                        let rear = toward(home, enemy, -13);
                        TileCoord::new(rear.x.div_euclid(5)*5, rear.y.div_euclid(5)*5)
                    });
                busy.insert(v.id());
                flee.entry(dest).or_default().push(v.id());
            }
        }
        for (building, units) in shelter {
            self.send(turn, Order::GarrisonSelection { units, building }, Ask::Other("refuge"));
        }
        for (dest, group) in flee.into_iter().take(6) {
            let to = self.standable(turn.world, dest);
            for units in group.chunks(40) {
                for id in units { self.harvest.escape.insert(*id, now + 8 * hz); }
                self.send(turn, Order::MoveSelection { units: units.to_vec(), to: match aoe_sdk::WorldPosition::from_tile_center(to) { Ok(pos) => pos, Err(_) => continue },
                    queued: false, formation: aoe_sdk::Formation::Box, attack_move: false },
                    Ask::Goal(to));
            }
        }
    }
}
