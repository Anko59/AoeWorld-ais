//! Test a potential early offensive before ordering the main army out.
//! The normal campaign still applies if no target passes these checks.
#[derive(Clone,Copy,Debug,Default)]
pub struct Opportunity {
	pub distance:u32,
	pub sight_age:u64,
	pub ahead:bool,
	pub behind:bool,
	pub damaged:bool,
	pub royal:bool,
	pub solitary:bool,
	pub defended:bool,
	pub men:usize,
	pub swords:usize,
	pub engines:usize,
	pub monks:usize,
	pub strength:f64,
	pub opposition:f64,
	pub upgraded:bool,
	pub champion:bool,
}

impl Opportunity {
	pub fn bid(self)->Option<i32> {
		if self.distance>111 || self.behind || self.defended || self.men<17 {return None;}
		let falling=self.damaged && self.sight_age<=24;
		let advantage=self.ahead && self.sight_age<=164;
		if !falling && !(advantage && (self.solitary || self.royal)
			|| self.champion && self.solitary && self.sight_age<=81 && self.engines>=2) {
			return None;
		}
		let cost=if falling {17} else if advantage && self.engines>=1 {25} else {32};
		let leaving=self.men.saturating_sub(5);
		let force=self.strength - 4.0 + self.monks.min(5) as f64 * 0.8;
		if self.men<cost || self.swords<if falling {9} else {15} ||
			force<self.opposition*2.15+if falling {5.} else {11.} ||
			force<0.7*leaving as f64 {return None;}
		if !falling && (!self.upgraded ||
			self.engines==0 && (self.swords<27 || self.monks<3)) {return None;}
		if self.distance>78 && !self.royal && !self.solitary || self.distance>90 && self.men<30 {
			return None;
		}
		Some(self.distance as i32 + (self.opposition*3.0) as i32 -
			45*i32::from(falling) - 21*i32::from(self.royal) - 18*i32::from(self.solitary))
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	fn window()->Opportunity {
		Opportunity{distance:58,sight_age:43,ahead:true,solitary:true,men:29,
			swords:22,engines:1,monks:3,strength:31.,opposition:5.,upgraded:true,
			..Opportunity::default()}
	}
	#[test]
	fn credible_attack() {
		let w=window();
		assert!(w.bid().is_some());
		assert!(Opportunity{sight_age:180,..w}.bid().is_none());
		assert!(Opportunity{opposition:13.,..w}.bid().is_none());
		assert!(Opportunity{distance:105,..w}.bid().is_none());
		assert!(Opportunity{engines:0,..w}.bid().is_none());
		assert!(Opportunity{defended:true,..w}.bid().is_none());
	}
	#[test]
	fn take_a_falling_seat() {
		let w=Opportunity{ahead:false,sight_age:20,damaged:true,men:19,
			engines:0,swords:12,strength:19.,opposition:2.,..window()};
		assert!(w.bid().is_some());
		assert!(Opportunity{behind:true,..w}.bid().is_none());
		assert!(Opportunity{sight_age:28,..w}.bid().is_none());
	}
}
