//! Hill Holder. Every hit seen is a match between two tiles that tells which one lies higher; from
//! these matches the AI learns the ground (`ground.rs`) and fights for it: guards and hosts take the
//! slope before contact, stand above a town until its army has come out, and then push to its last
//! building. The town and the hosts come from Storm and Tide (r3_087, r3_109).
mod army;
mod colony;
mod ground;
mod land;
mod pack;
mod plat;
mod town;
mod vanguard;
mod volley;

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
    Finish(EntityId),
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

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    /// Sites that we ourselves think nobody gets to, for one kind of building.
    doubts: Vec<(BuildingKind, TileCoord, u64)>,
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    walks: BTreeMap<EntityId, u64>,
    /// Villagers on their way to a job of ours, and until when nobody else may call them.
    jobs: BTreeMap<EntityId, u64>,
    /// How often an animal was asked for, and the food it had then: some stand behind water.
    chased: BTreeMap<EntityId, (u32, u16)>,
    /// Foundations nobody can walk to.
    stranded: BTreeMap<EntityId, u32>,
    refusals: BTreeMap<String, u32>,
    progress: BTreeMap<EntityId, u16>,
    idle_since: BTreeMap<EntityId, u64>,
    known: BTreeMap<EntityId, Known>,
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
    /// The last blow anywhere on our land.
    hit_at: Option<(TileCoord, u64)>,
    lost: [u32; 2],
    killed: [u32; 2],
    farm_goal: usize,
    /// The crew that raises schools behind the biggest host.
    camp: Option<vanguard::Camp>,
    /// Hardly any food comes in and the larder is empty.
    starving: bool,
    fed_at: u64,
    /// Hardly any wood comes in and none is left.
    woodless: bool,
    /// The one building the town is stuck without, and since when its wood is awaited.
    owed: Option<(BuildingKind, u64)>,
    /// Debts that could not be paid in time: until when the next one has its turn.
    waived: BTreeMap<BuildingKind, u64>,
    /// Where Villagers of ours were killed lately.
    graves: Vec<(TileCoord, u64)>,
    fallen: BTreeSet<EntityId>,
    war: army::War,
    pack: pack::Pack,
    bows: volley::Bows,
    land: land::Land,
    /// How high the tiles lie, as far as the hits have told.
    ground: ground::Ground,
    /// The footprints of our own buildings but bridges, as the town last read them.
    walls: Vec<TileRect>,
    /// Enemy buildings that shoot, and how far.
    forts: Vec<(TileCoord, i32)>,
    /// Who was sent to build by which order, and who cannot get out of where he stands.
    gangs: BTreeMap<u64, Vec<EntityId>>,
    stuck: BTreeMap<EntityId, u64>,
    plats: plat::Plats,
    beat: u64,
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
    /// Everybody of ours and every enemy in sight: the world is asked once.
    pub units: std::rc::Rc<Vec<aoe_sdk::Unit>>,
    pub enemies: std::rc::Rc<Vec<aoe_sdk::Unit>>,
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
            units: std::rc::Rc::new(world.my_units(None)),
            enemies: std::rc::Rc::new(world.visible_enemies()),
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
            self.home = turn.units.first().map(|u| u.tile());
        }
        self.learn(&turn, events);
        self.ground.watch(&turn);
        self.beat += 1;
        if self.beat % 4 == 1 {
            self.remember(world);
        }
        // Bows first: a step back that comes late is a dead Archer.
        self.volleys(&mut turn);
        // Town and war take turns: each asks the world for everything, and neither has anything
        // new to say twice a second.
        let early = world.seconds() < 240;
        if early || self.beat % 2 == 0 {
            self.run_realm(&mut turn, &economy);
        }
        if early || self.beat % 2 == 1 {
            self.run_war(&mut turn);
        }
        if self.due("report", turn.now, 300 * hz) {
            self.report(&turn, &economy);
        }
    }
}

impl Ai {
    fn report(&mut self, turn: &Turn<'_>, economy: &aoe_sdk::Economy) {
        let world = turn.world;
        let s = economy.stockpile();
        let count = |k| world.my_buildings(Some(k)).len();
        eprintln!(
            "HILL {}m {:?} pop {}/{} f{} w{} g{} s{} tc{} range{} barracks{} castle{} lumber{} mine{} farm{}/{} owed {:?} income {:?} known {} dead {} lost v{} s{} killed v{} s{} {} | {} steps {} | {} | refused {:?}",
            world.seconds() / 60,
            economy.age(),
            economy.population(),
            economy.population_cap(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            count(BuildingKind::TownCenter),
            count(BuildingKind::ArcheryRange),
            count(BuildingKind::Barracks),
            count(BuildingKind::Castle),
            count(BuildingKind::LumberCamp),
            count(BuildingKind::MiningCamp),
            count(BuildingKind::Farm),
            self.farm_goal,
            self.owed.map(|(kind, _)| kind),
            economy.state.recent_deliveries,
            self.known.len(),
            self.dead.len(),
            self.lost[0],
            self.lost[1],
            self.killed[0],
            self.killed[1],
            self.war.describe(),
            self.pack.describe(),
            self.bows.steps,
            self.ground.describe(),
            self.refusals
        );
        self.refusals.clear();
    }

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
        let gang = match &order {
            Order::Build { builders, .. } | Order::Construct { builders, .. } => {
                Some(builders.clone())
            }
            _ => None,
        };
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
        if let Some(gang) = gang {
            self.gangs.insert(sequence, gang);
        }
    }

    /// Counts the hunts of one animal; after a dozen without a bite it is left alone.
    fn chase(&mut self, id: EntityId, food: u16, now: u64, hz: u64) {
        let entry = self.chased.entry(id).or_insert((0, food));
        if entry.1 != food {
            *entry = (0, food);
        }
        entry.0 += 1;
        if entry.0 > 12 {
            self.chased.remove(&id);
            self.bad_targets.insert(id, now + 900 * hz);
        }
    }

    fn bad_target(&self, id: EntityId) -> bool {
        self.bad_targets.contains_key(&id)
    }

    fn learn(&mut self, turn: &Turn<'_>, events: &[Event]) {
        let (now, hz) = (turn.now, turn.hz);
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    // Whoever is shut in is often the nearest, and was chosen again for ever.
                    if let Some(gang) = self.gangs.remove(sequence)
                        && *result == CommandResult::RejectedUnreachable
                    {
                        for id in gang {
                            self.stuck.insert(id, now + 90 * hz);
                        }
                    }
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
                Event::UnitDied { id, mine, kind, tile, .. } => {
                    self.fallen.insert(*id);
                    if *mine && *kind == UnitKind::Villager {
                        self.graves.push((*tile, now + 200 * hz));
                    }
                    let side = usize::from(*kind != UnitKind::Villager);
                    if *mine {
                        self.lost[side] += 1;
                    } else {
                        self.killed[side] += 1;
                    }
                }
                Event::UnderAttack { tile, .. } => {
                    if self.war.bases.iter().chain(self.home.iter()).any(|b| near(*b, *tile, 40)) {
                        self.hit_at = Some((*tile, now));
                    }
                    if self.home.is_some_and(|h| near(h, *tile, 30)) {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        self.jobs.retain(|_, until| *until > now);
        self.stuck.retain(|_, until| *until > now);
        self.graves.retain(|(_, until)| *until > now);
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
        if self.pack.foes.values().any(|f| f.owner == owner && fresh(f.at))
            || self.pack.prey.values().any(|p| p.2 == owner && fresh(p.1))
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
            Ask::Finish(_) => format!("construct {result:?}"),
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
                // Mostly a full tile, and full only for the moment.
                let far = result == CommandResult::RejectedUnreachable;
                self.bad_nodes.insert(node, now + if far { 300 } else { 45 } * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 40 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Finish(id) => {
                if result == CommandResult::RejectedUnreachable {
                    *self.stranded.entry(id).or_insert(0) += 1;
                }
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
            self.known.insert(b.id(), Known { owner, kind: b.kind(), area: b.footprint() });
        }
        // Standing beside a remembered building that is not there: it is gone.
        // Our people by cells of eight tiles; a crowd sees no more than some of it.
        let mut mine: BTreeMap<(i32, i32), Vec<TileCoord>> = BTreeMap::new();
        for u in world.my_units(None) {
            let t = u.tile();
            let cell = mine.entry((t.x.div_euclid(8), t.y.div_euclid(8))).or_default();
            if cell.len() < 6 {
                cell.push(t);
            }
        }
        let beside = |at: TileCoord| {
            let (cx, cy) = (at.x.div_euclid(8), at.y.div_euclid(8));
            (cy - 1..=cy + 1).any(|y| {
                (cx - 1..=cx + 1)
                    .any(|x| mine.get(&(x, y)).is_some_and(|c| c.iter().any(|t| near(*t, at, 4))))
            })
        };
        let mut fallen = Vec::new();
        self.known.retain(|id, k| {
            let stays = seen.contains(id) || !beside(k.center());
            if !stays && k.kind == BuildingKind::TownCenter {
                fallen.push((k.center(), world.tick()));
            }
            stays
        });
        self.taken_towns.extend(fallen);
        self.forts = self
            .known
            .values()
            .map(|k| (k.center(), volley::arrows(k.kind)))
            .filter(|(_, reach)| *reach > 0)
            .collect();
    }

    /// The nearest tile to `tile` that a unit can stand on and the server did not refuse.
    pub fn standable(&self, world: &World, tile: TileCoord) -> TileCoord {
        let (w, h) = world.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        let area = around(tile, 9);
        let mut taken: Vec<TileRect> = self
            .walls
            .iter()
            .copied()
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
