//! Positions in tiles relative to the Scorpion. Score an entire line
//! of fire, with a second estimate for moving units at impact time.
#[derive(Clone,Copy,Default)]
pub struct Mark {
	pub x:f64,
	pub y:f64,
	pub dx:f64,
	pub dy:f64,
	pub value:i32,
	pub hp:i32,
}

impl Mark {
	pub fn distance2(self)->f64 {self.x*self.x+self.y*self.y}

	// The bolt continues one tile past the point of aim. Count
	// incidental hits inside its 0.3 tile radius, including end caps.
	fn line(self,x:f64,y:f64,length:f64)->bool {
		let along=(self.x*x+self.y*y)/length;
		if along<0. {return self.distance2()<=0.089;}
		if along>length+1. {
			let f=1.+1./length;
			return (self.x-f*x).powi(2)+(self.y-f*y).powi(2)<=0.089;
		}
		(self.x*y-self.y*x).abs()<=0.299*length
	}

	fn lead(mut self)->Self {
		self.x+=self.dx;
		self.y+=self.dy;
		self
	}

	pub fn score(self,targets:&[Self],ballistics:bool)->i32 {
		let aim=if ballistics {self.lead()} else {self};
		let length=aim.distance2().sqrt().max(0.01);
		let mut weight=0;
		for &p in targets {
			let direct=p.line(aim.x,aim.y,length);
			if p.dx==0. && p.dy==0. {
				if direct {weight+=p.value;}
			} else {
				if direct {weight+=p.value*2/5;}
				if p.lead().line(aim.x,aim.y,length) {weight+=p.value*3/5;}
			}
		}
		weight+self.value/3
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	fn mark(x:f64,y:f64)->Mark {Mark{x,y,value:30,hp:40,..Default::default()}}
	#[test]
	fn follow_the_rank() {
		let column=[mark(2.,0.),mark(5.,0.2),mark(6.,0.),mark(7.,0.),mark(6.,2.)];
		assert!(column[2].score(&column,false)>column[0].score(&column,false));
		assert_eq!(column[2].score(&column,false),130);
		assert_eq!(column[4].score(&column,false),40);
	}
	#[test]
	fn crossed_at_impact() {
		let moving=Mark{dy:0.8,..mark(6.,0.)};
		let army=[moving,mark(3.,0.4),mark(5.,0.7)];
		assert!(moving.score(&army,true)>moving.score(&army,false));
		assert!(!mark(-2.,0.).line(5.,0.,5.));
		assert!(!mark(6.,0.31).line(5.,0.,5.));
		assert!(mark(6.1,0.).line(5.,0.,5.));
	}
}

#[cfg(test)]
#[test]
fn moving_formation() {
	let mut marks=[Mark::default();64];
	for i in 0..64 {
		for (j,m) in marks.iter_mut().enumerate() {
			m.x=(j%8) as f64*0.68+0.9;
			m.y=(j/8) as f64*0.8-3.1+(i as f64/80.);
			m.value=56;
			m.dx=0.1;
			m.dy=-0.16;
		}
		// A full formation should offer a shot through several ranks.
		let best=marks.iter().filter(|m|(4.0..=49.).contains(&m.distance2()))
			.map(|m|m.score(&marks,i%2==0)).max().unwrap_or(0);
		assert!(best>4*56);
	}
}
