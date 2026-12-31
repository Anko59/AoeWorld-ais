//! Buy the inputs for the next production cycle. Quotes are private to the
//! realm. A long run of purchases raises the price, so distinguish investments
//! we can postpone from a shortage that would stop production altogether.
use super::{Ai, NONE, Out, View};
use aoe_sdk::{Age, BuildingKind as B, Order, Tech, TradeResource as T, UnitKind as U, DiplomaticStance, distance_squared};

impl Ai {
    pub fn exchange(&mut self, v: &View<'_>, o: &mut Out<'_>, saving: bool, dry: bool, farmless: bool) {
        if v.done(B::Market)==0 { return; }
        let Some(market)=v.b.iter().find(|b|b.complete() && b.kind()==B::Market) else {return;};
        let p=v.eco.market_prices();
        let s=v.eco.stockpile();
        let flow=v.eco.state.recent_deliveries;
        let n=v.count;
        let advancing=v.studying(Tech::CastleAge);
        let before=!v.castle() && !advancing;
        let cost=v.tech_cost(if before { Tech::CastleAge } else { Tech::ImperialAge });
        let fee=if v.eco.has_researched(Tech::Guilds) {15} else {30};
        let buy=|price:u16| u32::from(price)*(100+fee)/100;
        let sell=|price:u16| u32::from(price)*(100-fee)/100;
        let needs_wood=dry || flow[1]<n as u64*2 || s.wood<60 && v.eco.free_population()<4;
        let early_market=before && v.age==Age::Feudal;
        let gold_need=if early_market {cost.gold} else {self.town.purse};
        let idle=v.v.iter().filter(|u|u.idle()).count();
        let emergency=needs_wood && s.wood<if self.work.barren {140} else {105} && (idle*8>n || flow[1]<40);
        // Do not consume the last 700 gold for wood at the very
        // moment the Castle or Imperial Age becomes affordable.
        let reserve=if saving || before {gold_need}
            else if emergency {0} else { gold_need };
        // At late prices, one round of recruits can consume every delivery
        // before even a single lot of timber can be bought. Accumulate part
        // of each minute's gold income until we can replace a farm or house.
        let famine=emergency && !before && !saving && n>=45 && flow[1]<n as u64*2
            && (idle*7>n || v.eco.free_population()<4 || v.done(B::Farm)*4<n) && flow[2]>75;
        if famine && s.gold<buy(p.wood) {
            let saving=(flow[2]/if self.war.danger()>7.0 {98} else {57}).clamp(2,95) as u32;
            self.town.lumber_fund=(self.town.lumber_fund+saving).min(o.bank.gold).min(buy(p.wood));
            o.bank.gold-=self.town.lumber_fund;
        } else {
            self.town.lumber_fund=0;
        }
        let spare=s.gold.saturating_sub(reserve).min(if emergency && !saving && self.arsenal.booked.is_none() {s.gold}else{o.bank.gold});
        let mut trade=None;
        // A stockpile in the wrong form should never hold up advancement.
        if early_market && s.food>cost.food+120 && s.wood<140 && s.gold<cost.gold+buy(p.wood)
            && v.total(B::Blacksmith)==0 {
            trade=Some((T::Food,false,1));
        } else if early_market && s.gold<cost.gold {
            if s.food>cost.food+110 {
                trade=Some((T::Food,false,1));
            } else if s.wood>if v.total(B::Blacksmith)==0 {400} else {260} {
                trade=Some((T::Wood,false,1));
            } else if s.stone>=200 && s.food>=cost.food*3/4 && flow[2]<55 {
                trade=Some((T::Stone,false,1));
            }
        }
        let target_wood=if before {if v.total(B::Blacksmith)==0 {170} else {70}}
            else if v.total(B::TownCenter)<3 && !saving {315}
            else if self.frontier.imports && !saving {295} else if n<35 {350} else if n<63 {195} else if n<110 {135} else {255};
        let need_age=saving && s.gold<gold_need;
        let mustering=self.arsenal.priority || v.age==Age::Imperial && v.men.len()>=16 && flow[2]<n as u64*3;
        let keep=v.castle() && v.total(B::Castle)==0 && n>=43 && flow[3]>15;
        let cash=if emergency {buy(p.wood)} else if need_age {gold_need}
            else if mustering {275} else {100};
        if trade.is_none() && v.castle() && s.gold<65 && flow[2]<55 && !saving {
            if s.stone>=210 && !keep {trade=Some((T::Stone,false,1));}
            else if s.wood>=235 && !needs_wood {trade=Some((T::Wood,false,1));}
            else if s.food>410 {trade=Some((T::Food,false,1));}
        }
        if trade.is_none() && s.gold<cash {
            let food_floor=if before || saving {cost.food}
                else if mustering && !self.arsenal.priority {355}
                else if self.work.barren && sell(p.food)<42 {910}
                else if self.frontier.imports {390} else if needs_wood {250} else {700};
            if s.stone>=if keep && !emergency {800} else if need_age || emergency {220} else if self.frontier.imports {350} else {650} {
                trade=Some((T::Stone,false,1));
            } else if s.wood>target_wood+if need_age {140} else if mustering {200} else {420} {
                trade=Some((T::Wood,false,1));
            } else if s.food>=food_floor+100 && (p.food>25 || need_age || needs_wood || s.food>1300) {
                trade=Some((T::Food,false,if s.food>food_floor+500 {3}else{1}));
            }
        }
        let push_food=saving && s.food+70<cost.food || s.food<135 && (n<120 || flow[0]<n as u64*7);
        let short_wood=s.wood<target_wood && (n<65 || needs_wood || s.wood<120 || v.total(B::Farm)<n/3);
        let growth=advancing || v.castle() && (n<36 || v.towns.len()<3 && n<50);
        let military=if v.age==Age::Imperial && n>=65 && !needs_wood {195} else {90};
        // Once the last forest is gone, idle farmers can grow roughly
        // seven lots of grain from a lot of imported timber. Buy food
        // directly while its depressed quote beats that exchange rate.
        let upkeep=v.eco.state.food_upkeep_per_minute;
        let grain=buy(p.food);
        let crisis=v.castle() && n>=70 && (self.work.barren || flow[1]<40) && idle*6>=n
            && (s.food<upkeep/3+120 || v.eco.state.food_upkeep_shortage)
            && (flow[0]<u64::from(upkeep)*2+230 || s.food<70);
        if crisis && (grain*7<buy(p.wood)+40 || v.eco.state.food_upkeep_shortage && grain<105)
            && s.gold>=grain && trade.is_none() {
            trade=Some((T::Food,true,if s.gold>=grain*2+9 && grain*9<buy(p.wood) {2}else{1}));
            self.town.lumber_fund=0;
        }
        if trade.is_none(){
            trade=if short_wood && spare>=buy(p.wood)+if emergency || growth {0} else if self.frontier.imports {55}else if v.age==Age::Castle {145}else{military}
                && (emergency || needs_wood || growth || buy(p.wood)<255 || spare>500)
                && (!before || v.total(B::Blacksmith)==0 || flow[1]<50) {
                Some((T::Wood,true,if spare>buy(p.wood)*2+120 && s.wood+150<target_wood {2}else{1}))
            } else if !famine && push_food && spare>=buy(p.food)+if saving || farmless {0}else{military.max(120)}
                && (saving || buy(p.food)<245 || spare>700 || farmless) {
                Some((T::Food,true,if spare>buy(p.food)*2+170 {2}else{1}))
            } else if self.grab.short_stone && s.stone<100 && flow[3]<65 && spare>=buy(p.stone)+45
                && buy(p.stone)<325 && !emergency {
                Some((T::Stone,true,1))
            } else if s.stone>950 && s.gold<1200 && sell(p.stone)>26 {
                Some((T::Stone,false,2))
            } else if s.wood>1050 && (sell(p.wood)>21 || s.wood>1700 || s.gold<180) {
                Some((T::Wood,false,((s.wood-700)/100).min(10)))
            } else if s.food>1650 && !saving && (sell(p.food)>=32 || s.food>2400 || self.work.barren && flow[0]>u64::from(upkeep)*2) && (s.gold<290 || needs_wood) {
                Some((T::Food,false,((s.food-1000)/100).min(8)))
            } else if !famine && s.food<530 && spare>850 && buy(p.food)<400 {
                Some((T::Food,true,2))
            } else {None};
        }
        if let Some((resource,buying,lots))=trade {
            let price=match resource {T::Food=>p.food,T::Wood=>p.wood,T::Stone=>p.stone};
            let ix=match resource {T::Food=>0,T::Wood=>1,T::Stone=>2};
            // Reversing a sale immediately destroys purchasing power.
            if v.now<self.town.trade_until[ix] && buying!=self.town.bought[ix]
                && !(emergency && buying && ix==1 || crisis && buying && ix==0) {return;}
            if buying {
                o.bank.gold=o.bank.gold.saturating_sub((buy(price)+4*(lots-1))*lots);
            } else {
                let stock=match resource {
                    T::Wood=>&mut o.bank.wood,T::Food=>&mut o.bank.food,T::Stone=>&mut o.bank.stone,
                };
                if *stock<100*lots { return; }
                *stock-=100*lots;
            }
            self.town.trade_until[ix]=v.now+if saving {35} else {76};
            self.town.bought[ix]=buying;
            self.send(o,Order::MarketTrade{building:market.id(), resource, buy:buying,lots},
                if buying {"buy"} else {"sell"}, NONE,0);
        }
    }
}

impl Ai {
    /// A trader costs wood up front and little attention afterwards.
    /// Invest while timber is still available, for income when the
    /// mines fill up. Routes are automatic and require a partner.
    pub fn caravans(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if self.pact.friends==0 || v.done(B::Market)==0 || v.men.len()<24 ||
            v.eco.free_population()<5 || !self.due("caravan",v.now,10) ||
            !v.options(B::Market).contains(&U::TradeCart) {return;}
        let Some(d)=v.w.diplomacy() else{return};
        let p=v.unit_cost(U::TradeCart);
        let flow=v.eco.state.recent_deliveries;
        let n=v.count;
        let modest=flow[2]<4*n as u64 || self.land.gold_room*5<n;
        let surplus=o.bank.wood>=450 || flow[1]>900 && o.bank.wood>=170;
        if o.bank.wood<p.wood+if modest && !self.work.barren {65} else {160}
            || o.bank.gold<p.gold+if modest {48} else {170}
            || !surplus && (!modest || flow[1]<190) {return;}
        let carts=v.eco.state.unit_counts[U::TradeCart as usize] as usize;
        let target=if modest {(n/8).min(55)} else {(n/18).min(27)};
        if carts>=target {return;}
        let mut routes=Vec::new();
        for b in v.b.iter().filter(|b|b.complete() && b.kind()==B::Market && b.idle()) {
            let Some(reach)=d.markets.iter().filter(|m|m.kind==B::Market &&
                Some(m.player)!=v.w.me() && d.stance(m.player)==DiplomaticStance::Ally)
                .map(|m|distance_squared(b.center(),m.tile)).max() else {continue;};
            if reach>=68*68 {routes.push((std::cmp::Reverse(reach),b.id()));}
        }
        routes.sort_unstable();
        for (_,building) in routes.into_iter().take((target-carts).min(if surplus {3}else{1})) {
            if !o.pay(p){break;}
            self.send(o,Order::Train{building,kind:U::TradeCart},"merchant",NONE,0);
        }
    }
}
