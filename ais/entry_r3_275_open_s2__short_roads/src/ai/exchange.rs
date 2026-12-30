//! Buy the inputs for the next production cycle. Quotes are private to the
//! realm. A long run of purchases raises the price, so distinguish investments
//! we can postpone from a shortage that would stop production altogether.
use super::{Ai, NONE, Out, View};
use aoe_sdk::{Age, BuildingKind as B, Order, Tech, TradeResource as T};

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
        let slack=if v.castle() {self.slack.hands} else {0};
        let needs_wood=dry || slack>0 || flow[1]<n as u64*2 || s.wood<60 && v.eco.free_population()<4;
        let early_market=before && v.age==Age::Feudal;
        let gold_need=if early_market {cost.gold} else {self.town.purse};
        let idle=v.v.iter().filter(|u|u.idle()).count();
        // Idle hands make a field the best buy there is, as long as a lot costs less than it brings.
        let planks=if slack>0 && buy(p.wood)<340 {105+(slack as u32*12).min(240)} else {105};
        let emergency=needs_wood && s.wood<planks && (idle*8>n || slack>0 || flow[1]<40);
        // An age within a minute or two is worth more than the next three fields.
        let near_age=saving && v.castle() && s.gold*5>=gold_need*3;
        let reserve=if emergency && !before && !near_age {0} else { gold_need };
        // At late prices, one round of recruits can consume every delivery
        // before even a single lot of timber can be bought. Accumulate part
        // of each minute's gold income until we can replace a farm or house.
        let famine=emergency && v.age==Age::Imperial && n>=90 && flow[1]<80
            && (idle*6>n || v.eco.free_population()<4) && flow[2]>85;
        if famine && s.gold<buy(p.wood) {
            let saving=(flow[2]/65).clamp(2,80) as u32;
            self.town.lumber_fund=(self.town.lumber_fund+saving).min(o.bank.gold).min(buy(p.wood));
            o.bank.gold-=self.town.lumber_fund;
        } else {
            self.town.lumber_fund=0;
        }
        let spare=s.gold.saturating_sub(reserve).min(if emergency {s.gold}else{o.bank.gold});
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
            else if n<35 {350} else if n<63 {195} else if n<110 {135} else {255};
        let target_wood=if emergency {target_wood.max(planks)} else {target_wood};
        let need_age=saving && s.gold<gold_need;
        let cash=if emergency {buy(p.wood)} else if need_age {gold_need} else {100};
        if trade.is_none() && v.castle() && s.gold<65 && flow[2]<55 && !saving {
            if s.stone>=210 {trade=Some((T::Stone,false,1));}
            else if s.wood>=235 && !needs_wood {trade=Some((T::Wood,false,1));}
            else if s.food>410 {trade=Some((T::Food,false,1));}
        }
        if trade.is_none() && s.gold<cash {
            let food_floor=if before || saving {cost.food} else if needs_wood {250} else {700};
            if s.stone>=if need_age || emergency {220} else {650} {
                trade=Some((T::Stone,false,1));
            } else if s.wood>target_wood+if need_age {110} else {420} {
                trade=Some((T::Wood,false,1));
            } else if s.food>=food_floor+100 && (p.food>25 || need_age || needs_wood || s.food>1300) {
                trade=Some((T::Food,false,if s.food>food_floor+500 {3}else{1}));
            }
        }
        let push_food=saving && s.food+70<cost.food || s.food<135 && (n<120 || flow[0]<n as u64*7);
        let short_wood=s.wood<target_wood && (n<65 || needs_wood || s.wood<120 || v.total(B::Farm)<n/3);
        let growth=advancing || v.castle() && n<36;
        if trade.is_none(){
            trade=if short_wood && spare>=buy(p.wood)+if emergency || growth {0}else if v.age==Age::Castle {145}else{90}
                && (emergency || needs_wood || growth || buy(p.wood)<255 || spare>500)
                && (!before || v.total(B::Blacksmith)==0 || flow[1]<50) {
                Some((T::Wood,true,if spare>buy(p.wood)*2+120 && s.wood+150<target_wood {2}else{1}))
            } else if !famine && push_food && spare>=buy(p.food)+if saving || farmless {0}else{120}
                && (saving || buy(p.food)<245 || spare>700 || farmless) {
                Some((T::Food,true,if spare>buy(p.food)*2+170 {2}else{1}))
            } else if self.grab.short_stone && s.stone<100 && flow[3]<65 && spare>=buy(p.stone)+45
                && buy(p.stone)<325 && !emergency {
                Some((T::Stone,true,1))
            } else if s.stone>950 && s.gold<1200 && sell(p.stone)>26 {
                Some((T::Stone,false,2))
            } else if s.wood>1050 && (sell(p.wood)>21 || s.wood>1700 || s.gold<180) {
                Some((T::Wood,false,((s.wood-700)/100).min(10)))
            } else if s.food>1650 && !saving && (s.gold<290 || needs_wood) {
                Some((T::Food,false,((s.food-1000)/100).min(8)))
            } else if !famine && s.food<530 && spare>850 && buy(p.food)<400 {
                Some((T::Food,true,2))
            } else {None};
        }
        if let Some((resource,buying,lots))=trade {
            let price=match resource {T::Food=>p.food,T::Wood=>p.wood,T::Stone=>p.stone};
            if buying {
                o.bank.gold=o.bank.gold.saturating_sub((buy(price)+4*(lots-1))*lots);
            } else {
                let stock=match resource {
                    T::Wood=>&mut o.bank.wood,T::Food=>&mut o.bank.food,T::Stone=>&mut o.bank.stone,
                };
                if *stock<100*lots { return; }
                *stock-=100*lots;
            }
            self.send(o,Order::MarketTrade{building:market.id(), resource, buy:buying,lots},
                if buying {"buy"} else {"sell"}, NONE,0);
        }
    }
}
