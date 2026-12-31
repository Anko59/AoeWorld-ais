//! Coordinate fort fire. A ram absorbing an automated volley is
//! good cover for its crew. Let melee troops handle it, and shoot at
//! the more vulnerable targets, including recently lost seats.
use super::{Ai, View, Out, NONE, near, fort};
use aoe_sdk::{UnitKind as U, BuildingKind as B, Tech, TileRect, TileCoord, EntityId, Order};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Walls {
	aim: BTreeMap<EntityId,(EntityId,u64)>,
}

fn clearance(area:TileRect, p:TileCoord)->i32 {
	let x=(area.min.x-p.x).max(p.x-area.max.x+1).max(0);
	let y=(area.min.y-p.y).max(p.y-area.max.y+1).max(0);
	x*x+y*y
}

impl Ai {
	pub fn volleys(&mut self,v:&View<'_>,o:&mut Out<'_>) {
		if o.sent>73 || v.foes.is_empty() && v.hostile.is_empty() {return;}
		let extra=[Tech::Fletching, Tech::BodkinArrow, Tech::Bracer].into_iter()
			.filter(|t|v.eco.has_researched(*t)).count() as i32;
		let holes=v.eco.has_researched(Tech::MurderHoles);
		let mut planned=BTreeMap::<EntityId,i32>::new();
		self.walls.aim.retain(|_,(_,t)|v.now<*t+6);
		let lost:Vec<_>=v.hostile.iter().filter(|b|b.visible && super::court::seat(b)
			&& u32::from(b.state.hp)*2<=u32::from(b.state.max_hp)).collect();
		let mut told=0;
		for b in v.b.iter().filter(|b|b.complete() && fort(b.kind())) {
			let town=b.kind()==B::TownCenter;
			let castle=b.kind()==B::Castle;
			let g=b.garrison().iter().filter(|u|u.kind!=U::King).count() as i32;
			if town && g==0 {continue;}
			let rate=if castle {(5+g).min(21)*9} else if town {(1+g).min(11)*(3+extra)} else {6+extra};
			let range=if town {6} else {8+extra};
			let reach=range*(range+1);
			let area=b.footprint();
			let at=b.center();
			if !v.foes.iter().any(|e|near(e.tile(),at,range+5)) && lost.is_empty() {continue;}
			let current=self.walls.aim.get(&b.id()).copied();
			let mut best=None;
			for enemy in &v.foes {
				let t=enemy.tile();
				if !near(t,at,range+5) {continue;}
				let dist=clearance(area,t);
				if dist>reach || (!town && !holes && dist<=1) {continue;}
				let id=enemy.id();
				let priority=match enemy.kind() {
					U::King=>2000,
					U::Petard=>1250,
					U::Monk=>530,
					U::Scorpion|U::HeavyScorpion|U::Onager|U::Mangonel|U::BombardCannon=>340,
					U::BatteringRam|U::CappedRam|U::SiegeRam=>10,
					U::Villager=>94,
					U::Scout=>115,
					_ if self.of(enemy.kind()).ranged=>238,
					_ if enemy.state.attack_target==Some(b.id())=>215,
					_=>164,
				};
				if priority<30 {continue;}
				let hp=i32::from(enemy.state.hp);
				let due=planned.get(&id).copied().unwrap_or(0);
				let finish=if due>=hp {-290} else if due+rate>=hp {55} else {0};
				let score=priority+finish - dist/5 - hp.min(180)/5
					+ if current.is_some_and(|(target,_)|target==id) {8} else {0};
				if best.is_none_or(|old|(score,id)>old) {best=Some((score,id));}
			}
			for seat in &lost {
				let f=seat.footprint();
				let pt=TileCoord::new(at.x.clamp(f.min.x,f.max.x-1),at.y.clamp(f.min.y,f.max.y-1));
				let dist=clearance(area,pt);
				if dist>reach || dist<=1 && !town && !holes {continue;}
				let id=seat.id();
				let score=if planned.contains_key(&id) {145} else {1450};
				if best.is_none_or(|old|(score,id)>old) {best=Some((score,id));}
			}
			if let Some((score,target))=best && score>0 {
				*planned.entry(target).or_default()+=rate;
				if current.is_some_and(|(id,t)|id==target && t+5>v.now) {continue;}
				self.send(o,Order::Attack{unit:b.id(),target},"walls fire",NONE,0);
				self.walls.aim.insert(b.id(),(target,v.now));
				told+=1;
				if told>=10 || o.sent>=79 {break;}
			}
		}
	}
}
