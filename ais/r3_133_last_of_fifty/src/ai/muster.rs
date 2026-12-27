//! Allocate each resource independently. When ore dries up the stable keeps
//! working, while the spare wood pays for carts, workshops and ranged support.
use super::{Ai,Ask,Turn,table};
use aoe_sdk::{Age,Building,BuildingKind as B,Economy,EntityId,Order,Tech,UnitKind as U,rules,distance_squared};
use std::collections::BTreeMap;

fn options(t:&Turn<'_>, age:Age, k:B)->Vec<U> {
    match t.world.civilisation() {
        Some(c)=>c.training_options(k,age,&t.research),
        None=>rules::training_options(k,age,&t.research),
    }
}
fn line(kinds:&[U], want:U)->Option<U> {
    kinds.iter().copied().find(|k| rules::unit_profile(*k).line==want)
}
impl Ai {
    pub(super) fn siege(&mut self,t:&mut Turn<'_>,e:&Economy,b:&[Building],n:usize) {
        let quota = (2+n/24).min(18);
        let queued = b.iter().filter(|v| v.kind()==B::SiegeWorkshop)
            .map(|v| v.state.production_queue.len()).sum::<usize>();
        if self.rams+queued>=quota {return}
        let Some(shop)=b.iter().filter(|v| v.kind()==B::SiegeWorkshop && v.complete() && v.idle())
            .min_by_key(|v| self.war.goal.map_or(0, |p| distance_squared(v.center(),p))) else {return};
        let kinds = options(t,e.age(),B::SiegeWorkshop);
        if let Some(kind)=line(&kinds,U::BatteringRam).or_else(|| kinds.first().copied()) {
            let price=t.unit_cost(kind);
            if t.pay(price) {
                self.send(t,Order::Train{building:shop.id(),kind},Ask::Other("ram"));
            } else if self.rams+queued < 2 && e.state.recent_deliveries[1]>90 {
                t.save(price);
            }
        }
    }

    pub(super) fn train(&mut self,t:&mut Turn<'_>,e:&Economy,b:&[Building],n:usize,v:usize,urgent:bool) {
        let age=e.age();
        if age==Age::Dark || e.free_population()==0 {return}
        let mature=age>=Age::Castle;
        if !mature && n>=if urgent {10} else {3} {return}
        let st=options(t,age,B::Stable);
        let range=options(t,age,B::ArcheryRange);
        let heavy=line(&st,U::Knight);
        let camel=line(&st,U::CamelRider);
        let light=line(&st,U::Scout).or_else(||st.iter().copied().find(|k| t.unit_cost(*k).gold==0));
        let cavalry=if self.book.horses && camel.is_some() {camel} else {heavy.or(camel)};
        let premium=cavalry.or_else(||st.iter().copied().find(|k| *k!=U::Scout && t.unit_cost(*k).gold>0));
        let arrows=line(&range,U::CavalryArcher).or_else(||line(&range,U::Archer));
        let skirm=line(&range,U::Skirmisher);
        let foot=options(t,age,B::Barracks);
        let spear=line(&foot,U::Spearman);
        let screen = spear.or_else(|| foot.first().copied());
        let target = self.war.goal.or(self.home);
        let mut yards:Vec<_>=b.iter().filter(|x| x.complete() &&
            matches!(x.kind(),B::Stable|B::Barracks|B::ArcheryRange|B::Market)
            && (x.idle() || t.bank.food>900 && x.state.production_queue.len()==1)).collect();
        let want_bows=self.archers*100 < (n+1)*if self.book.pikes || premium.is_none() {48} else {24};
        let trade = mature && !urgent && v>=92 && n>=40 && t.bank.wood>=240
            && b.iter().filter(|x| x.kind()==B::Market && x.complete()).count()>=2
            && t.world.my_units(Some(U::TradeCart)).len() < (v/6).min(68);
        let priority=|k| match k {
            B::Market if trade=>0,
            B::ArcheryRange if want_bows && n>=9=>1,
            B::Stable=>2,
            B::ArcheryRange=>3,
            _=>4
        };
        yards.sort_by_key(|x| (x.state.production_queue.len(),priority(x.kind()),
            target.map_or(0,|p| distance_squared(p,x.center())),x.id()));
        let mut batches:BTreeMap<U,Vec<EntityId>>=BTreeMap::new();
        let mut slots=e.free_population().min(55);
        let mut extra=0;
        let mut ranged=0;
        for yard in yards {
            if slots==0 {break}
            let kind=match yard.kind() {
                B::Market if trade && t.bank.wood>=200 && t.bank.gold>=50
                    && b.iter().any(|x| x.kind()==B::Market && x.complete() &&
                        !super::near(yard.center(),x.center(),55)) => Some(U::TradeCart),
                B::Stable if mature => premium.filter(|k| t.has(t.unit_cost(*k))).or(light),
                B::Stable if urgent => light,
                B::ArcheryRange if mature && (want_bows && ranged<=n/8 || t.bank.food<90 || t.bank.gold>450 || st.is_empty()) =>
                    arrows.filter(|k| t.has(t.unit_cost(*k))).or_else(|| {
                        if t.bank.wood>300 && self.archers*3<n {skirm} else {None}
                    }),
                B::Barracks if urgent && (!mature || n<8) => screen,
                B::Barracks if mature && (self.book.horses || st.is_empty() || t.bank.food>450 && t.bank.wood>350) => spear,
                _=>None,
            };
            let Some(k)=kind else {continue};
            if !t.pay(t.unit_cost(k)) {continue}
            batches.entry(k).or_default().push(yard.id());
            slots-=1;
            extra+=1;
            ranged+=usize::from(yard.kind()==B::ArcheryRange);
            if !mature && extra>=2 {break}
        }
        for (kind,sites) in batches {
            for group in sites.chunks(5) {
                self.send(t,Order::TrainBatch {buildings:group.to_vec(),kind},Ask::Other("muster"));
            }
        }
    }

    pub(super) fn study(&mut self,t:&mut Turn<'_>,e:&Economy,b:&[Building],v:usize,n:usize) {
        use Tech::*;
        let scouts=self.men.iter().filter(|k| matches!(k,U::Scout|U::LightCavalry|U::Hussar)).count();
        let bow=self.archers;
        let rich=v>110 && n>55;
        let list=[
            (Bloodlines,n>=6,true),(LightCavalry,scouts>=3,true),
            (Cavalier,true,true),(ScaleBardingArmor,n>=7,true),
            (Forging,n>=15,true),(ChainBardingArmor,n>=18,true),
            (Paladin,n>=35,true),(Hussar,scouts>=9,true),
            (PlateBardingArmor,true,true),(IronCasting,n>=15,true),(BlastFurnace,true,true),
            (Fletching,bow>=3 || n>=23,bow>=10),(BodkinArrow,bow>=6 || n>=38,bow>=15),
            (Husbandry,n>=12,false),(Crossbowman,bow>=6,false),(HeavyCamelRider,self.book.horses,false),
            (Bracer,bow>=8,bow>=20),(ThumbRing,bow>=14,false),(HeavyCavalryArcher,bow>=16,true),
            (ParthianTactics,bow>=16,false),(Arbalester,bow>=12,false),
            (PaddedArcherArmor,bow>=15,false),(LeatherArcherArmor,bow>=18,false),
            (RingArcherArmor,bow>=20,false),(EliteSkirmisher,bow>=18,false),
            (CappedRam,self.rams>=2,false),(SiegeRam,self.rams>=4,false),
            (Pikeman,self.book.horses || rich,false),(Halberdier,rich,false),
            (Caravan,rich,false),(Guilds,rich,false),(Conscription,rich,false),
            (Masonry,rich,false),(MurderHoles,rich,false),(SiegeEngineers,rich,false),
            (Chemistry,bow>=25,false),(Hoardings,rich,false),
        ];
        let mut reserved=false;
        let mut used=Vec::new();
        let flow=e.state.recent_deliveries;
        let queued:Vec<_>=b.iter().flat_map(|x| x.state.queued_technologies()).collect();
        for (tech,want,save) in list {
            if !want || e.has_researched(tech) || queued.contains(&tech) ||
                self.bad_techs.contains_key(&(tech as u8)) || self.lacks(t,tech) {continue}
            let Some(row)=table().iter().find(|r| r.tech==tech) else {continue};
            if row.age>e.age() || row.prerequisite.is_some_and(|p| !e.has_researched(p)) {continue}
            let Some(yard)=b.iter().filter(|x| x.complete() && x.kind()==row.building &&
                !used.contains(&x.id()) && x.state.production_queue.len()<2)
                .min_by_key(|x| x.state.production_queue.len()) else {continue};
            let cost=t.tech_cost(tech);
            if t.pay(cost) {
                self.send(t,Order::Research{building:yard.id(),tech},Ask::Study(tech));
                used.push(yard.id());
            } else if save && !reserved && self.war.alarm < n as f32 &&
                cost.food<=t.bank.food+flow[0] as u32 && cost.gold<=t.bank.gold+flow[2] as u32 {
                reserved=true;
                t.save(cost);
            }
        }
    }
}
