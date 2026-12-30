//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the next age, the next Town Center, steel, engines,
//! the army that is owed, Villagers from every town, camps, fields, schools, and swords from
//! everything that is left. (The list and its thresholds grew out of Standing Orders r3_122.)
use super::{Ai, KIND, NONE, Out, TECH, View, key, near, toward};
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
    // Market sales and labour can anticipate a bill before it's payable.
    pub bullion: u32,
    pub works: Option<B>,
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    /// Kinds of soldiers we have or train: swords, spears, riders, rams.
    host: [usize; 4],
    weights: [u8; 4],
    told: u64,
    carts: usize,
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is put
/// aside while a minute of harvest can bring it.
const STEEL: [(Tech, usize, usize, bool); 31] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, true),
    (Tech::Forging, 26, 9, true),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::ChainMailArmor, 40, 13, true),
    (Tech::IronCasting, 45, 16, true),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::Squires, 40, 20, false),
    (Tech::Arson, 40, 24, false),
    (Tech::Pikeman, 45, 25, false),
    (Tech::Fletching, 90, 40, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::LightCavalry, 90, 60, false),
    (Tech::ScaleBardingArmor, 95, 50, false),
    (Tech::Cavalier, 110, 50, false),
    (Tech::ChainBardingArmor, 120, 70, false),
    (Tech::PlateBardingArmor, 135, 80, false),
    (Tech::Paladin, 170, 130, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::BodkinArrow, 120, 70, false),
    (Tech::Masonry, 110, 70, false),
    (Tech::Bloodlines, 100, 80, false),
    (Tech::Halberdier, 100, 80, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::MurderHoles, 120, 80, false),
    (Tech::GuardTower, 150, 90, false),
    (Tech::Hussar, 140, 100, false),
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
        let row = match v.w.civilisation() {
            Some(c) => c.technologies().iter().find(|r| r.tech == tech)?,
            None => rules::technology(tech)?,
        };
        let unlocked = match v.w.civilisation() {
            Some(c) => c.meets_technology_prerequisite(row,&v.techs),
            None => row.prerequisite.is_none_or(|p| v.eco.has_researched(p)),
        };
        if row.age > v.age || !unlocked {
            return None;
        }
        v.b.iter()
            .filter(|b| b.kind() == row.building && b.complete())
            .min_by_key(|b| (b.state.production_queue.len(), b.id()))
            .filter(|b| b.state.production_queue.len() <= queue)
            .map(Building::id)
    }

    /// The percentage of all hands that cut stone: every town costs a hundred, every Tower more.
    pub fn masons_share(&self, v: &View<'_>) -> usize {
        let s = v.eco.stockpile();
        if self.land.stone_room == 0 || v.count < 28 || s.food < 60 || !v.castle() {
            return 0;
        }
        let share = match s.stone {
            900.. => 1,
            500.. => 4,
            _ if v.count < 60 => 8,
            _ => 10,
        };
        share.min(self.land.stone_room * 100 / v.count.max(1))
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
        self.count_host(v);

        self.survey(v);
        if self.labor.direct {self.seed_stock(v,o);}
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
            rules::technology(tech).is_some_and(|row| {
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
                if (n >= 76 && men >= 18 || n >= 97 && men >= 12 || n >= 61 && men >= 32)
                    && (v.towns.len() >= 3 || n >= 90)
                    && danger <= 0.65 * men as f64 =>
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
                // Start saving with enough income to cover the food. Gold
                // accumulates separately, including from market trades.
                self.near_enough(v, cost, 3.5) || (s.gold + 240 >= cost.gold
                    && (r[0] >= 340 || s.food + 260 >= cost.food))
                    || (n >= 98 && r[0] >= 420 && (r[2] >= 80 || s.gold >= 280 || r[1] >= 320))
            } else {
                // While the price is far off another Villager pays for himself.
                s.food * 2 >= cost.food || n >= 33
            };
            if saving {
                self.town.purse = cost.gold;
                let yard = v.b.iter().find(|b| b.kind() == B::TownCenter && b.complete() && b.idle());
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

        if !saving && castle && !v.eco.has_researched(Tech::Loom) && n>=36 && self.due("armor",v.now,22)
            && let Some(building)=self.desk(v,Tech::Loom,1) && o.pay(v.tech_cost(Tech::Loom))
        {
            self.send(o,Order::Research{building,tech:Tech::Loom},"loom",TECH,Tech::Loom as u64);
        }

        // --- 3. The land: nothing a grown town buys is worth more than another town.
        let pressed = danger > 0.7 * men as f64 + 3.0;
        // The wood of a town must never keep the people of the others without a roof.
        if castle && free < 3 && v.total(B::House) == v.done(B::House) {
            self.build(v, o, B::House, v.hold(v.home), 20, 2);
        }
        let barracks = (ageing == Some(Tech::CastleAge) || castle) && v.total(B::Barracks) == 0
            && n >= 22 && free > 0;
        if barracks && (pressed || alarm > 0 || bleeding)
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        // The schools must have first claim on wood for a short interval.
        // Otherwise new fields, rams and colonies can keep us in Castle
        // Age even when every mine in the kingdom is working.
        self.town.works = None;
        if v.age == Age::Castle && ageing.is_none() && !ready(Tech::ImperialAge)
            && (v.towns.len() >= 3 || n >= 62) && n >= 49
        {
            self.schools(v, o);
        }
        self.financing(v, o, saving, defend || (danger > 10. && danger > men as f64 * 0.5));
        self.settle(v, o, pressed);
        if barracks {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }

        // --- 4. What pays for itself, then steel, then engines.
        let share = if n < 55 { n / 6 } else if n < 90 { n * 3 / 10 } else if n < 140 { n / 2 } else { n * 4 / 5 };
        let army_owed = castle
            && men < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && men < 400;
        let settled = v.done(B::Market) > 0 && v.done(B::Blacksmith) > 0;
        if !defend && !dark && (castle || settled) && !saving {
            self.learn_trades(v, o, r, !saving && !army_owed);
        }
        if v.castle() && v.done(B::Barracks)>0 {
            self.specialists(v,o);
        }
        if !defend && !dark && (men >= 8 || (men >= 3 && !saving)) {
            self.study(v, o);
        }
        if castle && !defend && men >= 12 && free >= 3
            && (v.age == Age::Imperial || ageing.is_some() || men >= 48 || alarm > 7)
        {
            self.rams_first(v, o);
        }
        if army_owed && !defend {
            self.train(v, o, false);
        }

        // --- 5. Villagers without a pause, in every town.
        let queued: usize = v
            .b
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let idle = v.v.iter().filter(|u| u.idle()).count();
        let cap = match v.age {
            Age::Dark => 24,
            Age::Feudal => 40,
            _ if n >= 65 && (danger > 12.0 && men < n/2 || bleeding && men < 20) => 0,
            _ if n >= 45 && idle * 4 > n => 0,
            _ => (110 + 45 * v.towns.len()).min(440),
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
            if Some(town.id()) == click {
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

        // --- 6. What the town cannot live without.
        if v.total(B::TownCenter) == 0 {
            let at = v.v.first().map_or(v.home, |u| u.tile());
            self.build(v, o, B::TownCenter, at, 30, 8);
        }
        let open_house = v.total(B::House) - v.done(B::House);
        let full = free == 0 && open_house == 0;
        let schools = v.done(B::Barracks) + v.done(B::SiegeWorkshop) + v.done(B::Stable);
        let makers = v.towns.len() + if castle { schools } else { schools.min(2) };
        let margin = 2 + 2 * makers;
        let house = free + 5 * open_house < margin && open_house < 2 + makers / 4;
        // Houses of a large realm stand round all its Town Centers.
        let turn = (v.now / 6) as usize % v.towns.len().max(1);
        let suburb = if n < 45 { v.home } else { v.towns.get(turn).copied().unwrap_or(v.home) };
        if full || (house && !castle) {
            self.build(v, o, B::House, suburb, 20, if full { 2 } else { 1 });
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
        if v.total(B::Mill) == 0 && (n >= 7 || (n >= 6 && s.food < 60)) {
            let at = v
                .w
                .resources_in(Some(R::Food), super::around(v.home, 16))
                .into_iter()
                .filter(|f| !v.w.known_water(f.tile))
                .min_by_key(|f| (distance_squared(f.tile, v.home), f.id))
                .map_or(v.home, |f| f.tile);
            self.build(v, o, B::Mill, at, 8, 1);
        }
        // Fund both age requirements before spare farms and camps.
        // On rich food starts we can easily leave a full age in the
        // granary while adding fields. Protect the timber early.
        if !dark && !castle && ageing.is_none() && v.done(B::Mill) > 0
            && (tight || n >= 22 || s.food >= 320)
        {
            if v.total(B::Market) == 0 {
                self.build(v, o, B::Market, v.home, 24, 4);
            }
            if v.total(B::Blacksmith) == 0 {
                self.build(v, o, B::Blacksmith, v.home, 22, 4);
            }
        }
        if castle && v.towns.len()>=3 && n>=55 && self.due("stockade",v.now,18) {
            self.watch(v,o);
        }
        if v.done(B::Mill) > 0 && (!self.labor.direct || v.total(B::Farm)>=n/3 || r[1]<n*4) {
            self.camps(v, o, R::Wood);
        }
        if house && castle && !full {
            self.build(v, o, B::House, suburb, 22, 1);
        }

        // --- 7. Fields up to the floor of this stage.
        let farms = v.total(B::Farm);
        self.town.farm_goal = if farmless || o.bank.food > 5000 {
            0
        } else if starving {
            (n * 3 / 5).max(3)
        } else if dark {
            if n < 10 { 0 } else { (n * 45 / 100).saturating_sub((self.land.wild / 90) as usize) }
        } else {
            let share = if !castle { 45 } else if s.food > 2500 { 36 } else { 53 };
            (n * share / 100).saturating_sub((self.land.wild / 140) as usize)
        };
        let floor = if tight {
            2
        } else if dark {
            if starving { 6 } else { 4 }
        } else if v.total(B::Market) == 0 {
            6
        } else if v.total(B::Blacksmith) == 0 {
            9
        } else if !castle {
            18
        } else {
            16 + 10 * v.towns.len().saturating_sub(1)
        };
        let sowing = farms < self.town.farm_goal.min(floor);
        if sowing {
            self.field(v, o);
        }

        // --- 8. The kit of the new towns, the quarry, and the building owed next.
        if castle && n >= 32 && self.land.gold_room < 5 + n/6 && s.gold < 720 {
            self.camps(v, o, R::Gold);
        }
        self.kit(v, o);
        if castle && !tight {
            self.camps(v, o, R::Stone);
        }
        self.outposts(v,o);
        self.ladder(v, o, ageing, tight);
        self.stewards(v, o, saving, ageing, tight, dry, starving, army_owed);

        // --- 9. The first men, and everything a grown town wants more of.
        if !defend && (men < screen || (ageing == Some(Tech::CastleAge) && men < 5)) {
            self.train(v, o, false);
        }
        if !dark {
            self.camps(v, o, R::Gold);
        }
        if castle {
            self.develop(v, o, n);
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
        if n>=145 && men>=55 && !saving && !defend {
            self.caravans(v,o);
        }
        self.trade(v, o, saving, dry, farmless);
        // Feudal men beyond the screen would eat the Castle Age.
        if castle && !defend {
            self.train(v, o, false);
        }
        if self.labor.direct {self.allocate(v,o);} else {self.crews(v, o);}
        self.rally(v, o);
    }

    /// Choose a second distinct school even if the usual one is unavailable.
    /// Draw on prepaid crops only for the last missing timber. The Steward
    /// buys new reseeds or a camp between consecutive decisions.
    fn schools(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let options = [B::SiegeWorkshop,B::University,B::Monastery,B::Castle];
        let pending = options.iter().filter(|b| v.total(**b) > 0).count();
        if pending >= 2 || (pending == 1 && v.count < 58) {return;}
        let Some(kind) = options.into_iter().find(|k| {
            v.can(*k) && v.total(*k)==0 && !self.banned(KIND,*k as u64)
                && o.bank.stone >= v.building_cost(*k).stone
        }) else {return};
        self.town.works = Some(kind);
        let price = v.building_cost(kind);
        // Keep a low housing margin intact when making a deposit.
        if o.bank.wood < price.wood && v.total(B::TownCenter) >= 3 && self.grab.treks.is_empty() {
            self.save_timber(v,o,price.wood,true);
        }
        let town = (v.now/12) as usize % v.towns.len().max(1);
        let base = v.towns.get(town).copied().unwrap_or(v.home);
        self.build(v,o,kind,base,24,5);
    }

    /// Fund the promotion of the entire sword army. Start with gold,
    /// leaving food available for growth until research can begin.
    fn financing(&mut self,v:&View<'_>,o:&mut Out<'_>, saving:bool, emergency:bool) {
        self.town.bullion = 0;
        if emergency || !v.castle() {return;}
        let n = v.count;
        let size = v.men.len();
        if v.age == Age::Castle && !v.studying(Tech::ImperialAge) {
            if saving || n>=62 && size>=13 && (v.done(B::Barracks)>=2 || n>=78)
                && (v.eco.has_researched(Tech::LongSwordsman) || Self::lacks(v,Tech::LongSwordsman) || size>=24) {
                let price = v.tech_cost(Tech::ImperialAge);
                self.town.bullion = price.gold;
                if !saving {
                    let ceiling = if n < 74 {price.gold/2} else {price.gold};
                    o.bank.gold = o.bank.gold.saturating_sub(ceiling);
                }
            }
            return;
        }
        if size < 15 {return;}
        for tech in [Tech::TwoHandedSwordsman,Tech::Champion,Tech::BlastFurnace,Tech::PlateMailArmor] {
            if v.eco.has_researched(tech) || v.studying(tech) || Self::lacks(v, tech)
                || self.banned(TECH,tech as u64) {continue;}
            if v.age == Age::Castle {
                // A head start on steel, without starving recruits for three minutes.
                let price = v.tech_cost(tech);
                self.town.bullion = price.gold.min(180);
                o.bank.gold = o.bank.gold.saturating_sub(self.town.bullion);
                return;
            }
            let Some(building) = self.desk(v,tech,2) else {continue};
            let c = v.tech_cost(tech);
            self.town.bullion = c.gold;
            if o.pay(c) {
                self.send(o,Order::Research{building,tech},"promotion",TECH,tech as u64);
                self.ban(TECH,tech as u64,v.now+2);
            } else {
                o.bank.gold = o.bank.gold.saturating_sub(c.gold);
                if v.eco.stockpile().gold + 95 >= c.gold ||
                    v.eco.state.recent_deliveries[2] >= 130 {
                    o.bank.food = o.bank.food.saturating_sub(c.food);
                }
            }
            return;
        }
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
        if v.now > self.town.saving_since + 200 {
            self.town.saving_since = 0;
            self.town.saving_off = v.now + 60;
            return false;
        }
        true
    }

    fn ladder(&mut self, v: &View<'_>, o: &mut Out<'_>, ageing: Option<Tech>, tight: bool) {
        let n = v.count;
        let s = v.eco.stockpile();
        let dark = v.age == Age::Dark;
        let castle = v.castle();
        let has = |k: B| v.total(k);
        let stranded = dark && n >= 14 && v.done(B::Mill) > 0 && s.food > 300;
        let feudal = !dark || ageing == Some(Tech::FeudalAge) || stranded;
        let gold = if self.land.gold_room == 0
            && has(B::MiningCamp) < 2
            && feudal
            && self.due("first gold", v.now, 4)
        {
            v.w.resources_in(Some(R::Gold), super::around(v.home, 42))
                .into_iter()
                .min_by_key(|g| (distance_squared(g.tile, v.home), g.id))
                .map(|g| g.tile)
        } else {
            None
        };
        let spare = !dark && !castle && !(v.can(B::Blacksmith) && v.can(B::Market));
        let bar = has(B::Barracks);
        let two = has(B::TownCenter) >= 2;
        let soldiers_first =
            feudal && !dark && !tight && (self.losses.len() >= 2 || v.now > 1440 || self.war.danger() > 2.5);
        let list: [(B, bool); 13] = [
            // Market and Blacksmith open the Castle Age; the Barracks waits for the click, unless
            // somebody comes (r3_138).
            (B::Barracks, bar == 0 && (stranded || soldiers_first)),
            (B::MiningCamp, gold.is_some() && !tight),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Barracks, bar == 0 && (castle || ageing == Some(Tech::CastleAge))),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, castle && two && bar < 2),
            (B::SiegeWorkshop, castle && two && n >= 41 && has(B::SiegeWorkshop) == 0),
            (B::University, castle && n >= 78 && has(B::University) + v.done(B::Castle) == 0),
            (B::Barracks, castle && bar < (n / 13).min(14)),
            (B::Stable, castle && n >= 84 && has(B::Stable) == 0),
            (B::Blacksmith, castle && n >= 120 && has(B::Blacksmith) < 2),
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
            B::Barracks => (self.gate(v), 20, 3),
            _ => (v.home, 24, 4),
        };
        self.build(v, o, kind, at, reach, hands);
    }

    /// Where the next school stands: every second one in the town next to the war, the others in
    /// turn, always on the side that looks at the enemy.
    fn gate(&self, v: &View<'_>) -> TileCoord {
        let bars = v.total(B::Barracks);
        let front = self.war.front().unwrap_or(v.home);
        let base = if bars % 2 == 1 || v.towns.len() < 2 {
            v.hold(front)
        } else {
            v.towns.get(bars / 2 % v.towns.len()).copied().unwrap_or(v.home)
        };
        toward(base, if front == v.home { TileCoord::new(base.x + 9, base.y) } else { front }, 10)
    }

    /// Everything a grown town wants more of, one at a time.
    fn develop(&mut self, v: &View<'_>, o: &mut Out<'_>, n: usize) {
        let s = v.eco.stockpile();
        let resting = v.b.iter().filter(|b| b.kind() == B::Barracks && b.idle()).count() >= 2;
        let rich = s.food > 1200 && s.wood > 400;
        let schools = (n / 9).clamp(4, 40) + if rich { 6 } else { 0 };
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if !resting || rich {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 85 {
            plans.push((B::SiegeWorkshop, 1 + n / 80, 3));
        }
        if n >= 90 && s.wood > 350 {
            plans.push((B::University, 1, 4));
            plans.push((B::Stable, 1 + n / 33, 3));
        }
        if n >= 150 && s.stone >= 950 {
            plans.push((B::Castle, v.towns.len() / 3 + 1, 8));
        }
        for (kind, wanted, hands) in plans {
            if v.total(kind) >= wanted
                || v.total(kind) > v.done(kind) + 1 + n / 150
                || !v.can(kind)
                || self.banned(KIND, kind as u64)
            {
                continue;
            }
            let front = v.hold(self.war.front().unwrap_or(v.home));
            let at = match kind {
                B::Barracks => self.gate(v),
                B::Castle | B::SiegeWorkshop => front,
                _ => v.home,
            };
            self.build(v, o, kind, at, 22, hands);
            break;
        }
    }

    fn learn_trades(&mut self, v: &View<'_>, o: &mut Out<'_>, r: [usize; 4], hold: bool) {
        let r = r.map(|d| d as f64);
        let total: f64 = r.iter().sum();
        let farms = v.done(B::Farm) as f64;
        let list = [
            (Tech::DoubleBitAxe, r[1].max(180.) * 0.2),
            (Tech::HorseCollar, farms.max(14.) * 2.),
            (Tech::Wheelbarrow, if v.towns.len()<2 {0.} else {total*0.09}),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 2.4),
            (Tech::GoldMining, r[2] * 0.15),
            (Tech::HandCart, total * 0.095),
            (Tech::GoldShaftMining, r[2] * 0.13),
            (Tech::StoneMining, r[3] * 0.2),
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

    /// Some nations use local barracks infantry instead of the usual
    /// sword line. Check what the next upgrade actually makes available.
    fn specialists(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let Some(c) = v.w.civilisation() else { return };
        let ordinary = c.has_training(B::Barracks,|k| k==U::LongSwordsman);
        let mut choices=Vec::new();
        for row in c.technologies().iter().filter(|row| row.age<=v.age
            && row.building==B::Barracks && row.civilisation_specific && !row.unlocks.is_empty())
        {
            let Some(b) = self.desk(v,row.tech,2) else { continue };
            let Some(power) = row.unlocks.iter().filter_map(|k| c.unit_profile(*k))
                .filter(|p| p.armed && p.line!=U::Spearman).map(|p|p.strength).max() else {continue};
            let price = v.tech_cost(row.tech);
            let low = price.food+price.gold+price.wood<325;
            if !low && v.men.len()<32 {continue;}
            if ordinary && !row.upgrades.contains(&U::Militia) && (v.count<120 || power<850) {continue;}
            choices.push((std::cmp::Reverse(power),row.tech as u16,row.tech,b,price));
        }
        if let Some((_,_,tech,building,cost))=choices.into_iter().min_by_key(|r|(r.0,r.1)) {
            if o.pay(cost) {
                self.send(o,Order::Research{building,tech},"native",TECH,tech as u64);
            } else if v.men.len()>=8 && self.near_native(v,cost) {
                o.save(cost);
            }
        }
    }

    fn near_native(&self,v:&View<'_>,cost:Stockpile)->bool {
        let s=v.eco.stockpile();
        let r=v.eco.state.recent_deliveries;
        u64::from(cost.food.saturating_sub(s.food))<=r[0] &&
            u64::from(cost.gold.saturating_sub(s.gold))<=r[2]
    }

    fn study(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (s, r) = (v.eco.stockpile(), v.eco.state.recent_deliveries);
        let men = v.men.len();
        let mut held = 0;
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let pikes = [(Tech::Pikeman, 0, 10, true), (Tech::Halberdier, 0, 30, true)];
        let riders = self.war.riders() >= 8;
        for (tech, people, army, hold) in pikes.into_iter().filter(|_| riders).chain(STEEL) {
            if v.count < people || men < army {
                continue;
            }
            if matches!(tech,Tech::Cavalier|Tech::Paladin|Tech::ScaleBardingArmor|
                Tech::ChainBardingArmor|Tech::PlateBardingArmor) &&
                self.town.host[2]<12 && !Self::lacks(v,Tech::TwoHandedSwordsman) {continue;}
            let Some(place) = self.desk(v, tech, 2) else { continue };
            if used.contains(&place) {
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

    fn count_host(&mut self, v: &View<'_>) {
        let mut host = [0; 4];
        let queued = v.b.iter().flat_map(|b| b.state.queued_units());
        for kind in v.men.iter().map(|u| u.kind()).chain(queued) {
            let t = self.of(kind);
            let slot = if t.siege || kind == U::BatteringRam {
                3
            } else if t.rider {
                2
            } else if t.spear {
                1
            } else {
                0
            };
            host[slot] += usize::from(kind != U::Villager && kind != U::Steward);
        }
        self.town.host = host;
    }

    fn ram(v: &View<'_>) -> Option<U> {
        let options = v.options(B::SiegeWorkshop);
        options
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            .or_else(|| options.iter().find(|k| {
                // In some rosters elephants have the ram's job. A short
                // range alone would also admit the unarmed Engineer.
                v.w.civilisation().and_then(|c| c.unit_profile(**k))
                    .is_some_and(|p| p.armed && p.range == 1)
            }))
            .copied()
    }

    /// The rams of the hosts are paid before recruits and fields, or no host can open a fort.
    fn rams_first(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::SiegeWorkshop) == 0 {
            return;
        }
        let Some(kind) = Self::ram(v) else {
            self.war.ramless = true;
            return;
        };
        let wanted = (v.men.len() / 24 + 2).min(18);
        let price = v.unit_cost(kind);
        let front = self.war.front().unwrap_or(v.home);
        let mut shops: Vec<&Building> =
            v.b.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.idle()).collect();
        shops.sort_by_key(|b| (distance_squared(b.center(), front), b.id()));
        for shop in shops {
            if self.town.host[3] >= wanted {
                return;
            }
            if !o.pay(price) {
                o.save(price);
                return;
            }
            self.town.host[3] += 1;
            self.send(o, Order::Train { building: shop.id(), kind }, "ram", NONE, 0);
        }
    }

    /// Swords for food and a little gold; spears against riders and whenever the gold is out;
    /// riders for food alone when nothing else is left.
    fn train(&mut self, v: &View<'_>, o: &mut Out<'_>, raided: bool) {
        let men = v.men.len();
        if v.eco.free_population() == 0
            || (v.eco.state.food_upkeep_shortage && men > 30)
            || (v.age == Age::Dark && men >= 4)
        {
            return;
        }
        let foot = v.options(B::Barracks);
        let profile = |k| v.w.civilisation().and_then(|c|c.unit_profile(k))
            .unwrap_or_else(||rules::unit_profile(k));
        let spear = foot.iter().find(|k| profile(**k).line==U::Spearman).copied();
        let mut blades: Vec<_> = foot.iter().copied().filter(|k| {
            let p=profile(*k);
            p.armed && !p.siege && !p.naval && Some(*k)!=spear
        }).collect();
        // Compare strength per price. Put a premium on the standard
        // line when a promotion for living soldiers is still coming.
        blades.sort_by_key(|k| {
            let p=profile(*k);
            let c=v.unit_cost(*k);
            let bonus = if p.line==U::Militia && v.age!=Age::Imperial
                && !Self::lacks(v,Tech::LongSwordsman) {120} else {100};
            let value=p.strength*bonus / u64::from((c.food+c.wood+c.gold+c.gold/4).max(1));
            (std::cmp::Reverse(value),*k)
        });
        let castle = v.castle();
        let riders = self.war.riders();
        let [_, mut spears, mut horses, _] = self.town.host;
        let pikes = if castle { (riders * 4 / 5).min(men / 2 + 4) } else { riders + riders.min(2) };
        let mut batch: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        let mut room = v.eco.free_population() as usize;
        let front = self.war.front().unwrap_or(v.home);
        let mut makers: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::Barracks | B::Stable))
            .collect();
        // On rosters with only a weak sword line the best heavy
        // cavalry can have more than twice the attack x hit points.
        let money = v.eco.state.recent_deliveries[2];
        let weak = blades.iter().all(|k|profile(*k).strength<740);
        let mounted = v.age==Age::Imperial && v.done(B::Stable)>0 &&
            (weak && o.bank.gold>=135 || o.bank.gold>=620 && money>250);
        let heavy = if mounted {
            v.options(B::Stable).into_iter().filter(|k|{
                let p=profile(*k);
                p.armed && p.strength>=1000 && p.range<=2 && !p.siege
            }).max_by_key(|k|{
                let c=v.unit_cost(*k);
                profile(*k).strength*100/u64::from((c.food+c.gold+c.wood).max(1))
            })
        } else {None};
        // Schools next to the war are filled first.
        makers.sort_by_key(|b| {
            let far = distance_squared(b.center(), front);
            let prefer_horse = (heavy.is_some() || o.bank.gold < 90)
                && horses * 3 < men + 6 && spears >= pikes;
            ((b.kind() == B::Stable) != prefer_horse, b.state.production_queue.len(), far, b.id())
        });
        let horse = if v.done(B::Stable) > 0 {
            v.options(B::Stable).into_iter().filter(|k| *k != U::Scout).find(|k| {
                let c = v.unit_cost(*k);
                c.food > 0 && c.wood == 0 && c.gold == 0
            })
        } else {
            None
        };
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
            let kind = if b.kind() == B::Stable {
                let poor = o.bank.gold < 90;
                has(heavy,o).filter(|_| horses*3<men+6 && o.bank.gold>=if weak {95} else {390})
                    .or_else(||has(horse, o).filter(|_| {
                        horses * 2 < men + 8 && o.bank.food >= if poor { 110 } else { 550 }
                    }))
            } else if spears < pikes && spear.is_some() {
                has(spear, o)
            } else {
                blades.iter().copied().find(|k|o.has(v.unit_cost(*k))).or_else(|| {
                    // Without gold the front is made of spears.
                    let idle_gold = v.eco.state.recent_deliveries[2] < (v.count as u64).max(15);
                    let mass = o.bank.gold < 100 && (spears < men / 6 + 4
                        || idle_gold && (horse.is_none() || spears < men / 3 + 8)
                        || o.bank.food > 450 || raided || o.bank.wood>1200);
                    has(spear, o).filter(|_| mass)
                })
            };
            let Some(kind) = kind else { continue };
            if o.pay(v.unit_cost(kind)) {
                room -= 1;
                spears += usize::from(Some(kind) == spear);
                horses += usize::from(b.kind() == B::Stable);
                batch.entry(kind).or_default().push(b.id());
            }
        }
        self.town.host[1] = spears;
        self.town.host[2] = horses;
        for (kind, buildings) in batch {
            // Five buildings are the most one order may name.
            for part in buildings.chunks(5) {
                let order = Order::TrainBatch { buildings: part.to_vec(), kind };
                self.send(o, order, "recruits", NONE, 0);
            }
        }
    }

    /// Schools rally to the camp of the army, in the town next to the war.
    fn rally(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if !self.due("rally", v.now, 16) {
            return;
        }
        for b in v.b.iter().filter(|b| {
            b.complete()
                && matches!(b.kind(), B::Barracks | B::Stable | B::SiegeWorkshop | B::Castle)
        }) {
            let post = self.war.post(v, b.center());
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

    /// Turn excess wood into a lasting source of gold. Carts walk
    /// automatically to the farthest market. Limit the total investment
    /// so a dangerous or disconnected trade route can't drain the town.
    fn caravans(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if self.town.carts>=18 || o.bank.wood<390 || o.bank.gold<65 ||
            v.eco.free_population()<10 || !self.due("caravans",v.now,22) {return;}
        let Some(view)=v.w.diplomacy() else { return };
        let markets:Vec<_>=view.markets.iter().filter(|m| m.kind==B::Market).map(|m|m.tile).collect();
        if markets.is_empty() || !v.options(B::Market).contains(&U::TradeCart) {return;}
        let want=(v.count/28).min(16);
        let mut n=v.w.own_units(Some(U::TradeCart)).count();
        let cost=v.unit_cost(U::TradeCart);
        for b in v.b.iter().filter(|b|b.kind()==B::Market && b.idle()) {
            if n>=want || self.town.carts>=18 || o.bank.wood<345 || !o.has(cost) {break;}
            if markets.iter().all(|p|near(*p,b.center(),70)) {continue;}
            if n>=4 && let Some(place)=self.desk(v,Tech::Caravan,0)
                && o.pay(v.tech_cost(Tech::Caravan))
            {
                self.send(o,Order::Research{building:place,tech:Tech::Caravan},"caravan",TECH,Tech::Caravan as u64);
                return;
            }
            self.send(o,Order::Train{building:b.id(),kind:U::TradeCart},"commerce",NONE,0);
            o.save(cost);
            n+=1;
            self.town.carts+=1;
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

    /// Whatever lies idle becomes what is short; the stone of the next town comes first.
    fn trade(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool, dry: bool, farmless: bool) {
        if v.done(B::Market) == 0 || !self.due("market", v.now, 2) {
            return;
        }
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let gold = o.bank.gold.min(s.gold.saturating_sub(self.town.purse));
        let p = v.eco.market_prices();
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food, stone) = (cost(p.wood), cost(p.food), cost(p.stone));
        let castle = v.castle();
        let target = self.town.bullion;
        if target > 0 && s.gold < target && v.towns.len() >= 2 {
            let buffer = if self.town.works.is_some() {300} else if saving {145} else {225};
            let lots = (target - s.gold).div_ceil(45).min(5);
            if o.bank.wood >= buffer + 100 {
                self.deal(v,o,T::Wood,false,((o.bank.wood-buffer)/100).min(lots));
                return;
            }
            if o.bank.stone >= 320 {
                self.deal(v,o,T::Stone,false,((o.bank.stone-190)/100).min(lots));
                return;
            }
            if o.bank.food >= if saving {140} else {465} {
                let left = if saving {40} else {345};
                self.deal(v,o,T::Food,false,((o.bank.food-left)/100).min(lots));
                return;
            }
        }
        let trek = !self.grab.treks.is_empty() && s.wood < v.building_cost(B::TownCenter).wood;
        let owed = trek
            || self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood);
        let plenty = if v.age == Age::Castle { 800 } else { 500 };
        let hungry = s.food < if saving { if castle { 1000 } else { 800 } } else { 180 };
        use TradeResource as T;
        if (castle || v.studying(Tech::CastleAge)) && v.total(B::TownCenter) <= 2
            && s.stone >= v.building_cost(B::TownCenter).stone
            && s.wood + Self::timber(v) < v.building_cost(B::TownCenter).wood
        {
            if o.bank.gold >= wood && wood <= 230 && (s.food >= 140 || r[0] >= 180) {
                self.deal(v, o, T::Wood, true, 1);
                return;
            }
            if o.bank.food >= 415 && p.food >= 45 && s.gold < wood {
                self.deal(v, o, T::Food, false, 1);
                return;
            }
        }
        // Sell a single lot of stone if it will bring the age
        // forward. The second town still has its hundred stone.
        if !castle && !v.studying(Tech::CastleAge) {
            let age = v.tech_cost(Tech::CastleAge);
            let short = v.total(B::Blacksmith) == 0 && s.wood < v.building_cost(B::Blacksmith).wood;
            let preserve = age.gold + if short { wood } else { 0 };
            if s.food >= age.food / 2 && s.gold < preserve
                && s.stone >= 100 + v.building_cost(B::TownCenter).stone
            {
                self.deal(v, o, T::Stone, false, 1);
                return;
            }
            if s.food >= age.food + 125 && s.gold < preserve {
                self.deal(v, o, T::Food, false, 1);
                return;
            }
            if short && s.gold >= wood && s.food >= age.food * 2 / 3 {
                self.deal(v, o, T::Wood, true, 1);
                return;
            }
            if s.gold < age.gold + wood && !short && s.wood < 300 && s.food > 320 {
                return;
            }
        }
        if castle && v.towns.len()>=3 && s.gold<85 && o.bank.wood>=345 && p.wood>28 {
            self.deal(v,o,T::Wood,false, if o.bank.wood>510 {2} else {1});
            return;
        }
        if castle && s.wood >= 1100 && s.gold<500 && o.bank.wood>=500 {
            self.deal(v,o,T::Wood,false,((o.bank.wood-300)/100).min(10));
            return;
        }
        // When the forests are gone houses and reseeds compete for
        // every delivery. Trade even if the price leaves little change.
        if castle && v.count>=170 && s.wood<100 && (r[1]<180 || v.eco.free_population()<2) {
            if gold>=wood {
                self.deal(v,o,T::Wood,true,if gold>2*wood+10 {2} else {1});
                return;
            }
            if o.bank.stone>=350 && p.stone>=32 {
                self.deal(v,o,T::Stone,false,2);
                return;
            }
            if o.bank.food>=850 && (p.food>=24 || o.bank.food>1700) {
                self.deal(v,o,T::Food,false,2);
                return;
            }
        }
        if (self.grab.short_stone || self.court.stone) && gold >= stone + 20 && stone < 330 {
            self.deal(v, o, T::Stone, true, 1);
        } else if (dry && s.wood < 400 || owed || s.wood < 130) && gold >= wood + 60 {
            let lots = if gold > 4 * wood && s.wood < 200 { 2 } else { 1 };
            self.deal(v, o, T::Wood, true, lots);
        } else if (hungry && gold >= food + 160 && (food < 350 || gold > 900))
            || (!saving && gold > plenty && s.food < 700 && food < 300)
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= 1500 && p.stone > 40 && s.gold < 900 {
            self.deal(v, o, T::Stone, false, 2);
        } else if (s.wood > if castle || r[2] > 60 { 900 } else { 400 } && p.wood > 25)
            || (castle && s.wood > 630 && s.gold < 110)
            || (castle && s.wood > 1750 && (s.food < 700 || s.gold < 600))
        {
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

    /// One standing order for each office: how to divide the hands. A change moves people about,
    /// so it is told at most twice a minute, or at once when an age begins or the town starves.
    #[allow(clippy::too_many_arguments)]
    fn stewards(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        saving: bool,
        ageing: Option<Tech>,
        tight: bool,
        dry: bool,
        starving: bool,
        army_owed: bool,
    ) {
        if self.labor.direct || !self.due("steward", v.now, 4) {
            return;
        }
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let n = v.count;
        let castle = v.castle();
        let farms = v.total(B::Farm);
        let owed =
            self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood)
                || !self.grab.treks.is_empty() && s.wood < 275;
        let short_wood = s.wood < 175 && r[1] < 110 && n >= 12;
        let short_gold = s.gold < 250 && r[2] < (n as u64 * 3).clamp(70, 260);
        let short_food = s.food < 235 && r[0] < (n as u64 * 8).max(140);
        let mut w: [u8; 4] = match v.age {
            _ if self.town.boxed && s.food > 300 => [5, 95, 0, 0],
            _ if tight && v.age != Age::Dark => [10, 84, 6, 0],
            Age::Feudal if ageing.is_none() && s.food >= 560 && v.total(B::Blacksmith) == 0 =>
                if dry { [18, 19, 63, 0] } else { [20, 57, 23, 0] },
            Age::Feudal if ageing.is_none() && s.food >= 620 && s.gold < 190 => [26, 26, 48, 0],
            _ if dry => [50, 4, 46, 0],
            Age::Dark if starving && r[0] == 0 && farms == 0 => [10, 90, 0, 0],
            Age::Dark if ageing.is_some() => [38, 48, 14, 0],
            Age::Dark if saving => [74, 26, 0, 0],
            Age::Dark => [60, 40, 0, 0],
            // The wood of the first new town is cut while the age is learnt.
            Age::Feudal if ageing.is_some() && s.wood < 500 => [36, 50, 14, 0],
            Age::Feudal if v.done(B::Market) == 0 && short_wood => [30, 55, 15, 0],
            Age::Feudal if short_food && s.gold > 300 => [63, 26, 11, 0],
            Age::Feudal if short_gold && !short_wood => [43, 26, 31, 0],
            Age::Feudal if short_wood => [39, 43, 18, 0],
            Age::Feudal if saving => [57, 27, 16, 0],
            Age::Feudal => [49, 35, 16, 0],
            _ if self.town.bullion > s.gold && self.land.gold_room >= n/8 &&
                    s.wood >= 110 && s.food >= 650 => [31,22,47,0],
            _ if self.town.bullion > s.gold && self.land.gold_room >= n/8 &&
                    s.wood >= 110 => [47,18,35,0],
            _ if s.wood>1800 && s.food<1300 => [79, 3, 18, 0],
            _ if owed && s.food > 200 => [28, 58, 14, 0],
            _ if !v.can(B::Farm) => [23, 36, 41, 0],
            // Nobody can work fields that are not there: hunger is a lack of wood then.
            _ if s.wood < 150 && farms * 3 < self.town.farm_goal * 2 => [32, 56, 12, 0],
            _ if s.gold<135 && s.wood>170 && v.men.len()>=25 => [49,17,34,0],
            _ if s.food < 200 && s.gold > 400 => [72, 26, 2, 0],
            _ if s.gold > 700 && s.food < 700 && self.town.purse == 0 => [70, 25, 5, 0],
            _ if s.food > 3000 => [16, 38, 46, 0],
            _ if s.wood > 900 => [58, 6, 36, 0],
            _ if s.food > 1500 && s.gold < 400 => [30, 26, 44, 0],
            _ => [51, 26, 23, 0],
        };
        if castle && v.done(B::MiningCamp) > 0 {
            // Five miners fill a tile of gold; whoever is sent beyond that stands in line.
            let most = (self.land.gold_room * 100 / n.max(1) + 3).min(100) as u8;
            let over = w[2].saturating_sub(most);
            w[2] -= over;
            w[0] += over;
        }
        // The quarry takes its share from all the others alike.
        let rock = self.masons_share(v).min(25) as u8;
        if rock > 0 && !tight && !dry && !self.town.boxed {
            for x in &mut w {
                *x = (u16::from(*x) * u16::from(100 - rock) / 100) as u8;
            }
            w[3] = 100 - w[0] - w[1] - w[2];
        }
        let far = w.iter().zip(&self.town.weights).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        let urgent = !castle && far >= 10 || far >= 25;
        let first = self.town.weights == [0; 4];
        if far > 0
            && (first
                || urgent && v.now >= self.town.told + 12
                || v.now >= self.town.told + 30)
        {
            self.town.weights = w;
            self.town.told = v.now;
        }
        let w = self.town.weights;
        let training = castle && !saving && !army_owed && n < 230 && self.town.bullion == 0;
        for (seat, report) in v
            .b
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .flat_map(|b| b.garrison())
            .filter_map(|g| g.steward.as_ref().map(|r| (g.id, r)))
        {
            if report.weights != w || report.training != training || report.cap != 100 {
                let order = Order::StewardSettings { unit: seat, weights: w, cap: 100, training };
                self.send(o, order, "steward", NONE, 0);
            }
        }
        // A Steward who lost his house takes the next one.
        let roaming = v.w.my_units(Some(U::Steward));
        if let Some(steward) = roaming.iter().find(|u| u.idle())
            && let Some(town) = v
                .b
                .iter()
                .filter(|b| b.kind() == B::TownCenter && b.complete())
                .filter(|b| !b.garrison().iter().any(|g| g.kind == U::Steward))
                .min_by_key(|t| distance_squared(t.center(), steward.tile()))
            && !self.banned(super::FOE, key(town.center()))
            && self.due("seat", v.now, 6)
        {
            let order = Order::Garrison { unit: steward.id(), building: town.id() };
            self.send(o, order, "seat", super::FOE, key(town.center()));
        }
        // One office reaches a hundred tiles; towns beyond that need another.
        let queued = v.b.iter().any(|b| b.state.queued_units().any(|k| k == U::Steward));
        if !castle || saving || queued || !roaming.is_empty() {
            return;
        }
        let seats: Vec<TileCoord> = v
            .b
            .iter()
            .filter(|b| b.garrison().iter().any(|g| g.kind == U::Steward))
            .map(Building::center)
            .collect();
        // Replace a lost surveyor even before the army is established.
        if if seats.is_empty() {n<32} else {n<100 || v.men.len()<40} {return;}
        let lonely = v.b.iter().find(|b| {
            b.kind() == B::TownCenter
                && b.complete()
                && b.state.production_queue.len() < 3
                && !seats.iter().any(|t| near(*t, b.center(), 85))
        });
        if let Some(town) = lonely {
            let cost = v.unit_cost(U::Steward);
            if o.pay(cost) {
                let order = Order::Train { building: town.id(), kind: U::Steward };
                self.send(o, order, "new steward", NONE, 0);
            }
        }
    }
}
