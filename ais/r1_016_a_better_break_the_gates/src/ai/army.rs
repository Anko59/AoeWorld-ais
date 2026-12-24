//! Scouting, defence and the waves.
use super::{Orders, Asked, ask};
use aoe_sdk::{
    Building, BuildingKind as B, EntityId, Formation, Order, PlayerId, TileCoord, Unit,
    UnitKind as U, World, distance_squared, 
};
use std::collections::{BTreeMap, BTreeSet};

const CELL: i32 = 14;

#[derive(Default)]
pub struct Army {
    /// Soldiers who belong to the running wave.
    wave: BTreeSet<EntityId>,
    launched: usize,
    waves: usize,
    /// The enemy under attack and the building the wave walks to.
    victim: Option<PlayerId>,
    goal: Option<EntityId>,
    /// Enemy soldiers seen: owner, place, tick.
    seen: BTreeMap<EntityId, (PlayerId, TileCoord, u64)>,
    /// Map cells and when they were last visible or assigned.
    cells: BTreeMap<(i32, i32), u64>,
    bad_targets: BTreeMap<EntityId, u64>,
    moved: BTreeMap<EntityId, u64>,
    home: Option<TileCoord>,
    threats: Vec<Unit>,
    last_cells: u64,
    progress: Option<(EntityId,u64,i64,u32)>,
}

fn priority(kind:B)->i64 {
    match kind {
        B::TownCenter=>0,
        B::Castle | B::SiegeWorkshop | B::Barracks | B::Stable | B::ArcheryRange=>1,
        B::Dock | B::Monastery | B::Market=>2,
        B::WatchTower=>3,
        _=>4
    }
}
fn ram(k:U)->bool {matches!(k,U::BatteringRam|U::CappedRam|U::SiegeRam)}

impl Army {
    pub fn refused_target(&mut self, target: EntityId, now: u64) {
        self.bad_targets.insert(target, now);
    }

    /// Note what is in sight and return the enemies that threaten my town.
    pub fn look(&mut self, world: &World) -> Vec<Unit> {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let enemies = world.visible_enemies();
        let mine = world.my_buildings(None);
        if let Some(t) = world.town_center() {
            self.home = Some(t.center());
        }
        for e in enemies.iter().filter(|e| e.is_military()) {
            self.seen.insert(e.id(), (e.owner(), e.tile(), now));
        }
        self.seen.retain(|_, s| now < s.2 + 90 * hz);
        self.bad_targets.retain(|_, t| now < *t + 20 * hz);
        self.threats = enemies
            .into_iter()
            .filter(|e| e.is_military())
            .filter(|e| {
                mine.iter()
                    .any(|b| distance_squared(b.center(), e.tile()) <= 13 * 13)
            })
            .collect();
        self.threats.clone()
    }

    pub fn run(&mut self, world: &World, asked: &mut BTreeMap<u64, Asked>, orders: &mut Orders) {
        let now = world.tick();
        let hz = u64::from(world.tick_hz().max(1));
        let Some(home) = self.home else { return };
        self.scout(world, orders);
        let units = world.my_units(None);
        let soldiers: Vec<&Unit> = units.iter().filter(|u| u.is_military() && !u.kind().is_naval()).collect();
        if soldiers.is_empty() {
            self.wave.clear();
            return;
        }
        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.wave.retain(|id| alive.contains(id));
        self.moved.retain(|id, _| alive.contains(id));

        let mut enemy_buildings = world.known_enemy_buildings();
        enemy_buildings.retain(|b|!self.bad_targets.contains_key(&b.id()) && !b.kind().is_wall() && !b.kind().is_gate());
        // When only a trace of a town is known, go to it to find its producers.
        if enemy_buildings.iter().any(|b|priority(b.kind())<3) {
            enemy_buildings.retain(|b|priority(b.kind())<3);
        }
        let enemies = world.visible_enemies();

        // A real attack on my town turns everybody round.
        let defend = !self.threats.is_empty()
            && (self.threats.len() >= 3 || self.wave.len() < 8);
        if defend {
            let at = self
                .threats
                .iter()
                .min_by_key(|e| distance_squared(e.tile(), home))
                .map(Unit::tile)
                .unwrap_or(home);
            let help: Vec<&Unit> = soldiers
                .iter()
                .copied()
                .filter(|u| {
                    !self.wave.contains(&u.id())
                        || distance_squared(u.tile(), at) < 45 * 45
                })
                .collect();
            // Too few to meet them: wait under the Town Center's arrows.
            let strong = help.len() * 2 >= self.threats.len();
            let busy=self.fight(world, &help, &enemies, &[], asked, orders);
            let mobile:Vec<_>=help.iter().copied().filter(|u|!busy.contains(&u.id())).collect();
            self.march(world, &mobile, if strong { at } else { home }, orders);
            for u in &help { self.wave.remove(&u.id()); }
            if help.len() == soldiers.len() {
                return;
            }
        }

        let free: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| !self.wave.contains(&u.id()))
            .collect();

        if enemy_buildings.is_empty() {
            self.goal = None;
            self.victim = None;
            if !defend && soldiers.len() >= 3 {
                self.sweep(world, &soldiers, &enemies, asked, orders);
            }
            return;
        }

        // Launch, reinforce or give up a wave.
        let needed = if free.iter().any(|u|ram(u.kind())) { (12 + 3 * self.waves).min(24) } else { (16 + 4 * self.waves).min(30) };
        if self.wave.is_empty() {
            self.launched = 0;
        }
        if !self.wave.is_empty() && self.wave.len() * 3 < self.launched {
            // Spent: the survivors come back to join the next one.
            self.wave.clear();
            self.goal = None;
        }
        if !defend && self.wave.is_empty() && free.len() >= needed {
            self.wave.extend(free.iter().map(|u| u.id()));
            self.launched = self.wave.len();
            self.waves += 1;
            self.goal = None;
        } else if !defend && !self.wave.is_empty() && free.len() >= 9 {
            self.wave.extend(free.iter().map(|u| u.id()));
            self.launched = self.launched.max(self.wave.len());
        }

        // Those at home wait in front of the town.
        let (width, height) = world.map_size();
        let rally = TileCoord::new(
            home.x + (width / 2 - home.x).signum() * 10,
            home.y + (height / 2 - home.y).signum() * 10,
        );
        if !defend {
            let waiting: Vec<&Unit> = soldiers
                .iter()
                .copied()
                .filter(|u| {
                    !self.wave.contains(&u.id()) && distance_squared(u.tile(), rally) > 100
                })
                .collect();
            self.march(world, &waiting, rally, orders);
        }

        let wave: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| self.wave.contains(&u.id()))
            .collect();
        if wave.is_empty() {
            return;
        }
        // The body of the wave: the unit with the median position.
        let mut xs: Vec<i32> = wave.iter().map(|u| u.tile().x).collect();
        let mut ys: Vec<i32> = wave.iter().map(|u| u.tile().y).collect();
        xs.sort_unstable();
        ys.sort_unstable();
        let body = TileCoord::new(xs[xs.len() / 2], ys[ys.len() / 2]);

        self.choose(world, &enemy_buildings, body, home);
        let goal = self
            .goal
            .and_then(|g| enemy_buildings.iter().find(|b| b.id() == g));
        let Some(goal) = goal else { return };

        let distance=(distance_squared(body,goal.center()) as f64).sqrt() as i64;
        let hp=goal.state.hp as u32;
        // An active queue or a route to nowhere must not lock the entire army.
        match self.progress {
            Some((id,t,d,h)) if id==goal.id() && distance+4>=d && hp>=h => {
                if now>t+65*hz {
                    self.bad_targets.insert(id,now);
                    self.goal=None;
                    self.progress=None;
                    return;
                }
            }
            _ => self.progress=Some((goal.id(),now,distance,hp))
        }
        let engaged = self.fight(world, &wave, &enemies, std::slice::from_ref(goal), asked, orders);
        let rest:Vec<_>=wave.iter().copied().filter(|u|!engaged.contains(&u.id())).collect();
        self.march(world,&rest,goal.center(),orders);
    }

    /// Pick the weakest base, then the building in it to walk to.
    fn choose(&mut self, world: &World, buildings: &[Building], body: TileCoord, home: TileCoord) {
        let now = world.tick();
        if let Some(g) = self.goal
            && buildings.iter().any(|b| b.id() == g)
            && !self.bad_targets.contains_key(&g)
        {
            return;
        }
        let mut bases: Vec<(PlayerId, i64)> = Vec::new();
        for b in buildings {
            if bases.iter().any(|x| x.0 == b.owner()) {
                continue;
            }
            let theirs: Vec<&Building> =
                buildings.iter().filter(|o| o.owner() == b.owner()).collect();
            let forts: i64 = theirs
                .iter()
                .map(|o| match o.kind() {
                    B::Castle => 14,
                    B::WatchTower => 3,
                    B::TownCenter => 2,
                    _ => 0,
                })
                .sum();
            let army = self.seen.values().filter(|s| s.0 == b.owner()).count() as i64;
            let near = theirs
                .iter()
                .map(|o| distance_squared(o.center(), body))
                .min()
                .unwrap_or(0);
            let distance = (near as f64).sqrt() as i64;
            // Finishing a realm that has little left is worth a walk.
            let size = theirs.len().min(20) as i64;
            let mut score = 3 * army + 2 * forts + distance / 5 + size / 2;
            if self.victim == Some(b.owner()) {
                score -= 1000;
            }
            bases.push((b.owner(), score));
        }
        let Some(&(victim, _)) = bases.iter().min_by_key(|x| x.1) else {
            self.goal = None;
            return;
        };
        self.victim = Some(victim);
        let usable = |b: &&Building| b.owner() == victim && !self.bad_targets.contains_key(&b.id());
        self.goal = buildings
            .iter()
            .filter(usable)
            .min_by_key(|b| {
                let d = (distance_squared(b.center(), body) as f64).sqrt() as i64;
                d + 18 * priority(b.kind()) + if world.land_reachable(home,b.center()){0}else{18}
            })
            .or_else(|| buildings.iter().min_by_key(|b| distance_squared(b.center(), body)))
            .map(Building::id);
        let _ = now;
    }

    /// Single targets for those in reach of the enemy. Returns who has one.
    fn fight(
        &mut self,
        world: &World,
        squad: &[&Unit],
        enemies: &[Unit],
        buildings: &[Building],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let mut load: BTreeMap<EntityId, i64> = BTreeMap::new();
        let objective=buildings.first().filter(|b|b.visible);
        let mut groups:BTreeMap<(EntityId,i32,i32,bool),Vec<EntityId>>=BTreeMap::new();
        for u in squad {
            let at=u.tile();
            let siege=ram(u.kind());
            let unit=if siege {None} else {
                enemies.iter().filter(|e| (e.is_military() || matches!(e.kind(),U::Villager | U::Scout))
                    && !self.bad_targets.contains_key(&e.id()) && !e.kind().is_naval()
                    && distance_squared(e.tile(),at)<=if e.is_military(){100}else{144})
                    .min_by_key(|e| {
                        let d=(distance_squared(e.tile(),at) as f64).sqrt() as i64;
                        let class=if e.is_military(){0}else{6};
                        class+2*d+load.get(&e.id()).copied().unwrap_or(0) - 5*i64::from(u.state.attack_target==Some(e.id()))
                    }).map(Unit::id)
            };
            let target=unit.or_else(||objective.filter(|b|distance_squared(b.center(),at)<=22*22).map(|b|b.id()));
            let Some(target)=target else {continue};
            *load.entry(target).or_default()+=1;
            engaged.insert(u.id());
            if u.state.attack_target==Some(target) {continue;}
            let key=(target,at.x.div_euclid(9),at.y.div_euclid(9),siege);
            groups.entry(key).or_default().push(u.id());
        }
        let mut groups:Vec<_>=groups.into_iter().collect();
        groups.sort_by_key(|((_,_,_,siege),ids)|std::cmp::Reverse((*siege,ids.len())));
        for ((target,_,_,_),ids) in groups.into_iter().take(24) {
            for id in &ids { self.moved.remove(id); }
            ask(orders,asked,Order::AttackSelection{units:ids.into_iter().take(60).collect(),target},Asked::Attack(target));
        }
        let _=world;
        engaged
    }

    /// Keep rams independent of the fast companies, and form up locally.
    fn march(&mut self, world:&World, squad:&[&Unit], to:TileCoord, orders:&mut Orders) {
        let now=world.tick();
        let hz=u64::from(world.tick_hz().max(1));
        let mut groups:BTreeMap<(bool,i32,i32),Vec<EntityId>>=BTreeMap::new();
        for u in squad {
            let at=u.tile();
            if distance_squared(at,to)<=4 {continue;}
            if self.moved.get(&u.id()).is_some_and(|t|now < *t+if u.idle(){3}else{24}*hz) {continue;}
            groups.entry((ram(u.kind()),at.x/12,at.y/12)).or_default().push(u.id());
        }
        for ((siege,_,_),ids) in groups.into_iter().take(10) {
            for id in &ids {self.moved.insert(*id,now);}
            for chunk in ids.chunks(36) {
                orders.send(Order::FormationMove{units:chunk.to_vec(),formation:Formation::Line,to,queued:false,attack_move:!siege});
            }
        }
    }

    fn update_cells(&mut self, world: &World) {
        let now = world.tick();
        let (width, height) = world.map_size();
        if now < self.last_cells + 20 {
            return;
        }
        self.last_cells = now;
        for cy in 0..(height + CELL - 1) / CELL {
            for cx in 0..(width + CELL - 1) / CELL {
                let center = TileCoord::new(
                    (cx * CELL + CELL / 2).min(width - 2),
                    (cy * CELL + CELL / 2).min(height - 2),
                );
                let entry = self.cells.entry((cx, cy)).or_insert(0);
                if world.visibility(center) == aoe_sdk::Visibility::Visible {
                    *entry = now.max(1);
                }
            }
        }
    }

    /// The cell not looked at for the longest, nearest first.
    fn next_cell(&mut self, world: &World, from: TileCoord) -> Option<TileCoord> {
        let now = world.tick();
        let (width, height) = world.map_size();
        let hz = u64::from(world.tick_hz().max(1));
        let center = |c: (i32, i32)| {
            TileCoord::new(
                (c.0 * CELL + CELL / 2).min(width - 2),
                (c.1 * CELL + CELL / 2).min(height - 2),
            )
        };
        let best = self
            .cells
            .iter()
            .filter(|(c, _)| world.passable(center(**c)) != Some(false))
            .min_by_key(|(c, t)| {
                let age = if **t == 0 { 0 } else { 1 + **t / (120 * hz) };
                (age, distance_squared(center(**c), from))
            })
            .map(|(c, _)| *c)?;
        self.cells.insert(best, now.max(1));
        Some(center(best))
    }

    fn scout(&mut self, world: &World, orders: &mut Orders) {
        self.update_cells(world);
        for scout in world.idle_units(Some(U::Scout)) {
            let now = world.tick();
            if now % 100 < 5 {
                if let Some(to) = self.next_cell(world, scout.tile()) {
                    orders.send(Order::Move {
                        unit: scout.id(),
                        to,
                    });
                    continue;
                }
            }
            if !scout.state.auto_scout {
                orders.send(Order::AutoScout {
                    unit: scout.id(),
                    enabled: true,
                });
            }
        }
    }

    /// No enemy building known: spread out in small packs and search everywhere.
    fn sweep(
        &mut self,
        world: &World,
        soldiers: &[&Unit],
        enemies: &[Unit],
        asked: &mut BTreeMap<u64, Asked>,
        orders: &mut Orders,
    ) {
        let engaged = self.fight(world, soldiers, enemies, &[], asked, orders);
        let idle: Vec<&Unit> = soldiers
            .iter()
            .copied()
            .filter(|u| u.idle() && !engaged.contains(&u.id()))
            .collect();
        for pack in idle.chunks(4).take(4) {
            if let Some(to) = self.next_cell(world, pack[0].tile()) {
                for u in pack {
                    self.moved.remove(&u.id());
                }
                self.march(world, pack, to, orders);
            }
        }
    }
}
