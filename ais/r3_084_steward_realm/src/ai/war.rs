//! War: guard the towns, gather one host, march it on the weakest near realm and stay until that
//! realm has no building left, then the next.
use super::{Key, Turn, step};
use aoe_sdk::{
    Building, BuildingKind, EntityId, Formation, Order, PlayerId, TileCoord, Unit, UnitKind, World,
    distance_squared,
    program::Orders,
    rules,
};
use std::collections::BTreeMap;

pub fn is_soldier(unit: &Unit) -> bool {
    unit.is_military() && !rules::unit_profile(unit.kind()).naval
}

#[derive(Default)]
pub struct War {
    /// Enemy soldiers seen lately: id to (tick, kind, owner).
    seen: BTreeMap<EntityId, (u64, UnitKind, PlayerId)>,
    alarm: Option<TileCoord>,
    alarm_strength: usize,
    attacking: bool,
    launched: usize,
    launches: usize,
    victim: Option<PlayerId>,
    target: Option<EntityId>,
    target_since: u64,
    /// Buildings given up as unreachable, until a tick.
    skipped: BTreeMap<EntityId, u64>,
    next_march: u64,
    next_guard: u64,
    next_search: u64,
    search_turn: usize,
    scouting: bool,
}

fn center_of(units: &[&Unit]) -> Option<TileCoord> {
    if units.is_empty() {
        return None;
    }
    let mut xs: Vec<i32> = units.iter().map(|u| u.tile().x).collect();
    let mut ys: Vec<i32> = units.iter().map(|u| u.tile().y).collect();
    xs.sort_unstable();
    ys.sort_unstable();
    let median = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);
    // The unit nearest the median stands on real ground.
    units
        .iter()
        .map(|u| u.tile())
        .min_by_key(|t| distance_squared(*t, median))
}

fn matters(building: &Building) -> i64 {
    match building.kind() {
        BuildingKind::TownCenter => 0,
        BuildingKind::Castle => 10,
        BuildingKind::Barracks
        | BuildingKind::ArcheryRange
        | BuildingKind::Stable
        | BuildingKind::SiegeWorkshop
        | BuildingKind::Dock => 6,
        BuildingKind::Farm => 60,
        BuildingKind::PalisadeWall | BuildingKind::StoneWall => 200,
        _ => 30,
    }
}

impl War {
    pub fn threatened(&self) -> bool {
        self.alarm.is_some()
    }

    /// Riders, bowmen and foot among the enemy soldiers seen lately.
    pub fn foe(&self) -> (usize, usize, usize) {
        let mut result = (0, 0, 0);
        for (_, kind, _) in self.seen.values() {
            let profile = rules::unit_profile(*kind);
            if profile.range >= 3 {
                result.1 += 1;
            } else if matches!(
                profile.line,
                UnitKind::Militia | UnitKind::Spearman
            ) {
                result.2 += 1;
            } else {
                result.0 += 1;
            }
        }
        result
    }

    pub fn watch(&mut self, _world: &World, turn: &Turn) {
        for enemy in turn.enemies.iter().filter(|u| is_soldier(u)) {
            self.seen
                .insert(enemy.id(), (turn.now, enemy.kind(), enemy.owner()));
        }
        let old = turn.now.saturating_sub(180 * turn.hz);
        self.seen.retain(|_, entry| entry.0 >= old);
        // Enemy soldiers close to anything of ours that matters.
        let mut near = Vec::new();
        for enemy in turn
            .enemies
            .iter()
            .filter(|u| is_soldier(u) || u.kind() == UnitKind::Villager)
        {
            let tile = enemy.tile();
            let close = turn.buildings.iter().any(|b| {
                let reach = match b.kind() {
                    BuildingKind::TownCenter => 26,
                    BuildingKind::Farm => 8,
                    _ => 14,
                };
                distance_squared(b.center(), tile) <= reach * reach
                    && distance_squared(tile, turn.home) < 90 * 90
            });
            if close {
                near.push(enemy);
            }
        }
        self.alarm_strength = near.iter().filter(|u| is_soldier(u)).count();
        self.alarm = center_of(&near);
    }

    pub fn fight(&mut self, world: &World, turn: &Turn, orders: &mut Orders) {
        if !self.scouting
            && let Some(scout) = turn
                .units
                .iter()
                .find(|u| world.civilisation().is_some_and(|c| u.kind() == c.starting_scout()))
        {
            self.scouting = true;
            orders.send(Order::AutoScout {
                unit: scout.id(),
                enabled: true,
            });
        }
        let army: Vec<&Unit> = turn.units.iter().filter(|u| is_soldier(u)).collect();
        let launch = (28 + 8 * self.launches).min(70);
        if !self.attacking && army.len() >= launch {
            self.attacking = true;
            self.launched = army.len();
            self.launches += 1;
            self.target = None;
        }
        if self.attacking && army.len() < (self.launched * 2 / 5).min(30) {
            self.attacking = false;
        }
        // Home comes first while the host there is what an alarm needs.
        if let Some(alarm) = self.alarm {
            let host = center_of(&army);
            let big = self.alarm_strength >= 6
                && self.alarm_strength * 3 >= army.len();
            let guard: Vec<EntityId> = army
                .iter()
                .filter(|u| {
                    !self.attacking || big || distance_squared(u.tile(), alarm) < 50 * 50
                })
                .map(|u| u.id())
                .collect();
            if !guard.is_empty() && turn.now >= self.next_guard {
                self.next_guard = turn.now + 4 * turn.hz;
                orders.send(Order::FormationMove {
                    units: guard.clone(),
                    formation: Formation::Line,
                    to: alarm,
                    queued: false,
                    attack_move: true,
                });
            }
            if !self.attacking || big || host.is_none() {
                orders.focus_view(Some(alarm));
                return;
            }
        }
        if !self.attacking {
            self.rally(turn, &army, orders);
            orders.focus_view(None);
            return;
        }
        // The soldiers not helping at home make the host.
        let host: Vec<&Unit> = army
            .iter()
            .copied()
            .filter(|u| {
                self.alarm
                    .is_none_or(|a| distance_squared(u.tile(), a) >= 50 * 50)
            })
            .collect();
        let Some(center) = center_of(&host) else {
            return;
        };
        self.choose(turn, center);
        let target = self
            .target
            .and_then(|id| turn.enemy_buildings.iter().find(|b| b.id() == id));
        let Some(target) = target else {
            self.search(world, turn, &host, orders);
            return;
        };
        let goal = target.center();
        orders.focus_view(Some(step(center, goal, 40)));
        // A target no one gets near in four minutes is left for later.
        if distance_squared(center, goal) < 14 * 14 {
            self.target_since = turn.now;
        } else if turn.now > self.target_since + 240 * turn.hz {
            self.skipped.insert(target.id(), turn.now + 300 * turn.hz);
            self.target = None;
            return;
        }
        if turn.now < self.next_march {
            return;
        }
        self.next_march = turn.now + 3 * turn.hz;
        let radius = 9 + (host.len() as f64).sqrt() as i64;
        let (gathered, strays): (Vec<&&Unit>, Vec<&&Unit>) = host
            .iter()
            .partition(|u| distance_squared(u.tile(), center) <= (radius * radius * 2));
        let gather = gathered.len() * 100 < host.len() * 65;
        let foes: Vec<&Unit> = turn
            .enemies
            .iter()
            .filter(|e| distance_squared(e.tile(), center) < 16 * 16)
            .collect();
        let fighting = foes.iter().filter(|e| is_soldier(e)).count() >= 4;
        let mut march = Vec::new();
        let mut focused = 0;
        for unit in &gathered {
            let profile = rules::unit_profile(unit.kind());
            let at_goal = distance_squared(unit.tile(), goal) < 11 * 11;
            let ram = profile.siege && profile.range <= 2;
            // Rams batter; the others break buildings only when no soldier stands against them.
            if at_goal && (ram || !fighting) {
                if (unit.idle() || (ram && unit.state.attack_target.is_none())) && focused < 60 {
                    focused += 1;
                    orders.send(Order::Attack {
                        unit: unit.id(),
                        target: target.id(),
                    });
                }
                continue;
            }
            march.push(unit.id());
        }
        let toward = if fighting {
            center_of(&foes).unwrap_or(goal)
        } else if gather {
            center
        } else if distance_squared(center, goal) > 30 * 30 {
            step(center, goal, 22)
        } else {
            goal
        };
        if !march.is_empty() {
            orders.send(Order::FormationMove {
                units: march,
                formation: Formation::Line,
                to: toward,
                queued: false,
                attack_move: true,
            });
        }
        let late: Vec<EntityId> = strays.iter().map(|u| u.id()).collect();
        if !late.is_empty() {
            orders.send(Order::FormationMove {
                units: late,
                formation: Formation::Line,
                to: center,
                queued: false,
                attack_move: true,
            });
        }
    }

    /// Between wars the soldiers stand before the town, toward the enemy.
    fn rally(&mut self, turn: &Turn, army: &[&Unit], orders: &mut Orders) {
        if turn.now < self.next_march {
            return;
        }
        self.next_march = turn.now + 8 * turn.hz;
        let enemy = turn
            .enemy_buildings
            .iter()
            .map(Building::center)
            .min_by_key(|t| distance_squared(*t, turn.home));
        let post = enemy.map_or(turn.home, |e| step(turn.home, e, 12));
        let away: Vec<EntityId> = army
            .iter()
            .filter(|u| u.idle() && distance_squared(u.tile(), post) > 14 * 14)
            .map(|u| u.id())
            .collect();
        if !away.is_empty() {
            orders.send(Order::FormationMove {
                units: away,
                formation: Formation::Line,
                to: post,
                queued: false,
                attack_move: true,
            });
        }
    }

    /// Stay with one realm while it has buildings; take the nearest, weakest one next.
    fn choose(&mut self, turn: &Turn, center: TileCoord) {
        self.skipped.retain(|_, until| *until > turn.now);
        let open: Vec<&Building> = turn
            .enemy_buildings
            .iter()
            .filter(|b| {
                !self.skipped.contains_key(&b.id())
                    && !matches!(
                        b.kind(),
                        BuildingKind::PalisadeWall
                            | BuildingKind::StoneWall
                            | BuildingKind::Bridge
                            | BuildingKind::Road
                    )
            })
            .collect();
        if self
            .target
            .is_some_and(|id| open.iter().any(|b| b.id() == id))
        {
            return;
        }
        if !self.victim.is_some_and(|v| open.iter().any(|b| b.owner() == v)) {
            let mut strength: BTreeMap<PlayerId, i64> = BTreeMap::new();
            for (_, _, owner) in self.seen.values() {
                *strength.entry(*owner).or_default() += 1;
            }
            self.victim = open
                .iter()
                .min_by_key(|b| {
                    let far = (distance_squared(b.center(), turn.home) as f64).sqrt() as i64;
                    (
                        far + strength.get(&b.owner()).copied().unwrap_or(0) * 2,
                        b.id().into_key(),
                    )
                })
                .map(|b| b.owner());
        }
        self.target = open
            .iter()
            .filter(|b| Some(b.owner()) == self.victim)
            .min_by_key(|b| {
                let far = (distance_squared(b.center(), center) as f64).sqrt() as i64;
                (far + matters(b), b.id().into_key())
            })
            .map(|b| b.id());
        self.target_since = turn.now;
    }

    /// No building known: sweep the map in squads and kill whoever is met.
    fn search(&mut self, world: &World, turn: &Turn, host: &[&Unit], orders: &mut Orders) {
        let center = center_of(host);
        orders.focus_view(center);
        if turn.now < self.next_search {
            return;
        }
        self.next_search = turn.now + 45 * turn.hz;
        let (width, height) = world.map_size();
        let mut spots = Vec::new();
        for y in 0..6 {
            for x in 0..6 {
                let tile = TileCoord::new((2 * x + 1) * width / 12, (2 * y + 1) * height / 12);
                if world.passable(tile) != Some(false) {
                    spots.push(tile);
                }
            }
        }
        if spots.is_empty() {
            return;
        }
        let from = center.unwrap_or(turn.home);
        spots.sort_by_key(|t| {
            (
                world.visibility(*t) != aoe_sdk::Visibility::Unexplored,
                distance_squared(*t, from),
            )
        });
        let ids: Vec<EntityId> = host.iter().map(|u| u.id()).collect();
        for (index, squad) in ids.chunks(ids.len().div_ceil(4).max(1)).enumerate() {
            let spot = spots[(self.search_turn + index * 3) % spots.len()];
            orders.send(Order::FormationMove {
                units: squad.to_vec(),
                formation: Formation::Line,
                to: spot,
                queued: false,
                attack_move: true,
            });
        }
        self.search_turn += 1;
    }
}
