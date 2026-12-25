use super::{Ai, Ask, Turn, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind,
    WorldPosition, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct Refuge {
    incoming: BTreeMap<EntityId, (EntityId, u64)>,
    unsafe_until: BTreeMap<EntityId, u64>,
    fleeing: BTreeMap<EntityId, u64>,
}

impl Ai {
    pub(super) fn shelter_workers(
        &mut self,
        turn: &mut Turn<'_>,
        workers: &[Unit],
        buildings: &[Building],
        enemies: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let shelters: Vec<_> = buildings.iter().filter(|b| b.complete()
            && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep))
            .collect();
        let occupants: BTreeSet<_> = shelters.iter().flat_map(|b| b.garrison()).map(|g| g.id).collect();
        self.refuge.incoming.retain(|id, (_, until)| *until > turn.now && !occupants.contains(id));
        self.refuge.fleeing.retain(|_, until| *until > turn.now);
        busy.extend(self.refuge.incoming.keys().copied());
        busy.extend(self.refuge.fleeing.keys().copied());
        if !self.due("refuge", turn.now, 3 * turn.hz) {
            return;
        }

        let raiders: Vec<_> = enemies.iter().filter(|e| e.alive() && e.is_military()
            && !rules::unit_profile(e.kind()).naval).collect();
        let mut free = BTreeMap::new();
        for shelter in &shelters {
            let id = shelter.id();
            let at = shelter.center();
            let near_raid = raiders.iter().filter(|e| near(e.tile(), at, 13)).count();
            if near_raid >= 2 {
                self.refuge.unsafe_until.insert(id, turn.now + 15 * turn.hz);
            } else if shelter.garrison().iter().any(|g| g.kind == UnitKind::Villager)
                && self.refuge.unsafe_until.get(&id).is_none_or(|until| *until <= turn.now)
            {
                self.send(turn, Order::BackToWork { building: id }, Ask::Other("back to work"));
            }
            let reserved = self.refuge.incoming.values().filter(|(b, _)| *b == id).count();
            let capacity = usize::from(shelter.garrison_capacity());
            free.insert(id, capacity.saturating_sub(shelter.garrison().len() + reserved + 2));
        }
        self.refuge.unsafe_until.retain(|_, until| *until > turn.now);
        if raiders.len() < 2 {
            return;
        }

        let mut exposed = Vec::new();
        for v in workers.iter().filter(|v| v.alive() && !busy.contains(&v.id())) {
            let at = v.tile();
            let there = raiders.iter().filter(|e| near(e.tile(), at, 8));
            let Some(first) = there.clone().min_by_key(|e| (distance_squared(at, e.tile()), e.id())) else { continue };
            let threats = there.count();
            if threats >= 2 || v.health() < 0.7 && raiders.iter().any(|e| near(e.tile(), at, 3)) {
                exposed.push((v.state.hp, v.id(), at, first.tile()));
            }
        }
        exposed.sort_unstable();
        let mut groups = BTreeMap::<EntityId, Vec<EntityId>>::new();
        let mut retreats = BTreeMap::<TileCoord, Vec<EntityId>>::new();
        for (_, unit, at, threat) in exposed.into_iter().take(24) {
            let mut roofs: Vec<_> = shelters.iter().filter(|b| free[&b.id()] > 0
                && u32::from(b.state.hp) * 3 > u32::from(b.state.max_hp) && near(at, b.center(), 13)).collect();
            roofs.sort_by_key(|b| (distance_squared(at, b.center()), b.id()));
            let roof = roofs.into_iter().take(3)
                .find(|b| self.standable_from(turn.world, b.center(), Some(at)).is_some());
            if let Some(roof) = roof {
                *free.get_mut(&roof.id()).unwrap() -= 1;
                groups.entry(roof.id()).or_default().push(unit);
                self.refuge.unsafe_until.insert(roof.id(), turn.now + 16 * turn.hz);
                self.refuge.incoming.insert(unit, (roof.id(), turn.now + 13 * turn.hz));
                busy.insert(unit);
                continue;
            }
            let fallback = shelters.iter()
                .filter(|b| raiders.iter().all(|e| !near(e.tile(), b.center(), 12)))
                .map(|b| b.center()).min_by_key(|t| (distance_squared(*t, at), *t))
                .unwrap_or_else(|| toward(at, threat, -13));
            let rally = TileCoord::new(fallback.x.div_euclid(5) * 5 + 2, fallback.y.div_euclid(5) * 5 + 2);
            if let Some(to) = self.standable_from(turn.world, rally, Some(at)) {
                retreats.entry(to).or_default().push(unit);
                self.refuge.fleeing.insert(unit, turn.now + 12 * turn.hz);
                busy.insert(unit);
            }
        }
        for (building, units) in groups {
            self.send(turn, Order::GarrisonSelection { units, building }, Ask::Other("worker refuge"));
        }
        for (to, units) in retreats {
            if let Ok(to) = WorldPosition::from_tile_center(to) {
                self.send(turn, Order::MoveSelection { units, formation: Formation::Line, to,
                    queued: false, attack_move: false }, Ask::Other("worker retreat"));
            }
        }
    }

    pub(super) fn reserving_shelters(&self) -> bool {
        !self.refuge.incoming.is_empty()
    }
}
