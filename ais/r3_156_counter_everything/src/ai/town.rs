//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the next age, steel, rams, the army that is owed,
//! Villagers, camps, fields, schools, and from everything that is left the men the ledger asks for.
//! (The list and most thresholds are those of Standing Orders r3_122; recruits, schools and line
//! steel follow the scales in counter.rs.)
use super::{Ai, KIND, NONE, Out, TECH, View, counter, gap, key, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R, Stockpile,
    Tech, TileCoord, TradeResource, UnitKind as U, WorldPosition, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Town {
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    rams: usize,
    /// The line that carries the army: swordsmen, or what our people has instead.
    pub blade: Option<U>,
    /// Shares of the wanted army that come from the Range and from the Stable.
    shares: [f64; 2],
    wants: String,
}

impl Town {
    pub fn describe(&self) -> String {
        format!("owed {:?} want {}", self.owed.map(|x| x.0), self.wants)
    }
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is put
/// aside while a minute of harvest can bring it.
const STEEL: [(Tech, usize, usize, bool); 36] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, false),
    (Tech::Forging, 26, 8, false),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::Pikeman, 0, 10, true),
    (Tech::EliteSkirmisher, 40, 14, true),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::IronCasting, 45, 20, true),
    (Tech::Halberdier, 0, 30, true),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::Squires, 40, 20, false),
    (Tech::Arson, 40, 24, false),
    (Tech::LightCavalry, 80, 40, false),
    (Tech::Fletching, 45, 20, false),
    (Tech::Crossbowman, 45, 20, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::PaddedArcherArmor, 60, 30, false),
    (Tech::BodkinArrow, 60, 40, false),
    (Tech::Arbalester, 60, 40, false),
    (Tech::ScaleBardingArmor, 70, 40, false),
    (Tech::Bloodlines, 70, 40, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::Chemistry, 110, 90, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::LeatherArcherArmor, 90, 60, false),
    (Tech::Bracer, 100, 80, false),
    (Tech::ChainBardingArmor, 100, 70, false),
    (Tech::Hussar, 140, 100, false),
    (Tech::Masonry, 120, 80, false),
    (Tech::MurderHoles, 130, 90, false),
    (Tech::Guilds, 130, 80, false),
    (Tech::Hoardings, 150, 120, false),
];

impl Ai {
    fn lacks(v: &View<'_>, tech: Tech) -> bool {
        v.w.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
    }

    /// The building where this can be studied now, if anything allows it.
    fn desk(&self, v: &View<'_>, tech: Tech, queue: usize) -> Option<EntityId> {
        if v.eco.has_researched(tech)
            || self.banned(TECH, tech as u64)
            || v.studying(tech)
            || Self::lacks(v, tech)
        {
            return None;
        }
        let row = table().iter().find(|r| r.tech == tech)?;
        if row.age > v.age || row.prerequisite.is_some_and(|p| !v.eco.has_researched(p)) {
            return None;
        }
        v.b.iter()
            .filter(|b| b.kind() == row.building && b.complete())
            .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            .filter(|b| b.state.production_queue.len() <= queue)
            .map(Building::id)
    }

    pub fn run_town(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (n, men) = (v.count, v.men.len());
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries.map(|d| d as usize);
        let castle = v.castle();
        let dark = v.age == Age::Dark;
        let free = v.eco.free_population() as usize;
        let farmless = !v.can(B::Farm);

        // --- What is going on.
        let alarm = v
            .foes
            .iter()
            .filter(|e| self.armed(v, e) && near(e.tile(), v.home, 38))
            .take(40)
            .count();
        let bleeding = self.losses.len() >= 2;
        let danger = self.war.danger();
        let tight =
            v.can(B::Market) && v.total(B::Market) == 0 && v.now > 240 && self.land.wood < 1300;
        let dry = v.done(B::Market) > 0 && self.land.treeless && r[1] < n * 2;
        let starving = v.now > 170 && s.food < 120 && r[0] < 8 + n;
        let ageing = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge]
            .into_iter()
            .find(|t| v.studying(*t));
        if !dark {
            self.weigh(v);
            self.town.rams = 0;
            for kind in
                v.men.iter().map(|u| u.kind()).chain(v.b.iter().flat_map(|b| b.state.queued_units()))
            {
                self.meet(v.w, kind, true);
                self.town.rams += usize::from(self.of(kind).siege);
            }
            if self.due("shares", v.now, 10) {
                self.town.shares =
                    [self.school_share(v, B::ArcheryRange), self.school_share(v, B::Stable)];
                let wants: Vec<String> = self
                    .book
                    .want
                    .iter()
                    .map(|(k, x)| format!("{k:?} {:.0}%", x * 100.))
                    .collect();
                self.town.wants = wants.join(" ");
            }
        }

        self.survey(v);
        self.shelter(v, o);
        self.finish(v, o);
        self.hunt(v, o);

        // --- 1. Men for the gate, before everything.
        let screen = if castle {
            alarm.min(24)
        } else if dark {
            0
        } else if alarm > 1 || bleeding {
            (alarm + alarm / 3 + 3).min(24)
        } else if alarm > 0 || v.now > 1500 {
            6
        } else if v.now > 1200 {
            4
        } else {
            0
        };
        let defend = men < screen && (alarm > 0 || bleeding);
        if defend {
            self.train(v, o, true);
        }

        // --- 2. The next age: its whole price is put aside as soon as it is near.
        let ready = |tech: Tech| {
            table().iter().find(|r| r.tech == tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| v.done(**k) > 0).count() >= row.building_count
            })
        };
        let next = match v.age {
            Age::Dark if n >= 19 || (n >= 10 && s.food >= 630) => Some(Tech::FeudalAge),
            Age::Feudal
                if (alarm <= men + 2 || s.food >= 950)
                    && (n >= 25 || (n >= 18 && s.food >= 700)) =>
            {
                Some(Tech::CastleAge)
            }
            Age::Castle
                if n >= 60 && (men * 5 >= n || men >= 40) && danger < 0.6 * men as f64 =>
            {
                Some(Tech::ImperialAge)
            }
            _ => None,
        }
        .filter(|t| ready(*t) && ageing.is_none() && !self.banned(TECH, *t as u64));
        let mut saving = false;
        let mut click = None;
        self.town.purse = 0;
        if let Some(tech) = next
            && !(defend && castle)
        {
            let cost = v.tech_cost(tech);
            saving = if castle {
                self.near_enough(v, cost, 2.8)
            } else {
                // While the price is far off another Villager pays for himself.
                s.food * 2 >= cost.food || n >= 33
            };
            if saving {
                self.town.purse = cost.gold;
                let yard = v.b.iter().find(|b| b.kind() == B::TownCenter && b.idle());
                if o.has(cost)
                    && let Some(town) = yard
                {
                    eprintln!("{}s {tech:?} with {n} Villagers, {men} men", v.now);
                    let order = Order::Research { building: town.id(), tech };
                    self.send(o, order, "age", TECH, tech as u64);
                    click = Some(town.id());
                }
                o.save(cost);
            }
        }

        // --- 3. What pays for itself, then steel, then rams.
        let army_owed = castle
            && men < if n < 80 && alarm == 0 && !bleeding { n / 5 } else { n * 2 / 5 }
            && men < 160;
        let settled = v.done(B::Market) > 0 && v.done(B::Blacksmith) > 0;
        if !defend && !dark && (castle || settled) && !(saving && !castle) {
            self.learn_trades(v, o, r, !saving && !army_owed);
        }
        if !defend && !dark && (men >= 8 || (men >= 3 && !saving)) {
            self.study(v, o);
        }
        if castle && !defend && men >= 16 && free >= 4 {
            self.rams_first(v, o);
        }
        if army_owed && !defend {
            self.train(v, o, false);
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
            Age::Feudal => 44,
            _ if n >= 45 && idle * 4 > n => 0,
            _ => (200 + 60 * v.towns.len().saturating_sub(3)).min(420),
        };
        let mut planned = n + queued;
        let mut yard_free = false;
        for town in v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark
                && (10..19).contains(&n)
                && queue <= 1
                && self.desk(v, Tech::Loom, 1) == Some(town.id())
                && o.bank.food >= 100
                && o.pay(v.tech_cost(Tech::Loom))
            {
                let order = Order::Research { building: town.id(), tech: Tech::Loom };
                self.send(o, order, "loom", TECH, Tech::Loom as u64);
                continue;
            }
            // One Town Center keeps its yard free for the click.
            if saving && !yard_free {
                yard_free = true;
                continue;
            }
            if Some(town.id()) == click || (army_owed && s.food < 260) {
                continue;
            }
            if queue < 1 + usize::from(o.bank.food > 180)
                && planned < cap
                && o.pay(v.unit_cost(U::Villager))
            {
                planned += 1;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(o, order, "villager", NONE, 0);
            }
        }

        // --- 5. What the town cannot live without.
        if v.total(B::TownCenter) == 0 {
            let at = v.v.first().map_or(v.home, |u| u.tile());
            self.build(v, o, B::TownCenter, at, 30, 8);
        }
        let open_house = v.total(B::House) - v.done(B::House);
        let full = free == 0 && open_house == 0;
        let schools = v.done(B::Barracks)
            + v.done(B::SiegeWorkshop)
            + v.done(B::Stable)
            + v.done(B::ArcheryRange);
        let makers = v.towns.len() + if castle { schools } else { schools.min(2) };
        let margin = 2 + 2 * makers;
        let house = free + 5 * open_house < margin && open_house < 2 + makers / 4;
        // All Houses round one town once left a realm of 330 without room (r3_143).
        let estate = if v.towns.is_empty() {
            v.home
        } else {
            v.towns[v.total(B::House) / 8 % v.towns.len()]
        };
        if full || (house && !castle) {
            self.build(v, o, B::House, estate, 20, if full { 2 } else { 1 });
        }
        if !full || v.now < 200 || s.wood < 40 || n > 60 {
            self.town.boxed_since = v.now;
        }
        self.town.boxed = v.now > self.town.boxed_since + 45;
        if self.town.boxed {
            self.bridge_out(v, o);
        }
        if v.total(B::LumberCamp) == 0
            && let Some(tree) = v.w.nearest_resource(R::Wood, v.home)
        {
            self.build(v, o, B::LumberCamp, tree.tile, 6, if n < 6 { 1 } else { 2 });
        }
        if v.total(B::Mill) == 0 && (n >= 8 || (n >= 6 && s.food < 60)) {
            let at = v
                .w
                .resources_in(Some(R::Food), super::around(v.home, 16))
                .into_iter()
                .filter(|f| !v.w.known_water(f.tile))
                .min_by_key(|f| (distance_squared(f.tile, v.home), f.id))
                .map_or(v.home, |f| f.tile);
            self.build(v, o, B::Mill, at, 8, 1);
        }
        if tight && !dark && v.done(B::Mill) > 0 {
            self.build(v, o, B::Market, v.home, 24, 4);
        }
        if v.done(B::Mill) > 0 {
            self.camps(v, o, R::Wood);
        }
        if house && castle && !full {
            self.build(v, o, B::House, estate, 22, 1);
        }

        // --- 6. Fields up to the floor of this stage.
        let farms = v.total(B::Farm);
        let barracks = v.total(B::Barracks);
        self.town.farm_goal = if farmless || o.bank.food > 5000 {
            0
        } else if starving {
            (n * 3 / 5).max(3)
        } else if dark {
            if n < 10 { 0 } else { (n * 45 / 100).saturating_sub((self.land.wild / 90) as usize) }
        } else {
            let share = if !castle {
                45
            } else if s.food > 2500 {
                34
            } else {
                55
            };
            (n * share / 100).saturating_sub((self.land.wild / 140) as usize)
        };
        let floor = if tight {
            2
        } else if dark {
            if starving { 6 } else { 4 }
        } else if barracks == 0 {
            4
        } else if v.total(B::Blacksmith) == 0 {
            8
        } else if v.total(B::Market) == 0 {
            11
        } else if !castle {
            18
        } else {
            (18 + 9 * v.towns.len().saturating_sub(1)).min(14 + 8 * barracks)
        };
        let sowing = farms < self.town.farm_goal.min(floor);
        if sowing {
            self.field(v, o);
        }

        // --- 7. The one building the town owes itself next.
        self.ladder(v, o, ageing, tight, men, bleeding || alarm > men);

        self.stewards(v, o, saving, ageing.is_some(), tight, dry, starving, army_owed);

        // --- 8. The first men, and everything a grown town wants more of.
        if !defend && (men < screen || (ageing == Some(Tech::CastleAge) && men < 24)) {
            self.train(v, o, false);
        }
        if !dark {
            self.camps(v, o, R::Gold);
        }
        if castle {
            self.develop(v, o, n, men);
        }
        for _ in 0..if castle && s.wood > 500 { 3 } else { 1 } {
            if v.total(B::Farm) >= self.town.farm_goal || (sowing && !castle) {
                break;
            }
            self.bans.remove(&(KIND, B::Farm as u64));
            if !self.field(v, o) {
                break;
            }
        }
        self.trade(v, o, saving, dry, farmless);
        // Feudal men beyond the screen would eat the Castle Age.
        if castle && !defend {
            self.train(v, o, false);
        }
        self.crews(v, o);
        self.rally(v, o);
    }

    /// An age is saved for only when its price is close at the present income.
    fn near_enough(&mut self, v: &View<'_>, price: Stockpile, reach: f64) -> bool {
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let wait = |need: u32, have: u32, flow: u64| {
            f64::from(need.saturating_sub(have)) / (flow as f64).max(1.0)
        };
        let far = wait(price.food, s.food, r[0]).max(wait(price.gold, s.gold, r[2]));
        if v.now < self.town.saving_off || far > reach {
            self.town.saving_since = 0;
            return false;
        }
        if self.town.saving_since == 0 {
            self.town.saving_since = v.now;
        }
        if v.now > self.town.saving_since + 220 {
            self.town.saving_since = 0;
            self.town.saving_off = v.now + 60;
            return false;
        }
        true
    }

    fn ladder(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        ageing: Option<Tech>,
        tight: bool,
        men: usize,
        pressed: bool,
    ) {
        let n = v.count;
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let castle = v.castle();
        let has = |k: B| v.total(k);
        let stranded = dark && n >= 14 && v.done(B::Mill) > 0 && s.food > 300;
        let feudal = !dark || ageing == Some(Tech::FeudalAge) || stranded;
        let gold = if has(B::MiningCamp) == 0 && feudal && self.due("first gold", v.now, 4) {
            v.w.resources_in(Some(R::Gold), super::around(v.home, 42))
                .into_iter()
                .min_by_key(|g| (distance_squared(g.tile, v.home), g.id))
                .map(|g| g.tile)
        } else {
            None
        };
        let towns = has(B::TownCenter);
        let goal = match n {
            0..=44 => 2,
            45..=69 => 3,
            70..=99 => 4,
            100..=149 => 5,
            _ => 4 + n / 45,
        }
        .min(10);
        let watch = match towns {
            0 | 1 => 0,
            2 => 10,
            3 => 22,
            _ => 36,
        };
        let price = v.building_cost(B::TownCenter);
        let settle = castle
            && towns < goal
            && towns == v.towns.len()
            && men >= watch
            && !(pressed && towns > 1);
        let spare = !dark && !castle && !(v.can(B::Blacksmith) && v.can(B::Market));
        let bar = has(B::Barracks);
        let paid = s.stone >= price.stone;
        // The schools of the answer: once it is worth an own building.
        let [bows, riders] = self.town.shares;
        let list: [(B, bool); 16] = [
            (B::Barracks, feudal && bar == 0 && (!tight || stranded)),
            (B::MiningCamp, gold.is_some() && !tight),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, ageing == Some(Tech::CastleAge) && bar < 2),
            (B::TownCenter, settle && towns < 2 && paid),
            (B::Barracks, castle && bar < 3),
            (B::SiegeWorkshop, castle && n >= 42 && has(B::SiegeWorkshop) == 0),
            (B::ArcheryRange, castle && n >= 44 && bows > 0.1 && has(B::ArcheryRange) == 0),
            (B::University, castle && n >= 52 && has(B::University) + v.done(B::Castle) == 0),
            (B::TownCenter, settle && paid),
            (
                B::Stable,
                castle && (n >= 72 || n >= 50 && riders > 0.12) && has(B::Stable) == 0,
            ),
            (B::Barracks, castle && bar < (n / 12).min(12)),
            (B::Blacksmith, castle && n >= 110 && has(B::Blacksmith) < 2),
        ];
        let want = list
            .iter()
            .find(|(k, missing)| *missing && v.can(*k) && !self.banned(KIND, *k as u64))
            .map(|x| x.0);
        let Some(kind) = want else {
            self.town.owed = None;
            return;
        };
        // A debt that is not paid in two and a half minutes steps aside for a while.
        match self.town.owed {
            Some((old, since)) if old == kind => {
                if v.now > since + 150 {
                    self.town.owed = None;
                    self.ban(KIND, kind as u64, v.now + 70);
                    return;
                }
            }
            _ => self.town.owed = Some((kind, v.now)),
        }
        let (at, reach, hands) = match kind {
            B::MiningCamp => (gold.unwrap_or(v.home), 5, 3),
            B::TownCenter => (self.homestead(v), 14, 7),
            B::Barracks | B::ArcheryRange | B::Stable => (self.gate(v), 20, 3),
            _ => (v.home, 24, 4),
        };
        self.build(v, o, kind, at, reach, hands);
        // Stone for the next town comes from the Market.
        if settle && !paid && s.gold > self.town.purse + 260 && self.due("stone", v.now, 6) {
            self.deal(v, o, TradeResource::Stone, true, 1);
        }
    }

    /// The side of the town, or of the foremost colony, that looks at the enemy.
    pub fn gate(&self, v: &View<'_>) -> TileCoord {
        let foe = |from: TileCoord| {
            self.known
                .values()
                .map(super::Known::at)
                .min_by_key(|k| (distance_squared(*k, from), *k))
        };
        let Some(first) = foe(v.home) else { return v.home };
        // Every third school stands where the war is, and others in every town: one gate alone
        // runs out of room, and under siege all of them fall together.
        let base = match v.total(B::Barracks) % 3 {
            2 => {
                let front = self.war.spearhead().unwrap_or(first);
                v.towns
                    .iter()
                    .copied()
                    .min_by_key(|t| distance_squared(*t, front))
                    .unwrap_or(v.home)
            }
            1 if v.towns.len() > 2 => v.towns[v.total(B::Barracks) / 3 % v.towns.len()],
            _ => v.home,
        };
        toward(base, foe(base).unwrap_or(first), 10)
    }

    /// Ground for the next town: where an enemy one fell, else wood and gold far from enemies.
    fn homestead(&mut self, v: &View<'_>) -> TileCoord {
        let open = |at: TileCoord, apart: i32| {
            !v.towns.iter().any(|t| near(*t, at, apart))
                && !self.known.values().any(|k| super::fort(k.kind) && near(k.at(), at, 32))
                && !self.banned(super::GOAL, key(at))
                && v.approach(at)
        };
        let taken = self
            .fallen_towns
            .iter()
            .map(|f| f.0)
            .filter(|at| open(*at, 30))
            .min_by_key(|at| (distance_squared(*at, v.home), *at));
        if let Some(at) = taken.filter(|at| near(*at, v.home, 130)) {
            return at;
        }
        let mut cells: BTreeMap<(i32, i32), ([u32; 2], TileCoord)> = BTreeMap::new();
        for (slot, kind) in [R::Wood, R::Gold].into_iter().enumerate() {
            for x in v.w.resources_in(Some(kind), super::around(v.home, 58)) {
                let cell = (x.tile.x.div_euclid(12), x.tile.y.div_euclid(12));
                let entry = cells.entry(cell).or_insert(([0; 2], x.tile));
                entry.0[slot] += u32::from(x.remaining);
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .values()
            .filter(|(_, at)| !v.towns.iter().any(|t| near(*t, *at, 18)))
            .map(|(rich, at)| {
                let plank = if self.land.wood < 1000 { 90 } else { 200 };
                let worth = i64::from(rich[0].min(6000) / plank + rich[1].min(3200) / 100);
                let away = self
                    .known
                    .values()
                    .map(|k| gap(k.at(), *at) as i64)
                    .min()
                    .unwrap_or(80)
                    .min(80);
                (gap(v.home, *at) as i64 - worth * 2 / 3 - away / 3, *at)
            })
            .collect();
        spots.sort_unstable();
        spots.into_iter().take(10).map(|s| s.1).find(|at| open(*at, 18)).unwrap_or(v.home)
    }

    /// Everything a grown town wants more of, one at a time.
    fn develop(&mut self, v: &View<'_>, o: &mut Out<'_>, n: usize, men: usize) {
        let s = v.eco.stockpile();
        let resting = |kind: B| v.b.iter().filter(|b| b.kind() == kind && b.idle()).count() >= 2;
        let rich = s.food > 1200 && s.wood > 400;
        let schools = (n / 9).clamp(4, 24) + if rich { 6 } else { 0 };
        let [bows, riders] = self.town.shares;
        let part = |share: f64| (schools as f64 * share * 1.1).round() as usize;
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        let towers = [B::WatchTower, B::GuardTower, B::Keep].iter().map(|k| v.total(*k)).sum::<usize>();
        // A raided town gets a tower where its people die.
        if self.losses.len() >= 4 && towers < 1 + v.towns.len() && s.stone >= 225 {
            plans.push((B::WatchTower, usize::MAX, 4));
        }
        if men >= 16 && s.stone >= 650 {
            plans.push((B::Castle, v.towns.len(), 8));
        }
        if bows > 0.1 && n >= 60 && !resting(B::ArcheryRange) {
            plans.push((B::ArcheryRange, part(bows).max(1), 3));
        }
        if riders > 0.12 && n >= 70 && !resting(B::Stable) {
            plans.push((B::Stable, part(riders).max(1), 3));
        }
        if !resting(B::Barracks) || rich {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 85 {
            plans.push((B::SiegeWorkshop, 1 + n / 90, 3));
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
                B::Barracks | B::ArcheryRange | B::Stable => self.gate(v),
                B::WatchTower => {
                    let at = self.losses.back().map_or(v.home, |l| l.1);
                    let town = v.towns.iter().copied().min_by_key(|t| distance_squared(*t, at));
                    toward(at, town.unwrap_or(v.home), 4)
                }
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
            self.build(v, o, kind, at, 24, hands);
            break;
        }
    }

    fn learn_trades(&mut self, v: &View<'_>, o: &mut Out<'_>, r: [usize; 4], hold: bool) {
        let r = r.map(|d| d as f64);
        let total: f64 = r.iter().sum();
        let farms = v.done(B::Farm) as f64;
        let list = [
            (Tech::DoubleBitAxe, r[1].max(60.) * 0.2),
            (Tech::HorseCollar, farms * 2.),
            (Tech::Wheelbarrow, total * 0.09),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 2.4),
            (Tech::GoldMining, r[2] * 0.15),
            (Tech::HandCart, total * 0.08),
            (Tech::GoldShaftMining, r[2] * 0.13),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * 1.4),
        ];
        let mut best: Option<(f64, Tech, EntityId)> = None;
        for (tech, gain) in list {
            let Some(place) = self.desk(v, tech, 2) else { continue };
            let c = v.tech_cost(tech);
            // Whatever repays its price within eight minutes comes before the next field.
            let worth = gain * 8. / f64::from(c.food + c.wood + c.gold + c.stone).max(1.);
            if worth > 1. && best.is_none_or(|b| worth > b.0) {
                best = Some((worth, tech, place));
            }
        }
        let Some((worth, tech, building)) = best else { return };
        let cost = v.tech_cost(tech);
        if o.pay(cost) {
            self.send(o, Order::Research { building, tech }, "trade tech", TECH, tech as u64);
        } else if hold && worth > 1.25 {
            o.save(cost);
        }
    }

    /// Steel for the lines we really have or are about to train.
    fn study(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (s, r) = (v.eco.stockpile(), v.eco.state.recent_deliveries);
        let men = v.men.len();
        let mut held = 0;
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        for (tech, people, army, hold) in STEEL {
            if v.count < people || men < army {
                continue;
            }
            let Some(place) = self.desk(v, tech, 2) else { continue };
            if used.contains(&place) {
                continue;
            }
            if let Some((lines, need)) = counter::serves(tech)
                && self.men_of(lines) < need
            {
                continue;
            }
            let c = v.tech_cost(tech);
            if o.pay(c) {
                used.insert(place);
                let order = Order::Research { building: place, tech };
                self.send(o, order, "steel", TECH, tech as u64);
            } else if hold
                && held < 2
                && u64::from(c.food) <= u64::from(s.food) + r[0]
                && u64::from(c.gold) <= u64::from(s.gold) + r[2]
            {
                held += 1;
                o.save(c);
            }
        }
    }

    fn ram(v: &View<'_>) -> Option<U> {
        let options = v.options(B::SiegeWorkshop);
        options
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            .or_else(|| options.iter().find(|k| rules::unit_profile(**k).range <= 2))
            .copied()
    }

    /// The rams of the hosts are paid before recruits and fields, or no host can open a fort: 63
    /// of a hundred fallen men once died to arrows from roofs (r3_117).
    fn rams_first(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::SiegeWorkshop) == 0 {
            return;
        }
        let Some(kind) = Self::ram(v) else {
            self.war.ramless = true;
            return;
        };
        let wanted = (v.men.len() / 30 + 3).min(14);
        let price = v.unit_cost(kind);
        for shop in v.b.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.idle()) {
            if self.town.rams >= wanted {
                return;
            }
            if !o.pay(price) {
                o.save(price);
                return;
            }
            self.town.rams += 1;
            self.send(o, Order::Train { building: shop.id(), kind }, "ram", NONE, 0);
        }
    }

    /// Each school trains the line that lacks most against the wanted army. Without gold spears
    /// and skirmishers stand in for the swords, and full stores ask for no exact share.
    fn train(&mut self, v: &View<'_>, o: &mut Out<'_>, raided: bool) {
        let men = v.men.len();
        if v.eco.free_population() == 0
            || (v.eco.state.food_upkeep_shortage && men > 30)
            || v.age == Age::Dark
        {
            return;
        }
        let mut room = v.eco.free_population() as usize;
        let front = self.war.spearhead().unwrap_or(v.home);
        let mut makers: Vec<&Building> =
            v.b.iter().filter(|b| b.complete() && counter::SCHOOLS.contains(&b.kind())).collect();
        makers.sort_by_key(|b| {
            (b.state.production_queue.len(), distance_squared(b.center(), front), b.id())
        });
        let blade = self.town.blade;
        let mut batch: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        for b in makers {
            if room == 0 {
                break;
            }
            let deep = match o.bank.food {
                2001.. => 5,
                901.. => 3,
                250.. => 2,
                _ => 1,
            };
            if b.state.production_queue.len() >= deep {
                continue;
            }
            let whole = self.book.have.values().sum::<f64>().max(700.);
            let mut best: Option<(f64, U, U, Stockpile)> = None;
            for (kind, line) in self.fighters(v, b.kind()) {
                let cost = v.unit_cost(kind);
                if !o.has(cost) {
                    continue;
                }
                let want = self.book.want.get(&line).copied().unwrap_or(0.);
                let have = self.book.have.get(&line).copied().unwrap_or(0.) / whole;
                let mut lack = want - have;
                // The blade is always welcome; a spear takes its place when the gold is out.
                if Some(line) == blade {
                    lack = lack.max(0.005);
                } else if line == U::Spearman && (o.bank.gold < 60 || raided && men < 12) {
                    lack = lack.max(0.002);
                } else if o.bank.food > 1500 && want > 0.03 {
                    lack = lack.max(0.001);
                }
                if lack > 0. && best.is_none_or(|x| lack > x.0) {
                    best = Some((lack, kind, line, cost));
                }
            }
            let Some((_, kind, line, cost)) = best else { continue };
            if o.pay(cost) {
                room -= 1;
                let price = self.book.stat(kind).price;
                *self.book.have.entry(line).or_default() += price;
                batch.entry(kind).or_default().push(b.id());
            }
        }
        for (kind, buildings) in batch {
            // Five buildings are the most one order may name.
            for part in buildings.chunks(5) {
                let order = Order::TrainBatch { buildings: part.to_vec(), kind };
                self.send(o, order, "recruits", NONE, 0);
            }
        }
    }

    /// Schools rally to one post: whoever is trained walks there without another order.
    fn rally(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("rally", v.now, 20) {
            return;
        }
        for b in v.b.iter().filter(|b| {
            b.complete() && (counter::SCHOOLS.contains(&b.kind()) || b.kind() == B::SiegeWorkshop)
        }) {
            let base = v
                .towns
                .iter()
                .copied()
                .min_by_key(|t| distance_squared(*t, b.center()))
                .unwrap_or(v.home);
            let post = self.war.post(base);
            if self.town.rallies.get(&b.id()).is_some_and(|p| near(*p, post, 6)) {
                continue;
            }
            let at = self.standable(v, post);
            self.town.rallies.insert(b.id(), post);
            let Ok(ground) = WorldPosition::from_tile_center(at) else { continue };
            let order = Order::SetRally { building: b.id(), target: RallyTarget::Ground(ground) };
            self.send(o, order, "rally", NONE, 0);
        }
    }

    fn deal(&mut self, v: &View<'_>, o: &mut Out<'_>, what: TradeResource, buy: bool, lots: u32) {
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let building = market.id();
        let order = Order::MarketTrade { building, resource: what, buy, lots };
        self.send(o, order, if buy { "buy" } else { "sell" }, NONE, 0);
    }

    /// Whatever lies idle becomes what is short. The gold of an age is not for trading.
    fn trade(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool, dry: bool, farmless: bool) {
        if v.done(B::Market) == 0 || !self.due("market", v.now, 2) {
            return;
        }
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let gold = s.gold.saturating_sub(self.town.purse);
        let p = v.eco.market_prices();
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food) = (cost(p.wood), cost(p.food));
        let castle = v.castle();
        let owed =
            self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood);
        let plenty = if v.age == Age::Castle { 800 } else { 500 };
        let hungry = s.food < if saving { if castle { 1000 } else { 800 } } else { 180 };
        let keep =
            if castle && v.count >= 60 { 750 } else if v.towns.len() < 3 { 200 } else { 100 };
        use TradeResource as T;
        if (dry && s.wood < 400 || owed || s.wood < 130) && gold >= wood + 60 {
            let lots = if gold > 4 * wood && s.wood < 200 { 2 } else { 1 };
            self.deal(v, o, T::Wood, true, lots);
        } else if (hungry && gold >= food + 160 && (food < 350 || gold > 900))
            || (!saving && gold > plenty && s.food < 700 && food < 300)
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= keep + 100 && p.stone > 40 && s.gold < 900 {
            self.deal(v, o, T::Stone, false, 1);
        } else if s.wood > 2500 && s.gold < 3000 {
            // Wood beyond any plan: any price is a good price (r3_142).
            self.deal(v, o, T::Wood, false, 4);
        } else if s.wood > if castle || r[2] > 60 { 900 } else { 400 } && p.wood > 25 {
            self.deal(v, o, T::Wood, false, if s.wood > 1600 { 3 } else { 1 });
        } else if !saving
            && p.food > 25
            && ((s.food > 1800 && s.gold < 500) || (s.food > 1000 && (s.gold < 80 || s.wood < 100)))
        {
            self.deal(v, o, T::Food, false, if s.food > 2600 { 3 } else { 1 });
        } else if farmless && s.food < 600 && gold >= food + 100 {
            self.deal(v, o, T::Food, true, 1);
        } else if castle && saving && s.gold < self.town.purse && s.wood > 500 && p.wood > 30 {
            self.deal(v, o, T::Wood, false, 1);
        }
    }

    /// One standing order for each Steward: how to divide the hands. Told only when it changes.
    #[allow(clippy::too_many_arguments)]
    fn stewards(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        saving: bool,
        ageing: bool,
        tight: bool,
        dry: bool,
        starving: bool,
        army_owed: bool,
    ) {
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let n = v.count;
        let castle = v.castle();
        let farms = v.total(B::Farm);
        let owed =
            self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood);
        let short_wood = s.wood < 175 && r[1] < 110 && n >= 12;
        let short_gold = s.gold < 250 && r[2] < (n as u64 * 3).clamp(70, 260);
        let short_food = s.food < 235 && r[0] < (n as u64 * 8).max(140);
        let mut w: [u8; 4] = match v.age {
            _ if self.town.boxed && s.food > 300 => [5, 95, 0, 0],
            _ if tight && v.age != Age::Dark => [10, 84, 6, 0],
            _ if dry => [50, 4, 46, 0],
            Age::Dark if starving && r[0] == 0 && farms == 0 => [10, 90, 0, 0],
            Age::Dark if ageing => [38, 48, 14, 0],
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            Age::Feudal if v.done(B::Market) == 0 && short_wood => [30, 55, 15, 0],
            Age::Feudal if short_food && s.gold > 300 => [63, 26, 11, 0],
            Age::Feudal if short_gold && !short_wood => [43, 26, 31, 0],
            Age::Feudal if short_wood => [39, 43, 18, 0],
            Age::Feudal if saving => [57, 27, 16, 0],
            Age::Feudal => [49, 35, 16, 0],
            _ if owed && s.food > 260 => [20, 70, 10, 0],
            _ if !v.can(B::Farm) => [23, 36, 41, 0],
            // Nobody can work fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && farms * 3 < self.town.farm_goal * 2 => [32, 58, 10, 0],
            _ if s.food < 200 && s.gold > 400 => [72, 26, 2, 0],
            _ if s.gold > 700 && s.food < 700 && self.town.purse == 0 => [68, 25, 5, 2],
            _ if s.food > 3000 => [16, 38, 44, 2],
            _ if s.wood > 900 => [58, 6, 34, 2],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 42, 2],
            _ => [53, 25, 20, 2],
        };
        if castle && v.done(B::MiningCamp) > 0 {
            // Five miners fill a tile of gold; whoever is sent beyond that stands in line.
            let most = (self.land.gold_room * 100 / n.max(1) + 3).min(100) as u8;
            let over = w[2].saturating_sub(most);
            w[2] -= over;
            w[0] += over;
        }
        // A Castle beside each town is stone, and two hands in a hundred never bring 650 of it.
        if castle && n >= 56 && s.stone < 700 && v.total(B::Castle) < v.towns.len() && s.food > 200 {
            let extra = w[0].min(5);
            w[0] -= extra;
            w[3] += extra;
        }
        let training = castle && !saving && !army_owed && n < 230;
        // Each new share sets hands walking (r3_144): a grown town hears it seldom.
        let tell = self.due("steward", v.now, if n < 40 { 5 } else { 14 });
        for (seat, report) in v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .flat_map(|b| b.garrison())
            .filter_map(|g| g.steward.as_ref().map(|r| (g.id, r)))
            .filter(|_| tell)
        {
            if report.weights != w || report.training != training || report.cap != 100 {
                let order = Order::StewardSettings { unit: seat, weights: w, cap: 100, training };
                self.send(o, order, "steward", NONE, 0);
            }
        }
        // Every further Town Center gets a Steward of its own.
        let empty: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .filter(|b| !b.garrison().iter().any(|g| g.kind == U::Steward))
            .collect();
        if empty.is_empty() {
            return;
        }
        let roaming = v.w.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && let Some(town) =
                empty.iter().min_by_key(|t| distance_squared(t.center(), steward.tile()))
            && self.due("seat", v.now, 6)
        {
            let order = Order::Garrison { unit: steward.id(), building: town.id() };
            self.send(o, order, "seat", NONE, 0);
        }
        let queued = v.b.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if castle && roaming.is_empty() && !queued && !saving && !army_owed && n >= 60 {
            let cost = v.unit_cost(U::Steward);
            if let Some(town) = empty.iter().min_by_key(|t| t.state.production_queue.len()) {
                if o.pay(cost) {
                    let order = Order::Train { building: town.id(), kind: U::Steward };
                    self.send(o, order, "new steward", NONE, 0);
                } else if n >= 105 && v.men.len() >= 60 && s.food > 600 && s.gold > 500 {
                    // The whole price is put aside: a part of it never grows into the rest.
                    o.save(cost);
                }
            }
        }
    }
}

/// The public table is built anew on every question.
pub fn table() -> &'static [rules::Technology] {
    static ROWS: std::sync::OnceLock<Vec<rules::Technology>> = std::sync::OnceLock::new();
    ROWS.get_or_init(rules::technologies)
}
