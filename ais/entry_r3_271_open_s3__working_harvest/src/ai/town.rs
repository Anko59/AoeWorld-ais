//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the court, the next age, the next Town Center,
//! steel, engines, the army that is owed, Villagers, camps, fields, schools, and swords from
//! everything that is left.
use super::{Ai, KIND, NONE, Out, TECH, View, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R, Stockpile,
    Tech, TileCoord, TradeResource, UnitKind as U, WorldPosition, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// The most Villagers and soldiers the plan asks for: far beyond what an hour can feed.
const PEOPLE: usize = 800;
const ARMY: usize = 1000;

#[derive(Default)]
pub struct Town {
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// It happened before.
    narrow: bool,
    /// The gold an age waits for: the Market leaves it alone.
    purse: u32,
    /// What the next age still lacks: food, gold.
    lack: (u32, u32),
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    /// Kinds of soldiers we have or train: swords, spears, riders, rams.
    host: [usize; 4],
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
    (Tech::Squires, 40, 20, false),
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
    (Tech::MurderHoles, 120, 80, false),
    (Tech::GuardTower, 150, 90, false),
    (Tech::Hussar, 140, 100, false),
    (Tech::Architecture, 160, 115, false),
    (Tech::Hoardings, 150, 100, false),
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
        let s = v.eco.stockpile();
        let r = v.eco.state.recent_deliveries.map(|d| d as usize);
        let castle = v.castle();
        let dark = v.age == Age::Dark;
        let free = v.eco.free_population() as usize;
        let farmless = !v.can(B::Farm);
        self.lanes(v);
        self.survey(v);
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
                if n >= 77 && men >= 19 && v.towns.len() >= 3 && danger < 0.57 * men as f64 =>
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
                s.food * 2 >= cost.food || n >= if dark {21} else {26}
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
        let imperial = v.age == Age::Castle && ageing.is_none() && n >= 62;
        let prepare = imperial && !saving && !defend && danger < 5.0
            && men >= 17 && n >= 72 && r[2] >= 55 && v.done(B::Barracks) >= 2;
        if prepare {
            self.town.purse = v.tech_cost(Tech::ImperialAge).gold;
            o.bank.gold = o.bank.gold.saturating_sub(self.town.purse);
        }

        self.wood_money(v, o);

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
        // With idle hands and an empty larder every plank belongs to the fields.
        let hungry_glut = self.slack.glut
            && !farmless
            && s.food < 300
            && bars_enough(v)
            && v.total(B::Farm) < n * 3 / 10;
        let bars = v.total(B::Barracks);
        if castle
            && n >= 38
            && bars < (n / 22).clamp(1, 14)
            && !hungry_glut
            && bars <= v.done(B::Barracks) + n / 90
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        self.settle(v, o, pressed || (hungry_glut && v.towns.len() >= 3) || (imperial && v.towns.len() >= 5 && s.wood < 500));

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
        let army_owed = castle
            && men < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && men < ARMY;
        let settled = ageing == Some(Tech::CastleAge);
        if !defend && !dark && (castle || settled) {
            self.learn_trades(v, o, r, !saving && (!army_owed || n<55));
        }
        if !defend && !dark && (men >= 8 || (men >= 3 && !saving)) {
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
            Age::Feudal => if v.total(B::Market)==0 && v.now>1100 {34} else {26},
            _ if n >= 45 && idle * 4 > n => 0,
            _ => (110 + 50 * v.towns.len()).min(PEOPLE),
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
        let margin = if castle { (3+makers+makers/3).min(106) } else {3};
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
        self.town.farm_goal=if farmless {0}
            else if dark && ageing.is_none() && n<11 && !starving {0}
            else if !castle {
                let base=goal.saturating_sub(wild);
                if ageing==Some(Tech::FeudalAge) && s.wood<425 {base.min(4)}
                else if v.total(B::Market)==0 {base.min(if dark {4}else{6})}
                else {base}
            } else if s.food>1600 {n*2/5}
            else {goal.max(n*53/100)+n/30};
        if castle || v.total(B::Blacksmith)>0 { self.renew(v,o); }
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
            self.kit(v,o);
            self.develop(v,o,n);
        }
        let rows=if castle && s.wood>750 {4}else{1};
        for _ in 0..rows {
            let laid=self.land.pending.iter().filter(|(k,_)|*k==B::Farm).count();
            if farms+laid>=self.town.farm_goal || !self.field(v,o){break;}
        }
        self.trade(v,o,saving,dry,farmless);
        if castle && !defend && (!army_owed || o.bank.food>220) {
            // Reserve enough for another round of workers when the current
            // yard queues empty. A queued soldier cannot be eaten.
            if n<175 && men>=share && danger<4.0 && !bleeding {
                o.bank.food=o.bank.food.saturating_sub((v.towns.len() as u32*33).min(220));
            }
            self.train(v,o,false);
        }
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
            (B::University, castle && n >= 74 && has(B::University) + v.done(B::Castle) == 0),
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
        let schools = (n / 9).clamp(4, 90) + if rich { 6 } else { 0 };
        let mut plans: Vec<(B, usize, usize)> = Vec::new();
        if v.age==Age::Castle && n>=75 && v.done(B::Barracks)>=3 {
            plans.push((B::SiegeWorkshop,1,3));
            plans.push((B::University,1,3));
        }
        // The King's keep comes out of stone that would lie about.
        if n >= 95 && s.stone >= 655 {
            plans.push((B::Castle, if n < 150 { 1 } else { v.towns.len() / 3 + 1 }, 8));
        }
        if (!resting || rich) && (n>=95 || rich) {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 125 {
            plans.push((B::SiegeWorkshop, 1 + n / 80 + (s.wood / 2500).min(6) as usize, 3));
        }
        if n >= 115 && s.wood > 350 {
            plans.push((B::University, 1, 4));
            plans.push((B::Stable, 1 + n / 33, 3));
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
        let first = pikes.into_iter().filter(|_| riders).chain(own);
        for (tech, people, army, hold) in first.chain(STEEL) {
            if v.count < people || men < army {
                continue;
            }
            if !hold && v.age==Age::Castle && v.count>=65 && !v.studying(Tech::ImperialAge)
                && !(tech==Tech::Pikeman && (riders || self.town.host[1]>=13)) { continue; }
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
        let Some(kind) = Self::ram(v) else {
            self.war.ramless = true;
            return;
        };
        // Engines cost wood and gold only: a hoard of wood becomes more of them.
        let hoard = (v.eco.stockpile().wood.saturating_sub(1500) / 250) as usize;
        let wanted = (v.men.len() / 38 + 2).min(18) + hoard.min(v.men.len() / 10).min(26);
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
                if self.town.host[3]<2 && v.men.len()>=22 {o.save(price);}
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
        let prefer_horse = o.bank.gold < 90 && horses * 3 < men + 6 && spears >= pikes;
        makers.sort_by_key(|b| {
            let far = distance_squared(b.center(), front);
            let later = (b.kind() == B::Stable) != prefer_horse;
            (later, b.state.production_queue.len(), far, b.id())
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
                let least = if o.bank.gold < 90 { 110 } else { 550 };
                has(horse, o).filter(|_| horses * 2 < men + 8 && o.bank.food >= least)
            } else if spear.is_some()
                && (spears < pikes
                    // A spear is half wood: with a hoard of it, food pays for more men that way.
                    || o.bank.wood > 2000 && o.bank.food < 1000 && spears < men / 2)
            {
                has(spear, o)
            } else {
                has(sword, o).or_else(|| {
                    // Without gold the front is made of spears, and so is a hoard of wood.
                    let scarce = v.eco.state.recent_deliveries[2] < 55;
                    let cap = if scarce { men + 2 } else { men/4 + 4 };
                    let mass = ((raided || scarce || spears < cap || o.bank.food > 870 && o.bank.wood > 500) && o.bank.gold < 100
                        && (horse.is_none()
                            || spears < men / 4 + 8
                            || o.bank.food > 400
                            || o.bank.wood > 900))
                        || (raided && men < 12);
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
    fn trade(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool, dry: bool, farmless: bool) {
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
        let glut = self.slack.glut;
        let trek = !self.grab.treks.is_empty() && s.wood < v.building_cost(B::TownCenter).wood;
        let owed = trek
            || self.town.owed.is_some_and(|(kind, _)| s.wood < v.building_cost(kind).wood);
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
        if (self.grab.short_stone || self.court.short) && gold >= stone + 20 && stone < 330 {
            self.deal(v, o, T::Stone, true, 1);
        } else if (dry && s.wood < 400 || owed || s.wood < 130 || glut && s.wood < 320 && p.wood < 220) && gold >= wood + 60
            && (!castle || dry || !trek || gold>wood+130) {
            let lots = if gold > 4 * wood && s.wood < 200 { 2 } else { 1 };
            self.deal(v, o, T::Wood, true, lots);
        } else if (hungry && gold >= food + 160 && (food < 350 || gold > 900))
            || (!saving && gold > plenty && s.food < 700 && food < 300)
        {
            self.deal(v, o, T::Food, true, if gold > 900 { 2 } else { 1 });
        } else if s.stone >= (if glut {330} else if s.wood < 130 || saving && castle {620} else {1200}) && p.stone > if glut {24} else {35} && s.gold < 900 {
            self.deal(v, o, T::Stone, false, 2);
        } else if click && s.wood > 220 && p.wood > 25 {
            self.deal(v, o, T::Wood, false, 1);
        } else if s.wood > if castle || r[2] > 60 { 900 } else { 400 }
            // The price never falls below twenty: a hoard still buys swords at that.
            && (p.wood > 25 || s.wood > 2500 || castle && s.wood > 1300 && s.gold < 110)
        {
            let lots = match s.wood {
                4001.. => 12,
                2501.. => 5,
                1601.. => 3,
                _ => 1,
            };
            self.deal(v, o, T::Wood, false, lots);
        } else if !saving
            && p.food > 25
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

/// Two schools at least before anything else may come first.
fn bars_enough(v: &View<'_>) -> bool {
    v.done(B::Barracks) >= 2
}
