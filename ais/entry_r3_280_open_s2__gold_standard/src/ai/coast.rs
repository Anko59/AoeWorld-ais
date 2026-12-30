//! Add a second source of food where the known catch pays for a dock.
//! A boat is paid for in wood, so villagers and swords can keep training.
use super::{Ai, View, Out, NONE, SITE, NODE, near, key, around};
use aoe_sdk::{
    BuildingKind as B, UnitKind as U, Order, ResourceKind as R, TileCoord, distance_squared,
};

impl Ai {
    pub fn coast(&mut self, v: &View<'_>, o: &mut Out<'_>) {
        if v.count < 10 || !v.can(B::Dock) || !self.due("coast", v.now, 6) {
            return;
        }
        let docks: Vec<_> = v.b.iter().filter(|b| b.kind() == B::Dock && b.complete()).collect();
        if v.total(B::Dock) == docks.len() && docks.len() < (1 + v.count / 100).min(4)
            && o.has(v.building_cost(B::Dock))
            && (v.castle() || v.count < 18 || v.studying(aoe_sdk::Tech::CastleAge))
            && self.due("new port", v.now, 32)
        {
            let at = v.towns.get((v.now / 32) as usize % v.towns.len().max(1))
                .copied().unwrap_or(v.home);
            let mut fish = v.w.resources_in(Some(R::Food), around(at, if v.castle() { 36 } else { 23 }));
            fish.retain(|p| v.w.known_water(p.tile)
                && !docks.iter().any(|d| near(d.center(), p.tile, 25)));
            fish.sort_unstable_by_key(|p| (distance_squared(at, p.tile), p.id));
            let school = fish.iter().take(24).find(|p| {
                let stock: u32 = fish.iter().filter(|q| near(p.tile, q.tile, 14))
                    .map(|q| u32::from(q.remaining)).sum();
                stock >= if v.count < 20 { 1350 } else { 800 }
                    && !self.covered(p.tile, 20) && v.approach(p.tile)
            });
            if let Some(p) = school {
                self.build(v, o, B::Dock, p.tile, 7, 2);
            }
        }
        if docks.is_empty() { return; }
        let boats = v.w.my_units(Some(U::FishingShip));
        let fleet = boats.len();
        // Keep fishing while saving wood for the Market and Blacksmith.
        // In the transition only buy another ship out of surplus timber.
        let expanding = v.castle() || v.studying(aoe_sdk::Tech::CastleAge)
            || v.count<15 || v.total(B::Blacksmith)>0 && v.total(B::Market)>0
            || o.bank.wood>=430 || fleet==0 && v.count<18 && o.bank.wood>=145;
        let limit = (v.count / 3 + 2).min(42);
        for dock in docks.into_iter().take(6) {
            let at = dock.center();
            let mut catch = v.w.resources_in(Some(R::Food), around(at, 24));
            catch.retain(|p| v.w.known_water(p.tile) && !self.banned(NODE, p.id)
                && p.remaining > 0 && near(at, p.tile, 24));
            let stock: u32 = catch.iter().map(|p| u32::from(p.remaining)).sum();
            let local: Vec<_> = boats.iter().filter(|u| near(u.tile(), at, 25)).collect();
            let needed = (stock as usize / 340).min(14);
            let idle = local.iter().filter(|u| u.idle()).count();
            if expanding && local.len() < needed && idle <= 1 && fleet < limit && dock.idle()
                && v.eco.free_population() > 2 && v.options(B::Dock).contains(&U::FishingShip)
                && o.pay(v.unit_cost(U::FishingShip))
            {
                self.send(o, Order::Train { building: dock.id(), kind: U::FishingShip },
                    "fisher", NONE, 0);
            }
            for boat in local.into_iter().filter(|u| u.idle()).take(5) {
                let unit = boat.id();
                if o.busy.contains(&unit) { continue; }
                let choice = catch.iter().enumerate().min_by_key(|(_,p)| {
                    (distance_squared(boat.tile(), p.tile) + 2 * distance_squared(at, p.tile), p.id)
                });
                if let Some((i, p)) = choice {
                    let resource = p.id;
                    self.send(o, Order::Gather { unit, resource }, "fish", NODE, resource);
                    o.busy.insert(unit);
                    if catch.len() > 1 { catch.swap_remove(i); }
                } else if expanding && o.bank.wood > 360 && v.can(B::FishTrap)
                    && self.due("trap", v.now, 8)
                {
                    self.trap(v, o, unit, at);
                }
            }
        }
    }

    fn trap(&mut self, v: &View<'_>, o: &mut Out<'_>, unit: aoe_sdk::EntityId, at: TileCoord) {
        let kind = B::FishTrap;
        let blocks: Vec<_> = v.w.water_obstacles().collect();
        for r in 2_i32..=8 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r { continue; }
                    let origin = TileCoord::new(at.x + dx, at.y + dy);
                    if self.banned(SITE, key(origin)) { continue; }
                    let clear = (0..2).all(|x| (0..2).all(|y| {
                        let t = TileCoord::new(origin.x + x, origin.y + y);
                        v.w.known_water(t) && !blocks.iter().any(|b| b.contains(t))
                    }));
                    if clear && o.pay(v.building_cost(kind)) {
                        o.busy.insert(unit);
                        self.send(o, Order::Build { builders: vec![unit], kind, origin },
                            "trap", SITE, key(origin));
                        return;
                    }
                }
            }
        }
    }
}

impl Ai {
    /// Shore fish can support a villager without a boat. Their eight
    /// neighbours distinguish them from fish in the open sea.
    pub fn bank(v:&View<'_>, at:TileCoord)->Option<TileCoord>{
        for (x,y) in [(0,1),(1,0),(-1,0),(0,-1),(-1,-1),(1,1),(1,-1),(-1,1)] {
            let t=TileCoord::new(at.x+x,at.y+y);
            if v.w.land_known(t) && !v.w.known_water(t) { return Some(t); }
        }
        None
    }

    pub fn river_mill(&mut self,v:&View<'_>,o:&mut Out<'_>) {
        if v.total(B::Mill)>v.done(B::Mill) || v.towns.is_empty() || o.bank.wood<130
            || !self.due("river mill",v.now,22) {return;}
        let town = v.towns[(v.now/22) as usize%v.towns.len()];
        let fish:Vec<_>=v.w.resources_in(Some(R::Food),around(town,24)).into_iter()
            .filter(|p|v.w.known_water(p.tile) && !self.banned(NODE,p.id)
                && !v.b.iter().any(|b|matches!(b.kind(),B::Mill|B::TownCenter|B::Dock) && near(b.center(),p.tile,8)))
            .filter_map(|p|Self::bank(v,p.tile).map(|pos|(pos,p.remaining))).collect();
        let best=fish.iter().take(60).filter_map(|(t,_)|{
            let stock:u32=fish.iter().filter(|(p,_)|near(*t,*p,7)).map(|(_,n)|u32::from(*n)).sum();
            if stock<500 || !v.walk(town,*t) || self.covered(*t,15) {return None;}
            Some((distance_squared(*t,town)-i64::from(stock)/2,*t))
        }).min();
        if let Some((_,at))=best { self.build(v,o,B::Mill,at,4,2); }
    }
}
