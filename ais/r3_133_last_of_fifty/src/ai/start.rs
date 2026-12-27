//! The ledger of a start: what the land gives, whether the town still grows, and the ONE thing the
//! town owes itself next. While something is owed the Steward cuts wood and plants nothing.
//! (From Harvest Ledger, r2_024, and Warden of Bad Ground, r2_036, by way of r3_113 and r3_117.)
use super::{Ai, Ask, Turn, around, dangerous, gap, near, toward};
use aoe_sdk::{
    AnimalKind, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Stockpile,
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
    /// Debts that could not be paid in time: until when the next one has its turn.
    waived: BTreeMap<B, u64>,
    /// Since when the town saves for an age, and until when it must not.
    saving_since: u64,
    saving_off: u64,
}

impl Start {
    pub fn hard(&self) -> bool {
        self.poor || self.stalled
    }

    pub fn under_threat(&self, now: u64, hz: u64) -> bool {
        self.menaced > 0 && now < self.menaced + 150 * hz
    }

    /// The first unpaid thing of the list. A debt that is not paid in two and a half minutes
    /// steps aside for a while: waiting for ever is how towns stand still.
    pub fn owe(&mut self, ladder: &[(B, bool)], now: u64, hz: u64) -> Option<B> {
        self.waived.retain(|_, until| *until > now);
        let want = ladder.iter().find(|(k, missing)| *missing && !self.waived.contains_key(k));
        let Some((kind, _)) = want else {
            self.owed = None;
            return None;
        };
        match self.owed {
            Some((old, since)) if old == *kind => {
                if now > since + 150 * hz {
                    self.waived.insert(old, now + 70 * hz);
                    self.owed = None;
                    return None;
                }
            }
            _ => self.owed = Some((*kind, now)),
        }
        Some(*kind)
    }

    /// An age is saved for only when its price is close at the present income: a Town Center
    /// that stands still for ten minutes costs twenty Villagers.
    pub fn save_for(
        &mut self,
        price: Stockpile,
        eco: &Economy,
        reach: f64,
        now: u64,
        hz: u64,
    ) -> bool {
        let s = eco.stockpile();
        let r = eco.state.recent_deliveries;
        let wait = |need: u32, have: u32, income: f64| {
            f64::from(need.saturating_sub(have)) / income.max(1.0)
        };
        let far = wait(price.food, s.food, r[0] as f64).max(wait(price.gold, s.gold, r[2] as f64));
        if now < self.saving_off || far > reach {
            self.saving_since = 0;
            return false;
        }
        if self.saving_since == 0 {
            self.saving_since = now;
        }
        if now > self.saving_since + 170 * hz {
            self.saving_since = 0;
            self.saving_off = now + 100 * hz;
            return false;
        }
        true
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
            .map(|e| (e.tile(), self.book.traits(e.kind()).ranged))
            .take(150)
            .collect();
        let roofs: Vec<&Building> =
            buildings.iter().filter(|b| b.complete() && b.garrison_capacity() > 0).collect();
        for b in &roofs {
            if b.garrison().iter().any(|g| g.kind == aoe_sdk::UnitKind::Villager)
                && !blades.iter().any(|(t,_)| near(*t, b.center(), 18))
                && self.due_unit(b.id(),turn.now,4*turn.hz) {
                self.send(turn,Order::BackToWork {building:b.id()},Ask::Other("release"));
            }
        }
        if blades.is_empty() {return}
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
        for v in villagers {
            let at = v.tile();
            if self.start.sheltering.contains_key(&v.id()) {
                busy.insert(v.id());
                continue;
            }
            let close: Vec<TileCoord> = blades
                .iter()
                .filter(|(b, ranged)| near(*b, at, if *ranged { 10 } else { 7 }))
                .map(|(b, _)| *b)
                .collect();
            let man_roof = roofs.iter().any(|b| near(b.center(),at,10) && room[&b.id()] > 0
                && blades.iter().filter(|(p,_)| near(*p,b.center(),15)).take(2).count() >= 2);
            if !man_roof && (close.is_empty()
                || guards.iter().filter(|g| near(**g, at, 8)).take(12).count() > close.len())
            {
                continue;
            }
            self.start.menaced = turn.now;
            self.start.raid_at = Some(at);
            let roof = roofs
                .iter()
                .filter(|b| near(b.center(), at, 24) && room.get(&b.id()).is_some_and(|r| *r > 0))
                .min_by_key(|b| (distance_squared(b.center(), at), b.id()));
            if let Some(roof) = roof {
                if let Some(r) = room.get_mut(&roof.id()) {
                    *r -= 1;
                }
                busy.insert(v.id());
                self.start.sheltering.insert(v.id(), (roof.id(), turn.now + 14 * turn.hz));
                let order = Order::Garrison { unit: v.id(), building: roof.id() };
                self.send(turn, order, Ask::Other("refuge"));
            } else {
                let foe = close.iter().min_by_key(|b| distance_squared(**b, at)).copied();
                let foe = foe.unwrap_or(at);
                let homeward = toward(at, home, 10);
                // The way home may lead through the enemy.
                let to = if near(at, home, 9) || gap(homeward, foe) < gap(at, foe) {
                    TileCoord::new(at.x * 2 - foe.x, at.y * 2 - foe.y)
                } else {
                    homeward
                };
                busy.insert(v.id());
                if self.due_unit(v.id(), turn.now, 3 * turn.hz) {
                    let (w,h) = world.map_size();
                    let to = TileCoord::new(to.x.clamp(2,w-3),to.y.clamp(2,h-3));
                    self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
                }
            }
        }
    }

    /// Ground for the next town: wood and gold, near us and far from every enemy. A poor home
    /// counts the riches more than the walk.
    pub fn homestead(&self, turn: &Turn<'_>, home: TileCoord, buildings: &[Building]) -> TileCoord {
        let world = turn.world;
        let hard = self.start.hard();
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mut cells: BTreeMap<(i32, i32), ([u32; 2], TileCoord)> = BTreeMap::new();
        for (slot, kind) in [ResourceKind::Wood, ResourceKind::Gold].into_iter().enumerate() {
            for n in world.resources_in(Some(kind), around(home, 54)) {
                let cell = (n.tile.x.div_euclid(12), n.tile.y.div_euclid(12));
                let entry = cells.entry(cell).or_insert(([0; 2], n.tile));
                entry.0[slot] += u32::from(n.remaining);
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .values()
            .filter(|(_, at)| {
                !towns.iter().any(|t| near(*t, *at, 18))
                    && !self.known.values().any(|k| near(k.center(), *at, 32))
            })
            .map(|(rich, at)| {
                // With the woods at home gone the next town belongs into a forest.
                let plank = if self.start.wood < 1000 { 90 } else { 200 };
                let worth = i64::from(rich[0].min(6000) / plank + rich[1].min(3200) / 100)
                    * if hard { 3 } else { 2 }
                    / 3;
                let away = self
                    .known
                    .values()
                    .map(|k| gap(k.center(), *at) as i64)
                    .min()
                    .unwrap_or(80)
                    .min(80);
                (gap(home, *at) as i64 - worth - away / 3, *at)
            })
            .collect();
        spots.sort_unstable();
        spots
            .into_iter()
            .take(8)
            .map(|(_, at)| at)
            .find(|at| {
                !world.land_known(home)
                    || world.land_reachable(home, self.standable(world, toward(*at, home, 3)))
            })
            .unwrap_or(home)
    }
}
