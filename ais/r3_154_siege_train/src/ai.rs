//! Siege train. The town grows to about 40 Villagers and reaches Feudal and Castle Age early:
//! a Barracks and an Archery Range for the line, a Blacksmith and a Siege Workshop for rams.
//! When the army is big enough, it walks with its rams to the enemy building nearest home,
//! takes it, then the next one nearest the army, until no enemy building is known; then it
//! scouts the map. Rams attack one building each; infantry attack-moves with them.
use aoe_sdk::{
    BuildingKind, Event, Formation, Order, ResourceKind, Tech, TileCoord, UnitKind, World,
    distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;

/// Infantry (not rams) needed before the army walks out.
const PUSH_INFANTRY: usize = 16;
/// Below this many infantry the army walks home and stops.
const RETREAT_INFANTRY: usize = 6;

/// Resources in hand during one decision: food, wood, gold, stone.
#[derive(Clone, Copy)]
struct Purse([i64; 4]);

impl Purse {
    fn can(self, price: [i64; 4]) -> bool {
        (0..4).all(|i| self.0[i] >= price[i])
    }

    fn pay(&mut self, price: [i64; 4]) -> bool {
        if !self.can(price) {
            return false;
        }
        for (have, cost) in self.0.iter_mut().zip(price) {
            *have -= cost;
        }
        true
    }
}

fn unit_price(kind: UnitKind) -> [i64; 4] {
    let c = rules::unit_cost(kind);
    [i64::from(c.food), i64::from(c.wood), i64::from(c.gold), i64::from(c.stone)]
}

fn building_price(kind: BuildingKind) -> [i64; 4] {
    let c = rules::building_cost(kind);
    [i64::from(c.food), i64::from(c.wood), i64::from(c.gold), i64::from(c.stone)]
}

fn tech_price(tech: Tech) -> [i64; 4] {
    let c = rules::tech_cost(tech);
    [i64::from(c.food), i64::from(c.wood), i64::from(c.gold), i64::from(c.stone)]
}

fn resource(index: usize) -> ResourceKind {
    match index {
        0 => ResourceKind::Food,
        1 => ResourceKind::Wood,
        2 => ResourceKind::Gold,
        _ => ResourceKind::Stone,
    }
}

/// The affordable unit with the best advantage that `want` accepts.
fn pick(list: &[(UnitKind, f64)], purse: Purse, want: impl Fn(UnitKind) -> bool) -> Option<UnitKind> {
    list.iter()
        .filter(|(kind, _)| want(*kind) && purse.can(unit_price(*kind)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(kind, _)| *kind)
}

/// What the AI remembers between decisions. The world itself is given anew each time.
#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused, never asked for again.
    refused_sites: Vec<TileCoord>,
    /// Orders waiting for a verdict that name a building site.
    sites_asked: BTreeMap<u64, TileCoord>,
    next_age_tick: u64,
    next_push_tick: u64,
    next_explore_tick: u64,
    next_defence_tick: u64,
    explore_index: usize,
    attacking: bool,
    /// Centre of the building the army is walking to, as (x, y).
    push_target: Option<(i32, i32)>,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.learn(events);
        let Some(economy) = world.economy() else {
            return;
        };
        let home = match world.town_center() {
            Some(town) => town.center(),
            None => match world.my_units(None).first() {
                Some(unit) => unit.tile(),
                None => return,
            },
        };
        let now = world.tick();
        let hz = u64::from(world.tick_hz());
        let stock = economy.stockpile();
        let mut purse = Purse([
            i64::from(stock.food),
            i64::from(stock.wood),
            i64::from(stock.gold),
            i64::from(stock.stone),
        ]);
        let age = economy.age();
        let researched: Vec<Tech> = economy.researched().collect();
        let feudal = economy.has_researched(Tech::FeudalAge);
        let castle = economy.has_researched(Tech::CastleAge);
        let imperial = economy.has_researched(Tech::ImperialAge);

        let workers = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| unit.alive())
            .count();
        let army_units: Vec<_> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.alive() && u.is_military() && !rules::unit_profile(u.kind()).siege)
            .collect();
        let siege_units: Vec<_> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.alive() && rules::unit_profile(u.kind()).siege)
            .collect();
        let infantry = army_units.len();
        let rams = siege_units.len();
        let archers = army_units
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).range >= 4)
            .count();
        let melee = infantry.saturating_sub(archers);
        let centres = world.my_complete_buildings(Some(BuildingKind::TownCenter));

        // 1. Ages: the next one as soon as the town is big enough and the price is in hand.
        if now >= self.next_age_tick {
            let next = if !feudal && workers >= 16 {
                Some(Tech::FeudalAge)
            } else if feudal && !castle && workers >= 28 {
                Some(Tech::CastleAge)
            } else if castle && !imperial && workers >= 50 {
                Some(Tech::ImperialAge)
            } else {
                None
            };
            if let Some(tech) = next
                && purse.pay(tech_price(tech))
                && let Some(centre) = centres.first()
            {
                orders.send(Order::Research { building: centre.id(), tech });
                self.next_age_tick = now + 15 * hz;
            }
        }

        // 2. Villagers from every Town Center, two in the queue at a time.
        let worker_goal = if castle { 70 } else { 45 };
        for centre in &centres {
            if workers < worker_goal
                && centre.state.production_queue.len() < 2
                && purse.pay(unit_price(UnitKind::Villager))
            {
                orders.send(Order::Train { building: centre.id(), kind: UnitKind::Villager });
            }
        }

        // 3. Buildings, one per decision, in this order. The first wanted one that cannot be
        //    paid stops the list, so wood is saved for it.
        if world.unfinished_buildings().len() < 3 {
            let food = world.nearest_resource(ResourceKind::Food, home).map(|n| n.tile);
            let wood = world.nearest_resource(ResourceKind::Wood, home).map(|n| n.tile);
            let mine = world
                .nearest_resource(ResourceKind::Gold, home)
                .or_else(|| world.nearest_resource(ResourceKind::Stone, home))
                .map(|n| n.tile);
            let count = |kind: BuildingKind| world.my_buildings(Some(kind)).len();
            let far = |spot: Option<TileCoord>, squared: i64| {
                spot.is_some_and(|tile| distance_squared(tile, home) > squared)
            };
            let berries_near = food.is_some_and(|tile| distance_squared(tile, home) <= 144);
            let plan = [
                (BuildingKind::House, economy.free_population() < 8, home),
                (
                    BuildingKind::LumberCamp,
                    workers >= 6
                        && far(wood, 81)
                        && count(BuildingKind::LumberCamp) < (if workers >= 25 { 2 } else { 1 }),
                    wood.unwrap_or(home),
                ),
                (
                    BuildingKind::Farm,
                    workers >= 6 && !berries_near && count(BuildingKind::Farm) < (workers / 3).clamp(2, 12),
                    home,
                ),
                (BuildingKind::Barracks, workers >= 12 && count(BuildingKind::Barracks) < 1, home),
                (
                    BuildingKind::Mill,
                    workers >= 10 && berries_near && count(BuildingKind::Mill) < 1,
                    food.unwrap_or(home),
                ),
                (
                    BuildingKind::MiningCamp,
                    workers >= 18
                        && far(mine, 36)
                        && count(BuildingKind::MiningCamp) < (if castle { 2 } else { 1 }),
                    mine.unwrap_or(home),
                ),
                (BuildingKind::Blacksmith, feudal && workers >= 25 && count(BuildingKind::Blacksmith) < 1, home),
                (BuildingKind::ArcheryRange, feudal && workers >= 20 && count(BuildingKind::ArcheryRange) < 1, home),
                (BuildingKind::SiegeWorkshop, castle && workers >= 30 && count(BuildingKind::SiegeWorkshop) < 1, home),
                (BuildingKind::Barracks, castle && workers >= 40 && count(BuildingKind::Barracks) < 2, home),
            ];
            for (kind, wanted, near) in plan {
                if !wanted {
                    continue;
                }
                if !purse.can(building_price(kind)) {
                    break;
                }
                if self.build(world, orders, kind, near) {
                    purse.pay(building_price(kind));
                    break;
                }
            }
        }

        // 4. Idle Villagers go where stock is lowest per weight: food and wood always, gold and
        //    stone once the Castle Age is in reach. With no food node left, they farm.
        let mut tally = [
            f64::from(stock.food),
            f64::from(stock.wood),
            f64::from(stock.gold),
            f64::from(stock.stone),
        ];
        let weights = [
            2.0,
            2.0,
            if feudal && workers >= 18 { 1.0 } else { 0.0 },
            if castle { 0.5 } else { 0.0 },
        ];
        for villager in world.idle_units(Some(UnitKind::Villager)) {
            let mut order: Vec<usize> = (0..4).filter(|&i| weights[i] > 0.0).collect();
            order.sort_by(|&a, &b| (tally[a] / weights[a]).total_cmp(&(tally[b] / weights[b])));
            let mut sent = false;
            for index in order {
                if let Some(node) = world.nearest_resource(resource(index), villager.tile()) {
                    orders.send(Order::Gather { unit: villager.id(), resource: node.id });
                    tally[index] += 40.0;
                    sent = true;
                    break;
                }
            }
            if !sent
                && let Some(farm) = world
                    .my_complete_buildings(Some(BuildingKind::Farm))
                    .into_iter()
                    .min_by_key(|f| distance_squared(f.center(), villager.tile()))
            {
                orders.send(Order::Farm { unit: villager.id(), farm: farm.id() });
            }
        }

        // 5. Scouts search for the enemy on their own.
        for scout in world.idle_units(Some(UnitKind::Scout)) {
            orders.send(Order::AutoScout { unit: scout.id(), enabled: true });
        }

        // 6. Training. Infantry first, then archers in step with it, then rams.
        let barracks_list = unit_options(world, BuildingKind::Barracks, age, &researched);
        let range_list = unit_options(world, BuildingKind::ArcheryRange, age, &researched);
        let workshop_list = unit_options(world, BuildingKind::SiegeWorkshop, age, &researched);
        if workers >= 12 {
            let infantry_goal = if castle { 60 } else { 30 };
            for barracks in world.my_complete_buildings(Some(BuildingKind::Barracks)) {
                if infantry < infantry_goal && barracks.state.production_queue.len() < 2 {
                    let choice = pick(&barracks_list, purse, |k: UnitKind| {
                        let p = rules::unit_profile(k);
                        p.armed && !p.siege && p.range <= 1 && !matches!(k, UnitKind::Scout)
                    });
                    if let Some(kind) = choice
                        && purse.pay(unit_price(kind))
                    {
                        orders.send(Order::Train { building: barracks.id(), kind });
                    }
                }
            }
            for range in world.my_complete_buildings(Some(BuildingKind::ArcheryRange)) {
                if archers < melee && range.state.production_queue.len() < 2 {
                    let choice = pick(&range_list, purse, |k: UnitKind| {
                        let p = rules::unit_profile(k);
                        p.armed && !p.siege && p.range >= 4
                    });
                    if let Some(kind) = choice
                        && purse.pay(unit_price(kind))
                    {
                        orders.send(Order::Train { building: range.id(), kind });
                    }
                }
            }
        }
        if castle && infantry >= 10 {
            let rams_short = rams < 3 + infantry / 8;
            for workshop in world.my_complete_buildings(Some(BuildingKind::SiegeWorkshop)) {
                if workshop.state.production_queue.len() < 2 {
                    let choice = pick(&workshop_list, purse, |k: UnitKind| {
                        let p = rules::unit_profile(k);
                        p.siege && (if rams_short { p.range <= 1 } else { imperial })
                    });
                    if let Some(kind) = choice
                        && purse.pay(unit_price(kind))
                    {
                        orders.send(Order::Train { building: workshop.id(), kind });
                    }
                }
            }
        }

        // 7. The army. Defend the town first; attack once the army and its rams are ready.
        let army_ids: Vec<_> = army_units.iter().map(|u| u.id()).collect();
        if self.attacking && infantry < RETREAT_INFANTRY {
            self.attacking = false;
            self.push_target = None;
            if !army_ids.is_empty() {
                orders.send(Order::FormationMove {
                    units: army_ids.clone(),
                    formation: Formation::Line,
                    to: home,
                    queued: false,
                    attack_move: false,
                });
            }
        } else if !self.attacking && infantry >= PUSH_INFANTRY && (rams >= 2 || infantry >= 40) {
            self.attacking = true;
        }

        if !self.attacking {
            let threat = world
                .visible_enemies()
                .iter()
                .filter(|e| e.alive() && e.is_military() && distance_squared(e.tile(), home) <= 18 * 18)
                .map(|e| e.tile())
                .next();
            if let Some(spot) = threat
                && !army_ids.is_empty()
                && now >= self.next_defence_tick
            {
                self.next_defence_tick = now + 3 * hz;
                orders.send(Order::FormationMove {
                    units: army_ids.clone(),
                    formation: Formation::Line,
                    to: spot,
                    queued: false,
                    attack_move: true,
                });
            }
        } else {
            let anchor = army_units.first().map_or(home, |u| u.tile());
            let target = world
                .known_enemy_buildings()
                .into_iter()
                .min_by_key(|b| distance_squared(b.center(), anchor));
            match target {
                Some(building) => {
                    let centre = building.center();
                    let key = (centre.x, centre.y);
                    if self.push_target != Some(key) || now >= self.next_push_tick {
                        self.push_target = Some(key);
                        self.next_push_tick = now + 10 * hz;
                        if !army_ids.is_empty() {
                            orders.send(Order::FormationMove {
                                units: army_ids.clone(),
                                formation: Formation::Line,
                                to: centre,
                                queued: false,
                                attack_move: true,
                            });
                        }
                    }
                    // One building per ram: an idle ram takes the nearest remaining target.
                    for ram in siege_units.iter().filter(|u| u.idle()) {
                        orders.send(Order::Attack { unit: ram.id(), target: building.id() });
                    }
                }
                None => {
                    // No enemy building known: sweep the map from one point to the next.
                    if now >= self.next_explore_tick && !army_ids.is_empty() {
                        let (w, h) = world.map_size();
                        let points = [
                            (w / 5, h / 5),
                            (w * 4 / 5, h / 5),
                            (w * 4 / 5, h * 4 / 5),
                            (w / 5, h * 4 / 5),
                            (w / 2, h / 2),
                        ];
                        let (x, y) = points[self.explore_index % points.len()];
                        self.explore_index += 1;
                        self.next_explore_tick = now + 45 * hz;
                        orders.send(Order::FormationMove {
                            units: army_ids.clone(),
                            formation: Formation::Line,
                            to: TileCoord::new(x, y),
                            queued: false,
                            attack_move: true,
                        });
                    }
                }
            }
        }
    }
}

/// Units a building can train now, with their advantage (higher is better).
fn unit_options(
    world: &World,
    building: BuildingKind,
    age: aoe_sdk::Age,
    researched: &[Tech],
) -> Vec<(UnitKind, f64)> {
    match world.civilisation() {
        Some(civ) => civ
            .training_options(building, age, researched)
            .into_iter()
            .map(|kind| (kind, civ.unit_advantage(kind, age)))
            .collect(),
        None => Vec::new(),
    }
}

impl Ai {
    /// Every order gets a verdict. Remember refused sites, or the same one is asked for forever.
    fn learn(&mut self, events: &[Event]) {
        for event in events {
            if let Event::OrderResult { sequence, result } = event
                && let Some(site) = self.sites_asked.remove(sequence)
                && *result != aoe_sdk::CommandResult::Accepted
            {
                self.refused_sites.push(site);
            }
        }
    }

    /// Asks one Villager, the nearest to `near`, to found a building of `kind` at a free site.
    fn build(&mut self, world: &World, orders: &mut Orders, kind: BuildingKind, near: TileCoord) -> bool {
        let Some(builder) = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|unit| unit.alive())
            .min_by_key(|unit| distance_squared(unit.tile(), near))
        else {
            return false;
        };
        let Some(site) = world.find_build_site(kind, near, 20, 1, &self.refused_sites) else {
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
}
