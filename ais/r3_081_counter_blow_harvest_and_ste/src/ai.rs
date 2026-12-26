//! Counter-blow Harvest (r3_055) with the bows of Steppe Wind, Home Guard (r3_073). The town keeps
//! its ledger, its manned roofs and its large late hosts; the army is made of horse archers where
//! the people has them, and every bowman, at home and abroad, shoots, steps back and shoots again.
mod bows;
mod colony;
mod realm;
mod start;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, TileRect,
    UnitKind, World, distance_squared,
    program::{ Orders, Player },
};
use std::collections::{ BTreeMap, BTreeSet };

/// What an order was about, so that a refusal teaches something.
#[derive(Clone, Copy, Debug)]
pub enum Ask {
    Site(BuildingKind, TileCoord),
    Foe(EntityId),
    Raze(EntityId),
    Node(u64),
    Animal(EntityId),
    Study(Tech),
    Goal(TileCoord),
    Other(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Known {
    pub owner: u64,
    pub kind: BuildingKind,
    pub area: TileRect,
}

impl Known {
    pub fn center(&self) -> TileCoord {
        TileCoord::new(
            (self.area.min.x + self.area.max.x) / 2,
            (self.area.min.y + self.area.max.y) / 2,
        )
    }
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    /// How often a tree was refused, and until when it counts as felled: the map remembers
    /// forests out of sight that others cut down long ago.
    strikes: BTreeMap<u64, u32>,
    felled: BTreeMap<u64, u64>,
    /// The woods are gone: planks are bought and become fields before anything else.
    withered: bool,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<String, u32>,
    progress: BTreeMap<EntityId, u16>,
    idle_since: BTreeMap<EntityId, u64>,
    known: BTreeMap<EntityId, Known>,
    home_hit: u64,
    belled: bool,
    lost: [u32; 2],
    killed: [u32; 2],
    /// Whether this civilisation has Knights.
    riders: Option<bool>,
    /// Whether it has horse archers.
    steppe: Option<bool>,
    bows: bows::Bows,
    /// Orders of the last second: tick and number. The server takes a hundred a second.
    spent: std::collections::VecDeque<(u64, usize)>,
    farm_goal: usize,
    /// How many miners find a place at our camps.
    gold_room: usize,
    lode: Option<TileCoord>,
    /// The next forest that wants a Lumber Camp.
    grove: Option<TileCoord>,
    /// Where the next Town Center belongs, looked up now and then.
    haven: Option<TileCoord>,
    /// Since when no House finds a place although the town is full and can pay for one.
    boxed_since: u64,
    boxed: bool,
    spans: usize,
    /// The last moment when anything was delivered.
    barren_since: u64,
    escapes: u32,
    starving: bool,
    lean: bool,
    woodless: bool,
    /// Who died since the last decision.
    fallen: BTreeSet<EntityId>,
    /// Where enemy Town Centers fell, and when.
    taken_towns: Vec<(TileCoord, u64)>,
    trek: Option<colony::Trek>,
    /// Places where no colony could be founded.
    barren: Vec<(TileCoord, u64)>,
    /// Per-unit order clocks for colonists.
    walks: BTreeMap<EntityId, u64>,
    start: start::Start,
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
    pub refunded: bool,
    pub now: u64,
    pub hz: u64,
}

impl Turn<'_> {
    fn unit_cost(&self, kind: UnitKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.research),
        )
    }

    fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.research),
        )
    }

    fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::building_cost(kind),
            |c| c.building_cost(kind, &self.research),
        )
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
            refunded: false,
            now: world.tick(),
            hz,
        };
        if let Some(town) = world.town_center() {
            // Stay with the first town while it stands.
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
        // The bows are led four times a second, everything else twice.
        while self.spent.front().is_some_and(|(at, _)| *at + hz <= turn.now) {
            self.spent.pop_front();
        }
        self.introduce(world);
        self.skirmish(&mut turn);
        if !self.due("think", turn.now, hz / 2) {
            return;
        }
        turn.sent = 0;
        self.remember(world);
        self.run_realm(&mut turn, &economy);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 300 * hz) {
            let s = economy.stockpile();
            let count = |k| world.my_buildings(Some(k)).len();
            let workers = world.my_units(Some(UnitKind::Villager));
            let mut jobs = [0; 7];
            for v in workers {
                use aoe_sdk::{ ResourceKind as R, UnitTask };
                jobs[match (v.state.task, v.state.gathering) {
                    (UnitTask::Farming, _) => 0,
                    (_, Some(R::Food)) => 1,
                    (_, Some(R::Wood)) => 2,
                    (_, Some(R::Gold)) => 3,
                    (_, Some(R::Stone)) => 4,
                    _ if v.idle() => 5, _ => 6
                }] += 1;
            }
            eprintln!(
                "farms {}/{} jobs {:?} room {} market {} smith {} stable {} lumber {} mine {} {}",
                count(BuildingKind::Farm), self.farm_goal, jobs, self.gold_room,
                count(BuildingKind::Market), count(BuildingKind::Blacksmith), count(BuildingKind::Stable),
                count(BuildingKind::LumberCamp), count(BuildingKind::MiningCamp), self.start.describe()
            );
            eprintln!(
                "{}m steppe {:?} dodges {} {:?} pop {}/{} v{} f{} w{} g{} s{} tc{} stw{} range{} income {:?} known {} lost v{} s{} killed v{} s{} {} refused {:?}",
                world.seconds() / 60,
                self.steppe,
                self.bows.dodges,
                economy.age(),
                economy.population(),
                economy.population_cap(),
                world.my_units(Some(UnitKind::Villager)).len(),
                s.food,
                s.wood,
                s.gold,
                s.stone,
                count(BuildingKind::TownCenter),
                world.my_units(Some(UnitKind::Steward)).len()
                    + world.my_buildings(None).iter().flat_map(|b| b.garrison()).filter(|g| g.kind == UnitKind::Steward).count(),
                count(BuildingKind::ArcheryRange),
                economy.state.recent_deliveries,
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
    fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    fn due_unit(&mut self, id: EntityId, now: u64, wait: u64) -> bool {
        self.walks.retain(|_, next| *next > now);
        if self.walks.contains_key(&id) {
            return false;
        }
        self.walks.insert(id, now + wait);
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        let second: usize = self.spent.iter().map(|(_, n)| n).sum();
        if turn.sent >= 49 || second >= 96 {
            return;
        }
        turn.sent += 1;
        match self.spent.back_mut() {
            Some((at, n)) if *at == turn.now => *n += 1,
            _ => self.spent.push_back((turn.now, 1)),
        }
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
    }

    fn bad_target(&self, id: EntityId) -> bool {
        self.bad_targets.contains_key(&id)
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some(ask) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        if let Ask::Node(node) = ask
                            && *result == CommandResult::RejectedInvalidResource
                            && let Some(home) = self.home
                        {
                            // A gold tile is only full; a tree refused three times is no tree.
                            let ore = turn
                                .world
                                .resources_in(Some(aoe_sdk::ResourceKind::Gold), around(home, 150))
                                .iter()
                                .any(|n| n.id == node);
                            let strikes = self.strikes.entry(node).or_insert(0);
                            *strikes += 1;
                            if !ore && *strikes >= 3 {
                                *strikes = 0;
                                self.felled.insert(node, now + 1200 * hz);
                            }
                        }
                        self.refused(ask, *result, now, hz);
                    }
                }
                Event::BuildingDestroyed { id, kind, mine, .. } => {
                    if let Some(k) = self.known.remove(id)
                        && !*mine
                        && *kind == BuildingKind::TownCenter
                    {
                        self.taken_towns.push((k.center(), now));
                    }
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
                    let animal = attacker.is_some_and(|id| turn.world.animals().iter().any(|a| a.id == id));
                    if !animal
                        && !self.exposed(turn.world, *tile)
                        && (self.home.is_some_and(|h| near(h, *tile, 45))
                            || turn
                                .world
                                .my_buildings(None)
                                .iter()
                                .any(|b| near(b.center(), *tile, 10)))
                    {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        self.felled.retain(|_, until| *until > now);
        self.bad_nodes.retain(|_, until| *until > now);
        for (node, until) in &self.felled {
            self.bad_nodes.insert(*node, *until);
        }
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_goals.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        let name = match &ask {
            Ask::Site(kind, _) => format!("{kind:?} {result:?}"),
            Ask::Study(tech) => format!("{tech:?} {result:?}"),
            Ask::Other(what) => format!("{what} {result:?}"),
            Ask::Foe(_) => format!("attack {result:?}"),
            Ask::Raze(_) => format!("raze {result:?}"),
            Ask::Node(_) => format!("gather {result:?}"),
            Ask::Animal(_) => format!("hunt {result:?}"),
            Ask::Goal(_) => format!("march {result:?}"),
        };
        *self.refusals.entry(name).or_insert(0) += 1;
        if matches!(ask, Ask::Other("autoscout")) && result == CommandResult::RejectedWrongUnitKind {
            self.war.no_auto = true;
        }
        match ask {
            Ask::Site(kind, tile) => {
                if result == CommandResult::RejectedNotBuildable {
                    self.no_site.insert(kind, u64::MAX);
                } else if result != CommandResult::RejectedInsufficientResources {
                    let wait = if kind == BuildingKind::Bridge { 3600 } else { 180 };
                    self.bad_sites.push((tile, now + wait * hz));
                }
            }
            Ask::Foe(id) => {
                // Across water or behind walls: whoever chases it stands still for good.
                let far = result == CommandResult::RejectedUnreachable;
                self.bad_targets.insert(id, now + if far { 60 } else { 10 } * hz);
            }
            Ask::Animal(id) => {
                self.bad_targets.insert(id, now + 120 * hz);
            }
            Ask::Raze(id) => {
                // A fallen realm leaves ruins that can be seen and not attacked.
                let gone = matches!(
                    result,
                    CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
                );
                self.bad_targets
                    .insert(id, now + if gone { 600 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Node(node) => {
                // Mostly a full tile or a busy pathfinder, not a bad node: a long ban on the four
                // gold tiles near home once left five miners in a town of 250.
                let retry = if result == CommandResult::RejectedInvalidResource { 45 } else { 120 };
                self.bad_nodes.insert(node, now + retry * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 40 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Other(_) => {}
        }
    }

    fn owner_index(&mut self, player: aoe_sdk::PlayerId) -> u64 {
        if let Some(at) = self.owners.iter().position(|p| *p == player) {
            return at as u64;
        }
        self.owners.push(player);
        self.owners.len() as u64 - 1
    }

    fn remember(&mut self, world: &World) {
        let long = world.tick() + 100 * u64::from(world.tick_hz());
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            if self.bad_targets.get(&b.id()).is_some_and(|t| *t > long) {
                continue;
            }
            let known = Known {
                owner: self.owner_index(b.owner()),
                kind: b.kind(),
                area: b.footprint(),
            };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        let mut fallen = Vec::new();
        self.known.retain(|id, k| {
            let stays = seen.contains(id)
                || (world.building(*id).is_none() && !mine.iter().any(|u| near(u.tile(), k.center(), 5)));
            if !stays && k.kind == BuildingKind::TownCenter {
                fallen.push((k.center(), world.tick()));
            }
            stays
        });
        self.taken_towns.extend(fallen);
    }

    /// The nearest tile to `tile` that a unit can stand on and the server did not refuse.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 9);
        let mut taken: Vec<TileRect> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.footprint())
            .chain(self.known.values().map(|k| k.area))
            .filter(|r| {
                r.min.x < area.max.x
                    && r.max.x > area.min.x
                    && r.min.y < area.max.y
                    && r.max.y > area.min.y
            })
            .collect();
        let nodes = world.resources_in(None, area);
        taken.extend(nodes.iter().map(|n| around(n.tile, 0)));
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

/// An enemy to reckon with. Imported starting scouts count as soldiers in the public model, and
/// `can_auto_scout` is true for every rider, Knights too: only in the first quarter hour, before
/// anybody has a Knight, does a lone rider mean a scout.
pub fn dangerous(world: &World, e: &aoe_sdk::Unit) -> bool {
    e.is_military() && !(e.state.can_auto_scout && world.seconds() < 900)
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
