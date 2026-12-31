//! Castle sorties. A charge against a full Town Center must get
//! several Petards there at once. Stay clear of autonomous targeting,
//! assemble on our side, turn past the front, then attack the seat
//! itself without stopping to fight intervening units or buildings.
use super::{Ai, View, Out, NONE, near, fort, gap, toward, court};
use aoe_sdk::{BuildingKind as B, UnitKind as U, EntityId, TileCoord, PlayerId, Order,
			  CombatStance, Formation, distance_squared, Visibility};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Powder {
	assigned: BTreeSet<EntityId>,
	waiting: BTreeSet<EntityId>,
	muster: Option<TileCoord>,
	raids: Vec<Sortie>,
	spent: BTreeMap<EntityId, u64>,
	pub focus: Option<TileCoord>,
	pub launched: u32,
	pub taken: u32,
	failed: u32,
}

impl Powder {
	pub fn targets(&self) -> impl Iterator<Item=PlayerId> + '_ {
		self.raids.iter().map(|r|r.foe)
	}
}

struct Sortie {
	target: EntityId,
	foe: PlayerId,
	at: TileCoord,
	via: Option<TileCoord>,
	crew: Vec<EntityId>,
	start: u64,
	best: i32,
	advanced: u64,
	told: u64,
	charge: bool,
}

fn average(v: &View<'_>, ids: &[EntityId]) -> Option<TileCoord> {
	let (mut x, mut y, mut n)=(0,0,0);
	for id in ids {
		if let Some(u)=v.w.unit(*id) {
			let at=u.tile();
			x+=at.x;
			y+=at.y;
			n+=1;
		}
	}
	(n>0).then(|| TileCoord::new(x/n,y/n))
}

fn dist_line(a:TileCoord, b:TileCoord, p:TileCoord) -> f64 {
	let (x,y)=(f64::from(b.x-a.x),f64::from(b.y-a.y));
	let (px,py)=(f64::from(p.x-a.x),f64::from(p.y-a.y));
	let f=((px*x+py*y)/(x*x+y*y).max(1.)).clamp(0.,1.);
	((px-f*x).powi(2)+(py-f*y).powi(2)).sqrt()
}

impl Ai {
	// When possible store a complete second round for a rich kingdom.
	// Avoid re-buying raiders after two failed expeditions on a quiet
	// frontier. An army must then advance before another attempt.
	pub fn magazine(&mut self, v:&View<'_>, o:&mut Out<'_>, first:bool) {
		if v.done(B::Castle)==0 || v.eco.state.food_upkeep_shortage || o.sent>51
			|| v.eco.free_population()==0 || self.powder.failed>=2 && v.men.len()<80
			|| !v.options(B::Castle).contains(&U::Petard) {return;}
		if !self.known.values().any(|k| k.kind==B::TownCenter &&
			near(k.at(),v.hold(k.at()),185) && !k.weak) {return;}
		let ahead = v.b.iter().filter(|b|b.kind()==B::Castle)
			.map(|b|b.state.queued_units().filter(|k|*k==U::Petard).count()).sum::<usize>();
		let mut stored = v.charges.len() + ahead;
		let size = if first {8} else if v.men.len()>=160 {17} else {8};
		if first && (self.powder.launched>0 || v.men.len()<4 || self.war.danger()>3.5 ||
			v.now>2180 || v.eco.state.recent_deliveries[0]<260 && o.bank.food<230) {return;}
		if !first && (v.men.len()<43 && self.powder.launched>0 || self.powder.failed>=3
			|| self.powder.launched==0 && v.men.len()<4 && v.now>1900 && self.war.danger()>0.) {return;}
		let cost = v.unit_cost(U::Petard);
		for b in v.b.iter().filter(|b|b.kind()==B::Castle && b.idle()) {
			if stored>=size || o.busy.contains(&b.id()) {continue;}
			let scarce = self.war.danger()>7.;
			let food=if first {0} else if scarce {275} else {135};
			let gold=if first {0} else if scarce {130} else {35};
			if o.bank.food<food+cost.food || o.bank.gold<gold+cost.gold || !o.pay(cost) {
				if first && v.eco.state.recent_deliveries[2]>=55 {o.save(cost);}
				break;
			}
			stored+=1;
			self.send(o,Order::Train{building:b.id(),kind:U::Petard},"petard",NONE,0);
			o.busy.insert(b.id());
		}
	}

	fn powder_target(&self,v:&View<'_>,from:TileCoord,count:usize)
		->Option<(EntityId,PlayerId,TileCoord,usize)> {
		let mut best=Vec::new();
		for b in &v.hostile {
			let id=b.id();
			let at=b.center();
			if b.kind()!=B::TownCenter || !court::seat(b) || self.powder.spent.contains_key(&id)
				|| self.powder.raids.iter().any(|r|r.target==id) || self.conquered.contains(&b.owner())
				|| !self.known.contains_key(&id) || !near(at,from,206) {continue;}
			let hp=usize::from(b.state.hp);
			let held=self.watch.likely(b.owner(),id) || self.known.get(&id).is_some_and(|k|k.royal);
			let d=gap(from,at) as i32;
			let help=v.men.iter().filter(|u|near(u.tile(),at,28)).take(15).count();
			let guards=v.foes.iter().filter(|e| self.armed(v,e) && near(e.tile(),at,19)).take(32).count();
			let fortress=self.known.values().filter(|k|k.kind==B::Castle && near(k.at(),at,13)).count();
			let weak=hp*2<=usize::from(b.state.max_hp);
			// Budget for full resistance at the original court. Other
			// towns generally yield at half health. Bring spares for
			// defenders and the volleys on the approach.
			let need=if weak && !held {2} else if held {hp.div_ceil(480)+2}
				else {hp.div_ceil(830)+2};
			let need=(need+usize::from(guards>=3)+fortress.min(2)).min(10);
			let quorum=if v.now<1930 && fortress==0 && guards<=help+1 && d<=130 {7} else {8};
			if self.powder.launched==0 && !weak && count<quorum {continue;}
			if count<need && count<quorum {continue;}
			let cost=d + (d-105).max(0)/2 + fortress as i32*65
				+ (guards.saturating_sub(help) as i32)*5 - if held {75} else {0}
				- if self.watch.likely(b.owner(),id) {55}else{0}
				- if weak {18}else{0} - (help as i32*2);
			best.push((cost,id,b.owner(),at,if held || self.powder.launched==0 {count.min(9)}else{need.min(count)}));
		}
		best.sort_unstable();
		best.into_iter().take(7).find(|p|v.reach(from,p.3)).map(|(_,id,foe,t,n)|(id,foe,t,n))
	}

	// Sample flank approaches. Let sight of towers and exposed
	// defenders justify a detour, favour known passable terrain.
	fn powder_route(&self,v:&View<'_>,from:TileCoord,at:TileCoord)->Option<TileCoord> {
		let d=gap(from,at);
		if d<30. {return None;}
		let mut points=Vec::new();
		for k in self.known.values().filter(|k|fort(k.kind) && k.at()!=at && near(k.at(),at,d as i32+12)) {
			points.push((k.at(),if k.kind==B::Castle {7}else{4},14));
		}
		for u in v.foes.iter().filter(|e| self.armed(v,e) && near(e.tile(),at,d as i32)).take(70) {
			points.push((u.tile(),1,12));
		}
		let danger=|p| points.iter().map(|&(q,w,r)| {
			(r - dist_line(from,p,q).min(dist_line(p,at,q)) as i32).max(0)*w
		}).sum::<i32>();
		// The natural approach is where most armies rally. Arrive
		// from the other side of a town whenever geography permits.
		let guard = toward(at,from,11);
		let bias = |p| if d>52. && v.now<2350 {
			(14 - dist_line(p,at,guard) as i32).max(0)*5
		} else {0};
		let direct=d as i32+danger(from)+bias(from);
		let mut best=(direct,None);
		let (w,h)=v.w.map_size();
		for ahead in [-6,13,35] {
		let m=toward(at,from,ahead);
		for offset in [-18,18,-28,28] {
			let t=TileCoord::new(m.x+((at.y-from.y)*offset) / d.max(1.) as i32,
				m.y-((at.x-from.x)*offset)/d.max(1.) as i32);
			if t.x<3 || t.x>=w-3 || t.y<3 || t.y>=h-3 || v.w.known_water(t) {continue;}
			let penalty = if v.w.visibility(t)==Visibility::Unexplored {9} else {0};
			let score=(gap(from,t)+gap(t,at)) as i32 + danger(t)+penalty+4+bias(t);
			if score<best.0 {
				let p=self.standable(v,t);
				if v.walk(from,p) && v.reach(p,at) {best=(score,Some(p));}
			}
		}
		}
		best.1
	}

	pub fn sorties(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		self.powder.focus=None;
		if v.charges.is_empty() && self.powder.raids.is_empty() {return;}
		let now=v.now;
		self.powder.spent.retain(|_,t| *t>now);
		let alive=|id:&EntityId|v.w.unit(*id).is_some_and(|u|u.mine && u.alive() && u.kind()==U::Petard);
		self.powder.assigned.retain(alive);
		self.powder.waiting.retain(alive);
		let mut fresh=Vec::new();
		for u in &v.charges {
			if self.powder.assigned.insert(u.id()) {
				self.powder.waiting.insert(u.id());
				fresh.push(u.id());
			}
		}
		if !fresh.is_empty() {
			self.send(o,Order::SetStance{units:fresh,stance:CombatStance::NoAttack},"fuse",NONE,0);
		}
		let mut raids=std::mem::take(&mut self.powder.raids);
		raids.retain_mut(|r|{
			r.crew.retain(alive);
			let held=v.w.building(r.target);
			let success=held.as_ref().is_some_and(|b|b.mine);
			if success || held.as_ref().is_some_and(|b| b.owner()!=r.foe) || self.conquered.contains(&r.foe)
				|| r.crew.is_empty() || now>r.start+355 || now>r.advanced+58
				|| !self.known.contains_key(&r.target) && now>r.start+10 {
				self.powder.spent.insert(r.target,now+if success {20}else{220});
				self.powder.waiting.extend(r.crew.iter().copied());
				if success {
					self.powder.taken+=1;
					self.powder.failed=0;
				} else {
					self.powder.failed+=1;
				}
				eprintln!("{}s sortie {:?} done, ours {} left {}",now,r.target,success,r.crew.len());
				return false;
			}
			if o.sent>84 {return true;}
			let Some(centre)=average(v,&r.crew) else {return false;};
			let near_wall=r.crew.iter().filter_map(|id|v.w.unit(*id)).any(|u|near(u.tile(),r.at,8));
			if r.via.is_some_and(|p|near(centre,p,6) || near_wall || now>r.start+160) {
				r.via=None;
				r.best=500;
				r.told=0;
			}
			let dest=r.via.unwrap_or(r.at);
			let d=gap(centre,dest) as i32;
			if d+2<r.best {
				r.best=d;
				r.advanced=now;
			}
			let visible=held.as_ref().is_some_and(|b|b.visible && !b.mine);
			// The camera is shared with the campaigns. Even with
			// troops at the door, our memory can still say invisible.
			if r.via.is_none() && d<=28 {self.powder.focus=Some(r.at);}
			if r.via.is_none() && (visible && d<=31 || d<=7 || near_wall || r.charge) {
				let units:Vec<_>=r.crew.iter().copied().filter(|id|v.w.unit(*id)
					.is_some_and(|u|u.state.attack_target!=Some(r.target))).collect();
				if !units.is_empty() && (!r.charge || now>=r.told+2) {
					if !r.charge {
						self.send(o,Order::SetStance{units:units.clone(),stance:CombatStance::Aggressive},"fire",NONE,0);
					}
					self.send(o,Order::AttackSelection{units,target:r.target},"detonate",NONE,0);
					r.charge=true;
					r.told=now;
				}
			} else if r.told==0 || now>=r.told+42 || (now>=r.told+8 &&
				r.crew.iter().any(|id|v.w.unit(*id).is_some_and(|u|u.idle()))) {
				let to=if r.via.is_none() {self.standable(v,toward(dest,centre,3))} else {dest};
				self.send(o,Order::FormationMove{units:r.crew.clone(),to,formation:Formation::Box,
					queued:false,attack_move:false},"approach",NONE,0);
				r.told=now;
			}
			true
		});
		self.powder.raids=raids;
		if self.powder.waiting.is_empty() || o.sent>80 || !self.due("muster powder",now,6) {return;}
		let mut ids:Vec<_>=self.powder.waiting.iter().copied().collect();
		let base=v.b.iter().filter(|b|b.kind()==B::Castle && b.complete())
			.min_by_key(|b|(distance_squared(b.center(),self.war.front().unwrap_or(v.home)), b.id()))
			.map_or(v.home,|b|b.center());
		if self.powder.muster.is_none_or(|t|!near(t,base,14)) {
			let at=self.war.front().map_or(base,|t|toward(base,t,5));
			self.powder.muster=Some(self.standable(v,at));
		}
		let mut post=self.powder.muster.unwrap_or(base);
		if self.banned(super::GOAL,super::key(post)) {
			post=self.standable(v,post);
			self.powder.muster=Some(post);
		}
		let mut remote=Vec::new();
		ids.retain(|id|{
			let Some(u)=v.w.unit(*id) else {return false};
			if near(u.tile(),post,12) {true} else {
				if u.idle() || now%36<6 {remote.push(*id);}
				false
			}
		});
		if !remote.is_empty() {
			self.send(o,Order::FormationMove{units:remote,to:post,formation:Formation::Box,
				queued:false,attack_move:false},"bring powder",NONE,0);
		}
		if ids.len()<2 || self.powder.raids.len()>=3 {return;}
		let Some((target,foe,at,count))=self.powder_target(v,post,ids.len()) else {return};
		ids.sort_unstable_by_key(|&id|v.w.unit(id).map(|u| (distance_squared(u.tile(),post),id)));
		ids.truncate(count);
		for id in &ids {self.powder.waiting.remove(id);}
		let via=self.powder_route(v,post,at);
		eprintln!("{}s {} Petards to {:?} from {:?} by {:?}",now,ids.len(),at,post,via);
		self.powder.launched+=1;
		self.powder.raids.push(Sortie{target,foe,at,via,crew:ids,start:now,best:500,
			advanced:now,told:0,charge:false});
	}
}
