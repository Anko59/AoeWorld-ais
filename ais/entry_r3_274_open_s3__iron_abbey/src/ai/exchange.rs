//! Trade for a particular shortfall. In particular never repeatedly sell
//! the food a Barracks is trying to put aside for the next sword upgrade.
use super::{Ai, NONE, Out, View, plan};
use aoe_sdk::{Age, BuildingKind as B, Order, Tech, TradeResource as T};

#[derive(Default)]
pub struct Market {
    bought: [u64;3],
    sold: [u64;3],
    fund: u32,
    funding: u64,
    pub timber: u32,
}

/// Stock and commitments use the same order as the market quotes.
struct Lot {
    resource: T,
    available: u32,
    keep: u32,
    buy: u32,
    sell: u32,
}

impl Ai {
    pub fn exchange(&mut self, v:&View<'_>, o:&mut Out<'_>, saving:bool, dry:bool, farmless:bool) {
        let Some(market)=v.b.iter().find(|b|b.complete() && b.kind()==B::Market) else {return;};
        let now=v.now;
        let s=v.eco.stockpile();
        let r=v.eco.state.recent_deliveries;
        let n=v.count;
        let early=!v.castle() && !v.studying(Tech::CastleAge);
        let price=v.eco.market_prices();
        let fee=if v.eco.has_researched(Tech::Guilds) {15} else {30};
        let quote=|p:u16| u32::from(p)*(100+fee)/100;
        let proceeds=|p:u16| u32::from(p)*(100-fee)/100;
        let wood=quote(price.wood);
        self.market.timber=wood;
        let next=if early {Tech::CastleAge} else {Tech::ImperialAge};
        let age=v.tech_cost(next);
        let hungry=s.food<110 && (n<130 || r[0]<n as u64*7);
        let growing=!early && v.total(B::TownCenter)<3 && n<60;
        let new_town=growing && (v.total(B::TownCenter)<2 || n>=27);
        let idle=v.v.iter().filter(|u|u.idle()).count();
        let beds=v.eco.free_population();
        let jam=beds<2 && v.done(B::House)==v.total(B::House) && s.wood<35;
        let fields=v.done(B::Farm);
        let starving=fields*4<n && s.food<170 && r[0]<n as u64*5;
        let shortage=dry || r[1]<n as u64*3 || idle*7>n && s.wood<165;
        let rescue=jam || shortage && s.wood<75 && (starving || fields*3<n && r[1]<70);
        let fighting=self.war.danger()>7. || self.losses.len()>4;
        let stock=if early {
            if v.total(B::Blacksmith)==0 {v.building_cost(B::Blacksmith).wood} else {60}
        } else if new_town {
            v.building_cost(B::TownCenter).wood + 55
        } else if shortage {
            if n<55 {190} else if v.age==Age::Castle && v.total(B::Monastery)+v.total(B::SiegeWorkshop)<2 {235}
            else if n<110 {145} else {225}
        } else if n<72 {175} else {125};
        let want_wood=(s.wood<stock && (!early || v.total(B::Blacksmith)==0 || r[1]<45)
            && (shortage || growing || s.wood<75 || r[1]<n as u64*5)) || jam;
        let price_age=if early {age.gold} else {self.town.purse};
        let hold=if early && want_wood && v.total(B::Blacksmith)==0 && r[1]<40 {0}
            else if rescue && !early && !saving && (jam || starving) {price_age.min(60)}
            else {price_age};
        let reserve=if early || saving {age.food} else {self.town.ration};
        let spare=s.gold.saturating_sub(hold).min(o.bank.gold);
        let food_floor=plan::food_floor(reserve,n,rescue,fighting);
        let stone_floor=if early || growing {if s.food>=age.food*3/4 && r[2]<55 || rescue
            || early && r[1]<40 && v.total(B::Blacksmith)==0 {100}else{200}}
            else if saving || rescue || r[2]<40 {125}
            else if v.done(B::Castle)==0 {735} else {640};
        let hand=|resource,available,keep,price|Lot {
            resource,available,keep,buy:quote(price),sell:proceeds(price)
        };
        let lots=[
            hand(T::Food,o.bank.food,food_floor.saturating_sub(s.food.saturating_sub(o.bank.food)),price.food),
            hand(T::Wood,o.bank.wood,stock+if growing || early {65} else {180},price.wood),
            hand(T::Stone,o.bank.stone,stone_floor,price.stone),
        ];
        // When an age has already been paid for virtually, its price was
        // removed from o.bank. The treasury in the actual game still has it.
        let need_age=early || saving;
        let age_food=saving && s.food+45<age.food && (r[0]<480 || age.food-s.food<320);
        let low=if early && want_wood && v.total(B::Blacksmith)==0 && r[1]<40 {hold+wood}
            else if need_age {hold} else if want_wood && (rescue || shortage || growing) {
            hold+wood
        } else {hold.max(if r[2]<n as u64*2 {145} else {85})};
        let buffer=if growing || rescue || saving || early {0} else if fighting {92}
            else if shortage {52} else {155};
        let wood_ok=want_wood && spare>=wood+buffer && (wood<=225 || shortage || growing || spare>500)
            && (now>=self.market.sold[1] || rescue);
        let food_ok=(age_food || hungry || s.food<470 && spare>850)
            && spare>=lots[0].buy+if saving || farmless {0} else {130}
            && (now>=self.market.sold[0] || age_food)
            && (saving || lots[0].buy<210 || spare>700 || farmless);
        let decision=if wood_ok && (new_town || rescue || !age_food) {
            Some((1,true,1+(spare>wood*2+buffer+60 && s.wood+145<stock) as u32))
        } else if food_ok && (!shortage || saving || spare>430 || starving) {
            Some((0,true,1+(spare>lots[0].buy*2+220 && (s.food<105 || age_food)) as u32))
        } else if self.grab.short_stone && s.stone<100 && r[3]<55 && !jam
            && spare>=lots[2].buy+50 && lots[2].buy<350 && now>=self.market.sold[2] {
            Some((2,true,1))
        } else {
            // Compare sale proceeds after commission. A bad timber quote
            // never justifies liquidating the next round of recruits.
            let need=s.gold<low;
            let mut candidates=Vec::new();
            for (i,p) in lots.iter().enumerate() {
                let extra=p.available.saturating_sub(p.keep);
                if extra<100 || now<self.market.bought[i] {continue;}
                let glut=extra>match i {0=>1100,1=>825,_=>440};
                if !need && (!glut || s.gold>1250 && extra<1800 || i==0 && s.gold>=510) {continue;}
                if i==1 && want_wood || i==0 && (hungry || age_food) {continue;}
                if i==0 && !need_age && p.sell<25 && extra<730 && !jam { continue; }
                let rank=p.sell*5+extra.min(2000)/10+if i==2 && (need_age || rescue) {80} else {0};
                let qty=(extra/100).min(if need {low.saturating_sub(s.gold).div_ceil(p.sell.max(1)).clamp(1,4)}
                    else {((extra-300)/100).clamp(1,7)});
                candidates.push((rank,i,qty));
            }
            candidates.into_iter().max().map(|(_,i,q)|(i,false,q))
        };
        if let Some((i,buy,lots_count))=decision {
            let item=&lots[i];
            if buy {
                o.bank.gold=o.bank.gold.saturating_sub((item.buy+4*(lots_count-1))*lots_count);
                self.market.bought[i]=now+if i==1 {63} else {44};
            } else {
                let balance=match i {0=>&mut o.bank.food,1=>&mut o.bank.wood,_=>&mut o.bank.stone};
                *balance=balance.saturating_sub(lots_count*100);
                self.market.sold[i]=now+if i==0 {80} else {36};
            }
            self.send(o,Order::MarketTrade{building:market.id(), resource:item.resource,buy,lots:lots_count},
                if buy {"buy"} else {"sell"}, NONE,0);
        }
        // Accumulate a fraction of deliveries between purchases. A siege
        // needs weapons first unless even a single house is unaffordable.
        let save=shortage && !early && want_wood && hold==0 && r[2]>85 && spare<wood+buffer
            && (!fighting || jam) && (growing || rescue || r[1]<n as u64*2 && fields*2<n);
        if save {
            if self.market.funding==0 {self.market.funding=now;}
            if now<self.market.funding+130 {
                let add=(r[2]/if jam || growing {34} else {78}).clamp(2,95) as u32;
                self.market.fund=(self.market.fund+add).min(wood+buffer).min(o.bank.gold);
                o.bank.gold-=self.market.fund;
            } else if now>self.market.funding+170 {self.market.funding=0;}
        } else {
            self.market.fund=0;
            self.market.funding=0;
        }
    }
}
