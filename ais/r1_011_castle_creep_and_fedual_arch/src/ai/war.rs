//! Training, research, market, army, shelter and scouting.
use super::*;
use aoe_sdk::{Formation, TradeResource};

impl Ai {
    /// Villagers hide in strongholds from nearby soldiers and come out again.
    pub(super) fn defend_villagers(
        &mut self,
        world: &World,
        orders: &mut Orders,
        villagers: &[Unit],
    ) {
        if !self.every("shelter", 3) {
            return;
        }
        let enemies: Vec<Unit> = world
            .visible_enemies()
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        let shelters: Vec<Building> = world
            .my_complete_buildings(None)
            .into_iter()
            .filter(|b| b.garrison_capacity() > 0)
            .collect();
        let mine = world
            .my_units(None)
            .iter()
            .filter(|u| u.is_military())
            .count();
        let mut room: BTreeMap<Id, usize> = shelters
            .iter()
            .map(|b| {
                let cap = usize::from(b.garrison_capacity());
                (b.id(), cap.saturating_sub(b.garrison().len()))
            })
            .collect();
        let mut threatened = 0;
        for v in villagers {
            let close = enemies
                .iter()
                .filter(|e| dist(e.tile(), v.tile()) <= 8)
                .count();
            if close < 2 || (mine > close * 2) {
                continue;
            }
            threatened += 1;
            let safe = shelters
                .iter()
                .filter(|b| room[&b.id()] > 0 && dist(b.center(), v.tile()) <= 25)
                .min_by_key(|b| distance_squared(b.center(), v.tile()));
            if let Some(b) = safe
                && !self.busy(v.id())
            {
                orders.send(Order::Garrison {
                    unit: v.id(),
                    building: b.id(),
                });
                *room.entry(b.id()).or_default() -= 1;
                self.occupy(v.id(), 15);
            }
        }
        if threatened == 0 && self.every("release", 20) {
            for b in &shelters {
                let holds_villagers = b.garrison().iter().any(|g| g.kind == UnitKind::Villager);
                let danger = enemies.iter().any(|e| dist(e.tile(), b.center()) <= 12);
                let shooting = b.kind() == BuildingKind::Castle
                    && self.foes.values().any(|f| dist(f.at, b.center()) <= 12);
                if holds_villagers && !danger && !shooting {
                    for g in b.garrison() {
                        if g.kind == UnitKind::Villager {
                            orders.send(Order::Ungarrison {
                                building: b.id(),
                                unit: Some(g.id),
                            });
                        }
                    }
                }
            }
        }
    }

    pub(super) fn train(&mut self, world: &World, orders: &mut Orders, villagers: usize) {
        let Some(e) = world.economy() else { return };
        let age = e.age();
        let s = e.stockpile();
        let researched: Vec<Tech> = e.researched().collect();
        // Keep the Town Center free once an age is in reach.
        let saving = (age == Age::Dark && villagers >= 22)
            || (age == Age::Feudal
                && villagers >= 30
                && self.has(world, BuildingKind::Blacksmith)
                && self.has(world, BuildingKind::Market));
        // Reserve the age before ranges and Stables spend the bank. Otherwise a full
        // military queue can postpone Castle Age indefinitely.
        if saving {
            let tech = if age == Age::Dark {
                Tech::FeudalAge
            } else {
                Tech::CastleAge
            };
            let cost = rules::tech_cost(tech);
            if self.afford(world, cost) {
                self.pay(cost);
            }
        }
        let army: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        let archers = army
            .iter()
            .filter(|u| rules::unit_profile(u.kind()).line == UnitKind::Archer)
            .count();
        for b in world.my_complete_buildings(None) {
            if !b.idle() {
                continue;
            }
            let options = rules::training_options(b.kind(), age, &researched);
            let kind = match b.kind() {
                BuildingKind::TownCenter => {
                    (!saving && villagers < 60).then_some(UnitKind::Villager)
                }
                BuildingKind::ArcheryRange => {
                    let want = army.len() < 70 && (s.food > 80 || army.len() < 12);
                    options
                        .iter()
                        .copied()
                        .find(|k| rules::unit_profile(*k).line == UnitKind::Archer)
                        .filter(|_| want && s.gold > 25)
                }
                BuildingKind::Barracks => {
                    let threat = !world.visible_enemies().is_empty();
                    let want = match age {
                        Age::Dark => threat && army.len() < 4,
                        Age::Feudal => army.len() < (archers / 3 + 4).min(16),
                        _ => army.len() < 40 && (s.food > 350 || army.len() < 8),
                    };
                    options
                        .iter()
                        .copied()
                        .find(|k| *k == UnitKind::Spearman || *k == UnitKind::Pikeman)
                        .filter(|_| {
                            want && (age < Age::Castle || s.gold < 150 || army.len() % 3 == 0)
                        })
                        .or_else(|| options.first().copied().filter(|_| want))
                }
                BuildingKind::Stable => options
                    .iter()
                    .copied()
                    .find(|k| matches!(k, UnitKind::Knight | UnitKind::Cavalier | UnitKind::Paladin))
                    .filter(|_| army.len() < 55),
                BuildingKind::SiegeWorkshop => {
                    let rams = army
                        .iter()
                        .filter(|u| {
                            matches!(
                                u.kind(),
                                UnitKind::BatteringRam | UnitKind::CappedRam | UnitKind::SiegeRam
                            )
                        })
                        .count();
                    options
                        .iter()
                        .copied()
                        .find(|k| {
                            matches!(
                                k,
                                UnitKind::BatteringRam | UnitKind::CappedRam | UnitKind::SiegeRam
                            )
                        })
                        .filter(|_| rams < 6)
                }
                BuildingKind::Castle => options
                    .iter()
                    .copied()
                    .find(|k| *k == UnitKind::Trebuchet)
                    .filter(|_| {
                        army.iter()
                            .filter(|u| {
                                matches!(
                                    u.kind(),
                                    UnitKind::Trebuchet | UnitKind::TrebuchetUnpacked
                                )
                            })
                            .count()
                            < 4
                    }),
                _ => None,
            };
            let Some(kind) = kind else { continue };
            let cost = rules::unit_cost(kind);
            // Never let a full military queue starve replacement Villagers.
            if b.kind() != BuildingKind::TownCenter && s.food < 60 && villagers >= 20 {
                continue;
            }
            if self.afford(world, cost) {
                orders.send(Order::Train {
                    building: b.id(),
                    kind,
                });
                self.pay(cost);
            }
        }
        if age >= Age::Feudal && self.every("research", 15) {
            let first = [Tech::Fletching, Tech::BodkinArrow];
            for t in rules::technologies() {
                let cheap = age >= Age::Castle && s.food > 500 && s.wood > 300;
                if e.has_researched(t.tech)
                    || !(first.contains(&t.tech) || (t.economic && cheap))
                    || t.age > age
                    || t.prerequisite.is_some_and(|p| !e.has_researched(p))
                    || !self.afford(world, rules::tech_cost(t.tech))
                {
                    continue;
                }
                if let Some(b) = world
                    .my_complete_buildings(Some(t.building))
                    .into_iter()
                    .find(|b| b.idle() && b.kind() != BuildingKind::TownCenter)
                {
                    orders.send(Order::Research {
                        building: b.id(),
                        tech: t.tech,
                    });
                    self.pay(rules::tech_cost(t.tech));
                    break;
                }
            }
        }
        if self.every("market", 10)
            && let Some(m) = world
                .my_complete_buildings(Some(BuildingKind::Market))
                .first()
        {
            let trade = if age >= Age::Castle && s.stone < 650 && s.gold > 450 {
                Some((false, TradeResource::Stone))
            } else if s.wood > 1000 {
                Some((true, TradeResource::Wood))
            } else if s.food > 1500 {
                Some((true, TradeResource::Food))
            } else if s.food < 120 && s.gold > 180 {
                Some((false, TradeResource::Food))
            } else {
                None
            };
            match trade {
                Some((true, resource)) => {
                    orders.send(Order::MarketSell {
                        building: m.id(),
                        resource,
                    });
                }
                Some((false, resource)) => {
                    orders.send(Order::MarketBuy {
                        building: m.id(),
                        resource,
                    });
                }
                None => {}
            }
        }
    }

    /// FormationMove refuses occupied building/resource tiles.  Aim at the near edge
    /// of the objective instead of its centre, and stop at a river frontier if needed.
    fn march_goal(&self, world: &World, goal: TileCoord, from: TileCoord) -> TileCoord {
        let clear = |t: TileCoord| {
            world.passable(t) == Some(true)
                && world.resources_in(None, TileRect::new(t, TileCoord::new(t.x + 1, t.y + 1))).is_empty()
                && !world.my_buildings(None).iter().any(|b| b.footprint().contains(t))
                && !self.foes.values().any(|f| f.rect.contains(t))
                && (!world.land_known(from) || !world.land_known(t) || world.land_reachable(from, t))
        };
        if clear(goal) {
            return goal;
        }
        let mut best = None;
        for r in 1..=12_i32 {
            for dy in -r..=r {
                for dx in -r..=r {
                    if dx.abs().max(dy.abs()) != r {
                        continue;
                    }
                    let t = TileCoord::new(goal.x + dx, goal.y + dy);
                    if clear(t) {
                        let key = (distance_squared(t, from), t);
                        if best.is_none_or(|(old, _)| key < old) {
                            best = Some((key, t));
                        }
                    }
                }
            }
            if best.is_some() {
                break;
            }
        }
        best.map(|(_, t)| t)
            .or_else(|| world.land_frontier(from, goal))
            .unwrap_or(goal)
    }

    pub(super) fn army(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        if !self.every("army", 4) {
            return;
        }
        let army: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military())
            .collect();
        if army.is_empty() {
            self.assault = false;
            self.victim = None;
            return;
        }
        // Stay on one realm until its last remembered building is gone. Switching to
        // whichever new building happens to be closest feeds the army away piecemeal.
        if self
            .victim
            .is_none_or(|owner| !self.foes.values().any(|f| f.owner == owner))
        {
            self.victim = self
                .foes
                .iter()
                .filter(|(_, f)| f.kind == BuildingKind::TownCenter)
                .min_by_key(|(_, f)| distance_squared(f.at, home))
                .or_else(|| self.foes.iter().min_by_key(|(_, f)| distance_squared(f.at, home)))
                .map(|(_, f)| f.owner);
        }
        let (siege, soldiers): (Vec<Unit>, Vec<Unit>) = army.iter().partition(|u| {
            rules::unit_profile(u.kind()).siege
                || matches!(u.kind(), UnitKind::Trebuchet | UnitKind::TrebuchetUnpacked)
        });
        // A guessed place with nothing on it, or out of reach for six minutes: try the next.
        let looked = self.target(world, home);
        let since = *self.timers.entry("guess").or_insert(self.now);
        if self.foes.is_empty()
            && (world.visibility(looked) == aoe_sdk::Visibility::Visible
                || self.now > since + 360 * self.hz)
        {
            self.guess += 1;
            self.timers.insert("guess", self.now);
        }
        if army.len() >= 18 || (army.len() >= 12 && siege.len() >= 2) {
            self.assault = true;
        } else if army.len() < 6 {
            self.assault = false;
        }
        let front = self.front(world, home);
        let target = self.target(world, front);
        let enemies = world.visible_enemies();
        let mine: Vec<TileCoord> = world
            .my_buildings(None)
            .iter()
            .map(|b| b.center())
            .collect();
        if self.every("war report", 600) {
            eprintln!(
                "m{} army {} siege {} at {:?} assault {} front {:?} target {:?} home {:?}",
                self.now / self.hz / 60,
                army.len(),
                siege.len(),
                army.last().map(|u| u.tile()),
                self.assault,
                front,
                target,
                home,
            );
        }
        // Soldiers under our own fire or among our buildings come first.
        let intruder = enemies
            .iter()
            .filter(|u| mine.iter().any(|&m| dist(m, u.tile()) <= 12))
            .min_by_key(|u| (!u.is_military(), distance_squared(u.tile(), home)))
            .map(|u| u.tile());
        let rally = self.along(front, target, 5);
        let raw_goal = intruder.unwrap_or(if self.assault { target } else { rally });
        let walk_from = army.first().map_or(front, |u| u.tile());
        let goal = self.march_goal(world, raw_goal, walk_from);
        let march: Vec<Id> = soldiers
            .iter()
            .filter(|u| {
                (u.idle() && dist(u.tile(), goal) > 6)
                    || (intruder.is_none() && self.assault && u.idle())
                    || !self.busy(u.id())
            })
            .filter(|u| u.state.task != aoe_sdk::UnitTask::Attacking)
            .filter(|u| dist(u.tile(), goal) > 6)
            .map(|u| u.id())
            .collect();
        if !march.is_empty() {
            for &u in &march {
                self.occupy(u, 12);
            }
            orders.send(Order::FormationMove {
                units: march,
                formation: Formation::Line,
                to: goal,
                queued: false,
                attack_move: true,
            });
        }
        // Idle soldiers that have arrived pick off what is near: villagers, then buildings.
        for u in soldiers
            .iter()
            .filter(|u| {
                u.idle()
                    || (self.assault
                        && u.state.task != aoe_sdk::UnitTask::Attacking
                        && self.foes.values().any(|f| dist(f.at, u.tile()) <= 16))
            })
            .take(60)
        {
            let prey = enemies
                .iter()
                .filter(|e| dist(e.tile(), u.tile()) <= 10)
                .min_by_key(|e| distance_squared(e.tile(), u.tile()))
                .map(|e| e.id())
                .or_else(|| {
                    self.foes
                        .iter()
                        .filter(|(id, f)| {
                            self.assault
                                && !self.bad_targets.contains_key(id)
                                && dist(f.at, u.tile()) <= 16
                        })
                        .min_by_key(|(_, f)| distance_squared(f.at, u.tile()))
                        .map(|(id, _)| *id)
                });
            if let Some(prey) = prey {
                let seq = orders.send(Order::Attack {
                    unit: u.id(),
                    target: prey,
                });
                self.pending.insert(seq, Pending::Attack(prey));
            }
        }
        // Siege goes for buildings: at once if they are near the front, else with the assault.
        for u in &siege {
            if self.busy(u.id()) {
                continue;
            }
            let prey = self
                .foes
                .iter()
                .filter(|(id, _)| !self.bad_targets.contains_key(id))
                .filter(|(_, f)| self.assault || dist(f.at, front) <= 22)
                .min_by_key(|(_, f)| {
                    let rank = match f.kind {
                        BuildingKind::Castle => 0,
                        BuildingKind::TownCenter => 1,
                        k if k.is_tower() => 2,
                        _ => 3,
                    };
                    (dist(f.at, u.tile()) / 14, rank, distance_squared(f.at, u.tile()))
                })
                .map(|(id, f)| (*id, f.at));
            match prey {
                Some((id, at)) if world.building(id).is_some_and(|b| b.visible) => {
                    if u.state.task != aoe_sdk::UnitTask::Attacking {
                        let seq = orders.send(Order::Attack {
                            unit: u.id(),
                            target: id,
                        });
                        self.pending.insert(seq, Pending::Attack(id));
                        self.occupy(u.id(), 15);
                    }
                }
                other => {
                    let to = other.map_or(rally, |p| p.1);
                    let to = self.march_goal(world, to, u.tile());
                    if u.idle() && dist(u.tile(), to) > 5 {
                        orders.send(Order::Move { unit: u.id(), to });
                        self.occupy(u.id(), 10);
                    }
                }
            }
        }
        // Castles shoot buildings when told to.
        for c in world.my_complete_buildings(Some(BuildingKind::Castle)) {
            if enemies.iter().any(|e| dist(e.tile(), c.center()) <= 10) {
                continue;
            }
            let prey = self
                .foes
                .iter()
                .filter(|(id, f)| !self.bad_targets.contains_key(id) && dist(f.at, c.center()) <= 13)
                .min_by_key(|(_, f)| {
                    (
                        f.kind != BuildingKind::TownCenter,
                        distance_squared(f.at, c.center()),
                    )
                })
                .map(|(id, f)| (*id, f.rect));
            if let Some((id, _)) = prey {
                let seq = orders.send(Order::Attack {
                    unit: c.id(),
                    target: id,
                });
                self.pending.insert(seq, Pending::Attack(id));
                // Every occupant is one more arrow.
                let room = 20usize.saturating_sub(c.garrison().len());
                let help: Vec<Id> = world
                    .my_units(Some(UnitKind::Villager))
                    .iter()
                    .filter(|v| dist(v.tile(), c.center()) <= 14 && !self.busy(v.id()))
                    .take(room.min(10))
                    .map(|v| v.id())
                    .collect();
                for v in help {
                    orders.send(Order::Garrison {
                        unit: v,
                        building: c.id(),
                    });
                    self.occupy(v, 30);
                }
            }
        }
    }

    pub(super) fn scouting(&mut self, world: &World, orders: &mut Orders, home: TileCoord) {
        if !self.every("scout", 8) {
            return;
        }
        let (w, h) = world.map_size();
        let found = self
            .foes
            .values()
            .any(|f| f.kind == BuildingKind::TownCenter);
        let corners = [
            (w - 1 - home.x, h - 1 - home.y),
            (w - 1 - home.x, home.y),
            (home.x, h - 1 - home.y),
        ];
        // When no building is known, soldiers and Scouts comb the map.
        let lost = self.foes.is_empty() && self.now > 900 * self.hz;
        let mut seekers = world.idle_units(Some(UnitKind::Scout));
        if lost {
            seekers.extend(
                world
                    .idle_units(None)
                    .into_iter()
                    .filter(|u| u.is_military())
                    .take(12),
            );
        }
        for u in seekers {
            if lost {
                let cols = (w / 32).max(1);
                let rows = (h / 32).max(1);
                for _ in 0..cols * rows {
                    let cell = (self.sweep as i32 * 7) % (cols * rows);
                    self.sweep += 1;
                    let t = TileCoord::new(16 + 32 * (cell % cols), 16 + 32 * (cell / cols));
                    if world.passable(t) != Some(false) {
                        orders.send(Order::Move { unit: u.id(), to: t });
                        break;
                    }
                }
            } else if !found && self.scout_leg < corners.len() {
                let (x, y) = corners[self.scout_leg];
                self.scout_leg += 1;
                orders.send(Order::Move {
                    unit: u.id(),
                    to: TileCoord::new(x, y),
                });
            } else {
                orders.send(Order::AutoScout {
                    unit: u.id(),
                    enabled: true,
                });
            }
        }
    }
}
