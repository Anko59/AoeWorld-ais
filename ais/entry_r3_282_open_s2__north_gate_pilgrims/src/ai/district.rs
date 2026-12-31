//! Compact spatial index for local queries. In a combined kingdom
//! searching the full building list for each approaching soldier and
//! each rally point starts to dominate the cost of a defence.
use super::{near, middle};
use aoe_sdk::{TileCoord, TileRect};

#[derive(Default)]
pub struct Districts {
	buildings: Vec<(TileCoord, TileRect, bool)>,
	padding: i32,
}
impl Districts {
	pub fn record(&mut self, area: TileRect, ours: bool) {
		let span = area.width().max(area.height());
		self.padding = self.padding.max((span + 1) / 2);
		self.buildings.push((middle(area), area, ours));
	}

	pub fn finish(&mut self) {
		self.buildings.sort_unstable_by_key(|b| b.0.x);
	}

	fn columns(&self, x: i32, r: i32) -> &[(TileCoord, TileRect, bool)] {
		let lo = self.buildings.partition_point(|b| b.0.x < x - r);
		let hi = self.buildings.partition_point(|b| b.0.x <= x + r);
		&self.buildings[lo..hi]
	}

	pub fn close_to_home(&self, t: TileCoord, radius: i32) -> bool {
		self.columns(t.x, radius).iter().any(|b| b.2 && near(b.0, t, radius))
	}

	pub fn obstacles(&self, tile: TileCoord, radius: i32) -> Vec<TileRect> {
		let d = radius + self.padding;
		self.columns(tile.x, d)
			.iter()
			.filter(|b| (b.0.y - tile.y).abs() <= d)
			.map(|b| b.1)
			.collect()
	}
}

/// X-sorted points queried from many different units in the same turn.
#[derive(Default)]
pub struct Places(Vec<TileCoord>);
impl Places {
	pub fn index(&mut self, iter:impl Iterator<Item=TileCoord>) {
		self.0.clear();
		self.0.extend(iter);
		self.0.sort_unstable_by_key(|t|t.x);
	}

	pub fn around(&self,at:TileCoord,r:i32)->bool {
		let first=self.0.partition_point(|p|p.x<at.x-r);
		self.0[first..].iter().take_while(|p|p.x<=at.x+r)
			.any(|p|near(*p,at,r))
	}
}
