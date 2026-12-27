//! Survey one district per pass. The same observations pay for the next town,
//! new camps, and the decision whether to buy supplies at the Market.
use super::{Ai, Ask, Turn, around, gap, near, toward};
use aoe_sdk::{
    Age, Building, BuildingKind as B, Economy, EntityId, Order, ResourceKind as R,
    Tech, TileCoord as Point, TradeResource as Goods, Unit, UnitKind as U, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

type Busy = BTreeSet<EntityId>;

#[derive(Default)]
pub struct Road {
    pub towns: Vec<Point>,
    cursor: usize,
    plots: BTreeMap<Point, Vec<(Point, i32)>>,
    camps: BTreeMap<Point, Vec<(Point, R, i32)>>,
    avoid: BTreeMap<Point, u64>,
    pub forward: Option<Point>,
    pub carts: usize,
    camp: Option<(Point, B, u64)>,
    pub threats: Vec<Point>,
    pub next: Option<Point>,
}

impl Road {
    pub fn describe(&self) -> String {
        format!("{} carts, front {:?} next {:?}", self.carts, self.forward, self.next)
    }
}

impl Ai {
    pub fn prospect(&mut self, t: &Turn<'_>) {
        let w = t.world;
        let towns = &self.road.towns;
        if towns.is_empty() { return; }
        let at = towns[self.road.cursor % towns.len()];
        self.road.cursor += 1;
        let mut blocks: BTreeMap<(i32, i32), [i32; 4]> = BTreeMap::new();
        let mut small: BTreeMap<(i32, i32, usize), (Point, i32)> = BTreeMap::new();
        let kinds = [R::Wood, R::Gold, R::Food, R::Stone];
        for n in w.resources_in(None, around(at, 64)) {
            if self.bad_nodes.contains_key(&n.id) { continue; }
            let p = n.tile;
            let k = match n.kind { R::Wood => 0, R::Gold => 1, R::Food => 2, R::Stone => 3 };
            if k == 2 && w.known_water(p) { continue; }
            let a = i32::from(n.remaining);
            blocks.entry((p.x / 12, p.y / 12)).or_default()[k] += a;
            if k != 2 && near(at, p, 62) {
                let b = small.entry((p.x / 6, p.y / 6, k)).or_insert((p, 0));
                b.1 += a;
                if distance_squared(p, at) < distance_squared(b.0, at) { b.0 = p; }
            }
        }
        let mut plots = Vec::new();
        for &(x, y) in blocks.keys() {
            let p = Point::new(x * 12 + 6, y * 12 + 6);
            if !near(p, at, 64) || towns.iter().any(|q| near(p, *q, 19)) { continue; }
            let mut sum = [0; 4];
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if let Some(b) = blocks.get(&(x + dx, y + dy)) {
                        for i in 0..4 {
                            sum[i] += b[i] / (1 + dx.abs() + dy.abs());
                        }
                    }
                }
            }
            let [wood, gold, food, stone] = sum;
            let score = wood.min(4500) / 40 + gold.min(4000) / 30 + food.min(1200) / 25
                + stone.min(1500) / 38 + if wood > 600 && gold > 400 { 55 } else { 0 };
            plots.push((p, score));
        }
        self.road.plots.insert(at, plots);
        let mut choices = Vec::new();
        for ((_, _, k), (p, n)) in small {
            if n >= 190 { choices.push((p, kinds[k], n)); }
        }
        self.road.camps.insert(at, choices);
    }

    fn next_town(&mut self, t: &Turn<'_>, v: &[Unit], busy: &mut Busy) {
        let w = t.world;
        let towns = &self.road.towns;
        let Some(home) = self.home else { return };
        let second = towns.len() < 2;
        let strong = self.men.len() > 80;
        let enemy = self.war.goal;
        self.road.avoid.retain(|_, until| *until > t.now);
        self.taken_towns.retain(|(_, when)| *when + 900 * t.hz > t.now);
        let forts: Vec<_> = self.known.values().filter(|k| matches!(k.kind, B::Castle | B::TownCenter | B::WatchTower | B::GuardTower | B::Keep)).map(|k| k.center()).collect();
        let mut choices = Vec::new();
        let mut candidate = |p: Point, wealth: i32| {
            let from = towns.iter().min_by_key(|q| distance_squared(p, **q)).copied().unwrap_or(home);
            let d = gap(from, p) as i32;
            if d < if second { 16 } else { 21 } || d > if strong { 110 } else { 65 }
                || self.road.avoid.keys().any(|q| near(*q, p, 7))
                || forts.iter().any(|q| near(*q, p, if strong { 31 } else { 43 }))
                || self.war.danger.iter().any(|q| near(*q, p, 24)) { return; }
            let push = enemy.map_or(0, |goal|{
                let gain = (gap(from, goal) - gap(p, goal)) as i32;
                if strong { gain * 3 } else { gain.max(0) }
            });
            let score = wealth + push + (gap(p, home) as i32).min(110) / 3
                - (d - if second { 27 } else { 39 }).abs() * if second { 6 } else { 3 };
            choices.push((-score, p, from));
        };
        for site in self.road.plots.values().flatten() { candidate(site.0, site.1); }
        for &(p, _) in &self.taken_towns { candidate(p, 430); }
        if let (Some(front), Some(goal)) = (self.road.forward, enemy)
            && strong && gap(front, goal) > 65.0 {
            if let Some(post) = self.routes.post(front, goal) {
                candidate(post, 345);
            } else {
                candidate(toward(front, goal, 44), 205);
            }
        }
        for (x, y) in [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            candidate(Point::new(home.x + 21 * x, home.y + 21 * y), 0);
        }
        choices.sort_unstable();
        let mut tries = 0;
        for (_, place, from) in choices.into_iter().take(12) {
            if !super::land::approach(t, from, place) { continue; }
            let avoid: Vec<_> = self.bad_sites.iter().map(|b| b.0).collect();
            tries += 1;
            if let Some(site) = w.find_build_site(B::TownCenter, place, 10, 0, &avoid)
                && towns.iter().all(|q| !near(*q, site, if second { 12 } else { 17 }))
                && !forts.iter().any(|q| near(*q, site, 19))
                && v.iter().any(|u| !busy.contains(&u.id()) && near(site, u.tile(), 110)) {
                self.road.next = Some(site);
                return;
            }
            self.road.avoid.insert(place, t.now + 95 * t.hz);
            if tries >= 3 { break; }
        }
        // An outpost with no safe district can wait. A crowded start
        // still needs its first two extra training queues.
        if towns.len() < 3 { self.road.next = Some(home); }
    }

    // Drop-offs follow actual resource patches. Avoid sending a new crew to a
    // hostile wood just because the other woods round the capital are gone.
    fn camp_site(&self, t: &Turn<'_>, b: &[Building], kind: R) -> Option<Point> {
        let drop = if kind == R::Wood { B::LumberCamp } else { B::MiningCamp };
        let posts: Vec<_> = b.iter().filter(|h| h.kind() == drop || h.kind() == B::TownCenter).map(Building::center).collect();
        let mut choices = Vec::new();
        for (&town, spots) in &self.road.camps {
            for &(p, k, n) in spots {
                if k != kind || posts.iter().any(|q| near(*q, p, 7))
                    || self.road.avoid.keys().any(|q| near(*q, p, 6)) { continue; }
                choices.push((gap(town, p) as i32 * 4 - n.min(1600) / 35, p, town));
            }
        }
        choices.sort_unstable();
        for (_, p, town) in choices.into_iter().take(10) {
            if self.known.values().any(|k| near(k.center(), p, 19))
                || self.war.danger.iter().any(|q| near(*q, p, 25)) { continue; }
            if super::land::approach(t, town, p) { return Some(p); }
        }
        None
    }

    pub(super) fn gate(&self, home: Point) -> Point {
        self.war.goal.or_else(|| self.known.values().map(|k| k.center()).min_by_key(|p| distance_squared(*p, home)))
            .map_or(home, |p| toward(home, p, 9))
    }

    pub fn towns(&mut self, t: &mut Turn<'_>, e: &Economy) {
        let w = t.world;
        let b = w.my_buildings(None);
        let all = w.my_units(None);
        let v: Vec<_> = all.iter().copied().filter(|u| u.kind() == U::Villager).collect();
        let n = v.len() + b.iter().flat_map(|h| h.garrison()).filter(|g| g.kind == U::Villager).count();
        let tc: Vec<_> = b.iter().filter(|h| h.kind() == B::TownCenter && h.complete()).map(Building::center).collect();
        let Some(home) = tc.first().copied().or_else(|| v.first().map(Unit::tile)).or(self.home) else { return; };
        self.home = Some(home);
        self.road.towns = tc.clone();
        self.road.threats = self.known.values().filter(|k| matches!(k.kind,
            B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep))
            .map(|k|k.center()).collect();
        self.road.plots.retain(|p, _|tc.contains(p));
        self.road.camps.retain(|p, _|tc.contains(p));
        self.road.carts = all.iter().filter(|u| u.kind() == U::TradeCart).count();
        self.men = all.iter().filter(|u| u.is_military() || u.kind() == U::Scout).map(Unit::kind).collect();
        self.plots = b.iter().map(Building::footprint).collect();
        let army = self.men.len();
        let s = e.stockpile();
        let flow = e.state.recent_deliveries;
        let [fed, wood, gold, _] = flow.map(|x| x as usize);
        let total = |k| b.iter().filter(|h| h.kind() == k).count();
        let done = |k| b.iter().filter(|h| h.kind() == k && h.complete()).count();
        let can = |k| w.civilisation().is_none_or(|c| c.building_available(k));
        let studying = |tech| b.iter().any(|h| h.state.queued_technologies().any(|x| x == tech));
        self.starving = w.seconds() > 170 && s.food < 120 && fed < 8 + n;
        self.lean = w.seconds() > 150 && s.food < 150 && fed < n * 13;
        self.woodless = n >= 14 && w.seconds() > 480 && s.wood < 130 && wood * 2<n * 3;
        self.survey(t, home, n, studying(Tech::FeudalAge) || studying(Tech::CastleAge));
        self.tight = can(B::Market) && total(B::Market) == 0 && w.seconds() > 240 && self.start.wood < 1300;
        self.dry = done(B::Market) > 0 && self.start.wood < 700 && wood < n * 2;
        let mut busy: Busy = self.stuck.keys().copied().collect();
        self.refuge(t, home, &v, &b, &mut busy);
        self.wildlife_guard(t, &v, &mut busy);
        if self.due("release", t.now, 4 * t.hz) {
            let danger = w.visible_enemies();
            for h in &b {
                if h.garrison().iter().any(|g| g.kind == U::Villager)
                    && !danger.iter().any(|u| u.is_military() && near(u.tile(), h.center(), 20)) {
                    self.send(t, Order::BackToWork { building: h.id() }, Ask::Other("return"));
                }
            }
        }
        if e.age() < Age::Castle {
            self.run_boom(t, e, home, n, army.saturating_sub(1), &v, &b, &mut busy);
            return;
        }
        let nt = tc.len();
        let front = self.war.goal.and_then(|p| tc.iter().copied().min_by_key(|q| self.routes.from(*q, p)))
            .or_else(|| tc.last().copied()).unwrap_or(home);
        self.road.forward = Some(front);
        let urgent = self.war.alarm > army / 3 + 3 || (self.worker_losses.len() >= 4 && self.war.alarm > 2);
        let short = army*3 < n.saturating_sub(24);
        let pressed = urgent || (short && n >= 58);
        let farms = total(B::Farm);
        let ranges = total(B::ArcheryRange);
        let stables = total(B::Stable);
        let fort = total(B::Castle);
        let max_towns = if w.map_size().0.max(w.map_size().1) < 215 { 6 } else { 15 };
        // A new centre adds a 120 food/minute queue, new houses,
        // farms and a road to defend. Expand in steps as the guard grows.
        let limit = if n < 50 {3} else if n < 85 {4} else {4 + n/32};
        let funded = if nt < 3 {3} else if urgent {nt} else {
            (3 + army/12).min(limit).min(max_towns)
        };
        let goal = if army >= 100 && !self.taken_towns.is_empty() {
            (funded+1).min(max_towns+1)
        } else { funded };
        let settling = total(B::TownCenter) < goal && total(B::TownCenter) == nt;
        self.gold_room = 10 + total(B::MiningCamp) * 12 + nt * 4;
        self.farm_goal = n * if s.food > 1600 { 39 } else if s.food < 220 { 54 } else { 48 } / 100;
        let hungry = farms < n * 32 / 100 && s.food < 300;
        let growing = n < (82 + nt * 55).min(465)
            && (n < 65 || !short || n < 78 + 3*army || s.food > 650);
        self.work_plan(t, e, &b, n, settling, hungry);
        self.exchange(t, e, &b, settling);

        t.bank.food = t.bank.food.saturating_sub((army as u32 / 4).min(500));
        if urgent && n <= 50 { self.train(t, e, &b, army, n, true); }
        self.finish_foundations(t, &v, &b, &mut busy);
        let houses = total(B::House) - done(B::House);
        let margin = e.free_population() as usize + houses * 5;
        let need_homes = margin < (4 + nt * 2 + stables + ranges).min(95);
        if need_homes && houses < 2 + n / 48 {
            let here = tc.get((w.seconds() / 4) as usize % nt.max(1)).copied().unwrap_or(home);
            self.build(t, B::House, here, 19, if margin < 4 { 3 } else { 1 }, &v, &mut busy);
        }
        if done(B::Mill) == 0 && total(B::Mill) == 0 { self.build(t, B::Mill, home, 12, 2, &v, &mut busy); }
        // Keep the reservation until the camp can be paid. A try
        // every few seconds never got the 100 wood between Farm orders.
        if nt >= 2 && n >= 38 {
            self.dropoffs(t, &b, &v, &mut busy, wood, gold, settling);
        }
        let wide = tc.iter().any(|p| !near(*p, home, 43));
        if hungry && nt >= 2 && (farms < n/4 || !pressed) {
            let at = self.farm_town(&tc,&b,&v,home);
            self.field(t, at, &v, &b, &mut busy);
        }
        let priority = pressed || (army < n/2 && n >= 43);
        if priority && (!urgent || n > 50) {
            if n>46 { self.upgrade(t, e, &b, army, n); }
            self.train(t,e,&b,army,n,urgent);
        }
        // A new centre needs a party big enough that walking, rather than
        // construction, sets the time it opens. The next one must wait for it.
        if settling && (nt < 3 || !hungry && !pressed) && (s.stone >= t.building_cost(B::TownCenter).stone || nt == 0) {
            self.start.owed = Some((B::TownCenter, t.now));
            if self.road.next.is_none() && self.due("survey", t.now, 5 * t.hz) {
                self.next_town(t, &v, &mut busy);
            }
            if let Some(p) = self.road.next {
                let place = if p == home && nt > 0 {
                    let d = if w.seconds() % 2 == 0 { 1 } else { -1 };
                    Point::new(home.x + d * 16, home.y - 11)
                } else { p };
                if self.build(t, B::TownCenter, place, 5, (n / 6).clamp(5, 12), &v, &mut busy) {
                    self.road.next = None;
                    self.road.avoid.insert(p, t.now + 130 * t.hz);
                } else if self.no_site.get(&B::TownCenter).is_some_and(|x| *x > t.now + 5 * t.hz) {
                    self.road.next = None;
                    self.road.avoid.insert(p, t.now + 100 * t.hz);
                }
            }
        } else { self.start.owed = None; self.road.next = None; }
        let taking_age = e.age() == Age::Castle && n >= 76 && army >= 30 && !urgent && !studying(Tech::ImperialAge);
        self.purse = 0;
        if taking_age && let Some(r) = super::table().iter().find(|r| r.tech == Tech::ImperialAge)
            && r.building_kinds.iter().filter(|k| done(**k) > 0).count() >= r.building_count
            && !self.bad_techs.contains_key(&(Tech::ImperialAge as u8))
            && let Some(h) = b.iter().filter(|h| h.kind() == B::TownCenter && h.complete()).min_by_key(|h| h.state.production_queue.len()) {
            let cost = t.tech_cost(Tech::ImperialAge);
            if t.pay(cost) {
                self.send(t, Order::Research { building: h.id(), tech: Tech::ImperialAge }, Ask::Study(Tech::ImperialAge));
            } else if s.gold as usize + gold * 3 >= cost.gold as usize && s.food as usize + fed * 2 >= cost.food as usize {
                self.purse = cost.gold;
                t.save(cost);
            }
        }
        if growing {
            let mut queue: Vec<_> = b.iter().filter(|h| h.kind() == B::TownCenter && h.idle()).collect();
            queue.sort_by_key(|h| (v.iter().filter(|u| near(u.tile(), h.center(), 20)).count(), h.id()));
            for h in queue.into_iter().take(if short && n>=55 {2} else {nt}) {
                if t.pay(t.unit_cost(U::Villager)) {
                    self.send(t, Order::Train { building: h.id(), kind: U::Villager }, Ask::Other("villager"));
                }
            }
        }
        self.learn_trades(t, e, &b, !urgent && nt >= 2);
        if !priority { self.upgrade(t, e, &b, army, n); }
        if wide && !urgent { self.caravans(t, &b, n); }

        let front_school = b.iter().any(|h| near(h.center(),front,18) &&
            matches!(h.kind(),B::ArcheryRange | B::Stable));
        let support = (n / 14 + 2).clamp(3, 48);
        let mounted = can(B::Stable);
        let archery = can(B::ArcheryRange);
        let goals = [
            (B::Barracks, 1),
            (B::Blacksmith, 1),
            (B::Market, 1),
            (B::ArcheryRange, usize::from(archery)),
            (B::Stable, usize::from(mounted && n >= 37)),
            (B::ArcheryRange, usize::from(n >= 44) * 2),
            (B::Market, usize::from(wide && n >= 63) * 2),
            (B::SiegeWorkshop, usize::from(army >= 15 || n >= 62)),
            (B::Stable, usize::from(n >= 55) * 2),
            (B::University, usize::from(n >= 65)),
            (B::Barracks, if self.war.riders > 7 {2+n/65} else {1}),
            (B::ArcheryRange, if n > 90 && !front_school && ranges < support { ranges + 1 } else { 0 }),
            (B::ArcheryRange, if mounted { support.div_ceil(2) } else { support * 2 / 3 + 1 }),
            (B::Stable, support / 2 + usize::from(s.food > 650)),
            (B::Barracks, if mounted && archery { 1 + n / 115 } else { support / 2 + 1 }),
            (B::SiegeWorkshop, 1 + n / 148),
            (B::Market, if wide { 1 + n / 90 } else { 1 }),
        ];
        let schools = stables + ranges + total(B::Barracks);
        if schools >= 4 && schools >= n / 18 && !urgent && farms < self.farm_goal && s.food < 330 {
            self.field(t, self.farm_town(&tc, &b, &v, home), &v, &b, &mut busy);
        }
        for (kind, want) in goals {
            if total(kind) >= want || !can(kind) || self.no_site.get(&kind).is_some_and(|x| *x > t.now)
                || aoe_sdk::rules::building_requires(kind).is_some_and(|k| done(k) == 0) { continue; }
            if schools >= 4 && farms < n / 3 && hungry && kind != B::University { break; }
            let place = tc.iter().copied().min_by_key(|p|{
                if kind == B::ArcheryRange && !front_school { return gap(*p,front) as i32; }
                if kind == B::Market {
                    let distance = b.iter().filter(|h| h.kind() == kind)
                        .map(|h| gap(h.center(), *p) as i32).min().unwrap_or(0);
                    let exposed = self.road.threats.iter().any(|q|near(*p,*q,48))
                        || self.war.danger.iter().any(|q|near(*p,*q,36));
                    return if exposed {300-distance} else {-distance};
                }
                let local = b.iter().filter(|h| near(*p, h.center(), 17) &&
                    matches!(h.kind(), B::ArcheryRange | B::Stable | B::Barracks | B::SiegeWorkshop)).count();
                let same = b.iter().filter(|h| h.kind() == kind && near(*p, h.center(), 17)).count();
                let route = gap(*p, front) as i32;
                if kind == B::SiegeWorkshop { return route + same as i32 * 60; }
                route.min(140) + local as i32 * 16 + same as i32 * 27 - if local == 0 { 120 } else { 0 }
            }).unwrap_or(home);
            let point = if kind == B::Market {
                let other = b.iter().find(|h|h.kind()==B::Market).map_or(home, Building::center);
                toward(place,other,-8)
            } else if self.road.threats.iter().any(|q|near(*q,place,27)) {place}
                else {self.gate(place)};
            self.build(t, kind, point, 13, 3, &v, &mut busy);
            break;
        }
        if n > 32 && s.stone < 800 && (s.stone < 130 || n > 66) { self.quarry(t, home, &v, &b, &mut busy); }
        if n >= 55 && s.stone >= t.building_cost(B::Castle).stone + if settling { 100 } else { 0 } && fort < nt {
            let castle_at = tc.iter().filter(|p| !b.iter().any(|h| h.kind() == B::Castle && near(**p, h.center(), 21)))
                .min_by_key(|p| distance_squared(front, **p)).copied();
            if let Some(p) = castle_at { self.build(t, B::Castle, self.gate(p), 12, 9, &v, &mut busy); }
        } else if urgent && s.stone >= 145 && s.wood >= 65 && let Some(p) = self.war.danger.first().copied()
            && !b.iter().any(|h| matches!(h.kind(), B::WatchTower | B::Castle) && near(h.center(), p, 17)) {
            let town = tc.iter().min_by_key(|q| distance_squared(p, **q)).copied().unwrap_or(home);
            self.build(t, B::WatchTower, toward(town, p, 5), 6, 4, &v, &mut busy);
        }
        if !urgent && !priority { self.train(t, e, &b, army, n, false); }
        if farms < self.farm_goal && !hungry && t.bank.wood >= 50 {
            let p = self.farm_town(&tc, &b, &v, home);
            self.field(t, p, &v, &b, &mut busy);
        }
        if !settling && self.woodless && self.boxed { self.open_up(t, home, &v, &b, &mut busy); }
        if s.food < 500 { self.reap(t, &v, &b, &mut busy); }
        self.leash(t, home, &v, &b, &mut busy);
        self.crews(t, e, &v, &b, &mut busy);
        self.hands(t, home, &v, &b, false, &mut busy);
    }

    fn dropoffs(&mut self, t: &mut Turn<'_>, b: &[Building], v: &[Unit], busy: &mut Busy,
                wood: usize, gold: usize, settling: bool) {
        let n = v.len();
        if self.road.camp.is_some_and(|(_, _, expiry)|t.now>expiry) { self.road.camp=None; }
        if self.road.camp.is_none() && self.due("camps",t.now,9*t.hz) {
            let count = |k| b.iter().filter(|h|h.kind()==k).count();
            let mine = count(B::MiningCamp);
            let lumber = count(B::LumberCamp);
            let mut needs = [
                (R::Gold, mine < 1+n/20 && (gold < n*5 || t.bank.gold < 250)),
                (R::Wood, lumber < 2+n/14 && (wood < n*6 || t.bank.wood < 300)),
                (R::Stone, settling && t.bank.stone < 120 && mine < 2+n/20),
            ];
            if lumber==0 || wood<n*4 && t.bank.wood<180 { needs.swap(0,1); }
            for (resource,need) in needs {
                if !need {continue;}
                let kind = if resource==R::Wood { B::LumberCamp } else { B::MiningCamp };
                if b.iter().any(|h|h.kind()==kind && !h.complete()) {continue;}
                if let Some(p) = self.camp_site(t,b,resource) {
                    self.road.camp=Some((p,kind,t.now+40*t.hz));
                    break;
                }
            }
        }
        if let Some((p,kind,_)) = self.road.camp {
            if self.build(t,kind,p,4,3,v,busy) || self.no_site.get(&kind).is_some_and(|x|*x>t.now+4*t.hz) {
                self.road.avoid.insert(p,t.now+95*t.hz);
                self.road.camp=None;
            }
        }
    }

    fn farm_town(&self, tc: &[Point], b: &[Building], v: &[Unit], home: Point) -> Point {
        tc.iter().copied().max_by_key(|p|{
            let workers = v.iter().filter(|u| near(*p, u.tile(), 20)).count() as i32;
            let farms = b.iter().filter(|h| h.kind() == B::Farm && near(*p, h.center(), 20)).count() as i32;
            workers.min(46) - farms * 2 + if farms < 5 && workers >= 4 { 45 } else { 0 }
        }).unwrap_or(home)
    }

    fn work_plan(&mut self, t: &mut Turn<'_>, e: &Economy, b: &[Building], n: usize, settling: bool, hungry: bool) {
        if !self.due("policy", t.now, 5 * t.hz) { return; }
        let s = e.stockpile();
        let seats: Vec<_> = b.iter().filter(|h| h.kind() == B::TownCenter && h.complete()).collect();
        let occupied: Vec<_> = seats.iter().filter(|h| h.garrison().iter().any(|g| g.steward.is_some())).map(|h| h.center()).collect();
        let mut weights: [u8; 4] = if self.dry { [43, 9, 42, 6] }
            else if s.wood < 210 && (hungry || settling || self.woodless) { [35, 41, 17, 7] }
            else if s.gold > 1050 && s.food < 500 { [61, 27, 6, 6] }
            else if s.wood > 950 { [54, 9, 30, 7] }
            else if s.food > 1150 { [30, 32, 31, 7] }
            else if s.food < 160 { [54, 27, 13, 6] }
            else { [44, 28, 21, 7] };
        if s.stone > 790 { weights[0] += weights[3];weights[3] = 0; }
        for h in &seats {
            for g in h.garrison() {
                if let Some(report) = g.steward && (report.weights != weights || report.training || report.cap != 100) {
                    self.send(t, Order::StewardSettings { unit: g.id, weights, cap: 100, training: false }, Ask::Other("policy"));
                }
            }
        }
        let empty = seats.iter().filter(|h| h.garrison().iter().all(|g| g.steward.is_none()));
        let free = t.world.my_units(Some(U::Steward));
        if let Some(u) = free.iter().find(|u| u.idle()) && let Some(h) = empty.clone().min_by_key(|h| distance_squared(u.tile(), h.center())) {
            self.send(t, Order::Garrison { unit: u.id(), building: h.id() }, Ask::Other("manager"));
        }
        if free.is_empty() && n > 100 && !seats.iter().any(|h| h.state.queued_units().any(|k| k == U::Steward))
            && let Some(h) = empty.max_by_key(|h| occupied.iter().map(|p| distance_squared(h.center(), *p)).min())
            && (occupied.is_empty() || occupied.iter().all(|p| !near(h.center(), *p, 85)) && self.men.len() > 90)
            && t.pay(t.unit_cost(U::Steward)) {
            self.send(t, Order::Train { building: h.id(), kind: U::Steward }, Ask::Other("manager"));
        }
    }

    fn exchange(&mut self, t: &mut Turn<'_>, e: &Economy, b: &[Building], settling: bool) {
        let Some(m) = b.iter().find(|h| h.kind() == B::Market && h.complete()) else { return; };
        if !self.due("exchange", t.now, 4 * t.hz) { return; }
        let s = t.bank;
        let price = e.market_prices();
        let buy = if s.wood < 120 && (self.woodless || s.gold > 265) { Some((Goods::Wood, price.wood)) }
            else if settling && s.stone < 100 && (e.state.recent_deliveries[3]<45 || s.gold > 420) { Some((Goods::Stone, price.stone)) }
            else if s.food < 110 && s.gold > 420 { Some((Goods::Food, price.food)) }
            else if s.wood < 320 && s.gold > 1450 { Some((Goods::Wood, price.wood)) }
            else { None };
        let building = m.id();
        if let Some((resource, p)) = buy {
            let cost = aoe_sdk::rules::market_quote(p, true);
            if cost <= s.gold && (cost < 315 || s.gold >= 850 || self.woodless) {
                t.bank.gold -= cost;
                self.send(t, Order::MarketBuy { building, resource }, Ask::Other("import"));
                return;
            }
        }
        if s.gold < if self.purse > 0 { 850 } else { 245 } {
            let resource = if s.stone > 850 || s.stone > 260 && self.woodless { t.bank.stone -= 100; Goods::Stone }
                else if s.food > 900 || s.food > 470 && self.woodless { t.bank.food -= 100; Goods::Food }
                else if s.wood > 720 { t.bank.wood -= 100; Goods::Wood }
                else { return; };
            self.send(t, Order::MarketSell { building, resource }, Ask::Other("export"));
        }
    }

    fn caravans(&mut self, t: &mut Turn<'_>, b: &[Building], n: usize) {
        if self.road.carts >= n.saturating_sub(55) / 5 || self.men.len() < 17 { return; }
        let markets: Vec<_> = b.iter().filter(|h| h.kind() == B::Market && h.complete()).collect();
        for m in &markets {
            if m.idle() && t.bank.gold >= 50 && (self.road.carts < 6 || t.bank.wood>=135)
                && markets.iter().any(|h| !near(m.center(), h.center(), 50))
                && t.world.civilisation().is_none_or(|c|c.has_training(B::Market,|k|k==U::TradeCart)) {
                if !t.pay(t.unit_cost(U::TradeCart)) {
                    if self.road.carts < 4 && t.bank.wood>=45 {t.save(t.unit_cost(U::TradeCart));}
                    break;
                }
                self.send(t, Order::Train { building: m.id(), kind: U::TradeCart }, Ask::Other("cart"));
                if n<120 {break;}
            }
        }
    }
}
