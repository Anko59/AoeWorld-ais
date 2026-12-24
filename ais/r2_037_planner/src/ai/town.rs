//! The town: carries out what the agenda (plan.rs) buys, finds the places for it, and does the
//! chores no Steward does: hunting, wolves, shelter, forgotten foundations, idle hands. Most chores
//! are taken over from Flood Tide (r2_032) and Famine and Flood (r1_013).
use super::plan::{Lines, Town};
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{
    Age, AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Tech,
    TileCoord, Unit, UnitKind as U, UnitTask, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Every Town Center feeds Villagers for itself, without an end.
pub fn crowd(towns: usize) -> usize {
    (190 + 35 * towns.saturating_sub(4)).min(420)
}

impl Ai {
    pub fn run_realm(&mut self, turn: &mut Turn<'_>, eco: &Economy) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let buildings = world.my_buildings(None);
        let villagers = world.my_units(Some(U::Villager));
        let hidden = buildings
            .iter()
            .flat_map(|b| b.garrison())
            .filter(|g| g.kind == U::Villager)
            .count();
        let queued: usize = buildings
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && Some(u.id()) != self.war.spy && u.kind() != U::Scout)
            .count();
        let coming: usize = buildings
            .iter()
            .flat_map(|b| b.state.queued_units())
            .filter(|k| !matches!(*k, U::Villager | U::Steward | U::FishingShip))
            .count();
        let count = villagers.len() + hidden + queued;
        let stock = eco.stockpile();
        let age = eco.age();
        let can = |kind: B| world.civilisation().is_none_or(|c| c.building_available(kind));
        let riders = *self.riders.get_or_insert_with(|| {
            can(B::Stable)
                && world.civilisation().is_none_or(|c| {
                    c.training_options(B::Stable, Age::Castle, &[]).contains(&U::Knight)
                })
        });
        let town = Town {
            home,
            buildings,
            villagers,
            count,
            soldiers: soldiers + coming,
            age,
            stock,
            raided: self.home_hit > 0 && turn.now < self.home_hit + 20 * turn.hz,
            lance: riders && matches!(age, Age::Castle | Age::Imperial),
            farmless: !can(B::Farm),
        };
        // A hungry army strikes at half speed and nobody new is trained: its bread is not for sale.
        turn.bank.food = turn.bank.food.saturating_sub((soldiers as u32 * 2).min(300));
        // A larder kept empty by training is healthy; only no deliveries at all are a famine.
        let fed = eco.state.recent_deliveries[0];
        if fed >= 20 || stock.food >= 120 || world.seconds() < 150 {
            self.fed_at = turn.now;
        }
        self.starving = turn.now > self.fed_at + 20 * turn.hz;
        self.woodless = count >= 14
            && world.seconds() > 480
            && stock.wood < 130
            && (eco.state.recent_deliveries[1] as usize) < count * 3 / 2;

        let mut busy: BTreeSet<EntityId> = BTreeSet::new();
        self.survey(turn, eco, &town);
        self.shelter(turn, home, &town.buildings);
        self.beasts(turn, home, &town.villagers, &mut busy);
        self.seat(turn, &town);
        self.finish_foundations(turn, &town, &mut busy);
        self.rescue(turn, &town, fed, &mut busy);
        if town.castle() {
            self.settle(turn, &town, &mut busy);
        }
        let goals = self.agenda(turn, eco, &town);
        self.foresee(turn, &town, &goals);
        self.execute(turn, &town, &goals, &mut busy);
        if town.castle() {
            self.develop(turn, &town, &mut busy);
        }
        if world.seconds() < 1000 && self.due("early", turn.now, 60 * turn.hz) {
            let on = |k| town.villagers.iter().filter(|v| v.state.gathering == Some(k)).count();
            let (wild, sea) = self.wild_food(turn, home);
            eprintln!(
                "{}s v{} idle {} hunt {} food {} wood {} gold {} | f{} w{} g{} wild {wild} sea {sea} | {}",
                world.seconds(),
                town.count,
                town.villagers.iter().filter(|v| v.idle()).count(),
                town.villagers.iter().filter(|v| v.state.hunt_target.is_some()).count(),
                on(ResourceKind::Food),
                on(ResourceKind::Wood),
                on(ResourceKind::Gold),
                stock.food,
                stock.wood,
                stock.gold,
                self.plan.describe()
            );
        }
        if self.woodless && world.seconds() >= 900 && self.due("dry", turn.now, 240 * turn.hz) {
            eprintln!(
                "{}s woodless: v{count} f{} w{} g{} next forest {:?}, {}",
                world.seconds(),
                stock.food,
                stock.wood,
                stock.gold,
                self.wood_spot(turn, &town),
                self.plan.describe()
            );
        }
        self.trade(turn, eco, &town);
        self.hands(turn, &town, &mut busy);
        self.steer(turn, &town, &mut busy);
    }

    /// Two schools of this kind have nothing to do: money is short, not room.
    pub fn rests(&self, buildings: &[Building], kind: B) -> bool {
        let idle = |b: &&Building| {
            b.kind() == kind && b.complete() && b.state.production_queue.is_empty()
        };
        buildings.iter().filter(idle).count() >= 2
    }

    // --- What the agenda buys.

    /// One Villager after the other from every Town Center. False when food is short.
    pub fn raise(&mut self, turn: &mut Turn<'_>, town: &Town, soon: bool) -> bool {
        let mut enough = true;
        for b in town.buildings.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = b.state.production_queue.len();
            if queue >= 1 + usize::from(soon && turn.bank.food > 250) {
                continue;
            }
            // The next one is paid just before the last one is born, not half a minute early.
            if queue == 1
                && b.state.production_queue.first().is_some_and(|e| {
                    e.total_ticks.saturating_sub(e.progress_ticks) > 3 * turn.hz
                })
                && turn.bank.food < 600
            {
                continue;
            }
            if turn.pay(turn.unit_cost(U::Villager)) {
                let order = Order::Train { building: b.id(), kind: U::Villager };
                self.send(turn, order, Ask::Other("villager"));
            } else {
                enough = false;
            }
        }
        enough
    }

    pub fn advance(&mut self, turn: &mut Turn<'_>, town: &Town, tech: Tech) -> bool {
        let Some(b) = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .min_by_key(|b| b.state.production_queue.len())
        else {
            return false;
        };
        if b.state.production_queue.len() > 0 || !turn.pay(turn.tech_cost(tech)) {
            return false;
        }
        eprintln!(
            "{}s {tech:?} with {} Villagers, {} soldiers",
            turn.world.seconds(),
            town.count,
            town.soldiers
        );
        self.send(turn, Order::Research { building: b.id(), tech }, Ask::Study(tech));
        true
    }

    pub fn study(&mut self, turn: &mut Turn<'_>, town: &Town, tech: Tech) -> bool {
        let table = rules::technologies();
        let Some(row) = table.iter().find(|r| r.tech == tech) else { return true };
        let Some(b) = town
            .buildings
            .iter()
            .filter(|b| b.kind() == row.building && b.complete())
            .min_by_key(|b| b.state.production_queue.len())
        else {
            return true;
        };
        // A Town Center that studies raises nobody: only when it is free, and one at a time.
        let most = usize::from(b.kind() != B::TownCenter);
        if b.state.production_queue.len() > most {
            return true;
        }
        if !turn.pay(turn.tech_cost(tech)) {
            return false;
        }
        self.bad_techs.insert(tech as u8, turn.now + 3 * turn.hz);
        self.send(turn, Order::Research { building: b.id(), tech }, Ask::Study(tech));
        true
    }

    pub fn lacks(&self, turn: &Turn<'_>, tech: Tech) -> bool {
        turn.world
            .civilisation()
            .is_some_and(|c| !c.technologies().iter().any(|row| row.tech == tech))
    }

    /// Soldiers from every free school, those who answer the enemy we have seen.
    pub fn train(&mut self, turn: &mut Turn<'_>, town: &Town) {
        let world = turn.world;
        let known = turn.research.clone();
        let (castle, lance, soldiers) = (town.castle(), town.lance, town.soldiers);
        let options = |building: B| match world.civilisation() {
            Some(c) => c.training_options(building, town.age, &known),
            None => rules::training_options(building, town.age, &known),
        };
        let pick = |building: B, line: U| {
            let options = options(building);
            let found = options.iter().find(|k| rules::unit_profile(**k).line == line);
            // Some civilisations break walls with something else than rams.
            let other = || {
                options.iter().find(|k| {
                    let p = rules::unit_profile(**k);
                    line == U::BatteringRam && p.siege && p.range == 0
                })
            };
            found.or_else(other).copied()
        };
        let mut lines: Lines = BTreeMap::new();
        let mut rams = 0;
        for u in world.my_units(None).iter().filter(|u| u.is_military()) {
            let p = self.profile(u.kind());
            *lines.entry(p.line as u16).or_insert(0) += 1;
            rams += usize::from(p.siege);
        }
        let of_line = |line: U| lines.get(&(line as u16)).copied().unwrap_or(0);
        let foe_riders = self.riders_seen();
        let bowmen = self.bows_seen();
        let (spears, swords, skirms) =
            (of_line(U::Spearman), of_line(U::Militia), of_line(U::Skirmisher));
        // Neither rams nor Knights: swords must hack the Town Centers down.
        let hackers = castle
            && self.riders == Some(false)
            && town.count >= 40
            && pick(B::SiegeWorkshop, U::BatteringRam).is_none();
        let swords_wanted = if hackers { (soldiers / 3).max(12) } else { soldiers / 6 };
        // Our own Knights answer riders too: fewer spears then.
        let riders = if lance { foe_riders / 3 } else { foe_riders };
        // Who is trained next to the enemy fights five minutes earlier.
        let field: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| super::war::trains(k.kind))
            .map(super::Known::center)
            .collect();
        let mut makers: Vec<(usize, usize, i64, EntityId, &Building)> = town
            .buildings
            .iter()
            .filter(|b| {
                b.complete()
                    && matches!(
                        b.kind(),
                        B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop
                    )
            })
            .map(|b| {
                let rank = match b.kind() {
                    // Spearmen before Archers while more riders were seen than we have spears.
                    B::Barracks if riders >= 2 && spears < riders + 2 => 0,
                    B::Barracks if hackers && swords < swords_wanted => 0,
                    B::SiegeWorkshop => 0,
                    B::Stable => 1,
                    B::ArcheryRange => 2,
                    _ => 3,
                };
                let road =
                    field.iter().map(|f| distance_squared(*f, b.center())).min().unwrap_or(0);
                (rank, b.state.production_queue.len(), road, b.id(), b)
            })
            .collect();
        makers.sort_by_key(|m| (m.0, m.1, m.2, m.3));
        // Whoever stops at a number dies beside full stores.
        let flush = turn.bank.food > 1500 && turn.bank.gold > 1000;
        let limit = match town.age {
            Age::Dark => 4,
            Age::Feudal => 10 + town.count / 2,
            _ if flush => 1400,
            _ => (20 + town.count * 5 / 2).min(700),
        };
        // Food without gold is no reason to stand idle.
        let glut = castle && turn.bank.food > 1600;
        let deep = if flush { 5 } else if glut { 3 } else { 2 };
        let short = world.economy().is_some_and(|e| e.state.food_upkeep_shortage);
        let crowded = soldiers >= limit || (short && soldiers > 30);
        let rams_wanted = if soldiers >= 50 { 7 + soldiers / 45 } else { 4 };
        let knight = if lance { pick(B::Stable, U::Knight) } else { None };
        // Fields give more than the gold mines: Light Cavalry is an army of food alone.
        let light = if lance {
            options(B::Stable).into_iter().find(|k| matches!(*k, U::Hussar | U::LightCavalry))
        } else {
            None
        };
        let mut held = false;
        for (_, queue, _, _, b) in makers {
            let kind = match b.kind() {
                B::SiegeWorkshop if rams < rams_wanted && queue == 0 && soldiers >= 8 => {
                    pick(B::SiegeWorkshop, U::BatteringRam)
                }
                _ if queue >= deep => None,
                B::Stable if !crowded && turn.bank.food > 700 && turn.bank.gold < 160 => {
                    light.or(knight)
                }
                B::Stable if !crowded => knight,
                B::ArcheryRange if !crowded || (town.raided && soldiers < limit + 10) => {
                    let broke = turn.bank.gold < 45 && (skirms * 3 < soldiers || soldiers < 12);
                    // Skirmishers cost no gold and win against bows, whatever else we train.
                    let broke = broke || (turn.bank.gold < 45 && glut);
                    if (skirms < bowmen.min(soldiers / if lance { 4 } else { 2 }) || broke)
                        && turn.bank.food > 100
                        && turn.bank.wood > 60
                    {
                        pick(B::ArcheryRange, U::Skirmisher)
                    } else {
                        pick(B::ArcheryRange, U::Archer)
                            .or_else(|| pick(B::ArcheryRange, U::Skirmisher))
                    }
                }
                B::Barracks if town.age == Age::Dark => {
                    if town.raided && soldiers < 4 { pick(B::Barracks, U::Militia) } else { None }
                }
                B::Barracks
                    if ((queue == 0 || glut) && !crowded)
                        || (riders >= 2 && spears < riders + 2) =>
                {
                    if riders > 0 && spears < (riders + 2).min(40) {
                        pick(B::Barracks, U::Spearman)
                    } else if glut {
                        // A swordsman costs a third of the gold of a bowman, a spearman none.
                        if turn.bank.gold >= 60 || turn.bank.wood < 200 {
                            pick(B::Barracks, U::Militia)
                        } else {
                            pick(B::Barracks, U::Spearman)
                        }
                    } else if (town.raided && soldiers < 10)
                        || (turn.bank.wood < 25 && turn.bank.gold > 300 && turn.bank.food > 200)
                    {
                        pick(B::Barracks, U::Militia)
                    } else if !lance
                        && swords < swords_wanted
                        && turn.bank.food > if hackers { 150 } else { 400 }
                        && town.count >= 40
                    {
                        pick(B::Barracks, U::Militia)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            let Some(kind) = kind else { continue };
            // A second unit in the queue only when money lies about.
            let cheap = Some(kind) == light;
            let cheap = cheap || (glut && turn.unit_cost(kind).gold <= 25);
            if queue > 0 && (turn.bank.food < 200 || (turn.bank.gold < 250 && !cheap)) {
                continue;
            }
            let cost = turn.unit_cost(kind);
            if turn.pay(cost) {
                let order = Order::Train { building: b.id(), kind };
                self.send(turn, order, Ask::Other("soldier"));
            } else if !held && matches!(b.kind(), B::SiegeWorkshop | B::Stable) {
                // The gold of the next Knight is not for Archers: they wait for it in this round.
                held = true;
                if turn.bank.gold < 300 {
                    turn.bank.gold = turn.bank.gold.min(44);
                }
            }
        }
    }

    // --- Stewards.

    pub fn wants_steward(&self, turn: &Turn<'_>, town: &Town) -> bool {
        let empty = town.buildings.iter().any(|b| {
            b.kind() == B::TownCenter
                && b.complete()
                && !b.garrison().iter().any(|g| g.kind == U::Steward)
        });
        empty
            && turn.world.my_units(Some(U::Steward)).is_empty()
            && !town
                .buildings
                .iter()
                .any(|b| b.state.queued_units().any(|k| k == U::Steward))
    }

    pub fn hire(&mut self, turn: &mut Turn<'_>, town: &Town) -> bool {
        let Some(b) = town
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::TownCenter
                    && b.complete()
                    && !b.garrison().iter().any(|g| g.kind == U::Steward)
            })
            .min_by_key(|b| b.state.production_queue.len())
        else {
            return true;
        };
        if !turn.pay(turn.unit_cost(U::Steward)) {
            return false;
        }
        let order = Order::Train { building: b.id(), kind: U::Steward };
        self.send(turn, order, Ask::Other("new steward"));
        true
    }

    /// A Steward without a seat goes to the nearest empty Town Center.
    fn seat(&mut self, turn: &mut Turn<'_>, town: &Town) {
        let roaming = turn.world.my_units(Some(U::Steward));
        let Some(steward) = roaming.iter().find(|u| u.idle()) else { return };
        if !self.due("seat", turn.now, 6 * turn.hz) {
            return;
        }
        let at = steward.tile();
        let empty = town
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::TownCenter
                    && b.complete()
                    && !b.garrison().iter().any(|g| g.kind == U::Steward)
            })
            .min_by_key(|t| distance_squared(t.center(), at));
        if let Some(b) = empty {
            let order = Order::Garrison { unit: steward.id(), building: b.id() };
            self.send(turn, order, Ask::Other("seat"));
        }
    }

    // --- Places.

    /// Where the next Town Center goes: a gold or wood field away from the other towns.
    pub fn expansion(&mut self, turn: &Turn<'_>, town: &Town) -> TileCoord {
        let world = turn.world;
        let home = town.home;
        let towns: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 48))
            .into_iter()
            .chain(world.resources_in(Some(ResourceKind::Wood), around(home, 32)))
            .filter(|n| {
                towns.iter().all(|t| !near(*t, n.tile, 18))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 30))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(n.tile, home, 2)))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map_or(home, |n| n.tile)
    }

    /// A Castle over each town, on the enemy's side.
    pub fn fort_spot(&self, town: &Town) -> TileCoord {
        let castles: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::Castle)
            .map(Building::center)
            .collect();
        let at = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .find(|t| !castles.iter().any(|c| near(*c, *t, 18)))
            .unwrap_or(town.home);
        let foe = self
            .known
            .values()
            .map(super::Known::center)
            .min_by_key(|k| (distance_squared(*k, at), *k));
        foe.map_or(at, |f| super::toward(at, f, 8))
    }

    pub fn mill_spot(&self, turn: &Turn<'_>, town: &Town, again: bool) -> TileCoord {
        let world = turn.world;
        world
            .resources_in(Some(ResourceKind::Food), around(town.home, 16))
            .into_iter()
            .filter(|n| !again && !world.known_water(n.tile))
            .min_by_key(|n| (distance_squared(n.tile, town.home), n.id))
            .map_or(town.home, |n| n.tile)
    }

    /// A forest for the next Lumber Camp when little wood comes in for so many hands.
    pub fn wood_spot(&self, turn: &Turn<'_>, town: &Town) -> Option<TileCoord> {
        let (home, count) = (town.home, town.count);
        let camps: Vec<&Building> =
            town.buildings.iter().filter(|b| b.kind() == B::LumberCamp).collect();
        let cutters = town
            .villagers
            .iter()
            .filter(|v| v.state.gathering == Some(ResourceKind::Wood))
            .count();
        // Many cutters who bring little walk too far.
        let slow = cutters >= 7 && self.plan.income[1] < 0.2 * cutters as f64;
        if count < 13
            || camps.is_empty()
            || camps.iter().any(|b| !b.complete())
            || (self.plan.income[1] * 60.0 >= count as f64 * 3.0 && !slow)
            || camps.len() * 6 > cutters.max(12) + 6
            || town.stock.wood > 400
        {
            return None;
        }
        let world = turn.world;
        // Camps are not soldiers: ten of them in the Feudal Age left a realm without a guard.
        if !town.castle() && camps.len() >= 2 + count / 10 {
            return None;
        }
        // Whoever has no wood never reaches the Castle Age: the first camps may lie far out.
        let reach = if self.woodless && (town.castle() || camps.len() < 3) { 85 } else { 46 };
        let trees = world.resources_in(Some(ResourceKind::Wood), around(home, reach));
        let few = if self.woodless { 2 } else { 6 };
        let apart = if self.woodless { 6 } else { 9 };
        // A camp that still has its forest needs hands, not a neighbour.
        let rich = camps
            .iter()
            .filter(|c| trees.iter().filter(|t| near(t.tile, c.center(), 7)).count() >= 6)
            .count();
        if rich * 14 > count.min(90) || (rich * 9 > count && !self.woodless) {
            return None;
        }
        let mut cells: BTreeMap<(i32, i32), (usize, TileCoord)> = BTreeMap::new();
        for t in &trees {
            let cell = (t.tile.x.div_euclid(7), t.tile.y.div_euclid(7));
            let entry = cells.entry(cell).or_insert((0, t.tile));
            entry.0 += 1;
            if distance_squared(t.tile, home) < distance_squared(entry.1, home) {
                entry.1 = t.tile;
            }
        }
        cells
            .into_values()
            .filter(|(size, at)| {
                *size >= few
                    && !camps.iter().any(|c| near(c.center(), *at, apart))
                    && !self.known.values().any(|k| near(k.center(), *at, 24))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(*at, home, 2)))
            })
            .min_by_key(|(size, at)| {
                (distance_squared(*at, home) - 6 * (*size).min(30) as i64, *at)
            })
            .map(|(_, at)| at)
    }

    /// Five miners fill a gold tile, so it is tiles that a rich town lacks and not hands.
    pub fn gold_spot(&self, turn: &Turn<'_>, town: &Town) -> Option<TileCoord> {
        let mines: Vec<&Building> =
            town.buildings.iter().filter(|b| b.kind() == B::MiningCamp).collect();
        let wanted = if town.castle() {
            (town.count / 12).clamp(2, 14)
        } else {
            1 + usize::from(town.count >= 34)
        };
        if mines.len() >= wanted
            || town.stock.gold > 900
            || self.plan.income[2] * 60.0 > town.count as f64 * 7.0
            || mines.iter().any(|b| !b.complete())
        {
            return None;
        }
        let world = turn.world;
        let home = town.home;
        world
            .resources_in(Some(ResourceKind::Gold), around(home, 95))
            .into_iter()
            .filter(|n| {
                !mines.iter().any(|b| near(b.center(), n.tile, 6))
                    && !self.known.values().any(|k| near(k.center(), n.tile, 26))
                    && (!world.land_known(home)
                        || world.land_reachable(home, super::toward(n.tile, home, 2)))
            })
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map(|n| n.tile)
    }

    /// A coast with little to eat on land: a Dock and boats feed the town, as nothing else can.
    pub fn wants_dock(&self, turn: &Turn<'_>, town: &Town) -> bool {
        if town.age != Age::Dark || town.total(B::Dock) > 0 || town.total(B::House) == 0 {
            return false;
        }
        let (land, sea) = self.wild_food(turn, town.home);
        sea > 300 && land < 700
    }

    pub fn fish_spot(&self, turn: &Turn<'_>, home: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        world
            .resources_in(Some(ResourceKind::Food), around(home, 28))
            .into_iter()
            .filter(|n| world.known_water(n.tile))
            .min_by_key(|n| (distance_squared(n.tile, home), n.id))
            .map(|n| n.tile)
    }

    pub fn wants_boat(&self, turn: &Turn<'_>, town: &Town) -> bool {
        if town.done(B::Dock) == 0 {
            return false;
        }
        let (land, sea) = self.wild_food(turn, town.home);
        (land < 700 || self.starving)
            && sea > 0
            && turn.world.my_units(Some(U::FishingShip)).len() < 7
    }

    pub fn launch_boat(&mut self, turn: &mut Turn<'_>, town: &Town) -> bool {
        let Some(dock) = town
            .buildings
            .iter()
            .find(|b| b.kind() == B::Dock && b.complete() && b.state.production_queue.is_empty())
        else {
            return true;
        };
        if !turn.pay(turn.unit_cost(U::FishingShip)) {
            return false;
        }
        let order = Order::Train { building: dock.id(), kind: U::FishingShip };
        self.send(turn, order, Ask::Other("boat"));
        true
    }

    /// Food near home that nobody planted: on land (berries, sheep, carcasses) and in the water.
    pub fn wild_food(&self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        for n in world.resources_in(Some(ResourceKind::Food), around(home, 28)) {
            if world.known_water(n.tile) {
                sea += u32::from(n.remaining);
            } else if near(n.tile, home, 18)
                && (!world.land_known(home)
                    || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                        let beside = TileCoord::new(n.tile.x + d.0, n.tile.y + d.1);
                        world.land_reachable(home, beside)
                    }))
            {
                land += u32::from(n.remaining);
            }
        }
        for a in world.animals() {
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0)
            {
                land += u32::from(a.food_remaining);
            }
        }
        (land, sea)
    }

    /// One more farm beside a Mill or Town Center; its builder farms it and the Steward keeps it.
    /// False when the wood for it is missing.
    pub fn field(&mut self, turn: &mut Turn<'_>, town: &Town, busy: &mut BTreeSet<EntityId>) -> bool {
        let home = town.home;
        let open = town.buildings.iter().filter(|b| b.kind() == B::Farm && !b.complete()).count();
        if open >= 3 + town.count / 40 {
            return true;
        }
        if town.done(B::Mill) == 0 {
            // The Mill is on the agenda itself.
            return true;
        }
        let mut drops: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Mill))
            .map(Building::center)
            .collect();
        drops.sort_by_key(|d| (distance_squared(*d, home), *d));
        let plots: Vec<TileCoord> = town
            .buildings
            .iter()
            .filter(|b| b.kind() == B::Farm)
            .map(Building::center)
            .collect();
        // Eight plots fit around a drop-off; the first one with room gets the next.
        let place = drops
            .iter()
            .find(|d| {
                plots.iter().filter(|p| near(**p, **d, 8)).count() < 8
                    && !self.bad_goals.contains_key(*d)
            })
            .copied();
        if let Some(at) = place {
            let blocked = self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now);
            if !blocked && !turn.has(turn.building_cost(B::Farm)) {
                return false;
            }
            if !self.build(turn, B::Farm, at, 7, 1, &town.villagers, busy)
                && !blocked
                && self.no_site.get(&B::Farm).is_some_and(|t| *t > turn.now + 5 * turn.hz)
            {
                // No room here for a while: look beside the next one.
                self.bad_goals.insert(at, turn.now + 90 * turn.hz);
                self.no_site.remove(&B::Farm);
            }
            return true;
        }
        let mills = town.total(B::Mill);
        if mills < 9 + town.count / 40 && mills == town.done(B::Mill) {
            if !turn.has(turn.building_cost(B::Mill)) {
                return false;
            }
            let ring =
                [(13, 0), (0, 13), (-13, 0), (0, -13), (13, 13), (-13, -13), (13, -13), (-13, 13)];
            let bases = &self.war.bases;
            let around = if bases.len() > 1 && mills >= 6 { bases[mills % bases.len()] } else { home };
            let d = ring[(turn.now / (6 * turn.hz)) as usize % ring.len()];
            let at = TileCoord::new(around.x + d.0, around.y + d.1);
            self.build(turn, B::Mill, at, 8, 1, &town.villagers, busy);
        }
        true
    }

    /// The nearest free site a Villager can walk to; mountains need a wide search.
    fn site(
        &mut self,
        turn: &Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        villagers: &[Unit],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let layers = match kind {
            // A camp far from its trees, or a field far from its Mill, is worth nothing.
            B::LumberCamp | B::MiningCamp => [(radius, 0), (radius + 4, 0), (radius + 8, 0)],
            B::Farm if self.starving => [(radius, 0), (radius + 4, 0), (radius + 10, 0)],
            B::Farm => [(radius, 0), (radius + 1, 0), (radius + 3, 0)],
            B::Dock => [(radius, 0), (radius + 8, 0), (radius + 16, 0)],
            // A colony belongs where it was planned, or nobody finds its foundation again.
            B::TownCenter if radius <= 14 => [(radius, 1), (radius, 0), (radius + 8, 0)],
            _ => [(radius, 1), (radius + 12, 0), (60, 0)],
        };
        let walker = villagers
            .iter()
            .min_by_key(|v| (distance_squared(v.tile(), at), v.id()))?
            .tile();
        let mut avoid: Vec<TileCoord> = self.bad_sites.iter().map(|(tile, _)| *tile).collect();
        for (reach, space) in layers {
            for _ in 0..3 {
                let Some(site) = world.find_build_site(kind, at, reach, space, &avoid) else {
                    break;
                };
                let beside = [
                    TileCoord::new(site.x - 1, site.y),
                    TileCoord::new(site.x + kind.side(), site.y),
                    TileCoord::new(site.x, site.y - 1),
                    TileCoord::new(site.x, site.y + kind.depth()),
                ];
                if !world.land_known(walker)
                    || beside.iter().any(|t| world.land_reachable(walker, *t))
                {
                    return Some(site);
                }
                avoid.push(site);
                self.bad_sites.push((site, turn.now + 120 * turn.hz));
            }
        }
        None
    }

    /// Places a building near a tile. False when it could not be paid or placed.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        &mut self,
        turn: &mut Turn<'_>,
        kind: B,
        at: TileCoord,
        radius: i32,
        hands: usize,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) -> bool {
        // What cannot be placed must not hold back the wood for everything else.
        if self.no_site.get(&kind).is_some_and(|until| *until > turn.now)
            || turn.world.civilisation().is_some_and(|c| !c.building_available(kind))
        {
            return false;
        }
        let cost = turn.building_cost(kind);
        if !turn.has(cost) {
            return false;
        }
        // The verdict and the foundation arrive a decision later.
        self.no_site.insert(kind, turn.now + 3 * turn.hz);
        let Some(origin) = self.site(turn, kind, at, radius, villagers) else {
            *self.refusals.entry(format!("no site {kind:?}")).or_insert(0) += 1;
            self.no_site.insert(kind, turn.now + 10 * turn.hz);
            return false;
        };
        let mut builders = Vec::new();
        for _ in 0..hands {
            if let Some(v) = free_hand(villagers, origin, busy) {
                busy.insert(v.id());
                builders.push(v.id());
            }
        }
        if builders.is_empty() {
            return false;
        }
        turn.pay(cost);
        let order = Order::Build { builders, kind, origin };
        self.send(turn, order, Ask::Site(kind, origin));
        true
    }

    // --- Chores.

    /// Somebody goes back to every foundation that made no progress for a while.
    fn finish_foundations(
        &mut self,
        turn: &mut Turn<'_>,
        town: &Town,
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("foundations", turn.now, 12 * turn.hz) {
            return;
        }
        let mut progress = BTreeMap::new();
        // Only boats build fish traps.
        for b in town.buildings.iter().filter(|b| !b.complete() && b.kind() != B::FishTrap) {
            let at = b.state.progress_permille;
            progress.insert(b.id(), at);
            if self.progress.get(&b.id()) != Some(&at) {
                continue;
            }
            let hands = if matches!(b.kind(), B::TownCenter | B::Castle) { 3 } else { 1 };
            let mut builders = Vec::new();
            for _ in 0..hands {
                if let Some(v) = free_hand(&town.villagers, b.center(), busy) {
                    busy.insert(v.id());
                    builders.push(v.id());
                }
            }
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: b.id() };
                self.send(turn, order, Ask::Other("construct"));
            }
        }
        self.progress = progress;
    }

    /// Nothing eaten for a minute: whoever walks after food he never reaches cuts wood instead.
    fn rescue(&mut self, turn: &mut Turn<'_>, town: &Town, fed: u64, busy: &mut BTreeSet<EntityId>) {
        if !self.starving
            || fed > 0
            || turn.world.seconds() < 170
            || !self.due("rescue", turn.now, 30 * turn.hz)
        {
            return;
        }
        for v in &town.villagers {
            if v.state.task == UnitTask::Moving
                && v.state.gathering == Some(ResourceKind::Food)
                && v.state.hunt_target.is_none()
                && let Some(tree) = turn.world.nearest_resource(ResourceKind::Wood, v.tile())
            {
                busy.insert(v.id());
                let order = Order::Gather { unit: v.id(), resource: tree.id };
                self.send(turn, order, Ask::Node(tree.id));
            }
        }
    }

    /// The bell for real raids, back to work as soon as it is quiet.
    fn shelter(&mut self, turn: &mut Turn<'_>, home: TileCoord, buildings: &[Building]) {
        let Some(town) = buildings
            .iter()
            .find(|b| b.kind() == B::TownCenter && b.complete() && near(b.center(), home, 4))
        else {
            return;
        };
        let blades: Vec<TileCoord> = turn
            .world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military())
            .map(Unit::tile)
            .take(80)
            .collect();
        let raiders = blades.iter().filter(|b| near(**b, home, 16)).count();
        let guards = turn
            .world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && near(u.tile(), home, 24))
            .count();
        let hit = self.home_hit > 0 && turn.now < self.home_hit + 6 * turn.hz;
        // Villagers at far camps run for the Town Center when blades come close.
        if !self.belled && self.due("flee", turn.now, 2 * turn.hz) {
            if blades.len() > 1 {
                let mut room = 15usize.saturating_sub(town.garrison().len());
                for v in turn.world.my_units(Some(U::Villager)) {
                    if room == 0 {
                        break;
                    }
                    if near(v.tile(), town.center(), 24)
                        && blades.iter().any(|b| near(*b, v.tile(), 5))
                    {
                        room -= 1;
                        let order = Order::Garrison { unit: v.id(), building: town.id() };
                        self.send(turn, order, Ask::Other("flee"));
                    }
                }
            }
            if raiders == 0
                && town.garrison().iter().any(|g| g.kind == U::Villager)
                && self.due("work", turn.now, 4 * turn.hz)
            {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            }
        }
        if !self.belled {
            if hit && raiders >= 2 && guards < raiders && self.due("bell", turn.now, 6 * turn.hz) {
                self.belled = true;
                let order = Order::TownBell { building: town.id() };
                self.send(turn, order, Ask::Other("bell"));
            }
        } else if (raiders < 2 || guards > raiders + 2) && self.due("work", turn.now, 4 * turn.hz) {
            if town.garrison().iter().any(|g| g.kind == U::Villager) {
                let order = Order::BackToWork { building: town.id() };
                self.send(turn, order, Ask::Other("back to work"));
            } else {
                self.belled = false;
            }
        }
    }

    /// Early sheep, big game, and work for whoever the Stewards leave standing.
    fn hands(&mut self, turn: &mut Turn<'_>, town: &Town, busy: &mut BTreeSet<EntityId>) {
        let world = turn.world;
        let (home, villagers) = (town.home, &town.villagers);
        if town.age == Age::Dark && self.due("herd", turn.now, 8 * turn.hz) {
            // Our sheep come to the door: meat that is carried ten tiles is eaten too late.
            for a in world.animals() {
                let at = a.position.tile_floor();
                if a.kind == AnimalKind::Sheep
                    && a.owner == world.me()
                    && a.owner.is_some()
                    && a.hp > 0
                    && !near(at, home, 5)
                    && near(at, home, 60)
                    && !villagers.iter().any(|v| v.state.hunt_target == Some(a.id))
                {
                    let to = self.standable(world, super::toward(home, at, 4));
                    self.send(turn, Order::Move { unit: a.id, to }, Ask::Other("herd"));
                }
            }
        }
        if town.age == Age::Dark && self.due("sheep", turn.now, 2 * turn.hz) {
            let me = world.me();
            let herd: Vec<_> = world
                .animals()
                .into_iter()
                .filter(|a| {
                    let at = a.position.tile_floor();
                    let mine = a.owner.is_none() || a.owner == me;
                    a.food_remaining > 0
                        && !self.bad_target(a.id)
                        && ((a.kind == AnimalKind::Sheep && mine && near(at, home, 14))
                            || (a.hp == 0 && a.kind != AnimalKind::Wolf && near(at, home, 16)))
                })
                .collect();
            let shepherds = villagers.iter().filter(|v| v.state.hunt_target.is_some()).count();
            let wanted = if villagers.len() < 5 { 3 } else { 6 }.min(herd.len() * 5);
            if shepherds < wanted {
                let mut free: Vec<&Unit> = villagers
                    .iter()
                    .filter(|v| {
                        v.state.hunt_target.is_none()
                            && !busy.contains(&v.id())
                            && v.state.carried.is_none_or(|c| c.amount < 3)
                            && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                            && v.state.gathering != Some(ResourceKind::Wood)
                            && near(v.tile(), home, 20)
                    })
                    .collect();
                free.sort_by_key(|v| (!v.idle(), distance_squared(v.tile(), home), v.id()));
                for v in free.into_iter().take(wanted - shepherds) {
                    // The same order again and again would never let him finish the kill.
                    if !self.due_unit(v.id(), turn.now, 12 * turn.hz) {
                        continue;
                    }
                    let best = herd.iter().min_by_key(|a| {
                        let alive = i64::from(a.hp > 0) * 60;
                        (distance_squared(a.position.tile_floor(), v.tile()) + alive, a.id)
                    });
                    if let Some(a) = best {
                        busy.insert(v.id());
                        let order = Order::Hunt { units: vec![v.id()], animal: a.id };
                        self.send(turn, order, Ask::Animal(a.id));
                    }
                }
            }
        }
        self.big_game(turn, home, villagers, busy);
        // The Steward gives idle Villagers work within seconds; the rest gather.
        if !self.due("idle", turn.now, 10 * turn.hz) {
            return;
        }
        // A manual order takes a Villager away from the Steward: with a Steward seated, only those
        // who stay idle far longer than he needs get one.
        let seated = town.buildings.iter().flat_map(|b| b.garrison()).any(|g| g.steward.is_some());
        let now = turn.now;
        for v in villagers {
            if v.idle() {
                self.idle_since.entry(v.id()).or_insert(now);
            } else {
                self.idle_since.remove(&v.id());
            }
        }
        let patience = if seated { 30 * turn.hz } else { 0 };
        let idle: Vec<&Unit> = villagers
            .iter()
            .filter(|v| {
                v.idle()
                    && !busy.contains(&v.id())
                    && self.idle_since.get(&v.id()).is_some_and(|t| now >= t + patience)
            })
            .collect();
        // Fields without a farmer first.
        let farmers: Vec<TileCoord> = villagers
            .iter()
            .filter(|v| v.state.task == UnitTask::Farming)
            .map(Unit::tile)
            .collect();
        let mut empty: Vec<&Building> = town
            .buildings
            .iter()
            .filter(|b| {
                b.kind() == B::Farm
                    && b.complete()
                    && !farmers.iter().any(|f| near(*f, b.center(), 3))
            })
            .collect();
        for (at, v) in idle.into_iter().take(12).enumerate() {
            if at % 2 == 0
                && let Some(farm) = empty.pop()
                && self.due_unit(v.id(), turn.now, 25 * turn.hz)
            {
                let order = Order::Farm { unit: v.id(), farm: farm.id() };
                self.send(turn, order, Ask::Other("farm"));
                continue;
            }
            let kind = match at % 3 {
                0 => ResourceKind::Food,
                2 if turn.bank.gold < 600 => ResourceKind::Gold,
                _ => ResourceKind::Wood,
            };
            let from = v.tile();
            let node = [kind, ResourceKind::Wood].into_iter().find_map(|kind| {
                let mut nodes = world.resources_in(Some(kind), around(from, 30));
                nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
                nodes
                    .into_iter()
                    .filter(|n| !self.bad_nodes.contains_key(&n.id) && !world.known_water(n.tile))
                    .nth(at / 2)
            });
            if let Some(node) = node {
                let order = Order::Gather { unit: v.id(), resource: node.id };
                self.send(turn, order, Ask::Node(node.id));
            }
        }
    }

    /// One wolf eats ten Villagers one by one, and hunters whose deer is gone go for a boar
    /// alone. Whoever is near stands together at once: a boar killed like that is food as well.
    fn beasts(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if turn.world.seconds() > 2400 || !self.due("beasts", turn.now, turn.hz) {
            return;
        }
        for a in turn.world.animals() {
            let at = a.position.tile_floor();
            let wolf = a.kind == AnimalKind::Wolf;
            let angry = a.kind == AnimalKind::Boar && a.target.is_some();
            if a.hp == 0
                || !(wolf || angry)
                || self.bad_target(a.id)
                || !near(at, home, 30)
                || (wolf && !villagers.iter().any(|v| near(v.tile(), at, 8)))
            {
                continue;
            }
            let on_it = |v: &Unit| {
                v.state.attack_target == Some(a.id) || v.state.hunt_target == Some(a.id)
            };
            let already = villagers.iter().filter(|v| on_it(v)).count();
            let wanted = if wolf { 6 } else { 8 };
            let mut party: Vec<&Unit> = villagers
                .iter()
                .filter(|v| !on_it(v) && !busy.contains(&v.id()) && near(v.tile(), at, 15))
                .collect();
            party.sort_by_key(|v| (distance_squared(v.tile(), at), v.id()));
            party.truncate(wanted - already.min(wanted));
            if party.is_empty() || party.len() + already < 3 {
                continue;
            }
            let units: Vec<EntityId> = party.iter().map(|v| v.id()).collect();
            busy.extend(units.iter().copied());
            let order = if wolf {
                Order::AttackSelection { units, target: a.id }
            } else {
                Order::Hunt { units, animal: a.id }
            };
            self.send(turn, order, Ask::Animal(a.id));
        }
    }

    /// The Steward never hunts. A party takes one boar or deer at a time, and only Villagers who
    /// arrive together: a boar kills those who come one by one.
    fn big_game(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let quiet = self.home_hit == 0 || turn.now > self.home_hit + 30 * turn.hz;
        // Sheep at the door come first: deer meat has a long way home.
        let me = turn.world.me();
        let sheep = turn.world.animals().iter().any(|a| {
            a.kind == AnimalKind::Sheep
                && a.owner == me
                && a.food_remaining > 0
                && !self.bad_target(a.id)
                && near(a.position.tile_floor(), home, 9)
        });
        if villagers.len() < 9
            || (sheep && villagers.len() < 14)
            || turn.world.seconds() > 1500
            || !quiet
            || !self.due("hunt", turn.now, 5 * turn.hz)
        {
            return;
        }
        let game: Vec<_> = turn
            .world
            .animals()
            .into_iter()
            .filter(|a| {
                matches!(a.kind, AnimalKind::Boar | AnimalKind::Deer)
                    && a.food_remaining > 0
                    && !self.bad_target(a.id)
                    && near(a.position.tile_floor(), home, 18)
            })
            .collect();
        let hunting = villagers
            .iter()
            .filter(|v| game.iter().any(|a| v.state.hunt_target == Some(a.id)))
            .count();
        if hunting >= 3 {
            return;
        }
        let Some(prey) = game.iter().min_by_key(|a| {
            // An open carcass rots, so it comes first.
            let alive = i64::from(a.hp > 0) * 400;
            (distance_squared(a.position.tile_floor(), home) + alive, a.id)
        }) else {
            return;
        };
        let at = prey.position.tile_floor();
        let fierce = prey.kind == AnimalKind::Boar && prey.hp > 0;
        let size = if fierce { 8 } else { 4 };
        if fierce && villagers.len() < 13 {
            return;
        }
        let mut party: Vec<(f64, &Unit)> = villagers
            .iter()
            .filter(|v| {
                v.state.hp >= 20
                    && !busy.contains(&v.id())
                    && v.state.carried.is_none_or(|c| c.amount < 7)
                    && !matches!(
                        v.state.task,
                        UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                    )
                    && near(v.tile(), home, 24)
            })
            .map(|v| (super::gap(v.tile(), at), v))
            .collect();
        if party.len() < size {
            return;
        }
        party.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.id().cmp(&b.1.id())));
        // Those whose ways are the most alike.
        let Some(best) = party
            .windows(size)
            .min_by(|a, b| (a[size - 1].0 - a[0].0).total_cmp(&(b[size - 1].0 - b[0].0)))
        else {
            return;
        };
        if fierce && best[size - 1].0 - best[0].0 > 3.5 {
            return;
        }
        let chosen = if fierce { best } else { &party[..size] };
        let units: Vec<EntityId> = chosen.iter().map(|(_, v)| v.id()).collect();
        busy.extend(units.iter().copied());
        let order = Order::Hunt { units, animal: prey.id };
        self.send(turn, order, Ask::Animal(prey.id));
    }
}

/// The best Villager to call away: idle or on wood, near, not already building.
fn free_hand<'a>(
    villagers: &'a [Unit],
    at: TileCoord,
    busy: &BTreeSet<EntityId>,
) -> Option<&'a Unit> {
    villagers
        .iter()
        .filter(|v| {
            !busy.contains(&v.id())
                && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
        })
        .min_by_key(|v| {
            let extra = if v.idle() {
                0
            } else if v.state.task == UnitTask::Farming {
                500
            } else if v.state.gathering == Some(ResourceKind::Wood) {
                60
            } else {
                140
            };
            (distance_squared(v.tile(), at) + extra, v.id())
        })
}
