//! Minimal mind. The Steward is given standing weights once, and he runs the economy from the Town
//! Center: farms, camps, Mills, houses and villager training. Barracks and Archery Ranges train soldiers
//! that rally at home. Every 30 seconds the whole army attack-moves on the nearest enemy building it
//! knows, or on the next point of a search cycle when none is known. Enemies that come near home are
//! met at once. Sheep and deer are hunted by hand in the opening. Feudal and Castle Age are researched
//! when affordable.
use aoe_sdk::{
    Age, AnimalKind, AnimalTask, BuildingKind, EntityId, Event, Formation, Order, RallyTarget,
    ResourceKind, Tech, TileCoord, UnitKind, World, WorldPosition, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Search points, in sixths of the map, cycled through while no enemy building is known.
const SEARCH: [(i32, i32); 9] = [
    (1, 1),
    (3, 1),
    (5, 1),
    (1, 3),
    (3, 3),
    (5, 3),
    (1, 5),
    (3, 5),
    (5, 5),
];

/// What the AI remembers between decisions. The world itself is given anew each time.
#[derive(Default)]
pub struct Ai {
    /// Building sites the server refused, never asked for again.
    refused_sites: Vec<TileCoord>,
    /// Orders waiting for a verdict that name a building site.
    sites_asked: BTreeMap<u64, TileCoord>,
    /// Whether the realm has ever had a Steward; without one the AI runs the economy by hand.
    steward_seen: bool,
    /// The weights last sent to the Steward, and when.
    steward_weights: [u8; 4],
    steward_sent: u64,
    next_garrison: u64,
    next_house: u64,
    next_build: u64,
    next_research: u64,
    next_hunt: u64,
    next_scout: u64,
    next_defence: u64,
    next_wave: u64,
    search_step: usize,
    /// Production buildings whose gather point is already set.
    rallied: BTreeSet<EntityId>,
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
        let home = town.center();
        let tick = world.tick();
        let hz = u64::from(world.tick_hz());
        let secs = world.seconds();
        let stock = economy.stockpile();
        let age = economy.age();
        let villagers = world.my_units(Some(UnitKind::Villager));

        // 1. Standing orders for the Steward: weights food:wood:gold:stone, a villager cap, training on.
        let steward = world.my_units(Some(UnitKind::Steward)).into_iter().next();
        if let Some(steward) = &steward {
            self.steward_seen = true;
            let want: [u8; 4] = if stock.food < 200 {
                [65, 25, 5, 5]
            } else if stock.wood < 150 || world.my_buildings(Some(BuildingKind::Barracks)).is_empty()
            {
                [35, 55, 5, 5]
            } else {
                [45, 35, 15, 5]
            };
            if want != self.steward_weights || tick >= self.steward_sent + 30 * hz {
                self.steward_weights = want;
                self.steward_sent = tick;
                orders.send(Order::StewardSettings {
                    unit: steward.id(),
                    weights: want,
                    cap: 100,
                    training: true,
                });
            }
            // A Steward outside any Town Center manages nothing: shelter him in ours.
            if steward.idle()
                && distance_squared(steward.tile(), home) > 9
                && tick >= self.next_garrison
            {
                self.next_garrison = tick + 30 * hz;
                orders.send(Order::Garrison {
                    unit: steward.id(),
                    building: town.id(),
                });
            }
        }
        // Without a Steward (none ever seen after 40 seconds) the AI does the economy itself.
        let manual = !self.steward_seen && secs >= 40;
        let mut busy: Vec<EntityId> = Vec::new();

        if manual {
            if town.idle()
                && economy.can_afford(rules::unit_cost(UnitKind::Villager))
                && villagers.len() < 100
            {
                orders.send(Order::Train {
                    building: town.id(),
                    kind: UnitKind::Villager,
                });
            }
            if economy.free_population() < 4 && tick >= self.next_house {
                self.next_house = tick + 15 * hz;
                if let Some(builder) = self.build(world, orders, BuildingKind::House, home) {
                    busy.push(builder);
                }
            }
        }

        // 2. Barracks and Archery Ranges, one foundation at a time, in this order.
        // The Steward keeps foundations open for farms and houses, so this gate looks only at counts
        // (a foundation counts as built): one Barracks or Range is never placed twice.
        if tick >= self.next_build {
            let plan: [(BuildingKind, usize, u64); 4] = [
                (BuildingKind::Barracks, 1, 60),
                (BuildingKind::ArcheryRange, 1, 0),
                (BuildingKind::Barracks, 2, 600),
                (BuildingKind::ArcheryRange, 2, 600),
            ];
            for (kind, count, from_secs) in plan {
                if secs < from_secs || world.my_buildings(Some(kind)).len() >= count {
                    continue;
                }
                let available = world
                    .civilisation()
                    .is_none_or(|civ| civ.building_available(kind));
                if !available || age < rules::building_required_age(kind) {
                    continue;
                }
                if let Some(builder) = self.build(world, orders, kind, home) {
                    busy.push(builder);
                    self.next_build = tick + 5 * hz;
                    break;
                }
            }
        }

        // 3. Age research at the Town Center (or whichever building the tech table names).
        if tick >= self.next_research {
            let plan: [(Tech, Age, u64); 2] = [
                (Tech::FeudalAge, Age::Dark, 360),
                (Tech::CastleAge, Age::Feudal, 720),
            ];
            for (tech, from_age, from_secs) in plan {
                if age != from_age || secs < from_secs || !economy.can_afford(rules::tech_cost(tech)) {
                    continue;
                }
                let building = rules::technologies()
                    .into_iter()
                    .find(|row| row.tech == tech)
                    .map_or(BuildingKind::TownCenter, |row| row.building);
                if let Some(seat) = world
                    .my_complete_buildings(Some(building))
                    .into_iter()
                    .find(|b| b.idle())
                {
                    orders.send(Order::Research {
                        building: seat.id(),
                        tech,
                    });
                    self.next_research = tick + 20 * hz;
                    break;
                }
            }
        }

        // 4. Soldiers: each production building rallies at home and trains while food is spare.
        let soldiers_ok = (villagers.len() >= 15 || secs >= 240) && stock.food >= 100;
        if soldiers_ok {
            let foot = if age >= Age::Feudal {
                UnitKind::Spearman
            } else {
                UnitKind::Militia
            };
            for barracks in world.my_complete_buildings(Some(BuildingKind::Barracks)) {
                self.rally(&barracks, home, orders);
                if barracks.idle() && economy.can_afford(rules::unit_cost(foot)) {
                    orders.send(Order::Train {
                        building: barracks.id(),
                        kind: foot,
                    });
                }
            }
            if age >= Age::Feudal {
                for range in world.my_complete_buildings(Some(BuildingKind::ArcheryRange)) {
                    self.rally(&range, home, orders);
                    if range.idle() && economy.can_afford(rules::unit_cost(UnitKind::Archer)) {
                        orders.send(Order::Train {
                            building: range.id(),
                            kind: UnitKind::Archer,
                        });
                    }
                }
            }
        }

        // 5. Opening hunt by hand: idle villagers take sheep or deer near home. Boar and wolves are left.
        if tick >= self.next_hunt && secs < 900 {
            let idle: Vec<_> = world
                .idle_units(Some(UnitKind::Villager))
                .into_iter()
                .filter(|v| !busy.contains(&v.id()))
                .collect();
            let me = world.me();
            let prey = world
                .animals()
                .into_iter()
                .filter(|a| {
                    matches!(a.kind, AnimalKind::Sheep | AnimalKind::Deer)
                        && a.hp > 0
                        && a.food_remaining > 0
                        && matches!(a.task, AnimalTask::Idle | AnimalTask::Fleeing)
                        && a.owner.is_none_or(|p| Some(p) == me)
                        && distance_squared(a.position.tile_floor(), home) <= 144
                })
                .min_by_key(|a| distance_squared(a.position.tile_floor(), home));
            if let (Some(animal), false) = (prey, idle.is_empty()) {
                let spot = animal.position.tile_floor();
                let mut hunters = idle;
                hunters.sort_by_key(|v| distance_squared(v.tile(), spot));
                let units: Vec<EntityId> = hunters.iter().take(3).map(|v| v.id()).collect();
                busy.extend(units.iter().copied());
                orders.send(Order::Hunt {
                    units,
                    animal: animal.id,
                });
                self.next_hunt = tick + 10 * hz;
            }
        }

        // 6. Idle villagers: the Steward takes them, unless they pile up, then the AI sends them to food and wood.
        let idle_villagers: Vec<_> = world
            .idle_units(Some(UnitKind::Villager))
            .into_iter()
            .filter(|v| !busy.contains(&v.id()))
            .collect();
        if manual || idle_villagers.len() >= 5 {
            for (index, villager) in idle_villagers.iter().enumerate() {
                let kind = if index % 3 == 2 {
                    ResourceKind::Wood
                } else {
                    ResourceKind::Food
                };
                if let Some(node) = world.nearest_resource(kind, villager.tile()) {
                    orders.send(Order::Gather {
                        unit: villager.id(),
                        resource: node.id,
                    });
                }
            }
        }

        // 7. Scouts search on their own, now and then (a refused order costs nothing).
        if tick >= self.next_scout {
            self.next_scout = tick + 30 * hz;
            for scout in world.idle_units(Some(UnitKind::Scout)) {
                orders.send(Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                });
            }
        }

        // 8. The army: defend against anything near home, else one wave every 30 seconds.
        let soldiers: Vec<EntityId> = world
            .my_units(None)
            .into_iter()
            .filter(|u| {
                u.is_military()
                    && !matches!(u.kind(), UnitKind::Scout | UnitKind::Steward | UnitKind::Villager)
            })
            .map(|u| u.id())
            .collect();
        if !soldiers.is_empty() {
            let raider = world
                .visible_enemies()
                .into_iter()
                .filter(|e| distance_squared(e.tile(), home) <= 196)
                .min_by_key(|e| distance_squared(e.tile(), home));
            if let Some(raider) = raider {
                if tick >= self.next_defence {
                    self.next_defence = tick + 6 * hz;
                    orders.send(Order::FormationMove {
                        units: soldiers,
                        formation: Formation::Line,
                        to: raider.tile(),
                        queued: false,
                        attack_move: true,
                    });
                }
            } else {
                let need = if secs < 900 { 20 } else { 12 };
                if soldiers.len() >= need && tick >= self.next_wave {
                    let nearest = world
                        .known_enemy_buildings()
                        .into_iter()
                        .min_by_key(|b| distance_squared(b.center(), home));
                    let target = match nearest {
                        Some(building) => building.center(),
                        None => {
                            self.search_step = (self.search_step + 1) % SEARCH.len();
                            search_spot(world, self.search_step)
                        }
                    };
                    self.next_wave = tick + 30 * hz;
                    orders.send(Order::FormationMove {
                        units: soldiers,
                        formation: Formation::Line,
                        to: target,
                        queued: false,
                        attack_move: true,
                    });
                }
            }
        }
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

    /// Set a production building's gather point to home, once.
    fn rally(&mut self, building: &aoe_sdk::Building, home: TileCoord, orders: &mut Orders) {
        if self.rallied.insert(building.id())
            && let Ok(at) = WorldPosition::from_tile_center(home)
        {
            orders.send(Order::SetRally {
                building: building.id(),
                target: RallyTarget::Ground(at),
            });
        }
    }

    /// Place a foundation near `near` with the nearest Villager (an idle one first). Returns the builder.
    fn build(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: BuildingKind,
        near: TileCoord,
    ) -> Option<EntityId> {
        let affordable = world
            .economy()
            .is_some_and(|economy| economy.can_afford(rules::building_cost(kind)));
        if !affordable {
            return None;
        }
        let builder = world
            .my_units(Some(UnitKind::Villager))
            .into_iter()
            .min_by_key(|unit| (!unit.idle(), distance_squared(unit.tile(), near)))?;
        let site = world.find_build_site(kind, near, 20, 1, &self.refused_sites)?;
        let sequence = orders.send(Order::Build {
            builders: vec![builder.id()],
            kind,
            origin: site,
        });
        self.sites_asked.insert(sequence, site);
        Some(builder.id())
    }
}

/// A search point on the map, `step` into `SEARCH`.
fn search_spot(world: &World, step: usize) -> TileCoord {
    let (width, height) = world.map_size();
    let (x, y) = SEARCH[step];
    TileCoord::new(
        (width * x / 6).max(2).min(width - 3),
        (height * y / 6).max(2).min(height - 3),
    )
}
