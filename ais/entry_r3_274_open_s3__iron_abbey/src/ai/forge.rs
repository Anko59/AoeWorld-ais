//! Prepare a field army during the advance to Imperial. Iron and food
//! pay for blades, timber for the bolt engines behind them.
use super::{Ai, View, Out, NONE, TECH, battery::bolt};
use aoe_sdk::{Age, BuildingKind as B, UnitKind as U, Order, Tech, distance_squared, rules};
use std::collections::BTreeSet;

impl Ai {
    // Money paid for one rank improves even units already deployed.
    // Where a whole line is absent, use the civilisation's replacement.
    pub(super) fn military_studies(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        use Tech::*;
        let n=v.men.len();
        let [foot,spears,mounted,_]=self.town.host;
        let horse=self.town.cavalry;
        let riders=self.war.riders();
        let pikes=spears>=8 && (riders>5 || spears*3>=n);
        let imp=v.age==Age::Imperial;
        let advancing=v.studying(ImperialAge);
        let upgrade=imp || advancing;
        let quiet=self.war.danger()<5.;
        let mut plan=Vec::<(Tech,bool)>::new();
        let mut core=BTreeSet::new();
        let mut blades=foot;
        let mut knights=mounted;
        if let Some(c)=v.w.civilisation() && let Some(roster)=self.town.roster.as_ref() {
            // Measure actual beneficiaries. Sharing a school does not mean
            // that a sword upgrade will affect a native infantry line.
            let mut rows=std::collections::BTreeMap::<U,usize>::new();
            for kind in v.men.iter().map(|u|u.kind())
                .chain(v.b.iter().flat_map(|b|b.state.queued_units())) {
                if let Some(p)=c.unit_profile(kind) {
                    *rows.entry(p.line).or_default()+=1;
                }
            }
            let count=|line|rows.get(&line).copied().unwrap_or_default();
            blades=count(U::Militia);
            knights=count(U::Knight);
            for &(line,rank) in &roster.ranks {
                if v.eco.has_researched(rank) || v.studying(rank) {continue;}
                let main=Some(line)==roster.foot || Some(line)==roster.horse && (horse || roster.mixed);
                let mass=count(line);
                let fee=v.tech_cost(rank);
                let cost=fee.food+fee.gold+fee.wood;
                let adequate=mass>=if cost>=1050 {14} else if cost>=620 {7} else {3};
                // Some lines start with an unlock, then a cheap intermediate
                // rank. Research those even if production hasn't begun yet.
                let starter=Some(line)==roster.foot && (cost==0 ||
                    v.castle() && cost<=210 && v.count>=33 && !v.studying(ImperialAge));
                if adequate || starter || main && cost<=410 && v.castle() && n>=3 {
                    core.insert(rank);
                    plan.push((rank,main || mass>=13));
                } else if mass>=5 && cost<900 && v.count>=95 {
                    plan.push((rank,false));
                }
            }
        }
        if pikes {plan.push((Pikeman,true));}
        if horse && mounted>=3 {
            if knights>=3 {plan.push((Cavalier,true));}
            plan.extend([(Bloodlines,true),(ScaleBardingArmor,true)]);
        }
        if blades>=2 || blades>=1 && n>=6 {
            plan.push((ManAtArms,true));
            if n>=5 {
                plan.push((LongSwordsman,true));
                if n>=10 && blades>=5 {
                    plan.extend([(TwoHandedSwordsman,true),(Champion,true)]);
                }
            }
        }
        if n>=9 {
            if !horse || foot+spears>mounted {plan.push((ScaleMailArmor,true));}
            plan.push((Forging,true));
        }
        if !upgrade && quiet && v.count>=50 && n<22 {
            // These first upgrades are enough to hold until the age is paid.
        } else if n>=15 {
            if horse {plan.push((ChainBardingArmor,true));}
            if foot+spears>=12 {
                plan.extend([(ChainMailArmor,true),(PlateMailArmor,true)]);
            }
            plan.extend([(IronCasting,true),(BlastFurnace,true)]);
            if pikes {plan.push((Halberdier,riders>=10));}
            if mounted>=7 {
                plan.extend([(ChainBardingArmor,horse),(PlateBardingArmor,horse),
                    (Husbandry,false)]);
                if knights>=5 {plan.push((Cavalier,horse || knights>=14));}
            }
        }
        if upgrade || n>=23 || !quiet {
            if n>=12 {plan.push((Fletching,false));}
            if foot>=15 {plan.extend([(Squires,false),(Arson,false)]);}
            if n>=23 {plan.extend([(BodkinArrow,false),(Masonry,false)]);}
            if n>=31 {
                plan.extend([(Conscription,false),(Bracer,false),(GuardTower,false),
                    (Ballistics,false),(CappedRam,false),(Gambesons,false)]);
            }
            if mounted>=5 || v.count>=85 && (riders>3 || v.eco.stockpile().gold<90 || v.count>=105) {
                plan.extend([(LightCavalry,false),(Bloodlines,false),(ScaleBardingArmor,false)]);
            }
            if mounted>=20 {
                if knights>=14 {plan.push((Paladin,knights>=28 && v.count>125));}
                plan.push((Hussar,false));
            }
            if n>=42 {
                plan.extend([(SiegeEngineers,false),(MurderHoles,false),(Pikeman,false),
                    (Halberdier,false),(Architecture,false),(Hoardings,false),(SiegeRam,false)]);
            }
        }
        if v.count>=105 && (self.land.treeless || n>=60) {plan.push((Guilds,false));}
        // The Spies price depends on the active opponents. Purchase
        // from genuine surplus only, and use the exact quote.
        let intel=&v.eco.state.spies;
        if imp && n>=90 && !intel.targets.is_empty() && intel.kings.is_empty()
            && o.bank.gold>=intel.gold.saturating_add(if n>235 {525} else {1150})
            && !v.studying(Spies) && self.due("spy reports",v.now,210)
            && let Some(place)=v.b.iter().find(|b|b.kind()==B::Castle && b.idle()) {
            o.bank.gold-=intel.gold;
            self.send(o,Order::Research{building:place.id(),tech:Spies},"locate",TECH,Spies as u64);
        }
        let mut cells=BTreeSet::new();
        let mut held=false;
        let r=v.eco.state.recent_deliveries;
        for (tech,save) in plan {
            let Some(building)=self.desk(v,tech,1) else {continue;};
            if cells.contains(&building) {continue;}
            let price=v.tech_cost(tech);
            if o.pay(price) {
                self.send(o,Order::Research{building,tech},"armoury",TECH,tech as u64);
                cells.insert(building);
            } else if save && !held && (n>=3 || core.contains(&tech) && quiet) {
                let strategic=core.contains(&tech) || matches!(tech,TwoHandedSwordsman|Champion|Cavalier|LongSwordsman);
                let eta=if strategic {2} else {1};
                let near=|want:u32,have:u32,flow:u64| u64::from(want.saturating_sub(have))<=flow*eta;
                if near(price.gold,o.bank.gold,r[2]) && near(price.food,o.bank.food,r[0])
                    && near(price.wood,o.bank.wood,r[1]) {
                    if self.town.armour_saving.is_none_or(|(t,_)|t!=tech) {
                        self.town.armour_saving=Some((tech,v.now));
                    }
                    o.save(price);
                    held=true;
                    cells.insert(building);
                } else if strategic && price.gold>o.bank.gold && r[2]>50 && quiet {
                    // Leave a portion of metal for workers, siege and monks.
                    o.bank.gold/=4;
                }
            }
        }
    }

    pub(super) fn workshops(&mut self,v:&View<'_>,o:&mut Out<'_>,dry:bool) {
        if v.done(B::SiegeWorkshop)==0 {return;}
        let options=v.options(B::SiegeWorkshop);
        let gun=options.iter().copied().find(|&k|bolt(k));
        let ram=options.iter().copied().find(|&k|{
            let p=v.w.civilisation().and_then(|c|c.unit_profile(k)).unwrap_or_else(||rules::unit_profile(k));
            p.line==U::BatteringRam || p.armed && p.range==1 && k!=U::Engineer
        });
        self.war.ramless=ram.is_none();
        let mut guns=v.men.iter().filter(|u|bolt(u.kind())).count();
        let bodies=v.men.len().saturating_sub(guns);
        let mut rams=v.men.iter().filter(|u|self.of(u.kind()).siege).count();
        for kind in v.b.iter().filter(|b|b.kind()==B::SiegeWorkshop)
            .flat_map(|b|b.state.queued_units()) {
            guns+=usize::from(bolt(kind));
            rams+=usize::from(Some(kind)==ram);
        }
        let gun_age=!Self::lacks(v,Tech::HeavyScorpion);
        let mature=v.age==Age::Imperial || v.studying(Tech::ImperialAge);
        let flow=v.eco.state.recent_deliveries;
        let want_rams=if bodies>=23 && mature {(2+bodies/64).min(20)} else {0};
        let want_guns=if dry { (bodies/9).min(5) }
            else if gun_age { (1+bodies/4).min(190) }
            else { (1+bodies/6).min(104) };
        let supplied=v.eco.free_population()>4 && !dry && v.done(B::Farm)>v.count/3;
        let mut reserved=None;
        if gun_age && guns>=6 && supplied && bodies>=25
            && let Some(building)=self.desk(v,Tech::HeavyScorpion,1) {
            let cost=v.tech_cost(Tech::HeavyScorpion);
            if o.pay(cost) {
                self.send(o,Order::Research{building,tech:Tech::HeavyScorpion},
                    "heavy bolts",TECH,Tech::HeavyScorpion as u64);
                reserved=Some(building);
            } else if flow[1]>360 && flow[0]>520 && (guns>=9 || bodies>=44)
                && self.town.ration==0 && !self.work.rush
                && u64::from(cost.wood.saturating_sub(o.bank.wood))*2<=flow[1]*3
                && u64::from(cost.food.saturating_sub(o.bank.food))*2<=flow[0]*3
                && self.war.danger()<bodies as f64*0.45
                && (v.eco.has_researched(Tech::TwoHandedSwordsman) || Self::lacks(v,Tech::TwoHandedSwordsman)) {
                // A few purchases still go through first when food is tight.
                o.save(cost);
                return;
            }
        }
        let front=self.war.front().unwrap_or(v.home);
        let mut shops:Vec<_>=v.b.iter().filter(|b|b.kind()==B::SiegeWorkshop && b.idle()
            && Some(b.id())!=reserved).collect();
        shops.sort_unstable_by_key(|b|(distance_squared(b.center(),front), b.id()));
        let mut room=v.eco.free_population();
        let threatened=self.war.danger()>7.;
        for shop in shops {
            if room==0 {break;}
            let need_ram=rams<want_rams && ram.is_some();
            let need_bolt=guns<want_guns && gun.is_some();
            let breach=need_ram && !threatened && (guns>=3 && rams<2 || !need_bolt || guns>=6*rams+4);
            let choice=if breach {ram} else if need_bolt {gun} else if need_ram {ram} else {None};
            let Some(kind)=choice else {break;};
            let price=v.unit_cost(kind);
            let buffer=if threatened {0} else if !supplied {85} else {25};
            if o.bank.wood<price.wood+buffer || o.bank.gold<price.gold+if guns<3 || threatened {0} else {28} {
                if supplied && rams<2 && bodies>=30 && !threatened && flow[2]>145 {
                    o.bank.wood=o.bank.wood.saturating_sub(price.wood);
                    o.bank.gold=o.bank.gold.saturating_sub(price.gold);
                }
                break;
            }
            if !o.pay(price) {break;}
            if bolt(kind) {guns+=1;} else {rams+=1;}
            self.send(o,Order::Train{building:shop.id(),kind},"battery recruit",NONE,0);
            room-=1;
        }
    }
}
