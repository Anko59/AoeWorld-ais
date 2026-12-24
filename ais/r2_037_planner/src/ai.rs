//! Timetable: a realm that lives by one agenda of dated goals (src/ai/plan.rs). The town
//! (src/ai/town.rs) carries out what the agenda buys, the war (src/ai/war.rs) strikes when the plan
//! says that the army will be strong enough on arrival, and conquered ground becomes ours
//! (src/ai/colony.rs). Town chores, hosts and colonies are taken over from Flood Tide (r2_032).
mod colony;
mod plan;
mod town;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, Stockpile, Tech, TileCoord, TileRect,
    UnitKind, World, distance_squared,
    program::{Orders, Player},
};
use std::collections::{BTreeMap, BTreeSet};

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

/// An enemy building seen once. The world forgets what leaves the view window; this does not.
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

/// An enemy soldier as he was last seen.
pub struct Foe {
    pub owner: u64,
    pub at: u64,
    pub worth: f64,
    pub kind: UnitKind,
    pub tile: TileCoord,
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    walks: BTreeMap<EntityId, u64>,
    refusals: BTreeMap<String, u32>,
    progress: BTreeMap<EntityId, u16>,
    idle_since: BTreeMap<EntityId, u64>,
    known: BTreeMap<EntityId, Known>,
    /// Enemy soldiers seen in the last four minutes.
    foes: BTreeMap<EntityId, Foe>,
    /// Enemy Villagers seen lately: where, when and whose.
    prey: BTreeMap<EntityId, (TileCoord, u64, u64)>,
    riders_met: BTreeMap<EntityId, u64>,
    /// Standing buildings of a realm that the server lets nobody attack: that realm is out.
    ruins: BTreeMap<u64, BTreeSet<EntityId>>,
    /// Realms that are out, and until when we believe it.
    dead: BTreeMap<u64, u64>,
    /// Where enemy Town Centers fell, and when.
    taken_towns: Vec<(TileCoord, u64)>,
    trek: Option<colony::Trek>,
    /// Places where no colony could be founded.
    barren: Vec<(TileCoord, u64)>,
    home_hit: u64,
    belled: bool,
    lost: [u32; 2],
    killed: [u32; 2],
    farm_goal: usize,
    /// Whether this civilisation has Knights.
    riders: Option<bool>,
    /// Hardly any food comes in and the larder is empty.
    starving: bool,
    fed_at: u64,
    /// Hardly any wood comes in and none is left.
    woodless: bool,
    /// Refused gather orders since the last new Mining Camp was planned.
    full_nodes: u32,
    /// Who died since the last decision.
    fallen: BTreeSet<EntityId>,
    war: war::War,
    plan: plan::Plan,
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
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::unit_cost(kind),
            |c| c.unit_cost(kind, &self.research),
        )
    }

    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.research),
        )
    }

    pub fn building_cost(&self, kind: BuildingKind) -> Stockpile {
        self.world.civilisation().map_or_else(
            || aoe_sdk::rules::building_cost(kind),
            |c| c.building_cost(kind, &self.research),
        )
    }

    pub fn has(&self, cost: Stockpile) -> bool {
        let b = self.bank;
        (cost.food == 0 || b.food >= cost.food)
            && (cost.wood == 0 || b.wood >= cost.wood)
            && (cost.gold == 0 || b.gold >= cost.gold)
            && (cost.stone == 0 || b.stone >= cost.stone)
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
        self.remember(world);
        self.run_realm(&mut turn, &economy);
        self.run_war(&mut turn);
        if self.due("report", turn.now, 300 * hz) {
            let s = economy.stockpile();
            let count = |k| world.my_buildings(Some(k)).len();
            eprintln!(
                "{}m {:?} pop {}/{} v{} f{} w{} g{} s{} tc{} range{} stable{} castle{} mine{} camp{} farm{}/{} known {} dead {} lost v{} s{} killed v{} s{} {} | {} | refused {:?}",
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
                count(BuildingKind::ArcheryRange),
                count(BuildingKind::Stable),
                count(BuildingKind::Castle),
                count(BuildingKind::MiningCamp),
                count(BuildingKind::LumberCamp),
                count(BuildingKind::Farm),
                self.farm_goal,
                self.known.len(),
                self.dead.len(),
                self.lost[0],
                self.lost[1],
                self.killed[0],
                self.killed[1],
                self.war.describe(),
                self.plan.describe(),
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

    /// The same for one unit.
    fn due_unit(&mut self, id: EntityId, now: u64, wait: u64) -> bool {
        self.walks.retain(|_, next| *next > now);
        if self.walks.contains_key(&id) {
            return false;
        }
        self.walks.insert(id, now + wait);
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        // The server takes a hundred a second; what is beyond that is said again next time.
        if turn.sent >= 48 {
            return;
        }
        turn.sent += 1;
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
                        if let Ask::Raze(id) = ask
                            && *result == CommandResult::RejectedInvalidTarget
                            && turn.world.building(id).is_some_and(|b| b.visible)
                            && let Some(owner) = self.known.get(&id).map(|k| k.owner)
                        {
                            self.bury(turn, owner, id);
                        }
                        self.refused(ask, *result, now, hz);
                    }
                }
                Event::BuildingDestroyed { id, kind, mine, .. } => {
                    if let Some(k) = self.known.remove(id)
                        && *kind == BuildingKind::TownCenter
                        && !*mine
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
                Event::UnderAttack { tile, .. } => {
                    if self.home.is_some_and(|h| near(h, *tile, 30)) {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_goals.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
        self.dead.retain(|_, until| *until > now);
    }

    /// Three standing buildings that nobody may attack: this realm is out, and its ruins must not
    /// cost any host another step.
    fn bury(&mut self, turn: &Turn<'_>, owner: u64, id: EntityId) {
        // Bows get the same verdict for a living building that has just left our sight.
        let fresh = |at: u64| turn.now < at + 60 * turn.hz;
        if self.foes.values().any(|f| f.owner == owner && fresh(f.at))
            || self.prey.values().any(|p| p.2 == owner && fresh(p.1))
        {
            return;
        }
        let ruins = self.ruins.entry(owner).or_default();
        ruins.insert(id);
        if ruins.len() < 3 {
            return;
        }
        eprintln!("{}s realm {owner} is out", turn.world.seconds());
        self.dead.insert(owner, turn.now + 1800 * turn.hz);
        self.ruins.remove(&owner);
        let towns = self
            .known
            .values()
            .filter(|k| k.owner == owner && k.kind == BuildingKind::TownCenter);
        self.taken_towns.extend(towns.map(|k| (k.center(), turn.now)));
        self.known.retain(|_, k| k.owner != owner);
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
        match ask {
            Ask::Site(kind, tile) => {
                if result == CommandResult::RejectedNotBuildable {
                    self.no_site.insert(kind, u64::MAX);
                } else if result != CommandResult::RejectedInsufficientResources {
                    // A river bank does not change: a refused bridge stays refused.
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
                self.bad_targets.insert(id, now + if gone { 600 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Node(node) => {
                // Mostly a full tile: a gold tile takes five miners.
                self.full_nodes += 1;
                self.bad_nodes.insert(node, now + 300 * hz);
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
            let owner = self.owner_index(b.owner());
            if self.dead.contains_key(&owner) {
                continue;
            }
            let known = Known { owner, kind: b.kind(), area: b.footprint() };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
        let mut fallen = Vec::new();
        self.known.retain(|id, k| {
            let stays = seen.contains(id) || !mine.iter().any(|u| near(u.tile(), k.center(), 4));
            if !stays && k.kind == BuildingKind::TownCenter {
                fallen.push((k.center(), world.tick()));
            }
            stays
        });
        self.taken_towns.extend(fallen);
    }

    /// Counts whom the scouts and hosts see, so that the plan knows the enemy.
    pub fn watch(&mut self, turn: &Turn<'_>, soldiers: &[aoe_sdk::Unit], enemies: &[aoe_sdk::Unit]) {
        for e in enemies {
            if e.kind() == UnitKind::Villager {
                let owner = self.owner_index(e.owner());
                self.dead.remove(&owner);
                self.prey.insert(e.id(), (e.tile(), turn.now, owner));
            } else if e.is_military() && e.kind() != UnitKind::Scout {
                let owner = self.owner_index(e.owner());
                let profile = self.profile(e.kind());
                let (worth, kind, tile) = (profile.worth, e.kind(), e.tile());
                self.dead.remove(&owner);
                self.foes.insert(e.id(), Foe { owner, at: turn.now, worth, kind, tile });
                if profile.rider {
                    self.riders_met.insert(e.id(), turn.now);
                }
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.foes.retain(|id, f| now < f.at + 240 * hz && !dead.contains(id));
        self.riders_met.retain(|id, at| now < *at + 400 * hz && !dead.contains(id));
        self.prey.retain(|id, (tile, at, _)| {
            now < *at + 240 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// Enemy bowmen on foot seen in the last minutes.
    pub fn bows_seen(&mut self) -> usize {
        let kinds: Vec<UnitKind> = self.foes.values().map(|f| f.kind).collect();
        kinds
            .into_iter()
            .filter(|k| {
                let p = self.profile(*k);
                p.ranged && !p.rider && !p.siege
            })
            .count()
    }

    pub fn riders_seen(&self) -> usize {
        self.riders_met.len()
    }

    /// The army of one realm, or of the strongest one, as far as it was seen lately.
    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for f in self.foes.values() {
            *sums.entry(f.owner).or_default() += f.worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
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
