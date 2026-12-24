//! Limited coastal support for food-poor starts and opponents whose docks
//! survive a land campaign.
use super::{Ai, Ask, Turn, around, near, intel::{Combatant, exchange, profile}};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, TileCoord,
    Unit, UnitKind as U, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Shore {
    target: Option<(EntityId, TileCoord)>,
    pub lookout: Option<TileCoord>,
    course: BTreeMap<EntityId, (TileCoord, u64)>,
}

impl Ai {
    pub fn shore_economy(
        &mut self,
        turn: &mut Turn<'_>,
        eco: &Economy,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
        soldiers: usize,
    ) {
        if villagers.len() < 7 || !self.due("coastal plan", turn.now, 6 * turn.hz) {
            return;
        }
        let world = turn.world;
        if world.civilisation().is_some_and(|c| !c.building_available(B::Dock)) {
            return;
        }
        let stock = eco.stockpile();
        let farmless = world.civilisation().is_some_and(|c| !c.building_available(B::Farm));
        let food_need = stock.food < 240 && eco.state.recent_deliveries[0] < villagers.len() as u64 * 8;
        let sites: Vec<_> = buildings.iter().filter(|b| b.kind() == B::Dock).collect();
        let pressure = self.intel.contacts.values().filter(|c| {
            c.kind.is_naval() && turn.now < c.seen + 30 * turn.hz && near(c.tile, home, 46)
        }).count();
        let enemy_dock = self.known.iter()
            .filter(|(_, b)| b.kind == B::Dock && (soldiers >= 35 || near(home, b.center(), 70)
                || Some(b.owner) == self.war.victim))
            .min_by_key(|(id, b)| (Some(b.owner) != self.war.victim,
                distance_squared(self.war.front_position.unwrap_or(home), b.center()), **id))
            .map(|(&id, b)| (id, b.center()));
        let dock_blocked = enemy_dock.filter(|&(id, at)| {
            self.bad_target(id) || !world.land_reachable(home, self.standable(world, at))
                || self.shore.target.is_some_and(|(previous, _)| previous == id)
        });
        let fleet_need = if pressure >= 2 { (pressure * 2 + 3).min(16) } else if soldiers >= 25 && dock_blocked.is_some() {
            8
        } else { 0 };
        self.shore.target = enemy_dock.filter(|_| fleet_need > 0);

        // A navy built on the home lake cannot clear a dock on another shore.
        // Commission a second dock from the army's bank once the land campaign
        // has found a stranded harbor and there is wood to spare.
        let forward = self.shore.target.filter(|(_, aim)| {
            stock.wood >= 375 && sites.len() < 3 && !sites.iter().any(|d| near(d.center(), *aim, 42))
                && sites.iter().all(|d| d.complete())
                && self.due("forward dock", turn.now, 24 * turn.hz)
        });
        if let Some((_, aim)) = forward {
            let from = self.war.front_position.unwrap_or(home);
            if let Some(bank) = world.land_frontier(from, aim).or_else(|| world.land_frontier(home, aim))
                && near(bank, aim, 65)
                && self.build(turn, B::Dock, bank, 18, 7, villagers, busy)
            {
                return;
            }
        }
        if sites.is_empty() && fleet_need == 0 && !food_need {
            return;
        }
        let mut fish = world.resources_in(Some(ResourceKind::Food), around(home, 41));
        fish.retain(|n| world.known_water(n.tile) && !self.bad_nodes.contains_key(&n.id));
        fish.sort_by_key(|n| (distance_squared(n.tile, home), n.id));
        let fish_food: u32 = fish.iter().map(|n| u32::from(n.remaining)).sum();
        let fishing = fish_food >= 650 && (farmless || food_need)
            && (eco.age() >= aoe_sdk::Age::Feudal || eco.state.recent_deliveries[0] < 55);
        if sites.is_empty() {
            if (fishing || (fleet_need > 0 && stock.wood > 270))
                && let Some(at) = fish.first().map(|n| n.tile).or_else(|| {
                    let aim = self.shore.target.map(|(_, at)| at)?;
                    world.land_frontier(home, aim).filter(|at| near(home, *at, 38))
                })
            {
                self.build(turn, B::Dock, at, 20, 3, villagers, busy);
            }
            return;
        }
        let boats = world.my_units(Some(U::FishingShip));
        let mut used = BTreeSet::new();
        for boat in boats.iter().filter(|u| u.idle()).take(10) {
            if let Some(node) = fish.iter().filter(|n| !used.contains(&n.id) && near(boat.tile(), n.tile, 35))
                .min_by_key(|n| (distance_squared(boat.tile(), n.tile), n.id))
            {
                used.insert(node.id);
                self.send(turn, Order::Gather { unit: boat.id(), resource: node.id }, Ask::Node(node.id));
            }
        }
        let options = if let Some(c) = world.civilisation() {
            c.training_options(B::Dock, eco.age(), &turn.research)
        } else {
            rules::training_options(B::Dock, eco.age(), &turn.research)
        };
        let mut fleets = BTreeMap::new();
        let warships: Vec<_> = world.my_units(None).into_iter().filter(|u| u.kind().is_naval() && u.is_military()).collect();
        for unit in &warships {
            *fleets.entry(unit.kind()).or_insert(0) += 1;
        }
        for kind in sites.iter().flat_map(|b| b.state.queued_units()).filter(|k| *k != U::FishingShip) {
            *fleets.entry(kind).or_insert(0) += 1;
        }
        if eco.free_population() < 2 { return; }
        let want_boats = (fish_food as usize / 310).min(if farmless { 9 } else { 5 });
        let fishing = fishing && boats.len() < want_boats && options.contains(&U::FishingShip);
        let aim = if fishing { home } else { self.shore.target.map_or(home, |(_, tile)| tile) };
        let Some(dock) = sites.iter().filter(|b| b.idle())
            .min_by_key(|b| (distance_squared(b.center(), aim), b.id())) else { return };
        let local = warships.iter().filter(|u| near(u.tile(), dock.center(), 55) || near(u.tile(), aim, 35)).count();
        let fleet_total = fleets.values().sum::<usize>();
        let choice = if fishing {
            Some(U::FishingShip)
        } else if (fleet_total < fleet_need || fleet_total < 17 && local < fleet_need
            && self.shore.target.is_some_and(|(_, tile)| near(tile, dock.center(), 57)))
            && !eco.state.food_upkeep_shortage {
            options.iter().copied().filter(|&k| {
                let p = profile(world, k);
                p.armed && p.naval && p.range >= 2 && turn.has(turn.unit_cost(k))
            }).max_by(|&a, &b| {
                let value = |kind| {
                    let unit = Combatant::own(world, kind, false);
                    let response: f64 = self.intel.contacts.values().filter(|c| c.kind.is_naval()
                        && near(c.tile, dock.center(), 55)).map(|c| {
                        exchange(unit, Combatant::enemy(c.kind, false)) - 1.0
                    }).sum();
                    let cost = turn.unit_cost(kind);
                    (1.0 + response + f64::from(unit.range) / 5.0)
                        / (1.0 + f64::from(cost.food + cost.wood + cost.gold) / 180.0
                            + fleets.get(&kind).copied().unwrap_or(0) as f64 * 0.10)
                };
                value(a).total_cmp(&value(b)).then(b.cmp(&a))
            })
        } else { None };
        if let Some(kind) = choice && turn.pay(turn.unit_cost(kind)) {
            self.send(turn, Order::Train { building: dock.id(), kind }, Ask::Other("dock train"));
        }
    }

    pub fn shore_war(&mut self, turn: &mut Turn<'_>, enemies: &[Unit]) {
        if !self.due("fleet orders", turn.now, 4 * turn.hz) { return; }
        let world = turn.world;
        let fleet: Vec<_> = world.my_units(None).into_iter().filter(|u| u.kind().is_naval() && u.is_military()).collect();
        self.shore.course.retain(|id, _| world.unit(*id).is_some_and(|u| u.alive()));
        self.shore.lookout = fleet.first().map(Unit::tile);
        if fleet.is_empty() { return; }
        let obstacles: Vec<_> = world.water_obstacles().collect();
        let mut shots: BTreeMap<(EntityId, bool), Vec<EntityId>> = BTreeMap::new();
        for ship in fleet.iter().take(18) {
            let at = ship.tile();
            let ours = Combatant::own(world, ship.kind(), false);
            let prey = enemies.iter()
                .filter(|e| near(at, e.tile(), 12) && !self.bad_target(e.id()))
                .min_by(|a, b| {
                    let value = |e: &Unit| (distance_squared(at, e.tile()) as f64).sqrt()
                        - 3.0 * exchange(ours, Combatant::enemy(e.kind(), false))
                        - if e.is_military() && e.kind().is_naval() { 4.0 } else { 0.0 };
                    value(a).total_cmp(&value(b)).then(a.id().cmp(&b.id()))
                }).map(|e| (e.id(), false));
            let dock = self.shore.target
                .filter(|&(id, tile)| near(tile, at, 17)
                    && world.building(id).is_some_and(|b| b.visible))
                .map(|(id, _)| (id, true));
            if let Some((target, structure)) = prey.or(dock) {
                if ship.state.attack_target != Some(target) {
                    shots.entry((target, structure)).or_default().push(ship.id());
                }
                continue;
            }
            let Some((_, aim)) = self.shore.target else { continue };
            if self.shore.course.get(&ship.id()).is_some_and(|(to, until)| {
                *until > turn.now && !near(*to, at, 2) && !ship.idle()
            }) {
                continue;
            }
            let leg = super::toward(at, aim, super::gap(at, aim).min(18.0).round() as i32);
            let next = (-6..=6).flat_map(|x| (-6..=6).map(move |y| TileCoord::new(leg.x + x, leg.y + y)))
                .filter(|t| world.known_water(*t) && world.passable(*t) != Some(true)
                    && !obstacles.iter().any(|r| r.contains(*t))
                    && !near(at, *t, 2) && !self.bad_goals.contains_key(t))
                .min_by_key(|t| (distance_squared(*t, leg), distance_squared(*t, aim), *t));
            if let Some(to) = next {
                self.shore.course.insert(ship.id(), (to, turn.now + 24 * turn.hz));
                self.send(turn, Order::Move { unit: ship.id(), to }, Ask::Goal(to));
            }
        }
        for ((target, structure), units) in shots {
            self.send(turn, Order::AttackSelection { units, target },
                if structure { Ask::Other("fleet siege") } else { Ask::Foe(target) });
        }
    }
}
