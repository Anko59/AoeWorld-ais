//! Swarm of Packs: the Steward runs the town, food-only riders are the army, and the army is
//! never one host: it is many packs that each take their own Villagers and camps and ride off
//! before a stronger force arrives.
mod town;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, PlayerId, Stockpile, Tech, TileCoord,
    TileRect, UnitKind, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Study(Tech),
    Node(u64),
    Target(EntityId),
    Goal(TileCoord),
    Other(&'static str),
}

#[derive(Clone, Copy)]
pub struct Known {
    pub owner: PlayerId,
    pub kind: BuildingKind,
    pub at: TileCoord,
}

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    pub rider: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_techs: BTreeMap<u8, u64>,
    no_site: BTreeMap<BuildingKind, u64>,
    timers: BTreeMap<&'static str, u64>,
    known: BTreeMap<EntityId, Known>,
    profiles: BTreeMap<u16, Profile>,
    refusals: BTreeMap<String, u32>,
    home_hit: u64,
    lost: [u32; 2],
    killed: [u32; 2],
    fallen: BTreeSet<EntityId>,
    town: town::Town,
    war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One decision: the world, where orders go, and what is left to spend.
pub struct Turn<'a> {
    pub world: &'a World,
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub research: Vec<Tech>,
    pub sent: usize,
    pub now: u64,
    pub hz: u64,
}

impl Turn<'_> {
    pub fn unit_cost(&self, kind: UnitKind) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &self.research))
    }

    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &self.research))
    }

    pub fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world
            .civilisation()
            .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &self.research))
    }

    pub fn has(&self, cost: Stockpile) -> bool {
        let b = self.bank;
        b.food >= cost.food && b.wood >= cost.wood && b.gold >= cost.gold && b.stone >= cost.stone
    }

    pub fn pay(&mut self, cost: Stockpile) -> bool {
        let ok = self.has(cost);
        if ok {
            self.save(cost);
        }
        ok
    }

    /// Put resources aside for something that matters more than what follows.
    pub fn save(&mut self, cost: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(cost.food);
        self.bank.wood = self.bank.wood.saturating_sub(cost.wood);
        self.bank.gold = self.bank.gold.saturating_sub(cost.gold);
        self.bank.stone = self.bank.stone.saturating_sub(cost.stone);
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(economy) = world.economy() else {
            return;
        };
        let hz = u64::from(world.tick_hz().max(1));
        let mut turn = Turn {
            world,
            orders,
            bank: economy.stockpile(),
            research: economy.researched().collect(),
            sent: 0,
            now: world.tick(),
            hz,
        };
        if let Some(town) = world.town_center() {
            let held = self.home.is_some_and(|h| {
                world
                    .my_buildings(Some(BuildingKind::TownCenter))
                    .iter()
                    .any(|b| near(b.center(), h, 3))
            });
            if !held {
                self.home = Some(town.center());
            }
        } else if self.home.is_none() {
            self.home = world.my_units(None).first().map(|u| u.tile());
        }
        self.learn(&turn, events);
        self.remember(world);
        self.run_town(&mut turn, &economy);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 300 * hz) {
            let s = economy.stockpile();
            let count = |k| world.my_buildings(Some(k)).len();
            eprintln!(
                "{}m {:?} pop {}/{} v{} f{} w{} g{} s{} tc{} stable{} farm{} income {:?}",
                world.seconds() / 60,
                economy.age(),
                economy.population(),
                economy.population_cap(),
                world.my_units(Some(UnitKind::Villager)).len(),
                s.food,
                s.wood,
                s.gold,
                s.stone,
                count(BuildingKind::TownCenter),
                count(BuildingKind::Stable),
                count(BuildingKind::Farm),
                economy.state.recent_deliveries,
            );
            eprintln!(
                "   known {} lost v{} s{} killed v{} s{} | {} | refused {:?}",
                self.known.len(),
                self.lost[0],
                self.lost[1],
                self.killed[0],
                self.killed[1],
                self.war.describe(),
                self.refusals
            );
            self.refusals.clear();
        }
    }
}

impl Ai {
    /// True once per `wait` ticks for each name.
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 48 {
            return;
        }
        turn.sent += 1;
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
    }

    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                // The table says 1 for every blade.
                ranged: p.range >= 3,
                rider: rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5,
                worth: if p.siege {
                    0.3
                } else if price > 0 {
                    f64::from(price) / 80.0
                } else {
                    1.0
                },
            }
        })
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        self.refused(ask, *result, now, hz);
                    }
                }
                Event::BuildingDestroyed { id, .. } => {
                    self.known.remove(id);
                }
                Event::UnitDied { id, mine, kind, .. } => {
                    self.fallen.insert(*id);
                    let side = usize::from(*kind != UnitKind::Villager);
                    if *mine {
                        self.lost[side] += 1;
                    } else {
                        self.killed[side] += 1;
                    }
                }
                Event::UnderAttack { tile, attacker, .. } => {
                    let animal = attacker
                        .is_some_and(|id| turn.world.animals().iter().any(|a| a.id == id));
                    if !animal && self.home.is_some_and(|h| near(h, *tile, 30)) {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        let name = match &ask {
            Ask::Site(kind, _) => format!("{kind:?} {result:?}"),
            Ask::Study(tech) => format!("{tech:?} {result:?}"),
            Ask::Other(what) => format!("{what} {result:?}"),
            Ask::Target(_) => format!("attack {result:?}"),
            Ask::Node(_) => format!("gather {result:?}"),
            Ask::Goal(_) => format!("march {result:?}"),
        };
        *self.refusals.entry(name).or_insert(0) += 1;
        match ask {
            Ask::Site(kind, tile) => {
                if result == CommandResult::RejectedNotBuildable {
                    self.no_site.insert(kind, u64::MAX);
                } else if result != CommandResult::RejectedInsufficientResources {
                    self.bad_sites.push((tile, now + 300 * hz));
                }
            }
            Ask::Target(id) => {
                let wait = match result {
                    CommandResult::RejectedUnreachable => 90,
                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity => {
                        self.known.remove(&id);
                        300
                    }
                    _ => 8,
                };
                self.bad_targets.insert(id, now + wait * hz);
            }
            Ask::Node(node) => {
                self.bad_nodes.insert(node, now + 90 * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 30 * hz);
            }
            Ask::Goal(tile) => self.war.bad_goal(tile, now + 120 * hz),
            Ask::Other(_) => {}
        }
    }

    fn remember(&mut self, world: &World) {
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            let known = Known { owner: b.owner(), kind: b.kind(), at: b.center() };
            self.known.insert(b.id(), known);
        }
        let mine = world.my_units(None);
        // Standing beside a remembered building that is not there: it is gone.
        self.known.retain(|id, k| {
            seen.contains(id)
                || (world.building(*id).is_none() && !mine.iter().any(|u| near(u.tile(), k.at, 4)))
        });
    }

    /// The nearest tile to `tile` that a unit can stand on.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 8);
        let mut taken: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.footprint())
            .filter(|r| {
                r.min.x < area.max.x
                    && r.max.x > area.min.x
                    && r.min.y < area.max.y
                    && r.max.y > area.min.y
            })
            .collect();
        taken.extend(self.known.values().filter(|k| near(k.at, tile, 10)).map(|k| around(k.at, 2)));
        taken.extend(world.resources_in(None, area).iter().map(|n| around(n.tile, 0)));
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && world.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }
}

pub fn around(tile: TileCoord, radius: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(tile.x - radius, tile.y - radius),
        TileCoord::new(tile.x + radius + 1, tile.y + radius + 1),
    )
}

/// Whether two tiles are at most `reach` tiles apart.
pub fn near(a: TileCoord, b: TileCoord, reach: i32) -> bool {
    distance_squared(a, b) <= i64::from(reach) * i64::from(reach)
}

pub fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}

/// The tile `steps` tiles from `from` on the way to `to`.
pub fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let part = f64::from(steps) / gap(from, to).max(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * part).round() as i32,
        from.y + (f64::from(to.y - from.y) * part).round() as i32,
    )
}
