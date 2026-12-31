//! A market order spends a full lot. First value imminent purchases
//! (wood to finish a building, gold for a rank), then look for surplus
//! to exchange. Avoid selling the stone that will finish a Castle.
use super::{Ai, View, Out, NONE};
use aoe_sdk::{Age, BuildingKind as B, Tech, TradeResource as T, Order};

#[derive(Default)]
pub struct Market {
	trades:[Option<(bool,u64)>;3],
	pub timber_due:u32,
	pub price:u32,
	no_income:u64,
	provisions:u64,
}

impl Ai {
	// Decide how many planks to keep as cash. When severed from the
	// forest a permanent claim on all gold would itself stop recruitment.
	pub fn timber_budget(&mut self, v:&View<'_>, dry:bool, hard:bool) {
		let n=v.count;
		let s=v.eco.stockpile();
		let r=v.eco.state.recent_deliveries;
		let yard=self.bought_yard(v);
		let m=&mut self.market;
		m.timber_due=0;
		if v.done(B::Market)==0 {return;}
		let fee=if v.eco.has_researched(Tech::Guilds) {115}else{130};
		m.price=u32::from(v.eco.market_prices().wood)*fee/100;
		if r[1]>75 || m.no_income==0 {m.no_income=v.now;}
		let future=v.castle() || v.studying(Tech::CastleAge);
		let full=v.eco.free_population()<=3 && v.total(B::House)==v.done(B::House);
		let cut=hard || dry && v.now>m.no_income+38;
		let mut aim=if full {65} else {0};
		if dry || r[1]<225 {
			aim=aim.max(if cut {118} else {63});
		}
		if future && v.total(B::TownCenter)==1 && s.stone>=v.building_cost(B::TownCenter).stone
			&& v.count>=17 && self.war.danger()<4. && r[1]<210 {
			aim=aim.max(v.building_cost(B::TownCenter).wood);
		} else if v.age==Age::Feudal && !future && v.total(B::Blacksmith)==0 && r[1]<85 {
			aim=aim.max(v.building_cost(B::Blacksmith).wood);
		} else if cut && v.castle() && n>=31 {
			let houses=if full {25}else{0};
			let bar=v.building_cost(B::Barracks).wood;
			let acre=v.building_cost(B::Farm).wood;
			let army=v.total(B::Barracks)+v.total(B::Stable);
			let schools=[B::Monastery,B::SiegeWorkshop,B::University,B::Castle].iter()
				.filter(|&&b|v.total(b)>0).count();
			let project=if army==0 {bar}
				else if yard {v.building_cost(B::TownCenter).wood}
				else if n>=36 && v.total(B::Monastery)==0 && v.can(B::Monastery) {v.building_cost(B::Monastery).wood}
				else if v.age==Age::Castle && n>=45 && schools<2 {v.building_cost(B::SiegeWorkshop).wood}
				else if army<n/30 && (s.food>420 || r[0]>army as u64*180+230) {bar}
				else if n>=57 && r[2]>470 && v.towns.len()<3 && s.stone>=100 &&
					v.total(B::Farm)*5>n*2 && v.men.len()>=16 {v.building_cost(B::TownCenter).wood}
				else if r[2]>470 || s.gold>600 {2*acre+50}
				else {acre+25};
			aim=aim.max(project+houses);
		} else if dry && r[1]<n as u64*2 {
			aim=aim.max(118);
		}
		m.timber_due=aim;
	}

	/// Value a shipment of grain against the crop bought by a
	/// shipment of wood. The latter must be planted and harvested.
	/// After selling a glut of food to finance houses, a direct food
	/// purchase may be cheap even when the next plank costs a fortune.
	pub fn provision(&mut self, v:&View<'_>, o:&mut Out<'_>, hard:bool) {
		let upkeep=v.eco.state.food_upkeep_per_minute;
		if upkeep>=55 {
			// Leave enough food for the interval between decisions.
			// A shortage halves the fighting rate of the entire army.
			let keep=if upkeep>=400 {upkeep/4} else {upkeep/6};
			o.bank.food=o.bank.food.saturating_sub(keep);
		}
		if v.age!=Age::Imperial || !hard || v.count<75 || v.done(B::Market)==0 {return;}
		let Some((_,building))=v.desks[B::Market as usize] else {return;};
		let bank=v.eco.stockpile();
		let prices=v.eco.market_prices();
		let food=u32::from(prices.food);
		let timber=u32::from(prices.wood);
		if timber<180 || v.eco.free_population()<2 && bank.food>upkeep/5 {return;}
		let actual=if v.eco.has_researched(Tech::CropRotation) {520}
			else if v.eco.has_researched(Tech::HeavyPlow) {370}
			else if v.eco.has_researched(Tech::HorseCollar) {250}
			else {175};
		let wood=v.building_cost(B::Farm).wood;
		let crisis=bank.food<upkeep/6+20 && upkeep>55;
		let worth=timber*wood*12 >= food*actual*10;
		let hungry=v.eco.state.recent_deliveries[0] < v.count as u64*5 || crisis;
		let recent=self.market.trades[T::Food as usize].is_some_and(|(b,t)|!b && t+35>v.now);
		if recent && !crisis || !(worth || crisis && food<=timber/3) {return;}
		let goal=if hungry { (upkeep/2+178).min(790) } else {upkeep/3+68};
		if bank.food>=goal || !hungry && bank.food>=200 {return;}
		let price=food * if v.eco.has_researched(Tech::Guilds) {115} else {130} / 100;
		let floor=if crisis {0} else if hungry {42} else {128};
		let count=(bank.gold.saturating_sub(floor)/(price+5)).min(3)
			.min((goal-bank.food).div_ceil(100));
		if count>0 {
			self.send(o,Order::MarketTrade{building,resource:T::Food,buy:true,lots:count},"grain",NONE,0);
			self.market.trades[T::Food as usize]=Some((true,v.now));
			self.market.provisions=v.now;
			o.bank.gold=o.bank.gold.saturating_sub(count*(price+5));
		}
	}

	pub fn trade(&mut self,v:&View<'_>,o:&mut Out<'_>,saving:bool,dry:bool,farmless:bool) {
		if v.done(B::Market)==0 || o.sent>=74 || self.market.provisions==v.now {return;}
		let Some((_,building))=v.desks[B::Market as usize] else {return;};
		let s=v.eco.stockpile();
		let r=v.eco.state.recent_deliveries;
		let n=v.count;
		let price=v.eco.market_prices();
		let fee=if v.eco.has_researched(Tech::Guilds) {115}else{130};
		let buy=|p:u16|u32::from(p)*fee/100;
		let (wood,food,stone)=(buy(price.wood),buy(price.food),buy(price.stone));
		let next=v.building_cost(B::TownCenter);
		let hard=self.treeless(v);
		let future=v.castle() || v.studying(Tech::CastleAge);
		let second=future && v.total(B::TownCenter)<2;
		let critical=v.eco.free_population()<=2 && v.done(B::House)==v.total(B::House) ||
			s.wood<60 && v.total(B::Farm)*3<n && s.food<260;
		let step=if !future {v.tech_cost(Tech::CastleAge).gold}
			else {self.town.purse};
		let reserve=if second || critical && hard && self.town.purse==0 {0}
			else if !future && !saving && (s.food<410 || v.total(B::Blacksmith)==0 && r[1]<45) {0}
			else {step};
		let gold=s.gold.saturating_sub(reserve);
		let first_castle=v.castle() && v.can(B::Castle) && v.total(B::Castle)==0
			&& n>=28 && v.towns.len()>=2;
		let keep=if first_castle {v.building_cost(B::Castle).stone}
			else if v.towns.len()<4 || self.grab.short_stone || !self.grab.treks.is_empty() {next.stone}
			else {65};
		let mut aim=self.market.timber_due;
		if !self.grab.treks.is_empty() && r[1]<195 {aim=aim.max(next.wood);}
		// Three thousand gold lay in store while a hundred recruits had no bed: five planks buy one.
		if v.castle() && n>=60 && s.food>=260 && s.gold>450+reserve {
			aim=aim.max((self.beds_short(v) as u32*5).min(400));
		}
		if let Some((b,_))=self.town.owed && r[1]<145 {
			aim=aim.max(v.building_cost(b).wood);
		}
		let need=s.wood<aim && (!saving || critical || second || !future && r[1]<60);
		let blocked=|t:T,buy|self.market.trades[t as usize].is_some_and(|(b,when)|b!=buy && v.now<when+70);
		let mut best=None;
		let mut bid=|priority:i32,t:T,buy:bool,lots:u32| {
			if lots>0 && !blocked(t,buy) && best.is_none_or(|(p,_,_,_)|priority>p) {
				best=Some((priority,t,buy,lots));
			}
		};
		// Feed the two advancing ages with the actual discounted
		// price. Do not earn gold by selling food needed for this click.
		let age_food=if !future {v.tech_cost(Tech::CastleAge).food}
			else if v.age==Age::Castle && saving {v.tech_cost(Tech::ImperialAge).food}
			else {0};
		let shortage=step.saturating_sub(s.gold);
		if need {
			let guard=if critical || dry || second || !future {0} else {60};
			if gold>=wood+guard {
				let lots=if gold>2*wood+guard+10 && s.wood+100<aim {2}else{1};
				bid(if second || critical || !future {200}else{135},T::Wood,true,lots);
			} else if dry || second {
				let food_floor=if !future {age_food+12}
					else if saving {age_food.max(820)}
					else if second {215}
					else if v.men.len()>=250 && price.food<=32 {(v.men.len() as u32*2).max(900)}
					else if price.food>55 {350}
					else if price.food>=32 {560}
					else {840};
				if s.food>food_floor+100 && r[0]>130 {
					bid(119,T::Food,false,((s.food-food_floor)/100).min(4));
				}
				if s.stone>=keep+100 && price.stone>=25 {
					bid(122,T::Stone,false,((s.stone-keep)/100).min(2));
				}
				if critical && hard && s.stone>=next.stone+100 && s.stone+140<keep
					&& price.stone>52 && r[2]<160 {
					bid(108,T::Stone,false,1);
				}
			}
		}
		let exhausted=hard && wood>365 && v.towns.len()>=5 && s.food<380 && s.wood<115;
		if s.stone<next.stone && (self.grab.short_stone || self.court.short || second) && !exhausted &&
			gold>=stone+20 && stone<=335 && (!hard || self.court.short || s.wood+40>=next.wood || second) {
			bid(147,T::Stone,true,1);
		}
		// A little imported stone can open the first Castle in the
		// gap before Imperial, especially on starts with only one quarry.
		if first_castle && s.stone<keep && s.stone+130>=keep && !saving && n>=39
			&& r[3]<65 && gold>stone+240 && (!dry || s.wood>160) {
			bid(83,T::Stone,true,1);
		}
		if shortage>0 && (saving || s.food>=age_food*9/10) {
			if s.food>=age_food.max(480)+100 {
				bid(159,T::Food,false,((s.food-age_food.max(480))/100).min(3));
			}
			if s.wood>=aim.max(if future {325}else{160})+100 && price.wood>=28 {
				bid(155,T::Wood,false,1);
			}
			if s.stone>=keep+100 && (shortage>70 || r[2]<30) {
				bid(165,T::Stone,false,1);
			}
		}
		let hungry=s.food<155 || saving && s.food<age_food || farmless && s.food<570;
		let safe=if hard {wood+58} else if saving {34} else {135};
		if (hungry || s.food<650 && gold>940) && gold>=food+safe && (food<335 || gold>1050) {
			bid(if hungry {105} else {65},T::Food,true,if gold>=2*food+safe+10 && gold>880 {2}else{1});
		}
		// Arbitrage has a permanent cost. Only clear large surpluses,
		// or the last bit needed to keep a productive yard training.
		if s.wood>850 || s.wood>525 && s.gold<155 && !dry && price.wood>=34 {
			let logs=s.wood.saturating_sub(475)/100;
			if price.wood>25 || (s.gold<230 && s.wood>1200) || s.wood>2250 {
				bid(68,T::Wood,false,logs.min(10));
			}
		}
		if s.stone>=keep.max(640)+145 && s.gold<850 && price.stone>=32 {
			bid(75,T::Stone,false,((s.stone-keep)/100).min(3));
		}
		if !saving && future && (s.food> (v.men.len() as u32 * 2 + 390).max(1300) || price.food>34 || !hard)
			&& (s.food>1590 && s.gold<575 || s.food>2690
			|| s.gold<95 && s.food>705 && (price.food>27 || v.men.len()*2<n)) {
			bid(61,T::Food,false,((s.food-470)/100).min(8));
		}
		if let Some((_,resource,buy,lots))=best {
			self.market.trades[resource as usize]=Some((buy,v.now));
			self.send(o,Order::MarketTrade{building,resource,buy,lots},"exchange",NONE,0);
		}
	}
}
