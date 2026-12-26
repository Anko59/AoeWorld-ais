//! Steward Kingdom: Stewards in Town Centers run Villagers, fields, camps and Houses. This program
//! only steers their sliders, founds more Town Centers for more Stewards, builds the war industry,
//! researches, trades and fights.
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind, CommandResult, Event, Order, ResourceKind, Stockpile,
    Tech, TileCoord, TradeResource, Unit, UnitKind, UnitTask, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

mod war;

#[derive(Default)]
pub struct Ai {
    /// Sites the server refused, and order numbers still waiting for a verdict.
    refused: Vec<TileCoord>,
    asked: BTreeMap<u64, TileCoord>,
    /// Next tick at which something may be ordered again, by purpose.
    cooldown: BTreeMap<(u8, u64), u64>,
    war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// What one decision knows: the stock still unspent and the realm's lists.
pub struct Turn {
    pub now: u64,
    pub hz: u64,
    pub age: Age,
    pub bank: Stockpile,
    pub researched: Vec<Tech>,
    pub home: TileCoord,
    pub units: Vec<Unit>,
    pub buildings: Vec<Building>,
    pub enemies: Vec<Unit>,
    pub enemy_buildings: Vec<Building>,
    pub villagers: usize,
    pub soldiers: usize,
}

impl Turn {
    fn count(&self, kind: BuildingKind) -> usize {
        self.buildings.iter().filter(|b| b.kind() == kind).count()
    }
    fn done(&self, kind: BuildingKind) -> usize {
        self.buildings
            .iter()
            .filter(|b| b.kind() == kind && b.complete())
            .count()
    }
    fn seconds(&self) -> u64 {
        self.now / self.hz
    }
}

fn covers(bank: &Stockpile, cost: &Stockpile) -> bool {
    bank.food >= cost.food
        && bank.wood >= cost.wood
        && bank.gold >= cost.gold
        && bank.stone >= cost.stone
}

fn take(bank: &mut Stockpile, cost: &Stockpile) {
    bank.food = bank.food.saturating_sub(cost.food);
    bank.wood = bank.wood.saturating_sub(cost.wood);
    bank.gold = bank.gold.saturating_sub(cost.gold);
    bank.stone = bank.stone.saturating_sub(cost.stone);
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.asked.remove(sequence)
                && *result != CommandResult::Accepted
                && *result != CommandResult::RejectedInsufficientResources
            {
                self.refused.push(site);
            }
        }
        let Some(economy) = world.economy() else {
            return;
        };
        let buildings = world.my_buildings(None);
        let units: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(Unit::alive)
            .collect();
        let home = buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::TownCenter)
            .or_else(|| buildings.first())
            .map(Building::center)
            .or_else(|| units.first().map(Unit::tile));
        let Some(home) = home else {
            return;
        };
        let villagers = units.iter().filter(|u| u.kind() == UnitKind::Villager).count()
            + buildings
                .iter()
                .flat_map(|b| b.garrison())
                .filter(|g| g.kind == UnitKind::Villager)
                .count();
        let soldiers = units.iter().filter(|u| war::is_soldier(u)).count();
        let mut turn = Turn {
            now: world.tick(),
            hz: u64::from(world.tick_hz().max(1)),
            age: economy.age(),
            bank: economy.stockpile(),
            researched: economy.researched().collect(),
            home,
            units,
            buildings,
            enemies: world.visible_enemies().into_iter().filter(Unit::alive).collect(),
            enemy_buildings: world.known_enemy_buildings(),
            villagers,
            soldiers,
        };
        self.war.watch(world, &turn);
        self.shelter(&turn, orders);
        self.sheep(world, &mut turn, orders);
        self.age_up(&mut turn, orders);
        self.build_plan(world, &mut turn, orders);
        self.stewards(world, &mut turn, orders);
        self.research(&mut turn, world, orders);
        self.train(world, &mut turn, orders);
        self.trade(world, &mut turn, orders);
        self.hands(world, &turn, orders);
        self.war.fight(world, &turn, orders);
    }
}

impl Ai {
    fn ready(&mut self, turn: &Turn, purpose: u8, id: u64, seconds: u64) -> bool {
        let at = self.cooldown.get(&(purpose, id)).copied().unwrap_or(0);
        if turn.now < at {
            return false;
        }
        self.cooldown
            .insert((purpose, id), turn.now + seconds * turn.hz);
        true
    }

    /// The age we should be buying now, with its price.
    fn next_age(turn: &Turn) -> Option<(Tech, Stockpile)> {
        let (tech, wanted) = match turn.age {
            Age::Dark => (Tech::FeudalAge, turn.villagers >= 21),
            Age::Feudal => (Tech::CastleAge, turn.villagers >= 34),
            Age::Castle => (Tech::ImperialAge, turn.villagers >= 110),
            Age::Imperial => return None,
        };
        (wanted && !turn.researched.contains(&tech)).then(|| (tech, rules::tech_cost(tech)))
    }

    fn researching(turn: &Turn, tech: Tech) -> bool {
        turn.buildings
            .iter()
            .any(|b| b.state.queued_technologies().any(|t| t == tech))
    }

    fn age_up(&mut self, turn: &mut Turn, orders: &mut Orders) {
        let Some((tech, cost)) = Self::next_age(turn) else {
            return;
        };
        if Self::researching(turn, tech) {
            return;
        }
        let row = rules::technologies().into_iter().find(|r| r.tech == tech);
        if let Some(row) = row
            && row.building_count > 0
        {
            let have = row.building_kinds.iter().filter(|k| turn.done(**k) > 0).count();
            if have < row.building_count {
                return;
            }
        }
        let center = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
            .min_by_key(|b| b.state.production_queue.len())
            .map(Building::id);
        if let Some(center) = center {
            if covers(&turn.bank, &cost) && self.ready(turn, 1, 0, 3) {
                orders.send(Order::Research {
                    building: center,
                    tech,
                });
            }
            // Whatever the age costs is not spent on anything else.
            take(&mut turn.bank, &cost);
        }
    }

    // ----- Stewards -----

    fn weights(&self, turn: &Turn) -> [u8; 4] {
        let stock = turn.bank;
        let mut w: [u32; 4] = match turn.age {
            Age::Dark => [70, 30, 0, 2],
            Age::Feudal => [55, 32, 14, 4],
            Age::Castle => [44, 36, 26, 10],
            Age::Imperial => [38, 32, 30, 8],
        };
        if turn.age >= Age::Castle && turn.count(BuildingKind::TownCenter) < 3 {
            w[3] = 18;
        }
        // A large store needs no more hands.
        for (index, held) in [stock.food, stock.wood, stock.gold, stock.stone]
            .into_iter()
            .enumerate()
        {
            let plenty = [2500, 1500, 2500, 900][index];
            if held > plenty * 2 {
                w[index] = (w[index] / 6).max(1);
            } else if held > plenty {
                w[index] = (w[index] / 2).max(1);
            }
        }
        if turn.age >= Age::Feudal && stock.wood < 120 {
            w[1] = w[1] * 2;
        }
        w.map(|v| v.min(100) as u8)
    }

    fn stewards(&mut self, world: &World, turn: &mut Turn, orders: &mut Orders) {
        let weights = self.weights(turn);
        let saving = match Self::next_age(turn) {
            Some((tech, _)) => turn.age < Age::Castle && !Self::researching(turn, tech),
            None => false,
        };
        // Villagers beyond this are mouths that could be soldiers.
        let full = turn.villagers >= 230;
        let training = !full && !(saving && turn.age == Age::Dark && turn.villagers >= 23);
        let mut seated = Vec::new();
        let mut settings = Vec::new();
        let mut empty = Vec::new();
        for center in turn
            .buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter && b.complete())
        {
            let steward = center
                .garrison()
                .iter()
                .find(|g| g.kind == UnitKind::Steward);
            match steward {
                Some(steward) => {
                    seated.push(steward.id);
                    let wrong = steward.steward.is_none_or(|r| {
                        r.training != training
                            || r.cap != 100
                            || r.weights
                                .iter()
                                .zip(weights)
                                .any(|(a, b)| a.abs_diff(b) > 3)
                    });
                    if wrong {
                        settings.push(steward.id);
                    }
                }
                None => {
                    let queued = center.state.queued_units().any(|k| k == UnitKind::Steward);
                    if !queued {
                        empty.push((center.id(), center.center()));
                    }
                }
            }
        }
        for unit in settings {
            if self.ready(turn, 2, u64::from(seated.iter().position(|s| *s == unit).unwrap_or(0) as u32), 4) {
                orders.send(Order::StewardSettings {
                    unit,
                    weights,
                    cap: 100,
                    training,
                });
            }
        }
        // Walking Stewards go to the empty seats.
        let loose: Vec<Unit> = turn
            .units
            .iter()
            .filter(|u| u.kind() == UnitKind::Steward)
            .copied()
            .collect();
        for unit in &loose {
            let seat = empty
                .iter()
                .enumerate()
                .min_by_key(|(_, (_, at))| distance_squared(*at, unit.tile()))
                .map(|(index, _)| index);
            if let Some(index) = seat {
                let (building, _) = empty.remove(index);
                if self.ready(turn, 3, building_key(index), 10) {
                    orders.send(Order::Garrison {
                        unit: unit.id(),
                        building,
                    });
                }
            }
        }
        let have = seated.len()
            + loose.len()
            + turn
                .buildings
                .iter()
                .flat_map(|b| b.state.queued_units())
                .filter(|k| *k == UnitKind::Steward)
                .count();
        let wanted = if turn.age < Age::Castle {
            0
        } else {
            (1 + turn.villagers.saturating_sub(40) / 75).min(3)
        };
        // The first seat is worth any price of its own; more only when the town is filling up.
        if have < wanted && (have == 0 || turn.villagers >= 85) {
            let cost = world.civilisation().map_or_else(
                || rules::unit_cost(UnitKind::Steward),
                |c| c.unit_cost(UnitKind::Steward, &turn.researched),
            );
            if let Some((building, _)) = empty.first() {
                if covers(&turn.bank, &cost) && self.ready(turn, 4, 0, 5) {
                    orders.send(Order::Train {
                        building: *building,
                        kind: UnitKind::Steward,
                    });
                }
                if turn.soldiers >= 20 {
                    take(&mut turn.bank, &cost);
                }
            }
        }
        // Without any Steward the Town Centers still train.
        if seated.is_empty() && training && turn.villagers < 100 {
            let idle: Vec<_> = turn
                .buildings
                .iter()
                .filter(|b| b.kind() == BuildingKind::TownCenter && b.idle())
                .map(Building::id)
                .collect();
            let cost = rules::unit_cost(UnitKind::Villager);
            for building in idle {
                if covers(&turn.bank, &cost) && self.ready(turn, 5, 0, 2) {
                    take(&mut turn.bank, &cost);
                    orders.send(Order::Train {
                        building,
                        kind: UnitKind::Villager,
                    });
                }
            }
        }
    }

    // ----- Buildings -----

    /// The buildings owed, most urgent first. The first one that cannot be paid keeps its price
    /// back from everything after it.
    fn wishes(&self, turn: &Turn) -> Vec<BuildingKind> {
        use BuildingKind::*;
        let mut list = Vec::new();
        let mut want = |kind: BuildingKind, count: usize| {
            if turn.count(kind) < count {
                list.push(kind);
            }
        };
        let v = turn.villagers;
        let bank = turn.bank;
        let rich = bank.wood > 500 && (bank.food > 700 || bank.gold > 600);
        match turn.age {
            Age::Dark => {
                if v >= 17 {
                    want(Barracks, 1);
                }
                // The Feudal Age asks for two kinds of building; do not rely on the Steward.
                if v >= 20 {
                    want(LumberCamp, 1);
                    want(Mill, 1);
                }
            }
            Age::Feudal => {
                want(Barracks, 1);
                if v >= 28 {
                    want(Market, 1);
                    want(Blacksmith, 1);
                }
                want(ArcheryRange, 1);
                if v >= 45 {
                    want(ArcheryRange, 2);
                }
            }
            Age::Castle | Age::Imperial => {
                want(Market, 1);
                want(TownCenter, 2);
                want(Stable, 1);
                if v >= 55 {
                    want(Blacksmith, 1);
                    want(TownCenter, 3);
                    want(Stable, 2);
                }
                if v >= 70 {
                    want(SiegeWorkshop, 1);
                    want(ArcheryRange, 1);
                    want(Barracks, 1);
                    want(Castle, 1);
                }
                if v >= 100 {
                    want(TownCenter, 4);
                    want(Stable, 3);
                    want(Castle, 2);
                    want(ArcheryRange, 2);
                }
                if turn.age == Age::Imperial || v >= 130 {
                    want(University, 1);
                    want(SiegeWorkshop, 2);
                    want(TownCenter, 5);
                }
                if rich && turn.soldiers >= 10 {
                    want(Stable, 6);
                    want(ArcheryRange, 4);
                    want(Barracks, 3);
                }
                if bank.stone > 900 {
                    want(Castle, 5);
                }
            }
        }
        list
    }

    fn build_plan(&mut self, world: &World, turn: &mut Turn, orders: &mut Orders) {
        // Unfinished buildings get builders again.
        let unfinished: Vec<_> = turn
            .buildings
            .iter()
            .filter(|b| !b.complete() && b.kind() != BuildingKind::Farm)
            .map(|b| (b.id(), b.center()))
            .collect();
        for (id, at) in &unfinished {
            let tended = turn.units.iter().any(|u| {
                u.kind() == UnitKind::Villager
                    && u.state.task == UnitTask::Building
                    && distance_squared(u.tile(), *at) <= 25
            });
            if !tended && self.ready(turn, 6, id.into_key(), 12) {
                let builders = self.builders(world, turn, *at, 3);
                if !builders.is_empty() {
                    orders.send(Order::Construct {
                        builders,
                        building: *id,
                    });
                }
            }
        }
        // Houses are the Stewards' work; step in when they fail.
        let economy_tight = world
            .economy()
            .is_some_and(|e| e.free_population() < 4 && e.population_cap() < 600);
        let houses_rising = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::House && !b.complete())
            .count();
        let mut wishes = self.wishes(turn);
        if economy_tight && houses_rising < 2 && turn.seconds() > 30 {
            wishes.insert(0, BuildingKind::House);
        }
        if unfinished.len() >= 6 {
            return;
        }
        let mut reserved = 0;
        for kind in wishes {
            let cost = world.civilisation().map_or_else(
                || rules::building_cost(kind),
                |c| c.building_cost(kind, &turn.researched),
            );
            if world
                .civilisation()
                .is_some_and(|c| !c.building_available(kind))
                || rules::building_required_age(kind) > turn.age
            {
                continue;
            }
            if covers(&turn.bank, &cost) {
                if self.ready(turn, 7, kind_key(kind), 5) && self.place(world, turn, orders, kind) {
                    take(&mut turn.bank, &cost);
                }
            } else {
                // Missing stone is bought rather than waited for.
                take(&mut turn.bank, &cost);
                reserved += 1;
                if reserved >= 2 {
                    break;
                }
            }
        }
    }

    fn builders(
        &self,
        world: &World,
        turn: &Turn,
        at: TileCoord,
        count: usize,
    ) -> Vec<aoe_sdk::EntityId> {
        let mut hands: Vec<&Unit> = turn
            .units
            .iter()
            .filter(|u| {
                u.kind() == UnitKind::Villager && u.state.task != UnitTask::Building
            })
            .collect();
        hands.sort_by_key(|u| distance_squared(u.tile(), at));
        // Only hands that stand on explored ground can be routed anywhere.
        hands
            .iter()
            .filter(|u| world.land_known(u.tile()))
            .take(count)
            .map(|u| u.id())
            .collect()
    }

    fn place(
        &mut self,
        world: &World,
        turn: &Turn,
        orders: &mut Orders,
        kind: BuildingKind,
    ) -> bool {
        let centers: Vec<TileCoord> = turn
            .buildings
            .iter()
            .filter(|b| b.kind() == BuildingKind::TownCenter)
            .map(Building::center)
            .collect();
        let toward_enemy = turn
            .enemy_buildings
            .iter()
            .map(Building::center)
            .min_by_key(|t| distance_squared(*t, turn.home));
        let site = match kind {
            BuildingKind::TownCenter => self.colony(world, turn, &centers),
            _ => {
                let mut near = turn.home;
                if kind == BuildingKind::Castle {
                    let guarded: Vec<_> = turn
                        .buildings
                        .iter()
                        .filter(|b| b.kind() == BuildingKind::Castle)
                        .map(Building::center)
                        .collect();
                    near = centers
                        .iter()
                        .copied()
                        .find(|c| guarded.iter().all(|g| distance_squared(*g, *c) > 400))
                        .unwrap_or(turn.home);
                }
                if let Some(enemy) = toward_enemy {
                    near = step(near, enemy, 10);
                }
                let gap = i32::from(kind != BuildingKind::House);
                world
                    .find_build_site(kind, near, 18, gap, &self.refused)
                    .or_else(|| world.find_build_site(kind, turn.home, 34, gap, &self.refused))
                    .or_else(|| {
                        centers.iter().find_map(|c| {
                            world.find_build_site(kind, *c, 24, 0, &self.refused)
                        })
                    })
            }
        };
        let Some(site) = site else {
            return false;
        };
        let count = match kind {
            BuildingKind::TownCenter => 8,
            BuildingKind::Castle => 8,
            BuildingKind::House => 2,
            _ => 3,
        };
        let builders = self.builders(world, turn, site, count);
        if builders.is_empty() {
            return false;
        }
        // Ground across water or cliffs is struck out before the server has to say so.
        let walker = turn.units.iter().find(|u| u.id() == builders[0]);
        if walker.is_some_and(|u| world.land_known(site) && !world.land_reachable(u.tile(), site)) {
            self.refused.push(site);
            self.cooldown.remove(&(7, kind_key(kind)));
            return false;
        }
        let sequence = orders.send(Order::Build {
            builders,
            kind,
            origin: site,
        });
        self.asked.insert(sequence, site);
        true
    }

    /// A place for the next Town Center: near wood and gold, away from ours and from theirs.
    fn colony(&self, world: &World, turn: &Turn, centers: &[TileCoord]) -> Option<TileCoord> {
        let mut cells: BTreeMap<(i32, i32), [i64; 2]> = BTreeMap::new();
        for (slot, kind) in [(0, ResourceKind::Wood), (1, ResourceKind::Gold)] {
            for node in world.resources(Some(kind)) {
                cells
                    .entry((node.tile.x / 12, node.tile.y / 12))
                    .or_default()[slot] += 1;
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .iter()
            .filter_map(|(cell, found)| {
                let at = TileCoord::new(cell.0 * 12 + 6, cell.1 * 12 + 6);
                let near = centers
                    .iter()
                    .map(|c| distance_squared(*c, at))
                    .min()
                    .unwrap_or(0);
                let hostile = turn
                    .enemy_buildings
                    .iter()
                    .any(|b| distance_squared(b.center(), at) < 35 * 35);
                if hostile || near < 20 * 20 || near > 90 * 90 {
                    return None;
                }
                let value = found[0].min(60) * 4 + found[1].min(12) * 20;
                let far = (near as f64).sqrt() as i64;
                Some((value - far * 3, at))
            })
            .collect();
        spots.sort_by_key(|(score, at)| (-score, at.x, at.y));
        for (_, at) in spots.iter().take(8) {
            if let Some(site) =
                world.find_build_site(BuildingKind::TownCenter, *at, 10, 1, &self.refused)
                && world.land_reachable(step(turn.home, site, 4), step(site, turn.home, 3))
            {
                return Some(site);
            }
        }
        world.find_build_site(
            BuildingKind::TownCenter,
            step(turn.home, TileCoord::new(world.map_size().0 / 2, world.map_size().1 / 2), 24),
            24,
            1,
            &self.refused,
        )
    }

    // ----- Research, soldiers, trade -----

    fn research(&mut self, turn: &mut Turn, world: &World, orders: &mut Orders) {
        if turn.age == Age::Dark {
            return;
        }
        let Some(civ) = world.civilisation() else {
            return;
        };
        let mut lines: BTreeMap<UnitKind, usize> = BTreeMap::new();
        for unit in turn.units.iter().filter(|u| war::is_soldier(u)) {
            if let Some(profile) = civ.unit_profile(unit.kind()) {
                *lines.entry(profile.line).or_default() += 1;
            }
        }
        let many = |kinds: &[UnitKind]| {
            kinds
                .iter()
                .map(|k| lines.get(k).copied().unwrap_or(0))
                .sum::<usize>()
        };
        for row in civ.technologies() {
            if matches!(
                row.tech,
                Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge
            ) || row.age > turn.age
                || turn.researched.contains(&row.tech)
                || !civ.meets_technology_prerequisite(row, &turn.researched)
                || Self::researching(turn, row.tech)
            {
                continue;
            }
            let fighting = many(&row.upgrades) >= 8 || many(&row.improves) >= 12;
            let economic = row.economic && turn.villagers >= 30;
            if !fighting && !economic {
                continue;
            }
            let cost = civ.tech_cost(row.tech, &turn.researched);
            // Keep a little for the soldiers and Villagers.
            let mut need = cost;
            need.food += if need.food > 0 { 100 } else { 0 };
            need.wood += if need.wood > 0 { 150 } else { 0 };
            if !covers(&turn.bank, &need) {
                continue;
            }
            let site = turn
                .buildings
                .iter()
                .find(|b| {
                    b.kind() == row.building
                        && b.complete()
                        && (b.idle() || b.kind() == BuildingKind::TownCenter)
                })
                .map(Building::id);
            if let Some(building) = site
                && self.ready(turn, 8, row.tech as u64, 20)
            {
                take(&mut turn.bank, &cost);
                orders.send(Order::Research {
                    building,
                    tech: row.tech,
                });
            }
        }
    }

    fn train(&mut self, world: &World, turn: &mut Turn, orders: &mut Orders) {
        let Some(civ) = world.civilisation() else {
            return;
        };
        if turn.age == Age::Dark {
            return;
        }
        // In the Feudal Age a small guard only, so the Castle Age is not delayed.
        if turn.age == Age::Feudal && turn.soldiers >= 8 && !self.war.threatened() {
            return;
        }
        if turn.soldiers >= 260 {
            return;
        }
        let (mut foe_horse, mut foe_bows, mut foe_foot) = self.war.foe();
        foe_horse += 1;
        foe_bows += 1;
        foe_foot += 1;
        let rams = turn
            .units
            .iter()
            .filter(|u| civ.unit_profile(u.kind()).is_some_and(|p| p.siege))
            .count();
        let mut schools: Vec<(BuildingKind, aoe_sdk::EntityId, usize)> = turn
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        BuildingKind::Barracks
                            | BuildingKind::ArcheryRange
                            | BuildingKind::Stable
                            | BuildingKind::SiegeWorkshop
                            | BuildingKind::Castle
                    )
            })
            .map(|b| (b.kind(), b.id(), b.state.production_queue.len()))
            .collect();
        // Castles and Stables are served first.
        schools.sort_by_key(|(kind, id, _)| {
            let rank = match kind {
                BuildingKind::SiegeWorkshop => 0,
                BuildingKind::Castle => 1,
                BuildingKind::Stable => 2,
                BuildingKind::ArcheryRange => 3,
                _ => 4,
            };
            (rank, id.into_key())
        });
        let glut = turn.bank.food > 1200 && turn.bank.gold > 800;
        let horses = turn
            .buildings
            .iter()
            .any(|b| b.kind() == BuildingKind::Stable && b.complete());
        for (kind, building, queued) in schools {
            if queued >= if glut { 4 } else { 2 } {
                continue;
            }
            let options = civ.training_options(kind, turn.age, &turn.researched);
            let value = |unit: UnitKind| -> i64 {
                let Some(p) = civ.unit_profile(unit) else {
                    return 0;
                };
                if p.naval || !p.armed || unit == UnitKind::Scout {
                    return 0;
                }
                let cost = civ.unit_cost(unit, &turn.researched);
                if !covers(&turn.bank, &cost) {
                    return 0;
                }
                if p.siege {
                    // Rams first: nothing else opens a Town Center.
                    let ram = p.range <= 2;
                    return if ram && rams < (turn.soldiers / 6 + 2).min(14) {
                        100
                    } else {
                        0
                    };
                }
                match p.line {
                    UnitKind::Knight => 90,
                    UnitKind::Archer => 45 + 45 * foe_foot as i64 / (foe_bows + foe_foot) as i64,
                    UnitKind::Skirmisher => 90 * foe_bows as i64 / (foe_bows + foe_horse + foe_foot) as i64,
                    UnitKind::Spearman => 100 * foe_horse as i64 / (foe_bows + foe_horse + foe_foot) as i64 + 8,
                    UnitKind::Militia => {
                        if horses && turn.bank.food < 600 {
                            0
                        } else {
                            30
                        }
                    }
                    _ => {
                        if civ.is_castle_unit(unit) {
                            95
                        } else if cost.gold == 0 {
                            // Riders for food alone, when gold runs short.
                            if turn.bank.food > 500 { 35 } else { 0 }
                        } else {
                            40
                        }
                    }
                }
            };
            let best = options
                .iter()
                .copied()
                .map(|u| (value(u), u))
                .filter(|(v, _)| *v > 0)
                .max_by_key(|(v, _)| *v);
            if let Some((_, unit)) = best {
                let cost = civ.unit_cost(unit, &turn.researched);
                take(&mut turn.bank, &cost);
                orders.send(Order::Train {
                    building,
                    kind: unit,
                });
            }
        }
    }

    fn trade(&mut self, world: &World, turn: &mut Turn, orders: &mut Orders) {
        let Some(market) = turn
            .buildings
            .iter()
            .find(|b| b.kind() == BuildingKind::Market && b.complete())
            .map(Building::id)
        else {
            return;
        };
        let Some(economy) = world.economy() else {
            return;
        };
        if !self.ready(turn, 9, 0, 2) {
            return;
        }
        let stock = economy.stockpile();
        let price = economy.state.market_prices;
        let towns = turn.count(BuildingKind::TownCenter);
        let need_stone = turn.age >= Age::Castle
            && ((towns < 3 && stock.stone < 100) || (turn.count(BuildingKind::Castle) < 2 && turn.villagers >= 80 && stock.stone < 650));
        let buy = |resource| Order::MarketBuy {
            building: market,
            resource,
        };
        let sell = |resource| Order::MarketSell {
            building: market,
            resource,
        };
        if stock.wood < 150 && stock.gold >= 250 {
            orders.send(buy(TradeResource::Wood));
        } else if stock.food < 150 && stock.gold >= 300 {
            orders.send(buy(TradeResource::Food));
        } else if need_stone && stock.gold >= 500 && price.stone < 260 {
            orders.send(buy(TradeResource::Stone));
        } else if stock.gold < 150 && stock.food > 900 && price.food > 30 {
            orders.send(sell(TradeResource::Food));
        } else if stock.gold < 150 && stock.wood > 900 && price.wood > 30 {
            orders.send(sell(TradeResource::Wood));
        } else if stock.food > 4000 {
            orders.send(sell(TradeResource::Food));
        } else if stock.wood > 3000 {
            orders.send(sell(TradeResource::Wood));
        } else if stock.gold > 3000 && stock.wood < 1000 {
            orders.send(buy(TradeResource::Wood));
        } else if stock.stone > 1500 {
            orders.send(sell(TradeResource::Stone));
        }
    }

    // ----- Villagers the Stewards do not lead -----

    /// Sheep are invisible to Stewards: a few Villagers eat them.
    fn sheep(&mut self, world: &World, turn: &mut Turn, orders: &mut Orders) {
        if turn.age >= Age::Castle || turn.villagers < 3 {
            return;
        }
        let mut animals: Vec<_> = world
            .animals()
            .into_iter()
            .filter(|a| {
                a.food_remaining > 0
                    && matches!(a.kind, AnimalKind::Sheep | AnimalKind::Deer)
                    && distance_squared(a.position.tile_floor(), turn.home)
                        < if a.kind == AnimalKind::Sheep { 400 } else { 196 }
            })
            .collect();
        animals.sort_by_key(|a| {
            (
                a.kind != AnimalKind::Sheep,
                distance_squared(a.position.tile_floor(), turn.home),
            )
        });
        let Some(animal) = animals.first() else {
            return;
        };
        let at = animal.position.tile_floor();
        let busy = turn
            .units
            .iter()
            .filter(|u| {
                matches!(
                    u.state.task,
                    UnitTask::Hunting | UnitTask::Shepherding
                )
            })
            .count();
        let want = (turn.villagers / 3).clamp(2, 6);
        if busy >= want || !self.ready(turn, 10, 0, 6) {
            return;
        }
        let units = self.builders(world, turn, at, want - busy);
        if !units.is_empty() && world.land_reachable(turn.units.iter().find(|u| u.id() == units[0]).map_or(at, Unit::tile), at) {
            orders.send(Order::Hunt {
                units,
                animal: animal.id,
            });
        }
    }

    /// Idle Villagers that no Steward has taken get work after a while.
    fn hands(&mut self, world: &World, turn: &Turn, orders: &mut Orders) {
        let seated = turn
            .buildings
            .iter()
            .any(|b| b.garrison().iter().any(|g| g.kind == UnitKind::Steward));
        let mut sent = 0;
        for unit in turn
            .units
            .iter()
            .filter(|u| u.kind() == UnitKind::Villager && u.idle())
        {
            let key = unit.id().into_key();
            let Some(since) = self.cooldown.get(&(11, key)).copied() else {
                self.cooldown.insert((11, key), turn.now);
                continue;
            };
            let patience = if seated { 12 } else { 1 } * turn.hz;
            if turn.now < since + patience {
                continue;
            }
            // Stale marks start over.
            self.cooldown.remove(&(11, key));
            if turn.now > since + patience + 15 * turn.hz {
                continue;
            }
            let order = [
                turn.bank.food,
                turn.bank.wood * 3 / 2,
                turn.bank.gold * 2,
            ];
            let kind = match order.iter().enumerate().min_by_key(|(_, v)| **v) {
                Some((0, _)) => ResourceKind::Food,
                Some((2, _)) if turn.age > Age::Dark => ResourceKind::Gold,
                _ => ResourceKind::Wood,
            };
            let node = world
                .nearest_resource(kind, unit.tile())
                .or_else(|| world.nearest_resource(ResourceKind::Wood, unit.tile()));
            if let Some(node) = node
                && world.land_reachable(unit.tile(), unit.tile())
            {
                orders.send(Order::Gather {
                    unit: unit.id(),
                    resource: node.id,
                });
                sent += 1;
                if sent >= 10 {
                    break;
                }
            }
        }
    }

    /// Villagers next to enemy soldiers go under the nearest roof, and come out when it is quiet.
    fn shelter(&mut self, turn: &Turn, orders: &mut Orders) {
        let armed: Vec<TileCoord> = turn
            .enemies
            .iter()
            .filter(|u| war::is_soldier(u))
            .map(Unit::tile)
            .collect();
        let roofs: Vec<&Building> = turn
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(b.kind(), BuildingKind::TownCenter | BuildingKind::Castle)
            })
            .collect();
        let mut room: Vec<usize> = roofs
            .iter()
            .map(|b| 14usize.saturating_sub(b.garrison().len()))
            .collect();
        if armed.len() >= 3 {
            let mut sent = 0;
            for unit in turn.units.iter().filter(|u| u.kind() == UnitKind::Villager) {
                let close = armed
                    .iter()
                    .filter(|a| distance_squared(**a, unit.tile()) <= 49)
                    .count();
                if close < 2 {
                    continue;
                }
                let roof = roofs
                    .iter()
                    .enumerate()
                    .filter(|(i, b)| {
                        room[*i] > 0 && distance_squared(b.center(), unit.tile()) < 24 * 24
                    })
                    .min_by_key(|(_, b)| distance_squared(b.center(), unit.tile()));
                if let Some((index, roof)) = roof
                    && self.ready(turn, 12, unit.id().into_key(), 8)
                {
                    room[index] -= 1;
                    orders.send(Order::Garrison {
                        unit: unit.id(),
                        building: roof.id(),
                    });
                    sent += 1;
                    if sent >= 30 {
                        break;
                    }
                }
            }
        }
        for roof in roofs {
            let clear = armed
                .iter()
                .all(|a| distance_squared(*a, roof.center()) > 14 * 14);
            if !clear {
                continue;
            }
            for inside in roof
                .garrison()
                .iter()
                .filter(|g| g.kind == UnitKind::Villager)
            {
                if self.ready(turn, 13, inside.id.into_key(), 6) {
                    orders.send(Order::Ungarrison {
                        building: roof.id(),
                        unit: Some(inside.id),
                    });
                }
            }
        }
    }
}

/// A point `tiles` from `from` in the direction of `to`, never past it.
pub fn step(from: TileCoord, to: TileCoord, tiles: i32) -> TileCoord {
    let distance = (distance_squared(from, to) as f64).sqrt();
    if distance <= f64::from(tiles) {
        return to;
    }
    let part = f64::from(tiles) / distance;
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}

fn building_key(index: usize) -> u64 {
    index as u64
}

fn kind_key(kind: BuildingKind) -> u64 {
    kind as u64
}

/// A stable number for an entity, for cooldown tables.
pub trait Key {
    fn into_key(&self) -> u64;
}

impl Key for aoe_sdk::EntityId {
    fn into_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}
