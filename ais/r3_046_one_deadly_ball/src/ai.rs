//! One Deadly Ball: the standard town, but no scattered raids or speculative attacks.
//! A single host keeps one victim, compares real combat strength, and goes through the
//! Town Center before removing the victim's other production.
use aoe_ai::{
    Brain, Candidate, Config, Reference,
    candidate::Decision,
    context::Context,
    geometry::{centroid, dist},
    play::combat::{CombatManager, march::Purpose},
    program::BrainPlayer,
    view::{Building, Tile, Unit},
};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Event, Order, ResourceKind, Tech, TileCoord,
    TradeResource, UnitKind, World,
    program::{Orders, Player},
    rules,
};
use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Default)]
struct Mind {
    /// owner, worth, last seen; four minutes is long enough to cross a large map.
    foes: BTreeMap<u32, (u16, f64, u64)>,
    feared: BTreeMap<u16, (f64, u64)>,
    victim: Option<u16>,
    launches: u32,
    retreats: u32,
    hold_until: u64,
    opening_next: u64,
    next_trade: u64,
    escape: bool,
    bad_sites: Vec<(Tile, u64)>,
    sites_asked: BTreeMap<u64, Tile>,
}

#[derive(Debug, Default)]
struct Doctrine(Mutex<Mind>);

impl Doctrine {
    fn mind(&self) -> MutexGuard<'_, Mind> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn worth(kind: UnitKind) -> f64 {
    let p = rules::unit_profile(kind);
    let c = rules::unit_cost(kind);
    let price = f64::from(c.food + c.wood + c.gold);
    if price == 0.0 {
        return 1.0;
    }
    let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
    price / 70.0
        * if p.siege {
            0.35
        } else if rider && price > 90.0 {
            1.7
        } else {
            1.0
        }
}

fn force<'a>(units: impl IntoIterator<Item = &'a Unit>) -> f64 {
    units
        .into_iter()
        .map(|u| worth(u.kind) * (0.3 + 0.7 * f64::from(u.health())))
        .sum()
}

fn production(kind: B) -> bool {
    !rules::trainable(kind).is_empty()
}

impl Mind {
    fn strength(&self, owner: Option<u16>, now: u64, hz: u64) -> f64 {
        let mut sums: BTreeMap<u16, f64> = BTreeMap::new();
        for (_, (who, value, seen)) in &self.foes {
            if now < *seen + 240 * hz {
                *sums.entry(*who).or_default() += *value;
            }
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }
}

impl Candidate for Doctrine {
    fn name(&self) -> &'static str {
        "one_deadly_ball"
    }

    fn landing(&self, ctx: &mut Context<'_>) -> Decision {
        let (now, hz) = (ctx.tick, ctx.hz());
        {
            let mut mind = self.mind();
            for event in ctx.events {
                if let Event::OrderResult { sequence, result } = event
                    && let Some(site) = mind.sites_asked.remove(sequence)
                    && *result != aoe_sdk::CommandResult::Accepted
                    && *result != aoe_sdk::CommandResult::RejectedInsufficientResources
                {
                    mind.bad_sites.push((site, now + 90 * hz));
                }
            }
            mind.bad_sites.retain(|(_, until)| *until > now);
            for enemy in ctx.enemies.iter().filter(|e| {
                e.alive && e.military && e.kind != UnitKind::Scout
            }) {
                mind.foes
                    .insert(enemy.id, (enemy.owner, worth(enemy.kind), now));
            }
            for event in ctx.events {
                if let Event::UnitDied { id, .. } = event {
                    mind.foes.remove(&id.0);
                }
            }
            mind.foes
                .retain(|_, (_, _, seen)| now < *seen + 240 * hz);
            mind.feared.retain(|_, (_, until)| *until > now);
        }
        self.opening_camp(ctx);
        self.emergency_step(ctx);
        if ctx.buildings.iter().filter(|b| {
            matches!(b.kind, B::Barracks | B::ArcheryRange | B::Stable)
        }).count() >= 2 {
            Reference.landing(ctx)
        } else {
            Ok(())
        }
    }

    fn commit_army(&self, ctx: &mut Context<'_>, army: &[Unit]) -> Decision {
        let Some(home) = ctx.home else { return Ok(()) };
        let combat = CombatManager::default();
        let (now, hz) = (ctx.tick, ctx.hz());

        // A raid at home is fought by the ordinary defence manager. Do not turn
        // that emergency into a distant offensive or cancel its recall.
        let home_raid = ctx.enemies.iter().any(|e| {
            e.alive && e.military && dist(e.tile(), home) < 30.0
        });
        if home_raid {
            return Ok(());
        }

        if ctx.board.attacking {
            // Reinforce only in a substantial body. The default manager otherwise
            // dribbles one attack-sized wave after another into the same fight.
            let current = ctx.board.attack_members.len();
            let members: std::collections::BTreeSet<u32> =
                ctx.board.attack_members.iter().copied().collect();
            let reserve: Vec<Unit> = army
                .iter()
                .filter(|u| u.alive && !members.contains(&u.id))
                .cloned()
                .collect();
            let wave = combat.assembled(ctx, &reserve);
            if wave.len() >= 24 && wave.len() * 3 >= current.max(24) * 2 {
                ctx.board.attack_members.extend(wave.iter().map(|u| u.id));
            }
            let field = combat.field_army(ctx, army);
            if field.is_empty() {
                ctx.board.attacking = false;
                ctx.board.attack_members.clear();
                return Ok(());
            }
            let tiles: Vec<Tile> = field.iter().map(Unit::tile).collect();
            let middle = centroid(&tiles).unwrap_or(home);
            let close: Vec<Unit> = ctx
                .enemies
                .iter()
                .filter(|e| e.alive && e.military && dist(e.tile(), middle) < 27.0)
                .cloned()
                .collect();
            let theirs = force(close.iter());
            let ours = force(field.iter().filter(|u| dist(u.tile(), middle) < 34.0));
            // Never feed the ball into a clearly stronger meeting engagement.
            if field.len() < 5 || (theirs > 8.0 && ours < theirs * 0.80) {
                let mut mind = self.mind();
                if let Some(owner) = close.iter().find(|e| e.military).map(|e| e.owner) {
                    mind.feared
                        .insert(owner, (theirs * 1.8 + 20.0, now + 360 * hz));
                }
                mind.victim = None;
                mind.retreats += 1;
                mind.hold_until = now + 8 * hz;
                drop(mind);
                ctx.board.attacking = false;
                ctx.board.attack_members.clear();
                ctx.board.attack_target = None;
                return Reference.march(ctx, &field, middle, home, Purpose::Recall);
            }
            self.focus(ctx);
            // Pass only the established host back through the default attack:
            // recruits at home cannot be absorbed as a small intermediate wave.
            return Reference.commit_army(ctx, &field);
        }

        // No blind marathon: scouts find the enemy, then the single host leaves.
        // This also keeps a large reserve available when a raid reaches home.
        if ctx.enemy_buildings().is_empty() {
            self.mind().victim = None;
            return Ok(());
        }

        // Muster the whole available body, not the nearest handful of recruits.
        let formed = combat.assembled(ctx, army);
        let needed = ctx.config.attack_army_size as usize;
        if formed.len() < needed {
            return Ok(());
        }
        self.focus(ctx);
        let (victim, known) = {
            let mind = self.mind();
            (mind.victim, !ctx.enemy_buildings().is_empty())
        };
        if known {
            let mine = force(formed.iter());
            let mind = self.mind();
            let theirs = mind.strength(victim, now, hz).max(
                victim
                    .and_then(|v| mind.feared.get(&v))
                    .map_or(0.0, |f| f.0),
            );
            let launch_tax = 8.0 * f64::from(mind.launches.min(8));
            drop(mind);
            if mine < 24.0 + launch_tax || mine < theirs * 1.55 + 8.0 {
                return Ok(());
            }
        }
        self.mind().launches += 1;
        // Launch exactly this mustered body as the one and only host.
        ctx.board.attacking = true;
        ctx.board.attack_members = formed.iter().map(|u| u.id).collect();
        ctx.board.attack_launch_size = formed.len() as u32;
        ctx.board.attack_launch_tick = now;
        Reference.commit_army(ctx, army)
    }

    fn march(
        &self,
        ctx: &mut Context<'_>,
        army: &[Unit],
        middle: Tile,
        goal: Tile,
        purpose: Purpose,
    ) -> Decision {
        // Raid counterattacks bypass commit_army. They are precisely the small,
        // scattered fights this doctrine exists to prevent.
        if purpose == Purpose::Counter
            || (purpose == Purpose::Attack && !ctx.board.attacking)
            || (purpose == Purpose::Attack && self.mind().hold_until > ctx.tick)
        {
            return Ok(());
        }
        // A distant raid must not pull the town's guard across the map. A real
        // emergency at home still uses the ordinary recall unchanged.
        let goal = if purpose == Purpose::Recall
            && ctx.home.is_some_and(|home| dist(goal, home) > 32.0)
        {
            ctx.home.unwrap_or(goal)
        } else {
            goal
        };
        Reference.march(ctx, army, middle, goal, purpose)
    }
}

impl Doctrine {
    /// Closed ground needs an exit before another House or camp search.
    fn escape_step(&self, ctx: &mut Context<'_>) {
        let now = ctx.tick;
        let hz = ctx.hz();
        if now < self.mind().opening_next
            || ctx.buildings.iter().any(|b| b.kind == B::Bridge)
        {
            return;
        }
        self.mind().opening_next = now + 20 * hz;
        let Some(home) = ctx.home else { return };
        let (w, h) = ctx.world.map_size();
        let goals = [(w - 1 - home.0, h - 1 - home.1), (w / 2, h / 2)];
        let offsets = [(0, 0), (10, 0), (-10, 0), (0, 10), (0, -10)];
        for (dx, dy) in offsets {
            let from = (home.0 + dx, home.1 + dy);
            if ctx.world.passable(from) != Some(true) {
                continue;
            }
            for goal in goals {
                let Some((a, b)) = ctx.world.find_bridge_site(from, goal) else {
                    continue;
                };
                let mut builders: Vec<_> = ctx
                    .villagers
                    .iter()
                    .filter(|v| v.alive)
                    .map(|v| (dist(v.tile(), a), v.id))
                    .collect();
                builders.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
                let builders: Vec<EntityId> = builders
                    .into_iter()
                    .take(6)
                    .map(|(_, id)| EntityId(id))
                    .collect();
                if builders.is_empty() {
                    return;
                }
                let order = Order::BuildBridge {
                    builders,
                    from: TileCoord::new(a.0, a.1),
                    to: TileCoord::new(b.0, b.1),
                };
                if ctx.order("closed_ground_bridge", order).is_some() {
                    eprintln!("closed ground: bridge {a:?} -> {b:?}");
                }
                return;
            }
        }
    }

    /// Bad starts need clicks, not a perfect build order: advance before the
    /// base brain's saving rule freezes the town, and turn surplus gold into food.
    fn emergency_step(&self, ctx: &mut Context<'_>) {
        let now = ctx.tick;
        let hz = ctx.hz();
        let Some(economy) = ctx.economy.clone() else { return };
        if self.mind().escape {
            self.escape_step(ctx);
        }
        if economy.age == Age::Dark
            && ctx.villagers.len() >= 18
            && economy.food >= 500
            && let Some(center) = &ctx.center
            && center.researching != Some(Tech::FeudalAge)
            && !center.queued_technologies.contains(&Tech::FeudalAge)
            && now >= self.mind().opening_next
        {
            let order = Order::Research {
                building: EntityId(center.id),
                tech: Tech::FeudalAge,
            };
            if ctx.order("emergency_feudal", order).is_some() {
                self.mind().opening_next = now + 8 * hz;
            }
            return;
        }

        if economy.age == Age::Dark {
            return;
        }
        let producers = ctx
            .buildings
            .iter()
            .filter(|b| matches!(b.kind, B::Barracks | B::ArcheryRange | B::Stable))
            .count();
        let producer = producers > 0;
        let market = ctx
            .buildings
            .iter()
            .find(|b| b.kind == B::Market)
            .cloned();
        let hungry = economy.food < 350 && economy.gold >= 250;
        let wanted = if market.is_none() && hungry {
            Some(B::Market)
        } else if producers == 0 {
            Some(B::Barracks)
        } else if producers == 1 && !hungry {
            Some(B::ArcheryRange)
        } else if market.is_none() && !producer {
            Some(B::Market)
        } else {
            None
        };
        if let Some(kind) = wanted
            && economy.wood >= 175
            && now >= self.mind().opening_next
            && let Some(home) = ctx.home
        {
            let avoid: Vec<Tile> =
                self.mind().bad_sites.iter().map(|(tile, _)| *tile).collect();
            if let Some(site) = ctx.world.find_build_site(kind, home, 28, 1, &avoid)
                && let Some(builder) = ctx
                    .villagers
                    .iter()
                    .filter(|v| v.alive)
                    .min_by(|a, b| {
                        dist(a.tile(), site)
                            .total_cmp(&dist(b.tile(), site))
                            .then(a.id.cmp(&b.id))
                    })
                    .map(|v| v.id)
            {
                let order = Order::Build {
                    builders: vec![EntityId(builder)],
                    kind,
                    origin: TileCoord::new(site.0, site.1),
                };
                if let Some(sequence) = ctx.order("emergency_building", order) {
                    let mut mind = self.mind();
                    mind.sites_asked.insert(sequence, site);
                    mind.opening_next = now + 8 * hz;
                }
            }
        }

        if economy.food < 250
            && economy.gold >= 350
            && now >= self.mind().next_trade
            && let Some(market) = market.filter(|b| b.complete)
        {
            let order = Order::MarketTrade {
                building: EntityId(market.id),
                resource: TradeResource::Food,
                buy: true,
                lots: 2,
            };
            if ctx.order("emergency_food", order).is_some() {
                self.mind().next_trade = now + 12 * hz;
            }
        }
    }

    /// The opening camp is more important than a Dock, extra Houses or a second
    /// fishing boat. Send it before the Brain spends the starting wood.
    fn opening_camp(&self, ctx: &mut Context<'_>) {
        let now = ctx.tick;
        if now < self.mind().opening_next
            || ctx.buildings.iter().any(|b| b.kind == B::LumberCamp)
        {
            return;
        }
        let Some(economy) = &ctx.economy else { return };
        if economy.wood < 100 {
            return;
        }
        let Some(home) = ctx.home else { return };
        let mut wood = ctx.world.resources(ResourceKind::Wood);
        wood.sort_by(|a, b| {
            dist(a.tile(), home)
                .total_cmp(&dist(b.tile(), home))
                .then(a.id.cmp(&b.id))
        });
        let avoid: Vec<Tile> = self
            .mind()
            .bad_sites
            .iter()
            .map(|(tile, _)| *tile)
            .collect();
        // One awkward tree must not veto the woodline. Try several groves and
        // eventually the town itself; the nearest node can be across a river.
        let mut site = None;
        for node in wood.iter().take(6) {
            site = ctx
                .world
                .find_build_site(B::LumberCamp, node.tile(), 24, 1, &avoid);
            if site.is_some() {
                break;
            }
        }
        if site.is_none() {
            site = ctx
                .world
                .find_build_site(B::LumberCamp, home, 40, 1, &avoid);
        }
        let Some(site) = site else {
            self.mind().opening_next = now + 5 * ctx.hz();
            return;
        };
        let Some(builder) = ctx
            .villagers
            .iter()
            .filter(|v| v.alive)
            .min_by(|a, b| {
                dist(a.tile(), site)
                    .total_cmp(&dist(b.tile(), site))
                    .then(a.id.cmp(&b.id))
            })
            .map(|v| v.id)
        else {
            return;
        };
        let order = Order::Build {
            builders: vec![EntityId(builder)],
            kind: B::LumberCamp,
            origin: TileCoord::new(site.0, site.1),
        };
        if let Some(sequence) = ctx.order("opening_lumber_camp", order) {
            let mut mind = self.mind();
            mind.sites_asked.insert(sequence, site);
            mind.opening_next = now + 8 * ctx.hz();
        }
    }

    /// Keep one victim. While its Town Center stands, every other building is
    /// deliberately cooled: the host walks past side targets and finishes the heart.
    fn focus(&self, ctx: &mut Context<'_>) {
        let known: Vec<Building> = ctx
            .enemy_buildings()
            .iter()
            .filter(|b| b.hp > 0)
            .cloned()
            .collect();
        if known.is_empty() {
            self.mind().victim = None;
            return;
        }
        let home = ctx.home.unwrap_or_default();
        let (now, hz) = (ctx.tick, ctx.hz());
        let mut mind = self.mind();
        if mind
            .victim
            .is_none_or(|owner| !known.iter().any(|b| b.owner == owner))
        {
            mind.victim = known
                .iter()
                .map(|b| b.owner)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .min_by(|a, b| {
                    let score = |owner: u16| {
                        let town = known
                            .iter()
                            .filter(|b| b.owner == owner && b.kind == B::TownCenter)
                            .map(|b| dist(b.center(), home))
                            .fold(f64::INFINITY, f64::min);
                        let distance = if town.is_finite() {
                            town
                        } else {
                            known
                                .iter()
                                .filter(|b| b.owner == owner)
                                .map(|b| dist(b.center(), home))
                                .fold(f64::INFINITY, f64::min)
                                + 35.0
                        };
                        distance + 2.0 * mind.strength(Some(owner), now, hz)
                    };
                    score(*a).total_cmp(&score(*b)).then(a.cmp(b))
                });
        }
        let Some(victim) = mind.victim else { return };
        let own: Vec<Building> = known
            .iter()
            .filter(|b| b.owner == victim)
            .cloned()
            .collect();
        let towns = own.iter().any(|b| b.kind == B::TownCenter);
        let trainers = own.iter().any(|b| production(b.kind));
        for building in &known {
            let wanted = building.owner == victim
                && if towns {
                    building.kind == B::TownCenter
                } else if trainers {
                    production(building.kind)
                } else {
                    !building.kind.is_wall() && !building.kind.is_gate()
                };
            if !wanted {
                ctx.board.cool(
                    &format!("target:{}", building.id),
                    now,
                    3 * hz,
                );
            }
        }
    }
}

pub struct Ai {
    brain: BrainPlayer,
    doctrine: &'static Doctrine,
    next_report: u64,
}

pub fn new() -> impl Player {
    let doctrine: &'static Doctrine = Box::leak(Box::default());
    Ai {
        brain: BrainPlayer(Brain::new(Config {
            strategy: doctrine,
            name: "one_deadly_ball".to_owned(),
            attack_army_size: 36,
            army_muster_tiles: 36,
            march_group_tiles: 40,
            march_group_members: 80,
            retreat_fraction: 0.60,
            combat_group_min: 6,
            combat_engage_tiles: 14,
            late_economy_min_villagers: 9999,
            generals: 0,
            vassals: 0,
            save_for_management: false,
            base_villagers: 60,
            feudal_villagers: 21,
            castle_villagers: 45,
            castle_army_min: 8,
            imperial_villagers: 90,
            imperial_army_min: 20,
            farm_target: 50,
            town_centers: 4,
            expand_villagers: 28,
            workers_per_center: 70,
            expand_workers_per_center: 40,
            max_barracks: 4,
            max_ranges: 4,
            army_training_queue: 4,
            army_train_orders: 12,
            ..Config::default()
        })),
        doctrine,
        next_report: 300,
    }
}

impl Player for Ai {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders) {
        // Do not let routine construction consume the next essential military or
        // woodline payment between decisions.
        let buildings = world.my_buildings(None);
        let camp = buildings.iter().any(|b| b.kind() == B::LumberCamp);
        let producers = buildings
            .iter()
            .filter(|b| matches!(b.kind(), B::Barracks | B::ArcheryRange | B::Stable))
            .count();
        // Routine construction must not spend the first two producers' wood.
        // Direct orders above spend the actual stock; the Brain sees only the lock.
        let escape = self.doctrine.mind().escape;
        let bridged = buildings.iter().any(|b| b.kind() == B::Bridge);
        self.brain.0.config.wood_reserve = if escape && bridged {
            0
        } else if !camp {
            100
        } else if producers < 2 {
            175
        } else {
            100
        };
        if let Some(economy) = world.economy() {
            let delivered: u64 = economy.state.recent_deliveries.iter().sum();
            self.doctrine.mind().escape = producers < 2
                && world.seconds() > 120
                && economy.free_population() < 3
                && delivered < 100;
        }
        // A Dock costs more than the first camp and can consume the whole opening
        // before a site search has enough explored ground to place that camp.
        self.brain.0.config.fishing_ships = if producers >= 2 { 2 } else { 0 };
        self.brain.0.config.warships = if producers >= 2 { 2 } else { 0 };
        self.brain.0.config.farm_target = if world
            .civilisation()
            .is_some_and(|c| !c.building_available(B::Farm))
        {
            0
        } else {
            50
        };
        self.brain.decide(world, events, orders);
        // Fog follows the army, not an empty patch of the home view. Without
        // this, even a correct march can spend an hour seeing nothing.
        if self.brain.0.board.attacking {
            let soldiers: Vec<_> = world
                .my_units(None)
                .into_iter()
                .filter(|u| {
                    u.alive()
                        && u.is_military()
                        && u.kind() != UnitKind::Scout
                        && !rules::unit_profile(u.kind()).naval
                })
                .collect();
            if !soldiers.is_empty() {
                let n = soldiers.len() as i64;
                let x = soldiers.iter().map(|u| i64::from(u.tile().x)).sum::<i64>() / n;
                let y = soldiers.iter().map(|u| i64::from(u.tile().y)).sum::<i64>() / n;
                orders.focus_view(Some(TileCoord::new(x as i32, y as i32)));
            }
        }
        if world.seconds() >= self.next_report {
            self.next_report = world.seconds() + 300;
            let mind = self.doctrine.mind();
            let army = world
                .my_units(None)
                .iter()
                .filter(|u| u.is_military() && u.kind() != UnitKind::Scout)
                .count();
            eprintln!(
                "{}m army {} victim {:?} launches {} retreats {} foes {}",
                world.seconds() / 60,
                army,
                mind.victim,
                mind.launches,
                mind.retreats,
                mind.foes.len()
            );
        }
    }
}
