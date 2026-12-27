//! A front commands whole General offices and independent companies.
//! Reuses Crown Guard's scouts, sighting memory and target selection.
use super::{Ai, Ask, Known, Turn, dangerous, gap, near, toward, trains};
use aoe_sdk::{
    Age, BuildingKind as B, EntityId, Formation, Order, TileCoord, Unit, UnitKind, UnitTask,
    Visibility, distance_squared, rules,
};
use std::collections::{BTreeMap, BTreeSet};

/// Units in one group order.
const CHUNK: usize = 40;
const HOSTS: usize = 5;

#[derive(Clone, Copy)]
pub struct Profile {
    pub line: UnitKind,
    pub siege: bool,
    pub naval: bool,
    pub ranged: bool,
    /// Spearmen are the answer to it.
    pub rider: bool,
    pub worth: f64,
}

#[derive(Default)]
struct Host {
    // Contains commanders and independent soldiers only.
    front: BTreeSet<EntityId>,
    victim: Option<u64>,
    target: Option<EntityId>,
    heart: u64,
    anchor: Option<(EntityId, i64, u64)>,
    place: Option<TileCoord>,
    mass: usize,
    high: usize,
    mood: &'static str,
    hunt: Option<(TileCoord,u64)>,
}


#[derive(Default)]
pub struct War {
    hosts: [Host; HOSTS],
    launches: u32,
    market: Option<(TileCoord, u64)>,
    retreat_until: u64,
    /// Realms that beat or stopped a host: until when another victim is preferred.
    feared: BTreeMap<u64, u64>,
    signals: BTreeMap<EntityId,(TileCoord,Option<EntityId>,bool,u64)>,
    sent: BTreeMap<EntityId, (TileCoord, u64)>,
    swept: BTreeMap<TileCoord, u64>,
    /// The rider who looks for enemies; never part of the army.
    pub spy: Option<EntityId>,
    /// Our people has no rams at all.
    pub ramless: bool,
    scout_goal: Option<(TileCoord, u64)>,
    /// This civilisation's scout takes no AutoScout: how far he has walked round the town.
    pub no_auto: bool,
    circled: usize,
    /// Soldiers who look for the last enemies one by one, with goal and patience.
    seekers: BTreeMap<EntityId, (TileCoord, u64)>,
    /// The farthest place where an enemy unit was met while no building is known.
    trail: Option<(TileCoord, u64)>,
    /// Enemy Villagers seen lately: whose, where and when.
    prey: BTreeMap<EntityId, (u64, TileCoord, u64)>,
    /// Enemy soldiers seen lately: whose, when, worth, kind.
    foes: BTreeMap<EntityId, (u64, u64, f64, UnitKind)>,
    /// Riders stay in memory longer: spears take time to gather.
    riders: BTreeMap<EntityId, u64>,
    /// The last raid on a town: how strong, where, when. The view is not always at home.
    alarm: Option<(f64, TileCoord, u64)>,

    /// Some host has the enemy before it.
    pub engaged: bool,
    profiles: BTreeMap<u16, Profile>,
    looking: usize,
    /// Where the walk to unseen country ended, and that country: places for bridges.
    shores: Vec<(TileCoord, TileCoord)>,
}

impl War {
    pub fn rally_to_market(&mut self, at: TileCoord, until: u64) {
        self.market = Some((at, until));
    }

    pub fn describe(&self) -> String {
        let hosts: Vec<String> = self
            .hosts
            .iter()
            .filter(|h| !h.front.is_empty())
            .map(|h| {
                format!("host {} at {:?} victim {:?} {}", h.mass, h.place, h.victim, h.mood)
            })
            .collect();
        format!(
            "launches {} seekers {} | {} |",
            self.launches,

            self.seekers.len(),
            hosts.join(" | ")
        )
    }
    /// The realms our hosts march at.
    pub fn victims(&self) -> Vec<u64> {
        self.hosts.iter().filter(|h| !h.front.is_empty()).filter_map(|h| h.victim).collect()
    }

    /// A realm became a friend: nobody marches at it any more.
    pub fn forgive(&mut self, owner: u64) {
        for host in self.hosts.iter_mut().filter(|h| h.victim == Some(owner)) {
            host.victim = None;
            host.target = None;
            host.anchor = None;
        }
        self.prey.retain(|_, (who, _, _)| *who != owner);
        self.foes.retain(|_, (who, _, _, _)| *who != owner);
    }

    /// How strong the raid on our land is right now.
    pub fn alarm_now(&self, now: u64, hz: u64) -> f64 {
        self.alarm.filter(|(_, _, at)| now < at + 20 * hz).map_or(0.0, |a| a.0)
    }

    /// Where the biggest host of at least `size` men stands.
    pub fn spearhead(&self, size: usize) -> Option<TileCoord> {
        self.hosts
            .iter()
            .filter(|h| h.mass >= size && h.victim.is_some())
            .max_by_key(|h| h.mass)
            .and_then(|h| h.place)
    }
}

fn harmless(kind: B) -> bool {
    kind.is_wall() || kind.is_gate() || matches!(kind, B::Farm | B::Road | B::Bridge | B::FishTrap)
}

fn fort(kind: B) -> bool {
    matches!(kind, B::TownCenter | B::Castle | B::WatchTower | B::GuardTower | B::Keep)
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
            let rider = rules::unit_counter_bonus(UnitKind::Spearman, kind) > 5;
            // A Knight rides down more men than his price says; a ram fights nobody.
            let edge = if kind == UnitKind::General { 0.21 } else if p.siege {
                0.3
            } else if rider && price > 90 {
                1.6
            } else {
                1.0
            };
            Profile {
                line: p.line,
                siege: p.siege,
                naval: p.naval,
                // The table says 1 for every blade.
                ranged: p.range >= 3,
                rider,
                worth: if price > 0 { f64::from(price) / 70.0 * edge } else { 1.0 },
            }
        })
    }

    fn worth(&mut self, units: &[Unit]) -> f64 {
        units
            .iter()
            .map(|u| self.profile(u.kind()).worth * (0.3 + 0.7 * f64::from(u.health())))
            .sum()
    }

    /// Remembers whom the view showed: Villagers to hunt, soldiers to reckon with.
    fn watch(&mut self, turn: &Turn<'_>, soldiers: &[Unit], enemies: &[Unit]) {
        for e in enemies {
            let owner = self.owner_index(e.owner());
            if e.kind() == UnitKind::Villager {
                self.war.prey.insert(e.id(), (owner, e.tile(), turn.now));
            } else if dangerous(turn.world, e) {
                let p = self.profile(e.kind());
                if p.rider {
                    self.war.riders.insert(e.id(), turn.now);
                }
                self.war.foes.insert(e.id(), (owner, turn.now, p.worth, e.kind()));
            }
        }
        let (now, hz) = (turn.now, turn.hz);
        let dead = &self.fallen;
        self.war.foes.retain(|id, f| now < f.1 + 240 * hz && !dead.contains(id));
        self.war.riders.retain(|id, at| now < *at + 450 * hz && !dead.contains(id));
        self.war.prey.retain(|id, (_, tile, at)| {
            now < *at + 200 * hz
                && !dead.contains(id)
                && (now < *at + 2 * hz || !soldiers.iter().any(|s| near(s.tile(), *tile, 4)))
        });
        self.fallen.clear();
    }

    /// Enemy riders, bowmen and blades on foot seen in the last minutes.
    pub fn foes_seen(&mut self) -> (usize, usize, usize) {
        let kinds: Vec<UnitKind> = self.war.foes.values().map(|f| f.3).collect();
        let (mut bows, mut blades) = (0, 0);
        for kind in kinds {
            let p = self.profile(kind);
            if p.rider || p.siege {
                continue;
            } else if p.ranged {
                bows += 1;
            } else {
                blades += 1;
            }
        }
        (self.war.riders.len(), bows, blades)
    }

    /// The army of one realm, or of the strongest one, as far as it was seen lately.
    pub fn foe_strength(&self, owner: Option<u64>) -> f64 {
        let mut sums: BTreeMap<u64, f64> = BTreeMap::new();
        for (who, _, worth, _) in self.war.foes.values() {
            *sums.entry(*who).or_default() += worth;
        }
        match owner {
            Some(owner) => sums.get(&owner).copied().unwrap_or(0.0),
            None => sums.into_values().fold(0.0, f64::max),
        }
    }

    fn seek(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        soldiers: &[Unit],
        enemies: &[Unit],
    ) -> Option<TileCoord> {
        let rivals: BTreeSet<u64> = self
            .known
            .iter()
            .filter(|(id, k)| trains(k.kind) && !self.bad_target(**id))
            .map(|(_, k)| k.owner)
            .collect();
        let blind = rivals.is_empty();
        // The next victim is looked for while the last ones still fall: 800 men once stood about
        // for a quarter of an hour because nobody had ever looked at the south.
        // (The view of an AI lists no strangers; the roll call knows them.)
        let unmet = self.has_strangers();
        let ahead = !blind && unmet && rivals.len() < 3 && soldiers.len() >= 24;
        if !(blind || ahead) || turn.world.seconds() < 1200 || soldiers.len() < 12 {
            self.war.seekers.clear();
            self.war.trail = None;
            return None;
        }
        let wanted = if blind {
            (soldiers.len() / 8).clamp(2, 16)
        } else {
            (soldiers.len() / 20).clamp(1, 4)
        };
        while self.war.seekers.len() > wanted {
            self.war.seekers.pop_last();
        }
        let far = enemies
            .iter()
            .filter(|e| blind && !near(e.tile(), home, 40))
            .max_by_key(|e| (distance_squared(e.tile(), home), e.id()));
        if let Some(e) = far {
            let old = self.war.trail.filter(|(_, at)| turn.now < at + 180 * turn.hz);
            if old.is_none_or(|(t, _)| gap(e.tile(), home) > gap(t, home)) {
                self.war.trail = Some((e.tile(), turn.now));
            }
        }
        self.war.seekers.retain(|id, _| soldiers.iter().any(|u| u.id() == *id));
        let mut eyes: Vec<(bool, EntityId, TileCoord)> = Vec::new();
        for u in soldiers {
            let p = self.profile(u.kind());
            if !p.siege && !self.war.seekers.contains_key(&u.id()) {
                eyes.push((!p.rider, u.id(), u.tile()));
            }
        }
        eyes.sort();
        for (_, id, tile) in eyes {
            if self.war.seekers.len() >= wanted {
                break;
            }
            for host in &mut self.war.hosts {
                host.front.remove(&id);
            }
            self.war.seekers.insert(id, (tile, 0));
        }
        let ids: Vec<EntityId> = self.war.seekers.keys().copied().collect();
        let mut seen = Vec::new();
        for id in ids {
            let Some(u) = soldiers.iter().find(|u| u.id() == id) else { continue };
            seen.push(u.tile());
            let (goal, until) = self.war.seekers[&id];
            if (near(goal, u.tile(), 6) || turn.now > until)
                && self.due_unit(id, turn.now, 6 * turn.hz)
                && let Some(to) = self.unseen(turn, u.tile())
            {
                self.war.seekers.insert(id, (to, turn.now + 90 * turn.hz));
                self.send(turn, Order::Move { unit: id, to }, Ask::Goal(to));
            }
        }
        // Somebody stood at each of these banks by now, so the far side is explored.
        if self.war.shores.len() > if blind { 1 } else { 4 } {
            let (edge, tile) = self.war.shores[0];
            if self.timers.get("bridge").is_none_or(|t| *t <= turn.now) {
                self.war.shores.remove(0);
                self.bridge(turn, edge, tile);
            }
        }
        // Three of four glances go to the seekers when nobody is known, one while hosts fight.
        let glance = turn.world.seconds() as usize / 3;
        let theirs = if blind { glance % 4 != 3 } else { glance % 4 == 1 };
        if theirs && !seen.is_empty() { Some(seen[glance / 4 % seen.len()]) } else { None }
    }
    fn next_victim(
        &self,
        turn: &Turn<'_>,
        from: TileCoord,
        home: TileCoord,
        taken: &[u64],
    ) -> Option<u64> {
        let mut burden: BTreeMap<u64, f64> = BTreeMap::new();
        for k in self.known.values().filter(|k| k.kind == B::Castle) {
            *burden.entry(k.owner).or_default() += 22.0;
        }
        for (owner, _, worth, _) in self.war.foes.values() {
            *burden.entry(*owner).or_default() += worth * 0.35;
        }
        let mut heads: BTreeMap<u64, f64> = BTreeMap::new();
        for (_, k) in
            self.known.iter().filter(|(id, k)| trains(k.kind) && !self.bad_target(**id))
        {
            let score = gap(k.center(), from) + 0.5 * gap(k.center(), home);
            let entry = heads.entry(k.owner).or_insert(score);
            *entry = entry.min(score);
        }
        heads
            .into_iter()
            .map(|(owner, near_by)| {
                let mut score = near_by + burden.get(&owner).copied().unwrap_or(0.0).min(110.0);
                if self.war.feared.get(&owner).is_some_and(|until| *until > turn.now) {
                    score += 260.0;
                }
                if taken.contains(&owner) {
                    score += 400.0;
                }
                (score, owner)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)))
            .map(|(_, owner)| owner)
    }

    /// The realm under attack stays the same until it can train nobody and its people are gone.
    fn keep_victim(
        &self,
        turn: &Turn<'_>,
        host: &mut Host,
        others: &[u64],
        from: TileCoord,
        home: TileCoord,
    ) {
        if let Some(victim) = host.victim {
            let rest = |heart: bool| {
                self.known.iter().any(|(id, k)| {
                    k.owner == victim
                        && !harmless(k.kind)
                        && !self.bad_target(*id)
                        && (!heart || trains(k.kind))
                })
            };
            if rest(true) {
                host.heart = turn.now;
                return;
            }
            // His last Villagers are near the Houses and camps, but not for ever.
            let people = self.war.prey.values().any(|(owner, _, _)| *owner == victim);
            if (people && turn.now < host.heart + 240 * turn.hz)
                || (rest(false) && turn.now < host.heart + 120 * turn.hz)
            {
                return;
            }
            eprintln!("{}s victim {victim} can train nobody that we know", turn.world.seconds());
        }
        host.victim = self.next_victim(turn, from, home, others);
        host.heart = turn.now;
        host.anchor = None;
    }

    /// The victim's next building: what trains units long before houses. A band too weak for a
    /// Town Center burns what lies outside its arrows, and a great host without rams at least what
    /// no Castle covers.
    fn choose(
        &self,
        host: &Host,
        from: TileCoord,
        strong: bool,
        rams: bool,
    ) -> Option<(EntityId, Known)> {
        let shooters: Vec<TileCoord> = self
            .known
            .values()
            .filter(|k| if strong { !rams && k.kind == B::Castle } else { fort(k.kind) })
            .map(Known::center)
            .collect();
        let best = self
            .known
            .iter()
            .filter(|(id, k)| {
                Some(k.owner) == host.victim && !harmless(k.kind) && !self.bad_target(**id)
            })
            .filter(|(_, k)| !shooters.iter().any(|s| near(*s, k.center(), 11)))
            .min_by_key(|(id, k)| {
                let mut score = gap(k.center(), from) as i64;
                score += match k.kind {
                    // Whoever razes the last one inherits the realm as soon as fewer than five of
                    // its soldiers live (read in the engine by r3_108).
                    B::TownCenter => -40,
                    B::Castle => 20,
                    B::Dock => 25,
                    B::Barracks | B::ArcheryRange | B::Stable | B::SiegeWorkshop => -6,
                    B::Monastery | B::Market | B::Wonder => 6,
                    B::House => 90,
                    // Where his people work: the band finds them there.
                    B::LumberCamp | B::MiningCamp | B::Mill if !strong => -10,
                    _ => 60,
                };
                if host.target == Some(**id) {
                    score -= 10;
                }
                (score, **id)
            })
            .map(|(id, k)| (*id, *k));
        if best.is_none() && strong && !rams {
            return self.choose(host, from, strong, true);
        }
        best
    }
    fn reach(&self, turn: &Turn<'_>, from: TileCoord, to: TileCoord, goal: TileCoord) -> TileCoord {
        let world = turn.world;
        if world.land_known(from)
            && !world.land_reachable(from, to)
            && let Some(edge) = world.land_frontier(from, goal)
        {
            return edge;
        }
        to
    }

    /// Group orders to attack one target.
    fn strike(&mut self, turn: &mut Turn<'_>, units: Vec<EntityId>, target: EntityId, raze: bool) {
        for part in units.chunks(CHUNK) {
            let order = Order::AttackSelection { units: part.to_vec(), target };
            let ask = if raze { Ask::Raze(target) } else { Ask::Foe(target) };
            self.send(turn, order, ask);
        }
    }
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
    /// its middle and walks as slowly as its slowest: only neighbours of one pace share one.
    fn march(
        &mut self,
        turn: &mut Turn<'_>,
        units: &[Unit],
        to: TileCoord,
        slack: i32,
        fight: bool,
    ) {
        let mut parties: BTreeMap<(bool, i32, i32), Vec<EntityId>> = BTreeMap::new();
        for u in units {
            if near(u.tile(), to, slack) {
                continue;
            }
            let wait = if u.idle() { 5 } else { 45 };
            let same = self.war.sent.get(&u.id()).is_some_and(|(goal, at)| {
                near(*goal, to, 5) && turn.now < at + wait * turn.hz
            });
            if !same {
                let siege = self.profile(u.kind()).siege;
                let cell = (siege, u.tile().x.div_euclid(24), u.tile().y.div_euclid(24));
                parties.entry(cell).or_default().push(u.id());
            }
        }
        // Those without an order this time get theirs with the next decision.
        for units in parties.into_values().take(8) {
            for id in &units {
                self.war.sent.insert(*id, (to, turn.now));
            }
            for part in units.chunks(60) {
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
    fn bridge(&mut self, turn: &mut Turn<'_>, at: TileCoord, goal: TileCoord) {
        if turn.bank.wood < 25 || turn.bank.stone < 5 || !self.due("bridge", turn.now, 14 * turn.hz)
        {
            return;
        }
        let world = turn.world;
        let mut hands: Vec<Unit> = turn.view.units.iter().filter(|u| u.kind() == UnitKind::Villager).copied().collect();
        hands.retain(|v| !matches!(v.state.task, UnitTask::Building | UnitTask::Seeding));
        let span = self.bridge_site.and_then(|id| world.building(id));
        if let Some(span) = span {
            hands.sort_by_key(|v| (distance_squared(v.tile(), span.center()), v.id()));
            let builders: Vec<EntityId> = hands.iter().take(6).map(Unit::id).collect();
            if !builders.is_empty() {
                let order = Order::Construct { builders, building: span.id() };
                self.send(turn, order, Ask::Other("bridge hands"));
            }
            return;
        }
        let bank = world.land_frontier(at, goal).unwrap_or(at);
        let Some((from, to)) =
            world.find_bridge_site(bank, goal).or_else(|| world.find_bridge_site(at, goal))
        else {
            return;
        };
        if self.bad_sites.iter().any(|(b, _)| *b == from) {
            return;
        }
        hands.retain(|v| !world.land_known(v.tile()) || world.land_reachable(v.tile(), from));
        hands.sort_by_key(|v| (distance_squared(v.tile(), from), v.id()));
        let builders: Vec<EntityId> = hands.iter().take(5).map(Unit::id).collect();
        if !builders.is_empty() {
            eprintln!("{}s bridge from {from:?} to {to:?}", world.seconds());
            self.send(turn, Order::BuildBridge { builders, from, to }, Ask::Site(B::Bridge, from));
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
                // Nobody can walk there: one look from the near side, a bridge, and then the
                // rest of the map before this place comes up again.
                self.war.swept.insert(tile, turn.now + 700 * turn.hz);
                self.war.shores.push((edge, tile));
                if !near(edge, from, 3) {
                    return Some(edge);
                }
            }
        }
        None
    }

    /// The rider circles the town for sheep, then goes to where enemies are likely.
    fn scout(&mut self, turn: &mut Turn<'_>, home: TileCoord, scout: Unit) {
        let world = turn.world;
        if world.seconds() < 120 || world.seconds() < 780 && !self.war.no_auto {
            if !self.war.no_auto {
                if !scout.state.auto_scout && self.due("autoscout", turn.now, 3 * turn.hz) {
                    let order = Order::AutoScout { unit: scout.id(), enabled: true };
                    self.send(turn, order, Ask::Other("autoscout"));
                }
            } else if (scout.idle()
                || self.war.scout_goal.is_none_or(|(goal, _)| near(goal, scout.tile(), 4)))
                && self.due("circle", turn.now, 2 * turn.hz)
            {
                // A scout who cannot scout by himself goes round the town: the sheep are there.
                const RING: [(i32, i32); 8] = [
                    (16, 0),
                    (11, 11),
                    (0, 16),
                    (-11, 11),
                    (-16, 0),
                    (-11, -11),
                    (0, -16),
                    (11, -11),
                ];
                let d = RING[self.war.circled % 8];
                let wide = 1 + self.war.circled as i32 / 8;
                self.war.circled += 1;
                let to = TileCoord::new(home.x + d.0 * wide, home.y + d.1 * wide);
                let to = self.standable(world, to);
                self.war.scout_goal = Some((to, turn.now + 30 * turn.hz));
                self.send(turn, Order::Move { unit: scout.id(), to }, Ask::Goal(to));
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

    /// The view window covers 128 tiles: the hosts in turn, home often, the rider or a seeker
    /// when nothing else is on.
    fn look(
        &mut self,
        turn: &mut Turn<'_>,
        home: TileCoord,
        seeker: Option<TileCoord>,
        spy: Option<TileCoord>,
        hit: bool,
    ) {
        if !self.due("look", turn.now, 2 * turn.hz + turn.hz / 2) {
            return;
        }
        self.war.looking += 1;
        let slot = self.war.looking % 8;
        let fields: Vec<TileCoord> = self.war.hosts.iter().filter_map(|h| h.place).collect();
        let hit = hit || (self.home_hit > 0 && turn.now < self.home_hit + 12 * turn.hz);
        let tile = if slot % 4 == 0 || (hit && slot % 2 == 0) {
            home
        } else if let Some(at) = seeker {
            at
        } else if !fields.is_empty() {
            fields[(self.war.looking / 2) % fields.len()]
        } else if hit || turn.world.seconds() <= 100 {
            home
        } else {
            spy.unwrap_or(home)
        };
        turn.orders.focus_view(Some(tile));
    }
}

/// Walking back and forth at a river is movement but it is not progress: only a new best distance
/// to the same target counts, or blows on it.
fn stuck(host: &mut Host, turn: &Turn<'_>, id: EntityId, distance: i64, fighting: bool) -> bool {
    match host.anchor {
        Some((last, best, since)) if last == id && !fighting && distance + 3 >= best => {
            // Beside the building the swords need their time.
            let patience = if distance < 8 { 200 } else { 130 };
            if turn.now > since + patience * turn.hz {
                host.anchor = None;
                return true;
            }
        }
        _ => host.anchor = Some((id, distance, turn.now)),
    }
    false
}

// A General and his entire roster form one indivisible command. Report the
// troops' position, since a marching commander can be 24 tiles behind.
struct Command {
    leader: Unit,
    at: TileCoord,
    size: usize,
    engines: usize,
    power: f64,
    busy: usize,
    assigned: Option<usize>,
}
impl Command {
    fn id(&self) -> EntityId { self.leader.id() }
    fn officer(&self) -> bool { self.leader.kind() == UnitKind::General }
}

fn centre(group: &[&Command]) -> TileCoord {
    let n = group.iter().map(|u| u.size).sum::<usize>().max(1) as i64;
    let (x,y) = group.iter().fold((0i64,0i64), |(x,y), u|
        (x+i64::from(u.at.x)*u.size as i64,y+i64::from(u.at.y)*u.size as i64));
    let mean = TileCoord::new((x/n) as i32, (y/n) as i32);
    group.iter().min_by_key(|u| (distance_squared(u.at,mean),u.id())).map_or(mean, |c| c.at)
}

impl Ai {
    pub fn run_war(&mut self, turn: &mut Turn<'_>) {
        let Some(home) = self.home else {return};
        let (now,hz)=(turn.now,turn.hz);
        let rider = turn.world.civilisation().map_or(UnitKind::Scout, |c| c.starting_scout());
        let mut free = Vec::new();
        let mut soldiers = Vec::new();
        let mut rosters: BTreeMap<EntityId,Vec<Unit>> = BTreeMap::new();
        for u in &turn.view.units {
            if !u.alive() || !(u.is_military() || u.kind()==rider) || self.profile(u.kind()).naval {continue;}
            soldiers.push(*u);
            if let Some(id) = u.commanded_by() {
                rosters.entry(id).or_default().push(*u);
            } else if u.kind()!=UnitKind::General { free.push(*u); }
        }
        let enemies: Vec<_> = turn.view.foes.iter().copied()
            .filter(|e| e.alive() && !self.profile(e.kind()).naval).collect();
        self.watch(turn,&soldiers,&enemies);
        if turn.world.seconds()<60 && self.war.spy.is_none() {
            self.war.spy = free.iter().find(|u| u.kind()==rider).map(Unit::id);
        }
        let mut spy = free.iter().find(|u| Some(u.id())==self.war.spy).copied();
        if spy.is_none() && free.len()>=10 && self.known.len()<45 {
            spy = free.iter().find(|u| !self.profile(u.kind()).siege).copied();
            self.war.spy = spy.map(|u|u.id());
        }
        if let Some(s) = spy {self.scout(turn,home,s);}
        free.retain(|u| Some(u.id())!=self.war.spy && u.kind()!=UnitKind::Scout);
        let seeker = self.seek(turn,home,&free,&enemies);
        free.retain(|u| !self.war.seekers.contains_key(&u.id()));
        let mut commands = Vec::new();
        for g in soldiers.iter().filter(|u| u.kind()==UnitKind::General) {
            let men = rosters.remove(&g.id()).unwrap_or_default();
            let at = if men.is_empty() {g.tile()} else {
                let m = mean(&men);
                men.iter().min_by_key(|u| distance_squared(m,u.tile())).map_or(g.tile(), Unit::tile)
            };
            commands.push(Command {leader:*g,at,size:1+men.len(),
                engines:men.iter().filter(|u|self.profile(u.kind()).siege).count(),
                power:3.0+self.worth(&men),busy:men.iter().filter(|u|u.state.attack_target.is_some()).count(),
                assigned:None});
        }
        for u in free {
            let p = self.profile(u.kind());
            commands.push(Command {leader:u,at:u.tile(),size:1,engines:usize::from(p.siege),
                power:p.worth*(0.3+0.7*f64::from(u.health())),
                busy:usize::from(u.state.attack_target.is_some()),assigned:None});
        }
        let mut hosts = std::mem::take(&mut self.war.hosts);
        let live:BTreeSet<_> = commands.iter().map(Command::id).collect();
        self.war.sent.retain(|id,_|live.contains(id));
        for (i,h) in hosts.iter_mut().enumerate() {
            for c in commands.iter_mut().filter(|u| h.front.contains(&u.id())) { c.assigned=Some(i); }
            h.front.clear();
        }
        let depot = self.staff.depot.unwrap_or(home);
        let raids = self.raids(turn,home,&enemies);
        let danger = self.war.alarm_now(now,hz);
        self.war.engaged = commands.iter().any(|u|u.busy>0);
        // Give each threatened town enough nearby commands to win. Recall
        // armies abroad only for an invasion the home army cannot handle.
        for (power,enemy,town) in raids {
            let mut candidates:Vec<_> = commands.iter_mut().filter(|u| u.assigned!=Some(HOSTS)
                && u.size>u.engines && (!u.officer() || u.size>=5)
                && (near(u.at,enemy,33) || u.assigned.is_none() || power>12.0)).collect();
            candidates.sort_unstable_by_key(|u| {
                let d=gap(u.at,enemy) as i64;
                let waste=(u.size as i64-2*power as i64).clamp(0,80)/2;
                (d+waste+if u.assigned.is_some() && d>28 {35} else {0},u.id())
            });
            let mut defenders=Vec::new();
            let (mut committed,mut here)=(0.0,0.0);
            for c in candidates {
                if committed >= 1.5*power+4.0 {break;}
                if near(c.at,enemy,24) {here+=c.power;}
                committed+=c.power;
                c.assigned=Some(HOSTS);
                defenders.push(&*c);
            }
            if defenders.is_empty() {continue;}
            let outnumbered=here<0.7*power && !near(enemy,town,11);
            let at=if outnumbered {toward(town,enemy,4)} else {enemy};
            self.direct(turn,&defenders,at,None,true);
        }
        let total=commands.iter().map(|u|u.size).sum::<usize>();
        if turn.age>=Age::Castle && now>=self.war.retreat_until && danger < 3.0+total as f64*0.08
            && self.due("plans",now,5*hz) {
            self.deploy(turn,home,&mut hosts,&mut commands,total);
        }
        let mut victims:Vec<_> = hosts.iter().filter_map(|h|h.victim).collect();
        for (i,host) in hosts.iter_mut().enumerate() {
            let group:Vec<_>=commands.iter().filter(|u| u.assigned==Some(i)).collect();
            if group.is_empty(){ *host=Host::default(); continue; }
            host.front.extend(group.iter().map(|u|u.id()));
            host.mass=group.iter().map(|u|u.size).sum();
            host.high=host.high.max(host.mass);
            let at=centre(&group);
            host.place=Some(at);
            let nearby:Vec<_>=enemies.iter().copied().filter(|e|dangerous(turn.world,e)&&near(e.tile(),at,23)).collect();
            let here:f64=group.iter().filter(|u|near(u.at,at,30)).map(|u|u.power).sum();
            let theirs=self.worth(&nearby);
            if host.mass < (host.high/5).max(10) || theirs>here*1.65 && theirs>22.0 && !near(at,home,30) {
                if let Some(v)=host.victim {self.war.feared.insert(v,now+150*hz);}
                self.direct(turn,&group,depot,None,false);
                *host=Host::default();
                self.war.retreat_until=now+50*hz;
                continue;
            }
            self.keep_victim(turn,host,&victims,at,home);
            if let Some(v)=host.victim {victims.push(v);}
            self.advance(turn,host,&group,at,&nearby);
        }
        // While a General is being trained, leave fresh troops at their
        // rally. Returning officers refill from schools around the Castle.
        let back:Vec<_>=commands.iter().filter(|u| u.assigned.is_none() &&
            (!near(u.at,depot,if u.officer(){17}else{29}) || u.officer() && !near(u.leader.tile(),depot,37))).collect();
        if !back.is_empty(){ self.direct(turn,&back,depot,None,true); }
        self.war.hosts=hosts;
        self.look(turn,home,seeker,spy.map(|s|s.tile()),danger>0.0);
    }

    fn raids(&mut self,turn:&Turn<'_>,home:TileCoord,enemies:&[Unit])->Vec<(f64,TileCoord,TileCoord)> {
        let mut clusters:Vec<(TileCoord,Vec<Unit>)>=Vec::new();
        for e in enemies.iter().filter(|e| dangerous(turn.world,e)) {
            let at=e.tile();
            let town=self.towns.iter().copied().min_by_key(|t|distance_squared(*t,at)).unwrap_or(home);
            if !near(at,town,27) {continue;}
            if let Some((_,men))=clusters.iter_mut().find(|(_,men)|near(men[0].tile(),at,24)){
                men.push(*e);
            } else {clusters.push((town,vec![*e]));}
        }
        let mut raids:Vec<_>=clusters.into_iter().map(|(town,mut men)|{
            men.sort_unstable_by_key(|e|distance_squared(e.tile(),town));
            (self.worth(&men),mean(&men[..men.len().min(20)]),town)
        }).collect();
        raids.sort_by(|a,b| b.0.total_cmp(&a.0));
        raids.truncate(4);
        if let Some(&(power,at,_))=raids.first(){
            self.war.alarm=Some((power,at,turn.now));
        } else if let Some((p,at,t))=self.war.alarm.filter(|a|turn.now<a.2+8*turn.hz) {
            let _=t;
            raids.push((p,at,at));
        }
        raids
    }

    fn deploy(&mut self,turn:&Turn<'_>,home:TileCoord,hosts:&mut [Host;HOSTS],all:&mut [Command],total:usize) {
        let mass:[usize;HOSTS] = std::array::from_fn(|i|
            all.iter().filter(|u|u.assigned==Some(i)).map(|u|u.size).sum());
        let deployed:usize=mass.iter().sum();
        let mut pool:Vec<_>=all.iter_mut().filter(|u|u.assigned.is_none() && (!u.officer() || u.size>=38)).collect();
        let reserve=(total/4).clamp(12,115);
        let size:usize=pool.iter().map(|u|u.size).sum();
        let first=deployed==0;
        // Leave an independent home guard when the first General departs.
        // On late starts neighbouring Imperial soldiers can already be at
        // our gate, even though we are just reaching our first fifty.
        let late = turn.world.seconds() >= 48*60;
        let need=if first { if late {78} else {50} } else { 27 };
        let spare=size.saturating_sub(reserve);
        if size<need || !first && spare<need || self.staff.expecting && total<95 {return;}
        let taken:Vec<_>=hosts.iter().filter_map(|h|h.victim).collect();
        let victim=self.next_victim(turn,home,home,&taken);
        let independent=victim.is_some_and(|v|!taken.contains(&v));
        let threat=self.foe_strength(victim);
        let can_split=independent && spare as f64>115.0+threat*0.7 && mass.iter().all(|n|*n==0||*n>=105);
        let vacant=mass.iter().position(|m|*m==0);
        let weak=(0..HOSTS).filter(|i|mass[*i]>0).min_by_key(|i|mass[*i]);
        let Some(i) = vacant.filter(|_|first||can_split).or(weak) else {return;};
        let engines:usize=pool.iter().map(|u|u.engines).sum();
        if first && late && size < 150 && (turn.age == Age::Castle
            || self.war.alarm.is_some_and(|(_,_,t)| turn.now < t+55*turn.hz)) {
            return;
        }
        if first && ((engines==0 && !self.war.ramless && size<92) ||
            ((size as f64)<1.18*threat && size<230)) {return;}
        let front=hosts[i].place.unwrap_or(home);
        pool.sort_by_key(|u|(!u.officer(),u.engines==0,std::cmp::Reverse(u.size),
                             distance_squared(u.at,front),u.id()));
        if first && pool.first().is_some_and(|u| u.officer() && u.size+reserve/2>size) && total<120 {
            return;
        }
        let mut sent=0;
        let mut generals=0;
        for u in pool {
            if sent>=spare && sent>=need {break;}
            if sent>0 && sent+u.size>size.saturating_sub(reserve/2) && u.officer() {continue;}
            u.assigned=Some(i);
            sent+=u.size;
            generals+=usize::from(u.officer());
        }
        if mass[i]==0 {
            self.war.launches+=1;
            hosts[i]=Host{victim,heart:turn.now,..Host::default()};
        }
        eprintln!("{}s front {} +{} ({} generals) at {:?}",turn.world.seconds(),i,sent,generals,hosts[i].victim);
    }

    fn advance(&mut self,turn:&mut Turn<'_>,h:&mut Host,group:&[&Command],at:TileCoord,enemies:&[Unit]){
        if enemies.len()>=4 {
            h.mood="battle";
            self.direct(turn,group,mean(enemies),None,true);
            return;
        }
        let engines=group.iter().any(|c|c.engines>0);
        if let Some((id,k))=self.choose(h,at,true,engines||h.mass>105) {
            h.target=Some(id);
            let goal=k.center();
            let distance=gap(at,goal) as i64;
            let busy=group.iter().map(|c|c.busy).sum::<usize>()>h.mass/5;
            if stuck(h,turn,id,distance,busy){
                self.bad_targets.insert(id,turn.now+240*turn.hz);
                self.bridge(turn,at,goal);
                if let Some(v)=h.victim.take(){self.war.feared.insert(v,turn.now+180*turn.hz);}
                return;
            }
            let shown=turn.world.building(id).is_some_and(|b|b.visible);
            if shown && distance<=15 {
                h.mood="siege";
                self.direct(turn,group,goal,Some(id),true);
            } else {
                h.mood="advance";
                let point=self.standable(turn.world,toward(goal,at,k.area.width()/2+2));
                let to=self.reach(turn,at,point,goal);
                if near(at,to,5) && distance>14 {self.bridge(turn,at,goal);}
                self.direct(turn,group,to,None,true);
            }
        } else {
            h.mood="search";
            let prey=self.war.prey.values().filter(|(who,_,_)|h.victim.is_none_or(|v| v==*who))
                .map(|(_,p,_)|*p).min_by_key(|p|distance_squared(at,*p));
            let spot=prey.or_else(||self.war.market.filter(|m|turn.now<m.1).map(|m|m.0))
                .or_else(||self.war.trail.filter(|m|turn.now<m.1+100*turn.hz).map(|m|m.0));
            if let Some(to)=spot {self.direct(turn,group,to,None,true);return;}
            if h.hunt.is_none_or(|(p,t)|near(at,p,10)||turn.now>t){
                h.hunt=self.unseen(turn,at).map(|p|(p,turn.now+130*turn.hz));
            }
            if let Some((to,_))=h.hunt {self.direct(turn,group,to,None,true);}
        }
    }

    fn direct(&mut self,turn:&mut Turn<'_>,group:&[&Command],goal:TileCoord,focus:Option<EntityId>,fight:bool) {
        let mut auxiliaries=Vec::new();
        let mut hit=Vec::new();
        let to=self.standable(turn.world,goal);
        for c in group {
            let u = &c.leader;
            if c.officer() {
                let last=self.war.signals.get(&u.id()).copied();
                let same=last.is_some_and(|(p,b,f,t)|b==focus && f==fight && near(p,to,6)
                    && turn.now<t+if u.idle(){12}else{50}*turn.hz && !self.bad_goals.contains_key(&p));
                if same || last.is_some_and(|a|turn.now<a.3+3*turn.hz) || turn.sent>=46 {continue;}
                self.war.signals.insert(u.id(),(to,focus,fight,turn.now));
                if let Some(target)=focus {
                    self.send(turn,Order::AttackSelection{units:vec![u.id()],target},Ask::Raze(target));
                }else{
                    self.send(turn,Order::FormationMove{units:vec![u.id()],formation:Formation::Line,
                        to,queued:false,attack_move:fight},Ask::Goal(to));
                }
            } else if focus.is_some() {
                if self.fresh(u,goal,turn.now,18*turn.hz) {hit.push(u.id());}
            } else {
                auxiliaries.push(*u);
            }
        }
        if let Some(id)=focus {self.strike(turn,hit,id,true);}
        if !auxiliaries.is_empty() { self.march(turn,&auxiliaries,to,2,fight); }
    }
}
