//! Decide which use of wood can wait. A crew needs the whole price
//! of the town plus reserves to feed the queues once work starts.
//! A shortage of local wood is not by itself a reason to stop growing.
//! The market can sell us the last few lots, paid for by a mine.

#[derive(Default, Debug)]
pub struct Budget {
	pub workers: usize,
	pub towns: usize,
	pub schools: usize,
	pub soldiers: usize,
	pub food: u32,
	pub wood: u32,
	pub gold: u32,
	pub food_rate: u32,
	pub wood_rate: u32,
	pub gold_rate: u32,
	pub wood_price: u32,
	pub seconds: u64,
	pub attacked: bool,
	pub learning_castle: bool,
}

impl Budget {
	// Limit the projection to one minute. Use the proceeds of the mine
	// at a discount as the market quote can rise within the minute.
	pub fn timber(&self) -> u32 {
		let ore = self.gold + self.gold_rate;
		let imports = if self.wood_price == 0 {0}
			else { ore.saturating_sub(42) * 85 / self.wood_price };
		self.wood + self.wood_rate + imports.min(300)
	}

	pub fn build_ahead(&self, price: u32) -> bool {
		if self.towns == 0 || self.towns > 4 || self.attacked {return false;}
		let food = self.food + self.food_rate;
		let productive = self.food_rate>=128 || self.food>=215;
		let slack = self.timber().saturating_sub(price);
		match self.towns {
			1 => {
				// In the age queue the town does not spend any food.
				// Imported wood comes in lots. Don't spend the first
				// two on farms in the time it takes to afford the third.
				(productive || self.learning_castle || self.wood>=price)
					&& (self.wood>=price || self.wood_rate>=65
						|| self.timber()>=price/3 || self.gold_rate>=70)
			}
			2 => {
				// Make a barracks before TC3 if already behind schedule.
				let safe = self.schools>0 || self.seconds < 24*60 || self.workers<34;
				safe && self.workers>=30 && food>=320 && productive
					&& (self.wood_rate >= 120 || self.timber() >= price
						|| self.food>=510 && self.gold_rate>=100)
			}
			3 => self.workers>=44 && self.schools>0 && self.soldiers>=3
				&& food>=480 && (self.food_rate>=310 || self.food>=310)
				&& (self.wood_rate>=210 || slack>=55),
			_ => self.workers>=66 && self.schools>=2 && self.soldiers>=11
				&& food>=700 && (self.wood_rate>=360 || slack>=200),
		}
	}

	pub fn cart_due(&self, wheel:bool) -> bool {
		if self.learning_castle || self.attacked || self.towns==0 {return false;}
		let enough = self.food_rate + self.food;
		if !wheel {
			// A second queue covers part of the production time.
			return (self.towns>=2 && self.workers>=26 || self.workers>=35)
				&& enough>=295 && self.timber()>=70;
		}
		let healthy = self.towns>=3 && self.workers>=42 && enough>=505;
		let stalled = self.towns>=2 && self.workers>=49 && enough>=570
			&& self.schools>=1;
		(healthy || stalled) && (self.wood_rate>=180 || self.timber()>=270)
	}

	// Recruit to a minimum screen early, then scale it with
	// immediate spending power instead of total population.
	pub fn screen(&self) -> usize {
		let n=self.workers;
		let hold = match n {
			0..=34 => n/7,
			35..=55 => n/5,
			56..=85 => n*28/100,
			86..=120 => n*32/100,
			121..=175 => n/2,
			_ => n*7/10,
		};
		let late = (self.seconds/60).saturating_sub(23) as usize;
		hold.max((late*2).min(n/3).min(26))
	}
}

/// Need room for workers, soldiers and losses of houses in a raid.
/// 'busy' counts occupied queues. 'starts' includes likely restarts
/// at empty schools, bounded by the means of paying for a new unit.
pub fn housing_goal(queues:usize, busy:usize, starts:usize, workers:usize) -> usize {
	let output=busy.max(starts.min(queues));
	let raw = 3 + queues.min(8) + output*3/2;
	raw.min((workers/3+5).min(185))
}

#[cfg(test)]
mod tests {
	use super::*;
	#[test]
	fn imports_pay_for_second() {
		let b=Budget {workers:26,towns:1,wood:18,food:310,gold:55,wood_rate:0,
			food_rate:205,gold_rate:120,wood_price:138,..Budget::default()};
		assert!(b.build_ahead(275));
		assert!(!b.cart_due(false));
		assert!(!Budget{attacked:true,..b}.build_ahead(275));
	}

	#[test]
	fn cart_can_precede_third() {
		let b=Budget{towns:2,workers:33,wood_rate:160,food_rate:280,
			seconds:1310,food:110,..Budget::default()};
		assert!(b.cart_due(false));
		assert!(!b.cart_due(true));
		assert!(b.build_ahead(275));
		assert!(!Budget{seconds:1600,workers:39,..b}.build_ahead(275));
	}

	#[test]
	fn do_not_close_the_granary() {
		let b=Budget{towns:3,workers:52,schools:1,soldiers:12,wood_rate:290,
			food:41,food_rate:122,..Budget::default()};
		assert!(!b.build_ahead(275));
		assert!(!b.cart_due(true));
		let b=Budget{food_rate:571,..b};
		assert!(b.build_ahead(275));
		assert!(b.cart_due(true));
	}

	#[test]
	fn scale_with_output() {
		assert!(housing_goal(55,40,18,390)>65);
		assert!(housing_goal(55,2,7,390)<30);
		assert!(housing_goal(3,2,2,40)<=10);
		assert!(Budget{workers:67,seconds:2150,..Budget::default()}.screen()>=20);
	}
}

/// Late in the game a reserve of seed wood is more useful than new
/// workshops. A minute's worth of exhausted fields can otherwise wipe
/// out a whole district before the miners can replace it.
#[derive(Default,Debug)]
pub struct Harvest {
	pub workers:usize,
	pub idle:usize,
	pub farms:usize,
	pub soon:usize,
	pub prepaid:usize,
	pub food:u32,
	pub timber:u32,
	pub food_rate:u32,
	pub wood_rate:u32,
	pub gold_rate:u32,
	pub quote:u32,
	pub cost:u32,
}

impl Harvest {
	pub fn shortage(&self)->bool {
		if self.workers<65 || self.food>750 && self.food_rate>self.workers as u32*7 {return false;}
		let short=self.farms*5<self.workers*2 && self.food_rate<self.workers as u32*7;
		short || self.soon>self.prepaid+2 && self.food<400 || self.idle*6>=self.workers && self.food<395
	}

	pub fn seeds(&self)->usize {
		let expiring=self.soon.saturating_sub(self.prepaid);
		let limit=if self.shortage() {1+self.workers/65} else {1};
		expiring.min(limit).min(5)
	}

	pub fn imports(&self)->u32 {
		if !self.shortage() || self.quote==0 || self.workers<82 ||
			self.gold_rate<self.quote/2 || self.wood_rate>=self.workers as u32*3 {return 0;}
		let sow=self.seeds() as u32+if self.idle>=8 && self.farms*5<self.workers*2 {2} else {1};
		let need=(self.cost*sow+28).min(285);
		if self.timber+self.wood_rate/5<need {need} else {0}
	}
}

#[cfg(test)]
mod harvest_tests {
	use super::*;
	#[test]
	fn import_before_depletion() {
		let fields=Harvest{workers:220,farms:71,soon:6,prepaid:2,idle:33,food:171,timber:60,
			food_rate:700,wood_rate:110,gold_rate:390,quote:222,cost:60};
		assert!(fields.shortage());
		assert_eq!(fields.seeds(),4);
		assert!(fields.imports()>=200);
		assert_eq!(Harvest{wood_rate:790,..fields}.imports(),0);
		assert_eq!(Harvest{prepaid:8,..fields}.seeds(),0);
		assert!(!Harvest{food:1800,food_rate:2000,..fields}.shortage());
	}
}

#[cfg(test)]
#[test]
fn no_town_when_under_pressure() {
	for towns in 1..=4 {
		for workers in 14..86 {
			let b=Budget{workers,towns,schools:4,soldiers:35,food:500,wood:300,
				food_rate:390,wood_rate:450,gold_rate:200,wood_price:145,
				attacked:true,..Default::default()};
			assert!(!b.build_ahead(275));
			assert!(!b.cart_due(false));
			assert!(!b.cart_due(true));
		}
	}
}
