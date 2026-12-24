//! An expedition starts by circling enemy towns for workers. Reinforcements
//! turn the same expedition into a siege while local guards cover our farms.
use super::{ Ai, Ask, Known, Turn, gap, near, toward };
use aoe_sdk::{
    BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, Visibility,
    distance_squared, rules,
};
use std::collections::{ BTreeMap, BTreeSet };

/// Units in one group order.
const CHUNK: usize = 40;

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    pub worth: f64,
}

#[derive(Default)]
pub struct War {
    front: BTreeSet<EntityId>,
    pub(super) victim: Option<u64>,
    avoided: BTreeMap<u64, u64>,
    pub(super) deadline: u64,
    screen: Option<(TileCoord, u64)>,
    flank: usize,
    raid_post: Option<(TileCoord, u64)>,
    sieging: bool,
    target: Option<EntityId>,
    launches: u32,
    retreat_until: u64,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    scout_goal: Option<(TileCoord, u64)>,
    pathfinders: BTreeMap<EntityId, (TileCoord, u64)>,
    contacts: BTreeMap<EntityId, (u64, TileCoord, u64)> ,
    anchor: Option<(EntityId, i64, u64)>,
    pub(super) profiles: BTreeMap<u16, Profile>,
    mood: &'static str,
    looking: u8,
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

/// Same ten sites as the public training table. Trade Carts and councillors
/// give the Market and Wonder a roster, even if nobody is in the queue.
pub(super) fn production(kind: B) -> bool {
    matches!(kind, B::TownCenter|B::Castle|B::Barracks|B::Stable|B::ArcheryRange|B::SiegeWorkshop|B::Monastery|B::Dock|B::Market|B::Wonder)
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
    /// The public tables are searched on every question, so the answers are kept.
    pub fn profile(&mut self, kind: UnitKind) -> Profile {
        *self.war.profiles.entry(kind as u16).or_insert_with(|| {
            let p = rules::unit_profile(kind);
            let cost = rules::unit_cost(kind);
            let price = cost.food + cost.wood + cost.gold;
            Profile {
                line: p.line,
                siege: p.siege,
                worth: if price > 0 { f64::from(price) / 70.0 } else { 1.0 },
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
        let scout = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut soldiers: Vec<Unit> = world
            .my_units(None)
            .into_iter()
            .filter(|u| u.is_military() && u.kind() != UnitKind::Scout && u.kind() != scout)
            .collect();
        let enemies = world.visible_enemies();
        self.scout(turn, home);
        self.war.contacts.retain(|_, (_, p, t)| *t > turn.now && world.visibility(*p) != Visibility::Visible);
        self.pickets(turn, &mut soldiers);
        if world.seconds()>1000 && self.due("coast",turn.now,45*turn.hz) {
            let (w, h) = world.map_size();
            let far = self.goal(home).unwrap_or(TileCoord::new(w - 1 - home.x, h - 1 - home.y));
            self.bridge(turn, home, far);
        }
        for e in &enemies {
            if e.kind() == UnitKind::Villager || e.is_military() {
                let owner = self.owner_index(e.owner());
                let ttl = if e.kind() == UnitKind::Villager { 220 } else { 55 };
                self.war.contacts.insert(e.id(), (owner, e.tile(), turn.now + ttl * turn.hz));
            }
        }

        let alive: BTreeSet<EntityId> = soldiers.iter().map(|u| u.id()).collect();
        self.war.front.retain(|id| alive.contains(id));
        self.war.sent.retain(|id, _| alive.contains(id));
        let (front, reserve): (Vec<Unit>, Vec<Unit>) =
            soldiers.iter().partition(|u| self.war.front.contains(&u.id()));

        // --- Home: whoever is near any of my towns gets fought.
        // Camps and fields far from the Town Center are home too.
        let holdings: Vec<TileCoord> = world.my_buildings(None).iter()
            .filter(|b| matches!(b.kind(), B::TownCenter|B::LumberCamp|B::MiningCamp|B::Mill|B::Farm|B::Castle))
            .map(|b| b.center()).collect();
        let mut raiders: Vec<Unit> = enemies.iter()
            .filter(|e| near(e.tile(), home, 27) || holdings.iter().any(|t| near(e.tile(), *t, 14)))
            .copied().collect();
        raiders.sort_by_key(|e| (!e.is_military(), distance_squared(e.tile(), home), e.id()));
        raiders.truncate(110);
        let armed: Vec<Unit> = raiders.iter().filter(|e| e.is_military()).copied().collect();
        let danger = self.worth(&armed);
        let guard = self.worth(&reserve);
        if !armed.is_empty() {
            self.war.screen = Some((mean(&armed[..armed.len().min(12)]), turn.now + if armed.len() >= 3 { 24 } else { 6 } * turn.hz));
        }
        let threatened = armed.len() >= 3 || self.home_hit > 0 && turn.now < self.home_hit + 16 * turn.hz;
        if threatened && danger > guard * 1.15 + 3.0 && !front.is_empty() {
            // Recall the closest ranks first. Keep rams working if a detachment suffices.
            let mut relief = front.clone();
            relief.sort_by_key(|u| (self.profile(u.kind()).siege, distance_squared(u.tile(), home), u.id()));
            let need = ((danger * 1.4 - guard).ceil() as usize).max(8);
            if relief.len() < need + 14 {
                self.war.front.clear();
            } else {
                for u in relief.iter().take(need) { self.war.front.remove(&u.id()); }
            }
            self.war.sent.clear();
            self.war.retreat_until = turn.now + 30 * turn.hz;
            self.war.mood = "relief";
            return;
        }
        if !raiders.is_empty() && !reserve.is_empty() && danger > guard * 1.1 {
            // Outmatched: stand under the Town Center's arrows and shoot only what comes there.
            let close: Vec<Unit> =
                raiders.iter().filter(|e| near(e.tile(), home, 11)).copied().collect();
            let engaged = self.fight(turn, &reserve, &close, 9);
            let free: Vec<Unit> =
                reserve.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
            let at = self.standable(world, toward(home, mean(&armed), 4));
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
            let post = self.war.screen.filter(|(_, t)| *t > turn.now).map(|(p, _)| p)
                .unwrap_or_else(|| {
                    let threat = self.goal(home).unwrap_or_else(|| {
                        let (w,h) = world.map_size();
                        TileCoord::new(w/2,h/2)
                    });
                    holdings.iter().filter(|p| near(home, **p, 24))
                        .min_by_key(|p| distance_squared(**p, threat)).copied().unwrap_or(home)
                });
            self.march(turn, &reserve, self.standable(world, post), 6, true);
        }

        // --- Launch and reinforce.
        let rams = reserve.iter().filter(|u| self.profile(u.kind()).siege).count();
        let ready = (self.war.screen.is_none_or(|(_,t)| turn.now >= t) && danger < 2.0)
            || (guard > danger * 4.0 + 17.0 && armed.len() <= 3);
        if front.is_empty() {
            let need = if self.war.launches == 0 { 11 } else if rams > 0 { 21 } else { 17 };
            if reserve.len() >= need && turn.now >= self.war.retreat_until && ready {
                self.war.launches += 1;
                let hold = (reserve.len()/4).clamp(3, 35);
                self.war.front = reserve.iter().filter(|u| self.profile(u.kind()).siege)
                    .map(Unit::id).collect();
                for u in &reserve {
                    if self.war.front.len() >= reserve.len()-hold {break;}
                    self.war.front.insert(u.id());
                }
                self.war.anchor = None;
                self.war.victim = None;
                self.war.sieging = false;
                self.war.raid_post = None;
                eprintln!("{}s sortie {} ({rams} rams)", world.seconds(), self.war.front.len());
            }
            self.look(turn, home, None, !raiders.is_empty());
            return;
        }
        let hold = (soldiers.len()/5).clamp(4, 60);
        if reserve.len() >= hold + if self.war.sieging {10} else {5} && ready {
            let mut reinforcements = reserve.clone();
            reinforcements.sort_by_key(|u| !self.profile(u.kind()).siege);
            self.war.front.extend(reinforcements.iter().take(reserve.len() - hold).map(Unit::id));
        }
        let place = self.campaign(turn, home, &front, &enemies);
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
    fn pick_victim(&mut self, from: TileCoord, home: TileCoord, turn: &Turn<'_>) {
        self.war.avoided.retain(|_,until| *until > turn.now);
        if let Some(victim) = self.war.victim {
            let viable = self.known.iter().any(|(id,k)| k.owner == victim && production(k.kind) && !self.bad_target(*id));
            let exploring = !self.war.sieging && self.known.values().any(|k| k.owner==victim && !harmless(k.kind));
            let prey = self.war.contacts.values().any(|(o,_,_)| *o == victim);
            if turn.now < self.war.deadline && (viable || prey || exploring) { return; }
            self.war.avoided.insert(victim, turn.now + 140 * turn.hz);
            self.war.victim = None;
        }
        self.war.deadline = turn.now + 230 * turn.hz;
        self.war.target = None;
        self.war.raid_post = None;
        let mut castles: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *castles.entry(k.owner).or_default() += 25.0;
        }
        self.war.victim = self
            .known
            .iter()
            .filter(|(id,k)| !harmless(k.kind) && !self.bad_target(**id)
                && !self.war.avoided.contains_key(&k.owner))
            .map(|(_, k)| {
                let fortified = castles.get(&k.owner).copied().unwrap_or(0.0);
                (
                    gap(k.center(), from) + 0.6 * gap(k.center(), home) + fortified + if production(k.kind) { 0.0 } else { 28.0 },
                    k.owner,
                )
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner);
    }

    /// The victim's next building.
    fn choose(&self, from: TileCoord) -> Option<(EntityId, Known)> {
        self.known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == self.war.victim && production(k.kind) && !self.bad_target(**id)
            })
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    B::TownCenter => -20,
                    B::Castle => 2,
                    B::Market | B::Wonder => 3,
                    B::House => 32,
                    k if production(k) => -12,
                    _ => 6,
                };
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
        self.pick_victim(mean(front), home, turn);
        let aim = self
            .war
            .target
            .and_then(|id| self.known.get(&id))
            .map(Known::center)
            .or_else(|| self.war.raid_post.map(|(post,_)|post))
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
        let armed: Vec<Unit> = close.iter().filter(|e| e.is_military()).copied().collect();
        let theirs = self.worth(&armed);
        let ours = self.worth(&group);
        let late_worth = self.worth(&late);
        if front.len() < 5 || (theirs > 6.0 && (ours + late_worth * 0.5) < 0.6 * theirs) {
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
            .filter(|u| self.profile(u.kind()).siege)
            .copied()
            .collect();
        // Reinforcements must actually arrive before we enter arrow range.
        if group.len() >= 42 || (rams.len() >= 2 && group.len() >= 17)
            || (world.seconds() > 3000 && group.len() >= 28) {
            self.war.sieging = true;
            self.war.raid_post = None;
        } else if front.len() < 18 && rams.is_empty() {
            self.war.sieging = false;
        }
        if !self.war.sieging && self.war.victim.is_some() {
            self.raid(turn, center, home, &group, &late, &close);
            return center;
        }
        let mut target = self.choose(center);
        // Keep a small escort just outside the stronghold until the rams
        // open it. A sortie or an exposed worker is still fair game.
        let cover = target.filter(|(id,k)| fort(k.kind) && !rams.is_empty()
            && group.len()<52 && near(k.center(),center,25)
            && world.building(*id).is_some_and(|b| b.visible));
        let skirmish: Vec<_> = close.iter().filter(|e| cover.is_none_or(|(_,k)|
            !near(e.tile(),k.center(),7) || e.is_military() && near(e.tile(),center,7)))
            .copied().collect();
        let engaged = self.fight(turn, &group, &skirmish, 11);
        let free: Vec<Unit> = group
            .iter()
            .filter(|u| !engaged.contains(&u.id()))
            .copied()
            .collect();

        if let Some((id, k)) = target
            && self.stuck(turn.now, turn.hz, id, gap(center, k.center()) as i64, !engaged.is_empty())
        {
            self.bad_targets.insert(id, turn.now + 360 * turn.hz);
            eprintln!("{}s stalled on {:?} at {:?}",world.seconds(),k.kind,k.center());
            target = self.choose(center);
        }
        self.war.target = target.map(|(id, _)| id);

        // The stragglers walk to the group, the group waits for them if they are many.
        let meet = self.standable(world, center);
        self.march(turn, &late, meet, 6, true);

        let quarry = self.war.contacts.values()
            .filter(|(owner,tile,_)| Some(*owner) == self.war.victim && !near(*tile,center,3))
            .min_by_key(|(_,p,_)| distance_squared(*p,center)).copied();
        if target.is_none() && let Some((_,tile,_)) = quarry {
            self.war.mood = "pursuit";
            self.march(turn, &free, self.standable(world,tile), 2, true);
            return center;
        }
        let Some((id, k)) = target else {
            if let Some((_, tile, _)) = self.war.contacts.values()
                .filter(|(_, tile, _)| !near(center, *tile, 4))
                .min_by_key(|(_, tile, _)| distance_squared(center, *tile)) {
                let to = self.standable(world, *tile);
                self.march(turn, &free, to, 3, true);
                return center;
            }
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
            if cover.is_some_and(|(fort_id,_)| id==fort_id) {
                let hits: Vec<_> = rams.iter().filter(|u| u.state.attack_target!=Some(id)
                    && self.fresh(u,k.center(),turn.now,4*turn.hz)).map(Unit::id).collect();
                self.strike(turn,hits,id,true);
                let escort: Vec<_> = free.iter().filter(|u| !self.profile(u.kind()).siege).copied().collect();
                let side = if near(k.center(),center,2) {home} else {center};
                let rim = self.standable(world,toward(k.center(),side,13));
                self.march(turn,&escort,rim,3,false);
                return center;
            }
            let mut hands = Vec::new();
            for u in &free {
                if u.state.attack_target != Some(id) && self.fresh(u, k.center(), turn.now, 5 * turn.hz)
                {
                    hands.push(u.id());
                }
            }
            // Rams never stop hitting the building.
            for u in &rams {
                if engaged.contains(&u.id()) {
                    continue;
                }
                if u.state.attack_target != Some(id) && !hands.contains(&u.id()) && u.idle() {
                    hands.push(u.id());
                }
            }
            self.strike(turn, hands, id, true);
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

    /// Walk between the exposed gathering sites. When the approaches are
    /// empty, move round the town in short arcs instead of attacking houses.
    fn raid(&mut self, turn: &mut Turn<'_>, center: TileCoord, home: TileCoord,
            group: &[Unit], late: &[Unit], enemies: &[Unit]) {
        self.war.mood = "raid";
        let w = turn.world;
        let forts: Vec<_> = self.known.values().filter(|b| fort(b.kind)
            && near(center,b.center(),42)).map(Known::center).collect();
        let safe = |p,r| !forts.iter().any(|f| near(*f,p,r));
        let exposed: Vec<_> = enemies.iter().filter(|e| safe(e.tile(),9)
            && (e.is_military() || e.kind()==UnitKind::Villager)).copied().collect();
        let (cool, hot): (Vec<_>,Vec<_>) = group.iter().partition(|u| safe(u.tile(),10));
        if !hot.is_empty() {
            let from = mean(&hot);
            if let Some(f) = forts.iter().min_by_key(|f| distance_squared(**f,from)) {
                let out = self.standable(w,toward(*f, if from == *f { home } else { from },15));
                self.march(turn,&hot,out,1,false);
            }
        }
        let engaged = self.fight(turn,&cool,&exposed,13);
        let free: Vec<_> = cool.iter().filter(|u| !engaged.contains(&u.id())).copied().collect();
        self.march(turn,late,self.standable(w,center),5,true);
        if free.is_empty() {return;}
        if !engaged.is_empty() {
            self.march(turn,&free,self.standable(w,mean(&cool)),4,false);
            return;
        }
        let victim = self.war.victim;
        let base = self.known.values().filter(|b| Some(b.owner)==victim)
            .min_by_key(|b| (b.kind != B::TownCenter,distance_squared(center,b.center())))
            .map(Known::center);
        if let Some((post,until)) = self.war.raid_post {
            if until > turn.now && safe(post,10) && !near(post,center,4) {
                self.march(turn,&free,post,2,false);
                return;
            }
            self.war.swept.insert(post,turn.now+95*turn.hz);
            self.war.flank += 1;
        }
        let mut sites: Vec<_> = self.known.values()
            .filter(|b| Some(b.owner)==victim && matches!(b.kind,B::LumberCamp|B::MiningCamp|B::Mill|B::Farm))
            .map(Known::center).filter(|p| safe(*p,11) && !near(*p,center,5)
                && !self.war.swept.iter().any(|(q,t)| *t>turn.now && near(*q,*p,5))).collect();
        sites.sort_by_key(|p| distance_squared(*p,center));
        let lead = self.war.contacts.values().filter(|(o,p,_)| Some(*o)==victim
            && safe(*p,11) && !near(*p,center,4))
            .min_by_key(|(_,p,_)| distance_squared(*p,center)).map(|(_,p,_)| *p);
        let Some(mut post) = lead.or_else(|| sites.first().copied()).or(base) else {
            self.war.victim = None;
            self.war.raid_post = None;
            self.search(turn,home,&free,center,false);
            return;
        };
        // Keep the entire route outside the nearest fort, not just the endpoint.
        if let Some(f) = forts.iter().min_by_key(|f| distance_squared(center,**f)) {
            let range = gap(center,post) as i32;
            if !safe(post,11) || (2..range.min(32)).step_by(2).any(|s| near(toward(center,post,s),*f,11)) {
                let angle = f64::from(center.y-f.y).atan2(f64::from(center.x-f.x));
                let step = if near(*f,center,19) { 0.69 } else { 0.0 };
                let a = angle + if self.war.flank % 14 < 7 { step } else { -step };
                post = TileCoord::new(f.x+(a.cos()*16.0) as i32, f.y+(a.sin()*16.0) as i32);
            }
        }
        let post = self.standable(w,post);
        if w.land_known(center) && !w.land_reachable(center,post) {
            self.bridge(turn,center,post);
        }
        self.war.raid_post = Some((post,turn.now+38*turn.hz));
        self.march(turn,&free,post,2,false);
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }

    /// Gives every soldier the best unit to shoot at, so many arrows each and no more.
    fn fight(
        &mut self,
        turn: &mut Turn<'_>,
        group: &[Unit],
        enemies: &[Unit],
        reach: i32,
    ) -> BTreeSet<EntityId> {
        let mut engaged = BTreeSet::new();
        let targets: Vec<Unit> = enemies
            .iter()
            .filter(|e| !self.bad_target(e.id()))
            .take(80)
            .copied()
            .collect();
        if targets.is_empty() {
            return engaged;
        }
        let mut volleys: BTreeMap<EntityId, Vec<EntityId>> = BTreeMap::new();
        let mut load: BTreeMap<EntityId, u32> = BTreeMap::new();
        for u in group {
            if self.profile(u.kind()).siege {
                continue;
            }
            let best = targets
                .iter()
                .filter(|e| near(e.tile(), u.tile(), reach))
                .map(|e| {
                    let mut s = gap(e.tile(), u.tile()) - 2.0 * f64::from(1.0 - e.health());
                    if e.is_military() {
                        s -= 5.0;
                    } else if e.kind() == UnitKind::Villager {
                        s -= if self.war.mood == "raid" && reach == 13 { 6.0 } else { 2.0 };
                    } else {
                        s += 4.0;
                    }
                    if u.state.attack_target == Some(e.id()) {
                        s -= 2.5;
                    }
                    let arrows = load.get(&e.id()).copied().unwrap_or(0);
                    if arrows * 4 > u32::from(e.state.hp) {
                        s += 4.0;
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
        for (target, units) in volleys.into_iter().take(20) {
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

    /// Walking back and forth at a river is movement but it is not progress.
    fn stuck(&mut self, now: u64, hz: u64, id: EntityId, distance: i64, fighting: bool) -> bool {
        if let Some((last, best, since)) = self.war.anchor
            && last == id && best <= distance + 3 && !fighting {
            if now > since + 95 * hz {
                self.war.anchor = None;
                return true;
            }
        } else {
            self.war.anchor = Some((id, distance, now));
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

    /// Look along both banks for a short crossing into a different land region.
    /// The frontier tile itself is often occupied by the army or far from a ford.
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        let w = turn.world;
        if turn.bank.wood < 25 || turn.bank.stone < 5
            || !self.due("bridge", turn.now, 16 * turn.hz) {
            return;
        }
        let max_water = (turn.bank.wood / 25).min(turn.bank.stone / 5).min(18) as i32;
        let troops = w.my_units(None);
        let Some(v) = troops.iter().find(|u| u.kind() == UnitKind::Villager) else { return };
        let bank = w.land_frontier(at, goal).unwrap_or(at);
        let (width, height) = w.map_size();
        let mut spans = Vec::new();
        for y in (bank.y - 20).max(1)..(bank.y + 21).min(height - 1) {
            for x in (bank.x - 20).max(1)..(bank.x + 21).min(width - 1) {
                let from = TileCoord::new(x, y);
                if !w.land_known(from) || self.bad_sites.iter().any(|(t, _)| *t == from) { continue; }
                for (dx, dy) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    for i in 1..=max_water + 1 {
                        let to = TileCoord::new(x + i * dx, y + i * dy);
                        if w.known_water(to) { continue; }
                        if i > 1 && w.land_known(to) && gap(to, goal) < gap(from, goal) + 1.0 {
                            let score = gap(to, goal) as i32 + i * 3;
                            spans.push((score, from, to));
                        }
                        break;
                    }
                }
            }
        }
        spans.sort();
        for (_, from, to) in spans.into_iter().take(100) {
            if w.find_bridge_site(from, to) != Some((from,to)) { continue; }
            if !w.land_reachable(v.tile(), from) || w.land_reachable(from, to)
                || troops.iter().any(|u| u.tile() == from || u.tile() == to) { continue; }
            let mut workers: Vec<_> = troops.iter().filter(|u|u.kind() == UnitKind::Villager
                && !matches!(u.state.task, aoe_sdk::UnitTask::Building|aoe_sdk::UnitTask::Seeding)
                && !self.fleeing.contains_key(&u.id()) && w.land_reachable(u.tile(), from)).collect();
            if workers.is_empty() {continue;}
            workers.sort_by_key(|u| (distance_squared(u.tile(), from) + if u.idle(){ 0 } else { 100 }, u.id()));
            let builders = workers.iter().take(4).map(|u|u.id()).collect();
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
            break;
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
                && (!self.war.front.contains(&u.id()) || blind) && !rules::unit_profile(u.kind()).siege) {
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
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord) {
        let world = turn.world;
        let kind = world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let Some(scout) = world.my_units(Some(kind)).first().copied() else {
            return;
        };
        if world.seconds() < 120 && scout.state.can_auto_scout {
            if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                let order = Order::AutoScout { unit: scout.id(), enabled: true };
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
                .map(|edge| self.standable(world, edge))
                .filter(|edge| !near(*edge, at, 3));
        }
        if let Some(to) = goal.or_else(|| self.unseen(turn, at)) {
            self.war.scout_goal = Some((to, turn.now + 60 * turn.hz));
            self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
        }
    }

    /// The view window covers 128 tiles: mostly the front, now and then home or the Scout.
    fn look(&mut self, turn: &mut Turn<'_>, home: TileCoord, front: Option<TileCoord>, hit: bool) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking = (self.war.looking + 1) % 8;
        let main = front.unwrap_or(home);
        let kind = turn.world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let scout = turn.world.my_units(Some(kind)).first().map(Unit::tile);
        let late = turn.world.seconds() > 100;
        let tile = match self.war.looking {
            0 | 5 => home,
            2 | 4 if hit => home,
            3 | 4 | 6 | 7 if front.is_none() && !hit && late => scout.unwrap_or(main),
            _ => main,
        };
        turn.orders.focus_view(Some(tile));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_matches_training_table() {
        for kind in B::ALL {
            assert_eq!(production(kind), !rules::trainable(kind).is_empty(), "{kind:?}");
        }
    }

    #[test]
    fn finish_victim_before_switching() {
        let mut ai = Ai::default();
        ai.war.victim = Some(7);
        let at = TileCoord::new(30, 30);
        for (i,(owner,kind)) in [(7,B::House),(1,B::TownCenter),(7,B::Market),(7,B::Wonder)].into_iter().enumerate() {
            let area = super::super::around(at, i as i32 + 1);
            ai.known.insert(EntityId(i as _),Known {owner,kind,area});
        }
        let market = ai.choose(at).unwrap().0;
        assert_eq!(ai.known[&market].kind,B::Market);
        ai.known.remove(&market);
        let wonder = ai.choose(at).unwrap().0;
        assert_eq!(ai.known[&wonder].kind,B::Wonder);
        ai.bad_targets.insert(wonder, 100);
        assert!(ai.choose(at).is_none());
    }
}
