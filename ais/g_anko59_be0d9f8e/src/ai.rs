//! Iron Rain. Settlement and court from Gold Standard and Close Harvest.
mod regicide;
mod plan;
mod battery;
mod bows;
mod forge;
mod exchange;
mod fence;
mod atlas;
mod sortie;
mod work;
mod coast;
mod court;
mod patrol;
mod grab;
mod land;
mod pact;
mod town;
mod ledger;
mod rebuild;
mod war;
mod wing;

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
/// Work on a foundation: a refusal brings it nearer to being given back.
pub const RAISE: u8 = 7;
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
    /// A seat at half health or below: the next blow takes it, unless a manager sits there.
    pub weak: bool,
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
    inventory: [(usize,usize); 256],
    learning: [bool;256],
    pub b: Vec<Building>,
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
        self.inventory[kind as usize].0
    }
    pub fn done(&self, kind: B) -> usize {
        self.inventory[kind as usize].1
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
        self.learning[tech as usize]
    }
    pub fn walk(&self, from: TileCoord, to: TileCoord) -> bool {
        !self.w.land_known(from) || self.w.land_reachable(from, to)
    }
    /// Whether somebody from home can stand near this place.
    pub fn approach(&self, at: TileCoord) -> bool {
        self.reach(self.v.first().map_or(self.home, Unit::tile), at)
    }
    /// The same for one of us: a cliff may part those who leave the Town Center from the first.
    pub fn reach(&self, from: TileCoord, at: TileCoord) -> bool {
        const SIDES: [(i32, i32); 8] =
            [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1), (1, -1), (-1, 1)];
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
    asked: BTreeMap<u64, (u8, u64, &'static str)>,
    bans: BTreeMap<(u8, u64), u64>,
    timers: BTreeMap<&'static str, u64>,
    strikes: BTreeMap<(u8, u64), u32>,
    refusals: BTreeMap<String, u32>,
    traits: BTreeMap<u16, Trait>,
    known: BTreeMap<EntityId, Known>,
    crowns: BTreeMap<PlayerId,(TileCoord,u64)>,
    /// Where enemy Town Centers fell, and when.
    fallen_towns: Vec<(TileCoord, u64)>,
    /// Our Villagers who died lately.
    losses: VecDeque<(u64, TileCoord)>,
    home_hit: u64,
    tally: [u32; 4],
    court: court::Court,
    patrol: patrol::Patrol,
    regicide: regicide::Regicide,
    /// The capital the first company marches on.
    coup: Option<PlayerId>,
    conquered: BTreeSet<PlayerId>,
    town: town::Town,
    ruins: rebuild::Ruins,
    land: land::Land,
    work: work::Work,
    atlas: atlas::Atlas,
    sortie: sortie::Sortie,
    grab: grab::Grab,
    war: war::War,
    pact: pact::Pact,
    battery: battery::Battery,
    bows: bows::Bows,
    wing: wing::Wing,
    fence: fence::Fence,
    /// Orders we may still give: a hundred for each second, two hundred at most.
    tokens: f64,
    looked: u64,
    /// When the next ordinary decision is due; in between only the bows are led.
    council: u64,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let now = world.seconds();
        self.learn(world, events, now);
        let tick = world.tick();
        let hz = u64::from(world.tick_hz()).max(1);
        self.tokens = (self.tokens + tick.saturating_sub(self.looked) as f64 * 100.0 / hz as f64)
            .min(190.0);
        self.looked = tick;
        if tick < self.council {
            self.volley(world, eco, orders, now);
            return;
        }
        self.council = tick + 2 * hz - 1;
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
        let hidden =
            b.iter().flat_map(|b| b.garrison()).filter(|g| g.kind == U::Villager).count();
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
        // One census for all the budgets. Both SDK kind codes are u8.
        let mut inventory = [(0,0);256];
        let mut learning = [false;256];
        for building in &b {
            let item = &mut inventory[building.kind() as usize];
            item.0 += 1;
            item.1 += usize::from(building.complete());
            for tech in building.state.queued_technologies() {
                learning[tech as usize] = true;
            }
        }
        let mut view = View {
            inventory,
            learning,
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
        self.crowns.retain(|_,(_,end)|*end>now);
        for k in view.foes.iter().filter(|e|e.kind()==U::King) {
            self.crowns.insert(k.owner(),(k.tile(),now+125));
        }
        for &(owner,at,_) in &eco.state.spies.kings {
            self.crowns.insert(owner,(at,now+325));
        }
        if self.due("remember", now, 5) {
            self.remember(&view, &units);
        }
        self.raise_fence(&view);
        self.office(&view, &mut out);
        self.run_pact(&view, &mut out);
        self.mark_kings(&view);
        self.patrols(&mut view, &mut out);
        self.hunt_kings(&mut view, &mut out);
        self.plan_coup(&view);
        self.run_town(&view, &mut out);
        // Attach the ballistae to moving groups after economic decisions
        // have counted the whole army. They keep separate marching orders.
        self.batteries(&mut view, &mut out);
        self.string_bows(&view);
        self.skirmish(world, &mut out, &view.men, &view.foes);
        self.run_war(&view, &mut out);
        self.counterstroke(&view, &mut out);
        self.intercept(&view, &mut out);
        self.evacuate(&view, &mut out);
        if let Some(at) = self.regicide.focus
            && (self.regicide.striking || self.war.danger() < 6. && !self.bows.hot)
        {
            out.orders.focus_view(Some(at));
            self.regicide.camera[0] = Some(at);
        }
        if self.due("report", now, 300) {
            self.report(&view);
        }
    }
}

impl Ai {
    /// Between two ordinary decisions: only the bows, and only while there is a fight.
    fn volley(&mut self, world: &World, eco: Economy, orders: &mut Orders, now: u64) {
        if !self.bows.near_fight() {
            return;
        }
        let mut out = Out { orders, bank: eco.stockpile(), busy: BTreeSet::new(), sent: 0 };
        let men: Vec<Unit> = world
            .own_units(None)
            .filter(|u| u.is_military() && !matches!(u.kind(), U::Scout | U::King))
            .collect();
        let mut foes = world.visible_enemies();
        foes.extend(world.visible_neutrals());
        for u in &foes {
            self.introduce(world, u);
        }
        self.skirmish(world, &mut out, &men, &foes);
    }

    /// True once per `wait` seconds for each name.
    pub fn due(&mut self, name: &'static str, now: u64, wait: u64) -> bool {
        let next = self.timers.entry(name).or_insert(0);
        if now < *next {
            return false;
        }
        *next = now + wait;
        true
    }

    /// Whether a timer runs out within ten seconds; it is not touched.
    pub fn due_soon(&self, name: &'static str, now: u64) -> bool {
        self.timers.get(name).is_none_or(|next| now + 10 >= *next)
    }

    pub fn put_off(&mut self, name: &'static str, until: u64) {
        self.timers.insert(name, until);
    }

    pub fn banned(&self, what: u8, key: u64) -> bool {
        self.bans.contains_key(&(what, key))
    }

    pub fn ban(&mut self, what: u8, key: u64, until: u64) {
        self.bans.insert((what, key), until);
    }

    /// One order, and what a refusal of it teaches.
    pub fn send(&mut self, o: &mut Out<'_>, order: Order, name: &'static str, what: u8, key: u64) {
        if o.sent >= 90 || self.tokens < 1.0 {
            return;
        }
        // Who is under command in a fight hears nobody else.
        if name == "withdraw"
            && let Order::GarrisonSelection { units, .. } = &order
        {
            let until = self.looked + 80;
            self.bows.hiding.extend(units.iter().map(|u| (*u, until)));
        }
        let order = if name.starts_with("bow") || matches!(name, "withdraw" | "evacuate" | "regicide") {
            order
        } else {
            match self.spare_bows(order).and_then(|order| self.halt_before(order)) {
                Some(order) => order,
                None => return,
            }
        };
        o.sent += 1;
        self.tokens -= 1.0;
        let number = o.orders.send(order);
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
        let siege = (p.siege && !matches!(kind,U::Scorpion|U::HeavyScorpion)) || (p.armed && p.range == 1
            && ours.is_some_and(|c| c.has_training(B::SiegeWorkshop, |k| k == kind)));
        // Against the usual infantry fronts a spear does not trade
        // evenly with an upgraded sword of approximately the same cost.
        let edge = if p.line == U::Spearman {
            if kind == U::Spearman { 0.46 } else { 0.7 }
        } else if kind == U::Champion {
            1.24
        } else if kind == U::TwoHandedSwordsman {
            1.12
        } else if siege {
            0.3
        } else if rider && !ranged && price > 90 {
            1.6
        } else {
            1.0
        };
        let worth = if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 };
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
                        self.work.result(*sequence, *result, now);
                        if *result != CommandResult::Accepted {
                            self.refused(what, key, name, *result, now);
                        } else if what == NODE {
                            self.strikes.remove(&(NODE,key));
                        }
                    }
                }
                Event::BuildingDestroyed { id, mine: false, .. } => self.forget(*id, now),
                Event::UnitDied { id, mine, kind, tile, .. } => {
                    self.war.dead(*id);
                    if *mine && *kind==U::TradeCart {self.pact.cart_loss=now;}
                    let man = usize::from(*kind != U::Villager);
                    self.tally[man + if *mine { 0 } else { 2 }] += 1;
                    if *mine && man == 0 {
                        self.losses.push_back((now, *tile));
                    }
                }
                Event::UnderAttack { tile, attacker, .. } => {
                    let animal = attacker
                        .is_some_and(|id| now < 2400 && world.animals().iter().any(|a| a.id == id));
                    if !animal && self.home.is_some_and(|h| near(h, *tile, 30)) {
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

    fn refused(&mut self, what: u8, key: u64, name: &'static str, r: CommandResult, now: u64) {
        if what == SEAT {
            return;
        }
        *self.refusals.entry(format!("{name} {r:?}")).or_insert(0) += 1;
        if what == RAISE {
            self.hopeless(key, r);
            return;
        }
        let strikes = self.strikes.entry((what, key)).or_insert(0);
        *strikes += 1;
        let gone = matches!(
            r,
            CommandResult::RejectedInvalidTarget | CommandResult::RejectedUnknownEntity
        );
        let wait = match what {
            NODE if r==CommandResult::RejectedInvalidResource && name=="timber" => {
                if *strikes>=3 {1800} else {115}
            },
            NODE if name=="ore" => 61,
            NODE if *strikes >= 5 => 160,
            NODE => 24,
            SITE if name == "bridge" => 3600,
            SITE => 180,
            FOE if name == "volley" => 3,
            FOE if name == "cropland" => 96,
            FOE if gone => 600,
            FOE if r == CommandResult::RejectedUnreachable => 60,
            // A field that somebody works already stays taken for a while.
            FOE if name == "farm" => 90,
            FOE => 15,
            TECH => 40,
            GOAL => 60,
            _ => return,
        };
        if what == FOE && gone && name!="volley" {
            self.known.retain(|id, _| u64::from(id.0) != key);
        }
        let until=self.bans.get(&(what,key)).copied().unwrap_or(0);
        self.ban(what, key, (now+wait).max(until));
    }

    fn forget(&mut self, id: EntityId, now: u64) {
        if let Some(k) = self.known.remove(&id)
            && k.kind == B::TownCenter
        {
            self.fallen_towns.push((k.at(), now));
        }
    }

    /// Enemy buildings stay in memory until somebody stands beside the empty place.
    fn remember(&mut self, v: &View<'_>, units: &[Unit]) {
        let mut seen = BTreeSet::new();
        for ev in v.w.conquests() {
            if ev.kind == aoe_sdk::ConquestKind::KingdomTaken
                && Some(ev.winner) == v.w.me()
                && self.conquered.insert(ev.loser)
            {
                self.known.retain(|_, k| k.owner != ev.loser);
                self.war.forgive(ev.loser);
            }
        }
        for b in v.w.known_enemy_buildings() {
            if self.conquered.contains(&b.owner()) {
                continue;
            }
            seen.insert(b.id());
            if self.bans.get(&(FOE, u64::from(b.id().0))).is_none_or(|t| *t < v.now + 300) {
                let k = Known {
                    owner: b.owner(),
                    kind: b.kind(),
                    area: b.footprint(),
                    // Only use the initial seat as a guess. A moving King
                    // last seen at a new seat is more informative.
                    royal: matches!(b.kind(),B::TownCenter|B::Castle)
                        && self.crowns.get(&b.owner()).map_or_else(
                            || b.kind()==B::TownCenter && (v.now<960
                                || b.id().0<=3+u32::from(b.owner().0)*23
                                || self.known.get(&b.id()).is_some_and(|k|k.royal)),
                            |(at,_)|near(*at,b.center(),6)),
                    weak: court::seat(&b)
                        && u32::from(b.state.hp) * 2 <= u32::from(b.state.max_hp),
                };
                self.known.insert(b.id(), k);
            }
        }
        let gone: Vec<EntityId> = self
            .known
            .iter()
            .filter(|(id, k)| {
                !seen.contains(id)
                    && (v.w.building(**id).is_some()
                        || units.iter().any(|u| near(u.tile(), k.at(), 5)))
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
            "{}m {:?} v{} men{} pop {}/{} f{} w{} g{} s{} in {:?} tc{}+{} of {} bar{} farm{} lum{} min{} tow{} cas{} | dead v{} s{} killed v{} s{} known {} friends {} | {} | court {:?} moves {} mended {} | refused {:?}",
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
            self.grab.want,
            v.done(B::Barracks),
            v.done(B::Farm),
            v.done(B::LumberCamp),
            v.done(B::MiningCamp),
            v.done(B::WatchTower),
            v.done(B::Castle),
            self.tally[0],
            self.tally[1],
            self.tally[2],
            self.tally[3],
            self.known.len(),
            self.pact.friends,
            self.war.describe(),
            self.court.seat,
            self.court.moves,
            self.court.mended,
            self.refusals
        );
        eprintln!(
            "{}m fence opened {} halted {} pulled {} | wing {:?} gift {} {} of {} ranges {} | {}",
            v.now / 60, self.fence.tally[0], self.fence.tally[1], self.fence.tally[2], self.wing.bow, self.wing.gift, self.wing.count, self.wing.goal, v.done(B::ArcheryRange),
            self.bows.describe()
        );
        eprintln!("{}s {} coup {:?}", v.now, self.regicide.describe(), self.coup);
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
