//! A Town Center on a saddle can separate two parts of the same landmass.
//! Training sorts exits by distance to the rally point, normally the SE corner.
//! Inspect the exits with the building, trees and rocks in place.
use super::{Ai, Ask, Turn, around, near};
use aoe_sdk::{Building, BuildingKind as B, EntityId, Order, RallyTarget, TileCoord,
              Unit, UnitKind, WorldPosition, distance_squared};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Door {
    isolated: BTreeSet<TileCoord>,
}

impl Door {
    pub fn access(&self, t: TileCoord) -> bool { !self.isolated.contains(&t) }
}

impl Ai {
    pub fn open_exit(&mut self, turn: &mut Turn<'_>, buildings: &[Building], villagers: &[Unit],
        count: usize, busy: &mut BTreeSet<EntityId>)
    {
        if count > 45 {
            self.door.isolated.clear();
            return;
        }
        let world = turn.world;
        let Some(town) = buildings.iter().find(|b| b.kind() == B::TownCenter && b.complete())
            else { return };
        let home = town.center();
        let f = town.footprint();
        if self.due("exit",turn.now,if world.seconds() < 45 { 4 } else { 23 } * turn.hz) {
            let square = around(home, 16);
            let mut cells = BTreeSet::new();
            for y in square.min.y..square.max.y {
                for x in square.min.x..square.max.x {
                    let t = TileCoord::new(x,y);
                    if world.passable(t) == Some(true) { cells.insert(t); }
                }
            }
            for n in world.resources_in(None, square) { cells.remove(&n.tile); }
            for b in buildings.iter().filter(|b| b.kind() != B::Farm && near(b.center(), home, 26)) {
                let r = b.footprint();
                for y in r.min.y..r.max.y {
                    for x in r.min.x..r.max.x { cells.remove(&TileCoord::new(x,y)); }
                }
            }
            let mut sizes = BTreeMap::new();
            while let Some(seed) = cells.pop_first() {
                let mut land = vec![seed];
                let mut i = 0;
                while i < land.len() {
                    let t = land[i];
                    for (dx,dy) in [(0,1),(0,-1),(1,0),(-1,0)] {
                        let at = TileCoord::new(t.x+dx,t.y+dy);
                        if cells.remove(&at) { land.push(at); }
                    }
                    i += 1;
                }
                let n = land.len();
                for t in land { sizes.insert(t,n); }
            }
            let mut gates = Vec::new();
            for y in f.min.y-1..=f.max.y {
                for x in f.min.x-1..=f.max.x {
                    let t = TileCoord::new(x,y);
                    if let Some(&size) = sizes.get(&t) {
                        let space = [(1,0),(-1,0),(0,1),(0,-1)].iter().filter(|(dx,dy)|
                            sizes.contains_key(&TileCoord::new(t.x+dx,t.y+dy))).count();
                        gates.push((size,space,t));
                    }
                }
            }
            self.door.isolated.clear();
            if let Some(&(best,_,exit)) = gates.iter().max()
                && best >= 16 && gates.iter().any(|g| g.0 * 2 < best)
            {
                self.door.isolated.extend(sizes.iter().filter(|(_,n)| **n * 2 < best).map(|(&t,_)| t));
                // Aim through the exit, onto a free tile just beyond the TC.
                let at = sizes.iter().filter(|(t,n)| **n == best && !near(**t,home,4))
                    .min_by_key(|(t,_)| distance_squared(**t,exit))
                    .map_or(exit, |(&t,_)| t);
                if let Ok(p) = WorldPosition::from_tile_center(at) {
                    self.send(turn, Order::SetRally { building:town.id(), target:RallyTarget::Ground(p) },
                        Ask::Other("open exit"));
                }
            }
        }
        // Walking in and going back to work releases at the first free exit
        // in row order. Try this in small batches so others keep working.
        if self.door.isolated.is_empty() || !self.due("carry across",turn.now,16*turn.hz)
            || world.seconds() < 55 || self.home_hit + 25 * turn.hz > turn.now { return; }
        let stranded: Vec<_> = villagers.iter().filter(|v| v.idle()
            && !self.door.access(v.tile()) && near(v.tile(),home,7)).take(4).map(Unit::id).collect();
        if !stranded.is_empty() && !town.garrison().iter().any(|g| g.kind == UnitKind::Villager) {
            busy.extend(stranded.iter().copied());
            self.send(turn, Order::GarrisonSelection { units:stranded, building:town.id() },
                Ask::Other("through town"));
        }
    }
}
