//! Reads the start and keeps reading it (from Warden of Bad Ground, r2_036): surveys wood, gold,
//! open ground and the neighbour, watches whether the town still grows, sends threatened Villagers
//! under the nearest roof, puts Watch Towers over raided camps, finds ground for a second town.
use super::{Ai, Ask, Turn, around, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind, Stockpile, Tech,
    TileCoord, Unit, UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default)]
pub struct Start {
    /// Wood within 24 tiles of home, gold within 36.
    pub wood: u32,
    pub gold: u32,
    /// Percent of the ground within 22 tiles that one can walk on.
    pub open: u32,
    /// The nearest known enemy building, in tiles.
    pub foe: Option<i32>,
    /// The land or the neighbour is bad.
    pub poor: bool,
    /// The town has stopped growing although it is small.
    pub stalled: bool,
    /// Raiders were at our people lately, and where.
    pub menaced: u64,
    raid_at: Option<TileCoord>,
    history: VecDeque<(u64, usize)>,
    /// The one building everything else waits for, and since when.
    pub owed: Option<(B, u64)>,
    /// Debts that could not be paid in time: until when the next one has its turn.
    waived: BTreeMap<B, u64>,
    /// Since when the town saves for an age, and until when it must not.
    saving_since: u64,
    saving_off: u64,
}

impl Start {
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

    /// An age is saved for only when its price is `reach` minutes away at the present income: a
    /// Town Center that stands still for ten minutes costs twenty Villagers.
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

    pub fn hard(&self) -> bool {
        self.poor || self.stalled
    }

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
    pub fn survey(&mut self, turn: &Turn<'_>, home: TileCoord, count: usize) {
        if !self.due("survey", turn.now, 15 * turn.hz) {
            return;
        }
        let world = turn.world;
        let seconds = world.seconds();
        let sum = |kind: ResourceKind, reach: i32| -> u32 {
            world
                .resources_in(Some(kind), around(home, reach))
                .iter()
                .filter(|n| near(n.tile, home, reach) && !world.known_water(n.tile))
                .map(|n| u32::from(n.remaining))
                .sum()
        };
        self.start.wood = sum(ResourceKind::Wood, 24);
        self.start.gold = sum(ResourceKind::Gold, 36);
        let (mut all, mut good) = (0, 0);
        for dy in (-21..=21).step_by(3) {
            for dx in (-21..=21).step_by(3) {
                let at = TileCoord::new(home.x + dx, home.y + dy);
                if !world.land_known(at) && world.passable(at) == Some(true) {
                    continue;
                }
                all += 1;
                good += u32::from(world.passable(at) == Some(true));
            }
        }
        self.start.open = good * 100 / all.max(1);
        self.start.foe =
            self.known.values().map(|k| super::gap(k.center(), home) as i32).min();
        // The land is judged once the Scout has been round, and only in the first quarter hour.
        if (150..900).contains(&seconds) {
            let s = &self.start;
            if (seconds >= 300 && s.wood < 2200)
                || s.gold < 3000
                || s.open < 62
                || s.foe.is_some_and(|d| d < 62)
            {
                self.start.poor = true;
            }
        }
        // Growth: a small town that has not grown for four minutes is in trouble.
        self.start.history.push_back((turn.now, count));
        while self.start.history.front().is_some_and(|(at, _)| turn.now > at + 240 * turn.hz) {
            self.start.history.pop_front();
        }
        // The Town Center stands still during an age's research: that is no stall.
        let ageing = world.my_buildings(Some(B::TownCenter)).iter().any(|b| {
            b.state.queued_technologies().any(|t| matches!(t, Tech::FeudalAge | Tech::CastleAge))
        });
        if ageing {
            self.start.history.clear();
        }
        if seconds > 840 && count < 90 {
            let then = self.start.history.front().map_or(count, |h| h.1);
            if self.start.history.len() >= 15 {
                self.start.stalled = count < then + 5;
            }
        } else {
            self.start.stalled = false;
        }
    }

    /// Whoever has a blade or an arrow close by runs under the nearest roof of ours, and comes
    /// out when it is quiet. The Town Center at home has its own bell.
    pub fn refuge(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.due("refuge", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let blades: Vec<(TileCoord, bool)> = world
            .visible_enemies()
            .iter()
            .filter(|e| e.is_military())
            .map(|e| (e.tile(), self.profile(e.kind()).ranged))
            .take(150)
            .collect();
        let roofs: Vec<&Building> = buildings
            .iter()
            .filter(|b| {
                b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower)
            })
            .collect();
        let guards: Vec<TileCoord> = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military() && u.kind() != U::Scout)
            .map(Unit::tile)
            .collect();
        let mut room: BTreeMap<EntityId, usize> = roofs
            .iter()
            .map(|b| {
                let size: usize = match b.kind() {
                    B::WatchTower => 5,
                    B::Castle => 20,
                    _ => 15,
                };
                (b.id(), size.saturating_sub(b.garrison().len()))
            })
            .collect();
        for v in villagers {
            let at = v.tile();
            let threats = blades
                .iter()
                .filter(|(b, ranged)| near(*b, at, if *ranged { 7 } else { 5 }))
                .count();
            // A single soldier among our own is nobody to run from.
            if threats == 0 || guards.iter().filter(|g| near(**g, at, 8)).count() > threats {
                continue;
            }
            self.start.menaced = turn.now;
            self.start.raid_at = Some(at);
            let roof = roofs
                .iter()
                .filter(|b| near(b.center(), at, 16) && room.get(&b.id()).is_some_and(|r| *r > 0))
                .min_by_key(|b| (distance_squared(b.center(), at), b.id()));
            if let Some(roof) = roof {
                if let Some(r) = room.get_mut(&roof.id()) {
                    *r -= 1;
                }
                busy.insert(v.id());
                let order = Order::Garrison { unit: v.id(), building: roof.id() };
                self.send(turn, order, Ask::Other("refuge"));
            } else if !near(at, home, 9) {
                busy.insert(v.id());
                let to = self.standable(world, toward(at, home, 10));
                self.send(turn, Order::Move { unit: v.id(), to }, Ask::Goal(to));
            }
        }
        if !self.due("come out", turn.now, 5 * turn.hz) {
            return;
        }
        for b in roofs {
            // The home Town Center is the bell's business.
            if b.kind() == B::TownCenter && near(b.center(), home, 4) {
                continue;
            }
            if b.garrison().iter().any(|g| g.kind == U::Villager)
                && !blades.iter().any(|(t, _)| near(*t, b.center(), 11))
            {
                self.send(turn, Order::BackToWork { building: b.id() }, Ask::Other("come out"));
            }
        }
    }

    /// Watch Towers over what is raided: one from the starting stone, more when stone is spare.
    pub fn towers(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        stone: u32,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut BTreeSet<EntityId>,
    ) {
        if !self.start.under_threat(turn.now, turn.hz) {
            return;
        }
        let towers: Vec<&Building> =
            buildings.iter().filter(|b| b.kind() == B::WatchTower).collect();
        let cap = if stone >= 350 { 4 } else { 2 };
        if towers.len() >= cap || towers.iter().any(|b| !b.complete()) || stone < 125 {
            return;
        }
        let Some(raid) = self.start.raid_at else { return };
        // Beside the camp or town nearest to the raid, on its raided side.
        let spot = buildings
            .iter()
            .filter(|b| {
                matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill | B::TownCenter)
                    && !towers.iter().any(|t| near(t.center(), b.center(), 8))
                    && near(b.center(), raid, 22)
            })
            .min_by_key(|b| (distance_squared(b.center(), raid), b.id()))
            .map(Building::center)
            .unwrap_or(home);
        if towers.iter().any(|t| near(t.center(), spot, 7)) {
            return;
        }
        self.build(turn, B::WatchTower, toward(spot, raid, 3), 6, 3, villagers, busy);
    }

    /// Ground for the next town on a hard start: much wood and gold, far from every enemy.
    pub fn homestead(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        buildings: &[Building],
    ) -> Option<TileCoord> {
        let world = turn.world;
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter)
            .map(Building::center)
            .collect();
        let mut cells: BTreeMap<(i32, i32), ([u32; 2], TileCoord)> = BTreeMap::new();
        for (slot, kind) in [ResourceKind::Wood, ResourceKind::Gold].into_iter().enumerate() {
            for n in world.resources_in(Some(kind), around(home, 56)) {
                let cell = (n.tile.x.div_euclid(12), n.tile.y.div_euclid(12));
                let entry = cells.entry(cell).or_insert(([0; 2], n.tile));
                entry.0[slot] += u32::from(n.remaining);
            }
        }
        let mut spots: Vec<(i64, TileCoord)> = cells
            .values()
            .filter(|(_, at)| {
                !towns.iter().any(|t| near(*t, *at, 20))
                    && !self.known.values().any(|k| near(k.center(), *at, 36))
            })
            .map(|(rich, at)| {
                let worth = i64::from(rich[0].min(6000) / 200 + rich[1].min(3200) / 100);
                let away = self
                    .known
                    .values()
                    .map(|k| super::gap(k.center(), *at) as i64)
                    .min()
                    .unwrap_or(80)
                    .min(80);
                (super::gap(home, *at) as i64 - worth - away / 3, *at)
            })
            .collect();
        spots.sort_unstable();
        spots
            .into_iter()
            .take(6)
            .map(|(_, at)| at)
            .find(|at| !world.land_known(home) || world.land_reachable(home, toward(*at, home, 3)))
    }
}
