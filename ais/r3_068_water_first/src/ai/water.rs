//! Water layer: Dock and fishing, armed warships, transport landings on unreachable shores.
use aoe_sdk::{
    Age, Building as _, BuildingKind as B, EntityId, Order, ResourceKind as R, Stockpile, TileCoord,
    TileRect, UnitKind as U, World, distance_squared, rules,
    program::Orders,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Water {
    timers: BTreeMap<&'static str, u64>,
    water: bool,
    coast: Option<TileCoord>,
    fish_at: Option<TileCoord>,
    sent: u32,
    landing: Option<Landing>,
}

struct Landing {
    ship: EntityId,
    crew: Vec<EntityId>,
    beach: TileCoord,
    target: EntityId,
    stage: u8,
    since: u64,
    tries: u32,
}

fn near(a: TileCoord, b: TileCoord, r: i32) -> bool {
    distance_squared(a, b) <= i64::from(r) * i64::from(r)
}

fn due(map: &mut BTreeMap<&'static str, u64>, name: &'static str, now: u64, wait: u64) -> bool {
    let next = map.entry(name).or_insert(0);
    if now < *next { return false; }
    *next = now + wait;
    true
}

impl Water {
    pub fn decide(&mut self, world: &World, orders: &mut Orders) {
        let Some(eco) = world.economy() else { return };
        let Some(home) = world.town_center().map(|t| t.center()) else { return };
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        self.sent = 0;
        if due(&mut self.timers, "survey", now, 5 * hz) {
            self.survey(world, home);
        }
        if !self.water { return; }
        let age = eco.age();
        let stock = eco.stockpile();
        let buildings = world.my_buildings(None);
        let docks: Vec<_> = buildings.iter().filter(|b| b.kind() == B::Dock).collect();
        let done_dock = docks.iter().find(|b| b.complete()).copied();
        let open_dock = docks.iter().any(|b| !b.complete());

        // --- Dock, built when the land game can spare the timber.
        if !open_dock && done_dock.is_none() && due(&mut self.timers, "dock", now, 6 * hz) {
            let ready = age != Age::Dark || world.seconds() > 240
                || !world.my_complete_buildings(Some(B::Barracks)).is_empty();
            let c = build_cost(world, &eco, B::Dock);
            if ready && stock.wood >= c.wood {
                if let Some(tile) = self.fish_at.or(self.coast) {
                    if let Some(site) = world.find_build_site(B::Dock, tile, 10, 1, &[]) {
                        let side: Vec<TileCoord> = (-2..=2).flat_map(|dy| (-2..=2).map(move |dx| {
                            TileCoord::new(site.x + dx, site.y + dy)
                        })).filter(|t| world.passable(*t) == Some(true)).collect();
                        let v = world.my_units(Some(U::Villager)).into_iter()
                            .filter(|v| side.iter().any(|t| world.land_reachable(v.tile(), *t)))
                            .min_by_key(|v| (distance_squared(v.tile(), site), v.id()));
                        if let Some(v) = v {
                            self.ord(orders, Order::Build { builders: vec![v.id()], kind: B::Dock, origin: site });
                        }
                    }
                }
            }
        }

        // --- Fishing boats and their shoals.
        let boats: Vec<_> = world.my_units(Some(U::FishingShip));
        if let Some(d) = done_dock && d.idle() && boats.len() < 8 {
            let c = unit_cost(world, &eco, U::FishingShip);
            if stock.wood >= c.wood && stock.gold >= c.gold && stock.food >= c.food {
                self.ord(orders, Order::Train { building: d.id(), kind: U::FishingShip });
            }
        }
        for b in &boats {
            if b.idle() && due(&mut self.timers, "fish", now, 2 * hz) {
                if let Some(n) = nearest_node(world, b.tile(), R::Food, true) {
                    self.ord(orders, Order::Gather { unit: b.id(), resource: n.0 });
                }
            }
        }

        // --- Warships from Feudal: own the shore and hit coastal targets.
        let ships: Vec<_> = world.my_units(None).into_iter().filter(|u| is_warship(u.kind())).collect();
        if age != Age::Dark && done_dock.is_some() && !open_dock {
            let goal = if age == Age::Feudal { 4 } else { 10 };
            if ships.len() < goal && due(&mut self.timers, "warship", now, 2 * hz) {
                if let Some(d) = done_dock.filter(|d| d.idle()) {
                    let research: Vec<_> = eco.researched().collect();
                    let opts = match world.civilisation() {
                        Some(c) => c.training_options(B::Dock, age, &research),
                        None => rules::training_options(B::Dock, age, &research),
                    };
                    let kind = opts.into_iter().filter(|k| is_warship(*k)).max_by_key(|k| {
                        let c = unit_cost(world, &eco, *k);
                        c.wood + c.gold
                    });
                    if let Some(k) = kind {
                        let c = unit_cost(world, &eco, k);
                        if stock.wood >= c.wood && stock.gold >= c.gold && stock.food >= c.food {
                            self.ord(orders, Order::Train { building: d.id(), kind: k });
                        }
                    }
                }
            }
        }
        let enemies = world.visible_enemies();
        let e_ships: Vec<_> = enemies.iter().filter(|e| is_warship(e.kind())).copied().collect();
        let e_coast: Vec<(EntityId, TileCoord)> = world.known_enemy_buildings().into_iter()
            .filter(|b| touches_water(world, b.footprint()))
            .map(|b| (b.id(), b.center())).collect();
        for s in &ships {
            if !s.idle() { continue; }
            if let Some(e) = e_ships.iter().filter(|e| near(e.tile(), s.tile(), 30))
                .min_by_key(|e| (distance_squared(e.tile(), s.tile()), e.id()))
            {
                self.ord(orders, Order::Attack { unit: s.id(), target: e.id() });
            } else if let Some((id, _)) = e_coast.iter()
                .min_by_key(|(_, at)| (distance_squared(*at, s.tile()), *at))
                .filter(|(_, at)| near(*at, s.tile(), 90))
            {
                if due(&mut self.timers, "shipatk", now, 8 * hz) {
                    self.ord(orders, Order::Attack { unit: s.id(), target: *id });
                }
            } else if due(&mut self.timers, "sail", now, 8 * hz) {
                if let Some(t) = nearest_node(world, s.tile(), R::Food, true).map(|n| n.1) {
                    if !near(t, s.tile(), 6) {
                        self.ord(orders, Order::Move { unit: s.id(), to: t });
                    }
                }
            }
        }

        // --- Landings on shores no land army can walk to.
        self.landing_step(world, &eco, orders, home, age, done_dock, now, hz);
    }

    fn survey(&mut self, world: &World, home: TileCoord) {
        self.water = false;
        self.fish_at = None;
        self.coast = None;
        let mut towns = vec![home];
        for b in world.my_buildings(Some(B::TownCenter)) {
            if b.complete() && towns.iter().all(|t| !near(*t, b.center(), 30)) {
                towns.push(b.center());
            }
        }
        towns.truncate(5);
        let mut best: Option<(i64, TileCoord)> = None;
        for town in &towns {
            for n in world.resources_in(Some(R::Food), box_around(*town, 38)) {
                if world.known_water(n.tile) {
                    self.water = true;
                    let d = distance_squared(n.tile, *town);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, n.tile));
                    }
                }
            }
        }
        if let Some((_, t)) = best {
            self.fish_at = Some(t);
            self.coast = Some(t);
            return;
        }
        for town in towns.iter().take(2) {
            for r in (4..=36).step_by(4) {
                for k in 0..16 {
                    let a = f64::from(k) * std::f64::consts::TAU / 16.0;
                    let t = TileCoord::new(
                        town.x + (r as f64 * a.cos()).round() as i32,
                        town.y + (r as f64 * a.sin()).round() as i32,
                    );
                    if world.known_water(t) && world.passable(t) == Some(false) {
                        self.water = true;
                        self.coast = Some(t);
                        return;
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn landing_step(
        &mut self,
        world: &World,
        eco: &aoe_sdk::Economy,
        orders: &mut Orders,
        home: TileCoord,
        age: Age,
        dock: Option<&aoe_sdk::Building>,
        now: u64,
        hz: u64,
    ) {
        let Some(dock) = dock else { return; };
        if self.landing.is_none() {
            if age == Age::Dark || !due(&mut self.timers, "findland", now, 10 * hz) { return; }
            let army = world.my_units(None).into_iter()
                .filter(|u| u.is_military() && !rules::unit_profile(u.kind()).naval).count();
            if army < 12 { return; }
            let mut targets = world.known_enemy_buildings();
            targets.sort_by_key(|b| (distance_squared(b.center(), home), b.id()));
            for b in targets {
                if b.kind().is_wall() { continue; }
                let anchor = standable(world, b.center());
                if world.land_reachable(home, anchor) { continue; }
                let Some(beach) = find_beach(world, anchor, 24) else { continue; };
                self.landing = Some(Landing {
                    ship: EntityId(0), crew: Vec::new(), beach, target: b.id(),
                    stage: 0, since: now, tries: 0,
                });
                break;
            }
            return;
        }
        let mut l = self.landing.take().unwrap();
        let ships = world.my_units(Some(U::TransportShip));
        let ship = if l.ship.0 != 0 {
            world.unit(l.ship).filter(|u| u.alive() && u.kind() == U::TransportShip)
        } else { None };
        if ship.is_none() && l.ship.0 != 0 {
            l.ship = EntityId(0);
            l.stage = 0;
            l.crew.clear();
            l.since = now;
        }
        match l.stage {
            0 => {
                if let Some(s) = ships.iter().min_by_key(|s| s.id()) {
                    l.ship = s.id();
                    l.stage = 1;
                    l.since = now;
                } else if due(&mut self.timers, "transport", now, 4 * hz) && dock.idle()
                    && !dock.state.queued_units().any(|k| k == U::TransportShip)
                {
                    let c = unit_cost(world, eco, U::TransportShip);
                    let s = eco.stockpile();
                    if s.wood >= c.wood && s.gold >= c.gold && s.food >= c.food {
                        self.ord(orders, Order::Train { building: dock.id(), kind: U::TransportShip });
                    }
                }
                if now > l.since + 90 * hz {
                    l.tries += 1; l.since = now;
                    if l.tries > 4 { self.landing = None; return; }
                }
            }
            1 => {
                if let Some(s) = ship {
                    if s.state.cargo_count > 0 {
                        self.ord(orders, Order::Unload { transport: s.id(), to: l.beach });
                        l.stage = 2; l.since = now;
                    } else if s.idle() {
                        l.crew.retain(|id| world.unit(*id).is_some_and(|u| u.alive()));
                        if l.crew.len() < 5 && now > l.since + 2 * hz {
                            let mut cand: Vec<_> = world.my_units(None).into_iter()
                                .filter(|u| {
                                    u.alive() && u.is_military()
                                        && !rules::unit_profile(u.kind()).naval
                                        && !l.crew.contains(&u.id())
                                        && (near(u.tile(), s.tile(), 40))
                                })
                                .map(|u| (distance_squared(u.tile(), s.tile()), u.id()))
                                .collect();
                            cand.sort_unstable();
                            for (_, id) in cand.into_iter().take(5 - l.crew.len()) {
                                l.crew.push(id);
                            }
                            l.since = now;
                        }
                        if !l.crew.is_empty() {
                            self.ord(orders, Order::Load { units: l.crew.clone(), transport: s.id() });
                        }
                    }
                    if now > l.since + 70 * hz {
                        l.tries += 1; l.since = now;
                        if l.tries > 4 { self.landing = None; return; }
                    }
                }
            }
            2 => {
                if let Some(s) = ship {
                    if s.state.cargo_count > 0 || !s.idle() {
                        if due(&mut self.timers, "unload", now, 3 * hz) {
                            self.ord(orders, Order::Unload { transport: s.id(), to: l.beach });
                        }
                    } else {
                        l.stage = 3; l.since = now;
                    }
                }
                if now > l.since + 130 * hz { l.stage = 0; l.ship = EntityId(0); l.since = now; }
            }
            _ => {
                l.crew.retain(|id| world.unit(*id).is_some_and(|u| u.alive()));
                if l.crew.len() < 2 {
                    l.stage = 0; l.ship = EntityId(0); l.crew.clear(); l.since = now;
                    self.landing = Some(l);
                    return;
                }
                if due(&mut self.timers, "landatk", now, 3 * hz) {
                    let target = world.known_enemy_buildings().into_iter()
                        .filter(|b| b.state.hp > 0 && !b.kind().is_wall())
                        .min_by_key(|b| {
                            let isl = usize::from(world.land_reachable(home, standable(world, b.center())));
                            (isl, distance_squared(b.center(), l.beach), b.id())
                        });
                    if let Some(b) = target {
                        let to = standable(world, b.center());
                        for id in &l.crew {
                            if world.unit(*id).is_some_and(|u| u.idle() || !near(u.tile(), to, 10)) {
                                self.ord(orders, Order::QueueMove { unit: *id, to, attack_move: true });
                            }
                        }
                    }
                }
            }
        }
        let _ = l.target;
        self.landing = Some(l);
    }

    fn ord(&mut self, orders: &mut Orders, order: Order) {
        if self.sent >= 8 { return; }
        self.sent += 1;
        orders.send(order);
    }
}

fn is_warship(k: U) -> bool {
    let p = rules::unit_profile(k);
    p.naval && p.armed
}

fn unit_cost(world: &World, eco: &aoe_sdk::Economy, k: U) -> Stockpile {
    let r: Vec<_> = eco.researched().collect();
    world.civilisation().map_or_else(|| rules::unit_cost(k), |c| c.unit_cost(k, &r))
}

fn build_cost(world: &World, eco: &aoe_sdk::Economy, k: B) -> Stockpile {
    let r: Vec<_> = eco.researched().collect();
    world.civilisation().map_or_else(|| rules::building_cost(k), |c| c.building_cost(k, &r))
}

fn nearest_node(world: &World, from: TileCoord, kind: R, water_only: bool) -> Option<(u64, TileCoord)> {
    let mut nodes = world.resources_in(Some(kind), box_around(from, 45));
    nodes.retain(|n| world.known_water(n.tile) == water_only);
    nodes.sort_by_key(|n| (distance_squared(n.tile, from), n.id));
    nodes.first().map(|n| (n.id, n.tile))
}

fn box_around(tile: TileCoord, r: i32) -> TileRect {
    TileRect::new(TileCoord::new(tile.x - r, tile.y - r), TileCoord::new(tile.x + r + 1, tile.y + r + 1))
}

fn standable(world: &World, tile: TileCoord) -> TileCoord {
    let (w, h) = world.map_size();
    let tile = TileCoord::new(tile.x.clamp(2, w - 3), tile.y.clamp(2, h - 3));
    for ring in 0..10_i32 {
        for dy in -ring..=ring {
            for dx in -ring..=ring {
                if dx.abs().max(dy.abs()) != ring { continue; }
                let at = TileCoord::new(tile.x + dx, tile.y + dy);
                if world.passable(at) == Some(true) && world.land_known(at) {
                    return at;
                }
            }
        }
    }
    tile
}

fn find_beach(world: &World, anchor: TileCoord, radius: i32) -> Option<TileCoord> {
    let (w, h) = world.map_size();
    let mut best: Option<(i64, TileCoord)> = None;
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let at = TileCoord::new(anchor.x + dx, anchor.y + dy);
            if at.x < 1 || at.y < 1 || at.x >= w - 1 || at.y >= h - 1 { continue; }
            if world.passable(at) != Some(true) || !world.land_known(at) { continue; }
            let mut wet = false;
            for (ax, ay) in [(1,0),(-1,0),(0,1),(0,-1),(1,1),(1,-1),(-1,1),(-1,-1)] {
                if world.known_water(TileCoord::new(at.x + ax, at.y + ay)) { wet = true; break; }
            }
            if !wet || !world.land_reachable(at, anchor) { continue; }
            let d = distance_squared(at, anchor);
            if best.is_none_or(|(bd, _)| d < bd) { best = Some((d, at)); }
        }
    }
    best.map(|(_, t)| t)
}

fn touches_water(world: &World, rect: TileRect) -> bool {
    for x in rect.min.x - 1..=rect.max.x {
        for y in rect.min.y - 1..=rect.max.y {
            let at = TileCoord::new(x, y);
            if !rect.contains(at) && world.known_water(at) { return true; }
        }
    }
    false
}
