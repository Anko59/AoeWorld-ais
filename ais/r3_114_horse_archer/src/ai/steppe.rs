//! Mounted-archer combat.  The economy AI gives the pack a destination; here each rider gets a
//! weapon clock, a safe tile while reloading, and a shared target.  Light riders hunt bows rather
//! than charging a spear line.  No horse archer is deliberately sent inside a fort's arrows.
use aoe_sdk::{
    BuildingKind as B, EntityId, Event, Order, TileCoord, Unit, UnitKind as U, World,
    distance_squared, program::Orders, rules::{self, UnitProfile},
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Steppe {
    shots: BTreeMap<EntityId, u64>,
    evading: BTreeMap<EntityId, u64>,
    next: BTreeMap<EntityId, u64>,
    profiles: BTreeMap<u16, UnitProfile>,
    forts: BTreeMap<EntityId, (B, TileCoord)>,
    dodges: u64,
}

fn near(a: TileCoord, b: TileCoord, r: i32) -> bool {
    distance_squared(a, b) <= i64::from(r) * i64::from(r)
}
fn gap(a: TileCoord, b: TileCoord) -> f64 {
    (distance_squared(a, b) as f64).sqrt()
}
fn spot(u: &Unit) -> (f64, f64) {
    let p = u.position();
    (f64::from(p.x) / 1024.0, f64::from(p.y) / 1024.0)
}
fn apart(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt()
}
fn arrow_reach(kind: B) -> i32 {
    match kind {
        B::Castle => 13,
        B::TownCenter => 10,
        B::WatchTower | B::GuardTower | B::Keep => 11,
        _ => 0,
    }
}
fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = gap(from, to).max(1.0);
    TileCoord::new(
        from.x + (f64::from(to.x - from.x) * f64::from(steps) / d).round() as i32,
        from.y + (f64::from(to.y - from.y) * f64::from(steps) / d).round() as i32,
    )
}

impl Steppe {
    fn profile(&mut self, kind: U) -> UnitProfile {
        *self.profiles.entry(kind as u16).or_insert_with(|| rules::unit_profile(kind))
    }
    fn rider(&mut self, kind: U) -> bool {
        rules::unit_counter_bonus(U::Spearman, kind) > 5
    }

    pub fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        let now = world.tick();
        for event in events {
            if let Event::BuildingDestroyed { id, .. } = event {
                self.forts.remove(id);
            }
        }
        for b in world.known_enemy_buildings() {
            if arrow_reach(b.kind()) > 0 {
                self.forts.insert(b.id(), (b.kind(), b.center()));
            }
        }
        for p in world.projectiles() {
            if let Some(from) = p.attacker {
                let shot = self.shots.entry(from).or_insert(0);
                *shot = (*shot).max(p.launched.0);
            }
        }
        self.shots.retain(|_, at| now < *at + 120);
        self.evading.retain(|_, until| now < *until + 30);
        self.next.retain(|_, at| now < *at + 100);

        let enemies: Vec<Unit> = world.visible_enemies().into_iter().filter(Unit::alive).collect();
        if enemies.is_empty() {
            self.evading.clear();
            return;
        }
        let mine = world.my_units(None);
        let home = world.town_center().map(|t| t.center()).or_else(|| mine.first().map(Unit::tile));
        let mut horses = Vec::new();
        let mut riders = Vec::new();
        for u in mine.iter().copied().filter(Unit::alive) {
            let p = self.profile(u.kind());
            if p.range >= 3 && self.rider(u.kind()) {
                horses.push(u);
            } else if matches!(u.kind(), U::LightCavalry | U::Hussar) {
                riders.push(u);
            }
        }
        if horses.is_empty() && riders.is_empty() {
            return;
        }

        // Blades are the units a mounted bow must not trade blows with.  Riders are included at
        // shorter range: running from a faster Knight all day would waste every arrow.
        let mut blades = Vec::new();
        for e in enemies.iter().filter(|e| e.is_military()) {
            let p = self.profile(e.kind());
            if p.range < 3 && !p.siege && !p.naval {
                blades.push((spot(e), self.rider(e.kind())));
            }
        }
        let walls: Vec<_> = world.my_buildings(None).iter().map(|b| b.footprint())
            .chain(world.known_enemy_buildings().iter().map(|b| b.footprint())).collect();
        let mut moved = BTreeSet::new();
        let mut ready = Vec::new();
        for u in horses {
            let id = u.id();
            if self.evading.get(&id).is_some_and(|until| now < *until) {
                continue;
            }
            self.evading.remove(&id);
            let at = spot(&u);
            let here = u.tile();

            // Fort arrows outrange a horse archer.  Step to the home side of the fort rather than
            // feeding the pack to a Castle while the economy AI's siege order is being carried out.
            if let Some((kind, fort)) = self.forts.values().copied()
                .filter(|(kind, fort)| near(*fort, here, arrow_reach(*kind)))
                .min_by_key(|(_, fort)| distance_squared(*fort, here))
            {
                let reach = arrow_reach(kind);
                let away = home.filter(|h| !near(*h, fort, reach + 2)).unwrap_or(here);
                let to = toward(fort, away, reach + 3);
                if world.passable(to) == Some(true) && now >= self.next.get(&id).copied().unwrap_or(0) {
                    orders.send(Order::Move { unit: id, to });
                    self.next.insert(id, now + 12);
                    moved.insert(id);
                    continue;
                }
            }

            let trees = world.resources_in(None, aoe_sdk::TileRect::new(
                TileCoord::new(here.x - 5, here.y - 5),
                TileCoord::new(here.x + 6, here.y + 6),
            ));
            let close = blades.iter().map(|(b, rider)| {
                apart(*b, at) - if *rider { 1.0 } else { 0.0 }
            }).fold(f64::MAX, f64::min);
            let shot = self.shots.get(&id).copied();
            let reloading = shot.is_some_and(|s| now > s + 7 && now + 3 < s + 23);
            let emergency = shot.is_none() && close < 2.2;
            if (reloading || emergency) && close < 5.0 && now >= self.next.get(&id).copied().unwrap_or(0) {
                let mut best: Option<(f64, TileCoord)> = None;
                for dy in -3_i32..=3 {
                    for dx in -3_i32..=3 {
                        if dx == 0 && dy == 0 || dx.abs().max(dy.abs()) < 2 { continue; }
                        let to = TileCoord::new(here.x + dx, here.y + dy);
                        if world.passable(to) != Some(true)
                            || walls.iter().any(|w| w.contains(to))
                            || trees.iter().any(|n| n.tile == to)
                            || self.forts.values().any(|(k, f)| {
                                let r = arrow_reach(*k);
                                near(*f, to, r) && !near(*f, here, r)
                            })
                        { continue; }
                        let room = blades.iter().map(|(b, _)| apart(*b, (f64::from(to.x), f64::from(to.y))))
                            .fold(f64::MAX, f64::min);
                        let home_bias = home.map_or(0.0, |h| gap(to, h) * 0.015);
                        let score = room - home_bias;
                        if best.is_none_or(|(old, _)| score > old) { best = Some((score, to)); }
                    }
                }
                if let Some((room, to)) = best {
                    let old_room = close + home.map_or(0.0, |h| gap(here, h) * 0.015);
                    if room > old_room + 0.25 {
                        let until = shot.map_or(now + 12, |s| (s + 23).max(now + 8));
                        self.evading.insert(id, until);
                        self.next.insert(id, now + 8);
                        self.dodges += 1;
                        orders.send(Order::Move { unit: id, to });
                        moved.insert(id);
                        continue;
                    }
                }
            }
            ready.push(u);
        }

        // Concentrate arrows on bows and workers.  Infantry and Castles are deliberately low
        // priority: the pack's advantage is the trade, not a frontal charge.
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in ready {
            if moved.contains(&u.id()) || now < self.next.get(&u.id()).copied().unwrap_or(0) { continue; }
            let at = spot(&u);
            let target = enemies.iter().filter(|e| !near(e.tile(), u.tile(), 0) || e.is_military())
                .map(|e| {
                    let p = self.profile(e.kind());
                    let far = apart(spot(e), at);
                    let mut score = far;
                    if p.range >= 3 && !p.siege { score -= if self.rider(e.kind()) { 8.0 } else { 11.0 }; }
                    if e.kind() == U::Villager { score -= 5.0; }
                    if p.range < 3 && !self.rider(e.kind()) { score += 9.0; }
                    if p.range < 3 && self.rider(e.kind()) { score += 2.0; }
                    if p.siege { score += 12.0; }
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    if crowd as f32 * 4.0 > e.health() { score += 15.0; }
                    (score, far, e.id())
                }).filter(|(_, far, _)| *far < 8.5)
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.2.cmp(&b.2)));
            if let Some((_, _, id)) = target {
                *load.entry(id).or_default() += 1;
                volleys.entry(id).or_default().push(u.id());
                self.next.insert(u.id(), now + 18);
            }
        }
        for (target, units) in volleys.into_iter().take(6) {
            for part in units.chunks(12) {
                orders.send(Order::AttackSelection { units: part.to_vec(), target });
            }
        }

        // Food-only cavalry is the fallback and the archer hunter, never a spear-line charger.
        let mut hunts: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for u in riders {
            if now < self.next.get(&u.id()).copied().unwrap_or(0) { continue; }
            let spears = enemies.iter().filter(|e| {
                let p = self.profile(e.kind());
                p.range < 3 && !self.rider(e.kind()) && near(e.tile(), u.tile(), 3)
            }).count();
            if spears > 0 {
                if let Some(home) = home {
                    let to = toward(u.tile(), home, 4);
                    if world.passable(to) == Some(true) {
                        orders.send(Order::Move { unit: u.id(), to });
                        self.next.insert(u.id(), now + 15);
                        continue;
                    }
                }
            }
            if let Some(e) = enemies.iter().filter(|e| {
                let p = self.profile(e.kind());
                (p.range >= 3 || e.kind() == U::Villager) && near(e.tile(), u.tile(), 8)
            }).min_by_key(|e| distance_squared(e.tile(), u.tile())) {
                hunts.entry(e.id()).or_default().push(u.id());
                self.next.insert(u.id(), now + 25);
            }
        }
        for (target, units) in hunts.into_iter().take(3) {
            orders.send(Order::AttackSelection { units, target });
        }
        self.train(world, orders);
    }

    /// The base AI already queues the configured mix.  These extra orders spend only a large
    /// surplus, so its same-decision orders cannot normally make this train unaffordable.
    fn train(&mut self, world: &World, orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let s = eco.stockpile();
        if s.food < 500 || s.wood < 700 || s.gold < 500 { return; }
        let researched: Vec<_> = eco.researched().collect();
        let mut sent = 0;
        for b in world.my_complete_buildings(Some(B::ArcheryRange)) {
            if sent >= 3 || b.state.production_queue.len() >= 2 || b.state.researching().is_some() { continue; }
            let options = world.civilisation().map_or_else(
                || rules::training_options(b.kind(), eco.age(), &researched),
                |c| c.training_options(b.kind(), eco.age(), &researched),
            );
            let pick = options.into_iter().filter(|k| {
                let p = self.profile(*k);
                p.range >= 3 && self.rider(*k)
            })
                .filter(|k| {
                    let p = world.civilisation().map_or_else(|| rules::unit_cost(*k), |c| c.unit_cost(*k, &researched));
                    s.food >= p.food + 400 && s.wood >= p.wood + 500 && s.gold >= p.gold + 350
                }).last();
            if let Some(kind) = pick {
                orders.send(Order::Train { building: b.id(), kind });
                sent += 1;
            }
        }
    }
}
