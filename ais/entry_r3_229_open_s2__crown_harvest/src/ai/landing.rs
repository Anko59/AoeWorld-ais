//! The landing. Whoever has cleared his own shore owns an army without an enemy: in the recorded sea
//! games 1,700 men stood about for an hour while towns of eighty soldiers lived across the water.
//! Here the sea is charted from what is explored, transports look at foreign coasts, one great wave
//! goes ashore out of reach of the forts, a shuttle feeds it, and settlers raise Barracks behind it.
//! Without an enemy beyond the water, or without a sea, nothing of this ever starts.
use super::{Ai, Ask, Turn, around, gap, near, trains};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U,
    UnitTask, Visibility, World, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};

type Cell = (i32, i32);

const SIDES: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
/// Water of fewer tiles is a lake or a river: no ship is worth its wood there.
const BROAD: usize = 3500;
/// Nobody ever sees the last tiles before the end of the map.
const RIM: i32 = 4;
const SEATS: usize = 5;
const FLEET: usize = 12;

fn cell(t: TileCoord) -> Cell {
    (t.x.div_euclid(6), t.y.div_euclid(6))
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// One body of water as far as it is explored.
#[derive(Default)]
struct Chart {
    seen: HashSet<Cell>,
    queue: VecDeque<TileCoord>,
    /// Water beside country nobody has seen.
    edge: Vec<TileCoord>,
    /// The sea in blocks of six tiles: which neighbours a ship can reach, and a tile inside.
    links: BTreeMap<Cell, (u8, TileCoord)>,
    /// Dry ground and the water beside it, one pair for each small piece of coast.
    shore: Vec<(TileCoord, TileCoord)>,
    coves: HashSet<Cell>,
}

impl Chart {
    fn broad(&self) -> bool {
        self.seen.len() >= BROAD
    }

    fn holds(&self, t: TileCoord, reach: i32) -> bool {
        (-reach..=reach)
            .any(|x| (-reach..=reach).any(|y| self.seen.contains(&(t.x + x, t.y + y))))
    }

    /// Follows the water a few hundred tiles further.
    fn flood(&mut self, world: &World, mut steps: usize) {
        let (w, h) = world.map_size();
        while steps > 0
            && let Some(t) = self.queue.pop_front()
        {
            steps -= 1;
            let own = cell(t);
            let middle = TileCoord::new(own.0 * 6 + 3, own.1 * 6 + 3);
            let block = self.links.entry(own).or_insert((0, t));
            if distance_squared(t, middle) < distance_squared(block.1, middle) {
                block.1 = t;
            }
            let mut open = false;
            for (d, (x, y)) in SIDES.iter().enumerate() {
                let n = TileCoord::new(t.x + x, t.y + y);
                if n.x < RIM || n.y < RIM || n.x >= w - RIM || n.y >= h - RIM {
                    continue;
                }
                if world.visibility(n) == Visibility::Unexplored {
                    open = true;
                } else if world.known_water(n) {
                    if cell(n) != own
                        && let Some(block) = self.links.get_mut(&own)
                    {
                        block.0 |= 1 << d;
                    }
                    if self.seen.insert((n.x, n.y)) {
                        self.queue.push_back(n);
                    }
                } else if world.land_known(n)
                    && self.coves.insert((n.x.div_euclid(3), n.y.div_euclid(3)))
                {
                    self.shore.push((n, t));
                }
            }
            if open {
                self.edge.push(t);
            }
        }
    }

    /// Edges whose far side has been seen since are followed further.
    fn refresh(&mut self, world: &World) {
        let (w, h) = world.map_size();
        let edge = std::mem::take(&mut self.edge);
        for t in edge {
            let open = SIDES.iter().any(|(x, y)| {
                let n = TileCoord::new(t.x + x, t.y + y);
                n.x >= RIM
                    && n.y >= RIM
                    && n.x < w - RIM
                    && n.y < h - RIM
                    && world.visibility(n) == Visibility::Unexplored
            });
            if open {
                self.edge.push(t);
            } else {
                self.queue.push_back(t);
            }
        }
    }

    /// The block of a ship, or one beside it.
    fn block(&self, t: TileCoord) -> Option<Cell> {
        let c = cell(t);
        if self.links.contains_key(&c) {
            return Some(c);
        }
        (-1..=1)
            .flat_map(|x| (-1..=1).map(move |y| (c.0 + x, c.1 + y)))
            .find(|n| self.links.contains_key(n))
    }

    /// How many blocks each block is away from `goal` by water.
    fn field(&self, goal: TileCoord) -> HashMap<Cell, u32> {
        let mut far = HashMap::new();
        let Some(start) = self.block(goal) else { return far };
        far.insert(start, 0);
        let mut queue = VecDeque::from([start]);
        while let Some(c) = queue.pop_front() {
            let d = far[&c];
            let mask = self.links.get(&c).map_or(0, |b| b.0);
            for (i, (x, y)) in SIDES.iter().enumerate() {
                let n = (c.0 + x, c.1 + y);
                if mask & (1 << i) != 0 && self.links.contains_key(&n) && !far.contains_key(&n) {
                    far.insert(n, d + 1);
                    queue.push_back(n);
                }
            }
        }
        far
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    Idle,
    Scout(TileCoord),
    /// The ship and its men go to the bank.
    Fetch,
    Loading,
    Ready,
    Sailing,
    Landing,
    /// Home again with the men still aboard.
    Back,
}

struct Ship {
    stage: Stage,
    since: u64,
    asked: u64,
    crew: Vec<EntityId>,
    tries: usize,
}

impl Ship {
    fn turn_to(&mut self, stage: Stage, now: u64) {
        self.stage = stage;
        self.since = now;
        self.asked = 0;
        self.tries = 0;
    }
}

/// One landing: where, against what, and how it goes.
struct Landing {
    beach: TileCoord,
    water: TileCoord,
    target: Option<EntityId>,
    started: u64,
    /// When the first wave left.
    sailed: Option<u64>,
    last: u64,
    landed: usize,
    /// The last moment when an enemy was known on that shore.
    foe: u64,
}

#[derive(Clone, Copy)]
struct Look {
    far: bool,
    isle: bool,
    first: u64,
    at: u64,
}

#[derive(Default)]
pub struct Sea {
    chart: Chart,
    /// Where the chart began, and springs that proved to be ponds.
    spring: Option<(TileCoord, u64)>,
    ponds: Vec<(TileCoord, u64)>,
    looks: BTreeMap<EntityId, Look>,
    /// The last moment when an enemy was known whom we can walk to.
    walkable: u64,
    landlocked: bool,
    needed: bool,
    scouting: u64,
    fields: BTreeMap<Cell, (u64, HashMap<Cell, u32>)>,
    ships: BTreeMap<EntityId, Ship>,
    pub failed: BTreeSet<EntityId>,
    bank: Option<(TileCoord, TileCoord)>,
    bad_banks: Vec<(TileCoord, u64)>,
    landing: Option<Landing>,
    bad_beaches: Vec<(TileCoord, u64)>,
    /// Soldiers who have a seat in a ship.
    booked: BTreeSet<EntityId>,
    /// Villagers with a seat or already over there.
    pub settlers: BTreeSet<EntityId>,
    pioneers: BTreeSet<EntityId>,
    pub ashore: BTreeSet<EntityId>,
    /// Men left on a shore that is won.
    garrison: BTreeSet<EntityId>,
    /// What the view should visit.
    eyes: Vec<TileCoord>,
    total: usize,
}

impl Sea {
    pub fn is_far(&self, id: EntityId) -> bool {
        self.looks.get(&id).is_some_and(|l| l.far)
    }

    /// Whether the men ashore can get at it.
    pub fn on_isle(&self, id: EntityId) -> bool {
        self.looks.get(&id).is_some_and(|l| l.isle)
            || self.landing.as_ref().is_some_and(|l| l.target == Some(id))
    }

    pub fn beach(&self) -> Option<TileCoord> {
        self.landing.as_ref().map(|l| l.beach)
    }

    /// No order of the war for them.
    pub fn away(&self, id: EntityId) -> bool {
        self.booked.contains(&id) || self.garrison.contains(&id)
    }

    /// The army waits for the ships: nobody is left whom it could walk to.
    pub fn holding(&self) -> bool {
        self.landlocked && self.landing.is_some()
    }

    pub fn wants_wood(&self) -> bool {
        self.needed && self.chart.broad()
    }

    pub fn eye(&self, tick: usize) -> Option<TileCoord> {
        if self.eyes.is_empty() { None } else { Some(self.eyes[tick % self.eyes.len()]) }
    }

    pub fn describe(&self) -> String {
        let far = self.looks.values().filter(|l| l.far).count();
        let stages: Vec<String> = self
            .ships
            .values()
            .map(|s| format!("{:?}/{}", s.stage, s.crew.len()))
            .collect();
        format!(
            "sea needed {} locked {} water {} coast {} edge {} far {far} landing {:?} landed {} ashore {} settlers {} ships {}",
            self.needed,
            self.landlocked,
            self.chart.seen.len(),
            self.chart.shore.len(),
            self.chart.edge.len(),
            self.landing.as_ref().map(|l| (l.beach, l.landed)),
            self.total,
            self.ashore.len(),
            self.settlers.len(),
            stages.join(" ")
        )
    }

    /// The next tile on the way by water, about thirty tiles ahead.
    fn course(&mut self, from: TileCoord, goal: TileCoord, now: u64, hz: u64) -> TileCoord {
        if near(from, goal, 22) {
            return goal;
        }
        let Some(key) = self.chart.block(goal) else { return goal };
        if self.fields.get(&key).is_none_or(|(at, _)| now > at + 60 * hz) {
            if self.fields.len() > 8 {
                self.fields.clear();
            }
            let field = self.chart.field(goal);
            self.fields.insert(key, (now, field));
        }
        let (Some(mut c), Some((_, field))) = (self.chart.block(from), self.fields.get(&key))
        else {
            return goal;
        };
        for _ in 0..5 {
            let Some(d) = field.get(&c).copied().filter(|d| *d > 0) else { break };
            let mask = self.chart.links.get(&c).map_or(0, |b| b.0);
            let next = SIDES
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, (x, y))| (c.0 + x, c.1 + y))
                .find(|n| field.get(n).is_some_and(|e| *e < d));
            let Some(next) = next else { break };
            c = next;
        }
        self.chart.links.get(&c).map_or(goal, |b| b.1)
    }
}

impl Ai {
    pub fn run_sea(&mut self, turn: &mut Turn<'_>) {
        let Some(home) = self.home else { return };
        let mut sea = std::mem::take(&mut self.sea);
        self.sea_step(turn, home, &mut sea);
        self.sea = sea;
    }

    fn sea_step(&mut self, turn: &mut Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        self.sort_foes(turn, home, sea);
        let soldiers = self.men.len();
        let targets = self.known.iter().any(|(id, k)| trains(k.kind) && sea.is_far(*id));
        sea.landlocked = now > sea.walkable + 90 * hz;
        let was = sea.needed;
        sea.needed = soldiers >= if was { 40 } else { 60 }
            && (sea.landlocked || soldiers >= 120)
            && (targets || sea.landlocked && self.has_strangers());
        if sea.needed && !was {
            sea.scouting = now;
        }
        if !sea.needed && sea.ships.is_empty() && sea.landing.is_none() && sea.ashore.is_empty() {
            return;
        }
        self.survey_sea(turn, home, sea);

        let units = world.my_units(None);
        let alive: BTreeMap<EntityId, Unit> = units.iter().map(|u| (u.id(), *u)).collect();
        sea.ashore.retain(|id| alive.contains_key(id));
        sea.garrison.retain(|id| alive.contains_key(id));
        sea.pioneers.retain(|id| alive.contains_key(id));
        if let Some(beach) = sea.beach() {
            if world.land_reachable(home, beach) {
                // A bridge or an unknown road: it was the same shore after all.
                eprintln!("{}s the beach {beach:?} can be walked to", world.seconds());
                sea.landing = None;
                sea.ashore.clear();
                sea.pioneers.clear();
            } else if sea.total > 0 && self.due("muster ashore", now, 5 * hz) {
                // Whoever is trained over there belongs to the men over there.
                for u in &units {
                    if u.is_military()
                        && !sea.booked.contains(&u.id())
                        && !world.land_reachable(home, u.tile())
                        && world.land_reachable(beach, u.tile())
                    {
                        sea.garrison.remove(&u.id());
                        sea.ashore.insert(u.id());
                    }
                }
            }
        }
        let fleet: Vec<Unit> =
            units.iter().filter(|u| u.kind() == U::TransportShip).copied().collect();
        sea.ships.retain(|id, _| fleet.iter().any(|s| s.id() == *id));
        for s in &fleet {
            sea.ships.entry(s.id()).or_insert(Ship {
                stage: Stage::Idle,
                since: now,
                asked: 0,
                crew: Vec::new(),
                tries: 0,
            });
        }
        self.pick_bank(turn, home, sea);
        self.judge(turn, home, sea);
        if sea.landing.is_none() && sea.needed && self.due("beach", now, 4 * hz) {
            self.pick_beach(turn, home, sea);
        }
        self.sail(turn, home, sea, &fleet, &alive);

        sea.booked.clear();
        // Whoever is aboard is on no list of units: he stays what he was when he boarded.
        let before = std::mem::replace(&mut sea.settlers, sea.pioneers.clone());
        for id in sea.ships.values().flat_map(|s| s.crew.iter()) {
            if alive.get(id).map_or(before.contains(id), |u| u.kind() == U::Villager) {
                sea.settlers.insert(*id);
            } else {
                sea.booked.insert(*id);
            }
        }
        sea.failed.clear();
        sea.eyes.clear();
        let mut lead = None;
        for s in &fleet {
            match sea.ships.get(&s.id()).map(|r| r.stage) {
                Some(Stage::Scout(_)) => sea.eyes.push(s.tile()),
                Some(Stage::Sailing | Stage::Landing) => lead = Some(s.tile()),
                _ => {}
            }
        }
        sea.eyes.extend(lead);
        if !sea.ashore.is_empty() {
            sea.eyes.extend(sea.beach());
        }
    }

    /// Which enemy buildings nobody can walk to. A few at each look; the answers are kept.
    fn sort_foes(&mut self, turn: &Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        sea.looks.retain(|id, _| self.known.contains_key(id));
        let beach = sea.beach();
        let mut spent = 0;
        for (id, k) in &self.known {
            if k.kind.is_wall() || k.kind.is_gate() || matches!(k.kind, B::Farm | B::Road | B::Bridge)
            {
                continue;
            }
            let old = sea.looks.get(id).copied();
            if old.is_some_and(|l| now < l.at + 45 * hz) {
                continue;
            }
            if spent >= 4 {
                break;
            }
            spent += 1;
            let at = k.center();
            let first = old.map_or(now, |l| l.first);
            let mut far = !super::land::approach(turn, home, at);
            if far {
                // Only a bank at the water is the end of the road. Unseen ground is none (24
                // buildings once counted as overseas that hosts walked to later), and a narrow
                // river gets its bridge first.
                let bank = world.land_frontier(home, at);
                far = bank.is_some_and(|bank| {
                    let round = |reach: i32, what: &dyn Fn(TileCoord) -> bool| {
                        (-reach..=reach).any(|x| {
                            (-reach..=reach)
                                .any(|y| what(TileCoord::new(bank.x + x, bank.y + y)))
                        })
                    };
                    round(3, &|t| world.known_water(t))
                        && (now > first + 900 * hz
                            || !round(2, &|t| world.visibility(t) == Visibility::Unexplored))
                        && (now > first + 420 * hz || world.find_bridge_site(bank, at).is_none())
                });
            }
            let isle = far && beach.is_some_and(|b| super::land::approach(turn, b, at));
            sea.looks.insert(*id, Look { far, isle, first, at: now });
        }
        let walkable = self.known.iter().any(|(id, k)| {
            trains(k.kind) && !sea.is_far(*id) && !self.bad_target(*id)
        });
        if walkable || sea.walkable == 0 {
            sea.walkable = now;
        }
    }

    fn survey_sea(&mut self, turn: &Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        sea.ponds.retain(|(_, until)| *until > now);
        if sea.spring.is_none() {
            if !self.due("spring", now, 6 * hz) {
                return;
            }
            let mut places = vec![home];
            for b in world.my_complete_buildings(Some(B::TownCenter)).iter().take(5) {
                places.push(b.center());
            }
            let mut best: Option<(i64, TileCoord)> = None;
            for p in places {
                for x in -22..=22 {
                    for y in -22..=22 {
                        let t = TileCoord::new(p.x + x * 4, p.y + y * 4);
                        let d = distance_squared(t, home);
                        if best.is_none_or(|(b, _)| d < b)
                            && world.known_water(t)
                            && !sea.ponds.iter().any(|(q, _)| near(*q, t, 14))
                        {
                            best = Some((d, t));
                        }
                    }
                }
            }
            if let Some((_, t)) = best {
                sea.spring = Some((t, now));
                sea.chart = Chart::default();
                sea.chart.seen.insert((t.x, t.y));
                sea.chart.queue.push_back(t);
            }
            return;
        }
        sea.chart.flood(world, 500);
        if self.due("edges", now, 5 * hz) {
            sea.chart.refresh(world);
        }
        if let Some((t, at)) = sea.spring
            && !sea.chart.broad()
            && sea.chart.queue.is_empty()
            && now > at + 12 * hz
        {
            sea.ponds.push((t, now + 420 * hz));
            sea.spring = None;
        }
    }

    /// Where the men board: near the Dock, on ground we can walk to.
    fn pick_bank(&mut self, turn: &Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let (now, hz) = (turn.now, turn.hz);
        sea.bad_banks.retain(|(_, until)| *until > now);
        if sea.bank.is_some() && !self.due("bank", now, 120 * hz)
            || sea.ships.values().any(|s| !matches!(s.stage, Stage::Idle | Stage::Scout(_)))
                && sea.bank.is_some()
        {
            return;
        }
        let world = turn.world;
        let docks = world.my_complete_buildings(Some(B::Dock));
        let Some(port) = docks.iter().map(Building::center).find(|d| sea.chart.holds(*d, 4)) else {
            return;
        };
        let mut pairs: Vec<(i64, TileCoord, TileCoord)> = sea
            .chart
            .shore
            .iter()
            .filter(|(p, _)| near(*p, port, 40) && !near(*p, port, 3))
            .filter(|(p, _)| !sea.bad_banks.iter().any(|(b, _)| near(*b, *p, 4)))
            .map(|(p, q)| (distance_squared(*p, port), *p, *q))
            .collect();
        pairs.sort_unstable();
        sea.bank = pairs
            .into_iter()
            .take(60)
            .find(|(_, p, _)| {
                world.land_reachable(home, *p)
                    && !self.plots.iter().any(|r| r.contains(*p))
                    && open_ground(world, *p) >= 16
            })
            .map(|(_, p, q)| (p, q));
    }

    /// Whether the landing goes on.
    fn judge(&mut self, turn: &Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let (now, hz) = (turn.now, turn.hz);
        sea.bad_beaches.retain(|(_, until)| *until > now);
        let foe = self.known.iter().any(|(id, k)| trains(k.kind) && sea.on_isle(*id));
        let Some(l) = sea.landing.as_mut() else { return };
        if foe {
            l.foe = now;
        }
        let lost = l.landed >= 10 && sea.ashore.len() < 4 && now > l.last + 60 * hz;
        let late = l.landed == 0 && now > l.started + 660 * hz;
        let won = l.landed > 0 && now > l.foe + 240 * hz && now > l.last + 120 * hz;
        if !(lost || late || won) {
            return;
        }
        eprintln!(
            "{}s landing at {:?} ends: lost {lost} late {late} won {won}, {} landed",
            turn.world.seconds(),
            l.beach,
            l.landed
        );
        sea.bad_beaches.push((l.beach, now + if won { 1800 } else { 900 } * hz));
        sea.landing = None;
        let ashore = std::mem::take(&mut sea.ashore);
        sea.garrison.extend(ashore);
        sea.pioneers.clear();
        sea.scouting = now;
        for s in sea.ships.values_mut() {
            match s.stage {
                Stage::Idle | Stage::Scout(_) => {}
                Stage::Fetch => {
                    s.crew.clear();
                    s.turn_to(Stage::Idle, now);
                }
                _ => s.turn_to(Stage::Back, now),
            }
        }
        let _ = home;
    }

    /// A shore a short march from what hurts most, out of reach of every known fort.
    fn pick_beach(&mut self, turn: &Turn<'_>, home: TileCoord, sea: &mut Sea) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let Some((bank, bank_water)) = sea.bank else { return };
        let forts: Vec<TileCoord> =
            self.known.values().filter(|k| fort(k.kind)).map(super::Known::center).collect();
        // What each realm over there has to defend itself with.
        let mut prey: Vec<(f64, EntityId, TileCoord)> = Vec::new();
        for (id, k) in self.known.iter().filter(|(id, k)| {
            trains(k.kind) && sea.is_far(**id) && !self.bad_target(**id)
        }) {
            let castles = self
                .known
                .values()
                .filter(|o| o.kind == B::Castle && near(o.center(), k.center(), 22))
                .count();
            let prize = if k.kind == B::TownCenter { -30.0 } else { 0.0 };
            let score = prize
                + castles as f64 * 18.0
                + self.foe_strength(Some(k.owner)).min(200.0) * 0.4
                + gap(k.center(), bank) * 0.25;
            prey.push((score, *id, k.center()));
        }
        prey.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        prey.truncate(12);
        // Nothing found although the whole coast was looked at: men ashore see more than ships.
        let blind = prey.is_empty();
        let looked = sea.chart.queue.is_empty()
            && sea.ships.values().any(|s| matches!(s.stage, Stage::Scout(_) | Stage::Idle))
            && (sea.chart.edge.len() < 4 || now > sea.scouting + 480 * hz);
        if blind && !looked {
            return;
        }
        let field = sea.chart.field(bank_water);
        let mut spots: Vec<(i64, TileCoord, TileCoord, Option<EntityId>)> = Vec::new();
        for (p, q) in &sea.chart.shore {
            if near(*p, bank, 14)
                || sea.bad_beaches.iter().any(|(b, _)| near(*b, *p, if blind { 45 } else { 16 }))
                || forts.iter().any(|f| near(*f, *p, 13))
            {
                continue;
            }
            let Some(way) = field.get(&cell(*q)) else { continue };
            let way = i64::from(*way);
            if blind {
                spots.push((way * 6, *p, *q, None));
                continue;
            }
            let best = prey
                .iter()
                .filter(|(_, _, at)| near(*at, *p, 55))
                .map(|(s, id, at)| ((s + (gap(*at, *p) - 20.0).abs() * 2.5) as i64, *id))
                .min();
            if let Some((score, id)) = best {
                spots.push((score + way, *p, *q, Some(id)));
            }
        }
        spots.sort_unstable();
        let mut loose = None;
        for (_, p, q, target) in spots.into_iter().take(70) {
            if world.land_reachable(home, p) || open_ground(world, p) < 14 {
                continue;
            }
            let at = target.and_then(|id| self.known.get(&id)).map(super::Known::center);
            if at.is_none_or(|at| super::land::approach(turn, p, at)) {
                loose = Some((p, q, target));
                break;
            }
            // The road inland was never seen: better than no landing.
            loose = loose.or(Some((p, q, target)));
        }
        let Some((beach, water, target)) = loose else { return };
        eprintln!(
            "{}s landing planned at {beach:?} against {:?}, from {bank:?}",
            world.seconds(),
            target.and_then(|id| self.known.get(&id))
        );
        sea.landing = Some(Landing {
            beach,
            water,
            target,
            started: now,
            sailed: None,
            last: now,
            landed: 0,
            foe: now,
        });
        for l in sea.looks.values_mut() {
            l.at = l.at.min(now.saturating_sub(40 * hz));
        }
    }

    /// Every ship by itself, but the first wave together.
    fn sail(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        sea: &mut Sea,
        fleet: &[Unit],
        alive: &BTreeMap<EntityId, Unit>,
    ) {
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let raided = self.war.alarm_now(now, hz) > 0.35 * self.men.len() as f64;
        let mut ships = std::mem::take(&mut sea.ships);

        // --- Who may go: not those who fight at home while there is a war at home.
        let mut pool: Vec<Unit> = Vec::new();
        let mut hands: Vec<Unit> = Vec::new();
        let hiring = ships.values().any(|s| s.stage == Stage::Idle);
        if let (Some(_), Some((bank, _)), true, false) = (&sea.landing, sea.bank, hiring, raided) {
            let seated: BTreeSet<EntityId> =
                ships.values().flat_map(|s| s.crew.iter().copied()).collect();
            for u in alive.values() {
                if seated.contains(&u.id()) || sea.garrison.contains(&u.id()) {
                    continue;
                }
                if u.kind() == U::Villager {
                    if !sea.pioneers.contains(&u.id())
                        && !matches!(
                            u.state.task,
                            UnitTask::Building | UnitTask::Seeding | UnitTask::Farming
                        )
                        && near(u.tile(), bank, 60)
                    {
                        hands.push(*u);
                    }
                } else if u.is_military()
                    && u.kind() != U::Scout
                    && Some(u.id()) != self.war.spy
                    && !sea.ashore.contains(&u.id())
                    && !self.war.entering.contains_key(&u.id())
                    && !self.profile(u.kind()).naval
                    && u.health() > 0.5
                    && (sea.landlocked || !self.war.marches(u.id()))
                {
                    pool.push(*u);
                }
            }
            pool.retain(|u| world.land_reachable(home, u.tile()));
            hands.retain(|u| world.land_reachable(home, u.tile()));
            pool.sort_by_key(|u| (distance_squared(u.tile(), bank), u.id()));
            hands.sort_by_key(|u| (distance_squared(u.tile(), bank), u.id()));
            let abroad = sea.ashore.len() + seated.len();
            let all = self.men.len();
            let most = if sea.landlocked { all * 7 / 10 } else { all * 35 / 100 };
            let stay = (all / 6).max(12);
            let free = most.saturating_sub(abroad).min(pool.len().saturating_sub(stay));
            // The nearest ones stay in front; rams are taken from the whole list.
            let rams: Vec<Unit> =
                pool.iter().filter(|u| self.profile(u.kind()).siege).copied().collect();
            let mut picked: Vec<Unit> = rams.into_iter().take(4).collect();
            let men: Vec<Unit> = pool
                .iter()
                .filter(|u| !picked.iter().any(|r| r.id() == u.id()))
                .copied()
                .take(free.saturating_sub(picked.len()))
                .collect();
            if free < 4 {
                picked.clear();
            }
            picked.extend(men);
            pool = picked;
        }
        let mut rams: VecDeque<Unit> = VecDeque::new();
        let mut men: VecDeque<Unit> = VecDeque::new();
        for u in pool {
            if self.profile(u.kind()).siege { rams.push_back(u) } else { men.push_back(u) }
        }

        // --- The first wave leaves together.
        let ready: usize = fleet
            .iter()
            .filter(|s| ships.get(&s.id()).is_some_and(|r| r.stage == Stage::Ready))
            .map(|s| usize::from(s.cargo_count()))
            .sum();
        let waited = ships
            .values()
            .filter(|s| s.stage == Stage::Ready)
            .map(|s| now.saturating_sub(s.since))
            .max()
            .unwrap_or(0);
        let coming = ships.values().any(|s| matches!(s.stage, Stage::Fetch | Stage::Loading));
        if let Some(l) = sea.landing.as_mut()
            && l.sailed.is_none()
            && (ready >= 50
                || ready >= 25 && (!coming && waited > 25 * hz || waited > 110 * hz)
                || ready >= 10 && waited > 240 * hz)
        {
            l.sailed = Some(now);
            eprintln!("{}s the fleet sails with {ready} men to {:?}", world.seconds(), l.beach);
        }

        let mut scouts = ships.values().filter(|s| matches!(s.stage, Stage::Scout(_))).count();
        for (n, s) in fleet.iter().enumerate() {
            let id = s.id();
            let Some(mut ship) = ships.remove(&id) else { continue };
            let cargo = usize::from(s.cargo_count());
            let at = s.tile();
            let failed = sea.failed.contains(&id);
            let plan = sea.landing.as_ref().map(|l| (l.beach, l.water, l.sailed, l.landed));
            match ship.stage {
                Stage::Idle => {
                    if cargo > 0 {
                        ship.turn_to(Stage::Back, now);
                    } else if plan.is_some() && sea.bank.is_some() {
                        let first = plan.is_some_and(|p| p.3 == 0);
                        let settle = !first
                            && sea.ashore.len() >= 12
                            && sea.pioneers.len() < 6
                            && !ships.values().any(|o| {
                                o.crew.iter().any(|c| {
                                    sea.settlers.contains(c)
                                        || alive.get(c).is_some_and(|u| u.kind() == U::Villager)
                                })
                            });
                        let mut crew: Vec<EntityId> = Vec::new();
                        if settle && hands.len() >= SEATS {
                            crew.extend(hands.drain(..SEATS).map(|u| u.id()));
                        } else if men.len() + 1 >= SEATS {
                            crew.extend(rams.pop_front().map(|u| u.id()));
                            while crew.len() < SEATS
                                && let Some(u) = men.pop_front()
                            {
                                crew.push(u.id());
                            }
                        }
                        if !crew.is_empty() {
                            ship.crew = crew;
                            ship.turn_to(Stage::Fetch, now);
                        }
                    } else if sea.needed
                        && plan.is_none()
                        && scouts < 3
                        && let Some(to) = self.far_edge(turn, sea, at, &ships)
                    {
                        scouts += 1;
                        ship.turn_to(Stage::Scout(to), now);
                    }
                }
                Stage::Scout(to) => {
                    if plan.is_some() || !sea.needed {
                        ship.turn_to(Stage::Idle, now);
                    } else if near(at, to, 5) || now > ship.since + 150 * hz || ship.tries > 5 {
                        match self.far_edge(turn, sea, at, &ships) {
                            Some(next) => ship.turn_to(Stage::Scout(next), now),
                            None => ship.turn_to(Stage::Idle, now),
                        }
                    } else {
                        self.steer(turn, sea, s, &mut ship, to, failed);
                    }
                }
                Stage::Fetch => {
                    ship.crew.retain(|c| alive.contains_key(c));
                    let Some((bank, water)) = sea.bank else {
                        ship.crew.clear();
                        ship.turn_to(Stage::Idle, now);
                        ships.insert(id, ship);
                        continue;
                    };
                    let here = near(at, water, 9);
                    if !here {
                        self.steer(turn, sea, s, &mut ship, water, failed);
                    }
                    let close: Vec<EntityId> = ship
                        .crew
                        .iter()
                        .filter(|c| alive.get(c).is_some_and(|u| near(u.tile(), bank, 13)))
                        .copied()
                        .collect();
                    let walking: Vec<EntityId> =
                        ship.crew.iter().filter(|c| !close.contains(c)).copied().collect();
                    let long = now > ship.since + 130 * hz;
                    if here && !close.is_empty() && (walking.is_empty() || long) {
                        ship.crew = close.clone();
                        ship.turn_to(Stage::Loading, now);
                        ship.asked = now;
                        let order = Order::Load { units: close, transport: id };
                        self.send(turn, order, Ask::Ship(id));
                    } else if ship.crew.is_empty() || raided && plan.is_some_and(|p| p.2.is_none())
                        || now > ship.since + 200 * hz
                    {
                        ship.crew.clear();
                        ship.turn_to(Stage::Idle, now);
                    } else if !walking.is_empty()
                        && self.due_unit(walking[0], now, 9 * hz)
                    {
                        let to = self.standable(world, bank);
                        let order = Order::FormationMove {
                            units: walking,
                            formation: Formation::Box,
                            to,
                            queued: false,
                            attack_move: false,
                        };
                        self.send(turn, order, Ask::Goal(to));
                    }
                }
                Stage::Loading => {
                    if cargo >= ship.crew.len() || cargo == SEATS {
                        ship.turn_to(Stage::Ready, now);
                    } else if failed || now > ship.asked + 22 * hz {
                        ship.tries += 1;
                        ship.asked = now;
                        let left: Vec<EntityId> = ship
                            .crew
                            .iter()
                            .filter(|c| alive.contains_key(c))
                            .take(SEATS - cargo)
                            .copied()
                            .collect();
                        if ship.tries > 3 || left.is_empty() {
                            if cargo > 0 {
                                // Those who never came aboard are free again.
                                ship.crew.retain(|c| !alive.contains_key(c));
                                ship.turn_to(Stage::Ready, now);
                            } else {
                                if let Some((bank, _)) = sea.bank.take() {
                                    sea.bad_banks.push((bank, now + 300 * hz));
                                }
                                eprintln!("{}s nobody boards at {at:?}", world.seconds());
                                ship.crew.clear();
                                ship.turn_to(Stage::Idle, now);
                            }
                        } else {
                            let order = Order::Load { units: left, transport: id };
                            self.send(turn, order, Ask::Ship(id));
                        }
                    }
                }
                Stage::Ready => match plan {
                    _ if cargo == 0 => {
                        ship.crew.clear();
                        ship.turn_to(Stage::Idle, now);
                    }
                    None => ship.turn_to(Stage::Back, now),
                    Some((_, _, Some(_), _)) => ship.turn_to(Stage::Sailing, now),
                    Some(_) => {}
                },
                Stage::Sailing => {
                    let Some((_, water, _, _)) = plan else {
                        ship.turn_to(Stage::Back, now);
                        ships.insert(id, ship);
                        continue;
                    };
                    if near(at, water, 9) || now > ship.since + 420 * hz {
                        ship.turn_to(Stage::Landing, now);
                    } else {
                        self.steer(turn, sea, s, &mut ship, water, failed);
                    }
                }
                Stage::Landing | Stage::Back => {
                    let back = ship.stage == Stage::Back;
                    let place = if back { sea.bank } else { plan.map(|p| (p.0, p.1)) };
                    let Some((dry, water)) = place else {
                        if !back {
                            ship.turn_to(Stage::Back, now);
                        }
                        ships.insert(id, ship);
                        continue;
                    };
                    if cargo == 0 {
                        if !back && let Some(l) = sea.landing.as_mut() {
                            let mut men = 0;
                            for c in &ship.crew {
                                match alive.get(c) {
                                    Some(u) if u.kind() == U::Villager => {
                                        sea.pioneers.insert(*c);
                                    }
                                    Some(_) => {
                                        men += 1;
                                        sea.ashore.insert(*c);
                                    }
                                    None => {}
                                }
                            }
                            if l.landed == 0 {
                                eprintln!("{}s first men ashore at {at:?}", world.seconds());
                            }
                            l.landed += ship.crew.len();
                            l.last = now;
                            sea.total += men;
                        }
                        ship.crew.clear();
                        ship.turn_to(Stage::Idle, now);
                    } else if back && !near(at, water, 9) {
                        self.steer(turn, sea, s, &mut ship, water, failed);
                    } else if failed || now > ship.asked + 14 * hz {
                        // Beside each other, and somewhere else after each refusal.
                        let mut spots: Vec<TileCoord> = sea
                            .chart
                            .shore
                            .iter()
                            .map(|(p, _)| *p)
                            .filter(|p| near(*p, dry, 9) && world.land_reachable(dry, *p))
                            .collect();
                        spots.sort_by_key(|p| (distance_squared(*p, dry), *p));
                        spots.truncate(8);
                        let to = if spots.is_empty() {
                            dry
                        } else {
                            spots[(n + ship.tries) % spots.len()]
                        };
                        ship.tries += 1;
                        ship.asked = now;
                        if !back && ship.tries > 14 {
                            ship.turn_to(Stage::Back, now);
                        } else {
                            self.send(turn, Order::Unload { transport: id, to }, Ask::Ship(id));
                        }
                    }
                }
            }
            ships.insert(id, ship);
        }
        sea.ships = ships;
    }

    /// One leg by water. Moving ships are left alone for a while.
    fn steer(
        &mut self,
        turn: &mut Turn<'_>,
        sea: &mut Sea,
        s: &Unit,
        ship: &mut Ship,
        goal: TileCoord,
        failed: bool,
    ) {
        let wait = if s.idle() { 2 } else { 9 };
        if !failed && ship.asked > 0 && turn.now < ship.asked + wait * turn.hz {
            return;
        }
        let mut to = sea.course(s.tile(), goal, turn.now, turn.hz);
        if failed {
            ship.tries += 1;
            // Another ship lies there, or the way is too long: a tile near by.
            let d = SIDES[ship.tries % 4];
            let other = TileCoord::new(to.x + d.0 * 2, to.y + d.1 * 2);
            if sea.chart.seen.contains(&(other.x, other.y)) {
                to = other;
            }
        }
        ship.asked = turn.now;
        self.send(turn, Order::Move { unit: s.id(), to }, Ask::Ship(s.id()));
    }

    /// The nearest unseen water that no other scout is after.
    fn far_edge(
        &mut self,
        turn: &Turn<'_>,
        sea: &Sea,
        from: TileCoord,
        others: &BTreeMap<EntityId, Ship>,
    ) -> Option<TileCoord> {
        let taken: Vec<TileCoord> = others
            .values()
            .filter_map(|s| if let Stage::Scout(t) = s.stage { Some(t) } else { None })
            .collect();
        let field = sea.chart.field(from);
        let step = (sea.chart.edge.len() / 400).max(1);
        // Foreign shores are worth more than the open sea and than our own coast.
        let home = self.home.unwrap_or(from);
        let _ = turn;
        sea.chart
            .edge
            .iter()
            .step_by(step)
            .filter_map(|t| field.get(&cell(*t)).map(|d| (i64::from(*d) * 6, *t)))
            .filter(|(_, t)| !near(*t, from, 4))
            .map(|(d, t)| {
                let crowd = taken.iter().filter(|o| near(**o, t, 45)).count() as i64 * 200;
                let own = (90 - gap(t, home) as i64).max(0);
                (d + crowd + own, t)
            })
            .min()
            .map(|(_, t)| t)
    }

    /// Docks and transports, paid before the next recruits while the army has nobody to fight.
    pub fn shipyard(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.sea.needed || !self.sea.chart.broad() {
            return;
        }
        let world = turn.world;
        let docks: Vec<&Building> = buildings
            .iter()
            .filter(|b| b.kind() == B::Dock && self.sea.chart.holds(b.center(), 4))
            .collect();
        let wanted = if self.sea.landlocked && self.sea.landing.is_some() { 2 } else { 1 };
        if docks.len() < wanted
            && docks.iter().all(|d| d.complete())
            && self.due("dock", turn.now, 8 * turn.hz)
        {
            let mut shores: Vec<(i64, TileCoord)> = self
                .sea
                .chart
                .shore
                .iter()
                .map(|(p, _)| (distance_squared(*p, home), *p))
                .filter(|(_, p)| docks.iter().all(|d| !near(d.center(), *p, 7)))
                .filter(|(_, p)| !self.bad_sites.iter().any(|(b, _)| near(*b, *p, 3)))
                .collect();
            shores.sort_unstable();
            let at = shores
                .into_iter()
                .take(120)
                .map(|(_, p)| p)
                .find(|p| world.land_reachable(home, *p));
            if let Some(at) = at {
                self.build(turn, B::Dock, at, 7, 5, villagers, busy);
            }
        }
        let queued: usize = docks
            .iter()
            .map(|d| d.state.queued_units().filter(|k| *k == U::TransportShip).count())
            .sum();
        let mut have = self.sea.ships.len() + queued;
        let goal = if self.sea.landing.is_none() {
            2
        } else if self.sea.landlocked {
            FLEET.min(self.men.len() / 8).max(5)
        } else {
            (self.men.len() * 35 / 500).clamp(5, 8)
        };
        for d in docks.iter().filter(|d| d.complete()) {
            if have < goal && d.state.production_queue.len() < 2 {
                let cost = turn.unit_cost(U::TransportShip);
                if turn.pay(cost) {
                    have += 1;
                    let order = Order::Train { building: d.id(), kind: U::TransportShip };
                    self.send(turn, order, Ask::Other("transport"));
                } else {
                    turn.save(cost);
                }
            }
        }
    }

    /// The settlers behind the beach: Barracks first, then a town whose Villagers go on alone.
    pub fn outpost(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        let Some(beach) = self.sea.beach() else { return };
        let crew: Vec<Unit> = villagers
            .iter()
            .filter(|v| self.sea.pioneers.contains(&v.id()))
            .copied()
            .collect();
        if crew.is_empty() {
            return;
        }
        busy.extend(crew.iter().map(Unit::id));
        let world = turn.world;
        let local: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                near(b.center(), beach, 34) && super::land::approach(turn, beach, b.center())
            })
            .collect();
        if local.iter().any(|b| b.kind() == B::TownCenter && b.complete()) {
            // From here on it is a town like any other.
            self.sea.pioneers.clear();
            return;
        }
        if let Some(open) = local.iter().find(|b| !b.complete()) {
            let idle: Vec<EntityId> = crew
                .iter()
                .filter(|v| v.state.task != UnitTask::Building)
                .map(Unit::id)
                .collect();
            if !idle.is_empty() && self.due("outpost hands", turn.now, 6 * turn.hz) {
                let order = Order::Construct { builders: idle, building: open.id() };
                self.send(turn, order, Ask::Other("outpost"));
            }
            return;
        }
        let has = |kind: B| local.iter().filter(|b| b.kind() == kind).count();
        for (kind, wanted) in
            [(B::Barracks, 1), (B::TownCenter, 1), (B::SiegeWorkshop, 1), (B::Barracks, 3)]
        {
            if has(kind) >= wanted
                || world.civilisation().is_some_and(|c| !c.building_available(kind))
            {
                continue;
            }
            let cost = turn.building_cost(kind);
            if kind == B::TownCenter && turn.bank.stone < cost.stone {
                continue;
            }
            let mut hired = BTreeSet::new();
            self.build(turn, kind, beach, 14, 5, &crew, &mut hired);
            break;
        }
    }
}

/// How many of the 49 tiles round a landing place are dry and known.
fn open_ground(world: &World, p: TileCoord) -> usize {
    if !world.resources_in(None, around(p, 0)).is_empty() {
        return 0;
    }
    (-3..=3)
        .flat_map(|x| (-3..=3).map(move |y| TileCoord::new(p.x + x, p.y + y)))
        .filter(|t| world.land_known(*t) && !world.known_water(*t))
        .count()
}
