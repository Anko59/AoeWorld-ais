//! Meat. The Steward never hunts and nobody stands up to a wolf: sheep, deer and boars near home
//! are worth twenty Villagers in the first quarter of an hour, most of all where little else grows.
//! After `r2_032`'s `hands`, `beasts` and `big_game`.
use aoe_ai::blackboard::Blackboard;
use aoe_sdk::{
    AnimalKind, EntityId, Order, ResourceKind, TileCoord, Unit, UnitKind, UnitTask, World,
    program::Orders,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default)]
pub struct Hunt {
    next: u64,
    party_at: u64,
    /// How often hands were sent to an animal: one that nobody reaches is left alone.
    sent: BTreeMap<EntityId, u32>,
}

fn apart(a: TileCoord, b: TileCoord) -> i64 {
    let (dx, dy) = (i64::from(a.x - b.x), i64::from(a.y - b.y));
    dx * dx + dy * dy
}

fn near(a: TileCoord, b: TileCoord, reach: i64) -> bool {
    apart(a, b) <= reach * reach
}

impl Hunt {
    pub fn step(&mut self, world: &World, board: &Blackboard, home: TileCoord, orders: &mut Orders) {
        let (tick, hz) = (world.tick(), u64::from(world.tick_hz()));
        if tick < self.next || world.seconds() > 2100 {
            return;
        }
        self.next = tick + hz;
        let villagers = world.my_units(Some(UnitKind::Villager));
        let mut busy: BTreeSet<EntityId> = villagers
            .iter()
            .filter(|v| {
                board.builders.contains_key(&v.id().0)
                    || matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    // Whoever walks without a load or a tree in mind is on the way to build: the
                    // first House was never raised when he was called to the sheep.
                    || (v.state.task == UnitTask::Moving
                        && v.state.gathering.is_none()
                        && v.state.hunt_target.is_none())
            })
            .map(Unit::id)
            .collect();
        let animals = world.animals();
        let raided = board.raid_until > tick as i64;

        // --- A wolf eats them one by one, and so does an angry boar: whoever is near stands together.
        for a in &animals {
            let at = a.position.tile_floor();
            let wolf = a.kind == AnimalKind::Wolf;
            let angry = a.kind == AnimalKind::Boar && a.target.is_some();
            if a.hp == 0
                || !(wolf || angry)
                || !near(at, home, 30)
                || (wolf && !villagers.iter().any(|v| near(v.tile(), at, 8)))
            {
                continue;
            }
            let on_it = |v: &Unit| {
                v.state.attack_target == Some(a.id) || v.state.hunt_target == Some(a.id)
            };
            let already = villagers.iter().filter(|v| on_it(v)).count();
            let wanted: usize = if wolf { 6 } else { 8 };
            let mut party: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !on_it(v) && !busy.contains(&v.id()) && near(v.tile(), at, 15))
                .collect();
            party.sort_by_key(|v| (apart(v.tile(), at), v.id()));
            party.truncate(wanted.saturating_sub(already));
            if party.is_empty() || party.len() + already < 3 {
                continue;
            }
            let units: Vec<EntityId> = party.iter().map(|v| v.id()).collect();
            busy.extend(units.iter().copied());
            orders.send(if wolf {
                Order::AttackSelection { units, target: a.id }
            } else {
                Order::Hunt { units, animal: a.id }
            });
        }
        if raided {
            return;
        }

        // --- Sheep and carcasses at the door.
        let me = world.me();
        let herd: Vec<_> = animals
            .iter()
            .filter(|a| {
                let at = a.position.tile_floor();
                let mine = a.owner.is_none() || a.owner == me;
                a.food_remaining > 0
                    && self.sent.get(&a.id).is_none_or(|n| *n < 14)
                    && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                        || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
            })
            .collect();
        let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
        let wanted = (if villagers.len() < 5 { 2 } else { 6 }).min(herd.len() * 5);
        if shepherds < wanted {
            let mut free: Vec<&Unit> = villagers
                .iter()
                .filter(|v| {
                    v.state.hunt_target.is_none()
                        && !busy.contains(&v.id())
                        && v.state.carried.is_none_or(|c| c.amount < 3)
                        && v.state.gathering != Some(ResourceKind::Wood)
                        && near(v.tile(), home, 20)
                })
                .collect();
            free.sort_by_key(|v| (!v.idle(), apart(v.tile(), home), v.id()));
            for v in free.into_iter().take(wanted - shepherds) {
                let best = herd.iter().min_by_key(|a| {
                    let alive = i64::from(a.hp > 0) * 60;
                    (apart(a.position.tile_floor(), v.tile()) + alive, a.id)
                });
                if let Some(a) = best {
                    busy.insert(v.id());
                    *self.sent.entry(a.id).or_insert(0) += 1;
                    orders.send(Order::Hunt { units: vec![v.id()], animal: a.id });
                }
            }
        }

        // --- One deer or boar at a time, and only hands that arrive together.
        if villagers.len() < 9 || tick < self.party_at {
            return;
        }
        self.party_at = tick + 5 * hz;
        let game: Vec<_> = animals
            .iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && self.sent.get(&a.id).is_none_or(|n| *n < 14)
                    && near(a.position.tile_floor(), home, 18)
            })
            .collect();
        let hunting = villagers
            .iter()
            .filter(|v| game.iter().any(|a| v.state.hunt_target == Some(a.id)))
            .count();
        let Some(prey) = game.iter().min_by_key(|a| {
            // An open carcass rots, so it comes first.
            (apart(a.position.tile_floor(), home) + i64::from(a.hp > 0) * 400, a.id)
        }) else {
            return;
        };
        let fierce = prey.kind == AnimalKind::Boar && prey.hp > 0;
        if hunting >= 3 || (fierce && villagers.len() < 13) {
            return;
        }
        let size = if fierce { 8 } else { 4 };
        let at = prey.position.tile_floor();
        let mut party: Vec<(f64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && v.state.task != UnitTask::Farming
                    && near(v.tile(), home, 24)
            })
            .map(|v| ((apart(v.tile(), at) as f64).sqrt(), v.id()))
            .collect();
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let spread = |p: &[(f64, EntityId)]| p[size - 1].0 - p[0].0;
        let Some(tight) = party.windows(size).min_by(|a, b| spread(a).total_cmp(&spread(b))) else {
            return;
        };
        if fierce && spread(tight) > 3.5 {
            return;
        }
        let chosen = if fierce { tight } else { &party[..size] };
        *self.sent.entry(prey.id).or_insert(0) += 2;
        orders.send(Order::Hunt {
            units: chosen.iter().map(|p| p.1).collect(),
            animal: prey.id,
        });
    }
}
