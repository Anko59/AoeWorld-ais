//! The doctrine: one host, one victim, no little raids.  Recruits wait for a
//! substantial relief body; a raid recalls the whole host rather than splitting it.
use super::{Ai, Ask, Turn, mean, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind as U,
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
    // Only the real scout scouts.  Never steal a soldier out of the deadly ball.
    let spy = soldiers.iter().find(|u| u.kind() == starting_scout && world.seconds() < 1200).copied();
    let spy_id = spy.map(|u| u.id());
    soldiers.retain(|u| Some(u.id()) != spy_id && u.kind() != U::Scout);
    let alive: BTreeSet<EntityId> = soldiers.iter().map(Unit::id).collect();
    ai.front.retain(|id| alive.contains(id));
    ai.march_sent.retain(|id, _| alive.contains(id));
    let enemies = world.visible_enemies();
    if let Some(scout) = spy { ai.scout(turn, home, scout); }

    let holdings: Vec<TileCoord> = world.my_buildings(None).iter().map(aoe_sdk::Building::center).collect();
    let raiders: Vec<Unit> = enemies.iter().filter(|e| e.is_military()
        && (near(e.tile(), home, 28) || holdings.iter().any(|h| near(e.tile(), *h, 14))))
        .take(120).copied().collect();

    // There is no permanent home guard and no counter-raid: the same ball defends
    // and attacks.  A genuine attack at home calls every soldier back.
    if !raiders.is_empty() && !ai.front.is_empty() {
        ai.front = alive.clone();
        ai.target = None;
        ai.retreat_until = turn.now + 12 * turn.hz;
        ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
    }
    if !raiders.is_empty() {
        ai.front = alive.clone();
        ai.fight(turn, &soldiers, &raiders, home);
        ai.look(turn, home, Some(home), spy.map(|u| u.tile()));
        return;
    }

    let castle = world.economy().is_some_and(|e| matches!(e.age(), Age::Castle | Age::Imperial));
    if ai.front.is_empty() {
        // Mustering is deliberately patient.  The strength test includes recently
        // seen troops, remembered danger and the victim's fixed defences.
        let need = 54_usize + 10 * ai.launches.min(5) as usize;
        let late = world.seconds() > 3300 && soldiers.len() >= need;
        if turn.now >= ai.retreat_until && turn.now >= ai.last_launch + 20 * turn.hz
            && (castle && soldiers.len() >= need || late)
        {
            ai.pick_victim(home, home);
            let known_target = ai.victim.is_some() || !ai.known.is_empty();
            if known_target || late {
                let ours = strength(&soldiers);
                let threat = ai.victim.map_or(0.0, |v| ai.threat(v, turn.now, turn.hz));
                if ours >= 12.0 + threat * 1.55 {
                    ai.front = alive.clone();
                    ai.target = None;
                    ai.launches += 1;
                    ai.last_launch = turn.now;
                    eprintln!("{}s ball {} launches with {} strength {:.1} against {:.1}",
                        world.seconds(), ai.launches, ai.front.len(), ours, threat);
                }
            }
        }
        if ai.front.is_empty() {
            // The army waits together at home while the scout finds a victim.
            if !soldiers.is_empty() && ai.due("muster", turn.now, 12 * turn.hz) {
                ai.march(turn, &soldiers, ai.standable(world, home), 10 * turn.hz);
            }
            ai.look(turn, home, None, spy.map(|u| u.tile()));
            return;
        }
    } else if ai.due("reinforce", turn.now, 15 * turn.hz) {
        let established: Vec<Unit> = soldiers.iter().filter(|u| ai.front.contains(&u.id())).copied().collect();
        let reserve: Vec<Unit> = soldiers.iter().filter(|u| !ai.front.contains(&u.id()) && near(u.tile(), home, 50)).copied().collect();
        // No one-man reinforcements.  A relief column joins only in a real body.
        if reserve.len() >= 20 && reserve.len() * 3 >= established.len().max(20) {
            let center = mean(&established);
            ai.front.extend(reserve.iter().map(Unit::id));
            ai.march(turn, &reserve, center, 8 * turn.hz);
        }
    }

    let front: Vec<Unit> = soldiers.iter().filter(|u| ai.front.contains(&u.id())).copied().collect();
    if front.len() < 6 {
        ai.front.clear();
        ai.target = None;
        ai.retreat_until = turn.now + 15 * turn.hz;
        ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
        return;
    }
    let center = mean(&front);
    let close: Vec<Unit> = enemies.iter().filter(|e| e.is_military() && near(e.tile(), center, 22)).copied().collect();
    if !close.is_empty() {
        let ours = strength(&front);
        let theirs = strength(&close);
        // Meeting engagements happen only from clear superiority.  Otherwise the
        // entire ball disengages; replacements are not fed into the same fight.
        if ours < theirs * 1.35 + 4.0 {
            if let Some(owner) = close.first().map(Unit::owner) {
                ai.feared.insert(owner, (theirs * 1.35 + 8.0, turn.now + 360 * turn.hz));
            }
            ai.front.clear();
            ai.target = None;
            ai.retreat_until = turn.now + 40 * turn.hz;
            ai.march(turn, &soldiers, ai.standable(world, home), 3 * turn.hz);
            ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
            return;
        }
        ai.fight(turn, &front, &close, center);
        ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
        return; // when the meeting is won, target selection goes straight to the TC
    }

    ai.pick_victim(center, home);
    if ai.target.is_none() || ai.target.is_some_and(|id| !ai.known.contains_key(&id) || ai.bad_targets.contains_key(&id)) {
        ai.target = ai.choose(center);
    }
    if let Some(id) = ai.target {
        let Some(k) = ai.known.get(&id).copied() else { return };
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(center, k.at, 16) {
            if ai.due("siege", turn.now, 3 * turn.hz) { ai.strike(turn, &front, id); }
        } else {
            // Aim beside the footprint, never at its impassable centre.
            let side = k.area.width().max(k.area.height()) / 2 + 3;
            let destination = ai.standable(world, toward(k.at, center, side));
            let destination = ai.reach(turn, center, destination, k.at);
            ai.march(turn, &front, destination, 7 * turn.hz);
        }
    } else if ai.victim.is_some() {
        // Production is gone: hunt the victim's remaining workers, then its last sheds.
        if let Some(prey) = ai.seen.values().filter(|s| ai.victim == Some(s.owner) && near(s.at, center, 55))
            .min_by_key(|s| distance_squared(s.at, center)).map(|s| s.at)
        {
            let to = ai.standable(world, prey);
            ai.march(turn, &front, to, 5 * turn.hz);
        } else {
            ai.search(turn, home, &front, center);
        }
    } else {
        ai.search(turn, home, &front, center);
    }
    ai.look(turn, home, Some(center), spy.map(|u| u.tile()));
}

impl Ai {
    fn threat(&self, victim: PlayerId, now: u64, hz: u64) -> f64 {
        let mut seen = BTreeMap::<EntityId, f64>::new();
        for (id, s) in self.seen.iter().filter(|(_, s)| s.owner == victim && now < s.tick + 150 * hz) {
            seen.insert(*id, kind_strength(s.kind));
        }
        let troops = seen.values().sum::<f64>();
        let fixed = self.known.values().filter(|k| k.owner == victim).map(|k| match k.kind {
            B::TownCenter | B::Castle => 9.0,
            B::WatchTower | B::GuardTower | B::Keep => 5.0,
            k if trains(k) => 2.0,
            _ => 0.0,
        }).sum::<f64>();
        let feared = self.feared.get(&victim).map_or(0.0, |f| f.0);
        troops.max(feared) + fixed
    }

    fn pick_victim(&mut self, from: TileCoord, home: TileCoord) {
        // A victim is sticky until every remembered building is gone.  In particular
        // do not wander to a new realm just because its TC is already rubble.
        if let Some(v) = self.victim {
            if self.known.values().any(|k| k.owner == v && !ignored(k.kind)) { return; }
            self.victim = None;
            self.target = None;
        }
        let mut heads = BTreeMap::<PlayerId, i64>::new();
        for k in self.known.values().filter(|k| trains(k.kind) || k.kind == B::TownCenter) {
            let score = distance_squared(k.at, from) + distance_squared(k.at, home) / 2;
            let entry = heads.entry(k.owner).or_insert(score);
            if score < *entry { *entry = score; }
        }
        self.victim = heads.into_iter().min_by_key(|(owner, score)| (*score, *owner)).map(|(owner, _)| owner)
            .or_else(|| self.known.values().filter(|k| !ignored(k.kind)).map(|k| k.owner).min());
    }

    fn choose(&self, from: TileCoord) -> Option<EntityId> {
        self.known.iter().filter(|(id, k)| Some(k.owner) == self.victim && !ignored(k.kind)
            && !self.bad_targets.contains_key(*id)).min_by_key(|(id, k)| {
            // THE TOWN CENTER IS THE HEART.  Side production is deliberately ignored
            // until it falls; only then do trainers, economy and finally houses follow.
            let rank = match k.kind {
                B::TownCenter => 0,
                k if trains(k) => 1,
                B::Castle | B::WatchTower | B::GuardTower | B::Keep => 2,
                B::Market | B::Mill | B::LumberCamp | B::MiningCamp | B::Dock => 3,
                B::Farm => 5,
                _ => 4,
            };
            let sticky = i64::from(self.target != Some(**id));
            (rank, sticky, distance_squared(k.at, from), **id)
        }).map(|(id, _)| *id)
    }

    fn fight(&mut self, turn: &mut Turn<'_>, units: &[Unit], enemies: &[Unit], from: TileCoord) {
        if units.is_empty() || enemies.is_empty() || !self.due("fight", turn.now, 2 * turn.hz) { return; }
        let armed: Vec<Unit> = enemies.iter().filter(|e| e.is_military()).copied().collect();
        let targets = if armed.is_empty() { enemies } else { &armed };
        let mut volleys = BTreeMap::<EntityId, Vec<EntityId>>::new();
        for u in units.iter().take(500) {
            let p = rules::unit_profile(u.kind());
            if p.siege { continue; }
            let best = targets.iter().filter(|e| near(e.tile(), u.tile(), 20) || near(e.tile(), from, 27))
                .min_by_key(|e| {
                    let bonus = i64::from(rules::unit_counter_bonus(u.kind(), e.kind()));
                    let danger = i64::from(rules::unit_counter_bonus(e.kind(), u.kind()));
                    (distance_squared(e.tile(), u.tile()) - 30 * bonus + 18 * danger, e.id())
                });
            if let Some(e) = best {
                if u.state.attack_target != Some(e.id()) { volleys.entry(e.id()).or_default().push(u.id()); }
            }
        }
        for (target, ids) in volleys.into_iter().take(12) {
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
        // One destination for the whole host.  Chunks only satisfy the order size
        // limit; unlike location parties they cannot become separate armies.
        let mut ids = Vec::new();
        for u in units.iter().take(500) {
            if near(u.tile(), to, 4) { continue; }
            let fresh = self.march_sent.get(&u.id()).is_some_and(|(goal, at)| near(*goal, to, 3) && turn.now < *at + wait);
            if fresh { continue; }
            self.march_sent.insert(u.id(), (to, turn.now));
            ids.push(u.id());
        }
        for part in ids.chunks(50).take(10) {
            self.send(turn, Order::FormationMove { units: part.to_vec(), formation: Formation::Box,
                to, queued: false, attack_move: true }, Ask::Goal(to));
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
            let at = if index == 0 { TileCoord::new(w - 1 - home.x, h - 1 - home.y) } else {
                let n = (index - 1) as i32;
                TileCoord::new((2 * (n % 5) + 1) * w / 10, (2 * ((n / 5) % 5) + 1) * h / 10)
            };
            let at = self.standable(turn.world, at);
            self.search_goal = Some((at, turn.now + 100 * turn.hz));
        }
        if let Some((goal, _)) = self.search_goal {
            let leg = if distance_squared(center, goal) > 1600 { toward(center, goal, 30) } else { goal };
            let to = self.reach(turn, center, self.standable(turn.world, leg), goal);
            ai_march(self, turn, units, to);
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
        let raw = if index == 0 { TileCoord::new(w - 1 - home.x, h - 1 - home.y) } else {
            let n = (index - 1) as i32;
            TileCoord::new((2 * (n % 5) + 1) * w / 10, (2 * ((n / 5) % 5) + 1) * h / 10)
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
        // Fog follows the host throughout a campaign, not an empty patch at home.
        let view = center.or(scout).unwrap_or(home);
        turn.orders.focus_view(Some(view));
    }
}

// Keep search's call visually identical to the other whole-host marches.
fn ai_march(ai: &mut Ai, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord) {
    ai.march(turn, units, to, 8 * turn.hz);
}

fn ignored(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Road | B::Bridge | B::FishTrap)
}

fn kind_strength(kind: U) -> f64 {
    let c = rules::unit_cost(kind);
    f64::from((c.food + c.wood + c.gold).max(40)) / 60.0
}

fn strength(units: &[Unit]) -> f64 {
    units.iter().map(|u| kind_strength(u.kind()) * (0.3 + 0.7 * f64::from(u.health()))).sum()
}
