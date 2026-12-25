//! The siege train: rams and an infantry escort take one realm apart. Every building of the base
//! in front gets its own party, the nearest first: rams for forts and workshops, the escort for
//! whoever defends and then for the soft buildings. A home guard is what the train left behind.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct War {
    train: BTreeSet<EntityId>,
    victim: Option<u64>,
    /// The building the train walks to.
    front: Option<EntityId>,
    /// When the victim last had something that keeps him alive.
    heart: u64,
    anchor: Option<(EntityId, i64, u64)>,
    launches: u32,
    rest_until: u64,
    feared: BTreeMap<u64, u64>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    pub fallen: BTreeSet<EntityId>,
    /// Enemy soldiers seen lately: whose, when, worth.
    foes: BTreeMap<EntityId, (u64, u64, f64)>,
    /// Enemy Villagers seen lately.
    prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
    spy: Option<EntityId>,
    swept: BTreeMap<TileCoord, u64>,
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    place: Option<TileCoord>,
    looking: usize,
    mood: &'static str,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "train {} {} at {:?} victim {:?} launches {}",
            self.train.len(),
            self.mood,
            self.place,
            self.victim,
            self.launches
        )
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::GuardTower | B::Keep | B::WatchTower)
}

/// What keeps a realm in the game.
fn trains(kind: B) -> bool {
    matches!(
        kind,
        B::TownCenter
            | B::Barracks
            | B::ArcheryRange
            | B::Stable
            | B::SiegeWorkshop
            | B::Castle
            | B::Dock
            | B::Monastery
            | B::Market
            | B::Wonder
    )
}

/// Lower goes first, in tiles of walking it is worth.
fn rank(kind: B) -> i64 {
    match kind {
        B::Castle => -4,
        B::TownCenter => -14,
        B::SiegeWorkshop | B::Stable | B::ArcheryRange | B::Barracks => -8,
        B::GuardTower | B::Keep | B::WatchTower => 0,
        B::Monastery | B::Market | B::Wonder | B::Dock => 6,
        B::House => 26,
        _ => 20,
    }
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            let edge = if p.siege {
                0.3
            } else if rider && price > 90 {
                1.7
            } else {
                1.0
            };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                ranged: p.range >= 3,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for (who, _, worth) in self.war.foes.values() {
            *sums.entry(*who).or_default() += worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    fn watch(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies {
            let owner = self.owner_index(e.owner());
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (owner, e.tile(), turn.now));
            } else if e.is_military() && !(e.state.can_auto_scout && turn.world.seconds() < 900) {
                let worth = self.profile(e.kind()).worth;
                self.war.foes.insert(e.id(), (owner, turn.now, worth));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = std::mem::take(&mut self.war.fallen);
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (_, tile, at)| {
            now < *at + 200 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let rider = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() || u.kind() == rider)
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval);
        if world.seconds() < 60 && self.war.spy.is_none() {
            self.war.spy = soldiers.iter().find(|u| u.kind() == rider).map(Unit::id);
        }
        let spy = soldiers.iter().find(|u| Some(u.id()) == self.war.spy).copied();
        soldiers.retain(|u| Some(u.id()) != self.war.spy && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch(turn, &soldiers, &enemies);
        if let Some(spy) = spy {
            self.scout(turn, home, spy);
        }

        let seeker = self.seek(turn, home, &soldiers);
        soldiers.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let alive: BTreeSet<EntityId> = soldiers.iter().map(Unit::id).collect();
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.train.retain(|id| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        let train: Vec<Unit> =
            soldiers.iter().filter(|u| self.war.train.contains(&u.id())).copied().collect();
        let reserve: Vec<Unit> =
            soldiers.iter().filter(|u| !self.war.train.contains(&u.id())).copied().collect();

        // --- Home.
        let holdings: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .filter(|b| near(b.center(), home, 70))
            .map(|b| b.center())
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), home, 28) || holdings.iter().any(|t| near(e.tile(), *t, 11)))
            .take(120)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = self.worth(&armed);
        let coming = self.worth(&reserve);
        if !train.is_empty()
            && danger > coming * 1.2 + 6.0
            && (gap(mean(&train), home) < 90.0 || danger > 18.0)
        {
            eprintln!("{}s train called home: {danger:.0} against {coming:.0}", world.seconds());
            self.war.train.clear();
            self.war.sent.clear();
            self.war.rest_until = turn.now + 40 * turn.hz;
            self.war.mood = "recalled";
            return;
        }
        let present: Vec<Unit> =
            reserve.iter().filter(|u| near(u.tile(), home, 60)).copied().collect();
        let guard_here = self.worth(&present);
        if danger > guard_here * 1.2 + 1.0 {
            // Outnumbered: stand under the arrows of the town, fight only what comes there.
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 10)).copied().collect();
            let engaged = self.fight(turn, &present, &close, 12);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = self.standable(world, home);
            self.march(turn, &free, at, 5, false);
        } else {
            self.defend(turn, home, &reserve, &raiders);
        }

        // --- Launch and reinforce.
        let advanced =
            matches!(world.economy().map(|e| e.age()), Some(Age::Castle | Age::Imperial));
        let ready = turn.now >= self.war.rest_until && danger < 4.0;
        let guard = self.worth(&present);
        let rams = present.iter().filter(|u| self.profile(u.kind()).siege).count();
        if train.is_empty() {
            self.war.place = None;
            let need = 30.0 + 12.0 * f64::from(self.war.launches.min(6));
            let victim = self.next_victim(turn, home, home);
            let foe = victim.map_or(0.0, |v| self.foe_strength(Some(v)));
            let siege = advanced && rams >= 3 && guard > need;
            let flood = guard > 100.0 || (world.seconds() > 2700 && guard > 45.0);
            if ready && (siege || flood) && guard > 1.1 * foe {
                self.war.launches += 1;
                // A few always stay with the fields.
                let stay = if present.len() >= 40 { present.len() / 8 } else { 0 };
                let mut left = stay;
                for u in &present {
                    if left > 0 && !self.profile(u.kind()).siege {
                        left -= 1;
                    } else {
                        self.war.train.insert(u.id());
                    }
                }
                self.war.victim = victim;
                self.war.heart = turn.now;
                self.war.mood = "leaving";
                eprintln!(
                    "{}s train leaves with {} ({rams} siege) at {victim:?}",
                    world.seconds(),
                    present.len()
                );
            }
        } else {
            // New soldiers follow in waves big enough to survive the road.
            if ready && (present.len() >= 26 || (rams >= 3 && present.len() >= 12)) {
                let mut left = 8usize;
                for u in &present {
                    if left > 0 && !self.profile(u.kind()).siege {
                        left -= 1;
                    } else {
                        self.war.train.insert(u.id());
                    }
                }
            }
            self.campaign(turn, home, &train, &enemies);
        }
        self.look(turn, home, seeker, danger > 0.0);
    }

    /// Whoever is at home fights raiders; whoever is far from home walks back.
    fn defend(&mut self, turn: &mut Turn<'_>, home: TileCoord, reserve: &[Unit], raiders: &[Unit]) {
        if reserve.is_empty() {
            return;
        }
        let engaged = if raiders.is_empty() {
            BTreeSet::new()
        } else {
            self.fight(turn, reserve, raiders, 24)
        };
        let free: Vec<Unit> =
            reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        let at = raiders
            .iter()
            .min_by_key(|e| (!e.is_military(), distance_squared(e.tile(), home), e.id()))
            .map(Unit::tile)
            .unwrap_or_else(|| {
                let (w, h) = turn.world.map_size();
                let to = self.goal(home).unwrap_or(TileCoord::new(w / 2, h / 2));
                toward(home, to, 9)
            });
        let at = self.standable(turn.world, at);
        self.march(turn, &free, at, 7, true);
    }

    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// Whom to take apart: near, able to train, weak, not feared.
    fn next_victim(&self, turn: &Turn<'_>, from: TileCoord, home: TileCoord) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 22.0;
        }
        for (owner, _, worth) in self.war.foes.values() {
            *burden.entry(*owner).or_default() += worth * 0.35;
        }
        self.known
            .iter()
            .filter(|(id, k)| trains(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let mut score = gap(k.center(), from)
                    + 0.5 * gap(k.center(), home)
                    + burden.get(&k.owner).copied().unwrap_or(0.0).min(110.0);
                if self.war.feared.get(&k.owner).is_some_and(|until| *until > turn.now) {
                    score += 260.0;
                }
                (score, k.owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    fn keep_victim(&mut self, turn: &Turn<'_>, from: TileCoord, home: TileCoord) {
        if let Some(victim) = self.war.victim {
            let rest = |heart: bool| {
                self.known.iter().any(|(id, k)| {
                    k.owner == victim
                        && !harmless(k.kind)
                        && !self.bad_target(*id)
                        && (!heart || trains(k.kind))
                })
            };
            if rest(true) {
                self.war.heart = turn.now;
                return;
            }
            let people = self.war.prey.values().any(|(owner, _, _)| *owner == victim);
            if (people && turn.now < self.war.heart + 180 * turn.hz)
                || (rest(false) && turn.now < self.war.heart + 100 * turn.hz)
            {
                return;
            }
            eprintln!("{}s victim {victim} can train nobody that we know", turn.world.seconds());
        }
        self.war.victim = self.next_victim(turn, from, home);
        self.war.heart = turn.now;
    }

    /// Everything the marching train does.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        train: &[Unit],
        enemies: &[Unit],
    ) {
        let world = turn.world;
        self.keep_victim(turn, mean(train), home);
        let mut rams = Vec::new();
        let mut escort = Vec::new();
        for u in train {
            if self.profile(u.kind()).siege {
                rams.push(*u);
            } else {
                escort.push(*u);
            }
        }
        // The head: where most of the train stands. Rams set it, being the slowest.
        let body: &[Unit] = if rams.len() >= 2 { &rams } else { train };
        let step = body.len().div_ceil(40).max(1);
        let sample: Vec<TileCoord> = body.iter().step_by(step).map(Unit::tile).collect();
        let aim = self
            .war
            .front
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .unwrap_or(home);
        let center = body
            .iter()
            .max_by_key(|u| {
                let company = sample.iter().filter(|o| near(**o, u.tile(), 12)).count();
                (company, -distance_squared(u.tile(), aim), u.id())
            })
            .map_or(home, Unit::tile);
        self.war.place = Some(center);
        let spread = 16 + (train.len() as f64).sqrt() as i32;
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            train.iter().partition(|u| near(u.tile(), center, spread));

        let close: Vec<Unit> =
            enemies.iter().filter(|e| near(e.tile(), center, spread + 1)).copied().collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let behind = self.worth(&late);
        if train.len() < 6 || (theirs > 8.0 && ours + behind * 0.5 < 0.65 * theirs) {
            eprintln!(
                "{}s retreat, {ours:.0} against {theirs:.0}, train {}",
                world.seconds(),
                train.len()
            );
            if let Some(victim) = self.war.victim.take() {
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
            }
            self.war.train.clear();
            self.war.sent.clear();
            self.war.rest_until = turn.now + 30 * turn.hz;
            self.war.mood = "retreat";
            return;
        }

        // Stragglers come up; rams are never left behind, lost foot soldiers go home.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 8, true);

        // The nearest building of the victim is the front.
        let victim = self.war.victim;
        let front = self
            .known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .min_by_key(|(id, k)| {
                let held = if self.war.front == Some(**id) { 8 } else { 0 };
                (gap(k.center(), center) as i64 + rank(k.kind) - held, **id)
            })
            .map(|(id, k)| (*id, *k));
        self.war.front = front.map(|(id, _)| id);

        let fighters: Vec<Unit> =
            escort.iter().filter(|u| near(u.tile(), center, spread)).copied().collect();
        let engaged = self.fight(turn, &fighters, &close, 12);
        let mut free: Vec<Unit> =
            fighters.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();

        let Some((id, k)) = front else {
            self.hunt_or_search(turn, home, &free, center);
            self.march(turn, &rams, meet, 6, false);
            return;
        };
        let distance = gap(center, k.center()) as i64;
        match self.war.anchor {
            Some((last, best, since)) if last == id && engaged.is_empty() && distance + 3 >= best => {
                let patience = if distance < 14 { 240 } else { 150 };
                if turn.now > since + patience * turn.hz {
                    eprintln!("{}s stalled on {:?} at {:?}", world.seconds(), k.kind, k.center());
                    self.bad_targets.insert(id, turn.now + 240 * turn.hz);
                    self.war.anchor = None;
                }
            }
            _ => self.war.anchor = Some((id, distance, turn.now)),
        }

        // --- The base in front, every building with its own plan.
        let mut base: Vec<(i64, EntityId, Known)> = self
            .known
            .iter()
            .filter(|(id, b)| {
                !harmless(b.kind)
                    && !self.bad_target(**id)
                    && near(b.center(), center, 22)
                    && world.building(**id).is_some_and(|w| w.visible)
            })
            .map(|(id, b)| (gap(b.center(), center) as i64 + rank(b.kind), *id, *b))
            .collect();
        base.sort_by_key(|(score, id, _)| (*score, *id));

        if base.is_empty() {
            self.war.mood = "marching";
            // The escort walks a little ahead of the rams, never far.
            let pace = if rams.len() >= 2 { mean_near(&rams, center) } else { center };
            let leg = if late.len() * 2 > train.len() {
                center
            } else if gap(pace, k.center()) > 24.0 {
                toward(pace, k.center(), 14)
            } else {
                k.center()
            };
            let leg = self.reach(turn, center, leg, k.center());
            self.march(turn, &free, leg, 4, true);
            let far = self.reach(turn, center, k.center(), k.center());
            self.march(turn, &rams, far, 3, false);
            return;
        }
        self.war.mood = "razing";

        // Rams: forts first, then workshops; up to five on one building, each on the nearest left.
        let mut load: BTreeMap<EntityId, usize> = BTreeMap::new();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        for ram in &rams {
            let best = base
                .iter()
                .filter(|(_, id, b)| {
                    load.get(id).copied().unwrap_or(0) < if fort(b.kind) { 6 } else { 3 }
                })
                .min_by_key(|(_, id, b)| {
                    let mut s = gap(ram.tile(), b.center()) as i64 * 2 + rank(b.kind);
                    if fort(b.kind) {
                        s -= 24;
                    }
                    if ram.state.attack_target == Some(*id) {
                        s -= 14;
                    }
                    (s, *id)
                });
            let Some((_, target, _)) = best else { continue };
            *load.entry(*target).or_insert(0) += 1;
            if ram.state.attack_target != Some(*target) || ram.idle() {
                volleys.entry(*target).or_default().push(ram.id());
            }
        }

        // The escort: soft buildings always, forts only in numbers or when no ram does it.
        let strong = free.len() >= 24;
        let mut posted = Vec::new();
        for (_, target, b) in &base {
            if free.is_empty() {
                break;
            }
            let manned = load.get(target).copied().unwrap_or(0) > 0;
            if fort(b.kind) && !strong {
                continue;
            }
            let want = match b.kind {
                B::TownCenter | B::Castle => if manned { 8 } else { 40 },
                B::House => 5,
                k if fort(k) => 14,
                _ => 12,
            };
            free.sort_by_key(|u| {
                (u.state.attack_target != Some(*target), distance_squared(u.tile(), b.center()), u.id())
            });
            let party: Vec<Unit> = free.drain(..want.min(free.len())).collect();
            for u in &party {
                if (u.state.attack_target != Some(*target) || u.idle())
                    && self.fresh(u, b.center(), turn.now, 5 * turn.hz)
                {
                    volleys.entry(*target).or_default().push(u.id());
                }
            }
        }
        posted.append(&mut free);
        for (target, units) in volleys {
            for part in units.chunks(40) {
                let order = Order::AttackSelection { units: part.to_vec(), target };
                self.send(turn, order, Ask::Raze(target));
            }
        }
        // Whoever has no building guards the rams.
        let post = if rams.is_empty() { toward(center, k.center(), 4) } else { center };
        let post = self.standable(world, post);
        self.march(turn, &posted, post, 7, true);
    }

    /// Nothing of the victim stands: run down his people, or walk to unseen country.
    fn hunt_or_search(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        units: &[Unit],
        center: TileCoord,
    ) {
        let world = turn.world;
        let game = self
            .war
            .prey
            .values()
            .map(|(_, tile, _)| *tile)
            .min_by_key(|t| (distance_squared(*t, center), *t));
        if let Some(tile) = game {
            self.war.mood = "hunting";
            let to = self.standable(world, tile);
            let to = self.reach(turn, center, to, tile);
            self.march(turn, units, to, 3, true);
            return;
        }
        self.war.mood = "searching";
        let goal = self
            .war
            .swept
            .get(&home)
            .copied()
            .filter(|until| *until > turn.now)
            .and(self.war.front.and_then(|id| self.known.get(&id)).map(Known::center));
        let goal = goal.or_else(|| {
            let (w, h) = world.map_size();
            let spots = [
                TileCoord::new(w - 1 - home.x, h - 1 - home.y),
                TileCoord::new(w - 1 - home.x, home.y),
                TileCoord::new(home.x, h - 1 - home.y),
                TileCoord::new(w / 2, h / 2),
                TileCoord::new(w / 6, h / 6),
                TileCoord::new(w * 5 / 6, h / 6),
                TileCoord::new(w / 6, h * 5 / 6),
                TileCoord::new(w * 5 / 6, h * 5 / 6),
            ];
            Some(spots[(world.seconds() as usize / 150) % spots.len()])
        });
        let Some(goal) = goal else { return };
        let to = self.standable(world, goal);
        let to = self.reach(turn, center, to, goal);
        self.march(turn, units, to, 4, true);
    }

    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
        let world = turn.world;
        let to = self.standable(world, to);
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, goal)
        {
            return self.standable(world, edge);
        }
        to
    }

    /// Every soldier gets the best unit to strike at; nobody crowds one victim.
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
            if targets.len() >= 80 {
                break;
            }
            if self.bad_target(e.id()) {
                continue;
            }
            let p = self.profile(e.kind());
            let mut bias = -2.0 * f64::from(1.0 - e.health());
            bias += if !e.is_military() {
                -1.0
            } else if p.siege || p.ranged {
                -6.0
            } else {
                -5.0
            };
            targets.push((*e, bias));
        }
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let p = self.profile(u.kind());
            if p.siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|(e, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, bias)| {
                    let mut s = gap(e.tile(), u.tile()) + bias;
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    let crowd = load.get(&e.id()).copied().unwrap_or(0);
                    let full =
                        if p.ranged { crowd * 4 > u32::from(e.state.hp) } else { crowd >= 4 };
                    if full {
                        s += 4.5;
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
        for (target, units) in volleys.into_iter().take(14) {
            for part in units.chunks(40) {
                let order = Order::AttackSelection { units: part.to_vec(), target };
                self.send(turn, order, Ask::Foe(target));
            }
        }
        engaged
    }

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

    /// Group orders for everyone who is not there and not on the way; only neighbours share one.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                let siege = self.profile(u.kind()).siege;
                let cell = (siege, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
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

    /// While no enemy building is known a few soldiers go to unseen country, each alone, and
    /// the view visits them in turn.
    fn seek(&mut self, turn: &mut Turn<'_>, home: TileCoord, soldiers: &[Unit]) -> Option<TileCoord> {
        let blind = !self.known.iter().any(|(id, k)| trains(k.kind) && !self.bad_target(*id));
        if !blind || turn.world.seconds() < 1400 || soldiers.len() < 12 {
            self.war.seekers.clear();
            return None;
        }
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        let wanted = (soldiers.len() / 8).clamp(3, 10);
        for u in soldiers {
            if self.war.seekers.len() >= wanted {
                break;
            }
            if !self.profile(u.kind()).siege && !self.war.seekers.contains_key(&u.id()) {
                self.war.train.remove(&u.id());
                self.war.seekers.insert(u.id(), (u.tile(), 0));
            }
        }
        let ids: Vec<EntityId> = self.war.seekers.keys().copied().collect();
        let mut seen = Vec::new();
        for id in ids {
            let Some(u) = soldiers.iter().find(|u| u.id() == id) else { continue };
            seen.push(u.tile());
            let (goal, until) = self.war.seekers[&id];
            if (near(goal, u.tile(), 6) || turn.now > until)
                && let Some(to) = self.unseen(turn, home, u.tile())
            {
                self.war.seekers.insert(id, (to, turn.now + 90 * turn.hz));
                self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
            }
        }
        if seen.is_empty() { None } else { Some(seen[turn.world.seconds() as usize / 3 % seen.len()]) }
    }

    /// A reachable place to look at next; it is marked as looked at.
    pub fn unseen(
        &mut self,
        turn: &Turn<'_>,
        home: TileCoord,
        from: TileCoord,
    ) -> Option<TileCoord> {
        let world = turn.world;
        let (w, h) = world.map_size();
        let step = (w.max(h) / 24).max(10);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.war.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                let close = if near(tile, home, 40) { 200 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(8) {
            self.war.swept.insert(tile, turn.now + 120 * turn.hz);
            let spot = self.standable(world, tile);
            if !world.land_known(from) || world.land_reachable(from, spot) {
                return Some(spot);
            }
            if let Some(edge) = world.land_frontier(from, tile) {
                let edge = self.standable(world, edge);
                self.war.swept.insert(tile, turn.now + 1500 * turn.hz);
                if !near(edge, from, 3) {
                    return Some(edge);
                }
            }
        }
        None
    }

    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        if turn.world.seconds() < 150 {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 5 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        if !scout.idle() && !scout.state.auto_scout {
            return;
        }
        if self.due("ride", turn.now, 4 * turn.hz)
            && let Some(to) = self.unseen(turn, home, scout.tile())
        {
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: the train, home often, the seekers.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, seeker: Option<TileCoord>, hit: bool) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking % 4;
        let tile = if slot == 0 || (hit && slot == 2) {
            home
        } else {
            seeker.or(self.war.place).unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}

/// The mean of those near `at`: stragglers do not drag the pace back.
fn mean_near(units: &[Unit], at: TileCoord) -> TileCoord {
    let close: Vec<Unit> = units.iter().filter(|u| near(u.tile(), at, 16)).copied().collect();
    if close.is_empty() { at } else { mean(&close) }
}
