//! The town: one list, paid from the top. Whatever cannot be paid yet puts its price aside, so the
//! order of the list is the whole plan: safety, the court, the next age, the next Town Center,
//! steel, engines, the army that is owed, Villagers, camps, fields, schools, and swords from
//! everything that is left.
use super::{Ai, KIND, NONE, Out, TECH, View, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, EntityId, Order, RallyTarget, ResourceKind as R, Stockpile,
    Tech, TileCoord, UnitKind as U, WorldPosition, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// The most Villagers and soldiers the plan asks for: far beyond what an hour can feed.
const PEOPLE: usize = 800;
const ARMY: usize = 1000;

#[derive(Default)]
pub struct Town {
    // When the sword line stops early and we can make knights, commit
    // to stables and their upgrades before the initial military buildup.
    pub cavalry: bool,
    pub lumber_fund: u32,
    pub trade_until: [u64;3],
    pub bought: [bool;3],
    /// Full, able to pay for a House, and no place for one.
    pub boxed: bool,
    boxed_since: u64,
    /// It happened before.
    pub(super) narrow: bool,
    /// The gold an age waits for: the Market leaves it alone.
    pub(super) purse: u32,
    /// What the next age still lacks: food, gold.
    lack: (u32, u32),
    saving_since: u64,
    saving_off: u64,
    owed: Option<(B, u64)>,
    pub(super) farm_goal: usize,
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
    (Tech::Champion, 0, 22, true),
    (Tech::ChainMailArmor, 40, 16, true),
    (Tech::IronCasting, 45, 20, true),
    (Tech::PlateMailArmor, 0, 24, true),
    (Tech::BlastFurnace, 0, 25, true),
    (Tech::Squires, 40, 20, false),
    (Tech::Arson, 40, 20, false),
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
        self.town.cavalry = v.castle() && (Self::lacks(v,Tech::TwoHandedSwordsman) || !Self::lacks(v,Tech::Paladin) && !self.war.pike_front())
            && Self::lacks(v,Tech::Champion) && v.w.civilisation().is_some_and(|c|
            c.has_training(B::Stable, |k| k==U::Knight)
            && (!Self::lacks(v,Tech::Paladin) || !c.has_training(B::Barracks, |k| c.unit_profile(k)
                .is_some_and(|p|p.armed && p.strength>=680 && p.range<=1))));
        self.select_line(v);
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
        let dry = self.frontier.imports || v.done(B::Market) > 0 && self.land.treeless && r[1] < n * 2;
        // Don't confuse workers walking to the far side of the empire
        // with a force that can gather at full speed.
        let working = v.v.iter().filter(|u|matches!(u.state.task,
            aoe_sdk::UnitTask::Gathering | aoe_sdk::UnitTask::Farming |
            aoe_sdk::UnitTask::Returning | aoe_sdk::UnitTask::Seeding |
            aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Hunting |
            aoe_sdk::UnitTask::Shepherding)).count();
        let surplus = n>=100 && working*5 < v.v.len()*3 && r.iter().sum::<usize>() < n*14;
        let shortage = self.work.barren || n>=68 && (dry || r[1]<n*2 || surplus && r[1]<n*3) && s.wood<325;
        let starving = v.now > 170 && s.food < 120 && r[0] < 8 + n;
        let ageing = [Tech::FeudalAge, Tech::CastleAge, Tech::ImperialAge]
            .into_iter()
            .find(|t| v.studying(*t));
        self.count_host(v);

        // Preserve the King's order and the repair crew even when
        // dozens of villagers need a path away from the same battle.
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
        if v.count >= 3 && !(self.town.narrow && free<=2 && n<=12) {self.hunt(v, o);}

        // --- 1. Men for the gate, before everything.
        let hunt_king = !dark && !self.watch.exposed.is_empty() && n>=23 && v.now<1730;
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
        let screen=if hunt_king {screen.max(6)} else {screen};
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
            Age::Dark if n >= 17 || (n >= 14 && s.food >= 470) => Some(Tech::FeudalAge),
            Age::Feudal
                if (alarm <= men + 2 || s.food >= 950)
                    && (n >= 20 || (n >= 17 && s.food >= 620)) =>
            {
                Some(Tech::CastleAge)
            }
            Age::Castle
                if n >= 56 && (men >= 9 || men>=7 && n>=68 || men>=6 && n>=85)
                    && (v.towns.len() >= 2 || n>=78)
                    && danger < 0.57 * men as f64 =>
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
                self.near_enough(v, cost, if n>=90 {3.0} else {2.25})
            } else {
                // While the price is far off another Villager pays for himself.
                s.food * 5 >= cost.food*3 || n >= if dark {19} else {22}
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
        let imperial = v.age == Age::Castle && ageing.is_none() && n >= 50;
        let prepare = imperial && !saving && !defend && danger < 5.0
            && men >= 7 && n >= 51 && r[2] >= 80 && v.done(B::Barracks)+v.done(B::Stable) >= 2
            && (ready(Tech::ImperialAge) || !shortage && v.total(B::SiegeWorkshop)>0);
        if prepare {
            self.town.purse = v.tech_cost(Tech::ImperialAge).gold;
            // Do not starve the army below the very threshold for advancement.
            let keep=if men<13 {120} else if shortage {60} else {0};
            o.bank.gold = o.bank.gold.saturating_sub(self.town.purse)
                .max(keep.min(o.bank.gold));
        }

        self.arsenal.booked=None;
        self.arsenal.priority=false;
        if !saving && (!prepare || men>=13) {
            self.commission(v,o,defend || danger>men as f64*0.75);
        }
        self.exchange(v, o, saving, dry, farmless);
        // Keep enough food in reserve to pay for the next deliveries.
        // A shortage slows even an army one hit away from victory.
        if castle && n>=100 {
            let bill=v.eco.state.food_upkeep_per_minute;
            let buffer=if s.food<130 && r[0]<=bill as usize*2 {bill/5} else {bill/12};
            o.bank.food=o.bank.food.saturating_sub(buffer.min(280));
        }
        if n>=80 && !saving && !defend {self.caravans(v,o);}
        self.intelligence(v,o);
        // --- 3. The land: nothing a grown town buys is worth more than another town.
        let pressed = danger > 0.7 * men as f64 + 3.0;
        // The wood of a town must never keep the people of the others without a roof.
        if castle && v.total(B::Market)==0 && v.done(B::Mill)>0 {
            self.build(v,o,B::Market,v.hold(v.home),24,4);
        }
        // A burnt neighbourhood can leave a whole army stranded in
        // queues. Count the people without beds too, even when free is 0.
        let debt=v.eco.population().saturating_sub(v.eco.population_cap()) as usize;
        let building=v.total(B::House)-v.done(B::House);
        if castle && free<3 && (building==0 || building*5<debt+2) {
            self.rehouse(v,o,debt,building);
        }
        let fourth=castle && n>=44 && men>=5 && v.total(B::TownCenter)==3 && !defend
            && r[0]>=395 && r[1]>=170 && v.done(B::Barracks)+v.done(B::Stable)>=2 && !shortage;
        let growing=(v.total(B::TownCenter)<3 || fourth) && (!pressed || v.total(B::TownCenter)<2) && (n<28 || s.food>=140 || r[0]>=220);
        if growing {
            self.settle(v,o,false);
        }
        // The first stronghold is also a refuge after a town falls.
        // Don't spend the last hundred stone on a distant new yard.
        let passage=self.passage(v);
        let keep=castle && v.total(B::Castle)==0 && v.can(B::Castle)
            && v.towns.len()>=2 && n>=(if passage {36}else{54}) && !growing;
        if keep {
            self.citadel(v,o);
            if s.stone+140>=v.building_cost(B::Castle).stone && r[3]>25 {
                o.bank.stone=0;
            }
        }
        if shortage {
            self.renew(v,o);
            if self.frontier.imports && n>=28 && v.total(B::MiningCamp)<2+n/70 {
                self.camps(v,o,R::Gold);
            }
        }
        if (castle || ageing.is_some()) && (r[1]<n*3 || self.work.census[1]<n/8) {
            self.camps(v,o,R::Wood);
        }
        if (castle || ageing==Some(Tech::CastleAge)) && v.total(B::TownCenter)<2 {
            if let Some(building)=self.desk(v,Tech::DoubleBitAxe,0)
                && o.pay(v.tech_cost(Tech::DoubleBitAxe)) {
                self.send(o,Order::Research{building,tech:Tech::DoubleBitAxe},"axes",TECH,Tech::DoubleBitAxe as u64);
            }
        } else if castle && (v.total(B::TownCenter)>=3 || n>=35) {
            self.learn_trades(v,o,r,!saving && !defend);
        }
        // A few fields before both, or the wood of schools and towns lets the old ones die out.
        if castle && !pressed && !farmless && (!self.work.barren || v.done(B::Farm)<15) && s.food<235 && v.total(B::Farm)<(n*39/100).min(55) && (n>=34 || v.total(B::Farm)<9) {
            self.field(v, o);
        }
        // A mining camp and both prerequisites precede speculative
        // expansion. Housing, emergency crops and the first towns still win.
        if castle && n >= 39 && s.gold < 455 && (r[2] < n*4 || self.land.gold_room*4<n || shortage) {
            self.camps(v, o, R::Gold);
        }
        if castle && (30..90).contains(&n) && v.towns.len()>=2 && (passage || n>=44)
            && self.land.stone_room<3 && s.stone<420 && !shortage && !pressed {
            self.camps(v,o,R::Stone);
        }
        // The Monastery can contribute to the first field battle while
        // the second prerequisite is still going up.
        if castle && n>=(if passage {50}else{42}) && v.towns.len()>=2 && v.done(B::Barracks)>=1
            && v.total(B::Monastery)+v.total(B::University)==0
            && (!shortage || men>=7 && r[2]>100) && Self::second_school(v)==B::Monastery {
            self.build(v,o,B::Monastery,v.home,17,3);
        }
        if imperial && n>=50 && v.towns.len() >= 2 && v.done(B::Barracks)+v.done(B::Stable) >= 1
            && (!pressed || men>=28) && (!self.work.barren || men>=9 && v.done(B::Farm)>=14) {
            if v.total(B::SiegeWorkshop) == 0 {
                self.build(v, o, B::SiegeWorkshop, self.gate(v), 20, 3);
            } else if n >= 52 && v.total(B::Monastery)+v.total(B::University)==0 {
                self.build(v,o,Self::second_school(v),v.home,18,3);
            }
        }
        // Schools before the next town: 150 Villagers with one Barracks lost to forty swords.
        let bars = v.total(B::Barracks);
        if self.town.cavalry && bars>0 && n>=41 {
            let stables=v.total(B::Stable);
            let want=if n<68 {1} else {(n/31).clamp(2,16)};
            if stables<want && stables==v.done(B::Stable) && (!shortage || stables==0) {
                self.build(v,o,B::Stable,self.gate(v),17,3);
            }
        }
        if castle
            && (!shortage || bars<2 || bars<n/37 && men>=5*bars && !self.work.barren)
            && n >= 38
            && bars < (n / if self.town.cavalry {33} else {21}).clamp(1, 14)
            && bars <= v.done(B::Barracks) + n / 90
        {
            self.build(v, o, B::Barracks, self.gate(v), 20, 3);
        }
        let wait=pressed || (shortage && v.towns.len()>=4)
            || (imperial && v.towns.len()>=5 && s.wood<600)
            || (self.arsenal.priority && v.towns.len()>=4 && s.wood<390);
        if !growing { self.settle(v,o,wait); }

        // --- 4. What pays for itself, then steel, then engines.
        let share = if self.work.barren && n>=40 { n/2 }
        else if n < 40 { 0 } else if n < 60 {
            n / 7
        } else if n < 105 {
            n * 32 / 100
        } else if n < 160 {
            n * 61 / 100
        } else {
            n * 7 / 10
        };
        let share=if !passage && n>=37 && v.now>=1510 {
            share.max(((v.now.saturating_sub(1380)/34) as usize).min(n/3).min(28))
        }else{share};
        // Give the idle yards their next round of food while expanding.
        // Leave the full treasury to the army once an attack is imminent.
        let protected=if castle && !defend && !pressed && alarm<2
            && n<102 && !self.work.barren && !saving && !bleeding && v.now<2350 {
            let places=v.b.iter().filter(|b|b.kind()==B::TownCenter && b.idle()).count();
            let cap=if n<65 {3} else if men*3<n {1} else {2};
            ((places.min(cap) as u32)*v.unit_cost(U::Villager).food).min(o.bank.food)
        } else {0};
        o.bank.food-=protected;
        let army_owed = castle
            && men < if alarm == 0 && !bleeding { share } else { share.max(n * 2 / 5) }
            && men < ARMY;

        if castle && v.done(B::Castle)>0 && !defend {self.charges(v,o);}
        let church=castle && n>=40 && v.done(B::Monastery)>0;
        let first=church && v.eco.state.unit_counts[U::Monk as usize]<2 && men>=6;
        if first { self.vows(v,o,saving || prepare); }
        if !defend && !dark && (men >= 8 || (men >= 3 && !saving)) {
            self.study(v, o);
        }
        if church && !first { self.vows(v,o,saving || prepare); }
        if castle && !defend && men >= 18 && n>=66 && !saving && !prepare && free >= 3 && (!shortage || self.town.host[3]<2) {
            self.arm_workshops(v, o);
        }
        if !defend && !saving && !self.arsenal.priority && (v.age==Age::Imperial || ageing==Some(Tech::ImperialAge)) {
            self.regiments(v,o);
        }
        if (army_owed || hunt_king && men<6 && (castle || ageing.is_some())) && !defend {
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
            // Growth on imported wood must leave housing for soldiers.
            _ if self.work.barren && n>=39 && (idle*6>=n || surplus || free<=3 && men<n/3) => 0,
            _ if n >= 72 && idle * 4 > n && s.food < 780 => 0,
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
                && (7..17).contains(&n)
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
            if !self.work.barren && (idle*10>n || shortage) && s.food<450 && v.total(B::Farm)<n*42/100 && free>3 { self.field(v,o); }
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
        let margin = if shortage { (makers/2).clamp(4,17) } else if castle { (3+makers+makers/3).min(85) } else {3};
        let house = free + 5 * open_house < margin && open_house < 2 + makers / 4;
        // Houses of a large realm stand round all its Town Centers.
        let turn = (v.now / 6) as usize % v.towns.len().max(1);
        let suburb =
            if n < 45 { v.home } else { v.towns.get(turn).copied().unwrap_or(v.home) };
        // Civilisations with ample starting population can run out
        // of construction space without ever encountering a housing cap.
        if dark && n>=14 && s.wood>=160 && ageing.is_none() && v.now>370 &&
            (v.total(B::Mill)==0 && self.banned(KIND,B::Mill as u64) ||
             v.total(B::LumberCamp)==0 && self.banned(KIND,B::LumberCamp as u64)) {
            self.town.narrow=true;
        }
        let schools_needed=dark && n>=13 && self.town.narrow && ageing.is_none()
            && v.total(B::Mill)+v.total(B::LumberCamp)+v.total(B::Dock)+v.total(B::MiningCamp)+v.total(B::Barracks)<2;
        if (full || (house && !castle)) && (ageing.is_none() || free==0)
            && !(schools_needed && v.total(B::House)>=3) {
            self.build(v, o, B::House, suburb, 20, if full { 2 } else { 1 });
        }
        if !full || s.wood < 25 || n > 60 {
            self.town.boxed_since = v.now;
        }
        // Once shut in, a town is shut in again with every House.
        let wait = if self.town.narrow || n==3 { 5 } else { 24 };
        self.town.boxed = v.now > self.town.boxed_since + wait;
        if self.town.boxed {
            self.town.narrow=true;
            self.bridge_out(v,o);
        }
        if self.town.narrow && n<=50 && s.wood>=25 {
            // Start the next opening while there is still room to grow.
            let site=if schools_needed || free>=3 && n>=9 && dark {
                if v.total(B::Mill)==0 {B::Mill} else if v.total(B::LumberCamp)==0 {B::LumberCamp} else {B::House}
            } else if free<4 && open_house==0 {B::House}
            else if v.age==Age::Feudal && v.total(B::Market)==0 {B::Market}
            else if v.age==Age::Feudal && v.total(B::Blacksmith)==0 {B::Blacksmith}
            else {B::House};
            if (open_house==0 && free<=5 || site!=B::House)
                && (self.town.boxed || schools_needed || self.banned(KIND,site as u64) ||
                    v.w.find_build_site(site,v.home,22,0,&[]).is_none()) {
                self.clear_plot(v,o,site);
            }
            if schools_needed && site!=B::House && !self.banned(KIND,site as u64)
                && self.due("terrace",v.now,6) && o.has(v.building_cost(site)) {
                self.build(v,o,site,v.home,18,3);
            }
            if schools_needed && v.total(B::Dock)==0 && v.can(B::Dock)
                && self.due("inlet",v.now,19) && o.has(v.building_cost(B::Dock))
                && let Some(origin)=v.w.find_build_site(B::Dock,v.home,24,0,&[]) {
                self.break_ground(v,o,B::Dock,origin,3);
            }
        }
        // An early mill lets the first gathering party work a distant
        // patch of berries. This is safe with close, abundant timber.
        if (5..=12).contains(&n) && v.total(B::Mill)+v.total(B::LumberCamp)==0
            && self.land.wood>=1750 && self.land.wild>=380 && self.work.timber>=6
            && v.w.resources_in(Some(R::Wood),super::around(v.home,6)).iter()
                .filter(|t|near(t.tile,v.home,6)).take(3).count()>=3 {
            self.first_camp(v,o,R::Food);
        }
        if v.total(B::LumberCamp)==0 && n>=5 && (!self.town.narrow || n>=16 || schools_needed && v.total(B::Mill)>0) {
            self.first_camp(v,o,R::Wood);
        }
        if v.total(B::Mill)==0 && n>=7 && (!self.town.narrow || schools_needed || n>=14 || free>=4) {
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
        if v.done(B::Mill) > 0 && v.total(B::LumberCamp)>0 && (castle || v.total(B::Market)>0 || self.land.wood<530) {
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
            else if dark && ageing.is_none() && n<14 && !starving {0}
            else if !castle {
                let base=goal.saturating_sub(wild);
                if dark && s.wood<410 {
                    base.min(if starving && v.now>470 || self.land.wild<200 && s.food<220 {5} else {2})
                } else if v.total(B::Market)==0 {base.min(3)}
                else if ageing==Some(Tech::CastleAge) && s.wood<400 {base.min(7)}
                else {base}
            } else if s.food>1600 {n*2/5}
            else {goal.max(n*53/100)+n/32};
        if !shortage && (castle || v.total(B::Blacksmith)>0) && !(castle && s.wood<175 && (r[1]<n*2 || free>5)) { self.renew(v,o); }
        let urgent=farms<self.town.farm_goal && (starving || castle && s.food<720 && farms<n*51/100);
        if urgent && self.field(v,o) && s.food<290 && farms<n*47/100 {
            // Do not wait for six separate foundations while two crops are dying out.
            self.field(v,o);
        }
        if castle && !tight && n>=26 {
            self.camps(v,o,R::Stone);
        }
        if !shortage || bars<2 || v.done(B::Market)==0 { self.ladder(v,o,ageing,tight); }
        if !defend && men<screen && !(hunt_king && men<6 && (castle || ageing.is_some())) {
            self.train(v,o,false);
        }
        if castle { self.camps(v,o,R::Gold); }
        if castle && n>=(if passage {48}else{62}) && !keep {self.citadel(v,o);}
        if castle && !shortage && (n>=75 || o.bank.wood>=420) {
            self.kit(v,o);
            self.develop(v,o,n);
        }
        let rows=if castle && s.wood>750 {if n>=190 {3} else {4}}else{1};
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
        self.dispatch(v,o);
        self.explore_resources(v,o);
        self.distant_jobs(v,o);
        self.rally(v,o);
    }

    fn rehouse(&mut self,v:&View<'_>,o:&mut Out<'_>,debt:usize,open:usize) {
        let n=v.towns.len().max(1);
        let turn=v.now as usize/4;
        let need=(debt+4).div_ceil(5).saturating_sub(open).min(4);
        for i in 0..need {
            let at=v.towns.get((turn+i)%n).copied().unwrap_or(v.home);
            if i>0 {self.bans.remove(&(KIND,B::House as u64));}
            if !self.build(v,o,B::House,at,21,if debt>0 {3} else {2}) {break;}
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

    fn second_school(v:&View<'_>)->B {
        if v.castle() && v.can(B::Monastery) && v.options(B::Monastery).contains(&U::Monk) {
            B::Monastery
        } else {B::University}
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
            && (self.losses.len() >= 2 || v.now > 1440 || self.war.danger() > 2.5
                || !self.watch.exposed.is_empty() && n>=21 && (ageing.is_some() || s.wood>=260));
        let list: [(B, bool); 13] = [
            // Market and Blacksmith open the Castle Age; the Barracks waits for the click, unless
            // somebody comes.
            (B::Barracks, bar == 0 && (stranded || soldiers_first)),
            (B::MiningCamp, gold.is_some() && !tight),
            (B::Market, !dark && has(B::Market) == 0 && v.done(B::Mill) > 0),
            (B::Blacksmith, !dark && has(B::Blacksmith) == 0),
            (B::Barracks, bar == 0 && castle && (two || n>=35)),
            (B::ArcheryRange, spare && has(B::ArcheryRange) == 0),
            (B::Stable, spare && has(B::Stable) == 0),
            (B::Barracks, castle && two && n>=43 && bar < 2),
            (B::SiegeWorkshop, castle && two && n >= 54 && has(B::SiegeWorkshop) == 0),
            (B::Barracks, castle && bar < (n / 18).min(14)),
            (Self::second_school(v), castle && n>=51 && has(B::University)+has(B::Monastery)+v.done(B::Castle)==0),
            (B::Stable, castle && has(B::Stable)==0 && (n>=88 && v.age==Age::Imperial
                || n>=72 && Self::lacks(v,Tech::Champion) && s.gold>340
                || n>=64 && (v.age==Age::Imperial || ageing==Some(Tech::ImperialAge)) && Self::heavy_stable(v))),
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
        if v.age==Age::Castle && n>=59 && v.done(B::Barracks)>=3 {
            plans.push((B::SiegeWorkshop,1,3));
            if v.total(B::Monastery)+v.done(B::Castle)==0 {
                plans.push((Self::second_school(v),1,3));
            }
        }
        // The King's keep comes out of stone that would lie about.
        if n >= 145 && s.stone >= 855 {
            plans.push((B::Castle, if n < 150 { 1 } else { v.towns.len() / 3 + 1 }, 8));
        }
        if (!resting || rich) && (n>=95 || rich) {
            plans.push((B::Barracks, schools, 3));
        }
        if n >= 125 {
            plans.push((B::SiegeWorkshop, 1 + n / 80 + (s.wood / 2500).min(6) as usize, 3));
        }
        if n >= 96 && s.wood > 290 {
            plans.push((B::Monastery,1,3));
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
            (Tech::HandCart, if v.towns.len()>=3 && v.count>=40 {total*0.08} else {0.}),
            (Tech::GoldShaftMining, if v.count>=112 {r[2]*0.15} else {0.}),
            (Tech::StoneMining, if v.count>=125 {r[3]*0.20} else {0.}),
            (Tech::Guilds, if self.frontier.imports && r[2]>140. {145.}
                else if v.count>=125 {105.} else {0.}),
            (Tech::TwoManSaw, r[1] * 0.1),
            (Tech::CropRotation, farms * 2.45),
        ];
        let mut best: Option<(f64, Tech, EntityId)> = None;
        for (tech, gain) in list {
            let Some(place) = self.desk(v, tech, 2) else { continue };
            let c = v.tech_cost(tech);
            // Skip a luxury before ranking, so it cannot hide a cheaper
            // way to make the harvest last longer.
            if self.work.barren && o.bank.wood<c.wood+150 && c.wood!=0 &&
                (!matches!(tech,Tech::GoldMining|Tech::HorseCollar|Tech::HeavyPlow|Tech::CropRotation|Tech::Guilds)
                || v.done(B::Farm)<12 && !matches!(tech,Tech::GoldMining|Tech::HorseCollar)) {
                continue;
            }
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
        } else if hold && worth > 1.25 && (!self.work.barren ||
            f64::from(cost.wood) <= f64::from(o.bank.wood)+r[1]*0.55) {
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
        if let Some(tech)=self.regiment_tech(v) {
            own.push((tech,0,0,true));
        }
        if self.town.cavalry && v.done(B::Stable)>0 {
            own.extend([
                (Tech::Bloodlines, 45, 7, true),
                (Tech::ScaleBardingArmor, 45, 9, true),
                (Tech::ChainBardingArmor, 64, 15, true),
                (Tech::Cavalier, 70, 16, true),
                (Tech::PlateBardingArmor, 83, 24, true),
                (Tech::Husbandry, 80, 20, false),
                (Tech::LightCavalry, 80, 16, false),
                (Tech::Paladin, 120, 55, true),
            ]);
        }
        // Fletching improves all the arrows of a manned Town Center.
        if v.age==Age::Imperial || v.studying(Tech::ImperialAge) {
            own.extend([
                (Tech::Fletching, 50, 14, true),
                (Tech::BodkinArrow, 72, 26, true),
                (Tech::Bracer, 115, 55, false),
                (Tech::Conscription, 90, 40, false),
            ]);
        }
        // A civilisation may upgrade a standard line to a native unit,
        // or have its own barracks line from the start. Use the actual
        // line and the units unlocked by research in this tree.
        if let Some(c) = v.w.civilisation().filter(|_|Self::lacks(v,Tech::Champion)) {
            for row in c.technologies() {
                if row.building!=B::Barracks && !(self.town.cavalry && row.building==B::Stable)
                    || row.upgrades.is_empty()
                    || STEEL.iter().any(|r|r.0==row.tech) || own.iter().any(|r|r.0==row.tech) {continue;}
                let worth=row.unlocks.iter().filter_map(|&k|c.unit_profile(k)).any(|p| {
                    p.armed && (p.line==U::Militia || p.line==U::Knight
                        || row.building==B::Barracks && p.line!=U::Spearman &&
                        (p.strength>=850 || Self::lacks(v,Tech::LongSwordsman)))
                });
                if worth {
                    let army=if row.building==B::Stable {62}
                        else if row.age==Age::Imperial {20} else {5};
                    own.push((row.tech,0,army,true));
                }
            }
        }
        if !self.town.cavalry && self.town.host[2] >= 8 {
            own.extend([
                (Tech::Cavalier, 70, 38, false),
                (Tech::Paladin, 120, 80, false),
                (Tech::ScaleBardingArmor, 80, 47, false),
                (Tech::ChainBardingArmor, 100, 85, false),
                (Tech::Husbandry, 100, 100, false),
                (Tech::PlateBardingArmor, 120, 110, false),
            ]);
        }
        let rush=matches!(v.age,Age::Imperial) && !self.town.cavalry && self.town.host[0]>=14;
        let primary=STEEL.into_iter().take(6).filter(|_|rush);
        let first = pikes.into_iter().filter(|_| riders).chain(primary).chain(own);
        for (tech, people, army, hold) in first.chain(STEEL.into_iter().skip(if rush {6} else {0})) {
            if self.town.cavalry && (self.town.host[2]>=2 || v.done(B::Stable)>0)
                && matches!(tech,Tech::ChainMailArmor | Tech::PlateMailArmor | Tech::Arson | Tech::TwoHandedSwordsman)
                && self.town.host[0]<16 {continue;}
            if v.count < people || men < army || self.arsenal.booked==Some(tech) {
                continue;
            }
            if !hold && v.count<85 && v.age>=Age::Castle && self.war.danger()<4.0
                && men<26 && !matches!(tech,Tech::Squires|Tech::Pikeman) {continue;}
            if !hold && v.age==Age::Castle && v.count>=52 && !v.studying(Tech::ImperialAge)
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
                && held < if v.count<92 {1}else{2}
                && u64::from(c.food) <= u64::from(s.food) + r[0]
                && u64::from(c.gold) <= u64::from(s.gold) + r[2] *
                    if rush && matches!(tech,Tech::TwoHandedSwordsman | Tech::Champion) {2} else {1}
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
            host[slot] += usize::from(!matches!(kind,U::Villager|U::Steward|U::Monk|U::FishingShip|U::Petard|U::TradeCart));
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

    /// One workshop alternates siege and ranged support. Scorpions can
    /// fire through multiple ranks without damaging our own infantry.
    fn arm_workshops(&mut self, v:&View<'_>,o:&mut Out<'_>) {
        if v.done(B::SiegeWorkshop)==0 { return; }
        let ram=Self::ram(v);
        self.war.ramless=ram.is_none();
        let gun=v.options(B::SiegeWorkshop).into_iter().find(|k|matches!(k,U::Scorpion|U::HeavyScorpion));
        let n=v.men.len();
        let mut guns=v.men.iter().filter(|u|matches!(u.kind(),U::Scorpion|U::HeavyScorpion)).count()
            + v.b.iter().flat_map(|b|b.state.queued_units()).filter(|k|matches!(k,U::Scorpion|U::HeavyScorpion)).count();
        let wealthy=o.bank.gold>470 && o.bank.wood>480;
        let unsupported=Self::lacks(v,Tech::Champion) && !self.town.cavalry;
        let need_guns=(n/if wealthy || unsupported {7} else {10}).min(65);
        let thin=self.frontier.imports || v.eco.state.recent_deliveries[1]<155;
        let need_rams=(n/52+2).min(24);
        if guns>=7 && wealthy && o.bank.food>=1100 && o.bank.wood>=900
            && let Some(building)=self.desk(v,Tech::HeavyScorpion,1)
            && o.pay(v.tech_cost(Tech::HeavyScorpion)) {
            self.send(o,Order::Research{building,tech:Tech::HeavyScorpion},"bolts",TECH,Tech::HeavyScorpion as u64);
            return;
        }
        let front=self.war.front().unwrap_or(v.home);
        let mut shops:Vec<_>=v.b.iter().filter(|b| b.kind()==B::SiegeWorkshop && b.idle()).collect();
        shops.sort_by_key(|b|(distance_squared(b.center(),front), b.id()));
        let mut rams=self.town.host[3];
        for shop in shops {
            let line=unsupported || self.war.danger()>=8.0 || guns<3 && n>=28;
            let shoot=gun.is_some() && guns<need_guns && (guns<=rams || rams>=2 || ram.is_none())
                && o.bank.wood>=if thin {215} else if line {105} else {155}
                && o.bank.gold>=if line {91} else {135};
            let kind=if shoot {gun} else if rams<need_rams && n>=25 {ram} else {None};
            let Some(kind)=kind else {break;};
            let price=v.unit_cost(kind);
            if !o.pay(price) {
                if rams<2 && n>=32 && !shoot {o.save(price);}
                break;
            }
            if shoot {guns+=1;} else {rams+=1;}
            self.send(o,Order::Train{building:shop.id(),kind},"workshop",NONE,0);
        }
        self.town.host[3]=rams;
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
        // Compare available infantry by strength for the resources we
        // actually have. A native elite line can beat our regular sword.
        let mut infantry:Vec<_>=foot.iter().copied().filter(|&k|{
            let p=profile(k);
            p.armed && !p.siege && !p.naval && p.line!=U::Spearman
        }).collect();
        infantry.sort_by_cached_key(|&k|{
            let c=v.unit_cost(k);
            let metal=if o.bank.gold<210 || v.count<95 {2} else {1};
            let timber=if o.bank.wood<100 {3} else {1};
            let price=c.food+metal*c.gold+timber*c.wood+35;
            let p=profile(k);
            let mut quality=p.strength;
            // Keep training into the best promotion on the horizon.
            if Some(p.line)==self.arsenal.primary {
                quality=quality*5/4;
                if p.line==U::Militia && !Self::lacks(v,Tech::LongSwordsman) {
                    quality=quality.max(650);
                }
            }
            (std::cmp::Reverse(quality*1000/u64::from(price)),k)
        });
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
            .filter(|b| b.complete() && matches!(b.kind(), B::Barracks | B::Stable))
            .collect();
        // Schools next to the war are filled first.
        let mounted = v.options(B::Stable).into_iter()
            .find(|&k|profile(k).line==U::Knight);
        let cavalry = mounted.is_some() && Self::lacks(v,Tech::Champion);
        let heavy=self.town.cavalry && mounted.is_some();
        let plenty = o.bank.gold>=if heavy {70} else if cavalry {125} else if v.age==Age::Imperial {235} else {540};
        let few = if heavy {horses*5<men*3+10} else {horses*if cavalry {3} else {5}<men+8};
        let prefer_horse = (o.bank.gold<40 || plenty && mounted.is_some()) && few && spears>=pikes;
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
                let least = if heavy && o.bank.gold<75 {80} else if o.bank.gold < 90 { 110 } else { 550 };
                if plenty && (heavy && horses*5<men*4+15 || o.bank.gold>=115 && horses*if cavalry {2} else {4}<men+12) {
                    has(mounted,o)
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
                    let scarce = v.eco.state.recent_deliveries[2] < 55;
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
