//! Vulture: a Steward town that keeps a ledger on every rival. It stays out of even fights,
//! drops on whoever has just been bled by somebody, counter-attacks the moment a raid on us is
//! broken, and plants Town Centers where enemy ones fell.
mod eco;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, PlayerId, Stockpile, Tech, TileCoord,
    TileRect, UnitKind, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Copy)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Foe(EntityId),
    Raze(EntityId),
    Animal(EntityId),
    Study(Tech),
    Goal(TileCoord),
    Other,
}

/// An enemy building seen once.
#[derive(Clone, Copy)]
pub struct Known {
    pub owner: usize,
    pub kind: BuildingKind,
    pub at: TileCoord,
    pub side: i32,
}

/// What we know of one other realm.
#[derive(Clone, Copy, Default)]
pub struct Rival {
    /// Fresh wounds: deaths and fallen buildings we saw, fading with time.
    pub blood: f64,
    /// Until when it is left alone after beating us, and how strong we must be to return.
    pub feared: u64,
    pub lesson: f64,
}

#[derive(Default)]
pub struct Ai {
    pub home: Option<TileCoord>,
    owners: Vec<PlayerId>,
    pub rivals: Vec<Rival>,
    asked: BTreeMap<u64, Ask>,
    pub bad_sites: Vec<(TileCoord, u64)>,
    pub no_site: BTreeMap<BuildingKind, u64>,
    pub bad_targets: BTreeMap<EntityId, u64>,
    pub bad_goals: BTreeMap<TileCoord, u64>,
    pub bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    pub known: BTreeMap<EntityId, Known>,
    /// Enemy soldiers seen lately: owner, worth, tile, when.
    pub foes: BTreeMap<EntityId, (usize, f64, TileCoord, u64)>,
    /// Enemy Villagers seen lately.
    pub prey: BTreeMap<EntityId, (usize, TileCoord, u64)>,
    /// Where enemy Town Centers fell: our land to take.
    pub fallen_towns: Vec<TileCoord>,
    pub home_hit: u64,
    pub war: war::War,
    pub eco: eco::Eco,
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
        self.world.civilisation().map_or_else(
            || rules::building_cost(kind),
            |c| c.building_cost(kind, &self.research),
        )
    }
    pub fn available(&self, kind: BuildingKind) -> bool {
        self.world.civilisation().is_none_or(|c| c.building_available(kind))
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
        let mut turn = Turn {
            world,
            orders,
            bank: economy.stockpile(),
            research: economy.researched().collect(),
            sent: 0,
            now: world.tick(),
            hz: u64::from(world.tick_hz().max(1)),
        };
        let towns = world.my_buildings(Some(BuildingKind::TownCenter));
        let held = self
            .home
            .is_some_and(|h| towns.iter().any(|b| near(b.center(), h, 3)));
        if !held {
            if let Some(town) = towns.first() {
                self.home = Some(town.center());
            } else if let Some(b) = world.my_buildings(None).first() {
                self.home = Some(b.center());
            } else if self.home.is_none() {
                self.home = world.my_units(None).first().map(|u| u.tile());
            }
        }
        self.learn(&turn, events);
        self.observe(&turn);
        self.run_eco(&mut turn, &economy);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 300 * turn.hz) {
            let s = economy.stockpile();
            eprintln!(
                "{}m {:?} v{} army {} f{} w{} g{} s{} tc{} known {} {}",
                world.seconds() / 60,
                economy.age(),
                world.my_units(Some(UnitKind::Villager)).len(),
                world.my_units(None).iter().filter(|u| u.is_military()).count(),
                s.food,
                s.wood,
                s.gold,
                s.stone,
                towns.len(),
                self.known.len(),
                self.war.describe(),
            );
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

    pub fn owner_index(&mut self, player: PlayerId) -> usize {
        if let Some(at) = self.owners.iter().position(|p| *p == player) {
            return at;
        }
        self.owners.push(player);
        self.rivals.push(Rival::default());
        self.owners.len() - 1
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
                Event::BuildingDestroyed { id, kind, mine, owner } => {
                    let known = self.known.remove(id);
                    if !*mine {
                        let o = self.owner_index(*owner);
                        self.rivals[o].blood += 4.0;
                        if let Some(k) = known
                            && *kind == BuildingKind::TownCenter
                        {
                            self.fallen_towns.push(k.at);
                        }
                    }
                }
                Event::UnitDied { id, mine, owner, .. } => {
                    self.foes.remove(id);
                    self.prey.remove(id);
                    if !*mine {
                        let o = self.owner_index(*owner);
                        self.rivals[o].blood += 1.0;
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 32)) {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_goals.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        match ask {
            Ask::Site(kind, tile) => {
                if result == CommandResult::RejectedNotBuildable {
                    self.no_site.insert(kind, u64::MAX);
                } else if result != CommandResult::RejectedInsufficientResources {
                    self.bad_sites.push((tile, now + 180 * hz));
                }
            }
            Ask::Foe(id) | Ask::Animal(id) => {
                self.bad_targets.insert(id, now + 30 * hz);
            }
            Ask::Raze(id) => {
                let gone = matches!(
                    result,
                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
                );
                self.bad_targets.insert(id, now + if gone { 600 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 40 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Other => {}
        }
    }

    /// Everything the eyes bring in goes into the ledger.
    fn observe(&mut self, turn: &Turn<'_>) {
        let (world, now, hz) = (turn.world, turn.now, turn.hz);
        for e in world.visible_enemies() {
            let o = self.owner_index(e.owner());
            if e.kind() == UnitKind::Villager {
                self.prey.insert(e.id(), (o, e.tile(), now));
            } else if e.is_military() && e.kind() != UnitKind::Scout {
                let worth = worth(turn, &e);
                self.foes.insert(e.id(), (o, worth, e.tile(), now));
            }
        }
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            if self.bad_targets.get(&b.id()).is_some_and(|t| *t > now + 100 * hz) {
                continue;
            }
            let owner = self.owner_index(b.owner());
            let kind = b.kind();
            let known = Known { owner, kind, at: b.center(), side: kind.side() };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        let mut gone = Vec::new();
        self.known.retain(|id, k| {
            let stays = seen.contains(id) || !mine.iter().any(|u| near(u.tile(), k.at, 3));
            if !stays && k.kind == BuildingKind::TownCenter {
                gone.push(k.at);
            }
            stays
        });
        self.fallen_towns.extend(gone);
        self.foes.retain(|_, f| now < f.3 + 180 * hz);
        self.prey.retain(|_, p| now < p.2 + 150 * hz);
        if self.due("fade", now, 10 * hz) {
            for r in &mut self.rivals {
                r.blood *= 0.93;
            }
        }
    }

    /// The soldiers of one realm, as far as they were seen lately.
    pub fn strength(&self, owner: usize) -> f64 {
        self.foes.values().filter(|f| f.0 == owner).map(|f| f.1).sum()
    }

    /// The nearest tile to `tile` that a unit can stand on.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 9);
        let mut taken: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.footprint())
            .chain(self.known.values().map(|k| around(k.at, k.side / 2)))
            .filter(|r| {
                r.min.x < area.max.x
                    && r.max.x > area.min.x
                    && r.min.y < area.max.y
                    && r.max.y > area.min.y
            })
            .collect();
        taken.extend(world.resources_in(None, area).iter().map(|n| around(n.tile, 0)));
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && world.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                        && !self.bad_goals.keys().any(|b| near(*b, at, 1))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }
}

/// How much one soldier counts in a fight, by his price and health.
pub fn worth(turn: &Turn<'_>, unit: &aoe_sdk::Unit) -> f64 {
    let cost = rules::unit_cost(unit.kind());
    let price = cost.food + cost.wood + cost.gold;
    let base = if price > 0 { f64::from(price) / 70.0 } else { 1.0 };
    let _ = turn;
    base.min(5.0) * (0.3 + 0.7 * f64::from(unit.health()))
}

pub fn around(tile: TileCoord, radius: i32) -> TileRect {
    TileRect::new(
        TileCoord::new(tile.x - radius, tile.y - radius),
        TileCoord::new(tile.x + radius + 1, tile.y + radius + 1),
    )
}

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
