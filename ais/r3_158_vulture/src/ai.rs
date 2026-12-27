//! Vulture: a cheap swordsman town that watches who is bleeding.
//! The Steward runs the hands; this file pays one list from the top; war.rs picks the prey.
//! (Steward town after r3_122; rules of thumb from the shared notebook.)
mod land;
mod war;

use aoe_sdk::{
    Age, Building, BuildingKind as B, CommandResult, Economy, EntityId, Event, Order, RallyTarget,
    Stockpile, Tech, TileCoord, TileRect, TradeResource, Unit, UnitKind as U, World,
    WorldPosition, distance_squared,
    program::{Orders, Player},
    rules,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub const NODE: u8 = 0;
pub const SITE: u8 = 1;
pub const FOE: u8 = 2;
pub const KIND: u8 = 3;
pub const TECH: u8 = 4;
pub const GOAL: u8 = 5;
pub const NONE: u8 = 9;

/// Everything read from the world, once for each decision.
pub struct View<'a> {
    pub w: &'a World,
    pub eco: &'a Economy,
    pub now: u64,
    pub techs: Vec<Tech>,
    pub b: Vec<Building>,
    pub v: Vec<Unit>,
    pub men: Vec<Unit>,
    pub foes: Vec<Unit>,
    pub towns: Vec<TileCoord>,
    pub count: usize,
    pub home: TileCoord,
    pub age: Age,
}

impl View<'_> {
    pub fn total(&self, kind: B) -> usize {
        self.b.iter().filter(|b| b.kind() == kind).count()
    }
    pub fn done(&self, kind: B) -> usize {
        self.b.iter().filter(|b| b.kind() == kind && b.complete()).count()
    }
    pub fn can(&self, kind: B) -> bool {
        self.w.civilisation().is_none_or(|c| c.building_available(kind))
    }
    pub fn castle(&self) -> bool {
        self.age >= Age::Castle
    }
    pub fn unit_cost(&self, kind: U) -> Stockpile {
        self.w
            .civilisation()
            .map_or_else(|| rules::unit_cost(kind), |c| c.unit_cost(kind, &self.techs))
    }
    pub fn tech_cost(&self, tech: Tech) -> Stockpile {
        let base = self
            .w
            .civilisation()
            .map_or_else(|| rules::tech_cost(tech), |c| c.tech_cost(tech, &self.techs));
        // Neighbours who have it already make it cheaper.
        match self.eco.state.research_discounts.iter().find(|d| d.tech == tech) {
            Some(d) => aoe_sdk::diffused_price(base, d.percent),
            None => base,
        }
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
        self.b.iter().any(|b| b.state.queued_technologies().any(|t| t == tech))
    }
    pub fn walk(&self, from: TileCoord, to: TileCoord) -> bool {
        !self.w.land_known(from) || self.w.land_reachable(from, to)
    }
    /// Whether somebody from home can stand near this place.
    pub fn approach(&self, at: TileCoord) -> bool {
        const SIDES: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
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
    asked: BTreeMap<u64, (u8, u64)>,
    bans: BTreeMap<(u8, u64), u64>,
    timers: BTreeMap<&'static str, u64>,
    strikes: BTreeMap<(u8, u64), u32>,
    /// Our Villagers who died lately.
    losses: VecDeque<(u64, TileCoord)>,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    weights_at: u64,
    land: land::Land,
    war: war::War,
}

pub fn new() -> impl Player {
    Ai::default()
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let now = world.seconds();
        self.learn(events, now);
        let mut out = Out { orders, bank: eco.stockpile(), busy: BTreeSet::new(), sent: 0 };
        let b = world.my_buildings(None);
        let units = world.my_units(None);
        let towns: Vec<TileCoord> = b
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        if !self.home.is_some_and(|h| towns.iter().any(|t| near(*t, h, 3)))
            && let Some(at) = towns.first().copied().or(self.home).or(units.first().map(Unit::tile))
        {
            self.home = Some(at);
        }
        let Some(home) = self.home else { return };
        let mut foes = world.visible_enemies();
        foes.retain(|e| !self.war.of(world, e.kind()).naval);
        self.war.name_scout(world, &units, now);
        let spy = self.war.spy;
        let hidden = b.iter().flat_map(|b| b.garrison()).filter(|g| g.kind == U::Villager).count();
        let v: Vec<Unit> = units.iter().filter(|u| u.kind() == U::Villager).copied().collect();
        let men: Vec<Unit> = units
            .iter()
            .filter(|u| {
                u.is_military()
                    && u.kind() != U::Scout
                    && Some(u.id()) != spy
                    && !self.war.of(world, u.kind()).naval
            })
            .copied()
            .collect();
        let view = View {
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
        self.war.watch(&view, &units, events);
        self.run_town(&view, &mut out);
        self.run_war(&view, &mut out);
    }
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether to save for it.
const STEEL: [(Tech, usize, usize, bool); 22] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::Forging, 28, 6, false),
    (Tech::ScaleMailArmor, 28, 6, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 25, true),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::IronCasting, 45, 18, true),
    (Tech::PlateMailArmor, 0, 35, true),
    (Tech::BlastFurnace, 0, 35, true),
    (Tech::Squires, 40, 20, false),
    (Tech::Arson, 40, 24, false),
    (Tech::Pikeman, 45, 20, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::Conscription, 90, 50, false),
    (Tech::Halberdier, 90, 60, false),
    (Tech::SiegeRam, 100, 70, false),
    (Tech::Fletching, 80, 50, false),
    (Tech::BodkinArrow, 100, 70, false),
    (Tech::Masonry, 110, 80, false),
    (Tech::MurderHoles, 120, 80, false),
];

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
        self.bans.insert((what, key), until);
    }

    /// One order, and what a refusal of it teaches.
    pub fn send(&mut self, o: &mut Out<'_>, order: Order, what: u8, key: u64) {
        if o.sent >= 90 {
            return;
        }
        o.sent += 1;
        let number = o.orders.send(order);
        if what != NONE {
            self.asked.insert(number, (what, key));
        }
    }

    fn learn(&mut self, events: &[Event], now: u64) {
        self.bans.retain(|_, until| *until > now);
        for event in events {
            match event {
                Event::OrderResult { sequence, result } => {
                    if let Some((what, key)) = self.asked.remove(sequence)
                        && *result != CommandResult::Accepted
                    {
                        self.refused(what, key, *result, now);
                    }
                }
                Event::UnitDied { mine: true, kind: U::Villager, tile, .. } => {
                    self.losses.push_back((now, *tile));
                }
                _ => {}
            }
        }
        while self.losses.front().is_some_and(|(t, _)| now > t + 90) {
            self.losses.pop_front();
        }
    }

    fn refused(&mut self, what: u8, key: u64, r: CommandResult, now: u64) {
        let strikes = self.strikes.entry((what, key)).or_insert(0);
        *strikes += 1;
        let wait = match what {
            NODE if *strikes >= 3 => 1200,
            NODE => 45,
            SITE => 180,
            FOE if r == CommandResult::RejectedUnreachable => 60,
            FOE => 15,
            TECH => 40,
            GOAL => 60,
            _ => return,
        };
        self.ban(what, key, now + wait);
    }

    /// The building where this can be studied now, if anything allows it.
    fn desk(&self, v: &View<'_>, tech: Tech) -> Option<EntityId> {
        if v.eco.has_researched(tech)
            || self.banned(TECH, tech as u64)
            || v.studying(tech)
            || v.w.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
        {
            return None;
        }
        let row = rules::technology(tech)?;
        if row.age > v.age || row.prerequisite.is_some_and(|p| !v.eco.has_researched(p)) {
            return None;
        }
        v.b.iter()
            .filter(|b| b.kind() == row.building && b.complete())
            .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            .filter(|b| b.state.production_queue.len() <= 2)
            .map(Building::id)
    }

    fn study(&mut self, v: &View<'_>, o: &mut Out<'_>, tech: Tech, hold: bool) -> bool {
        let Some(building) = self.desk(v, tech) else { return false };
        let c = v.tech_cost(tech);
        if o.pay(c) {
            self.send(o, Order::Research { building, tech }, TECH, tech as u64);
            return true;
        }
        let (s, r) = (v.eco.stockpile(), v.eco.state.recent_deliveries);
        // Put a price aside only when two minutes of harvest bring it.
        if hold
            && u64::from(c.food) <= u64::from(s.food) + 2 * r[0]
            && u64::from(c.gold) <= u64::from(s.gold) + 2 * r[2]
        {
            o.save(c);
        }
        false
    }

    fn run_town(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (n, men) = (v.count, v.men.len());
        let s = v.eco.stockpile();
        let castle = v.castle();
        let dark = v.age == Age::Dark;
        let free = v.eco.free_population() as usize;
        let alarm = self.war.danger(v.now);
        let pressed = alarm > 0.0 && alarm > self.war.guard * 0.8;

        self.survey(v);
        self.shelter(v, o);
        self.finish(v, o);
        self.hunt(v, o);

        // --- 1. Men for the gate, before everything.
        let screen: usize = if dark {
            0
        } else if pressed {
            ((alarm * 1.4) as usize + 3).min(30)
        } else if castle {
            0
        } else if v.now > 1400 {
            6
        } else if v.now > 1000 {
            3
        } else {
            0
        };
        let defend = men < screen;
        if defend {
            self.recruit(v, o);
        }

        // --- 2. The next age.
        let next = match v.age {
            Age::Dark if n >= 20 || (n >= 12 && s.food >= 650) => Some(Tech::FeudalAge),
            Age::Feudal if n >= 28 || (n >= 20 && s.food >= 750) => Some(Tech::CastleAge),
            Age::Castle if n >= 70 && (men >= 25 || v.now > 2700) => Some(Tech::ImperialAge),
            _ => None,
        }
        .filter(|t| {
            rules::technology(*t).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| v.done(**k) > 0).count() >= row.building_count
            }) && !v.studying(*t)
                && !self.banned(TECH, *t as u64)
        });
        let mut saving = false;
        let mut click = None;
        self.purse = 0;
        if let Some(tech) = next
            && !defend
        {
            let cost = v.tech_cost(tech);
            let r = v.eco.state.recent_deliveries;
            saving = if castle {
                u64::from(cost.food) <= u64::from(s.food) + 3 * r[0]
                    && u64::from(cost.gold) <= u64::from(s.gold) + 3 * r[2]
            } else {
                s.food * 2 >= cost.food || n >= 35
            };
            if saving {
                self.purse = cost.gold;
                let yard = v.b.iter().find(|b| b.kind() == B::TownCenter && b.complete() && b.idle());
                if o.has(cost)
                    && let Some(town) = yard
                {
                    eprintln!("{}s {tech:?} with {n} Villagers, {men} men", v.now);
                    let building = town.id();
                    self.send(o, Order::Research { building, tech }, TECH, tech as u64);
                    click = Some(building);
                }
                o.save(cost);
            }
        }

        // --- 3. Tools that pay, then steel, then rams and the army owed.
        if !defend && !dark {
            let settled = castle || (v.done(B::Market) > 0 && v.done(B::Blacksmith) > 0);
            if settled && !(saving && !castle) {
                let farms = v.done(B::Farm);
                for (tech, fit) in [
                    (Tech::DoubleBitAxe, true),
                    (Tech::HorseCollar, farms >= 8),
                    (Tech::Wheelbarrow, n >= 30),
                    (Tech::GoldMining, v.done(B::MiningCamp) > 0),
                    (Tech::BowSaw, n >= 45),
                    (Tech::HeavyPlow, farms >= 20),
                    (Tech::HandCart, n >= 70),
                    (Tech::GoldShaftMining, n >= 70),
                    (Tech::TwoManSaw, n >= 100),
                    (Tech::CropRotation, farms >= 40),
                ] {
                    if fit {
                        self.study(v, o, tech, false);
                    }
                }
            }
            for (tech, people, army, hold) in STEEL {
                if n >= people && men >= army && (!saving || !hold) {
                    self.study(v, o, tech, hold);
                }
            }
        }
        let army_owed = castle && (men < (n / 4).min(60) || pressed);
        if castle && !defend && men >= 16 && free >= 4 {
            self.rams(v, o);
        }
        if army_owed && !defend && !saving {
            self.recruit(v, o);
        }

        // --- 4. Villagers without a pause.
        let queued: usize = v
            .b
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let idle = v.v.iter().filter(|u| u.idle()).count();
        let cap = match v.age {
            Age::Dark => 24,
            Age::Feudal => 40,
            _ if n >= 45 && idle * 4 > n => 0,
            _ => (60 + 45 * v.towns.len()).min(230),
        };
        let mut planned = n + queued;
        let mut yard_free = false;
        for town in v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            if saving && !yard_free {
                yard_free = true;
                continue;
            }
            if Some(town.id()) == click {
                continue;
            }
            let queue = town.state.production_queue.len();
            if queue < 1 + usize::from(o.bank.food > 200)
                && planned < cap
                && o.pay(v.unit_cost(U::Villager))
            {
                planned += 1;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(o, order, NONE, 0);
            }
        }

        // --- 5. What the town cannot live without.
        if v.total(B::TownCenter) == 0 {
            let at = v.v.first().map_or(v.home, |u| u.tile());
            self.build(v, o, B::TownCenter, at, 30, 8);
        }
        let open_house = v.total(B::House) - v.done(B::House);
        let makers = v.towns.len() + v.done(B::Barracks) + v.done(B::SiegeWorkshop);
        let margin = 3 + 2 * makers;
        let full = free == 0 && open_house == 0;
        if full || (free + 5 * open_house < margin && open_house < 2 + makers / 4) {
            if v.eco.population_cap() < 1200 {
                self.build(v, o, B::House, v.home, 22, 1);
            }
        }
        if v.total(B::LumberCamp) == 0
            && let Some(tree) = v.w.nearest_resource(aoe_sdk::ResourceKind::Wood, v.home)
        {
            self.build(v, o, B::LumberCamp, tree.tile, 6, 2);
        }
        if v.total(B::Mill) == 0 && (n >= 8 || (n >= 6 && s.food < 60)) {
            let at = v
                .w
                .resources_in(Some(aoe_sdk::ResourceKind::Food), around(v.home, 16))
                .into_iter()
                .filter(|f| !v.w.known_water(f.tile))
                .min_by_key(|f| (distance_squared(f.tile, v.home), f.id))
                .map_or(v.home, |f| f.tile);
            self.build(v, o, B::Mill, at, 9, 1);
        }
        if v.done(B::Mill) > 0 {
            self.camps(v, o, true);
        }
        // Without wood near home the Market comes first: gold buys the wood.
        if !dark && self.land.wood < 1300 && v.total(B::Market) == 0 {
            self.build(v, o, B::Market, v.home, 24, 4);
        }

        // --- 6. Fields.
        let farms = v.total(B::Farm);
        let goal = if !v.can(B::Farm) || o.bank.food > 3000 {
            0
        } else if dark {
            if n < 10 { 0 } else { (n * 45 / 100).saturating_sub((self.land.wild / 100) as usize) }
        } else {
            (n * if s.food > 1500 { 30 } else { 48 } / 100).min(90)
        };
        let floor = if dark {
            5
        } else if v.total(B::Barracks) < 2 {
            8
        } else if !castle {
            16
        } else {
            (20 + 10 * v.towns.len()).min(60)
        };
        let sowing = farms < goal.min(floor);
        if sowing {
            self.field(v, o);
        }

        // --- 7. The one building the town owes itself next.
        self.ladder(v, o, saving, pressed);

        if !dark {
            self.camps(v, o, false);
        }
        if castle {
            self.develop(v, o);
        }
        if !sowing && farms < goal && (castle || s.wood > 250) {
            self.field(v, o);
        }
        // Feudal men beyond the screen would eat the Castle Age.
        if castle && !defend && !(saving && men > 40) {
            self.recruit(v, o);
        }
        self.trade(v, o, saving);
        self.stewards(v, o, saving);
        self.crews(v, o);
        self.rally(v, o);
    }

    fn ladder(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool, pressed: bool) {
        let n = v.count;
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let castle = v.castle();
        let has = |k: B| v.total(k);
        let bar = has(B::Barracks);
        let towns = has(B::TownCenter);
        let goal = match n {
            0..=44 => 3,
            45..=79 => 4,
            80..=129 => 5,
            _ => 6,
        };
        let settle = castle && towns < goal && towns == v.towns.len() && !(pressed && towns > 1);
        let paid = s.stone >= v.building_cost(B::TownCenter).stone;
        let gold = if has(B::MiningCamp) == 0 && !dark {
            v.w.resources_in(Some(aoe_sdk::ResourceKind::Gold), around(v.home, 45))
                .into_iter()
                .min_by_key(|g| (distance_squared(g.tile, v.home), g.id))
                .map(|g| g.tile)
        } else {
            None
        };
        let list: [(B, bool); 9] = [
            (B::Barracks, bar == 0 && (n >= 17 || !dark)),
            (B::MiningCamp, gold.is_some()),
            (B::Barracks, !dark && bar < 2),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::TownCenter, settle && paid),
            (B::Barracks, castle && bar < 4),
            (B::SiegeWorkshop, castle && n >= 40 && has(B::SiegeWorkshop) == 0),
            (B::University, v.age == Age::Imperial && n >= 100 && has(B::University) == 0),
        ];
        let want = list
            .iter()
            .find(|(k, missing)| *missing && v.can(*k) && !self.banned(KIND, *k as u64))
            .map(|x| x.0);
        // Stone for the next town comes from the Market.
        if settle && !paid && s.gold > self.purse + 250 && self.due("stone", v.now, 6) {
            self.deal(v, o, TradeResource::Stone, true, 1);
        }
        let Some(kind) = want else { return };
        if saving && !castle && matches!(kind, B::Barracks) && bar > 0 {
            return;
        }
        let (at, reach, hands) = match kind {
            B::MiningCamp => (gold.unwrap_or(v.home), 5, 3),
            B::TownCenter => (self.homestead(v), 14, 6),
            B::Barracks => (self.gate(v), 20, 3),
            _ => (v.home, 24, 3),
        };
        self.build(v, o, kind, at, reach, hands);
    }

    /// The side of the town, or of a colony near the war, that looks at the enemy.
    fn gate(&self, v: &View<'_>) -> TileCoord {
        let Some(foe) = self.war.nearest_foe(v.home) else { return v.home };
        let base = if v.total(B::Barracks) % 3 == 2 {
            v.towns.iter().copied().min_by_key(|t| distance_squared(*t, foe)).unwrap_or(v.home)
        } else {
            v.home
        };
        toward(base, self.war.nearest_foe(base).unwrap_or(foe), 9)
    }

    /// Ground for the next town: where an enemy one fell, else wood and gold far from enemies.
    fn homestead(&mut self, v: &View<'_>) -> TileCoord {
        let open = |at: TileCoord, apart: i32| {
            !v.towns.iter().any(|t| near(*t, at, apart))
                && !self.war.fort_near(at, 30)
                && !self.banned(GOAL, key(at))
                && v.approach(at)
        };
        let taken = self
            .war
            .fallen_towns
            .iter()
            .copied()
            .filter(|at| open(*at, 28))
            .min_by_key(|at| (distance_squared(*at, v.home), *at));
        if let Some(at) = taken.filter(|at| near(*at, v.home, 110)) {
            return at;
        }
        let mut cells: BTreeMap<(i32, i32), ([u32; 2], TileCoord)> = BTreeMap::new();
        for (slot, kind) in
            [aoe_sdk::ResourceKind::Wood, aoe_sdk::ResourceKind::Gold].into_iter().enumerate()
        {
            for x in v.w.resources_in(Some(kind), around(v.home, 56)) {
                let cell = (x.tile.x.div_euclid(12), x.tile.y.div_euclid(12));
                let entry = cells.entry(cell).or_insert(([0; 2], x.tile));
                entry.0[slot] += u32::from(x.remaining);
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .values()
            .filter(|(_, at)| !v.towns.iter().any(|t| near(*t, *at, 18)))
            .map(|(rich, at)| {
                let worth = i64::from(rich[0].min(6000) / 150 + rich[1].min(3200) / 100);
                (gap(v.home, *at) as i64 - worth * 2 / 3, *at)
            })
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(10).map(|s| s.1).find(|at| open(*at, 18)).unwrap_or(v.home)
    }

    /// Everything a grown town wants more of, one at a time.
    fn develop(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (n, men) = (v.count, v.men.len());
        let s = v.eco.stockpile();
        let resting = v.b.iter().filter(|b| b.kind() == B::Barracks && b.idle()).count() >= 3;
        let rich = s.food > 900 && s.wood > 350;
        let schools = (n / 8).clamp(4, 24) + if rich { 6 } else { 0 };
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if men >= 14 && s.stone >= 650 {
            plans.push((B::Castle, v.towns.len().min(5), 8));
        }
        if !resting || rich {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 85 {
            plans.push((B::SiegeWorkshop, 2, 3));
        }
        if n >= 100 {
            plans.push((B::Blacksmith, 2, 2));
        }
        for (kind, wanted, hands) in plans {
            if v.total(kind) >= wanted
                || v.total(kind) > v.done(kind) + 1
                || !v.can(kind)
                || self.banned(KIND, kind as u64)
            {
                continue;
            }
            let at = match kind {
                B::Barracks => self.gate(v),
                B::Castle => {
                    let bare = v
                        .towns
                        .iter()
                        .find(|t| {
                            !v.b.iter().any(|b| b.kind() == B::Castle && near(b.center(), **t, 16))
                        })
                        .copied()
                        .unwrap_or(v.home);
                    toward(bare, self.gate(v), 7)
                }
                _ => v.home,
            };
            self.build(v, o, kind, at, 30, hands);
            break;
        }
    }

    fn rams(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::SiegeWorkshop) == 0 {
            return;
        }
        let options = v.options(B::SiegeWorkshop);
        let Some(kind) = options
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            .copied()
        else {
            self.war.ramless = true;
            return;
        };
        let wanted = (v.men.len() / 20 + 2).min(10);
        let mut have = v.men.iter().filter(|u| self.war.of(v.w, u.kind()).siege).count()
            + v.b.iter().flat_map(|b| b.state.queued_units()).filter(|k| *k == kind).count();
        let price = v.unit_cost(kind);
        for shop in v.b.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.idle()) {
            if have >= wanted {
                return;
            }
            if !o.pay(price) {
                o.save(price);
                return;
            }
            have += 1;
            self.send(o, Order::Train { building: shop.id(), kind }, NONE, 0);
        }
    }

    /// Swords for food and a little gold; spears against riders and whenever the gold is out.
    fn recruit(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let men = v.men.len();
        if v.eco.free_population() == 0
            || (v.eco.state.food_upkeep_shortage && men > 30)
            || (v.age == Age::Dark && men >= 4)
        {
            return;
        }
        let foot = v.options(B::Barracks);
        let line = |l: U| foot.iter().find(|k| rules::unit_profile(**k).line == l).copied();
        let spear = line(U::Spearman);
        let sword = line(U::Militia).or_else(|| {
            foot.iter()
                .find(|k| Some(**k) != spear && !rules::unit_profile(**k).siege)
                .copied()
        });
        let riders = self.war.riders();
        let mut spears = v
            .men
            .iter()
            .map(|u| u.kind())
            .chain(v.b.iter().flat_map(|b| b.state.queued_units()))
            .filter(|k| Some(*k) == spear)
            .count();
        let pikes = (riders * 4 / 5).min(men / 2 + 4);
        let mut batch: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        let mut room = v.eco.free_population() as usize;
        let front = self.war.front().unwrap_or(v.home);
        let mut makers: Vec<&Building> =
            v.b.iter().filter(|b| b.complete() && b.kind() == B::Barracks).collect();
        makers.sort_by_key(|b| {
            (b.state.production_queue.len(), distance_squared(b.center(), front), b.id())
        });
        for b in makers {
            if room == 0 {
                break;
            }
            let queue = b.state.production_queue.len();
            let deep = match o.bank.food {
                2001.. => 5,
                901.. => 3,
                250.. => 2,
                _ => 1,
            };
            if queue >= deep {
                continue;
            }
            let has = |k: Option<U>, o: &Out<'_>| k.filter(|k| o.has(v.unit_cost(*k)));
            let kind = if spears < pikes && spear.is_some() {
                has(spear, o)
            } else {
                has(sword, o).or_else(|| has(spear, o).filter(|_| o.bank.gold < 100))
            };
            let Some(kind) = kind else { continue };
            if o.pay(v.unit_cost(kind)) {
                room -= 1;
                spears += usize::from(Some(kind) == spear);
                batch.entry(kind).or_default().push(b.id());
            }
        }
        for (kind, buildings) in batch {
            for part in buildings.chunks(5) {
                let order = Order::TrainBatch { buildings: part.to_vec(), kind };
                self.send(o, order, NONE, 0);
            }
        }
    }

    /// Schools rally to the host, so that nobody needs a second order.
    fn rally(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("rally", v.now, 20) {
            return;
        }
        for b in v.b.iter().filter(|b| {
            b.complete() && matches!(b.kind(), B::Barracks | B::SiegeWorkshop)
        }) {
            let post = self.war.post(v.home);
            if self.war.rallies.get(&b.id()).is_some_and(|p| near(*p, post, 8)) {
                continue;
            }
            let at = self.standable(v, post);
            self.war.rallies.insert(b.id(), post);
            let Ok(ground) = WorldPosition::from_tile_center(at) else { continue };
            let order = Order::SetRally { building: b.id(), target: RallyTarget::Ground(ground) };
            self.send(o, order, NONE, 0);
        }
    }

    fn deal(&mut self, v: &View<'_>, o: &mut Out<'_>, what: TradeResource, buy: bool, lots: u32) {
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let order = Order::MarketTrade { building: market.id(), resource: what, buy, lots };
        self.send(o, order, NONE, 0);
    }

    /// Whatever lies idle becomes what is short.
    fn trade(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool) {
        if v.done(B::Market) == 0 || !self.due("market", v.now, 2) {
            return;
        }
        let s = v.eco.stockpile();
        let gold = s.gold.saturating_sub(self.purse);
        let p = v.eco.market_prices();
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food) = (cost(p.wood), cost(p.food));
        let castle = v.castle();
        use TradeResource as T;
        if s.wood < 130 && gold >= wood + 60 {
            self.deal(v, o, T::Wood, true, if s.wood < 60 && gold > 4 * wood { 2 } else { 1 });
        } else if (s.food < 180 && gold >= food + 160 && (food < 350 || gold > 900))
            || (!saving && gold > 600 && s.food < 700 && food < 300)
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= if v.towns.len() < 4 { 900 } else { 750 } && p.stone > 40 {
            self.deal(v, o, T::Stone, false, 1);
        } else if s.wood > if castle { 800 } else { 450 } && p.wood > 25 {
            self.deal(v, o, T::Wood, false, if s.wood > 1600 { 4 } else { 1 });
        } else if !saving
            && p.food > 25
            && ((s.food > 1500 && s.gold < 500) || (s.food > 900 && s.gold < 80))
        {
            self.deal(v, o, T::Food, false, if s.food > 2500 { 4 } else { 1 });
        }
    }

    /// One standing order for each Steward: how to divide the hands. Changed at most twice a minute.
    fn stewards(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool) {
        let s = v.eco.stockpile();
        let n = v.count;
        let castle = v.castle();
        let farms = v.total(B::Farm);
        let w: [u8; 4] = match v.age {
            Age::Dark if farms == 0 && s.food < 60 => [20, 80, 0, 0],
            Age::Dark if saving => [72, 28, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            Age::Feudal if s.wood < 150 => [38, 46, 16, 0],
            Age::Feudal if s.food < 250 => [62, 26, 12, 0],
            Age::Feudal => [50, 32, 18, 0],
            _ if s.wood < 150 && farms < 30 => [35, 52, 13, 0],
            _ if s.food < 250 && s.gold > 400 => [70, 25, 3, 2],
            _ if s.food > 2500 => [20, 36, 40, 4],
            _ if s.wood > 1000 => [58, 8, 30, 4],
            _ if s.gold > 1200 => [62, 30, 4, 4],
            _ if n >= 60 && s.stone < 650 => [50, 24, 20, 6],
            _ => [52, 25, 21, 2],
        };
        if !self.due("steward", v.now, 5) {
            return;
        }
        let change = v.now >= self.weights_at + 30;
        let seats: Vec<(EntityId, [u8; 4], bool, u8)> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .flat_map(|b| b.garrison())
            .filter_map(|g| g.steward.as_ref().map(|r| (g.id, r.weights, r.training, r.cap)))
            .collect();
        for (seat, weights, training, cap) in &seats {
            if (*weights != w && change) || *training || *cap != 100 {
                self.weights_at = v.now;
                let order =
                    Order::StewardSettings { unit: *seat, weights: w, cap: 100, training: false };
                self.send(o, order, NONE, 0);
            }
        }
        // A steward who is out of his seat goes back; a second one serves a far colony.
        let roaming = v.w.my_units(Some(U::Steward));
        let empty: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .filter(|b| !b.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && let Some(town) =
                empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile()))
        {
            let order = Order::Garrison { unit: steward.id(), building: town.id() };
            self.send(o, order, NONE, 0);
        }
        let queued = v.b.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && roaming.is_empty() && !queued && n >= 40 && seats.len() < 2 {
            let cost = v.unit_cost(U::Steward);
            // Only where no seated one reaches, or when there is none at all.
            let town = empty.iter().find(|t| {
                seats.is_empty()
                    || !v.b.iter().any(|b| {
                        b.garrison().iter().any(|g| g.kind == U::Steward)
                            && near(b.center(), t.center(), 80)
                    })
            });
            if let Some(town) = town
                && o.pay(cost)
            {
                let order = Order::Train { building: town.id(), kind: U::Steward };
                self.send(o, order, NONE, 0);
            }
        }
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
