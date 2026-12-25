//! Keep a reserve near the towns and commit a mixed army against one realm at a time.
//! The expedition clears trainers with siege and then searches for the survivors.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    BuildingKind, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask, Visibility,
    distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Tiles from the middle of a Town Center or Castle that its arrows cover, with room to spare.
const ARROWS: i32 = 10;
/// Units in one group order.
const CHUNK: usize = 40;

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub range: u8,
    pub siege: bool,
    pub naval: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    /// Realms that beat a wave: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    field_power: BTreeMap<u64, (f64, u64)>,
    /// When a building that keeps the victim alive was last known.
    heart: u64,
    /// Where each soldier was last sent, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// Enemy Villagers: where and when last seen.
    prey: BTreeMap<EntityId, (TileCoord, u64, u64)>,
    scout_goal: Option<(TileCoord, u64)>,
    /// The soldier who scouts in the dead Scout's place.
    spy: Option<EntityId>,
    looking: u8,
    advance: Option<(EntityId, i64, u64)>,
    gathering_since: Option<u64>,
    scouts: BTreeMap<EntityId, Option<(TileCoord, u64)>>,
    scout_focus: usize,
    fleet_goal: Option<(EntityId, u64)>,
    entering: BTreeMap<EntityId, u64>,
    raid_until: u64,
    profiles: BTreeMap<u16, Profile>,
    own_profiles: BTreeSet<u16>,
    mood: &'static str,
}

impl War {
    pub fn describe(&self) -> String {
        format!(
            "front {} launches {} victim {:?} {}",
            self.front.len(),
            self.launches,
            self.victim,
            self.mood
        )
    }
}

/// How a group walks: join (fight on the way), advance (leave fighters alone), flee.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pace {
    Join,
    Advance,
    Flee,
}

fn harmless(kind: BuildingKind) -> bool {
    kind.is_wall()
        || kind.is_gate()
        || matches!(
            kind,
            BuildingKind::Farm | BuildingKind::Road | BuildingKind::Bridge | BuildingKind::FishTrap
        )
}

/// A realm lives as long as it can train somebody.
fn trains(kind: BuildingKind) -> bool {
    matches!(
        kind,
        BuildingKind::TownCenter
            | BuildingKind::Barracks
            | BuildingKind::ArcheryRange
            | BuildingKind::Stable
            | BuildingKind::SiegeWorkshop
            | BuildingKind::Castle
            | BuildingKind::Monastery
            | BuildingKind::Market
            | BuildingKind::Dock
            | BuildingKind::Wonder
    )
}

fn fort(kind: BuildingKind) -> bool {
    matches!(
        kind,
        BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::WatchTower
            | BuildingKind::GuardTower | BuildingKind::Keep
    )
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    pub(super) fn note_ram(&mut self, kind: UnitKind, profile: rules::UnitProfile) {
        self.war.profiles.entry(kind as u16).and_modify(|p| {
            p.siege = true;
            p.worth = p.worth.min(0.7);
        }).or_insert(Profile {
            line: profile.line,
            range: profile.range,
            siege: true,
            naval: false,
            worth: 0.6,
        });
    }

    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let mut worth = if price > 0 { f64::from(price) / 70.0 } else { 1.0 };
            // Against Knights: spears count for more than they cost, siege for less.
            if rules::unit_counter_bonus(kind, UnitKind::Knight) > 5 {
                worth *= 1.5;
            }
            if p.siege {
                worth *= 0.3;
            }
            Profile {
                line: p.line,
                range: p.range,
                siege: p.siege,
                naval: p.naval,
                worth,
            }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    fn own_profile(&mut self, turn: &Turn<'_>, kind: UnitKind) {
        let Some(civ) = turn.world.civilisation() else { return };
        if !self.war.own_profiles.insert(kind as u16) {
            return;
        }
        let Some(actual) = civ.unit_profile(kind) else { return };
        let cost = turn.unit_cost(kind);
        let mut p = self.profile(kind);
        p.line = actual.line;
        p.range = actual.range;
        p.naval = actual.naval;
        p.siege |= actual.siege;
        if !p.siege {
            let price = cost.food + cost.wood + cost.gold;
            if price > 0 {
                p.worth = f64::from(price) / 70.0
                    * if actual.line == UnitKind::Spearman { 1.5 } else { 1.0 };
            }
        }
        self.war.profiles.insert(kind as u16, p);
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let mut soldiers = Vec::new();
        let mut fleet = Vec::new();
        let scout_id = self.scout_id;
        for unit in world.my_units(None).into_iter().filter(|u| (u.is_military() || u.kind() == UnitKind::Scout)
            && u.alive() && Some(u.id()) != scout_id)
        {
            self.own_profile(turn, unit.kind());
            if self.profile(unit.kind()).naval {
                fleet.push(unit);
            } else {
                soldiers.push(unit);
            }
        }
        let mut enemies = world.visible_enemies();
        enemies.retain(Unit::alive);
        self.navy(turn, &fleet, &enemies);
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.observe_armies(turn, &enemies);
        self.watch_prey(turn, &soldiers, &enemies);
        self.scout(turn, &soldiers);
        self.explore(turn, home, &soldiers);
        soldiers.retain(|u| Some(u.id()) != self.war.spy && !self.war.scouts.contains_key(&u.id()));

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        let (front, reserve): (Vec<Unit>, Vec<Unit>) = soldiers
            .iter()
            .partition(|u| self.war.front.contains(&u.id()));

        // A standing reserve intercepts raids without sending the expedition home
        // whenever an isolated attacker wanders into sight.
        let towns: Vec<_> = world.my_buildings(Some(BuildingKind::TownCenter))
            .iter().map(|t| t.center()).chain([home]).collect();
        let raid_town = towns.iter().copied().max_by_key(|town| (
            enemies.iter().filter(|e| e.is_military() && near(e.tile(), *town, 31)).count(),
            std::cmp::Reverse(distance_squared(*town, home)),
        )).unwrap_or(home);
        let raiders: Vec<_> = enemies.iter()
            .filter(|e| e.is_military() && near(e.tile(), raid_town, 34))
            .copied().collect();
        let danger = self.worth(&raiders);
        let guard = self.worth(&reserve);
        let raid = raiders.iter().min_by_key(|e| distance_squared(e.tile(), raid_town)).map(Unit::tile);
        self.strongpoint(turn, &reserve, &raiders, guard, danger);
        let reserve: Vec<_> = reserve.into_iter().filter(|u| !self.war.entering.contains_key(&u.id())).collect();

        if let Some(raid) = raid {
            if raiders.len() >= 3 {
                self.war.raid_until = turn.now + 42 * turn.hz;
            }
            let town = towns.iter().min_by_key(|t| distance_squared(**t, raid)).copied().unwrap_or(home);
            let losses = self.worker_losses.iter().filter(|(_, t)| near(*t, town, 34)).count();
            let crisis = losses >= 4 && danger > 9.0;
            if (crisis || danger > 12.0) && guard < danger * 0.85 && !front.is_empty()
                && (crisis || near(mean(&front), town, 115)) && self.due("relieve", turn.now, 20 * turn.hz)
            {
                let mut relief = front.clone();
                relief.sort_by_key(|u| (distance_squared(u.tile(), town), u.id()));
                let take = ((danger - guard) as usize + 8)
                    .max(if crisis { relief.len() * 3 / 5 } else { 0 }).min(relief.len());
                for u in &relief[..take] {
                    self.war.front.remove(&u.id());
                }
                let post = self.standable(world, toward(town, raid, 4));
                self.march(turn, &relief[..take], post, 5, Pace::Join);
                self.war.mood = "relieving town";
                self.look(turn, home, Some(town));
                return;
            }
            let local = reserve.iter().filter(|u| near(u.tile(), town, 23)).count();
            let can_intercept = guard >= danger && local * 2 >= reserve.len();
            let can_hold_gate = near(raid, town, 7) && local >= 6 && guard * 1.65 >= danger;
            if can_intercept || can_hold_gate {
                let engaged = self.fight(turn, &reserve, &raiders, &[], 10);
                let free: Vec<_> = reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
                let post = self.standable(world, toward(town, raid, 8));
                self.march(turn, &free, post, 4, Pace::Join);
            } else {
                let post = self.standable(world, toward(town, raid, -4));
                self.march(turn, &reserve, post, 4, Pace::Flee);
            }
        } else {
            // Reinforcements join at their current location. Only the guard gets a home order.
            let keep = if front.is_empty() || turn.now < self.war.raid_until {
                reserve.len()
            } else {
                (soldiers.len() / 4).clamp(14, 72)
            };
            let mut guards = reserve.clone();
            let nearest = |u: &Unit| towns.iter().copied()
                .min_by_key(|t| distance_squared(*t, u.tile())).unwrap_or(home);
            guards.sort_by_key(|u| (distance_squared(u.tile(), nearest(u)), u.id()));
            for u in guards.drain(keep.min(guards.len())..) {
                self.war.front.insert(u.id());
            }
            let mut posts = BTreeMap::<TileCoord, Vec<Unit>>::new();
            for u in guards {
                posts.entry(nearest(&u)).or_default().push(u);
            }
            for (town, guard) in posts {
                if guard.iter().any(|u| !near(u.tile(), town, 9)) {
                    let post = self.standable(world, town);
                    self.march(turn, &guard, post, 8, Pace::Advance);
                }
            }
        }

        if front.is_empty() {
            let castle = world.economy().is_some_and(|e| e.age() >= aoe_sdk::Age::Castle);
            let workers = world.my_units(Some(UnitKind::Villager)).len();
            let first = (workers * 2 / 3).clamp(46, 105) + self.war.launches.min(5) as usize * 7;
            if castle && reserve.len() >= first && turn.now >= self.war.retreat_until
                && turn.now >= self.war.raid_until && danger < 3.0
            {
                let mut wave = reserve;
                let keep = (wave.len() / 3).clamp(18, 88);
                wave.sort_by_key(|u| (
                    rules::unit_profile(u.kind()).siege,
                    towns.iter().map(|t| distance_squared(*t, u.tile())).min().unwrap_or(0),
                    u.id(),
                ));
                let departure: Vec<_> = wave[keep..].iter().copied()
                    .filter(|u| towns.iter().any(|at| near(u.tile(), *at, 42))).collect();
                let rams = departure.iter().filter(|u| self.profile(u.kind()).siege).count();
                let worth = self.worth(&departure);
                let goal = self.known.iter().filter(|(id, k)| trains(k.kind)
                    && !self.bad_target(**id) && !self.war.feared.contains_key(&k.owner)
                    && worth >= self.enemy_power(k.owner, turn.now, turn.hz) * 1.35 + 10.0)
                    .map(|(_, k)| {
                        let score = gap(k.center(), home)
                            + 1.5 * self.enemy_power(k.owner, turn.now, turn.hz)
                            + if k.kind == BuildingKind::Dock { 100.0 } else { 0.0 };
                        (score, k.owner)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                if departure.len() < 24 || rams == 0 && departure.len() < 55 || goal.is_none() {
                    self.look(turn, home, None);
                    return;
                }
                self.war.launches += 1;
                self.war.front = departure.iter().map(Unit::id).collect();
                self.war.advance = None;
                self.war.gathering_since = None;
                self.war.victim = goal.map(|(_, owner)| owner);
                eprintln!("{}s march with {}, left {} home", world.seconds(), departure.len(), wave.len() - departure.len());
            }
            self.look(turn, home, None);
            return;
        }
        let place = self.campaign(turn, home, &front, &enemies);
        self.look(turn, home, Some(place));
    }

    fn observe_armies(&mut self, turn: &Turn<'_>, enemies: &[Unit]) {
        if !self.due("enemy armies", turn.now, 3 * turn.hz) {
            return;
        }
        let mut totals: BTreeMap<u64, f64> = BTreeMap::new();
        for u in enemies.iter().filter(|u| u.is_military()) {
            let owner = self.owner_index(u.owner());
            *totals.entry(owner).or_default() += self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health()));
        }
        for (owner, total) in totals {
            if total >= self.enemy_power(owner, turn.now, turn.hz) {
                self.war.field_power.insert(owner, (total, turn.now));
            }
        }
    }

    fn enemy_power(&self, owner: u64, now: u64, hz: u64) -> f64 {
        self.war.field_power.get(&owner).map_or(0.0, |&(worth, at)| {
            let age = now.saturating_sub(at) / hz;
            worth * (1.0 - age as f64 / 320.0).max(0.0)
        })
    }

    /// Small groups of foot archers turn a shelter into a static defence until
    /// enough troops arrive to fight in the open.
    fn strongpoint(&mut self, turn: &mut Turn<'_>, reserve: &[Unit], raiders: &[Unit], guard: f64, danger: f64) {
        self.war.entering.retain(|_, until| *until > turn.now);
        if !self.due("strongpoint", turn.now, 5 * turn.hz) {
            return;
        }
        let world = turn.world;
        let mut forts: Vec<_> = world.my_complete_buildings(Some(BuildingKind::TownCenter));
        forts.extend(world.my_complete_buildings(Some(BuildingKind::WatchTower)));
        forts.extend(world.my_complete_buildings(Some(BuildingKind::GuardTower)));
        forts.extend(world.my_complete_buildings(Some(BuildingKind::Castle)));
        for fort in forts {
            let at = fort.center();
            let danger_here = raiders.iter().filter(|e| near(e.tile(), at, 22)
                && !rules::unit_profile(e.kind()).siege).count();
            let bowmen: Vec<_> = fort.garrison().iter()
                .filter(|g| matches!(rules::unit_profile(g.kind).line, UnitKind::Archer | UnitKind::Skirmisher))
                .collect();
            if danger_here == 0 || guard > danger * 1.65 {
                for g in bowmen {
                    self.send(turn, Order::Ungarrison { building: fort.id(), unit: Some(g.id) }, Ask::Other("release guard"));
                }
                continue;
            }

            let spare = usize::from(fort.garrison_capacity()).saturating_sub(fort.garrison().len());
            let wanted = 4_usize.saturating_sub(bowmen.len()).min(spare);
            if danger_here < 3 || wanted == 0 || guard > danger * 1.3
                || self.reserving_shelters()
            {
                continue;
            }
            let mut candidates: Vec<_> = reserve.iter().filter(|u| near(u.tile(), at, 12)
                && !self.war.entering.contains_key(&u.id())
                && matches!(rules::unit_profile(u.kind()).line, UnitKind::Archer | UnitKind::Skirmisher))
                .collect();
            candidates.sort_by_key(|u| (distance_squared(u.tile(), at), u.id()));
            let units: Vec<_> = candidates.into_iter().take(wanted).map(|u| u.id()).collect();
            if !units.is_empty() {
                for id in &units {
                    self.war.entering.insert(*id, turn.now + 12 * turn.hz);
                }
                self.send(turn, Order::GarrisonSelection { units, building: fort.id() }, Ask::Other("shelter guard"));
            }
        }
    }

    fn watch_prey(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            let owner = self.owner_index(e.owner());
            self.war.prey.insert(e.id(), (e.tile(), turn.now, owner));
        }
        let (now, hz) = (turn.now, turn.hz);
        self.war.prey.retain(|_, (tile, at, _)| {
            now < *at + 240 * hz
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// The realm under attack: near, not feared; and then that one until it can train nobody.
    fn pick_victim(&mut self, turn: &Turn<'_>, from: TileCoord, home: TileCoord) {
        let (now, hz) = (turn.now, turn.hz);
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
                self.war.heart = now;
                return;
            }
            // Houses and camps: his last Villagers are near them, but not for ever.
            if rest(false) && now < self.war.heart + 240 * hz {
                return;
            }
            self.war.victim = None;
            eprintln!("{}s victim {victim} can train nobody that we know", now / hz);
        }
        self.war.victim = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| {
                let mut score = gap(k.center(), from) + 0.4 * gap(k.center(), home);
                if self.war.feared.contains_key(&k.owner) {
                    score += 120.0;
                }
                if !trains(k.kind) {
                    score += 150.0;
                }
                (score, k.owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner);
        self.war.heart = now;
    }

    /// Everything the marching army does. Returns where the fight is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        self.pick_victim(turn, mean(front), home);
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.goal(mean(front)))
            .unwrap_or(mean(front));
        let mut cells = BTreeMap::<(i32, i32), usize>::new();
        for u in front {
            *cells.entry((u.tile().x.div_euclid(10), u.tile().y.div_euclid(10))).or_default() += 1;
        }
        let leader = front.iter().min_by_key(|u| {
            let (x, y) = (u.tile().x.div_euclid(10), u.tile().y.div_euclid(10));
            let company: usize = (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (x+dx, y+dy)))
                .filter_map(|cell| cells.get(&cell)).sum();
            (company * 3 < front.len(), distance_squared(u.tile(), aim), u.id())
        }).map_or(home, Unit::tile);
        let radius = (14 + (front.len() as f64).sqrt() as i32 / 2).min(31);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, radius));
        let center = mean(&group);
        let (mut rams, mut riders) = (0, 0);
        for u in &group {
            let p = self.profile(u.kind());
            rams += usize::from(p.siege);
            riders += usize::from(p.line == UnitKind::Knight);
        }
        // Knights hack a Town Center down in half a minute; Castles are for rams or a horde.
        let strong = riders >= 14 || group.len() >= 72 || (rams >= 1 && group.len() >= 12);
        let sieger = (rams >= 2 && group.len() >= 16) || riders >= 45 || group.len() >= 95;

        // Count both sides before standing and fighting.
        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), center, 18))
            .copied()
            .collect();
        let forts: Vec<Known> = self
            .known
            .values()
            .filter(|k| fort(k.kind) && near(k.center(), center, 40))
            .copied()
            .collect();
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let under = forts.iter().filter(|k| near(k.center(), center, 11))
            .map(|k| if k.kind == BuildingKind::Castle { 19.0 } else { 7.0 }).sum::<f64>();
        let theirs = self.worth(&armed) + under;
        let ours = self.worth(&group);
        let beaten = !armed.is_empty() && theirs > 9.0 && ours < 0.92 * theirs;
        if beaten && group.len() * 2 < front.len() {
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 4, Pace::Flee);
            self.war.mood = "falling back";
            return center;
        }
        if beaten || front.len() < 12 {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            if let Some(victim) = self.war.victim.take() {
                self.war.feared.insert(victim, turn.now + 620 * turn.hz);
            }
            self.war.front.clear();
            self.war.sent.clear();
            self.war.retreat_until = turn.now + 25 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, Pace::Flee);
            self.war.mood = "retreat";
            return center;
        }

        // Nobody stays under the arrows of what this army cannot take.
        let taken = |k: &Known| {
            if k.kind == BuildingKind::TownCenter { strong } else { sieger }
        };
        let avoid: Vec<Known> = forts.iter().filter(|k| !taken(k)).copied().collect();
        let mut burnt = BTreeSet::new();
        if let Some(k) = avoid
            .iter()
            .min_by_key(|k| distance_squared(k.center(), center))
        {
            let hot: Vec<Unit> = group
                .iter()
                .filter(|u| near(u.tile(), k.center(), ARROWS - 2))
                .copied()
                .collect();
            if !hot.is_empty() {
                burnt.extend(hot.iter().map(|u| u.id()));
                let out = self.standable(world, toward(k.center(), center, ARROWS + 3));
                self.march(turn, &hot, out, 2, Pace::Flee);
            }
        }
        let cool: Vec<Unit> = group
            .iter()
            .filter(|u| !burnt.contains(&u.id()))
            .copied()
            .collect();
        let engaged = self.fight(turn, &cool, &close, &avoid, 13);
        let free: Vec<Unit> = cool
            .iter()
            .filter(|u| !engaged.contains(&u.id()))
            .copied()
            .collect();
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 8, Pace::Advance);
        let next = self.choose(center, strong, sieger);
        let stretched = group.len() * 5 < front.len() * 3 && engaged.is_empty()
            && next.is_some_and(|(_, k)| near(k.center(), center, 32));
        if stretched {
            let since = *self.war.gathering_since.get_or_insert(turn.now);
            if turn.now < since + 24 * turn.hz {
                self.war.mood = "gathering";
                return center;
            }
        } else {
            self.war.gathering_since = None;
        }

        let mut target = next;
        if let Some((id, k)) = target && self.stuck(turn, id, center, k) {
            if self.breach(turn, center, k, &free) {
                return center;
            }
            self.bad_targets.insert(id, turn.now + 180 * turn.hz);
            target = self.choose(center, strong, sieger);
        }
        self.war.target = target.map(|(id, _)| id);
        let covered = |ai: &Ai, tile: TileCoord| {
            !strong
                && ai
                    .known
                    .values()
                    .any(|k| fort(k.kind) && near(k.center(), tile, ARROWS))
        };
        // Villagers in the open are worth more than any house; a few riders are enough for them.
        let heart = target.is_some_and(|(_, k)| trains(k.kind));
        let game = self
            .war
            .prey
            .values()
            .filter(|(_, _, owner)| self.war.victim.is_none_or(|v| v == *owner))
            .map(|(tile, _, _)| *tile)
            .filter(|t| near(*t, center, 33) && !covered(self, *t))
            .min_by_key(|t| (distance_squared(*t, center), *t));
        let mut free = free;
        if let Some(tile) = game {
            let to = self.reach(turn, center, tile);
            if !heart {
                self.march(turn, &free, to, 3, Pace::Advance);
                self.war.mood = "hunting";
                return center;
            }
            if free.len() >= 18 {
                let mut party: Vec<_> = free.iter().filter(|u| self.profile(u.kind()).line == UnitKind::Knight)
                    .copied().collect();
                party.sort_by_key(|u| (distance_squared(u.tile(), tile), u.id()));
                party.truncate((party.len() / 4).min(6));
                if !party.is_empty() {
                    free.retain(|u| !party.iter().any(|raider| raider.id() == u.id()));
                    self.march(turn, &party, to, 3, Pace::Advance);
                }
            }
        }
        if let Some((id, k)) = target {
            self.war.mood = if strong { "siege" } else { "razing" };
            let shown = world.building(id).is_some_and(|b| b.visible);
            if shown && near(k.center(), center, 17) {
                let mut hands = Vec::new();
                let mut escort = Vec::new();
                for u in &free {
                    if rams > 0 && fort(k.kind) && self.profile(u.kind()).range >= 3 {
                        escort.push(*u);
                        continue;
                    }
                    if u.state.attack_target != Some(id)
                        && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                    {
                        hands.push(u.id());
                    }
                }
                self.strike(turn, hands, id, true);
                if !escort.is_empty() {
                    let source = if near(k.center(), center, 3) { home } else { center };
                    let post = self.reach(turn, center, toward(k.center(), source, ARROWS + 3));
                    self.march(turn, &escort, post, 3, Pace::Flee);
                }
            } else {
                let side = k.area.width().max(k.area.height()) / 2 + 3;
                let stop = self.standable(world, toward(k.center(), center, side));
                let to = self.reach(turn, center, stop);
                self.march(turn, &free, to, 3, Pace::Advance);
            }
            return center;
        }
        // Everything left stands under arrows: circle it, so that no wood line is ever safe.
        let den = self
            .known
            .values()
            .filter(|k| Some(k.owner) == self.war.victim && fort(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, center), *c));
        if let Some(den) = den {
            let step = (turn.now / (35 * turn.hz)) % 8;
            let mut post = None;
            for skip in 0..8 {
                let angle = ((step + skip) % 8) as f64 * std::f64::consts::FRAC_PI_4;
                let at = TileCoord::new(
                    den.x + (angle.cos() * f64::from(ARROWS + 4)).round() as i32,
                    den.y + (angle.sin() * f64::from(ARROWS + 4)).round() as i32,
                );
                let at = self.standable(world, at);
                if !world.land_known(center) || world.land_reachable(center, at) {
                    post = Some(at);
                    break;
                }
            }
            let to = post.unwrap_or_else(|| self.reach(turn, center, den));
            self.march(turn, &free, to, 4, Pace::Advance);
            self.war.mood = "circling";
            return center;
        }
        self.war.mood = "searching";
        self.sweep(turn, &free);
        center
    }

    /// `to` itself, or as near as the known ground allows.
    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord) -> TileCoord {
        let world = turn.world;
        let to = self.standable(world, to);
        if world.land_known(from) && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, to)
            && let Some(stop) = self.standable_from(world, edge, Some(from))
        {
            return stop;
        }
        to
    }

    /// The victim's next building: what trains comes first, forts only in strength.
    fn choose(&self, from: TileCoord, strong: bool, sieger: bool) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| fort(k.kind))
            .filter(|k| if k.kind == BuildingKind::TownCenter { !strong } else { !sieger })
            .map(Known::center)
            .collect();
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .filter(|(_, k)| !shooters.iter().any(|s| near(*s, k.center(), ARROWS + 1)))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    BuildingKind::TownCenter => -18,
                    BuildingKind::Castle => 25,
                    BuildingKind::Dock | BuildingKind::Market => 30,
                    k if trains(k) => 0,
                    BuildingKind::LumberCamp | BuildingKind::MiningCamp | BuildingKind::Mill => 45,
                    _ => 60,
                };
                if self.war.target == Some(**id) {
                    score -= 8;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection {
                units: part.to_vec(),
                target,
            };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to strike at. Returns who has one.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        avoid: &[Known],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<(Unit, f64, Profile)> = enemies
            .iter()
            .filter(|e| {
                !self.bad_target(e.id())
                    && !avoid.iter().any(|k| near(k.center(), e.tile(), ARROWS - 1))
            })
            .copied()
            .collect::<Vec<Unit>>()
            .into_iter()
            .map(|e| {
                let p = self.profile(e.kind());
                // Archers and siege die to a charge; spears are left for last.
                let mut s = -2.0 * f64::from(1.0 - e.health());
                s += if !e.is_military() {
                    if e.kind() == UnitKind::Villager { -1.5 } else { 5.0 }
                } else if p.siege || p.range >= 3 {
                    -6.0
                } else if p.line == UnitKind::Spearman {
                    -3.0
                } else {
                    -4.0
                };
                (e, s, p)
            })
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        let mut counters = BTreeMap::new();
        for u in group {
            let profile = self.profile(u.kind());
            if profile.siege {
                continue;
            }
            let crowd = if profile.range >= 3 { 12 } else { 4 };
            let best = targets
                .iter()
                .filter(|(e, _, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, base, target_profile)| {
                    let mut s = base + gap(e.tile(), u.tile());
                    let bonus = *counters.entry((u.kind() as u16, e.kind() as u16))
                        .or_insert_with(|| rules::unit_counter_bonus(u.kind(), e.kind()));
                    s -= f64::from(bonus.min(18)) * 0.35;
                    if profile.line == UnitKind::Knight && target_profile.line == UnitKind::Spearman {
                        s += 4.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    // Only so many find room around one victim.
                    if load.get(&e.id()).copied().unwrap_or(0) >= crowd {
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
        for (target, units) in volleys {
            self.strike(turn, units, target, false);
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

    /// Group orders for everyone who is not there and not on the way. A formation gathers around
    /// its middle and walks as slowly as its slowest, so only neighbours of one pace share one.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, pace: Pace) {
        if units.is_empty() || self.bad_goals.contains_key(&to) || turn.world.passable(to) == Some(false) {
            return;
        }
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            let fighting = u.state.task == UnitTask::Attacking && pace == Pace::Advance;
            if near(u.tile(), to, slack) || fighting {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self
                .war
                .sent
                .get(&u.id())
                .is_some_and(|(goal, at)| near(*goal, to, 5) && turn.now < at + wait * turn.hz);
            if !same {
                self.war.sent.insert(u.id(), (to, turn.now));
                let slow = self.profile(u.kind()).siege;
                let cell = (slow, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values() {
            let order = Order::FormationMove {
                units,
                formation: Formation::Line,
                to,
                queued: false,
                attack_move: pace != Pace::Flee,
            };
            self.send(turn, order, Ask::Goal(to));
        }
    }

    fn stuck(&mut self, turn: &Turn<'_>, id: EntityId, at: TileCoord, target: Known) -> bool {
        let distance = distance_squared(at, target.center());
        let hp = turn.world.building(id).filter(|b| b.visible).map_or(0, |b| b.state.hp);
        // Moving at least two tiles closer or actually damaging the objective counts as progress.
        let metric = if distance < 20 * 20 && hp > 0 { -1_000_000 + i64::from(hp) } else { distance };
        if let Some((old, best, since)) = self.war.advance && id == old && metric >= best {
            turn.now > since + 60 * turn.hz
        } else {
            self.war.advance = Some((id, metric, turn.now));
            false
        }
    }

    fn breach(&mut self, turn: &mut Turn<'_>, center: TileCoord, target: Known, free: &[Unit]) -> bool {
        let obstruction = self.known.iter()
            .filter(|(_, k)| k.kind.is_gate() || k.kind.is_wall())
            .filter(|(id, k)| !self.bad_target(**id) && near(k.center(), center, 16)
                && turn.world.building(**id).is_some_and(|b| b.visible)
                && distance_squared(k.center(), target.center()) < distance_squared(center, target.center()))
            .min_by_key(|(id, k)| (k.kind.is_wall(), distance_squared(k.center(), center), **id))
            .map(|(id, k)| (*id, *k));
        if let Some((id, k)) = obstruction {
            self.war.mood = "breaching";
            let units = free.iter().filter(|u| u.state.attack_target != Some(id))
                .filter(|u| self.fresh(u, k.center(), turn.now, 6 * turn.hz))
                .map(Unit::id).collect();
            self.strike(turn, units, id, true);
            return true;
        }

        let world = turn.world;
        let to = self.standable(world, toward(target.center(), center, 4));
        if world.land_reachable(center, to) {
            return false;
        }
        let Some(bank) = world.land_frontier(center, to).filter(|b| near(*b, center, 24)) else {
            return false;
        };
        if !self.due("bridge", turn.now, 22 * turn.hz) {
            return false;
        }
        let Some((from, to)) = world.find_bridge_site(bank, to) else { return false };
        if world.my_buildings(Some(BuildingKind::Bridge)).iter().any(|b| !b.complete())
            || !turn.has(turn.building_cost(BuildingKind::Bridge))
        {
            return false;
        }
        let mut workers: Vec<_> = world.my_units(Some(UnitKind::Villager)).into_iter()
            .filter(|u| near(u.tile(), from, 48) && world.land_reachable(u.tile(), from)
                && !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding))
            .collect();
        workers.sort_by_key(|u| (distance_squared(u.tile(), from), u.id()));
        let builders: Vec<_> = workers.iter().take(4).map(Unit::id).collect();
        if builders.is_empty() { return false; }
        if self.bridge_banks.get(&from).is_some_and(|until| *until > turn.now)
            || !turn.pay(turn.building_cost(BuildingKind::Bridge))
        {
            return false;
        }
        self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Bridge(from));
        self.war.advance = None;
        self.war.mood = "bridging";
        true
    }

    fn navy(&mut self, turn: &mut Turn<'_>, fleet: &[Unit], enemies: &[Unit]) {
        if fleet.is_empty() || !self.due("navy", turn.now, 6 * turn.hz) { return; }
        let world = turn.world;
        let center = mean(fleet);
        if let Some(e) = enemies.iter().filter(|e| near(e.tile(), center, 12))
            .min_by_key(|e| (distance_squared(center, e.tile()), e.id()))
        {
            let target = e.id();
            let units = fleet.iter()
                .filter(|u| u.state.attack_target != Some(target)).map(Unit::id).collect();
            self.strike(turn, units, target, false);
            return;
        }
        let dock = self.known.iter().filter(|(id, k)| k.kind == BuildingKind::Dock && !self.bad_target(**id))
            .min_by_key(|(id, k)| (distance_squared(center, k.center()), **id))
            .map(|(id, k)| (*id, *k));
        let Some((id, k)) = dock else { return };
        if world.building(id).is_some_and(|b| b.visible) && near(center, k.center(), 18) {
            let units = fleet.iter().filter(|u| u.state.attack_target != Some(id)).map(Unit::id).collect();
            self.strike(turn, units, id, true);
        } else if self.war.fleet_goal.is_none_or(|(old, until)| old != id || turn.now >= until) {
            let at = k.center();
            let goal = (-6..=6).flat_map(|x| (-6..=6).map(move |y| TileCoord::new(at.x+x, at.y+y)))
                .filter(|t| world.known_water(*t) && !k.area.contains(*t) && !self.bad_goals.contains_key(t))
                .min_by_key(|t| (distance_squared(*t, center), *t));
            if let Some(to) = goal {
                self.war.fleet_goal = Some((id, turn.now + 26 * turn.hz));
                for ship in fleet {
                    self.send(turn, Order::Move { unit: ship.id(), to }, Ask::Goal(to));
                }
            }
        }
    }

    /// Nothing left to attack: squads look at the ground nobody has seen for longest.
    fn sweep(&mut self, turn: &mut Turn<'_>, units: &[Unit]) {
        if units.is_empty() || !self.due("sweep", turn.now, 2 * turn.hz) {
            return;
        }
        let center = mean(units);
        self.cross(turn, center);
        let idle = units.iter().filter(|u| u.idle()).count();
        if idle * 2 >= units.len() && let Some(to) = self.unseen(turn, center) {
            self.march(turn, units, to, 3, Pace::Advance);
        }
    }

    /// Nobody left in reach: bridge towards ground that cannot be walked to, one
    /// direction after another.
    fn cross(&mut self, turn: &mut Turn<'_>, center: TileCoord) {
        if !self.due("cross", turn.now, 20 * turn.hz) {
            return;
        }
        let world = turn.world;
        if !world.land_known(center)
            || world.my_buildings(Some(BuildingKind::Bridge)).iter().any(|b| !b.complete())
            || !turn.has(turn.building_cost(BuildingKind::Bridge))
        {
            return;
        }
        let (w, h) = world.map_size();
        let home = self.home.unwrap_or(center);
        let spots = [
            TileCoord::new(w - 1 - home.x, h - 1 - home.y),
            TileCoord::new(w - 1 - home.x, home.y),
            TileCoord::new(home.x, h - 1 - home.y),
            TileCoord::new(w / 2, h / 2),
            TileCoord::new(w / 8, h / 8),
            TileCoord::new(w * 7 / 8, h / 8),
            TileCoord::new(w / 8, h * 7 / 8),
            TileCoord::new(w * 7 / 8, h * 7 / 8),
        ];
        let start = (turn.now / (60 * turn.hz)) as usize;
        for k in 0..spots.len() {
            let goal = self.standable(world, spots[(start + k) % spots.len()]);
            if world.land_reachable(center, goal) {
                continue;
            }
            let Some(bank) = world.land_frontier(center, goal) else { continue };
            let Some((from, to)) = world.find_bridge_site(bank, goal) else { continue };
            if self.bridge_banks.get(&from).is_some_and(|until| *until > turn.now) {
                continue;
            }
            let mut workers: Vec<_> = world.my_units(Some(UnitKind::Villager)).into_iter()
                .filter(|u| !matches!(u.state.task, UnitTask::Building | UnitTask::Seeding))
                .collect();
            workers.sort_by_key(|u| (distance_squared(u.tile(), from), u.id()));
            let builders: Vec<_> = workers.iter().take(12)
                .filter(|u| world.land_reachable(u.tile(), from))
                .take(4).map(|u| u.id()).collect();
            if !builders.is_empty() && turn.pay(turn.building_cost(BuildingKind::Bridge)) {
                self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Bridge(from));
                return;
            }
        }
    }

    fn explore(&mut self, turn: &mut Turn<'_>, home: TileCoord, soldiers: &[Unit]) {
        if !self.due("explorers", turn.now, 3 * turn.hz) {
            return;
        }
        let useful_target = self.known.iter().any(|(id, k)| trains(k.kind)
            && !self.bad_target(*id)
            && !(k.kind == BuildingKind::Dock && self.war.mood == "searching"));
        let wanted = if soldiers.len() < 18 { 0 }
            else if !useful_target { (soldiers.len() / 13).clamp(2, 6) }
            else if soldiers.len() >= 48 { 2 }
            else { 0 };
        let assigned = &mut self.war.scouts;
        assigned.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        while assigned.len() > wanted {
            assigned.pop_last();
        }
        if assigned.len() < wanted {
            let origin = assigned.keys().filter_map(|id| turn.world.unit(*id)).map(|u| u.tile())
                .collect::<Vec<_>>();
            if let Some(unit) = soldiers.iter()
                .filter(|u| !assigned.contains_key(&u.id()) && Some(u.id()) != self.war.spy)
                .filter(|u| !rules::unit_profile(u.kind()).siege && u.state.task != UnitTask::Attacking)
                .max_by_key(|u| {
                    let range = rules::unit_profile(u.kind()).range;
                    let spread = origin.iter().map(|t| distance_squared(*t, u.tile())).min()
                        .unwrap_or_else(|| distance_squared(home, u.tile()));
                    (u.state.can_auto_scout, range < 3, spread, u.health().to_bits(), u.id())
                })
            {
                assigned.insert(unit.id(), None);
            }
        }
        let ready: Vec<_> = assigned.iter().filter_map(|(id, job)| {
            let unit = turn.world.unit(*id)?;
            let due = job.is_none_or(|(goal, until)| turn.now >= until || near(unit.tile(), goal, 4)
                || (unit.idle() && turn.now + 12 * turn.hz >= until));
            due.then_some((*id, unit.tile()))
        }).collect();
        let slot = (turn.now / (3 * turn.hz)) as usize;
        let next = ready.get(slot % ready.len().max(1)).copied();
        self.war.swept.retain(|_, expires| *expires > turn.now);
        if let Some((id, from)) = next && let Some(to) = self.unseen(turn, from) {
            self.war.scouts.insert(id, Some((to, turn.now + 40 * turn.hz)));
            self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        let home = self.home.unwrap_or(from);
        let (w, h) = world.map_size();
        let step = (w.max(h) / 24).max(10);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let tried = self.war.swept.get(&tile).copied().unwrap_or(0);
                let seen = if tried > turn.now { 1800 } else { 0 };
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                let close = if near(tile, home, 35) { 160 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(4) {
            self.war.swept.insert(tile, turn.now + 150 * turn.hz);
            let frontier = if world.land_reachable(from, tile) { Some(tile) }
                else { world.land_frontier(from, tile) };
            let Some(edge) = frontier.and_then(|t| self.standable_from(world, t, Some(from)))
            else { continue };
            if near(edge, from, 4) || self.bad_goals.contains_key(&edge)
                || (edge != tile && self.war.swept.get(&edge).is_some_and(|t| *t > turn.now))
            {
                continue;
            }
            self.war.swept.insert(edge, turn.now + 70 * turn.hz);
            return Some(edge);
        }
        None
    }

    /// The Scout circles the town for sheep, then rides to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, soldiers: &[Unit]) {
        let world = turn.world;
        let mut eyes = self.scout_id.and_then(|id| world.unit(id)).filter(Unit::alive);
        if eyes.is_none() && self.known.is_empty() && soldiers.len() >= 3 {
            // One soldier takes the dead Scout's place while no enemy is known.
            eyes = soldiers
                .iter()
                .find(|u| Some(u.id()) == self.war.spy)
                .or_else(|| soldiers.iter().find(|u| {
                    !self.war.front.contains(&u.id()) && !self.war.scouts.contains_key(&u.id())
                }))
                .copied();
            self.war.spy = eyes.map(|u| u.id());
        } else {
            self.war.spy = None;
        }
        let Some(scout) = eyes else { return };
        if world.seconds() < 300 && scout.kind() == UnitKind::Scout {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        let at = scout.tile();
        let arrived = self
            .war
            .scout_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || turn.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", turn.now, 2 * turn.hz) {
            return;
        }
        if let Some(to) = self.unseen(turn, at) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.war.sent.insert(scout.id(), (to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: mostly the front, now and then home or the Scout.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, front: Option<TileCoord>) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking = (self.war.looking + 1) % 8;
        let hit = self.reserving_shelters() || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let struck = self.struck_at.unwrap_or(home);
        let main = front.unwrap_or(home);
        let scout = self.scout_id.or(self.war.spy).and_then(|id| turn.world.unit(id))
            .filter(Unit::alive).map(|u| u.tile());
        let late = turn.world.seconds() > 100;
        let explorers = self.war.scouts.len();
        if !hit && explorers > 0 && matches!(self.war.looking, 3 | 7) {
            self.war.scout_focus = (self.war.scout_focus + 1) % explorers;
            if let Some(unit) = self.war.scouts.keys().nth(self.war.scout_focus)
                .and_then(|id| turn.world.unit(*id))
            {
                turn.orders.focus_view(Some(unit.tile()));
                return;
            }
        }
        let tile = match self.war.looking {
            0 | 5 => home,
            2 | 4 if hit => struck,
            4..=6 if front.is_none() && !hit && late => scout.unwrap_or(main),
            3 | 7 if !hit && late => scout.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
