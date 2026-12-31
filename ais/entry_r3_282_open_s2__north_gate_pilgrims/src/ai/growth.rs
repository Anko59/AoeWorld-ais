//! Keep the small realm's capital projects separate from routine
//! production. Give the next investment a claim on the market as
//! well as on the lumber camp. Let a stalled project yield for a while.
use super::{Ai, Age, B, KIND, Order, Out, TECH, Tech, View, investment::{Budget,housing_goal}, near};

#[derive(Default)]
pub struct Growth {
	pub timber: u32,
	pub stone: u32,
	pub cart: Option<Tech>,
	last: Option<(usize, u64, u32)>,
	haul_since:u64,
	haul_rest:u64,
	rest: u64,
	district: usize,
	pub towns: usize,
}

impl Ai {
	pub fn forecast(&self, v:&View<'_>, pressed:bool)->Budget {
		let s = v.eco.stockpile();
		let [food_rate,wood_rate,gold_rate,_] = v.eco.state.recent_deliveries.map(|x|x as u32);
		Budget {
			workers:v.count, towns:v.total(B::TownCenter),
			schools:v.total(B::Barracks), soldiers:v.men.len()+v.monks.len()/2,
			food:s.food, wood:s.wood, gold:s.gold,
			food_rate, wood_rate, gold_rate,
			wood_price:if v.done(B::Market)>0 {
				u32::from(v.eco.market_prices().wood) * if v.eco.has_researched(Tech::Guilds) {115} else {130} / 100
			} else {0},
			seconds:v.now, attacked:pressed, learning_castle:v.studying(Tech::CastleAge)
		}
	}

	/// Fund a shortfall only if the next deliveries could actually pay
	/// for it. Lock a single queue, leaving the other towns recruiting.
	fn hauling(&mut self,v:&View<'_>,o:&mut Out<'_>,b:&Budget) {
		let wheel=v.eco.has_researched(Tech::Wheelbarrow);
		if v.now<self.growth.haul_rest || !b.cart_due(wheel) || b.towns<2 && v.count<40 {return;}
		let tech=if wheel {Tech::HandCart}else{Tech::Wheelbarrow};
		let Some(building)=self.desk(v,tech,1) else{return;};
		let c=v.tech_cost(tech);
		let short=c.food.saturating_sub(o.bank.food);
		if short>b.food_rate*2/3 || c.wood>b.timber() || o.busy.contains(&building) {return;}
		if self.growth.haul_since==0 {self.growth.haul_since=v.now;}
		if v.now>self.growth.haul_since+70 && !o.has(c) {
			self.growth.haul_rest=v.now+48;
			self.growth.haul_since=0;
			return;
		}
		self.growth.cart=Some(tech);
		if o.has(c) {
			self.growth.haul_since=0;
			o.commit(c);
			self.send(o,Order::Research{building,tech},"hauling",TECH,tech as u64);
			self.ban(TECH,tech as u64,v.now+1);
		} else {
			self.growth.timber=c.wood;
		}
		o.busy.insert(building);
		o.save(c);
	}

	/// Order urgent houses before the optional workshops and before
	/// starting another crop. Size the reserve in queue completions.
	pub fn roofs(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		if (!v.castle() && v.towns.len()<2) || v.towns.is_empty() || self.banned(KIND,B::House as u64) || o.sent>=42 {return;}
		let pop=v.eco.population() as usize;
		let capacity=v.eco.population_cap() as usize;
		let open=v.total(B::House)-v.done(B::House);
		let free=capacity.saturating_sub(pop);
		let mut queues=0;
		let mut active=0;
		for b in &v.b {
			if b.complete() && matches!(b.kind(), B::TownCenter|B::Barracks|B::Stable|B::ArcheryRange
				|B::Monastery|B::SiegeWorkshop|B::Castle) {
				queues+=1;
				active+=usize::from(!b.idle());
			}
		}
		let s=v.eco.stockpile();
		let budget=s.food as usize + v.eco.state.recent_deliveries[0] as usize/2;
		let mut margin=housing_goal(queues,active,budget/55,v.count);
		if self.lumber_short(v) && budget<600 && free>=3 {
			margin=margin.min(4+queues.min(6));
		}
		let due=(pop+margin).saturating_sub(capacity+5*open).div_ceil(5);
		let limit=if v.count>=235 {3} else if v.count>=95 {2} else {1};
		if due==0 || open>=3+queues/3+pop.saturating_sub(capacity).div_ceil(5) {return;}
		let cost=v.building_cost(B::House);
		let hurry=free<3+active/2;
		if !o.has(cost) {
			if hurry && open==0 {o.save(cost);}
			return;
		}
		let mut placed=0;
		let mut attempts=0;
		while placed<due.min(limit) && attempts<limit+2 && o.has(cost) {
			let at=v.towns[self.growth.district%v.towns.len()];
			self.growth.district+=1;
			attempts+=1;
			if attempts<=2 && v.towns.len()>2 && (self.covered(at,20)
				|| v.foes.iter().take(100).any(|e| self.armed(v,e)&&near(e.tile(),at,15))) {
				continue;
			}
			if attempts>1 { self.bans.remove(&(KIND,B::House as u64)); }
			if self.build(v,o,B::House,at,if hurry {24} else {18},if hurry && v.count<110 {2} else {1}) {
				placed+=1;
			} else if v.towns.len()==1 {break;}
		}
		if placed>0 {self.ban(KIND,B::House as u64,v.now+1);}
	}

	/// Return whether the crews have already been handled this turn.
	pub fn invest(&mut self,v:&View<'_>,o:&mut Out<'_>,b:&Budget,upgrade:bool) -> bool {
		self.growth.timber=0;
		self.growth.stone=0;
		self.growth.cart=None;
		self.roofs(v,o);
		if !v.castle() && !b.learning_castle {return false;}
		let price=v.building_cost(B::TownCenter);
		let early=b.build_ahead(price.wood);
		let trek=!self.grab.treks.is_empty();
		if v.castle() && upgrade && !trek && (b.towns!=2 || !early ||
			!v.eco.has_researched(Tech::Wheelbarrow) || b.workers>=52) {
			self.hauling(v,o,b);
		}
		if self.growth.cart.is_none() {self.growth.haul_since=0;}
		if !early && !trek {
			self.growth.last=None;
			return false;
		}
		if !trek && v.now<self.growth.rest {return false;}
		let progress=self.growth.last.get_or_insert((b.towns,v.now,o.bank.wood));
		if progress.0!=b.towns || o.bank.wood>=progress.2+40 {
			*progress=(b.towns,v.now,o.bank.wood);
		} else if !trek && v.now>progress.1+95 && o.bank.wood<price.wood {
			self.growth.last=None;
			self.growth.rest=v.now+36;
			return false;
		}
		// A cheap field prevents a food stall if the last natural
		// supply ran out in the age queue. Never interrupt a paid crew.
		if !trek && b.food<105 && b.food_rate<160 && v.total(B::Farm)<7 &&
			o.bank.wood<price.wood && self.opening.forage<200 && self.opening.flock<150 {
			self.field(v,o);
		}
		let before=o.bank.wood;
		self.settle(v,o,b.attacked);
		if b.towns<=4 && self.grab.want>b.towns && b.towns==v.towns.len()
			&& (before>o.bank.wood || self.grab.short_stone || !self.grab.treks.is_empty()
				|| early && b.towns<=2 && self.due_soon("trek",v.now))
			&& !self.land.pending.iter().any(|(k,_)|*k==B::TownCenter) {
			self.growth.timber=self.growth.timber.max(price.wood);
			self.growth.stone=price.stone;
		}
		true
	}

	/// Under shortage, imports for a funded town come from the mine.
	/// Reserve a single market lot so the army can still buy upgrades.
	pub fn grant(&mut self,v:&View<'_>,o:&mut Out<'_>,b:&Budget) {
		let target=self.growth.timber;
		if b.attacked || target<=b.wood || b.wood_rate>=185 || b.wood_price==0 ||
			b.wood_price>260 || v.age==Age::Imperial || b.soldiers<6 && b.towns>=3 {
			return;
		}
		if b.towns<=2 || b.gold_rate>=145 {
			o.bank.gold=o.bank.gold.saturating_sub(b.wood_price);
		}
	}
}
