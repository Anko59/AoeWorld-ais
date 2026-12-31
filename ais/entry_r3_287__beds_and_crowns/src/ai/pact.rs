//! Contact permits a directed offer. Meet neighbours before the first
//! battles, then invest in safe trade routes that actually earn gold.
use super::{Ai,NONE,Out,SEAT,View,fort,gap,near,trains};
use aoe_sdk::{
    AllianceOffer, BuildingKind as B, DealAction, DiplomaticStance as Stance,
    Order, PlayerId, TileCoord, UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Pact {
    asked:BTreeSet<PlayerId>,
    declared:BTreeSet<PlayerId>,
    answered:BTreeSet<u32>,
    homes:BTreeMap<PlayerId,TileCoord>,
    lull:u64,
    /// The town of the friend we broke with, until a host has set out for it.
    pub front:Option<TileCoord>,
    pub friends:usize,
    pub cart_loss:u64,
    last_convoy:u64,
    route:Option<(TileCoord,u64)>,
    assigned:BTreeSet<aoe_sdk::EntityId>,
}

impl Ai {
    fn offer(&mut self, o:&mut Out<'_>, player:PlayerId) {
        self.pact.asked.insert(player);
        self.send(o,Order::Diplomacy{player,stance:Stance::Ally},"offer",SEAT,u64::from(player.0));
    }

    pub fn run_pact(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        let Some(view)=v.w.diplomacy() else {return;};
        let now=v.now;
        let mut victims=self.war.victims();
        let contacts=v.w.met_realms();
        // No peace with a crown that lies in the open, nor before we know where it is.
        victims.extend(self.regicide.prey());
        victims.extend(self.coup);
        if now < 1140 {
            victims.extend(contacts.iter().copied().filter(|p| self.regicide.doubtful(*p)));
        }
        let many=v.w.map_size().0>180 || contacts.len()>1;
        let mut peace=BTreeSet::new();
        let mut allies=Vec::new();
        let mut pending=BTreeSet::new();
        for seat in &view.seats {
            let other=seat.player;
            if Some(other)==v.w.me() {continue;}
            if seat.stance==Stance::Ally {allies.push(other);}
            if seat.stance==Stance::Ally || seat.truce_seconds>0 {
                peace.insert(other);
            } else if seat.stance==Stance::Neutral && o.sent<5 && self.pact.declared.insert(other) {
                self.send(o,Order::Diplomacy{player:other,stance:Stance::Enemy},"counter",NONE,0);
            } else if seat.offer!=AllianceOffer::None {
                pending.insert(other);
                if seat.offer==AllianceOffer::Received && many && o.sent<6
                    && !victims.contains(&other) && !self.banned(SEAT,u64::from(other.0))
                    && !self.pact.declared.contains(&other) {
                    self.ban(SEAT,u64::from(other.0),now+45);
                    self.offer(o,other);
                }
            }
        }
        // Never promise resources, land or permanent support. A free
        // truce can close a second front while an army is committed.
        for deal in &view.offers {
            if Some(deal.to)!=v.w.me() || o.sent>=8 || !self.pact.answered.insert(deal.id) {continue;}
            let ask=&deal.terms.want;
            let free=ask.domains.is_empty() && ask.provinces.is_empty() && ask.resources==[0;4];
            let safe=deal.terms.stance.is_none_or(|s|s==Stance::Ally)
                && deal.terms.truce_seconds<=1200;
            let helpful=deal.terms.give.resources!=[0;4] || !deal.terms.give.domains.is_empty()
                || many && (deal.terms.truce_seconds>0 || deal.terms.stance==Some(Stance::Ally));
            let action=if safe && free && helpful && !victims.contains(&deal.from) {
                DealAction::Accept{offer:deal.id}
            } else {DealAction::Refuse{offer:deal.id}};
            self.send(o,Order::Deal{player:deal.from,action},"deal",NONE,0);
        }
        if many && (now<2180 || self.war.danger()>7. || v.men.len()<52 || allies.len()<2) {
            for &player in contacts.iter().rev() {
                if o.sent>=6 {break;}
                if !self.pact.asked.contains(&player) && !peace.contains(&player)
                    && !self.pact.declared.contains(&player) && !pending.contains(&player)
                    && !self.conquered.contains(&player) && !victims.contains(&player) {
                    self.offer(o,player);
                }
            }
        }
        self.pact.friends=allies.len();
        if !peace.is_empty() {
            if self.due("treaty",now,6) {
                for (id,k) in &self.known {
                    if peace.contains(&k.owner) && trains(k.kind) {
                        self.pact.homes.entry(k.owner).or_insert(k.at());
                        if k.royal || k.kind==B::TownCenter && id.0<1024 {
                            self.pact.homes.insert(k.owner,k.at());
                        }
                    }
                }
                for market in &view.markets {
                    self.pact.homes.entry(market.player).or_insert(market.tile);
                }
                self.known.retain(|_,k|!peace.contains(&k.owner));
            }
            for p in &peace {
                self.crowns.remove(p);
                if victims.contains(p) {self.war.forgive(*p);}
            }
        }
        if self.known.values().any(|k|trains(k.kind)) || self.war.danger()>2. {
            self.pact.lull=now;
        }
        // Only reopen a border if no hostile economy has been seen for
        // several minutes and a field army is ready to act.
        // An army that found nobody to fight by minute 39 opens one earlier, on a neighbour whose town it knows.
        let old=now>2860 && now>self.pact.lull+185 && v.men.len()>=110;
        let early=now>2280 && now>self.pact.lull+75 && v.men.len()>=52 && v.men.len()*5>=v.count;
        if (old || early)
            && let Some(&player)=allies.iter()
                .filter(|p|view.truce_seconds(**p)==0 && !self.pact.declared.contains(p)
                    && !self.conquered.contains(p))
                .filter(|p|old || self.pact.homes.get(p).is_some_and(|q|near(*q,v.hold(*q),150)))
                .min_by_key(|p|self.pact.homes.get(p).map_or(i64::MAX,|q|distance_squared(*q,v.hold(*q)))) {
            self.pact.front=self.pact.homes.get(&player).copied();
            eprintln!("{now}s new front against {player:?} at {:?} with {} men",self.pact.front,v.men.len());
            self.pact.declared.insert(player);
            // The host needs two minutes to get there; no second front before.
            self.pact.lull=now+if old {0} else {100};
            self.send(o,Order::Diplomacy{player,stance:Stance::Enemy},"new front",NONE,0);
        }
    }

    pub fn merchants(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.count<60 || !v.castle() || v.done(B::Market)==0 ||
            !self.due("trade route",v.now,14) || v.eco.free_population()<4 {return;}
        let Some(dip)=v.w.diplomacy() else {return;};
        if !dip.markets.iter().any(|m|m.kind==B::Market) {return;}
        let now=v.now;
        let home=v.b.iter().filter(|b|b.complete() && b.kind()==B::Market)
            .min_by_key(|b|distance_squared(b.center(),v.home));
        let Some(market)=home else {return;};
        let from=market.center();
        if self.pact.route.is_none_or(|(_,t)|t<=now) {
            let mut options=Vec::new();
            for dest in dip.markets.iter().filter(|m|m.kind==B::Market && dip.stance(m.player)==Stance::Ally) {
                let to=dest.tile;
                let d=gap(from,to) as i32;
                if !(46..=260).contains(&d) {continue;}
                let mut risk=0;
                for i in 1..16 {
                    let p=TileCoord::new(from.x+(to.x-from.x)*i/16,from.y+(to.y-from.y)*i/16);
                    if self.known.values().any(|k|fort(k.kind) && near(k.at(),p,12))
                        || self.losses.iter().any(|(_,t)|near(*t,p,12)) {risk+=200;}
                    if v.w.known_water(p) {risk+=14;}
                    if !near(p,v.hold(p),32) {risk+=3;}
                }
                if risk<120 {options.push((d.min(168)-risk,to));}
            }
            self.pact.route=options.into_iter().max().map(|(_,to)|(to,now+165));
        }
        let Some((tile,_))=self.pact.route else {return;};
        if !dip.markets.iter().any(|m|m.kind==B::Market && m.tile==tile) {
            self.pact.route=None;
            return;
        }
        let carts=v.w.my_units(Some(U::TradeCart));
        // A priced load is evidence of a route. Expand only if returning
        // and outgoing carts can make the journey without heavy losses.
        let orders:Vec<_>=carts.iter().filter(|u|u.idle() || !self.pact.assigned.contains(&u.id())).take(3).collect();
        for u in orders {
            self.pact.assigned.insert(u.id());
            self.send(o,Order::AlliedTrade{unit:u.id(),tile},"caravan",NONE,0);
        }
        let scarce=v.eco.state.recent_deliveries[2]<v.count as u64*3 && o.bank.gold<380;
        let priced=carts.iter().filter(|u|u.state.carried.is_some_and(|c|c.amount>=10)).count();
        let want=if scarce {(v.count/9).min(42)} else {(v.count/36).min(14)};
        if !market.idle() || carts.len()>=want || carts.len()>=2 && priced*3<carts.len()*2
            || self.pact.cart_loss>0 && self.pact.cart_loss+185>now
            || now<self.pact.last_convoy+if scarce {22} else {45}
            || o.bank.wood<if scarce {240} else {540} || o.bank.gold>1200
            || !v.options(B::Market).contains(&U::TradeCart) {return;}
        if o.pay(v.unit_cost(U::TradeCart)) {
            self.send(o,Order::Train{building:market.id(),kind:U::TradeCart},"merchant",NONE,0);
            self.pact.last_convoy=now;
        }
    }
}
