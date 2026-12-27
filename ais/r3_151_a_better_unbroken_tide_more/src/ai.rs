//! Reckoned Tide. The swordsmen of Unbroken Tide (r3_118), but nothing is started that was not
//! played through on paper first: the economy ten minutes ahead with the Imperial Age and new towns
//! in the plan (outlook), every march and the empty town behind it (foresight), every raid at every
//! town (war, shelter). And a refusal is booked on the hand that got it (hands).
mod boom;
mod colony;
mod foresight;
mod hands;
mod land;
mod outlook;
mod pact;
mod plat;
mod purse;
mod realm;
mod reckon;
mod shelter;
mod start;
mod war;

use aoe_sdk::{
    BuildingKind, CommandResult, EntityId, Event, Order, PlayerId, Stockpile, Tech, TileCoord,
    TileRect, UnitKind, World, distance_squared,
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
    Seat(PlayerId),
    Roof(EntityId),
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
        middle(self.area)
    }
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    owners: Vec<PlayerId>,
    /// Every other seat of the match, as the roll call found them.
    seats: BTreeSet<PlayerId>,
    pact: pact::Pact,
    hands: hands::Hands,
    shelter: shelter::Shelter,
    /// How the town is run for now, and what a hand brought in a minute lately.
    course: Option<outlook::Course>,
    yields: [f64; 3],
    /// Food and gold that the great steel of the last age still costs.
    steel_due: [f64; 2],
    /// Our complete Town Centers and Castles.
    roofs: Vec<EntityId>,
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
    worker_losses: std::collections::VecDeque<(u64, TileCoord)>,
    lost: [u32; 2],
    killed: [u32; 2],
    farm_goal: usize,
    /// How many miners find a place at our camps.
    gold_room: usize,
    lode: Option<TileCoord>,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    /// Trees refused again and again: the map remembers forests that others felled.
    stumps: BTreeMap<u64, u8>,
    /// How many hands were sent after each animal: some are never caught.
    chases: BTreeMap<EntityId, u32>,
    timber: bool,
    /// Wild food on land and in the sea, and when it was counted.
    wild: Option<(u64, u32, u32)>,
    vein: Option<(u64, Option<aoe_sdk::ResourceNode>)>,
    turns: u64,
    /// The ground under our buildings and our soldiers' kinds, as the town last saw them.
    plots: Vec<TileRect>,
    plats: plat::Plats,
    men: Vec<UnitKind>,
    grove: Option<TileCoord>,
    /// Since when no House finds a place although the town is full and can pay for one.
    boxed_since: u64,
    boxed: bool,
    spans: usize,
    barren_since: u64,
    escapes: u32,
    starving: bool,
    lean: bool,
    woodless: bool,
    /// Hardly a tree near home and no Market yet: its 175 wood come before everything.
    tight: bool,
    /// No trees, but a Market: gold buys the wood.
    dry: bool,
    fallen: BTreeSet<EntityId>,
    start: start::Start,
    war: war::War,
    /// Where enemy Town Centers fell, and when.
    taken_towns: Vec<(TileCoord, u64)>,
    trek: Option<colony::Trek>,
    /// The crew that raises Barracks behind the host.
    camp: Option<colony::Trek>,
    /// Places where no colony could be founded.
    barren: Vec<(TileCoord, u64)>,
    walks: BTreeMap<EntityId, u64>,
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
        let Some(economy) = world.economy() else { return };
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
        self.turns += 1;
        let early = world.seconds() < 900;
        let war = self.turns % 2 == 0;
        let grown = self.men.len() >= 120 && self.plots.len() >= 200;
        if early || (!war && !(grown && self.turns % 4 == 3)) {
            self.run_realm(&mut turn, &economy);
        }
        if early || war {
            if early || self.turns % 4 == 0 {
                self.remember(world);
                self.spare_friends(world);
            }
            self.run_war(&mut turn);
        }
        self.run_pact(&mut turn);
        if self.due("report", turn.now, 300 * hz) {
            self.report(&turn, &economy);
        }
    }
}

impl Ai {
    /// Rivals nobody of ours has ever seen.
    pub fn unmet(&self) -> usize {
        self.seats.iter().filter(|s| !self.owners.contains(s)).count()
    }

    fn report(&mut self, turn: &Turn<'_>, economy: &aoe_sdk::Economy) {
        let world = turn.world;
        let s = economy.stockpile();
        let count = |k| world.my_buildings(Some(k)).len();
        eprintln!(
            "{}m {:?} pop {}/{} v{} men {} f{} w{} g{} s{} tc{} barracks{} income {:?} farms {}/{} lumber {} mine {} castle {}",
            world.seconds() / 60,
            economy.age(),
            economy.population(),
            economy.population_cap(),
            world.my_units(Some(UnitKind::Villager)).len(),
            self.men.len(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            count(BuildingKind::TownCenter),
            count(BuildingKind::Barracks),
            economy.state.recent_deliveries,
            count(BuildingKind::Farm),
            self.farm_goal,
            count(BuildingKind::LumberCamp),
            count(BuildingKind::MiningCamp),
            count(BuildingKind::Castle),
        );
        eprintln!(
            "    seats {} unmet {} known {} lost v{} s{} killed v{} s{} {} {} refused {:?}",
            self.seats.len(),
            self.unmet(),
            self.known.len(),
            self.lost[0],
            self.lost[1],
            self.killed[0],
            self.killed[1],
            self.war.describe(),
            self.start.describe(),
            self.refusals
        );
        eprintln!(
            "    friends {} course {:?} yields {:.0?} gather sent {} refused {} spared {} freed {}",
            self.pact.friends,
            self.course,
            self.yields,
            self.hands.sent,
            self.hands.refused,
            self.hands.spared,
            self.hands.freed
        );
        let lacking: Vec<Tech> =
            realm::GREAT_STEEL.into_iter().filter(|t| self.lacks(turn, *t)).collect();
        eprintln!("    steel due {:?} our people lack {lacking:?}", self.steel_due);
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

    fn due_unit(&mut self, id: EntityId, now: u64, wait: u64) -> bool {
        self.walks.retain(|_, next| *next > now);
        if self.walks.contains_key(&id) {
            return false;
        }
        self.walks.insert(id, now + wait);
        true
    }

    fn send(&mut self, turn: &mut Turn<'_>, order: Order, ask: Ask) {
        if turn.sent >= 49 || !self.may_gather(&order, turn.now) {
            return;
        }
        turn.sent += 1;
        let gather = match &order {
            Order::Gather { unit, resource } => Some((*unit, *resource)),
            _ => None,
        };
        // 4,569 accepted hunts of one animal once kept thirteen Villagers off nine fields (r3_108).
        if let Order::Hunt { units, animal } = &order {
            let tries = self.chases.entry(*animal).or_insert(0);
            *tries += units.len() as u32;
            if *tries > 150 {
                *tries = 0;
                self.bad_targets.insert(*animal, turn.now + 1800 * turn.hz);
            }
        }
        let site = match &order {
            Order::Build { builders, origin, .. } => Some((builders.clone(), *origin)),
            _ => None,
        };
        let sequence = turn.orders.send(order);
        self.asked.insert(sequence, ask);
        if let Some((builders, origin)) = site {
            self.booked_site(sequence, builders, origin);
        }
        if let Some((unit, node)) = gather {
            self.booked(sequence, unit, node);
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
                    let Some(ask) = self.asked.remove(sequence) else { continue };
                    if *result != CommandResult::Accepted {
                        self.refused(ask, *result, now, hz);
                    } else if let Ask::Seat(seat) = ask {
                        self.seats.insert(seat);
                    }
                    // After `refused`: it takes back what was blamed on the tree.
                    self.gather_verdict(*sequence, *result, now, hz);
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
                        }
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
        while self.worker_losses.front().is_some_and(|(t, _)| now > t + 90 * hz) {
            self.worker_losses.pop_front();
        }
        self.bad_nodes.retain(|_, until| *until > now);
        self.bad_targets.retain(|_, until| *until > now);
        self.bad_goals.retain(|_, until| *until > now);
        self.bad_techs.retain(|_, until| *until > now);
        self.bad_sites.retain(|(_, until)| *until > now);
    }

    fn refused(&mut self, ask: Ask, result: CommandResult, now: u64, hz: u64) {
        let name = match &ask {
            Ask::Seat(_) => return,
            Ask::Site(kind, _) => format!("{kind:?} {result:?}"),
            Ask::Study(tech) => format!("{tech:?} {result:?}"),
            Ask::Other(what) => format!("{what} {result:?}"),
            Ask::Foe(_) => format!("attack {result:?}"),
            Ask::Raze(_) => format!("raze {result:?}"),
            Ask::Node(_) => format!("gather {result:?}"),
            Ask::Animal(_) => format!("hunt {result:?}"),
            Ask::Goal(_) => format!("march {result:?}"),
            Ask::Roof(_) => format!("roof {result:?}"),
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
            Ask::Roof(roof) => self.roof_refused(roof, result, now, hz),
            Ask::Other("autoscout") if result == CommandResult::RejectedWrongUnitKind => {
                self.war.no_auto = true;
            }
            Ask::Other(_) | Ask::Seat(_) => {}
        }
    }

    fn owner_index(&mut self, player: PlayerId) -> u64 {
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
            let known =
                Known { owner: self.owner_index(b.owner()), kind: b.kind(), area: b.footprint() };
            self.known.insert(b.id(), known);
        }
        // Standing beside a remembered building that is not there: it is gone.
        let mine = world.my_units(None);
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

/// An enemy to reckon with. `can_auto_scout` is true for every rider, Knights too: only in the
/// first quarter hour, before anybody has a Knight, does a lone rider mean a scout.
pub fn dangerous(world: &World, e: &aoe_sdk::Unit) -> bool {
    e.is_military() && !(e.state.can_auto_scout && world.seconds() < 900)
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

pub fn middle(area: TileRect) -> TileCoord {
    TileCoord::new((area.min.x + area.max.x) / 2, (area.min.y + area.max.y) / 2)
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
