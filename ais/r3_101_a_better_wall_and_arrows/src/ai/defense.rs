//! Make the town itself fight: nearby soldiers man threatened roofs, then come out when quiet.
//! Approaching soldiers reserve their places, so a crowd never repeats GarrisonFull orders.
use super::{Ai, Ask, Turn, dangerous, near};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, Unit, UnitKind as U, UnitTask};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Defense {
    entering: BTreeMap<EntityId, (EntityId, u64)>,
    quiet: BTreeMap<EntityId, u64>,
    repairs: BTreeMap<EntityId, u64>,
}

fn roof(kind: B) -> bool {
    kind.is_tower() || matches!(kind, B::TownCenter | B::Castle)
}

impl Ai {
    pub fn man_roofs(
        &mut self,
        turn: &mut Turn<'_>,
        workers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("manned roofs", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        self.defense.entering.retain(|id, (_, until)| {
            *until > turn.now && world.unit(*id).is_some_and(|u| u.alive())
        });
        busy.extend(self.defense.entering.keys().copied());
        self.defense.repairs.retain(|_, until| *until > turn.now);
        let roofs: Vec<&Building> =
            buildings.iter().filter(|b| b.complete() && roof(b.kind())).collect();
        let enemies: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|e| {
                dangerous(world, e)
                    && !self.profile(e.kind()).naval
                    && roofs.iter().any(|b| near(b.center(), e.tile(), 25))
            })
            .collect();
        let soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() && !self.profile(u.kind()).naval)
            .collect();
        let mut groups: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for b in &roofs {
            let at = b.center();
            let nearby = enemies.iter().filter(|e| near(e.tile(), at, 14)).count();
            let inbound = self.defense.entering.values().filter(|(id, _)| *id == b.id()).count();
            let capacity = usize::from(b.garrison_capacity());
            let occupied = b.garrison().len() + inbound;
            let open = capacity.saturating_sub(occupied);
            if nearby > 0 {
                self.defense.quiet.insert(b.id(), turn.now);
                // Keep a Town Center's last two places for endangered Villagers and its Steward.
                let reserved = if b.kind() == B::TownCenter { 2 } else { 0 };
                let room = open.saturating_sub(reserved);
                if room > 0 {
                    let mut candidates: Vec<&Unit> = soldiers
                        .iter()
                        .filter(|s| {
                            near(s.tile(), at, 9)
                                && !busy.contains(&s.id())
                                && !self.defense.entering.contains_key(&s.id())
                                && {
                                    let p = self.profile(s.kind());
                                    !p.siege && !p.rider && (!b.kind().is_tower() || p.ranged)
                                }
                        })
                        .collect();
                    candidates.sort_by_key(|s| {
                        (s.health() > 0.55, !self.profile(s.kind()).ranged, s.id())
                    });
                    for s in candidates.into_iter().take(room.min(8)) {
                        groups.entry(b.id()).or_default().push(s.id());
                        busy.insert(s.id());
                    }
                }
            } else if self.defense.quiet.get(&b.id()).is_some_and(|at| at + 8 * turn.hz < turn.now)
            {
                self.defense.quiet.remove(&b.id());
                let outgoing: Vec<EntityId> = b
                    .garrison()
                    .iter()
                    .filter(|g| !matches!(g.kind, U::Villager | U::Steward))
                    .take(6)
                    .map(|g| g.id)
                    .collect();
                for id in outgoing {
                    self.send(
                        turn,
                        Order::Ungarrison { building: b.id(), unit: Some(id) },
                        Ask::Other("sortie"),
                    );
                }
            }
        }
        for (building, units) in groups {
            if units.is_empty() || turn.sent >= 24 {
                continue;
            }
            for id in &units {
                self.defense.entering.insert(*id, (building, turn.now + 15 * turn.hz));
            }
            self.send(
                turn,
                Order::GarrisonSelection { units, building },
                Ask::Other("shelter guard"),
            );
        }
        // Construct also repairs a completed building. Keep a little stock for the roofs that
        // are holding the raid instead of spending every stone on another Castle.
        for b in roofs {
            if b.state.hp as u32 * 100 >= b.state.max_hp as u32 * 92
                || self.defense.repairs.contains_key(&b.id())
                || (turn.bank.stone < 20 && turn.bank.wood < 20)
            {
                continue;
            }
            let mut hands: Vec<&Unit> = workers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), b.center(), 9)
                        && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                        && !enemies.iter().any(|e| near(e.tile(), v.tile(), 4))
                })
                .collect();
            hands.sort_by_key(|v| v.id());
            let builders: Vec<EntityId> = hands.into_iter().take(2).map(Unit::id).collect();
            if !builders.is_empty() {
                self.defense.repairs.insert(b.id(), turn.now + 20 * turn.hz);
                busy.extend(builders.iter().copied());
                self.send(
                    turn,
                    Order::Construct { builders, building: b.id() },
                    Ask::Other("repair"),
                );
            }
        }
    }
}
