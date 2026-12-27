//! Track the opening and get workers out of the way of a raid.
//! (From Harvest Ledger, r2_024, and Warden of Bad Ground, r2_036, by way of r3_113 and r3_117.)
use super::{Ai, Ask, Turn, around, dangerous, gap, near, toward};
use aoe_sdk::{
    AnimalKind, Building, BuildingKind as B, EntityId, Order, ResourceKind, 
    TileCoord, Unit, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default)]
pub struct Start {
    /// Wood within 24 tiles of home, gold within 36.
    pub wood: u32,
    pub gold: u32,
    /// Percent of the ground within 22 tiles that can be walked on.
    pub open: u32,
    /// The nearest known enemy building, in tiles.
    pub foe: Option<i32>,
    pub poor: bool,
    /// The town is small and has not grown for four minutes.
    pub stalled: bool,
    pub menaced: u64,
    pub raid_at: Option<TileCoord>,
    /// Villagers on their way to a roof: which one, and until when.
    pub sheltering: BTreeMap<EntityId, (EntityId, u64)>,
    history: VecDeque<(u64, usize)>,
    /// What everything else waits for, and since when.
    pub owed: Option<(B, u64)>,
}

impl Start {
    pub fn under_threat(&self, now: u64, hz: u64) -> bool {
        self.menaced > 0 && now < self.menaced + 150 * hz
    }

    pub fn describe(&self) -> String {
        format!(
            "land w{} g{} open{} foe{:?} poor {} stalled {} owed {:?}",
            self.wood, self.gold, self.open, self.foe, self.poor, self.stalled, self.owed
        )
    }
}

impl Ai {
    pub fn survey(&mut self, turn: &Turn<'_>, home: TileCoord, count: usize, ageing: bool) {
        if !self.due("land", turn.now, 15 * turn.hz) {
            return;
        }
        let world = turn.world;
        let seconds = world.seconds();
        let sum = |kind: ResourceKind, reach: i32| -> u32 {
            world
                .resources_in(Some(kind), around(home, reach))
                .iter()
                .filter(|n| near(n.tile, home, reach))
                .map(|n| u32::from(n.remaining))
                .sum()
        };
        self.start.wood = sum(ResourceKind::Wood, 24);
        self.start.gold = sum(ResourceKind::Gold, 36);
        let (mut all, mut good) = (0, 0);
        for dy in (-21..=21).step_by(3) {
            for dx in (-21..=21).step_by(3) {
                let at = TileCoord::new(home.x + dx, home.y + dy);
                let Some(free) = world.passable(at) else { continue };
                all += 1;
                good += u32::from(free);
            }
        }
        self.start.open = good * 100 / all.max(1);
        self.start.foe = self.known.values().map(|k| gap(k.center(), home) as i32).min();
        if (150..900).contains(&seconds) {
            let s = &self.start;
            self.start.poor |= (seconds >= 300 && s.wood < 2200)
                || s.gold < 1600
                || s.open < 60
                || s.foe.is_some_and(|d| d < 60);
        }
        let ledger = &mut self.start;
        if ageing {
            ledger.history.clear();
        }
        ledger.history.push_back((turn.now, count));
        while ledger.history.front().is_some_and(|(at, _)| turn.now > at + 240 * turn.hz) {
            ledger.history.pop_front();
        }
        let then = ledger.history.front().map_or(count, |h| h.1);
        ledger.stalled =
            seconds > 780 && count < 90 && ledger.history.len() >= 14 && count < then + 5;
    }

    /// Food on land that somebody from home can really reach, and food in the water.
    pub fn wild_food(&mut self, turn: &Turn<'_>, home: TileCoord) -> (u32, u32) {
        if let Some((at, land, sea)) = self.wild
            && turn.now < at + 8 * turn.hz
        {
            return (land, sea);
        }
        let world = turn.world;
        let (mut land, mut sea) = (0, 0);
        for n in world.resources_in(Some(ResourceKind::Food), around(home, 32)) {
            if world.known_water(n.tile) {
                sea += u32::from(n.remaining);
            } else if near(n.tile, home, 18)
                && (!world.land_known(home)
                    || [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|d| {
                        world.land_reachable(home, TileCoord::new(n.tile.x + d.0, n.tile.y + d.1))
                    }))
            {
                land += u32::from(n.remaining);
            }
        }
        for a in world.animals() {
            if near(a.position.tile_floor(), home, 14) && (a.kind == AnimalKind::Sheep || a.hp == 0)
            {
                land += u32::from(a.food_remaining);
            }
        }
        self.wild = Some((turn.now, land, sea));
        (land, sea)
    }

    /// The nearest mine: the world searches every node it knows, so it is asked seldom.
    pub fn near_gold(&mut self, turn: &Turn<'_>, home: TileCoord) -> Option<aoe_sdk::ResourceNode> {
        if let Some((at, node)) = self.vein
            && turn.now < at + 20 * turn.hz
        {
            return node;
        }
        let node = turn
            .world
            .resources_in(Some(ResourceKind::Gold), around(home, 45))
            .into_iter()
            .min_by_key(|n| (distance_squared(n.tile, home), n.id));
        self.vein = Some((turn.now, node));
        node
    }

    /// Whoever works out in the fields and has a blade or an arrow close by runs under the nearest
    /// roof of ours; with no roof in reach he steps away from the blade, not into it. Those beside
    /// a roof are called in earlier, by `man_roofs`, which also lets everybody out again.
    pub fn refuge(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        // Nobody calls a runner back to his field between two looks.
        busy.extend(self.start.sheltering.keys().copied());
        if !self.due("refuge", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        // Inside a roof he is no longer among the units on the map.
        self.start.sheltering.retain(|id, (_, until)| {
            *until > turn.now && villagers.iter().any(|v| v.id() == *id)
        });
        let blades: Vec<(TileCoord, bool)> = world
            .visible_enemies()
            .iter()
            .filter(|e| dangerous(world, e))
            .filter(|e| self.road.towns.iter().any(|q|near(e.tile(),*q,55)) || near(e.tile(),home,55))
            .take(300)
            .map(|e| (e.tile(), e.state.can_auto_scout || aoe_sdk::rules::unit_profile(e.kind()).range > 1))
            .collect();
        if blades.is_empty() {
            return;
        }
        let roofs: Vec<&Building> =
            buildings.iter().filter(|b| b.complete() && matches!(b.kind(),B::TownCenter|B::Castle|B::WatchTower|B::Keep|B::GuardTower)).collect();
        let guards: Vec<TileCoord> =
            world.my_units(None).iter().filter(|u| u.is_military()).map(Unit::tile).collect();
        let mut room: BTreeMap<EntityId, usize> = roofs
            .iter()
            .map(|b| {
                let size = usize::from(b.garrison_capacity());
                // Whoever still runs there has his place already: the rules reserve it, and
                // asking for it again came back as RejectedGarrisonFull by the hundred.
                let coming =
                    self.start.sheltering.values().filter(|(roof, _)| *roof == b.id()).count();
                (b.id(), size.saturating_sub(b.garrison().len() + coming))
            })
            .collect();
        // A TC fires no arrows if left empty. Load the closest farmers first,
        // even with a guard nearby. Leave a few places for people fleeing later.
        for h in &roofs {
            if turn.sent >= 17 { break; }
            let p = h.center();
            let radius = if h.kind()==B::Castle {18} else {14};
            let count = blades.iter().filter(|(q,_)| near(p,*q,radius)).count();
            if count < 2 { continue; }
            self.start.menaced = turn.now;
            let spare = room.get(&h.id()).copied().unwrap_or(0);
            let seats = h.garrison_capacity() as usize;
            let need = (count + 3).min(match h.kind() {
                B::TownCenter => 10, B::Castle => 15, _ => 5
            }).saturating_sub(seats - spare);
            if need == 0 { continue; }
            let mut candidates: Vec<_> = villagers.iter()
                .filter(|u| !busy.contains(&u.id()) && near(p,u.tile(),11))
                .map(|u| (distance_squared(p,u.tile()),u.id())).collect();
            candidates.sort_unstable();
            let units: Vec<_> = candidates.into_iter().map(|z|z.1).take(need).collect();
            if units.is_empty() { continue; }
            room.insert(h.id(), spare - units.len());
            for &id in &units {
                busy.insert(id);
                self.start.sheltering.insert(id,(h.id(),turn.now+18*turn.hz));
            }
            self.send(turn, Order::GarrisonSelection { units, building:h.id() }, Ask::Other("arrows"));
        }
        for v in villagers {
            let at = v.tile();
            if self.start.sheltering.contains_key(&v.id()) {
                busy.insert(v.id());
                continue;
            }
            let close: Vec<TileCoord> = blades
                .iter()
                .filter(|(b, ranged)| near(*b, at, if *ranged { 12 } else { 9 }))
                .map(|(b, _)| *b)
                .collect();
            if turn.sent >= 25 { break; }
            if close.is_empty()
                || guards.iter().filter(|g| near(**g, at, 8)).count() > close.len()
            {
                continue;
            }
            self.start.menaced = turn.now;
            self.start.raid_at = Some(at);
            let roof = roofs
                .iter()
                .filter(|b| near(b.center(), at, 33) && room.get(&b.id()).is_some_and(|r| *r > 0))
                .min_by_key(|b| (distance_squared(b.center(), at), b.id()));
            if let Some(roof) = roof {
                if let Some(r) = room.get_mut(&roof.id()) {
                    *r -= 1;
                }
                busy.insert(v.id());
                self.start.sheltering.insert(v.id(), (roof.id(), turn.now + 36 * turn.hz));
                let order = Order::Garrison { unit: v.id(), building: roof.id() };
                self.send(turn, order, Ask::Other("refuge"));
            } else {
                let foe = close.iter().min_by_key(|b| distance_squared(**b, at)).copied();
                let foe = foe.unwrap_or(at);
                let home = roofs.iter().min_by_key(|r| distance_squared(r.center(), at)).map_or(home,|r|r.center());
                let homeward = toward(at, home, 10);
                // The way home may lead through the enemy.
                let to = if near(at, home, 9) || gap(homeward, foe) < gap(at, foe) {
                    TileCoord::new(at.x * 2 - foe.x, at.y * 2 - foe.y)
                } else {
                    homeward
                };
                busy.insert(v.id());
                if self.due_unit(v.id(), turn.now, 3 * turn.hz) {
                    let to = self.standable(world, to);
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
        }
    }

}
