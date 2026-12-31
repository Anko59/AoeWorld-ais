//! Field batteries. Direct the guns to fire across several enemies,
//! distribute volleys, and get out of minimum range when overrun.
use super::{Ai, View, Out, NONE, GOAL, key, near, toward, trajectory::Mark};
use aoe_sdk::{EntityId, Unit, UnitKind as U, Order, Tech, WorldPosition};
use std::collections::BTreeMap;

pub fn bolt(k: U) -> bool {
	matches!(k, U::Scorpion | U::HeavyScorpion)
}

#[derive(Default)]
pub struct Battery {
	cursor: usize,
	last: BTreeMap<EntityId, (EntityId, u64)>,
	withdraw: BTreeMap<EntityId,u64>,
	motion: BTreeMap<EntityId,(WorldPosition,u64)>,
}

struct Target<'a> {
	unit:&'a Unit,
	mark:Mark,
	melee:bool,
}

impl Ai {
	pub fn shoot(&mut self, v: &View<'_>, o: &mut Out<'_>) {
		if v.foes.is_empty() || v.men.is_empty() || o.sent >= 94 {return;}
		let guns: Vec<_> = v.men.iter().filter(|u| bolt(u.kind())).collect();
		if guns.is_empty() {return;}
		if self.due("clean gunners", v.now, 24) {
			self.battery.last.retain(|_, t| v.now < t.1 + 16);
			self.battery.motion.retain(|_,t|v.now<t.1+8);
			self.battery.withdraw.retain(|_,t|v.now<*t+12);
		}
		let optics=v.eco.has_researched(Tech::Ballistics);
		let mut targets: BTreeMap<(i32, i32), Vec<Target>> = BTreeMap::new();
		for e in &v.foes {
			if !(e.is_military() || matches!(e.kind(), U::King | U::Villager | U::Monk)) {
				continue;
			}
			let t=e.tile();
			let a=e.position();
			let hp=i32::from(e.state.hp);
			let value=match e.kind() {
				U::King=>1600,
				U::Monk=>140,
				U::Villager=>22,
				U::Petard=>160,
				U::Scorpion|U::HeavyScorpion=>105,
				U::BatteringRam|U::CappedRam|U::SiegeRam=>5,
				_ if e.state.attack_target.is_some()=>56,
				_ if e.state.moving && !optics=>26,
				_=>39,
			};
			let mut mark=Mark{hp,value:value+if hp<=12 {17} else {0},..Default::default()};
			if let Some((old,time))=self.battery.motion.insert(e.id(),(a,v.now))
				&& e.state.moving && v.now<=time+4 && time<v.now {
				let scale=0.85/(1024.*(v.now-time) as f64);
				mark.dx=(scale*f64::from(a.x-old.x)).clamp(-1.3,1.3);
				mark.dy=(scale*f64::from(a.y-old.y)).clamp(-1.3,1.3);
			}
			let melee=!self.of(e.kind()).ranged && e.is_military() && !self.of(e.kind()).siege;
			targets.entry((t.x/10,t.y/10)).or_default().push(Target{unit:e,mark,melee});
		}
		let mut volley:BTreeMap<EntityId,Vec<EntityId>>=BTreeMap::new();
		let mut focus=BTreeMap::<EntityId,i32>::new();
		let count=guns.len();
		// Siege Engineers adds range to artillery, not Scorpions.
		let mut aims=Vec::with_capacity(64);
		let mut ids=Vec::with_capacity(64);
		let start=self.battery.cursor%count;
		let mut moving=0;
		for u in guns.iter().cycle().skip(start).take(count.min(64)) {
			self.battery.cursor+=1;
			if o.busy.contains(&u.id()) {continue;}
			if self.battery.withdraw.get(&u.id()).is_some_and(|t|v.now<t+4) {continue;}
			if self.battery.last.get(&u.id()).is_some_and(|(id,t)|v.now<t+4 &&
				u.state.attack_target==Some(*id)) {
				continue;
			}
			let c=u.tile();
			let p=u.position();
			aims.clear();
			ids.clear();
			let mut worst=None;
			let mut close=0;
			let mut danger=6.25;
			'zone: for y in c.y/10-1..=c.y/10+1 {
				for x in c.x/10-1..=c.x/10+1 {
					let Some(local)=targets.get(&(x,y)) else {continue;};
					for target in local {
						let q=target.unit.position();
						let mut m=target.mark;
						m.x=f64::from(q.x-p.x)/1024.;
						m.y=f64::from(q.y-p.y)/1024.;
						let d=m.distance2();
						if d>70. {continue;}
						if target.melee && d<8. {
							close+=1;
							if d<danger {danger=d; worst=Some(target.unit.tile());}
						}
						aims.push(m);
						ids.push(target.unit.id());
						if aims.len()>=64 {break 'zone;}
					}
				}
			}
			if aims.is_empty() {continue;}
			let mut best=None;
			for (&aim,&id) in aims.iter().zip(&ids) {
				if !(4.0..=49.).contains(&aim.distance2()) {continue;}
				let fire=u.state.attack_target==Some(id);
				let aimed=focus.get(&id).copied().unwrap_or(0);
				let penalty=if aimed>=aim.hp {80} else {aimed/4};
				let score=aim.score(&aims,optics)+if fire {29} else {0}-penalty;
				best=best.max(Some((score,id)));
			}
			if let Some(enemy)=worst && moving<4 && o.sent+volley.len()<92 &&
				best.is_none_or(|(s,_)|s<108) && (close>=2 || danger<3.0) &&
				self.battery.withdraw.get(&u.id()).is_none_or(|t|v.now>=t+9) {
				let home=v.hold(c);
				let away=if c==enemy {toward(c,home,5)} else {toward(c,enemy,-5)};
				let behind=if near(away,home,15) || v.men.iter().any(|m|near(m.tile(),away,4)
					&& !self.of(m.kind()).ranged) {away} else {toward(c,home,6)};
				let to=self.standable(v,behind);
				if !near(to,enemy,3) && v.walk(c,to) {
					self.battery.withdraw.insert(u.id(),v.now);
					self.send(o,Order::Move{unit:u.id(),to},"reposition",GOAL,key(to));
					moving+=1;
					continue;
				}
			}
			if let Some((score,target))=best {
				*focus.entry(target).or_default()+=if u.kind()==U::HeavyScorpion {14} else {10};
				if u.state.attack_target!=Some(target) && (score>=65 || u.state.attack_target.is_none()) {
					volley.entry(target).or_default().push(u.id());
					if volley.len()>=16 || o.sent+volley.len()>=95 {break;}
				}
			}
		}
		for (target, units) in volley {
			for id in &units {self.battery.last.insert(*id,(target,v.now));}
			self.send(o,Order::AttackSelection{units,target},"enfilade",NONE,0);
		}
	}
}
