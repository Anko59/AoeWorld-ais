//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the court, the next age, the next Town Center,
//! steel, engines, the army that is owed, Villagers, camps, fields, schools, and swords from
//! everything that is left.
use super::{Ai, KIND, NONE, Out, TECH, View, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R, Stockpile,
    Tech, TileCoord, UnitKind as U, WorldPosition, distance_squared, rules,
};
use std::collections::BTreeMap;

/// The most Villagers and soldiers the plan asks for: far beyond what an hour can feed.
const PEOPLE: usize = 800;
const ARMY: usize = 1000;

#[derive(Default)]
pub struct Town {
    // When the sword line stops early and we can make knights, commit
    // to stables and their upgrades before the initial military buildup.
    pub cavalry: bool,
    pub roster: Option<super::roster::Roster>,
    pub ration: u32,
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// It happened before.
    narrow: bool,
    /// The gold an age waits for: the Market leaves it alone.
    pub(super) purse: u32,
    pub armour_saving: Option<(Tech,u64)>,
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    pub(super) farm_goal: usize,
    rallies: BTreeMap<EntityId, TileCoord>,
    /// Kinds of soldiers we have or train: swords, spears, riders, rams.
    pub(super) host: [usize; 4],
}

impl Ai {
    pub(super) fn lacks(v: &View<'_>, tech: Tech) -> bool {
        v.w.civilisation().is_some_and(|c| !c.technologies().iter().any(|r| r.tech == tech))
    }

    /// The building where this can be studied now, if anything allows it.
    pub(super) fn desk(&self, v: &View<'_>, tech: Tech, queue: usize) -> Option<EntityId> {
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
        let roster=self.town.roster.get_or_insert_with(||super::roster::Roster::project(v));
        self.town.cavalry=v.castle() && roster.heavy;
        let mixed=roster.mixed;
        if let Some((tech,at))=self.town.armour_saving {
            if v.studying(tech) || v.eco.has_researched(tech) {
                self.town.armour_saving=None;
            } else if at+118<=v.now {
                self.ban(TECH,tech as u64,v.now+54);
                self.town.armour_saving=None;
            }
        }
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
        // Don't confuse workers walking to the far side of the empire
        // with a force that can gather at full speed.
        let working = v.v.iter().filter(|u|matches!(u.state.task,
            aoe_sdk::UnitTask::Gathering | aoe_sdk::UnitTask::Farming |
            aoe_sdk::UnitTask::Returning | aoe_sdk::UnitTask::Seeding |
            aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Hunting)).count();
        let surplus = n>=100 && working*5 < v.v.len()*3 && r.iter().sum::<usize>() < n*14;
        let shortage = n>=68 && (dry || r[1]<n*2 || surplus && r[1]<n*3) && s.wood<325;
        let starving = v.now > 170 && s.food < 120 && r[0] < 8 + n;
        let ageing = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge]
            .into_iter()
            .find(|t| v.studying(*t));
        self.count_host(v);

        self.run_court(v, o);
        self.volleys(v, o);
        self.shelter(v, o);
        self.through_the_hall(v, o);
        self.finish(v, o);
        // Open the first house beside the starting group to keep the yard running.
        if v.now < 18 && free < 3 && v.total(B::House) == 0 {
            let start = v.v.first().map_or(v.home, |u|u.tile());
            if let Some(origin)=v.w.find_build_site(B::House,start,9,0,&[]) {
                self.break_ground(v,o,B::House,origin,2);
            }
        }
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
        // A landlocked village with no further site for a town can
        // still buy Imperial. Let a few seasons of expansion come first.
        let mature = n>=63 && v.towns.len()>=3 || n>=51 && v.now>=1820
            || n>=40 && v.now>=2120 && s.food>=560;
        let next = match v.age {
            Age::Dark if n >= 17 || (n >= 14 && s.food >= 470) => Some(Tech::FeudalAge),
            Age::Feudal
                if (alarm <= men + 2 || s.food >= 950)
                    && (n >= 20 || (n >= 17 && s.food >= 620)) =>
            {
                Some(Tech::CastleAge)
            }
            Age::Castle
                if mature && men >= if n>=74 {10} else {8} && danger < 0.68 * men as f64 + 1. =>
            {
                Some(Tech::ImperialAge)
            }
            _ => None,
        }
        .filter(|t| ready(*t) && ageing.is_none() && !self.banned(TECH, *t as u64));
        let mut saving = false;
        let mut click = None;
        self.town.purse = 0;
        self.town.ration = 0;
        if let Some(tech) = next
            && !(defend && castle)
        {
            let cost = v.tech_cost(tech);
            saving = if castle {
                self.near_enough(v, cost, if n>=90 {3.0} else {2.1})
            } else {
                // While the price is far off another Villager pays for himself.
                let fast=r[0]>=185 || s.food>=225;
                s.food * 5 >= cost.food*3 || n>=if dark {
                    if fast {19} else if s.food<130 {21} else {20}
                } else {23}
            };
            if saving {
                self.town.purse = cost.gold;
                self.town.ration = cost.food;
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
        let imperial = v.age == Age::Castle && ageing.is_none() && n >= 50;
        let schools_open=[B::SiegeWorkshop,B::Monastery,B::University,B::Castle].iter()
            .filter(|&&b|v.total(b)>0).count();
        let prepare = imperial && !saving && !defend && danger < 5.0
            && men >= 7 && (n>=52 || mature) && r[2] >= 63 && schools_open>0;
        if prepare {
            // Escrow a part of the price as the prerequisites go up.
            // Spare gold pays for ten more swords while the gold mines grow.
            let goal=v.tech_cost(Tech::ImperialAge).gold;
            self.town.purse=super::plan::escrow(goal,v.eco.state.recent_deliveries[2],
                schools_open,men,mature && ready(Tech::ImperialAge));
            o.bank.gold=o.bank.gold.saturating_sub(self.town.purse);
        } else if v.age==Age::Imperial && men>=10 && !defend {
            // Do not turn the last deliveries needed for Champion into
            // an extra field while the army fights with inferior weapons.
            for tech in self.town.armour_saving.map(|x|x.0).into_iter()
                .chain([Tech::TwoHandedSwordsman,Tech::Champion,Tech::Cavalier]) {
                if tech==Tech::Cavalier && !self.town.cavalry {continue;}
                if r[2]>45 && self.desk(v,tech,2).is_some() {
                    let fee=v.tech_cost(tech);
                    self.town.ration=fee.food;
                    self.town.purse=fee.gold;
                    break;
                }
            }
        }

        self.exchange(v, o, saving, dry, farmless);
        // --- 3. The land: nothing a grown town buys is worth more than another town.
        let pressed = danger > 0.7 * men as f64 + 3.0;
        // The wood of a town must never keep the people of the others without a roof.
        if castle && v.total(B::Market)==0 && v.done(B::Mill)>0 {
            self.build(v,o,B::Market,v.hold(v.home),24,4);
        }
        // The second yard doubles recruitment. Let a house overtake it
        // only if the delay would stall an existing queue, and keep the
        // first worker crew together from the start of the walk.
        let first = v.total(B::TownCenter)<2 && (castle || ageing==Some(Tech::CastleAge));
        if first {
            if free<2 && castle && v.total(B::House)==v.done(B::House) {
                self.build(v,o,B::House,v.home,18,2);
            }
            if r[1]>=95 || s.wood>=275 || r[2]>=75 || s.gold>=165 {
                self.settle(v,o,pressed);
            } else {
                // Out of both cash and planks. The camp must come first.
                self.camps(v,o,R::Wood);
                self.settle(v,o,pressed);
            }
        }
        if !first {self.outpost(v,o);}
        if shortage {
            self.renew(v,o);
        }
        if (castle || ageing.is_some()) && (r[1]<n*4 || self.work.census[1]<n/8 || self.work.rush) {
            self.camps(v,o,R::Wood);
        }
        if (castle || ageing==Some(Tech::CastleAge)) && v.total(B::TownCenter)<2 {
            if let Some(building)=self.desk(v,Tech::DoubleBitAxe,0)
                && o.pay(v.tech_cost(Tech::DoubleBitAxe)) {
                self.send(o,Order::Research{building,tech:Tech::DoubleBitAxe},"axes",TECH,Tech::DoubleBitAxe as u64);
            }
        } else if castle && (v.total(B::TownCenter)>=3 || n>=35) {
            self.learn_trades(v,o,r,!saving && !defend && !pressed);
        }
        if castle && free < 3 && v.total(B::House) == v.done(B::House) && (s.wood>=100 || r[1]>40) {
            self.build(v, o, B::House, v.hold(v.home), 20, 2);
        }
        // A few fields before both, or the wood of schools and towns lets the old ones die out.
        if castle && !pressed && !farmless && s.food<235 && v.total(B::Farm)<(n*39/100).min(55) && (n>=34 || v.total(B::Farm)<9) {
            self.field(v, o);
        }
        // A mining camp and both prerequisites precede speculative
        // expansion. Housing, emergency crops and the first towns still win.
        if castle && n >= 32 && (s.gold < 425 && (r[2] < n*3 || shortage) || self.work.rush && s.gold<710) {
            self.camps(v, o, R::Gold);
        }
        // A Monastery and Workshop unlock Imperial as well as a
        // University. The former can buy a fighter for gold alone.
        let monk_school=v.can(B::Monastery) && v.w.civilisation()
            .is_none_or(|c|c.has_training(B::Monastery,|k|k==U::Monk));
        if castle && v.done(B::Barracks)>0 && v.towns.len()>=2 &&
            n>=if shortage {51} else {41} && monk_school && v.total(B::Monastery)==0 &&
            (s.gold>155 || r[2]>90) && (n<90 || !shortage) && (!pressed || men>=8) {
            self.build(v,o,B::Monastery,v.hold(self.war.front().unwrap_or(v.home)),18,3);
        }
        if (imperial || v.age==Age::Castle && mature) && (v.towns.len()>=2 || mature)
            && v.done(B::Barracks)+v.done(B::Stable)>=1 && !pressed && schools_open<2 {
            if monk_school && v.total(B::Monastery)==0 {
                self.build(v,o,B::Monastery,v.home,19,3);
            } else if v.total(B::SiegeWorkshop)==0 && v.done(B::Blacksmith)>0 && v.can(B::SiegeWorkshop) {
                self.build(v,o,B::SiegeWorkshop,self.gate(v),20,3);
            } else if v.total(B::University)==0 {
                self.build(v,o,B::University,v.home,18,3);
            }
        }
        // Schools before the next town: 150 Villagers with one Barracks lost to forty swords.
        let bars = v.total(B::Barracks);
        if (self.town.cavalry && n>=41 || mixed && n>=55) && bars>0 {
            let stables=v.total(B::Stable);
            let want=if n<75 {1} else {(n/if self.town.cavalry {33} else {51}).clamp(2,16)};
            if stables<want && stables==v.done(B::Stable) && (!shortage || stables==0) {
                self.build(v,o,B::Stable,self.gate(v),17,3);
            }
        }
        if castle
            && (!shortage || bars<4 || bars<n/37 && men>=3*bars)
            && n >= 38
            && bars < (n / if self.town.cavalry {33} else {24}).clamp(1, 14)
            && bars <= v.done(B::Barracks) + n / 90
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        if !first {
            self.settle(v, o, pressed || (shortage && v.towns.len()>=4)
                || (imperial && v.towns.len()>=4 && s.wood<440)
                || (n>=70 && v.done(B::Farm)*3<n && v.towns.len()>=4 && s.wood<350));
        }

        // --- 4. What pays for itself, then steel, then engines.
        let share = if n < 36 { 0 } else if n < 60 {
            n / 5
        } else if n < 105 {
            n * 30 / 100
        } else if n < 160 {
            n / 2
        } else {
            n * 7 / 10
        };
        // Give the idle yards their next round of food while expanding.
        // Leave the full treasury to the army once an attack is imminent.
        let protected=if castle && !defend && !pressed && alarm<2
            && n<102 && !saving && !bleeding && v.now<2350 {
            let places=v.b.iter().filter(|b|b.kind()==B::TownCenter && b.idle()).count();
            let cap=if n<65 {3} else if men*3<n {1} else {2};
            ((places.min(cap) as u32)*v.unit_cost(U::Villager).food).min(o.bank.food)
        } else {0};
        o.bank.food-=protected;
        let army_owed = castle
            && men < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && men < ARMY;

        // A civilisation may require an unlock before there is even
        // a first recruit on the main line to count.
        let opening=men<3 && v.done(B::Barracks)>0 && self.town.roster.as_ref()
            .is_some_and(|r| r.ranks.iter().any(|&(line,t)|Some(line)==r.foot && !v.eco.has_researched(t)));
        if !dark && (opening || !defend && (men>=8 || men>=3 && !saving)) {
            self.military_studies(v,o);
        }
        if castle && v.done(B::Monastery)>0 {
            self.monastic_orders(v,o,saving || prepare,pressed || defend);
        }
        if castle && men >= 10 && !saving && !prepare && free>0
            && (v.age==Age::Imperial || ageing==Some(Tech::ImperialAge) || defend || v.now>1960) {
            self.workshops(v,o,shortage);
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
            _ if n >= 43 && self.work.rush && idle * 3 > n && s.food < 520 => 0,
            _ if n >= 69 && idle * 4 > n && s.food < 650 => 0,
            _ if surplus && s.food < 500 => 0,
            _ if shortage && n>=145 && s.food < 200 => 0,
            _ => (110 + 50 * v.towns.len()).min(PEOPLE),
        };
        o.bank.food+=protected;
        let mut planned = n + queued;
        let mut yard_free = false;
        for town in v.b.iter().filter(|b| b.kind() == B::TownCenter && b.complete()) {
            let queue = town.state.production_queue.len();
            if dark
                && (7..18).contains(&n)
                && (n>=11 || bleeding || alarm>0 || v.now>270)
                && queue <= 1
                && self.desk(v, Tech::Loom, 1) == Some(town.id())
                && (o.bank.food < 50 && queue == 0 || bleeding)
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
            if queue < 1 + usize::from(o.bank.food > if castle {320} else if n < 15 {50} else {155})
                && planned < cap
                && o.pay(v.unit_cost(U::Villager))
            {
                planned += 1;
                let order = Order::Train { building: town.id(), kind: U::Villager };
                self.send(o, order, "villager", NONE, 0);
            }
        }

        if castle && (shortage || s.wood<175 && (r[1]<n*2 || free>5)) {
            if !shortage { self.renew(v,o); }
            if (idle*10>n || shortage) && s.food<450 && v.total(B::Farm)<n*42/100 && free>3 { self.field(v,o); }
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
        let margin = if shortage { (makers/2).clamp(4,17) } else if castle { (3+makers+makers/3).min(85) } else if n<9 {2} else {3};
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
        // A tree right by the town is already an efficient drop. Use
        // the first hundred wood to shorten the much busier food route.
        if (5..=7).contains(&n) && !self.town.narrow && v.total(B::Mill)==0
            && v.total(B::LumberCamp)==0 && self.land.wild>=260
            && v.v.iter().filter(|u|u.state.hunt_target.is_some()).count()<3
            && v.w.resources_in(Some(R::Wood),super::around(v.home,7)).iter()
                .filter(|t|near(t.tile,v.home,7) && self.detour(t.tile)<4)
                .map(|t|u32::from(t.remaining)).sum::<u32>()>=125 {
            self.first_camp(v,o,R::Food);
        }
        if v.total(B::LumberCamp)==0 && n>=5 && (!self.town.narrow || n>=16) {
            self.first_camp(v,o,R::Wood);
        }
        if v.total(B::Mill)==0 && n>=7 && (n>=11 || v.v.iter()
            .filter(|u|u.state.hunt_target.is_some()).count()<4) {
            self.first_camp(v,o,R::Food);
        }
        if v.total(B::MiningCamp)==0 && (ageing==Some(Tech::FeudalAge) && s.wood>=225 || !dark && v.total(B::Market)>0)
            && (self.land.gold_room<14 || ageing==Some(Tech::CastleAge)) {
            self.first_camp(v,o,R::Gold);
        }
        if n<15 || n>=45 || v.total(B::Dock)>0 { self.coast(v,o); }
        if castle && n<=150 { self.river_mill(v,o); }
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
        if dark && v.total(B::Mill)>0 && v.total(B::LumberCamp)==0 && n>=10
            && v.now<485 && r[1]>18 && s.wood<100 && self.land.wood>300 && !self.banned(KIND,B::LumberCamp as u64) {
            o.save(v.building_cost(B::LumberCamp));
        }
        if v.done(B::Mill) > 0 && v.total(B::LumberCamp)>0 && (castle || v.total(B::Market)>0 || self.land.wood<530 && n>=16 && s.wood>185) {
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
                if dark && s.wood<410 {
                    base.min(if starving && v.now>470 || self.land.wild<300 && s.food<230 {5} else if self.land.wild>=1350 {2} else {4})
                } else if v.total(B::Market)==0 {base.min(3)}
                else if ageing==Some(Tech::CastleAge) && s.wood<400 {base.min(7)}
                else {base}
            } else if s.food>1600 {n*2/5}
            else {goal.max(n*53/100)+n/32};
        if !shortage && (castle || v.total(B::Blacksmith)>0 || dark && ageing.is_none() && v.now>395 && s.wood>115) && !(castle && s.wood<175 && (r[1]<n*2 || free>5)) { self.renew(v,o); }
        let urgent=farms<self.town.farm_goal && (starving || castle && s.food<720 && farms<n*51/100);
        if urgent && self.field(v,o) && s.food<290 && farms<n*47/100 {
            // Do not wait for six separate foundations while two crops are dying out.
            self.field(v,o);
        }
        if castle && !tight && n>=26 {
            self.camps(v,o,R::Stone);
        }
        if !shortage || bars<3 || v.done(B::Market)==0 { self.ladder(v,o,ageing,tight); }
        if !defend && (men<screen ) {
            self.train(v,o,false);
        }
        if castle { self.camps(v,o,R::Gold); }
        if castle && n>=49 {self.citadel(v,o);}
        if castle && !shortage && (n>=75 || o.bank.wood>=420) {
            self.kit(v,o);
            self.develop(v,o,n);
        }
        let rows=if castle && s.wood>750 {4}else{1};
        for _ in 0..rows {
            let laid=self.land.pending.iter().filter(|(k,_)|*k==B::Farm).count();
            if farms+laid>=self.town.farm_goal || !self.field(v,o){break;}
        }

        if castle && !defend && (!army_owed || o.bank.food>220) && (n>=46 || danger>0.0 || o.bank.food>420) {
            // Reserve enough for another round of workers when the current
            // yard queues empty. A queued soldier cannot be eaten.
            if n<112 && men>=share && danger<4.0 && !bleeding {
                o.bank.food=o.bank.food.saturating_sub((v.towns.len() as u32*20).min(115));
            }
            self.train(v,o,false);
        }
        self.merchants(v,o);
        self.dispatch(v,o);
        self.prospect(v,o);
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
            (B::Barracks, bar == 0 && castle && (two || n>=32)),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, castle && two && n>=43 && bar < 2),
            (B::SiegeWorkshop, castle && two && n >= 54 && has(B::SiegeWorkshop) == 0),
            (B::Barracks, castle && bar < (n / 18).min(14)),
            (B::University, castle && n>=74 && has(B::University)==0 && (has(B::Monastery)==0 || n>=106 && !self.land.treeless)),
            (B::Stable, castle && (n>=88 && v.age==Age::Imperial || n>=72 && Self::lacks(v,Tech::Champion) && s.gold>340) && has(B::Stable) == 0),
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
    pub(super) fn gate(&self, v: &View<'_>) -> TileCoord {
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
        if v.age==Age::Castle && n>=59 && v.done(B::Barracks)>=3 {
            plans.push((B::SiegeWorkshop,1,3));
            if v.total(B::Monastery)==0 {plans.push((B::University,1,3));}
        }
        // The King's keep comes out of stone that would lie about.
        if n >= 145 && s.stone >= 855 {
            plans.push((B::Castle, if n < 150 { 1 } else { v.towns.len() / 3 + 1 }, 8));
        }
        if n>=75 && (v.age==Age::Imperial || v.studying(Tech::ImperialAge)) {
            let capacity=if Self::lacks(v,Tech::HeavyScorpion) {57} else {39};
            let plan=(1+n/capacity).min(26);
            let busy=v.b.iter().filter(|b|b.kind()==B::SiegeWorkshop && b.idle()).count();
            if busy<2 && (s.gold>125 || v.eco.state.recent_deliveries[2]>310) {
                plans.push((B::SiegeWorkshop,plan,3));
            }
        }
        if n>=80 && v.age==Age::Imperial && v.total(B::Monastery)>0 &&
            (s.gold>=245 || v.eco.state.recent_deliveries[2]>=n as u64*4) &&
            !v.b.iter().any(|b|b.kind()==B::Monastery && b.idle()) {
            plans.push((B::Monastery,(1+n/65).min(16),3));
        }
        if (!resting || rich) && (n>=95 || rich) {
            plans.push((B::Barracks, schools, 3));
        }
        
        if n >= 96 && s.wood > 290 {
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
            (Tech::Wheelbarrow, if v.towns.len()>=2 {total*0.115} else {0.}),
            (Tech::BowSaw, r[1] * 0.18),
            (Tech::HeavyPlow, farms * 2.4),
            (Tech::GoldMining, r[2] * 0.18),
            (Tech::HandCart, if v.towns.len()>=2 && v.count>=39 {total*0.115} else {0.}),
            (Tech::GoldShaftMining, if v.count>=112 {r[2]*0.15} else {0.}),
            (Tech::StoneMining, if v.count>=125 {r[3]*0.20} else {0.}),
            (Tech::Guilds, if v.count>=125 {105.} else {0.}),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * 2.45),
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
        let close=|price:u32,stock:u32,supply:f64| f64::from(price.saturating_sub(stock))<=supply*1.35;
        let economy=matches!(tech,Tech::Wheelbarrow|Tech::DoubleBitAxe|Tech::HandCart|Tech::BowSaw|Tech::GoldMining);
        if !economy && self.town.ration>0 && v.age==Age::Imperial {return;}
        if o.pay(cost) {
            self.send(o, Order::Research { building, tech }, "trade tech", TECH, tech as u64);
        } else if hold && worth>if economy {1.19} else {1.47}
            && close(cost.wood,o.bank.wood,r[1]) && close(cost.food,o.bank.food,r[0])
            && close(cost.gold,o.bank.gold,r[2]) && (economy || v.eco.free_population()>4) {
            o.save(cost);
        }
    }

    fn count_host(&mut self, v: &View<'_>) {
        let mut host = [0; 4];
        let queued = v.b.iter().flat_map(|b| b.state.queued_units());
        for kind in v.men.iter().map(|u| u.kind()).chain(queued) {
            if matches!(kind,U::Monk|U::King|U::Steward|U::Villager) || super::battery::bolt(kind) {continue;}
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
            host[slot] += 1;
        }
        self.town.host = host;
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
        let profile=|k| v.w.civilisation().and_then(|c|c.unit_profile(k))
            .unwrap_or_else(||rules::unit_profile(k));
        let spear=foot.iter().copied().find(|&k|profile(k).line==U::Spearman);
        let Some(roster)=self.town.roster.as_ref() else {return;};
        let infantry=roster.recruits(v,B::Barracks,o.bank);
        let knights=if v.done(B::Stable)>0 {roster.recruits(v,B::Stable,o.bank)} else {Vec::new()};
        let noble=if v.done(B::Castle)>0 && (raided || o.bank.gold>145 || infantry.is_empty()) {
            roster.recruits(v,B::Castle,o.bank).first().copied()
        } else {None};
        let castle = v.castle();
        let riders = self.war.riders();
        let [_, mut spears, mut horses, _] = self.town.host;
        let pikes =
            if castle { (riders * 3 / 4).min(men / 3 + 3) } else { riders + riders.min(2) };
        let mut batch: BTreeMap<U, Vec<EntityId>> = BTreeMap::new();
        let mut room = v.eco.free_population() as usize;
        let front = self.war.front().unwrap_or(v.home);
        let mut makers: Vec<&Building> = v
            .b
            .iter()
            .filter(|b| b.complete() && (matches!(b.kind(), B::Barracks | B::Stable) || b.kind()==B::Castle && noble.is_some()))
            .collect();
        // Schools next to the war are filled first.
        let mounted = knights.first().copied();
        let cavalry = mounted.is_some() && (roster.mixed || Self::lacks(v,Tech::Champion));
        let heavy=self.town.cavalry && mounted.is_some();
        let plenty = o.bank.gold>=if heavy {75} else if cavalry {125} else if v.age==Age::Imperial {235} else {540};
        let few = if heavy {horses*4<men*3+12} else {horses*if cavalry {3} else {5}<men+8};
        let prefer_horse = (o.bank.gold<40 || plenty && mounted.is_some()) && few && spears>=pikes;
        makers.sort_by_key(|b| {
            let far = distance_squared(b.center(), front);
            let later = if b.kind()==B::Castle {o.bank.gold<250 && !raided}
                else {(b.kind() == B::Stable) != prefer_horse};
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
            let kind = if b.kind()==B::Castle {
                has(noble,o).filter(|_| raided || o.bank.gold>=105 || infantry.is_empty())
            } else if b.kind() == B::Stable {
                let least = if heavy && o.bank.gold<75 {80} else if o.bank.gold < 90 { 110 } else { 550 };
                if plenty && (heavy && horses*5<men*4+15 || o.bank.gold>=115 && horses*if cavalry {2} else {4}<men+12) {
                    knights.iter().copied().find(|&k|o.has(v.unit_cost(k)))
                } else {
                    has(horse,o).filter(|_| horses*2<men+8 && o.bank.food>=least)
                }
            } else if spear.is_some()
                && (spears < pikes && (o.bank.wood>=105 || raided || o.bank.gold<20)
                    // A spear is half wood: with a hoard of it, food pays for more men that way.
                    || o.bank.wood > 2000 && o.bank.food < 700 && spears < men / 5)
            {
                has(spear, o)
            } else {
                infantry.iter().copied().find(|&k|o.has(v.unit_cost(k))).or_else(|| {
                    // Without gold the front is made of spears, and so is a hoard of wood.
                    // A temporary savings reserve is no reason to make a
                    // new army of spears. Save timber for ballistae and fields.
                    let scarce = v.eco.state.recent_deliveries[2] < 75;
                    if !scarce && !raided && men>=10 && spears>=pikes && o.bank.wood<375 {
                        return None;
                    }
                    let cap = if scarce { men + 2 } else { men/6 + 2 };
                    let mass = ((raided || scarce || spears < cap || o.bank.food > 870 && o.bank.wood > 500) && (o.bank.gold < 100 || infantry.is_empty())
                        && (horse.is_none()
                            || spears < men / 4 + 8
                            || o.bank.food > 400
                            || o.bank.wood > 900))
                        || (raided && men < 12);
                    has(spear, o).filter(|_| mass && (raided || o.bank.wood>=110 || v.eco.state.recent_deliveries[1]>200))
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

}
