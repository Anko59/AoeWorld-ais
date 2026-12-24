use super::*;
use aoe_sdk::{CombatStance, Formation, PlayerId, Visibility};
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
struct Holding {
    owner: PlayerId,
    kind: B,
    at: TileCoord,
    hp: u16,
    max_hp: u16,
}

#[derive(Clone, Copy)]
enum Request {
    Attack(EntityId, bool),
    March(TileCoord),
}

#[derive(Clone, Copy)]
struct Objective {
    id: EntityId,
    approach: TileCoord,
    chosen: u64,
    best_distance: i64,
    progress: u64,
}

#[derive(Default)]
pub(super) struct Campaign {
    holdings: BTreeMap<EntityId, Holding>,
    contacts: BTreeMap<PlayerId, (TileCoord, u64)>,
    field_estimate: BTreeMap<PlayerId, (usize, u64)>,
    refused_targets: BTreeMap<EntityId, u64>,
    refused_tiles: BTreeMap<TileCoord, u64>,
    shots: BTreeMap<u64, (u64, Request)>,
    deployed: BTreeSet<EntityId>,
    scout_orders: BTreeMap<EntityId, u64>,
    scout_goals: BTreeMap<EntityId, TileCoord>,
    explored_cells: BTreeMap<(i32, i32), u64>,
    pivot: Option<TileCoord>,
    victim: Option<PlayerId>,
    objective: Option<Objective>,
    next_objective: u64,
    next_wave: u64,
    last_assault: u64,
    last_march: u64,
    last_defend: u64,
    routed_until: u64,
    march_goal: Option<TileCoord>,
    search_goal: Option<(TileCoord, u64)>,
    last_front: Option<TileCoord>,
    last_attack: Option<(EntityId, u64)>,
}

impl Campaign {
    pub(super) fn summary(&self) -> String {
        format!("{} deployed, {} known positions, objective {:?}, march {:?}",
            self.deployed.len(), self.holdings.len(), self.objective.map(|o| o.id), self.march_goal)
    }

    pub(super) fn learn(&mut self, now: u64, events: &[Event]) {
        for event in events {
            match event {
                Event::BuildingDestroyed { id, .. } => {
                    self.holdings.remove(id);
                    if self.objective.is_some_and(|o| o.id == *id) {
                        self.objective = None;
                        self.next_objective = 0;
                    }
                }
                Event::UnitDied { id, mine: true, .. } => {
                    self.deployed.remove(id);
                    self.scout_orders.remove(id);
                    self.scout_goals.remove(id);
                }
                Event::OrderResult { sequence, result } => {
                    let Some((_, request)) = self.shots.remove(sequence) else { continue };
                    if *result == CommandResult::Accepted {
                        continue;
                    }
                    match request {
                        Request::Attack(id, structure) => {
                            use CommandResult::*;
                            let gone = matches!(result, RejectedInvalidTarget | RejectedUnknownEntity);
                            let unavailable = matches!(result, RejectedUnreachable | RejectedInvalidDestination);
                            if gone || unavailable {
                                self.refused_targets.insert(id, now + if structure { 100 } else { 6 });
                                if self.objective.is_some_and(|o| o.id == id) {
                                    self.objective = None;
                                    self.next_objective = now + 2;
                                }
                            }
                        }
                        Request::March(goal) => {
                            if matches!(result, CommandResult::RejectedUnreachable
                                | CommandResult::RejectedInvalidDestination)
                            {
                                self.refused_tiles.insert(goal, now + 90);
                                if self.march_goal == Some(goal) {
                                    self.march_goal = None;
                                    self.search_goal = None;
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn run(&mut self, turn: &mut Turn<'_>, profiles: &mut BTreeMap<U, UnitProfile>) {
        self.observe(turn);
        let mut scouts = Vec::new();
        let mut field = Vec::new();
        let mut siege = Vec::new();
        for u in &turn.units {
            let kind = u.kind();
            if kind == U::Villager {
                continue;
            }
            let p = profile(profiles, turn.world, kind);
            if p.naval {
                continue;
            }
            if kind == U::Scout && (!self.deployed.contains(&u.id()) || turn.eco.age() < Age::Castle) {
                scouts.push(*u);
            } else if p.siege {
                siege.push(*u);
            } else if (p.armed && u.is_military()) || kind == U::Monk {
                field.push(*u);
            }
        }
        let visible_scout = scouts.first().map(Unit::tile);
        if turn.eco.age() < Age::Castle {
            self.scout(turn, &scouts, None);
            if let Some(at) = visible_scout && turn.now.is_multiple_of(9) {
                turn.orders.focus_view(Some(at));
            }
            return;
        }

        // Divide fresh troops from the expedition. A reinforcement order never
        // changes the formation or progress of the veterans already fighting.
        if scouts.len() > 2 {
            field.extend(scouts.drain(2..));
        }
        let main: Vec<_> = field.iter().filter(|u| u.kind() != U::Monk).copied().collect();
        let reinforcements: Vec<_> = main.iter().filter(|u| !self.deployed.contains(&u.id())).copied().collect();
        let fighters: Vec<_> = main.iter().filter(|u| self.deployed.contains(&u.id())).copied().collect();
        let aim = self.objective.and_then(|o| self.holdings.get(&o.id)).map(|b| b.at)
            .or(self.search_goal.map(|(at, _)| at));
        let front = anchor(&fighters, aim.unwrap_or(turn.home)).or(anchor(&reinforcements, turn.home)).unwrap_or(turn.home);
        self.last_front = Some(front);
        let raiders: Vec<_> = turn.enemies.iter().filter(|e| (e.is_military() || e.kind() == U::Scout)
            && near(e.tile(), turn.home, 26) && !profile(profiles, turn.world, e.kind()).naval
            && turn.world.land_reachable(turn.home, e.tile())).copied().collect();

        let defenders = if raiders.len() >= 2 {
            let mut guards: Vec<_> = reinforcements.iter().chain(fighters.iter())
                .filter(|u| near(u.tile(), turn.home, 42)).copied().collect();
            guards.sort_unstable_by_key(|u| (distance_squared(u.tile(), turn.home), u.id()));
            guards.truncate((raiders.len() * 2 + 3).min(35));
            if turn.now >= self.last_defend + 6 {
                self.last_defend = turn.now;
                let mark = raiders.iter().min_by_key(|e| (distance_squared(e.tile(), turn.home), e.id()));
                if let Some(mark) = mark {
                    self.attack(turn, &guards, mark.id(), false);
                    for u in &guards {
                        self.deployed.remove(&u.id());
                    }
                }
            }
            guards.into_iter().map(|u| u.id()).collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };

        let reserve: Vec<_> = reinforcements.into_iter().filter(|u| !defenders.contains(&u.id())).collect();
        let active: Vec<_> = fighters.into_iter().filter(|u| !defenders.contains(&u.id())).collect();
        if active.is_empty() && turn.now >= self.routed_until {
            let wave_size = if main.len() >= 25 || turn.now > 3600 { 8 } else { 11 };
            if reserve.len() >= wave_size {
                let goal = self.choose(turn, front, siege.len(), reserve.len());
                if let Some(goal) = goal {
                    self.launch(turn, &reserve, goal);
                } else {
                    self.sweep(turn, &reserve, front);
                }
            }
        } else if !active.is_empty() {
            if turn.now >= self.next_wave && reserve.len() >= if active.len() < 7 { 4 } else { 7 } {
                let meet = stand_near(turn.world, front, front, &self.refused_tiles, turn.now).unwrap_or(front);
                self.launch(turn, &reserve, meet);
                self.next_wave = turn.now + 17;
            }
            self.drive(turn, &active, &siege, &field, front, profiles);
        }
        let local = self.objective.and_then(|o| self.holdings.get(&o.id)).map(|b| b.at);
        self.scout(turn, &scouts, local.or(self.pivot));
        if turn.now.is_multiple_of(9) {
            // When the main force is abroad, return the view to the economy every
            // third look. Scouting decisions can still use remembered structures.
            let look = if turn.now.is_multiple_of(27) { turn.home } else if active.is_empty() {
                visible_scout.unwrap_or(front)
            } else {
                front
            };
            turn.orders.focus_view(Some(look));
        }
    }

    fn observe(&mut self, turn: &Turn<'_>) {
        self.shots.retain(|_, (sent, _)| turn.now < *sent + 30);
        self.refused_tiles.retain(|_, until| turn.now < *until);
        self.refused_targets.retain(|_, until| turn.now < *until);
        let seen = turn.world.known_enemy_buildings();
        let seen_ids: BTreeSet<_> = seen.iter().map(Building::id).collect();
        self.holdings.retain(|id, b| {
            seen_ids.contains(id) || turn.world.visibility(b.at) != Visibility::Visible
        });
        for b in seen {
            let at = b.center();
            if b.visible && b.state.hp > 0 {
                self.holdings.insert(b.id(), Holding {
                    owner: b.owner(), kind: b.kind(), at, hp: b.state.hp, max_hp: b.state.max_hp,
                });
            } else if b.state.hp > 0 && !self.holdings.contains_key(&b.id()) {
                self.holdings.insert(b.id(), Holding {
                    owner: b.owner(), kind: b.kind(), at, hp: b.state.hp, max_hp: b.state.max_hp,
                });
            }
        }
        let mut seen_army = BTreeMap::<PlayerId, usize>::new();
        for enemy in &turn.enemies {
            if enemy.kind() == U::Villager || enemy.is_military() {
                self.contacts.insert(enemy.owner(), (enemy.tile(), turn.now));
            }
            if enemy.is_military() {
                *seen_army.entry(enemy.owner()).or_default() += 1;
            }
        }
        for (realm, number) in seen_army {
            let entry = self.field_estimate.entry(realm).or_default();
            if turn.now > entry.1 + 100 || number >= entry.0 {
                *entry = (number, turn.now);
            }
        }
        self.contacts.retain(|_, (_, seen)| turn.now < *seen + 210);
    }

    fn choose(&mut self, turn: &Turn<'_>, from: TileCoord, rams: usize, fighters: usize) -> Option<TileCoord> {
        if let Some(o) = self.objective
            && let Some(b) = self.holdings.get(&o.id)
            && !self.refused_targets.contains_key(&o.id)
            && turn.now < o.progress + 75
            && turn.now < o.chosen + 420
        {
            if let Some(o) = self.objective.as_mut() {
                let d = distance_squared(from, b.at);
                if d + 16 < o.best_distance {
                    o.best_distance = d;
                    o.progress = turn.now;
                }
            }
            return Some(o.approach);
        }
        if let Some(o) = self.objective.take() {
            self.refused_targets.insert(o.id, turn.now + 95);
        }
        if turn.now < self.next_objective {
            return None;
        }
        self.next_objective = turn.now + 9;

        let mut realms = BTreeMap::<PlayerId, (usize, usize, usize)>::new();
        for b in self.holdings.values() {
            let entry = realms.entry(b.owner).or_default();
            entry.0 += usize::from(production(b.kind));
            entry.1 += usize::from(b.kind == B::TownCenter);
            entry.2 += usize::from(b.kind == B::Castle);
        }
        let mut choices: Vec<_> = self.holdings.iter().filter(|(id, b)| {
            !self.refused_targets.contains_key(id) && useful(b.kind)
                && (b.kind != B::Castle || rams >= 2 || fighters >= 35)
        }).map(|(&id, b)| {
            let (producers, towns, castles) = realms.get(&b.owner).copied().unwrap_or_default();
            let defenders = self.field_estimate.get(&b.owner).map_or(0, |&(n, seen)| {
                n.saturating_sub((turn.now.saturating_sub(seen) / 8) as usize)
            });
            let strategic = match b.kind {
                B::TownCenter => if rams >= 2 || fighters >= 20 { -55 } else { 14 },
                B::Castle => if rams >= 2 { 20 } else { 64 },
                B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -15,
                B::Dock | B::Monastery => 4,
                _ => 40,
            };
            let focus = if self.victim == Some(b.owner) { -90 } else { 0 };
            let injury = if b.max_hp == 0 { 0 } else { 24 * i64::from(b.hp) / i64::from(b.max_hp) };
            let distance = (distance_squared(from, b.at) as f64).sqrt() as i64;
            let nearby_fort = self.holdings.values().any(|fort| fort.owner == b.owner
                && fort.kind == B::Castle && near(b.at, fort.at, 12));
            let penalty = if nearby_fort && rams < 2 { 60 } else { 0 };
            let rank = distance + (4 * producers + 18 * towns + 28 * castles + 4 * defenders) as i64
                + strategic + focus + injury + penalty;
            (rank, id, *b)
        }).collect();
        choices.sort_unstable_by_key(|&(rank, id, _)| (rank, id));

        for (_, id, building) in choices.into_iter().take(24) {
            let stand = offset(building.at, from, if fort(building.kind) { 12.0 } else { 5.0 });
            let approach = stand_near(turn.world, from, stand, &self.refused_tiles, turn.now)
                .filter(|&at| near(at, building.at, 17));
            let Some(approach) = approach else {
                self.refused_targets.insert(id, turn.now + 40);
                continue;
            };
            if self.victim != Some(building.owner) {
                self.victim = Some(building.owner);
                eprintln!("{}s rides for {:?} near ({},{})", turn.now, building.owner, building.at.x, building.at.y);
            }
            self.pivot = Some(building.at);
            self.objective = Some(Objective {
                id, approach, chosen: turn.now, best_distance: distance_squared(from, building.at),
                progress: turn.now,
            });
            self.last_march = 0;
            return Some(approach);
        }
        None
    }

    fn launch(&mut self, turn: &mut Turn<'_>, units: &[Unit], goal: TileCoord) {
        if units.is_empty() {
            return;
        }
        for group in units.chunks(24) {
            self.march(turn, group, goal, true);
            self.deployed.extend(group.iter().map(Unit::id));
        }
        self.next_wave = turn.now + 17;
    }

    fn drive(
        &mut self, turn: &mut Turn<'_>, active: &[Unit], siege: &[Unit], field: &[Unit],
        front: TileCoord, profiles: &mut BTreeMap<U, UnitProfile>,
    ) {
        let local: Vec<_> = active.iter().filter(|u| near(u.tile(), front, 21)).copied().collect();
        let available_rams: Vec<_> = siege.iter().filter(|u| near(u.tile(), front, 24)).copied().collect();
        let marks: Vec<_> = turn.enemies.iter().filter(|e| near(e.tile(), front, 23)
            && !profile(profiles, turn.world, e.kind()).naval
            && (e.is_military() || matches!(e.kind(), U::Villager | U::Scout))
            && !self.refused_targets.contains_key(&e.id())).copied().collect();
        let danger: Vec<_> = marks.iter().filter(|e| (e.is_military() || e.kind() == U::Scout)
            && near(e.tile(), front, 15)).copied().collect();
        let work = self.choose(turn, front, siege.len(), active.len());
        let target = self.objective.and_then(|o| self.holdings.get(&o.id).copied().map(|b| (o, b)));
        let forts: Vec<_> = self.holdings.values().filter(|b| fort(b.kind) && near(b.at, front, 35))
            .copied().collect();
        let allowed = |tile| !forts.iter().any(|b| {
            near(tile, b.at, 9)
                && !(target.is_some_and(|(_, t)| t.at == b.at)
                    && (b.kind != B::Castle || available_rams.len() >= 2 || local.len() >= 32))
        });

        if danger.len() >= 7 && danger.len() * 3 > local.len() * 5 && local.len() * 2 >= active.len()
            && near(front, turn.home, 200) && !near(front, turn.home, 23)
        {
            let back = offset(front, turn.home, 19.0);
            if let Some(back) = stand_near(turn.world, front, back, &self.refused_tiles, turn.now) {
                self.march(turn, &local, back, false);
                for u in &local {
                    self.deployed.remove(&u.id());
                }
                self.routed_until = turn.now + 18;
                self.objective = None;
                return;
            }
        }
        let weak = |u: &Unit| i64::from(u.state.hp);
        let guard = danger.iter().filter(|u| allowed(u.tile())).min_by_key(|u| {
            (distance_squared(front, u.tile()) + weak(u) / 4, u.id())
        });
        if let Some(enemy) = guard
            && self.last_attack.is_none_or(|(id, when)| id != enemy.id() || turn.now > when + 6)
        {
            let close: Vec<_> = local.iter().filter(|u| near(u.tile(), enemy.tile(), 17)).copied().collect();
            self.attack(turn, &close, enemy.id(), false);
        }

        let ranged_soldiers = local.iter().filter(|u| profile(profiles, turn.world, u.kind()).range > 1).count();
        let fight_building = target.is_some_and(|(_, b)| {
            let guarded = fort(b.kind);
            let strong = if b.kind == B::Castle {
                available_rams.len() >= 2 || local.len() >= 34
            } else {
                !guarded || available_rams.len() >= 1 || (local.len() >= 13 && ranged_soldiers * 2 < local.len())
                    || local.len() >= 48
            };
            strong && near(front, b.at, if guarded { 20 } else { 16 })
        });
        if let Some((o, b)) = target {
            let visible = turn.world.building(o.id).is_some_and(|b| b.visible);
            if fight_building && visible {
                let target_changed = self.last_attack.is_none_or(|(id, when)| id != o.id || turn.now > when + 13);
                if target_changed && guard.is_none() {
                    let ready: Vec<_> = local.iter().filter(|u| u.state.attack_target != Some(o.id)).copied().collect();
                    self.attack(turn, &ready, o.id, true);
                }
                if turn.now >= self.last_assault + 8 {
                    self.last_assault = turn.now;
                    let batter: Vec<_> = available_rams.iter().filter(|u| u.state.attack_target != Some(o.id)).copied().collect();
                    if !batter.is_empty() {
                        self.attack(turn, &batter, o.id, true);
                    }
                }
                if let Some(o) = self.objective.as_mut()
                    && (local.iter().any(|u| u.state.attack_target == Some(o.id))
                        || available_rams.iter().any(|u| u.state.attack_target == Some(o.id)))
                    && turn.now < o.chosen + 135
                {
                    o.progress = turn.now;
                }
            } else if let Some(goal) = work {
                let need_visibility = !visible && near(front, goal, 8);
                let goal = if need_visibility {
                    let spot = offset(b.at, front, 5.0);
                    stand_near(turn.world, front, spot, &self.refused_tiles, turn.now).unwrap_or(goal)
                } else { goal };
                if guard.is_none() && self.due_march(turn, goal, &local) {
                    self.march(turn, &local, goal, true);
                }
            }
            if turn.now.is_multiple_of(12) {
                let support = stand_near(turn.world, front, o.approach, &self.refused_tiles, turn.now).unwrap_or(o.approach);
                let rear: Vec<_> = siege.iter().filter(|s| (!visible || !near(s.tile(), b.at, 23))
                    && !near(s.tile(), support, 6) && s.state.attack_target.is_none())
                    .chain(field.iter().filter(|s| s.kind() == U::Monk && !near(s.tile(), support, 7)))
                    .copied().collect();
                for group in rear.chunks(12) {
                    self.march(turn, group, support, false);
                }
            }
        } else {
            // A training building can be gone while its villagers are still hiding
            // in the forest. Spend the nearby search first, then fan out.
            let prey = marks.iter().filter(|u| allowed(u.tile())).min_by_key(|u| {
                (u.kind() != U::Villager, distance_squared(front, u.tile()), u.id())
            });
            if guard.is_none()
                && let Some(enemy) = prey
            {
                self.attack(turn, &local, enemy.id(), false);
            } else if guard.is_none() {
                self.sweep(turn, active, front);
            }
        }
        self.join_stragglers(turn, active, front);
    }

    fn due_march(&self, turn: &Turn<'_>, goal: TileCoord, troops: &[Unit]) -> bool {
        !troops.is_empty() && (self.march_goal != Some(goal)
            || (turn.now >= self.last_march + 15 && troops.iter().any(Unit::idle)))
    }

    fn join_stragglers(&mut self, turn: &mut Turn<'_>, active: &[Unit], front: TileCoord) {
        if !turn.now.is_multiple_of(12) {
            return;
        }
        let late: Vec<_> = active.iter().filter(|u| !near(u.tile(), front, 22)
            && (u.idle() || !u.state.moving)).copied().collect();
        if late.is_empty() {
            return;
        }
        let goal = stand_near(turn.world, front, front, &self.refused_tiles, turn.now).unwrap_or(front);
        for group in late.chunks(18) {
            self.march(turn, group, goal, true);
        }
    }

    fn attack(&mut self, turn: &mut Turn<'_>, units: &[Unit], target: EntityId, building: bool) {
        if units.is_empty() {
            return;
        }
        for group in units.chunks(28) {
            let sequence = turn.orders.send(Order::AttackSelection {
                units: group.iter().map(Unit::id).collect(), target,
            });
            self.shots.insert(sequence, (turn.now, Request::Attack(target, building)));
        }
        if !building {
            self.last_attack = Some((target, turn.now));
        }
    }

    fn march(&mut self, turn: &mut Turn<'_>, units: &[Unit], goal: TileCoord, fight: bool) {
        if units.is_empty() {
            return;
        }
        let sequence = turn.orders.send(Order::FormationMove {
            units: units.iter().map(Unit::id).collect(),
            formation: Formation::Line, to: goal, queued: false, attack_move: fight,
        });
        self.shots.insert(sequence, (turn.now, Request::March(goal)));
        if fight {
            self.last_march = turn.now;
            self.march_goal = Some(goal);
        }
    }

    fn scout(&mut self, turn: &mut Turn<'_>, scouts: &[Unit], pivot: Option<TileCoord>) {
        for (index, scout) in scouts.iter().take(3).enumerate() {
            let id = scout.id();
            let at = scout.tile();
            self.explored_cells.insert((at.x.div_euclid(21), at.y.div_euclid(21)), turn.now);
            let due = self.scout_orders.get(&id).is_none_or(|&time| turn.now >= time);
            if !due && !scout.idle() {
                continue;
            }
            if !due && self.scout_goals.get(&id).is_some_and(|&goal| !near(at, goal, 6)) {
                continue;
            }
            if !self.scout_orders.contains_key(&id) {
                turn.orders.send(Order::SetStance { units: vec![id], stance: CombatStance::StandGround });
            }
            let local = pivot.filter(|_| index == 0 && turn.now > 1000);
            let home = turn.home;
            let (w, h) = turn.world.map_size();
            let mirrored = TileCoord::new(w - home.x - 1, h - home.y - 1);
            let preferred = if turn.now < 480 { Some(mirrored) } else { local };
            if let Some(goal) = self.explore(turn, at, preferred, 14) {
                self.scout_orders.insert(id, turn.now + 32);
                self.scout_goals.insert(id, goal);
                let sequence = turn.orders.send(Order::Move { unit: id, to: goal });
                self.shots.insert(sequence, (turn.now, Request::March(goal)));
            } else if due {
                self.scout_orders.insert(id, turn.now + 38);
                self.scout_goals.remove(&id);
                turn.orders.send(Order::AutoScout { unit: id, enabled: true });
            }
        }
    }

    fn sweep(&mut self, turn: &mut Turn<'_>, army: &[Unit], from: TileCoord) {
        let keep = self.search_goal.filter(|&(goal, until)| turn.now < until && !near(from, goal, 8));
        if let Some((goal, _)) = keep {
            if self.due_march(turn, goal, army) {
                self.launch(turn, army, goal);
            }
            return;
        }
        let cell = (from.x.div_euclid(21), from.y.div_euclid(21));
        self.explored_cells.insert(cell, turn.now);
        let contact = self.victim.and_then(|owner| self.contacts.get(&owner))
            .filter(|&&(at, seen)| turn.now < seen + 115 && !near(from, at, 9))
            .map(|&(at, _)| at);
        let goal = contact.and_then(|at| stand_near(turn.world, from, at, &self.refused_tiles, turn.now))
            .or_else(|| self.explore(turn, from, self.pivot, 16));
        if let Some(goal) = goal {
            self.explored_cells.insert((goal.x.div_euclid(21), goal.y.div_euclid(21)), turn.now);
            self.search_goal = Some((goal, turn.now + 115));
            self.launch(turn, army, goal);
        }
    }

    fn explore(&self, turn: &Turn<'_>, from: TileCoord, focus: Option<TileCoord>, margin: i32) -> Option<TileCoord> {
        let (w, h) = turn.world.map_size();
        let origin = focus.unwrap_or(from);
        let mut cells = Vec::new();
        // Sparse lattice. Each search can first send a unit to a known frontier,
        // then extend the next leg once that scout reveals more land.
        for y in (10..h).step_by(21) {
            for x in (10..w).step_by(21) {
                let at = TileCoord::new(x, y);
                if near(from, at, margin) || turn.world.known_water(at) {
                    continue;
                }
                let cell = (x.div_euclid(21), y.div_euclid(21));
                let visited = self.explored_cells.get(&cell).copied();
                let age = visited.map_or(900, |when| turn.now.saturating_sub(when));
                if age < 110 {
                    continue;
                }
                let unknown = turn.world.visibility(at) == Visibility::Unexplored;
                let rank = (distance_squared(from, at) as f64).sqrt() as i64
                    + (distance_squared(origin, at) as f64).sqrt() as i64 * i64::from(focus.is_some())
                    + if unknown { 0 } else { 50 }
                    + if visited.is_some() && age < 400 { 90 } else { 0 };
                cells.push((rank, x, y));
            }
        }
        cells.sort_unstable();
        for (_, x, y) in cells.into_iter().take(18) {
            let at = TileCoord::new(x, y);
            let found = if turn.world.land_reachable(from, at) {
                Some(at)
            } else {
                turn.world.land_frontier(from, at)
            };
            if let Some(goal) = found
                && !near(from, goal, margin - 5)
                && !self.refused_tiles.contains_key(&goal)
                && !self.holdings.values().any(|b| fort(b.kind) && near(b.at, goal, 11))
            {
                return Some(goal);
            }
        }
        None
    }
}

fn production(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Barracks | B::ArcheryRange | B::Stable | B::Castle
        | B::SiegeWorkshop | B::Dock | B::Monastery | B::Market)
        || !rules::trainable(kind).is_empty()
}

fn useful(kind: B) -> bool {
    // Once production is gone, clear every remaining structure in the realm.
    let _ = kind;
    true
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower)
}

fn anchor(units: &[Unit], toward: TileCoord) -> Option<TileCoord> {
    let count = units.len() as i64;
    if count == 0 {
        return None;
    }
    let mean = TileCoord::new(
        (units.iter().map(|u| i64::from(u.tile().x)).sum::<i64>() / count) as i32,
        (units.iter().map(|u| i64::from(u.tile().y)).sum::<i64>() / count) as i32,
    );
    // Pick a real member near the center, keeping the anchor on the army's
    // terrain component even when a river bends through the arithmetic mean.
    units.iter().min_by_key(|u| (distance_squared(u.tile(), mean), distance_squared(u.tile(), toward), u.id()))
        .map(Unit::tile)
}

fn stand_near(
    world: &World, from: TileCoord, at: TileCoord,
    rejected: &BTreeMap<TileCoord, u64>, now: u64,
) -> Option<TileCoord> {
    let local = around(at, 6);
    let blocked = world.resources_in(None, local);
    let buildings = world.my_buildings(None);
    let occupied = |tile| {
        blocked.iter().any(|n| n.tile == tile)
            || buildings.iter().any(|b| b.footprint().contains(tile))
    };
    for r in 0..=6_i32 {
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dy.abs()) != r {
                    continue;
                }
                let tile = TileCoord::new(at.x + dx, at.y + dy);
                if !rejected.get(&tile).is_some_and(|&until| now < until)
                    && world.land_known(tile) && !occupied(tile) && world.land_reachable(from, tile)
                {
                    return Some(tile);
                }
            }
        }
    }
    None
}
