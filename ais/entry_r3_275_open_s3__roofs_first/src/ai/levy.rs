//! A conquered dry province can have more idle hands than there are
//! jobs in the entire kingdom. Sappers turn those hands into siege
//! infantry. Opportunistically reinforce a campaign or seize a weak
//! seat across the frontier. Release the survivors to work locally.
use super::{Ai, View, Out, NONE, TECH, near, gap, toward};
use aoe_sdk::{Tech, BuildingKind as B, UnitKind as U, EntityId, TileCoord,
	Order, Formation, distance_squared};

#[derive(Default)]
pub struct Levy {
	company: Option<Company>,
	pause: u64,
	pub look: Option<TileCoord>,
}

struct Company {
	target: EntityId,
	at: TileCoord,
	crew: Vec<EntityId>,
	expires: u64,
	moved: u64,
	attacked: u64,
}

impl Ai {
	pub fn equip_levy(&mut self, v:&View<'_>, o:&mut Out<'_>) {
		if v.done(B::Castle)==0 || o.bank.food<380 || o.bank.gold<205 ||
			!self.known.values().any(|k|k.kind==B::TownCenter && near(v.hold(k.at()),k.at(),116)) {return;}
		let tech=Tech::Sappers;
		if let Some(building)=self.desk(v,tech,1) && o.pay(v.tech_cost(tech)) {
			self.send(o,Order::Research{building,tech},"sappers",TECH,tech as u64);
			o.busy.insert(building);
		}
	}

	pub fn reserve_levy(&mut self, v:&View<'_>, o:&mut Out<'_>) {
		let Some(c)=self.levy.company.as_mut() else {return;};
		let now=v.now;
		c.crew.retain(|id|v.w.unit(*id).is_some_and(|u|u.mine && u.alive() && u.kind()==U::Villager));
		let done=v.w.building(c.target).is_some_and(|b|b.mine);
		if done || c.crew.len()<5 || now>c.expires || !self.known.contains_key(&c.target) {
			eprintln!("{}s sapper company dispersed, taken {} left {}",now,done,c.crew.len());
			self.levy.pause=now+if done {25} else {117};
			self.levy.company=None;
		} else {
			o.busy.extend(c.crew.iter().copied());
		}
	}

	fn call_levy(&mut self,v:&View<'_>,o:&Out<'_>)->Option<Company> {
		if v.count<85 || v.now<self.levy.pause || self.war.danger()>7. ||
			!self.due("muster sappers",v.now,22) {return None;}
		let idle:Vec<_>=v.v.iter().filter(|u|u.idle() && !o.busy.contains(&u.id())).collect();
		if idle.len()<20 {return None;}
		let trained=v.eco.has_researched(Tech::Sappers);
		let mut candidates=Vec::new();
		for b in &v.hostile {
			let at=b.center();
			let id=b.id();
			let Some(k)=self.known.get(&id) else {continue;};
			if b.kind()!=B::TownCenter || !b.complete() || !near(v.hold(at),at,120) ||
				!trained && (!k.weak || k.royal || !near(v.hold(at),at,49)) {continue;}
			let relief=v.men.iter().filter(|u|near(u.tile(),at,32)).take(22).count();
			let guard=v.foes.iter().filter(|e|self.armed(v,e) && near(e.tile(),at,21)).take(40).count();
			if guard>relief+2 || relief<10 && self.known.values().any(|h|h.kind==B::Castle && near(h.at(),at,15)) {continue;}
			let mut list=Vec::new();
			for u in &idle {
				let t=u.tile();
				if near(t,at,if trained {122} else {47}) {
					list.push((distance_squared(t,at),u.id(),t));
				}
			}
			let need=if k.weak {6} else if relief>=10 {13} else {23};
			if list.len()<need || idle.len()<need+10 {continue;}
			list.sort_unstable();
			let score=gap(list[need-1].2,at) as i32 - (relief as i32)*3 + (guard as i32)*4
				- if k.weak {65} else if k.royal {32} else {0};
			candidates.push((score,id,at,need,list));
		}
		candidates.sort_unstable_by_key(|x|(x.0,x.1));
		for (_,target,at,need,list) in candidates.into_iter().take(4) {
			let max=if need==6 {9} else {40};
			let crew:Vec<_>=list.iter().filter(|t|v.reach(t.2,at))
				.take(max.min(idle.len()-10)).map(|t|t.1).collect();
			if crew.len()<need {continue;}
			eprintln!("{}s {} hands march on {:?}",v.now,crew.len(),at);
			return Some(Company{target,at,crew,expires:v.now+245,moved:0,attacked:0});
		}
		None
	}

	pub fn levy(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		self.levy.look=None;
		if o.sent>79 {return;}
		let Some(mut c)=self.levy.company.take().or_else(||self.call_levy(v,o)) else {return;};
		let closest=c.crew.iter().filter_map(|id|v.w.unit(*id))
			.min_by_key(|u|distance_squared(u.tile(),c.at)).map_or(v.home,|u|u.tile());
		if near(closest,c.at,18) && v.now%8<=4 {self.levy.look=Some(c.at);}
		let seen=v.w.building(c.target).is_some_and(|b|b.visible && !b.mine);
		if seen && v.now>=c.attacked+4 {
			let units:Vec<_>=c.crew.iter().copied().filter(|id|v.w.unit(*id)
				.is_some_and(|u|u.state.attack_target!=Some(c.target))).collect();
			if !units.is_empty() {
				self.send(o,Order::AttackSelection{units,target:c.target},"sap",NONE,0);
			}
			c.attacked=v.now;
		} else if !seen && v.now>=c.moved+18 && v.now>=c.attacked+16 {
			let to=self.standable(v,toward(c.at,closest,3));
			let units:Vec<_>=c.crew.iter().copied().filter(|id|v.w.unit(*id)
				.is_some_and(|u|u.state.attack_target!=Some(c.target))).collect();
			if !units.is_empty() && let Ok(dest)=aoe_sdk::WorldPosition::from_tile_center(to) {
				self.send(o,Order::MoveSelection{units,to:dest,formation:Formation::Box,
					queued:false,attack_move:false},"workers march",super::GOAL,super::key(to));
			}
			c.moved=v.now;
		}
		self.levy.company=Some(c);
	}
}
