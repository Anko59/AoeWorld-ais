use super::{Ai, Ask, Turn, harmless, mean, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind as U,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn run(ai: &mut Ai, turn: &mut Turn<'_>) {
    let world = turn.world;
    let Some(home) = ai.home else { return };
    let starting_scout = world.civilisation().map_or(U::Scout, |c| c.starting_scout());
    let mut soldiers: Vec<Unit> = world.my_units(None).into_iter().filter(|u| {
        let p = rules::unit_profile(u.kind());
        (u.is_military() || u.kind() == starting_scout) && !p.naval
    }).collect();
    let mut spy = soldiers.iter().find(|u| u.kind() == starting_scout && world.seconds() < 900).copied();
    if spy.is_none() && ai.known.is_empty() && soldiers.len() > 20 {
        spy = soldiers.iter().find(|u| !rules::unit_profile(u.kind()).siege).copied();
    }
    let spy_id = spy.map(|u| u.id());
    soldiers.retain(|u| Some(u.id()) != spy_id && u.kind() != U::Scout);
    let alive: BTreeSet<EntityId> = soldiers.iter().map(Unit::id).collect();
    ai.front.retain(|id| alive.contains(id));
    ai.march_sent.retain(|id, _| alive.contains(id));
    let enemies = world.visible_enemies();
    if let Some(scout) = spy { ai.scout(turn, home, scout); }

    let holdings: Vec<TileCoord> = world.my_buildings(None).iter().map(aoe_sdk::Building::center).collect();
    let raiders: Vec<Unit> = enemies.iter().filter(|e| e.is_military()
        && (near(e.tile(), home, 26) || holdings.iter().any(|h| near(e.tile(), *h, 12))))
        .take(100).copied().collect();
    let reserve_count = soldiers.iter().filter(|u| !ai.front.contains(&u.id())).count();
    if !raiders.is_empty() && !ai.front.is_empty() && reserve_count < raiders.len().saturating_mul(2) {
        // A real raid recalls the flood; the reserve must not die while the host watches abroad.
        ai.front.clear();
        ai.target = None;
        ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
    }
    if !raiders.is_empty() {
        let defenders: Vec<Unit> = soldiers.iter().filter(|u| !ai.front.contains(&u.id())).copied().collect();
        ai.fight(turn, &defenders, &raiders, home);
    }

    let castle = world.economy().is_some_and(|e| matches!(e.age(), Age::Castle | Age::Imperial));
    if ai.front.is_empty() {
        let (riders, bows, blades) = ai.foe_mix(turn.now, turn.hz);
        let need = 96_usize + 16 * ai.launches.min(5) as usize + (riders + bows + blades) / 4;
        let late = world.seconds() > 3300 && soldiers.len() >= need as usize;
        if turn.now >= ai.retreat_until && (castle && soldiers.len() >= need as usize || late) && raiders.is_empty() {
            let mut sorted = soldiers.clone();
            sorted.sort_by_key(|u| (distance_squared(u.tile(), home), u.id()));
            let guard = (soldiers.len()/4).clamp(16, 32);
            ai.front = sorted.into_iter().skip(guard).map(|u| u.id()).collect();
            ai.victim = None;
            ai.target = None;
            ai.launches += 1;
            eprintln!("{}s flood {} launches with {}", world.seconds(), ai.launches, ai.front.len());
        }
    } else if raiders.is_empty() && ai.due("reinforce", turn.now, 20 * turn.hz) {
        let present: Vec<Unit> = soldiers.iter().filter(|u| !ai.front.contains(&u.id()) && near(u.tile(), home, 45)).copied().collect();
        if present.len() >= 32 {
            let stay = 12.min(present.len()/3);
            ai.front.extend(present.into_iter().skip(stay).map(|u| u.id()));
        }
    }

    let front: Vec<Unit> = soldiers.iter().filter(|u| ai.front.contains(&u.id())).copied().collect();
    let reserve: Vec<Unit> = soldiers.iter().filter(|u| !ai.front.contains(&u.id())).copied().collect();
    if raiders.is_empty() && !ai.front.is_empty() && !reserve.is_empty() {
        let goal = ai.goal(home).unwrap_or(home);
        let post = ai.standable(world, toward(home, goal, 8));
        ai.march(turn, &reserve, post, 8 * turn.hz);
    }
    if front.len() < 6 && !ai.front.is_empty() {
        ai.front.clear(); ai.target = None;
        ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
        return;
    }
    if front.is_empty() {
        ai.look(turn, home, None, spy.map(|u| u.tile()));
        return;
    }
    let center = mean(&front);
    let close: Vec<Unit> = enemies.iter().filter(|e| near(e.tile(), center, 18)).copied().collect();
    if close.iter().any(|e| e.is_military()) {
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        if strength(&armed) > strength(&front) * 1.25 && front.len() < 240 {
            ai.front.clear();
            ai.target = None;
            ai.retreat_until = turn.now + 30 * turn.hz;
            ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
            ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
            return;
        }
        ai.fight(turn, &front, &close, center);
        ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
        return;
    }

    ai.pick_victim(center, home);
    if ai.target.is_none() || ai.target.is_some_and(|id| !ai.known.contains_key(&id) || ai.bad_targets.contains_key(&id)) {
        ai.target = ai.choose(center);
    }
    if let Some(id) = ai.target {
        let Some(k) = ai.known.get(&id).copied() else { return };
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(center, k.at, 15) {
            if ai.due("siege", turn.now, 3 * turn.hz) { ai.strike(turn, &front, id); }
        } else {
            // Aim beside the footprint, never at its impassable centre.
            let side = k.area.width().max(k.area.height())/2 + 3;
            let destination = ai.standable(world, toward(k.at, center, side));
            let destination = ai.reach(turn, center, destination, k.at);
            ai.march(turn, &front, destination, 6 * turn.hz);
        }
    } else {
        ai.search(turn, home, &front, center);
    }
    // Hunt exposed Villagers only after this victim has no known production left.
    if ai.victim.is_some_and(|v| !ai.known.values().any(|k| k.owner == v && trains(k.kind))) {
        if let Some(prey) = ai.seen.values().filter(|s| ai.victim == Some(s.owner) && near(s.at, center, 45))
            .min_by_key(|s| distance_squared(s.at, center)).map(|s| s.at)
        {
            let to = ai.standable(world, prey);
            ai.march(turn, &front, to, 4 * turn.hz);
        }
    }
    ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
}

impl Ai {
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known.values().filter(|k| !harmless(k.kind)).map(|k| k.at).min_by_key(|at| distance_squared(*at, from))
    }

    fn pick_victim(&mut self, from: TileCoord, home: TileCoord) {
        if let Some(v) = self.victim {
            if self.known.iter().any(|(id, k)| k.owner == v && !harmless(k.kind) && !self.bad_targets.contains_key(id)) { return; }
            self.victim = None; self.target = None;
        }
        let mut heads = BTreeMap::<aoe_sdk::PlayerId, i64>::new();
        for (id, k) in self.known.iter().filter(|(id, k)| trains(k.kind) && !self.bad_targets.contains_key(*id)) {
            let score = distance_squared(k.at, from) + distance_squared(k.at, home)/2;
            let entry = heads.entry(k.owner).or_insert(score);
            if score < *entry { *entry = score; }
        }
        self.victim = heads.into_iter().min_by_key(|(owner, score)| (*score, *owner)).map(|(owner, _)| owner)
            .or_else(|| self.known.values().filter(|k| !harmless(k.kind)).map(|k| k.owner).min());
    }

    fn choose(&self, from: TileCoord) -> Option<EntityId> {
        self.known.iter().filter(|(id, k)| Some(k.owner) == self.victim && !harmless(k.kind)
            && !self.bad_targets.contains_key(*id)).min_by_key(|(id, k)| {
            let mut score = distance_squared(k.at, from);
            let rank = match k.kind {
                B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop | B::Dock | B::Castle => 0,
                B::Market | B::Wonder | B::Monastery => 1,
                B::TownCenter => 2,
                B::House => 4,
                B::WatchTower | B::GuardTower | B::Keep => 3,
                _ => 3,
            };
            let sticky = i64::from(self.target != Some(**id));
            (rank, sticky, score, **id)
        }).map(|(id, _)| *id)
    }

    fn fight(&mut self, turn: &mut Turn<'_>, units: &[Unit], enemies: &[Unit], from: TileCoord) {
        if units.is_empty() || enemies.is_empty() || !self.due("fight", turn.now, 2 * turn.hz) { return; }
        let armed: Vec<Unit> = enemies.iter().filter(|e| e.is_military()).copied().collect();
        let targets = if armed.is_empty() { enemies } else { &armed };
        let mut volleys = BTreeMap::<EntityId, Vec<EntityId>>::new();
        for u in units.iter().take(300) {
            let p = rules::unit_profile(u.kind());
            if p.siege { continue; }
            let best = targets.iter().filter(|e| near(e.tile(), u.tile(), 18) || near(e.tile(), from, 25))
                .min_by_key(|e| {
                    let bonus = i64::from(rules::unit_counter_bonus(u.kind(), e.kind()));
                    let danger = i64::from(rules::unit_counter_bonus(e.kind(), u.kind()));
                    (distance_squared(e.tile(), u.tile()) - 30*bonus + 18*danger, e.id())
                });
            if let Some(e) = best {
                if u.state.attack_target != Some(e.id()) { volleys.entry(e.id()).or_default().push(u.id()); }
            }
        }
        for (target, ids) in volleys.into_iter().take(14) {
            for part in ids.chunks(50) {
                self.send(turn, Order::AttackSelection { units: part.to_vec(), target }, Ask::Target(target));
            }
        }
    }

    fn strike(&mut self, turn: &mut Turn<'_>, units: &[Unit], target: EntityId) {
        for part in units.chunks(50) {
            let ids: Vec<EntityId> = part.iter().map(Unit::id).collect();
            self.send(turn, Order::AttackSelection { units: ids, target }, Ask::Target(target));
        }
    }

    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, wait: u64) {
        let mut parties = BTreeMap::<(bool, i32, i32), Vec<EntityId>>::new();
        for u in units.iter().take(500) {
            if near(u.tile(), to, 4) { continue; }
            let fresh = self.march_sent.get(&u.id()).is_some_and(|(goal, at)| near(*goal, to, 3) && turn.now < *at + wait);
            if fresh { continue; }
            self.march_sent.insert(u.id(), (to, turn.now));
            let siege = rules::unit_profile(u.kind()).siege;
            parties.entry((siege, u.tile().x.div_euclid(22), u.tile().y.div_euclid(22))).or_default().push(u.id());
        }
        for ids in parties.into_values().take(14) {
            for part in ids.chunks(50) {
                self.send(turn, Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                    to, queued: false, attack_move: true }, Ask::Goal(to));
            }
        }
    }

    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
        if turn.world.land_known(from) && !turn.world.land_reachable(from, to) {
            if let Some(edge) = turn.world.land_frontier(from, goal) { return self.standable(turn.world, edge); }
        }
        to
    }

    fn search(&mut self, turn: &mut Turn<'_>, home: TileCoord, units: &[Unit], center: TileCoord) {
        if !self.due("search", turn.now, 10 * turn.hz) { return; }
        let (w, h) = turn.world.map_size();
        let arrived = self.search_goal.is_some_and(|(at, until)| near(center, at, 15) || turn.now > until);
        if arrived || self.search_goal.is_none() {
            self.search += usize::from(arrived);
            let index = self.search;
            let at = if index == 0 { TileCoord::new(w-1-home.x, h-1-home.y) } else {
                let n = (index-1) as i32;
                TileCoord::new((2*(n%5)+1)*w/10, (2*((n/5)%5)+1)*h/10)
            };
            let at = self.standable(turn.world, at);
            self.search_goal = Some((at, turn.now + 100 * turn.hz));
        }
        if let Some((goal, _)) = self.search_goal {
            let leg = if distance_squared(center, goal) > 1600 { toward(center, goal, 30) } else { goal };
            let to = self.reach(turn, center, self.standable(turn.world, leg), goal);
            self.march(turn, units, to, 8 * turn.hz);
            turn.orders.focus_view(Some(center));
        }
    }

    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        if !self.due("scout", turn.now, 6 * turn.hz) { return; }
        if !self.scout_manual {
            if !scout.state.auto_scout {
                self.send(turn, Order::AutoScout { unit: scout.id(), enabled: true }, Ask::Scout);
            }
            return;
        }
        let arrived = self.scout_goal.is_none_or(|(at, until)| near(scout.tile(), at, 6) || turn.now > until);
        if !arrived && !scout.idle() { return; }
        let (w, h) = turn.world.map_size();
        let index = self.search;
        self.search += 1;
        let raw = if index == 0 { TileCoord::new(w-1-home.x, h-1-home.y) } else {
            let n = (index-1) as i32;
            TileCoord::new((2*(n%5)+1)*w/10, (2*((n/5)%5)+1)*h/10)
        };
        let mut to = self.standable(turn.world, raw);
        if turn.world.visibility(raw) != Visibility::Unexplored && turn.world.land_known(scout.tile())
            && !turn.world.land_reachable(scout.tile(), to)
        {
            if let Some(edge) = turn.world.land_frontier(scout.tile(), raw) { to = self.standable(turn.world, edge); }
        }
        self.scout_goal = Some((to, turn.now + 70 * turn.hz));
        self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
    }

    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, center: Option<TileCoord>, scout: Option<TileCoord>) {
        if !self.due("look", turn.now, 3 * turn.hz) { return; }
        let phase = world_phase(turn.world.seconds());
        let view = if phase < 5 { center.or(scout).unwrap_or(home) }
            else if phase < 8 { home } else { scout.or(center).unwrap_or(home) };
        turn.orders.focus_view(Some(view));
    }
}

fn world_phase(seconds: u64) -> u64 { seconds % 15 }

fn strength(units: &[Unit]) -> f64 {
    units.iter().map(|u| {
        let c = rules::unit_cost(u.kind());
        let price = (c.food + c.wood + c.gold).max(40);
        f64::from(price) / 60.0 * (0.3 + 0.7 * f64::from(u.health()))
    }).sum()
}
