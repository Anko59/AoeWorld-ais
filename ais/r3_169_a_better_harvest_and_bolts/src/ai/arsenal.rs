//! Separate budgets for covering fire, opening towns, and replacing the front rank.
use super::{Ai,Ask,Turn,bolts::bolt};
use aoe_sdk::{Age,Building,BuildingKind as B,Economy,Order,UnitKind as U,rules,distance_squared};

fn options(turn:&Turn<'_>,eco:&Economy,b:B)->Vec<U>{
    match turn.world.civilisation() {
        Some(c)=>c.training_options(b,eco.age(),&turn.research),
        None=>rules::training_options(b,eco.age(),&turn.research),
    }
}
impl Ai {
    pub(super) fn engines(&mut self,turn:&mut Turn<'_>,eco:&Economy,sites:&[Building],army:usize,alarm:bool){
        let mut shops:Vec<_>=sites.iter().filter(|b|b.complete() && b.kind()==B::SiegeWorkshop && b.idle()).collect();
        if shops.is_empty(){return}
        let siege=options(turn,eco,B::SiegeWorkshop);
        let bow=siege.iter().copied().find(|k|bolt(*k));
        let ram=siege.iter().copied().find(|k|rules::unit_profile(*k).line==U::BatteringRam);
        self.war.ramless=ram.is_none();
        let (mut bolts,mut rams)=(0,0);
        for k in self.men.iter().copied().chain(sites.iter().flat_map(|b|b.state.queued_units())){
            bolts+=usize::from(bolt(k));
            rams+=usize::from(matches!(k,U::BatteringRam|U::CappedRam|U::SiegeRam));
        }
        let (riders,archers,foot)=self.foes_seen();
        let mass=foot+archers;
        let need_bow=if bow.is_none(){0} else if riders>mass+4 {1+army/14}
            else if mass>15 {2+army/5} else {1+army/7};
        let need_ram=if ram.is_none() || army<18 || alarm {0} else {(army/32+2).min(18)};
        // Leave ore to replace the screen.
        let screen = self.men.iter().filter(|k|rules::unit_profile(**k).line==U::Militia).count();
        let reserve = if bolts>=2 && screen*2<army && mass>=riders {
            (army/3).clamp(2,8) as u32 * 20
        } else {0};
        let front=self.war.spearhead(20);
        shops.sort_by_key(|b| (front.map_or(0,|p|distance_squared(b.center(),p)),b.id()));
        for b in shops {
            let opening= rams<need_ram && (bolts>=need_bow || (bolts>=2 && rams<2) || rams*need_bow < bolts*need_ram);
            let kind=if opening {ram} else if bolts<need_bow {bow} else {None};
            let Some(kind)=kind else {break};
            let price=turn.unit_cost(kind);
            if price.gold+reserve>turn.bank.gold && !opening {break}
            if turn.pay(price) {
                if opening {rams+=1;} else {bolts+=1;}
                self.send(turn,Order::Train{building:b.id(),kind},Ask::Other("engines"));
            } else {
                // Don't starve the farms waiting for exhausted gold.
                if (rams<2 || bolts*12<army) && eco.state.recent_deliveries[2]>=55 && self.purse==0 && !self.starving {
                    turn.save(price);
                }
                break
            }
        }
    }

    pub(super) fn train(&mut self, turn:&mut Turn<'_>, eco:&Economy, sites:&[Building], army:usize,n:usize, raided:bool){
        let young=eco.age()<Age::Castle;
        if eco.state.food_upkeep_shortage || (eco.age()==Age::Dark && (!raided || army>=4)){return}
        let foot=options(turn,eco,B::Barracks);
        let spear=foot.iter().copied().find(|k|rules::unit_profile(*k).line==U::Spearman);
        let sword=foot.iter().copied().find(|k|rules::unit_profile(*k).line==U::Militia)
            .or_else(||foot.iter().copied().find(|k|Some(*k)!=spear && rules::unit_profile(*k).armed));
        let horse=options(turn,eco,B::Stable).into_iter().find(|k|{
            let p=turn.unit_cost(*k);
            *k!=U::Scout && p.food>0 && p.wood+p.gold==0 && rules::unit_counter_bonus(U::Spearman,*k)>5
        });
        let (riders,archers,blades)=self.foes_seen();
        let mut pikes=0;
        let mut light=0;
        for k in self.men.iter().copied().chain(sites.iter().flat_map(|b|b.state.queued_units())) {
            pikes+=usize::from(matches!(k,U::Spearman|U::Pikeman|U::Halberdier));
            light+=usize::from(Some(k)==horse && horse.is_some());
        }
        let mounted = (army+10)*riders*2/(riders+archers+blades+8);
        let want_pike=(riders*6/5+usize::from(riders>0)*3)
            .min(mounted+2).min(army*3/5+4);
        let want_horse=if archers>blades/2 { (archers+4).min(army/3+5) }else{army/15};
        let need_horse=light<want_horse && pikes>=want_pike;
        let mut makers:Vec<_>=sites.iter().filter(|b| b.complete() && (b.kind()==B::Barracks || (b.kind()==B::Stable && horse.is_some()))).collect();
        let front=self.war.spearhead(18);
        let deep=if turn.bank.food>1400 {3} else if turn.bank.food>500 {2} else {1};
        makers.sort_by_key(|b|(b.state.production_queue.len(),(b.kind()==B::Stable)!=need_horse,front.map_or(0,|t|distance_squared(t,b.center())),b.id()));
        let mut trained=0;
        for b in makers {
            if b.state.production_queue.len()>=deep || turn.sent>=42 || turn.bank.food<24 {break}
            if young && trained>=if raided {4}else{1}{break}
            let can=|k:&U|turn.has(turn.unit_cost(*k));
            let kind=if b.kind()==B::Stable {
                // Every surplus bushel is useful even after running out of gold.
                horse.filter(|_| light<want_horse || turn.bank.gold<40 || turn.bank.food>650).filter(can)
            } else if pikes<want_pike && spear.as_ref().is_some_and(can) {
                spear
            } else {
                sword.filter(can).or_else(||spear.filter(can).filter(|_| {
                    raided || (turn.bank.wood>210 && (pikes < army/5+3 || horse.is_none())) ||
                    (turn.bank.wood>580 && turn.bank.food>500) || army<n/5
                }))
            };
            if let Some(kind)=kind {
                turn.save(turn.unit_cost(kind));
                pikes+=usize::from(Some(kind)==spear);
                light+=usize::from(Some(kind)==horse);
                trained+=1;
                self.send(turn,Order::Train{building:b.id(),kind},Ask::Other("recruit"));
            }
        }
    }
}
