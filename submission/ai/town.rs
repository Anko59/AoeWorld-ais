//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the court, the next age, the next Town Center,
//! steel, engines, the army that is owed, Villagers, camps, fields, schools, and swords from
//! everything that is left.
use super::{Ai, KIND, NONE, Out, TECH, View, key, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R, Stockpile,
    Tech, TileCoord, TradeResource, UnitKind as U, WorldPosition, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Income for each Villager does not fall up to eight hundred of them, and one repays his price in
/// eight minutes. That cap came from games of an hour; ranked ones last up to two and a half.
/// Every seat of a Villager costs food once and none later, while a soldier eats a thirtieth of his
/// price every minute. The number of towns, and with them of fields, follows the people.
const PEOPLE: usize = 2000;
const ARMY: usize = 3000;

#[derive(Default)]
pub struct Town {
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// It happened before.
    narrow: bool,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    /// Towns without a free plot for a House, and until when that is believed.
    crowded: BTreeMap<TileCoord, u64>,
    /// What the next age still lacks: food, gold.
    lack: (u32, u32),
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    /// Kinds of soldiers we have or train: swords, spears, riders, rams.
    host: [usize; 4],
    /// The army is large enough for the ranks of the last age.
    ripe: bool,
    /// The stores are being turned into engines.
    pub sellout: bool,
}

/// Steel in the order it is wanted: fewest Villagers, fewest soldiers, and whether its price is put
/// aside while a minute of harvest can bring it.
const STEEL: [(Tech, usize, usize, bool); 28] = [
    (Tech::ManAtArms, 0, 3, true),
    (Tech::LongSwordsman, 0, 8, true),
    (Tech::ScaleMailArmor, 24, 8, true),
    (Tech::Forging, 26, 9, true),
    (Tech::TwoHandedSwordsman, 0, 15, true),
    (Tech::Champion, 0, 30, true),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::IronCasting, 45, 20, true),
    (Tech::PlateMailArmor, 0, 40, true),
    (Tech::BlastFurnace, 0, 40, true),
    (Tech::Squires, 40, 20, true),
    (Tech::Arson, 40, 24, false),
    (Tech::Pikeman, 45, 25, false),
    (Tech::Fletching, 90, 40, false),
    (Tech::CappedRam, 60, 40, false),
    (Tech::Gambesons, 60, 40, false),
    (Tech::LightCavalry, 90, 60, false),
    (Tech::Conscription, 100, 60, false),
    (Tech::BodkinArrow, 120, 70, false),
    (Tech::Masonry, 110, 70, false),
    (Tech::Bloodlines, 100, 80, false),
    (Tech::Halberdier, 100, 80, false),
    (Tech::SiegeRam, 100, 80, false),
    (Tech::MurderHoles, 100, 50, false),
    (Tech::GuardTower, 110, 50, false),
    (Tech::Hussar, 140, 100, false),
    (Tech::Architecture, 160, 115, false),
    (Tech::Hoardings, 150, 100, false),
];

/// No ranked game lasts longer than a hundred and fifty minutes. At its end stores, fields and
/// knowledge count for nothing, while whatever lives counts with its price. A ram costs wood and
/// gold and no food: seven hundred wood, a part of them sold at the lowest price, make one of 235.
pub const LAST: u64 = 9000;

/// More food in store than Villagers and riders can eat for minutes to come.
fn feast(food: u32, people: usize, lean: bool) -> bool {
    food as usize > if lean { (people * 8).max(3000) } else { (people * 15).max(6000) }
}

/// Whether the game ends within so many minutes.
pub fn closing(now: u64, minutes: u64) -> bool {
    now + minutes * 60 >= LAST && now < LAST + 60
}

fn sum(c: Stockpile) -> usize {
    (c.food + c.wood + c.gold + c.stone) as usize
}

impl Ai {
    fn lacks(v: &View<'_>, tech: Tech) -> bool {
        v.w.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
    }

    /// The building where this can be studied now, if anything allows it.
    pub fn desk(&self, v: &View<'_>, tech: Tech, queue: usize) -> Option<EntityId> {
        if v.eco.has_researched(tech)
            || self.banned(TECH, tech as u64)
            || v.studying(tech)
            || Self::lacks(v, tech)
        {
            return None;
        }
        // The techs of single peoples stand only in the table of their own civilisation.
        let civ = v.w.civilisation();
        let row = civ
            .and_then(|c| c.technologies().iter().find(|r| r.tech == tech))
            .or_else(|| rules::technology(tech))?;
        let ready = civ.map_or_else(
            || row.prerequisite.is_none_or(|p| v.eco.has_researched(p)),
            |c| c.meets_technology_prerequisite(row, &v.techs),
        );
        if row.age > v.age || !ready {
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
        // Those who are out belong to the army, not to the guard.
        let all = men + v.away.len();
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries.map(|d| d as usize);
        let castle = v.castle();
        let dark = v.age == Age::Dark;
        let free = v.eco.free_population() as usize;
        let farmless = !v.can(B::Farm);
        self.lanes(v);
        self.survey(v);
        self.woods(v);
        self.quotas(v);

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

        // Without wood there are no fields and no Houses, and so no soldiers either, whatever lies in
        // the granary: then wood is bought at nearly any price, and nothing else is saved for.
        let resting = v.v.iter().filter(|u| u.idle()).count();
        let famine = castle && s.wood < 160 && r[1] * 2 < n * 3 && (resting * 10 > n || free < 3);

        self.shelter(v, o);
        self.run_court(v, o);
        self.through_the_hall(v, o);
        self.finish(v, o);
        if v.count >= 3 {self.hunt(v, o);}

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
        if castle {
            if famine {
                self.camps(v, o, R::Wood);
            }
            self.roofs(v, o, free, r[0]);
        }
        // Seeds before soldiers: sixty wood in the ground are seven Villagers later on.
        let sown = castle && n >= 120 && !defend;
        // Full granaries need no seeds: then the wood arms men.
        let granary = castle && n >= 200 && feast(s.food, n, self.land.lean);
        if sown && !granary {
            self.renew(v, o);
        }

        if famine {
            self.field(v, o);
            o.bank.wood = 0;
        }

        // The last age by itself brings nothing, and its ranks cost twelve times what they used to:
        // it waits for an army that repays the first of them.
        self.town.ripe = v.age == Age::Imperial
            || self.town.host[0] >= 110 && r.iter().sum::<usize>() >= 4500 && !closing(v.now, 25);
        let ripe = self.town.ripe;
        // An engine eats eight food a minute, so the workshops start as late as they can.
        let shops = v.done(B::SiegeWorkshop).max(1) as u64;
        let engines = u64::from(s.wood) / 700;
        self.town.sellout = closing(v.now, (4 + engines * 6 / 10 / shops).clamp(10, 24))
            || self.town.sellout && closing(v.now, 24);
        let ending = closing(v.now, 15);

        // --- 2. The next age: its whole price is put aside as soon as it is near.
        let ready = |tech: Tech| {
            rules::technology(tech).is_some_and(|row| {
                row.building_kinds.iter().filter(|k| v.done(**k) > 0).count() >= row.building_count
            })
        };
        let next = match v.age {
            Age::Dark if n >= 18 || (n >= 14 && s.food >= 520) => Some(Tech::FeudalAge),
            Age::Feudal
                if (alarm <= men + 2 || s.food >= 950)
                    && (n >= 22 || (n >= 17 && s.food >= 680)) =>
            {
                Some(Tech::CastleAge)
            }
            Age::Castle
                if ripe && n >= 77 && men >= 19 && v.towns.len() >= 3 && danger < 0.57 * men as f64 =>
            {
                Some(Tech::ImperialAge)
            }
            _ => None,
        }
        .filter(|t| ready(*t) && ageing.is_none() && !self.banned(TECH, *t as u64));
        let mut saving = false;
        let mut click = None;
        self.town.purse = 0;
        self.town.lack = (0, 0);
        if let Some(tech) = next
            && !(defend && castle)
        {
            let cost = v.tech_cost(tech);
            saving = if castle {
                self.near_enough(v, cost, if n>=98 {5.0} else {3.6})
            } else {
                // While the price is far off another Villager pays for himself.
                s.food * 2 >= cost.food || n >= if dark {21} else {28}
            };
            if saving {
                self.town.purse = cost.gold;
                self.town.lack =
                    (cost.food.saturating_sub(s.food), cost.gold.saturating_sub(s.gold));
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

        // Finance the age in two steps. Metal can accumulate while
        // the prerequisites are under construction. Stop expanding the
        // treasury once the last few seconds of saving would put us at risk.
        let imperial = v.age == Age::Castle && ageing.is_none() && n >= 62 && ripe;
        let prepare = imperial && !saving && !defend && danger < 5.0
            && men >= 17 && n >= 72 && r[2] >= 55 && v.done(B::Barracks) >= 2;
        if prepare {
            self.town.purse = v.tech_cost(Tech::ImperialAge).gold;
            o.bank.gold = o.bank.gold.saturating_sub(self.town.purse);
        }

        // --- 3. The land: nothing a grown town buys is worth more than another town.
        let pressed = danger > 0.7 * men as f64 + 3.0;
        // The wood of a town must never keep the people of the others without a roof.
        if (castle || ageing.is_some()) && r[1]<n*3 && self.land.wood<800 && v.done(B::LumberCamp)>0 {
            self.camps(v,o,R::Wood);
        }
        if castle && free < 3 && v.total(B::House) == v.done(B::House) {
            self.build(v, o, B::House, v.hold(v.home), 20, 2);
        }
        // A few fields before both, or the wood of schools and towns lets the old ones die out.
        if castle && !pressed && !farmless && s.food < 180 && v.total(B::Farm) < (n / 4).min(40) {
            self.field(v, o);
        }
        // A mining camp and both prerequisites precede speculative
        // expansion. Housing, emergency crops and the first towns still win.
        if castle && n >= 47 && s.gold < 390 && r[2] < n*3 {
            self.camps(v, o, R::Gold);
        }
        if imperial && v.towns.len() >= 3 && v.done(B::Barracks) >= 2 && !pressed {
            if v.total(B::SiegeWorkshop) == 0 {
                self.build(v, o, B::SiegeWorkshop, self.gate(v), 20, 3);
            } else if n >= 70 && v.total(B::University) + v.done(B::Castle) == 0 {
                self.build(v, o, B::University, v.home, 18, 3);
            }
        }
        // Schools before the next town: 150 Villagers with one Barracks lost to forty swords.
        let bars = v.total(B::Barracks);
        if castle
            && n >= 38
            && bars < (n / 22).clamp(1, 14)
            && bars <= v.done(B::Barracks) + n / 90
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        // The guests need a workshop, and their rams before anything else asks for wood.
        if self.guests.quota > 0 && castle && !defend && !pressed && !farmless
            && self.guests.rams > 0
            && v.total(B::SiegeWorkshop) < 1 + usize::from(self.guests.rams > 4)
            && v.total(B::SiegeWorkshop) == v.done(B::SiegeWorkshop)
        {
            self.build(v, o, B::SiegeWorkshop, v.home, 20, 4);
        }
        if castle && !defend {
            self.engines(v, o, free, starving);
        }
        self.settle(v, o, pressed || ending || famine || (imperial && v.towns.len() >= 5 && s.wood < 500));
        self.caravans(v, o, !defend && !saving && !pressed);

        // --- 4. What pays for itself, then steel, then engines.
        let share = if n < 56 {
            n / 6
        } else if n < 105 {
            n / 4
        } else if n < 160 {
            n / 3
        } else {
            n * 7 / 10
        };
        // With a neighbour at the door the army is raised before he knocks.
        let share = if v.now > 1650 && n < 160 && self.threatened(v, 100) {
            share.max(n * 3 / 8)
        } else {
            share
        };
        // Food bought in the last minutes arms men: nobody harvests any more.
        let share = if closing(v.now, 5) { n * 4 } else { share };
        // The company of the next visit stands ready before the share of the land would ask for it.
        let share = share.max(self.guests.quota.min(n * 2 / 3));
        let army_owed = castle
            && all < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && all < ARMY;
        let settled = ageing == Some(Tech::CastleAge);
        if !defend && !dark && (castle || settled) && !closing(v.now, 11) {
            self.learn_trades(v, o, r, !saving && (!army_owed || n<55));
        }
        if !defend && !dark && (men >= 8 || (men >= 3 && !saving)) && (!ending || danger > 2.0) {
            self.study(v, o);
        }
        if castle && !defend && men >= 29 && n>=86 && !saving && !prepare && free >= 3 {
            self.rams_first(v, o);
        }
        if army_owed && !defend {
            self.train(v, o, false);
        }

        // --- 5. Villagers without a pause, in every town. A Villager counts for the realm as much
        // as the food he costs and brings in more, so nothing but hunger ends this.
        let queued: usize = v
            .b
            .iter()
            .map(|b| b.state.queued_units().filter(|k| *k == U::Villager).count())
            .sum();
        let idle = v.v.iter().filter(|u| u.idle()).count();
        let cap = match v.age {
            Age::Dark => 24,
            Age::Feudal => if v.total(B::Market)==0 && v.now>1100 {36} else {30},
            // One who has no work still counts fifty for fifty food and eats nothing more.
            _ if n >= 45 && idle * 4 > n && !closing(v.now, 65) && s.food < 4000 => 0,
            _ => (110 + 50 * v.towns.len()).min(PEOPLE + if s.food > 4000 { 600 } else { 0 }),
        };
        let mut planned = n + queued;
        let mut yard_free = false;
        for town in v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark
                && (10..19).contains(&n)
                && queue <= 1
                && self.desk(v, Tech::Loom, 1) == Some(town.id())
                && o.bank.food >= 85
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
            if queue < 1 + usize::from(o.bank.food > if castle {155} else {85})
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
        let margin = if castle {
            (3+makers+makers/3).min(if closing(v.now, 32) { 260 } else { 106 })
        } else {3};
        let house = free + 5 * open_house < margin && open_house < 2 + makers / 4;
        // Houses of a large realm stand round all its Town Centers.
        let turn = (v.now / 6) as usize % v.towns.len().max(1);
        let suburb =
            if n < 45 { v.home } else { v.towns.get(turn).copied().unwrap_or(v.home) };
        if (full || (house && !castle)) && (ageing.is_none() || free==0) {
            self.build(v, o, B::House, suburb, 20, if full { 2 } else { 1 });
        }
        if !full || v.now < 40 || s.wood < 25 || n > 60 {
            self.town.boxed_since = v.now;
        }
        // Once shut in, a town is shut in again with every House.
        let wait = if self.town.narrow { 8 } else { 30 };
        self.town.boxed = v.now > self.town.boxed_since + wait;
        if self.town.boxed {
            self.town.narrow = true;
            self.clear_plot(v, o);
            self.bridge_out(v, o);
        } else if self.town.narrow
            && n <= 60
            && free <= 2
            && open_house == 0
            && s.wood >= 25
            && self.banned(KIND, B::House as u64)
        {
            // The next plot is cleared before the last bed is taken.
            self.clear_plot(v, o);
        }
        // On a narrow shelf the first plots belong to Houses.
        if v.total(B::LumberCamp)==0 && n>=5 && (!self.town.narrow || n>=16) {
            self.first_camp(v,o,R::Wood);
        }
        if v.total(B::Mill)==0 && n>=7 {
            self.first_camp(v,o,R::Food);
        }
        if v.total(B::MiningCamp)==0 && (ageing==Some(Tech::FeudalAge) || !dark)
            && self.land.gold_room<5 {
            self.first_camp(v,o,R::Gold);
        }
        self.coast(v,o);
        // Both buildings the Castle Age asks for come before spare fields and camps.
        if !dark
            && !castle
            && ageing.is_none()
            && v.done(B::Mill) > 0
            && (tight || n >= 16 || s.food >= 320)
        {
            if v.total(B::Market) == 0 {
                self.build(v, o, B::Market, v.home, 24, 4);
            }
            if v.total(B::Blacksmith) == 0 {
                self.build(v, o, B::Blacksmith, v.home, 22, 4);
            }
        }
        if v.done(B::Mill) > 0 && v.total(B::LumberCamp)>0 {
            self.camps(v, o, R::Wood);
        }
        if house && castle && !full {
            self.build(v, o, B::House, suburb, 22, 1);
            // A great realm fills more than one House in two seconds.
            if s.wood > 600 && n > 150 && open_house < makers / 4 {
                self.bans.remove(&(KIND, B::House as u64));
                let next = v.towns.get((turn + 1) % v.towns.len().max(1)).copied();
                self.build(v, o, B::House, next.unwrap_or(v.home), 22, 1);
            }
        }

        // --- The existing fields, then expansion and military capital.
        let farms=v.total(B::Farm);
        let goal=self.work.target[0];
        let wild=if v.castle(){0}else{(self.land.wild/120) as usize};
        self.town.farm_goal=if farmless || granary {0}
            else if dark && ageing.is_none() && n<11 && !starving {0}
            else if !castle {
                let base=goal.saturating_sub(wild);
                if ageing==Some(Tech::FeudalAge) && s.wood<425 {base.min(4)}
                else if v.total(B::Market)==0 {base.min(if dark {4}else{6})}
                else {base}
            } else if s.food>1600 {n*2/5}
            else {goal.max(n*53/100)+n/30};
        if !sown && !granary && (castle || v.total(B::Blacksmith)>0) { self.renew(v,o); }
        let urgent=farms<self.town.farm_goal && (starving || (castle && s.food<600 && farms<n*44/100));
        if urgent && self.field(v,o) && s.food<250 && farms<n*39/100 {
            // Do not wait for six separate foundations while two crops are dying out.
            self.field(v,o);
        }
        if castle && !tight && n>=26 {
            self.camps(v,o,R::Stone);
        }
        self.ladder(v,o,ageing,tight);
        if !defend && (men<screen || (ageing==Some(Tech::CastleAge) && men<4 && o.bank.food>=180)) {
            self.train(v,o,false);
        }
        if castle { self.camps(v,o,R::Gold); }
        if castle {
            if !ending || danger > 2.0 {
                self.kit(v,o);
                self.bulwark(v,o);
            }
            self.develop(v,o,n);
        }
        let rows=if castle && s.wood>750 {4}else{1};
        for _ in 0..rows {
            let laid=self.land.pending.iter().filter(|(k,_)|*k==B::Farm).count();
            if farms+laid>=self.town.farm_goal || !self.field(v,o){break;}
        }
        if castle && s.food < 3000 {
            self.plant(v, o, self.town.farm_goal);
        }
        self.trade(v,o,saving,dry,farmless,famine);
        if castle && !defend && (!army_owed || o.bank.food>220) {
            // Reserve enough for another round of workers when the current
            // yard queues empty. A queued soldier cannot be eaten.
            if n<175 && men>=share && danger<4.0 && !bleeding {
                o.bank.food=o.bank.food.saturating_sub((v.towns.len() as u32*33).min(220));
            }
            self.train(v,o,false);
        }
        if !defend { self.abbeys(v, o); }
        self.dispatch(v,o);
        self.rally(v,o);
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
        let stranded = dark && n >= 15 && v.done(B::Mill)>0 && v.total(B::LumberCamp)==0 && s.food>300;
        let feudal = !dark || ageing == Some(Tech::FeudalAge) || stranded;
        let gold = if self.land.gold_room == 0
            && has(B::MiningCamp) == 0
            && feudal
            && self.due("first gold", v.now, 4)
        {
            v.w.resources_in(Some(R::Gold), super::around(v.home, 42))
                .into_iter()
                .filter(|g| !self.cursed(g.tile, 5))
                .min_by_key(|g| (distance_squared(g.tile, v.home), g.id))
                .map(|g| g.tile)
        } else {
            None
        };
        let spare = !dark && !castle && !(v.can(B::Blacksmith) && v.can(B::Market));
        let bar = has(B::Barracks);
        let two = has(B::TownCenter) >= 2;
        let soldiers_first = feudal
            && !dark
            && !tight
            && (self.losses.len() >= 2 || v.now > 1440 || self.war.danger() > 2.5);
        let list: [(B, bool); 13] = [
            // Market and Blacksmith open the Castle Age; the Barracks waits for the click, unless
            // somebody comes.
            (B::Barracks, bar == 0 && (stranded || soldiers_first)),
            (B::MiningCamp, gold.is_some() && !tight),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Barracks, bar == 0 && (castle || ageing == Some(Tech::CastleAge))),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, castle && two && n>=43 && bar < 2),
            (B::SiegeWorkshop, castle && two && n >= 65 && has(B::SiegeWorkshop) == 0),
            (B::Barracks, castle && bar < (n / 18).min(14)),
            (B::University, castle && self.town.ripe && n >= 74 && has(B::University) + v.done(B::Castle) == 0),
            (B::Stable, castle && n >= 150 && has(B::Stable) == 0),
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

    /// Beds for whoever will be trained in the next forty seconds, before anything else takes the
    /// wood: a House costs less than half a field and makes room for five.
    fn roofs(&mut self, v: &View<'_>, o: &mut Out<'_>, free: usize, harvest: usize) {
        let schools = v.done(B::Barracks) + v.done(B::SiegeWorkshop) + v.done(B::Stable);
        let makers = v.towns.len() + schools;
        let open = v.total(B::House) - v.done(B::House);
        // Nobody is trained without food.
        let means = (v.eco.stockpile().food as usize + harvest * 3 / 4) / 55;
        let most = if closing(v.now, 32) { 260 } else { 140 };
        let want = (makers * 3 / 2 + 3).min(means + 3).min(most);
        let mut beds = free + 5 * open;
        if beds >= want || v.towns.is_empty() || self.banned(KIND, B::House as u64) {
            return;
        }
        self.town.crowded.retain(|_, until| *until > v.now);
        let turn = (v.now / 2) as usize;
        let mut fails = 0;
        for k in 0..v.towns.len().min(9) {
            let at = v.towns[(turn + k * 5) % v.towns.len()];
            if beds >= want || fails > 1 || !o.has(v.building_cost(B::House)) {
                break;
            }
            if self.town.crowded.contains_key(&at) {
                continue;
            }
            self.bans.remove(&(KIND, B::House as u64));
            if self.build(v, o, B::House, at, 20, if free == 0 && k == 0 { 2 } else { 1 }) {
                beds += 5;
            } else {
                fails += 1;
                self.town.crowded.insert(at, v.now + 90);
                if v.towns.len() > 1 {
                    // There is room in another town.
                    self.bans.remove(&(KIND, B::House as u64));
                }
            }
        }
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
        let resting =
            v.b.iter().filter(|b| b.kind() == B::Barracks && b.idle()).count() >= 2;
        let rich = s.food > 1200 && s.wood > 400;
        let lean = self.land.lean && !closing(v.now, 35);
        // One school arms three men a minute, that is a hundred and fifty food: more of them only stand and rot.
        let schools = if lean {
            (n / 20).clamp(4, 30)
        } else if n < 200 {
            (n / 9).clamp(4, 90) + if rich { 6 } else { 0 }
        } else {
            (n / 18).clamp(22, 70) + if rich { 6 } else { 0 }
        };
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if v.age==Age::Castle && n>=75 && v.done(B::Barracks)>=3 {
            plans.push((B::SiegeWorkshop,1,3));
            if self.town.ripe {plans.push((B::University,1,3));}
        }
        // The King's keep comes out of stone that would lie about.
        if n >= 85 && s.stone >= 655 && !closing(v.now, 20) {
            plans.push((B::Castle, if n < 150 { 1 } else { v.towns.len() / 3 + 1 }, 8));
        }
        if (!resting || rich) && (n>=95 || rich) {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 125 {
            let hall = if closing(v.now, 35) { (s.wood / 2500).min(6) + (s.wood / 16_000).min(24) } else { 0 };
            let each = if lean { 200 } else { 80 };
            plans.push((B::SiegeWorkshop, 1 + n / each + hall as usize, 3));
        }
        if n >= 115 && s.wood > 350 {
            if self.town.ripe {plans.push((B::University, 1, 4));}
            let stables = if n < 200 { 1 + n / 33 } else if !lean { (2 + n / 90).max(7) } else if s.food > 2000 { 3 + n / 50 } else { 3 };
            plans.push((B::Stable, stables, 3));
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
                B::Castle if v.total(B::Castle) == 0 => self.court.seat.unwrap_or(v.home),
                // Those of the last half hour never go to war: they stand where there is room.
                B::SiegeWorkshop if closing(v.now, 35) => {
                    v.towns.get((v.now / 6) as usize % v.towns.len().max(1)).copied().unwrap_or(v.home)
                }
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
            (Tech::DoubleBitAxe, r[1].max(60.) * 0.2),
            (Tech::HorseCollar, farms.max(14.) * 2.),
            (Tech::Wheelbarrow, if v.towns.len()>=2 {total*0.09} else {0.}),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 2.4),
            (Tech::GoldMining, r[2] * 0.15),
            (Tech::HandCart, if v.towns.len()>=2 {total*0.08} else {0.}),
            (Tech::GoldShaftMining, if v.count>=105 {r[2]*0.13} else {0.}),
            (Tech::StoneMining, if v.count>=125 {r[3]*0.2} else {0.}),
            (Tech::TwoManSaw, r[1] * 0.1),
            // Half as much food again out of each sowing, when wood is running out.
            (Tech::CropRotation, if v.count >= 200 {
                let left = (LAST.saturating_sub(v.now) as f64 / 60. - 17.).max(0.);
                farms * (left * 0.14).max(if left > 0. { 1.4 } else { 0. })
            } else { farms * 1.4 }),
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

    fn study(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        let (s, r) = (v.eco.stockpile(), v.eco.state.recent_deliveries);
        let men = v.men.len();
        let mut held = 0;
        let mut used: BTreeSet<EntityId> = BTreeSet::new();
        let pikes = [(Tech::Pikeman, 0, 10, true), (Tech::Halberdier, 0, 30, true)];
        let riders = self.war.riders() >= 8;
        // Peoples without swordsmen raise the ranks of their own foot instead.
        let mut own: Vec<(Tech, usize, usize, bool)> = Vec::new();
        if let Some(c) = v.w.civilisation() {
            let lines: Vec<U> = v
                .options(B::Barracks)
                .into_iter()
                .filter_map(|k| c.unit_profile(k))
                .map(|p| p.line)
                .filter(|l| !matches!(l, U::Militia | U::Spearman))
                .collect();
            own.extend(
                c.technologies()
                    .iter()
                    .filter(|r| r.upgrades.iter().any(|l| lines.contains(l)))
                    .filter(|r| !STEEL.iter().any(|s| s.0 == r.tech))
                    .map(|r| (r.tech, 0, if r.age >= Age::Imperial { 20 } else { 8 }, true)),
            );
        }
        if self.town.host[2] >= 20 {
            own.extend([
                (Tech::ScaleBardingArmor, 80, 55, false),
                (Tech::ChainBardingArmor, 100, 85, false),
                (Tech::Husbandry, 100, 100, false),
                (Tech::PlateBardingArmor, 120, 110, false),
            ]);
        }
        // Ranks of single peoples stand in no table of ours: their price against the whole army.
        let special: BTreeSet<u64> = own.iter().map(|x| x.0 as u64).collect();
        let mounts = v.done(B::Stable) > 0 && (self.land.lean || s.food > 1500);
        let mounts = mounts.then_some((Tech::LightCavalry, 160, 0, true));
        let first = mounts.into_iter().chain(pikes.into_iter().filter(|_| riders)).chain(own);
        for (tech, people, army, hold) in first.chain(STEEL) {
            if v.count < people || men < army {
                continue;
            }
            if !hold && v.age==Age::Castle && v.count>=65 && !v.studying(Tech::ImperialAge)
                && !(tech==Tech::Pikeman && (riders || self.town.host[1]>=13)) { continue; }
            let fair = if special.contains(&(tech as u64)) {
                (men + v.away.len()) * 14 >= sum(v.tech_cost(tech))
            } else {
                self.repays(v, tech)
            };
            if !fair { continue; }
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
                && (sum(c) < 1500 || self.war.danger() > 2.0 || !self.war.victims().is_empty())
                && u64::from(c.food) <= u64::from(s.food) + r[0]
                && u64::from(c.gold) <= u64::from(s.gold) + r[2]
            {
                held += 1;
                o.save(c);
            }
        }
    }

	fn engines(&mut self, v: &View<'_>, o: &mut Out<'_>, free: usize, starving: bool) {
		if self.guests.rams <= self.town.host[3] || v.done(B::SiegeWorkshop) == 0 || free == 0
			|| v.eco.state.food_upkeep_shortage
		{
			return;
		}
		let options = v.options(B::SiegeWorkshop);
		let ram = options.iter().copied().find(|k| rules::unit_profile(*k).line == U::BatteringRam)
			.or_else(|| options.iter().copied().find(|k| {
				v.w.civilisation().and_then(|c| c.unit_profile(*k))
					.is_some_and(|p| p.armed && p.range == 1)
			}));
		self.war.ramless = ram.is_none();
		let Some(kind) = ram else { return };
		let price = v.unit_cost(kind);
		for b in v.b.iter().filter(|b| b.kind() == B::SiegeWorkshop && b.complete()
			&& b.state.production_queue.len() < 2)
		{
			if self.town.host[3] >= self.guests.rams {
				break;
			}
			if !o.pay(price) {
				// Roofs and bread come first when they run out.
				if free >= 4 && !starving {
					o.save(price);
				}
				break;
			}
			self.town.host[3] += 1;
			o.busy.insert(b.id());
			self.send(o, Order::Train { building: b.id(), kind }, "ram", NONE, 0);
		}
	}

	/// Whether a rank is worth its price. Ranks of the Castle Age cost four times and those of the
	/// Imperial Age twelve times what they used to, and a realm is weighed by what its living men
	/// cost: a rank has to make the men who carry it better by more than the men the same food and
	/// gold would arm. The half is what each of them gains in a fight, in percent of his own price,
	/// counted twice because those who are trained tomorrow carry it as well. Counted over 61 games,
	/// swords of equal rank trade 1.48 to 1 with Iron Casting, which adds two to every blow, 1.23 to 1
	/// with Chain Mail, and Two-Handed Swordsmen 1.39 to 1 with Long ones; the root of it is what a
	/// larger army would have to be larger by.
	fn repays(&self,v:&View<'_>,tech:Tech)->bool {
		use Tech::*;
		let men=v.men.len()+v.away.len();
		let [foot,spears,mounted,rams]=self.town.host;
		let ground=foot+spears;
		let (reach,percent)=match tech {
			ManAtArms=>(foot.max(6),40),
			LongSwordsman=>(foot+5,42),
			TwoHandedSwordsman=>(foot,17),
			Champion=>(foot,11),
			// The arrows of every town.
			Fletching=>(45,3),
			Forging=>(men,6),
			IronCasting=>(men,11),
			BlastFurnace=>(men,9),
			ScaleMailArmor|ChainMailArmor=>(ground,6),
			PlateMailArmor=>(ground,8),
			Arson=>(foot,3),
			// Whoever is a tenth faster chooses whether there is a fight.
			Squires=>(foot,5),
			Pikeman|Halberdier=>(spears,20),
			Bloodlines=>(mounted,18),
			// Riders the stored food would arm count as well, or nobody ever buys their first rank.
			LightCavalry=>{
				let stored=v.eco.stockpile().food as usize/80;
				(mounted.max(stored).max(if self.land.lean {25} else {0}),45)
			}
			Cavalier|Paladin|Hussar=>(mounted,14),
			ScaleBardingArmor|ChainBardingArmor=>(mounted,5),
			PlateBardingArmor=>(mounted,8),
			CappedRam|SiegeRam=>(rams*3,12),
			_=>(0,0),
		};
		reach*percent*36/25>=sum(v.tech_cost(tech))
	}

    fn count_host(&mut self, v: &View<'_>) {
        let mut host = [0; 4];
        let queued = v.b.iter().flat_map(|b| b.state.queued_units());
        for kind in v.men.iter().map(|u| u.kind()).chain(v.away.iter().copied()).chain(queued) {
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
            let civil = matches!(kind, U::Villager | U::Steward | U::TradeCart | U::Monk);
            host[slot] += usize::from(!civil);
        }
        self.town.host = host;
    }

    fn ram(v: &View<'_>) -> Option<U> {
        let options = v.options(B::SiegeWorkshop);
        options
            .iter()
            .find(|k| rules::unit_profile(**k).line == U::BatteringRam)
            // Elephants do the work of rams for some; the unarmed Engineer does not.
            .or_else(|| {
                options.iter().find(|k| {
                    v.w.civilisation()
                        .and_then(|c| c.unit_profile(**k))
                        .is_some_and(|p| p.armed && p.range == 1)
                })
            })
            .copied()
    }

    /// The rams of the hosts are paid before recruits and fields, or no host can open a fort.
    fn rams_first(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.done(B::SiegeWorkshop) == 0 {
            return;
        }
        let ram = Self::ram(v);
        self.war.ramless |= ram.is_none();
        let Some(kind) = ram.or_else(|| {
            let price = |k: &U| v.unit_cost(*k);
            let engines = v.options(B::SiegeWorkshop).into_iter().filter(|k| {
                let armed = v.w.civilisation().and_then(|c| c.unit_profile(*k)).is_some_and(|p| p.armed);
                armed && price(k).food == 0 && price(k).wood + price(k).gold >= 100
            });
            // At the lowest price a gold costs seven wood.
            engines
                .filter(|_| self.town.sellout)
                .max_by_key(|k| (price(k).wood + price(k).gold) * 100 / (price(k).wood + 7 * price(k).gold).max(1))
        }) else {
            return;
        };
        // Engines cost wood and gold only: a hoard of wood becomes more of them.
        let hoard = 0;
        let wanted = if self.town.sellout {
            usize::MAX
        } else {
            let most = if self.land.lean { 5 } else { 18 };
            (v.men.len() / 38 + 2).min(most) + hoard.min(v.men.len() / 10).min(26)
        };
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
                if self.town.sellout || self.town.host[3]<2 && v.men.len()>=22 {o.save(price);}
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
            || v.count + men > 4300
            || (v.age == Age::Dark && men >= 4)
        {
            return;
        }
        let foot = v.options(B::Barracks);
        let line = |l: U| foot.iter().find(|k| rules::unit_profile(**k).line == l).copied();
        let spear = line(U::Spearman);
        // Some peoples have their own foot instead of swordsmen.
        let sword = line(U::Militia).or_else(|| {
            foot.iter()
                .find(|k| {
                    let t = self.of(**k);
                    Some(**k) != spear && !t.siege && !t.naval
                })
                .copied()
        });
        let castle = v.castle();
        let riders = self.war.riders();
        let [_, mut spears, mut horses, _] = self.town.host;
        let pikes =
            if castle { (riders * 4 / 5).min(men / 2 + 4) } else { riders + riders.min(2) };
        let mut batch: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        let mut room = v.eco.free_population() as usize;
        let front = self.war.front().unwrap_or(v.home);
        let mut makers: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.complete() && matches!(b.kind(), B::Barracks | B::Stable))
            .collect();
        // Schools next to the war are filled first.
        let lean = self.land.lean && !self.town.sellout;
        let hoard = o.bank.wood > 900 && !lean;
        // Food in plenty is worth nothing at the end: gold makes swords then, wood makes spears, and
        // food alone makes riders. Riders come first too where wood is kept for the fields.
        let glut = castle && o.bank.food > 1500;
        let flood = glut || lean && o.bank.gold < 150;
        let feast = castle && v.count >= 200 && feast(o.bank.food, v.count, lean);
        let prefer_horse = o.bank.gold < 90
            && (glut || !hoard)
            && (flood || horses * 3 < men + 6)
            && spears >= pikes;
        makers.sort_by_key(|b| {
            let far = distance_squared(b.center(), front);
            let later = (b.kind() == B::Stable) != prefer_horse;
            (later, b.state.production_queue.len(), far, b.id())
        });
        let unpaid = |scouts: bool| {
            v.options(B::Stable).into_iter().filter(|k| scouts || *k != U::Scout).find(|k| {
                let c = v.unit_cost(*k);
                c.food > 0 && c.wood == 0 && c.gold == 0
            })
        };
        let horse = if v.done(B::Stable) > 0 {
            unpaid(false).or_else(|| if flood { unpaid(true) } else { None })
        } else {
            None
        };
        // What the Barracks leave of the gold rides: a knight makes more of the same food than a sword.
        let knight = if castle && v.done(B::Stable) > 0 {
            let price = |k: &U| v.unit_cost(*k);
            v.options(B::Stable)
                .into_iter()
                .filter(|k| price(k).food > 0 && price(k).wood == 0 && price(k).gold >= 40)
                .max_by_key(|k| (price(k).food + price(k).gold, *k as u16))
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
                // Villagers eat first where fields can still be sown.
                let least = match () {
                    _ if glut && !lean => 900,
                    _ if o.bank.gold < 90 => 110,
                    _ => 550,
                };
                let rich = o.bank.gold >= 160 && o.bank.food >= 110;
                has(knight, o).filter(|_| rich).or_else(|| {
                    has(horse, o).filter(|_| flood || !self.town.sellout).filter(|_| {
                        (flood || horses * if hoard { 9 } else { 2 } < men + 8)
                            && o.bank.food >= least
                    })
                })
            } else if spear.is_some()
                && (spears < pikes || self.town.sellout
                    // A spear is half wood: with a hoard of it, food pays for more men that way.
                    || !lean && o.bank.wood > 2000 && o.bank.food < 1000 && spears < men / 2)
            {
                has(spear, o)
            } else {
                has(sword, o).or_else(|| {
                    // Without gold the front is made of spears, and so is a hoard of wood.
                    let scarce = v.eco.state.recent_deliveries[2] < 55;
                    let cap = if scarce { men + 2 } else { men/4 + 4 };
                    let mass = feast && o.bank.gold < 100 && o.bank.wood > 250 || ((raided || scarce || spears < cap || o.bank.food > 870 && o.bank.wood > 500) && o.bank.gold < 100
                        && (horse.is_none()
                            || spears < men / 4 + 8
                            || o.bank.food > 400
                            || o.bank.wood > 900))
                        || (raided && men < 12);
                    has(spear, o).filter(|_| mass && (!lean || feast || raided || horse.is_none()))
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
            if o.sent >= 56 { break; }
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

    fn deal(&mut self, v: &View<'_>, o: &mut Out<'_>, what: TradeResource, buy: bool, lots: u32) {
        let Some(market) = v.b.iter().find(|b| b.kind() == B::Market && b.complete()) else {
            return;
        };
        let building = market.id();
        let order = Order::MarketTrade { building, resource: what, buy, lots };
        self.send(o, order, if buy { "buy" } else { "sell" }, NONE, 0);
    }

    /// Whatever lies idle becomes what is short; the stone of the next town comes first.
    fn trade(
        &mut self,
        v: &View<'_>,
        o: &mut Out<'_>,
        saving: bool,
        dry: bool,
        farmless: bool,
        famine: bool,
    ) {
        if v.done(B::Market) == 0 || !self.due("market", v.now, 2) {
            return;
        }
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries;
        let gold = s.gold.saturating_sub(self.town.purse);
        let p = v.eco.market_prices();
        let cost = |price: u16| u32::from(price) * 4 / 3 + 5;
        let (wood, food, stone) = (cost(p.wood), cost(p.food), cost(p.stone));
        let castle = v.castle();
        let trek = !self.grab.treks.is_empty() && s.wood < v.building_cost(B::TownCenter).wood;
        let owed = trek
            || self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood);
        if famine && !self.town.sellout {
            // A hundred wood are beds for twenty soldiers, or a field and a half with six hundred food
            // in them. The next age waits.
            use TradeResource as T;
            if wood < 460 && s.gold >= wood + 40 {
                self.deal(v, o, T::Wood, true, ((s.gold - 40) / (wood + 6)).clamp(1, 4));
                return;
            }
            if s.food > 650 && p.food > 24 {
                self.deal(v, o, T::Food, false, ((s.food - 450) / 100).clamp(1, 4));
                return;
            }
            if s.stone >= 300 && p.stone > 24 {
                self.deal(v, o, T::Stone, false, (s.stone / 100 - 1).min(3));
                return;
            }
        }
        if castle && self.town.sellout {
            if s.stone >= if closing(v.now, 15) { 100 } else { 300 } {
                self.deal(v, o, TradeResource::Stone, false, (s.stone / 100).min(4));
                return;
            }
            // For each ram 160 wood stay and 75 gold have to come from the market.
            if s.gold < 1200 && s.wood > 700 {
                self.deal(v, o, TradeResource::Wood, false, ((s.wood - 500) / 100).clamp(1, 12));
                return;
            }
        }
        // The forests are gone from minute 80 or 90 on, and a field takes sixty wood each time it is
        // sown again. Whoever sold his wood for a seventh of its worth starves in the last hour.
        let hoarding = castle && v.count >= 200 && !self.town.sellout;
        let plenty = if v.age == Age::Castle { 1250 } else { 500 };
        let hungry = s.food
            < if !saving {
                180
            } else if castle {
                1000
            } else {
                800
            };
        // The Castle Age waits for gold alone while wood lies about.
        let click = !castle && saving && self.town.lack.1 > 0;
        use TradeResource as T;
        // A lot of stone brings the age forward; the second town keeps its hundred.
        if !castle && !v.studying(Tech::CastleAge) && v.age == Age::Feudal {
            let age = v.tech_cost(Tech::CastleAge);
            let smith = v.building_cost(B::Blacksmith).wood;
            let short = v.total(B::Blacksmith) == 0 && s.wood < smith;
            let need = age.gold + if short { wood } else { 0 };
            let keep = 100 + v.building_cost(B::TownCenter).stone;
            if s.food >= age.food * 7 / 10 && s.gold < need && s.stone >= keep && (s.gold+45<need || r[2]<30) {
                self.deal(v, o, T::Stone, false, 1);
                return;
            }
            if s.food >= age.food + 125 && s.gold < need {
                self.deal(v, o, T::Food, false, 1);
                return;
            }
            if short && s.gold >= wood+95 && s.food >= age.food / 3 {
                self.deal(v, o, T::Wood, true, 1);
                return;
            }
        }
        if v.age == Age::Castle && self.town.purse > s.gold && s.food > 1150 {
            self.deal(v, o, T::Food, false, if s.food>1450 {3} else {1});
            return;
        }
        if v.age==Age::Feudal && !v.studying(Tech::CastleAge)
            && s.gold<200+wood && r[1]>45 {return;}
        // The King's Castle takes six hundred and fifty.
        let keep = if castle && v.count >= 80 && v.total(B::Castle) == 0 && v.can(B::Castle) {
            960
        } else if s.wood < 130 || saving && castle {
            620
        } else {
            1200
        };
        if (self.grab.short_stone || self.court.short) && gold >= stone + 20 && stone < 330 {
            self.deal(v, o, T::Stone, true, 1);
        } else if (dry && s.wood < 400 || owed || s.wood < 130) && gold >= wood + 60
            && !(castle && s.wood >= 30 && (s.food > 2500 || wood > 220))
            && (!castle || dry || !trek || gold>wood+130) {
            let lots = if gold > 4 * wood && s.wood < 200 { 2 } else { 1 };
            self.deal(v, o, T::Wood, true, lots);
        } else if (hungry && gold >= food + 160 && (food < 350 || gold > 900))
            || (!saving && gold > plenty && s.food < 700 && food < 300)
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= keep && p.stone > 35 && s.gold < 900 {
            self.deal(v, o, T::Stone, false, 2);
        } else if click && s.wood > 220 && p.wood > 25 {
            self.deal(v, o, T::Wood, false, 1);
        } else if s.wood > if castle || r[2] > 60 { 900 } else { 400 }
            // The price never falls below twenty: a hoard still buys swords at that.
            && if hoarding {
                // Twenty gold make a sword of a pike and cost 140 wood: enough for half an army.
                let thin = v.men.len() + v.away.len() < v.count * 3 / 10 && !self.land.lean
                    || self.war.danger() > 2.0;
                p.wood > 60 && !self.land.lean
                    || s.wood > 1300 && (s.gold < 110 && thin || self.grab.short_stone && s.gold < 330)
                    || s.wood > 5000 && self.land.lush && s.gold < 800
            } else {
                p.wood > 25 || s.wood > 2500 || castle && s.wood > 1300 && s.gold < 110
            }
        {
            let lots = match s.wood {
                // Forest and store sow all the fields three times over: what lies there arms men.
                5001.. if hoarding && self.land.lush => ((s.wood - 4000) / 600).clamp(3, 8),
                4001.. if hoarding => 3,
                _ if hoarding => 1,
                4001.. => 12,
                2501.. => 5,
                1601.. => 3,
                _ => 1,
            };
            self.deal(v, o, T::Wood, false, lots);
        } else if !saving
            && (p.food > 25 || s.food > 5000 && s.gold < 300)
            && ((s.food > 1800 && s.gold < 500)
                || (s.food > 720 && (s.gold < 100 || s.wood < 100))
                || s.food > 2800)
        {
            self.deal(v, o, T::Food, false, if s.food > 2600 { 3 } else { 1 });
        } else if farmless && s.food < 600 && gold >= food + 100 {
            self.deal(v, o, T::Food, true, 1);
        } else if castle && saving && s.gold < self.town.purse && s.food > 1150 && p.food>40 {
            self.deal(v,o,T::Food,false,1);
        } else if castle && saving && s.gold < self.town.purse && s.wood > 400 && p.wood > 30 {
            self.deal(v, o, T::Wood, false, 1);
        }
    }

}
