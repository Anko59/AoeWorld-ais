use aoe_sdk::{
    *, program::{Player, Orders},
    BuildingKind::*, UnitKind as U, ResourceKind as R,
    distance_squared as dist,
};
use std::collections::BTreeMap;

#[derive(Default)]
struct Rush {
    avoid: Vec<TileCoord>,
    sites: BTreeMap<u64, TileCoord>,
    made: usize,
    home: Option<TileCoord>,
    last_town: Option<TileCoord>,
    last_build: u64,
    march: BTreeMap<EntityId, (TileCoord, u64)>,
    errors: usize,
    // Gather order sequence -> resource node it asked for.
    gathers: BTreeMap<u64, u64>,
    // Resource node -> second until which refused gathers keep it out of play.
    held: BTreeMap<u64, u64>,
}
pub fn new() -> impl Player { Rush::default() }

impl Player for Rush {
    fn decide(&mut self, w: &World, events: &[Event], o: &mut Orders) {
        let Some(e) = w.economy() else { return };
        let now = w.seconds();
        for ev in events {
            match ev {
                Event::OrderResult { sequence, result } => {
                    let site = self.sites.remove(sequence);
                    if let Some(node) = self.gathers.remove(sequence) &&
                            *result != CommandResult::Accepted {
                        // A refused node (often an occupied farm) waits before it is asked again.
                        self.held.insert(node, now + 30);
                    }
                    if *result != CommandResult::Accepted {
                        if let Some(t) = site { self.avoid.push(t); }
                        if self.errors < 15 {
                            eprintln!("{now} {sequence} {result:?} {site:?}");
                        }
                        self.errors += 1;
                    }
                }
                Event::UnitDied { id, mine: true, .. } => { self.march.remove(id); }
                Event::UnitSpawned { kind, .. } if
                    matches!(kind, U::Militia | U::ManAtArms | U::LongSwordsman) => self.made += 1,
                _ => {}
            }
        }
        let bs = w.my_buildings(None);
        let tc = w.town_center();
        if let Some(t) = &tc { self.home = Some(t.center()); }
        let Some(home) = self.home else { return };

        let vs = w.my_units(Some(U::Villager));
        let n = vs.len();
        let army: Vec<_> =
            w.my_units(None).into_iter().filter(Unit::is_military).collect();
        self.attack(w, o, home, &army);
        if w.tick() % 3600 < 5 {
            eprintln!("t{now} {home:?} v{n} a{} err{} enemy{:?} {:?}", army.len(),
                      self.errors, self.last_town, e.stockpile());
        }
        self.production(w, o, &e, &bs, &army, n);
        self.village(w, o, &e, &bs, vs, home);
    }
}

impl Rush {
    fn production(&self, w: &World, o: &mut Orders, e: &Economy,
                  bs: &[Building], army: &[Unit], n: usize) {
        let now = w.seconds();
        let s = e.stockpile();
        let tc = bs.iter().find(|b| b.kind() == TownCenter && b.complete());
        let count = |k| bs.iter().filter(|b| b.kind() == k && b.complete()).count();
        let idle = |k| bs.iter().find(|b| b.kind() == k && b.idle());
        let mut food = s.food;
        let mut gold = s.gold;
        let age = e.age();
        let advancing =
            tc.as_ref().is_some_and(|b| b.state.researching().is_some());
        let feudal = age == Age::Dark && n >= 17 && self.made >= 5;
        let castle =
            age == Age::Feudal && n >= 26 && count(Market) > 0 &&
                    count(Blacksmith) > 0 && e.has_researched(Tech::ManAtArms);
        let save = (feudal || castle) && !advancing;
        if let Some(b) = idle(TownCenter) && save {
            let tech = if feudal { Tech::FeudalAge } else { Tech::CastleAge };
            if e.can_afford(rules::tech_cost(tech)) {
                o.send(Order::Research { building: b.id(), tech });
            }
        }
        if let Some(t) = &tc {
            for g in t.garrison() {
                if let Some(report) = g.steward {
                    let weights =
                        if now < 320 {
                            [55, 45, 0, 0]
                        } else if s.wood > 450 {
                            [85, 6, 9, 0]
                        } else { [55, 36, 9, 0] };
                    if weights != report.weights {
                        o.send(Order::StewardSettings {
                                unit: g.id,
                                weights,
                                cap: 75,
                                training: false,
                            });
                    }
                }
            }
        }
        if let Some(b) = idle(Market) && now % 3 == 0 && w.tick() % 10 < 5 {
            let building = b.id();
            if s.stone >= 100 {
                o.send(Order::MarketSell {
                        building,
                        resource: TradeResource::Stone,
                    });
            } else if gold > 400 && s.wood < 250 {
                o.send(Order::MarketBuy {
                        building,
                        resource: TradeResource::Wood,
                    });
            } else if gold > 520 && food < 300 {
                o.send(Order::MarketBuy {
                        building,
                        resource: TradeResource::Food,
                    });
            } else if s.wood > 650 && gold < 350 {
                o.send(Order::MarketSell {
                        building,
                        resource: TradeResource::Wood,
                    });
            }
        }
        if !save {
            let mut researching = false;
            if age != Age::Dark {
                for (b, t) in
                    [(Barracks, Tech::ManAtArms),
                            (Barracks, Tech::LongSwordsman),
                            (Blacksmith, Tech::ScaleMailArmor),
                            (Blacksmith, Tech::Forging),
                            (LumberCamp, Tech::DoubleBitAxe), (Mill, Tech::HorseCollar)]
                    {
                    if t == Tech::LongSwordsman && age != Age::Castle {
                        continue;
                    }
                    if !e.has_researched(t) && let Some(site) = idle(b) &&
                                !bs.iter().any(|b| b.state.researching() == Some(t)) &&
                            e.can_afford(rules::tech_cost(t)) {
                        o.send(Order::Research { building: site.id(), tech: t });
                        researching = b == Barracks;
                        food = food.saturating_sub(rules::tech_cost(t).food);
                        gold = gold.saturating_sub(rules::tech_cost(t).gold);
                        break;
                    }
                }
            }
            if let Some(b) = idle(SiegeWorkshop) && s.wood >= 160 &&
                        gold >= 75 &&
                    army.iter().filter(|a| a.kind() == U::BatteringRam).count()
                        < 5 {
                o.send(Order::Train {
                        building: b.id(),
                        kind: U::BatteringRam,
                    });
                gold -= 75;
            }
            // Reserve the first two swords before expanding past five workers.
            let minimum = if age == Age::Feudal && !e.has_researched(Tech::ManAtArms) {
                150
            } else { 50 };
            let wave_due = self.made == 2 && count(Barracks) >= 2 && s.gold >= 20;
            if !wave_due && (n < 5 || self.made >= 2) && food >= minimum && n < 60
                && let Some(b) = idle(TownCenter) {
                o.send(Order::Train { building: b.id(), kind: U::Villager });
                food -= 50;
            }
            let train =
                if e.has_researched(Tech::LongSwordsman) {
                    U::LongSwordsman
                } else if e.has_researched(Tech::ManAtArms) {
                    U::ManAtArms
                } else { U::Militia };
            let reserve =
                if age == Age::Feudal && !e.has_researched(Tech::ManAtArms) {
                    100
                } else if age == Age::Castle &&
                        !e.has_researched(Tech::LongSwordsman) {
                    200
                } else { 0 };
            // Keep the first siege engine funded even when both queues are free.
            let siege_fund = if age == Age::Castle &&
                !army.iter().any(|a| a.kind() == U::BatteringRam) { 75 } else { 0 };
            let queues = bs.iter().filter(|b| b.kind() == Barracks && b.idle());
            for b in queues.skip(researching as usize).take(5) {
                if food >= 50 + reserve && gold >= 20 + siege_fund && army.len() < 110 {
                    o.send(Order::Train { building: b.id(), kind: train });
                    food -= 50;
                    gold -= 20;
                }
            }
        }
    }

    fn village(&mut self, w: &World, o: &mut Orders, e: &Economy,
               bs: &[Building], mut vs: Vec<Unit>, home: TileCoord) {
        if vs.is_empty() { return; }
        let n = vs.len();
        let s = e.stockpile();
        let now = w.seconds();
        let age = e.age();
        self.held.retain(|_, until| *until > now);
        if self.gathers.len() > 500 { self.gathers.clear(); }
        let count = |k| bs.iter().filter(|b| b.kind() == k).count();
        let unfinished: Vec<_> =
            bs.iter().filter(|b| !b.complete()).collect();
        let jobs =
            |r| vs.iter().filter(|v| v.state.gathering == Some(r)).count();
        let wood = jobs(R::Wood);
        let miners = jobs(R::Gold);
        let farms = count(Farm);
        let wood_goal =
            if n < 4 { 1 } else if n < 9 { 2 } else { (n * 39 / 100).max(3) };
        let gold_goal =
            if self.made < 3 && s.gold >= 40 { 0 } else { (n / 10).max(1) };
        let mill = bs.iter().any(|b| b.kind() == Mill && b.complete());
        let want =
            if count(Barracks) == 0 {
                Some(Barracks)
            } else if e.free_population() <= 2 + n as u32 / 12 &&
                    !unfinished.iter().any(|b| b.kind() == House) {
                Some(House)
            } else if count(Barracks) < 2 {
                Some(Barracks)
            } else if count(Mill) == 0 {
                Some(Mill)
            } else if count(LumberCamp) == 0 {
                Some(LumberCamp)
            } else if age == Age::Castle && count(SiegeWorkshop) == 0 {
                Some(SiegeWorkshop)
            } else if age != Age::Dark && count(Market) == 0 {
                Some(Market)
            } else if age != Age::Dark && count(Blacksmith) == 0 {
                Some(Blacksmith)
            } else if mill && farms < n.saturating_sub(wood_goal + gold_goal)
                    && (farms < 5 || count(MiningCamp) > 0) {
                Some(Farm)
            } else if count(MiningCamp) == 0 {
                Some(MiningCamp)
            } else if count(Barracks) < (n / 10).min(6) {
                Some(Barracks)
            } else { None };
        if self.avoid.len() > 120 { self.avoid.clear(); }
        if let Some(k) = want && e.can_afford(rules::building_cost(k)) &&
                    unfinished.len() < 2 && now >= self.last_build {
            let near =
                match k {
                            Mill => Some(R::Food),
                            LumberCamp => Some(R::Wood),
                            MiningCamp => Some(R::Gold),
                            _ => None,
                        }.and_then(|r|
                            w.nearest_resource(r, home)).map_or(home, |r| r.tile);
            if let Some(origin) =
                    w.find_build_site(k, near, 26,
                        if k == Farm { 0 } else { 1 }, &self.avoid) {
                vs.sort_by_key(|v|
                        (matches!(v.state.task,UnitTask::Building|UnitTask::Seeding|UnitTask::Farming)
                                ||
                                v.state.moving && v.state.gathering.is_none() && !v.idle(),
                            !v.idle(),
                            k == Farm && v.state.gathering == Some(R::Wood) &&
                                wood <= wood_goal, dist(v.tile(), origin)));
                let builder = vs.remove(0);
                let seq =
                    o.send(Order::Build {
                            builders: vec![builder.id()],
                            kind: k,
                            origin,
                        });
                self.sites.insert(seq, origin);
                self.last_build = now + 1;
            }
        }
        if now % 25 == 0 && now > 0 && let Some(b) = unfinished.first() &&
                    !vs.iter().any(|v|
                                matches!(v.state.task,UnitTask::Building|UnitTask::Seeding))
                && let Some(v) = vs.pop() {
            o.send(Order::Construct {
                    builders: vec![v.id()],
                    building: b.id(),
                });
        }
        // Preserve a logging crew through farm construction and reseeding.
        let mut wood = wood;
        if wood < wood_goal && n >= 10 && s.wood < 180 && now % 6 == 0 &&
                        w.tick() % 10 < 5 &&
                    let Some(v) =
                        vs.iter().find(|v|
                                !v.idle() && v.state.carried.is_none() &&
                                    (v.state.gathering == Some(R::Gold) && miners > gold_goal ||
                                            v.state.gathering == Some(R::Food) &&
                                                v.state.task != UnitTask::Farming)) &&
                let Some(r) = w.nearest_resource(R::Wood, home) {
            o.send(Order::Gather { unit: v.id(), resource: r.id });
            wood += 1;
        }
        let mut miners = miners;
        for v in vs.iter().filter(|v| v.idle()).take(8) {
            let kind =
                if wood < wood_goal {
                    wood += 1;
                    R::Wood
                } else if miners < gold_goal {
                    miners += 1;
                    R::Gold
                } else { R::Food };
            if kind == R::Food {
                let animals = w.animals();
                let meal = animals.iter().filter(|a| {
                    let d = dist(home, a.position.tile_floor());
                    a.food_remaining > 0 && match a.kind {
                        AnimalKind::Deer => now < 490 && d < 225,
                        AnimalKind::Sheep => a.owner == w.me() && d < 121,
                        _ => false,
                    }
                }).min_by_key(|a| (a.kind != AnimalKind::Deer, dist(home, a.position.tile_floor())));
                if let Some(a) = meal {
                    o.send(Order::Hunt { units: vec![v.id()], animal: a.id });
                    continue;
                }
            }
            let node = self.free_node(w, kind, home, now)
                .filter(|r| kind != R::Food || dist(r.tile, home) < 625)
                .or_else(|| self.free_node(w, R::Wood, home, now));
            if let Some(r) = node {
                let seq = o.send(Order::Gather { unit: v.id(), resource: r.id });
                self.gathers.insert(seq, r.id);
            }
        }
    }
}

impl Rush {
    // The nearest node of `kind` that no refused gather is still holding back.
    fn free_node(&self, w: &World, kind: R, from: TileCoord, now: u64) -> Option<ResourceNode> {
        let held = |r: &ResourceNode| self.held.get(&r.id).is_some_and(|&until| now < until);
        let near = w.nearest_resource(kind, from)?;
        if !held(&near) { return Some(near); }
        w.resources(Some(kind)).into_iter().filter(|r| !held(r))
            .min_by_key(|r| (dist(r.tile, from), r.id))
    }
}

fn producer(kind: BuildingKind) -> bool {
    matches!(kind, TownCenter | Barracks | Stable | ArcheryRange | Castle |
             SiegeWorkshop | Monastery | Dock)
}

// Split the approach across the two shoulders of the town. Hold the
// woodlines without closing to the garrison's six-tile firing range.
fn post(town: TileCoord, home: TileCoord, wing: i32) -> TileCoord {
    let x = f64::from(home.x - town.x);
    let y = f64::from(home.y - town.y);
    let length = x.hypot(y).max(1.0);
    let forward = if wing == 0 { 12.0 } else { 8.0 };
    let across = f64::from(wing * 8);
    TileCoord::new(
        town.x + ((x * forward - y * across) / length).round() as i32,
        town.y + ((y * forward + x * across) / length).round() as i32,
    )
}

impl Rush {
    fn attack(&mut self, w: &World, o: &mut Orders, home: TileCoord, army: &[Unit]) {
        let now = w.seconds();
        let (width, height) = w.map_size();
        let mirror = TileCoord::new(width - home.x, height - home.y);
        let foes = w.visible_enemies();
        let bases = w.known_enemy_buildings();
        // Finish nearby production before crossing to a different realm.
        let hub = self.last_town.unwrap_or(home);
        let local = self.last_town.is_some() && bases.iter().any(|b|
            producer(b.kind()) && dist(hub, b.center()) < 900);
        let town = bases.iter().filter(|b| b.kind() == TownCenter &&
            (!local || dist(hub, b.center()) < 900))
            .min_by_key(|b| dist(hub, b.center())).map(Building::center);
        if let Some(t) = town {
            self.last_town = Some(t);
        }
        let hub = self.last_town.unwrap_or(home);
        let site = bases.iter().filter(|b| producer(b.kind()))
            .min_by_key(|b| dist(hub, b.center())).map(Building::center);
        let contact = foes.iter().filter(|u| u.kind() == U::Villager || u.is_military())
            .min_by_key(|u| (u.kind() != U::Villager, dist(u.tile(), hub))).map(Unit::tile);
        let clue = bases.iter().filter(|b| !matches!(b.kind(), Road | Bridge | PalisadeWall))
            .min_by_key(|b| (b.visible, dist(hub, b.center()))).map(Building::center);
        let goal = town.or(site).or(contact).or(clue);
        let probe = if w.diplomacy().is_some_and(|d| d.seats.len() >= 3) {
            if (width - 2*home.x).abs() < (height - 2*home.y).abs() {
                TileCoord::new(mirror.x, home.y)
            } else {
                TileCoord::new(home.x, mirror.y)
            }
        } else { mirror };
        for scout in w.my_units(Some(U::Scout)) {
            if now < 160 && bases.is_empty() && dist(scout.tile(), probe) > 225 {
                if scout.idle() && now % 3 == 0 {
                    o.send(Order::Move { unit: scout.id(), to: probe });
                }
            } else if !scout.state.auto_scout {
                o.send(Order::AutoScout { unit: scout.id(), enabled: true });
            }
        }

        let push = town.is_some_and(|t| army.iter().any(|a|
            a.kind() == U::BatteringRam && dist(a.tile(), t) < 121));
        let mut budget = 25;
        let mut groups = BTreeMap::<(i32, i32, i32, i32), Vec<EntityId>>::new();
        for a in army {
            if budget == 0 { break; }
            let p = a.tile();
            let ram = a.kind() == U::BatteringRam;
            let hold = town.is_some() && !ram && !push;
            let safe = |q| !hold || town.is_none_or(|t| dist(q,t) > 81);
            let enemy = foes.iter().filter(|f| !ram && dist(p, f.tile()) <= 100 && safe(f.tile()))
                .min_by_key(|f| {
                    let penalty = if f.kind() == U::Villager { 0 }
                        else if f.is_military() { 8 } else { 60 };
                    (dist(p, f.tile()) + penalty, f.state.hp)
                });
            let hit = enemy.map(Unit::id).or_else(|| {
                bases.iter().filter(|b| b.visible && safe(b.center()) && dist(p,b.center()) < 196
                    && (producer(b.kind()) || matches!(b.kind(), WatchTower | GuardTower | Keep)
                        || (!ram && matches!(b.kind(), LumberCamp | MiningCamp | Mill | House | Farm))))
                    .min_by_key(|b| (b.kind() != TownCenter, !producer(b.kind()), dist(p,b.center())))
                    .map(Building::id)
            });
            if let Some(target) = hit {
                if a.state.attack_target != Some(target) {
                    o.send(Order::Attack { unit: a.id(), target });
                    budget -= 1;
                }
                self.march.remove(&a.id());
                continue;
            }

            if self.made < 2 && army.len() < 2 { continue; }
            let wing = if army.len() < 5 { 0 } else { (a.id().0 % 3) as i32 - 1 };
            let to = if let Some(t) = town.filter(|_| hold) {
                let spot = post(t, home, wing);
                if w.passable(spot) == Some(false) { post(t, home, 0) } else { spot }
            } else if let Some(t) = goal.filter(|_| site.is_some() || contact.is_some() || now < 600) {
                t
            } else if now < 260 {
                mirror
            } else {
                if !a.idle() || now % 4 != 0 { continue; }
                let i = i64::from(a.id().0) * 317 + (now / 4) as i64;
                let radius = if i % 3 == 0 { width.max(height) } else { 32 };
                let delta = |m:i64| ((i * m).rem_euclid(i64::from(radius)*2)) as i32 - radius;
                TileCoord::new((hub.x + delta(79)).clamp(1, width-1),
                               (hub.y + delta(47)).clamp(1, height-1))
            };
            if hold && dist(p,to) <= 4 && safe(p) && a.state.attack_target.is_none() { continue; }
            let retry = self.march.get(&a.id()).is_none_or(|&(old, time)|
                old != to || now >= time + if a.idle() { 4 } else { 65 });
            if retry || a.state.attack_target.is_some() || (!safe(p) && !a.state.moving) {
                groups.entry((p.x/10, p.y/10, to.x, to.y)).or_default().push(a.id());
            }
        }
        // Never assemble a distant wave around the centroid of the entire army.
        for ((_,_,x,y), units) in groups.into_iter().take(budget) {
            let to = TileCoord::new(x,y);
            for &id in &units { self.march.insert(id,(to,now)); }
            if units.len() == 1 && goal.is_none() {
                o.send(Order::Move { unit: units[0], to });
            } else {
                o.send(Order::FormationMove { units, formation: Formation::Line,
                    to, queued: false, attack_move: town.is_none() || town == Some(to) });
            }
        }
    }
}
