//! The second town. Its queue and its role as a refuge matter even on
//! ground without a new forest. Compare actual foundations before moving a
//! worker. Keep the two yards within a short march of each other and get
//! the best new drop within that constraint.
use super::{Ai, View, Out, near, fort, key, around, SITE, GOAL, gap};
use aoe_sdk::{TileCoord, ResourceKind as R, BuildingKind as B, Tech, distance_squared, Visibility};

#[derive(Default)]
pub struct Borough {
	since: Option<u64>,
	release: u64,
	pub saving: bool,
	pub surveyed: u32,
}

impl Ai {
	fn choose_borough(&mut self, v: &View<'_>) -> Option<TileCoord> {
		let home = v.home;
		let area = around(home, 43);
		let mut seeds = Vec::new();
		let mut deposits = Vec::new();
		let poor = self.timber.stock < 500;
		for kind in [R::Wood, R::Gold, R::Stone, R::Food] {
			let mut list = v.w.resources_in(Some(kind), area);
			list.retain(|p| p.remaining > 12 && !self.banned(super::NODE, p.id)
				&& !v.w.known_water(p.tile) && !near(p.tile, home, 6));
			list.sort_unstable_by_key(|p| (distance_squared(p.tile,home),p.id));
			let mut groups = std::collections::BTreeSet::new();
			for node in list.iter().take(240) {
				let t = node.tile;
				let weight = match kind {
					R::Gold => 19,
					R::Stone => 11,
					R::Wood => if poor { 14 } else { 6 },
					R::Food => 5,
				};
				let seen = v.w.visibility(t) == Visibility::Visible;
				deposits.push((t, if seen {weight} else {weight * 2 / 3}, kind));
				if !near(t,home,8) && groups.len() < 7 && groups.insert((t.x/7,t.y/7)) {
					seeds.push(t);
				}
			}
		}
		for r in [14, 21] {
			for (dx,dy) in [(0,r),(0,-r),(r,0),(-r,0),(r*3/4,r*3/4),
				(-r*3/4,r*3/4),(r*3/4,-r*3/4),(-r*3/4,-r*3/4)] {
				seeds.push(TileCoord::new(home.x+dx,home.y+dy));
			}
		}
		let refuse: Vec<_> = self.bans.keys().filter(|(what,_)| *what==SITE)
			.map(|&(_,p)| TileCoord::new((p>>32) as i32,p as i32)).collect();
		let mut actual = std::collections::BTreeSet::new();
		let mut offers = Vec::new();
		let tc = B::TownCenter;
		let (w,h) = v.w.map_size();
		let half = |t:TileCoord, sign:i32| TileCoord::new(t.x + sign*(tc.side()/2),t.y + sign*(tc.depth()/2));
		for seed in seeds {
			if seed.x < 1 || seed.y < 1 || seed.x >= w || seed.y >= h { continue; }
			let Some(site) = v.w.find_build_site(tc, half(seed,-1), 7, 0, &refuse) else { continue };
			if !actual.insert(site) { continue; }
			let t = half(site,1);
			let d = gap(t,home) as i32;
			if d < 10 || d > 42 || self.detour(t)>13 || self.cursed(t,7)
				|| self.banned(GOAL, key(t)) || self.abroad(t, 10)
				|| self.known.values().any(|k| near(k.at(),t,if fort(k.kind){27}else{12}))
				|| v.foes.iter().any(|e| self.armed(v,e) && near(e.tile(),t,16))
				|| self.losses.iter().any(|p|near(p.1,t,12)) {continue;}
			if self.land.pending.iter().any(|(b,p)| site.x<p.x+b.side() && p.x<site.x+tc.side() &&
				site.y<p.y+b.depth() && p.y<site.y+tc.depth()) {continue;}
			let mut wood=0;
			let mut metal=0;
			let mut natural=0;
			for &(p,wt,kind) in &deposits {
				if !near(p,t,10) {continue;}
				let dist = (p.x-t.x).abs().max((p.y-t.y).abs());
				let gain = wt * (10-dist).max(0) / 6;
				match kind {
					R::Wood => wood += gain,
					R::Food => natural += gain,
					_ => metal += gain,
				}
			}
			// The delivery savings of adding a second mine to one
			// camp are limited. Keep room for farming on open maps.
			let hands = v.v.iter().filter(|u|near(u.tile(),t,11)).take(5).count() as i32;
			let edge=t.x.min(w-t.x).min(t.y).min(h-t.y);
			let safety=self.known.values().filter(|k|fort(k.kind))
				.map(|k|gap(k.at(),t) as i32).min().unwrap_or(85).min(85);
			let cost = d + 2*(d-21).max(0) + (13-d).max(0)*2 + (10-edge).max(0)*3
				+ self.detour(t)*3 - wood.min(if poor {78}else{47}) - metal.min(62)
				- natural.min(18) - hands*3 - safety/3;
			offers.push((cost,site));
		}
		self.borough.surveyed += 1;
		offers.sort_unstable();
		for (_,site) in offers.into_iter().take(8) {
			let dest = self.standable(v, half(site,1));
			if !v.walk(home,dest) || !v.reach(home,half(site,1)) {continue;}
			if v.w.land_route(home,dest).is_some_and(|p| p.len()>60) {continue;}
			return Some(site);
		}
		None
	}

	/// The budget is short lived. After repeated failures, release it
	/// and fall back to the ordinary parties surveying the wider map.
	pub fn borough(&mut self, v:&View<'_>, o:&mut Out<'_>) -> bool {
		self.borough.saving=false;
		if v.total(B::TownCenter)!=1 || v.towns.len()!=1 || !self.grab.treks.is_empty()
			|| v.count<14 || !v.can(B::TownCenter)
			|| !(v.castle() || v.studying(Tech::CastleAge)) {return false;}
		if v.now<self.borough.release {return false;}
		let s=v.eco.stockpile();
		let r=v.eco.state.recent_deliveries;
		let price=v.building_cost(B::TownCenter);
		if self.war.danger()>7. || (s.food<105 && r[0]<135 && v.total(B::Farm)<6) {
			return false;
		}
		let start = *self.borough.since.get_or_insert(v.now);
		if v.now>start+290 {
			self.borough.since=None;
			self.borough.release=v.now+95;
			return false;
		}
		self.grab.want=2;
		self.grab.short_stone=o.bank.stone<price.stone;
		self.borough.saving=true;
		if v.castle() && o.has(price) && self.due("borough",v.now,6) {
			if let Some(origin)=self.choose_borough(v) {
				if self.break_ground(v,o,B::TownCenter,origin,if v.count>=24 {8}else{6}) {
					eprintln!("{}s borough {:?}, {} workers",v.now,origin,v.count);
					return true;
				}
			} else {
				self.borough.release=v.now+54;
				self.borough.saving=false;
				return false;
			}
		}
		// Market and mining need a route out of an absolute shortage.
		if o.bank.stone>=price.stone && (r[1]+r[2]>30 || s.gold>95 || s.wood>=price.wood) {
			o.save(price);
		}
		true
	}
}
