//! The war: one victim at a time, fought with a mass of the main line. Soldiers are ridden down
//! in the open, then Town Centres, training buildings and Villagers, because only those keep a
//! realm alive. A lost fight is left early. When every reachable building is stuck behind
//! masonry, the wave breaks the nearest wall or gate first.
use super::{Ai, Ask, Known, Turn, gap, near, toward};
use aoe_sdk::{
    BuildingKind, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask, Visibility,
    distance_squared,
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
    fallen: u32,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    /// Realms that beat a wave: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    /// When a building that keeps the victim alive was last known.
    heart: u64,
    /// Where each soldier was last sent, and when.
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// Enemy Villagers: where and when last seen.
    prey: BTreeMap<EntityId, (TileCoord, u64)>,
    scout_goal: Option<(TileCoord, u64)>,
    /// The soldier who scouts in the dead Scout's place.
    spy: Option<EntityId>,
    looking: u8,
    anchor: Option<(TileCoord, u64)>,
    profiles: BTreeMap<u16, Profile>,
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
    )
}

fn fort(kind: BuildingKind) -> bool {
    matches!(
        kind,
        BuildingKind::TownCenter | BuildingKind::Castle | BuildingKind::GuardTower | BuildingKind::Keep
    )
}

fn masonry(kind: BuildingKind) -> bool {
    kind.is_wall() || kind.is_gate()
}

fn mean(units: &[Unit]) -> TileCoord {
    let n = units.len().max(1) as i64;
    let (x, y) = units.iter().fold((0_i64, 0_i64), |(x, y), u| {
        (x + i64::from(u.tile().x), y + i64::from(u.tile().y))
    });
    TileCoord::new((x / n) as i32, (y / n) as i32)
}

impl Ai {
    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = aoe_sdk::rules::unit_profile(kind);
            let cost = aoe_sdk::rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            let mut worth = if price > 0 { f64::from(price) / 70.0 } else { 1.0 };
            // Against Knights: spears count for more than they cost, siege for less.
            if aoe_sdk::rules::unit_counter_bonus(kind, UnitKind::Knight) > 5 {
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

    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let world = turn.world;
        let Some(home) = self.home else { return };
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        soldiers.retain(|u| !self.profile(u.kind()).naval && u.kind() != UnitKind::Scout);
        let mut enemies = world.visible_enemies();
        enemies.retain(|e| !self.profile(e.kind()).naval);
        self.watch_prey(turn, &soldiers, &enemies);
        self.scout(turn, home, &soldiers);
        soldiers.retain(|u| Some(u.id()) != self.war.spy);

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        self.war.feared.retain(|_, until| *until > turn.now);
        let (front, reserve): (Vec<Unit>, Vec<Unit>) = soldiers
            .iter()
            .partition(|u| self.war.front.contains(&u.id()));

        // --- Home: the reserve fights whoever comes, otherwise waits on the enemy's side.
        let towns: Vec<TileCoord> = world
            .my_buildings(Some(BuildingKind::TownCenter))
            .iter()
            .map(|t| t.center())
            .chain([home])
            .collect();
        let raiders: Vec<Unit> = enemies
            .iter()
            .filter(|e| towns.iter().any(|t| near(e.tile(), *t, 26)))
            .copied()
            .collect();
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = self.worth(&armed);
        let guard = self.worth(&reserve);
        let recall = if danger > 12.0 { 140 } else { 60 };
        if danger > guard + 4.0 && !front.is_empty() && near(mean(&front), home, recall) {
            self.war.front.clear();
            self.war.sent.clear();
            self.war.mood = "recalled";
            return;
        }
        // Outnumbered, the few wait beside the Town Center until there are more of them.
        let brave = guard * 1.6 >= danger;
        if !raiders.is_empty() && !reserve.is_empty() && brave {
            self.fight(turn, &reserve, &raiders, &[], 34);
        } else {
            let to = self.goal(home).unwrap_or(home);
            let ahead = if brave { 9 } else { 4 };
            let post = self.standable(world, toward(home, to, ahead));
            self.march(turn, &reserve, post, 6, if brave { Pace::Join } else { Pace::Flee });
        }

        // --- Launch and reinforce.
        let fit = |ai: &mut Ai, units: &[Unit]| {
            units
                .iter()
                .filter(|u| {
                    let p = ai.profile(u.kind());
                    !p.siege && p.worth > 0.9 && p.line != UnitKind::Spearman
                })
                .count()
        };
        if front.is_empty() {
            let first = 8 + 4 * self.war.launches.min(5) as usize;
            if fit(self, &reserve) >= first && turn.now >= self.war.retreat_until && danger < 4.0 {
                self.war.launches += 1;
                self.war.front = reserve.iter().map(|u| u.id()).collect();
                self.war.anchor = None;
                self.war.victim = None;
                eprintln!("{}s march with {}", world.seconds(), reserve.len());
            }
            self.look(turn, home, None);
            return;
        }
        if reserve.len() >= 6 && danger < 2.0 {
            self.war.front.extend(reserve.iter().map(|u| u.id()));
        }
        let place = self.campaign(turn, home, &front, &enemies);
        self.look(turn, home, Some(place));
    }

    fn watch_prey(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies.iter().filter(|e| e.kind() == UnitKind::Villager) {
            self.war.prey.insert(e.id(), (e.tile(), turn.now));
        }
        let (now, hz) = (turn.now, turn.hz);
        self.war.prey.retain(|_, (tile, at)| {
            now < *at + 100 * hz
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
            if rest(false) && now < self.war.heart + 120 * hz {
                return;
            }
            self.war.fallen += 1;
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
        // The head is the soldier with most company near him, closest to the aim.
        let company = |u: &Unit| front.iter().filter(|o| near(o.tile(), u.tile(), 10)).count();
        let leader = front
            .iter()
            .min_by_key(|u| {
                let lonely = company(u) * 4 < front.len();
                (lonely, distance_squared(u.tile(), aim), u.id())
            })
            .map_or(home, Unit::tile);
        let (group, late): (Vec<Unit>, Vec<Unit>) =
            front.iter().partition(|u| near(u.tile(), leader, 16));
        let center = mean(&group);
        let (mut rams, mut riders) = (0, 0);
        for u in &group {
            let p = self.profile(u.kind());
            rams += usize::from(p.siege);
            riders += usize::from(p.line == UnitKind::Knight);
        }
        // Knights hack a Town Center down in half a minute; Castles are for rams or a horde.
        let strong = riders >= 14 || group.len() >= 40 || (rams >= 2 && group.len() >= 12);
        let sieger = (rams >= 2 && group.len() >= 16) || riders >= 45 || group.len() >= 70;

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
        let under = forts.iter().filter(|k| near(k.center(), center, 8)).count() as f64;
        let theirs = self.worth(&armed) + 5.0 * under;
        let ours = self.worth(&group);
        let beaten = theirs > 4.0 && ours < 0.7 * theirs;
        if beaten && group.len() * 2 < front.len() {
            let body = self.standable(world, mean(&late));
            self.march(turn, &group, body, 4, Pace::Flee);
            self.war.mood = "falling back";
            return center;
        }
        if beaten || front.len() < 5 {
            eprintln!(
                "{}s retreat, {ours:.1} against {theirs:.1}, front {}",
                world.seconds(),
                front.len()
            );
            if let Some(victim) = self.war.victim.take() {
                self.war.feared.insert(victim, turn.now + 400 * turn.hz);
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
        let taken = |k: &Known| if k.kind == BuildingKind::TownCenter { strong } else { sieger };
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
        self.march(turn, &late, meet, 6, Pace::Join);
        // A stretched column waits for its body before it rides into a town.
        let next = self.choose(center, strong, sieger);
        if group.len() * 5 < front.len() * 3
            && engaged.is_empty()
            && next.is_some_and(|(_, k)| near(k.center(), center, 32))
            && !self.stuck(turn.now, turn.hz, center, false)
        {
            self.war.mood = "gathering";
            return center;
        }

        // --- Where next.
        let mut target = next;
        if let Some((id, k)) = target
            && self.stuck(turn.now, turn.hz, center, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 120 * turn.hz);
            // Stuck at a wall: break the nearest masonry of this victim instead of cycling
            // through every building behind it.
            let wall = if masonry(k.kind) {
                None
            } else {
                self.known
                    .iter()
                    .filter(|(mid, mk)| {
                        Some(mk.owner) == self.war.victim
                            && masonry(mk.kind)
                            && !self.bad_target(**mid)
                    })
                    .min_by_key(|(mid, mk)| {
                        (distance_squared(mk.center(), center), distance_squared(mk.center(), k.center()), **mid)
                    })
                    .map(|(mid, mk)| (*mid, *mk))
            };
            target = wall.or_else(|| self.choose(center, strong, sieger));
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
            .map(|(tile, _)| *tile)
            .filter(|t| near(*t, center, 45) && !covered(self, *t))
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
                free.sort_by_key(|u| u.id());
                let party = free.split_off(free.len() - 6);
                self.march(turn, &party, to, 3, Pace::Advance);
            }
        }
        if let Some((id, k)) = target {
            self.war.mood = if strong { "siege" } else { "razing" };
            let shown = world.building(id).is_some_and(|b| b.visible);
            if shown && near(k.center(), center, 17) {
                let mut hands = Vec::new();
                for u in &free {
                    if u.state.attack_target != Some(id)
                        && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                    {
                        hands.push(u.id());
                    }
                }
                self.strike(turn, hands, id, true);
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
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, to)
        {
            return edge;
        }
        to
    }

    /// The victim's next building: what trains comes first; masonry only when normal targets
    /// have all been tried recently or hidden behind arrow fire.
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
                Some(k.owner) == self.war.victim
                    && (masonry(k.kind) || !harmless(k.kind))
                    && !self.bad_target(**id)
            })
            .filter(|(_, k)| {
                masonry(k.kind)
                    || !shooters.iter().any(|s| near(*s, k.center(), ARROWS + 1))
            })
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    BuildingKind::TownCenter => -18,
                    BuildingKind::Castle => 25,
                    BuildingKind::Dock | BuildingKind::Market => 30,
                    k if trains(k) => 0,
                    BuildingKind::LumberCamp | BuildingKind::MiningCamp | BuildingKind::Mill => 45,
                    k if masonry(k) => 10_000,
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
        let targets: Vec<(Unit, f64)> = enemies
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
                } else if p.siege || p.range > 0 {
                    -6.0
                } else if p.line == UnitKind::Spearman {
                    -3.0
                } else {
                    -4.0
                };
                (e, s)
            })
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            let profile = self.profile(u.kind());
            if profile.siege {
                continue;
            }
            let crowd = if profile.range > 0 { 12 } else { 4 };
            let best = targets
                .iter()
                .filter(|(e, _)| near(e.tile(), u.tile(), reach))
                .map(|(e, base)| {
                    let mut s = base + gap(e.tile(), u.tile());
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

    fn stuck(&mut self, now: u64, hz: u64, at: TileCoord, fighting: bool) -> bool {
        match self.war.anchor {
            Some((tile, since)) if near(tile, at, 4) && !fighting => {
                let late = now > since + 40 * hz;
                if late {
                    self.war.anchor = None;
                }
                late
            }
            _ => {
                self.war.anchor = Some((at, now));
                false
            }
        }
    }

    /// Nothing left to attack: squads look at the ground nobody has seen for longest.
    fn sweep(&mut self, turn: &mut Turn<'_>, units: &[Unit]) {
        if units.is_empty() || !self.due("sweep", turn.now, 2 * turn.hz) {
            return;
        }
        // Before the first enemy is found the army stays in one piece.
        let first = self.war.fallen == 0;
        let squads = if first { 1 } else { (units.len() / 4).clamp(1, 8) };
        for squad in units.chunks(units.len().div_ceil(squads)) {
            let idle = squad.iter().filter(|u| u.idle()).count();
            if idle * 2 < squad.len() {
                continue;
            }
            if let Some(to) = self.unseen(turn, squad[0].tile()) {
                for u in squad {
                    self.war.sent.remove(&u.id());
                }
                self.march(turn, squad, to, 2, Pace::Advance);
            }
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
                let seen = self.war.swept.get(&tile).copied().unwrap_or(0) / turn.hz;
                let fog = match world.visibility(tile) {
                    Visibility::Unexplored => 0,
                    Visibility::Explored => 600,
                    Visibility::Visible => 4000,
                };
                // Nobody starts next door.
                let close = if near(tile, home, 40) { 200 } else { 0 };
                spots.push((seen + fog + close + gap(tile, from) as u64 * 4, tile));
            }
        }
        spots.sort();
        for (_, tile) in spots.into_iter().take(6) {
            self.war.swept.insert(tile, turn.now + 120 * turn.hz);
            if !world.land_known(from) {
                return Some(self.standable(world, tile));
            }
            if world.land_reachable(from, tile) && !self.bad_goals.contains_key(&tile) {
                return Some(self.standable(world, tile));
            }
            if let Some(edge) = world.land_frontier(from, tile)
                && !near(edge, from, 3)
                && !self.bad_goals.contains_key(&edge)
            {
                return Some(self.standable(world, edge));
            }
        }
        None
    }

    /// The Scout circles the town for sheep, then rides to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, soldiers: &[Unit]) {
        let world = turn.world;
        let mut eyes = world.my_units(Some(UnitKind::Scout)).first().copied();
        if eyes.is_none() && self.known.is_empty() && soldiers.len() >= 3 {
            // One soldier takes the dead Scout's place while no enemy is known.
            eyes = soldiers
                .iter()
                .find(|u| Some(u.id()) == self.war.spy)
                .or_else(|| soldiers.iter().find(|u| !self.war.front.contains(&u.id())))
                .copied();
            self.war.spy = eyes.map(|u| u.id());
        } else {
            self.war.spy = None;
        }
        let Some(scout) = eyes else { return };
        if world.seconds() < 100 && scout.kind() == UnitKind::Scout {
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
        let (w, h) = world.map_size();
        let far = TileCoord::new(w - 1 - home.x, h - 1 - home.y);
        let mut goal = None;
        if self.known.is_empty() && world.visibility(far) == Visibility::Unexplored {
            goal = world
                .land_frontier(at, far)
                .filter(|edge| !near(*edge, at, 3) && !self.bad_goals.contains_key(edge))
                .map(|edge| self.standable(world, edge));
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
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
        let hit = self.belled || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let main = front.unwrap_or(home);
        let scout = turn
            .world
            .my_units(Some(UnitKind::Scout))
            .first()
            .map(Unit::tile);
        let late = turn.world.seconds() > 100;
        let tile = match self.war.looking {
            0 | 5 => home,
            2 | 4 if hit => home,
            4..=6 if front.is_none() && !hit && late => scout.unwrap_or(main),
            3 | 7 if !hit && late => scout.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}
