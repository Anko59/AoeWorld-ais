//! Castle creep: stone early, Towers then Castles ever closer to the enemy, train at the front.
use aoe_sdk::{
    Age, Building, BuildingKind, CommandResult, Event, Order, Tech, TileCoord, TileRect, Unit,
    UnitKind, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

mod creep;
mod eco;
mod war;

type Id = aoe_sdk::EntityId;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job {
    Food,
    Wood,
    Gold,
    Stone,
    Build,
}

enum Pending {
    Site(TileCoord),
    Gather(u64, Id),
    Attack(Id),
    Other,
}

#[derive(Clone, Copy)]
struct Foe {
    owner: aoe_sdk::PlayerId,
    kind: BuildingKind,
    at: TileCoord,
    rect: TileRect,
}

#[derive(Default)]
pub struct Ai {
    now: u64,
    hz: u64,
    home: Option<TileCoord>,
    pending: BTreeMap<u64, Pending>,
    refused: BTreeMap<(i32, i32), u64>,
    jobs: BTreeMap<Id, Job>,
    node_of: BTreeMap<Id, u64>,
    /// The animal each shepherd was sent to.
    prey: BTreeMap<Id, Id>,
    /// Which guess of the enemy's place we are at.
    guess: usize,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<Id, u64>,
    busy_until: BTreeMap<Id, u64>,
    foes: BTreeMap<Id, Foe>,
    crew: BTreeSet<Id>,
    spent: (u32, u32, u32, u32),
    timers: BTreeMap<&'static str, u64>,
    route: Vec<TileCoord>,
    route_to: Option<TileCoord>,
    site_fail: u32,
    scout_leg: usize,
    sweep: usize,
    assault: bool,
    victim: Option<aoe_sdk::PlayerId>,
    sheltered: bool,
    built_seen: BTreeMap<Id, u16>,
}

pub fn new() -> impl Player {
    Ai::default()
}

fn dist(a: TileCoord, b: TileCoord) -> i32 {
    (distance_squared(a, b) as f64).sqrt() as i32
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        self.now = world.tick();
        self.hz = u64::from(world.tick_hz().max(1));
        self.learn(world, events);
        let Some(economy) = world.economy() else {
            return;
        };
        let town = world.town_center();
        if self.home.is_none() {
            self.home = town.as_ref().map(|t| t.center());
        }
        let Some(home) = self.home else { return };
        self.spent = (0, 0, 0, 0);

        // The Steward owns routine gathering, replacement farms and idle hands.  We only
        // steer his weights and do the hunting he cannot do ourselves.
        let steward_seated = world
            .my_complete_buildings(Some(BuildingKind::TownCenter))
            .iter()
            .any(|tc| tc.garrison().iter().any(|g| g.kind == UnitKind::Steward));
        if self.every("steward", 20) {
            let weights = match economy.age() {
                Age::Dark => [60, 40, 0, 0],
                Age::Feudal => [48, 24, 18, 10],
                _ => [40, 20, 25, 15],
            };
            for tc in world.my_complete_buildings(Some(BuildingKind::TownCenter)) {
                for g in tc.garrison() {
                    if g.kind == UnitKind::Steward {
                        orders.send(Order::StewardSettings {
                            unit: g.id,
                            weights,
                            cap: 100,
                            training: false,
                        });
                    }
                }
            }
        }
        let villagers = world.my_units(Some(UnitKind::Villager));
        self.jobs.retain(|id, _| villagers.iter().any(|v| v.id() == *id));
        self.node_of.retain(|id, _| villagers.iter().any(|v| v.id() == *id));
        self.crew.retain(|id| villagers.iter().any(|v| v.id() == *id));

        if self.every("first route", 20) {
            self.update_route(world, home);
        }
        if self.every("report", 300) {
            let s = economy.stockpile();
            let mut jobs = [0; 5];
            for j in self.jobs.values() {
                jobs[*j as usize] += 1;
            }
            eprintln!(
                "m{} food {} wood {} gold {} stone {} jobs F/W/G/S/B {:?} crew {} bad {} route {} foes {} fail {}",
                self.now / self.hz / 60,
                s.food,
                s.wood,
                s.gold,
                s.stone,
                jobs,
                self.crew.len(),
                self.bad_nodes.len(),
                self.route.len(),
                self.foes.len(),
                self.site_fail,
            );
        }
        self.defend_villagers(world, orders, &villagers);
        self.creep(world, orders, &villagers, home);
        self.progress_age(world, orders, villagers.len());
        self.houses(world, orders, &economy, home);
        self.buildings(world, orders, villagers.len(), home);
        self.train(world, orders, villagers.len());
        self.hunt(world, orders, &villagers, home);
        if !steward_seated && !self.sheltered {
            self.work(world, orders, &villagers, home);
        }
        self.repair_foundations(world, orders, &villagers);
        self.army(world, orders, home);
        self.scouting(world, orders, home);
    }
}

impl Ai {
    fn learn(&mut self, world: &World, events: &[Event]) {
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    let Some(p) = self.pending.remove(sequence) else {
                        continue;
                    };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    match p {
                        Pending::Site(t) => {
                            self.refused.insert((t.x, t.y), self.now + 240 * self.hz);
                        }
                        Pending::Gather(node, unit) => {
                            self.bad_nodes.insert(node, self.now + 120 * self.hz);
                            self.busy_until.remove(&unit);
                        }
                        Pending::Attack(target) => {
                            self.bad_targets.insert(target, self.now + 30 * self.hz);
                        }
                        Pending::Other => {}
                    }
                }
                Event::BuildingDestroyed { id, .. } => {
                    self.foes.remove(id);
                }
                _ => {}
            }
        }
        let now = self.now;
        self.refused.retain(|_, t| *t > now);
        self.bad_nodes.retain(|_, t| *t > now);
        self.bad_targets.retain(|_, t| *t > now);
        for b in world.known_enemy_buildings() {
            if b.kind() == BuildingKind::Road {
                continue;
            }
            self.foes.insert(
                b.id(),
                Foe {
                    owner: b.owner(),
                    kind: b.kind(),
                    at: b.center(),
                    rect: b.footprint(),
                },
            );
        }
        self.foes.retain(|id, f| {
            world.building(*id).is_some() || world.visibility(f.at) != aoe_sdk::Visibility::Visible
        });
    }

    fn every(&mut self, name: &'static str, seconds: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if self.now >= *next {
            *next = self.now + seconds * self.hz;
            true
        } else {
            false
        }
    }

    fn busy(&self, id: Id) -> bool {
        self.busy_until.get(&id).is_some_and(|t| *t > self.now)
    }
    fn occupy(&mut self, id: Id, seconds: u64) {
        self.busy_until.insert(id, self.now + seconds * self.hz);
    }

    fn afford(&self, world: &World, c: aoe_sdk::Stockpile) -> bool {
        let Some(e) = world.economy() else {
            return false;
        };
        let s = e.stockpile();
        s.food >= c.food + self.spent.0
            && s.wood >= c.wood + self.spent.1
            && s.gold >= c.gold + self.spent.2
            && s.stone >= c.stone + self.spent.3
    }
    fn pay(&mut self, c: aoe_sdk::Stockpile) {
        self.spent.0 += c.food;
        self.spent.1 += c.wood;
        self.spent.2 += c.gold;
        self.spent.3 += c.stone;
    }

    fn avoid(&self) -> Vec<TileCoord> {
        self.refused
            .keys()
            .map(|&(x, y)| TileCoord::new(x, y))
            .collect()
    }

    /// Place a building near `near`; the builders are marked as building.
    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        world: &World,
        orders: &mut Orders,
        kind: BuildingKind,
        near: TileCoord,
        radius: i32,
        gap: i32,
        builders: &[Id],
    ) -> bool {
        let cost = rules::building_cost(kind);
        if builders.is_empty() || !self.afford(world, cost) {
            return false;
        }
        let avoid = self.avoid();
        let site = world
            .find_build_site(kind, near, radius, gap, &avoid)
            .or_else(|| {
                if gap > 0 {
                    world.find_build_site(kind, near, radius, 0, &avoid)
                } else {
                    None
                }
            });
        let Some(site) = site else { return false };
        let seq = orders.send(Order::Build {
            builders: builders.to_vec(),
            kind,
            origin: site,
        });
        self.pending.insert(seq, Pending::Site(site));
        // One foundation per site until the answer arrives.
        self.pay(cost);
        for &b in builders {
            self.jobs.insert(b, Job::Build);
            self.node_of.remove(&b);
            self.occupy(b, 6);
        }
        true
    }

    /// A villager to take for a small job: not in the crew, preferably on wood.
    fn spare(&self, villagers: &[Unit], near: TileCoord) -> Option<Id> {
        villagers
            .iter()
            .filter(|v| !self.crew.contains(&v.id()) && !self.busy(v.id()))
            .filter(|v| self.jobs.get(&v.id()) != Some(&Job::Build))
            .min_by_key(|v| {
                let pref = match self.jobs.get(&v.id()) {
                    None => 0,
                    Some(Job::Wood) => 1,
                    _ => 2,
                };
                (pref, distance_squared(v.tile(), near))
            })
            .map(|v| v.id())
    }

    fn count(&self, world: &World, kind: BuildingKind) -> usize {
        world.my_buildings(Some(kind)).len()
    }
    fn has(&self, world: &World, kind: BuildingKind) -> bool {
        !world.my_complete_buildings(Some(kind)).is_empty()
    }

    fn repair_foundations(&mut self, world: &World, orders: &mut Orders, villagers: &[Unit]) {
        if !self.every("repair", 12) {
            return;
        }
        let open: Vec<Building> = world.unfinished_buildings();
        let mut seen = BTreeMap::new();
        for b in &open {
            let progress = b.state.progress_permille;
            seen.insert(b.id(), progress);
            if self.built_seen.get(&b.id()) != Some(&progress) {
                continue;
            }
            if let Some(v) = self.spare(villagers, b.center()) {
                orders.send(Order::Construct {
                    builders: vec![v],
                    building: b.id(),
                });
                self.jobs.insert(v, Job::Build);
                self.occupy(v, 10);
            }
        }
        self.built_seen = seen;
    }

    fn progress_age(&mut self, world: &World, orders: &mut Orders, villagers: usize) {
        let Some(e) = world.economy() else { return };
        let (tech, need) = match e.age() {
            Age::Dark => (Tech::FeudalAge, 21),
            Age::Feudal => (Tech::CastleAge, 28),
            Age::Castle => (Tech::ImperialAge, 45),
            Age::Imperial => return,
        };
        if villagers < need || !self.every("age", 3) {
            return;
        }
        if e.age() == Age::Castle {
            let s = e.stockpile();
            if s.food < 1100 || s.gold < 900 {
                return;
            }
        }
        if let Some(tc) = world
            .my_complete_buildings(Some(BuildingKind::TownCenter))
            .into_iter()
            .find(|b| b.idle())
            && self.afford(world, rules::tech_cost(tech))
        {
            orders.send(Order::Research {
                building: tc.id(),
                tech,
            });
            self.pay(rules::tech_cost(tech));
        }
    }
}
