//! An incomplete town on the map is an observation problem. A scout
//! sent to a mill must look beyond it. Use the distribution of domestic
//! buildings and the edges of explored land to decide which gap to visit.
use super::{Ai, View, Out, near, fort, gap, key, GOAL, NONE};
use aoe_sdk::{TileCoord, EntityId, Unit, Order, Visibility, BuildingKind as B, PlayerId, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Recon {
	// Navigator state can still say Moving after minutes in one place.
	observers: BTreeMap<EntityId, (TileCoord, u64, u64)>,
	pub stranded: BTreeSet<EntityId>,
	stops: BTreeMap<EntityId, (TileCoord, TileCoord, u64, u64)>,
	visited: BTreeMap<TileCoord,u64>,
	pub focus: Option<TileCoord>,
	pub last_focus: u64,
	pub located: BTreeSet<PlayerId>,
}

#[derive(Default)]
struct Village {
	center: (i32,i32),
	weight: i32,
	places: Vec<TileCoord>,
}

impl Ai {
	/// One scout at the edge of town can pin the entire work force
	/// inside its shelter, even after it gives up an attack. Require
	/// consecutive sightings in the same patch of ground. Resume the
	/// alarm on movement, fighting, damage, or the arrival of support.
	pub fn check_lookouts(&mut self, v: &View<'_>) {
		let now = v.now;
		let r = &mut self.recon;
		r.stranded.clear();
		if now < 900 || v.foes.len() > 80 || now <= self.home_hit + 16 {
			r.observers.clear();
			return;
		}
		for e in &v.foes {
			if !e.state.can_auto_scout || !e.is_military() ||
				e.state.attack_target.is_some() || e.state.task == aoe_sdk::UnitTask::Attacking {
				continue;
			}
			let p = e.tile();
			if !v.districts.close_to_home(p, 22)
				|| v.foes.iter().any(|u| u.id() != e.id() && u.is_military() && near(u.tile(), p, 16))
				|| self.losses.iter().any(|(t, at)| now < t + 35 && near(*at, p, 15)) {
				continue;
			}
			let rec = r.observers.entry(e.id()).or_insert((p, now, now));
			if now > rec.2 + 5 || !near(rec.0, p, 2) {
				*rec = (p, now, now);
			}
			rec.2 = now;
			if now >= rec.1 + 18 {
				r.stranded.insert(e.id());
			}
		}
		r.observers.retain(|_, (_, _, t)| *t == now);
	}

	pub fn map_courts(&mut self, v:&View<'_>) {
		self.recon.focus=None;
		if v.now>1960 || !self.due("capitals",v.now,8) {return;}
		self.recon.stops.retain(|id,(_,_,t,_)|v.now<*t+6 && v.w.unit(*id).is_some_and(|u|u.mine && u.alive()));
		self.recon.visited.retain(|_,t|v.now<*t);
		self.recon.located.clear();
		for k in self.known.values() {
			if k.royal || k.kind==B::TownCenter && v.now<1220 {
				self.recon.located.insert(k.owner);
			}
		}
		let count=self.recon.located.len();
		// Keep looking for a second choice while the workshop operates.
		if v.castle() && count==0 && v.men.len()>=3 && self.war.danger()<2. {
			self.patrol.requested=2;
		}
	}

	pub fn scout_courts(&mut self, v:&View<'_>,o:&mut Out<'_>,scout:&Unit)->bool {
		let now=v.now;
		let id=scout.id();
		let from=scout.tile();
		if now<270 || now>1750 {return false;}
		if self.recon.located.len()>=3 {return false;}
		if v.foes.iter().any(|e| self.armed(v,e) && near(e.tile(),from,7)) || self.covered(from,9) {
			self.recon.stops.remove(&id);
			return false;
		}
		if let Some((goal,last,until,changed))=self.recon.stops.get_mut(&id) {
			if !near(from,*last,3) { *last=from; *changed=now; }
			if now<*until && !scout.idle() && now<*changed+14 && !near(from,*goal,4)
				&& v.w.visibility(*goal)!=Visibility::Visible {
				if near(from,*goal,22) {self.recon.focus=Some(from);}
				return true;
			}
		}
		self.recon.stops.remove(&id);
		let mut towns:BTreeMap<PlayerId,Village>=BTreeMap::new();
		for k in self.known.values() {
			let at=k.at();
			if !near(at,from,95) || self.recon.located.contains(&k.owner) || self.conquered.contains(&k.owner) {
				continue;
			}
			let weight=match k.kind {
				B::House | B::Market | B::Blacksmith | B::Barracks => 5,
				B::Farm | B::Mill => 3,
				B::MiningCamp | B::LumberCamp => 1,
				_=>continue,
			};
			let g=towns.entry(k.owner).or_default();
			if g.places.len()>=24 {continue;}
			g.center.0+=at.x*weight;
			g.center.1+=at.y*weight;
			g.weight+=weight;
			g.places.push(at);
		}
		let mut best=None;
		let (w,h)=v.w.map_size();
		let mut consider=|p:TileCoord,extra:i32|{
			if p.x<3 || p.x>=w-3 || p.y<3 || p.y>=h-3 || self.banned(GOAL,key(p))
				|| v.w.visibility(p)!=Visibility::Unexplored || self.covered(p,12)
				|| self.recon.stops.values().any(|(t,_,_,_)|near(p,*t,17))
				|| self.recon.visited.keys().any(|t|near(p,*t,7)) {return;}
			let d=gap(from,p) as i32;
			let home=gap(v.home,p) as i32;
			if home>170 {return;}
			let rank=d + extra + (home-115).max(0);
			let item=(rank,p);
			if best.is_none_or(|old|item<old) {best=Some(item);}
		};
		for g in towns.values() {
			let c=TileCoord::new(g.center.0/g.weight,g.center.1/g.weight);
			for y in -4..=4 {
				for x in -4..=4 {
					let p=TileCoord::new(c.x+x*4,c.y+y*4);
					let support=g.places.iter().filter(|t|near(p,**t,12)).take(6).count() as i32;
					let shift=(distance_squared(p,c) as f64).sqrt() as i32;
					consider(p,shift*2-support*6-g.weight.min(35));
				}
			}
		}
		// Once the first town has been mapped, leave it and search
		// around the next sector. Extra scouts search in opposite arcs.
		if !self.recon.located.is_empty() && w>=230 {
			for y in -7..=7 {
				for x in -7..=7 {
					let p=TileCoord::new(v.home.x+x*17,v.home.y+y*17);
					let r=gap(p,v.home) as i32;
					if !(57..=134).contains(&r) {continue;}
					if self.known.values().any(|k|k.kind==B::TownCenter && near(k.at(),p,42)) {continue;}
					consider(p,37+(r-82).abs());
				}
			}
		}
		let Some((_,to))=best else {return false;};
		let until=now+(gap(from,to) as u64*2).min(130)+20;
		self.recon.visited.insert(to,now+185);
		self.recon.stops.insert(id,(to,from,until,now));
		if near(from,to,24) {self.recon.focus=Some(from);}
		self.send(o,Order::Move{unit:id,to},"locate",GOAL,key(to));
		true
	}

	// One of the stewards can hold the primary town if the King
	// moves into the Castle. With cap zero he leaves labour to us.
	pub fn constable(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		use aoe_sdk::UnitKind as U;
		if !v.castle() || v.now<980 || v.towns.len()<2 || self.work.growth>=260 ||
			!self.due("constable",v.now,24) {return;}
		let officers=v.w.my_units(Some(U::Steward));
		for u in officers.into_iter().filter(|u|u.idle() || near(u.tile(),v.home,25)).take(2) {
			let choice=v.b.iter().filter(|b|b.kind()==B::TownCenter && b.complete()
				&& usize::from(b.garrison_capacity())>b.garrison().len()+1
				&& !b.garrison().iter().any(|g|matches!(g.kind,U::King|U::Steward|U::Governor))
				&& v.reach(u.tile(),b.center()) && near(u.tile(),b.center(),61))
				.min_by_key(|b|{
					let at=b.center();
					let d=gap(u.tile(),at) as i32;
					let enemies=self.known.values().filter(|k|fort(k.kind))
						.map(|k|gap(k.at(),at) as i32).min().unwrap_or(90);
					(d+enemies.min(90)/2 - if near(at,v.home,4) {20}else{0}, b.id())
				});
			if let Some(b)=choice {
				self.send(o,Order::StewardSettings{unit:u.id(),weights:[50,25,20,5],cap:0,training:false},"seal",NONE,0);
				self.send(o,Order::Garrison{unit:u.id(),building:b.id()},"seal",NONE,0);
			}
		}
	}
}
