//! Evaluate a six-minute production budget. Replan on real deliveries,
//! queues and the number of people actually working each resource.
use super::{Ai, Turn, near};
use aoe_sdk::{Building, BuildingKind as B, Economy, ResourceKind as R, Tech, Unit, UnitKind as U, rules};

#[derive(Clone,Copy,Debug)]
pub struct Budget {
    pub wood: usize,
    pub gold: usize,
    pub muster: usize,
    pub town: bool,
    pub barracks: usize,
}

struct Model {
    n: f64,
    men: f64,
    danger: f64,
    towns: f64,
    yards: f64,
    farms: f64,
    cap: f64,
    hands: [f64;3],
    yield_per: [f64;3],
    stock: [f64;3],
    imperial: [f64;2],
    demand: [f64;3],
    timber: [f64;4],
    hire: f64,
    gold_slots: f64,
    train: f64,
    villager: f64,
    sea: f64,
}
impl Model {
    fn project(&self, b: Budget) -> f64 {
        let [mut food,mut wood,mut gold] = self.stock;
        let (mut n,mut men,mut farms) = (self.n,self.men,self.farms);
        let (mut towns,mut yards,mut cap) = (self.towns,self.yards,self.cap);
        let [tc, barracks, farm, house] = self.timber;
        let [f,w,g] = self.demand;
        let [tax,ore] = self.imperial;
        let mut hands = self.hands;
        let mut score = 0.;
        let mut advance = if tax==0. {Some(-10)} else {None};
        let mut new_town = false;
        // Half-minute buckets. New hands do not reach full productivity immediately.
        for step in 0..12 {
            let logs = n*b.wood as f64/100.;
            let mine = (n*b.gold as f64/100.).min(self.gold_slots);
            let eat = (n-logs-mine).max(0.);
            let limits = [eat.min(farms + self.sea),logs,mine];
            for i in 0..3 {
                hands[i] += (limits[i]-hands[i])*0.55;
            }
            food += (hands[0]*self.yield_per[0] - men)*0.5;
            wood += (hands[1]*self.yield_per[1] - farms*2.8)*0.5;
            gold += hands[2]*self.yield_per[2]*0.5;
            if food < 0. { score -= 2.; food=0.; }
            if cap < n+men+5. {
                let add = (wood.max(0.)/house).floor().min(3.+n/30.);
                cap+=add*5.;
                wood-=add*house;
            }
            if advance.is_none() && food >= tax && gold >= ore {
                food-=tax;
                gold-=ore;
                advance=Some(step);
            }
            if b.town && !new_town && wood >= tc {
                wood-=tc;
                towns+=1.;
                new_town=true;
                cap+=5.;
            }
            if yards < b.barracks as f64 && wood >= barracks && n > yards*9. {
                wood-=barracks;
                yards+=1.;
            }
            let sow = (wood.max(0.)/farm).floor().min((eat-farms).max(0.));
            farms+=sow;
            wood-=sow*farm;
            let spare_food = (food - if advance.is_none() {tax} else {0.}).max(0.);
            let spare_gold = (gold - if advance.is_none() {ore} else {0.}).max(0.);
            let first = if men < self.n*b.muster as f64/100. {yards*self.train*f} else {0.};
            let add = ((spare_food-first).max(0.)/self.villager)
                .min(towns*self.hire).min((cap-n-men).max(0.)).min((460.-n).max(0.));
            food-=add*self.villager;
            n+=add;
            let troops = ((spare_food-add*self.villager).max(0.)/f)
                .min(spare_gold/g).min(wood.max(0.)/w)
                .min(yards*self.train).min((cap-n-men).max(0.));
            food-=troops*f;
            wood-=troops*w;
            gold-=troops*g;
            men+=troops;
            let power = men * if advance.is_some_and(|t| t>=0 && step>=t+5) {1.24} else {1.};
            let risk = (self.danger + step as f64*self.n*0.018 - power).max(0.);
            score += power*0.04 - risk*0.48;
        }
        let flow = (hands[0]*self.yield_per[0]/f).min(hands[2]*self.yield_per[2]/g)
            .min(yards*self.train*2.);
        let tech = if tax>0. && advance.is_some() {men*0.21+12.} else {0.};
        score + men + (n-self.n)*1.45 + flow*1.35 + tech - (wood.min(0.)/40.).abs()
    }
}

impl Ai {
    pub fn forecast(&mut self, turn: &Turn<'_>, eco: &Economy, villagers: &[Unit],
                    buildings: &[Building], soldiers: usize, expand: bool, imperial: bool) {
        if self.budget.is_some() && !self.due("forecast",turn.now,10*turn.hz) {return}
        let n = villagers.len() as f64;
        let jobs = |k| villagers.iter().filter(|v| v.state.gathering == Some(k)).count() as f64;
        let mut hands = [jobs(R::Food),jobs(R::Wood),jobs(R::Gold)];
        let r = eco.state.recent_deliveries;
        let count = |k| buildings.iter().filter(|b| b.kind()==k).count() as f64;
        let farms = count(B::Farm);
        hands[0] = hands[0].max((farms*0.83).min(n-hands[1]-hands[2]));
        let rate = [0,1,2].map(|i| ((r[i] as f64+100.)/(hands[i]+6.)).clamp(10.,23.));
        let c = turn.tech_cost(Tech::ImperialAge);
        let tc = turn.building_cost(B::TownCenter);
        let s = eco.stockpile();
        let war = self.ledger.seen.values().filter(|e| turn.now < e.at+90*turn.hz
            && self.home.is_some_and(|h| near(e.tile,h,65))).map(|e|e.worth).sum::<f64>();
        let danger = (n*0.27).max(war*1.15).max(self.foe_strength(None).min(n)*0.5);
        // Model the ongoing counter mix, with some wood for siege engines.
        let mut demand = [0.,4.,0.];
        let mut weight = 0.;
        for (&line,&share) in &self.ledger.want {
            let p = turn.unit_cost(line);
            for (i,cost) in [p.food,p.wood,p.gold].iter().enumerate() {
                demand[i] += *cost as f64*share;
            }
            weight+=share;
        }
        if weight<0.7 {demand=[55.,6.,20.];}
        let model = Model {
            n, men:soldiers as f64, danger, towns:count(B::TownCenter),
            yards:count(B::Barracks)+0.4*(count(B::ArcheryRange)+count(B::Stable)),
            farms, cap:eco.population_cap() as f64, hands, yield_per:rate,
            stock:[s.food as f64,s.wood as f64,s.gold as f64],
            imperial:if imperial {[c.food as f64,c.gold as f64]} else {[0.,0.]},
            demand:demand.map(|v| v.max(2.)),
            timber:[tc.wood,turn.building_cost(B::Barracks).wood,turn.building_cost(B::Farm).wood,
                turn.building_cost(B::House).wood].map(|x|x.max(1) as f64),
            hire:30./rules::unit_train_seconds(U::Villager).max(12) as f64,
            gold_slots:self.gold_room.max(6) as f64,
            train:30./rules::unit_train_seconds(U::Militia).max(12) as f64,
            villager:turn.unit_cost(U::Villager).food.max(1) as f64,
            sea:turn.world.my_units(Some(U::FishingShip)).len() as f64*0.7+2.,
        };
        let mut best = f64::NEG_INFINITY;
        for wood in [22,30,38,46] {
            for gold in [10,16,22,29] {
                if wood+gold > 63 {continue}
                for muster in [24,42,66] {
                    for town in [false,true] {
                        if town && !expand {continue}
                        for divisor in [13,8] {
                            let barracks = ((villagers.len()+12)/divisor).clamp(3,30);
                            let b = Budget{wood,gold,muster,town,barracks};
                            let score = model.project(b);
                            if score>best {best=score;self.budget=Some(b);}
                        }
                    }
                }
            }
        }
    }
}
