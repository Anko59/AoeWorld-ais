//! Orchard Watch. Direct the first settlements, guard the King and campaign on several fronts.
mod watch;
mod labor;
mod patrol;
mod orchard;
mod crown;
mod grab;
mod land;
mod pact;
mod town;
mod war;

use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, Economy, EntityId, Event, Order, PlayerId,
    Stockpile, Tech, TileCoord, TileRect, Unit, UnitKind as U, World, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// What a ban is about: the first half of its key.
pub const NODE: u8 = 0;
pub const SITE: u8 = 1;
pub const FOE: u8 = 2;
pub const KIND: u8 = 3;
pub const TECH: u8 = 4;
pub const GOAL: u8 = 5;
pub const SEAT: u8 = 6;
pub const OFFER: u8 = 7;
pub const PLOTS: u8 = 8;
pub const NONE: u8 = 9;

/// The traits of a unit kind that matter here, looked up once.
#[derive(Clone, Copy)]
pub struct Trait {
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    pub rider: bool,
    pub spear: bool,
    pub worth: f64,
}

/// An enemy building we remember.
#[derive(Clone, Copy)]
pub struct Known {
    pub owner: PlayerId,
    pub kind: B,
    pub area: TileRect,
    pub royal: bool,
    pub exposed: bool,
}

impl Known {
    pub fn at(&self) -> TileCoord {
        middle(self.area)
    }
}

/// Everything read from the world, once for each decision.
pub struct View<'a> {
    pub w: &'a World,
    pub eco: &'a Economy,
    /// Seconds of game time.
    pub now: u64,
    pub techs: Vec<Tech>,
    pub b: Vec<Building>,
    // All the production and settlement planners see the same census.
    census: Vec<(usize, usize)>,
    research: u128,
    pub v: Vec<Unit>,
    pub men: Vec<Unit>,
    pub foes: Vec<Unit>,
    pub towns: Vec<TileCoord>,
    /// Villagers, those under a roof too.
    pub count: usize,
    pub home: TileCoord,
    pub age: Age,
}

impl View<'_> {
    pub fn total(&self, kind: B) -> usize {
        self.census.get(kind as usize).map_or(0, |pair|pair.0)
    }
    pub fn done(&self, kind: B) -> usize {
        self.census.get(kind as usize).map_or(0, |pair|pair.1)
    }
    pub fn can(&self, kind: B) -> bool {
        self.w.civilisation().is_none_or(|c| c.building_available(kind))
    }
    pub fn castle(&self) -> bool {
        self.age >= Age::Castle
    }
    /// Our town nearest to a place.
    pub fn hold(&self, at: TileCoord) -> TileCoord {
        self.towns
            .iter()
            .copied()
            .min_by_key(|t| (distance_squared(*t, at), *t))
            .unwrap_or(self.home)
    }
    pub fn unit_cost(&self, kind: U) -> Stockpile {
        self.w
            .civilisation()
            .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &self.techs))
    }
    /// The price with the discount for what the neighbours know already.
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        let base = self
            .w
            .civilisation()
            .map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &self.techs));
        self.eco
            .state
            .research_discounts
            .iter()
            .find(|d| d.tech == tech)
            .map_or(base, |d| aoe_sdk::diffused_price(base, d.percent))
    }
    pub fn building_cost(&self, kind: B) -> Stockpile {
        self.w
            .civilisation()
            .map_or_else(|| rules::building_cost(kind), |c| c.building_cost(kind, &self.techs))
    }
    pub fn options(&self, kind: B) -> Vec<U> {
        match self.w.civilisation() {
            Some(c) => c.training_options(kind, self.age, &self.techs),
            None => rules::training_options(kind, self.age, &self.techs),
        }
    }
    pub fn studying(&self, tech: Tech) -> bool {
        (self.research & tech.bit()) != 0
    }
    pub fn walk(&self, from: TileCoord, to: TileCoord) -> bool {
        !self.w.land_known(from) || self.w.land_reachable(from, to)
    }
    /// Whether somebody from home can stand near this place.
    pub fn approach(&self, at: TileCoord) -> bool {
        const SIDES: [(i32, i32); 8] =
            [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
        let from = self.v.first().map_or(self.home, Unit::tile);
        !self.w.land_known(from)
            || (1..=3).any(|d| {
                SIDES.iter().any(|(x, y)| {
                    self.w.land_reachable(from, TileCoord::new(at.x + x * d, at.y + y * d))
                })
            })
    }
}

/// Where orders go, and what is left to spend.
pub struct Out<'a> {
    pub orders: &'a mut Orders,
    pub bank: Stockpile,
    pub busy: BTreeSet<EntityId>,
    pub sent: usize,
}

impl Out<'_> {
    pub fn has(&self, c: Stockpile) -> bool {
        let b = self.bank;
        b.food >= c.food && b.wood >= c.wood && b.gold >= c.gold && b.stone >= c.stone
    }
    /// Put aside: whatever comes later in the list cannot touch it.
    pub fn save(&mut self, c: Stockpile) {
        self.bank.food = self.bank.food.saturating_sub(c.food);
        self.bank.wood = self.bank.wood.saturating_sub(c.wood);
        self.bank.gold = self.bank.gold.saturating_sub(c.gold);
        self.bank.stone = self.bank.stone.saturating_sub(c.stone);
    }
    pub fn pay(&mut self, c: Stockpile) -> bool {
        let ok = self.has(c);
        if ok {
            self.save(c);
        }
        ok
    }
}

#[derive(Default)]
pub struct Ai {
    home: Option<TileCoord>,
    patrol: patrol::Patrol,
    orchard: orchard::Orchard,
    court: crown::Court,
    watch: watch::Watch,
    labor: labor::Labor,
    conquered: BTreeSet<PlayerId>,
    asked: BTreeMap<u64, (u8, u64, &'static str)>,
    bans: BTreeMap<(u8, u64), u64>,
    timers: BTreeMap<&'static str, u64>,
    strikes: BTreeMap<(u8, u64), u32>,
    refusals: BTreeMap<String, u32>,
    traits: BTreeMap<u16, Trait>,
    known: BTreeMap<EntityId, Known>,
    /// Where enemy Town Centers fell, and when.
    fallen_towns: Vec<(TileCoord, u64)>,
    /// Our Villagers who died lately.
    losses: VecDeque<(u64, TileCoord)>,
    home_hit: u64,
    tally: [u32; 4],
    town: town::Town,
    land: land::Land,
    grab: grab::Grab,
    war: war::War,
    pact: pact::Pact,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let now = world.seconds();
        self.learn(world, events, now);
        self.land.pending.clear();
        let mut out = Out { orders, bank: eco.stockpile(), busy: BTreeSet::new(), sent: 0 };
        let b = world.my_buildings(None);
        let units = world.my_units(None);
        let towns: Vec<TileCoord> = b
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        // The first town is home while it stands.
        if !self.home.is_some_and(|h| towns.iter().any(|t| near(*t, h, 3)))
            && let Some(at) = towns.first().copied().or(self.home).or(units.first().map(Unit::tile))
        {
            self.home = Some(at);
        }
        let Some(home) = self.home else { return };
        let mut foes = world.visible_enemies();
        // A friend who has just turned on us is no enemy yet in the eyes of the SDK.
        foes.extend(world.visible_neutrals());
        for u in units.iter().chain(&foes) {
            self.introduce(world, u);
        }
        foes.retain(|e| !self.of(e.kind()).naval);
        self.war.name_scout(world, &units, now);
        let spy = self.war.spy;
        let hidden = b.iter().flat_map(|b| b.garrison()).filter(|g| g.kind == U::Villager).count();
        let v: Vec<Unit> = units.iter().filter(|u| u.kind() == U::Villager).copied().collect();
        let men: Vec<Unit> = units
            .iter()
            .filter(|u| {
                u.is_military()
                    && !matches!(u.kind(), U::Scout | U::King)
                    && Some(u.id()) != spy
                    && !self.of(u.kind()).naval
            })
            .copied()
            .collect();
        let mut census = vec![(0, 0); 64];
        let mut research = 0u128;
        for building in &b {
            let code = building.kind() as usize;
            if code>=census.len() {census.resize(code+1,(0,0));}
            census[code].0+=1;
            census[code].1+=usize::from(building.complete());
            for tech in building.state.queued_technologies() {research |= tech.bit();}
        }
        let mut view = View {
            census,
            research,
            w: world,
            eco: &eco,
            now,
            techs: eco.researched().collect(),
            count: v.len() + hidden,
            b,
            v,
            men,
            foes,
            towns,
            home,
            age: eco.age(),
        };
        if self.due("remember", now, if view.count>400 {10} else {6}) {
            self.remember(&view);
        }
        self.labor_phase(&view, &mut out);
        self.run_pact(&view, &mut out);
        self.crown(&view, &mut out);
        self.patrols(&mut view, &mut out);
        self.sally(&view, &mut out);
        if !self.first_village(&view, &mut out) {
            self.run_town(&view, &mut out);
        }
        self.outwatch(&mut view,&mut out);
        self.run_war(&view, &mut out);
        if !self.watch.sentries.is_empty() {
            view.men.extend(units.iter().filter(|u|self.watch.sentries.contains(&u.id())).copied());
        }
        self.seize(&view,&mut out);
        self.melee(&view, &mut out);
        self.intercept(&view, &mut out);
        if self.due("report", now, 300) {
            self.report(&view);
        }
    }
}

impl Ai {
    /// True once per `wait` seconds for each name.
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    pub fn banned(&self, what: u8, key: u64) -> bool {
        self.bans.contains_key(&(what, key))
    }

    pub fn ban(&mut self, what: u8, key: u64, until: u64) {
        let previous=self.bans.entry((what,key)).or_default();
        *previous=(*previous).max(until);
    }

    /// One order, and what a refusal of it teaches.
    pub fn send(&mut self, o: &mut Out<'_>, order: Order, name: &'static str, what: u8, key: u64) {
        if o.sent >= 90 {
            return;
        }
        o.sent += 1;
        let job = match &order {
            Order::Gather{unit,..} => Some(*unit),
            _=>None,
        };
        let number = o.orders.send(order);
        if let Some(worker)=job {self.labor.record(number,worker);}
        self.asked.insert(number, (what, key, name));
    }

    pub fn of(&self, kind: U) -> Trait {
        self.traits.get(&(kind as u16)).copied().unwrap_or(Trait {
            siege: false,
            naval: false,
            ranged: false,
            rider: false,
            spear: false,
            worth: 1.0,
        })
    }

    fn introduce(&mut self, world: &World, u: &Unit) {
        let kind = u.kind();
        if self.traits.contains_key(&(kind as u16)) {
            return;
        }
        // The public tables know nothing of foreign kinds; for our own our civilisation does.
        let ours = world.civilisation().filter(|_| u.mine);
        let p = ours.and_then(|c| c.unit_profile(kind)).unwrap_or_else(|| rules::unit_profile(kind));
        let c = ours.map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &[]));
        let price = c.food + c.wood + c.gold;
        let rider = rules::unit_counter_bonus(U::Spearman, kind) > 5;
        let ranged = p.range >= 3;
        let siege = p.siege || (p.armed && p.range == 1
            && ours.is_some_and(|c| c.has_training(B::SiegeWorkshop, |k| k == kind)));
        let edge = if siege {
            0.3
        } else if rider && !ranged && price > 90 {
            1.6
        } else {
            1.0
        };
        // Combine production price with effective hit points and damage.
        // Gold-free spears have little value in an infantry fight.
        let worth = if siege {0.44} else if p.strength>0 && price>0 {
            let material = f64::from(price) / 70.0 * edge;
            let blows = (p.strength as f64 / 600.).clamp(0.25,3.);
            material*0.36 + blows*0.64
        } else {1.0};
        let spear = p.line == U::Spearman;
        self.traits.insert(
            kind as u16,
            Trait { siege, naval: p.naval, ranged, rider, spear, worth },
        );
    }

    /// The strength of some units, the wounded for less.
    pub fn worth<'a>(&self, units: impl IntoIterator<Item = &'a Unit>) -> f64 {
        units
            .into_iter()
            .map(|u| self.of(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    fn learn(&mut self, world: &World, events: &[Event], now: u64) {
        self.bans.retain(|_, until| *until > now);
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some((what, key, name)) = self.asked.remove(sequence) {
                        if what==NODE && self.labor.result(*sequence,*result==CommandResult::Accepted,now) {continue;}
                        if matches!(what, SEAT | OFFER) {
                            let player = PlayerId(key as _);
                            if *result == CommandResult::Accepted {
                                self.pact.seats.insert(player);
                            } else if what == SEAT
                                && *result == CommandResult::RejectedInvalidTarget
                                && self.pact.seats.contains(&player)
                                && world.diplomacy().is_some_and(|d| d.truce_seconds(player) == 0)
                            {
                                // Enemy declarations outside a truce fail on defeated seats.
                                // An Ally offer can fail merely because we are at war.
                                self.remove_realm(player);
                            }
                        } else if *result != CommandResult::Accepted {
                            self.refused(what, key, name, *result, now);
                        }
                    }
                }
                Event::BuildingDestroyed { id, mine: false, .. } => self.forget(*id, now),
                Event::UnitDied { id, mine, kind, tile, .. } => {
                    self.war.dead(*id);
                    let man = usize::from(*kind != U::Villager);
                    self.tally[man + if *mine { 0 } else { 2 }] += 1;
                    if *mine && man == 0 {
                        self.losses.push_back((now, *tile));
                    }
                }
                Event::UnderAttack { tile, attacker, .. } => {
                    if self.home_hit==now || self.home.is_none_or(|h|!near(h,*tile,30)) {continue;}
                    let animal = attacker
                        .is_some_and(|id| now < 2400 && world.animals().iter().any(|a| a.id == id));
                    if !animal {
                        self.home_hit = now;
                    }
                }
                _ => {}
            }
        }
        while self.losses.front().is_some_and(|(t, _)| now > t + 90) {
            self.losses.pop_front();
        }
    }

    fn remove_realm(&mut self, player: PlayerId) {
        if self.conquered.insert(player) {
            self.known.retain(|_, k| k.owner != player);
            self.war.forgive(player);
            self.pact.seats.remove(&player);
            self.pact.homes.remove(&player);
        }
    }

    fn refused(&mut self, what: u8, key: u64, name: &'static str, r: CommandResult, now: u64) {
        *self.refusals.entry(format!("{name} {r:?}")).or_insert(0) += 1;
        let strikes = self.strikes.entry((what, key)).or_insert(0);
        *strikes += 1;
        let gone = matches!(
            r,
            CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
        );
        let wait = match what {
            NODE if *strikes >= 3 => 260,
            NODE => 45,
            SITE if name == "bridge" => 3600,
            SITE => 180,
            FOE if name == "volley" => 4,
            FOE if gone => 600,
            FOE if r == CommandResult::RejectedUnreachable => 60,
            FOE => 15,
            TECH => 40,
            GOAL => 60,
            _ => return,
        };
        if what == FOE && gone {
            self.known.retain(|id, _| u64::from(id.0) != key);
        }
        self.ban(what, key, now + wait);
    }

    fn forget(&mut self, id: EntityId, now: u64) {
        if let Some(k) = self.known.remove(&id)
            && k.kind == B::TownCenter
        {
            self.fallen_towns.push((k.at(), now));
        }
    }

    /// Own soldiers are reported even outside the camera window. Only
    /// a live view of the empty tile confirms that a building is gone.
    fn remember(&mut self, v: &View<'_>) {
        let mut seen = BTreeSet::new();
        for ev in v.w.conquests() {
            if ev.kind == aoe_sdk::ConquestKind::KingdomTaken {
                self.remove_realm(ev.loser);
            }
        }
        for b in v.w.enemy_buildings() {
            if self.conquered.contains(&b.owner()) { continue; }
            seen.insert(b.id());
            if self.bans.get(&(FOE, u64::from(b.id().0))).is_none_or(|t| *t < v.now + 300) {
                // Garrison lists are private. The founding towns are made
                // together at match start, before any new foundations.
                let first = b.kind() == B::TownCenter && (v.now < 960
                    || b.id().0 <= 3 + u32::from(b.owner().0) * 23
                    || self.known.get(&b.id()).is_some_and(|k| k.royal));
                let exposed = b.complete() && matches!(b.kind(), B::TownCenter|B::Castle)
                    && b.state.hp <= b.state.max_hp/2;
                let k = Known { owner: b.owner(), kind: b.kind(), area: b.footprint(), royal: first, exposed };
                self.known.insert(b.id(), k);
            }
        }
        let gone: Vec<EntityId> = self
            .known
            .iter()
            .filter(|(id, k)| {
                !seen.contains(id)
                    && (v.w.building(**id).is_some()
                        || v.w.visibility(k.at()) == aoe_sdk::Visibility::Visible)
            })
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.forget(id, v.now);
        }
        self.fallen_towns.retain(|(_, at)| v.now < at + 2400);
    }

    /// An enemy to reckon with: before minute 15 a lone rider only looks round.
    pub fn armed(&self, v: &View<'_>, e: &Unit) -> bool {
        e.is_military() && !(e.state.can_auto_scout && v.now < 900)
    }

    /// Whether a place lies under the arrows of an enemy fort.
    pub fn covered(&self, at: TileCoord, reach: i32) -> bool {
        self.known.values().any(|k| fort(k.kind) && near(k.at(), at, reach))
    }

    /// The nearest tile where a unit can stand and that nobody refused.
    pub fn standable(&self, v: &View<'_>, tile: TileCoord) -> TileCoord {
        let (w, h) = v.w.map_size();
        let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
        // Avoid allocating a list of all footprints and surveying a
        // square of forest when the requested tile itself is free.
        if v.w.passable(tile)==Some(true) && !self.banned(GOAL,key(tile))
            && !v.b.iter().any(|b| b.footprint().contains(tile))
            && !self.known.values().any(|k| k.area.contains(tile))
            && v.w.resources_in(None,around(tile,0)).is_empty()
        {
            return tile;
        }
        let area = around(tile, 9);
        let touches = |r: &TileRect| {
            r.min.x < area.max.x
                && r.max.x > area.min.x
                && r.min.y < area.max.y
                && r.max.y > area.min.y
        };
        let mut taken: Vec<TileRect> = v
            .b
            .iter()
            .map(Building::footprint)
            .chain(self.known.values().map(|k| k.area))
            .filter(touches)
            .collect();
        taken.extend(v.w.resources_in(None, area).iter().map(|n| around(n.tile, 0)));
        for ring in 0..9_i32 {
            for dy in -ring..=ring {
                for dx in -ring..=ring {
                    let at = TileCoord::new(tile.x + dx, tile.y + dy);
                    if dx.abs().max(dy.abs()) == ring
                        && v.w.passable(at) == Some(true)
                        && !taken.iter().any(|r| r.contains(at))
                        && !self.banned(GOAL, key(at))
                    {
                        return at;
                    }
                }
            }
        }
        tile
    }

    fn report(&mut self, v: &View<'_>) {
        let s = v.eco.stockpile();
        eprintln!(
            "{}m {:?} v{} men{} pop {}/{} f{} w{} g{} s{} in {:?} tc{}+{} bar{} farm{} lum{} min{} tow{} | dead v{} s{} killed v{} s{} known {} friends {} | {} | refused {:?}",
            v.now / 60,
            v.age,
            v.count,
            v.men.len(),
            v.eco.population(),
            v.eco.population_cap(),
            s.food,
            s.wood,
            s.gold,
            s.stone,
            v.eco.state.recent_deliveries,
            v.towns.len(),
            self.grab.treks.len(),
            v.done(B::Barracks),
            v.done(B::Farm),
            v.done(B::LumberCamp),
            v.done(B::MiningCamp),
            v.done(B::WatchTower),
            self.tally[0],
            self.tally[1],
            self.tally[2],
            self.tally[3],
            self.known.len(),
            self.pact.friends,
            self.war.describe(),
            self.refusals
        );
        self.refusals.clear();
    }
}

pub fn key(at: TileCoord) -> u64 {
    (at.x as u64) << 32 | at.y as u64
}

pub fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// What keeps a realm in the game.
pub fn trains(kind: B) -> bool {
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

pub fn middle(r: TileRect) -> TileCoord {
    TileCoord::new((r.min.x + r.max.x) / 2, (r.min.y + r.max.y) / 2)
}

pub fn around(at: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(at.x - r, at.y - r), TileCoord::new(at.x + r + 1, at.y + r + 1))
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
