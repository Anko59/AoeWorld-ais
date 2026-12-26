//! Battlefield memory and terrain-aware field command.
//! The public SDK deliberately exposes passability but not a height sampler.  We therefore learn
//! ground from the casualties on either side, and use narrow, passable approaches as initial posts.
use super::{is_producer, is_wall, siege, Wave};
use aoe_sdk::{
    Building, BuildingKind as B, CombatStance, EntityId, Event, Formation, Order, TileCoord, TileRect, Unit,
    UnitKind as U, World, distance_squared, program::Orders, rules,
};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default)]
struct Ground { won: f64, lost: f64, seen: u64 }

#[derive(Clone, Copy)]
struct Post { at: TileCoord, target: TileCoord, chosen: u64, arrived: Option<u64>, defence: bool }

#[derive(Default)]
pub struct Hills {
    ground: BTreeMap<(i32, i32), Ground>,
    post: Option<Post>,
    last_command: u64,
    last_stance: u64,
    last_view: u64,
    last_target: u64,
    search: usize,
    pushing: bool,
    last_retreat: u64,
    last_release: u64,
    alarm: Option<(TileCoord, u64)>,
    best_distance: f64,
    progress: u64,
    blocked: Vec<(TileCoord, u64)>,
}

fn cell(at: TileCoord) -> (i32, i32) { (at.x.div_euclid(7), at.y.div_euclid(7)) }
fn gap(a: TileCoord, b: TileCoord) -> f64 { (distance_squared(a, b) as f64).sqrt() }
fn near(a: TileCoord, b: TileCoord, r: i32) -> bool { distance_squared(a, b) <= i64::from(r * r) }
fn toward(from: TileCoord, to: TileCoord, steps: i32) -> TileCoord {
    let d = gap(from, to).max(1.0);
    TileCoord::new(from.x + (f64::from(to.x - from.x) * f64::from(steps) / d).round() as i32,
        from.y + (f64::from(to.y - from.y) * f64::from(steps) / d).round() as i32)
}
fn centre(units: &[Unit], fallback: TileCoord) -> TileCoord {
    if units.is_empty() { return fallback; }
    let (x, y) = units.iter().fold((0i64, 0i64), |(x, y), u| (x + i64::from(u.tile().x), y + i64::from(u.tile().y)));
    TileCoord::new((x / units.len() as i64) as i32, (y / units.len() as i64) as i32)
}
fn power(unit: &Unit) -> f64 {
    let c = rules::unit_cost(unit.kind());
    (f64::from(c.food + c.wood + c.gold) / 65.0 + 0.35) * (0.3 + 0.7 * f64::from(unit.health()))
}
fn army_power(units: &[Unit]) -> f64 { units.iter().map(power).sum() }

impl Hills {
    pub fn describe(&self) -> String {
        let learned = self.ground.values().filter(|g| g.won + g.lost >= 1.0).count();
        format!("{} grounds post {:?} push {}", learned, self.post.map(|p| p.at), self.pushing)
    }

    fn rating(&self, at: TileCoord) -> f64 {
        self.ground.get(&cell(at)).map_or(0.0, |g| (g.won - g.lost) / (g.won + g.lost + 2.0))
    }

    /// Attribute a casualty to the ground our nearby soldiers are actually holding, not merely to
    /// the tile on which a body happened to fall. This is the height learning signal.
    pub fn observe(&mut self, w: &World, events: &[Event], mine: &[Unit], _foes: &[Unit], now: u64) {
        let soldiers: Vec<Unit> = mine.iter().copied().filter(|u| u.is_military() && !siege(u.kind())).collect();
        for event in events {
            if let Event::UnderAttack { tile, attacker, .. } = *event {
                let animal = attacker.is_some_and(|id| w.animals().iter().any(|a| a.id == id));
                if !animal { self.alarm = Some((tile, now)); }
                continue;
            }
            let Event::UnitDied { kind, mine: own, tile, .. } = *event else { continue };
            if kind == U::Villager || kind == U::Scout { continue; }
            let nearby: Vec<Unit> = soldiers.iter().copied().filter(|u| near(u.tile(), tile, 20)).collect();
            if nearby.is_empty() { continue; }
            let at = centre(&nearby, tile);
            let c = rules::unit_cost(kind);
            let value = (f64::from(c.food + c.wood + c.gold) / 70.0 + 0.25).min(4.0);
            let g = self.ground.entry(cell(at)).or_default();
            if own { g.lost += value; } else { g.won += value; }
            g.seen = now;
        }
        self.ground.retain(|_, g| now.saturating_sub(g.seen) < 1800);
        if self.ground.len() > 500 {
            let oldest = self.ground.iter().min_by_key(|(_, g)| g.seen).map(|(k, _)| *k);
            if let Some(k) = oldest { self.ground.remove(&k); }
        }
        let _ = w;
    }

    fn openness(&self, w: &World, at: TileCoord) -> usize {
        let mut open = 0;
        for dy in -2..=2 { for dx in -2..=2 {
            if dx == 0 && dy == 0 { continue; }
            if w.passable(TileCoord::new(at.x + dx, at.y + dy)) == Some(true) { open += 1; }
        }}
        open
    }

    /// Pick a passable firing slope/pass near the desired point. Learned winning ground dominates;
    /// before the first fight, a constrained approach is preferred to an open field.
    fn choose_post(&mut self, w: &World, from: TileCoord, desired: TileCoord, target: TileCoord,
        now: u64, defence: bool, buildings: &[Building]) -> TileCoord {
        let mut best: Option<(f64, TileCoord)> = None;
        for dy in (-12..=12).step_by(3) { for dx in (-12..=12).step_by(3) {
            let at = TileCoord::new(desired.x + dx, desired.y + dy);
            if w.passable(at) != Some(true) || w.known_water(at) { continue; }
            if buildings.iter().any(|b| near(b.center(), at, if defence { 5 } else { 8 })) { continue; }
            let open = self.openness(w, at);
            if open < 5 { continue; }
            let learned = self.rating(at);
            let confidence = self.ground.get(&cell(at)).map_or(0.0, |g| (g.won + g.lost).min(5.0) / 5.0);
            let pass = if open <= 13 { 0.32 } else if open >= 22 { -0.12 } else { 0.0 };
            let score = learned * (0.5 + confidence) * 2.2 + pass
                - gap(at, desired) * 0.035 - gap(at, from) * 0.006;
            if best.is_none_or(|(s, _)| score > s) { best = Some((score, at)); }
        }}
        let at = best.map_or(desired, |(_, at)| at);
        self.post = Some(Post { at, target, chosen: now, arrived: None, defence });
        at
    }

    fn select_target(&mut self, w: &World, from: TileCoord, home: TileCoord,
        buildings: &[Building], foes: &[Unit], now: u64) -> TileCoord {
        self.blocked.retain(|(_, until)| *until > now);
        if !buildings.is_empty() {
            let mut owners: BTreeMap<_, (usize, f64, f64)> = BTreeMap::new();
            for b in buildings.iter().filter(|b| !is_wall(b.kind()) && !self.blocked.iter().any(|(at, _)| near(*at, b.center(), 10))) {
                let e = owners.entry(b.owner()).or_insert((0, 0.0, f64::MAX));
                if is_producer(b.kind()) { e.0 += 1; }
                e.1 += if is_producer(b.kind()) { 1.0 } else { 0.15 };
                e.2 = e.2.min(gap(b.center(), from));
            }
            for u in foes { if let Some(e) = owners.get_mut(&u.owner()) { e.1 += power(u) * 0.08; } }
            if let Some((owner, _)) = owners.into_iter().min_by(|a, b| {
                let sa = a.1.1 * 95.0 + a.1.2 + a.1.0 as f64 * 30.0 + gap(home, from) * 0.0;
                let sb = b.1.1 * 95.0 + b.1.2 + b.1.0 as f64 * 30.0;
                sa.total_cmp(&sb).then_with(|| a.0.cmp(&b.0))
            }) {
                let mut targets: Vec<&Building> = buildings.iter().filter(|b| b.owner() == owner && !is_wall(b.kind())).collect();
                targets.sort_by_key(|b| (!is_producer(b.kind()), distance_squared(b.center(), from), b.id()));
                if let Some(b) = targets.first() { return b.center(); }
            }
        }
        if let Some(u) = foes.iter().min_by_key(|u| distance_squared(u.tile(), from)) { return u.tile(); }
        let (width, height) = w.map_size();
        let points = [TileCoord::new(width / 4, height / 4), TileCoord::new(3 * width / 4, height / 4),
            TileCoord::new(3 * width / 4, 3 * height / 4), TileCoord::new(width / 4, 3 * height / 4),
            TileCoord::new(width / 2, height / 2), TileCoord::new(width - 4, height / 2),
            TileCoord::new(4, height / 2), TileCoord::new(width / 2, 4), TileCoord::new(width / 2, height - 4)];
        let at = points[self.search % points.len()];
        if now >= self.last_target + 50 { self.search += 1; self.last_target = now; }
        at
    }

    #[allow(clippy::too_many_arguments)]
    pub fn command(&mut self, w: &World, o: &mut Orders, home: TileCoord, fighters: &[Unit], rams: &[Unit],
        census: &[(U, u32)], foes: &[Unit], buildings: &[Building], now: u64, minute: u64, wave: &mut Option<Wave>,
        recall_until: &mut u64, last_ram: &mut u64) {
        if now < self.last_command + 2 { return; }
        self.last_command = now;
        let army: Vec<Unit> = fighters.iter().chain(rams.iter()).copied()
            .filter(|u| u.commanded_by().is_none() && !rules::unit_profile(u.kind()).naval).collect();
        if army.is_empty() { self.post = None; *wave = None; return; }
        let at = centre(&army, home);
        let workers = w.my_units(Some(U::Villager));
        let own_buildings = w.my_buildings(None);
        let home_threats: Vec<Unit> = foes.iter().copied().filter(|u| {
            near(u.tile(), home, 42) || workers.iter().any(|v| near(v.tile(), u.tile(), 11))
                || own_buildings.iter().any(|b| near(b.center(), u.tile(), 12))
        }).collect();
        let alarmed = self.alarm.is_some_and(|(_, at)| now < at + 15);
        let defence = !home_threats.is_empty() || alarmed;
        if !defence && now >= self.last_release + 20 {
            self.last_release = now;
            for b in own_buildings.iter().filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower)) {
                if b.garrison().iter().any(|g| g.kind == U::Villager) { o.send(Order::BackToWork { building: b.id() }); }
            }
        }
        let local: Vec<Unit> = foes.iter().copied().filter(|u| near(u.tile(), at, 28)).collect();
        let enemy_power = army_power(&local);
        let own_power = army_power(&army);
        if wave.is_some_and(|v| army.len() * 2 < v.peak) {
            *wave = None;
            self.post = None;
            self.pushing = false;
            *recall_until = now + 45;
            self.march(w, o, &army, home, 10, false);
            self.view(o, at, now);
            return;
        }

        if defence {
            // Shelter exposed workers before committing the field army; reserved Steward places stay free.
            let roofs: Vec<Building> = own_buildings.iter().filter(|b| b.complete() && matches!(b.kind(), B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)).cloned().collect();
            for roof in roofs {
                let reserved = usize::from(roof.kind() == B::TownCenter) + 1;
                let free = usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len() + reserved);
                if free == 0 { continue; }
                let mut exposed: Vec<EntityId> = workers.iter().filter(|v| {
                    near(v.tile(), roof.center(), 24) && home_threats.iter().any(|e| near(e.tile(), v.tile(), 10))
                }).map(|v| v.id()).collect();
                exposed.sort_unstable();
                let ids: Vec<EntityId> = exposed.into_iter().take(free.min(10)).collect();
                if !ids.is_empty() { o.send(Order::GarrisonSelection { units: ids, building: roof.id() }); }
            }
            *wave = None;
            self.pushing = false;
            let threat = centre(&home_threats, self.alarm.map_or(home, |a| a.0));
            let desired = toward(home, threat, 11);
            let valid = self.post.is_some_and(|p| p.defence && near(p.target, threat, 20) && now < p.chosen + 35);
            let post = if valid { self.post.unwrap().at } else { self.choose_post(w, at, desired, threat, now, true, buildings) };
            if self.post.as_mut().is_some_and(|p| p.arrived.is_none() && near(at, post, 9)) {
                self.post.as_mut().unwrap().arrived = Some(now);
            }
            let ground = 1.0 + (self.rating(post) * 0.25).clamp(-0.15, 0.25);
            let closest = local.iter().map(|u| gap(u.tile(), post)).fold(f64::MAX, f64::min);
            if minute >= 100 {
                // Late in a many-realm game, preserve the economy under Town Center fire
                // rather than chasing a stronger host away from the last production sites.
                self.march(w, o, &army, toward(home, threat, 5), 5, false);
                self.stance(o, &army, CombatStance::StandGround, now);
                self.view(o, at, now);
                return;
            }
            let hold = enemy_power > own_power * ground * 0.82 && closest > 9.0;
            if hold {
                self.march(w, o, &army, post, 7, false);
                self.stance(o, &army, CombatStance::StandGround, now);
            } else if enemy_power > own_power * ground * 1.65 && now > self.last_retreat + 25 {
                self.last_retreat = now;
                let refuge = toward(post, home, -10);
                self.march(w, o, &army, refuge, 6, false);
            } else {
                self.engage(w, o, &army, &local, None);
                if local.is_empty() || closest > 15.0 { self.march(w, o, &army, post, 8, true); }
                self.stance(o, &army, CombatStance::Aggressive, now);
            }
            self.view(o, at, now);
            return;
        }

        let known_power: f64 = census.iter().map(|(kind, count)| {
            let c = rules::unit_cost(*kind);
            f64::from(*count) * (f64::from(c.food + c.wood + c.gold) / 65.0 + 0.35)
        }).sum();
        let ready = fighters.len() >= 30
            && own_power > 70.0 + known_power * 0.75;
        if wave.is_none() && ready && now >= *recall_until {
            let target = self.select_target(w, at, home, buildings, foes, now);
            *wave = Some(Wave { target, ordered: now, peak: army.len() });
            self.post = None;
            self.pushing = false;
            self.best_distance = f64::MAX;
            self.progress = now;
        }
        let Some(mut current) = *wave else {
            let post = self.post.map_or(home, |p| p.at);
            self.march(w, o, &army, post, 12, false);
            self.view(o, at, now);
            return;
        };
        // Re-target destroyed buildings promptly, but do not fluctuate between rivals every command.
        let target_visible = buildings.iter().any(|b| near(b.center(), current.target, 5) && !is_wall(b.kind()));
        if !target_visible && (!buildings.is_empty() || now > current.ordered + 35) {
            current.target = self.select_target(w, at, home, buildings, foes, now);
            current.ordered = now;
            self.post = None;
            self.pushing = false;
            self.best_distance = f64::MAX;
            self.progress = now;
        }
        *wave = Some(Wave { peak: current.peak.max(army.len()), ..current });
        let target_distance = gap(at, current.target);
        if target_distance + 2.0 < self.best_distance {
            self.best_distance = target_distance;
            self.progress = now;
        }
        if now > self.progress + 38 {
            self.blocked.push((current.target, now + 150));
            *wave = None;
            self.post = None;
            self.pushing = false;
            *recall_until = now + 20;
            self.best_distance = f64::MAX;
            self.march(w, o, &army, home, 10, false);
            self.view(o, at, now);
            return;
        }
        let valid = self.post.is_some_and(|p| !p.defence && near(p.target, current.target, 8) && now < p.chosen + 90);
        let desired = toward(current.target, home, 17);
        let post = if valid { self.post.unwrap().at } else { self.choose_post(w, at, desired, current.target, now, false, buildings) };
        if self.post.as_mut().is_some_and(|p| p.arrived.is_none() && near(at, post, 9)) {
            self.post.as_mut().unwrap().arrived = Some(now);
        }
        let arrived = self.post.and_then(|p| p.arrived);
        let ground = 1.0 + (self.rating(post) * 0.25).clamp(-0.15, 0.25);
        let closest = local.iter().map(|u| gap(u.tile(), post)).fold(f64::MAX, f64::min);
        let too_strong = enemy_power > own_power * ground * 1.55;
        if too_strong && closest < 15.0 && now > self.last_retreat + 30 {
            // A lost uphill fight is not repeated: re-form at the learned post or at home.
            self.last_retreat = now;
            self.pushing = false;
            *wave = None;
            *recall_until = now + 45;
            let refuge = if self.rating(post) > 0.12 { post } else { toward(at, home, 18) };
            self.march(w, o, &army, refuge, 7, false);
            self.view(o, at, now);
            return;
        }
        let wait_to_draw = !self.pushing && arrived.is_some_and(|t| now < t + 9) && !local.is_empty();
        let must_wait = !self.pushing && enemy_power > own_power * ground * 0.9 && closest > 10.0;
        if !self.pushing && (gap(at, post) > 9.0 || wait_to_draw || must_wait) {
            self.march(w, o, &army, post, 7, !local.is_empty() && closest < 13.0);
            if !local.is_empty() { self.engage(w, o, &army, &local, None); }
            self.stance(o, &army, CombatStance::StandGround, now);
        } else {
            self.pushing = true;
            self.stance(o, &army, CombatStance::Aggressive, now);
            let structure = buildings.iter().filter(|b| near(b.center(), current.target, 6) && !is_wall(b.kind()))
                .min_by_key(|b| distance_squared(b.center(), at));
            self.engage(w, o, fighters, &local, structure.map(|b| (b.id(), b.center())));
            self.march(w, o, &army, current.target, if structure.is_some() { 5 } else { 9 }, true);
            if now >= *last_ram + 5 {
                *last_ram = now;
                if let Some(b) = structure {
                    let ids: Vec<EntityId> = rams.iter().map(|u| u.id()).collect();
                    if !ids.is_empty() { o.send(Order::AttackSelection { units: ids, target: b.id() }); }
                }
            }
            // Once the objective is gone, the next decision selects the next trainer or last house.
            if structure.is_some_and(|b| near(at, b.center(), 4)) {
                *wave = Some(Wave { ordered: now.saturating_sub(40), ..current });
            }
        }
        self.view(o, at, now);
    }

    fn stance(&mut self, o: &mut Orders, army: &[Unit], stance: CombatStance, now: u64) {
        if now < self.last_stance + 12 { return; }
        self.last_stance = now;
        let ids: Vec<EntityId> = army.iter().map(|u| u.id()).collect();
        if !ids.is_empty() { o.send(Order::SetStance { units: ids, stance }); }
    }

    fn view(&mut self, o: &mut Orders, at: TileCoord, now: u64) {
        if now >= self.last_view + 3 { o.focus_view(Some(at)); self.last_view = now; }
    }

    fn march(&self, w: &World, o: &mut Orders, army: &[Unit], to: TileCoord, slack: i32, attack: bool) {
        let destination = self.standable(w, to);
        let mut groups: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in army {
            if near(u.tile(), to, slack) { continue; }
            groups.entry((u.tile().x.div_euclid(24), u.tile().y.div_euclid(24))).or_default().push(u.id());
        }
        for ids in groups.into_values() { for part in ids.chunks(40) {
            o.send(Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                to: destination, queued: false, attack_move: attack });
        }}
    }

    fn standable(&self, w: &World, to: TileCoord) -> TileCoord {
        let footprints: Vec<TileRect> = w.my_buildings(None).iter().chain(w.known_enemy_buildings().iter())
            .map(|b| b.footprint()).collect();
        let area = TileRect::new(TileCoord::new(to.x - 10, to.y - 10), TileCoord::new(to.x + 11, to.y + 11));
        let nodes: Vec<TileCoord> = w.resources_in(None, area).iter().map(|n| n.tile).collect();
        let free = |at: TileCoord| {
            if w.passable(at) != Some(true) || w.known_water(at) { return false; }
            if footprints.iter().any(|b| b.contains(at)) || nodes.iter().any(|n| *n == at) { return false; }
            true
        };
        if free(to) { return to; }
        for r in 1_i32..9 { for dy in -r..=r { for dx in -r..=r {
            if dx.abs().max(dy.abs()) != r { continue; }
            let at = TileCoord::new(to.x + dx, to.y + dy);
            if free(at) { return at; }
        }}}
        to
    }

    fn engage(&self, w: &World, o: &mut Orders, army: &[Unit], foes: &[Unit], building: Option<(EntityId, TileCoord)>) {
        if foes.is_empty() && building.is_none() { return; }
        let mut parties: BTreeMap<(i32, i32, u8), Vec<EntityId>> = BTreeMap::new();
        for u in army {
            if siege(u.kind()) { continue; }
            let p = rules::unit_profile(u.kind());
            let role = if p.range >= 3 { 0 } else if p.line == U::Spearman { 1 } else { 2 };
            parties.entry((u.tile().x.div_euclid(10), u.tile().y.div_euclid(10), role)).or_default().push(u.id());
        }
        for ((_, _, role), ids) in parties { for part in ids.chunks(16) {
            let Some(first) = part.first().and_then(|id| w.unit(*id)) else { continue };
            let at = first.tile();
            let target = foes.iter().filter(|e| near(e.tile(), at, if role == 0 { 15 } else { 20 }))
                .min_by_key(|e| (distance_squared(e.tile(), at), e.id()))
                .map(|e| e.id()).or_else(|| building.filter(|(_, at2)| near(at, *at2, 24)).map(|b| b.0));
            if let Some(target) = target { o.send(Order::AttackSelection { units: part.to_vec(), target }); }
        }}
    }
}
