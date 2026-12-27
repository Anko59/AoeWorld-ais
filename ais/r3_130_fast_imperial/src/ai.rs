//! Fast Imperial. A steady economy goes to Feudal, Castle and Imperial as soon as its buildings
//! allow, and saves for each age before it buys anything else. The army stays at home. When raiders
//! come near, the Town Center rings its bell so the Villagers shelter, and the soldiers meet them.
//! The army marches out only when it is large (and has rams in the Castle Age), and it comes home
//! when it has lost most of its strength.

use aoe_sdk::{
    Age, Building, BuildingKind, CommandResult, EntityId, Event, Formation, Order, ResourceKind,
    ResourceNode, Stockpile, Tech, TileCoord, TileRect, Unit, UnitKind, UnitTask, World,
    distance_squared,
    program::{Orders, Player},
    rules,
};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const RESOURCES: [ResourceKind; 4] = [
    ResourceKind::Food,
    ResourceKind::Wood,
    ResourceKind::Gold,
    ResourceKind::Stone,
];

const MILITARY: [BuildingKind; 4] = [
    BuildingKind::Barracks,
    BuildingKind::ArcheryRange,
    BuildingKind::Stable,
    BuildingKind::SiegeWorkshop,
];

const RAMS: [UnitKind; 3] = [
    UnitKind::SiegeRam,
    UnitKind::CappedRam,
    UnitKind::BatteringRam,
];

/// Economy and military techs in the order they are bought when affordable.
const TECHS: &[Tech] = &[
    Tech::Loom,
    Tech::DoubleBitAxe,
    Tech::HorseCollar,
    Tech::GoldMining,
    Tech::StoneMining,
    Tech::Wheelbarrow,
    Tech::Forging,
    Tech::Fletching,
    Tech::ScaleMailArmor,
    Tech::IronCasting,
    Tech::ChainMailArmor,
    Tech::BodkinArrow,
    Tech::BowSaw,
    Tech::HeavyPlow,
    Tech::CropRotation,
    Tech::TwoManSaw,
    Tech::GoldShaftMining,
    Tech::Masonry,
    Tech::ScaleBardingArmor,
    Tech::PaddedArcherArmor,
    Tech::BlastFurnace,
    Tech::PlateMailArmor,
    Tech::Bracer,
    Tech::TwoHandedSwordsman,
    Tech::Halberdier,
    Tech::Arbalester,
    Tech::Champion,
    Tech::Cavalier,
    Tech::StoneShaftMining,
];

fn slot(kind: ResourceKind) -> usize {
    match kind {
        ResourceKind::Food => 0,
        ResourceKind::Wood => 1,
        ResourceKind::Gold => 2,
        ResourceKind::Stone => 3,
    }
}

/// What share of the Villagers gathers food, wood, gold and stone in each age.
fn shares(age: Age) -> [f32; 4] {
    match age {
        Age::Dark => [0.50, 0.50, 0.0, 0.0],
        Age::Feudal => [0.50, 0.30, 0.12, 0.08],
        Age::Castle => [0.42, 0.25, 0.20, 0.13],
        Age::Imperial => [0.40, 0.22, 0.28, 0.10],
    }
}

/// Villagers the Town Center keeps training. The rivals of the first game had 2 to 4 times as many by minute 45.
fn villager_target(age: Age) -> usize {
    match age {
        Age::Dark => 30,
        Age::Feudal => 60,
        Age::Castle => 85,
        Age::Imperial => 100,
    }
}

fn soldier_target(age: Age) -> usize {
    match age {
        Age::Dark => 6,
        Age::Feudal => 14,
        Age::Castle => 30,
        Age::Imperial => 45,
    }
}

/// The age tech that moves the town on, if any.
fn age_tech(age: Age) -> Option<Tech> {
    match age {
        Age::Dark => Some(Tech::FeudalAge),
        Age::Feudal => Some(Tech::CastleAge),
        Age::Castle => Some(Tech::ImperialAge),
        Age::Imperial => None,
    }
}

/// Whether the stock holds at least half of every part of `cost`.
fn covers_half(stock: Stockpile, cost: Stockpile) -> bool {
    stock.food * 2 >= cost.food
        && stock.wood * 2 >= cost.wood
        && stock.gold * 2 >= cost.gold
        && stock.stone * 2 >= cost.stone
}

/// Units a military building trains, best first.
fn preferences(building: BuildingKind) -> &'static [UnitKind] {
    match building {
        BuildingKind::Barracks => &[
            UnitKind::Champion,
            UnitKind::TwoHandedSwordsman,
            UnitKind::Halberdier,
            UnitKind::Pikeman,
            UnitKind::Spearman,
            UnitKind::Militia,
        ],
        BuildingKind::ArcheryRange => &[
            UnitKind::Arbalester,
            UnitKind::Crossbowman,
            UnitKind::EliteSkirmisher,
            UnitKind::Skirmisher,
            UnitKind::Archer,
        ],
        BuildingKind::Stable => &[
            UnitKind::Paladin,
            UnitKind::Cavalier,
            UnitKind::Knight,
            UnitKind::LightCavalry,
        ],
        BuildingKind::SiegeWorkshop => &[
            UnitKind::SiegeRam,
            UnitKind::CappedRam,
            UnitKind::Onager,
            UnitKind::Mangonel,
        ],
        _ => &[],
    }
}

/// What the realm holds in stock, and what it has set aside for an age or a building it waits for.
#[derive(Clone, Copy)]
struct Purse {
    stock: Stockpile,
    held: Stockpile,
}

impl Purse {
    fn can(&self, cost: Stockpile) -> bool {
        self.stock.food.saturating_sub(self.held.food) >= cost.food
            && self.stock.wood.saturating_sub(self.held.wood) >= cost.wood
            && self.stock.gold.saturating_sub(self.held.gold) >= cost.gold
            && self.stock.stone.saturating_sub(self.held.stone) >= cost.stone
    }

    fn pay(&mut self, cost: Stockpile) {
        self.stock.food = self.stock.food.saturating_sub(cost.food);
        self.stock.wood = self.stock.wood.saturating_sub(cost.wood);
        self.stock.gold = self.stock.gold.saturating_sub(cost.gold);
        self.stock.stone = self.stock.stone.saturating_sub(cost.stone);
    }

    fn hold(&mut self, cost: Stockpile) {
        self.held.food = self.held.food.saturating_add(cost.food);
        self.held.wood = self.held.wood.saturating_add(cost.wood);
        self.held.gold = self.held.gold.saturating_add(cost.gold);
        self.held.stone = self.held.stone.saturating_add(cost.stone);
    }
}

enum Placed {
    Sent,
    /// Not enough stock: a blocking building may be saved for.
    Short,
    /// Not now: wrong age, a site missing, a builder missing, or a refusal recently.
    Wait,
}

#[derive(Default)]
struct War {
    attacking: bool,
    launch: usize,
    ordered_at: u64,
    retreat_until: u64,
    explore_i: usize,
    explore_at: u64,
}

/// What the AI remembers between decisions.
#[derive(Default)]
pub struct Ai {
    refused_sites: Vec<TileCoord>,
    refused_at: u64,
    sites_asked: BTreeMap<u64, (BuildingKind, TileCoord)>,
    kind_block: BTreeMap<BuildingKind, u64>,
    /// Villagers already given a building job in this decision.
    busy: BTreeSet<EntityId>,
    gather_asked: BTreeMap<u64, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    farm_asked: BTreeMap<u64, EntityId>,
    /// Farm -> (Villager working it, tick he was sent).
    farm_of: BTreeMap<EntityId, (EntityId, u64)>,
    farm_block: BTreeMap<EntityId, u64>,
    train_asked: BTreeMap<u64, EntityId>,
    train_block: BTreeMap<EntityId, u64>,
    tech_asked: BTreeMap<u64, Tech>,
    tech_block: BTreeMap<Tech, u64>,
    war: War,
    bell: bool,
    last_threat: u64,
    defending: bool,
    defend_at: u64,
    last_age: Option<Age>,
    next_report: u64,
    options_logged: bool,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let tick = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        self.learn(events, tick, hz);
        self.busy.clear();
        let (Some(eco), Some(town)) = (world.economy(), world.town_center()) else {
            return;
        };
        let age = eco.age();
        let home = town.center();
        let town_id = town.id();
        let mut purse = Purse {
            stock: eco.stockpile(),
            held: Stockpile::default(),
        };
        let researched: Vec<Tech> = eco.researched().collect();
        let mine = world.my_buildings(None);
        let units = world.my_units(None);
        let villagers: Vec<Unit> = units
            .iter()
            .copied()
            .filter(|u| u.kind() == UnitKind::Villager)
            .collect();
        let vcount = villagers.len();
        let soldiers: Vec<EntityId> = units
            .iter()
            .filter(|u| u.is_military())
            .map(|u| u.id())
            .collect();
        let rams = units.iter().filter(|u| RAMS.contains(&u.kind())).count();
        let free_pop = eco.free_population();

        if self.last_age != Some(age) {
            self.last_age = Some(age);
            eprintln!(
                "fast imperial: {:?} at {} s with {} Villagers and {} soldiers",
                age,
                world.seconds(),
                vcount,
                soldiers.len()
            );
        }
        if tick >= self.next_report {
            self.next_report = tick + 300 * hz;
            eprintln!(
                "fast imperial: {} s, {:?}, {} Villagers, {} soldiers, {} rams, stock {} food {} wood {} gold {} stone",
                world.seconds(),
                age,
                vcount,
                soldiers.len(),
                rams,
                purse.stock.food,
                purse.stock.wood,
                purse.stock.gold,
                purse.stock.stone
            );
        }

        // Scouts find the enemy by themselves.
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }

        let done = |kind: BuildingKind| {
            mine.iter()
                .filter(|b| b.kind() == kind && b.complete())
                .count()
        };
        let total = |kind: BuildingKind| mine.iter().filter(|b| b.kind() == kind).count();
        let kinds_done = |list: &[BuildingKind]| list.iter().filter(|k| done(**k) > 0).count();

        // Villagers per resource, from the authoritative jobs.
        let mut have = [0usize; 4];
        for unit in &villagers {
            if unit.state.task == UnitTask::Farming {
                have[0] += 1;
            } else if let Some(kind) = unit.state.gathering {
                have[slot(kind)] += 1;
            }
        }

        // 1. The next age. Its price is saved for first, and the Town Center is kept free for it.
        let mut holding = false;
        let mut stop_villagers = false;
        if let Some(tech) = age_tech(age) {
            let ready = match age {
                Age::Dark => vcount >= 16,
                Age::Feudal => {
                    vcount >= 28
                        && kinds_done(&[
                            BuildingKind::ArcheryRange,
                            BuildingKind::Stable,
                            BuildingKind::Blacksmith,
                            BuildingKind::Market,
                        ]) >= 2
                }
                Age::Castle => {
                    vcount >= 36
                        && kinds_done(&[
                            BuildingKind::Castle,
                            BuildingKind::University,
                            BuildingKind::Monastery,
                            BuildingKind::SiegeWorkshop,
                        ]) >= 2
                }
                Age::Imperial => false,
            };
            if ready && !self.tech_blocked(tech, tick) {
                let cost = rules::tech_cost(tech);
                // Saving starts only once half the price is in stock; before that, spending goes on.
                let close = covers_half(purse.stock, cost);
                if close {
                    stop_villagers = true;
                }
                if close && town.state.production_queue.is_empty() {
                    if purse.can(cost) {
                        let seq = orders.send(Order::Research {
                            building: town_id,
                            tech,
                        });
                        self.tech_asked.insert(seq, tech);
                        purse.pay(cost);
                    } else {
                        purse.hold(cost);
                        holding = true;
                    }
                }
            }
        }

        // 2. Buildings, in the order the town needs them. A blocking one that is short of stock
        //    is saved for, so the cheaper ones behind it wait.
        let near_wood = world
            .nearest_resource(ResourceKind::Wood, home)
            .map_or(home, |node| node.tile);
        let mill = mine
            .iter()
            .find(|b| b.kind() == BuildingKind::Mill && b.complete())
            .map(|b| b.center());
        let food_share = shares(age)[0];
        let wood_have = have[1];

        // Blocking buildings come first, so the cheap ones behind them cannot eat the stock they wait for.
        if total(BuildingKind::LumberCamp) == 0 && wood_have >= 2 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::LumberCamp, near_wood, 8, 1, tick, true, &mut holding);
        }
        if vcount >= 8 && total(BuildingKind::Barracks) == 0 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::Barracks, home, 12, 1, tick, true, &mut holding);
        }
        if vcount >= 8 && total(BuildingKind::Mill) == 0 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::Mill, home, 10, 1, tick, true, &mut holding);
        }
        if free_pop < 4 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::House, home, 12, 0, tick, false, &mut holding);
        }
        if let Some(mill) = mill {
            let farms_wanted = ((food_share * vcount as f32 * 0.6) as usize).max(2);
            if total(BuildingKind::Farm) < farms_wanted {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Farm, mill, 10, 0, tick, false, &mut holding);
            }
        }
        if free_pop < 9 && vcount >= 12 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::House, home, 12, 0, tick, false, &mut holding);
        }
        if vcount >= 14 && total(BuildingKind::LumberCamp) < 2 && wood_have >= 8 {
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::LumberCamp, near_wood, 8, 1, tick, false, &mut holding);
        }
        if vcount >= 14 && total(BuildingKind::MiningCamp) == 0 && have[2] + have[3] >= 2 {
            let near = world
                .nearest_resource(ResourceKind::Gold, home)
                .or_else(|| world.nearest_resource(ResourceKind::Stone, home))
                .map_or(home, |node| node.tile);
            self.build(world, orders, &mut purse, &mine, age, BuildingKind::MiningCamp, near, 8, 1, tick, false, &mut holding);
        }
        if age >= Age::Feudal && vcount >= 18 {
            if total(BuildingKind::ArcheryRange) == 0 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::ArcheryRange, home, 12, 1, tick, true, &mut holding);
            }
            if total(BuildingKind::Blacksmith) == 0 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Blacksmith, home, 12, 1, tick, true, &mut holding);
            }
            if vcount >= 20 && total(BuildingKind::WatchTower) < 2 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::WatchTower, home, 7, 0, tick, false, &mut holding);
            }
        }
        // Stock that sits unspent is lost strength: when the stores are rich, more production goes up.
        let rich = purse.stock.food + purse.stock.wood + purse.stock.gold > 1200;
        if rich && vcount >= 25 {
            if total(BuildingKind::Barracks) < 3 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Barracks, home, 14, 1, tick, false, &mut holding);
            }
            if age >= Age::Feudal && total(BuildingKind::ArcheryRange) < 2 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::ArcheryRange, home, 14, 1, tick, false, &mut holding);
            }
            if age >= Age::Castle && total(BuildingKind::Stable) < 2 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Stable, home, 14, 1, tick, false, &mut holding);
            }
        }
        if age >= Age::Castle {
            if kinds_done(&[
                BuildingKind::Castle,
                BuildingKind::University,
                BuildingKind::Monastery,
                BuildingKind::SiegeWorkshop,
            ]) < 2
            {
                for kind in [
                    BuildingKind::Monastery,
                    BuildingKind::SiegeWorkshop,
                    BuildingKind::University,
                ] {
                    if total(kind) == 0
                        && self.build(world, orders, &mut purse, &mine, age, kind, home, 12, 1, tick, true, &mut holding)
                    {
                        break;
                    }
                }
            }
            if vcount >= 30 && total(BuildingKind::Castle) == 0 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Castle, home, 10, 1, tick, true, &mut holding);
            }
            if vcount >= 35 && total(BuildingKind::Stable) == 0 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Stable, home, 12, 1, tick, false, &mut holding);
            }
            if vcount >= 45 && total(BuildingKind::Barracks) < 2 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::Barracks, home, 14, 1, tick, false, &mut holding);
            }
            if vcount >= 55 && total(BuildingKind::ArcheryRange) < 2 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::ArcheryRange, home, 14, 1, tick, false, &mut holding);
            }
            if vcount >= 40 && total(BuildingKind::WatchTower) < 4 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::WatchTower, home, 8, 0, tick, false, &mut holding);
            }
            if vcount >= 40 && total(BuildingKind::SiegeWorkshop) == 0 {
                self.build(world, orders, &mut purse, &mine, age, BuildingKind::SiegeWorkshop, home, 12, 1, tick, false, &mut holding);
            }
        }

        // 3. Villagers from the Town Center, while the age is not waiting for it.
        let vtarget = villager_target(age) + if purse.stock.food > 900 { 10 } else { 0 };
        let vcost = rules::unit_cost(UnitKind::Villager);
        if !stop_villagers
            && town.state.production_queue.len() < 2
            && vcount < vtarget
            && free_pop >= 1
            && purse.can(vcost)
            && !self.train_blocked(town_id, tick)
        {
            let seq = orders.send(Order::Train {
                building: town_id,
                kind: UnitKind::Villager,
            });
            self.train_asked.insert(seq, town_id);
            purse.pay(vcost);
        }

        // 4. Research, two a decision at most, only when nothing is being saved for.
        if !holding {
            let mut started = 0;
            let mut used: BTreeSet<EntityId> = BTreeSet::new();
            for &tech in TECHS {
                if started >= 2 {
                    break;
                }
                if researched.contains(&tech) || self.tech_blocked(tech, tick) {
                    continue;
                }
                let Some(row) = rules::technology(tech) else {
                    continue;
                };
                if row.age > age || row.prerequisite.is_some_and(|p| !eco.has_researched(p)) {
                    continue;
                }
                let Some(building) = mine.iter().find(|b| {
                    b.kind() == row.building
                        && b.complete()
                        && b.state.production_queue.is_empty()
                        && !used.contains(&b.id())
                }) else {
                    continue;
                };
                let cost = rules::tech_cost(tech);
                if !purse.can(cost) {
                    continue;
                }
                let seq = orders.send(Order::Research {
                    building: building.id(),
                    tech,
                });
                self.tech_asked.insert(seq, tech);
                used.insert(building.id());
                purse.pay(cost);
                started += 1;
            }
        }

        // 5. Soldiers, from every military building with room in its queue.
        let want_army = soldiers.len() < soldier_target(age)
            || purse.stock.food + purse.stock.wood + purse.stock.gold > 1500;
        if want_army {
            for building in mine.iter().filter(|b| {
                b.complete() && MILITARY.contains(&b.kind()) && b.state.production_queue.len() < 2
            }) {
                if self.train_blocked(building.id(), tick) {
                    continue;
                }
                let options = rules::training_options(building.kind(), age, &researched);
                if !self.options_logged && soldiers.is_empty() {
                    self.options_logged = true;
                    eprintln!(
                        "fast imperial: {:?} offers {:?} at {} s",
                        building.kind(),
                        options,
                        world.seconds()
                    );
                }
                let allowed = |kind: UnitKind| {
                    purse.can(rules::unit_cost(kind))
                        && (!RAMS.contains(&kind) || (soldiers.len() >= 25 && rams < 6))
                };
                let pick = preferences(building.kind())
                    .iter()
                    .copied()
                    .find(|&kind| options.contains(&kind) && allowed(kind))
                    .or_else(|| {
                        options.iter().copied().find(|&kind| {
                            kind != UnitKind::Villager
                                && rules::unit_profile(kind).armed
                                && allowed(kind)
                        })
                    });
                let Some(kind) = pick else {
                    continue;
                };
                let seq = orders.send(Order::Train {
                    building: building.id(),
                    kind,
                });
                self.train_asked.insert(seq, building.id());
                purse.pay(rules::unit_cost(kind));
            }
        }

        // 6. Idle Villagers go where the shares say the town is short, food by farm when no berries are left.
        let shares = shares(age);
        let total_v = vcount.max(1) as f32;
        let task_of: BTreeMap<EntityId, UnitTask> =
            villagers.iter().map(|u| (u.id(), u.state.task)).collect();
        let mut sent = 0;
        for unit in villagers.iter().filter(|u| u.idle() && !self.busy.contains(&u.id())) {
            if sent >= 16 {
                break;
            }
            let deficits: [f32; 4] = std::array::from_fn(|k| shares[k] * total_v - have[k] as f32);
            let mut order = [0usize, 1, 2, 3];
            order.sort_by(|&a, &b| deficits[b].partial_cmp(&deficits[a]).unwrap_or(Ordering::Equal));
            for k in order {
                if shares[k] <= 0.0 {
                    continue;
                }
                let kind = RESOURCES[k];
                if let Some(node) = self.node(world, kind, unit.tile(), tick) {
                    let seq = orders.send(Order::Gather {
                        unit: unit.id(),
                        resource: node.id,
                    });
                    self.gather_asked.insert(seq, node.id);
                    have[k] += 1;
                    sent += 1;
                    break;
                }
                if kind == ResourceKind::Food
                    && let Some(farm) = self.free_farm(&mine, unit.tile(), &task_of, tick, hz)
                {
                    let seq = orders.send(Order::Farm {
                        unit: unit.id(),
                        farm,
                    });
                    self.farm_asked.insert(seq, farm);
                    self.farm_of.insert(farm, (unit.id(), tick));
                    have[0] += 1;
                    sent += 1;
                    break;
                }
            }
        }

        // 7. Defence: ring the bell when raiders come near, and meet them with the soldiers.
        let threats: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.is_military() && distance_squared(u.tile(), home) <= 900)
            .collect();
        if !threats.is_empty() {
            self.last_threat = tick;
        }
        if threats.len() >= 4 && !self.bell {
            self.bell = true;
            orders.send(Order::TownBell { building: town_id });
        }
        if self.bell && tick >= self.last_threat + 20 * hz {
            self.bell = false;
            orders.send(Order::BackToWork { building: town_id });
        }
        if let Some(nearest) = threats.iter().min_by_key(|u| distance_squared(u.tile(), home)) {
            if !self.war.attacking && tick >= self.defend_at && !soldiers.is_empty() {
                self.defend_at = tick + 5 * hz;
                self.defending = true;
                orders.send(Order::FormationMove {
                    units: soldiers.clone(),
                    formation: Formation::Line,
                    to: nearest.tile(),
                    queued: false,
                    attack_move: true,
                });
            }
        } else if self.defending && !self.war.attacking {
            self.defending = false;
            if !soldiers.is_empty() {
                orders.send(Order::FormationMove {
                    units: soldiers.clone(),
                    formation: Formation::Line,
                    to: home,
                    queued: false,
                    attack_move: false,
                });
            }
        }

        // 8. War: launch when the army is large, retreat when it has lost most of itself.
        self.war_step(world, orders, &soldiers, rams, age, home, tick, hz);
    }
}

impl Ai {
    /// Every order gets a verdict. Remember what was refused, so it is not asked for again at once.
    fn learn(&mut self, events: &[Event], tick: u64, hz: u64) {
        if self.refused_sites.len() > 400 || tick >= self.refused_at + 120 * hz {
            self.refused_sites.clear();
            self.refused_at = tick;
        }
        for event in events {
            let Event::OrderResult { sequence, result } = event else {
                continue;
            };
            let ok = *result == CommandResult::Accepted;
            if let Some((kind, site)) = self.sites_asked.remove(sequence)
                && !ok
            {
                self.refused_sites.push(site);
                self.kind_block.insert(kind, tick + 20 * hz);
            }
            if let Some(node) = self.gather_asked.remove(sequence)
                && !ok
            {
                self.bad_nodes.insert(node, tick + 60 * hz);
            }
            if let Some(farm) = self.farm_asked.remove(sequence)
                && !ok
            {
                self.farm_of.remove(&farm);
                self.farm_block.insert(farm, tick + 30 * hz);
            }
            if let Some(building) = self.train_asked.remove(sequence)
                && !ok
            {
                self.train_block.insert(building, tick + 5 * hz);
            }
            if let Some(tech) = self.tech_asked.remove(sequence)
                && !ok
            {
                self.tech_block.insert(tech, tick + 10 * hz);
            }
        }
    }

    fn tech_blocked(&self, tech: Tech, tick: u64) -> bool {
        self.tech_block.get(&tech).is_some_and(|&until| until > tick)
    }

    fn train_blocked(&self, id: EntityId, tick: u64) -> bool {
        self.train_block.get(&id).is_some_and(|&until| until > tick)
    }

    fn node_bad(&self, id: u64, tick: u64) -> bool {
        self.bad_nodes.get(&id).is_some_and(|&until| until > tick)
    }

    /// The nearest node of `kind` a Villager can work, looking first within 14 tiles.
    fn node(&self, world: &World, kind: ResourceKind, from: TileCoord, tick: u64) -> Option<ResourceNode> {
        let reach = 14;
        let area = TileRect::new(
            TileCoord::new(from.x - reach, from.y - reach),
            TileCoord::new(from.x + reach + 1, from.y + reach + 1),
        );
        world
            .resources_in(Some(kind), area)
            .into_iter()
            .filter(|node| !self.node_bad(node.id, tick))
            .min_by_key(|node| distance_squared(node.tile, from))
            .or_else(|| {
                world
                    .nearest_resource(kind, from)
                    .filter(|node| !self.node_bad(node.id, tick))
            })
    }

    fn farm_taken(&self, farm: EntityId, task_of: &BTreeMap<EntityId, UnitTask>, tick: u64, hz: u64) -> bool {
        match self.farm_of.get(&farm) {
            Some(&(unit, since)) => match task_of.get(&unit) {
                Some(task) => *task == UnitTask::Farming || tick < since + 20 * hz,
                None => false,
            },
            None => false,
        }
    }

    /// A completed farm with no farmer, the nearest to `from`.
    fn free_farm(
        &self,
        mine: &[Building],
        from: TileCoord,
        task_of: &BTreeMap<EntityId, UnitTask>,
        tick: u64,
        hz: u64,
    ) -> Option<EntityId> {
        mine.iter()
            .filter(|b| b.kind() == BuildingKind::Farm && b.complete())
            .filter(|b| b.state.food_remaining != Some(0))
            .filter(|b| !self.farm_block.get(&b.id()).is_some_and(|&until| until > tick))
            .filter(|b| !self.farm_taken(b.id(), task_of, tick, hz))
            .min_by_key(|b| distance_squared(b.center(), from))
            .map(|b| b.id())
    }

    /// Sends one building job if the stock allows. A blocking building that is short of stock is held for.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        world: &World,
        orders: &mut Orders,
        purse: &mut Purse,
        mine: &[Building],
        age: Age,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
        gap: i32,
        tick: u64,
        blocking: bool,
        holding: &mut bool,
    ) -> bool {
        match self.place(world, orders, purse, mine, age, kind, near, radius, gap, tick) {
            Placed::Sent => true,
            Placed::Short => {
                if blocking && !*holding {
                    purse.hold(rules::building_cost(kind));
                    *holding = true;
                }
                false
            }
            Placed::Wait => false,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        world: &World,
        orders: &mut Orders,
        purse: &mut Purse,
        mine: &[Building],
        age: Age,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
        gap: i32,
        tick: u64,
    ) -> Placed {
        if self.kind_block.get(&kind).is_some_and(|&until| until > tick) {
            return Placed::Wait;
        }
        if rules::building_required_age(kind) > age {
            return Placed::Wait;
        }
        if let Some(required) = rules::building_requires(kind)
            && !mine.iter().any(|b| b.kind() == required && b.complete())
        {
            return Placed::Wait;
        }
        if world
            .civilisation()
            .is_some_and(|civ| !civ.building_available(kind))
        {
            return Placed::Wait;
        }
        let pending = mine
            .iter()
            .filter(|b| b.kind() == kind && !b.complete())
            .count();
        let limit = match kind {
            BuildingKind::House | BuildingKind::Farm => 2,
            _ => 1,
        };
        if pending >= limit {
            return Placed::Wait;
        }
        let cost = rules::building_cost(kind);
        if !purse.can(cost) {
            return Placed::Short;
        }
        let builder = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|u| !self.busy.contains(&u.id()))
            .min_by_key(|u| distance_squared(u.tile(), near));
        let Some(builder) = builder else {
            return Placed::Wait;
        };
        let Some(site) = world.find_build_site(kind, near, radius, gap, &self.refused_sites) else {
            return Placed::Wait;
        };
        let seq = orders.send(Order::Build {
            builders: vec![builder.id()],
            kind,
            origin: site,
        });
        self.sites_asked.insert(seq, (kind, site));
        self.busy.insert(builder.id());
        purse.pay(cost);
        Placed::Sent
    }

    #[allow(clippy::too_many_arguments)]
    fn war_step(
        &mut self,
        world: &World,
        orders: &mut Orders,
        soldiers: &[EntityId],
        rams: usize,
        age: Age,
        home: TileCoord,
        tick: u64,
        hz: u64,
    ) {
        let n = soldiers.len();
        if self.war.attacking {
            let spent = n < 10 || (n as f32) < self.war.launch as f32 * 0.35;
            if spent {
                self.war.attacking = false;
                self.war.retreat_until = tick + 90 * hz;
                eprintln!(
                    "fast imperial: {} soldiers come home at {} s",
                    n,
                    world.seconds()
                );
                if !soldiers.is_empty() {
                    orders.send(Order::FormationMove {
                        units: soldiers.to_vec(),
                        formation: Formation::Line,
                        to: home,
                        queued: false,
                        attack_move: false,
                    });
                }
                return;
            }
            if tick >= self.war.ordered_at + 15 * hz {
                self.war.ordered_at = tick;
                let goal = self.goal(world, home, tick, hz);
                orders.send(Order::FormationMove {
                    units: soldiers.to_vec(),
                    formation: Formation::Line,
                    to: goal,
                    queued: false,
                    attack_move: true,
                });
            }
            return;
        }
        let ready = match age {
            Age::Imperial => n >= 45,
            Age::Castle => n >= 60 && rams >= 2,
            _ => n >= 90,
        };
        if ready && tick >= self.war.retreat_until {
            let goal = self.goal(world, home, tick, hz);
            self.war.attacking = true;
            self.war.launch = n;
            self.war.ordered_at = tick;
            eprintln!(
                "fast imperial: {} soldiers march at {} s",
                n,
                world.seconds()
            );
            orders.send(Order::FormationMove {
                units: soldiers.to_vec(),
                formation: Formation::Line,
                to: goal,
                queued: false,
                attack_move: true,
            });
        }
    }

    /// The nearest enemy building the realm has seen, or else the next place on a search round of the map.
    fn goal(&mut self, world: &World, home: TileCoord, tick: u64, hz: u64) -> TileCoord {
        if let Some(building) = world
            .known_enemy_buildings()
            .iter()
            .min_by_key(|b| distance_squared(b.center(), home))
        {
            return building.center();
        }
        let (w, h) = world.map_size();
        let spots = [
            (w / 4, h / 4),
            (3 * w / 4, h / 4),
            (3 * w / 4, 3 * h / 4),
            (w / 4, 3 * h / 4),
            (w / 2, h / 2),
        ];
        if tick >= self.war.explore_at + 60 * hz {
            self.war.explore_at = tick;
            self.war.explore_i += 1;
        }
        let (x, y) = spots[self.war.explore_i % spots.len()];
        TileCoord::new(x, y)
    }
}
