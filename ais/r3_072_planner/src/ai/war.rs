//! Persistent campaigns. A wave keeps its victim until its trainers are gone; only a
//! measured defeat or a serious home raid changes that dated plan.
use super::{Ai, Known, Pending, Turn, mean, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Event, Formation, Order, PlayerId, TileCoord, Unit,
    UnitKind as U, Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(crate) struct War {
    pub wave: BTreeSet<EntityId>,
    pub target: Option<EntityId>,
    pub victim: Option<PlayerId>,
    pub next_order: u64,
    pub retreat_until: u64,
    pub launches: u32,
    pub search: usize,
    pub feared: BTreeMap<PlayerId, u64>,
    pub entering: BTreeMap<EntityId, (EntityId, u64)>,
    mood: &'static str,
}

impl War {
    pub fn describe(&self) -> String {
        format!("war {} wave{} victim{:?} target{:?} {}", self.launches, self.wave.len(), self.victim, self.target, self.mood)
    }
}

fn trainer(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable |
        B::SiegeWorkshop | B::Castle | B::Dock | B::Market | B::Wonder | B::Monastery)
}

impl Ai {
    pub(crate) fn run_war(&mut self, turn: &mut Turn<'_>) {
        self.scouts(turn);
        let Some(home) = self.home else { return };
        let world = turn.world;
        let soldiers: Vec<_> = world.my_units(None).into_iter().filter(|u| u.is_military()).collect();
        self.war.wave.retain(|id| soldiers.iter().any(|u| u.id() == *id));
        self.war.feared.retain(|_, until| *until > turn.now);
        self.war.entering.retain(|_, (_, until)| *until > turn.now);
        let enemies = world.visible_enemies();
        let towns: Vec<_> = world.my_complete_buildings(Some(B::TownCenter));
        let raid = enemies.iter().filter(|e| e.is_military()).filter(|e| {
            near(e.tile(), home, 30) || towns.iter().any(|t| near(e.tile(), t.center(), 28))
        }).min_by_key(|e| distance_squared(e.tile(), home)).copied();
        let danger = enemies.iter().filter(|e| e.is_military() && raid.is_some_and(|r| near(e.tile(), r.tile(), 18))).count();

        // Defence outranks the campaign deadline. A small raid does not recall a large host.
        let home_guard = soldiers.iter().filter(|u| near(u.tile(), home, 35)).count();
        if let Some(raider) = raid && danger > 0 {
            let town = towns.iter().min_by_key(|t| distance_squared(t.center(), raider.tile())).map(|t| t.center()).unwrap_or(home);
            if self.due("shelter workers", turn.now, 2 * turn.hz) {
                let endangered: Vec<_> = world.my_units(Some(U::Villager)).into_iter()
                    .filter(|u| near(u.tile(), raider.tile(), 20) || danger >= 3 && near(u.tile(), town, 34))
                    .filter(|u| !near(u.tile(), town, 5)).map(|u| u.id()).collect();
                if !endangered.is_empty() {
                    let shelter = self.free_tile(turn, town, town);
                    for part in endangered.chunks(36) {
                        self.send(turn, Order::FormationMove { units: part.to_vec(), formation: Formation::Line, to: shelter, queued: false, attack_move: false }, Pending::Other);
                    }
                }
            }
            if self.war.wave.is_empty() || home_guard < danger + 2 || danger >= 5 {
                if !self.war.wave.is_empty() || turn.now >= self.war.next_order {
                    self.war.wave.clear();
                    self.war.target = None;
                    self.war.retreat_until = turn.now + 12 * turn.hz;
                    self.defend(turn, town, raider.tile(), &soldiers);
                    self.war.mood = "defending under town fire";
                    turn.orders.focus_view(Some(town));
                    self.war.next_order = turn.now + 4 * turn.hz;
                    return;
                }
            }
        }

        if self.war.wave.is_empty() && turn.now >= self.war.retreat_until {
            let required = match world.economy().map(|e| e.age()) {
                Some(Age::Castle | Age::Imperial) => 90 + (self.war.launches * 20).min(40),
                _ => 16 + (self.war.launches * 4).min(16),
            } as usize;
            let due = turn.world.seconds() as i64 >= self.plan.attack_due;
            let strong = soldiers.len() >= required && soldiers.len() >= self.plan.army_goal * 2 / 3;
            let can_search = soldiers.len() >= 45 && world.seconds() > 30 * 60;
            if due && world.seconds() >= 75 * 60 && strong && danger == 0 && (!self.known.is_empty() || can_search) {
                let keep = (soldiers.len() * 2 / 3).clamp(20, 90).min(soldiers.len().saturating_sub(1));
                let mut sorted = soldiers.clone();
                sorted.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
                self.war.wave = sorted.into_iter().skip(keep).map(|u| u.id()).collect();
                self.war.target = None;
                self.war.victim = None;
                self.war.launches += 1;
                self.plan.launches += 1;
                self.plan.attack_due = turn.world.seconds() as i64 + 150;
                self.war.next_order = 0;
                self.war.mood = "launch";
            }
        } else if !self.war.wave.is_empty() && self.due("reinforce", turn.now, 15 * turn.hz) {
            let keep = (soldiers.len() * 2 / 3).clamp(20, 90);
            let mut reserve = soldiers.clone();
            reserve.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
            for u in reserve.into_iter().skip(keep) {
                self.war.wave.insert(u.id());
            }
        }

        if self.war.wave.is_empty() {
            if raid.is_none() && self.due("release guard", turn.now, 10 * turn.hz) {
                for b in world.my_buildings(None).iter().filter(|b| matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower)) {
                    for g in b.garrison().iter().filter(|g| rules::unit_profile(g.kind).range >= 3) {
                        self.send(turn, Order::Ungarrison { building: b.id(), unit: Some(g.id) }, Pending::Other);
                    }
                }
            }
            let scout = world.my_units(None).into_iter().find(|u| !u.is_military() && u.state.can_auto_scout);
            turn.orders.focus_view(if self.known.is_empty() { scout.map(|u| u.tile()) } else { Some(home) });
            return;
        }
        let front: Vec<_> = soldiers.iter().filter(|u| self.war.wave.contains(&u.id())).copied().collect();
        if front.is_empty() { self.war.wave.clear(); return; }
        let center = mean(&front);
        turn.orders.focus_view(Some(center));
        if turn.now < self.war.next_order { return; }
        self.war.next_order = turn.now + 4 * turn.hz;

        let close: Vec<_> = enemies.iter().filter(|e| near(e.tile(), center, 17)).copied().collect();
        let theirs = close.iter().filter(|e| e.is_military()).count();
        if theirs * 4 > front.len() * 5 + 8 && theirs >= 5 {
            self.war.wave.clear();
            self.war.target = None;
            self.war.retreat_until = turn.now + 90 * turn.hz;
            if let Some(victim) = self.war.victim.take() {
                self.war.feared.insert(victim, turn.now + 300 * turn.hz);
            }
            self.plan.attack_due = turn.world.seconds() as i64 + 180;
            self.plan.muster_bonus += 8;
            self.march(turn, &front, home, false);
            self.war.mood = "retreat to rebuild";
            return;
        }
        if !close.is_empty() {
            let mut targets = close.clone();
            targets.sort_by_key(|e| (
                if e.kind() == U::Villager { 0 } else if rules::unit_profile(e.kind()).range >= 3 { 1 } else { 2 },
                distance_squared(e.tile(), center), e.id()
            ));
            for target in targets.into_iter().take(3) {
                self.attack(turn, &front, target.id());
            }
            self.war.mood = "fighting";
            return;
        }

        self.choose_target(turn, center, home);
        let siege = front.iter().filter(|u| rules::unit_profile(u.kind()).siege).count();
        if let Some(id) = self.war.target {
            let Some(k) = self.known.get(&id).copied() else {
                self.war.target = None;
                return;
            };
            let shown = world.building(id).is_some_and(|b| b.visible);
            let fort = matches!(k.kind, B::TownCenter | B::Castle);
            let needed = if k.kind == B::Castle { 70 } else { 55 };
            if fort && front.len() < needed && siege < 2 {
                let desired = toward(k.at, center, 12);
                let to = self.free_tile(turn, center, desired);
                self.march(turn, &front, to, true);
                self.war.mood = "circling fort until siege";
                return;
            }
            if shown && near(k.at, center, 19) {
                self.attack(turn, &front, id);
                self.war.mood = "razing";
            } else {
                let to = self.standable(turn, center, k.at);
                self.march(turn, &front, to, true);
                self.war.mood = "marching to trainer";
            }
        } else {
            let spots = search_spots(world.map_size(), home);
            let to = spots[self.war.search % spots.len()];
            self.war.search += 1;
            let to = self.standable(turn, center, to);
            self.march(turn, &front, to, true);
            self.war.mood = "seeking last realm";
        }
    }

    fn defend(&mut self, turn: &mut Turn<'_>, town: TileCoord, raid: TileCoord, soldiers: &[Unit]) {
        let Some(building) = turn.world.my_complete_buildings(Some(B::TownCenter)).into_iter()
            .min_by_key(|b| distance_squared(b.center(), town)) else { return };
        let reserved = self.war.entering.values().filter(|(id, _)| *id == building.id()).count();
        let room = (building.garrison_capacity() as usize).saturating_sub(building.garrison().len() + reserved);
        let mut archers: Vec<_> = soldiers.iter().filter(|u| near(u.tile(), town, 15)
            && rules::unit_profile(u.kind()).range >= 3
            && !self.war.entering.contains_key(&u.id())).collect();
        archers.sort_by_key(|u| (distance_squared(u.tile(), town), u.id()));
        let inside: BTreeSet<_> = archers.iter().take((archers.len() / 2).min(room).min(5)).map(|u| u.id()).collect();
        if !inside.is_empty() {
            let ids: Vec<_> = inside.iter().copied().collect();
            for id in &ids { self.war.entering.insert(*id, (building.id(), turn.now + 12 * turn.hz)); }
            self.send(turn, Order::GarrisonSelection { units: ids, building: building.id() }, Pending::Other);
        }
        let free: Vec<_> = soldiers.iter().filter(|u| !inside.contains(&u.id())).copied().collect();
        let desired = toward(town, raid, 5);
        let post = self.free_tile(turn, town, desired);
        self.march(turn, &free, post, true);
    }

    fn choose_target(&mut self, turn: &Turn<'_>, center: TileCoord, home: TileCoord) {
        if let Some(id) = self.war.target && self.known.contains_key(&id) { return; }
        self.war.target = None;
        if let Some(victim) = self.war.victim {
            if self.known.values().any(|k| k.owner == victim && trainer(k.kind)) {
                // Keep the deadline and victim until every production building is gone.
            } else {
                self.war.victim = None;
            }
        }
        if self.war.victim.is_none() {
            self.war.victim = self.known.values().filter(|k| trainer(k.kind)).map(|k| {
                let mut score = aoe_sdk::distance_squared(k.at, center) as f64
                    + 0.35 * aoe_sdk::distance_squared(k.at, home) as f64;
                if self.war.feared.contains_key(&k.owner) { score += 200_000.0; }
                (score, k.owner)
            }).min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1))).map(|(_, owner)| owner);
        }
        let victim = self.war.victim;
        self.war.target = self.known.iter().filter(|(_, k)| victim.is_none_or(|v| k.owner == v))
            .min_by_key(|(id, k)| {
                let rank = match k.kind {
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Dock => 0,
                    B::TownCenter | B::Market | B::Wonder | B::Monastery => 1,
                    B::Castle => 2,
                    B::LumberCamp | B::MiningCamp | B::Mill => 3,
                    _ => 4,
                };
                (rank, distance_squared(k.at, center), **id)
            }).map(|(id, _)| *id);
        let _ = turn;
    }

    fn attack(&mut self, turn: &mut Turn<'_>, units: &[Unit], target: EntityId) {
        let ids: Vec<_> = units.iter().map(Unit::id).collect();
        for part in ids.chunks(36) {
            self.send(turn, Order::AttackSelection { units: part.to_vec(), target }, Pending::Other);
        }
    }

    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, attack_move: bool) {
        let ids: Vec<_> = units.iter().map(Unit::id).collect();
        for part in ids.chunks(36) {
            self.send(turn, Order::FormationMove {
                units: part.to_vec(), formation: Formation::Line, to, queued: false, attack_move,
            }, Pending::Other);
        }
    }

    fn standable(&self, turn: &Turn<'_>, from: TileCoord, target: TileCoord) -> TileCoord {
        self.free_tile(turn, from, toward(target, from, 5))
    }

    fn free_tile(&self, turn: &Turn<'_>, from: TileCoord, desired: TileCoord) -> TileCoord {
        let world = turn.world;
        let blocked: Vec<_> = world.my_buildings(None).iter().map(|b| b.footprint())
            .chain(world.known_enemy_buildings().iter().map(|b| b.footprint())).collect();
        for radius in 0..10_i32 {
            for dy in -radius..=radius {
                for dx in -radius..=radius {
                    if dx.abs().max(dy.abs()) != radius { continue; }
                    let at = TileCoord::new(desired.x + dx, desired.y + dy);
                    if world.passable(at) == Some(true) && !blocked.iter().any(|r| r.contains(at))
                        && (!world.land_known(from) || world.land_reachable(from, at))
                    {
                        return at;
                    }
                }
            }
        }
        desired
    }

    fn scouts(&mut self, turn: &mut Turn<'_>) {
        if !self.due("scouts", turn.now, 18 * turn.hz) { return; }
        for scout in turn.world.my_units(None).iter().filter(|u| u.idle() && u.state.can_auto_scout && !u.is_military()) {
            self.send(turn, Order::AutoScout { unit: scout.id(), enabled: true }, Pending::Other);
        }
        // Imported scouts can refuse AutoScout; deterministic wide waypoints still find a town.
        if self.known.is_empty() {
            let scouts: Vec<_> = turn.world.my_units(None).into_iter().filter(|u| !u.is_military() && !u.state.can_auto_scout && u.kind() != U::Villager && u.kind() != U::Steward).collect();
            if let Some(scout) = scouts.first() {
                let spots = search_spots(turn.world.map_size(), self.home.unwrap_or(scout.tile()));
                let to = spots[(turn.world.seconds() as usize / 45 + self.war.search) % spots.len()];
                self.send(turn, Order::Move { unit: scout.id(), to }, Pending::Other);
            }
        }
    }
}

fn search_spots((w, h): (i32, i32), home: TileCoord) -> Vec<TileCoord> {
    let (cx, cy) = (w / 2, h / 2);
    let (dx, dy) = (home.x - cx, home.y - cy);
    let mut spots = Vec::new();
    for turns in [4, 2, 6, 3, 5, 1, 7] {
        let a = turns as f64 * std::f64::consts::FRAC_PI_4;
        spots.push(TileCoord::new(
            (cx as f64 + dx as f64 * a.cos() - dy as f64 * a.sin()) as i32,
            (cy as f64 + dx as f64 * a.sin() + dy as f64 * a.cos()) as i32,
        ).clamp(TileCoord::new(5, 5), TileCoord::new(w - 6, h - 6)));
    }
    for y in 0..4 {
        for x in 0..4 {
            spots.push(TileCoord::new((2 * x + 1) * w / 8, (2 * y + 1) * h / 8));
        }
    }
    spots
}
