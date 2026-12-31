//! A narrow mission for the first trained troops. An exposed King
//! brings his kingdom with him. Have the scout look for that King,
//! remember him between camera changes and approach from his side of
//! the town. A sighting in transit expires much sooner than a camp.
use super::{Ai, View, Out, near, key, gap, toward, Age, B, U, GOAL, NONE};
use aoe_sdk::{DiplomaticStance, EntityId, PlayerId, TileCoord, Unit, Order,
	Formation, Tech, distance_squared};
use std::collections::{BTreeMap,BTreeSet};

#[derive(Default)]
pub struct Outriders {
	reports:BTreeMap<PlayerId,Sighting>,
	visited:BTreeMap<EntityId,u64>,
	inspect:Option<(EntityId,u64)>,
	pub sortie:Option<Sortie>,
	pub quarry:Option<PlayerId>,
	rest:u64,
	pub watching:Option<(TileCoord,u64)>,
	early:Option<(PlayerId,u64,TileCoord)>,
	recruited:usize,
}

#[derive(Clone,Copy)]
struct Sighting {
	tile:TileCoord,
	first:u64,
	origin:TileCoord,
	last:u64,
	stopped:bool,
	id:EntityId,
}

pub struct Sortie {
	owner:PlayerId,
	pub members:BTreeSet<EntityId>,
	pub at:TileCoord,
	approach:TileCoord,
	bend:Option<TileCoord>,
	until:u64,
	next:u64,
	gathered:bool,
	charge:u64,
	target:EntityId,
}

impl Ai {
	pub fn report_kings(&mut self,v:&View<'_>) {
		let w=&mut self.outriders;
		for king in v.foes.iter().filter(|e|e.kind()==U::King) {
			let at=king.tile();
			// Compare with the first fix, not the previous one. A King
			// walking one tile every turn would otherwise look stationary.
			let (first,origin)=w.reports.get(&king.owner())
				.filter(|s|near(at,s.origin,2)).map_or((v.now,at),|s|(s.first,s.origin));
			w.reports.insert(king.owner(),Sighting{tile:at, first,origin,last:v.now,
				stopped:king.idle(),id:king.id()});
		}
		let dip=v.w.diplomacy();
		w.reports.retain(|p,s| {
			let stationary=s.stopped || s.last>=s.first+8;
			let young=v.now<2400 && stationary;
			v.now<=s.last+if young {490} else if stationary {105} else {30}
			  && !self.conquered.contains(p)
			  && dip.is_none_or(|d| d.stance(*p)==DiplomaticStance::Enemy && d.truce_seconds(*p)==0)
		});
		w.quarry=w.sortie.as_ref().map(|s|s.owner).or_else(||
			w.reports.iter()
				.filter(|(_,r)|near(r.tile,v.hold(r.tile),130))
				.min_by_key(|(p,r)|(gap(r.tile,v.hold(r.tile)) as u64+(v.now-r.last)/5,**p))
				.map(|(p,_)|*p));
	}

	/// One circuit, then seek another town. Walk just outside arrow
	/// range and look across the courtyard, including the exit tiles.
	pub fn inspect_town(&mut self,v:&View<'_>,o:&mut Out<'_>,u:&Unit) -> bool {
		if v.now<210 || v.now>2220 {return false;}
		let from=u.tile();
		if self.covered(from,8) || v.foes.iter().any(|e|self.armed(v,e)&&near(from,e.tile(),10)) {
			return false;
		}
		if let Some((id,t))=self.outriders.inspect {
			if v.now>t+49 || !self.known.contains_key(&id) || u.health()<0.45
				|| self.known.get(&id).is_some_and(|k|self.outriders.reports.contains_key(&k.owner)) {
				self.outriders.visited.insert(id,v.now+430);
				self.outriders.inspect=None;
			}
		}
		if self.outriders.inspect.is_none() && self.due("next court",v.now,9) {
			let town=self.known.iter()
				.filter(|(id,k)|k.kind==B::TownCenter && near(k.at(),from,46)
					&& self.outriders.visited.get(id).is_none_or(|&t|t<=v.now)
					&& !self.outriders.reports.contains_key(&k.owner))
				.min_by_key(|(id,k)|(distance_squared(k.at(),from),**id)).map(|(id,_)|*id);
			if let Some(id)=town {
				self.outriders.inspect=Some((id,v.now));
			}
		}
		let Some((id,since))=self.outriders.inspect else {return false;};
		let Some(town)=self.known.get(&id) else{return false;};
		let centre=town.at();
		let exit=TileCoord::new(centre.x+1,centre.y-3);
		// In the opening most Kings on foot are at the north gate.
		// Approach around the outside, crossing one 35-degree arc
		// at a time to keep the chord clear of Town Center fire.
		self.outriders.watching=Some((centre,v.now+5));
		let phase=f64::from(from.y-centre.y).atan2(f64::from(from.x-centre.x));
		let north=(-9_f64).atan2(1.);
		let turn=(north-phase).sin().atan2((north-phase).cos());
		let far=!near(centre,from,14);
		let bearing=if far {phase} else {phase+turn.clamp(-0.65,0.65)};
		let peek=turn.abs()<0.39 && near(from,centre,12) && u.health()>0.73 && v.now<1250;
		if v.now>since+3 && near(exit,from,6) && v.w.visibility(exit)==aoe_sdk::Visibility::Visible {
			self.outriders.visited.insert(id,v.now+480);
			self.outriders.inspect=None;
			return false;
		}
		for (radius,delta) in [(if peek {8.1} else {10.5},0.),(11.9,0.18),(11.8,-0.23),(13.,0.)] {
			let a=bearing+delta;
			let t=TileCoord::new(centre.x+(a.cos()*radius).round() as i32,
				centre.y+(a.sin()*radius).round() as i32);
			if v.w.passable(t)==Some(false) || self.banned(GOAL,key(t)) {continue;}
			let to=if v.w.land_known(t) {self.standable(v,t)} else {t};
			if self.covered(to,if peek {7} else {9}) ||
				v.w.land_known(to) && !v.walk(from,to) ||
				v.foes.iter().any(|e|self.armed(v,e)&&near(to,e.tile(),8)) {continue;}
			if self.due("ride ring",v.now,if far {6}else{3}) {
				self.send(o,Order::Move{unit:u.id(),to},"court scout",GOAL,key(to));
			}
			return true;
		}
		false
	}

	/// Only change the opening after a real sighting on our bank.
	/// A passing or fleeing King is not grounds for early commitment.
	pub fn first_campaign(&mut self,v:&View<'_>) {
		if v.now>1220 || v.castle() || self.outriders.sortie.is_some() {
			self.outriders.early=None;
			return;
		}
		if let Some((owner,end,gate))=self.outriders.early {
			if v.now<end && self.outriders.rest<=v.now && self.war.danger()<=3.
				&& self.outriders.reports.get(&owner).is_some_and(|s|near(s.tile,gate,6)) {
				self.outriders.quarry=Some(owner);
				return;
			}
			self.outriders.early=None;
		}
		if self.outriders.recruited>0 || v.count<11 || v.now>1000 ||
			self.outriders.rest>v.now || self.town.boxed || self.war.danger()>1. ||
			v.total(B::Mill)==0 || v.total(B::LumberCamp)==0 || !v.can(B::Barracks) ||
			v.eco.state.recent_deliveries[0]<83 || v.eco.state.recent_deliveries[1]<34 &&
				v.eco.stockpile().wood<170 {return;}
		let Some(owner)=self.outriders.quarry else{return;};
		let Some(s)=self.outriders.reports.get(&owner) else{return;};
		if v.now>s.last+176 || !near(v.home,s.tile,101) || !s.stopped && s.last<s.first+8 ||
			self.covered(v.home,16) || !v.reach(v.home,s.tile) ||
			self.assembly(v,v.home,owner,s.tile).is_none() {return;}
		self.outriders.early=Some((owner,v.now+285,s.tile));
		eprintln!("{}s King on foot at {:?}, early company for {owner:?}",v.now,s.tile);
	}

	pub fn early_campaign(&self)->bool {self.outriders.early.is_some()}

	pub fn recruit_company(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		if !self.early_campaign() || self.outriders.recruited>=7 || v.men.len()>=6 {return;}
		if v.total(B::Barracks)==0 {
			if v.eco.free_population()>=3 || v.total(B::House)>v.done(B::House) {
				self.build(v,o,B::Barracks,v.home,16,3);
			}
			return;
		}
		let Some((queue,building))=v.desks[B::Barracks as usize] else{return;};
		if o.busy.contains(&building) || queue>=2 || v.men.len()+queue>=6 ||
			v.eco.free_population()<2 || v.eco.state.food_upkeep_shortage {return;}
		let Some(kind)=v.options(B::Barracks).into_iter().filter(|k|{
			let profile=v.w.civilisation().and_then(|c|c.unit_profile(*k))
				.unwrap_or_else(||super::rules::unit_profile(*k));
			profile.armed && profile.line!=U::Spearman && profile.range<=2 && !profile.siege
		}).min_by_key(|k|{
			let c=v.unit_cost(*k);
			c.food+2*c.wood+2*c.gold
		}) else {return;};
		let c=v.unit_cost(kind);
		if o.bank.food>=c.food+if v.count<15 {43} else {10} && o.pay(c) {
			o.busy.insert(building);
			self.outriders.recruited+=1;
			self.send(o,Order::Train{building,kind},"first swords",NONE,0);
		}
	}

	/// A route tangent to the hostile town is worth a few extra
	/// seconds. Avoid a march right through its garrison.
	fn assembly(&self,v:&View<'_>,from:TileCoord,p:PlayerId,at:TileCoord)
	   ->Option<(TileCoord,Option<TileCoord>)> {
		let wall=self.known.values().filter(|k|k.kind==B::TownCenter && k.owner==p)
			.map(|k|k.at()).min_by_key(|t|distance_squared(*t,at))
			.filter(|t|near(*t,at,12));
		let centre=wall.unwrap_or(at);
		let direction=if centre==at {from} else {at};
		let phase=f64::from(direction.y-centre.y).atan2(f64::from(direction.x-centre.x));
		let roads=self.roads(v,from);
		let mut points=Vec::new();
		for f in [0.,0.56,-0.56,1.08,-1.08,1.56,-1.56,2.1,-2.1,3.14] {
			let a=phase+f;
			let t=TileCoord::new(centre.x+(a.cos()*15.).round() as i32,
				centre.y+(a.sin()*15.).round() as i32);
			if !v.w.land_known(t) || self.covered(t,11) {continue;}
			let to=self.standable(v,t);
			if self.covered(to,11) || !v.walk(from,to) {continue;}
			let d=gap(from,to);
			let cost=d+4.*gap(at,to)+roads.risk(from,to)*2.;
			points.push((cost as u32,to));
		}
		points.sort_unstable();
		let mut best=None;
		for (_,to) in points.into_iter().take(5) {
			let route=roads.ride(from,to,175.,|t| v.w.land_known(t)&&v.walk(from,t)&&!self.covered(t,10));
			let penalty=route.distance+route.risk*8.+gap(at,to)*5.;
			if route.risk>7. || route.distance>173. {continue;}
			let item=(penalty as u32,to,route.via);
			if best.is_none_or(|b|item<b){best=Some(item);}
		}
		best.map(|(_,t,b)|(t,b))
	}

	pub fn expeditionary_force(&mut self,v:&View<'_>,o:&mut Out<'_>,away:&mut BTreeSet<EntityId>) {
		let now=v.now;
		if self.outriders.sortie.is_none() {
			if now<self.outriders.rest || now>2820 || v.men.len()<6 || self.war.danger()>3.
				|| v.age==Age::Dark && self.outriders.recruited==0 || v.men.len()>95 || !self.due("detach",now,8) {return;}
			let Some(owner)=self.outriders.quarry else{return;};
			let Some(mark)=self.outriders.reports.get(&owner).copied() else{return;};
			let target=mark.tile;
			let from=v.hold(target);
			if !near(from,target,130) || !v.reach(from,target) || self.covered(from,16)
				|| self.known.values().any(|k|k.kind==B::Castle&&near(k.at(),target,14)) {return;}
			let mut list=Vec::new();
			for u in &v.men {
				let t=self.of(u.kind());
				if t.siege || t.spear || t.ranged || away.contains(&u.id())
					|| u.health()<0.60 || !near(u.tile(),from,60) {continue;}
				let dist=gap(u.tile(),target) as i32;
				list.push((dist-if t.rider {32} else {0},u.id()));
			}
			let need=if now<1680 {6} else if now<2120 {8} else {11};
			if list.len()<need || v.men.len()<need+if now<1670 {0} else {5} {return;}
			let Some((approach,bend))=self.assembly(v,from,owner,target) else{return;};
			list.sort_unstable();
			let members=list.into_iter().take(need+3).map(|p|p.1).collect();
			self.outriders.sortie=Some(Sortie{owner,members,at:from,approach,bend,
				until:now+120+gap(from,target) as u64*2,next:now,gathered:false,charge:0,target:mark.id});
			self.outriders.early=None;
		}
		let Some(mut group)=self.outriders.sortie.take() else{return;};
		let men:Vec<_>=v.men.iter().filter(|u|group.members.contains(&u.id())).collect();
		let owner=group.owner;
		let marker=self.outriders.reports.get(&owner).copied();
		let alarm=self.war.danger()>5. && self.war.danger()*1.5+men.len() as f64>v.men.len() as f64;
		if marker.is_none() || now>group.until || men.len()<3 || alarm && group.charge==0
			|| group.charge>0 && now>group.charge+43 {
			self.outriders.reports.remove(&owner);
			self.outriders.rest=now+100;
			return;
		}
		let Some(mark)=marker else{return;};
		let nearest=men.iter().min_by_key(|u|distance_squared(u.tile(),mark.tile));
		group.at=nearest.map_or(group.at,|u|u.tile());
		let shown=v.w.unit(group.target).filter(|u|u.alive()&&!u.mine);
		let on_site=men.iter().filter(|u|near(u.tile(),group.approach,8)).count();
		let close=men.iter().filter(|u|near(u.tile(),mark.tile,18)).count();
		if on_site*3>=men.len()*2 || group.bend.is_none() && close*3>=men.len()*2 &&
			near(group.at,group.approach,11) {group.gathered=true;}
		let friends=men.iter().filter(|u|near(u.tile(),group.at,12)).count();
		let danger=v.foes.iter().filter(|e|self.armed(v,e)&&near(e.tile(),group.at,11)).count();
		if danger>friends+1 && group.charge==0 && !group.gathered {
			self.outriders.rest=now+92;
			return;
		}
		if group.gathered && group.charge==0 {
			group.charge=now;
			eprintln!("{}s {} in position at {:?} for {owner:?}",v.now,men.len(),group.at);
		}
		if let Some(p)=group.bend && men.iter().filter(|u|near(u.tile(),p,9)).count()*2>=men.len() {
			group.bend=None;
			group.next=now;
		}
		if group.charge!=0 {
			if let Some(king)=shown {
				let units:Vec<_>=men.iter().filter(|u|u.state.attack_target!=Some(king.id()))
					.map(|u|u.id()).collect();
				if !units.is_empty() {
					self.send(o,Order::AttackSelection{units,target:king.id()},"pursue",NONE,0);
				}
			} else if now>group.charge+18 && near(group.at,mark.tile,5) {
				self.outriders.reports.remove(&owner);
				self.outriders.rest=now+55;
				return;
			}
		}
		if (group.charge==0 || shown.is_none()) && (now>=group.next || now==group.charge) {
			let goal=if group.gathered {mark.tile} else {group.bend.unwrap_or(group.approach)};
			let to=self.standable(v,goal);
			let units:Vec<_>=men.iter().filter(|u|!near(u.tile(),to,3)).map(|u|u.id()).collect();
			if !units.is_empty() {
				self.send(o,Order::FormationMove{units,formation:Formation::Box,to,
					queued:false,attack_move:false},"approach king",GOAL,key(to));
			}
			group.next=now+if group.gathered {5} else {14};
		}
		away.extend(group.members.iter().copied());
		self.outriders.sortie=Some(group);
	}

	/// Industry for an opportunity that can still be reached. Use
	/// the first swords regardless of the eventual Imperial roster.
	pub fn chase_due(&self,v:&View<'_>)->bool {
		self.outriders.quarry.is_some() && self.outriders.sortie.is_none()
			&& self.outriders.rest<=v.now && v.now<=1860 && v.castle()
			&& v.men.len()<9 && self.war.danger()<4. && v.total(B::TownCenter)>=2
			&& (v.eco.has_researched(Tech::CastleAge) || v.count>=31)
	}
}
