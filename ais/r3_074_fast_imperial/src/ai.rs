//! Fast Imperial. The seated Steward makes the Villagers and gathers; this AI pays for the
//! buildings in one fixed order (houses, camps and a Mill, Barracks, Range and Blacksmith for the
//! Castle Age, University and Monastery for the Imperial Age, then a Castle), pauses his training
//! while an age is being saved for, and researches by priority. Soldiers wait at home until the
//! Imperial army is large enough; then one army marches on the nearest known enemy building,
//! and the home guard answers any raid within reach of the Town Center.
use aoe_sdk::{
    Age, BuildingKind, CommandResult, Economy, EntityId, Event, Formation, Order,
    ResourceKind, Stockpile, Tech, TileCoord, UnitKind, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

const ZERO: Stockpile = Stockpile {
    food: 0,
    wood: 0,
    gold: 0,
    stone: 0,
};

/// Ages in the order they are researched.
const AGES: [Tech; 3] = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge];

/// Units wanted from each producer, best first. Anything else armed that the building can train
/// is the fallback, except Scouts, which the army code ignores.
const BARRACKS: &[UnitKind] = &[
    UnitKind::Champion,
    UnitKind::TwoHandedSwordsman,
    UnitKind::Halberdier,
    UnitKind::LongSwordsman,
    UnitKind::Pikeman,
    UnitKind::ManAtArms,
    UnitKind::Spearman,
    UnitKind::Militia,
];
const RANGE: &[UnitKind] = &[
    UnitKind::Arbalester,
    UnitKind::Crossbowman,
    UnitKind::EliteSkirmisher,
    UnitKind::Skirmisher,
    UnitKind::Archer,
];
const STABLE: &[UnitKind] = &[
    UnitKind::Paladin,
    UnitKind::Cavalier,
    UnitKind::Knight,
    UnitKind::LightCavalry,
];
const WORKSHOP: &[UnitKind] = &[
    UnitKind::SiegeRam,
    UnitKind::CappedRam,
    UnitKind::Onager,
    UnitKind::BatteringRam,
    UnitKind::Mangonel,
];
const PRODUCERS: [(BuildingKind, &[UnitKind]); 4] = [
    (BuildingKind::Barracks, BARRACKS),
    (BuildingKind::ArcheryRange, RANGE),
    (BuildingKind::Stable, STABLE),
    (BuildingKind::SiegeWorkshop, WORKSHOP),
];

/// What the AI remembers between decisions. The world itself is given anew each time.
#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused for their place, never asked for again.
    refused_sites: Vec<TileCoord>,
    /// Build orders waiting for a verdict, by their number.
    sites_asked: BTreeMap<u64, TileCoord>,
    /// Technologies in research order, read once from the rules.
    techs: Vec<rules::Technology>,
    /// The last settings sent to the Steward, so an unchanged one is not sent again.
    steward_sent: Option<(bool, u8, [u8; 4])>,
    /// The Steward's id, remembered: he is garrisoned in the Town Center, where he is not listed.
    steward_id: Option<EntityId>,
    next_attack_tick: u64,
    next_move_tick: u64,
    /// True while the army marches out (to a building or to explore).
    launched: bool,
    /// Rotates through the points the army explores when no building is known.
    explore: usize,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(events);
        let (Some(economy), Some(town)) = (world.economy(), world.town_center()) else {
            return;
        };
        if self.techs.is_empty() {
            self.techs = prioritised_techs();
        }
        let home = town.center();
        let age = economy.age();
        let stock = economy.stockpile();
        let pending = self.pending_age(world, &economy);
        let reserve = pending.map_or(ZERO, |(_, cost)| cost);
        // Stop training Villagers only when the next age is nearly paid, so the Town Center's
        // queue empties and the research can start.
        let pausing = pending.is_some_and(|(_, cost)| {
            stock.food + 120 >= cost.food && stock.gold + 80 >= cost.gold
        });

        self.steward(world, orders);
        self.train_villagers(world, &economy, orders, pausing);
        self.build(world, &economy, home, orders);
        self.research(world, &economy, orders, reserve);
        self.train(world, &economy, orders, reserve);
        self.army(world, age, home, orders);
    }
}

impl Ai {
    /// Every order gets a verdict. Remember sites refused for their place, or the same one is asked for forever.
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.sites_asked.remove(sequence)
                && matches!(
                    result,
                    CommandResult::RejectedInvalidPlacement
                        | CommandResult::RejectedUnexploredPlacement
                        | CommandResult::RejectedUnreachable
                )
            {
                self.refused_sites.push(site);
            }
        }
    }

    /// The next age not yet researched, when its buildings already stand: what it will cost.
    fn pending_age(&self, world: &World, economy: &Economy) -> Option<(Tech, Stockpile)> {
        let tech = AGES
            .into_iter()
            .find(|tech| !economy.has_researched(*tech))?;
        let entry = self.techs.iter().find(|t| t.tech == tech)?;
        ready(world, economy, entry).then(|| (tech, rules::tech_cost(tech)))
    }

    /// The Steward gathers and builds farms for the economy. His own Villager training stays off:
    /// this AI trains them, so the Town Center's queue is never his to fill. His id is kept from
    /// the first sighting, since a garrisoned Steward is not listed.
    fn steward(&mut self, world: &World, orders: &mut Orders) {
        if let Some(steward) = world.my_units(Some(UnitKind::Steward)).first() {
            self.steward_id = Some(steward.id());
        }
        let Some(unit) = self.steward_id else {
            return;
        };
        let desired = (false, 100u8, [40u8, 30, 20, 10]);
        if self.steward_sent != Some(desired) {
            self.steward_sent = Some(desired);
            orders.send(Order::StewardSettings {
                unit,
                weights: desired.2,
                cap: desired.1,
                training: desired.0,
            });
        }
    }

    /// One Villager per decision from the Town Center with the shortest queue, up to the age's cap.
    fn train_villagers(&self, world: &World, economy: &Economy, orders: &mut Orders, pausing: bool) {
        if pausing || !economy.can_afford(rules::unit_cost(UnitKind::Villager)) {
            return;
        }
        let cap = match economy.age() {
            Age::Dark => 50,
            Age::Feudal => 70,
            Age::Castle => 90,
            Age::Imperial => 100,
        };
        if world.my_units(Some(UnitKind::Villager)).len() >= cap {
            return;
        }
        let town = world
            .my_complete_buildings(Some(BuildingKind::TownCenter))
            .into_iter()
            .filter(|b| b.state.production_queue.len() < 2)
            .min_by_key(|b| b.state.production_queue.len());
        if let Some(town) = town {
            orders.send(Order::Train {
                building: town.id(),
                kind: UnitKind::Villager,
            });
        }
    }

    /// Houses when population is short, then the buildings of `wants` in order. The first
    /// wanted building that is not affordable holds back everything after it.
    fn build(&mut self, world: &World, economy: &Economy, home: TileCoord, orders: &mut Orders) {
        if world.unfinished_buildings().len() >= 3 {
            return;
        }
        let age = rank(economy.age());
        let minute = world.seconds() / 60;
        if economy.free_population() < 6
            && world
                .my_buildings(Some(BuildingKind::House))
                .iter()
                .filter(|b| !b.complete())
                .count()
                < 2
        {
            if !economy.can_afford(rules::building_cost(BuildingKind::House)) {
                return;
            }
            if self.place(world, BuildingKind::House, home, 14, orders) {
                return;
            }
        }
        let villagers = world.my_units(Some(UnitKind::Villager)).len();
        let mut wants = vec![
            (BuildingKind::LumberCamp, if minute >= 5 { 2 } else { 1 }),
            (BuildingKind::Mill, 1),
            (BuildingKind::Farm, (3 + villagers / 3).min(40)),
            (BuildingKind::Barracks, 1),
            (BuildingKind::MiningCamp, 1),
        ];
        if age >= 1 {
            wants.push((BuildingKind::ArcheryRange, 1));
            wants.push((BuildingKind::Blacksmith, 1));
            wants.push((BuildingKind::Mill, 2));
        }
        if age >= 2 {
            wants.push((BuildingKind::University, 1));
            wants.push((BuildingKind::Monastery, 1));
            wants.push((BuildingKind::Stable, 1));
            wants.push((BuildingKind::Castle, 1));
            wants.push((BuildingKind::Barracks, 2));
            wants.push((BuildingKind::ArcheryRange, 2));
        }
        if age >= 3 {
            wants.push((BuildingKind::SiegeWorkshop, 1));
            wants.push((BuildingKind::Stable, 2));
            wants.push((BuildingKind::Barracks, 3));
            wants.push((BuildingKind::ArcheryRange, 3));
        }
        for (kind, desired) in wants {
            if !rules::building_buildable(kind) || rank(rules::building_required_age(kind)) > age {
                continue;
            }
            if let Some(required) = rules::building_requires(kind)
                && world.my_complete_buildings(Some(required)).is_empty()
            {
                continue;
            }
            if world.my_buildings(Some(kind)).len() >= desired {
                continue;
            }
            if !economy.can_afford(rules::building_cost(kind)) {
                return;
            }
            let anchor = match kind {
                BuildingKind::LumberCamp => nearest_tile(world, &[ResourceKind::Wood], home),
                BuildingKind::MiningCamp => {
                    nearest_tile(world, &[ResourceKind::Stone, ResourceKind::Gold], home)
                }
                // Farms are tiled round a completed Mill, as the Steward expects them.
                BuildingKind::Farm => world
                    .my_complete_buildings(Some(BuildingKind::Mill))
                    .into_iter()
                    .min_by_key(|mill| distance_squared(mill.center(), home))
                    .map(|mill| mill.center()),
                _ => Some(home),
            };
            let Some(anchor) = anchor else {
                continue;
            };
            if self.place(world, kind, anchor, 16, orders) {
                return;
            }
        }
    }

    /// Sends the nearest Villager to a free site for `kind` near `near`.
    fn place(
        &mut self,
        world: &World,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
        orders: &mut Orders,
    ) -> bool {
        let Some(builder) = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .min_by_key(|unit| distance_squared(unit.tile(), near))
        else {
            return false;
        };
        let Some(site) = world.find_build_site(kind, near, radius, 1, &self.refused_sites) else {
            return false;
        };
        let sequence = orders.send(Order::Build {
            builders: vec![builder.id()],
            kind,
            origin: site,
        });
        self.sites_asked.insert(sequence, site);
        true
    }

    /// Starts the first ready technology whose research building is idle. An age is paid in
    /// full; any other technology must leave the next age's price in stock.
    fn research(
        &self,
        world: &World,
        economy: &Economy,
        orders: &mut Orders,
        reserve: Stockpile,
    ) {
        let stock = economy.stockpile();
        for t in &self.techs {
            if !ready(world, economy, t) {
                continue;
            }
            let Some(building) = world
                .my_complete_buildings(Some(t.building))
                .into_iter()
                .find(|b| b.idle())
            else {
                continue;
            };
            let cost = rules::tech_cost(t.tech);
            let keep = if is_age(t.tech) { ZERO } else { reserve };
            if !covers(stock, cost, keep) {
                continue;
            }
            orders.send(Order::Research {
                building: building.id(),
                tech: t.tech,
            });
            return;
        }
    }

    /// Trains the best affordable unit at each idle producer, keeping the next age's price.
    fn train(&self, world: &World, economy: &Economy, orders: &mut Orders, reserve: Stockpile) {
        let soldiers = world
            .my_units(None)
            .iter()
            .filter(|unit| unit.is_military())
            .count();
        let stock = economy.stockpile();
        // Past the goal, soldiers are still trained while food and gold pile up: an idle stock is
        // worth nothing when the enemy's army arrives.
        let rich = stock.food >= 600 && stock.gold >= 300;
        if soldiers >= soldier_goal(economy.age()) && !rich {
            return;
        }
        let researched: Vec<Tech> = economy.researched().collect();
        let mut budget = minus(stock, reserve);
        for (kind, prefs) in PRODUCERS {
            let options = rules::training_options(kind, economy.age(), &researched);
            if options.is_empty() {
                continue;
            }
            for building in world.my_complete_buildings(Some(kind)) {
                if building.state.production_queue.len() >= 3 {
                    continue;
                }
                let choice = prefs
                    .iter()
                    .copied()
                    .find(|u| options.contains(u) && covers(budget, rules::unit_cost(*u), ZERO))
                    .or_else(|| {
                        options.iter().copied().find(|u| {
                            *u != UnitKind::Scout
                                && rules::unit_profile(*u).armed
                                && covers(budget, rules::unit_cost(*u), ZERO)
                        })
                    });
                let Some(unit) = choice else {
                    continue;
                };
                budget = take(budget, rules::unit_cost(unit));
                orders.send(Order::Train {
                    building: building.id(),
                    kind: unit,
                });
            }
        }
    }

    /// The army. It answers raids near home, and otherwise waits until it is large enough,
    /// then marches on the nearest known enemy building and keeps going until it is small again.
    fn army(&mut self, world: &World, age: Age, home: TileCoord, orders: &mut Orders) {
        let tick = world.tick();
        let hz = u64::from(world.tick_hz());
        let minute = world.seconds() / 60;
        let army: Vec<EntityId> = world
            .my_units(None)
            .into_iter()
            .filter(|unit| unit.is_military())
            .map(|unit| unit.id())
            .collect();
        if army.is_empty() {
            self.launched = false;
            return;
        }
        let raider = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.is_military() && distance_squared(u.tile(), home) <= 26 * 26)
            .min_by_key(|u| distance_squared(u.tile(), home));
        if let Some(raider) = raider {
            if tick >= self.next_move_tick {
                self.next_move_tick = tick + 5 * hz;
                self.launched = false;
                orders.send(Order::FormationMove {
                    units: army,
                    formation: Formation::Line,
                    to: raider.tile(),
                    queued: false,
                    attack_move: true,
                });
            }
            return;
        }
        if self.launched {
            if army.len() < 8 {
                self.launched = false;
                self.next_attack_tick = tick + 60 * hz;
                orders.send(Order::FormationMove {
                    units: army,
                    formation: Formation::Line,
                    to: home,
                    queued: false,
                    attack_move: false,
                });
                return;
            }
            if tick >= self.next_move_tick {
                self.next_move_tick = tick + 20 * hz;
                let target = self.target(world, home);
                orders.send(Order::FormationMove {
                    units: army,
                    formation: Formation::Line,
                    to: target,
                    queued: false,
                    attack_move: true,
                });
            }
            return;
        }
        if army.len() >= attack_need(age, minute) && tick >= self.next_attack_tick {
            self.launched = true;
            self.next_move_tick = tick + 20 * hz;
            let target = self.target(world, home);
            orders.send(Order::FormationMove {
                units: army,
                formation: Formation::Line,
                to: target,
                queued: false,
                attack_move: true,
            });
        }
    }

    /// Where the army goes: the known enemy building nearest home, else a visible enemy, else
    /// the next point of an exploration round.
    fn target(&mut self, world: &World, home: TileCoord) -> TileCoord {
        if let Some(building) = world
            .known_enemy_buildings()
            .into_iter()
            .min_by_key(|b| distance_squared(b.center(), home))
        {
            return building.center();
        }
        if let Some(unit) = world
            .visible_enemies()
            .into_iter()
            .min_by_key(|u| distance_squared(u.tile(), home))
        {
            return unit.tile();
        }
        let (w, h) = world.map_size();
        let points = [
            (w / 5, h / 5),
            (4 * w / 5, h / 5),
            (4 * w / 5, 4 * h / 5),
            (w / 5, 4 * h / 5),
            (w / 2, h / 2),
        ];
        let (x, y) = points[self.explore % points.len()];
        self.explore += 1;
        TileCoord::new(x, y)
    }
}

fn is_age(tech: Tech) -> bool {
    matches!(tech, Tech::FeudalAge | Tech::CastleAge | Tech::ImperialAge)
}

fn rank(age: Age) -> u8 {
    match age {
        Age::Dark => 0,
        Age::Feudal => 1,
        Age::Castle => 2,
        Age::Imperial => 3,
    }
}

/// Whether a technology may be started now, ignoring its price and whether the research
/// building is idle.
fn ready(world: &World, economy: &Economy, t: &rules::Technology) -> bool {
    if economy.has_researched(t.tech) {
        return false;
    }
    if t.prerequisite.is_some_and(|p| !economy.has_researched(p)) {
        return false;
    }
    if rank(t.age) > rank(economy.age()) {
        return false;
    }
    if t.building_count > 0 {
        let done = t
            .building_kinds
            .iter()
            .filter(|kind| !world.my_complete_buildings(Some(**kind)).is_empty())
            .count();
        if done < t.building_count {
            return false;
        }
    }
    true
}

/// Research order: ages, then economy, then the military buildings, then the rest. Buildings that
/// only serve the economy or monks (or ships) are left out.
fn prioritised_techs() -> Vec<rules::Technology> {
    let mut techs: Vec<rules::Technology> = rules::technologies()
        .into_iter()
        .filter(|t| {
            !matches!(
                t.building,
                BuildingKind::Monastery
                    | BuildingKind::Dock
                    | BuildingKind::Market
                    | BuildingKind::Wonder
                    | BuildingKind::FishTrap
            )
        })
        .collect();
    techs.sort_by_key(group);
    techs
}

fn group(t: &rules::Technology) -> u8 {
    if is_age(t.tech) {
        0
    } else if t.economic {
        1
    } else {
        match t.building {
            BuildingKind::Blacksmith
            | BuildingKind::Barracks
            | BuildingKind::ArcheryRange
            | BuildingKind::Stable
            | BuildingKind::SiegeWorkshop
            | BuildingKind::Castle => 2,
            BuildingKind::University => 3,
            _ => 4,
        }
    }
}

/// Soldiers held at home before the attack: a small guard in the early ages, no limit at the end.
fn soldier_goal(age: Age) -> usize {
    match age {
        Age::Dark => 8,
        Age::Feudal => 14,
        Age::Castle => 30,
        Age::Imperial => 10_000,
    }
}

/// Soldiers that must stand together before the army marches.
fn attack_need(age: Age, minute: u64) -> usize {
    let need = match age {
        Age::Imperial => 25,
        Age::Castle => 45,
        _ => 60,
    };
    if minute >= 60 { need.min(30) } else { need }
}

/// The resource tile nearest `home` among `kinds`.
fn nearest_tile(world: &World, kinds: &[ResourceKind], home: TileCoord) -> Option<TileCoord> {
    kinds
        .iter()
        .filter_map(|kind| world.nearest_resource(*kind, home))
        .min_by_key(|node| distance_squared(node.tile, home))
        .map(|node| node.tile)
}

fn covers(stock: Stockpile, cost: Stockpile, keep: Stockpile) -> bool {
    stock.food >= cost.food + keep.food
        && stock.wood >= cost.wood + keep.wood
        && stock.gold >= cost.gold + keep.gold
        && stock.stone >= cost.stone + keep.stone
}

fn take(stock: Stockpile, cost: Stockpile) -> Stockpile {
    Stockpile {
        food: stock.food.saturating_sub(cost.food),
        wood: stock.wood.saturating_sub(cost.wood),
        gold: stock.gold.saturating_sub(cost.gold),
        stone: stock.stone.saturating_sub(cost.stone),
    }
}

fn minus(stock: Stockpile, reserve: Stockpile) -> Stockpile {
    take(stock, reserve)
}
