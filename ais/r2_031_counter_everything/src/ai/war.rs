//! Scouting and campaign logistics adapted from Harvest Conquest.
use super::{ Ai, Ask, Known, Turn, gap, near, toward, intel::{Combatant, exchange, fighter} };
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, Visibility,
    distance_squared, rules,
};
use std::collections::{ BTreeMap, BTreeSet };

/// Units in one group order.
const CHUNK: usize = 40;

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    pub victim: Option<u64>,
    pub front_position: Option<TileCoord>,
    /// Last time this realm was seen with a building that can train units.
    heart: u64,
    victim_at: Option<TileCoord>,
    /// Old enemy centres become safe forward expansion sites.
    pub conquered: Vec<TileCoord>,
    /// Realms whose road or siege made no progress; try another while bridges are attempted.
    feared: BTreeMap<u64, u64>,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    scout_goal: Option<(TileCoord, u64)>,
    scout_id: Option<EntityId>,
    last_survey: BTreeMap<u64, u64>,
    pathfinders: BTreeMap<EntityId, (TileCoord, u64)>,
    pub(super) contacts: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    anchor: Option<(EntityId, i64, u16, u64)>,
    values: BTreeMap<UnitKind, f64>,
    mood: &'static str,
    looking: u8,
    pub(super) raid: Option<(TileCoord, u64)>,
    spot: usize,
    best: i64,
    since: u64,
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

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn production(kind: B) -> bool {
    kind.is_imported() || matches!(kind, B::TownCenter|B::Castle|B::Barracks|B::Stable|B::ArcheryRange|B::SiegeWorkshop|B::Monastery|B::Dock)
}

/// A realm is not finished while any of these can replace its army or Villagers.
fn trains(kind: B) -> bool {
    production(kind) || matches!(kind, B::Market)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
}

/// Where an enemy may live: opposite home first, then round the map at the same distance from
/// its middle, then everywhere.
fn search_spots((w, h): (i32, i32), home: TileCoord) -> Vec<TileCoord> {
    let (cx, cy) = (f64::from(w) / 2.0, f64::from(h) / 2.0);
    let (dx, dy) = (f64::from(home.x) - cx, f64::from(home.y) - cy);
    let mut spots = Vec::new();
    for turns in [4, 2, 6, 3, 5, 1, 7] {
        let a = f64::from(turns) * std::f64::consts::FRAC_PI_4;
        spots.push(TileCoord::new(
            ((cx + dx * a.cos() - dy * a.sin()) as i32).clamp(6, w - 7),
            ((cy + dx * a.sin() + dy * a.cos()) as i32).clamp(6, h - 7),
        ));
    }
    spots.push(TileCoord::new(w / 2, h / 2));
    for y in 0..5 {
        for x in 0..5 {
            let x = if y % 2 == 0 { x } else { 4 - x };
            spots.push(TileCoord::new((2 * x + 1) * w / 10, (2 * y + 1) * h / 10));
        }
    }
    spots
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    fn value(&mut self, kind: UnitKind) -> f64 {
        *self.war.values.entry(kind).or_insert_with(|| {
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            if price > 0 { f64::from(price) / 70.0 } else { 1.0 }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units.iter().map(|u| self.value(u.kind()) * (0.32 + 0.68 * f64::from(u.health()))).sum()
    }

    pub fn run_war(&mut self, turn: &mut Turn<'_>, enemies: &[Unit]) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        self.scout(turn, home, enemies);
        self.shore_war(turn, enemies);
        let mut soldiers: Vec<Unit> = world.my_units(None).into_iter()
            .filter(|u| fighter(u) && !u.kind().is_naval() && Some(u.id()) != self.war.scout_id)
            .collect();
        self.war.contacts.retain(|_, (_, p, t)| *t > turn.now && world.visibility(*p) != Visibility::Visible);
        self.pickets(turn, &mut soldiers);
        if world.seconds()>1000 && self.due("coast",turn.now,45*turn.hz) {
            let (w, h) = world.map_size();
            let far = self.goal(home).unwrap_or(TileCoord::new(w - 1 - home.x, h - 1 - home.y));
            self.bridge(turn, home, far);
        }
        for e in enemies {
            if e.kind() == UnitKind::Villager || fighter(e) {
                let owner = self.owner_index(e.owner());
                // Survivors are the realm after its buildings fall. Keep their trail long
                // enough for a host to follow it beyond the edge of the view window.
                let ttl = if e.kind() == UnitKind::Villager { 240 } else { 90 };
                self.war.contacts.insert(e.id(), (owner, e.tile(), turn.now + ttl * turn.hz));
            }
        }

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.war.front.contains(&u.id()));
        self.war.front_position = None;

        // --- Home: whoever is near any of my towns gets fought.
        // Camps and fields far from the Town Center are home too.
        let holdings: Vec<TileCoord> =
            world.my_buildings(None).iter().map(|b| b.center()).collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| {
                near(e.tile(), home, 30) || holdings.iter().any(|t| near(e.tile(), *t, 12))
            })
            .take(100)
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| fighter(e) && !e.kind().is_naval()).copied().collect();
        let (guard, danger) = self.exchange_power(world, &reserve, &armed);
        let threatened = armed.iter().any(|e| near(e.tile(), home, 23))
            || self.war.raid.is_some_and(|(_, until)| turn.now < until);
        let threatened_town = self.war.raid.filter(|(_, until)| turn.now < *until)
            .or_else(|| armed.first().map(|u| (u.tile(), 0)))
            .and_then(|(tile, _)| world.my_complete_buildings(Some(B::TownCenter))
                .iter().min_by_key(|b| distance_squared(b.center(), tile)).map(|b| b.center()))
            .unwrap_or(home);
        if threatened && danger > guard * 1.2 + 7.0 && !front.is_empty() && near(mean(&front), threatened_town, 90) {
            self.war.front.clear();
            self.war.sent.clear();
            self.war.mood = "recalled";
            let post = self.standable(world, threatened_town);
            self.march(turn, &front, post, 7, false);
            return;
        }
        if !raiders.is_empty() && !reserve.is_empty() && danger > guard * 1.1 {
            // Outmatched: stand under the Town Center's arrows and shoot only what comes there.
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), threatened_town, 11)).copied().collect();
            let engaged = self.fight(turn, &reserve, &close, 9);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = self.standable(world, toward(threatened_town, mean(&armed), 4));
            self.march(turn, &free, at, 4, false);
        } else if !raiders.is_empty() && !reserve.is_empty() {
            let engaged = self.fight(turn, &reserve, &raiders, 16);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = raiders
                .iter()
                .min_by_key(|e| (distance_squared(e.tile(), home), e.id()))
                .map_or(home, Unit::tile);
            let at = self.standable(world, at);
            self.march(turn, &free, at, 6, true);
        } else {
            let to = self.goal(home).unwrap_or_else(|| {
                let (w, h) = world.map_size();
                TileCoord::new(w / 2, h / 2)
            });
            let post = self.standable(world, toward(home, to, 9));
            self.march(turn, &reserve, post, 7, true);
        }

        // --- Launch and reinforce.
        let age = world.economy().map(|e| e.age());
        let advanced = matches!(age, Some(aoe_sdk::Age::Castle | aoe_sdk::Age::Imperial));
        let rams = reserve.iter().filter(|u| self.roster.breach(u.kind())).count();
        if front.is_empty() {
            let need = 21 + 4 * self.war.launches.min(4) as usize;
            let strong = reserve.len() >= need && rams >= 2;
            let many = reserve.len() >= need + 20;
            let exposed = self.known.values().any(|k| {
                matches!(k.kind, B::LumberCamp | B::MiningCamp | B::Mill | B::ArcheryRange | B::Stable)
                    && near(home, k.center(), 70)
                    && self.intel.front_power.get(&k.owner).copied().unwrap_or(0.0) < 8.0
                    && !self.known.values().any(|f| f.owner == k.owner && fort(f.kind)
                        && near(f.center(), k.center(), 12))
            });
            let probe = self.war.launches == 0 && age == Some(aoe_sdk::Age::Feudal)
                && reserve.len() >= 17 && exposed;
            let late = world.seconds() > 2850 && reserve.len() >= 22;
            if (strong && advanced || many || late || probe)
                && turn.now >= self.war.retreat_until
                && danger < 4.0
            {
                self.war.launches += 1;
                let hold = if probe { 4 } else if reserve.len() >= 60 { (reserve.len() / 8).min(20) } else { 0 };
                self.war.front = reserve.iter().take(reserve.len() - hold).map(|u| u.id()).collect();
                self.war.anchor = None;
                self.war.victim = None;
                eprintln!("{}s march with {} ({rams} rams)", world.seconds(), reserve.len());
            }
            self.look(turn, home, None, !raiders.is_empty());
            return;
        }
        // New soldiers follow in waves big enough to survive the road.
        // Keep the most recent recruits close to the fields. A few raiders
        // should not be able to recall the entire army in the middle of a siege.
        let hold = (front.len() / 7).min(22);
        if reserve.len() >= 12 + hold && danger < 4.0 {
            self.war.front.extend(reserve.iter().take(reserve.len() - hold).map(|u| u.id()));
        }
        let place = self.campaign(turn, home, &front, enemies);
        self.war.front_position = Some(place);
        self.look(turn, home, Some(place), !raiders.is_empty());
    }

    /// The nearest thing to conquer, seen from `from`.
    fn goal(&self, from: TileCoord) -> Option<TileCoord> {
        self.known
            .values()
            .filter(|k| !harmless(k.kind))
            .map(Known::center)
            .min_by_key(|c| (distance_squared(*c, from), *c))
    }

    /// The realm under attack: the nearest and least fortified, then that one to the end.
    fn pick_victim(&mut self, from: TileCoord, home: TileCoord, now: u64, hz: u64) {
        if let Some(victim) = self.war.victim {
            if self.war.feared.get(&victim).is_some_and(|until| *until > now) {
                self.war.victim = None;
                self.war.target = None;
            } else {
            let living: Vec<&Known> = self.known.values()
                .filter(|k| k.owner == victim && !harmless(k.kind))
                .collect();
            if let Some(heart) = living.iter().find(|k| trains(k.kind)) {
                self.war.heart = now;
                self.war.victim_at = Some(heart.center());
                return;
            }
            // Do not spend the rest of the game razing Houses. For three minutes hunt the
            // remembered workers, then leave even their ruins and conquer somebody else.
            let prey = self.war.contacts.values().any(|(owner, _, until)| {
                *owner == victim && *until > now
            });
            if (!living.is_empty() && now < self.war.heart + 180 * hz)
                || (prey && now < self.war.heart + 240 * hz)
            {
                return;
            }
            if let Some(at) = self.war.victim_at.take() {
                if !self.war.conquered.iter().any(|old| near(*old, at, 8)) {
                    self.war.conquered.push(at);
                    eprintln!("{}s realm {victim} finished; forward town site {at:?}", now / hz);
                }
            }
            self.war.victim = None;
            self.war.target = None;
            }
        }
        self.war.feared.retain(|_, until| *until > now);
        let mut castles: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *castles.entry(k.owner).or_default() += 25.0;
        }
        self.war.victim = self
            .known
            .iter()
            .filter(|(id, k)| !harmless(k.kind) && !self.bad_target(**id)
                && !self.war.feared.contains_key(&k.owner))
            .map(|(_, k)| {
                let fortified = castles.get(&k.owner).copied().unwrap_or(0.0);
                let field_army = self.intel.front_power.get(&k.owner).copied().unwrap_or(0.0).min(55.0);
                (
                    gap(k.center(), from) + 0.6 * gap(k.center(), home) + fortified + 0.9 * field_army + if production(k.kind) { 0.0 } else { 28.0 },
                    k.owner,
                )
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner);
    }

    /// The victim's next building.
    fn choose(&self, from: TileCoord, invest: bool) -> Option<(EntityId, Known)> {
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    B::TownCenter => -45,
                    B::Castle => 12,
                    B::House => 100,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -35,
                    k if trains(k) => -20,
                    _ => 45,
                };
                if !invest {
                    if self.known.values().any(|f| f.owner == k.owner && fort(f.kind)
                        && near(f.center(), k.center(), 11)) {
                        score += if fort(k.kind) { 55 } else { 30 };
                    } else if matches!(k.kind, B::LumberCamp | B::MiningCamp | B::Mill) {
                        score -= 27;
                    }
                }
                if self.war.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k))
    }

    /// Everything the marching army does. Returns where it is.
    fn campaign(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        front: &[Unit],
        enemies: &[Unit],
    ) -> TileCoord {
        let world = turn.world;
        self.pick_victim(mean(front), home, turn.now, turn.hz);
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.goal(mean(front)))
            .unwrap_or(mean(front));
        // The head is the soldier with most company near him, closest to the aim.
        let step = front.len().div_ceil(60).max(1);
        let sample: Vec<TileCoord> = front.iter().step_by(step).map(Unit::tile).collect();
        let lonely = |at: TileCoord| {
            sample.iter().filter(|o| near(**o, at, 12)).count() * 3 < sample.len()
        };
        let leader = front
            .iter()
            .min_by_key(|u| (lonely(u.tile()), distance_squared(u.tile(), aim), u.id()))
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, 18));
        let centroid = mean(&group);
        let center = group.iter().min_by_key(|u| distance_squared(centroid, u.tile())).map_or(leader, Unit::tile);
        if self.due("position",turn.now,180*turn.hz) {
            eprintln!("head {center:?} in group {} late {} aim {aim:?}",group.len(),late.len());
        }

        let close: Vec<Unit> = enemies
            .iter()
            .filter(|e| near(e.tile(), center, 18))
            .copied()
            .collect();
        let armed: Vec<Unit> = close.iter().filter(|e| fighter(e) && !e.kind().is_naval()).copied().collect();
        let (ours, theirs) = self.exchange_power(world, &group, &armed);
        let late_worth = self.worth(&late);
        if front.len() < 10 || (theirs > 6.0 && (ours + late_worth * 0.35) < 0.79 * theirs) {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            self.war.front.clear();
            self.war.sent.clear();
            self.war.retreat_until = turn.now + 30 * turn.hz;
            let post = self.standable(world, toward(home, center, 7));
            self.march(turn, front, post, 5, false);
            self.war.mood = "retreat";
            return center;
        }

        let rams: Vec<Unit> = group
            .iter()
            .filter(|u| self.roster.breach(u.kind()))
            .copied()
            .collect();
        let engaged = self.fight(turn, &group, &close, 11);
        let free: Vec<Unit> = group
            .iter()
            .filter(|u| !engaged.contains(&u.id()))
            .copied()
            .collect();

        let can_breach = !rams.is_empty() || group.len() >= 65;
        let mut target = self.choose(center, can_breach);
        if let Some((id, k)) = target
            && self.stuck(
                turn.now, turn.hz, id, gap(center, k.center()) as i64,
                world.building(id).map_or(u16::MAX, |b| b.state.hp),
            )
        {
            self.bad_targets.insert(id, turn.now + 360 * turn.hz);
            eprintln!("{}s stalled on {:?} at {:?}",world.seconds(),k.kind,k.center());
            // A formation shuffling at a river is not progress. Give this realm a long
            // cooldown and take the host to a reachable one instead of besieging fog forever.
            if let Some(victim) = self.war.victim.take() {
                self.war.feared.insert(victim, turn.now + 600 * turn.hz);
                self.war.target = None;
            }
            target = self.choose(center, can_breach);
        }
        self.war.target = target.map(|(id, _)| id);

        // The stragglers walk to the group, the group waits for them if they are many.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        // Once the trainers are down, the surviving Villagers are the objective. Follow their
        // trails instead of admiring empty Houses or marching back home.
        if target.is_none_or(|(_, k)| !trains(k.kind)) {
            let victim = self.war.victim;
            let prey = self.war.contacts.values()
                .filter(|(owner, tile, until)| {
                    *until > turn.now && Some(*owner) == victim && !near(center, *tile, 3)
                })
                .min_by_key(|(_, tile, _)| distance_squared(center, *tile));
            if let Some((_, tile, _)) = prey {
                self.war.mood = "hunting survivors";
                let to = self.standable(world, *tile);
                self.march(turn, &free, to, 2, true);
                return center;
            }
        }
        let Some((id, k)) = target else {
            self.war.mood = "searching";
            self.search(turn, home, &free, center, late.len() * 2 > front.len() && group.len() < 15 && world.seconds() % 30 < 10);
            return center;
        };
        if world.land_known(center)
            && !world.land_reachable(center, self.standable(world, toward(k.center(), center, 6)))
        {
            self.bridge(turn, leader, k.center());
        }
        let shown = world.building(id).is_some_and(|b| b.visible);
        if shown && near(k.center(), center, 28) {
            self.war.mood = "siege";
            let fortified = fort(k.kind);
            let invest = !fortified || (rams.is_empty() && group.len() >= 65)
                || world.building(id).is_some_and(|b| b.state.hp < 220);
            let mut hands = Vec::new();
            let mut escort = Vec::new();
            for u in &free {
                if invest || self.roster.breach(u.kind()) {
                    if u.state.attack_target != Some(id)
                        && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                    {
                        hands.push(u.id());
                    }
                } else {
                    escort.push(*u);
                }
            }
            self.strike(turn, hands, id, true);
            if !escort.is_empty() {
                let post = self.standable(world, toward(k.center(), center, if k.kind == B::TownCenter { 10 } else { 13 }));
                self.march(turn, &escort, post, 2, false);
            }
            return center;
        }
        self.war.mood = "marching";
        // A straight line toward a known town can lead into a cul-de-sac.
        // Leave pathfinding to the formation when we know a way around.
        let post = self.standable(world, k.center());
        let next = if world.land_reachable(center, post) {
            post
        } else if let Some(edge) = world.land_frontier(center, k.center())
            && !near(edge, center, 5) && world.seconds() % 30 < 20 {
            self.standable(world, edge)
        } else {
            post
        };
        self.march(turn, &free, next, 2, true);
        center
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Compute exchange power by kind, so a group of counters can stand even
    /// if its nominal cost is lower. The same matchup weights direct its fire.
    fn exchange_power(&mut self, world: &aoe_sdk::World, own: &[Unit], enemy: &[Unit]) -> (f64, f64) {
        if own.is_empty() || enemy.is_empty() {
            return (self.worth(own), self.worth(enemy));
        }
        let mut our_mix = BTreeMap::new();
        let mut their_mix = BTreeMap::new();
        for (group, mix) in [(own, &mut our_mix), (enemy, &mut their_mix)] {
            for u in group {
                let entry = mix.entry(u.kind()).or_insert((0.0, u.state.can_auto_scout));
                let durability = (f64::from(u.state.max_hp.max(1)) / 55.0).powf(0.28);
                entry.0 += self.value(u.kind()) * durability * (0.32 + f64::from(u.health()) * 0.68);
            }
        }
        let own_total = our_mix.values().map(|(n, _)| n).sum::<f64>();
        let enemy_total = their_mix.values().map(|(n, _)| n).sum::<f64>();
        let (mut attack, mut resist) = (0.0, 0.0);
        for (kind, (ours, mobile)) in our_mix {
            let unit = Combatant::own(world, kind, mobile);
            for (&kind, &(theirs, mobile)) in &their_mix {
                let opponent = self.intel.enemy_profile(kind, mobile);
                let ratio = exchange(unit, opponent).sqrt();
                attack += ours * theirs * ratio;
                resist += ours * theirs / ratio;
            }
        }
        (attack / enemy_total.max(1.0), resist / own_total.max(1.0))
    }

    /// Assign nearby enemies by class advantage, danger, distance and current
    /// volley. A ranged unit can pick a new target without disturbing its line.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        if group.is_empty() || enemies.is_empty() {
            return engaged;
        }
        let center = mean(group);
        let mut targets: Vec<_> = enemies.iter()
            .filter(|e| !self.bad_target(e.id())).collect();
        targets.sort_by_key(|e| (distance_squared(e.tile(), center), e.id()));
        targets.truncate(100);
        let mut foe_types = BTreeMap::new();
        for e in &targets {
            foe_types.entry(e.kind()).or_insert_with(|| self.intel.enemy_profile(e.kind(), e.state.can_auto_scout));
        }
        let mut own_types = BTreeMap::new();
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load = vec![0.0; targets.len()];
        let mut screen_moves: BTreeMap<TileCoord, Vec<Unit>> = BTreeMap::new();
        let mut screens: BTreeMap<UnitKind, Vec<&Unit>> = BTreeMap::new();
        for ally in group {
            let kind = ally.kind();
            if self.roster.breach(kind) || kind.is_naval() { continue; }
            screens.entry(kind).or_default().push(ally);
            own_types.entry(kind).or_insert_with(|| {
                let combat = Combatant::own(turn.world, kind, ally.state.can_auto_scout);
                (combat, foe_types.iter().map(|(&kind, &foe)| (kind, exchange(combat, foe)))
                    .collect::<BTreeMap<_, _>>())
            });
        }
        for u in group {
            let Some((combat, matchups)) = own_types.get(&u.kind()) else { continue };
            let range = i32::from(combat.range);
            let reach = reach.min(if range >= 3 { range + 4 } else if combat.mounted { 11 } else { 8 });
            let best = targets.iter().enumerate()
                .filter_map(|(i, e)| {
                    let distance = distance_squared(e.tile(), u.tile());
                    if distance > i64::from(reach * reach) { return None; }
                    let ratio = matchups[&e.kind()];
                    let gap = (distance as f64).sqrt();
                    let mut score = 0.76 * gap - 5.3 * ratio.ln();
                    if fighter(e) { score -= 4.5; }
                    if ratio < 0.65 && gap > f64::from(range.max(1) + 2) { score += 5.0; }
                    if u.state.attack_target == Some(e.id()) { score -= 1.65; }
                    if e.state.attack_target == Some(u.id()) { score -= 1.5; }
                    score -= 1.7 * f64::from(1.0 - e.health());
                    let burst = (4.0 * ratio).clamp(1.0, 22.0);
                    if load[i] >= f64::from(e.state.hp) + burst { score += 4.5; }
                    Some((score, i, burst))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let Some((_, i, burst)) = best else { continue };
            let foe = targets[i];
            let target = foe.id();
            // Fall through a nearby specialist's position if the available
            // exchange is poor. Doing this only against live pressure avoids
            // scattering a marching column in response to distant archers.
            let disadvantage = matchups[&foe.kind()];
            if fighter(foe) && disadvantage < 0.73 && near(u.tile(), foe.tile(), 6) {
                let behind = screens.iter()
                    .filter(|(kind, _)| **kind != u.kind() && own_types[*kind].1[&foe.kind()] >= 1.36)
                    .flat_map(|(_, allies)| allies.iter().step_by(allies.len().div_ceil(16)))
                    .filter(|a| near(a.tile(), u.tile(), 9) && near(a.tile(), foe.tile(), 12))
                    .min_by_key(|a| (distance_squared(a.tile(), u.tile()), a.id()));
                if let Some(ally) = behind {
                    let post = toward(ally.tile(), foe.tile(), -3);
                    if !near(post, u.tile(), 2) {
                        screen_moves.entry(post).or_default().push(*u);
                        engaged.insert(u.id());
                        continue;
                    }
                }
            }
            engaged.insert(u.id());
            load[i] += burst;
            if u.state.attack_target != Some(target) {
                self.war.sent.remove(&u.id());
                volleys.entry(target).or_default().push(u.id());
            }
        }
        let mut orders: Vec<_> = volleys.into_iter().collect();
        orders.sort_by_key(|(id, units)| (std::cmp::Reverse(units.len()), *id));
        for (target, units) in orders.into_iter().take(17) {
            self.strike(turn, units, target, false);
        }
        let mut falls: Vec<_> = screen_moves.into_iter().collect();
        falls.sort_by_key(|(tile, units)| (std::cmp::Reverse(units.len()), *tile));
        for (post, units) in falls.into_iter().take(6) {
            let at = self.standable(turn.world, post);
            self.march(turn, &units, at, 1, false);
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
    /// its middle, so only neighbours share one.
    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], to: TileCoord, slack: i32, fight: bool) {
        let mut parties: BTreeMap<(i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 3 } else { 12 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                self.war.sent.insert(u.id(), (to, turn.now));
                let cell = (u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        for units in parties.into_values().take(8) {
            for part in units.chunks(28) {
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

    /// Progress means getting closer or doing damage. A formation shuffling
    /// on the riverbank does not keep its objective forever.
    fn stuck(&mut self, now: u64, hz: u64, id: EntityId, distance: i64, hp: u16) -> bool {
        if let Some((last, best, least_hp, since)) = self.war.anchor
            && last == id
        {
            if distance + 3 < best || hp.saturating_add(35) < least_hp {
                self.war.anchor = Some((id, best.min(distance), least_hp.min(hp), now));
            } else if now > since + 150 * hz {
                self.war.anchor = None;
                return true;
            }
        } else {
            self.war.anchor = Some((id, distance, hp, now));
        }
        false
    }

    /// No enemy known: the whole army visits one likely start after another, and the view goes
    /// with it. Where the road ends at water it builds a bridge.
    fn search(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        units: &[Unit],
        center: TileCoord,
        gathering: bool,
    ) {
        if gathering || units.is_empty() || !self.due("search", turn.now, 3 * turn.hz) {
            return;
        }
        let world = turn.world;
        let spots = search_spots(world.map_size(), home);
        let goal = spots[self.war.spot % spots.len()];
        // The goal is done with when seen from close by, or when the army stops getting nearer.
        let distance = gap(center, goal) as i64;
        if distance + 4 < self.war.best || self.war.since == 0 {
            self.war.best = distance;
            self.war.since = turn.now;
        }
        if distance < 14 || turn.now > self.war.since + 120 * turn.hz {
            self.war.spot += 1;
            self.war.best = i64::MAX;
            self.war.since = 0;
            return;
        }
        let mut to = self.standable(world, goal);
        if world.land_known(center) && !world.land_reachable(center, to) {
            self.bridge(turn, center, goal);
            if let Some(edge) = world.land_frontier(center, goal) {
                to = self.standable(world, edge);
            }
        } else if gap(center, goal) > 40.0 {
            to = self.standable(world, toward(center, goal, 30));
        }
        self.march(turn, units, to, 3, true);
    }

    /// Use the engine's own footprint search: hand-scanning the frontier repeatedly chose
    /// occupied banks and invisible far shores, leaving whole hosts on the wrong side.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5
            || !self.due("bridge", turn.now, 12 * turn.hz) {
            return;
        }
        let world = turn.world;
        // A started span needs hands, not another foundation order every twelve seconds.
        if let Some(span) = world.my_buildings(Some(B::Bridge)).into_iter().find(|b| !b.complete()) {
            let mut hands: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
            hands.retain(|v| !matches!(v.state.task, aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Seeding));
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(8).map(Unit::id).collect();
            if !builders.is_empty() {
                self.send(turn, Order::Construct { builders, building: span.id() }, Ask::Other("bridge hands"));
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let wet = |x, y| world.known_water(TileCoord::new(x, y));
        let occupied = world.my_units(None);
        let span = [bank, at, TileCoord::new(bank.x + 3, bank.y), TileCoord::new(bank.x, bank.y + 3),
            TileCoord::new(bank.x - 3, bank.y), TileCoord::new(bank.x, bank.y - 3)]
            .into_iter().filter_map(|origin| world.find_bridge_site(origin, goal))
            .find(|(from, to)| {
                !self.bad_sites.iter().any(|(tile, _)| near(*tile, *from, 1))
                    && !occupied.iter().any(|u| u.tile() == *from || u.tile() == *to)
                    && world.land_reachable(at, *from)
            });
        let Some((from, to)) = span else {
            if !(-2..=2).any(|dx| (-2..=2).any(|dy| wet(bank.x + dx, bank.y + dy)))
                && self.due("fell passage", turn.now, 35 * turn.hz)
            {
                let tree = world.resources_in(Some(aoe_sdk::ResourceKind::Wood), super::around(bank, 5))
                    .into_iter().filter(|n| !self.bad_nodes.contains_key(&n.id))
                    .filter(|n| world.land_reachable(bank, self.standable(world, n.tile)))
                    .min_by_key(|n| (distance_squared(n.tile, goal), n.id));
                if let Some(tree) = tree {
                    let mut hands = world.my_units(Some(UnitKind::Villager));
                    hands.retain(|v| near(v.tile(), bank, 48) && !matches!(v.state.task,
                        aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Seeding | aoe_sdk::UnitTask::Farming));
                    hands.sort_by_key(|v| (distance_squared(v.tile(), tree.tile), v.id()));
                    let units = hands.iter().take(5).map(Unit::id).collect::<Vec<_>>();
                    if !units.is_empty() {
                        self.send(turn, Order::GatherSelection { units, resource: tree.id }, Ask::Node(tree.id));
                    }
                }
            }
            return;
        };
        let mut cost = turn.building_cost(B::Bridge);
        let length = from.x.abs_diff(to.x).max(from.y.abs_diff(to.y)).saturating_sub(1);
        cost.wood *= length;
        cost.stone *= length;
        if !turn.has(cost) { return; }
        let mut builders: Vec<Unit> = world.my_units(Some(UnitKind::Villager));
        builders.retain(|v| {
            !matches!(v.state.task, aoe_sdk::UnitTask::Building | aoe_sdk::UnitTask::Seeding)
                && (!world.land_known(v.tile()) || world.land_reachable(v.tile(), from))
        });
        builders.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = builders.iter().take(6).map(Unit::id).collect();
        if !builders.is_empty() && turn.pay(cost) {
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
        }
    }

    /// A reachable place to look at next; it is marked as looked at.
    pub(super) fn unseen(&mut self, turn: &Turn<'_>, from: TileCoord) -> Option<TileCoord> {
        let world = turn.world;
        let home = self.home.unwrap_or(from);
        let (w, h) = world.map_size();
        let step = (w.max(h) / 25).max(9);
        let mut spots = Vec::new();
        for y in (step / 2..h).step_by(step as usize) {
            for x in (step / 2..w).step_by(step as usize) {
                let tile = TileCoord::new(x, y);
                let seen = self.war.swept.get(&tile).copied().unwrap_or(0).saturating_sub(turn.now) * 8 / turn.hz;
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
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, turn.now + 120 * turn.hz);
            let spot = self.standable(world, tile);
            if !world.land_known(from) || world.land_reachable(from, spot) {
                return Some(spot);
            }
            if let Some(edge) = world.land_frontier(from, tile) {
                let edge = self.standable(world, edge);
                if !near(edge, from, 3) {
                    return Some(edge);
                }
            }
        }
        None
    }

    /// Small independent search parties keep opening new routes while the main
    /// force is engaged. A disappearing contact gives the nearest one a lead.
    fn pickets(&mut self, turn: &mut Turn<'_>, soldiers: &mut Vec<Unit>) {
        let w = turn.world;
        self.war.pathfinders.retain(|id, _| w.unit(*id).is_some_and(|u| u.alive() && u.mine));
        let blind = !self.known.values().any(|k| production(k.kind));
        let wanted = if blind { (soldiers.len() / 9).min(14) } else { (soldiers.len() / 32).min(5) };
        if self.war.pathfinders.len()<wanted && self.due("detach",turn.now,8*turn.hz) {
            if let Some(u) = soldiers.iter().rev().find(|u| !self.war.pathfinders.contains_key(&u.id())
                && (!self.war.front.contains(&u.id()) || blind) && !self.roster.breach(u.kind()) && !rules::unit_profile(u.kind()).siege) {
                self.war.pathfinders.insert(u.id(), (u.tile(), 0));
            }
        }
        let mut parties = Vec::new();
        soldiers.retain(|u|{
            if self.war.pathfinders.contains_key(&u.id()) { parties.push(*u); false } else { true }
        });
        if !self.due("pickets",turn.now,3*turn.hz) {return;}
        for u in parties {
            let at = u.tile();
            let (goal, until) = self.war.pathfinders[&u.id()];
            if u.state.attack_target.is_some() && turn.now < until { continue; }
            if !u.idle() && turn.now < until && !near(at, goal, 2) { continue; }
            let lead = self.war.contacts.values().map(|(_, p, _)|*p).filter(|p| near(*p, at, 28) && !near(*p, at, 3))
                .min_by_key(|p|distance_squared(*p, at));
            let to = lead.map(|p|self.standable(w, p)).or_else(||self.unseen(turn, at));
            if let Some(to) = to {
                self.war.pathfinders.insert(u.id(), (to, turn.now + 32 * turn.hz));
                self.send(turn, Order::FormationMove { units: vec![u.id()], formation: Formation::Box, to,
                    queued: false, attack_move: true }, Ask::Goal(to));
            }
        }
    }

    /// The Scout circles the town for sheep, then rides to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, enemies: &[Unit]) {
        let world = turn.world;
        let kind = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let current = self.war.scout_id.and_then(|id| world.unit(id)).filter(Unit::alive);
        let next = current.or_else(|| world.my_units(Some(kind)).first().copied())
            .or_else(|| {
                if world.seconds() < 500 { return None; }
                let soldiers = world.my_units(None);
                if soldiers.iter().filter(|u| fighter(u) && !u.kind().is_naval()).count() < 9 {
                    return None;
                }
                soldiers.into_iter()
                    .filter(|u| fighter(u) && !u.kind().is_naval() && !self.roster.breach(u.kind()))
                    .min_by_key(|u| (!u.state.can_auto_scout, distance_squared(u.tile(), home), u.id()))
            });
        self.war.scout_id = next.map(|u| u.id());
        let Some(scout) = next else { return };
        let at = scout.tile();
        if self.due("scout danger", turn.now, 2 * turn.hz) {
            let foe = enemies.iter().filter(|u| fighter(u) && near(u.tile(), at, 6))
                .min_by_key(|u| distance_squared(u.tile(), at)).map(Unit::tile);
            let animal = if world.seconds() < 720 {
                world.animals().iter().find(|a| a.target == Some(scout.id()) && a.hp > 0)
                    .map(|a| a.position.tile_floor())
            } else { None };
            if let Some(threat) = foe.or(animal) {
                let fallback = if threat == at { toward(at, home, 9) } else { toward(at, threat, -9) };
                let fallback = self.standable(world, fallback);
                if world.land_reachable(at, fallback) && !near(at, fallback, 2) {
                    self.war.scout_goal = Some((fallback, turn.now + 12 * turn.hz));
                    self.send(turn, Order::Move { unit: scout.id(), to: fallback }, Ask::Goal(fallback));
                    return;
                }
            }
        }
        if world.seconds() < 120 && self.war.scout_goal.is_none() && scout.state.can_auto_scout {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
                self.send(turn, order, Ask::Other("autoscout"));
            }
            return;
        }
        let arrived = self
            .war
            .scout_goal
            .is_none_or(|(goal, until)| near(goal, at, 5) || turn.now > until);
        if !(arrived || scout.idle()) || !self.due("ride", turn.now, 2 * turn.hz) {
            return;
        }
        let (w, h) = world.map_size();
        let far = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
        let mut goal = None;
        if self.known.is_empty() && world.visibility(far) == Visibility::Unexplored {
            goal = world
                .land_frontier(at, far)
                .map(|edge| self.standable(world, edge))
                .filter(|edge| !near(*edge, at, 3));
        }
        if goal.is_none() && world.seconds() > 270 && self.due("survey enemy", turn.now, 75 * turn.hz) {
            goal = self.survey_enemy(turn, at, home);
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// Revisit a rival with old counts while the other scouts continue
    /// into new territory. Ride outside the known garrison range.
    fn survey_enemy(&mut self, turn: &Turn<'_>, from: TileCoord, home: TileCoord) -> Option<TileCoord> {
        let (owner, town) = self.known.values().filter(|b| production(b.kind))
            .filter(|b| !self.war.last_survey.get(&b.owner)
                .is_some_and(|last| turn.now < *last + 130 * turn.hz))
            .min_by_key(|b| (
                Some(b.owner) != self.war.victim,
                distance_squared(b.center(), from) + distance_squared(b.center(), home) / 2,
                b.owner,
            )).map(|b| (b.owner, b.center()))?;
        let mut posts: Vec<_> = [(14, 0), (0, 14), (-14, 0), (0, -14),
            (10, 10), (-10, 10), (-10, -10), (10, -10)].into_iter()
            .map(|(x, y)| TileCoord::new(town.x + x, town.y + y))
            .collect();
        posts.sort_by_key(|tile| (distance_squared(*tile, from), *tile));
        for tile in posts {
            let at = self.standable(turn.world, tile);
            if near(at, from, 7) || self.known.values().any(|b| fort(b.kind) && near(b.center(), at, 10)) {
                continue;
            }
            if turn.world.land_reachable(from, at) {
                self.war.last_survey.insert(owner, turn.now);
                return Some(at);
            }
        }
        None
    }

    /// The view window covers 128 tiles: mostly the front, now and then home or the Scout.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, front: Option<TileCoord>, hit: bool) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking = (self.war.looking + 1) % 8;
        let main = front.unwrap_or(home);
        let scout = self.war.scout_id.and_then(|id| turn.world.unit(id)).map(|u| u.tile());
        let observer = self.war.pathfinders.keys().cycle().nth((turn.now / (18 * turn.hz)) as usize
            % self.war.pathfinders.len().max(1))
            .and_then(|id| turn.world.unit(*id)).map(|u| u.tile());
        let raid = self.war.raid.filter(|(_, until)| turn.now < *until).map(|(tile, _)| tile);
        let tile = match self.war.looking {
            0 | 5 => raid.unwrap_or(home),
            2 if hit => raid.unwrap_or(home),
            3 if turn.world.seconds() > 100 => scout.unwrap_or(main),
            7 => observer.or(self.shore.lookout).or(scout).unwrap_or(main),
            _ if front.is_none() && !hit => observer.or(scout).unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
