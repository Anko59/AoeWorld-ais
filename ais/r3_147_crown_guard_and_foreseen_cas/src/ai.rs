//! Crown Guard. A common census for the Castle Tide town and its field armies.
//! Local garrisons and reserves respond to incursions even in newly acquired towns.
mod boom;
mod guard;
mod colony;
mod foresight;
mod land;
mod horizon;
mod pact;
mod purse;
mod realm;
mod reckon;
mod stand;
mod start;
mod vanguard;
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
    Offer(aoe_sdk::PlayerId),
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
    towns: Vec<TileCoord>,
    roofs: Vec<EntityId>,
    /// Where those roofs stand.
    roof_tiles: Vec<TileCoord>,
    bridge_site: Option<EntityId>,
    armory: realm::Armory,
    harvest: guard::Harvest,

    owners: Vec<aoe_sdk::PlayerId>,
    asked: BTreeMap<u64, Ask>,
    bad_sites: Vec<(TileCoord, u64)>,
    no_site: BTreeMap<BuildingKind, u64>,
    bad_nodes: BTreeMap<u64, u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    bad_goals: BTreeMap<TileCoord, u64>,
    bad_techs: BTreeMap<u8, u64>,
    timers: BTreeMap<&'static str, u64>,
    refusals: BTreeMap<String, u32>,
    progress: BTreeMap<EntityId, u16>,
    idle_since: BTreeMap<EntityId, u64>,
    known: BTreeMap<EntityId, Known>,
    home_hit: u64,
    /// Where something of ours was struck last, and when.
    struck: Option<(TileCoord, u64)>,
    /// Enemies of the last glances: the window shows one place at a time, the war goes on in all.
    glimpses: BTreeMap<EntityId, (aoe_sdk::Unit, u64)>,
    /// Where the window looks.
    gaze: Option<TileCoord>,
    worker_losses: std::collections::VecDeque<(u64, TileCoord)>,
    lost: [u32; 2],
    killed: [u32; 2],
    farm_goal: usize,
    /// Against the enemies seen lately a spear does much less than a sword.
    spears_poor: bool,
    /// How many miners find a place at our camps.
    gold_room: usize,
    lode: Option<TileCoord>,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    /// Gold laid by for the Imperial Age, and when it was counted.
    nest: f64,
    nest_at: u64,
    /// Trees refused again and again: the map remembers forests that others felled.
    stumps: BTreeMap<u64, u8>,
    /// Whether any of our towns still has a forest to cut.
    timber: bool,
    /// Wild food on land and in the sea, and when it was counted.
    wild: Option<(u64, u32, u32)>,
    /// The mine nearest to the first town, and when it was looked up.
    vein: Option<(u64, Option<aoe_sdk::ResourceNode>)>,
    turns: u64,
    /// The ground under our buildings and our soldiers' kinds, as the last look at the town
    /// found them: copying every building for each marching order was the dearest thing here.
    plots: Vec<TileRect>,
    men: Vec<UnitKind>,
    /// The next forest that wants a Lumber Camp.
    grove: Option<TileCoord>,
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
    /// Hardly a tree near home and no Market yet: its 175 wood come before everything.
    tight: bool,
    /// No trees, but a Market: gold buys the wood.
    dry: bool,
    /// Who died since the last decision.
    fallen: BTreeSet<EntityId>,
    start: start::Start,
    war: war::War,
    /// Where enemy Town Centers fell, and when.
    taken_towns: Vec<(TileCoord, u64)>,
    trek: Option<colony::Trek>,
    /// The crew that raises Barracks behind the host.
    camp: Option<vanguard::Camp>,
    /// Places where no colony could be founded.
    barren: Vec<(TileCoord, u64)>,
    /// Order clocks of colonists.
    walks: BTreeMap<EntityId, u64>,
    pact: pact::Pact,
    /// How the town is run at present, and what a hand brings in a minute.
    course: Option<horizon::Course>,
    yields: [f64; 3],
    /// Where Villagers died in the last six minutes, and the places given up for it.
    graves: std::collections::VecDeque<(u64, TileCoord)>,
    deadly: Vec<(TileCoord, u64)>,
}

pub fn new() -> impl Player {
    Ai::default()
}

/// One pass over each of the SDK's owned lists. The war turn can skip copying
/// production queues and read just the handful of defended buildings by ID.
struct Census {
    units: Vec<aoe_sdk::Unit>,
    foes: Vec<aoe_sdk::Unit>,
    animals: Vec<aoe_sdk::Animal>,
    buildings: Vec<aoe_sdk::Building>,
    count: [usize; 256],
    done: [usize; 256],
    studying: [bool; 256],
    boats: usize,
}

impl Census {
    fn read(world: &World, town: bool) -> Self {
        let buildings = if town { world.my_buildings(None) } else { Vec::new() };
        let mut count = [0; 256];
        let mut done = count;
        let mut studying = [false; 256];
        for b in &buildings {
            let at = b.kind() as u8 as usize;
            count[at] += 1;
            done[at] += usize::from(b.complete());
            for tech in b.state.queued_technologies() {
                studying[tech as u8 as usize] = true;
            }
        }
        let units = world.my_units(None);
        let boats = units.iter().filter(|u| u.kind() == UnitKind::FishingShip).count();
        let mut foes = world.visible_enemies();
        if world.diplomacy().is_some_and(|d| d.seats.iter()
            .any(|s| s.stance == aoe_sdk::DiplomaticStance::Neutral)) {
            foes.extend(world.visible_neutrals());
        }
        Self { units, foes, buildings, animals: world.animals(), count, done, studying, boats }
    }
}

/// One decision: the world, where orders go, and what is left to spend.
pub struct Turn<'a> {
    view: &'a Census,
    age: aoe_sdk::Age,
    recruited: bool,
    first_ram: Option<EntityId>,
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
        let base = self.world.civilisation().map_or_else(
            || aoe_sdk::rules::tech_cost(tech),
            |c| c.tech_cost(tech, &self.research),
        );
        // What the neighbours know already is cheaper for us; the parents saved for the full price.
        let known = self.world.economy().and_then(|e| {
            e.state.research_discounts.iter().find(|d| d.tech == tech).map(|d| d.percent)
        });
        known.map_or(base, |percent| aoe_sdk::diffused_price(base, percent))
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
        self.turns += 1;
        // Town and war both twice a second while there are few people; a grown realm takes turns.
        let early = world.seconds() < 900 || u64::from(economy.population()) < 420;
        let town = early || self.turns % 2 == 1 || self.home.is_none();
        let mut census = Census::read(world, town);
        self.piece_together(&mut census.foes, events, world.tick(), hz);
        let mut turn = Turn {
            view: &census,
            age: economy.age(),
            recruited: false,
            first_ram: None,
            world,
            orders,
            bank: economy.stockpile(),
            research: economy.researched().collect(),
            sent: 0,
            refunded: false,
            now: world.tick(),
            hz,
        };
        if town {
            self.towns.clear();
            self.roofs.clear();
            self.roof_tiles.clear();
            self.bridge_site = None;
            for b in &census.buildings {
                if b.kind() == BuildingKind::Bridge && !b.complete() {
                    self.bridge_site = Some(b.id());
                }
                if !b.complete() { continue; }
                if b.kind() == BuildingKind::TownCenter {
                    self.towns.push(b.center());
                }
                if matches!(b.kind(), BuildingKind::Castle | BuildingKind::TownCenter) {
                    self.roofs.push(b.id());
                    self.roof_tiles.push(b.center());
                }
            }
            if self.home.is_none_or(|h| !self.towns.contains(&h)) {
                self.home = self.towns.first().copied().or(self.home)
                    .or_else(|| census.units.first().map(|u| u.tile()));
            }
        }
        self.learn(&turn, events);
        self.run_pact(&mut turn);
        let fighting = self.war.alarm_now(turn.now, hz) > 0.0 || self.war.engaged;
        let war = early || !town || fighting || turn.now < self.pact.breach || !self.worker_losses.is_empty();
        if war && self.due("map", turn.now, if fighting { 4 } else { 10 } * hz) {
            self.remember(world, &census.units);
        }
        if town {
            self.run_realm(&mut turn, &economy);
        }
        if war {
            self.run_war(&mut turn);
        }
        if town && self.due("report", turn.now, 300 * hz) {
            self.report(&turn, &economy);
        }
    }
}

impl Ai {
    fn report(&mut self, turn: &Turn<'_>, economy: &aoe_sdk::Economy) {
        let world = turn.world;
        let s = economy.stockpile();
        let count = |k: BuildingKind| turn.view.count[k as u8 as usize];
        eprintln!(
            "{}m {:?} pop {}/{} v{} f{} w{} g{} s{} tc{} barracks{} income {:?} farms {}/{} smith {} market {} lumber {} mine {} room {} castle {}",
            world.seconds() / 60,
            economy.age(),
            economy.population(),
            economy.population_cap(),
            turn.view.units.iter().filter(|u| u.kind() == UnitKind::Villager).count(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            count(BuildingKind::TownCenter),
            count(BuildingKind::Barracks),
            economy.state.recent_deliveries,
            count(BuildingKind::Farm),
            self.farm_goal,
            count(BuildingKind::Blacksmith),
            count(BuildingKind::Market),
            count(BuildingKind::LumberCamp),
            count(BuildingKind::MiningCamp),
            self.gold_room,
            count(BuildingKind::Castle),
        );
        eprintln!(
            "    course {:?} yields {:.0?} friends {} deadly {:?}",
            self.course, self.yields, self.pact.friends, self.deadly
        );
        eprintln!(
            "    known {} lost v{} s{} killed v{} s{} {} {} refused {:?}",
            self.known.len(),
            self.lost[0],
            self.lost[1],
            self.killed[0],
            self.killed[1],
            self.war.describe(),
            self.start.describe(),
            self.refusals
        );
        self.refusals.clear();
    }

    /// Adds the enemies of the last glances to those in the window. A host outside it saw nobody,
    /// and its men got marching orders in the middle of their fight. Whoever is not where the
    /// window looks now has gone.
    fn piece_together(
        &mut self,
        foes: &mut Vec<aoe_sdk::Unit>,
        events: &[Event],
        now: u64,
        hz: u64,
    ) {
        for event in events {
            if let Event::UnitDied { id, .. } = event {
                self.glimpses.remove(id);
            }
        }
        for foe in foes.iter() {
            self.glimpses.insert(foe.id(), (*foe, now));
        }
        let gaze = self.gaze;
        self.glimpses.retain(|_, (foe, at)| {
            let (tile, seen) = (foe.tile(), *at == now);
            // The window reaches 64 tiles and may stay up to 12 beside the place asked for.
            let shown = gaze
                .is_some_and(|g| (g.x - tile.x).abs() < 51 && (g.y - tile.y).abs() < 51);
            seen || !shown && now < *at + 9 * hz
        });
        foes.extend(self.glimpses.values().filter(|(_, at)| *at != now).map(|(foe, _)| *foe));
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

    fn due_unit(&mut self, id: EntityId, now: u64, wait: u64) -> bool {
        if self.walks.contains_key(&id) {
            return false;
        }
        self.walks.insert(id, now + wait);
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 90 {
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
                    let fine = *result == CommandResult::Accepted;
                    match self.asked.remove(sequence) {
                        Some(Ask::Offer(seat)) => self.verdict(seat, fine),
                        Some(ask) if !fine => self.refused(ask, *result, now, hz),
                        _ => {}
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
                Event::UnitDied { id, mine, kind, tile, .. } => {
                    self.fallen.insert(*id);
                    let side = usize::from(*kind != UnitKind::Villager);
                    if *mine {
                        self.lost[side] += 1;
                        if side == 0 {
                            self.worker_losses.push_back((now, *tile));
                            self.graves.push_back((now, *tile));
                        }
                    } else {
                        self.killed[side] += 1;
                    }
                }
                Event::UnderAttack { tile, attacker, .. } => {
                    let animal = attacker
                        .is_some_and(|id| turn.view.animals.iter().any(|a| a.id == id));
                    if !animal && self.home.is_some_and(|h| near(h, *tile, 30)) {
                        self.home_hit = now;
                    }
                    if !animal && self.towns.iter().any(|t| near(*t, *tile, 26)) {
                        self.struck = Some((*tile, now));
                    }
                }
                _ => {}
            }
        }
        while self.worker_losses.front().is_some_and(|(t, _)| now > t + 90 * hz) {
            self.worker_losses.pop_front();
        }
        while self.graves.front().is_some_and(|(t, _)| now > t + 360 * hz) {
            self.graves.pop_front();
        }
        self.walks.retain(|_, next| *next > now);
        self.deadly.retain(|(_, until)| *until > now);
        self.bad_nodes.retain(|_, until| *until > now);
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
            Ask::Offer(_) => format!("offer {result:?}"),
        };
        *self.refusals.entry(name).or_insert(0) += 1;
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
                self.bad_targets.insert(id, now + if gone { 600 } else { 20 } * hz);
                if gone {
                    self.known.remove(&id);
                }
            }
            Ask::Node(node) => {
                // Mostly a full tile or a busy pathfinder, not a bad node.
                let mut retry = 120;
                if result == CommandResult::RejectedInvalidResource {
                    let strikes = self.stumps.entry(node).or_insert(0);
                    *strikes = strikes.saturating_add(1);
                    retry = if *strikes >= 3 { 900 } else { 45 };
                }
                self.bad_nodes.insert(node, now + retry * hz);
            }
            Ask::Study(tech) => {
                self.bad_techs.insert(tech as u8, now + 40 * hz);
            }
            Ask::Goal(tile) => {
                self.bad_goals.insert(tile, now + 60 * hz);
            }
            Ask::Other("autoscout") if result == CommandResult::RejectedWrongUnitKind => {
                self.war.no_auto = true;
            }
            Ask::Other(_) | Ask::Offer(_) => {}
        }
    }

    fn owner_index(&mut self, player: aoe_sdk::PlayerId) -> u64 {
        if let Some(at) = self.owners.iter().position(|p| *p == player) {
            return at as u64;
        }
        self.owners.push(player);
        self.owners.len() as u64 - 1
    }

    fn remember(&mut self, world: &World, mine: &[aoe_sdk::Unit]) {
        self.spare_friends(world);
        let long = world.tick() + 100 * u64::from(world.tick_hz());
        let mut seen = BTreeSet::new();
        for b in world.known_enemy_buildings() {
            seen.insert(b.id());
            if self.bad_targets.get(&b.id()).is_some_and(|t| *t > long) {
                continue;
            }
            let known =
                Known { owner: self.owner_index(b.owner()), kind: b.kind(), area: b.footprint() };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.

        let mut fallen = Vec::new();
        self.known.retain(|id, k| {
            let stays = seen.contains(id)
                || (world.building(*id).is_none()
                    && !mine.iter().any(|u| near(u.tile(), k.center(), 5)));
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
        let mut taken: Vec<TileRect> = self
            .plots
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

/// An enemy to reckon with. `can_auto_scout` is true for every rider, Knights too: only in the
/// first quarter hour, before anybody has a Knight, does a lone rider mean a scout.
pub fn dangerous(world: &World, e: &aoe_sdk::Unit) -> bool {
    (e.is_military() || e.kind() == UnitKind::Scout && world.seconds() >= 1200)
        && !(e.state.can_auto_scout && world.seconds() < 900)
}

/// The public table is built anew on every question.
pub fn table() -> &'static [aoe_sdk::rules::Technology] {
    static ROWS: std::sync::OnceLock<Vec<aoe_sdk::rules::Technology>> = std::sync::OnceLock::new();
    ROWS.get_or_init(aoe_sdk::rules::technologies)
}

/// What keeps a realm in the game.
pub fn trains(kind: BuildingKind) -> bool {
    use BuildingKind as B;
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
            | B::Wonder
    )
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
