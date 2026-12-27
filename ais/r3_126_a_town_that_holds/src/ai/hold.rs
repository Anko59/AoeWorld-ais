//! What makes every attack on this town cost the attacker more than us.
//! Roofs: an empty Town Center shoots nothing, a full one eleven arrows, and nobody inside can be
//! hit: Villagers go in BEFORE the blades arrive, outnumbered foot and bows after them. Towers
//! where raids came from. Funnels: where trees, water or cliffs leave a narrow way toward the
//! enemy, a wall closes all of it but three tiles: his army files through under the arrows, ours
//! still gets out, and nobody is ever walled in. Repair. And the counter-blow: a raid that broke
//! on us leaves its realm without an army, so the host goes there at once.
//! (Roof code after r3_057, r3_098 and r3_117; funnels and counter-blow are new.)
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Order, TileCoord, Unit, UnitKind, UnitTask, World,
    distance_squared,
};
use std::collections::{BTreeMap, BTreeSet};

type Busy = BTreeSet<EntityId>;

/// A raid on our land while it lasts.
#[derive(Clone, Copy)]
struct Wave {
    owner: u64,
    peak: f64,
    last: u64,
    /// Enemy soldiers dead before it began.
    killed: u32,
}

#[derive(Default)]
pub struct Hold {
    /// Soldiers on the way under a roof until then.
    pub entering: BTreeMap<EntityId, u64>,
    /// When a roof last had an armed enemy near, and when it was last told to let its people out.
    alert: BTreeMap<EntityId, u64>,
    released: BTreeMap<EntityId, u64>,
    mended: BTreeMap<EntityId, u64>,
    /// Where armed enemies met us lately.
    raids: Vec<(TileCoord, u64)>,
    wave: Option<Wave>,
    /// The realm whose army broke on us, and until when we strike back.
    debt: Option<(u64, u64)>,
    /// Wall tiles still to lay, and tiles the server refused.
    funnel: Vec<TileCoord>,
    refused: BTreeMap<TileCoord, u64>,
    lines: u32,
    sheltered: u32,
    manned: u32,
    repairs: u32,
    blows: u32,
}

impl Hold {
    pub fn describe(&self) -> String {
        format!(
            "hold: sheltered {} manned {} repairs {} funnels {} raids {} blows {} debt {:?}",
            self.sheltered,
            self.manned,
            self.repairs,
            self.lines,
            self.raids.len(),
            self.blows,
            self.debt.map(|d| d.0)
        )
    }

    pub fn refuse(&mut self, tile: TileCoord, until: u64) {
        self.refused.insert(tile, until);
        self.funnel.clear();
    }

    /// Whom we owe a blow right now.
    pub fn debtor(&self, now: u64) -> Option<u64> {
        self.debt.filter(|(_, until)| now < *until).map(|d| d.0)
    }

    pub fn paid(&mut self) {
        self.debt = None;
        self.blows += 1;
    }
}

pub fn is_tower(kind: B) -> bool {
    matches!(kind, B::WatchTower | B::GuardTower | B::Keep)
}

pub fn is_roof(kind: B) -> bool {
    is_tower(kind) || matches!(kind, B::TownCenter | B::Castle)
}

/// How far from its middle a building's arrows reach, with a tile to spare.
fn arrows(kind: B) -> i32 {
    match kind {
        B::Castle => 12,
        B::TownCenter => 9,
        B::WatchTower | B::GuardTower | B::Keep => 10,
        _ => 0,
    }
}

impl Ai {
    /// Whether enemy arrows from buildings reach this tile.
    pub fn covered(&self, at: TileCoord) -> bool {
        self.known.values().any(|k| {
            let reach = arrows(k.kind);
            reach > 0 && near(k.center(), at, reach)
        })
    }

    /// Armed enemies in sight: where, and what each is worth.
    fn blades(&mut self, world: &World) -> Vec<(TileCoord, f64)> {
        let seen: Vec<Unit> =
            world.visible_enemies().into_iter().filter(|e| dangerous(world, e)).take(200).collect();
        seen.iter().map(|e| (e.tile(), self.profile(e.kind()).worth)).collect()
    }

    /// Villagers fill the roof that is about to be attacked and come out when it is quiet.
    pub fn man_roofs(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("roofs", turn.now, turn.hz) {
            return;
        }
        let world = turn.world;
        let (now, hz) = (turn.now, turn.hz);
        let blades = self.blades(world);
        self.hold.raids.retain(|(_, at)| now < at + 600 * hz);
        let mut guards: Vec<(TileCoord, f64)> = Vec::new();
        if !blades.is_empty() {
            for u in world.my_units(None).iter().filter(|u| u.is_military()) {
                guards.push((u.tile(), self.profile(u.kind()).worth));
            }
        }
        for b in buildings.iter().filter(|b| b.complete() && is_roof(b.kind())) {
            let at = b.center();
            let tower = is_tower(b.kind());
            let reach = if tower { 12 } else { 14 };
            let close: Vec<(TileCoord, f64)> =
                blades.iter().filter(|(t, _)| near(*t, at, reach)).copied().collect();
            let danger: f64 = close.iter().map(|b| b.1).sum();
            if danger > 0.0 {
                self.hold.alert.insert(b.id(), now);
            }
            let inside = b.garrison().iter().filter(|g| g.kind == UnitKind::Villager).count();
            if close.is_empty() {
                // Whoever goes out too soon is cut down at the door.
                let quiet = self.hold.alert.get(&b.id()).is_none_or(|t| now > t + 5 * hz);
                if quiet
                    && inside > 0
                    && self.hold.released.get(&b.id()).is_none_or(|t| *t <= now)
                {
                    self.hold.released.insert(b.id(), now + 4 * hz);
                    let order = Order::BackToWork { building: b.id() };
                    self.send(turn, order, Ask::Other("back to work"));
                }
                continue;
            }
            let guard: f64 = guards.iter().filter(|(t, _)| near(*t, at, 16)).map(|g| g.1).sum();
            if guard > danger * 2.5 {
                // The guard has it in hand: everybody back to the fields.
                if inside > 0 && self.hold.released.get(&b.id()).is_none_or(|t| *t <= now) {
                    self.hold.released.insert(b.id(), now + 8 * hz);
                    let order = Order::BackToWork { building: b.id() };
                    self.send(turn, order, Ask::Other("back to work"));
                }
                continue;
            }
            if close.len() < 2 && danger < 1.6 {
                continue;
            }
            self.start.menaced = now;
            let n = close.len() as i32;
            let (x, y) = close.iter().fold((0, 0), |s, b| (s.0 + b.0.x, s.1 + b.0.y));
            let middle = TileCoord::new(x / n, y / n);
            self.start.raid_at = Some(middle);
            if self.hold.raids.iter().all(|(t, _)| !near(*t, middle, 10)) {
                self.hold.raids.push((middle, now));
            }
            if guard > danger * 1.5 {
                continue;
            }
            let coming = self.start.sheltering.values().filter(|(r, _)| *r == b.id()).count();
            let taken = b.garrison().len() + coming;
            let room = usize::from(b.garrison_capacity()).saturating_sub(taken);
            // Eleven arrows are all a Town Center has, five a tower.
            let most = if tower { 5 } else { (4 + close.len() * 2).min(15) };
            let wanted = room.min(most.saturating_sub(inside + coming));
            let mut hands: Vec<(i64, EntityId)> = villagers
                .iter()
                .filter(|v| {
                    !busy.contains(&v.id())
                        && near(v.tile(), at, if tower { 9 } else { 14 })
                        // Nobody runs through the enemy to reach the door.
                        && !close.iter().any(|(t, _)| {
                            gap(*t, at) + 1.0 < gap(v.tile(), at) && near(*t, v.tile(), 4)
                        })
                })
                .map(|v| (distance_squared(v.tile(), at), v.id()))
                .collect();
            hands.sort_unstable();
            let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.1).collect();
            if units.is_empty() {
                continue;
            }
            for id in &units {
                busy.insert(*id);
                self.start.sheltering.insert(*id, (b.id(), now + 10 * hz));
            }
            self.hold.sheltered += units.len() as u32;
            let order = Order::GarrisonSelection { units, building: b.id() };
            self.send(turn, order, Ask::Other("man the roof"));
        }
    }

    /// What the soldiers under our roofs are worth.
    pub fn hidden_guard(&mut self, world: &World) -> f64 {
        let mut kinds: Vec<UnitKind> = Vec::new();
        for kind in [B::Castle, B::TownCenter] {
            for b in world.my_complete_buildings(Some(kind)) {
                kinds.extend(b.garrison().iter().map(|g| g.kind));
            }
        }
        kinds
            .into_iter()
            .filter(|k| *k != UnitKind::Villager && *k != UnitKind::Steward)
            .map(|k| self.profile(k).worth)
            .sum()
    }

    /// Outnumbered men on foot go under the roof that is attacked, the wounded and the bows first,
    /// and come out when the enemy is weaker.
    pub fn strongpoint(
        &mut self,
        turn: &mut Turn<'_>,
        reserve: &[Unit],
        armed: &[Unit],
        guard: f64,
        danger: f64,
    ) {
        self.hold.entering.retain(|_, until| *until > turn.now);
        if !self.due("strongpoint", turn.now, 2 * turn.hz) {
            return;
        }
        for kind in [B::Castle, B::TownCenter] {
            for roof in turn.world.my_complete_buildings(Some(kind)) {
                let at = roof.center();
                let inside: Vec<EntityId> = roof
                    .garrison()
                    .iter()
                    .filter(|g| g.kind != UnitKind::Villager && g.kind != UnitKind::Steward)
                    .map(|g| g.id)
                    .collect();
                let foes = armed.iter().filter(|e| near(e.tile(), at, 18)).count();
                if danger <= 0.0 || guard > danger * 1.5 || foes == 0 {
                    for id in inside.into_iter().take(12) {
                        let order = Order::Ungarrison { building: roof.id(), unit: Some(id) };
                        self.send(turn, order, Ask::Other("sally"));
                    }
                    continue;
                }
                if foes < 3 || guard > danger * 1.15 {
                    continue;
                }
                let most: usize = if kind == B::Castle { 20 } else { 10 };
                let room =
                    usize::from(roof.garrison_capacity()).saturating_sub(roof.garrison().len());
                let wanted = room.min(most.saturating_sub(inside.len()));
                let mut hands: Vec<(bool, bool, i64, EntityId)> = Vec::new();
                for u in reserve {
                    let p = self.profile(u.kind());
                    if !p.rider
                        && !p.siege
                        && !self.hold.entering.contains_key(&u.id())
                        && near(u.tile(), at, if p.ranged { 16 } else { 9 })
                    {
                        let far = distance_squared(u.tile(), at);
                        hands.push((!p.ranged, u.health() > 0.55, far, u.id()));
                    }
                }
                hands.sort_unstable();
                let units: Vec<EntityId> = hands.into_iter().take(wanted).map(|h| h.3).collect();
                if units.is_empty() {
                    continue;
                }
                self.hold.manned += units.len() as u32;
                for id in &units {
                    self.hold.entering.insert(*id, turn.now + 9 * turn.hz);
                }
                let order = Order::GarrisonSelection { units, building: roof.id() };
                self.send(turn, order, Ask::Other("under the roof"));
            }
        }
    }

    /// Follows the raid on our land. When it has broken, its realm stands without an army for some
    /// minutes: that is the moment to go there, not the minute the plan of launches names.
    pub fn reckon_wave(&mut self, turn: &Turn<'_>, armed: &[Unit], danger: f64, guard: f64) {
        let (now, hz) = (turn.now, turn.hz);
        if danger > 4.0 && !armed.is_empty() {
            let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
            for e in armed {
                let owner = self.owner_index(e.owner());
                *sums.entry(owner).or_default() += self.profile(e.kind()).worth;
            }
            let who = sums.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)));
            if let Some((owner, _)) = who {
                let killed = self.killed[1];
                let wave =
                    self.hold.wave.get_or_insert(Wave { owner, peak: 0.0, last: now, killed });
                if danger > wave.peak {
                    wave.peak = danger;
                    wave.owner = owner;
                }
                wave.last = now;
            }
            return;
        }
        let Some(wave) = self.hold.wave.filter(|w| now > w.last + 12 * hz) else { return };
        self.hold.wave = None;
        let dead = self.killed[1].saturating_sub(wave.killed);
        if wave.peak >= 7.0 && f64::from(dead) > wave.peak * 0.45 && guard > 8.0 {
            eprintln!(
                "{}s a raid of {:.0} by {} broke, {dead} dead, guard {guard:.0}",
                turn.world.seconds(),
                wave.peak,
                wave.owner
            );
            self.hold.debt = Some((wave.owner, now + 200 * hz));
        }
    }

    /// Where the next attack comes from: the last raid near this town, else the nearest enemy.
    fn threat_at(&self, town: TileCoord) -> Option<TileCoord> {
        self.hold
            .raids
            .iter()
            .filter(|(t, _)| near(*t, town, 45) && !near(*t, town, 5))
            .max_by_key(|(_, at)| *at)
            .map(|(t, _)| *t)
            .or_else(|| {
                self.known
                    .values()
                    .filter(|k| super::trains(k.kind))
                    .map(Known::center)
                    .min_by_key(|k| (distance_squared(*k, town), *k))
            })
    }

    /// Everything that costs stone. `soldiers` come first: towers and walls never replaced an army.
    #[allow(clippy::too_many_arguments)]
    pub fn fortify(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        castle: bool,
        count: usize,
        soldiers: usize,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        self.mend(turn, villagers, buildings, busy);
        let towns: Vec<TileCoord> = buildings
            .iter()
            .filter(|b| b.kind() == B::TownCenter && b.complete())
            .map(Building::center)
            .collect();
        let threat = self.start.under_threat(turn.now, turn.hz);
        // The first hundred stone is the second Town Center's: before it stands a tower is only for
        // a town that is really bleeding.
        let spare = towns.len() >= 2 || turn.bank.stone >= 325 || self.worker_losses.len() >= 4;
        if !spare {
            return;
        }
        let towers: Vec<&Building> = buildings.iter().filter(|b| is_tower(b.kind())).collect();
        let cost = turn.building_cost(B::WatchTower);
        let manly = soldiers * 5 >= count;
        let cap = match (threat, castle && manly && count >= 60) {
            (true, true) => 3 + towns.len(),
            (true, false) => 3,
            (false, true) => 1 + towns.len().min(4),
            (false, false) => 0,
        };
        if towers.len() < cap && towers.iter().all(|b| b.complete()) && turn.has(cost) {
            let bare = |at: TileCoord, reach: i32| {
                !towers.iter().any(|t| near(t.center(), at, reach))
            };
            let raided = self.hold.raids.iter().rev().find_map(|(raid, _)| {
                buildings
                    .iter()
                    .filter(|b| {
                        matches!(b.kind(), B::LumberCamp | B::MiningCamp | B::Mill | B::TownCenter)
                            && near(b.center(), *raid, 22)
                            && towns.iter().any(|t| near(*t, b.center(), 45))
                            && bare(b.center(), 8)
                    })
                    .min_by_key(|b| (distance_squared(b.center(), *raid), b.id()))
                    .map(|b| toward(b.center(), *raid, 3))
            });
            let front = || {
                towns.iter().find_map(|t| {
                    let at = toward(*t, self.threat_at(*t)?, 11);
                    bare(at, 9).then_some(at)
                })
            };
            if let Some(at) = raided.or_else(front)
                && !self.blades(turn.world).iter().any(|(t, _)| near(*t, at, 9))
            {
                self.build(turn, B::WatchTower, at, 6, 3, villagers, busy);
            }
        }
        // The Castle has its stone first; a funnel costs a tenth of it.
        if castle && count >= 80 && manly && !threat && turn.bank.stone >= 90 {
            self.funnels(turn, home, villagers, buildings, busy);
        }
    }

    /// Closes the narrowest way toward the enemy but for three tiles.
    fn funnels(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        let (now, hz) = (turn.now, turn.hz);
        let world = turn.world;
        self.hold.refused.retain(|_, until| *until > now);
        if self.hold.funnel.is_empty() {
            if self.hold.lines >= 3 || !self.due("funnel", now, 45 * hz) {
                return;
            }
            let Some(foe) = self.threat_at(home) else { return };
            let trees: BTreeSet<TileCoord> =
                world.resources_in(None, around_far(home)).iter().map(|n| n.tile).collect();
            let shut = |t: TileCoord| {
                world.passable(t) == Some(false)
                    || trees.contains(&t)
                    || buildings.iter().any(|b| b.kind() != B::Farm && b.footprint().contains(t))
            };
            let fields = |t: TileCoord| {
                buildings.iter().any(|b| b.kind() == B::Farm && b.footprint().contains(t))
            };
            let across = if (foe.x - home.x).abs() > (foe.y - home.y).abs() { (0, 1) } else { (1, 0) };
            let mut best: Option<Vec<TileCoord>> = None;
            for far in (15..=30).step_by(1) {
                let middle = toward(home, foe, far);
                if shut(middle) {
                    continue;
                }
                // Both ways from the middle to the first thing that stops a man.
                let mut line = vec![middle];
                let mut closed = 0;
                for sign in [-1, 1] {
                    for step in 1..=14 {
                        let t = TileCoord::new(
                            middle.x + sign * step * across.0,
                            middle.y + sign * step * across.1,
                        );
                        if shut(t) {
                            closed += 1;
                            break;
                        }
                        line.push(t);
                    }
                }
                line.sort_unstable_by_key(|t| (t.x, t.y));
                if closed == 2
                    && (6..=20).contains(&line.len())
                    && !line.iter().any(|t| fields(*t) || self.hold.refused.contains_key(t))
                    && best.as_ref().is_none_or(|b| line.len() < b.len())
                {
                    best = Some(line);
                }
            }
            let Some(line) = best else { return };
            let door = line.len() / 2;
            self.hold.funnel = line
                .iter()
                .enumerate()
                .filter(|(i, _)| i.abs_diff(door) > 1)
                .map(|(_, t)| *t)
                .collect();
            self.hold.lines += 1;
            eprintln!("{}s funnel of {} at {:?}", world.seconds(), line.len(), line[door]);
        }
        if !self.due("masons", now, 6 * hz) {
            return;
        }
        // One straight run at a time: the whole line is refused if one tile is taken.
        let first = self.hold.funnel[0];
        let mut run = 1;
        while run < self.hold.funnel.len().min(10) {
            let (a, b) = (self.hold.funnel[run - 1], self.hold.funnel[run]);
            if (a.x - b.x).abs() + (a.y - b.y).abs() != 1 {
                break;
            }
            run += 1;
        }
        let last = self.hold.funnel[run - 1];
        let price = turn.building_cost(B::StoneWall).stone.max(1) * run as u32;
        if turn.bank.stone < price {
            return;
        }
        let builders = self.masons(world, villagers, first, 4, 40, busy);
        if builders.is_empty() {
            return;
        }
        turn.bank.stone -= price;
        self.hold.funnel.drain(..run);
        let order = Order::BuildWall { builders, kind: B::StoneWall, from: first, to: last };
        self.send(turn, order, Ask::Wall(first));
    }

    /// The nearest Villagers with nothing important at hand who can walk there.
    fn masons(
        &self,
        world: &World,
        villagers: &[Unit],
        at: TileCoord,
        most: usize,
        reach: i32,
        busy: &mut Busy,
    ) -> Vec<EntityId> {
        let mut hands: Vec<(i64, EntityId)> = villagers
            .iter()
            .filter(|v| {
                !busy.contains(&v.id())
                    && !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding)
                    && v.state.hunt_target.is_none()
                    && near(v.tile(), at, reach)
            })
            .map(|v| {
                let extra = match v.state.task {
                    _ if v.idle() => 0,
                    UnitTask::Farming => 300,
                    _ => 60,
                };
                (distance_squared(v.tile(), at) + extra, v.id())
            })
            .collect();
        hands.sort_unstable();
        let mut chosen = Vec::new();
        for (_, id) in hands.into_iter().take(12) {
            let Some(v) = villagers.iter().find(|v| v.id() == id) else { continue };
            let from = v.tile();
            let open = !world.land_known(from)
                || (-3..=3).any(|d| {
                    world.land_reachable(from, TileCoord::new(at.x + d, at.y))
                        || world.land_reachable(from, TileCoord::new(at.x, at.y + d))
                });
            if open {
                busy.insert(id);
                chosen.push(id);
            }
            if chosen.len() >= most {
                break;
            }
        }
        chosen
    }

    /// Damaged roofs and schools are mended, a Town Center and a Castle also while our own men
    /// still hold the ground around it.
    fn mend(
        &mut self,
        turn: &mut Turn<'_>,
        villagers: &[Unit],
        buildings: &[Building],
        busy: &mut Busy,
    ) {
        if !self.due("mend", turn.now, 4 * turn.hz) {
            return;
        }
        let now = turn.now;
        self.hold.mended.retain(|_, until| *until > now);
        let mut broken: Vec<(bool, u32, &Building)> = buildings
            .iter()
            .filter(|b| b.complete() && !matches!(b.kind(), B::Farm | B::Road | B::House | B::Bridge))
            .filter(|b| !self.hold.mended.contains_key(&b.id()))
            .filter_map(|b| {
                let part = u32::from(b.state.hp) * 100 / u32::from(b.state.max_hp.max(1));
                let roof = is_roof(b.kind());
                (part < if roof { 88 } else { 60 }).then_some((!roof, part, b))
            })
            .collect();
        if broken.is_empty() {
            return;
        }
        let blades = self.blades(turn.world);
        broken.sort_by_key(|(rank, part, b)| (*rank, *part, b.id()));
        broken.retain(|(_, _, b)| blades.iter().filter(|(t, _)| near(*t, b.center(), 7)).count() < 2);
        for (rest, _, b) in broken.into_iter().take(2) {
            let hands = if rest { 2 } else { 4 };
            let builders = self.masons(turn.world, villagers, b.center(), hands, 22, busy);
            if builders.is_empty() {
                continue;
            }
            self.hold.mended.insert(b.id(), now + 25 * turn.hz);
            self.hold.repairs += 1;
            let order = Order::Construct { builders, building: b.id() };
            self.send(turn, order, Ask::Other("mend"));
        }
    }
}

fn around_far(home: TileCoord) -> aoe_sdk::TileRect {
    super::around(home, 34)
}
