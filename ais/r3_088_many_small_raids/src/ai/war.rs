//! Many small raids. The army is cut into packs; each has its own place to strike, kills
//! Villagers and burns what feeds a realm, and rides away from a stronger force. A small guard
//! stays; raiders at home are met by whoever is nearest.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, PlayerId, ResourceKind as R,
    TileCoord, Unit, UnitKind, UnitTask, Visibility, distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Pack {
    men: BTreeSet<EntityId>,
    goal: Option<(TileCoord, u64)>,
    flight: Option<(TileCoord, u64)>,
    place: TileCoord2,
    mood: &'static str,
}

#[derive(Default, Clone, Copy)]
struct TileCoord2(i32, i32);

impl TileCoord2 {
    fn tile(self) -> TileCoord {
        TileCoord::new(self.0, self.1)
    }
}

#[derive(Default)]
pub struct War {
    packs: Vec<Pack>,
    /// Enemy Villagers seen lately.
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Enemy soldiers seen lately: where, when, worth, rider, owner.
    foes: BTreeMap<EntityId, (TileCoord, u64, f64, bool, PlayerId)>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    /// Places to leave alone until then.
    spent: Vec<(TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    looking: usize,
    alarm: Option<(TileCoord, f64, u64)>,
    dominant: bool,
    flights: u32,
}

impl War {
    pub fn bad_goal(&mut self, tile: TileCoord, until: u64) {
        self.spent.push((tile, until));
    }

    pub fn riders_seen(&self) -> usize {
        self.foes.values().filter(|f| f.3).count()
    }

    pub fn describe(&self) -> String {
        let packs: Vec<String> = self
            .packs
            .iter()
            .map(|p| format!("{}{}@{},{}", p.men.len(), p.mood, p.place.0, p.place.1))
            .collect();
        let foe: f64 = self.foes.values().map(|f| f.2).sum();
        format!(
            "dominant {} flights {} foes {foe:.0} packs {}",
            self.dominant,
            self.flights,
            packs.join(" ")
        )
    }

    /// The army of the strongest realm, as far as it was seen lately.
    fn strongest(&self) -> f64 {
        let mut sums: BTreeMap<PlayerId, f64> = BTreeMap::new();
        for f in self.foes.values() {
            *sums.entry(f.4).or_default() += f.2;
        }
        sums.into_values().fold(0.0, f64::max)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Road | B::Bridge | B::FishTrap)
}

/// How far a building's arrows keep a pack away.
fn arrows(kind: B) -> i32 {
    match kind {
        B::Castle | B::Keep => 11,
        B::TownCenter | B::WatchTower | B::GuardTower => 9,
        _ => 0,
    }
}

/// What is worth a raid, lower is better.
fn prize(kind: B) -> i64 {
    match kind {
        B::LumberCamp | B::MiningCamp => -20,
        B::Mill => -16,
        B::Farm => -8,
        B::Market | B::SiegeWorkshop | B::Monastery => 0,
        B::Stable | B::ArcheryRange | B::Barracks => 4,
        B::TownCenter => 0,
        B::Castle => 25,
        _ => 14,
    }
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

/// The soldier in the thick of the group: the mean of a split group may lie in a river.
fn heart(units: &[Unit]) -> TileCoord {
    let step = units.len().div_ceil(40).max(1);
    let sample: Vec<TileCoord> = units.iter().step_by(step).map(Unit::tile).collect();
    units
        .iter()
        .max_by_key(|u| {
            let company = sample.iter().filter(|t| near(**t, u.tile(), 10)).count();
            (company, u.id())
        })
        .map_or(TileCoord::new(0, 0), Unit::tile)
}

impl Ai {
    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.4 + 0.6 * f64::from(u.health())))
            .sum()
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let (now, hz) = (turn.now, turn.hz);
        let first = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = Vec::new();
        for u in world.my_units(None) {
            if (u.is_military() || u.kind() == first) && !self.profile(u.kind()).naval {
                soldiers.push(u);
            }
        }
        // The starting rider explores for as long as he lives.
        if let Some(at) = soldiers.iter().position(|u| u.kind() == first && u.state.can_auto_scout)
            && world.seconds() < 1500
        {
            let spy = soldiers.remove(at);
            if !spy.state.auto_scout && self.due("autoscout", now, 20 * hz) {
                let order = Order::AutoScout { unit: spy.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
        }
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        self.war.spent.retain(|(_, until)| *until > now);
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.sent.retain(|id, _| alive.contains(id));

        let total = self.worth(&soldiers);
        let strongest = self.war.strongest();
        self.war.dominant = (soldiers.len() >= 60 && total > 2.0 * strongest)
            || (soldiers.len() >= 150 && total > 1.3 * strongest);

        // --- Home: whoever stands at my buildings is met by the nearest.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, 75))
            .map(Building::center)
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                e.is_military()
                    && !(e.state.can_auto_scout && world.seconds() < 900)
                    && (near(e.tile(), home, 26) || holdings.iter().any(|t| near(e.tile(), *t, 9)))
            })
            .take(100)
            .copied()
            .collect();
        if !raiders.is_empty() {
            let w = self.worth(&raiders);
            self.war.alarm = Some((heart(&raiders), w, now));
        }
        let alarm = self.war.alarm.filter(|a| now < a.2 + 12 * hz);
        let mut defenders: BTreeSet<EntityId> = BTreeSet::new();
        if let Some((at, danger, _)) = alarm {
            let mut order: Vec<(i64, EntityId, f64)> = Vec::new();
            for u in &soldiers {
                let p = self.profile(u.kind());
                if !p.siege {
                    order.push((distance_squared(u.tile(), at), u.id(), p.worth));
                }
            }
            order.sort_by_key(|o| (o.0, o.1));
            let mut need = danger * 1.6 + 2.0;
            for (far, id, worth) in order {
                // Far packs come back only for a real army.
                if need <= 0.0 || (far > 90 * 90 && danger < 15.0) {
                    break;
                }
                need -= worth;
                defenders.insert(id);
            }
            let group: Vec<Unit> =
                soldiers.iter().filter(|u| defenders.contains(&u.id())).copied().collect();
            let engaged = self.fight(turn, &group, &raiders, 16);
            let rest: Vec<Unit> =
                group.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = self.standable(world, at);
            self.march(turn, &rest, at, 4, true);
        }

        // --- Packs.
        let mut packs = std::mem::take(&mut self.war.packs);
        for pack in &mut packs {
            pack.men.retain(|id| alive.contains(id) && !defenders.contains(id));
        }
        let size = (soldiers.len() / 7).clamp(6, 36);
        // The rests of beaten packs join the nearest other pack, or go home.
        for i in 0..packs.len() {
            if packs[i].men.is_empty() || packs[i].men.len() * 2 >= size {
                continue;
            }
            let at = packs[i].place.tile();
            let other = (0..packs.len())
                .filter(|j| *j != i && !packs[*j].men.is_empty())
                .map(|j| (distance_squared(packs[j].place.tile(), at), j))
                .filter(|(far, _)| *far < 45 * 45)
                .min();
            let men = std::mem::take(&mut packs[i].men);
            if let Some((_, j)) = other {
                packs[j].men.extend(men);
            }
        }
        packs.retain(|p| !p.men.is_empty());
        let reserve: Vec<Unit> = soldiers
            .iter()
            .filter(|u| {
                !defenders.contains(&u.id()) && !packs.iter().any(|p| p.men.contains(&u.id()))
            })
            .copied()
            .collect();
        let guard = if world.seconds() < 900 { 2 } else { (soldiers.len() / 8).clamp(3, 30) };
        let need = (size + guard).max(8);
        let mut kept: Vec<Unit> = reserve.clone();
        if reserve.len() >= need && !self.known.is_empty() && packs.len() < 14 {
            let mut go: Vec<(bool, i64, EntityId)> = Vec::new();
            for u in &reserve {
                let p = self.profile(u.kind());
                go.push((!p.rider && !p.siege, distance_squared(u.tile(), home), u.id()));
            }
            // Riders leave; the slow ones guard.
            go.sort();
            let men: BTreeSet<EntityId> =
                go.iter().take(reserve.len() - guard).take(size * 2 - 1).map(|g| g.2).collect();
            eprintln!("{}s pack of {} rides out", world.seconds(), men.len());
            kept.retain(|u| !men.contains(&u.id()));
            packs.push(Pack { men, mood: "out", place: TileCoord2(home.x, home.y), ..Pack::default() });
        }
        // The guard waits on the enemy's side of the town.
        if alarm.is_none() && !kept.is_empty() {
            let foe = self
                .known
                .values()
                .map(|k| k.at)
                .min_by_key(|k| (distance_squared(*k, home), *k))
                .unwrap_or_else(|| {
                    let (w, h) = world.map_size();
                    TileCoord::new(w / 2, h / 2)
                });
            let post = self.standable(world, toward(home, foe, 9));
            let post = if world.land_known(home) && !world.land_reachable(home, post) {
                self.standable(world, home)
            } else {
                post
            };
            self.march(turn, &kept, post, 7, true);
        }

        for i in 0..packs.len() {
            let others: Vec<TileCoord> = packs
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .filter_map(|(_, p)| p.goal.map(|g| g.0))
                .collect();
            let mut pack = std::mem::take(&mut packs[i]);
            self.lead(turn, home, &mut pack, &soldiers, &enemies, &others);
            packs[i] = pack;
        }
        self.look(turn, home, &packs, alarm.map(|a| a.0));
        self.war.packs = packs;
    }

    fn watch(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        let (now, hz) = (turn.now, turn.hz);
        for e in enemies {
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (e.tile(), now));
            } else if e.is_military() && !(e.state.can_auto_scout && turn.world.seconds() < 900) {
                let p = self.profile(e.kind());
                let seen = (e.tile(), now, p.worth, p.rider, e.owner());
                self.war.foes.insert(e.id(), seen);
            }
        }
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.1 + 200 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (tile, at)| {
            now < *at + 90 * hz
                && !dead.contains(id)
                && (now < *at + 3 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 3)))
        });
        self.fallen.clear();
    }

    fn lead(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        pack: &mut Pack,
        soldiers: &[Unit],
        enemies: &[Unit],
        others: &[TileCoord],
    ) {
        let world = turn.world;
        let now = turn.now;
        let men: Vec<Unit> =
            soldiers.iter().filter(|u| pack.men.contains(&u.id())).copied().collect();
        if men.is_empty() {
            return;
        }
        let at = heart(&men);
        pack.place = TileCoord2(at.x, at.y);
        let here: Vec<Unit> = men.iter().filter(|u| near(u.tile(), at, 13)).copied().collect();
        let late: Vec<Unit> = men.iter().filter(|u| !near(u.tile(), at, 13)).copied().collect();
        let ours = self.worth(&here);
        let riders = here.iter().filter(|u| self.profile(u.kind()).rider).count() * 2 > here.len();

        // --- Who stands against us.
        let armed: Vec<Unit> = enemies
            .iter()
            .filter(|e| e.is_military() && near(e.tile(), at, 13))
            .copied()
            .collect();
        let mut theirs = 0.0;
        for e in &armed {
            let p = self.profile(e.kind());
            let spear = p.line == UnitKind::Spearman && riders;
            theirs += p.worth * (0.4 + 0.6 * f64::from(e.health())) * if spear { 2.2 } else { 1.0 };
        }
        for k in self.known.values() {
            let reach = arrows(k.kind);
            if reach > 0 && near(k.at, at, reach) {
                theirs += if matches!(k.kind, B::Castle | B::Keep) { 9.0 } else { 4.0 };
            }
        }
        if let Some((to, until)) = pack.flight {
            if now < until && !near(at, to, 4) {
                pack.mood = "f";
                self.march(turn, &men, to, 3, false);
                return;
            }
            pack.flight = None;
        }
        if theirs > 2.0 && theirs > ours * if self.war.dominant { 1.2 } else { 0.85 } {
            if let Some((goal, _)) = pack.goal.take() {
                self.war.spent.push((goal, now + 75 * turn.hz));
            }
            self.war.spent.push((at, now + 45 * turn.hz));
            self.war.flights += 1;
            let to = self.way_out(turn, home, at, mean(&armed));
            pack.flight = Some((to, now + 8 * turn.hz));
            pack.mood = "f";
            self.march(turn, &men, to, 3, false);
            return;
        }

        // --- Somebody to kill.
        let forts: Vec<(TileCoord, i32)> = self
            .known
            .values()
            .filter(|k| arrows(k.kind) > 0)
            .map(|k| (k.at, arrows(k.kind)))
            .collect();
        let bold = self.war.dominant || ours > 30.0;
        let prey: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                let reach = if e.kind() == UnitKind::Villager { 17 } else { 11 };
                near(e.tile(), at, reach)
                    && (bold || !forts.iter().any(|(f, r)| near(*f, e.tile(), *r - 2)))
            })
            .copied()
            .collect();
        if !prey.is_empty() {
            let engaged = self.fight(turn, &here, &prey, 18);
            if !engaged.is_empty() {
                pack.mood = "k";
                if prey.iter().any(|e| e.kind() == UnitKind::Villager) {
                    let spot = pack.goal.map_or(at, |g| g.0);
                    pack.goal = Some((spot, now + 25 * turn.hz));
                }
                let rest: Vec<Unit> =
                    men.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                self.march(turn, &rest, at, 6, true);
                return;
            }
        }

        // --- Something to burn. Forts only for a big pack with rams, or a great one.
        let rams = here.iter().filter(|u| self.profile(u.kind()).siege).count();
        let storm = here.len() >= 40 || (rams >= 2 && here.len() >= 14) || (bold && here.len() >= 24);
        let target = self
            .known
            .iter()
            .filter(|(id, k)| {
                !harmless(k.kind)
                    && near(k.at, at, 14)
                    && !self.bad_targets.contains_key(*id)
                    && (storm || !forts.iter().any(|(f, r)| near(*f, k.at, *r - 1)))
            })
            .map(|(id, k)| {
                let first = if storm && k.kind == B::TownCenter { -30 } else { 0 };
                (prize(k.kind) + first + gap(k.at, at) as i64 * 2, *id, *k)
            })
            .min_by_key(|t| (t.0, t.1));
        if let Some((_, id, k)) = target
            && world.building(id).is_some_and(|b| b.visible)
        {
            pack.mood = "b";
            let mut hands = Vec::new();
            for u in &here {
                if u.state.attack_target != Some(id) && self.fresh(u, k.at, now, 5 * turn.hz) {
                    hands.push(u.id());
                }
            }
            if !hands.is_empty() {
                let order = Order::AttackSelection { units: hands, target: id };
                self.send(turn, order, Ask::Target(id));
            }
            pack.goal = Some((k.at, now + 30 * turn.hz));
            self.march(turn, &late, at, 6, true);
            return;
        }

        // --- On to the next place.
        let done = pack.goal.is_none_or(|(g, until)| {
            now > until || (near(at, g, 6) && world.visibility(g) == Visibility::Visible)
        });
        if done {
            if let Some((old, _)) = pack.goal.take()
                && near(at, old, 10)
            {
                self.war.spent.push((old, now + 90 * turn.hz));
            }
            if let Some(spot) = self.next_spot(turn, home, at, &forts, others, storm) {
                let ride = gap(at, spot) as u64;
                pack.goal = Some((spot, now + (40 + ride) * turn.hz));
            }
        }
        let Some((goal, _)) = pack.goal else {
            pack.mood = "w";
            return;
        };
        let mut to = self.standable(world, goal);
        if world.land_known(at) && !world.land_reachable(at, to) {
            self.bridge(turn, at, goal);
            match world.land_frontier(at, goal) {
                Some(edge) if !near(edge, at, 5) => to = self.standable(world, edge),
                _ => {
                    self.war.spent.push((goal, now + 300 * turn.hz));
                    pack.goal = None;
                    return;
                }
            }
        }
        let to = self.round(turn, at, to, &forts, storm);
        // A straggling pack gathers first.
        if late.len() * 2 > men.len() {
            let meet = self.standable(world, at);
            self.march(turn, &late, meet, 5, true);
            pack.mood = "g";
            return;
        }
        pack.mood = "r";
        self.march(turn, &men, to, 3, true);
    }

    /// Where Villagers were seen, what feeds a realm, the trees and gold round his towns, and
    /// failing all that unseen country.
    fn next_spot(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        at: TileCoord,
        forts: &[(TileCoord, i32)],
        others: &[TileCoord],
        storm: bool,
    ) -> Option<TileCoord> {
        let world = turn.world;
        let mut spots: Vec<(i64, TileCoord)> = Vec::new();
        for (tile, seen) in self.war.prey.values().take(300) {
            spots.push((-40 + ((turn.now - seen) / turn.hz) as i64 / 3, *tile));
        }
        for (id, k) in &self.known {
            if !harmless(k.kind) && !self.bad_targets.contains_key(id) {
                let fort = storm && arrows(k.kind) > 0;
                spots.push((prize(k.kind) - if fort { 40 } else { 0 }, k.at));
            }
        }
        let towns: Vec<Known> =
            self.known.values().filter(|k| k.kind == B::TownCenter).take(10).copied().collect();
        for town in &towns {
            let mut cells: BTreeMap<(i32, i32), (usize, TileCoord)> = BTreeMap::new();
            for kind in [R::Gold, R::Wood] {
                for n in world.resources_in(Some(kind), super::around(town.at, 28)) {
                    let cell = (n.tile.x.div_euclid(14), n.tile.y.div_euclid(14));
                    cells.entry(cell).or_insert((0, n.tile)).0 += 1;
                }
            }
            for (n, tile) in cells.into_values() {
                if n >= 3 {
                    spots.push((12, tile));
                }
            }
        }
        let guards: Vec<(TileCoord, f64)> = self
            .war
            .foes
            .values()
            .filter(|f| turn.now < f.1 + 30 * turn.hz)
            .map(|f| (f.0, f.2))
            .collect();
        let mut ranked: Vec<(i64, TileCoord)> = spots
            .into_iter()
            .filter(|(_, t)| {
                (storm || !forts.iter().any(|(f, r)| near(*f, *t, *r - 1)))
                    && !near(*t, home, 30)
                    && !self.war.spent.iter().any(|(o, _)| near(*o, *t, 8))
                    && (self.war.dominant
                        || guards.iter().filter(|g| near(g.0, *t, 12)).map(|g| g.1).sum::<f64>()
                            < 8.0)
            })
            .map(|(s, t)| {
                // Apart from the other packs: several places at once.
                let crowd = others.iter().filter(|o| near(**o, t, 20)).count() as i64;
                let crowded = if self.war.dominant { 25 } else { 70 };
                (s + gap(at, t) as i64 + crowd * crowded, t)
            })
            .collect();
        ranked.sort_unstable();
        let good = ranked
            .iter()
            .take(8)
            .map(|r| r.1)
            .find(|t| !world.land_known(at) || world.land_reachable(at, self.standable(world, *t)));
        if good.is_some() {
            return good;
        }
        let far = ranked.first().map(|r| r.1);
        self.unseen(turn, home, at).or(far)
    }

    fn unseen(&mut self, turn: &Turn<'_>, home: TileCoord, from: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        let (w, h) = world.map_size();
        let step = (w.max(h) / 16).max(16);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                if world.known_water(tile) || near(tile, home, 40) {
                    continue;
                }
                let swept = self.war.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 500,
                    Visibility::Visible => 3000,
                };
                spots.push((swept + fog + gap(tile, from) as u64 * 3, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, turn.now + 60 * turn.hz);
            let spot = self.standable(world, tile);
            if !world.land_known(from) || world.land_reachable(from, spot) {
                return Some(spot);
            }
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 6)
            {
                return Some(self.standable(world, edge));
            }
        }
        None
    }

    /// Eight ways to ride: the one that leads away from him and past no fort.
    fn way_out(&self, turn: &Turn<'_>, home: TileCoord, at: TileCoord, foe: TileCoord) -> TileCoord {
        const WAYS: [(i32, i32); 8] =
            [(20, 0), (14, 14), (0, 20), (-14, 14), (-20, 0), (-14, -14), (0, -20), (14, -14)];
        let world = turn.world;
        let (w, h) = world.map_size();
        let mut ways: Vec<(i64, TileCoord)> = WAYS
            .iter()
            .map(|d| TileCoord::new(at.x + d.0, at.y + d.1))
            .filter(|t| t.x > 2 && t.y > 2 && t.x < w - 3 && t.y < h - 3)
            .map(|t| {
                let mut score = -3 * gap(t, foe) as i64 + gap(t, home) as i64 / 3;
                score += 40
                    * self
                        .known
                        .values()
                        .filter(|k| arrows(k.kind) > 0 && near(k.at, t, 11))
                        .count() as i64;
                (score, t)
            })
            .collect();
        ways.sort_unstable();
        ways.into_iter()
            .map(|(_, t)| self.standable(world, t))
            .find(|t| !world.land_known(at) || world.land_reachable(at, *t))
            .unwrap_or(home)
    }

    /// A step aside when the straight way leads under a fort's arrows.
    fn round(
        &self,
        turn: &Turn<'_>,
        at: TileCoord,
        to: TileCoord,
        forts: &[(TileCoord, i32)],
        storm: bool,
    ) -> TileCoord {
        let far = gap(at, to);
        if storm || far < 16.0 {
            return to;
        }
        let (dx, dy) = (f64::from(to.x - at.x) / far, f64::from(to.y - at.y) / far);
        let block = forts
            .iter()
            .filter_map(|(f, _)| {
                let (fx, fy) = (f64::from(f.x - at.x), f64::from(f.y - at.y));
                let along = fx * dx + fy * dy;
                let side = fx * dy - fy * dx;
                (along > 2.0 && along < far.min(40.0) && side.abs() < 10.0)
                    .then_some((along, side, *f))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        let Some((_, side, fort)) = block else { return to };
        let turn_by = if side > 0.0 { -1.0 } else { 1.0 };
        let world = turn.world;
        for sign in [turn_by, -turn_by] {
            let step = TileCoord::new(
                fort.x + (dy * 16.0 * sign) as i32,
                fort.y - (dx * 16.0 * sign) as i32,
            );
            let step = self.standable(world, step);
            if !forts.iter().any(|(f, r)| near(*f, step, *r))
                && (!world.land_known(at) || world.land_reachable(at, step))
            {
                return step;
            }
        }
        to
    }

    /// Lay a bridge toward the goal, or finish the one that was begun.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5 || !self.due("bridge", turn.now, 15 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        hands.retain(|v| v.state.task != UnitTask::Building);
        let span = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete());
        if let Some(span) = span {
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: span.id() };
                self.send(turn, order, Ask::Other("bridge hands"));
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) =
            world.find_bridge_site(bank, goal).or_else(|| world.find_bridge_site(at, goal))
        else {
            return;
        };
        if self.bad_sites.iter().any(|(b, _)| *b == from) {
            return;
        }
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(4).map(Unit::id).collect();
        if !builders.is_empty() {
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// Every soldier gets the best enemy to strike: Villagers and bows first, spears last.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let mut targets: Vec<(Unit, f64)> = Vec::new();
        for e in enemies {
            if targets.len() >= 60 {
                break;
            }
            if self.bad_targets.contains_key(&e.id()) {
                continue;
            }
            let p = self.profile(e.kind());
            let hurt = -2.0 * f64::from(1.0 - e.health());
            let value = if e.kind() == UnitKind::Villager {
                -5.0
            } else if !e.is_military() {
                3.0
            } else if p.siege || p.ranged {
                -5.0
            } else if p.line == UnitKind::Spearman {
                0.0
            } else {
                -2.0
            };
            targets.push((*e, value + hurt));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            if self.profile(u.kind()).siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|(e, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, value)| {
                    let mut s = gap(e.tile(), u.tile()) + value;
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    if load.get(&e.id()).copied().unwrap_or(0) >= 4 {
                        s += 5.0;
                    }
                    (s, e.id())
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some((_, best)) = best else { continue };
            engaged.insert(u.id());
            *load.entry(best).or_insert(0) += 1;
            if u.state.attack_target != Some(best) {
                self.war.sent.remove(&u.id());
                volleys.entry(best).or_default().push(u.id());
            }
        }
        for (target, units) in volleys.into_iter().take(10) {
            let order = Order::AttackSelection { units, target };
            self.send(turn, order, Ask::Target(target));
        }
        engaged
    }

    /// True when this soldier has no equal order from the last `wait` ticks.
    fn fresh(&mut self, u: &Unit, to: TileCoord, now: u64, wait: u64) -> bool {
        if let Some((goal, at)) = self.war.sent.get(&u.id())
            && *goal == to
            && now < at + wait
        {
            return false;
        }
        self.war.sent.insert(u.id(), (to, now));
        true
    }

    /// Group orders for everyone who is not there and not on the way.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 4) && turn.now < at + wait * turn.hz
            });
            if !same {
                let p = self.profile(u.kind());
                let cell = (p.rider, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(6) {
            for id in &units {
                self.war.sent.insert(*id, (to, turn.now));
            }
            for part in units.chunks(60) {
                let order = Order::FormationMove {
                    units: part.to_vec(),
                    formation: Formation::Box,
                    to,
                    queued: false,
                    attack_move: fight,
                };
                self.send(turn, order, Ask::Goal(to));
            }
        }
    }

    /// The view covers 128 tiles: the packs in turn, home every fourth glance.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, packs: &[Pack], hit: Option<TileCoord>) {
        if !self.due("look", turn.now, 2 * turn.hz) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking;
        let tile = match hit {
            Some(at) if slot % 2 == 0 => at,
            _ if packs.is_empty() || slot % 4 == 0 => home,
            _ => packs[(slot - slot / 4) % packs.len()].place.tile(),
        };
        turn.orders.focus_view(Some(tile));
    }
}
